//! Pins the functions programs import from shell32 by number, and moves
//! the rest out of the way of its numbers.
//!
//! `#2` is SHChangeNotifyRegister, `#4` SHChangeNotifyDeregister, `#155`
//! ILFree, `#190` ILCreateFromPathW and `#680` IsUserAnAdmin: older as
//! numbers than as names, and Chromium imports them by number still. Checked against `C:\Windows\System32\shell32.dll` on Windows 11
//! (build 26300). Every other export is found here by reading the
//! sources, and numbered past Windows' last, so that a number this
//! library has not got binds to nothing.

use std::fs;

const PINNED: &[(&str, u16)] = &[
    ("SHChangeNotifyRegister", 2), ("SHChangeNotifyDeregister", 4), ("ILFree", 155), ("ILCreateFromPathW", 190),
    ("IsUserAnAdmin", 680),
];

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=src");
    let mut names = vec!["DllMain".to_string()];
    let mut files: Vec<_> = fs::read_dir("src").expect("src").flatten().map(|f| f.path()).collect();
    files.sort();
    for file in files {
        let text = fs::read_to_string(&file).expect("a source file");
        let mut exported = false;
        for line in text.lines() {
            let line = line.trim();
            if line.starts_with("#[unsafe(no_mangle)]") {
                exported = true;
            } else if exported && line.starts_with("pub ") {
                exported = false;
                if let Some(after) = line.split(" fn ").nth(1) {
                    let name: String = after.chars().take_while(|c| c.is_alphanumeric() || *c == '_').collect();
                    names.push(name);
                }
            } else if exported && !line.starts_with("#[") && !line.starts_with("//") {
                exported = false;
            }
        }
    }
    let mut next = 2000;
    for name in names {
        let number = PINNED.iter().find(|(pinned, _)| *pinned == name).map(|(_, n)| *n).unwrap_or_else(|| {
            next += 1;
            next
        });
        println!("cargo:rustc-cdylib-link-arg=/EXPORT:{name},@{number}");
    }
}
