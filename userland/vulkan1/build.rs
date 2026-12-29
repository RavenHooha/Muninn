//! Exports every function of the driver's, each as the driver's own.
//!
//! The list is read from the driver's source, so that a function added
//! there is here as well.

use std::collections::BTreeSet;
use std::path::Path;

fn main() {
    let source = Path::new("../vulkan/src");
    println!("cargo:rerun-if-changed={}", source.display());
    println!("cargo:rerun-if-changed=build.rs");
    let mut names = BTreeSet::new();
    for file in std::fs::read_dir(source).expect("the driver's source") {
        let text = std::fs::read_to_string(file.unwrap().path()).unwrap();
        let mut exported = false;
        for line in text.lines() {
            let line = line.trim_start();
            if line.contains("no_mangle") {
                exported = true;
            } else if exported && line.contains(" fn ") {
                let name = line.split(" fn ").nth(1).unwrap();
                let end = name.find(|c: char| !c.is_ascii_alphanumeric()).unwrap_or(name.len());
                if name.starts_with("vk") {
                    names.insert(name[..end].to_string());
                }
                exported = false;
            }
        }
    }
    assert!(names.contains("vkGetInstanceProcAddr") && names.contains("vkQueuePresentKHR"),
            "the driver's exports were not found in its source");
    for name in names {
        println!("cargo:rustc-cdylib-link-arg=/EXPORT:{name}=WINEVULKAN.{name}");
    }
}
