//! `CommDlgExtendedError`: why the last dialog of this thread gave
//! nothing, when it was not the person who said so.

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn TlsAlloc() -> u32;
    fn TlsGetValue(index: u32) -> *mut core::ffi::c_void;
    fn TlsSetValue(index: u32, value: *mut core::ffi::c_void) -> i32;
}

use core::sync::atomic::{AtomicU32, Ordering::*};

/// The dialog could not be made at all.
pub const CDERR_DIALOGFAILURE: u32 = 0xFFFF;
/// The structure's size is not one this library knows.
pub const CDERR_STRUCTSIZE: u32 = 0x0001;
/// There was nothing to begin from.
pub const CDERR_INITIALIZATION: u32 = 0x0002;
/// The name the program began with is no file's name.
pub const FNERR_INVALIDFILENAME: u32 = 0x3002;
/// What was chosen does not fit the program's buffer.
pub const FNERR_BUFFERTOOSMALL: u32 = 0x3003;

const NONE: u32 = u32::MAX;
/// The thread-local slot the error is kept in, made the first time one
/// is set: each thread has its own, as on Windows.
static SLOT: AtomicU32 = AtomicU32::new(NONE);

fn slot() -> u32 {
    let mut at = SLOT.load(Acquire);
    if at == NONE {
        let new = unsafe { TlsAlloc() };
        at = match SLOT.compare_exchange(NONE, new, AcqRel, Acquire) {
            Ok(_) => new,
            // Another thread made it first; this one's goes unused.
            Err(theirs) => theirs,
        };
    }
    at
}

pub fn set_extended(code: u32) {
    unsafe { TlsSetValue(slot(), code as usize as *mut core::ffi::c_void) };
}

/// What went wrong with this thread's last dialog; zero when nothing did
/// - which is also the answer when the person cancelled.
#[unsafe(no_mangle)]
pub extern "win64" fn CommDlgExtendedError() -> u32 {
    if SLOT.load(Acquire) == NONE {
        return 0;
    }
    unsafe { TlsGetValue(slot()) as usize as u32 }
}
