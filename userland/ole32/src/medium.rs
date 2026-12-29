//! What the clipboard and dragging hand over: ending a storage medium,
//! and copying a clipboard handle.

use core::ffi::c_void;

use crate::com::release;
use crate::{CoTaskMemFree, GetProcAddress, GlobalSize, LoadLibraryA};

const GMEM_MOVEABLE: u32 = 2;

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn GlobalAlloc(flags: u32, bytes: usize) -> *mut c_void;
    fn GlobalFree(block: *mut c_void) -> *mut c_void;
    fn GlobalLock(block: *mut c_void) -> *mut c_void;
    fn GlobalUnlock(block: *mut c_void) -> i32;
    fn DeleteFileW(name: *const u16) -> i32;
}

/// STGMEDIUM.
#[repr(C)]
pub struct Medium {
    kind: u32,
    what: *mut c_void,
    /// Who frees it, if not the receiver.
    owner: *mut c_void,
}

/// One of gdi32's calls that end an object. A program that has such an
/// object has gdi32 loaded; ole32 does not bring it to every other.
unsafe fn end_with_gdi(call: &core::ffi::CStr, object: *mut c_void) {
    unsafe {
        let library = LoadLibraryA(c"gdi32.dll".as_ptr() as *const u8);
        if library.is_null() || object.is_null() {
            return;
        }
        let end = GetProcAddress(library, call.as_ptr() as *const u8);
        if !end.is_null() {
            core::mem::transmute::<*mut c_void, unsafe extern "system" fn(*mut c_void) -> i32>(end)(object);
        }
    }
}

/// Frees what is in a medium. With an owner, what is the owner's is left
/// to it, and it is released.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn ReleaseStgMedium(medium: *mut Medium) {
    const HGLOBAL: u32 = 1;
    const FILE: u32 = 2;
    const ISTREAM: u32 = 4;
    const ISTORAGE: u32 = 8;
    const GDI: u32 = 16;
    const MFPICT: u32 = 32;
    const ENHMF: u32 = 64;
    unsafe {
        if medium.is_null() {
            return;
        }
        let Medium { kind, what, owner } = medium.read_unaligned();
        let ours = owner.is_null();
        match kind {
            _ if what.is_null() => {}
            ISTREAM | ISTORAGE => {
                release(what);
            }
            FILE => {
                if ours {
                    DeleteFileW(what as *const u16);
                }
                CoTaskMemFree(what);
            }
            HGLOBAL if ours => {
                GlobalFree(what);
            }
            GDI if ours => end_with_gdi(c"DeleteObject", what),
            ENHMF if ours => end_with_gdi(c"DeleteEnhMetaFile", what),
            MFPICT if ours => {
                // METAFILEPICT: three numbers, and the metafile at 16.
                if GlobalSize(what) >= 24 {
                    let picture = GlobalLock(what) as *const *mut c_void;
                    if !picture.is_null() {
                        end_with_gdi(c"DeleteMetaFile", picture.add(2).read_unaligned());
                        GlobalUnlock(what);
                    }
                }
                GlobalFree(what);
            }
            _ => {}
        }
        // The handle stays to be seen, as on Windows; the kind says there
        // is nothing to free.
        (&raw mut (*medium).kind).write_unaligned(0);
        (&raw mut (*medium).owner).write_unaligned(core::ptr::null_mut());
        if !ours {
            release(owner);
        }
    }
}

/// A copy of what a clipboard format's handle is of: a block of memory,
/// for all but the formats that are GDI objects. gdi32 has no copy of
/// those to give, so they are NULL, as when a copy fails.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn OleDuplicateData(source: *mut c_void, format: u16, flags: u32) -> *mut c_void {
    const CF_BITMAP: u16 = 2;
    const CF_METAFILEPICT: u16 = 3;
    const CF_PALETTE: u16 = 9;
    const CF_ENHMETAFILE: u16 = 14;
    let nothing = core::ptr::null_mut();
    if source.is_null() || matches!(format, CF_BITMAP | CF_METAFILEPICT | CF_PALETTE | CF_ENHMETAFILE) {
        return nothing;
    }
    unsafe {
        let size = GlobalSize(source);
        if size == 0 {
            return nothing;
        }
        let copy = GlobalAlloc(if flags == 0 { GMEM_MOVEABLE } else { flags }, size);
        if copy.is_null() {
            return nothing;
        }
        let (from, to) = (GlobalLock(source), GlobalLock(copy));
        if !from.is_null() && !to.is_null() {
            core::ptr::copy_nonoverlapping(from as *const u8, to as *mut u8, size);
        }
        GlobalUnlock(source);
        GlobalUnlock(copy);
        if from.is_null() || to.is_null() {
            GlobalFree(copy);
            return nothing;
        }
        copy
    }
}
