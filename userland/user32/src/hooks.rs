//! Hooks: the low-level keyboard and mouse hooks, and a thread's hook on
//! the messages it retrieves.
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
//! What a hook is told is what the kernel's desk tells this process
//! (events.rs): each key going down and coming up while one of the
//! program's windows is in front - the virtual key that tells left from
//! right, the scan code, LLKHF_EXTENDED, LLKHF_ALTDOWN and LLKHF_UP, with
//! the message the key makes as wParam - and what the pointer does over
//! the program's windows: where it is on the screen, and the wheel's turn
//! or which side button in mouseData. A hook that swallows an event
//! swallows its message. Windows tells a low-level hook of the whole
//! machine's input, whichever program is in front; here it is told of
//! what its own program is told, and no more.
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
//! `WH_GETMESSAGE` is a thread's own: its procedure is called each time
//! that thread's `GetMessage` or `PeekMessage` has a message to hand
//! back, with the message - which it may change - and whether it is being
//! taken or only looked at. Qt's event loop installs one on its thread
//! and will not start without it. What it is told and when is what
//! Windows does, asked of it with a hook on a thread of its own: newest
//! hook first, for WM_QUIT as for any other, not at all when there is no
//! message, and a procedure that does not pass the call on ends the
//! chain without stopping the message. Here a hook may be on any thread
//! of this process, or on all of them; there is no reaching into another
//! process's threads.
//!
//! The chain being run is the running thread's own: it is kept where
//! `run` is on that thread's stack, and a thread-local slot says where.
//! It was one for the whole process, which two threads running hooks at
//! once would have shared.
//!
//! Every other kind of hook - the thread hooks on the keyboard, the
//! mouse, window procedures and the rest, and the journal hooks - is
//! refused with ERROR_NOT_SUPPORTED: this library has no place yet to
//! call them from that would be honest. Windows installs them.

use core::ffi::c_void;
use core::sync::atomic::{AtomicU32, Ordering};

use crate::{fail, Handle, ERROR_INVALID_PARAMETER, ERROR_NOT_SUPPORTED};

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn GetCurrentThreadId() -> u32;
    fn GetCurrentProcessId() -> u32;
    fn OpenThread(access: u32, inherit: i32, thread: u32) -> Handle;
    fn GetProcessIdOfThread(thread: Handle) -> u32;
    fn CloseHandle(handle: Handle) -> i32;
    fn TlsAlloc() -> u32;
    fn TlsGetValue(index: u32) -> *mut c_void;
    fn TlsSetValue(index: u32, value: *mut c_void) -> i32;
}

const WH_GETMESSAGE: i32 = 3;
const WH_KEYBOARD_LL: i32 = 13;
const WH_MOUSE_LL: i32 = 14;
const HC_ACTION: i32 = 0;

const ERROR_INVALID_HOOK_HANDLE: u32 = 1404;
const ERROR_INVALID_HOOK_FILTER: u32 = 1426;
const ERROR_INVALID_FILTER_PROC: u32 = 1427;
const ERROR_GLOBAL_ONLY_HOOK: u32 = 1429;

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

/// The chain a thread is running: the hooks still to call, newest first,
/// and how far it has got. `CallNextHookEx` takes the next one.
struct Chain {
    hooks: [usize; MAX_HOOKS],
    len: usize,
    at: usize,
}

/// The thread-local slot that says where the running thread's chain is,
/// if it is running one: made the first time it is wanted.
fn chain_slot() -> u32 {
    const NONE: u32 = u32::MAX;
    static SLOT: AtomicU32 = AtomicU32::new(NONE);
    let slot = SLOT.load(Ordering::Acquire);
    if slot != NONE {
        return slot;
    }
    let made = unsafe { TlsAlloc() };
    match SLOT.compare_exchange(NONE, made, Ordering::AcqRel, Ordering::Acquire) {
        Ok(_) => made,
        // Another thread made it first; this one's is not used again.
        Err(theirs) => theirs,
    }
}

/// Runs a chain on this thread: `f` with it in place, and whatever chain
/// the thread was in the middle of - a hook procedure that retrieves
/// messages itself - put back afterwards.
fn with_chain<R>(chain: &mut Chain, f: impl FnOnce() -> R) -> R {
    let slot = chain_slot();
    unsafe {
        let before = TlsGetValue(slot);
        TlsSetValue(slot, chain as *mut Chain as *mut c_void);
        let r = f();
        TlsSetValue(slot, before);
        r
    }
}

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

/// Whether a thread id names a thread of this process.
fn is_ours(thread: u32) -> bool {
    const THREAD_QUERY_LIMITED_INFORMATION: u32 = 0x0800;
    unsafe {
        if thread == GetCurrentThreadId() {
            return true;
        }
        let handle = OpenThread(THREAD_QUERY_LIMITED_INFORMATION, 0, thread);
        if handle.is_null() {
            return false;
        }
        let ours = GetProcessIdOfThread(handle) == GetCurrentProcessId();
        CloseHandle(handle);
        ours
    }
}

/// `SetWindowsHookExW`. A low-level hook is global by definition: a
/// thread id is ERROR_GLOBAL_ONLY_HOOK. A message hook is a thread's: the
/// thread named, which must be one of this process's, or with none named
/// every thread of this process - for which Windows wants the module the
/// procedure is in, since it would be put into other processes too, and
/// says ERROR_HOOK_NEEDS_HMOD without one. A null procedure is
/// ERROR_INVALID_FILTER_PROC. Every other kind is refused (see the top
/// of the file).
#[unsafe(no_mangle)]
pub extern "win64" fn SetWindowsHookExW(kind: i32, proc_: *const c_void, module: Handle, thread: u32) -> Handle {
    const ERROR_HOOK_NEEDS_HMOD: u32 = 1428;
    if kind != WH_KEYBOARD_LL && kind != WH_MOUSE_LL && kind != WH_GETMESSAGE {
        // -1 (WH_MSGFILTER) to 14 are hook kinds; anything else is not.
        fail(if (-1..=14).contains(&kind) { ERROR_NOT_SUPPORTED } else { ERROR_INVALID_HOOK_FILTER });
        return core::ptr::null_mut();
    }
    if proc_.is_null() {
        fail(ERROR_INVALID_FILTER_PROC);
        return core::ptr::null_mut();
    }
    let thread = if kind == WH_GETMESSAGE {
        if thread == 0 && module.is_null() {
            fail(ERROR_HOOK_NEEDS_HMOD);
            return core::ptr::null_mut();
        }
        if thread != 0 && !is_ours(thread) {
            fail(ERROR_INVALID_PARAMETER);
            return core::ptr::null_mut();
        }
        thread
    } else {
        if thread != 0 {
            fail(ERROR_GLOBAL_ONLY_HOOK);
            return core::ptr::null_mut();
        }
        // A low-level hook runs on the thread that installed it.
        unsafe { GetCurrentThreadId() }
    };
    unsafe {
        let hooks = &raw mut HOOKS as *mut Hook;
        for i in 0..MAX_HOOKS {
            if (*hooks.add(i)).order == 0 {
                hooks.add(i).write(Hook {
                    kind,
                    proc_: proc_ as usize,
                    thread,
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

/// Passes the event on to the next hook in the chain this thread is
/// running, and returns what that hook returned - or zero at the end of
/// the chain, or when the thread is running none. The hook handle is not
/// consulted, as on Windows, where the parameter is documented as
/// ignored: the chain knows where it is.
#[unsafe(no_mangle)]
pub extern "win64" fn CallNextHookEx(_hook: Handle, code: i32, wparam: usize, lparam: isize) -> isize {
    let chain = unsafe { TlsGetValue(chain_slot()) } as *mut Chain;
    if chain.is_null() {
        return 0;
    }
    loop {
        let i = unsafe {
            if (*chain).at >= (*chain).len {
                return 0;
            }
            (*chain).at += 1;
            (*chain).hooks[(*chain).at - 1]
        };
        let hook = unsafe { (&raw const HOOKS as *const Hook).add(i).read() };
        // One unhooked by an earlier procedure in this chain is skipped.
        if hook.order != 0 {
            let f: HookProc = unsafe { core::mem::transmute(hook.proc_) };
            return f(code, wparam, lparam);
        }
    }
}

/// Calls the hooks in `mine` - (when installed, which) pairs - newest
/// first, as one chain on this thread, and says what the first answered.
fn call_chain(mine: &mut [(u32, usize)], wparam: usize, lparam: isize) -> isize {
    mine.sort_unstable_by(|a, b| b.0.cmp(&a.0));
    let mut chain = Chain { hooks: [0; MAX_HOOKS], len: mine.len(), at: 0 };
    for (k, &(_, i)) in mine.iter().enumerate() {
        chain.hooks[k] = i;
    }
    with_chain(&mut chain, || CallNextHookEx(core::ptr::null_mut(), HC_ACTION, wparam, lparam))
}

/// A message is about to be handed back to this thread from its queue,
/// taken or only looked at: through the thread's message hooks, which
/// may change it.
pub(crate) fn got_message(message: &mut crate::Msg, taken: bool) {
    let me = unsafe { GetCurrentThreadId() };
    let mut mine = [(0u32, 0usize); MAX_HOOKS];
    let mut n = 0;
    for i in 0..MAX_HOOKS {
        let h = unsafe { &*(&raw const HOOKS as *const Hook).add(i) };
        if h.order != 0 && h.kind == WH_GETMESSAGE && (h.thread == me || h.thread == 0) {
            mine[n] = (h.order, i);
            n += 1;
        }
    }
    if n != 0 {
        call_chain(&mut mine[..n], taken as usize, message as *mut crate::Msg as isize);
    }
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
    call_chain(&mut mine[..n], wparam, data.as_mut_ptr() as isize) != 0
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
            // A chain of that one hook: its CallNextHookEx finds the end.
            let mut data = event.data;
            let mut alone = Chain { hooks: [0; MAX_HOOKS], len: 0, at: 0 };
            let f: HookProc = unsafe { core::mem::transmute(proc_) };
            with_chain(&mut alone, || f(HC_ACTION, event.wparam, data.as_mut_ptr() as isize));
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

/// A key went down or came up: through the keyboard hooks, as
/// `KBDLLHOOKSTRUCT` - vkCode, scanCode, flags, time, dwExtraInfo - with
/// the message it makes. `vk` tells left from right, as a low-level hook
/// is told. True when a hook stopped it.
pub(crate) fn keyboard(vk: u8, scan: u16, up: bool, alt: bool, message: u32, time: u32) -> bool {
    if !any(WH_KEYBOARD_LL) {
        return false;
    }
    const LLKHF_EXTENDED: u32 = 0x01;
    const LLKHF_ALTDOWN: u32 = 0x20;
    let (code, extended) = crate::keyboard::scan_in_message(scan);
    let flags = if extended { LLKHF_EXTENDED } else { 0 } | if alt { LLKHF_ALTDOWN } else { 0 }
        | if up { LLKHF_UP } else { 0 };
    let mut d = [0u8; 32];
    d[0..4].copy_from_slice(&(vk as u32).to_le_bytes());
    d[4..8].copy_from_slice(&(code as u32).to_le_bytes());
    d[8..12].copy_from_slice(&flags.to_le_bytes());
    d[12..16].copy_from_slice(&time.to_le_bytes());
    run(WH_KEYBOARD_LL, message as usize, &mut d)
}

/// The pointer did something (`message`, at x, y on the screen):
/// through the mouse hooks, as `MSLLHOOKSTRUCT` - pt, mouseData, flags,
/// time, dwExtraInfo. `data` is mouseData: the wheel's turn or which side
/// button, in its high half. True when a hook stopped it.
pub(crate) fn mouse(message: u32, x: i32, y: i32, data: u32, time: u32) -> bool {
    if !any(WH_MOUSE_LL) {
        return false;
    }
    let mut d = [0u8; 32];
    d[0..4].copy_from_slice(&x.to_le_bytes());
    d[4..8].copy_from_slice(&y.to_le_bytes());
    d[8..12].copy_from_slice(&data.to_le_bytes());
    d[16..20].copy_from_slice(&time.to_le_bytes());
    run(WH_MOUSE_LL, message as usize, &mut d)
}
