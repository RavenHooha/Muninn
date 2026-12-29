//! The program's side of the kernel's mixer (`kernel/src/sound.rs`):
//! streams, the ring each lives in, and the waits. Included by path by the
//! libraries that play (`mmdevapi`, `winmm`), beside `com.rs` and
//! `samples.rs`.
//!
//! A stream is a section this side makes and hands over. Its first page
//! says how much has been written and how loud it should be, and the
//! kernel's half of the page how much was taken and what is heard when.
//! Nothing here asks the kernel to play samples: they are written into the
//! ring, and the count of them after.

#![allow(dead_code)]

use super::samples;
use core::ffi::c_void;
use core::sync::atomic::{AtomicU32, AtomicU64, Ordering::*};

type Handle = *mut c_void;

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn CreateFileMappingW(file: Handle, security: *const c_void, protect: u32, high: u32, low: u32, name: *const u16) -> Handle;
    fn MapViewOfFile(mapping: Handle, access: u32, high: u32, low: u32, bytes: usize) -> *mut u8;
    fn UnmapViewOfFile(at: *const u8) -> i32;
    fn CloseHandle(handle: Handle) -> i32;
    fn QueryPerformanceFrequency(out: *mut u64) -> i32;
    fn OutputDebugStringA(text: *const u8);
}

const SYS_SOUND: u64 = 120;
const SYS_PROCESS: u64 = 113;
/// What a failure looks like: this, and a Windows error under it.
const FAILED: u64 = 0xFFFF_FFFF_0000_0000;
/// kernel32's handle on a section is this and the kernel's number for it.
const SECTION_NUMBER: u64 = 0x00FF_FFFF;

fn call(n: u64, a: u64, b: u64, c: u64, d: u64) -> u64 {
    let out: u64;
    unsafe {
        core::arch::asm!(
            "syscall",
            inlateout("rax") n => out,
            in("rdi") a,
            in("rsi") b,
            in("rdx") c,
            in("r10") d,
            lateout("rcx") _,
            lateout("r11") _,
            options(nostack),
        );
    }
    out
}

fn ask(what: u64, a: u64, b: u64) -> Result<u64, u32> {
    let r = call(SYS_SOUND, what, a, b, 0);
    // The volume's top bit is mute, so only a whole high half is a failure.
    if r & FAILED == FAILED { Err(r as u32) } else { Ok(r) }
}

/// What plays: the kernel's own words.
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct About {
    pub present: u32,
    pub rate: u32,
    pub period: u32,
    /// What the way out leads to: 0 a line out, 1 speakers, 2 headphones.
    pub leads_to: u32,
    /// Who made the codec (the high half) and which one it is.
    pub codec: u32,
    pub place: u32,
}

impl About {
    /// What it is and what drives it, the way Windows names the two.
    pub fn names(&self) -> (&'static str, &'static str) {
        const REALTEK: u32 = 0x10EC;
        (
            if self.leads_to == 2 { "Headphones" } else { "Speakers" },
            if self.codec >> 16 == REALTEK { "Realtek(R) Audio" } else { "High Definition Audio Device" },
        )
    }
}

/// The device there is, if any. Asked of the kernel once.
pub fn about() -> Option<About> {
    /// 0 not asked, 1 being asked, 2 none, 3 there is one.
    static KNOWN: AtomicU32 = AtomicU32::new(0);
    static PLACE: AtomicU64 = AtomicU64::new(0);
    static CODEC: AtomicU64 = AtomicU64::new(0);
    let unpack = || {
        let (a, b) = (PLACE.load(Relaxed), CODEC.load(Relaxed));
        About { present: 1, rate: samples::RATE, period: PERIOD, leads_to: b as u32, codec: (b >> 32) as u32, place: a as u32 }
    };
    match KNOWN.load(Acquire) {
        2 => return None,
        3 => return Some(unpack()),
        _ => {}
    }
    let mut a = About::default();
    let there = ask(0, &raw mut a as u64, 0) == Ok(1);
    PLACE.store(a.place as u64, Relaxed);
    CODEC.store((a.codec as u64) << 32 | a.leads_to as u64, Relaxed);
    KNOWN.store(if there { 3 } else { 2 }, Release);
    there.then_some(a)
}

/// Frames the mixer works in: 10 ms.
pub const PERIOD: u32 = 480;

/// Waits until a period has been mixed since the count was `seen`, or for
/// 20 ms, and gives the count as it is now.
pub fn wait(seen: u64) -> u64 {
    ask(4, seen, 0).unwrap_or(seen)
}

/// The endpoint's volume for one channel, as whoever set it gave it, the
/// number of times any of it was changed, and whether it is muted.
pub fn endpoint(channel: u32) -> (f32, u32, bool) {
    let r = ask(5, channel as u64, 0).unwrap_or(0);
    (f32::from_bits(r as u32), (r >> 32) as u32 & 0x7FFF_FFFF, r >> 63 != 0)
}

/// `gain` is what `level` comes to, 65536 for all of it.
pub fn set_endpoint(channel: u32, level: f32, gain: u32) {
    let _ = ask(6, level.to_bits() as u64 | (channel as u64) << 32, gain as u64);
}

pub fn mute_endpoint(on: bool) {
    let _ = ask(7, on as u64, 0);
}

/// How loud the whole of it is at the moment, by channel.
pub fn endpoint_peak() -> [f32; 2] {
    let r = ask(8, 0, 0).unwrap_or(0);
    [r as u32, (r >> 32) as u32].map(|p| p as f32 / ONE)
}

/// Says that the calling thread plays, and goes ahead of the others.
pub fn urgent(on: bool) {
    const HOW_SOON: u64 = 11;
    const THIS_THREAD: u64 = -2i64 as u64;
    const PLAYS: u64 = 2;
    call(SYS_PROCESS, HOW_SOON, THIS_THREAD, PLAYS, on as u64);
}

/// 1.0, as the mixer has it.
const ONE: f32 = 134_217_728.0;

/// Cycles a second of the counter everything here is timed by, which is
/// also the performance counter.
pub fn hz() -> u64 {
    static HZ: AtomicU64 = AtomicU64::new(0);
    let known = HZ.load(Relaxed);
    if known != 0 {
        return known;
    }
    let mut hz = 0;
    unsafe { QueryPerformanceFrequency(&mut hz) };
    HZ.store(hz.max(1), Relaxed);
    hz.max(1)
}

pub fn now() -> u64 {
    unsafe { core::arch::x86_64::_rdtsc() }
}

/// Something refused or not done, in the log, with a line end and a zero.
pub fn log(line: &[u8]) {
    debug_assert!(line.last() == Some(&0));
    unsafe { OutputDebugStringA(line.as_ptr()) };
}

mod head {
    pub const WRITTEN: usize = 0;
    pub const GAIN: usize = 8;
    pub const READ: usize = 64;
    pub const SEQ: usize = 72;
    pub const HEARD: usize = 80;
    pub const HEARD_AT: usize = 88;
    pub const STARVED: usize = 96;
    pub const PEAK: usize = 104;
}
const PAGE: usize = 4096;

/// One stream. Whoever has it keeps two threads from writing at once.
pub struct Stream {
    id: u32,
    at: *mut u8,
    section: Handle,
    /// How many frames the ring holds.
    pub ring: u64,
    /// How many were written since it was last reset.
    written: AtomicU64,
}

unsafe impl Send for Stream {}
unsafe impl Sync for Stream {}

impl Stream {
    /// A stopped stream with a ring of `ring` frames, at full volume. A
    /// refusal is a Windows error.
    pub fn new(ring: u32) -> Result<Stream, u32> {
        const PAGE_READWRITE: u32 = 4;
        const FILE_MAP_WRITE: u32 = 2;
        const ERROR_NOT_ENOUGH_MEMORY: u32 = 8;
        let bytes = PAGE + ring as usize * 8;
        unsafe {
            let section = CreateFileMappingW(usize::MAX as Handle, core::ptr::null(), PAGE_READWRITE, 0, bytes as u32, core::ptr::null());
            if section.is_null() {
                return Err(ERROR_NOT_ENOUGH_MEMORY);
            }
            let at = MapViewOfFile(section, FILE_MAP_WRITE, 0, 0, 0);
            if at.is_null() {
                CloseHandle(section);
                return Err(ERROR_NOT_ENOUGH_MEMORY);
            }
            let mut s = Stream { id: 0, at, section, ring: ring as u64, written: AtomicU64::new(0) };
            s.gain([1.0, 1.0]);
            match ask(1, section as u64 & SECTION_NUMBER, ring as u64) {
                Ok(id) => {
                    s.id = id as u32;
                    Ok(s)
                }
                // Its memory goes with it.
                Err(e) => Err(e),
            }
        }
    }

    fn word(&self, o: usize) -> &AtomicU64 {
        unsafe { &*(self.at.add(o) as *const AtomicU64) }
    }
    fn half(&self, o: usize) -> &AtomicU32 {
        unsafe { &*(self.at.add(o) as *const AtomicU32) }
    }

    pub fn start(&self) -> Result<(), u32> {
        ask(2, self.id as u64, 1).map(|_| ())
    }

    /// After this the kernel takes no more of it, and says how far it got.
    pub fn stop(&self) {
        let _ = ask(2, self.id as u64, 0);
    }

    /// Drops what was written and not taken, and counts from zero again.
    /// Only for one that is stopped.
    pub fn reset(&self) {
        let _ = ask(2, self.id as u64, 2);
        self.written.store(0, Relaxed);
    }

    pub fn written(&self) -> u64 {
        self.written.load(Relaxed)
    }

    /// How loud each channel is to be, 0 to 1.
    pub fn gain(&self, by: [f32; 2]) {
        for (c, g) in by.iter().enumerate() {
            let g = if *g >= 1.0 { 65536 } else if *g > 0.0 { (*g * 65536.0) as u32 } else { 0 };
            self.half(head::GAIN + c * 4).store(g, Relaxed);
        }
    }

    /// How many frames the kernel has taken since the last reset.
    pub fn read(&self) -> u64 {
        self.word(head::READ).load(Acquire).min(self.written())
    }

    /// Frames of silence it was given for want of its own.
    pub fn starved(&self) -> u64 {
        self.word(head::STARVED).load(Relaxed)
    }

    pub fn room(&self) -> u64 {
        self.ring - (self.written() - self.read())
    }

    /// Writes frames into the ring. They are the mixer's to take from
    /// here on. What there is no room for is dropped: the caller has asked
    /// for the room first.
    pub fn put(&self, left: &[f32], right: &[f32]) {
        let n = (left.len() as u64).min(self.room()) as usize;
        let before = self.written();
        let mut done = 0;
        while done < n {
            let at = ((before + done as u64) % self.ring) as usize;
            let run = (self.ring as usize - at).min(n - done);
            unsafe {
                let to = self.at.add(PAGE + at * 8) as *mut i32;
                samples::to_mixer(&left[done..done + run], &right[done..done + run], to);
            }
            done += run;
        }
        self.written.store(before + n as u64, Relaxed);
        // The samples before the count of them.
        self.word(head::WRITTEN).store(before + n as u64, Release);
    }

    /// Which frame is heard at the moment `when` (`now()`), as a whole
    /// frame and 1/2^32 of one: between two periods it goes on with the
    /// clock, but never past what was taken.
    pub fn heard(&self, when: u64) -> (u64, u32) {
        let (first, at, read) = loop {
            let seq = self.half(head::SEQ).load(Acquire);
            let all = (
                self.word(head::HEARD).load(Relaxed),
                self.word(head::HEARD_AT).load(Relaxed),
                self.word(head::READ).load(Relaxed),
            );
            core::sync::atomic::fence(Acquire);
            if seq & 1 == 0 && self.half(head::SEQ).load(Relaxed) == seq {
                break all;
            }
            core::hint::spin_loop();
        };
        if at == 0 {
            return (first, 0);
        }
        // Signed: what was just mixed is heard a few milliseconds from
        // now, and until then it is what was mixed before.
        let gone = when.wrapping_sub(at) as i64 as i128 * ((samples::RATE as i128) << 32) / hz() as i128;
        let place = (((first as i128) << 32) + gone).clamp(0, (read as i128) << 32);
        ((place >> 32) as u64, place as u32)
    }

    /// The loudest sample of each channel in the last period.
    pub fn peak(&self) -> [f32; 2] {
        [0, 4].map(|o| self.half(head::PEAK + o).load(Relaxed) as f32 / ONE)
    }
}

impl Drop for Stream {
    fn drop(&mut self) {
        if self.id != 0 {
            let _ = ask(3, self.id as u64, 0);
        }
        unsafe {
            UnmapViewOfFile(self.at);
            CloseHandle(self.section);
        }
    }
}
