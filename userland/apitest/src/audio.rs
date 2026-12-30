//! The sound devices, WASAPI and waveOut, and avrt's threads that play. The answers
//! are Windows 11's, and this group runs there as well (`apitest only audio
//! nowrite`): it plays nothing but digital silence, changes no volume but
//! its own streams', and leaves no settings behind.
//!
//! What was asked of Windows first is why much of this looks odd: which
//! error comes for what, and whether an answer is cleared when there is
//! none, is what programs written against it have come to expect. Three
//! calls that end the program on Windows (a null key, a session past the
//! last, avrt without a name) are not made.
//!
//! On a machine with no way to play, only the answers for that are held to.

use core::ffi::c_void;
use core::mem::transmute;
use core::ptr::{null, null_mut};
use core::sync::atomic::{AtomicU32, Ordering::*};

use crate::common::{self, Guid, IID_IUNKNOWN, guid, ole, slot};
use crate::shell::Pointer;
use crate::{check, check_val, last_error, say, say_dec, section, w};

const CLASS: Guid = guid(0xBCDE_0395, 0xE52F, 0x467C, [0x8E, 0x3D, 0xC4, 0x57, 0x92, 0x91, 0x69, 0x2E]);
const ENUMERATOR: Guid = guid(0xA956_64D2, 0x9614, 0x4F35, [0xA7, 0x46, 0xDE, 0x8D, 0xB6, 0x36, 0x17, 0xE6]);
const DEVICE: Guid = guid(0xD666_063F, 0x1587, 0x4E43, [0x81, 0xF1, 0xB9, 0x48, 0xE8, 0x07, 0x36, 0x3F]);
const ENDPOINT: Guid = guid(0x1BE0_9788, 0x6894, 0x4089, [0x85, 0x86, 0x9A, 0x2A, 0x6C, 0x26, 0x5A, 0xC5]);
const NOTIFICATION: Guid = guid(0x7991_EEC9, 0x7E89, 0x4D85, [0x83, 0x90, 0x6C, 0x70, 0x3C, 0xEC, 0x60, 0xC0]);
const CLIENT: Guid = guid(0x1CB9_AD4C, 0xDBFA, 0x4C32, [0xB1, 0x78, 0xC2, 0xF5, 0x68, 0xA7, 0x03, 0xB2]);
const CLIENT2: Guid = guid(0x7267_78CD, 0xF60A, 0x4EDA, [0x82, 0xDE, 0xE4, 0x76, 0x10, 0xCD, 0x78, 0xAA]);
const CLIENT3: Guid = guid(0x7ED4_EE07, 0x8E67, 0x4CD4, [0x8C, 0x1A, 0x2B, 0x7A, 0x59, 0x87, 0xAD, 0x42]);
const RENDER: Guid = guid(0xF294_ACFC, 0x3146, 0x4483, [0xA7, 0xBF, 0xAD, 0xDC, 0xA7, 0xC2, 0x60, 0xE2]);
const CAPTURE: Guid = guid(0xC8AD_BD64, 0xE71E, 0x48A0, [0xA4, 0xDE, 0x18, 0x5C, 0x39, 0x5C, 0xD3, 0x17]);
const CLOCK: Guid = guid(0xCD63_314F, 0x3FBA, 0x4A1B, [0x81, 0x2C, 0xEF, 0x96, 0x35, 0x87, 0x28, 0xE7]);
const CLOCK2: Guid = guid(0x6F49_FF73, 0x6727, 0x49AC, [0xA0, 0x08, 0xD9, 0x8C, 0xF5, 0xE7, 0x00, 0x48]);
const ADJUSTMENT: Guid = guid(0xF6E4_C0A0, 0x46D9, 0x4FB8, [0xBE, 0x21, 0x57, 0xA3, 0xEF, 0x2B, 0x62, 0x6C]);
const SIMPLE: Guid = guid(0x87CE_5498, 0x68D6, 0x44E5, [0x92, 0x15, 0x6D, 0xA4, 0x7E, 0xF8, 0x83, 0xD8]);
const STREAM_VOLUME: Guid = guid(0x9301_4887, 0x242D, 0x4068, [0x8A, 0x15, 0xCF, 0x5E, 0x93, 0xB9, 0x0F, 0xE3]);
const CHANNEL_VOLUME: Guid = guid(0x1C15_8861, 0xB533, 0x4B30, [0xB1, 0xCF, 0xE8, 0x53, 0xE5, 0x1C, 0x59, 0xB8]);
const CONTROL: Guid = guid(0xF4B1_A599, 0x7266, 0x4319, [0xA8, 0xCA, 0xE7, 0x0A, 0xCB, 0x11, 0xE8, 0xCD]);
const CONTROL2: Guid = guid(0xBFB7_FF88, 0x7239, 0x4FC9, [0x8F, 0xA2, 0x07, 0xC9, 0x50, 0xBE, 0x9C, 0x6D]);
const MANAGER2: Guid = guid(0x77AA_99A0, 0x1BD6, 0x484F, [0x8B, 0xC7, 0x2C, 0x65, 0x4C, 0x9A, 0x9B, 0x6F]);
const EVENTS: Guid = guid(0x2491_8ACC, 0x64B3, 0x37C1, [0x8C, 0xA9, 0x74, 0xA6, 0x6E, 0x99, 0x57, 0xA8]);
const ENDPOINT_VOLUME: Guid = guid(0x5CDF_2C82, 0x841E, 0x4546, [0x97, 0x22, 0x0C, 0xF7, 0x40, 0x78, 0x22, 0x9A]);
const METER: Guid = guid(0xC022_16F6, 0x8C67, 0x4B5B, [0x9D, 0x00, 0xD0, 0x08, 0xE7, 0x3E, 0x00, 0x64]);

#[link(name = "ole32", kind = "raw-dylib")]
unsafe extern "system" {
    fn CoInitializeEx(reserved: Pointer, model: u32) -> u32;
    fn CoUninitialize();
    fn CoCreateInstance(class: *const Guid, outer: Pointer, context: u32, iid: *const Guid, out: *mut Pointer) -> u32;
    fn CoGetClassObject(class: *const Guid, context: u32, server: Pointer, iid: *const Guid, out: *mut Pointer) -> u32;
    fn CoTaskMemFree(block: Pointer);
}

#[link(name = "avrt", kind = "raw-dylib")]
unsafe extern "system" {
    fn AvSetMmThreadCharacteristicsA(name: *const u8, index: *mut u32) -> Pointer;
    fn AvSetMmThreadCharacteristicsW(name: *const u16, index: *mut u32) -> Pointer;
    fn AvSetMmMaxThreadCharacteristicsW(one: *const u16, two: *const u16, index: *mut u32) -> Pointer;
    fn AvRevertMmThreadCharacteristics(handle: Pointer) -> i32;
    fn AvSetMmThreadPriority(handle: Pointer, priority: i32) -> i32;
    fn AvQuerySystemResponsiveness(handle: Pointer, out: *mut u32) -> i32;
}

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn CreateEventW(security: Pointer, manual: i32, set: i32, name: *const u16) -> Pointer;
    fn CloseHandle(handle: Pointer) -> i32;
    fn CreateFileA(
        name: *const u8, access: u32, share: u32, security: Pointer, how: u32, flags: u32, like: Pointer,
    ) -> Pointer;
    fn WriteFile(handle: Pointer, from: *const u8, bytes: u32, wrote: *mut u32, overlapped: Pointer) -> i32;
    fn WaitForSingleObject(handle: Pointer, milliseconds: u32) -> u32;
    fn Sleep(milliseconds: u32);
    fn LoadLibraryA(name: *const u8) -> Pointer;
    fn GetProcAddress(module: Pointer, name: *const u8) -> Pointer;
    fn QueryPerformanceCounter(out: *mut u64) -> i32;
    fn QueryPerformanceFrequency(out: *mut u64) -> i32;
    fn GetCurrentProcessId() -> u32;
    fn GetCurrentThread() -> Pointer;
    fn GetThreadPriority(thread: Pointer) -> i32;
    fn SetThreadPriority(thread: Pointer, priority: i32) -> i32;
}

const S_OK: u32 = 0;
const S_FALSE: u32 = 1;
const E_POINTER: u32 = 0x8000_4003;
const E_NOINTERFACE: u32 = 0x8000_4002;
const E_INVALIDARG: u32 = 0x8007_0057;
const NULL_REF: u32 = 0x8007_06F4;
const NOT_FOUND: u32 = 0x8007_0490;
const CLASSNOTREG: u32 = 0x8004_0154;
const NOT_INITIALIZED: u32 = 0x8889_0001;
const ALREADY_INITIALIZED: u32 = 0x8889_0002;
const WRONG_ENDPOINT_TYPE: u32 = 0x8889_0003;
const NOT_STOPPED: u32 = 0x8889_0005;
const BUFFER_TOO_LARGE: u32 = 0x8889_0006;
const OUT_OF_ORDER: u32 = 0x8889_0007;
const UNSUPPORTED_FORMAT: u32 = 0x8889_0008;
const INVALID_SIZE: u32 = 0x8889_0009;
const BUFFER_OPERATION_PENDING: u32 = 0x8889_000B;
const EVENTHANDLE_NOT_EXPECTED: u32 = 0x8889_0011;
const EVENTHANDLE_NOT_SET: u32 = 0x8889_0014;
const INVALID_STREAM_FLAG: u32 = 0x8889_0021;

const EVENT: u32 = 0x0004_0000;
/// The volume of the stream's session is not written to the registry.
const NOPERSIST: u32 = 0x0008_0000;
const CONVERT: u32 = 0x8000_0000;
const CONVERT_WELL: u32 = 0x0800_0000;
const MS: i64 = 10_000;

/// Calls the method at a place in an object's table.
macro_rules! ask {
    ($o:expr, $i:expr $(, $a:expr => $t:ty)*) => {
        transmute::<*const c_void, unsafe extern "system" fn(Pointer $(, $t)*) -> u32>(slot($o, $i))($o $(, $a)*)
    };
}

fn is(got: u32, want: u32, what: &[u8]) -> bool {
    check_val(got == want, what, got as u64)
}

/// Lets go of an object, when there is one.
unsafe fn release(object: Pointer) {
    if !object.is_null() {
        unsafe { common::release(object) };
    }
}

/// Whether the object is also this; let go of again.
unsafe fn also(object: Pointer, iid: &Guid) -> bool {
    unsafe {
        let mut p = null_mut();
        let r = ask!(object, 0, iid => *const Guid, &mut p => *mut Pointer);
        release(p);
        r == S_OK && !p.is_null()
    }
}

/// A WAVEFORMATEX, and what an extensible one has behind it.
#[repr(C, packed)]
#[derive(Clone, Copy)]
struct Format {
    tag: u16,
    channels: u16,
    rate: u32,
    bytes: u32,
    align: u16,
    bits: u16,
    more: u16,
    valid: u16,
    mask: u32,
    kind: Guid,
}

const PCM: u16 = 1;
const FLOAT: u16 = 3;

fn format(tag: u16, channels: u16, rate: u32, bits: u16) -> Format {
    let align = channels * (bits / 8);
    Format {
        tag, channels, rate, bytes: rate * align as u32, align, bits, more: 0, valid: 0, mask: 0,
        kind: guid(0, 0, 0, [0; 8]),
    }
}

unsafe fn client(device: Pointer) -> Pointer {
    unsafe {
        let mut c = null_mut();
        ask!(device, 3, &CLIENT3 => *const Guid, 1 => u32, null_mut() => Pointer, &mut c => *mut Pointer);
        c
    }
}

unsafe fn begin(c: Pointer, flags: u32, length: i64, f: *const Format) -> u32 {
    unsafe {
        ask!(c, 3, 0 => u32, flags | NOPERSIST => u32, length => i64, 0 => i64, f => *const Format, null() => *const Guid)
    }
}

unsafe fn service(c: Pointer, iid: &Guid) -> Pointer {
    unsafe {
        let mut p = null_mut();
        ask!(c, 14, iid => *const Guid, &mut p => *mut Pointer);
        p
    }
}

/// How many frames a new stream's buffer has, or the error.
unsafe fn buffer_of(device: Pointer, flags: u32, length: i64, f: &Format) -> u32 {
    unsafe {
        let c = client(device);
        let mut r = begin(c, flags, length, f);
        if r == S_OK {
            ask!(c, 4, &mut r => *mut u32);
        }
        release(c);
        r
    }
}

/// `n` frames of silence, by the flag for it.
unsafe fn silence(render: Pointer, n: u32) -> u32 {
    unsafe {
        let mut at: *mut u8 = null_mut();
        let r = ask!(render, 3, n => u32, &mut at => *mut *mut u8);
        if r != S_OK {
            return r;
        }
        ask!(render, 4, n => u32, 2 => u32)
    }
}

pub fn run() {
    section(b"making the enumerator");
    unsafe {
        let mut p = 1 as Pointer;
        let r = CoCreateInstance(&CLASS, null_mut(), 1, &ENUMERATOR, &mut p);
        is(r, 0x8004_01F0, b"an object made before CoInitialize: CO_E_NOTINITIALIZED");
        CoInitializeEx(null_mut(), 0);
        for context in [0, 4] {
            let r = CoCreateInstance(&CLASS, null_mut(), context, &ENUMERATOR, &mut p);
            is(r, CLASSNOTREG, b"not from a library: REGDB_E_CLASSNOTREG");
        }
        let nobody = guid(0x1234_5678, 1, 2, [3; 8]);
        is(CoCreateInstance(&nobody, null_mut(), 1, &IID_IUNKNOWN, &mut p), CLASSNOTREG, b"a class nobody registered: REGDB_E_CLASSNOTREG");
        is(CoCreateInstance(&CLASS, 1 as Pointer, 1, &IID_IUNKNOWN, &mut p), 0x8004_0110, b"inside another object: CLASS_E_NOAGGREGATION");
        is(CoCreateInstance(&CLASS, null_mut(), 1, &CLIENT, &mut p), E_NOINTERFACE, b"as something it is not: E_NOINTERFACE");
        check(p.is_null(), b"and nothing is handed out");
        is(CoGetClassObject(&CLASS, 1, null_mut(), &ole(1), &mut p), S_OK, b"its class factory");
        release(p);

        let mut e = null_mut();
        if !is(CoCreateInstance(&CLASS, null_mut(), 23, &ENUMERATOR, &mut e), S_OK, b"an MMDeviceEnumerator") {
            return CoUninitialize();
        }
        let mut again = null_mut();
        CoCreateInstance(&CLASS, null_mut(), 1, &IID_IUNKNOWN, &mut again);
        check(e == again, b"there is one in the process");
        release(again);
        check(!also(e, &DEVICE), b"it is nothing else besides");
        library();
        enumerator(e);
        no_microphone(e);
        let mut device = null_mut();
        let r = ask!(e, 4, 0 => u32, 0 => u32, &mut device => *mut Pointer);
        if r == NOT_FOUND {
            check(device.is_null(), b"no sound device: E_NOTFOUND, and null");
            check(count(e, 0, 1) == 0, b"and none in the list");
            say(b"apitest: no way to play here; the streams are not tried\n");
        } else if is(r, S_OK, b"the device to play on") {
            the_device(e, device);
            properties(device);
            before(device);
            formats(device);
            lengths(device);
            filling(device);
            by_events(device);
            volumes(device);
            session(device);
            endpoint(device);
            release(device);
            wave();
            by_file();
        }
        release(e);
        threads();
        CoUninitialize();
    }
}

unsafe fn library() {
    type Get = unsafe extern "system" fn(*const Guid, *const Guid, *mut Pointer) -> u32;
    type Activate = unsafe extern "system" fn(*const u16, *const Guid, Pointer, Pointer, *mut Pointer) -> u32;
    unsafe {
        let m = LoadLibraryA(c"mmdevapi.dll".as_ptr() as *const u8);
        let by_name = GetProcAddress(m, c"ActivateAudioInterfaceAsync".as_ptr() as *const u8);
        check(!by_name.is_null() && by_name == GetProcAddress(m, 17 as *const u8), b"ActivateAudioInterfaceAsync is number 17");
        let activate: Activate = transmute(by_name);
        let mut p = 1 as Pointer;
        is(activate(null(), &CLIENT, null_mut(), null_mut(), &mut p), E_INVALIDARG, b"without a device or anyone to tell: E_INVALIDARG");
        check(p as usize == 1, b"and what it would answer in is left alone");
        let get: Get = transmute(GetProcAddress(m, c"DllGetClassObject".as_ptr() as *const u8));
        is(get(&IID_IUNKNOWN, &ole(1), &mut p), 0x8004_0111, b"a class it does not have: CLASS_E_CLASSNOTAVAILABLE");
        is(get(&CLASS, &CLIENT, &mut p), 0x8004_0111, b"and the same for a class as something else");
        let unload: unsafe extern "system" fn() -> u32 = transmute(GetProcAddress(m, c"DllCanUnloadNow".as_ptr() as *const u8));
        is(unload(), S_FALSE, b"it is not to be unloaded");
    }
}

unsafe fn count(e: Pointer, flow: u32, mask: u32) -> u32 {
    unsafe {
        let mut list = null_mut();
        let mut n = u32::MAX;
        if ask!(e, 3, flow => u32, mask => u32, &mut list => *mut Pointer) == S_OK {
            ask!(list, 3, &mut n => *mut u32);
            release(list);
        }
        n
    }
}

unsafe fn enumerator(e: Pointer) {
    unsafe {
        let mut p = 1 as Pointer;
        is(ask!(e, 4, 0 => u32, 3 => u32, &mut p => *mut Pointer), E_INVALIDARG, b"a role there is none of: E_INVALIDARG");
        is(ask!(e, 4, 2 => u32, 0 => u32, &mut p => *mut Pointer), E_INVALIDARG, b"the default of both ways at once: E_INVALIDARG");
        check(p.is_null(), b"and null");
        is(ask!(e, 4, 0 => u32, 0 => u32, null_mut() => *mut Pointer), E_POINTER, b"nowhere to answer: E_POINTER");
        for mask in [0, 0x10, 0x11] {
            p = 1 as Pointer;
            let r = ask!(e, 3, 0 => u32, mask => u32, &mut p => *mut Pointer);
            check_val(r == E_INVALIDARG && p.is_null(), b"a list of no state, or one there is none of: E_INVALIDARG", r as u64);
        }
        is(ask!(e, 3, 3 => u32, 1 => u32, &mut p => *mut Pointer), E_INVALIDARG, b"a list of a third way: E_INVALIDARG");
        is(ask!(e, 3, 0 => u32, 1 => u32, null_mut() => *mut Pointer), E_POINTER, b"a list to nowhere: E_POINTER");
        is(ask!(e, 5, null() => *const u16, &mut p => *mut Pointer), E_POINTER, b"a device with no id: E_POINTER");
        is(ask!(e, 5, w!("nonsense").as_ptr() => *const u16, &mut p => *mut Pointer), E_INVALIDARG, b"an id that is none: E_INVALIDARG");
        let other = w!("{0.0.0.00000000}.{01234567-0123-0123-0123-0123456789ab}");
        is(ask!(e, 5, other.as_ptr() => *const u16, &mut p => *mut Pointer), NOT_FOUND, b"an id of nothing here: E_NOTFOUND");
        is(ask!(e, 6, null_mut() => Pointer), E_POINTER, b"telling nobody of changes: E_POINTER");
        is(ask!(e, 7, null_mut() => Pointer), E_POINTER, b"and no longer: E_POINTER");
        let me = &raw const LISTENER as Pointer;
        is(ask!(e, 6, me => Pointer), S_OK, b"telling somebody of changes");
        is(ask!(e, 7, me => Pointer), S_OK, b"and no longer");
        is(ask!(e, 7, me => Pointer), NOT_FOUND, b"somebody who is not told: E_NOTFOUND");
    }
}

/// An object that has every method of the two it is given out as, and
/// notes the ones that matter here.
#[repr(C)]
struct Listener(*const [usize; 12]);
unsafe impl Sync for Listener {}
static STATE: AtomicU32 = AtomicU32::new(u32::MAX);
static HELD: AtomicU32 = AtomicU32::new(1);
unsafe extern "system" fn listener_is(this: Pointer, iid: *const Guid, out: *mut Pointer) -> u32 {
    unsafe {
        let iid = iid.read_unaligned();
        let ours = iid == IID_IUNKNOWN || iid == NOTIFICATION || iid == EVENTS;
        out.write(if ours { this } else { null_mut() });
        HELD.fetch_add(ours as u32, SeqCst);
        if ours { S_OK } else { E_NOINTERFACE }
    }
}
unsafe extern "system" fn listener_hold(_: Pointer) -> u32 {
    HELD.fetch_add(1, SeqCst) + 1
}
unsafe extern "system" fn listener_drop(_: Pointer) -> u32 {
    HELD.fetch_sub(1, SeqCst) - 1
}
unsafe extern "system" fn listener_told(_: Pointer) -> u32 {
    S_OK
}
unsafe extern "system" fn listener_state(_: Pointer, state: u32) -> u32 {
    STATE.store(state, SeqCst);
    S_OK
}
#[repr(C)]
struct Methods(
    unsafe extern "system" fn(Pointer, *const Guid, *mut Pointer) -> u32,
    unsafe extern "system" fn(Pointer) -> u32,
    unsafe extern "system" fn(Pointer) -> u32,
    [unsafe extern "system" fn(Pointer) -> u32; 5],
    unsafe extern "system" fn(Pointer, u32) -> u32,
    [unsafe extern "system" fn(Pointer) -> u32; 3],
);
static METHODS: Methods =
    Methods(listener_is, listener_hold, listener_drop, [listener_told; 5], listener_state, [listener_told; 3]);
static LISTENER: Listener = Listener(&raw const METHODS as *const [usize; 12]);

/// What Windows says where nothing records. Where something does, nothing
/// is asked of it.
unsafe fn no_microphone(e: Pointer) {
    unsafe {
        let n = count(e, 1, 1);
        if n != 0 {
            check(n != u32::MAX, b"a list of what records");
            return;
        }
        let mut p = 1 as Pointer;
        let r = ask!(e, 4, 1 => u32, 0 => u32, &mut p => *mut Pointer);
        check_val(r == NOT_FOUND && p.is_null(), b"nothing to record with: E_NOTFOUND, and null", r as u64);
    }
}

unsafe fn text_length(p: *const u16) -> usize {
    // Volatile, or the compiler makes a call of `wcslen` of it.
    (0..).take_while(|&i| unsafe { p.add(i).read_volatile() } != 0).count()
}

unsafe fn the_device(e: Pointer, device: Pointer) {
    section(b"the device");
    unsafe {
        check(count(e, 0, 1) >= 1 && count(e, 2, 15) >= 1, b"it is in the lists");
        let mut list = null_mut();
        ask!(e, 3, 0 => u32, 1 => u32, &mut list => *mut Pointer);
        let mut p = 1 as Pointer;
        let r = ask!(list, 4, 1000 => u32, &mut p => *mut Pointer);
        check_val(r == E_INVALIDARG && p.is_null(), b"one past the end of a list: E_INVALIDARG, and null", r as u64);
        is(ask!(list, 4, 0 => u32, &mut p => *mut Pointer), S_OK, b"the first of a list");
        release(p);
        release(list);

        let mut id: *mut u16 = null_mut();
        is(ask!(device, 5, &mut id => *mut *mut u16), S_OK, b"its id");
        check(text_length(id) == 55 && *id == b'{' as u16 && *id.add(16) == b'.' as u16, b"which is {0.0.0.00000000}.{...}");
        p = null_mut();
        is(ask!(e, 5, id => *const u16, &mut p => *mut Pointer), S_OK, b"found again by it");
        check(also(p, &DEVICE) && also(p, &ENDPOINT), b"an IMMDevice and an IMMEndpoint");
        release(p);
        for i in 0..55 {
            if (b'a' as u16..=b'f' as u16).contains(&*id.add(i)) {
                *id.add(i) -= 32;
            }
        }
        is(ask!(e, 5, id => *const u16, &mut p => *mut Pointer), S_OK, b"and in capitals");
        release(p);
        CoTaskMemFree(id as Pointer);
        let mut n = 0;
        is(ask!(device, 6, &mut n => *mut u32), S_OK, b"its state");
        check_val(n == 1, b"which is active", n as u64);
        is(ask!(device, 6, null_mut() => *mut u32), E_POINTER, b"to nowhere: E_POINTER");
        let mut end = null_mut();
        ask!(device, 0, &ENDPOINT => *const Guid, &mut end => *mut Pointer);
        n = 9;
        ask!(end, 3, &mut n => *mut u32);
        check(n == 0, b"it plays, and does not record");
        release(end);
        for iid in [&CLIENT, &CLIENT2, &CLIENT3, &MANAGER2, &ENDPOINT_VOLUME, &METER] {
            p = null_mut();
            let r = ask!(device, 3, iid => *const Guid, 0 => u32, null_mut() => Pointer, &mut p => *mut Pointer);
            check_val(r == S_OK && !p.is_null(), b"activated as a client, a session manager, a volume, a meter", r as u64);
            release(p);
        }
        for iid in [&IID_IUNKNOWN, &RENDER] {
            p = 1 as Pointer;
            let r = ask!(device, 3, iid => *const Guid, 1 => u32, null_mut() => Pointer, &mut p => *mut Pointer);
            check_val(r == E_NOINTERFACE && p.is_null(), b"but as nothing else: E_NOINTERFACE", r as u64);
        }
        is(ask!(device, 3, &CLIENT => *const Guid, 1 => u32, null_mut() => Pointer, null_mut() => *mut Pointer), E_POINTER, b"activated to nowhere: E_POINTER");
    }
}

#[repr(C)]
struct Key(Guid, u32);

#[repr(C)]
struct Variant {
    kind: u16,
    _rest: [u16; 3],
    a: u64,
    b: *mut u8,
}

unsafe fn property(store: Pointer, set: Guid, id: u32) -> Variant {
    unsafe {
        let mut v = Variant { kind: 0xFFFF, _rest: [0; 3], a: 0, b: null_mut() };
        ask!(store, 5, &Key(set, id) => *const Key, &mut v => *mut Variant);
        v
    }
}

unsafe fn properties(device: Pointer) {
    section(b"what the device says of itself");
    const NAMES: Guid = guid(0xA45C_254E, 0xDF1C, 0x4EFD, [0x80, 0x20, 0x67, 0xD1, 0x46, 0xA8, 0x50, 0xE0]);
    const INTERFACE: Guid = guid(0x026E_516E, 0xB814, 0x414B, [0x83, 0xCD, 0x85, 0x6D, 0x6F, 0xEF, 0x48, 0x22]);
    const SPEAKER: Guid = guid(0x1DA5_D803, 0xD492, 0x4EDD, [0x8C, 0x23, 0xE0, 0xC0, 0xFF, 0xEE, 0x7F, 0x0E]);
    const FORMAT: Guid = guid(0xF19F_064D, 0x082C, 0x4E27, [0xBC, 0x73, 0x68, 0x82, 0xA1, 0xBB, 0x8E, 0x4C]);
    unsafe {
        let mut s = null_mut();
        is(ask!(device, 4, 3 => u32, &mut s => *mut Pointer), E_INVALIDARG, b"opened for a fourth thing: E_INVALIDARG");
        if !is(ask!(device, 4, 0 => u32, &mut s => *mut Pointer), S_OK, b"its properties") {
            return;
        }
        let mut n = 0;
        is(ask!(s, 3, &mut n => *mut u32), S_OK, b"how many");
        let mut key = Key(NAMES, 0);
        is(ask!(s, 4, 0 => u32, &mut key => *mut Key), S_OK, b"the first one's key");
        is(ask!(s, 4, n => u32, &mut key => *mut Key), E_INVALIDARG, b"one past the last: E_INVALIDARG");
        is(ask!(s, 3, null_mut() => *mut u32), E_POINTER, b"how many, to nowhere: E_POINTER");
        for (set, id) in [(NAMES, 2), (NAMES, 14), (INTERFACE, 2), (SPEAKER, 4)] {
            let v = property(s, set, id);
            check_val(v.kind == 31 && text_length(v.a as *const u16) > 3, b"a name of it, or its GUID, as text", v.kind as u64);
            CoTaskMemFree(v.a as Pointer);
        }
        let v = property(s, SPEAKER, 0);
        check_val(v.kind == 19 && v.a as u32 <= 10, b"its form, as a number", v.a);
        let v = property(s, FORMAT, 0);
        let f = v.b as *const Format;
        check(v.kind == 65 && v.a as u32 >= 18 && (*f).channels >= 1 && (*f).rate >= 8000, b"its own format, as a WAVEFORMATEX");
        CoTaskMemFree(v.b as Pointer);
        let v = property(s, NAMES, 9999);
        check(v.kind == 0, b"something it has nothing to say of: empty, and no error");
        let v = Variant { kind: 19, _rest: [0; 3], a: 1, b: null_mut() };
        is(ask!(s, 6, &Key(SPEAKER, 0) => *const Key, &v => *const Variant), 0x8007_0005, b"set by a program: E_ACCESSDENIED");
        is(ask!(s, 7), S_OK, b"and committed");
        release(s);
    }
}

unsafe fn before(device: Pointer) {
    section(b"a client before it is set up");
    unsafe {
        let c = client(device);
        if !check(!c.is_null(), b"an IAudioClient3") {
            return;
        }
        let mut n = 0u64;
        for i in [4, 5, 6] {
            is(ask!(c, i, &mut n => *mut u64), NOT_INITIALIZED, b"its size, latency and padding: AUDCLNT_E_NOT_INITIALIZED");
        }
        for i in [10, 11, 12] {
            is(ask!(c, i), NOT_INITIALIZED, b"start, stop and reset: AUDCLNT_E_NOT_INITIALIZED");
        }
        is(ask!(c, 13, 8 as Pointer => Pointer), NOT_INITIALIZED, b"an event: AUDCLNT_E_NOT_INITIALIZED");
        let mut p = 1 as Pointer;
        let r = ask!(c, 14, &RENDER => *const Guid, &mut p => *mut Pointer);
        check_val(r == NOT_INITIALIZED && p.is_null(), b"a service: AUDCLNT_E_NOT_INITIALIZED, and null", r as u64);

        let mut f: *mut Format = null_mut();
        is(ask!(c, 8, &mut f => *mut *mut Format), S_OK, b"the mixer's format");
        let mix = *f;
        CoTaskMemFree(f as Pointer);
        let float = guid(3, 0, 0x10, [0x80, 0, 0, 0xAA, 0, 0x38, 0x9B, 0x71]);
        let (tag, bits, kind) = (mix.tag, mix.bits, mix.kind);
        check(tag == 0xFFFE && bits == 32 && kind == float, b"is of 32-bit floats, and extensible");
        let (mut usual, mut least) = (0i64, 0i64);
        is(ask!(c, 9, &mut usual => *mut i64, &mut least => *mut i64), S_OK, b"its period");
        check_val(usual == 10 * MS && least > 0 && least <= usual, b"ten milliseconds", usual as u64);
        is(ask!(c, 9, null_mut() => *mut i64, null_mut() => *mut i64), E_POINTER, b"to nowhere: E_POINTER");

        let mut yes = 9;
        is(ask!(c, 15, 0 => u32, &mut yes => *mut i32), S_OK, b"whether the hardware mixes");
        check(yes == 0, b"it does not");
        is(ask!(c, 16, &[16u32, 0, 3, 0] => *const [u32; 4]), S_OK, b"told it plays a game's sounds");
        is(ask!(c, 16, &[12u32, 0, 3, 0] => *const [u32; 4]), S_OK, b"in the shorter form");
        is(ask!(c, 16, &[16u32, 0, 99, 0] => *const [u32; 4]), E_INVALIDARG, b"or a kind there is none of: E_INVALIDARG");
        is(ask!(c, 16, &[7u32, 0, 3, 0] => *const [u32; 4]), E_INVALIDARG, b"or in no form at all: E_INVALIDARG");
        is(ask!(c, 16, null() => *const [u32; 4]), E_POINTER, b"or nothing: E_POINTER");

        let mut at = [0u32; 4];
        let [a, b, l, m] = &mut at;
        let r = ask!(c, 18, &mix => *const Format, a => *mut u32, b => *mut u32, l => *mut u32, m => *mut u32);
        is(r, S_OK, b"the periods it can have");
        check(at[0] == mix.rate / 100 && at[2] <= at[0] && at[0] <= at[3], b"ten milliseconds of frames among them");
        let slow = format(PCM, 2, 44_100, 16);
        let [a, b, l, m] = &mut at;
        let r = ask!(c, 18, &slow => *const Format, a => *mut u32, b => *mut u32, l => *mut u32, m => *mut u32);
        is(r, UNSUPPORTED_FORMAT, b"for a rate that is not the mixer's: AUDCLNT_E_UNSUPPORTED_FORMAT");
        let mut period = 0;
        is(ask!(c, 19, &mut f => *mut *mut Format, &mut period => *mut u32), S_OK, b"and the one it has");
        check_val(period == mix.rate / 100, b"which is that", period as u64);
        CoTaskMemFree(f as Pointer);
        release(c);
    }
}

unsafe fn formats(device: Pointer) {
    section(b"formats");
    unsafe {
        let c = client(device);
        let mut near: *mut Format = null_mut();
        let supported = |f: &Format, near: &mut *mut Format| ask!(c, 7, 0 => u32, f => *const Format, near => *mut *mut Format);
        for (tag, channels, bits) in [(PCM, 2, 16), (PCM, 1, 8), (PCM, 2, 24), (PCM, 2, 32), (FLOAT, 2, 32), (FLOAT, 1, 32)] {
            near = 1 as *mut Format;
            let r = supported(&format(tag, channels, 48_000, bits), &mut near);
            check_val(r == S_OK && near.is_null(), b"any width and number of channels at the mixer's rate", r as u64);
        }
        for channels in [6u16, 8] {
            let mut f = format(PCM, channels, 48_000, 16);
            let r = supported(&f, &mut near);
            check_val(r == UNSUPPORTED_FORMAT && near.is_null(), b"more than two, without saying where they go: AUDCLNT_E_UNSUPPORTED_FORMAT", r as u64);
            is(begin(c, 0, 0, &f), E_INVALIDARG, b"and for a stream: E_INVALIDARG");
            f.tag = 0xFFFE;
            f.more = 22;
            f.valid = 16;
            f.mask = if channels == 6 { 0x3F } else { 0x63F };
            f.kind = guid(1, 0, 0x10, [0x80, 0, 0, 0xAA, 0, 0x38, 0x9B, 0x71]);
            is(supported(&f, &mut near), S_OK, b"but an extensible one that does");
        }
        for rate in [44_100, 22_050, 96_000] {
            near = null_mut();
            let r = supported(&format(PCM, 2, rate, 16), &mut near);
            check_val(r == S_FALSE && !near.is_null(), b"another rate: S_FALSE, and what would do", r as u64);
            if !near.is_null() {
                let rate = (*near).rate;
                check(rate == 48_000, b"which is the mixer's own");
                CoTaskMemFree(near as Pointer);
            }
        }
        let mut bad = format(PCM, 2, 48_000, 16);
        bad.bytes += 4;
        near = null_mut();
        is(supported(&bad, &mut near), S_FALSE, b"sizes that do not add up: S_FALSE");
        CoTaskMemFree(near as Pointer);
        let mut odd = format(FLOAT, 2, 48_000, 32);
        odd.align = 5;
        is(supported(&odd, &mut near), E_INVALIDARG, b"floats in frames of five bytes: E_INVALIDARG");
        is(supported(&format(PCM, 0, 48_000, 16), &mut near), E_INVALIDARG, b"no channels: E_INVALIDARG");
        let good = format(PCM, 2, 48_000, 16);
        is(ask!(c, 7, 0 => u32, null() => *const Format, &mut near => *mut *mut Format), E_POINTER, b"none: E_POINTER");
        is(ask!(c, 7, 0 => u32, &good => *const Format, null_mut() => *mut *mut Format), E_POINTER, b"nowhere for what would do: E_POINTER");

        is(begin(c, 0, 0, null()), E_POINTER, b"set up with no format: E_POINTER");
        is(begin(c, 1, 0, &good), INVALID_STREAM_FLAG, b"with a flag that is none: AUDCLNT_E_INVALID_STREAM_FLAG");
        is(begin(c, 0x1_0000, 0, &good), E_INVALIDARG, b"across processes without a session: E_INVALIDARG");
        is(begin(c, CONVERT_WELL, 0, &good), E_INVALIDARG, b"converted well but not converted: E_INVALIDARG");
        is(begin(c, 0, -1, &good), E_INVALIDARG, b"for less than no time: E_INVALIDARG");
        is(begin(c, 0, 0, &format(PCM, 2, 44_100, 16)), UNSUPPORTED_FORMAT, b"another rate, not converted: AUDCLNT_E_UNSUPPORTED_FORMAT");
        is(begin(c, CONVERT, 0, &bad), E_INVALIDARG, b"one that does not add up: E_INVALIDARG");
        is(begin(c, CONVERT, 0, &format(0x55, 2, 48_000, 16)), UNSUPPORTED_FORMAT, b"MP3: AUDCLNT_E_UNSUPPORTED_FORMAT");
        is(begin(c, 0, 0, &good), S_OK, b"and after all that, properly");
        is(begin(c, 0, 0, &good), ALREADY_INITIALIZED, b"but only once: AUDCLNT_E_ALREADY_INITIALIZED");
        release(c);
    }
}

unsafe fn lengths(device: Pointer) {
    section(b"how long the buffer is");
    unsafe {
        let own = format(FLOAT, 2, 48_000, 32);
        for (length, want) in [(0, 1056), (20, 1056), (30, 1440), (50, 2400), (100, 4800), (1000, 48_000), (10_000, 480_000)] {
            let n = buffer_of(device, 0, length * MS, &own);
            check_val(n == want, b"as long as asked for, and 22 ms at the least", n as u64);
        }
        // Converted well, which takes a longer filter, 52 frames more and
        // twice that at 96 kHz.
        for (rate, want, well) in [
            (44_100, 984, 1036), (22_050, 500, 552), (11_025, 258, 310), (8_000, 190, 242), (12_000, 278, 330),
            (16_000, 366, 418), (24_000, 542, 594), (32_000, 718, 770), (88_200, 1962, 2056), (96_000, 2136, 2238),
            (192_000, 4266, 4470), (384_000, 8526, 8934),
        ] {
            let f = format(PCM, 2, rate, 16);
            let n = buffer_of(device, CONVERT, 0, &f);
            check_val(n == want, b"at another rate, converted", n as u64);
            let n = buffer_of(device, CONVERT | CONVERT_WELL, 0, &f);
            check_val(n == well, b"and converted well", n as u64);
        }
        let n = buffer_of(device, CONVERT, 100 * MS, &format(PCM, 2, 44_100, 16));
        check_val(n == 4410, b"a tenth of a second at 44.1 kHz", n as u64);
        let n = buffer_of(device, CONVERT, 0, &format(PCM, 2, 400_000, 16));
        check_val(n == UNSUPPORTED_FORMAT, b"past 384 kHz: AUDCLNT_E_UNSUPPORTED_FORMAT", n as u64);
        let n = buffer_of(device, CONVERT, 0, &format(PCM, 9, 48_000, 16));
        check_val(n == E_INVALIDARG, b"nine channels: E_INVALIDARG", n as u64);
    }
}

unsafe fn filling(device: Pointer) {
    section(b"filling it");
    unsafe {
        let c = client(device);
        if !is(begin(c, 0, 0, &format(FLOAT, 2, 48_000, 32)), S_OK, b"a stream") {
            return;
        }
        let r = service(c, &RENDER);
        if !check(!r.is_null(), b"its IAudioRenderClient") {
            return;
        }
        for (iid, want) in [(&CAPTURE, WRONG_ENDPOINT_TYPE), (&ADJUSTMENT, E_INVALIDARG), (&DEVICE, E_NOINTERFACE)] {
            let mut p = 1 as Pointer;
            let got = ask!(c, 14, iid => *const Guid, &mut p => *mut Pointer);
            check_val(got == want && p.is_null(), b"what it has no service for, each with its own error", got as u64);
        }
        is(ask!(c, 14, &RENDER => *const Guid, null_mut() => *mut Pointer), E_POINTER, b"a service to nowhere: E_POINTER");
        let mut at: *mut u8 = 1 as *mut u8;
        let get = |n: u32, at: &mut *mut u8| ask!(r, 3, n => u32, at => *mut *mut u8);
        let give = |n: u32, flags: u32| ask!(r, 4, n => u32, flags => u32);
        is(give(10, 0), OUT_OF_ORDER, b"given back what was not taken: AUDCLNT_E_OUT_OF_ORDER");
        is(give(0, 0), S_OK, b"but nothing can be");
        is(get(0, &mut at), S_OK, b"none taken");
        check(at.is_null(), b"at null");
        is(ask!(r, 3, 1 => u32, null_mut() => *mut *mut u8), E_POINTER, b"taken to nowhere: E_POINTER");
        is(get(1057, &mut at), BUFFER_TOO_LARGE, b"more than there is: AUDCLNT_E_BUFFER_TOO_LARGE");
        is(get(480, &mut at), S_OK, b"ten milliseconds");
        check(!at.is_null(), b"somewhere");
        core::ptr::write_bytes(at, 0, 480 * 8);
        is(get(480, &mut at), OUT_OF_ORDER, b"and more before they are back: AUDCLNT_E_OUT_OF_ORDER");
        is(ask!(c, 12), BUFFER_OPERATION_PENDING, b"or a reset: AUDCLNT_E_BUFFER_OPERATION_PENDING");
        is(give(481, 0), INVALID_SIZE, b"given back more: AUDCLNT_E_INVALID_SIZE");
        is(give(480, 8), E_INVALIDARG, b"or with a flag there is none of: E_INVALIDARG");
        is(give(480, 0), S_OK, b"given back");
        let mut n = 0;
        is(ask!(c, 6, &mut n => *mut u32), S_OK, b"what waits to be played");
        check_val(n == 480, b"is that", n as u64);
        is(get(577, &mut at), BUFFER_TOO_LARGE, b"and leaves that much less room");
        get(576, &mut at);
        is(give(100, 2), S_OK, b"fewer given back than were taken, as silence");
        ask!(c, 6, &mut n => *mut u32);
        check_val(n == 580, b"counts for as many as were given", n as u64);
        let mut length = 1u64;
        is(ask!(c, 5, &mut length => *mut u64), S_OK, b"its latency");
        check_val(length == 0, b"is given as nought", length);

        let clock = service(c, &CLOCK);
        let (mut hz, mut place, mut when) = (0u64, 9u64, 0u64);
        is(ask!(clock, 3, &mut hz => *mut u64), S_OK, b"its clock");
        check_val(hz == 384_000, b"counts bytes", hz);
        ask!(clock, 4, &mut place => *mut u64, &mut when => *mut u64);
        check_val(place == 0, b"and stands at nought", place);
        is(ask!(clock, 4, null_mut() => *mut u64, null_mut() => *mut u64), E_POINTER, b"read to nowhere: E_POINTER");
        is(ask!(clock, 4, &mut place => *mut u64, null_mut() => *mut u64), S_OK, b"but the time may be left out");
        is(ask!(clock, 5, &mut n => *mut u32), S_OK, b"its kind");
        check_val(n == 1, b"is of a fixed rate", n as u64);
        check(also(clock, &CLOCK2), b"and it is an IAudioClock2");

        is(ask!(c, 13, null_mut() => Pointer), E_INVALIDARG, b"no event for a stream without: E_INVALIDARG");
        let event = CreateEventW(null_mut(), 0, 0, null());
        is(ask!(c, 13, event => Pointer), EVENTHANDLE_NOT_EXPECTED, b"one for it: AUDCLNT_E_EVENTHANDLE_NOT_EXPECTED");
        CloseHandle(event);
        is(ask!(c, 11), S_FALSE, b"stopped before it was started: S_FALSE");
        is(ask!(c, 10), S_OK, b"started");
        is(ask!(c, 10), NOT_STOPPED, b"and again: AUDCLNT_E_NOT_STOPPED");
        is(ask!(c, 12), NOT_STOPPED, b"reset as it runs: AUDCLNT_E_NOT_STOPPED");
        // 580 frames are twelve milliseconds.
        Sleep(200);
        ask!(c, 6, &mut n => *mut u32);
        check_val(n == 0, b"all of it is played in a while", n as u64);
        ask!(clock, 4, &mut place => *mut u64, null_mut() => *mut u64);
        check_val(place == 580 * 8, b"and the clock stands at the end of it", place);
        is(ask!(c, 11), S_OK, b"stopped");
        is(ask!(c, 11), S_FALSE, b"and again: S_FALSE");
        ask!(clock, 4, &mut place => *mut u64, null_mut() => *mut u64);
        check_val(place == 580 * 8, b"which the clock keeps", place);
        is(ask!(c, 12), S_OK, b"reset");
        ask!(clock, 4, &mut place => *mut u64, null_mut() => *mut u64);
        check_val(place == 0, b"and it is back at nought", place);
        release(clock);
        release(c);
        is(get(100, &mut at), S_OK, b"the render client outlives the client");
        give(0, 0);
        release(r);
    }
}

unsafe fn by_events(device: Pointer) {
    section(b"an event each period");
    unsafe {
        for rate in [48_000u32, 44_100] {
            let c = client(device);
            let more = if rate == 48_000 { 0 } else { CONVERT | CONVERT_WELL };
            if !is(begin(c, EVENT | more, 0, &format(PCM, 2, rate, 16)), S_OK, b"a stream that asks for events") {
                return;
            }
            is(ask!(c, 10), EVENTHANDLE_NOT_SET, b"started without one: AUDCLNT_E_EVENTHANDLE_NOT_SET");
            is(ask!(c, 13, null_mut() => Pointer), E_INVALIDARG, b"none: E_INVALIDARG");
            is(ask!(c, 13, 0x1234_5678 as Pointer => Pointer), 0x8007_0006, b"something else: E_HANDLE");
            let event = CreateEventW(null_mut(), 0, 0, null());
            is(ask!(c, 13, event => Pointer), S_OK, b"one");
            is(ask!(c, 13, event => Pointer), 0x8000_FFFF, b"and a second: E_UNEXPECTED");
            let r = service(c, &RENDER);
            let clock = service(c, &CLOCK);
            let mut size = 0;
            ask!(c, 4, &mut size => *mut u32);
            silence(r, size);
            is(ask!(c, 10), S_OK, b"started");
            let (mut hz, mut from, mut to, mut worst) = (0u64, 0u64, 0u64, 0u64);
            QueryPerformanceFrequency(&mut hz);
            let (mut waited, mut full) = (0, 0);
            let mut gaps = [0u64; 50];
            // The first few find their feet.
            for i in 0..56 {
                waited += (WaitForSingleObject(event, 1000) != 0) as u32;
                let before = to;
                QueryPerformanceCounter(&mut to);
                if i == 5 {
                    from = to;
                } else if i > 5 {
                    worst = (to - before).max(worst);
                    gaps[i - 6] = to - before;
                }
                let mut n = 0;
                ask!(c, 6, &mut n => *mut u32);
                full += (n == size) as u32;
                silence(r, size - n);
            }
            let mean = (to - from) * 1_000_000 / hz / 50;
            check_val(waited == 0, b"it is set again and again", waited as u64);
            // Not each and every time: a thread that was let run late finds
            // the event of the next period set already.
            check_val(full <= 10, b"and there is room when it is", full as u64);
            // The one in the middle, and not the mean: a thread let run
            // more than a period late finds two settings of the event as
            // one, and each period lost so is 200 us of the mean.
            //
            // To a millisecond: in the emulator single periods come 1.2 ms
            // from where they should on average, and the middle one of fifty
            // was more than 200 us off in 34 of 128 streams, on two kernels
            // alike. How long a period is to a hundredth is for the mean.
            gaps.sort_unstable();
            let middle = gaps[25] * 1_000_000 / hz;
            check_val((9_000..=11_000).contains(&middle), b"every ten milliseconds", middle);
            check_val((9_800..=10_700).contains(&mean), b"and no more than three of fifty lost", mean);
            say(b"        (");
            say_dec(mean);
            say(b" us apart, ");
            say_dec(worst * 1_000_000 / hz);
            say(b" at the most)\n");
            let (mut a, mut b, mut ta, mut tb, mut per) = (0u64, 0u64, 0u64, 0u64, 0u64);
            ask!(clock, 3, &mut per => *mut u64);
            ask!(clock, 4, &mut a => *mut u64, &mut ta => *mut u64);
            for _ in 0..20 {
                WaitForSingleObject(event, 1000);
                let mut n = 0;
                ask!(c, 6, &mut n => *mut u32);
                silence(r, size - n);
            }
            ask!(clock, 4, &mut b => *mut u64, &mut tb => *mut u64);
            // In hundred-nanosecond units, both.
            let (sound, time) = ((b - a) * 10_000_000 / per, tb - ta);
            check_val(sound.abs_diff(time) < 30_000, b"its clock goes as the time does", sound.abs_diff(time));
            ask!(c, 11);
            release(clock);
            release(r);
            release(c);
            CloseHandle(event);
        }
    }
}

unsafe fn volumes(device: Pointer) {
    section(b"a stream's volume");
    unsafe {
        let c = client(device);
        begin(c, 0, 0, &format(FLOAT, 2, 48_000, 32));
        let v = service(c, &STREAM_VOLUME);
        if !check(!v.is_null(), b"its IAudioStreamVolume") {
            return;
        }
        let (mut n, mut f) = (0, 0.0);
        ask!(v, 3, &mut n => *mut u32);
        check_val(n == 2, b"has two channels", n as u64);
        is(ask!(v, 4, 1 => u32, 0.5 => f32), S_OK, b"the right one half as loud");
        ask!(v, 5, 1 => u32, &mut f => *mut f32);
        check(f == 0.5, b"and it is");
        ask!(v, 5, 0 => u32, &mut f => *mut f32);
        check(f == 1.0, b"and the left as it was");
        is(ask!(v, 4, 2 => u32, 0.5 => f32), E_INVALIDARG, b"a third: E_INVALIDARG");
        is(ask!(v, 4, 0 => u32, 1.5 => f32), E_INVALIDARG, b"louder than it is: E_INVALIDARG");
        is(ask!(v, 6, 3 => u32, &[1.0f32; 3] => *const [f32; 3]), E_INVALIDARG, b"three at once: E_INVALIDARG");
        is(ask!(v, 5, 0 => u32, null_mut() => *mut f32), E_POINTER, b"read to nowhere: E_POINTER");
        let mut both = [0.0f32; 2];
        ask!(v, 7, 2 => u32, &mut both => *mut [f32; 2]);
        check(both == [1.0, 0.5], b"both read at once");
        release(v);
        release(c);
    }
}

unsafe fn session(device: Pointer) {
    section(b"the program's session");
    unsafe {
        let c = client(device);
        begin(c, 0, 0, &format(FLOAT, 2, 48_000, 32));
        let s = service(c, &CONTROL);
        if !check(!s.is_null(), b"its IAudioSessionControl") {
            return;
        }
        let mut n = 9;
        is(ask!(s, 3, &mut n => *mut u32), S_OK, b"its state");
        check_val(n == 0, b"is inactive while nothing runs", n as u64);
        is(ask!(s, 3, null_mut() => *mut u32), NULL_REF, b"to nowhere: RPC_X_NULL_REF_POINTER");
        let mut text: *mut u16 = null_mut();
        is(ask!(s, 4, &mut text => *mut *mut u16), S_OK, b"its name");
        check(*text == 0, b"is empty until it is given one");
        CoTaskMemFree(text as Pointer);
        is(ask!(s, 5, null() => *const u16, null() => *const Guid), NULL_REF, b"given none: RPC_X_NULL_REF_POINTER");
        for iid in [&CONTROL2, &SIMPLE, &CHANNEL_VOLUME, &METER] {
            check(also(s, iid), b"it is also its volume, and its meter");
        }
        let me = &raw const LISTENER as Pointer;
        is(ask!(s, 10, null_mut() => Pointer), E_POINTER, b"telling nobody of changes: E_POINTER");
        is(ask!(s, 10, me => Pointer), S_OK, b"telling somebody");
        ask!(c, 10);
        for _ in 0..100 {
            if STATE.load(SeqCst) == 1 {
                break;
            }
            Sleep(10);
        }
        check_val(STATE.load(SeqCst) == 1, b"who hears when it starts to play", STATE.load(SeqCst) as u64);
        ask!(s, 3, &mut n => *mut u32);
        check_val(n == 1, b"and it is active", n as u64);
        ask!(c, 11);
        is(ask!(s, 11, me => Pointer), S_OK, b"and no longer");

        let mut two = null_mut();
        ask!(s, 0, &CONTROL2 => *const Guid, &mut two => *mut Pointer);
        is(ask!(two, 14, &mut n => *mut u32), S_OK, b"whose it is");
        check(n == GetCurrentProcessId(), b"this program's");
        is(ask!(two, 15), S_FALSE, b"and not the system's sounds");
        is(ask!(two, 12, &mut text => *mut *mut u16), S_OK, b"what it is called for the settings");
        let n = text_length(text);
        let ends = |s: &[u8]| n >= s.len() && s.iter().enumerate().all(|(i, b)| *text.add(n - s.len() + i) == *b as u16);
        check(ends(b"%b{00000000-0000-0000-0000-000000000000}"), b"ends in the session's GUID");
        CoTaskMemFree(text as Pointer);
        release(two);

        let v = service(c, &SIMPLE);
        let mut f = -1.0;
        is(ask!(v, 4, &mut f => *mut f32), S_OK, b"its volume");
        check((0.0..=1.0).contains(&f), b"is between nought and one");
        is(ask!(v, 3, 1.1 => f32, null() => *const Guid), E_INVALIDARG, b"set past one: E_INVALIDARG");
        is(ask!(v, 3, -0.1 => f32, null() => *const Guid), E_INVALIDARG, b"or under nought: E_INVALIDARG");
        is(ask!(v, 4, null_mut() => *mut f32), NULL_REF, b"to nowhere: RPC_X_NULL_REF_POINTER");
        release(v);
        release(s);
        release(c);

        let mut m = null_mut();
        ask!(device, 3, &MANAGER2 => *const Guid, 1 => u32, null_mut() => Pointer, &mut m => *mut Pointer);
        let mut p = null_mut();
        is(ask!(m, 3, null() => *const Guid, 0 => u32, &mut p => *mut Pointer), S_OK, b"the session, from the manager");
        release(p);
        is(ask!(m, 5, &mut p => *mut Pointer), S_OK, b"and a list of them");
        let mut n = 0;
        is(ask!(p, 3, &mut n => *mut u32), S_OK, b"how many");
        check_val(n >= 1, b"are at least this one", n as u64);
        release(p);
        is(ask!(m, 6, null_mut() => Pointer), E_POINTER, b"telling nobody of new ones: E_POINTER");
        release(m);
    }
}

/// Only what changes nothing: the volume here is what is heard.
unsafe fn endpoint(device: Pointer) {
    section(b"the device's volume");
    unsafe {
        let mut v = null_mut();
        ask!(device, 3, &ENDPOINT_VOLUME => *const Guid, 1 => u32, null_mut() => Pointer, &mut v => *mut Pointer);
        if v.is_null() {
            return;
        }
        let (mut n, mut m) = (0, 0);
        is(ask!(v, 5, &mut n => *mut u32), S_OK, b"its channels");
        let (mut low, mut high, mut step) = (0.0f32, 1.0f32, 0.0f32);
        is(ask!(v, 20, &mut low => *mut f32, &mut high => *mut f32, &mut step => *mut f32), S_OK, b"how far it goes");
        check(low < -20.0 && high >= 0.0 && step > 0.0, b"from far down to all of it");
        let (mut whole, mut db) = (9.0f32, 9.0f32);
        is(ask!(v, 9, &mut whole => *mut f32), S_OK, b"where it stands");
        is(ask!(v, 8, &mut db => *mut f32), S_OK, b"and in decibels");
        check((0.0..=1.0).contains(&whole) && low <= db && db <= high, b"both within that");
        is(ask!(v, 7, 1.5 => f32, null() => *const Guid), E_INVALIDARG, b"set past one: E_INVALIDARG");
        is(ask!(v, 6, low - 1.0 => f32, null() => *const Guid), E_INVALIDARG, b"or lower than it goes: E_INVALIDARG");
        is(ask!(v, 13, n + 3 => u32, &mut whole => *mut f32), E_INVALIDARG, b"a channel it does not have: E_INVALIDARG");
        is(ask!(v, 16, &mut n => *mut u32, &mut m => *mut u32), S_OK, b"its steps");
        check_val(m == 51 && n < m, b"of which there are 51", m as u64);
        is(ask!(v, 3, null_mut() => Pointer), E_INVALIDARG, b"telling nobody of changes: E_INVALIDARG");
        release(v);
        ask!(device, 3, &METER => *const Guid, 1 => u32, null_mut() => Pointer, &mut v => *mut Pointer);
        let mut f = 9.0;
        is(ask!(v, 3, &mut f => *mut f32), S_OK, b"how loud it is now");
        check((0.0..=1.0).contains(&f), b"which is between nought and one");
        release(v);
    }
}

#[link(name = "winmm", kind = "raw-dylib")]
unsafe extern "system" {
    fn waveOutGetNumDevs() -> u32;
    fn waveOutGetDevCapsW(device: usize, caps: *mut u16, size: u32) -> u32;
    fn waveOutOpen(out: *mut Pointer, device: u32, format: *const Format, callback: usize, with: usize, flags: u32) -> u32;
    fn waveOutClose(wave: Pointer) -> u32;
    fn waveOutPrepareHeader(wave: Pointer, header: *mut Buffer, size: u32) -> u32;
    fn waveOutUnprepareHeader(wave: Pointer, header: *mut Buffer, size: u32) -> u32;
    fn waveOutWrite(wave: Pointer, header: *mut Buffer, size: u32) -> u32;
    fn waveOutReset(wave: Pointer) -> u32;
    fn waveOutPause(wave: Pointer) -> u32;
    fn waveOutRestart(wave: Pointer) -> u32;
    fn waveOutGetPosition(wave: Pointer, time: *mut [u32; 3], size: u32) -> u32;
}

/// WAVEHDR.
#[repr(C)]
struct Buffer {
    data: *const u8,
    length: u32,
    recorded: u32,
    user: usize,
    flags: u32,
    loops: u32,
    next: usize,
    reserved: usize,
}

/// How many times `waveOut` said each of its three things.
static SAID: [AtomicU32; 3] = [const { AtomicU32::new(0) }; 3];
unsafe extern "system" fn wave_says(_wave: Pointer, message: u32, with: usize, _header: usize, _: usize) {
    if with == 77 && (0x3BB..=0x3BD).contains(&message) {
        SAID[message as usize - 0x3BB].fetch_add(1, SeqCst);
    }
}

/// A tenth of a second of nothing, at 44.1 kHz.
static NOTHING: [u32; 4410] = [0; 4410];

fn buffer() -> Buffer {
    Buffer {
        data: &raw const NOTHING as *const u8, length: 4410 * 4, recorded: 0, user: 0, flags: 0, loops: 0, next: 0,
        reserved: 0,
    }
}

/// What the way before WASAPI answers, on the same device.
unsafe fn wave() {
    section(b"waveOut");
    const MAPPER: u32 = u32::MAX;
    unsafe {
        check(waveOutGetNumDevs() >= 1, b"there is a device");
        let mut caps = [0xEEEEu16; 42];
        is(waveOutGetDevCapsW(0, caps.as_mut_ptr(), 84), 0, b"what it can do");
        check(text_length(caps.as_ptr().add(4)) > 3 && caps[38] == 2, b"it has a name and two channels");
        is(waveOutGetDevCapsW(MAPPER as usize, caps.as_mut_ptr(), 84), 0, b"and so has the mapper");
        is(waveOutGetDevCapsW(99, caps.as_mut_ptr(), 84), 2, b"one there is none of: MMSYSERR_BADDEVICEID");
        is(waveOutGetDevCapsW(0, caps.as_mut_ptr(), 10), 11, b"to too little room: MMSYSERR_INVALPARAM");
        let good = format(PCM, 2, 44_100, 16);
        let mut h = 1 as Pointer;
        is(waveOutOpen(null_mut(), MAPPER, &good, 0, 0, 1), 0, b"whether it plays a format");
        is(waveOutOpen(null_mut(), MAPPER, &good, 0, 0, 0), 11, b"opened to nowhere: MMSYSERR_INVALPARAM");
        is(waveOutOpen(&mut h, 99, &good, 0, 0, 0), 2, b"one there is none of: MMSYSERR_BADDEVICEID");
        check(h.is_null(), b"and null");
        is(waveOutOpen(&mut h, MAPPER, &format(0x55, 2, 44_100, 16), 0, 0, 0), 32, b"for MP3: WAVERR_BADFORMAT");
        is(waveOutOpen(&mut h, MAPPER, &good, 0, 0, 4), 10, b"mapped, by the mapper: MMSYSERR_INVALFLAG");
        for f in [format(PCM, 1, 11_025, 8), format(PCM, 2, 48_000, 24), format(FLOAT, 2, 48_000, 32)] {
            is(waveOutOpen(&mut h, MAPPER, &f, 0, 0, 0), 0, b"opened for eight bits, 24, or floats");
            is(waveOutClose(h), 0, b"and closed");
        }
        is(waveOutClose(h), 5, b"and again: MMSYSERR_INVALHANDLE");

        let how = wave_says as unsafe extern "system" fn(Pointer, u32, usize, usize, usize) as usize;
        is(waveOutOpen(&mut h, MAPPER, &good, how, 77, 0x3_0000), 0, b"one that calls back");
        check(SAID[0].load(SeqCst) == 1, b"which it does on being opened");
        const SIZE: u32 = size_of::<Buffer>() as u32;
        let mut b = buffer();
        is(waveOutWrite(h, &mut b, SIZE), 34, b"a buffer not prepared: WAVERR_UNPREPARED");
        is(waveOutPrepareHeader(h, &mut b, 40), 11, b"half a header: MMSYSERR_INVALPARAM");
        is(waveOutPrepareHeader(h, &mut b, SIZE), 0, b"prepared");
        check(b.flags == 2, b"as it says");
        is(waveOutWrite(h, &mut b, SIZE), 0, b"written");
        let flags = &raw const b.flags;
        check(flags.read_volatile() == 0x12, b"and in the queue");
        is(waveOutWrite(h, &mut b, SIZE), 33, b"twice at once: WAVERR_STILLPLAYING");
        is(waveOutUnprepareHeader(h, &mut b, SIZE), 33, b"taken back as it plays: WAVERR_STILLPLAYING");
        is(waveOutClose(h), 33, b"closed as it plays: WAVERR_STILLPLAYING");
        let mut empty = Buffer { length: 0, ..buffer() };
        waveOutPrepareHeader(h, &mut empty, SIZE);
        is(waveOutWrite(h, &mut empty, SIZE), 0, b"an empty one after it");
        let done = |n: u32| {
            for _ in 0..200 {
                if SAID[2].load(SeqCst) >= n {
                    break;
                }
                Sleep(5);
            }
            SAID[2].load(SeqCst) == n
        };
        check(done(2), b"and it says of both that they are done");
        check(flags.read_volatile() == 3, b"which is in the buffer as well");
        Sleep(60);
        let mut time = [4u32, 0, 0];
        is(waveOutGetPosition(h, &mut time, 12), 0, b"where it is");
        check_val(time[1] == 4410 * 4, b"is after as many bytes", time[1] as u64);
        time[0] = 2;
        waveOutGetPosition(h, &mut time, 12);
        check_val(time[0] == 2 && time[1] == 4410, b"or samples", time[1] as u64);
        time[0] = 1;
        waveOutGetPosition(h, &mut time, 12);
        check(time[0] == 4, b"but not milliseconds: it says bytes instead");

        waveOutPause(h);
        waveOutWrite(h, &mut b, SIZE);
        Sleep(150);
        check(flags.read_volatile() == 0x12, b"held back, a buffer waits");
        waveOutRestart(h);
        check(done(3), b"and is played when it goes on");
        b.flags |= 0xC;
        b.loops = 3;
        let mut from = 0;
        QueryPerformanceCounter(&mut from);
        waveOutWrite(h, &mut b, SIZE);
        let all = done(4);
        let (mut to, mut hz) = (0, 0);
        QueryPerformanceCounter(&mut to);
        QueryPerformanceFrequency(&mut hz);
        let took = (to - from) * 1000 / hz;
        check_val(all && (250..450).contains(&took), b"three times round one: as long as three", took);
        b.flags &= !0xC;
        waveOutWrite(h, &mut b, SIZE);
        is(waveOutReset(h), 0, b"reset");
        check(SAID[2].load(SeqCst) == 5 && flags.read_volatile() == 3, b"it is given back before that returns");
        time[0] = 4;
        waveOutGetPosition(h, &mut time, 12);
        check(time[1] == 0, b"and all begins at nought");
        is(waveOutUnprepareHeader(h, &mut b, SIZE), 0, b"unprepared");
        is(waveOutClose(h), 0, b"closed");
        check(SAID[1].load(SeqCst) == 1, b"which it says too");
        is(waveOutReset(h), 5, b"a closed one: MMSYSERR_INVALHANDLE");

        let event = CreateEventW(null_mut(), 0, 0, null());
        is(waveOutOpen(&mut h, 0, &good, event as usize, 0, 0x5_0000), 0, b"one that sets an event");
        check(WaitForSingleObject(event, 0) == 0, b"which it does on being opened");
        b = buffer();
        waveOutPrepareHeader(h, &mut b, SIZE);
        waveOutWrite(h, &mut b, SIZE);
        check(WaitForSingleObject(event, 1000) == 0 && (&raw const b.flags).read_volatile() & 1 != 0, b"and when a buffer is done");
        waveOutReset(h);
        is(waveOutClose(h), 0, b"closed");
        CloseHandle(event);
    }
}

/// Muninn's own way in for a program that knows nothing of Windows: a file
/// that is the loudspeaker. Windows has none, and there this asks nothing.
unsafe fn by_file() {
    unsafe {
        let open = || CreateFileA(c"\\\\.\\audio".as_ptr() as *const u8, 0x4000_0000, 0, null_mut(), 3, 0, null_mut());
        let two = [open(), open()];
        if two[0] as isize == -1 {
            return;
        }
        section(b"the file called audio");
        check(two[1] as isize != -1 && two[0] != two[1], b"opened twice, since it is mixed");
        for h in two {
            let (mut wrote, mut ok) = (0, true);
            for _ in 0..4 {
                let mut n = 0;
                ok &= WriteFile(h, &raw const NOTHING as *const u8, 2050, &mut n, null_mut()) != 0;
                wrote += n;
            }
            // Whole frames only.
            check_val(ok && wrote == 4 * 2048, b"written to", wrote as u64);
        }
        for h in two {
            check(CloseHandle(h) == 1, b"and closed");
        }
    }
}

unsafe fn threads() {
    section(b"threads that play");
    unsafe {
        let mut index = 0;
        let h = AvSetMmThreadCharacteristicsA(c"Pro Audio".as_ptr() as *const u8, &mut index);
        check(!h.is_null() && index != 0, b"a thread for \"Pro Audio\"");
        let mut other = 0;
        let twice = AvSetMmThreadCharacteristicsW(w!("Audio").as_ptr(), &mut other);
        check_val(twice.is_null() && last_error() == 1552, b"and for another task: ERROR_THREAD_ALREADY_IN_TASK", last_error() as u64);
        for p in -2..=2 {
            check(AvSetMmThreadPriority(h, p) == 1, b"its priority");
        }
        check(AvSetMmThreadPriority(h, 3) == 0 && last_error() == 87, b"higher than there is: ERROR_INVALID_PARAMETER");
        let mut n = 0;
        check(AvQuerySystemResponsiveness(h, &mut n) == 1 && n <= 100, b"what is kept for the rest");
        check(AvRevertMmThreadCharacteristics(h) == 1, b"and it is as it was");
        check(AvRevertMmThreadCharacteristics(h) == 0 && last_error() == 6, b"but only once: ERROR_INVALID_HANDLE");
        check(AvRevertMmThreadCharacteristics(null_mut()) == 0 && last_error() == 6, b"none: ERROR_INVALID_HANDLE");
        for name in [&w!("Low Latency")[..], &w!("")[..]] {
            index = 0;
            let h = AvSetMmThreadCharacteristicsW(name.as_ptr(), &mut index);
            check_val(h.is_null() && last_error() == 1550, b"a task there is none of: ERROR_INVALID_TASK_NAME", last_error() as u64);
        }
        index = 0;
        let h = AvSetMmThreadCharacteristicsW(w!("GAMES").as_ptr(), &mut index);
        check(!h.is_null(), b"names in capitals");
        AvRevertMmThreadCharacteristics(h);
        index = 0;
        let h = AvSetMmMaxThreadCharacteristicsW(w!("Audio").as_ptr(), w!("Games").as_ptr(), &mut index);
        check(!h.is_null(), b"two tasks at once");
        AvRevertMmThreadCharacteristics(h);

        let me = GetCurrentThread();
        check(GetThreadPriority(me) == 0, b"a thread's priority is normal");
        for p in [15, -2, 2, 0] {
            check(SetThreadPriority(me, p) == 1 && GetThreadPriority(me) == p, b"until it is set");
        }
        check(SetThreadPriority(me, 7) == 0 && last_error() == 87, b"to one there is: else ERROR_INVALID_PARAMETER");
    }
}
