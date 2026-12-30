//! Initialising: a count for each thread, and who asked to hear of it.
//!
//! There is one apartment here and every thread's objects are in it, so
//! there is nothing to set up. What the calls answer is Windows' all the
//! same, because programs act on it: S_OK the first time on a thread and
//! S_FALSE after, each to be undone by one `CoUninitialize`; and
//! RPC_E_CHANGED_MODE, which counts for nothing, when the thread is
//! already the other kind.
//!
//! An `IInitializeSpy` is told before and after each of these on the
//! thread that registered it. Chromium has one to find threads that
//! uninitialise COM once too often.

use alloc::boxed::Box;
use alloc::vec::Vec;
use core::ffi::c_void;
use core::sync::atomic::{AtomicU32, Ordering};

use crate::com::*;

const RPC_E_CHANGED_MODE: i32 = 0x8001_0106u32 as i32;
const IID_IINITIALIZESPY: Guid = ole(0x34);
const COINIT_APARTMENTTHREADED: u32 = 2;
/// COINIT_DISABLE_OLE1DDE, COINIT_SPEED_OVER_MEMORY and the one above.
const COINIT_ALL: u32 = 0xE;
const TLS_OUT_OF_INDEXES: u32 = u32::MAX;

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn TlsAlloc() -> u32;
    fn TlsGetValue(index: u32) -> *mut c_void;
    fn TlsSetValue(index: u32, value: *mut c_void) -> i32;
    fn GetCurrentThreadId() -> u32;
    fn GetLastError() -> u32;
    fn SetLastError(code: u32);
}

/// What there is to know of a thread.
struct Thread {
    /// Of either initialise call, and of `OleInitialize` among them.
    count: u32,
    ole: u32,
    /// COINIT_APARTMENTTHREADED or 0, while `count` is not 0.
    model: u32,
    /// With their cookies.
    spies: Vec<(u64, *mut c_void)>,
    next_cookie: u32,
    /// The message filter of the thread's apartment, if it has one.
    filter: *mut c_void,
}

static SLOT: AtomicU32 = AtomicU32::new(TLS_OUT_OF_INDEXES);

/// How many threads have made the multithreaded apartment. While one has,
/// a thread that never initialised is in it too.
static FREE: AtomicU32 = AtomicU32::new(0);

/// The thread that first made an apartment of its own, while it has it:
/// the main one of that kind, as Windows counts them.
static MAIN: AtomicU32 = AtomicU32::new(0);

/// Which apartment the calling thread is in, as APTTYPE and its
/// qualifier; none for a thread in no apartment. One of its own is the
/// main one (3) for the first thread to have made such, and plain (0)
/// for the rest. The shared one (1) is a thread's by its own asking, or
/// unasked (qualifier 1) while any thread or `CoIncrementMTAUsage` keeps
/// it there.
pub fn apartment() -> Option<(i32, i32)> {
    let thread = this_thread();
    unsafe {
        if (*thread).count == 0 {
            return (FREE.load(Ordering::Acquire) != 0).then_some((1, 1));
        }
        if (*thread).model != COINIT_APARTMENTTHREADED {
            return Some((1, 0));
        }
        Some((if MAIN.load(Ordering::Acquire) == GetCurrentThreadId() { 3 } else { 0 }, 0))
    }
}

/// Whether the calling thread has set OLE up, which dragging wants.
pub fn ole_is_up() -> bool {
    unsafe { (*this_thread()).ole != 0 }
}

/// Puts a message filter in the calling thread's apartment and gives
/// back the one that was there. None for a thread that has no apartment
/// of its own - it is in the multithreaded one, or in none.
pub fn swap_filter(new: *mut c_void) -> Option<*mut c_void> {
    unsafe {
        let thread = this_thread();
        if (*thread).count == 0 || (*thread).model != COINIT_APARTMENTTHREADED {
            return None;
        }
        Some(core::mem::replace(&mut (*thread).filter, new))
    }
}

/// Keeps the multithreaded apartment there, or stops keeping it.
pub fn hold_free(more: bool) {
    if more {
        FREE.fetch_add(1, Ordering::AcqRel);
    } else {
        let _ = FREE.fetch_update(Ordering::AcqRel, Ordering::Acquire, |n| n.checked_sub(1));
    }
}

/// Whether the calling thread is in an apartment, which it has to be to
/// make an object.
pub fn initialised() -> bool {
    FREE.load(Ordering::Acquire) != 0 || unsafe { (*this_thread()).count != 0 }
}

/// Called for the process and for each of its threads. A thread that
/// ends takes what is kept of it along; its spies are not released,
/// since their code may be gone.
#[unsafe(no_mangle)]
pub extern "system" fn DllMain(_module: *mut c_void, reason: u32, _reserved: *mut c_void) -> i32 {
    const DLL_PROCESS_ATTACH: u32 = 1;
    const DLL_THREAD_DETACH: u32 = 3;
    match reason {
        DLL_PROCESS_ATTACH => {
            let slot = unsafe { TlsAlloc() };
            SLOT.store(slot, Ordering::Release);
            (slot != TLS_OUT_OF_INDEXES) as i32
        }
        DLL_THREAD_DETACH => unsafe {
            let slot = SLOT.load(Ordering::Acquire);
            let thread = TlsGetValue(slot) as *mut Thread;
            if !thread.is_null() {
                TlsSetValue(slot, core::ptr::null_mut());
                drop(Box::from_raw(thread));
            }
            1
        },
        _ => 1,
    }
}

/// This thread's, made when first asked for. The last error is left as
/// it was: these calls report in their result.
fn this_thread() -> *mut Thread {
    unsafe {
        let error = GetLastError();
        let slot = SLOT.load(Ordering::Acquire);
        let mut thread = TlsGetValue(slot) as *mut Thread;
        if thread.is_null() {
            thread = Box::into_raw(Box::new(Thread { count: 0, ole: 0, model: 0, spies: Vec::new(), next_cookie: 0, filter: core::ptr::null_mut() }));
            TlsSetValue(slot, thread as *mut c_void);
        }
        SetLastError(error);
        thread
    }
}

/// Runs `f` for each spy, held while it is told. One may revoke itself, or
/// another, while it is; so nothing is borrowed across the call.
unsafe fn tell(thread: *mut Thread, mut f: impl FnMut(*mut c_void)) {
    unsafe {
        let mut cookies: Vec<u64> = Vec::new();
        cookies.extend((&(*thread).spies).iter().map(|spy| spy.0));
        for cookie in cookies {
            let found = (&(*thread).spies).iter().find(|spy| spy.0 == cookie).map(|spy| spy.1);
            if let Some(spy) = found {
                add_ref(spy);
                f(spy);
                release(spy);
            }
        }
    }
}

unsafe fn initialise(model: u32) -> i32 {
    type Pre = unsafe extern "system" fn(*mut c_void, u32, u32) -> i32;
    type Post = unsafe extern "system" fn(*mut c_void, i32, u32, u32) -> i32;
    if model & !COINIT_ALL != 0 {
        return E_INVALIDARG;
    }
    unsafe {
        let thread = this_thread();
        tell(thread, |spy| {
            core::mem::transmute::<*const c_void, Pre>(slot(spy, 3))(spy, model, (*thread).count);
        });
        let kind = model & COINIT_APARTMENTTHREADED;
        let mut result = match (*thread).count {
            0 => {
                (*thread).model = kind;
                if kind == 0 {
                    FREE.fetch_add(1, Ordering::AcqRel);
                } else {
                    let _ = MAIN.compare_exchange(0, GetCurrentThreadId(), Ordering::AcqRel, Ordering::Acquire);
                }
                S_OK
            }
            _ if (*thread).model == kind => S_FALSE,
            _ => RPC_E_CHANGED_MODE,
        };
        if result >= 0 {
            (*thread).count += 1;
        }
        // Each may give another result in the place of this one.
        tell(thread, |spy| {
            let post = core::mem::transmute::<*const c_void, Post>(slot(spy, 4));
            result = post(spy, result, model, (*thread).count);
        });
        result
    }
}

unsafe fn uninitialise() {
    type Told = unsafe extern "system" fn(*mut c_void, u32) -> i32;
    unsafe {
        let thread = this_thread();
        tell(thread, |spy| {
            core::mem::transmute::<*const c_void, Told>(slot(spy, 5))(spy, (*thread).count);
        });
        if (*thread).count == 1 && (*thread).model == 0 {
            FREE.fetch_sub(1, Ordering::AcqRel);
        }
        if (*thread).count == 1 && (*thread).model != 0 {
            let _ = MAIN.compare_exchange(GetCurrentThreadId(), 0, Ordering::AcqRel, Ordering::Acquire);
        }
        (*thread).count = (*thread).count.saturating_sub(1);
        tell(thread, |spy| {
            core::mem::transmute::<*const c_void, Told>(slot(spy, 6))(spy, (*thread).count);
        });
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn CoInitialize(reserved: *mut c_void) -> i32 {
    unsafe { CoInitializeEx(reserved, COINIT_APARTMENTTHREADED) }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn CoInitializeEx(reserved: *mut c_void, model: u32) -> i32 {
    if reserved.is_null() { unsafe { initialise(model) } } else { E_INVALIDARG }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn CoUninitialize() {
    unsafe { uninitialise() }
}

/// COM for a thread with windows. OLE's own part of it - the clipboard,
/// dragging, what is embedded - needs nothing set up.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn OleInitialize(reserved: *mut c_void) -> i32 {
    if !reserved.is_null() {
        return E_INVALIDARG;
    }
    unsafe {
        let result = initialise(COINIT_APARTMENTTHREADED);
        if result < 0 {
            return result;
        }
        let thread = this_thread();
        (*thread).ole += 1;
        if (*thread).ole == 1 { S_OK } else { S_FALSE }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn OleUninitialize() {
    unsafe {
        let thread = this_thread();
        if (*thread).ole != 0 {
            (*thread).ole -= 1;
            uninitialise();
        }
    }
}

/// The cookie has the thread in its upper half, since only that thread
/// can revoke it.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn CoRegisterInitializeSpy(spy: *mut c_void, out: *mut u64) -> i32 {
    unsafe {
        if spy.is_null() || out.is_null() {
            return E_INVALIDARG;
        }
        out.write_unaligned(u64::MAX);
        let mut held = core::ptr::null_mut();
        let found = query(spy, &IID_IINITIALIZESPY, &mut held);
        if found < 0 || held.is_null() {
            return if found < 0 { found } else { E_NOINTERFACE };
        }
        let thread = this_thread();
        if (*thread).spies.try_reserve(1).is_err() {
            release(held);
            return E_OUTOFMEMORY;
        }
        let cookie = (GetCurrentThreadId() as u64) << 32 | (*thread).next_cookie as u64;
        (*thread).next_cookie += 1;
        (*thread).spies.push((cookie, held));
        out.write_unaligned(cookie);
        S_OK
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn CoRevokeInitializeSpy(cookie: u64) -> i32 {
    unsafe {
        let thread = this_thread();
        let Some(at) = (&(*thread).spies).iter().position(|spy| spy.0 == cookie) else {
            return E_INVALIDARG;
        };
        let (_, spy) = (*thread).spies.remove(at);
        release(spy);
        S_OK
    }
}
