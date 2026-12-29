//! `comctl32.dll`: the common controls, of which this window system has
//! the plain ones and none of the fancy.
//!
//! What PuTTY asks of it is small: `InitCommonControls`, which on
//! Windows registers the common control classes and here has nothing
//! to register, and the drag-list helpers its preference lists use to
//! reorder entries by dragging. Dragging within a list is not something
//! the dialog manager does yet, so those say so: `MakeDragList` agrees
//! (the list works, it just does not drag), `LBItemFromPt` finds no
//! item, `DrawInsert` draws nothing.
//!
//! When the dialog manager grows tree views and tabs, this file is
//! where they are registered from - or it is deleted, if they come
//! from user32 the way the plain controls do.

#![no_std]
#![allow(non_snake_case)]

use core::ffi::c_void;

/// The common control classes are the dialog manager's own classes
/// here, registered before any program runs.
#[unsafe(no_mangle)]
pub extern "win64" fn InitCommonControls() {}

/// INITCOMMONCONTROLSEX names which classes; all of them are either
/// already there or not there at all, so the answer is yes.
#[unsafe(no_mangle)]
pub extern "win64" fn InitCommonControlsEx(_init: *const c_void) -> i32 { 1 }

/// A list box that can be dragged to reorder. It can be used; it
/// cannot yet be dragged.
#[unsafe(no_mangle)]
pub extern "win64" fn MakeDragList(_list: *mut c_void) -> i32 { 1 }

/// Which item is under a point during a drag: none, since no drag can
/// begin.
#[unsafe(no_mangle)]
pub extern "win64" fn LBItemFromPt(_list: *mut c_void, _point: u64, _scroll: i32) -> i32 { -1 }

/// The insertion mark during a drag: nothing to draw.
#[unsafe(no_mangle)]
pub extern "win64" fn DrawInsert(_parent: *mut c_void, _list: *mut c_void, _item: i32) {}

#[unsafe(no_mangle)]
pub extern "system" fn DllMain(_module: *mut c_void, _reason: u32, _reserved: *mut c_void) -> i32 { 1 }

#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    // An illegal instruction, which the kernel reports with the name of
    // this library and the address, and which ends the program. Spinning
    // here left it running with nothing said.
    unsafe { core::arch::asm!("ud2", options(noreturn)) }
}
