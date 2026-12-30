//! Pins the two functions programs import from shlwapi by number, and
//! moves the rest out of the way of its numbers.
//!
//! `#12` is SHCreateMemStream, `#219` is QISearch and `#437` is IsOS: all
//! older as numbers than as names, and imported by number still.
//! Checked against `C:\Windows\System32\shlwapi.dll` on Windows 11 (build
//! 26300). The others are imported by name and numbered past Windows'
//! last (#931), so that a number this library has not got binds to
//! nothing.

const PINNED: &[(&str, u16)] = &[("SHCreateMemStream", 12), ("QISearch", 219), ("IsOS", 437)];
const BY_NAME: &[&str] = &[
    "DllMain", "PathCanonicalizeW", "PathFindExtensionW", "PathFindFileNameW", "PathMatchSpecW", "PathRemoveExtensionW",
    "SHDeleteKeyW",
];

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    let by_name = BY_NAME.iter().zip(2000..).map(|(name, number)| (*name, number));
    for (name, number) in PINNED.iter().copied().chain(by_name) {
        println!("cargo:rustc-cdylib-link-arg=/EXPORT:{name},@{number}");
    }
}
