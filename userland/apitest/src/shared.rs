//! Events, semaphores and mutexes with a name, with fewer rights, left
//! behind by a thread that ended, and in the hands of two programs at once.
//!
//! Every expectation holds on Windows, where this was run to check it.

use crate::family::{is, start, Handle, How, Made, Security, Words, CREATE_NO_WINDOW, GOES};
use crate::{check, check_val, last_error, section, set_last_error, w};
use core::ffi::c_void;
use core::ptr::{null, null_mut};

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn CloseHandle(h: Handle) -> i32;
    fn CreateEventW(security: *const Security, manual: i32, set: i32, name: *const u16) -> Handle;
    fn CreateEventExW(security: *const Security, name: *const u16, flags: u32, access: u32) -> Handle;
    fn CreateSemaphoreW(security: *const Security, first: i32, most: i32, name: *const u16) -> Handle;
    fn CreateSemaphoreExW(security: *const Security, first: i32, most: i32, name: *const u16, flags: u32, access: u32) -> Handle;
    fn CreateMutexW(security: *const Security, owned: i32, name: *const u16) -> Handle;
    fn CreateMutexExW(security: *const Security, name: *const u16, flags: u32, access: u32) -> Handle;
    fn CreateFileMappingW(file: Handle, security: *const Security, protect: u32, high: u32, low: u32, name: *const u16) -> Handle;
    fn OpenFileMappingW(access: u32, inherit: i32, name: *const u16) -> Handle;
    fn CreateThread(security: *const c_void, stack: usize, f: unsafe extern "system" fn(usize) -> u32, a: usize, flags: u32, id: *mut u32) -> Handle;
    fn DuplicateHandle(from: Handle, h: Handle, to: Handle, made: *mut Handle, access: u32, inherit: i32, options: u32) -> i32;
    fn ExitProcess(code: u32) -> !;
    fn GetCurrentProcess() -> Handle;
    fn GetTickCount64() -> u64;
    fn GetHandleInformation(h: Handle, flags: *mut u32) -> i32;
    fn OpenEventW(access: u32, inherit: i32, name: *const u16) -> Handle;
    fn OpenMutexW(access: u32, inherit: i32, name: *const u16) -> Handle;
    fn OpenSemaphoreW(access: u32, inherit: i32, name: *const u16) -> Handle;
    fn ReleaseMutex(h: Handle) -> i32;
    fn ReleaseSemaphore(h: Handle, n: i32, before: *mut i32) -> i32;
    fn ResetEvent(h: Handle) -> i32;
    fn ResumeThread(h: Handle) -> u32;
    fn SetEvent(h: Handle) -> i32;
    fn SetHandleInformation(h: Handle, mask: u32, flags: u32) -> i32;
    fn Sleep(ms: u32);
    fn SuspendThread(h: Handle) -> u32;
    fn TerminateProcess(h: Handle, code: u32) -> i32;
    fn TerminateThread(h: Handle, code: u32) -> i32;
    fn WaitForMultipleObjects(n: u32, h: *const Handle, all: i32, ms: u32) -> u32;
    fn WaitForSingleObject(h: Handle, ms: u32) -> u32;
}

const TIMEOUT: u32 = 0x102;
const FAILED: u32 = 0xFFFF_FFFF;
const ABANDONED: u32 = 0x80;
const SYNCHRONIZE: u32 = 0x0010_0000;
const MODIFY: u32 = 2;
const ALL: u32 = 0x001F_0003;
const SAME: u32 = 2;
const CLOSE: u32 = 1;

/// The answer of a call that says yes or no, or the error above 1000.
fn answer(ok: i32) -> u64 {
    if ok != 0 { 1 } else { 1000 + last_error() as u64 }
}

/// A wait's, or the error above 1000 where it says that it failed.
unsafe fn waited(h: Handle, ms: u32) -> u64 {
    match unsafe { WaitForSingleObject(h, ms) } {
        FAILED => 1000 + last_error() as u64,
        answer => answer as u64,
    }
}

/// What a call that makes or opens one left: the error, above 1000 where
/// there is no handle. That is closed.
fn made(h: Handle) -> u64 {
    let error = last_error() as u64;
    if h.is_null() {
        return 1000 + error;
    }
    unsafe { CloseHandle(h) };
    error
}

/// What a handle is found to be: 0x100 and its flags, or the error.
fn flags(h: Handle) -> u64 {
    let mut flags = 0;
    if unsafe { GetHandleInformation(h, &mut flags) } != 0 { 0x100 | flags as u64 } else { last_error() as u64 }
}

fn event(name: *const u16) -> Handle {
    set_last_error(777);
    unsafe { CreateEventW(null(), 0, 0, name) }
}

unsafe fn names() {
    unsafe {
        let name = w!("apitestShared.a");
        let first = event(name.as_ptr());
        check_val(last_error() == 0, b"a new name: no error", last_error() as u64);
        let e = made(event(name.as_ptr()));
        check_val(e == 183, b"the same again: the one there is, and ERROR_ALREADY_EXISTS", e);
        let e = made(event(w!("Local\\apitestShared.a").as_ptr()));
        check_val(e == 183, b"Local\\ is where a name goes anyway", e);
        let e = made(event(w!("Global\\apitestShared.a").as_ptr()));
        check_val(e == 0, b"and Global\\ is somewhere else", e);
        let e = made(event(w!("apitestShared.A").as_ptr()));
        check_val(e == 0, b"another case is another name", e);
        let e = made(event(w!("apitestShared\\a").as_ptr()));
        check_val(e == 1003, b"a backslash in one: ERROR_PATH_NOT_FOUND", e);
        let mut long = [b'n' as u16; 700];
        long[699] = 0;
        let e = made(event(long.as_ptr()));
        check_val(e == 0, b"a long one is no matter", e);
        let odd = [made(event(w!("Local\\").as_ptr())), made(event(w!("\\apitestShared").as_ptr())), made(event(w!("apitestShared\\").as_ptr()))];
        check_val(odd == [1123, 1161, 1003], b"no name after the prefix, or a backslash at either end", odd[0] << 32 | odd[1] << 16 | odd[2]);
        set_last_error(777);
        let s = made(CreateSemaphoreW(null(), 0, 1, name.as_ptr()));
        set_last_error(777);
        let m = made(CreateMutexW(null(), 0, name.as_ptr()));
        set_last_error(777);
        let f = made(CreateFileMappingW(-1isize as Handle, null(), 4, 0, 4096, name.as_ptr()));
        check_val((s, m, f) == (1006, 1006, 1006), b"another kind's name: ERROR_INVALID_HANDLE", s << 32 | m << 16 | f);
        set_last_error(777);
        let m = made(OpenMutexW(ALL, 0, name.as_ptr()));
        set_last_error(777);
        let f = made(OpenFileMappingW(4, 0, name.as_ptr()));
        check_val((m, f) == (1006, 1006), b"opened as another kind the same", m << 32 | f);
        let map = CreateFileMappingW(-1isize as Handle, null(), 4, 0, 4096, w!("apitestShared.m").as_ptr());
        let e = made(event(w!("apitestShared.m").as_ptr()));
        check_val(e == 1006, b"nor a section's name for an event", e);
        CloseHandle(map);

        let other = OpenEventW(ALL, 1, name.as_ptr());
        check_val(flags(other) == 0x101, b"opened for a child as well", flags(other));
        CloseHandle(first);
        SetEvent(other);
        check(WaitForSingleObject(other, 0) == 0, b"it is there for as long as a handle is");
        CloseHandle(other);
        set_last_error(777);
        let e = made(OpenEventW(ALL, 0, name.as_ptr()));
        check_val(e == 1002, b"and then ERROR_FILE_NOT_FOUND", e);

        let s = CreateSemaphoreW(null(), 1, 2, name.as_ptr());
        let t = CreateSemaphoreW(null(), 5, 9, name.as_ptr());
        let mut before = -1;
        let one = answer(ReleaseSemaphore(t, 1, &mut before));
        set_last_error(777);
        let two = answer(ReleaseSemaphore(t, 1, null_mut()));
        check_val(one == 1 && before == 1 && two == 1298, b"a semaphore that is there keeps its count and its most", one << 32 | two);
        CloseHandle(s);
        let u = OpenSemaphoreW(ALL, 0, name.as_ptr());
        check(waited(u, 0) == 0 && waited(t, 0) == 0 && waited(u, 0) == TIMEOUT as u64, b"whichever handle it is asked by");
        CloseHandle(t);
        CloseHandle(u);

        let m = CreateMutexW(null(), 1, name.as_ptr());
        let n = CreateMutexW(null(), 1, name.as_ptr());
        let let_go = (answer(ReleaseMutex(n)), answer(ReleaseMutex(m)));
        check_val(let_go == (1, 1288), b"one that is there is not taken by asking for it owned", let_go.0 << 32 | let_go.1);
        CloseHandle(m);
        CloseHandle(n);
    }
}

unsafe fn rights() {
    unsafe {
        let name = w!("apitestShared.b");
        let whole = CreateEventW(null(), 1, 0, name.as_ptr());
        set_last_error(777);
        let e = made(OpenEventW(0, 0, name.as_ptr()));
        check_val(e == 1005, b"opened for nothing: ERROR_ACCESS_DENIED", e);
        // Named or not, it is the handle that says.
        let mine = CreateEventW(null(), 1, 0, null());
        let less = |access: u32| {
            let mut h = null_mut();
            DuplicateHandle(GetCurrentProcess(), mine, GetCurrentProcess(), &mut h, access, 0, 0);
            h
        };
        for (looks, sets) in [
            (OpenEventW(SYNCHRONIZE, 0, name.as_ptr()), OpenEventW(MODIFY, 0, name.as_ptr())),
            (less(SYNCHRONIZE), less(MODIFY)),
            (CreateEventExW(null(), name.as_ptr(), 1, SYNCHRONIZE), CreateEventExW(null(), name.as_ptr(), 1, MODIFY)),
        ] {
            let (set, reset) = (answer(SetEvent(looks)), answer(ResetEvent(looks)));
            check_val(set == 1005 && reset == 1005 && waited(looks, 0) == TIMEOUT as u64,
                      b"SYNCHRONIZE: waited for and not set", set << 32 | reset);
            let (set, wait) = (answer(SetEvent(sets)), waited(sets, 0));
            check_val(set == 1 && wait == 1005 && waited(looks, 0) == 0, b"EVENT_MODIFY_STATE: set and not waited for", set << 32 | wait);
            let two = [looks, sets];
            let wait = WaitForMultipleObjects(2, two.as_ptr(), 0, 0);
            check_val(wait == FAILED && last_error() == 5, b"nor among others", wait as u64);
            ResetEvent(sets);
            CloseHandle(looks);
            CloseHandle(sets);
        }
        let made = CreateEventExW(null(), null(), 2, SYNCHRONIZE);
        let set = answer(SetEvent(made));
        check_val(set == 1005 && waited(made, 0) == 0, b"a new one allows what was asked for", set);
        CloseHandle(made);
        let looks = less(SYNCHRONIZE);
        let mut more = null_mut();
        let ok = answer(DuplicateHandle(GetCurrentProcess(), looks, GetCurrentProcess(), &mut more, ALL, 0, 0));
        let set = answer(SetEvent(more));
        check_val(ok == 1 && set == 1, b"and a duplicate may allow more than its source", ok << 32 | set);
        for h in [looks, more, mine, whole] {
            CloseHandle(h);
        }

        let s = CreateSemaphoreExW(null(), 1, 2, null(), 0, SYNCHRONIZE);
        let up = answer(ReleaseSemaphore(s, 1, null_mut()));
        check_val(up == 1005 && waited(s, 0) == 0, b"a semaphore the same", up);
        CloseHandle(s);
        let m = CreateMutexExW(null(), null(), 0, SYNCHRONIZE);
        let (took, let_go) = (waited(m, 0), answer(ReleaseMutex(m)));
        check_val(took == 0 && let_go == 1, b"a mutex asks for no right to let it go", let_go);
        CloseHandle(m);
        let goes = CreateEventW(&GOES, 0, 0, null());
        check_val(flags(goes) == 0x101, b"SECURITY_ATTRIBUTES marks one for a child", flags(goes));
        CloseHandle(goes);
        set_last_error(777);
        let set = answer(SetEvent(GetCurrentProcess()));
        check_val(set == 1006, b"a process is not an event", set);
    }
}

/// Takes a mutex and ends with it.
unsafe extern "system" fn takes(m: usize) -> u32 {
    unsafe { WaitForSingleObject(m as Handle, 1000) }
}

unsafe extern "system" fn takes_and_stays(m: usize) -> u32 {
    unsafe {
        WaitForSingleObject(m as Handle, 1000);
        Sleep(60_000);
    }
    0
}

unsafe fn left_behind() {
    unsafe {
        for name in [null(), w!("apitestShared.c").as_ptr()] {
            let m = CreateMutexW(null(), 0, name);
            let t = CreateThread(null(), 0, takes, m as usize, 0, null_mut());
            WaitForSingleObject(t, 10_000);
            CloseHandle(t);
            let first = waited(m, 1000);
            check_val(first == ABANDONED as u64, b"a mutex whose thread has ended: WAIT_ABANDONED, and it is taken", first);
            let (again, one, two, three) = (waited(m, 0), answer(ReleaseMutex(m)), answer(ReleaseMutex(m)), answer(ReleaseMutex(m)));
            check_val(again == 0 && one == 1 && two == 1 && three == 1288, b"which is said once", again << 32 | three);

            let e = CreateEventW(null(), 1, 0, null());
            let t = CreateThread(null(), 0, takes_and_stays, m as usize, 0, null_mut());
            while WaitForSingleObject(m, 0) == 0 {
                ReleaseMutex(m);
                Sleep(1);
            }
            let both = [e, m];
            let held = WaitForMultipleObjects(2, both.as_ptr(), 0, 10);
            TerminateThread(t, 1);
            let any = WaitForMultipleObjects(2, both.as_ptr(), 0, 1000);
            check_val(held == TIMEOUT && any == ABANDONED + 1, b"or was ended. Among others, its place", any as u64);
            ReleaseMutex(m);
            WaitForSingleObject(t, 10_000);
            CloseHandle(t);
            let t = CreateThread(null(), 0, takes, m as usize, 0, null_mut());
            WaitForSingleObject(t, 10_000);
            CloseHandle(t);
            let none = WaitForMultipleObjects(2, both.as_ptr(), 1, 10);
            SetEvent(e);
            let all = WaitForMultipleObjects(2, both.as_ptr(), 1, 1000);
            check_val(none == TIMEOUT && all == ABANDONED, b"and all of several: that one was", all as u64);
            ReleaseMutex(m);
            CloseHandle(m);
            let twice = [e, e];
            set_last_error(777);
            let w = WaitForMultipleObjects(2, twice.as_ptr(), 1, 0);
            check_val(w == FAILED && last_error() == 87, b"all of several with one of them twice: ERROR_INVALID_PARAMETER", last_error() as u64);
            check_val(WaitForMultipleObjects(2, twice.as_ptr(), 0, 0) == 0, b"any of them, and it may be", 0);
            CloseHandle(e);
        }
    }
}

unsafe extern "system" fn takes_an_event(e: usize) -> u32 {
    unsafe { WaitForSingleObject(e as Handle, 20_000) }
}

/// A suspended thread is in no queue: what it was waiting for is left for
/// others, and it waits on when it goes on.
unsafe fn suspended() {
    unsafe {
        for name in [null(), w!("apitestShared.s").as_ptr()] {
            let e = CreateEventW(null(), 0, 0, name);
            let t = CreateThread(null(), 0, takes_an_event, e as usize, 0, null_mut());
            Sleep(50);
            SuspendThread(t);
            SetEvent(e);
            Sleep(50);
            let left = waited(e, 0);
            ResumeThread(t);
            let on = waited(t, 50);
            SetEvent(e);
            let over = waited(t, 10_000);
            check_val((left, on, over) == (0, TIMEOUT as u64, 0), b"an event set while who waits for it is suspended is another's", left << 32 | on << 16 | over);
            CloseHandle(t);
            CloseHandle(e);
        }
    }
}

// ---- two programs -----------------------------------------------------------------

/// Set by the child once it is ready; the parent sets it back to say go on.
const TURN: usize = 0;
/// Handles of the child's: an event that is set, a semaphore at two of
/// three, a mutex it has, and an event one of its threads waits for.
const ITS: usize = 1;
/// And what it is given.
const GIVEN: usize = 8;
const SAYS: usize = 16;
/// Counts for `playing`.
const PLAYED: usize = 32;
const PAIR: usize = 33;
const STOP: usize = 35;
const ROUNDS: usize = 36;

fn other(words: &Words, turn: u64) {
    words.set(TURN, turn);
    for _ in 0..20_000 {
        if words.get(TURN) != turn {
            return;
        }
        unsafe { Sleep(1) };
    }
}

static mut WOKEN: u64 = 0;

unsafe extern "system" fn sleeper(e: usize) -> u32 {
    unsafe {
        let w = WaitForSingleObject(e as Handle, 20_000);
        (&raw mut WOKEN).write_volatile(100 + w as u64);
    }
    0
}

pub fn child() {
    unsafe {
        if is(b" shared-player ") {
            let Some(words) = Words::new(w!("apitestShared"), true) else { ExitProcess(99) };
            playing(&words);
            ExitProcess(0);
        }
        if is(b" shared-heir ") {
            let Some(words) = Words::new(w!("apitestShared"), true) else { ExitProcess(99) };
            let given = |i: usize| words.get(GIVEN + i) as usize as Handle;
            words.set(SAYS, flags(given(0)));
            words.set(SAYS + 1, answer(SetEvent(given(0))));
            words.set(SAYS + 2, flags(given(1)));
            words.set(SAYS + 3, waited(given(2), 0));
            // One of its own, which must not get the number of one it was given.
            words.set(SAYS + 4, CreateEventW(null(), 0, 0, null()) as u64);
            ExitProcess(3);
        }
        if !is(b" shared-child ") {
            return;
        }
        let Some(words) = Words::new(w!("apitestShared"), true) else { ExitProcess(99) };
        let given = |i: usize| words.get(GIVEN + i) as usize as Handle;
        let (e, s, m, q) = (CreateEventW(null(), 0, 1, null()), CreateSemaphoreW(null(), 2, 3, null()),
                            CreateMutexW(null(), 1, null()), CreateEventW(null(), 0, 0, null()));
        CreateThread(null(), 0, sleeper, q as usize, 0, null_mut());
        for (i, h) in [e, s, m, q].into_iter().enumerate() {
            words.set(ITS + i, h as u64);
        }
        // What it was given before it had run.
        words.set(SAYS, answer(SetEvent(given(0))));
        let by_name = OpenEventW(ALL, 0, w!("apitestShared.n").as_ptr());
        words.set(SAYS + 1, answer(SetEvent(by_name)));
        words.set(SAYS + 2, waited(given(1), 0));
        Sleep(20);
        other(&words, 1);

        // The parent has taken what was to be had, and set the last.
        words.set(SAYS, waited(e, 0));
        words.set(SAYS + 1, waited(s, 0));
        words.set(SAYS + 2, answer(ReleaseMutex(m)));
        for _ in 0..1000 {
            if (&raw const WOKEN).read_volatile() != 0 {
                break;
            }
            Sleep(1);
        }
        words.set(SAYS + 3, (&raw const WOKEN).read_volatile());
        other(&words, 2);

        // The parent has the mutex, gave one to the semaphore, and closed
        // the last here.
        words.set(SAYS, waited(m, 0));
        words.set(SAYS + 1, waited(s, 0));
        words.set(SAYS + 2, flags(q));
        words.set(SAYS + 3, answer(ReleaseMutex(m)));
        other(&words, 3);
        words.set(SAYS, waited(m, 0));
        other(&words, 4);
        ExitProcess(5);
    }
}

unsafe fn begin(words: &Words, what: &[u8], flags: u32) -> Option<Made> {
    let (error, made) = unsafe { start(&How { what, flags: CREATE_NO_WINDOW | flags, ..How::USUAL }) };
    check_val(error == 0, b"a child", error as u64).then_some(made)
}

/// Until the child has come so far.
fn arrives(words: &Words, turn: u64) -> bool {
    (0..10_000).any(|_| {
        let there = words.get(TURN) == turn;
        if !there {
            unsafe { Sleep(1) };
        }
        there
    })
}

unsafe fn between(words: &Words) {
    unsafe {
        words.clear();
        let Some(made) = begin(words, b" shared-child ", 4) else { return };
        let (me, p) = (GetCurrentProcess(), made.process);
        let says = |i: usize| words.get(SAYS + i);

        let e = CreateEventW(null(), 0, 0, null());
        let s = CreateSemaphoreW(null(), 1, 1, null());
        let n = CreateEventW(null(), 0, 0, w!("apitestShared.n").as_ptr());
        for (i, h) in [e, s].into_iter().enumerate() {
            let mut there = null_mut();
            let gave = answer(DuplicateHandle(me, h, p, &mut there, 0, 0, SAME));
            check_val(gave == 1, b"an event and a semaphore put into a process that has not run", gave);
            words.set(GIVEN + i, there as u64);
        }
        ResumeThread(made.thread);
        check(arrives(words, 1), b"which finds them");
        check_val(says(0) == 1 && waited(e, 0) == 0, b"it sets the event, and it is set here", says(0));
        check_val(says(1) == 1 && waited(n, 0) == 0, b"and one by its name", says(1));
        check_val(says(2) == 0 && waited(s, 0) == TIMEOUT as u64, b"what it takes of the semaphore is gone here", says(2));

        let took = |i: usize, options: u32| {
            let mut h = null_mut();
            let ok = answer(DuplicateHandle(p, words.get(ITS + i) as usize as Handle, me, &mut h, 0, 0, options));
            (ok, h)
        };
        let (ok, its_e) = took(0, SAME);
        check_val(ok == 1 && waited(its_e, 0) == 0 && waited(its_e, 0) == TIMEOUT as u64, b"its event, taken out set, and unset by a wait", ok);
        let (ok, its_s) = took(1, SAME);
        let twice = (waited(its_s, 0), waited(its_s, 0), waited(its_s, 0));
        check_val(ok == 1 && twice == (0, 0, TIMEOUT as u64), b"its semaphore with the count it had", ok);
        let (ok, its_m) = took(2, SAME);
        let (held, not_ours) = (waited(its_m, 0), answer(ReleaseMutex(its_m)));
        check_val(ok == 1 && held == TIMEOUT as u64 && not_ours == 1288, b"its mutex, which it has", held << 32 | not_ours);
        let (ok, its_q) = took(3, SAME | CLOSE);
        check_val(ok == 1 && SetEvent(its_q) == 1, b"and one that a thread of it sleeps on, which is closed there and set here", ok);

        words.set(TURN, 0);
        check(arrives(words, 2), b"it goes on");
        check_val(says(0) == TIMEOUT as u64 && says(1) == TIMEOUT as u64, b"what was taken here is gone there", says(0) << 32 | says(1));
        check_val(says(3) == 100, b"the thread that slept was woken", says(3));
        let took = waited(its_m, 1000);
        check_val(says(2) == 1 && took == 0, b"the mutex it let go is had here", took);
        let mut before = -1;
        ReleaseSemaphore(its_s, 1, &mut before);

        words.set(TURN, 0);
        check(arrives(words, 3), b"and on");
        check_val(says(0) == TIMEOUT as u64 && says(3) == 1288, b"and not there", says(0) << 32 | says(3));
        check_val(before == 0 && says(1) == 0, b"one given back here is had there", says(1));
        check_val(says(2) == 6, b"DUPLICATE_CLOSE_SOURCE closed its own", says(2));
        ReleaseMutex(its_m);
        words.set(TURN, 0);
        check(arrives(words, 4) && says(0) == 0, b"it takes the mutex again");
        words.set(TURN, 0);
        let left = waited(its_m, 10_000);
        check_val(left == ABANDONED as u64, b"and ends with it: WAIT_ABANDONED", left);
        ReleaseMutex(its_m);
        WaitForSingleObject(p, 10_000);
        for h in [e, s, n, its_e, its_s, its_m, its_q, p, made.thread] {
            CloseHandle(h);
        }
    }
}

unsafe fn inherited(words: &Words) {
    unsafe {
        words.clear();
        let e = CreateEventW(&GOES, 0, 0, null());
        let kept = CreateEventW(null(), 0, 0, null());
        let s = CreateSemaphoreW(null(), 1, 1, null());
        SetHandleInformation(s, 1, 1);
        for (list, what) in [(None, b"a child has a marked event at the same number".as_slice()), (Some([e, s]), b"and by the list")] {
            for (i, h) in [e, kept, s].into_iter().enumerate() {
                words.set(GIVEN + i, h as u64);
            }
            let how = How { what: b" shared-heir ", inherit: true, flags: CREATE_NO_WINDOW,
                            list: list.as_ref().map(|l| l.as_slice()), ..How::USUAL };
            let (error, made) = start(&how);
            WaitForSingleObject(made.process, 20_000);
            CloseHandle(made.process);
            CloseHandle(made.thread);
            let says = |i: usize| words.get(SAYS + i);
            check_val(error == 0 && says(0) == 0x101 && says(1) == 1 && waited(e, 0) == 0, what, says(0));
            check_val(says(3) == 0 && waited(s, 0) == TIMEOUT as u64, b"a semaphore too", says(3));
            check(says(4) != e as u64 && says(4) != s as u64 && says(4) != 0, b"what it makes itself has other numbers");
            ReleaseSemaphore(s, 1, null_mut());
        }
        check_val(flags(e) == 0x101 && flags(kept) == 0x100, b"here they are what they were", flags(e));
        for h in [e, kept, s] {
            CloseHandle(h);
        }
    }
}

// ---- taken while in use ---------------------------------------------------------------

/// One of two that pass a turn to and fro.
unsafe extern "system" fn second(words: usize) -> u32 {
    let words = unsafe { &*(words as *const Words) };
    unsafe {
        loop {
            let (a, b) = (words.get(PAIR) as usize as Handle, words.get(PAIR + 1) as usize as Handle);
            if WaitForSingleObject(a, 5000) != 0 {
                return 1;
            }
            // Asked before the turn is passed on: after it the pair may go.
            let last = words.get(ROUNDS) == 0;
            ReleaseSemaphore(b, 1, null_mut());
            if last {
                return 0;
            }
        }
    }
}

/// The child: pairs of semaphores, each played over by two threads for a
/// while, and whatever happens to them meanwhile no turn is lost.
unsafe fn playing(words: &Words) {
    unsafe {
        while words.get(STOP) == 0 {
            let (a, b) = (CreateSemaphoreW(null(), 0, 1, null()), CreateSemaphoreW(null(), 0, 1, null()));
            words.set(ROUNDS, 60);
            words.set(PAIR + 1, b as u64);
            words.set(PAIR, a as u64);
            let t = CreateThread(null(), 0, second, words as *const Words as usize, 0, null_mut());
            loop {
                let left = words.get(ROUNDS) - 1;
                words.set(ROUNDS, left);
                let up = ReleaseSemaphore(a, 1, null_mut());
                if up == 0 || WaitForSingleObject(b, 5000) != 0 {
                    ExitProcess(66);
                }
                if left == 0 {
                    break;
                }
            }
            WaitForSingleObject(t, 5000);
            for h in [t, a, b] {
                CloseHandle(h);
            }
            words.set(PLAYED, words.get(PLAYED) + 1);
        }
    }
}

unsafe fn in_use(words: &Words) {
    unsafe {
        words.clear();
        let Some(made) = begin(words, b" shared-player ", 0) else { return };
        let mut taken = 0u64;
        let began = GetTickCount64();
        while GetTickCount64() - began < 30_000 {
            if words.get(PLAYED) >= 200 || WaitForSingleObject(made.process, 0) == 0 {
                break;
            }
            for i in 0..2 {
                let mut h = null_mut();
                let its = words.get(PAIR + i) as usize as Handle;
                if DuplicateHandle(made.process, its, GetCurrentProcess(), &mut h, 0, 0, SAME) != 0 {
                    taken += 1;
                    CloseHandle(h);
                }
            }
        }
        words.set(STOP, 1);
        let mut code = 0;
        let over = WaitForSingleObject(made.process, 20_000);
        crate::family::exit_code(made.process, &mut code);
        check_val(over == 0 && code == 0 && words.get(PLAYED) >= 200 && taken > 100,
                  b"two threads pass a turn while another program takes what they pass it by: none is lost",
                  taken << 32 | words.get(PLAYED) << 8 | code as u64);
        if over != 0 {
            TerminateProcess(made.process, 1);
        }
        CloseHandle(made.process);
        CloseHandle(made.thread);
    }
}

pub fn run() {
    unsafe {
        section(b"names of events, semaphores and mutexes");
        names();
        section(b"what a handle on one allows");
        rights();
        section(b"a mutex whose owner has gone");
        left_behind();
        section(b"a suspended thread's wait");
        suspended();
        let words = Words::new(w!("apitestShared"), false);
        check(words.is_some(), b"a section both programs know by name");
        let Some(words) = words else { return };
        section(b"two programs with the same");
        between(&words);
        section(b"given to a child");
        inherited(&words);
        section(b"taken while in use");
        in_use(&words);
        words.done();
    }
}
