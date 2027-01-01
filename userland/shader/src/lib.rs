//! Muninn's shader compiler: SPIR-V in, SM86 out.
//!
//! The Vulkan driver hands it a module's SPIR-V and gets back what the
//! card runs: a 128-byte program header and the machine code after it.
//! Built in layers, each checked against what NVK's compiler (NAK)
//! produced for the same SPIR-V on this card - the capture in
//! `tools/tridump/capture-2026-12-21/`:
//!
//! - `encode`: instructions to their 128 bits, and `sph`: the header.
//!   Proven first, by encoding NAK's own final assembly and comparing
//!   word for word.
//! - then the front end (SPIR-V), our own IR, lowering, register
//!   allocation and scheduling, proven end to end against the same
//!   oracles.

#![no_std]

extern crate alloc;

pub mod clock;
pub mod compile;
pub mod encode;
pub mod sph;
pub mod spirv;

pub use compile::{
    compile, compile_options, compile_specialized, compile_with, pass_samples, pressure, allocation_checked, relief_agrees, Agreed, read_shared_record, sample_location,
    shading_passes, shared_limit, Bindings, Compiled,
    ComputeInfo, Kind, Options, SharedRecord, NUM_WORKGROUPS_AT, SHARED_CHECK_AT, SHARED_CHECK_BYTES, SHARED_GRANULE,
    SHARED_RECORD_MAGIC, SHARED_RECORD_WORDS, BAR_BIT80_SPEC_ID, NO_RELIEF_SPEC_ID, REGISTERS_SPEC_ID, SHARED_PLAIN_SPEC_ID, NO_SHARED_CHECK_SPEC_ID,
};
