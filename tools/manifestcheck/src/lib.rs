//! What a program's manifest says of libraries of its own
//! (`kernel/src/manifest.rs`), tested on this computer: where the
//! manifest is in a tree of resources, which assemblies a program says
//! it depends on, and which files an assembly lists - held to Google
//! Chrome's own two manifests as they are written, since that is the
//! program that would not start without them being read.
//!
//! The tests are in the kernel's file, beside what they test.

extern crate alloc;

#[path = "../../../kernel/src/manifest.rs"]
pub mod manifest;
