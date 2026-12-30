//! Printing and recordings of drawing: neither is here.
//!
//! There are no printers (winspool lists none), so no context is ever a
//! printer's, and a document cannot be begun on any other kind. Each call
//! answers as Windows 11 answers it for a memory context, asked.
//!
//! An enhanced metafile is a recording of drawing calls that can be
//! played back. None can be made - `CreateEnhMetaFileW` says so - and so
//! no handle is one, which is what the rest say of whatever they are
//! given, in Windows' words for a handle that is not a metafile.

use crate::object::{fail, with, Handle, ERROR_INVALID_HANDLE, ERROR_INVALID_PARAMETER, ERROR_NOT_SUPPORTED};
use core::ffi::c_void;
use core::ptr::null_mut;

const SP_ERROR: i32 = -1;
const ERROR_INVALID_DATA: u32 = 13;

fn is_context(dc: Handle) -> bool {
    with(|g| g.dc(dc).is_some())
}

// ---- printing ---------------------------------------------------------------------

/// Begins a document on a printer's context. Any other kind is refused,
/// and Windows leaves no error for one that is at least a context.
#[unsafe(no_mangle)]
pub extern "win64" fn StartDocW(dc: Handle, _document: *const c_void) -> i32 {
    if !is_context(dc) {
        fail(ERROR_INVALID_HANDLE);
    }
    SP_ERROR
}

/// A page, its end, and the document's: of a document that was never
/// begun, on whatever was given.
fn no_document() -> i32 {
    fail(ERROR_INVALID_HANDLE);
    SP_ERROR
}

#[unsafe(no_mangle)]
pub extern "win64" fn StartPage(_dc: Handle) -> i32 {
    no_document()
}

#[unsafe(no_mangle)]
pub extern "win64" fn EndPage(_dc: Handle) -> i32 {
    no_document()
}

#[unsafe(no_mangle)]
pub extern "win64" fn EndDoc(_dc: Handle) -> i32 {
    no_document()
}

/// A function to ask, while printing, whether to go on. There is no
/// printing to ask it during.
#[unsafe(no_mangle)]
pub extern "win64" fn SetAbortProc(dc: Handle, _ask: *const c_void) -> i32 {
    if !is_context(dc) {
        fail(ERROR_INVALID_HANDLE);
    }
    SP_ERROR
}

/// Stops whatever a context is in the middle of. Drawing here is done
/// by the time its call returns, so there is never anything to stop,
/// and that is success.
#[unsafe(no_mangle)]
pub extern "win64" fn CancelDC(dc: Handle) -> i32 {
    if is_context(dc) {
        return 1;
    }
    fail(ERROR_INVALID_HANDLE);
    0
}

/// Something asked of the device's driver directly. No driver here
/// takes any: zero, which is also the answer to "do you support this".
#[unsafe(no_mangle)]
pub extern "win64" fn ExtEscape(dc: Handle, _escape: i32, _size: i32, _data: *const u8, _room: i32, _out: *mut u8) -> i32 {
    if !is_context(dc) {
        fail(ERROR_INVALID_HANDLE);
    }
    0
}

// ---- recordings ---------------------------------------------------------------------

/// A note for a recording. Outside one it is dropped, and that is TRUE
/// on Windows whatever the context.
#[unsafe(no_mangle)]
pub extern "win64" fn GdiComment(_dc: Handle, _size: u32, _data: *const u8) -> i32 {
    1
}

#[unsafe(no_mangle)]
pub extern "win64" fn CreateEnhMetaFileW(_like: Handle, _file: *const u16, _bounds: *const [i32; 4], _about: *const u16) -> Handle {
    fail(ERROR_NOT_SUPPORTED);
    null_mut()
}

fn no_recording<T>(nothing: T) -> T {
    fail(ERROR_INVALID_HANDLE);
    nothing
}

#[unsafe(no_mangle)]
pub extern "win64" fn CloseEnhMetaFile(_dc: Handle) -> Handle {
    no_recording(null_mut())
}

#[unsafe(no_mangle)]
pub extern "win64" fn PlayEnhMetaFile(_dc: Handle, _recording: Handle, _bounds: *const [i32; 4]) -> i32 {
    no_recording(0)
}

#[unsafe(no_mangle)]
pub extern "win64" fn PlayEnhMetaFileRecord(_dc: Handle, _handles: *const c_void, _record: *const c_void, _count: u32) -> i32 {
    no_recording(0)
}

#[unsafe(no_mangle)]
pub extern "win64" fn GetEnhMetaFileBits(_recording: Handle, _room: u32, _out: *mut u8) -> u32 {
    no_recording(0)
}

#[unsafe(no_mangle)]
pub extern "win64" fn GetEnhMetaFileHeader(_recording: Handle, _room: u32, _out: *mut u8) -> u32 {
    no_recording(0)
}

/// Each record of a recording, given to a function of the program's.
/// With no recording named it is the argument that is wrong.
#[unsafe(no_mangle)]
pub extern "win64" fn EnumEnhMetaFile(
    _dc: Handle, recording: Handle, _each: *const c_void, _with: *const c_void, _bounds: *const [i32; 4],
) -> i32 {
    fail(if recording.is_null() { ERROR_INVALID_PARAMETER } else { ERROR_INVALID_HANDLE });
    0
}

/// A recording from its bytes. Bytes that are not one are ERROR_INVALID_DATA
/// as on Windows; ones that are cannot be kept either.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn SetEnhMetaFileBits(size: u32, bytes: *const u8) -> Handle {
    // A recording begins with its header record: number 1, and its
    // signature, " EMF", forty bytes in.
    const HEADER: u32 = 88;
    let is_one = !bytes.is_null() && size >= HEADER && unsafe {
        (bytes as *const u32).read_unaligned() == 1 && (bytes.add(40) as *const u32).read_unaligned() == 0x464D_4520
    };
    fail(if is_one { ERROR_NOT_SUPPORTED } else { ERROR_INVALID_DATA });
    null_mut()
}
