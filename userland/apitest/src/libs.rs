//! The smaller libraries: advapi32's digests, registry and SIDs;
//! ole32's allocator, GUIDs, PROPVARIANTs and object calls; shell32's
//! command line and folders; ws2_32's text addresses, events and
//! resolver; imm32's input contexts; gdi32's OpenGL pixel formats.
//!
//! The digests are checked against the vectors published with each
//! algorithm, the command lines against the examples in Microsoft's own
//! documentation, and the text addresses against what Windows' parser
//! makes of them. Nothing here needs a network: every name handed to the
//! resolver is a number, or is refused before it would be looked up.
//! Nothing writes a file when the program is run with `nowrite`: the
//! folder checks then only ask where a folder is, and the registry key
//! is not made.

use core::ffi::c_void;

use crate::{check, check_val, last_error, section, set_last_error, w, wide_eq, Handle};

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn GetCommandLineA() -> *const u8;
    fn GetFileAttributesW(name: *const u16) -> u32;
    fn LocalFree(mem: *mut c_void) -> *mut c_void;
}

#[link(name = "advapi32", kind = "raw-dylib")]
unsafe extern "system" {
    fn CryptAcquireContextW(
        provider: *mut usize, container: *const u16, name: *const u16, kind: u32, flags: u32,
    ) -> i32;
    fn CryptReleaseContext(provider: usize, flags: u32) -> i32;
    fn CryptCreateHash(provider: usize, algorithm: u32, key: usize, flags: u32, out: *mut usize) -> i32;
    fn CryptHashData(hash: usize, data: *const u8, length: u32, flags: u32) -> i32;
    fn CryptGetHashParam(hash: usize, which: u32, data: *mut u8, length: *mut u32, flags: u32) -> i32;
    fn CryptDestroyHash(hash: usize) -> i32;
    fn GetSidSubAuthority(sid: *mut u8, n: u32) -> *mut u32;
    fn GetSidSubAuthorityCount(sid: *mut u8) -> *mut u8;
    fn RegCreateKeyW(key: usize, subkey: *const u16, out: *mut usize) -> i32;
    fn RegCloseKey(key: usize) -> i32;
    fn CryptGenRandom(provider: usize, length: u32, into: *mut u8) -> i32;
    fn SystemFunction036(into: *mut u8, length: u32) -> u8;
}

#[link(name = "ole32", kind = "raw-dylib")]
unsafe extern "system" {
    fn CoTaskMemAlloc(bytes: usize) -> *mut c_void;
    fn CoTaskMemRealloc(at: *mut c_void, bytes: usize) -> *mut c_void;
    fn CoTaskMemFree(at: *mut c_void);
    fn CoCreateGuid(out: *mut Guid) -> i32;
    fn StringFromGUID2(id: *const Guid, into: *mut u16, room: i32) -> i32;
    fn PropVariantClear(value: *mut PropVariant) -> i32;
    fn PropVariantCopy(to: *mut PropVariant, from: *const PropVariant) -> i32;
    fn CoSetProxyBlanket(
        proxy: *mut c_void, authentication: u32, authorisation: u32, principal: *mut u16,
        level: u32, impersonation: u32, identity: *mut c_void, capabilities: u32,
    ) -> i32;
    fn RoGetAgileReference(options: u32, iid: *const Guid, object: *mut c_void, out: *mut *mut c_void) -> i32;
    fn CoCreateFreeThreadedMarshaler(outer: *mut c_void, out: *mut *mut c_void) -> i32;
    fn CoGetApartmentType(kind: *mut i32, qualifier: *mut i32) -> i32;
}

#[link(name = "shell32", kind = "raw-dylib")]
unsafe extern "system" {
    fn CommandLineToArgvW(line: *const u16, count: *mut i32) -> *mut *mut u16;
    fn SHGetKnownFolderPath(id: *const Guid, flags: u32, token: Handle, out: *mut *mut u16) -> i32;
    fn SHGetFolderPathW(window: Handle, csidl: i32, token: Handle, kind: u32, into: *mut u16) -> i32;
    fn SHFileOperationW(operation: *mut u8) -> i32;
}

#[link(name = "ws2_32", kind = "raw-dylib")]
unsafe extern "system" {
    fn inet_pton(family: i32, text: *const u8, into: *mut u8) -> i32;
    fn InetPtonW(family: i32, text: *const u16, into: *mut u8) -> i32;
    fn WSAGetLastError() -> i32;
    fn WSACreateEvent() -> Handle;
    fn WSACloseEvent(event: Handle) -> i32;
    fn WSASetEvent(event: Handle) -> i32;
    fn WSAResetEvent(event: Handle) -> i32;
    fn WSAWaitForMultipleEvents(count: u32, events: *const Handle, all: i32, ms: u32, alertable: i32) -> u32;
    fn WSASendDisconnect(socket: usize, data: *const WsaBuf) -> i32;
    fn GetAddrInfoExW(
        name: *const u16, service: *const u16, namespace: u32, provider: *const u8,
        hints: *const AddrInfoEx, out: *mut *mut AddrInfoEx, timeout: *const c_void,
        overlapped: *mut c_void, routine: *const c_void, handle: *mut Handle,
    ) -> i32;
    fn FreeAddrInfoExW(list: *mut AddrInfoEx);
    fn GetAddrInfoExCancel(handle: *mut Handle) -> i32;
}

#[link(name = "imm32", kind = "raw-dylib")]
unsafe extern "system" {
    fn ImmGetIMEFileNameW(layout: Handle, name: *mut u16, room: u32) -> u32;
    fn ImmAssociateContext(window: Handle, context: Handle) -> Handle;
    fn ImmAssociateContextEx(window: Handle, context: Handle, flags: u32) -> i32;
    fn ImmGetConversionStatus(context: Handle, conversion: *mut u32, sentence: *mut u32) -> i32;
    fn ImmNotifyIME(context: Handle, action: u32, index: u32, value: u32) -> i32;
    fn ImmSetCompositionStringW(
        context: Handle, index: u32, composition: *const c_void, composition_length: u32,
        reading: *const c_void, reading_length: u32,
    ) -> i32;
}

#[link(name = "gdi32", kind = "raw-dylib")]
unsafe extern "system" {
    fn ChoosePixelFormat(dc: Handle, wanted: *const u8) -> i32;
    fn SetPixelFormat(dc: Handle, format: i32, wanted: *const u8) -> i32;
    fn SwapBuffers(dc: Handle) -> i32;
}

#[repr(C)]
#[derive(Clone, Copy, PartialEq)]
struct Guid {
    data1: u32,
    data2: u16,
    data3: u16,
    data4: [u8; 8],
}

const IID_IUNKNOWN: Guid = Guid { data1: 0, data2: 0, data3: 0, data4: [0xC0, 0, 0, 0, 0, 0, 0, 0x46] };

#[repr(C)]
#[derive(Clone, Copy)]
struct PropVariant {
    vt: u16,
    reserved: [u16; 3],
    a: u64,
    b: u64,
}

const EMPTY: PropVariant = PropVariant { vt: 0, reserved: [0; 3], a: 0, b: 0 };

#[repr(C)]
struct WsaBuf {
    length: u32,
    buffer: *mut u8,
}

#[repr(C)]
struct AddrInfoEx {
    flags: i32,
    family: i32,
    socktype: i32,
    protocol: i32,
    addrlen: usize,
    canonname: *mut u16,
    addr: *mut u8,
    blob: *mut c_void,
    bloblen: usize,
    provider: *mut Guid,
    next: *mut AddrInfoEx,
}

const NO_HINTS: AddrInfoEx = AddrInfoEx {
    flags: 0, family: 0, socktype: 0, protocol: 0, addrlen: 0,
    canonname: core::ptr::null_mut(), addr: core::ptr::null_mut(),
    blob: core::ptr::null_mut(), bloblen: 0, provider: core::ptr::null_mut(),
    next: core::ptr::null_mut(),
};

/// Whether the program was told not to write files.
pub fn no_writing() -> bool {
    let line = unsafe { GetCommandLineA() };
    if line.is_null() {
        return false;
    }
    let word = b"nowrite";
    let mut i = 0;
    loop {
        let mut k = 0;
        while k < word.len() && unsafe { line.add(i + k).read() } == word[k] {
            k += 1;
        }
        if k == word.len() {
            return true;
        }
        if unsafe { line.add(i).read() } == 0 {
            return false;
        }
        i += 1;
    }
}

/// Whether bytes are exactly what a hex string spells.
fn hex_is(bytes: &[u8], hex: &[u8]) -> bool {
    if bytes.len() * 2 != hex.len() {
        return false;
    }
    let nibble = |c: u8| if c <= b'9' { c - b'0' } else { c - b'a' + 10 };
    for (i, b) in bytes.iter().enumerate() {
        if *b != (nibble(hex[2 * i]) << 4 | nibble(hex[2 * i + 1])) {
            return false;
        }
    }
    true
}

fn same_bytes(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b.iter()).all(|(x, y)| x == y)
}

/// Whether a NUL-terminated UTF-16 string ends with an ASCII one.
fn wide_ends_with(p: *const u16, tail: &str) -> bool {
    if p.is_null() {
        return false;
    }
    // Volatile, so the loop stays a loop: the compiler would make it a
    // call to `wcslen`, and there is no C runtime here to answer it.
    let mut n = 0;
    while unsafe { p.add(n).read_volatile() } != 0 {
        n += 1;
    }
    let t = tail.as_bytes();
    n >= t.len()
        && t.iter().enumerate().all(|(i, &c)| unsafe { p.add(n - t.len() + i).read_unaligned() } == c as u16)
}

fn wide_starts_with(p: *const u16, head: &str) -> bool {
    !p.is_null()
        && head.bytes().enumerate().all(|(i, c)| unsafe { p.add(i).read_unaligned() } == c as u16)
}

pub fn run() {
    let writing = !no_writing();
    advapi32();
    randomness();
    registry(writing);
    ole32();
    shell32(writing);
    ws2_32();
    imm32();
    gdi32();
}

// ---- advapi32 ------------------------------------------------------------

const CALG_MD5: u32 = 0x8003;
const CALG_SHA1: u32 = 0x8004;
const CALG_SHA_256: u32 = 0x800c;
const HP_ALGID: u32 = 1;
const HP_HASHVAL: u32 = 2;
const HP_HASHSIZE: u32 = 4;
const ERROR_MORE_DATA: u32 = 234;
const NTE_BAD_UID: u32 = 0x8009_0001;
const NTE_BAD_ALGID: u32 = 0x8009_0008;
const NTE_BAD_TYPE: u32 = 0x8009_000A;
const NTE_BAD_HASH_STATE: u32 = 0x8009_000C;

/// One digest of `pieces` fed one after another, checked against the
/// published value, with its size, its algorithm, the size-only and
/// too-small reads, and the refusal to take more data once read.
fn digest(provider: usize, algorithm: u32, pieces: &[&str], expected: &[u8], what: &[u8]) {
    unsafe {
        let mut hash = 0usize;
        if !check(CryptCreateHash(provider, algorithm, 0, 0, &mut hash) == 1 && hash != 0, what) {
            return;
        }
        let mut fed = true;
        for piece in pieces {
            fed &= CryptHashData(hash, piece.as_ptr(), piece.len() as u32, 0) == 1;
        }
        check(fed, b"  CryptHashData takes the message in pieces");
        let size = expected.len() as u32 / 2;
        let mut word = [0u8; 4];
        let mut length = 4u32;
        let ok = CryptGetHashParam(hash, HP_HASHSIZE, word.as_mut_ptr(), &mut length, 0) == 1;
        check_val(ok && u32::from_le_bytes(word) == size && length == 4,
                  b"  HP_HASHSIZE is the digest's length", u32::from_le_bytes(word) as u64);
        length = 4;
        let ok = CryptGetHashParam(hash, HP_ALGID, word.as_mut_ptr(), &mut length, 0) == 1;
        check(ok && u32::from_le_bytes(word) == algorithm, b"  HP_ALGID is the algorithm asked for");
        length = 0;
        let ok = CryptGetHashParam(hash, HP_HASHVAL, core::ptr::null_mut(), &mut length, 0) == 1;
        check_val(ok && length == size, b"  HP_HASHVAL with no buffer says how big", length as u64);
        let mut value = [0u8; 32];
        length = size - 1;
        set_last_error(0);
        let ok = CryptGetHashParam(hash, HP_HASHVAL, value.as_mut_ptr(), &mut length, 0);
        check(ok == 0 && last_error() == ERROR_MORE_DATA && length == size,
              b"  HP_HASHVAL into too small a buffer: ERROR_MORE_DATA and the size");
        length = 32;
        let ok = CryptGetHashParam(hash, HP_HASHVAL, value.as_mut_ptr(), &mut length, 0) == 1;
        check(ok && length == size && hex_is(&value[..size as usize], expected),
              b"  HP_HASHVAL is the published digest");
        set_last_error(0);
        let more = CryptHashData(hash, b"x".as_ptr(), 1, 0);
        check(more == 0 && last_error() == NTE_BAD_HASH_STATE,
              b"  more data after the value is NTE_BAD_HASH_STATE");
        check(CryptDestroyHash(hash) == 1, b"  CryptDestroyHash");
    }
}

fn advapi32() {
    section(b"advapi32");
    unsafe {
        const PROV_RSA_AES: u32 = 24;
        const CRYPT_VERIFYCONTEXT: u32 = 0xF000_0000;
        let mut provider = 0usize;
        let ok = CryptAcquireContextW(&mut provider, core::ptr::null(), core::ptr::null(),
                                      PROV_RSA_AES, CRYPT_VERIFYCONTEXT);
        check(ok == 1 && provider != 0, b"CryptAcquireContextW gives a verify-only context");

        digest(provider, CALG_MD5, &["a", "bc"], b"900150983cd24fb0d6963f7d28e17f72", b"MD5(\"abc\")");
        digest(provider, CALG_MD5, &[], b"d41d8cd98f00b204e9800998ecf8427e", b"MD5(\"\")");
        digest(provider, CALG_MD5, &["message digest"], b"f96b697d7cb7938d525a2f31aaf161d0",
               b"MD5(\"message digest\")");
        digest(provider, CALG_SHA1, &["ab", "c"], b"a9993e364706816aba3e25717850c26c9cd0d89d",
               b"SHA-1(\"abc\")");
        digest(provider, CALG_SHA1, &["abcdbcdecdefdefgefghfghighijhi", "jkijkljklmklmnlmnomnopnopq"],
               b"84983e441c3bd26ebaae4aa1f95129e5e54670f1", b"SHA-1 of the two-block vector");
        digest(provider, CALG_SHA_256, &["abc"],
               b"ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad", b"SHA-256(\"abc\")");
        digest(provider, CALG_SHA_256, &["abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"],
               b"248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1",
               b"SHA-256 of the two-block vector");

        let mut hash = 0usize;
        set_last_error(0);
        let ok = CryptCreateHash(provider, 0x800e, 0, 0, &mut hash);
        check(ok == 0 && last_error() == NTE_BAD_ALGID, b"SHA-512 is not offered: NTE_BAD_ALGID");
        set_last_error(0);
        let ok = CryptCreateHash(0, CALG_MD5, 0, 0, &mut hash);
        check(ok == 0 && last_error() == NTE_BAD_UID, b"no provider: NTE_BAD_UID");
        if CryptCreateHash(provider, CALG_SHA1, 0, 0, &mut hash) == 1 {
            let mut room = [0u8; 4];
            let mut length = 4u32;
            set_last_error(0);
            let ok = CryptGetHashParam(hash, 3, room.as_mut_ptr(), &mut length, 0);
            check(ok == 0 && last_error() == NTE_BAD_TYPE, b"an unknown parameter is NTE_BAD_TYPE");
            CryptDestroyHash(hash);
        }
        check(CryptReleaseContext(provider, 0) == 1, b"CryptReleaseContext");

        // S-1-5-32-544, built by hand: revision 1, two sub-authorities,
        // authority 5, then 32 and 544.
        static mut SID: [u8; 16] = [1, 2, 0, 0, 0, 0, 0, 5, 32, 0, 0, 0, 0x20, 0x02, 0, 0];
        let sid = &raw mut SID as *mut u8;
        let count = GetSidSubAuthorityCount(sid);
        check(!count.is_null() && *count == 2, b"GetSidSubAuthorityCount of S-1-5-32-544 is 2");
        let first = GetSidSubAuthority(sid, 0);
        let second = GetSidSubAuthority(sid, 1);
        check(!first.is_null() && first.read_unaligned() == 32
              && !second.is_null() && second.read_unaligned() == 544,
              b"GetSidSubAuthority of S-1-5-32-544 is 32, then 544");
        check(second as usize == sid as usize + 12, b"  and points into the SID itself");
        set_last_error(0);
        let past = GetSidSubAuthority(sid, 2);
        check(past.is_null() && last_error() == 1337,
              b"an index past the count is refused with ERROR_INVALID_SID");
    }
}

/// The secure generators: real bytes from the processor's generator, or,
/// on a processor with none, a refusal with the buffer zeroed - never a
/// guessable sequence under a name that promises otherwise.
fn randomness() {
    static mut A: [u8; 40] = [0x55; 40];
    static mut B: [u8; 40] = [0x55; 40];
    unsafe {
        let a = &mut *core::ptr::addr_of_mut!(A);
        let b = &mut *core::ptr::addr_of_mut!(B);
        let got_a = SystemFunction036(a.as_mut_ptr(), 37);
        let got_b = CryptGenRandom(1, 37, b.as_mut_ptr());
        let error = crate::last_error();
        if crate::hardware_random() {
            check(got_a == 1 && got_b == 1, b"RtlGenRandom and CryptGenRandom fill from the hardware generator");
            check(!same_bytes(&a[..37], &b[..37]), b"  and two draws differ");
            check(a[37..].iter().all(|&x| x == 0x55), b"  and nothing past the length is written");
        } else {
            check(got_a == 0 && got_b == 0, b"no hardware generator: RtlGenRandom and CryptGenRandom refuse");
            check_val(error == 0x8009_0020, b"  CryptGenRandom's error is 0x80090020 (the provider could not)", error as u64);
            check(a[..37].iter().all(|&x| x == 0) && b[..37].iter().all(|&x| x == 0),
                  b"  and both buffers are zeroed, not filled with guessable bytes");
        }
    }
}

fn registry(writing: bool) {
    section(b"advapi32 registry");
    const HKEY_CURRENT_USER: usize = 0x8000_0001;
    unsafe {
        let mut key = 0usize;
        let r = RegCreateKeyW(HKEY_CURRENT_USER, w!("").as_ptr(), &mut key);
        check(r == 0 && key == HKEY_CURRENT_USER,
              b"RegCreateKeyW with no subkey hands back the key it was given");
        check(RegCreateKeyW(HKEY_CURRENT_USER, w!("x").as_ptr(), core::ptr::null_mut()) == 87,
              b"RegCreateKeyW with nowhere to put the key: ERROR_INVALID_PARAMETER");
        if !writing {
            return;
        }
        let r = RegCreateKeyW(HKEY_CURRENT_USER, w!("Software\\Muninn\\apitest").as_ptr(), &mut key);
        if check_val(r == 0 && key != 0, b"RegCreateKeyW makes HKCU\\Software\\Muninn\\apitest", r as u64) {
            let mut same = 0usize;
            check(RegCreateKeyW(key, core::ptr::null(), &mut same) == 0 && same == key,
                  b"  and with a null subkey gives the same handle back");
            check(RegCloseKey(key) == 0, b"  RegCloseKey closes it");
        }
    }
}

// ---- ole32 ---------------------------------------------------------------

/// The smallest COM object: IUnknown alone, with its count where a
/// check can read it.
#[repr(C)]
struct TestObject {
    table: *const TestTable,
}

#[repr(C)]
struct TestTable {
    query: unsafe extern "system" fn(*mut TestObject, *const Guid, *mut *mut c_void) -> i32,
    add_ref: unsafe extern "system" fn(*mut TestObject) -> u32,
    release: unsafe extern "system" fn(*mut TestObject) -> u32,
}

static mut REFERENCES: u32 = 1;
static TEST_TABLE: TestTable = TestTable { query: test_query, add_ref: test_add_ref, release: test_release };
static mut TEST_OBJECT: TestObject = TestObject { table: &TEST_TABLE };

unsafe extern "system" fn test_query(this: *mut TestObject, iid: *const Guid, out: *mut *mut c_void) -> i32 {
    unsafe {
        if *iid == IID_IUNKNOWN {
            test_add_ref(this);
            *out = this as *mut c_void;
            return 0;
        }
        *out = core::ptr::null_mut();
        E_NOINTERFACE
    }
}

unsafe extern "system" fn test_add_ref(_: *mut TestObject) -> u32 {
    unsafe {
        REFERENCES += 1;
        REFERENCES
    }
}

unsafe extern "system" fn test_release(_: *mut TestObject) -> u32 {
    unsafe {
        REFERENCES -= 1;
        REFERENCES
    }
}

fn references() -> u32 {
    unsafe { (&raw const REFERENCES).read() }
}

unsafe fn call_release(object: *mut c_void) -> u32 {
    unsafe {
        let table = *(object as *const *const usize);
        let f: unsafe extern "system" fn(*mut c_void) -> u32 = core::mem::transmute(table.add(2).read());
        f(object)
    }
}

const E_NOTIMPL: i32 = 0x8000_4001u32 as i32;
const E_NOINTERFACE: i32 = 0x8000_4002u32 as i32;
const E_INVALIDARG: i32 = 0x8007_0057u32 as i32;
const STG_E_INVALIDPARAMETER: i32 = 0x8003_0057u32 as i32;
const DISP_E_BADVARTYPE: i32 = 0x8002_0008u32 as i32;

fn ole32() {
    section(b"ole32");
    unsafe {
        // The allocator.
        let p = CoTaskMemAlloc(64) as *mut u8;
        if check(!p.is_null(), b"CoTaskMemAlloc(64)") {
            for i in 0..64 {
                p.add(i).write(i as u8);
            }
            let q = CoTaskMemRealloc(p as *mut c_void, 4096) as *mut u8;
            let kept = !q.is_null() && (0..64).all(|i| q.add(i).read() == i as u8);
            check(kept, b"CoTaskMemRealloc grows a block and keeps what it held");
            let r = CoTaskMemRealloc(if q.is_null() { p as *mut c_void } else { q as *mut c_void }, 0);
            check(r.is_null(), b"CoTaskMemRealloc to zero frees and returns null");
        }
        let fresh = CoTaskMemRealloc(core::ptr::null_mut(), 16);
        check(!fresh.is_null(), b"CoTaskMemRealloc of null allocates");
        CoTaskMemFree(fresh);
        let nothing = CoTaskMemAlloc(0);
        check(!nothing.is_null(), b"CoTaskMemAlloc(0) is a real block");
        CoTaskMemFree(nothing);
        CoTaskMemFree(core::ptr::null_mut());
        check(true, b"CoTaskMemFree(null) does nothing");

        // GUIDs.
        let mut a = Guid { data1: 0, data2: 0, data3: 0, data4: [0; 8] };
        let mut b = a;
        let ra = CoCreateGuid(&mut a);
        let rb = CoCreateGuid(&mut b);
        if crate::hardware_random() {
            check(ra == 0 && rb == 0, b"CoCreateGuid succeeds");
            check_val(a.data3 >> 12 == 4 && b.data3 >> 12 == 4, b"  version 4 (random)", a.data3 as u64);
            check_val(a.data4[0] & 0xC0 == 0x80 && b.data4[0] & 0xC0 == 0x80,
                      b"  RFC 4122 variant", a.data4[0] as u64);
            check(a != b, b"  two calls differ");
        } else {
            // No RDRAND or RDSEED (QEMU's default processor): a GUID from
            // a guessable source is not handed out.
            check_val(ra == 0x8007_001Fu32 as i32 && rb == ra, b"CoCreateGuid with no hardware generator: 0x8007001F, a general failure", ra as u32 as u64);
        }
        check(CoCreateGuid(core::ptr::null_mut()) == E_INVALIDARG, b"CoCreateGuid(null) is E_INVALIDARG");

        let known = Guid {
            data1: 0x6B29_FC40, data2: 0xCA47, data3: 0x1067,
            data4: [0xB3, 0x1D, 0x00, 0xDD, 0x01, 0x06, 0x62, 0xDA],
        };
        static mut TEXT: [u16; 40] = [0; 40];
        let text = &raw mut TEXT as *mut u16;
        let n = StringFromGUID2(&known, text, 40);
        check(n == 39 && wide_eq(text, "{6B29FC40-CA47-1067-B31D-00DD010662DA}"),
              b"StringFromGUID2 writes the registry form, 39 with the terminator");
        check(StringFromGUID2(&known, text, 38) == 0, b"StringFromGUID2 into 38 characters is 0");

        // PROPVARIANT.
        const VT_I4: u16 = 3;
        const VT_LPWSTR: u16 = 31;
        const VT_BLOB: u16 = 65;
        const VT_CLSID: u16 = 72;
        const VT_UNKNOWN: u16 = 13;
        const VT_ARRAY: u16 = 0x2000;
        static mut SOURCE: PropVariant = EMPTY;
        static mut COPY: PropVariant = EMPTY;
        let source = &raw mut SOURCE;
        let copy = &raw mut COPY;

        let hello = CoTaskMemAlloc(12) as *mut u16;
        for (i, c) in b"hello\0".iter().enumerate() {
            hello.add(i).write(*c as u16);
        }
        source.write(PropVariant { vt: VT_LPWSTR, reserved: [0; 3], a: hello as u64, b: 0 });
        let r = PropVariantCopy(copy, source);
        let copied = (*copy).a as *const u16;
        check(r == 0 && (*copy).vt == VT_LPWSTR && copied != hello as *const u16 && wide_eq(copied, "hello"),
              b"PropVariantCopy of VT_LPWSTR is a deep copy");
        let r = PropVariantClear(copy);
        let c = copy.read();
        check(r == 0 && c.vt == 0 && c.a == 0 && c.b == 0, b"PropVariantClear frees it and zeroes the value");
        check(PropVariantClear(source) == 0 && (*source).vt == 0, b"  and the original clears on its own");

        source.write(PropVariant { vt: VT_I4, reserved: [0; 3], a: 0xFFFF_FFFF_8000_0001, b: 0 });
        check(PropVariantCopy(copy, source) == 0 && (*copy).vt == VT_I4 && (*copy).a == 0xFFFF_FFFF_8000_0001,
              b"PropVariantCopy of VT_I4 copies the value");
        PropVariantClear(copy);

        let blob = CoTaskMemAlloc(3) as *mut u8;
        blob.write(7);
        blob.add(1).write(8);
        blob.add(2).write(9);
        source.write(PropVariant { vt: VT_BLOB, reserved: [0; 3], a: 3, b: blob as u64 });
        let r = PropVariantCopy(copy, source);
        let bytes = (*copy).b as *const u8;
        check(r == 0 && (*copy).a as u32 == 3 && bytes != blob as *const u8 && !bytes.is_null()
              && bytes.read() == 7 && bytes.add(2).read() == 9,
              b"PropVariantCopy of VT_BLOB copies the bytes");
        check(PropVariantClear(copy) == 0 && PropVariantClear(source) == 0, b"  and both clear");

        let id = CoTaskMemAlloc(16) as *mut Guid;
        id.write_unaligned(known);
        source.write(PropVariant { vt: VT_CLSID, reserved: [0; 3], a: id as u64, b: 0 });
        let r = PropVariantCopy(copy, source);
        let other = (*copy).a as *const Guid;
        check(r == 0 && other != id as *const Guid && !other.is_null() && other.read_unaligned() == known,
              b"PropVariantCopy of VT_CLSID copies the GUID");
        PropVariantClear(copy);
        PropVariantClear(source);

        let object = &raw mut TEST_OBJECT as *mut c_void;
        source.write(PropVariant { vt: VT_UNKNOWN, reserved: [0; 3], a: object as u64, b: 0 });
        let before = references();
        let r = PropVariantCopy(copy, source);
        check(r == 0 && (*copy).a == object as u64 && references() == before + 1,
              b"PropVariantCopy of VT_UNKNOWN shares the object and AddRefs it");
        check(PropVariantClear(copy) == 0 && references() == before, b"  PropVariantClear Releases it");
        source.write(EMPTY);

        source.write(PropVariant { vt: VT_ARRAY | VT_I4, reserved: [0; 3], a: 0x1234, b: 0 });
        (*copy).vt = 99;
        check(PropVariantCopy(copy, source) == DISP_E_BADVARTYPE && (*copy).vt == 0,
              b"PropVariantCopy of a SAFEARRAY: DISP_E_BADVARTYPE, destination left empty");
        check(PropVariantClear(source) == STG_E_INVALIDPARAMETER && (*source).a == 0x1234,
              b"PropVariantClear of a SAFEARRAY: STG_E_INVALIDPARAMETER, value untouched");
        source.write(EMPTY);
        check(PropVariantClear(core::ptr::null_mut()) == 0, b"PropVariantClear(null) is S_OK");

        // Objects.
        let r = CoSetProxyBlanket(object, 10, 0, core::ptr::null_mut(), 2, 3, core::ptr::null_mut(), 0);
        check_val(r == E_NOINTERFACE, b"CoSetProxyBlanket on an object that is no proxy: E_NOINTERFACE",
                  r as u32 as u64);
        check(CoSetProxyBlanket(core::ptr::null_mut(), 0, 0, core::ptr::null_mut(), 0, 0,
                                core::ptr::null_mut(), 0) == E_INVALIDARG,
              b"CoSetProxyBlanket(null) is E_INVALIDARG");

        let before = references();
        let mut agile: *mut c_void = core::ptr::null_mut();
        let r = RoGetAgileReference(0, &IID_IUNKNOWN, object, &mut agile);
        if check(r == 0 && !agile.is_null() && references() == before + 1,
                 b"RoGetAgileReference holds the object") {
            // IAgileReference::Resolve is the fourth slot.
            let table = *(agile as *const *const usize);
            let resolve: unsafe extern "system" fn(*mut c_void, *const Guid, *mut *mut c_void) -> i32 =
                core::mem::transmute(table.add(3).read());
            let mut back: *mut c_void = core::ptr::null_mut();
            let r = resolve(agile, &IID_IUNKNOWN, &mut back);
            check(r == 0 && back == object && references() == before + 2,
                  b"  Resolve hands back the object itself");
            if !back.is_null() {
                call_release(back);
            }
            call_release(agile);
            check(references() == before, b"  releasing the reference releases the object");
        }
        check(RoGetAgileReference(2, &IID_IUNKNOWN, object, &mut agile) == E_INVALIDARG && agile.is_null(),
              b"RoGetAgileReference with unknown options is E_INVALIDARG");

        let mut marshaler: *mut c_void = 1 as *mut c_void;
        check(CoCreateFreeThreadedMarshaler(core::ptr::null_mut(), &mut marshaler) == E_NOTIMPL
              && marshaler.is_null(),
              b"CoCreateFreeThreadedMarshaler is refused with E_NOTIMPL and a null object");

        let (mut kind, mut qualifier) = (-1, -1);
        let r = CoGetApartmentType(&mut kind, &mut qualifier);
        // This thread asked for none, and is in none unless another keeps
        // the shared one there.
        check_val((r as u32 == 0x8004_01F0 && kind == -1 && qualifier == 0) || (r == 0 && kind == 1 && qualifier == 1),
                  b"CoGetApartmentType: a thread that asked for no apartment", (kind as u32 as u64) << 32 | r as u32 as u64);
    }
}

// ---- shell32 -------------------------------------------------------------

/// A command line split, checked argument by argument, and freed with
/// the single LocalFree the documentation promises is enough.
fn split(line: &[u16], expected: &[&str], what: &[u8]) {
    unsafe {
        let mut count = -1;
        let argv = CommandLineToArgvW(line.as_ptr(), &mut count);
        let mut ok = !argv.is_null() && count == expected.len() as i32;
        if ok {
            for (i, e) in expected.iter().enumerate() {
                ok &= wide_eq(argv.add(i).read(), e);
            }
            ok &= argv.add(expected.len()).read().is_null();
        }
        check_val(ok, what, count as u64);
        if !argv.is_null() {
            check(LocalFree(argv as *mut c_void).is_null(), b"  freed with one LocalFree");
        }
    }
}

const LOCAL_APP_DATA_LOW: Guid = Guid {
    data1: 0xA520_A1A4, data2: 0x1780, data3: 0x4FF6,
    data4: [0xBD, 0x18, 0x16, 0x73, 0x43, 0xC5, 0xAF, 0x16],
};

fn shell32(writing: bool) {
    section(b"shell32");
    split(w!("prog \"a b c\" d e"), &["prog", "a b c", "d", "e"], b"CommandLineToArgvW: \"a b c\" d e");
    split(w!("prog \"ab\\\"c\" \"\\\\\" d"), &["prog", "ab\"c", "\\", "d"],
          b"CommandLineToArgvW: \"ab\\\"c\" \"\\\\\" d");
    split(w!("prog a\\\\\\b d\"e f\"g h"), &["prog", "a\\\\\\b", "de fg", "h"],
          b"CommandLineToArgvW: a\\\\\\b d\"e f\"g h");
    split(w!("prog a\\\\\\\"b c d"), &["prog", "a\\\"b", "c", "d"], b"CommandLineToArgvW: a\\\\\\\"b c d");
    split(w!("prog a\\\\\\\\\"b c\" d e"), &["prog", "a\\\\b c", "d", "e"],
          b"CommandLineToArgvW: a\\\\\\\\\"b c\" d e");
    split(w!("\"C:\\dir name\\p.exe\" x"), &["C:\\dir name\\p.exe", "x"],
          b"CommandLineToArgvW: a quoted program name keeps its spaces and backslashes");
    split(w!("  a b"), &["", "a", "b"], b"CommandLineToArgvW: leading whitespace is an empty first argument");
    split(w!("prog a   "), &["prog", "a"], b"CommandLineToArgvW: trailing whitespace makes no argument");
    split(w!("prog \"a\"\"b\" c"), &["prog", "a\"b c"],
          b"CommandLineToArgvW: two quotes inside quotes are one, and end the quoting");
    unsafe {
        let mut count = 0;
        let argv = CommandLineToArgvW(w!("").as_ptr(), &mut count);
        check(!argv.is_null() && count == 1 && argv.read().read() != 0,
              b"CommandLineToArgvW of an empty line is the program's path");
        if !argv.is_null() {
            LocalFree(argv as *mut c_void);
        }
        set_last_error(0);
        let argv = CommandLineToArgvW(w!("a").as_ptr(), core::ptr::null_mut());
        check(argv.is_null() && last_error() == 87, b"CommandLineToArgvW with no count: ERROR_INVALID_PARAMETER");

        const KF_FLAG_DONT_VERIFY: u32 = 0x4000;
        const KF_FLAG_CREATE: u32 = 0x8000;
        let mut path: *mut u16 = core::ptr::null_mut();
        let r = SHGetKnownFolderPath(&LOCAL_APP_DATA_LOW, KF_FLAG_DONT_VERIFY, core::ptr::null_mut(), &mut path);
        check_val(r == 0 && wide_starts_with(path, "C:\\") && wide_ends_with(path, "\\AppData\\LocalLow"),
                  b"SHGetKnownFolderPath(LocalAppDataLow) is C:\\...\\AppData\\LocalLow", r as u32 as u64);
        CoTaskMemFree(path as *mut c_void);
        if writing {
            path = core::ptr::null_mut();
            let r = SHGetKnownFolderPath(&LOCAL_APP_DATA_LOW, KF_FLAG_CREATE, core::ptr::null_mut(), &mut path);
            let attributes = if path.is_null() { u32::MAX } else { GetFileAttributesW(path) };
            check_val(r == 0 && attributes != u32::MAX && attributes & 0x10 != 0,
                      b"  with KF_FLAG_CREATE it is a directory that exists", r as u32 as u64);
            CoTaskMemFree(path as *mut c_void);
        }
        let unknown = Guid { data1: 0x1234_5678, data2: 1, data3: 2, data4: [3; 8] };
        path = 1 as *mut u16;
        check(SHGetKnownFolderPath(&unknown, 0, core::ptr::null_mut(), &mut path) == E_INVALIDARG
              && path.is_null(),
              b"SHGetKnownFolderPath of an unknown folder: E_INVALIDARG and a null path");

        const CSIDL_LOCAL_APPDATA: i32 = 0x1C;
        const CSIDL_FLAG_DONT_VERIFY: i32 = 0x4000;
        static mut FOLDER: [u16; 260] = [0; 260];
        let folder = &raw mut FOLDER as *mut u16;
        let r = SHGetFolderPathW(core::ptr::null_mut(), CSIDL_LOCAL_APPDATA | CSIDL_FLAG_DONT_VERIFY,
                                 core::ptr::null_mut(), 0, folder);
        check_val(r == 0 && wide_starts_with(folder, "C:\\") && wide_ends_with(folder, "\\AppData\\Local"),
                  b"SHGetFolderPathW(CSIDL_LOCAL_APPDATA) is C:\\...\\AppData\\Local", r as u32 as u64);
        check(SHGetFolderPathW(core::ptr::null_mut(), 0x3E, core::ptr::null_mut(), 0, folder) == E_INVALIDARG,
              b"SHGetFolderPathW of an unknown CSIDL is E_INVALIDARG");

        // A file that is not there, to be deleted, with nobody to be
        // asked (FOF_NO_UI): the answer Windows 11 gave FILEOPT.EXE,
        // which has the rest of what the shell does to files.
        static mut OPERATION: [u8; 64] = [0; 64];
        static MISSING: [u16; 32] = {
            let text = b"C:\\apitest-not-there.txt";
            let mut wide = [0u16; 32];
            let mut i = 0;
            while i < text.len() {
                wide[i] = text[i] as u16;
                i += 1;
            }
            wide
        };
        let operation = &raw mut OPERATION as *mut u8;
        const FO_DELETE: u32 = 3;
        const FOF_NO_UI: u16 = 0x614;
        (operation.add(8) as *mut u32).write_unaligned(FO_DELETE);
        (operation.add(16) as *mut *const u16).write_unaligned(MISSING.as_ptr());
        (operation.add(32) as *mut u16).write_unaligned(FOF_NO_UI);
        (operation.add(36) as *mut i32).write_unaligned(1);
        let r = SHFileOperationW(operation);
        check_val(r == 2 && (operation.add(36) as *const i32).read_unaligned() == 0,
              b"SHFileOperationW deleting a file that is not there: ERROR_FILE_NOT_FOUND, nothing aborted", r as u32 as u64);
    }
}

// ---- ws2_32 --------------------------------------------------------------

const WSA_WAIT_TIMEOUT: u32 = 0x102;
const WSA_WAIT_FAILED: u32 = u32::MAX;

fn ws2_32() {
    section(b"ws2_32");
    unsafe {
        let mut a = [0u8; 16];
        check(inet_pton(2, b"192.168.1.10\0".as_ptr(), a.as_mut_ptr()) == 1
              && same_bytes(&a[..4], &[192, 168, 1, 10]),
              b"inet_pton(AF_INET, \"192.168.1.10\")");
        check(inet_pton(2, b"256.1.1.1\0".as_ptr(), a.as_mut_ptr()) == 0, b"inet_pton of 256.1.1.1 is 0");
        check(inet_pton(2, b"1.2.3\0".as_ptr(), a.as_mut_ptr()) == 0, b"inet_pton of 1.2.3 is 0");
        check(inet_pton(2, b"01.2.3.4\0".as_ptr(), a.as_mut_ptr()) == 0, b"inet_pton of 01.2.3.4 is 0");
        check(inet_pton(23, b"::1\0".as_ptr(), a.as_mut_ptr()) == 1
              && same_bytes(&a, &[0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1]),
              b"inet_pton(AF_INET6, \"::1\")");
        check(inet_pton(23, b"2001:db8::ff00:42:8329\0".as_ptr(), a.as_mut_ptr()) == 1
              && same_bytes(&a, &[0x20, 0x01, 0x0d, 0xb8, 0, 0, 0, 0, 0, 0, 0xff, 0, 0, 0x42, 0x83, 0x29]),
              b"inet_pton(AF_INET6, \"2001:db8::ff00:42:8329\")");
        check(inet_pton(23, b"1::2::3\0".as_ptr(), a.as_mut_ptr()) == 0, b"inet_pton of 1::2::3 is 0");
        check(inet_pton(23, b"fe80::1%3\0".as_ptr(), a.as_mut_ptr()) == 0, b"inet_pton refuses a zone");
        set_last_error(0);
        check(inet_pton(99, b"1.2.3.4\0".as_ptr(), a.as_mut_ptr()) == -1 && WSAGetLastError() == 10047,
              b"inet_pton of an unknown family: -1 and WSAEAFNOSUPPORT");
        check(InetPtonW(23, w!("::ffff:1.2.3.4").as_ptr(), a.as_mut_ptr()) == 1
              && same_bytes(&a, &[0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0xff, 0xff, 1, 2, 3, 4]),
              b"InetPtonW(AF_INET6, \"::ffff:1.2.3.4\")");

        // Events.
        let one = WSACreateEvent();
        let two = WSACreateEvent();
        if check(!one.is_null() && !two.is_null(), b"WSACreateEvent") {
            let both = [one, two];
            check(WSAWaitForMultipleEvents(1, &one, 0, 0, 0) == WSA_WAIT_TIMEOUT,
                  b"a new event is unset: WSA_WAIT_TIMEOUT");
            check(WSASetEvent(one) == 1, b"WSASetEvent");
            check(WSAWaitForMultipleEvents(1, &one, 0, 0, 0) == 0, b"  then the wait is WSA_WAIT_EVENT_0");
            check(WSAWaitForMultipleEvents(1, &one, 0, 0, 0) == 0, b"  and stays set: manual reset");
            check(WSAResetEvent(one) == 1, b"WSAResetEvent");
            check(WSAWaitForMultipleEvents(1, &one, 0, 10, 0) == WSA_WAIT_TIMEOUT,
                  b"  then the wait times out again");
            WSASetEvent(two);
            check(WSAWaitForMultipleEvents(2, both.as_ptr(), 0, 0, 0) == 1,
                  b"of two, the second set: WSA_WAIT_EVENT_0 + 1");
            check(WSAWaitForMultipleEvents(2, both.as_ptr(), 1, 0, 0) == WSA_WAIT_TIMEOUT,
                  b"  waiting for both while one is unset times out");
            set_last_error(0);
            check(WSAWaitForMultipleEvents(0, both.as_ptr(), 0, 0, 0) == WSA_WAIT_FAILED && last_error() == 87,
                  b"no events: the failed wait value and WSA_INVALID_PARAMETER");
            check(WSACloseEvent(one) == 1 && WSACloseEvent(two) == 1, b"WSACloseEvent");
        }

        let data = WsaBuf { length: 4, buffer: b"bye\0".as_ptr() as *mut u8 };
        set_last_error(0);
        check(WSASendDisconnect(usize::MAX, &data) == -1 && WSAGetLastError() == 10042,
              b"WSASendDisconnect with disconnect data: WSAENOPROTOOPT");

        // The resolver, by number only.
        let null_overlapped: *mut c_void = core::ptr::null_mut();
        let mut hints = NO_HINTS;
        hints.family = 2;
        hints.socktype = 1;
        let mut found: *mut AddrInfoEx = core::ptr::null_mut();
        let r = GetAddrInfoExW(w!("127.0.0.1").as_ptr(), w!("80").as_ptr(), 0, core::ptr::null(), &hints,
                               &mut found, core::ptr::null(), null_overlapped, core::ptr::null(),
                               core::ptr::null_mut());
        if check_val(r == 0 && !found.is_null(), b"GetAddrInfoExW(\"127.0.0.1\", \"80\")", r as u32 as u64) {
            let e = &*found;
            let addr = e.addr;
            check(e.family == 2 && e.socktype == 1 && e.protocol == 6 && e.addrlen == 16 && e.next.is_null(),
                  b"  one IPv4 stream answer, TCP");
            check(!addr.is_null() && same_bytes(core::slice::from_raw_parts(addr, 8), &[2, 0, 0, 80, 127, 0, 0, 1]),
                  b"  sockaddr_in: AF_INET, port 80, 127.0.0.1");
            FreeAddrInfoExW(found);
        }
        found = core::ptr::null_mut();
        let r = GetAddrInfoExW(w!("::1").as_ptr(), core::ptr::null(), 0, core::ptr::null(), core::ptr::null(),
                               &mut found, core::ptr::null(), null_overlapped, core::ptr::null(),
                               core::ptr::null_mut());
        if check(r == 0 && !found.is_null(), b"GetAddrInfoExW(\"::1\")") {
            let e = &*found;
            check(e.family == 23 && e.addrlen == 28 && !e.addr.is_null() && e.addr.add(23).read() == 1,
                  b"  an IPv6 answer, sockaddr_in6 holding ::1");
            FreeAddrInfoExW(found);
        }
        let mut hints = NO_HINTS;
        hints.flags = 0x2; // AI_CANONNAME
        found = core::ptr::null_mut();
        let r = GetAddrInfoExW(w!("10.0.0.2").as_ptr(), core::ptr::null(), 0, core::ptr::null(), &hints,
                               &mut found, core::ptr::null(), null_overlapped, core::ptr::null(),
                               core::ptr::null_mut());
        if check(r == 0 && !found.is_null(), b"GetAddrInfoExW with AI_CANONNAME") {
            check(wide_eq((*found).canonname, "10.0.0.2"), b"  the canonical name is the name given");
            FreeAddrInfoExW(found);
        }
        let mut hints = NO_HINTS;
        hints.flags = 0x4; // AI_NUMERICHOST
        found = 1 as *mut AddrInfoEx;
        let r = GetAddrInfoExW(w!("example.invalid").as_ptr(), core::ptr::null(), 0, core::ptr::null(), &hints,
                               &mut found, core::ptr::null(), null_overlapped, core::ptr::null(),
                               core::ptr::null_mut());
        check(r == 11001 && found.is_null(), b"a name with AI_NUMERICHOST: WSAHOST_NOT_FOUND, no lookup");
        let r = GetAddrInfoExW(core::ptr::null(), core::ptr::null(), 0, core::ptr::null(), core::ptr::null(),
                               &mut found, core::ptr::null(), null_overlapped, core::ptr::null(),
                               core::ptr::null_mut());
        check(r == 11001, b"no name and no service: WSAHOST_NOT_FOUND");
        let r = GetAddrInfoExW(w!("127.0.0.1").as_ptr(), w!("http").as_ptr(), 0, core::ptr::null(),
                               core::ptr::null(), &mut found, core::ptr::null(), null_overlapped,
                               core::ptr::null(), core::ptr::null_mut());
        check(r == 10109, b"a service by name: WSATYPE_NOT_FOUND");
        let mut handle: Handle = core::ptr::null_mut();
        check(GetAddrInfoExCancel(&mut handle) == 6,
              b"GetAddrInfoExCancel with nothing pending: WSA_INVALID_HANDLE");
    }
}

// ---- imm32 and gdi32 -----------------------------------------------------

fn imm32() {
    section(b"imm32");
    unsafe {
        let null = core::ptr::null_mut();
        let mut file = [0x5Au16; 16];
        check(ImmGetIMEFileNameW(0x0409_0409usize as Handle, file.as_mut_ptr(), 16) == 0,
              b"ImmGetIMEFileNameW: a layout that is only a layout has no input method's file");
        check(ImmAssociateContext(null, null).is_null(), b"ImmAssociateContext: the previous context was none");
        check(ImmAssociateContextEx(null, null, 0) == 1, b"ImmAssociateContextEx with no context succeeds");
        set_last_error(0);
        check(ImmAssociateContextEx(null, 0x1234 as Handle, 0) == 0 && last_error() == 6,
              b"ImmAssociateContextEx with a context never made: ERROR_INVALID_HANDLE");
        let (mut conversion, mut sentence) = (7u32, 7u32);
        check(ImmGetConversionStatus(null, &mut conversion, &mut sentence) == 0 && conversion == 7,
              b"ImmGetConversionStatus without a context fails and writes nothing");
        check(ImmNotifyIME(null, 0x15, 0, 0) == 0, b"ImmNotifyIME without a context fails");
        check(ImmSetCompositionStringW(null, 9, core::ptr::null(), 0, core::ptr::null(), 0) == 0,
              b"ImmSetCompositionStringW without a context fails");
    }
}

fn gdi32() {
    section(b"gdi32");
    unsafe {
        static FORMAT: [u8; 40] = [0; 40];
        set_last_error(0);
        check(ChoosePixelFormat(core::ptr::null_mut(), FORMAT.as_ptr()) == 0 && last_error() == 50,
              b"ChoosePixelFormat: 0 and ERROR_NOT_SUPPORTED - there is no OpenGL");
        set_last_error(0);
        check(SetPixelFormat(core::ptr::null_mut(), 1, FORMAT.as_ptr()) == 0 && last_error() == 2000,
              b"SetPixelFormat: FALSE and ERROR_INVALID_PIXEL_FORMAT");
        set_last_error(0);
        check(SwapBuffers(core::ptr::null_mut()) == 0 && last_error() == 2000,
              b"SwapBuffers: FALSE and ERROR_INVALID_PIXEL_FORMAT");
    }
}
