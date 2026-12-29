//! Imports the loader has to bind by number, imports nobody provides,
//! and the functions DXVK was looking up and not finding.
//!
//! In order, each failure ending the program with its own code (100 and
//! up) so the check can say which:
//!
//! 1. Winsock's classic calls imported **by ordinal** - `#115`
//!    `WSAStartup`, `#9` `htons`, `#116` `WSACleanup` - the way anything
//!    linked against Microsoft's `ws2_32.lib` imports them. `htons`
//!    must swap bytes, which no other function at a wrong ordinal does.
//! 2. `GetProcAddress` with an ordinal where the name goes, which must
//!    find the same function as asking by name.
//! 3. `GetHandleInformation`, `SetThreadDescription` and
//!    `GetThreadDescription`, `GetSystemTimePreciseAsFileTime`.
//!    And what DXVK's logger looks up: `ntdll.dll!__wine_dbg_output`,
//!    found, and called with a line the kernel's check then looks for in
//!    the boot log.
//! 4. setupapi's empty device class and version's refusal, from the
//!    libraries of those names.
//! 5. Last, a call to an import nothing provides. The loader binds it
//!    to a trap; the program never comes back from it, and the process
//!    ends with STATUS_ENTRYPOINT_NOT_FOUND (0xC0000139). Ending any
//!    other way means the trap did not fire - so exiting with 0xC0000139
//!    is the pass, and it also says every check before it passed.

#![no_std]
#![no_main]

use core::ffi::c_void;

type Handle = *mut c_void;

// Everything from kernel32 as raw-dylib, so this crate needs no import
// library - and so one of them can be a name no kernel32 has.
#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn GetStdHandle(which: u32) -> Handle;
    fn WriteConsoleA(
        handle: Handle, buffer: *const u8, to_write: u32,
        written: *mut u32, reserved: *mut c_void,
    ) -> i32;
    fn ExitProcess(code: u32) -> !;
    fn GetLastError() -> u32;
    fn SetLastError(code: u32);
    fn LoadLibraryA(name: *const u8) -> Handle;
    fn GetModuleHandleA(name: *const u8) -> Handle;
    fn GetProcAddress(module: Handle, name: *const u8) -> *mut c_void;
    fn GetCurrentThread() -> Handle;
    fn LocalFree(mem: *mut c_void) -> *mut c_void;
    fn GetHandleInformation(handle: Handle, flags: *mut u32) -> i32;
    fn SetThreadDescription(thread: Handle, name: *const u16) -> i32;
    fn GetThreadDescription(thread: Handle, name: *mut *mut u16) -> i32;
    fn GetSystemTimePreciseAsFileTime(out: *mut u64);
    fn GetSystemTimeAsFileTime(out: *mut u64);
    /// Not a kernel32 function anywhere. The loader binds it to a trap.
    fn MuninnNoSuchFunction() -> u32;
}

#[link(name = "ws2_32", kind = "raw-dylib")]
unsafe extern "system" {
    #[link_ordinal(115)]
    fn WSAStartup(version: u16, data: *mut u8) -> i32;
    #[link_ordinal(9)]
    fn htons(value: u16) -> u16;
    #[link_ordinal(116)]
    fn WSACleanup() -> i32;
}

#[link(name = "setupapi", kind = "raw-dylib")]
unsafe extern "system" {
    fn SetupDiGetClassDevsW(
        class: *const c_void, enumerator: *const u16, parent: Handle, flags: u32,
    ) -> Handle;
    fn SetupDiEnumDeviceInterfaces(
        set: Handle, device: *mut c_void, class: *const c_void, index: u32, data: *mut c_void,
    ) -> i32;
    fn SetupDiDestroyDeviceInfoList(set: Handle) -> i32;
}

#[link(name = "version", kind = "raw-dylib")]
unsafe extern "system" {
    fn GetFileVersionInfoSizeA(name: *const u8, handle: *mut u32) -> u32;
}

const STD_OUTPUT_HANDLE: u32 = -11i32 as u32;
const ERROR_INVALID_HANDLE: u32 = 6;
const ERROR_NO_MORE_ITEMS: u32 = 259;
const ERROR_FILE_NOT_FOUND: u32 = 2;
const ERROR_RESOURCE_TYPE_NOT_FOUND: u32 = 1813;
const DIGCF_PRESENT: u32 = 0x2;
const DIGCF_DEVICEINTERFACE: u32 = 0x10;

/// GUID_DEVINTERFACE_MONITOR, {E6F07B5F-EE97-4a90-B076-33F57BF4EAA7} -
/// the class DXVK walks.
static MONITOR_CLASS: [u8; 16] = [
    0x5f, 0x7b, 0xf0, 0xe6, 0x97, 0xee, 0x90, 0x4a,
    0xb0, 0x76, 0x33, 0xf5, 0x7b, 0xf4, 0xea, 0xa7,
];

/// WSADATA is 408 bytes on x64; room to spare.
static mut WSA_DATA: [u8; 512] = [0; 512];
/// SP_DEVICE_INTERFACE_DATA: cbSize, a GUID, flags, a reserved pointer.
static mut INTERFACE_DATA: [u32; 8] = [32, 0, 0, 0, 0, 0, 0, 0];

static NAME: [u16; 13] = [
    b'i' as u16, b'm' as u16, b'p' as u16, b't' as u16, b'e' as u16, b's' as u16,
    b't' as u16, b'-' as u16, b'm' as u16, b'a' as u16, b'i' as u16, b'n' as u16, 0,
];

fn say(text: &[u8]) {
    let mut written: u32 = 0;
    unsafe {
        WriteConsoleA(GetStdHandle(STD_OUTPUT_HANDLE), text.as_ptr(), text.len() as u32,
                      &mut written, core::ptr::null_mut());
    }
}

fn require(ok: bool, code: u32, what: &[u8]) {
    if ok {
        say(b"  ok    ");
        say(what);
        say(b"\n");
    } else {
        say(b"  FAIL  ");
        say(what);
        say(b"\n");
        unsafe { ExitProcess(code) };
    }
}

#[unsafe(no_mangle)]
pub extern "win64" fn start() -> ! {
    say(b"imptest: imports by ordinal, imports nobody provides\n");
    unsafe {
        // 1. By ordinal.
        require(htons(0x1234) == 0x3412, 101, b"htons, imported as ws2_32 #9, swaps bytes");
        let started = WSAStartup(0x0202, core::ptr::addr_of_mut!(WSA_DATA) as *mut u8);
        require(started == 0, 102, b"WSAStartup, imported as ws2_32 #115, returns 0");
        require(WSACleanup() == 0, 103, b"WSACleanup, imported as ws2_32 #116, returns 0");

        // 2. GetProcAddress by ordinal.
        let ws2 = LoadLibraryA(b"ws2_32.dll\0".as_ptr());
        require(!ws2.is_null(), 104, b"LoadLibraryA finds ws2_32.dll");
        let by_name = GetProcAddress(ws2, b"socket\0".as_ptr());
        let by_number = GetProcAddress(ws2, 23usize as *const u8);
        require(!by_name.is_null() && by_name == by_number, 105,
                b"GetProcAddress(ws2_32, #23) is GetProcAddress(ws2_32, \"socket\")");
        let nothing = GetProcAddress(ws2, 499usize as *const u8);
        require(nothing.is_null(), 106, b"GetProcAddress(ws2_32, #499) finds nothing");

        // 3. What DXVK looks up.
        let mut flags = 0xFFFF_FFFFu32;
        let out = GetStdHandle(STD_OUTPUT_HANDLE);
        require(GetHandleInformation(out, &mut flags) == 1 && flags == 1, 107,
                b"GetHandleInformation: the console's is for children too, as on Windows");
        SetLastError(0);
        require(GetHandleInformation(core::ptr::null_mut(), &mut flags) == 0
                    && GetLastError() == ERROR_INVALID_HANDLE, 108,
                b"GetHandleInformation(NULL) fails with ERROR_INVALID_HANDLE");

        require(SetThreadDescription(GetCurrentThread(), NAME.as_ptr()) == 0, 109,
                b"SetThreadDescription returns S_OK");
        let mut back: *mut u16 = core::ptr::null_mut();
        let got = GetThreadDescription(GetCurrentThread(), &mut back);
        let mut same = got == 0 && !back.is_null();
        if same {
            for (i, &c) in NAME.iter().enumerate() {
                if back.add(i).read() != c {
                    same = false;
                    break;
                }
            }
            LocalFree(back as *mut c_void);
        }
        require(same, 110, b"GetThreadDescription reads back \"imptest-main\"");

        let mut a = 0u64;
        let mut b = 0u64;
        let mut coarse = 0u64;
        GetSystemTimePreciseAsFileTime(&mut a);
        GetSystemTimeAsFileTime(&mut coarse);
        GetSystemTimePreciseAsFileTime(&mut b);
        // 1601 to 1970 in hundreds of nanoseconds: any real time is past it.
        const EPOCH_1970: u64 = 116_444_736_000_000_000;
        require(a > EPOCH_1970 && b >= a && coarse >= a && b >= coarse, 111,
                b"GetSystemTimePreciseAsFileTime is a FILETIME, in order with the plain one");

        // DXVK's logger: ntdll's debug output, by Wine's name.
        let ntdll = GetModuleHandleA(b"ntdll.dll\0".as_ptr());
        require(!ntdll.is_null(), 117, b"GetModuleHandleA(\"ntdll.dll\") is there");
        let out_fn = GetProcAddress(ntdll, b"__wine_dbg_output\0".as_ptr());
        require(!out_fn.is_null(), 118, b"GetProcAddress(ntdll, \"__wine_dbg_output\") finds it");
        let dbg_output: unsafe extern "C" fn(*const u8) -> i32 = core::mem::transmute(out_fn);
        let line = b"imptest: __wine_dbg_output reached the log\n\0";
        require(dbg_output(line.as_ptr()) == (line.len() - 1) as i32, 119,
                b"__wine_dbg_output returns the length it wrote");

        // 4. setupapi and version.
        let set = SetupDiGetClassDevsW(MONITOR_CLASS.as_ptr() as *const c_void, core::ptr::null(),
                                       core::ptr::null_mut(), DIGCF_PRESENT | DIGCF_DEVICEINTERFACE);
        require(!set.is_null() && set as isize != -1, 112,
                b"SetupDiGetClassDevsW gives a device information set");
        SetLastError(0);
        let found = SetupDiEnumDeviceInterfaces(
            set, core::ptr::null_mut(), MONITOR_CLASS.as_ptr() as *const c_void, 0,
            core::ptr::addr_of_mut!(INTERFACE_DATA) as *mut c_void);
        require(found == 0 && GetLastError() == ERROR_NO_MORE_ITEMS, 113,
                b"and it is empty: ERROR_NO_MORE_ITEMS at index 0");
        require(SetupDiDestroyDeviceInfoList(set) == 1, 114, b"SetupDiDestroyDeviceInfoList");

        let mut handle = 7u32;
        SetLastError(0);
        let size = GetFileVersionInfoSizeA(b"IMPTEST.EXE\0".as_ptr(), &mut handle);
        require(size == 0 && handle == 0 && GetLastError() == ERROR_RESOURCE_TYPE_NOT_FOUND, 115,
                b"GetFileVersionInfoSizeA: 0, ERROR_RESOURCE_TYPE_NOT_FOUND for a file that has no version");
        SetLastError(0);
        let size = GetFileVersionInfoSizeA(b"NOSUCH.EXE\0".as_ptr(), &mut handle);
        require(size == 0 && GetLastError() == ERROR_FILE_NOT_FOUND, 116,
                b"GetFileVersionInfoSizeA: 0, ERROR_FILE_NOT_FOUND for one that is not there");

        // 5. The trap. Nothing after this line should run.
        say(b"  calling an import nothing provides\n");
        let came_back = MuninnNoSuchFunction();
        say(b"  FAIL  it returned\n");
        ExitProcess(120 + (came_back & 7));
    }
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    unsafe { ExitProcess(199) }
}
