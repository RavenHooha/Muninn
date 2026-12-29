//! Which devices there are: the enumerator, its lists, and the one device.
//!
//! Devices do not come and go here - the sound chip is soldered on - so
//! whoever asks to be told of a change is written down and never called.

use alloc::vec::Vec;

use crate::com::{E_INVALIDARG, E_NOINTERFACE, E_POINTER, Guid, IID_IUNKNOWN, S_OK, guid};
use crate::errors::*;
use crate::object::{self, Head, Lock, Object, Whole, answer, give, guid_text, put, read_wide, task_string, wide};
use crate::{client, endpoint, props, session, sound};

const IID_ENUMERATOR: Guid = guid(0xA956_64D2, 0x9614, 0x4F35, [0xA7, 0x46, 0xDE, 0x8D, 0xB6, 0x36, 0x17, 0xE6]);
const IID_DEVICE: Guid = guid(0xD666_063F, 0x1587, 0x4E43, [0x81, 0xF1, 0xB9, 0x48, 0xE8, 0x07, 0x36, 0x3F]);
const IID_COLLECTION: Guid = guid(0x0BD7_A1BE, 0x7A1A, 0x44DB, [0x83, 0x97, 0xCC, 0x53, 0x92, 0x38, 0x7B, 0x5E]);
const IID_ENDPOINT: Guid = guid(0x1BE0_9788, 0x6894, 0x4089, [0x85, 0x86, 0x9A, 0x2A, 0x6C, 0x26, 0x5A, 0xC5]);

/// EDataFlow: playing, recording, either.
const RENDER: u32 = 0;
const CAPTURE: u32 = 1;
const ALL: u32 = 2;
/// ERole: console, multimedia, communications.
const ROLES: u32 = 3;
/// DEVICE_STATE_ACTIVE, and all four there are.
const ACTIVE: u32 = 1;
const ANY_STATE: u32 = 15;

/// The device's own GUID: the same for the same chip in the same place, so
/// that a program that remembers which device it was told to use finds it
/// again.
pub fn endpoint_guid(a: &sound::About) -> Guid {
    guid(a.codec, a.place as u16, (a.place >> 16) as u16 | 0x4000, [0x80, a.leads_to as u8, b'M', b'u', b'n', b'i', b'n', b'n'])
}

/// `{0.0.0.00000000}.{guid}`: the first half says that it plays.
pub fn endpoint_id(a: &sound::About) -> Vec<u16> {
    let mut id = wide("{0.0.0.00000000}.");
    id.extend(guid_text(&endpoint_guid(a)));
    id
}

/// Whether a string looks like a device's, whichever: a brace, then
/// numbers with dots, then a GUID.
fn well_formed(id: &[u16]) -> bool {
    let small = |c: u16| if (b'A' as u16..=b'Z' as u16).contains(&c) { c + 32 } else { c };
    let shape = b"{0.0.x.xxxxxxxx}.{xxxxxxxx-xxxx-xxxx-xxxx-xxxxxxxxxxxx}";
    id.len() == shape.len()
        && id.iter().zip(shape).all(|(&c, &s)| match s {
            b'x' => matches!(small(c), 48..=57 | 97..=102),
            _ => c == s as u16,
        })
}

fn same_id(a: &[u16], b: &[u16]) -> bool {
    let small = |c: &u16| if (b'A' as u16..=b'Z' as u16).contains(c) { c + 32 } else { *c };
    a.len() == b.len() && a.iter().zip(b).all(|(x, y)| small(x) == small(y))
}

/// The device a string names.
pub fn named(id: &[u16]) -> Result<sound::About, i32> {
    if !well_formed(id) {
        return Err(E_INVALIDARG);
    }
    sound::about().filter(|a| same_id(id, &endpoint_id(a))).ok_or(E_NOTFOUND)
}

// ---- IMMDeviceEnumerator -------------------------------------------------

#[repr(C)]
struct EnumeratorTable {
    query: unsafe extern "system" fn(Object, *const Guid, *mut Object) -> i32,
    add_ref: unsafe extern "system" fn(Object) -> u32,
    release: unsafe extern "system" fn(Object) -> u32,
    list: unsafe extern "system" fn(Object, u32, u32, *mut Object) -> i32,
    default: unsafe extern "system" fn(Object, u32, u32, *mut Object) -> i32,
    device: unsafe extern "system" fn(Object, *const u16, *mut Object) -> i32,
    tell: unsafe extern "system" fn(Object, Object) -> i32,
    stop_telling: unsafe extern "system" fn(Object, Object) -> i32,
}

static ENUMERATOR_TABLE: EnumeratorTable = EnumeratorTable {
    query: enumerator_query,
    add_ref: object::forever_add_ref,
    release: object::forever_release,
    list: enumerator_list,
    default: enumerator_default,
    device: enumerator_device,
    tell: enumerator_tell,
    stop_telling: enumerator_stop_telling,
};

/// One for the program, always the same, as on Windows.
static ENUMERATOR: &EnumeratorTable = &ENUMERATOR_TABLE;

pub fn enumerator() -> Object {
    &raw const ENUMERATOR as Object
}

unsafe extern "system" fn enumerator_query(this: Object, iid: *const Guid, out: *mut Object) -> i32 {
    unsafe { answer(this, iid, out, &[IID_IUNKNOWN, IID_ENUMERATOR]) }
}

unsafe extern "system" fn enumerator_list(_this: Object, flow: u32, states: u32, out: *mut Object) -> i32 {
    if out.is_null() {
        return E_POINTER;
    }
    unsafe {
        put(out, core::ptr::null_mut());
        if flow > ALL || states == 0 || states & !ANY_STATE != 0 {
            return E_INVALIDARG;
        }
        let device = sound::about().filter(|_| flow != CAPTURE && states & ACTIVE != 0);
        put(out, give(Collection { head: Head::new(&COLLECTION_TABLE), device }));
    }
    S_OK
}

unsafe extern "system" fn enumerator_default(_this: Object, flow: u32, role: u32, out: *mut Object) -> i32 {
    if out.is_null() {
        return E_POINTER;
    }
    if role >= ROLES {
        return E_INVALIDARG;
    }
    unsafe {
        put(out, core::ptr::null_mut());
        match flow {
            RENDER => match sound::about() {
                Some(a) => {
                    put(out, new_device(a));
                    S_OK
                }
                None => E_NOTFOUND,
            },
            CAPTURE => E_NOTFOUND,
            _ => E_INVALIDARG,
        }
    }
}

unsafe extern "system" fn enumerator_device(_this: Object, id: *const u16, out: *mut Object) -> i32 {
    if out.is_null() || id.is_null() {
        return E_POINTER;
    }
    unsafe {
        put(out, core::ptr::null_mut());
        match named(&read_wide(id)) {
            Ok(a) => {
                put(out, new_device(a));
                S_OK
            }
            Err(e) => e,
        }
    }
}

/// Who asked to be told of changes, held for as long as they are asked for.
static TOLD: Lock<Vec<usize>> = Lock::new(Vec::new());

unsafe extern "system" fn enumerator_tell(_this: Object, whom: Object) -> i32 {
    if whom.is_null() {
        return E_POINTER;
    }
    unsafe { crate::com::add_ref(whom) };
    TOLD.with(|t| t.push(whom as usize));
    S_OK
}

unsafe extern "system" fn enumerator_stop_telling(_this: Object, whom: Object) -> i32 {
    if whom.is_null() {
        return E_POINTER;
    }
    let found = TOLD.with(|t| t.iter().position(|w| *w == whom as usize).map(|i| t.swap_remove(i)));
    if found.is_none() {
        return E_NOTFOUND;
    }
    unsafe { crate::com::release(whom) };
    S_OK
}

// ---- IMMDeviceCollection --------------------------------------------------

#[repr(C)]
struct Collection {
    head: Head,
    device: Option<sound::About>,
}

#[repr(C)]
struct CollectionTable {
    query: unsafe extern "system" fn(Object, *const Guid, *mut Object) -> i32,
    add_ref: unsafe extern "system" fn(Object) -> u32,
    release: unsafe extern "system" fn(Object) -> u32,
    count: unsafe extern "system" fn(Object, *mut u32) -> i32,
    item: unsafe extern "system" fn(Object, u32, *mut Object) -> i32,
}

static COLLECTION_TABLE: CollectionTable = CollectionTable {
    query: collection_query,
    add_ref: object::add_ref,
    release: object::release::<Collection>,
    count: collection_count,
    item: collection_item,
};

unsafe extern "system" fn collection_query(this: Object, iid: *const Guid, out: *mut Object) -> i32 {
    unsafe { answer(this, iid, out, &[IID_IUNKNOWN, IID_COLLECTION]) }
}

unsafe extern "system" fn collection_count(this: Object, out: *mut u32) -> i32 {
    if out.is_null() {
        return E_POINTER;
    }
    unsafe { put(out, (*(this as *const Collection)).device.is_some() as u32) };
    S_OK
}

unsafe extern "system" fn collection_item(this: Object, index: u32, out: *mut Object) -> i32 {
    if out.is_null() {
        return E_POINTER;
    }
    unsafe {
        put(out, core::ptr::null_mut());
        match (*(this as *const Collection)).device.filter(|_| index == 0) {
            Some(a) => {
                put(out, new_device(a));
                S_OK
            }
            None => E_INVALIDARG,
        }
    }
}

// ---- IMMDevice and IMMEndpoint ---------------------------------------------

/// The two interfaces are two tables in one object: `IMMEndpoint` is the
/// address of the second.
#[repr(C)]
struct Device {
    head: Head,
    endpoint: *const EndpointTable,
    about: sound::About,
}

const ENDPOINT_AT: usize = core::mem::offset_of!(Device, endpoint);

#[repr(C)]
struct DeviceTable {
    query: unsafe extern "system" fn(Object, *const Guid, *mut Object) -> i32,
    add_ref: unsafe extern "system" fn(Object) -> u32,
    release: unsafe extern "system" fn(Object) -> u32,
    activate: unsafe extern "system" fn(Object, *const Guid, u32, *const u8, *mut Object) -> i32,
    store: unsafe extern "system" fn(Object, u32, *mut Object) -> i32,
    id: unsafe extern "system" fn(Object, *mut *mut u16) -> i32,
    state: unsafe extern "system" fn(Object, *mut u32) -> i32,
}

static DEVICE_TABLE: DeviceTable = DeviceTable {
    query: Device::query,
    add_ref: object::add_ref,
    release: object::release::<Device>,
    activate: device_activate,
    store: device_store,
    id: device_id,
    state: device_state,
};

#[repr(C)]
struct EndpointTable {
    query: unsafe extern "system" fn(Object, *const Guid, *mut Object) -> i32,
    add_ref: unsafe extern "system" fn(Object) -> u32,
    release: unsafe extern "system" fn(Object) -> u32,
    flow: unsafe extern "system" fn(Object, *mut u32) -> i32,
}

static ENDPOINT_TABLE: EndpointTable = EndpointTable {
    query: object::part_query::<Device, ENDPOINT_AT>,
    add_ref: object::part_add_ref::<ENDPOINT_AT>,
    release: object::part_release::<Device, ENDPOINT_AT>,
    flow: end_flow,
};

fn new_device(about: sound::About) -> Object {
    give(Device { head: Head::new(&DEVICE_TABLE), endpoint: &ENDPOINT_TABLE, about })
}

impl Whole for Device {
    unsafe extern "system" fn query(this: Object, iid: *const Guid, out: *mut Object) -> i32 {
        unsafe {
            if !iid.is_null() && !out.is_null() && iid.read_unaligned() == IID_ENDPOINT {
                return object::part(this, ENDPOINT_AT, out);
            }
            answer(this, iid, out, &[IID_IUNKNOWN, IID_DEVICE])
        }
    }
}

unsafe extern "system" fn end_flow(_this: Object, out: *mut u32) -> i32 {
    if out.is_null() {
        return E_POINTER;
    }
    unsafe { put(out, RENDER) };
    S_OK
}

/// What a device can be asked for.
pub unsafe fn activate(iid: &Guid, out: *mut Object) -> i32 {
    unsafe {
        put(out, core::ptr::null_mut());
        let made = client::new(iid).or_else(|| session::new_manager(iid)).or_else(|| endpoint::new(iid));
        match made {
            Some(object) => {
                put(out, object);
                S_OK
            }
            None => {
                // Two of them Windows has. Programs that ask know what to
                // do without.
                const SPATIAL: u32 = 0xBBF8_E066;
                const SPATIAL2: u32 = 0xCAAB_E452;
                const TOPOLOGY: u32 = 0x2A07_407E;
                match iid.data1 {
                    SPATIAL | SPATIAL2 => sound::log(b"mmdevapi: spatial sound was asked for, and there is none\0"),
                    TOPOLOGY => sound::log(b"mmdevapi: the device topology was asked for, and there is none\0"),
                    _ => {}
                }
                E_NOINTERFACE
            }
        }
    }
}

unsafe extern "system" fn device_activate(
    _this: Object, iid: *const Guid, _context: u32, _with: *const u8, out: *mut Object,
) -> i32 {
    if out.is_null() || iid.is_null() {
        return E_POINTER;
    }
    unsafe { activate(&iid.read_unaligned(), out) }
}

unsafe extern "system" fn device_store(this: Object, access: u32, out: *mut Object) -> i32 {
    /// STGM_READ, _WRITE, _READWRITE.
    const ACCESSES: u32 = 3;
    if out.is_null() {
        return E_POINTER;
    }
    unsafe {
        put(out, core::ptr::null_mut());
        if access >= ACCESSES {
            return E_INVALIDARG;
        }
        put(out, props::new(&(*(this as *const Device)).about));
    }
    S_OK
}

unsafe extern "system" fn device_id(this: Object, out: *mut *mut u16) -> i32 {
    if out.is_null() {
        return E_POINTER;
    }
    unsafe { put(out, task_string(&endpoint_id(&(*(this as *const Device)).about))) };
    S_OK
}

unsafe extern "system" fn device_state(_this: Object, out: *mut u32) -> i32 {
    if out.is_null() {
        return E_POINTER;
    }
    unsafe { put(out, ACTIVE) };
    S_OK
}
