//! Decisions with no card in them, kept apart so the build machine can
//! test them (nvpush's tests/vulkan_plan.rs compiles this file): where in
//! the 3D pipe a release for a stage mask waits, and how a submission
//! with fetched segments is laid into pushbuffer slots and kernel calls.

use alloc::vec::Vec;
use ash::vk;

/// PIPELINE_LOCATION values (clc797.h; nvpush's `report::location`,
/// repeated so this file stands alone).
pub mod at {
    pub const NONE: u32 = 0x0;
    pub const DATA_ASSEMBLER: u32 = 0x1;
    pub const VERTEX_SHADER: u32 = 0x2;
    pub const STREAMING_OUTPUT: u32 = 0x5;
    pub const GEOMETRY_SHADER: u32 = 0x6;
    pub const ZCULL: u32 = 0x7;
    pub const TESSELATION_INIT_SHADER: u32 = 0x8;
    pub const TESSELATION_SHADER: u32 = 0x9;
    pub const PIXEL_SHADER: u32 = 0xa;
    pub const DEPTH_TEST: u32 = 0xc;
    pub const ALL: u32 = 0xf;
}

/// The pipeline location a 3D-engine release waits for, from the stages
/// whose work must be done first: NVK's
/// vk_stage_flags_to_nv9097_pipeline_location, in its order - the
/// furthest stage named wins, and anything that ends at the end of the
/// pipe (colour output, transfers, all graphics or commands) waits for
/// ALL of it. Compute's stage maps to NONE here: grids are on another
/// subchannel and are waited for apart (`compute_first`).
pub fn location(stages: vk::PipelineStageFlags2) -> u32 {
    use vk::PipelineStageFlags2 as S;
    let all = S::COLOR_ATTACHMENT_OUTPUT | S::ALL_TRANSFER | S::BOTTOM_OF_PIPE | S::ALL_GRAPHICS | S::ALL_COMMANDS
        | S::COPY | S::RESOLVE | S::BLIT | S::CLEAR;
    if stages.intersects(all) {
        at::ALL
    } else if stages.contains(S::LATE_FRAGMENT_TESTS) {
        at::DEPTH_TEST
    } else if stages.contains(S::FRAGMENT_SHADER) {
        at::PIXEL_SHADER
    } else if stages.contains(S::EARLY_FRAGMENT_TESTS) {
        at::ZCULL
    } else if stages.contains(S::TRANSFORM_FEEDBACK_EXT) {
        at::STREAMING_OUTPUT
    } else if stages.intersects(S::GEOMETRY_SHADER | S::PRE_RASTERIZATION_SHADERS) {
        at::GEOMETRY_SHADER
    } else if stages.contains(S::TESSELLATION_EVALUATION_SHADER) {
        at::TESSELATION_SHADER
    } else if stages.contains(S::TESSELLATION_CONTROL_SHADER) {
        at::TESSELATION_INIT_SHADER
    } else if stages.contains(S::VERTEX_SHADER) {
        at::VERTEX_SHADER
    } else if stages.intersects(S::VERTEX_INPUT | S::INDEX_INPUT | S::VERTEX_ATTRIBUTE_INPUT) {
        at::DATA_ASSEMBLER
    } else {
        at::NONE
    }
}

/// Whether grids on the compute subchannel must have finished before a
/// release for `stages` (the 3D engine's release knows its own pipe
/// only): compute's stage, or a stage that means everything.
pub fn compute_first(stages: vk::PipelineStageFlags2) -> bool {
    use vk::PipelineStageFlags2 as S;
    stages.intersects(S::COMPUTE_SHADER | S::ALL_COMMANDS | S::BOTTOM_OF_PIPE)
}

/// What a submission is made of, for planning: so many words the driver
/// copies, or a segment of card memory fetched as it stands.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Part {
    Words(u64),
    Fetch(u64, u32),
}

/// One step of laying a submission out.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Step {
    /// Start filling the next pushbuffer slot (waiting for its fence).
    Slot,
    /// Copy part `n`'s words into the slot at this word.
    Write(usize, u64),
    /// A segment of the slot being filled: from word, so many words.
    Segment(u64, u64),
    /// A fetched segment, with SYNC_WAIT.
    Fetch(u64, u32),
    /// Hand the segments so far to the kernel as one submission; the
    /// slot being filled takes its fence.
    Send,
}

/// The steps for `parts`: words packed into slots of `room` words, a
/// part never cut; each run of words between fetches a segment; a send
/// whenever `max` segments are waiting, when a slot is left, and at the
/// end. None when a part is larger than a slot.
pub fn plan(parts: &[Part], room: u64, max: usize) -> Option<Vec<Step>> {
    let mut steps = Vec::new();
    let mut in_slot = false;
    let (mut used, mut run) = (0u64, 0u64);
    let mut waiting = 0usize;
    for (n, part) in parts.iter().enumerate() {
        match *part {
            Part::Words(w) => {
                if w > room {
                    return None;
                }
                if w == 0 {
                    continue;
                }
                if !in_slot || used + w > room {
                    if in_slot && used > run {
                        steps.push(Step::Segment(run, used - run));
                        waiting += 1;
                    }
                    if waiting > 0 {
                        steps.push(Step::Send);
                        waiting = 0;
                    }
                    steps.push(Step::Slot);
                    in_slot = true;
                    used = 0;
                    run = 0;
                }
                steps.push(Step::Write(n, used));
                used += w;
            }
            Part::Fetch(gpu, words) => {
                if in_slot && used > run {
                    steps.push(Step::Segment(run, used - run));
                    waiting += 1;
                    if waiting >= max {
                        steps.push(Step::Send);
                        waiting = 0;
                    }
                }
                run = used;
                steps.push(Step::Fetch(gpu, words));
                waiting += 1;
                if waiting >= max {
                    steps.push(Step::Send);
                    waiting = 0;
                }
            }
        }
    }
    if in_slot && used > run {
        steps.push(Step::Segment(run, used - run));
        waiting += 1;
    }
    if waiting > 0 {
        steps.push(Step::Send);
    }
    Some(steps)
}
