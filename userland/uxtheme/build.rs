//! Gives `DrawThemeBackgroundEx` the number programs import it by. It has
//! had 47 since Windows XP; the rest are imported by name.

fn main() {
    println!("cargo:rustc-cdylib-link-arg=/EXPORT:DrawThemeBackgroundEx,@47");
}
