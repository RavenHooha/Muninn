//! Pins xinput1_4's exports to the numbers Windows gives them, read off
//! the export table of `C:\Windows\System32\xinput1_4.dll` on Windows 11
//! (build 26300). XInput's numbers are part of what a program links
//! against: the guide-button and extended-state calls have no names at
//! all, only these numbers.

const NAMED: &[(&str, u16)] = &[
    ("DllMain", 1),
    ("XInputGetState", 2),
    ("XInputSetState", 3),
    ("XInputGetCapabilities", 4),
    ("XInputEnable", 5),
    ("XInputGetBatteryInformation", 7),
    ("XInputGetKeystroke", 8),
    ("XInputGetAudioDeviceIds", 10),
];

const NUMBERED: &[(&str, u16)] = &[
    ("XInputGetStateEx", 100),
    ("XInputWaitForGuideButton", 101),
    ("XInputCancelGuideButtonWait", 102),
    ("XInputPowerOffController", 103),
    ("XInputGetBaseBusInformation", 104),
    ("XInputGetCapabilitiesEx", 108),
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
