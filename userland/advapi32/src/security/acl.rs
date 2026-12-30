//! Access-control lists: a header of eight bytes - revision, a spare
//! byte, the whole size, how many entries, two spare bytes - and the
//! entries, one after another. Each starts with its type, its flags and
//! its own size; most go on with an access mask and a SID.

use super::*;
use alloc::vec::Vec;
use core::ffi::c_void;

pub const REVISION: u8 = 2;
/// ACL_REVISION_DS: the list has entries about a kind of object.
pub const REVISION_OBJECTS: u8 = 4;
pub const HEADER: usize = 8;
/// A list's size is sixteen bits.
pub const MOST: usize = 0xFFFC;

pub const ALLOWED: u8 = 0;
pub const DENIED: u8 = 1;
pub const AUDIT: u8 = 2;
const ALLOWED_COMPOUND: u8 = 4;
pub const ALLOWED_OBJECT: u8 = 5;
pub const DENIED_OBJECT: u8 = 6;
pub const AUDIT_OBJECT: u8 = 7;
pub const ALLOWED_CALLBACK: u8 = 9;
pub const DENIED_CALLBACK: u8 = 0xA;
pub const ALLOWED_CALLBACK_OBJECT: u8 = 0xB;
pub const AUDIT_CALLBACK: u8 = 0xD;
pub const LABEL: u8 = 0x11;
pub const ATTRIBUTE: u8 = 0x12;
pub const POLICY: u8 = 0x13;
pub const TRUST: u8 = 0x14;
pub const FILTER: u8 = 0x15;

pub const INHERITED: u8 = 0x10;
/// Which children inherit, and how: OBJECT_INHERIT, CONTAINER_INHERIT,
/// NO_PROPAGATE and INHERIT_ONLY.
pub const INHERITANCE: u8 = 0xF;
pub const AUDITS: u8 = 0xC0;

/// Which of an object entry's GUIDs are there.
pub const TYPE_PRESENT: u32 = 1;
pub const INHERITED_TYPE_PRESENT: u32 = 2;

/// Where an object entry's SID is, past its flags and GUIDs.
pub fn object_sid(ace: &[u8]) -> usize {
    let flags = u32_at(ace, 8);
    12 + 16 * (flags & TYPE_PRESENT != 0) as usize + 16 * (flags & INHERITED_TYPE_PRESENT != 0) as usize
}

pub fn is_object(kind: u8) -> bool {
    matches!(kind, 5..=8 | 0xB | 0xC | 0xF | 0x10)
}

/// Whether an entry is laid out as its type says. A type nobody knows is
/// taken at its word, as Windows takes it.
fn ace_valid(ace: &[u8], revision: u8) -> bool {
    let kind = ace[0];
    if kind > 0x17 {
        return true;
    }
    if ace.len() % 4 != 0 || ace.len() < 16 {
        return false;
    }
    // Here all of the revision counts, not the half `IsValidSid` looks at.
    let whose = |sid: &[u8]| sid::valid(sid) && sid[0] == 1;
    match kind {
        ALLOWED_COMPOUND => {
            // One SID to act through, one to act as.
            revision >= 3 && u16_at(ace, 8) == 1 && whose(&ace[12..])
                && whose(&ace[12 + sid::length(ace[13])..])
        }
        _ if is_object(kind) => {
            revision >= REVISION_OBJECTS && ace.get(object_sid(ace)..).is_some_and(whose)
        }
        ATTRIBUTE => whose(&ace[8..]) && attribute_valid(&ace[8 + sid::length(ace[9])..]),
        FILTER => whose(&ace[8..]) && ace[8 + sid::length(ace[9])..].starts_with(condition::SIGNATURE),
        POLICY => whose(&ace[8..]) && ace[9] != 0,
        0x16 => false,
        _ => whose(&ace[8..]),
    }
}

/// CLAIM_SECURITY_ATTRIBUTE_RELATIVE_V1, which a resource attribute's
/// entry ends with: a name, a type, flags, and values found by offset.
fn attribute_valid(claim: &[u8]) -> bool {
    if claim.len() < 20 {
        return false;
    }
    let string = |at: usize| {
        claim.get(at..).is_some_and(|s| s.chunks_exact(2).any(|c| c == [0, 0]))
    };
    let counted = |at: usize| {
        claim.get(at..).and_then(|v| v.split_first_chunk::<4>())
            .filter(|(n, v)| v.len() >= u32::from_le_bytes(**n) as usize)
            .map(|(n, v)| &v[..u32::from_le_bytes(*n) as usize])
    };
    let (kind, count) = (u16_at(claim, 4), u32_at(claim, 12) as usize);
    // The low half of the flags is Windows' own, and six bits of it have
    // a meaning; the high half is anybody's.
    if !string(u32_at(claim, 0) as usize) || u16_at(claim, 6) != 0 || u32_at(claim, 8) & 0xFFC0 != 0
        || count == 0 || count > (claim.len() - 16) / 4
    {
        return false;
    }
    (0..count).all(|i| {
        let at = u32_at(claim, 16 + 4 * i) as usize;
        match kind {
            1 | 2 | 6 => at.checked_add(8).is_some_and(|end| end <= claim.len()),
            3 => string(at),
            5 => counted(at).is_some_and(sid::valid),
            0x10 => counted(at).is_some(),
            _ => false,
        }
    })
}

/// The entries of a list, as far as they can be told apart. `None` once
/// for one that runs past the end, and nothing after it.
pub struct Aces<'a> {
    left: &'a [u8],
    count: u16,
}

impl<'a> Iterator for Aces<'a> {
    type Item = Option<&'a [u8]>;
    fn next(&mut self) -> Option<Self::Item> {
        self.count = self.count.checked_sub(1)?;
        let size = if self.left.len() < 4 { 0 } else { u16_at(self.left, 2) as usize };
        if size < 4 || size > self.left.len() {
            self.count = 0;
            return Some(None);
        }
        let (ace, left) = self.left.split_at(size);
        self.left = left;
        Some(Some(ace))
    }
}

pub fn aces(acl: &[u8]) -> Aces<'_> {
    Aces { left: &acl[HEADER..], count: u16_at(acl, 4) }
}

/// The bytes of the list at an address: as many as its header claims,
/// and none if the header cannot be one.
pub unsafe fn at<'a>(acl: *const u8) -> Option<&'a [u8]> {
    if acl.is_null() {
        return None;
    }
    unsafe {
        let revision = acl.read();
        let size = (acl.add(2) as *const u16).read_unaligned() as usize;
        ((REVISION..=REVISION_OBJECTS).contains(&revision) && size >= HEADER)
            .then(|| core::slice::from_raw_parts(acl, size))
    }
}

pub fn valid(acl: &[u8]) -> bool {
    aces(acl).all(|ace| ace.is_some_and(|a| ace_valid(a, acl[0])))
}

/// The list at an address, if all of it is well formed.
pub unsafe fn valid_at<'a>(acl: *const u8) -> Option<&'a [u8]> {
    unsafe { at(acl) }.filter(|a| valid(a))
}

/// A list of its own, from whole entries.
pub fn list(revision: u8, aces: &[u8], count: usize, spare: usize) -> Result<Vec<u8>, u32> {
    let size = HEADER + aces.len() + spare;
    if size > MOST || count > u16::MAX as usize {
        return Err(ERROR_ALLOTTED_SPACE_EXCEEDED);
    }
    let mut acl = Vec::with_capacity(size);
    acl.extend_from_slice(&[revision, 0]);
    acl.extend_from_slice(&(size as u16).to_le_bytes());
    acl.extend_from_slice(&(count as u16).to_le_bytes());
    acl.extend_from_slice(&[0, 0]);
    acl.extend_from_slice(aces);
    acl.resize(size, 0);
    Ok(acl)
}

/// An entry: type, flags, size, mask, and the rest, padded to four bytes.
pub fn ace(kind: u8, flags: u8, mask: u32, rest: &[&[u8]]) -> Result<Vec<u8>, u32> {
    let size = (8 + rest.iter().map(|r| r.len()).sum::<usize>()).next_multiple_of(4);
    if size > MOST {
        return Err(ERROR_ALLOTTED_SPACE_EXCEEDED);
    }
    let mut out = Vec::with_capacity(size);
    out.extend_from_slice(&[kind, flags]);
    out.extend_from_slice(&(size as u16).to_le_bytes());
    out.extend_from_slice(&mask.to_le_bytes());
    for r in rest {
        out.extend_from_slice(r);
    }
    out.resize(size, 0);
    Ok(out)
}

/// Where the next entry would go, and how much of the list that uses.
fn end_of(acl: &[u8]) -> Result<usize, u32> {
    let mut used = HEADER;
    for ace in aces(acl) {
        used += ace.ok_or(ERROR_INVALID_ACL)?.len();
    }
    Ok(used)
}

/// Puts an entry at the end of the caller's list, which becomes the later
/// of its own revision and the one asked for. `full` is the error when
/// there is no room. Returns how much of the list is then used - or would
/// be, in the second half of the error.
unsafe fn append(acl: *mut u8, revision: u32, ace: &[u8], full: u32) -> Result<usize, (u32, usize)> {
    let list = unsafe { at(acl) }.ok_or((ERROR_INVALID_ACL, 0))?;
    let used = end_of(list).map_err(|e| (e, 0))?;
    let need = used + ace.len();
    if need > list.len() {
        return Err((full, need));
    }
    let (count, revision) = (u16_at(list, 4), list[0].max(revision as u8));
    let count = count.checked_add(1).ok_or((ERROR_INVALID_ACL, 0))?;
    unsafe {
        core::ptr::copy_nonoverlapping(ace.as_ptr(), acl.add(used), ace.len());
        acl.write(revision);
        (acl.add(4) as *mut u16).write_unaligned(count);
    }
    Ok(need)
}

/// Whether the list and the revision asked for are ones there are.
unsafe fn revisions(acl: *const u8, revision: u32) -> Result<(), u32> {
    if acl.is_null() {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let known = revision <= REVISION_OBJECTS as u32 && unsafe { acl.read() } <= REVISION_OBJECTS;
    known.then_some(()).ok_or(ERROR_REVISION_MISMATCH)
}

// ---- the calls ---------------------------------------------------------------

/// An empty list in `size` bytes, rounded down to whole words.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn InitializeAcl(acl: *mut u8, size: u32, revision: u32) -> i32 {
    if acl.is_null() {
        return no(ERROR_INVALID_PARAMETER);
    }
    if size < HEADER as u32 {
        return no(ERROR_INSUFFICIENT_BUFFER);
    }
    if !(REVISION as u32..=REVISION_OBJECTS as u32).contains(&revision) || size as usize > MOST {
        return no(ERROR_INVALID_PARAMETER);
    }
    let size = (size & !3) as u16;
    unsafe {
        acl.write(revision as u8);
        acl.add(1).write(0);
        (acl.add(2) as *mut u16).write_unaligned(size);
        (acl.add(4) as *mut u32).write_unaligned(0);
    }
    1
}

/// A list's revision (class 1), or how many entries it has, the bytes
/// they and its header take and the bytes left over (class 2).
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetAclInformation(acl: *const u8, info: *mut u32, room: u32, class: u32) -> i32 {
    const REVISION_INFORMATION: u32 = 1;
    const SIZE_INFORMATION: u32 = 2;
    let Some(list) = (unsafe { valid_at(acl) }) else { return no(ERROR_INVALID_PARAMETER) };
    let words: &[u32] = match class {
        REVISION_INFORMATION => &[list[0] as u32],
        SIZE_INFORMATION => {
            let entries = aces(list).flatten();
            let (count, used) = entries.fold((0u32, HEADER as u32), |(n, bytes), ace| (n + 1, bytes + ace.len() as u32));
            &[count, used, list.len() as u32 - used]
        }
        _ => return no(ERROR_INVALID_PARAMETER),
    };
    if info.is_null() || (room as usize) < words.len() * 4 {
        return no(ERROR_INSUFFICIENT_BUFFER);
    }
    for (i, w) in words.iter().enumerate() {
        unsafe { info.add(i).write_unaligned(*w) };
    }
    1
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn IsValidAcl(acl: *const u8) -> i32 {
    if unsafe { valid_at(acl) }.is_some() { 1 } else { no(ERROR_INVALID_ACL) }
}

/// Where entry `index` is.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetAce(acl: *const u8, index: u32, out: *mut *mut c_void) -> i32 {
    if out.is_null() {
        return no(ERROR_INVALID_PARAMETER);
    }
    let found = unsafe { at(acl) }.and_then(|list| aces(list).nth(index as usize)).flatten();
    match found {
        Some(ace) => {
            unsafe { out.write_unaligned(ace.as_ptr() as *mut c_void) };
            1
        }
        None => no(ERROR_INVALID_PARAMETER),
    }
}

/// The integrity a program needs to write (1), read (2) or run (4) the
/// object, in its SACL. Nothing here has an integrity level or looks for
/// one.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn AddMandatoryAce(
    acl: *mut u8, revision: u32, flags: u32, policy: u32, label: *const u8,
) -> i32 {
    answer((|| {
        let label = unsafe { sid::at(label) }.ok_or(ERROR_INVALID_SID)?;
        if sid::authority(label) != 16 {
            return Err(ERROR_INVALID_PARAMETER);
        }
        unsafe { revisions(acl, revision)? };
        if flags & !0x1F != 0 || policy & !7 != 0 {
            return Err(ERROR_INVALID_PARAMETER);
        }
        let ace = ace(LABEL, flags as u8, policy, &[label])?;
        unsafe { append(acl, revision, &ace, ERROR_ALLOTTED_SPACE_EXCEEDED) }.map(|_| ()).map_err(|e| e.0)
    })())
}

/// An entry that counts only when a condition holds, written as SDDL
/// writes it: `(WIN://SYSAPPID Contains "x")`. `length` gets how much of
/// the list is used, or how much there would have to be.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn AddConditionalAce(
    acl: *mut u8, revision: u32, flags: u32, kind: u8, mask: u32, sid: *const u8, text: *const u16,
    length: *mut u32,
) -> i32 {
    if length.is_null() {
        return no(ERROR_INVALID_PARAMETER);
    }
    unsafe { length.write_unaligned(0) };
    let result = (|| {
        let sid = unsafe { sid::at(sid) }.ok_or((ERROR_INVALID_SID, 0))?;
        let audits = if kind == AUDIT_CALLBACK { AUDITS } else { 0 };
        if !matches!(kind, ALLOWED_CALLBACK | DENIED_CALLBACK | AUDIT_CALLBACK) {
            return Err((ERROR_INVALID_PARAMETER, 0));
        }
        unsafe { revisions(acl, revision) }.map_err(|e| (e, 0))?;
        if flags & !(0x1F | audits as u32) != 0 || text.is_null() {
            return Err((ERROR_INVALID_PARAMETER, 0));
        }
        let text = unsafe { wide(text) };
        let (code, used) = condition::parse(text).map_err(|e| (e, 0))?;
        if used != text.len() {
            return Err((ERROR_INVALID_ACL, 0));
        }
        let ace = ace(kind, flags as u8, mask, &[sid, &code]).map_err(|e| (e, 0))?;
        unsafe { append(acl, revision, &ace, ERROR_INSUFFICIENT_BUFFER) }
    })();
    match result {
        Ok(used) => {
            unsafe { length.write_unaligned(used as u32) };
            1
        }
        Err((code, need)) => {
            unsafe { length.write_unaligned(need as u32) };
            no(code)
        }
    }
}

/// GENERIC_READ, WRITE, EXECUTE and ALL as the rights they stand for on
/// one kind of object.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn MapGenericMask(mask: *mut u32, mapping: *const [u32; 4]) {
    if mask.is_null() || mapping.is_null() {
        return;
    }
    unsafe {
        let (asked, map) = (mask.read_unaligned(), mapping.read_unaligned());
        let mut is = asked & 0x0FFF_FFFF;
        for (i, rights) in map.iter().enumerate() {
            if asked & (0x8000_0000 >> i) != 0 {
                is |= rights;
            }
        }
        mask.write_unaligned(is);
    }
}
