//! `oleaut32.dll`: OLE Automation's strings, variants and arrays.
//!
//! IL2CPP marshals `string` to and from native code as a BSTR, and
//! .NET's COM interop passes VARIANTs and SAFEARRAYs; Unity's
//! GameAssembly.dll imports all of these by ordinal (design/MNM-GAPS.md
//! §3.1; the ordinals are pinned in build.rs). The BSTR calls are on the
//! start-up path and the rest are reachable, so all of it is real - the
//! layouts and rules below are Microsoft's, from the documentation of
//! each function and the structures in oaidl.h and wtypes.h.
//!
//! **BSTR.** A length-prefixed UTF-16 string: the pointer a caller holds
//! points at the first character, the 32-bit length *in bytes* sits in
//! the four bytes before it, and a NUL character follows the last one
//! (so a BSTR is also a C string unless it holds NULs of its own). Each
//! is a block from the process heap: four bytes of padding, the length,
//! the characters, the terminator - the padding keeps the characters
//! 8-byte aligned, as Windows' are on x64. A NULL BSTR is the empty
//! string to every function that reads one.
//!
//! **VARIANT.** 24 bytes: the type (`vt`) in the first two, three
//! reserved words, then the value. `VariantClear` frees what the variant
//! owns - a BSTR, a reference on an interface, an array, a record - and
//! leaves it VT_EMPTY; `VariantCopy` makes a deep copy. A type that is
//! not one is DISP_E_BADVARTYPE.
//!
//! `VariantChangeType` converts between the numeric types and VT_BOOL
//! (VARIANT_TRUE is -1), with range checks (DISP_E_OVERFLOW) and
//! round-half-to-even from floating point, as Windows rounds. VT_EMPTY
//! converts to zero and VT_NULL to nothing (DISP_E_TYPEMISMATCH, as on
//! Windows). Conversions through text, dates, currency and decimals need
//! locale-aware parsing and formatting that is not written: those are
//! E_NOTIMPL - a refusal, never a wrong number.
//!
//! **SAFEARRAY.** A descriptor - dimension count, feature flags, element
//! size, lock count, data pointer, then one {count, lower bound} pair per
//! dimension, stored rightmost dimension first - and the elements
//! behind it, the leftmost index varying fastest. The element type is
//! kept in the four bytes before the descriptor (FADF_HAVEVARTYPE), where
//! `SafeArrayGetVartype` reads it; sixteen bytes are set aside there, the
//! room Windows gives an interface id. An array with BSTRs, interfaces
//! or variants in it frees, releases or clears them when destroyed, and
//! copies them deeply. A locked array cannot be destroyed
//! (DISP_E_ARRAYISLOCKED). Arrays of records (VT_RECORD) are not made:
//! they need IRecordInfo for every element operation, and creating one
//! returns NULL as for any type this cannot hold.
//!
//! **Type libraries.** There are none: nothing here reads the format, and
//! nothing can register one. `LoadRegTypeLib` says of every library what
//! Windows says of one it does not have, TYPE_E_LIBNOTREGISTERED.

#![no_std]
#![allow(non_snake_case)]

use core::ffi::c_void;

#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetProcessHeap() -> *mut c_void;
    fn HeapAlloc(heap: *mut c_void, flags: u32, bytes: usize) -> *mut c_void;
    fn HeapFree(heap: *mut c_void, flags: u32, block: *mut c_void) -> i32;
    fn GetLastError() -> u32;
    fn CompareStringW(locale: u32, flags: u32, a: *const u16, m: i32, b: *const u16, n: i32) -> i32;
}

const HEAP_ZERO_MEMORY: u32 = 0x8;

/// The linker wants this from any object that touches a float, as proof
/// the floating-point library was meant to be there. `VariantChangeType`
/// converts to and from VT_R4 and VT_R8, which is all the floating point
/// there is; there is no library, so the symbol exists and says zero.
#[unsafe(no_mangle)]
pub static _fltused: i32 = 0;

const S_OK: i32 = 0;
const E_NOTIMPL: i32 = 0x8000_4001u32 as i32;
const E_UNEXPECTED: i32 = 0x8000_FFFFu32 as i32;
const E_OUTOFMEMORY: i32 = 0x8007_000Eu32 as i32;
const E_INVALIDARG: i32 = 0x8007_0057u32 as i32;
const DISP_E_BADVARTYPE: i32 = 0x8002_0008u32 as i32;
const DISP_E_OVERFLOW: i32 = 0x8002_000Au32 as i32;
const DISP_E_BADINDEX: i32 = 0x8002_000Bu32 as i32;
const DISP_E_ARRAYISLOCKED: i32 = 0x8002_000Du32 as i32;
const DISP_E_TYPEMISMATCH: i32 = 0x8002_0005u32 as i32;

#[unsafe(no_mangle)]
pub extern "system" fn DllMain(_module: *mut c_void, _reason: u32, _reserved: *mut c_void) -> i32 {
    1
}

fn alloc(bytes: usize, zero: bool) -> *mut u8 {
    unsafe { HeapAlloc(GetProcessHeap(), if zero { HEAP_ZERO_MEMORY } else { 0 }, bytes) as *mut u8 }
}

fn free(block: *mut u8) {
    if !block.is_null() {
        unsafe { HeapFree(GetProcessHeap(), 0, block as *mut c_void) };
    }
}

/// Byte copy, volatile so it stays a loop rather than becoming a call to
/// `memcpy`, which no C runtime here provides.
unsafe fn copy_bytes(to: *mut u8, from: *const u8, n: usize) {
    for i in 0..n {
        unsafe { to.add(i).write_volatile(from.add(i).read()) };
    }
}

// ---- BSTR ----------------------------------------------------------

type Bstr = *mut u16;

/// Bytes before the first character: padding, then the length.
const PREFIX: usize = 8;
/// The largest length in bytes a BSTR's 32-bit prefix and this
/// allocation can carry.
const MOST_BYTES: usize = 0x7FFF_FFF0;

/// A BSTR of `bytes` bytes, its contents copied from `from` if given,
/// terminated. NULL if the heap is out.
fn bstr_of_bytes(from: *const u8, bytes: usize) -> Bstr {
    if bytes > MOST_BYTES {
        return core::ptr::null_mut();
    }
    let block = alloc(PREFIX + bytes + 2, false);
    if block.is_null() {
        return core::ptr::null_mut();
    }
    unsafe {
        (block as *mut u32).write(0);
        (block.add(4) as *mut u32).write(bytes as u32);
        let text = block.add(PREFIX);
        if !from.is_null() {
            copy_bytes(text, from, bytes);
        }
        // The terminator: a whole NUL character after the last byte,
        // even when the length is odd.
        text.add(bytes).write_volatile(0);
        text.add(bytes + 1).write_volatile(0);
        text as Bstr
    }
}

/// Characters before the NUL. Volatile, or the compiler recognises the
/// loop as `wcslen` and calls that instead - and nothing here provides
/// it.
fn wide_length(text: *const u16) -> usize {
    let mut n = 0;
    while unsafe { text.add(n).read_volatile() } != 0 {
        n += 1;
    }
    n
}

#[unsafe(no_mangle)]
pub extern "system" fn SysAllocString(text: *const u16) -> Bstr {
    if text.is_null() {
        return core::ptr::null_mut();
    }
    bstr_of_bytes(text as *const u8, wide_length(text) * 2)
}

#[unsafe(no_mangle)]
pub extern "system" fn SysAllocStringLen(text: *const u16, length: u32) -> Bstr {
    let Some(bytes) = (length as usize).checked_mul(2) else {
        return core::ptr::null_mut();
    };
    bstr_of_bytes(text as *const u8, bytes)
}

#[unsafe(no_mangle)]
pub extern "system" fn SysAllocStringByteLen(text: *const u8, length: u32) -> Bstr {
    bstr_of_bytes(text, length as usize)
}

#[unsafe(no_mangle)]
pub extern "system" fn SysFreeString(text: Bstr) {
    if !text.is_null() {
        free(unsafe { (text as *mut u8).sub(PREFIX) });
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn SysStringByteLen(text: Bstr) -> u32 {
    if text.is_null() {
        return 0;
    }
    unsafe { ((text as *const u8).sub(4) as *const u32).read() }
}

#[unsafe(no_mangle)]
pub extern "system" fn SysStringLen(text: Bstr) -> u32 {
    SysStringByteLen(text) / 2
}

/// The new string is made before the old one is freed: `text` may point
/// into it.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn SysReAllocString(old: *mut Bstr, text: *const u16) -> i32 {
    if old.is_null() {
        return 0;
    }
    let new = SysAllocString(text);
    if new.is_null() && !text.is_null() {
        return 0;
    }
    unsafe {
        SysFreeString(old.read_unaligned());
        old.write_unaligned(new);
    }
    1
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn SysReAllocStringLen(old: *mut Bstr, text: *const u16, length: u32) -> i32 {
    if old.is_null() {
        return 0;
    }
    let new = SysAllocStringLen(text, length);
    if new.is_null() {
        return 0;
    }
    unsafe {
        SysFreeString(old.read_unaligned());
        old.write_unaligned(new);
    }
    1
}

/// A copy of a BSTR, embedded NULs and odd lengths included. NULL stays
/// NULL.
fn copy_bstr(text: Bstr) -> Result<Bstr, i32> {
    if text.is_null() {
        return Ok(core::ptr::null_mut());
    }
    let copy = bstr_of_bytes(text as *const u8, SysStringByteLen(text) as usize);
    if copy.is_null() { Err(E_OUTOFMEMORY) } else { Ok(copy) }
}

/// Whether one string is before, the same as or after another, by a
/// locale's rules: VARCMP_LT, _EQ or _GT. NULL is the empty string. NULs in
/// them are characters like the rest.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn VarBstrCmp(a: *const u16, b: *const u16, locale: u32, flags: u32) -> i32 {
    // CompareString counts from 1, and 0 is its failure.
    const CSTR_LESS_THAN: i32 = 1;
    const HRESULT_WIN32: u32 = 0x8007_0000;
    let empty = [0u16];
    unsafe {
        let length = |s: *const u16| i32::try_from(SysStringLen(s as Bstr)).unwrap_or(i32::MAX);
        let text = |s: *const u16| if s.is_null() { empty.as_ptr() } else { s };
        let order = CompareStringW(locale, flags, text(a), length(a), text(b), length(b));
        if order == 0 {
            return (HRESULT_WIN32 | GetLastError() & 0xFFFF) as i32;
        }
        order - CSTR_LESS_THAN
    }
}

/// A type library by its id and version, from the registry.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn LoadRegTypeLib(
    id: *const c_void, _major: u16, _minor: u16, _locale: u32, out: *mut *mut c_void,
) -> i32 {
    const TYPE_E_LIBNOTREGISTERED: i32 = 0x8002_801Du32 as i32;
    if out.is_null() || id.is_null() {
        return E_INVALIDARG;
    }
    unsafe { out.write_unaligned(core::ptr::null_mut()) };
    TYPE_E_LIBNOTREGISTERED
}

// ---- interfaces ----------------------------------------------------

/// IUnknown's AddRef and Release: the second and third slots of the
/// object's table. NULL is left alone.
unsafe fn add_ref(object: *mut c_void) {
    if object.is_null() {
        return;
    }
    unsafe {
        let table = *(object as *const *const usize);
        let f: extern "system" fn(*mut c_void) -> u32 = core::mem::transmute(*table.add(1));
        f(object);
    }
}

unsafe fn release(object: *mut c_void) {
    if object.is_null() {
        return;
    }
    unsafe {
        let table = *(object as *const *const usize);
        let f: extern "system" fn(*mut c_void) -> u32 = core::mem::transmute(*table.add(2));
        f(object);
    }
}

// ---- VARIANT -------------------------------------------------------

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
const VT_VARIANT: u16 = 12;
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
const VT_RECORD: u16 = 36;
const VT_ARRAY: u16 = 0x2000;
const VT_BYREF: u16 = 0x4000;
const VT_TYPEMASK: u16 = 0x0FFF;

/// Offsets into a VARIANT: the type, and the value, which for a record
/// is the record and then its IRecordInfo.
const VALUE: usize = 8;
const VARIANT_SIZE: usize = 24;

fn vt_of(v: *const u8) -> u16 {
    unsafe { (v as *const u16).read_unaligned() }
}

fn set_vt(v: *mut u8, vt: u16) {
    unsafe { (v as *mut u16).write_unaligned(vt) };
}

fn value_ptr(v: *const u8) -> *mut c_void {
    unsafe { (v.add(VALUE) as *const *mut c_void).read_unaligned() }
}

/// Whether a base type (no flags) is one a VARIANT may hold by value.
fn is_value_type(vt: u16) -> bool {
    matches!(vt, VT_EMPTY | VT_NULL | VT_I2 | VT_I4 | VT_R4 | VT_R8 | VT_CY | VT_DATE | VT_BSTR
        | VT_DISPATCH | VT_ERROR | VT_BOOL | VT_UNKNOWN | VT_DECIMAL | VT_I1 | VT_UI1 | VT_UI2
        | VT_UI4 | VT_I8 | VT_UI8 | VT_INT | VT_UINT | VT_RECORD)
}

/// Whether `vt` as a whole is a type a VARIANT can carry.
fn is_valid_vt(vt: u16) -> bool {
    let base = vt & VT_TYPEMASK;
    if vt & !(VT_TYPEMASK | VT_ARRAY | VT_BYREF) != 0 {
        return false;
    }
    if vt & VT_ARRAY != 0 {
        return element_size(base).is_some();
    }
    if vt & VT_BYREF != 0 {
        return base == VT_VARIANT || (is_value_type(base) && base != VT_EMPTY && base != VT_NULL);
    }
    is_value_type(base)
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn VariantInit(v: *mut u8) {
    if v.is_null() {
        return;
    }
    // The type and the three reserved words; the value is left as it is.
    unsafe { (v as *mut u64).write_unaligned(0) };
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn VariantClear(v: *mut u8) -> i32 {
    if v.is_null() {
        return E_INVALIDARG;
    }
    let vt = vt_of(v);
    if !is_valid_vt(vt) {
        return DISP_E_BADVARTYPE;
    }
    if vt & VT_BYREF == 0 {
        if vt & VT_ARRAY != 0 {
            let hr = unsafe { SafeArrayDestroy(value_ptr(v) as *mut SafeArray) };
            if hr != S_OK {
                return hr;
            }
        } else {
            match vt {
                VT_BSTR => SysFreeString(value_ptr(v) as Bstr),
                VT_UNKNOWN | VT_DISPATCH => unsafe { release(value_ptr(v)) },
                VT_RECORD => unsafe {
                    // IRecordInfo::RecordClear (slot 4) on the record,
                    // then the reference on the IRecordInfo goes.
                    let record = value_ptr(v);
                    let info = (v.add(VALUE + 8) as *const *mut c_void).read_unaligned();
                    if !info.is_null() {
                        let table = *(info as *const *const usize);
                        let clear: extern "system" fn(*mut c_void, *mut c_void) -> i32 =
                            core::mem::transmute(*table.add(4));
                        if !record.is_null() {
                            clear(info, record);
                        }
                        release(info);
                    }
                },
                _ => {}
            }
        }
    }
    set_vt(v, VT_EMPTY);
    S_OK
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn VariantCopy(dest: *mut u8, src: *const u8) -> i32 {
    if dest.is_null() || src.is_null() {
        return E_INVALIDARG;
    }
    if dest as *const u8 == src {
        return S_OK;
    }
    let vt = vt_of(src);
    if !is_valid_vt(vt) {
        return DISP_E_BADVARTYPE;
    }
    // A record by value needs IRecordInfo::RecordCopy into storage the
    // record's own type allocates; not written.
    if vt == VT_RECORD {
        return E_NOTIMPL;
    }
    let hr = unsafe { VariantClear(dest) };
    if hr != S_OK {
        return hr;
    }
    unsafe { copy_bytes(dest, src, VARIANT_SIZE) };
    if vt & VT_BYREF != 0 {
        return S_OK;
    }
    let value = value_ptr(src);
    let copied: Result<*mut c_void, i32> = if vt & VT_ARRAY != 0 {
        let mut out: *mut SafeArray = core::ptr::null_mut();
        match unsafe { SafeArrayCopy(value as *mut SafeArray, &mut out) } {
            S_OK => Ok(out as *mut c_void),
            e => Err(e),
        }
    } else {
        match vt {
            VT_BSTR => copy_bstr(value as Bstr).map(|b| b as *mut c_void),
            VT_UNKNOWN | VT_DISPATCH => {
                unsafe { add_ref(value) };
                Ok(value)
            }
            _ => return S_OK,
        }
    };
    match copied {
        Ok(p) => {
            unsafe { (dest.add(VALUE) as *mut *mut c_void).write_unaligned(p) };
            S_OK
        }
        Err(e) => {
            set_vt(dest, VT_EMPTY);
            e
        }
    }
}

/// A number on its way between two numeric types: whole or not.
#[derive(Clone, Copy)]
enum Number {
    Whole(i128),
    Real(f64),
}

/// Round half to even, which is how Windows' conversions round; written
/// out because floor is not in `core`.
fn round_even(x: f64) -> Option<i128> {
    if !x.is_finite() || x.abs() > 1.8e19 {
        return None;
    }
    let t = x as i128; // toward zero
    let frac = x - t as f64;
    let away = if x >= 0.0 { 1 } else { -1 };
    let r = if frac.abs() > 0.5 {
        t + away
    } else if frac.abs() < 0.5 {
        t
    } else if t % 2 == 0 {
        t
    } else {
        t + away
    };
    Some(r)
}

/// Reads a variant's value as a number, if its type is one this
/// converts. Ok(None) for VT_NULL, which is no number at all.
fn read_number(v: *const u8, vt: u16) -> Result<Option<Number>, i32> {
    let p = unsafe { v.add(VALUE) };
    let n = unsafe {
        match vt {
            VT_EMPTY => Number::Whole(0),
            VT_NULL => return Ok(None),
            VT_I1 => Number::Whole((p as *const i8).read() as i128),
            VT_UI1 => Number::Whole(p.read() as i128),
            VT_I2 => Number::Whole((p as *const i16).read_unaligned() as i128),
            VT_UI2 => Number::Whole((p as *const u16).read_unaligned() as i128),
            VT_I4 | VT_INT => Number::Whole((p as *const i32).read_unaligned() as i128),
            VT_UI4 | VT_UINT => Number::Whole((p as *const u32).read_unaligned() as i128),
            VT_I8 => Number::Whole((p as *const i64).read_unaligned() as i128),
            VT_UI8 => Number::Whole((p as *const u64).read_unaligned() as i128),
            VT_BOOL => Number::Whole((p as *const i16).read_unaligned() as i128),
            VT_R4 => Number::Real((p as *const f32).read_unaligned() as f64),
            VT_R8 => Number::Real((p as *const f64).read_unaligned()),
            _ => return Err(E_NOTIMPL),
        }
    };
    Ok(Some(n))
}

/// The 8 value bytes for `n` as type `vt`, or why not.
fn write_number(n: Number, vt: u16) -> Result<u64, i32> {
    if vt == VT_BOOL {
        let truth = match n {
            Number::Whole(w) => w != 0,
            Number::Real(r) => r != 0.0,
        };
        return Ok(if truth { 0xFFFF } else { 0 });
    }
    if vt == VT_R8 {
        let r = match n {
            Number::Whole(w) => w as f64,
            Number::Real(r) => r,
        };
        return Ok(r.to_bits());
    }
    if vt == VT_R4 {
        let r = match n {
            Number::Whole(w) => w as f64,
            Number::Real(r) => r,
        };
        if r.is_finite() && r.abs() > f32::MAX as f64 {
            return Err(DISP_E_OVERFLOW);
        }
        return Ok((r as f32).to_bits() as u64);
    }
    let w = match n {
        Number::Whole(w) => w,
        Number::Real(r) => round_even(r).ok_or(DISP_E_OVERFLOW)?,
    };
    let (lo, hi, bits): (i128, i128, u32) = match vt {
        VT_I1 => (i8::MIN as i128, i8::MAX as i128, 8),
        VT_UI1 => (0, u8::MAX as i128, 8),
        VT_I2 => (i16::MIN as i128, i16::MAX as i128, 16),
        VT_UI2 => (0, u16::MAX as i128, 16),
        VT_I4 | VT_INT => (i32::MIN as i128, i32::MAX as i128, 32),
        VT_UI4 | VT_UINT => (0, u32::MAX as i128, 32),
        VT_I8 => (i64::MIN as i128, i64::MAX as i128, 64),
        VT_UI8 => (0, u64::MAX as i128, 64),
        _ => return Err(E_NOTIMPL),
    };
    if w < lo || w > hi {
        return Err(DISP_E_OVERFLOW);
    }
    let mask = if bits == 64 { u64::MAX } else { (1u64 << bits) - 1 };
    Ok((w as u64) & mask)
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn VariantChangeType(dest: *mut u8, src: *const u8, _flags: u16, vt: u16) -> i32 {
    if dest.is_null() || src.is_null() {
        return E_INVALIDARG;
    }
    let from = vt_of(src);
    if !is_valid_vt(from) || !is_valid_vt(vt) {
        return DISP_E_BADVARTYPE;
    }
    if from == vt {
        return unsafe { VariantCopy(dest, src) };
    }
    if vt == VT_EMPTY {
        return unsafe { VariantClear(dest) };
    }
    if vt == VT_NULL {
        return DISP_E_TYPEMISMATCH;
    }
    if from & (VT_ARRAY | VT_BYREF) != 0 || vt & (VT_ARRAY | VT_BYREF) != 0 {
        return DISP_E_TYPEMISMATCH;
    }
    let number = match read_number(src, from) {
        Ok(Some(n)) => n,
        Ok(None) => return DISP_E_TYPEMISMATCH,
        Err(e) => return e,
    };
    let bits = match write_number(number, vt) {
        Ok(b) => b,
        Err(e) => return e,
    };
    // `dest` may be `src`: the value is in hand before it is cleared.
    let hr = unsafe { VariantClear(dest) };
    if hr != S_OK {
        return hr;
    }
    unsafe { (dest.add(VALUE) as *mut u64).write_unaligned(bits) };
    set_vt(dest, vt);
    S_OK
}

// ---- SAFEARRAY -----------------------------------------------------

#[repr(C)]
pub struct SafeArray {
    dims: u16,
    features: u16,
    element_size: u32,
    locks: u32,
    data: *mut u8,
    // Then `dims` bounds of {count: u32, lower: i32}, rightmost first.
}

const DESCRIPTOR: usize = 24;
const BOUND: usize = 8;
/// Bytes kept in front of the descriptor: the vartype in the last four.
const FRONT: usize = 16;

const FADF_AUTO: u16 = 0x0001;
const FADF_STATIC: u16 = 0x0002;
const FADF_EMBEDDED: u16 = 0x0004;
const FADF_FIXEDSIZE: u16 = 0x0010;
const FADF_RECORD: u16 = 0x0020;
const FADF_HAVEIID: u16 = 0x0040;
const FADF_HAVEVARTYPE: u16 = 0x0080;
const FADF_BSTR: u16 = 0x0100;
const FADF_UNKNOWN: u16 = 0x0200;
const FADF_DISPATCH: u16 = 0x0400;
const FADF_VARIANT: u16 = 0x0800;

const MOST_LOCKS: u32 = 0xFFFF;

fn element_size(vt: u16) -> Option<u32> {
    Some(match vt {
        VT_I1 | VT_UI1 => 1,
        VT_I2 | VT_UI2 | VT_BOOL => 2,
        VT_I4 | VT_UI4 | VT_R4 | VT_INT | VT_UINT | VT_ERROR => 4,
        VT_I8 | VT_UI8 | VT_R8 | VT_CY | VT_DATE => 8,
        VT_BSTR | VT_UNKNOWN | VT_DISPATCH => 8,
        VT_DECIMAL => 16,
        VT_VARIANT => VARIANT_SIZE as u32,
        _ => return None,
    })
}

fn features_for(vt: u16) -> u16 {
    FADF_HAVEVARTYPE
        | match vt {
            VT_BSTR => FADF_BSTR,
            VT_UNKNOWN => FADF_UNKNOWN,
            VT_DISPATCH => FADF_DISPATCH,
            VT_VARIANT => FADF_VARIANT,
            _ => 0,
        }
}

unsafe fn bound(sa: *const SafeArray, i: usize) -> (u32, i32) {
    unsafe {
        let at = (sa as *const u8).add(DESCRIPTOR + i * BOUND);
        ((at as *const u32).read_unaligned(), (at.add(4) as *const i32).read_unaligned())
    }
}

unsafe fn set_bound(sa: *mut SafeArray, i: usize, count: u32, lower: i32) {
    unsafe {
        let at = (sa as *mut u8).add(DESCRIPTOR + i * BOUND);
        (at as *mut u32).write_unaligned(count);
        (at.add(4) as *mut i32).write_unaligned(lower);
    }
}

/// How many elements in all, or None if the product overflows.
unsafe fn element_count(sa: *const SafeArray) -> Option<usize> {
    let dims = unsafe { (*sa).dims } as usize;
    let mut total: usize = 1;
    for i in 0..dims {
        total = total.checked_mul(unsafe { bound(sa, i) }.0 as usize)?;
    }
    Some(total)
}

/// A descriptor and zeroed data for `vt`, with bounds given
/// leftmost-first as {count, lower} pairs.
fn create(vt: u16, bounds: &dyn Fn(usize) -> (u32, i32), dims: usize) -> *mut SafeArray {
    let null = core::ptr::null_mut();
    let Some(size) = element_size(vt) else { return null };
    if dims == 0 || dims > 0xFFFF {
        return null;
    }
    let mut total: usize = 1;
    for i in 0..dims {
        let Some(t) = total.checked_mul(bounds(i).0 as usize) else { return null };
        total = t;
    }
    let Some(bytes) = total.checked_mul(size as usize) else { return null };
    if bytes > isize::MAX as usize / 2 {
        return null;
    }
    let block = alloc(FRONT + DESCRIPTOR + dims * BOUND, true);
    if block.is_null() {
        return null;
    }
    let data = alloc(bytes.max(1), true);
    if data.is_null() {
        free(block);
        return null;
    }
    unsafe {
        (block.add(FRONT - 4) as *mut u32).write_unaligned(vt as u32);
        let sa = block.add(FRONT) as *mut SafeArray;
        (*sa).dims = dims as u16;
        (*sa).features = features_for(vt);
        (*sa).element_size = size;
        (*sa).locks = 0;
        (*sa).data = data;
        // Stored rightmost dimension first.
        for i in 0..dims {
            let (count, lower) = bounds(i);
            set_bound(sa, dims - 1 - i, count, lower);
        }
        sa
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn SafeArrayCreate(vt: u16, dims: u32, bounds: *const u32) -> *mut SafeArray {
    if bounds.is_null() {
        return core::ptr::null_mut();
    }
    let read = |i: usize| unsafe {
        let at = (bounds as *const u8).add(i * BOUND);
        ((at as *const u32).read_unaligned(), (at.add(4) as *const i32).read_unaligned())
    };
    create(vt, &read, dims as usize)
}

#[unsafe(no_mangle)]
pub extern "system" fn SafeArrayCreateVector(vt: u16, lower: i32, count: u32) -> *mut SafeArray {
    create(vt, &|_| (count, lower), 1)
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn SafeArrayGetDim(sa: *mut SafeArray) -> u32 {
    if sa.is_null() { 0 } else { unsafe { (*sa).dims as u32 } }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn SafeArrayGetElemsize(sa: *mut SafeArray) -> u32 {
    if sa.is_null() { 0 } else { unsafe { (*sa).element_size } }
}

/// The {count, lower} of dimension `dim`, counted from 1 at the left.
unsafe fn dimension(sa: *mut SafeArray, dim: u32) -> Result<(u32, i32), i32> {
    if sa.is_null() {
        return Err(E_INVALIDARG);
    }
    let dims = unsafe { (*sa).dims } as u32;
    if dim == 0 || dim > dims {
        return Err(DISP_E_BADINDEX);
    }
    Ok(unsafe { bound(sa, (dims - dim) as usize) })
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn SafeArrayGetUBound(sa: *mut SafeArray, dim: u32, out: *mut i32) -> i32 {
    if out.is_null() {
        return E_INVALIDARG;
    }
    match unsafe { dimension(sa, dim) } {
        Ok((count, lower)) => {
            unsafe { out.write_unaligned(lower.wrapping_add(count as i32).wrapping_sub(1)) };
            S_OK
        }
        Err(e) => e,
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn SafeArrayGetLBound(sa: *mut SafeArray, dim: u32, out: *mut i32) -> i32 {
    if out.is_null() {
        return E_INVALIDARG;
    }
    match unsafe { dimension(sa, dim) } {
        Ok((_, lower)) => {
            unsafe { out.write_unaligned(lower) };
            S_OK
        }
        Err(e) => e,
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn SafeArrayLock(sa: *mut SafeArray) -> i32 {
    if sa.is_null() {
        return E_INVALIDARG;
    }
    unsafe {
        if (*sa).locks >= MOST_LOCKS {
            return E_UNEXPECTED;
        }
        (*sa).locks += 1;
    }
    S_OK
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn SafeArrayUnlock(sa: *mut SafeArray) -> i32 {
    if sa.is_null() {
        return E_INVALIDARG;
    }
    unsafe {
        if (*sa).locks == 0 {
            return E_UNEXPECTED;
        }
        (*sa).locks -= 1;
    }
    S_OK
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn SafeArrayAccessData(sa: *mut SafeArray, out: *mut *mut u8) -> i32 {
    if out.is_null() {
        return E_INVALIDARG;
    }
    let hr = unsafe { SafeArrayLock(sa) };
    unsafe { out.write_unaligned(if hr == S_OK { (*sa).data } else { core::ptr::null_mut() }) };
    hr
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn SafeArrayUnaccessData(sa: *mut SafeArray) -> i32 {
    unsafe { SafeArrayUnlock(sa) }
}

/// Where the element at `indices` is. `indices[0]` is the rightmost
/// dimension's, the order the bounds are stored in, and the leftmost
/// index varies fastest.
unsafe fn element_at(sa: *mut SafeArray, indices: *const i32) -> Result<*mut u8, i32> {
    if sa.is_null() || indices.is_null() {
        return Err(E_INVALIDARG);
    }
    let dims = unsafe { (*sa).dims } as usize;
    let mut offset: usize = 0;
    for i in 0..dims {
        let (count, lower) = unsafe { bound(sa, i) };
        let index = unsafe { indices.add(i).read_unaligned() };
        let from_lower = (index as i64) - (lower as i64);
        if from_lower < 0 || from_lower >= count as i64 {
            return Err(DISP_E_BADINDEX);
        }
        offset = offset * count as usize + from_lower as usize;
    }
    Ok(unsafe { (*sa).data.add(offset * (*sa).element_size as usize) })
}

/// Frees, releases or clears whatever an element owns, by the array's
/// features, leaving it zero.
unsafe fn clear_element(features: u16, size: usize, at: *mut u8) {
    unsafe {
        if features & FADF_BSTR != 0 {
            SysFreeString((at as *const Bstr).read_unaligned());
        } else if features & (FADF_UNKNOWN | FADF_DISPATCH) != 0 {
            release((at as *const *mut c_void).read_unaligned());
        } else if features & FADF_VARIANT != 0 {
            VariantClear(at);
        }
        for i in 0..size {
            at.add(i).write_volatile(0);
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn SafeArrayPutElement(sa: *mut SafeArray, indices: *const i32, value: *mut c_void) -> i32 {
    let at = match unsafe { element_at(sa, indices) } {
        Ok(at) => at,
        Err(e) => return e,
    };
    let (features, size) = unsafe { ((*sa).features, (*sa).element_size as usize) };
    if features & FADF_RECORD != 0 {
        return E_NOTIMPL;
    }
    if features & (FADF_BSTR | FADF_UNKNOWN | FADF_DISPATCH | FADF_VARIANT) == 0 && value.is_null() {
        return E_INVALIDARG;
    }
    unsafe { SafeArrayLock(sa) };
    let hr = unsafe {
        if features & FADF_BSTR != 0 {
            // `value` is the BSTR itself.
            match copy_bstr(value as Bstr) {
                Ok(copy) => {
                    clear_element(features, size, at);
                    (at as *mut Bstr).write_unaligned(copy);
                    S_OK
                }
                Err(e) => e,
            }
        } else if features & (FADF_UNKNOWN | FADF_DISPATCH) != 0 {
            // `value` is the interface pointer.
            add_ref(value);
            clear_element(features, size, at);
            (at as *mut *mut c_void).write_unaligned(value);
            S_OK
        } else if features & FADF_VARIANT != 0 {
            if value.is_null() { E_INVALIDARG } else { VariantCopy(at, value as *const u8) }
        } else {
            copy_bytes(at, value as *const u8, size);
            S_OK
        }
    };
    unsafe { SafeArrayUnlock(sa) };
    hr
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn SafeArrayGetElement(sa: *mut SafeArray, indices: *const i32, out: *mut c_void) -> i32 {
    if out.is_null() {
        return E_INVALIDARG;
    }
    let at = match unsafe { element_at(sa, indices) } {
        Ok(at) => at,
        Err(e) => return e,
    };
    let (features, size) = unsafe { ((*sa).features, (*sa).element_size as usize) };
    if features & FADF_RECORD != 0 {
        return E_NOTIMPL;
    }
    unsafe { SafeArrayLock(sa) };
    let hr = unsafe {
        if features & FADF_BSTR != 0 {
            match copy_bstr((at as *const Bstr).read_unaligned()) {
                Ok(copy) => {
                    (out as *mut Bstr).write_unaligned(copy);
                    S_OK
                }
                Err(e) => e,
            }
        } else if features & (FADF_UNKNOWN | FADF_DISPATCH) != 0 {
            let object = (at as *const *mut c_void).read_unaligned();
            add_ref(object);
            (out as *mut *mut c_void).write_unaligned(object);
            S_OK
        } else if features & FADF_VARIANT != 0 {
            VariantInit(out as *mut u8);
            VariantCopy(out as *mut u8, at)
        } else {
            copy_bytes(out as *mut u8, at, size);
            S_OK
        }
    };
    unsafe { SafeArrayUnlock(sa) };
    hr
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn SafeArrayDestroy(sa: *mut SafeArray) -> i32 {
    if sa.is_null() {
        return S_OK;
    }
    unsafe {
        if (*sa).locks > 0 {
            return DISP_E_ARRAYISLOCKED;
        }
        let features = (*sa).features;
        let size = (*sa).element_size as usize;
        let data = (*sa).data;
        if !data.is_null() {
            if let Some(count) = element_count(sa) {
                for i in 0..count {
                    clear_element(features, size, data.add(i * size));
                }
            }
            // Data the caller placed (on its stack, inside a structure)
            // is the caller's to free.
            if features & (FADF_AUTO | FADF_STATIC | FADF_EMBEDDED) == 0 {
                free(data);
            }
            (*sa).data = core::ptr::null_mut();
        }
        if features & (FADF_STATIC | FADF_EMBEDDED) == 0 {
            free((sa as *mut u8).sub(FRONT));
        }
    }
    S_OK
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn SafeArrayGetVartype(sa: *mut SafeArray, out: *mut u16) -> i32 {
    if sa.is_null() || out.is_null() {
        return E_INVALIDARG;
    }
    let features = unsafe { (*sa).features };
    let vt = if features & FADF_HAVEVARTYPE != 0 {
        unsafe { ((sa as *const u8).sub(4) as *const u32).read_unaligned() as u16 }
    } else if features & FADF_RECORD != 0 {
        VT_RECORD
    } else if features & FADF_BSTR != 0 {
        VT_BSTR
    } else if features & FADF_UNKNOWN != 0 {
        VT_UNKNOWN
    } else if features & FADF_DISPATCH != 0 {
        VT_DISPATCH
    } else if features & FADF_VARIANT != 0 {
        VT_VARIANT
    } else if features & FADF_HAVEIID != 0 {
        VT_UNKNOWN
    } else {
        return E_INVALIDARG;
    };
    unsafe { out.write_unaligned(vt) };
    S_OK
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn SafeArrayCopy(sa: *mut SafeArray, out: *mut *mut SafeArray) -> i32 {
    if out.is_null() {
        return E_INVALIDARG;
    }
    unsafe { out.write_unaligned(core::ptr::null_mut()) };
    if sa.is_null() {
        return S_OK;
    }
    let mut vt = 0u16;
    if unsafe { SafeArrayGetVartype(sa, &mut vt) } != S_OK || element_size(vt).is_none() {
        return E_INVALIDARG;
    }
    let dims = unsafe { (*sa).dims } as usize;
    // `create` takes bounds leftmost first; they are stored rightmost
    // first.
    let read = |i: usize| unsafe { bound(sa, dims - 1 - i) };
    let copy = create(vt, &read, dims);
    if copy.is_null() {
        return E_OUTOFMEMORY;
    }
    let features = unsafe { (*sa).features };
    let size = unsafe { (*sa).element_size } as usize;
    let count = unsafe { element_count(sa) }.unwrap_or(0);
    unsafe {
        let from = (*sa).data;
        let to = (*copy).data;
        for i in 0..count {
            let a = from.add(i * size);
            let b = to.add(i * size);
            if features & FADF_BSTR != 0 {
                match copy_bstr((a as *const Bstr).read_unaligned()) {
                    Ok(s) => (b as *mut Bstr).write_unaligned(s),
                    Err(e) => {
                        SafeArrayDestroy(copy);
                        return e;
                    }
                }
            } else if features & (FADF_UNKNOWN | FADF_DISPATCH) != 0 {
                let object = (a as *const *mut c_void).read_unaligned();
                add_ref(object);
                (b as *mut *mut c_void).write_unaligned(object);
            } else if features & FADF_VARIANT != 0 {
                let hr = VariantCopy(b, a);
                if hr != S_OK {
                    SafeArrayDestroy(copy);
                    return hr;
                }
            } else {
                copy_bytes(b, a, size);
            }
        }
        // A fixed-size array's copy is fixed-size too.
        (*copy).features |= features & FADF_FIXEDSIZE;
        out.write_unaligned(copy);
    }
    S_OK
}

// ---- error information -------------------------------------------------
//
// Each thread has one slot for the last error object a COM call left
// behind (`IErrorInfo`): `SetErrorInfo` puts one there - taking a
// reference, and dropping the one it replaces - and `GetErrorInfo` takes
// it out, handing the reference to the caller and leaving the slot
// empty, which is how Windows documents the pair. The slot is a TLS
// index of this library's own, made the first time either is called.

#[link(name = "kernel32")]
unsafe extern "system" {
    fn TlsAlloc() -> u32;
    fn TlsGetValue(slot: u32) -> *mut c_void;
    fn TlsSetValue(slot: u32, value: *mut c_void) -> i32;
}

static ERROR_SLOT: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(u32::MAX);

fn error_slot() -> Option<u32> {
    use core::sync::atomic::Ordering;
    let s = ERROR_SLOT.load(Ordering::Acquire);
    if s != u32::MAX {
        return Some(s);
    }
    let fresh = unsafe { TlsAlloc() };
    if fresh == u32::MAX {
        return None;
    }
    // Two threads racing here keep whichever slot landed first; the
    // loser's index is simply never used.
    match ERROR_SLOT.compare_exchange(u32::MAX, fresh, Ordering::AcqRel, Ordering::Acquire) {
        Ok(_) => Some(fresh),
        Err(won) => Some(won),
    }
}

// `add_ref` and `release` are the VARIANT code's, above.

/// `GetErrorInfo` (#200): the thread's error object, or S_FALSE and
/// NULL when there is none.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn GetErrorInfo(reserved: u32, out: *mut *mut c_void) -> i32 {
    if out.is_null() {
        return E_INVALIDARG;
    }
    unsafe { out.write_unaligned(core::ptr::null_mut()) };
    if reserved != 0 {
        return E_INVALIDARG;
    }
    let Some(slot) = error_slot() else { return E_OUTOFMEMORY };
    let held = unsafe { TlsGetValue(slot) };
    if held.is_null() {
        return 1; // S_FALSE
    }
    unsafe {
        TlsSetValue(slot, core::ptr::null_mut());
        out.write_unaligned(held);
    }
    S_OK
}

/// `SetErrorInfo` (#201): replaces the thread's error object; NULL
/// clears it.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn SetErrorInfo(reserved: u32, info: *mut c_void) -> i32 {
    if reserved != 0 {
        return E_INVALIDARG;
    }
    let Some(slot) = error_slot() else { return E_OUTOFMEMORY };
    unsafe {
        if !info.is_null() {
            add_ref(info);
        }
        let old = TlsGetValue(slot);
        TlsSetValue(slot, info);
        if !old.is_null() {
            release(old);
        }
    }
    S_OK
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    // An illegal instruction, which the kernel reports with the name of
    // this library and the address, and which ends the program. Spinning
    // here left it running with nothing said.
    unsafe { core::arch::asm!("ud2", options(noreturn)) }
}
