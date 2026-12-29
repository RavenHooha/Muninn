//! Files dropped on a window: the list a `WM_DROPFILES` message or a
//! `CF_HDROP` clipboard format carries.
//!
//! Nothing here drags anything between windows, so no window is sent
//! one. The list is also how a program puts files on the clipboard,
//! though, and it reads its own back through these calls. It is a global
//! block: a header that says where the names start and whether they are
//! wide, then the names, each ending in a zero, and one more zero. All
//! of it was written by some program, so nothing is read beyond the end
//! of the block.

use crate::Handle;
use core::ffi::c_void;

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn GlobalSize(block: Handle) -> usize;
    fn GlobalLock(block: Handle) -> *mut c_void;
    fn GlobalUnlock(block: Handle) -> i32;
    fn GlobalFree(block: Handle) -> Handle;
    fn MultiByteToWideChar(page: u32, flags: u32, from: *const u8, n: i32, into: *mut u16, room: i32) -> i32;
    fn WideCharToMultiByte(page: u32, flags: u32, from: *const u16, n: i32, into: *mut u8, room: i32,
                           default: *const u8, used: *mut i32) -> i32;
}

/// DROPFILES: where the names start, the point (two numbers), whether
/// the point is outside the client area, and whether the names are wide.
const HEADER: usize = 20;
const AT_WIDE: usize = 16;

/// The names of a list, as they are stored.
enum Names<'a> {
    Wide(&'a [u16]),
    Narrow(&'a [u8]),
}

/// One name out of a run of names, without its zero; the run ends at an
/// empty name or at the end of the block.
fn nth<T: PartialEq + Copy>(names: &[T], zero: T, index: usize) -> Option<&[T]> {
    names.split(|&c| c == zero).take_while(|n| !n.is_empty()).nth(index)
}

fn count<T: PartialEq + Copy>(names: &[T], zero: T) -> usize {
    names.split(|&c| c == zero).take_while(|n| !n.is_empty()).count()
}

/// Runs `with` on the names of a list; nothing for a handle that is not
/// one, or a header that points outside its own block.
fn names<R>(list: Handle, with: impl FnOnce(Names) -> R) -> Option<R> {
    if list.is_null() {
        return None;
    }
    unsafe {
        let size = GlobalSize(list);
        if size < HEADER {
            return None;
        }
        let at = GlobalLock(list) as *const u8;
        if at.is_null() {
            return None;
        }
        let start = (at as *const u32).read_unaligned() as usize;
        let wide = (at.add(AT_WIDE) as *const u32).read_unaligned() != 0;
        let result = if start < HEADER || start > size || (wide && start % 2 != 0) {
            None
        } else if wide {
            Some(with(Names::Wide(core::slice::from_raw_parts(at.add(start) as *const u16, (size - start) / 2))))
        } else {
            Some(with(Names::Narrow(core::slice::from_raw_parts(at.add(start), size - start))))
        };
        GlobalUnlock(list);
        result
    }
}

/// Index that asks how many names there are.
const HOW_MANY: u32 = u32::MAX;

/// Hands `whole` units over the way both calls do: the length alone when
/// there is nowhere to put them, or as many as fit before the zero.
unsafe fn hand<T: Copy>(whole: &[T], zero: T, into: *mut T, room: u32) -> u32 {
    if into.is_null() || room == 0 {
        return whole.len() as u32;
    }
    let n = whole.len().min(room as usize - 1);
    unsafe {
        for (i, &c) in whole[..n].iter().enumerate() {
            into.add(i).write_unaligned(c);
        }
        into.add(n).write_unaligned(zero);
    }
    n as u32
}

/// How many files a list names, or one of their names. The return is how
/// many characters the name has, or how many were copied, never counting
/// the zero at the end; 0 is no such file.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn DragQueryFileW(list: Handle, index: u32, into: *mut u16, room: u32) -> u32 {
    names(list, |names| match names {
        Names::Wide(all) if index == HOW_MANY => count(all, 0) as u32,
        Names::Narrow(all) if index == HOW_MANY => count(all, 0) as u32,
        Names::Wide(all) => nth(all, 0, index as usize).map_or(0, |n| unsafe { hand(n, 0, into, room) }),
        Names::Narrow(all) => nth(all, 0, index as usize).map_or(0, |n| {
            let mut wide = alloc::vec![0u16; n.len()];
            let got = unsafe {
                MultiByteToWideChar(0, 0, n.as_ptr(), n.len() as i32, wide.as_mut_ptr(), wide.len() as i32)
            };
            unsafe { hand(&wide[..got.max(0) as usize], 0, into, room) }
        }),
    })
    .unwrap_or(0)
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn DragQueryFileA(list: Handle, index: u32, into: *mut u8, room: u32) -> u32 {
    names(list, |names| match names {
        Names::Wide(all) if index == HOW_MANY => count(all, 0) as u32,
        Names::Narrow(all) if index == HOW_MANY => count(all, 0) as u32,
        Names::Narrow(all) => nth(all, 0, index as usize).map_or(0, |n| unsafe { hand(n, 0, into, room) }),
        Names::Wide(all) => nth(all, 0, index as usize).map_or(0, |n| {
            // The ANSI page has one byte to a character.
            let mut narrow = alloc::vec![0u8; n.len()];
            let got = unsafe {
                WideCharToMultiByte(0, 0, n.as_ptr(), n.len() as i32, narrow.as_mut_ptr(), narrow.len() as i32,
                                    core::ptr::null(), core::ptr::null_mut())
            };
            unsafe { hand(&narrow[..got.max(0) as usize], 0, into, room) }
        }),
    })
    .unwrap_or(0)
}

/// The program is done with a list it was sent.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn DragFinish(list: Handle) {
    if !list.is_null() {
        unsafe { GlobalFree(list) };
    }
}

/// Whether a window takes dropped files: nothing here drags any, so
/// there is nothing to remember.
#[unsafe(no_mangle)]
pub extern "win64" fn DragAcceptFiles(_window: Handle, _accept: i32) {}
