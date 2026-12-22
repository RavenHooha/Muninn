//! A program that uses the graphics card.
//!
//! The first one. Everything before this that the card did, the kernel
//! asked of it. This asks for a channel of its own, memory the card and
//! the program both see, and has the card write numbers into that
//! memory from a pushbuffer the program wrote - then checks them with
//! its own eyes, which is the only witness that counts.
//!
//! The steps are chosen to catch what a driver gets wrong quietly:
//!
//! 1. One buffer, one submission: the channel, the mapping, the fence.
//! 2. A second buffer, mapped while the channel is live. First the old
//!    buffer is used again (2a) - if that faults, mapping the new one
//!    broke the tables in general - and then the new one (2b) - if only
//!    that faults, it is the new page's translation.
//! 3. The first buffer freed, and the second used again: freeing waits
//!    for the card and changes the tables again.
//! 4. A pushbuffer address that is not this program's: refused, not run.
//! 5. Closed.
//!
//! Exit 0 is all of it; each step has its own code otherwise. Exit 3 is
//! "no card to use", which is the answer in an emulator.

#![no_std]
#![no_main]

use core::ffi::c_void;

type Handle = *mut c_void;

#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetStdHandle(which: u32) -> Handle;
    fn WriteConsoleA(handle: Handle, buffer: *const u8, to_write: u32,
                     written: *mut u32, reserved: *mut c_void) -> i32;
    fn ExitProcess(code: u32) -> !;
}

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn muninn_gpu(what: u64, a: u64, b: u64) -> u64;
}

const STD_OUTPUT_HANDLE: u32 = -11i32 as u32;
const REFUSED: u64 = u64::MAX;

const OPEN: u64 = 0;
const MEMORY: u64 = 1;
const FREE: u64 = 2;
const SUBMIT: u64 = 3;
const WAIT: u64 = 4;
const CLOSE: u64 = 5;
const MODE: u64 = 6;

fn say(text: &[u8]) {
    let mut written = 0u32;
    unsafe {
        WriteConsoleA(GetStdHandle(STD_OUTPUT_HANDLE), text.as_ptr(), text.len() as u32,
                      &mut written, core::ptr::null_mut());
    }
}

fn hex(v: u64) {
    let mut b = [0u8; 18];
    b[0] = b'0';
    b[1] = b'x';
    let mut n = 0;
    let mut started = false;
    for i in (0..16).rev() {
        let d = ((v >> (i * 4)) & 0xf) as u8;
        if d != 0 || started || i == 0 {
            started = true;
            b[2 + n] = if d < 10 { b'0' + d } else { b'a' + d - 10 };
            n += 1;
        }
    }
    say(&b[..2 + n]);
}

fn fail(code: u32, what: &[u8]) -> ! {
    say(b"  WRONG: ");
    say(what);
    say(b"\n");
    unsafe { ExitProcess(code) }
}

/// Six words that have the card's host write `payload` at `target`: the
/// semaphore address, the payload, and RELEASE - NVIDIA's host class
/// methods 0x5c..0x6c, one incrementing header for all five.
fn release(at: *mut u32, target: u64, payload: u32) {
    let words = [
        (1 << 29) | (5 << 16) | (0x5c >> 2),
        (target & 0xffff_fffc) as u32,
        ((target >> 32) & 0xff) as u32,
        payload,
        0,
        1,
    ];
    for (i, w) in words.iter().enumerate() {
        unsafe { core::ptr::write_volatile(at.add(i), *w) };
    }
}

/// Memory for the card: (program address, card address).
fn memory(bytes: u64) -> Option<(u64, u64)> {
    let mut out = [0u64; 2];
    let r = unsafe { muninn_gpu(MEMORY, bytes, out.as_mut_ptr() as u64) };
    (r != REFUSED).then_some((out[0], out[1]))
}

/// Write a release into `push`, submit it, wait for its fence, and read
/// the target with the processor.
fn round(push: (u64, u64), target: (u64, u64), payload: u32) -> Result<u64, u32> {
    release(push.0 as *mut u32, target.1, payload);
    unsafe { core::ptr::write_volatile(target.0 as *mut u32, 0) };
    let fence = unsafe { muninn_gpu(SUBMIT, push.1, 6) };
    if fence == REFUSED {
        return Err(1);
    }
    if unsafe { muninn_gpu(WAIT, fence, 2000) } == REFUSED {
        return Err(2);
    }
    let got = unsafe { core::ptr::read_volatile(target.0 as *const u32) };
    if got != payload {
        return Err(3);
    }
    Ok(fence)
}

fn report(step: &[u8], payload: u32, fence: u64) {
    say(step);
    say(b": the card wrote ");
    hex(payload as u64);
    say(b", seen by the program; fence ");
    hex(fence);
    say(b"\n");
}

/// One invalidate mode on a channel of its own: a page used, a page
/// mapped beside it, the new page used. Whether the new page worked.
fn trial(mode: u64) -> bool {
    if unsafe { muninn_gpu(OPEN, 0, 0) } == REFUSED || unsafe { muninn_gpu(MODE, mode, 0) } == REFUSED {
        return false;
    }
    let ok = (|| {
        let a = memory(4096)?;
        round(a, (a.0 + 0x800, a.1 + 0x800), 0x7e57_0000 | mode as u32 * 2).ok()?;
        let b = memory(4096)?;
        round(b, (b.0 + 0x800, b.1 + 0x800), 0x7e57_0001 | mode as u32 * 2).ok()?;
        Some(())
    })().is_some();
    unsafe { muninn_gpu(CLOSE, 0, 0) };
    ok
}

#[unsafe(no_mangle)]
pub extern "win64" fn start() -> ! {
    say(b"gputest: a program asks the card for a channel\n");
    if unsafe { muninn_gpu(OPEN, 0, 0) } == REFUSED {
        say(b"  no channel - there is no card to use here.\n");
        unsafe { ExitProcess(3) }
    }
    unsafe { muninn_gpu(CLOSE, 0, 0) };

    // Which TLB invalidate makes a page mapped beside a used one
    // visible: each mode on its own channel, a failure costing two
    // seconds and that channel.
    // The TLB invalidate is now a submission of its own, waited for,
    // naming this channel's page directory (0) or every one (1).
    for mode in 0..2u64 {
        say(b"  invalidate mode ");
        hex(mode);
        say(if trial(mode) { b": the new page worked\n" } else { b": the new page FAILED\n" });
    }

    if unsafe { muninn_gpu(OPEN, 0, 0) } == REFUSED {
        say(b"  no channel - there is no card to use here.\n");
        unsafe { ExitProcess(3) }
    }

    // 1. One buffer: the pushbuffer at its start, the target at 0x800.
    let Some(a) = memory(4096) else { fail(10, b"no memory for the first buffer") };
    say(b"  memory: program ");
    hex(a.0);
    say(b", card ");
    hex(a.1);
    say(b"\n");
    match round(a, (a.0 + 0x800, a.1 + 0x800), 0x9e70_0001) {
        Ok(f) => report(b"  1. one buffer", 0x9e70_0001, f),
        Err(e) => fail(10 + e, b"the first submission"),
    }

    // 2. A second buffer, mapped while the channel runs: the old one
    // used again first, then the new one.
    let Some(b) = memory(4096) else { fail(20, b"no memory for the second buffer") };
    say(b"  memory: program ");
    hex(b.0);
    say(b", card ");
    hex(b.1);
    say(b"\n");
    match round(a, (a.0 + 0x804, a.1 + 0x804), 0x9e70_002a) {
        Ok(f) => report(b"  2a. the old buffer, after a new mapping", 0x9e70_002a, f),
        Err(e) => fail(24 + e, b"the OLD buffer after a new mapping"),
    }
    match round(b, (b.0 + 0x800, b.1 + 0x800), 0x9e70_002b) {
        Ok(f) => report(b"  2b. the new buffer", 0x9e70_002b, f),
        Err(e) => fail(20 + e, b"the NEW buffer on a live channel"),
    }

    // 3. The first one freed; the second used again.
    if unsafe { muninn_gpu(FREE, a.0, 0) } == REFUSED {
        fail(30, b"the first buffer would not free");
    }
    match round(b, (b.0 + 0x804, b.1 + 0x804), 0x9e70_0003) {
        Ok(f) => report(b"  3. after a free", 0x9e70_0003, f),
        Err(e) => fail(30 + e, b"the submission after a free"),
    }

    // 4. Not ours: refused before it reaches the card.
    if unsafe { muninn_gpu(SUBMIT, 0x1234_5000, 6) } != REFUSED {
        fail(40, b"a pushbuffer outside this program's memory was accepted");
    }
    if unsafe { muninn_gpu(SUBMIT, a.1, 6) } != REFUSED {
        fail(41, b"a pushbuffer in freed memory was accepted");
    }
    say(b"  4. a pushbuffer that is not this program's: refused\n");

    // 5. Closed.
    if unsafe { muninn_gpu(CLOSE, 0, 0) } == REFUSED {
        fail(50, b"the channel would not close cleanly");
    }
    say(b"  5. closed. A program used the card.\n");
    unsafe { ExitProcess(0) }
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    unsafe { ExitProcess(101) }
}
