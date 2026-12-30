//! `SetEntriesInAclW`: a list with who may do what added to it, taken
//! from it or replaced in it.
//!
//! Each change is made to the old entries, and what it could not say by
//! changing one of those it says with a new entry. Changes in one call do
//! not see each other's new entries. New denials and audits go first, and new grants
//! before the old ones, so that a list in the order Windows wants stays
//! in it; one that was not is not put in it, and its new grants go last.
//! Inherited entries are never changed and stay at the end.

use super::*;
use acl::*;
use alloc::vec::Vec;

/// TRUSTEE_W.
#[repr(C)]
pub struct Trustee {
    multiple: *const Trustee,
    operation: u32,
    form: u32,
    kind: u32,
    name: *const u16,
}

/// EXPLICIT_ACCESS_W.
#[repr(C)]
pub struct Access {
    rights: u32,
    mode: u32,
    inheritance: u32,
    trustee: Trustee,
}

/// OBJECTS_AND_SID.
#[repr(C)]
struct ObjectsAndSid {
    present: u32,
    object: [u8; 16],
    inherited: [u8; 16],
    sid: *const u8,
}

const GRANT: u32 = 1;
const SET: u32 = 2;
const DENY: u32 = 3;
const REVOKE: u32 = 4;
const AUDIT_SUCCESS: u32 = 5;
const AUDIT_FAILURE: u32 = 6;

const FORM_SID: u32 = 0;
const FORM_NAME: u32 = 1;
const FORM_OBJECTS_AND_SID: u32 = 3;

/// Who a change is about: a SID, and the GUIDs of an object entry.
struct About {
    sid: Vec<u8>,
    /// Which GUIDs - perhaps none - and the GUIDs, as an object entry
    /// holds them. Empty for an ordinary entry.
    object: Vec<u8>,
}

/// The accounts there are: the one user, and what every machine has.
fn account(name: &[u16]) -> Option<Vec<u8>> {
    const NAMES: &[(&str, &str, &str)] = &[
        ("", "Everyone", "WD"), ("", "CREATOR OWNER", "CO"), ("", "CREATOR GROUP", "CG"),
        ("NT AUTHORITY\\", "SYSTEM", "SY"), ("NT AUTHORITY\\", "LOCAL SERVICE", "LS"),
        ("NT AUTHORITY\\", "NETWORK SERVICE", "NS"), ("NT AUTHORITY\\", "Authenticated Users", "AU"),
        ("NT AUTHORITY\\", "INTERACTIVE", "IU"), ("BUILTIN\\", "Administrators", "BA"), ("BUILTIN\\", "Users", "BU"),
        ("BUILTIN\\", "Guests", "BG"),
    ];
    if is(name, "CURRENT_USER") || is(name, "muninn") {
        return Some(sid::user());
    }
    NAMES.iter().find_map(|(place, account, letters)| {
        let bare = name.get(place.len()..).filter(|_| is(&name[..place.len()], place)).unwrap_or(name);
        is(bare, account).then(|| sid::parse(&letters.encode_utf16().collect::<Vec<u16>>()).ok()).flatten()
    })
}

unsafe fn about(trustee: &Trustee) -> Result<About, u32> {
    if !trustee.multiple.is_null() || trustee.operation != 0 || trustee.name.is_null() {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let given = |sid: *const u8| unsafe { sid::at(sid) }.map(<[u8]>::to_vec).ok_or(ERROR_INVALID_PARAMETER);
    match trustee.form {
        FORM_SID => Ok(About { sid: given(trustee.name as *const u8)?, object: Vec::new() }),
        FORM_NAME => {
            let sid = account(unsafe { wide(trustee.name) }).ok_or(ERROR_NONE_MAPPED)?;
            Ok(About { sid, object: Vec::new() })
        }
        FORM_OBJECTS_AND_SID => {
            let o = unsafe { (trustee.name as *const ObjectsAndSid).read_unaligned() };
            let present = o.present & (TYPE_PRESENT | INHERITED_TYPE_PRESENT);
            let mut object = present.to_le_bytes().to_vec();
            for (bit, guid) in [(TYPE_PRESENT, o.object), (INHERITED_TYPE_PRESENT, o.inherited)] {
                if present & bit != 0 {
                    object.extend_from_slice(&guid);
                }
            }
            Ok(About { sid: given(o.sid)?, object })
        }
        // OBJECTS_AND_NAME names its GUIDs too, by a directory's schema,
        // and there is no directory.
        _ => Err(ERROR_INVALID_PARAMETER),
    }
}

impl About {
    /// Whether an entry of this kind - ALLOWED, DENIED or AUDIT - is about
    /// the same trustee and the same kind of object. Never an inherited
    /// one, nor one with a condition.
    fn is_in(&self, ace: &[u8], plain: u8) -> bool {
        if ace[1] & INHERITED != 0 {
            return false;
        }
        if self.object.is_empty() {
            return ace[0] == plain && ace[8..].starts_with(&self.sid);
        }
        ace[0] == plain + ALLOWED_OBJECT && {
            let at = object_sid(ace);
            ace[8..at] == self.object && ace[at..].starts_with(&self.sid)
        }
    }

    fn entry(&self, plain: u8, flags: u8, rights: u32) -> Result<Vec<u8>, u32> {
        let kind = if self.object.is_empty() { plain } else { plain + ALLOWED_OBJECT };
        ace(kind, flags, rights, &[&self.object, &self.sid])
    }
}

fn mask(ace: &[u8]) -> u32 {
    u32_at(ace, 4)
}

fn set_mask(ace: &mut [u8], mask: u32) {
    ace[4..8].copy_from_slice(&mask.to_le_bytes());
}

/// An entry of the old list, and where it stays: before the new grants
/// (0), after them (1), or at the end with what was inherited (2).
struct Old {
    ace: Vec<u8>,
    place: u8,
}

fn changed(old: Option<&[u8]>, changes: &[Access]) -> Result<Vec<u8>, u32> {
    let mut revision = old.map_or(REVISION, |acl| acl[0].max(REVISION));
    let kept: Vec<Vec<u8>> = old.map_or(Vec::new(), |acl| aces(acl).flatten().map(<[u8]>::to_vec).collect());
    // What the old list had after its entries is kept, and so is the size.
    let spare = old.map_or(0, |acl| acl.len() - HEADER - kept.iter().map(Vec::len).sum::<usize>());
    let grants = |a: &Vec<u8>| matches!(a[0], ALLOWED | ALLOWED_OBJECT);
    let denies = |a: &Vec<u8>| matches!(a[0], DENIED | DENIED_OBJECT);
    // An old list with its denials first gets its new grants before its
    // old ones, and one without after everything. In the second an old
    // entry does not stand for a new one: what is between could decide
    // otherwise.
    let own = || kept.iter().filter(|a| a[1] & INHERITED == 0);
    let ordered = !own().skip_while(|a| !grants(a)).any(denies);
    let mut late = false;
    let mut kept: Vec<Old> = kept.iter().map(|ace| {
        let inherited = ace[1] & INHERITED != 0;
        late |= ordered && !inherited && grants(ace);
        Old { ace: ace.clone(), place: if inherited { 2 } else { late as u8 } }
    }).collect();
    // What is new, by where it goes.
    let (mut first, mut allowed) = (Vec::new(), Vec::new());
    for change in changes {
        let about = unsafe { about(&change.trustee)? };
        let Access { rights, mode, inheritance, .. } = *change;
        if !(GRANT..=AUDIT_FAILURE).contains(&mode) || inheritance & !0x1F != 0 {
            return Err(ERROR_INVALID_PARAMETER);
        }
        let inherit = inheritance as u8;
        if inherit & INHERITED != 0 {
            // Not this call's to add: inheriting puts those there.
            continue;
        }
        if !about.object.is_empty() {
            revision = REVISION_OBJECTS;
        }
        let alike = |ace: &[u8]| ace[1] & INHERITANCE == inherit;
        // Adds the rights to every old entry that says the same of the
        // same trustee; whether there was one.
        let join = |kept: &mut Vec<Old>, plain: u8, flags: u8| {
            let mut joined = false;
            let same = |a: &&mut Vec<u8>| ordered && about.is_in(a, plain) && alike(a) && a[1] & flags == flags;
            for ace in kept.iter_mut().map(|a| &mut a.ace).filter(same) {
                let both = mask(ace) | rights;
                set_mask(ace, both);
                joined = true;
            }
            joined
        };
        let clear = |kept: &mut Vec<Old>, kinds: &[u8]| {
            for ace in kept.iter_mut().map(|a| &mut a.ace).filter(|a| kinds.iter().any(|&k| about.is_in(a, k))) {
                set_mask(ace, 0);
            }
        };
        let new = |to: &mut Vec<Vec<u8>>, plain: u8, flags: u8| -> Result<(), u32> {
            to.push(about.entry(plain, inherit | flags, rights)?);
            Ok(())
        };
        match mode {
            GRANT => {
                for ace in kept.iter_mut().map(|a| &mut a.ace).filter(|a| about.is_in(a, DENIED) && alike(a)) {
                    let left = mask(ace) & !rights;
                    set_mask(ace, left);
                }
                if !join(&mut kept, ALLOWED, 0) {
                    new(&mut allowed, ALLOWED, 0)?;
                }
            }
            SET => {
                clear(&mut kept, &[ALLOWED, DENIED]);
                new(&mut allowed, ALLOWED, 0)?;
            }
            DENY => {
                if !join(&mut kept, DENIED, 0) {
                    new(&mut first, DENIED, 0)?;
                }
            }
            REVOKE => clear(&mut kept, &[ALLOWED, AUDIT]),
            _ => {
                let when = if mode == AUDIT_SUCCESS { 0x40 } else { 0x80 };
                if !join(&mut kept, AUDIT, when) {
                    new(&mut first, AUDIT, when)?;
                }
            }
        }
    }

    // An old entry left with no rights says nothing, and is not kept - not
    // before all the changes are made, for one may give it some again.
    kept.retain(|a| mask(&a.ace) != 0);
    let old = |place: u8| kept.iter().filter(move |a| a.place == place).map(|a| &a.ace);
    let (mut bytes, mut count) = (Vec::new(), 0);
    for ace in first.iter().chain(old(0)).chain(&allowed).chain(old(1)).chain(old(2)) {
        bytes.extend_from_slice(ace);
        count += 1;
    }
    list(revision, &bytes, count, spare)
}

/// A new list the caller frees with `LocalFree`: `old` - which may be
/// null, for none - with `count` changes made. An error code, not a BOOL.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn SetEntriesInAclW(
    count: u32, changes: *const Access, old: *const u8, out: *mut *mut u8,
) -> u32 {
    if out.is_null() || (count != 0 && changes.is_null()) {
        return ERROR_INVALID_PARAMETER;
    }
    let old = match (old.is_null(), unsafe { valid_at(old) }) {
        (true, _) => None,
        (_, None) => return ERROR_INVALID_PARAMETER,
        (_, some) => some,
    };
    unsafe { out.write_unaligned(core::ptr::null_mut()) };
    let done = match (count, old) {
        (0, None) => return ERROR_SUCCESS,
        (0, Some(old)) => Ok(old.to_vec()),
        _ => changed(old, unsafe { core::slice::from_raw_parts(changes, count as usize) }),
    };
    match done {
        Ok(acl) => {
            let copy = local_copy(&acl);
            if copy.is_null() {
                return ERROR_NOT_ENOUGH_MEMORY;
            }
            unsafe { out.write_unaligned(copy) };
            ERROR_SUCCESS
        }
        Err(code) => code,
    }
}

/// An entry about an account by its name: the caller's own string, not a
/// copy.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn BuildExplicitAccessWithNameW(
    access: *mut Access, name: *const u16, rights: u32, mode: u32, inheritance: u32,
) {
    if !access.is_null() {
        let trustee = Trustee { multiple: core::ptr::null(), operation: 0, form: FORM_NAME, kind: 0, name };
        unsafe { access.write_unaligned(Access { rights, mode, inheritance, trustee }) };
    }
}

/// The SID an owner or a group is named by: a SID, copied, or an
/// account's name. Windows takes those two forms here and no other.
unsafe fn named(trustee: *const Trustee) -> Result<Option<Vec<u8>>, u32> {
    if trustee.is_null() {
        return Ok(None);
    }
    let trustee = unsafe { trustee.read_unaligned() };
    match trustee.form {
        FORM_SID => unsafe { sid::at(trustee.name as *const u8) }.map(|s| Some(s.to_vec())).ok_or(ERROR_INVALID_SID),
        FORM_NAME if !trustee.name.is_null() => {
            account(unsafe { wide(trustee.name) }).map(Some).ok_or(ERROR_NONE_MAPPED)
        }
        _ => Err(ERROR_INVALID_PARAMETER),
    }
}

/// A list of an old descriptor with changes made to it, as
/// `SetEntriesInAclW` makes them: no list where there was none and
/// nothing is changed.
unsafe fn list_of(old: Option<&[u8]>, count: u32, changes: *const Access) -> Result<Option<Vec<u8>>, u32> {
    match (count, old) {
        (0, old) => Ok(old.map(<[u8]>::to_vec)),
        (_, _) if changes.is_null() => Err(ERROR_INVALID_PARAMETER),
        (n, old) => changed(old, unsafe { core::slice::from_raw_parts(changes, n as usize) }).map(Some),
    }
}

/// A new self-relative descriptor the caller frees with `LocalFree`: the
/// old one - self-relative too, or null for none - with another owner or
/// group where one is named, `grants` made to its DACL and `audits` to
/// its SACL. An error code, not a BOOL.
///
/// What Windows 11 builds, asked: the control bits are always "both lists
/// present", whatever the old ones were and whether there is a list, and
/// the parts follow the header as SACL, DACL, owner, group. One thing is
/// not copied from it. Windows loses the old owner when the old
/// descriptor has neither a group nor a SACL, which nothing documents;
/// the owner is kept here. tools/secref.py counts those apart.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn BuildSecurityDescriptorW(
    owner: *const Trustee, group: *const Trustee, grant_count: u32, grants: *const Access,
    audit_count: u32, audits: *const Access, old: *const c_void, size: *mut u32, out: *mut *mut c_void,
) -> u32 {
    use descriptor::{DACL_PRESENT, RELATIVE_HEADER, SACL_PRESENT, SELF_RELATIVE};
    if size.is_null() || out.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let built = (|| unsafe {
        let (mut parts, mut dacl, mut sacl) = ([None, None], None, None);
        if !old.is_null() {
            let v = descriptor::view(old)?;
            if v.control & SELF_RELATIVE == 0 || !v.valid() {
                return Err(ERROR_INVALID_SECURITY_DESCR);
            }
            let sid = |s: *mut c_void| sid::at(s as *const u8).map(<[u8]>::to_vec);
            parts = [sid(v.owner), sid(v.group)];
            let list = |l: *mut c_void, bit: u16| if v.control & bit == 0 { None } else { valid_at(l as *const u8) };
            (dacl, sacl) = (list(v.dacl, DACL_PRESENT), list(v.sacl, SACL_PRESENT));
        }
        let [was_owner, was_group] = parts;
        let sacl = list_of(sacl, audit_count, audits)?;
        let dacl = list_of(dacl, grant_count, grants)?;
        let owner = named(owner)?.or(was_owner);
        let group = named(group)?.or(was_group);

        let mut bytes = alloc::vec![0u8; RELATIVE_HEADER];
        bytes[0] = 1;
        bytes[2..4].copy_from_slice(&(SELF_RELATIVE | DACL_PRESENT | SACL_PRESENT).to_le_bytes());
        // The header's offsets are owner, group, SACL, DACL.
        for (field, part) in [(12, sacl), (16, dacl), (4, owner), (8, group)] {
            if let Some(part) = part {
                let at = bytes.len() as u32;
                bytes[field..field + 4].copy_from_slice(&at.to_le_bytes());
                bytes.extend_from_slice(&part);
            }
        }
        Ok(bytes)
    })();
    match built {
        Ok(bytes) => {
            let copy = local_copy(&bytes);
            if copy.is_null() {
                return ERROR_NOT_ENOUGH_MEMORY;
            }
            unsafe {
                size.write_unaligned(bytes.len() as u32);
                out.write_unaligned(copy as *mut c_void);
            }
            ERROR_SUCCESS
        }
        Err(code) => code,
    }
}

/// A trustee that is a SID: the caller's own, not a copy.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn BuildTrusteeWithSidW(trustee: *mut Trustee, sid: *const u8) {
    if !trustee.is_null() {
        let new = Trustee {
            multiple: core::ptr::null(), operation: 0, form: FORM_SID, kind: 0, name: sid as *const u16,
        };
        unsafe { trustee.write_unaligned(new) };
    }
}
