//! `combase.dll`: the Windows Runtime's strings and its activation
//! calls.
//!
//! Unity imports these through two API sets (read off UnityPlayer.dll's
//! import table): `api-ms-win-core-winrt-string-l1-1-0` for HSTRINGs and
//! `api-ms-win-core-winrt-l1-1-0` for `RoInitialize` and activation.
//! Windows resolves both sets to combase.dll, and so does Muninn's loader
//! (`stand_in_for` in kernel/src/user.rs) - so this is the library a
//! program asking for either finds, under the name Windows gives it.
//! The error set `api-ms-win-core-winrt-error-l1-1-0`, which IL2CPP's
//! runtime imports, maps here too.
//!
//! **HSTRING** is real. An HSTRING is an immutable UTF-16 string behind
//! an opaque handle; NULL is the empty string. Each handle points at a
//! 24-byte header - flags, length in characters, a pointer to the
//! characters, a reference count - and a heap string keeps its
//! characters, NUL-terminated, right after its header. A *reference*
//! string (`WindowsCreateStringReference`) puts the header in the
//! caller's HSTRING_HEADER, which is 24 bytes for exactly this, and
//! points at the caller's characters: no allocation, and nothing to free.
//! Duplicating a heap string adds a reference; duplicating a reference
//! string copies it to the heap, because the caller's buffer may not
//! outlive the copy. These are Microsoft's documented rules for each
//! function, errors included: E_INVALIDARG for a missing out-pointer,
//! E_POINTER for NULL characters with a non-zero length, and
//! E_INVALIDARG for a reference whose characters are not NUL-terminated
//! at the length given.
//!
//! **RoInitialize** keeps each thread's apartment as COM does: the first
//! call on a thread is S_OK, a later one of the same kind S_FALSE, one of
//! the other kind RPC_E_CHANGED_MODE; each successful call needs an
//! `RoUninitialize`. This is this library's own bookkeeping - Muninn's
//! ole32 does not keep apartments (`CoInitializeEx` there accepts every
//! model on every thread), so the two do not see each other's calls.
//!
//! **Activation** fails cleanly. Nothing here implements a Windows
//! Runtime class - not `Windows.Gaming.Input`, which Unity asks for at
//! start, nor any other - so `RoGetActivationFactory` and
//! `RoActivateInstance` clear their out-pointer and return
//! REGDB_E_CLASSNOTREG, the error Windows gives for a class that is not
//! registered on the machine. Unity takes that as "no gamepads through
//! WinRT" and carries on.
//!
//! **Errors.** `GetRestrictedErrorInfo` has none to give (S_FALSE, NULL);
//! `RoSetErrorReportingFlags` accepts its flags - they only say whether
//! errors are also reported to a debugger, and there is none attached.

#![no_std]
#![allow(non_snake_case)]

use core::ffi::c_void;
use core::sync::atomic::{AtomicI32, AtomicU32, Ordering};

#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetProcessHeap() -> *mut c_void;
    fn HeapAlloc(heap: *mut c_void, flags: u32, bytes: usize) -> *mut c_void;
    fn HeapFree(heap: *mut c_void, flags: u32, block: *mut c_void) -> i32;
    fn TlsAlloc() -> u32;
    fn TlsGetValue(slot: u32) -> *mut c_void;
    fn TlsSetValue(slot: u32, value: *mut c_void) -> i32;
}

const S_OK: i32 = 0;
const S_FALSE: i32 = 1;
const E_OUTOFMEMORY: i32 = 0x8007_000Eu32 as i32;
const E_INVALIDARG: i32 = 0x8007_0057u32 as i32;
const E_POINTER: i32 = 0x8000_4003u32 as i32;
const E_UNEXPECTED: i32 = 0x8000_FFFFu32 as i32;
const RPC_E_CHANGED_MODE: i32 = 0x8001_0106u32 as i32;
const REGDB_E_CLASSNOTREG: i32 = 0x8004_0154u32 as i32;

const DLL_PROCESS_ATTACH: u32 = 1;

static APARTMENT_SLOT: AtomicU32 = AtomicU32::new(u32::MAX);

#[unsafe(no_mangle)]
pub extern "system" fn DllMain(_module: *mut c_void, reason: u32, _reserved: *mut c_void) -> i32 {
    if reason == DLL_PROCESS_ATTACH {
        APARTMENT_SLOT.store(unsafe { TlsAlloc() }, Ordering::Relaxed);
    }
    1
}

// ---- HSTRING -------------------------------------------------------

/// The header behind every HSTRING. 24 bytes: the size of the
/// HSTRING_HEADER a caller provides for a reference string.
#[repr(C)]
pub struct Header {
    flags: u32,
    length: u32,
    text: *const u16,
    references: AtomicI32,
    _pad: u32,
}

const _: () = assert!(core::mem::size_of::<Header>() == 24);

/// The characters live in the caller's buffer and the header in the
/// caller's HSTRING_HEADER: nothing to free.
const REFERENCE: u32 = 1;

type Hstring = *mut Header;

/// The characters of the empty string, for a NULL HSTRING.
static EMPTY: u16 = 0;

/// A heap HSTRING holding `length` characters copied from `text`.
fn heap_string(text: *const u16, length: u32) -> Result<Hstring, i32> {
    let bytes = core::mem::size_of::<Header>() + (length as usize + 1) * 2;
    let block = unsafe { HeapAlloc(GetProcessHeap(), 0, bytes) } as *mut Header;
    if block.is_null() {
        return Err(E_OUTOFMEMORY);
    }
    unsafe {
        let chars = (block as *mut u8).add(core::mem::size_of::<Header>()) as *mut u16;
        for i in 0..length as usize {
            // Volatile, so this stays a loop and not a call to `memcpy`.
            chars.add(i).write_volatile(text.add(i).read_unaligned());
        }
        chars.add(length as usize).write_volatile(0);
        block.write(Header {
            flags: 0,
            length,
            text: chars,
            references: AtomicI32::new(1),
            _pad: 0,
        });
    }
    Ok(block)
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn WindowsCreateString(text: *const u16, length: u32, out: *mut Hstring) -> i32 {
    if out.is_null() {
        return E_INVALIDARG;
    }
    unsafe { out.write_unaligned(core::ptr::null_mut()) };
    if length == 0 {
        return S_OK;
    }
    if text.is_null() {
        return E_POINTER;
    }
    match heap_string(text, length) {
        Ok(h) => {
            unsafe { out.write_unaligned(h) };
            S_OK
        }
        Err(e) => e,
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn WindowsCreateStringReference(
    text: *const u16, length: u32, header: *mut Header, out: *mut Hstring,
) -> i32 {
    if out.is_null() || header.is_null() {
        return E_INVALIDARG;
    }
    unsafe { out.write_unaligned(core::ptr::null_mut()) };
    if length == 0 {
        return S_OK;
    }
    if text.is_null() {
        return E_POINTER;
    }
    // The characters must already be NUL-terminated at that length: the
    // raw buffer of an HSTRING is always a C string as well.
    if unsafe { text.add(length as usize).read_unaligned() } != 0 {
        return E_INVALIDARG;
    }
    unsafe {
        header.write_unaligned(Header {
            flags: REFERENCE,
            length,
            text,
            references: AtomicI32::new(0),
            _pad: 0,
        });
        out.write_unaligned(header);
    }
    S_OK
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn WindowsDeleteString(string: Hstring) -> i32 {
    if string.is_null() {
        return S_OK;
    }
    unsafe {
        if (*string).flags & REFERENCE != 0 {
            return S_OK;
        }
        if (*string).references.fetch_sub(1, Ordering::AcqRel) == 1 {
            HeapFree(GetProcessHeap(), 0, string as *mut c_void);
        }
    }
    S_OK
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn WindowsDuplicateString(string: Hstring, out: *mut Hstring) -> i32 {
    if out.is_null() {
        return E_INVALIDARG;
    }
    unsafe { out.write_unaligned(core::ptr::null_mut()) };
    if string.is_null() {
        return S_OK;
    }
    unsafe {
        if (*string).flags & REFERENCE != 0 {
            return match heap_string((*string).text, (*string).length) {
                Ok(h) => {
                    out.write_unaligned(h);
                    S_OK
                }
                Err(e) => e,
            };
        }
        (*string).references.fetch_add(1, Ordering::AcqRel);
        out.write_unaligned(string);
    }
    S_OK
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn WindowsGetStringRawBuffer(string: Hstring, length: *mut u32) -> *const u16 {
    let (text, n) = if string.is_null() {
        (&EMPTY as *const u16, 0)
    } else {
        unsafe { ((*string).text, (*string).length) }
    };
    if !length.is_null() {
        unsafe { length.write_unaligned(n) };
    }
    text
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn WindowsGetStringLen(string: Hstring) -> u32 {
    if string.is_null() { 0 } else { unsafe { (*string).length } }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn WindowsIsStringEmpty(string: Hstring) -> i32 {
    (unsafe { WindowsGetStringLen(string) } == 0) as i32
}

/// Ordinal comparison: code unit by code unit, then by length. -1, 0
/// or 1.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn WindowsCompareStringOrdinal(a: Hstring, b: Hstring, result: *mut i32) -> i32 {
    if result.is_null() {
        return E_INVALIDARG;
    }
    let (mut la, mut lb) = (0u32, 0u32);
    let ta = unsafe { WindowsGetStringRawBuffer(a, &mut la) };
    let tb = unsafe { WindowsGetStringRawBuffer(b, &mut lb) };
    let mut order = 0i32;
    for i in 0..la.min(lb) as usize {
        let (x, y) = unsafe { (ta.add(i).read_unaligned(), tb.add(i).read_unaligned()) };
        if x != y {
            order = if x < y { -1 } else { 1 };
            break;
        }
    }
    if order == 0 && la != lb {
        order = if la < lb { -1 } else { 1 };
    }
    unsafe { result.write_unaligned(order) };
    S_OK
}

// ---- RoInitialize --------------------------------------------------
//
// Each thread's state in one TLS slot: the low bits how many successful
// initialisations are outstanding, bit 31 which kind (set for
// single-threaded). Zero is "not initialised".

const RO_INIT_SINGLETHREADED: u32 = 0;
const RO_INIT_MULTITHREADED: u32 = 1;
const SINGLE: usize = 1 << 31;
const COUNT: usize = SINGLE - 1;

fn apartment() -> Option<(u32, usize)> {
    let slot = APARTMENT_SLOT.load(Ordering::Relaxed);
    if slot == u32::MAX {
        return None;
    }
    Some((slot, unsafe { TlsGetValue(slot) } as usize))
}

#[unsafe(no_mangle)]
pub extern "system" fn RoInitialize(kind: u32) -> i32 {
    if kind != RO_INIT_SINGLETHREADED && kind != RO_INIT_MULTITHREADED {
        return E_INVALIDARG;
    }
    let Some((slot, state)) = apartment() else { return E_UNEXPECTED };
    let single = if kind == RO_INIT_SINGLETHREADED { SINGLE } else { 0 };
    let count = state & COUNT;
    if count != 0 && state & SINGLE != single {
        return RPC_E_CHANGED_MODE;
    }
    if count == COUNT {
        return E_UNEXPECTED;
    }
    unsafe { TlsSetValue(slot, (single | (count + 1)) as *mut c_void) };
    if count == 0 { S_OK } else { S_FALSE }
}

#[unsafe(no_mangle)]
pub extern "system" fn RoUninitialize() {
    let Some((slot, state)) = apartment() else { return };
    let count = state & COUNT;
    if count == 0 {
        return;
    }
    let left = count - 1;
    let value = if left == 0 { 0 } else { (state & SINGLE) | left };
    unsafe { TlsSetValue(slot, value as *mut c_void) };
}

// ---- activation: no classes ----------------------------------------

#[unsafe(no_mangle)]
pub unsafe extern "system" fn RoGetActivationFactory(
    class: Hstring, _iid: *const u8, factory: *mut *mut c_void,
) -> i32 {
    if factory.is_null() {
        return E_POINTER;
    }
    unsafe { factory.write_unaligned(core::ptr::null_mut()) };
    if class.is_null() {
        return E_INVALIDARG;
    }
    REGDB_E_CLASSNOTREG
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn RoActivateInstance(class: Hstring, instance: *mut *mut c_void) -> i32 {
    if instance.is_null() {
        return E_POINTER;
    }
    unsafe { instance.write_unaligned(core::ptr::null_mut()) };
    if class.is_null() {
        return E_INVALIDARG;
    }
    REGDB_E_CLASSNOTREG
}

// ---- restricted error information -------------------------------

#[unsafe(no_mangle)]
pub unsafe extern "system" fn GetRestrictedErrorInfo(info: *mut *mut c_void) -> i32 {
    if info.is_null() {
        return E_POINTER;
    }
    unsafe { info.write_unaligned(core::ptr::null_mut()) };
    S_FALSE
}

#[unsafe(no_mangle)]
pub extern "system" fn RoSetErrorReportingFlags(_flags: u32) -> i32 {
    S_OK
}

// ---- the COM set, the WinRT buffer set, originating errors ----------
//
// Windows' API set schema sends `api-ms-win-core-com-l1-1-*` here, so a
// library that imports COM through the set (DirectStorage does, for
// `CoCreateGuid` and `CoCreateFreeThreadedMarshaler`) finds this library
// rather than ole32. On Windows the implementations are combase's and
// ole32 forwards; here they have always been ole32's, so these hand the
// call to ole32 and the two libraries give one answer.

#[link(name = "ole32", kind = "raw-dylib")]
unsafe extern "system" {
    #[link_name = "CoCreateGuid"]
    fn ole32_CoCreateGuid(out: *mut c_void) -> i32;
    #[link_name = "CoCreateFreeThreadedMarshaler"]
    fn ole32_CoCreateFreeThreadedMarshaler(outer: *mut c_void, out: *mut *mut c_void) -> i32;
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn CoCreateGuid(out: *mut c_void) -> i32 {
    unsafe { ole32_CoCreateGuid(out) }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn CoCreateFreeThreadedMarshaler(outer: *mut c_void, out: *mut *mut c_void) -> i32 {
    unsafe { ole32_CoCreateFreeThreadedMarshaler(outer, out) }
}

const E_NOTIMPL: i32 = 0x8000_4001u32 as i32;

/// `RoGetBufferMarshaler`: the marshaler for the Windows Runtime's
/// `IBuffer`, which moves a buffer's bytes between apartments and
/// processes. There is no marshalling here - one apartment, no other
/// process to talk to - so there is no marshaler to hand out: E_NOTIMPL
/// with the out-pointer cleared. (On Windows this set is wintypes.dll's;
/// there is no wintypes here, and kernel/src/apiset.rs sends it to this
/// library with the rest of the Windows Runtime's core.)
#[unsafe(no_mangle)]
pub unsafe extern "system" fn RoGetBufferMarshaler(out: *mut *mut c_void) -> i32 {
    if out.is_null() {
        return E_POINTER;
    }
    unsafe { out.write_unaligned(core::ptr::null_mut()) };
    E_NOTIMPL
}

/// `RoOriginateLanguageException` and its plainer neighbours: record an
/// error so a debugger or `GetRestrictedErrorInfo` can find it, and say
/// whether it was recorded. Nothing here keeps restricted error
/// information - `GetRestrictedErrorInfo` always has none - so nothing
/// was recorded and the answer is FALSE, which callers treat as "carry
/// on with the plain HRESULT".
#[unsafe(no_mangle)]
pub extern "system" fn RoOriginateLanguageException(_error: i32, _message: Hstring, _exception: *mut c_void) -> i32 {
    0
}

#[unsafe(no_mangle)]
pub extern "system" fn RoOriginateError(_error: i32, _message: Hstring) -> i32 {
    0
}

#[unsafe(no_mangle)]
pub extern "system" fn RoOriginateErrorW(_error: i32, _length: u32, _message: *const u16) -> i32 {
    0
}

#[unsafe(no_mangle)]
pub extern "system" fn RoTransformError(_old: i32, _new: i32, _message: Hstring) -> i32 {
    0
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    loop {
        core::hint::spin_loop();
    }
}
