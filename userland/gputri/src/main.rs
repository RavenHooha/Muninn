//! A program draws with the graphics card.
//!
//! The boot's triangle, from a program: its own channel with the 3D
//! engine on it, its own memory for the shaders, the vertices and the
//! picture, and the same method streams the kernel's desktop uses
//! (`nvpush`, one crate for both). The card clears the picture green,
//! draws a red triangle into it, and the program reads the pixels back
//! with its own eyes before showing them in a window.
//!
//! Two things happen here that the boot never did: the card renders
//! into system memory - every target before was the card's own - and
//! runs shader code from it. A fault in either is named by the kernel's
//! log (the channel's fault record: the address and its kind).
//!
//! Exit codes: 0 drawn and right; 3 no card; 10s the setup; 20s the
//! clear; 30s the triangle.

#![no_std]
#![no_main]

extern crate alloc;

use core::ffi::c_void;
use nvpush::gpfifo::{draw, ClearTarget};
use nvpush::shaders;

type Handle = *mut c_void;

// ---- a heap, for the stream builders ----------------------------------

/// The streams are built in a `Vec`; a few kilobytes is all they need,
/// and this program frees nothing it does not exit with.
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
    fn ExitProcess(code: u32) -> !;
}

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn muninn_gpu(what: u64, a: u64, b: u64) -> u64;
}

#[repr(C)]
struct Rect { left: i32, top: i32, right: i32, bottom: i32 }

#[repr(C)]
struct WndClassA {
    style: u32, proc_: usize, extra_class: i32, extra_window: i32,
    instance: Handle, icon: Handle, cursor: Handle, background: Handle,
    menu_name: *const u8, class_name: *const u8,
}

#[repr(C)]
struct PaintStruct {
    hdc: Handle, erase: i32, paint: Rect, restore: i32, incremental: i32,
    reserved: [u8; 32],
}

#[repr(C)]
struct Msg {
    window: Handle, message: u32, wparam: usize, lparam: isize,
    time: u32, x: i32, y: i32, private: u32,
}

#[repr(C)]
struct BitmapInfoHeader {
    size: u32, width: i32, height: i32, planes: u16, bit_count: u16,
    compression: u32, image_size: u32, x_ppm: i32, y_ppm: i32,
    colours_used: u32, colours_important: u32,
}

#[link(name = "user32", kind = "raw-dylib")]
unsafe extern "system" {
    fn RegisterClassA(class: *const WndClassA) -> u16;
    fn CreateWindowExA(extended: u32, class_name: *const u8, window_name: *const u8,
                       style: u32, x: i32, y: i32, width: i32, height: i32,
                       parent: Handle, menu: Handle, instance: Handle,
                       param: *mut c_void) -> Handle;
    fn ShowWindow(window: Handle, how: i32) -> i32;
    fn BeginPaint(window: Handle, paint: *mut PaintStruct) -> Handle;
    fn EndPaint(window: Handle, paint: *const PaintStruct) -> i32;
    fn PeekMessageA(msg: *mut Msg, window: Handle, first: u32, last: u32, remove: u32) -> i32;
    fn TranslateMessage(msg: *const Msg) -> i32;
    fn DispatchMessageA(msg: *const Msg) -> isize;
    fn DefWindowProcA(window: Handle, message: u32, wparam: usize, lparam: isize) -> isize;
    fn PostQuitMessage(code: i32);
}

#[link(name = "gdi32", kind = "raw-dylib")]
unsafe extern "system" {
    fn SetDIBitsToDevice(dc: Handle, dst_x: i32, dst_y: i32, w: u32, h: u32,
                         src_x: i32, src_y: i32, start_scan: u32, scan_lines: u32,
                         bits: *const c_void, info: *const BitmapInfoHeader,
                         usage: u32) -> i32;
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

/// The C runtime's word that floating point is in use, which the linker
/// asks for the moment a float appears; there is no C runtime here.
#[unsafe(no_mangle)]
pub static _fltused: i32 = 0;

const REFUSED: u64 = u64::MAX;
const OPEN: u64 = 0;
const MEMORY: u64 = 1;
const SUBMIT: u64 = 3;
const WAIT: u64 = 4;
const CLOSE: u64 = 5;
const INFO: u64 = 6;

fn say(text: &[u8]) {
    let mut written = 0u32;
    unsafe {
        WriteConsoleA(GetStdHandle(-11i32 as u32), text.as_ptr(), text.len() as u32,
                      &mut written, core::ptr::null_mut());
    }
}

fn hex(v: u64) {
    let mut b = [0u8; 18];
    b[0] = b'0';
    b[1] = b'x';
    let mut n = 0;
    let mut started = false;
    for i in (0..16).rev() {
        let d = ((v >> (i * 4)) & 0xf) as u8;
        if d != 0 || started || i == 0 {
            started = true;
            b[2 + n] = if d < 10 { b'0' + d } else { b'a' + d - 10 };
            n += 1;
        }
    }
    say(&b[..2 + n]);
}

fn fail(code: u32, what: &[u8]) -> ! {
    say(b"  WRONG: ");
    say(what);
    say(b"\n");
    unsafe { ExitProcess(code) }
}

/// Memory both sides see: (program address, card address).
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

fn read(at: u64) -> u32 {
    unsafe { core::ptr::read_volatile(at as *const u32) }
}

/// Words into the work page, submitted, waited for; then the stream's
/// own end-of-pipe semaphore must say `payload`.
fn run(work: (u64, u64), words: &[u32], semaphore: u64, payload: u32) -> bool {
    put(work.0, words);
    put(work.0 + semaphore, &[0]);
    let fence = unsafe { muninn_gpu(SUBMIT, work.1, words.len() as u64) };
    if fence == REFUSED || unsafe { muninn_gpu(WAIT, fence, 3000) } == REFUSED {
        return false;
    }
    read(work.0 + semaphore) == payload
}

const SIZE: u32 = 256;
const PITCH: u32 = SIZE * 4;
const GREEN: u32 = 0xff00_ff00;
const RED: u32 = 0xffff_0000;
const SENTINEL: u32 = 0xa5a5_a5a5;

/// The work page: the pushbuffer at its start, then the rest.
const VERTICES_AT: u64 = 0xc00;
const ZERO_AT: u64 = 0xd00;
const SEMAPHORE_AT: u64 = 0xe00;

static mut PICTURE: u64 = 0;

fn draw_with_the_card() -> u64 {
    if unsafe { muninn_gpu(OPEN, 0, 0) } == REFUSED {
        say(b"  no channel - there is no card to use here.\n");
        unsafe { ExitProcess(3) }
    }
    let mut ids = [0u32; 2];
    if unsafe { muninn_gpu(INFO, ids.as_mut_ptr() as u64, 0) } == REFUSED {
        fail(10, b"the channel has no 3D engine to name");
    }
    say(b"  a channel with the 3D engine: SET_OBJECT ");
    hex(ids[0] as u64);
    say(b"\n");

    // Pushbuffers, vertices, the substitute's zeros, the semaphore.
    let work = memory(4096);
    // The two shaders, each a header then its code, 256 bytes apart.
    let code = memory(4096);
    // The picture: 256 by 256, four bytes a pixel, pitch-linear.
    let picture = memory((PITCH * SIZE) as u64);
    unsafe { PICTURE = picture.0 };

    let copy = |at: u64, bytes: &[u8]| {
        for (i, b) in bytes.iter().enumerate() {
            unsafe { core::ptr::write_volatile((at as *mut u8).add(i), *b) };
        }
    };
    copy(code.0, shaders::VERTEX);
    copy(code.0 + 0x100, shaders::FRAGMENT);
    // Three corners, in clip space.
    let v = [-0.8f32, 0.8, 0.0, 0.8, 0.8, 0.0, 0.0, -0.8, 0.0];
    for (i, f) in v.iter().enumerate() {
        put(work.0 + VERTICES_AT + i as u64 * 4, &[f.to_bits()]);
    }
    for i in 0..16 {
        put(work.0 + ZERO_AT + i * 4, &[0]);
    }
    // Something no draw writes, so a target the card never touched
    // cannot pass for one it cleared.
    for i in 0..(SIZE * SIZE) as u64 {
        put(picture.0 + i * 4, &[SENTINEL]);
    }

    let target = ClearTarget { va: picture.1, pitch: PITCH, height: SIZE };

    // The clear: green over the whole picture.
    let one = 1.0f32.to_bits();
    let clear = nvpush::gpfifo::gr_clear(ids[0], &target, (0, 0, SIZE, SIZE),
                                         [0, one, 0, one], work.1 + SEMAPHORE_AT,
                                         0xc1ea_0001);
    if !run(work, &clear, SEMAPHORE_AT, 0xc1ea_0001) {
        fail(21, b"the clear did not finish");
    }
    let corner = read(picture.0);
    say(b"  cleared: the first pixel reads ");
    hex(corner as u64);
    say(b"\n");
    if corner != GREEN {
        fail(22, b"the clear did not land in system memory");
    }

    // The triangle.
    let words = draw::stream(&draw::Triangle {
        class_engine: ids[0],
        target,
        width: SIZE,
        height: SIZE,
        zero_va: work.1 + ZERO_AT,
        vertex_buffer_va: work.1 + VERTICES_AT,
        vertex_bytes: 36,
        vs_va: code.1,
        vs_registers: shaders::VERTEX_REGISTERS,
        vs_prefetch: shaders::prefetch(shaders::VERTEX.len()),
        fs_va: code.1 + 0x100,
        fs_registers: shaders::FRAGMENT_REGISTERS,
        fs_prefetch: shaders::prefetch(shaders::FRAGMENT.len()),
        semaphore_va: work.1 + SEMAPHORE_AT,
        payload: 0xd4a3_0001,
    });
    if words.len() * 4 > 0xc00 {
        fail(12, b"the triangle's stream does not fit before the vertices");
    }
    if !run(work, &words, SEMAPHORE_AT, 0xd4a3_0001) {
        fail(31, b"the triangle did not finish");
    }
    let at = |x: u32, y: u32| read(picture.0 + (y * PITCH + x * 4) as u64);
    let centre = at(SIZE / 2, SIZE / 2);
    let corners = [at(8, 8), at(SIZE - 9, 8), at(8, SIZE - 9), at(SIZE - 9, SIZE - 9)];
    say(b"  drawn: the centre reads ");
    hex(centre as u64);
    say(b", the corners ");
    for c in corners {
        hex(c as u64);
        say(b" ");
    }
    say(b"\n");
    if centre != RED {
        fail(32, b"the triangle is not in the middle of the picture");
    }
    if corners.iter().any(|c| *c != GREEN) {
        fail(33, b"the triangle went outside its edges");
    }
    picture.0
}

// ---- showing it ---------------------------------------------------------

const WM_PAINT: u32 = 0x000F;
const WM_DESTROY: u32 = 0x0002;
const WM_CHAR: u32 = 0x0102;
const WM_QUIT: u32 = 0x0012;

extern "win64" fn window_proc(window: Handle, message: u32, wparam: usize, lparam: isize) -> isize {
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
                    // Top-down (negative height): the card's rows are in
                    // picture order already.
                    let info = BitmapInfoHeader {
                        size: 40, width: SIZE as i32, height: -(SIZE as i32), planes: 1,
                        bit_count: 32, compression: 0, image_size: 0, x_ppm: 0, y_ppm: 0,
                        colours_used: 0, colours_important: 0,
                    };
                    SetDIBitsToDevice(dc, 0, 0, SIZE, SIZE, 0, 0, 0, SIZE,
                                      PICTURE as *const c_void, &info, 0);
                }
                EndPaint(window, &paint);
                0
            }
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

#[unsafe(no_mangle)]
pub extern "win64" fn start() -> ! {
    say(b"gputri: a program draws with the card\n");
    draw_with_the_card();
    say(b"  a red triangle on green, drawn by the card into this program's memory\n");

    let class = WndClassA {
        style: 0, proc_: window_proc as *const () as usize, extra_class: 0, extra_window: 0,
        instance: core::ptr::null_mut(), icon: core::ptr::null_mut(),
        cursor: core::ptr::null_mut(), background: core::ptr::null_mut(),
        menu_name: core::ptr::null(), class_name: b"MuninnGpuTri\0".as_ptr(),
    };
    let window = unsafe {
        RegisterClassA(&class);
        CreateWindowExA(0, b"MuninnGpuTri\0".as_ptr(), b"drawn by the card\0".as_ptr(),
                        0, 96, 96, SIZE as i32, SIZE as i32, core::ptr::null_mut(),
                        core::ptr::null_mut(), core::ptr::null_mut(), core::ptr::null_mut())
    };
    if !window.is_null() {
        unsafe { ShowWindow(window, 5) };
        say(b"  shown in a window for thirty seconds - q or the close box ends it sooner\n");
        let began = unsafe { GetTickCount() };
        loop {
            let mut msg = Msg {
                window: core::ptr::null_mut(), message: 0, wparam: 0, lparam: 0,
                time: 0, x: 0, y: 0, private: 0,
            };
            if unsafe { PeekMessageA(&mut msg, core::ptr::null_mut(), 0, 0, 1) } != 0 {
                if msg.message == WM_QUIT {
                    break;
                }
                // A key becomes the character `q` only when it is translated, as on Windows.
                unsafe { TranslateMessage(&msg) };
                unsafe { DispatchMessageA(&msg) };
            }
            if unsafe { GetTickCount() }.wrapping_sub(began) > 30_000 {
                break;
            }
        }
    }
    unsafe { muninn_gpu(CLOSE, 0, 0) };
    unsafe { ExitProcess(0) }
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    unsafe { ExitProcess(101) }
}
