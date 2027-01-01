//! Windows that are seen through, and windows that own windows.
//!
//! Chromium's menus, tooltips and the list under its address bar are
//! windows with rounded corners and a shadow round them: each asks
//! Windows to blend it by the alpha of what it draws
//! (`DwmExtendFrameIntoClientArea` with margins of -1), and each is owned
//! by the browser window, which Windows keeps it above. On Muninn they
//! were black boxes, and the browser window came up over its own bubble.
//!
//! This puts up what is needed to see both, through `user32`, `gdi32` and
//! `dwmapi` as a Windows program does, over a background window whose
//! every pixel is known:
//!
//! - a window whose frame is extended over all of it, painted with
//!   pixels that carry their own alpha;
//! - a layered window given its picture by `UpdateLayeredWindow`, the
//!   same pixels;
//! - a layered window with one weight over all of it
//!   (`SetLayeredWindowAttributes`, LWA_ALPHA);
//! - a layered window with a colour that is not drawn (LWA_COLORKEY);
//! - a window and one it owns, the owned one shown first, as Chromium
//!   shows its bubble before its browser window, and a third that is
//!   nobody's, over a corner of the owner.
//!
//! The kernel's check (`the_glass` in kernel/src/main.rs) reads the
//! screen back and holds every pixel to what blending as Windows does
//! makes it, then types `1` and `2` for two more pictures and `q` to end:
//!
//! - `1`: the layered picture is given again at half weight, the keyed
//!   window is given a weight as well, and the owned window is brought
//!   to the front - its owner comes up under it, over the third window;
//! - `2`: the first window's frame is put back as it was, so it is solid
//!   again; the weighed window's weight is made nothing, so it is not
//!   seen and a press goes through it; and the owner is brought to the
//!   front - under what it owns.
//!
//! Before any of that, ten windows are shown and destroyed one after
//! another. A program has eight windows on the screen at a time, and had
//! eight in its whole life: the number of a destroyed window was never
//! another window's, and Chromium, to which every tooltip is a window,
//! was refused its ninth. The eight that follow are made only if a
//! window destroyed gives its number back.
//!
//! What the calls answer and the order `GetWindow` reports are checked
//! here and said by the exit code: 7 when every one was as Windows
//! answers, 40 after a line for each that was not. The places, sizes and
//! colours below are written down in the check too, on purpose: if the
//! two disagree the check fails.

#![no_std]
#![no_main]

use core::ffi::c_void;
use core::ptr::{null, null_mut};

type Handle = *mut c_void;

#[repr(C)]
struct Rect {
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
}

#[repr(C)]
struct WndClassA {
    style: u32,
    proc_: usize,
    extra_class: i32,
    extra_window: i32,
    instance: Handle,
    icon: Handle,
    cursor: Handle,
    background: Handle,
    menu_name: *const u8,
    class_name: *const u8,
}

#[repr(C)]
struct PaintStruct {
    hdc: Handle,
    erase: i32,
    paint: Rect,
    restore: i32,
    incremental: i32,
    reserved: [u8; 32],
}

#[repr(C)]
struct Msg {
    window: Handle,
    message: u32,
    wparam: usize,
    lparam: isize,
    time: u32,
    x: i32,
    y: i32,
    private: u32,
}

#[repr(C)]
struct BitmapInfoHeader {
    size: u32,
    width: i32,
    height: i32,
    planes: u16,
    bit_count: u16,
    compression: u32,
    image_size: u32,
    x_ppm: i32,
    y_ppm: i32,
    colours_used: u32,
    colours_important: u32,
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetStdHandle(which: u32) -> Handle;
    fn WriteConsoleA(handle: Handle, buffer: *const u8, to_write: u32, written: *mut u32, reserved: *mut c_void) -> i32;
    fn GetLastError() -> u32;
    fn SetLastError(code: u32);
    fn ExitProcess(code: u32) -> !;
}

#[link(name = "gdi32", kind = "raw-dylib")]
unsafe extern "system" {
    fn CreateDIBSection(dc: Handle, info: *const BitmapInfoHeader, usage: u32, bits: *mut *mut c_void, section: Handle, offset: u32) -> Handle;
    fn SetDIBitsToDevice(dc: Handle, dst_x: i32, dst_y: i32, w: u32, h: u32, src_x: i32, src_y: i32, start_scan: u32, scan_lines: u32, bits: *const c_void, info: *const BitmapInfoHeader, usage: u32) -> i32;
    fn CreateCompatibleDC(dc: Handle) -> Handle;
    fn SelectObject(dc: Handle, object: Handle) -> Handle;
    fn DeleteObject(object: Handle) -> i32;
    fn DeleteDC(dc: Handle) -> i32;
}

#[link(name = "user32", kind = "raw-dylib")]
unsafe extern "system" {
    fn RegisterClassA(class: *const WndClassA) -> u16;
    fn CreateWindowExA(extended: u32, class_name: *const u8, window_name: *const u8, style: u32, x: i32, y: i32, width: i32, height: i32, parent: Handle, menu: Handle, instance: Handle, param: *mut c_void) -> Handle;
    fn ShowWindow(window: Handle, how: i32) -> i32;
    fn DestroyWindow(window: Handle) -> i32;
    fn GetClientRect(window: Handle, into: *mut Rect) -> i32;
    fn BeginPaint(window: Handle, paint: *mut PaintStruct) -> Handle;
    fn EndPaint(window: Handle, paint: *const PaintStruct) -> i32;
    fn GetMessageA(msg: *mut Msg, window: Handle, first: u32, last: u32) -> i32;
    fn TranslateMessage(msg: *const Msg) -> i32;
    fn DispatchMessageA(msg: *const Msg) -> isize;
    fn DefWindowProcA(window: Handle, message: u32, wparam: usize, lparam: isize) -> isize;
    fn PostQuitMessage(code: i32);
    fn GetWindow(window: Handle, how: u32) -> Handle;
    fn GetActiveWindow() -> Handle;
    fn GetForegroundWindow() -> Handle;
    fn BringWindowToTop(window: Handle) -> i32;
    fn SetLayeredWindowAttributes(window: Handle, key: u32, alpha: u8, flags: u32) -> i32;
    fn GetLayeredWindowAttributes(window: Handle, key: *mut u32, alpha: *mut u8, flags: *mut u32) -> i32;
    fn UpdateLayeredWindow(window: Handle, screen: Handle, place: *const [i32; 2], size: *const [i32; 2], from: Handle, at: *const [i32; 2], key: u32, blend: *const u32, flags: u32) -> i32;
}

#[link(name = "dwmapi", kind = "raw-dylib")]
unsafe extern "system" {
    fn DwmIsCompositionEnabled(enabled: *mut i32) -> i32;
    fn DwmExtendFrameIntoClientArea(window: Handle, margins: *const [i32; 4]) -> i32;
}

const STD_OUTPUT_HANDLE: u32 = -11i32 as u32;
const WM_PAINT: u32 = 0x000F;
const WM_CHAR: u32 = 0x0102;
const WS_POPUP: u32 = 0x8000_0000;
const WS_EX_LAYERED: u32 = 0x0008_0000;
const SW_SHOWNOACTIVATE: i32 = 4;
const SW_SHOW: i32 = 5;
const GW_HWNDNEXT: u32 = 2;
const GW_OWNER: u32 = 4;
const LWA_COLORKEY: u32 = 1;
const LWA_ALPHA: u32 = 2;
const ULW_ALPHA: u32 = 2;
const E_INVALIDARG: i32 = 0x8007_0057u32 as i32;
const ERROR_INVALID_PARAMETER: u32 = 87;

/// Where each window is on the screen and its size: x, y, width, height.
/// The background, then what is laid over it.
const BACK: [i32; 4] = [320, 40, 400, 280];
const GLASS: [i32; 4] = [340, 60, 96, 64];
const PICTURE: [i32; 4] = [460, 60, 96, 64];
const WEIGHED: [i32; 4] = [580, 60, 96, 64];
const KEYED: [i32; 4] = [340, 150, 96, 64];
const OWNER: [i32; 4] = [340, 240, 160, 70];
const OWNED: [i32; 4] = [420, 250, 120, 40];
const OTHER: [i32; 4] = [330, 280, 60, 40];

/// The colour a layered window does not draw, as a COLORREF: red lowest.
const KEY: u32 = 0x00FF_00FF;
/// The weight over all of a window, of 255.
const HALF: u8 = 128;

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Back,
    /// Three columns: nothing, half solid, solid - colours already
    /// multiplied by their alpha.
    See,
    Weighed,
    Keyed,
    Owner,
    Owned,
    Other,
}

/// One pixel of a window's picture: blue, green, red, alpha.
fn colour(kind: Kind, x: usize, y: usize, w: usize, h: usize) -> [u8; 4] {
    match kind {
        Kind::Back => [(x * 255 / w) as u8, (y * 255 / h) as u8, 0x40, 0],
        Kind::See => match x * 3 / w {
            0 => [0, 0, 0, 0],
            1 => [0x20, 0x40, 0x60, 0x80],
            _ => [0x10, 0x90, 0xF0, 0xFF],
        },
        Kind::Weighed => [0xC0, 0x20, 0x60, 0],
        Kind::Keyed if x * 2 < w => [0xFF, 0x00, 0xFF, 0],
        Kind::Keyed => [0x30, 0xA0, 0x50, 0],
        Kind::Owner => [0x20, 0x20, 0xC0, 0],
        Kind::Owned => [0x20, 0xC0, 0x20, 0],
        Kind::Other => [0xC0, 0x40, 0x40, 0],
    }
}

/// The windows, in the order of `KINDS`; the picture window is the
/// second that is `See`.
static mut WINDOWS: [Handle; 8] = [null_mut(); 8];
const KINDS: [Kind; 8] = [Kind::Back, Kind::See, Kind::See, Kind::Weighed, Kind::Keyed,
                          Kind::Owner, Kind::Owned, Kind::Other];
const I_BACK: usize = 0;
const I_GLASS: usize = 1;
const I_PICTURE: usize = 2;
const I_WEIGHED: usize = 3;
const I_KEYED: usize = 4;
const I_OWNER: usize = 5;
const I_OWNED: usize = 6;
const I_OTHER: usize = 7;

/// Which answers were not Windows', a bit each.
static mut WRONG: u32 = 0;
static mut OUT: Handle = null_mut();

#[unsafe(no_mangle)]
pub unsafe extern "C" fn memset(dst: *mut u8, value: i32, n: usize) -> *mut u8 {
    unsafe {
        let mut i = 0;
        while i < n {
            dst.add(i).write_volatile(value as u8);
            i += 1;
        }
    }
    dst
}

fn say(text: &[u8]) {
    let mut written: u32 = 0;
    unsafe { WriteConsoleA(OUT, text.as_ptr(), text.len() as u32, &mut written, null_mut()) };
}

/// Notes an answer that was not the one Windows gives. Said at the end:
/// a line on the console moves it under the windows the check is reading.
fn hold(ok: bool, bit: u32) {
    if !ok {
        unsafe { WRONG |= 1 << bit };
    }
}

const ANSWERS: [&[u8]; 14] = [
    b"DwmIsCompositionEnabled: S_OK and TRUE",
    b"DwmExtendFrameIntoClientArea with margins of -1: S_OK",
    b"DwmExtendFrameIntoClientArea on no window: E_INVALIDARG",
    b"SetLayeredWindowAttributes with a weight, read back",
    b"SetLayeredWindowAttributes on a window that is not layered: ERROR_INVALID_PARAMETER",
    b"UpdateLayeredWindow with ULW_ALPHA",
    b"GetWindow(GW_OWNER) of the owned window is its owner",
    b"shown before its owner, the owned window is above it",
    b"brought to the front, the owned window has its owner under it and above the third",
    b"the owner brought to the front is the active window, under what it owns",
    b"DwmExtendFrameIntoClientArea with margins of nothing: S_OK",
    b"SetLayeredWindowAttributes with a key and a weight, read back",
    b"UpdateLayeredWindow again, at half weight",
    b"every window was made",
];

/// A picture of `kind`, `w` by `h`, in a bitmap of this program's own:
/// the bitmap and its pixels. Rows run bottom to top, as a bitmap's do.
unsafe fn picture(dc: Handle, kind: Kind, w: usize, h: usize, info: &mut BitmapInfoHeader) -> (Handle, *mut c_void) {
    unsafe {
        *info = BitmapInfoHeader {
            size: 40, width: w as i32, height: h as i32, planes: 1, bit_count: 32, compression: 0,
            image_size: 0, x_ppm: 0, y_ppm: 0, colours_used: 0, colours_important: 0,
        };
        let mut bits: *mut c_void = null_mut();
        let bitmap = CreateDIBSection(dc, info, 0, &mut bits, null_mut(), 0);
        if !bitmap.is_null() && !bits.is_null() {
            let pixels = bits as *mut u8;
            for y in 0..h {
                for x in 0..w {
                    let c = colour(kind, x, y, w, h);
                    let at = ((h - 1 - y) * w + x) * 4;
                    for (n, v) in c.iter().enumerate() {
                        pixels.add(at + n).write_volatile(*v);
                    }
                }
            }
        }
        (bitmap, bits)
    }
}

/// Gives the layered window its picture, at a weight over all of it.
unsafe fn give_picture(weight: u8) -> bool {
    unsafe {
        let window = WINDOWS[I_PICTURE];
        let (w, h) = (PICTURE[2] as usize, PICTURE[3] as usize);
        let dc = CreateCompatibleDC(null_mut());
        let mut info = core::mem::zeroed::<BitmapInfoHeader>();
        let (bitmap, bits) = picture(dc, Kind::See, w, h, &mut info);
        if dc.is_null() || bitmap.is_null() || bits.is_null() {
            return false;
        }
        let was = SelectObject(dc, bitmap);
        // A BLENDFUNCTION: AC_SRC_OVER, no flags, the weight, and
        // AC_SRC_ALPHA - the pixels have an alpha of their own.
        let blend: u32 = (weight as u32) << 16 | 1 << 24;
        let ok = UpdateLayeredWindow(window, null_mut(), null(), &[w as i32, h as i32], dc, &[0, 0], 0, &blend, ULW_ALPHA);
        SelectObject(dc, was);
        DeleteObject(bitmap);
        DeleteDC(dc);
        ok != 0
    }
}

/// Whether `a` is above `b` in the order user32 reports.
unsafe fn above(a: Handle, b: Handle) -> bool {
    unsafe {
        let mut at = a;
        for _ in 0..64 {
            at = GetWindow(at, GW_HWNDNEXT);
            if at.is_null() {
                return false;
            }
            if at == b {
                return true;
            }
        }
        false
    }
}

extern "win64" fn window_proc(window: Handle, message: u32, wparam: usize, lparam: isize) -> isize {
    unsafe {
        match message {
            WM_PAINT => {
                let mut paint = PaintStruct {
                    hdc: null_mut(), erase: 0, paint: Rect { left: 0, top: 0, right: 0, bottom: 0 },
                    restore: 0, incremental: 0, reserved: [0; 32],
                };
                let dc = BeginPaint(window, &mut paint);
                let which = (0..8).find(|&i| WINDOWS[i] == window);
                // The layered window with a picture is given it by
                // UpdateLayeredWindow and never painted.
                if let Some(i) = which.filter(|&i| i != I_PICTURE && !dc.is_null()) {
                    let mut rect = Rect { left: 0, top: 0, right: 0, bottom: 0 };
                    GetClientRect(window, &mut rect);
                    let (w, h) = (rect.right as usize, rect.bottom as usize);
                    let mut info = core::mem::zeroed::<BitmapInfoHeader>();
                    let (bitmap, bits) = picture(dc, KINDS[i], w, h, &mut info);
                    if !bitmap.is_null() && !bits.is_null() {
                        SetDIBitsToDevice(dc, 0, 0, w as u32, h as u32, 0, 0, 0, h as u32, bits, &info, 0);
                        DeleteObject(bitmap);
                    }
                }
                EndPaint(window, &paint);
                0
            }
            WM_CHAR => {
                match wparam as u8 {
                    b'1' => second(),
                    b'2' => third(),
                    b'q' | b'Q' => PostQuitMessage(0),
                    _ => {}
                }
                0
            }
            _ => DefWindowProcA(window, message, wparam, lparam),
        }
    }
}

/// The second picture: the layered picture at half weight, the keyed
/// window weighed as well, and the owned window brought to the front.
unsafe fn second() {
    unsafe {
        hold(give_picture(HALF), 12);
        let keyed = WINDOWS[I_KEYED];
        let (mut key, mut alpha, mut flags) = (0u32, 0u8, 0u32);
        let ok = SetLayeredWindowAttributes(keyed, KEY, HALF, LWA_COLORKEY | LWA_ALPHA) != 0
            && GetLayeredWindowAttributes(keyed, &mut key, &mut alpha, &mut flags) != 0;
        hold(ok && key == KEY && alpha == HALF && flags == LWA_COLORKEY | LWA_ALPHA, 11);
        BringWindowToTop(WINDOWS[I_OWNED]);
        hold(above(WINDOWS[I_OWNED], WINDOWS[I_OWNER]) && above(WINDOWS[I_OWNER], WINDOWS[I_OTHER]), 8);
    }
}

/// The third: the first window solid again, the weighed one weighed at
/// nothing, and the owner brought to the front.
unsafe fn third() {
    unsafe {
        hold(DwmExtendFrameIntoClientArea(WINDOWS[I_GLASS], &[0; 4]) == 0, 10);
        SetLayeredWindowAttributes(WINDOWS[I_WEIGHED], 0, 0, LWA_ALPHA);
        BringWindowToTop(WINDOWS[I_OWNER]);
        hold(above(WINDOWS[I_OWNED], WINDOWS[I_OWNER]) && GetActiveWindow() == WINDOWS[I_OWNER]
            && GetForegroundWindow() == WINDOWS[I_OWNER], 9);
    }
}

unsafe fn make(i: usize, at: [i32; 4], extended: u32, owner: Handle) {
    unsafe {
        WINDOWS[i] = CreateWindowExA(extended, b"MuninnGlassTest\0".as_ptr(), b"glass\0".as_ptr(), WS_POPUP,
                                     at[0], at[1], at[2], at[3], owner, null_mut(), null_mut(), null_mut());
        hold(!WINDOWS[i].is_null(), 13);
    }
}

#[unsafe(no_mangle)]
pub extern "win64" fn start() -> ! {
    unsafe {
        OUT = GetStdHandle(STD_OUTPUT_HANDLE);
        let class = WndClassA {
            style: 0, proc_: window_proc as *const () as usize, extra_class: 0, extra_window: 0, instance: null_mut(),
            icon: null_mut(), cursor: null_mut(), background: null_mut(), menu_name: null(),
            class_name: b"MuninnGlassTest\0".as_ptr(),
        };
        if RegisterClassA(&class) == 0 {
            say(b"  the class would not register\n");
            ExitProcess(41);
        }
        say(b"  windows that are seen through, and a window that owns one - q closes them\n");

        // Ten windows that come and go, each on the screen for a moment:
        // more than a program may have at once, one at a time.
        for _ in 0..10 {
            make(I_OTHER, OTHER, 0, null_mut());
            ShowWindow(WINDOWS[I_OTHER], SW_SHOWNOACTIVATE);
            DestroyWindow(WINDOWS[I_OTHER]);
        }
        make(I_BACK, BACK, 0, null_mut());
        make(I_GLASS, GLASS, 0, null_mut());
        make(I_PICTURE, PICTURE, WS_EX_LAYERED, null_mut());
        make(I_WEIGHED, WEIGHED, WS_EX_LAYERED, null_mut());
        make(I_KEYED, KEYED, WS_EX_LAYERED, null_mut());
        make(I_OWNER, OWNER, 0, null_mut());
        make(I_OWNED, OWNED, 0, WINDOWS[I_OWNER]);
        make(I_OTHER, OTHER, 0, null_mut());
        if WRONG != 0 {
            say(b"  a window could not be made\n");
            ExitProcess(42);
        }

        let mut enabled = 7i32;
        hold(DwmIsCompositionEnabled(&mut enabled) == 0 && enabled == 1, 0);
        hold(DwmExtendFrameIntoClientArea(WINDOWS[I_GLASS], &[-1; 4]) == 0, 1);
        hold(DwmExtendFrameIntoClientArea(0x1234_5678 as Handle, &[-1; 4]) == E_INVALIDARG, 2);
        let (mut key, mut alpha, mut flags) = (0u32, 0u8, 0u32);
        let ok = SetLayeredWindowAttributes(WINDOWS[I_WEIGHED], 0, HALF, LWA_ALPHA) != 0
            && GetLayeredWindowAttributes(WINDOWS[I_WEIGHED], &mut key, &mut alpha, &mut flags) != 0;
        hold(ok && alpha == HALF && flags == LWA_ALPHA, 3);
        SetLayeredWindowAttributes(WINDOWS[I_KEYED], KEY, 0, LWA_COLORKEY);
        SetLastError(0);
        hold(SetLayeredWindowAttributes(WINDOWS[I_BACK], 0, HALF, LWA_ALPHA) == 0
            && GetLastError() == ERROR_INVALID_PARAMETER, 4);
        hold(GetWindow(WINDOWS[I_OWNED], GW_OWNER) == WINDOWS[I_OWNER], 6);

        // The background first and in front; what is laid over it is
        // shown without taking the front from it.
        ShowWindow(WINDOWS[I_BACK], SW_SHOW);
        for i in [I_GLASS, I_PICTURE, I_WEIGHED, I_KEYED] {
            ShowWindow(WINDOWS[i], SW_SHOWNOACTIVATE);
        }
        hold(give_picture(255), 5);
        // The owned window before the window that owns it, each made the
        // window in front as it is shown: the order Chromium shows a
        // bubble and its browser window in. Then one that is nobody's,
        // over a corner of the owner.
        ShowWindow(WINDOWS[I_OWNED], SW_SHOW);
        ShowWindow(WINDOWS[I_OWNER], SW_SHOW);
        hold(above(WINDOWS[I_OWNED], WINDOWS[I_OWNER]), 7);
        ShowWindow(WINDOWS[I_OTHER], SW_SHOWNOACTIVATE);

        let mut msg = Msg { window: null_mut(), message: 0, wparam: 0, lparam: 0, time: 0, x: 0, y: 0, private: 0 };
        while GetMessageA(&mut msg, null_mut(), 0, 0) > 0 {
            TranslateMessage(&msg);
            DispatchMessageA(&msg);
        }

        if WRONG == 0 {
            ExitProcess(7);
        }
        for (bit, what) in ANSWERS.iter().enumerate() {
            if WRONG & 1 << bit != 0 {
                say(b"  not as Windows answers: ");
                say(what);
                say(b"\n");
            }
        }
        ExitProcess(40)
    }
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    unsafe { ExitProcess(101) }
}
