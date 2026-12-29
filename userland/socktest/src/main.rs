//! What a program relies on from its sockets, checked: names, options,
//! connecting without waiting, network events, datagrams, select and
//! poll, and the extension functions.
//!
//! It runs on Windows too, unchanged, and every answer it expects is one
//! Windows gave: it was run there first. All of it is between sockets of
//! this program over 127.0.0.1, so it needs no network and no card.
//!
//! One line per check. The program ends with 0 when every one passed, or
//! 100 plus how many did not.

#![no_std]
#![no_main]
#![allow(clippy::missing_safety_doc)]

mod api;
mod datagrams;
mod events;
mod extensions;
mod names;
mod readiness;
mod streams;
mod windows;

use api::*;

static mut STARTUP: [u8; 512] = [0; 512];

#[unsafe(no_mangle)]
pub extern "system" fn start() -> ! {
    unsafe {
        WSAStartup(0x0202, &raw mut STARTUP as *mut u8);
        names::run();
        streams::run();
        events::run();
        windows::run();
        readiness::run();
        datagrams::run();
        extensions::run();
    }
    finish()
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    say(b"socktest: panicked\n");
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
