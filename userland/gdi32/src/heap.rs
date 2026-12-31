//! What a library with no C runtime under it has to bring: a heap, a lock,
//! the copies the compiler calls for, and the little arithmetic `core`
//! leaves out.

use crate::object::Handle;
use core::ffi::c_void;

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn GetProcessHeap() -> Handle;
    fn HeapAlloc(heap: Handle, flags: u32, n: usize) -> *mut c_void;
    fn HeapReAlloc(heap: Handle, flags: u32, p: *mut u8, n: usize) -> *mut u8;
    fn HeapFree(heap: Handle, flags: u32, p: *mut c_void) -> i32;
}

struct Heap;

unsafe impl core::alloc::GlobalAlloc for Heap {
    // The heap gives sixteen-byte alignment, and nothing here asks for
    // more.
    unsafe fn alloc(&self, l: core::alloc::Layout) -> *mut u8 {
        unsafe { HeapAlloc(GetProcessHeap(), 0, l.size()) as *mut u8 }
    }
    unsafe fn alloc_zeroed(&self, l: core::alloc::Layout) -> *mut u8 {
        unsafe { HeapAlloc(GetProcessHeap(), 8, l.size()) as *mut u8 }
    }
    unsafe fn dealloc(&self, p: *mut u8, _: core::alloc::Layout) {
        unsafe { HeapFree(GetProcessHeap(), 0, p as *mut c_void) };
    }
    unsafe fn realloc(&self, p: *mut u8, _: core::alloc::Layout, n: usize) -> *mut u8 {
        unsafe { HeapReAlloc(GetProcessHeap(), 0, p, n) }
    }
}

#[global_allocator]
static HEAP: Heap = Heap;

#[unsafe(no_mangle)]
pub unsafe extern "C" fn memcpy(dst: *mut c_void, src: *const c_void, n: usize) -> *mut c_void {
    unsafe {
        core::arch::asm!("rep movsb", inout("rcx") n => _, inout("rdi") dst => _, inout("rsi") src => _,
                         options(nostack, preserves_flags));
    }
    dst
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn memset(dst: *mut c_void, value: i32, n: usize) -> *mut c_void {
    unsafe {
        core::arch::asm!("rep stosb", inout("rcx") n => _, inout("rdi") dst => _, in("al") value as u8,
                         options(nostack, preserves_flags));
    }
    dst
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn memmove(dst: *mut c_void, src: *const c_void, n: usize) -> *mut c_void {
    unsafe {
        if (dst as usize).wrapping_sub(src as usize) >= n {
            return memcpy(dst, src, n);
        }
        let (to, src) = (dst as *mut u8, src as *const u8);
        // The end first, eight bytes at a time. Volatile, or the compiler
        // makes this loop a call to itself.
        let mut i = n;
        while i >= 8 {
            i -= 8;
            (to.add(i) as *mut u64).write_volatile((src.add(i) as *const u64).read_volatile());
        }
        while i > 0 {
            i -= 1;
            to.add(i).write_volatile(src.add(i).read_volatile());
        }
    }
    dst
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn memcmp(a: *const c_void, b: *const c_void, n: usize) -> i32 {
    let (a, b) = (a as *const u8, b as *const u8);
    unsafe {
        for i in 0..n {
            let (x, y) = (a.add(i).read_volatile(), b.add(i).read_volatile());
            if x != y {
                return x as i32 - y as i32;
            }
        }
    }
    0
}

/// The handler named by the unwinding tables of Rust's own `alloc`, which
/// is built to unwind. This library is built to stop at a panic, so
/// nothing here ever unwinds and it is never called.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn __CxxFrameHandler3() -> ! {
    unsafe { core::arch::asm!("ud2", options(noreturn)) }
}

/// The linker wants this from any object that touches a float.
#[unsafe(no_mangle)]
pub static _fltused: i32 = 0;

/// Down to a whole number, held within what a coordinate can be.
pub fn floor(v: f64) -> i32 {
    let i = v as i64;
    (if (i as f64) > v { i - 1 } else { i }).clamp(-(1 << 30), 1 << 30) as i32
}

/// To the nearest whole number, a half going up, as GDI rounds.
pub fn round(v: f64) -> i32 {
    floor(v + 0.5)
}

/// The whole part of a number not below zero.
pub fn whole_part(v: f32) -> u32 {
    v as u32
}

pub fn ceil(v: f64) -> i32 {
    -floor(-v)
}

pub fn sqrt(v: f64) -> f64 {
    use core::arch::x86_64::*;
    unsafe {
        let v = _mm_set_sd(if v > 0.0 { v } else { 0.0 });
        _mm_cvtsd_f64(_mm_sqrt_sd(v, v))
    }
}
