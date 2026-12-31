//! A window, with something in it.
//!
//! Registers a class, creates a window, draws a pattern into it and puts
//! it on the screen - through `user32.dll` and the real Windows calls,
//! not through anything of this system's own. If a Windows program can
//! get pixels onto this screen, this is how.
//!
//! The picture is drawn into a bitmap of the program's own with
//! `CreateDIBSection` and copied to the window with `SetDIBitsToDevice`,
//! which is how a program that renders its own frames does it - a game,
//! an emulator, a video player. The device context itself is a handle and
//! not an address, so there is no other way to the window's pixels.
//!
//! The pattern is not decorative. It is a gradient in two channels with
//! a known value at every pixel, plus a border and a solid block, so a
//! check can read the screen back and say whether what arrived is what
//! was drawn - rather than whether something was drawn.

#![no_std]
#![no_main]

use core::ffi::c_void;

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

#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetStdHandle(which: u32) -> Handle;
    fn WriteConsoleA(
        handle: Handle, buffer: *const u8, to_write: u32,
        written: *mut u32, reserved: *mut c_void,
    ) -> i32;
    fn ExitProcess(code: u32) -> !;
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

#[link(name = "gdi32", kind = "raw-dylib")]
unsafe extern "system" {
    fn CreateDIBSection(
        dc: Handle, info: *const BitmapInfoHeader, usage: u32,
        bits: *mut *mut c_void, section: Handle, offset: u32,
    ) -> Handle;
    fn SetDIBitsToDevice(
        dc: Handle, dst_x: i32, dst_y: i32, w: u32, h: u32,
        src_x: i32, src_y: i32, start_scan: u32, scan_lines: u32,
        bits: *const c_void, info: *const BitmapInfoHeader, usage: u32,
    ) -> i32;
    fn DeleteObject(object: Handle) -> i32;
    fn TextOutA(dc: Handle, x: i32, y: i32, text: *const u8, count: i32) -> i32;
    fn SetTextColor(dc: Handle, colour: u32) -> u32;
    fn SetBkMode(dc: Handle, mode: i32) -> i32;
    fn GetTextExtentPoint32A(dc: Handle, text: *const u8, count: i32, size: *mut i32) -> i32;
}

/// Where the caption goes. Below the pattern the check reads, so the two
/// do not argue: text drawn over the gradient would have to be predicted
/// pixel for pixel, and the font is the kernel's to change.
const CAPTION_Y: i32 = WINDOW_H - 20;
const CAPTION: &[u8] = b"Muninn";

#[link(name = "user32", kind = "raw-dylib")]
unsafe extern "system" {
    fn RegisterClassA(class: *const WndClassA) -> u16;
    fn CreateWindowExA(
        extended: u32, class_name: *const u8, window_name: *const u8, style: u32,
        x: i32, y: i32, width: i32, height: i32, parent: Handle, menu: Handle,
        instance: Handle, param: *mut c_void,
    ) -> Handle;
    fn ShowWindow(window: Handle, how: i32) -> i32;
    fn GetClientRect(window: Handle, into: *mut Rect) -> i32;
    fn BeginPaint(window: Handle, paint: *mut PaintStruct) -> Handle;
    fn EndPaint(window: Handle, paint: *const PaintStruct) -> i32;
    fn PeekMessageA(
        msg: *mut Msg, window: Handle, first: u32, last: u32, remove: u32,
    ) -> i32;
    fn TranslateMessage(msg: *const Msg) -> i32;
    fn DispatchMessageA(msg: *const Msg) -> isize;
    fn DefWindowProcA(window: Handle, message: u32, wparam: usize, lparam: isize) -> isize;
    fn PostQuitMessage(code: i32);
    fn SetWindowsHookExA(kind: i32, proc_: usize, module: Handle, thread: u32) -> Handle;
    fn CallNextHookEx(hook: Handle, code: i32, wparam: usize, lparam: isize) -> isize;
    fn UnhookWindowsHookEx(hook: Handle) -> i32;
}

const STD_OUTPUT_HANDLE: u32 = -11i32 as u32;
const WM_PAINT: u32 = 0x000F;
const WM_CHAR: u32 = 0x0102;
const WM_QUIT: u32 = 0x0012;
const SW_SHOW: i32 = 5;
const PM_REMOVE: u32 = 1;

/// Where the window goes, and how big. Fixed rather than asked for,
/// because the check reads the screen back at exactly these coordinates.
const WINDOW_X: i32 = 64;
const WINDOW_Y: i32 = 64;
const WINDOW_W: i32 = 256;
const WINDOW_H: i32 = 160;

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

fn say(handle: Handle, text: &[u8]) {
    let mut written: u32 = 0;
    unsafe {
        WriteConsoleA(handle, text.as_ptr(), text.len() as u32,
                      &mut written, core::ptr::null_mut());
    }
}

/// The colour of one pixel, as blue, green, red.
///
/// A gradient in two channels and a constant in the third, so every
/// pixel differs from its neighbours in a way a reader can predict - a
/// buffer copied with the wrong stride, or the wrong pixel order, comes
/// out visibly wrong rather than merely different.
fn colour(x: usize, y: usize, w: usize, h: usize) -> [u8; 4] {
    // The caption's rows are left black, so the text is the only thing
    // in them and the check can skip them without skipping anything the
    // bitmap was supposed to put there.
    if y as i32 >= CAPTION_Y {
        return [0, 0, 0, 0];
    }
    // A two-pixel border, which catches a blit that is off by a row.
    if x < 2 || y < 2 || x + 2 >= w || y + 2 >= h {
        return [0x20, 0xC0, 0xFF, 0];
    }
    // A solid block in the middle, whose single value is easy to assert.
    if x >= w / 4 && x < w * 3 / 4 && y >= h / 3 && y < h * 2 / 3 {
        return [0x11, 0x22, 0x33, 0];
    }
    [(x * 255 / w) as u8, (y * 255 / h) as u8, 0x80, 0]
}

// ---- a low-level keyboard hook -----------------------------------------
//
// Installed before the loop. The `q` that ends the program must reach it
// as the Q key going down and then up - KBDLLHOOKSTRUCT's vkCode 0x51,
// LLKHF_UP (0x80) only on the second - before WM_CHAR brings the
// character, and never marked LLKHF_INJECTED (0x10): it came from the
// keyboard (or the kernel standing in for one in a check), not from a
// program's SendInput. Anything else and the program says so by its exit
// code, 45.

const WH_KEYBOARD_LL: i32 = 13;
const VK_Q: u32 = 0x51;
const LLKHF_INJECTED: u32 = 0x10;
const LLKHF_UP: u32 = 0x80;

static mut HOOK: Handle = core::ptr::null_mut();
/// Bit 0: Q went down; bit 1: Q came up after that; bit 2: something was
/// marked injected or came in the wrong order; bit 3: WM_CHAR's q came
/// before the hook had seen Q go down and up.
static mut HOOK_SAW: u32 = 0;

extern "win64" fn keyboard_hook(code: i32, wparam: usize, lparam: isize) -> isize {
    unsafe {
        if code == 0 && lparam != 0 {
            let k = lparam as *const u32;
            let (vk, flags) = (k.read_unaligned(), k.add(2).read_unaligned());
            if flags & LLKHF_INJECTED != 0 {
                HOOK_SAW |= 4;
            }
            if vk == VK_Q {
                let up = flags & LLKHF_UP != 0;
                match (up, wparam) {
                    (false, 0x0100) => HOOK_SAW |= 1,
                    (true, 0x0101) if HOOK_SAW & 1 != 0 => HOOK_SAW |= 2,
                    _ => HOOK_SAW |= 4,
                }
            }
        }
        CallNextHookEx(HOOK, code, wparam, lparam)
    }
}

static mut PAINTED: bool = false;
/// How wide the caption came out, so the program can say whether the
/// text layout answered at all.
static mut TEXT_WIDTH: i32 = 0;

extern "win64" fn window_proc(
    window: Handle, message: u32, wparam: usize, lparam: isize,
) -> isize {
    unsafe {
        match message {
            WM_PAINT => {
                let mut paint = PaintStruct {
                    hdc: core::ptr::null_mut(), erase: 0,
                    paint: Rect { left: 0, top: 0, right: 0, bottom: 0 },
                    restore: 0, incremental: 0, reserved: [0; 32],
                };
                let dc = BeginPaint(window, &mut paint);
                if !dc.is_null() {
                    let mut rect = Rect { left: 0, top: 0, right: 0, bottom: 0 };
                    GetClientRect(window, &mut rect);
                    let w = rect.right as usize;
                    let h = rect.bottom as usize;

                    // Drawn into a bitmap of this program's own and then
                    // copied to the window, which is how a program that
                    // renders its own frames does it on Windows: the
                    // device context is a handle, not an address.
                    //
                    // The height is positive, which means the rows run
                    // bottom to top: row zero of the data is the *last*
                    // row of the picture. That is the format's default
                    // and the thing that catches everybody, so it is
                    // what this tests - a negative height is top-down
                    // and is the easier path.
                    let info = BitmapInfoHeader {
                        size: 40,
                        width: w as i32,
                        height: h as i32,
                        planes: 1,
                        bit_count: 32,
                        compression: 0,
                        image_size: 0,
                        x_ppm: 0,
                        y_ppm: 0,
                        colours_used: 0,
                        colours_important: 0,
                    };
                    let mut bits: *mut c_void = core::ptr::null_mut();
                    let bitmap = CreateDIBSection(dc, &info, 0, &mut bits,
                                                  core::ptr::null_mut(), 0);
                    if !bitmap.is_null() && !bits.is_null() {
                        let pixels = bits as *mut u8;
                        for y in 0..h {
                            for x in 0..w {
                                let c = colour(x, y, w, h);
                                // Row y of the picture goes in row
                                // h-1-y of the data, which is what a
                                // positive height means.
                                let at = ((h - 1 - y) * w + x) * 4;
                                pixels.add(at).write_volatile(c[0]);
                                pixels.add(at + 1).write_volatile(c[1]);
                                pixels.add(at + 2).write_volatile(c[2]);
                                pixels.add(at + 3).write_volatile(c[3]);
                            }
                        }
                        SetDIBitsToDevice(dc, 0, 0, w as u32, h as u32,
                                          0, 0, 0, h as u32,
                                          bits, &info, 0);
                        DeleteObject(bitmap);

                        // A caption, in the kernel's own font, drawn
                        // straight onto the window after the bitmap -
                        // which is the ordinary order: the picture, then
                        // the text over it.
                        let mut extent = [0i32; 2];
                        GetTextExtentPoint32A(dc, CAPTION.as_ptr(),
                                              CAPTION.len() as i32,
                                              extent.as_mut_ptr());
                        SetTextColor(dc, 0x00FF_FFFF);
                        SetBkMode(dc, 1); // TRANSPARENT
                        TextOutA(dc, (w as i32 - extent[0]) / 2, CAPTION_Y,
                                 CAPTION.as_ptr(), CAPTION.len() as i32);
                        TEXT_WIDTH = extent[0];
                        PAINTED = true;
                    }
                }
                EndPaint(window, &paint);
                0
            }
            WM_CHAR => {
                // `q` ends it, and nothing else does.
                //
                // Any key would be friendlier by hand and is not safe: a
                // character already waiting when this starts - and there
                // is usually one, left by whatever was typed before -
                // ends the program before anybody has looked at the
                // window. That happened, and read as the window never
                // being drawn.
                if wparam == b'q' as usize || wparam == b'Q' as usize {
                    if HOOK_SAW & 3 != 3 {
                        HOOK_SAW |= 8;
                    }
                    PostQuitMessage(0);
                }
                0
            }
            _ => DefWindowProcA(window, message, wparam, lparam),
        }
    }
}

#[unsafe(no_mangle)]
pub extern "win64" fn start() -> ! {
    let out = unsafe { GetStdHandle(STD_OUTPUT_HANDLE) };

    let class = WndClassA {
        style: 0,
        proc_: window_proc as usize,
        extra_class: 0,
        extra_window: 0,
        instance: core::ptr::null_mut(),
        icon: core::ptr::null_mut(),
        cursor: core::ptr::null_mut(),
        background: core::ptr::null_mut(),
        menu_name: core::ptr::null(),
        class_name: b"MuninnWindowTest\0".as_ptr(),
    };
    if unsafe { RegisterClassA(&class) } == 0 {
        say(out, b"  the class would not register\n");
        unsafe { ExitProcess(40) }
    }

    let window = unsafe {
        CreateWindowExA(0, b"MuninnWindowTest\0".as_ptr(), b"Muninn\0".as_ptr(),
                        0, WINDOW_X, WINDOW_Y, WINDOW_W, WINDOW_H,
                        core::ptr::null_mut(), core::ptr::null_mut(),
                        core::ptr::null_mut(), core::ptr::null_mut())
    };
    if window.is_null() {
        say(out, b"  no window\n");
        unsafe { ExitProcess(41) }
    }

    let mut rect = Rect { left: 0, top: 0, right: 0, bottom: 0 };
    unsafe { GetClientRect(window, &mut rect) };
    if rect.right != WINDOW_W || rect.bottom != WINDOW_H {
        say(out, b"  the window is not the size that was asked for\n");
        unsafe { ExitProcess(42) }
    }

    unsafe {
        HOOK = SetWindowsHookExA(WH_KEYBOARD_LL, keyboard_hook as usize, core::ptr::null_mut(), 0);
        if HOOK.is_null() {
            say(out, b"  the low-level keyboard hook would not install\n");
            ExitProcess(45);
        }
    }

    unsafe { ShowWindow(window, SW_SHOW) };
    // Printed after the window is up on purpose. The console and the
    // window share one screen; this line scrolls it, and the window
    // being drawn again afterwards is the whole of what a compositor
    // does here. Before there was one, this line moved the picture.
    say(out, b"  a window, and a pattern in it - press q to close it\n");

    // The message loop. Peeked rather than waited on, so the program
    // finishes on its own when run by a check and still answers a key
    // when run by hand.
    let mut rounds = 0u32;
    loop {
        let mut msg = Msg {
            window: core::ptr::null_mut(), message: 0, wparam: 0, lparam: 0,
            time: 0, x: 0, y: 0, private: 0,
        };
        if unsafe { PeekMessageA(&mut msg, core::ptr::null_mut(), 0, 0, PM_REMOVE) } != 0 {
            if msg.message == WM_QUIT {
                break;
            }
            // The key going down becomes the character it types, which
            // is what the window acts on.
            unsafe { TranslateMessage(&msg) };
            unsafe { DispatchMessageA(&msg) };
        }
        rounds += 1;
        // Waits for a key, which is what ends it - by hand or from a
        // check, which types one once it has read the screen.
        //
        // It has to still be running when the screen is read, and that
        // is not fussiness: the kernel says "a program finished" on the
        // console when this exits, the console and the window share one
        // screen with nothing composing them, and that one line scrolls
        // the window's pixels out from under whoever is looking. The
        // check cannot read after the exit, so the exit waits.
        //
        // The count is a safety net for a run with nobody to press
        // anything, not a timeout anyone should reach.
        if rounds > 200_000_000 {
            break;
        }
    }

    // Nothing is printed from here on, and that is not tidiness.
    //
    // The console and the window share one screen with nothing
    // composing them: a line of text scrolls the whole buffer, the
    // window's pixels move up with it, and what is on the glass is no
    // longer where the window is. Saying "painted and shown" after
    // painting moved the picture fifty-one rows before anything could
    // read it back.
    //
    // The exit code carries the answer instead, which is what a check
    // reads anyway.
    if !unsafe { PAINTED } {
        unsafe { ExitProcess(43) }
    }
    // The caption has to have had a width, or the text was never laid
    // out and whatever is on screen is not what this drew.
    if unsafe { TEXT_WIDTH } <= 0 {
        unsafe { ExitProcess(44) }
    }
    if unsafe { UnhookWindowsHookEx(HOOK) } == 0 || unsafe { HOOK_SAW } != 3 {
        unsafe { ExitProcess(45) }
    }
    unsafe { ExitProcess(7) }
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    unsafe { ExitProcess(101) }
}
