//! The process heap as Rust's allocator, for the libraries that build
//! things whose size they do not know beforehand.

use core::ffi::c_void;

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn GetProcessHeap() -> *mut c_void;
    fn HeapAlloc(heap: *mut c_void, flags: u32, bytes: usize) -> *mut c_void;
    fn HeapReAlloc(heap: *mut c_void, flags: u32, at: *mut c_void, bytes: usize) -> *mut c_void;
    fn HeapFree(heap: *mut c_void, flags: u32, at: *mut c_void) -> i32;
}

struct ProcessHeap;

/// Blocks are sixteen-byte aligned, which is all anything in these
/// libraries asks for; a wider alignment is refused rather than missed.
const ALIGNED: usize = 16;

unsafe impl core::alloc::GlobalAlloc for ProcessHeap {
    unsafe fn alloc(&self, layout: core::alloc::Layout) -> *mut u8 {
        if layout.align() > ALIGNED {
            return core::ptr::null_mut();
        }
        unsafe { HeapAlloc(GetProcessHeap(), 0, layout.size()) as *mut u8 }
    }

    unsafe fn alloc_zeroed(&self, layout: core::alloc::Layout) -> *mut u8 {
        const HEAP_ZERO_MEMORY: u32 = 8;
        if layout.align() > ALIGNED {
            return core::ptr::null_mut();
        }
        unsafe { HeapAlloc(GetProcessHeap(), HEAP_ZERO_MEMORY, layout.size()) as *mut u8 }
    }

    unsafe fn realloc(&self, at: *mut u8, layout: core::alloc::Layout, size: usize) -> *mut u8 {
        if layout.align() > ALIGNED {
            return core::ptr::null_mut();
        }
        unsafe { HeapReAlloc(GetProcessHeap(), 0, at as *mut c_void, size) as *mut u8 }
    }

    unsafe fn dealloc(&self, at: *mut u8, _layout: core::alloc::Layout) {
        unsafe { HeapFree(GetProcessHeap(), 0, at as *mut c_void) };
    }
}

#[global_allocator]
static HEAP: ProcessHeap = ProcessHeap;
