//! The exports: each is another library's function, as many of Windows'
//! own libraries' are. dlltest asks for each.

fn main() {
    for forward in [
        "ForwardedTick=KERNEL32.GetTickCount64",
        "ForwardedTwice=FORWARDS.ForwardedTick",
        "ForwardedNumber=OLEAUT32.#2",
        // In a library that nothing else of dlltest's loads.
        "ForwardedLate=WINUSB.WinUsb_Free",
        "ForwardedNowhere=KERNEL32.NoSuchFunction",
    ] {
        println!("cargo:rustc-cdylib-link-arg=/EXPORT:{forward}");
    }
    println!("cargo:rerun-if-changed=build.rs");
}
