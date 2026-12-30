//! Security descriptors, in both their forms: absolute, with pointers to
//! its four parts, and self-relative, with offsets to them and the parts
//! after it in the same block.

use super::*;
use core::ffi::c_void;

pub const OWNER_DEFAULTED: u16 = 0x0001;
pub const GROUP_DEFAULTED: u16 = 0x0002;
pub const DACL_PRESENT: u16 = 0x0004;
pub const DACL_DEFAULTED: u16 = 0x0008;
pub const SACL_PRESENT: u16 = 0x0010;
pub const SACL_DEFAULTED: u16 = 0x0020;
pub const DACL_AUTO_INHERIT_REQ: u16 = 0x0100;
pub const DACL_AUTO_INHERITED: u16 = 0x0400;
pub const DACL_PROTECTED: u16 = 0x1000;
pub const SELF_RELATIVE: u16 = 0x8000;

pub const RELATIVE_HEADER: usize = 20;

const REVISION: u8 = 1;

/// SECURITY_DESCRIPTOR in its absolute form. The self-relative one has
/// four-byte offsets where this has pointers.
#[repr(C)]
pub struct Absolute {
    revision: u8,
    spare: u8,
    control: u16,
    owner: *mut c_void,
    group: *mut c_void,
    sacl: *mut c_void,
    dacl: *mut c_void,
}

/// Either form, with where its parts are. A part that is not there is
/// null.
pub(super) struct View {
    pub(super) control: u16,
    pub(super) owner: *mut c_void,
    pub(super) group: *mut c_void,
    pub(super) sacl: *mut c_void,
    pub(super) dacl: *mut c_void,
    /// An offset pointed back into the header, where no part can be.
    folded: bool,
}

pub(super) unsafe fn view(sd: *const c_void) -> Result<View, u32> {
    if sd.is_null() {
        return Err(ERROR_INVALID_SECURITY_DESCR);
    }
    let bytes = sd as *const u8;
    unsafe {
        if bytes.read() != REVISION {
            return Err(ERROR_UNKNOWN_REVISION);
        }
        let control = (bytes.add(2) as *const u16).read_unaligned();
        if control & SELF_RELATIVE == 0 {
            let a = (sd as *const Absolute).read_unaligned();
            return Ok(View { control, owner: a.owner, group: a.group, sacl: a.sacl, dacl: a.dacl, folded: false });
        }
        let offsets = (bytes.add(4) as *const [u32; 4]).read_unaligned();
        let part = |i: usize| match offsets[i] {
            0 => core::ptr::null_mut(),
            n => bytes.add(n as usize) as *mut c_void,
        };
        // The offset of a list that is not there is not looked at.
        let there = [true, true, control & SACL_PRESENT != 0, control & DACL_PRESENT != 0];
        let folded = offsets.iter().zip(there).any(|(&n, there)| there && n != 0 && (n as usize) < RELATIVE_HEADER);
        Ok(View { control, owner: part(0), group: part(1), sacl: part(2), dacl: part(3), folded })
    }
}

impl View {
    /// Whether every part that is there is what it should be. A list that
    /// the control bits do not mention is not looked at.
    pub(super) unsafe fn valid(&self) -> bool {
        let sid = |s: *mut c_void| s.is_null() || unsafe { sid::at(s as *const u8) }.is_some();
        let acl = |a: *mut c_void, bit: u16| {
            self.control & bit == 0 || a.is_null() || unsafe { acl::valid_at(a as *const u8) }.is_some()
        };
        !self.folded && sid(self.owner) && sid(self.group) && acl(self.sacl, SACL_PRESENT) && acl(self.dacl, DACL_PRESENT)
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn IsValidSecurityDescriptor(sd: *const c_void) -> i32 {
    if unsafe { view(sd).is_ok_and(|v| v.valid()) } { 1 } else { no(ERROR_INVALID_SECURITY_DESCR) }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetSecurityDescriptorControl(
    sd: *const c_void, control: *mut u16, revision: *mut u32,
) -> i32 {
    if sd.is_null() || control.is_null() || revision.is_null() {
        return no(ERROR_INVALID_PARAMETER);
    }
    // The revision is told even when it is one nobody knows.
    unsafe { revision.write_unaligned((sd as *const u8).read() as u32) };
    answer(unsafe { view(sd) }.map(|v| unsafe { control.write_unaligned(v.control) }))
}

/// A list: whether there is one, where, and whether it was a default.
/// With none, where is left alone.
unsafe fn give_list(
    sd: *const c_void, present: *mut i32, list: *mut *mut c_void, defaulted: *mut i32, sacl: bool,
) -> i32 {
    if present.is_null() || list.is_null() || defaulted.is_null() {
        return no(ERROR_INVALID_PARAMETER);
    }
    answer(unsafe { view(sd) }.map(|v| {
        let (at, here, default) = if sacl { (v.sacl, SACL_PRESENT, SACL_DEFAULTED) } else {
            (v.dacl, DACL_PRESENT, DACL_DEFAULTED)
        };
        let there = v.control & here != 0;
        unsafe {
            present.write_unaligned(there as i32);
            defaulted.write_unaligned((there && v.control & default != 0) as i32);
            if there {
                list.write_unaligned(at);
            }
        }
    }))
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetSecurityDescriptorDacl(
    sd: *const c_void, present: *mut i32, dacl: *mut *mut c_void, defaulted: *mut i32,
) -> i32 {
    unsafe { give_list(sd, present, dacl, defaulted, false) }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetSecurityDescriptorSacl(
    sd: *const c_void, present: *mut i32, sacl: *mut *mut c_void, defaulted: *mut i32,
) -> i32 {
    unsafe { give_list(sd, present, sacl, defaulted, true) }
}

unsafe fn give_sid(sd: *const c_void, sid: *mut *mut c_void, defaulted: *mut i32, group: bool) -> i32 {
    if sid.is_null() || defaulted.is_null() {
        return no(ERROR_INVALID_PARAMETER);
    }
    answer(unsafe { view(sd) }.map(|v| {
        let (at, default) = if group { (v.group, GROUP_DEFAULTED) } else { (v.owner, OWNER_DEFAULTED) };
        unsafe {
            sid.write_unaligned(at);
            defaulted.write_unaligned((v.control & default != 0) as i32);
        }
    }))
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetSecurityDescriptorOwner(
    sd: *const c_void, owner: *mut *mut c_void, defaulted: *mut i32,
) -> i32 {
    unsafe { give_sid(sd, owner, defaulted, false) }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetSecurityDescriptorGroup(
    sd: *const c_void, group: *mut *mut c_void, defaulted: *mut i32,
) -> i32 {
    unsafe { give_sid(sd, group, defaulted, true) }
}

// ---- building one ------------------------------------------------------------

/// An absolute descriptor with nothing in it.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn InitializeSecurityDescriptor(sd: *mut Absolute, revision: u32) -> i32 {
    if sd.is_null() {
        return no(ERROR_INVALID_PARAMETER);
    }
    if revision != REVISION as u32 {
        return no(ERROR_UNKNOWN_REVISION);
    }
    let none = core::ptr::null_mut();
    unsafe {
        sd.write_unaligned(Absolute {
            revision: REVISION, spare: 0, control: 0, owner: none, group: none, sacl: none, dacl: none,
        })
    };
    1
}

/// Changes an absolute descriptor. A self-relative one has no room for a
/// part from elsewhere.
unsafe fn change(sd: *mut Absolute, with: impl FnOnce(&mut Absolute)) -> i32 {
    if sd.is_null() {
        return no(ERROR_INVALID_PARAMETER);
    }
    unsafe {
        let mut a = sd.read_unaligned();
        if a.revision != REVISION {
            return no(ERROR_UNKNOWN_REVISION);
        }
        if a.control & SELF_RELATIVE != 0 {
            return no(ERROR_INVALID_SECURITY_DESCR);
        }
        with(&mut a);
        sd.write_unaligned(a);
    }
    1
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn SetSecurityDescriptorDacl(
    sd: *mut Absolute, present: i32, dacl: *mut c_void, defaulted: i32,
) -> i32 {
    unsafe {
        change(sd, |a| {
            a.control &= !(DACL_PRESENT | DACL_DEFAULTED);
            a.dacl = core::ptr::null_mut();
            if present != 0 {
                a.control |= DACL_PRESENT;
                a.dacl = dacl;
                if defaulted != 0 {
                    a.control |= DACL_DEFAULTED;
                }
            }
        })
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn SetSecurityDescriptorOwner(sd: *mut Absolute, owner: *mut c_void, defaulted: i32) -> i32 {
    unsafe {
        change(sd, |a| {
            a.owner = owner;
            a.control &= !OWNER_DEFAULTED;
            if defaulted != 0 {
                a.control |= OWNER_DEFAULTED;
            }
        })
    }
}
