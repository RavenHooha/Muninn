//! `UIAutomationCore.dll`: UI Automation, the interface screen readers
//! and accessibility tools read a program's controls through.
//!
//! Unity imports eight functions from here (read off UnityPlayer.dll's
//! import table) to expose its UI to such tools. Muninn has no UI
//! Automation clients - no screen reader, no inspector, nothing that
//! would ever ask - so the true state is "nobody is listening", and each
//! call answers from that:
//!
//! - `UiaClientsAreListening` returns FALSE. A provider is meant to ask
//!   this before doing the work of raising events, and Unity does.
//! - The four `UiaRaise*Event` calls return S_OK for a non-NULL provider:
//!   the event is delivered to every listener, of which there are none.
//!   That is what Windows returns in the same state, and it is not a
//!   claim that anything was shown to anybody. A NULL provider is
//!   E_INVALIDARG.
//! - `UiaDisconnectAllProviders` returns S_OK: no provider was ever
//!   connected, so all of them are disconnected.
//! - `UiaDisconnectProvider` returns S_OK for one provider for the same
//!   reason, and E_INVALIDARG for none.
//! - `UiaGetReservedNotSupportedValue` and
//!   `UiaGetReservedMixedAttributeValue` are real: each gives an object
//!   that says nothing but which it is, always the same one, for a
//!   provider to answer with.
//! - `UiaHostProviderFromHwnd` would build the provider Windows itself
//!   supplies for a window's frame. Nothing here can build one, so it
//!   clears the out-pointer and returns E_NOTIMPL - a clean refusal.
//! - `UiaReturnRawElementProvider` is how a window answers the
//!   WM_GETOBJECT message a client sends. No client sends it here; when
//!   it is called anyway it returns 0, the "not handled" answer a window
//!   procedure gives for a message it does not answer.

#![no_std]
#![allow(non_snake_case)]

use core::ffi::c_void;

#[path = "../../common/com.rs"]
mod com;
use com::{E_NOINTERFACE, Guid, IID_IAGILEOBJECT, IID_IUNKNOWN};

const S_OK: i32 = 0;
const E_NOTIMPL: i32 = 0x8000_4001u32 as i32;
const E_INVALIDARG: i32 = 0x8007_0057u32 as i32;

#[unsafe(no_mangle)]
pub extern "system" fn DllMain(_module: *mut c_void, _reason: u32, _reserved: *mut c_void) -> i32 {
    1
}

#[unsafe(no_mangle)]
pub extern "system" fn UiaClientsAreListening() -> i32 {
    0
}

fn raised(provider: *mut c_void) -> i32 {
    if provider.is_null() { E_INVALIDARG } else { S_OK }
}

#[unsafe(no_mangle)]
pub extern "system" fn UiaRaiseAutomationEvent(provider: *mut c_void, _event: i32) -> i32 {
    raised(provider)
}

/// The two VARIANTs are passed by value, which on x64 means by pointer
/// to a caller's copy; they are not read.
#[unsafe(no_mangle)]
pub extern "system" fn UiaRaiseAutomationPropertyChangedEvent(
    provider: *mut c_void, _property: i32, _old: *const c_void, _new: *const c_void,
) -> i32 {
    raised(provider)
}

#[unsafe(no_mangle)]
pub extern "system" fn UiaRaiseStructureChangedEvent(
    provider: *mut c_void, _kind: i32, _runtime_id: *mut i32, _length: i32,
) -> i32 {
    raised(provider)
}

#[unsafe(no_mangle)]
pub extern "system" fn UiaRaiseNotificationEvent(
    provider: *mut c_void, _kind: i32, _processing: i32, _display: *const u16, _activity: *const u16,
) -> i32 {
    raised(provider)
}

#[unsafe(no_mangle)]
pub extern "system" fn UiaDisconnectAllProviders() -> i32 {
    S_OK
}

#[unsafe(no_mangle)]
pub extern "system" fn UiaDisconnectProvider(provider: *mut c_void) -> i32 {
    raised(provider)
}

/// An object that is known by its address and is never freed.
#[repr(C)]
struct Reserved {
    table: &'static ReservedTable,
}

#[repr(C)]
struct ReservedTable {
    query: unsafe extern "system" fn(*mut c_void, *const Guid, *mut *mut c_void) -> i32,
    add_ref: extern "system" fn(*mut c_void) -> u32,
    release: extern "system" fn(*mut c_void) -> u32,
}

unsafe extern "system" fn reserved_query(this: *mut c_void, iid: *const Guid, out: *mut *mut c_void) -> i32 {
    if iid.is_null() || out.is_null() {
        return E_INVALIDARG;
    }
    unsafe {
        let iid = iid.read_unaligned();
        let known = iid == IID_IUNKNOWN || iid == IID_IAGILEOBJECT;
        out.write_unaligned(if known { this } else { core::ptr::null_mut() });
        if known { S_OK } else { E_NOINTERFACE }
    }
}

extern "system" fn reserved_count(_this: *mut c_void) -> u32 {
    1
}

static RESERVED: ReservedTable =
    ReservedTable { query: reserved_query, add_ref: reserved_count, release: reserved_count };
static NOT_SUPPORTED: Reserved = Reserved { table: &RESERVED };
static MIXED: Reserved = Reserved { table: &RESERVED };

unsafe fn reserved(which: &'static Reserved, out: *mut *mut c_void) -> i32 {
    if out.is_null() {
        return E_INVALIDARG;
    }
    unsafe { out.write_unaligned(which as *const Reserved as *mut c_void) };
    S_OK
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn UiaGetReservedNotSupportedValue(out: *mut *mut c_void) -> i32 {
    unsafe { reserved(&NOT_SUPPORTED, out) }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn UiaGetReservedMixedAttributeValue(out: *mut *mut c_void) -> i32 {
    unsafe { reserved(&MIXED, out) }
}

#[unsafe(no_mangle)]
pub extern "system" fn UiaHostProviderFromHwnd(_window: *mut c_void, provider: *mut *mut c_void) -> i32 {
    if provider.is_null() {
        return E_INVALIDARG;
    }
    unsafe { provider.write_unaligned(core::ptr::null_mut()) };
    E_NOTIMPL
}

#[unsafe(no_mangle)]
pub extern "system" fn UiaReturnRawElementProvider(
    _window: *mut c_void, _wparam: usize, _lparam: isize, _provider: *mut c_void,
) -> isize {
    0
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    // An illegal instruction, which the kernel reports with the name of
    // this library and the address, and which ends the program. Spinning
    // here left it running with nothing said.
    unsafe { core::arch::asm!("ud2", options(noreturn)) }
}
