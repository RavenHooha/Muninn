//! Jobs: programs taken together, to be counted, limited and ended.
//!
//! Every expectation holds on Windows, where this was run to check it.

use crate::family::{is, start, Handle, How, Made, Security, Words, GOES};
use crate::{check, check_val, last_error, section, set_last_error, w};
use core::ffi::c_void;
use core::ptr::{null, null_mut};

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn AssignProcessToJobObject(job: Handle, process: Handle) -> i32;
    fn CloseHandle(h: Handle) -> i32;
    fn CreateEventW(security: *const Security, manual: i32, set: i32, name: *const u16) -> Handle;
    fn CreateJobObjectW(security: *const Security, name: *const u16) -> Handle;
    fn DuplicateHandle(from: Handle, h: Handle, to: Handle, made: *mut Handle, access: u32, inherit: i32, options: u32) -> i32;
    fn ExitProcess(code: u32) -> !;
    fn GetCurrentProcess() -> Handle;
    fn GetHandleInformation(h: Handle, flags: *mut u32) -> i32;
    fn IsProcessInJob(process: Handle, job: Handle, is: *mut i32) -> i32;
    fn OpenProcess(access: u32, inherit: i32, id: u32) -> Handle;
    fn QueryInformationJobObject(job: Handle, class: u32, into: *mut c_void, size: u32, got: *mut u32) -> i32;
    fn SetInformationJobObject(job: Handle, class: u32, from: *const c_void, size: u32) -> i32;
    fn Sleep(ms: u32);
    fn TerminateJobObject(job: Handle, code: u32) -> i32;
    fn TerminateProcess(h: Handle, code: u32) -> i32;
    fn WaitForSingleObject(h: Handle, ms: u32) -> u32;
    fn GetProcAddress(module: Handle, name: *const u8) -> *const c_void;
    fn LoadLibraryW(name: *const u16) -> Handle;
    fn QueryUnbiasedInterruptTime(time: *mut u64) -> i32;
}

const TIMEOUT: u32 = 0x102;
const ACCOUNTING: u32 = 1;
const BASIC_LIMITS: u32 = 2;
const PROCESS_LIST: u32 = 3;
const UI_LIMITS: u32 = 4;
const EXTENDED_LIMITS: u32 = 9;
const ACTIVE_PROCESS: u32 = 8;
const BREAKAWAY_OK: u32 = 0x800;
const KILL_ON_JOB_CLOSE: u32 = 0x2000;
const CREATE_SUSPENDED: u32 = 4;
/// Without a console of its own, whose program Windows would count too.
const DETACHED_PROCESS: u32 = 8;
const CREATE_BREAKAWAY_FROM_JOB: u32 = 0x0100_0000;

/// JOBOBJECT_EXTENDED_LIMIT_INFORMATION: its flags are at 16 bytes and how
/// many may be active at 40. The basic one is the first 64 bytes.
type Limits = [u32; 36];

fn limits(flags: u32, active: u32) -> Limits {
    let mut l = [0; 36];
    l[4] = flags;
    l[10] = active;
    l
}

fn answer(ok: i32) -> u64 {
    if ok != 0 { 1 } else { 1000 + last_error() as u64 }
}

unsafe fn limit(job: Handle, flags: u32, active: u32) -> u64 {
    set_last_error(777);
    answer(unsafe { SetInformationJobObject(job, EXTENDED_LIMITS, limits(flags, active).as_ptr() as *const c_void, 144) })
}

/// JOBOBJECT_BASIC_ACCOUNTING_INFORMATION: at 9, 10 and 11 how many there
/// ever were, there are, and were ended for going past a limit.
unsafe fn counted(job: Handle) -> (u32, u32, u32) {
    let mut a = [0u32; 12];
    unsafe { QueryInformationJobObject(job, ACCOUNTING, a.as_mut_ptr() as *mut c_void, 48, null_mut()) };
    (a[9], a[10], a[11])
}

unsafe fn is_in(process: Handle, job: Handle) -> i32 {
    let mut is = -1;
    unsafe { IsProcessInJob(process, job, &mut is) };
    is
}

const HERE: usize = 0;
const GO: usize = 1;
const SECOND: usize = 2;
const ERROR: usize = 3;
/// What it starts its own child with.
const FLAGS: usize = 4;

pub fn child() {
    let parent = is(b" jobs-parent ");
    if !parent && !is(b" jobs-child ") {
        return;
    }
    unsafe {
        let Some(words) = Words::new(w!("apitestJobs"), true) else { ExitProcess(99) };
        if parent {
            let (error, made) = start(&How { what: b" jobs-child ", flags: DETACHED_PROCESS | words.get(FLAGS) as u32, ..How::USUAL });
            words.set(SECOND, made.process_id as u64);
            words.set(ERROR, error as u64);
            words.set(HERE, 1);
        }
        while words.get(GO) == 0 {
            Sleep(1);
        }
        ExitProcess(words.get(GO) as u32);
    }
}

unsafe fn begin(words: &Words, what: &[u8], flags: u32, jobs: Option<&[Handle]>) -> (u32, Made) {
    words.set(HERE, 0);
    words.set(GO, 0);
    unsafe { start(&How { what, flags: DETACHED_PROCESS | flags, jobs, ..How::USUAL }) }
}

unsafe fn over(process: Handle) -> u32 {
    let mut code = 0;
    unsafe {
        if WaitForSingleObject(process, 10_000) != 0 {
            return 999;
        }
        crate::family::exit_code(process, &mut code);
    }
    code
}

unsafe fn done(made: Made) {
    unsafe {
        CloseHandle(made.process);
        CloseHandle(made.thread);
    }
}

unsafe fn objects() {
    unsafe {
        let name = w!("apitestJob");
        set_last_error(777);
        let job = CreateJobObjectW(&GOES, name.as_ptr());
        let first = last_error();
        let again = CreateJobObjectW(null(), name.as_ptr());
        let mut flags = 0;
        GetHandleInformation(job, &mut flags);
        check_val(!job.is_null() && first == 0 && last_error() == 183 && flags == 1, b"a job with a name, twice", last_error() as u64);
        set_last_error(777);
        let e = CreateEventW(null(), 0, 0, name.as_ptr());
        check_val(e.is_null() && last_error() == 6, b"which an event then cannot have", last_error() as u64);
        CloseHandle(again);

        let mut l: Limits = [7; 36];
        let mut got = 0;
        let ok = answer(QueryInformationJobObject(job, EXTENDED_LIMITS, l.as_mut_ptr() as *mut c_void, 144, &mut got));
        check_val(ok == 1 && got == 144 && l[4] == 0 && l[14] == 0x20 && l[15] == 5, b"no limits at first", ok);
        check_val(limit(job, KILL_ON_JOB_CLOSE | ACTIVE_PROCESS, 3) == 1, b"KILL_ON_JOB_CLOSE and so many processes", 0);
        QueryInformationJobObject(job, EXTENDED_LIMITS, l.as_mut_ptr() as *mut c_void, 144, null_mut());
        check_val(l[4] == KILL_ON_JOB_CLOSE | ACTIVE_PROCESS && l[10] == 3 && l[14] == 0x20 && l[15] == 5, b"are what is said then",
                  (l[14] as u64) << 32 | l[4] as u64);
        let ok = answer(QueryInformationJobObject(job, BASIC_LIMITS, l.as_mut_ptr() as *mut c_void, 64, &mut got));
        check_val(ok == 1 && got == 64 && l[4] == KILL_ON_JOB_CLOSE | ACTIVE_PROCESS && l[10] == 3, b"the basic ones with the flags of all", l[4] as u64);
        let basic = limits(KILL_ON_JOB_CLOSE, 0);
        let ok = answer(SetInformationJobObject(job, BASIC_LIMITS, basic.as_ptr() as *const c_void, 64));
        let wrong = answer(SetInformationJobObject(job, EXTENDED_LIMITS, basic.as_ptr() as *const c_void, 100));
        check_val(ok == 1087 && wrong == 1024 && limit(job, 0x8000_0000, 0) == 1087,
                  b"one that is not basic there: ERROR_INVALID_PARAMETER. A wrong size: ERROR_BAD_LENGTH", ok << 32 | wrong);
        let none = limits(0, 0);
        let ok = answer(SetInformationJobObject(job, BASIC_LIMITS, none.as_ptr() as *const c_void, 64));
        QueryInformationJobObject(job, EXTENDED_LIMITS, l.as_mut_ptr() as *mut c_void, 144, null_mut());
        check_val(ok == 1 && l[4] == KILL_ON_JOB_CLOSE, b"and setting those leaves the others", l[4] as u64);
        let ui = 0x5Fu32;
        let mut now = 0u32;
        let ok = answer(SetInformationJobObject(job, UI_LIMITS, &raw const ui as *const c_void, 4));
        QueryInformationJobObject(job, UI_LIMITS, &raw mut now as *mut c_void, 4, null_mut());
        check_val(ok == 1 && now == ui, b"limits for what is on the screen", now as u64);
        let small = answer(QueryInformationJobObject(job, ACCOUNTING, l.as_mut_ptr() as *mut c_void, 40, null_mut()));
        let class = answer(QueryInformationJobObject(job, 99, l.as_mut_ptr() as *mut c_void, 4, null_mut()));
        check_val(small == 1024 && class == 1087, b"too small, and no such class", small << 32 | class);
        let kind = answer(TerminateJobObject(GetCurrentProcess(), 1));
        check_val(kind == 1006, b"a process is not a job", kind);
        check_val(WaitForSingleObject(job, 0) == TIMEOUT, b"it is not signalled", 0);
        let ended = answer(TerminateJobObject(job, 1));
        let now = WaitForSingleObject(job, 0);
        check_val(ended == 1 && now == 0, b"until it is ended, with nothing in it as well", now as u64);
        CloseHandle(job);
    }
}

unsafe fn together(words: &Words) {
    unsafe {
        let job = CreateJobObjectW(null(), null());
        let outer = CreateJobObjectW(null(), null());
        words.set(FLAGS, 0);
        let (error, made) = begin(words, b" jobs-parent ", CREATE_SUSPENDED, None);
        let p = made.process;
        check(error == 0 && is_in(p, job) == 0, b"a child in no job of ours");
        let put = answer(AssignProcessToJobObject(outer, p));
        let twice = answer(AssignProcessToJobObject(outer, p));
        let inner = answer(AssignProcessToJobObject(job, p));
        check_val(put == 1 && twice == 1 && inner == 1 && is_in(p, job) == 1 && is_in(p, outer) == 1 && is_in(p, null_mut()) == 1,
                  b"put in one, and in another inside it", put << 32 | inner);
        let weak = OpenProcess(0x1000, 0, made.process_id);
        let refused = answer(AssignProcessToJobObject(job, weak));
        check_val(refused == 1005 && is_in(weak, job) == 1, b"not by a handle that does not allow it, by which it can be asked", refused);
        CloseHandle(weak);
        crate::family::resume(made.thread);
        for _ in 0..10_000 {
            if words.get(HERE) != 0 {
                break;
            }
            Sleep(1);
        }
        let second = OpenProcess(0x10_1000, 0, words.get(SECOND) as u32);
        check_val(is_in(second, job) == 1 && is_in(second, outer) == 1 && counted(job) == (2, 2, 0),
                  b"what it starts is in them too", (counted(job).0 as u64) << 32 | counted(job).1 as u64);
        let mut list = [0u32; 8];
        let mut got = 0;
        let all = answer(QueryInformationJobObject(job, PROCESS_LIST, list.as_mut_ptr() as *mut c_void, 32, &mut got));
        let (one, two) = (made.process_id, words.get(SECOND) as u32);
        check_val(all == 1 && got == 24 && list[..2] == [2, 2] && (list[2] == one && list[4] == two || list[2] == two && list[4] == one),
                  b"their numbers", (got as u64) << 32 | list[0] as u64);
        let part = answer(QueryInformationJobObject(job, PROCESS_LIST, list.as_mut_ptr() as *mut c_void, 16, &mut got));
        check_val(part == 1234 && list[..2] == [2, 1], b"with room for one: ERROR_MORE_DATA, and that", part << 32 | list[1] as u64);
        let ended = answer(TerminateJobObject(job, 77));
        let codes = (over(p), over(second));
        check_val(ended == 1 && codes == (77, 77), b"ended together, with the code given", (codes.0 as u64) << 32 | codes.1 as u64);
        let (a, b) = (WaitForSingleObject(job, 1000), WaitForSingleObject(outer, 0));
        check_val(a == 0 && b == TIMEOUT, b"which signals the job, and not the one around it", (a as u64) << 32 | b as u64);
        let late = answer(AssignProcessToJobObject(job, p));
        check_val(counted(job) == (2, 0, 0) && is_in(p, job) == 1 && late == 1005, b"they were in it, and what has ended cannot be put in one", late);
        CloseHandle(second);
        done(made);
        CloseHandle(outer);
        CloseHandle(job);
    }
}

unsafe fn held_to(words: &Words) {
    unsafe {
        let job = CreateJobObjectW(null(), null());
        limit(job, KILL_ON_JOB_CLOSE, 0);
        let (error, made) = begin(words, b" jobs-child ", 0, Some(&[job]));
        check_val(error == 0 && is_in(made.process, job) == 1, b"started in a job by PROC_THREAD_ATTRIBUTE_JOB_LIST", error as u64);
        let mut second = null_mut();
        DuplicateHandle(GetCurrentProcess(), job, GetCurrentProcess(), &mut second, 0, 0, 2);
        CloseHandle(job);
        check(WaitForSingleObject(made.process, 50) == TIMEOUT, b"KILL_ON_JOB_CLOSE, and a handle that is left");
        CloseHandle(second);
        let code = over(made.process);
        check_val(code == 0, b"the last one closed ends it, with 0", code as u64);
        done(made);

        let job = CreateJobObjectW(null(), null());
        limit(job, ACTIVE_PROCESS, 1);
        words.set(FLAGS, 0);
        let (_, one) = begin(words, b" jobs-parent ", 0, Some(&[job]));
        for _ in 0..10_000 {
            if words.get(HERE) != 0 {
                break;
            }
            Sleep(1);
        }
        check_val(words.get(ERROR) == 1816, b"one process and no more: what it starts is refused with ERROR_NOT_ENOUGH_QUOTA", words.get(ERROR));
        let (_, two) = begin(words, b" jobs-child ", CREATE_SUSPENDED, None);
        let more = answer(AssignProcessToJobObject(job, two.process));
        check_val(more == 2816 && is_in(two.process, job) == 0 && WaitForSingleObject(two.process, 0) == TIMEOUT,
                  b"and so is one that is put in it, which goes on", more);
        TerminateProcess(two.process, 1);
        let (error, _) = start(&How { what: b" jobs-child ", flags: DETACHED_PROCESS, jobs: Some(&[job]), ..How::USUAL });
        check_val(error == 1816, b"or started in it", error as u64);
        TerminateJobObject(job, 1);
        over(one.process);
        done(one);
        done(two);
        CloseHandle(job);

        let job = CreateJobObjectW(null(), null());
        for (flags, error, inside) in [(0, 5, 0), (BREAKAWAY_OK, 0, 0)] {
            limit(job, flags, 0);
            words.set(FLAGS, CREATE_BREAKAWAY_FROM_JOB as u64);
            let (_, made) = begin(words, b" jobs-parent ", CREATE_SUSPENDED, Some(&[job]));
            crate::family::resume(made.thread);
            for _ in 0..10_000 {
                if words.get(HERE) != 0 {
                    break;
                }
                Sleep(1);
            }
            let second = OpenProcess(0x10_1001, 0, words.get(SECOND) as u32);
            let is = if second.is_null() { 0 } else { is_in(second, job) };
            check_val(words.get(ERROR) == error && is == inside, b"CREATE_BREAKAWAY_FROM_JOB, where that may be and where not",
                      words.get(ERROR) << 32 | is as u64);
            words.set(GO, 1);
            over(made.process);
            if !second.is_null() {
                TerminateProcess(second, 1);
                CloseHandle(second);
            }
            done(made);
        }
        CloseHandle(job);
        let bad = CreateEventW(null(), 0, 0, null());
        let (error, _) = start(&How { what: b" jobs-child ", flags: DETACHED_PROCESS, jobs: Some(&[bad]), ..How::USUAL });
        check_val(error == 6, b"a list with something that is no job: ERROR_INVALID_HANDLE", error as u64);
        CloseHandle(bad);
    }
}

unsafe fn compared() {
    unsafe {
        let base = LoadLibraryW(w!("kernelbase.dll").as_ptr());
        let at = |name: &core::ffi::CStr| GetProcAddress(base, name.as_ptr() as *const u8);
        let (same, precise) = (at(c"CompareObjectHandles"), at(c"QueryUnbiasedInterruptTimePrecise"));
        if !check(!same.is_null() && !precise.is_null(), b"two of kernelbase's") {
            return;
        }
        let same: unsafe extern "system" fn(Handle, Handle) -> i32 = core::mem::transmute(same);
        let precise: unsafe extern "system" fn(*mut u64) = core::mem::transmute(precise);
        let same = |a, b| {
            set_last_error(777);
            if same(a, b) != 0 { 1 } else { 1000 + last_error() as u64 }
        };
        let me = GetCurrentProcess();
        let mut two = null_mut();
        let named = w!("apitestJob.e");
        for one in [CreateEventW(null(), 0, 0, null()), CreateEventW(null(), 0, 0, named.as_ptr()), CreateJobObjectW(null(), null()),
                    crate::family::own_file()] {
            DuplicateHandle(me, one, me, &mut two, 0x0010_0000, 0, 0);
            let other = CreateEventW(null(), 0, 0, null());
            let all = [same(one, two), same(one, one), same(one, other), same(one, me)];
            check_val(all == [1, 1, 2656, 2656], b"CompareObjectHandles: a duplicate is the same thing, and nothing else",
                      all[0] << 32 | all[2]);
            CloseHandle(two);
            let gone = [same(one, two), same(null_mut(), one)];
            check_val(gone == [1006, 1006], b"what is no handle: ERROR_INVALID_HANDLE", gone[0] << 32 | gone[1]);
            CloseHandle(other);
            CloseHandle(one);
        }
        let open = OpenProcess(0x1000, 0, crate::family::own_id());
        let all = [same(me, me), same(me, open), same(me, -2isize as Handle)];
        check_val(all == [1, 1, 2656], b"this process, whichever way it is said", all[1] << 32 | all[2]);
        CloseHandle(open);

        let (mut a, mut b, mut c) = (0, 0, 0);
        QueryUnbiasedInterruptTime(&mut a);
        precise(&mut b);
        Sleep(20);
        precise(&mut c);
        check_val(b >= a && b - a < 1_000_000 && c - b >= 150_000 && c - b < 10_000_000,
                  b"QueryUnbiasedInterruptTimePrecise: the same clock, to the hundred nanoseconds", c - b);
    }
}

pub fn run() {
    let words = Words::new(w!("apitestJobs"), false);
    check(words.is_some(), b"a section both programs know by name");
    let Some(words) = words else { return };
    unsafe {
        section(b"jobs and their limits");
        objects();
        section(b"programs in one");
        together(&words);
        section(b"held to its limits");
        held_to(&words);
        section(b"whether two handles are one thing");
        compared();
    }
    words.done();
}
