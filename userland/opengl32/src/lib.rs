//! `opengl32.dll`: WGL, Windows' glue between a window and an OpenGL
//! context, on a system with no OpenGL.
//!
//! Unity imports six `wgl*` functions (read off UnityPlayer.dll's import
//! table) for its OpenGL Core renderer. Muninn's graphics are Vulkan, and
//! Direct3D 11 through DXVK on top of it; there is no OpenGL driver to
//! make a context on. So no context can be made, and each function says
//! so in the way its documentation gives for failure:
//!
//! - `wglCreateContext` returns NULL with ERROR_INVALID_PIXEL_FORMAT
//!   (2000). A context needs a pixel format set on the device context
//!   first, and Muninn's gdi32 sets none - there is no OpenGL format to
//!   set. A renderer that gets NULL here gives up on OpenGL, which is the
//!   point: Unity then stays on Direct3D 11.
//! - `wglGetCurrentContext` and `wglGetCurrentDC` return NULL: no
//!   context is current on any thread, because none exists.
//! - `wglGetProcAddress` returns NULL with ERROR_PROC_NOT_FOUND. With no
//!   context there is no driver to look an extension up in.
//! - `wglMakeCurrent` with a NULL context is "make nothing current",
//!   which is already true: TRUE. With any other context it is FALSE
//!   with ERROR_INVALID_HANDLE, since no context was ever handed out.
//! - `wglDeleteContext` is FALSE with ERROR_INVALID_HANDLE for the same
//!   reason.

#![no_std]
#![allow(non_snake_case)]

use core::ffi::c_void;

#[link(name = "kernel32")]
unsafe extern "system" {
    fn SetLastError(code: u32);
}

const ERROR_INVALID_HANDLE: u32 = 6;
const ERROR_PROC_NOT_FOUND: u32 = 127;
const ERROR_INVALID_PIXEL_FORMAT: u32 = 2000;

#[unsafe(no_mangle)]
pub extern "system" fn DllMain(_module: *mut c_void, _reason: u32, _reserved: *mut c_void) -> i32 {
    1
}

#[unsafe(no_mangle)]
pub extern "system" fn wglCreateContext(_dc: *mut c_void) -> *mut c_void {
    unsafe { SetLastError(ERROR_INVALID_PIXEL_FORMAT) };
    core::ptr::null_mut()
}

#[unsafe(no_mangle)]
pub extern "system" fn wglDeleteContext(_context: *mut c_void) -> i32 {
    unsafe { SetLastError(ERROR_INVALID_HANDLE) };
    0
}

#[unsafe(no_mangle)]
pub extern "system" fn wglGetCurrentContext() -> *mut c_void {
    core::ptr::null_mut()
}

#[unsafe(no_mangle)]
pub extern "system" fn wglGetCurrentDC() -> *mut c_void {
    core::ptr::null_mut()
}

#[unsafe(no_mangle)]
pub extern "system" fn wglGetProcAddress(_name: *const u8) -> *mut c_void {
    unsafe { SetLastError(ERROR_PROC_NOT_FOUND) };
    core::ptr::null_mut()
}

#[unsafe(no_mangle)]
pub extern "system" fn wglMakeCurrent(_dc: *mut c_void, context: *mut c_void) -> i32 {
    if context.is_null() {
        return 1;
    }
    unsafe { SetLastError(ERROR_INVALID_HANDLE) };
    0
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    // An illegal instruction, which the kernel reports with the name of
    // this library and the address, and which ends the program. Spinning
    // here left it running with nothing said.
    unsafe { core::arch::asm!("ud2", options(noreturn)) }
}
