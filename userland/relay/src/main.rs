//! Starts a program and carries connections from the network card to a
//! port that program has opened on the loopback address.
//!
//! A browser opens its debugging port on 127.0.0.1 and nowhere else, which
//! is right: nothing outside the machine should reach it. In the emulator
//! the only way in from the host is a port the emulator forwards to the
//! guest's card address, and a listener on 127.0.0.1 correctly does not
//! hear that. So to drive a browser on Muninn from the host, this listens
//! on every address at one port and passes each connection on to the
//! loopback port, both ways, until the program it started ends.
//!
//! ```text
//! RELAY.EXE <listen port> <loopback port> <command line of the program>
//! ```
//!
//! It is a tool for a test run, not something a boot starts.

#![no_std]
#![no_main]

use core::ffi::c_void;

type Handle = *mut c_void;
type Socket = usize;

#[repr(C)]
struct ProcessInformation {
    process: Handle,
    thread: Handle,
    process_id: u32,
    thread_id: u32,
}

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn GetStdHandle(which: u32) -> Handle;
    fn WriteFile(file: Handle, from: *const u8, length: u32, written: *mut u32, overlapped: *mut c_void) -> i32;
    fn GetCommandLineA() -> *const u8;
    fn CreateProcessA(
        application: *const u8, command_line: *mut u8, process_attributes: *mut c_void,
        thread_attributes: *mut c_void, inherit_handles: i32, flags: u32, environment: *mut c_void,
        directory: *const u8, startup: *mut c_void, info: *mut ProcessInformation,
    ) -> i32;
    fn WaitForSingleObject(handle: Handle, ms: u32) -> u32;
    fn CreateThread(security: *mut c_void, stack: usize, start: unsafe extern "system" fn(*mut c_void) -> u32, parameter: *mut c_void, flags: u32, id: *mut u32) -> Handle;
    fn CloseHandle(handle: Handle) -> i32;
    fn Sleep(ms: u32);
    fn ExitProcess(code: u32) -> !;
}

#[link(name = "ws2_32", kind = "raw-dylib")]
unsafe extern "system" {
    fn WSAStartup(version: u16, data: *mut u8) -> i32;
    fn WSAGetLastError() -> i32;
    fn socket(family: i32, kind: i32, protocol: i32) -> Socket;
    fn closesocket(s: Socket) -> i32;
    fn bind(s: Socket, name: *const u8, length: i32) -> i32;
    fn listen(s: Socket, backlog: i32) -> i32;
    fn accept(s: Socket, name: *mut u8, length: *mut i32) -> Socket;
    fn connect(s: Socket, name: *const u8, length: i32) -> i32;
    fn shutdown(s: Socket, how: i32) -> i32;
    fn send(s: Socket, at: *const u8, length: i32, flags: i32) -> i32;
    fn recv(s: Socket, at: *mut u8, length: i32, flags: i32) -> i32;
}

// The compiler calls these by name for copies and fills it does not write
// out in line, and nothing else is linked in to answer.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn memcpy(to: *mut u8, from: *const u8, n: usize) -> *mut u8 {
    let mut i = 0;
    while i < n {
        unsafe { core::ptr::write_volatile(to.add(i), core::ptr::read_volatile(from.add(i))) };
        i += 1;
    }
    to
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn memset(to: *mut u8, v: i32, n: usize) -> *mut u8 {
    let mut i = 0;
    while i < n {
        unsafe { core::ptr::write_volatile(to.add(i), v as u8) };
        i += 1;
    }
    to
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn strlen(text: *const u8) -> usize {
    let mut n = 0;
    while unsafe { core::ptr::read_volatile(text.add(n)) } != 0 {
        n += 1;
    }
    n
}

const INVALID: Socket = usize::MAX;
const AF_INET: i32 = 2;
const SOCK_STREAM: i32 = 1;
const SD_SEND: i32 = 1;

fn say(text: &[u8]) {
    let mut written = 0u32;
    unsafe {
        WriteFile(GetStdHandle(-11i32 as u32), text.as_ptr(), text.len() as u32, &mut written, core::ptr::null_mut());
    }
}

fn say_number(mut n: u32) {
    let mut digits = [0u8; 10];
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
}

/// An IPv4 socket address: family, port and address in network order.
fn address(ip: [u8; 4], port: u16) -> [u8; 16] {
    let mut a = [0u8; 16];
    a[0] = AF_INET as u8;
    a[2..4].copy_from_slice(&port.to_be_bytes());
    a[4..8].copy_from_slice(&ip);
    a
}

/// One direction of one connection: everything read from the first socket
/// is written to the second, and the end of the first is passed on.
unsafe extern "system" fn carry(pair: *mut c_void) -> u32 {
    let pair = pair as usize;
    let (from, to) = (pair >> 32, pair & 0xFFFF_FFFF);
    // Under a page, so the compiler asks for no stack probe: there is no C
    // runtime here to supply one.
    let mut block = [0u8; 3072];
    unsafe {
        loop {
            let got = recv(from, block.as_mut_ptr(), block.len() as i32, 0);
            if got <= 0 {
                break;
            }
            let mut sent = 0;
            while sent < got {
                let n = send(to, block.as_ptr().add(sent as usize), got - sent, 0);
                if n <= 0 {
                    shutdown(from, SD_SEND);
                    return 1;
                }
                sent += n;
            }
        }
        shutdown(to, SD_SEND);
    }
    0
}

/// Both directions of one connection, then both sockets closed.
unsafe extern "system" fn serve(pair: *mut c_void) -> u32 {
    let pair = pair as usize;
    let (outside, inside) = (pair >> 32, pair & 0xFFFF_FFFF);
    unsafe {
        let back = CreateThread(core::ptr::null_mut(), 0, carry, ((inside << 32) | outside) as *mut c_void, 0, core::ptr::null_mut());
        carry(((outside << 32) | inside) as *mut c_void);
        if !back.is_null() {
            WaitForSingleObject(back, 0xFFFF_FFFF);
            CloseHandle(back);
        }
        closesocket(outside);
        closesocket(inside);
    }
    0
}

struct Ports {
    listen: u16,
    target: u16,
}

/// Accepts on every address and hands each connection to a thread.
unsafe extern "system" fn door(ports: *mut c_void) -> u32 {
    let ports = unsafe { &*(ports as *const Ports) };
    unsafe {
        let l = socket(AF_INET, SOCK_STREAM, 6);
        let at = address([0, 0, 0, 0], ports.listen);
        if l == INVALID || bind(l, at.as_ptr(), 16) != 0 || listen(l, 8) != 0 {
            say(b"relay: WRONG - cannot listen, error ");
            say_number(WSAGetLastError() as u32);
            say(b"\n");
            return 1;
        }
        say(b"relay: listening on port ");
        say_number(ports.listen as u32);
        say(b" for 127.0.0.1:");
        say_number(ports.target as u32);
        say(b"\n");
        loop {
            let outside = accept(l, core::ptr::null_mut(), core::ptr::null_mut());
            if outside == INVALID {
                Sleep(100);
                continue;
            }
            let inside = socket(AF_INET, SOCK_STREAM, 6);
            let to = address([127, 0, 0, 1], ports.target);
            if inside == INVALID || connect(inside, to.as_ptr(), 16) != 0 {
                // The program has not opened its port yet, or has closed
                // it: the caller sees a connection that ends at once and
                // tries again.
                say(b"relay: nobody at the loopback port yet\n");
                if inside != INVALID {
                    closesocket(inside);
                }
                closesocket(outside);
                continue;
            }
            // Socket numbers here are small, so two fit in one pointer.
            let t = CreateThread(core::ptr::null_mut(), 0, serve, ((outside << 32) | inside) as *mut c_void, 0, core::ptr::null_mut());
            if t.is_null() {
                closesocket(inside);
                closesocket(outside);
            } else {
                CloseHandle(t);
            }
        }
    }
}

/// The next word of a command line and what follows it.
fn word(line: &[u8]) -> (&[u8], &[u8]) {
    let start = line.iter().position(|b| *b != b' ').unwrap_or(line.len());
    let line = &line[start..];
    let end = line.iter().position(|b| *b == b' ').unwrap_or(line.len());
    (&line[..end], &line[end..])
}

fn number(text: &[u8]) -> Option<u16> {
    if text.is_empty() {
        return None;
    }
    let mut n = 0u32;
    for b in text {
        if !b.is_ascii_digit() {
            return None;
        }
        n = n * 10 + (*b - b'0') as u32;
        if n > 65535 {
            return None;
        }
    }
    Some(n as u16)
}

static mut PORTS: Ports = Ports { listen: 0, target: 0 };
static mut COMMAND: [u8; 4096] = [0; 4096];

#[unsafe(no_mangle)]
pub extern "win64" fn start() -> ! {
    unsafe {
        let line = GetCommandLineA();
        let mut length = 0;
        while *line.add(length) != 0 {
            length += 1;
        }
        let line = core::slice::from_raw_parts(line, length);
        let (_own, rest) = word(line);
        let (first, rest) = word(rest);
        let (second, rest) = word(rest);
        let (Some(from), Some(to)) = (number(first), number(second)) else {
            say(b"usage: RELAY.EXE <listen port> <loopback port> <command line>\n");
            ExitProcess(2)
        };
        let command = &rest[rest.iter().position(|b| *b != b' ').unwrap_or(rest.len())..];
        if command.is_empty() || command.len() >= 4095 {
            say(b"usage: RELAY.EXE <listen port> <loopback port> <command line>\n");
            ExitProcess(2)
        }
        let mut data = [0u8; 512];
        if WSAStartup(0x0202, data.as_mut_ptr()) != 0 {
            say(b"relay: WRONG - no Winsock\n");
            ExitProcess(3)
        }
        let ports = &raw mut PORTS;
        (*ports).listen = from;
        (*ports).target = to;
        let t = CreateThread(core::ptr::null_mut(), 0, door, ports as *mut c_void, 0, core::ptr::null_mut());
        if t.is_null() {
            say(b"relay: WRONG - no thread\n");
            ExitProcess(4)
        }

        // CreateProcess may write into the command line it is given, so it
        // gets a copy of its own.
        let copy = &raw mut COMMAND;
        (&mut (*copy))[..command.len()].copy_from_slice(command);
        let mut startup = [104u64, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
        let mut info = ProcessInformation {
            process: core::ptr::null_mut(),
            thread: core::ptr::null_mut(),
            process_id: 0,
            thread_id: 0,
        };
        if CreateProcessA(core::ptr::null(), copy as *mut u8, core::ptr::null_mut(), core::ptr::null_mut(), 0, 0,
                          core::ptr::null_mut(), core::ptr::null(), startup.as_mut_ptr() as *mut c_void, &mut info) == 0 {
            say(b"relay: WRONG - the program did not start\n");
            ExitProcess(5)
        }
        say(b"relay: the program started\n");
        WaitForSingleObject(info.process, 0xFFFF_FFFF);
        say(b"relay: the program ended\n");
        ExitProcess(0)
    }
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    unsafe { ExitProcess(101) }
}
