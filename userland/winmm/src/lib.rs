//! `winmm.dll`: the multimedia timer, and a wave device list that is
//! empty because nothing here plays or records through it.
//!
//! Unity imports 23 functions from here (read off UnityPlayer.dll's
//! import table). Three are on its start-up path and are real:
//!
//! - `timeGetTime` is milliseconds since boot, from the same clock as
//!   `GetTickCount64` - the shim's, the TSC divided by its measured rate.
//!   The same clock and not a second one, because anti-cheat code
//!   compares Unity's time against the system's clocks and reads any
//!   drift between them as a speed hack (design/MNM-GAPS.md §6). It wraps
//!   at 2^32 ms, about 49.7 days, as Windows' does.
//! - `timeBeginPeriod` and `timeEndPeriod` ask Windows to run its timer
//!   interrupt faster. Muninn's kernel has no periodic tick to speed up:
//!   it is tickless and sets each wake-up at its own deadline, so every
//!   period is already as fine as it gets and there is nothing to change.
//!   What is real is the bookkeeping a caller can see: a period outside
//!   what `timeGetDevCaps` reports is TIMERR_NOCANDO, and an end with no
//!   begin before it for that period is TIMERR_NOCANDO too.
//! - `timeGetDevCaps` reports 1 ms to 1,000,000 ms, Windows' own range.
//!
//! The wave calls are Unity's microphone (`waveIn*`) and FMOD's oldest
//! output path (`waveOut*`). Muninn's sound driver is not behind this
//! API, so there are no wave devices: both counts are 0, which is a state
//! Windows reaches on a machine with no audio endpoint, and every call
//! after that fails the way the documentation says it fails for a device
//! that is not there:
//!
//! - a device number is MMSYSERR_BADDEVICEID - there is no device 0;
//! - WAVE_MAPPER, "whichever device suits", is MMSYSERR_NODRIVER - there
//!   is no driver to map onto;
//! - a wave handle is MMSYSERR_INVALHANDLE, since no open ever succeeded
//!   and so no handle is one of ours.
//!
//! MIDI is the same story, asked for by Chromium (Web MIDI lists the
//! devices when a page wants them): there is no MIDI driver at all, so
//! both counts are 0, a numbered device is MMSYSERR_BADDEVICEID and a
//! handle MMSYSERR_INVALHANDLE. MIDI_MAPPER exists for output only.
//! Opening it with nothing behind it is MIDIERR_NODEVICE, which the
//! documentation keeps for exactly that; its caps are MMSYSERR_NODRIVER.
//!
//! Out-pointers for a handle are cleared on failure, so a caller that
//! does not check the result still holds NULL rather than its garbage.

#![no_std]
#![allow(non_snake_case)]

use core::ffi::c_void;
use core::sync::atomic::{AtomicU32, Ordering};

#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetTickCount64() -> u64;
}

const MMSYSERR_BADDEVICEID: u32 = 2;
const MMSYSERR_INVALHANDLE: u32 = 5;
const MMSYSERR_NODRIVER: u32 = 6;
const MIDIERR_NODEVICE: u32 = 68;
const TIMERR_NOERROR: u32 = 0;
const TIMERR_NOCANDO: u32 = 97;

const PERIOD_MIN: u32 = 1;
const PERIOD_MAX: u32 = 1_000_000;

#[unsafe(no_mangle)]
pub extern "system" fn DllMain(_module: *mut c_void, _reason: u32, _reserved: *mut c_void) -> i32 {
    1
}

// ---- the timer -------------------------------------------------------

#[unsafe(no_mangle)]
pub extern "system" fn timeGetTime() -> u32 {
    unsafe { GetTickCount64() as u32 }
}

#[repr(C)]
pub struct TimeCaps {
    period_min: u32,
    period_max: u32,
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn timeGetDevCaps(caps: *mut TimeCaps, size: u32) -> u32 {
    if caps.is_null() || (size as usize) < core::mem::size_of::<TimeCaps>() {
        return TIMERR_NOCANDO;
    }
    unsafe {
        (&raw mut (*caps).period_min).write_unaligned(PERIOD_MIN);
        (&raw mut (*caps).period_max).write_unaligned(PERIOD_MAX);
    }
    TIMERR_NOERROR
}

/// Outstanding begins for each period up to a second, which covers what
/// programs ask for (1 ms, overwhelmingly). Longer periods are accepted
/// and not counted: a period that long asks for less than the clock
/// already gives.
const COUNTED: usize = 1000;
static BEGUN: [AtomicU32; COUNTED] = [const { AtomicU32::new(0) }; COUNTED];

#[unsafe(no_mangle)]
pub extern "system" fn timeBeginPeriod(period: u32) -> u32 {
    if !(PERIOD_MIN..=PERIOD_MAX).contains(&period) {
        return TIMERR_NOCANDO;
    }
    if let Some(count) = BEGUN.get(period as usize - 1) {
        count.fetch_add(1, Ordering::Relaxed);
    }
    TIMERR_NOERROR
}

#[unsafe(no_mangle)]
pub extern "system" fn timeEndPeriod(period: u32) -> u32 {
    if !(PERIOD_MIN..=PERIOD_MAX).contains(&period) {
        return TIMERR_NOCANDO;
    }
    if let Some(count) = BEGUN.get(period as usize - 1) {
        let mut n = count.load(Ordering::Relaxed);
        loop {
            if n == 0 {
                return TIMERR_NOCANDO;
            }
            match count.compare_exchange_weak(n, n - 1, Ordering::Relaxed, Ordering::Relaxed) {
                Ok(_) => break,
                Err(now) => n = now,
            }
        }
    }
    TIMERR_NOERROR
}

// ---- wave devices: none ----------------------------------------------

/// WAVE_MAPPER is `(UINT)-1`. Passed as a UINT_PTR it arrives
/// zero-extended, so only the low half is compared.
fn is_mapper(device: usize) -> bool {
    device as u32 == u32::MAX
}

/// Why a device cannot be had: the mapper has nothing to map onto, and
/// a numbered device does not exist.
fn no_device(device: usize) -> u32 {
    if is_mapper(device) { MMSYSERR_NODRIVER } else { MMSYSERR_BADDEVICEID }
}

fn clear(handle: *mut *mut c_void) {
    if !handle.is_null() {
        unsafe { handle.write_unaligned(core::ptr::null_mut()) };
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn waveOutGetNumDevs() -> u32 {
    0
}

#[unsafe(no_mangle)]
pub extern "system" fn waveInGetNumDevs() -> u32 {
    0
}

/// The caps calls take a device number or an open handle in the same
/// argument. A number names no device; a handle names nothing either,
/// since none was ever handed out - so the number's answer covers both.
#[unsafe(no_mangle)]
pub extern "system" fn waveOutGetDevCapsA(device: usize, _caps: *mut c_void, _size: u32) -> u32 {
    no_device(device)
}

#[unsafe(no_mangle)]
pub extern "system" fn waveOutGetDevCapsW(device: usize, _caps: *mut c_void, _size: u32) -> u32 {
    no_device(device)
}

#[unsafe(no_mangle)]
pub extern "system" fn waveInGetDevCapsA(device: usize, _caps: *mut c_void, _size: u32) -> u32 {
    no_device(device)
}

#[unsafe(no_mangle)]
pub extern "system" fn waveInGetDevCapsW(device: usize, _caps: *mut c_void, _size: u32) -> u32 {
    no_device(device)
}

#[unsafe(no_mangle)]
pub extern "system" fn waveOutOpen(
    handle: *mut *mut c_void, device: u32, _format: *const c_void,
    _callback: usize, _instance: usize, _flags: u32,
) -> u32 {
    clear(handle);
    no_device(device as usize)
}

#[unsafe(no_mangle)]
pub extern "system" fn waveInOpen(
    handle: *mut *mut c_void, device: u32, _format: *const c_void,
    _callback: usize, _instance: usize, _flags: u32,
) -> u32 {
    clear(handle);
    no_device(device as usize)
}

// Everything that takes an open wave handle. No open has ever
// succeeded, so whatever is passed is not one.

#[unsafe(no_mangle)]
pub extern "system" fn waveOutClose(_wave: *mut c_void) -> u32 {
    MMSYSERR_INVALHANDLE
}

#[unsafe(no_mangle)]
pub extern "system" fn waveOutPrepareHeader(_wave: *mut c_void, _header: *mut c_void, _size: u32) -> u32 {
    MMSYSERR_INVALHANDLE
}

#[unsafe(no_mangle)]
pub extern "system" fn waveOutUnprepareHeader(_wave: *mut c_void, _header: *mut c_void, _size: u32) -> u32 {
    MMSYSERR_INVALHANDLE
}

#[unsafe(no_mangle)]
pub extern "system" fn waveOutWrite(_wave: *mut c_void, _header: *mut c_void, _size: u32) -> u32 {
    MMSYSERR_INVALHANDLE
}

#[unsafe(no_mangle)]
pub extern "system" fn waveOutReset(_wave: *mut c_void) -> u32 {
    MMSYSERR_INVALHANDLE
}

#[unsafe(no_mangle)]
pub extern "system" fn waveOutGetPosition(_wave: *mut c_void, _time: *mut c_void, _size: u32) -> u32 {
    MMSYSERR_INVALHANDLE
}

#[unsafe(no_mangle)]
pub extern "system" fn waveInClose(_wave: *mut c_void) -> u32 {
    MMSYSERR_INVALHANDLE
}

#[unsafe(no_mangle)]
pub extern "system" fn waveInPrepareHeader(_wave: *mut c_void, _header: *mut c_void, _size: u32) -> u32 {
    MMSYSERR_INVALHANDLE
}

#[unsafe(no_mangle)]
pub extern "system" fn waveInUnprepareHeader(_wave: *mut c_void, _header: *mut c_void, _size: u32) -> u32 {
    MMSYSERR_INVALHANDLE
}

#[unsafe(no_mangle)]
pub extern "system" fn waveInAddBuffer(_wave: *mut c_void, _header: *mut c_void, _size: u32) -> u32 {
    MMSYSERR_INVALHANDLE
}

#[unsafe(no_mangle)]
pub extern "system" fn waveInStart(_wave: *mut c_void) -> u32 {
    MMSYSERR_INVALHANDLE
}

#[unsafe(no_mangle)]
pub extern "system" fn waveInReset(_wave: *mut c_void) -> u32 {
    MMSYSERR_INVALHANDLE
}

#[unsafe(no_mangle)]
pub extern "system" fn waveOutPause(_wave: *mut c_void) -> u32 {
    MMSYSERR_INVALHANDLE
}

#[unsafe(no_mangle)]
pub extern "system" fn waveOutRestart(_wave: *mut c_void) -> u32 {
    MMSYSERR_INVALHANDLE
}

// ---- MIDI, of which there is none ---------------------------------------

#[unsafe(no_mangle)]
pub extern "system" fn midiOutGetNumDevs() -> u32 {
    0
}

#[unsafe(no_mangle)]
pub extern "system" fn midiInGetNumDevs() -> u32 {
    0
}

#[unsafe(no_mangle)]
pub extern "system" fn midiOutGetDevCapsW(device: usize, _caps: *mut c_void, _size: u32) -> u32 {
    no_device(device)
}

/// There is no mapper for input, so every number is only out of range.
#[unsafe(no_mangle)]
pub extern "system" fn midiInGetDevCapsW(_device: usize, _caps: *mut c_void, _size: u32) -> u32 {
    MMSYSERR_BADDEVICEID
}

#[unsafe(no_mangle)]
pub extern "system" fn midiOutOpen(
    handle: *mut *mut c_void, device: u32, _callback: usize, _instance: usize, _flags: u32,
) -> u32 {
    clear(handle);
    if is_mapper(device as usize) { MIDIERR_NODEVICE } else { MMSYSERR_BADDEVICEID }
}

#[unsafe(no_mangle)]
pub extern "system" fn midiInOpen(
    handle: *mut *mut c_void, _device: u32, _callback: usize, _instance: usize, _flags: u32,
) -> u32 {
    clear(handle);
    MMSYSERR_BADDEVICEID
}

// And everything that takes an open MIDI handle, which nothing is.

#[unsafe(no_mangle)]
pub extern "system" fn midiOutClose(_midi: *mut c_void) -> u32 {
    MMSYSERR_INVALHANDLE
}

#[unsafe(no_mangle)]
pub extern "system" fn midiOutReset(_midi: *mut c_void) -> u32 {
    MMSYSERR_INVALHANDLE
}

#[unsafe(no_mangle)]
pub extern "system" fn midiOutShortMsg(_midi: *mut c_void, _message: u32) -> u32 {
    MMSYSERR_INVALHANDLE
}

#[unsafe(no_mangle)]
pub extern "system" fn midiOutPrepareHeader(_midi: *mut c_void, _header: *mut c_void, _size: u32) -> u32 {
    MMSYSERR_INVALHANDLE
}

#[unsafe(no_mangle)]
pub extern "system" fn midiOutUnprepareHeader(_midi: *mut c_void, _header: *mut c_void, _size: u32) -> u32 {
    MMSYSERR_INVALHANDLE
}

#[unsafe(no_mangle)]
pub extern "system" fn midiOutLongMsg(_midi: *mut c_void, _header: *mut c_void, _size: u32) -> u32 {
    MMSYSERR_INVALHANDLE
}

#[unsafe(no_mangle)]
pub extern "system" fn midiInClose(_midi: *mut c_void) -> u32 {
    MMSYSERR_INVALHANDLE
}

#[unsafe(no_mangle)]
pub extern "system" fn midiInStart(_midi: *mut c_void) -> u32 {
    MMSYSERR_INVALHANDLE
}

#[unsafe(no_mangle)]
pub extern "system" fn midiInReset(_midi: *mut c_void) -> u32 {
    MMSYSERR_INVALHANDLE
}

#[unsafe(no_mangle)]
pub extern "system" fn midiInPrepareHeader(_midi: *mut c_void, _header: *mut c_void, _size: u32) -> u32 {
    MMSYSERR_INVALHANDLE
}

#[unsafe(no_mangle)]
pub extern "system" fn midiInUnprepareHeader(_midi: *mut c_void, _header: *mut c_void, _size: u32) -> u32 {
    MMSYSERR_INVALHANDLE
}

#[unsafe(no_mangle)]
pub extern "system" fn midiInAddBuffer(_midi: *mut c_void, _header: *mut c_void, _size: u32) -> u32 {
    MMSYSERR_INVALHANDLE
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    // An illegal instruction, which the kernel reports with the name of
    // this library and the address, and which ends the program. Spinning
    // here left it running with nothing said.
    unsafe { core::arch::asm!("ud2", options(noreturn)) }
}

