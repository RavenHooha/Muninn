//! What Monsters & Memories' IL2CPP runtime and DirectStorage import:
//! the thread pool, completion ports, APCs, event tracing, API set
//! routing, the counted strings, the module list, time zones, error
//! information and the smaller refusals.
//!
//! The thread pool and APC checks count: a callback that should run five
//! times ran five times, one cancelled before it started never ran, an
//! APC ran on the thread it was queued to and only at an alertable wait,
//! in the order queued. Completion-port packets come back with the key,
//! byte count and OVERLAPPED they went in with, in order.

use core::ffi::c_void;
use core::sync::atomic::{AtomicU32, AtomicUsize, Ordering};

use crate::{check, check_val, hardware_random, last_error, section, set_last_error, w, wide_eq, Handle};

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn CreateThreadpool(reserved: *mut c_void) -> *mut c_void;
    fn CloseThreadpool(pool: *mut c_void);
    fn SetThreadpoolThreadMaximum(pool: *mut c_void, most: u32);
    fn SetThreadpoolThreadMinimum(pool: *mut c_void, least: u32) -> i32;
    fn CreateThreadpoolWork(cb: usize, ctx: usize, env: *const u8) -> *mut c_void;
    fn SubmitThreadpoolWork(work: *mut c_void);
    fn WaitForThreadpoolWorkCallbacks(work: *mut c_void, cancel: i32);
    fn CloseThreadpoolWork(work: *mut c_void);
    fn CreateThreadpoolTimer(cb: usize, ctx: usize, env: *const u8) -> *mut c_void;
    fn SetThreadpoolTimer(timer: *mut c_void, due: *const i64, period: u32, window: u32);
    fn IsThreadpoolTimerSet(timer: *mut c_void) -> i32;
    fn WaitForThreadpoolTimerCallbacks(timer: *mut c_void, cancel: i32);
    fn CloseThreadpoolTimer(timer: *mut c_void);
    fn CreateThreadpoolWait(cb: usize, ctx: usize, env: *const u8) -> *mut c_void;
    fn SetThreadpoolWait(wait: *mut c_void, h: Handle, timeout: *const i64);
    fn WaitForThreadpoolWaitCallbacks(wait: *mut c_void, cancel: i32);
    fn CloseThreadpoolWait(wait: *mut c_void);
    fn TrySubmitThreadpoolCallback(cb: usize, ctx: usize, env: *const u8) -> i32;
    fn SetEventWhenCallbackReturns(instance: *mut c_void, event: Handle);
    fn CreateThreadpoolCleanupGroup() -> *mut c_void;
    fn CloseThreadpoolCleanupGroupMembers(group: *mut c_void, cancel: i32, ctx: *mut c_void);
    fn CloseThreadpoolCleanupGroup(group: *mut c_void);

    fn CreateIoCompletionPort(file: Handle, port: Handle, key: usize, threads: u32) -> Handle;
    fn PostQueuedCompletionStatus(port: Handle, bytes: u32, key: usize, ov: *mut c_void) -> i32;
    fn GetQueuedCompletionStatus(port: Handle, bytes: *mut u32, key: *mut usize, ov: *mut *mut c_void, ms: u32) -> i32;
    fn GetQueuedCompletionStatusEx(port: Handle, entries: *mut u64, count: u32, removed: *mut u32, ms: u32, alertable: i32) -> i32;
    fn SetFileCompletionNotificationModes(file: Handle, flags: u8) -> i32;
    fn CreateFileW(name: *const u16, access: u32, share: u32, security: *mut c_void, disposition: u32,
                   flags: u32, template: Handle) -> Handle;
    fn ReadFile(file: Handle, buffer: *mut u8, n: u32, read: *mut u32, ov: *mut usize) -> i32;
    fn GetModuleFileNameW(module: Handle, into: *mut u16, room: u32) -> u32;
    fn QueryIoRingCapabilities(caps: *mut u32) -> i32;

    fn QueueUserAPC(f: usize, thread: Handle, data: usize) -> u32;
    fn SleepEx(ms: u32, alertable: i32) -> u32;
    fn Sleep(ms: u32);
    fn WaitForSingleObjectEx(h: Handle, ms: u32, alertable: i32) -> u32;
    fn WaitForSingleObject(h: Handle, ms: u32) -> u32;
    fn CreateEventW(security: *mut c_void, manual: i32, initial: i32, name: *const u16) -> Handle;
    fn SetEvent(h: Handle) -> i32;
    fn CloseHandle(h: Handle) -> i32;
    fn CreateThread(security: *mut c_void, stack: usize, start: usize, param: *mut c_void,
                    flags: u32, id: *mut u32) -> Handle;
    fn GetCurrentThread() -> Handle;
    fn GetCurrentThreadId() -> u32;

    fn GetModuleHandleA(name: *const u8) -> Handle;
    fn GetModuleHandleW(name: *const u16) -> Handle;
    fn LoadLibraryA(name: *const u8) -> Handle;
    fn GetProcAddress(module: Handle, name: *const u8) -> *mut c_void;

    fn K32GetModuleInformation(process: Handle, module: Handle, info: *mut u8, size: u32) -> i32;
    fn K32GetModuleBaseNameW(process: Handle, module: Handle, into: *mut u16, room: u32) -> u32;
    fn GetVersion() -> u32;
    fn GetThreadLocale() -> u32;
    fn GetDynamicTimeZoneInformation(into: *mut u8) -> u32;
    fn GetTimeZoneInformationForYear(year: u16, dynamic: *const u8, into: *mut u8) -> i32;
    fn GetSystemTimes(idle: *mut u64, kernel: *mut u64, user: *mut u64) -> i32;
    fn SetThreadErrorMode(mode: u32, old: *mut u32) -> i32;
    fn GetThreadErrorMode() -> u32;
    fn LocalAlloc(flags: u32, bytes: usize) -> *mut u8;
    fn LocalReAlloc(mem: *mut u8, bytes: usize, flags: u32) -> *mut u8;
    fn LocalFree(mem: *mut c_void) -> *mut c_void;
    fn GetEnvironmentVariableW(name: *const u16, into: *mut u16, room: u32) -> u32;
}

// Not kernel32: Windows' has none of these.
#[link(name = "ntdll", kind = "raw-dylib")]
unsafe extern "system" {
    fn ApiSetQueryApiSetPresence(name: *const u8, present: *mut u8) -> i32;
    fn ApiSetQueryApiSetPresenceEx(name: *const u8, in_schema: *mut u8, present: *mut u8) -> i32;
    fn RtlInitAnsiString(dest: *mut u8, source: *const u8);
    fn RtlAnsiStringToUnicodeString(dest: *mut u8, source: *const u8, allocate: u8) -> i32;
    fn RtlFreeUnicodeString(s: *mut u8);
}

#[link(name = "advapi32", kind = "raw-dylib")]
unsafe extern "system" {
    fn EventRegister(provider: *const u8, cb: *const c_void, ctx: *const c_void, handle: *mut u64) -> u32;
    fn EventUnregister(handle: u64) -> u32;
    fn EventEnabled(handle: u64, descriptor: *const u8) -> u8;
    fn EventWrite(handle: u64, descriptor: *const u8, count: u32, data: *const c_void) -> u32;
    fn EventWriteString(handle: u64, level: u8, keyword: u64, text: *const u16) -> u32;
    fn EventSetInformation(handle: u64, class: u32, info: *const u8, length: u32) -> u32;
    fn EventActivityIdControl(code: u32, id: *mut u8) -> u32;
    fn RegisterTraceGuidsW(callback: *const c_void, context: *const c_void, control: *const u8, count: u32,
                           classes: *mut [u64; 2], image: *const u16, resource: *const u16, handle: *mut u64) -> u32;
    fn UnregisterTraceGuids(handle: u64) -> u32;
    fn GetTraceLoggerHandle(buffer: *const u8) -> u64;
    fn GetTraceEnableLevel(session: u64) -> u8;
    fn GetTraceEnableFlags(session: u64) -> u32;
    fn TraceEvent(session: u64, header: *const u8) -> u32;
    fn EnumerateTraceGuidsEx(class: u32, input: *const u8, input_size: u32, out: *mut u8, out_size: u32,
                             returned: *mut u32) -> u32;
    fn GetUserNameW(into: *mut u16, size: *mut u32) -> i32;
}

#[link(name = "oleaut32", kind = "raw-dylib")]
unsafe extern "system" {
    #[link_ordinal(200)]
    fn GetErrorInfo(reserved: u32, out: *mut *mut c_void) -> i32;
    #[link_ordinal(201)]
    fn SetErrorInfo(reserved: u32, info: *mut c_void) -> i32;
}

#[link(name = "user32", kind = "raw-dylib")]
unsafe extern "system" {
    fn PostThreadMessageW(thread: u32, message: u32, wparam: usize, lparam: isize) -> i32;
    fn PeekMessageW(msg: *mut [u64; 6], window: Handle, first: u32, last: u32, remove: u32) -> i32;
    fn SetWindowsHookExW(kind: i32, proc: *const c_void, module: Handle, thread: u32) -> Handle;
    fn UnhookWindowsHookEx(hook: Handle) -> i32;
    fn LoadStringW(module: Handle, id: u32, into: *mut u16, room: i32) -> i32;
}

const WAIT_TIMEOUT: u32 = 0x102;
const WAIT_IO_COMPLETION: u32 = 0xC0;

pub fn run() {
    section(b"the thread pool");
    thread_pool();
    section(b"completion ports");
    completion_ports();
    section(b"APCs and alertable waits");
    apcs();
    section(b"event tracing");
    tracing();
    section(b"API set names");
    api_sets();
    section(b"counted strings, modules, time zones, odds and ends");
    odds_and_ends();
}

// ---- the thread pool -----------------------------------------------------------

static WORK_RUNS: AtomicU32 = AtomicU32::new(0);
static TIMER_RUNS: AtomicU32 = AtomicU32::new(0);
static WAIT_RESULT: AtomicU32 = AtomicU32::new(0xFFFF);
static WAIT_RUNS: AtomicU32 = AtomicU32::new(0);
static GATE: AtomicUsize = AtomicUsize::new(0);

unsafe extern "system" fn count_work(_i: *mut c_void, ctx: usize, _w: *mut c_void) {
    unsafe { (*(ctx as *const AtomicU32)).fetch_add(1, Ordering::SeqCst) };
}

unsafe extern "system" fn gated_work(_i: *mut c_void, _ctx: usize, _w: *mut c_void) {
    // The first run blocks until the gate opens; the others would not.
    let n = WORK_RUNS.fetch_add(1, Ordering::SeqCst);
    if n == 0 {
        unsafe { WaitForSingleObject(GATE.load(Ordering::SeqCst) as Handle, 2000) };
    }
}

unsafe extern "system" fn count_timer(_i: *mut c_void, _ctx: usize, _t: *mut c_void) {
    TIMER_RUNS.fetch_add(1, Ordering::SeqCst);
}

unsafe extern "system" fn note_wait(_i: *mut c_void, _ctx: usize, _w: *mut c_void, result: u32) {
    WAIT_RESULT.store(result, Ordering::SeqCst);
    WAIT_RUNS.fetch_add(1, Ordering::SeqCst);
}

unsafe extern "system" fn signal_on_return(instance: *mut c_void, ctx: usize) {
    unsafe { SetEventWhenCallbackReturns(instance, ctx as Handle) };
}

unsafe extern "system" fn open_gate_later(_: *mut c_void) -> u32 {
    unsafe {
        Sleep(50);
        SetEvent(GATE.load(Ordering::SeqCst) as Handle);
    }
    0
}

/// A `TP_CALLBACK_ENVIRON_V3` naming a pool and a cleanup group.
fn environment(pool: *mut c_void, group: *mut c_void) -> [u64; 9] {
    let mut env = [0u64; 9];
    env[0] = 3; // Version
    env[1] = pool as u64;
    env[2] = group as u64;
    env[7] = 1u64 << 32; // CallbackPriority normal, at 60
    env[8] = 72; // Size
    env
}

fn wait_until(what: impl Fn() -> bool, ms: u32) -> bool {
    for _ in 0..ms {
        if what() {
            return true;
        }
        unsafe { Sleep(1) };
    }
    what()
}

fn thread_pool() {
    unsafe {
        // Work, five times, on the default pool.
        let counter = AtomicU32::new(0);
        let work = CreateThreadpoolWork(count_work as *const () as usize, &counter as *const _ as usize, core::ptr::null());
        check(!work.is_null(), b"CreateThreadpoolWork makes a work object");
        for _ in 0..5 {
            SubmitThreadpoolWork(work);
        }
        WaitForThreadpoolWorkCallbacks(work, 0);
        check_val(counter.load(Ordering::SeqCst) == 5,
                  b"five submissions run five callbacks, all done when WaitForThreadpoolWorkCallbacks returns",
                  counter.load(Ordering::SeqCst) as u64);
        CloseThreadpoolWork(work);

        // Cancellation, on a pool of one thread: the first callback holds
        // the thread while three more are queued; waiting with cancel
        // drops the three and waits for the first.
        let pool = CreateThreadpool(core::ptr::null_mut());
        check(!pool.is_null(), b"CreateThreadpool makes a pool");
        SetThreadpoolThreadMaximum(pool, 1);
        check(SetThreadpoolThreadMinimum(pool, 1) != 0, b"SetThreadpoolThreadMinimum starts its thread");
        let env = environment(pool, core::ptr::null_mut());
        GATE.store(CreateEventW(core::ptr::null_mut(), 1, 0, core::ptr::null()) as usize, Ordering::SeqCst);
        WORK_RUNS.store(0, Ordering::SeqCst);
        let gated = CreateThreadpoolWork(gated_work as *const () as usize, 0, env.as_ptr() as *const u8);
        SubmitThreadpoolWork(gated);
        wait_until(|| WORK_RUNS.load(Ordering::SeqCst) == 1, 1000);
        for _ in 0..3 {
            SubmitThreadpoolWork(gated);
        }
        let opener = CreateThread(core::ptr::null_mut(), 0, open_gate_later as *const () as usize, core::ptr::null_mut(), 0,
                                  core::ptr::null_mut());
        WaitForThreadpoolWorkCallbacks(gated, 1);
        let runs = WORK_RUNS.load(Ordering::SeqCst);
        Sleep(30);
        check_val(runs == 1 && WORK_RUNS.load(Ordering::SeqCst) == 1,
                  b"waiting with cancel drops the queued callbacks and waits for the running one",
                  WORK_RUNS.load(Ordering::SeqCst) as u64);
        WaitForSingleObject(opener, 3000);
        CloseHandle(opener);
        CloseThreadpoolWork(gated);
        CloseHandle(GATE.load(Ordering::SeqCst) as Handle);

        // A one-shot timer 20 ms out fires once.
        TIMER_RUNS.store(0, Ordering::SeqCst);
        let timer = CreateThreadpoolTimer(count_timer as *const () as usize, 0, core::ptr::null());
        let due: i64 = -20 * 10_000;
        SetThreadpoolTimer(timer, &due, 0, 0);
        check(IsThreadpoolTimerSet(timer) != 0, b"a timer that was set says so");
        wait_until(|| TIMER_RUNS.load(Ordering::SeqCst) >= 1, 1000);
        Sleep(60);
        check_val(TIMER_RUNS.load(Ordering::SeqCst) == 1, b"a one-shot timer fires exactly once",
                  TIMER_RUNS.load(Ordering::SeqCst) as u64);
        check(IsThreadpoolTimerSet(timer) == 0, b"and is no longer set afterwards");
        // Periodic: fires repeatedly, and stops when cleared.
        TIMER_RUNS.store(0, Ordering::SeqCst);
        let now: i64 = -1;
        SetThreadpoolTimer(timer, &now, 10, 0);
        let repeated = wait_until(|| TIMER_RUNS.load(Ordering::SeqCst) >= 3, 2000);
        SetThreadpoolTimer(timer, core::ptr::null(), 0, 0);
        WaitForThreadpoolTimerCallbacks(timer, 1);
        let stopped_at = TIMER_RUNS.load(Ordering::SeqCst);
        Sleep(50);
        check(repeated, b"a periodic timer fires again and again");
        check_val(TIMER_RUNS.load(Ordering::SeqCst) == stopped_at, b"and not once it is cleared",
                  TIMER_RUNS.load(Ordering::SeqCst) as u64);
        CloseThreadpoolTimer(timer);

        // A wait on an auto-reset event: fires once when it is set, and
        // takes the signal.
        let event = CreateEventW(core::ptr::null_mut(), 0, 0, core::ptr::null());
        let wait = CreateThreadpoolWait(note_wait as *const () as usize, 0, core::ptr::null());
        WAIT_RUNS.store(0, Ordering::SeqCst);
        SetThreadpoolWait(wait, event, core::ptr::null());
        Sleep(20);
        check(WAIT_RUNS.load(Ordering::SeqCst) == 0, b"a wait does not fire before its handle is signalled");
        SetEvent(event);
        wait_until(|| WAIT_RUNS.load(Ordering::SeqCst) == 1, 1000);
        WaitForThreadpoolWaitCallbacks(wait, 0);
        check(WAIT_RUNS.load(Ordering::SeqCst) == 1 && WAIT_RESULT.load(Ordering::SeqCst) == 0,
              b"it fires once with WAIT_OBJECT_0 when the handle is signalled");
        check(WaitForSingleObject(event, 0) == WAIT_TIMEOUT, b"and took the auto-reset event's signal");
        // A wait that times out.
        let timeout: i64 = -30 * 10_000;
        SetThreadpoolWait(wait, event, &timeout);
        wait_until(|| WAIT_RUNS.load(Ordering::SeqCst) == 2, 1000);
        check(WAIT_RUNS.load(Ordering::SeqCst) == 2 && WAIT_RESULT.load(Ordering::SeqCst) == WAIT_TIMEOUT,
              b"a wait whose timeout passes fires with WAIT_TIMEOUT");
        CloseThreadpoolWait(wait);

        // A simple callback, and an event set as it returns.
        let done = CreateEventW(core::ptr::null_mut(), 1, 0, core::ptr::null());
        check(TrySubmitThreadpoolCallback(signal_on_return as *const () as usize, done as usize, core::ptr::null()) != 0,
              b"TrySubmitThreadpoolCallback queues a callback");
        check(WaitForSingleObject(done, 2000) == 0, b"SetEventWhenCallbackReturns sets the event as it returns");
        CloseHandle(done);
        CloseHandle(event);

        // A cleanup group closes its members after their callbacks.
        let group = CreateThreadpoolCleanupGroup();
        let genv = environment(pool, group);
        let members = AtomicU32::new(0);
        let a = CreateThreadpoolWork(count_work as *const () as usize, &members as *const _ as usize, genv.as_ptr() as *const u8);
        let b = CreateThreadpoolWork(count_work as *const () as usize, &members as *const _ as usize, genv.as_ptr() as *const u8);
        SubmitThreadpoolWork(a);
        SubmitThreadpoolWork(b);
        SubmitThreadpoolWork(b);
        CloseThreadpoolCleanupGroupMembers(group, 0, core::ptr::null_mut());
        check_val(members.load(Ordering::SeqCst) == 3,
                  b"closing a cleanup group's members waits for their three callbacks",
                  members.load(Ordering::SeqCst) as u64);
        CloseThreadpoolCleanupGroup(group);
        CloseThreadpool(pool);
    }
}

// ---- completion ports ----------------------------------------------------------

static APC_LOG: AtomicU32 = AtomicU32::new(0);
static APC_THREAD: AtomicU32 = AtomicU32::new(0);

unsafe extern "system" fn apc_digit(data: usize) {
    // Appends a decimal digit, so the order the calls ran in is the
    // number they leave.
    let was = APC_LOG.load(Ordering::SeqCst);
    APC_LOG.store(was * 10 + data as u32, Ordering::SeqCst);
    APC_THREAD.store(unsafe { GetCurrentThreadId() }, Ordering::SeqCst);
}

fn completion_ports() {
    unsafe {
        let port = CreateIoCompletionPort(usize::MAX as Handle, core::ptr::null_mut(), 0, 0);
        check(!port.is_null(), b"CreateIoCompletionPort makes a port");
        let mut ovs = [[0u64; 4]; 3];
        for (i, ov) in ovs.iter_mut().enumerate() {
            PostQueuedCompletionStatus(port, 100 + i as u32, 7 + i, ov.as_mut_ptr() as *mut c_void);
        }
        let mut in_order = true;
        for (i, ov) in ovs.iter_mut().enumerate() {
            let (mut bytes, mut key, mut got) = (0u32, 0usize, core::ptr::null_mut());
            let ok = GetQueuedCompletionStatus(port, &mut bytes, &mut key, &mut got, 0);
            in_order &= ok != 0 && bytes == 100 + i as u32 && key == 7 + i && got == ov.as_mut_ptr() as *mut c_void;
        }
        check(in_order, b"posted packets come back in order with their bytes, keys and OVERLAPPEDs");
        let (mut bytes, mut key, mut got) = (0u32, 0usize, 1 as *mut c_void);
        set_last_error(0);
        let ok = GetQueuedCompletionStatus(port, &mut bytes, &mut key, &mut got, 20);
        check_val(ok == 0 && got.is_null() && last_error() == 258,
                  b"an empty port times out: FALSE, a null OVERLAPPED, WAIT_TIMEOUT", last_error() as u64);
        // Several at once.
        PostQueuedCompletionStatus(port, 1, 11, core::ptr::null_mut());
        PostQueuedCompletionStatus(port, 2, 12, core::ptr::null_mut());
        let mut entries = [0u64; 4 * 4];
        let mut removed = 0u32;
        let ok = GetQueuedCompletionStatusEx(port, entries.as_mut_ptr(), 4, &mut removed, 0, 0);
        check(ok != 0 && removed == 2 && entries[0] == 11 && entries[4] == 12
                  && entries[3] as u32 == 1 && entries[7] as u32 == 2,
              b"GetQueuedCompletionStatusEx takes both packets in one call");
        // Alertable: an APC instead of a packet.
        APC_LOG.store(0, Ordering::SeqCst);
        QueueUserAPC(apc_digit as *const () as usize, GetCurrentThread(), 5);
        set_last_error(0);
        let ok = GetQueuedCompletionStatusEx(port, entries.as_mut_ptr(), 4, &mut removed, 1000, 1);
        check(ok == 0 && removed == 0 && last_error() == WAIT_IO_COMPLETION && APC_LOG.load(Ordering::SeqCst) == 5,
              b"an alertable GetQueuedCompletionStatusEx runs the APC and says WAIT_IO_COMPLETION");

        // A file associated with the port: an overlapped read posts its
        // completion with the file's key.
        let mut path = [0u16; 260];
        GetModuleFileNameW(core::ptr::null_mut(), path.as_mut_ptr(), 260);
        let file = CreateFileW(path.as_ptr(), 0x8000_0000, 1, core::ptr::null_mut(), 3, 0x4000_0000,
                               core::ptr::null_mut());
        check(file as isize != -1, b"the program's own file opens for overlapped reading");
        if file as isize != -1 {
            check(CreateIoCompletionPort(file, port, 77, 0) == port, b"and associates with the port");
            set_last_error(0);
            check(CreateIoCompletionPort(file, port, 78, 0).is_null() && last_error() == 87,
                  b"a second association is ERROR_INVALID_PARAMETER");
            let mut ov = [0u64; 4];
            let mut buf = [0u8; 2];
            let read = ReadFile(file, buf.as_mut_ptr(), 2, core::ptr::null_mut(), ov.as_mut_ptr() as *mut usize);
            let (mut bytes, mut key, mut got) = (0u32, 0usize, core::ptr::null_mut());
            let ok = GetQueuedCompletionStatus(port, &mut bytes, &mut key, &mut got, 1000);
            check(read != 0 && ok != 0 && key == 77 && bytes == 2 && got == ov.as_mut_ptr() as *mut c_void
                      && buf == *b"MZ" && ov[0] == 0 && ov[1] == 2,
                  b"an overlapped read on it posts a packet with the file's key, the count and the OVERLAPPED");
            check(SetFileCompletionNotificationModes(file, 1) != 0,
                  b"FILE_SKIP_COMPLETION_PORT_ON_SUCCESS is accepted");
            let read = ReadFile(file, buf.as_mut_ptr(), 2, core::ptr::null_mut(), ov.as_mut_ptr() as *mut usize);
            let ok = GetQueuedCompletionStatus(port, &mut bytes, &mut key, &mut got, 0);
            check(read != 0 && ok == 0 && got.is_null(), b"and then a read that succeeds at once posts nothing");
            CloseHandle(file);
        }
        check(CloseHandle(port) != 0, b"the port closes");
        let mut caps = [0u32; 5];
        check(QueryIoRingCapabilities(caps.as_mut_ptr()) == 0x8000_4001u32 as i32 && caps[0] == 0,
              b"QueryIoRingCapabilities says E_NOTIMPL and IORING_VERSION_INVALID");
    }
}

// ---- APCs ----------------------------------------------------------------------

static OTHER_RESULT: AtomicU32 = AtomicU32::new(0);
static OTHER_ID: AtomicU32 = AtomicU32::new(0);

unsafe extern "system" fn sleep_alertably(_: *mut c_void) -> u32 {
    OTHER_ID.store(unsafe { GetCurrentThreadId() }, Ordering::SeqCst);
    OTHER_RESULT.store(unsafe { SleepEx(5000, 1) }, Ordering::SeqCst);
    0
}

fn apcs() {
    unsafe {
        APC_LOG.store(0, Ordering::SeqCst);
        for d in 1..=3 {
            QueueUserAPC(apc_digit as *const () as usize, GetCurrentThread(), d);
        }
        Sleep(10);
        check(APC_LOG.load(Ordering::SeqCst) == 0, b"queued APCs do not run during a plain Sleep");
        let event = CreateEventW(core::ptr::null_mut(), 1, 1, core::ptr::null());
        check(WaitForSingleObjectEx(event, 0, 1) == 0 && APC_LOG.load(Ordering::SeqCst) == 0,
              b"an alertable wait on a signalled object takes the object first");
        let r = SleepEx(0, 1);
        check_val(r == WAIT_IO_COMPLETION && APC_LOG.load(Ordering::SeqCst) == 123,
                  b"SleepEx alertable runs all three, in order, and says WAIT_IO_COMPLETION",
                  APC_LOG.load(Ordering::SeqCst) as u64);
        check(SleepEx(0, 1) == 0, b"with nothing queued it is a plain sleep");
        let unset = CreateEventW(core::ptr::null_mut(), 1, 0, core::ptr::null());
        check(WaitForSingleObjectEx(unset, 10, 1) == WAIT_TIMEOUT, b"and an alertable wait still times out");
        CloseHandle(event);
        CloseHandle(unset);

        // To another thread, asleep alertably: it wakes, runs it on
        // itself, and returns WAIT_IO_COMPLETION.
        OTHER_ID.store(0, Ordering::SeqCst);
        OTHER_RESULT.store(0, Ordering::SeqCst);
        let t = CreateThread(core::ptr::null_mut(), 0, sleep_alertably as *const () as usize, core::ptr::null_mut(), 0,
                             core::ptr::null_mut());
        wait_until(|| OTHER_ID.load(Ordering::SeqCst) != 0, 1000);
        Sleep(20);
        APC_LOG.store(0, Ordering::SeqCst);
        check(QueueUserAPC(apc_digit as *const () as usize, t, 9) != 0, b"QueueUserAPC to another thread succeeds");
        let finished = WaitForSingleObject(t, 2000) == 0;
        check(finished && OTHER_RESULT.load(Ordering::SeqCst) == WAIT_IO_COMPLETION
                  && APC_LOG.load(Ordering::SeqCst) == 9
                  && APC_THREAD.load(Ordering::SeqCst) == OTHER_ID.load(Ordering::SeqCst),
              b"its alertable SleepEx wakes at once, runs the APC on that thread, and says WAIT_IO_COMPLETION");
        CloseHandle(t);
    }
}

// ---- event tracing -------------------------------------------------------------

/// Called by a session that enables the provider, and there is none.
unsafe extern "system" fn enabled(_code: u32, _context: *const c_void, _size: *mut u32, _buffer: *const c_void) -> u32 {
    CALLED.store(1, core::sync::atomic::Ordering::Relaxed);
    0
}
static CALLED: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);

/// The calls from before Vista, which Chromium's logging still makes.
unsafe fn classic() {
    unsafe {
        let (control, class) = (*b"muninn-etw-old-1", *b"muninn-etw-old-2");
        let callback = enabled as *const c_void;
        let none: *const c_void = core::ptr::null();
        let wide: *const u16 = core::ptr::null();
        let mut h = 0xDEADu64;
        let r = [RegisterTraceGuidsW(none, none, control.as_ptr(), 0, core::ptr::null_mut(), wide, wide, &mut h),
                 RegisterTraceGuidsW(callback, none, core::ptr::null::<u8>(), 0, core::ptr::null_mut(), wide, wide, &mut h)];
        check_val(r == [87, 87] && h == 0xDEAD, b"RegisterTraceGuidsW wants a callback and a GUID", r[0] as u64);
        let mut classes = [[class.as_ptr() as u64, 0]];
        let r = RegisterTraceGuidsW(callback, none, control.as_ptr(), 1, classes.as_mut_ptr(), wide, wide, &mut h);
        check_val(r == 0 && h != 0 && h != 0xDEAD && classes[0][1] != 0 && CALLED.load(core::sync::atomic::Ordering::Relaxed) == 0,
                  b"  and gives a handle, one for the class too, and does not call back", r as u64);
        let mut header = [0u8; 48];
        header[0] = 48;
        let r = [TraceEvent(0, header.as_ptr()), TraceEvent(h, header.as_ptr()), TraceEvent(0, core::ptr::null::<u8>())];
        check_val(r == [6, 6, 87], b"TraceEvent: no session to send to, ERROR_INVALID_HANDLE", r[1] as u64);
        set_last_error(0xBEEF);
        let none = (GetTraceEnableLevel(0), last_error(), GetTraceEnableFlags(h), last_error());
        check_val(none == (0, 6, 0, 6), b"GetTraceEnableLevel and Flags: a handle that is no session's", none.1 as u64);
        set_last_error(0xBEEF);
        let told = (GetTraceEnableLevel(0x7_0003_0001), GetTraceEnableFlags(0x7_0003_0001), last_error());
        check_val(told == (3, 7, 0xBEEF), b"  and what a session's handle holds: level 3, flags 7", told.0 as u64);
        let mut buffer = [0u8; 48];
        buffer[0] = 48;
        buffer[8..16].copy_from_slice(&0x7_0003_0001u64.to_le_bytes());
        set_last_error(0xBEEF);
        let found = (GetTraceLoggerHandle(buffer.as_ptr()), last_error());
        check_val(found == (0x7_0003_0001, 0xBEEF), b"GetTraceLoggerHandle reads the session out of the buffer", found.0);
        buffer[0] = 47;
        let short = (GetTraceLoggerHandle(buffer.as_ptr()), last_error());
        let nothing = (GetTraceLoggerHandle(core::ptr::null::<u8>()), last_error());
        check_val(short == (u64::MAX, 24) && nothing == (u64::MAX, 87),
                  b"  a short buffer is ERROR_BAD_LENGTH, none ERROR_INVALID_PARAMETER", short.1 as u64);
        let r = [UnregisterTraceGuids(h), UnregisterTraceGuids(h), UnregisterTraceGuids(0)];
        check_val(r == [0, 6, 6], b"UnregisterTraceGuids, once", r[1] as u64);
    }
}

fn tracing() {
    unsafe {
        let provider: [u8; 16] = *b"muninn-etw-test!";
        let mut h = 0u64;
        check(EventRegister(provider.as_ptr(), core::ptr::null(), core::ptr::null(), &mut h) == 0 && h != 0,
              b"EventRegister succeeds with a handle");
        let descriptor = [0u8; 16];
        check(EventEnabled(h, descriptor.as_ptr()) == 0, b"no session has enabled it: EventEnabled is FALSE");
        check(EventWrite(h, descriptor.as_ptr(), 0, core::ptr::null()) == 0,
              b"EventWrite succeeds, delivered to nobody");
        check(EventWriteString(h, 4, 0, w!("hello").as_ptr()) == 0, b"EventWriteString succeeds");
        let traits = [3u8, 0, 0];
        check(EventSetInformation(h, 2, traits.as_ptr(), 3) == 0, b"EventSetInformation accepts the provider's traits");
        let mut size = 0u32;
        let mut list = [0u8; 16 * 16];
        let r = EnumerateTraceGuidsEx(0, core::ptr::null(), 0, list.as_mut_ptr(), list.len() as u32, &mut size);
        // Windows has more providers than fit here, and says how much it wanted.
        let listed = list[..list.len().min(size as usize)].chunks_exact(16).any(|guid| guid == provider);
        check(r == 0 && listed, b"EnumerateTraceGuidsEx lists the registered provider");
        classic();
        let mut id = *b"activity-id-0001";
        check(EventActivityIdControl(2, id.as_mut_ptr()) == 0, b"EventActivityIdControl sets the thread's id");
        let mut back = [0u8; 16];
        EventActivityIdControl(1, back.as_mut_ptr());
        check(back == *b"activity-id-0001", b"and gets it back");
        if hardware_random() {
            let mut a = [0u8; 16];
            let mut b = [0u8; 16];
            let ok = EventActivityIdControl(3, a.as_mut_ptr()) == 0 && EventActivityIdControl(3, b.as_mut_ptr()) == 0;
            check(ok && a != b && a != [0; 16], b"CREATE_ID makes a new id each time");
        } else {
            let mut a = [0u8; 16];
            check(EventActivityIdControl(3, a.as_mut_ptr()) == 31,
                  b"CREATE_ID refuses without a hardware random source (error 31)");
        }
        EventActivityIdControl(2, [0u8; 16].as_mut_ptr());
        check(EventUnregister(h) == 0, b"EventUnregister succeeds");
        check(EventUnregister(h) == 6, b"and a second time is ERROR_INVALID_HANDLE");
    }
}

// ---- API set names -------------------------------------------------------------

/// A `UNICODE_STRING` over a wide literal.
fn counted(text: &[u16]) -> [u64; 2] {
    let bytes = ((text.len() - 1) * 2) as u64;
    [bytes | (bytes + 2) << 16, text.as_ptr() as u64]
}

fn api_sets() {
    unsafe {
        let advapi = GetModuleHandleA(b"advapi32.dll\0".as_ptr());
        let set = LoadLibraryA(b"api-ms-win-core-registry-l1-1-0.dll\0".as_ptr());
        check(!advapi.is_null() && set == advapi, b"the registry set is advapi32.dll");
        check(GetModuleHandleA(b"api-ms-win-core-registry-l1-1-0\0".as_ptr()) == advapi,
              b"to GetModuleHandle too, without .dll");
        check(!set.is_null() && GetProcAddress(set, b"RegOpenKeyExW\0".as_ptr()) == GetProcAddress(advapi, b"RegOpenKeyExW\0".as_ptr()),
              b"and GetProcAddress through it finds advapi32's RegOpenKeyExW");
        check(LoadLibraryA(b"api-ms-win-eventing-provider-l1-1-0.dll\0".as_ptr()) == advapi,
              b"the eventing provider set is advapi32.dll");
        let combase = LoadLibraryA(b"combase.dll\0".as_ptr());
        check(!combase.is_null() && LoadLibraryA(b"api-ms-win-core-com-l1-1-0.dll\0".as_ptr()) == combase,
              b"the COM set is combase.dll");
        check(LoadLibraryA(b"api-ms-win-core-winrt-robuffer-l1-1-0.dll\0".as_ptr()) == combase,
              b"the WinRT buffer set is combase.dll (wintypes' on Windows, which is not here)");
        let version = LoadLibraryA(b"version.dll\0".as_ptr());
        check(!version.is_null() && LoadLibraryA(b"api-ms-win-core-version-l1-1-0.dll\0".as_ptr()) == version,
              b"the version set is version.dll");
        // Which of Windows' libraries a set's name is the name of: the
        // thread pool's is kernelbase and the I/O set's kernel32, and the
        // two are not one library.
        let kernel32 = GetModuleHandleA(b"kernel32.dll\0".as_ptr());
        let kernelbase = GetModuleHandleA(b"kernelbase.dll\0".as_ptr());
        check(!kernelbase.is_null() && kernelbase != kernel32
                  && GetModuleHandleA(b"api-ms-win-core-threadpool-l1-2-0.dll\0".as_ptr()) == kernelbase
                  && GetModuleHandleA(b"api-ms-win-core-io-l1-1-0.dll\0".as_ptr()) == kernel32,
              b"the thread-pool set is kernelbase's and the I/O set kernel32's");
        let mut present = 9u8;
        let registry = counted(w!("api-ms-win-core-registry-l1-1-0"));
        check(ApiSetQueryApiSetPresence(registry.as_ptr() as *const u8, &mut present) == 0 && present == 1,
              b"ApiSetQueryApiSetPresence: the registry set is present");
        let made_up = counted(w!("api-ms-win-core-nonexistent-l1-1-0"));
        let (mut known, mut here) = (9u8, 9u8);
        check(ApiSetQueryApiSetPresenceEx(made_up.as_ptr() as *const u8, &mut known, &mut here) == 0
                  && known == 0 && here == 0,
              b"a set the schema does not name is neither in it nor present");
        let elsewhere = counted(w!("api-ms-onecoreuap-print-render-l1-1-0"));
        check(ApiSetQueryApiSetPresenceEx(elsewhere.as_ptr() as *const u8, &mut known, &mut here) == 0
                  && known == 1 && here == 0,
              b"a set whose host is not on this system is in the schema and not present");
        check(LoadLibraryA(b"api-ms-onecoreuap-print-render-l1-1-0.dll\0".as_ptr()).is_null(),
              b"and LoadLibrary of it fails");
    }
}

// ---- odds and ends -------------------------------------------------------------

static REFS: AtomicU32 = AtomicU32::new(0);

unsafe extern "system" fn fake_query(_this: *mut c_void, _iid: *const u8, out: *mut *mut c_void) -> i32 {
    unsafe { *out = core::ptr::null_mut() };
    0x8000_4002u32 as i32
}
unsafe extern "system" fn fake_add_ref(_this: *mut c_void) -> u32 {
    REFS.fetch_add(1, Ordering::SeqCst) + 1
}
unsafe extern "system" fn fake_release(_this: *mut c_void) -> u32 {
    REFS.fetch_sub(1, Ordering::SeqCst) - 1
}

fn odds_and_ends() {
    unsafe {
        // Counted strings.
        let mut ansi = [0u64; 2];
        RtlInitAnsiString(ansi.as_mut_ptr() as *mut u8, b"hello\0".as_ptr());
        check(ansi[0] as u16 == 5 && (ansi[0] >> 16) as u16 == 6, b"RtlInitAnsiString: length 5, room 6");
        let mut wide = [0u64; 2];
        let r = RtlAnsiStringToUnicodeString(wide.as_mut_ptr() as *mut u8, ansi.as_ptr() as *const u8, 1);
        check(r == 0 && wide[0] as u16 == 10 && wide_eq(wide[1] as *const u16, "hello"),
              b"RtlAnsiStringToUnicodeString allocates and converts, terminated");
        RtlFreeUnicodeString(wide.as_mut_ptr() as *mut u8);
        check(wide[0] == 0 && wide[1] == 0, b"RtlFreeUnicodeString empties it");
        let mut small = [0u16; 2];
        let mut fixed = [(4u64) << 16, small.as_mut_ptr() as u64];
        check(RtlAnsiStringToUnicodeString(fixed.as_mut_ptr() as *mut u8, ansi.as_ptr() as *const u8, 0)
                  == 0x8000_0005u32 as i32,
              b"into a buffer too small it is STATUS_BUFFER_OVERFLOW");

        // The module list.
        let mut info = [0u8; 24];
        let me = GetModuleHandleW(core::ptr::null());
        let ok = K32GetModuleInformation(usize::MAX as Handle, core::ptr::null_mut(), info.as_mut_ptr(), 24);
        let base = u64::from_le_bytes(info[0..8].try_into().unwrap());
        let size = u32::from_le_bytes(info[8..12].try_into().unwrap());
        check(ok != 0 && base == me as u64 && size > 0x1000, b"K32GetModuleInformation: the program's base and size");
        let mut name = [0u16; 64];
        let n = K32GetModuleBaseNameW(usize::MAX as Handle, core::ptr::null_mut(), name.as_mut_ptr(), 64) as usize;
        let lower: [u16; 4] = core::array::from_fn(|i| if n >= 4 { name[n - 4 + i] | 0x20 } else { 0 });
        check(n > 4 && lower == [b'.' as u16 | 0x20, b'e' as u16, b'x' as u16, b'e' as u16],
              b"K32GetModuleBaseNameW: the program's name ends .exe");

        // Version, locale, time zones, times.
        check_val(GetVersion() == 0x4A65_000A, b"GetVersion packs 10.0.19045", GetVersion() as u64);
        check(GetThreadLocale() == 0x0409, b"GetThreadLocale is US English, as GetUserDefaultLCID");
        let mut dynamic = [0u8; 432];
        let r = GetDynamicTimeZoneInformation(dynamic.as_mut_ptr());
        check(r == 0 && wide_eq(dynamic.as_ptr().add(4) as *const u16, "UTC")
                  && wide_eq(dynamic.as_ptr().add(172) as *const u16, "UTC"),
              b"GetDynamicTimeZoneInformation: UTC, key UTC, no daylight time");
        let mut tz = [0u8; 172];
        check(GetTimeZoneInformationForYear(2026, core::ptr::null(), tz.as_mut_ptr()) != 0
                  && tz[0..4] == [0, 0, 0, 0],
              b"GetTimeZoneInformationForYear: UTC, no bias");
        let mut other = [0u8; 432];
        for (i, &c) in b"Pacific Standard Time".iter().enumerate() {
            other[172 + 2 * i] = c;
        }
        set_last_error(0);
        check(GetTimeZoneInformationForYear(2026, other.as_ptr(), tz.as_mut_ptr()) == 0 && last_error() == 2,
              b"a zone this system does not have is ERROR_FILE_NOT_FOUND");
        let (mut idle, mut kernel, mut user) = (0u64, 0u64, 0u64);
        set_last_error(0);
        check(GetSystemTimes(&mut idle, &mut kernel, &mut user) == 0 && last_error() == 50,
              b"GetSystemTimes refuses: the kernel keeps no idle and busy times");
        let mut old = 7u32;
        check(SetThreadErrorMode(1, &mut old) != 0 && old == 0 && GetThreadErrorMode() == 1,
              b"SetThreadErrorMode keeps the thread's mode");
        SetThreadErrorMode(0, core::ptr::null_mut());
        set_last_error(0);
        check(SetThreadErrorMode(4, core::ptr::null_mut()) == 0 && last_error() == 87,
              b"and refuses a mode Windows does not define");
        let block = LocalAlloc(0, 16);
        *block = 0x5A;
        let grown = LocalReAlloc(block, 4096, 2);
        check(!grown.is_null() && *grown == 0x5A, b"LocalReAlloc with LMEM_MOVEABLE grows a block, keeping it");
        LocalFree(grown as *mut c_void);

        // The user.
        let mut user_name = [0u16; 32];
        let mut size = 32u32;
        let mut env = [0u16; 32];
        let env_n = GetEnvironmentVariableW(w!("USERNAME").as_ptr(), env.as_mut_ptr(), 32);
        check(GetUserNameW(user_name.as_mut_ptr(), &mut size) != 0 && size == 7
                  && wide_eq(user_name.as_ptr(), "muninn") && env_n == 6 && wide_eq(env.as_ptr(), "muninn"),
              b"GetUserNameW and USERNAME agree: muninn");

        // The thread's error object, by ordinal.
        let table: [usize; 3] = [fake_query as *const () as usize, fake_add_ref as *const () as usize, fake_release as *const () as usize];
        let object: [usize; 1] = [table.as_ptr() as usize];
        REFS.store(1, Ordering::SeqCst);
        let obj = object.as_ptr() as *mut c_void;
        check(SetErrorInfo(0, obj) == 0 && REFS.load(Ordering::SeqCst) == 2, b"SetErrorInfo (#201) takes a reference");
        let mut got = core::ptr::null_mut();
        check(GetErrorInfo(0, &mut got) == 0 && got == obj, b"GetErrorInfo (#200) hands it back");
        check(GetErrorInfo(0, &mut got) == 1 && got.is_null(), b"and then there is none: S_FALSE");
        fake_release(obj);

        // Thread messages, hooks, strings.
        let me_id = GetCurrentThreadId();
        check(PostThreadMessageW(me_id, 0x0405, 7, 9) != 0, b"PostThreadMessageW to this thread is queued");
        let mut msg = [0u64; 6];
        let mut found = false;
        for _ in 0..64 {
            if PeekMessageW(&mut msg, core::ptr::null_mut(), 0, 0, 1) == 0 {
                break;
            }
            if msg[1] as u32 == 0x0405 && msg[2] == 7 && msg[3] == 9 && msg[0] == 0 {
                found = true;
                break;
            }
        }
        check(found, b"and PeekMessageW finds it with no window");
        // A hook on this thread's own messages (vlc.rs has what it is
        // told and when).
        let hook = SetWindowsHookExW(3, fake_query as *const c_void, core::ptr::null_mut(), me_id);
        check(!hook.is_null() && UnhookWindowsHookEx(hook) != 0,
              b"SetWindowsHookExW(WH_GETMESSAGE) on this thread, and it is taken off again");
        let mut text = [0u16; 16];
        set_last_error(0);
        check(LoadStringW(core::ptr::null_mut(), 1, text.as_mut_ptr(), 16) == 0 && last_error() == 1814,
              b"LoadStringW of a string the program does not have is ERROR_RESOURCE_NAME_NOT_FOUND");
    }
}
