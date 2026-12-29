//! `ReadFileEx` and `WriteFileEx`: reads and writes that report through
//! a completion routine instead of an event or a completion port.
//!
//! The routine - `LPOVERLAPPED_COMPLETION_ROUTINE`, `(error, bytes,
//! overlapped)` - is queued as an APC to the thread that issued the
//! operation, and runs only when that thread is in an alertable wait
//! (`SleepEx`, `WaitForSingleObjectEx`, `WaitForMultipleObjectsEx`,
//! `SignalObjectAndWait`, `MsgWaitForMultipleObjectsEx` with
//! MWMO_ALERTABLE), which then returns WAIT_IO_COMPLETION - never
//! before, and never on another thread (apc.rs). As kernel32 does on
//! Windows, the error and count it is given are read out of the
//! OVERLAPPED when it runs: Internal holds the status, InternalHigh the
//! bytes moved.
//!
//! Every operation on a file finishes before the call returns, so by the time
//! `ReadFileEx` returns TRUE the OVERLAPPED already says how it went and
//! `GetOverlappedResult` finds it done; the routine is still only run at
//! the next alertable wait. Each rule below was read off Windows 11
//! (build 26300) by calling it, because three of them are not what the
//! documentation suggests:
//!
//! - Reading at or past the end of a file is not a failure of the call:
//!   TRUE, the OVERLAPPED says STATUS_END_OF_FILE and no bytes, and the
//!   routine runs with ERROR_HANDLE_EOF.
//! - A handle opened without FILE_FLAG_OVERLAPPED is accepted: the
//!   operation happens, synchronously, at the OVERLAPPED's offset, and
//!   is reported in the OVERLAPPED - but no routine is ever queued.
//! - Success leaves the last error alone.
//!
//! And as documented: the OVERLAPPED's hEvent is the program's to use -
//! it is neither read nor set - and a handle associated with a
//! completion port (or a thread pool's I/O object, which is one) is
//! refused with ERROR_INVALID_PARAMETER. `CancelIoEx` has nothing to
//! cancel once the call has returned, as on Windows for an operation
//! that has completed: ERROR_NOT_FOUND, and the routine still runs.
//!
//! A pipe's are left to finish (pipes.rs). The console's input is waited
//! for before the call returns, as `ReadFile` does.

use super::*;

const STATUS_END_OF_FILE: usize = 0xC000_0011;

/// What a handle is, for the checks both calls make. None, with the
/// error set, for one they refuse.
enum Target {
    /// A file, and whether it was opened FILE_FLAG_OVERLAPPED.
    File { overlapped: bool },
    /// A pipe end or the console.
    Stream,
}

fn target(handle: Handle, routine: usize, overlapped: *mut usize) -> Option<Target> {
    if overlapped.is_null() || routine == 0 {
        set_error(ERROR_INVALID_PARAMETER);
        return None;
    }
    if iocp::bound(handle) {
        set_error(ERROR_INVALID_PARAMETER);
        return None;
    }
    if is_file(handle) {
        return match file_access(handle) {
            Some((_, flags)) => Some(Target::File { overlapped: flags & files::K_OVERLAPPED != 0 }),
            None => {
                set_error(ERROR_INVALID_HANDLE);
                None
            }
        };
    }
    Some(Target::Stream)
}

/// Records the outcome in the OVERLAPPED and, for a handle that takes
/// one, queues the routine in the place reserved for it.
unsafe fn finish(overlapped: *mut usize, status: usize, bytes: u64, routine: usize, queued: bool) {
    unsafe {
        overlapped.write_volatile(status);
        overlapped.add(1).write_volatile(bytes as usize);
    }
    if queued {
        apc::queue_io(routine, overlapped as usize);
    }
}

unsafe fn on_pipe(
    write: bool, handle: Handle, buffer: *mut u8, n: u32, overlapped: *mut usize, routine: usize,
) -> i32 {
    if !apc::reserve() {
        return 0;
    }
    match unsafe { pipes::with_routine(write, handle, buffer, n, overlapped, routine) } {
        Ok(()) => 1,
        Err(code) => {
            apc::unreserve();
            set_error(code);
            0
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn ReadFileEx(
    handle: Handle, buffer: *mut u8, to_read: u32, overlapped: *mut usize, routine: usize,
) -> i32 {
    // The console's input, by any of its handles, is read as the
    // standard input is; its output cannot be read.
    let handle = match handles::console_of(handle) {
        Some(handles::CONSOLE_INPUT) => HANDLE_STDIN as Handle,
        Some(_) if handle as isize != 1 && handle as isize != 2 => {
            set_error(ERROR_INVALID_HANDLE);
            return 0;
        }
        _ => handle,
    };
    let Some(kind) = target(handle, routine, overlapped) else { return 0 };
    let queued = !matches!(kind, Target::File { overlapped: false });
    if is_pipe(handle) {
        return unsafe { on_pipe(false, handle, buffer, to_read, overlapped, routine) };
    }
    // The routine's place is taken before any bytes move: a read that
    // has happened cannot be undone if the queue turns out to be full.
    if queued && !apc::reserve() {
        return 0;
    }
    let n = match kind {
        Target::File { .. } => read_at_offset(handle, buffer, to_read as u64, unsafe { wanted_by_unity::offset_of(overlapped) }),
        Target::Stream => read_all(handle, buffer, to_read as u64),
    };
    if let Some(code) = refusal(n) {
        if queued {
            apc::unreserve();
        }
        let code = match code {
            0 if is_file(handle) => ERROR_INVALID_HANDLE,
            0 => ERROR_INVALID_PARAMETER,
            c => c,
        };
        set_error(code);
        return 0;
    }
    let status = if n == 0 && to_read > 0 {
        match kind {
            Target::File { .. } => STATUS_END_OF_FILE,
            Target::Stream => 0,
        }
    } else {
        0
    };
    unsafe { finish(overlapped, status, n, routine, queued) };
    1
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn WriteFileEx(
    handle: Handle, buffer: *const u8, to_write: u32, overlapped: *mut usize, routine: usize,
) -> i32 {
    let Some(kind) = target(handle, routine, overlapped) else { return 0 };
    let queued = !matches!(kind, Target::File { overlapped: false });
    if is_pipe(handle) {
        return unsafe { on_pipe(true, handle, buffer as *mut u8, to_write, overlapped, routine) };
    }
    if queued && !apc::reserve() {
        return 0;
    }
    // At the OVERLAPPED's offset for a file - all ones meaning the end -
    // through the same path as WriteFile, which sets the error if it fails.
    let mut put = 0u32;
    let ok = unsafe { write_file(handle, buffer, to_write, &mut put, overlapped) };
    if ok == 0 {
        if queued {
            apc::unreserve();
        }
        return 0;
    }
    unsafe { finish(overlapped, 0, put as u64, routine, queued) };
    1
}
