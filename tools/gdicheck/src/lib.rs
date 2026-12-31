//! GDI's fonts (`userland/gdi32/src/face.rs`) tested on this computer.
//!
//! The file that matches a `LOGFONT` to a font and measures the font at a
//! size is built as it is, with the font code of `userland/dwrite` it
//! stands on, the way `dwritecheck` builds that: a copy made for testing
//! would drift from what runs. The tests ask Windows' own GDI the same
//! questions (tests/against_windows.rs) - of the fonts Muninn's stick
//! carries, which are given to the test's own process and to nothing
//! else, and of whatever fonts this machine has.
//!
//!     cargo test -p gdicheck -- --nocapture

#![allow(dead_code, clippy::missing_safety_doc)]

extern crate alloc;

#[path = "../../../userland/dwrite/src/cff.rs"]
pub mod cff;
#[path = "../../../userland/gdi32/src/face.rs"]
pub mod face;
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
#[path = "../../../userland/dwrite/src/vary.rs"]
pub mod vary;
