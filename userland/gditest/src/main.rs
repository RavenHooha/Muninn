//! What a real Windows program asks GDI for, asked and then checked.
//!
//! PuTTY's import table named thirty-eight functions this kernel did
//! not have, and most of them are about measuring and drawing text
//! rather than blitting a bitmap. They are easy to write and easy to
//! write wrongly - an off-by-one in a text extent is invisible until
//! a terminal wraps a column early - so this program asks for each
//! one and then reads the pixels back out of the surface it drew on.
//!
//! It draws into a bitmap in a memory context rather than onto a window: the
//! path to the screen is already proven by `windowtest`, and what is
//! in question here is whether a brush fills what it says it fills.
//! Reading its own memory is not a weaker test for that - it is the
//! same pixels the screen would have been given.
//!
//! The font a context begins with is whatever this machine makes of
//! Windows' "System" - a face of a font file, or the kernel's cell font
//! where there is no file - so the checks on it are of what holds for
//! any font: a string is as wide as its characters together. Fonts asked
//! for by name are `fonts.rs`.
//!
//! Exit 7 if everything agreed, 40 if anything did not, and the line
//! it prints says which.

#![no_std]
#![no_main]
#![allow(non_snake_case)]

use core::ffi::c_void;

mod fonts;

type Handle = *mut c_void;

const STD_OUTPUT_HANDLE: u32 = 0xFFFF_FFF5;

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn GetStdHandle(which: u32) -> Handle;
    fn WriteFile(
        file: Handle, buf: *const u8, len: u32, wrote: *mut u32,
        overlapped: *mut c_void,
    ) -> i32;
    fn ExitProcess(code: u32) -> !;
}

#[link(name = "gdi32", kind = "raw-dylib")]
unsafe extern "system" {
    fn CreateCompatibleDC(dc: Handle) -> Handle;
    fn CreateBitmap(w: i32, h: i32, planes: u32, bits: u32, from: *const u8) -> Handle;
    fn DeleteDC(dc: Handle) -> i32;
    fn DeleteObject(object: Handle) -> i32;
    fn SelectObject(dc: Handle, object: Handle) -> Handle;
    fn CreateSolidBrush(colour: u32) -> Handle;
    fn CreatePen(style: i32, width: i32, colour: u32) -> Handle;
    fn GetStockObject(which: i32) -> Handle;
    fn Rectangle(dc: Handle, l: i32, t: i32, r: i32, b: i32) -> i32;
    fn MoveToEx(dc: Handle, x: i32, y: i32, old: *mut i32) -> i32;
    fn LineTo(dc: Handle, x: i32, y: i32) -> i32;
    fn SetPixel(dc: Handle, x: i32, y: i32, colour: u32) -> u32;
    fn GetPixel(dc: Handle, x: i32, y: i32) -> u32;
    fn GetTextMetricsA(dc: Handle, tm: *mut u8) -> i32;
    fn GetCharWidth32A(dc: Handle, first: u32, last: u32, buf: *mut i32) -> i32;
    fn GetTextExtentExPointA(
        dc: Handle, text: *const u8, count: i32, max: i32,
        fit: *mut i32, dx: *mut i32, size: *mut i32,
    ) -> i32;
    fn ExtTextOutA(
        dc: Handle, x: i32, y: i32, options: u32, rect: *const i32,
        text: *const u8, count: u32, dx: *const i32,
    ) -> i32;
    fn SetTextColor(dc: Handle, colour: u32) -> u32;
    fn SetBkColor(dc: Handle, colour: u32) -> u32;
    fn SetTextAlign(dc: Handle, align: u32) -> u32;
    fn GetObjectA(object: Handle, size: i32, out: *mut u8) -> i32;
}

const W: i32 = 200;
const H: i32 = 80;
const ETO_OPAQUE: u32 = 0x0002;

fn say(text: &str) {
    unsafe {
        let out = GetStdHandle(STD_OUTPUT_HANDLE);
        let mut wrote = 0u32;
        WriteFile(out, text.as_ptr(), text.len() as u32, &mut wrote,
                  core::ptr::null_mut());
    }
}

/// A colour as `GetPixel` gives it back, so a comparison is against
/// what was asked for rather than against a byte order.
fn same(got: u32, want: u32) -> bool {
    got & 0x00FF_FFFF == want & 0x00FF_FFFF
}

#[unsafe(no_mangle)]
pub extern "win64" fn start() -> ! {
    let mut trouble = 0u32;
    unsafe {
        let dc = CreateCompatibleDC(core::ptr::null_mut());
        let bitmap = CreateBitmap(W, H, 1, 32, core::ptr::null());
        // A new one starts black, and the first thing it is selected
        // over is the one-pixel bitmap every memory context begins with.
        let first = SelectObject(dc, bitmap);
        if dc.is_null() || bitmap.is_null() || first.is_null() {
            say("  gditest: no surface to draw on\n");
            ExitProcess(40);
        }

        // ---- the font, measured ---------------------------------
        //
        // A terminal lays itself out on these numbers before it draws
        // anything, so they have to be internally consistent: the
        // widths of its characters must add up to the width a string
        // of them actually takes.
        let mut tm = [0u8; 64];
        if GetTextMetricsA(dc, tm.as_mut_ptr()) == 0 {
            trouble |= 1;
        }
        let height = (tm.as_ptr() as *const i32).read_unaligned();
        let ascent = (tm.as_ptr().add(4) as *const i32).read_unaligned();
        let descent = (tm.as_ptr().add(8) as *const i32).read_unaligned();
        let ave = (tm.as_ptr().add(20) as *const i32).read_unaligned();
        if height <= 0 || ave <= 0 || ascent + descent != height {
            trouble |= 2;
        }

        // A run of characters asked about together and one alone must
        // be told the same width.
        let mut widths = [0i32; 8];
        let mut alone = 0i32;
        if GetCharWidth32A(dc, b'a' as u32, b'h' as u32,
                           widths.as_mut_ptr()) == 0
            || GetCharWidth32A(dc, b'c' as u32, b'c' as u32, &mut alone) == 0
            || widths.iter().any(|&w| w <= 0) || widths[2] != alone
        {
            trouble |= 4;
        }
        let reach = |n: usize| widths[..n].iter().sum::<i32>();

        // Eight characters must measure what the eight are wide, and
        // the fit must be the number that gets there - the arithmetic
        // a terminal breaks lines with.
        let text = b"abcdefgh";
        let mut dx = [0i32; 8];
        let mut size = [0i32; 2];
        let mut fit = 0i32;
        if GetTextExtentExPointA(dc, text.as_ptr(), 8, reach(3),
                                 &mut fit, dx.as_mut_ptr(),
                                 size.as_mut_ptr()) == 0
            || size[0] != reach(8) || size[1] != height
            || dx[0] != reach(1) || dx[2] != reach(3)
            // Windows says how far the ones that fit reach, and no more.
            || dx[3] != 0 || fit != 3
        {
            trouble |= 8;
        }

        // ---- a brush fills, a pen outlines -----------------------
        let brush = CreateSolidBrush(0x0000_FF00);   // green
        let pen = CreatePen(0, 1, 0x00FF_0000);      // blue in COLORREF
        SelectObject(dc, brush);
        SelectObject(dc, pen);
        Rectangle(dc, 10, 10, 60, 40);
        // Inside is the brush, the edge is the pen.
        if !same(GetPixel(dc, 30, 25), 0x0000_FF00) {
            trouble |= 16;
        }
        if !same(GetPixel(dc, 10, 10), 0x00FF_0000) {
            trouble |= 32;
        }
        // And outside is untouched - a fill that runs over is worse
        // than one that does not happen.
        if !same(GetPixel(dc, 70, 25), 0) {
            trouble |= 64;
        }

        // A null brush must not fill, so what is already there stays.
        SelectObject(dc, GetStockObject(5));
        Rectangle(dc, 20, 20, 50, 35);
        if !same(GetPixel(dc, 30, 25), 0x0000_FF00) {
            trouble |= 128;
        }

        // ---- a line goes where it was told -----------------------
        SelectObject(dc, CreatePen(0, 1, 0x0000_00FF));  // red
        MoveToEx(dc, 100, 10, core::ptr::null_mut());
        LineTo(dc, 100, 40);
        if !same(GetPixel(dc, 100, 25), 0x0000_00FF)
            || !same(GetPixel(dc, 101, 25), 0)
        {
            trouble |= 256;
        }

        // ---- one pixel, there and back ---------------------------
        SetPixel(dc, 150, 50, 0x0012_3456);
        if !same(GetPixel(dc, 150, 50), 0x0012_3456) {
            trouble |= 512;
        }

        // ---- text, opaque, where it was asked for ----------------
        //
        // ETO_OPAQUE fills the rectangle first: that is how a
        // terminal erases a cell before writing it, so the fill has
        // to happen even where the glyph does not cover.
        SetTextColor(dc, 0x00FF_FFFF);
        SetBkColor(dc, 0x0000_8080);
        SetTextAlign(dc, 0);
        let mut wide = 0i32;
        GetCharWidth32A(dc, b'M' as u32, b'M' as u32, &mut wide);
        let box_ = [10i32, 50, 10 + wide * 4, 50 + height];
        ExtTextOutA(dc, 10, 50, ETO_OPAQUE, box_.as_ptr(),
                    b"MMMM".as_ptr(), 4, core::ptr::null());
        // The corner of the opaque box belongs to the background.
        if !same(GetPixel(dc, 10 + wide * 4 - 1, 50 + height - 1),
                 0x0000_8080) {
            trouble |= 1024;
        }
        // And somewhere in those four solid letters the ink must be
        // brighter than the background it sits on.
        let mut ink = false;
        for y in 50..50 + height {
            for x in 10..10 + wide * 4 {
                if same(GetPixel(dc, x, y), 0x00FF_FFFF) {
                    ink = true;
                }
            }
        }
        if !ink {
            trouble |= 2048;
        }

        // ---- and the font describes itself -----------------------
        //
        // The stock font is asked for by the height of its cell, and
        // the font it comes to is as near under that as it has.
        let mut lf = [0u8; 64];
        if GetObjectA(GetStockObject(13), 60, lf.as_mut_ptr()) != 60 {
            trouble |= 4096;
        } else {
            let lfh = (lf.as_ptr() as *const i32).read_unaligned();
            if height > lfh || height < lfh - 2 || lf[28] == 0 {
                trouble |= 8192;
            }
        }

        // ---- fonts by name, each failure on a line of its own ------
        if !fonts::checks(dc) {
            trouble |= 0x8000;
        }

        // ---- a handle is good until its object is deleted --------
        SelectObject(dc, first);
        if DeleteObject(bitmap) == 0 || DeleteObject(bitmap) != 0 || !SelectObject(dc, bitmap).is_null() || DeleteDC(dc) == 0 {
            trouble |= 0x4000;
        }
    }

    if trouble == 0 {
        say("  gditest: metrics, brush, pen, pixel, opaque text and \
             fonts by name all agreed\n");
        unsafe { ExitProcess(7) }
    }
    // Which ones failed, as a bit per test, so a failure names itself
    // without a debugger.
    let mut digits = *b"  gditest: trouble 0x00000000\n";
    let mut v = trouble;
    let mut at = digits.len() - 2;
    while at > digits.len() - 10 {
        digits[at] = b"0123456789abcdef"[(v & 0xF) as usize];
        v >>= 4;
        at -= 1;
    }
    say(unsafe { core::str::from_utf8_unchecked(&digits) });
    unsafe { ExitProcess(40) }
}

// The compiler calls for these when it copies, clears or compares more
// than a few bytes, and there is no C runtime here to have them. They
// read and write volatile, so that the compiler does not see in each a
// call to itself.

#[unsafe(no_mangle)]
pub unsafe extern "C" fn memcpy(to: *mut c_void, from: *const c_void, n: usize) -> *mut c_void {
    for i in 0..n {
        unsafe { (to as *mut u8).add(i).write_volatile((from as *const u8).add(i).read_volatile()) };
    }
    to
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn memset(to: *mut c_void, value: i32, n: usize) -> *mut c_void {
    for i in 0..n {
        unsafe { (to as *mut u8).add(i).write_volatile(value as u8) };
    }
    to
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn memcmp(a: *const c_void, b: *const c_void, n: usize) -> i32 {
    for i in 0..n {
        let (x, y) = unsafe { ((a as *const u8).add(i).read_volatile(), (b as *const u8).add(i).read_volatile()) };
        if x != y {
            return x as i32 - y as i32;
        }
    }
    0
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    unsafe { ExitProcess(101) }
}
