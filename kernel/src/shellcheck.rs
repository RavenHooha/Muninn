//! The check that the shell moves, copies, renames and deletes files as
//! a Windows program asks it to.
//!
//! `FILEOPT.EXE` starts from the same small tree for each step, asks one
//! thing of `IFileOperation` or of `SHFileOperation`, and prints the
//! answers and the tree afterwards; each line is held against the one
//! Windows 11 printed for the same step, which is in the program. It
//! ends with 7 when every one was the same. The steps Windows cannot be
//! asked without a window coming up - a question to a person, the
//! recycle bin - and the laptop's read-only Windows volume are Muninn's
//! own answers, and are held to what the program says they should be.

use crate::{check, serial, thread, time, user, vfs};

const NAME: &str = "the shell moves, copies, renames and deletes files, as Windows answers";
const PROGRAM: &str = "FILEOPT.EXE";

/// Only where the internal volume is ours - in the emulator - for the
/// reason `long_names` gives: on the laptop the files would go to the
/// stick the machine boots from.
pub fn run() {
    crate::serial_println!("");
    crate::serial_println!("  ---- files moved by the shell ----");
    if vfs::read(PROGRAM).is_none() {
        check::absent(NAME, "FILEOPT.EXE is not on this disk");
        return;
    }
    if vfs::on_internal(|_, _| ()).is_none() {
        check::absent(NAME, "no volume of ours on the internal disk - not moving files about on the boot stick");
        return;
    }
    let Some(slot) = (unsafe { user::spawn_process(PROGRAM, PROGRAM) }) else {
        check::record(NAME, false, "it would not start");
        return;
    };
    let began = time::cycles();
    while !thread::finished(slot) {
        thread::yield_now();
        if time::ms_since(began) > 60_000 {
            check::record(NAME, false, "it did not finish within a minute");
            return;
        }
    }
    let status = thread::status(slot);
    crate::serial_println!("  it ended with {}", status);
    let said = serial::log_text().contains("fileopt: every operation came to what was expected");
    match status {
        7 if said => check::record(NAME, true,
            "IFileOperation and SHFileOperation: moved, replaced, renamed on a clash, copied with a folder's \
             contents, deleted, made new; what cannot be done left out or ending it, as the flags say; nothing \
             done where a person would have been asked, nothing undoable deleted, nothing changed on the Windows \
             volume"),
        46 => check::record(NAME, false, "an operation did not come to what was expected - the WRONG lines say which"),
        _ => check::record(NAME, false, "it did not finish its steps"),
    }
}
