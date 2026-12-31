//! What a program asks to be told: power, accessibility events, hot keys.
//!
//! Power: a program registers for a setting and hears at once how it is
//! (WM_POWERBROADCAST). Nothing here changes while a program runs - the
//! display stays on, and this system does not sleep - so that is the only
//! time it hears. The battery is not read, so of the settings about it only
//! what `GetSystemPowerStatus` knows is said.
//!
//! Events (`SetWinEventHook`): what this process says with
//! `NotifyWinEvent`, and what its own windows do. A hook hears nothing of
//! other processes, as this process cannot see their windows either.
//!
//! Hot keys: the keyboard goes to the program in front, so a hot key works
//! while its program is there.
//!
//! Checked by apitest/src/desk.rs against what Windows answers.

use alloc::boxed::Box;
use alloc::vec::Vec;
use core::cell::UnsafeCell;
use core::ptr::null_mut;
use core::sync::atomic::{AtomicUsize, Ordering};

use crate::wm::{self, this_thread};
use crate::{fail, queue, Handle, ERROR_INVALID_PARAMETER, ERROR_INVALID_WINDOW_HANDLE};

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn AcquireSRWLockExclusive(lock: *mut usize);
    fn ReleaseSRWLockExclusive(lock: *mut usize);
    fn GetCurrentProcessId() -> u32;
    fn GetTickCount() -> u32;
    fn GetSystemPowerStatus(status: *mut [u32; 3]) -> i32;
}

const ERROR_INVALID_HANDLE: u32 = 6;
const ERROR_HOTKEY_ALREADY_REGISTERED: u32 = 1409;
const ERROR_HOTKEY_NOT_REGISTERED: u32 = 1419;
const ERROR_INVALID_HOOK_FILTER: u32 = 1426;
const ERROR_INVALID_FILTER_PROC: u32 = 1427;
const ERROR_HOOK_NEEDS_HMOD: u32 = 1428;

type EventProc = extern "win64" fn(Handle, u32, Handle, i32, i32, u32, u32);

#[derive(Clone, Copy)]
struct Hook {
    handle: usize,
    first: u32,
    last: u32,
    f: EventProc,
    /// Whose it is: told there, when it next looks for messages.
    thread: u32,
    of_thread: u32,
    flags: u32,
}

struct Key {
    window: usize,
    thread: u32,
    id: i32,
    mods: u32,
    key: u32,
    /// Registered with MOD_NOREPEAT: told once however long it is held.
    no_repeat: bool,
}

struct All {
    /// Handles given out for power and sleep notices.
    power: Vec<usize>,
    hooks: Vec<Hook>,
    keys: Vec<Key>,
    next: usize,
}

struct Global(UnsafeCell<usize>, UnsafeCell<All>);
unsafe impl Sync for Global {}
static GLOBAL: Global = Global(UnsafeCell::new(0), UnsafeCell::new(All {
    power: Vec::new(), hooks: Vec::new(), keys: Vec::new(), next: 0x1A00_0000,
}));

/// How many hooks there are, so that a window made with none costs a load.
static HOOKS: AtomicUsize = AtomicUsize::new(0);

/// Never held while a program's code runs.
fn with<R>(f: impl FnOnce(&mut All) -> R) -> R {
    unsafe {
        AcquireSRWLockExclusive(GLOBAL.0.get());
        let r = f(&mut *GLOBAL.1.get());
        ReleaseSRWLockExclusive(GLOBAL.0.get());
        r
    }
}

impl All {
    fn handle(&mut self) -> usize {
        self.next += 4;
        self.next
    }
}

// ---- power ---------------------------------------------------------------

const DEVICE_NOTIFY_WINDOW_HANDLE: u32 = 0;
const DEVICE_NOTIFY_CALLBACK: u32 = 2;

/// This system does not sleep, so nobody registered here is ever told. To a
/// window, or with DEVICE_NOTIFY_CALLBACK to a function.
#[unsafe(no_mangle)]
pub extern "win64" fn RegisterSuspendResumeNotification(_to: Handle, flags: u32) -> Handle {
    if flags != DEVICE_NOTIFY_WINDOW_HANDLE && flags != DEVICE_NOTIFY_CALLBACK {
        fail(ERROR_INVALID_PARAMETER);
        return null_mut();
    }
    with(|a| {
        let h = a.handle();
        a.power.push(h);
        h
    }) as Handle
}

fn unregister(h: Handle) -> i32 {
    let had = with(|a| {
        let i = a.power.iter().position(|&p| p == h as usize)?;
        Some(a.power.swap_remove(i))
    });
    if had.is_none() {
        fail(ERROR_INVALID_HANDLE);
    }
    had.is_some() as i32
}

#[unsafe(no_mangle)]
pub extern "win64" fn UnregisterSuspendResumeNotification(h: Handle) -> i32 { unregister(h) }
#[unsafe(no_mangle)]
pub extern "win64" fn UnregisterPowerSettingNotification(h: Handle) -> i32 { unregister(h) }

/// The settings whose state is known here: all of them a number.
fn setting(guid: &[u8; 16]) -> Option<u32> {
    let known: [(u128, u32); 5] = [
        (0x6fe69556_704a_47a0_8f24_c28d936fda47, 1), // GUID_CONSOLE_DISPLAY_STATE: on
        (0x2b84c20e_ad23_4ddf_93db_05ffbd7efca5, 1), // GUID_SESSION_DISPLAY_STATUS: on
        (0x02731015_4510_4526_99e6_e5a17ebd1aea, 1), // GUID_MONITOR_POWER_ON
        (0x3c0f4548_c03f_4c4d_b9f2_237ede686376, 0), // GUID_SESSION_USER_PRESENCE: present
        (0xe00958c0_c213_4ace_ac77_fecced2eeea5, 0), // GUID_POWER_SAVING_STATUS: off
    ];
    // A GUID in memory has its first three parts the other way about.
    let b = guid;
    let id = u128::from_be_bytes([b[3], b[2], b[1], b[0], b[5], b[4], b[7], b[6], b[8], b[9], b[10], b[11], b[12], b[13], b[14], b[15]]);
    if let Some(k) = known.iter().find(|k| k.0 == id) {
        return Some(k.1);
    }
    let mut s = [0u32; 3];
    unsafe { GetSystemPowerStatus(&mut s) };
    let (line, percent) = (s[0] & 0xFF, s[0] >> 16 & 0xFF);
    match id {
        // GUID_ACDC_POWER_SOURCE: 0 the mains, 1 the battery.
        0x5d3e9a59_e9d5_4b00_a6bd_ff34ff516548 if line <= 1 => Some(1 - line),
        // GUID_BATTERY_PERCENTAGE_REMAINING
        0xa7ad8041_b45a_4cae_87a3_eecbb468a9e1 if percent <= 100 => Some(percent),
        _ => None,
    }
}

/// `POWERBROADCAST_SETTING` with a number in it, and who it is for.
#[repr(C)]
struct Setting {
    guid: [u8; 16],
    length: u32,
    value: u32,
    window: usize,
}

unsafe fn tell_power(data: usize) {
    const WM_POWERBROADCAST: u32 = 0x0218;
    const PBT_POWERSETTINGCHANGE: usize = 0x8013;
    let s = unsafe { Box::from_raw(data as *mut Setting) };
    queue::send(s.window as Handle, WM_POWERBROADCAST, PBT_POWERSETTINGCHANGE, &raw const *s as isize, true);
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn RegisterPowerSettingNotification(to: Handle, guid: *const [u8; 16], flags: u32) -> Handle {
    // To a service (1) there is none of, or a function by powrprof's call.
    if guid.is_null() || flags != DEVICE_NOTIFY_WINDOW_HANDLE {
        fail(ERROR_INVALID_PARAMETER);
        return null_mut();
    }
    let mut thread = 0;
    if !to.is_null() {
        thread = unsafe { wm::GetWindowThreadProcessId(to, null_mut()) };
        if thread == 0 {
            fail(ERROR_INVALID_WINDOW_HANDLE);
            return null_mut();
        }
    }
    let guid = unsafe { guid.read_unaligned() };
    let h = with(|a| {
        let h = a.handle();
        a.power.push(h);
        h
    });
    if let Some(value) = setting(&guid).filter(|_| thread != 0) {
        let s = Box::new(Setting { guid, length: 4, value, window: to as usize });
        queue::errand(thread, tell_power, Box::into_raw(s) as usize);
    }
    h as Handle
}

// ---- events --------------------------------------------------------------

const WINEVENT_SKIPOWNTHREAD: u32 = 1;
const WINEVENT_SKIPOWNPROCESS: u32 = 2;
const WINEVENT_INCONTEXT: u32 = 4;

pub(crate) const EVENT_SYSTEM_FOREGROUND: u32 = 3;
pub(crate) const EVENT_OBJECT_CREATE: u32 = 0x8000;
pub(crate) const EVENT_OBJECT_DESTROY: u32 = 0x8001;
pub(crate) const EVENT_OBJECT_SHOW: u32 = 0x8002;
pub(crate) const EVENT_OBJECT_HIDE: u32 = 0x8003;
pub(crate) const EVENT_OBJECT_FOCUS: u32 = 0x8005;
pub(crate) const EVENT_OBJECT_NAMECHANGE: u32 = 0x800C;

#[unsafe(no_mangle)]
pub extern "win64" fn SetWinEventHook(
    first: u32, last: u32, module: Handle, f: Option<EventProc>, process: u32, thread: u32, flags: u32,
) -> Handle {
    let bad = if first > last { ERROR_INVALID_HOOK_FILTER }
        else if f.is_none() { ERROR_INVALID_FILTER_PROC }
        else if flags & WINEVENT_INCONTEXT != 0 && module.is_null() { ERROR_HOOK_NEEDS_HMOD }
        else { 0 };
    let Some(f) = f.filter(|_| bad == 0) else {
        fail(bad);
        return null_mut();
    };
    queue::own();
    with(|a| {
        let handle = a.handle();
        // One about another process alone is good, and hears nothing.
        let flags = if process != 0 && process != unsafe { GetCurrentProcessId() } { flags | WINEVENT_SKIPOWNPROCESS } else { flags };
        a.hooks.push(Hook { handle, first, last, f, thread: this_thread(), of_thread: thread, flags });
        HOOKS.store(a.hooks.len(), Ordering::Release);
        handle
    }) as Handle
}

#[unsafe(no_mangle)]
pub extern "win64" fn UnhookWinEvent(h: Handle) -> i32 {
    let had = with(|a| {
        let i = a.hooks.iter().position(|k| k.handle == h as usize)?;
        a.hooks.remove(i);
        HOOKS.store(a.hooks.len(), Ordering::Release);
        Some(())
    });
    if had.is_none() {
        fail(ERROR_INVALID_HANDLE);
    }
    had.is_some() as i32
}

struct Event {
    hook: usize,
    event: u32,
    window: usize,
    object: i32,
    child: i32,
    thread: u32,
    time: u32,
}

impl Event {
    /// Nothing is told to a hook that has gone since.
    fn tell(&self) {
        let f = with(|a| a.hooks.iter().find(|k| k.handle == self.hook).map(|k| k.f));
        if let Some(f) = f {
            f(self.hook as Handle, self.event, self.window as Handle, self.object, self.child, self.thread, self.time);
        }
    }
}

unsafe fn tell_event(data: usize) {
    unsafe { Box::from_raw(data as *mut Event) }.tell();
}

#[unsafe(no_mangle)]
pub extern "win64" fn NotifyWinEvent(event: u32, window: Handle, object: i32, child: i32) {
    if HOOKS.load(Ordering::Acquire) == 0 {
        return;
    }
    let me = this_thread();
    let who: Vec<Hook> = with(|a| a.hooks.iter().filter(|k| {
        (k.first..=k.last).contains(&event)
            && (k.of_thread == 0 || k.of_thread == me)
            && k.flags & WINEVENT_SKIPOWNPROCESS == 0
            && !(k.flags & WINEVENT_SKIPOWNTHREAD != 0 && k.thread == me)
    }).copied().collect());
    for k in who {
        let e = Event {
            hook: k.handle, event, window: window as usize, object, child, thread: me, time: unsafe { GetTickCount() },
        };
        if k.flags & WINEVENT_INCONTEXT != 0 {
            e.tell();
        } else {
            queue::errand(k.thread, tell_event, Box::into_raw(Box::new(e)) as usize);
        }
    }
}

/// Something a window did (OBJID_WINDOW).
pub(crate) fn window_did(event: u32, window: Handle) {
    NotifyWinEvent(event, window, 0, 0);
}

// ---- hot keys --------------------------------------------------------------

const MOD_CONTROL: u32 = 2;
const MOD_SHIFT: u32 = 4;
const MOD_KEYS: u32 = 0xF;
const MOD_NOREPEAT: u32 = 0x4000;

/// WM_HOTKEY to a window, or with none to the thread, when the key is typed
/// with exactly those held.
#[unsafe(no_mangle)]
pub extern "win64" fn RegisterHotKey(window: Handle, id: i32, mods: u32, key: u32) -> i32 {
    if !window.is_null() && wm::IsWindow(window) == 0 {
        fail(ERROR_INVALID_WINDOW_HANDLE);
        return 0;
    }
    queue::own();
    let no_repeat = mods & MOD_NOREPEAT != 0;
    let mods = mods & MOD_KEYS;
    let ok = with(|a| {
        if a.keys.iter().any(|k| k.key == key && k.mods == mods) {
            return false;
        }
        a.keys.push(Key { window: window as usize, thread: this_thread(), id, mods, key, no_repeat });
        true
    });
    if !ok {
        fail(ERROR_HOTKEY_ALREADY_REGISTERED);
    }
    ok as i32
}

#[unsafe(no_mangle)]
pub extern "win64" fn UnregisterHotKey(window: Handle, id: i32) -> i32 {
    if !window.is_null() && wm::IsWindow(window) == 0 {
        fail(ERROR_INVALID_WINDOW_HANDLE);
        return 0;
    }
    let me = this_thread();
    let had = with(|a| {
        let n = a.keys.len();
        a.keys.retain(|k| !(k.window == window as usize && k.id == id && (k.window != 0 || k.thread == me)));
        a.keys.len() != n
    });
    if !had {
        fail(ERROR_HOTKEY_NOT_REGISTERED);
    }
    had as i32
}

/// Whether a key going down is a hot key, which is then told of and goes
/// no further: the key, with exactly those of Alt, Ctrl, Shift and the
/// Windows key held that it was registered with. A key held to repeat is
/// told again unless it was registered with MOD_NOREPEAT.
pub(crate) fn hot_key(vk: u8, alt: bool, ctrl: bool, shift: bool, win: bool, repeat: bool) -> bool {
    const WM_HOTKEY: u32 = 0x0312;
    const MOD_ALT: u32 = 1;
    const MOD_WIN: u32 = 8;
    let mods = if alt { MOD_ALT } else { 0 } | if ctrl { MOD_CONTROL } else { 0 }
        | if shift { MOD_SHIFT } else { 0 } | if win { MOD_WIN } else { 0 };
    let Some((window, thread, id, quiet)) = with(|a| {
        a.keys.iter().find(|k| k.key == vk as u32 && k.mods == mods).map(|k| (k.window, k.thread, k.id, k.no_repeat))
    }) else { return false };
    if repeat && quiet {
        return true;
    }
    let lp = ((vk as u32) << 16 | mods) as isize;
    if window != 0 {
        queue::PostMessageW(window as Handle, WM_HOTKEY, id as usize, lp);
    } else {
        queue::PostThreadMessageW(thread, WM_HOTKEY, id as usize, lp);
    }
    true
}

pub(crate) fn window_gone(window: Handle) {
    with(|a| a.keys.retain(|k| k.window != window as usize));
}

pub(crate) fn thread_ends() {
    let me = this_thread();
    with(|a| {
        a.keys.retain(|k| k.thread != me);
        a.hooks.retain(|k| k.thread != me);
        HOOKS.store(a.hooks.len(), Ordering::Release);
    });
}
