//! Sessions: the streams of a program that go together, with a volume, a
//! name, and somebody who wants to know what happens to them.
//!
//! On Windows the volume mixer shows one line for each. Here nothing shows
//! them yet, so a session is the program's own affair - what it sets, it
//! reads back, hears and is told - and the list of sessions has this
//! program's in it and no other's.

use alloc::boxed::Box;
use alloc::vec::Vec;
use core::ffi::c_void;
use core::mem::offset_of;

use crate::client::Playing;
use crate::com::{self, E_INVALIDARG, E_POINTER, Guid, IID_IUNKNOWN, S_FALSE, S_OK, guid};
use crate::errors::*;
use crate::object::{
    self, Head, Lock, Object, Whole, answer, context, give, guid_text, part, put, read_wide, task_string, whole, wide,
};
use crate::{device, sound, told};

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn GetCurrentProcessId() -> u32;
    fn GetModuleFileNameW(module: *mut c_void, out: *mut u16, size: u32) -> u32;
}

pub const IID_CONTROL: Guid = guid(0xF4B1_A599, 0x7266, 0x4319, [0xA8, 0xCA, 0xE7, 0x0A, 0xCB, 0x11, 0xE8, 0xCD]);
const IID_CONTROL2: Guid = guid(0xBFB7_FF88, 0x7239, 0x4FC9, [0x8F, 0xA2, 0x07, 0xC9, 0x50, 0xBE, 0x9C, 0x6D]);
pub const IID_SIMPLE: Guid = guid(0x87CE_5498, 0x68D6, 0x44E5, [0x92, 0x15, 0x6D, 0xA4, 0x7E, 0xF8, 0x83, 0xD8]);
pub const IID_CHANNELS: Guid = guid(0x1C15_8861, 0xB533, 0x4B30, [0xB1, 0xCF, 0xE8, 0x53, 0xE5, 0x1C, 0x59, 0xB8]);
pub const IID_METER: Guid = guid(0xC022_16F6, 0x8C67, 0x4B5B, [0x9D, 0x00, 0xD0, 0x08, 0xE7, 0x3E, 0x00, 0x64]);
const IID_MANAGER: Guid = guid(0xBFA9_71F1, 0x4D5E, 0x40BB, [0x93, 0x5E, 0x96, 0x70, 0x39, 0xBF, 0xBE, 0xE4]);
const IID_MANAGER2: Guid = guid(0x77AA_99A0, 0x1BD6, 0x484F, [0x8B, 0xC7, 0x2C, 0x65, 0x4C, 0x9A, 0x9B, 0x6F]);
const IID_LIST: Guid = guid(0xE2F5_BB11, 0x0570, 0x40CA, [0xAC, 0xDD, 0x3A, 0xA0, 0x12, 0x77, 0xDE, 0xE8]);

/// AudioSessionState.
const INACTIVE: u32 = 0;
const ACTIVE: u32 = 1;

/// One of them, which stays for as long as the program does.
pub struct Session {
    id: Guid,
    inside: Lock<Inside>,
}

struct Inside {
    volume: f32,
    muted: bool,
    channels: [f32; 2],
    name: Vec<u16>,
    icon: Vec<u16>,
    grouping: Guid,
    /// `IAudioSessionEvents` of whoever wants to know, held.
    events: Vec<usize>,
    /// Its streams.
    streams: Vec<*const Playing>,
    running: u32,
}

static SESSIONS: Lock<Vec<&'static Session>> = Lock::new(Vec::new());
/// `IAudioSessionNotification`s, held.
static NEW_ONES: Lock<Vec<usize>> = Lock::new(Vec::new());

/// The session of a GUID, made if there is none; no GUID is the program's
/// ordinary one.
pub fn find(id: Guid) -> &'static Session {
    let (session, new) = SESSIONS.with(|all| {
        if let Some(s) = all.iter().find(|s| s.id == id) {
            return (*s, false);
        }
        // Not nothing: a program may tell by it which sessions go
        // together, and one of its own goes with no other's.
        let grouping = guid(sound::now() as u32, 0x4D75, 0x4E6E, [0x80, 0, 0, 0, 0, 0, 0, all.len() as u8]);
        let s: &'static Session = Box::leak(Box::new(Session {
            id,
            inside: Lock::new(Inside {
                volume: 1.0, muted: false, channels: [1.0; 2], name: Vec::new(), icon: Vec::new(), grouping,
                events: Vec::new(), streams: Vec::new(), running: 0,
            }),
        }));
        all.push(s);
        (s, true)
    });
    if new {
        let who = held(&NEW_ONES.with(|n| n.clone()));
        if !who.is_empty() {
            told::later(move || {
                type Created = unsafe extern "system" fn(Object, Object) -> i32;
                each(who, |w| unsafe {
                    let control = new_control(session);
                    core::mem::transmute::<*const c_void, Created>(com::slot(w, 3))(w, control);
                    com::release(control);
                });
            });
        }
    }
    session
}

/// The same objects, each held once more.
fn held(objects: &[usize]) -> Vec<usize> {
    for o in objects {
        unsafe { com::add_ref(*o as Object) };
    }
    objects.to_vec()
}

/// Calls `f` for each and lets go of it.
fn each(objects: Vec<usize>, f: impl Fn(Object)) {
    for o in objects {
        f(o as Object);
        unsafe { com::release(o as Object) };
    }
}

impl Session {
    pub fn attach(&self, stream: *const Playing) {
        self.inside.with(|s| {
            s.streams.push(stream);
            s.apply();
        });
    }

    /// After this nothing here looks at the stream.
    pub fn detach(&self, stream: *const Playing) {
        self.inside.with(|s| s.streams.retain(|p| *p != stream));
    }

    /// One of its streams was started or stopped.
    pub fn runs(&'static self, one_more: bool) {
        let changed = self.inside.with(|s| {
            let was = s.running > 0;
            s.running = if one_more { s.running + 1 } else { s.running.saturating_sub(1) };
            (was != (s.running > 0)).then_some(if s.running > 0 { ACTIVE } else { INACTIVE })
        });
        if let Some(state) = changed {
            type Changed = unsafe extern "system" fn(Object, u32) -> i32;
            self.tell(move |w| unsafe {
                core::mem::transmute::<*const c_void, Changed>(com::slot(w, 8))(w, state);
            });
        }
    }

    /// Calls each of those who want to know, from the other thread.
    fn tell(&self, f: impl Fn(Object) + 'static) {
        let who = held(&self.inside.with(|s| s.events.clone()));
        if !who.is_empty() {
            told::later(move || each(who, f));
        }
    }

    fn peaks(&self) -> [f32; 2] {
        self.inside.with(|s| {
            let mut most = [0.0f32; 2];
            for p in &s.streams {
                let now = unsafe { (**p).peak() };
                most = [most[0].max(now[0]), most[1].max(now[1])];
            }
            most
        })
    }
}

impl Inside {
    /// Works out again how loud its streams are.
    fn apply(&self) {
        let by = if self.muted { [0.0; 2] } else { self.channels.map(|c| c * self.volume) };
        for p in &self.streams {
            unsafe { (**p).gain(by) };
        }
    }
}

// ---- IAudioSessionControl2 and what else a session answers to ------------

/// `IAudioSessionControl2`, and three more interfaces behind it.
#[repr(C)]
struct Control {
    head: Head,
    simple: &'static SimpleTable,
    channels: &'static ChannelsTable,
    meter: &'static MeterTable,
    session: &'static Session,
}

const SIMPLE_AT: usize = offset_of!(Control, simple);
const CHANNELS_AT: usize = offset_of!(Control, channels);
const METER_AT: usize = offset_of!(Control, meter);

fn new_control(session: &'static Session) -> Object {
    give(Control { head: Head::new(&CONTROL_TABLE), simple: &SIMPLE_TABLE, channels: &CHANNELS_TABLE, meter: &METER_TABLE, session })
}

/// A new object for a session, by the interface that is wanted.
pub unsafe fn service(session: &'static Session, iid: *const Guid, out: *mut Object) -> i32 {
    unsafe {
        let control = new_control(session);
        let r = Control::query(control, iid, out);
        com::release(control);
        r
    }
}

impl Whole for Control {
    unsafe extern "system" fn query(this: Object, iid: *const Guid, out: *mut Object) -> i32 {
        if iid.is_null() || out.is_null() {
            return E_POINTER;
        }
        unsafe {
            match iid.read_unaligned() {
                IID_SIMPLE => part(this, SIMPLE_AT, out),
                IID_CHANNELS => part(this, CHANNELS_AT, out),
                IID_METER => part(this, METER_AT, out),
                _ => answer(this, iid, out, &[IID_IUNKNOWN, IID_CONTROL, IID_CONTROL2]),
            }
        }
    }
}

unsafe fn session_of(this: Object, at: usize) -> &'static Session {
    unsafe { (*(whole(this, at) as *const Control)).session }
}

#[repr(C)]
struct ControlTable {
    query: unsafe extern "system" fn(Object, *const Guid, *mut Object) -> i32,
    add_ref: unsafe extern "system" fn(Object) -> u32,
    release: unsafe extern "system" fn(Object) -> u32,
    state: unsafe extern "system" fn(Object, *mut u32) -> i32,
    name: unsafe extern "system" fn(Object, *mut *mut u16) -> i32,
    set_name: unsafe extern "system" fn(Object, *const u16, *const Guid) -> i32,
    icon: unsafe extern "system" fn(Object, *mut *mut u16) -> i32,
    set_icon: unsafe extern "system" fn(Object, *const u16, *const Guid) -> i32,
    grouping: unsafe extern "system" fn(Object, *mut Guid) -> i32,
    set_grouping: unsafe extern "system" fn(Object, *const Guid, *const Guid) -> i32,
    tell: unsafe extern "system" fn(Object, Object) -> i32,
    stop_telling: unsafe extern "system" fn(Object, Object) -> i32,
    identifier: unsafe extern "system" fn(Object, *mut *mut u16) -> i32,
    instance: unsafe extern "system" fn(Object, *mut *mut u16) -> i32,
    process: unsafe extern "system" fn(Object, *mut u32) -> i32,
    is_system: unsafe extern "system" fn(Object) -> i32,
    ducking: unsafe extern "system" fn(Object, i32) -> i32,
}

static CONTROL_TABLE: ControlTable = ControlTable {
    query: Control::query,
    add_ref: object::add_ref,
    release: object::release::<Control>,
    state: control_state,
    name: control_name,
    set_name: control_set_name,
    icon: control_icon,
    set_icon: control_set_icon,
    grouping: control_grouping,
    set_grouping: control_set_grouping,
    tell: control_tell,
    stop_telling: control_stop_telling,
    identifier: control_identifier,
    instance: control_instance,
    process: control_process,
    is_system: control_is_system,
    ducking: control_ducking,
};

unsafe extern "system" fn control_state(this: Object, out: *mut u32) -> i32 {
    if out.is_null() {
        return E_NULL_REF;
    }
    unsafe {
        let running = session_of(this, 0).inside.with(|s| s.running > 0);
        put(out, if running { ACTIVE } else { INACTIVE });
    }
    S_OK
}

unsafe extern "system" fn control_name(this: Object, out: *mut *mut u16) -> i32 {
    if out.is_null() {
        return E_NULL_REF;
    }
    unsafe { put(out, session_of(this, 0).inside.with(|s| task_string(&s.name))) };
    S_OK
}

unsafe extern "system" fn control_icon(this: Object, out: *mut *mut u16) -> i32 {
    if out.is_null() {
        return E_NULL_REF;
    }
    unsafe { put(out, session_of(this, 0).inside.with(|s| task_string(&s.icon))) };
    S_OK
}

/// OnDisplayNameChanged and OnIconPathChanged are the same but for where
/// they are.
unsafe fn set_text(this: Object, text: *const u16, by: *const Guid, which: usize) -> i32 {
    type Changed = unsafe extern "system" fn(Object, *const u16, *const Guid) -> i32;
    if text.is_null() {
        return E_NULL_REF;
    }
    unsafe {
        let (session, by) = (session_of(this, 0), context(by));
        let mut text = read_wide(text);
        session.inside.with(|s| if which == 3 { s.name = text.clone() } else { s.icon = text.clone() });
        text.push(0);
        session.tell(move |w| {
            core::mem::transmute::<*const c_void, Changed>(com::slot(w, which))(w, text.as_ptr(), &by);
        });
    }
    S_OK
}

unsafe extern "system" fn control_set_name(this: Object, name: *const u16, by: *const Guid) -> i32 {
    unsafe { set_text(this, name, by, 3) }
}

unsafe extern "system" fn control_set_icon(this: Object, icon: *const u16, by: *const Guid) -> i32 {
    unsafe { set_text(this, icon, by, 4) }
}

unsafe extern "system" fn control_grouping(this: Object, out: *mut Guid) -> i32 {
    if out.is_null() {
        return E_NULL_REF;
    }
    unsafe { put(out, session_of(this, 0).inside.with(|s| s.grouping)) };
    S_OK
}

unsafe extern "system" fn control_set_grouping(this: Object, to: *const Guid, by: *const Guid) -> i32 {
    type Changed = unsafe extern "system" fn(Object, *const Guid, *const Guid) -> i32;
    if to.is_null() {
        return E_NULL_REF;
    }
    unsafe {
        let (session, to, by) = (session_of(this, 0), to.read_unaligned(), context(by));
        session.inside.with(|s| s.grouping = to);
        session.tell(move |w| {
            core::mem::transmute::<*const c_void, Changed>(com::slot(w, 7))(w, &to, &by);
        });
    }
    S_OK
}

unsafe extern "system" fn control_tell(this: Object, whom: Object) -> i32 {
    if whom.is_null() {
        return E_POINTER;
    }
    unsafe {
        com::add_ref(whom);
        session_of(this, 0).inside.with(|s| s.events.push(whom as usize));
    }
    S_OK
}

unsafe extern "system" fn control_stop_telling(this: Object, whom: Object) -> i32 {
    if whom.is_null() {
        return E_POINTER;
    }
    unsafe {
        let found = session_of(this, 0).inside.with(|s| {
            s.events.iter().position(|w| *w == whom as usize).map(|i| s.events.swap_remove(i))
        });
        if found.is_none() {
            return E_NOTFOUND;
        }
        com::release(whom);
    }
    S_OK
}

/// `<device>|<program>%b<session>`: the same each time the program runs.
fn identifier(session: &Session) -> Vec<u16> {
    let mut path = [0u16; 512];
    let n = unsafe { GetModuleFileNameW(core::ptr::null_mut(), path.as_mut_ptr(), path.len() as u32) } as usize;
    let mut out = sound::about().map_or(Vec::new(), |a| device::endpoint_id(&a));
    out.push(b'|' as u16);
    out.extend_from_slice(&path[..n.min(path.len())]);
    out.extend(wide("%b"));
    out.extend(guid_text(&session.id));
    out
}

unsafe extern "system" fn control_identifier(this: Object, out: *mut *mut u16) -> i32 {
    if out.is_null() {
        return E_POINTER;
    }
    unsafe { put(out, task_string(&identifier(session_of(this, 0)))) };
    S_OK
}

unsafe extern "system" fn control_instance(this: Object, out: *mut *mut u16) -> i32 {
    if out.is_null() {
        return E_POINTER;
    }
    unsafe {
        let mut text = identifier(session_of(this, 0));
        text.extend(wide("|1%b"));
        text.extend(wide(&alloc::format!("{}", GetCurrentProcessId())));
        put(out, task_string(&text));
    }
    S_OK
}

unsafe extern "system" fn control_process(_this: Object, out: *mut u32) -> i32 {
    if out.is_null() {
        return E_POINTER;
    }
    unsafe { put(out, GetCurrentProcessId()) };
    S_OK
}

unsafe extern "system" fn control_is_system(_this: Object) -> i32 {
    S_FALSE
}

/// Whether this one minds being turned down while somebody is on the
/// telephone. Nothing here turns anybody down.
unsafe extern "system" fn control_ducking(_this: Object, _out: i32) -> i32 {
    S_OK
}

// ---- ISimpleAudioVolume ----------------------------------------------------

#[repr(C)]
struct SimpleTable {
    query: unsafe extern "system" fn(Object, *const Guid, *mut Object) -> i32,
    add_ref: unsafe extern "system" fn(Object) -> u32,
    release: unsafe extern "system" fn(Object) -> u32,
    set: unsafe extern "system" fn(Object, f32, *const Guid) -> i32,
    get: unsafe extern "system" fn(Object, *mut f32) -> i32,
    mute: unsafe extern "system" fn(Object, i32, *const Guid) -> i32,
    muted: unsafe extern "system" fn(Object, *mut i32) -> i32,
}

static SIMPLE_TABLE: SimpleTable = SimpleTable {
    query: object::part_query::<Control, SIMPLE_AT>,
    add_ref: object::part_add_ref::<SIMPLE_AT>,
    release: object::part_release::<Control, SIMPLE_AT>,
    set: simple_set,
    get: simple_get,
    mute: simple_mute,
    muted: simple_muted,
};

/// Whether a volume is one: what is not a number is not.
pub fn in_range(v: f32) -> bool {
    (0.0..=1.0).contains(&v)
}

fn tell_volume(session: &'static Session, by: Guid) {
    type Changed = unsafe extern "system" fn(Object, f32, i32, *const Guid) -> i32;
    let (volume, muted) = session.inside.with(|s| {
        s.apply();
        (s.volume, s.muted)
    });
    session.tell(move |w| unsafe {
        core::mem::transmute::<*const c_void, Changed>(com::slot(w, 5))(w, volume, muted as i32, &by);
    });
}

unsafe extern "system" fn simple_set(this: Object, to: f32, by: *const Guid) -> i32 {
    if !in_range(to) {
        return E_INVALIDARG;
    }
    unsafe {
        let session = session_of(this, SIMPLE_AT);
        session.inside.with(|s| s.volume = to);
        tell_volume(session, context(by));
    }
    S_OK
}

unsafe extern "system" fn simple_get(this: Object, out: *mut f32) -> i32 {
    if out.is_null() {
        return E_NULL_REF;
    }
    unsafe { put(out, session_of(this, SIMPLE_AT).inside.with(|s| s.volume)) };
    S_OK
}

unsafe extern "system" fn simple_mute(this: Object, on: i32, by: *const Guid) -> i32 {
    unsafe {
        let session = session_of(this, SIMPLE_AT);
        session.inside.with(|s| s.muted = on != 0);
        tell_volume(session, context(by));
    }
    S_OK
}

unsafe extern "system" fn simple_muted(this: Object, out: *mut i32) -> i32 {
    if out.is_null() {
        return E_NULL_REF;
    }
    unsafe { put(out, session_of(this, SIMPLE_AT).inside.with(|s| s.muted) as i32) };
    S_OK
}

// ---- IChannelAudioVolume ----------------------------------------------------

#[repr(C)]
struct ChannelsTable {
    query: unsafe extern "system" fn(Object, *const Guid, *mut Object) -> i32,
    add_ref: unsafe extern "system" fn(Object) -> u32,
    release: unsafe extern "system" fn(Object) -> u32,
    count: unsafe extern "system" fn(Object, *mut u32) -> i32,
    set: unsafe extern "system" fn(Object, u32, f32, *const Guid) -> i32,
    get: unsafe extern "system" fn(Object, u32, *mut f32) -> i32,
    set_all: unsafe extern "system" fn(Object, u32, *const f32, *const Guid) -> i32,
    get_all: unsafe extern "system" fn(Object, u32, *mut f32) -> i32,
}

static CHANNELS_TABLE: ChannelsTable = ChannelsTable {
    query: object::part_query::<Control, CHANNELS_AT>,
    add_ref: object::part_add_ref::<CHANNELS_AT>,
    release: object::part_release::<Control, CHANNELS_AT>,
    count: channels_count,
    set: channels_set,
    get: channels_get,
    set_all: channels_set_all,
    get_all: channels_get_all,
};

unsafe extern "system" fn channels_count(_this: Object, out: *mut u32) -> i32 {
    if out.is_null() {
        return E_NULL_REF;
    }
    unsafe { put(out, 2) };
    S_OK
}

/// `which` is the channel that changed, or all of them for (DWORD)-1.
unsafe fn change_channels(this: Object, to: impl FnOnce(&mut [f32; 2]), which: u32, by: *const Guid) -> i32 {
    type Changed = unsafe extern "system" fn(Object, u32, *const f32, u32, *const Guid) -> i32;
    unsafe {
        let (session, by) = (session_of(this, CHANNELS_AT), context(by));
        let now = session.inside.with(|s| {
            to(&mut s.channels);
            s.apply();
            s.channels
        });
        session.tell(move |w| {
            core::mem::transmute::<*const c_void, Changed>(com::slot(w, 6))(w, 2, now.as_ptr(), which, &by);
        });
    }
    S_OK
}

unsafe extern "system" fn channels_set(this: Object, index: u32, to: f32, by: *const Guid) -> i32 {
    if index > 1 || !in_range(to) {
        return E_INVALIDARG;
    }
    unsafe { change_channels(this, |c| c[index as usize] = to, index, by) }
}

unsafe extern "system" fn channels_get(this: Object, index: u32, out: *mut f32) -> i32 {
    if out.is_null() {
        return E_NULL_REF;
    }
    if index > 1 {
        return E_INVALIDARG;
    }
    unsafe { put(out, session_of(this, CHANNELS_AT).inside.with(|s| s.channels[index as usize])) };
    S_OK
}

unsafe extern "system" fn channels_set_all(this: Object, count: u32, to: *const f32, by: *const Guid) -> i32 {
    if to.is_null() {
        return E_NULL_REF;
    }
    if count != 2 {
        return E_INVALIDARG;
    }
    unsafe {
        let new = [to.read_unaligned(), to.add(1).read_unaligned()];
        if !new.iter().all(|v| in_range(*v)) {
            return E_INVALIDARG;
        }
        change_channels(this, |c| *c = new, u32::MAX, by)
    }
}

unsafe extern "system" fn channels_get_all(this: Object, count: u32, out: *mut f32) -> i32 {
    if out.is_null() {
        return E_NULL_REF;
    }
    if count != 2 {
        return E_INVALIDARG;
    }
    unsafe { put(out as *mut [f32; 2], session_of(this, CHANNELS_AT).inside.with(|s| s.channels)) };
    S_OK
}

// ---- IAudioMeterInformation, of a session or of the endpoint ---------------

#[repr(C)]
pub struct MeterTable {
    query: unsafe extern "system" fn(Object, *const Guid, *mut Object) -> i32,
    add_ref: unsafe extern "system" fn(Object) -> u32,
    release: unsafe extern "system" fn(Object) -> u32,
    peak: unsafe extern "system" fn(Object, *mut f32) -> i32,
    count: unsafe extern "system" fn(Object, *mut u32) -> i32,
    peaks: unsafe extern "system" fn(Object, u32, *mut f32) -> i32,
    hardware: unsafe extern "system" fn(Object, *mut u32) -> i32,
}

static METER_TABLE: MeterTable = MeterTable {
    query: object::part_query::<Control, METER_AT>,
    add_ref: object::part_add_ref::<METER_AT>,
    release: object::part_release::<Control, METER_AT>,
    peak: session_peak,
    count: meter_count,
    peaks: session_peaks,
    hardware: meter_hardware,
};

#[repr(C)]
struct Meter {
    head: Head,
}

static END_METER_TABLE: MeterTable = MeterTable {
    query: end_meter_query,
    add_ref: object::add_ref,
    release: object::release::<Meter>,
    peak: end_peak,
    count: meter_count,
    peaks: end_peaks,
    hardware: meter_hardware,
};

pub fn new_meter() -> Object {
    give(Meter { head: Head::new(&END_METER_TABLE) })
}

unsafe extern "system" fn end_meter_query(this: Object, iid: *const Guid, out: *mut Object) -> i32 {
    unsafe { answer(this, iid, out, &[IID_IUNKNOWN, IID_METER]) }
}

unsafe fn give_peak(p: [f32; 2], out: *mut f32) -> i32 {
    if out.is_null() {
        return E_POINTER;
    }
    unsafe { put(out, p[0].max(p[1]).min(1.0)) };
    S_OK
}

unsafe fn give_peaks(p: [f32; 2], count: u32, out: *mut f32) -> i32 {
    if out.is_null() {
        return E_POINTER;
    }
    if count != 2 {
        return E_INVALIDARG;
    }
    unsafe { put(out as *mut [f32; 2], p.map(|v| v.min(1.0))) };
    S_OK
}

unsafe extern "system" fn session_peak(this: Object, out: *mut f32) -> i32 {
    unsafe { give_peak(session_of(this, METER_AT).peaks(), out) }
}

unsafe extern "system" fn session_peaks(this: Object, count: u32, out: *mut f32) -> i32 {
    unsafe { give_peaks(session_of(this, METER_AT).peaks(), count, out) }
}

unsafe extern "system" fn end_peak(_this: Object, out: *mut f32) -> i32 {
    unsafe { give_peak(sound::endpoint_peak(), out) }
}

unsafe extern "system" fn end_peaks(_this: Object, count: u32, out: *mut f32) -> i32 {
    unsafe { give_peaks(sound::endpoint_peak(), count, out) }
}

unsafe extern "system" fn meter_count(_this: Object, out: *mut u32) -> i32 {
    if out.is_null() {
        return E_POINTER;
    }
    unsafe { put(out, 2) };
    S_OK
}

/// ENDPOINT_HARDWARE_SUPPORT_: none of volume, mute and meter is the
/// chip's own. The mixer does all three.
unsafe extern "system" fn meter_hardware(_this: Object, out: *mut u32) -> i32 {
    if out.is_null() {
        return E_POINTER;
    }
    unsafe { put(out, 0) };
    S_OK
}

// ---- IAudioSessionManager2 ---------------------------------------------------

#[repr(C)]
struct Manager {
    head: Head,
}

#[repr(C)]
struct ManagerTable {
    query: unsafe extern "system" fn(Object, *const Guid, *mut Object) -> i32,
    add_ref: unsafe extern "system" fn(Object) -> u32,
    release: unsafe extern "system" fn(Object) -> u32,
    control: unsafe extern "system" fn(Object, *const Guid, u32, *mut Object) -> i32,
    simple: unsafe extern "system" fn(Object, *const Guid, u32, *mut Object) -> i32,
    list: unsafe extern "system" fn(Object, *mut Object) -> i32,
    tell: unsafe extern "system" fn(Object, Object) -> i32,
    stop_telling: unsafe extern "system" fn(Object, Object) -> i32,
    tell_ducks: unsafe extern "system" fn(Object, *const u16, Object) -> i32,
    stop_telling_ducks: unsafe extern "system" fn(Object, Object) -> i32,
}

static MANAGER_TABLE: ManagerTable = ManagerTable {
    query: manager_query,
    add_ref: object::add_ref,
    release: object::release::<Manager>,
    control: manager_control,
    simple: manager_simple,
    list: manager_list,
    tell: manager_tell,
    stop_telling: manager_stop_telling,
    tell_ducks: manager_tell_ducks,
    stop_telling_ducks: manager_stop_telling_ducks,
};

pub fn new_manager(iid: &Guid) -> Option<Object> {
    (*iid == IID_MANAGER || *iid == IID_MANAGER2).then(|| give(Manager { head: Head::new(&MANAGER_TABLE) }))
}

unsafe extern "system" fn manager_query(this: Object, iid: *const Guid, out: *mut Object) -> i32 {
    unsafe { answer(this, iid, out, &[IID_IUNKNOWN, IID_MANAGER, IID_MANAGER2]) }
}

unsafe extern "system" fn manager_control(_this: Object, id: *const Guid, _flags: u32, out: *mut Object) -> i32 {
    if out.is_null() {
        return E_POINTER;
    }
    unsafe { service(find(context(id)), &IID_CONTROL, out) }
}

unsafe extern "system" fn manager_simple(_this: Object, id: *const Guid, _flags: u32, out: *mut Object) -> i32 {
    if out.is_null() {
        return E_POINTER;
    }
    unsafe { service(find(context(id)), &IID_SIMPLE, out) }
}

unsafe extern "system" fn manager_list(_this: Object, out: *mut Object) -> i32 {
    if out.is_null() {
        return E_POINTER;
    }
    let sessions = SESSIONS.with(|all| all.clone());
    unsafe { put(out, give(List { head: Head::new(&LIST_TABLE), sessions })) };
    S_OK
}

unsafe fn hold_in(list: &Lock<Vec<usize>>, whom: Object) -> i32 {
    if whom.is_null() {
        return E_POINTER;
    }
    unsafe { com::add_ref(whom) };
    list.with(|n| n.push(whom as usize));
    S_OK
}

unsafe fn drop_from(list: &Lock<Vec<usize>>, whom: Object) -> i32 {
    if whom.is_null() {
        return E_POINTER;
    }
    match list.with(|n| n.iter().position(|w| *w == whom as usize).map(|i| n.swap_remove(i))) {
        Some(_) => {
            unsafe { com::release(whom) };
            S_OK
        }
        None => E_NOTFOUND,
    }
}

unsafe extern "system" fn manager_tell(_this: Object, whom: Object) -> i32 {
    unsafe { hold_in(&NEW_ONES, whom) }
}

unsafe extern "system" fn manager_stop_telling(_this: Object, whom: Object) -> i32 {
    unsafe { drop_from(&NEW_ONES, whom) }
}

/// Who wants to know when others are turned down for a telephone call.
/// Nothing here ever is.
static DUCKS: Lock<Vec<usize>> = Lock::new(Vec::new());

unsafe extern "system" fn manager_tell_ducks(_this: Object, _session: *const u16, whom: Object) -> i32 {
    unsafe { hold_in(&DUCKS, whom) }
}

unsafe extern "system" fn manager_stop_telling_ducks(_this: Object, whom: Object) -> i32 {
    unsafe { drop_from(&DUCKS, whom) }
}

// ---- IAudioSessionEnumerator ---------------------------------------------------

#[repr(C)]
struct List {
    head: Head,
    sessions: Vec<&'static Session>,
}

#[repr(C)]
struct ListTable {
    query: unsafe extern "system" fn(Object, *const Guid, *mut Object) -> i32,
    add_ref: unsafe extern "system" fn(Object) -> u32,
    release: unsafe extern "system" fn(Object) -> u32,
    count: unsafe extern "system" fn(Object, *mut i32) -> i32,
    session: unsafe extern "system" fn(Object, i32, *mut Object) -> i32,
}

static LIST_TABLE: ListTable = ListTable {
    query: list_query,
    add_ref: object::add_ref,
    release: object::release::<List>,
    count: list_count,
    session: list_session,
};

unsafe extern "system" fn list_query(this: Object, iid: *const Guid, out: *mut Object) -> i32 {
    unsafe { answer(this, iid, out, &[IID_IUNKNOWN, IID_LIST]) }
}

unsafe extern "system" fn list_count(this: Object, out: *mut i32) -> i32 {
    if out.is_null() {
        return E_POINTER;
    }
    unsafe { put(out, (&(*(this as *const List)).sessions).len() as i32) };
    S_OK
}

/// Windows faults on a number past the end; this says no.
unsafe extern "system" fn list_session(this: Object, index: i32, out: *mut Object) -> i32 {
    if out.is_null() {
        return E_POINTER;
    }
    unsafe {
        put(out, core::ptr::null_mut());
        match (&(*(this as *const List)).sessions).get(index as usize) {
            Some(s) => {
                put(out, new_control(s));
                S_OK
            }
            None => E_INVALIDARG,
        }
    }
}

