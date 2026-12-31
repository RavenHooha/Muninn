//! FormatMessage: the text for an error number, or a caller's own
//! template, with the caller's values put in.
//!
//! Both calls were stubs that wrote nothing and returned 0. That is the
//! answer Windows gives for a number it has no text for, and a program
//! that asks about a number Windows does have text for is entitled not to
//! expect it. Chromium's network service asks for the text of a failed
//! name lookup's error (11001) into a buffer the system allocates, when it
//! is keeping a network log, and uses the pointer without looking at the
//! return value: no text, a null pointer, and the network service was gone
//! at the first name that did not resolve.
//!
//! So this does what the call is documented to do: the template comes
//! from the caller's string, from a module's message table or from the
//! system's own table; `%1` to `%99` are replaced by the caller's values,
//! each with a printf-style format between exclamation marks if it has
//! one; `%n`, `%0` and the other escapes mean what they mean there; lines
//! are kept, joined or wrapped as the low byte of the flags says; and the
//! result goes into the caller's buffer or into one allocated here.
//!
//! The system's table is ours: the numbers are Windows', because programs
//! pass them about, and the words are this system's own description of
//! each. It has the numbers Muninn's own libraries can set and the common
//! ones beside them. A number that is not in it has no text, and the call
//! says so the way Windows does (ERROR_MR_MID_NOT_FOUND).
//!
//! Every answer about behaviour here - what each escape does with and
//! without FORMAT_MESSAGE_IGNORE_INSERTS, how a line is wrapped, what is
//! left in a buffer that is too small, which error each refusal sets - was
//! asked of Windows first, and apitest's `messages` checks hold there too.

use core::ffi::c_void;

use crate::convert::{MultiByteToWideChar, WideCharToMultiByte};
use crate::{heap_alloc, heap_free, set_error, Handle};

const ALLOCATE_BUFFER: u32 = 0x100;
const IGNORE_INSERTS: u32 = 0x200;
const FROM_STRING: u32 = 0x400;
const FROM_HMODULE: u32 = 0x800;
const FROM_SYSTEM: u32 = 0x1000;
const ARGUMENT_ARRAY: u32 = 0x2000;
const WIDTH_MASK: u32 = 0xFF;

const ERROR_NOT_ENOUGH_MEMORY: u32 = 8;
const ERROR_INVALID_PARAMETER: u32 = 87;
const ERROR_INSUFFICIENT_BUFFER: u32 = 122;
const ERROR_MORE_DATA: u32 = 234;
const ERROR_NO_WORK_DONE: u32 = 235;
const ERROR_MR_MID_NOT_FOUND: u32 = 317;
const ERROR_RESOURCE_DATA_NOT_FOUND: u32 = 1812;
const ERROR_RESOURCE_TYPE_NOT_FOUND: u32 = 1813;
const ERROR_MUI_FILE_NOT_FOUND: u32 = 15100;

/// The longest message there can be, in characters: Windows' limit is
/// 64 KiB of output.
const LONGEST: usize = 32767;

const CR: u16 = 13;
const LF: u16 = 10;
const SPACE: u16 = 32;

/// UTF-16 text that grows, on the process heap: there is no allocator
/// crate in this library.
struct Text {
    at: *mut u16,
    len: usize,
    room: usize,
    /// Set when memory ran out or the text passed the longest a message
    /// may be; what was pushed after that is lost and the call fails.
    failed: Option<u32>,
}

impl Text {
    fn new() -> Text {
        Text { at: core::ptr::null_mut(), len: 0, room: 0, failed: None }
    }

    fn push(&mut self, c: u16) {
        if self.failed.is_some() {
            return;
        }
        if self.len >= LONGEST {
            self.failed = Some(ERROR_MORE_DATA);
            return;
        }
        if self.len == self.room {
            let room = if self.room == 0 { 128 } else { self.room * 2 };
            let at = heap_alloc(room * 2) as *mut u16;
            if at.is_null() {
                self.failed = Some(ERROR_NOT_ENOUGH_MEMORY);
                return;
            }
            if !self.at.is_null() {
                unsafe {
                    core::ptr::copy_nonoverlapping(self.at, at, self.len);
                    heap_free(self.at as *mut u8);
                }
            }
            self.at = at;
            self.room = room;
        }
        unsafe { self.at.add(self.len).write(c) };
        self.len += 1;
    }

    fn all(&self) -> &[u16] {
        if self.at.is_null() {
            return &[];
        }
        unsafe { core::slice::from_raw_parts(self.at, self.len) }
    }

    fn all_mut(&mut self) -> &mut [u16] {
        if self.at.is_null() {
            return &mut [];
        }
        unsafe { core::slice::from_raw_parts_mut(self.at, self.len) }
    }
}

impl Drop for Text {
    fn drop(&mut self) {
        if !self.at.is_null() {
            heap_free(self.at as *mut u8);
        }
    }
}

/// The message as it is built, with the line rules applied on the way in.
struct Out {
    text: Text,
    /// Where in `text` the line being written began.
    line: usize,
    /// The low byte of the flags: 0 keeps the template's line breaks, 255
    /// turns them into spaces and adds none, and anything between also
    /// wraps at that many characters.
    width: usize,
}

impl Out {
    /// One character of the message proper.
    fn put(&mut self, c: u16) {
        self.text.push(c);
        if self.width == 0 || self.width == WIDTH_MASK as usize || self.text.failed.is_some() {
            return;
        }
        if self.text.len - self.line < self.width {
            return;
        }
        // The line is full. It is broken at its last space, and the run of
        // spaces there goes; a line with no space in it is cut where it
        // stands.
        let line = self.line;
        let last = self.text.all()[line..].iter().rposition(|c| *c == SPACE).map(|p| line + p);
        match last {
            Some(last) => {
                let mut first = last;
                while first > line && self.text.all()[first - 1] == SPACE {
                    first -= 1;
                }
                let rest = self.text.len - (last + 1);
                // A run of one space has no room for the two characters of
                // a line break, so the text is made one longer first.
                if last == first {
                    self.text.push(0);
                    if self.text.failed.is_some() {
                        return;
                    }
                }
                let all = self.text.all_mut();
                all.copy_within(last + 1..last + 1 + rest, first + 2);
                all[first] = CR;
                all[first + 1] = LF;
                self.text.len = first + 2 + rest;
                self.line = first + 2;
            }
            None => self.hard_break(),
        }
    }

    /// A line break the template wrote out with `%n`.
    fn hard_break(&mut self) {
        self.text.push(CR);
        self.text.push(LF);
        self.line = self.text.len;
    }

    /// A line break that was in the template's text as a line break.
    fn soft_break(&mut self) {
        if self.width == 0 {
            self.hard_break();
        } else {
            self.put(SPACE);
        }
    }

    /// Text that is not a template's: a value put in.
    fn put_all(&mut self, text: &[u16]) {
        for c in text {
            self.put(*c);
        }
    }
}

/// The caller's values, by number from 1.
struct Values {
    at: *const u64,
}

impl Values {
    /// `args` is an array of values with FORMAT_MESSAGE_ARGUMENT_ARRAY, and
    /// otherwise the address of a `va_list` - which on this processor is a
    /// pointer to the values, one to a 64-bit slot.
    unsafe fn new(flags: u32, args: *mut c_void) -> Values {
        let at = if args.is_null() {
            core::ptr::null()
        } else if flags & ARGUMENT_ARRAY != 0 {
            args as *const u64
        } else {
            unsafe { (args as *const *const u64).read_unaligned() }
        };
        Values { at }
    }

    fn get(&self, number: usize) -> Option<u64> {
        if self.at.is_null() || number == 0 {
            return None;
        }
        Some(unsafe { self.at.add(number - 1).read_unaligned() })
    }
}

fn digit(c: u16) -> Option<usize> {
    (0x30..0x3A).contains(&c).then(|| (c - 0x30) as usize)
}

/// A printf-style format as it stands between a template's exclamation
/// marks, and the value it formats.
struct Spec {
    left: bool,
    plus: bool,
    space: bool,
    alternate: bool,
    zero: bool,
    width: usize,
    precision: Option<usize>,
    /// 16, 32 or 64: how much of the slot a number is.
    bits: u32,
    /// `h`, `l` or `w` before `s` or `c`: narrow or wide said outright.
    narrow: Option<bool>,
    kind: u16,
}

/// Reads a format. `next` is the number of the value the place names: a
/// `*` for the width or the precision takes that one and moves it on.
fn spec(format: &[u16], values: &Values, next: &mut usize) -> Option<Spec> {
    let mut s = Spec {
        left: false, plus: false, space: false, alternate: false, zero: false,
        width: 0, precision: None, bits: 32, narrow: None, kind: 0,
    };
    let mut i = 0;
    let at = |i: usize| format.get(i).copied().unwrap_or(0);
    loop {
        match at(i) as u8 {
            b'-' => s.left = true,
            b'+' => s.plus = true,
            b' ' => s.space = true,
            b'#' => s.alternate = true,
            b'0' => s.zero = true,
            _ => break,
        }
        i += 1;
    }
    let number = |i: &mut usize, next: &mut usize| -> Option<i64> {
        if at(*i) == b'*' as u16 {
            *i += 1;
            let v = values.get(*next)? as u32 as i32 as i64;
            *next += 1;
            return Some(v);
        }
        let mut n = 0i64;
        while let Some(d) = digit(at(*i)) {
            n = (n * 10 + d as i64).min(LONGEST as i64);
            *i += 1;
        }
        Some(n)
    };
    let width = number(&mut i, next)?;
    if width < 0 {
        s.left = true;
    }
    s.width = width.unsigned_abs() as usize;
    if at(i) == b'.' as u16 {
        i += 1;
        let p = number(&mut i, next)?;
        s.precision = (p >= 0).then_some(p as usize);
    }
    loop {
        match at(i) as u8 {
            b'h' => {
                s.bits = 16;
                s.narrow = Some(true);
            }
            b'l' if at(i + 1) == b'l' as u16 => {
                s.bits = 64;
                i += 1;
            }
            b'l' | b'w' => s.narrow = Some(false),
            b'I' if at(i + 1) == b'6' as u16 && at(i + 2) == b'4' as u16 => {
                s.bits = 64;
                i += 2;
            }
            b'I' if at(i + 1) == b'3' as u16 && at(i + 2) == b'2' as u16 => {
                s.bits = 32;
                i += 2;
            }
            // The size of a pointer.
            b'I' => s.bits = 64,
            _ => break,
        }
        i += 1;
    }
    s.kind = at(i);
    Some(s)
}

/// Pads to the format's width and writes.
fn padded(out: &mut Out, s: &Spec, body: &[u16]) {
    let pad = s.width.saturating_sub(body.len());
    if !s.left {
        for _ in 0..pad {
            out.put(SPACE);
        }
    }
    out.put_all(body);
    if s.left {
        for _ in 0..pad {
            out.put(SPACE);
        }
    }
}

/// A number, the way printf writes one.
fn number(out: &mut Out, s: &Spec, value: u64) {
    let kind = s.kind as u8;
    let signed = kind == b'd' || kind == b'i';
    let (bits, base, upper) = match kind {
        b'p' => (64, 16u64, true),
        b'x' => (s.bits, 16, false),
        b'X' => (s.bits, 16, true),
        b'o' => (s.bits, 8, false),
        _ => (s.bits, 10, false),
    };
    let mask = if bits == 64 { u64::MAX } else { (1u64 << bits) - 1 };
    let mut v = value & mask;
    let mut negative = false;
    if signed && bits < 64 && v & (1 << (bits - 1)) != 0 {
        negative = true;
        v = (!v & mask) + 1;
    } else if signed && bits == 64 && (v as i64) < 0 {
        negative = true;
        v = (v as i64).unsigned_abs();
    }
    // Digits, least first.
    let mut digits = [0u16; 24];
    let mut n = 0;
    while v != 0 || n == 0 {
        let d = (v % base) as u8;
        digits[n] = (if d < 10 { b'0' + d } else if upper { b'A' + d - 10 } else { b'a' + d - 10 }) as u16;
        n += 1;
        v /= base;
        if v == 0 {
            break;
        }
    }
    let least = if kind == b'p' { 16 } else { s.precision.unwrap_or(1) };
    let mut sign = [0u16; 2];
    let mut signs = 0;
    if negative {
        sign[0] = b'-' as u16;
        signs = 1;
    } else if signed && s.plus {
        sign[0] = b'+' as u16;
        signs = 1;
    } else if signed && s.space {
        sign[0] = SPACE;
        signs = 1;
    } else if s.alternate && base == 16 && value & mask != 0 {
        sign[0] = b'0' as u16;
        sign[1] = if upper { b'X' as u16 } else { b'x' as u16 };
        signs = 2;
    } else if s.alternate && base == 8 {
        sign[0] = b'0' as u16;
        signs = 1;
    }
    let zeros = least.saturating_sub(n);
    let length = signs + zeros + n;
    // Zeros to the width go after the sign; spaces go before it.
    let fill = s.width.saturating_sub(length);
    let zero_fill = s.zero && !s.left && s.precision.is_none() && kind != b'p';
    if !s.left && !zero_fill {
        for _ in 0..fill {
            out.put(SPACE);
        }
    }
    out.put_all(&sign[..signs]);
    for _ in 0..zeros + if zero_fill { fill } else { 0 } {
        out.put(b'0' as u16);
    }
    for i in (0..n).rev() {
        out.put(digits[i]);
    }
    if s.left {
        for _ in 0..fill {
            out.put(SPACE);
        }
    }
}

/// A string value: wide, or narrow in the process's code page.
unsafe fn string(out: &mut Out, s: &Spec, value: u64, narrow: bool) {
    const NOTHING: [u16; 6] = [0x28, 0x6E, 0x75, 0x6C, 0x6C, 0x29]; // (null)
    let most = s.precision.unwrap_or(LONGEST);
    if value == 0 {
        padded(out, s, &NOTHING[..NOTHING.len().min(most)]);
        return;
    }
    unsafe {
        if narrow {
            let p = value as *const u8;
            let mut length = 0;
            while length < LONGEST && p.add(length).read() != 0 {
                length += 1;
            }
            if length == 0 {
                padded(out, s, &[]);
                return;
            }
            let wide = heap_alloc(length * 2) as *mut u16;
            if wide.is_null() {
                out.text.failed = Some(ERROR_NOT_ENOUGH_MEMORY);
                return;
            }
            let n = MultiByteToWideChar(0, 0, p, length as i32, wide, length as i32).max(0) as usize;
            padded(out, s, &core::slice::from_raw_parts(wide, n)[..n.min(most)]);
            heap_free(wide as *mut u8);
        } else {
            let p = value as *const u16;
            let mut length = 0;
            while length < most && p.add(length).read_unaligned() != 0 {
                length += 1;
            }
            padded(out, s, core::slice::from_raw_parts(p, length));
        }
    }
}

/// One value put into the message. `wide_calls` is whether this is
/// FormatMessageW, which decides what a plain `s` or `c` means.
unsafe fn insert(out: &mut Out, format: &[u16], values: &Values, number_of: usize, wide_calls: bool) -> Result<(), u32> {
    // A star takes the value the place names, and the one formatted is the
    // next after the stars: `%1!*.*s!` is a width, a precision and then
    // the string, in values one, two and three.
    let mut next = number_of;
    let s = spec(format, values, &mut next).ok_or(ERROR_INVALID_PARAMETER)?;
    let value = values.get(next).ok_or(ERROR_INVALID_PARAMETER)?;
    match s.kind as u8 {
        b's' => unsafe { string(out, &s, value, s.narrow.unwrap_or(!wide_calls)) },
        b'S' => unsafe { string(out, &s, value, s.narrow.unwrap_or(wide_calls)) },
        b'c' | b'C' => padded(out, &s, &[value as u16]),
        b'd' | b'i' | b'u' | b'x' | b'X' | b'o' | b'p' => number(out, &s, value),
        _ => {}
    }
    Ok(())
}

/// Works a template through: escapes, values, line breaks.
unsafe fn expand(template: &[u16], flags: u32, values: &Values, wide_calls: bool, out: &mut Out) -> Result<(), u32> {
    let ignore = flags & IGNORE_INSERTS != 0;
    let mut i = 0;
    while i < template.len() {
        let c = template[i];
        i += 1;
        if c == CR || c == LF {
            // A pair in either order is one line break.
            if i < template.len() && (template[i] == CR || template[i] == LF) && template[i] != c {
                i += 1;
            }
            out.soft_break();
            continue;
        }
        if c != b'%' as u16 {
            out.put(c);
            continue;
        }
        let Some(&e) = template.get(i) else {
            return Err(ERROR_INVALID_PARAMETER);
        };
        i += 1;
        if let Some(first) = digit(e) {
            if first == 0 {
                // %0: the message ends here, with no line break added.
                return Ok(());
            }
            let mut number_of = first;
            if let Some(second) = template.get(i).and_then(|c| digit(*c)) {
                number_of = number_of * 10 + second;
                i += 1;
            }
            if ignore {
                // The caller will put the values in later: the place for
                // one is passed on as it was written, format and all.
                out.put(b'%' as u16);
                for c in &template[i - if number_of > 9 { 2 } else { 1 }..i] {
                    out.put(*c);
                }
                continue;
            }
            let mut format: &[u16] = &[b's' as u16];
            if template.get(i) == Some(&(b'!' as u16)) {
                let rest = &template[i + 1..];
                let end = rest.iter().position(|c| *c == b'!' as u16).ok_or(ERROR_INVALID_PARAMETER)?;
                format = &rest[..end];
                i += end + 2;
            }
            unsafe { insert(out, format, values, number_of, wide_calls)? };
            continue;
        }
        match e as u8 {
            b'n' if e < 128 => out.hard_break(),
            b't' if e < 128 => out.put(9),
            b'r' if e < 128 => out.put(CR),
            _ if ignore => {
                out.put(b'%' as u16);
                out.put(e);
            }
            // %% is a percent sign, and so on for a space, a full stop and
            // an exclamation mark, which mean something else unescaped at
            // some places in a message file.
            _ => out.put(e),
        }
    }
    Ok(())
}

/// The system's own text for a number, without its line break.
fn system_text(id: u32) -> Option<&'static str> {
    // A failure code that wraps a Win32 error number has that number's text.
    let id = if id & 0xFFFF_0000 == 0x8007_0000 { id & 0xFFFF } else { id };
    SYSTEM.binary_search_by_key(&id, |(number, _)| *number).ok().map(|at| SYSTEM[at].1)
}

/// A module's text for a number, from its message table (resource type
/// 11, name 1): blocks of consecutive numbers, each entry its own length,
/// a flag for UTF-16 and the text.
unsafe fn module_text(module: Handle, id: u32, into: &mut Text) -> Result<(), u32> {
    unsafe {
        // A module with no resources at all and one with resources but no
        // message table are refused differently.
        if crate::wanted_by_putty::resource_root(crate::wanted_by_putty::module_base(module)).is_none() {
            return Err(ERROR_RESOURCE_DATA_NOT_FOUND);
        }
        let found = crate::wanted_by_chromium::FindResourceW(module, 1 as *const u16, 11 as *const u16);
        if found.is_null() {
            return Err(ERROR_RESOURCE_TYPE_NOT_FOUND);
        }
        let table = crate::wanted_by_putty::LoadResource(module, found) as *const u8;
        let size = crate::wanted_by_putty::SizeofResource(module, found) as usize;
        if table.is_null() || size < 4 {
            return Err(ERROR_RESOURCE_TYPE_NOT_FOUND);
        }
        let u32_at = |off: usize| (table.add(off) as *const u32).read_unaligned();
        let u16_at = |off: usize| (table.add(off) as *const u16).read_unaligned();
        let blocks = u32_at(0) as usize;
        for b in 0..blocks {
            let block = 4 + 12 * b;
            if block + 12 > size {
                break;
            }
            let (low, high) = (u32_at(block), u32_at(block + 4));
            if id < low || id > high {
                continue;
            }
            let mut entry = u32_at(block + 8) as usize;
            for _ in low..id {
                if entry + 4 > size {
                    return Err(ERROR_MR_MID_NOT_FOUND);
                }
                entry += (u16_at(entry) as usize).max(4);
            }
            if entry + 4 > size {
                return Err(ERROR_MR_MID_NOT_FOUND);
            }
            let length = u16_at(entry) as usize;
            if length < 4 || entry + length > size {
                return Err(ERROR_MR_MID_NOT_FOUND);
            }
            let text = table.add(entry + 4);
            if u16_at(entry + 2) & 1 != 0 {
                for k in 0..(length - 4) / 2 {
                    let c = (text.add(k * 2) as *const u16).read_unaligned();
                    if c == 0 {
                        break;
                    }
                    into.push(c);
                }
            } else {
                let mut n = 0;
                while n < length - 4 && text.add(n).read() != 0 {
                    n += 1;
                }
                widen(text, n, into);
            }
            return Ok(());
        }
        Err(ERROR_MR_MID_NOT_FOUND)
    }
}

/// Text in the process's code page, as UTF-16.
unsafe fn widen(narrow: *const u8, length: usize, into: &mut Text) {
    if length == 0 {
        return;
    }
    unsafe {
        let wide = heap_alloc(length * 2) as *mut u16;
        if wide.is_null() {
            into.failed = Some(ERROR_NOT_ENOUGH_MEMORY);
            return;
        }
        let n = MultiByteToWideChar(0, 0, narrow, length as i32, wide, length as i32).max(0) as usize;
        for k in 0..n {
            into.push(wide.add(k).read());
        }
        heap_free(wide as *mut u8);
    }
}

/// Whether the system's text exists in a language: it exists in one, and
/// the words for "whatever there is" all mean that one.
fn language_is_here(language: u32) -> bool {
    // Neutral, the user's and the system's defaults, the two "default
    // locale" words, and American English itself.
    matches!(language, 0 | 0x400 | 0x800 | 0xC00 | 0x1000 | 0x409)
}

/// The message, built. `source` is read as wide text when `wide_calls`.
unsafe fn build(
    flags: u32, source: *const c_void, id: u32, language: u32, args: *mut c_void, wide_calls: bool,
) -> Result<Out, u32> {
    let mut template = Text::new();
    let mut from_system = false;
    unsafe {
        if flags & FROM_STRING != 0 {
            if source.is_null() {
                return Err(ERROR_INVALID_PARAMETER);
            }
            if wide_calls {
                let p = source as *const u16;
                let mut n = 0;
                while p.add(n).read_unaligned() != 0 {
                    template.push(p.add(n).read_unaligned());
                    n += 1;
                }
            } else {
                let p = source as *const u8;
                let mut n = 0;
                while p.add(n).read() != 0 {
                    n += 1;
                }
                widen(p, n, &mut template);
            }
        } else if flags & (FROM_HMODULE | FROM_SYSTEM) != 0 {
            if !language_is_here(language) {
                return Err(ERROR_MUI_FILE_NOT_FOUND);
            }
            let mut found = false;
            if flags & FROM_HMODULE != 0 {
                match module_text(source as Handle, id, &mut template) {
                    Ok(()) => found = true,
                    // A number the module has no text for may be one the
                    // system has, if the caller asked for both. A module
                    // with no message table at all is refused outright,
                    // as Windows refuses it.
                    Err(ERROR_MR_MID_NOT_FOUND) if flags & FROM_SYSTEM != 0 => {}
                    Err(why) => return Err(why),
                }
            }
            if !found {
                let text = system_text(id).ok_or(ERROR_MR_MID_NOT_FOUND)?;
                for b in text.bytes() {
                    template.push(b as u16);
                }
                template.push(CR);
                template.push(LF);
                from_system = true;
            }
        } else {
            return Err(ERROR_INVALID_PARAMETER);
        }
        if let Some(why) = template.failed {
            return Err(why);
        }
        let mut out = Out { text: Text::new(), line: 0, width: (flags & WIDTH_MASK) as usize };
        // The system's texts have no values in them, so there is nothing
        // of the caller's to read whatever the flags say.
        let flags = if from_system { flags | IGNORE_INSERTS } else { flags };
        let values = Values::new(flags, args);
        expand(template.all(), flags, &values, wide_calls, &mut out)?;
        if let Some(why) = out.text.failed {
            return Err(why);
        }
        Ok(out)
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn FormatMessageW(
    flags: u32, source: *const c_void, id: u32, language: u32, buffer: *mut u16, size: u32, args: *mut c_void,
) -> u32 {
    let allocate = flags & ALLOCATE_BUFFER != 0;
    // With ALLOCATE_BUFFER the buffer argument is where the pointer goes.
    let pointer = buffer as *mut *mut u16;
    unsafe {
        if buffer.is_null() {
            set_error(ERROR_INVALID_PARAMETER);
            return 0;
        }
        let refuse = |why: u32| {
            if allocate {
                pointer.write_unaligned(core::ptr::null_mut());
            }
            set_error(why);
            0
        };
        let out = match build(flags, source, id, language, args, true) {
            Ok(out) => out,
            Err(why) => return refuse(why),
        };
        let text = out.text.all();
        if allocate {
            if text.is_empty() {
                return refuse(ERROR_NO_WORK_DONE);
            }
            let room = text.len().max(size as usize) + 1;
            let made = crate::wanted_by_putty::LocalAlloc(0, room * 2) as *mut u16;
            if made.is_null() {
                return refuse(ERROR_NOT_ENOUGH_MEMORY);
            }
            core::ptr::copy_nonoverlapping(text.as_ptr(), made, text.len());
            made.add(text.len()).write(0);
            pointer.write_unaligned(made);
            return text.len() as u32;
        }
        if size == 0 {
            set_error(ERROR_INSUFFICIENT_BUFFER);
            return 0;
        }
        // What fits is written and ended, whether or not that is all.
        let fits = text.len().min(size as usize - 1);
        core::ptr::copy_nonoverlapping(text.as_ptr(), buffer, fits);
        buffer.add(fits).write_unaligned(0);
        if fits < text.len() {
            set_error(ERROR_INSUFFICIENT_BUFFER);
            return 0;
        }
        if text.is_empty() {
            set_error(ERROR_NO_WORK_DONE);
        }
        text.len() as u32
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn FormatMessageA(
    flags: u32, source: *const c_void, id: u32, language: u32, buffer: *mut u8, size: u32, args: *mut c_void,
) -> u32 {
    let allocate = flags & ALLOCATE_BUFFER != 0;
    let pointer = buffer as *mut *mut u8;
    unsafe {
        if buffer.is_null() {
            set_error(ERROR_INVALID_PARAMETER);
            return 0;
        }
        let refuse = |why: u32| {
            if allocate {
                pointer.write_unaligned(core::ptr::null_mut());
            }
            set_error(why);
            0
        };
        let out = match build(flags, source, id, language, args, false) {
            Ok(out) => out,
            Err(why) => return refuse(why),
        };
        let text = out.text.all();
        if text.is_empty() {
            return refuse(ERROR_NO_WORK_DONE);
        }
        // The message in the process's code page, in memory of its own
        // first: its length there is not its length in UTF-16.
        let bytes = WideCharToMultiByte(
            0, 0, text.as_ptr(), text.len() as i32, core::ptr::null_mut(), 0, core::ptr::null(), core::ptr::null_mut(),
        ).max(0) as usize;
        let narrow = heap_alloc(bytes.max(1));
        if narrow.is_null() {
            return refuse(ERROR_NOT_ENOUGH_MEMORY);
        }
        let bytes = WideCharToMultiByte(
            0, 0, text.as_ptr(), text.len() as i32, narrow, bytes as i32, core::ptr::null(), core::ptr::null_mut(),
        ).max(0) as usize;
        let answer = if allocate {
            let made = crate::wanted_by_putty::LocalAlloc(0, bytes.max(size as usize) + 1) as *mut u8;
            if made.is_null() {
                refuse(ERROR_NOT_ENOUGH_MEMORY)
            } else {
                core::ptr::copy_nonoverlapping(narrow, made, bytes);
                made.add(bytes).write(0);
                pointer.write_unaligned(made);
                bytes as u32
            }
        } else if bytes + 1 > size as usize {
            // Unlike the wide call, this one writes nothing of a message
            // that does not fit.
            set_error(ERROR_INSUFFICIENT_BUFFER);
            0
        } else {
            core::ptr::copy_nonoverlapping(narrow, buffer, bytes);
            buffer.add(bytes).write(0);
            bytes as u32
        };
        heap_free(narrow);
        answer
    }
}

/// What this system says for each error number, rising. The numbers are
/// Windows'; the words are ours. Each is given a line break at its end
/// when it is asked for, as every system message has one.
#[rustfmt::skip]
static SYSTEM: [(u32, &str); 201] = [
    (0, "The operation finished without error."),
    (1, "The function asked for is not one that can be done here."),
    (2, "The file was not found."),
    (3, "The path was not found."),
    (4, "Too many files are open."),
    (5, "Access was refused."),
    (6, "The handle is not a valid one."),
    (8, "There is not enough memory for this."),
    (11, "The program's file is not in a form that can be loaded."),
    (13, "The data is not valid."),
    (14, "There is not enough memory to finish this."),
    (15, "There is no such drive."),
    (16, "The directory cannot be removed."),
    (17, "A file cannot be moved to another drive this way."),
    (18, "There are no more files."),
    (19, "The disk is protected against writing."),
    (21, "The device is not ready."),
    (22, "The device does not know the command."),
    (23, "The data failed its check."),
    (24, "The length given for the command is wrong."),
    (25, "The drive could not find the place on the disk."),
    (29, "The device could not be written to."),
    (30, "The device could not be read."),
    (31, "A device is not working."),
    (32, "Another program has the file open in a way that does not allow this."),
    (33, "Another program has locked that part of the file."),
    (38, "The end of the file was reached."),
    (39, "The disk is full."),
    (50, "This is not supported."),
    (53, "The network path was not found."),
    (55, "The device or the place on the network is no longer there."),
    (64, "The network name is gone."),
    (65, "Access to the network was refused."),
    (80, "The file is already there."),
    (82, "The directory or file could not be made."),
    (87, "A parameter is wrong."),
    (109, "The pipe has been closed at its other end."),
    (110, "The device or file could not be opened."),
    (111, "The name is too long for the room given."),
    (112, "There is not enough room on the disk."),
    (120, "This call is not supported on this system."),
    (121, "The wait ran out of time."),
    (122, "The room given is too small for the answer."),
    (123, "The name of the file, directory or volume is not written correctly."),
    (124, "The level asked for is not a valid one."),
    (126, "The module was not found."),
    (127, "The procedure was not found."),
    (131, "A place before the start of the file was asked for."),
    (145, "The directory is not empty."),
    (156, "The one the signal was sent to refused it."),
    (160, "An argument is wrong."),
    (161, "The path is not a valid one."),
    (170, "What was asked for is in use."),
    (183, "It is already there, so it cannot be made."),
    (193, "The file is not a program this system can run."),
    (206, "The file name or its extension is too long."),
    (230, "The pipe is in a state that does not allow this."),
    (231, "Every instance of the pipe is busy."),
    (232, "The pipe is being closed."),
    (233, "Nothing is at the other end of the pipe."),
    (234, "There is more data than the room given."),
    (235, "There was nothing to do."),
    (258, "The wait ran out of time."),
    (259, "There is no more to give."),
    (267, "The directory name is not a valid one."),
    (288, "The caller does not own the mutex it tried to release."),
    (298, "The semaphore has been released too many times."),
    (299, "Only part of the memory could be read or written."),
    (317, "There is no text for that message number."),
    (487, "The address is not a valid one for this."),
    (534, "The result of the arithmetic is too large for 32 bits."),
    (535, "A process is already at the other end of the pipe."),
    (536, "Waiting for a process to open the other end of the pipe."),
    (735, "The wait ended because a thread exited while it held the mutex."),
    (995, "The operation was stopped, because its thread ended or the program asked."),
    (996, "The overlapped operation has not finished."),
    (997, "The overlapped operation is under way."),
    (998, "That place in memory may not be used this way."),
    (1001, "The calls went too deep and the stack ran out."),
    (1003, "The function cannot finish."),
    (1004, "The flags are wrong."),
    (1006, "The file's volume has changed, and the open file is no longer good."),
    (1008, "There is no token to refer to."),
    (1060, "No service of that name is installed."),
    (1062, "The service has not been started."),
    (1113, "A character has no counterpart in the code page asked for."),
    (1114, "A library's start-up routine failed."),
    (1132, "The address or the place in the file is not aligned as it must be."),
    (1150, "The program needs a newer version of Windows."),
    (1155, "No program is set to open this kind of file."),
    (1167, "The device is not connected."),
    (1168, "It was not found."),
    (1175, "The file to be replaced could not be removed."),
    (1176, "The new file could not be moved into place; the old one keeps its name."),
    (1177, "The new file could not be moved into place; the old one has its backup name."),
    (1223, "The user cancelled it."),
    (1235, "The request was stopped."),
    (1300, "Not every privilege or group named has been given to the caller."),
    (1305, "The revision level is not one that is known."),
    (1306, "The two revision levels do not match."),
    (1309, "A thread that is not acting for a client tried to use a client's token."),
    (1311, "No logon server can be reached to answer the request."),
    (1312, "There is no such logon session; it may have ended."),
    (1313, "There is no such privilege."),
    (1314, "The caller does not hold a privilege this needs."),
    (1325, "The password does not meet the rules set for passwords."),
    (1332, "No account names were matched to security identifiers."),
    (1336, "The access control list is not built correctly."),
    (1337, "The security identifier is not built correctly."),
    (1338, "The security descriptor is not built correctly."),
    (1344, "There is no more room for security information."),
    (1346, "No impersonation level was given, or the one given is not valid."),
    (1400, "The window handle is not a valid one."),
    (1401, "The menu handle is not a valid one."),
    (1402, "The cursor handle is not a valid one."),
    (1404, "The hook handle is not a valid one."),
    (1407, "The window class was not found."),
    (1409, "The hot key is already taken."),
    (1410, "The class is already there."),
    (1411, "There is no such class."),
    (1412, "The class still has windows open."),
    (1413, "The index is not a valid one."),
    (1418, "The thread does not have the clipboard open."),
    (1419, "The hot key has not been registered."),
    (1421, "No control has that identifier."),
    (1425, "The device context handle is not a valid one."),
    (1426, "The kind of hook is not a valid one."),
    (1427, "The hook procedure is not a valid one."),
    (1428, "A hook for every thread needs the handle of the module it is in."),
    (1429, "This kind of hook can only be set for every thread."),
    (1438, "The style of message box is not a valid one."),
    (1439, "The system-wide parameter is not a valid one."),
    (1444, "The thread identifier is not a valid one."),
    (1450, "The system has too little of something it needs to finish this."),
    (1455, "The paging file is too small for this."),
    (1456, "The menu item was not found."),
    (1460, "The time allowed ran out before it finished."),
    (1550, "The task name is not a valid one."),
    (1551, "The task index is not a valid one."),
    (1552, "The thread is already in a task."),
    (1630, "The type of data is not supported."),
    (1656, "The object given is not the one expected."),
    (1784, "The buffer given cannot be used for this."),
    (1801, "The printer name is not a valid one."),
    (1804, "The kind of access control entry is not known."),
    (1812, "The file has no resources in it."),
    (1813, "The file has no resource of that type."),
    (1814, "The file has no resource of that name."),
    (1815, "The file has no resource in that language."),
    (1816, "The quota is too small for this."),
    (2000, "The pixel format is not a valid one."),
    (2016, "The colour profile was not found."),
    (4200, "The WMI provider does not know that GUID."),
    (4306, "The library, drive or pool of media is empty."),
    (4390, "The file or directory is not a reparse point."),
    (10004, "A blocking socket call was interrupted."),
    (10009, "The file handle is not a valid one."),
    (10013, "The socket may not be used in that way."),
    (10014, "A pointer given to a socket call does not point to memory it can use."),
    (10022, "An argument to a socket call is not valid."),
    (10024, "Too many sockets are open."),
    (10035, "The socket call would have to wait, and the socket is set not to."),
    (10036, "A blocking socket call is already under way."),
    (10037, "The operation is already under way on this socket."),
    (10038, "That is not a socket."),
    (10039, "The call needs an address to send to and has none."),
    (10040, "The message is larger than the buffer or than the network allows."),
    (10041, "The protocol is the wrong kind for this socket."),
    (10042, "The protocol does not know that option."),
    (10043, "The protocol is not supported."),
    (10044, "That kind of socket is not supported in this address family."),
    (10045, "The socket does not support that operation."),
    (10046, "The protocol family is not supported."),
    (10047, "The address is of a family the protocol does not use."),
    (10048, "The address is already in use."),
    (10049, "The address cannot be used here."),
    (10050, "The network is down."),
    (10051, "The network cannot be reached."),
    (10052, "The connection was dropped when the network reset."),
    (10053, "The connection was ended by this machine."),
    (10054, "The connection was reset by the other side."),
    (10055, "There is no buffer space left for the socket."),
    (10056, "The socket is already connected."),
    (10057, "The socket is not connected."),
    (10058, "The socket has been shut down in that direction."),
    (10060, "The other side did not answer in time."),
    (10061, "The other side refused the connection."),
    (10064, "The host is down."),
    (10065, "The host cannot be reached."),
    (10091, "The network subsystem is not ready."),
    (10092, "The version of Winsock asked for is not supported."),
    (10093, "Winsock has not been started with WSAStartup."),
    (10101, "The other side has begun to close the connection."),
    (10108, "There is no such service."),
    (10109, "The class was not found."),
    (10110, "There are no more results."),
    (11001, "No host of that name is known."),
    (11002, "The name could not be looked up just now; a later try may work."),
    (11003, "The name lookup failed in a way that trying again will not mend."),
    (11004, "The name is known, but has no record of the kind asked for."),
    (15100, "There is no file of message text for that language."),
];
