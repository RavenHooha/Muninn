//! `gdi32.dll`: drawing.
//!
//! - `object`: the table of things a handle can name, and their lives.
//! - `dc`: device contexts - what is drawn on, with what, where, and
//!   within what.
//! - `region`, `bitmap`, `paint`: sets of pixels, pictures, brushes and
//!   pens.
//! - `blit`, `shape`, `text`: what draws with them.
//! - `face`, `fonts`: a font as it is asked for, and the machine's font
//!   files. The files are read and their letters drawn by DirectWrite's
//!   code, taken in by path below so that there is one of it.
//! - `path`: what the same calls would have drawn, kept, and used after.
//!
//! A window's context draws on the window's surface as the kernel has it;
//! user32 makes those contexts, through the few `muninn_` calls here that
//! are not Windows'. The answers are Windows' own, asked of it by
//! `userland/apitest/src/gdi.rs`.
//!
//! Not here: metafiles and printers (`absent` has their calls, which say
//! so), drawing straight on the screen, and for a wide pen its dashes and
//! the ends and joins it asked for. What text does not do is at the head
//! of `text`.

#![no_std]
#![allow(non_snake_case)]

extern crate alloc;

mod absent;
mod bitmap;
mod blit;
mod dc;
mod face;
mod fonts;
mod heap;
mod object;
mod paint;
mod path;
mod region;
mod shape;
mod text;

// DirectWrite's reading of font files and its drawing of their letters
// (userland/dwrite), as they are: its files name each other from the
// crate's root, so they sit at this one's. Not all of each is used here.
#[allow(dead_code)]
#[path = "../../dwrite/src/cff.rs"]
mod cff;
#[allow(dead_code)]
#[path = "../../dwrite/src/family.rs"]
mod family;
#[path = "../../common/fontnames.rs"]
mod fontnames;
#[allow(dead_code)]
#[path = "../../dwrite/src/glyf.rs"]
mod glyf;
#[allow(dead_code)]
#[path = "../../dwrite/src/names.rs"]
mod names;
#[allow(dead_code)]
#[path = "../../dwrite/src/num.rs"]
mod num;
#[allow(dead_code)]
#[path = "../../dwrite/src/one.rs"]
mod one;
#[allow(dead_code)]
#[path = "../../dwrite/src/outline.rs"]
mod outline;
#[allow(dead_code)]
#[path = "../../dwrite/src/raster.rs"]
mod raster;
#[allow(dead_code)]
#[path = "../../dwrite/src/sfnt.rs"]
mod sfnt;
#[allow(dead_code)]
#[path = "../../dwrite/src/sys.rs"]
mod sys;
#[allow(dead_code)]
#[path = "../../dwrite/src/vary.rs"]
mod vary;

use core::ffi::c_void;
use object::{fail, with, Handle, ERROR_INVALID_HANDLE, ERROR_INVALID_PARAMETER, ERROR_NOT_SUPPORTED};

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn muninn_log(text: *const u8, len: u64) -> u64;
    fn ExitProcess(code: u32) -> !;
}

#[unsafe(no_mangle)]
pub extern "system" fn DllMain(_module: *mut c_void, _reason: u32, _reserved: *mut c_void) -> i32 { 1 }

#[panic_handler]
fn panic(info: &core::panic::PanicInfo) -> ! {
    // A library that panics has no caller to tell. Spinning here would
    // hang the program that loaded it with nothing to say why - the
    // dialog manager did exactly that once, and it took a run with
    // narration on both sides to find. So it says where, on the log,
    // and ends the program with a number no program uses for itself.
    let mut line = [0u8; 512];
    let mut n = 0;
    let mut put = |b: &[u8]| {
        for &c in b {
            if n < line.len() {
                line[n] = c;
                n += 1;
            }
        }
    };
    put(b"gdi32 panicked");
    if let Some(at) = info.location() {
        put(b" at ");
        put(at.file().as_bytes());
        put(b":");
        let mut digits = [0u8; 10];
        let mut v = at.line();
        let mut k = digits.len();
        loop {
            k -= 1;
            digits[k] = b'0' + (v % 10) as u8;
            v /= 10;
            if v == 0 { break; }
        }
        put(&digits[k..]);
    }
    unsafe {
        muninn_log(line.as_ptr(), n as u64);
        ExitProcess(101)
    }
}

// ---- the kernel-mode display thunks ----------------------------------
//
// `D3DKMT*` are the user-mode doors into the Windows display driver's
// kernel half: opening an adapter by LUID or GDI name, making a kernel
// device, and sharing allocations, keyed mutexes and sync objects
// between processes and APIs by NT handle. Each takes one pointer to a
// structure of arguments and returns an NTSTATUS.
//
// There is no WDDM kernel here, and no adapter handle to give out, so
// every one answers STATUS_NOT_SUPPORTED. That is a true answer and a
// safe one: DXVK reaches for these only for interop - D3D9/D3D11
// shared resources, keyed mutexes, the D3DKMT adapter handle a
// shared-resource path needs - and treats failure as "this resource
// cannot be shared", carrying on with the Vulkan device it already has.
// Nothing it needs to draw goes through them.

/// STATUS_NOT_SUPPORTED, 0xC00000BB, as the signed NTSTATUS it is.
const STATUS_NOT_SUPPORTED: i32 = 0xC000_00BB_u32 as i32;

macro_rules! not_supported {
    ($($name:ident)*) => {$(
        #[unsafe(no_mangle)]
        pub extern "win64" fn $name(_args: *mut c_void) -> i32 {
            STATUS_NOT_SUPPORTED
        }
    )*};
}

not_supported! {
    D3DKMTCloseAdapter
    D3DKMTCreateDCFromMemory
    D3DKMTCreateDevice
    D3DKMTCreateKeyedMutex2
    D3DKMTDestroyAllocation
    D3DKMTDestroyDCFromMemory
    D3DKMTDestroyDevice
    D3DKMTDestroyKeyedMutex
    D3DKMTDestroySynchronizationObject
    D3DKMTEnumAdapters2
    D3DKMTEscape
    D3DKMTOpenAdapterFromGdiDisplayName
    D3DKMTOpenAdapterFromHdc
    D3DKMTOpenAdapterFromLuid
    D3DKMTOpenKeyedMutex
    D3DKMTOpenResource2
    D3DKMTOpenResourceFromNtHandle
    D3DKMTOpenSyncObjectFromNtHandle
    D3DKMTOpenSynchronizationObject
    D3DKMTQueryAdapterInfo
    D3DKMTQueryResourceInfo
    D3DKMTQueryResourceInfoFromNtHandle
    D3DKMTShareObjects
}

// ---- OpenGL's pixel formats --------------------------------------------
//
// The three calls GDI makes on OpenGL's behalf: pick a pixel format for
// a device context, set it, and present the back buffer. On Windows they
// reach the OpenGL driver (the ICD) a graphics card installs. There is
// no OpenGL here at all - the GPU is driven through Vulkan, which is
// what DXVK turns Direct3D into - so there is no pixel format to choose
// and none can be set or presented. A program that asks is one trying
// OpenGL, and refusing at the first call sends it to its other renderer
// (for a Unity player, Direct3D 11) before it has built anything on top.

const ERROR_INVALID_PIXEL_FORMAT: u32 = 2000;

/// 0, the "no format matched" answer, with ERROR_NOT_SUPPORTED: there
/// are no formats to match against.
#[unsafe(no_mangle)]
pub extern "win64" fn ChoosePixelFormat(_dc: Handle, _wanted: *const c_void) -> i32 {
    fail(ERROR_NOT_SUPPORTED);
    0
}

/// How many formats there are, and what one is: none, and nothing.
#[unsafe(no_mangle)]
pub extern "win64" fn DescribePixelFormat(dc: Handle, _format: i32, _room: u32, _out: *mut c_void) -> i32 {
    let is = with(|g| g.dc(dc).is_some());
    fail(if is { ERROR_NOT_SUPPORTED } else { ERROR_INVALID_HANDLE });
    0
}

/// 0: the context has none set.
#[unsafe(no_mangle)]
pub extern "win64" fn GetPixelFormat(dc: Handle) -> i32 {
    if with(|g| g.dc(dc).is_none()) {
        fail(ERROR_INVALID_HANDLE);
    }
    0
}

/// FALSE with ERROR_INVALID_PIXEL_FORMAT: whatever number was passed,
/// ChoosePixelFormat never gave it out, so it names no format.
#[unsafe(no_mangle)]
pub extern "win64" fn SetPixelFormat(_dc: Handle, _format: i32, _wanted: *const c_void) -> i32 {
    fail(ERROR_INVALID_PIXEL_FORMAT);
    0
}

/// FALSE with ERROR_INVALID_PIXEL_FORMAT: no device context here has a
/// pixel format, so none has a back buffer to swap.
#[unsafe(no_mangle)]
pub extern "win64" fn SwapBuffers(_dc: Handle) -> i32 {
    fail(ERROR_INVALID_PIXEL_FORMAT);
    0
}

/// The file with the display's colours in it. There is none: colours go to
/// the panel as they are, and a program told so takes it for sRGB.
#[unsafe(no_mangle)]
pub extern "win64" fn GetICMProfileW(dc: Handle, _room: *mut u32, _name: *mut u16) -> i32 {
    const ERROR_PROFILE_NOT_FOUND: u32 = 2016;
    let is = with(|g| g.dc(dc).is_some());
    fail(if is { ERROR_PROFILE_NOT_FOUND } else { ERROR_INVALID_PARAMETER });
    0
}
