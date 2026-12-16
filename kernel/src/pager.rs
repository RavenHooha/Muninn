//! Reading back what scrolled off the screen.
//!
//! The boot prints more than a screenful and the screen has no memory of
//! what left the top. On a laptop that matters more than it sounds:
//! there is no serial port, so the screen is the only output there is,
//! and a measurement that scrolls past has effectively not been
//! reported. The log written to the stick has it, but reading that means
//! shutting the machine down and plugging the stick into another one.
//!
//! What this is not: scrollback in the console itself, where Page Up
//! from anywhere walks backwards. That needs the keyboard to deliver key
//! *codes* rather than characters, and right now every input path - USB,
//! the PS/2 controller, I2C and the serial line - hands up a `char` and
//! nothing else. Page Up is not a character. Plumbing a key enum through
//! three drivers is worth doing, and it is worth doing for arrow keys
//! and line editing at the same time rather than for this alone.
//!
//! So this pages through the transcript instead, driven by ordinary
//! characters, which works on every one of those buses without touching
//! any of them. The transcript is the same text the screen was shown -
//! `println!` and `serial_println!` both write to both - so paging
//! through it shows what was there and not an approximation of it.
//!
//! It draws into the console layer directly rather than printing, for
//! the obvious reason: printing the log would append it to the log.

use alloc::string::String;
use alloc::vec::Vec;

/// Wraps a line the way the console does, so a long line takes the same
/// number of rows here as it did when it was printed. Without this the
/// arithmetic is right about a screenful and wrong about which lines are
/// in it.
fn wrapped<'a>(line: &'a str, columns: usize, into: &mut Vec<&'a str>) {
    if columns == 0 {
        return;
    }
    if line.is_empty() {
        into.push("");
        return;
    }
    let mut rest = line;
    while !rest.is_empty() {
        // By bytes, stepping back to a character boundary: the log is
        // mostly ASCII and slicing mid-character would panic.
        let mut cut = columns.min(rest.len());
        while cut > 0 && !rest.is_char_boundary(cut) {
            cut -= 1;
        }
        if cut == 0 {
            break;
        }
        into.push(&rest[..cut]);
        rest = &rest[cut..];
    }
}

/// Shows `text`, a screenful at a time, starting at the end.
///
/// Returns when the reader leaves. The console is cleared on the way out
/// rather than restored, because what it held has gone - the layer this
/// drew into is the only copy of it.
pub fn show(text: &str) {
    let (width, height, cell_width, line_height) = crate::screen::geometry();
    if cell_width == 0 || line_height == 0 {
        crate::serial_println!("  no screen to page through");
        return;
    }
    const MARGIN: usize = 8;
    let columns = (width.saturating_sub(MARGIN * 2)) / cell_width;
    // One line held back for the status, so it never covers content.
    let rows = (height.saturating_sub(MARGIN * 2) / line_height).saturating_sub(1);
    if columns == 0 || rows == 0 {
        return;
    }

    let mut lines: Vec<&str> = Vec::new();
    for line in text.lines() {
        wrapped(line, columns, &mut lines);
    }
    if lines.is_empty() {
        return;
    }

    // Serial only - not `serial_println!`, which writes to the screen and
    // the transcript as well. A reader on a serial line already has the
    // whole scrollback in their own terminal and does not need this; what
    // they need is to know the shell is in here waiting for a key, and
    // which one gets them out.
    crate::serial_print!(
        "  paging {} lines, {} rows of {} columns - q to leave\r\n",
        lines.len(), rows, columns
    );

    let last_top = lines.len().saturating_sub(rows);
    let mut top = last_top;
    let mut dirty = true;

    loop {
        if dirty {
            let end = (top + rows).min(lines.len());
            let shown = &lines[top..end];
            let at = top + 1;
            let through = end;
            let status = alloc::format!(
                " {}-{} of {}   space/j forward  b/k back  g top  G end  q quit",
                at, through, lines.len()
            );
            crate::screen::paint_page(shown, &status, MARGIN, line_height);
            dirty = false;
        }

        let Some(key) = wait_for_key() else { break };
        let step = rows.saturating_sub(1).max(1);
        let before = top;
        match key {
            'q' | 'Q' | '\x1b' => break,
            ' ' | '\n' | '\r' | 'j' | 'f' => top = (top + step).min(last_top),
            'b' | 'k' | 'u' => top = top.saturating_sub(step),
            'g' => top = 0,
            'G' => top = last_top,
            // One line at a time, for reading something closely.
            '.' => top = (top + 1).min(last_top),
            ',' => top = top.saturating_sub(1),
            _ => {}
        }
        dirty = top != before;
    }

    crate::serial_print!("  done paging\r\n");
    crate::screen::reset_console();
}

/// Waits for a key. Gives up rather than spinning for ever, so a machine
/// left in here is not a machine that has to be reset.
fn wait_for_key() -> Option<char> {
    let deadline = crate::time::cycles() + crate::time::ms(120_000);
    loop {
        if let Some(c) = crate::input::key() {
            return Some(c);
        }
        if crate::time::cycles() > deadline {
            return None;
        }
        core::hint::spin_loop();
    }
}

/// The whole boot transcript, as the screen was shown it.
pub fn transcript() -> String {
    crate::serial::log_text()
}
