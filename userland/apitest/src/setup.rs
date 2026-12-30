//! The rest of what Chromium's headless shell and its Vulkan loader ask
//! the small libraries for: the device tree (cfgmgr32, setupapi), a
//! device's reports (hid), logins by package (secur32), how long to
//! wait for a server (winhttp), what identifies a program file to a
//! symbol server (dbghelp), and which adapters there are (dxcore).
//!
//! `apitest only setup nowrite` asks the same of Windows, where there is
//! more in the tree; what is asked here holds for both.

use core::mem::transmute;

use crate::common::{Guid, guid, release, slot};
use crate::libs::no_writing;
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
    fn GetUserNameExW(format: u32, name: *mut u16, size: *mut u32) -> u8;
    fn LsaFreeReturnBuffer(buffer: Pointer) -> u32;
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
#[link(name = "dxcore", kind = "raw-dylib")]
unsafe extern "system" {
    fn DXCoreCreateAdapterFactory(iid: *const Guid, out: *mut Pointer) -> u32;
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
    adapters();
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

/// The user's name in the forms a machine in no domain has.
fn named() {
    #[link(name = "kernel32", kind = "raw-dylib")]
    unsafe extern "system" {
        fn GetComputerNameW(name: *mut u16, room: *mut u32) -> i32;
    }
    section(b"secur32: who the user is");
    unsafe {
        let (mut name, mut size) = ([0u16; 128], 128);
        set_last_error(0);
        let ok = GetUserNameExW(2, name.as_mut_ptr(), &mut size);
        let n = size as usize;
        let slash = name[..n].iter().position(|&c| c == b'\\' as u16).unwrap_or(0);
        let (mut machine, mut length) = ([0u16; 64], 64);
        GetComputerNameW(machine.as_mut_ptr(), &mut length);
        check_val(ok == 1 && n > 2 && name[n] == 0 && slash == length as usize && name[..slash] == machine[..slash] && slash + 1 < n,
                  b"GetUserNameExW, the old form: the machine's name, a backslash, the user's", n as u64);
        let (mut short, mut room) = ([0x5Au16; 4], 2);
        set_last_error(0);
        let r = (GetUserNameExW(2, short.as_mut_ptr(), &mut room), last_error(), room as usize, short[0]);
        check_val(r == (0, 234, n + 1, 0x5A), b"  with too little room: ERROR_MORE_DATA, and how much would do", r.1 as u64);
        let mut size = 128;
        set_last_error(0);
        let r = (GetUserNameExW(1, name.as_mut_ptr(), &mut size), last_error(), GetUserNameExW(8, name.as_mut_ptr(), &mut size), last_error());
        check_val(r == (0, 1332, 0, 1332), b"  the forms a directory keeps, outside one: ERROR_NONE_MAPPED", r.1 as u64);
        let r = LsaFreeReturnBuffer(core::ptr::null_mut());
        check_val(r == 0xC000_00A0, b"LsaFreeReturnBuffer of what the authority never gave: STATUS_MEMORY_NOT_ALLOCATED", r as u64);
    }
}

fn logins() {
    named();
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

unsafe extern "system" fn never(_what: u32, _object: Pointer, _context: Pointer) {}

fn adapters() {
    section(b"dxcore: which adapters there are");
    const E_INVALIDARG: u32 = 0x8007_0057;
    const FACTORY: Guid = guid(0x78EE_5945, 0xC36E, 0x4B13, [0xA6, 0x69, 0x00, 0x5D, 0xD1, 0x1C, 0x0F, 0x06]);
    const LIST: Guid = guid(0x526C_7776, 0x40E9, 0x459B, [0xB7, 0x11, 0xF3, 0x2A, 0xD7, 0x6D, 0xFC, 0x28]);
    const ADAPTER: Guid = guid(0xF0DB_4C7F, 0xFE5A, 0x42A2, [0xBD, 0x62, 0xF2, 0xA6, 0xCF, 0x6F, 0xC8, 0x3E]);
    /// DXCORE_ADAPTER_ATTRIBUTE_D3D12_GRAPHICS, and one nothing has.
    const D3D12_GRAPHICS: Guid = guid(0x0C9E_CE4D, 0x2F6E, 0x4F01, [0x8C, 0x96, 0xE8, 0x9E, 0x33, 0x1B, 0x47, 0xB1]);
    const NOTHING: Guid = guid(0x1111_1111, 0, 0, [0; 8]);
    unsafe {
        let (mut factory, mut again) = (NULL, NULL);
        let r = DXCoreCreateAdapterFactory(&FACTORY, &mut factory);
        if !check_val(r == 0 && !factory.is_null(), b"DXCoreCreateAdapterFactory", r as u64) {
            return;
        }
        DXCoreCreateAdapterFactory(&FACTORY, &mut again);
        check(again == factory, b"there is one factory");
        release(again);
        let r = DXCoreCreateAdapterFactory(&NOTHING, &mut again);
        check_val(r == 0x8000_4002 && again.is_null(), b"as something else: E_NOINTERFACE", r as u64);

        let list: unsafe extern "system" fn(Pointer, u32, *const Guid, *const Guid, *mut Pointer) -> u32 = transmute(slot(factory, 3));
        let mut none = NULL;
        let r = list(factory, 1, &NOTHING, &LIST, &mut none);
        if check_val(r == 0, b"a list of the adapters with an attribute nothing has", r as u64) {
            let adapter: unsafe extern "system" fn(Pointer, u32, *const Guid, *mut Pointer) -> u32 = transmute(slot(none, 3));
            let count: unsafe extern "system" fn(Pointer) -> u32 = transmute(slot(none, 4));
            let stale: unsafe extern "system" fn(Pointer) -> bool = transmute(slot(none, 5));
            check(count(none) == 0 && !stale(none), b"  is empty, and good");
            let mut out = 5 as Pointer;
            let r = adapter(none, 0, &ADAPTER, &mut out);
            check_val(r == E_INVALIDARG && out.is_null(), b"  its first: E_INVALIDARG", r as u64);

            let tell: unsafe extern "system" fn(Pointer, Pointer, u32, unsafe extern "system" fn(u32, Pointer, Pointer), Pointer, *mut u32) -> u32 =
                transmute(slot(factory, 6));
            let stop: unsafe extern "system" fn(Pointer, u32) -> u32 = transmute(slot(factory, 7));
            let mut cookie = 0;
            let r = tell(factory, none, 0, never, NULL, &mut cookie);
            check_val(r == 0 && cookie != 0, b"  to be told when it goes stale", r as u64);
            check(stop(factory, cookie) == 0 && stop(factory, cookie) == E_INVALIDARG, b"  and no longer, once");
            let r = tell(factory, none, 2, never, NULL, &mut cookie);
            check_val(r == E_INVALIDARG && cookie == 0, b"  it has no memory budget to be told of: E_INVALIDARG", r as u64);
            release(none);
        }
        let r = list(factory, 0, core::ptr::null(), &LIST, &mut none);
        check_val(r == E_INVALIDARG && none.is_null(), b"a list for no attribute: E_INVALIDARG", r as u64);
        let r = list(factory, 1, &D3D12_GRAPHICS, &LIST, &mut none);
        if check_val(r == 0, b"a list of those for Direct3D 12", r as u64) {
            if !no_writing() {
                let count: unsafe extern "system" fn(Pointer) -> u32 = transmute(slot(none, 4));
                let n = count(none);
                check_val(n == 0, b"  of which there is none", n as u64);
            }
            release(none);
        }
        release(factory);
    }
}
