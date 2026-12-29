//! `mmdevapi.dll`: the sound devices there are, and Windows' way to play
//! through one (WASAPI).
//!
//! Everything newer than `waveOut` comes through here: FMOD in Unity's
//! player, Wwise, Chromium. What they want is one thing - the default
//! device, its own format, a buffer to fill whenever an event is set - and
//! that path is what this is built around (`client.rs`, `pump.rs`). The
//! samples go to the kernel's mixer through memory the two share, without
//! a system call for each buffer; `design/SOUND.md` is the whole picture.
//!
//! There is one device at the most, "Speakers" or "Headphones": the
//! machine's own sound chip, when its codec has a way out. There is no
//! microphone, so nothing records, and that is said as Windows says it on
//! a PC without one.
//!
//! What each call answers, in which order it looks at what it was given
//! and what it leaves alone when it refuses was asked of Windows 11;
//! `apitest only audio nowrite` holds both to it.
//!
//! Not here, and refused aloud (in the log): exclusive mode, recording
//! what others play, hardware offload, changing the rate while playing,
//! spatial sound, the device topology.

#![no_std]
#![allow(non_snake_case)]

extern crate alloc;

#[path = "../../common/bare.rs"]
mod bare;
#[path = "../../common/com.rs"]
mod com;
#[path = "../../common/heap.rs"]
mod heap;
#[path = "../../common/samples.rs"]
mod samples;
#[path = "../../common/sound.rs"]
mod sound;
#[path = "../../common/sync.rs"]
mod sync;

mod activate;
mod client;
mod device;
mod endpoint;
mod errors;
mod math;
mod object;
mod props;
mod pump;
mod session;
mod told;

use com::{E_INVALIDARG, E_NOINTERFACE, E_POINTER, Guid, IID_IUNKNOWN, S_FALSE, S_OK, guid, ole};
use object::{Object, put};

const CLASS_ENUMERATOR: Guid = guid(0xBCDE_0395, 0xE52F, 0x467C, [0x8E, 0x3D, 0xC4, 0x57, 0x92, 0x91, 0x69, 0x2E]);
const IID_CLASS_FACTORY: Guid = ole(1);
const CLASS_E_CLASSNOTAVAILABLE: i32 = 0x8004_0111u32 as i32;
const CLASS_E_NOAGGREGATION: i32 = 0x8004_0110u32 as i32;

#[repr(C)]
struct FactoryTable {
    query: unsafe extern "system" fn(Object, *const Guid, *mut Object) -> i32,
    add_ref: unsafe extern "system" fn(Object) -> u32,
    release: unsafe extern "system" fn(Object) -> u32,
    make: unsafe extern "system" fn(Object, Object, *const Guid, *mut Object) -> i32,
    lock: unsafe extern "system" fn(Object, i32) -> i32,
}

static FACTORY_TABLE: FactoryTable = FactoryTable {
    query: factory_query,
    add_ref: object::forever_add_ref,
    release: object::forever_release,
    make: factory_make,
    lock: factory_lock,
};
static FACTORY: &FactoryTable = &FACTORY_TABLE;

unsafe extern "system" fn factory_query(this: Object, iid: *const Guid, out: *mut Object) -> i32 {
    unsafe { object::answer(this, iid, out, &[IID_IUNKNOWN, IID_CLASS_FACTORY]) }
}

unsafe extern "system" fn factory_make(_this: Object, outer: Object, iid: *const Guid, out: *mut Object) -> i32 {
    if out.is_null() {
        return E_POINTER;
    }
    unsafe {
        put(out, core::ptr::null_mut());
        if !outer.is_null() {
            return CLASS_E_NOAGGREGATION;
        }
        com::query(device::enumerator(), iid, out)
    }
}

unsafe extern "system" fn factory_lock(_this: Object, _on: i32) -> i32 {
    S_OK
}

/// What `CoCreateInstance` asks for the class, through ole32.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn DllGetClassObject(class: *const Guid, iid: *const Guid, out: *mut Object) -> i32 {
    if out.is_null() || class.is_null() || iid.is_null() {
        return E_INVALIDARG;
    }
    unsafe {
        put(out, core::ptr::null_mut());
        if class.read_unaligned() != CLASS_ENUMERATOR {
            return CLASS_E_CLASSNOTAVAILABLE;
        }
        match factory_query(&raw const FACTORY as Object, iid, out) {
            E_NOINTERFACE => CLASS_E_CLASSNOTAVAILABLE,
            r => r,
        }
    }
}

/// Never: a thread of this library's may be at work.
#[unsafe(no_mangle)]
pub extern "system" fn DllCanUnloadNow() -> i32 {
    S_FALSE
}

/// The class is one ole32 knows without the registry.
#[unsafe(no_mangle)]
pub extern "system" fn DllRegisterServer() -> i32 {
    S_OK
}

#[unsafe(no_mangle)]
pub extern "system" fn DllUnregisterServer() -> i32 {
    S_OK
}
