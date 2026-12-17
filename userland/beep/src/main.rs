//! A program that makes a sound.
//!
//! Not the kernel making a sound - the kernel has been able to do that
//! for a while, and a kernel beeping at you is a demo. This is a
//! separate program, compiled by a Windows toolchain that has never
//! heard of this system, reaching the speakers the way a Windows
//! program reaches a device: `CreateFileA` on a device name, then
//! `WriteFile` in a loop, then `CloseHandle`.
//!
//! Nothing in here knows what an HD Audio codec is, how many speaker
//! pins the laptop has, or which of them the board actually wired. That
//! is the point of a device.
//!
//! ## The loop is the interesting part
//!
//! `WriteFile` to this device takes what it can and reports how much.
//! That is not a failure and it is not unusual - the hardware consumes
//! 192,000 bytes a second and nothing can hurry it, so a program that
//! generates faster than that *must* be told to wait. A program that
//! ignores the returned count and assumes the whole buffer went writes
//! the next chunk over the top of the one still playing, and the result
//! is a buzz rather than a tone.

#![no_std]
#![no_main]

use core::ffi::c_void;

type Handle = *mut c_void;

#[link(name = "kernel32")]
unsafe extern "system" {
    fn CreateFileA(
        name: *const u8,
        access: u32,
        share: u32,
        security: *mut c_void,
        disposition: u32,
        flags: u32,
        template: Handle,
    ) -> Handle;
    fn WriteFile(
        handle: Handle,
        buffer: *const u8,
        to_write: u32,
        written: *mut u32,
        overlapped: *mut c_void,
    ) -> i32;
    fn CloseHandle(handle: Handle) -> i32;
    fn GetStdHandle(which: u32) -> Handle;
    fn WriteConsoleA(
        handle: Handle,
        buffer: *const u8,
        to_write: u32,
        written: *mut u32,
        reserved: *mut c_void,
    ) -> i32;
    fn GetCommandLineA() -> *const u8;
    fn Sleep(ms: u32);
    fn ExitProcess(code: u32) -> !;
}

const GENERIC_WRITE: u32 = 0x4000_0000;
const OPEN_EXISTING: u32 = 3;
const STD_OUTPUT_HANDLE: u32 = -11i32 as u32;
const INVALID: isize = -1;

fn say(text: &[u8]) {
    unsafe {
        let out = GetStdHandle(STD_OUTPUT_HANDLE);
        let mut put = 0u32;
        WriteConsoleA(out, text.as_ptr(), text.len() as u32, &mut put,
            core::ptr::null_mut());
    }
}

/// A sine by Bhaskara's approximation, in integers, because this
/// program has no floating point and wants none.
fn sine(phase: u32, period: u32, amplitude: i32) -> i16 {
    let half = (period / 2).max(1) as i64;
    let p = (phase as i64) % (half * 2);
    let (n, sign) = if p < half { (p, 1i64) } else { (p - half, -1i64) };
    let u = n * (half - n);
    let v = (16 * u * amplitude as i64) / (5 * half * half - 4 * u);
    (sign * v) as i16
}

/// Decimal, for saying how it went.
fn number(mut v: u64, into: &mut [u8; 20]) -> usize {
    if v == 0 {
        into[0] = b'0';
        return 1;
    }
    let mut digits = [0u8; 20];
    let mut n = 0;
    while v > 0 {
        digits[n] = b'0' + (v % 10) as u8;
        v /= 10;
        n += 1;
    }
    for i in 0..n {
        into[i] = digits[n - 1 - i];
    }
    n
}

/// One number off the command line, if there is one.
fn argument() -> Option<u32> {
    unsafe {
        let line = GetCommandLineA();
        if line.is_null() {
            return None;
        }
        let mut i = 0usize;
        // Past the program's own name.
        while *line.add(i) != 0 && *line.add(i) != b' ' {
            i += 1;
        }
        while *line.add(i) == b' ' {
            i += 1;
        }
        let mut v: u32 = 0;
        let mut any = false;
        while *line.add(i) >= b'0' && *line.add(i) <= b'9' {
            v = v.wrapping_mul(10).wrapping_add((*line.add(i) - b'0') as u32);
            i += 1;
            any = true;
        }
        if any { Some(v) } else { None }
    }
}

#[unsafe(no_mangle)]
pub extern "win64" fn start() -> ! {
    let hz = argument().unwrap_or(440).clamp(50, 12_000);

    say(b"opening the sound device...\n");
    let handle = unsafe {
        CreateFileA(
            b"\\\\.\\audio\0".as_ptr(),
            GENERIC_WRITE,
            0,
            core::ptr::null_mut(),
            OPEN_EXISTING,
            0,
            core::ptr::null_mut(),
        )
    };
    if handle as isize == INVALID || handle.is_null() {
        say(b"could not open it.\n");
        unsafe { ExitProcess(1) };
    }
    say(b"open. playing.\n");

    // 48 kHz, sixteen bits, two channels - what the device takes.
    const RATE: u32 = 48_000;
    const SECONDS: u32 = 2;
    let period = (RATE / hz).max(2);

    // A chunk at a time, generated as it goes rather than all at once,
    // because a program that streams is the thing worth proving.
    const CHUNK: usize = 2048;
    let mut buffer = [0u8; CHUNK];
    let total_frames = (RATE * SECONDS) as usize;
    let mut frame = 0usize;
    let mut sent: u64 = 0;
    let mut waits: u64 = 0;

    while frame < total_frames {
        // Fill the chunk with whole frames of a tone that fades in and
        // out, so the start and the end are not steps. A step is a
        // click and a click is the first thing anybody hears.
        let frames_here = (CHUNK / 4).min(total_frames - frame);
        for i in 0..frames_here {
            let at = frame + i;
            let remaining = total_frames - at;
            let ramp = at.min(remaining).min(2400) as i32;
            let amplitude = 2 + (ramp * 9000) / 2400;
            let v = sine(at as u32 % period, period, amplitude);
            let b = v.to_le_bytes();
            buffer[i * 4] = b[0];
            buffer[i * 4 + 1] = b[1];
            buffer[i * 4 + 2] = b[0];
            buffer[i * 4 + 3] = b[1];
        }

        // And then the loop that matters. The device takes what it can;
        // what it would not take is offered again after a wait, because
        // the only thing that frees space is time passing.
        let mut offered = 0usize;
        let want = frames_here * 4;
        while offered < want {
            let mut put = 0u32;
            let ok = unsafe {
                WriteFile(
                    handle,
                    buffer.as_ptr().add(offered),
                    (want - offered) as u32,
                    &mut put,
                    core::ptr::null_mut(),
                )
            };
            if ok == 0 {
                say(b"the write was refused.\n");
                unsafe {
                    CloseHandle(handle);
                    ExitProcess(2);
                }
            }
            if put == 0 {
                waits += 1;
                unsafe { Sleep(5) };
            }
            offered += put as usize;
            sent += put as u64;
        }
        frame += frames_here;
    }

    let mut digits = [0u8; 20];
    say(b"wrote ");
    let n = number(sent, &mut digits);
    say(&digits[..n]);
    say(b" bytes, waited ");
    let n = number(waits, &mut digits);
    say(&digits[..n]);
    say(b" times for room.\n");

    // Closing drains what is still in front of the hardware, so the
    // last of the sound is heard rather than cut off.
    unsafe {
        CloseHandle(handle);
        say(b"closed.\n");
        ExitProcess(0)
    }
}

/// With no default libraries there is no C runtime, and the compiler
/// still expects `memset` to exist - a zeroed array in this program is
/// a call to it. Three lines rather than a dependency.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn memset(at: *mut u8, value: i32, n: usize) -> *mut u8 {
    unsafe {
        for i in 0..n {
            *at.add(i) = value as u8;
        }
        at
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn memcpy(to: *mut u8, from: *const u8, n: usize) -> *mut u8 {
    unsafe {
        for i in 0..n {
            *to.add(i) = *from.add(i);
        }
        to
    }
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    unsafe { ExitProcess(3) }
}
