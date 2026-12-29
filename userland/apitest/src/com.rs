//! ole32, oleaut32 and bcrypt as Chromium uses them: initialising and who
//! is told of it, class ids, streams and byte arrays on an HGLOBAL, an
//! object handed to another thread, a clipboard's medium, and a provider
//! of random numbers. The answers are Windows 11's; this group runs there
//! as well (`apitest only com nowrite`).

use core::ffi::c_void;
use core::mem::transmute;

use crate::common::{Guid, IID_IUNKNOWN, add_ref, guid, ole, release, slot};
use crate::shell::{IID_ISEQUENTIALSTREAM, IID_ISTREAM, Pointer, Stream, stream};
use crate::{check, check_val, hardware_random, section, w};

#[repr(C)]
struct Medium {
    kind: u32,
    what: Pointer,
    owner: Pointer,
}

#[link(name = "ole32", kind = "raw-dylib")]
unsafe extern "system" {
    fn CoInitialize(reserved: Pointer) -> u32;
    fn CoInitializeEx(reserved: Pointer, model: u32) -> u32;
    fn CoUninitialize();
    fn OleInitialize(reserved: Pointer) -> u32;
    fn OleUninitialize();
    fn CoRegisterInitializeSpy(spy: Pointer, cookie: *mut u64) -> u32;
    fn CoRevokeInitializeSpy(cookie: u64) -> u32;
    fn CLSIDFromString(text: *const u16, out: *mut Guid) -> u32;
    fn CreateStreamOnHGlobal(block: Pointer, delete: i32, out: *mut Pointer) -> u32;
    fn GetHGlobalFromStream(stream: Pointer, out: *mut Pointer) -> u32;
    fn CreateILockBytesOnHGlobal(block: Pointer, delete: i32, out: *mut Pointer) -> u32;
    fn GetHGlobalFromILockBytes(bytes: Pointer, out: *mut Pointer) -> u32;
    fn StgCreateDocfileOnILockBytes(bytes: Pointer, mode: u32, reserved: u32, out: *mut Pointer) -> u32;
    fn CoMarshalInterThreadInterfaceInStream(iid: *const Guid, object: Pointer, out: *mut Pointer) -> u32;
    fn CoGetInterfaceAndReleaseStream(stream: Pointer, iid: *const Guid, out: *mut Pointer) -> u32;
    fn ReleaseStgMedium(medium: *mut Medium);
    fn OleDuplicateData(source: Pointer, format: u16, flags: u32) -> Pointer;
}

#[link(name = "oleaut32", kind = "raw-dylib")]
unsafe extern "system" {
    #[link_ordinal(4)]
    fn SysAllocStringLen(text: *const u16, length: u32) -> *mut u16;
    #[link_ordinal(6)]
    fn SysFreeString(text: *mut u16);
    #[link_ordinal(162)]
    fn LoadRegTypeLib(id: *const Guid, major: u16, minor: u16, locale: u32, out: *mut Pointer) -> u32;
    #[link_ordinal(314)]
    fn VarBstrCmp(a: *const u16, b: *const u16, locale: u32, flags: u32) -> u32;
}

#[link(name = "bcrypt", kind = "raw-dylib")]
unsafe extern "system" {
    fn BCryptOpenAlgorithmProvider(out: *mut Pointer, name: *const u16, by: *const u16, flags: u32) -> u32;
    fn BCryptCloseAlgorithmProvider(provider: Pointer, flags: u32) -> u32;
    fn BCryptGenRandom(provider: Pointer, buffer: *mut u8, length: u32, flags: u32) -> u32;
}

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn GlobalAlloc(flags: u32, bytes: usize) -> Pointer;
    fn GlobalFree(block: Pointer) -> Pointer;
    fn GlobalSize(block: Pointer) -> usize;
    fn GlobalLock(block: Pointer) -> *mut u8;
    fn GlobalUnlock(block: Pointer) -> i32;
    fn CreateThread(
        security: Pointer, stack: usize, start: unsafe extern "system" fn(Pointer) -> u32, with: Pointer, flags: u32,
        id: *mut u32,
    ) -> Pointer;
    fn WaitForSingleObject(handle: Pointer, milliseconds: u32) -> u32;
    fn GetExitCodeThread(thread: Pointer, code: *mut u32) -> i32;
    fn CloseHandle(handle: Pointer) -> i32;
}

const NULL: Pointer = core::ptr::null_mut();
const S_OK: u32 = 0;
const S_FALSE: u32 = 1;
const E_NOINTERFACE: u32 = 0x8000_4002;
const E_INVALIDARG: u32 = 0x8007_0057;
const RPC_E_CHANGED_MODE: u32 = 0x8001_0106;
const CO_E_CLASSSTRING: u32 = 0x8004_01F3;
const GMEM_MOVEABLE: u32 = 2;

/// Runs a group on a thread of its own, for what is kept by thread.
fn on_a_thread(f: unsafe extern "system" fn(Pointer) -> u32, with: Pointer) -> u32 {
    unsafe {
        let mut code = u32::MAX;
        let thread = CreateThread(NULL, 0, f, with, 0, core::ptr::null_mut());
        WaitForSingleObject(thread, 10_000);
        GetExitCodeThread(thread, &mut code);
        CloseHandle(thread);
        code
    }
}

// ---- an IInitializeSpy, which writes down what it is told --------------

#[repr(C)]
struct Spy {
    table: *const [*const c_void; 7],
    references: i32,
    told: [(u32, u32); 8],
    count: usize,
}

impl Spy {
    fn note(this: *mut Spy, what: u32, number: u32) {
        unsafe {
            if let Some(at) = (*this).told.get_mut((*this).count) {
                *at = (what, number);
            }
            (*this).count += 1;
        }
    }
}

unsafe extern "system" fn spy_query(this: *mut Spy, iid: *const Guid, out: *mut Pointer) -> u32 {
    unsafe {
        let known = *iid == IID_IUNKNOWN || *iid == ole(0x34);
        *out = if known { this as Pointer } else { NULL };
        (*this).references += known as i32;
        if known { S_OK } else { E_NOINTERFACE }
    }
}
unsafe extern "system" fn spy_add(this: *mut Spy) -> u32 {
    unsafe {
        (*this).references += 1;
        (*this).references as u32
    }
}
unsafe extern "system" fn spy_release(this: *mut Spy) -> u32 {
    unsafe {
        (*this).references -= 1;
        (*this).references as u32
    }
}
unsafe extern "system" fn before_init(this: *mut Spy, _: u32, count: u32) -> u32 {
    Spy::note(this, 1, count);
    S_OK
}
unsafe extern "system" fn after_init(this: *mut Spy, result: u32, _: u32, count: u32) -> u32 {
    Spy::note(this, 2, count);
    result
}
unsafe extern "system" fn before_uninit(this: *mut Spy, count: u32) -> u32 {
    Spy::note(this, 3, count);
    S_OK
}
unsafe extern "system" fn after_uninit(this: *mut Spy, count: u32) -> u32 {
    Spy::note(this, 4, count);
    S_OK
}

unsafe extern "system" fn revoke(cookie: Pointer) -> u32 {
    unsafe { CoRevokeInitializeSpy(*(cookie as *const u64)) }
}

unsafe extern "system" fn initialising(_: Pointer) -> u32 {
    unsafe {
        check(CoInitialize(NULL) == S_OK, b"CoInitialize is S_OK the first time on a thread");
        check(CoInitializeEx(NULL, 2) == S_FALSE, b"and S_FALSE after");
        check(CoInitializeEx(NULL, 0) == RPC_E_CHANGED_MODE, b"RPC_E_CHANGED_MODE for the other kind of apartment");
        check(OleInitialize(NULL) == S_OK && OleInitialize(NULL) == S_FALSE, b"OleInitialize counts its own");
        check(OleInitialize(1 as Pointer) == E_INVALIDARG, b"and refuses what is reserved");
        OleUninitialize();
        OleUninitialize();
        CoUninitialize();
        CoUninitialize();
        check(CoInitializeEx(NULL, 0) == S_OK, b"all undone, the thread may be the other kind");
        CoUninitialize();

        let table: [*const c_void; 7] = [
            spy_query as *const c_void, spy_add as *const c_void, spy_release as *const c_void,
            before_init as *const c_void, after_init as *const c_void, before_uninit as *const c_void,
            after_uninit as *const c_void,
        ];
        let mut spy = Spy { table: &table, references: 1, told: [(0, 0); 8], count: 0 };
        let at = &raw mut spy;
        let mut cookie = 0;
        check(CoRegisterInitializeSpy(NULL, &mut cookie) == E_INVALIDARG, b"CoRegisterInitializeSpy(NULL)");
        check(CoRegisterInitializeSpy(at as Pointer, &mut cookie) == S_OK, b"CoRegisterInitializeSpy");
        CoInitialize(NULL);
        CoUninitialize();
        let told = (&raw const (*at).told).read_volatile();
        check((*at).count == 4 && told[..4] == [(1, 0), (2, 1), (3, 1), (4, 0)], b"a spy is told before and after, with the count");
        let elsewhere = on_a_thread(revoke, &raw mut cookie as Pointer);
        check_val(elsewhere == E_INVALIDARG, b"another thread cannot revoke it", elsewhere as u64);
        check(CoRevokeInitializeSpy(cookie) == S_OK && (*at).references == 1, b"its own can, and it is let go");
        check(CoRevokeInitializeSpy(cookie) == E_INVALIDARG, b"once");
        CoInitialize(NULL);
        CoUninitialize();
        check((*at).count == 4, b"and is told no more");
        0
    }
}

fn class_ids() {
    let class = |text: *const u16| unsafe {
        let mut id = guid(9, 9, 9, [9; 8]);
        (CLSIDFromString(text, &mut id), id)
    };
    let id = guid(0x0002_0430, 0x1234, 0xABCD, [0xC0, 1, 2, 3, 4, 5, 6, 0x46]);
    let good = class(w!("{00020430-1234-ABCD-c001-020304050646}").as_ptr());
    check(good.0 == S_OK && good.1 == id, b"CLSIDFromString reads a class id");
    let refused = |text: *const u16| class(text).0 == CO_E_CLASSSTRING;
    check(refused(w!("{00020430-1234-ABCD-c001-020304050646").as_ptr()), b"not one without its last brace");
    check(refused(w!("{00020430-1234-ABCD-c001-020304050646} ").as_ptr()), b"nor with more after it");
    check(refused(w!("{0002043g-1234-ABCD-c001-020304050646}").as_ptr()), b"nor with what is no digit");
    check(refused(w!("{").as_ptr()) && refused(w!("").as_ptr()), b"nor less");
    check(refused(w!("Muninn.No.Such.Class").as_ptr()), b"nor a program id that is not registered");
    let null = class(core::ptr::null());
    check(null.0 == S_OK && null.1 == guid(0, 0, 0, [0; 8]), b"NULL is the null class");
}

fn blocks() {
    unsafe {
        let block = GlobalAlloc(GMEM_MOVEABLE, 6);
        let at = GlobalLock(block);
        for (i, &b) in b"abcdef".iter().enumerate() {
            at.add(i).write_volatile(b);
        }
        GlobalUnlock(block);
        let mut out = NULL;
        check(CreateStreamOnHGlobal(block, 0, core::ptr::null_mut()) == E_INVALIDARG, b"CreateStreamOnHGlobal with nowhere to put it");
        if !check(CreateStreamOnHGlobal(block, 1, &mut out) == S_OK, b"CreateStreamOnHGlobal") {
            return;
        }
        let s = Stream(out);
        stream(s, 0);
        let mut behind = NULL;
        check(GetHGlobalFromStream(s.0, &mut behind) == S_OK, b"GetHGlobalFromStream");
        let size = GlobalSize(behind);
        check_val(size == s.seek(0, 2).1 as usize, b"the block is as long as the stream", size as u64);
        check(GetHGlobalFromStream(NULL, &mut behind) == E_INVALIDARG, b"but not of no stream");
        check(s.release() == 0, b"it goes with the last reference");

        // ILockBytes.
        let mut out = NULL;
        if !check(CreateILockBytesOnHGlobal(NULL, 1, &mut out) == S_OK, b"CreateILockBytesOnHGlobal") {
            return;
        }
        let read: unsafe extern "system" fn(Pointer, u64, *mut u8, u32, *mut u32) -> u32 = transmute(slot(out, 3));
        let write: unsafe extern "system" fn(Pointer, u64, *const u8, u32, *mut u32) -> u32 = transmute(slot(out, 4));
        let resize: unsafe extern "system" fn(Pointer, u64) -> u32 = transmute(slot(out, 6));
        let stat: unsafe extern "system" fn(Pointer, *mut [u64; 10], u32) -> u32 = transmute(slot(out, 9));
        let mut done = 77;
        check(write(out, 4, b"XY".as_ptr(), 2, &mut done) == S_OK && done == 2, b"WriteAt past the end");
        let mut into = [0xCCu8; 8];
        let result = read(out, 0, into.as_mut_ptr(), 8, &mut done);
        check(result == S_OK && done == 6 && into == *b"\0\0\0\0XY\xCC\xCC", b"ReadAt gives what there is, the gap zero");
        check(read(out, 6, into.as_mut_ptr(), 8, &mut done) == S_OK && done == 0, b"and nothing past the end");
        let mut about = [7u64; 10];
        check(resize(out, 5) == S_OK && stat(out, &mut about, 1) == S_OK && about[1] as u32 == 3 && about[2] == 5, b"SetSize, and Stat says so");
        check(GetHGlobalFromILockBytes(out, &mut behind) == S_OK && GlobalSize(behind) == 5, b"GetHGlobalFromILockBytes");

        // A compound file is written or refused.
        const STGM_CREATE_READWRITE_EXCLUSIVE: u32 = 0x1012;
        let mut storage = 5 as Pointer;
        let result = StgCreateDocfileOnILockBytes(out, STGM_CREATE_READWRITE_EXCLUSIVE, 0, &mut storage);
        let answered = (result == S_OK) != storage.is_null();
        check_val(answered, b"StgCreateDocfileOnILockBytes gives a storage or an error", result as u64);
        if result == S_OK {
            release(storage);
        }
        check(release(out) == 0, b"the byte array goes");
    }
}

unsafe extern "system" fn read_there(stream: Pointer) -> u32 {
    unsafe {
        CoInitializeEx(NULL, 0);
        let mut object = NULL;
        let result = CoGetInterfaceAndReleaseStream(stream, &IID_ISTREAM, &mut object);
        let size = if result == S_OK { Stream(object).stat().2 as u32 } else { 0 };
        if !object.is_null() {
            release(object);
        }
        CoUninitialize();
        size
    }
}

fn marshalling() {
    unsafe {
        let count = |object: Pointer| {
            add_ref(object);
            release(object)
        };
        let mut object = NULL;
        CreateStreamOnHGlobal(NULL, 1, &mut object);
        Stream(object).write(b"0123456789");
        let mut note = NULL;
        let result = CoMarshalInterThreadInterfaceInStream(&IID_ISTREAM, object, &mut note);
        check_val(result == S_OK && !note.is_null(), b"CoMarshalInterThreadInterfaceInStream", result as u64);
        let mut back = NULL;
        let result = CoGetInterfaceAndReleaseStream(note, &IID_ISEQUENTIALSTREAM, &mut back);
        check_val(result == S_OK && back == object, b"on the same thread the object itself comes back", result as u64);
        release(back);
        let left = count(object);
        check_val(left == 1, b"and no more of it is held than before", left as u64);

        CoMarshalInterThreadInterfaceInStream(&IID_ISTREAM, object, &mut note);
        let size = on_a_thread(read_there, note);
        check_val(size == 10, b"and on another thread it can be used", size as u64);

        let mut out = 5 as Pointer;
        let result = CoMarshalInterThreadInterfaceInStream(&ole(0x109), object, &mut out);
        check(result == E_NOINTERFACE && out.is_null(), b"not by an interface it does not have");
        let mut empty = NULL;
        CreateStreamOnHGlobal(NULL, 1, &mut empty);
        let result = CoGetInterfaceAndReleaseStream(empty, &IID_ISTREAM, &mut out);
        check_val(result == 0x8003_001E, b"nothing in the stream: STG_E_READFAULT", result as u64);
        let mut junk = NULL;
        CreateStreamOnHGlobal(NULL, 1, &mut junk);
        Stream(junk).write(&[b'x'; 200]);
        Stream(junk).seek(0, 0);
        let result = CoGetInterfaceAndReleaseStream(junk, &IID_ISTREAM, &mut out);
        check_val(result == 0x8001_011D, b"something else in it: RPC_E_INVALID_OBJREF", result as u64);
        release(object);
    }
}

fn media() {
    unsafe {
        let count = |object: Pointer| {
            add_ref(object);
            release(object)
        };
        let mut owner = NULL;
        CreateStreamOnHGlobal(NULL, 1, &mut owner);
        let block = GlobalAlloc(GMEM_MOVEABLE, 16);
        add_ref(owner);
        let mut medium = Medium { kind: 1, what: block, owner };
        ReleaseStgMedium(&mut medium);
        check(medium.kind == 0 && medium.owner.is_null() && count(owner) == 1, b"ReleaseStgMedium releases the owner");
        check(GlobalSize(block) == 16, b"and leaves it its block");
        add_ref(owner);
        let mut medium = Medium { kind: 4, what: owner, owner: NULL };
        ReleaseStgMedium(&mut medium);
        check(medium.kind == 0 && count(owner) == 1, b"a stream is released");
        release(owner);

        GlobalLock(block).write_volatile(0x5A);
        GlobalUnlock(block);
        let copy = OleDuplicateData(block, 13, 0);
        let same = !copy.is_null() && copy != block && GlobalSize(copy) == 16 && GlobalLock(copy).read_volatile() == 0x5A;
        check(same, b"OleDuplicateData copies a block");
        GlobalUnlock(copy);
        let mut medium = Medium { kind: 1, what: copy, owner: NULL };
        ReleaseStgMedium(&mut medium);
        check(medium.kind == 0, b"without an owner the block is freed");
        check(OleDuplicateData(NULL, 13, 0).is_null(), b"and of nothing there is no copy");
        GlobalFree(block);
    }
}

fn automation() {
    unsafe {
        let id = guid(0x1234_5678, 0x1111, 0x2222, [0x33; 8]);
        let mut library = 5 as Pointer;
        let result = LoadRegTypeLib(&id, 1, 0, 0, &mut library);
        check_val(result == 0x8002_801D && library.is_null(), b"LoadRegTypeLib: TYPE_E_LIBNOTREGISTERED", result as u64);
        let text = |s: &[u16]| SysAllocStringLen(s.as_ptr(), s.len() as u32 - 1);
        let (a, b, upper) = (text(w!("abc")), text(w!("abd")), text(w!("ABC")));
        let (nul_a, nul_b) = (text(w!("a\0b")), text(w!("a\0c")));
        let compare = |x, y, flags| VarBstrCmp(x, y, 0x409, flags);
        check(compare(a, b, 0) == 0 && compare(b, a, 0) == 2 && compare(a, a, 0) == 1, b"VarBstrCmp: before, after, the same");
        check(compare(a, upper, 0) != 1 && compare(a, upper, 1) == 1, b"with and without regard to case");
        check(compare(nul_a, nul_b, 0) == 0, b"past a NUL");
        check(compare(core::ptr::null(), core::ptr::null(), 0) == 1 && compare(core::ptr::null(), a, 0) == 0, b"NULL is empty");
        for s in [a, b, upper, nul_a, nul_b] {
            SysFreeString(s);
        }
    }
}

fn random() {
    const STATUS_INVALID_HANDLE: u32 = 0xC000_0008;
    const STATUS_INVALID_PARAMETER: u32 = 0xC000_000D;
    const STATUS_NOT_FOUND: u32 = 0xC000_0225;
    unsafe {
        let mut provider = NULL;
        let none = core::ptr::null();
        let result = BCryptOpenAlgorithmProvider(&mut provider, w!("RNG").as_ptr(), none, 0);
        check_val(result == 0 && !provider.is_null(), b"BCryptOpenAlgorithmProvider(RNG)", result as u64);
        let mut bytes = [0u8; 16];
        // Without a generator in the processor there are no random bytes.
        let expected = if hardware_random() { 0 } else { 0xC000_0001 };
        check(BCryptGenRandom(provider, bytes.as_mut_ptr(), 16, 0) == expected, b"BCryptGenRandom takes its handle");
        check(BCryptGenRandom(0x81 as Pointer, bytes.as_mut_ptr(), 16, 0) == expected, b"and the pseudo-handle");
        check(BCryptGenRandom(provider, bytes.as_mut_ptr(), 16, 2) == STATUS_INVALID_PARAMETER, b"not with the flag for no handle");
        check(BCryptCloseAlgorithmProvider(provider, 0) == 0, b"BCryptCloseAlgorithmProvider");
        check(BCryptCloseAlgorithmProvider(0x81 as Pointer, 0) == STATUS_INVALID_HANDLE, b"a pseudo-handle is not closed");
        let mut other = NULL;
        check(BCryptOpenAlgorithmProvider(&mut other, w!("NOPE").as_ptr(), none, 0) == STATUS_NOT_FOUND, b"an algorithm there is not: STATUS_NOT_FOUND");
        check(BCryptOpenAlgorithmProvider(&mut other, w!("RNG").as_ptr(), w!("nope").as_ptr(), 0) == STATUS_NOT_FOUND, b"nor by a provider there is not");
        check(BCryptOpenAlgorithmProvider(&mut other, w!("RNG").as_ptr(), none, 8) == STATUS_INVALID_PARAMETER, b"nor as an HMAC");
    }
}

pub fn run() {
    section(b"ole32: initialising");
    on_a_thread(initialising, NULL);
    unsafe { CoInitializeEx(NULL, 0) };
    section(b"ole32: class ids");
    class_ids();
    section(b"ole32: streams and byte arrays on a block of memory");
    blocks();
    section(b"ole32: from thread to thread, and what the clipboard hands over");
    marshalling();
    media();
    section(b"oleaut32 and bcrypt, by what Chromium calls");
    automation();
    random();
    unsafe { CoUninitialize() };
}
