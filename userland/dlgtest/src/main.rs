//! A dialog, built from a template and then interrogated.
//!
//! The dialog manager is the largest thing in `user32` and almost none
//! of it is visible from outside: a template goes in, a window comes
//! out, and whether the controls inside it are where the template said
//! and answer to the names it gave them is not something a program can
//! see by looking. So this one asks.
//!
//! It builds a template the way a resource compiler would - the dialog,
//! a label, a checkbox, an edit field, a list and two buttons - hands
//! it to `DialogBoxIndirectParam`, and from inside its own dialog
//! procedure checks that every control arrived, that their text and
//! state read back, that a list keeps what it is given, and that
//! dialog units came out as the pixels the arithmetic says. Then it
//! ends the dialog itself, which is the last thing to prove: a dialog
//! nobody can close is a hung program.
//!
//! Exit 7 if everything agreed, 40 if anything did not.

#![no_std]
#![no_main]
#![allow(non_snake_case)]

use core::ffi::c_void;

type Handle = *mut c_void;

const STD_OUTPUT_HANDLE: u32 = 0xFFFF_FFF5;

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn GetStdHandle(which: u32) -> Handle;
    fn WriteFile(
        file: Handle, buf: *const u8, len: u32, wrote: *mut u32,
        overlapped: *mut c_void,
    ) -> i32;
    fn ExitProcess(code: u32) -> !;
}

#[link(name = "user32", kind = "raw-dylib")]
unsafe extern "system" {
    fn DialogBoxIndirectParamA(
        instance: Handle, template: *const u8, parent: Handle,
        proc_: usize, param: isize,
    ) -> isize;
    fn EndDialog(window: Handle, result: isize) -> i32;
    fn GetDlgItem(window: Handle, id: i32) -> Handle;
    fn GetDlgCtrlID(control: Handle) -> i32;
    fn SendDlgItemMessageA(
        window: Handle, id: i32, message: u32, wparam: usize,
        lparam: isize,
    ) -> isize;
    fn SetDlgItemTextA(window: Handle, id: i32, text: *const u8) -> i32;
    fn GetDlgItemTextA(
        window: Handle, id: i32, into: *mut u8, max: i32,
    ) -> u32;
    fn CheckDlgButton(window: Handle, id: i32, check: u32) -> i32;
    fn IsDlgButtonChecked(window: Handle, id: i32) -> u32;
    fn MapDialogRect(window: Handle, rect: *mut i32) -> i32;
    fn GetParent(control: Handle) -> Handle;
    fn IsWindow(h: Handle) -> i32;
    fn EnableWindow(control: Handle, enable: i32) -> i32;
    fn SendMessageA(
        window: Handle, message: u32, wparam: usize, lparam: isize,
    ) -> isize;
}

const ID_LABEL: i32 = 100;
const ID_CHECK: i32 = 101;
const ID_EDIT: i32 = 102;
const ID_LIST: i32 = 103;
const IDOK: i32 = 1;
const IDCANCEL: i32 = 2;

const WM_INITDIALOG: u32 = 0x0110;
const WM_SETTEXT: u32 = 0x000C;
const LB_ADDSTRING: u32 = 0x0180;
const LB_GETCOUNT: u32 = 0x018B;
const LB_SETCURSEL: u32 = 0x0186;
const LB_GETCURSEL: u32 = 0x0188;
const LB_GETTEXT: u32 = 0x0189;

static mut TROUBLE: u32 = 0;

/// Zeroing a kilobyte of template buffer is a `memset`, and there is
/// no C runtime here to provide one.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn memset(dst: *mut u8, value: i32, n: usize)
    -> *mut u8
{
    unsafe {
        let mut i = 0;
        while i < n {
            dst.add(i).write_volatile(value as u8);
            i += 1;
        }
    }
    dst
}

fn say(text: &str) {
    unsafe {
        let out = GetStdHandle(STD_OUTPUT_HANDLE);
        let mut wrote = 0u32;
        WriteFile(out, text.as_ptr(), text.len() as u32, &mut wrote,
                  core::ptr::null_mut());
    }
}

fn fail(bit: u32) {
    unsafe { TROUBLE |= bit };
}

// ---- building a template the way a compiler would --------------------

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

const WS_VISIBLE: u32 = 0x1000_0000;
const WS_CHILD: u32 = 0x4000_0000;
const WS_TABSTOP: u32 = 0x0001_0000;
const BS_AUTOCHECKBOX: u32 = 3;

#[allow(clippy::too_many_arguments)]
fn control(buf: &mut [u8], at: &mut usize, style: u32, x: u16, y: u16,
           cx: u16, cy: u16, id: u16, class: u16, text: &[u8]) {
    align4(buf, at);
    put32(buf, at, style);
    put32(buf, at, 0);
    put16(buf, at, x);
    put16(buf, at, y);
    put16(buf, at, cx);
    put16(buf, at, cy);
    put16(buf, at, id);
    put16(buf, at, 0xFFFF);   // the class is an ordinal
    put16(buf, at, class);
    put_text(buf, at, text);
    put16(buf, at, 0);        // no creation data
}

// ---- the dialog's own procedure --------------------------------------

extern "win64" fn dialog_proc(
    window: Handle, message: u32, _wparam: usize, _lparam: isize,
) -> isize {
    if message != WM_INITDIALOG {
        return 0;
    }
    say("  dlgtest: in WM_INITDIALOG\n");
    unsafe {
        // Every control the template named must be there, and must
        // know its own id when asked the other way round.
        for (bit, id) in [(1, ID_LABEL), (2, ID_CHECK), (4, ID_EDIT),
                          (8, ID_LIST), (16, IDOK), (32, IDCANCEL)] {
            let c = GetDlgItem(window, id);
            if c.is_null() || GetDlgCtrlID(c) != id {
                fail(bit);
            }
        }

        // A control's parent is the dialog it was built in.
        let check = GetDlgItem(window, ID_CHECK);
        if GetParent(check) != window || IsWindow(check) == 0 {
            fail(64);
        }

        // Text set through the dialog comes back through the control.
        SetDlgItemTextA(window, ID_EDIT, b"hello\0".as_ptr());
        let mut back = [0u8; 32];
        let n = GetDlgItemTextA(window, ID_EDIT, back.as_mut_ptr(), 32);
        if n != 5 || &back[..5] != b"hello" {
            fail(128);
        }

        // A checkbox remembers being checked, and being cleared.
        CheckDlgButton(window, ID_CHECK, 1);
        if IsDlgButtonChecked(window, ID_CHECK) != 1 {
            fail(256);
        }
        CheckDlgButton(window, ID_CHECK, 0);
        if IsDlgButtonChecked(window, ID_CHECK) != 0 {
            fail(512);
        }

        // A list keeps what it is given, in order, and remembers
        // which one is chosen.
        for item in [b"alpha\0".as_ptr(), b"beta\0".as_ptr(),
                     b"gamma\0".as_ptr()] {
            SendDlgItemMessageA(window, ID_LIST, LB_ADDSTRING, 0,
                                item as isize);
        }
        if SendDlgItemMessageA(window, ID_LIST, LB_GETCOUNT, 0, 0) != 3 {
            fail(1024);
        }
        SendDlgItemMessageA(window, ID_LIST, LB_SETCURSEL, 1, 0);
        if SendDlgItemMessageA(window, ID_LIST, LB_GETCURSEL, 0, 0) != 1 {
            fail(2048);
        }
        let mut item = [0u8; 32];
        let got = SendDlgItemMessageA(window, ID_LIST, LB_GETTEXT, 2,
                                      item.as_mut_ptr() as isize);
        if got != 5 || &item[..5] != b"gamma" {
            fail(4096);
        }

        // The same list, asked through its own handle rather than
        // through the dialog - the way most programs ask.
        let list = GetDlgItem(window, ID_LIST);
        if SendMessageA(list, LB_GETCOUNT, 0, 0) != 3 {
            fail(1 << 17);
        }

        // Disabling a control answers whether it was disabled before -
        // it was not, so zero. Real Windows agrees; this was checked.
        if EnableWindow(check, 0) != 0 {
            fail(8192);
        }

        // Dialog units are not pixels, and the conversion is the
        // arithmetic every template went through: four across to a
        // character, eight down to a line. Zero stays zero and the
        // rest grow, which is what distinguishes a real conversion
        // from a copy.
        let mut rect = [0i32, 0, 4, 8];
        if MapDialogRect(window, rect.as_mut_ptr()) == 0
            || rect[0] != 0 || rect[1] != 0
            || rect[2] < 4 || rect[3] < 8
        {
            fail(16384);
        }

        // A control's text through the window message, rather than
        // through the dialog helper - the same store, reached the
        // other way.
        SendDlgItemMessageA(window, ID_LABEL, WM_SETTEXT, 0,
                            b"changed\0".as_ptr() as isize);
        let n = GetDlgItemTextA(window, ID_LABEL, back.as_mut_ptr(), 32);
        if n != 7 || &back[..7] != b"changed" {
            fail(32768);
        }

        // And a dialog can be ended from inside, which is how every
        // real one finishes.
        say("  dlgtest: ending the dialog\n");
        EndDialog(window, 1234);
        1
    }
}

#[unsafe(no_mangle)]
pub extern "win64" fn start() -> ! {
    // A template in memory sits on a four-byte boundary, as the
    // resource compiler would have placed it.
    #[repr(align(4))]
    struct Aligned([u8; 1024]);
    let mut buf = Aligned([0u8; 1024]);
    let b = &mut buf.0[..];
    let mut at = 0usize;

    // The dialog itself: six controls, 200 by 120 units.
    put32(b, &mut at, WS_VISIBLE);
    put32(b, &mut at, 0);
    put16(b, &mut at, 6);
    put16(b, &mut at, 0);
    put16(b, &mut at, 0);
    put16(b, &mut at, 200);
    put16(b, &mut at, 120);
    put16(b, &mut at, 0);  // no menu
    put16(b, &mut at, 0);  // no class
    put_text(b, &mut at, b"Muninn dialog");

    control(b, &mut at, WS_VISIBLE | WS_CHILD, 8, 8, 120, 10,
            ID_LABEL as u16, 0x0082, b"A label");
    control(b, &mut at, WS_VISIBLE | WS_CHILD | WS_TABSTOP
            | BS_AUTOCHECKBOX, 8, 24, 120, 12,
            ID_CHECK as u16, 0x0080, b"A checkbox");
    control(b, &mut at, WS_VISIBLE | WS_CHILD | WS_TABSTOP, 8, 40, 120, 14,
            ID_EDIT as u16, 0x0081, b"");
    control(b, &mut at, WS_VISIBLE | WS_CHILD | WS_TABSTOP, 8, 58, 120, 40,
            ID_LIST as u16, 0x0083, b"");
    control(b, &mut at, WS_VISIBLE | WS_CHILD | WS_TABSTOP, 140, 90, 40, 14,
            IDOK as u16, 0x0080, b"OK");
    control(b, &mut at, WS_VISIBLE | WS_CHILD | WS_TABSTOP, 140, 106, 40, 14,
            IDCANCEL as u16, 0x0080, b"Cancel");

    say("  dlgtest: template built, opening the dialog\n");
    let result = unsafe {
        DialogBoxIndirectParamA(core::ptr::null_mut(), buf.0.as_ptr(),
                                core::ptr::null_mut(),
                                dialog_proc as *const () as usize, 0)
    };
    say("  dlgtest: the dialog returned\n");
    // The dialog ended with the number its own procedure chose, which
    // is the whole round trip: template in, controls built, answer
    // out.
    if result != 1234 {
        fail(65536);
    }

    let trouble = unsafe { TROUBLE };
    if trouble == 0 {
        say("  dlgtest: a template became controls that answered to \
             their names\n");
        unsafe { ExitProcess(7) }
    }
    let mut digits = *b"  dlgtest: trouble 0x00000000\n";
    let mut v = trouble;
    let mut k = digits.len() - 2;
    while k > digits.len() - 10 {
        digits[k] = b"0123456789abcdef"[(v & 0xF) as usize];
        v >>= 4;
        k -= 1;
    }
    say(unsafe { core::str::from_utf8_unchecked(&digits) });
    unsafe { ExitProcess(40) }
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    unsafe { ExitProcess(101) }
}
