//! `avrt.dll`: threads that say they are doing something that must not
//! wait - playing, above all.
//!
//! A sound engine asks for "Pro Audio" on the thread that fills its
//! buffers. Here that makes the thread urgent (`kernel/src/thread.rs`): it
//! goes ahead of the others on its core when it wakes, for as long as such
//! threads have not had half the core. The other tasks Windows knows -
//! games, window managers - are accepted and change nothing, since a game's
//! main thread would only use up what its sound needs.
//!
//! What a thread has asked for is the thread's own, so it is kept with it
//! and goes when it does. The thread-ordering groups (`AvRt...`) are not
//! here; nothing met so far asks for them.

#![no_std]
#![allow(non_snake_case)]

#[path = "../../common/bare.rs"]
mod bare;

use core::ffi::c_void;
use core::sync::atomic::{AtomicU32, Ordering::*};

type Handle = *mut c_void;

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn TlsAlloc() -> u32;
    fn TlsGetValue(index: u32) -> *mut c_void;
    fn TlsSetValue(index: u32, value: *mut c_void) -> i32;
    fn SetLastError(code: u32);
}

const ERROR_INVALID_HANDLE: u32 = 6;
const ERROR_INVALID_PARAMETER: u32 = 87;
const ERROR_INVALID_TASK_NAME: u32 = 1550;
const ERROR_INVALID_TASK_INDEX: u32 = 1551;
const ERROR_THREAD_ALREADY_IN_TASK: u32 = 1552;

/// The tasks Windows has in its registry, and whether one is about sound.
const TASKS: [(&[u8], bool); 8] = [
    (b"pro audio", true),
    (b"audio", true),
    (b"playback", true),
    (b"capture", true),
    (b"games", false),
    (b"distribution", false),
    (b"window manager", false),
    (b"displaypostprocessing", false),
];

/// The highest index given to a group of threads so far, and the last
/// handle.
static GROUPS: AtomicU32 = AtomicU32::new(0);
static HANDLES: AtomicU32 = AtomicU32::new(0);

/// Where a thread's handle is kept. Its lowest bit says whether the task
/// is about sound.
fn slot() -> u32 {
    static SLOT: AtomicU32 = AtomicU32::new(u32::MAX);
    let known = SLOT.load(Acquire);
    if known != u32::MAX {
        return known;
    }
    // Two threads may both get here; one slot is then never used.
    let new = unsafe { TlsAlloc() };
    SLOT.compare_exchange(u32::MAX, new, AcqRel, Acquire).map_or_else(|other| other, |_| new)
}

/// Tells the kernel that this thread plays: operation 11 of `SYS_PROCESS`,
/// for the running thread.
fn urgent(on: bool) {
    const SYS_PROCESS: u64 = 113;
    const HOW_SOON: u64 = 11;
    const THIS_THREAD: u64 = -2i64 as u64;
    const PLAYS: u64 = 2;
    unsafe {
        core::arch::asm!(
            "syscall",
            inlateout("rax") SYS_PROCESS => _,
            in("rdi") HOW_SOON,
            in("rsi") THIS_THREAD,
            in("rdx") PLAYS,
            in("r10") on as u64,
            lateout("rcx") _,
            lateout("r11") _,
            options(nostack),
        );
    }
}

fn refuse(code: u32) -> usize {
    unsafe { SetLastError(code) };
    0
}

/// Which task a name is, a character at a time from `at`.
fn task(at: impl Fn(usize) -> u16) -> Option<bool> {
    let small = |c: u16| if (b'A' as u16..=b'Z' as u16).contains(&c) { c + 32 } else { c };
    TASKS.iter()
        .find(|(name, _)| name.iter().enumerate().all(|(i, c)| small(at(i)) == *c as u16) && at(name.len()) == 0)
        .map(|(_, sound)| *sound)
}

unsafe fn join(found: Option<bool>, index: *mut u32) -> Handle {
    unsafe {
        let Some(sound) = found else { return refuse(ERROR_INVALID_TASK_NAME) as Handle };
        if index.is_null() {
            return refuse(ERROR_INVALID_PARAMETER) as Handle;
        }
        // Zero asks for a new group, anything else is one given before.
        let group = index.read_unaligned();
        if group > GROUPS.load(Acquire) {
            return refuse(ERROR_INVALID_TASK_INDEX) as Handle;
        }
        if !TlsGetValue(slot()).is_null() {
            return refuse(ERROR_THREAD_ALREADY_IN_TASK) as Handle;
        }
        if group == 0 {
            index.write_unaligned(GROUPS.fetch_add(1, AcqRel) + 1);
        }
        let handle = (HANDLES.fetch_add(1, Relaxed) as usize + 1) * 4 | sound as usize;
        TlsSetValue(slot(), handle as *mut c_void);
        if sound {
            urgent(true);
        }
        SetLastError(0);
        handle as Handle
    }
}

/// Whether it is what this thread was given.
fn mine(handle: Handle) -> bool {
    !handle.is_null() && unsafe { TlsGetValue(slot()) } == handle
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn AvSetMmThreadCharacteristicsW(name: *const u16, index: *mut u32) -> Handle {
    if name.is_null() {
        return refuse(ERROR_INVALID_TASK_NAME) as Handle;
    }
    unsafe { join(task(|i| name.add(i).read_unaligned()), index) }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn AvSetMmThreadCharacteristicsA(name: *const u8, index: *mut u32) -> Handle {
    if name.is_null() {
        return refuse(ERROR_INVALID_TASK_NAME) as Handle;
    }
    unsafe { join(task(|i| name.add(i).read() as u16), index) }
}

/// Two tasks at once: about sound if either is.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn AvSetMmMaxThreadCharacteristicsW(one: *const u16, two: *const u16, index: *mut u32) -> Handle {
    if one.is_null() || two.is_null() {
        return refuse(ERROR_INVALID_TASK_NAME) as Handle;
    }
    unsafe {
        let (a, b) = (task(|i| one.add(i).read_unaligned()), task(|i| two.add(i).read_unaligned()));
        join(a.zip(b).map(|(a, b)| a || b), index)
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn AvSetMmMaxThreadCharacteristicsA(one: *const u8, two: *const u8, index: *mut u32) -> Handle {
    if one.is_null() || two.is_null() {
        return refuse(ERROR_INVALID_TASK_NAME) as Handle;
    }
    unsafe {
        let (a, b) = (task(|i| one.add(i).read() as u16), task(|i| two.add(i).read() as u16));
        join(a.zip(b).map(|(a, b)| a || b), index)
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn AvRevertMmThreadCharacteristics(handle: Handle) -> i32 {
    if !mine(handle) {
        return refuse(ERROR_INVALID_HANDLE) as i32;
    }
    unsafe { TlsSetValue(slot(), core::ptr::null_mut()) };
    if handle as usize & 1 != 0 {
        urgent(false);
    }
    1
}

/// AVRT_PRIORITY_VERYLOW, -2, to _CRITICAL, 2. Below normal, a thread says
/// that it can wait after all.
#[unsafe(no_mangle)]
pub extern "system" fn AvSetMmThreadPriority(handle: Handle, priority: i32) -> i32 {
    if !mine(handle) {
        return refuse(ERROR_INVALID_HANDLE) as i32;
    }
    if !(-2..=2).contains(&priority) {
        return refuse(ERROR_INVALID_PARAMETER) as i32;
    }
    if handle as usize & 1 != 0 {
        urgent(priority >= 0);
    }
    1
}

/// How much of the processor, in hundredths, is kept for everything else.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn AvQuerySystemResponsiveness(handle: Handle, out: *mut u32) -> i32 {
    if !mine(handle) {
        return refuse(ERROR_INVALID_HANDLE) as i32;
    }
    if out.is_null() {
        return refuse(ERROR_INVALID_PARAMETER) as i32;
    }
    unsafe { out.write_unaligned(20) };
    1
}
