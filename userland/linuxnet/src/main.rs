//! Sockets, from a Linux program's side.
//!
//! The same conversation the Windows program has over Winsock, by the
//! other route: `socket` 41, `connect` 42, `write`, `read`, `close` -
//! the real Linux numbers against the real Linux convention, reaching
//! the same kernel sockets. If one of these two worked and the other did
//! not, the stack would have been built into one API's shape, which is
//! the thing putting it in the kernel was meant to avoid.
//!
//! No libc, so the address is written out by hand rather than resolved:
//! what is being tested here is the socket calls, not a resolver.

#![no_std]
#![no_main]

use core::arch::asm;

const READ: u64 = 0;
const WRITE: u64 = 1;
const CLOSE: u64 = 3;
const SOCKET: u64 = 41;
const CONNECT: u64 = 42;
const EXIT_GROUP: u64 = 231;

const STDOUT: u64 = 1;

#[inline(always)]
unsafe fn syscall3(nr: u64, a: u64, b: u64, c: u64) -> i64 {
    let out: i64;
    unsafe {
        asm!(
            "syscall",
            inlateout("rax") nr => out,
            in("rdi") a,
            in("rsi") b,
            in("rdx") c,
            lateout("rcx") _,
            lateout("r11") _,
            options(nostack),
        );
    }
    out
}

fn say(text: &str) {
    unsafe { syscall3(WRITE, STDOUT, text.as_ptr() as u64, text.len() as u64) };
}

fn number(mut n: u64) {
    let mut digits = [0u8; 20];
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
    unsafe {
        syscall3(WRITE, STDOUT, digits[at..].as_ptr() as u64, (digits.len() - at) as u64)
    };
}

/// `sockaddr_in`, laid out as Linux lays it out.
#[repr(C)]
struct SockAddrIn {
    family: u16,
    port: u16,
    address: [u8; 4],
    zero: [u8; 8],
}

static mut WHERE: SockAddrIn = SockAddrIn {
    family: 2,
    // Port 80, written the way the wire wants it.
    port: 0x5000,
    address: [0; 4],
    zero: [0; 8],
};
static mut PAGE: [u8; 4096] = [0; 4096];

#[unsafe(no_mangle)]
pub extern "C" fn _start() -> ! {
    say("  asking for a socket\n");
    // AF_INET, SOCK_STREAM, TCP.
    let s = unsafe { syscall3(SOCKET, 2, 1, 6) };
    if s < 0 {
        say("  no socket\n");
        unsafe { syscall3(EXIT_GROUP, 50, 0, 0) };
        loop {}
    }

    // Written out rather than resolved: what is being tested here is the
    // socket calls, and a program with no libc has no resolver. One of
    // the addresses example.com answers on - a different server at the
    // same address will still complete an exchange and say something
    // else, which is why what is checked below is that a web server
    // answered rather than what it said.
    unsafe { WHERE.address = [172, 66, 147, 243] };
    say("  connecting\n");
    let joined = unsafe {
        syscall3(CONNECT, s as u64, (&raw const WHERE) as u64, 16)
    };
    if joined < 0 {
        say("  it would not connect: ");
        number((-joined) as u64);
        say("\n");
        unsafe { syscall3(EXIT_GROUP, 51, 0, 0) };
        loop {}
    }
    say("  connected\n");

    let request = b"GET / HTTP/1.0\r\nHost: example.com\r\nConnection: close\r\n\r\n";
    let sent = unsafe {
        syscall3(WRITE, s as u64, request.as_ptr() as u64, request.len() as u64)
    };
    if sent < 0 {
        say("  the request would not go\n");
        unsafe { syscall3(EXIT_GROUP, 52, 0, 0) };
        loop {}
    }

    let mut have = 0usize;
    loop {
        let room = 4096 - have;
        if room == 0 {
            break;
        }
        let n = unsafe {
            syscall3(READ, s as u64, (&raw mut PAGE).cast::<u8>().add(have) as u64,
                     room as u64)
        };
        if n <= 0 {
            break;
        }
        have += n as usize;
    }
    unsafe { syscall3(CLOSE, s as u64, 0, 0) };

    say("  read ");
    number(have as u64);
    say(" bytes, beginning \"");
    let shown = have.min(15);
    unsafe {
        syscall3(WRITE, STDOUT, (&raw const PAGE) as u64, shown as u64);
    }
    say("\"\n");

    let good = have > 200
        && unsafe { core::slice::from_raw_parts((&raw const PAGE).cast::<u8>(), 7) }
            == b"HTTP/1.";
    if good {
        say("  a web server answered, over the Linux socket calls\n");
        unsafe { syscall3(EXIT_GROUP, 7, 0, 0) };
    } else {
        say("  nothing sensible came back\n");
        unsafe { syscall3(EXIT_GROUP, 53, 0, 0) };
    }
    loop {}
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    unsafe { syscall3(EXIT_GROUP, 99, 0, 0) };
    loop {}
}
