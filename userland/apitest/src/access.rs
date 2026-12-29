//! oleacc: the standard objects for windows, and handing an object of
//! one's own to whoever asks a window for one. And the two values
//! UIAutomationCore keeps for providers.
//!
//! On Windows this asks about the desktop only. On Muninn it makes two
//! windows as well, one in the other.

use core::ffi::c_void;
use core::mem::transmute;

use crate::common::{Guid, IID_IUNKNOWN, guid, ole, query, release, slot};
use crate::libs::no_writing;
use crate::shell::{Pointer, in_apartment};
use crate::{check, check_val, section, w, wide_eq};

#[link(name = "oleacc", kind = "raw-dylib")]
unsafe extern "system" {
    fn CreateStdAccessibleObject(window: Pointer, part: i32, iid: *const Guid, out: *mut Pointer) -> u32;
    fn AccessibleObjectFromWindow(window: Pointer, part: i32, iid: *const Guid, out: *mut Pointer) -> u32;
    fn LresultFromObject(iid: *const Guid, w: usize, object: Pointer) -> isize;
    fn ObjectFromLresult(number: isize, iid: *const Guid, w: usize, out: *mut Pointer) -> u32;
    fn WindowFromAccessibleObject(object: Pointer, out: *mut Pointer) -> u32;
    fn AccessibleChildren(object: Pointer, start: i32, count: i32, children: *mut Variant, got: *mut i32) -> u32;
}
#[link(name = "uiautomationcore", kind = "raw-dylib")]
unsafe extern "system" {
    fn UiaGetReservedMixedAttributeValue(out: *mut Pointer) -> u32;
    fn UiaGetReservedNotSupportedValue(out: *mut Pointer) -> u32;
    fn UiaDisconnectProvider(provider: Pointer) -> u32;
}
#[link(name = "user32", kind = "raw-dylib")]
unsafe extern "system" {
    fn GetDesktopWindow() -> Pointer;
    fn RegisterClassExW(class: *const Class) -> u16;
    fn CreateWindowExW(ex: u32, class: *const u16, name: *const u16, style: u32, x: i32, y: i32, w: i32, h: i32,
                       parent: Pointer, menu: Pointer, instance: Pointer, param: Pointer) -> Pointer;
    fn DestroyWindow(window: Pointer) -> i32;
    fn DefWindowProcW(window: Pointer, message: u32, w: usize, l: isize) -> isize;
    fn GetWindowRect(window: Pointer, into: *mut [i32; 4]) -> i32;
}
#[link(name = "oleaut32", kind = "raw-dylib")]
unsafe extern "system" {
    #[link_ordinal(6)]
    fn SysFreeString(text: *mut u16);
}

const NULL: Pointer = core::ptr::null_mut();
const E_INVALIDARG: u32 = 0x8007_0057;
const E_FAIL: u32 = 0x8000_4005;
const E_NOINTERFACE: u32 = 0x8000_4002;

const IID_IACCESSIBLE: Guid = guid(0x6187_36E0, 0x3C3D, 0x11CF, [0x81, 0x0C, 0x00, 0xAA, 0x00, 0x38, 0x9B, 0x71]);
const IID_IDISPATCH: Guid = ole(0x0002_0400);
const IID_IENUMVARIANT: Guid = ole(0x0002_0404);
const IID_IOLEWINDOW: Guid = ole(0x0000_0114);
const IID_ISTREAM: Guid = ole(0xC);

const WINDOW: i32 = 0;
const TITLE_BAR: i32 = -2;
const CLIENT: i32 = -4;
const VT_I4: u16 = 3;
const VT_DISPATCH: u16 = 9;

#[repr(C)]
#[derive(Clone, Copy)]
struct Variant {
    kind: u16,
    reserved: [u16; 3],
    value: [u64; 2],
}

const EMPTY: Variant = Variant { kind: 0, reserved: [0; 3], value: [0; 2] };

fn child(id: i32) -> Variant {
    Variant { kind: VT_I4, value: [id as u32 as u64, 0], ..EMPTY }
}

/// WNDCLASSEXW.
#[repr(C)]
struct Class {
    size: u32,
    style: u32,
    procedure: usize,
    extra: [i32; 2],
    instance: Pointer,
    icon: Pointer,
    cursor: Pointer,
    background: Pointer,
    menu: *const u16,
    name: *const u16,
    small: Pointer,
}

#[derive(Clone, Copy)]
struct Accessible(Pointer);

impl Accessible {
    fn standard(window: Pointer, part: i32) -> (u32, Accessible) {
        let mut out = 5 as Pointer;
        let r = unsafe { CreateStdAccessibleObject(window, part, &IID_IACCESSIBLE, &mut out) };
        (r, Accessible(out))
    }

    /// An IDispatch by its table, given up for the IAccessible it is.
    fn of(object: Pointer) -> Accessible {
        let mut out = NULL;
        unsafe {
            query(object, &IID_IACCESSIBLE, &mut out);
            release(object);
        }
        Accessible(out)
    }

    fn parent(self) -> (u32, Pointer) {
        unsafe {
            let ask: unsafe extern "system" fn(Pointer, *mut Pointer) -> u32 = transmute(slot(self.0, 7));
            let mut out = 5 as Pointer;
            (ask(self.0, &mut out), out)
        }
    }

    fn count(self) -> i32 {
        unsafe {
            let ask: unsafe extern "system" fn(Pointer, *mut i32) -> u32 = transmute(slot(self.0, 8));
            let mut n = -9;
            ask(self.0, &mut n);
            n
        }
    }

    fn child(self, id: i32) -> (u32, Pointer) {
        unsafe {
            let ask: unsafe extern "system" fn(Pointer, *const Variant, *mut Pointer) -> u32 = transmute(slot(self.0, 9));
            let mut out = 5 as Pointer;
            (ask(self.0, &child(id), &mut out), out)
        }
    }

    /// The name of a child, held against a text.
    fn called(self, id: i32, is: &str) -> bool {
        unsafe {
            let ask: unsafe extern "system" fn(Pointer, *const Variant, *mut *mut u16) -> u32 = transmute(slot(self.0, 10));
            let mut text = core::ptr::null_mut();
            let same = ask(self.0, &child(id), &mut text) == 0 && wide_eq(text, is);
            SysFreeString(text);
            same
        }
    }

    /// `get_accRole` or `get_accState`, by its place in the table.
    fn number(self, call: usize, id: i32) -> (u32, i32) {
        unsafe {
            let ask: unsafe extern "system" fn(Pointer, *const Variant, *mut Variant) -> u32 = transmute(slot(self.0, call));
            let mut out = EMPTY;
            let r = ask(self.0, &child(id), &mut out);
            (r, if out.kind == VT_I4 { out.value[0] as i32 } else { -1 })
        }
    }

    fn location(self, id: i32) -> (u32, [i32; 4]) {
        unsafe {
            let ask: unsafe extern "system" fn(Pointer, *mut i32, *mut i32, *mut i32, *mut i32, *const Variant) -> u32 =
                transmute(slot(self.0, 22));
            let [mut x, mut y, mut w, mut h] = [7; 4];
            (ask(self.0, &mut x, &mut y, &mut w, &mut h, &child(id)), [x, y, w, h])
        }
    }

    fn at(self, x: i32, y: i32) -> (u32, Variant) {
        unsafe {
            let ask: unsafe extern "system" fn(Pointer, i32, i32, *mut Variant) -> u32 = transmute(slot(self.0, 24));
            let mut out = EMPTY;
            (ask(self.0, x, y, &mut out), out)
        }
    }

    fn window(self) -> Pointer {
        let mut window = NULL;
        unsafe { WindowFromAccessibleObject(self.0, &mut window) };
        window
    }

    fn release(self) {
        unsafe { release(self.0) };
    }
}

const ROLE: usize = 13;
const STATE: usize = 14;
const UNAVAILABLE: i32 = 1;
const INVISIBLE: i32 = 0x8000;
const FOCUSABLE: i32 = 0x10_0000;

pub fn run() {
    in_apartment(|| {
        desktop();
        numbers();
        reserved();
        if !no_writing() {
            windows();
        }
    });
}

/// Lets a child go that came as an object, and says whether it had this
/// role.
fn takes(child: &Variant, role: i32) -> bool {
    if child.kind != VT_DISPATCH {
        return false;
    }
    let object = Accessible::of(child.value[0] as *mut c_void);
    let same = object.number(ROLE, 0) == (0, role);
    object.release();
    same
}

fn desktop() {
    section(b"oleacc: the desktop's standard objects");
    unsafe {
        let desktop = GetDesktopWindow();
        let (r, window) = Accessible::standard(desktop, WINDOW);
        if !check_val(r == 0, b"CreateStdAccessibleObject", r as u64) {
            return;
        }
        check(window.called(0, "Desktop") && window.number(ROLE, 0) == (0, 9), b"it is a window and called Desktop");
        check(window.count() == 7, b"it has seven children");
        let roles = [2, 1, 2, 10, 3, 3, 4];
        check((0..7).all(|i| window.number(ROLE, -1 - i) == (0, roles[i as usize])),
              b"  menu, title bar, menu bar, client area, two scroll bars, grip");
        let r = window.number(ROLE, 1);
        check_val(r.0 == E_INVALIDARG, b"  and no child 1: E_INVALIDARG", r.0 as u64);
        check(window.number(STATE, TITLE_BAR) == (0, INVISIBLE) && window.location(TITLE_BAR) == (1, [0; 4]),
              b"the title bar is not to be seen, and is nowhere: S_FALSE");
        let r = window.parent();
        check_val(r == (1, NULL), b"nothing is above the desktop: S_FALSE", r.0 as u64);
        check(window.window() == desktop, b"WindowFromAccessibleObject");

        let (r, bar) = window.child(TITLE_BAR);
        if check_val(r == 0, b"get_accChild: the title bar as an object", r as u64) {
            let bar = Accessible::of(bar);
            check(bar.count() == 5 && bar.number(ROLE, 5) == (0, 43), b"  of five buttons");
            check(bar.child(5) == (1, NULL) && bar.child(6) == (E_INVALIDARG, NULL), b"  too simple to be objects: S_FALSE; no sixth");
            bar.release();
        }

        let mut children = [EMPTY; 9];
        let mut got = 77;
        let r = AccessibleChildren(window.0, 0, 7, children.as_mut_ptr(), &mut got);
        check(r == 0 && got == 7 && (0..7).all(|i| takes(&children[i], roles[i])), b"AccessibleChildren: the same seven, as objects");
        let r = AccessibleChildren(window.0, 5, 4, children.as_mut_ptr(), &mut got);
        check(r == 1 && got == 2 && takes(&children[0], 3) && takes(&children[1], 4) && children[2].kind == 0,
              b"  from the sixth on there are two: S_FALSE");

        let mut out = 5 as Pointer;
        let others = [IID_IUNKNOWN, IID_IDISPATCH, IID_IENUMVARIANT, IID_IOLEWINDOW].iter().filter(|iid| {
            let mut out = NULL;
            let ok = query(window.0, *iid, &mut out) == 0 && !out.is_null();
            if ok {
                release(out);
            }
            ok
        });
        check(others.count() == 4, b"it is an IDispatch, IEnumVARIANT and IOleWindow too");
        check(query(window.0, &IID_ISTREAM, &mut out) as u32 == E_NOINTERFACE && out.is_null(), b"and no stream");
        window.release();

        let r = [Accessible::standard(NULL, WINDOW), Accessible::standard(0x7FFF_FFF0 as Pointer, WINDOW),
                 Accessible::standard(desktop, 1), Accessible::standard(desktop, -10)];
        check(r.iter().all(|r| r.0 == E_FAIL && r.1.0.is_null()), b"no window, one that is not there, a part there is not: E_FAIL");
        let r = AccessibleObjectFromWindow(desktop, CLIENT, &IID_IACCESSIBLE, &mut out);
        if check_val(r == 0, b"AccessibleObjectFromWindow: the desktop's client area", r as u64) {
            let client = Accessible(out);
            check(client.number(ROLE, 0) == (0, 10) && client.window() == desktop, b"  is the standard one");
            check(client.child(0) == (E_INVALIDARG, NULL), b"  whose windows have no numbers");
            client.release();
        }
    }
}

fn numbers() {
    section(b"oleacc: an object as a message's result");
    unsafe {
        let (_, object) = Accessible::standard(GetDesktopWindow(), WINDOW);
        let number = LresultFromObject(&IID_IACCESSIBLE, 0, object.0);
        check_val(number > 0, b"LresultFromObject: a number above zero", number as u64);
        let mut out = 5 as Pointer;
        let r = ObjectFromLresult(number, &IID_IACCESSIBLE, 0, &mut out);
        if check_val(r == 0, b"ObjectFromLresult: the object again", r as u64) {
            check(Accessible(out).number(ROLE, 0) == (0, 9), b"  which answers");
            release(out);
        }
        let r = ObjectFromLresult(number, &IID_IACCESSIBLE, 0, &mut out);
        check_val(r == E_FAIL && out.is_null(), b"a second time: E_FAIL", r as u64);
        let r = [ObjectFromLresult(0, &IID_IACCESSIBLE, 0, &mut out), ObjectFromLresult(-5, &IID_IACCESSIBLE, 0, &mut out)];
        check(r == [E_FAIL, E_INVALIDARG], b"nothing for 0, and an error is no object");
        let r = LresultFromObject(&IID_ISTREAM, 0, object.0) as u32;
        check_val(r == E_NOINTERFACE, b"as an interface it does not have: E_NOINTERFACE", r as u64);
        let r = LresultFromObject(&IID_IACCESSIBLE, 0, NULL) as u32;
        check_val(r == E_INVALIDARG, b"no object: E_INVALIDARG", r as u64);
        object.release();
        let r = [AccessibleChildren(NULL, 0, 1, core::ptr::null_mut(), core::ptr::null_mut()), WindowFromAccessibleObject(NULL, &mut out)];
        check(r == [E_INVALIDARG; 2], b"nor are there children or a window of none");
    }
}

fn reserved() {
    section(b"uiautomationcore: the values a provider answers with");
    unsafe {
        let (mut mixed, mut unsupported, mut again) = (NULL, NULL, NULL);
        let r = [UiaGetReservedMixedAttributeValue(&mut mixed), UiaGetReservedNotSupportedValue(&mut unsupported),
                 UiaGetReservedMixedAttributeValue(&mut again)];
        if check(r == [0; 3] && !mixed.is_null() && !unsupported.is_null(), b"there are two") {
            check(mixed == again && mixed != unsupported, b"each always the same object, and not the other");
            for value in [mixed, unsupported, again] {
                release(value);
            }
        }
        let r = UiaDisconnectProvider(NULL);
        check_val(r == E_INVALIDARG, b"UiaDisconnectProvider of none: E_INVALIDARG", r as u64);
    }
}

/// Answers for its client area with an object of its own: the
/// desktop's, which is easy to tell from the one it would have had.
unsafe extern "system" fn answering(window: Pointer, message: u32, w: usize, l: isize) -> isize {
    const WM_GETOBJECT: u32 = 0x3D;
    unsafe {
        if message == WM_GETOBJECT && l as i32 == CLIENT {
            let (_, own) = Accessible::standard(GetDesktopWindow(), CLIENT);
            let number = LresultFromObject(&IID_IACCESSIBLE, w, own.0);
            own.release();
            return number;
        }
        DefWindowProcW(window, message, w, l)
    }
}

fn windows() {
    section(b"oleacc: two windows, one in the other");
    const POPUP: u32 = 0x8000_0000;
    const CHILD: u32 = 0x4000_0000;
    const VISIBLE: u32 = 0x1000_0000;
    const DISABLED: u32 = 0x0800_0000;
    unsafe {
        let name = w!("ApiTestAccess").as_ptr();
        let class = Class {
            size: 80, style: 0, procedure: answering as *const () as usize, extra: [0; 2], instance: NULL, icon: NULL,
            cursor: NULL, background: NULL, menu: core::ptr::null(), name, small: NULL,
        };
        let atom = RegisterClassExW(&class);
        let outer = CreateWindowExW(0, name, w!("Outer").as_ptr(), POPUP, 40, 50, 300, 200, NULL, NULL, NULL, NULL);
        let inner = CreateWindowExW(0, name, w!("Inner").as_ptr(), CHILD | VISIBLE | DISABLED, 20, 30, 100, 80, outer, NULL, NULL, NULL);
        if !check(atom != 0 && !outer.is_null() && !inner.is_null(), b"a hidden window and a disabled one in it") {
            return;
        }
        let (_, window) = Accessible::standard(outer, WINDOW);
        let mut r = [0; 4];
        GetWindowRect(outer, &mut r);
        check(window.called(0, "Outer") && window.location(0) == (0, [r[0], r[1], r[2] - r[0], r[3] - r[1]]), b"its name and place are the window's");
        let state = window.number(STATE, 0).1;
        check_val(state & INVISIBLE != 0 && state & FOCUSABLE != 0 && state & UNAVAILABLE == 0, b"its state: hidden, and could have the keyboard", state as u64);

        let (_, client) = Accessible::standard(outer, CLIENT);
        let mut children = [EMPTY; 3];
        let mut got = 77;
        let r = AccessibleChildren(client.0, 0, 3, children.as_mut_ptr(), &mut got);
        if check_val(r == 1 && got == 1 && client.count() == 1 && children[0].kind == VT_DISPATCH, b"its client area has one child, an object", got as u64) {
            let inside = Accessible::of(children[0].value[0] as *mut c_void);
            check(inside.window() == inner && inside.called(0, "Inner") && inside.number(ROLE, 0) == (0, 9), b"  the other window");
            let state = inside.number(STATE, 0).1;
            check_val(state & UNAVAILABLE != 0 && state & INVISIBLE == 0, b"  disabled, and not hidden itself", state as u64);
            let (r, above) = inside.parent();
            if check(r == 0, b"  it has a parent") {
                let above = Accessible::of(above);
                check(above.window() == outer && above.number(ROLE, 0) == (0, 10), b"  the client area again");
                above.release();
            }
            let (_, place) = inside.location(0);
            let (r, hit) = client.at(place[0] + 1, place[1] + 1);
            if check(r == 0 && hit.kind == VT_DISPATCH, b"accHitTest finds it where it is") {
                release(hit.value[0] as *mut c_void);
            }
            let (r, hit) = client.at(place[0] - 1, place[1] - 1);
            check(r == 0 && hit.kind == VT_I4 && hit.value[0] == 0, b"  the client area itself beside it");
            check(client.at(-30000, 0).0 == 1, b"  and nothing outside: S_FALSE");
            inside.release();
        }
        client.release();

        let mut out = NULL;
        let r = AccessibleObjectFromWindow(outer, CLIENT, &IID_IACCESSIBLE, &mut out);
        if check_val(r == 0, b"AccessibleObjectFromWindow of a window that answers", r as u64) {
            check(Accessible(out).window() == GetDesktopWindow(), b"  gives the object it answered with");
            release(out);
        }
        let r = AccessibleObjectFromWindow(outer, WINDOW, &IID_IACCESSIBLE, &mut out);
        if check_val(r == 0, b"and of a part it does not answer for", r as u64) {
            check(Accessible(out).window() == outer, b"  the standard one");
            release(out);
        }
        DestroyWindow(outer);
        check(window.number(STATE, 0).0 == E_FAIL, b"an object whose window is gone: E_FAIL");
        window.release();
    }
}
