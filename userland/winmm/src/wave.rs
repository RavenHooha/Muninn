//! `waveOut`: playing by handing over buffers one after another, the way
//! before WASAPI. FMOD falls back on it, and old programs know nothing
//! else.
//!
//! An open device is a stream of the kernel's mixer (`common/sound.rs`)
//! and a thread. A buffer the program writes goes into the stream's ring,
//! converted, as soon as there is room - at once if there is already - and
//! the thread sees to the rest: every period it fills what has come free,
//! marks the buffers that have been played and says so in the way the
//! program asked for. Between the two is `Inside`, under a lock.
//!
//! The program is never called with that lock held. It is called with
//! `turn` held, though, so that after a reset or a close no word of an
//! earlier buffer comes any more.
//!
//! What each call answers was asked of Windows 11 (`apitest only audio`).

use alloc::sync::Arc;
use alloc::vec::Vec;
use core::ffi::c_void;
use core::sync::atomic::{AtomicU32, Ordering::*};

use crate::samples::{self, Converter, Format, RATE};
use crate::sound::{self, About, Stream};
use crate::sync::{self, Bell, INFINITE, Lock};
use crate::{MMSYSERR_BADDEVICEID, MMSYSERR_INVALHANDLE, is_mapper, no_device};

type Handle = *mut c_void;

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn GetCurrentThreadId() -> u32;
    fn SetEvent(event: Handle) -> i32;
    fn LoadLibraryA(name: *const u8) -> Handle;
    fn GetProcAddress(module: Handle, name: *const u8) -> Handle;
}

const MMSYSERR_NOERROR: u32 = 0;
const MMSYSERR_ERROR: u32 = 1;
const MMSYSERR_NOMEM: u32 = 7;
const MMSYSERR_INVALFLAG: u32 = 10;
const MMSYSERR_INVALPARAM: u32 = 11;
const WAVERR_BADFORMAT: u32 = 32;
const WAVERR_STILLPLAYING: u32 = 33;
const WAVERR_UNPREPARED: u32 = 34;

const WAVE_FORMAT_QUERY: u32 = 1;
const WAVE_MAPPED: u32 = 4;
const CALLBACK_TYPEMASK: u32 = 0x7_0000;
const CALLBACK_WINDOW: u32 = 0x1_0000;
const CALLBACK_THREAD: u32 = 0x2_0000;
const CALLBACK_FUNCTION: u32 = 0x3_0000;
const CALLBACK_EVENT: u32 = 0x5_0000;

const WOM_OPEN: u32 = 0x3BB;
const WOM_CLOSE: u32 = 0x3BC;
const WOM_DONE: u32 = 0x3BD;

const WHDR_DONE: u32 = 1;
const WHDR_PREPARED: u32 = 2;
const WHDR_BEGINLOOP: u32 = 4;
const WHDR_ENDLOOP: u32 = 8;
const WHDR_INQUEUE: u32 = 0x10;

/// WAVEHDR: a buffer of the program's.
#[repr(C)]
pub struct Header {
    data: *const u8,
    length: u32,
    _recorded: u32,
    _user: usize,
    flags: u32,
    loops: u32,
    _next: usize,
    _reserved: usize,
}
const HEADER: u32 = core::mem::size_of::<Header>() as u32;

/// How the program wants to be told.
#[derive(Clone, Copy)]
struct Tell {
    how: u32,
    whom: usize,
    with: usize,
}

impl Tell {
    /// Posts to a window or a thread. user32 is loaded only for that.
    unsafe fn post(name: &core::ffi::CStr, whom: usize, message: u32, wave: usize, header: usize) {
        type Post = unsafe extern "system" fn(usize, u32, usize, usize) -> i32;
        unsafe {
            let library = LoadLibraryA(c"user32.dll".as_ptr() as *const u8);
            let post = GetProcAddress(library, name.as_ptr() as *const u8);
            if !post.is_null() {
                core::mem::transmute::<Handle, Post>(post)(whom, message, wave, header);
            }
        }
    }

    unsafe fn tell(&self, message: u32, wave: usize, header: usize) {
        type Function = unsafe extern "system" fn(usize, u32, usize, usize, usize);
        if self.whom == 0 {
            return;
        }
        unsafe {
            match self.how {
                CALLBACK_WINDOW => Self::post(c"PostMessageW", self.whom, message, wave, header),
                CALLBACK_THREAD => Self::post(c"PostThreadMessageW", self.whom as u32 as usize, message, wave, header),
                CALLBACK_FUNCTION => {
                    core::mem::transmute::<usize, Function>(self.whom)(wave, message, self.with, header, 0)
                }
                CALLBACK_EVENT => {
                    SetEvent(self.whom as Handle);
                }
                _ => {}
            }
        }
    }
}

/// A buffer in the queue.
struct Entry {
    header: *mut Header,
    /// What the stream's count of frames written was when the last of it
    /// went in: when that many are taken, it is played.
    end: u64,
}

struct Inside {
    converter: Converter,
    queue: Vec<Entry>,
    /// Which of them goes in next, and from which frame on.
    at: usize,
    frame: u32,
    /// The loop it is in: from which buffer on, and how often still.
    round: Option<(usize, u32)>,
    paused: bool,
    running: bool,
    closed: bool,
    /// Frames of the program's own that went in since the last reset, and
    /// the last position given.
    given: u64,
    position: u64,
}

struct Wave {
    stream: Stream,
    format: Format,
    tell: Tell,
    /// As it was opened: a number, or the mapper.
    device: u32,
    volume: AtomicU32,
    thread: AtomicU32,
    turn: Lock<()>,
    inside: Lock<Inside>,
    bell: Bell,
}

/// The ones that are open. A handle is the address of one, and nothing is
/// read through a handle that is not in here.
static OPEN: Lock<Vec<Arc<Wave>>> = Lock::new(Vec::new());

/// The volume of the device for this program, right in the high half.
static VOLUME: AtomicU32 = AtomicU32::new(u32::MAX);

fn find(wave: Handle) -> Option<Arc<Wave>> {
    OPEN.with(|all| all.iter().find(|w| Arc::as_ptr(w) as usize == wave as usize).cloned())
}

impl Wave {
    fn handle(&self) -> usize {
        self as *const Wave as usize
    }

    fn gain(&self) {
        let (a, b) = (self.volume.load(Relaxed), VOLUME.load(Relaxed));
        let one = |shift: u32| ((a >> shift & 0xFFFF) as f32 / 65535.0) * ((b >> shift & 0xFFFF) as f32 / 65535.0);
        self.stream.gain([one(0), one(16)]);
    }

    /// Puts as much of the queue into the ring as there is room for.
    unsafe fn fill(&self, s: &mut Inside) {
        while s.at < s.queue.len() {
            let entry = &mut s.queue[s.at];
            let (data, frames, flags, loops) = unsafe {
                let h = &*entry.header;
                (h.data, h.length / self.format.align, h.flags, h.loops)
            };
            if s.frame == 0 && flags & WHDR_BEGINLOOP != 0 && s.round.is_none() {
                s.round = Some((s.at, loops.max(1)));
            }
            // Resampled, it may come to a frame more than its share.
            let room = self.stream.room().saturating_sub(2) * self.format.rate as u64 / RATE as u64;
            let n = ((frames - s.frame) as u64).min(room) as u32;
            if n > 0 {
                unsafe {
                    let from = data.add(s.frame as usize * self.format.align as usize);
                    s.converter.feed(from, n as usize, |l, r| self.stream.put(l, r));
                }
                s.frame += n;
                s.given += n as u64;
            }
            if s.frame < frames {
                return;
            }
            entry.end = self.stream.written();
            s.frame = 0;
            s.at += 1;
            if flags & WHDR_ENDLOOP != 0 {
                if let Some((from, left)) = s.round {
                    s.round = (left > 1).then_some((from, left - 1));
                    if left > 1 {
                        s.at = from;
                    }
                }
            }
        }
    }

    /// Starts it, stops it, or leaves it, as there is something to play.
    fn see_to(&self, s: &mut Inside) {
        let wanted = !s.paused && !s.queue.is_empty();
        if wanted && !s.running {
            s.running = self.stream.start().is_ok();
        } else if !wanted && s.running {
            self.stream.stop();
            s.running = false;
        }
    }

    /// Takes the buffers off the queue that have been played.
    fn played(&self, s: &mut Inside) -> Vec<usize> {
        let read = self.stream.read();
        // None that a loop may come back to.
        let most = s.round.map_or(s.at, |(from, _)| from.min(s.at));
        let n = s.queue[..most].iter().take_while(|e| e.end <= read).count();
        s.at -= n;
        s.round = s.round.map(|(from, left)| (from - n, left));
        s.queue.drain(..n).map(|e| finish(e.header)).collect()
    }

    fn done(&self, headers: Vec<usize>) {
        for h in headers {
            unsafe { self.tell.tell(WOM_DONE, self.handle(), h) };
        }
    }

    /// Runs `f` while the thread is calling nobody. From inside such a
    /// call it is this thread's turn already.
    fn in_turn<R>(&self, f: impl FnOnce() -> R) -> R {
        if unsafe { GetCurrentThreadId() } == self.thread.load(Acquire) { f() } else { self.turn.with(|_| f()) }
    }

    fn work(&self) {
        self.thread.store(unsafe { GetCurrentThreadId() }, Release);
        sound::urgent(true);
        let mut seen = u64::MAX;
        loop {
            let bell = self.bell.read();
            let (closed, idle) = self.turn.with(|_| {
                let (closed, headers, idle) = self.inside.with(|s| {
                    let headers = self.played(s);
                    unsafe { self.fill(s) };
                    self.see_to(s);
                    (s.closed, headers, !s.running)
                });
                self.done(headers);
                (closed, idle)
            });
            if closed {
                return;
            }
            if idle {
                self.bell.wait(bell, INFINITE);
            } else {
                seen = sound::wait(seen);
            }
        }
    }
}

/// Marks a buffer as played: the program's own again.
fn finish(header: *mut Header) -> usize {
    unsafe {
        let flags = &raw mut (*header).flags;
        flags.write_volatile(flags.read_volatile() & !WHDR_INQUEUE | WHDR_DONE);
    }
    header as usize
}

extern "system" fn run(wave: Handle) -> u32 {
    unsafe { Arc::from_raw(wave as *const Wave) }.work();
    0
}

/// A format as the program gives it, checked. How many bytes a second it
/// comes to is worked out and not read: Windows does not look either.
unsafe fn wanted(format: *const c_void) -> Option<Format> {
    /// Beyond these the resampler's table gets out of hand.
    const RATES: core::ops::RangeInclusive<u32> = 100..=400_000;
    const EXTENSIBLE: u16 = 0xFFFE;
    let mut own = [0u8; 40];
    unsafe {
        let from = format as *const u8;
        let long = (from as *const u16).read_unaligned() == EXTENSIBLE;
        core::ptr::copy_nonoverlapping(from, own.as_mut_ptr(), if long { 40 } else { 16 });
        let rate = (from.add(4) as *const u32).read_unaligned();
        let align = (from.add(12) as *const u16).read_unaligned();
        own[8..12].copy_from_slice(&rate.wrapping_mul(align as u32).to_le_bytes());
        samples::parse(own.as_ptr()).ok().filter(|f| RATES.contains(&f.rate) && f.channels <= 8)
    }
}

// ---- the devices ---------------------------------------------------------------

#[unsafe(no_mangle)]
pub extern "system" fn waveOutGetNumDevs() -> u32 {
    sound::about().is_some() as u32
}

/// WAVEOUTCAPS up to the name, and from it on.
fn caps(device: usize) -> Result<(u16, u32, Vec<u8>, u32), u32> {
    const WAVECAPS_VOLUME: u32 = 4;
    const WAVECAPS_LRVOLUME: u32 = 8;
    const WAVECAPS_SAMPLEACCURATE: u32 = 0x20;
    let about = sound::about().ok_or(no_device(device))?;
    if is_mapper(device) {
        return Ok((2, 0x500, b"Microsoft Sound Mapper".to_vec(), WAVECAPS_VOLUME | WAVECAPS_LRVOLUME));
    }
    if device != 0 && find(device as Handle).is_none() {
        return Err(MMSYSERR_BADDEVICEID);
    }
    Ok((100, 0xA00, name(&about), WAVECAPS_VOLUME | WAVECAPS_LRVOLUME | WAVECAPS_SAMPLEACCURATE))
}

/// "Speakers (Realtek(R) Audio)", as much as fits of it.
fn name(a: &About) -> Vec<u8> {
    let (what, by) = a.names();
    let mut name: Vec<u8> = [what, " (", by, ")"].concat().into_bytes();
    name.truncate(31);
    name
}

unsafe fn give_caps(device: usize, to: *mut u8, size: u32, wide: usize) -> u32 {
    /// Every format there is a bit for.
    const FORMATS: u32 = 0xF_FFFF;
    if size == 0 {
        return MMSYSERR_NOERROR;
    }
    let (product, version, name, support) = match caps(device) {
        Ok(c) => c,
        Err(e) => return e,
    };
    let whole = 8 + 32 * wide + 12;
    if to.is_null() || (size as usize) < whole {
        return MMSYSERR_INVALPARAM;
    }
    unsafe {
        to.write_bytes(0, whole);
        (to as *mut u16).write_unaligned(1);
        (to.add(2) as *mut u16).write_unaligned(product);
        (to.add(4) as *mut u32).write_unaligned(version);
        for (i, c) in name.iter().enumerate() {
            to.add(8 + i * wide).write(*c);
        }
        let rest = to.add(8 + 32 * wide);
        (rest as *mut u32).write_unaligned(FORMATS);
        (rest.add(4) as *mut u16).write_unaligned(2);
        (rest.add(8) as *mut u32).write_unaligned(support);
    }
    MMSYSERR_NOERROR
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn waveOutGetDevCapsA(device: usize, caps: *mut u8, size: u32) -> u32 {
    unsafe { give_caps(device, caps, size, 1) }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn waveOutGetDevCapsW(device: usize, caps: *mut u8, size: u32) -> u32 {
    unsafe { give_caps(device, caps, size, 2) }
}

// ---- opening and closing ---------------------------------------------------------

#[unsafe(no_mangle)]
pub unsafe extern "system" fn waveOutOpen(
    out: *mut Handle, device: u32, format: *const c_void, callback: usize, instance: usize, flags: u32,
) -> u32 {
    /// A tenth of a second.
    const RING: u32 = RATE / 10;
    let query = flags & WAVE_FORMAT_QUERY != 0;
    if flags & WAVE_MAPPED != 0 && is_mapper(device as usize) {
        return MMSYSERR_INVALFLAG;
    }
    if format.is_null() && sound::about().is_some() || out.is_null() && !query {
        return MMSYSERR_INVALPARAM;
    }
    unsafe {
        if !query {
            out.write_unaligned(core::ptr::null_mut());
        }
        if sound::about().is_none() || !is_mapper(device as usize) && device != 0 {
            return no_device(device as usize);
        }
        let Some(format) = wanted(format) else { return WAVERR_BADFORMAT };
        if query {
            return MMSYSERR_NOERROR;
        }
        let Ok(stream) = Stream::new(RING) else { return MMSYSERR_NOMEM };
        let wave = Arc::new(Wave {
            stream, format, device,
            tell: Tell { how: flags & CALLBACK_TYPEMASK, whom: callback, with: instance },
            volume: AtomicU32::new(u32::MAX),
            thread: AtomicU32::new(0),
            turn: Lock::new(()),
            inside: Lock::new(Inside {
                converter: Converter::new(format), queue: Vec::new(), at: 0, frame: 0, round: None,
                paused: false, running: false, closed: false, given: 0, position: 0,
            }),
            bell: Bell::new(),
        });
        wave.gain();
        let threads = Arc::into_raw(wave.clone());
        if !sync::begin(run, threads as Handle) {
            drop(Arc::from_raw(threads));
            return MMSYSERR_NOMEM;
        }
        let handle = wave.handle();
        out.write_unaligned(handle as Handle);
        let tell = wave.tell;
        OPEN.with(|all| all.push(wave));
        tell.tell(WOM_OPEN, handle, 0);
    }
    MMSYSERR_NOERROR
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn waveOutClose(wave: Handle) -> u32 {
    let Some(w) = find(wave) else { return MMSYSERR_INVALHANDLE };
    let closed = w.in_turn(|| w.inside.with(|s| {
        // What has just been played may not have been looked at yet.
        if s.queue.iter().any(|e| e.end > w.stream.read()) || s.at < s.queue.len() || s.closed {
            return false;
        }
        s.closed = true;
        s.paused = true;
        w.see_to(s);
        true
    }));
    if !closed {
        return WAVERR_STILLPLAYING;
    }
    OPEN.with(|all| all.retain(|o| !Arc::ptr_eq(o, &w)));
    w.bell.ring();
    unsafe { w.tell.tell(WOM_CLOSE, wave as usize, 0) };
    MMSYSERR_NOERROR
}

// ---- buffers -----------------------------------------------------------------------

/// Looks at a handle and a buffer, and hands on the buffer's flags.
unsafe fn with_header(wave: Handle, header: *mut Header, size: u32, f: impl FnOnce(&Wave, *mut u32) -> u32) -> u32 {
    let Some(w) = find(wave) else { return MMSYSERR_INVALHANDLE };
    if header.is_null() || size < HEADER {
        return MMSYSERR_INVALPARAM;
    }
    f(&w, unsafe { &raw mut (*header).flags })
}

/// There is nothing to prepare: the memory is only ever read from here.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn waveOutPrepareHeader(wave: Handle, header: *mut Header, size: u32) -> u32 {
    unsafe {
        with_header(wave, header, size, |_, flags| {
            *flags |= WHDR_PREPARED;
            MMSYSERR_NOERROR
        })
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn waveOutUnprepareHeader(wave: Handle, header: *mut Header, size: u32) -> u32 {
    unsafe {
        with_header(wave, header, size, |_, flags| {
            if flags.read_volatile() & WHDR_INQUEUE != 0 {
                return WAVERR_STILLPLAYING;
            }
            *flags &= !WHDR_PREPARED;
            MMSYSERR_NOERROR
        })
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn waveOutWrite(wave: Handle, header: *mut Header, size: u32) -> u32 {
    unsafe {
        with_header(wave, header, size, |w, flags| {
            let was = flags.read_volatile();
            if was & WHDR_PREPARED == 0 {
                return WAVERR_UNPREPARED;
            }
            if was & WHDR_INQUEUE != 0 {
                return WAVERR_STILLPLAYING;
            }
            w.inside.with(|s| {
                flags.write_volatile(was & !WHDR_DONE | WHDR_INQUEUE);
                s.queue.push(Entry { header, end: u64::MAX });
                // At once, not when the thread comes to it: the ring may
                // be nearly empty.
                w.fill(s);
                w.see_to(s);
            });
            w.bell.ring();
            MMSYSERR_NOERROR
        })
    }
}

/// Stops, gives every buffer back, and is at nought again.
#[unsafe(no_mangle)]
pub extern "system" fn waveOutReset(wave: Handle) -> u32 {
    let Some(w) = find(wave) else { return MMSYSERR_INVALHANDLE };
    w.in_turn(|| {
        let headers = w.inside.with(|s| {
            s.paused = true;
            w.see_to(s);
            w.stream.reset();
            s.converter.reset();
            (s.at, s.frame, s.round, s.paused, s.given, s.position) = (0, 0, None, false, 0, 0);
            s.queue.drain(..).map(|e| finish(e.header)).collect()
        });
        w.done(headers);
    });
    MMSYSERR_NOERROR
}

fn pause(wave: Handle, on: bool) -> u32 {
    let Some(w) = find(wave) else { return MMSYSERR_INVALHANDLE };
    w.inside.with(|s| {
        s.paused = on;
        w.see_to(s);
    });
    w.bell.ring();
    MMSYSERR_NOERROR
}

#[unsafe(no_mangle)]
pub extern "system" fn waveOutPause(wave: Handle) -> u32 {
    pause(wave, true)
}

#[unsafe(no_mangle)]
pub extern "system" fn waveOutRestart(wave: Handle) -> u32 {
    pause(wave, false)
}

/// Goes on past the loop at the end of this time round.
#[unsafe(no_mangle)]
pub extern "system" fn waveOutBreakLoop(wave: Handle) -> u32 {
    let Some(w) = find(wave) else { return MMSYSERR_INVALHANDLE };
    w.inside.with(|s| s.round = s.round.map(|(from, _)| (from, 1)));
    MMSYSERR_NOERROR
}

// ---- where it is, and how loud ------------------------------------------------------

/// In samples or in bytes; for any other way of counting Windows says
/// bytes as well, and that it did.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn waveOutGetPosition(wave: Handle, time: *mut u32, size: u32) -> u32 {
    const TIME_SAMPLES: u32 = 2;
    const TIME_BYTES: u32 = 4;
    let Some(w) = find(wave) else { return MMSYSERR_INVALHANDLE };
    if time.is_null() {
        return MMSYSERR_INVALPARAM;
    }
    if size < 12 {
        return MMSYSERR_ERROR;
    }
    let at = w.inside.with(|s| {
        let (whole, _) = w.stream.heard(sound::now());
        // The last few frames stay in the resampler, and are done with
        // when everything before them is.
        let own = if whole >= w.stream.written() { s.given } else {
            (whole as u128 * w.format.rate as u128 / RATE as u128) as u64
        };
        s.position = s.position.max(own.min(s.given));
        s.position
    });
    unsafe {
        if time.read_unaligned() == TIME_SAMPLES {
            time.add(1).write_unaligned(at as u32);
        } else {
            time.write_unaligned(TIME_BYTES);
            time.add(1).write_unaligned((at * w.format.align as u64) as u32);
        }
    }
    MMSYSERR_NOERROR
}

/// Of an open device, or by its number of the device for this program.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn waveOutGetVolume(wave: Handle, out: *mut u32) -> u32 {
    if out.is_null() {
        return MMSYSERR_INVALPARAM;
    }
    let volume = match find(wave) {
        Some(w) => w.volume.load(Relaxed),
        None if sound::about().is_none() => return no_device(wave as usize),
        None if wave.is_null() || is_mapper(wave as usize) => VOLUME.load(Relaxed),
        None => return MMSYSERR_INVALHANDLE,
    };
    unsafe { out.write_unaligned(volume) };
    MMSYSERR_NOERROR
}

#[unsafe(no_mangle)]
pub extern "system" fn waveOutSetVolume(wave: Handle, volume: u32) -> u32 {
    if let Some(w) = find(wave) {
        w.volume.store(volume, Relaxed);
        w.gain();
        return MMSYSERR_NOERROR;
    }
    if sound::about().is_none() {
        return no_device(wave as usize);
    }
    if !wave.is_null() && !is_mapper(wave as usize) {
        return MMSYSERR_INVALHANDLE;
    }
    VOLUME.store(volume, Relaxed);
    OPEN.with(|all| all.iter().for_each(|w| w.gain()));
    MMSYSERR_NOERROR
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn waveOutGetID(wave: Handle, out: *mut u32) -> u32 {
    let Some(w) = find(wave) else { return MMSYSERR_INVALHANDLE };
    if out.is_null() {
        return MMSYSERR_INVALPARAM;
    }
    unsafe { out.write_unaligned(w.device) };
    MMSYSERR_NOERROR
}
