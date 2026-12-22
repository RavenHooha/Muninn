//! Locks that have to exclude, and waits that have to wait.
//!
//! kernel32's critical sections were counters and its waits returned at
//! once, which no program here noticed because none shared anything a
//! lock had to protect. DXVK does, so this does what DXVK does with
//! them, under contention, and checks the arithmetic rather than the
//! messages.
//!
//! The contention is forced, not hoped for. Every thread gives up the
//! core in the middle of its critical section now and then, so the
//! other threads arrive while the lock is held and have to sleep for it.
//! The counter is read, the core given away, and the counter written
//! back - so if the lock fails to exclude even once, an update is lost
//! and the total comes out short.
//!
//! Then the C runtime and display calls DXVK makes on its way in, checked
//! against what they are documented to return.

#![no_std]
#![no_main]

use core::ffi::c_void;
use core::sync::atomic::{AtomicU32, Ordering};

type Handle = *mut c_void;

#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetStdHandle(which: u32) -> Handle;
    fn WriteConsoleA(
        handle: Handle, buffer: *const u8, to_write: u32,
        written: *mut u32, reserved: *mut c_void,
    ) -> i32;
    fn CreateThread(
        security: *mut c_void, stack_size: u64, routine: *mut c_void,
        parameter: *mut c_void, flags: u32, thread_id: *mut u32,
    ) -> Handle;
    fn WaitForSingleObject(handle: Handle, millis: u32) -> u32;
    fn WaitForSingleObjectEx(handle: Handle, millis: u32, alertable: i32) -> u32;
    fn CloseHandle(handle: Handle) -> i32;
    fn ExitProcess(code: u32) -> !;
    fn SwitchToThread() -> i32;
    fn Sleep(ms: u32);
    fn GetLastError() -> u32;
    fn GetTickCount64() -> u64;

    fn InitializeCriticalSection(cs: *mut CriticalSection);
    fn EnterCriticalSection(cs: *mut CriticalSection);
    fn TryEnterCriticalSection(cs: *mut CriticalSection) -> i32;
    fn LeaveCriticalSection(cs: *mut CriticalSection);
    fn DeleteCriticalSection(cs: *mut CriticalSection);

    fn AcquireSRWLockExclusive(lock: *mut u64);
    fn ReleaseSRWLockExclusive(lock: *mut u64);

    fn SleepConditionVariableSRW(cv: *mut u64, lock: *mut u64, ms: u32, flags: u32) -> i32;
    fn SleepConditionVariableCS(cv: *mut u64, cs: *mut CriticalSection, ms: u32) -> i32;
    fn WakeConditionVariable(cv: *mut u64);
    fn WakeAllConditionVariable(cv: *mut u64);

    fn CreateEventA(security: *mut c_void, manual: i32, initial: i32, name: *const u8) -> Handle;
    fn SetEvent(event: Handle) -> i32;
    fn CreateSemaphoreA(security: *mut c_void, initial: i32, maximum: i32, name: *const u8) -> Handle;
    fn ReleaseSemaphore(sem: Handle, add: i32, previous: *mut i32) -> i32;
    fn CreateMutexA(security: *mut c_void, owned: i32, name: *const u8) -> Handle;
    fn ReleaseMutex(mutex: Handle) -> i32;
}

#[link(name = "api-ms-win-crt-stdio-l1-1-0", kind = "raw-dylib")]
unsafe extern "C" {
    fn __stdio_common_vsprintf(
        options: u64, buffer: *mut u8, count: usize, format: *const u8,
        locale: *mut c_void, args: *const u64,
    ) -> i32;
}

#[link(name = "api-ms-win-crt-convert-l1-1-0", kind = "raw-dylib")]
unsafe extern "C" {
    fn strtoull(s: *const u8, end: *mut *const u8, base: i32) -> u64;
}

#[link(name = "api-ms-win-crt-heap-l1-1-0", kind = "raw-dylib")]
unsafe extern "C" {
    fn _aligned_malloc(size: usize, align: usize) -> *mut u8;
    fn _aligned_free(p: *mut u8);
}

#[link(name = "api-ms-win-crt-locale-l1-1-0", kind = "raw-dylib")]
unsafe extern "C" {
    fn setlocale(category: i32, locale: *const u8) -> *const u8;
}

#[link(name = "api-ms-win-crt-math-l1-1-0", kind = "raw-dylib")]
unsafe extern "C" {
    fn fminf(a: f32, b: f32) -> f32;
    fn roundf(a: f32) -> f32;
}

#[link(name = "user32")]
unsafe extern "system" {
    fn EnumDisplayMonitors(
        dc: Handle, clip: *const Rect,
        callback: extern "system" fn(Handle, Handle, *mut Rect, isize) -> i32,
        data: isize,
    ) -> i32;
    fn GetMonitorInfoW(monitor: Handle, info: *mut MonitorInfo) -> i32;
    fn EnumDisplaySettingsW(device: *const u16, mode: u32, devmode: *mut u8) -> i32;
}

#[repr(C)]
pub struct CriticalSection {
    debug: *mut c_void,
    lock_count: i32,
    recursion_count: i32,
    owner: *mut c_void,
    semaphore: *mut c_void,
    spin_count: u64,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct Rect {
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
}

#[repr(C)]
pub struct MonitorInfo {
    size: u32,
    monitor: Rect,
    work: Rect,
    flags: u32,
}

const STD_OUTPUT_HANDLE: u32 = -11i32 as u32;
const INFINITE: u32 = 0xFFFF_FFFF;
const WAIT_TIMEOUT: u32 = 0x102;

/// What the Microsoft linker demands of any object that uses floating
/// point, and that the C runtime would otherwise define. Nothing reads it.
#[unsafe(no_mangle)]
pub static _fltused: i32 = 0;

// The compiler calls these for struct copies and zeroing, and with no C
// runtime linked nothing else provides them. Volatile, so they do not
// compile into calls to themselves.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn memset(dst: *mut u8, value: i32, n: usize) -> *mut u8 {
    for i in 0..n {
        unsafe { dst.add(i).write_volatile(value as u8) };
    }
    dst
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn memcpy(dst: *mut u8, src: *const u8, n: usize) -> *mut u8 {
    for i in 0..n {
        unsafe { dst.add(i).write_volatile(src.add(i).read_volatile()) };
    }
    dst
}

fn say(text: &[u8]) {
    let mut written: u32 = 0;
    unsafe {
        WriteConsoleA(GetStdHandle(STD_OUTPUT_HANDLE), text.as_ptr(), text.len() as u32,
                      &mut written, core::ptr::null_mut());
    }
}

fn say_number(label: &[u8], n: u64) {
    let mut digits = [0u8; 20];
    let mut i = digits.len();
    let mut v = n;
    loop {
        i -= 1;
        digits[i] = b'0' + (v % 10) as u8;
        v /= 10;
        if v == 0 {
            break;
        }
    }
    say(label);
    say(&digits[i..]);
    say(b"\n");
}

fn fail(what: &[u8], code: u32) -> ! {
    say(b"  WRONG - ");
    say(what);
    say(b"\n");
    unsafe { ExitProcess(code) }
}

fn spawn(routine: extern "win64" fn(u64) -> u32, parameter: u64) -> Handle {
    let h = unsafe {
        CreateThread(core::ptr::null_mut(), 0, routine as *mut c_void,
                     parameter as *mut c_void, 0, core::ptr::null_mut())
    };
    if h.is_null() {
        fail(b"CreateThread refused", 60);
    }
    h
}

fn join(h: Handle) {
    if unsafe { WaitForSingleObject(h, 30_000) } != 0 {
        fail(b"a thread did not finish within thirty seconds", 61);
    }
    unsafe { CloseHandle(h) };
}

// ---- critical sections and SRW locks under contention -----------------

const WORKERS: u64 = 4;
const ROUNDS: u64 = 5000;

static mut SECTION: CriticalSection = CriticalSection {
    debug: core::ptr::null_mut(), lock_count: 0, recursion_count: 0,
    owner: core::ptr::null_mut(), semaphore: core::ptr::null_mut(), spin_count: 0,
};
static mut SRW: u64 = 0;
static mut CS_TOTAL: u64 = 0;
static mut SRW_TOTAL: u64 = 0;

/// The unprotected half of the test: read, maybe let somebody else run,
/// write back one more. Only exclusion makes this add up.
fn bump(total: *mut u64, round: u64) {
    unsafe {
        let v = total.read_volatile();
        if round % 16 == 0 {
            SwitchToThread();
        }
        total.write_volatile(v + 1);
    }
}

extern "win64" fn section_worker(_: u64) -> u32 {
    for round in 0..ROUNDS {
        unsafe {
            EnterCriticalSection(&raw mut SECTION);
            // Entered again by its owner, which must not deadlock: DXVK's
            // recursive_mutex is exactly this.
            EnterCriticalSection(&raw mut SECTION);
            bump(&raw mut CS_TOTAL, round);
            LeaveCriticalSection(&raw mut SECTION);
            LeaveCriticalSection(&raw mut SECTION);
        }
    }
    0
}

extern "win64" fn srw_worker(_: u64) -> u32 {
    for round in 0..ROUNDS {
        unsafe {
            AcquireSRWLockExclusive(&raw mut SRW);
            bump(&raw mut SRW_TOTAL, round);
            ReleaseSRWLockExclusive(&raw mut SRW);
        }
    }
    0
}

static HELD_ELSEWHERE: AtomicU32 = AtomicU32::new(u32::MAX);

extern "win64" fn try_worker(_: u64) -> u32 {
    let got = unsafe { TryEnterCriticalSection(&raw mut SECTION) };
    if got != 0 {
        unsafe { LeaveCriticalSection(&raw mut SECTION) };
    }
    HELD_ELSEWHERE.store(got as u32, Ordering::Release);
    0
}

fn locks() {
    unsafe { InitializeCriticalSection(&raw mut SECTION) };

    let mut threads = [core::ptr::null_mut(); WORKERS as usize];
    for t in threads.iter_mut() {
        *t = spawn(section_worker, 0);
    }
    for t in threads {
        join(t);
    }
    let total = unsafe { (&raw const CS_TOTAL).read_volatile() };
    if total != WORKERS * ROUNDS {
        say_number(b"  critical section total: ", total);
        fail(b"a critical section let two threads in at once", 41);
    }
    say(b"  four threads, a critical section entered twice each time: 20000 of 20000\n");

    for t in threads.iter_mut() {
        *t = spawn(srw_worker, 0);
    }
    for t in threads {
        join(t);
    }
    let total = unsafe { (&raw const SRW_TOTAL).read_volatile() };
    if total != WORKERS * ROUNDS {
        say_number(b"  SRW total: ", total);
        fail(b"an SRW lock let two threads in at once", 42);
    }
    say(b"  four threads, one SRW lock: 20000 of 20000\n");

    // Held here, tried from elsewhere: must refuse. Released, tried
    // again: must succeed.
    unsafe { EnterCriticalSection(&raw mut SECTION) };
    join(spawn(try_worker, 0));
    if HELD_ELSEWHERE.load(Ordering::Acquire) != 0 {
        fail(b"TryEnterCriticalSection took a section another thread held", 43);
    }
    unsafe { LeaveCriticalSection(&raw mut SECTION) };
    join(spawn(try_worker, 0));
    if HELD_ELSEWHERE.load(Ordering::Acquire) != 1 {
        fail(b"TryEnterCriticalSection refused a free section", 44);
    }
    unsafe { DeleteCriticalSection(&raw mut SECTION) };
    say(b"  TryEnterCriticalSection refuses a held section and takes a free one\n");
}

// ---- condition variables ----------------------------------------------

/// A bounded queue, which is the shape of DXVK's command-stream and
/// submission queues: a producer that waits for room, a consumer that
/// waits for work, one lock and two condition variables.
const ITEMS: u64 = 2000;
const QUEUE: usize = 8;
static mut QUEUE_LOCK: u64 = 0;
static mut NOT_EMPTY: u64 = 0;
static mut NOT_FULL: u64 = 0;
static mut SLOTS: [u64; QUEUE] = [0; QUEUE];
static mut HEAD: usize = 0;
static mut COUNT: usize = 0;
static mut SUM: u64 = 0;

extern "win64" fn producer(_: u64) -> u32 {
    for item in 1..=ITEMS {
        unsafe {
            AcquireSRWLockExclusive(&raw mut QUEUE_LOCK);
            while (&raw const COUNT).read_volatile() == QUEUE {
                SleepConditionVariableSRW(&raw mut NOT_FULL, &raw mut QUEUE_LOCK, INFINITE, 0);
            }
            let at = (HEAD + COUNT) % QUEUE;
            (*(&raw mut SLOTS))[at] = item;
            COUNT += 1;
            ReleaseSRWLockExclusive(&raw mut QUEUE_LOCK);
            WakeConditionVariable(&raw mut NOT_EMPTY);
        }
    }
    0
}

extern "win64" fn consumer(_: u64) -> u32 {
    for _ in 0..ITEMS {
        unsafe {
            AcquireSRWLockExclusive(&raw mut QUEUE_LOCK);
            while (&raw const COUNT).read_volatile() == 0 {
                SleepConditionVariableSRW(&raw mut NOT_EMPTY, &raw mut QUEUE_LOCK, INFINITE, 0);
            }
            SUM += (*(&raw const SLOTS))[HEAD];
            HEAD = (HEAD + 1) % QUEUE;
            COUNT -= 1;
            ReleaseSRWLockExclusive(&raw mut QUEUE_LOCK);
            WakeAllConditionVariable(&raw mut NOT_FULL);
        }
    }
    0
}

/// Two threads taking turns through a critical section and one
/// condition variable: each waits until it is its turn, then hands over.
const TURNS: u32 = 500;
static mut TURN_SECTION: CriticalSection = CriticalSection {
    debug: core::ptr::null_mut(), lock_count: 0, recursion_count: 0,
    owner: core::ptr::null_mut(), semaphore: core::ptr::null_mut(), spin_count: 0,
};
static mut TURN_CV: u64 = 0;
static mut TURN: u32 = 0;
static mut TURNS_TAKEN: [u32; 2] = [0; 2];

extern "win64" fn alternate(me: u64) -> u32 {
    for _ in 0..TURNS {
        unsafe {
            EnterCriticalSection(&raw mut TURN_SECTION);
            while (&raw const TURN).read_volatile() % 2 != me as u32 {
                SleepConditionVariableCS(&raw mut TURN_CV, &raw mut TURN_SECTION, INFINITE);
            }
            TURN += 1;
            (*(&raw mut TURNS_TAKEN))[me as usize] += 1;
            LeaveCriticalSection(&raw mut TURN_SECTION);
            WakeAllConditionVariable(&raw mut TURN_CV);
        }
    }
    0
}

fn conditions() {
    let p = spawn(producer, 0);
    let c = spawn(consumer, 0);
    join(p);
    join(c);
    let sum = unsafe { (&raw const SUM).read_volatile() };
    if sum != ITEMS * (ITEMS + 1) / 2 {
        say_number(b"  sum: ", sum);
        fail(b"items were lost or repeated through the queue", 45);
    }
    say(b"  2000 items through an eight-slot queue, two condition variables: sum 2001000\n");

    unsafe { InitializeCriticalSection(&raw mut TURN_SECTION) };
    let a = spawn(alternate, 0);
    let b = spawn(alternate, 1);
    join(a);
    join(b);
    let taken = unsafe { (&raw const TURNS_TAKEN).read_volatile() };
    if taken != [TURNS, TURNS] || unsafe { (&raw const TURN).read_volatile() } != 2 * TURNS {
        fail(b"two threads taking turns through SleepConditionVariableCS lost one", 46);
    }
    say(b"  two threads, 1000 turns handed back and forth through a critical section\n");

    // Nobody will wake this. It must come back on time, say so, and hold
    // the lock again when it does.
    unsafe {
        let mut lock: u64 = 0;
        let mut cv: u64 = 0;
        AcquireSRWLockExclusive(&mut lock);
        let began = GetTickCount64();
        let woke = SleepConditionVariableSRW(&mut cv, &mut lock, 50, 0);
        let took = GetTickCount64() - began;
        let error = GetLastError();
        if woke != 0 || error != 1460 {
            fail(b"a condition variable wait nobody signalled did not time out", 47);
        }
        if !(45..2000).contains(&took) {
            say_number(b"  waited ms: ", took);
            fail(b"a fifty-millisecond condition variable wait took the wrong time", 48);
        }
        if lock == 0 {
            fail(b"the lock was not held again after the timed-out wait", 49);
        }
        ReleaseSRWLockExclusive(&mut lock);
    }
    say(b"  a 50 ms wait nobody signals times out with ERROR_TIMEOUT, lock held again\n");
}

// ---- events, semaphores, mutexes, joins ---------------------------------

static mut GO: Handle = core::ptr::null_mut();
static mut DONE: Handle = core::ptr::null_mut();
static SEEN: AtomicU32 = AtomicU32::new(0);

extern "win64" fn waits_for_go(_: u64) -> u32 {
    unsafe {
        if WaitForSingleObject(GO, 10_000) != 0 {
            return 1;
        }
        SEEN.store(1, Ordering::Release);
        SetEvent(DONE);
    }
    0
}

extern "win64" fn sleeps_then_marks(_: u64) -> u32 {
    unsafe { Sleep(100) };
    SEEN.store(2, Ordering::Release);
    0
}

fn objects() {
    unsafe {
        GO = CreateEventA(core::ptr::null_mut(), 0, 0, core::ptr::null());
        DONE = CreateEventA(core::ptr::null_mut(), 1, 0, core::ptr::null());
        if GO.is_null() || DONE.is_null() {
            fail(b"CreateEventA refused", 50);
        }
        let t = spawn(waits_for_go, 0);
        Sleep(20);
        if SEEN.load(Ordering::Acquire) != 0 {
            fail(b"a thread got past an event nobody had set", 51);
        }
        SetEvent(GO);
        if WaitForSingleObject(DONE, 10_000) != 0 || SEEN.load(Ordering::Acquire) != 1 {
            fail(b"setting an event did not release the thread waiting on it", 52);
        }
        join(t);
        if WaitForSingleObject(GO, 0) != WAIT_TIMEOUT {
            fail(b"an auto-reset event stayed set after releasing its waiter", 53);
        }
        if WaitForSingleObject(DONE, 0) != 0 {
            fail(b"a manual-reset event did not stay set", 54);
        }
        CloseHandle(GO);
        CloseHandle(DONE);
    }
    say(b"  an event holds a thread until it is set; auto-reset clears, manual stays\n");

    unsafe {
        let s = CreateSemaphoreA(core::ptr::null_mut(), 0, 3, core::ptr::null());
        let mut previous = -1;
        if s.is_null() || ReleaseSemaphore(s, 3, &mut previous) == 0 || previous != 0 {
            fail(b"a semaphore would not be made or released", 55);
        }
        for _ in 0..3 {
            if WaitForSingleObject(s, 0) != 0 {
                fail(b"a semaphore with count left refused a wait", 56);
            }
        }
        if WaitForSingleObject(s, 0) != WAIT_TIMEOUT {
            fail(b"a semaphore at zero let a fourth wait through", 57);
        }
        if ReleaseSemaphore(s, 4, core::ptr::null_mut()) != 0 {
            fail(b"a semaphore accepted a release past its maximum", 58);
        }
        CloseHandle(s);

        let m = CreateMutexA(core::ptr::null_mut(), 0, core::ptr::null());
        if m.is_null()
            || WaitForSingleObject(m, 0) != 0
            || WaitForSingleObject(m, 0) != 0
            || ReleaseMutex(m) == 0
            || ReleaseMutex(m) == 0
            || ReleaseMutex(m) != 0
        {
            fail(b"a mutex did not count its owner's entries", 59);
        }
        CloseHandle(m);
    }
    say(b"  a semaphore counts to its maximum and no further; a mutex is recursive\n");

    // WaitForSingleObjectEx returned at once, which made DXVK's
    // thread::join return while the thread was still running.
    let t = spawn(sleeps_then_marks, 0);
    if unsafe { WaitForSingleObjectEx(t, INFINITE, 0) } != 0 || SEEN.load(Ordering::Acquire) != 2 {
        fail(b"WaitForSingleObjectEx returned before the thread finished", 62);
    }
    unsafe { CloseHandle(t) };
    say(b"  WaitForSingleObjectEx waits for a thread to finish\n");
}

// ---- the C runtime and the display ------------------------------------

static MONITORS: AtomicU32 = AtomicU32::new(0);
static mut FIRST_MONITOR: Handle = core::ptr::null_mut();

extern "system" fn count_monitor(monitor: Handle, _dc: Handle, rect: *mut Rect, data: isize) -> i32 {
    let r = unsafe { *rect };
    if data == 7 && r.right > r.left && r.bottom > r.top {
        MONITORS.fetch_add(1, Ordering::Relaxed);
        unsafe { FIRST_MONITOR = monitor };
    }
    1
}

fn runtime_and_display() {
    unsafe {
        // The UCRT's printf entry, with C99 snprintf truncation asked for:
        // three characters and a NUL written, the whole length returned.
        let mut buf = [0xAAu8; 8];
        let args: [u64; 2] = [12345, b"ab\0".as_ptr() as u64];
        let n = __stdio_common_vsprintf(2, buf.as_mut_ptr(), 4, b"%d-%s\0".as_ptr(),
                                        core::ptr::null_mut(), args.as_ptr());
        if n != 8 || &buf[..4] != b"123\0" || buf[4] != 0xAA {
            fail(b"__stdio_common_vsprintf truncated wrongly", 70);
        }
        if __stdio_common_vsprintf(2, core::ptr::null_mut(), 0, b"%d-%s\0".as_ptr(),
                                   core::ptr::null_mut(), args.as_ptr()) != 8 {
            fail(b"__stdio_common_vsprintf did not measure", 71);
        }
        // Through black_box, because the compiler knows what these
        // functions are and would otherwise answer them itself at build
        // time - testing LLVM rather than the runtime.
        use core::hint::black_box;
        if strtoull(black_box(b"18446744073709551615\0".as_ptr()), core::ptr::null_mut(), 10) != u64::MAX {
            fail(b"strtoull", 72);
        }
        let p = _aligned_malloc(100, 256);
        if p.is_null() || p as usize % 256 != 0 {
            fail(b"_aligned_malloc did not align", 73);
        }
        _aligned_free(p);
        let c = setlocale(0, b"C\0".as_ptr());
        if c.is_null() || *c != b'C' || *c.add(1) != 0 {
            fail(b"setlocale(LC_ALL, \"C\")", 74);
        }
        // fminf is turned into an instruction outright unless it is
        // called through a pointer the compiler cannot see through.
        let fminf: unsafe extern "C" fn(f32, f32) -> f32 = black_box(fminf);
        if fminf(black_box(f32::NAN), black_box(2.0)) != 2.0
            || roundf(black_box(2.5)) != 3.0
            || roundf(black_box(-2.5)) != -3.0
        {
            fail(b"fminf or roundf", 75);
        }
    }
    say(b"  the UCRT's printf, strtoull, aligned malloc, setlocale and float maths agree\n");

    unsafe {
        if EnumDisplayMonitors(core::ptr::null_mut(), core::ptr::null(), count_monitor, 7) == 0
            || MONITORS.load(Ordering::Relaxed) != 1
        {
            fail(b"EnumDisplayMonitors did not report exactly one monitor", 76);
        }
        let mut info = MonitorInfo {
            size: 40,
            monitor: Rect { left: 0, top: 0, right: 0, bottom: 0 },
            work: Rect { left: 0, top: 0, right: 0, bottom: 0 },
            flags: 0,
        };
        if GetMonitorInfoW(FIRST_MONITOR, &mut info) == 0
            || info.monitor.right <= 0
            || info.flags & 1 == 0
        {
            fail(b"GetMonitorInfoW on the monitor EnumDisplayMonitors named", 77);
        }
        // DEVMODEW: dmSize at 68, dmPelsWidth at 172.
        let mut mode = [0u8; 220];
        mode[68] = 220;
        if EnumDisplaySettingsW(core::ptr::null(), 0, mode.as_mut_ptr()) == 0 {
            fail(b"EnumDisplaySettingsW refused the current mode", 78);
        }
        let width = i32::from_le_bytes([mode[172], mode[173], mode[174], mode[175]]);
        if width != info.monitor.right - info.monitor.left {
            fail(b"the mode's width is not the monitor's", 79);
        }
        if EnumDisplaySettingsW(core::ptr::null(), 1, mode.as_mut_ptr()) != 0 {
            fail(b"EnumDisplaySettingsW invented a second mode", 80);
        }
    }
    say(b"  one monitor, its size, and its one mode\n");
}

#[unsafe(no_mangle)]
pub extern "win64" fn start() -> ! {
    say(b"locks and waits, under contention\n");
    locks();
    conditions();
    objects();
    runtime_and_display();
    say(b"  every lock excluded and every wait waited\n");
    unsafe { ExitProcess(7) }
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    unsafe { ExitProcess(101) }
}
