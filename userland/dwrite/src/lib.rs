//! `dwrite.dll`: DirectWrite, which is how a Windows program finds fonts,
//! measures letters and gets their shapes and pixels.
//!
//! It is written for Chromium, whose text goes through Skia's DirectWrite
//! code, and does what those two ask (design/CHROMIUM.md). They lay text
//! out for themselves - which glyph goes where is HarfBuzz's work - and
//! want from here:
//!
//! - the machine's fonts by family, weight, stretch and style, and which
//!   font has a character theirs lacks;
//! - a font out of any bytes they have, through a loader of their own;
//! - glyph numbers, measurements, tables, outlines, and glyphs drawn into
//!   a buffer, plain or in coloured layers.
//!
//! The font formats are read and drawn by this library's own code:
//! TrueType and PostScript (CFF) outlines, collections, variable fonts.
//!
//! What is not here says so when called. There is no text layout and no
//! text analyser (`CreateTextLayout`, `CreateTextAnalyzer` and what goes
//! with them return E_NOTIMPL). Instructions for fitting letters to the
//! pixel grid are not run, so small text is a little softer than
//! Microsoft's, with the same widths. Coloured glyphs are those made of
//! flat layers (`COLR` version 0); pictures, SVG and gradients are not
//! offered. Interfaces from `IDWriteFactory4` on are refused with
//! E_NOINTERFACE, which their callers take as an older Windows.
//!
//! A font may come from a web page, so every number in one is doubted
//! (sfnt.rs). The font code knows nothing of Windows and is tested on the
//! build machine, against Microsoft's own answers (tools/dwritecheck).

#![no_std]
#![allow(non_snake_case)]

extern crate alloc;

mod cff;
mod com;
mod fallback;
mod family;
#[path = "../../common/fontnames.rs"]
mod fontnames;
mod glyf;
mod mem;
mod names;
mod num;
mod one;
mod outline;
mod raster;
mod sfnt;
mod sys;
mod vary;

use core::ffi::c_void;

#[global_allocator]
static HEAP: sys::Heap = sys::Heap;

#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    // An illegal instruction, which the kernel reports with the name of
    // this library and the address.
    unsafe { core::arch::asm!("ud2", options(noreturn)) }
}

#[unsafe(no_mangle)]
pub extern "system" fn DllMain(_module: *mut c_void, _reason: u32, _reserved: *mut c_void) -> i32 {
    1
}

/// The one function: a factory, shared by the process or the caller's
/// own.
#[unsafe(no_mangle)]
pub extern "system" fn DWriteCreateFactory(
    kind: i32, iid: *const windows_core::GUID, factory: *mut *mut c_void,
) -> windows_core::HRESULT {
    com::factory::create(kind, iid, factory)
}
