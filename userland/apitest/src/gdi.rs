//! gdi32: contexts, the objects they hold, and what is drawn on them -
//! clipping, transforms, raster operations and pictures of every depth -
//! all in memory, with nothing on the screen. Every answer expected here
//! is the one Windows 11 gave when this was run there. Where a machine's
//! screen or fonts decide the answer, only what holds on any is asked.

use crate::{check, check_val, last_error, section, set_last_error, w, Handle};
use core::ffi::c_void;
use core::ptr::{null, null_mut};

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn GetCurrentProcess() -> Handle;
}

#[link(name = "user32", kind = "raw-dylib")]
unsafe extern "system" {
    fn GetDC(window: Handle) -> Handle;
    fn ReleaseDC(window: Handle, dc: Handle) -> i32;
    fn GetGuiResources(process: Handle, which: u32) -> u32;
}

type Rect = [i32; 4];

#[link(name = "gdi32", kind = "raw-dylib")]
unsafe extern "system" {
    fn CreateCompatibleDC(dc: Handle) -> Handle;
    fn CreateDCW(driver: *const u16, device: *const u16, port: *const u16, mode: *const c_void) -> Handle;
    fn CreateICW(driver: *const u16, device: *const u16, port: *const u16, mode: *const c_void) -> Handle;
    fn DeleteDC(dc: Handle) -> i32;
    fn SaveDC(dc: Handle) -> i32;
    fn RestoreDC(dc: Handle, to: i32) -> i32;
    fn GetDeviceCaps(dc: Handle, what: i32) -> i32;
    fn GdiFlush() -> i32;

    fn SelectObject(dc: Handle, object: Handle) -> Handle;
    fn DeleteObject(object: Handle) -> i32;
    fn DeleteMetaFile(h: Handle) -> i32;
    fn DeleteEnhMetaFile(h: Handle) -> i32;
    fn GetObjectType(object: Handle) -> u32;
    fn GetCurrentObject(dc: Handle, kind: u32) -> Handle;
    fn GetStockObject(which: i32) -> Handle;
    fn GetObjectW(object: Handle, room: i32, out: *mut c_void) -> i32;
    fn CreateSolidBrush(colour: u32) -> Handle;
    fn CreatePatternBrush(bitmap: Handle) -> Handle;
    fn CreatePen(style: i32, width: i32, colour: u32) -> Handle;
    fn CreateBitmap(w: i32, h: i32, planes: u32, bits: u32, from: *const c_void) -> Handle;
    fn CreateCompatibleBitmap(dc: Handle, w: i32, h: i32) -> Handle;
    fn CreateDIBSection(dc: Handle, info: *const c_void, usage: u32, bits: *mut *mut u8, section: Handle, offset: u32) -> Handle;

    fn SetTextColor(dc: Handle, colour: u32) -> u32;
    fn GetTextColor(dc: Handle) -> u32;
    fn SetBkColor(dc: Handle, colour: u32) -> u32;
    fn GetBkMode(dc: Handle) -> i32;
    fn SetBkMode(dc: Handle, mode: i32) -> i32;
    fn SetROP2(dc: Handle, rop: i32) -> i32;
    fn GetROP2(dc: Handle) -> i32;
    fn SetStretchBltMode(dc: Handle, mode: i32) -> i32;
    fn SetGraphicsMode(dc: Handle, mode: i32) -> i32;
    fn SetArcDirection(dc: Handle, way: i32) -> i32;
    fn SetMapMode(dc: Handle, mode: i32) -> i32;
    fn SetViewportOrgEx(dc: Handle, x: i32, y: i32, was: *mut [i32; 2]) -> i32;
    fn SetWindowExtEx(dc: Handle, x: i32, y: i32, was: *mut [i32; 2]) -> i32;
    fn SetViewportExtEx(dc: Handle, x: i32, y: i32, was: *mut [i32; 2]) -> i32;
    fn LPtoDP(dc: Handle, points: *mut [i32; 2], n: i32) -> i32;
    fn SetWorldTransform(dc: Handle, m: *const [f32; 6]) -> i32;
    fn GetWorldTransform(dc: Handle, m: *mut [f32; 6]) -> i32;
    fn ModifyWorldTransform(dc: Handle, m: *const [f32; 6], how: u32) -> i32;
    fn SetDCBrushColor(dc: Handle, colour: u32) -> u32;
    fn SetDCPenColor(dc: Handle, colour: u32) -> u32;
    fn SetBrushOrgEx(dc: Handle, x: i32, y: i32, was: *mut [i32; 2]) -> i32;

    fn CreateRectRgn(l: i32, t: i32, r: i32, b: i32) -> Handle;
    fn CreateRectRgnIndirect(r: *const Rect) -> Handle;
    fn CombineRgn(into: Handle, a: Handle, b: Handle, mode: i32) -> i32;
    fn OffsetRgn(r: Handle, x: i32, y: i32) -> i32;
    fn EqualRgn(a: Handle, b: Handle) -> i32;
    fn PtInRegion(r: Handle, x: i32, y: i32) -> i32;
    fn GetRgnBox(r: Handle, into: *mut Rect) -> i32;
    fn SelectClipRgn(dc: Handle, r: Handle) -> i32;
    fn GetClipRgn(dc: Handle, into: Handle) -> i32;
    fn GetClipBox(dc: Handle, into: *mut Rect) -> i32;
    fn IntersectClipRect(dc: Handle, l: i32, t: i32, r: i32, b: i32) -> i32;
    fn ExcludeClipRect(dc: Handle, l: i32, t: i32, r: i32, b: i32) -> i32;

    fn BitBlt(dc: Handle, x: i32, y: i32, w: i32, h: i32, from: Handle, sx: i32, sy: i32, rop: u32) -> i32;
    fn StretchBlt(dc: Handle, x: i32, y: i32, w: i32, h: i32, from: Handle, sx: i32, sy: i32, sw: i32, sh: i32, rop: u32) -> i32;
    fn PatBlt(dc: Handle, x: i32, y: i32, w: i32, h: i32, rop: u32) -> i32;
    fn GdiAlphaBlend(dc: Handle, x: i32, y: i32, w: i32, h: i32, from: Handle, sx: i32, sy: i32, sw: i32, sh: i32, how: u32) -> i32;
    fn SetDIBits(dc: Handle, bitmap: Handle, start: u32, lines: u32, bits: *const c_void, info: *const c_void, usage: u32) -> i32;
    fn GetDIBits(dc: Handle, bitmap: Handle, start: u32, lines: u32, bits: *mut c_void, info: *mut c_void, usage: u32) -> i32;
    fn SetDIBitsToDevice(dc: Handle, x: i32, y: i32, w: u32, h: u32, sx: i32, sy: i32, start: u32, lines: u32,
                         bits: *const c_void, info: *const c_void, usage: u32) -> i32;
    fn StretchDIBits(dc: Handle, x: i32, y: i32, w: i32, h: i32, sx: i32, sy: i32, sw: i32, sh: i32,
                     bits: *const c_void, info: *const c_void, usage: u32, rop: u32) -> i32;
    fn SetPixel(dc: Handle, x: i32, y: i32, colour: u32) -> u32;
    fn GetPixel(dc: Handle, x: i32, y: i32) -> u32;
    fn Rectangle(dc: Handle, l: i32, t: i32, r: i32, b: i32) -> i32;
    fn Ellipse(dc: Handle, l: i32, t: i32, r: i32, b: i32) -> i32;
    fn MoveToEx(dc: Handle, x: i32, y: i32, was: *mut [i32; 2]) -> i32;
    fn LineTo(dc: Handle, x: i32, y: i32) -> i32;

    fn BeginPath(dc: Handle) -> i32;
    fn EndPath(dc: Handle) -> i32;
    fn AbortPath(dc: Handle) -> i32;
    fn CloseFigure(dc: Handle) -> i32;
    fn FillPath(dc: Handle) -> i32;
    fn StrokePath(dc: Handle) -> i32;
    fn StrokeAndFillPath(dc: Handle) -> i32;
    fn FlattenPath(dc: Handle) -> i32;
    fn WidenPath(dc: Handle) -> i32;
    fn SelectClipPath(dc: Handle, mode: i32) -> i32;
    fn PathToRegion(dc: Handle) -> Handle;
    fn GetPath(dc: Handle, points: *mut [i32; 2], kinds: *mut u8, room: i32) -> i32;
    fn SetMiterLimit(dc: Handle, limit: f32, was: *mut f32) -> i32;
    fn Polyline(dc: Handle, points: *const [i32; 2], n: i32) -> i32;
    fn Polygon(dc: Handle, points: *const [i32; 2], n: i32) -> i32;
    fn PolyBezier(dc: Handle, points: *const [i32; 2], n: u32) -> i32;
    fn PolyBezierTo(dc: Handle, points: *const [i32; 2], n: u32) -> i32;
    fn RoundRect(dc: Handle, l: i32, t: i32, r: i32, b: i32, w: i32, h: i32) -> i32;
    fn GetCurrentPositionEx(dc: Handle, at: *mut [i32; 2]) -> i32;
    fn ExtCreatePen(style: u32, width: u32, brush: *const [u32; 4], count: u32, strokes: *const u32) -> Handle;
    fn StartDocW(dc: Handle, document: *const c_void) -> i32;
    fn StartPage(dc: Handle) -> i32;
    fn EndPage(dc: Handle) -> i32;
    fn EndDoc(dc: Handle) -> i32;
    fn SetAbortProc(dc: Handle, ask: *const c_void) -> i32;
    fn CancelDC(dc: Handle) -> i32;
    fn ExtEscape(dc: Handle, escape: i32, size: i32, data: *const u8, room: i32, out: *mut u8) -> i32;
    fn GdiComment(dc: Handle, size: u32, data: *const u8) -> i32;
    fn CloseEnhMetaFile(dc: Handle) -> Handle;
    fn PlayEnhMetaFile(dc: Handle, recording: Handle, bounds: *const Rect) -> i32;
    fn GetEnhMetaFileBits(recording: Handle, room: u32, out: *mut u8) -> u32;
    fn GetEnhMetaFileHeader(recording: Handle, room: u32, out: *mut u8) -> u32;
    fn SetEnhMetaFileBits(size: u32, bytes: *const u8) -> Handle;
    fn EnumEnhMetaFile(dc: Handle, recording: Handle, each: *const c_void, with: *const c_void, bounds: *const Rect) -> i32;

    fn DescribePixelFormat(dc: Handle, which: i32, room: u32, out: *mut c_void) -> i32;
    fn GetPixelFormat(dc: Handle) -> i32;
    fn GetICMProfileW(dc: Handle, room: *mut u32, out: *mut u16) -> i32;
    fn GetTextMetricsW(dc: Handle, out: *mut [i32; 15]) -> i32;
    fn GetTextFaceA(dc: Handle, room: i32, out: *mut u8) -> i32;
    fn GetTextFaceW(dc: Handle, room: i32, out: *mut u16) -> i32;
    fn GetFontData(dc: Handle, table: u32, from: u32, out: *mut c_void, room: u32) -> u32;
    fn TextOutW(dc: Handle, x: i32, y: i32, text: *const u16, n: i32) -> i32;
    fn GetTextExtentPoint32W(dc: Handle, text: *const u16, n: i32, out: *mut [i32; 2]) -> i32;
}

const NONE: Handle = null_mut();
const WHITE_BRUSH: i32 = 0;
const BLACK_BRUSH: i32 = 4;
const NULL_BRUSH: i32 = 5;
const BLACK_PEN: i32 = 7;
const NULL_PEN: i32 = 8;
const SYSTEM_FONT: i32 = 13;
const DC_BRUSH: i32 = 18;
const DC_PEN: i32 = 19;
const SRCCOPY: u32 = 0x00CC_0020;
const SRCINVERT: u32 = 0x0066_0046;
const SRCAND: u32 = 0x0088_00C6;
const PATCOPY: u32 = 0x00F0_0021;
const DSTINVERT: u32 = 0x0055_0009;
/// The pattern where the source is white, and what is there where it is
/// black: an operation without a name, of all three operands.
const PATTERN_THROUGH_SOURCE: u32 = 0x00E2_0746;

/// What a call gave and the error it left, which is 0xCCCC if it left none.
fn with_error<R>(f: impl FnOnce() -> R) -> (R, u32) {
    set_last_error(0xCCCC);
    let r = f();
    (r, last_error())
}

/// The linker wants this from any program that touches a float.
#[unsafe(no_mangle)]
pub static _fltused: i32 = 0;

/// A bitmap in memory whose pixels can be looked at, in a context.
pub struct Sheet {
    pub dc: Handle,
    bitmap: Handle,
    was: Handle,
    at: *mut u8,
    w: i32,
    h: i32,
}

/// `BITMAPINFO` with room for sixteen colours. A negative height lies top
/// down.
fn info(w: i32, h: i32, bits: u32, colours: &[u32]) -> [u32; 26] {
    let mut v = [0; 26];
    v[0] = 40;
    v[1] = w as u32;
    v[2] = h as u32;
    v[3] = 1 | bits << 16;
    v[8] = colours.len() as u32;
    v[10..10 + colours.len()].copy_from_slice(colours);
    v
}

impl Sheet {
    fn new(w: i32, h: i32, bits: u32, colours: &[u32]) -> Sheet {
        unsafe {
            let mut at = null_mut();
            let dc = CreateCompatibleDC(NONE);
            let bitmap = CreateDIBSection(dc, info(w, h, bits, colours).as_ptr() as _, 0, &mut at, NONE, 0);
            let was = SelectObject(dc, bitmap);
            Sheet { dc, bitmap, was, at, w, h: h.abs() }
        }
    }
    pub fn plain(w: i32, h: i32) -> Sheet {
        Sheet::new(w, -h, 32, &[])
    }
    /// The pixels of a plain one.
    pub fn pixels(&self) -> &mut [u32] {
        unsafe {
            GdiFlush();
            core::slice::from_raw_parts_mut(self.at as *mut u32, (self.w * self.h) as usize)
        }
    }
    pub fn at(&self, x: i32, y: i32) -> u32 {
        self.pixels()[(y * self.w + x) as usize]
    }
    /// How many pixels are one colour, and the box that holds them.
    pub fn those(&self, colour: u32) -> (usize, Rect) {
        let mut n = 0;
        let mut b = [i32::MAX, i32::MAX, 0, 0];
        for (i, _) in self.pixels().iter().enumerate().filter(|p| *p.1 == colour) {
            let (x, y) = (i as i32 % self.w, i as i32 / self.w);
            n += 1;
            b = [b[0].min(x), b[1].min(y), b[2].max(x + 1), b[3].max(y + 1)];
        }
        (n, b)
    }
}

impl Drop for Sheet {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.dc, self.was);
            DeleteObject(self.bitmap);
            DeleteDC(self.dc);
        }
    }
}

pub fn run() {
    unsafe {
        screens();
        contexts();
        objects();
        state();
        regions();
        clipping();
        mappings();
        operations();
        stretching();
        depths();
        rows();
        blending();
        shapes();
        paths();
        pens_and_paper();
        device();
        text();
    }
}

/// How Chromium starts: the screen's context, its density, and a count of
/// drawing objects, which it takes for a failure when it is nought and it
/// has just made some.
unsafe fn screens() {
    unsafe {
        section(b"gdi32: the screen's context");
        let me = GetCurrentProcess();
        let before = GetGuiResources(me, 0);
        let dc = GetDC(NONE);
        check(!dc.is_null() && GetObjectType(dc) == 3, b"GetDC(NULL) is a context (OBJ_DC)");
        check_val(GetDeviceCaps(dc, 90) == GetDeviceCaps(dc, 88) && GetDeviceCaps(dc, 90) >= 96,
                  b"  LOGPIXELSY is LOGPIXELSX, and 96 or more", GetDeviceCaps(dc, 90) as u64);
        check(GetDeviceCaps(dc, 12) == 32 && GetDeviceCaps(dc, 14) == 1, b"  of 32 bits in one plane");
        check(GetDeviceCaps(dc, 8) > 0 && GetDeviceCaps(dc, 10) > 0 && GetDeviceCaps(dc, 4) > 0, b"  with a width, a height and a size in millimetres");
        check_val(GetGuiResources(me, 0) == before + 1, b"  one more of the process's GDI objects", GetGuiResources(me, 0) as u64);
        check(ReleaseDC(NONE, dc) == 1, b"ReleaseDC gives it back");
        check(ReleaseDC(NONE, dc) == 0, b"  once");
        check(with_error(|| ReleaseDC(NONE, GetStockObject(0))) == (0, 1425), b"  and nothing else: ERROR_DC_NOT_FOUND");
        let brush = CreateSolidBrush(5);
        let pen = CreatePen(0, 1, 5);
        check_val(GetGuiResources(me, 0) == before + 2, b"a brush and a pen are two objects", GetGuiResources(me, 0) as u64);
        check(GetGuiResources(me, 2) >= before + 2, b"  and the most there were is no less");
        DeleteObject(brush);
        DeleteObject(pen);
        check(with_error(|| GetGuiResources(NONE, 0)) == (0, 87), b"GetGuiResources of no process: ERROR_INVALID_PARAMETER");
        check(with_error(|| GetGuiResources(me, 5)) == (0, 87), b"  and of a count there is not");

        let display = CreateDCW(w!("DISPLAY").as_ptr(), null(), null(), null());
        check(!display.is_null() && GetObjectType(display) == 3, b"CreateDCW(\"DISPLAY\")");
        check(GetDeviceCaps(display, 8) > 0, b"  has the screen's width");
        check(DeleteDC(display) == 1, b"  and is deleted");
        let info = CreateICW(w!("DISPLAY").as_ptr(), null(), null(), null());
        check(!info.is_null(), b"CreateICW(\"DISPLAY\")");
        DeleteDC(info);
        check(with_error(|| CreateDCW(null(), w!("nosuch").as_ptr(), null(), null())) == (NONE, 1801),
              b"CreateDCW of a printer there is not: ERROR_INVALID_PRINTER_NAME");
        check(CreateDCW(w!("nonsense").as_ptr(), null(), null(), null()).is_null(), b"  and of a driver there is not");
    }
}

unsafe fn contexts() {
    unsafe {
        section(b"gdi32: memory contexts");
        let dc = CreateCompatibleDC(NONE);
        check(GetObjectType(dc) == 10, b"CreateCompatibleDC(NULL) is OBJ_MEMDC");
        check(GetCurrentObject(dc, 1) == GetStockObject(BLACK_PEN), b"  begins with the black pen");
        check(GetCurrentObject(dc, 2) == GetStockObject(WHITE_BRUSH), b"  the white brush");
        check(GetCurrentObject(dc, 6) == GetStockObject(SYSTEM_FONT), b"  the system font");
        let mut b = [0u32; 8];
        check(GetObjectW(GetCurrentObject(dc, 7), 32, b.as_mut_ptr() as _) == 32 && b[1] == 1 && b[2] == 1 && b[4] == 1 | 1 << 16,
              b"  and a bitmap of one pixel of one bit");
        check(with_error(|| GetCurrentObject(dc, 99)) == (NONE, 87), b"GetCurrentObject of no kind: ERROR_INVALID_PARAMETER");

        SetTextColor(dc, 0x123456);
        check(SaveDC(dc) == 1 && SaveDC(dc) == 2, b"SaveDC counts from one");
        SetTextColor(dc, 0x654321);
        let brush = CreateSolidBrush(0xFF);
        SelectObject(dc, brush);
        check(RestoreDC(dc, 1) == 1 && GetTextColor(dc) == 0x123456, b"RestoreDC(1) brings the colour back");
        check(GetCurrentObject(dc, 2) == GetStockObject(WHITE_BRUSH), b"  and the brush");
        check(with_error(|| RestoreDC(dc, 1)) == (0, 87), b"  and what it went back over is gone");
        check(DeleteObject(brush) == 1 && DeleteObject(brush) == 0, b"a brush selected no more is deleted, once");

        // What a dead handle is, and why a call on it fails, Windows says
        // now one way and now another: it keeps some to use again.
        check(DeleteDC(dc) == 1 && DeleteDC(dc) == 0, b"DeleteDC, once");
        check(GetTextColor(dc) == u32::MAX, b"  GetTextColor of it afterwards: CLR_INVALID");
        check(SetTextColor(dc, 0) == u32::MAX && BitBlt(dc, 0, 0, 1, 1, NONE, 0, 0, 0x42) == 0, b"  SetTextColor and BitBlt fail");
        check(with_error(|| BitBlt(NONE, 0, 0, 1, 1, NONE, 0, 0, 0x42)) == (0, 6), b"BitBlt to no context: ERROR_INVALID_HANDLE");
        check(with_error(|| DeleteDC(GetStockObject(0))) == (0, 6), b"DeleteDC of a brush: ERROR_INVALID_HANDLE");
    }
}

unsafe fn objects() {
    unsafe {
        section(b"gdi32: objects");
        let (one, two) = (CreateCompatibleDC(NONE), CreateCompatibleDC(NONE));
        let bitmap = CreateBitmap(4, 4, 1, 32, null());
        let first = SelectObject(one, bitmap);
        check(!first.is_null(), b"SelectObject gives the bitmap there was");
        check(SelectObject(two, bitmap).is_null(), b"  a bitmap is in one context at a time");
        check(DeleteObject(bitmap) == 1 && BitBlt(one, 0, 0, 1, 1, NONE, 0, 0, 0x42) == 1, b"  deleted while it is in one, it goes on being drawn on");
        SelectObject(one, first);
        check(SelectObject(one, bitmap).is_null() && DeleteObject(bitmap) == 0, b"a handle is no good after its object");
        let again = CreateBitmap(4, 4, 1, 32, null());
        check(again != bitmap, b"  nor is it given out again at once");
        DeleteObject(again);
        check(SelectObject(one, NONE).is_null(), b"nothing can be selected with NULL");
        check(DeleteObject(NONE) == 0, b"  nor deleted");
        check(DeleteObject(GetStockObject(BLACK_BRUSH)) == 1 && GetObjectType(GetStockObject(BLACK_BRUSH)) == 2,
              b"a stock brush is deleted and stays");
        check(GetStockObject(9).is_null() && GetStockObject(22).is_null() && GetStockObject(-1).is_null(), b"there is no stock object 9, 22 or -1");

        let mut v = [0u32; 26];
        let brush = CreateSolidBrush(0x0A0B0C);
        for h in [NONE, 0x1234_5678 as Handle, brush, one] {
            check(with_error(|| DeleteMetaFile(h)) == (0, 6) && with_error(|| DeleteEnhMetaFile(h)) == (0, 6), b"DeleteMetaFile and DeleteEnhMetaFile of what is neither: ERROR_INVALID_HANDLE");
        }
        check(GetObjectW(brush, 16, v.as_mut_ptr() as _) == 16 && v[0] == 0 && v[1] == 0x0A0B0C, b"GetObjectW of a brush: its style and colour");
        let pen = CreatePen(1, 3, 0x0A0B0C);
        check(GetObjectW(pen, 16, v.as_mut_ptr() as _) == 16 && v[..4] == [1, 3, 0, 0x0A0B0C], b"  of a pen: style, width and colour");
        check(GetObjectW(GetStockObject(SYSTEM_FONT), 0, null_mut()) == 92, b"  of a font: 92 bytes");
        check(GetObjectW(pen, 0, null_mut()) == 16, b"  with no room, how much it takes");
        check(CreatePen(5, 1, 5) == GetStockObject(NULL_PEN), b"CreatePen(PS_NULL) is the stock one");
        DeleteObject(brush);
        DeleteObject(pen);
        let s = Sheet::new(5, 3, 24, &[]);
        check(GetObjectW(s.bitmap, 104, v.as_mut_ptr() as _) == 104, b"of a DIB section: 104 bytes with room for them");
        check(v[1] == 5 && v[2] == 3 && v[3] == 16 && v[4] == 1 | 24 << 16, b"  its size, the bytes of a row, its depth");
        check(v[8] == 40 && v[10] == 3, b"  and its header");
        check(GetObjectW(s.bitmap, 32, v.as_mut_ptr() as _) == 32, b"  or 32 bytes with less");
        check(with_error(|| GetObjectW(one, 32, v.as_mut_ptr() as _)) == (0, 6), b"GetObjectW of a context: ERROR_INVALID_HANDLE");
        drop(s);

        let mono = CreateCompatibleBitmap(one, 3, 3);
        check(GetObjectW(mono, 32, v.as_mut_ptr() as _) == 32 && v[4] >> 16 == 1, b"CreateCompatibleBitmap of a new memory context has one bit");
        DeleteObject(mono);
        let screen = GetDC(NONE);
        let deep = CreateCompatibleBitmap(screen, 3, 3);
        check(GetObjectW(deep, 32, v.as_mut_ptr() as _) == 32 && v[4] >> 16 == 32, b"  and of the screen's thirty-two");
        check(SelectObject(screen, deep).is_null(), b"  no bitmap can be selected into the screen's");
        ReleaseDC(NONE, screen);
        DeleteObject(deep);
        check(CreateCompatibleBitmap(NONE, 3, 3).is_null(), b"  and there is none for no context");
        DeleteDC(one);
        DeleteDC(two);
    }
}

unsafe fn state() {
    unsafe {
        section(b"gdi32: what a context remembers");
        let dc = CreateCompatibleDC(NONE);
        check(GetTextColor(dc) == 0 && SetBkColor(dc, 0) == 0xFF_FFFF && GetBkMode(dc) == 2, b"text is black on opaque white");
        check(GetROP2(dc) == 13 && SetROP2(dc, 7) == 13 && GetROP2(dc) == 7, b"SetROP2: R2_COPYPEN was there");
        check(SetStretchBltMode(dc, 3) == 1 && SetStretchBltMode(dc, 4) == 3, b"SetStretchBltMode: BLACKONWHITE was there");
        check(SetGraphicsMode(dc, 2) == 1, b"SetGraphicsMode: GM_COMPATIBLE was there");
        check(with_error(|| SetGraphicsMode(dc, 3)) == (0, 87), b"  and there is no mode 3");
        check(SetArcDirection(dc, 2) == 1, b"SetArcDirection: AD_COUNTERCLOCKWISE was there");
        check(with_error(|| SetArcDirection(dc, 3)) == (0, 87), b"  and there is no direction 3");
        check(SetDCBrushColor(dc, 0x112233) == 0xFF_FFFF && SetDCPenColor(dc, 0x445566) == 0, b"SetDCBrushColor and SetDCPenColor: white and black were there");
        let mut was = [9; 2];
        check(SetBrushOrgEx(dc, 3, 4, &mut was) == 1 && was == [0, 0] && SetBrushOrgEx(dc, 0, 0, &mut was) == 1 && was == [3, 4], b"SetBrushOrgEx gives what it was");
        DeleteDC(dc);

        let s = Sheet::plain(4, 4);
        SelectObject(s.dc, GetStockObject(DC_BRUSH));
        SelectObject(s.dc, GetStockObject(DC_PEN));
        SetDCBrushColor(s.dc, 0x0000FF);
        SetDCPenColor(s.dc, 0x00FF00);
        Rectangle(s.dc, 0, 0, 4, 4);
        check(s.at(1, 1) == 0xFF0000 && s.at(0, 0) == 0x00FF00, b"DC_BRUSH and DC_PEN draw in those colours");
    }
}

unsafe fn regions() {
    unsafe {
        section(b"gdi32: regions");
        let mut b = [0; 4];
        let a = CreateRectRgn(10, 10, 0, 0);
        check(GetRgnBox(a, &mut b) == 2 && b == [0, 0, 10, 10], b"CreateRectRgn takes its corners in any order");
        let c = CreateRectRgnIndirect(&[5, 5, 15, 15]);
        let r = CreateRectRgn(0, 0, 0, 0);
        check(GetRgnBox(r, &mut b) == 1 && b == [0; 4], b"an empty one is NULLREGION");
        check(CombineRgn(r, a, c, 1) == 2 && GetRgnBox(r, &mut b) == 2 && b == [5, 5, 10, 10], b"CombineRgn: what both have is a rectangle");
        check(CombineRgn(r, a, c, 2) == 3 && GetRgnBox(r, &mut b) == 3 && b == [0, 0, 15, 15], b"  what either has is not");
        check(PtInRegion(r, 12, 2) == 0 && PtInRegion(r, 12, 12) == 1 && PtInRegion(r, 15, 14) == 0, b"  PtInRegion of its corners");
        check(CombineRgn(r, a, c, 3) == 3 && PtInRegion(r, 7, 7) == 0 && PtInRegion(r, 2, 2) == 1, b"  RGN_XOR leaves out what both have");
        check(CombineRgn(r, a, c, 4) == 3 && PtInRegion(r, 12, 12) == 0 && PtInRegion(r, 2, 2) == 1, b"  RGN_DIFF what the second has");
        check(CombineRgn(r, a, NONE, 5) == 2 && EqualRgn(r, a) == 1, b"  RGN_COPY is equal to what it copied");
        check(OffsetRgn(r, 3, -2) == 2 && EqualRgn(r, a) == 0 && GetRgnBox(r, &mut b) == 2 && b == [3, -2, 13, 8], b"OffsetRgn moves it");
        check(with_error(|| CombineRgn(r, a, c, 9)) == (0, 87), b"there is no mode 9: ERROR_INVALID_PARAMETER");
        check(with_error(|| CombineRgn(r, a, NONE, 1)) == (0, 6), b"and no region to join: ERROR_INVALID_HANDLE");
        check(OffsetRgn(NONE, 1, 1) == 0 && EqualRgn(a, NONE) == 0, b"OffsetRgn and EqualRgn of no region");
        for h in [a, c, r] {
            DeleteObject(h);
        }
    }
}

unsafe fn clipping() {
    unsafe {
        section(b"gdi32: clipping");
        let s = Sheet::plain(20, 20);
        let mut b = [0; 4];
        let hold = CreateRectRgn(0, 0, 0, 0);
        check(GetClipBox(s.dc, &mut b) == 2 && b == [0, 0, 20, 20], b"with none, all of the bitmap");
        check(GetClipRgn(s.dc, hold) == 0, b"  and GetClipRgn says there is none");
        let r = CreateRectRgn(5, 5, 15, 15);
        check(SelectClipRgn(s.dc, r) == 2, b"SelectClipRgn of a rectangle");
        OffsetRgn(r, 100, 100);
        check(GetClipBox(s.dc, &mut b) == 2 && b == [5, 5, 15, 15], b"  takes a copy");
        PatBlt(s.dc, 0, 0, 20, 20, PATCOPY);
        check(s.those(0xFF_FFFF) == (100, [5, 5, 15, 15]), b"  and only that is drawn on");
        check(ExcludeClipRect(s.dc, 8, 8, 12, 12) == 3, b"ExcludeClipRect in the middle: COMPLEXREGION");
        PatBlt(s.dc, 0, 0, 20, 20, 0x42);
        check(s.those(0xFF_FFFF) == (16, [8, 8, 12, 12]), b"  the hole is left as it was");
        SetPixel(s.dc, 9, 9, 0xFF);
        check(s.at(9, 9) == 0xFF_FFFF && SetPixel(s.dc, 9, 9, 0xFF) == u32::MAX, b"  also by SetPixel, which says so");
        check(IntersectClipRect(s.dc, 0, 0, 8, 8) != 0 && GetClipBox(s.dc, &mut b) == 2 && b == [5, 5, 8, 8], b"IntersectClipRect cuts it down");
        check(GetClipRgn(s.dc, hold) == 1 && GetRgnBox(hold, &mut b) == 2 && b == [5, 5, 8, 8], b"  GetClipRgn gives it");
        SaveDC(s.dc);
        check(SelectClipRgn(s.dc, NONE) == 2 && GetClipBox(s.dc, &mut b) == 2 && b == [0, 0, 20, 20], b"SelectClipRgn(NULL) takes it away");
        RestoreDC(s.dc, -1);
        check(GetClipBox(s.dc, &mut b) == 2 && b == [5, 5, 8, 8], b"  and RestoreDC brings it back");
        // The clip is where it is on the bitmap, wherever the origin goes.
        SetViewportOrgEx(s.dc, 5, 5, null_mut());
        check(GetClipBox(s.dc, &mut b) == 2 && b == [0, 0, 3, 3], b"  GetClipBox is told from the origin");
        DeleteObject(r);
        DeleteObject(hold);
    }
}

unsafe fn mappings() {
    unsafe {
        section(b"gdi32: mappings and transforms");
        let s = Sheet::plain(20, 20);
        let mut p = [[3, 4]];
        SetMapMode(s.dc, 8);
        SetWindowExtEx(s.dc, 10, 10, null_mut());
        SetViewportExtEx(s.dc, 20, -20, null_mut());
        SetViewportOrgEx(s.dc, 0, 20, null_mut());
        check(LPtoDP(s.dc, p.as_mut_ptr(), 1) == 1 && p == [[6, 12]], b"MM_ANISOTROPIC doubles and turns over");
        PatBlt(s.dc, 1, 1, 2, 3, PATCOPY);
        check(s.those(0xFF_FFFF) == (24, [2, 12, 6, 18]), b"  and PatBlt draws there");
        check(with_error(|| SetMapMode(s.dc, 9)).0 == 0, b"there is no mode 9");

        let s = Sheet::plain(20, 20);
        let half = [0.5f32, 0.0, 0.0, 2.0, 4.0, 0.0];
        check(SetWorldTransform(s.dc, &half) == 0, b"SetWorldTransform wants GM_ADVANCED first");
        SetGraphicsMode(s.dc, 2);
        check(SetWorldTransform(s.dc, &half) == 1, b"  and then is taken");
        let mut m = [0f32; 6];
        check(GetWorldTransform(s.dc, &mut m) == 1 && m == half, b"  GetWorldTransform gives it back");
        PatBlt(s.dc, 2, 1, 8, 3, PATCOPY);
        check(s.those(0xFF_FFFF) == (24, [5, 2, 9, 8]), b"  half as wide, twice as high, moved four");
        check(ModifyWorldTransform(s.dc, &[1.0, 0.0, 0.0, 1.0, 2.0, 0.0], 2) == 1 && GetWorldTransform(s.dc, &mut m) == 1 && m == [0.5, 0.0, 0.0, 2.0, 5.0, 0.0],
              b"ModifyWorldTransform: MWT_LEFTMULTIPLY goes before");
        check(ModifyWorldTransform(s.dc, &[1.0, 0.0, 0.0, 1.0, 2.0, 0.0], 3) == 1 && GetWorldTransform(s.dc, &mut m) == 1 && m == [0.5, 0.0, 0.0, 2.0, 7.0, 0.0],
              b"  MWT_RIGHTMULTIPLY after");
        check(SetWorldTransform(s.dc, &[0.0; 6]) == 0, b"one that flattens everything is refused");
        check(ModifyWorldTransform(s.dc, null(), 1) == 1 && GetWorldTransform(s.dc, &mut m) == 1 && m == [1.0, 0.0, 0.0, 1.0, 0.0, 0.0], b"  MWT_IDENTITY needs none");
        // A quarter turn.
        PatBlt(s.dc, 0, 0, 20, 20, 0x42);
        SetWorldTransform(s.dc, &[0.0, 1.0, -1.0, 0.0, 20.0, 0.0]);
        let from = Sheet::plain(4, 2);
        from.pixels().copy_from_slice(&[1, 2, 3, 4, 5, 6, 7, 8]);
        BitBlt(s.dc, 0, 0, 4, 2, from.dc, 0, 0, SRCCOPY);
        check(s.at(19, 0) == 1 && s.at(18, 0) == 5 && s.at(19, 3) == 4 && s.at(18, 3) == 8, b"a picture turned by a quarter");
        check(with_error(|| BitBlt(from.dc, 0, 0, 2, 2, s.dc, 0, 0, SRCCOPY)) == (0, 87), b"  and none is taken from a turned context");
    }
}

unsafe fn operations() {
    unsafe {
        section(b"gdi32: raster operations");
        let (to, from) = (Sheet::plain(4, 1), Sheet::plain(4, 1));
        let start = [0x00FF_00FFu32, 0x0F0F_0F0F, 0, 0xFFFF_FFFF];
        let other = [0x0012_3456u32, 0x00F0_F0F0, 0, 0x00FF_FFFF];
        let fresh = || {
            to.pixels().copy_from_slice(&start);
            from.pixels().copy_from_slice(&other);
        };
        let each = |f: &dyn Fn(u32, u32) -> u32| to.pixels().iter().zip(start.iter().zip(&other)).all(|(&d, (&a, &b))| d == f(a, b));
        fresh();
        check(BitBlt(to.dc, 0, 0, 4, 1, from.dc, 0, 0, SRCCOPY) == 1 && each(&|_, s| s), b"SRCCOPY");
        fresh();
        check(BitBlt(to.dc, 0, 0, 4, 1, from.dc, 0, 0, SRCINVERT) == 1 && each(&|d, s| d ^ s), b"SRCINVERT, on all 32 bits");
        fresh();
        check(BitBlt(to.dc, 0, 0, 4, 1, from.dc, 0, 0, SRCAND) == 1 && each(&|d, s| d & s), b"SRCAND");
        fresh();
        check(PatBlt(to.dc, 0, 0, 4, 1, DSTINVERT) == 1 && each(&|d, _| !d), b"DSTINVERT");
        let brush = CreateSolidBrush(0x00BB_CCDD);
        SelectObject(to.dc, brush);
        let p = 0x00DD_CCBBu32;
        fresh();
        check(BitBlt(to.dc, 0, 0, 4, 1, from.dc, 0, 0, PATTERN_THROUGH_SOURCE) == 1 && each(&|d, s| s & p | !s & d),
              b"one with all three operands");
        fresh();
        check(PatBlt(to.dc, 0, 0, 4, 1, SRCCOPY) == 0, b"PatBlt has no source to take from");
        check(with_error(|| BitBlt(to.dc, 0, 0, 4, 1, NONE, 0, 0, SRCCOPY)).0 == 0, b"nor has BitBlt from NULL");
        check(BitBlt(to.dc, 0, 0, 4, 1, NONE, 0, 0, 0x42) == 1 && each(&|_, _| 0), b"  which BLACKNESS does not need");
        // Lines mix as SetROP2 says.
        fresh();
        SetROP2(to.dc, 7);
        SelectObject(to.dc, GetStockObject(6));
        MoveToEx(to.dc, 0, 0, null_mut());
        LineTo(to.dc, 3, 0);
        check(to.at(0, 0) == start[0] ^ 0xFF_FFFF && to.at(3, 0) == start[3], b"R2_XORPEN draws a line that is not white");
        SelectObject(to.dc, GetStockObject(WHITE_BRUSH));
        DeleteObject(brush);

        // A pattern repeats from its origin.
        let bits: [u16; 8] = [0x55, 0xAA, 0x55, 0xAA, 0x55, 0xAA, 0x55, 0xAA];
        let bitmap = CreateBitmap(8, 8, 1, 1, bits.as_ptr() as _);
        let brush = CreatePatternBrush(bitmap);
        DeleteObject(bitmap);
        let s = Sheet::plain(6, 6);
        SetTextColor(s.dc, 0x0000FF);
        SetBkColor(s.dc, 0x00FF00);
        let was = SelectObject(s.dc, brush);
        PatBlt(s.dc, 0, 0, 6, 6, PATCOPY);
        check(s.at(0, 0) == 0xFF0000 && s.at(1, 0) == 0x00FF00 && s.at(0, 1) == 0x00FF00, b"a pattern of bits: text colour for 0, background for 1");
        SetBrushOrgEx(s.dc, 1, 0, null_mut());
        PatBlt(s.dc, 0, 0, 6, 6, PATCOPY);
        check(s.at(0, 0) == 0x00FF00 && s.at(1, 0) == 0xFF0000, b"  and SetBrushOrgEx moves it");
        SelectObject(s.dc, was);
        DeleteObject(brush);
    }
}

unsafe fn stretching() {
    unsafe {
        section(b"gdi32: StretchBlt");
        let from = Sheet::plain(4, 1);
        from.pixels().copy_from_slice(&[1, 2, 3, 4]);
        let to = Sheet::plain(8, 2);
        SetStretchBltMode(to.dc, 3);
        check(StretchBlt(to.dc, 0, 0, 8, 2, from.dc, 0, 0, 4, 1, SRCCOPY) == 1
              && to.pixels()[..8] == [1, 1, 2, 2, 3, 3, 4, 4] && to.pixels()[8..] == [1, 1, 2, 2, 3, 3, 4, 4], b"twice as large, every pixel twice each way");
        StretchBlt(to.dc, 7, 0, -8, 2, from.dc, 0, 0, 4, 1, SRCCOPY);
        check(to.pixels()[..8] == [4, 4, 3, 3, 2, 2, 1, 1], b"a negative width turns it round");
        from.pixels().copy_from_slice(&[0xF0, 0x3C, 0xFF, 0x0F]);
        SetStretchBltMode(to.dc, 1);
        StretchBlt(to.dc, 0, 0, 2, 1, from.dc, 0, 0, 4, 1, SRCCOPY);
        check(to.at(0, 0) == 0x30 && to.at(1, 0) == 0x0F, b"half as wide with BLACKONWHITE: what both have");
        SetStretchBltMode(to.dc, 2);
        StretchBlt(to.dc, 0, 0, 2, 1, from.dc, 0, 0, 4, 1, SRCCOPY);
        check(to.at(0, 0) == 0xFC && to.at(1, 0) == 0xFF, b"  with WHITEONBLACK: what either has");
        StretchBlt(to.dc, 0, 0, 0, 1, from.dc, 0, 0, 4, 1, SRCCOPY);
        check(to.at(0, 0) == 0xFC, b"nothing wide is nothing drawn");
    }
}

unsafe fn depths() {
    unsafe {
        section(b"gdi32: bitmaps of every depth");
        let sixteen: [u32; 16] = core::array::from_fn(|i| i as u32 * 0x11_1111);
        let colours: [&[u32]; 3] = [&[0x000000, 0xFF_FFFF], &sixteen, &sixteen];
        // Red, a grey and white, laid on and read back.
        for (bits, table, names) in [
            (1, colours[0], [&b"1 bit: red is nearer black, white is white"[..], b"  read back"]),
            (4, colours[1], [b"4 bits: the nearest of sixteen greys", b"  read back"]),
            (8, colours[2], [b"8 bits: the same of a short table", b"  read back"]),
            (16, &[], [b"16 bits: five for each colour", b"  read back widened"]),
            (24, &[], [b"24 bits: three bytes", b"  read back"]),
            (32, &[], [b"32 bits: four", b"  read back"]),
        ] {
            // Bottom up, as most are.
            let s = Sheet::new(3, 2, bits, table);
            let start = core::slice::from_raw_parts_mut(s.at, (3 * bits as usize).div_ceil(32) * 4 * 2);
            for (x, c) in [(0, 0x0000FF), (1, 0x888888), (2, 0xFF_FFFF)] {
                SetPixel(s.dc, x, 0, c);
            }
            GdiFlush();
            // The first row is the second in memory.
            let half = start.len() / 2;
            let row = &start[half..];
            let good = match bits {
                1 => row[0] & 0xE0 == 0x60 || row[0] & 0xE0 == 0x20,
                4 => row[1] >> 4 == 15 && row[0] & 15 == 8,
                8 => row[1] == 8 && row[2] == 15,
                16 => row[..6] == [0x00, 0x7C, 0x31, 0x46, 0xFF, 0x7F],
                24 => row[..9] == [0, 0, 255, 0x88, 0x88, 0x88, 255, 255, 255],
                _ => row[..12] == [0, 0, 255, 0, 0x88, 0x88, 0x88, 0, 255, 255, 255, 0],
            };
            check(good && start[..half].iter().all(|&b| b == 0), names[0]);
            let grey = GetPixel(s.dc, 1, 0);
            let want = match bits { 1 => grey == 0 || grey == 0xFF_FFFF, 16 => grey == 0x8C8C8C || grey == 0x888888, _ => grey == 0x888888 };
            check_val(want && GetPixel(s.dc, 2, 0) == 0xFF_FFFF && GetPixel(s.dc, 0, 1) == 0, names[1], grey as u64);
        }
        // From colours to bits, white - the context's background - is one.
        let deep = Sheet::plain(8, 1);
        deep.pixels().copy_from_slice(&[0xFF_FFFF, 0, 0xFF_FFFF, 0xFF_0000, 0xFF_FFFF, 0xFF_FFFE, 0, 0xFF_FFFF]);
        let mono = Sheet::new(8, -1, 1, &[0, 0xFF_FFFF]);
        let ddb = CreateBitmap(8, 1, 1, 1, null());
        let was = SelectObject(mono.dc, ddb);
        BitBlt(mono.dc, 0, 0, 8, 1, deep.dc, 0, 0, SRCCOPY);
        SetTextColor(deep.dc, 0x0000FF);
        SetBkColor(deep.dc, 0x00FF00);
        BitBlt(deep.dc, 0, 0, 8, 1, mono.dc, 0, 0, SRCCOPY);
        check(deep.pixels() == [0x00FF00, 0xFF0000, 0x00FF00, 0xFF0000, 0x00FF00, 0xFF0000, 0xFF0000, 0x00FF00],
              b"colours to bits by the background, bits to colours by the text's and the background's");
        SelectObject(mono.dc, was);
        DeleteObject(ddb);
    }
}

unsafe fn rows() {
    unsafe {
        section(b"gdi32: rows in and out");
        let to = Sheet::plain(2, 3);
        let (dc, bitmap) = (to.dc, to.bitmap);
        SelectObject(dc, to.was);
        let rows: [u32; 6] = [1, 1, 2, 2, 3, 3];
        let up = info(2, 3, 32, &[]);
        let down = info(2, -3, 32, &[]);
        check(SetDIBits(dc, bitmap, 0, 3, rows.as_ptr() as _, up.as_ptr() as _, 0) == 3 && *to.pixels() == [3, 3, 2, 2, 1, 1], b"SetDIBits: a DIB lies bottom up");
        check(SetDIBits(dc, bitmap, 0, 3, rows.as_ptr() as _, down.as_ptr() as _, 0) == 3 && *to.pixels() == rows, b"  unless its height is negative");
        let mut out = [9u32; 6];
        let mut head = up;
        check(GetDIBits(dc, bitmap, 0, 3, out.as_mut_ptr() as _, head.as_mut_ptr() as _, 0) == 3 && out == [3, 3, 2, 2, 1, 1], b"GetDIBits gives them back");
        let mut ask = [0u32; 26];
        ask[0] = 40;
        check(GetDIBits(dc, bitmap, 0, 0, null_mut(), ask.as_mut_ptr() as _, 0) == 1 && ask[1] == 2 && ask[3] == 1 | 32 << 16, b"  or, asked for no depth, the header");
        SelectObject(dc, bitmap);
        to.pixels().fill(0);
        check(SetDIBitsToDevice(dc, 0, 0, 2, 3, 0, 0, 0, 3, rows.as_ptr() as _, down.as_ptr() as _, 0) == 3 && *to.pixels() == rows, b"SetDIBitsToDevice");
        to.pixels().fill(0);
        check(SetDIBitsToDevice(dc, 0, 1, 2, 2, 0, 0, 0, 3, rows.as_ptr() as _, up.as_ptr() as _, 0) == 2 && *to.pixels() == [0, 0, 2, 2, 1, 1],
              b"  a part of one that lies bottom up is its lower part");
        to.pixels().fill(0);
        check(StretchDIBits(dc, 0, 0, 2, 3, 0, 0, 2, 3, rows.as_ptr() as _, up.as_ptr() as _, 0, SRCCOPY) == 3 && *to.pixels() == [3, 3, 2, 2, 1, 1], b"StretchDIBits");
        check(StretchDIBits(dc, 0, 0, 2, 3, 0, 0, 2, 3, null(), up.as_ptr() as _, 0, 0x42) != 0 && *to.pixels() == [0; 6], b"  with BLACKNESS, and no bits");
        // 5, 6 and 5 bits, as BI_BITFIELDS says.
        let mut masks = info(2, -1, 16, &[]);
        masks[4] = 3;
        masks[10..13].copy_from_slice(&[0xF800, 0x07E0, 0x001F]);
        check(StretchDIBits(dc, 0, 0, 2, 1, 0, 0, 2, 1, [0xF800u16, 0x07E0].as_ptr() as _, masks.as_ptr() as _, 0, SRCCOPY) == 1
              && to.pixels()[..2] == [0xFF0000, 0x00FF00], b"  from sixteen bits by its masks");
    }
}

unsafe fn blending() {
    unsafe {
        section(b"gdi32: GdiAlphaBlend");
        let (to, from) = (Sheet::plain(3, 1), Sheet::plain(3, 1));
        to.pixels().fill(0x00FF_FFFF);
        from.pixels().copy_from_slice(&[0, 0x8080_0000, 0xFF00_00FF]);
        check(GdiAlphaBlend(to.dc, 0, 0, 3, 1, from.dc, 0, 0, 3, 1, 0x01FF_0000) == 1, b"AC_SRC_ALPHA: colours already multiplied");
        let p = to.pixels();
        check_val(p[0] == 0xFF_FFFF && p[1] & 0xFF_FFFF == 0xFF_7F7F && p[2] == 0xFF00_00FF, b"  none, half and all of them", p[1] as u64);
        to.pixels().fill(0);
        from.pixels().fill(0x00FF_00FF);
        GdiAlphaBlend(to.dc, 0, 0, 3, 1, from.dc, 0, 0, 3, 1, 0x0080_0000);
        check_val(to.at(1, 0) & 0xFF_FFFF == 0x80_0080, b"without it, one alpha for all", to.at(1, 0) as u64);
        check(with_error(|| GdiAlphaBlend(to.dc, 0, 0, -3, 1, from.dc, 0, 0, 3, 1, 0x01FF_0000)) == (0, 87), b"a negative width: ERROR_INVALID_PARAMETER");
        check(with_error(|| GdiAlphaBlend(to.dc, 0, 0, 3, 1, from.dc, 1, 0, 3, 1, 0x01FF_0000)) == (0, 87), b"  and more than the source has");
    }
}

unsafe fn shapes() {
    unsafe {
        section(b"gdi32: shapes");
        let s = Sheet::plain(20, 20);
        let clear = || { s.pixels().fill(0x777777) };
        clear();
        check(Rectangle(s.dc, 2, 2, 12, 10) == 1, b"Rectangle");
        check(s.those(0) == (2 * 10 + 2 * 6, [2, 2, 12, 10]) && s.those(0xFF_FFFF) == (48, [3, 3, 11, 9]), b"  its edge in the pen, its inside in the brush");
        clear();
        SelectObject(s.dc, GetStockObject(NULL_PEN));
        Rectangle(s.dc, 2, 2, 12, 10);
        check(s.those(0xFF_FFFF) == (63, [2, 2, 11, 9]), b"  without a pen a pixel less each way");
        clear();
        SelectObject(s.dc, GetStockObject(BLACK_PEN));
        SelectObject(s.dc, GetStockObject(NULL_BRUSH));
        Rectangle(s.dc, 12, 10, 2, 2);
        check(s.those(0) == (32, [2, 2, 12, 10]) && s.those(0xFF_FFFF).0 == 0, b"  corners in any order, and no inside");
        clear();
        MoveToEx(s.dc, 3, 3, null_mut());
        let mut was = [0; 2];
        check(LineTo(s.dc, 9, 3) == 1 && s.those(0) == (6, [3, 3, 9, 4]), b"LineTo stops short of its end");
        check(MoveToEx(s.dc, 0, 0, &mut was) == 1 && was == [9, 3], b"  and is there");
        clear();
        LineTo(s.dc, 5, 5);
        check((0..5).all(|i| s.at(i, i) == 0) && s.those(0).0 == 5, b"  a slanting one");
        clear();
        SelectObject(s.dc, GetStockObject(BLACK_BRUSH));
        check(Ellipse(s.dc, 1, 1, 18, 18) == 1, b"Ellipse");
        let (n, b) = s.those(0);
        check_val(b == [1, 1, 18, 18] && n.abs_diff(227) < 8 && s.at(1, 1) == 0x777777 && s.at(9, 9) == 0, b"  fills its rectangle but the corners", n as u64);
        check(SetPixel(s.dc, 50, 50, 0) == u32::MAX && GetPixel(s.dc, 50, 50) == u32::MAX, b"a pixel outside is CLR_INVALID");
    }
}

/// A context's finished path: its points, and what each is.
unsafe fn path_of(dc: Handle) -> ([[i32; 2]; 24], [u8; 24], i32) {
    let (mut points, mut kinds) = ([[0; 2]; 24], [0; 24]);
    let n = unsafe { GetPath(dc, points.as_mut_ptr(), kinds.as_mut_ptr(), 24) };
    (points, kinds, n)
}

/// Whether a path is these points and kinds.
unsafe fn path_is(dc: Handle, want: &[(i32, i32, u8)]) -> bool {
    let (points, kinds, n) = unsafe { path_of(dc) };
    n == want.len() as i32 && want.iter().enumerate().all(|(i, w)| points[i] == [w.0, w.1] && kinds[i] == w.2)
}

unsafe fn paths() {
    unsafe {
        section(b"gdi32: paths");
        let s = Sheet::plain(24, 24);
        let clear = || { s.pixels().fill(0x777777) };
        clear();
        let none = [with_error(|| EndPath(s.dc)), with_error(|| CloseFigure(s.dc)), with_error(|| FillPath(s.dc)),
                    with_error(|| StrokePath(s.dc)), with_error(|| WidenPath(s.dc)), with_error(|| SelectClipPath(s.dc, 5)),
                    with_error(|| GetPath(s.dc, null_mut(), null_mut(), 0))];
        check(none[..6].iter().all(|r| *r == (0, 1003)) && none[6] == (-1, 1003),
              b"with no path, every use of one is ERROR_CAN_NOT_COMPLETE");
        check(with_error(|| BeginPath(NONE)) == (0, 6), b"BeginPath on no context: ERROR_INVALID_HANDLE");

        let begun = BeginPath(s.dc);
        MoveToEx(s.dc, 1, 1, null_mut());
        LineTo(s.dc, 9, 1);
        LineTo(s.dc, 9, 9);
        let closed = CloseFigure(s.dc);
        LineTo(s.dc, 3, 7);
        let mut at = [0; 2];
        GetCurrentPositionEx(s.dc, &mut at);
        check(with_error(|| FillPath(s.dc)) == (0, 1003), b"a path still open cannot be used");
        check(begun == 1 && closed == 1 && EndPath(s.dc) == 1 && with_error(|| EndPath(s.dc)) == (0, 1003), b"BeginPath, CloseFigure, EndPath - once");
        check(path_is(s.dc, &[(1, 1, 6), (9, 1, 2), (9, 9, 3), (9, 9, 6), (3, 7, 2)]) && at == [3, 7],
              b"lines go in from where the context is; after a closed figure the next begins where that ended");
        check(s.those(0x777777).0 == 24 * 24, b"  and nothing is drawn meanwhile");
        check(GetPath(s.dc, null_mut(), null_mut(), 0) == 5 && with_error(|| GetPath(s.dc, &mut at, &mut 0u8, 1)) == (-1, 87),
              b"GetPath says how many points, and wants room for them all");

        BeginPath(s.dc);
        MoveToEx(s.dc, 1, 1, null_mut());
        LineTo(s.dc, 5, 1);
        Rectangle(s.dc, 12, 10, 2, 3);
        LineTo(s.dc, 7, 7);
        EndPath(s.dc);
        check(path_is(s.dc, &[(1, 1, 6), (5, 1, 2), (11, 3, 6), (2, 3, 2), (2, 9, 2), (11, 9, 3), (5, 1, 6), (7, 7, 2)]),
              b"Rectangle is a closed figure of its own, from the top right, a pixel in on the right and below");
        SetGraphicsMode(s.dc, 2);
        BeginPath(s.dc);
        Rectangle(s.dc, 2, 3, 12, 10);
        EndPath(s.dc);
        check(path_is(s.dc, &[(12, 3, 6), (2, 3, 2), (2, 10, 2), (12, 10, 3)]), b"  and not a pixel in, in the advanced mode");
        SetGraphicsMode(s.dc, 1);
        BeginPath(s.dc);
        MoveToEx(s.dc, 1, 1, null_mut());
        Polyline(s.dc, [[3, 3], [6, 3], [6, 6]].as_ptr(), 3);
        Polygon(s.dc, [[13, 3], [16, 3], [16, 6]].as_ptr(), 3);
        LineTo(s.dc, 8, 8);
        EndPath(s.dc);
        check(path_is(s.dc, &[(3, 3, 6), (6, 3, 2), (6, 6, 2), (13, 3, 6), (16, 3, 2), (16, 6, 3), (1, 1, 6), (8, 8, 2)]),
              b"Polyline and Polygon are figures that leave the position alone");
        BeginPath(s.dc);
        MoveToEx(s.dc, 1, 1, null_mut());
        PolyBezierTo(s.dc, [[4, 0], [4, 4], [0, 4]].as_ptr(), 3);
        PolyBezier(s.dc, [[10, 10], [14, 10], [14, 14], [10, 14]].as_ptr(), 4);
        GetCurrentPositionEx(s.dc, &mut at);
        EndPath(s.dc);
        check(path_is(s.dc, &[(1, 1, 6), (4, 0, 4), (4, 4, 4), (0, 4, 4), (10, 10, 6), (14, 10, 4), (14, 14, 4), (10, 14, 4)]) && at == [0, 4],
              b"curves keep their three points each");
        check(FlattenPath(s.dc) == 1 && {
            let (_, kinds, n) = path_of(s.dc);
            n > 8 && kinds[..n as usize].iter().all(|k| *k == 6 || *k == 2)
        }, b"  until FlattenPath makes them lines");
        BeginPath(s.dc);
        Ellipse(s.dc, 0, 0, 10, 10);
        EndPath(s.dc);
        check(path_is(s.dc, &[(9, 5, 6), (9, 2, 4), (7, 0, 4), (5, 0, 4), (2, 0, 4), (0, 2, 4), (0, 5, 4), (0, 7, 4), (2, 9, 4), (5, 9, 4),
                              (7, 9, 4), (9, 7, 4), (9, 5, 5)]),
              b"Ellipse is four curves, from the right round by the top, closed");
        BeginPath(s.dc);
        RoundRect(s.dc, 0, 0, 20, 10, 4, 4);
        EndPath(s.dc);
        check(path_is(s.dc, &[(19, 2, 6), (19, 1, 4), (18, 0, 4), (17, 0, 4), (2, 0, 2), (1, 0, 4), (0, 1, 4), (0, 2, 4), (0, 7, 2), (0, 8, 4),
                              (1, 9, 4), (2, 9, 4), (17, 9, 2), (18, 9, 4), (19, 8, 4), (19, 7, 5)]),
              b"RoundRect is a curve at each corner and a line between");
        SetViewportOrgEx(s.dc, 100, 50, null_mut());
        BeginPath(s.dc);
        MoveToEx(s.dc, 1, 1, null_mut());
        LineTo(s.dc, 9, 1);
        EndPath(s.dc);
        check(path_is(s.dc, &[(1, 1, 6), (9, 1, 2)]), b"GetPath is in the program's units");
        SetViewportOrgEx(s.dc, 0, 0, null_mut());

        let boxed = || {
            BeginPath(s.dc);
            Rectangle(s.dc, 2, 3, 12, 10);
            EndPath(s.dc);
        };
        boxed();
        SelectObject(s.dc, GetStockObject(WHITE_BRUSH));
        let r = FillPath(s.dc);
        check_val(r == 1 && s.those(0xFF_FFFF) == (54, [2, 3, 11, 9]) && s.those(0).0 == 0, b"FillPath: the inside in the brush, and no pen",
                  s.those(0xFF_FFFF).0 as u64);
        check(with_error(|| GetPath(s.dc, null_mut(), null_mut(), 0)) == (-1, 1003), b"  and the path is used up");
        clear();
        boxed();
        let r = StrokePath(s.dc);
        check_val(r == 1 && s.those(0) == (30, [2, 3, 12, 10]) && s.those(0xFF_FFFF).0 == 0, b"StrokePath: the pen along it, closed figures all round",
                  s.those(0).0 as u64);
        clear();
        boxed();
        let r = StrokeAndFillPath(s.dc);
        check_val(r == 1 && s.those(0) == (30, [2, 3, 12, 10]) && s.those(0xFF_FFFF) == (40, [3, 4, 11, 9]), b"StrokeAndFillPath: both",
                  s.those(0xFF_FFFF).0 as u64);
        clear();
        BeginPath(s.dc);
        MoveToEx(s.dc, 1, 1, null_mut());
        LineTo(s.dc, 9, 1);
        LineTo(s.dc, 9, 9);
        EndPath(s.dc);
        let r = FillPath(s.dc);
        check_val(r == 1 && s.those(0xFF_FFFF).0 > 20 && s.at(8, 3) == 0xFF_FFFF && s.at(3, 8) == 0x777777,
                  b"a figure left open is filled as if it were closed", s.those(0xFF_FFFF).0 as u64);
        clear();
        boxed();
        check(with_error(|| SelectClipPath(s.dc, 9)) == (0, 87) && GetPath(s.dc, null_mut(), null_mut(), 0) == 4,
              b"SelectClipPath with a mode there is not: ERROR_INVALID_PARAMETER, and the path stays");
        let r = SelectClipPath(s.dc, 5);
        PatBlt(s.dc, 0, 0, 24, 24, PATCOPY);
        check_val(r == 1 && s.those(0xFF_FFFF) == (54, [2, 3, 11, 9]), b"  and then only its inside can be drawn on", s.those(0xFF_FFFF).0 as u64);
        SelectClipRgn(s.dc, NONE);
        boxed();
        let region = PathToRegion(s.dc);
        let mut b = [0; 4];
        GetRgnBox(region, &mut b);
        check(b == [2, 3, 11, 9] && with_error(|| PathToRegion(s.dc)) == (NONE, 1003), b"PathToRegion: its inside as a region, once");
        DeleteObject(region);

        let wide = CreatePen(0, 4, 0);
        let thin = SelectObject(s.dc, wide);
        BeginPath(s.dc);
        MoveToEx(s.dc, 6, 12, null_mut());
        LineTo(s.dc, 18, 12);
        EndPath(s.dc);
        let widened = WidenPath(s.dc);
        let region = PathToRegion(s.dc);
        check(widened == 1 && PtInRegion(region, 12, 12) != 0 && PtInRegion(region, 12, 11) != 0 && PtInRegion(region, 12, 18) == 0
              && PtInRegion(region, 2, 12) == 0, b"WidenPath: the path becomes what the pen would cover");
        DeleteObject(region);
        SelectObject(s.dc, thin);
        DeleteObject(wide);

        BeginPath(s.dc);
        MoveToEx(s.dc, 1, 1, null_mut());
        LineTo(s.dc, 5, 5);
        let again = BeginPath(s.dc);
        LineTo(s.dc, 7, 7);
        EndPath(s.dc);
        check(again == 1 && path_is(s.dc, &[(5, 5, 6), (7, 7, 2)]), b"BeginPath on an open path starts over");
        SaveDC(s.dc);
        let gone = AbortPath(s.dc) == 1 && with_error(|| GetPath(s.dc, null_mut(), null_mut(), 0)) == (-1, 1003);
        RestoreDC(s.dc, -1);
        check(gone && path_is(s.dc, &[(5, 5, 6), (7, 7, 2)]) && AbortPath(s.dc) == 1 && AbortPath(s.dc) == 1,
              b"AbortPath throws it away, and RestoreDC brings back the one that was saved");
        let mut was = 0.0f32;
        let r = [SetMiterLimit(s.dc, 5.0, &mut was), with_error(|| SetMiterLimit(s.dc, 0.5, null_mut())).1 as i32,
                 SetMiterLimit(s.dc, 10.0, &mut was)];
        check(r == [1, 87, 1] && was == 5.0, b"SetMiterLimit: 10 to begin with, and never under 1");
    }
}

/// Pens with more said of them, and the printing and recording there is
/// none of on a context in memory.
unsafe fn pens_and_paper() {
    unsafe {
        section(b"gdi32: ExtCreatePen, printing and metafiles");
        const GEOMETRIC: u32 = 0x1_0000;
        let solid = [0u32, 0x11_2233, 0, 0];
        let described = |pen: Handle| {
            let mut words = [0xAAAA_AAAAu32; 10];
            let n = GetObjectW(pen, 40, words.as_mut_ptr() as *mut c_void);
            (n, words, GetObjectW(pen, 0, null_mut()), GetObjectType(pen))
        };
        let pen = ExtCreatePen(GEOMETRIC | 1 | 0x200 | 0x2000, 4, &solid, 0, null());
        let (n, words, wanted, kind) = described(pen);
        check_val(!pen.is_null() && n == 28 && wanted == 28 && kind == 11 && words[..7] == [0x1_2201, 4, 0, 0x11_2233, 0, 0, 0],
                  b"ExtCreatePen: a geometric pen, described by an EXTLOGPEN", n as u64);
        check(GetObjectW(pen, 16, &mut [0u32; 4] as *mut u32 as *mut c_void) == 0, b"  which a LOGPEN's room is too little for");
        DeleteObject(pen);
        let strokes = [4u32, 2];
        let pen = ExtCreatePen(7, 1, &solid, 2, strokes.as_ptr());
        let (n, words, _, _) = described(pen);
        check_val(n == 36 && words[..9] == [7, 1, 0, 0x11_2233, 0, 0, 2, 4, 2], b"  a style of the program's own strokes and gaps", n as u64);
        let s = Sheet::plain(40, 8);
        s.pixels().fill(0xFF_FFFF);
        SetBkMode(s.dc, 1);
        let was = SelectObject(s.dc, pen);
        MoveToEx(s.dc, 0, 4, null_mut());
        LineTo(s.dc, 36, 4);
        let ink = |x: i32| s.at(x, 4) != 0xFF_FFFF;
        let first_gap = (0..36).find(|&x| !ink(x)).unwrap_or(0);
        let next_ink = (first_gap..36).find(|&x| ink(x)).unwrap_or(0);
        check_val(first_gap == 12 && next_ink == 18, b"  drawn in units of three pixels: twelve on, six off",
                  (first_gap as u64) << 8 | next_ink as u64);
        SelectObject(s.dc, was);
        DeleteObject(pen);
        let refused = |style: u32, width: u32, brush: [u32; 4], count: u32| {
            with_error(|| ExtCreatePen(style, width, &brush, count, if count == 0 { null() } else { strokes.as_ptr() })) == (NONE, 87)
        };
        check(refused(0, 3, solid, 0) && refused(0, 0, solid, 0) && refused(6, 1, solid, 0) && refused(0, 1, [2, 0, 3, 0], 0),
              b"  a cosmetic pen is one pixel wide, solid in its brush, and never inside its frame");
        check(refused(GEOMETRIC | 9, 2, solid, 0) && refused(GEOMETRIC | 8, 1, solid, 0) && refused(GEOMETRIC | 0x300, 2, solid, 0)
              && refused(GEOMETRIC | 0x3000, 2, solid, 0) && refused(0x2_0000, 1, solid, 0),
              b"  no style, end, join or kind there is not, and every other pixel only for a cosmetic one");
        check(refused(GEOMETRIC, 2, solid, 2) && refused(GEOMETRIC | 7, 3, solid, 0) && refused(GEOMETRIC | 7, 3, solid, 17),
              b"  strokes only with the style for them, one to sixteen");
        let nothing = [ExtCreatePen(GEOMETRIC | 5, 2, &solid, 0, null()), ExtCreatePen(GEOMETRIC, 2, &[1, 0, 0, 0], 0, null())];
        check(nothing[0] == GetStockObject(NULL_PEN) && nothing[1] == nothing[0], b"  the style or the brush that draws nothing is the stock pen that does");

        let dc = CreateCompatibleDC(NONE);
        let document = [40u32, 0, 0, 0, 0, 0, 0, 0, 0, 0];
        let r = [StartDocW(dc, document.as_ptr() as *const c_void), with_error(|| StartDocW(NONE, document.as_ptr() as *const c_void)).1 as i32];
        check_val(r == [-1, 6], b"StartDocW on a context that is no printer's, and on none", r[0] as u64);
        let r = [with_error(|| StartPage(dc)), with_error(|| EndPage(dc)), with_error(|| EndDoc(dc))];
        check(r == [(-1, 6); 3], b"StartPage, EndPage, EndDoc with no document: ERROR_INVALID_HANDLE");
        check(SetAbortProc(dc, null()) == -1 && with_error(|| SetAbortProc(NONE, null())) == (-1, 6), b"SetAbortProc likewise");
        check(CancelDC(dc) == 1 && with_error(|| CancelDC(NONE)) == (0, 6), b"CancelDC: nothing to stop, and no context");
        let ask = 8u32;
        check(ExtEscape(dc, 8, 4, &ask as *const u32 as *const u8, 0, null_mut()) == 0 && with_error(|| ExtEscape(NONE, 8, 4, &ask as *const u32 as *const u8, 0, null_mut())) == (0, 6),
              b"ExtEscape: the driver takes nothing");
        check(GdiComment(dc, 4, b"note".as_ptr()) == 1, b"GdiComment outside a recording is dropped");
        check(with_error(|| CloseEnhMetaFile(dc)) == (NONE, 6) && with_error(|| PlayEnhMetaFile(dc, NONE, null())) == (0, 6)
              && with_error(|| GetEnhMetaFileBits(NONE, 0, null_mut())) == (0, 6) && with_error(|| GetEnhMetaFileHeader(NONE, 0, null_mut())) == (0, 6),
              b"what is no metafile: ERROR_INVALID_HANDLE");
        check(with_error(|| SetEnhMetaFileBits(4, b"abcd".as_ptr())) == (NONE, 13) && with_error(|| EnumEnhMetaFile(dc, NONE, null(), null(), null())) == (0, 87),
              b"  bytes that are none: ERROR_INVALID_DATA; and none named to go through");
        DeleteDC(dc);
    }
}

unsafe fn device() {
    unsafe {
        section(b"gdi32: formats and profiles");
        let dc = CreateCompatibleDC(NONE);
        check(GetPixelFormat(dc) == 0, b"GetPixelFormat: none was set");
        check(with_error(|| DescribePixelFormat(NONE, 1, 40, null_mut())) == (0, 6), b"DescribePixelFormat of no context: ERROR_INVALID_HANDLE");
        let mut n = 0;
        check(with_error(|| GetICMProfileW(NONE, &mut n, null_mut())) == (0, 87), b"GetICMProfileW of none: ERROR_INVALID_PARAMETER");
        DeleteDC(dc);
    }
}

unsafe fn text() {
    unsafe {
        section(b"gdi32: text");
        let s = Sheet::plain(64, 40);
        let mut m = [0; 15];
        check(GetTextMetricsW(s.dc, &mut m) == 1 && m[0] > 0 && m[0] == m[1] + m[2], b"GetTextMetricsW: the height is ascent and descent");
        check(GetTextMetricsW(NONE, &mut m) == 0, b"  and none of no context");
        let mut wide = [0u16; 32];
        let mut narrow = [0u8; 32];
        let n = GetTextFaceA(s.dc, 0, null_mut());
        check(n > 1 && GetTextFaceA(s.dc, 32, narrow.as_mut_ptr()) == n - 1, b"GetTextFaceA counts the NUL only when it writes nothing");
        check(GetTextFaceW(s.dc, 0, null_mut()) == n && GetTextFaceW(s.dc, 32, wide.as_mut_ptr()) == n, b"  and GetTextFaceW always");
        check(wide.iter().zip(&narrow).all(|(&a, &b)| a == b as u16), b"  the same name");
        check(GetFontData(NONE, 0, 0, null_mut(), 0) == u32::MAX, b"GetFontData of no context: GDI_ERROR");
        let mut size = [7; 2];
        check(GetTextExtentPoint32W(s.dc, w!("MM").as_ptr(), 2, &mut size) == 1 && size[0] > 0 && size[1] == m[0], b"GetTextExtentPoint32W is as high as the metrics");
        check(GetTextExtentPoint32W(s.dc, w!("MM").as_ptr(), 0, &mut size) == 1 && size == [0, 0], b"  and nothing for nothing");
        SetTextColor(s.dc, 0xFF_FFFF);
        SetBkColor(s.dc, 0x0000FF);
        check(TextOutW(s.dc, 1, 1, w!("M").as_ptr(), 1) == 1, b"TextOutW");
        GetTextExtentPoint32W(s.dc, w!("M").as_ptr(), 1, &mut size);
        let box_ = s.pixels().iter().enumerate().filter(|p| *p.1 != 0).fold([99, 99, 0, 0], |b, (i, _)| {
            let (x, y) = (i as i32 % 64, i as i32 / 64);
            [x.min(b[0]), y.min(b[1]), (x + 1).max(b[2]), (y + 1).max(b[3])]
        });
        check(box_ == [1, 1, 1 + size[0], 1 + size[1]], b"  covers its cell and nothing else");
        check(s.those(0xFF_FFFF).0 > 0 && s.those(0xFF_0000).0 > 0, b"  in the text's colour on the background's");
        check(TextOutW(s.dc, 1, 1, w!("M").as_ptr(), 0) == 1 && with_error(|| TextOutW(s.dc, 1, 1, w!("M").as_ptr(), -1)) == (0, 87), b"  no characters are fine, fewer are not");
        check(with_error(|| TextOutW(NONE, 1, 1, w!("M").as_ptr(), 1)) == (0, 6), b"  and no context is ERROR_INVALID_HANDLE");
    }
}
