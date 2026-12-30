//! The timer's exports: each is kernel32's function, as on Windows, where
//! winmm forwards them to the API set kernel32 hosts. dlltest calls them
//! through here and apitest through kernel32.

fn main() {
    for name in ["timeGetTime", "timeGetSystemTime", "timeGetDevCaps", "timeBeginPeriod", "timeEndPeriod"] {
        println!("cargo:rustc-cdylib-link-arg=/EXPORT:{name}=KERNEL32.{name}");
    }
    println!("cargo:rerun-if-changed=build.rs");
}
