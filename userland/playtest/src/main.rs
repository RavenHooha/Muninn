//! Plays known tones through WASAPI, so that what comes out of the sound
//! chip can be compared with what went in (`tools/wavcheck.py`).
//!
//!     playtest.exe                   the whole programme, half a second apart
//!     playtest.exe one RATE BITS CHANNELS HZ LOUD MS
//!     playtest.exe load              a tone while every core is kept busy
//!
//! The programme: a tone at the mixer's own rate, one at 44.1 kHz, one in
//! mono at 22.05 kHz, two programs at once, one at half its session's
//! volume, one at half the device's, one by waveOut. LOUD is in thousandths of all there
//! is. Each says how regularly its events came and how far behind the
//! program its sound was.
//!
//! It is heard: it is for the emulator, with the sound going to a file.

#![no_std]
#![no_main]

#[path = "../../common/com.rs"]
mod com;

use com::{Guid, guid, release, slot};
use core::ffi::c_void;
use core::mem::transmute;
use core::ptr::{null, null_mut};

type Pointer = *mut c_void;

const CLASS: Guid = guid(0xBCDE_0395, 0xE52F, 0x467C, [0x8E, 0x3D, 0xC4, 0x57, 0x92, 0x91, 0x69, 0x2E]);
const ENUMERATOR: Guid = guid(0xA956_64D2, 0x9614, 0x4F35, [0xA7, 0x46, 0xDE, 0x8D, 0xB6, 0x36, 0x17, 0xE6]);
const CLIENT: Guid = guid(0x1CB9_AD4C, 0xDBFA, 0x4C32, [0xB1, 0x78, 0xC2, 0xF5, 0x68, 0xA7, 0x03, 0xB2]);
const RENDER: Guid = guid(0xF294_ACFC, 0x3146, 0x4483, [0xA7, 0xBF, 0xAD, 0xDC, 0xA7, 0xC2, 0x60, 0xE2]);
const CLOCK: Guid = guid(0xCD63_314F, 0x3FBA, 0x4A1B, [0x81, 0x2C, 0xEF, 0x96, 0x35, 0x87, 0x28, 0xE7]);
const SIMPLE: Guid = guid(0x87CE_5498, 0x68D6, 0x44E5, [0x92, 0x15, 0x6D, 0xA4, 0x7E, 0xF8, 0x83, 0xD8]);
const ENDPOINT_VOLUME: Guid = guid(0x5CDF_2C82, 0x841E, 0x4546, [0x97, 0x22, 0x0C, 0xF7, 0x40, 0x78, 0x22, 0x9A]);

#[link(name = "ole32", kind = "raw-dylib")]
unsafe extern "system" {
    fn CoInitializeEx(reserved: Pointer, model: u32) -> i32;
    fn CoCreateInstance(class: *const Guid, outer: Pointer, context: u32, iid: *const Guid, out: *mut Pointer) -> i32;
}
#[link(name = "winmm", kind = "raw-dylib")]
unsafe extern "system" {
    fn waveOutOpen(out: *mut Pointer, device: u32, format: *const [u32; 5], callback: usize, with: usize, flags: u32) -> u32;
    fn waveOutPrepareHeader(wave: Pointer, header: *mut Buffer, size: u32) -> u32;
    fn waveOutWrite(wave: Pointer, header: *mut Buffer, size: u32) -> u32;
    fn waveOutClose(wave: Pointer) -> u32;
}

/// WAVEHDR.
#[repr(C)]
struct Buffer {
    data: *const i16,
    length: u32,
    recorded: u32,
    user: usize,
    flags: u32,
    loops: u32,
    next: usize,
    reserved: usize,
}

#[link(name = "avrt", kind = "raw-dylib")]
unsafe extern "system" {
    fn AvSetMmThreadCharacteristicsA(name: *const u8, index: *mut u32) -> Pointer;
}
#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn GetStdHandle(which: u32) -> Pointer;
    fn WriteFile(handle: Pointer, buffer: *const u8, to_write: u32, written: *mut u32, overlapped: Pointer) -> i32;
    fn GetCommandLineA() -> *const u8;
    fn ExitProcess(code: u32) -> !;
    fn Sleep(milliseconds: u32);
    fn CreateEventW(security: Pointer, manual: i32, set: i32, name: *const u16) -> Pointer;
    fn WaitForSingleObject(handle: Pointer, milliseconds: u32) -> u32;
    fn QueryPerformanceCounter(out: *mut u64) -> i32;
    fn QueryPerformanceFrequency(out: *mut u64) -> i32;
    fn GetModuleFileNameA(module: Pointer, to: *mut u8, size: u32) -> u32;
    fn CreateProcessA(name: *const u8, line: *mut u8, process: Pointer, thread: Pointer, inherit: i32, flags: u32,
                      environment: Pointer, folder: *const u8, start: *const [u64; 13], out: *mut [Pointer; 3]) -> i32;
    fn CreateThread(security: Pointer, stack: usize, run: extern "system" fn(Pointer) -> u32, with: Pointer, flags: u32,
                    id: *mut u32) -> Pointer;
    fn GetExitCodeProcess(process: Pointer, code: *mut u32) -> i32;
    fn GetActiveProcessorCount(group: u16) -> u32;
}

macro_rules! ask {
    ($o:expr, $i:expr $(, $a:expr => $t:ty)*) => {
        transmute::<*const c_void, unsafe extern "system" fn(Pointer $(, $t)*) -> i32>(slot($o, $i))($o $(, $a)*)
    };
}

fn say(text: &[u8]) {
    let mut n = 0;
    unsafe { WriteFile(GetStdHandle(-11i32 as u32), text.as_ptr(), text.len() as u32, &mut n, null_mut()) };
}

/// A line put together before it is written, since two programs may be
/// writing at once.
struct Line([u8; 200], usize);
impl Line {
    fn new() -> Line {
        Line([0; 200], 0)
    }
    fn text(mut self, t: &[u8]) -> Line {
        for b in t.iter().take(200 - self.1) {
            self.0[self.1] = *b;
            self.1 += 1;
        }
        self
    }
    fn number(self, mut v: u64) -> Line {
        let mut digits = [0u8; 20];
        let mut k = 20;
        loop {
            k -= 1;
            digits[k] = b'0' + (v % 10) as u8;
            v /= 10;
            if v == 0 {
                break;
            }
        }
        self.text(&digits[k..])
    }
    fn end(self) {
        let l = self.text(b"\n");
        say(&l.0[..l.1]);
    }
}

fn quit(what: &[u8], code: i32) -> ! {
    Line::new().text(b"playtest: ").text(what).text(b" failed, ").number(code as u32 as u64).end();
    unsafe { ExitProcess(1) }
}

/// Goes round a circle a step at a time: a sine without a C runtime.
struct Tone {
    x: f64,
    y: f64,
    cos: f64,
    sin: f64,
}
impl Tone {
    fn new(hz: u32, rate: u32) -> Tone {
        let a = 2.0 * core::f64::consts::PI * hz as f64 / rate as f64;
        let (mut sin, mut cos, mut term) = (0.0, 0.0, 1.0);
        for k in 0..30 {
            match k % 4 {
                0 => cos += term,
                1 => sin += term,
                2 => cos -= term,
                _ => sin -= term,
            }
            term *= a / (k + 1) as f64;
        }
        Tone { x: 1.0, y: 0.0, cos, sin }
    }
    fn next(&mut self) -> f64 {
        let now = self.y;
        (self.x, self.y) = (self.x * self.cos - self.y * self.sin, self.x * self.sin + self.y * self.cos);
        now
    }
}

#[derive(Clone, Copy)]
struct Part {
    rate: u32,
    bits: u32,
    channels: u32,
    hz: u32,
    /// Thousandths.
    loud: u32,
    ms: u32,
}

unsafe fn device() -> Pointer {
    unsafe {
        let (mut e, mut d) = (null_mut(), null_mut());
        let r = CoCreateInstance(&CLASS, null_mut(), 1, &ENUMERATOR, &mut e);
        if r < 0 {
            quit(b"the enumerator", r);
        }
        let r = ask!(e, 4, 0 => u32, 0 => u32, &mut d => *mut Pointer);
        if r < 0 {
            quit(b"finding a device", r);
        }
        d
    }
}

unsafe fn play(p: Part, volume: f32) {
    unsafe {
        let d = device();
        let mut c = null_mut();
        let r = ask!(d, 3, &CLIENT => *const Guid, 1 => u32, null_mut() => Pointer, &mut c => *mut Pointer);
        if r < 0 {
            quit(b"activating it", r);
        }
        let align = p.channels * p.bits / 8;
        let float = p.bits == 32;
        let format: [u32; 5] = [
            if float { 3 } else { 1 } | p.channels << 16, p.rate, p.rate * align, align | p.bits << 16, 0,
        ];
        const EVENT_CONVERT_WELL: u32 = 0x0004_0000 | 0x8000_0000 | 0x0800_0000 | 0x0008_0000;
        let r = ask!(c, 3, 0 => u32, EVENT_CONVERT_WELL => u32, 0 => i64, 0 => i64, &format => *const [u32; 5], null() => *const Guid);
        if r < 0 {
            quit(b"setting it up", r);
        }
        let event = CreateEventW(null_mut(), 0, 0, null());
        ask!(c, 13, event => Pointer);
        let (mut render, mut clock, mut simple) = (null_mut(), null_mut(), null_mut());
        ask!(c, 14, &RENDER => *const Guid, &mut render => *mut Pointer);
        ask!(c, 14, &CLOCK => *const Guid, &mut clock => *mut Pointer);
        ask!(c, 14, &SIMPLE => *const Guid, &mut simple => *mut Pointer);
        if volume != 1.0 {
            ask!(simple, 3, volume => f32, null() => *const Guid);
        }
        let mut size = 0u32;
        ask!(c, 4, &mut size => *mut u32);

        let total = p.rate as u64 * p.ms as u64 / 1000;
        let (mut given, mut tone) = (0u64, Tone::new(p.hz, p.rate));
        let mut fill = |given: &mut u64| {
            let mut waits = 0u32;
            ask!(c, 6, &mut waits => *mut u32);
            let n = ((size - waits) as u64).min(total - *given) as u32;
            if n > 0 {
                let mut at: *mut u8 = null_mut();
                let r = ask!(render, 3, n => u32, &mut at => *mut *mut u8);
                if r < 0 {
                    quit(b"a buffer", r);
                }
                for f in 0..n as usize {
                    let v = tone.next() * p.loud as f64 / 1000.0;
                    for k in 0..p.channels as usize {
                        let i = f * p.channels as usize + k;
                        if float {
                            (at as *mut f32).add(i).write(v as f32);
                        } else {
                            let v = v * 32768.0;
                            (at as *mut i16).add(i).write((v + if v < 0.0 { -0.5 } else { 0.5 }) as i16);
                        }
                    }
                }
                ask!(render, 4, n => u32, 0 => u32);
                *given += n as u64;
            }
            waits
        };
        fill(&mut given);
        let (mut hz, mut first, mut last, mut worst) = (1u64, 0u64, 0u64, 0u64);
        QueryPerformanceFrequency(&mut hz);
        let (mut events, mut empty, mut behind) = (0u64, 0u64, 0u64);
        let (mut per, mut place) = (1u64, 0u64);
        ask!(clock, 3, &mut per => *mut u64);
        let r = ask!(c, 10);
        if r < 0 {
            quit(b"starting", r);
        }
        while given < total {
            if WaitForSingleObject(event, 2000) != 0 {
                quit(b"waiting for an event", 0);
            }
            let mut now = 0;
            QueryPerformanceCounter(&mut now);
            // The first few find their feet.
            events += 1;
            if events == 5 {
                first = now;
            } else if events > 5 {
                worst = worst.max(now - last);
            }
            last = now;
            empty += (fill(&mut given) == 0) as u64;
            ask!(clock, 4, &mut place => *mut u64, null_mut() => *mut u64);
            behind = behind.max((given as u64 * 1_000_000 / p.rate as u64).saturating_sub(place * 1_000_000 / per));
        }
        // Until it has been heard.
        for _ in 0..200 {
            ask!(clock, 4, &mut place => *mut u64, null_mut() => *mut u64);
            if place * p.rate as u64 / per >= total {
                break;
            }
            Sleep(5);
        }
        Line::new().text(b"playtest: ").number(p.hz as u64).text(b" Hz at ").number(p.rate as u64)
            .text(b": ").number(events).text(b" events, ").number((last - first) * 1_000_000 / hz / events.saturating_sub(5).max(1))
            .text(b" us apart and ").number(worst * 1_000_000 / hz).text(b" at the most, ran dry ").number(empty)
            .text(b" times, heard ").number(behind).text(b" us after it is written, at the most").end();
        ask!(c, 11);
        if volume != 1.0 {
            ask!(simple, 3, 1.0 => f32, null() => *const Guid);
        }
        for o in [simple, clock, render, c, d] {
            release(o);
        }
    }
}

/// The same tone by `waveOut`: four buffers of 20 ms, each written again
/// when it is done.
unsafe fn play_wave(p: Part) {
    const FRAMES: usize = 882;
    static mut SAMPLES: [[i16; FRAMES * 2]; 4] = [[0; FRAMES * 2]; 4];
    const SIZE: u32 = size_of::<Buffer>() as u32;
    unsafe {
        let format: [u32; 5] = [1 | 2 << 16, p.rate, p.rate * 4, 4 | 16 << 16, 0];
        let event = CreateEventW(null_mut(), 0, 0, null());
        let mut wave = null_mut();
        let r = waveOutOpen(&mut wave, u32::MAX, &format, event as usize, 0, 0x5_0000);
        if r != 0 {
            quit(b"waveOutOpen", r as i32);
        }
        let mut tone = Tone::new(p.hz, p.rate);
        let mut buffers: [Buffer; 4] = core::array::from_fn(|i| Buffer {
            data: (&raw const SAMPLES[i]).cast(), length: FRAMES as u32 * 4, recorded: 0, user: 0, flags: 0, loops: 0,
            next: 0, reserved: 0,
        });
        for b in &mut buffers {
            waveOutPrepareHeader(wave, b, SIZE);
        }
        // The last whole buffer ends the tone.
        let total = (p.rate as usize * p.ms as usize / 1000).div_ceil(FRAMES);
        for n in 0..total {
            let b = &mut buffers[n % 4];
            while (&raw const b.flags).read_volatile() & 0x10 != 0 {
                WaitForSingleObject(event, 1000);
            }
            for f in 0..FRAMES {
                let v = (tone.next() * p.loud as f64 * 32.768) as i32 as i16;
                (b.data as *mut i16).add(f * 2).write(v);
                (b.data as *mut i16).add(f * 2 + 1).write(v);
            }
            waveOutWrite(wave, b, SIZE);
        }
        while waveOutClose(wave) == 33 {
            WaitForSingleObject(event, 1000);
        }
        Line::new().text(b"playtest: ").number(p.hz as u64).text(b" Hz by waveOut").end();
    }
}

/// Starts this program again with other words.
unsafe fn also(words: &[u8]) -> Pointer {
    unsafe {
        let mut line = [0u8; 600];
        let n = GetModuleFileNameA(null_mut(), line.as_mut_ptr(), 400) as usize;
        for (i, b) in words.iter().enumerate() {
            line[n + i] = *b;
        }
        let mut start = [0u64; 13];
        start[0] = 104;
        let mut out = [null_mut(); 3];
        if CreateProcessA(null(), line.as_mut_ptr(), null_mut(), null_mut(), 1, 0, null_mut(), null(), &start, &mut out) == 0 {
            quit(b"starting another", 0);
        }
        out[0]
    }
}

extern "system" fn busy(_: Pointer) -> u32 {
    loop {
        core::hint::spin_loop();
    }
}

const USUAL: Part = Part { rate: 48_000, bits: 32, channels: 2, hz: 1000, loud: 400, ms: 1500 };

unsafe fn programme() {
    unsafe {
        play(Part { hz: 997, loud: 500, ..USUAL }, 1.0);
        Sleep(500);
        play(Part { rate: 44_100, bits: 16, hz: 440, loud: 250, ..USUAL }, 1.0);
        Sleep(500);
        play(Part { rate: 22_050, bits: 16, channels: 1, loud: 250, ..USUAL }, 1.0);
        Sleep(500);
        let other = also(b" one 48000 32 2 600 200 3000");
        Sleep(700);
        play(Part { rate: 44_100, bits: 16, hz: 1500, loud: 300, ..USUAL }, 1.0);
        let mut code = 1;
        WaitForSingleObject(other, 10_000);
        GetExitCodeProcess(other, &mut code);
        if code != 0 {
            quit(b"the other program", code as i32);
        }
        Sleep(500);
        play(USUAL, 0.5);
        Sleep(500);
        let (d, mut v) = (device(), null_mut());
        ask!(d, 3, &ENDPOINT_VOLUME => *const Guid, 1 => u32, null_mut() => Pointer, &mut v => *mut Pointer);
        let mut was = 1.0f32;
        ask!(v, 9, &mut was => *mut f32);
        ask!(v, 7, 0.5 => f32, null() => *const Guid);
        play(USUAL, 1.0);
        ask!(v, 7, was => f32, null() => *const Guid);
        release(v);
        release(d);
        Sleep(500);
        play_wave(Part { rate: 44_100, bits: 16, hz: 1200, loud: 350, ..USUAL });
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn start() -> ! {
    unsafe {
        CoInitializeEx(null_mut(), 0);
        let mut index = 0;
        AvSetMmThreadCharacteristicsA(c"Pro Audio".as_ptr() as *const u8, &mut index);
        let line = GetCommandLineA();
        let mut n = 0;
        while line.add(n).read_volatile() != 0 {
            n += 1;
        }
        let words = || core::slice::from_raw_parts(line, n).split(|b| *b == b' ').filter(|w| !w.is_empty());
        if words().any(|w| w == b"one") {
            let mut v = words().skip_while(|w| *w != b"one").skip(1)
                .map(|w| w.iter().fold(0u32, |n, b| n.wrapping_mul(10).wrapping_add((*b).wrapping_sub(b'0') as u32)));
            let mut next = || v.next().unwrap_or(0);
            let p = Part { rate: next(), bits: next(), channels: next(), hz: next(), loud: next(), ms: next() };
            play(p, 1.0);
        } else if words().any(|w| w == b"load") {
            for _ in 0..GetActiveProcessorCount(0xFFFF) * 2 {
                CreateThread(null_mut(), 0, busy, null_mut(), 0, null_mut());
            }
            Sleep(100);
            play(Part { ms: 5000, ..USUAL }, 1.0);
        } else {
            programme();
        }
        say(b"playtest: done\n");
        ExitProcess(0)
    }
}

#[unsafe(no_mangle)]
pub static _fltused: i32 = 0;

#[unsafe(no_mangle)]
pub unsafe extern "C" fn memset(to: *mut c_void, value: i32, n: usize) -> *mut c_void {
    for i in 0..n {
        unsafe { (to as *mut u8).add(i).write_volatile(value as u8) };
    }
    to
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn memcpy(to: *mut c_void, from: *const c_void, n: usize) -> *mut c_void {
    for i in 0..n {
        unsafe { (to as *mut u8).add(i).write_volatile((from as *const u8).add(i).read_volatile()) };
    }
    to
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn memcmp(a: *const c_void, b: *const c_void, n: usize) -> i32 {
    for i in 0..n {
        let (x, y) = unsafe { ((a as *const u8).add(i).read_volatile(), (b as *const u8).add(i).read_volatile()) };
        if x != y {
            return x as i32 - y as i32;
        }
    }
    0
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    say(b"playtest: panicked\n");
    unsafe { ExitProcess(199) }
}
