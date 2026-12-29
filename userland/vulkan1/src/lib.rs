//! `vulkan-1.dll`: the name a Vulkan program loads. Every function is
//! WINEVULKAN.DLL's, Muninn's driver (userland/vulkan), forwarded.
//!
//! On Windows this name is Khronos' loader, which looks for drivers and
//! calls them. A program may bring its own copy, as Chromium does, and one
//! beside the program is found first. That is why the driver has a name of
//! its own: DXVK, which is `dxgi.dll` here, has to reach the driver and
//! not a program's loader, because that loader asks `dxgi.dll` which cards
//! there are, while `dxgi.dll` waits for it with its lock held.
//! `winevulkan.dll` is the name DXVK asks for first, for this same reason
//! under Wine.

#![no_std]

#[path = "../../common/bare.rs"]
mod bare;
