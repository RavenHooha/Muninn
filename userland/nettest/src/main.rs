//! Winsock, from a Windows program's side.
//!
//! The same thing the kernel's own check does - resolve a name, open a
//! connection, ask for a page, read the reply - but through
//! `WSAStartup`, `getaddrinfo`, `socket`, `connect`, `send` and `recv`,
//! which is how a Windows program does it and is the only way to know
//! that layer is real rather than merely present.
//!
//! Then the overlapped calls against the same servers; see overlapped.rs.

#![no_std]
#![no_main]
#![allow(non_snake_case)]

mod overlapped;

use core::ffi::c_void;

type Handle = *mut c_void;

#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetStdHandle(which: u32) -> Handle;
    fn WriteConsoleA(
        handle: Handle, buffer: *const u8, to_write: u32,
        written: *mut u32, reserved: *mut c_void,
    ) -> i32;
    fn ExitProcess(code: u32) -> !;
}

#[repr(C)]
struct AddrInfo {
    flags: i32,
    family: i32,
    socktype: i32,
    protocol: i32,
    addrlen: usize,
    canonname: *const u8,
    addr: *mut c_void,
    next: *mut c_void,
}

#[link(name = "ws2_32", kind = "raw-dylib")]
unsafe extern "system" {
    fn WSAStartup(wanted: u16, data: *mut u8) -> i32;
    fn WSACleanup() -> i32;
    fn socket(family: i32, kind: i32, protocol: i32) -> usize;
    fn connect(s: usize, name: *const c_void, length: i32) -> i32;
    fn send(s: usize, buffer: *const u8, length: i32, flags: i32) -> i32;
    fn recv(s: usize, buffer: *mut u8, length: i32, flags: i32) -> i32;
    fn closesocket(s: usize) -> i32;
    fn getaddrinfo(
        node: *const u8, service: *const u8, hints: *const AddrInfo, out: *mut *mut c_void,
    ) -> i32;
    fn freeaddrinfo(info: *mut c_void);
    fn htons(value: u16) -> u16;
}

static mut OUT: Handle = core::ptr::null_mut();

// On the stack these would need `__chkstk` to probe for them and
// `memset` to clear them, and this program links neither - it has no C
// runtime at all. Static, so they are zeroed by being in the image.
static mut STARTUP: [u8; 512] = [0; 512];
static mut PAGE: [u8; 4096] = [0; 4096];

fn say(text: &str) {
    let mut written = 0u32;
    unsafe {
        WriteConsoleA(OUT, text.as_ptr(), text.len() as u32, &raw mut written,
                      core::ptr::null_mut());
    }
}

fn number(mut n: u32) {
    let mut digits = [0u8; 12];
    let mut at = digits.len();
    if n == 0 {
        at -= 1;
        digits[at] = b'0';
    }
    while n > 0 {
        at -= 1;
        digits[at] = b'0' + (n % 10) as u8;
        n /= 10;
    }
    let mut written = 0u32;
    unsafe {
        WriteConsoleA(OUT, digits[at..].as_ptr(), (digits.len() - at) as u32,
                      &raw mut written, core::ptr::null_mut());
    }
}

#[unsafe(no_mangle)]
pub extern "win64" fn start() -> ! {
    unsafe { OUT = GetStdHandle(0xFFFF_FFF5) };

    // 2.2, which is what every program asks for.
    if unsafe { WSAStartup(0x0202, (&raw mut STARTUP).cast()) } != 0 {
        say("  WSAStartup refused\n");
        unsafe { ExitProcess(50) };
    }
    say("  winsock started\n");

    let mut info: *mut c_void = core::ptr::null_mut();
    let found = unsafe {
        getaddrinfo(b"example.com\0".as_ptr(), core::ptr::null(),
                    core::ptr::null(), &raw mut info)
    };
    if found != 0 || info.is_null() {
        say("  getaddrinfo could not find it\n");
        unsafe { ExitProcess(51) };
    }
    // The address it found, which has to be given the port: a name has
    // no port in it.
    let address = unsafe {
        let a = info as *const AddrInfo;
        let sockaddr = (*a).addr as *mut u16;
        // The port sits right after the family.
        *sockaddr.add(1) = htons(80);
        (*a).addr
    };
    say("  resolved, and it has an address\n");

    let s = unsafe { socket(2, 1, 6) };
    if s == usize::MAX {
        say("  no socket\n");
        unsafe { ExitProcess(52) };
    }
    if unsafe { connect(s, address, 16) } != 0 {
        say("  it would not connect\n");
        unsafe { ExitProcess(53) };
    }
    say("  connected\n");

    let request = b"GET / HTTP/1.0\r\nHost: example.com\r\nConnection: close\r\n\r\n";
    if unsafe { send(s, request.as_ptr(), request.len() as i32, 0) } < 0 {
        say("  the request would not go\n");
        unsafe { ExitProcess(54) };
    }

    let mut have = 0usize;
    loop {
        let room = unsafe { (&raw const PAGE).as_ref().map_or(0, |p| p.len()) } - have;
        if room == 0 {
            break;
        }
        let n = unsafe {
            recv(s, (&raw mut PAGE).cast::<u8>().add(have), room as i32, 0)
        };
        if n <= 0 {
            break;
        }
        have += n as usize;
    }
    unsafe { closesocket(s) };

    say("  read ");
    number(have as u32);
    say(" bytes, beginning \"");
    let shown = have.min(15);
    let mut written = 0u32;
    unsafe {
        WriteConsoleA(OUT, (&raw const PAGE).cast::<u8>(), shown as u32, &raw mut written,
                      core::ptr::null_mut());
    }
    say("\"\n");

    let good = have > 200
        && unsafe { core::slice::from_raw_parts((&raw const PAGE).cast::<u8>(), 7) }
            == b"HTTP/1.";
    if good {
        say("  a page, over Winsock\n");
        let port = unsafe { overlapped::port() };
        let step = match unsafe { overlapped::names(port) } {
            0 => match unsafe { overlapped::page(address, port, request) } {
                0 => 0,
                n => 40 + n,
            },
            n => n,
        };
        unsafe { freeaddrinfo(info) };
        unsafe { WSACleanup() };
        if step == 0 {
            unsafe { ExitProcess(7) };
        }
        // Below 40 it is the DNS question, from 40 the page.
        say("  the overlapped calls failed at step ");
        number(step);
        say("\n");
        unsafe { ExitProcess(56) };
    }
    say("  nothing sensible came back\n");
    unsafe { ExitProcess(55) };
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    unsafe { ExitProcess(99) }
}
