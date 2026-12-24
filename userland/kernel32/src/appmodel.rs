//! The application model: package identity and app policy, for a system
//! where no program is packaged.
//!
//! A Store (MSIX) app runs with a package identity - a full name like
//! `Name_1.0.0.0_x64__8wekyb3d8bbwe`, an install folder, an application
//! user model ID - and Windows lets a program ask for its own. Runtimes
//! ask at start to decide where their files go and how to exit: the C
//! runtime's `exit` looks up `AppPolicyGetProcessTerminationMethod` in
//! `api-ms-win-appmodel-runtime-l1-1-2.dll` to choose between
//! `ExitProcess` and `TerminateProcess`, which is the lookup Monsters &
//! Memories made on its way out. Windows' kernel32 exports these (from
//! kernelbase, where the token forms live only), so they are the shim's
//! and the API set names resolve to it.
//!
//! Every answer is the true one for an unpackaged desktop program:
//! APPMODEL_ERROR_NO_PACKAGE for the package questions,
//! APPMODEL_ERROR_NO_APPLICATION for the application ones, ERROR_NOT_FOUND
//! for a package looked up by name (none is installed), and the desktop
//! values for every app policy. The arguments are checked first, in the
//! order and with the codes Windows 11 (build 26300) gives when an
//! unpackaged process asks: a missing length is ERROR_INVALID_PARAMETER,
//! and so is a length with no buffer behind it; the length is left as
//! it was when there is no package. The string functions that only take
//! an identity apart or put one together (`PackageFamilyNameFromFullName`,
//! `ParseApplicationUserModelId` and the like) need no package to exist,
//! so they do the work, with Microsoft's documented rules for each part
//! of a name.
//!
//! Not here: the functions that need a package's publisher hashed
//! (`PackageFamilyNameFromId`, `PackageFullNameFromId`,
//! `PackageIdFromFullName`) and the ones that read an opened package's
//! information (`GetPackageInfo`, `GetPackageId`, `GetPackagePath`,
//! `GetPackageApplicationIds`) - nothing can open a package here to
//! give them anything to read.

use super::*;

const ERROR_INSUFFICIENT_BUFFER: u32 = 122;
const ERROR_NO_TOKEN: u32 = 1008;
const ERROR_NOT_FOUND: u32 = 1168;
const APPMODEL_ERROR_NO_PACKAGE: u32 = 15700;
const APPMODEL_ERROR_NO_APPLICATION: u32 = 15703;

/// Pseudo-handles: the current process's token, the current thread's
/// (which exists only while it impersonates, which nothing does here),
/// and whichever of the two is in effect.
const CURRENT_PROCESS_TOKEN: isize = -4;
const CURRENT_THREAD_TOKEN: isize = -5;
const CURRENT_THREAD_EFFECTIVE_TOKEN: isize = -6;

/// The checks every "give me my X" function makes before it says there
/// is no X: somewhere to put the length, and a buffer if the length
/// says there is one.
unsafe fn lengths_ok(length: *const u32, buffer: *const c_void) -> bool {
    unsafe { !length.is_null() && (length.read_unaligned() == 0 || !buffer.is_null()) }
}

unsafe fn no_package(length: *const u32, buffer: *const c_void) -> u32 {
    unsafe { if lengths_ok(length, buffer) { APPMODEL_ERROR_NO_PACKAGE } else { ERROR_INVALID_PARAMETER } }
}

unsafe fn no_application(length: *const u32, buffer: *const c_void) -> u32 {
    unsafe { if lengths_ok(length, buffer) { APPMODEL_ERROR_NO_APPLICATION } else { ERROR_INVALID_PARAMETER } }
}

// ---- the current process ------------------------------------------------

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetCurrentPackageFullName(length: *mut u32, name: *mut u16) -> u32 {
    unsafe { no_package(length, name.cast()) }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetCurrentPackageFamilyName(length: *mut u32, name: *mut u16) -> u32 {
    unsafe { no_package(length, name.cast()) }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetCurrentPackagePath(length: *mut u32, path: *mut u16) -> u32 {
    unsafe { no_package(length, path.cast()) }
}

/// The length here counts bytes of a PACKAGE_ID rather than characters;
/// the checks are the same.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetCurrentPackageId(length: *mut u32, buffer: *mut u8) -> u32 {
    unsafe { no_package(length, buffer.cast()) }
}

/// The count is needed only when there is a buffer to count into.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetCurrentPackageInfo(
    _flags: u32, length: *mut u32, buffer: *mut u8, count: *mut u32,
) -> u32 {
    unsafe {
        if !lengths_ok(length, buffer.cast()) || (!buffer.is_null() && count.is_null()) {
            return ERROR_INVALID_PARAMETER;
        }
        APPMODEL_ERROR_NO_PACKAGE
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetCurrentApplicationUserModelId(length: *mut u32, id: *mut u16) -> u32 {
    unsafe { no_application(length, id.cast()) }
}

// ---- a process by handle --------------------------------------------------
//
// Every process here is unpackaged, so any process handle gets the same
// answer; only a missing one is refused.

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetPackageFullName(process: Handle, length: *mut u32, name: *mut u16) -> u32 {
    if process.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    unsafe { no_package(length, name.cast()) }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetPackageFamilyName(process: Handle, length: *mut u32, name: *mut u16) -> u32 {
    if process.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    unsafe { no_package(length, name.cast()) }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetApplicationUserModelId(process: Handle, length: *mut u32, id: *mut u16) -> u32 {
    if process.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    unsafe { no_application(length, id.cast()) }
}

// ---- a token ------------------------------------------------------------
//
// There are no access tokens here beyond the pseudo-handles every
// process has. The thread's own token exists only while it impersonates,
// so asking for it is ERROR_NO_TOKEN, as on Windows when nothing does.

/// Why a token cannot be asked about, or None when it can.
fn token_refused(token: Handle) -> Option<u32> {
    match token as isize {
        CURRENT_PROCESS_TOKEN | CURRENT_THREAD_EFFECTIVE_TOKEN => None,
        CURRENT_THREAD_TOKEN => Some(ERROR_NO_TOKEN),
        0 => Some(ERROR_INVALID_PARAMETER),
        _ => Some(ERROR_INVALID_HANDLE),
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetPackageFullNameFromToken(token: Handle, length: *mut u32, name: *mut u16) -> u32 {
    if let Some(why) = token_refused(token) {
        return why;
    }
    unsafe { no_package(length, name.cast()) }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetPackageFamilyNameFromToken(token: Handle, length: *mut u32, name: *mut u16) -> u32 {
    if let Some(why) = token_refused(token) {
        return why;
    }
    unsafe { no_package(length, name.cast()) }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetApplicationUserModelIdFromToken(token: Handle, length: *mut u32, id: *mut u16) -> u32 {
    if let Some(why) = token_refused(token) {
        return why;
    }
    unsafe { no_application(length, id.cast()) }
}

// ---- app policy ---------------------------------------------------------
//
// What a desktop program is allowed and expected to do, as the
// AppPolicy* enumerations put it. The answers are the ones Windows 11
// gives an ordinary desktop process. These return an HRESULT-style
// LONG: success is zero, a bad token is the NT status in HRESULT form
// (STATUS_NO_TOKEN for the thread's own, STATUS_INVALID_HANDLE for a
// handle that is no token), and a missing token or result is the plain
// ERROR_INVALID_PARAMETER - Windows is not consistent here, and this
// matches what it returns rather than what would be tidy.

const HRESULT_NO_TOKEN: u32 = 0xD000_007C;
const HRESULT_INVALID_HANDLE: u32 = 0xD000_0008;

unsafe fn policy(token: Handle, into: *mut i32, value: i32) -> u32 {
    unsafe {
        if into.is_null() {
            return ERROR_INVALID_PARAMETER;
        }
        let refused = match token as isize {
            CURRENT_PROCESS_TOKEN | CURRENT_THREAD_EFFECTIVE_TOKEN => 0,
            CURRENT_THREAD_TOKEN => HRESULT_NO_TOKEN,
            0 => ERROR_INVALID_PARAMETER,
            _ => HRESULT_INVALID_HANDLE,
        };
        // A refusal leaves the answer zero rather than whatever the
        // caller's variable held.
        into.write_unaligned(if refused == 0 { value } else { 0 });
        refused
    }
}

/// AppPolicyLifecycleManagement_Unmanaged: nobody suspends this
/// program behind its back.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn AppPolicyGetLifecycleManagement(token: Handle, into: *mut i32) -> u32 {
    unsafe { policy(token, into, 0) }
}

/// AppPolicyWindowingModel_ClassicDesktop: windows of its own.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn AppPolicyGetWindowingModel(token: Handle, into: *mut i32) -> u32 {
    unsafe { policy(token, into, 2) }
}

/// AppPolicyMediaFoundationCodecLoading_All.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn AppPolicyGetMediaFoundationCodecLoading(token: Handle, into: *mut i32) -> u32 {
    unsafe { policy(token, into, 0) }
}

/// AppPolicyClrCompat_ClassicDesktop.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn AppPolicyGetClrCompat(token: Handle, into: *mut i32) -> u32 {
    unsafe { policy(token, into, 1) }
}

/// AppPolicyThreadInitializationType_None: a new thread is not put in
/// a Windows Runtime apartment for it.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn AppPolicyGetThreadInitializationType(token: Handle, into: *mut i32) -> u32 {
    unsafe { policy(token, into, 0) }
}

/// AppPolicyShowDeveloperDiagnostic_ShowUI: an assertion may show its
/// box.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn AppPolicyGetShowDeveloperDiagnostic(token: Handle, into: *mut i32) -> u32 {
    unsafe { policy(token, into, 1) }
}

/// AppPolicyProcessTerminationMethod_ExitProcess: `exit` ends the
/// program with `ExitProcess`, running every library's detach, rather
/// than `TerminateProcess`.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn AppPolicyGetProcessTerminationMethod(token: Handle, into: *mut i32) -> u32 {
    unsafe { policy(token, into, 0) }
}

/// AppPolicyCreateFileAccess_Full.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn AppPolicyGetCreateFileAccess(token: Handle, into: *mut i32) -> u32 {
    unsafe { policy(token, into, 0) }
}

// ---- names, taken apart and put together --------------------------------
//
// A package full name is Name_Version_Architecture_ResourceId_PublisherId
// and a family name Name_PublisherId; an application user model ID is a
// family name, "!", and the application's ID within the package. The
// rules for each part are Microsoft's: a name of 3 to 50 letters,
// digits, dots and hyphens; a version of four numbers each at most
// 65535; one of the known architectures; a resource ID of at most 30 of
// the name's characters; a publisher ID of 13 characters in Crockford's
// base 32 (digits and letters but i, l, o and u); an application ID of
// 1 to 64 letters, digits and dots. Case does not matter. Windows takes
// an empty number in a version as zero ("1..0.0" passes), and so does
// this.

fn name_char(c: u16) -> bool {
    c < 0x80 && ((c as u8).is_ascii_alphanumeric() || c == b'.' as u16 || c == b'-' as u16)
}

fn good_name(s: &[u16]) -> bool {
    (3..=50).contains(&s.len()) && s.iter().all(|&c| name_char(c))
}

fn good_version(s: &[u16]) -> bool {
    let mut parts = 0;
    for part in s.split(|&c| c == b'.' as u16) {
        parts += 1;
        if part.len() > 5 || !part.iter().all(|&c| (b'0' as u16..=b'9' as u16).contains(&c)) {
            return false;
        }
        let v = part.iter().fold(0u32, |v, &c| v * 10 + (c - b'0' as u16) as u32);
        if v > 65535 {
            return false;
        }
    }
    parts == 4
}

fn good_architecture(s: &[u16]) -> bool {
    let mut lower = [0u8; 8];
    if s.len() > lower.len() || s.iter().any(|&c| c > 0x7F) {
        return false;
    }
    for (i, &c) in s.iter().enumerate() {
        lower[i] = (c as u8).to_ascii_lowercase();
    }
    matches!(&lower[..s.len()], b"x86" | b"x64" | b"arm" | b"arm64" | b"neutral" | b"x86a64")
}

fn good_resource(s: &[u16]) -> bool {
    s.len() <= 30 && s.iter().all(|&c| name_char(c))
}

fn good_publisher(s: &[u16]) -> bool {
    s.len() == 13
        && s.iter().all(|&c| {
            c < 0x80 && {
                let b = (c as u8).to_ascii_lowercase();
                b.is_ascii_digit() || (b.is_ascii_lowercase() && !matches!(b, b'i' | b'l' | b'o' | b'u'))
            }
        })
}

fn good_application(s: &[u16]) -> bool {
    (1..=64).contains(&s.len())
        && s.iter().all(|&c| c < 0x80 && ((c as u8).is_ascii_alphanumeric() || c == b'.' as u16))
}

/// A wide string as a slice, bounded well past any identity's length.
unsafe fn slice<'a>(s: *const u16) -> &'a [u16] {
    unsafe {
        let mut n = 0;
        while n < 1024 && s.add(n).read_unaligned() != 0 {
            n += 1;
        }
        core::slice::from_raw_parts(s, n)
    }
}

/// A full name's five parts, or None when it is not one.
fn full_name_parts(s: &[u16]) -> Option<[&[u16]; 5]> {
    let mut parts: [&[u16]; 5] = [&[]; 5];
    let mut n = 0;
    for part in s.split(|&c| c == b'_' as u16) {
        if n == 5 {
            return None;
        }
        parts[n] = part;
        n += 1;
    }
    (n == 5
        && good_name(parts[0])
        && good_version(parts[1])
        && good_architecture(parts[2])
        && good_resource(parts[3])
        && good_publisher(parts[4]))
    .then_some(parts)
}

/// A family name's two parts.
fn family_parts(s: &[u16]) -> Option<(&[u16], &[u16])> {
    let mut split = s.splitn(3, |&c| c == b'_' as u16);
    let (name, publisher) = (split.next()?, split.next()?);
    (split.next().is_none() && good_name(name) && good_publisher(publisher)).then_some((name, publisher))
}

/// An application user model ID's two parts: the family name and the
/// application's ID.
fn aumid_parts(s: &[u16]) -> Option<(&[u16], &[u16])> {
    let bang = s.iter().position(|&c| c == b'!' as u16)?;
    let (family, app) = (&s[..bang], &s[bang + 1..]);
    (family_parts(family).is_some() && good_application(app)).then_some((family, app))
}

/// Writes pieces, joined, into a caller's buffer measured in characters
/// with the NUL: the length is always set to what is needed, and the
/// text written only when it fits.
unsafe fn give(pieces: &[&[u16]], length: *mut u32, into: *mut u16) -> u32 {
    unsafe {
        let needed = pieces.iter().map(|p| p.len()).sum::<usize>() as u32 + 1;
        let room = length.read_unaligned();
        length.write_unaligned(needed);
        if room < needed || into.is_null() {
            return ERROR_INSUFFICIENT_BUFFER;
        }
        let mut at = 0;
        for p in pieces {
            for &c in p.iter() {
                into.add(at).write_unaligned(c);
                at += 1;
            }
        }
        into.add(at).write_unaligned(0);
        0
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn VerifyPackageFullName(name: *const u16) -> u32 {
    unsafe {
        if name.is_null() || full_name_parts(slice(name)).is_none() {
            return ERROR_INVALID_PARAMETER;
        }
        0
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn VerifyPackageFamilyName(name: *const u16) -> u32 {
    unsafe {
        if name.is_null() || family_parts(slice(name)).is_none() {
            return ERROR_INVALID_PARAMETER;
        }
        0
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn VerifyApplicationUserModelId(id: *const u16) -> u32 {
    unsafe {
        if id.is_null() || aumid_parts(slice(id)).is_none() {
            return ERROR_INVALID_PARAMETER;
        }
        0
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn VerifyPackageRelativeApplicationId(id: *const u16) -> u32 {
    unsafe {
        if id.is_null() || !good_application(slice(id)) {
            return ERROR_INVALID_PARAMETER;
        }
        0
    }
}

/// The family a full name belongs to: its name and publisher, joined.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn PackageFamilyNameFromFullName(
    full: *const u16, length: *mut u32, family: *mut u16,
) -> u32 {
    unsafe {
        if full.is_null() || !lengths_ok(length, family.cast()) {
            return ERROR_INVALID_PARAMETER;
        }
        let Some(parts) = full_name_parts(slice(full)) else {
            return ERROR_INVALID_PARAMETER;
        };
        give(&[parts[0], &[b'_' as u16], parts[4]], length, family)
    }
}

/// Both halves of a family name. Both lengths are set to what they
/// need whether or not both fit.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn PackageNameAndPublisherIdFromFamilyName(
    family: *const u16, name_length: *mut u32, name: *mut u16,
    publisher_length: *mut u32, publisher: *mut u16,
) -> u32 {
    unsafe {
        if family.is_null()
            || !lengths_ok(name_length, name.cast())
            || !lengths_ok(publisher_length, publisher.cast())
        {
            return ERROR_INVALID_PARAMETER;
        }
        let Some((n, p)) = family_parts(slice(family)) else {
            return ERROR_INVALID_PARAMETER;
        };
        let first = give(&[n], name_length, name);
        let second = give(&[p], publisher_length, publisher);
        if first != 0 { first } else { second }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn FormatApplicationUserModelId(
    family: *const u16, app: *const u16, length: *mut u32, id: *mut u16,
) -> u32 {
    unsafe {
        if family.is_null() || app.is_null() || !lengths_ok(length, id.cast()) {
            return ERROR_INVALID_PARAMETER;
        }
        let (f, a) = (slice(family), slice(app));
        if family_parts(f).is_none() || !good_application(a) {
            return ERROR_INVALID_PARAMETER;
        }
        give(&[f, &[b'!' as u16], a], length, id)
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn ParseApplicationUserModelId(
    id: *const u16, family_length: *mut u32, family: *mut u16,
    app_length: *mut u32, app: *mut u16,
) -> u32 {
    unsafe {
        if id.is_null() || !lengths_ok(family_length, family.cast()) || !lengths_ok(app_length, app.cast()) {
            return ERROR_INVALID_PARAMETER;
        }
        let Some((f, a)) = aumid_parts(slice(id)) else {
            return ERROR_INVALID_PARAMETER;
        };
        let first = give(&[f], family_length, family);
        let second = give(&[a], app_length, app);
        if first != 0 { first } else { second }
    }
}

// ---- packages by name ---------------------------------------------------
//
// None is installed, so a well-formed name finds nothing and a
// malformed one is refused.

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetPackagePathByFullName(full: *const u16, length: *mut u32, path: *mut u16) -> u32 {
    unsafe {
        if full.is_null() || length.is_null() || full_name_parts(slice(full)).is_none() {
            return ERROR_INVALID_PARAMETER;
        }
        let _ = path;
        ERROR_NOT_FOUND
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetStagedPackagePathByFullName(full: *const u16, length: *mut u32, path: *mut u16) -> u32 {
    unsafe { GetPackagePathByFullName(full, length, path) }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn OpenPackageInfoByFullName(
    full: *const u16, reserved: u32, reference: *mut *mut c_void,
) -> u32 {
    unsafe {
        if full.is_null() || reserved != 0 || reference.is_null() || full_name_parts(slice(full)).is_none() {
            return ERROR_INVALID_PARAMETER;
        }
        ERROR_NOT_FOUND
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn OpenPackageInfoByFullNameForUser(
    _user: *const c_void, full: *const u16, reserved: u32, reference: *mut *mut c_void,
) -> u32 {
    unsafe { OpenPackageInfoByFullName(full, reserved, reference) }
}

/// Nothing can be opened, so there is nothing to close.
#[unsafe(no_mangle)]
pub extern "win64" fn ClosePackageInfo(_reference: *mut c_void) -> u32 {
    ERROR_INVALID_PARAMETER
}

/// The packages installed in a family: none. The counts come back zero
/// once the arguments pass the same checks as everywhere else.
unsafe fn none_in_family(
    family: *const u16, count: *mut u32, names: *mut *mut u16,
    buffer_length: *mut u32, buffer: *mut u16,
) -> u32 {
    unsafe {
        if family.is_null()
            || !lengths_ok(count, names.cast())
            || !lengths_ok(buffer_length, buffer.cast())
            || family_parts(slice(family)).is_none()
        {
            return ERROR_INVALID_PARAMETER;
        }
        count.write_unaligned(0);
        buffer_length.write_unaligned(0);
        0
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetPackagesByPackageFamily(
    family: *const u16, count: *mut u32, names: *mut *mut u16,
    buffer_length: *mut u32, buffer: *mut u16,
) -> u32 {
    unsafe { none_in_family(family, count, names, buffer_length, buffer) }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn FindPackagesByPackageFamily(
    family: *const u16, _filter: u32, count: *mut u32, names: *mut *mut u16,
    buffer_length: *mut u32, buffer: *mut u16, _properties: *mut u32,
) -> u32 {
    unsafe { none_in_family(family, count, names, buffer_length, buffer) }
}
