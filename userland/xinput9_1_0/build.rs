//! Pins xinput9_1_0's exports to the numbers Windows gives them, read off
//! the export table of `C:\Windows\System32\xinput9_1_0.dll` on Windows
//! 11 (build 26300). This one numbers alphabetically, so the numbers
//! differ from the other two XInput libraries' for the same calls.

const NAMED: &[(&str, u16)] = &[
    ("DllMain", 1),
    ("XInputGetCapabilities", 2),
    ("XInputGetDSoundAudioDeviceGuids", 3),
    ("XInputGetState", 4),
    ("XInputSetState", 5),
];

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    for (name, ordinal) in NAMED {
        println!("cargo:rustc-cdylib-link-arg=/EXPORT:{name},@{ordinal}");
    }
}
