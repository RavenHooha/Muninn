//! user32 where it draws, and where it deals in pictures: colours, edges
//! and frames, cursors and icons, the contexts of windows, regions and
//! layered windows (user32/src/draw.rs, pictures.rs), with visual styles
//! (uxtheme) and the compositor's clock (dwmapi). It is all done in
//! memory and with windows no one sees, and the pointer is left as it
//! was. Every answer expected here is the one Windows 11 gave when this
//! was run there.

use crate::gdi::Sheet;
use crate::{check, check_val, last_error, section, set_last_error, w, Handle};
use core::ffi::c_void;
use core::ptr::{null, null_mut};
use core::sync::atomic::{AtomicU32, Ordering::SeqCst};

type Rect = [i32; 4];

#[repr(C)]
#[derive(Clone, Copy)]
struct IconInfo { icon: i32, x: u32, y: u32, mask: Handle, colour: Handle }
const NO_ICON: IconInfo = IconInfo { icon: 7, x: 77, y: 77, mask: null_mut(), colour: null_mut() };

#[repr(C)]
struct CursorInfo { size: u32, flags: u32, cursor: Handle, at: [i32; 2] }

#[repr(C)]
struct Paint { dc: Handle, erase: i32, rect: Rect, rest: [u32; 10] }

#[repr(C)]
struct Class {
    size: u32, style: u32, proc_: usize, extra_class: i32, extra_window: i32, instance: Handle,
    icon: Handle, cursor: Handle, background: Handle, menu: *const u16, name: *const u16, small: Handle,
}

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn GetModuleHandleW(name: *const u16) -> Handle;
}

#[link(name = "gdi32", kind = "raw-dylib")]
unsafe extern "system" {
    fn GetObjectType(object: Handle) -> u32;
    fn GetObjectW(object: Handle, room: i32, out: *mut c_void) -> i32;
    fn SelectObject(dc: Handle, object: Handle) -> Handle;
    fn DeleteObject(object: Handle) -> i32;
    fn GetStockObject(which: i32) -> Handle;
    fn CreateSolidBrush(colour: u32) -> Handle;
    fn CreateBitmap(w: i32, h: i32, planes: u32, bits: u32, from: *const c_void) -> Handle;
    fn CreateRectRgn(l: i32, t: i32, r: i32, b: i32) -> Handle;
    fn SetTextColor(dc: Handle, colour: u32) -> u32;
    fn GetTextColor(dc: Handle) -> u32;
}

#[link(name = "user32", kind = "raw-dylib")]
unsafe extern "system" {
    fn RegisterClassExW(c: *const Class) -> u16;
    fn UnregisterClassW(name: *const u16, instance: Handle) -> i32;
    fn CreateWindowExW(ex: u32, class: *const u16, name: *const u16, style: u32, x: i32, y: i32, w: i32, h: i32, parent: Handle, menu: Handle, instance: Handle, param: *mut c_void) -> Handle;
    fn DestroyWindow(window: Handle) -> i32;
    fn DefWindowProcW(window: Handle, m: u32, wp: usize, lp: isize) -> isize;
    fn GetDesktopWindow() -> Handle;
    fn GetSystemMetrics(which: i32) -> i32;

    fn GetDC(window: Handle) -> Handle;
    fn GetWindowDC(window: Handle) -> Handle;
    fn ReleaseDC(window: Handle, dc: Handle) -> i32;
    fn WindowFromDC(dc: Handle) -> Handle;
    fn BeginPaint(window: Handle, paint: *mut Paint) -> Handle;
    fn EndPaint(window: Handle, paint: *const Paint) -> i32;
    fn GetSysColor(which: i32) -> u32;
    fn GetSysColorBrush(which: i32) -> Handle;
    fn FillRect(dc: Handle, r: *const Rect, brush: Handle) -> i32;
    fn FrameRect(dc: Handle, r: *const Rect, brush: Handle) -> i32;
    fn InvertRect(dc: Handle, r: *const Rect) -> i32;
    fn DrawFocusRect(dc: Handle, r: *const Rect) -> i32;
    fn DrawEdge(dc: Handle, r: *mut Rect, edge: u32, flags: u32) -> i32;
    fn DrawFrameControl(dc: Handle, r: *mut Rect, kind: u32, state: u32) -> i32;

    fn LoadCursorW(module: Handle, name: *const u16) -> Handle;
    fn LoadCursorA(module: Handle, name: *const u8) -> Handle;
    fn LoadIconW(module: Handle, name: *const u16) -> Handle;
    fn LoadBitmapW(module: Handle, name: *const u16) -> Handle;
    fn LoadImageW(module: Handle, name: *const u16, kind: u32, cx: i32, cy: i32, flags: u32) -> Handle;
    fn CreateIconFromResourceEx(b: *const u8, n: u32, icon: i32, version: u32, cx: i32, cy: i32, flags: u32) -> Handle;
    fn LookupIconIdFromDirectoryEx(b: *const u8, icon: i32, cx: i32, cy: i32, flags: u32) -> i32;
    fn CreateIconIndirect(info: *const IconInfo) -> Handle;
    fn GetIconInfo(h: Handle, into: *mut IconInfo) -> i32;
    fn CopyIcon(h: Handle) -> Handle;
    fn CopyImage(h: Handle, kind: u32, cx: i32, cy: i32, flags: u32) -> Handle;
    fn DestroyIcon(h: Handle) -> i32;
    fn DestroyCursor(h: Handle) -> i32;
    fn DrawIconEx(dc: Handle, x: i32, y: i32, icon: Handle, w: i32, h: i32, step: u32, ground: Handle, flags: u32) -> i32;
    fn SetCursor(h: Handle) -> Handle;
    fn GetCursor() -> Handle;
    fn ShowCursor(show: i32) -> i32;
    fn GetCursorInfo(into: *mut CursorInfo) -> i32;

    fn SetWindowRgn(window: Handle, region: Handle, redraw: i32) -> i32;
    fn GetWindowRgn(window: Handle, into: Handle) -> i32;
    fn GetWindowRgnBox(window: Handle, into: *mut Rect) -> i32;
    fn SetLayeredWindowAttributes(window: Handle, key: u32, alpha: u8, flags: u32) -> i32;
    fn GetLayeredWindowAttributes(window: Handle, key: *mut u32, alpha: *mut u8, flags: *mut u32) -> i32;
    fn UpdateLayeredWindow(window: Handle, screen: Handle, at: *const [i32; 2], size: *const [i32; 2], from: Handle, source: *const [i32; 2], key: u32, blend: *const u32, flags: u32) -> i32;
    fn PrintWindow(window: Handle, dc: Handle, flags: u32) -> i32;
}

#[link(name = "uxtheme", kind = "raw-dylib")]
unsafe extern "system" {
    fn OpenThemeData(window: Handle, classes: *const u16) -> Handle;
    fn CloseThemeData(theme: Handle) -> i32;
    fn DrawThemeBackground(theme: Handle, dc: Handle, part: i32, state: i32, r: *const Rect, clip: *const Rect) -> i32;
    fn DrawThemeBackgroundEx(theme: Handle, dc: Handle, part: i32, state: i32, r: *const Rect, options: *const c_void) -> i32;
    fn GetThemeBackgroundContentRect(theme: Handle, dc: Handle, part: i32, state: i32, r: *const Rect, content: *mut Rect) -> i32;
    fn GetThemePartSize(theme: Handle, dc: Handle, part: i32, state: i32, r: *const Rect, which: i32, size: *mut [i32; 2]) -> i32;
}

#[link(name = "dwmapi", kind = "raw-dylib")]
unsafe extern "system" {
    fn DwmGetCompositionTimingInfo(window: Handle, info: *mut c_void) -> i32;
}

const NONE: Handle = null_mut();
/// No window, context or picture.
const BAD: Handle = 0x1234_5678 as Handle;
const E_HANDLE: u32 = 0x8007_0006;

fn with_error<R>(f: impl FnOnce() -> R) -> (R, u32) {
    set_last_error(0xCCCC);
    let r = f();
    (r, last_error())
}

/// A resource named by its number.
fn number(n: usize) -> *const u16 {
    n as *const u16
}

pub fn run() {
    unsafe {
        colours();
        edges();
        cursors();
        icons();
        pictures();
        contexts();
        regions();
        layers();
        themes();
    }
}

unsafe fn colours() {
    unsafe {
        section(b"user32: filling and framing");
        check(GetSysColor(5) == 0xFFFFFF && GetSysColor(15) == 0xF0F0F0 && GetSysColor(16) == 0xA0A0A0 && GetSysColor(21) == 0x696969,
              b"GetSysColor: a window's ground, a button's face, its shadow and its dark shadow");
        check(GetSysColor(99) == 0 && GetSysColor(-1) == 0, b"  and nought for a colour there is not");
        let face = GetSysColorBrush(15);
        check(!face.is_null() && face == GetSysColorBrush(15) && GetObjectType(face) == 2, b"GetSysColorBrush is the same brush each time");
        check(GetSysColorBrush(99).is_null(), b"  and none for a colour there is not");

        let s = Sheet::plain(16, 12);
        let red = CreateSolidBrush(0x0000FF);
        let r = [2, 3, 6, 5];
        check(FillRect(s.dc, &r, red) == 1 && s.those(0xFF0000) == (8, r), b"FillRect fills up to the right and lower edge, not over them");
        check(FillRect(s.dc, &[8, 3, 10, 5], 16 as Handle) == 1 && s.those(0xF0F0F0).0 == 4, b"  with the number of a colour, plus one, for a brush");
        check(FillRect(s.dc, &[12, 3, 14, 5], NONE) == 1, b"  and with none, which is not a failure");
        check(with_error(|| FillRect(NONE, &r, red)) == (0, 6), b"  on no context: ERROR_INVALID_HANDLE");

        let s = Sheet::plain(16, 12);
        check(FrameRect(s.dc, &[1, 1, 9, 7], red) == 1 && s.those(0xFF0000) == (24, [1, 1, 9, 7]), b"FrameRect: one pixel all round, inside the rectangle");
        check(FrameRect(s.dc, &[9, 1, 1, 7], red) == 0, b"  and not of one inside out");
        DeleteObject(red);

        let s = Sheet::plain(16, 12);
        s.pixels()[0] = 0x0012_3456;
        check(InvertRect(s.dc, &[0, 0, 2, 1]) == 1 && s.at(0, 0) == 0xFFED_CBA9 && s.at(1, 0) == 0xFFFF_FFFF && s.at(2, 0) == 0, b"InvertRect turns every bit over");

        let s = Sheet::plain(16, 12);
        check(DrawFocusRect(s.dc, &[1, 1, 9, 7]) == 1 && s.pixels().iter().filter(|&&p| p & 0xFFFFFF == 0xFFFFFF).count() == 12, b"DrawFocusRect: every other pixel of a frame");
        check(DrawFocusRect(s.dc, &[1, 1, 9, 7]) == 1 && s.pixels().iter().all(|p| p & 0xFFFFFF == 0), b"  and drawn again it is gone");
        check(DrawFocusRect(s.dc, &[9, 1, 1, 7]) == 0, b"  not of one inside out");
    }
}

unsafe fn edges() {
    unsafe {
        section(b"user32: edges and the parts of controls");
        let look = |edge, flags, r: &mut Rect| {
            let s = Sheet::plain(16, 12);
            let good = DrawEdge(s.dc, r, edge, flags);
            (good, [s.at(1, 1) & 0xFFFFFF, s.at(2, 2) & 0xFFFFFF, s.at(3, 3) & 0xFFFFFF, s.at(8, 7) & 0xFFFFFF, s.at(9, 8) & 0xFFFFFF])
        };
        let mut r = [1, 1, 10, 9];
        check(look(5, 15, &mut r) == (1, [0xE3E3E3, 0xFFFFFF, 0, 0xA0A0A0, 0x696969]) && r == [1, 1, 10, 9], b"DrawEdge(EDGE_RAISED): two lines, light above and dark below");
        check(look(10, 15, &mut r) == (1, [0xA0A0A0, 0x696969, 0, 0xE3E3E3, 0xFFFFFF]), b"  EDGE_SUNKEN: the other way about");
        check(look(5, 15 | 0x800, &mut r).1[2] == 0xF0F0F0, b"  BF_MIDDLE fills what is inside with the face");
        look(5, 15 | 0x2000, &mut r);
        check(r == [3, 3, 8, 7], b"  BF_ADJUST leaves the rectangle inside the edge");
        let mut r = [1, 1, 10, 9];
        check(look(3, 15, &mut r).0 == 0, b"  raised and sunken at once it is not");

        let s = Sheet::plain(20, 20);
        let mut r = [1, 1, 17, 17];
        check(DrawFrameControl(s.dc, &mut r, 4, 0x10) == 1 && s.at(8, 8) & 0xFFFFFF == 0xF0F0F0, b"DrawFrameControl: a button, with the face inside");
        check(s.at(1, 1) & 0xFFFFFF != 0xF0F0F0 && s.at(16, 16) & 0xFFFFFF == 0x696969, b"  and an edge round it");
        let ground = s.pixels().iter().filter(|&&p| p & 0xFFFFFF == 0).count();
        check(DrawFrameControl(s.dc, &mut r, 1, 0) == 1 && s.pixels().iter().filter(|&&p| p & 0xFFFFFF == 0).count() > ground, b"  a caption's button has a black mark on it");
        check(DrawFrameControl(s.dc, &mut r, 99, 0) == 0, b"  and there is no kind 99");
        let mut r = [1, 1, 17, 17];
        DrawFrameControl(s.dc, &mut r, 4, 0x10 | 0x2000);
        check(r == [3, 3, 15, 15], b"  DFCS_ADJUSTRECT leaves the inside of the button");
    }
}

/// The size, depth and height of a bitmap.
unsafe fn bitmap(h: Handle) -> [i32; 3] {
    unsafe {
        let mut v = [0i32; 8];
        if GetObjectW(h, 32, v.as_mut_ptr() as _) != 32 {
            return [0; 3];
        }
        [v[1], v[2], v[4] >> 16]
    }
}

/// What GetIconInfo tells, with its bitmaps measured and deleted.
unsafe fn about(h: Handle) -> Option<(i32, u32, u32, [i32; 3], [i32; 3])> {
    unsafe {
        let mut i = NO_ICON;
        if GetIconInfo(h, &mut i) == 0 {
            return None;
        }
        let got = (i.icon, i.x, i.y, bitmap(i.mask), bitmap(i.colour));
        DeleteObject(i.mask);
        DeleteObject(i.colour);
        Some(got)
    }
}

unsafe fn cursors() {
    unsafe {
        section(b"user32: cursors");
        let arrow = LoadCursorW(NONE, number(32512));
        check(!arrow.is_null() && arrow == LoadCursorW(NONE, number(32512)) && arrow == LoadCursorA(NONE, 32512 as *const u8), b"LoadCursor(IDC_ARROW) is one cursor, however often it is loaded");
        check(about(arrow).is_some_and(|a| (a.0, a.1, a.2) == (0, 0, 0)), b"  a cursor, whose point is its corner");
        check(about(LoadCursorW(NONE, number(32513))).is_some_and(|a| (a.1, a.2) == (8, 9) && a.4 == [0; 3] && a.3 == [32, 64, 1]), b"IDC_IBEAM has its point in the middle, and two masks and no colours");
        let mut all = true;
        for n in [32514usize, 32515, 32516, 32642, 32643, 32644, 32645, 32646, 32648, 32649, 32650, 32651] {
            all &= !LoadCursorW(NONE, number(n)).is_null();
        }
        check(all, b"the other twelve are there");
        check(with_error(|| LoadCursorW(NONE, number(99))) == (NONE, 1814), b"  and no thirteenth: ERROR_RESOURCE_NAME_NOT_FOUND");
        check(DestroyCursor(arrow) == 1 && about(arrow).is_some(), b"destroying the system's leaves it");
        check(with_error(|| DestroyCursor(BAD)) == (0, 1402), b"  what is no cursor: ERROR_INVALID_CURSOR_HANDLE");

        let was = GetCursor();
        let hand = LoadCursorW(NONE, number(32649));
        SetCursor(hand);
        check(GetCursor() == hand && SetCursor(NONE) == hand, b"SetCursor gives the one there was");
        check(GetCursor().is_null() && SetCursor(was).is_null(), b"  which may be none");
        check(with_error(|| SetCursor(BAD)).1 == 1402, b"  and does not take what is no cursor");
        SetCursor(was);
        let n = ShowCursor(1);
        check(ShowCursor(0) == n - 1 && ShowCursor(1) == n && ShowCursor(0) == n - 1, b"ShowCursor counts up and down");
        let mut i = CursorInfo { size: 24, flags: 9, cursor: NONE, at: [0; 2] };
        check(GetCursorInfo(&mut i) == 1 && i.flags <= 2, b"GetCursorInfo");
        i.size = 20;
        check(with_error(|| GetCursorInfo(&mut i)) == (0, 87), b"  of the wrong size: ERROR_INVALID_PARAMETER");
        check(GetSystemMetrics(13) == 32 && GetSystemMetrics(14) == 32 && GetSystemMetrics(11) == 32 && GetSystemMetrics(49) == 16, b"cursors and icons are 32 pixels, small ones 16");
    }
}

/// An icon of 4 by 2, red with one clear pixel at the left of its top.
const RED: [u32; 8] = [0, 0xFFFF0000, 0xFFFF0000, 0xFFFF0000, 0xFFFF0000, 0xFFFF0000, 0xFFFF0000, 0xFFFF0000];

unsafe fn made(icon: i32) -> Handle {
    unsafe {
        let mask = CreateBitmap(4, 2, 1, 1, [0x80u8, 0, 0, 0].as_ptr() as _);
        let colour = CreateBitmap(4, 2, 1, 32, RED.as_ptr() as _);
        let h = CreateIconIndirect(&IconInfo { icon, x: 1, y: 0, mask, colour });
        DeleteObject(mask);
        DeleteObject(colour);
        h
    }
}

unsafe fn icons() {
    unsafe {
        section(b"user32: icons");
        let app = LoadIconW(NONE, number(32512));
        check(!app.is_null() && app == LoadIconW(NONE, number(32512)), b"LoadIcon(IDI_APPLICATION) is one icon");
        check(about(app).is_some_and(|a| a == (1, 16, 16, [32, 32, 1], [32, 32, 32])), b"  of 32 by 32 in 32 bits, held by its middle");
        check(with_error(|| LoadIconW(NONE, number(99))) == (NONE, 1813), b"  one there is not: ERROR_RESOURCE_TYPE_NOT_FOUND");

        let i = made(1);
        check(about(i) == Some((1, 2, 1, [4, 2, 1], [4, 2, 32])), b"CreateIconIndirect of two bitmaps: an icon's point is its middle");
        let c = made(0);
        check(about(c) == Some((0, 1, 0, [4, 2, 1], [4, 2, 32])), b"  and a cursor's is where it is told");
        check(CreateIconIndirect(&NO_ICON).is_null(), b"  with no mask there is none");
        let two = CreateBitmap(8, 4, 1, 1, [0xFFu8, 0, 0xFF, 0, 0x0F, 0, 0xF0, 0].as_ptr() as _);
        let mono = CreateIconIndirect(&IconInfo { icon: 0, x: 3, y: 1, mask: two, colour: NONE });
        DeleteObject(two);
        check(about(mono) == Some((0, 3, 1, [8, 4, 1], [0; 3])), b"  of a mask alone, twice as high as the cursor");

        let s = Sheet::plain(12, 8);
        s.pixels().fill(0x0000FF);
        check(DrawIconEx(s.dc, 3, 2, i, 0, 0, 0, NONE, 3) == 1 && s.those(0xFFFF0000) .0 + s.those(0xFF0000).0 == 7, b"DrawIconEx draws what is not clear");
        check(s.at(3, 2) & 0xFFFFFF == 0x0000FF && s.at(4, 2) & 0xFFFFFF == 0xFF0000, b"  and leaves what is");
        s.pixels().fill(0x0000FF);
        check(DrawIconEx(s.dc, 0, 0, i, 8, 4, 0, NONE, 3) == 1 && s.pixels().iter().filter(|&&p| p & 0xFFFFFF == 0xFF0000).count() == 28, b"  at twice the size");
        s.pixels().fill(0x00FF00);
        check(DrawIconEx(s.dc, 0, 0, mono, 0, 0, 0, NONE, 3) == 1, b"  and a cursor of two masks");
        check(s.at(0, 0) & 0xFFFFFF == 0x00FF00 && s.at(4, 0) & 0xFFFFFF == 0xFF00FF && s.at(0, 1) & 0xFFFFFF == 0xFF00FF && s.at(4, 1) & 0xFFFFFF == 0x00FF00,
              b"    which turns over what is there where both are set");
        s.pixels().fill(0x0000FF);
        check(DrawIconEx(s.dc, 0, 0, i, 0, 0, 0, NONE, 0) == 1 && s.those(0x0000FF).0 == 96, b"  told to draw neither part it draws nothing");
        check(with_error(|| DrawIconEx(s.dc, 0, 0, BAD, 0, 0, 0, NONE, 3)) == (0, 1402), b"  what is no icon: ERROR_INVALID_CURSOR_HANDLE");
        check(with_error(|| DrawIconEx(NONE, 0, 0, i, 0, 0, 0, NONE, 3)) == (0, 6), b"  on no context: ERROR_INVALID_HANDLE");

        let copy = CopyIcon(i);
        check(!copy.is_null() && copy != i && about(copy) == about(i), b"CopyIcon makes another like it");
        check(DestroyIcon(i) == 1 && about(i).is_none() && with_error(|| DestroyIcon(i)) == (0, 1402), b"DestroyIcon, once");
        check(about(copy).is_some(), b"  and the copy stays");
        let big = CopyImage(copy, 1, 8, 6, 0);
        check(about(big) == Some((1, 4, 3, [8, 6, 1], [8, 6, 32])), b"CopyImage makes one of another size");
        for h in [c, mono, copy, big] {
            DestroyIcon(h);
        }
    }
}

unsafe fn pictures() {
    unsafe {
        section(b"user32: pictures out of files and resources");
        // An icon of 2 by 2 in 32 bits: its header counts the mask too.
        let mut b = [0u32; 16];
        b[..4].copy_from_slice(&[40, 2, 4, 1 | 32 << 16]);
        b[10..14].copy_from_slice(&[0xFF00FF00, 0xFF0000FF, 0xFFFF0000, 0xFFFFFFFF]);
        let n = 40 + 16 + 8;
        let h = CreateIconFromResourceEx(b.as_ptr() as _, n, 1, 0x30000, 0, 0, 0);
        let s = Sheet::plain(2, 2);
        check(about(h) == Some((1, 1, 1, [2, 2, 1], [2, 2, 32])), b"CreateIconFromResourceEx: an icon out of a header and rows of pixels");
        DrawIconEx(s.dc, 0, 0, h, 0, 0, 0, NONE, 3);
        check(s.at(0, 0) & 0xFFFFFF == 0xFF0000 && s.at(1, 0) & 0xFFFFFF == 0xFFFFFF && s.at(0, 1) & 0xFFFFFF == 0x00FF00 && s.at(1, 1) & 0xFFFFFF == 0x0000FF,
              b"  from the lowest row up");
        DestroyIcon(h);
        check(CreateIconFromResourceEx(b.as_ptr() as _, n, 1, 0x10000, 0, 0, 0).is_null(), b"  not of a version there never was");

        // Two icons, 16 and 32 wide, by the numbers 7 and 8.
        let directory: [u8; 34] = [
            0, 0, 1, 0, 2, 0,
            16, 16, 0, 0, 1, 0, 32, 0, 0x68, 4, 0, 0, 7, 0,
            32, 32, 0, 0, 1, 0, 32, 0, 0xA8, 0x10, 0, 0, 8, 0,
        ];
        check(LookupIconIdFromDirectoryEx(directory.as_ptr(), 1, 16, 16, 0) == 7 && LookupIconIdFromDirectoryEx(directory.as_ptr(), 1, 32, 32, 0) == 8,
              b"LookupIconIdFromDirectoryEx finds the size asked for");

        let me = GetModuleHandleW(null());
        let (none, why) = with_error(|| LoadImageW(me, number(1), 1, 0, 0, 0));
        check_val(none.is_null() && why == 1812, b"LoadImage of a program without any resources: ERROR_RESOURCE_DATA_NOT_FOUND", why as u64);
        check(with_error(|| LoadBitmapW(me, number(1))) == (NONE, 1812), b"  and LoadBitmap");
        let user = GetModuleHandleW(w!("user32.dll").as_ptr());
        check(with_error(|| LoadBitmapW(user, number(60000))).0.is_null(), b"  and LoadBitmap of a number there is not");
        check(with_error(|| LoadImageW(NONE, w!("C:\\no such picture.bmp").as_ptr(), 0, 0, 0, 0x10)) == (NONE, 2), b"  a file there is not: ERROR_FILE_NOT_FOUND");
        let from = CreateBitmap(4, 2, 1, 32, RED.as_ptr() as _);
        let to = CopyImage(from, 0, 8, 4, 0);
        check(bitmap(to) == [8, 4, 32] && from != to, b"CopyImage of a bitmap, at another size");
        DeleteObject(from);
        DeleteObject(to);
    }
}

static PAINTED: AtomicU32 = AtomicU32::new(0);

unsafe extern "system" fn procedure(window: Handle, m: u32, wp: usize, lp: isize) -> isize {
    if m == 15 {
        PAINTED.fetch_add(1, SeqCst);
    }
    unsafe { DefWindowProcW(window, m, wp, lp) }
}

/// A window nobody sees, with its class.
unsafe fn unseen(style: u32, ex: u32) -> Handle {
    unsafe {
        let me = GetModuleHandleW(null());
        let name = w!("apitest drawing").as_ptr();
        UnregisterClassW(name, me);
        RegisterClassExW(&Class {
            size: 80, style, proc_: procedure as *const () as usize, extra_class: 0, extra_window: 0, instance: me,
            icon: NONE, cursor: NONE, background: NONE, menu: null(), name, small: NONE,
        });
        CreateWindowExW(ex, name, null(), 0x8000_0000, 0, 0, 40, 30, NONE, NONE, me, null_mut())
    }
}

unsafe fn contexts() {
    unsafe {
        section(b"user32: the contexts of windows");
        let window = unseen(0, 0);
        let (one, two) = (GetDC(window), GetDC(window));
        check(GetObjectType(one) == 3 && !two.is_null() && one != two, b"GetDC twice: two contexts");
        check(WindowFromDC(one) == window && WindowFromDC(two) == window, b"WindowFromDC knows whose they are");
        check(ReleaseDC(window, one) == 1 && ReleaseDC(window, two) == 1, b"  and they are given back");
        let whole = GetWindowDC(window);
        check(!whole.is_null() && WindowFromDC(whole) == window && ReleaseDC(window, whole) == 1, b"GetWindowDC");
        check(with_error(|| GetDC(BAD)) == (NONE, 1400) && with_error(|| GetWindowDC(BAD)) == (NONE, 1400), b"  of no window: ERROR_INVALID_WINDOW_HANDLE");
        let s = Sheet::plain(4, 4);
        check(WindowFromDC(s.dc).is_null() && with_error(|| ReleaseDC(NONE, s.dc)) == (0, 1425), b"a context in memory is no window's");
        let screen = GetDC(NONE);
        check(WindowFromDC(screen) == GetDesktopWindow(), b"  and the screen's is the desktop's");
        ReleaseDC(NONE, screen);
        let mut p = Paint { dc: NONE, erase: 0, rect: [0; 4], rest: [0; 10] };
        let dc = BeginPaint(window, &mut p);
        check(!dc.is_null() && p.dc == dc && WindowFromDC(dc) == window, b"BeginPaint gives one too");
        check(EndPaint(window, &p) == 1, b"  and EndPaint takes it");
        check(with_error(|| BeginPaint(NONE, &mut p)) == (NONE, 1400), b"  of no window: ERROR_INVALID_WINDOW_HANDLE");

        PAINTED.store(0, SeqCst);
        check(PrintWindow(window, s.dc, 0) == 1, b"PrintWindow of one that is not shown");
        check(with_error(|| PrintWindow(BAD, s.dc, 0)) == (0, 1400), b"  of none: ERROR_INVALID_WINDOW_HANDLE");
        DestroyWindow(window);
        check(GetDC(window).is_null(), b"a window that is gone has no context");

        let own = unseen(0x20, 0);
        let dc = GetDC(own);
        SetTextColor(dc, 0x123456);
        ReleaseDC(own, dc);
        check(GetDC(own) == dc && GetTextColor(dc) == 0x123456, b"with CS_OWNDC a window has one, which keeps what it is given");
        DestroyWindow(own);
    }
}

unsafe fn regions() {
    unsafe {
        section(b"user32: the shapes of windows");
        let window = unseen(0, 0);
        let mut b = [7; 4];
        let into = CreateRectRgn(0, 0, 1, 1);
        check(GetWindowRgn(window, into) == 0 && GetWindowRgnBox(window, &mut b) == 0, b"a window has no region at first");
        let r = CreateRectRgn(2, 3, 20, 15);
        check(SetWindowRgn(window, r, 0) == 1 && GetObjectType(r) == 0, b"SetWindowRgn takes the region for itself");
        check(GetWindowRgnBox(window, &mut b) == 2 && b == [2, 3, 20, 15], b"GetWindowRgnBox");
        check(GetWindowRgn(window, into) == 2, b"GetWindowRgn copies it");
        check(SetWindowRgn(window, NONE, 0) == 1 && GetWindowRgn(window, into) == 0, b"  and with NULL there is none again");
        check(with_error(|| SetWindowRgn(BAD, into, 0)) == (0, 1400), b"  of no window: ERROR_INVALID_WINDOW_HANDLE");
        DeleteObject(into);
        DestroyWindow(window);
    }
}

unsafe fn layers() {
    unsafe {
        section(b"user32: layered windows");
        let (mut key, mut alpha, mut flags) = (0, 0, 0);
        let plain = unseen(0, 0);
        check(with_error(|| SetLayeredWindowAttributes(plain, 0, 200, 2)) == (0, 87), b"SetLayeredWindowAttributes of one that is not: ERROR_INVALID_PARAMETER");
        DestroyWindow(plain);
        let window = unseen(0, 0x8_0000);
        check(GetLayeredWindowAttributes(window, &mut key, &mut alpha, &mut flags) == 0, b"GetLayeredWindowAttributes before there are any");
        check(SetLayeredWindowAttributes(window, 0x123456, 200, 3) == 1, b"SetLayeredWindowAttributes");
        check(GetLayeredWindowAttributes(window, &mut key, &mut alpha, &mut flags) == 1 && (key, alpha, flags) == (0x123456, 200, 3), b"  and it is remembered");
        check(with_error(|| SetLayeredWindowAttributes(window, 0, 0, 8)) == (0, 87), b"  a flag there is not: ERROR_INVALID_PARAMETER");
        let s = Sheet::plain(8, 8);
        let (size, zero, blend) = ([8, 8], [0, 0], 0x01FF_0000u32);
        check(with_error(|| UpdateLayeredWindow(window, NONE, null(), &size, s.dc, &zero, 0, &blend, 2)) == (0, 87), b"UpdateLayeredWindow of a window with attributes: ERROR_INVALID_PARAMETER");
        DestroyWindow(window);
        let window = unseen(0, 0x8_0000);
        check(UpdateLayeredWindow(window, NONE, null(), &size, s.dc, &zero, 0, &blend, 2) == 1, b"  of one without");
        check(UpdateLayeredWindow(window, NONE, null(), &size, s.dc, &zero, 0, &blend, 16) == 0, b"  with a flag there is not");
        DestroyWindow(window);
        UnregisterClassW(w!("apitest drawing").as_ptr(), GetModuleHandleW(null()));
    }
}

unsafe fn themes() {
    unsafe {
        section(b"uxtheme and dwmapi");
        check(with_error(|| OpenThemeData(NONE, w!("NoSuchClass").as_ptr())) == (NONE, 0x8007_0490), b"OpenThemeData of a class no theme has: NULL, and not found");
        let s = Sheet::plain(8, 8);
        let r = [0, 0, 8, 8];
        let mut content = [7; 4];
        let mut size = [7; 2];
        check(CloseThemeData(NONE) as u32 == E_HANDLE, b"CloseThemeData of none: E_HANDLE");
        check(DrawThemeBackground(NONE, s.dc, 1, 1, &r, null()) as u32 == E_HANDLE && DrawThemeBackgroundEx(NONE, s.dc, 1, 1, &r, null()) as u32 == E_HANDLE && s.those(0).0 == 64,
              b"DrawThemeBackground and Ex likewise, and nothing is drawn");
        check(GetThemeBackgroundContentRect(NONE, s.dc, 1, 1, &r, &mut content) as u32 == E_HANDLE && content == [7; 4], b"GetThemeBackgroundContentRect likewise, and writes nothing");
        check(GetThemePartSize(NONE, s.dc, 1, 1, null(), 1, &mut size) as u32 == E_HANDLE && size == [7; 2], b"GetThemePartSize likewise");

        let mut info = [0u32; 73];
        check(DwmGetCompositionTimingInfo(NONE, null_mut()) as u32 == 0x8007_0057, b"DwmGetCompositionTimingInfo with nowhere to put it: E_INVALIDARG");
        info[0] = 296;
        check(DwmGetCompositionTimingInfo(NONE, info.as_mut_ptr() as _) as u32 == 0x8898_0090, b"  of the wrong size: MILERR_MISMATCHED_SIZE");
        info[0] = 292;
        check(DwmGetCompositionTimingInfo(BAD, info.as_mut_ptr() as _) as u32 == 0x8007_0057, b"  of one window: E_INVALIDARG");
        // With a compositor it succeeds, and without one says so.
        let r = DwmGetCompositionTimingInfo(NONE, info.as_mut_ptr() as _) as u32;
        check_val(r == 0 && info[1..].iter().any(|&v| v != 0) || r == 0x8026_3001 && info[1..].iter().all(|&v| v == 0),
                  b"  of the desktop: the times, or DWM_E_COMPOSITIONDISABLED and nothing", r as u64);
    }
}
