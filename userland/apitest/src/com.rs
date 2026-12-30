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
    fn RegisterDragDrop(window: Pointer, target: Pointer) -> u32;
    fn RevokeDragDrop(window: Pointer) -> u32;
    fn DoDragDrop(data: Pointer, source: Pointer, allowed: u32, effect: *mut u32) -> u32;
    fn CoAllowSetForegroundWindow(object: Pointer, reserved: Pointer) -> u32;
    fn CoRegisterMessageFilter(filter: Pointer, old: *mut Pointer) -> u32;
    fn CoIncrementMTAUsage(cookie: *mut Pointer) -> u32;
    fn CoDecrementMTAUsage(cookie: Pointer) -> u32;
    fn CoGetApartmentType(kind: *mut i32, qualifier: *mut i32) -> u32;
    fn StringFromCLSID(id: *const Guid, out: *mut *mut u16) -> u32;
    fn CoTaskMemFree(at: Pointer);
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

/// What a browser asks as it makes its window: a place to drop on, and
/// a few things about its apartment.
unsafe extern "system" fn dragging(_: Pointer) -> u32 {
    #[link(name = "user32", kind = "raw-dylib")]
    unsafe extern "system" {
        fn CreateWindowExW(ex: u32, class: *const u16, name: *const u16, style: u32, x: i32, y: i32, w: i32, h: i32,
                           parent: Pointer, menu: Pointer, instance: Pointer, param: Pointer) -> Pointer;
        fn DestroyWindow(window: Pointer) -> i32;
    }
    const NOT_REGISTERED: u32 = 0x8004_0100;
    const ALREADY_REGISTERED: u32 = 0x8004_0101;
    const INVALID_WINDOW: u32 = 0x8004_0102;
    const E_OUTOFMEMORY: u32 = 0x8007_000E;
    const BOGUS: Pointer = 0x7F7F_7F00usize as Pointer;
    unsafe {
        // Any object will do: it is held, and here never called.
        let table: [*const c_void; 7] = [spy_query as *const c_void, spy_add as *const c_void, spy_release as *const c_void,
                                         NULL, NULL, NULL, NULL];
        let mut object = Spy { table: &table, references: 1, told: [(0, 0); 8], count: 0 };
        let at = &raw mut object;
        let window = CreateWindowExW(0, w!("STATIC").as_ptr(), w!("drop").as_ptr(), 0x8000_0000, 0, 0, 50, 50, NULL, NULL, NULL, NULL);

        let mut cookies = [NULL; 2];
        let (mut kind, mut qualifier) = (7, 7);
        let r = [CoIncrementMTAUsage(&mut cookies[0]), CoIncrementMTAUsage(&mut cookies[1]), CoGetApartmentType(&mut kind, &mut qualifier)];
        check_val(r == [S_OK; 3] && !cookies[0].is_null() && cookies[0] != cookies[1] && (kind, qualifier) == (1, 1),
                  b"CoIncrementMTAUsage: the multithreaded apartment is there, and this thread in it unasked", kind as u64);
        let r = [CoDecrementMTAUsage(cookies[0]), CoDecrementMTAUsage(cookies[1]), CoGetApartmentType(&mut kind, &mut qualifier)];
        check_val(r == [S_OK, S_OK, 0x8004_01F0], b"  until every cookie is given back", r[2] as u64);

        // Without OLE set up on the thread it fails; how, on Windows,
        // depends on what other threads have done before.
        let before = CreateWindowExW(0, w!("STATIC").as_ptr(), w!("early").as_ptr(), 0x8000_0000, 0, 0, 50, 50, NULL, NULL, NULL, NULL);
        let r = RegisterDragDrop(before, at as Pointer);
        check_val(r >= 0x8000_0000, b"RegisterDragDrop on a thread that has not set OLE up is refused", r as u64);
        DestroyWindow(before);
        CoInitialize(NULL);
        let (mut kind, mut qualifier) = (7, 7);
        let r = CoGetApartmentType(&mut kind, &mut qualifier);
        check_val(r == S_OK && matches!(kind, 0 | 3) && qualifier == 0, b"CoGetApartmentType: an apartment of the thread's own", kind as u64);
        CoUninitialize();
        OleInitialize(NULL);
        let r = [RegisterDragDrop(window, NULL), RegisterDragDrop(NULL, at as Pointer), RegisterDragDrop(BOGUS, at as Pointer)];
        check_val(r == [E_INVALIDARG, INVALID_WINDOW, INVALID_WINDOW], b"  no object, and no window", r[1] as u64);
        let r = [RegisterDragDrop(window, at as Pointer), (*at).references as u32, RegisterDragDrop(window, at as Pointer),
                 (*at).references as u32];
        check_val(r == [S_OK, 2, ALREADY_REGISTERED, 2], b"  a window has one object, which is held", r[2] as u64);
        let r = [RevokeDragDrop(window), (*at).references as u32, RevokeDragDrop(window), RevokeDragDrop(BOGUS)];
        check_val(r == [S_OK, 1, NOT_REGISTERED, INVALID_WINDOW], b"RevokeDragDrop lets it go, once", r[2] as u64);

        let mut effect = 77;
        let r = [DoDragDrop(NULL, NULL, 1, &mut effect), DoDragDrop(at as Pointer, NULL, 1, &mut effect), effect];
        check_val(r == [E_INVALIDARG, E_INVALIDARG, 77], b"DoDragDrop of nothing, or from nobody", r[0] as u64);

        let mut old = 77 as Pointer;
        let r = [CoRegisterMessageFilter(at as Pointer, &mut old), old as usize as u32, (*at).references as u32];
        check_val(r == [S_OK, 0, 2], b"CoRegisterMessageFilter: kept, with none before it", r[1] as u64);
        let r = [CoRegisterMessageFilter(NULL, &mut old), (old == at as Pointer) as u32, (*at).references as u32];
        check_val(r == [S_OK, 1, 2], b"  and handed back with the hold on it", r[2] as u64);
        (*at).references -= 1;

        let r = [CoAllowSetForegroundWindow(NULL, NULL), CoAllowSetForegroundWindow(at as Pointer, NULL)];
        check_val(r == [E_INVALIDARG, E_NOINTERFACE], b"CoAllowSetForegroundWindow for an object of this program's own", r[1] as u64);
        let id = Guid { data1: 0x0403_0201, data2: 0x0605, data3: 0x0807, data4: [9, 10, 11, 12, 13, 14, 15, 16] };
        let mut text = core::ptr::null_mut();
        let r = [StringFromCLSID(&id, &mut text), StringFromCLSID(&id, core::ptr::null_mut())];
        check_val(r == [S_OK, E_INVALIDARG] && crate::wide_eq(text, "{04030201-0605-0807-090A-0B0C0D0E0F10}"),
                  b"StringFromCLSID: a class's number in braces", r[0] as u64);
        CoTaskMemFree(text as Pointer);
        OleUninitialize();
        DestroyWindow(window);
        0
    }
}

/// A thread in the apartment many share has no filter of its own.
unsafe extern "system" fn shared(_: Pointer) -> u32 {
    unsafe {
        CoInitializeEx(NULL, 0);
        let mut old = 77 as Pointer;
        let r = CoRegisterMessageFilter(NULL, &mut old);
        check_val(r == 0x8000_4021 && old as usize == 77, b"  a thread of the shared apartment has none: CO_E_NOT_SUPPORTED", r as u64);
        CoUninitialize();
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

        compound(out);
        check(release(out) == 0, b"the byte array goes");
    }
}

/// An `IStorage`.
#[derive(Clone, Copy)]
struct Storage(Pointer);

/// For reading and writing, and for one at a time.
const STGM_OPEN: u32 = 0x12;
const STGM_CREATE: u32 = 0x1000;

impl Storage {
    /// CreateStream or CreateStorage.
    fn create(self, storage: bool, name: *const u16, mode: u32) -> (u32, Pointer) {
        type Create = unsafe extern "system" fn(Pointer, *const u16, u32, u32, u32, *mut Pointer) -> u32;
        let mut new = 5 as Pointer;
        unsafe {
            let create: Create = transmute(slot(self.0, if storage { 5 } else { 3 }));
            (create(self.0, name, mode, 0, 0, &mut new), new)
        }
    }

    fn open_stream(self, name: *const u16) -> (u32, Pointer) {
        type Open = unsafe extern "system" fn(Pointer, *const u16, Pointer, u32, u32, *mut Pointer) -> u32;
        let mut new = 5 as Pointer;
        unsafe {
            let open: Open = transmute(slot(self.0, 4));
            (open(self.0, name, NULL, STGM_OPEN, 0, &mut new), new)
        }
    }

    fn commit(self) -> u32 {
        unsafe {
            let commit: unsafe extern "system" fn(Pointer, u32) -> u32 = transmute(slot(self.0, 9));
            commit(self.0, 0)
        }
    }

    fn destroy(self, name: *const u16) -> u32 {
        unsafe {
            let destroy: unsafe extern "system" fn(Pointer, *const u16) -> u32 = transmute(slot(self.0, 12));
            destroy(self.0, name)
        }
    }

    fn rename(self, name: *const u16, to: *const u16) -> u32 {
        unsafe {
            let rename: unsafe extern "system" fn(Pointer, *const u16, *const u16) -> u32 =
                transmute(slot(self.0, 13));
            rename(self.0, name, to)
        }
    }

    fn copy_to(self, to: Storage) -> u32 {
        type Copy = unsafe extern "system" fn(Pointer, u32, *const Guid, *const *const u16, Pointer) -> u32;
        unsafe {
            let copy: Copy = transmute(slot(self.0, 7));
            copy(self.0, 0, core::ptr::null(), core::ptr::null(), to.0)
        }
    }

    /// The first letter and the kind of each thing inside, in order.
    fn inside(self) -> ([(u16, u32); 6], usize) {
        type List = unsafe extern "system" fn(Pointer, u32, Pointer, u32, *mut Pointer) -> u32;
        type Next = unsafe extern "system" fn(Pointer, u32, *mut [u64; 10], *mut u32) -> u32;
        let (mut found, mut count, mut list) = ([(0, 0); 6], 0, NULL);
        unsafe {
            let enumerate: List = transmute(slot(self.0, 11));
            if enumerate(self.0, 0, NULL, 0, &mut list) != S_OK {
                return (found, usize::MAX);
            }
            let next: Next = transmute(slot(list, 3));
            let (mut stat, mut got) = ([0u64; 10], 0);
            while count < 6 && next(list, 1, &mut stat, &mut got) == S_OK {
                found[count] = (*(stat[0] as *const u16), stat[1] as u32);
                crate::shell::free(stat[0] as Pointer);
                count += 1;
            }
            release(list);
        }
        (found, count)
    }
}

/// A compound file on a byte array.
fn compound(bytes: Pointer) {
    const STG_E_FILENOTFOUND: u32 = 0x8003_0002;
    const STG_E_ACCESSDENIED: u32 = 0x8003_0005;
    const STG_E_FILEALREADYEXISTS: u32 = 0x8003_0050;
    const STG_E_INVALIDNAME: u32 = 0x8003_00FC;
    const STG_E_INVALIDFLAG: u32 = 0x8003_00FF;
    const STG_E_REVERTED: u32 = 0x8003_0102;
    unsafe {
        let (mut root, mut second) = (5 as Pointer, 5 as Pointer);
        let result = StgCreateDocfileOnILockBytes(bytes, STGM_OPEN, 0, &mut root);
        check_val(result == STG_E_FILEALREADYEXISTS && root.is_null(),
                  b"StgCreateDocfileOnILockBytes without STGM_CREATE", result as u64);
        let result = StgCreateDocfileOnILockBytes(bytes, STGM_CREATE | 2, 0, &mut root);
        check_val(result == STG_E_INVALIDFLAG, b"  and for sharing", result as u64);
        let result = StgCreateDocfileOnILockBytes(bytes, STGM_CREATE | STGM_OPEN, 0, &mut root);
        if !check_val(result == S_OK, b"StgCreateDocfileOnILockBytes", result as u64) {
            return;
        }
        let root = Storage(root);

        // A short stream, a long one, and one in a storage.
        let (text, long, sub) = (w!("Text").as_ptr(), w!("Longer").as_ptr(), w!("Sub").as_ptr());
        let (result, made) = root.create(false, text, STGM_OPEN);
        check_val(result == S_OK, b"CreateStream", result as u64);
        let short = Stream(made);
        check(short.write(b"hello") == (S_OK, 5) && short.seek(1, 0) == (S_OK, 1), b"  which is written");
        let mut into = [0u8; 8];
        check(short.read(&mut into) == (S_OK, 4) && into == *b"ello\0\0\0\0", b"  and read");
        check(root.create(false, text, STGM_OPEN).0 == STG_E_ACCESSDENIED, b"  not made twice while it is open");
        check(root.open_stream(text).0 == STG_E_ACCESSDENIED, b"  nor opened twice");
        short.release();
        check(root.create(false, w!("tEXT").as_ptr(), STGM_OPEN).0 == STG_E_FILEALREADYEXISTS,
              b"  nor made over, in whatever case");
        let (result, made) = root.create(false, long, STGM_OPEN);
        if check_val(result == S_OK, b"a second stream", result as u64) {
            let mut all = true;
            for i in 0..1000u32 {
                all &= Stream(made).write(&i.wrapping_mul(0x0101_0101).to_le_bytes()).0 == S_OK;
                all &= Stream(made).write(&[i as u8; 8]).0 == S_OK;
            }
            check(all && Stream(made).stat() == (S_OK, 2, 12_000, STGM_OPEN), b"  of 12000 bytes");
            release(made);
        }
        check(root.create(false, w!("a/b").as_ptr(), STGM_OPEN).0 == STG_E_INVALIDNAME, b"a name with a slash");
        check(root.create(false, w!("12345678901234567890123456789012").as_ptr(), STGM_OPEN).0 == STG_E_INVALIDNAME,
              b"  or of 32 characters");
        check(root.open_stream(w!("none").as_ptr()).0 == STG_E_FILENOTFOUND, b"a stream there is not");

        let (result, made) = root.create(true, sub, STGM_OPEN);
        check_val(result == S_OK, b"CreateStorage", result as u64);
        let (result, inner) = Storage(made).create(false, text, STGM_OPEN);
        check_val(result == S_OK && Stream(inner).write(b"in").0 == S_OK, b"  and a stream in it", result as u64);
        release(made);
        check(Stream(inner).write(b"late").0 == STG_E_REVERTED, b"  which ends with its storage");
        release(inner);
        check(root.inside() == ([(b'S' as u16, 1), (b'T' as u16, 2), (b'L' as u16, 2), (0, 0), (0, 0), (0, 0)], 3),
              b"EnumElements: the shorter name first");

        // The file itself, by its first bytes and its length.
        check(root.commit() == S_OK, b"Commit");
        let read: unsafe extern "system" fn(Pointer, u64, *mut u8, u32, *mut u32) -> u32 = transmute(slot(bytes, 3));
        let (mut head, mut done) = ([0u8; 32], 0);
        read(bytes, 0, head.as_mut_ptr(), 32, &mut done);
        check(head[..8] == [0xD0, 0xCF, 0x11, 0xE0, 0xA1, 0xB1, 0x1A, 0xE1] && head[24..] == [0x3E, 0, 3, 0, 0xFE, 0xFF, 9, 0],
              b"  and the byte array is a compound file");

        // Into another.
        let mut other = NULL;
        CreateILockBytesOnHGlobal(NULL, 1, &mut other);
        let result = StgCreateDocfileOnILockBytes(other, STGM_CREATE | STGM_OPEN, 0, &mut second);
        check_val(result == S_OK, b"a second file", result as u64);
        let second = Storage(second);
        check(root.copy_to(second) == S_OK && second.inside() == root.inside(), b"CopyTo has all of it");
        let (result, made) = second.open_stream(long);
        if check_val(result == S_OK, b"  and the long stream", result as u64) {
            let copy = Stream(made);
            copy.seek(11_988, 0);
            check(copy.read(&mut into) == (S_OK, 8) && into == *b"\xE7\xEA\xEA\xEA\xE7\xE7\xE7\xE7",
                  b"  to its end");
            check(second.destroy(long) == S_OK && copy.read(&mut into).0 == STG_E_REVERTED, b"DestroyElement, open as it is");
            release(made);
        }
        check(second.rename(text, sub) == STG_E_ACCESSDENIED, b"RenameElement to one there is");
        check(second.rename(text, long) == S_OK && second.open_stream(text).0 == STG_E_FILENOTFOUND, b"  and to a new one");
        // A storage that is transacted: not there until it is committed.
        const STGM_TRANSACTED: u32 = 0x1_0000;
        let (result, made) = second.create(true, w!("Later").as_ptr(), STGM_TRANSACTED | STGM_OPEN);
        if check_val(result == S_OK, b"CreateStorage, transacted", result as u64) {
            let later = Storage(made);
            let one = later.create(false, text, STGM_OPEN);
            check(one.0 == S_OK && later.commit() == S_OK, b"  a stream in it, committed");
            let two = later.create(false, sub, STGM_OPEN);
            let revert: unsafe extern "system" fn(Pointer) -> u32 = transmute(slot(made, 10));
            check(two.0 == S_OK && later.inside().1 == 2 && revert(made) == S_OK && later.inside().1 == 1,
                  b"  and Revert goes back to that");
            check(Stream(two.1).write(b"x").0 == STG_E_REVERTED, b"  with what was open");
            release(one.1);
            release(two.1);
            release(made);
        }
        check(release(second.0) == 0 && release(other) == 0, b"  it goes");
        check(release(root.0) == 0, b"and the first");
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
    section(b"ole32: a window to drop on, and the apartment's odds and ends");
    on_a_thread(dragging, NULL);
    on_a_thread(shared, NULL);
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
