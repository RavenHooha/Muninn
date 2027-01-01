//! Every function in the libraries added for Unity's player, called and
//! checked.
//!
//! winmm, hid, UIAutomationCore, oleaut32 (by ordinal, as programs
//! import it), crypt32, opengl32, winhttp, iphlpapi, dwmapi, shlwapi,
//! bcrypt, shcore (through the API set `api-ms-win-shcore-scaling-l1-1-1`,
//! as Unity names it), secur32, and combase (through the WinRT API sets).
//! Each function is imported the way Unity imports it, so a name the
//! loader cannot bind stops the program at its trap, named.
//!
//! What is checked is what each library promises in its own comments:
//! the real parts round-trip (BSTRs, VARIANTs, SAFEARRAYs, HSTRINGs, the
//! apartment rules, path canonicalisation, a registry tree deleted, the
//! timer against the performance counter, random bytes that are not
//! constant), and the refusals carry the error Windows documents.
//!
//! One line per check. The program ends with 0 when every one passed,
//! or 100 plus the number of the first that did not, after running the
//! rest.

#![no_std]
#![no_main]

use core::ffi::c_void;

type Handle = *mut c_void;

/// A NUL-terminated UTF-16 copy of an ASCII literal, made at compile time.
macro_rules! w {
    ($s:literal) => {{
        const S: &[u8] = $s.as_bytes();
        const N: usize = S.len() + 1;
        const W: [u16; N] = {
            let mut out = [0u16; N];
            let mut i = 0;
            while i < S.len() {
                out[i] = S[i] as u16;
                i += 1;
            }
            out
        };
        &W
    }};
}

mod chromium;

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn GetStdHandle(which: u32) -> Handle;
    fn WriteConsoleA(handle: Handle, buffer: *const u8, n: u32, written: *mut u32, reserved: *mut c_void) -> i32;
    fn ExitProcess(code: u32) -> !;
    fn GetLastError() -> u32;
    fn SetLastError(code: u32);
    fn Sleep(ms: u32);
    fn GetTickCount64() -> u64;
    fn QueryPerformanceCounter(out: *mut u64) -> i32;
    fn QueryPerformanceFrequency(out: *mut u64) -> i32;
    fn LoadLibraryA(name: *const u8) -> Handle;
    fn GetModuleHandleA(name: *const u8) -> Handle;
    fn GetProcAddress(module: Handle, name: *const u8) -> *mut c_void;
}

#[link(name = "user32", kind = "raw-dylib")]
unsafe extern "system" {
    fn MonitorFromPoint(point: u64, flags: u32) -> Handle;
}

#[link(name = "advapi32", kind = "raw-dylib")]
unsafe extern "system" {
    fn RegCreateKeyExW(
        key: usize, subkey: *const u16, reserved: u32, class: *mut u8, options: u32,
        access: u32, security: *mut c_void, out: *mut usize, disposition: *mut u32,
    ) -> i32;
    fn RegSetValueExW(key: usize, name: *const u16, reserved: u32, kind: u32, data: *const u8, length: u32) -> i32;
    fn RegOpenKeyExW(key: usize, subkey: *const u16, options: u32, access: u32, out: *mut usize) -> i32;
    fn RegCloseKey(key: usize) -> i32;
}

#[link(name = "winmm", kind = "raw-dylib")]
unsafe extern "system" {
    fn timeGetTime() -> u32;
    fn timeBeginPeriod(period: u32) -> u32;
    fn timeEndPeriod(period: u32) -> u32;
    fn timeGetDevCaps(caps: *mut u32, size: u32) -> u32;
    fn timeGetSystemTime(time: *mut u32, size: u32) -> u32;
    fn waveOutGetNumDevs() -> u32;
    fn waveInGetNumDevs() -> u32;
    fn waveOutGetDevCapsA(device: usize, caps: *mut u8, size: u32) -> u32;
    fn waveOutGetDevCapsW(device: usize, caps: *mut u8, size: u32) -> u32;
    fn waveInGetDevCapsA(device: usize, caps: *mut u8, size: u32) -> u32;
    fn waveInGetDevCapsW(device: usize, caps: *mut u8, size: u32) -> u32;
    fn waveOutOpen(handle: *mut Handle, device: u32, format: *const c_void, callback: usize, instance: usize, flags: u32) -> u32;
    fn waveInOpen(handle: *mut Handle, device: u32, format: *const c_void, callback: usize, instance: usize, flags: u32) -> u32;
    fn waveOutClose(wave: Handle) -> u32;
    fn waveOutPrepareHeader(wave: Handle, header: *mut c_void, size: u32) -> u32;
    fn waveOutUnprepareHeader(wave: Handle, header: *mut c_void, size: u32) -> u32;
    fn waveOutWrite(wave: Handle, header: *mut c_void, size: u32) -> u32;
    fn waveOutReset(wave: Handle) -> u32;
    fn waveOutGetPosition(wave: Handle, time: *mut c_void, size: u32) -> u32;
    fn waveInClose(wave: Handle) -> u32;
    fn waveInPrepareHeader(wave: Handle, header: *mut c_void, size: u32) -> u32;
    fn waveInUnprepareHeader(wave: Handle, header: *mut c_void, size: u32) -> u32;
    fn waveInAddBuffer(wave: Handle, header: *mut c_void, size: u32) -> u32;
    fn waveInStart(wave: Handle) -> u32;
    fn waveInReset(wave: Handle) -> u32;
}

#[link(name = "hid", kind = "raw-dylib")]
unsafe extern "system" {
    fn HidD_GetHidGuid(guid: *mut u8);
    fn HidD_GetAttributes(device: Handle, attributes: *mut c_void) -> u8;
    fn HidD_GetPreparsedData(device: Handle, data: *mut *mut c_void) -> u8;
    fn HidD_FreePreparsedData(data: *mut c_void) -> u8;
    fn HidD_GetManufacturerString(device: Handle, buffer: *mut c_void, length: u32) -> u8;
    fn HidD_GetProductString(device: Handle, buffer: *mut c_void, length: u32) -> u8;
    fn HidD_GetSerialNumberString(device: Handle, buffer: *mut c_void, length: u32) -> u8;
    fn HidP_GetCaps(data: *mut c_void, caps: *mut c_void) -> i32;
    fn HidP_GetButtonCaps(kind: u32, caps: *mut c_void, length: *mut u16, data: *mut c_void) -> i32;
    fn HidP_GetValueCaps(kind: u32, caps: *mut c_void, length: *mut u16, data: *mut c_void) -> i32;
    fn HidP_GetData(kind: u32, list: *mut c_void, length: *mut u32, data: *mut c_void, report: *mut u8, report_length: u32) -> i32;
    fn HidP_MaxDataListLength(kind: u32, data: *mut c_void) -> u32;
    fn HidP_SetUsageValue(kind: u32, page: u16, collection: u16, usage: u16, value: u32, data: *mut c_void, report: *mut u8, report_length: u32) -> i32;
    fn HidP_SetUsages(kind: u32, page: u16, collection: u16, usages: *mut u16, length: *mut u32, data: *mut c_void, report: *mut u8, report_length: u32) -> i32;
}

#[link(name = "UIAutomationCore", kind = "raw-dylib")]
unsafe extern "system" {
    fn UiaClientsAreListening() -> i32;
    fn UiaRaiseAutomationEvent(provider: *mut c_void, event: i32) -> i32;
    fn UiaRaiseAutomationPropertyChangedEvent(provider: *mut c_void, property: i32, old: *const c_void, new: *const c_void) -> i32;
    fn UiaRaiseStructureChangedEvent(provider: *mut c_void, kind: i32, runtime_id: *mut i32, length: i32) -> i32;
    fn UiaRaiseNotificationEvent(provider: *mut c_void, kind: i32, processing: i32, display: *const u16, activity: *const u16) -> i32;
    fn UiaDisconnectAllProviders() -> i32;
    fn UiaHostProviderFromHwnd(window: Handle, provider: *mut *mut c_void) -> i32;
    fn UiaReturnRawElementProvider(window: Handle, wparam: usize, lparam: isize, provider: *mut c_void) -> isize;
}

// By ordinal, as Microsoft's oleaut32.lib binds them.
#[link(name = "oleaut32", kind = "raw-dylib")]
unsafe extern "system" {
    #[link_ordinal(2)]
    fn SysAllocString(text: *const u16) -> *mut u16;
    #[link_ordinal(3)]
    fn SysReAllocString(old: *mut *mut u16, text: *const u16) -> i32;
    #[link_ordinal(4)]
    fn SysAllocStringLen(text: *const u16, length: u32) -> *mut u16;
    #[link_ordinal(5)]
    fn SysReAllocStringLen(old: *mut *mut u16, text: *const u16, length: u32) -> i32;
    #[link_ordinal(6)]
    fn SysFreeString(text: *mut u16);
    #[link_ordinal(7)]
    fn SysStringLen(text: *mut u16) -> u32;
    #[link_ordinal(8)]
    fn VariantInit(v: *mut u8);
    #[link_ordinal(9)]
    fn VariantClear(v: *mut u8) -> i32;
    #[link_ordinal(10)]
    fn VariantCopy(dest: *mut u8, src: *const u8) -> i32;
    #[link_ordinal(12)]
    fn VariantChangeType(dest: *mut u8, src: *const u8, flags: u16, vt: u16) -> i32;
    #[link_ordinal(15)]
    fn SafeArrayCreate(vt: u16, dims: u32, bounds: *const u32) -> *mut c_void;
    #[link_ordinal(16)]
    fn SafeArrayDestroy(sa: *mut c_void) -> i32;
    #[link_ordinal(17)]
    fn SafeArrayGetDim(sa: *mut c_void) -> u32;
    #[link_ordinal(18)]
    fn SafeArrayGetElemsize(sa: *mut c_void) -> u32;
    #[link_ordinal(19)]
    fn SafeArrayGetUBound(sa: *mut c_void, dim: u32, out: *mut i32) -> i32;
    #[link_ordinal(20)]
    fn SafeArrayGetLBound(sa: *mut c_void, dim: u32, out: *mut i32) -> i32;
    #[link_ordinal(21)]
    fn SafeArrayLock(sa: *mut c_void) -> i32;
    #[link_ordinal(22)]
    fn SafeArrayUnlock(sa: *mut c_void) -> i32;
    #[link_ordinal(23)]
    fn SafeArrayAccessData(sa: *mut c_void, out: *mut *mut u8) -> i32;
    #[link_ordinal(24)]
    fn SafeArrayUnaccessData(sa: *mut c_void) -> i32;
    #[link_ordinal(25)]
    fn SafeArrayGetElement(sa: *mut c_void, indices: *const i32, out: *mut c_void) -> i32;
    #[link_ordinal(26)]
    fn SafeArrayPutElement(sa: *mut c_void, indices: *const i32, value: *mut c_void) -> i32;
    #[link_ordinal(27)]
    fn SafeArrayCopy(sa: *mut c_void, out: *mut *mut c_void) -> i32;
    #[link_ordinal(77)]
    fn SafeArrayGetVartype(sa: *mut c_void, out: *mut u16) -> i32;
    #[link_ordinal(149)]
    fn SysStringByteLen(text: *mut u16) -> u32;
    #[link_ordinal(150)]
    fn SysAllocStringByteLen(text: *const u8, length: u32) -> *mut u16;
    #[link_ordinal(411)]
    fn SafeArrayCreateVector(vt: u16, lower: i32, count: u32) -> *mut c_void;
}

#[link(name = "crypt32", kind = "raw-dylib")]
unsafe extern "system" {
    fn CertOpenStore(provider: *const u8, encoding: u32, crypt: usize, flags: u32, parameter: *const c_void) -> Handle;
    fn CertCloseStore(store: Handle, flags: u32) -> i32;
    fn CertAddEncodedCertificateToStore(store: Handle, encoding: u32, encoded: *const u8, length: u32, disposition: u32, context: *mut *mut c_void) -> i32;
    fn CertFreeCertificateContext(context: *const c_void) -> i32;
    fn CertGetCertificateChain(engine: Handle, context: *const c_void, time: *const c_void, extra: Handle, parameters: *const c_void, flags: u32, reserved: *mut c_void, chain: *mut *const c_void) -> i32;
    fn CertFreeCertificateChain(chain: *const c_void);
    fn CertVerifyCertificateChainPolicy(policy: *const u8, chain: *const c_void, parameters: *const c_void, status: *mut u32) -> i32;
    fn CryptEncodeObject(encoding: u32, structure: *const u8, info: *const c_void, encoded: *mut u8, length: *mut u32) -> i32;
}

#[link(name = "opengl32", kind = "raw-dylib")]
unsafe extern "system" {
    fn wglCreateContext(dc: Handle) -> Handle;
    fn wglDeleteContext(context: Handle) -> i32;
    fn wglGetCurrentContext() -> Handle;
    fn wglGetCurrentDC() -> Handle;
    fn wglGetProcAddress(name: *const u8) -> *mut c_void;
    fn wglMakeCurrent(dc: Handle, context: Handle) -> i32;
}

#[link(name = "winhttp", kind = "raw-dylib")]
unsafe extern "system" {
    fn WinHttpOpen(agent: *const u16, access: u32, proxy: *const u16, bypass: *const u16, flags: u32) -> Handle;
    fn WinHttpCloseHandle(handle: Handle) -> i32;
    fn WinHttpGetIEProxyConfigForCurrentUser(config: *mut usize) -> i32;
    fn WinHttpGetProxyForUrl(session: Handle, url: *const u16, options: *const AutoProxyOptions, info: *mut usize) -> i32;
}

#[link(name = "iphlpapi", kind = "raw-dylib")]
unsafe extern "system" {
    fn IcmpCreateFile() -> Handle;
    fn IcmpCloseHandle(handle: Handle) -> i32;
    fn IcmpSendEcho(handle: Handle, destination: u32, data: *const c_void, size: u16, options: *const c_void, replies: *mut c_void, replies_size: u32, timeout: u32) -> u32;
    fn if_nametoindex(name: *const u8) -> u32;
}

#[link(name = "dwmapi", kind = "raw-dylib")]
unsafe extern "system" {
    fn DwmGetWindowAttribute(window: Handle, attribute: u32, value: *mut c_void, size: u32) -> i32;
    fn DwmDefWindowProc(window: Handle, message: u32, wparam: usize, lparam: isize, result: *mut isize) -> i32;
    fn DwmExtendFrameIntoClientArea(window: Handle, margins: *const [i32; 4]) -> i32;
    fn DwmIsCompositionEnabled(enabled: *mut i32) -> i32;
    fn DwmSetWindowAttribute(window: Handle, attribute: u32, value: *const c_void, size: u32) -> i32;
}

#[link(name = "shlwapi", kind = "raw-dylib")]
unsafe extern "system" {
    fn PathCanonicalizeW(out: *mut u16, path: *const u16) -> i32;
    fn SHDeleteKeyW(key: usize, subkey: *const u16) -> i32;
}

#[link(name = "bcrypt", kind = "raw-dylib")]
unsafe extern "system" {
    fn BCryptGenRandom(algorithm: Handle, buffer: *mut u8, length: u32, flags: u32) -> i32;
}

#[link(name = "api-ms-win-shcore-scaling-l1-1-1", kind = "raw-dylib")]
unsafe extern "system" {
    fn GetDpiForMonitor(monitor: Handle, kind: u32, x: *mut u32, y: *mut u32) -> i32;
}

#[link(name = "secur32", kind = "raw-dylib")]
unsafe extern "system" {
    fn InitSecurityInterfaceW() -> *const usize;
}

#[link(name = "api-ms-win-core-winrt-string-l1-1-0", kind = "raw-dylib")]
unsafe extern "system" {
    fn WindowsCreateString(text: *const u16, length: u32, out: *mut Handle) -> i32;
    fn WindowsCreateStringReference(text: *const u16, length: u32, header: *mut u64, out: *mut Handle) -> i32;
    fn WindowsDeleteString(string: Handle) -> i32;
    fn WindowsDuplicateString(string: Handle, out: *mut Handle) -> i32;
    fn WindowsGetStringRawBuffer(string: Handle, length: *mut u32) -> *const u16;
    fn WindowsCompareStringOrdinal(a: Handle, b: Handle, result: *mut i32) -> i32;
}

#[link(name = "api-ms-win-core-winrt-l1-1-0", kind = "raw-dylib")]
unsafe extern "system" {
    fn RoInitialize(kind: u32) -> i32;
    fn RoUninitialize();
    fn RoGetActivationFactory(class: Handle, iid: *const u8, factory: *mut *mut c_void) -> i32;
    fn RoActivateInstance(class: Handle, instance: *mut *mut c_void) -> i32;
}

#[link(name = "api-ms-win-core-winrt-error-l1-1-0", kind = "raw-dylib")]
unsafe extern "system" {
    fn GetRestrictedErrorInfo(info: *mut *mut c_void) -> i32;
    fn RoSetErrorReportingFlags(flags: u32) -> i32;
}

#[repr(C)]
struct AutoProxyOptions {
    flags: u32,
    auto_detect_flags: u32,
    auto_config_url: *const u16,
    reserved1: *mut c_void,
    reserved2: u32,
    auto_logon: i32,
}

// The compiler turns array initialisers and copies into these, and
// there is no C runtime to provide them. Volatile so they are not
// recognised and turned back into calls to themselves.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn memset(dst: *mut u8, value: i32, n: usize) -> *mut u8 {
    for i in 0..n {
        unsafe { dst.add(i).write_volatile(value as u8) };
    }
    dst
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn memcpy(dst: *mut u8, src: *const u8, n: usize) -> *mut u8 {
    for i in 0..n {
        unsafe { dst.add(i).write_volatile(src.add(i).read_volatile()) };
    }
    dst
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn memcmp(a: *const u8, b: *const u8, n: usize) -> i32 {
    for i in 0..n {
        let (x, y) = unsafe { (a.add(i).read_volatile(), b.add(i).read_volatile()) };
        if x != y {
            return x as i32 - y as i32;
        }
    }
    0
}

#[unsafe(no_mangle)]
pub static _fltused: i32 = 0;

// ---- reporting -----------------------------------------------------

static mut CHECKS: u32 = 0;
static mut FIRST_FAILED: u32 = 0;

fn say(text: &[u8]) {
    let mut written = 0u32;
    unsafe {
        WriteConsoleA(GetStdHandle(-11i32 as u32), text.as_ptr(), text.len() as u32, &mut written, core::ptr::null_mut());
    }
}

fn say_hex(value: u64) {
    let mut out = [0u8; 18];
    out[0] = b'0';
    out[1] = b'x';
    for i in 0..16 {
        let nibble = ((value >> (60 - i * 4)) & 0xF) as u8;
        out[2 + i] = if nibble < 10 { b'0' + nibble } else { b'a' + nibble - 10 };
    }
    say(&out);
}

/// One check: a line saying what, and whether. `got` is printed when it
/// fails, to say what came back instead.
fn check(ok: bool, what: &[u8], got: u64) {
    unsafe {
        CHECKS += 1;
        if ok {
            say(b"  ok    ");
            say(what);
            say(b"\n");
        } else {
            say(b"  FAIL  ");
            say(what);
            say(b" (got ");
            say_hex(got);
            say(b")\n");
            if FIRST_FAILED == 0 {
                FIRST_FAILED = CHECKS;
            }
        }
    }
}

fn error_is(code: u32) -> (bool, u64) {
    let e = unsafe { GetLastError() };
    (e == code, e as u64)
}

fn wide_eq(a: *const u16, b: &[u16]) -> bool {
    // `b` ends with its NUL; so must `a`, there.
    for (i, &c) in b.iter().enumerate() {
        if unsafe { a.add(i).read_unaligned() } != c {
            return false;
        }
    }
    true
}

const INVALID: Handle = usize::MAX as Handle;
const BOGUS: Handle = 0x1234 as Handle;

// ---- the libraries ---------------------------------------------------

#[inline(never)]
unsafe fn winmm() {
    say(b"winmm\n");
    unsafe {
        let t = timeGetTime();
        let ticks = GetTickCount64() as u32;
        check(ticks.wrapping_sub(t) <= 2, b"timeGetTime is GetTickCount64's clock", (ticks.wrapping_sub(t)) as u64);

        // Monotonic, in steps of a millisecond: spin for 30 ms reading it.
        let start = timeGetTime();
        let mut last = start;
        let mut backwards = false;
        let mut distinct = 1u32;
        while timeGetTime().wrapping_sub(start) < 30 {
            let now = timeGetTime();
            if now.wrapping_sub(last) > 0x8000_0000 {
                backwards = true;
            }
            if now != last {
                distinct += 1;
            }
            last = now;
        }
        check(!backwards && distinct >= 15, b"timeGetTime never goes back and ticks in milliseconds over 30 ms", distinct as u64);

        // Against the performance counter across a sleep.
        let mut f = 0u64;
        let mut c0 = 0u64;
        let mut c1 = 0u64;
        QueryPerformanceFrequency(&mut f);
        QueryPerformanceCounter(&mut c0);
        let t0 = timeGetTime();
        Sleep(100);
        let t1 = timeGetTime();
        QueryPerformanceCounter(&mut c1);
        let by_counter = ((c1 - c0) * 1000 / f.max(1)) as i64;
        let by_timer = t1.wrapping_sub(t0) as i64;
        check(by_timer >= 99 && (by_timer - by_counter).abs() <= 2,
              b"timeGetTime agrees with QueryPerformanceCounter across Sleep(100)", by_timer as u64);

        check(timeBeginPeriod(1) == 0, b"timeBeginPeriod(1) is TIMERR_NOERROR", 0);
        check(timeEndPeriod(1) == 0, b"timeEndPeriod(1) is TIMERR_NOERROR", 0);
        let r = timeEndPeriod(1);
        check(r == 97, b"a second timeEndPeriod(1) is TIMERR_NOCANDO", r as u64);
        let r = timeBeginPeriod(0);
        check(r == 97, b"timeBeginPeriod(0) is TIMERR_NOCANDO", r as u64);
        let mut caps = [0u32; 2];
        let r = timeGetDevCaps(caps.as_mut_ptr(), 8);
        check(r == 0 && caps == [1, 1_000_000], b"timeGetDevCaps: 1 ms to 1,000,000 ms", caps[0] as u64);
        let r = timeGetDevCaps(caps.as_mut_ptr(), 4);
        check(r == 97, b"timeGetDevCaps with a short buffer is TIMERR_NOCANDO", r as u64);
        // Windows counts the periods its own tick is longer than, 1 to 15.
        let r = timeEndPeriod(15);
        check(r == 97, b"timeEndPeriod(15) with none begun is TIMERR_NOCANDO", r as u64);
        let r = [timeEndPeriod(16), timeBeginPeriod(1_000_001), timeEndPeriod(u32::MAX)];
        check(r == [0; 3], b"a period over 15 ms is taken and not counted, whatever its size", r[0] as u64);
        let mut time = [0xAAAA_AAAAu32; 3];
        let r = timeGetSystemTime(time.as_mut_ptr(), 12);
        let now = timeGetTime();
        check(r == 0 && time[0] == 1 && now.wrapping_sub(time[1]) <= 2 && time[2] == 0xAAAA_AAAA,
              b"timeGetSystemTime is TIME_MS and timeGetTime's milliseconds", time[1] as u64);
        let r = timeGetSystemTime(time.as_mut_ptr(), 8);
        check(r == 129, b"timeGetSystemTime with a short MMTIME is TIMERR_STRUCT", r as u64);

        // With a sound chip there is a device to play on, which apitest's
        // group `audio` tries. Without one there is none, either way.
        let plays = waveOutGetNumDevs();
        check(plays <= 1 && waveInGetNumDevs() == 0, b"one wave device at the most, and none that records", plays as u64);
        let without = |code: u32, with: u32| if plays == 0 { code } else { with };
        let mut caps = [0u8; 128];
        let p = caps.as_mut_ptr();
        let r = [
            waveOutGetDevCapsA(0, p, 52), waveOutGetDevCapsW(0, p, 84),
            waveInGetDevCapsA(0, p, 48), waveInGetDevCapsW(0, p, 80),
        ];
        let out = without(2, 0);
        check(r == [out, out, 2, 2], b"device 0's caps: MMSYSERR_BADDEVICEID where there is none", r[0] as u64);
        let r = waveOutGetDevCapsW(u32::MAX as usize, p, 84);
        check(r == without(6, 0), b"WAVE_MAPPER's caps: MMSYSERR_NODRIVER with nothing to map onto", r as u64);
        let mut h: Handle = BOGUS;
        let r = waveOutOpen(&mut h, u32::MAX, core::ptr::null(), 0, 0, 0);
        check(plays != 0 && r == 11 || r == 6 && h.is_null(), b"waveOutOpen(WAVE_MAPPER) without a format: refused", r as u64);
        h = BOGUS;
        let r = waveOutOpen(&mut h, 7, core::ptr::null(), 0, 0, 0);
        check(plays != 0 && r == 11 || r == 2 && h.is_null(), b"waveOutOpen(7) without a format: refused", r as u64);
        h = BOGUS;
        let r = waveInOpen(&mut h, 0, core::ptr::null(), 0, 0, 0);
        check(r == 2 && h.is_null(), b"waveInOpen(0): MMSYSERR_BADDEVICEID, handle NULL", r as u64);
        let hdr = core::ptr::null_mut();
        let r = [
            waveOutClose(BOGUS), waveOutPrepareHeader(BOGUS, hdr, 48), waveOutUnprepareHeader(BOGUS, hdr, 48),
            waveOutWrite(BOGUS, hdr, 48), waveOutReset(BOGUS), waveOutGetPosition(BOGUS, hdr, 12),
            waveInClose(BOGUS), waveInPrepareHeader(BOGUS, hdr, 48), waveInUnprepareHeader(BOGUS, hdr, 48),
            waveInAddBuffer(BOGUS, hdr, 48), waveInStart(BOGUS), waveInReset(BOGUS),
        ];
        check(r.iter().all(|&x| x == 5), b"every call on a wave handle: MMSYSERR_INVALHANDLE (12 calls)", r[0] as u64);
    }
}

#[inline(never)]
unsafe fn hid() {
    say(b"hid\n");
    unsafe {
        let mut guid = [0u8; 16];
        HidD_GetHidGuid(guid.as_mut_ptr());
        let want = [0xB2, 0x55, 0x1E, 0x4D, 0x6F, 0xF1, 0xCF, 0x11, 0x88, 0xCB, 0x00, 0x11, 0x11, 0x00, 0x00, 0x30];
        check(guid == want, b"HidD_GetHidGuid is GUID_DEVINTERFACE_HID", guid[0] as u64);
        let mut attributes = [0u8; 12];
        SetLastError(0);
        let r = HidD_GetAttributes(INVALID, attributes.as_mut_ptr() as *mut c_void);
        let (e, got) = error_is(6);
        check(r == 0 && e, b"HidD_GetAttributes(INVALID_HANDLE_VALUE): FALSE, ERROR_INVALID_HANDLE", got);
        let console = GetStdHandle(-11i32 as u32);
        SetLastError(0);
        let r = HidD_GetAttributes(console, attributes.as_mut_ptr() as *mut c_void);
        let (e, got) = error_is(1);
        check(r == 0 && e, b"HidD_GetAttributes(the console): FALSE, ERROR_INVALID_FUNCTION", got);
        let mut data: *mut c_void = BOGUS;
        let r = HidD_GetPreparsedData(console, &mut data);
        check(r == 0 && data.is_null(), b"HidD_GetPreparsedData: FALSE, pointer cleared", r as u64);
        check(HidD_FreePreparsedData(BOGUS) == 0, b"HidD_FreePreparsedData: FALSE, none was handed out", 0);
        let mut text = [0u16; 64];
        let t = text.as_mut_ptr() as *mut c_void;
        let r = [HidD_GetManufacturerString(console, t, 128), HidD_GetProductString(console, t, 128),
                 HidD_GetSerialNumberString(console, t, 128)];
        check(r == [0, 0, 0], b"the three HidD_Get*String: FALSE", 0);
        const INVALID_PREPARSED: i32 = 0xC011_0001u32 as i32;
        let mut n16 = 0u16;
        let mut n32 = 0u32;
        let mut report = [0u8; 8];
        let mut usages = [0u16; 2];
        let caps = text.as_mut_ptr() as *mut c_void;
        let r = [
            HidP_GetCaps(BOGUS, caps),
            HidP_GetButtonCaps(0, caps, &mut n16, BOGUS),
            HidP_GetValueCaps(0, caps, &mut n16, BOGUS),
            HidP_GetData(0, caps, &mut n32, BOGUS, report.as_mut_ptr(), 8),
            HidP_SetUsageValue(1, 1, 0, 0x30, 5, BOGUS, report.as_mut_ptr(), 8),
            HidP_SetUsages(1, 9, 0, usages.as_mut_ptr(), &mut n32, BOGUS, report.as_mut_ptr(), 8),
        ];
        check(r.iter().all(|&x| x == INVALID_PREPARSED), b"every HidP_* call: HIDP_STATUS_INVALID_PREPARSED_DATA (6 calls)", r[0] as u64);
        check(HidP_MaxDataListLength(0, BOGUS) == 0, b"HidP_MaxDataListLength: 0", 0);
    }
}

#[inline(never)]
unsafe fn uia() {
    say(b"UIAutomationCore\n");
    unsafe {
        check(UiaClientsAreListening() == 0, b"UiaClientsAreListening: FALSE", 0);
        let p = BOGUS;
        let mut id = [42i32, 1];
        let r = [
            UiaRaiseAutomationEvent(p, 20000),
            UiaRaiseAutomationPropertyChangedEvent(p, 30005, core::ptr::null(), core::ptr::null()),
            UiaRaiseStructureChangedEvent(p, 0, id.as_mut_ptr(), 2),
            UiaRaiseNotificationEvent(p, 0, 0, w!("hello").as_ptr(), w!("dlltest").as_ptr()),
        ];
        check(r == [0, 0, 0, 0], b"the four UiaRaise*: S_OK, delivered to no listener", r[0] as u64);
        let r = UiaRaiseAutomationEvent(core::ptr::null_mut(), 20000);
        check(r == 0x8007_0057u32 as i32, b"UiaRaiseAutomationEvent(NULL): E_INVALIDARG", r as u64);
        check(UiaDisconnectAllProviders() == 0, b"UiaDisconnectAllProviders: S_OK", 0);
        let mut provider: *mut c_void = BOGUS;
        let r = UiaHostProviderFromHwnd(BOGUS, &mut provider);
        check(r == 0x8000_4001u32 as i32 && provider.is_null(), b"UiaHostProviderFromHwnd: E_NOTIMPL, pointer cleared", r as u64);
        check(UiaReturnRawElementProvider(BOGUS, 0, -25, BOGUS) == 0, b"UiaReturnRawElementProvider: 0", 0);
    }
}

const VT_I4: u16 = 3;
const VT_R8: u16 = 5;
const VT_BSTR: u16 = 8;
const VT_BOOL: u16 = 11;
const VT_UI1: u16 = 17;
const VT_NULL: u16 = 1;

fn vt(v: &[u64; 3]) -> u16 {
    v[0] as u16
}

#[inline(never)]
unsafe fn oleaut32() {
    say(b"oleaut32 (by ordinal)\n");
    unsafe {
        let text = w!("Muninn");
        let b = SysAllocString(text.as_ptr());
        check(!b.is_null() && SysStringLen(b) == 6 && SysStringByteLen(b) == 12 && wide_eq(b, text),
              b"SysAllocString: 6 characters, 12 bytes, the text, terminated", SysStringLen(b) as u64);
        let prefix = (b as *const u8).sub(4) as *const u32;
        check(prefix.read_unaligned() == 12 && (b as usize) % 8 == 0,
              b"its length is the 4 bytes before it, and it is 8-byte aligned", b as u64);
        let embedded = [b'a' as u16, 0, b'b' as u16];
        let e = SysAllocStringLen(embedded.as_ptr(), 3);
        check(SysStringLen(e) == 3 && e.add(2).read() == b'b' as u16 && e.add(3).read() == 0,
              b"SysAllocStringLen keeps an embedded NUL", SysStringLen(e) as u64);
        let odd = SysAllocStringByteLen(b"abc".as_ptr(), 3);
        check(SysStringByteLen(odd) == 3 && SysStringLen(odd) == 1 && (odd as *const u8).add(3).read() == 0,
              b"SysAllocStringByteLen: 3 bytes, 1 character", SysStringByteLen(odd) as u64);
        let blank = SysAllocStringLen(core::ptr::null(), 4);
        check(SysStringLen(blank) == 4 && blank.add(4).read() == 0, b"SysAllocStringLen(NULL, 4): room for 4, terminated", 0);
        check(SysAllocString(core::ptr::null()).is_null() && SysStringLen(core::ptr::null_mut()) == 0,
              b"SysAllocString(NULL) is NULL; SysStringLen(NULL) is 0", 0);
        let mut r = SysAllocString(w!("old").as_ptr());
        let ok = SysReAllocString(&mut r, w!("replaced").as_ptr());
        check(ok == 1 && wide_eq(r, w!("replaced")), b"SysReAllocString", ok as u64);
        let ok = SysReAllocStringLen(&mut r, w!("cut here").as_ptr(), 3);
        check(ok == 1 && SysStringLen(r) == 3 && wide_eq(r, w!("cut")), b"SysReAllocStringLen", ok as u64);
        for s in [e, odd, blank, r] {
            SysFreeString(s);
        }
        SysFreeString(core::ptr::null_mut());

        // VARIANTs.
        let mut a = [0xFFFF_FFFF_FFFF_FFFFu64; 3];
        let mut c = [0u64; 3];
        VariantInit(a.as_mut_ptr() as *mut u8);
        VariantInit(c.as_mut_ptr() as *mut u8);
        check(vt(&a) == 0, b"VariantInit: VT_EMPTY", a[0]);
        a[0] = VT_BSTR as u64;
        a[1] = b as u64;
        let hr = VariantCopy(c.as_mut_ptr() as *mut u8, a.as_ptr() as *const u8);
        let copy = c[1] as *mut u16;
        check(hr == 0 && vt(&c) == VT_BSTR && copy != b && wide_eq(copy, text),
              b"VariantCopy of a BSTR copies the string", hr as u64);
        let hr = VariantClear(a.as_mut_ptr() as *mut u8);
        let hr2 = VariantClear(c.as_mut_ptr() as *mut u8);
        check(hr == 0 && hr2 == 0 && vt(&a) == 0 && vt(&c) == 0, b"VariantClear frees each and leaves VT_EMPTY", hr as u64);
        let mut bad = [0x07FFu64, 0, 0];
        let hr = VariantClear(bad.as_mut_ptr() as *mut u8);
        check(hr == 0x8002_0008u32 as i32, b"VariantClear of a type that is not one: DISP_E_BADVARTYPE", hr as u64);

        let mut src = [VT_I4 as u64, 300, 0];
        let mut dst = [0u64; 3];
        let hr = VariantChangeType(dst.as_mut_ptr() as *mut u8, src.as_ptr() as *const u8, 0, VT_UI1);
        check(hr == 0x8002_000Au32 as i32, b"VT_I4 300 to VT_UI1: DISP_E_OVERFLOW", hr as u64);
        src[1] = 200;
        let hr = VariantChangeType(dst.as_mut_ptr() as *mut u8, src.as_ptr() as *const u8, 0, VT_UI1);
        check(hr == 0 && vt(&dst) == VT_UI1 && dst[1] as u8 == 200, b"VT_I4 200 to VT_UI1: 200", dst[1]);
        let hr = VariantChangeType(dst.as_mut_ptr() as *mut u8, src.as_ptr() as *const u8, 0, VT_BOOL);
        check(hr == 0 && vt(&dst) == VT_BOOL && dst[1] as u16 == 0xFFFF, b"VT_I4 200 to VT_BOOL: VARIANT_TRUE", dst[1]);
        let halves = [(2.5f64, 2i32), (3.5, 4), (-2.5, -2), (2.6, 3)];
        let mut all = true;
        for (x, want) in halves {
            let s = [VT_R8 as u64, x.to_bits(), 0];
            let hr = VariantChangeType(dst.as_mut_ptr() as *mut u8, s.as_ptr() as *const u8, 0, VT_I4);
            all &= hr == 0 && dst[1] as u32 as i32 == want;
        }
        check(all, b"VT_R8 to VT_I4 rounds half to even: 2.5, 3.5, -2.5, 2.6 -> 2, 4, -2, 3", dst[1]);
        let s = [VT_BSTR as u64, b as u64, 0];
        let hr = VariantChangeType(dst.as_mut_ptr() as *mut u8, s.as_ptr() as *const u8, 0, VT_I4);
        check(hr == 0x8000_4001u32 as i32, b"VT_BSTR to VT_I4: E_NOTIMPL, not a wrong number", hr as u64);
        let s = [VT_NULL as u64, 0, 0];
        let hr = VariantChangeType(dst.as_mut_ptr() as *mut u8, s.as_ptr() as *const u8, 0, VT_I4);
        check(hr == 0x8002_0005u32 as i32, b"VT_NULL to VT_I4: DISP_E_TYPEMISMATCH", hr as u64);
        SysFreeString(b);

        // SAFEARRAYs.
        let sa = SafeArrayCreateVector(VT_I4, 5, 10);
        let (mut lo, mut hi, mut kind) = (0i32, 0i32, 0u16);
        let ok = !sa.is_null()
            && SafeArrayGetDim(sa) == 1
            && SafeArrayGetElemsize(sa) == 4
            && SafeArrayGetLBound(sa, 1, &mut lo) == 0 && lo == 5
            && SafeArrayGetUBound(sa, 1, &mut hi) == 0 && hi == 14
            && SafeArrayGetVartype(sa, &mut kind) == 0 && kind == VT_I4;
        check(ok, b"SafeArrayCreateVector(VT_I4, 5, 10): one dimension, 5..14, 4-byte VT_I4", hi as u64);
        let hr = SafeArrayGetUBound(sa, 2, &mut hi);
        check(hr == 0x8002_000Bu32 as i32, b"its second dimension: DISP_E_BADINDEX", hr as u64);
        let mut value = 42i32;
        let index = 7i32;
        let hr = SafeArrayPutElement(sa, &index, &mut value as *mut i32 as *mut c_void);
        let mut back = 0i32;
        let hr2 = SafeArrayGetElement(sa, &index, &mut back as *mut i32 as *mut c_void);
        check(hr == 0 && hr2 == 0 && back == 42, b"SafeArrayPutElement then GetElement at [7]: 42", back as u64);
        let outside = 15i32;
        let hr = SafeArrayPutElement(sa, &outside, &mut value as *mut i32 as *mut c_void);
        check(hr == 0x8002_000Bu32 as i32, b"PutElement at [15]: DISP_E_BADINDEX", hr as u64);
        let mut data: *mut u8 = core::ptr::null_mut();
        let hr = SafeArrayAccessData(sa, &mut data);
        check(hr == 0 && (data as *const i32).add(2).read() == 42, b"SafeArrayAccessData: element 7 is the third", hr as u64);
        let hr = SafeArrayDestroy(sa);
        check(hr == 0x8002_000Du32 as i32, b"destroying it while locked: DISP_E_ARRAYISLOCKED", hr as u64);
        let hr = SafeArrayUnaccessData(sa);
        let hr2 = SafeArrayUnaccessData(sa);
        check(hr == 0 && hr2 == 0x8000_FFFFu32 as i32, b"SafeArrayUnaccessData, and once too often: E_UNEXPECTED", hr2 as u64);
        let hr = SafeArrayLock(sa);
        let hr2 = SafeArrayUnlock(sa);
        check(hr == 0 && hr2 == 0, b"SafeArrayLock and SafeArrayUnlock", hr as u64);
        check(SafeArrayDestroy(sa) == 0, b"SafeArrayDestroy", 0);

        // Two dimensions of BSTRs, leftmost 3 from 0, rightmost 2 from 1.
        let bounds = [3u32, 0, 2, 1];
        let grid = SafeArrayCreate(VT_BSTR, 2, bounds.as_ptr());
        let (mut l1, mut u2) = (9i32, 0i32);
        let ok = !grid.is_null()
            && SafeArrayGetLBound(grid, 1, &mut l1) == 0 && l1 == 0
            && SafeArrayGetUBound(grid, 2, &mut u2) == 0 && u2 == 2
            && SafeArrayGetVartype(grid, &mut kind) == 0 && kind == VT_BSTR;
        check(ok, b"SafeArrayCreate(VT_BSTR, 3x2): bounds 0..2 and 1..2", u2 as u64);
        // rgIndices: rightmost dimension first.
        let at = [2i32, 1];
        let s = SysAllocString(w!("cell").as_ptr());
        let hr = SafeArrayPutElement(grid, at.as_ptr(), s as *mut c_void);
        let mut got: *mut u16 = core::ptr::null_mut();
        let hr2 = SafeArrayGetElement(grid, at.as_ptr(), &mut got as *mut *mut u16 as *mut c_void);
        check(hr == 0 && hr2 == 0 && got != s && wide_eq(got, w!("cell")),
              b"a BSTR put into [1][2] comes back as a copy", hr as u64);
        let mut twin: *mut c_void = core::ptr::null_mut();
        let hr = SafeArrayCopy(grid, &mut twin);
        let mut again: *mut u16 = core::ptr::null_mut();
        let hr2 = SafeArrayGetElement(twin, at.as_ptr(), &mut again as *mut *mut u16 as *mut c_void);
        check(hr == 0 && hr2 == 0 && wide_eq(again, w!("cell")), b"SafeArrayCopy copies the strings in it", hr as u64);
        for x in [s, got, again] {
            SysFreeString(x);
        }
        check(SafeArrayDestroy(grid) == 0 && SafeArrayDestroy(twin) == 0, b"both destroyed, strings and all", 0);
    }
}

#[inline(never)]
unsafe fn crypt32() {
    say(b"crypt32\n");
    unsafe {
        const E_INVALIDARG: u32 = 0x8007_0057;
        // Real stores now (userland/crypt32; HTTPSTEST holds the chains
        // and the policy to Windows' answers). What is checked here is
        // the shape: a memory store and the machine's ROOT open and close.
        let s = CertOpenStore(2 as *const u8, 0, 0, 0, core::ptr::null());
        check(!s.is_null() && CertCloseStore(s, 0) == 1, b"CertOpenStore(memory): a store, and it closes", 0);
        let s = CertOpenStore(10 as *const u8, 0, 0, 0x2_0000, w!("ROOT").as_ptr() as *const c_void);
        check(!s.is_null() && CertCloseStore(s, 0) == 1, b"CertOpenStore(system, \"ROOT\"): the machine's roots, read-only", 0);
        SetLastError(0);
        let s = CertOpenStore(3 as *const u8, 0, 0, 0, core::ptr::null());
        let (e, got) = error_is(50);
        check(s.is_null() && e, b"CertOpenStore(file): NULL, ERROR_NOT_SUPPORTED", got);
        let mut context: *mut c_void = BOGUS;
        let der = [0x30u8, 0x03, 0x02, 0x01, 0x00];
        SetLastError(0);
        let r = CertAddEncodedCertificateToStore(BOGUS, 1, der.as_ptr(), 5, 4, &mut context);
        let (e, got) = error_is(E_INVALIDARG);
        check(r == 0 && e && context.is_null(), b"CertAddEncodedCertificateToStore to something not a store: FALSE, E_INVALIDARG", got);
        let mut chain: *const c_void = BOGUS;
        SetLastError(0);
        let r = CertGetCertificateChain(core::ptr::null_mut(), BOGUS, core::ptr::null(), core::ptr::null_mut(),
                                        core::ptr::null(), 0, core::ptr::null_mut(), &mut chain);
        let (e, got) = error_is(E_INVALIDARG);
        check(r == 0 && e && chain.is_null(), b"CertGetCertificateChain: FALSE, E_INVALIDARG, no chain", got);
        // CERT_CHAIN_POLICY_STATUS, its error left at "fine" by the caller.
        let mut status = [24u32, 0, 7, 7, 0, 0];
        SetLastError(0);
        let r = CertVerifyCertificateChainPolicy(4 as *const u8, BOGUS, core::ptr::null(), status.as_mut_ptr());
        let (e, got) = error_is(E_INVALIDARG);
        check(r == 0 && e && status[1] == 0x800B_010A && status[2] == u32::MAX && status[3] == u32::MAX,
              b"CertVerifyCertificateChainPolicy: FALSE, and the status says CERT_E_CHAINING", status[1] as u64 | got << 32);
        CertFreeCertificateChain(core::ptr::null());
        check(CertFreeCertificateContext(core::ptr::null()) == 1, b"CertFreeCertificateContext: TRUE", 0);
        check(CertCloseStore(core::ptr::null_mut(), 0) == 1, b"CertCloseStore(NULL): TRUE", 0);
        SetLastError(0);
        let r = CertCloseStore(BOGUS, 0);
        let (e, got) = error_is(E_INVALIDARG);
        check(r == 0 && e, b"CertCloseStore of a store never opened: FALSE, E_INVALIDARG", got);
        let mut length = 99u32;
        SetLastError(0);
        let r = CryptEncodeObject(1, 7 as *const u8, BOGUS, core::ptr::null_mut(), &mut length);
        let (e, got) = error_is(2);
        check(r == 0 && e && length == 0, b"CryptEncodeObject: FALSE, ERROR_FILE_NOT_FOUND, no encoder", got);
    }
}

#[inline(never)]
unsafe fn opengl32() {
    say(b"opengl32\n");
    unsafe {
        SetLastError(0);
        let c = wglCreateContext(BOGUS);
        let (e, got) = error_is(2000);
        check(c.is_null() && e, b"wglCreateContext: NULL, ERROR_INVALID_PIXEL_FORMAT", got);
        check(wglGetCurrentContext().is_null() && wglGetCurrentDC().is_null(), b"no current context, no current DC", 0);
        SetLastError(0);
        let p = wglGetProcAddress(b"glClear\0".as_ptr());
        let (e, got) = error_is(127);
        check(p.is_null() && e, b"wglGetProcAddress: NULL, ERROR_PROC_NOT_FOUND", got);
        check(wglMakeCurrent(core::ptr::null_mut(), core::ptr::null_mut()) == 1, b"wglMakeCurrent(NULL, NULL): TRUE", 0);
        SetLastError(0);
        let r = wglMakeCurrent(BOGUS, BOGUS);
        let (e, got) = error_is(6);
        check(r == 0 && e, b"wglMakeCurrent of a context never made: FALSE, ERROR_INVALID_HANDLE", got);
        SetLastError(0);
        let r = wglDeleteContext(BOGUS);
        let (e, got) = error_is(6);
        check(r == 0 && e, b"wglDeleteContext: FALSE, ERROR_INVALID_HANDLE", got);
    }
}

#[inline(never)]
unsafe fn winhttp() {
    say(b"winhttp\n");
    unsafe {
        let session = WinHttpOpen(w!("dlltest").as_ptr(), 1, core::ptr::null(), core::ptr::null(), 0);
        check(!session.is_null(), b"WinHttpOpen(no proxy) gives a session", 0);
        SetLastError(0);
        let bad = WinHttpOpen(w!("dlltest").as_ptr(), 7, core::ptr::null(), core::ptr::null(), 0);
        let (e, got) = error_is(87);
        check(bad.is_null() && e, b"WinHttpOpen with access type 7: NULL, ERROR_INVALID_PARAMETER", got);
        let mut config = [usize::MAX; 4];
        let r = WinHttpGetIEProxyConfigForCurrentUser(config.as_mut_ptr());
        check(r == 1 && config[0] as u32 == 0 && config[1] == 0 && config[2] == 0 && config[3] == 0,
              b"WinHttpGetIEProxyConfigForCurrentUser: no detection, no script, no proxy", config[0] as u64);
        let mut options = AutoProxyOptions {
            flags: 1, auto_detect_flags: 3, auto_config_url: core::ptr::null(),
            reserved1: core::ptr::null_mut(), reserved2: 0, auto_logon: 1,
        };
        let mut info = [usize::MAX; 3];
        let url = w!("http://example.com/");
        SetLastError(0);
        let r = WinHttpGetProxyForUrl(session, url.as_ptr(), &options, info.as_mut_ptr());
        let (e, got) = error_is(12180);
        check(r == 0 && e && info == [0, 0, 0], b"auto-detect: FALSE, error 12180 - no configuration script found", got);
        options.flags = 2;
        options.auto_config_url = w!("http://wpad/wpad.dat").as_ptr();
        SetLastError(0);
        let r = WinHttpGetProxyForUrl(session, url.as_ptr(), &options, info.as_mut_ptr());
        let (e, got) = error_is(12167);
        check(r == 0 && e, b"a script URL: FALSE, ERROR_WINHTTP_UNABLE_TO_DOWNLOAD_SCRIPT", got);
        SetLastError(0);
        let r = WinHttpGetProxyForUrl(BOGUS, url.as_ptr(), &options, info.as_mut_ptr());
        let (e, got) = error_is(6);
        check(r == 0 && e, b"WinHttpGetProxyForUrl on no session: ERROR_INVALID_HANDLE", got);
        check(WinHttpCloseHandle(session) == 1, b"WinHttpCloseHandle", 0);
        SetLastError(0);
        let r = WinHttpCloseHandle(session);
        let (e, got) = error_is(6);
        check(r == 0 && e, b"closing it twice: FALSE, ERROR_INVALID_HANDLE", got);
    }
}

#[inline(never)]
unsafe fn iphlpapi() {
    say(b"iphlpapi\n");
    unsafe {
        SetLastError(0);
        let h = IcmpCreateFile();
        let (e, got) = error_is(50);
        check(h == INVALID && e, b"IcmpCreateFile: INVALID_HANDLE_VALUE, ERROR_NOT_SUPPORTED", got);
        let mut replies = [0u8; 64];
        SetLastError(0);
        let n = IcmpSendEcho(h, 0x0100_007F, b"ping".as_ptr() as *const c_void, 4, core::ptr::null(),
                             replies.as_mut_ptr() as *mut c_void, 64, 100);
        let (e, got) = error_is(6);
        check(n == 0 && e, b"IcmpSendEcho: 0 replies, ERROR_INVALID_HANDLE", got);
        SetLastError(0);
        let r = IcmpCloseHandle(h);
        let (e, got) = error_is(6);
        check(r == 0 && e, b"IcmpCloseHandle: FALSE, ERROR_INVALID_HANDLE", got);
        check(if_nametoindex(b"nothing_1\0".as_ptr()) == 0, b"if_nametoindex: 0, no interface by that name", 0);
    }
}

#[inline(never)]
unsafe fn dwmapi() {
    say(b"dwmapi\n");
    unsafe {
        const E_HANDLE: i32 = 0x8007_0006u32 as i32;
        let mut rect = [0i32; 4];
        let r = DwmGetWindowAttribute(BOGUS, 9, rect.as_mut_ptr() as *mut c_void, 16);
        check(r == E_HANDLE, b"DwmGetWindowAttribute on no window: E_HANDLE", r as u64);
        let dark = 1u32;
        let r = DwmSetWindowAttribute(BOGUS, 20, &dark as *const u32 as *const c_void, 4);
        check(r == E_HANDLE, b"DwmSetWindowAttribute on no window: E_HANDLE", r as u64);
        let mut result = 77isize;
        let r = DwmDefWindowProc(BOGUS, 0x84, 0, 0, &mut result);
        check(r == 0 && result == 77, b"DwmDefWindowProc: no message is the compositor's, and the result is left alone", r as u64);
        // Asked of Windows 11 with windows nobody sees (2026-12-31): no
        // window is an argument it will not have here, where the two
        // calls above say the handle is none.
        const E_INVALIDARG: i32 = 0x8007_0057u32 as i32;
        let r = DwmExtendFrameIntoClientArea(BOGUS, &[0; 4]);
        check(r == E_INVALIDARG, b"DwmExtendFrameIntoClientArea on no window: E_INVALIDARG", r as u64);
        let mut on = 7i32;
        let r = DwmIsCompositionEnabled(&mut on);
        check(r == 0 && on == 1, b"DwmIsCompositionEnabled: S_OK, and it is", on as u64);
        let r = DwmIsCompositionEnabled(core::ptr::null_mut());
        check(r == E_INVALIDARG, b"  with nowhere to say so: E_INVALIDARG", r as u64);
    }
}

#[inline(never)]
unsafe fn shlwapi() {
    say(b"shlwapi\n");
    unsafe {
        let mut out = [0u16; 260];
        // Microsoft's own examples for PathCanonicalize, then the edges.
        let cases: [(&[u16], &[u16]); 7] = [
            (w!("A:\\name_1\\.\\name_2\\..\\name_3"), w!("A:\\name_1\\name_3")),
            (w!("A:\\name_1\\..\\name_2\\.\\name_3"), w!("A:\\name_2\\name_3")),
            (w!("A:\\name_1\\name_2\\.\\name_3\\..\\name_4"), w!("A:\\name_1\\name_2\\name_4")),
            (w!("A:\\name_1\\.\\name_2\\.\\name_3\\..\\name_4\\.."), w!("A:\\name_1\\name_2")),
            (w!("C:\\..\\.."), w!("C:\\")),
            (w!("C:\\games\\mnm\\"), w!("C:\\games\\mnm\\")),
            (w!(""), w!("\\")),
        ];
        let mut all = true;
        for (from, want) in cases {
            let r = PathCanonicalizeW(out.as_mut_ptr(), from.as_ptr());
            all &= r == 1 && wide_eq(out.as_ptr(), want);
        }
        check(all, b"PathCanonicalizeW: Microsoft's four examples, a root, a trailing slash, empty", 0);
        SetLastError(0);
        let r = PathCanonicalizeW(out.as_mut_ptr(), core::ptr::null());
        let (e, got) = error_is(87);
        check(r == 0 && e, b"PathCanonicalizeW(NULL): FALSE, ERROR_INVALID_PARAMETER", got);

        const HKCU: usize = 0x8000_0001;
        let mut key = 0usize;
        let mut how = 0u32;
        let made = RegCreateKeyExW(HKCU, w!("Software\\Muninn\\DllTest\\a\\b").as_ptr(), 0, core::ptr::null_mut(),
                                   0, 0xF003F, core::ptr::null_mut(), &mut key, &mut how);
        let value = 7u32;
        RegSetValueExW(key, w!("v").as_ptr(), 0, 4, &value as *const u32 as *const u8, 4);
        RegCloseKey(key);
        let mut sibling = 0usize;
        RegCreateKeyExW(HKCU, w!("Software\\Muninn\\DllTest\\c").as_ptr(), 0, core::ptr::null_mut(),
                        0, 0xF003F, core::ptr::null_mut(), &mut sibling, &mut how);
        RegCloseKey(sibling);
        let r = SHDeleteKeyW(HKCU, w!("Software\\Muninn\\DllTest").as_ptr());
        let mut probe = 0usize;
        let gone = RegOpenKeyExW(HKCU, w!("Software\\Muninn\\DllTest").as_ptr(), 0, 0x20019, &mut probe);
        check(made == 0 && r == 0 && gone == 2, b"SHDeleteKeyW deletes a key with a tree under it", r as u64 | (gone as u64) << 32);
        let r = SHDeleteKeyW(HKCU, w!("Software\\Muninn\\DllTest").as_ptr());
        check(r == 2, b"SHDeleteKeyW of a key that is not there: ERROR_FILE_NOT_FOUND", r as u64);
        let r = SHDeleteKeyW(HKCU, w!("").as_ptr());
        check(r == 5, b"SHDeleteKeyW of a root itself: ERROR_ACCESS_DENIED", r as u64);
    }
}

#[inline(never)]
unsafe fn bcrypt() {
    say(b"bcrypt\n");
    unsafe {
        const SYSTEM_RNG: u32 = 2;
        let mut a = [0u8; 64];
        let mut b = [0u8; 64];
        // Whether this processor has a generator at all. QEMU's default
        // model does not; the laptop does. Without one the only right
        // answer is a failure.
        let rdrand = core::arch::x86_64::__cpuid_count(1, 0).ecx & (1 << 30) != 0;
        let rdseed = core::arch::x86_64::__cpuid_count(7, 0).ebx & (1 << 18) != 0;
        if !rdrand && !rdseed {
            say(b"  (this processor has neither RDRAND nor RDSEED)\n");
            a = [0xAA; 64];
            let r = BCryptGenRandom(core::ptr::null_mut(), a.as_mut_ptr(), 64, SYSTEM_RNG);
            check(r == 0xC000_0001u32 as i32 && a.iter().all(|&x| x == 0),
                  b"with no hardware generator: STATUS_UNSUCCESSFUL and the buffer zeroed, not weak bytes", r as u64);
        } else {
            let r1 = BCryptGenRandom(core::ptr::null_mut(), a.as_mut_ptr(), 64, SYSTEM_RNG);
            let r2 = BCryptGenRandom(core::ptr::null_mut(), b.as_mut_ptr(), 64, SYSTEM_RNG);
            check(r1 == 0 && r2 == 0, b"BCryptGenRandom with the system generator: STATUS_SUCCESS", r1 as u64);
            check(a != b && a.iter().any(|&x| x != a[0]), b"two draws differ, and neither is one byte repeated", 0);
            // A static rather than a local: a 4 KiB frame needs the stack
            // probe `__chkstk`, which nothing here provides.
            static mut BIG: [u8; 4096] = [0; 4096];
            let big = &mut *core::ptr::addr_of_mut!(BIG);
            BCryptGenRandom(core::ptr::null_mut(), big.as_mut_ptr(), 4096, SYSTEM_RNG);
            let mut seen = [false; 256];
            let mut ones = 0u32;
            for &x in big.iter() {
                seen[x as usize] = true;
                ones += x.count_ones();
            }
            let distinct = seen.iter().filter(|&&s| s).count();
            // 32768 bits; a fair source lands within 47-53% ones with
            // overwhelming probability, and 4096 bytes miss a byte value
            // essentially never.
            check(distinct >= 250 && ones > 15_400 && ones < 17_400,
                  b"4096 bytes: every byte value turns up, about half the bits set", ones as u64 | (distinct as u64) << 32);
        }
        let mut c = [0u8; 8];
        let r = BCryptGenRandom(core::ptr::null_mut(), c.as_mut_ptr(), 8, 0);
        check(r == 0xC000_0008u32 as i32, b"no algorithm and no system flag: STATUS_INVALID_HANDLE", r as u64);
        let r = BCryptGenRandom(BOGUS, c.as_mut_ptr(), 8, SYSTEM_RNG);
        check(r == 0xC000_000Du32 as i32, b"an algorithm and the system flag: STATUS_INVALID_PARAMETER", r as u64);
        let r = BCryptGenRandom(BOGUS, c.as_mut_ptr(), 8, 0);
        check(r == 0xC000_0008u32 as i32, b"an algorithm handle never opened: STATUS_INVALID_HANDLE", r as u64);
        let r = BCryptGenRandom(core::ptr::null_mut(), c.as_mut_ptr(), 8, SYSTEM_RNG | 0x10);
        check(r == 0xC000_000Du32 as i32, b"an unknown flag: STATUS_INVALID_PARAMETER", r as u64);
        let r = BCryptGenRandom(core::ptr::null_mut(), core::ptr::null_mut(), 8, SYSTEM_RNG);
        check(r == 0xC000_000Du32 as i32, b"a NULL buffer: STATUS_INVALID_PARAMETER", r as u64);
        let r = BCryptGenRandom(core::ptr::null_mut(), core::ptr::null_mut(), 0, SYSTEM_RNG);
        check(r == 0, b"zero bytes: STATUS_SUCCESS", r as u64);
    }
}

#[inline(never)]
unsafe fn shcore() {
    say(b"shcore (as api-ms-win-shcore-scaling-l1-1-1)\n");
    unsafe {
        let monitor = MonitorFromPoint(0, 1);
        let (mut x, mut y) = (0u32, 0u32);
        let r = GetDpiForMonitor(monitor, 0, &mut x, &mut y);
        check(r == 0 && x == 96 && y == 96, b"GetDpiForMonitor(effective): 96 by 96, unscaled", x as u64);
        let r = GetDpiForMonitor(monitor, 2, &mut x, &mut y);
        check(r == 0x8000_4001u32 as i32, b"GetDpiForMonitor(raw): E_NOTIMPL, the panel's size is not known", r as u64);
        let r = GetDpiForMonitor(monitor, 3, &mut x, &mut y);
        let r2 = GetDpiForMonitor(core::ptr::null_mut(), 0, &mut x, &mut y);
        check(r == 0x8007_0057u32 as i32 && r2 == r, b"a bad type, and no monitor: E_INVALIDARG", r2 as u64);
        let shcore = GetModuleHandleA(b"shcore.dll\0".as_ptr());
        let by_set = LoadLibraryA(b"api-ms-win-shcore-scaling-l1-1-1.dll\0".as_ptr());
        check(!shcore.is_null() && by_set == shcore, b"the API set's name loads shcore.dll", by_set as u64);
    }
}

#[inline(never)]
unsafe fn secur32() {
    say(b"secur32\n");
    unsafe {
        let table = InitSecurityInterfaceW();
        check(!table.is_null() && *table as u32 == 4, b"InitSecurityInterfaceW: a version 4 table", 0);
        if table.is_null() {
            return;
        }
        let entry = |i: usize| *table.add(1 + i);
        let enumerate: extern "system" fn(*mut u32, *mut *mut c_void) -> i32 = core::mem::transmute(entry(0));
        let mut count = 9u32;
        let mut list: *mut c_void = BOGUS;
        let r = enumerate(&mut count, &mut list);
        check(r == 0 && count == 0 && list.is_null(), b"EnumerateSecurityPackagesW: no packages", r as u64);
        let query: extern "system" fn(*const u16, *mut *mut c_void) -> i32 = core::mem::transmute(entry(16));
        let mut info: *mut c_void = BOGUS;
        let r = query(w!("NTLM").as_ptr(), &mut info);
        check(r == 0x8009_0305u32 as i32 && info.is_null(), b"QuerySecurityPackageInfoW(\"NTLM\"): SEC_E_SECPKG_NOT_FOUND", r as u64);
        let acquire: extern "system" fn() -> i32 = core::mem::transmute(entry(2));
        let r = acquire();
        check(r == 0x8009_0305u32 as i32, b"AcquireCredentialsHandleW: SEC_E_SECPKG_NOT_FOUND", r as u64);
        let free: extern "system" fn(*mut c_void) -> i32 = core::mem::transmute(entry(15));
        check(free(core::ptr::null_mut()) == 0 && entry(4) == 0, b"FreeContextBuffer: SEC_E_OK; reserved slots NULL", 0);
    }
}

/// FORWARDS.DLL's exports, each another library's function
/// (userland/forwards/build.rs).
#[inline(never)]
unsafe fn forwarded() {
    say(b"exports that are another library's\n");
    unsafe {
        let own = LoadLibraryA(b"forwards.dll\0".as_ptr());
        let direct = GetProcAddress(GetModuleHandleA(b"kernel32.dll\0".as_ptr()), b"GetTickCount64\0".as_ptr());
        let of = |name: &[u8]| GetProcAddress(own, name.as_ptr());
        let got = of(b"ForwardedTick\0");
        check(!direct.is_null() && got == direct, b"GetProcAddress of one kernel32 has", got as u64);
        let got = of(b"ForwardedTwice\0");
        check(got == direct, b"of one that is passed on twice", got as u64);
        let got = of(b"ForwardedNumber\0");
        let by_number = GetProcAddress(GetModuleHandleA(b"oleaut32.dll\0".as_ptr()), 2 as *const u8);
        check(!got.is_null() && got == by_number, b"of one that is passed on by number", got as u64);
        let before = GetModuleHandleA(b"winusb.dll\0".as_ptr());
        let got = of(b"ForwardedLate\0");
        let after = GetModuleHandleA(b"winusb.dll\0".as_ptr());
        check(before.is_null() && !after.is_null() && !got.is_null()
              && got == GetProcAddress(after, b"WinUsb_Free\0".as_ptr()), b"one that is not loaded yet is, then", got as u64);
        let got = of(b"ForwardedNowhere\0");
        check(got.is_null() && GetLastError() == 127, b"one that is nowhere: ERROR_PROC_NOT_FOUND", GetLastError() as u64);
    }
}

#[inline(never)]
unsafe fn combase() {
    say(b"combase (as the WinRT API sets)\n");
    unsafe {
        let text = w!("Muninn");
        let mut h: Handle = BOGUS;
        let r = WindowsCreateString(text.as_ptr(), 6, &mut h);
        let mut n = 0u32;
        let raw = WindowsGetStringRawBuffer(h, &mut n);
        check(r == 0 && !h.is_null() && n == 6 && raw != text.as_ptr() && wide_eq(raw, text),
              b"WindowsCreateString: a copy, 6 characters, terminated", n as u64);
        let mut d: Handle = core::ptr::null_mut();
        let r = WindowsDuplicateString(h, &mut d);
        check(r == 0 && d == h, b"WindowsDuplicateString of a heap string: the same string, referenced", r as u64);
        check(WindowsDeleteString(h) == 0 && wide_eq(WindowsGetStringRawBuffer(d, &mut n), text),
              b"one delete leaves the other reference good", 0);
        check(WindowsDeleteString(d) == 0, b"WindowsDeleteString", 0);
        let mut e: Handle = BOGUS;
        let r = WindowsCreateString(text.as_ptr(), 0, &mut e);
        let empty = WindowsGetStringRawBuffer(core::ptr::null_mut(), &mut n);
        check(r == 0 && e.is_null() && n == 0 && *empty == 0, b"the empty string is NULL, and reads as \"\"", r as u64);
        let r = WindowsCreateString(core::ptr::null(), 3, &mut e);
        let r2 = WindowsCreateString(text.as_ptr(), 6, core::ptr::null_mut());
        check(r == 0x8000_4003u32 as i32 && r2 == 0x8007_0057u32 as i32,
              b"NULL characters: E_POINTER; no out-pointer: E_INVALIDARG", r as u64);
        let mut header = [0u64; 3];
        let mut reference: Handle = core::ptr::null_mut();
        let r = WindowsCreateStringReference(text.as_ptr(), 6, header.as_mut_ptr(), &mut reference);
        let raw = WindowsGetStringRawBuffer(reference, &mut n);
        check(r == 0 && reference == header.as_mut_ptr() as Handle && raw == text.as_ptr() && n == 6,
              b"WindowsCreateStringReference: the caller's header and characters", r as u64);
        let r = WindowsCreateStringReference(text.as_ptr(), 3, header.as_mut_ptr(), &mut e);
        check(r == 0x8007_0057u32 as i32, b"a reference not terminated at its length: E_INVALIDARG", r as u64);
        let r = WindowsCreateStringReference(text.as_ptr(), 6, header.as_mut_ptr(), &mut reference);
        let r2 = WindowsDuplicateString(reference, &mut d);
        let raw = WindowsGetStringRawBuffer(d, &mut n);
        check(r == 0 && r2 == 0 && d != reference && raw != text.as_ptr() && wide_eq(raw, text),
              b"duplicating a reference copies it to the heap", r2 as u64);
        WindowsDeleteString(d);
        check(WindowsDeleteString(reference) == 0, b"deleting a reference frees nothing and succeeds", 0);

        let (mut x, mut y, mut z) = (BOGUS, BOGUS, BOGUS);
        WindowsCreateString(w!("abc").as_ptr(), 3, &mut x);
        WindowsCreateString(w!("abd").as_ptr(), 3, &mut y);
        WindowsCreateString(w!("abcd").as_ptr(), 4, &mut z);
        let mut order = [9i32; 4];
        WindowsCompareStringOrdinal(x, y, &mut order[0]);
        WindowsCompareStringOrdinal(x, x, &mut order[1]);
        WindowsCompareStringOrdinal(z, x, &mut order[2]);
        WindowsCompareStringOrdinal(core::ptr::null_mut(), x, &mut order[3]);
        check(order == [-1, 0, 1, -1], b"WindowsCompareStringOrdinal: abc<abd, abc=abc, abcd>abc, \"\"<abc", order[0] as u64);

        let r = [RoInitialize(1), RoInitialize(1), RoInitialize(0)];
        check(r == [0, 1, 0x8001_0106u32 as i32], b"RoInitialize: S_OK, then S_FALSE, then RPC_E_CHANGED_MODE", r[2] as u64);
        RoUninitialize();
        RoUninitialize();
        let r = RoInitialize(0);
        RoUninitialize();
        let r2 = RoInitialize(5);
        check(r == 0 && r2 == 0x8007_0057u32 as i32, b"after two RoUninitialize the other kind is S_OK; kind 5 E_INVALIDARG", r as u64);
        RoInitialize(1);
        let mut class: Handle = core::ptr::null_mut();
        let name = w!("Windows.Gaming.Input.Gamepad");
        WindowsCreateString(name.as_ptr(), (name.len() - 1) as u32, &mut class);
        let iid = [0u8; 16];
        let mut factory: *mut c_void = BOGUS;
        let r = RoGetActivationFactory(class, iid.as_ptr(), &mut factory);
        let mut instance: *mut c_void = BOGUS;
        let r2 = RoActivateInstance(class, &mut instance);
        check(r == 0x8004_0154u32 as i32 && r2 == r && factory.is_null() && instance.is_null(),
              b"activating Windows.Gaming.Input.Gamepad: REGDB_E_CLASSNOTREG", r as u64);
        RoUninitialize();
        for s in [x, y, z, class] {
            WindowsDeleteString(s);
        }
        let mut info: *mut c_void = BOGUS;
        let r = GetRestrictedErrorInfo(&mut info);
        check(r == 1 && info.is_null() && RoSetErrorReportingFlags(1) == 0,
              b"GetRestrictedErrorInfo: S_FALSE, none; RoSetErrorReportingFlags: S_OK", r as u64);

        let combase = GetModuleHandleA(b"combase.dll\0".as_ptr());
        let by_set = GetModuleHandleA(b"api-ms-win-core-winrt-string-l1-1-0.dll\0".as_ptr());
        let direct = GetProcAddress(combase, b"WindowsCreateString\0".as_ptr());
        let through = GetProcAddress(by_set, b"WindowsCreateString\0".as_ptr());
        check(!combase.is_null() && by_set == combase && !direct.is_null() && through == direct,
              b"the API set's name is combase.dll, to GetModuleHandle and GetProcAddress", by_set as u64);
    }
}

#[unsafe(no_mangle)]
pub extern "win64" fn start() -> ! {
    say(b"dlltest: the libraries added for Unity's player\n");
    unsafe {
        winmm();
        hid();
        uia();
        oleaut32();
        crypt32();
        opengl32();
        winhttp();
        iphlpapi();
        dwmapi();
        shlwapi();
        bcrypt();
        shcore();
        secur32();
        combase();
        chromium::run();
        forwarded();
        let checks = CHECKS;
        if FIRST_FAILED == 0 {
            say(b"dlltest: all ");
            let mut digits = [0u8; 10];
            let mut n = checks;
            let mut at = digits.len();
            loop {
                at -= 1;
                digits[at] = b'0' + (n % 10) as u8;
                n /= 10;
                if n == 0 {
                    break;
                }
            }
            say(&digits[at..]);
            say(b" checks passed\n");
            ExitProcess(0);
        }
        say(b"dlltest: a check failed - its FAIL line says which\n");
        ExitProcess(100 + FIRST_FAILED.min(150));
    }
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    unsafe { ExitProcess(99) }
}
