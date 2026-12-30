//! advapi32's security formats - SIDs, access-control lists, descriptors
//! and the text they are written as - and what it says about protection.
//!
//! The formats are data, so the answers here are Windows' own: lengths
//! and hashes of what Windows 11 makes of each string, and its error for
//! each that is wrong (`tools/secref.py` compares many thousands more).
//!
//! Protection is not: Windows has it and Muninn has none. Those checks
//! hold on either - a call may do the thing or refuse it, and may never
//! say it was done when it was not.

use core::ffi::c_void;

use crate::{Handle, check, check_val, last_error, say, say_dec, section, set_last_error, w};

type Pointer = *mut c_void;

#[repr(C)]
#[derive(Clone, Copy)]
struct Trustee {
    multiple: *const c_void,
    operation: u32,
    form: u32,
    kind: u32,
    name: *const c_void,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct Access {
    rights: u32,
    mode: u32,
    inheritance: u32,
    trustee: Trustee,
}

#[link(name = "advapi32", kind = "raw-dylib")]
unsafe extern "system" {
    fn ConvertStringSecurityDescriptorToSecurityDescriptorW(text: *const u16, revision: u32, out: *mut *mut u8,
                                                            size: *mut u32) -> i32;
    fn ConvertStringSidToSidW(text: *const u16, out: *mut *mut u8) -> i32;
    fn ConvertSidToStringSidW(sid: *const u8, out: *mut *mut u16) -> i32;
    fn IsValidSid(sid: *const u8) -> i32;
    fn EqualSid(a: *const u8, b: *const u8) -> i32;
    fn GetLengthSid(sid: *const u8) -> u32;
    fn AllocateAndInitializeSid(authority: *const u8, count: u8, a: u32, b: u32, c: u32, d: u32, e: u32, f: u32, g: u32,
                                h: u32, out: *mut *mut u8) -> i32;
    fn FreeSid(sid: *mut u8) -> Pointer;
    fn InitializeAcl(acl: *mut u8, size: u32, revision: u32) -> i32;
    fn IsValidAcl(acl: *const u8) -> i32;
    fn GetAce(acl: *const u8, index: u32, out: *mut *mut u8) -> i32;
    fn AddMandatoryAce(acl: *mut u8, revision: u32, flags: u32, policy: u32, label: *const u8) -> i32;
    fn AddConditionalAce(acl: *mut u8, revision: u32, flags: u32, kind: u8, mask: u32, sid: *const u8,
                         condition: *const u16, length: *mut u32) -> i32;
    fn MapGenericMask(mask: *mut u32, mapping: *const [u32; 4]);
    fn IsValidSecurityDescriptor(sd: *const u8) -> i32;
    fn GetSecurityDescriptorControl(sd: *const u8, control: *mut u16, revision: *mut u32) -> i32;
    fn GetSecurityDescriptorDacl(sd: *const u8, present: *mut i32, acl: *mut *mut u8, defaulted: *mut i32) -> i32;
    fn GetSecurityDescriptorSacl(sd: *const u8, present: *mut i32, acl: *mut *mut u8, defaulted: *mut i32) -> i32;
    fn GetSecurityDescriptorOwner(sd: *const u8, sid: *mut *mut u8, defaulted: *mut i32) -> i32;
    fn GetSecurityDescriptorGroup(sd: *const u8, sid: *mut *mut u8, defaulted: *mut i32) -> i32;
    fn BuildTrusteeWithSidW(trustee: *mut Trustee, sid: *const u8);
    fn SetEntriesInAclW(count: u32, entries: *const Access, old: *const u8, out: *mut *mut u8) -> u32;
    fn LookupAccountNameW(system: *const u16, name: *const u16, sid: *mut u8, sid_size: *mut u32, domain: *mut u16,
                          domain_size: *mut u32, kind: *mut u32) -> i32;
    fn GetAclInformation(acl: *const u8, info: *mut u32, room: u32, class: u32) -> i32;
    fn ConvertSidToStringSidA(sid: *const u8, out: *mut *mut u8) -> i32;
    fn LsaNtStatusToWinError(status: u32) -> u32;
    fn BuildExplicitAccessWithNameW(entry: *mut Access, name: *const u16, rights: u32, mode: u32, inheritance: u32);
    fn BuildSecurityDescriptorW(owner: *const Trustee, group: *const Trustee, grants: u32, grant: *const Access,
                                audits: u32, audit: *const Access, old: *const u8, size: *mut u32,
                                out: *mut *mut u8) -> u32;
    fn GetNamedSecurityInfoW(name: *const u16, kind: u32, what: u32, owner: *mut *mut u8, group: *mut *mut u8,
                             dacl: *mut *mut u8, sacl: *mut *mut u8, sd: *mut *mut u8) -> u32;
    fn SetNamedSecurityInfoW(name: *const u16, kind: u32, what: u32, owner: *const u8, group: *const u8,
                             dacl: *const u8, sacl: *const u8) -> u32;
    fn SetSecurityInfo(handle: Handle, kind: u32, what: u32, owner: *const u8, group: *const u8, dacl: *const u8,
                       sacl: *const u8) -> u32;
    fn OpenProcessToken(process: Handle, access: u32, token: *mut Handle) -> i32;
    fn GetTokenInformation(token: Handle, class: u32, info: Pointer, room: u32, needed: *mut u32) -> i32;
    fn CheckTokenMembership(token: Handle, sid: *const u8, member: *mut i32) -> i32;
    fn OpenThreadToken(thread: Handle, access: u32, as_self: i32, token: *mut Handle) -> i32;
    fn RevertToSelf() -> i32;
    fn SetThreadToken(thread: *const Handle, token: Handle) -> i32;
    fn DuplicateTokenEx(token: Handle, access: u32, attributes: Pointer, level: u32, kind: u32, new: *mut Handle) -> i32;
    fn CreateRestrictedToken(token: Handle, flags: u32, disable: u32, sids: Pointer, delete: u32, privileges: Pointer,
                             restrict: u32, restricted: Pointer, new: *mut Handle) -> i32;
    fn AdjustTokenPrivileges(token: Handle, disable: i32, new: Pointer, size: u32, old: Pointer, need: *mut u32) -> i32;
    fn ImpersonateAnonymousToken(thread: Handle) -> i32;
    fn LookupPrivilegeValueW(system: *const u16, name: *const u16, luid: *mut [u32; 2]) -> i32;
    fn CreateProcessAsUserW(token: Handle, application: *const u16, command: *mut u16, process: Pointer,
                            thread: Pointer, inherit: i32, flags: u32, environment: Pointer, directory: *const u16,
                            startup: *mut u32, information: *mut [usize; 3]) -> i32;
    fn RegOpenKeyExW(key: usize, subkey: *const u16, options: u32, access: u32, out: *mut usize) -> i32;
    fn RegQueryInfoKeyW(key: usize, class: *mut u16, class_length: *mut u32, reserved: *mut u32, subkeys: *mut u32,
                        subkey: *mut u32, class_max: *mut u32, values: *mut u32, name: *mut u32, data: *mut u32,
                        descriptor: *mut u32, written: *mut u64) -> i32;
    fn RegCloseKey(key: usize) -> i32;
    fn RegDisablePredefinedCache() -> i32;
}

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn LocalFree(at: Pointer) -> Pointer;
    fn GetCurrentThread() -> Handle;
    fn GetModuleFileNameW(module: Pointer, into: *mut u16, room: u32) -> u32;
    fn CloseHandle(handle: Handle) -> i32;
}

/// Nowhere, of any type.
fn null<T>() -> *mut T {
    core::ptr::null_mut()
}

/// Not a handle of anything.
const BOGUS: Handle = 0x1234_5670 as Handle;
const THIS_PROCESS: Handle = -1isize as Handle;
const NULL: Pointer = core::ptr::null_mut();

const ERROR_FILE_NOT_FOUND: u32 = 2;
const ERROR_INVALID_HANDLE: u32 = 6;
const ERROR_NOT_SUPPORTED: u32 = 50;
const ERROR_INVALID_PARAMETER: u32 = 87;
const ERROR_INSUFFICIENT_BUFFER: u32 = 122;
const ERROR_NO_TOKEN: u32 = 1008;
const ERROR_NO_SUCH_PRIVILEGE: u32 = 1313;
const ERROR_ALLOTTED_SPACE_EXCEEDED: u32 = 1344;

/// The text, what Windows 11 makes of it - so many bytes, and their
/// FNV-1a hash - or the error it gives.
#[rustfmt::skip]
const DESCRIPTORS: &[(&str, Result<(u32, u64), u32>)] = &[
    ("", Ok((20, 0x77fb3b51792ec9e4))),
    ("O:BA", Ok((36, 0x7047253e2b24f64a))),
    ("G:SY", Ok((32, 0x172cbecc79332dd7))),
    ("O:BAG:SY", Ok((48, 0xb1f2baab9e1d61e1))),
    ("D:", Ok((28, 0xf0e3a4e5d096f01e))),
    ("D:P", Ok((28, 0xd56249082664072e))),
    ("D:PAI", Ok((28, 0xc51baee1dcbae962))),
    ("D:ARAI", Ok((28, 0x46e7234d15465031))),
    ("D:NO_ACCESS_CONTROL", Ok((20, 0x37ff72cdab9cb440))),
    ("O:BAG:SYD:P(A;OICI;GA;;;WD)", Ok((76, 0xfd5b28b9a9b79566))),
    ("D:(A;;GRGWGX;;;BU)(D;;0x1f01ff;;;AN)", Ok((72, 0xd41078086dc9c5a7))),
    ("D:(A;CIOINPIO;FAFRFWFX;;;AC)", Ok((52, 0xea1326b9c19e818c))),
    ("D:(A;ID;KAKRKWKX;;;S-1-15-2-1)", Ok((52, 0xff7fce0bb83f4a0e))),
    ("D:(A;;RCSDWDWOCCDCLCSWRPWPDTLOCR;;;PS)", Ok((48, 0x6b6e3cf3819b6ad3))),
    ("D:(OA;;CR;bf967aba-0de6-11d0-a285-00aa003049e2;;AU)", Ok((68, 0xbf3c90196e5835b1))),
    ("D:(OA;CI;RP;;bf967aba-0de6-11d0-a285-00aa003049e2;AU)", Ok((68, 0xc7e0fb6c8493b60f))),
    ("D:(OD;;WP;bf967aba-0de6-11d0-a285-00aa003049e2;bf967aba-0de6-11d0-a285-00aa003049e2;WD)", Ok((84, 0xb0f997ee1b265a0d))),
    ("D:(OA;;GA;;;WD)", Ok((52, 0xa7a48d6a221867cc))),
    ("S:(AU;SAFA;GA;;;WD)", Ok((48, 0x259cb9cacedef210))),
    ("S:(OU;SA;GA;bf967aba-0de6-11d0-a285-00aa003049e2;;WD)", Ok((68, 0x398a963a959c3a6b))),
    ("S:(ML;;NW;;;LW)", Ok((48, 0x82cf272e99baefe5))),
    ("S:(ML;OICI;NWNRNX;;;HI)D:(A;;GA;;;WD)", Ok((76, 0xfe215a55c526f520))),
    ("S:(SP;;;;;S-1-17-1)", Ok((48, 0xeff97ff6b287beb0))),
    ("S:(TL;;0x1;;;S-1-19-512-1024)", Ok((52, 0x49849a6631f2e856))),
    (r#"D:(XA;;GX;;;WD;(@User.Title=="PM" && (@User.Division=="Finance" || @User.Division=="Sales")))"#, Ok((160, 0x237f9553584fd73d))),
    ("D:(XD;;GX;;;WD;(Member_of {SID(BA),SID(SY)}))", Ok((96, 0xe81a26e12d303947))),
    (r#"D:(XA;;GA;;;S-1-15-2-1;(WIN://SYSAPPID Contains "x"))"#, Ok((100, 0x47cf998f56fbc645))),
    ("D:(XA;;GA;;;WD;(!(@Resource.a >= -5) && Exists b))", Ok((84, 0x9ad166215a78452d))),
    ("S:(XU;SA;GA;;;WD;(@Device.x Any_of {1,0x2,03}))", Ok((100, 0x4546847d62f86d4d))),
    ("D:(ZA;;GA;bf967aba-0de6-11d0-a285-00aa003049e2;;WD;(a==1))", Ok((92, 0x0351cc61e4e690cd))),
    ("D:(XA;;GA;;;WD;(a==#0f1e))", Ok((68, 0xccc765537b0bee02))),
    (r#"S:(RA;;;;;WD;("Project",TS,0,"Windows","SQL"))"#, Ok((112, 0x37616a515ccfcadd))),
    (r#"S:(RA;CI;;;;WD;("Secrecy",TU,0x10,3))"#, Ok((92, 0xb8508b75818777e2))),
    (r#"S:(RA;;;;;WD;("n",TI,0,-1,7))"#, Ok((92, 0xafbf3ea83553c772))),
    (r#"S:(RA;;;;;WD;("s",TD,0,BA,SY))"#, Ok((112, 0xc3d517e390ef9031))),
    (r#"S:(RA;;;;;WD;("x",TX,1,0a0b))"#, Ok((80, 0xfb64fd200b658085))),
    (r#"S:(RA;;;;;WD;("b",TB,0,1))"#, Ok((80, 0x885750d033828708))),
    ("D:( A ; CI ; GA ; ; ; BA )", Err(1336)),
    ("O:S-1-0x5-0x20-0x220", Ok((36, 0x7047253e2b24f64a))),
    ("D:(A;;010;;;WD)", Ok((48, 0x854bb4aa59e8354e))),
    ("D:(A;;-1;;;WD)", Ok((48, 0x4d3555170df57ff2))),
    ("O:", Err(1332)),
    ("O:QQ", Err(1337)),
    ("X:", Err(87)),
    ("D:(A;;GA;;;)", Err(1332)),
    ("D:(A;;GA;;;QQ)", Err(1337)),
    ("D:(Q;;GA;;;WD)", Err(1804)),
    ("D:(A;ZZ;GA;;;WD)", Err(1004)),
    ("D:(A;SA;GA;;;WD)", Err(1004)),
    ("D:(A;;ZZ;;;WD)", Err(1336)),
    ("D:(OA;;GA;zz;;WD)", Err(1705)),
    ("D:(A;;GA;bf967aba-0de6-11d0-a285-00aa003049e2;;WD)", Err(1336)),
    ("D:(A;;GA;;;WD", Err(1336)),
    ("D:(XA;;GA;;;WD)", Err(1336)),
    ("D:(XA;;GA;;;WD;(a==))", Err(1336)),
    ("D:(XA;;GA;;;WD;(a==1)))", Err(1336)),
    ("D:D:", Err(87)),
    ("O:BAO:BA", Err(87)),
    ("S:(A;;GA;;;WD)", Err(1804)),
    ("D:(ML;;NW;;;LW)", Err(1804)),
    ("S:(ML;;NW;;;BA)", Err(87)),
    ("S:(ML;;GA;;;LW)", Err(1336)),
    ("S:(AL;SA;GA;;;WD)", Err(87)),
    ("D:NO_ACCESS_CONTROL(A;;GA;;;WD)", Err(87)),
    (r#"S:(RA;;;;;BA;("a",TI,0,1))"#, Err(1336)),
    (r#"S:(RA;;;;;WD;("a",TI,0))"#, Err(1336)),
    (r#"S:(RA;;;;;WD;("a",TB,0,2))"#, Err(1336)),
];

pub fn run() {
    section(b"advapi32: SIDs, lists and descriptors");
    text();
    sids();
    lists();
    changes();
    rebuilt();
    accounts();
    parts();
    section(b"advapi32: tokens and protection");
    tokens();
    objects();
    section(b"advapi32: many open keys");
    keys();
}

fn hash(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |h, &b| (h ^ b as u64).wrapping_mul(0x100_0000_01b3))
}

/// ASCII as NUL-terminated UTF-16.
fn wide(text: &str) -> [u16; 160] {
    let mut out = [0u16; 160];
    for (o, b) in out[..159].iter_mut().zip(text.bytes()) {
        *o = b as u16;
    }
    out
}

/// The descriptor `text` describes, or the error. The caller's to free.
unsafe fn descriptor(text: &str) -> Result<&'static [u8], u32> {
    let (mut sd, mut size) = (null(), 0x55);
    set_last_error(0);
    unsafe {
        if ConvertStringSecurityDescriptorToSecurityDescriptorW(wide(text).as_ptr(), 1, &mut sd, &mut size) == 0 {
            return Err(if sd.is_null() && size == 0 { last_error() } else { 0 });
        }
        Ok(core::slice::from_raw_parts(sd, size as usize))
    }
}

unsafe fn free<T>(at: *const T) {
    unsafe { LocalFree(at as Pointer) };
}

fn text() {
    let mut wrong = 0;
    for &(text, expected) in DESCRIPTORS {
        let got = unsafe { descriptor(text) }.map(|bytes| {
            let got = (bytes.len() as u32, hash(bytes));
            unsafe { free(bytes.as_ptr()) };
            got
        });
        if got != expected {
            wrong += 1;
            say(b"        (");
            say(text.as_bytes());
            say(b": error or length ");
            say_dec(got.map_or_else(|e| e as u64, |g| g.0 as u64));
            say(b")\n");
        }
    }
    check(wrong == 0, b"67 descriptors as text give Windows' bytes, or its error");
    unsafe {
        let (mut sd, mut size) = (core::ptr::null_mut(), 0);
        set_last_error(0);
        let r = ConvertStringSecurityDescriptorToSecurityDescriptorW(w!("O:BA").as_ptr(), 2, &mut sd, &mut size);
        check(r == 0 && last_error() == 1305, b"  another revision of the text is ERROR_UNKNOWN_REVISION");
    }
}

unsafe fn sid(text: &str) -> *mut u8 {
    let mut sid = core::ptr::null_mut();
    unsafe { ConvertStringSidToSidW(wide(text).as_ptr(), &mut sid) };
    sid
}

fn sids() {
    unsafe {
        let admins = sid("ba");
        check(!admins.is_null() && core::slice::from_raw_parts(admins, 16)
              == [1, 2, 0, 0, 0, 0, 0, 5, 32, 0, 0, 0, 0x20, 2, 0, 0], b"ConvertStringSidToSidW of \"ba\" is S-1-5-32-544");
        let mut text = core::ptr::null_mut();
        check(ConvertSidToStringSidW(admins, &mut text) == 1 && crate::wide_eq(text, "S-1-5-32-544"),
              b"  and ConvertSidToStringSidW writes it out");
        free(text);
        let large = [1u8, 1, 0x12, 0x34, 0x56, 0x78, 0x9A, 0xBC, 7, 0, 0, 0];
        check(ConvertSidToStringSidW(large.as_ptr(), &mut text) == 1 && crate::wide_eq(text, "S-1-0x123456789ABC-7"),
              b"  an authority over 32 bits is written in hexadecimal");
        free(text);

        let mut made = core::ptr::null_mut();
        let ok = AllocateAndInitializeSid([0u8, 0, 0, 0, 0, 5].as_ptr(), 2, 32, 544, 0, 0, 0, 0, 0, 0, &mut made);
        check(ok == 1 && EqualSid(made, admins) == 1 && GetLengthSid(made) == 16,
              b"AllocateAndInitializeSid makes the same one, and EqualSid says so");
        let users = sid("S-1-5-32-545");
        check(EqualSid(users, admins) == 0, b"  and not of S-1-5-32-545");
        check(FreeSid(made).is_null(), b"  FreeSid gives NULL");
        free(users);
        free(admins);
        set_last_error(0);
        check(ConvertStringSidToSidW(w!("S-1-5-x").as_ptr(), &mut made) == 0 && last_error() == 1337,
              b"text that is not one is ERROR_INVALID_SID");
        check(IsValidSid([2u8, 1, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0].as_ptr()) == 0
              && IsValidSid([1u8, 16, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0].as_ptr()) == 0,
              b"IsValidSid: no revision 2, no 16 sub-authorities");
    }
}

#[repr(align(4))]
struct List([u8; 128]);

fn lists() {
    let mut room = List([0xCC; 128]);
    let acl = room.0.as_mut_ptr();
    unsafe {
        let (low, everyone) = (sid("LW"), sid("WD"));
        set_last_error(0);
        check(InitializeAcl(acl, 7, 2) == 0 && last_error() == ERROR_INSUFFICIENT_BUFFER, b"InitializeAcl needs eight bytes");
        set_last_error(0);
        check(InitializeAcl(acl, 64, 5) == 0 && last_error() == ERROR_INVALID_PARAMETER, b"  and a revision there is");
        check(InitializeAcl(acl, 30, 2) == 1 && core::slice::from_raw_parts(acl, 9) == [2, 0, 28, 0, 0, 0, 0, 0, 0xCC],
              b"  an empty list, its size rounded down to words");
        check(AddMandatoryAce(acl, 2, 0, 1, low) == 1 && IsValidAcl(acl) == 1, b"AddMandatoryAce puts a label in it");
        set_last_error(0);
        check(AddMandatoryAce(acl, 2, 0, 1, low) == 0 && last_error() == ERROR_ALLOTTED_SPACE_EXCEEDED,
              b"  and a second has no room: ERROR_ALLOTTED_SPACE_EXCEEDED");
        let mut ace = core::ptr::null_mut();
        check(GetAce(acl, 0, &mut ace) == 1 && ace == acl.add(8) && *ace == 0x11, b"GetAce finds it");
        set_last_error(0);
        check(GetAce(acl, 1, &mut ace) == 0 && last_error() == ERROR_INVALID_PARAMETER, b"  and nothing after it");
        *acl.add(10) = 40;
        set_last_error(0);
        check(IsValidAcl(acl) == 0 && last_error() == 1336, b"IsValidAcl: an entry past the end is ERROR_INVALID_ACL");

        InitializeAcl(acl, 40, 2);
        let mut length = 0;
        let condition = w!("(a==1)").as_ptr();
        set_last_error(0);
        let r = AddConditionalAce(acl, 2, 0, 9, 1, everyone, condition, &mut length);
        let need = length;
        check_val(r == 0 && last_error() == ERROR_INSUFFICIENT_BUFFER && need > 40,
                  b"AddConditionalAce without room says how much it needs", need as u64);
        InitializeAcl(acl, need, 2);
        check(AddConditionalAce(acl, 2, 0, 9, 1, everyone, condition, &mut length) == 1 && length == need
              && IsValidAcl(acl) == 1, b"  and with that much has room");
        let text = descriptor("D:(XA;;0x1;;;WD;(a==1))").unwrap_or(&[]);
        check(text.get(20..) == Some(core::slice::from_raw_parts(acl, need as usize)), b"  the same list as from the text");
        free(text.as_ptr());
        free(low);
        free(everyone);

        let mut mask = 0x8000_0001;
        MapGenericMask(&mut mask, &[0x10, 0x20, 0x40, 0x80]);
        check(mask == 0x11, b"MapGenericMask turns GENERIC_READ into what it stands for");
        mask = 0x7000_0000;
        MapGenericMask(&mut mask, &[0x10, 0x20, 0x40, 0x80]);
        check(mask == 0xE0, b"  and the other three");
    }
}

/// The list `old` with one change to it is the list `new`.
unsafe fn change(old: &str, mode: u32, rights: u32, inherit: u32, who: &str, new: &str, what: &[u8]) {
    unsafe {
        let (old, new, who) = (descriptor(old).unwrap_or(&[]), descriptor(new).unwrap_or(&[]), sid(who));
        let mut trustee = Trustee { multiple: 1 as Pointer, operation: 1, form: 9, kind: 9, name: NULL };
        BuildTrusteeWithSidW(&mut trustee, who);
        let entry = Access { rights, mode, inheritance: inherit, trustee };
        let mut out = core::ptr::null_mut();
        let r = SetEntriesInAclW(1, &entry, if old.len() > 20 { old.as_ptr().add(20) } else { core::ptr::null() }, &mut out);
        let same = r == 0 && new.len() > 20 && core::slice::from_raw_parts(out, new.len() - 20) == &new[20..];
        check_val(same, what, r as u64);
        free(out);
        free(old.as_ptr());
        free(new.as_ptr());
        free(who);
    }
}

fn changes() {
    const GRANT: u32 = 1;
    const SET: u32 = 2;
    const DENY: u32 = 3;
    const REVOKE: u32 = 4;
    unsafe {
        change("", GRANT, 1, 3, "WD", "D:(A;OICI;0x1;;;WD)", b"SetEntriesInAclW: a grant with no old list");
        change("D:(A;;0x1;;;WD)(A;;0x1;;;SY)", GRANT, 2, 0, "WD", "D:(A;;0x3;;;WD)(A;;0x1;;;SY)",
               b"  a grant joins what is granted already");
        change("D:(D;;0x4;;;SY)(A;;0x1;;;WD)", GRANT, 2, 0, "BA", "D:(D;;0x4;;;SY)(A;;0x2;;;BA)(A;;0x1;;;WD)",
               b"  a new one goes after the denials");
        change("D:(A;;0x1;;;WD)", DENY, 1, 0, "SY", "D:(D;;0x1;;;SY)(A;;0x1;;;WD)", b"  a denial goes first");
        change("D:(D;;0x4;;;WD)(A;;0x1;;;WD)(A;;0x1;;;SY)", SET, 2, 0, "WD", "D:(A;;0x2;;;WD)(A;;0x1;;;SY)",
               b"  SET_ACCESS replaces both kinds");
        change("D:(A;;0x1;;;WD)(A;;0x1;;;SY)", REVOKE, 0, 0, "WD", "D:(A;;0x1;;;SY)", b"  REVOKE_ACCESS takes away");
        change("D:(A;ID;0x1;;;WD)", SET, 2, 0, "WD", "D:(A;;0x2;;;WD)(A;ID;0x1;;;WD)",
               b"  what was inherited stays, and stays last");
        let mut out = 1 as *mut u8;
        check(SetEntriesInAclW(0, core::ptr::null(), core::ptr::null(), &mut out) == 0 && out.is_null(),
              b"  no changes to no list is no list");
    }
}

/// Whose a name is, and how big a list is.
fn accounts() {
    unsafe {
        let looked = |name: &[u16], sid_room: u32, domain_room: u32| {
            let (mut sid, mut sid_size, mut domain, mut domain_size, mut kind) = ([0u8; 68], sid_room, [0u16; 64], domain_room, 77u32);
            set_last_error(0);
            let ok = LookupAccountNameW(core::ptr::null(), name.as_ptr(), sid.as_mut_ptr(), &mut sid_size, domain.as_mut_ptr(),
                                        &mut domain_size, &mut kind);
            (ok, last_error(), sid, sid_size, domain, domain_size, kind)
        };
        let is = |found: &(i32, u32, [u8; 68], u32, [u16; 64], u32, u32), sddl: &str, domain: &str, kind: u32| {
            let want = sid(sddl);
            let same = found.0 == 1 && EqualSid(found.2.as_ptr(), want) != 0 && found.3 == 68 && found.6 == kind
                && found.5 as usize == domain.len() && crate::wide_eq(found.4.as_ptr(), domain);
            free(want);
            same
        };
        check(is(&looked(w!("Everyone"), 68, 64), "WD", "", 5) && is(&looked(w!("everyone"), 68, 64), "WD", "", 5),
              b"LookupAccountNameW: Everyone, in no domain, in either case");
        check(is(&looked(w!("SYSTEM"), 68, 64), "SY", "NT AUTHORITY", 5) && is(&looked(w!("NT AUTHORITY\\SYSTEM"), 68, 64), "SY", "NT AUTHORITY", 5)
              && is(&looked(w!("Authenticated Users"), 68, 64), "AU", "NT AUTHORITY", 5),
              b"  the system's own accounts are NT AUTHORITY's, named with it or without");
        check(is(&looked(w!("Administrators"), 68, 64), "BA", "BUILTIN", 4) && is(&looked(w!("BUILTIN\\Users"), 68, 64), "BU", "BUILTIN", 4)
              && is(&looked(w!("BUILTIN"), 68, 64), "S-1-5-32", "BUILTIN", 3) && is(&looked(w!(""), 68, 64), "S-1-5-32", "BUILTIN", 3),
              b"  the built-in groups, and their domain, which no name at all means too");
        let nobody = looked(w!("nobody-such-zz"), 68, 64);
        let authority = looked(w!("NT AUTHORITY"), 68, 64);
        check_val((nobody.0, nobody.1) == (0, 1332) && (authority.0, authority.1) == (0, 1332), b"  nobody's name: ERROR_NONE_MAPPED",
                  nobody.1 as u64);
        let short = looked(w!("SYSTEM"), 68, 12);
        let none = looked(w!("Everyone"), 0, 0);
        check_val((short.0, short.1, short.3, short.5) == (0, 122, 12, 13) && (none.0, none.1, none.3, none.5) == (0, 122, 12, 1),
                  b"  too little room: ERROR_INSUFFICIENT_BUFFER, and what both want", short.5 as u64);
        let exact = looked(w!("SYSTEM"), 12, 13);
        check_val(exact.0 == 1 && exact.5 == 12, b"  just enough is enough", exact.1 as u64);

        let list = descriptor("D:(A;;GA;;;WD)(D;;1;;;BA)").unwrap_or(&[]);
        let acl = list.as_ptr().add(at_old(list, 16));
        let mut info = [7u32; 4];
        let size = u16::from_le_bytes([*acl.add(2), *acl.add(3)]) as u32;
        let r = [GetAclInformation(acl, info.as_mut_ptr(), 4, 1), info[0] as i32, info[1] as i32];
        check_val(r == [1, 2, 7], b"GetAclInformation: the revision", r[1] as u64);
        let r = GetAclInformation(acl, info.as_mut_ptr(), 12, 2);
        check_val(r == 1 && info == [2, size, 0, 7], b"  how many entries, the bytes used and the bytes left", info[1] as u64);
        set_last_error(0);
        let r = [GetAclInformation(acl, info.as_mut_ptr(), 11, 2), last_error() as i32, GetAclInformation(acl, info.as_mut_ptr(), 12, 3),
                 last_error() as i32];
        check_val(r == [0, 122, 0, 87], b"  too little room, and a class there is not", r[1] as u64);
        free(list.as_ptr());

        let everyone = sid("WD");
        let mut text = core::ptr::null_mut();
        let ok = ConvertSidToStringSidA(everyone, &mut text);
        check(ok == 1 && core::slice::from_raw_parts(text, 8) == b"S-1-1-0\0", b"ConvertSidToStringSidA: the same text, narrow");
        free(text);
        free(everyone);
        let r = [LsaNtStatusToWinError(0), LsaNtStatusToWinError(0xC000_0022), LsaNtStatusToWinError(0xC000_0008),
                 LsaNtStatusToWinError(0xC000_000D), LsaNtStatusToWinError(0x1234_5678)];
        check_val(r == [0, 5, 6, 87, 317], b"LsaNtStatusToWinError: ntdll's own table", r[4] as u64);
    }
}

/// What Chromium's crash reporter does for its pipe: a descriptor from
/// text, rebuilt with everything granted to whoever is running.
fn rebuilt() {
    const GENERIC_ALL: u32 = 0x1000_0000;
    const GRANT: u32 = 1;
    unsafe {
        let name = w!("CURRENT_USER");
        let mut entry: Access = core::mem::zeroed();
        entry.trustee = Trustee { multiple: 1 as Pointer, operation: 1, form: 9, kind: 9, name: NULL };
        BuildExplicitAccessWithNameW(&mut entry, name.as_ptr(), GENERIC_ALL, GRANT, 3);
        let t = &entry.trustee;
        check(entry.rights == GENERIC_ALL && entry.mode == GRANT && entry.inheritance == 3 && t.multiple.is_null()
              && t.operation == 0 && t.form == 1 && t.kind == 0 && t.name == name.as_ptr() as Pointer,
              b"BuildExplicitAccessWithNameW: the rights, and the caller's own string as a name");
        entry.inheritance = 0;

        let old = descriptor("O:BAG:SYS:(ML;;NW;;;LW)").unwrap_or(&[]);
        let (mut size, mut new) = (0u32, core::ptr::null_mut());
        let r = BuildSecurityDescriptorW(core::ptr::null(), core::ptr::null(), 1, &entry, 0, core::ptr::null(),
                                         old.as_ptr(), &mut size, &mut new);
        let whole = r == 0 && !new.is_null() && size as usize > old.len() && IsValidSecurityDescriptor(new) != 0;
        check_val(whole, b"BuildSecurityDescriptorW: a valid descriptor, larger than the old one", r as u64);
        if whole {
            let built = core::slice::from_raw_parts(new, size as usize);
            let at = |field: usize| u32::from_le_bytes([built[field], built[field + 1], built[field + 2], built[field + 3]]) as usize;
            check_val(built[..4] == [1, 0, 0x14, 0x80], b"  self-relative, and both lists said to be there", at(0) as u64);
            // The label is 28 bytes; then the new list, the owner and the group.
            let (owner, group, sacl, dacl) = (at(4), at(8), at(12), at(16));
            check_val(sacl == 20 && dacl == 48 && built[20..48] == old[at_old(old, 12)..at_old(old, 12) + 28],
                      b"  the old label first, as it was", sacl as u64);
            let list = &built[dacl..owner];
            check_val(list[..8] == [2, 0, list.len() as u8, 0, 1, 0, 0, 0] && list[8..12] == [0, 0, (list.len() - 8) as u8, 0]
                      && list[12..16] == GENERIC_ALL.to_le_bytes() && IsValidSid(list[16..].as_ptr()) != 0,
                      b"  then a list of one entry: everything, for the user", list.len() as u64);
            let (ba, sy) = (sid("BA"), sid("SY"));
            check_val(group == owner + 16 && size as usize == group + 12 && EqualSid(built[owner..].as_ptr(), ba) != 0
                      && EqualSid(built[group..].as_ptr(), sy) != 0,
                      b"  and the old owner and group after it", owner as u64);
            free(ba);
            free(sy);
        }
        free(new);

        let mut absolute = [0u8; 40];
        absolute[0] = 1;
        let (mut size, mut new) = (0xDEADu32, core::ptr::null_mut());
        let r = BuildSecurityDescriptorW(core::ptr::null(), core::ptr::null(), 0, core::ptr::null(), 0, core::ptr::null(),
                                         absolute.as_ptr(), &mut size, &mut new);
        check_val(r == 1338 && size == 0xDEAD && new.is_null(),
                  b"  an old one with pointers in it is refused: ERROR_INVALID_SECURITY_DESCR", r as u64);
        let nobody = w!("nobody-of-that-name");
        BuildExplicitAccessWithNameW(&mut entry, nobody.as_ptr(), 1, GRANT, 0);
        let r = BuildSecurityDescriptorW(core::ptr::null(), core::ptr::null(), 1, &entry, 0, core::ptr::null(),
                                         core::ptr::null(), &mut size, &mut new);
        check_val(r == 1332 && new.is_null(), b"  a name nobody has: ERROR_NONE_MAPPED", r as u64);
        free(old.as_ptr());
    }
}

fn at_old(old: &[u8], field: usize) -> usize {
    u32::from_le_bytes([old[field], old[field + 1], old[field + 2], old[field + 3]]) as usize
}

fn parts() {
    unsafe {
        let sd = descriptor("O:BAG:SYD:P(A;;GA;;;WD)").unwrap_or(&[]);
        let base = sd.as_ptr();
        check(IsValidSecurityDescriptor(base) == 1, b"IsValidSecurityDescriptor");
        let (mut control, mut revision) = (0, 0);
        check(GetSecurityDescriptorControl(base, &mut control, &mut revision) == 1 && control == 0x9004 && revision == 1,
              b"GetSecurityDescriptorControl: self-relative, protected, with a DACL");
        let (mut present, mut acl, mut defaulted) = (7, core::ptr::null_mut(), 7);
        check(GetSecurityDescriptorDacl(base, &mut present, &mut acl, &mut defaulted) == 1 && present == 1
              && acl as *const u8 == base.add(20) && defaulted == 0, b"GetSecurityDescriptorDacl points into it");
        acl = 0x55 as *mut u8;
        check(GetSecurityDescriptorSacl(base, &mut present, &mut acl, &mut defaulted) == 1 && present == 0
              && acl as usize == 0x55, b"GetSecurityDescriptorSacl: not there, and the pointer left alone");
        let (mut owner, mut group, admins) = (core::ptr::null_mut(), core::ptr::null_mut(), sid("BA"));
        check(GetSecurityDescriptorOwner(base, &mut owner, &mut defaulted) == 1 && EqualSid(owner, admins) == 1,
              b"GetSecurityDescriptorOwner");
        check(GetSecurityDescriptorGroup(base, &mut group, &mut defaulted) == 1 && EqualSid(group, admins) == 0
              && IsValidSid(group) == 1, b"GetSecurityDescriptorGroup");
        free(admins);
        free(base);
        set_last_error(0);
        check(IsValidSecurityDescriptor([2u8; 40].as_ptr()) == 0 && last_error() == 1338,
              b"another revision is ERROR_INVALID_SECURITY_DESCR");
    }
}

/// A call that did not do it, and why.
fn refused(done: i32, code: u32, what: &[u8]) {
    let error = last_error();
    check_val(done == 0 && error == code, what, error as u64);
}

fn tokens() {
    unsafe {
        let mut token: Handle = NULL;
        set_last_error(0);
        let thread = GetCurrentThread();
        refused(OpenThreadToken(thread, 8, 0, &mut token), ERROR_NO_TOKEN,
                b"OpenThreadToken: the thread acts for nobody else, ERROR_NO_TOKEN");
        refused(OpenThreadToken(BOGUS, 8, 0, &mut token), ERROR_INVALID_HANDLE, b"  and on no thread, ERROR_INVALID_HANDLE");
        check(RevertToSelf() == 1, b"RevertToSelf, being itself");
        check(SetThreadToken(core::ptr::null(), NULL) == 1, b"SetThreadToken to none");
        refused(SetThreadToken(core::ptr::null(), BOGUS), ERROR_INVALID_HANDLE, b"  and to what is no token");
        refused(DuplicateTokenEx(BOGUS, 0, NULL, 2, 1, &mut token), ERROR_INVALID_HANDLE, b"DuplicateTokenEx of no token");
        refused(AdjustTokenPrivileges(BOGUS, 1, NULL, 0, NULL, core::ptr::null_mut()), ERROR_INVALID_HANDLE,
                b"AdjustTokenPrivileges of no token");
        refused(CreateRestrictedToken(BOGUS, 0, 0, NULL, 0, NULL, 0, NULL, &mut token), ERROR_INVALID_HANDLE,
                b"CreateRestrictedToken of no token");
        refused(ImpersonateAnonymousToken(BOGUS), ERROR_INVALID_HANDLE, b"ImpersonateAnonymousToken on no thread");
        let (mut startup, mut information) = ([0u32; 26], [0usize; 3]);
        startup[0] = 104;
        let mut command = wide("whoami.exe");
        refused(CreateProcessAsUserW(BOGUS, core::ptr::null(), command.as_mut_ptr(), NULL, NULL, 0, 0, NULL,
                                     core::ptr::null(), startup.as_mut_ptr(), &mut information), ERROR_INVALID_HANDLE,
                b"CreateProcessAsUserW as no token starts nothing");
        check(information == [0; 3], b"  and gives no process");

        // This process's token: who it runs as.
        token = NULL;
        set_last_error(0);
        let opened = OpenProcessToken(THIS_PROCESS, 8, &mut token);
        check_val(opened == 1 && !token.is_null(), b"OpenProcessToken gives this process's token", last_error() as u64);
        let mut none: Handle = NULL;
        refused(OpenProcessToken(THIS_PROCESS, 0, &mut none), 5, b"  asked for nothing, it gives nothing: ERROR_ACCESS_DENIED");
        refused(OpenProcessToken(BOGUS, 8, &mut none), ERROR_INVALID_HANDLE, b"  and of no process");
        let asked = |class: u32, room: u32| {
            let (mut info, mut needed) = ([0xAAAA_AAAA_AAAA_AAAAu64; 64], 0xDEADu32);
            set_last_error(0);
            let ok = GetTokenInformation(token, class, info.as_mut_ptr() as Pointer, room, &mut needed);
            (ok, last_error(), needed, info)
        };
        let (ok, e, needed, _) = asked(1, 0);
        // Where it is to stay: the record points into itself.
        let (mut user, mut needed2) = ([0u64; 16], 0u32);
        let ok2 = GetTokenInformation(token, 1, user.as_mut_ptr() as Pointer, 128, &mut needed2);
        let sid_at = user.as_ptr().add(2) as *const u8;
        check_val(ok == 0 && e == 122 && ok2 == 1 && needed == needed2 && user[0] == sid_at as u64 && IsValidSid(sid_at) == 1
                  && needed == 16 + GetLengthSid(sid_at) && user[1] as u32 == 0,
                  b"GetTokenInformation, the user: how much room it wants, then a SID after its own record", needed as u64);
        let (ok, _, needed, owner) = asked(4, 512);
        // A copy of the record: its SID is still in it, after the pointer.
        check_val(ok == 1 && needed == 8 + GetLengthSid(sid_at) && EqualSid(owner.as_ptr().add(1) as *const u8, sid_at) == 1,
                  b"  the owner of what it makes is the user", needed as u64);
        let (mut groups, mut room) = ([0u64; 128], 0u32);
        let ok = GetTokenInformation(token, 2, groups.as_mut_ptr() as Pointer, 1024, &mut room);
        let count = groups[0] as u32 as usize;
        let everyone = sid("WD");
        let among = (0..count.min(24)).any(|i| EqualSid(groups[1 + 2 * i] as *const u8, everyone) == 1 && groups[2 + 2 * i] as u32 == 7);
        check_val(ok == 1 && among, b"  its groups, Everyone among them: mandatory, on by default, on", count as u64);
        let (ok, _, needed, kind) = asked(8, 512);
        check_val(ok == 1 && needed == 4 && kind[0] as u32 == 1, b"  a primary token", kind[0]);
        let level = asked(9, 512);
        check_val((level.0, level.1) == (0, 87), b"  which has no level of impersonation: ERROR_INVALID_PARAMETER", level.1 as u64);
        let elevation = (asked(20, 0), asked(20, 4), asked(18, 4));
        check_val((elevation.0.0, elevation.0.1, elevation.0.2) == (0, 24, 4) && elevation.1.0 == 1 && elevation.1.3[0] as u32 <= 1
                  && elevation.2.0 == 1 && (1..=3).contains(&(elevation.2.3[0] as u32)),
                  b"  elevation: ERROR_BAD_LENGTH for no room, then whether, and of which kind", elevation.0.1 as u64);
        let (ok, _, needed, label) = asked(25, 512);
        check_val(ok == 1 && needed == 28 && label[1] as u32 == 0x60 && (label[2] >> 56) as u8 == 16,
                  b"  an integrity level, as a SID of authority 16", needed as u64);
        let small = (asked(12, 4), asked(29, 4), asked(40, 4), asked(11, 8), asked(31, 8));
        check_val(small.0.0 == 1 && small.1.0 == 1 && small.1.3[0] as u32 == 0 && small.4.0 == 1 && small.4.3[0] == 0,
                  b"  a session, and no app container", small.1.3[0]);
        check_val(small.2.0 == 1 && small.2.3[0] as u32 == 0 && small.3.0 == 1 && small.3.3[0] as u32 == 0,
                  b"  no restriction, and no restricting list", small.2.1 as u64 | (small.3.1 as u64) << 32);
        let odd = (asked(0, 512), asked(49, 512), asked(16, 512), asked(7, 512));
        check_val((odd.0.1, odd.1.1, odd.2.1, odd.3.1) == (87, 87, 1314, 5),
                  b"  no such class; one that wants a privilege; one the handle was not opened for", odd.2.1 as u64);
        set_last_error(0);
        check_val(GetTokenInformation(token, 1, NULL, 0, core::ptr::null_mut()) == 0 && last_error() == 998,
                  b"  nowhere to say how much: ERROR_NOACCESS", last_error() as u64);

        let mut member = 7;
        check_val(CheckTokenMembership(NULL, everyone, &mut member) == 1 && member == 1,
                  b"CheckTokenMembership with no token: this thread's, which is in Everyone", member as u64);
        refused(CheckTokenMembership(token, everyone, &mut member), 1309,
                b"  a process's own token is not one for acting with: ERROR_NO_IMPERSONATION_TOKEN");
        free(everyone);

        let mut copy: Handle = NULL;
        refused(DuplicateTokenEx(token, 0, NULL, 2, 1, &mut copy), 5, b"DuplicateTokenEx of one not opened for it: ERROR_ACCESS_DENIED");
        let mut whole: Handle = NULL;
        check(OpenProcessToken(THIS_PROCESS, 0x0200_0000, &mut whole) == 1, b"OpenProcessToken for everything it may have");
        check_val(DuplicateTokenEx(whole, 0, NULL, 2, 1, &mut copy) == 1 && !copy.is_null() && copy != whole,
                  b"DuplicateTokenEx: another primary token", last_error() as u64);
        CloseHandle(copy);

        // Windows makes a lesser token of this one, and a sandbox of
        // that. Muninn makes none, and says so.
        let mut less: Handle = NULL;
        set_last_error(0);
        if CreateRestrictedToken(whole, 1, 0, NULL, 0, NULL, 0, NULL, &mut less) == 1 {
            check(!less.is_null() && CloseHandle(less) == 1, b"CreateRestrictedToken makes a lesser token");
        } else {
            check_val(last_error() == ERROR_NOT_SUPPORTED && less.is_null(),
                      b"CreateRestrictedToken: no lesser token is made, ERROR_NOT_SUPPORTED - no sandbox is promised",
                      last_error() as u64);
            refused(CreateProcessAsUserW(whole, core::ptr::null(), command.as_mut_ptr(), NULL, NULL, 0, 0, NULL,
                                         core::ptr::null(), startup.as_mut_ptr(), &mut information), ERROR_NOT_SUPPORTED,
                    b"  nor a program started with a token");
        }
        check(CloseHandle(whole) == 1 && CloseHandle(token) == 1, b"a token is closed like any handle");
        set_last_error(0);
        let mut needed = 0;
        check_val(GetTokenInformation(token, 1, NULL, 0, &mut needed) == 0 && last_error() == ERROR_INVALID_HANDLE,
                  b"  and is then no token", last_error() as u64);

        let mut luid = [7; 2];
        check(LookupPrivilegeValueW(core::ptr::null(), w!("SeDebugPrivilege").as_ptr(), &mut luid) == 1 && luid == [20, 0],
              b"LookupPrivilegeValueW: SeDebugPrivilege is 20");
        refused(LookupPrivilegeValueW(core::ptr::null(), w!("SeNone").as_ptr(), &mut luid), ERROR_NO_SUCH_PRIVILEGE,
                b"  and an unknown one is ERROR_NO_SUCH_PRIVILEGE");
    }
}

fn objects() {
    const FILE: u32 = 1;
    const KERNEL_OBJECT: u32 = 6;
    const OWNER_AND_DACL: u32 = 5;
    unsafe {
        // A file there is wherever this runs: its own.
        let mut path = [0u16; 512];
        GetModuleFileNameW(NULL, path.as_mut_ptr(), 511);
        let name = path.as_ptr();
        let (mut owner, mut dacl, mut sd) = (null(), null(), null());
        let r = GetNamedSecurityInfoW(name, FILE, OWNER_AND_DACL, &mut owner, null(), &mut dacl, null(), &mut sd);
        check_val(r == 0 && IsValidSecurityDescriptor(sd) == 1 && IsValidSid(owner) == 1,
                  b"GetNamedSecurityInfoW of this program's file is a descriptor with an owner", r as u64);
        let (mut present, mut list, mut defaulted) = (0, null(), 0);
        GetSecurityDescriptorDacl(sd, &mut present, &mut list, &mut defaulted);
        check(present == 1 && list == dacl && (dacl.is_null() || IsValidAcl(dacl) == 1),
              b"  and a DACL, or the word that it has none and is open to all");
        let open = dacl.is_null();
        free(sd);
        let missing = w!("C:\\no such file.xyz").as_ptr();
        let r = GetNamedSecurityInfoW(missing, FILE, 4, null(), null(), &mut dacl, null(), &mut sd);
        check_val(r == ERROR_FILE_NOT_FOUND, b"  a file there is not is ERROR_FILE_NOT_FOUND", r as u64);
        let everyone = sid("WD");
        let r = SetNamedSecurityInfoW(missing, FILE, 4, null(), null(), null(), null());
        check_val(r == ERROR_FILE_NOT_FOUND, b"SetNamedSecurityInfoW of it, too", r as u64);
        let r = SetSecurityInfo(BOGUS, KERNEL_OBJECT, 4, null(), null(), null(), null());
        check_val(r == ERROR_INVALID_HANDLE, b"SetSecurityInfo of no handle is ERROR_INVALID_HANDLE", r as u64);
        if open {
            // Only where nothing is protected: asked to protect this
            // process, it must not say it has.
            let closed = descriptor("D:P").unwrap_or(&[]);
            let r = SetSecurityInfo(THIS_PROCESS, KERNEL_OBJECT, 4, null(), null(), closed.as_ptr().add(20), null());
            check_val(r == ERROR_NOT_SUPPORTED, b"  a list that would close something is ERROR_NOT_SUPPORTED", r as u64);
            let r = SetSecurityInfo(THIS_PROCESS, KERNEL_OBJECT, 4, null(), null(), null(), null());
            check_val(r == 0, b"  and open to all is what it is already", r as u64);
            free(closed.as_ptr());
        }
        free(everyone);
    }
}

/// More keys open at once than any table of a fixed size would have been
/// made for, each still its own.
fn keys() {
    const LOCAL_MACHINE: usize = 0x8000_0002;
    const READ: u32 = 0x2_0019;
    const MANY: usize = 1000;
    static mut OPEN: [usize; MANY] = [0; MANY];
    let open = unsafe { &mut *(&raw mut OPEN) };
    let alive = |key: usize| unsafe {
        RegQueryInfoKeyW(key, null(), null(), null(), null(), null(), null(), null(), null(), null(), null(),
                         null())
    };
    unsafe {
        let name = w!("SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion").as_ptr();
        let opened = open.iter_mut().map(|k| RegOpenKeyExW(LOCAL_MACHINE, name, 0, READ, k)).filter(|&r| r == 0).count();
        check_val(opened == MANY, b"a thousand registry keys open at once", opened as u64);
        let distinct = open.iter().enumerate().all(|(i, k)| !open[..i].contains(k));
        check(distinct, b"  each with a handle of its own");
        check(open.iter().all(|&k| alive(k) == 0), b"  that still names a key");
        let closed = open.iter().filter(|&&k| RegCloseKey(k) == 0).count();
        check_val(closed == MANY, b"  and each closes", closed as u64);
        check(alive(open[500]) == ERROR_INVALID_HANDLE as i32, b"  after which it is ERROR_INVALID_HANDLE");
        check(RegDisablePredefinedCache() == 0, b"RegDisablePredefinedCache");
    }
}
