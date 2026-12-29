//! What a device says about itself: `IPropertyStore`, to read.
//!
//! The keys are the ones a Windows endpoint has that a program can make
//! something of. One that is not there reads as empty and is no error, as
//! on Windows - which is also why nothing is made up here.

use alloc::vec::Vec;

use crate::com::{E_INVALIDARG, E_POINTER, Guid, IID_IUNKNOWN, S_OK, guid};
use crate::device;
use crate::errors::E_ACCESSDENIED;
use crate::object::{self, Head, NOTHING, Object, answer, give, guid_text, put, task_bytes, task_string, wide};
use crate::sound::About;

const IID_STORE: Guid = guid(0x886D_8EEB, 0x8CF2, 0x4446, [0x8D, 0x02, 0xCD, 0xBA, 0x1D, 0xBD, 0xCF, 0x99]);

#[repr(C)]
#[derive(Clone, Copy, PartialEq)]
struct Key {
    set: Guid,
    id: u32,
}

const DEVICE: Guid = guid(0xA45C_254E, 0xDF1C, 0x4EFD, [0x80, 0x20, 0x67, 0xD1, 0x46, 0xA8, 0x50, 0xE0]);
const INTERFACE: Guid = guid(0x026E_516E, 0xB814, 0x414B, [0x83, 0xCD, 0x85, 0x6D, 0x6F, 0xEF, 0x48, 0x22]);
const CONTAINER: Guid = guid(0x8C7E_D206, 0x3F8A, 0x4827, [0xB3, 0xAB, 0xAE, 0x9E, 0x1F, 0xAE, 0xFC, 0x6C]);
const ENDPOINT: Guid = guid(0x1DA5_D803, 0xD492, 0x4EDD, [0x8C, 0x23, 0xE0, 0xC0, 0xFF, 0xEE, 0x7F, 0x0E]);
const DEVICE_FORMAT: Guid = guid(0xF19F_064D, 0x082C, 0x4E27, [0xBC, 0x73, 0x68, 0x82, 0xA1, 0xBB, 0x8E, 0x4C]);
const OEM_FORMAT: Guid = guid(0xE487_0E26, 0x3CC5, 0x4CD2, [0xBA, 0x46, 0xCA, 0x0A, 0x9A, 0x70, 0xED, 0x04]);

enum Value {
    Text(Vec<u16>),
    Number(u32),
    Id(Guid),
    Bytes([u8; 40]),
}

#[repr(C)]
struct Store {
    head: Head,
    has: Vec<(Key, Value)>,
}

#[repr(C)]
struct StoreTable {
    query: unsafe extern "system" fn(Object, *const Guid, *mut Object) -> i32,
    add_ref: unsafe extern "system" fn(Object) -> u32,
    release: unsafe extern "system" fn(Object) -> u32,
    count: unsafe extern "system" fn(Object, *mut u32) -> i32,
    at: unsafe extern "system" fn(Object, u32, *mut Key) -> i32,
    get: unsafe extern "system" fn(Object, *const Key, *mut u8) -> i32,
    set: unsafe extern "system" fn(Object, *const Key, *const u8) -> i32,
    commit: unsafe extern "system" fn(Object) -> i32,
}

static STORE_TABLE: StoreTable = StoreTable {
    query: store_query,
    add_ref: object::add_ref,
    release: object::release::<Store>,
    count: store_count,
    at: store_at,
    get: store_get,
    set: store_set,
    commit: store_commit,
};

/// What the chip itself is given: a WAVEFORMATEXTENSIBLE for 48 kHz,
/// sixteen bits, front left and right.
fn device_format() -> [u8; 40] {
    crate::client::extensible(1, 16)
}

pub fn new(a: &About) -> Object {
    // What it is and what drives it, the way Windows names the two.
    let what = if a.leads_to == 2 { "Headphones" } else { "Speakers" };
    const REALTEK: u32 = 0x10EC;
    let by = if a.codec >> 16 == REALTEK { "Realtek(R) Audio" } else { "High Definition Audio Device" };
    let mut both = wide(what);
    both.extend(wide(" ("));
    both.extend(wide(by));
    both.extend(wide(")"));
    /// EndpointFormFactor: Speakers, LineLevel is 2, Headphones.
    const SPEAKERS: u32 = 1;
    const HEADPHONES: u32 = 3;
    let form = if a.leads_to == 2 { HEADPHONES } else { SPEAKERS };
    let own = device::endpoint_guid(a);
    // What sits in the machine itself has this container, on any PC.
    let machine = guid(0, 0, 0, [0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF]);
    let key = |set: Guid, id: u32| Key { set, id };
    let has = alloc::vec![
        (key(DEVICE, 2), Value::Text(wide(what))),
        (key(DEVICE, 14), Value::Text(both)),
        (key(DEVICE, 24), Value::Text(wide("HDAUDIO"))),
        (key(INTERFACE, 2), Value::Text(wide(by))),
        (key(CONTAINER, 2), Value::Id(machine)),
        (key(ENDPOINT, 0), Value::Number(form)),
        // The kind of jack: none in particular.
        (key(ENDPOINT, 2), Value::Text(guid_text(&NOTHING))),
        (key(ENDPOINT, 4), Value::Text(guid_text(&own))),
        // Sets events by the period.
        (key(ENDPOINT, 7), Value::Number(1)),
        (key(DEVICE_FORMAT, 0), Value::Bytes(device_format())),
        (key(OEM_FORMAT, 0), Value::Bytes(device_format())),
    ];
    give(Store { head: Head::new(&STORE_TABLE), has })
}

unsafe extern "system" fn store_query(this: Object, iid: *const Guid, out: *mut Object) -> i32 {
    unsafe { answer(this, iid, out, &[IID_IUNKNOWN, IID_STORE]) }
}

unsafe extern "system" fn store_count(this: Object, out: *mut u32) -> i32 {
    if out.is_null() {
        return E_POINTER;
    }
    unsafe { put(out, (&(*(this as *const Store)).has).len() as u32) };
    S_OK
}

unsafe extern "system" fn store_at(this: Object, index: u32, out: *mut Key) -> i32 {
    if out.is_null() {
        return E_POINTER;
    }
    unsafe {
        match (&(*(this as *const Store)).has).get(index as usize) {
            Some((key, _)) => {
                put(out, *key);
                S_OK
            }
            None => E_INVALIDARG,
        }
    }
}

/// Fills a PROPVARIANT: its kind in the first two bytes, and from the
/// eighth on what it is.
unsafe extern "system" fn store_get(this: Object, key: *const Key, out: *mut u8) -> i32 {
    const VT_UI4: u16 = 19;
    const VT_LPWSTR: u16 = 31;
    const VT_BLOB: u16 = 65;
    const VT_CLSID: u16 = 72;
    if key.is_null() || out.is_null() {
        return E_POINTER;
    }
    unsafe {
        let key = key.read_unaligned();
        out.write_bytes(0, 24);
        let Some((_, value)) = (&(*(this as *const Store)).has).iter().find(|(k, _)| *k == key) else {
            return S_OK;
        };
        let (kind, pointer) = match value {
            Value::Text(t) => (VT_LPWSTR, task_string(t) as *mut u8),
            Value::Number(n) => {
                put(out.add(8) as *mut u32, *n);
                (VT_UI4, core::ptr::null_mut())
            }
            Value::Id(g) => {
                let bytes = core::slice::from_raw_parts(g as *const Guid as *const u8, 16);
                (VT_CLSID, task_bytes(bytes))
            }
            Value::Bytes(b) => {
                put(out.add(8) as *mut u32, b.len() as u32);
                put(out.add(16) as *mut *mut u8, task_bytes(b));
                (VT_BLOB, core::ptr::null_mut())
            }
        };
        if !pointer.is_null() {
            put(out.add(8) as *mut *mut u8, pointer);
        }
        put(out as *mut u16, kind);
    }
    S_OK
}

/// Nobody but the system changes what a device says about itself.
unsafe extern "system" fn store_set(_this: Object, _key: *const Key, _value: *const u8) -> i32 {
    E_ACCESSDENIED
}

unsafe extern "system" fn store_commit(_this: Object) -> i32 {
    S_OK
}
