//! Pins xinput1_3's exports to the numbers Windows gives them, read off
//! the export table of the `xinput1_3.dll` in `C:\Windows\System32` on Windows 11
//! (build 26300). XInput's numbers are part of what a program links
//! against: the guide-button and extended-state calls have no names at
//! all, only these numbers.

const NAMED: &[(&str, u16)] = &[
    ("DllMain", 1),
    ("XInputGetState", 2),
    ("XInputSetState", 3),
    ("XInputGetCapabilities", 4),
    ("XInputEnable", 5),
    ("XInputGetDSoundAudioDeviceGuids", 6),
    ("XInputGetBatteryInformation", 7),
    ("XInputGetKeystroke", 8),
];

const NUMBERED: &[(&str, u16)] = &[
    ("XInputGetStateEx", 100),
    ("XInputWaitForGuideButton", 101),
    ("XInputCancelGuideButtonWait", 102),
    ("XInputPowerOffController", 103),
];

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    for (name, ordinal) in NAMED {
        println!("cargo:rustc-cdylib-link-arg=/EXPORT:{name},@{ordinal}");
    }
    for (name, ordinal) in NUMBERED {
        println!("cargo:rustc-cdylib-link-arg=/EXPORT:{name},@{ordinal},NONAME");
    }
}
