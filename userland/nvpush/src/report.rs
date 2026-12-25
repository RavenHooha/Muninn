//! The 3D engine's reports: what VkEvent, query pools and timestamps are
//! made of, and the pushbuffer fragment an indirect draw is patched into.
//!
//! Every method, field and value below is `clc797.h`'s (NVIDIA, MIT),
//! checked against the header by name in the tests at the bottom; which
//! report goes where, and at which pipeline location, is NVK's choice
//! (`nvk_event.c`, `nvk_query_pool.c`, MIT), followed rather than
//! guessed.
//!
//! A report is four methods from `SET_REPORT_SEMAPHORE_A`: the address
//! (upper, lower), a payload, and D - what to do. D's OPERATION says
//! whether to RELEASE the payload (a semaphore) or REPORT_ONLY a counter;
//! PIPELINE_LOCATION says how far down the pipe the work before it must
//! have got first; STRUCTURE_SIZE is one word (just the payload) or four
//! (a 64-bit value and the 64-bit GPU timestamp after it).

use crate::gpfifo::{header, header_once, GR_SUBCHANNEL, SET_OBJECT};
use alloc::vec::Vec;

/// `NVC797_SET_REPORT_SEMAPHORE_A`: A (address 39:32), B (31:0), C
/// (payload), D follow.
pub const SET_REPORT_SEMAPHORE_A: u32 = 0x1b00;
/// `NVC797_FLUSH_PENDING_WRITES`: the SMs' outstanding stores out
/// before what follows - NVK sends it ahead of every event release and
/// timestamp.
pub const FLUSH_PENDING_WRITES: u32 = 0x1144;
/// `NVC797_CLEAR_REPORT_VALUE`: a counter back to zero, by TYPE (4:0).
pub const CLEAR_REPORT_VALUE: u32 = 0x1530;
/// `NVC797_SET_ZPASS_PIXEL_COUNT`: count samples that pass the depth
/// and stencil tests (ENABLE 0:0).
pub const SET_ZPASS_PIXEL_COUNT: u32 = 0x1514;
/// `NVC797_SET_STATISTICS_COUNTER`: which pipeline statistics count, a
/// bit each.
pub const SET_STATISTICS_COUNTER: u32 = 0x0d68;

/// D's OPERATION (1:0).
pub const OPERATION_RELEASE: u32 = 0;
pub const OPERATION_REPORT_ONLY: u32 = 2;
/// D's RELEASE (4:4) = AFTER_ALL_PRECEEDING_WRITES_COMPLETE (the
/// header's spelling); 0 is after the reads.
pub const RELEASE_AFTER_WRITES: u32 = 1 << 4;
/// D's FLUSH_DISABLE (2:2): NVK sets it on counter reports, which a
/// release behind them flushes.
pub const FLUSH_DISABLE: u32 = 1 << 2;
/// D's PIPELINE_LOCATION (15:12), REPORT (27:23), STRUCTURE_SIZE (28:28)
/// - ONE_WORD is 1, FOUR_WORDS 0.
pub const LOCATION_SHIFT: u32 = 12;
pub const REPORT_SHIFT: u32 = 23;
pub const STRUCTURE_ONE_WORD: u32 = 1 << 28;

/// PIPELINE_LOCATION values.
pub mod location {
    pub const NONE: u32 = 0x0;
    pub const DATA_ASSEMBLER: u32 = 0x1;
    pub const VERTEX_SHADER: u32 = 0x2;
    pub const VPC: u32 = 0x4;
    pub const STREAMING_OUTPUT: u32 = 0x5;
    pub const GEOMETRY_SHADER: u32 = 0x6;
    pub const ZCULL: u32 = 0x7;
    pub const TESSELATION_INIT_SHADER: u32 = 0x8;
    pub const TESSELATION_SHADER: u32 = 0x9;
    pub const PIXEL_SHADER: u32 = 0xa;
    pub const DEPTH_TEST: u32 = 0xc;
    pub const ALL: u32 = 0xf;
}

/// REPORT values (D 27:23).
pub mod report {
    pub const NONE: u32 = 0x00;
    pub const DA_VERTICES_GENERATED: u32 = 0x01;
    pub const DA_PRIMITIVES_GENERATED: u32 = 0x03;
    pub const VS_INVOCATIONS: u32 = 0x05;
    pub const GS_INVOCATIONS: u32 = 0x07;
    pub const GS_PRIMITIVES_GENERATED: u32 = 0x09;
    pub const CLIPPER_INVOCATIONS: u32 = 0x0f;
    pub const CLIPPER_PRIMITIVES_GENERATED: u32 = 0x11;
    pub const PS_INVOCATIONS: u32 = 0x13;
    pub const ZPASS_PIXEL_CNT64: u32 = 0x15;
    pub const TI_INVOCATIONS: u32 = 0x1b;
    pub const TS_INVOCATIONS: u32 = 0x1d;
}

/// CLEAR_REPORT_VALUE's TYPE values.
pub mod clear {
    pub const ZPASS_PIXEL_CNT: u32 = 0x01;
    pub const DA_VERTICES_GENERATED: u32 = 0x12;
    pub const DA_PRIMITIVES_GENERATED: u32 = 0x13;
    pub const VS_INVOCATIONS: u32 = 0x15;
    pub const TI_INVOCATIONS: u32 = 0x16;
    pub const TS_INVOCATIONS: u32 = 0x17;
    pub const GS_INVOCATIONS: u32 = 0x1a;
    pub const GS_PRIMITIVES_GENERATED: u32 = 0x1b;
    pub const CLIPPER_INVOCATIONS: u32 = 0x1c;
    pub const CLIPPER_PRIMITIVES_GENERATED: u32 = 0x1d;
    pub const PS_INVOCATIONS: u32 = 0x1e;
}

/// SET_STATISTICS_COUNTER's enables.
pub mod counter {
    pub const DA_VERTICES_GENERATED: u32 = 1 << 0;
    pub const DA_PRIMITIVES_GENERATED: u32 = 1 << 1;
    pub const VS_INVOCATIONS: u32 = 1 << 2;
    pub const GS_INVOCATIONS: u32 = 1 << 3;
    pub const GS_PRIMITIVES_GENERATED: u32 = 1 << 4;
    pub const CLIPPER_INVOCATIONS: u32 = 1 << 7;
    pub const CLIPPER_PRIMITIVES_GENERATED: u32 = 1 << 8;
    pub const PS_INVOCATIONS: u32 = 1 << 9;
    pub const TI_INVOCATIONS: u32 = 1 << 11;
    pub const TS_INVOCATIONS: u32 = 1 << 12;
}

/// One pipeline statistic as the hardware keeps it: the counter's
/// enable, its clear type, where in the pipe it is reported and which
/// report it is. In Vulkan's bit order (VkQueryPipelineStatisticFlagBits
/// 0 to 9), as NVK's nvk_3d_stat_queries; bit 10, compute invocations,
/// has no counter of the 3D engine's and is counted by the driver.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Statistic {
    pub enable: u32,
    pub clear: u32,
    pub location: u32,
    pub report: u32,
}

pub const STATISTICS: [Statistic; 10] = [
    Statistic { enable: counter::DA_VERTICES_GENERATED, clear: clear::DA_VERTICES_GENERATED,
                location: location::DATA_ASSEMBLER, report: report::DA_VERTICES_GENERATED },
    Statistic { enable: counter::DA_PRIMITIVES_GENERATED, clear: clear::DA_PRIMITIVES_GENERATED,
                location: location::DATA_ASSEMBLER, report: report::DA_PRIMITIVES_GENERATED },
    Statistic { enable: counter::VS_INVOCATIONS, clear: clear::VS_INVOCATIONS,
                location: location::VERTEX_SHADER, report: report::VS_INVOCATIONS },
    Statistic { enable: counter::GS_INVOCATIONS, clear: clear::GS_INVOCATIONS,
                location: location::GEOMETRY_SHADER, report: report::GS_INVOCATIONS },
    Statistic { enable: counter::GS_PRIMITIVES_GENERATED, clear: clear::GS_PRIMITIVES_GENERATED,
                location: location::GEOMETRY_SHADER, report: report::GS_PRIMITIVES_GENERATED },
    Statistic { enable: counter::CLIPPER_INVOCATIONS, clear: clear::CLIPPER_INVOCATIONS,
                location: location::VPC, report: report::CLIPPER_INVOCATIONS },
    Statistic { enable: counter::CLIPPER_PRIMITIVES_GENERATED, clear: clear::CLIPPER_PRIMITIVES_GENERATED,
                location: location::VPC, report: report::CLIPPER_PRIMITIVES_GENERATED },
    Statistic { enable: counter::PS_INVOCATIONS, clear: clear::PS_INVOCATIONS,
                location: location::PIXEL_SHADER, report: report::PS_INVOCATIONS },
    Statistic { enable: counter::TI_INVOCATIONS, clear: clear::TI_INVOCATIONS,
                location: location::TESSELATION_INIT_SHADER, report: report::TI_INVOCATIONS },
    Statistic { enable: counter::TS_INVOCATIONS, clear: clear::TS_INVOCATIONS,
                location: location::TESSELATION_SHADER, report: report::TS_INVOCATIONS },
];

/// A D word.
pub fn d(operation: u32, location: u32, report: u32, one_word: bool, after_writes: bool,
         flush_disable: bool) -> u32 {
    operation | (location << LOCATION_SHIFT) | (report << REPORT_SHIFT)
        | if one_word { STRUCTURE_ONE_WORD } else { 0 }
        | if after_writes { RELEASE_AFTER_WRITES } else { 0 }
        | if flush_disable { FLUSH_DISABLE } else { 0 }
}

/// The five words of one report: A to D, the address split upper (its
/// eight bits) and lower.
pub fn semaphore(va: u64, payload: u32, d: u32) -> [u32; 5] {
    [header(SET_REPORT_SEMAPHORE_A, 4, GR_SUBCHANNEL), ((va >> 32) & 0xff) as u32, va as u32, payload, d]
}

/// A one-word release of `payload` at `va` once the work before it has
/// got past `location` and its writes have landed - NVK's VkEvent set and
/// reset (`nvk_event_report_semaphore`): the SMs' pending stores flushed
/// first, then the release. On subchannel 0, named first.
pub fn release_at(class_engine: u32, va: u64, payload: u32, location: u32) -> [u32; 9] {
    let s = semaphore(va, payload, d(OPERATION_RELEASE, location, report::NONE, true, true, false));
    [header(SET_OBJECT, 1, GR_SUBCHANNEL), class_engine,
     header(FLUSH_PENDING_WRITES, 1, GR_SUBCHANNEL), 0,
     s[0], s[1], s[2], s[3], s[4]]
}

/// A timestamp: a four-word release (payload 1, then the GPU's clock in
/// nanoseconds as the second 64-bit half) once the work before it has
/// got past `location` - NVK's vkCmdWriteTimestamp2 on the 3D engine.
pub fn timestamp(class_engine: u32, va: u64, location: u32) -> [u32; 9] {
    let s = semaphore(va, 1, d(OPERATION_RELEASE, location, report::NONE, false, true, false));
    [header(SET_OBJECT, 1, GR_SUBCHANNEL), class_engine,
     header(FLUSH_PENDING_WRITES, 1, GR_SUBCHANNEL), 0,
     s[0], s[1], s[2], s[3], s[4]]
}

/// What a query pool's query is, as far as the words go.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Kind {
    /// Samples that passed the depth and stencil tests.
    Occlusion,
    /// The pipeline statistics whose Vulkan bits (0 to 9) are set.
    Statistics(u32),
}

/// A query begins: its counters cleared and switched on (NVK's
/// nvk_cmd_clear_report_value and nvk_cmd_set_statistics_counters).
/// Vulkan lets one query of a type be active at a time in a command
/// buffer, which is what makes clearing the engine's one counter right.
pub fn begin(class_engine: u32, kind: Kind) -> Vec<u32> {
    let mut w = Vec::with_capacity(32);
    w.extend_from_slice(&[header(SET_OBJECT, 1, GR_SUBCHANNEL), class_engine]);
    match kind {
        Kind::Occlusion => {
            w.extend_from_slice(&[header(CLEAR_REPORT_VALUE, 1, GR_SUBCHANNEL), clear::ZPASS_PIXEL_CNT,
                                  header(SET_ZPASS_PIXEL_COUNT, 1, GR_SUBCHANNEL), 1]);
        }
        Kind::Statistics(bits) => {
            let mut enables = 0;
            for (i, s) in STATISTICS.iter().enumerate() {
                if bits & (1 << i) != 0 {
                    w.extend_from_slice(&[header(CLEAR_REPORT_VALUE, 1, GR_SUBCHANNEL), s.clear]);
                    enables |= s.enable;
                }
            }
            w.extend_from_slice(&[header(SET_STATISTICS_COUNTER, 1, GR_SUBCHANNEL), enables]);
        }
    }
    w
}

/// A query ends: each counter reported into its 16 bytes from `va` (a
/// 64-bit value, then the timestamp), the pending writes flushed, the
/// counters switched off, and then 1 released at `available` once all of
/// that has landed (NVK's nvk_CmdEndQueryIndexedEXT). Statistics are
/// reported in Vulkan's bit order, one 16-byte report each.
pub fn end(class_engine: u32, kind: Kind, va: u64, available: u64) -> Vec<u32> {
    let mut w = Vec::with_capacity(64);
    w.extend_from_slice(&[header(SET_OBJECT, 1, GR_SUBCHANNEL), class_engine]);
    match kind {
        Kind::Occlusion => {
            w.extend_from_slice(&semaphore(va, 0, d(OPERATION_REPORT_ONLY, location::ALL,
                                                    report::ZPASS_PIXEL_CNT64, false, false, true)));
        }
        Kind::Statistics(bits) => {
            let mut at = va;
            for (i, s) in STATISTICS.iter().enumerate() {
                if bits & (1 << i) != 0 {
                    w.extend_from_slice(&semaphore(at, 0, d(OPERATION_REPORT_ONLY, s.location, s.report,
                                                            false, false, true)));
                    at += 16;
                }
            }
        }
    }
    w.extend_from_slice(&[header(FLUSH_PENDING_WRITES, 1, GR_SUBCHANNEL), 0]);
    match kind {
        Kind::Occlusion => w.extend_from_slice(&[header(SET_ZPASS_PIXEL_COUNT, 1, GR_SUBCHANNEL), 0]),
        Kind::Statistics(_) => w.extend_from_slice(&[header(SET_STATISTICS_COUNTER, 1, GR_SUBCHANNEL), 0]),
    }
    w.extend_from_slice(&semaphore(available, 1, d(OPERATION_RELEASE, location::ALL, report::NONE,
                                                   true, true, false)));
    w
}

/// A word written by the 3D engine once everything before it is done -
/// a query's availability (or anything) set or cleared in stream order.
pub fn release_all(class_engine: u32, va: u64, payload: u32) -> [u32; 7] {
    let s = semaphore(va, payload, d(OPERATION_RELEASE, location::ALL, report::NONE, true, true, false));
    [header(SET_OBJECT, 1, GR_SUBCHANNEL), class_engine, s[0], s[1], s[2], s[3], s[4]]
}

// ---- the host's own: a 64-bit add ----------------------------------------

/// `SEM_EXECUTE` (clc56f.h): OPERATION REDUCTION is 6 (2:0), REDUCTION
/// IADD 5 (30:27), REDUCTION_FORMAT UNSIGNED 1 (31:31), PAYLOAD_SIZE
/// 64BIT (24:24). The channel's method processor adds the payload to the
/// 64-bit word at the address as it reaches the method - the driver's
/// count of compute invocations, which the 3D engine has no counter for.
pub const EXECUTE_REDUCTION_IADD_U64: u32 = 6 | (5 << 27) | (1 << 31) | (1 << 24);
/// A plain 64-bit release (OPERATION RELEASE, PAYLOAD_SIZE 64BIT).
pub const EXECUTE_RELEASE_U64: u32 = 1 | (1 << 24);

pub fn host_add_u64(va: u64, value: u64) -> [u32; 6] {
    use crate::gpfifo::SEM_ADDR_LO;
    [header(SEM_ADDR_LO, 5, 0), (va & 0xffff_fffc) as u32, ((va >> 32) & 0xff) as u32,
     value as u32, (value >> 32) as u32, EXECUTE_REDUCTION_IADD_U64]
}

pub fn host_set_u64(va: u64, value: u64) -> [u32; 6] {
    use crate::gpfifo::SEM_ADDR_LO;
    [header(SEM_ADDR_LO, 5, 0), (va & 0xffff_fffc) as u32, ((va >> 32) & 0xff) as u32,
     value as u32, (value >> 32) as u32, EXECUTE_RELEASE_U64]
}

// ---- the copy engine's render enable ---------------------------------------

/// `NVC7B5_SET_RENDER_ENABLE_A` (upper 7:0), `_B` (lower), `_C` (MODE
/// 2:0): whether the copy engine's launches run. RENDER_IF_NOT_EQUAL
/// runs them when the two 64-bit values at the address and 16 bytes past
/// it differ - a query's availability block (see the Vulkan driver's
/// `query`); TRUE always runs them.
pub const CE_SET_RENDER_ENABLE_A: u32 = 0x254;
pub const CE_RENDER_TRUE: u32 = 1;
pub const CE_RENDER_IF_NOT_EQUAL: u32 = 4;

pub fn ce_render_enable(class_engine: u32, va: u64, mode: u32) -> [u32; 6] {
    use crate::gpfifo::COPY_SUBCHANNEL;
    [header(SET_OBJECT, 1, COPY_SUBCHANNEL), class_engine,
     header(CE_SET_RENDER_ENABLE_A, 3, COPY_SUBCHANNEL), ((va >> 32) & 0xff) as u32, va as u32, mode]
}

// ---- indirect draws ----------------------------------------------------------

/// The pushbuffer fragment one indirect draw is patched into: the
/// methods a direct draw ends with (its base vertex and instance, the
/// draw control, the launch), with placeholders where the draw's
/// arguments go, and - when the vertex shader reads them - the draw
/// parameters' constant buffer loaded first. The copy engine writes the
/// arguments over the placeholders, out of the program's buffer, before
/// the card fetches the fragment (a segment of its own, fetched with
/// SYNC_WAIT): the method processor turns memory into methods, which is
/// what NVK's MME does with MME_DMA_READ_FIFOED.
#[derive(Clone, Debug, PartialEq)]
pub struct Fragment {
    /// One draw's words; a fragment for n draws is these n times, each
    /// draw's index written at `index_word` when there are parameters.
    pub words: Vec<u32>,
    pub index_word: Option<usize>,
    /// (byte offset into the Vk*IndirectCommand, bytes, word of the
    /// template) for each copy: the arguments' contiguous runs.
    pub patches: Vec<(u32, u32, usize)>,
}

/// SET_DRAW_CONTROL_A's control word is the caller's (topology and
/// INSTANCE_ITERATE); `params` the draw parameters' constant buffer, if
/// the vertex shader reads one.
pub fn indirect_fragment(indexed: bool, control: u32, params: Option<u64>) -> Fragment {
    use crate::gpfifo::draw::*;
    let mut w = Vec::with_capacity(24);
    let mut patches = Vec::new();
    let mut index_word = None;
    if let Some(va) = params {
        // The selector at the parameters' 256 bytes (the binding was
        // made from the same selector before the fragment), then base
        // vertex, base instance and draw index loaded as a direct draw's
        // `draw_params` loads them.
        w.extend_from_slice(&[header(SET_CONSTANT_BUFFER_SELECTOR_A, 3, GR_SUBCHANNEL), 256,
                              (va >> 32) as u32, va as u32,
                              header_once(LOAD_CONSTANT_BUFFER_OFFSET, 4, GR_SUBCHANNEL), 0]);
        // Non-indexed: base vertex is firstVertex (8), base instance
        // firstInstance (12). Indexed: vertexOffset (12), firstInstance
        // (16). Contiguous either way.
        patches.push((if indexed { 12 } else { 8 }, 8, w.len()));
        w.extend_from_slice(&[0, 0]);
        index_word = Some(w.len());
        w.push(0);
    }
    // SET_VERTEX_ID_BASE: firstVertex (8) for a vertex array,
    // vertexOffset (12) for indices - the vertex ID counts from it, and
    // a vertex array's first vertex is not otherwise in it (see
    // draw_call_state).
    w.push(header(SET_VERTEX_ID_BASE, 1, GR_SUBCHANNEL));
    patches.push((if indexed { 12 } else { 8 }, 4, w.len()));
    w.push(0);
    // SET_GLOBAL_BASE_VERTEX_INDEX, then the base instance after it.
    w.push(header(SET_GLOBAL_BASE_VERTEX_INDEX, 2, GR_SUBCHANNEL));
    if indexed {
        patches.push((12, 8, w.len()));
    } else {
        patches.push((12, 4, w.len() + 1));
    }
    w.extend_from_slice(&[0, 0]);
    if indexed {
        // Control, instanceCount (4), firstIndex (8), indexCount (0):
        // DRAW_INDEX_BUFFER_BEGIN_END_B launches.
        w.extend_from_slice(&[header(SET_DRAW_CONTROL_A, 4, GR_SUBCHANNEL), control]);
        patches.push((4, 8, w.len()));
        patches.push((0, 4, w.len() + 2));
        w.extend_from_slice(&[0, 0, 0]);
    } else {
        // Control and instanceCount (4); then firstVertex (8) and
        // vertexCount (0): DRAW_VERTEX_ARRAY_BEGIN_END_B launches.
        w.extend_from_slice(&[header(SET_DRAW_CONTROL_A, 2, GR_SUBCHANNEL), control]);
        patches.push((4, 4, w.len()));
        w.push(0);
        w.push(header(DRAW_VERTEX_ARRAY_BEGIN_END_A, 2, GR_SUBCHANNEL));
        patches.push((8, 4, w.len()));
        patches.push((0, 4, w.len() + 1));
        w.extend_from_slice(&[0, 0]);
    }
    Fragment { words: w, index_word, patches }
}

/// The methods a fragment writes, (method, count), for the shadow to
/// forget: it cannot know what the arguments were.
pub fn fragment_methods(params: bool) -> Vec<(u32, usize)> {
    use crate::gpfifo::draw::*;
    let mut m = Vec::with_capacity(6);
    if params {
        m.push((SET_CONSTANT_BUFFER_SELECTOR_A, 3));
        m.push((LOAD_CONSTANT_BUFFER_OFFSET, 2));
    }
    m.push((SET_VERTEX_ID_BASE, 1));
    m.push((SET_GLOBAL_BASE_VERTEX_INDEX, 2));
    m.push((SET_DRAW_CONTROL_A, 4));
    m.push((DRAW_VERTEX_ARRAY_BEGIN_END_A, 2));
    m
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;

    const CLC797: &str = include_str!("../tests/nvidia/clc797.h");
    const CLC56F: &str = include_str!("../tests/nvidia/clc56f.h");

    fn define(header: &str, name: &str) -> &'static str {
        for line in header.lines() {
            let mut it = line.split_whitespace();
            if it.next() == Some("#define") && it.next() == Some(name) {
                let v = it.next().unwrap();
                return std::boxed::Box::leak(v.trim_start_matches('(').trim_end_matches(')').into());
            }
        }
        std::panic!("{name} is not in the header");
    }

    fn number(header: &str, name: &str) -> u32 {
        u32::from_str_radix(define(header, name).trim_start_matches("0x").trim_start_matches("0X"), 16).unwrap()
    }

    /// A field's (low bit, width) from its `hi:lo`.
    fn field(header: &str, name: &str) -> (u32, u32) {
        let (hi, lo) = define(header, name).split_once(':').unwrap();
        let (hi, lo): (u32, u32) = (hi.parse().unwrap(), lo.parse().unwrap());
        (lo, hi - lo + 1)
    }

    /// `value` placed in field `name` of class header `h`.
    fn put(h: &str, name: &str, value: u32) -> u32 {
        let (lo, width) = field(h, name);
        std::assert!(width == 32 || value < 1 << width, "{value:#x} does not fit {name}");
        value << lo
    }

    fn c(name: &str) -> u32 {
        number(CLC797, name)
    }

    /// Every method address and value here, by name from the header.
    #[test]
    fn methods_and_values_are_the_headers() {
        std::assert_eq!(SET_REPORT_SEMAPHORE_A, c("NVC797_SET_REPORT_SEMAPHORE_A"));
        std::assert_eq!(c("NVC797_SET_REPORT_SEMAPHORE_D") - c("NVC797_SET_REPORT_SEMAPHORE_A"), 12);
        std::assert_eq!(FLUSH_PENDING_WRITES, c("NVC797_FLUSH_PENDING_WRITES"));
        std::assert_eq!(CLEAR_REPORT_VALUE, c("NVC797_CLEAR_REPORT_VALUE"));
        std::assert_eq!(SET_ZPASS_PIXEL_COUNT, c("NVC797_SET_ZPASS_PIXEL_COUNT"));
        std::assert_eq!(SET_STATISTICS_COUNTER, c("NVC797_SET_STATISTICS_COUNTER"));
        let loc = |n: &str| c(&std::format!("NVC797_SET_REPORT_SEMAPHORE_D_PIPELINE_LOCATION_{n}"));
        for (ours, name) in [(location::NONE, "NONE"), (location::DATA_ASSEMBLER, "DATA_ASSEMBLER"),
                             (location::VERTEX_SHADER, "VERTEX_SHADER"), (location::VPC, "VPC"),
                             (location::STREAMING_OUTPUT, "STREAMING_OUTPUT"),
                             (location::GEOMETRY_SHADER, "GEOMETRY_SHADER"), (location::ZCULL, "ZCULL"),
                             (location::TESSELATION_INIT_SHADER, "TESSELATION_INIT_SHADER"),
                             (location::TESSELATION_SHADER, "TESSELATION_SHADER"),
                             (location::PIXEL_SHADER, "PIXEL_SHADER"), (location::DEPTH_TEST, "DEPTH_TEST"),
                             (location::ALL, "ALL")] {
            std::assert_eq!(ours, loc(name), "{name}");
        }
        let rep = |n: &str| c(&std::format!("NVC797_SET_REPORT_SEMAPHORE_D_REPORT_{n}"));
        for (ours, name) in [(report::NONE, "NONE"), (report::DA_VERTICES_GENERATED, "DA_VERTICES_GENERATED"),
                             (report::DA_PRIMITIVES_GENERATED, "DA_PRIMITIVES_GENERATED"),
                             (report::VS_INVOCATIONS, "VS_INVOCATIONS"), (report::GS_INVOCATIONS, "GS_INVOCATIONS"),
                             (report::GS_PRIMITIVES_GENERATED, "GS_PRIMITIVES_GENERATED"),
                             (report::CLIPPER_INVOCATIONS, "CLIPPER_INVOCATIONS"),
                             (report::CLIPPER_PRIMITIVES_GENERATED, "CLIPPER_PRIMITIVES_GENERATED"),
                             (report::PS_INVOCATIONS, "PS_INVOCATIONS"),
                             (report::ZPASS_PIXEL_CNT64, "ZPASS_PIXEL_CNT64"),
                             (report::TI_INVOCATIONS, "TI_INVOCATIONS"), (report::TS_INVOCATIONS, "TS_INVOCATIONS")] {
            std::assert_eq!(ours, rep(name), "{name}");
        }
        let clr = |n: &str| c(&std::format!("NVC797_CLEAR_REPORT_VALUE_TYPE_{n}"));
        for (ours, name) in [(clear::ZPASS_PIXEL_CNT, "ZPASS_PIXEL_CNT"),
                             (clear::DA_VERTICES_GENERATED, "DA_VERTICES_GENERATED"),
                             (clear::DA_PRIMITIVES_GENERATED, "DA_PRIMITIVES_GENERATED"),
                             (clear::VS_INVOCATIONS, "VS_INVOCATIONS"), (clear::TI_INVOCATIONS, "TI_INVOCATIONS"),
                             (clear::TS_INVOCATIONS, "TS_INVOCATIONS"), (clear::GS_INVOCATIONS, "GS_INVOCATIONS"),
                             (clear::GS_PRIMITIVES_GENERATED, "GS_PRIMITIVES_GENERATED"),
                             (clear::CLIPPER_INVOCATIONS, "CLIPPER_INVOCATIONS"),
                             (clear::CLIPPER_PRIMITIVES_GENERATED, "CLIPPER_PRIMITIVES_GENERATED"),
                             (clear::PS_INVOCATIONS, "PS_INVOCATIONS")] {
            std::assert_eq!(ours, clr(name), "{name}");
        }
        let en = |n: &str| 1u32 << field(CLC797, &std::format!("NVC797_SET_STATISTICS_COUNTER_{n}_ENABLE")).0;
        for (ours, name) in [(counter::DA_VERTICES_GENERATED, "DA_VERTICES_GENERATED"),
                             (counter::DA_PRIMITIVES_GENERATED, "DA_PRIMITIVES_GENERATED"),
                             (counter::VS_INVOCATIONS, "VS_INVOCATIONS"), (counter::GS_INVOCATIONS, "GS_INVOCATIONS"),
                             (counter::GS_PRIMITIVES_GENERATED, "GS_PRIMITIVES_GENERATED"),
                             (counter::CLIPPER_INVOCATIONS, "CLIPPER_INVOCATIONS"),
                             (counter::CLIPPER_PRIMITIVES_GENERATED, "CLIPPER_PRIMITIVES_GENERATED"),
                             (counter::PS_INVOCATIONS, "PS_INVOCATIONS"), (counter::TI_INVOCATIONS, "TI_INVOCATIONS"),
                             (counter::TS_INVOCATIONS, "TS_INVOCATIONS")] {
            std::assert_eq!(ours, en(name), "{name}");
        }
    }

    /// D built from the header's fields, against `d`.
    #[test]
    fn d_is_the_headers_fields() {
        let h = CLC797;
        let want = |op: &str, loc: &str, rep: &str, size: &str, release: &str, flush: &str| {
            put(h, "NVC797_SET_REPORT_SEMAPHORE_D_OPERATION", c(&std::format!("NVC797_SET_REPORT_SEMAPHORE_D_OPERATION_{op}")))
                | put(h, "NVC797_SET_REPORT_SEMAPHORE_D_PIPELINE_LOCATION",
                      c(&std::format!("NVC797_SET_REPORT_SEMAPHORE_D_PIPELINE_LOCATION_{loc}")))
                | put(h, "NVC797_SET_REPORT_SEMAPHORE_D_REPORT", c(&std::format!("NVC797_SET_REPORT_SEMAPHORE_D_REPORT_{rep}")))
                | put(h, "NVC797_SET_REPORT_SEMAPHORE_D_STRUCTURE_SIZE",
                      c(&std::format!("NVC797_SET_REPORT_SEMAPHORE_D_STRUCTURE_SIZE_{size}")))
                | put(h, "NVC797_SET_REPORT_SEMAPHORE_D_RELEASE",
                      c(&std::format!("NVC797_SET_REPORT_SEMAPHORE_D_RELEASE_{release}")))
                | put(h, "NVC797_SET_REPORT_SEMAPHORE_D_FLUSH_DISABLE",
                      c(&std::format!("NVC797_SET_REPORT_SEMAPHORE_D_FLUSH_DISABLE_{flush}")))
        };
        // An event's release at the pixel shader.
        std::assert_eq!(d(OPERATION_RELEASE, location::PIXEL_SHADER, report::NONE, true, true, false),
                        want("RELEASE", "PIXEL_SHADER", "NONE", "ONE_WORD", "AFTER_ALL_PRECEEDING_WRITES_COMPLETE", "FALSE"));
        // An occlusion count.
        std::assert_eq!(d(OPERATION_REPORT_ONLY, location::ALL, report::ZPASS_PIXEL_CNT64, false, false, true),
                        want("REPORT_ONLY", "ALL", "ZPASS_PIXEL_CNT64", "FOUR_WORDS", "AFTER_ALL_PRECEEDING_READS_COMPLETE",
                             "TRUE"));
        // A timestamp.
        std::assert_eq!(d(OPERATION_RELEASE, location::ALL, report::NONE, false, true, false),
                        want("RELEASE", "ALL", "NONE", "FOUR_WORDS", "AFTER_ALL_PRECEEDING_WRITES_COMPLETE", "FALSE"));
        // The old one-word release the clears and draws use is the
        // reads form at ALL.
        std::assert_eq!(crate::gpfifo::GR_REPORT_D_RELEASE_ONE_WORD,
                        want("RELEASE", "ALL", "NONE", "ONE_WORD", "AFTER_ALL_PRECEEDING_READS_COMPLETE", "FALSE"));
    }

    /// The event release: FLUSH_PENDING_WRITES, then the four report
    /// methods with the address split at bit 32.
    #[test]
    fn an_event_release_is_flush_then_report() {
        let w = release_at(0xc797, 0x12_3456_7890, 3, location::ALL);
        std::assert_eq!(w[0], header(SET_OBJECT, 1, 0));
        std::assert_eq!(&w[2..4], &[header(FLUSH_PENDING_WRITES, 1, 0), 0]);
        std::assert_eq!(&w[4..8], &[header(SET_REPORT_SEMAPHORE_A, 4, 0), 0x12, 0x3456_7890, 3]);
        let (lo, width) = field(CLC797, "NVC797_SET_REPORT_SEMAPHORE_A_OFFSET_UPPER");
        std::assert_eq!((lo, width), (0, 8));
    }

    /// The host's 64-bit add and set, from clc56f.h's SEM_EXECUTE fields.
    #[test]
    fn the_host_reduction_is_clc56f() {
        let e = |n: &str| number(CLC56F, n);
        let p = |n: &str, v: &str| put(CLC56F, n, e(v));
        std::assert_eq!(EXECUTE_REDUCTION_IADD_U64,
                        p("NVC56F_SEM_EXECUTE_OPERATION", "NVC56F_SEM_EXECUTE_OPERATION_REDUCTION")
                        | p("NVC56F_SEM_EXECUTE_REDUCTION", "NVC56F_SEM_EXECUTE_REDUCTION_IADD")
                        | p("NVC56F_SEM_EXECUTE_REDUCTION_FORMAT", "NVC56F_SEM_EXECUTE_REDUCTION_FORMAT_UNSIGNED")
                        | p("NVC56F_SEM_EXECUTE_PAYLOAD_SIZE", "NVC56F_SEM_EXECUTE_PAYLOAD_SIZE_64BIT"));
        std::assert_eq!(EXECUTE_RELEASE_U64,
                        p("NVC56F_SEM_EXECUTE_OPERATION", "NVC56F_SEM_EXECUTE_OPERATION_RELEASE")
                        | p("NVC56F_SEM_EXECUTE_PAYLOAD_SIZE", "NVC56F_SEM_EXECUTE_PAYLOAD_SIZE_64BIT"));
        std::assert_eq!(crate::gpfifo::SEM_ADDR_LO, e("NVC56F_SEM_ADDR_LO"));
        std::assert_eq!(crate::gpfifo::SEM_EXECUTE, e("NVC56F_SEM_EXECUTE"));
        std::assert_eq!(crate::gpfifo::SEM_PAYLOAD_HI - crate::gpfifo::SEM_PAYLOAD_LO, 4);
        std::assert_eq!(crate::gpfifo::EXECUTE_ACQUIRE_SWITCH_TSG,
                        p("NVC56F_SEM_EXECUTE_ACQUIRE_SWITCH_TSG", "NVC56F_SEM_EXECUTE_ACQUIRE_SWITCH_TSG_EN"));
        std::assert_eq!(crate::gpfifo::EXECUTE_ACQUIRE,
                        p("NVC56F_SEM_EXECUTE_OPERATION", "NVC56F_SEM_EXECUTE_OPERATION_ACQUIRE"));
        let a = crate::gpfifo::acquire_switch(0x20_0000_0040, 3);
        std::assert_eq!(a[5], crate::gpfifo::EXECUTE_ACQUIRE | crate::gpfifo::EXECUTE_ACQUIRE_SWITCH_TSG);
        std::assert_eq!(&a[1..4], &[0x40, 0x20, 3]);
        // The GP entry's SYNC_WAIT.
        std::assert_eq!(crate::gpfifo::GP_ENTRY1_SYNC_WAIT,
                        p("NVC56F_GP_ENTRY1_SYNC", "NVC56F_GP_ENTRY1_SYNC_WAIT"));
        let (lo, hi) = crate::gpfifo::entry_wait(0x10_2000_0100, 20);
        std::assert_eq!(lo, 0x2000_0100);
        std::assert_eq!(hi, 0x10 | (20 << field(CLC56F, "NVC56F_GP_ENTRY1_LENGTH").0) | (1 << 31));
    }

    /// The fragment, simulated: run its words as the method processor
    /// would - each header's data to its methods (incrementing, or
    /// increment-once) - after writing each patch's bytes from an
    /// argument buffer, and read back what every method was given.
    fn run(f: &Fragment, args: &[u32]) -> std::collections::HashMap<u32, std::vec::Vec<u32>> {
        let mut w = f.words.clone();
        for &(src, bytes, at) in &f.patches {
            for k in 0..(bytes / 4) as usize {
                w[at + k] = args[src as usize / 4 + k];
            }
        }
        let mut m: std::collections::HashMap<u32, std::vec::Vec<u32>> = std::collections::HashMap::new();
        let mut i = 0;
        while i < w.len() {
            let h = w[i];
            let (op, count, method) = (h >> 29, (h >> 16) & 0x1fff, (h & 0xfff) << 2);
            for k in 0..count {
                let target = match op {
                    1 => method + 4 * k,
                    5 => if k == 0 { method } else { method + 4 },
                    _ => std::panic!("unexpected op {op}"),
                };
                m.entry(target).or_default().push(w[i + 1 + k as usize]);
            }
            i += 1 + count as usize;
        }
        m
    }

    /// VkDrawIndirectCommand {vertexCount 36, instanceCount 5,
    /// firstVertex 7, firstInstance 3}: the launch's methods get exactly
    /// what a direct draw of the same arguments sends.
    #[test]
    fn a_vertex_array_fragment_carries_each_argument_to_its_method() {
        use crate::gpfifo::draw::*;
        let f = indirect_fragment(false, 0x204, Some(0x20_0000_0600));
        let m = run(&f, &[36, 5, 7, 3]);
        std::assert_eq!(m[&SET_DRAW_CONTROL_A], [0x204]);
        std::assert_eq!(m[&(SET_DRAW_CONTROL_A + 4)], [5]);
        std::assert_eq!(m[&DRAW_VERTEX_ARRAY_BEGIN_END_A], [7]);
        std::assert_eq!(m[&(DRAW_VERTEX_ARRAY_BEGIN_END_A + 4)], [36]);
        std::assert_eq!(m[&SET_GLOBAL_BASE_VERTEX_INDEX], [0]);
        std::assert_eq!(m[&(SET_GLOBAL_BASE_VERTEX_INDEX + 4)], [3]);
        // The vertex ID counts from its base, which for a vertex array
        // is the first vertex (draw_call_state).
        std::assert_eq!(m[&SET_VERTEX_ID_BASE], [7]);
        // Draw parameters: offset 0, then base vertex 7, base instance 3
        // and the index (0 in the template) to LOAD_CONSTANT_BUFFER.
        std::assert_eq!(m[&LOAD_CONSTANT_BUFFER_OFFSET], [0]);
        std::assert_eq!(m[&LOAD_CONSTANT_BUFFER], [7, 3, 0]);
        std::assert_eq!(m[&SET_CONSTANT_BUFFER_SELECTOR_A], [256]);
        std::assert_eq!(f.index_word.map(|i| f.words[i]), Some(0));
        // The launch is the last method.
        std::assert_eq!(f.words[f.words.len() - 3], header(DRAW_VERTEX_ARRAY_BEGIN_END_A, 2, 0));
        std::assert_eq!(DRAW_VERTEX_ARRAY_BEGIN_END_A, c("NVC797_DRAW_VERTEX_ARRAY_BEGIN_END_A"));
        std::assert_eq!(SET_DRAW_CONTROL_A, c("NVC797_SET_DRAW_CONTROL_A"));
        std::assert_eq!(SET_DRAW_CONTROL_A + 4, c("NVC797_SET_DRAW_CONTROL_B"));
    }

    /// VkDrawIndexedIndirectCommand {indexCount 60, instanceCount 2,
    /// firstIndex 9, vertexOffset -4, firstInstance 11}.
    #[test]
    fn an_indexed_fragment_carries_each_argument_to_its_method() {
        use crate::gpfifo::draw::*;
        let f = indirect_fragment(true, 0x205, None);
        let m = run(&f, &[60, 2, 9, (-4i32) as u32, 11]);
        std::assert_eq!(m[&SET_DRAW_CONTROL_A], [0x205]);
        std::assert_eq!(m[&(SET_DRAW_CONTROL_A + 4)], [2]);
        std::assert_eq!(m[&(SET_DRAW_CONTROL_A + 8)], [9]);
        std::assert_eq!(m[&(SET_DRAW_CONTROL_A + 12)], [60]);
        std::assert_eq!(m[&SET_VERTEX_ID_BASE], [(-4i32) as u32]);
        std::assert_eq!(m[&SET_GLOBAL_BASE_VERTEX_INDEX], [(-4i32) as u32]);
        std::assert_eq!(m[&(SET_GLOBAL_BASE_VERTEX_INDEX + 4)], [11]);
        std::assert!(!m.contains_key(&LOAD_CONSTANT_BUFFER));
        std::assert_eq!(SET_DRAW_CONTROL_A + 8, c("NVC797_DRAW_INDEX_BUFFER_BEGIN_END_A"));
        std::assert_eq!(SET_DRAW_CONTROL_A + 12, c("NVC797_DRAW_INDEX_BUFFER_BEGIN_END_B"));
        std::assert_eq!(SET_VERTEX_ID_BASE, c("NVC797_SET_VERTEX_ID_BASE"));
        std::assert_eq!(SET_GLOBAL_BASE_VERTEX_INDEX, c("NVC797_SET_GLOBAL_BASE_VERTEX_INDEX"));
        std::assert_eq!(SET_GLOBAL_BASE_VERTEX_INDEX + 4, c("NVC797_SET_GLOBAL_BASE_INSTANCE_INDEX"));
        // Every method the fragment writes is one the shadow is told to
        // forget.
        let forgotten: std::vec::Vec<u32> = fragment_methods(false).iter()
            .flat_map(|&(m, n)| (0..n as u32).map(move |k| m + 4 * k)).collect();
        for method in m.keys() {
            std::assert!(forgotten.contains(method), "{method:#x} is written and not forgotten");
        }
        let with = run(&indirect_fragment(false, 0x204, Some(0x600)), &[1, 1, 1, 1]);
        let forgotten: std::vec::Vec<u32> = fragment_methods(true).iter()
            .flat_map(|&(m, n)| (0..n as u32).map(move |k| m + 4 * k)).collect();
        for method in with.keys() {
            std::assert!(forgotten.contains(method), "{method:#x} is written and not forgotten");
        }
    }

    /// The state stream without its trigger, then the fragment with a
    /// direct draw's arguments copied in, leaves every method of the
    /// 3D engine where the direct draw's own stream leaves it - but the
    /// report semaphore the direct stream ends with, which nothing reads.
    #[test]
    fn state_then_fragment_is_the_direct_draw() {
        use crate::gpfifo::draw::*;
        use crate::gpfifo::{ClearTarget, GR_FORMAT_A8R8G8B8, GR_LAYOUT_PITCH};
        let streams = [Stream { va: 0x10_0000_0000, bytes: 4096, stride: 16, divisor: 0 }];
        let mut attributes = [ATTRIBUTE_INACTIVE; ATTRIBUTES];
        attributes[0] = ATTRIBUTE_VEC3_FLOAT;
        for index in [None, Some(Index { va: 0x10_0001_0000, bytes: 512, size: INDEX_SIZE_TWO_BYTES, first: 9,
                                         count: 60, base_vertex: -4 })] {
            let d = Draw {
                class_engine: 0xc797, targets: crate::depth::Targets::new(ClearTarget { va: 0x10_0002_0000, pitch: 256, height: 64 }, GR_FORMAT_A8R8G8B8, GR_LAYOUT_PITCH, None),
                    blend: crate::blend::Blend::OPAQUE,
                width: 64, height: 64, viewport: [0.0, 0.0, 64.0, 64.0, 0.0, 1.0],
                
                depth: crate::depth::Depth::OFF, scissor: None, zero_va: 0x10_0003_0000, streams: &streams,
                attributes, vs_va: 0x10_0004_0000, vs_registers: 16, vs_prefetch: 0, fs_va: 0x10_0004_1000,
                fs_registers: 8, fs_prefetch: 0, gs: None, layer_from_shader: false, topology: TRIANGLELIST, draw_topology: DRAW_CONTROL_TRIANGLES & 0xf,
                first_vertex: 7, vertex_count: 36, instances: (5, 3), index, restart: false, early_z: false,
                cull: None, front_face: FRONT_FACE_CCW, semaphore_va: 0x10_0005_0000, payload: 0, textures: None,
            };
            let last = |words: &[u32]| -> std::collections::HashMap<u32, u32> {
                let m = run(&Fragment { words: words.to_vec(), index_word: None, patches: std::vec::Vec::new() }, &[]);
                m.into_iter().map(|(k, v)| (k, *v.last().unwrap())).collect()
            };
            let mut direct = last(&draw_stream(&d));
            for k in 0..4 {
                direct.remove(&(SET_REPORT_SEMAPHORE_A + 4 * k));
            }
            let args: std::vec::Vec<u32> = match index {
                None => std::vec![36, 5, 7, 3],
                Some(ix) => std::vec![ix.count, 5, ix.first, ix.base_vertex as u32, 3],
            };
            let f = indirect_fragment(index.is_some(), d.draw_topology | INSTANCE_ITERATE, None);
            let mut patched = f.words.clone();
            for &(src, bytes, at) in &f.patches {
                for k in 0..(bytes / 4) as usize {
                    patched[at + k] = args[src as usize / 4 + k];
                }
            }
            let mut words = draw_stream_state(&d);
            words.extend_from_slice(&patched);
            let indirect = last(&words);
            std::assert_eq!(indirect, direct, "indexed: {}", index.is_some());
            // And the launch is the last method of both.
            std::assert_eq!(words[words.len() - 3..], draw_stream(&d)[draw_stream(&d).len() - 8..][..3]);
        }
    }

    /// A begun and ended occlusion query: clear, count on; report at
    /// ALL, flush, count off, then the availability release after it.
    #[test]
    fn an_occlusion_query_is_nvks() {
        let b = begin(0xc797, Kind::Occlusion);
        std::assert_eq!(&b[2..], &[header(CLEAR_REPORT_VALUE, 1, 0), 1, header(SET_ZPASS_PIXEL_COUNT, 1, 0), 1]);
        let e = end(0xc797, Kind::Occlusion, 0x10_0000_0100, 0x10_0000_0000);
        std::assert_eq!(&e[2..7], &[header(SET_REPORT_SEMAPHORE_A, 4, 0), 0x10, 0x100, 0,
                                    d(OPERATION_REPORT_ONLY, location::ALL, report::ZPASS_PIXEL_CNT64, false, false, true)]);
        std::assert_eq!(&e[7..11], &[header(FLUSH_PENDING_WRITES, 1, 0), 0, header(SET_ZPASS_PIXEL_COUNT, 1, 0), 0]);
        std::assert_eq!(&e[11..], &semaphore(0x10_0000_0000, 1, d(OPERATION_RELEASE, location::ALL, report::NONE,
                                                                   true, true, false)));
    }

    /// The copy engine's render enable, by name from clc7b5.h.
    #[test]
    fn the_copy_engines_render_enable_is_clc7b5() {
        const CLC7B5: &str = include_str!("../tests/nvidia/clc7b5.h");
        std::assert_eq!(CE_SET_RENDER_ENABLE_A, number(CLC7B5, "NVC7B5_SET_RENDER_ENABLE_A"));
        std::assert_eq!(CE_SET_RENDER_ENABLE_A + 4, number(CLC7B5, "NVC7B5_SET_RENDER_ENABLE_B"));
        std::assert_eq!(CE_SET_RENDER_ENABLE_A + 8, number(CLC7B5, "NVC7B5_SET_RENDER_ENABLE_C"));
        std::assert_eq!(CE_RENDER_TRUE, number(CLC7B5, "NVC7B5_SET_RENDER_ENABLE_C_MODE_TRUE"));
        std::assert_eq!(CE_RENDER_IF_NOT_EQUAL, number(CLC7B5, "NVC7B5_SET_RENDER_ENABLE_C_MODE_RENDER_IF_NOT_EQUAL"));
        std::assert_eq!(field(CLC7B5, "NVC7B5_SET_RENDER_ENABLE_A_UPPER"), (0, 8));
        std::assert_eq!(field(CLC7B5, "NVC7B5_SET_RENDER_ENABLE_C_MODE"), (0, 3));
        let w = ce_render_enable(0xc7b5, 0x10_2000_0040, CE_RENDER_IF_NOT_EQUAL);
        std::assert_eq!(&w[2..], &[header(CE_SET_RENDER_ENABLE_A, 3, 4), 0x10, 0x2000_0040, 4]);
    }

    /// Statistics in Vulkan's bit order, each its own 16 bytes.
    #[test]
    fn statistics_report_in_bit_order() {
        let e = end(0xc797, Kind::Statistics(0b10_0000_0101), 0x1000, 0x2000);
        let reports: std::vec::Vec<(u32, u32)> = (0..e.len())
            .filter(|&i| e[i] == header(SET_REPORT_SEMAPHORE_A, 4, 0) && e[i + 4] & 3 == OPERATION_REPORT_ONLY)
            .map(|i| (e[i + 2], (e[i + 4] >> REPORT_SHIFT) & 0x1f)).collect();
        std::assert_eq!(reports, [(0x1000, report::DA_VERTICES_GENERATED), (0x1010, report::VS_INVOCATIONS),
                                  (0x1020, report::TS_INVOCATIONS)]);
        let b = begin(0xc797, Kind::Statistics(0b10_0000_0101));
        std::assert_eq!(*b.last().unwrap(), counter::DA_VERTICES_GENERATED | counter::VS_INVOCATIONS
                                              | counter::TS_INVOCATIONS);
    }
}
