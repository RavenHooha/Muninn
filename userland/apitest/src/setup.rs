//! The rest of what Chromium's headless shell and its Vulkan loader ask
//! the small libraries for: the device tree (cfgmgr32, setupapi), a
//! device's reports (hid), logins by package (secur32), how long to
//! wait for a server (winhttp), and what identifies a program file to a
//! symbol server (dbghelp).
//!
//! `apitest only setup nowrite` asks the same of Windows, where there is
//! more in the tree; what is asked here holds for both.

use crate::common::{Guid, guid};
use crate::shell::Pointer;
use crate::{check, check_val, last_error, section, set_last_error, w, wide_eq};

#[link(name = "cfgmgr32", kind = "raw-dylib")]
unsafe extern "system" {
    fn CM_Locate_DevNodeW(out: *mut u32, id: *const u16, flags: u32) -> u32;
    fn CM_Get_Child(out: *mut u32, node: u32, flags: u32) -> u32;
    fn CM_Get_Sibling(out: *mut u32, node: u32, flags: u32) -> u32;
    fn CM_Get_DevNode_Status(status: *mut u32, problem: *mut u32, node: u32, flags: u32) -> u32;
    fn CM_Get_Device_IDW(node: u32, into: *mut u16, room: u32, flags: u32) -> u32;
    fn CM_Get_Device_ID_List_SizeW(size: *mut u32, filter: *const u16, flags: u32) -> u32;
    fn CM_Get_Device_ID_ListW(filter: *const u16, into: *mut u16, room: u32, flags: u32) -> u32;
    fn CM_Get_DevNode_Registry_PropertyW(node: u32, which: u32, kind: *mut u32, into: *mut u16, size: *mut u32, flags: u32) -> u32;
    fn CM_Open_DevNode_Key(node: u32, access: u32, profile: u32, how: u32, key: *mut Pointer, flags: u32) -> u32;
}
#[link(name = "setupapi", kind = "raw-dylib")]
unsafe extern "system" {
    fn SetupDiCreateDeviceInfoList(class: *const Guid, window: Pointer) -> Pointer;
    fn SetupDiDestroyDeviceInfoList(set: Pointer) -> i32;
    fn SetupDiEnumDeviceInfo(set: Pointer, index: u32, device: *mut Device) -> i32;
    fn SetupDiOpenDeviceInfoW(set: Pointer, id: *const u16, window: Pointer, flags: u32, device: *mut Device) -> i32;
    fn SetupDiOpenDeviceInterfaceW(set: Pointer, path: *const u16, flags: u32, interface: *mut Device) -> i32;
    fn SetupDiGetDevicePropertyW(set: Pointer, device: *const Device, key: *const Key, kind: *mut u32, into: *mut u16,
                                 room: u32, need: *mut u32, flags: u32) -> i32;
}
#[link(name = "hid", kind = "raw-dylib")]
unsafe extern "system" {
    fn HidP_GetUsageValue(report: u32, page: u16, link: u16, usage: u16, value: *mut u32, data: *const u8, bytes: *const u8, n: u32) -> u32;
    fn HidP_GetScaledUsageValue(report: u32, page: u16, link: u16, usage: u16, value: *mut i32, data: *const u8, bytes: *const u8, n: u32) -> u32;
    fn HidP_GetUsagesEx(report: u32, link: u16, into: *mut u32, count: *mut u32, data: *const u8, bytes: *const u8, n: u32) -> u32;
    fn HidP_GetLinkCollectionNodes(into: *mut u32, count: *mut u32, data: *const u8) -> u32;
}
#[link(name = "secur32", kind = "raw-dylib")]
unsafe extern "system" {
    fn AcquireCredentialsHandleW(who: *const u16, package: *const u16, how: u32, id: Pointer, auth: Pointer, get: Pointer,
                                 argument: Pointer, credential: *mut [usize; 2], expiry: *mut u64) -> u32;
    fn FreeCredentialsHandle(credential: *const [usize; 2]) -> u32;
    fn InitializeSecurityContextW(credential: *const [usize; 2], old: *const [usize; 2], target: *const u16, wanted: u32,
                                  reserved: u32, form: u32, input: Pointer, reserved2: u32, new: *mut [usize; 2],
                                  output: *mut SecurityBuffers, has: *mut u32, expiry: *mut u64) -> u32;
    fn DeleteSecurityContext(context: *const [usize; 2]) -> u32;
    fn QueryContextAttributesW(context: *const [usize; 2], which: u32, into: *mut u64) -> u32;
    fn QuerySecurityPackageInfoW(name: *const u16, out: *mut Pointer) -> u32;
    fn FreeContextBuffer(at: Pointer) -> u32;
}
#[link(name = "winhttp", kind = "raw-dylib")]
unsafe extern "system" {
    fn WinHttpOpen(agent: *const u16, access: u32, proxy: *const u16, bypass: *const u16, flags: u32) -> Pointer;
    fn WinHttpCloseHandle(handle: Pointer) -> i32;
    fn WinHttpSetTimeouts(handle: Pointer, resolve: i32, connect: i32, send: i32, receive: i32) -> i32;
}
#[link(name = "dbghelp", kind = "raw-dylib")]
unsafe extern "system" {
    fn SymSrvGetFileIndexInfoW(file: *const u16, info: *mut FileIndex, flags: u32) -> i32;
}
#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn GetModuleHandleW(name: *const u16) -> *const u8;
    fn GetModuleFileNameW(module: Pointer, into: *mut u16, room: u32) -> u32;
}

/// SP_DEVINFO_DATA.
#[repr(C)]
#[derive(Clone, Copy)]
struct Device {
    size: u32,
    class: Guid,
    node: u32,
    reserved: usize,
}

const _: () = assert!(size_of::<Device>() == 32);

const DEVICE: Device = Device { size: 32, class: guid(9, 9, 9, [9; 8]), node: 9, reserved: 9 };

/// DEVPROPKEY.
#[repr(C)]
struct Key {
    format: Guid,
    id: u32,
}

/// SecBufferDesc.
#[repr(C)]
struct SecurityBuffers {
    version: u32,
    count: u32,
    buffers: Pointer,
}

/// SYMSRV_INDEX_INFOW.
#[repr(C)]
struct FileIndex {
    size: u32,
    file: [u16; 261],
    stripped: i32,
    timestamp: u32,
    image_size: u32,
    dbg_file: [u16; 261],
    pdb_file: [u16; 261],
    guid: Guid,
    signature: u32,
    age: u32,
}

const NULL: Pointer = core::ptr::null_mut();

pub fn run() {
    tree();
    sets();
    reports();
    logins();
    timeouts();
    index();
}

const ROOT_ID: &str = "HTREE\\ROOT\\0";
/// Its characters and the zero.
const ROOT_LENGTH: u32 = ROOT_ID.len() as u32 + 1;

fn tree() {
    section(b"cfgmgr32: the root of the device tree");
    const CR_INVALID_DEVNODE: u32 = 0x05;
    const CR_NO_SUCH_DEVNODE: u32 = 0x0D;
    const CR_BUFFER_SMALL: u32 = 0x1A;
    const CR_NO_SUCH_VALUE: u32 = 0x25;
    unsafe {
        let mut root = 0;
        if !check(CM_Locate_DevNodeW(&mut root, core::ptr::null(), 0) == 0, b"CM_Locate_DevNodeW: the root") {
            return;
        }
        let mut other = 0;
        let r = CM_Get_Sibling(&mut other, root, 0);
        check_val(r == CR_NO_SUCH_DEVNODE, b"it has no sibling: CR_NO_SUCH_DEVNODE", r as u64);
        let r = CM_Get_Child(&mut other, 0x7777_7777, 0);
        check_val(r == CR_INVALID_DEVNODE, b"a node that is none has no child: CR_INVALID_DEVNODE", r as u64);
        const DN_STARTED: u32 = 8;
        let (mut status, mut problem) = (0, 9);
        let r = CM_Get_DevNode_Status(&mut status, &mut problem, root, 0);
        check_val(r == 0 && status & DN_STARTED != 0 && problem == 0, b"it is started and has no problem", status as u64);

        let mut id = [0x7Au16; 32];
        check(CM_Get_Device_IDW(root, id.as_mut_ptr(), 32, 0) == 0 && wide_eq(id.as_ptr(), ROOT_ID), b"it is HTREE\\ROOT\\0");
        let r = CM_Get_Device_IDW(root, id.as_mut_ptr(), 5, 0);
        check_val(r == CR_BUFFER_SMALL, b"  in five characters: CR_BUFFER_SMALL", r as u64);

        const BY_ENUMERATOR: u32 = 1;
        let mut size = 0;
        let r = CM_Get_Device_ID_List_SizeW(&mut size, w!("HTREE").as_ptr(), BY_ENUMERATOR);
        check_val(r == 0 && size > ROOT_LENGTH, b"the list of its enumerator is itself, and an end", size as u64);
        let mut list = [0x7Au16; 32];
        let r = CM_Get_Device_ID_ListW(w!("HTREE").as_ptr(), list.as_mut_ptr(), 32, BY_ENUMERATOR);
        check(r == 0 && wide_eq(list.as_ptr(), ROOT_ID) && list[ROOT_LENGTH as usize] == 0, b"  and says so");

        const FRIENDLY_NAME: u32 = 0x0D;
        let (mut bytes, mut kind) = (64, 0);
        let r = CM_Get_DevNode_Registry_PropertyW(root, FRIENDLY_NAME, &mut kind, list.as_mut_ptr(), &mut bytes, 0);
        check_val(r == CR_NO_SUCH_VALUE, b"it has no friendly name: CR_NO_SUCH_VALUE", r as u64);
        let mut key = 5 as Pointer;
        let r = CM_Open_DevNode_Key(0x7777_7777, 0x2_0019, 0, 1, &mut key, 0);
        check_val(r == CR_INVALID_DEVNODE, b"and a node that is none no key: CR_INVALID_DEVNODE", r as u64);
    }
}

fn refused(r: i32, why: u32, what: &[u8]) {
    let got = last_error();
    check_val(r == 0 && got == why, what, got as u64);
}

fn sets() {
    section(b"setupapi: sets of devices");
    const ERROR_INVALID_HANDLE: u32 = 6;
    const ERROR_INSUFFICIENT_BUFFER: u32 = 122;
    const ERROR_NO_MORE_ITEMS: u32 = 259;
    const ERROR_INVALID_USER_BUFFER: u32 = 1784;
    const ERROR_NO_SUCH_DEVINST: u32 = 0xE000_020B;
    /// DEVPKEY_Device_InstanceId.
    const INSTANCE_ID: Key = Key { format: guid(0x78C3_4FC8, 0x104A, 0x4ACA, [0x9E, 0xA4, 0x52, 0x4D, 0x52, 0x99, 0x6E, 0x57]), id: 256 };
    const DEVPROP_TYPE_STRING: u32 = 0x12;
    unsafe {
        let set = SetupDiCreateDeviceInfoList(core::ptr::null(), NULL);
        if !check(!set.is_null() && set as isize != -1, b"SetupDiCreateDeviceInfoList: an empty one") {
            return;
        }
        let mut device = DEVICE;
        refused(SetupDiEnumDeviceInfo(set, 0, &mut device), ERROR_NO_MORE_ITEMS, b"there is nothing in it: ERROR_NO_MORE_ITEMS");
        refused(SetupDiOpenDeviceInfoW(set, w!("NO\\SUCH\\1").as_ptr(), NULL, 0, &mut device), ERROR_NO_SUCH_DEVINST,
                b"a device that is not there: ERROR_NO_SUCH_DEVINST");
        let path = w!("\\\\?\\NO#SUCH#1#{4d1e55b2-f16f-11cf-88cb-001111000030}");
        set_last_error(0);
        let r = SetupDiOpenDeviceInterfaceW(set, path.as_ptr(), 0, core::ptr::null_mut());
        check_val(r == 0 && last_error() != 0, b"nor an interface of one", last_error() as u64);

        if check(SetupDiOpenDeviceInfoW(set, w!("HTREE\\ROOT\\0").as_ptr(), NULL, 0, &mut device) != 0, b"the root can be opened") {
            let mut again = DEVICE;
            check(SetupDiEnumDeviceInfo(set, 0, &mut again) != 0 && again.node == device.node && again.class == device.class,
                  b"  and is in the set from then on");
            let mut wrong = Device { size: 31, ..DEVICE };
            refused(SetupDiEnumDeviceInfo(set, 0, &mut wrong), ERROR_INVALID_USER_BUFFER, b"  a structure of another size: ERROR_INVALID_USER_BUFFER");
            let (mut kind, mut need) = (0, 0);
            let mut text = [0u16; 32];
            refused(SetupDiGetDevicePropertyW(set, &device, &INSTANCE_ID, &mut kind, core::ptr::null_mut(), 0, &mut need, 0),
                    ERROR_INSUFFICIENT_BUFFER, b"  its instance id needs room: ERROR_INSUFFICIENT_BUFFER");
            check_val(kind == DEVPROP_TYPE_STRING && need == ROOT_LENGTH * 2, b"  a string, with its zero", need as u64);
            let r = SetupDiGetDevicePropertyW(set, &device, &INSTANCE_ID, &mut kind, text.as_mut_ptr(), 64, &mut need, 0);
            check(r != 0 && wide_eq(text.as_ptr(), ROOT_ID), b"  and is HTREE\\ROOT\\0");
        }
        check(SetupDiDestroyDeviceInfoList(set) != 0, b"SetupDiDestroyDeviceInfoList");
        refused(SetupDiDestroyDeviceInfoList(NULL), ERROR_INVALID_HANDLE, b"no set: ERROR_INVALID_HANDLE");
    }
}

fn reports() {
    section(b"hid: a report without its description");
    const INVALID_PREPARSED_DATA: u32 = 0xC011_0001;
    unsafe {
        let data = [0u64; 64];
        let bytes = [0u8; 8];
        let mut list = [0u32; 16];
        for (data, what) in [(core::ptr::null(), b"no description: HIDP_STATUS_INVALID_PREPARSED_DATA (4 calls)" as &[u8]),
                             (data.as_ptr() as *const u8, b"and one that is none")] {
            let (mut value, mut scaled, mut count) = (0, 0, 4);
            let r = [HidP_GetUsageValue(0, 1, 0, 0x30, &mut value, data, bytes.as_ptr(), 8),
                     HidP_GetScaledUsageValue(0, 1, 0, 0x30, &mut scaled, data, bytes.as_ptr(), 8),
                     HidP_GetUsagesEx(0, 0, list.as_mut_ptr(), &mut count, data, bytes.as_ptr(), 8),
                     HidP_GetLinkCollectionNodes(list.as_mut_ptr(), &mut count, data)];
            check_val(r == [INVALID_PREPARSED_DATA; 4], what, r[0] as u64);
        }
    }
}

fn logins() {
    section(b"secur32: a package that is not there");
    const SEC_E_INVALID_HANDLE: u32 = 0x8009_0301;
    const SEC_E_SECPKG_NOT_FOUND: u32 = 0x8009_0305;
    unsafe {
        let none = w!("No such package").as_ptr();
        let mut credential = [7usize; 2];
        let mut expiry = 0;
        let r = AcquireCredentialsHandleW(core::ptr::null(), none, 2, NULL, NULL, NULL, NULL, &mut credential, &mut expiry);
        check_val(r == SEC_E_SECPKG_NOT_FOUND, b"AcquireCredentialsHandleW: SEC_E_SECPKG_NOT_FOUND", r as u64);
        let mut info = NULL;
        let r = QuerySecurityPackageInfoW(none, &mut info);
        check_val(r == SEC_E_SECPKG_NOT_FOUND && info.is_null(), b"QuerySecurityPackageInfoW: the same", r as u64);
        let never = [7usize; 2];
        let mut new = [7usize; 2];
        let mut has = 0;
        let mut into = [0u64; 50];
        let mut output = SecurityBuffers { version: 0, count: 0, buffers: NULL };
        let r = [FreeCredentialsHandle(&never), QueryContextAttributesW(&never, 0, into.as_mut_ptr()),
                 InitializeSecurityContextW(&never, core::ptr::null(), none, 0, 0, 0, NULL, 0, &mut new, &mut output, &mut has, &mut expiry)];
        check_val(r == [SEC_E_INVALID_HANDLE; 3], b"a handle nobody gave: SEC_E_INVALID_HANDLE (3 calls)", r[0] as u64);
        let r = DeleteSecurityContext(core::ptr::null());
        check_val(r == SEC_E_INVALID_HANDLE, b"DeleteSecurityContext of none: the same", r as u64);
        check(FreeContextBuffer(NULL) == 0, b"FreeContextBuffer of nothing is fine");
    }
}

fn timeouts() {
    section(b"winhttp: WinHttpSetTimeouts");
    const ERROR_INVALID_PARAMETER: u32 = 87;
    const ERROR_WINHTTP_INCORRECT_HANDLE_TYPE: u32 = 12018;
    const NO_PROXY: u32 = 1;
    unsafe {
        let session = WinHttpOpen(w!("apitest").as_ptr(), NO_PROXY, core::ptr::null(), core::ptr::null(), 0);
        if !check(!session.is_null(), b"a session") {
            return;
        }
        check(WinHttpSetTimeouts(session, 1000, 2000, 3000, 4000) != 0 && WinHttpSetTimeouts(session, -1, 0, -1, 0) != 0,
              b"times in milliseconds, and -1 or 0 for as long as it takes");
        refused(WinHttpSetTimeouts(session, 1, 1, 1, -2), ERROR_INVALID_PARAMETER, b"less than that: ERROR_INVALID_PARAMETER");
        refused(WinHttpSetTimeouts(NULL, 1, 1, 1, 1), ERROR_WINHTTP_INCORRECT_HANDLE_TYPE, b"no handle: ERROR_WINHTTP_INCORRECT_HANDLE_TYPE");
        WinHttpCloseHandle(session);
    }
}

fn index() {
    section(b"dbghelp: what a symbol server files this program under");
    static mut INFO: FileIndex = FileIndex {
        size: size_of::<FileIndex>() as u32, file: [0; 261], stripped: 9, timestamp: 0, image_size: 0, dbg_file: [9; 261],
        pdb_file: [9; 261], guid: guid(0, 0, 0, [0; 8]), signature: 0, age: 0,
    };
    unsafe {
        let mut path = [0u16; 300];
        let n = GetModuleFileNameW(NULL, path.as_mut_ptr(), 300) as usize;
        let info = &mut *(&raw mut INFO);
        let r = SymSrvGetFileIndexInfoW(path.as_ptr(), info, 0);
        if !check_val(r != 0, b"SymSrvGetFileIndexInfoW", last_error() as u64) {
            return;
        }
        let name = path[..n].iter().rposition(|&c| c == b'\\' as u16).map_or(0, |i| i + 1);
        check(info.file[..n - name] == path[name..n] && info.file[n - name] == 0, b"its name, without the folder");
        // The same two numbers from the image in memory.
        let base = GetModuleHandleW(core::ptr::null());
        let header = base.add((base.add(60) as *const u32).read_unaligned() as usize);
        let timestamp = (header.add(8) as *const u32).read_unaligned();
        let size = (header.add(24 + 56) as *const u32).read_unaligned();
        check_val(info.timestamp == timestamp && info.image_size == size, b"when it was linked and how large it is", info.image_size as u64);
        check(info.stripped == 0 && info.dbg_file[0] == 0, b"no .dbg file was split off it");
        refused(SymSrvGetFileIndexInfoW(w!("C:\\no such file").as_ptr(), info, 0), 2, b"a file that is not there: ERROR_FILE_NOT_FOUND");
        info.size -= 1;
        refused(SymSrvGetFileIndexInfoW(path.as_ptr(), info, 0), 87, b"a structure of another size: ERROR_INVALID_PARAMETER");
    }
}
