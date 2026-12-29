//! What the calls here refuse with, beyond COM's own (`com.rs`).

const fn audio(n: u32) -> i32 {
    (0x8889_0000 | n) as i32
}

pub const NOT_INITIALIZED: i32 = audio(0x01);
pub const ALREADY_INITIALIZED: i32 = audio(0x02);
pub const WRONG_ENDPOINT_TYPE: i32 = audio(0x03);
pub const DEVICE_INVALIDATED: i32 = audio(0x04);
pub const NOT_STOPPED: i32 = audio(0x05);
pub const BUFFER_TOO_LARGE: i32 = audio(0x06);
pub const OUT_OF_ORDER: i32 = audio(0x07);
pub const UNSUPPORTED_FORMAT: i32 = audio(0x08);
pub const INVALID_SIZE: i32 = audio(0x09);
pub const BUFFER_OPERATION_PENDING: i32 = audio(0x0B);
pub const EXCLUSIVE_MODE_NOT_ALLOWED: i32 = audio(0x0E);
pub const ENDPOINT_CREATE_FAILED: i32 = audio(0x0F);
pub const EVENTHANDLE_NOT_EXPECTED: i32 = audio(0x11);
pub const EVENTHANDLE_NOT_SET: i32 = audio(0x14);
pub const INVALID_STREAM_FLAG: i32 = audio(0x21);
pub const ENDPOINT_OFFLOAD_NOT_CAPABLE: i32 = audio(0x22);
pub const OFFLOAD_MODE_ONLY: i32 = audio(0x24);

pub const E_UNEXPECTED: i32 = 0x8000_FFFFu32 as i32;
/// HRESULT_FROM_WIN32 of ERROR_ACCESS_DENIED, ERROR_INVALID_HANDLE and
/// ERROR_NOT_FOUND.
pub const E_ACCESSDENIED: i32 = 0x8007_0005u32 as i32;
pub const E_HANDLE: i32 = 0x8007_0006u32 as i32;
pub const E_NOTFOUND: i32 = 0x8007_0490u32 as i32;
/// Of RPC_X_NULL_REF_POINTER: these calls go to another process on
/// Windows, and it is the marshalling that finds the null.
pub const E_NULL_REF: i32 = 0x8007_06F4u32 as i32;
