//! DWrite.dll (`userland/dwrite`) tested on this computer.
//!
//! Its files are built as they are, the way `memcheck` builds the
//! kernel's: a copy made for testing would drift from what runs. All of
//! it is here but the C runtime stand-ins and the entry points, so the
//! same program can ask Microsoft's DirectWrite and this one the same
//! questions through the same interfaces (tests/against_windows.rs), and
//! feed this one fonts that are broken (tests/broken.rs).
//!
//!     cargo test -p dwritecheck --release -- --nocapture

#![allow(dead_code, non_snake_case, clippy::missing_safety_doc)]

extern crate alloc;

#[path = "../../../userland/dwrite/src/cff.rs"]
pub mod cff;
#[path = "../../../userland/dwrite/src/com/mod.rs"]
pub mod com;
#[path = "../../../userland/dwrite/src/fallback.rs"]
pub mod fallback;
#[path = "../../../userland/dwrite/src/family.rs"]
pub mod family;
#[path = "../../../userland/common/fontnames.rs"]
pub mod fontnames;
#[path = "../../../userland/dwrite/src/glyf.rs"]
pub mod glyf;
#[path = "../../../userland/dwrite/src/names.rs"]
pub mod names;
#[path = "../../../userland/dwrite/src/num.rs"]
pub mod num;
#[path = "../../../userland/dwrite/src/one.rs"]
pub mod one;
#[path = "../../../userland/dwrite/src/outline.rs"]
pub mod outline;
#[path = "../../../userland/dwrite/src/raster.rs"]
pub mod raster;
#[path = "../../../userland/dwrite/src/sfnt.rs"]
pub mod sfnt;
#[path = "../../../userland/dwrite/src/sys.rs"]
pub mod sys;
#[path = "../../../userland/dwrite/src/vary.rs"]
pub mod vary;

/// The small font Muninn's own test program makes.
#[path = "../../../userland/dwtest/src/font.rs"]
pub mod testfont;
