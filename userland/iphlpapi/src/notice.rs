//! Being told that this machine's address has changed.
//!
//! `NotifyAddrChange` leaves an OVERLAPPED behind, and its event is set
//! when the address, or whether there is a link at all, is no longer what
//! it was. The kernel tells nobody of that, so a thread looks: once a
//! second, and only while somebody is waiting. An address comes from DHCP
//! and lasts for hours.

use super::{netinfo, Handle, ERROR_INVALID_PARAMETER, NO_ERROR};
use core::ffi::c_void;
use core::ptr::{addr_of_mut, null_mut};

const ERROR_IO_PENDING: u32 = 997;
const ERROR_NOT_ENOUGH_MEMORY: u32 = 8;
const STATUS_PENDING: usize = 0x103;
const STATUS_CANCELLED: usize = 0xC000_0120;
const HOW_OFTEN: u32 = 1000;

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn AcquireSRWLockExclusive(lock: *mut usize);
    fn ReleaseSRWLockExclusive(lock: *mut usize);
    fn CreateEventW(security: *const c_void, manual: i32, set: i32, name: *const u16) -> Handle;
    fn SetEvent(event: Handle) -> i32;
    fn ResetEvent(event: Handle) -> i32;
    fn CreateThread(security: *const c_void, stack: usize, f: extern "system" fn(*mut c_void) -> u32,
                    data: *mut c_void, flags: u32, id: *mut u32) -> Handle;
    fn CloseHandle(handle: Handle) -> i32;
    fn Sleep(milliseconds: u32);
    fn GetProcessHeap() -> Handle;
    fn HeapAlloc(heap: Handle, flags: u32, bytes: usize) -> *mut c_void;
    fn HeapFree(heap: Handle, flags: u32, at: *mut c_void) -> i32;
}

#[repr(C)]
pub struct Overlapped {
    status: usize,
    bytes: usize,
    offset: u64,
    event: usize,
}

impl Overlapped {
    /// The low bit of an event asks that no completion port be told.
    fn event(&self) -> Handle {
        (self.event & !1) as Handle
    }
}

/// One request that has not been answered.
struct Waiting {
    next: *mut Waiting,
    overlapped: *mut Overlapped,
    /// How things stood when it was made.
    was: (u64, u64),
}

/// The list, the handle every request is given - Windows gives one for
/// the process too - and whether the thread that looks is running.
struct Notices {
    lock: usize,
    first: *mut Waiting,
    handle: Handle,
    looking: bool,
}

static mut NOTICES: Notices = Notices { lock: 0, first: null_mut(), handle: null_mut(), looking: false };

fn with<R>(f: impl FnOnce(&mut Notices) -> R) -> R {
    unsafe {
        let all = addr_of_mut!(NOTICES);
        AcquireSRWLockExclusive(addr_of_mut!((*all).lock));
        let result = f(&mut *all);
        ReleaseSRWLockExclusive(addr_of_mut!((*all).lock));
        result
    }
}

/// The address and mask, and whether there is a card with a link.
fn now() -> (u64, u64) {
    (netinfo(0) << 32 | netinfo(2) & 0xFFFF_FFFF, netinfo(5) & 3)
}

/// Takes those off the list that `which` says, and finishes each with
/// `status`. How many there were.
fn finish(all: &mut Notices, status: usize, which: impl Fn(&Waiting) -> bool) -> u32 {
    let mut count = 0;
    unsafe {
        let mut link = &raw mut all.first;
        while !(*link).is_null() {
            let this = *link;
            if !which(&*this) {
                link = &raw mut (*this).next;
                continue;
            }
            *link = (*this).next;
            let overlapped = (*this).overlapped;
            HeapFree(GetProcessHeap(), 0, this as *mut c_void);
            // Its owner may reuse it as soon as the status is there, so
            // the event is read first.
            let event = (*overlapped).event();
            (&raw mut (*overlapped).bytes).write_volatile(0);
            (&raw mut (*overlapped).status).write_volatile(status);
            SetEvent(if event.is_null() { all.handle } else { event });
            count += 1;
        }
    }
    count
}

extern "system" fn look(_: *mut c_void) -> u32 {
    loop {
        unsafe { Sleep(HOW_OFTEN) };
        let is = now();
        let done = with(|all| {
            finish(all, 0, |waiting| waiting.was != is);
            all.looking = !all.first.is_null();
            !all.looking
        });
        if done {
            return 0;
        }
    }
}

/// With no OVERLAPPED and no handle the call itself waits.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn NotifyAddrChange(handle: *mut Handle, overlapped: *mut Overlapped) -> u32 {
    let was = now();
    if overlapped.is_null() {
        if !handle.is_null() {
            return ERROR_INVALID_PARAMETER;
        }
        while now() == was {
            unsafe { Sleep(HOW_OFTEN) };
        }
        return NO_ERROR;
    }
    with(|all| unsafe {
        if all.handle.is_null() {
            all.handle = CreateEventW(core::ptr::null(), 1, 0, core::ptr::null());
        }
        let this = HeapAlloc(GetProcessHeap(), 0, size_of::<Waiting>()) as *mut Waiting;
        if this.is_null() || all.handle.is_null() {
            HeapFree(GetProcessHeap(), 0, this as *mut c_void);
            return ERROR_NOT_ENOUGH_MEMORY;
        }
        if !all.looking {
            let thread = CreateThread(core::ptr::null(), 0, look, null_mut(), 0, null_mut());
            if thread.is_null() {
                HeapFree(GetProcessHeap(), 0, this as *mut c_void);
                return ERROR_NOT_ENOUGH_MEMORY;
            }
            CloseHandle(thread);
            all.looking = true;
        }
        let event = (*overlapped).event();
        ResetEvent(if event.is_null() { all.handle } else { event });
        (&raw mut (*overlapped).status).write_volatile(STATUS_PENDING);
        (&raw mut (*overlapped).bytes).write_volatile(0);
        this.write(Waiting { next: all.first, overlapped, was });
        all.first = this;
        if !handle.is_null() {
            handle.write_unaligned(all.handle);
        }
        ERROR_IO_PENDING
    })
}

/// The request ends as cancelled and its event is set. FALSE when there
/// is no such request, which includes one already answered.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn CancelIPChangeNotify(overlapped: *mut Overlapped) -> i32 {
    with(|all| (finish(all, STATUS_CANCELLED, |waiting| waiting.overlapped == overlapped) != 0) as i32)
}
