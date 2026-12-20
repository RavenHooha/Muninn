//! The two compiled shaders the triangle runs - or the empty slots
//! where they will sit.
//!
//! The bytes come from a one-time capture on the same GA106 through
//! NVK (`tools/tridump/`): each blob is the 128-byte shader program
//! header followed by the SM86 code, exactly as the hardware reads it,
//! uploaded 128-byte-aligned and pointed at by
//! `SET_PIPELINE_PROGRAM_ADDRESS` - which names the *header*, not the
//! code.
//!
//! Until the capture lands, `READY` is false and the draw never
//! submits: a pipeline pointed at zeroed memory is a hang with no
//! diagnostic, and the clear's results are too good to gamble on one.
//! The register counts and prefetch sizes come from the same capture
//! (`num_gprs` in the dump; prefetch is `min(ceil(size/256), 127)`).

/// Flip when the arrays below hold the capture.
pub const READY: bool = false;

/// The passthrough vertex shader: header then code.
pub static VERTEX: &[u8] = &[];
/// `num_gprs` for it, from the capture.
pub const VERTEX_REGISTERS: u32 = 0;

/// The solid-colour fragment shader: header then code.
pub static FRAGMENT: &[u8] = &[];
pub const FRAGMENT_REGISTERS: u32 = 0;

/// `SET_PIPELINE_PROGRAM_PREFETCH` for a blob of this size.
pub fn prefetch(bytes: usize) -> u32 {
    (bytes.div_ceil(256) as u32).min(127)
}
