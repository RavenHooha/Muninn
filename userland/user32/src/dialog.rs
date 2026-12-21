//! Dialogs: a template, some controls, and a loop that waits for an
//! answer.
//!
//! This is the subsystem PuTTY's import table pointed at - ninety-odd
//! names that are really one thing. A Windows program does not draw its
//! settings box; it describes it, in a template compiled into the
//! program, and hands the description to `DialogBoxParam`. Something
//! then has to read that description, build the controls it names, draw
//! them, take the clicks and the typing, and tell the program what
//! happened in the language it expects. That something is this file.
//!
//! ## What a control is here
//!
//! Not a window. On Windows every button is a window with its own
//! procedure, and that is how a button gets its behaviour; here a
//! control is a rectangle in its dialog's own pixels, with a class that
//! says how to draw it and how it answers. The dialog owns one kernel
//! window and paints everything into it.
//!
//! That choice is worth stating because it is visible: a program that
//! subclasses a button - replaces its window procedure to change how it
//! behaves - will not get its procedure called, because there is no
//! window there to subclass. Programs that only create controls,
//! address them by id and read their state, which is nearly all of
//! them, cannot tell the difference.
//!
//! ## Dialog units
//!
//! A template measures in dialog units, not pixels, because the font is
//! not known when the dialog is designed: four horizontal units are one
//! average character wide and eight vertical units are one line tall.
//! This machine has one font and it is larger than the one dialogs were
//! drawn for, so a dialog comes out bigger here than on Windows. It
//! comes out *proportionally* right, which is what the unit is for.


use crate::{
    muninn_window, window_index, Handle, Msg, LOCATE,
    MAKE, MAX_WINDOWS, PRESENT, REFUSED, RELEASE, SHOW, WINDOW_DIRTY,
    WINDOW_MARK, WINDOW_PROCS,
};

#[link(name = "gdi32", kind = "raw-dylib")]
unsafe extern "system" {
    fn muninn_fill(dc: Handle, x: i32, y: i32, w: i32, h: i32, colour: u32) -> i32;
    fn SetTextColor(dc: Handle, colour: u32) -> u32;
    fn SetBkColor(dc: Handle, colour: u32) -> u32;
    fn SetBkMode(dc: Handle, mode: i32) -> i32;
    fn TextOutA(dc: Handle, x: i32, y: i32, text: *const u8, count: i32) -> i32;
    fn GetTextMetricsA(dc: Handle, tm: *mut u8) -> i32;
}

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn SwitchToThread() -> i32;
}

// ---- the messages this file speaks ----------------------------------

pub const WM_SETFOCUS: u32 = 0x0007;
pub const WM_KILLFOCUS: u32 = 0x0008;
pub const WM_CLOSE: u32 = 0x0010;
pub const WM_SETTEXT: u32 = 0x000C;
pub const WM_GETTEXT: u32 = 0x000D;
pub const WM_GETTEXTLENGTH: u32 = 0x000E;
pub const WM_INITDIALOG: u32 = 0x0110;
pub const WM_COMMAND: u32 = 0x0111;
pub const BM_GETCHECK: u32 = 0x00F0;
pub const BM_SETCHECK: u32 = 0x00F1;
pub const LB_ADDSTRING: u32 = 0x0180;
pub const LB_RESETCONTENT: u32 = 0x0184;
pub const LB_GETCURSEL: u32 = 0x0188;
pub const LB_SETCURSEL: u32 = 0x0186;
pub const LB_GETCOUNT: u32 = 0x018B;
pub const LB_GETTEXT: u32 = 0x0189;
pub const CB_ADDSTRING: u32 = 0x0143;
pub const CB_RESETCONTENT: u32 = 0x014B;
pub const CB_GETCURSEL: u32 = 0x0147;
pub const CB_SETCURSEL: u32 = 0x014E;
pub const CB_GETCOUNT: u32 = 0x0146;

const BN_CLICKED: u32 = 0;
const EN_CHANGE: u32 = 0x0300;
const LBN_SELCHANGE: u32 = 1;

pub const IDOK: u16 = 1;
pub const IDCANCEL: u16 = 2;

// ---- what a dialog is made of ---------------------------------------

const CLASS_BUTTON: u8 = 1;
const CLASS_EDIT: u8 = 2;
const CLASS_STATIC: u8 = 3;
const CLASS_LISTBOX: u8 = 4;
const CLASS_SCROLLBAR: u8 = 5;
const CLASS_COMBOBOX: u8 = 6;

/// Which kind of button, out of the low nibble of its style.
const BS_PUSHBUTTON: u32 = 0;
const BS_CHECKBOX: u32 = 2;
const BS_AUTOCHECKBOX: u32 = 3;
const BS_RADIOBUTTON: u32 = 4;
const BS_GROUPBOX: u32 = 7;
const BS_AUTORADIOBUTTON: u32 = 9;

const WS_VISIBLE: u32 = 0x1000_0000;
const WS_DISABLED: u32 = 0x0800_0000;
const WS_TABSTOP: u32 = 0x0001_0000;

const TEXT_MAX: usize = 128;
const MAX_CONTROLS: usize = 128;
const MAX_DIALOGS: usize = 4;
const MAX_ITEMS: usize = 192;
const ITEM_MAX: usize = 64;

#[derive(Clone, Copy)]
struct Control {
    used: bool,
    dialog: usize,
    id: u16,
    class: u8,
    style: u32,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    text: [u8; TEXT_MAX],
    len: usize,
    checked: bool,
    enabled: bool,
    pressed: bool,
    /// For lists: where this control's items start in the shared pool,
    /// how many there are, and which is chosen.
    items_at: usize,
    items: usize,
    chosen: i32,
}

impl Control {
    const EMPTY: Control = Control {
        used: false,
        dialog: 0,
        id: 0,
        class: 0,
        style: 0,
        x: 0,
        y: 0,
        w: 0,
        h: 0,
        text: [0; TEXT_MAX],
        len: 0,
        checked: false,
        enabled: true,
        pressed: false,
        items_at: usize::MAX,
        items: 0,
        chosen: -1,
    };
}

#[derive(Clone, Copy)]
struct Dialog {
    used: bool,
    window: usize,
    proc_: usize,
    result: isize,
    ended: bool,
    focus: usize,
    modal: bool,
}

impl Dialog {
    const EMPTY: Dialog = Dialog {
        used: false,
        window: 0,
        proc_: 0,
        result: 0,
        ended: false,
        focus: usize::MAX,
        modal: false,
    };
}

static mut CONTROLS: [Control; MAX_CONTROLS] =
    [Control::EMPTY; MAX_CONTROLS];
static mut DIALOGS: [Dialog; MAX_DIALOGS] = [Dialog::EMPTY; MAX_DIALOGS];
/// One pool of strings for every list in every dialog, handed out in
/// order. A dialog that is closed and opened again starts a new run;
/// the pool is reset when no dialog is left.
static mut ITEM_POOL: [[u8; ITEM_MAX]; MAX_ITEMS] =
    [[0; ITEM_MAX]; MAX_ITEMS];
static mut ITEM_NEXT: usize = 0;

/// Controls are handles too, with their own mark so a window and a
/// control can never be mistaken for one another.
pub const CONTROL_MARK: usize = 0x1400_0000;

pub fn control_index(h: Handle) -> Option<usize> {
    let v = h as usize;
    if v & 0xFF00_0000 != CONTROL_MARK {
        return None;
    }
    let i = v & 0xFFFF;
    if i < MAX_CONTROLS { Some(i) } else { None }
}

fn control_handle(i: usize) -> Handle {
    (CONTROL_MARK | i) as Handle
}

// ---- the colours a dialog is drawn in -------------------------------
//
// COLORREF is blue-green-red, so these read backwards from the names
// and are written as one hex number each rather than assembled, to
// keep the order in one place instead of at every use.

const FACE: u32 = 0x00F0_F0F0;
const TEXT: u32 = 0x0000_0000;
const GREY_TEXT: u32 = 0x0080_8080;
const SHADOW: u32 = 0x0080_8080;
const HILIGHT: u32 = 0x00FF_FFFF;
const BUTTON_FACE: u32 = 0x00E1_E1E1;
const BUTTON_DOWN: u32 = 0x00CC_CCCC;
const FIELD: u32 = 0x00FF_FFFF;
const SELECTED: u32 = 0x00D7_7800;
const SELECTED_TEXT: u32 = 0x00FF_FFFF;
const FOCUS_EDGE: u32 = 0x00C0_6000;

/// The font's cell, which every measurement here is in terms of.
fn cell(dc: Handle) -> (i32, i32) {
    let mut tm = [0u8; 64];
    unsafe {
        if GetTextMetricsA(dc, tm.as_mut_ptr()) == 0 {
            return (8, 16);
        }
        let h = (tm.as_ptr() as *const i32).read_unaligned();
        let ave = (tm.as_ptr().add(20) as *const i32).read_unaligned();
        (ave.max(1), h.max(1))
    }
}

/// Dialog units into pixels, which is the whole arithmetic of a
/// template: four across to a character, eight down to a line.
fn du_x(v: i32, base_x: i32) -> i32 {
    v * base_x / 4
}

fn du_y(v: i32, base_y: i32) -> i32 {
    v * base_y / 8
}

// ---- reading a template ---------------------------------------------

/// A walker over a template, since every field is "whatever is next"
/// and several of them are variable length.
struct Reader {
    /// Where the template began. Alignment is counted from here
    /// rather than from address zero, because a template built in
    /// memory need not itself sit on a four-byte boundary and the
    /// compiler that wrote it counted from its own first byte.
    base: *const u8,
    at: *const u8,
    end: *const u8,
}

impl Reader {
    fn u16(&mut self) -> u16 {
        unsafe {
            if self.at.add(2) > self.end {
                return 0;
            }
            let v = (self.at as *const u16).read_unaligned();
            self.at = self.at.add(2);
            v
        }
    }

    fn u32(&mut self) -> u32 {
        let lo = self.u16() as u32;
        let hi = self.u16() as u32;
        lo | (hi << 16)
    }

    fn i16(&mut self) -> i32 {
        self.u16() as i16 as i32
    }

    /// The template's strings are UTF-16 and this font is drawn from
    /// bytes, so anything outside the first hundred and twenty-eight
    /// characters becomes a question mark rather than half of itself.
    fn text(&mut self, into: &mut [u8; TEXT_MAX]) -> usize {
        let mut n = 0;
        loop {
            let c = self.u16();
            if c == 0 {
                break;
            }
            if n + 1 < TEXT_MAX {
                into[n] = if c < 0x80 { c as u8 } else { b'?' };
                n += 1;
            }
        }
        into[n.min(TEXT_MAX - 1)] = 0;
        n
    }

    /// A name that may be a string, an ordinal, or nothing at all -
    /// the shape the template uses for menus, classes and titles.
    /// Returns the ordinal when it was one.
    fn name(&mut self, into: &mut [u8; TEXT_MAX]) -> (u16, usize) {
        unsafe {
            if self.at.add(2) > self.end {
                return (0, 0);
            }
            let peek = (self.at as *const u16).read_unaligned();
            if peek == 0 {
                self.at = self.at.add(2);
                into[0] = 0;
                (0, 0)
            } else if peek == 0xFFFF {
                self.at = self.at.add(2);
                let ord = self.u16();
                into[0] = 0;
                (ord, 0)
            } else {
                let n = self.text(into);
                (0, n)
            }
        }
    }

    fn align(&mut self) {
        let off = self.at as usize - self.base as usize;
        let up = (off + 3) & !3;
        unsafe {
            self.at = self.at.add(up - off);
        }
    }
}

/// Which built-in class an ordinal or a name means.
fn class_of(ordinal: u16, name: &[u8; TEXT_MAX], named: usize) -> u8 {
    if ordinal != 0 {
        return match ordinal {
            0x80 => CLASS_BUTTON,
            0x81 => CLASS_EDIT,
            0x82 => CLASS_STATIC,
            0x83 => CLASS_LISTBOX,
            0x84 => CLASS_SCROLLBAR,
            0x85 => CLASS_COMBOBOX,
            _ => CLASS_STATIC,
        };
    }
    let same = |want: &[u8]| -> bool {
        if named != want.len() {
            return false;
        }
        for i in 0..named {
            if name[i].to_ascii_lowercase() != want[i] {
                return false;
            }
        }
        true
    };
    if same(b"button") {
        CLASS_BUTTON
    } else if same(b"edit") {
        CLASS_EDIT
    } else if same(b"listbox") {
        CLASS_LISTBOX
    } else if same(b"combobox") {
        CLASS_COMBOBOX
    } else if same(b"scrollbar") {
        CLASS_SCROLLBAR
    } else {
        CLASS_STATIC
    }
}

// ---- building one ----------------------------------------------------

fn free_dialog() -> Option<usize> {
    unsafe {
        for i in 0..MAX_DIALOGS {
            if !(&raw const DIALOGS as *const Dialog).add(i).read().used {
                return Some(i);
            }
        }
        None
    }
}

fn free_control() -> Option<usize> {
    unsafe {
        for i in 0..MAX_CONTROLS {
            if !(&raw const CONTROLS as *const Control).add(i).read().used {
                return Some(i);
            }
        }
        None
    }
}

fn with_control<T>(i: usize, f: impl FnOnce(&mut Control) -> T) -> Option<T> {
    if i >= MAX_CONTROLS {
        return None;
    }
    unsafe {
        let at = (&raw mut CONTROLS as *mut Control).add(i);
        if !(*at).used {
            return None;
        }
        Some(f(&mut *at))
    }
}

fn with_dialog<T>(i: usize, f: impl FnOnce(&mut Dialog) -> T) -> Option<T> {
    if i >= MAX_DIALOGS {
        return None;
    }
    unsafe {
        let at = (&raw mut DIALOGS as *mut Dialog).add(i);
        if !(*at).used {
            return None;
        }
        Some(f(&mut *at))
    }
}

/// Which dialog a window handle belongs to.
pub(crate) fn dialog_of_window(window: Handle) -> Option<usize> {
    let i = window_index(window)?;
    unsafe {
        for d in 0..MAX_DIALOGS {
            let at = (&raw const DIALOGS as *const Dialog).add(d).read();
            if at.used && at.window == i {
                return Some(d);
            }
        }
    }
    None
}

/// Reads a template and makes everything it describes.
unsafe fn build(template: *const u8, proc_: usize, modal: bool)
    -> Option<usize>
{
    unsafe {
        let mut r = Reader { base: template, at: template, end: template.add(1 << 16) };
        let first = (template as *const u16).read_unaligned();
        let second = (template.add(2) as *const u16).read_unaligned();
        let extended = first == 1 && second == 0xFFFF;

        let style;
        let count;
        let (dx, dy, dcx, dcy);
        if extended {
            let _ver = r.u16();
            let _sig = r.u16();
            let _help = r.u32();
            let _ex = r.u32();
            style = r.u32();
            count = r.u16() as usize;
            dx = r.i16();
            dy = r.i16();
            dcx = r.i16();
            dcy = r.i16();
        } else {
            style = r.u32();
            let _ex = r.u32();
            count = r.u16() as usize;
            dx = r.i16();
            dy = r.i16();
            dcx = r.i16();
            dcy = r.i16();
        }
        let _ = (dx, dy);

        // Menu, class and title, each of which may be absent.
        let mut scratch = [0u8; TEXT_MAX];
        let _menu = r.name(&mut scratch);
        let _class = r.name(&mut scratch);
        let _title = r.text(&mut scratch);

        // DS_SETFONT (0x40) or DS_SHELLFONT: the font is described and
        // then ignored, because there is one font here. The fields
        // still have to be stepped over or every control after them
        // reads as nonsense.
        const DS_SETFONT: u32 = 0x40;
        if style & DS_SETFONT != 0 {
            let _points = r.u16();
            if extended {
                let _weight = r.u16();
                let _italic_charset = r.u16();
            }
            let mut face = [0u8; TEXT_MAX];
            let _ = r.text(&mut face);
        }

        // The dialog's own window, sized from its units.
        let probe = MAKE;
        let _ = probe;
        let slot = free_dialog()?;
        // A dialog is measured against the font, so the font has to be
        // asked before the window exists - any device context will do,
        // since there is one font.
        let (base_x, base_y) = cell(core::ptr::null_mut());
        let w = du_x(dcx, base_x).max(64);
        let h = du_y(dcy, base_y).max(48);

        let handle = muninn_window(MAKE, 64, 64,
                                   (w as u64 & 0xFFFF)
                                   | ((h as u64 & 0xFFFF) << 16));
        if handle == REFUSED || handle as usize >= MAX_WINDOWS {
            return None;
        }
        let window = handle as usize;
        (&raw mut WINDOW_PROCS as *mut usize).add(window).write(0);
        (&raw mut WINDOW_DIRTY as *mut bool).add(window).write(true);

        (&raw mut DIALOGS as *mut Dialog).add(slot).write(Dialog {
            used: true,
            window,
            proc_,
            result: 0,
            ended: false,
            focus: usize::MAX,
            modal,
        });

        // And every control it names.
        for _ in 0..count {
            r.align();
            let (cstyle, cx, cy, ccx, ccy, id);
            if extended {
                let _help = r.u32();
                let _ex = r.u32();
                cstyle = r.u32();
                cx = r.i16();
                cy = r.i16();
                ccx = r.i16();
                ccy = r.i16();
                id = r.u32() as u16;
            } else {
                cstyle = r.u32();
                let _ex = r.u32();
                cx = r.i16();
                cy = r.i16();
                ccx = r.i16();
                ccy = r.i16();
                id = r.u16();
            }
            let mut class_name = [0u8; TEXT_MAX];
            let (ord, named) = r.name(&mut class_name);
            let mut text = [0u8; TEXT_MAX];
            let (_tord, tlen) = r.name(&mut text);
            // The size word counts itself, so the data past it is two
            // bytes shorter than it says.
            let extra = r.u16() as usize;
            if extra > 2 {
                r.at = r.at.add(extra - 2);
            }

            let Some(ci) = free_control() else { continue };
            let mut made = Control::EMPTY;
            made.used = true;
            made.dialog = slot;
            made.id = id;
            made.class = class_of(ord, &class_name, named);
            made.style = cstyle;
            made.x = du_x(cx, base_x);
            made.y = du_y(cy, base_y);
            made.w = du_x(ccx, base_x);
            made.h = du_y(ccy, base_y);
            made.text = text;
            made.len = tlen;
            made.enabled = cstyle & WS_DISABLED == 0;
            (&raw mut CONTROLS as *mut Control).add(ci).write(made);
        }
        Some(slot)
    }
}

// ---- drawing ---------------------------------------------------------

/// A one-pixel outline, as four fills. `muninn_fill` takes a
/// position and a size rather than two corners, which is the one
/// place in this file where those two conventions meet.
fn edge(dc: Handle, x: i32, y: i32, w: i32, h: i32, colour: u32) {
    unsafe {
        muninn_fill(dc, x, y, w, 1, colour);
        muninn_fill(dc, x, y + h - 1, w, 1, colour);
        muninn_fill(dc, x, y, 1, h, colour);
        muninn_fill(dc, x + w - 1, y, 1, h, colour);
    }
}

/// The same outline, for anything outside this file that draws one.
pub fn outline(dc: Handle, x: i32, y: i32, w: i32, h: i32, colour: u32) {
    edge(dc, x, y, w, h, colour);
}

/// A filled rectangle given as two corners, which is how the rest of
/// this file thinks about them.
fn box_(dc: Handle, l: i32, t: i32, r: i32, b: i32, colour: u32) {
    unsafe {
        muninn_fill(dc, l, t, (r - l).max(0), (b - t).max(0), colour);
    }
}

fn write(dc: Handle, x: i32, y: i32, text: &[u8], len: usize, colour: u32) {
    unsafe {
        SetTextColor(dc, colour);
        SetBkMode(dc, 1); // TRANSPARENT
        TextOutA(dc, x, y, text.as_ptr(), len as i32);
    }
}

fn paint(d: usize) {
    unsafe {
        let Some(dlg) = with_dialog(d, |x| *x) else { return };
        let at = muninn_window(LOCATE, dlg.window as u64, 0, 0);
        if at == REFUSED {
            return;
        }
        let dc = at as Handle;
        let (base_x, base_y) = cell(dc);
        let line = base_y;

        // The dialog's face, then every control over it.
        box_(dc, 0, 0, 1 << 15, 1 << 15, FACE);

        for i in 0..MAX_CONTROLS {
            let c = (&raw const CONTROLS as *const Control).add(i).read();
            if !c.used || c.dialog != d || c.style & WS_VISIBLE == 0 {
                continue;
            }
            let focused = dlg.focus == i;
            let ink = if c.enabled { TEXT } else { GREY_TEXT };
            match c.class {
                CLASS_BUTTON => {
                    let kind = c.style & 0xF;
                    match kind {
                        BS_GROUPBOX => {
                            edge(dc, c.x, c.y + line / 2, c.w,
                                 c.h - line / 2, SHADOW);
                            // The label sits over the top edge, with
                            // the face showing through behind it.
                            box_(dc, c.x + base_x, c.y,
                                        c.x + base_x
                                        + (c.len as i32 + 1) * base_x,
                                        c.y + line, FACE);
                            write(dc, c.x + base_x + base_x / 2, c.y,
                                  &c.text, c.len, ink);
                        }
                        BS_CHECKBOX | BS_AUTOCHECKBOX
                        | BS_RADIOBUTTON | BS_AUTORADIOBUTTON => {
                            let side = line.min(c.h) - 2;
                            let top = c.y + (c.h - side) / 2;
                            box_(dc, c.x, top, c.x + side,
                                 top + side, FIELD);
                            edge(dc, c.x, top, side, side,
                                 if focused { FOCUS_EDGE } else { SHADOW });
                            if c.checked {
                                // A radio's mark is round in spirit and
                                // square in fact; a check's fills more
                                // of the box. Both read at a glance,
                                // which is what the mark is for.
                                let inset = if kind == BS_RADIOBUTTON
                                    || kind == BS_AUTORADIOBUTTON
                                {
                                    side / 3
                                } else {
                                    side / 4
                                };
                                box_(dc, c.x + inset, top + inset,
                                     c.x + side - inset,
                                     top + side - inset, TEXT);
                            }
                            write(dc, c.x + side + base_x / 2,
                                  c.y + (c.h - line) / 2,
                                  &c.text, c.len, ink);
                        }
                        _ => {
                            let face = if c.pressed {
                                BUTTON_DOWN
                            } else {
                                BUTTON_FACE
                            };
                            box_(dc, c.x, c.y, c.x + c.w,
                                        c.y + c.h, face);
                            edge(dc, c.x, c.y, c.w, c.h,
                                 if focused { FOCUS_EDGE } else { SHADOW });
                            // Centred, and nudged down-right while
                            // held, which is the whole animation a
                            // push button has ever had.
                            let tw = c.len as i32 * base_x;
                            let nudge = if c.pressed { 1 } else { 0 };
                            write(dc,
                                  c.x + (c.w - tw) / 2 + nudge,
                                  c.y + (c.h - line) / 2 + nudge,
                                  &c.text, c.len, ink);
                        }
                    }
                }
                CLASS_EDIT => {
                    box_(dc, c.x, c.y, c.x + c.w, c.y + c.h, FIELD);
                    edge(dc, c.x, c.y, c.w, c.h,
                         if focused { FOCUS_EDGE } else { SHADOW });
                    write(dc, c.x + 2, c.y + (c.h - line) / 2,
                          &c.text, c.len, ink);
                    if focused {
                        // The caret, drawn rather than blinked: a
                        // blink needs a timer this loop does not run,
                        // and a steady bar still says where typing
                        // lands.
                        let at_x = c.x + 2 + c.len as i32 * base_x;
                        box_(dc, at_x, c.y + 2, at_x + 1,
                                    c.y + c.h - 2, TEXT);
                    }
                }
                CLASS_LISTBOX | CLASS_COMBOBOX => {
                    let rows = if c.class == CLASS_COMBOBOX {
                        1
                    } else {
                        (c.h / line).max(1)
                    };
                    box_(dc, c.x, c.y, c.x + c.w, c.y + c.h, FIELD);
                    edge(dc, c.x, c.y, c.w, c.h,
                         if focused { FOCUS_EDGE } else { SHADOW });
                    let first = if c.class == CLASS_COMBOBOX {
                        c.chosen.max(0) as usize
                    } else {
                        0
                    };
                    for row in 0..rows {
                        let n = first + row as usize;
                        if n >= c.items {
                            break;
                        }
                        let item = (&raw const ITEM_POOL
                                    as *const [u8; ITEM_MAX])
                            .add(c.items_at + n)
                            .read();
                        let len = item.iter().position(|&b| b == 0)
                            .unwrap_or(ITEM_MAX);
                        let y = c.y + 1 + row * line;
                        let picked = c.chosen >= 0
                            && c.chosen as usize == n
                            && c.class == CLASS_LISTBOX;
                        if picked {
                            box_(dc, c.x + 1, y, c.x + c.w - 1,
                                        y + line, SELECTED);
                        }
                        write(dc, c.x + 2, y, &item, len,
                              if picked { SELECTED_TEXT } else { ink });
                    }
                    if c.class == CLASS_COMBOBOX {
                        // The arrow a combo box wears, as a block: the
                        // font has no triangle and a drawn one at this
                        // size is three pixels of guesswork.
                        let b = c.x + c.w - line;
                        box_(dc, b, c.y + 1, c.x + c.w - 1,
                                    c.y + c.h - 1, BUTTON_FACE);
                        box_(dc, b + base_x / 2,
                                    c.y + c.h / 2 - 1,
                                    c.x + c.w - 1 - base_x / 2,
                                    c.y + c.h / 2 + 1, TEXT);
                    }
                }
                CLASS_SCROLLBAR => {
                    box_(dc, c.x, c.y, c.x + c.w, c.y + c.h,
                                BUTTON_FACE);
                    edge(dc, c.x, c.y, c.w, c.h, SHADOW);
                }
                _ => {
                    // Static text, which is most of a dialog.
                    let _ = HILIGHT;
                    write(dc, c.x, c.y, &c.text, c.len, ink);
                }
            }
        }
        muninn_window(PRESENT, dlg.window as u64, 0, 0);
        // Painted, so no longer owed a paint. Without this the message
        // loop offered WM_PAINT for the dialog's window forever, to a
        // window with no procedure to take it.
        (&raw mut WINDOW_DIRTY as *mut bool).add(dlg.window).write(false);
    }
}

/// Paints every dialog whose window has been marked dirty. The message
/// loop calls this before it looks for windows to offer WM_PAINT to,
/// because a dialog's window has no procedure of its own.
pub(crate) fn repaint_dirty() {
    unsafe {
        for d in 0..MAX_DIALOGS {
            let Some(window) = with_dialog(d, |x| x.window) else { continue };
            if (&raw const WINDOW_DIRTY as *const bool).add(window).read() {
                paint(d);
            }
        }
    }
}

/// Shows or hides a control, which is a bit in its style and a repaint
/// of the dialog it sits in. True when the handle was a control's.
pub(crate) fn show_control(window: Handle, visible: bool) -> bool {
    let Some(i) = control_index(window) else { return false };
    let d = with_control(i, |c| {
        if visible { c.style |= WS_VISIBLE } else { c.style &= !WS_VISIBLE }
        c.dialog
    });
    if let Some(d) = d {
        if let Some(w) = with_dialog(d, |x| x.window) {
            unsafe { (&raw mut WINDOW_DIRTY as *mut bool).add(w).write(true) };
        }
    }
    true
}

/// Takes a dialog down by its window, for `DestroyWindow`. True when
/// the window was a dialog's.
pub(crate) unsafe fn destroy_window(window: Handle) -> bool {
    let Some(d) = dialog_of_window(window) else { return false };
    destroy(d);
    true
}

/// A message sent to a control, or to a dialog's own window. Neither
/// has a window procedure in the program's sense, so `SendMessage`
/// hands them here, and a program gets the same answers whichever way
/// it asks.
pub(crate) unsafe fn send(
    window: Handle, message: u32, wparam: usize, lparam: isize,
) -> isize {
    unsafe {
        if let Some(i) = control_index(window) {
            return control_message(i, message, wparam, lparam);
        }
        let Some(d) = dialog_of_window(window) else { return 0 };
        match message {
            WM_SETTEXT => SetWindowTextA(window, lparam as *const u8) as isize,
            WM_GETTEXT => {
                GetWindowTextA(window, lparam as *mut u8, wparam as i32) as isize
            }
            _ => {
                let proc_ = with_dialog(d, |x| x.proc_).unwrap_or(0);
                if proc_ == 0 {
                    return 0;
                }
                let f: extern "win64" fn(Handle, u32, usize, isize) -> isize =
                    core::mem::transmute(proc_);
                f(window, message, wparam, lparam)
            }
        }
    }
}

// ---- answering -------------------------------------------------------

fn notify(d: usize, code: u32, id: u16, control: usize) {
    let Some(dlg) = with_dialog(d, |x| *x) else { return };
    if dlg.proc_ == 0 {
        return;
    }
    unsafe {
        let f: extern "win64" fn(Handle, u32, usize, isize) -> isize =
            core::mem::transmute(dlg.proc_);
        f((WINDOW_MARK | dlg.window) as Handle, WM_COMMAND,
          ((code as usize) << 16) | id as usize,
          if control == usize::MAX { 0 } else { control_handle(control) as isize });
    }
}

/// Which control is under a point, topmost last - the order they were
/// created, which is the order a template lists them.
/// A click in a list chooses the row under it, which is most of what a
/// list is for. Rows are a line high, starting one pixel in.
fn pick_row(i: usize, y: i32) {
    let (_, line) = cell(core::ptr::null_mut());
    with_control(i, |c| {
        if c.class == CLASS_LISTBOX && c.items > 0 {
            let row = (y - c.y - 1) / line.max(1);
            if row >= 0 && (row as usize) < c.items {
                c.chosen = row;
            }
        }
    });
}

fn hit(d: usize, x: i32, y: i32) -> Option<usize> {
    unsafe {
        let mut found = None;
        for i in 0..MAX_CONTROLS {
            let c = (&raw const CONTROLS as *const Control).add(i).read();
            if !c.used || c.dialog != d || !c.enabled {
                continue;
            }
            if c.style & WS_VISIBLE == 0 {
                // A control nobody can see is a control nobody can
                // click, even if the rectangle contains the point.
                continue;
            }
            if x >= c.x && x < c.x + c.w && y >= c.y && y < c.y + c.h {
                // A group box is a label around other things, so it
                // never takes a click from what it surrounds.
                if c.class == CLASS_BUTTON && c.style & 0xF == BS_GROUPBOX {
                    continue;
                }
                found = Some(i);
            }
        }
        found
    }
}

/// A click on a control: what it does, and what the program is told.
fn clicked(d: usize, i: usize) {
    let Some((class, kind, id, style)) = with_control(i, |c| {
        (c.class, c.style & 0xF, c.id, c.style)
    }) else {
        return;
    };
    with_dialog(d, |dlg| dlg.focus = i);
    match class {
        CLASS_BUTTON => match kind {
            BS_AUTOCHECKBOX | BS_CHECKBOX => {
                with_control(i, |c| c.checked = !c.checked);
                notify(d, BN_CLICKED, id, i);
            }
            BS_AUTORADIOBUTTON | BS_RADIOBUTTON => {
                // A radio button turns its neighbours off: every other
                // radio in the same dialog, which is what a group
                // means when there is one group.
                let _ = style;
                unsafe {
                    for n in 0..MAX_CONTROLS {
                        let at = (&raw mut CONTROLS as *mut Control).add(n);
                        if (*at).used && (*at).dialog == d
                            && (*at).class == CLASS_BUTTON
                            && matches!((*at).style & 0xF,
                                        BS_RADIOBUTTON | BS_AUTORADIOBUTTON)
                        {
                            (*at).checked = n == i;
                        }
                    }
                }
                notify(d, BN_CLICKED, id, i);
            }
            BS_GROUPBOX => {}
            _ => {
                notify(d, BN_CLICKED, id, i);
            }
        },
        CLASS_LISTBOX | CLASS_COMBOBOX => {
            notify(d, LBN_SELCHANGE, id, i);
        }
        _ => {}
    }
}

/// The next control that can take the focus, forwards or back.
fn next_focus(d: usize, from: usize, forward: bool) -> usize {
    unsafe {
        let order: fn(usize) -> usize = if forward {
            |i| i + 1
        } else {
            |i| i.wrapping_sub(1)
        };
        let mut i = if from == usize::MAX {
            if forward { usize::MAX } else { MAX_CONTROLS }
        } else {
            from
        };
        for _ in 0..MAX_CONTROLS {
            i = order(i);
            if i >= MAX_CONTROLS {
                i = if forward { 0 } else { MAX_CONTROLS - 1 };
            }
            let c = (&raw const CONTROLS as *const Control).add(i).read();
            if c.used && c.dialog == d && c.enabled
                && c.style & WS_TABSTOP != 0
            {
                return i;
            }
        }
        from
    }
}

/// A key, to whichever control has the focus - and to the dialog
/// itself for the keys that belong to it rather than to a control.
fn key(d: usize, ch: u32) -> bool {
    let focus = with_dialog(d, |x| x.focus).unwrap_or(usize::MAX);
    match ch {
        0x09 => {
            // Tab moves the focus. Nothing here can tell shift-tab
            // from tab, so it always goes forwards.
            let to = next_focus(d, focus, true);
            with_dialog(d, |dlg| dlg.focus = to);
            true
        }
        0x0D => {
            // Enter is the default button, which is OK unless the
            // focus is on a button of its own.
            let on_button = with_control(focus, |c| {
                c.class == CLASS_BUTTON && c.style & 0xF != BS_GROUPBOX
            })
            .unwrap_or(false);
            if on_button {
                clicked(d, focus);
            } else if let Some(i) = by_id(d, IDOK) {
                clicked(d, i);
            } else {
                notify(d, BN_CLICKED, IDOK, usize::MAX);
            }
            true
        }
        0x1B => {
            match by_id(d, IDCANCEL) {
                Some(i) => clicked(d, i),
                None => notify(d, BN_CLICKED, IDCANCEL, usize::MAX),
            }
            true
        }
        0x20 => {
            // Space works a button, which is how a keyboard presses
            // the thing the focus is on.
            let on_button = with_control(focus, |c| {
                c.class == CLASS_BUTTON && c.style & 0xF != BS_GROUPBOX
            })
            .unwrap_or(false);
            if on_button {
                clicked(d, focus);
                return true;
            }
            typed(d, focus, ch)
        }
        _ => typed(d, focus, ch),
    }
}

/// Typing into an edit field, and backspace out of it.
fn typed(d: usize, focus: usize, ch: u32) -> bool {
    let changed = with_control(focus, |c| {
        if c.class != CLASS_EDIT || !c.enabled {
            return false;
        }
        if ch == 0x08 {
            if c.len > 0 {
                c.len -= 1;
                c.text[c.len] = 0;
                return true;
            }
            return false;
        }
        if ch >= 0x20 && ch < 0x7F && c.len + 1 < TEXT_MAX {
            c.text[c.len] = ch as u8;
            c.len += 1;
            c.text[c.len] = 0;
            return true;
        }
        false
    })
    .unwrap_or(false);
    if changed {
        let id = with_control(focus, |c| c.id).unwrap_or(0);
        notify(d, EN_CHANGE, id, focus);
    }
    changed
}

pub fn by_id(d: usize, id: u16) -> Option<usize> {
    unsafe {
        for i in 0..MAX_CONTROLS {
            let c = (&raw const CONTROLS as *const Control).add(i).read();
            if c.used && c.dialog == d && c.id == id {
                return Some(i);
            }
        }
    }
    None
}

/// One turn of a dialog's own loop: the pointer, the keyboard, and a
/// repaint if anything moved. True while the dialog is still open.
pub fn pump(d: usize) -> bool {
    unsafe {
        let Some(dlg) = with_dialog(d, |x| *x) else { return false };
        if dlg.ended {
            return false;
        }
        let mut dirty = false;

        // The pointer, as events rather than as a state.
        let mut msg = Msg {
            window: core::ptr::null_mut(),
            message: 0,
            wparam: 0,
            lparam: 0,
            time: 0,
            x: 0,
            y: 0,
            private: 0,
        };
        if crate::mouse_message(&mut msg) {
            let (x, y) = (msg.x, msg.y);
            match msg.message {
                crate::WM_LBUTTONDOWN => {
                    if let Some(i) = hit(d, x, y) {
                        with_control(i, |c| c.pressed = true);
                        with_dialog(d, |g| g.focus = i);
                        pick_row(i, y);
                        dirty = true;
                    }
                }
                crate::WM_LBUTTONUP => {
                    let mut released = None;
                    for i in 0..MAX_CONTROLS {
                        let was = with_control(i, |c| {
                            let p = c.pressed && c.dialog == d;
                            c.pressed = false;
                            p
                        })
                        .unwrap_or(false);
                        if was {
                            released = Some(i);
                            dirty = true;
                        }
                    }
                    // A press and a release on the same control is a
                    // click; a release somewhere else is a change of
                    // mind, which is why the two are separate events.
                    if let Some(i) = released {
                        if hit(d, x, y) == Some(i) {
                            clicked(d, i);
                        }
                    }
                }
                _ => {}
            }
        }

        // And the keyboard.
        let ch = crate::muninn_key();
        if ch != 0 && key(d, (ch & 0xFF) as u32) {
            dirty = true;
        }

        let ended = with_dialog(d, |x| x.ended).unwrap_or(true);
        if dirty && !ended {
            paint(d);
        }
        if ended {
            return false;
        }
        SwitchToThread();
        true
    }
}

/// Takes a dialog down and gives its controls back.
/// Moves a control's run of items to the end of the pool, so that one
/// more can follow it. Everything that was after it moves down, and
/// the controls whose runs moved are told where they went.
unsafe fn make_last(i: usize) {
    unsafe {
        let (at, n) = with_control(i, |c| (c.items_at, c.items))
            .unwrap_or((usize::MAX, 0));
        if n == 0 {
            with_control(i, |c| c.items_at = ITEM_NEXT);
            return;
        }
        if at + n == ITEM_NEXT {
            return;
        }
        let pool = core::slice::from_raw_parts_mut(
            &raw mut ITEM_POOL as *mut [u8; ITEM_MAX], MAX_ITEMS);
        pool[at..ITEM_NEXT].rotate_left(n);
        for k in 0..MAX_CONTROLS {
            with_control(k, |c| {
                if c.items > 0 && c.items_at > at && c.items_at < ITEM_NEXT {
                    c.items_at -= n;
                }
            });
        }
        with_control(i, |c| c.items_at = ITEM_NEXT - n);
    }
}

/// Gives a control's items back to the pool. The run is moved to the
/// end first, so that giving it back is only moving the end.
unsafe fn release_items(i: usize) {
    unsafe {
        make_last(i);
        let n = with_control(i, |c| c.items).unwrap_or(0);
        ITEM_NEXT -= n;
        with_control(i, |c| {
            c.items = 0;
            c.items_at = usize::MAX;
            c.chosen = -1;
        });
    }
}

fn destroy(d: usize) {
    unsafe {
        for i in 0..MAX_CONTROLS {
            let at = (&raw mut CONTROLS as *mut Control).add(i);
            if (*at).used && (*at).dialog == d {
                release_items(i);
                *at = Control::EMPTY;
            }
        }
        if let Some(window) = with_dialog(d, |x| x.window) {
            // Gone for good, so the kernel can give its surface to the
            // next window - a hide would keep it.
            muninn_window(RELEASE, window as u64, 0, 0);
            (&raw mut WINDOW_PROCS as *mut usize).add(window).write(0);
            (&raw mut WINDOW_DIRTY as *mut bool).add(window).write(false);
        }
        (&raw mut DIALOGS as *mut Dialog).add(d).write(Dialog::EMPTY);
        // With no dialog left, the item pool starts again.
        let mut any = false;
        for i in 0..MAX_DIALOGS {
            if (&raw const DIALOGS as *const Dialog).add(i).read().used {
                any = true;
            }
        }
        if !any {
            ITEM_NEXT = 0;
        }
    }
}

// ---- what the program calls ------------------------------------------

/// Makes a dialog from a template already in memory and runs it until
/// it is answered.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn DialogBoxIndirectParamA(
    _instance: Handle, template: *const u8, _parent: Handle,
    proc_: usize, param: isize,
) -> isize {
    unsafe {
        if template.is_null() || proc_ == 0 {
            return -1;
        }
        let Some(d) = build(template, proc_, true) else { return -1 };
        let window = with_dialog(d, |x| x.window).unwrap_or(0);
        let handle = (WINDOW_MARK | window) as Handle;
        muninn_window(SHOW, window as u64, 1, 0);

        // The focus starts on the first thing that can take it, which
        // is what a dialog does before it tells the program anything.
        let first = next_focus(d, usize::MAX, true);
        with_dialog(d, |x| x.focus = first);

        let f: extern "win64" fn(Handle, u32, usize, isize) -> isize =
            core::mem::transmute(proc_);
        f(handle, WM_INITDIALOG, first_handle(d), param);
        paint(d);

        while pump(d) {}
        let result = with_dialog(d, |x| x.result).unwrap_or(0);
        destroy(d);
        result
    }
}

fn first_handle(d: usize) -> usize {
    match with_dialog(d, |x| x.focus) {
        Some(i) if i != usize::MAX => control_handle(i) as usize,
        _ => 0,
    }
}

/// The same, from a template compiled into the program.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn DialogBoxParamA(
    instance: Handle, name: *const u8, parent: Handle,
    proc_: usize, param: isize,
) -> isize {
    unsafe {
        let template = crate::resource::dialog(instance, name);
        if template.is_null() {
            return -1;
        }
        DialogBoxIndirectParamA(instance, template, parent, proc_, param)
    }
}

/// A modeless dialog: built and shown, with its loop left to the
/// program - which drives it by handing messages to
/// `IsDialogMessage`.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn CreateDialogParamA(
    instance: Handle, name: *const u8, _parent: Handle,
    proc_: usize, param: isize,
) -> Handle {
    unsafe {
        let template = crate::resource::dialog(instance, name);
        if template.is_null() || proc_ == 0 {
            return core::ptr::null_mut();
        }
        let Some(d) = build(template, proc_, false) else {
            return core::ptr::null_mut();
        };
        let window = with_dialog(d, |x| x.window).unwrap_or(0);
        let handle = (WINDOW_MARK | window) as Handle;
        muninn_window(SHOW, window as u64, 1, 0);
        let first = next_focus(d, usize::MAX, true);
        with_dialog(d, |x| x.focus = first);
        let f: extern "win64" fn(Handle, u32, usize, isize) -> isize =
            core::mem::transmute(proc_);
        f(handle, WM_INITDIALOG, first_handle(d), param);
        paint(d);
        handle
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn EndDialog(
    window: Handle, result: isize,
) -> i32 {
    let Some(d) = dialog_of_window(window) else { return 0 };
    with_dialog(d, |x| {
        x.ended = true;
        x.result = result;
    });
    1
}

/// A modeless dialog's turn, taken from the program's own message
/// loop. True when the message was the dialog's to handle.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn IsDialogMessageA(
    window: Handle, msg: *const Msg,
) -> i32 {
    let Some(d) = dialog_of_window(window) else { return 0 };
    if msg.is_null() {
        return 0;
    }
    let m = unsafe { msg.read() };
    // Only a message addressed to the dialog, or to one of its
    // controls, is the dialog's to take. Everything else goes back to
    // the program's loop, which dispatches it to its own windows -
    // taking it all would silence the main window for as long as the
    // dialog was up.
    let mine = match control_index(m.window) {
        Some(i) => with_control(i, |c| c.dialog == d).unwrap_or(false),
        None => dialog_of_window(m.window) == Some(d),
    };
    if !mine {
        return 0;
    }
    match m.message {
        crate::WM_CHAR => {
            if key(d, m.wparam as u32) {
                paint(d);
            }
        }
        crate::WM_PAINT => paint(d),
        _ => {}
    }
    1
}

#[unsafe(no_mangle)]
pub extern "win64" fn GetDlgItem(window: Handle, id: i32) -> Handle {
    let Some(d) = dialog_of_window(window) else {
        return core::ptr::null_mut();
    };
    match by_id(d, id as u16) {
        Some(i) => control_handle(i),
        None => core::ptr::null_mut(),
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetDlgCtrlID(control: Handle) -> i32 {
    match control_index(control).and_then(|i| with_control(i, |c| c.id)) {
        Some(id) => id as i32,
        None => 0,
    }
}

/// Everything a control is asked, in one place - the same answers
/// whether the question arrives through `SendMessage` or through
/// `SendDlgItemMessage`.
pub fn control_message(i: usize, message: u32, wparam: usize,
                       lparam: isize) -> isize {
    unsafe {
        match message {
            BM_GETCHECK =>
                with_control(i, |c| c.checked as isize).unwrap_or(0),
            BM_SETCHECK => {
                with_control(i, |c| c.checked = wparam != 0);
                0
            }
            WM_SETTEXT => {
                let from = lparam as *const u8;
                if from.is_null() {
                    return 0;
                }
                with_control(i, |c| {
                    let mut n = 0;
                    while n + 1 < TEXT_MAX {
                        let b = from.add(n).read_volatile();
                        if b == 0 {
                            break;
                        }
                        c.text[n] = b;
                        n += 1;
                    }
                    c.text[n] = 0;
                    c.len = n;
                });
                1
            }
            WM_GETTEXTLENGTH =>
                with_control(i, |c| c.len as isize).unwrap_or(0),
            WM_GETTEXT => {
                let into = lparam as *mut u8;
                if into.is_null() || wparam == 0 {
                    return 0;
                }
                with_control(i, |c| {
                    let n = c.len.min(wparam - 1);
                    for k in 0..n {
                        into.add(k).write_volatile(c.text[k]);
                    }
                    into.add(n).write_volatile(0);
                    n as isize
                })
                .unwrap_or(0)
            }
            LB_ADDSTRING | CB_ADDSTRING => {
                let from = lparam as *const u8;
                if from.is_null() {
                    return -1;
                }
                // The control's items must be the last run in the pool
                // for one more to follow them; if another list has
                // added since, its run is moved out of the way first.
                make_last(i);
                let slot = ITEM_NEXT;
                if slot >= MAX_ITEMS {
                    return -1;
                }
                ITEM_NEXT += 1;
                let into = (&raw mut ITEM_POOL as *mut [u8; ITEM_MAX])
                    .add(slot);
                let mut n = 0;
                while n + 1 < ITEM_MAX {
                    let b = from.add(n).read_volatile();
                    if b == 0 {
                        break;
                    }
                    (*into)[n] = b;
                    n += 1;
                }
                (*into)[n] = 0;
                with_control(i, |c| {
                    // The pool hands out runs in order, so a control's
                    // items are contiguous as long as it is the one
                    // adding - which is how a dialog fills a list.
                    if c.items_at == usize::MAX {
                        c.items_at = slot;
                    }
                    c.items += 1;
                    (c.items - 1) as isize
                })
                .unwrap_or(-1)
            }
            LB_RESETCONTENT | CB_RESETCONTENT => {
                release_items(i);
                0
            }
            LB_GETCURSEL | CB_GETCURSEL =>
                with_control(i, |c| c.chosen as isize).unwrap_or(-1),
            LB_SETCURSEL | CB_SETCURSEL => {
                with_control(i, |c| {
                    c.chosen = wparam as i32;
                    c.chosen as isize
                })
                .unwrap_or(-1)
            }
            LB_GETCOUNT | CB_GETCOUNT =>
                with_control(i, |c| c.items as isize).unwrap_or(0),
            LB_GETTEXT => {
                let into = lparam as *mut u8;
                if into.is_null() {
                    return -1;
                }
                with_control(i, |c| {
                    if wparam >= c.items || c.items_at == usize::MAX {
                        return -1;
                    }
                    let item = (&raw const ITEM_POOL
                                as *const [u8; ITEM_MAX])
                        .add(c.items_at + wparam)
                        .read();
                    let n = item.iter().position(|&b| b == 0)
                        .unwrap_or(ITEM_MAX - 1);
                    for k in 0..n {
                        into.add(k).write_volatile(item[k]);
                    }
                    into.add(n).write_volatile(0);
                    n as isize
                })
                .unwrap_or(-1)
            }
            _ => 0,
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn SendDlgItemMessageA(
    window: Handle, id: i32, message: u32, wparam: usize, lparam: isize,
) -> isize {
    let Some(d) = dialog_of_window(window) else { return 0 };
    match by_id(d, id as u16) {
        Some(i) => control_message(i, message, wparam, lparam),
        None => 0,
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn SetDlgItemTextA(
    window: Handle, id: i32, text: *const u8,
) -> i32 {
    unsafe {
        SendDlgItemMessageA(window, id, WM_SETTEXT, 0, text as isize);
        1
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetDlgItemTextA(
    window: Handle, id: i32, into: *mut u8, max: i32,
) -> u32 {
    unsafe {
        SendDlgItemMessageA(window, id, WM_GETTEXT, max.max(0) as usize,
                            into as isize) as u32
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn CheckDlgButton(
    window: Handle, id: i32, check: u32,
) -> i32 {
    unsafe {
        SendDlgItemMessageA(window, id, BM_SETCHECK, check as usize, 0);
        1
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn IsDlgButtonChecked(
    window: Handle, id: i32,
) -> u32 {
    unsafe {
        SendDlgItemMessageA(window, id, BM_GETCHECK, 0, 0) as u32
    }
}

/// One of a run of radio buttons on, the rest off.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn CheckRadioButton(
    window: Handle, first: i32, last: i32, which: i32,
) -> i32 {
    let Some(d) = dialog_of_window(window) else { return 0 };
    for id in first..=last {
        if let Some(i) = by_id(d, id as u16) {
            with_control(i, |c| c.checked = id == which);
        }
    }
    1
}

/// Dialog units into pixels, for a program laying something out
/// itself - the same arithmetic the template went through.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn MapDialogRect(
    _window: Handle, rect: *mut i32,
) -> i32 {
    unsafe {
        if rect.is_null() {
            return 0;
        }
        let (bx, by) = cell(core::ptr::null_mut());
        rect.write_unaligned(du_x(rect.read_unaligned(), bx));
        rect.add(1).write_unaligned(du_y(rect.add(1).read_unaligned(), by));
        rect.add(2).write_unaligned(du_x(rect.add(2).read_unaligned(), bx));
        rect.add(3).write_unaligned(du_y(rect.add(3).read_unaligned(), by));
        1
    }
}

/// The default handling for anything a dialog procedure returns false
/// for. Most of it is already done by the loop, so this is mainly the
/// close box - which this system does not have either.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn DefDlgProcA(
    window: Handle, message: u32, wparam: usize, _lparam: isize,
) -> isize {
    unsafe {
        if message == WM_CLOSE {
            EndDialog(window, IDCANCEL as isize);
            return 0;
        }
        if message == WM_COMMAND {
            let id = (wparam & 0xFFFF) as u16;
            if id == IDOK || id == IDCANCEL {
                EndDialog(window, id as isize);
            }
        }
        0
    }
}

/// Which control has the focus, as a handle.
#[unsafe(no_mangle)]
pub extern "win64" fn GetFocus() -> Handle {
    unsafe {
        for d in 0..MAX_DIALOGS {
            let dlg = (&raw const DIALOGS as *const Dialog).add(d).read();
            if dlg.used && dlg.focus != usize::MAX {
                return control_handle(dlg.focus);
            }
        }
    }
    core::ptr::null_mut()
}

#[unsafe(no_mangle)]
pub extern "win64" fn SetFocus(control: Handle) -> Handle {
    let was = GetFocus();
    if let Some(i) = control_index(control) {
        if let Some(d) = with_control(i, |c| c.dialog) {
            with_dialog(d, |dlg| dlg.focus = i);
        }
    }
    was
}

#[unsafe(no_mangle)]
pub extern "win64" fn EnableWindow(control: Handle, enable: i32) -> i32 {
    match control_index(control) {
        Some(i) => {
            let was = with_control(i, |c| {
                let w = c.enabled;
                c.enabled = enable != 0;
                w
            })
            .unwrap_or(false);
            // Nonzero when it was disabled before, which is the
            // question Windows answers - not whether it is now.
            (!was) as i32
        }
        None => 0,
    }
}

#[unsafe(no_mangle)]
pub extern "win64" fn GetParent(control: Handle) -> Handle {
    match control_index(control)
        .and_then(|i| with_control(i, |c| c.dialog))
        .and_then(|d| with_dialog(d, |x| x.window))
    {
        Some(w) => (WINDOW_MARK | w) as Handle,
        None => core::ptr::null_mut(),
    }
}

#[unsafe(no_mangle)]
pub extern "win64" fn IsWindow(h: Handle) -> i32 {
    (control_index(h).is_some() || window_index(h).is_some()) as i32
}

/// A control's own rectangle, in the dialog's pixels. Windows gives
/// screen coordinates here and this gives the dialog's, which is the
/// same thing on a system where a dialog is the only thing a control
/// is measured against.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetControlRect(
    control: Handle, into: *mut i32,
) -> i32 {
    unsafe {
        let Some(i) = control_index(control) else { return 0 };
        if into.is_null() {
            return 0;
        }
        with_control(i, |c| {
            into.write_unaligned(c.x);
            into.add(1).write_unaligned(c.y);
            into.add(2).write_unaligned(c.x + c.w);
            into.add(3).write_unaligned(c.y + c.h);
        });
        1
    }
}

/// Moving a control, which a program does when it rearranges a page.
#[unsafe(no_mangle)]
pub extern "win64" fn MoveWindow(
    control: Handle, x: i32, y: i32, w: i32, h: i32, repaint: i32,
) -> i32 {
    let Some(i) = control_index(control) else { return 0 };
    let d = with_control(i, |c| {
        c.x = x;
        c.y = y;
        c.w = w;
        c.h = h;
        c.dialog
    });
    if repaint != 0 {
        if let Some(d) = d {
            paint(d);
        }
    }
    1
}

/// Redraws whichever dialog a handle belongs to. A program calls this
/// after changing several controls at once.
pub fn repaint(h: Handle) -> bool {
    let d = match control_index(h) {
        Some(i) => with_control(i, |c| c.dialog),
        None => dialog_of_window(h),
    };
    match d {
        Some(d) => {
            paint(d);
            true
        }
        None => false,
    }
}


// ---- a message box, as a dialog --------------------------------------

/// The procedure every message box uses: one button, and it ends.
extern "win64" fn message_proc(
    window: Handle, message: u32, wparam: usize, _lparam: isize,
) -> isize {
    if message == WM_COMMAND {
        unsafe { EndDialog(window, (wparam & 0xFFFF) as isize) };
        return 1;
    }
    0
}

/// Writes one word of a template and steps along.
fn put16(buf: &mut [u8], at: &mut usize, v: u16) {
    if *at + 2 <= buf.len() {
        buf[*at] = v as u8;
        buf[*at + 1] = (v >> 8) as u8;
        *at += 2;
    }
}

fn put32(buf: &mut [u8], at: &mut usize, v: u32) {
    put16(buf, at, v as u16);
    put16(buf, at, (v >> 16) as u16);
}

/// A template's strings are UTF-16 and terminated.
fn put_text(buf: &mut [u8], at: &mut usize, text: &[u8]) {
    for &b in text {
        put16(buf, at, b as u16);
    }
    put16(buf, at, 0);
}

fn align4(buf: &mut [u8], at: &mut usize) {
    while *at % 4 != 0 {
        put16(buf, at, 0);
    }
}

/// Assembles a template for a box with a line of text and an OK
/// button, then runs it.
///
/// Built rather than carried: a template is a handful of fields and a
/// couple of strings, and writing it here means a message box is the
/// same machinery as every other dialog rather than a second thing
/// that draws windows.
pub fn message_box(text: &[u8]) -> i32 {
    unsafe {
        let mut buf = [0u8; 512];
        let b = &mut buf[..];
        let mut at = 0usize;

        // Wide enough for the text and tall enough for a line and a
        // button, in dialog units like any other template.
        let width = (text.len() as i32 + 6).clamp(30, 120) as u16;
        const WS_VISIBLE_: u32 = 0x1000_0000;
        const WS_CHILD: u32 = 0x4000_0000;
        const WS_TABSTOP_: u32 = 0x0001_0000;

        put32(b, &mut at, WS_VISIBLE_);  // style
        put32(b, &mut at, 0);            // extended style
        put16(b, &mut at, 2);            // two controls
        put16(b, &mut at, 0);            // x
        put16(b, &mut at, 0);            // y
        put16(b, &mut at, width);        // cx
        put16(b, &mut at, 46);           // cy
        put16(b, &mut at, 0);            // no menu
        put16(b, &mut at, 0);            // no class
        put16(b, &mut at, 0);            // no title

        // The message, as a static.
        align4(b, &mut at);
        put32(b, &mut at, WS_VISIBLE_ | WS_CHILD);
        put32(b, &mut at, 0);
        put16(b, &mut at, 6);
        put16(b, &mut at, 8);
        put16(b, &mut at, width - 12);
        put16(b, &mut at, 16);
        put16(b, &mut at, 0xFFFF);  // an id nothing asks for
        put16(b, &mut at, 0xFFFF);  // the class is an ordinal
        put16(b, &mut at, 0x0082);  // static
        put_text(b, &mut at, text);
        put16(b, &mut at, 0);       // no creation data

        // And the button that ends it.
        align4(b, &mut at);
        put32(b, &mut at, WS_VISIBLE_ | WS_CHILD | WS_TABSTOP_);
        put32(b, &mut at, 0);
        put16(b, &mut at, (width / 2 - 16) as u16);
        put16(b, &mut at, 26);
        put16(b, &mut at, 32);
        put16(b, &mut at, 14);
        put16(b, &mut at, IDOK);
        put16(b, &mut at, 0xFFFF);
        put16(b, &mut at, 0x0080);  // button
        put_text(b, &mut at, b"OK");
        put16(b, &mut at, 0);

        let r = DialogBoxIndirectParamA(
            core::ptr::null_mut(), buf.as_ptr(), core::ptr::null_mut(),
            message_proc as usize, 0);
        if r <= 0 { IDOK as i32 } else { r as i32 }
    }
}

// ---- a window's or a control's text ----------------------------------
//
// The same question whether it is asked of a window or of one of its
// controls, so it is answered in one place. A window's text is its
// title, which this system does not show - but a program that sets one
// and reads it back should get what it set.

const MAX_TITLES: usize = MAX_WINDOWS;
static mut TITLES: [[u8; TEXT_MAX]; MAX_TITLES] =
    [[0; TEXT_MAX]; MAX_TITLES];

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn SetWindowTextA(
    h: Handle, text: *const u8,
) -> i32 {
    unsafe {
        if let Some(i) = control_index(h) {
            return control_message(i, WM_SETTEXT, 0, text as isize) as i32;
        }
        let Some(w) = window_index(h) else { return 0 };
        if w >= MAX_TITLES || text.is_null() {
            return 0;
        }
        let into = (&raw mut TITLES as *mut [u8; TEXT_MAX]).add(w);
        let mut n = 0;
        while n + 1 < TEXT_MAX {
            let b = text.add(n).read_volatile();
            if b == 0 {
                break;
            }
            (*into)[n] = b;
            n += 1;
        }
        (*into)[n] = 0;
        1
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetWindowTextA(
    h: Handle, into: *mut u8, max: i32,
) -> i32 {
    unsafe {
        if into.is_null() || max <= 0 {
            return 0;
        }
        if let Some(i) = control_index(h) {
            return control_message(i, WM_GETTEXT, max as usize,
                                   into as isize) as i32;
        }
        let Some(w) = window_index(h) else { return 0 };
        if w >= MAX_TITLES {
            return 0;
        }
        let from = (&raw const TITLES as *const [u8; TEXT_MAX]).add(w);
        let mut n = 0;
        while n + 1 < max as usize && n + 1 < TEXT_MAX {
            let b = (*from)[n];
            if b == 0 {
                break;
            }
            into.add(n).write_volatile(b);
            n += 1;
        }
        into.add(n).write_volatile(0);
        n as i32
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetWindowTextLengthA(h: Handle) -> i32 {
    unsafe {
        if let Some(i) = control_index(h) {
            return control_message(i, WM_GETTEXTLENGTH, 0, 0) as i32;
        }
        let Some(w) = window_index(h) else { return 0 };
        if w >= MAX_TITLES {
            return 0;
        }
        let from = (&raw const TITLES as *const [u8; TEXT_MAX]).add(w);
        let mut n = 0;
        while n < TEXT_MAX && (*from)[n] != 0 {
            n += 1;
        }
        n as i32
    }
}

/// The wide forms, over the same text. A character outside the first
/// hundred and twenty-eight becomes a question mark on the way in and
/// stays one on the way out, which is what this font can draw.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn SetWindowTextW(
    h: Handle, text: *const u16,
) -> i32 {
    unsafe {
        if text.is_null() {
            return 0;
        }
        let mut narrow = [0u8; TEXT_MAX];
        let mut n = 0;
        while n + 1 < TEXT_MAX {
            let c = text.add(n).read_volatile();
            if c == 0 {
                break;
            }
            narrow[n] = if c < 0x80 { c as u8 } else { b'?' };
            n += 1;
        }
        narrow[n] = 0;
        SetWindowTextA(h, narrow.as_ptr())
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetWindowTextW(
    h: Handle, into: *mut u16, max: i32,
) -> i32 {
    unsafe {
        if into.is_null() || max <= 0 {
            return 0;
        }
        let mut narrow = [0u8; TEXT_MAX];
        let n = GetWindowTextA(h, narrow.as_mut_ptr(),
                               (max as usize).min(TEXT_MAX) as i32);
        for k in 0..n as usize {
            into.add(k).write_volatile(narrow[k] as u16);
        }
        into.add(n.max(0) as usize).write_volatile(0);
        n
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetWindowTextLengthW(h: Handle) -> i32 {
    unsafe { GetWindowTextLengthA(h) }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn SetDlgItemTextW(
    window: Handle, id: i32, text: *const u16,
) -> i32 {
    unsafe {
        let control = GetDlgItem(window, id);
        SetWindowTextW(control, text)
    }
}

/// Moving or resizing, for a control. A window's own place belongs to
/// the compositor, which is why one is accepted and not obeyed.
#[unsafe(no_mangle)]
pub extern "win64" fn SetWindowPos(
    h: Handle, _after: Handle, x: i32, y: i32, w: i32, h_: i32,
    flags: u32,
) -> i32 {
    const SWP_NOMOVE: u32 = 0x0002;
    const SWP_NOSIZE: u32 = 0x0001;
    let Some(i) = control_index(h) else { return 1 };
    let d = with_control(i, |c| {
        if flags & SWP_NOMOVE == 0 {
            c.x = x;
            c.y = y;
        }
        if flags & SWP_NOSIZE == 0 {
            c.w = w;
            c.h = h_;
        }
        c.dialog
    });
    if let Some(d) = d {
        paint(d);
    }
    1
}
