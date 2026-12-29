//! What the kernel's TLS client (kernel/src/tls.rs) asks its crate for,
//! made of Winsock and kernel32 so the same file runs in a Windows
//! program: TCP, a clock, random bytes, the calendar, a root list (empty:
//! here crypt32 decides trust, never the kernel's list).

use alloc::string::String;
use alloc::vec::Vec;
use core::ffi::c_void;

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn GetTickCount64() -> u64;
    fn Sleep(ms: u32);
    pub fn GetSystemTimeAsFileTime(time: *mut u64);
}

#[repr(C)]
struct SockaddrIn {
    family: u16,
    port: u16,
    address: [u8; 4],
    zero: [u8; 8],
}

#[link(name = "ws2_32", kind = "raw-dylib")]
unsafe extern "system" {
    fn socket(family: i32, kind: i32, protocol: i32) -> usize;
    fn connect(s: usize, name: *const c_void, length: i32) -> i32;
    fn send(s: usize, buffer: *const u8, length: i32, flags: i32) -> i32;
    fn recv(s: usize, buffer: *mut u8, length: i32, flags: i32) -> i32;
    fn closesocket(s: usize) -> i32;
    fn ioctlsocket(s: usize, command: i32, argument: *mut u32) -> i32;
    fn WSAGetLastError() -> i32;
}

/// The kernel names its connections by numbers of its own; here they are
/// the socket, whose handles all fit.
pub mod socket {
    use super::*;

    pub fn kernel_connect(to: ([u8; 4], u16), _ms: u64) -> Option<u32> {
        unsafe {
            let s = super::socket(2, 1, 6);
            if s == usize::MAX {
                return None;
            }
            let to = SockaddrIn { family: 2, port: to.1.to_be(), address: to.0, zero: [0; 8] };
            if connect(s, &to as *const SockaddrIn as *const c_void, 16) != 0 {
                closesocket(s);
                return None;
            }
            // Non-blocking from here: the client polls, as the kernel's
            // calls do.
            let mut on = 1u32;
            ioctlsocket(s, 0x8004_667Eu32 as i32, &mut on);
            Some(s as u32)
        }
    }

    pub fn kernel_send(s: u32, data: &[u8]) -> usize {
        let mut sent = 0usize;
        let began = super::time::cycles();
        while sent < data.len() {
            let n = unsafe { send(s as usize, data[sent..].as_ptr(), (data.len() - sent) as i32, 0) };
            if n > 0 {
                sent += n as usize;
                continue;
            }
            // WSAEWOULDBLOCK: the send buffer is full; anything else is
            // the end of the connection.
            if unsafe { WSAGetLastError() } != 10035 || super::time::cycles() - began > 10_000 {
                break;
            }
            super::time::spin_ms(1);
        }
        sent
    }

    /// What has come, which may be nothing yet; None when no more will.
    pub fn kernel_recv(s: u32, into: &mut [u8]) -> Option<usize> {
        let n = unsafe { recv(s as usize, into.as_mut_ptr(), into.len() as i32, 0) };
        if n > 0 {
            return Some(n as usize);
        }
        (n != 0 && unsafe { WSAGetLastError() } == 10035).then_some(0)
    }

    pub fn kernel_close(s: u32) {
        unsafe { closesocket(s as usize) };
    }
}

pub mod time {
    /// Milliseconds: the client only compares and adds them.
    pub fn cycles() -> u64 {
        unsafe { super::GetTickCount64() }
    }
    pub fn ms(ms: u64) -> u64 {
        ms
    }
    pub fn spin_ms(ms: u64) {
        unsafe { super::Sleep(ms as u32) };
    }
}

pub mod random {
    pub fn trustworthy() -> bool {
        crate::hwrandom::available()
    }
    pub fn fill(into: &mut [u8]) -> bool {
        unsafe { crate::hwrandom::fill(into.as_mut_ptr(), into.len()) }
    }
}

pub mod clock {
    pub use crate::civil::days_from_civil;

    pub fn now() -> Option<u64> {
        let mut t = 0u64;
        unsafe { super::GetSystemTimeAsFileTime(&mut t) };
        Some((t / 10_000_000).saturating_sub(11_644_473_600))
    }

    pub fn text(seconds: u64) -> super::String {
        alloc::format!("{} days after 1970", seconds / 86400)
    }
}

pub mod roots {
    /// The kernel's root list, which a Windows program never consults:
    /// crypt32 decides trust here, from the machine's Windows store.
    pub struct Root {
        pub name: &'static str,
        pub der: &'static [u8],
        pub subject: &'static [u8],
    }
    pub static ALL: &[Root] = &[];
}
