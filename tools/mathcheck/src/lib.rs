//! The C runtime's maths (`userland/msvcrt/src/math.rs`) tested on this
//! computer.
//!
//! The file is built as it is, so that what is tested is what runs. The
//! test (tests/against_windows.rs) puts the same arguments to it and to
//! this machine's own msvcrt.dll - a few hundred thousand of them for
//! each function, and every special case - and holds the two to within
//! one unit in the last place, and `errno` to the same value.
//!
//!     cargo test -p mathcheck -- --nocapture

#![allow(clippy::missing_safety_doc)]

use std::cell::Cell;

thread_local! {
    /// `errno` as the file under test leaves it, one for each thread as
    /// the runtime's own is: the tests run side by side.
    static ERRNO: Cell<i32> = const { Cell::new(0) };
}

/// What the file under test calls, as it calls the runtime's own: the
/// error to leave and the answer to hand back.
pub fn failed<T>(code: i32, answer: T) -> T {
    ERRNO.with(|e| e.set(code));
    answer
}

/// `errno` as it stands, and cleared.
pub fn take_errno() -> i32 {
    ERRNO.with(|e| e.replace(0))
}

#[path = "../../../userland/msvcrt/src/math.rs"]
pub mod math;
