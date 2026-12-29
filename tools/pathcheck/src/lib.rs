//! The Win32 path rules in `userland/kernel32/src/winpath.rs`, tested on
//! this computer.
//!
//! That file is built as it is, the way `fatcheck` builds the FAT
//! driver: kernel32 is a bare-metal image with no test harness of its
//! own, and a copy of the rules made for testing would drift from the
//! rules that run.
//!
//!     cargo test -p pathcheck

#[path = "../../../userland/kernel32/src/winpath.rs"]
#[allow(dead_code)]
pub mod winpath;
#[path = "../../../userland/kernel32/src/codepage.rs"]
#[allow(dead_code)]
pub mod codepage;
#[path = "../../../userland/kernel32/src/nlsdata.rs"]
pub mod nlsdata;

#[cfg(test)]
mod tests {
    use super::codepage::*;
    use super::winpath::*;

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().collect()
    }

    fn kernel(s: &str, rules: Rules) -> Result<String, u32> {
        let w = wide(s);
        let mut out = vec![0u8; room_for(w.len())];
        let n = to_kernel(&w, b"", rules, &mut out)?;
        Ok(String::from_utf8(out[..n].to_vec()).expect("UTF-8"))
    }

    fn open(s: &str) -> Result<String, u32> {
        kernel(s, OPEN)
    }

    #[test]
    fn rewriting() {
        assert_eq!(open("a.txt").unwrap(), "\\a.txt");
        assert_eq!(open("C:\\a\\b.txt").unwrap(), "\\a\\b.txt");
        assert_eq!(open("c:/a//b.txt").unwrap(), "\\a\\b.txt");
        assert_eq!(open("C:a.txt").unwrap(), "\\a.txt");
        assert_eq!(open("\\").unwrap(), "\\");
        assert_eq!(open("C:\\").unwrap(), "\\");
        assert_eq!(open(".\\a\\.\\b\\..\\c").unwrap(), "\\a\\c");
        assert_eq!(open("..\\..\\a").unwrap(), "\\a");
        assert_eq!(open("dir\\").unwrap(), "\\dir");
        // Trailing dots and spaces go, from every part, as Windows trims
        // them; a part that is nothing else goes entirely.
        assert_eq!(open("notes.txt.").unwrap(), "\\notes.txt");
        assert_eq!(open("dir. \\x  ").unwrap(), "\\dir\\x");
        assert_eq!(open("a\\...\\b").unwrap(), "\\a\\b");
        assert_eq!(open("Monsters and Memories_Data\\il2cpp_data\\Metadata\\global-metadata.dat").unwrap(),
                   "\\Monsters and Memories_Data\\il2cpp_data\\Metadata\\global-metadata.dat");
    }

    /// What Windows 11 made of each in `C:\\w\\d`, asked on 2026-12-29.
    #[test]
    fn from_a_directory() {
        let at = |s: &str| {
            let w = wide(s);
            let mut out = vec![0u8; room_for(w.len()) + 4];
            let n = to_kernel(&w, b"\\w\\d", OPEN, &mut out).unwrap();
            String::from_utf8(out[..n].to_vec()).unwrap()
        };
        for (name, is) in [
            ("x", "\\w\\d\\x"), ("C:x", "\\w\\d\\x"), ("C:", "\\w\\d"), ("c:.", "\\w\\d"),
            ("\\x", "\\x"), ("/x", "\\x"), ("C:\\x", "\\x"), (".", "\\w\\d"), ("..", "\\w"),
            (".\\sub\\..\\y", "\\w\\d\\y"), ("D:x", "\\x"), ("..\\..\\..\\z", "\\z"), ("x.", "\\w\\d\\x"),
            ("..\\..", "\\"), ("\\\\?\\C:\\x", "\\x"),
        ] {
            assert_eq!(at(name), is, "{name}");
        }
    }

    #[test]
    fn verbatim_paths_are_not_rewritten() {
        assert_eq!(open("\\\\?\\C:\\a\\b").unwrap(), "\\a\\b");
        assert_eq!(open("\\??\\C:\\a\\b").unwrap(), "\\a\\b");
        // Trailing dots stay, and the filesystem decides.
        assert_eq!(open("\\\\?\\C:\\a.").unwrap(), "\\a.");
        // `.`, `..` and `/` are names here, and invalid ones.
        assert_eq!(open("\\\\?\\C:\\a\\..\\b"), Err(ERROR_INVALID_NAME));
        assert_eq!(open("\\\\?\\C:\\a\\.\\b"), Err(ERROR_INVALID_NAME));
        assert_eq!(open("\\\\?\\C:\\a/b"), Err(ERROR_INVALID_NAME));
        assert_eq!(open("\\\\?\\UNC\\server\\share\\x"), Err(ERROR_BAD_NETPATH));
        assert_eq!(open("\\\\server\\share\\x"), Err(ERROR_BAD_NETPATH));
    }

    #[test]
    fn lengths() {
        let name255: String = "n".repeat(255);
        let name256: String = "n".repeat(256);
        // A name of 255 is fine and 256 is not, prefixed or not.
        assert!(kernel(&format!("\\\\?\\C:\\{name255}"), OPEN).is_ok());
        assert_eq!(kernel(&format!("\\\\?\\C:\\{name256}"), OPEN), Err(ERROR_INVALID_NAME));
        // Unprefixed, the whole path - drive and NUL included - stops at
        // MAX_PATH: "C:\" and 256 more is 259 characters and a NUL.
        let fits = format!("C:\\{}\\{}", "d".repeat(100), "f".repeat(155));
        assert_eq!(fits.len(), 259);
        assert!(open(&fits).is_ok());
        // Past it, Windows says the path is not there - what Windows 11
        // answered `userland/pathtest`, run on it.
        let over = format!("C:\\{}\\{}", "d".repeat(100), "f".repeat(156));
        assert_eq!(open(&over), Err(ERROR_PATH_NOT_FOUND));
        // Measured after rewriting: this is long as typed and short once
        // `..` has done its work.
        let back = format!("{}\\..\\x", "d".repeat(250));
        assert_eq!(open(&back).unwrap(), "\\x");
        // CreateDirectory keeps twelve characters of room, and that one
        // is "too long".
        let dir = format!("C:\\{}", "d".repeat(245));
        assert!(kernel(&dir, OPEN).is_ok());
        assert_eq!(kernel(&dir, MAKE_DIRECTORY), Err(ERROR_FILENAME_EXCED_RANGE));
        let fits = format!("C:\\{}", "d".repeat(244));
        assert!(kernel(&fits, MAKE_DIRECTORY).is_ok());
        // Prefixed, a path may be far longer than MAX_PATH ...
        let deep: String = (0..40).map(|i| format!("\\directory number {i:02} of forty")).collect();
        let long = format!("\\\\?\\C:{deep}\\{name255}");
        assert!(long.len() > 1000);
        assert!(open(&long).is_ok());
        // ... but not longer than a UNICODE_STRING can say.
        let parts: String = (0..200).map(|_| format!("\\{name255}")).collect();
        let too = format!("\\\\?\\C:{parts}");
        assert!(too.len() > LONGEST_PATH);
        assert_eq!(open(&too), Err(ERROR_FILENAME_EXCED_RANGE));
    }

    #[test]
    fn characters() {
        for bad in ["a<b", "a>b", "a|b", "a\"b", "dir\\a:b", "a*b", "a?b", "tab\tname"] {
            assert_eq!(open(bad), Err(ERROR_INVALID_NAME), "{bad:?}");
        }
        // At the front, a colon after one letter is a drive, as it is on
        // Windows: `a:b` is `b` in drive A's current directory.
        assert_eq!(open("a:b").unwrap(), "\\b");
        // Wildcards in the last part of a pattern, and only there.
        assert_eq!(kernel("dir\\*.txt", SEARCH).unwrap(), "\\dir\\*.txt");
        assert_eq!(kernel("d*r\\x", SEARCH), Err(ERROR_INVALID_NAME));
        // GetFullPathName rewrites and checks nothing.
        assert_eq!(kernel("a\\..\\b?c", REWRITE).unwrap(), "\\b?c");
        // Non-ASCII goes through as UTF-8, astral planes included.
        assert_eq!(open("Résumé de l'été\\Łódź ß 🐸.txt").unwrap(), "\\Résumé de l'été\\Łódź ß 🐸.txt");
        // A lone surrogate has no UTF-8, so it cannot be stored as itself.
        let mut lone = wide("x");
        lone.push(0xD800);
        let mut out = vec![0u8; room_for(lone.len())];
        assert_eq!(to_kernel(&lone, b"", OPEN, &mut out), Err(ERROR_INVALID_NAME));
    }

    #[test]
    fn room_is_enough_for_the_worst_case() {
        // Three bytes a unit, every unit, plus the separators.
        let worst: String = "\\".to_string() + &"€".repeat(255);
        let w = wide(&worst);
        let mut out = vec![0u8; room_for(w.len())];
        let n = to_kernel(&w, b"", OPEN, &mut out).unwrap();
        assert_eq!(n, 1 + 255 * 3);
        let short = wide("a");
        let mut out = vec![0u8; room_for(short.len())];
        assert_eq!(to_kernel(&short, b"", OPEN, &mut out).unwrap(), 2);
        let empty: [u16; 0] = [];
        let mut out = vec![0u8; room_for(0)];
        assert_eq!(to_kernel(&empty, b"", OPEN, &mut out).unwrap(), 1);
    }

    #[test]
    fn splitting() {
        assert_eq!(split_last(b"\\a\\b"), (&b"\\a"[..], &b"b"[..]));
        assert_eq!(split_last(b"\\b"), (&b"\\"[..], &b"b"[..]));
        assert_eq!(split_last(b"\\"), (&b"\\"[..], &b""[..]));
    }

    #[test]
    fn utf8_round_trip() {
        let s = "Ł é ß 🐸 \u{FFFD} z";
        let w = wide(s);
        let mut b = vec![0u8; w.len() * 3];
        let n = utf8_from_utf16(&w, &mut b).unwrap();
        assert_eq!(&b[..n], s.as_bytes());
        assert_eq!(utf16_len(&b[..n]), w.len());
        let mut back = vec![0u16; w.len()];
        assert_eq!(utf16_from_utf8(&b[..n], &mut back), w.len());
        assert_eq!(back, w);
        // Malformed bytes are U+FFFD, one each.
        let mut out = [0u16; 4];
        assert_eq!(utf16_from_utf8(&[0xC0, 0x80, b'a'], &mut out), 3);
        assert_eq!(out[..3], [0xFFFD, 0xFFFD, b'a' as u16]);
        // What was begun and not finished is one, and so is a pair of
        // bytes no character starts with.
        let n = |hex: &[u8]| utf16_from_utf8(hex, &mut [0; 8]);
        for (bytes, units) in [
            (&[0xE2, 0x82, b'a'][..], 2), (&[0xF0, 0x9F, 0x98], 1), (&[0xED, 0xA0, 0x80], 2),
            (&[0xE0, 0x9F, 0x80], 2), (&[0xF0, 0x8F, 0x80, 0x80], 3), (&[0xF4, 0x90, 0x80, 0x80], 3),
            (&[0xF5, 0x80, 0x80, 0x80], 4), (&[0xF0, 0x9F, 0xC2, 0xA9], 2), (&[0xED, 0x9F, 0x80], 1),
        ] {
            assert_eq!(n(bytes), units, "{bytes:x?}");
        }
    }

    #[test]
    fn code_pages() {
        assert_eq!(wide_from_ansi(b'A'), b'A' as u16);
        assert_eq!(wide_from_ansi(0xE9), 'é' as u16);
        assert_eq!(wide_from_ansi(0x80), '€' as u16);
        assert_eq!(ansi_from_wide('é' as u16), Some(0xE9));
        assert_eq!(ansi_from_wide('Ł' as u16), Some(b'L'));
        assert_eq!(ansi_from_wide('я' as u16), None);
        let oem = page(number(1)).unwrap();
        assert_eq!(oem.wide(0x82), 'é' as u16);
        assert_eq!(oem.byte('©' as u16), Fit::Best(b'c'));
        for p in super::nlsdata::PAGES {
            assert!(p.fit.is_sorted(), "{}", p.number);
            for b in 0..=255u8 {
                // Latin-1 with the top bit lost has every byte twice.
                if p.number != 20127 || b < 0x80 {
                    assert_eq!(p.byte(p.wide(b)), Fit::Exact(b), "{} {b:#x}", p.number);
                }
            }
        }
    }

    #[test]
    fn letters() {
        let up = |c: char| char::from_u32(upper(c as u16) as u32).unwrap();
        let low = |c: char| char::from_u32(lower(c as u16) as u32).unwrap();
        for (a, b) in [('a', 'A'), ('é', 'É'), ('ÿ', 'Ÿ'), ('α', 'Α'), ('ё', 'Ё'), ('ł', 'Ł'), ('ա', 'Ա')] {
            assert_eq!((up(a), low(b), up(b), low(a)), (b, a, b, a));
        }
        for c in ['ß', '÷', '×', 'µ', 'ı', '中', '1', '@', '[', '`', '{'] {
            assert_eq!((up(c), low(c)), (c, c));
        }
    }

    #[test]
    fn patterns() {
        let m = |p: &str, n: &str| matches(&wide(p), &wide(n));
        assert!(m("*", "anything"));
        assert!(m("*.*", "no dot"));
        assert!(m("*.txt", "notes.TXT"));
        assert!(!m("*.txt", "notes.txt.bak"));
        assert!(m("a?c", "abc"));
        assert!(!m("a?c", "ac"));
        assert!(m("*memories*", "Monsters and MEMORIES log"));
        assert!(m("Łódź*", "łÓDŹ file"));
        assert!(m("straße", "STRAßE"));
        assert!(!m("straße", "STRASSE"));
        assert!(m("exact name.dat", "Exact Name.DAT"));
        assert!(!m("exact name.dat", "exact name.da"));
        assert!(m("a*b*c", "aXXbYYc"));
        assert!(!m("a*b*c", "aXXbYY"));
    }

    #[test]
    fn same_paths() {
        assert!(same_path("\\Dir\\Łódź".as_bytes(), "\\DIR\\łÓDŹ".as_bytes()));
        assert!(!same_path(b"\\a", b"\\ab"));
    }
}
