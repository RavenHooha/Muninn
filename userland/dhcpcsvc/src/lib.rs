//! `dhcpcsvc.dll`: the DHCP client's API.
//!
//! Muninn's DHCP client is in the kernel and asks for what the network
//! needs. There is no way for a program to have it ask a server for more
//! options, which is all `DhcpRequestParams` is for (Chromium looks for
//! option 252, where a network says its proxy settings are). So that is
//! refused, and a program goes on without the option, as it does on a
//! network whose server has none.
//!
//! `DhcpCApiInitialize` only tells the version of this interface, and
//! that is 2, as on every Windows since Vista.

#![no_std]
#![allow(non_snake_case)]

#[path = "../../common/bare.rs"]
mod bare;

use core::ffi::c_void;

const ERROR_SUCCESS: u32 = 0;
const ERROR_NOT_SUPPORTED: u32 = 50;

#[unsafe(no_mangle)]
pub unsafe extern "system" fn DhcpCApiInitialize(version: *mut u32) -> u32 {
    if !version.is_null() {
        unsafe { version.write_unaligned(2) };
    }
    ERROR_SUCCESS
}

#[unsafe(no_mangle)]
pub extern "system" fn DhcpCApiCleanup() {}

/// DHCPCAPI_PARAMS_ARRAY: a count of options and where they are.
#[repr(C)]
pub struct Options {
    count: u32,
    at: *mut c_void,
}

#[unsafe(no_mangle)]
pub extern "system" fn DhcpRequestParams(
    _flags: u32, _reserved: *mut c_void, _adapter: *const u16, _class: *const c_void, _send: Options,
    _received: Options, _buffer: *mut u8, _size: *mut u32, _request: *const u16,
) -> u32 {
    ERROR_NOT_SUPPORTED
}
