//! Window stations and desktops.
//!
//! There is one screen and one desktop on it, `WinSta0\Default`, and
//! every process starts there. A program can make others, and they are
//! real as far as they go: a window made by a thread on another desktop
//! is never put on the glass, and is found by nobody looking on this one.
//! What they are not is a wall. A process keeps its own list of them, no
//! other process sees it, and nothing in the kernel is refused to a
//! thread for being on one.

use crate::wm::{same_name, this_thread, wide_at, wide_of, widened};
use crate::{fail, Handle};
use alloc::boxed::Box;
use alloc::vec::Vec;
use core::cell::UnsafeCell;
use core::ffi::c_void;
use core::ptr::null_mut;

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn AcquireSRWLockExclusive(lock: *mut usize);
    fn ReleaseSRWLockExclusive(lock: *mut usize);
    fn OpenThread(access: u32, inherit: i32, id: u32) -> Handle;
    fn CloseHandle(h: Handle) -> i32;
}

const ERROR_BUSY: u32 = 170;
const MARK: usize = 0x1900_0000;

struct Place {
    name: Box<[u16]>,
    /// The station a desktop is in; none for a station.
    station: Option<usize>,
}

struct All {
    places: Vec<Place>,
    /// Handles, each naming a place, or none once closed.
    handles: Vec<Option<usize>>,
    /// The handle of the station this process is on.
    current: usize,
    /// Threads put on a desktop other than the first, by its handle.
    threads: Vec<(u32, usize)>,
}

struct Global(UnsafeCell<usize>, UnsafeCell<All>);
unsafe impl Sync for Global {}
static GLOBAL: Global = Global(UnsafeCell::new(0), UnsafeCell::new(All {
    places: Vec::new(), handles: Vec::new(), current: 0, threads: Vec::new(),
}));

fn with<R>(f: impl FnOnce(&mut All) -> R) -> R {
    unsafe {
        AcquireSRWLockExclusive(GLOBAL.0.get());
        let a = &mut *GLOBAL.1.get();
        if a.places.is_empty() {
            a.places.push(Place { name: wide_of("WinSta0"), station: None });
            a.places.push(Place { name: wide_of("Default"), station: Some(0) });
            a.handles = alloc::vec![Some(0), Some(1)];
        }
        let r = f(a);
        ReleaseSRWLockExclusive(GLOBAL.0.get());
        r
    }
}

fn number(h: Handle) -> Option<usize> {
    let v = h as usize;
    (v & !0xFFFF == MARK && v & 3 == 0).then(|| (v & 0xFFFF) / 4)
}

fn handle(i: usize) -> Handle {
    (MARK | i * 4) as Handle
}

impl All {
    fn place(&self, h: Handle) -> Option<usize> {
        *self.handles.get(number(h)?)?
    }
    fn open(&mut self, place: usize) -> Handle {
        // Never the first two, which are the process's and the threads'.
        match self.handles.iter().position(|h| h.is_none()) {
            Some(i) => {
                self.handles[i] = Some(place);
                handle(i)
            }
            None if self.handles.len() < 0x3FFF => {
                self.handles.push(Some(place));
                handle(self.handles.len() - 1)
            }
            None => null_mut(),
        }
    }
    fn desk_of(&self, thread: u32) -> usize {
        self.threads.iter().find(|t| t.0 == thread).map_or(1, |t| t.1)
    }
}

/// Whether what a thread makes is on the desktop that is seen.
pub(crate) fn seen(thread: u32) -> bool {
    with(|a| a.handles[a.desk_of(thread)] == Some(1))
}

pub(crate) fn thread_ends(thread: u32) {
    with(|a| a.threads.retain(|t| t.0 != thread));
}

fn or_fail(r: Result<Handle, u32>) -> Handle {
    r.unwrap_or_else(|code| {
        fail(code);
        null_mut()
    })
}

#[unsafe(no_mangle)]
pub extern "win64" fn GetProcessWindowStation() -> Handle {
    with(|a| handle(a.current))
}

unsafe fn name_at(p: *const c_void, wide: bool) -> Option<Vec<u16>> {
    unsafe {
        let t = if p.is_null() { Vec::new() } else if wide { wide_at(p as *const u16) } else { widened(p as *const u8) };
        (!t.is_empty()).then_some(t)
    }
}

fn make_station(name: Option<Vec<u16>>) -> Handle {
    or_fail(with(|a| {
        let name: Box<[u16]> = match name {
            Some(n) => n.into(),
            // One without a name is called after the logon session.
            None => {
                let mut n = wide_of("Service-0x0-").to_vec();
                n.extend(b"0123456789abcdef".iter().skip(a.places.len() & 15).take(1).map(|&c| c as u16));
                n.push(b'$' as u16);
                n.into()
            }
        };
        let at = match a.places.iter().position(|p| p.station.is_none() && same_name(&p.name, &name)) {
            Some(i) => i,
            None => {
                a.places.push(Place { name, station: None });
                a.places.len() - 1
            }
        };
        Ok(a.open(at))
    }))
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn CreateWindowStationW(name: *const c_void, _flags: u32, _access: u32, _security: *mut c_void) -> Handle { make_station(unsafe { name_at(name, true) }) }
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn CreateWindowStationA(name: *const c_void, _flags: u32, _access: u32, _security: *mut c_void) -> Handle { make_station(unsafe { name_at(name, false) }) }

#[unsafe(no_mangle)]
pub extern "win64" fn SetProcessWindowStation(h: Handle) -> i32 {
    let ok = with(|a| match a.place(h) {
        Some(p) if a.places[p].station.is_none() => {
            a.current = number(h).unwrap_or(0);
            true
        }
        _ => false,
    });
    if !ok { fail(crate::ERROR_INVALID_HANDLE) }
    ok as i32
}

fn close(h: Handle, station: bool) -> i32 {
    let r = with(|a| {
        let p = a.place(h).ok_or(crate::ERROR_INVALID_HANDLE)?;
        if a.places[p].station.is_none() != station {
            return Err(crate::ERROR_INVALID_HANDLE);
        }
        let i = number(h).unwrap_or(0);
        if i < 2 || i == a.current || a.threads.iter().any(|t| t.1 == i) {
            return Err(ERROR_BUSY);
        }
        a.handles[i] = None;
        Ok(())
    });
    if let Err(code) = r { fail(code) }
    r.is_ok() as i32
}

#[unsafe(no_mangle)]
pub extern "win64" fn CloseWindowStation(h: Handle) -> i32 { close(h, true) }
#[unsafe(no_mangle)]
pub extern "win64" fn CloseDesktop(h: Handle) -> i32 { close(h, false) }

/// A desktop in the process's station, made or - if there is one by that
/// name - opened.
fn make_desktop(name: Option<Vec<u16>>, make: bool) -> Handle {
    let Some(name) = name else {
        fail(crate::ERROR_INVALID_PARAMETER);
        return null_mut();
    };
    or_fail(with(|a| {
        let station = a.handles[a.current];
        let at = match a.places.iter().position(|p| p.station.is_some() && p.station == station && same_name(&p.name, &name)) {
            Some(i) => i,
            None if make => {
                a.places.push(Place { name: name.into(), station });
                a.places.len() - 1
            }
            None => return Err(2), // ERROR_FILE_NOT_FOUND
        };
        Ok(a.open(at))
    }))
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn CreateDesktopW(name: *const c_void, _device: *const c_void, _mode: *const c_void, _flags: u32, _access: u32, _security: *mut c_void) -> Handle { make_desktop(unsafe { name_at(name, true) }, true) }
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn CreateDesktopA(name: *const c_void, _device: *const c_void, _mode: *const c_void, _flags: u32, _access: u32, _security: *mut c_void) -> Handle { make_desktop(unsafe { name_at(name, false) }, true) }
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn OpenDesktopW(name: *const c_void, _flags: u32, _inherit: i32, _access: u32) -> Handle { make_desktop(unsafe { name_at(name, true) }, false) }
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn OpenDesktopA(name: *const c_void, _flags: u32, _inherit: i32, _access: u32) -> Handle { make_desktop(unsafe { name_at(name, false) }, false) }

/// The desktop that gets the keyboard and the mouse, which is always the
/// one that is seen.
#[unsafe(no_mangle)]
pub extern "win64" fn OpenInputDesktop(_flags: u32, _inherit: i32, _access: u32) -> Handle {
    with(|a| a.open(1))
}

/// A thread's desktop: a handle nobody has to close.
#[unsafe(no_mangle)]
pub extern "win64" fn GetThreadDesktop(thread: u32) -> Handle {
    if thread != this_thread() {
        let h = if thread == 0 { null_mut() } else { unsafe { OpenThread(0x0800, 0, thread) } };
        if h.is_null() {
            fail(crate::ERROR_INVALID_PARAMETER);
            return null_mut();
        }
        unsafe { CloseHandle(h) };
    }
    with(|a| handle(a.desk_of(thread)))
}

/// Puts the calling thread on a desktop. A thread with windows stays
/// where they are.
#[unsafe(no_mangle)]
pub extern "win64" fn SetThreadDesktop(h: Handle) -> i32 {
    let me = this_thread();
    let r = if crate::wm::with(|s| s.all().any(|w| w.thread == me)) { Err(ERROR_BUSY) } else {
        with(|a| match a.place(h) {
            Some(p) if a.places[p].station.is_some() => {
                a.threads.retain(|t| t.0 != me);
                a.threads.push((me, number(h).unwrap_or(1)));
                Ok(())
            }
            _ => Err(crate::ERROR_INVALID_HANDLE),
        })
    };
    if let Err(code) = r { fail(code) }
    r.is_ok() as i32
}

/// About a station or a desktop: its flags, its name, or which of the two
/// it is.
unsafe fn about(h: Handle, what: i32, into: *mut c_void, room: u32, need: *mut u32, wide: bool) -> i32 {
    let Some((name, station, seen)) = with(|a| {
        let p = a.place(h)?;
        let v = &a.places[p];
        Some((v.name.clone(), v.station.is_none(), p < 2))
    }) else {
        fail(crate::ERROR_INVALID_HANDLE);
        return 0;
    };
    let text = |t: &[u16]| -> Vec<u8> {
        if wide {
            t.iter().chain(&[0]).flat_map(|c| c.to_le_bytes()).collect()
        } else {
            let mut v = crate::wm::narrowed(t);
            v.push(0);
            v
        }
    };
    let out: Vec<u8> = match what {
        // USEROBJECTFLAGS: inherited, reserved, and WSF_VISIBLE for the
        // station with the screen.
        1 => [0u32, 0, (station && seen) as u32].iter().flat_map(|v| v.to_le_bytes()).collect(),
        2 => text(&name),
        3 => text(&wide_of(if station { "WindowStation" } else { "Desktop" })),
        // UOI_IO: whether it is getting the user's input.
        6 if !station => (seen as u32).to_le_bytes().to_vec(),
        _ => {
            fail(crate::ERROR_INVALID_PARAMETER);
            return 0;
        }
    };
    unsafe {
        if !need.is_null() {
            need.write_unaligned(out.len() as u32);
        }
        if into.is_null() || (room as usize) < out.len() {
            fail(crate::ERROR_INSUFFICIENT_BUFFER);
            return 0;
        }
        core::ptr::copy_nonoverlapping(out.as_ptr(), into as *mut u8, out.len());
    }
    1
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetUserObjectInformationW(h: Handle, what: i32, into: *mut c_void, room: u32, need: *mut u32) -> i32 { unsafe { about(h, what, into, room, need, true) } }
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetUserObjectInformationA(h: Handle, what: i32, into: *mut c_void, room: u32, need: *mut u32) -> i32 { unsafe { about(h, what, into, room, need, false) } }
