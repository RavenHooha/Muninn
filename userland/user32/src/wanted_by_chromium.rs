//! What Chromium's browser names of user32 beyond the rest: it resolves
//! every one of them as it starts, called or not. Each says what is true
//! here, and where Windows has an answer for a machine like this one it
//! is Windows 11's, asked.
//!
//! - **Redrawing** (`RedrawWindow`) is real, on the invalidation there is.
//! - **DDE**: conversations between programs by window messages. Nothing
//!   here serves one, so a program may set itself up and name what it
//!   wants and is then told, as on Windows, that nobody answered.
//! - **Touch, pens and rotation**: there are no such devices.
//! - **Hiding a window from capture** is refused: screenshots are the
//!   kernel's, and it does not leave windows out.
//! - **Injected input** (`SendInput`) is not sent: the answer is that
//!   none of it was.

use alloc::vec::Vec;
use core::cell::UnsafeCell;
use core::ffi::c_void;

use crate::wm::{self, this_thread, WS_CHILD};
use crate::{fail, Handle, Rect, ERROR_INVALID_HANDLE, ERROR_INVALID_PARAMETER, ERROR_INVALID_WINDOW_HANDLE, ERROR_NOT_SUPPORTED};

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn AcquireSRWLockExclusive(lock: *mut usize);
    fn ReleaseSRWLockExclusive(lock: *mut usize);
}

const ERROR_ACCESS_DENIED: u32 = 5;
const ERROR_NOACCESS: u32 = 998;

/// A lock with what it is for inside.
struct Kept<T> {
    lock: UnsafeCell<usize>,
    inside: UnsafeCell<T>,
}

// Only reached with the lock held.
unsafe impl<T> Sync for Kept<T> {}

impl<T> Kept<T> {
    const fn new(inside: T) -> Kept<T> {
        Kept { lock: UnsafeCell::new(0), inside: UnsafeCell::new(inside) }
    }

    fn with<R>(&self, f: impl FnOnce(&mut T) -> R) -> R {
        unsafe {
            AcquireSRWLockExclusive(self.lock.get());
            let r = f(&mut *self.inside.get());
            ReleaseSRWLockExclusive(self.lock.get());
            r
        }
    }
}

fn refused(code: u32) -> i32 {
    fail(code);
    0
}

// ---- redrawing ------------------------------------------------------------------

const RDW_INVALIDATE: u32 = 0x001;
const RDW_VALIDATE: u32 = 0x008;
const RDW_NOCHILDREN: u32 = 0x040;
const RDW_ALLCHILDREN: u32 = 0x080;
const RDW_UPDATENOW: u32 = 0x100;
const RDW_ERASENOW: u32 = 0x200;
const WS_CLIPCHILDREN: u32 = 0x0200_0000;

/// Says a window is owed a paint, or is not, and may have it painted
/// now. A window is owed a paint whole or not at all here, so a part of
/// one - a rectangle or a region - stands for all of it. Its children
/// go with it when asked, or when it does not clip them out of its own
/// painting; no window at all is every window.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn RedrawWindow(window: Handle, rect: *const Rect, _region: Handle, flags: u32) -> i32 {
    if window.is_null() {
        if flags & RDW_INVALIDATE != 0 {
            unsafe { crate::InvalidateRect(window, rect, 1) };
        }
        return 1;
    }
    let Some(style) = wm::with(|s| s.window(window).map(|w| w.style)) else {
        return refused(ERROR_INVALID_WINDOW_HANDLE);
    };
    let children = flags & RDW_ALLCHILDREN != 0 || (flags & RDW_NOCHILDREN == 0 && style & WS_CLIPCHILDREN == 0);
    let mut all = alloc::vec![window];
    if children {
        wm::with(|s| {
            let mut next = 0;
            while next < all.len() {
                let under: Vec<Handle> =
                    s.window(all[next]).map_or(Vec::new(), |w| w.children.iter().map(|&c| c as usize as Handle).collect());
                all.extend(under);
                next += 1;
            }
        });
    }
    for &w in &all {
        unsafe {
            if flags & RDW_INVALIDATE != 0 {
                crate::InvalidateRect(w, core::ptr::null(), 1);
            } else if flags & RDW_VALIDATE != 0 {
                crate::ValidateRect(w, core::ptr::null());
            }
        }
    }
    if flags & (RDW_UPDATENOW | RDW_ERASENOW) != 0 {
        for &w in &all {
            unsafe { crate::UpdateWindow(w) };
        }
    }
    1
}

// ---- hiding from capture ----------------------------------------------------------

/// Whether a window is left out of pictures of the screen: none is.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetWindowDisplayAffinity(window: Handle, affinity: *mut u32) -> i32 {
    match wm::with(|s| s.window(window).map(|w| w.style & WS_CHILD != 0)) {
        None => refused(ERROR_INVALID_WINDOW_HANDLE),
        Some(true) => refused(ERROR_INVALID_PARAMETER),
        Some(false) if affinity.is_null() => refused(ERROR_NOACCESS),
        Some(false) => {
            unsafe { affinity.write_unaligned(0) };
            1
        }
    }
}

/// Asks for a window to be left out of pictures of the screen, or its
/// content blacked in them. Pictures of the screen are the kernel's
/// (the `shot` it takes of a program's windows), and it leaves nothing
/// out; so the only thing that can be set is what is so, WDA_NONE. The
/// rest is refused, as Windows refuses it when nothing composes the
/// desktop. A child has no say, and the desktop is not the program's.
#[unsafe(no_mangle)]
pub extern "win64" fn SetWindowDisplayAffinity(window: Handle, affinity: u32) -> i32 {
    const WDA_NONE: u32 = 0;
    if window == crate::DESKTOP {
        return refused(ERROR_ACCESS_DENIED);
    }
    match wm::with(|s| s.window(window).map(|w| w.style & WS_CHILD != 0)) {
        None => refused(ERROR_INVALID_WINDOW_HANDLE),
        Some(true) => refused(ERROR_INVALID_PARAMETER),
        Some(false) if affinity == WDA_NONE => 1,
        Some(false) => refused(ERROR_NOT_SUPPORTED),
    }
}

// ---- touch, pens, rotation ----------------------------------------------------------

/// The handle a WM_TOUCH message carries. No such message is ever sent,
/// so nothing given here is one.
#[unsafe(no_mangle)]
pub extern "win64" fn CloseTouchInputHandle(handle: Handle) -> i32 {
    if !handle.is_null() {
        fail(ERROR_INVALID_HANDLE);
    }
    0
}

/// One pointer device, by the handle `GetPointerDevices` gave for it.
/// That lists none.
#[unsafe(no_mangle)]
pub extern "win64" fn GetPointerDevice(device: Handle, info: *mut c_void) -> i32 {
    refused(if device.is_null() || info.is_null() { ERROR_INVALID_PARAMETER } else { ERROR_INVALID_HANDLE })
}

/// The windows that asked to hear of pointer devices coming and going.
static HEARS: Kept<Vec<usize>> = Kept::new(Vec::new());

/// Asks for a window to be told when a touch screen or a pen arrives or
/// leaves. None can: nothing here drives one. Once for a window; asked
/// again it is FALSE, with no error, as on Windows.
#[unsafe(no_mangle)]
pub extern "win64" fn RegisterPointerDeviceNotifications(window: Handle, _range: i32) -> i32 {
    if wm::with(|s| s.window(window).is_none()) {
        return refused(ERROR_INVALID_WINDOW_HANDLE);
    }
    HEARS.with(|hears| {
        // Windows that have gone are not kept: their numbers come round again.
        hears.retain(|&w| wm::IsWindow(w as Handle) != 0);
        let new = !hears.contains(&(window as usize));
        if new {
            hears.push(window as usize);
        }
        new as i32
    })
}

/// Whether the screen turns with the machine. It does not: there is
/// nothing to say which way up the machine is (AR_NOSENSOR).
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetAutoRotationState(state: *mut u32) -> i32 {
    const AR_NOSENSOR: u32 = 0x10;
    if state.is_null() {
        return refused(ERROR_INVALID_PARAMETER);
    }
    unsafe { state.write_unaligned(AR_NOSENSOR) };
    1
}

// ---- injected input -----------------------------------------------------------------

/// Keys and pointer movement as if they had been typed and made. None
/// is sent on: input here comes from the devices and nowhere else, and
/// the answer is how many of the events were put in, which is none.
/// Windows gives the same answer when another program's rights block
/// it. Hooks therefore never see LLKHF_INJECTED.
#[unsafe(no_mangle)]
pub extern "win64" fn SendInput(count: u32, inputs: *const c_void, size: i32) -> u32 {
    const INPUT: i32 = 40;
    if count == 0 || size != INPUT {
        return refused(ERROR_INVALID_PARAMETER) as u32;
    }
    if inputs.is_null() {
        return refused(ERROR_NOACCESS) as u32;
    }
    refused(ERROR_NOT_SUPPORTED) as u32
}

// ---- DDE ------------------------------------------------------------------------------

const DMLERR_INVALIDPARAMETER: u32 = 0x4006;
const DMLERR_NO_CONV_ESTABLISHED: u32 = 0x400A;
const CP_WINANSI: i32 = 1004;
const CP_WINUNICODE: i32 = 1200;
/// Where string handles begin, as atoms do.
const FIRST_STRING: usize = 0xC000;

struct Dde {
    /// Each program-side setup: its number, its thread and the error it
    /// was last told, which reading takes away.
    instances: Vec<(u32, u32, u32)>,
    next: u32,
    /// Strings by handle, with how many times each was made.
    strings: Vec<(Vec<u16>, u32)>,
}

static DDE: Kept<Dde> = Kept::new(Dde { instances: Vec::new(), next: 0, strings: Vec::new() });

impl Dde {
    /// Notes an error for an instance; for a call that names none, for
    /// the calling thread's.
    fn told(&mut self, instance: Option<u32>, code: u32) {
        let me = this_thread();
        for (id, thread, error) in self.instances.iter_mut() {
            if instance.map_or(*thread == me, |i| i == *id) {
                *error = code;
            }
        }
    }

    fn has(&self, instance: u32) -> bool {
        self.instances.iter().any(|(id, _, _)| *id == instance)
    }
}

/// Sets a program up to talk DDE. The callback is kept by nobody: it is
/// called about conversations, and there are none.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn DdeInitializeW(instance: *mut u32, _callback: *const c_void, _flags: u32, reserved: u32) -> u32 {
    if instance.is_null() || reserved != 0 {
        return DMLERR_INVALIDPARAMETER;
    }
    let id = DDE.with(|d| {
        d.next += 1;
        let id = 0x0100_0000 | d.next;
        d.instances.push((id, this_thread(), 0));
        id
    });
    unsafe { instance.write_unaligned(id) };
    0
}

#[unsafe(no_mangle)]
pub extern "win64" fn DdeUninitialize(instance: u32) -> i32 {
    DDE.with(|d| {
        let before = d.instances.len();
        d.instances.retain(|(id, _, _)| *id != instance);
        (d.instances.len() != before) as i32
    })
}

/// The error an instance was last told, once.
#[unsafe(no_mangle)]
pub extern "win64" fn DdeGetLastError(instance: u32) -> u32 {
    DDE.with(|d| match d.instances.iter_mut().find(|(id, _, _)| *id == instance) {
        Some((_, _, error)) => core::mem::take(error),
        None => DMLERR_INVALIDPARAMETER,
    })
}

/// A handle for a string: the same for the same letters in either case.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn DdeCreateStringHandleW(instance: u32, text: *const u16, page: i32) -> Handle {
    let none = core::ptr::null_mut();
    if !matches!(page, 0 | CP_WINANSI | CP_WINUNICODE) || text.is_null() {
        DDE.with(|d| d.told(Some(instance), DMLERR_INVALIDPARAMETER));
        return none;
    }
    let mut n = 0;
    // Volatile, or the loop is made a call to `wcslen`.
    while unsafe { text.add(n).read_volatile() } != 0 {
        n += 1;
    }
    let words = unsafe { core::slice::from_raw_parts(text, n) };
    let same = |a: &[u16], b: &[u16]| {
        let lower = |c: u16| if (b'A' as u16..=b'Z' as u16).contains(&c) { c + 32 } else { c };
        a.len() == b.len() && a.iter().zip(b).all(|(&x, &y)| lower(x) == lower(y))
    };
    DDE.with(|d| {
        if !d.has(instance) || n == 0 {
            return none;
        }
        let at = match d.strings.iter().position(|(s, count)| *count > 0 && same(s, words)) {
            Some(at) => at,
            None => {
                let free = d.strings.iter().position(|(_, count)| *count == 0).unwrap_or_else(|| {
                    d.strings.push((Vec::new(), 0));
                    d.strings.len() - 1
                });
                d.strings[free].0 = words.to_vec();
                free
            }
        };
        d.strings[at].1 += 1;
        (FIRST_STRING + at) as Handle
    })
}

/// Gives a string handle back. None, and one already given back, are
/// TRUE on Windows; what was never a string handle is not.
#[unsafe(no_mangle)]
pub extern "win64" fn DdeFreeStringHandle(instance: u32, string: Handle) -> i32 {
    let handle = string as usize;
    DDE.with(|d| {
        if handle != 0 && !(FIRST_STRING..=0xFFFF).contains(&handle) {
            d.told(Some(instance), DMLERR_INVALIDPARAMETER);
            return 0;
        }
        if let Some((_, count)) = handle.checked_sub(FIRST_STRING).and_then(|at| d.strings.get_mut(at)) {
            *count = count.saturating_sub(1);
        }
        1
    })
}

/// Asks for a conversation with whoever serves a name. Nobody serves
/// any: DMLERR_NO_CONV_ESTABLISHED.
#[unsafe(no_mangle)]
pub extern "win64" fn DdeConnect(instance: u32, _service: Handle, _topic: Handle, _context: *const c_void) -> Handle {
    DDE.with(|d| d.told(Some(instance), DMLERR_NO_CONV_ESTABLISHED));
    core::ptr::null_mut()
}

/// No conversation was ever given, so none given here is one.
#[unsafe(no_mangle)]
pub extern "win64" fn DdeDisconnect(_conversation: Handle) -> i32 {
    DDE.with(|d| d.told(None, DMLERR_INVALIDPARAMETER));
    0
}

#[unsafe(no_mangle)]
pub extern "win64" fn DdeClientTransaction(
    _data: *const u8, _size: u32, _conversation: Handle, _item: Handle, _format: u32, _kind: u32, _timeout: u32,
    _result: *mut u32,
) -> Handle {
    DDE.with(|d| d.told(None, DMLERR_INVALIDPARAMETER));
    core::ptr::null_mut()
}
