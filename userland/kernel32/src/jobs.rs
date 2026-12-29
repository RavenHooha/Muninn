//! Jobs, which are the kernel's (kernel/src/job.rs), as Windows' calls have
//! them: a class of information at a time, each its own structure.
//!
//! What a job is held to is how many processes it may have, their leaving
//! it, and ending them with its last handle. Any other limit is kept and
//! told again, and the log says that nothing is held to it.

use super::*;

const SYS_JOB: u64 = 116;
const FAILED: u64 = 0xFFFF_FFFF_0000_0000;
const MAKE: u64 = 0;
const ASSIGN: u64 = 1;
const SET_LIMITS: u64 = 2;
const SET_SCREEN: u64 = 3;
const ABOUT: u64 = 4;
const LIST: u64 = 5;
const END: u64 = 6;
const IS_IN: u64 = 7;

const ERROR_BAD_LENGTH: u32 = 24;
const ERROR_NOT_SUPPORTED: u32 = 50;
const ERROR_MORE_DATA: u32 = 234;
const ERROR_NOACCESS: u32 = 998;

fn kernel(op: u64, job: u64, a: u64, b: u64) -> Result<u64, u32> {
    let answer = unsafe { call_four(SYS_JOB, op, job, a, b) };
    if answer & FAILED == FAILED { Err(answer as u32) } else { Ok(answer) }
}

fn said(done: Result<u64, u32>) -> i32 {
    match done {
        Ok(_) => 1,
        Err(code) => {
            set_error(code);
            0
        }
    }
}

/// JOBOBJECT_EXTENDED_LIMIT_INFORMATION: the flags are at 16 bytes and the
/// class of priority and of scheduling at 56 and 60. Its first 64 bytes are
/// the basic one.
const LIMITS: usize = 144;
type Limits = [u32; LIMITS / 4];
const BASIC: usize = 64;
const FLAGS: usize = 4;
const PRIORITY: usize = 14;
const SCHEDULING: usize = 15;

/// JOB_OBJECT_LIMIT_ACTIVE_PROCESS, _BREAKAWAY_OK, _SILENT_BREAKAWAY_OK and
/// _KILL_ON_JOB_CLOSE.
const HELD_TO: u32 = 0x8 | 0x800 | 0x1000 | 0x2000;
/// The flags the basic structure may have, and the extended one.
const KNOWN_BASIC: u32 = 0xFF;
const KNOWN: u32 = 0x7FFF;

/// As job.rs writes it.
#[repr(C)]
struct About {
    limits: Limits,
    screen: u32,
    ever: u32,
    active: u32,
    _pad: u32,
    spent: u64,
}

fn about(job: Handle) -> Result<About, u32> {
    let mut a = core::mem::MaybeUninit::<About>::zeroed();
    kernel(ABOUT, job as u64, a.as_mut_ptr() as u64, 0)?;
    Ok(unsafe { a.assume_init() })
}

unsafe fn create(security: *const c_void, name: &[u16], access: u32, inherit: bool, only_open: bool) -> Handle {
    #[repr(C)]
    struct Make {
        name: u64,
        name_length: u32,
        access: u32,
        inherit: u32,
        only_open: u32,
    }
    const EXISTED: u64 = 1 << 32;
    let inherit = inherit || unsafe { handles::inherits(security) };
    let made = sync::key(name).and_then(|name| {
        let ask = Make {
            name: name.as_ptr() as u64, name_length: name.len() as u32, access, inherit: inherit as u32, only_open: only_open as u32,
        };
        kernel(MAKE, &raw const ask as u64, 0, 0)
    });
    match made {
        Ok(h) => {
            if !only_open {
                set_error(if h & EXISTED != 0 { ERROR_ALREADY_EXISTS } else { ERROR_SUCCESS });
            }
            h as u32 as usize as Handle
        }
        Err(code) => {
            set_error(code);
            core::ptr::null_mut()
        }
    }
}

const JOB_OBJECT_ALL_ACCESS: u32 = 0x001F_003F;

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn CreateJobObjectW(security: *const c_void, name: *const u16) -> Handle {
    let name = if name.is_null() { &[] } else { unsafe { env::text(name) } };
    unsafe { create(security, name, JOB_OBJECT_ALL_ACCESS, false, false) }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn CreateJobObjectA(security: *const c_void, name: *const u8) -> Handle {
    if name.is_null() {
        return unsafe { CreateJobObjectW(security, core::ptr::null()) };
    }
    match unsafe { env::widened(name) } {
        Some(name) => unsafe { create(security, name.all(), JOB_OBJECT_ALL_ACCESS, false, false) },
        None => {
            set_error(ERROR_NOT_ENOUGH_MEMORY);
            core::ptr::null_mut()
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn OpenJobObjectW(access: u32, inherit: i32, name: *const u16) -> Handle {
    if name.is_null() {
        set_error(ERROR_INVALID_PARAMETER);
        return core::ptr::null_mut();
    }
    unsafe { create(core::ptr::null(), env::text(name), access, inherit != 0, true) }
}

#[unsafe(no_mangle)]
pub extern "win64" fn AssignProcessToJobObject(job: Handle, process: Handle) -> i32 {
    said(kernel(ASSIGN, job as u64, process as u64, 0))
}

#[unsafe(no_mangle)]
pub extern "win64" fn TerminateJobObject(job: Handle, code: u32) -> i32 {
    said(kernel(END, job as u64, code as u64, 0))
}

/// With no job, whether it is in any.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn IsProcessInJob(process: Handle, job: Handle, is: *mut i32) -> i32 {
    said(kernel(IS_IN, job as u64, process as u64, 0).inspect(|&answer| unsafe { is.write_unaligned(answer as i32) }))
}

fn log(what: &str, n: u32) {
    files::report(false, |l| {
        use core::fmt::Write;
        let _ = write!(l, "SetInformationJobObject: {} {:#x}, which nothing is held to", what, n);
    });
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn SetInformationJobObject(job: Handle, class: u32, from: *const c_void, size: u32) -> i32 {
    said(unsafe { set(job, class, from as *const u8, size as usize) })
}

unsafe fn set(job: Handle, class: u32, from: *const u8, size: usize) -> Result<u64, u32> {
    // JobObjectBasicLimitInformation, UIRestrictions and
    // ExtendedLimitInformation.
    let (bytes, known) = match class {
        2 => (BASIC, KNOWN_BASIC),
        4 => (4, 0),
        9 => (LIMITS, KNOWN),
        // JobObjectEndOfJobTimeInformation to JobObjectLimitViolation2,
        // and what came after: a completion port to be told by, groups,
        // the network, a share of the processor.
        5..=50 => {
            log("class", class);
            return Err(ERROR_NOT_SUPPORTED);
        }
        _ => return Err(ERROR_INVALID_PARAMETER),
    };
    if size != bytes {
        return Err(ERROR_BAD_LENGTH);
    }
    if from.is_null() {
        return Err(ERROR_NOACCESS);
    }
    if class == 4 {
        let screen = unsafe { (from as *const u32).read_unaligned() };
        if screen != 0 {
            log("what may be done on the screen,", screen);
        }
        return kernel(SET_SCREEN, job as u64, screen as u64, 0);
    }
    let mut limits: Limits = [0; LIMITS / 4];
    unsafe { core::ptr::copy_nonoverlapping(from, limits.as_mut_ptr() as *mut u8, bytes) };
    if limits[FLAGS] & !known != 0 {
        return Err(ERROR_INVALID_PARAMETER);
    }
    // What they are where the flags do not say that they are given.
    if limits[FLAGS] & 0x20 == 0 {
        limits[PRIORITY] = NORMAL_PRIORITY_CLASS;
    }
    if limits[FLAGS] & 0x80 == 0 {
        limits[SCHEDULING] = 5;
    }
    if limits[FLAGS] & !HELD_TO != 0 {
        log("limits", limits[FLAGS] & !HELD_TO);
    }
    let all = if class == 9 { u32::MAX } else { KNOWN_BASIC };
    kernel(SET_LIMITS, job as u64, limits.as_ptr() as u64, all as u64)
}

const NORMAL_PRIORITY_CLASS: u32 = 0x20;

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn QueryInformationJobObject(
    job: Handle, class: u32, into: *mut c_void, size: u32, got: *mut u32,
) -> i32 {
    said(unsafe { query(job, class, into as *mut u8, size as usize, got) })
}

unsafe fn query(job: Handle, class: u32, into: *mut u8, size: usize, got: *mut u32) -> Result<u64, u32> {
    let wrote = |n: usize| {
        if !got.is_null() {
            unsafe { got.write_unaligned(n as u32) };
        }
        Ok(0)
    };
    let bytes = match class {
        1 => 48,
        2 => BASIC,
        3 => return unsafe { list(job, into, size, got) },
        4 => 4,
        // Accounting, and what was read and written, which is not counted.
        8 => 96,
        9 => LIMITS,
        5..=50 => {
            log("asked for class", class);
            return Err(ERROR_NOT_SUPPORTED);
        }
        _ => return Err(ERROR_INVALID_PARAMETER),
    };
    if size != bytes {
        return Err(ERROR_BAD_LENGTH);
    }
    let about = about(job)?;
    let mut out = [0u32; LIMITS / 4];
    match class {
        1 | 8 => {
            // TotalUserTime and ThisPeriodTotalUserTime; from 36 bytes on
            // how many processes there ever were and how many there are.
            // Time in the kernel is not told apart.
            for at in [0, 4] {
                out[at] = about.spent as u32;
                out[at + 1] = (about.spent >> 32) as u32;
            }
            out[9] = about.ever;
            out[10] = about.active;
        }
        4 => out[0] = about.screen,
        _ => out = about.limits,
    }
    unsafe { core::ptr::copy_nonoverlapping(out.as_ptr() as *const u8, into, bytes) };
    wrote(bytes)
}

/// JOBOBJECT_BASIC_PROCESS_ID_LIST: how many there are, how many follow,
/// and those, eight bytes each.
unsafe fn list(job: Handle, into: *mut u8, size: usize, got: *mut u32) -> Result<u64, u32> {
    if size < 16 {
        return Err(ERROR_BAD_LENGTH);
    }
    let most = (size - 8) / 8;
    let pids = env::Run::<u32>::new(most).ok_or(ERROR_NOT_ENOUGH_MEMORY)?;
    let there = kernel(LIST, job as u64, pids.all().as_ptr() as u64, most as u64)? as usize;
    let n = there.min(most);
    unsafe {
        (into as *mut u32).write_unaligned(there as u32);
        (into as *mut u32).add(1).write_unaligned(n as u32);
        for (i, &pid) in pids.all()[..n].iter().enumerate() {
            (into.add(8 + 8 * i) as *mut u64).write_unaligned(pid as u64);
        }
        if !got.is_null() {
            got.write_unaligned((8 + 8 * n) as u32);
        }
    }
    if n < there { Err(ERROR_MORE_DATA) } else { Ok(0) }
}
