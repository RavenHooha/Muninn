//! Messages: a queue for every thread that uses windows, posting to it
//! from any other, sending - which is a call made on another thread and
//! waited for - timers, and the one wait all of it wakes.
//!
//! What a thread takes, in Windows' order: calls other threads have sent
//! (made then and there, never handed to the program), what was posted, a
//! quit once nothing posted is left, input, a paint owed, a timer due.
//!
//! Each queue has an event. Whoever adds something to a queue sets it, so
//! a thread with nothing to do sleeps on that event and on whatever
//! handles it named. Input is the exception: the kernel keeps what the
//! keyboard and the pointer did for a process and wakes nobody, so a
//! thread with a window on the glass looks once a millisecond, as it
//! always has here.
//!
//! Input waits in a queue as the kernel told it, and is made a message
//! when its thread comes to it (events.rs): which window a key is for is
//! the focus then, not the focus when the key was pressed. A queue also
//! holds what Windows keeps for each thread about input: its active
//! window, its focus, the window that captured the pointer, and the keys
//! as of the last input message the thread took.

use crate::wm::{self, as_handle, this_thread, with, State};
use crate::{fail, Handle, Msg};
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::ptr::null_mut;
use core::sync::atomic::{AtomicIsize, AtomicU32, Ordering};

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn CreateEventW(security: *mut u8, manual: i32, initial: i32, name: *const u16) -> Handle;
    fn SetEvent(h: Handle) -> i32;
    fn CloseHandle(h: Handle) -> i32;
    fn WaitForMultipleObjectsEx(n: u32, h: *const Handle, all: i32, ms: u32, alertable: i32) -> u32;
    fn GetTickCount64() -> u64;
    fn SwitchToThread() -> i32;
}

const QS_KEY: u32 = 0x0001;
const QS_MOUSEMOVE: u32 = 0x0002;
const QS_MOUSEBUTTON: u32 = 0x0004;
const QS_POSTMESSAGE: u32 = 0x0008;
const QS_TIMER: u32 = 0x0010;
const QS_PAINT: u32 = 0x0020;
const QS_SENDMESSAGE: u32 = 0x0040;
const QS_ALLPOSTMESSAGE: u32 = 0x0100;
const QS_RAWINPUT: u32 = 0x0400;
const QS_INPUT: u32 = QS_KEY | QS_MOUSEMOVE | QS_MOUSEBUTTON | QS_RAWINPUT;

const ERROR_INVALID_THREAD_ID: u32 = 1444;
const ERROR_NOT_ENOUGH_QUOTA: u32 = 1816;
const ERROR_TIMEOUT: u32 = 1460;

/// What a queue holds before a post is refused; Windows' own number.
const POSTED_MAX: usize = 10_000;
const HWND_BROADCAST: usize = 0xFFFF;

const WM_QUIT: u32 = 0x0012;

/// `Msg::private` of an entry that is this library's own errand, done by
/// the window's thread when it comes to it and never seen by the program.
const ERRAND_RESIZE: u32 = 0x5A53_495A;

const WAITING: u32 = 0;
const ANSWERED: u32 = 1;

/// Something of this library's own for a thread to do when it next looks for
/// messages, as Windows brings a thread the events it hooked.
type Errand = unsafe fn(usize);

/// A call sent to another thread's window.
pub(crate) struct Sent {
    window: usize,
    message: u32,
    wp: usize,
    lp: isize,
    wide: bool,
    state: AtomicU32,
    answer: AtomicIsize,
    /// The sender's event, or zero when nobody waits.
    wake: usize,
    /// `SendMessageCallback`'s procedure and its value, and the thread to
    /// call it on.
    callback: Option<(usize, usize, u32)>,
}

struct Timer {
    window: u32,
    id: usize,
    ms: u32,
    due: u64,
    proc_: usize,
    /// Due, and the queue has said so.
    told: bool,
}

pub(crate) struct Queue {
    pub thread: u32,
    event: usize,
    posted: wm::Messages,
    input: wm::Messages,
    sent: alloc::collections::VecDeque<Arc<Sent>>,
    errands: Vec<(Errand, usize)>,
    /// The calls being answered, the latest last.
    answering: Vec<Arc<Sent>>,
    quit: Option<i32>,
    /// What has come since the program last looked, in QS_ bits.
    fresh: u32,
    timers: Vec<Timer>,
    next_timer: usize,
    last_time: u32,
    /// Where the pointer was when the message last taken was made.
    last_point: (i32, i32),
    /// The thread's active window, the one with the keyboard, and the
    /// one that captured the pointer; zero for none (focus.rs).
    pub active: usize,
    pub focus: usize,
    pub capture: usize,
    /// The keys as of the last input message the thread took, which is
    /// what `GetKeyState` answers from.
    pub keys: crate::keyboard::Keys,
    /// And as of the last one made for it, taken or not: what the next
    /// is made from.
    pub cooked: crate::keyboard::Keys,
    /// Alt is down and no other key has gone down since it did.
    pub alt_alone: bool,
    /// The last press of a button, for telling a double click: its
    /// message, when, where on the screen, and in which window.
    pub click: (u32, u32, i32, i32, usize),
    /// The window the pointer was last in.
    pub over: usize,
}

impl Queue {
    /// A window has gone: nothing for it is worth keeping.
    pub fn forget(&mut self, h: Handle) {
        self.posted.retain(|m| m.window != h);
        self.input.retain(|m| m.window != h);
        self.timers.retain(|t| as_handle(t.window) != h || t.window == 0);
    }
}

impl State {
    fn queue(&mut self, thread: u32) -> Option<&mut Queue> {
        self.queues.iter_mut().find(|q| q.thread == thread).map(|q| &mut **q)
    }

    /// Whether a thread's windows are owed a paint.
    fn paint_owed(&mut self, thread: u32, only: Handle) -> Option<u32> {
        let mut found = None;
        for w in self.all() {
            if w.thread == thread && w.dirty && !w.dialog && !w.message_only && w.style & wm::WS_VISIBLE != 0
                && (only.is_null() || as_handle(w.handle) == only) && found.is_none()
            {
                found = Some(w.handle);
            }
        }
        found
    }

    /// Everything waiting for a thread, in QS_ bits.
    fn waiting(&mut self, thread: u32) -> u32 {
        let now = now();
        let paint = self.paint_owed(thread, null_mut()).is_some();
        let Some(q) = self.queue(thread) else { return 0 };
        let mut bits = if paint { QS_PAINT } else { 0 };
        if !q.posted.is_empty() || q.quit.is_some() { bits |= QS_POSTMESSAGE | QS_ALLPOSTMESSAGE; }
        if !q.sent.is_empty() || !q.errands.is_empty() { bits |= QS_SENDMESSAGE; }
        for m in q.input.iter() { bits |= kind_of(m); }
        for t in q.timers.iter_mut() {
            if t.due <= now {
                bits |= QS_TIMER;
                if !t.told {
                    t.told = true;
                    q.fresh |= QS_TIMER;
                }
            }
        }
        bits
    }
}

fn kind(message: u32) -> u32 {
    match message {
        0x00FF => QS_RAWINPUT,
        0x0100..=0x0109 => QS_KEY,
        0x00A0 | 0x0200 => QS_MOUSEMOVE,
        0x00A1..=0x00AD | 0x0201..=0x020E => QS_MOUSEBUTTON,
        _ => QS_POSTMESSAGE,
    }
}

/// The same for something in the input queue, which may still be as the
/// kernel told it.
fn kind_of(m: &Msg) -> u32 {
    match m.private {
        crate::events::RAW_KEY => QS_KEY,
        crate::events::RAW_POINTER if m.message == crate::events::MOVE as u32 => QS_MOUSEMOVE,
        crate::events::RAW_POINTER => QS_MOUSEBUTTON,
        ERRAND_RESIZE => QS_SENDMESSAGE,
        _ => kind(m.message),
    }
}

fn now() -> u64 {
    unsafe { GetTickCount64() }
}

fn wake(event: usize) {
    if event != 0 {
        unsafe { SetEvent(event as Handle) };
    }
}

/// The calling thread's queue, made the first time it is needed.
pub(crate) fn own() -> usize {
    let me = this_thread();
    if let Some(e) = with(|s| s.queue(me).map(|q| q.event)) {
        return e;
    }
    let event = unsafe { CreateEventW(null_mut(), 0, 0, core::ptr::null()) } as usize;
    with(|s| s.queues.push(alloc::boxed::Box::new(Queue {
        thread: me, event, posted: Default::default(), input: Default::default(), sent: Default::default(), errands: Vec::new(),
        answering: Vec::new(), quit: None, fresh: 0, timers: Vec::new(), next_timer: 0x7FFF, last_time: 0, last_point: (0, 0),
        active: 0, focus: 0, capture: 0, keys: [0; 256], cooked: [0; 256], alt_alone: false, click: (0, 0, 0, 0, 0), over: 0,
    })));
    event
}

/// The calling thread's queue, if it has one: for what focus.rs and
/// events.rs keep there.
pub(crate) fn state<R>(f: impl FnOnce(&mut Queue) -> R) -> Option<R> {
    let me = this_thread();
    with(|s| s.queue(me).map(f))
}

/// The window with the keyboard in the thread a window belongs to.
pub(crate) fn focus_of(window: Handle) -> Handle {
    with(|s| {
        let t = s.window(window)?.thread;
        s.queue(t).map(|q| q.focus as Handle)
    }).unwrap_or(null_mut())
}

/// Whether the pointer was in a window when this thread last had a
/// mouse message.
pub(crate) fn over(window: Handle) -> bool {
    state(|q| q.over == window as usize).unwrap_or(false)
}

/// The pointer left a top-level window altogether: its thread's next
/// mouse message finds the pointer coming in from outside.
pub(crate) fn left(top: Handle) {
    with(|s| {
        let Some(t) = s.window(top).map(|w| w.thread) else { return };
        if let Some(q) = s.queue(t) {
            q.over = 0;
        }
    });
}

/// The calling thread's keys as of the last input message it took.
pub(crate) fn keys<R>(f: impl FnOnce(&mut crate::keyboard::Keys) -> R) -> Option<R> {
    state(|q| f(&mut q.keys))
}

/// A thread has ended: whoever waits on it for an answer gets nought.
pub(crate) fn thread_ends(thread: u32) {
    let q = with(|s| {
        let i = s.queues.iter().position(|q| q.thread == thread)?;
        Some(s.queues.swap_remove(i))
    });
    if let Some(q) = q {
        for s in q.sent.iter().chain(q.answering.iter()) {
            s.state.store(ANSWERED, Ordering::Release);
            wake(s.wake);
        }
        unsafe { CloseHandle(q.event as Handle) };
    }
}

// ---- calling a procedure -----------------------------------------------

type Procedure = extern "win64" fn(Handle, u32, usize, isize) -> isize;

pub(crate) unsafe fn call_procedure(f: usize, h: Handle, m: u32, wp: usize, lp: isize) -> isize {
    let f: Procedure = unsafe { core::mem::transmute(f) };
    f(h, m, wp, lp)
}

/// Calls a window's procedure on this thread. `wide` says which width of
/// text the caller speaks; the messages that carry text are put into the
/// procedure's own.
pub(crate) unsafe fn call(h: Handle, m: u32, wp: usize, lp: isize, wide: bool) -> isize {
    let Some((f, own)) = with(|s| s.window(h).map(|w| (w.proc_, w.wide))) else { return 0 };
    unsafe { call_converted(f, own, h, m, wp, lp, wide) }
}

pub(crate) unsafe fn call_own(h: Handle, m: u32, wp: usize, lp: isize) -> isize {
    let Some(f) = with(|s| s.window(h).map(|w| w.proc_)) else { return 0 };
    unsafe { call_procedure(f, h, m, wp, lp) }
}

unsafe fn call_converted(f: usize, own: bool, h: Handle, m: u32, wp: usize, lp: isize, wide: bool) -> isize {
    unsafe {
        if own == wide || lp == 0 && m != wm::WM_GETTEXTLENGTH {
            return call_procedure(f, h, m, wp, lp);
        }
        match m {
            wm::WM_SETTEXT if own => {
                let mut t = wm::widened(lp as *const u8);
                t.push(0);
                call_procedure(f, h, m, wp, t.as_ptr() as isize)
            }
            wm::WM_SETTEXT => {
                let mut t = wm::narrowed(&wm::wide_at(lp as *const u16));
                t.push(0);
                call_procedure(f, h, m, wp, t.as_ptr() as isize)
            }
            wm::WM_GETTEXT if wp > 0 && wp <= 1 << 20 => {
                let room = wp as i32;
                if own {
                    let mut t = alloc::vec![0u16; wp];
                    call_procedure(f, h, m, wp, t.as_mut_ptr() as isize);
                    wm::put_narrow(&wm::wide_at(t.as_ptr()), lp as *mut u8, room) as isize
                } else {
                    let mut t = alloc::vec![0u8; wp * 2 + 1];
                    call_procedure(f, h, m, wp * 2, t.as_mut_ptr() as isize);
                    wm::put_wide(&wm::widened(t.as_ptr()), lp as *mut u16, room) as isize
                }
            }
            _ => call_procedure(f, h, m, wp, lp),
        }
    }
}

/// `CallWindowProc`: a procedure a program kept when it put its own in
/// front.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn CallWindowProcW(f: usize, h: Handle, m: u32, wp: usize, lp: isize) -> isize {
    if f == 0 { crate::DefWindowProcW(h, m, wp, lp) } else { unsafe { call_procedure(f, h, m, wp, lp) } }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn CallWindowProcA(f: usize, h: Handle, m: u32, wp: usize, lp: isize) -> isize {
    if f == 0 { crate::DefWindowProcA(h, m, wp, lp) } else { unsafe { call_procedure(f, h, m, wp, lp) } }
}

// ---- sending -----------------------------------------------------------

/// Makes the calls other threads have sent to this one's windows.
pub(crate) fn answer_sent() -> bool {
    let me = this_thread();
    let mut any = false;
    while let Some(c) = with(|s| {
        let q = s.queue(me)?;
        let c = q.sent.pop_front()?;
        if q.sent.is_empty() { q.fresh &= !QS_SENDMESSAGE; }
        q.answering.push(c.clone());
        Some(c)
    }) {
        any = true;
        // A callback coming home is a call to the sender's own function.
        let answer = match c.callback {
            Some((f, value, to)) if to == me => {
                let f: extern "win64" fn(Handle, u32, usize, isize) = unsafe { core::mem::transmute(f) };
                f(c.window as Handle, c.message, value, c.answer.load(Ordering::Acquire));
                0
            }
            _ => unsafe { call(c.window as Handle, c.message, c.wp, c.lp, c.wide) },
        };
        with(|s| if let Some(q) = s.queue(me) { q.answering.retain(|a| !Arc::ptr_eq(a, &c)); });
        finish(&c, answer);
    }
    any
}

fn finish(c: &Arc<Sent>, answer: isize) {
    if c.state.load(Ordering::Acquire) == ANSWERED {
        return;
    }
    c.answer.store(answer, Ordering::Release);
    c.state.store(ANSWERED, Ordering::Release);
    wake(c.wake);
    if let Some((f, value, to)) = c.callback {
        let home = Arc::new(Sent {
            window: c.window, message: c.message, wp: 0, lp: 0, wide: c.wide,
            state: AtomicU32::new(WAITING), answer: AtomicIsize::new(answer), wake: 0,
            callback: Some((f, value, to)),
        });
        if to != this_thread() {
            wake(with(|s| s.queue(to).map_or(0, |q| {
                q.sent.push_back(home);
                q.fresh |= QS_SENDMESSAGE;
                q.event
            })));
        }
    }
}

/// Puts a call on a window's thread. The thread's own window is not
/// for this. None when there is no such window or thread.
fn hand_over(h: Handle, m: u32, wp: usize, lp: isize, wide: bool, wake_me: usize, callback: Option<(usize, usize, u32)>) -> Option<Arc<Sent>> {
    let c = Arc::new(Sent {
        window: h as usize, message: m, wp, lp, wide, state: AtomicU32::new(WAITING),
        answer: AtomicIsize::new(0), wake: wake_me, callback,
    });
    let event = with(|s| {
        let to = s.window(h)?.thread;
        let q = s.queue(to)?;
        q.sent.push_back(c.clone());
        q.fresh |= QS_SENDMESSAGE;
        Some(q.event)
    })?;
    wake(event);
    Some(c)
}

fn thread_of(h: Handle) -> Option<u32> {
    with(|s| s.window(h).map(|w| w.thread))
}

const SMTO_BLOCK: u32 = 1;

/// Sends, and waits for the answer: at most `ms`, answering what is sent
/// to this thread meanwhile - which is what keeps two threads that send
/// to each other from standing still. The error when there is none.
fn send_waiting(h: Handle, m: u32, wp: usize, lp: isize, wide: bool, how: u32, ms: u32) -> Result<isize, u32> {
    let Some(to) = thread_of(h) else { return Err(crate::ERROR_INVALID_WINDOW_HANDLE) };
    if to == this_thread() {
        return Ok(unsafe { call(h, m, wp, lp, wide) });
    }
    let mine = own();
    let Some(c) = hand_over(h, m, wp, lp, wide, mine, None) else {
        return Err(crate::ERROR_INVALID_WINDOW_HANDLE);
    };
    let until = if ms == u32::MAX { u64::MAX } else { now() + ms as u64 };
    loop {
        if c.state.load(Ordering::Acquire) == ANSWERED {
            // The event may have been set for something else as well; what
            // that was is in the queue, and the next wait looks there
            // before it sleeps.
            return Ok(c.answer.load(Ordering::Acquire));
        }
        if how & SMTO_BLOCK == 0 && answer_sent() {
            continue;
        }
        let t = now();
        if t >= until {
            return Err(ERROR_TIMEOUT);
        }
        let ms = if until == u64::MAX { u32::MAX } else { (until - t) as u32 };
        unsafe { WaitForMultipleObjectsEx(1, &(mine as Handle), 0, ms, 0) };
    }
}

pub(crate) fn send(h: Handle, m: u32, wp: usize, lp: isize, wide: bool) -> isize {
    send_waiting(h, m, wp, lp, wide, 0, u32::MAX).unwrap_or_else(|code| {
        fail(code);
        0
    })
}

fn top_level() -> Vec<u32> {
    with(|s| s.all().filter(|w| w.style & wm::WS_CHILD == 0 && !w.message_only).map(|w| w.handle).collect())
}

fn dialogs(h: Handle) -> bool {
    crate::dialog::control_index(h).is_some() || crate::dialog::dialog_of_window(h).is_some()
}

fn send_any(h: Handle, m: u32, wp: usize, lp: isize, wide: bool, how: u32, ms: u32) -> Result<isize, u32> {
    if h as usize == HWND_BROADCAST {
        for w in top_level() {
            if !dialogs(as_handle(w)) {
                let _ = send_waiting(as_handle(w), m, wp, lp, wide, how, ms);
            }
        }
        return Ok(1);
    }
    // A control, or a dialog's own window, has no procedure of the
    // program's: the dialog manager answers for them, in its own thread.
    if dialogs(h) {
        return Ok(unsafe {
            if wide { crate::dialog::send_wide(h, m, wp, lp) } else { crate::dialog::send(h, m, wp, lp) }
        });
    }
    send_waiting(h, m, wp, lp, wide, how, ms)
}

fn send_plain(h: Handle, m: u32, wp: usize, lp: isize, wide: bool) -> isize {
    send_any(h, m, wp, lp, wide, 0, u32::MAX).unwrap_or_else(|code| {
        fail(code);
        0
    })
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn SendMessageW(h: Handle, m: u32, wp: usize, lp: isize) -> isize { send_plain(h, m, wp, lp, true) }
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn SendMessageA(h: Handle, m: u32, wp: usize, lp: isize) -> isize { send_plain(h, m, wp, lp, false) }

unsafe fn send_timeout(h: Handle, m: u32, wp: usize, lp: isize, how: u32, ms: u32, out: *mut usize, wide: bool) -> isize {
    match send_any(h, m, wp, lp, wide, how, ms) {
        Ok(v) => {
            if !out.is_null() {
                let v = if h as usize == HWND_BROADCAST { 0 } else { v as usize };
                unsafe { out.write_unaligned(v) };
            }
            1
        }
        Err(code) => {
            fail(code);
            0
        }
    }
}

/// A send that gives up after a time. The procedure still gets the
/// message when its thread comes to it, as on Windows.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn SendMessageTimeoutW(h: Handle, m: u32, wp: usize, lp: isize, how: u32, ms: u32, out: *mut usize) -> isize { unsafe { send_timeout(h, m, wp, lp, how, ms, out, true) } }
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn SendMessageTimeoutA(h: Handle, m: u32, wp: usize, lp: isize, how: u32, ms: u32, out: *mut usize) -> isize { unsafe { send_timeout(h, m, wp, lp, how, ms, out, false) } }

/// A send nobody waits for: made at once for this thread's own window,
/// ahead of what is posted for another's.
fn notify(h: Handle, m: u32, wp: usize, lp: isize, wide: bool) -> i32 {
    match thread_of(h) {
        None if dialogs(h) => { send_plain(h, m, wp, lp, wide); 1 }
        None => {
            fail(crate::ERROR_INVALID_WINDOW_HANDLE);
            0
        }
        Some(t) if t == this_thread() => { send_plain(h, m, wp, lp, wide); 1 }
        Some(_) => hand_over(h, m, wp, lp, wide, 0, None).is_some() as i32,
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn SendNotifyMessageW(h: Handle, m: u32, wp: usize, lp: isize) -> i32 { notify(h, m, wp, lp, true) }
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn SendNotifyMessageA(h: Handle, m: u32, wp: usize, lp: isize) -> i32 { notify(h, m, wp, lp, false) }

fn send_callback(h: Handle, m: u32, wp: usize, lp: isize, f: usize, value: usize, wide: bool) -> i32 {
    own();
    match thread_of(h) {
        None => {
            fail(crate::ERROR_INVALID_WINDOW_HANDLE);
            0
        }
        Some(t) if t == this_thread() => {
            let r = send_plain(h, m, wp, lp, wide);
            if f != 0 {
                let f: extern "win64" fn(Handle, u32, usize, isize) = unsafe { core::mem::transmute(f) };
                f(h, m, value, r);
            }
            1
        }
        Some(_) => hand_over(h, m, wp, lp, wide, 0, (f != 0).then(|| (f, value, this_thread()))).is_some() as i32,
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn SendMessageCallbackW(h: Handle, m: u32, wp: usize, lp: isize, f: usize, v: usize) -> i32 { send_callback(h, m, wp, lp, f, v, true) }
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn SendMessageCallbackA(h: Handle, m: u32, wp: usize, lp: isize, f: usize, v: usize) -> i32 { send_callback(h, m, wp, lp, f, v, false) }

fn answering() -> Option<Arc<Sent>> {
    let me = this_thread();
    with(|s| s.queue(me)?.answering.last().cloned())
}

/// Whether the procedure running was called for another thread.
#[unsafe(no_mangle)]
pub extern "win64" fn InSendMessage() -> i32 {
    answering().is_some() as i32
}

/// The same with more said: ISMEX_SEND 1, ISMEX_NOTIFY 2, ISMEX_CALLBACK
/// 4, and ISMEX_REPLIED 8.
#[unsafe(no_mangle)]
pub extern "win64" fn InSendMessageEx(_reserved: Handle) -> u32 {
    answering().map_or(0, |c| {
        let how = if c.callback.is_some() { 4 } else if c.wake == 0 { 2 } else { 1 };
        how | if c.state.load(Ordering::Acquire) == ANSWERED { 8 } else { 0 }
    })
}

/// Answers the call being made and lets its sender go on, while the
/// procedure finishes at its own pace.
#[unsafe(no_mangle)]
pub extern "win64" fn ReplyMessage(answer: isize) -> i32 {
    match answering() {
        Some(c) => {
            finish(&c, answer);
            1
        }
        None => 0,
    }
}

// ---- posting -----------------------------------------------------------

/// Gives a thread an errand. One without a queue never looks for messages,
/// and it is not done.
pub(crate) fn errand(thread: u32, f: Errand, data: usize) {
    let event = with(|s| s.queue(thread).map(|q| {
        q.errands.push((f, data));
        q.fresh |= QS_SENDMESSAGE;
        q.event
    }));
    wake(event.unwrap_or(0));
}

fn run_errands() {
    let me = this_thread();
    loop {
        let next = with(|s| s.queue(me).and_then(|q| if q.errands.is_empty() { None } else { Some(q.errands.remove(0)) }));
        let Some((f, data)) = next else { return };
        unsafe { f(data) };
    }
}

fn msg(window: Handle, message: u32, wp: usize, lp: isize) -> Msg {
    let (x, y) = crate::events::pointer_at();
    Msg { window, message, wparam: wp, lparam: lp, time: now() as u32, x, y, private: 0 }
}

/// Posts a message, for this library's own use.
pub(crate) fn post(h: Handle, m: u32, wp: usize, lp: isize) -> bool {
    post_message(h, m, wp, lp) != 0
}

/// The user gave a window's pane a size: its thread takes it for the
/// window when it comes to it, with `SetWindowPos`'s messages.
pub(crate) fn resize_asked(window: Handle, w: i32, h: i32) {
    let mut m = msg(window, 0, w as usize, h as isize);
    m.private = ERRAND_RESIZE;
    input(m);
}

fn post_message(h: Handle, m: u32, wp: usize, lp: isize) -> i32 {
    if h as usize == HWND_BROADCAST {
        for w in top_level() {
            post_message(as_handle(w), m, wp, lp);
        }
        return 1;
    }
    if h.is_null() {
        own();
        return post_thread(this_thread(), m, wp, lp);
    }
    // A control's messages are its dialog's thread's, and it is not in
    // the table; the dialog manager's thread is this one.
    let control = crate::dialog::control_index(h).is_some();
    if control {
        own();
    }
    let m = msg(h, m, wp, lp);
    let r = with(|s| {
        let to = if control { this_thread() } else { s.window(h).ok_or(crate::ERROR_INVALID_WINDOW_HANDLE)?.thread };
        let q = s.queue(to).ok_or(crate::ERROR_INVALID_WINDOW_HANDLE)?;
        add_posted(q, m)
    });
    answer_post(r)
}

fn add_posted(q: &mut Queue, m: Msg) -> Result<usize, u32> {
    if q.posted.len() >= POSTED_MAX {
        return Err(ERROR_NOT_ENOUGH_QUOTA);
    }
    q.posted.push_back(m);
    q.fresh |= QS_POSTMESSAGE | QS_ALLPOSTMESSAGE;
    Ok(q.event)
}

fn answer_post(r: Result<usize, u32>) -> i32 {
    match r {
        Ok(event) => {
            wake(event);
            1
        }
        Err(code) => {
            fail(code);
            0
        }
    }
}

/// A message for a thread rather than a window. A thread that has never
/// used windows has no queue to put it in.
fn post_thread(thread: u32, m: u32, wp: usize, lp: isize) -> i32 {
    let m = msg(null_mut(), m, wp, lp);
    if thread == this_thread() {
        own();
    }
    answer_post(with(|s| add_posted(s.queue(thread).ok_or(ERROR_INVALID_THREAD_ID)?, m)))
}

#[unsafe(no_mangle)]
pub extern "win64" fn PostMessageW(h: Handle, m: u32, wp: usize, lp: isize) -> i32 { post_message(h, m, wp, lp) }
#[unsafe(no_mangle)]
pub extern "win64" fn PostMessageA(h: Handle, m: u32, wp: usize, lp: isize) -> i32 { post_message(h, m, wp, lp) }
#[unsafe(no_mangle)]
pub extern "win64" fn PostThreadMessageW(t: u32, m: u32, wp: usize, lp: isize) -> i32 { post_thread(t, m, wp, lp) }
#[unsafe(no_mangle)]
pub extern "win64" fn PostThreadMessageA(t: u32, m: u32, wp: usize, lp: isize) -> i32 { post_thread(t, m, wp, lp) }

/// The thread's loop is to end, once what is posted has been read.
#[unsafe(no_mangle)]
pub extern "win64" fn PostQuitMessage(code: i32) {
    crate::say(&[b"quit posted with code "], &[code as i64]);
    own();
    let me = this_thread();
    with(|s| if let Some(q) = s.queue(me) {
        q.quit = Some(code);
        q.fresh |= QS_POSTMESSAGE | QS_ALLPOSTMESSAGE;
    });
}

/// Something the user did, for the thread of the window it was done to -
/// or this one, when it was done to none.
pub(crate) fn input(mut m: Msg) {
    let mine = this_thread();
    if m.time == 0 {
        m.time = now() as u32;
    }
    own();
    let event = with(|s| {
        let to = s.window(m.window).map_or(mine, |w| w.thread);
        let to = if s.queue(to).is_some() { to } else { mine };
        let Some(q) = s.queue(to) else { return 0 };
        q.fresh |= kind_of(&m);
        // A pointer that moved twice before anybody looked is where it is
        // now.
        if m.private == crate::events::RAW_POINTER && m.message == crate::events::MOVE as u32 {
            if let Some(last) = q.input.back_mut()
                .filter(|l| l.private == m.private && l.message == m.message && l.window == m.window)
            {
                *last = m;
                return q.event;
            }
        }
        // A program that stops reading must not make this grow for ever.
        if q.input.len() < 1024 {
            q.input.push_back(m);
        }
        if to == mine { 0 } else { q.event }
    });
    wake(event);
}

pub(crate) fn post_input(window: Handle, message: u32, wp: usize, lp: isize) -> bool {
    input(msg(window, message, wp, lp));
    true
}

/// This thread's waiting input, for the calls that read raw input in
/// one go.
pub(crate) fn peek_input_where(want: impl Fn(&Msg) -> bool) -> Option<Msg> {
    let me = this_thread();
    with(|s| s.queue(me)?.input.iter().find(|m| want(m)).copied())
}

pub(crate) fn take_input_where(want: impl Fn(&Msg) -> bool) -> Option<Msg> {
    let me = this_thread();
    with(|s| {
        let q = s.queue(me)?;
        let i = q.input.iter().position(|m| want(m))?;
        q.input.remove(i)
    })
}

/// Brings in what the kernel has for this process: what the keyboard and
/// the pointer did and what the desktop asked (events.rs), and what a
/// socket has to say. By a thread with a window that could be the one
/// meant; each goes to its window's thread.
fn collect() {
    // Low-level hooks this thread installed that are owed events another
    // thread took in.
    crate::hooks::run_pending();
    let me = this_thread();
    let (any, on_glass) = with(|s| {
        s.all().filter(|w| w.thread == me).fold((false, false), |(_, g), w| (true, g | w.glass.is_some()))
    });
    if !any {
        return;
    }
    if on_glass {
        crate::events::collect();
    }
    // The answer to a name the program asked Winsock to look up: the
    // window and message it gave.
    for _ in 0..64 {
        let mut event = [0u64; 4];
        if unsafe { crate::muninn_net_event(event.as_mut_ptr()) } == 0 {
            break;
        }
        post_message(event[0] as usize as Handle, event[1] as u32, event[2] as usize, event[3] as isize);
    }
}

// ---- taking ------------------------------------------------------------

const PM_REMOVE: u32 = 1;

/// Which windows' messages are asked for: all, those that are no
/// window's, or one window's and its children's.
fn wanted(s: &mut State, only: Handle, m: &Msg) -> bool {
    match only as isize {
        0 => true,
        -1 | 0xFFFF_FFFF => m.window.is_null(),
        _ => m.window == only || s.is_child(only, m.window),
    }
}

/// One thing taken from this thread's queue, or looked at. `kinds` is
/// QS_ bits; `first..=last` the messages asked for, 0 and 0 being all.
/// Input still as the kernel told it comes out as it is - and out of the
/// queue, whether taking or looking - for `next` to make the message.
fn pick(only: Handle, first: u32, last: u32, kinds: u32, take: bool) -> Option<Msg> {
    let me = this_thread();
    let in_range = |m: u32| first == 0 && last == 0 || (first..=last).contains(&m);
    with(|s| {
        s.waiting(me);
        let mut found = None;
        if kinds & (QS_POSTMESSAGE | QS_ALLPOSTMESSAGE) != 0 {
            let n = s.queue(me)?.posted.len();
            for i in 0..n {
                let m = s.queue(me)?.posted[i];
                if in_range(m.message) && wanted(s, only, &m) {
                    if take { s.queue(me)?.posted.remove(i); }
                    found = Some(m);
                    break;
                }
            }
            // A quit is given whatever was asked for.
            if found.is_none() {
                if let Some(code) = s.queue(me)?.quit {
                    if take { s.queue(me)?.quit = None; }
                    found = Some(msg(null_mut(), WM_QUIT, code as usize, 0));
                }
            }
        }
        if found.is_none() && kinds & QS_INPUT != 0 {
            let n = s.queue(me)?.input.len();
            for i in 0..n {
                let m = s.queue(me)?.input[i];
                let errand = m.private != 0;
                let raw = m.private == crate::events::RAW_KEY || m.private == crate::events::RAW_POINTER;
                if raw && !crate::events::could_be(&m, first, last) {
                    continue;
                }
                if errand || in_range(m.message) && wanted(s, only, &m) {
                    if take || errand { s.queue(me)?.input.remove(i); }
                    found = Some(m);
                    break;
                }
            }
        }
        if found.is_none() && kinds & QS_PAINT != 0 && in_range(crate::WM_PAINT) && only as isize != -1 {
            if let Some(h) = s.paint_owed(me, only) {
                found = Some(msg(as_handle(h), crate::WM_PAINT, 0, 0));
            }
        }
        if found.is_none() && kinds & QS_TIMER != 0 && in_range(crate::WM_TIMER) {
            let t = now();
            let n = s.queue(me)?.timers.len();
            // The one that has been due longest.
            let mut best: Option<(u64, usize)> = None;
            for i in 0..n {
                let (due, w) = { let v = &s.queue(me)?.timers[i]; (v.due, v.window) };
                let m = msg(as_handle(w), crate::WM_TIMER, 0, 0);
                if due <= t && best.is_none_or(|b| due < b.0) && wanted(s, only, &m) {
                    best = Some((due, i));
                }
            }
            if let Some((_, i)) = best {
                let v = &mut s.queue(me)?.timers[i];
                found = Some(msg(as_handle(v.window), crate::WM_TIMER, v.id, v.proc_ as isize));
                if take {
                    // Once however late: the next is a whole period on.
                    v.due = t + v.ms as u64;
                    v.told = false;
                }
            }
        }
        let q = s.queue(me)?;
        q.fresh &= !kinds;
        if let Some(m) = found.filter(|m| take && m.private == 0) {
            q.last_time = m.time;
            q.last_point = (m.x, m.y);
            crate::events::taken(&mut q.keys, &m);
        }
        found
    })
}

/// What `PeekMessage` and `GetMessage` both do: answer what has been
/// sent, bring in input, and take or show the next message asked for.
fn next(only: Handle, first: u32, last: u32, kinds: u32, take: bool) -> Option<Msg> {
    own();
    crate::draw::drawn_so_far();
    loop {
        if kinds & QS_SENDMESSAGE != 0 {
            answer_sent();
            run_errands();
        }
        collect();
        // Dialogs paint themselves; their windows have no procedure to
        // offer WM_PAINT to.
        crate::dialog::repaint_dirty();
        let m = pick(only, first, last, kinds, take)?;
        if m.private == ERRAND_RESIZE {
            unsafe { crate::resize_window(m.window, m.wparam as i32, m.lparam as i32) };
            continue;
        }
        if m.private != 0 {
            // Made the message it is, and put back at the head of the
            // queue: it may not be for the window asked about, and is
            // then still the next thing the thread has.
            if let Some(made) = unsafe { crate::events::cook(m) } {
                let me = this_thread();
                with(|s| if let Some(q) = s.queue(me) { q.input.push_front(made) });
            }
            continue;
        }
        return Some(m);
    }
}

/// The thread's next message, taken, if there is one: for a loop of this
/// library's own.
pub(crate) fn take() -> Option<Msg> {
    next(null_mut(), 0, 0, u32::MAX, true)
}

unsafe fn peek(into: *mut Msg, only: Handle, first: u32, last: u32, how: u32) -> i32 {
    if into.is_null() {
        return 0;
    }
    if !only.is_null() && only as isize != -1 && wm::IsWindow(only) == 0 {
        fail(crate::ERROR_INVALID_WINDOW_HANDLE);
        return 0;
    }
    let kinds = match how >> 16 { 0 => u32::MAX, k => k };
    match next(only, first, last, kinds, how & PM_REMOVE != 0) {
        Some(mut m) => {
            crate::hooks::got_message(&mut m, how & PM_REMOVE != 0);
            unsafe { into.write_unaligned(m) };
            1
        }
        None => {
            // A loop that only polls gives up its turn when there is
            // nothing for it.
            unsafe { SwitchToThread() };
            0
        }
    }
}

unsafe fn get(into: *mut Msg, only: Handle, first: u32, last: u32) -> i32 {
    if into.is_null() {
        fail(crate::ERROR_INVALID_PARAMETER);
        return -1;
    }
    loop {
        if !only.is_null() && only as isize != -1 && wm::IsWindow(only) == 0 {
            fail(crate::ERROR_INVALID_WINDOW_HANDLE);
            return -1;
        }
        if let Some(mut m) = next(only, first, last, u32::MAX, true) {
            crate::hooks::got_message(&mut m, true);
            unsafe { into.write_unaligned(m) };
            return (m.message != WM_QUIT) as i32;
        }
        sleep(&[], u64::MAX, false);
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn PeekMessageW(m: *mut Msg, h: Handle, a: u32, b: u32, how: u32) -> i32 { unsafe { peek(m, h, a, b, how) } }
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn PeekMessageA(m: *mut Msg, h: Handle, a: u32, b: u32, how: u32) -> i32 { unsafe { peek(m, h, a, b, how) } }
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetMessageW(m: *mut Msg, h: Handle, a: u32, b: u32) -> i32 { unsafe { get(m, h, a, b) } }
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetMessageA(m: *mut Msg, h: Handle, a: u32, b: u32) -> i32 { unsafe { get(m, h, a, b) } }

unsafe fn dispatch(m: *const Msg, wide: bool) -> isize {
    unsafe {
        if m.is_null() {
            return 0;
        }
        let m = m.read_unaligned();
        // A timer with a procedure of its own is called from here, as
        // Windows calls it, rather than offered to the window.
        if m.message == crate::WM_TIMER && m.lparam != 0 {
            let f: extern "win64" fn(Handle, u32, usize, u32) = core::mem::transmute(m.lparam);
            f(m.window, crate::WM_TIMER, m.wparam, now() as u32);
            return 0;
        }
        // A dialog's window has no procedure of the program's: a program
        // that dispatches to a modeless dialog without asking
        // IsDialogMessage first still gets its clicks and keys handled.
        if crate::dialog::dialog_of_window(m.window).is_some() {
            crate::dialog::IsDialogMessageA(m.window, &m);
            return 0;
        }
        call(m.window, m.message, m.wparam, m.lparam, wide)
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn DispatchMessageW(m: *const Msg) -> isize { unsafe { dispatch(m, true) } }
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn DispatchMessageA(m: *const Msg) -> isize { unsafe { dispatch(m, false) } }

/// Where the pointer was, on the screen, when the message last taken was
/// made: x in the low sixteen bits and y in the next.
#[unsafe(no_mangle)]
pub extern "win64" fn GetMessagePos() -> u32 {
    let me = this_thread();
    let (x, y) = with(|s| s.queue(me).map_or((0, 0), |q| q.last_point));
    (x as u16 as u32) | (y as u16 as u32) << 16
}

/// When the message last taken was made.
#[unsafe(no_mangle)]
pub extern "win64" fn GetMessageTime() -> i32 {
    let me = this_thread();
    with(|s| s.queue(me).map_or(0, |q| q.last_time)) as i32
}

/// What is waiting, in the high half, and what has come since the last
/// look, in the low - and that is a look.
#[unsafe(no_mangle)]
pub extern "win64" fn GetQueueStatus(which: u32) -> u32 {
    own();
    collect();
    let me = this_thread();
    with(|s| {
        let there = s.waiting(me) & which;
        let Some(q) = s.queue(me) else { return 0 };
        let fresh = q.fresh & there;
        q.fresh &= !which;
        there << 16 | fresh & 0xFFFF
    })
}

/// Whether the user has done something this thread has not read.
#[unsafe(no_mangle)]
pub extern "win64" fn GetInputState() -> i32 {
    own();
    collect();
    let me = this_thread();
    (with(|s| s.waiting(me)) & (QS_KEY | QS_MOUSEBUTTON) != 0) as i32
}

// ---- waiting -----------------------------------------------------------

/// Sleeps until this thread's queue is given something, one of the
/// handles is ready, a timer is due, or a time comes. What the wait
/// answered, for the handles: a number under their count is one of them.
fn sleep(handles: &[Handle], until: u64, alertable: bool) -> u32 {
    let event = own();
    let me = this_thread();
    let (due, look) = with(|s| {
        let look = s.all().filter(|w| w.thread == me).map(|w| if w.glass.is_some() { 1 } else { 4 }).min();
        (s.queue(me).and_then(|q| q.timers.iter().map(|t| t.due).min()), look)
    });
    let t = now();
    let mut ms = until.saturating_sub(t);
    if let Some(d) = due {
        ms = ms.min(d.saturating_sub(t).max(1));
    }
    if let Some(l) = look {
        ms = ms.min(l);
    }
    let mut all = [null_mut(); 64];
    all[0] = event as Handle;
    let n = handles.len().min(63);
    all[1..=n].copy_from_slice(&handles[..n]);
    let ms = ms.min(u32::MAX as u64) as u32;
    let r = unsafe { WaitForMultipleObjectsEx(n as u32 + 1, all.as_ptr(), 0, ms, alertable as i32) };
    match r {
        0 | 0x102 => u32::MAX - 1,
        r if (1..=n as u32).contains(&r) => r - 1,
        r if (0x80..=0x80 + n as u32).contains(&r) => r.saturating_sub(1).max(0x80),
        r => r,
    }
}

/// `MsgWaitForMultipleObjectsEx`: one of the handles (or all, and a
/// message, with MWMO_WAITALL), or something in the queue of a kind in
/// `mask` that has come since the program last looked - or, with
/// MWMO_INPUTAVAILABLE, that is there at all - or, with MWMO_ALERTABLE,
/// an APC.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn MsgWaitForMultipleObjectsEx(count: u32, handles: *const Handle, ms: u32, mask: u32, flags: u32) -> u32 {
    const WAITALL: u32 = 1;
    const ALERTABLE: u32 = 2;
    const INPUTAVAILABLE: u32 = 4;
    const WAIT_TIMEOUT: u32 = 0x102;
    const WAIT_IO_COMPLETION: u32 = 0xC0;
    if count > 63 || count > 0 && handles.is_null() {
        fail(crate::ERROR_INVALID_PARAMETER);
        return u32::MAX;
    }
    let list = if count == 0 { &[] } else { unsafe { core::slice::from_raw_parts(handles, count as usize) } };
    let all = flags & WAITALL != 0 && count > 0;
    let alertable = flags & ALERTABLE != 0;
    let until = if ms == u32::MAX { u64::MAX } else { now() + ms as u64 };
    own();
    crate::draw::drawn_so_far();
    let me = this_thread();
    loop {
        if count > 0 && !all {
            let r = unsafe { WaitForMultipleObjectsEx(count, handles, 0, 0, alertable as i32) };
            if r != WAIT_TIMEOUT {
                return r;
            }
        }
        collect();
        let here = with(|s| {
            let there = s.waiting(me);
            let fresh = s.queue(me).map_or(0, |q| q.fresh);
            (if flags & INPUTAVAILABLE != 0 { there } else { there & fresh }) & mask != 0
        });
        if here {
            if !all {
                return count;
            }
            let r = unsafe { WaitForMultipleObjectsEx(count, handles, 1, 0, alertable as i32) };
            if r != WAIT_TIMEOUT {
                return r;
            }
        }
        if now() >= until {
            return WAIT_TIMEOUT;
        }
        let r = if all { sleep(&[], until.min(now() + 1), alertable) } else { sleep(list, until, alertable) };
        if r < count || r == WAIT_IO_COMPLETION || r == u32::MAX || (0x80..0x80 + count).contains(&r) {
            return r;
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn MsgWaitForMultipleObjects(count: u32, handles: *const Handle, all: i32, ms: u32, mask: u32) -> u32 {
    unsafe { MsgWaitForMultipleObjectsEx(count, handles, ms, mask, (all != 0) as u32) }
}

#[unsafe(no_mangle)]
pub extern "win64" fn WaitMessage() -> i32 {
    unsafe { MsgWaitForMultipleObjectsEx(0, core::ptr::null(), u32::MAX, 0x4FF, 0) };
    1
}

// ---- timers ------------------------------------------------------------

/// Starts a timer, or starts one again. A window's timer keeps the number
/// it was given; one of no window gets a number of its own, unless it
/// names one that is running.
#[unsafe(no_mangle)]
pub extern "win64" fn SetTimer(window: Handle, id: usize, ms: u32, proc_: usize) -> usize {
    own();
    let me = this_thread();
    let ms = ms.clamp(10, 0x7FFF_FFFF);
    let r = with(|s| {
        let (w, thread) = if window.is_null() { (0, me) } else {
            let v = s.window(window).ok_or(crate::ERROR_INVALID_WINDOW_HANDLE)?;
            (v.handle, v.thread)
        };
        if thread != me {
            return Err(wm::ERROR_ACCESS_DENIED);
        }
        let q = s.queue(me).ok_or(crate::ERROR_INVALID_PARAMETER)?;
        let due = now() + ms as u64;
        if let Some(t) = q.timers.iter_mut().find(|t| t.window == w && t.id == id) {
            *t = Timer { window: w, id, ms, due, proc_, told: false };
            return Ok(if w == 0 { id } else { id.max(1) });
        }
        let id = if w != 0 { id } else {
            // Counting down, and past any still in use.
            loop {
                q.next_timer = if q.next_timer <= 1 { 0x7FFF } else { q.next_timer - 1 };
                if !q.timers.iter().any(|t| t.window == 0 && t.id == q.next_timer) {
                    break q.next_timer;
                }
            }
        };
        q.timers.push(Timer { window: w, id, ms, due, proc_, told: false });
        Ok(id.max(1))
    });
    r.unwrap_or_else(|code| {
        fail(code);
        0
    })
}

/// `SetCoalescableTimer`: how late it may be is a permission, and it is
/// not used.
#[unsafe(no_mangle)]
pub extern "win64" fn SetCoalescableTimer(window: Handle, id: usize, ms: u32, proc_: usize, _late: u32) -> usize {
    SetTimer(window, id, ms, proc_)
}

#[unsafe(no_mangle)]
pub extern "win64" fn KillTimer(window: Handle, id: usize) -> i32 {
    let me = this_thread();
    let w = window as usize as u32;
    let gone = with(|s| {
        let Some(q) = s.queue(me) else { return false };
        let n = q.timers.len();
        q.timers.retain(|t| !(t.window == w && t.id == id));
        q.timers.len() != n
    });
    if !gone { fail(crate::ERROR_INVALID_PARAMETER) }
    gone as i32
}
