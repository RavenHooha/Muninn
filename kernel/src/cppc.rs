//! How fast a core may run, asked of the processor itself: Collaborative
//! Processor Performance Control, which lies between boost and no boost.
//!
//! AMD's PPR for family 19h (MSRC001_02B0, 02B1, 02B3): a core says what it
//! can do on a scale of its own, where `nominal` is the clock it is sold
//! with; once this is turned on, which lasts until the next reset, it keeps
//! within what is asked. CPUID 8000_0008 EBX bit 27 says it is there.
//!
//! Plain arithmetic, tested by tools/amlcheck; `boost.rs` does the asking.

pub const CAPABILITY: u32 = 0xC001_02B0;
pub const ENABLE: u32 = 0xC001_02B1;
pub const REQUEST: u32 = 0xC001_02B3;

/// What one core can do, on its own scale.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Scale {
    pub highest: u8,
    pub nominal: u8,
    pub lowest: u8,
}

impl Scale {
    /// None when it says nothing that can be used.
    pub fn read(capability: u64) -> Option<Scale> {
        let b = capability.to_le_bytes();
        let s = Scale { highest: b[3], nominal: b[2], lowest: b[0] };
        (s.lowest != 0 && s.lowest <= s.nominal && s.nominal <= s.highest).then_some(s)
    }

    /// The step nearest below `mhz`, for a core sold with `base` MHz; never
    /// under what it is sold with, nor over what it can do.
    pub fn step(&self, mhz: u32, base: u32) -> u8 {
        let step = mhz as u64 * self.nominal as u64 / base.max(1) as u64;
        step.clamp(self.nominal as u64, self.highest as u64) as u8
    }

    /// What a step is in MHz, by the same rule.
    pub fn mhz(&self, step: u8, base: u32) -> u32 {
        (step as u64 * base as u64 / self.nominal as u64) as u32
    }
}

/// The request that holds a busy core at `step`: no less, no more, and no
/// saving. An idle one halts, whatever this says.
pub fn hold_at(step: u8) -> u64 {
    step as u64 | (step as u64) << 8
}
