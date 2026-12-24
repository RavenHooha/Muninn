//! The Vulkan driver's format table (userland/vulkan/src/format.rs),
//! compiled here against nvpush and ash so its tests run on the build
//! machine: the driver is a no_std DLL with no test harness of its own.

extern crate alloc;

#[path = "../../vulkan/src/format.rs"]
#[allow(dead_code)]
mod format;
