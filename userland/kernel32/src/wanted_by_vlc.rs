//! What VLC media player's libraries (libvlc, libvlccore and the plugins a
//! playback loads) import from kernel32 that was not here, read off their
//! import tables on 2026-12-31. The timer queue, which is the largest of
//! them, is with the thread pool's timers it stands on (threadpool.rs).
//!
//! What each answers is what this machine's Windows answered when it was
//! asked the same, and `apitest` holds those answers.
//!
//! - `EnumResourceLanguagesW` and `A`: the languages a resource is there
//!   in, from the module's own resource tree.
//! - `EnumSystemLocalesA`: the one locale this system has, as
//!   `EnumSystemLocalesW` gives it.
//! - `GetProcessWorkingSetSize`: the limits Windows gives a process that
//!   has asked for none, fifty pages and 345. Nothing here trims a
//!   process to a working set, so they are a description and not a rule.
//! - `GetSystemTimeAdjustment`: the clock is not being steered, and a
//!   tick is the 15.625 milliseconds Windows says.
//! - `IsDBCSLeadByte`: no code page here has lead bytes.
//! - `SetConsoleTitleW`: the console has a title to set.

use super::*;
use wanted_by_chromium::{level, named, under, DEEPER};

const ERROR_RESOURCE_TYPE_NOT_FOUND: u32 = 1813;
const ERROR_RESOURCE_NAME_NOT_FOUND: u32 = 1814;
const ERROR_RESOURCE_ENUM_USER_STOP: u32 = 15106;

fn no(code: u32) -> i32 {
    set_error(code);
    0
}

// ---- resources ---------------------------------------------------------------

/// The languages of one resource, each handed to `each` until it says
/// stop. What the callback is told of the type and the name is up to the
/// caller: the wide function passes its own arguments on, and so does
/// the narrow one.
unsafe fn languages(
    module: Handle, kind: *const u16, name: *const u16, mut each: impl FnMut(u16) -> bool,
) -> i32 {
    unsafe {
        let Some((root, _)) = wanted_by_putty::resource_root(wanted_by_putty::module_base(module)) else {
            return no(ERROR_RESOURCE_TYPE_NOT_FOUND);
        };
        let Some(names) = under(root, root, &named(kind)) else { return no(ERROR_RESOURCE_TYPE_NOT_FOUND) };
        let Some(found) = under(root, names, &named(name)) else { return no(ERROR_RESOURCE_NAME_NOT_FOUND) };
        for (language, to) in level(root, found) {
            if to & DEEPER == 0 && !each(language as u16) {
                return no(ERROR_RESOURCE_ENUM_USER_STOP);
            }
        }
        1
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn EnumResourceLanguagesW(
    module: Handle, kind: *const u16, name: *const u16,
    each: unsafe extern "win64" fn(Handle, *const u16, *const u16, u16, isize) -> i32, param: isize,
) -> i32 {
    unsafe { languages(module, kind, name, |language| each(module, kind, name, language, param) != 0) }
}

/// A resource's type or name given narrow: a number stays the number it
/// is, and text is widened.
unsafe fn widened_name(p: *const u8) -> Option<env::Run<u16>> {
    if p as usize <= 0xFFFF { None } else { unsafe { env::widened(p) } }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn EnumResourceLanguagesA(
    module: Handle, kind: *const u8, name: *const u8,
    each: unsafe extern "win64" fn(Handle, *const u8, *const u8, u16, isize) -> i32, param: isize,
) -> i32 {
    unsafe {
        let (wide_kind, wide_name) = (widened_name(kind), widened_name(name));
        let as_wide = |given: *const u8, wide: &Option<env::Run<u16>>| match wide {
            Some(run) => run.all().as_ptr(),
            None => given as *const u16,
        };
        languages(module, as_wide(kind, &wide_kind), as_wide(name, &wide_name), |language| {
            each(module, kind, name, language, param) != 0
        })
    }
}

// ---- locales -----------------------------------------------------------------

/// Calls back with each locale's number as eight hexadecimal digits. The
/// callback saying stop is no failure.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn EnumSystemLocalesA(callback: usize, _flags: u32) -> i32 {
    if callback == 0 {
        return no(ERROR_INVALID_PARAMETER);
    }
    let each: unsafe extern "win64" fn(*const u8) -> i32 = unsafe { core::mem::transmute(callback) };
    unsafe { each(c"00000409".as_ptr() as *const u8) };
    1
}

/// Whether a byte begins a two-byte character in the system's code page.
/// None does: the pages here are single-byte, as `IsDBCSLeadByteEx` says.
#[unsafe(no_mangle)]
pub extern "win64" fn IsDBCSLeadByte(_byte: u8) -> i32 {
    0
}

// ---- the process and the clock ---------------------------------------------------

/// The least and the most memory a process is meant to keep in use:
/// Windows' own defaults, 50 pages and 345.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetProcessWorkingSetSize(process: Handle, least: *mut usize, most: *mut usize) -> i32 {
    if !tasks::is_this_process(process) {
        if let Err(code) = tasks::process(process) {
            return no(code);
        }
    }
    unsafe {
        if !least.is_null() {
            *least = 50 * 4096;
        }
        if !most.is_null() {
            *most = 345 * 4096;
        }
    }
    1
}

/// Whether the clock is being steered, by how much each tick, and how
/// long a tick is, in hundreds of nanoseconds. It is not steered here.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetSystemTimeAdjustment(adjustment: *mut u32, increment: *mut u32, disabled: *mut i32) -> i32 {
    if adjustment.is_null() || increment.is_null() || disabled.is_null() {
        return no(ERROR_INVALID_PARAMETER);
    }
    unsafe {
        *adjustment = 156_250;
        *increment = 156_250;
        *disabled = 1;
    }
    1
}

// ---- the console -----------------------------------------------------------------

/// The console's title, wide. A console here is the screen's text and
/// has no title bar to show one on; it is accepted as `SetConsoleTitleA`
/// accepts it.
#[unsafe(no_mangle)]
pub extern "win64" fn SetConsoleTitleW(_title: *const u16) -> i32 {
    1
}
