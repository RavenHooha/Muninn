//! The card draws a program's window directly, at the panel's rate.
//!
//! GPUTRI drew into the program's own memory and the processor copied
//! the picture into the window. Here the window's swapchain - two
//! images the desktop's compositor copies a pane from - is mapped into
//! the program's channel, and the card draws straight into them: a
//! clear and a triangle turning, every frame, with no copy by anyone but
//! the compositor's own. Each frame: acquire an image neither shown nor
//! being copied, draw it, present it with its fence (FIFO: every frame
//! shown, one a vblank). The present does not wait for its own copy, so
//! the next frame is drawn while the last is taken - which is what the
//! second image is for.
//!
//! Ten seconds, or `q`, or the close box; then the frame rate.
//! `GPUSPIN.EXE mailbox` presents in mailbox mode - the newest frame
//! wins and no present waits for the compositor - which says how fast
//! the program's own loop can go.
//! Exit codes: 0 ran; 3 no card or no desktop; 10s the setup; 20s a
//! frame.

#![no_std]
#![no_main]

extern crate alloc;

use core::ffi::c_void;
use nvpush::gpfifo::{draw, ClearTarget};
use nvpush::shaders;

type Handle = *mut c_void;

// ---- a heap, for the stream builders ----------------------------------

struct Bump;
const HEAP_BYTES: usize = 64 * 1024;
static mut HEAP: [u8; HEAP_BYTES] = [0; HEAP_BYTES];
static mut USED: usize = 0;

unsafe impl core::alloc::GlobalAlloc for Bump {
    unsafe fn alloc(&self, layout: core::alloc::Layout) -> *mut u8 {
        unsafe {
            let at = (USED + layout.align() - 1) & !(layout.align() - 1);
            if at + layout.size() > HEAP_BYTES {
                return core::ptr::null_mut();
            }
            USED = at + layout.size();
            (&raw mut HEAP as *mut u8).add(at)
        }
    }
    unsafe fn dealloc(&self, _: *mut u8, _: core::alloc::Layout) {}
}

#[global_allocator]
static ALLOCATOR: Bump = Bump;

// ---- the system ---------------------------------------------------------

#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetStdHandle(which: u32) -> Handle;
    fn WriteConsoleA(handle: Handle, buffer: *const u8, to_write: u32,
                     written: *mut u32, reserved: *mut c_void) -> i32;
    fn GetTickCount() -> u32;
    fn GetCommandLineA() -> *const u8;
    fn ExitProcess(code: u32) -> !;
}

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn muninn_gpu(what: u64, a: u64, b: u64) -> u64;
}

#[repr(C)]
struct WndClassA {
    style: u32, proc_: usize, extra_class: i32, extra_window: i32,
    instance: Handle, icon: Handle, cursor: Handle, background: Handle,
    menu_name: *const u8, class_name: *const u8,
}

#[repr(C)]
struct Msg {
    window: Handle, message: u32, wparam: usize, lparam: isize,
    time: u32, x: i32, y: i32, private: u32,
}

#[link(name = "user32", kind = "raw-dylib")]
unsafe extern "system" {
    fn RegisterClassA(class: *const WndClassA) -> u16;
    fn CreateWindowExA(extended: u32, class_name: *const u8, window_name: *const u8,
                       style: u32, x: i32, y: i32, width: i32, height: i32,
                       parent: Handle, menu: Handle, instance: Handle,
                       param: *mut c_void) -> Handle;
    fn ShowWindow(window: Handle, how: i32) -> i32;
    fn PeekMessageA(msg: *mut Msg, window: Handle, first: u32, last: u32, remove: u32) -> i32;
    fn TranslateMessage(msg: *const Msg) -> i32;
    fn DispatchMessageA(msg: *const Msg) -> isize;
    fn DefWindowProcA(window: Handle, message: u32, wparam: usize, lparam: isize) -> isize;
    fn PostQuitMessage(code: i32);
    fn muninn_glass(window: Handle) -> u64;
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn memset(dst: *mut c_void, value: i32, n: usize) -> *mut c_void {
    let d = dst as *mut u8;
    unsafe {
        for i in 0..n {
            d.add(i).write_volatile(value as u8);
        }
    }
    dst
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn memcpy(dst: *mut c_void, src: *const c_void, n: usize) -> *mut c_void {
    let (d, s) = (dst as *mut u8, src as *const u8);
    unsafe {
        for i in 0..n {
            d.add(i).write_volatile(s.add(i).read_volatile());
        }
    }
    dst
}

/// The C runtime's word that floating point is in use; there is none.
#[unsafe(no_mangle)]
pub static _fltused: i32 = 0;

const REFUSED: u64 = u64::MAX;
const OPEN: u64 = 0;
const MEMORY: u64 = 1;
const SUBMIT: u64 = 3;
const CLOSE: u64 = 5;
const INFO: u64 = 6;
const MAP_WINDOW: u64 = 7;
const ACQUIRE: u64 = 8;
const PRESENT: u64 = 9;

fn say(text: &[u8]) {
    let mut written = 0u32;
    unsafe {
        WriteConsoleA(GetStdHandle(-11i32 as u32), text.as_ptr(), text.len() as u32,
                      &mut written, core::ptr::null_mut());
    }
}

fn number(mut v: u64) {
    let mut b = [0u8; 20];
    let mut n = b.len();
    loop {
        n -= 1;
        b[n] = b'0' + (v % 10) as u8;
        v /= 10;
        if v == 0 {
            break;
        }
    }
    say(&b[n..]);
}

fn fail(code: u32, what: &[u8]) -> ! {
    say(b"  WRONG: ");
    say(what);
    say(b"\n");
    unsafe { muninn_gpu(CLOSE, 0, 0) };
    unsafe { ExitProcess(code) }
}

fn memory(bytes: u64) -> (u64, u64) {
    let mut out = [0u64; 2];
    if unsafe { muninn_gpu(MEMORY, bytes, out.as_mut_ptr() as u64) } == REFUSED {
        fail(11, b"no memory for the card");
    }
    (out[0], out[1])
}

fn put(at: u64, words: &[u32]) {
    for (i, w) in words.iter().enumerate() {
        unsafe { core::ptr::write_volatile((at as *mut u32).add(i), *w) };
    }
}

/// Sine, without a library: the argument brought into [-pi, pi], then
/// the series to the ninth power - far closer than a pixel needs.
fn sin(x: f32) -> f32 {
    const PI: f32 = core::f32::consts::PI;
    // Whole turns taken off with an integer cast: `%` on a float is a
    // call to the C library's fmodf, and there is no C library.
    let turns = (x / (2.0 * PI)) as i64 as f32;
    let mut x = x - turns * 2.0 * PI;
    if x > PI {
        x -= 2.0 * PI;
    } else if x < -PI {
        x += 2.0 * PI;
    }
    let x2 = x * x;
    x * (1.0 - x2 / 6.0 * (1.0 - x2 / 20.0 * (1.0 - x2 / 42.0 * (1.0 - x2 / 72.0))))
}

fn cos(x: f32) -> f32 {
    sin(x + core::f32::consts::FRAC_PI_2)
}

const WIDTH: i32 = 640;
const HEIGHT: i32 = 480;
/// Each image's own vertices, `VERTEX_STRIDE` apart: a present returns
/// before the card has drawn its frame, so the next frame's triangle
/// must not be written over the one still being drawn.
const VERTICES_AT: u64 = 0x1200;
const VERTEX_STRIDE: u64 = 0x40;
const ZERO_AT: u64 = 0x1300;
const SEMAPHORE_AT: u64 = 0x1400;
const CLEAR_SEMAPHORE_AT: u64 = 0x1440;
/// Each image's stream in the work pages, before the vertices.
const STREAM_BYTES: u64 = 0x600;
/// The most images a swapchain has.
const IMAGES_MOST: u64 = 3;

const WM_DESTROY: u32 = 0x0002;
const WM_CHAR: u32 = 0x0102;
const WM_QUIT: u32 = 0x0012;

extern "win64" fn window_proc(window: Handle, message: u32, wparam: usize, lparam: isize) -> isize {
    unsafe {
        match message {
            WM_CHAR if wparam == b'q' as usize || wparam == b'Q' as usize => {
                PostQuitMessage(0);
                0
            }
            WM_DESTROY => {
                PostQuitMessage(0);
                0
            }
            _ => DefWindowProcA(window, message, wparam, lparam),
        }
    }
}

/// Everything waiting, dispatched; false once the program is told to end.
fn pump() -> bool {
    loop {
        let mut msg = Msg {
            window: core::ptr::null_mut(), message: 0, wparam: 0, lparam: 0,
            time: 0, x: 0, y: 0, private: 0,
        };
        if unsafe { PeekMessageA(&mut msg, core::ptr::null_mut(), 0, 0, 1) } == 0 {
            return true;
        }
        if msg.message == WM_QUIT {
            return false;
        }
        // A key becomes the character `q` only when it is translated, as on Windows.
        unsafe { TranslateMessage(&msg) };
        unsafe { DispatchMessageA(&msg) };
    }
}

#[unsafe(no_mangle)]
pub extern "win64" fn start() -> ! {
    say(b"gpuspin: the card draws a window directly\n");
    if unsafe { muninn_gpu(OPEN, 0, 0) } == REFUSED {
        say(b"  no channel - there is no card to use here.\n");
        unsafe { ExitProcess(3) }
    }
    let mut ids = [0u32; 2];
    if unsafe { muninn_gpu(INFO, ids.as_mut_ptr() as u64, 0) } == REFUSED {
        fail(10, b"the channel has no 3D engine to name");
    }

    let class = WndClassA {
        style: 0, proc_: window_proc as *const () as usize, extra_class: 0, extra_window: 0,
        instance: core::ptr::null_mut(), icon: core::ptr::null_mut(),
        cursor: core::ptr::null_mut(), background: core::ptr::null_mut(),
        menu_name: core::ptr::null(), class_name: b"MuninnGpuSpin\0".as_ptr(),
    };
    let window = unsafe {
        RegisterClassA(&class);
        CreateWindowExA(0, b"MuninnGpuSpin\0".as_ptr(), b"drawn by the card\0".as_ptr(),
                        0, 160, 120, WIDTH, HEIGHT, core::ptr::null_mut(),
                        core::ptr::null_mut(), core::ptr::null_mut(), core::ptr::null_mut())
    };
    if window.is_null() {
        fail(12, b"no window");
    }
    unsafe { ShowWindow(window, 5) };
    pump();
    // The kernel's own number for the window.
    let handle = unsafe { muninn_glass(window) } as usize;

    // The window's swapchain, into the channel: image 0's address,
    // pitch, size, how many images and how far apart.
    let mut surface = [0u32; 8];
    if unsafe { muninn_gpu(MAP_WINDOW, handle as u64, surface.as_mut_ptr() as u64) } == REFUSED {
        say(b"  the window has no surface to draw into - no desktop here.\n");
        unsafe { muninn_gpu(CLOSE, 0, 0) };
        unsafe { ExitProcess(3) }
    }
    let image0 = surface[0] as u64 | (surface[1] as u64) << 32;
    let (pitch, w, h, images) = (surface[2], surface[3], surface[4], surface[5]);
    let image_stride = surface[6] as u64 | (surface[7] as u64) << 32;
    say(b"  the window's swapchain is in the channel: ");
    number(images as u64);
    say(b" image(s) of ");
    number(w as u64);
    say(b"x");
    number(h as u64);
    say(b", pitch ");
    number(pitch as u64);
    say(b"\n");

    let work = memory(8192);
    let code = memory(4096);
    let copy = |at: u64, bytes: &[u8]| {
        for (i, b) in bytes.iter().enumerate() {
            unsafe { core::ptr::write_volatile((at as *mut u8).add(i), *b) };
        }
    };
    copy(code.0, shaders::VERTEX);
    copy(code.0 + 0x100, shaders::FRAGMENT);
    for i in 0..16 {
        put(work.0 + ZERO_AT + i * 4, &[0]);
    }

    // The streams, built once per image: only the vertices change
    // between frames. A dark slate, then the triangle, its semaphore
    // last; image j's stream at j * 0x600.
    let one = 1.0f32.to_bits();
    let slate = [0.08f32.to_bits(), 0.10f32.to_bits(), 0.14f32.to_bits(), one];
    let mut words = 0usize;
    for j in 0..images.min(IMAGES_MOST as u32) as u64 {
        let target = ClearTarget { va: image0 + j * image_stride, pitch, height: h };
        let clear = nvpush::gpfifo::gr_clear(ids[0], &target, (0, 0, w, h), slate,
                                             work.1 + CLEAR_SEMAPHORE_AT, 0x5c1e_0001);
        let triangle = draw::stream(&draw::Triangle {
            class_engine: ids[0],
            target,
            width: w,
            height: h,
            zero_va: work.1 + ZERO_AT,
            vertex_buffer_va: work.1 + VERTICES_AT + j * VERTEX_STRIDE,
            vertex_bytes: 36,
            vs_va: code.1,
            vs_registers: shaders::VERTEX_REGISTERS,
            vs_prefetch: shaders::prefetch(shaders::VERTEX.len()),
            fs_va: code.1 + 0x100,
            fs_registers: shaders::FRAGMENT_REGISTERS,
            fs_prefetch: shaders::prefetch(shaders::FRAGMENT.len()),
            semaphore_va: work.1 + SEMAPHORE_AT,
            payload: 0x5917_0001,
        });
        words = clear.len() + triangle.len();
        if words * 4 > STREAM_BYTES as usize {
            fail(13, b"a frame's stream does not fit its slot");
        }
        put(work.0 + j * STREAM_BYTES, &clear);
        put(work.0 + j * STREAM_BYTES + clear.len() as u64 * 4, &triangle);
    }

    // `mailbox` anywhere on the command line.
    let mailbox = unsafe {
        let line = GetCommandLineA();
        let mut n = 0;
        while n < 512 && *line.add(n) != 0 {
            n += 1;
        }
        core::slice::from_raw_parts(line, n).windows(7).any(|w| w == b"mailbox")
    };
    let mode: u64 = if mailbox { 0x100 } else { 0 };
    say(if mailbox { b"  mailbox: the newest frame wins\n" as &[u8] }
        else { b"  FIFO: every frame shown, one a vblank\n" });
    say(b"  drawing for ten seconds - q or the close box ends it sooner\n");
    let began = unsafe { GetTickCount() };
    let aspect = h as f32 / w as f32;
    let mut frames = 0u64;
    let mut late = 0u64;
    loop {
        let ms = unsafe { GetTickCount() }.wrapping_sub(began);
        if ms > 10_000 || !pump() {
            break;
        }
        // An image to draw: neither shown nor being copied.
        let image = unsafe { muninn_gpu(ACQUIRE, handle as u64, 200) };
        if image == REFUSED {
            fail(23, b"no image came free");
        }
        // A triangle about the centre, turning once every four seconds.
        let angle = ms as f32 * (2.0 * core::f32::consts::PI / 4000.0);
        let mut v = [0.0f32; 9];
        for corner in 0..3 {
            let a = angle + corner as f32 * (2.0 * core::f32::consts::PI / 3.0);
            v[corner * 3] = 0.7 * cos(a) * aspect;
            v[corner * 3 + 1] = 0.7 * sin(a);
        }
        for (i, f) in v.iter().enumerate() {
            put(work.0 + VERTICES_AT + image * VERTEX_STRIDE + i as u64 * 4, &[f.to_bits()]);
        }
        let fence = unsafe { muninn_gpu(SUBMIT, work.1 + image * STREAM_BYTES, words as u64) };
        if fence == REFUSED {
            fail(21, b"a frame would not submit");
        }
        // FIFO: shown in order, one a vblank. The kernel makes this the
        // front once its fence passes and the last frame has been
        // copied, and returns at once - waiting only for the present
        // before this one to be shown.
        if unsafe { muninn_gpu(PRESENT, handle as u64, (fence << 32) | mode | image) } == REFUSED {
            late += 1;
            if late > 10 {
                fail(22, b"the compositor stopped taking frames");
            }
            continue;
        }
        frames += 1;
    }
    let ms = unsafe { GetTickCount() }.wrapping_sub(began).max(1) as u64;
    say(b"  ");
    number(frames);
    say(b" frames in ");
    number(ms);
    say(b" ms - ");
    number(frames * 1000 / ms);
    say(b" a second, drawn by the card straight into the window\n");
    unsafe { muninn_gpu(CLOSE, 0, 0) };
    unsafe { ExitProcess(0) }
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    unsafe { ExitProcess(101) }
}
