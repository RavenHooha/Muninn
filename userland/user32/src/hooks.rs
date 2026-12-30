//! Hooks: the low-level keyboard and mouse hooks, and no others.
//!
//! `WH_KEYBOARD_LL` and `WH_MOUSE_LL` are told of input before any
//! window's queue is: Windows calls each hook procedure, newest first,
//! on the thread that installed it, while that thread is retrieving
//! messages, and a procedure that returns nonzero stops the input there -
//! neither the rest of the chain nor the target window sees it. The
//! procedure passes it on with `CallNextHookEx`.
//!
//! Monsters & Memories installs one (its `InjectedInputMonitor`) to tell
//! typed input from input a program injected with `SendInput`; the hook
//! structures carry that in LLKHF_INJECTED and LLMHF_INJECTED. Those bits
//! are set here only for input that was injected, and none is: this
//! user32's `SendInput` sends nothing, there is no `keybd_event` or
//! `mouse_event`, and every event below comes from the kernel's keyboard
//! and pointer. So they are
//! clear, `dwExtraInfo` is zero (as `GetMessageExtraInfo` says), and that
//! is the truth, not a default.
//!
//! What a hook is told is what this system's input path knows
//! (`input.rs` says it at length): the kernel reports characters, not
//! keys, so a character is turned back into the key that types it on the
//! US layout - the same reconstruction raw input makes - and reported as
//! that key going down and straight back up, with Shift or Ctrl around
//! it when the character needs one. A key that types nothing (an arrow,
//! a function key) is not reported, because the kernel does not report
//! it. The pointer is reported when it moves over a window of this
//! program or its left button changes, at the position `GetCursorPos`
//! gives. A hook that swallows a key's going down swallows the
//! character; one that swallows a pointer change swallows its message.
//!
//! The installing thread: a hook installed by the thread that is
//! retrieving messages runs at once, in the chain, before the input is
//! delivered. A hook installed by another thread runs when that thread
//! next retrieves a message, with the events it missed in order, after
//! the input has gone on - Windows' own outcome when a hook's thread does
//! not answer within the low-level hook timeout - and its answer cannot
//! stop input that has already been delivered. The chain being run is
//! kept once for the process, saved and restored around a hook that
//! pumps messages itself: two threads each running their own hooks at
//! the same instant would share it, which no program seen does (a game
//! retrieves input on one thread).
//!
//! Every other kind of hook - the thread hooks on messages, the
//! keyboard, the mouse, window procedures, and the journal hooks - is
//! refused with ERROR_NOT_SUPPORTED, as before: this library has no place
//! to call them from that would be honest.

use core::ffi::c_void;
use core::sync::atomic::{AtomicU32, AtomicUsize, Ordering};

use crate::{fail, Handle, ERROR_INVALID_PARAMETER, ERROR_NOT_SUPPORTED};

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn GetCurrentThreadId() -> u32;
    fn GetTickCount() -> u32;
}

const WH_KEYBOARD_LL: i32 = 13;
const WH_MOUSE_LL: i32 = 14;
const HC_ACTION: i32 = 0;

const ERROR_INVALID_HOOK_HANDLE: u32 = 1404;
const ERROR_INVALID_FILTER_PROC: u32 = 1427;
const ERROR_GLOBAL_ONLY_HOOK: u32 = 1429;

const WM_KEYDOWN: usize = 0x0100;
const WM_KEYUP: usize = 0x0101;
/// KBDLLHOOKSTRUCT.flags: the key is going up.
pub(crate) const LLKHF_UP: u32 = 0x80;
/// KBDLLHOOKSTRUCT.flags and MSLLHOOKSTRUCT.flags: injected by a program.
/// Never set here; see the top of the file.
#[allow(dead_code)]
pub(crate) const LLKHF_INJECTED: u32 = 0x10;

/// A hook handle is a slot with a mark, as windows and menus are.
const HOOK_MARK: usize = 0x1800_0000;
const MAX_HOOKS: usize = 8;
/// Events kept for a hook whose thread is not the one retrieving
/// messages, until its thread retrieves one. Bounded: a thread that never
/// pumps must not make the process grow; the oldest are dropped.
const PENDING_MAX: usize = 32;

#[derive(Clone, Copy)]
struct Event {
    wparam: usize,
    /// KBDLLHOOKSTRUCT (24 bytes) or MSLLHOOKSTRUCT (32), as the hook is
    /// handed them.
    data: [u8; 32],
}

#[derive(Clone, Copy)]
struct Hook {
    kind: i32,
    proc_: usize,
    thread: u32,
    /// When it was installed, counting from 1; zero for a free slot.
    order: u32,
    pending: [Event; PENDING_MAX],
    pending_len: usize,
}

const FREE: Hook = Hook {
    kind: 0, proc_: 0, thread: 0, order: 0,
    pending: [Event { wparam: 0, data: [0; 32] }; PENDING_MAX], pending_len: 0,
};

static mut HOOKS: [Hook; MAX_HOOKS] = [FREE; MAX_HOOKS];
static NEXT_ORDER: AtomicU32 = AtomicU32::new(1);

/// The chain being run: the hooks still to call, newest first, and the
/// event they are being called for. `CallNextHookEx` takes the next one.
static mut CHAIN: [usize; MAX_HOOKS] = [0; MAX_HOOKS];
static CHAIN_LEN: AtomicUsize = AtomicUsize::new(0);
static CHAIN_AT: AtomicUsize = AtomicUsize::new(0);

type HookProc = extern "win64" fn(i32, usize, isize) -> isize;

fn slot(hook: Handle) -> Option<usize> {
    let v = hook as usize;
    if v & 0xFF00_0000 != HOOK_MARK {
        return None;
    }
    let i = v & 0xFF;
    if i < MAX_HOOKS && unsafe { (&raw const HOOKS as *const Hook).add(i).read().order } != 0 {
        Some(i)
    } else {
        None
    }
}

/// `SetWindowsHookExW`. A low-level hook is global by definition: a
/// thread id is ERROR_GLOBAL_ONLY_HOOK and a null procedure is
/// ERROR_INVALID_FILTER_PROC, as on Windows. The module handle is not
/// needed - the procedure is in this process and is called here - and
/// is not checked. Every other kind is refused (see the top of the file).
#[unsafe(no_mangle)]
pub extern "win64" fn SetWindowsHookExW(kind: i32, proc_: *const c_void, _module: Handle, thread: u32) -> Handle {
    if kind != WH_KEYBOARD_LL && kind != WH_MOUSE_LL {
        // -1 (WH_MSGFILTER) to 14 are hook kinds; anything else is not.
        fail(if (-1..=14).contains(&kind) { ERROR_NOT_SUPPORTED } else { ERROR_INVALID_PARAMETER });
        return core::ptr::null_mut();
    }
    if thread != 0 {
        fail(ERROR_GLOBAL_ONLY_HOOK);
        return core::ptr::null_mut();
    }
    if proc_.is_null() {
        fail(ERROR_INVALID_FILTER_PROC);
        return core::ptr::null_mut();
    }
    unsafe {
        let hooks = &raw mut HOOKS as *mut Hook;
        for i in 0..MAX_HOOKS {
            if (*hooks.add(i)).order == 0 {
                hooks.add(i).write(Hook {
                    kind,
                    proc_: proc_ as usize,
                    thread: GetCurrentThreadId(),
                    order: NEXT_ORDER.fetch_add(1, Ordering::Relaxed),
                    ..FREE
                });
                return (HOOK_MARK | i) as Handle;
            }
        }
    }
    const ERROR_NOT_ENOUGH_MEMORY: u32 = 8;
    fail(ERROR_NOT_ENOUGH_MEMORY);
    core::ptr::null_mut()
}

#[unsafe(no_mangle)]
pub extern "win64" fn SetWindowsHookExA(kind: i32, proc_: *const c_void, module: Handle, thread: u32) -> Handle {
    SetWindowsHookExW(kind, proc_, module, thread)
}

/// Takes a hook out of every chain; a handle that names no hook is
/// ERROR_INVALID_HOOK_HANDLE.
#[unsafe(no_mangle)]
pub extern "win64" fn UnhookWindowsHookEx(hook: Handle) -> i32 {
    let Some(i) = slot(hook) else {
        fail(ERROR_INVALID_HOOK_HANDLE);
        return 0;
    };
    unsafe { (&raw mut HOOKS as *mut Hook).add(i).write(FREE) };
    1
}

/// Passes the event on to the next hook in the chain being run, and
/// returns what that hook returned - or zero at the end of the chain, or
/// when no chain is being run. The hook handle is not consulted, as on
/// Windows, where the parameter is documented as ignored: the chain knows
/// where it is.
#[unsafe(no_mangle)]
pub extern "win64" fn CallNextHookEx(_hook: Handle, code: i32, wparam: usize, lparam: isize) -> isize {
    let at = CHAIN_AT.load(Ordering::Relaxed);
    if at >= CHAIN_LEN.load(Ordering::Relaxed) {
        return 0;
    }
    CHAIN_AT.store(at + 1, Ordering::Relaxed);
    let i = unsafe { (&raw const CHAIN as *const usize).add(at).read() };
    let hook = unsafe { (&raw const HOOKS as *const Hook).add(i).read() };
    if hook.order == 0 {
        // Unhooked by an earlier procedure in this chain: skipped.
        return CallNextHookEx(_hook, code, wparam, lparam);
    }
    let f: HookProc = unsafe { core::mem::transmute(hook.proc_) };
    f(code, wparam, lparam)
}

/// Runs the hooks of one kind for one event: the chain of those
/// installed by this thread, newest first, at once; the others' events
/// kept for their threads. True when a hook stopped the event.
fn run(kind: i32, wparam: usize, data: &mut [u8; 32]) -> bool {
    let me = unsafe { GetCurrentThreadId() };
    let mut mine = [(0u32, 0usize); MAX_HOOKS];
    let mut n = 0;
    unsafe {
        let hooks = &raw mut HOOKS as *mut Hook;
        for i in 0..MAX_HOOKS {
            let h = &mut *hooks.add(i);
            if h.order == 0 || h.kind != kind {
                continue;
            }
            if h.thread == me {
                mine[n] = (h.order, i);
                n += 1;
            } else {
                if h.pending_len == PENDING_MAX {
                    h.pending.copy_within(1.., 0);
                    h.pending_len -= 1;
                }
                h.pending[h.pending_len] = Event { wparam, data: *data };
                h.pending_len += 1;
            }
        }
    }
    if n == 0 {
        return false;
    }
    mine[..n].sort_unstable_by(|a, b| b.0.cmp(&a.0));
    // A chain already running - a hook procedure that pumps messages -
    // is put back afterwards, so its CallNextHookEx goes on where it was.
    let saved_len = CHAIN_LEN.load(Ordering::Relaxed);
    let saved_at = CHAIN_AT.load(Ordering::Relaxed);
    let saved = unsafe { (&raw const CHAIN as *const [usize; MAX_HOOKS]).read() };
    unsafe {
        for (k, &(_, i)) in mine[..n].iter().enumerate() {
            (&raw mut CHAIN as *mut usize).add(k).write(i);
        }
    }
    CHAIN_LEN.store(n, Ordering::Relaxed);
    CHAIN_AT.store(0, Ordering::Relaxed);
    let answer = CallNextHookEx(core::ptr::null_mut(), HC_ACTION, wparam, data.as_mut_ptr() as isize);
    unsafe { (&raw mut CHAIN as *mut [usize; MAX_HOOKS]).write(saved) };
    CHAIN_LEN.store(saved_len, Ordering::Relaxed);
    CHAIN_AT.store(saved_at, Ordering::Relaxed);
    answer != 0
}

/// The events kept for this thread's hooks, each run now and on its
/// own: the input they describe has already been delivered, so the
/// chain is that one hook and its answer changes nothing.
pub(crate) fn run_pending() {
    let me = unsafe { GetCurrentThreadId() };
    for i in 0..MAX_HOOKS {
        loop {
            let (proc_, event) = unsafe {
                let h = &mut *(&raw mut HOOKS as *mut Hook).add(i);
                if h.order == 0 || h.thread != me || h.pending_len == 0 {
                    break;
                }
                let e = h.pending[0];
                h.pending.copy_within(1.., 0);
                h.pending_len -= 1;
                (h.proc_, e)
            };
            let saved_len = CHAIN_LEN.swap(0, Ordering::Relaxed);
            let saved_at = CHAIN_AT.swap(0, Ordering::Relaxed);
            let mut data = event.data;
            let f: HookProc = unsafe { core::mem::transmute(proc_) };
            f(HC_ACTION, event.wparam, data.as_mut_ptr() as isize);
            CHAIN_LEN.store(saved_len, Ordering::Relaxed);
            CHAIN_AT.store(saved_at, Ordering::Relaxed);
        }
    }
}

fn any(kind: i32) -> bool {
    unsafe {
        (0..MAX_HOOKS).any(|i| {
            let h = (&raw const HOOKS as *const Hook).add(i).read();
            h.order != 0 && h.kind == kind
        })
    }
}

/// `KBDLLHOOKSTRUCT`: vkCode, scanCode, flags, time, dwExtraInfo.
fn key_event(vk: u8, scan: u16, up: bool, time: u32) -> (usize, [u8; 32]) {
    let mut d = [0u8; 32];
    let extended = if scan > 0xFF { 1u32 } else { 0 };
    d[0..4].copy_from_slice(&(vk as u32).to_le_bytes());
    d[4..8].copy_from_slice(&((scan & 0xFF) as u32).to_le_bytes());
    d[8..12].copy_from_slice(&(extended | if up { LLKHF_UP } else { 0 }).to_le_bytes());
    d[12..16].copy_from_slice(&time.to_le_bytes());
    (if up { WM_KEYUP } else { WM_KEYDOWN }, d)
}

/// A character came from the keyboard: its key's events, through the
/// keyboard hooks. True when a hook stopped the key going down, which
/// stops the character.
pub(crate) fn keyboard(code: u32) -> bool {
    if !any(WH_KEYBOARD_LL) {
        return false;
    }
    let Some((scan, vk, shift, ctrl)) = crate::keyboard::key_for_char(code) else {
        return false;
    };
    let time = unsafe { GetTickCount() };
    const VK_SHIFT: u8 = 0xA0; // VK_LSHIFT: a low-level hook is told which
    const VK_CONTROL: u8 = 0xA2; // VK_LCONTROL
    const SCAN_LSHIFT: u16 = 0x2A;
    const SCAN_LCONTROL: u16 = 0x1D;
    let mut stopped = false;
    let mut send = |vk: u8, scan: u16, up: bool, main: bool| {
        let (wparam, mut data) = key_event(vk, scan, up, time);
        if run(WH_KEYBOARD_LL, wparam, &mut data) && main && !up {
            stopped = true;
        }
    };
    if ctrl { send(VK_CONTROL, SCAN_LCONTROL, false, false) }
    if shift { send(VK_SHIFT, SCAN_LSHIFT, false, false) }
    send(vk, scan, false, true);
    send(vk, scan, true, true);
    if shift { send(VK_SHIFT, SCAN_LSHIFT, true, false) }
    if ctrl { send(VK_CONTROL, SCAN_LCONTROL, true, false) }
    stopped
}

/// The pointer made a classic message (`message`, at x, y): through the
/// mouse hooks, as `MSLLHOOKSTRUCT` - pt, mouseData, flags, time,
/// dwExtraInfo. True when a hook stopped it.
pub(crate) fn mouse(message: u32, x: i32, y: i32) -> bool {
    if !any(WH_MOUSE_LL) {
        return false;
    }
    let mut d = [0u8; 32];
    d[0..4].copy_from_slice(&x.to_le_bytes());
    d[4..8].copy_from_slice(&y.to_le_bytes());
    d[16..20].copy_from_slice(&unsafe { GetTickCount() }.to_le_bytes());
    run(WH_MOUSE_LL, message as usize, &mut d)
}
