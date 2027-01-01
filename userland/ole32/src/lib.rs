//! `ole32.dll`: COM - objects made from the library their class is in, and
//! the helpers that go with them.
//!
//! A program calls `CoInitialize` near the top of `main` whether or not
//! it will ever make an object, because a library it links might. The
//! initialise calls count as Windows' do (`init.rs`). A class is looked
//! for among Muninn's own and then in the registry (`class.rs`), and one
//! that is in neither is `REGDB_E_CLASSNOTREG`, an error every program
//! that uses COM optionally already knows how to take.
//!
//! The rest of the library is the part of COM that is not about
//! objects at all, and is real: the task allocator (`CoTaskMem*`), on
//! the process heap; GUIDs, made from the processor's random number
//! generator and written out the way the registry spells them; and
//! `PROPVARIANT`, the tagged value property stores trade in. The calls
//! that are about objects - a proxy's security, an agile reference, the
//! free-threaded marshaler - answer as one apartment with no proxies in
//! it would.
//!
//! What is made of memory is real too: a stream and a byte array on an
//! HGLOBAL (`common/stream.rs`, `lockbytes.rs`), a copy of a clipboard
//! handle and the end of a storage medium (`medium.rs`), and an object
//! handed to another thread by way of a stream (`marshal.rs`). So is a
//! new compound file (`docfile`).

#![no_std]
#![allow(non_snake_case)]

extern crate alloc;

#[path = "../../common/com.rs"]
mod com;
#[path = "../../common/heap.rs"]
mod heap;
mod class;
mod docfile;
mod drag;
mod init;
mod lock;
mod lockbytes;
mod marshal;
mod medium;
#[path = "../../common/stream.rs"]
mod stream;

use core::ffi::c_void;
use core::sync::atomic::{AtomicU32, AtomicUsize, Ordering};

use com::*;

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn GetProcessHeap() -> *mut c_void;
    fn HeapAlloc(heap: *mut c_void, flags: u32, bytes: usize) -> *mut c_void;
    fn HeapReAlloc(heap: *mut c_void, flags: u32, mem: *mut c_void, bytes: usize) -> *mut c_void;
    fn HeapFree(heap: *mut c_void, flags: u32, mem: *mut c_void) -> i32;
    fn LoadLibraryA(name: *const u8) -> *mut c_void;
    fn GetProcAddress(module: *mut c_void, name: *const u8) -> *mut c_void;
    fn GlobalSize(block: *mut c_void) -> usize;
    fn ExpandEnvironmentStringsW(from: *const u16, to: *mut u16, size: u32) -> u32;
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    loop {
        core::hint::spin_loop();
    }
}

const CO_E_CLASSSTRING: i32 = 0x8004_01F3u32 as i32;
const CO_E_NOT_SUPPORTED: i32 = 0x8000_4021u32 as i32;
const STG_E_INVALIDPARAMETER: i32 = 0x8003_0057u32 as i32;
const DISP_E_BADVARTYPE: i32 = 0x8002_0008u32 as i32;

const IID_ICLIENTSECURITY: Guid = ole(0x13D);
const IID_IAGILEREFERENCE: Guid =
    guid(0xC03F_6A43, 0x65A4, 0x9818, [0x98, 0x7E, 0xE0, 0xB8, 0x10, 0xD2, 0xA6, 0xF2]);
const IID_INOMARSHAL: Guid =
    guid(0xECC8_691B, 0xC1DB, 0x4DC0, [0x85, 0x5E, 0x65, 0xF6, 0xC5, 0x51, 0xAF, 0x49]);

// ---- apartments, and making objects -------------------------------------

/// Which kind of apartment the calling thread is in. There is one
/// apartment here in that nothing is ever marshalled between threads;
/// what a thread is told is what it asked to be, as on Windows, because
/// programs check.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn CoGetApartmentType(kind: *mut i32, qualifier: *mut i32) -> i32 {
    const APTTYPE_CURRENT: i32 = -1;
    const CO_E_NOTINITIALIZED: i32 = 0x8004_01F0u32 as i32;
    if kind.is_null() || qualifier.is_null() {
        return E_INVALIDARG;
    }
    let found = init::apartment();
    unsafe {
        let (is, how) = found.unwrap_or((APTTYPE_CURRENT, 0));
        *kind = is;
        *qualifier = how;
    }
    if found.is_some() { S_OK } else { CO_E_NOTINITIALIZED }
}

// ---- the task allocator ---------------------------------------------------
//
// The memory COM hands across an interface: one side allocates, the
// other frees, and neither knows the other's heap - so both use this
// one. On Windows it is a heap of its own; here it is the process heap,
// which is what anything allocating "compatibly" (shell32's folder
// paths, a PROPVARIANT's strings) can rely on.

/// A block of `bytes`, uninitialised. Zero bytes is a real, freeable
/// block rather than null, as documented.
#[unsafe(no_mangle)]
pub extern "win64" fn CoTaskMemAlloc(bytes: usize) -> *mut c_void {
    unsafe { HeapAlloc(GetProcessHeap(), 0, bytes) }
}

/// Grows or shrinks a block, moving it if it has to. A null block is
/// a fresh allocation; a size of zero frees the block and returns null.
/// On failure the original block is left as it was.
#[unsafe(no_mangle)]
pub extern "win64" fn CoTaskMemRealloc(at: *mut c_void, bytes: usize) -> *mut c_void {
    if at.is_null() {
        return CoTaskMemAlloc(bytes);
    }
    if bytes == 0 {
        CoTaskMemFree(at);
        return core::ptr::null_mut();
    }
    unsafe { HeapReAlloc(GetProcessHeap(), 0, at, bytes) }
}

/// Frees what `CoTaskMemAlloc` gave. Null is allowed and does nothing.
#[unsafe(no_mangle)]
pub extern "win64" fn CoTaskMemFree(at: *mut c_void) {
    if !at.is_null() {
        unsafe { HeapFree(GetProcessHeap(), 0, at) };
    }
}

// ---- GUIDs ----------------------------------------------------------------

#[path = "../../common/hwrandom.rs"]
mod hwrandom;

/// HRESULT_FROM_WIN32(ERROR_GEN_FAILURE): no random bits to be had.
const E_NO_RANDOM: i32 = 0x8007_001Fu32 as i32;

/// Sixteen random bytes from the one source every generator here uses:
/// the processor's RDRAND or RDSEED, as `bcrypt.dll` draws them. On a
/// machine with neither, nothing - a GUID made from a clock-seeded mix
/// can be predicted and so can collide with one somebody made on
/// purpose, and handing one out would be claiming a uniqueness it has
/// not got.
fn random_bytes() -> Option<[u8; 16]> {
    let mut b = [0u8; 16];
    unsafe { hwrandom::fill(b.as_mut_ptr(), 16) }.then_some(b)
}

/// A version-4 GUID, as RFC 4122 lays one out: 122 random bits, the
/// version (4, "random") in the top nibble of the third field, and the
/// variant (binary 10, "the RFC's") in the top two bits of the fourth.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn CoCreateGuid(out: *mut Guid) -> i32 {
    if out.is_null() {
        return E_INVALIDARG;
    }
    let Some(bytes) = random_bytes() else {
        return E_NO_RANDOM;
    };
    let mut a8 = [0u8; 8];
    let mut data4 = [0u8; 8];
    for i in 0..8 {
        a8[i] = bytes[i];
        data4[i] = bytes[8 + i];
    }
    let a = u64::from_le_bytes(a8);
    data4[0] = (data4[0] & 0x3F) | 0x80;
    let fresh = Guid {
        data1: a as u32,
        data2: (a >> 32) as u16,
        data3: (((a >> 48) as u16) & 0x0FFF) | 0x4000,
        data4,
    };
    unsafe { out.write_unaligned(fresh) };
    S_OK
}

/// Appends `digits` capital hex digits of `v` to a GUID's text.
fn put_hex(text: &mut [u16; 39], at: &mut usize, v: u64, digits: u32) {
    for k in (0..digits).rev() {
        text[*at] = b"0123456789ABCDEF"[((v >> (4 * k)) & 0xF) as usize] as u16;
        *at += 1;
    }
}

/// `{XXXXXXXX-XXXX-XXXX-XXXX-XXXXXXXXXXXX}` in capitals, the spelling
/// the registry uses. Returns the characters written including the
/// A class's GUID as text, in memory the caller frees.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn StringFromCLSID(id: *const Guid, out: *mut *mut u16) -> i32 {
    if id.is_null() || out.is_null() {
        return E_INVALIDARG;
    }
    let text = CoTaskMemAlloc(39 * 2) as *mut u16;
    unsafe {
        out.write_unaligned(text);
        if text.is_null() {
            return E_OUTOFMEMORY;
        }
        StringFromGUID2(id, text, 39);
    }
    S_OK
}

/// terminator - always 39 - or 0 when the buffer cannot hold them, in
/// which case nothing is written.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn StringFromGUID2(id: *const Guid, into: *mut u16, room: i32) -> i32 {
    if id.is_null() || into.is_null() || room < 39 {
        return 0;
    }
    let g = unsafe { id.read_unaligned() };
    let mut text = [0u16; 39];
    let mut at = 0;
    text[at] = b'{' as u16;
    at += 1;
    put_hex(&mut text, &mut at, g.data1 as u64, 8);
    for (v, digits) in [(g.data2, 4), (g.data3, 4)] {
        text[at] = b'-' as u16;
        at += 1;
        put_hex(&mut text, &mut at, v as u64, digits);
    }
    for (i, b) in g.data4.iter().enumerate() {
        if i == 0 || i == 2 {
            text[at] = b'-' as u16;
            at += 1;
        }
        put_hex(&mut text, &mut at, *b as u64, 2);
    }
    text[at] = b'}' as u16;
    // text[38] is already the terminator.
    for (i, c) in text.iter().enumerate() {
        unsafe { into.add(i).write_unaligned(*c) };
    }
    39
}

/// A digit's worth, or 0xFF.
fn hex_digit(c: u16) -> u8 {
    match c as u8 {
        d @ b'0'..=b'9' if c < 128 => d - b'0',
        d @ b'a'..=b'f' if c < 128 => d - b'a' + 10,
        d @ b'A'..=b'F' if c < 128 => d - b'A' + 10,
        _ => 0xFF,
    }
}

/// `{8-4-4-4-12}`, and nothing after it.
unsafe fn parse_guid(text: *const u16) -> Option<Guid> {
    const SHAPE: &[u8; 38] = b"{xxxxxxxx-xxxx-xxxx-xxxx-xxxxxxxxxxxx}";
    let mut digits = 0u128;
    for (i, &shape) in SHAPE.iter().enumerate() {
        // One that ends early stops here, at its NUL.
        let c = unsafe { text.add(i).read_unaligned() };
        if shape == b'x' {
            let digit = hex_digit(c);
            if digit == 0xFF {
                return None;
            }
            digits = digits << 4 | digit as u128;
        } else if c != shape as u16 {
            return None;
        }
    }
    if unsafe { text.add(SHAPE.len()).read_unaligned() } != 0 {
        return None;
    }
    Some(guid((digits >> 96) as u32, (digits >> 80) as u16, (digits >> 64) as u16, (digits as u64).to_be_bytes()))
}

/// The class a program id stands for: the `CLSID` key under its own.
unsafe fn registered(name: *const u16) -> Option<Guid> {
    let mut key = alloc::vec::Vec::new();
    unsafe {
        while name.add(key.len()).read_unaligned() != 0 {
            key.push(name.add(key.len()).read_unaligned());
        }
        key.extend("\\CLSID\0".encode_utf16());
        parse_guid(root_text(&key)?.as_ptr())
    }
}

/// What a key under HKEY_CLASSES_ROOT says, with a zero after it: its
/// default value, when that is text. advapi32 is loaded only when there is
/// something to look up.
unsafe fn root_text(name: &[u16]) -> Option<alloc::vec::Vec<u16>> {
    type Open = unsafe extern "system" fn(usize, *const u16, u32, u32, *mut usize) -> i32;
    type Query = unsafe extern "system" fn(usize, *const u16, *mut u32, *mut u32, *mut u16, *mut u32) -> i32;
    type Close = unsafe extern "system" fn(usize) -> i32;
    const HKEY_CLASSES_ROOT: usize = 0x8000_0000u32 as i32 as usize;
    const KEY_READ: u32 = 0x2_0019;
    const REG_SZ: u32 = 1;
    const REG_EXPAND_SZ: u32 = 2;
    unsafe {
        let library = LoadLibraryA(c"advapi32.dll".as_ptr() as *const u8);
        if library.is_null() {
            return None;
        }
        let open = GetProcAddress(library, c"RegOpenKeyExW".as_ptr() as *const u8);
        let value = GetProcAddress(library, c"RegQueryValueExW".as_ptr() as *const u8);
        let close = GetProcAddress(library, c"RegCloseKey".as_ptr() as *const u8);
        if open.is_null() || value.is_null() || close.is_null() {
            return None;
        }
        let open: Open = core::mem::transmute(open);
        let value: Query = core::mem::transmute(value);
        let close: Close = core::mem::transmute(close);
        let mut key = 0;
        if open(HKEY_CLASSES_ROOT, name.as_ptr(), 0, KEY_READ, &mut key) != 0 {
            return None;
        }
        // As long as a path may be, and a zero that is there whether or
        // not whoever wrote it wrote one.
        let mut text = alloc::vec![0u16; 1025];
        let (mut kind, mut bytes) = (0, 2048);
        let read = value(key, core::ptr::null(), core::ptr::null_mut(), &mut kind, text.as_mut_ptr(), &mut bytes);
        close(key);
        if read != 0 {
            return None;
        }
        match kind {
            REG_SZ => Some(text),
            REG_EXPAND_SZ => {
                let mut whole = alloc::vec![0u16; 1025];
                let n = ExpandEnvironmentStringsW(text.as_ptr(), whole.as_mut_ptr(), 1024);
                (n != 0 && n <= 1024).then_some(whole)
            }
            _ => None,
        }
    }
}

/// A class id as text, or a program id. NULL is the null class.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn CLSIDFromString(text: *const u16, out: *mut Guid) -> i32 {
    unsafe {
        if out.is_null() {
            return E_INVALIDARG;
        }
        out.write_unaligned(guid(0, 0, 0, [0; 8]));
        if text.is_null() {
            return S_OK;
        }
        let found = match text.read_unaligned() {
            0 => None,
            c if c == b'{' as u16 => parse_guid(text),
            _ => registered(text),
        };
        match found {
            Some(id) => {
                out.write_unaligned(id);
                S_OK
            }
            None => CO_E_CLASSSTRING,
        }
    }
}

// ---- streams ---------------------------------------------------------------

/// How much an HGLOBAL holds, as a stream can count it.
unsafe fn block_size(block: *mut c_void) -> Option<u32> {
    if block.is_null() { Some(0) } else { u32::try_from(unsafe { GlobalSize(block) }).ok() }
}

/// A stream on the block, or on a new one. The block's size is what
/// `GlobalSize` says, which may be more than was asked for.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn CreateStreamOnHGlobal(block: *mut c_void, delete: i32, out: *mut *mut c_void) -> i32 {
    unsafe {
        if out.is_null() {
            return E_INVALIDARG;
        }
        out.write_unaligned(core::ptr::null_mut());
        let Some(size) = block_size(block) else { return E_INVALIDARG };
        let new = stream::on(stream::Manner::Global, block, size, delete != 0);
        out.write_unaligned(new);
        if new.is_null() { E_OUTOFMEMORY } else { S_OK }
    }
}

/// The block behind such a stream. Growing the stream can move it, so an
/// answer holds until the next write.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetHGlobalFromStream(stream: *mut c_void, out: *mut *mut c_void) -> i32 {
    unsafe {
        if out.is_null() {
            return E_INVALIDARG;
        }
        match stream::block_of(stream) {
            Some(block) => {
                out.write_unaligned(block);
                S_OK
            }
            None => E_INVALIDARG,
        }
    }
}

// ---- marshalling -------------------------------------------------------------

/// Sets the security a proxy uses for calls through it. The real thing
/// asks the proxy for `IClientSecurity` and calls its `SetBlanket`, and
/// so does this. No proxies exist here - every object a program has is
/// its own, in its own process, since classes come from libraries only -
/// so the question is answered by the object a program passes, which
/// for an ordinary object is E_NOINTERFACE: there is no proxy to set a
/// blanket on.
#[unsafe(no_mangle)]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "win64" fn CoSetProxyBlanket(
    proxy: *mut c_void, authentication: u32, authorisation: u32, principal: *mut u16,
    level: u32, impersonation: u32, identity: *mut c_void, capabilities: u32,
) -> i32 {
    type SetBlanketFn = unsafe extern "system" fn(
        *mut c_void, *mut c_void, u32, u32, *mut u16, u32, u32, *mut c_void, u32,
    ) -> i32;
    if proxy.is_null() {
        return E_INVALIDARG;
    }
    unsafe {
        let mut security: *mut c_void = core::ptr::null_mut();
        let found = query(proxy, &IID_ICLIENTSECURITY, &mut security);
        if found < 0 || security.is_null() {
            return if found < 0 { found } else { E_NOINTERFACE };
        }
        // IClientSecurity: the three IUnknown slots, QueryBlanket,
        // SetBlanket, CopyProxy.
        let set: SetBlanketFn = core::mem::transmute(slot(security, 4));
        let result = set(security, proxy, authentication, authorisation, principal,
                         level, impersonation, identity, capabilities);
        release(security);
        result
    }
}

/// The free-threaded marshaler: an object a COM class aggregates so
/// that marshalling it to another apartment hands over the raw pointer.
/// Refused with E_NOTIMPL. There is no marshalling here at all - no
/// `CoMarshalInterface`, no other apartment to marshal into - so the
/// object's `IMarshal` methods could never be called by anything but a
/// program poking at them directly, and an object whose every method
/// refuses is not a better answer than saying so at the door.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn CoCreateFreeThreadedMarshaler(
    _outer: *mut c_void, out: *mut *mut c_void,
) -> i32 {
    if out.is_null() {
        return E_INVALIDARG;
    }
    unsafe { *out = core::ptr::null_mut() };
    E_NOTIMPL
}

// ---- agile references -------------------------------------------------------
//
// A reference to an object that any apartment can turn back into an
// interface pointer. With one apartment, every apartment is the one the
// object lives in, so resolving is asking the object itself for the
// interface wanted - which is the honest whole of it. The reference
// holds the object (through the interface it was made with) for as long
// as the reference lives.

#[repr(C)]
struct AgileReference {
    table: *const AgileTable,
    count: AtomicU32,
    held: *mut c_void,
}

#[repr(C)]
struct AgileTable {
    query: unsafe extern "system" fn(*mut AgileReference, *const Guid, *mut *mut c_void) -> i32,
    add_ref: unsafe extern "system" fn(*mut AgileReference) -> u32,
    release: unsafe extern "system" fn(*mut AgileReference) -> u32,
    resolve: unsafe extern "system" fn(*mut AgileReference, *const Guid, *mut *mut c_void) -> i32,
}

static AGILE_TABLE: AgileTable = AgileTable {
    query: agile_query,
    add_ref: agile_add_ref,
    release: agile_release,
    resolve: agile_resolve,
};

unsafe extern "system" fn agile_query(
    this: *mut AgileReference, iid: *const Guid, out: *mut *mut c_void,
) -> i32 {
    unsafe {
        if out.is_null() || iid.is_null() {
            return E_POINTER;
        }
        let wanted = iid.read_unaligned();
        if wanted == IID_IUNKNOWN || wanted == IID_IAGILEREFERENCE || wanted == IID_IAGILEOBJECT {
            agile_add_ref(this);
            *out = this as *mut c_void;
            return S_OK;
        }
        *out = core::ptr::null_mut();
        E_NOINTERFACE
    }
}

unsafe extern "system" fn agile_add_ref(this: *mut AgileReference) -> u32 {
    unsafe { (*this).count.fetch_add(1, Ordering::Relaxed) + 1 }
}

unsafe extern "system" fn agile_release(this: *mut AgileReference) -> u32 {
    unsafe {
        let left = (*this).count.fetch_sub(1, Ordering::AcqRel) - 1;
        if left == 0 {
            release((*this).held);
            HeapFree(GetProcessHeap(), 0, this as *mut c_void);
        }
        left
    }
}

unsafe extern "system" fn agile_resolve(
    this: *mut AgileReference, iid: *const Guid, out: *mut *mut c_void,
) -> i32 {
    unsafe {
        if out.is_null() {
            return E_POINTER;
        }
        query((*this).held, iid, out)
    }
}

/// AGILEREFERENCE_DEFAULT (0) and AGILEREFERENCE_DELAYEDMARSHAL (1)
/// both make the same reference, since there is nothing to marshal
/// early or late. An object that implements `INoMarshal` has said it
/// must not be marshalled, and gets CO_E_NOT_SUPPORTED as documented;
/// one that does not support the interface asked for gets the refusal
/// its own QueryInterface gave.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn RoGetAgileReference(
    options: u32, iid: *const Guid, object: *mut c_void, out: *mut *mut c_void,
) -> i32 {
    if out.is_null() {
        return E_POINTER;
    }
    unsafe { *out = core::ptr::null_mut() };
    if options > 1 || iid.is_null() || object.is_null() {
        return E_INVALIDARG;
    }
    unsafe {
        let mut probe: *mut c_void = core::ptr::null_mut();
        if query(object, &IID_INOMARSHAL, &mut probe) >= 0 && !probe.is_null() {
            release(probe);
            return CO_E_NOT_SUPPORTED;
        }
        let mut held: *mut c_void = core::ptr::null_mut();
        let found = query(object, iid, &mut held);
        if found < 0 || held.is_null() {
            return if found < 0 { found } else { E_NOINTERFACE };
        }
        let reference = HeapAlloc(GetProcessHeap(), 0, core::mem::size_of::<AgileReference>())
            as *mut AgileReference;
        if reference.is_null() {
            release(held);
            return E_OUTOFMEMORY;
        }
        reference.write(AgileReference {
            table: &AGILE_TABLE,
            count: AtomicU32::new(1),
            held,
        });
        *out = reference as *mut c_void;
    }
    S_OK
}

// ---- PROPVARIANT -------------------------------------------------------------
//
// Twenty-four bytes: a type tag (`vt`) and three reserved words, then
// sixteen bytes whose meaning the tag gives - a number, a pointer to
// memory the value owns, an interface it holds a reference on, or a
// counted array of any of those. Clearing frees what the value owns and
// zeroes it; copying duplicates what it owns, so that each copy can be
// cleared on its own.
//
// Handled for real: the empty and null values; every fixed-size scalar
// (integers, floats, BOOL, currency, dates, FILETIME, error codes,
// DECIMAL); strings (`VT_LPSTR`, `VT_LPWSTR`) and CLSIDs, owned through
// the task allocator; BLOBs; interface pointers (`VT_UNKNOWN`,
// `VT_DISPATCH`, the stream and storage types), by AddRef and Release;
// counted vectors of the scalars, CLSIDs and strings; and `VT_BSTR`,
// through oleaut32's allocator, looked up when first needed. Anything
// else - SAFEARRAYs, clipboard data, versioned streams, vectors of
// variants, or a BSTR when oleaut32 cannot be loaded - is refused:
// STG_E_INVALIDPARAMETER from Clear, the code Windows gives for a type
// it does not recognise, and DISP_E_BADVARTYPE from Copy. A refused
// Clear leaves the value as it was rather than zeroing something it
// could not free.

const VT_EMPTY: u16 = 0;
const VT_NULL: u16 = 1;
const VT_I2: u16 = 2;
const VT_I4: u16 = 3;
const VT_R4: u16 = 4;
const VT_R8: u16 = 5;
const VT_CY: u16 = 6;
const VT_DATE: u16 = 7;
const VT_BSTR: u16 = 8;
const VT_DISPATCH: u16 = 9;
const VT_ERROR: u16 = 10;
const VT_BOOL: u16 = 11;
const VT_UNKNOWN: u16 = 13;
const VT_DECIMAL: u16 = 14;
const VT_I1: u16 = 16;
const VT_UI1: u16 = 17;
const VT_UI2: u16 = 18;
const VT_UI4: u16 = 19;
const VT_I8: u16 = 20;
const VT_UI8: u16 = 21;
const VT_INT: u16 = 22;
const VT_UINT: u16 = 23;
const VT_HRESULT: u16 = 25;
const VT_LPSTR: u16 = 30;
const VT_LPWSTR: u16 = 31;
const VT_FILETIME: u16 = 64;
const VT_BLOB: u16 = 65;
const VT_STREAM: u16 = 66;
const VT_STORAGE: u16 = 67;
const VT_STREAMED_OBJECT: u16 = 68;
const VT_STORED_OBJECT: u16 = 69;
const VT_BLOB_OBJECT: u16 = 70;
const VT_CLSID: u16 = 72;
const VT_VECTOR: u16 = 0x1000;
const VT_ARRAY: u16 = 0x2000;
const VT_BYREF: u16 = 0x4000;

/// How many bytes one value of a fixed-size type is, for the types a
/// vector may hold by value. None for anything else.
fn scalar_size(vt: u16) -> Option<usize> {
    Some(match vt {
        VT_I1 | VT_UI1 => 1,
        VT_I2 | VT_UI2 | VT_BOOL => 2,
        VT_I4 | VT_UI4 | VT_R4 | VT_ERROR | VT_INT | VT_UINT | VT_HRESULT => 4,
        VT_I8 | VT_UI8 | VT_R8 | VT_CY | VT_DATE | VT_FILETIME => 8,
        VT_CLSID => 16,
        _ => return None,
    })
}

fn is_interface(vt: u16) -> bool {
    matches!(vt, VT_UNKNOWN | VT_DISPATCH | VT_STREAM | VT_STORAGE
        | VT_STREAMED_OBJECT | VT_STORED_OBJECT)
}

/// The values that live inside the twenty-four bytes and own nothing.
/// DECIMAL is the odd one: it is sixteen bytes itself and overlaps the
/// tag, which is why a copy is of all twenty-four.
fn is_plain(vt: u16) -> bool {
    vt == VT_EMPTY || vt == VT_NULL || vt == VT_DECIMAL
        || (vt != VT_CLSID && scalar_size(vt).is_some())
}

/// oleaut32's BSTR calls, found the first time a BSTR is met. oleaut32
/// exports them by ordinal as well as by name; the name is tried first.
static SYS_ALLOC_STRING_LEN: AtomicUsize = AtomicUsize::new(0);
static SYS_FREE_STRING: AtomicUsize = AtomicUsize::new(0);

type SysAllocStringLenFn = unsafe extern "system" fn(*const u16, u32) -> *mut u16;
type SysFreeStringFn = unsafe extern "system" fn(*mut u16);

fn bstr_calls() -> Option<(SysAllocStringLenFn, SysFreeStringFn)> {
    let mut alloc = SYS_ALLOC_STRING_LEN.load(Ordering::Acquire);
    let mut free = SYS_FREE_STRING.load(Ordering::Acquire);
    if alloc == 0 || free == 0 {
        unsafe {
            let library = LoadLibraryA(b"oleaut32.dll\0".as_ptr());
            if library.is_null() {
                return None;
            }
            let find = |name: &[u8], ordinal: usize| {
                let by_name = GetProcAddress(library, name.as_ptr()) as usize;
                if by_name != 0 {
                    by_name
                } else {
                    GetProcAddress(library, ordinal as *const u8) as usize
                }
            };
            alloc = find(b"SysAllocStringLen\0", 4);
            free = find(b"SysFreeString\0", 6);
        }
        if alloc == 0 || free == 0 {
            return None;
        }
        SYS_ALLOC_STRING_LEN.store(alloc, Ordering::Release);
        SYS_FREE_STRING.store(free, Ordering::Release);
    }
    unsafe { Some((core::mem::transmute(alloc), core::mem::transmute(free))) }
}

unsafe fn read_vt(p: *const u8) -> u16 {
    unsafe { (p as *const u16).read_unaligned() }
}

unsafe fn pointer_at(p: *const u8, offset: usize) -> *mut u8 {
    unsafe { (p.add(offset) as *const *mut u8).read_unaligned() }
}

unsafe fn set_pointer_at(p: *mut u8, offset: usize, value: *mut u8) {
    unsafe { (p.add(offset) as *mut *mut u8).write_unaligned(value) }
}

unsafe fn zero(p: *mut u8) {
    for i in 0..24 {
        unsafe { p.add(i).write_volatile(0) };
    }
}

/// A copy of `bytes` bytes in the task allocator, or null for none.
unsafe fn duplicate(from: *const u8, bytes: usize) -> Result<*mut u8, i32> {
    if from.is_null() {
        return Ok(core::ptr::null_mut());
    }
    let to = CoTaskMemAlloc(bytes) as *mut u8;
    if to.is_null() {
        return Err(E_OUTOFMEMORY);
    }
    unsafe { core::ptr::copy_nonoverlapping(from, to, bytes) };
    Ok(to)
}

/// How many bytes a NUL-terminated string is, terminator included, for
/// either width.
unsafe fn string_bytes(s: *const u8, wide: bool) -> usize {
    let mut n = 0usize;
    unsafe {
        if wide {
            while (s as *const u16).add(n).read_unaligned() != 0 {
                n += 1;
            }
            (n + 1) * 2
        } else {
            while s.add(n).read() != 0 {
                n += 1;
            }
            n + 1
        }
    }
}

/// A copy of a string of either width in the task allocator.
unsafe fn duplicate_string(s: *const u8, wide: bool) -> Result<*mut u8, i32> {
    if s.is_null() {
        return Ok(core::ptr::null_mut());
    }
    unsafe { duplicate(s, string_bytes(s, wide)) }
}

/// The types this library can clear and copy as one value (not a
/// vector). A BSTR only when oleaut32 is there to free and make one.
fn can_hold(vt: u16) -> bool {
    is_plain(vt)
        || is_interface(vt)
        || matches!(vt, VT_LPSTR | VT_LPWSTR | VT_CLSID | VT_BLOB | VT_BLOB_OBJECT)
        || (vt == VT_BSTR && bstr_calls().is_some())
}

/// The types a vector may hold that this library can clear and copy.
fn can_hold_vector(element: u16) -> bool {
    scalar_size(element).is_some() || matches!(element, VT_LPSTR | VT_LPWSTR)
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn PropVariantClear(value: *mut u8) -> i32 {
    if value.is_null() {
        return S_OK;
    }
    unsafe {
        let vt = read_vt(value);
        if vt & VT_BYREF != 0 {
            // A reference to someone else's value: nothing here owns it.
            zero(value);
            return S_OK;
        }
        if vt & VT_ARRAY != 0 {
            return STG_E_INVALIDPARAMETER;
        }
        if vt & VT_VECTOR != 0 {
            let element = vt & !VT_VECTOR;
            if !can_hold_vector(element) {
                return STG_E_INVALIDPARAMETER;
            }
            let count = (value.add(8) as *const u32).read_unaligned() as usize;
            let items = pointer_at(value, 16);
            if matches!(element, VT_LPSTR | VT_LPWSTR) && !items.is_null() {
                for i in 0..count {
                    CoTaskMemFree(pointer_at(items, i * 8) as *mut c_void);
                }
            }
            CoTaskMemFree(items as *mut c_void);
            zero(value);
            return S_OK;
        }
        // A null BSTR owns nothing, so it needs no oleaut32 to clear.
        if vt == VT_BSTR && pointer_at(value, 8).is_null() {
            zero(value);
            return S_OK;
        }
        if !can_hold(vt) {
            return STG_E_INVALIDPARAMETER;
        }
        let owned = pointer_at(value, 8);
        match vt {
            VT_BLOB | VT_BLOB_OBJECT => CoTaskMemFree(pointer_at(value, 16) as *mut c_void),
            VT_LPSTR | VT_LPWSTR | VT_CLSID => CoTaskMemFree(owned as *mut c_void),
            VT_BSTR => {
                if let Some((_, free)) = bstr_calls() {
                    free(owned as *mut u16);
                }
            }
            _ if is_interface(vt) => {
                if !owned.is_null() {
                    release(owned as *mut c_void);
                }
            }
            _ => {}
        }
        zero(value);
    }
    S_OK
}

/// Copies one value. On failure the destination is left VT_EMPTY, so
/// a program that clears it afterwards frees nothing twice.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn PropVariantCopy(to: *mut u8, from: *const u8) -> i32 {
    if to.is_null() || from.is_null() {
        return E_INVALIDARG;
    }
    unsafe {
        let result = copy_into(to, from);
        if result != S_OK {
            zero(to);
        }
        result
    }
}

unsafe fn copy_into(to: *mut u8, from: *const u8) -> i32 {
    unsafe {
        let vt = read_vt(from);
        let mut raw = [0u8; 24];
        core::ptr::copy_nonoverlapping(from, raw.as_mut_ptr(), 24);
        // The whole value first, then whatever it owns replaced by a
        // copy - so the tag and the counts come across unchanged.
        let finish = |offset: usize, owned: *mut u8| {
            core::ptr::copy_nonoverlapping(raw.as_ptr(), to, 24);
            if offset != 0 {
                set_pointer_at(to, offset, owned);
            }
            S_OK
        };
        if vt & VT_BYREF != 0 {
            return finish(0, core::ptr::null_mut());
        }
        if vt & VT_ARRAY != 0 {
            return DISP_E_BADVARTYPE;
        }
        if vt & VT_VECTOR != 0 {
            let element = vt & !VT_VECTOR;
            if !can_hold_vector(element) {
                return DISP_E_BADVARTYPE;
            }
            let count = (from.add(8) as *const u32).read_unaligned() as usize;
            let items = pointer_at(from, 16);
            let size = scalar_size(element).unwrap_or(8);
            let copied = match duplicate(items, count * size) {
                Ok(p) => p,
                Err(e) => return e,
            };
            if matches!(element, VT_LPSTR | VT_LPWSTR) && !copied.is_null() {
                for i in 0..count {
                    match duplicate_string(pointer_at(items, i * 8), element == VT_LPWSTR) {
                        Ok(p) => set_pointer_at(copied, i * 8, p),
                        Err(e) => {
                            for k in 0..i {
                                CoTaskMemFree(pointer_at(copied, k * 8) as *mut c_void);
                            }
                            CoTaskMemFree(copied as *mut c_void);
                            return e;
                        }
                    }
                }
            }
            return finish(16, copied);
        }
        if vt == VT_BSTR {
            let s = pointer_at(from, 8);
            if s.is_null() {
                return finish(0, core::ptr::null_mut());
            }
            let Some((alloc, _)) = bstr_calls() else {
                return DISP_E_BADVARTYPE;
            };
            // A BSTR's length is the byte count in the four bytes before
            // it, and may include NULs, so it is read rather than measured.
            let units = (s.sub(4) as *const u32).read_unaligned() / 2;
            let fresh = alloc(s as *const u16, units) as *mut u8;
            if fresh.is_null() {
                return E_OUTOFMEMORY;
            }
            return finish(8, fresh);
        }
        if !can_hold(vt) {
            return DISP_E_BADVARTYPE;
        }
        if is_plain(vt) {
            return finish(0, core::ptr::null_mut());
        }
        if is_interface(vt) {
            let object = pointer_at(from, 8);
            if !object.is_null() {
                add_ref(object as *mut c_void);
            }
            return finish(0, core::ptr::null_mut());
        }
        let (offset, fresh) = match vt {
            VT_LPSTR | VT_LPWSTR => (8, duplicate_string(pointer_at(from, 8), vt == VT_LPWSTR)),
            VT_CLSID => (8, duplicate(pointer_at(from, 8), 16)),
            // VT_BLOB and VT_BLOB_OBJECT: a count, then the bytes.
            _ => {
                let bytes = (from.add(8) as *const u32).read_unaligned() as usize;
                (16, duplicate(pointer_at(from, 16), bytes))
            }
        };
        match fresh {
            Ok(p) => finish(offset, p),
            Err(e) => e,
        }
    }
}
