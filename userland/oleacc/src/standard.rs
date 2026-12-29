//! The standard object for a window: what can be said about any window
//! from outside it.
//!
//! There are two that matter. The window's (OBJID_WINDOW) has the
//! window's name, place and state, and seven children, always the same:
//! the parts of a frame and the client area. The client area's
//! (OBJID_CLIENT) has the windows inside it as children, front to back.
//! Between them they make one tree with the desktop at the top.
//!
//! The frame parts are the system menu, the title bar, the menu bar, the
//! two scroll bars and the size grip. A window here has none of them
//! from the system - what looks like a title bar is the program's own
//! drawing - so each says that it is invisible and has no place, which
//! is what Windows says for a window without one.
//!
//! What differs from Windows: the sentences that describe each frame
//! part (`get_accDescription`) are not given; the caret and the mouse
//! pointer have no object; and a script cannot ask by name - the
//! `IDispatch` half says E_NOTIMPL. Every caller in C or C++ uses the
//! table directly.

use crate::com::{self, E_INVALIDARG, E_NOINTERFACE, E_NOTIMPL, E_OUTOFMEMORY, Guid, IID_IUNKNOWN, S_FALSE, S_OK};
use crate::variant::Variant;
use crate::{E_FAIL, IID_IACCESSIBLE, IID_IDISPATCH, IID_IENUMVARIANT, IID_IOLEWINDOW, Object, Window, put};
use alloc::boxed::Box;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU32, AtomicUsize, Ordering::*};

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Rect {
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
}

#[link(name = "user32", kind = "raw-dylib")]
unsafe extern "system" {
    fn IsWindow(window: Window) -> i32;
    fn GetWindow(window: Window, which: u32) -> Window;
    fn GetAncestor(window: Window, which: u32) -> Window;
    fn GetDesktopWindow() -> Window;
    fn GetForegroundWindow() -> Window;
    fn GetFocus() -> Window;
    fn GetWindowLongW(window: Window, which: i32) -> i32;
    fn GetWindowTextLengthW(window: Window) -> i32;
    fn GetWindowTextW(window: Window, into: *mut u16, room: i32) -> i32;
    fn GetWindowRect(window: Window, into: *mut Rect) -> i32;
    fn GetClientRect(window: Window, into: *mut Rect) -> i32;
    fn ClientToScreen(window: Window, point: *mut [i32; 2]) -> i32;
}

#[link(name = "oleaut32", kind = "raw-dylib")]
unsafe extern "system" {
    fn SysAllocStringLen(text: *const u16, n: u32) -> *mut u16;
}

const DISP_E_MEMBERNOTFOUND: i32 = 0x8002_0003u32 as i32;

// OBJID_*: the window itself, and its seven children.
const WINDOW: i32 = 0;
const SYSTEM_MENU: i32 = -1;
const TITLE_BAR: i32 = -2;
const MENU_BAR: i32 = -3;
const CLIENT: i32 = -4;
const DOWN_BAR: i32 = -5;
const ACROSS_BAR: i32 = -6;
const SIZE_GRIP: i32 = -7;
const PARTS: usize = 7;

const ROLE_PUSHBUTTON: i32 = 43;
const ROLE_INDICATOR: i32 = 39;

const STATE_UNAVAILABLE: i32 = 0x1;
const STATE_FOCUSED: i32 = 0x4;
const STATE_INVISIBLE: i32 = 0x8000;
const STATE_OFFSCREEN: i32 = 0x1_0000;
const STATE_SIZEABLE: i32 = 0x2_0000;
const STATE_MOVEABLE: i32 = 0x4_0000;
const STATE_FOCUSABLE: i32 = 0x10_0000;

/// What a frame part is: its role, its name, and the names of the
/// pieces it has.
struct Part {
    role: i32,
    name: &'static str,
    pieces: &'static [&'static str],
}

fn part(which: i32) -> Part {
    let (role, name, pieces): (i32, _, &[&str]) = match which {
        WINDOW => (9, "", &[]),
        SYSTEM_MENU => (2, "System", &[]),
        TITLE_BAR => (1, "", &["IME", "Minimize", "Maximize", "Context help", "Close"]),
        MENU_BAR => (2, "Application", &[]),
        CLIENT => (10, "", &[]),
        DOWN_BAR => (3, "Vertical", &["Line up", "Page up", "Position", "Page down", "Line down"]),
        ACROSS_BAR => (3, "Horizontal", &["Column left", "Page left", "Position", "Page right", "Column right"]),
        _ => (4, "", &[]),
    };
    Part { role, name, pieces }
}

/// One object, with a table for each of its interfaces.
#[repr(C)]
struct Standard {
    accessible: *const AccessibleTable,
    list: *const ListTable,
    ole_window: *const OleWindowTable,
    count: AtomicU32,
    /// How far the list of children was read.
    at: AtomicUsize,
    window: Window,
    part: i32,
}

/// The standard object for a part of a window, if the part has one.
pub fn new(window: Window, part: i32) -> Option<Object> {
    if !(SIZE_GRIP..=WINDOW).contains(&part) {
        return None;
    }
    Some(Box::into_raw(Box::new(Standard {
        accessible: &ACCESSIBLE,
        list: &LIST,
        ole_window: &OLE_WINDOW,
        count: AtomicU32::new(1),
        at: AtomicUsize::new(0),
        window,
        part,
    })) as Object)
}

fn found(window: Window, part: i32) -> Object {
    new(window, part).unwrap_or(core::ptr::null_mut())
}

/// What a child number given to one of the calls means.
#[derive(Clone, Copy, PartialEq)]
enum Which {
    /// The window, its client area or a frame part.
    Whole(i32),
    /// A piece of a frame part, counted from one.
    Piece(i32, usize),
}

impl Standard {
    /// The object behind any of its interfaces.
    unsafe fn of<'a>(interface: Object, index: usize) -> &'a Standard {
        unsafe { &*((interface as *const *const ()).sub(index) as *const Standard) }
    }

    fn itself(&self) -> Object {
        self as *const Standard as Object
    }

    fn which(&self, child: *const Variant) -> Result<Which, i32> {
        if unsafe { IsWindow(self.window) } == 0 {
            return Err(E_FAIL);
        }
        if child.is_null() {
            return Err(E_INVALIDARG);
        }
        match unsafe { child.read_unaligned() }.as_number() {
            Some(0) => Ok(Which::Whole(self.part)),
            Some(id) if self.part == WINDOW && (SIZE_GRIP..WINDOW).contains(&id) => Ok(Which::Whole(id)),
            Some(id) if id > 0 && id as usize <= part(self.part).pieces.len() => {
                Ok(Which::Piece(self.part, id as usize))
            }
            _ => Err(E_INVALIDARG),
        }
    }

    /// The windows in the client area, front to back.
    fn inside(&self) -> Vec<Window> {
        const GW_HWNDNEXT: u32 = 2;
        const GW_CHILD: u32 = 5;
        /// As many windows as there can be; the list changes while it
        /// is read, and must end all the same.
        const MOST: usize = 65536;
        let mut all = Vec::new();
        let mut at = unsafe { GetWindow(self.window, GW_CHILD) };
        while !at.is_null() && all.len() < MOST {
            all.push(at);
            at = unsafe { GetWindow(at, GW_HWNDNEXT) };
        }
        all
    }

    /// The children as a list gives them, `most` of them from `from`.
    fn children(&self, from: usize, most: usize) -> Vec<Variant> {
        match self.part {
            WINDOW => (from..PARTS).take(most).map(|i| Variant::number(-1 - i as i32)).collect(),
            CLIENT => self.inside().into_iter().skip(from).take(most)
                .map(|w| Variant::object(found(w, WINDOW)))
                .collect(),
            other => (from..part(other).pieces.len()).take(most).map(|i| Variant::number(i as i32 + 1)).collect(),
        }
    }

    fn how_many(&self) -> usize {
        match self.part {
            WINDOW => PARTS,
            CLIENT => self.inside().len(),
            other => part(other).pieces.len(),
        }
    }
}

fn style(window: Window) -> u32 {
    const GWL_STYLE: i32 = -16;
    unsafe { GetWindowLongW(window, GWL_STYLE) as u32 }
}

const WS_VISIBLE: u32 = 0x1000_0000;
const WS_DISABLED: u32 = 0x0800_0000;
const WS_CAPTION: u32 = 0x00C0_0000;
const WS_THICKFRAME: u32 = 0x0004_0000;

/// Where the window or its client area is on the screen.
fn place(window: Window, part: i32) -> Rect {
    let mut r = Rect::default();
    unsafe {
        if part == WINDOW {
            GetWindowRect(window, &mut r);
        } else {
            let mut corner = [0, 0];
            GetClientRect(window, &mut r);
            ClientToScreen(window, &mut corner);
            r.right += corner[0];
            r.bottom += corner[1];
            [r.left, r.top] = corner;
        }
    }
    r
}

fn parent(window: Window) -> Window {
    const GA_PARENT: u32 = 1;
    unsafe { GetAncestor(window, GA_PARENT) }
}

fn state(window: Window, part: i32) -> i32 {
    let style = style(window);
    let mut state = STATE_FOCUSABLE;
    if style & WS_VISIBLE == 0 {
        state |= STATE_INVISIBLE;
    }
    if style & WS_DISABLED != 0 {
        state |= STATE_UNAVAILABLE;
    }
    if unsafe { GetForegroundWindow() == window || GetFocus() == window } {
        state |= STATE_FOCUSED;
    }
    if part == WINDOW {
        if style & WS_CAPTION == WS_CAPTION {
            state |= STATE_MOVEABLE;
        }
        if style & WS_THICKFRAME != 0 {
            state |= STATE_SIZEABLE;
        }
    }
    // Entirely outside the window it is in, where it is cut off. The
    // desktop cuts nothing off.
    let above = parent(window);
    if part == WINDOW && !above.is_null() && above != unsafe { GetDesktopWindow() } {
        let (own, around) = (place(window, WINDOW), place(above, CLIENT));
        if own.left >= around.right || own.right <= around.left || own.top >= around.bottom || own.bottom <= around.top {
            state |= STATE_OFFSCREEN | STATE_INVISIBLE;
        }
    }
    state
}

/// Hands a string over, or says there is none.
unsafe fn string(out: *mut *mut u16, text: Option<&[u16]>) -> i32 {
    unsafe {
        put(out, core::ptr::null_mut());
        let Some(text) = text else { return S_FALSE };
        let copy = SysAllocStringLen(text.as_ptr(), text.len() as u32);
        put(out, copy);
        if copy.is_null() { E_OUTOFMEMORY } else { S_OK }
    }
}

unsafe fn plain(out: *mut *mut u16, text: &str) -> i32 {
    let text: Vec<u16> = text.encode_utf16().collect();
    unsafe { string(out, (!text.is_empty()).then_some(&text[..])) }
}

/// The text of a window: its title, or a control's own words.
fn title(window: Window) -> Vec<u16> {
    unsafe {
        let n = GetWindowTextLengthW(window).max(0) as usize;
        let mut text = alloc::vec![0u16; n + 1];
        let got = GetWindowTextW(window, text.as_mut_ptr(), text.len() as i32).clamp(0, n as i32);
        text.truncate(got as usize);
        text
    }
}

// ---- IUnknown, for all three ---------------------------------------------

unsafe fn query(this: &Standard, iid: *const Guid, out: *mut Object) -> i32 {
    if iid.is_null() || out.is_null() {
        return E_INVALIDARG;
    }
    let index = match unsafe { iid.read_unaligned() } {
        IID_IUNKNOWN | IID_IDISPATCH | IID_IACCESSIBLE => 0,
        IID_IENUMVARIANT => 1,
        IID_IOLEWINDOW => 2,
        _ => {
            unsafe { put(out, core::ptr::null_mut()) };
            return E_NOINTERFACE;
        }
    };
    this.count.fetch_add(1, Relaxed);
    unsafe { put(out, (this.itself() as *mut *const ()).add(index) as Object) };
    S_OK
}

fn release(this: &Standard) -> u32 {
    let left = this.count.fetch_sub(1, AcqRel) - 1;
    if left == 0 {
        drop(unsafe { Box::from_raw(this.itself() as *mut Standard) });
    }
    left
}

/// The three calls every table starts with, for the interface at a
/// place in the object.
macro_rules! unknown {
    ($index:expr, $query:ident, $add_ref:ident, $release:ident) => {
        unsafe extern "system" fn $query(this: Object, iid: *const Guid, out: *mut Object) -> i32 {
            unsafe { query(Standard::of(this, $index), iid, out) }
        }
        unsafe extern "system" fn $add_ref(this: Object) -> u32 {
            unsafe { Standard::of(this, $index) }.count.fetch_add(1, Relaxed) + 1
        }
        unsafe extern "system" fn $release(this: Object) -> u32 {
            release(unsafe { Standard::of(this, $index) })
        }
    };
}

unknown!(0, accessible_query, accessible_add_ref, accessible_release);
unknown!(1, list_query, list_add_ref, list_release);
unknown!(2, ole_query, ole_add_ref, ole_release);

// ---- IAccessible ---------------------------------------------------------

type Child = *const Variant;
type Text = *mut *mut u16;

#[repr(C)]
struct AccessibleTable {
    query: unsafe extern "system" fn(Object, *const Guid, *mut Object) -> i32,
    add_ref: unsafe extern "system" fn(Object) -> u32,
    release: unsafe extern "system" fn(Object) -> u32,
    type_count: unsafe extern "system" fn(Object, *mut u32) -> i32,
    type_info: unsafe extern "system" fn(Object, u32, u32, *mut Object) -> i32,
    ids: unsafe extern "system" fn(Object, *const Guid, *const *const u16, u32, u32, *mut i32) -> i32,
    invoke: unsafe extern "system" fn(Object, i32, *const Guid, u32, u16, Object, *mut Variant, Object, *mut u32) -> i32,
    parent: unsafe extern "system" fn(Object, *mut Object) -> i32,
    child_count: unsafe extern "system" fn(Object, *mut i32) -> i32,
    child: unsafe extern "system" fn(Object, Child, *mut Object) -> i32,
    name: unsafe extern "system" fn(Object, Child, Text) -> i32,
    value: unsafe extern "system" fn(Object, Child, Text) -> i32,
    description: unsafe extern "system" fn(Object, Child, Text) -> i32,
    role: unsafe extern "system" fn(Object, Child, *mut Variant) -> i32,
    state: unsafe extern "system" fn(Object, Child, *mut Variant) -> i32,
    help: unsafe extern "system" fn(Object, Child, Text) -> i32,
    help_topic: unsafe extern "system" fn(Object, Text, Child, *mut i32) -> i32,
    shortcut: unsafe extern "system" fn(Object, Child, Text) -> i32,
    focus: unsafe extern "system" fn(Object, *mut Variant) -> i32,
    selection: unsafe extern "system" fn(Object, *mut Variant) -> i32,
    action: unsafe extern "system" fn(Object, Child, Text) -> i32,
    select: unsafe extern "system" fn(Object, i32, Child) -> i32,
    location: unsafe extern "system" fn(Object, *mut i32, *mut i32, *mut i32, *mut i32, Child) -> i32,
    navigate: unsafe extern "system" fn(Object, i32, Child, *mut Variant) -> i32,
    hit: unsafe extern "system" fn(Object, i32, i32, *mut Variant) -> i32,
    act: unsafe extern "system" fn(Object, Child) -> i32,
    put_name: unsafe extern "system" fn(Object, Child, *const u16) -> i32,
    put_value: unsafe extern "system" fn(Object, Child, *const u16) -> i32,
}

static ACCESSIBLE: AccessibleTable = AccessibleTable {
    query: accessible_query,
    add_ref: accessible_add_ref,
    release: accessible_release,
    type_count,
    type_info,
    ids,
    invoke,
    parent: get_parent,
    child_count,
    child,
    name,
    value,
    description,
    role,
    state: get_state,
    help,
    help_topic,
    shortcut,
    focus,
    selection,
    action,
    select,
    location,
    navigate,
    hit,
    act,
    put_name: put_text,
    put_value: put_text,
};

unsafe extern "system" fn type_count(_this: Object, out: *mut u32) -> i32 {
    if out.is_null() {
        return E_INVALIDARG;
    }
    unsafe { put(out, 0) };
    S_OK
}

unsafe extern "system" fn type_info(_this: Object, _index: u32, _locale: u32, out: *mut Object) -> i32 {
    if !out.is_null() {
        unsafe { put(out, core::ptr::null_mut()) };
    }
    E_NOTIMPL
}

unsafe extern "system" fn ids(
    _this: Object, _iid: *const Guid, _names: *const *const u16, _count: u32, _locale: u32, _out: *mut i32,
) -> i32 {
    E_NOTIMPL
}

unsafe extern "system" fn invoke(
    _this: Object, _member: i32, _iid: *const Guid, _locale: u32, _how: u16, _arguments: Object,
    _result: *mut Variant, _exception: Object, _wrong: *mut u32,
) -> i32 {
    E_NOTIMPL
}

/// A window is in the client area of the window around it, and
/// everything else is in its window.
unsafe extern "system" fn get_parent(this: Object, out: *mut Object) -> i32 {
    if out.is_null() {
        return E_INVALIDARG;
    }
    let s = unsafe { Standard::of(this, 0) };
    let above = if s.part == WINDOW { parent(s.window) } else { s.window };
    if above.is_null() {
        unsafe { put(out, core::ptr::null_mut()) };
        return S_FALSE;
    }
    unsafe { put(out, found(above, if s.part == WINDOW { CLIENT } else { WINDOW })) };
    S_OK
}

unsafe extern "system" fn child_count(this: Object, out: *mut i32) -> i32 {
    if out.is_null() {
        return E_INVALIDARG;
    }
    unsafe { put(out, Standard::of(this, 0).how_many() as i32) };
    S_OK
}

/// The object for a child named by number. The windows in a client area
/// have no numbers: they come from the list.
unsafe extern "system" fn child(this: Object, which: Child, out: *mut Object) -> i32 {
    if out.is_null() {
        return E_INVALIDARG;
    }
    unsafe { put(out, core::ptr::null_mut()) };
    let s = unsafe { Standard::of(this, 0) };
    match s.which(which) {
        Ok(Which::Whole(part)) if s.part == WINDOW => {
            unsafe { put(out, found(s.window, part)) };
            S_OK
        }
        Ok(Which::Piece(..)) => S_FALSE,
        Ok(_) => E_INVALIDARG,
        Err(why) => why,
    }
}

unsafe extern "system" fn name(this: Object, which: Child, out: Text) -> i32 {
    if out.is_null() {
        return E_INVALIDARG;
    }
    unsafe { put(out, core::ptr::null_mut()) };
    let s = unsafe { Standard::of(this, 0) };
    match s.which(which) {
        Ok(Which::Whole(WINDOW | CLIENT)) if s.window == unsafe { GetDesktopWindow() } => unsafe { plain(out, "Desktop") },
        Ok(Which::Whole(WINDOW | CLIENT)) => {
            let text = title(s.window);
            unsafe { string(out, (!text.is_empty()).then_some(&text[..])) }
        }
        Ok(Which::Whole(other)) => unsafe { plain(out, part(other).name) },
        Ok(Which::Piece(other, i)) => unsafe { plain(out, part(other).pieces[i - 1]) },
        Err(why) => why,
    }
}

/// A title bar's value is the title, and a scroll bar's is how far along
/// it is.
unsafe extern "system" fn value(this: Object, which: Child, out: Text) -> i32 {
    if out.is_null() {
        return E_INVALIDARG;
    }
    unsafe { put(out, core::ptr::null_mut()) };
    let s = unsafe { Standard::of(this, 0) };
    match s.which(which) {
        Ok(Which::Whole(TITLE_BAR)) => {
            let text = title(s.window);
            unsafe { string(out, (!text.is_empty()).then_some(&text[..])) }
        }
        Ok(Which::Whole(DOWN_BAR | ACROSS_BAR)) => unsafe { plain(out, "0") },
        Ok(Which::Piece(DOWN_BAR | ACROSS_BAR, _)) => DISP_E_MEMBERNOTFOUND,
        Ok(_) => S_FALSE,
        Err(why) => why,
    }
}

/// A string this object never has: S_FALSE for a child that is there.
unsafe fn none(this: Object, which: Child, out: Text) -> Result<Which, i32> {
    if out.is_null() {
        return Err(E_INVALIDARG);
    }
    unsafe {
        put(out, core::ptr::null_mut());
        Standard::of(this, 0).which(which)
    }
}

unsafe extern "system" fn description(this: Object, which: Child, out: Text) -> i32 {
    unsafe { none(this, which, out) }.map_or_else(|why| why, |_| S_FALSE)
}

unsafe extern "system" fn shortcut(this: Object, which: Child, out: Text) -> i32 {
    unsafe { none(this, which, out) }.map_or_else(|why| why, |_| S_FALSE)
}

unsafe extern "system" fn help(this: Object, which: Child, out: Text) -> i32 {
    match unsafe { none(this, which, out) } {
        Ok(Which::Whole(WINDOW)) => DISP_E_MEMBERNOTFOUND,
        Ok(_) => S_FALSE,
        Err(why) => why,
    }
}

/// What pressing it would do. Nothing can be pressed that is not there.
unsafe extern "system" fn action(this: Object, which: Child, out: Text) -> i32 {
    match unsafe { none(this, which, out) } {
        Ok(Which::Whole(WINDOW | CLIENT | SIZE_GRIP)) => S_FALSE,
        Ok(_) => DISP_E_MEMBERNOTFOUND,
        Err(why) => why,
    }
}

unsafe extern "system" fn help_topic(this: Object, file: Text, which: Child, topic: *mut i32) -> i32 {
    if topic.is_null() {
        return E_INVALIDARG;
    }
    unsafe { put(topic, 0) };
    unsafe { none(this, which, file) }.map_or_else(|why| why, |_| S_FALSE)
}

unsafe extern "system" fn role(this: Object, which: Child, out: *mut Variant) -> i32 {
    if out.is_null() {
        return E_INVALIDARG;
    }
    unsafe { put(out, Variant::EMPTY) };
    let role = match unsafe { Standard::of(this, 0) }.which(which) {
        Ok(Which::Whole(other)) => part(other).role,
        Ok(Which::Piece(DOWN_BAR | ACROSS_BAR, 3)) => ROLE_INDICATOR,
        Ok(Which::Piece(..)) => ROLE_PUSHBUTTON,
        Err(why) => return why,
    };
    unsafe { put(out, Variant::number(role)) };
    S_OK
}

unsafe extern "system" fn get_state(this: Object, which: Child, out: *mut Variant) -> i32 {
    if out.is_null() {
        return E_INVALIDARG;
    }
    unsafe { put(out, Variant::EMPTY) };
    let s = unsafe { Standard::of(this, 0) };
    let state = match s.which(which) {
        Ok(Which::Whole(part @ (WINDOW | CLIENT))) => state(s.window, part),
        Ok(_) => STATE_INVISIBLE,
        Err(why) => return why,
    };
    unsafe { put(out, Variant::number(state)) };
    S_OK
}

/// Where typing goes, if that is here: the client area itself, or a
/// window in it. On the desktop that is the window in front. A client
/// area without it says so with nothing in the answer.
unsafe extern "system" fn focus(this: Object, out: *mut Variant) -> i32 {
    if out.is_null() {
        return E_INVALIDARG;
    }
    unsafe { put(out, Variant::EMPTY) };
    let s = unsafe { Standard::of(this, 0) };
    if s.part != CLIENT {
        return S_FALSE;
    }
    let mut at = unsafe { if s.window == GetDesktopWindow() { GetForegroundWindow() } else { GetFocus() } };
    if at == s.window {
        unsafe { put(out, Variant::number(0)) };
        return S_OK;
    }
    // The child of this one that it is in, however deep.
    for _ in 0..1024 {
        let above = if at.is_null() { at } else { parent(at) };
        if above.is_null() {
            break;
        }
        if above == s.window {
            unsafe { put(out, Variant::object(found(at, WINDOW))) };
            return S_OK;
        }
        at = above;
    }
    S_OK
}

unsafe extern "system" fn selection(_this: Object, out: *mut Variant) -> i32 {
    if out.is_null() {
        return E_INVALIDARG;
    }
    unsafe { put(out, Variant::EMPTY) };
    S_FALSE
}

unsafe extern "system" fn select(this: Object, _how: i32, which: Child) -> i32 {
    unsafe { Standard::of(this, 0) }.which(which).map_or_else(|why| why, |_| DISP_E_MEMBERNOTFOUND)
}

unsafe extern "system" fn location(
    this: Object, left: *mut i32, top: *mut i32, width: *mut i32, height: *mut i32, which: Child,
) -> i32 {
    if left.is_null() || top.is_null() || width.is_null() || height.is_null() {
        return E_INVALIDARG;
    }
    let s = unsafe { Standard::of(this, 0) };
    let (r, result) = match s.which(which) {
        Ok(Which::Whole(part @ (WINDOW | CLIENT))) => (place(s.window, part), S_OK),
        Ok(_) => (Rect::default(), S_FALSE),
        Err(why) => (Rect::default(), why),
    };
    unsafe {
        put(left, r.left);
        put(top, r.top);
        put(width, r.right - r.left);
        put(height, r.bottom - r.top);
    }
    result
}

/// The next one over. Of a window's parts only the client area can be
/// seen, so that is where the steps between them lead.
unsafe extern "system" fn navigate(this: Object, how: i32, which: Child, out: *mut Variant) -> i32 {
    const NAVDIR_NEXT: i32 = 5;
    const NAVDIR_PREVIOUS: i32 = 6;
    const NAVDIR_FIRSTCHILD: i32 = 7;
    const NAVDIR_LASTCHILD: i32 = 8;
    const GW_HWNDNEXT: u32 = 2;
    const GW_HWNDPREV: u32 = 3;
    if out.is_null() {
        return E_INVALIDARG;
    }
    unsafe { put(out, Variant::EMPTY) };
    let s = unsafe { Standard::of(this, 0) };
    let from = match s.which(which) {
        Ok(from) => from,
        Err(why) => return why,
    };
    if !(1..=NAVDIR_LASTCHILD).contains(&how) {
        return E_INVALIDARG;
    }
    let itself = from == Which::Whole(s.part);
    if how >= NAVDIR_FIRSTCHILD && !itself {
        return E_INVALIDARG;
    }
    let visible = |w: &Window| style(*w) & WS_VISIBLE != 0;
    let to = match (s.part, how) {
        (WINDOW, NAVDIR_FIRSTCHILD | NAVDIR_LASTCHILD) => found(s.window, CLIENT),
        (WINDOW, NAVDIR_NEXT | NAVDIR_PREVIOUS) if itself => {
            let step = if how == NAVDIR_NEXT { GW_HWNDNEXT } else { GW_HWNDPREV };
            let mut at = s.window;
            for _ in 0..65536 {
                at = unsafe { GetWindow(at, step) };
                if at.is_null() || visible(&at) {
                    break;
                }
            }
            if at.is_null() { at } else { found(at, WINDOW) }
        }
        (WINDOW, NAVDIR_NEXT) if matches!(from, Which::Whole(p) if p > CLIENT) => found(s.window, CLIENT),
        (WINDOW, NAVDIR_PREVIOUS) if matches!(from, Which::Whole(p) if p < CLIENT) => found(s.window, CLIENT),
        (CLIENT, NAVDIR_FIRSTCHILD) => {
            s.inside().into_iter().find(visible).map_or(core::ptr::null_mut(), |w| found(w, WINDOW))
        }
        (CLIENT, NAVDIR_LASTCHILD) => {
            s.inside().into_iter().rev().find(visible).map_or(core::ptr::null_mut(), |w| found(w, WINDOW))
        }
        _ => core::ptr::null_mut(),
    };
    if to.is_null() {
        return S_FALSE;
    }
    unsafe { put(out, Variant::object(to)) };
    S_OK
}

/// What is at a point on the screen: a child, or the thing itself where
/// there is none.
unsafe extern "system" fn hit(this: Object, x: i32, y: i32, out: *mut Variant) -> i32 {
    if out.is_null() {
        return E_INVALIDARG;
    }
    unsafe { put(out, Variant::EMPTY) };
    let s = unsafe { Standard::of(this, 0) };
    let holds = |w: Window, part: i32| {
        let r = place(w, part);
        x >= r.left && x < r.right && y >= r.top && y < r.bottom
    };
    if (s.part != WINDOW && s.part != CLIENT) || !holds(s.window, s.part) {
        return S_FALSE;
    }
    let to = if s.part == WINDOW {
        if holds(s.window, CLIENT) { found(s.window, CLIENT) } else { core::ptr::null_mut() }
    } else {
        s.inside().into_iter()
            .find(|&w| style(w) & WS_VISIBLE != 0 && holds(w, WINDOW))
            .map_or(core::ptr::null_mut(), |w| found(w, WINDOW))
    };
    unsafe { put(out, if to.is_null() { Variant::number(0) } else { Variant::object(to) }) };
    S_OK
}

unsafe extern "system" fn act(this: Object, which: Child) -> i32 {
    unsafe { Standard::of(this, 0) }.which(which).map_or_else(|why| why, |_| S_FALSE)
}

unsafe extern "system" fn put_text(this: Object, which: Child, _text: *const u16) -> i32 {
    unsafe { Standard::of(this, 0) }.which(which).map_or_else(|why| why, |_| S_FALSE)
}

// ---- IEnumVARIANT --------------------------------------------------------

#[repr(C)]
struct ListTable {
    query: unsafe extern "system" fn(Object, *const Guid, *mut Object) -> i32,
    add_ref: unsafe extern "system" fn(Object) -> u32,
    release: unsafe extern "system" fn(Object) -> u32,
    next: unsafe extern "system" fn(Object, u32, *mut Variant, *mut u32) -> i32,
    skip: unsafe extern "system" fn(Object, u32) -> i32,
    reset: unsafe extern "system" fn(Object) -> i32,
    copy: unsafe extern "system" fn(Object, *mut Object) -> i32,
}

static LIST: ListTable = ListTable {
    query: list_query,
    add_ref: list_add_ref,
    release: list_release,
    next: list_next,
    skip: list_skip,
    reset: list_reset,
    copy: list_copy,
};

unsafe extern "system" fn list_next(this: Object, wanted: u32, out: *mut Variant, got: *mut u32) -> i32 {
    if out.is_null() {
        return E_INVALIDARG;
    }
    let s = unsafe { Standard::of(this, 1) };
    let some = s.children(s.at.load(Acquire), wanted as usize);
    let n = some.len() as u32;
    s.at.fetch_add(some.len(), AcqRel);
    unsafe {
        // The places there was no child for are empty, so that a caller
        // that does not ask how many there were can tell.
        for i in 0..wanted as usize {
            put(out.add(i), some.get(i).copied().unwrap_or(Variant::EMPTY));
        }
        if !got.is_null() {
            put(got, n);
        }
    }
    if n == wanted { S_OK } else { S_FALSE }
}

unsafe extern "system" fn list_skip(this: Object, wanted: u32) -> i32 {
    let s = unsafe { Standard::of(this, 1) };
    let (at, end) = (s.at.load(Acquire), s.how_many());
    let to = at.saturating_add(wanted as usize).min(end.max(at));
    s.at.store(to, Release);
    if to - at == wanted as usize { S_OK } else { S_FALSE }
}

unsafe extern "system" fn list_reset(this: Object) -> i32 {
    unsafe { Standard::of(this, 1) }.at.store(0, Release);
    S_OK
}

unsafe extern "system" fn list_copy(this: Object, out: *mut Object) -> i32 {
    if out.is_null() {
        return E_INVALIDARG;
    }
    let s = unsafe { Standard::of(this, 1) };
    let copy = found(s.window, s.part);
    unsafe {
        Standard::of(copy, 0).at.store(s.at.load(Acquire), Release);
        let result = com::query(copy, &IID_IENUMVARIANT, out);
        com::release(copy);
        result
    }
}

// ---- IOleWindow ----------------------------------------------------------

#[repr(C)]
struct OleWindowTable {
    query: unsafe extern "system" fn(Object, *const Guid, *mut Object) -> i32,
    add_ref: unsafe extern "system" fn(Object) -> u32,
    release: unsafe extern "system" fn(Object) -> u32,
    window: unsafe extern "system" fn(Object, *mut Window) -> i32,
    help_mode: unsafe extern "system" fn(Object, i32) -> i32,
}

static OLE_WINDOW: OleWindowTable = OleWindowTable {
    query: ole_query,
    add_ref: ole_add_ref,
    release: ole_release,
    window: ole_window,
    help_mode,
};

unsafe extern "system" fn ole_window(this: Object, out: *mut Window) -> i32 {
    if out.is_null() {
        return E_INVALIDARG;
    }
    unsafe { put(out, Standard::of(this, 2).window) };
    S_OK
}

unsafe extern "system" fn help_mode(_this: Object, _on: i32) -> i32 {
    E_NOTIMPL
}
