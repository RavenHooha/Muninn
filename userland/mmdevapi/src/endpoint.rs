//! The device's own volume, which is everybody's: `IAudioEndpointVolume`.
//!
//! The kernel's mixer has it and puts it on the sum of everything
//! (`sound::set_endpoint`). It keeps the level a program gave as it was
//! given and the gain that comes to, since only this side can work one out
//! from the other.

use alloc::vec::Vec;
use core::sync::atomic::{AtomicU32, Ordering::*};

use crate::com::{self, E_INVALIDARG, E_POINTER, Guid, IID_IUNKNOWN, S_FALSE, S_OK, guid};
use crate::errors::*;
use crate::math;
use crate::object::{self, Head, Lock, NOTHING, Object, answer, context, give, put};
use crate::session::{self, in_range};
use crate::{sound, told};

const IID_VOLUME: Guid = guid(0x5CDF_2C82, 0x841E, 0x4546, [0x97, 0x22, 0x0C, 0xF7, 0x40, 0x78, 0x22, 0x9A]);
const IID_VOLUME_EX: Guid = guid(0x66E1_1784, 0xF695, 0x4F28, [0xA5, 0x05, 0xA7, 0x08, 0x00, 0x81, 0xA7, 0x8F]);

/// Decibels: all the way down, all the way up, and the least there is
/// between two.
const LOWEST: f32 = -96.0;
const HIGHEST: f32 = 0.0;
const FINEST: f32 = 0.125;
/// What a press on a volume key moves it by is one of fifty.
const STEPS: u32 = 51;

/// The curve from the slider to what is heard: gain = level^1.75, which has
/// half way at -10.5 dB, where Windows has it too to within a fraction.
const CURVE: f64 = 1.75;

fn gain(level: f32) -> u32 {
    (math::power(level as f64, CURVE) * 65536.0 + 0.5) as u32
}

fn decibels(level: f32) -> f32 {
    if level <= 0.0 { LOWEST } else { ((20.0 * CURVE * math::log10(level as f64)) as f32).max(LOWEST) }
}

fn level(decibels: f32) -> f32 {
    if decibels <= LOWEST { 0.0 } else { math::power(10.0, decibels as f64 / (20.0 * CURVE)) as f32 }
}

#[repr(C)]
struct Volume {
    head: Head,
}

#[repr(C)]
struct VolumeTable {
    query: unsafe extern "system" fn(Object, *const Guid, *mut Object) -> i32,
    add_ref: unsafe extern "system" fn(Object) -> u32,
    release: unsafe extern "system" fn(Object) -> u32,
    tell: unsafe extern "system" fn(Object, Object) -> i32,
    stop_telling: unsafe extern "system" fn(Object, Object) -> i32,
    channels: unsafe extern "system" fn(Object, *mut u32) -> i32,
    set: unsafe extern "system" fn(Object, f32, *const Guid) -> i32,
    set_scalar: unsafe extern "system" fn(Object, f32, *const Guid) -> i32,
    get: unsafe extern "system" fn(Object, *mut f32) -> i32,
    get_scalar: unsafe extern "system" fn(Object, *mut f32) -> i32,
    set_channel: unsafe extern "system" fn(Object, u32, f32, *const Guid) -> i32,
    set_channel_scalar: unsafe extern "system" fn(Object, u32, f32, *const Guid) -> i32,
    get_channel: unsafe extern "system" fn(Object, u32, *mut f32) -> i32,
    get_channel_scalar: unsafe extern "system" fn(Object, u32, *mut f32) -> i32,
    mute: unsafe extern "system" fn(Object, i32, *const Guid) -> i32,
    muted: unsafe extern "system" fn(Object, *mut i32) -> i32,
    step: unsafe extern "system" fn(Object, *mut u32, *mut u32) -> i32,
    up: unsafe extern "system" fn(Object, *const Guid) -> i32,
    down: unsafe extern "system" fn(Object, *const Guid) -> i32,
    hardware: unsafe extern "system" fn(Object, *mut u32) -> i32,
    range: unsafe extern "system" fn(Object, *mut f32, *mut f32, *mut f32) -> i32,
    channel_range: unsafe extern "system" fn(Object, u32, *mut f32, *mut f32, *mut f32) -> i32,
}

static VOLUME_TABLE: VolumeTable = VolumeTable {
    query: volume_query,
    add_ref: object::add_ref,
    release: object::release::<Volume>,
    tell: volume_tell,
    stop_telling: volume_stop_telling,
    channels: volume_channels,
    set: volume_set,
    set_scalar: volume_set_scalar,
    get: volume_get,
    get_scalar: volume_get_scalar,
    set_channel: volume_set_channel,
    set_channel_scalar: volume_set_channel_scalar,
    get_channel: volume_get_channel,
    get_channel_scalar: volume_get_channel_scalar,
    mute: volume_mute,
    muted: volume_muted,
    step: volume_step,
    up: volume_up,
    down: volume_down,
    hardware: volume_hardware,
    range: volume_range,
    channel_range: volume_channel_range,
};

pub fn new(iid: &Guid) -> Option<Object> {
    match *iid {
        IID_VOLUME | IID_VOLUME_EX => Some(give(Volume { head: Head::new(&VOLUME_TABLE) })),
        session::IID_METER => Some(session::new_meter()),
        _ => None,
    }
}

// ---- who wants to know -----------------------------------------------------

/// `IAudioEndpointVolumeCallback`s, held.
static TOLD: Lock<Vec<usize>> = Lock::new(Vec::new());
/// Which change they were last told of.
static SEEN: AtomicU32 = AtomicU32::new(0);

/// AUDIO_VOLUME_NOTIFICATION_DATA for two channels.
#[repr(C)]
struct Notice {
    by: Guid,
    muted: i32,
    master: f32,
    channels: u32,
    volumes: [f32; 2],
}

fn notify(by: Guid) {
    type Notified = unsafe extern "system" fn(Object, *const Notice) -> i32;
    let (left, changes, muted) = sound::endpoint(0);
    let (right, _, _) = sound::endpoint(1);
    SEEN.store(changes, Release);
    let notice = Notice { by, muted: muted as i32, master: left.max(right), channels: 2, volumes: [left, right] };
    let who = TOLD.with(|t| {
        for w in t.iter() {
            unsafe { com::add_ref(*w as Object) };
        }
        t.clone()
    });
    for w in who {
        unsafe {
            let call = core::mem::transmute::<*const core::ffi::c_void, Notified>(com::slot(w as Object, 3));
            call(w as Object, &notice);
            com::release(w as Object);
        }
    }
}

/// Whether another program has changed it since; for the thread in
/// `told.rs`, a few times a second while somebody wants to know.
pub fn look() {
    if sound::endpoint(0).1 != SEEN.load(Acquire) {
        notify(NOTHING);
    }
}

fn changed(by: *const Guid) {
    let by = unsafe { context(by) };
    if !TOLD.with(|t| t.is_empty()) {
        told::later(move || notify(by));
    }
}

// ---- the calls ---------------------------------------------------------------

unsafe extern "system" fn volume_query(this: Object, iid: *const Guid, out: *mut Object) -> i32 {
    unsafe { answer(this, iid, out, &[IID_IUNKNOWN, IID_VOLUME, IID_VOLUME_EX]) }
}

unsafe extern "system" fn volume_tell(_this: Object, whom: Object) -> i32 {
    if whom.is_null() {
        return E_INVALIDARG;
    }
    unsafe { com::add_ref(whom) };
    let first = TOLD.with(|t| {
        t.push(whom as usize);
        t.len() == 1
    });
    if first {
        SEEN.store(sound::endpoint(0).1, Release);
        told::watch_volume(true);
    }
    S_OK
}

unsafe extern "system" fn volume_stop_telling(_this: Object, whom: Object) -> i32 {
    if whom.is_null() {
        return E_INVALIDARG;
    }
    let (found, left) = TOLD.with(|t| {
        let found = t.iter().position(|w| *w == whom as usize).map(|i| t.swap_remove(i));
        (found.is_some(), t.len())
    });
    if !found {
        return E_NOTFOUND;
    }
    if left == 0 {
        told::watch_volume(false);
    }
    unsafe { com::release(whom) };
    S_OK
}

unsafe extern "system" fn volume_channels(_this: Object, out: *mut u32) -> i32 {
    if out.is_null() {
        return E_POINTER;
    }
    unsafe { put(out, 2) };
    S_OK
}

fn master() -> f32 {
    sound::endpoint(0).0.max(sound::endpoint(1).0)
}

/// Both channels, their balance kept.
fn set_master(to: f32, by: *const Guid) {
    let was = [sound::endpoint(0).0, sound::endpoint(1).0];
    let most = was[0].max(was[1]);
    for (c, w) in was.iter().enumerate() {
        let level = if most > 0.0 { (to * w / most).min(1.0) } else { to };
        sound::set_endpoint(c as u32, level, gain(level));
    }
    changed(by);
}

unsafe extern "system" fn volume_set_scalar(_this: Object, to: f32, by: *const Guid) -> i32 {
    if !in_range(to) {
        return E_INVALIDARG;
    }
    set_master(to, by);
    S_OK
}

unsafe extern "system" fn volume_set(_this: Object, to: f32, by: *const Guid) -> i32 {
    if !(LOWEST..=HIGHEST).contains(&to) {
        return E_INVALIDARG;
    }
    set_master(level(to), by);
    S_OK
}

unsafe extern "system" fn volume_get(_this: Object, out: *mut f32) -> i32 {
    if out.is_null() {
        return E_POINTER;
    }
    unsafe { put(out, decibels(master())) };
    S_OK
}

unsafe extern "system" fn volume_get_scalar(_this: Object, out: *mut f32) -> i32 {
    if out.is_null() {
        return E_POINTER;
    }
    unsafe { put(out, master()) };
    S_OK
}

unsafe extern "system" fn volume_set_channel_scalar(_this: Object, channel: u32, to: f32, by: *const Guid) -> i32 {
    if channel > 1 || !in_range(to) {
        return E_INVALIDARG;
    }
    sound::set_endpoint(channel, to, gain(to));
    changed(by);
    S_OK
}

unsafe extern "system" fn volume_set_channel(this: Object, channel: u32, to: f32, by: *const Guid) -> i32 {
    if !(LOWEST..=HIGHEST).contains(&to) {
        return E_INVALIDARG;
    }
    unsafe { volume_set_channel_scalar(this, channel, level(to), by) }
}

unsafe extern "system" fn volume_get_channel(_this: Object, channel: u32, out: *mut f32) -> i32 {
    if out.is_null() {
        return E_POINTER;
    }
    if channel > 1 {
        return E_INVALIDARG;
    }
    unsafe { put(out, decibels(sound::endpoint(channel).0)) };
    S_OK
}

unsafe extern "system" fn volume_get_channel_scalar(_this: Object, channel: u32, out: *mut f32) -> i32 {
    if out.is_null() {
        return E_POINTER;
    }
    if channel > 1 {
        return E_INVALIDARG;
    }
    unsafe { put(out, sound::endpoint(channel).0) };
    S_OK
}

/// S_FALSE when it was so already.
unsafe extern "system" fn volume_mute(_this: Object, on: i32, by: *const Guid) -> i32 {
    if sound::endpoint(0).2 == (on != 0) {
        return S_FALSE;
    }
    sound::mute_endpoint(on != 0);
    changed(by);
    S_OK
}

unsafe extern "system" fn volume_muted(_this: Object, out: *mut i32) -> i32 {
    if out.is_null() {
        return E_POINTER;
    }
    unsafe { put(out, sound::endpoint(0).2 as i32) };
    S_OK
}

fn step() -> u32 {
    (master() * (STEPS - 1) as f32 + 0.5) as u32
}

unsafe extern "system" fn volume_step(_this: Object, at: *mut u32, of: *mut u32) -> i32 {
    if at.is_null() || of.is_null() {
        return E_POINTER;
    }
    unsafe {
        put(at, step());
        put(of, STEPS);
    }
    S_OK
}

unsafe extern "system" fn volume_up(_this: Object, by: *const Guid) -> i32 {
    set_master((step() + 1).min(STEPS - 1) as f32 / (STEPS - 1) as f32, by);
    S_OK
}

unsafe extern "system" fn volume_down(_this: Object, by: *const Guid) -> i32 {
    set_master(step().saturating_sub(1) as f32 / (STEPS - 1) as f32, by);
    S_OK
}

/// The mixer does it, not the chip.
unsafe extern "system" fn volume_hardware(_this: Object, out: *mut u32) -> i32 {
    if out.is_null() {
        return E_POINTER;
    }
    unsafe { put(out, 0) };
    S_OK
}

unsafe extern "system" fn volume_range(_this: Object, low: *mut f32, high: *mut f32, finest: *mut f32) -> i32 {
    if low.is_null() || high.is_null() || finest.is_null() {
        return E_POINTER;
    }
    unsafe {
        put(low, LOWEST);
        put(high, HIGHEST);
        put(finest, FINEST);
    }
    S_OK
}

unsafe extern "system" fn volume_channel_range(
    this: Object, channel: u32, low: *mut f32, high: *mut f32, finest: *mut f32,
) -> i32 {
    if channel > 1 {
        return E_INVALIDARG;
    }
    unsafe { volume_range(this, low, high, finest) }
}
