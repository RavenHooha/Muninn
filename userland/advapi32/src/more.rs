//! What IL2CPP's runtime (GameAssembly.dll) imports or looks up from
//! advapi32 beyond the registry's basics, 2026-12-23: the user's name in
//! UTF-16, time zones by name, the wide registry calls a .NET runtime's
//! `Microsoft.Win32.Registry` makes, and the event log.

use core::ffi::c_void;

use crate::{
    RegCloseKey, RegEnumKeyExA, RegEnumValueA, RegOpenKeyExW, RegQueryInfoKeyA,
    RegQueryValueExW, PATH_MAX,
};

#[link(name = "kernel32")]
unsafe extern "system" {
    fn SetLastError(code: u32);
    fn GetDynamicTimeZoneInformation(into: *mut u8) -> u32;
    fn ExpandEnvironmentStringsW(from: *const u16, into: *mut u16, room: u32) -> u32;
    fn GetProcessHeap() -> *mut c_void;
    fn HeapAlloc(heap: *mut c_void, flags: u32, bytes: usize) -> *mut c_void;
    fn HeapFree(heap: *mut c_void, flags: u32, mem: *mut c_void) -> i32;
}

const ERROR_SUCCESS: i32 = 0;
const ERROR_FILE_NOT_FOUND: i32 = 2;
const ERROR_INVALID_HANDLE: u32 = 6;
const ERROR_INVALID_PARAMETER: i32 = 87;
const ERROR_INSUFFICIENT_BUFFER: u32 = 122;
const ERROR_MORE_DATA: i32 = 234;
const ERROR_NO_MORE_ITEMS: i32 = 259;
const ERROR_UNSUPPORTED_TYPE: i32 = 1630;
const ERROR_SERVICE_NOT_ACTIVE: u32 = 1062;

/// `GetUserNameW`: the same name `GetUserNameA` gives (and kernel32's
/// USERNAME holds) - there is one user.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetUserNameW(into: *mut u16, size: *mut u32) -> i32 {
    let name = b"muninn";
    unsafe {
        if size.is_null() {
            SetLastError(ERROR_INVALID_PARAMETER as u32);
            return 0;
        }
        if into.is_null() || (*size as usize) <= name.len() {
            *size = name.len() as u32 + 1;
            SetLastError(ERROR_INSUFFICIENT_BUFFER);
            return 0;
        }
        for (i, &b) in name.iter().enumerate() {
            into.add(i).write_unaligned(b as u16);
        }
        into.add(name.len()).write_unaligned(0);
        // Counting the NUL, as this call does on Windows.
        *size = name.len() as u32 + 1;
    }
    1
}

// ---- time zones ------------------------------------------------------------------

/// `EnumDynamicTimeZoneInformation`: the zones there are, by index. One:
/// UTC, as kernel32 describes it.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn EnumDynamicTimeZoneInformation(index: u32, into: *mut u8) -> u32 {
    if into.is_null() {
        return ERROR_INVALID_PARAMETER as u32;
    }
    if index != 0 {
        return ERROR_NO_MORE_ITEMS as u32;
    }
    unsafe { GetDynamicTimeZoneInformation(into) };
    ERROR_SUCCESS as u32
}

/// `GetDynamicTimeZoneInformationEffectiveYears`: the years a zone has
/// year-by-year rules for. UTC has none - its rule never changes - which
/// on Windows is a zone whose "Dynamic DST" key is not there:
/// ERROR_FILE_NOT_FOUND.
#[unsafe(no_mangle)]
pub extern "win64" fn GetDynamicTimeZoneInformationEffectiveYears(
    zone: *const u8, first: *mut u32, last: *mut u32,
) -> u32 {
    if zone.is_null() || first.is_null() || last.is_null() {
        return ERROR_INVALID_PARAMETER as u32;
    }
    ERROR_FILE_NOT_FOUND as u32
}

// ---- the wide registry calls ---------------------------------------------------------

/// `RegEnumKeyExW`: the narrow call's answer, widened. The class is
/// never kept, so it comes back empty.
#[unsafe(no_mangle)]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "win64" fn RegEnumKeyExW(
    key: usize, index: u32, name: *mut u16, name_length: *mut u32,
    reserved: *mut u32, class: *mut u16, class_length: *mut u32, written: *mut c_void,
) -> i32 {
    if name.is_null() || name_length.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let mut narrow = [0u8; PATH_MAX];
    let mut n = PATH_MAX as u32;
    let r = unsafe {
        RegEnumKeyExA(key, index, narrow.as_mut_ptr(), &mut n, reserved, core::ptr::null_mut(),
                      core::ptr::null_mut(), written)
    };
    if r != ERROR_SUCCESS {
        return r;
    }
    unsafe {
        let room = *name_length;
        if room <= n {
            *name_length = n;
            return ERROR_MORE_DATA;
        }
        for i in 0..n as usize {
            name.add(i).write_unaligned(narrow[i] as u16);
        }
        name.add(n as usize).write_unaligned(0);
        *name_length = n;
        if !class.is_null() && !class_length.is_null() && *class_length > 0 {
            class.write_unaligned(0);
        }
        if !class_length.is_null() {
            *class_length = 0;
        }
    }
    ERROR_SUCCESS
}

/// `RegEnumValueW`: the name widened. The data is the narrow call's,
/// exactly as `RegQueryValueExW` gives it.
#[unsafe(no_mangle)]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "win64" fn RegEnumValueW(
    key: usize, index: u32, name: *mut u16, name_length: *mut u32,
    reserved: *mut u32, kind: *mut u32, data: *mut u8, length: *mut u32,
) -> i32 {
    if name.is_null() || name_length.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let mut narrow = [0u8; PATH_MAX];
    let mut n = PATH_MAX as u32;
    let r = unsafe { RegEnumValueA(key, index, narrow.as_mut_ptr(), &mut n, reserved, kind, data, length) };
    if r != ERROR_SUCCESS && r != ERROR_MORE_DATA {
        return r;
    }
    unsafe {
        let len = narrow.iter().position(|&b| b == 0).unwrap_or(n as usize) as u32;
        if *name_length <= len {
            *name_length = len;
            return ERROR_MORE_DATA;
        }
        for i in 0..len as usize {
            name.add(i).write_unaligned(narrow[i] as u16);
        }
        name.add(len as usize).write_unaligned(0);
        *name_length = len;
    }
    r
}

/// `RegQueryInfoKeyW`: the narrow call's counts and sizes; no class.
#[unsafe(no_mangle)]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "win64" fn RegQueryInfoKeyW(
    key: usize, class: *mut u16, class_length: *mut u32, reserved: *mut u32,
    subkeys: *mut u32, longest_subkey: *mut u32, longest_class: *mut u32,
    values: *mut u32, longest_name: *mut u32, longest_value: *mut u32,
    security: *mut u32, written: *mut c_void,
) -> i32 {
    let r = unsafe {
        RegQueryInfoKeyA(key, core::ptr::null_mut(), core::ptr::null_mut(), reserved, subkeys,
                         longest_subkey, longest_class, values, longest_name, longest_value,
                         security, written)
    };
    if r == ERROR_SUCCESS {
        unsafe {
            if !class.is_null() && !class_length.is_null() && *class_length > 0 {
                class.write_unaligned(0);
            }
            if !class_length.is_null() {
                *class_length = 0;
            }
            if !longest_class.is_null() {
                *longest_class = 0;
            }
        }
    }
    r
}

/// The RRF_RT_* bit a value type answers to.
fn type_bit(kind: u32) -> u32 {
    match kind {
        0 => 0x01,  // REG_NONE
        1 => 0x02,  // REG_SZ
        2 => 0x04,  // REG_EXPAND_SZ
        3 => 0x08,  // REG_BINARY
        4 => 0x10,  // REG_DWORD
        7 => 0x20,  // REG_MULTI_SZ
        11 => 0x40, // REG_QWORD
        _ => 0,
    }
}

/// Whether the first `units` UTF-16 units of `bytes` end in `k` NULs.
fn ends_in_nuls(bytes: &[u8], units: usize, k: usize) -> bool {
    units >= k && (0..k).all(|j| bytes[(units - 1 - j) * 2] == 0 && bytes[(units - 1 - j) * 2 + 1] == 0)
}

/// `RegGetValueW`: a value, from a subkey if one is named, restricted to
/// the types the flags allow. Strings come back terminated, which the
/// stored data need not be; REG_EXPAND_SZ is expanded and reported as
/// REG_SZ unless RRF_NOEXPAND.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn RegGetValueW(
    key: usize, subkey: *const u16, value: *const u16, flags: u32,
    kind: *mut u32, data: *mut u8, length: *mut u32,
) -> i32 {
    const RRF_NOEXPAND: u32 = 0x1000_0000;
    const RRF_ZEROONFAILURE: u32 = 0x2000_0000;
    const TYPE_MASK: u32 = 0xFFFF;
    if flags & TYPE_MASK == 0 || (!data.is_null() && length.is_null()) {
        return ERROR_INVALID_PARAMETER;
    }
    let room = if length.is_null() { 0 } else { unsafe { *length } };
    let zero_on_failure = |r: i32| -> i32 {
        if r != ERROR_SUCCESS && flags & RRF_ZEROONFAILURE != 0 && !data.is_null() {
            unsafe { core::ptr::write_bytes(data, 0, room as usize) };
        }
        r
    };
    let mut opened = 0usize;
    let from = if !subkey.is_null() && unsafe { subkey.read_unaligned() } != 0 {
        let r = unsafe { RegOpenKeyExW(key, subkey, 0, 0x2_0019, &mut opened) };
        if r != ERROR_SUCCESS {
            return zero_on_failure(r);
        }
        opened
    } else {
        key
    };
    let result = (|| unsafe {
        // The size and type first, then the data into a buffer of our
        // own large enough to add a terminator or expand.
        let mut t = 0u32;
        let mut need = 0u32;
        let r = RegQueryValueExW(from, value, core::ptr::null_mut(), &mut t, core::ptr::null_mut(), &mut need);
        if r != ERROR_SUCCESS {
            return r;
        }
        let expand = t == 2 && flags & RRF_NOEXPAND == 0;
        let reported = if expand { 1 } else { t };
        if type_bit(reported) & flags == 0 && !(expand && type_bit(2) & flags != 0) {
            return ERROR_UNSUPPORTED_TYPE;
        }
        // In the heap: two four-kilobyte buffers on the stack would need
        // a stack probe this library has no runtime to provide.
        let space = HeapAlloc(GetProcessHeap(), 0x8, 8192) as *mut u8;
        if space.is_null() {
            return 14; // ERROR_OUTOFMEMORY
        }
        let r = fetch(from, value, flags, kind, data, length, room, need, t, expand, reported,
                      core::slice::from_raw_parts_mut(space, 4096),
                      core::slice::from_raw_parts_mut(space.add(4096) as *mut u16, 2048));
        HeapFree(GetProcessHeap(), 0, space as *mut c_void);
        r
    })();
    if opened != 0 {
        RegCloseKey(opened);
    }
    zero_on_failure(result)
}

/// The rest of `RegGetValueW`, with its buffers.
#[allow(clippy::too_many_arguments)]
unsafe fn fetch(
    from: usize, value: *const u16, _flags: u32, kind: *mut u32, data: *mut u8, length: *mut u32,
    room: u32, need: u32, mut t: u32, expand: bool, reported: u32,
    buffer: &mut [u8], expanded: &mut [u16],
) -> i32 {
    unsafe {
        if need as usize + 4 > buffer.len() {
            return ERROR_MORE_DATA;
        }
        let mut got = need;
        let r = RegQueryValueExW(from, value, core::ptr::null_mut(), &mut t, buffer.as_mut_ptr(), &mut got);
        if r != ERROR_SUCCESS {
            return r;
        }
        let mut out_len = got as usize;
        let source: &[u8] = if matches!(t, 1 | 2 | 7) {
            // Wide strings, terminated: one NUL for REG_SZ and
            // REG_EXPAND_SZ, two for REG_MULTI_SZ.
            let terminators = if t == 7 { 2 } else { 1 };
            let mut units = out_len / 2;
            while !ends_in_nuls(&buffer, units, terminators) && units * 2 + 2 <= buffer.len() {
                buffer[units * 2] = 0;
                buffer[units * 2 + 1] = 0;
                units += 1;
            }
            out_len = units * 2;
            if expand {
                let n = ExpandEnvironmentStringsW(buffer.as_ptr() as *const u16, expanded.as_mut_ptr(), 2048);
                if n == 0 || n > 2048 {
                    return ERROR_MORE_DATA;
                }
                out_len = n as usize * 2;
                core::slice::from_raw_parts(expanded.as_ptr() as *const u8, out_len)
            } else {
                &buffer[..out_len]
            }
        } else {
            &buffer[..out_len]
        };
        if !kind.is_null() {
            *kind = reported;
        }
        if !length.is_null() {
            *length = out_len as u32;
        }
        if data.is_null() {
            return ERROR_SUCCESS;
        }
        if (room as usize) < out_len {
            return ERROR_MORE_DATA;
        }
        core::ptr::copy_nonoverlapping(source.as_ptr(), data, out_len);
        ERROR_SUCCESS
    }
}

/// `RegGetValueA`: the names narrowed to wide and the call above; the
/// data as it comes.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn RegGetValueA(
    key: usize, subkey: *const u8, value: *const u8, flags: u32,
    kind: *mut u32, data: *mut u8, length: *mut u32,
) -> i32 {
    let widen = |s: *const u8, into: &mut [u16; PATH_MAX]| -> *const u16 {
        if s.is_null() {
            return core::ptr::null();
        }
        let mut i = 0;
        while i + 1 < PATH_MAX && unsafe { s.add(i).read() } != 0 {
            into[i] = unsafe { s.add(i).read() } as u16;
            i += 1;
        }
        into[i] = 0;
        into.as_ptr()
    };
    let mut a = [0u16; PATH_MAX];
    let mut b = [0u16; PATH_MAX];
    let (s, v) = (widen(subkey, &mut a), widen(value, &mut b));
    unsafe { RegGetValueW(key, s, v, flags, kind, data, length) }
}

// ---- the event log ---------------------------------------------------------------
//
// There is no event log service here, so there is no source to register
// with it: `RegisterEventSource` refuses the way it does on Windows when
// the service is not running, and the calls that take a source's handle
// are only ever given one this library did not make.

#[unsafe(no_mangle)]
pub extern "win64" fn RegisterEventSourceW(_server: *const u16, _source: *const u16) -> *mut c_void {
    unsafe { SetLastError(ERROR_SERVICE_NOT_ACTIVE) };
    core::ptr::null_mut()
}

#[unsafe(no_mangle)]
pub extern "win64" fn RegisterEventSourceA(_server: *const u8, _source: *const u8) -> *mut c_void {
    unsafe { SetLastError(ERROR_SERVICE_NOT_ACTIVE) };
    core::ptr::null_mut()
}

#[unsafe(no_mangle)]
pub extern "win64" fn DeregisterEventSource(_source: *mut c_void) -> i32 {
    unsafe { SetLastError(ERROR_INVALID_HANDLE) };
    0
}

#[unsafe(no_mangle)]
#[allow(clippy::too_many_arguments)]
pub extern "win64" fn ReportEventA(
    _source: *mut c_void, _kind: u16, _category: u16, _id: u32, _sid: *mut c_void,
    _strings: u16, _size: u32, _text: *const *const u8, _data: *const c_void,
) -> i32 {
    unsafe { SetLastError(ERROR_INVALID_HANDLE) };
    0
}

// ---- services, and the authority that keeps policy --------------------------------
//
// Windows runs a service controller that programs reach to start, stop
// and ask about services, and a security authority that keeps accounts'
// rights. Neither is here: there are no services, and one user who may
// do everything. A program that tries to reach either is told what
// Windows says when it cannot be reached, and so has no handle to give
// the calls that want one.

const RPC_S_SERVER_UNAVAILABLE: u32 = 1722;
const STATUS_INVALID_HANDLE: u32 = 0xC000_0008;
const RPC_NT_SERVER_UNAVAILABLE: u32 = 0xC002_0017;

#[unsafe(no_mangle)]
pub extern "win64" fn OpenSCManagerW(_machine: *const u16, _database: *const u16, _access: u32) -> *mut c_void {
    unsafe { SetLastError(RPC_S_SERVER_UNAVAILABLE) };
    core::ptr::null_mut()
}

#[unsafe(no_mangle)]
pub extern "win64" fn OpenServiceW(_manager: *mut c_void, _name: *const u16, _access: u32) -> *mut c_void {
    unsafe { SetLastError(ERROR_INVALID_HANDLE) };
    core::ptr::null_mut()
}

#[unsafe(no_mangle)]
pub extern "win64" fn QueryServiceStatus(_service: *mut c_void, _status: *mut c_void) -> i32 {
    unsafe { SetLastError(ERROR_INVALID_HANDLE) };
    0
}

#[unsafe(no_mangle)]
pub extern "win64" fn CloseServiceHandle(_handle: *mut c_void) -> i32 {
    unsafe { SetLastError(ERROR_INVALID_HANDLE) };
    0
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn LsaOpenPolicy(_system: *const c_void, _attributes: *const c_void, _access: u32, policy: *mut *mut c_void) -> u32 {
    if !policy.is_null() {
        unsafe { policy.write_unaligned(core::ptr::null_mut()) };
    }
    RPC_NT_SERVER_UNAVAILABLE
}

#[unsafe(no_mangle)]
pub extern "win64" fn LsaClose(_policy: *mut c_void) -> u32 {
    STATUS_INVALID_HANDLE
}

#[unsafe(no_mangle)]
pub extern "win64" fn LsaAddAccountRights(_policy: *mut c_void, _sid: *const c_void, _rights: *const c_void, _count: u32) -> u32 {
    STATUS_INVALID_HANDLE
}

/// A status as the error the older calls give for it: ntdll's own table.
#[unsafe(no_mangle)]
pub extern "win64" fn LsaNtStatusToWinError(status: u32) -> u32 {
    #[link(name = "ntdll", kind = "raw-dylib")]
    unsafe extern "system" {
        fn RtlNtStatusToDosError(status: u32) -> u32;
    }
    unsafe { RtlNtStatusToDosError(status) }
}

#[unsafe(no_mangle)]
#[allow(clippy::too_many_arguments)]
pub extern "win64" fn ReportEventW(
    _source: *mut c_void, _kind: u16, _category: u16, _id: u32, _sid: *mut c_void,
    _strings: u16, _size: u32, _text: *const *const u16, _data: *const c_void,
) -> i32 {
    unsafe { SetLastError(ERROR_INVALID_HANDLE) };
    0
}
