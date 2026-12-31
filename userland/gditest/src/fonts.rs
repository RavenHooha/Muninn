//! Fonts asked for by name and size, and whether what GDI then says of
//! them is what it draws.
//!
//! The checks hold on any machine: with Windows' own fonts, with only
//! the ones Muninn's stick carries (Liberation, which stand for Arial,
//! Times New Roman and Courier New), and with no font file at all, where
//! every font is the kernel's cell font and has to say so. Each failure
//! prints its own line, in the check's words.

use crate::{same, say, Handle, H, W};
use core::ptr::{null, null_mut};

#[link(name = "gdi32", kind = "raw-dylib")]
unsafe extern "system" {
    fn CreateFontIndirectA(font: *const u8) -> Handle;
    fn CreateFontIndirectW(font: *const u8) -> Handle;
    fn SelectObject(dc: Handle, object: Handle) -> Handle;
    fn DeleteObject(object: Handle) -> i32;
    fn GetObjectW(object: Handle, size: i32, out: *mut u8) -> i32;
    fn GetTextMetricsA(dc: Handle, tm: *mut u8) -> i32;
    fn GetTextFaceA(dc: Handle, room: i32, out: *mut u8) -> i32;
    fn GetTextFaceW(dc: Handle, room: i32, out: *mut u16) -> i32;
    fn GetTextExtentPoint32A(dc: Handle, text: *const u8, count: i32, size: *mut i32) -> i32;
    fn GetCharWidth32A(dc: Handle, first: u32, last: u32, out: *mut i32) -> i32;
    fn ExtTextOutA(dc: Handle, x: i32, y: i32, options: u32, rect: *const i32, text: *const u8, count: u32, dx: *const i32) -> i32;
    fn SetTextAlign(dc: Handle, align: u32) -> u32;
    fn SetTextColor(dc: Handle, colour: u32) -> u32;
    fn SetBkMode(dc: Handle, mode: i32) -> i32;
    fn MoveToEx(dc: Handle, x: i32, y: i32, old: *mut i32) -> i32;
    fn GetPixel(dc: Handle, x: i32, y: i32) -> u32;
    fn PatBlt(dc: Handle, x: i32, y: i32, w: i32, h: i32, how: u32) -> i32;
}

#[link(name = "user32", kind = "raw-dylib")]
unsafe extern "system" {
    fn SystemParametersInfoW(action: u32, param: u32, data: *mut u8, flags: u32) -> i32;
    fn GetDC(window: Handle) -> Handle;
    fn ReleaseDC(window: Handle, dc: Handle) -> i32;
}

const CELL_FACE: &[u8] = b"Muninn Mono";
const BLACKNESS: u32 = 0x42;
const TA_UPDATECP: u32 = 1;
const TRANSPARENT: i32 = 1;
const OPAQUE: i32 = 2;
/// The low bit of `tmPitchAndFamily` says the letters differ in width,
/// whatever its name says; the third that the font is a TrueType one.
const VARIABLE: u8 = 1;
const TRUETYPE: u8 = 4;

struct Tally {
    failed: u32,
}

impl Tally {
    fn check(&mut self, ok: bool, words: &str) {
        if !ok {
            say("  gditest: FAIL ");
            say(words);
            say("\n");
            self.failed += 1;
        }
    }
}

/// `LOGFONTA` for a face at a height, with a pitch and family to go by
/// where the name is nobody's.
fn asked(face: &[u8], height: i32, pitch: u8) -> [u8; 60] {
    let mut f = [0u8; 60];
    f[..4].copy_from_slice(&height.to_le_bytes());
    f[16..20].copy_from_slice(&400i32.to_le_bytes());
    // DEFAULT_CHARSET.
    f[23] = 1;
    f[27] = pitch;
    f[28..28 + face.len()].copy_from_slice(face);
    f
}

struct Metrics {
    height: i32,
    ascent: i32,
    descent: i32,
    internal: i32,
    ave: i32,
    pitch: u8,
}

unsafe fn metrics(dc: Handle) -> Metrics {
    let mut tm = [0u8; 64];
    unsafe { GetTextMetricsA(dc, tm.as_mut_ptr()) };
    let n = |at: usize| i32::from_le_bytes([tm[at], tm[at + 1], tm[at + 2], tm[at + 3]]);
    Metrics { height: n(0), ascent: n(4), descent: n(8), internal: n(12), ave: n(20), pitch: tm[51] }
}

/// The name of the face the context's font is drawn with.
unsafe fn face(dc: Handle) -> ([u8; 32], usize) {
    let mut name = [0u8; 32];
    let n = unsafe { GetTextFaceA(dc, 32, name.as_mut_ptr()) };
    (name, n.clamp(0, 31) as usize)
}

/// A font asked for by name, selected: what it measures, and what it is
/// really called.
struct Font {
    handle: Handle,
    tm: Metrics,
    name: [u8; 32],
    len: usize,
}

impl Font {
    unsafe fn new(dc: Handle, wanted: &[u8], height: i32, pitch: u8) -> Font {
        unsafe {
            let handle = CreateFontIndirectA(asked(wanted, height, pitch).as_ptr());
            SelectObject(dc, handle);
            let (name, len) = face(dc);
            Font { handle, tm: metrics(dc), name, len }
        }
    }

    fn name(&self) -> &[u8] {
        &self.name[..self.len]
    }

    fn is(&self, names: &[&[u8]]) -> bool {
        names.contains(&self.name())
    }
}

unsafe fn width(dc: Handle, c: u8) -> i32 {
    let mut w = 0;
    unsafe { GetCharWidth32A(dc, c as u32, c as u32, &mut w) };
    w
}

unsafe fn extent(dc: Handle, text: &[u8]) -> [i32; 2] {
    let mut size = [0i32; 2];
    unsafe { GetTextExtentPoint32A(dc, text.as_ptr(), text.len() as i32, size.as_mut_ptr()) };
    size
}

/// Where there is ink on the surface: left, top, right and bottom of the
/// box around it, and how many pixels are more the text's white than not.
unsafe fn inked(dc: Handle) -> ([i32; 4], u32) {
    let mut around = [W, H, 0, 0];
    let mut full = 0;
    for y in 0..H {
        for x in 0..W {
            let p = unsafe { GetPixel(dc, x, y) };
            if !same(p, 0) {
                around = [around[0].min(x), around[1].min(y), around[2].max(x + 1), around[3].max(y + 1)];
                full += ((p & 0xFF) > 0x80) as u32;
            }
        }
    }
    (around, full)
}

fn digits(v: i32, out: &mut [u8; 12]) -> &str {
    let mut at = out.len();
    let mut n = v.unsigned_abs();
    loop {
        at -= 1;
        out[at] = b'0' + (n % 10) as u8;
        n /= 10;
        if n == 0 {
            break;
        }
    }
    if v < 0 {
        at -= 1;
        out[at] = b'-';
    }
    core::str::from_utf8(&out[at..]).unwrap_or("?")
}

fn text(bytes: &[u8]) -> &str {
    core::str::from_utf8(bytes).unwrap_or("?")
}

/// Whether every check held. `dc` is a memory context with the
/// program's bitmap in it.
pub unsafe fn checks(dc: Handle) -> bool {
    let mut t = Tally { failed: 0 };
    unsafe {
        let first = Font::new(dc, b"Arial", -16, 0);
        let before = SelectObject(dc, first.handle);
        let cell = first.name() == CELL_FACE;
        let mut made = [first.handle; 16];
        let mut n = 1;
        let mut keep = |f: &Font| {
            if n < 16 {
                made[n] = f.handle;
                n += 1;
            }
        };

        if cell {
            // No font file: one font, of cells, whatever is asked for.
            let other = Font::new(dc, b"Times New Roman", -30, 0);
            keep(&other);
            t.check(other.name() == CELL_FACE && other.tm.height == first.tm.height,
                "with no font file every font asked for is the cell font, and GetTextFace says so");
            t.check(other.tm.pitch & (VARIABLE | TRUETYPE) == 0, "the cell font says it is fixed in width and no outline");
            t.check(width(dc, b'i') == width(dc, b'W') && width(dc, b'i') == other.tm.ave, "the cell font's letters are all one cell wide");
        } else {
            // ---- a height asked for is the height there is ----------------
            for (wanted, height) in
                [(&b"Arial"[..], -11), (b"Arial", -12), (b"Arial", -16), (b"Arial", -24), (b"Courier New", -13), (b"Times New Roman", -15)]
            {
                let f = Font::new(dc, wanted, height, 0);
                keep(&f);
                t.check((f.tm.height - f.tm.internal + height).abs() <= 1 && f.tm.ascent + f.tm.descent == f.tm.height,
                    "a font asked for by name at a character height has that height: tmHeight - tmInternalLeading is |lfHeight|");
            }

            // ---- the face is named as it really is -----------------------
            let sans = Font::new(dc, b"Arial", -16, 0);
            let fixed = Font::new(dc, b"Courier New", -16, 0);
            let serif = Font::new(dc, b"Times New Roman", -16, 0);
            for f in [&sans, &fixed, &serif] {
                keep(f);
            }
            t.check(sans.is(&[b"Arial", b"Liberation Sans"]), "Arial is Arial, or the Liberation Sans that stands for it, and GetTextFace says which");
            t.check(fixed.is(&[b"Courier New", b"Liberation Mono"]), "Courier New is itself or Liberation Mono, and GetTextFace says which");
            t.check(serif.is(&[b"Times New Roman", b"Liberation Serif"]), "Times New Roman is itself or Liberation Serif, and GetTextFace says which");
            // A face that is named can be asked for by that name.
            let again = Font::new(dc, sans.name(), -16, 0);
            keep(&again);
            t.check(again.name() == sans.name() && again.tm.height == sans.tm.height && again.tm.ave == sans.tm.ave,
                "the face GetTextFace names is there to be asked for by that name");
            // A name nobody has goes by the kind of font asked for.
            let nobody = Font::new(dc, b"No Such Font", -16, 0);
            let nobody_fixed = Font::new(dc, b"No Such Font", -16, 0x31);
            let nobody_serif = Font::new(dc, b"No Such Font", -16, 0x12);
            let dialog = Font::new(dc, b"MS Shell Dlg", -11, 0);
            for f in [&nobody, &nobody_fixed, &nobody_serif, &dialog] {
                keep(f);
            }
            t.check(nobody.name() == sans.name(), "a name no font has is the default, the one Arial is");
            t.check(nobody_fixed.name() == fixed.name() && nobody_fixed.tm.pitch & VARIABLE == 0,
                "a name no font has, asked as fixed pitch, is a fixed-pitch font");
            t.check(nobody_serif.name() == serif.name(), "a name no font has, asked as a roman, is the one Times New Roman is");
            t.check(dialog.len > 0 && dialog.name() != CELL_FACE && dialog.tm.height - dialog.tm.internal == 11,
                "MS Shell Dlg, the name dialogs ask by, is a real face at eleven pixels");

            // ---- pitch ------------------------------------------------------
            SelectObject(dc, sans.handle);
            t.check(width(dc, b'i') < width(dc, b'W') && sans.tm.pitch & VARIABLE != 0 && sans.tm.pitch & TRUETYPE != 0,
                "a variable-pitch font has an i narrower than a W, and says it is variable and TrueType");
            SelectObject(dc, fixed.handle);
            t.check(width(dc, b'i') == width(dc, b'W') && width(dc, b'i') == fixed.tm.ave && fixed.tm.pitch & VARIABLE == 0,
                "a fixed-pitch font has an i as wide as a W and as its average, and says it is fixed");
        }

        // ---- what is measured is what is drawn --------------------------
        let big = Font::new(dc, b"Arial", -20, 0);
        keep(&big);
        let line = b"The quick brown fox, 0123456789";
        let size = extent(dc, line);
        let mut sum = 0;
        for &c in line.iter() {
            sum += width(dc, c);
        }
        t.check(size[0] == sum && size[1] == big.tm.height, "a string's extent is the sum of its characters' widths, and the font's height");
        PatBlt(dc, 0, 0, W, H, BLACKNESS);
        SetBkMode(dc, TRANSPARENT);
        SetTextColor(dc, 0x00FF_FFFF);
        SetTextAlign(dc, TA_UPDATECP);
        MoveToEx(dc, 5, 5, null_mut());
        ExtTextOutA(dc, 0, 0, 0, null(), line.as_ptr(), line.len() as u32, null());
        let mut left_at = [0i32; 2];
        MoveToEx(dc, 0, 0, left_at.as_mut_ptr());
        SetTextAlign(dc, 0);
        t.check(left_at == [5 + size[0], 5], "ExtTextOut with TA_UPDATECP leaves the current position the extent further on");

        // Ink inside the box that was measured, and some of it.
        PatBlt(dc, 0, 0, W, H, BLACKNESS);
        let word = b"Height jumps";
        let size = extent(dc, word);
        ExtTextOutA(dc, 12, 30, 0, null(), word.as_ptr(), word.len() as u32, null());
        let (around, full) = inked(dc);
        t.check(full > 20 && around[0] < around[2], "text drawn leaves ink in the text's colour");
        t.check(around[0] >= 12 && around[2] <= 12 + size[0] && around[1] >= 30 && around[3] <= 30 + size[1],
            "every pixel of drawn text lies inside the box GetTextExtentPoint32 measured for it");
        t.check(around[3] - around[1] > big.tm.height / 2 && around[2] - around[0] > size[0] * 3 / 4,
            "the drawn text fills most of the box measured for it");

        // Each character where its step puts it, as a terminal places them.
        PatBlt(dc, 0, 0, W, H, BLACKNESS);
        let wide = width(dc, b'l');
        ExtTextOutA(dc, 10, 10, 0, null(), b"ll".as_ptr(), 2, [60i32, 60].as_ptr());
        let (around, _) = inked(dc);
        let mut between = false;
        for y in 0..H {
            for x in 10 + wide..70 {
                between |= !same(GetPixel(dc, x, y), 0);
            }
        }
        t.check(around[0] >= 10 && around[0] < 10 + wide && around[2] > 70 && around[2] <= 70 + wide && !between,
            "ExtTextOut with an array of steps draws each character one step after the last");
        SetBkMode(dc, OPAQUE);

        // ---- the font Windows says messages are written in ------------
        //
        // Chrome takes lfMessageFont from SPI_GETNONCLIENTMETRICS, makes it,
        // selects it into a screen context, and draws its whole interface
        // at tmHeight - tmInternalLeading pixels in the face GetObject
        // names. Windows 11 says -12 for the height, so that is 12.
        let mut ncm = [0u8; 504];
        ncm[..4].copy_from_slice(&504u32.to_le_bytes());
        let got = SystemParametersInfoW(0x29, 504, ncm.as_mut_ptr(), 0);
        let message = CreateFontIndirectW(ncm.as_ptr().add(408));
        let screen = GetDC(null_mut());
        let old = SelectObject(screen, message);
        let tm = metrics(screen);
        let mut named = [0u16; 32];
        GetTextFaceW(screen, 32, named.as_mut_ptr());
        let mut described = [0u8; 92];
        let size = GetObjectW(message, 92, described.as_mut_ptr());
        SelectObject(screen, old);
        ReleaseDC(null_mut(), screen);
        let wanted = core::slice::from_raw_parts(described.as_ptr().add(28) as *const u16, 32);
        let asked_height = i32::from_le_bytes([described[0], described[1], described[2], described[3]]);
        let chrome = tm.height - tm.internal;
        t.check(got != 0 && !message.is_null() && size == 92 && wanted[0] != 0, "SPI_GETNONCLIENTMETRICS gives a message font with a name");
        t.check(wanted[..31] == named[..31], "the message font's name is the face it is really drawn with");
        if cell {
            t.check(asked_height == tm.height && chrome == tm.height, "with no font file the message font is the cell font at its own height");
        } else {
            t.check(asked_height == -12 && chrome == 12,
                "the message font is 12 pixels - tmHeight - tmInternalLeading of lfMessageFont, the size Chrome draws its interface at");
        }

        if t.failed == 0 {
            let mut number = [0u8; 12];
            if cell {
                say("  gditest: no font file here: every font is ");
                say(text(first.name()));
                say(", measured and drawn as that\n");
            } else {
                say("  gditest: Arial is drawn as ");
                say(text(first.name()));
                say("; the message font is ");
                let mut narrow = [0u8; 32];
                let len = named.iter().position(|&c| c == 0).unwrap_or(31);
                for (o, &c) in narrow.iter_mut().zip(&named[..len]) {
                    *o = if c < 128 { c as u8 } else { b'?' };
                }
                say(text(&narrow[..len]));
                say(" at ");
                say(digits(chrome, &mut number));
                say(" pixels, the size Chrome draws its interface at\n");
            }
        }

        SelectObject(dc, before);
        DeleteObject(message);
        for h in &made[..n] {
            DeleteObject(*h);
        }
    }
    t.failed == 0
}
