//! The parts of a path, as text: nothing here looks at a disk.

#[link(name = "kernel32")]
unsafe extern "system" {
    fn CompareStringOrdinal(a: *const u16, a_length: i32, b: *const u16, b_length: i32, ignore_case: i32) -> i32;
}

const BACKSLASH: u16 = b'\\' as u16;
const SLASH: u16 = b'/' as u16;
const COLON: u16 = b':' as u16;
const DOT: u16 = b'.' as u16;
const SPACE: u16 = b' ' as u16;
const STAR: u16 = b'*' as u16;
const ANY: u16 = b'?' as u16;

/// A NUL-terminated string, without the NUL.
unsafe fn text<'a>(at: *const u16) -> &'a [u16] {
    unsafe {
        let mut n = 0;
        while at.add(n).read_volatile() != 0 {
            n += 1;
        }
        core::slice::from_raw_parts(at, n)
    }
}

/// Where the extension is: at the last dot with neither a backslash nor a
/// space after it - a name with one there has no extension - or at the
/// end.
fn extension(path: &[u16]) -> usize {
    let tail = path.iter().rposition(|&c| c == BACKSLASH || c == SPACE).map_or(0, |n| n + 1);
    path[tail..].iter().rposition(|&c| c == DOT).map_or(path.len(), |n| tail + n)
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn PathFindExtensionW(path: *const u16) -> *const u16 {
    if path.is_null() {
        return path;
    }
    unsafe { path.add(extension(text(path))) }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn PathRemoveExtensionW(path: *mut u16) {
    if !path.is_null() {
        unsafe {
            let text = text(path);
            let at = extension(text);
            if at != text.len() {
                path.add(at).write(0);
            }
        }
    }
}

/// The last part of the path that is not empty, with whatever slashes end
/// it: of `C:\a\b\`, `b\`. A colon starts one too, as in `C:b` - but not
/// two of them, which are a file's stream and its type.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn PathFindFileNameW(path: *const u16) -> *const u16 {
    if path.is_null() {
        return path;
    }
    let text = unsafe { text(path) };
    let slash = |c: u16| c == BACKSLASH || c == SLASH;
    let (mut start, mut colon, mut colons) = (0, 0, 0);
    for i in 0..text.len() {
        let last = text.get(i + 1).is_none_or(|&next| slash(next));
        if slash(text[i]) {
            colons = 0;
            if !last {
                start = i + 1;
            }
        } else if text[i] == COLON {
            colons += 1;
            if colons == 1 {
                colon = if last { start } else { i + 1 };
            }
        }
        // The end of this part.
        if last && colons == 1 {
            start = colon;
        }
    }
    unsafe { path.add(start) }
}

fn same(a: u16, b: u16) -> bool {
    const CSTR_EQUAL: i32 = 2;
    a == b || unsafe { CompareStringOrdinal(&a, 1, &b, 1, 1) } == CSTR_EQUAL
}

/// Whether `name` is what `pattern` describes. `?` is one character, or
/// none at the end; `*` is any number; `*.*` is everything, dot or not.
///
/// A `*` is tried with as little as will do and given more when what
/// follows it does not fit, and only the last one is: whatever an earlier
/// one could take, the last can. So a name takes at most its length times
/// the pattern's, whatever the pattern.
fn fits(name: &[u16], pattern: &[u16]) -> bool {
    let done = |rest: &[u16]| matches!(rest, [] | [STAR] | [ANY] | [STAR, DOT, STAR]);
    let (mut n, mut p) = (0, 0);
    let mut star = None;
    loop {
        let rest = &pattern[p..];
        if matches!(rest, [STAR] | [STAR, DOT, STAR]) || n == name.len() && done(rest) {
            return true;
        }
        if n < name.len() {
            match rest.first() {
                Some(&STAR) => {
                    // Spaces after one are passed over, like those a
                    // pattern starts with.
                    p += 1 + rest[1..].iter().take_while(|&&c| c == SPACE).count();
                    star = Some((n, p));
                    continue;
                }
                Some(&c) if c == ANY || same(c, name[n]) => {
                    n += 1;
                    p += 1;
                    continue;
                }
                _ => (),
            }
        }
        match star {
            Some((from, after)) if from + 1 < name.len() => {
                star = Some((from + 1, after));
                (n, p) = (from + 1, after);
            }
            _ => return false,
        }
    }
}

/// Whether a file's name fits any of the patterns, which have `;` between
/// them. No pattern at all fits everything.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn PathMatchSpecW(name: *const u16, patterns: *const u16) -> i32 {
    if name.is_null() || patterns.is_null() {
        return 0;
    }
    let (name, patterns) = unsafe { (text(name), text(patterns)) };
    let mut each = patterns.split(|&c| c == b';' as u16).map(|p| {
        let spaces = p.iter().take_while(|&&c| c == SPACE).count();
        &p[spaces..]
    });
    (patterns.is_empty() || each.any(|pattern| fits(name, pattern))) as i32
}
