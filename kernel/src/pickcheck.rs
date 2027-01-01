//! The check that plays a person at the file picker.
//!
//! `PICKT.EXE` asks for a file every way a Windows program can, one
//! dialog after another, and each time the picker comes up this plays
//! what a person would do at it - arrows and Enter, a name typed, Escape,
//! a Y to "replace it?", two presses of the mouse on a row - on the desk,
//! as the keyboard and the mouse would. The program checks what each
//! dialog then told it and ends with 7 if all of it was right
//! (userland/pickertest/src/main.rs has the steps, and the two lists have
//! to agree: if they do not the check fails, which is the right outcome
//! for two things that must).
//!
//! A step begins when a window of a program that is not the asker comes
//! to the front - the picker is a program of its own, a new one each
//! time - and ends when the asker's window has the front back.

use crate::{check, commands, desk, screen, thread, time, usb, user, vfs};

const NAME: &str = "a file is chosen in the picker, and the program that asked is told which";
const PROGRAM: &str = "PICKT.EXE";

/// What a person does at one dialog.
enum Do {
    /// A key pressed and let go, by its scan code.
    Tap(u16),
    /// The same with Shift or Ctrl held.
    With(u16, u16),
    /// Letters typed.
    Type(&'static str),
    /// Two presses of the first button on a row of the list.
    TwiceOnRow(i32),
}

const DOWN: u16 = 0xE050;
const ENTER: u16 = 0x1C;
const ESCAPE: u16 = 0x01;
const BACKSPACE: u16 = 0x0E;
const SHIFT: u16 = 0x2A;
const CONTROL: u16 = 0x1D;
const A: u16 = 0x1E;

/// Each dialog's piece, in the order the program asks.
const PIECE: [&[Do]; 16] = [
    // One file, by the arrows: past the folder, onto the first file.
    &[Do::Tap(DOWN), Do::Tap(DOWN), Do::Tap(ENTER)],
    // Nothing.
    &[Do::Tap(ESCAPE)],
    // A name that is not there, which is refused; then one that is.
    &[Do::Type("nope"), Do::Tap(ENTER), Do::Tap(BACKSPACE), Do::Tap(BACKSPACE), Do::Tap(BACKSPACE), Do::Tap(BACKSPACE),
      Do::Type("gamma.log"), Do::Tap(ENTER)],
    // Two files: the first, and with Shift the one after.
    &[Do::Tap(DOWN), Do::Tap(DOWN), Do::With(SHIFT, DOWN), Do::Tap(ENTER)],
    // Saving under the name the program began with.
    &[Do::Tap(ENTER)],
    // Saving over a file: asked, no; asked again, yes.
    &[Do::Tap(ENTER), Do::Type("n"), Do::Tap(ENTER), Do::Type("y")],
    // A name longer than the program's buffer.
    &[Do::Type("longname"), Do::Tap(ENTER)],
    // The ANSI call.
    &[Do::Tap(DOWN), Do::Tap(DOWN), Do::Tap(ENTER)],
    // By the mouse: the third row, twice.
    &[Do::TwiceOnRow(2)],
    // The object: a folder typed and gone into, and the file in it.
    &[Do::Type("sub"), Do::Tap(ENTER), Do::Tap(DOWN), Do::Tap(ENTER)],
    // Every file shown.
    &[Do::With(CONTROL, A), Do::Tap(ENTER)],
    // A folder: the one lit, chosen with Ctrl+Enter.
    &[Do::Tap(DOWN), Do::With(CONTROL, ENTER)],
    // Saving, by the object.
    &[Do::Tap(ENTER)],
    // Nothing.
    &[Do::Tap(ESCAPE)],
    // A choice the program refuses once, made again.
    &[Do::Tap(DOWN), Do::Tap(DOWN), Do::Tap(ENTER), Do::Tap(ENTER)],
    // A name typed in a folder on the Windows volume, which is only
    // read: refused, so the picker is still there to be told no. (On a
    // machine with no such volume the name is taken and the picker gone
    // by the time of the Escape, which then means nothing to anybody.)
    &[Do::Type("x"), Do::Tap(ENTER), Do::Tap(ESCAPE)],
    // The last dialog the program closes itself: nobody does anything
    // at it.
];

/// The scan code of a letter a name here is typed with.
fn scan_of(letter: u8) -> u16 {
    const ROWS: [(&[u8], u16); 3] = [(b"qwertyuiop", 0x10), (b"asdfghjkl", 0x1E), (b"zxcvbnm", 0x2C)];
    if letter == b'.' {
        return 0x34;
    }
    for (row, first) in ROWS {
        if let Some(at) = row.iter().position(|&l| l == letter) {
            return first + at as u16;
        }
    }
    0
}

// Where the picker draws its list, from the corner of its window
// (userland/picker/src/look.rs): the first row's top, a row's height, and
// a place across a row that is inside a name.
const LIST_TOP: i32 = 106;
const ROW: i32 = 24;
const IN_NAME: i32 = 230;

pub fn run() {
    crate::serial_println!("");
    crate::serial_println!("  ---- the file picker ----");
    if vfs::read(PROGRAM).is_none() || vfs::read("PICKER.EXE").is_none() {
        check::absent(NAME, "PICKT.EXE and PICKER.EXE are not both on this disk");
        return;
    }
    let (screen_w, screen_h) = screen::dimensions();
    if commands::desktop_routes_input() || screen_w < 900 || screen_h < 600 {
        check::absent(NAME, "the piece is written for the bare console, and a screen the picker fits on");
        return;
    }
    let Some(slot) = (unsafe { user::spawn_process(PROGRAM, PROGRAM) }) else {
        check::record(NAME, false, "it would not start");
        return;
    };
    // Its own window in front is the program ready.
    let began = time::cycles();
    let (asker_window, asker) = loop {
        if let Some(front) = desk::front() {
            break front;
        }
        if thread::finished(slot) || time::ms_since(began) > 15_000 {
            check::record(NAME, false, "the program's window never came to the front");
            return;
        }
        thread::yield_now();
    };
    let had_pointer = desk::pointer_at().2;
    let mut why = None;
    for (n, piece) in PIECE.iter().enumerate() {
        // The picker, up: a window in front that is not the asker's.
        let began = time::cycles();
        let (window, picker) = loop {
            match desk::front() {
                Some((window, owner)) if owner != asker => break (window, owner),
                _ if thread::finished(slot) || time::ms_since(began) > 20_000 => {
                    crate::serial_println!("  the picker did not come up for dialog {}", n + 1);
                    why = Some("the picker did not come up for one of the dialogs");
                    break (0, asker);
                }
                _ => thread::yield_now(),
            }
        };
        if why.is_some() {
            break;
        }
        let up = || desk::front().is_some_and(|f| f.1 == picker);
        // Each thing done waits for the picker to have taken it and come
        // back to wait for the next, so that two are never one to it.
        let settle = || {
            let began = time::cycles();
            let (_, asked) = desk::settled(picker);
            while time::ms_since(began) < 3000 && up() {
                let (empty, now) = desk::settled(picker);
                if empty && now >= asked + 6 {
                    break;
                }
                thread::yield_now();
            }
        };
        settle();
        // The picker is for the asker's window, and stays above it: the
        // asker's window is brought to the front, as its program might
        // or a press on its frame would, and what is on top where the
        // two overlap must still be the picker. And the picker must have
        // the keyboard back without anybody pressing on it: the asking
        // window is disabled, and the library that asked tells the
        // picker to come forward when it finds that window in front.
        if n == 0 {
            let middle = crate::window::place(asker_window).map(|(x, y, w, h)| (x + w as i32 / 2, y + h as i32 / 2));
            let covers = |at: (i32, i32)| crate::window::place(window)
                .is_some_and(|(x, y, w, h)| at.0 >= x && at.1 >= y && at.0 < x + w as i32 && at.1 < y + h as i32);
            if let Some(at) = middle.filter(|at| covers(*at)) {
                crate::window::bring_front(asker_window, asker);
                let on_top = crate::window::at(at.0 as usize, at.1 as usize);
                if on_top != Some((window, picker)) {
                    crate::serial_println!("  with the asking window brought to the front, {:?} was on top of it and not the picker", on_top);
                    why = Some("the picker went under the window it was for when that was brought to the front");
                    break;
                }
                // The asker's own thread takes the front it was given when
                // it next looks - which may be after the picker has come
                // forward, and is then a second taking - and the library
                // hands it on each time it finds it so. All of that has
                // to be over before a key is sent: the picker in front,
                // and still in front after the asker has come round to
                // its messages several times with nothing to do.
                let began = time::cycles();
                let mut calm = false;
                while !calm && time::ms_since(began) < 8000 {
                    let (_, asked) = desk::settled(asker);
                    let waited = time::cycles();
                    while desk::settled(asker).1 < asked + 12 && time::ms_since(waited) < 2000 {
                        thread::yield_now();
                    }
                    calm = up() && desk::settled(asker).0;
                    if calm {
                        // And once more round, to see that it stays.
                        let (_, asked) = desk::settled(asker);
                        let waited = time::cycles();
                        while desk::settled(asker).1 < asked + 12 && time::ms_since(waited) < 2000 {
                            thread::yield_now();
                        }
                        calm = up();
                    }
                }
                if !up() {
                    crate::serial_println!("  the asking window kept the front, and the keys with it");
                    why = Some("the picker did not come forward when the window it was for was brought to the front");
                    break;
                }
            }
            settle();
        }
        let key = |scan: u16, down: bool| {
            desk::key(scan, down, false);
            settle();
        };
        let tap = |scan: u16| {
            key(scan, true);
            key(scan, false);
        };
        let mouse = |dx: i32, dy: i32, buttons: u8| {
            desk::pointer(usb::Step { dx, dy, wheel: 0, buttons }, None);
            settle();
        };
        for what in piece.iter() {
            match *what {
                Do::Tap(scan) => tap(scan),
                Do::With(held, scan) => {
                    key(held, true);
                    tap(scan);
                    key(held, false);
                }
                Do::Type(text) => text.bytes().for_each(|letter| tap(scan_of(letter))),
                Do::TwiceOnRow(row) => {
                    let Some((x, y, _, _)) = crate::window::place(window) else { continue };
                    let (px, py, _) = desk::pointer_at();
                    mouse(x + IN_NAME - px, y + LIST_TOP + row * ROW + ROW / 2 - py, 0);
                    for _ in 0..2 {
                        mouse(0, 0, 1);
                        mouse(0, 0, 0);
                    }
                }
            }
        }
        // And gone again: the asker has the front back.
        let began = time::cycles();
        while up() && !thread::finished(slot) {
            if time::ms_since(began) > 15_000 {
                crate::serial_println!("  the picker was still up after what was done at dialog {}", n + 1);
                why = Some("the picker stayed up after a dialog's piece was played");
                break;
            }
            thread::yield_now();
        }
        if why.is_some() {
            break;
        }
    }
    let waited = time::cycles();
    while !thread::finished(slot) && time::ms_since(waited) < if why.is_some() { 2000 } else { 30_000 } {
        thread::yield_now();
    }
    if !had_pointer {
        desk::put_pointer_away();
    }
    if let Some(why) = why {
        check::record(NAME, false, why);
        return;
    }
    if !thread::finished(slot) {
        check::record(NAME, false, "the program did not end after its last dialog");
        return;
    }
    match thread::status(slot) {
        7 => check::record(NAME, true,
            "GetOpenFileName and GetSaveFileName, wide and ANSI, and the dialog objects: one file, several, a folder, \
             a name typed, a name that is not there refused, a file replaced only after a yes, a buffer too small, \
             a cancel, the mouse, a listener's refusal, a folder nothing can be saved in, and a dialog the program \
             closes - with the asking window \
             disabled while each was up, and under the picker when brought to the front"),
        46 => check::record(NAME, false, "a dialog's answer was not the one expected - the lines above say which"),
        other => {
            crate::serial_println!("  it ended with {}", other);
            check::record(NAME, false, "the program ended for its own reason");
        }
    }
}
