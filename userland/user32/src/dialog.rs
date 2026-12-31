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
//! The font is the one the template names (DS_SETFONT: a size in points
//! and a face), made through GDI as any program's is, or without one the
//! font every context begins with. The units are measured from it as
//! Windows measures them - the average width of the letters A to Z and a
//! to z, and the font's height - so a dialog is the size Windows makes
//! it where the machine has the font it asks for. Where it has only the
//! kernel's cell font the dialog comes out bigger, and proportionally
//! right, which is what the unit is for. Text is placed by its measured
//! width, whatever the font.


use crate::{
    muninn_window, Handle, Msg, RELEASE, SHOW, WINDOW_DIRTY,
};

#[link(name = "gdi32", kind = "raw-dylib")]
unsafe extern "system" {
    fn muninn_fill(dc: Handle, x: i32, y: i32, w: i32, h: i32, colour: u32) -> i32;
    fn SetTextColor(dc: Handle, colour: u32) -> u32;
    fn SetBkColor(dc: Handle, colour: u32) -> u32;
    fn SetBkMode(dc: Handle, mode: i32) -> i32;
    fn TextOutA(dc: Handle, x: i32, y: i32, text: *const u8, count: i32) -> i32;
    fn GetTextMetricsA(dc: Handle, tm: *mut u8) -> i32;
    fn GetTextExtentPoint32A(dc: Handle, text: *const u8, count: i32, size: *mut i32) -> i32;
    fn GetTextExtentExPointA(dc: Handle, text: *const u8, count: i32, most: i32, fit: *mut i32, reach: *mut i32, size: *mut i32) -> i32;
    fn CreateFontIndirectA(font: *const u8) -> Handle;
    fn CreateFontIndirectW(font: *const u8) -> Handle;
    fn SelectObject(dc: Handle, object: Handle) -> Handle;
    fn DeleteObject(object: Handle) -> i32;
}

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn GetStdHandle(which: u32) -> Handle;
    fn WriteFile(file: Handle, buf: *const u8, len: u32, wrote: *mut u32, overlapped: *mut core::ffi::c_void) -> i32;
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
/// A tree of items, as the common controls draw one. Here a list with
/// an indent per level: items are inserted under a parent, selected,
/// and asked about, which is what a program's category tree needs.
const CLASS_TREEVIEW: u8 = 7;

/// Which kind of button, out of the low nibble of its style.
const BS_PUSHBUTTON: u32 = 0;
const BS_CHECKBOX: u32 = 2;
const BS_AUTOCHECKBOX: u32 = 3;
const BS_RADIOBUTTON: u32 = 4;
const BS_GROUPBOX: u32 = 7;
const BS_AUTORADIOBUTTON: u32 = 9;

const WS_VISIBLE: u32 = 0x1000_0000;
const WS_DISABLED: u32 = 0x0800_0000;
const ES_MULTILINE: u32 = 0x0004;
const ES_READONLY: u32 = 0x0800;
const EM_GETLINECOUNT: u32 = 0x00BA;
const WS_TABSTOP: u32 = 0x0001_0000;

/// Room for a control's text. 128 cut PuTTY's host-key warning off at
/// its third line; a static control holding a paragraph is ordinary.
const TEXT_MAX: usize = 512;
const MAX_CONTROLS: usize = 192;
const MAX_DIALOGS: usize = 4;
const MAX_ITEMS: usize = 512;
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
    /// The font its template asked for, a GDI handle, or none for the
    /// font a context begins with; and the dialog units measured from it.
    font: usize,
    base: (i32, i32),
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
        font: 0,
        base: (8, 16),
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
/// Beside each item's text: how deep it sits in a tree, and the value
/// the program attached to it. Moved with the text when runs move.
static mut ITEM_DEPTH: [u8; MAX_ITEMS] = [0; MAX_ITEMS];
static mut ITEM_VALUE: [isize; MAX_ITEMS] = [0; MAX_ITEMS];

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

/// The dialog base units of the font selected into a context, which
/// every measurement here is in terms of: across, the average width of
/// the fifty-two letters, which is how Windows takes it (a font's own
/// average counts characters no dialog is written in); down, the font's
/// height. With no context at hand, those of the font a context begins
/// with.
fn cell(dc: Handle) -> (i32, i32) {
    let mut tm = [0u8; 64];
    unsafe {
        if dc.is_null() {
            return measured(0);
        }
        if GetTextMetricsA(dc, tm.as_mut_ptr()) == 0 {
            return (8, 16);
        }
        let h = (tm.as_ptr() as *const i32).read_unaligned();
        let letters = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz";
        let across = (text_width(dc, letters) / 26 + 1) / 2;
        (across.max(1), h.max(1))
    }
}

/// The base units of a font, a GDI handle or none, measured on the
/// screen.
fn measured(font: usize) -> (i32, i32) {
    unsafe {
        let screen = crate::draw::GetDC(core::ptr::null_mut());
        if screen.is_null() {
            return (8, 16);
        }
        let old = if font != 0 { SelectObject(screen, font as Handle) } else { core::ptr::null_mut() };
        let r = cell(screen);
        if !old.is_null() {
            SelectObject(screen, old);
        }
        crate::draw::ReleaseDC(core::ptr::null_mut(), screen);
        r
    }
}

/// How wide a piece of text is in the font selected into a context.
fn text_width(dc: Handle, text: &[u8]) -> i32 {
    let mut size = [0i32; 2];
    unsafe { GetTextExtentPoint32A(dc, text.as_ptr(), text.len() as i32, size.as_mut_ptr()) };
    size[0]
}

/// The font a template names: so many points of a face, at the screen's
/// ninety-six pixels to the inch. A size of 0x7FFF asks for the font
/// messages are written in, whatever it is.
fn dialog_font(points: u16, weight: u16, italic: u8, face: &[u8]) -> usize {
    unsafe {
        if points == 0x7FFF {
            return CreateFontIndirectW(crate::extras::system_font().as_ptr()) as usize;
        }
        // LOGFONTA: a height below zero is the size of the letters.
        let mut f = [0u8; 60];
        let height = -((points as i32 * 96 + 36) / 72);
        f[..4].copy_from_slice(&height.to_le_bytes());
        f[16..20].copy_from_slice(&(weight as i32).to_le_bytes());
        f[20] = italic;
        f[23] = 1; // DEFAULT_CHARSET
        let n = face.len().min(31);
        f[28..28 + n].copy_from_slice(&face[..n]);
        CreateFontIndirectA(f.as_ptr()) as usize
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
    } else if same(b"systreeview32") {
        CLASS_TREEVIEW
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
    let i = crate::wm::glass(window)?;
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

        // DS_SETFONT (0x40) or DS_SHELLFONT: the font the dialog is
        // written in, and so the one its units are measured from. The
        // longer template gives a weight and whether it leans as well.
        const DS_SETFONT: u32 = 0x40;
        let mut font = 0usize;
        if style & DS_SETFONT != 0 {
            let points = r.u16();
            let (mut weight, mut italic) = (0u16, 0u8);
            if extended {
                weight = r.u16();
                italic = r.u16() as u8;
            }
            let mut face = [0u8; TEXT_MAX];
            let n = r.text(&mut face);
            font = dialog_font(points, weight, italic, &face[..n.min(TEXT_MAX - 1)]);
        }

        // The dialog's own window, sized from its units.
        let Some(slot) = free_dialog() else {
            if font != 0 {
                DeleteObject(font as Handle);
            }
            return None;
        };
        // A dialog is measured against its font, so the font has to be
        // asked before the window exists: on the screen, then.
        let (base_x, base_y) = measured(font);
        let w = du_x(dcx, base_x).max(64);
        let h = du_y(dcy, base_y).max(48);

        let window = crate::wm::dialog_window(w, h)?;
        (&raw mut WINDOW_DIRTY as *mut bool).add(window).write(true);

        (&raw mut DIALOGS as *mut Dialog).add(slot).write(Dialog {
            used: true,
            window,
            proc_,
            result: 0,
            ended: false,
            focus: usize::MAX,
            modal,
            font,
            base: (base_x, base_y),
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

/// A filled rectangle given as two corners, which is how the rest of
/// this file thinks about them.
fn box_(dc: Handle, l: i32, t: i32, r: i32, b: i32, colour: u32) {
    unsafe {
        muninn_fill(dc, l, t, (r - l).max(0), (b - t).max(0), colour);
    }
}

/// Text in a box: a new line at each line feed (carriage returns are
/// dropped), and long lines broken at the last space that fits - or mid
/// word, for a word longer than the box. Stops at the box's bottom edge,
/// keeping at least the first line, so a paragraph never spills over
/// the controls below it.
#[allow(clippy::too_many_arguments)]
fn write_wrapped(dc: Handle, x: i32, y: i32, w: i32, h: i32, text: &[u8], len: usize,
                 colour: u32, line_h: i32) {
    wrap(dc, true, x, y, w, h, text, len, colour, line_h);
}

/// How many lines text makes in a box of a given width - the number a
/// multi-line edit reports for EM_GETLINECOUNT, from the same wrapping
/// that draws it, so a program that sizes the box by the count gets a
/// box the text fits. The context has the font the text is drawn in.
fn wrapped_lines(dc: Handle, w: i32, text: &[u8], len: usize) -> i32 {
    wrap(dc, false, 0, 0, w, i32::MAX / 4, text, len, 0, 1).max(1)
}

/// How many characters from the start of a piece of text fit in a
/// width, in the context's font; one at least.
fn fitting(dc: Handle, text: &[u8], w: i32) -> usize {
    let (mut fit, mut size) = (0i32, [0i32; 2]);
    unsafe {
        GetTextExtentExPointA(dc, text.as_ptr(), text.len() as i32, w, &mut fit, core::ptr::null_mut(), size.as_mut_ptr());
    }
    (fit.max(1) as usize).min(text.len())
}

/// The wrapping itself, by the text's measured width in the context's
/// font: draws when asked to, and returns the rows it used either way.
#[allow(clippy::too_many_arguments)]
fn wrap(measure: Handle, draw: bool, x: i32, y: i32, w: i32, h: i32, text: &[u8], len: usize,
        colour: u32, line_h: i32) -> i32 {
    let dc = if draw { Some(measure) } else { None };
    let mut row = 0i32;
    let mut put = |piece: &[u8], row: &mut i32| -> bool {
        let at = y + *row * line_h;
        if *row > 0 && at + line_h > y + h.max(line_h) {
            return false;
        }
        if let Some(dc) = dc {
            write(dc, x, at, piece, piece.len(), colour);
        }
        *row += 1;
        true
    };
    let text = &text[..len.min(text.len())];
    for raw_line in text.split(|&b| b == b'\n') {
        let mut line = [0u8; TEXT_MAX];
        let mut n = 0;
        for &b in raw_line {
            if b != b'\r' && n < TEXT_MAX {
                line[n] = b;
                n += 1;
            }
        }
        let mut rest = &line[..n];
        if rest.is_empty() {
            row += 1;
            continue;
        }
        while !rest.is_empty() {
            let cols = fitting(measure, rest, w);
            if rest.len() <= cols {
                if !put(rest, &mut row) {
                    return row;
                }
                break;
            }
            let cut = rest[..=cols].iter().rposition(|&b| b == b' ').filter(|&k| k > 0).unwrap_or(cols);
            if !put(&rest[..cut], &mut row) {
                return row;
            }
            rest = &rest[cut..];
            while rest.first() == Some(&b' ') {
                rest = &rest[1..];
            }
        }
    }
    row
}

fn write(dc: Handle, x: i32, y: i32, text: &[u8], len: usize, colour: u32) {
    unsafe {
        SetTextColor(dc, colour);
        SetBkMode(dc, 1); // TRANSPARENT
        TextOutA(dc, x, y, text.as_ptr(), len as i32);
    }
}

/// A caption without its mnemonic marks: a single `&` is dropped and
/// `&&` becomes one `&`, which is the rule every caption follows.
fn caption(text: &[u8; TEXT_MAX], len: usize) -> ([u8; TEXT_MAX], usize) {
    let mut out = [0u8; TEXT_MAX];
    let mut n = 0;
    let mut i = 0;
    while i < len.min(TEXT_MAX) {
        if text[i] == b'&' {
            if i + 1 < len && text[i + 1] == b'&' {
                out[n] = b'&';
                n += 1;
                i += 2;
                continue;
            }
            i += 1;
            continue;
        }
        out[n] = text[i];
        n += 1;
        i += 1;
    }
    (out, n)
}

fn paint(d: usize) {
    unsafe {
        let Some(dlg) = with_dialog(d, |x| *x) else { return };
        let shown = crate::wm::handle_of(dlg.window);
        let dc = crate::draw::GetDC(shown);
        if dc.is_null() {
            return;
        }
        let old_font = if dlg.font != 0 { SelectObject(dc, dlg.font as Handle) } else { core::ptr::null_mut() };
        let (base_x, base_y) = dlg.base;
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
            // Captions carry an ampersand before the letter a program
            // means as the keyboard shortcut; it is not drawn. A field
            // holds what was typed, ampersands and all.
            let shown = if c.class == CLASS_EDIT { (c.text, c.len) } else { caption(&c.text, c.len) };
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
                                        + text_width(dc, &shown.0[..shown.1]) + base_x,
                                        c.y + line, FACE);
                            write(dc, c.x + base_x + base_x / 2, c.y,
                                  &shown.0, shown.1, ink);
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
                                  &shown.0, shown.1, ink);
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
                            let tw = text_width(dc, &shown.0[..shown.1]);
                            let nudge = if c.pressed { 1 } else { 0 };
                            write(dc,
                                  c.x + (c.w - tw) / 2 + nudge,
                                  c.y + (c.h - line) / 2 + nudge,
                                  &shown.0, shown.1, ink);
                        }
                    }
                }
                CLASS_EDIT if c.style & ES_MULTILINE != 0 => {
                    // A box of text, wrapped and top-aligned; a read-only
                    // one is the dialog's colour and has no caret, as
                    // Windows draws the box PuTTY puts a host key in.
                    let read_only = c.style & ES_READONLY != 0;
                    box_(dc, c.x, c.y, c.x + c.w, c.y + c.h,
                         if read_only { FACE } else { FIELD });
                    if !read_only {
                        edge(dc, c.x, c.y, c.w, c.h,
                             if focused { FOCUS_EDGE } else { SHADOW });
                    }
                    write_wrapped(dc, c.x + 2, c.y + 2, c.w - 4, c.h - 4,
                                  &shown.0, shown.1, ink, line);
                }
                CLASS_EDIT => {
                    box_(dc, c.x, c.y, c.x + c.w, c.y + c.h, FIELD);
                    edge(dc, c.x, c.y, c.w, c.h,
                         if focused { FOCUS_EDGE } else { SHADOW });
                    write(dc, c.x + 2, c.y + (c.h - line) / 2,
                          &shown.0, shown.1, ink);
                    if focused {
                        // The caret, drawn rather than blinked: a
                        // blink needs a timer this loop does not run,
                        // and a steady bar still says where typing
                        // lands.
                        let at_x = c.x + 2 + text_width(dc, &c.text[..c.len.min(TEXT_MAX)]);
                        box_(dc, at_x, c.y + 2, at_x + 1,
                                    c.y + c.h - 2, TEXT);
                    }
                }
                CLASS_LISTBOX | CLASS_COMBOBOX | CLASS_TREEVIEW => {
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
                        let indent = if c.class == CLASS_TREEVIEW {
                            2 * base_x * (&raw const ITEM_DEPTH as *const u8)
                                .add(c.items_at + n).read() as i32
                        } else {
                            0
                        };
                        let len = item.iter().position(|&b| b == 0)
                            .unwrap_or(ITEM_MAX);
                        let y = c.y + 1 + row * line;
                        let picked = c.chosen >= 0
                            && c.chosen as usize == n
                            && (c.class == CLASS_LISTBOX || c.class == CLASS_TREEVIEW);
                        if picked {
                            box_(dc, c.x + 1, y, c.x + c.w - 1,
                                        y + line, SELECTED);
                        }
                        write(dc, c.x + 2 + indent, y, &item, len,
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
                    // Static text, which is most of a dialog: wrapped at
                    // the control's width, broken where the text breaks.
                    let _ = HILIGHT;
                    write_wrapped(dc, c.x, c.y, c.w, c.h, &shown.0, shown.1,
                                  ink, line);
                }
            }
        }
        if !old_font.is_null() {
            SelectObject(dc, old_font);
        }
        crate::draw::ReleaseDC(shown, dc);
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
        f(crate::wm::handle_of(dlg.window), WM_COMMAND,
          ((code as usize) << 16) | id as usize,
          if control == usize::MAX { 0 } else { control_handle(control) as isize });
    }
}

/// Which control is under a point, topmost last - the order they were
/// created, which is the order a template lists them.
/// A click in a list chooses the row under it, which is most of what a
/// list is for. Rows are a line high, starting one pixel in.
/// A press or release at a point in a dialog: a press marks the control
/// under it and gives it the focus, a release over the same control
/// clicks it. True when the dialog needs painting again.
fn mouse_event(d: usize, message: u32, x: i32, y: i32) -> bool {
    let mut dirty = false;
    match message {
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
    dirty
}

fn pick_row(i: usize, y: i32) {
    let dialog = with_control(i, |c| c.dialog).unwrap_or(usize::MAX);
    let line = with_dialog(dialog, |d| d.base.1).unwrap_or(16);
    with_control(i, |c| {
        if (c.class == CLASS_LISTBOX || c.class == CLASS_TREEVIEW) && c.items > 0 {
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
        CLASS_TREEVIEW => {
            notify_tree(d, i, TVN_SELCHANGED);
        }
        _ => {}
    }
}

// ---- trees -----------------------------------------------------------

pub const WM_NOTIFY: u32 = 0x004E;
const TVM_INSERTITEMA: u32 = 0x1100;
const TVM_DELETEITEM: u32 = 0x1101;
const TVM_EXPAND: u32 = 0x1102;
const TVM_GETCOUNT: u32 = 0x1105;
const TVM_SETIMAGELIST: u32 = 0x1109;
const TVM_GETNEXTITEM: u32 = 0x110A;
const TVM_SELECTITEM: u32 = 0x110B;
const TVM_GETITEMA: u32 = 0x110C;
const TVM_SETITEMA: u32 = 0x110D;
const TVM_ENSUREVISIBLE: u32 = 0x1114;
const TVM_INSERTITEMW: u32 = 0x1132;
const TVM_GETITEMW: u32 = 0x113E;
const TVM_SETITEMW: u32 = 0x113F;
const TVGN_ROOT: usize = 0;
const TVGN_NEXT: usize = 1;
const TVGN_PARENT: usize = 3;
const TVGN_CHILD: usize = 4;
const TVGN_CARET: usize = 9;
const TVIF_TEXT: u32 = 1;
const TVIF_PARAM: u32 = 4;
const TVIF_STATE: u32 = 8;
const TVIS_SELECTED: u32 = 2;
const TVIS_EXPANDED: u32 = 0x20;
/// TVN_SELCHANGEDA: TVN_FIRST (-400) minus two, as the u32 the
/// notification header carries.
const TVN_SELCHANGED: u32 = (-402i32) as u32;
/// TVI_ROOT, the "parent" that means the top level.
const TVI_ROOT: usize = 0xFFFF_0000;

/// An item's handle: which control, and which of its items, plus one
/// so that no handle is zero. Items within a control never move, so a
/// handle stays good until the tree is emptied.
const TREE_MARK: usize = 0x3000_0000;

fn tree_handle(ci: usize, n: usize) -> isize {
    (TREE_MARK | (ci << 12) | (n + 1)) as isize
}

fn tree_item(h: usize) -> Option<(usize, usize)> {
    if h & 0xF000_0000 != TREE_MARK || h & 0xFFF == 0 {
        return None;
    }
    Some(((h >> 12) & 0xFFFF, (h & 0xFFF) - 1))
}

unsafe fn item_depth(ci: usize, n: usize) -> u8 {
    unsafe {
        let at = with_control(ci, |c| c.items_at).unwrap_or(usize::MAX);
        if at == usize::MAX { 0 } else { (&raw const ITEM_DEPTH as *const u8).add(at + n).read() }
    }
}

/// Text from a program, narrow or wide, into an item's slot.
unsafe fn item_text_from(slot: *mut [u8; ITEM_MAX], text: *const u8, wide: bool) {
    unsafe {
        let mut n = 0;
        if !text.is_null() && (text as usize) > 0xFFFF {
            while n + 1 < ITEM_MAX {
                let b = if wide {
                    let c = (text as *const u16).add(n).read_unaligned();
                    if c == 0 { 0 } else if c < 0x80 { c as u8 } else { b'?' }
                } else {
                    text.add(n).read()
                };
                if b == 0 {
                    break;
                }
                (*slot)[n] = b;
                n += 1;
            }
        }
        (*slot)[n] = 0;
    }
}

/// WM_NOTIFY to the dialog's procedure about a tree, with an
/// NMTREEVIEW whose `itemNew` names the chosen item and carries its
/// value - which is what a program reads to know what was picked.
fn notify_tree(d: usize, ci: usize, code: u32) {
    let Some(dlg) = with_dialog(d, |x| *x) else { return };
    if dlg.proc_ == 0 {
        return;
    }
    unsafe {
        let (id, chosen, at) = with_control(ci, |c| (c.id, c.chosen, c.items_at)).unwrap_or((0, -1, usize::MAX));
        #[repr(C, align(8))]
        struct Aligned([u8; 152]);
        let mut nm = Aligned([0u8; 152]);
        let b = nm.0.as_mut_ptr();
        (b as *mut usize).write(control_handle(ci) as usize);          // hwndFrom
        (b.add(8) as *mut usize).write(id as usize);                   // idFrom
        (b.add(16) as *mut u32).write(code);                           // code
        if chosen >= 0 && at != usize::MAX {
            let item = b.add(88);                                      // itemNew
            (item as *mut u32).write(TVIF_PARAM | TVIF_STATE);
            (item.add(8) as *mut isize).write(tree_handle(ci, chosen as usize));
            (item.add(16) as *mut u32).write(TVIS_SELECTED | TVIS_EXPANDED);
            (item.add(48) as *mut isize).write((&raw const ITEM_VALUE as *const isize).add(at + chosen as usize).read());
        }
        let f: extern "win64" fn(Handle, u32, usize, isize) -> isize =
            core::mem::transmute(dlg.proc_);
        f(crate::wm::handle_of(dlg.window), WM_NOTIFY, id as usize, b as isize);
    }
}

/// The tree's own messages, for a control of that class.
unsafe fn tree_message(i: usize, message: u32, wparam: usize, lparam: isize) -> Option<isize> {
    unsafe {
        let d = with_control(i, |c| c.dialog)?;
        Some(match message {
            TVM_INSERTITEMA | TVM_INSERTITEMW => {
                let ins = lparam as *const u8;
                if ins.is_null() {
                    return Some(0);
                }
                let parent = (ins as *const usize).read_unaligned();
                let item = ins.add(16);
                let mask = (item as *const u32).read_unaligned();
                let text = (item.add(24) as *const *const u8).read_unaligned();
                let value = (item.add(48) as *const isize).read_unaligned();
                let depth = match tree_item(parent) {
                    Some((pc, pn)) if pc == i => item_depth(i, pn) + 1,
                    _ => 0,
                };
                make_last(i);
                let slot = ITEM_NEXT;
                if slot >= MAX_ITEMS {
                    return Some(0);
                }
                ITEM_NEXT += 1;
                let into = (&raw mut ITEM_POOL as *mut [u8; ITEM_MAX]).add(slot);
                if mask & TVIF_TEXT != 0 {
                    item_text_from(into, text, message == TVM_INSERTITEMW);
                } else {
                    (*into)[0] = 0;
                }
                (&raw mut ITEM_DEPTH as *mut u8).add(slot).write(depth);
                (&raw mut ITEM_VALUE as *mut isize).add(slot).write(if mask & TVIF_PARAM != 0 { value } else { 0 });
                let n = with_control(i, |c| {
                    if c.items == 0 {
                        c.items_at = slot;
                    }
                    c.items += 1;
                    c.items - 1
                }).unwrap_or(0);
                mark_dirty(d);
                tree_handle(i, n)
            }
            TVM_DELETEITEM => {
                // Only emptying the whole tree is supported, which is
                // how a program rebuilds one. A single item stays.
                if lparam as usize == TVI_ROOT || lparam == 0 {
                    release_items(i);
                    mark_dirty(d);
                }
                1
            }
            TVM_GETCOUNT => with_control(i, |c| c.items as isize).unwrap_or(0),
            TVM_EXPAND | TVM_ENSUREVISIBLE | TVM_SETITEMA | TVM_SETITEMW => 1,
            TVM_SETIMAGELIST => 0,
            TVM_SELECTITEM => {
                if wparam == TVGN_CARET {
                    match tree_item(lparam as usize) {
                        Some((c, n)) if c == i => {
                            with_control(i, |x| x.chosen = n as i32);
                            mark_dirty(d);
                            notify_tree(d, i, TVN_SELCHANGED);
                            1
                        }
                        None if lparam == 0 => {
                            with_control(i, |x| x.chosen = -1);
                            1
                        }
                        _ => 0,
                    }
                } else {
                    1
                }
            }
            TVM_GETNEXTITEM => {
                let (items, chosen) = with_control(i, |c| (c.items, c.chosen)).unwrap_or((0, -1));
                let from = tree_item(lparam as usize).filter(|(c, _)| *c == i).map(|(_, n)| n);
                let found: Option<usize> = match wparam {
                    TVGN_CARET => if chosen >= 0 { Some(chosen as usize) } else { None },
                    TVGN_ROOT => (0..items).find(|&n| item_depth(i, n) == 0),
                    TVGN_NEXT => from.and_then(|n| {
                        let depth = item_depth(i, n);
                        ((n + 1)..items).find(|&k| item_depth(i, k) <= depth)
                            .filter(|&k| item_depth(i, k) == depth)
                    }),
                    TVGN_CHILD => from.filter(|&n| n + 1 < items && item_depth(i, n + 1) == item_depth(i, n) + 1).map(|n| n + 1),
                    TVGN_PARENT => from.and_then(|n| {
                        let depth = item_depth(i, n);
                        if depth == 0 { None } else { (0..n).rev().find(|&k| item_depth(i, k) + 1 == depth) }
                    }),
                    _ => None,
                };
                found.map(|n| tree_handle(i, n)).unwrap_or(0)
            }
            TVM_GETITEMA | TVM_GETITEMW => {
                let item = lparam as *mut u8;
                if item.is_null() {
                    return Some(0);
                }
                let mask = (item as *const u32).read_unaligned();
                let Some((c, n)) = tree_item((item.add(8) as *const usize).read_unaligned()) else {
                    return Some(0);
                };
                let (items, chosen, at) = with_control(i, |x| (x.items, x.chosen, x.items_at)).unwrap_or((0, -1, usize::MAX));
                if c != i || n >= items || at == usize::MAX {
                    return Some(0);
                }
                if mask & TVIF_PARAM != 0 {
                    (item.add(48) as *mut isize).write_unaligned((&raw const ITEM_VALUE as *const isize).add(at + n).read());
                }
                if mask & TVIF_STATE != 0 {
                    let mut state = TVIS_EXPANDED;
                    if chosen == n as i32 { state |= TVIS_SELECTED; }
                    (item.add(16) as *mut u32).write_unaligned(state);
                }
                if mask & TVIF_TEXT != 0 {
                    let out = (item.add(24) as *const *mut u8).read_unaligned();
                    let room = (item.add(32) as *const i32).read_unaligned().max(0) as usize;
                    if !out.is_null() && room > 0 {
                        let text = (&raw const ITEM_POOL as *const [u8; ITEM_MAX]).add(at + n).read();
                        let len = text.iter().position(|&b| b == 0).unwrap_or(ITEM_MAX).min(room - 1);
                        if message == TVM_GETITEMW {
                            for k in 0..len { (out as *mut u16).add(k).write_unaligned(text[k] as u16); }
                            (out as *mut u16).add(len).write_unaligned(0);
                        } else {
                            core::ptr::copy_nonoverlapping(text.as_ptr(), out, len);
                            out.add(len).write(0);
                        }
                    }
                }
                1
            }
            _ => return None,
        })
    }
}

/// The dialog a control sits in is owed a paint.
fn mark_dirty(d: usize) {
    if let Some(w) = with_dialog(d, |x| x.window) {
        unsafe { (&raw mut WINDOW_DIRTY as *mut bool).add(w).write(true) };
    }
}

/// A child window of a dialog is a control of that dialog: the way a
/// program that lays its dialogs out by hand, as PuTTY does, makes
/// every one of its buttons, fields and lists. The class is by name,
/// the position is in the dialog's own pixels, and the menu handle a
/// child window is given is its control id.
#[allow(clippy::too_many_arguments)]
pub(crate) unsafe fn create_control(
    parent: Handle, class: *const u8, text: *const u8, style: u32,
    x: i32, y: i32, w: i32, h: i32, id: u16,
) -> Handle {
    unsafe {
        let Some(d) = dialog_of_window(parent) else {
            return core::ptr::null_mut();
        };
        let Some(ci) = free_control() else {
            crate::say(&[b"no room for another control"], &[]);
            return core::ptr::null_mut();
        };
        let mut name = [0u8; TEXT_MAX];
        let mut named = 0;
        let ordinal = if (class as usize) <= 0xFFFF {
            class as usize as u16
        } else {
            while named + 1 < TEXT_MAX {
                let b = class.add(named).read();
                if b == 0 { break; }
                name[named] = b;
                named += 1;
            }
            0
        };
        let mut made = Control::EMPTY;
        made.used = true;
        made.dialog = d;
        made.id = id;
        made.class = class_of(ordinal, &name, named);
        made.style = style;
        made.x = x;
        made.y = y;
        made.w = w.max(0);
        made.h = h.max(0);
        made.len = 0;
        if !text.is_null() && (text as usize) > 0xFFFF {
            while made.len + 1 < TEXT_MAX {
                let b = text.add(made.len).read();
                if b == 0 { break; }
                made.text[made.len] = b;
                made.len += 1;
            }
        }
        made.text[made.len] = 0;
        made.enabled = style & WS_DISABLED == 0;
        (&raw mut CONTROLS as *mut Control).add(ci).write(made);
        mark_dirty(d);
        control_handle(ci)
    }
}

/// A control taken down by its handle, for `DestroyWindow`.
pub(crate) unsafe fn destroy_control(h: Handle) -> bool {
    unsafe {
        let Some(i) = control_index(h) else { return false };
        let d = with_control(i, |c| c.dialog);
        release_items(i);
        (&raw mut CONTROLS as *mut Control).add(i).write(Control::EMPTY);
        if let Some(d) = d {
            mark_dirty(d);
        }
        true
    }
}

/// A control's rectangle in its dialog's pixels, for the rect queries.
pub(crate) fn control_rect(h: Handle) -> Option<(i32, i32, i32, i32)> {
    let i = control_index(h)?;
    with_control(i, |c| (c.x, c.y, c.w, c.h))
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

/// One turn of a dialog's own loop, which is a message loop like any
/// other: the thread's messages are taken, the dialog's own are the
/// dialog manager's to act on, and the rest go to the windows they are
/// for - a program's other windows go on being painted and told things
/// while its dialog is up. True while the dialog is still open.
pub fn pump(d: usize) -> bool {
    unsafe {
        let Some(dlg) = with_dialog(d, |x| *x) else { return false };
        if dlg.ended {
            return false;
        }
        const WM_QUIT: u32 = 0x0012;
        let window = crate::wm::handle_of(dlg.window);
        for _ in 0..32 {
            let Some(m) = crate::queue::take() else { break };
            if m.message == WM_QUIT {
                // The program is ending: the dialog ends, and the loop
                // that started it hears the quit in its turn.
                crate::queue::PostQuitMessage(m.wparam as i32);
                with_dialog(d, |x| x.ended = true);
                break;
            }
            if IsDialogMessageA(window, &m) == 0 {
                crate::events::TranslateMessage(&m);
                crate::queue::DispatchMessageW(&m);
            }
            if with_dialog(d, |x| x.ended).unwrap_or(true) {
                break;
            }
        }
        if with_dialog(d, |x| x.ended).unwrap_or(true) {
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
        let depths = core::slice::from_raw_parts_mut(&raw mut ITEM_DEPTH as *mut u8, MAX_ITEMS);
        depths[at..ITEM_NEXT].rotate_left(n);
        let values = core::slice::from_raw_parts_mut(&raw mut ITEM_VALUE as *mut isize, MAX_ITEMS);
        values[at..ITEM_NEXT].rotate_left(n);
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
            crate::focus::leaving(crate::wm::handle_of(window));
            // Gone for good, so the kernel can give its surface to the
            // next window - a hide would keep it.
            muninn_window(RELEASE, window as u64, 0, 0);
            crate::wm::dialog_window_gone(window);
            (&raw mut WINDOW_DIRTY as *mut bool).add(window).write(false);
        }
        if let Some(font) = with_dialog(d, |x| x.font).filter(|&f| f != 0) {
            DeleteObject(font as Handle);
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
        let Some(d) = build(template, proc_, true) else {
            crate::say(&[b"a modal dialog's template was refused"], &[]);
            return -1;
        };
        let window = with_dialog(d, |x| x.window).unwrap_or(0);
        let handle = crate::wm::handle_of(window);
        crate::say(&[b"modal dialog ", b" opens in window "], &[d as i64, window as i64]);
        muninn_window(SHOW, window as u64, 1, 0);
        crate::focus::activate(handle, crate::focus::WA_ACTIVE, true);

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
        crate::say(&[b"modal dialog ", b" ended with "], &[d as i64, result as i64]);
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
            crate::fail(ERROR_RESOURCE_NAME_NOT_FOUND);
            return -1;
        }
        DialogBoxIndirectParamA(instance, template, parent, proc_, param)
    }
}

/// The program has no dialog template by that name. What Windows says
/// when the resource lookup underneath `DialogBoxParam` finds nothing.
const ERROR_RESOURCE_NAME_NOT_FOUND: u32 = 1814;

/// The wide form. A template is found by number, and a template's own
/// strings are UTF-16 whichever form is called, so the name is the only
/// thing the width could change - and a name given as a string finds
/// nothing in either form, because the resource walker looks templates
/// up by number only.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn DialogBoxParamW(
    instance: Handle, name: *const u16, parent: Handle,
    proc_: usize, param: isize,
) -> isize {
    unsafe {
        if (name as usize) > 0xFFFF {
            crate::fail(ERROR_RESOURCE_NAME_NOT_FOUND);
            return -1;
        }
        DialogBoxParamA(instance, name as *const u8, parent, proc_, param)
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
        let handle = crate::wm::handle_of(window);
        muninn_window(SHOW, window as u64, 1, 0);
        crate::focus::activate(handle, crate::focus::WA_ACTIVE, true);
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
        // A key going down is the character it types, which is what the
        // dialog manager acts on: Tab, Enter, Escape, Space and text.
        0x0100 | 0x0104 => {
            unsafe { crate::events::TranslateMessage(&m) };
        }
        crate::WM_CHAR => {
            if key(d, m.wparam as u32) {
                paint(d);
            }
        }
        crate::WM_LBUTTONDOWN | crate::WM_LBUTTONUP | crate::WM_MOUSEMOVE => {
            // The point from lParam, which is the window's own
            // coordinates; MSG.pt is the screen's.
            let x = (m.lparam & 0xFFFF) as i16 as i32;
            let y = ((m.lparam >> 16) & 0xFFFF) as i16 as i32;
            if mouse_event(d, m.message, x, y) {
                paint(d);
            }
        }
        // A dialog's default for being closed is Cancel.
        crate::WM_CLOSE => {
            if key(d, 0x1B) {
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
        if with_control(i, |c| c.class).unwrap_or(0) == CLASS_TREEVIEW {
            if let Some(answer) = tree_message(i, message, wparam, lparam) {
                return answer;
            }
        }
        match message {
            EM_GETLINECOUNT => {
                let (style, w, text, len) = with_control(i, |c| (c.style, c.w, c.text, c.len))
                    .unwrap_or((0, 0, [0; TEXT_MAX], 0));
                if style & ES_MULTILINE == 0 {
                    1
                } else {
                    // Measured as it is drawn: in the dialog's font.
                    let dialog = with_control(i, |c| c.dialog).unwrap_or(usize::MAX);
                    let font = with_dialog(dialog, |d| d.font).unwrap_or(0);
                    let screen = crate::draw::GetDC(core::ptr::null_mut());
                    let old = if font != 0 { SelectObject(screen, font as Handle) } else { core::ptr::null_mut() };
                    let lines = wrapped_lines(screen, w - 4, &text, len);
                    if !old.is_null() {
                        SelectObject(screen, old);
                    }
                    crate::draw::ReleaseDC(core::ptr::null_mut(), screen);
                    lines as isize
                }
            }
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

/// The wide form: the control found by id, then sent the message as
/// `SendMessageW` sends it, so text crosses at the same width. A window
/// that is not one fails as an invalid handle; a window with no control
/// of that id fails as Windows' `GetDlgItem` does.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn SendDlgItemMessageW(
    window: Handle, id: i32, message: u32, wparam: usize, lparam: isize,
) -> isize {
    const ERROR_CONTROL_ID_NOT_FOUND: u32 = 1421;
    unsafe {
        if crate::wm::IsWindow(window) == 0 {
            crate::fail(crate::ERROR_INVALID_WINDOW_HANDLE);
            return 0;
        }
        let control = GetDlgItem(window, id);
        if control.is_null() {
            crate::fail(ERROR_CONTROL_ID_NOT_FOUND);
            return 0;
        }
        crate::queue::SendMessageW(control, message, wparam, lparam)
    }
}

/// `send`, for a caller whose text is UTF-16. The messages that carry a
/// string in are given a narrowed copy; the ones that fill a buffer fill
/// a narrow one, which is then widened into the caller's. Everything
/// else carries numbers and goes across as it is.
pub(crate) unsafe fn send_wide(
    window: Handle, message: u32, wparam: usize, lparam: isize,
) -> isize {
    unsafe {
        match message {
            WM_SETTEXT | LB_ADDSTRING | CB_ADDSTRING => {
                if lparam == 0 {
                    return send(window, message, wparam, 0);
                }
                let from = lparam as *const u16;
                let mut narrow = [0u8; TEXT_MAX];
                let mut n = 0;
                while n + 1 < TEXT_MAX {
                    let c = from.add(n).read_unaligned();
                    if c == 0 {
                        break;
                    }
                    narrow[n] = if c < 0x80 { c as u8 } else { b'?' };
                    n += 1;
                }
                send(window, message, wparam, narrow.as_ptr() as isize)
            }
            WM_GETTEXT | LB_GETTEXT => {
                let into = lparam as *mut u16;
                if into.is_null() {
                    return send(window, message, wparam, 0);
                }
                // WM_GETTEXT's buffer is wparam characters long; an
                // item's text is at most what an item holds.
                let room = if message == WM_GETTEXT { wparam.min(TEXT_MAX) } else { TEXT_MAX };
                let mut narrow = [0u8; TEXT_MAX];
                let got = send(window, message, room, narrow.as_mut_ptr() as isize);
                if got < 0 {
                    return got;
                }
                for k in 0..got as usize {
                    into.add(k).write_unaligned(narrow[k] as u16);
                }
                if message == LB_GETTEXT || room > 0 {
                    into.add(got as usize).write_unaligned(0);
                }
                got
            }
            _ => send(window, message, wparam, lparam),
        }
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
    window: Handle, rect: *mut i32,
) -> i32 {
    unsafe {
        if rect.is_null() {
            return 0;
        }
        let known = dialog_of_window(window).and_then(|d| with_dialog(d, |x| x.base));
        let (bx, by) = known.unwrap_or_else(|| cell(core::ptr::null_mut()));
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

/// The control a dialog has the focus on, when the window with the
/// keyboard is that dialog's: what `GetFocus` answers there.
pub(crate) fn focus_control(focus: Handle) -> Option<Handle> {
    let d = dialog_of_window(focus)?;
    let at = with_dialog(d, |x| x.focus).filter(|&i| i != usize::MAX)?;
    Some(control_handle(at))
}

/// Gives a control of a dialog the focus. False for a handle that is no
/// control, which is `SetFocus`'s to deal with.
pub(crate) fn set_focus_control(control: Handle) -> bool {
    let Some(i) = control_index(control) else { return false };
    if let Some(d) = with_control(i, |c| c.dialog) {
        with_dialog(d, |dlg| dlg.focus = i);
    }
    true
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

/// Which dialog a control is in, by its window's handle.
pub(crate) fn control_parent(h: Handle) -> Option<Handle> {
    let d = with_control(control_index(h)?, |c| c.dialog)?;
    with_dialog(d, |x| x.window).map(crate::wm::handle_of)
}

pub(crate) fn control_enabled(h: Handle) -> Option<bool> {
    with_control(control_index(h)?, |c| c.enabled)
}

/// Turns a control on or off. Whether it was on.
pub(crate) fn enable_control(h: Handle, on: bool) -> Option<bool> {
    with_control(control_index(h)?, |c| core::mem::replace(&mut c.enabled, on))
}

/// Moving a control, which a program does when it rearranges a page.
#[unsafe(no_mangle)]
pub extern "win64" fn MoveWindow(
    control: Handle, x: i32, y: i32, w: i32, h: i32, repaint: i32,
) -> i32 {
    let Some(i) = control_index(control) else {
        // Not a control: a window of its own, which takes the size.
        // Where it is on the screen is the desktop's to say.
        return (unsafe {
            crate::set_window_pos(control, x, y, w, h, crate::SWP_NOZORDER | crate::SWP_NOACTIVATE)
        }) as i32;
    };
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
        // Said on the console as well, because a message box is how a
        // program explains itself when something is wrong, and on a
        // machine with no one at the screen the console is what is read.
        crate::say(&[b"message box: ", text], &[]);

        // Sized to the message: lines at the program's newlines, long
        // ones wrapped at a width that reads, the box as wide as the
        // longest and as tall as there are lines. Four dialog units to a
        // character across, eight to a line down.
        const WRAP: usize = 64;
        let mut lines = 0usize;
        let mut longest = 0usize;
        let mut run = 0usize;
        for &c in text.iter().chain(core::iter::once(&b'\n')) {
            if c == b'\n' || run == WRAP {
                lines += 1;
                longest = longest.max(run);
                run = 0;
                if c == b'\n' {
                    continue;
                }
            }
            if c != b'\r' {
                run += 1;
            }
        }
        // One more than the hard count: the static control wraps at word
        // boundaries, which can take a line more than cutting at WRAP.
        let lines = lines.max(1) + 1;
        let width = (4 * longest as i32 + 24).clamp(120, 4 * WRAP as i32 + 24) as u16;
        let text_h = (8 * lines as i32 + 4) as u16;
        let button_y = text_h + 12;
        let height = button_y + 22;

        let mut buf = [0u8; 2048];
        let b = &mut buf[..];
        let mut at = 0usize;
        const WS_VISIBLE_: u32 = 0x1000_0000;
        const WS_CHILD: u32 = 0x4000_0000;
        const WS_TABSTOP_: u32 = 0x0001_0000;

        // DS_SETFONT, and for the size the number that asks for the font
        // messages are written in, as Windows writes a message box.
        put32(b, &mut at, WS_VISIBLE_ | 0x40);  // style
        put32(b, &mut at, 0);            // extended style
        put16(b, &mut at, 2);            // two controls
        put16(b, &mut at, 0);            // x
        put16(b, &mut at, 0);            // y
        put16(b, &mut at, width);        // cx
        put16(b, &mut at, height);       // cy
        put16(b, &mut at, 0);            // no menu
        put16(b, &mut at, 0);            // no class
        put16(b, &mut at, 0);            // no title
        put16(b, &mut at, 0x7FFF);       // the message font
        put16(b, &mut at, 0);            // whatever it is called

        align4(b, &mut at);
        put32(b, &mut at, WS_VISIBLE_ | WS_CHILD);
        put32(b, &mut at, 0);
        put16(b, &mut at, 8);
        put16(b, &mut at, 8);
        put16(b, &mut at, width - 16);
        put16(b, &mut at, text_h);
        put16(b, &mut at, 0xFFFF);  // an id nothing asks for
        put16(b, &mut at, 0xFFFF);  // the class is an ordinal
        put16(b, &mut at, 0x0082);  // static
        // The text, wrapped where the measuring wrapped it, so that the
        // static control's lines are the lines that were counted.
        let mut run = 0usize;
        for &c in text {
            if c == b'\r' {
                continue;
            }
            if c == b'\n' {
                put16(b, &mut at, b'\n' as u16);
                run = 0;
                continue;
            }
            // No breaks of its own: the static control wraps at word
            // boundaries. Breaking here at a fixed column cut words in
            // half, "publ" / "ickey".
            put16(b, &mut at, c as u16);
            run += 1;
        }
        put16(b, &mut at, 0);
        put16(b, &mut at, 0);       // no creation data

        align4(b, &mut at);
        put32(b, &mut at, WS_VISIBLE_ | WS_CHILD | WS_TABSTOP_);
        put32(b, &mut at, 0);
        put16(b, &mut at, (width / 2 - 16) as u16);
        put16(b, &mut at, button_y);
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

/// A window's own text goes through its procedure, which may do what it
/// likes with it; what `DefWindowProc` does is keep it (wm.rs).
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn SetWindowTextA(h: Handle, text: *const u8) -> i32 {
    unsafe {
        if let Some(i) = control_index(h) {
            return control_message(i, WM_SETTEXT, 0, text as isize) as i32;
        }
        if dialog_of_window(h).is_some() {
            return crate::wm::set_text(h, crate::wm::widened(text)) as i32;
        }
        (crate::queue::send(h, WM_SETTEXT, 0, text as isize, false) > 0) as i32
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetWindowTextA(h: Handle, into: *mut u8, max: i32) -> i32 {
    unsafe {
        if into.is_null() || max <= 0 {
            return 0;
        }
        if let Some(i) = control_index(h) {
            return control_message(i, WM_GETTEXT, max as usize, into as isize) as i32;
        }
        if dialog_of_window(h).is_some() {
            return crate::wm::put_narrow(&crate::wm::text_of(h).unwrap_or_default(), into, max);
        }
        into.write(0);
        crate::queue::send(h, WM_GETTEXT, max as usize, into as isize, false) as i32
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetWindowTextLengthA(h: Handle) -> i32 {
    unsafe {
        if let Some(i) = control_index(h) {
            return control_message(i, WM_GETTEXTLENGTH, 0, 0) as i32;
        }
        match dialog_of_window(h) {
            Some(_) => crate::wm::narrowed(&crate::wm::text_of(h).unwrap_or_default()).len() as i32,
            None => crate::queue::send(h, WM_GETTEXTLENGTH, 0, 0, false) as i32,
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetWindowTextLengthW(h: Handle) -> i32 {
    unsafe {
        if control_index(h).is_some() {
            return GetWindowTextLengthA(h);
        }
        match dialog_of_window(h) {
            Some(_) => crate::wm::text_of(h).map_or(0, |t| t.len() as i32),
            None => crate::queue::send(h, WM_GETTEXTLENGTH, 0, 0, true) as i32,
        }
    }
}

/// The wide forms. A control keeps its text narrow: a character outside
/// the first hundred and twenty-eight becomes a question mark on the way
/// in and stays one on the way out, which is what this font can draw. A
/// window's own text is kept as it was given.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn SetWindowTextW(h: Handle, text: *const u16) -> i32 {
    unsafe {
        if control_index(h).is_none() {
            if dialog_of_window(h).is_some() {
                return crate::wm::set_text(h, crate::wm::wide_at(text)) as i32;
            }
            return (crate::queue::send(h, WM_SETTEXT, 0, text as isize, true) > 0) as i32;
        }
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
pub unsafe extern "win64" fn GetWindowTextW(h: Handle, into: *mut u16, max: i32) -> i32 {
    unsafe {
        if into.is_null() || max <= 0 {
            return 0;
        }
        if control_index(h).is_none() {
            if dialog_of_window(h).is_some() {
                return crate::wm::put_wide(&crate::wm::text_of(h).unwrap_or_default(), into, max);
            }
            into.write_unaligned(0);
            return crate::queue::send(h, WM_GETTEXT, max as usize, into as isize, true) as i32;
        }
        let mut narrow = [0u8; TEXT_MAX];
        let n = GetWindowTextA(h, narrow.as_mut_ptr(), (max as usize).min(TEXT_MAX) as i32);
        for k in 0..n as usize {
            into.add(k).write_volatile(narrow[k] as u16);
        }
        into.add(n.max(0) as usize).write_volatile(0);
        n
    }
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
    let Some(i) = control_index(h) else {
        // A window of its own: Windows' order of messages, the size,
        // and showing or hiding (lib.rs). A dialog's window is sized as
        // before; a handle that is no window is refused.
        if dialog_of_window(h).is_some() {
            // A dialog's window takes the size, as it always has.
            if flags & SWP_NOSIZE == 0 {
                unsafe { crate::resize_window(h, w, h_) };
            }
            return 1;
        }
        return unsafe { crate::set_window_pos(h, x, y, w, h_, flags) } as i32;
    };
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
