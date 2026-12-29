//! `tbs.dll`: TPM Base Services, on a system that does not drive a TPM.
//!
//! `TBS_E_TPM_NOT_FOUND` is what Microsoft documents for a machine
//! without one, and every program that asks has a path for it. No context
//! can be made, so any handed in is not one.

#![no_std]
#![allow(non_snake_case)]

#[path = "../../common/bare.rs"]
mod bare;

use core::ffi::c_void;

const TBS_E_BAD_PARAMETER: u32 = 0x8028_4002;
const TBS_E_INVALID_CONTEXT: u32 = 0x8028_4003;
const TBS_E_TPM_NOT_FOUND: u32 = 0x8028_400F;

/// TPM_DEVICE_INFO: four numbers.
const DEVICE_INFO: u32 = 16;

#[unsafe(no_mangle)]
pub extern "system" fn Tbsi_GetDeviceInfo(size: u32, info: *mut c_void) -> u32 {
    if size != DEVICE_INFO || info.is_null() { TBS_E_BAD_PARAMETER } else { TBS_E_TPM_NOT_FOUND }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn Tbsi_Context_Create(parameters: *const c_void, out: *mut *mut c_void) -> u32 {
    if parameters.is_null() || out.is_null() {
        return TBS_E_BAD_PARAMETER;
    }
    unsafe { out.write_unaligned(core::ptr::null_mut()) };
    TBS_E_TPM_NOT_FOUND
}

#[unsafe(no_mangle)]
pub extern "system" fn Tbsip_Submit_Command(
    _context: *mut c_void, _locality: u32, _priority: u32, _command: *const u8, _command_size: u32,
    _result: *mut u8, _result_size: *mut u32,
) -> u32 {
    TBS_E_INVALID_CONTEXT
}
