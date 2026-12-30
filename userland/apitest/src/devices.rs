//! The small libraries Chromium delay-loads for hardware and services:
//! userenv, powrprof, wtsapi32, cfgmgr32, urlmon, dhcpcsvc, tbs, ncrypt,
//! winusb, bthprops.cpl, pdh - and propsys, which is neither.
//!
//! What does not depend on the machine is held to Windows 11's answers.
//! What does - is there a radio, a TPM - holds on either: the thing, or
//! the documented word for its not being there. This group runs on Windows
//! as well (`apitest only devices nowrite`) and changes nothing there.

use core::ffi::c_void;
use core::mem::transmute;
use core::ptr::null_mut;

use crate::common::{Guid, IID_IUNKNOWN, add_ref, guid, release, slot};
use crate::shell::Pointer;
use crate::{check, check_val, last_error, section, set_last_error, w, wide_eq};

#[link(name = "userenv", kind = "raw-dylib")]
unsafe extern "system" {
    fn CreateEnvironmentBlock(out: *mut *mut u16, token: Pointer, inherit: i32) -> i32;
    fn DestroyEnvironmentBlock(block: *mut u16) -> i32;
    fn DeriveAppContainerSidFromAppContainerName(name: *const u16, out: *mut *mut u8) -> u32;
    fn RegisterGPNotification(event: Pointer, machine: i32) -> i32;
    fn UnregisterGPNotification(event: Pointer) -> i32;
    fn EnterCriticalPolicySection(machine: i32) -> Pointer;
    fn LeaveCriticalPolicySection(section: Pointer) -> i32;
    fn GetProfileType(flags: *mut u32) -> i32;
}
#[link(name = "advapi32", kind = "raw-dylib")]
unsafe extern "system" {
    fn ConvertSidToStringSidW(sid: *const u8, out: *mut *mut u16) -> i32;
    fn FreeSid(sid: *mut u8) -> Pointer;
}
#[link(name = "powrprof", kind = "raw-dylib")]
unsafe extern "system" {
    fn CallNtPowerInformation(level: u32, input: Pointer, size: u32, output: *mut u32, room: u32) -> u32;
    fn PowerDeterminePlatformRoleEx(version: u32) -> u32;
}
#[link(name = "wtsapi32", kind = "raw-dylib")]
unsafe extern "system" {
    fn WTSQuerySessionInformationW(server: Pointer, session: u32, class: u32, out: *mut *mut u32, size: *mut u32) -> i32;
    fn WTSFreeMemory(at: Pointer);
    fn WTSRegisterSessionNotification(window: Pointer, flags: u32) -> i32;
    fn WTSUnRegisterSessionNotification(window: Pointer) -> i32;
}
#[link(name = "cfgmgr32", kind = "raw-dylib")]
unsafe extern "system" {
    fn CM_Locate_DevNodeW(out: *mut u32, id: *const u16, flags: u32) -> u32;
    fn CM_Get_Parent(out: *mut u32, node: u32, flags: u32) -> u32;
    fn CM_Get_DevNode_PropertyW(node: u32, key: *const Key, kind: *mut u32, out: *mut u8, size: *mut u32, flags: u32) -> u32;
}
#[link(name = "urlmon", kind = "raw-dylib")]
unsafe extern "system" {
    fn CoInternetCreateSecurityManager(provider: Pointer, out: *mut Pointer, reserved: u32) -> u32;
}
#[link(name = "dhcpcsvc", kind = "raw-dylib")]
unsafe extern "system" {
    fn DhcpCApiInitialize(version: *mut u32) -> u32;
}
#[link(name = "netapi32", kind = "raw-dylib")]
unsafe extern "system" {
    fn NetGetJoinInformation(server: *const u16, name: *mut *mut u16, status: *mut u32) -> u32;
    fn NetApiBufferFree(buffer: *mut u8) -> u32;
    fn DsRoleGetPrimaryDomainInformation(server: *const u16, level: u32, buffer: *mut *mut u8) -> u32;
    fn DsRoleFreeMemory(buffer: *mut u8);
    fn NetGetAadJoinInformation(tenant: *const u16, info: *mut *mut u8) -> i32;
    fn NetFreeAadJoinInformation(info: *mut u8);
    fn NetUserGetInfo(server: *const u16, user: *const u16, level: u32, buffer: *mut *mut u8) -> u32;
}
#[link(name = "wevtapi", kind = "raw-dylib")]
unsafe extern "system" {
    fn EvtQuery(session: Pointer, path: *const u16, query: *const u16, flags: u32) -> Pointer;
    fn EvtNext(results: Pointer, room: u32, events: *mut Pointer, timeout: u32, flags: u32, returned: *mut u32) -> i32;
    fn EvtClose(object: Pointer) -> i32;
}
#[link(name = "wintrust", kind = "raw-dylib")]
unsafe extern "system" {
    fn WinVerifyTrust(window: Pointer, action: *const [u32; 4], data: *mut [u64; 12]) -> i32;
}
#[link(name = "tbs", kind = "raw-dylib")]
unsafe extern "system" {
    fn Tbsi_GetDeviceInfo(size: u32, info: *mut u32) -> u32;
}
#[link(name = "ncrypt", kind = "raw-dylib")]
unsafe extern "system" {
    fn NCryptOpenStorageProvider(out: *mut usize, name: *const u16, flags: u32) -> u32;
    fn NCryptFreeObject(object: usize) -> u32;
}
#[link(name = "winusb", kind = "raw-dylib")]
unsafe extern "system" {
    fn WinUsb_Initialize(device: Pointer, out: *mut Pointer) -> i32;
    fn WinUsb_ResetPipe(interface: Pointer, pipe: u8) -> i32;
}
#[link(name = "bthprops.cpl", kind = "raw-dylib", modifiers = "+verbatim")]
unsafe extern "system" {
    fn BluetoothFindFirstRadio(parameters: *const u32, radio: *mut Pointer) -> Pointer;
    fn BluetoothFindRadioClose(find: Pointer) -> i32;
    fn BluetoothSdpGetAttributeValue(record: *const u8, size: u32, attribute: u16, out: *mut Element) -> u32;
    fn BluetoothSdpGetContainerElementData(from: *const u8, size: u32, place: *mut Pointer, out: *mut Element) -> u32;
}
#[link(name = "pdh", kind = "raw-dylib")]
unsafe extern "system" {
    fn PdhOpenQueryW(source: *const u16, user: usize, out: *mut Pointer) -> u32;
    fn PdhCloseQuery(query: Pointer) -> u32;
    fn PdhAddEnglishCounterW(query: Pointer, path: *const u16, user: usize, out: *mut Pointer) -> u32;
    fn PdhCollectQueryData(query: Pointer) -> u32;
}
#[link(name = "propsys", kind = "raw-dylib")]
unsafe extern "system" {
    fn PSCreateMemoryPropertyStore(iid: *const Guid, out: *mut Pointer) -> u32;
    fn VariantCompare(a: *const Variant, b: *const Variant) -> i32;
}
#[link(name = "oleaut32", kind = "raw-dylib")]
unsafe extern "system" {
    #[link_ordinal(4)]
    fn SysAllocStringLen(text: *const u16, length: u32) -> *mut u16;
    #[link_ordinal(6)]
    fn SysFreeString(text: *mut u16);
}
#[link(name = "user32", kind = "raw-dylib")]
unsafe extern "system" {
    fn GetDesktopWindow() -> Pointer;
}
#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn LocalFree(at: Pointer) -> Pointer;
    fn CloseHandle(handle: Pointer) -> i32;
    fn GetSystemInfo(out: *mut [u32; 12]);
    fn GetCurrentProcessId() -> u32;
    fn ProcessIdToSessionId(process: u32, session: *mut u32) -> i32;
}

/// SDP_ELEMENT_DATA.
#[repr(C)]
#[derive(Clone, Copy)]
struct Element {
    kind: u32,
    specific: u32,
    value: u64,
    length: u64,
}

/// PROPERTYKEY / DEVPROPKEY.
#[repr(C)]
struct Key {
    format: Guid,
    id: u32,
}

/// VARIANT, or PROPVARIANT.
#[repr(C)]
#[derive(Clone, Copy)]
struct Variant {
    kind: u64,
    value: u64,
    more: u64,
}

const NULL: Pointer = core::ptr::null_mut();
const ERROR_INVALID_HANDLE: u32 = 6;
const ERROR_INVALID_PARAMETER: u32 = 87;

fn environment() {
    unsafe {
        let mut block = 5 as *mut u16;
        if check(CreateEnvironmentBlock(&mut block, NULL, 0) != 0, b"CreateEnvironmentBlock: the system's") {
            // Every line, whether it is `name=`, and the names in order.
            let named = |line: *const u16, name: &str| {
                name.bytes().enumerate().all(|(i, b)| (*line.add(i) as u8).eq_ignore_ascii_case(&b))
            };
            let (mut at, mut root, mut path, mut user) = (block as *const u16, false, false, false);
            while at.read_volatile() != 0 {
                root |= named(at, "SystemRoot=");
                path |= named(at, "Path=");
                user |= named(at, "HOMEPATH=");
                while at.read_volatile() != 0 {
                    at = at.add(1);
                }
                at = at.add(1);
            }
            check(root && path && !user, b"with SystemRoot and Path, and nobody's home");
            check(DestroyEnvironmentBlock(block) != 0, b"DestroyEnvironmentBlock");
        }
        block = 5 as *mut u16;
        let refused = CreateEnvironmentBlock(&mut block, 0x1234_5670 as Pointer, 0) == 0;
        check_val(refused && last_error() == ERROR_INVALID_HANDLE && block.is_null(), b"not for a token that is none", last_error() as u64);

        // S-1-15-2- and the start of the SHA-256 of "muninn.test".
        let name = |name: *const u16| {
            let mut sid = core::ptr::null_mut();
            (DeriveAppContainerSidFromAppContainerName(name, &mut sid), sid)
        };
        let (made, sid) = name(w!("Muninn.Test").as_ptr());
        let mut text = core::ptr::null_mut();
        if check(made == 0 && ConvertSidToStringSidW(sid, &mut text) != 0, b"DeriveAppContainerSidFromAppContainerName") {
            check(wide_eq(text, CONTAINER), b"is Windows' SID for the name");
            LocalFree(text as Pointer);
            FreeSid(sid);
        }
        check(name(w!("").as_ptr()).0 == 0x8007_0057, b"no name, no SID");
        check(name(LONG.as_ptr()).0 == 0x8007_0057, b"nor for one over 64 characters");
    }
}

/// 65 characters.
const LONG: &[u16; 66] = &{
    let mut name = [b'a' as u16; 66];
    name[65] = 0;
    name
};

const CONTAINER: &str = "S-1-15-2-3401206747-3010093270-3038398867-3317665732-137618922-3072862734-441961228";

fn power() {
    const PROCESSOR_INFORMATION: u32 = 11;
    unsafe {
        let mut system = [0u32; 12];
        GetSystemInfo(&mut system);
        let count = (system[8] as usize).min(64);
        let mut info = [0u32; 6 * 64];
        let ask = |out: *mut u32, room: usize| CallNtPowerInformation(PROCESSOR_INFORMATION, NULL, 0, out, room as u32);
        let status = ask(info.as_mut_ptr(), count * 24);
        check_val(status == 0, b"CallNtPowerInformation: the processors", status as u64);
        let mhz = info[1];
        let sane = info[..count * 6].chunks(6).enumerate().all(|(i, p)| p[0] == i as u32 && p[1] >= 100 && p[1] <= 10_000);
        check_val(sane, b"each with its number and a speed in MHz", mhz as u64);
        check(ask(info.as_mut_ptr(), count * 24 - 1) == 0xC000_0023, b"STATUS_BUFFER_TOO_SMALL for a byte less");
        check(ask(core::ptr::null_mut(), 0) == 0xC000_000D, b"STATUS_INVALID_PARAMETER for nowhere");
        check(PowerDeterminePlatformRoleEx(2) <= 8, b"PowerDeterminePlatformRoleEx names a role, or none");
    }
}

fn sessions() {
    const WTS_CURRENT_SESSION: u32 = u32::MAX;
    unsafe {
        let mut own = 0;
        ProcessIdToSessionId(GetCurrentProcessId(), &mut own);
        let (mut out, mut size) = (core::ptr::null_mut(), 0);
        let ok = WTSQuerySessionInformationW(NULL, WTS_CURRENT_SESSION, 4, &mut out, &mut size) != 0;
        if check(ok && size == 4 && *out == own, b"WTSQuerySessionInformation: the session's number") {
            WTSFreeMemory(out as Pointer);
        }
        let ok = WTSQuerySessionInformationW(NULL, own, 25, &mut out, &mut size) != 0;
        if check_val(ok && size == 232, b"WTSSessionInfoEx", size as u64) {
            // Level 1; the session, active; and WTS_SESSIONSTATE_UNLOCK or,
            // when nobody is at this machine, _LOCK.
            check(*out == 1 && *out.add(2) == own && *out.add(3) == 0 && *out.add(4) <= 1, b"says which it is, and that it is active");
            WTSFreeMemory(out as Pointer);
        }
        let no = WTSQuerySessionInformationW(NULL, WTS_CURRENT_SESSION, 1000, &mut out, &mut size) == 0;
        check(no && last_error() == ERROR_INVALID_PARAMETER, b"there is no class 1000");
        let no = WTSRegisterSessionNotification(NULL, 0) == 0;
        check(no && last_error() == ERROR_INVALID_PARAMETER, b"WTSRegisterSessionNotification wants a window");
        let desktop = GetDesktopWindow();
        if !desktop.is_null() {
            check(WTSRegisterSessionNotification(desktop, 7) == 0, b"and flags it knows");
        }
        check(WTSUnRegisterSessionNotification(NULL) == 0, b"nothing to unregister");
    }
}

fn devices() {
    unsafe {
        let locate = |id: *const u16, flags: u32| {
            let mut node = 77;
            (CM_Locate_DevNodeW(&mut node, id, flags), node)
        };
        check(locate(core::ptr::null(), 0) == (0, 1), b"CM_Locate_DevNode: the root is node 1");
        check(locate(w!("htree\\root\\0").as_ptr(), 0) == (0, 1), b"by its name too");
        check(locate(w!("MUNINN\\NONE\\0").as_ptr(), 0) == (0x0D, 0), b"CR_NO_SUCH_DEVNODE for a device there is not");
        check(locate(w!("MUNINN").as_ptr(), 0) == (0x1E, 0), b"CR_INVALID_DEVICE_ID for what is no id");
        check(locate(core::ptr::null(), 8).0 == 4, b"CR_INVALID_FLAG");
        let mut parent = 77;
        check(CM_Get_Parent(&mut parent, 1, 0) == 0x0D && parent == 0, b"the root has no parent");
        let key = Key { format: guid(0x1111_1111, 2, 3, [4; 8]), id: 5 };
        let (mut kind, mut size) = (0, 0);
        let no = CM_Get_DevNode_PropertyW(1, &key, &mut kind, core::ptr::null_mut(), &mut size, 0);
        check_val(no == 0x25, b"and not every property: CR_NO_SUCH_VALUE", no as u64);

        let mut version = 0;
        check(DhcpCApiInitialize(&mut version) == 0 && version == 2, b"DhcpCApiInitialize: version 2");

        let mut info = [0u32; 4];
        check(Tbsi_GetDeviceInfo(15, info.as_mut_ptr()) == 0x8028_4002, b"Tbsi_GetDeviceInfo: TBS_E_BAD_PARAMETER");
        let tpm = Tbsi_GetDeviceInfo(16, info.as_mut_ptr());
        check_val(tpm == 0x8028_400F || tpm == 0 && info[0] == 1, b"a TPM, or TBS_E_TPM_NOT_FOUND", tpm as u64);

        let mut provider = 0;
        let no = NCryptOpenStorageProvider(&mut provider, w!("Muninn No Such Provider").as_ptr(), 0);
        check_val(no == 0xC000_0225, b"NCryptOpenStorageProvider: not one there is not", no as u64);
        check(NCryptFreeObject(0) == 0x8009_0026, b"NTE_INVALID_HANDLE");

        let mut usb = 5 as Pointer;
        let no = WinUsb_Initialize(-1isize as Pointer, &mut usb) == 0;
        check(no && last_error() == ERROR_INVALID_HANDLE && usb.is_null(), b"WinUsb_Initialize wants a handle");
        let no = WinUsb_ResetPipe(NULL, 1) == 0;
        check(no && last_error() == ERROR_INVALID_HANDLE, b"and WinUsb_ResetPipe what it gives");

        let mut radio = NULL;
        set_last_error(0);
        let find = BluetoothFindFirstRadio(&4, &mut radio);
        check_val(!find.is_null() || last_error() == 259, b"a Bluetooth radio, or ERROR_NO_MORE_ITEMS", last_error() as u64);
        if !find.is_null() {
            CloseHandle(radio);
            BluetoothFindRadioClose(find);
        }
        let no = BluetoothFindFirstRadio(&5, &mut radio).is_null();
        check(no && last_error() == 1306, b"ERROR_REVISION_MISMATCH for another size");
    }
}

/// A service's record: attribute 1 a sequence of two UUIDs, 0x100 a name,
/// 0x200 a number.
fn records() {
    const RECORD: &[u8] = b"\x35\x1b\x09\x00\x01\x35\x08\x19\x11\x01\x1a\x00\x01\x02\x03\x09\x01\x00\x25\x04name\x09\x02\x00\x09\x12\x34";
    unsafe {
        let mut out = Element { kind: 9, specific: 9, value: 9, length: 9 };
        let at = RECORD.as_ptr();
        let size = RECORD.len() as u32;
        let found = BluetoothSdpGetAttributeValue(at, size, 0x100, &mut out);
        check(found == 0 && out.kind == 4 && out.value == at as u64 + 20 && out.length as u32 == 4, b"BluetoothSdpGetAttributeValue: a string, where it is");
        let found = BluetoothSdpGetAttributeValue(at, size, 0x200, &mut out);
        check(found == 0 && out.kind == 1 && out.specific == 0x110 && out.value as u16 == 0x1234, b"a number, in this machine's order");
        check(BluetoothSdpGetAttributeValue(at, size, 3, &mut out) == 2, b"ERROR_FILE_NOT_FOUND");
        check(BluetoothSdpGetAttributeValue(b"\x35\x05\x09\x00\x03\x25\xFFa".as_ptr(), 8, 3, &mut out) == ERROR_INVALID_PARAMETER, b"a length past the end is refused");
        let found = BluetoothSdpGetAttributeValue(at, size, 1, &mut out);
        if check(found == 0 && out.kind == 6 && out.length as u32 == 10, b"a sequence") {
            let (from, long) = (out.value as *const u8, out.length as u32);
            let mut place = NULL;
            let first = BluetoothSdpGetContainerElementData(from, long, &mut place, &mut out);
            check(first == 0 && out.kind == 3 && out.specific == 0x130 && out.value as u16 == 0x1101, b"BluetoothSdpGetContainerElementData: its first");
            let second = BluetoothSdpGetContainerElementData(from, long, &mut place, &mut out);
            check(second == 0 && out.specific == 0x220 && out.value as u32 == 0x0001_0203, b"its second");
            check(BluetoothSdpGetContainerElementData(from, long, &mut place, &mut out) == 259, b"and no more");
        }
    }
}

fn counters() {
    unsafe {
        let mut query = NULL;
        check(PdhOpenQueryW(core::ptr::null(), 0, core::ptr::null_mut()) == 0xC000_0BBD, b"PdhOpenQuery with nowhere to put it");
        if !check(PdhOpenQueryW(core::ptr::null(), 0, &mut query) == 0, b"PdhOpenQuery") {
            return;
        }
        let mut counter = NULL;
        let mut add = |path: *const u16| PdhAddEnglishCounterW(query, path, 0, &mut counter);
        check(add(w!("\\Muninn No Such Object\\x").as_ptr()) == 0xC000_0BB8, b"PDH_CSTATUS_NO_OBJECT");
        check(add(w!("x").as_ptr()) == 0xC000_0BC0, b"PDH_CSTATUS_BAD_COUNTERNAME");
        check(PdhCollectQueryData(query) == 0x8000_07D5, b"PDH_NO_DATA from an empty query");
        check(PdhCloseQuery(query) == 0 && PdhCloseQuery(query) == 0xC000_0BBC, b"PdhCloseQuery, once");
    }
}

fn zones() {
    unsafe {
        let mut manager = NULL;
        if !check(CoInternetCreateSecurityManager(NULL, &mut manager, 0) == 0, b"CoInternetCreateSecurityManager") {
            return;
        }
        let map: unsafe extern "system" fn(Pointer, *const u16, *mut u32, u32) -> u32 = transmute(slot(manager, 5));
        let zone = |url: *const u16| {
            let mut zone = 77;
            (map(manager, url, &mut zone, 0), zone)
        };
        check(zone(w!("https://user@example.com:8080/x").as_ptr()) == (0, 3), b"MapUrlToZone: the internet");
        check(zone(w!("http://localhost/").as_ptr()) == (0, 1), b"localhost is the local network");
        check(zone(w!("http://example.com\\@localhost/").as_ptr()) == (0, 3), b"but not what only looks like it");
        check(zone(w!("about:blank").as_ptr()) == (0, 3), b"about: is the internet");
        check(zone(w!("C:\\x").as_ptr()) == (0, 0) && zone(w!("file:///C:/x").as_ptr()) == (0, 0), b"a drive is this machine");
        check(zone(w!("junk").as_ptr()) == (0x8007_0057, u32::MAX), b"and what is no address is nowhere");
        release(manager);
    }
}

fn properties() {
    let iid = guid(0x886D_8EEB, 0x8CF2, 0x4446, [0x8D, 0x02, 0xCD, 0xBA, 0x1D, 0xBD, 0xCF, 0x99]);
    unsafe {
        let mut store = NULL;
        if !check(PSCreateMemoryPropertyStore(&iid, &mut store) == 0, b"PSCreateMemoryPropertyStore") {
            return;
        }
        let count: unsafe extern "system" fn(Pointer, *mut u32) -> u32 = transmute(slot(store, 3));
        let at: unsafe extern "system" fn(Pointer, u32, *mut Key) -> u32 = transmute(slot(store, 4));
        let get: unsafe extern "system" fn(Pointer, *const Key, *mut Variant) -> u32 = transmute(slot(store, 5));
        let set: unsafe extern "system" fn(Pointer, *const Key, *const Variant) -> u32 = transmute(slot(store, 6));
        let key = |id| Key { format: guid(1, 2, 3, [4; 8]), id };
        let mut out = Variant { kind: 9, value: 9, more: 9 };
        check(get(store, &key(2), &mut out) == 0 && out.kind as u16 == 0, b"a key that is not there is VT_EMPTY");
        let text = *w!("hello");
        check(set(store, &key(7), &Variant { kind: 31, value: text.as_ptr() as u64, more: 0 }) == 0, b"SetValue: a string");
        check(set(store, &key(2), &Variant { kind: 3, value: 42, more: 0 }) == 0, b"and a number");
        let ok = get(store, &key(7), &mut out) == 0 && out.kind as u16 == 31 && out.value != text.as_ptr() as u64;
        check(ok && wide_eq(out.value as *const u16, "hello"), b"GetValue gives a copy");
        crate::shell::free(out.value as *mut c_void);
        let mut n = 0;
        let mut first = key(0);
        check(count(store, &mut n) == 0 && n == 2, b"GetCount");
        check(at(store, 0, &mut first) == 0 && first.id == 7 && at(store, 2, &mut first) == 0x8007_0057, b"GetAt, in the order they were set");
        check(set(store, &key(3), &Variant { kind: 99, value: 0, more: 0 }) == 0x8002_0008, b"DISP_E_BADVARTYPE for no type");
        add_ref(store);
        check(release(store) == 1 && release(store) == 0, b"the store goes");
        let mut none = 5 as Pointer;
        check(PSCreateMemoryPropertyStore(&crate::shell::IID_ISTREAM, &mut none) == 0x8000_4002 && none.is_null(), b"it is no stream");
        let mut unknown = NULL;
        check(PSCreateMemoryPropertyStore(&IID_IUNKNOWN, &mut unknown) == 0, b"but it is an IUnknown");
        release(unknown);

        let v = |kind: u64, value: u64| Variant { kind, value, more: 0 };
        let order = |a: Variant, b: Variant| {
            let there = VariantCompare(&a, &b);
            if VariantCompare(&b, &a) == -there { there } else { 99 }
        };
        let text = |s: &[u16]| v(8, SysAllocStringLen(s.as_ptr(), s.len() as u32 - 1) as u64);
        check(order(v(0, 0), v(1, 0)) == 0 && order(v(0, 0), v(3, 0)) == -1, b"VariantCompare: nothing is before zero");
        check(order(v(3, 2), v(2, 1)) == 1 && order(v(3, -1i32 as u32 as u64), v(19, 0xFFFF_FFFF)) == -1, b"numbers by their worth");
        check(order(v(5, 1.5f64.to_bits()), v(3, 1)) == 1 && order(v(6, 10_000), v(3, 1)) == 0, b"whatever they are kept in");
        let (nine, ten, upper) = (text(w!("file9")), text(w!("file10")), text(w!("FILE9")));
        check(order(nine, ten) == -1 && order(nine, upper) == 0, b"file9 is before file10, and is FILE9");
        check(order(v(3, 1_000_000), text(w!("1"))) == -1, b"and any number before a string");
        for s in [nine, ten, upper] {
            SysFreeString(s.value as *mut u16);
        }
    }
}

/// What the machine is joined to: nothing, as a Windows machine that was
/// never joined to anything. (Run on one that is, these differ.)
fn joined() {
    unsafe {
        let none = core::ptr::null();
        let (mut name, mut status) = (core::ptr::null_mut(), 77);
        let r = NetGetJoinInformation(none, &mut name, &mut status);
        check_val(r == 0 && status == 2 && !name.is_null() && wide_eq(name, "WORKGROUP"),
                  b"NetGetJoinInformation: a workgroup, WORKGROUP", status as u64);
        check(NetApiBufferFree(name as *mut u8) == 0 && NetApiBufferFree(core::ptr::null_mut()) == 0, b"NetApiBufferFree, of nothing too");
        let mut role = core::ptr::null_mut();
        let r = DsRoleGetPrimaryDomainInformation(none, 1, &mut role);
        let basic = if r == 0 && !role.is_null() { core::slice::from_raw_parts(role as *const u64, 6) } else { &[77; 6] };
        check_val(basic[0] == 0 && basic[2] == 0 && basic[3] == 0 && basic[4] == 0 && basic[5] == 0
                  && basic[1] != 0 && wide_eq(basic[1] as *const u16, "WORKGROUP"),
                  b"DsRoleGetPrimaryDomainInformation: a workstation that stands alone, in no domain", basic[0]);
        DsRoleFreeMemory(role);
        let mut more = [core::ptr::null_mut(); 2];
        let r = [DsRoleGetPrimaryDomainInformation(none, 2, &mut more[0]), DsRoleGetPrimaryDomainInformation(none, 3, &mut more[1]),
                 DsRoleGetPrimaryDomainInformation(none, 0, &mut role), DsRoleGetPrimaryDomainInformation(none, 4, &mut role)];
        check_val(r == [0, 0, 87, 87] && !more[0].is_null() && (more[0] as *const u64).read_unaligned() == 0
                  && !more[1].is_null() && (more[1] as *const u32).read_unaligned() == 0,
                  b"  no upgrade, nothing under way, and no other level", r[2] as u64);
        DsRoleFreeMemory(more[0]);
        DsRoleFreeMemory(more[1]);
        let mut cloud = 77 as *mut u8;
        let r = NetGetAadJoinInformation(none, &mut cloud);
        check_val(r == 1 && cloud.is_null(), b"NetGetAadJoinInformation: S_FALSE, and nothing", r as u64);
        NetFreeAadJoinInformation(cloud);
        let mut user = 77 as *mut u8;
        let r = [NetUserGetInfo(none, w!("no-such-user-zz").as_ptr(), 1, &mut user), user as usize as u32,
                 NetUserGetInfo(none, none, 1, &mut user)];
        check_val(r == [2221, 0, 2202], b"NetUserGetInfo: NERR_UserNotFound, and with no name NERR_BadUsername", r[0] as u64);
        // Muninn's own user, which is nobody on Windows.
        if NetUserGetInfo(none, w!("MUNINN").as_ptr(), 1, &mut user) == 0 {
            let name = (user as *const *const u16).read_unaligned();
            let flags = (user.add(40) as *const u32).read_unaligned();
            check_val(wide_eq(name, "muninn") && flags == 0x1_0221, b"  the one user here: an ordinary account with no password",
                      flags as u64);
            let r = [NetApiBufferFree(user), NetUserGetInfo(none, w!("muninn").as_ptr(), 3, &mut user)];
            check_val(r == [0, 124], b"  and a level nothing is kept for: ERROR_INVALID_LEVEL", r[1] as u64);
        }
    }
}

/// Group policy, of which none is ever applied here; on Windows none is
/// applied while this runs.
fn policy() {
    #[link(name = "kernel32", kind = "raw-dylib")]
    unsafe extern "system" {
        fn CreateEventW(security: Pointer, manual: i32, set: i32, name: *const u16) -> Pointer;
        fn WaitForSingleObject(handle: Pointer, ms: u32) -> u32;
    }
    unsafe {
        let none = core::ptr::null_mut();
        let event = CreateEventW(none, 1, 0, core::ptr::null());
        let r = [RegisterGPNotification(event, 0), RegisterGPNotification(event, 1)];
        check_val(r == [1, 1] && WaitForSingleObject(event, 20) == 258,
                  b"RegisterGPNotification takes an event, twice, and does not set it", r[0] as u64);
        let r = [UnregisterGPNotification(event), UnregisterGPNotification(event)];
        set_last_error(0);
        let third = (UnregisterGPNotification(event), last_error());
        check_val(r == [1, 1] && third == (0, 2), b"  and gives it back as often, and no more: ERROR_FILE_NOT_FOUND", third.1 as u64);
        set_last_error(0);
        let nothing = (RegisterGPNotification(none, 0), last_error());
        let no_handle = (RegisterGPNotification(0x0FF0_1234 as Pointer, 0), last_error());
        check_val(nothing == (0, 87) && no_handle == (0, 6), b"  no event, and what is no handle", no_handle.1 as u64);
        CloseHandle(event);

        let mut kind = 0xAAAAu32;
        check_val(GetProfileType(&mut kind) != 0 && kind == 0, b"GetProfileType: a profile kept on this machine", kind as u64);
        set_last_error(0);
        check_val(GetProfileType(core::ptr::null_mut()) == 0 && last_error() == 87, b"  with nowhere to say so", last_error() as u64);

        let (user, machine) = (EnterCriticalPolicySection(0), EnterCriticalPolicySection(1));
        check_val(!user.is_null() && !machine.is_null() && user != machine,
                  b"EnterCriticalPolicySection: the user's and the machine's", last_error() as u64);
        let r = [LeaveCriticalPolicySection(user), LeaveCriticalPolicySection(machine)];
        set_last_error(0);
        let nothing = (LeaveCriticalPolicySection(none), last_error());
        check_val(r == [1, 1] && nothing == (0, 87), b"  and LeaveCriticalPolicySection", nothing.1 as u64);
    }
}

pub fn run() {
    section(b"userenv");
    environment();
    policy();
    section(b"netapi32");
    joined();
    section(b"powrprof and wtsapi32");
    power();
    sessions();
    section(b"cfgmgr32, dhcpcsvc, tbs, ncrypt, winusb, bthprops.cpl");
    devices();
    records();
    section(b"wevtapi and wintrust");
    asked_and_answered();
    section(b"pdh");
    counters();
    section(b"urlmon");
    zones();
    section(b"propsys");
    properties();
}

/// The log and the signatures. Windows has both, so only what is the same
/// there is asked for but for one: that a log that is not there is no query.
fn asked_and_answered() {
    unsafe {
        set_last_error(0);
        let query = EvtQuery(null_mut(), w!("NoSuchLog").as_ptr(), w!("*").as_ptr(), 1);
        // RPC_S_SERVER_UNAVAILABLE here, ERROR_EVT_CHANNEL_NOT_FOUND there.
        let e = last_error();
        check_val(query.is_null() && matches!(e, 1722 | 15007), b"EvtQuery of a log there is not: none, and why", e as u64);
        let mut events = [null_mut(); 1];
        let mut n = 0;
        let more = EvtNext(null_mut(), 1, events.as_mut_ptr(), 0, 0, &mut n);
        check(more == 0 && last_error() == 6, b"  whose events cannot be had: ERROR_INVALID_HANDLE");
        check(EvtClose(null_mut()) == 0 && last_error() == 6, b"  nor can it be closed");
        let mut data = [0u64; 12];
        data[0] = 88;
        let answer = WinVerifyTrust(usize::MAX as Pointer, &[0; 4], &mut data);
        check_val(answer as u32 == 0x800B_0001, b"WinVerifyTrust by nobody: TRUST_E_PROVIDER_UNKNOWN", answer as u32 as u64);
    }
}
