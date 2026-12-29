//! How fast the network is, as a program sees it.
//!
//! ```text
//! NETSPEED.EXE get <host> <port> <path>        how fast one file comes
//! NETSPEED.EXE put <host> <port> <path> <MiB>  how fast that much goes
//! NETSPEED.EXE ask <host> <port> <path>        how long an answer takes
//! NETSPEED.EXE self <MiB>                      to itself, over 127.0.0.1
//! ```
//!
//! Plain HTTP/1.0 and one connection. It runs on Windows too, unchanged,
//! which is what to compare with.

#![no_std]
#![no_main]

use core::ffi::c_void;
use core::ptr::{null, null_mut};

#[repr(C)]
struct Info {
    flags: i32,
    family: i32,
    kind: i32,
    protocol: i32,
    length: usize,
    name: *mut u8,
    address: *const u8,
    next: *mut Info,
}

#[link(name = "ws2_32", kind = "raw-dylib")]
unsafe extern "system" {
    fn WSAStartup(version: u16, data: *mut u8) -> i32;
    fn WSAGetLastError() -> i32;
    fn socket(family: i32, kind: i32, protocol: i32) -> usize;
    fn closesocket(s: usize) -> i32;
    fn bind(s: usize, name: *const u8, length: i32) -> i32;
    fn listen(s: usize, backlog: i32) -> i32;
    fn accept(s: usize, name: *mut u8, length: *mut i32) -> usize;
    fn connect(s: usize, name: *const u8, length: i32) -> i32;
    fn shutdown(s: usize, how: i32) -> i32;
    fn send(s: usize, at: *const u8, length: i32, flags: i32) -> i32;
    fn recv(s: usize, at: *mut u8, length: i32, flags: i32) -> i32;
    fn getsockname(s: usize, name: *mut u8, length: *mut i32) -> i32;
    fn getaddrinfo(name: *const u8, service: *const u8, hints: *const Info, out: *mut *mut Info) -> i32;
}

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn GetStdHandle(which: u32) -> *mut c_void;
    fn WriteFile(file: *mut c_void, from: *const u8, length: u32, written: *mut u32, overlapped: *mut c_void) -> i32;
    fn ExitProcess(code: u32) -> !;
    fn GetCommandLineA() -> *const u8;
    fn QueryPerformanceCounter(out: *mut i64) -> i32;
    fn QueryPerformanceFrequency(out: *mut i64) -> i32;
    fn CreateThread(security: *mut c_void, stack: usize, start: unsafe extern "system" fn(*mut c_void) -> u32, parameter: *mut c_void, flags: u32, id: *mut u32) -> *mut c_void;
}

const CHUNK: usize = 64 << 10;
static mut BUFFER: [u8; CHUNK] = [0; CHUNK];
static mut OUTGOING: [u8; CHUNK] = [0x5A; CHUNK];
static mut STARTUP: [u8; 512] = [0; 512];

/// A line being put together.
struct Line {
    text: [u8; 256],
    n: usize,
}

impl Line {
    fn new() -> Line {
        Line { text: [0; 256], n: 0 }
    }
    fn put(mut self, s: &[u8]) -> Line {
        for &b in s {
            if self.n < self.text.len() {
                self.text[self.n] = b;
                self.n += 1;
            }
        }
        self
    }
    fn number(self, v: u64) -> Line {
        let mut digits = [0u8; 20];
        let mut at = 20;
        let mut v = v;
        loop {
            at -= 1;
            digits[at] = b'0' + (v % 10) as u8;
            v /= 10;
            if v == 0 {
                break;
            }
        }
        self.put(&digits[at..])
    }
    /// `v` thousandths.
    fn thousandths(self, v: u64) -> Line {
        let rest = v % 1000;
        self.number(v / 1000).put(&[b'.', b'0' + (rest / 100) as u8, b'0' + (rest / 10 % 10) as u8, b'0' + (rest % 10) as u8])
    }
    fn say(self) {
        let mut written = 0;
        unsafe { WriteFile(GetStdHandle(-11i32 as u32), self.text.as_ptr(), self.n as u32, &mut written, null_mut()) };
    }
}

fn micros() -> u64 {
    let (mut now, mut per) = (0i64, 1i64);
    unsafe {
        QueryPerformanceCounter(&mut now);
        QueryPerformanceFrequency(&mut per);
    }
    (now as u128 * 1_000_000 / per.max(1) as u128) as u64
}

fn give_up(what: &[u8]) -> ! {
    let code = unsafe { WSAGetLastError() };
    Line::new().put(b"netspeed: ").put(what).put(b", error ").number(code as u64).put(b"\n").say();
    unsafe { ExitProcess(1) }
}

/// The words of the command line, with a zero after each.
struct Words {
    text: [u8; 512],
    at: [usize; 8],
    n: usize,
}

fn words() -> Words {
    let mut w = Words { text: [0; 512], at: [0; 8], n: 0 };
    let line = unsafe { GetCommandLineA() };
    let (mut i, mut inside, mut quoted) = (0, false, false);
    while i < w.text.len() - 1 {
        let c = unsafe { line.add(i).read_volatile() };
        if c == 0 {
            break;
        }
        if c == b'"' {
            quoted = !quoted;
        } else if c == b' ' && !quoted {
            inside = false;
        } else {
            if !inside && w.n < w.at.len() {
                w.at[w.n] = i;
                w.n += 1;
            }
            inside = true;
            w.text[i] = c;
        }
        i += 1;
    }
    w
}

impl Words {
    fn get(&self, i: usize) -> &[u8] {
        if i >= self.n {
            return b"";
        }
        let from = &self.text[self.at[i]..];
        &from[..from.iter().position(|&b| b == 0).unwrap_or(0)]
    }
    fn number(&self, i: usize) -> u64 {
        self.get(i).iter().filter(|b| b.is_ascii_digit()).fold(0, |v, b| v * 10 + (b - b'0') as u64)
    }
}

/// Connected to whoever the words name.
fn reach(w: &Words) -> usize {
    let hints = Info { flags: 0, family: 2, kind: 1, protocol: 6, length: 0, name: null_mut(), address: null(), next: null_mut() };
    let mut found: *mut Info = null_mut();
    if w.n < 5 {
        Line::new().put(b"netspeed: get|put|ask <host> <port> <path> [MiB], or self <MiB>\n").say();
        unsafe { ExitProcess(2) };
    }
    // Safety: each word has a zero after it.
    unsafe {
        if getaddrinfo(w.text.as_ptr().add(w.at[2]), w.text.as_ptr().add(w.at[3]), &hints, &mut found) != 0 || found.is_null() {
            give_up(b"nobody of that name");
        }
        let s = socket(2, 1, 6);
        if connect(s, (*found).address, (*found).length as i32) != 0 {
            give_up(b"could not connect");
        }
        s
    }
}

fn say_all(s: usize, bytes: &[u8]) {
    let mut done = 0;
    while done < bytes.len() {
        let n = unsafe { send(s, bytes.as_ptr().add(done), (bytes.len() - done) as i32, 0) };
        if n <= 0 {
            give_up(b"could not send");
        }
        done += n as usize;
    }
}

fn request(s: usize, w: &Words, method: &[u8], length: Option<u64>) {
    let mut l = Line::new().put(method).put(b" ").put(w.get(4)).put(b" HTTP/1.0\r\nHost: ").put(w.get(2)).put(b"\r\n");
    if let Some(n) = length {
        l = l.put(b"Content-Length: ").number(n).put(b"\r\n");
    }
    l = l.put(b"\r\n");
    say_all(s, &l.text[..l.n]);
}

/// Everything until the other end is done. How much, when the first of it
/// came, and what its first line was.
fn take(s: usize) -> (u64, u64, Line) {
    let (mut all, mut first) = (0u64, 0);
    let mut status = Line::new();
    loop {
        let n = unsafe { recv(s, &raw mut BUFFER as *mut u8, CHUNK as i32, 0) };
        if n < 0 {
            give_up(b"it broke off");
        }
        if n == 0 && all == 0 {
            give_up(b"it closed without a word");
        }
        if n == 0 {
            return (all, first, status);
        }
        if all == 0 {
            first = micros();
            let got = unsafe { core::slice::from_raw_parts(&raw const BUFFER as *const u8, (n as usize).min(60)) };
            status = status.put(&got[..got.iter().position(|&b| b == b'\r').unwrap_or(got.len())]);
        }
        all += n as u64;
    }
}

fn result(what: &[u8], bytes: u64, us: u64) {
    let us = us.max(1);
    Line::new().put(b"netspeed: ").put(what).put(b" ").number(bytes).put(b" bytes in ").thousandths(us / 1000)
        .put(b" s: ").thousandths(bytes * 1000 / us).put(b" MB/s, ").number(bytes * 8 / us).put(b" Mbit/s\n").say();
}

unsafe extern "system" fn swallow(listener: *mut c_void) -> u32 {
    let s = unsafe { accept(listener as usize, null_mut(), null_mut()) };
    let (all, ..) = take(s);
    unsafe { send(s, all.to_le_bytes().as_ptr(), 8, 0) };
    0
}

fn to_itself(mib: u64) {
    unsafe {
        let l = socket(2, 1, 6);
        let mut name = [2u8, 0, 0, 0, 127, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0];
        let mut n = 16;
        if bind(l, name.as_ptr(), 16) != 0 || listen(l, 1) != 0 || getsockname(l, name.as_mut_ptr(), &mut n) != 0 {
            give_up(b"could not listen");
        }
        CreateThread(null_mut(), 0, swallow, l as *mut c_void, 0, null_mut());
        let s = socket(2, 1, 6);
        if connect(s, name.as_ptr(), 16) != 0 {
            give_up(b"could not connect");
        }
        let began = micros();
        for _ in 0..mib * 16 {
            say_all(s, &*(&raw const OUTGOING));
        }
        shutdown(s, 1);
        let mut told = [0u8; 8];
        recv(s, told.as_mut_ptr(), 8, 0);
        result(b"to itself", u64::from_le_bytes(told), micros() - began);
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn start() -> ! {
    unsafe { WSAStartup(0x0202, &raw mut STARTUP as *mut u8) };
    let w = words();
    match w.get(1) {
        b"self" => to_itself(w.number(2).max(1)),
        b"put" => {
            let mib = w.number(5).max(1);
            let s = reach(&w);
            let began = micros();
            request(s, &w, b"POST", Some(mib << 20));
            for _ in 0..mib * 16 {
                say_all(s, unsafe { &*(&raw const OUTGOING) });
            }
            let (_, first, status) = take(s);
            Line::new().put(b"netspeed: ").put(&status.text[..status.n]).put(b"\n").say();
            result(b"sent", mib << 20, first - began);
        }
        b"ask" => {
            // Each on a connection of its own, one after the other.
            const TIMES: u64 = 20;
            let (mut joined, mut answered, mut worst) = (0, 0, 0);
            for _ in 0..TIMES {
                let began = micros();
                let s = reach(&w);
                let connected = micros();
                request(s, &w, b"GET", None);
                let (_, first, _) = take(s);
                unsafe { closesocket(s) };
                joined += connected - began;
                answered += first - connected;
                worst = worst.max(first - began);
            }
            Line::new().put(b"netspeed: connected in ").thousandths(joined / TIMES).put(b" ms, answered in ")
                .thousandths(answered / TIMES).put(b" ms, both at worst ").thousandths(worst).put(b" ms\n").say();
        }
        _ => {
            let s = reach(&w);
            request(s, &w, b"GET", None);
            let (all, first, status) = take(s);
            Line::new().put(b"netspeed: ").put(&status.text[..status.n]).put(b"\n").say();
            result(b"got", all, micros() - first);
        }
    }
    unsafe { ExitProcess(0) }
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    Line::new().put(b"netspeed: panicked\n").say();
    unsafe { ExitProcess(99) }
}

// There is no C runtime under this program to provide these.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn memcpy(to: *mut u8, from: *const u8, n: usize) -> *mut u8 {
    for i in 0..n {
        unsafe { to.add(i).write_volatile(from.add(i).read_volatile()) };
    }
    to
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn memset(to: *mut u8, v: i32, n: usize) -> *mut u8 {
    for i in 0..n {
        unsafe { to.add(i).write_volatile(v as u8) };
    }
    to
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
