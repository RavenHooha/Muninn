//! `IAudioClient`, 2 and 3, and what plays through one: the buffer, the
//! clock, the volume of the one stream.
//!
//! A program asks for a buffer of so many frames of its own format, writes
//! it, and gives it back; giving it back turns the frames into the mixer's
//! and puts them in the ring the kernel reads (`common/sound.rs`). How
//! much of the buffer is still waiting is worked out from how much of the
//! ring is.

use alloc::boxed::Box;
use alloc::vec::Vec;
use core::ffi::c_void;
use core::mem::offset_of;
use core::sync::atomic::{AtomicU32, Ordering::*};

use crate::com::{E_INVALIDARG, E_NOINTERFACE, E_POINTER, Guid, IID_IAGILEOBJECT, IID_IUNKNOWN, S_FALSE, S_OK, guid};
use crate::errors::*;
use crate::object::{self, Head, Lock, Object, Whole, answer, context, give, part, put, task_bytes, whole};
use crate::samples::{self, Converter, Format, RATE, Wrong};
use crate::session::{self, Session, in_range};
use crate::sound::{self, PERIOD, Stream};
use crate::pump;

type Handle = *mut c_void;

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn GetCurrentProcess() -> Handle;
    fn DuplicateHandle(from: Handle, handle: Handle, to: Handle, out: *mut Handle, access: u32, inherit: i32, how: u32) -> i32;
    fn CloseHandle(handle: Handle) -> i32;
}

const IID_CLIENT: Guid = guid(0x1CB9_AD4C, 0xDBFA, 0x4C32, [0xB1, 0x78, 0xC2, 0xF5, 0x68, 0xA7, 0x03, 0xB2]);
const IID_CLIENT2: Guid = guid(0x7267_78CD, 0xF60A, 0x4EDA, [0x82, 0xDE, 0xE4, 0x76, 0x10, 0xCD, 0x78, 0xAA]);
const IID_CLIENT3: Guid = guid(0x7ED4_EE07, 0x8E67, 0x4CD4, [0x8C, 0x1A, 0x2B, 0x7A, 0x59, 0x87, 0xAD, 0x42]);
const IID_RENDER: Guid = guid(0xF294_ACFC, 0x3146, 0x4483, [0xA7, 0xBF, 0xAD, 0xDC, 0xA7, 0xC2, 0x60, 0xE2]);
const IID_CAPTURE: Guid = guid(0xC8AD_BD64, 0xE71E, 0x48A0, [0xA4, 0xDE, 0x18, 0x5C, 0x39, 0x5C, 0xD3, 0x17]);
const IID_CLOCK: Guid = guid(0xCD63_314F, 0x3FBA, 0x4A1B, [0x81, 0x2C, 0xEF, 0x96, 0x35, 0x87, 0x28, 0xE7]);
const IID_CLOCK2: Guid = guid(0x6F49_FF73, 0x6727, 0x49AC, [0xA0, 0x08, 0xD9, 0x8C, 0xF5, 0xE7, 0x00, 0x48]);
const IID_RATE: Guid = guid(0xF6E4_C0A0, 0x46D9, 0x4FB8, [0xBE, 0x21, 0x57, 0xA3, 0xEF, 0x2B, 0x62, 0x6C]);
const IID_VOLUME: Guid = guid(0x9301_4887, 0x242D, 0x4068, [0x8A, 0x15, 0xCF, 0x5E, 0x93, 0xB9, 0x0F, 0xE3]);

/// AUDCLNT_SHAREMODE_.
const SHARED: u32 = 0;
const EXCLUSIVE: u32 = 1;
/// AUDCLNT_STREAMFLAGS_ and AUDCLNT_SESSIONFLAGS_.
const CROSSPROCESS: u32 = 0x1_0000;
const LOOPBACK: u32 = 0x2_0000;
const EVENTCALLBACK: u32 = 0x4_0000;
const NOPERSIST: u32 = 0x8_0000;
const RATEADJUST: u32 = 0x10_0000;
const SRC_DEFAULT_QUALITY: u32 = 0x0800_0000;
const SESSION_FLAGS: u32 = 0x7000_0000;
const AUTOCONVERTPCM: u32 = 0x8000_0000;
/// AUDCLNT_BUFFERFLAGS_SILENT.
const SILENT: u32 = 2;

/// REFERENCE_TIME: how many a second.
const TICKS: i64 = 10_000_000;
const PERIOD_TICKS: i64 = 100_000;
/// What it could be if anybody had the device alone; Windows gives the
/// chip's own.
const LEAST_TICKS: i64 = 30_000;

const CHANNELS_MOST: u32 = 8;
/// AUTOCONVERTPCM takes these rates.
const RATES: core::ops::RangeInclusive<u32> = 1_000..=384_000;

/// A WAVEFORMATEXTENSIBLE of the mixer's rate, two channels, `tag` 1 for
/// whole numbers and 3 for floats.
pub fn extensible(tag: u16, bits: u16) -> [u8; 40] {
    let align = 2 * bits / 8;
    let mut f = [0u8; 40];
    f[0..2].copy_from_slice(&0xFFFEu16.to_le_bytes());
    f[2..4].copy_from_slice(&2u16.to_le_bytes());
    f[4..8].copy_from_slice(&RATE.to_le_bytes());
    f[8..12].copy_from_slice(&(RATE * align as u32).to_le_bytes());
    f[12..14].copy_from_slice(&align.to_le_bytes());
    f[14..16].copy_from_slice(&bits.to_le_bytes());
    f[16..18].copy_from_slice(&22u16.to_le_bytes());
    f[18..20].copy_from_slice(&bits.to_le_bytes());
    // Front left and right.
    f[20..24].copy_from_slice(&3u32.to_le_bytes());
    f[24..26].copy_from_slice(&tag.to_le_bytes());
    f[28..40].copy_from_slice(&[0, 0, 0x10, 0, 0x80, 0, 0, 0xAA, 0, 0x38, 0x9B, 0x71]);
    f
}

fn mix_format() -> *mut u8 {
    task_bytes(&extensible(3, 32))
}

// ---- what is behind an initialised one ---------------------------------------

/// A stream and what of its volume is its own. The session it is in looks
/// at it too, from whichever thread changes the session's volume.
pub struct Playing {
    stream: Stream,
    /// What `IAudioStreamVolume` set and the mixer applies, as the bits of
    /// floats.
    own: [AtomicU32; 2],
    /// And what the session gives it on top.
    by: [AtomicU32; 2],
}

fn float(a: &AtomicU32) -> f32 {
    f32::from_bits(a.load(Relaxed))
}

impl Playing {
    pub fn gain(&self, by: [f32; 2]) {
        for (at, v) in self.by.iter().zip(by) {
            at.store(v.to_bits(), Relaxed);
        }
        self.apply();
    }

    fn apply(&self) {
        self.stream.gain([0, 1].map(|c| float(&self.own[c]) * float(&self.by[c])));
    }

    pub fn peak(&self) -> [f32; 2] {
        self.stream.peak()
    }
}

struct Set {
    format: Format,
    playing: Box<Playing>,
    converter: Converter,
    session: &'static Session,
    /// Frames of the program's own that it may have waiting.
    frames: u32,
    buffer: Vec<u8>,
    /// How many of them it is writing at the moment, if any.
    got: Option<u32>,
    /// Frames given back since the start or the last reset.
    given: u64,
    /// Whether it asked for events, and what it gave to set.
    events: bool,
    event: Handle,
    running: bool,
    /// Whether the log has it.
    told: bool,
    volumes: Vec<f32>,
    /// The last position given, so that none is ever before it.
    position: u64,
}

impl Set {
    /// Frames of the program's that the mixer's `frames` come to.
    fn own(&self, frames: u64) -> u64 {
        if self.format.rate == RATE { frames } else { (frames as u128 * self.format.rate as u128 / RATE as u128) as u64 }
    }

    /// How much is waiting to be played.
    fn waiting(&self) -> u32 {
        let read = self.playing.stream.read();
        // When everything made of them is gone, so are they: the last few
        // stay in the resampler until there are more.
        if read == self.playing.stream.written() {
            return 0;
        }
        self.given.saturating_sub(self.own(read)).min(self.frames as u64) as u32
    }

    /// Which frame is heard now, and when that is.
    fn heard(&mut self) -> (u64, u64) {
        let when = sound::now();
        let (whole, part) = self.playing.stream.heard(when);
        let own = if whole >= self.playing.stream.written() {
            // The last few frames stay in the resampler, and are done with
            // when everything before them is.
            self.given
        } else {
            (((whole as u128) << 32 | part as u128) * self.format.rate as u128 / RATE as u128 >> 32) as u64
        };
        self.position = self.position.max(own.min(self.given));
        (self.position, when)
    }

    fn stop(&mut self, whose: usize) {
        if self.running {
            pump::remove(whose);
            self.playing.stream.stop();
            self.running = false;
            self.session.runs(false);
        }
    }
}

#[repr(C)]
struct Client {
    head: Head,
    render: &'static RenderTable,
    clock: &'static ClockTable,
    clock2: &'static Clock2Table,
    volume: &'static VolumeTable,
    set: Lock<Option<Set>>,
}

const RENDER_AT: usize = offset_of!(Client, render);
const CLOCK_AT: usize = offset_of!(Client, clock);
const CLOCK2_AT: usize = offset_of!(Client, clock2);
const VOLUME_AT: usize = offset_of!(Client, volume);

impl Drop for Client {
    fn drop(&mut self) {
        let whose = self as *const Client as usize;
        if let Some(mut set) = self.set.with(|s| s.take()) {
            set.stop(whose);
            if set.told {
                sound::log(alloc::format!("mmdevapi: a stream ends, short of {} frame(s) while it ran\0", set.playing.stream.starved()).as_bytes());
            }
            set.session.detach(&*set.playing);
            if !set.event.is_null() {
                unsafe { CloseHandle(set.event) };
            }
        }
    }
}

pub fn new(iid: &Guid) -> Option<Object> {
    [IID_CLIENT, IID_CLIENT2, IID_CLIENT3].contains(iid).then(|| give(Client {
        head: Head::new(&CLIENT_TABLE),
        render: &RENDER_TABLE, clock: &CLOCK_TABLE, clock2: &CLOCK2_TABLE, volume: &VOLUME_TABLE,
        set: Lock::new(None),
    }))
}

/// Runs `f` on what is behind an interface `at` bytes in, once there is
/// something.
unsafe fn with(this: Object, at: usize, f: impl FnOnce(&mut Set) -> i32) -> i32 {
    unsafe {
        let client = &*(whole(this, at) as *const Client);
        client.set.with(|s| s.as_mut().map_or(NOT_INITIALIZED, f))
    }
}

impl Whole for Client {
    unsafe extern "system" fn query(this: Object, iid: *const Guid, out: *mut Object) -> i32 {
        unsafe { answer(this, iid, out, &[IID_IUNKNOWN, IID_IAGILEOBJECT, IID_CLIENT, IID_CLIENT2, IID_CLIENT3]) }
    }
}

// ---- IAudioClient3 -------------------------------------------------------------

#[repr(C)]
struct ClientTable {
    query: unsafe extern "system" fn(Object, *const Guid, *mut Object) -> i32,
    add_ref: unsafe extern "system" fn(Object) -> u32,
    release: unsafe extern "system" fn(Object) -> u32,
    initialize: unsafe extern "system" fn(Object, u32, u32, i64, i64, *const u8, *const Guid) -> i32,
    size: unsafe extern "system" fn(Object, *mut u32) -> i32,
    latency: unsafe extern "system" fn(Object, *mut i64) -> i32,
    padding: unsafe extern "system" fn(Object, *mut u32) -> i32,
    supported: unsafe extern "system" fn(Object, u32, *const u8, *mut *mut u8) -> i32,
    format: unsafe extern "system" fn(Object, *mut *mut u8) -> i32,
    period: unsafe extern "system" fn(Object, *mut i64, *mut i64) -> i32,
    start: unsafe extern "system" fn(Object) -> i32,
    stop: unsafe extern "system" fn(Object) -> i32,
    reset: unsafe extern "system" fn(Object) -> i32,
    event: unsafe extern "system" fn(Object, Handle) -> i32,
    service: unsafe extern "system" fn(Object, *const Guid, *mut Object) -> i32,
    offload: unsafe extern "system" fn(Object, u32, *mut i32) -> i32,
    properties: unsafe extern "system" fn(Object, *const u32) -> i32,
    limits: unsafe extern "system" fn(Object, *const u8, i32, *mut i64, *mut i64) -> i32,
    engine: unsafe extern "system" fn(Object, *const u8, *mut u32, *mut u32, *mut u32, *mut u32) -> i32,
    engine_now: unsafe extern "system" fn(Object, *mut *mut u8, *mut u32) -> i32,
    initialize_shared: unsafe extern "system" fn(Object, u32, u32, *const u8, *const Guid) -> i32,
}

static CLIENT_TABLE: ClientTable = ClientTable {
    query: Client::query,
    add_ref: object::add_ref,
    release: object::release::<Client>,
    initialize: client_initialize,
    size: client_size,
    latency: client_latency,
    padding: client_padding,
    supported: client_supported,
    format: client_format,
    period: client_period,
    start: client_start,
    stop: client_stop,
    reset: client_reset,
    event: client_event,
    service: client_service,
    offload: client_offload,
    properties: client_properties,
    limits: client_limits,
    engine: client_engine,
    engine_now: client_engine_now,
    initialize_shared: client_initialize_shared,
};

/// The buffer Windows gives for a wish: what was asked for, but never less
/// than two periods and a tenth of one - 22 ms - and a few frames more
/// where it has to be resampled, more of them when it is to be done `well`.
/// Exact for the rates there are; Windows has two frames less for 64 and
/// 176.4 kHz.
fn frames_for(rate: u32, wish: i64, well: bool) -> u32 {
    let least = if rate == RATE {
        1056
    } else {
        let by = (rate as f64 / RATE as f64).max(1.0);
        let extra = if rate < RATE { 14.0 } else { 6.0 + 9.0 * by };
        let filter = if well { ((51.0 * by + 1.999) as u32) & !1 } else { 0 };
        (2.0 * rate.div_ceil(100) as f64 + rate as f64 / 500.0 + extra) as u32 + filter
    };
    let asked = (wish as u128 * rate as u128).div_ceil(TICKS as u128) as u32;
    least.max(asked)
}

unsafe fn set_up(this: Object, flags: u32, wish: i64, format: Format, session: *const Guid) -> i32 {
    /// Twenty seconds, which is as long a ring as the kernel takes.
    const LONGEST: i64 = 20 * TICKS;
    unsafe {
        let client = &*(this as *const Client);
        client.set.with(|set| {
            if set.is_some() {
                return ALREADY_INITIALIZED;
            }
            let frames = frames_for(format.rate, wish.min(LONGEST - TICKS), flags & SRC_DEFAULT_QUALITY != 0);
            // As much of the mixer's as the buffer comes to, and room for
            // what the resampler may round up.
            let ring = (frames as u64 * RATE as u64).div_ceil(format.rate as u64) as u32
                + if format.rate == RATE { 0 } else { PERIOD };
            let stream = match Stream::new(ring) {
                Ok(s) => s,
                Err(_) => {
                    sound::log(b"mmdevapi: the kernel would not take another stream\0");
                    return ENDPOINT_CREATE_FAILED;
                }
            };
            let one = || [AtomicU32::new(1.0f32.to_bits()), AtomicU32::new(1.0f32.to_bits())];
            let playing = Box::new(Playing { stream, own: one(), by: one() });
            let session = session::find(context(session));
            session.attach(&*playing);
            *set = Some(Set {
                format, playing, converter: Converter::new(format), session, frames,
                buffer: alloc::vec![0; frames as usize * format.align as usize],
                got: None, given: 0,
                events: flags & EVENTCALLBACK != 0, event: core::ptr::null_mut(),
                running: false, told: false, volumes: alloc::vec![1.0; format.channels as usize], position: 0,
            });
            S_OK
        })
    }
}

/// Reads the format of a stream to be, which is not refused for being
/// another rate if `any_rate`.
unsafe fn wanted(format: *const u8, any_rate: bool) -> Result<Format, i32> {
    let f = unsafe { samples::parse(format) }
        .map_err(|e| if e == Wrong::Unknown { UNSUPPORTED_FORMAT } else { E_INVALIDARG })?;
    if f.channels > CHANNELS_MOST {
        return Err(E_INVALIDARG);
    }
    if f.rate != RATE && !(any_rate && RATES.contains(&f.rate)) {
        return Err(UNSUPPORTED_FORMAT);
    }
    Ok(f)
}

unsafe extern "system" fn client_initialize(
    this: Object, mode: u32, flags: u32, wish: i64, _period: i64, format: *const u8, session: *const Guid,
) -> i32 {
    if format.is_null() {
        return E_POINTER;
    }
    unsafe {
        if (*(this as *const Client)).set.with(|s| s.is_some()) {
            return ALREADY_INITIALIZED;
        }
        const KNOWN: u32 = LOOPBACK | EVENTCALLBACK | NOPERSIST | RATEADJUST | SRC_DEFAULT_QUALITY
            | SESSION_FLAGS | AUTOCONVERTPCM;
        if mode > EXCLUSIVE || wish < 0 || flags & CROSSPROCESS != 0 {
            return E_INVALIDARG;
        }
        if flags & !KNOWN != 0 {
            return INVALID_STREAM_FLAG;
        }
        if mode == EXCLUSIVE {
            sound::log(b"mmdevapi: exclusive mode was asked for and refused: the mixer has the device\0");
            return EXCLUSIVE_MODE_NOT_ALLOWED;
        }
        if flags & SRC_DEFAULT_QUALITY != 0 && flags & AUTOCONVERTPCM == 0 {
            return E_INVALIDARG;
        }
        let converts = flags & AUTOCONVERTPCM != 0;
        let format = match wanted(format, converts) {
            Ok(f) => f,
            Err(e) => return e,
        };
        if converts && format.kind == samples::Kind::F64 {
            return UNSUPPORTED_FORMAT;
        }
        if flags & LOOPBACK != 0 {
            sound::log(b"mmdevapi: recording what is played was asked for and refused: it is not built\0");
            return WRONG_ENDPOINT_TYPE;
        }
        if flags & RATEADJUST != 0 {
            sound::log(b"mmdevapi: a stream whose rate can be changed was asked for and refused: it is not built\0");
            return INVALID_STREAM_FLAG;
        }
        set_up(this, flags, wish, format, session)
    }
}

/// A stream by the period, of which there is one length.
unsafe extern "system" fn client_initialize_shared(
    this: Object, flags: u32, period: u32, format: *const u8, session: *const Guid,
) -> i32 {
    /// AUDCLNT_E_INVALID_DEVICE_PERIOD.
    const INVALID_PERIOD: i32 = 0x8889_0020u32 as i32;
    if format.is_null() {
        return E_POINTER;
    }
    unsafe {
        if (*(this as *const Client)).set.with(|s| s.is_some()) {
            return ALREADY_INITIALIZED;
        }
        if flags & EVENTCALLBACK == 0 || flags & !(EVENTCALLBACK | AUTOCONVERTPCM | SRC_DEFAULT_QUALITY | SESSION_FLAGS) != 0 {
            return INVALID_STREAM_FLAG;
        }
        let format = match wanted(format, false) {
            Ok(f) => f,
            Err(e) => return e,
        };
        if period != PERIOD {
            return INVALID_PERIOD;
        }
        set_up(this, flags, 0, format, session)
    }
}

unsafe extern "system" fn client_size(this: Object, out: *mut u32) -> i32 {
    unsafe {
        with(this, 0, |s| {
            if out.is_null() {
                return E_POINTER;
            }
            put(out, s.frames);
            S_OK
        })
    }
}

/// Nothing on top of the buffer, as Windows has it: what is given back is
/// taken within the period and heard within the next.
unsafe extern "system" fn client_latency(this: Object, out: *mut i64) -> i32 {
    unsafe {
        with(this, 0, |_| {
            if out.is_null() {
                return E_POINTER;
            }
            put(out, 0);
            S_OK
        })
    }
}

unsafe extern "system" fn client_padding(this: Object, out: *mut u32) -> i32 {
    unsafe {
        with(this, 0, |s| {
            if out.is_null() {
                return E_POINTER;
            }
            put(out, s.waiting());
            S_OK
        })
    }
}

unsafe extern "system" fn client_supported(_this: Object, mode: u32, format: *const u8, closest: *mut *mut u8) -> i32 {
    if format.is_null() || (mode == SHARED && closest.is_null()) {
        return E_POINTER;
    }
    unsafe {
        if !closest.is_null() {
            put(closest, core::ptr::null_mut());
        }
        if mode > EXCLUSIVE {
            return UNSUPPORTED_FORMAT;
        }
        let found = samples::parse(format);
        match found.err() {
            Some(Wrong::Broken) => return E_INVALIDARG,
            Some(Wrong::Crowded) => return UNSUPPORTED_FORMAT,
            _ => {}
        }
        if mode == EXCLUSIVE {
            return EXCLUSIVE_MODE_NOT_ALLOWED;
        }
        match found {
            Ok(f) if f.rate == 0 => UNSUPPORTED_FORMAT,
            Ok(f) if f.rate == RATE && f.channels <= CHANNELS_MOST => S_OK,
            _ => {
                put(closest, mix_format());
                S_FALSE
            }
        }
    }
}

unsafe extern "system" fn client_format(_this: Object, out: *mut *mut u8) -> i32 {
    if out.is_null() {
        return E_POINTER;
    }
    unsafe { put(out, mix_format()) };
    S_OK
}

unsafe extern "system" fn client_period(_this: Object, usual: *mut i64, least: *mut i64) -> i32 {
    if usual.is_null() && least.is_null() {
        return E_POINTER;
    }
    unsafe {
        if !usual.is_null() {
            put(usual, PERIOD_TICKS);
        }
        if !least.is_null() {
            put(least, LEAST_TICKS);
        }
    }
    S_OK
}

unsafe extern "system" fn client_start(this: Object) -> i32 {
    unsafe {
        let whose = this as usize;
        with(this, 0, |s| {
            if s.running {
                return NOT_STOPPED;
            }
            if s.events && s.event.is_null() {
                return EVENTHANDLE_NOT_SET;
            }
            // First, so that the period the start itself mixes sets it.
            if s.events && !pump::add(whose, s.event) {
                return DEVICE_INVALIDATED;
            }
            if s.playing.stream.start().is_err() {
                pump::remove(whose);
                sound::log(b"mmdevapi: the kernel would not start a stream\0");
                return DEVICE_INVALIDATED;
            }
            s.running = true;
            s.session.runs(true);
            // Which program plays, and how, is the first thing to know of
            // one that is not heard. Once, for some start for every sound.
            if !s.told {
                s.told = true;
                sound::log(alloc::format!("mmdevapi: a stream starts: {} Hz, {} channel(s), {} bytes a frame, a buffer of {}{}\0",
                    s.format.rate, s.format.channels, s.format.align, s.frames, if s.events { ", with events" } else { "" }).as_bytes());
            }
            S_OK
        })
    }
}

unsafe extern "system" fn client_stop(this: Object) -> i32 {
    unsafe {
        let whose = this as usize;
        with(this, 0, |s| {
            if !s.running {
                return S_FALSE;
            }
            s.stop(whose);
            S_OK
        })
    }
}

unsafe extern "system" fn client_reset(this: Object) -> i32 {
    unsafe {
        with(this, 0, |s| {
            if s.running {
                return NOT_STOPPED;
            }
            if s.got.is_some() {
                return BUFFER_OPERATION_PENDING;
            }
            s.playing.stream.reset();
            s.converter.reset();
            s.given = 0;
            s.position = 0;
            S_OK
        })
    }
}

unsafe extern "system" fn client_event(this: Object, event: Handle) -> i32 {
    const DUPLICATE_SAME_ACCESS: u32 = 2;
    unsafe {
        with(this, 0, |s| {
            if event.is_null() {
                return E_INVALIDARG;
            }
            if !s.events {
                return EVENTHANDLE_NOT_EXPECTED;
            }
            if !s.event.is_null() {
                return E_UNEXPECTED;
            }
            // Its own, so that the program may close the one it gave.
            let mut own = core::ptr::null_mut();
            let me = GetCurrentProcess();
            if DuplicateHandle(me, event, me, &mut own, 0, 0, DUPLICATE_SAME_ACCESS) == 0 {
                return E_HANDLE;
            }
            s.event = own;
            S_OK
        })
    }
}

unsafe extern "system" fn client_service(this: Object, iid: *const Guid, out: *mut Object) -> i32 {
    if out.is_null() || iid.is_null() {
        return E_POINTER;
    }
    unsafe {
        put(out, core::ptr::null_mut());
        let iid = iid.read_unaligned();
        let mut session = None;
        let r = with(this, 0, |s| {
            session = Some(s.session);
            S_OK
        });
        let Some(session) = session else { return r };
        match iid {
            IID_RENDER => part(this, RENDER_AT, out),
            IID_CLOCK => part(this, CLOCK_AT, out),
            IID_VOLUME => part(this, VOLUME_AT, out),
            IID_CAPTURE => WRONG_ENDPOINT_TYPE,
            // Only for a stream made with RATEADJUST.
            IID_RATE => E_INVALIDARG,
            session::IID_CONTROL | session::IID_SIMPLE | session::IID_CHANNELS => session::service(session, &iid, out),
            _ => E_NOINTERFACE,
        }
    }
}

unsafe extern "system" fn client_offload(_this: Object, _category: u32, out: *mut i32) -> i32 {
    if out.is_null() {
        return E_POINTER;
    }
    unsafe { put(out, 0) };
    S_OK
}

/// AudioClientProperties: its size, whether to offload, what is played, and
/// options, which the first version of it did not have. What it says is
/// about effects and about who makes way for whom, of which there is
/// neither here; only what cannot be is refused.
unsafe extern "system" fn client_properties(_this: Object, with: *const u32) -> i32 {
    /// AUDIO_STREAM_CATEGORY goes to AudioCategory_VoiceTyping; the four
    /// options are RAW, MATCH_FORMAT, AMBISONICS and one for loopback.
    const CATEGORIES: u32 = 16;
    const OPTIONS: u32 = 0xF;
    if with.is_null() {
        return E_POINTER;
    }
    unsafe {
        let at = |i: usize| with.add(i).read_unaligned();
        let size = at(0);
        if size != 12 && size != 16 {
            return E_INVALIDARG;
        }
        if at(2) >= CATEGORIES || (size == 16 && at(3) & !OPTIONS != 0) {
            return E_INVALIDARG;
        }
        if at(1) != 0 {
            return ENDPOINT_OFFLOAD_NOT_CAPABLE;
        }
    }
    S_OK
}

unsafe extern "system" fn client_limits(
    _this: Object, _format: *const u8, _event: i32, _least: *mut i64, _most: *mut i64,
) -> i32 {
    OFFLOAD_MODE_ONLY
}

unsafe extern "system" fn client_engine(
    _this: Object, format: *const u8, usual: *mut u32, step: *mut u32, least: *mut u32, most: *mut u32,
) -> i32 {
    let outs = [usual, step, least, most];
    if format.is_null() || outs.iter().any(|o| o.is_null()) {
        return E_POINTER;
    }
    unsafe {
        if let Err(e) = wanted(format, false) {
            return e;
        }
        for out in outs {
            put(out, PERIOD);
        }
    }
    S_OK
}

unsafe extern "system" fn client_engine_now(_this: Object, format: *mut *mut u8, period: *mut u32) -> i32 {
    if format.is_null() || period.is_null() {
        return E_POINTER;
    }
    unsafe {
        put(format, mix_format());
        put(period, PERIOD);
    }
    S_OK
}

// ---- IAudioRenderClient -------------------------------------------------------

#[repr(C)]
struct RenderTable {
    query: unsafe extern "system" fn(Object, *const Guid, *mut Object) -> i32,
    add_ref: unsafe extern "system" fn(Object) -> u32,
    release: unsafe extern "system" fn(Object) -> u32,
    get: unsafe extern "system" fn(Object, u32, *mut *mut u8) -> i32,
    give: unsafe extern "system" fn(Object, u32, u32) -> i32,
}

static RENDER_TABLE: RenderTable = RenderTable {
    query: render_query,
    add_ref: object::part_add_ref::<RENDER_AT>,
    release: object::part_release::<Client, RENDER_AT>,
    get: render_get,
    give: render_give,
};

unsafe extern "system" fn render_query(this: Object, iid: *const Guid, out: *mut Object) -> i32 {
    unsafe { answer(this, iid, out, &[IID_IUNKNOWN, IID_RENDER]) }
}

unsafe extern "system" fn render_get(this: Object, frames: u32, out: *mut *mut u8) -> i32 {
    if out.is_null() {
        return E_POINTER;
    }
    unsafe {
        put(out, core::ptr::null_mut());
        with(this, RENDER_AT, |s| {
            if s.got.is_some() {
                return OUT_OF_ORDER;
            }
            if frames == 0 {
                return S_OK;
            }
            if frames > s.frames - s.waiting() {
                return BUFFER_TOO_LARGE;
            }
            s.got = Some(frames);
            put(out, s.buffer.as_mut_ptr());
            S_OK
        })
    }
}

unsafe extern "system" fn render_give(this: Object, frames: u32, flags: u32) -> i32 {
    unsafe {
        with(this, RENDER_AT, |s| {
            if flags & !SILENT != 0 {
                return E_INVALIDARG;
            }
            let Some(got) = s.got else {
                return if frames == 0 { S_OK } else { OUT_OF_ORDER };
            };
            if frames > got {
                return INVALID_SIZE;
            }
            s.got = None;
            let data = if flags & SILENT != 0 { core::ptr::null() } else { s.buffer.as_ptr() };
            let stream = &s.playing.stream;
            s.converter.feed(data, frames as usize, |l, r| stream.put(l, r));
            s.given += frames as u64;
            S_OK
        })
    }
}

// ---- IAudioClock and IAudioClock2 -----------------------------------------------

#[repr(C)]
struct ClockTable {
    query: unsafe extern "system" fn(Object, *const Guid, *mut Object) -> i32,
    add_ref: unsafe extern "system" fn(Object) -> u32,
    release: unsafe extern "system" fn(Object) -> u32,
    frequency: unsafe extern "system" fn(Object, *mut u64) -> i32,
    position: unsafe extern "system" fn(Object, *mut u64, *mut u64) -> i32,
    characteristics: unsafe extern "system" fn(Object, *mut u32) -> i32,
}

static CLOCK_TABLE: ClockTable = ClockTable {
    query: clock_query::<CLOCK_AT>,
    add_ref: object::part_add_ref::<CLOCK_AT>,
    release: object::part_release::<Client, CLOCK_AT>,
    frequency: clock_frequency,
    position: clock_position,
    characteristics: clock_characteristics,
};

#[repr(C)]
struct Clock2Table {
    query: unsafe extern "system" fn(Object, *const Guid, *mut Object) -> i32,
    add_ref: unsafe extern "system" fn(Object) -> u32,
    release: unsafe extern "system" fn(Object) -> u32,
    position: unsafe extern "system" fn(Object, *mut u64, *mut u64) -> i32,
}

static CLOCK2_TABLE: Clock2Table = Clock2Table {
    query: clock_query::<CLOCK2_AT>,
    add_ref: object::part_add_ref::<CLOCK2_AT>,
    release: object::part_release::<Client, CLOCK2_AT>,
    position: clock2_position,
};

unsafe extern "system" fn clock_query<const AT: usize>(this: Object, iid: *const Guid, out: *mut Object) -> i32 {
    if iid.is_null() || out.is_null() {
        return E_POINTER;
    }
    unsafe {
        let client = whole(this, AT);
        match iid.read_unaligned() {
            IID_IUNKNOWN | IID_CLOCK => part(client, CLOCK_AT, out),
            IID_CLOCK2 => part(client, CLOCK2_AT, out),
            _ => {
                put(out, core::ptr::null_mut());
                E_NOINTERFACE
            }
        }
    }
}

/// In bytes a second of the program's format, and the position in bytes.
unsafe extern "system" fn clock_frequency(this: Object, out: *mut u64) -> i32 {
    if out.is_null() {
        return E_POINTER;
    }
    unsafe {
        with(this, CLOCK_AT, |s| {
            put(out, s.format.rate as u64 * s.format.align as u64);
            S_OK
        })
    }
}

/// The performance counter, in the hundreds of nanoseconds both clocks give
/// it in.
fn in_ticks(when: u64) -> u64 {
    (when as u128 * TICKS as u128 / sound::hz() as u128) as u64
}

unsafe extern "system" fn clock_position(this: Object, out: *mut u64, at: *mut u64) -> i32 {
    if out.is_null() {
        return E_POINTER;
    }
    unsafe {
        with(this, CLOCK_AT, |s| {
            let (frame, when) = s.heard();
            put(out, frame * s.format.align as u64);
            if !at.is_null() {
                put(at, in_ticks(when));
            }
            S_OK
        })
    }
}

unsafe extern "system" fn clock_characteristics(_this: Object, out: *mut u32) -> i32 {
    /// AUDIOCLOCK_CHARACTERISTIC_FIXED_FREQ.
    const FIXED: u32 = 1;
    if out.is_null() {
        return E_POINTER;
    }
    unsafe { put(out, FIXED) };
    S_OK
}

/// In frames of the device's.
unsafe extern "system" fn clock2_position(this: Object, out: *mut u64, at: *mut u64) -> i32 {
    if out.is_null() {
        return E_POINTER;
    }
    unsafe {
        with(this, CLOCK2_AT, |s| {
            let (frame, when) = s.heard();
            put(out, (frame as u128 * RATE as u128 / s.format.rate as u128) as u64);
            if !at.is_null() {
                put(at, in_ticks(when));
            }
            S_OK
        })
    }
}

// ---- IAudioStreamVolume --------------------------------------------------------

#[repr(C)]
struct VolumeTable {
    query: unsafe extern "system" fn(Object, *const Guid, *mut Object) -> i32,
    add_ref: unsafe extern "system" fn(Object) -> u32,
    release: unsafe extern "system" fn(Object) -> u32,
    count: unsafe extern "system" fn(Object, *mut u32) -> i32,
    set: unsafe extern "system" fn(Object, u32, f32) -> i32,
    get: unsafe extern "system" fn(Object, u32, *mut f32) -> i32,
    set_all: unsafe extern "system" fn(Object, u32, *const f32) -> i32,
    get_all: unsafe extern "system" fn(Object, u32, *mut f32) -> i32,
}

static VOLUME_TABLE: VolumeTable = VolumeTable {
    query: volume_query,
    add_ref: object::part_add_ref::<VOLUME_AT>,
    release: object::part_release::<Client, VOLUME_AT>,
    count: volume_count,
    set: volume_set,
    get: volume_get,
    set_all: volume_set_all,
    get_all: volume_get_all,
};

unsafe extern "system" fn volume_query(this: Object, iid: *const Guid, out: *mut Object) -> i32 {
    unsafe { answer(this, iid, out, &[IID_IUNKNOWN, IID_VOLUME]) }
}

/// Two channels, or one, are the mixer's to turn down, which it does from
/// the next period on. Of more, each goes into the two as loud as it is to
/// be, so a change is heard when what is given back next is.
fn set_volumes(s: &mut Set) {
    let v = &s.volumes;
    let own = match v[..] {
        [one] => [one, one],
        [left, right] => [left, right],
        _ => {
            s.converter.volumes(v);
            return;
        }
    };
    for (at, v) in s.playing.own.iter().zip(own) {
        at.store(v.to_bits(), Relaxed);
    }
    s.playing.apply();
}

unsafe extern "system" fn volume_count(this: Object, out: *mut u32) -> i32 {
    if out.is_null() {
        return E_POINTER;
    }
    unsafe {
        with(this, VOLUME_AT, |s| {
            put(out, s.format.channels);
            S_OK
        })
    }
}

unsafe extern "system" fn volume_set(this: Object, index: u32, to: f32) -> i32 {
    unsafe {
        with(this, VOLUME_AT, |s| {
            if index >= s.format.channels || !in_range(to) {
                return E_INVALIDARG;
            }
            s.volumes[index as usize] = to;
            set_volumes(s);
            S_OK
        })
    }
}

unsafe extern "system" fn volume_get(this: Object, index: u32, out: *mut f32) -> i32 {
    if out.is_null() {
        return E_POINTER;
    }
    unsafe {
        with(this, VOLUME_AT, |s| match s.volumes.get(index as usize) {
            Some(v) => {
                put(out, *v);
                S_OK
            }
            None => E_INVALIDARG,
        })
    }
}

unsafe extern "system" fn volume_set_all(this: Object, count: u32, to: *const f32) -> i32 {
    if to.is_null() {
        return E_POINTER;
    }
    unsafe {
        with(this, VOLUME_AT, |s| {
            if count != s.format.channels {
                return E_INVALIDARG;
            }
            let new: Vec<f32> = (0..count as usize).map(|i| to.add(i).read_unaligned()).collect();
            if !new.iter().all(|v| in_range(*v)) {
                return E_INVALIDARG;
            }
            s.volumes = new;
            set_volumes(s);
            S_OK
        })
    }
}

unsafe extern "system" fn volume_get_all(this: Object, count: u32, out: *mut f32) -> i32 {
    if out.is_null() {
        return E_POINTER;
    }
    unsafe {
        with(this, VOLUME_AT, |s| {
            if count != s.format.channels {
                return E_INVALIDARG;
            }
            for (i, v) in s.volumes.iter().enumerate() {
                put(out.add(i), *v);
            }
            S_OK
        })
    }
}
