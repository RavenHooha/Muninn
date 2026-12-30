//! How an object is protected, asked and changed: files, registry keys
//! and kernel objects, by name or by handle.
//!
//! Nothing is. There is one user and no check, on any object, that asks
//! who is calling. A descriptor can say exactly that, and it is the
//! answer to every question here: the owner and the group are Everyone,
//! and the DACL is there and NULL, which means that everyone may do
//! everything. (An *empty* DACL would mean the opposite.) There is no
//! SACL: nothing is audited, and nothing has an integrity label.
//!
//! The same descriptor is all that can be set. Asked for any other, the
//! call fails with ERROR_NOT_SUPPORTED: a program that is about to keep a
//! secret in a file it has closed to others has to hear that it is open.

use super::*;
use core::ffi::c_void;

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn GetLastError() -> u32;
    fn GetFileAttributesW(name: *const u16) -> u32;
    fn GetHandleInformation(handle: *mut c_void, flags: *mut u32) -> i32;
    fn OpenEventW(access: u32, inherit: i32, name: *const u16) -> *mut c_void;
    fn OpenMutexW(access: u32, inherit: i32, name: *const u16) -> *mut c_void;
    fn OpenSemaphoreW(access: u32, inherit: i32, name: *const u16) -> *mut c_void;
    fn OpenFileMappingW(access: u32, inherit: i32, name: *const u16) -> *mut c_void;
    fn CloseHandle(handle: *mut c_void) -> i32;
}

const SE_FILE_OBJECT: u32 = 1;
const SE_SERVICE: u32 = 2;
const SE_PRINTER: u32 = 3;
const SE_REGISTRY_KEY: u32 = 4;
const SE_LMSHARE: u32 = 5;
const SE_KERNEL_OBJECT: u32 = 6;
const SE_WINDOW_OBJECT: u32 = 7;
const SE_DS_OBJECT: u32 = 8;
const SE_DS_OBJECT_ALL: u32 = 9;

const OWNER: u32 = 1;
const GROUP: u32 = 2;
const DACL: u32 = 4;
/// The SACL, and the parts of it that can be asked for by themselves:
/// the label, attributes, the policy, trust and the access filter.
const SACLS: u32 = 0x8 | 0x10 | 0x20 | 0x40 | 0x80 | 0x100;

const ERROR_DEV_NOT_EXIST: u32 = 55;
const ERROR_SERVICE_DOES_NOT_EXIST: u32 = 1060;
const ERROR_INVALID_PRINTER_NAME: u32 = 1801;
const NERR_NET_NAME_NOT_FOUND: u32 = 2310;

/// Whether there is an object of that name, and if not, why not.
unsafe fn named(name: *const u16, kind: u32) -> Result<(), u32> {
    if name.is_null() {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let text = unsafe { wide(name) };
    if text.is_empty() {
        return Err(ERROR_INVALID_NAME);
    }
    match kind {
        SE_FILE_OBJECT => match unsafe { GetFileAttributesW(name) } {
            u32::MAX => Err(unsafe { GetLastError() }),
            _ => Ok(()),
        },
        SE_REGISTRY_KEY => key(text),
        SE_KERNEL_OBJECT => {
            const SYNCHRONIZE: u32 = 0x10_0000;
            const FILE_MAP_READ: u32 = 4;
            unsafe {
                let found = [
                    OpenEventW(SYNCHRONIZE, 0, name), OpenMutexW(SYNCHRONIZE, 0, name),
                    OpenSemaphoreW(SYNCHRONIZE, 0, name), OpenFileMappingW(FILE_MAP_READ, 0, name),
                ];
                let mut any = false;
                for handle in found.into_iter().filter(|h| !h.is_null()) {
                    CloseHandle(handle);
                    any = true;
                }
                any.then_some(()).ok_or(ERROR_FILE_NOT_FOUND)
            }
        }
        // There are no services, printers, shares, or directories of the
        // Active kind, and window stations cannot be looked up here.
        SE_SERVICE => Err(ERROR_SERVICE_DOES_NOT_EXIST),
        SE_PRINTER => Err(ERROR_INVALID_PRINTER_NAME),
        SE_LMSHARE => Err(NERR_NET_NAME_NOT_FOUND),
        SE_WINDOW_OBJECT => Err(ERROR_FILE_NOT_FOUND),
        SE_DS_OBJECT | SE_DS_OBJECT_ALL => Err(ERROR_DEV_NOT_EXIST),
        _ => Err(ERROR_INVALID_PARAMETER),
    }
}

/// `CURRENT_USER\Software`, as this call spells keys.
fn key(name: &[u16]) -> Result<(), u32> {
    const ROOTS: &[(&str, usize)] = &[
        ("CLASSES_ROOT", 0x8000_0000), ("CURRENT_USER", 0x8000_0001), ("MACHINE", 0x8000_0002), ("USERS", 0x8000_0003),
    ];
    let end = name.iter().position(|&c| c == b'\\' as u16).unwrap_or(name.len());
    let &(_, root) = ROOTS.iter().find(|(r, _)| is(&name[..end], r)).ok_or(ERROR_INVALID_PARAMETER)?;
    let Some(rest) = name.get(end + 1..).filter(|r| !r.is_empty()) else {
        return Ok(());
    };
    const KEY_READ: u32 = 0x2_0019;
    let mut opened = 0;
    // `rest` ends where `name` does, at its terminator.
    match unsafe { crate::RegOpenKeyExW(root, rest.as_ptr(), 0, KEY_READ, &mut opened) } {
        0 => {
            crate::RegCloseKey(opened);
            Ok(())
        }
        code => Err(code as u32),
    }
}

/// Whether a handle is one.
unsafe fn held(handle: *mut c_void, kind: u32) -> Result<(), u32> {
    let there = match kind {
        SE_FILE_OBJECT | SE_KERNEL_OBJECT => {
            // This process and this thread, which are not in any table.
            let mut flags = 0;
            matches!(handle as isize, -1 | -2)
                || !handle.is_null() && unsafe { GetHandleInformation(handle, &mut flags) } != 0
        }
        SE_REGISTRY_KEY => crate::keys::is_key(handle as usize),
        SE_SERVICE | SE_PRINTER | SE_LMSHARE => false,
        // user32's to know, not this library's.
        SE_WINDOW_OBJECT => return Err(ERROR_NOT_SUPPORTED),
        _ => return Err(ERROR_INVALID_PARAMETER),
    };
    there.then_some(()).ok_or(ERROR_INVALID_HANDLE)
}

/// Where the parts of the answer go. Any may be null.
struct Out {
    owner: *mut *mut c_void,
    group: *mut *mut c_void,
    dacl: *mut *mut c_void,
    sacl: *mut *mut c_void,
    descriptor: *mut *mut c_void,
}

unsafe fn give(found: Result<(), u32>, info: u32, out: Out) -> u32 {
    let put = |to: *mut *mut c_void, value: *mut c_void| {
        if !to.is_null() {
            unsafe { to.write_unaligned(value) };
        }
    };
    let null = core::ptr::null_mut();
    if [out.owner, out.group, out.dacl, out.sacl, out.descriptor].iter().all(|p| p.is_null()) {
        return ERROR_INVALID_PARAMETER;
    }
    if let Err(code) = found {
        for (bit, to) in [(OWNER, out.owner), (GROUP, out.group), (DACL, out.dacl), (SACLS, out.sacl), (!0, out.descriptor)] {
            if info & bit != 0 || bit == !0 {
                put(to, null);
            }
        }
        return code;
    }
    // One block: the descriptor, and Everyone for its owner and group.
    const EVERYONE_AT: usize = descriptor::RELATIVE_HEADER;
    let mut bytes = [0u8; EVERYONE_AT + sid::EVERYONE.len()];
    let mut control = descriptor::SELF_RELATIVE;
    if info & DACL != 0 {
        control |= descriptor::DACL_PRESENT;
    }
    bytes[0] = 1;
    bytes[2..4].copy_from_slice(&control.to_le_bytes());
    for (bit, field) in [(OWNER, 4), (GROUP, 8)] {
        if info & bit != 0 {
            bytes[field] = EVERYONE_AT as u8;
        }
    }
    bytes[EVERYONE_AT..].copy_from_slice(&sid::EVERYONE);
    let block = local_copy(&bytes);
    if block.is_null() {
        return ERROR_NOT_ENOUGH_MEMORY;
    }
    let everyone = unsafe { block.add(EVERYONE_AT) } as *mut c_void;
    for (bit, to, value) in [(OWNER, out.owner, everyone), (GROUP, out.group, everyone), (DACL, out.dacl, null), (SACLS, out.sacl, null)] {
        if info & bit != 0 {
            put(to, value);
        }
    }
    // Without a place for the descriptor the block cannot be freed, which
    // is so on Windows too when a part of it was asked for.
    put(out.descriptor, block as *mut c_void);
    ERROR_SUCCESS
}

/// Whether what is asked for is what there is.
unsafe fn set(
    found: Result<(), u32>, info: u32, owner: *const u8, group: *const u8, dacl: *const u8, sacl: *const u8,
) -> u32 {
    if let Err(code) = found {
        return code;
    }
    if info & (OWNER | GROUP | DACL | SACLS) == 0 {
        return ERROR_INVALID_PARAMETER;
    }
    let mut already = true;
    for (bit, sid) in [(OWNER, owner), (GROUP, group)] {
        if info & bit != 0 {
            if sid.is_null() {
                return ERROR_INVALID_PARAMETER;
            }
            let Some(sid) = (unsafe { sid::at(sid) }) else {
                return ERROR_INVALID_SID;
            };
            already &= sid == sid::EVERYONE;
        }
    }
    for (bits, acl) in [(DACL, dacl), (SACLS, sacl)] {
        if info & bits != 0 && !acl.is_null() {
            if unsafe { acl::valid_at(acl) }.is_none() {
                return ERROR_INVALID_ACL;
            }
            already = false;
        }
    }
    if already { ERROR_SUCCESS } else { ERROR_NOT_SUPPORTED }
}

#[unsafe(no_mangle)]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "win64" fn GetNamedSecurityInfoW(
    name: *const u16, kind: u32, info: u32, owner: *mut *mut c_void, group: *mut *mut c_void,
    dacl: *mut *mut c_void, sacl: *mut *mut c_void, descriptor: *mut *mut c_void,
) -> u32 {
    if name.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    unsafe { give(named(name, kind), info, Out { owner, group, dacl, sacl, descriptor }) }
}

#[unsafe(no_mangle)]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "win64" fn GetSecurityInfo(
    handle: *mut c_void, kind: u32, info: u32, owner: *mut *mut c_void, group: *mut *mut c_void,
    dacl: *mut *mut c_void, sacl: *mut *mut c_void, descriptor: *mut *mut c_void,
) -> u32 {
    if handle.is_null() {
        return ERROR_INVALID_HANDLE;
    }
    unsafe { give(held(handle, kind), info, Out { owner, group, dacl, sacl, descriptor }) }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn SetNamedSecurityInfoW(
    name: *const u16, kind: u32, info: u32, owner: *const u8, group: *const u8, dacl: *const u8, sacl: *const u8,
) -> u32 {
    unsafe { set(named(name, kind), info, owner, group, dacl, sacl) }
}

/// A file's protection from a descriptor: the same asked of a file by
/// its name, with the parts the flags name.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn SetFileSecurityW(name: *const u16, info: u32, descriptor: *const c_void) -> i32 {
    const SE_FILE_OBJECT: u32 = 1;
    let (mut owner, mut group, mut dacl, mut sacl) = (core::ptr::null_mut(), core::ptr::null_mut(), core::ptr::null_mut(), core::ptr::null_mut());
    let (mut defaulted, mut present) = (0, 0);
    unsafe {
        if descriptor::IsValidSecurityDescriptor(descriptor) == 0 {
            return 0;
        }
        descriptor::GetSecurityDescriptorOwner(descriptor, &mut owner, &mut defaulted);
        descriptor::GetSecurityDescriptorGroup(descriptor, &mut group, &mut defaulted);
        descriptor::GetSecurityDescriptorDacl(descriptor, &mut present, &mut dacl, &mut defaulted);
        descriptor::GetSecurityDescriptorSacl(descriptor, &mut present, &mut sacl, &mut defaulted);
        match SetNamedSecurityInfoW(name, SE_FILE_OBJECT, info, owner as *const u8, group as *const u8, dacl as *const u8, sacl as *const u8) {
            ERROR_SUCCESS => 1,
            code => no(code),
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn SetSecurityInfo(
    handle: *mut c_void, kind: u32, info: u32, owner: *const u8, group: *const u8, dacl: *const u8, sacl: *const u8,
) -> u32 {
    unsafe { set(held(handle, kind), info, owner, group, dacl, sacl) }
}
