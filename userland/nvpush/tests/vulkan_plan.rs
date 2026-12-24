//! The Vulkan driver's plan (userland/vulkan/src/plan.rs) on the build
//! machine: the pipeline location a release for each stage mask waits
//! for, against NVK's table and the class header's values; and the
//! layout of a submission with fetched segments, run through a model of
//! the card's fetch to check that every word and every segment arrives,
//! in order, and that no kernel call names more segments than it takes.

extern crate alloc;

#[path = "../../vulkan/src/plan.rs"]
#[allow(dead_code)]
mod plan;

use ash::vk::PipelineStageFlags2 as S;
use plan::{location, plan, Part, Step};

const CLC797: &str = include_str!("nvidia/clc797.h");

fn loc(name: &str) -> u32 {
    let name = format!("NVC797_SET_REPORT_SEMAPHORE_D_PIPELINE_LOCATION_{name}");
    for line in CLC797.lines() {
        let mut it = line.split_whitespace();
        if it.next() == Some("#define") && it.next() == Some(name.as_str()) {
            return u32::from_str_radix(it.next().unwrap().trim_start_matches("0x"), 16).unwrap();
        }
    }
    panic!("{name} is not in clc797.h");
}

/// NVK's mapping, stage by stage (nvk_event.c's
/// vk_stage_flags_to_nv9097_pipeline_location), with the header's names.
#[test]
fn each_stage_waits_where_nvk_waits() {
    let cases = [
        (S::TOP_OF_PIPE, "NONE"),
        (S::DRAW_INDIRECT, "NONE"),
        (S::HOST, "NONE"),
        (S::COMPUTE_SHADER, "NONE"),
        (S::VERTEX_INPUT, "DATA_ASSEMBLER"),
        (S::INDEX_INPUT, "DATA_ASSEMBLER"),
        (S::VERTEX_SHADER, "VERTEX_SHADER"),
        (S::TESSELLATION_CONTROL_SHADER, "TESSELATION_INIT_SHADER"),
        (S::TESSELLATION_EVALUATION_SHADER, "TESSELATION_SHADER"),
        (S::GEOMETRY_SHADER, "GEOMETRY_SHADER"),
        (S::PRE_RASTERIZATION_SHADERS, "GEOMETRY_SHADER"),
        (S::TRANSFORM_FEEDBACK_EXT, "STREAMING_OUTPUT"),
        (S::EARLY_FRAGMENT_TESTS, "ZCULL"),
        (S::FRAGMENT_SHADER, "PIXEL_SHADER"),
        (S::LATE_FRAGMENT_TESTS, "DEPTH_TEST"),
        (S::COLOR_ATTACHMENT_OUTPUT, "ALL"),
        (S::BOTTOM_OF_PIPE, "ALL"),
        (S::ALL_COMMANDS, "ALL"),
        (S::ALL_GRAPHICS, "ALL"),
        (S::ALL_TRANSFER, "ALL"),
        (S::COPY, "ALL"),
        (S::CLEAR, "ALL"),
        (S::RESOLVE, "ALL"),
        (S::BLIT, "ALL"),
        // The furthest stage wins.
        (S::VERTEX_SHADER | S::FRAGMENT_SHADER, "PIXEL_SHADER"),
        (S::FRAGMENT_SHADER | S::LATE_FRAGMENT_TESTS, "DEPTH_TEST"),
        (S::COMPUTE_SHADER | S::VERTEX_SHADER, "VERTEX_SHADER"),
        (S::TOP_OF_PIPE | S::COLOR_ATTACHMENT_OUTPUT, "ALL"),
    ];
    for (stages, name) in cases {
        assert_eq!(location(stages), loc(name), "{:#x} should wait at {name}", stages.as_raw());
    }
}

/// Grids are waited for when compute or everything is named, and not
/// otherwise.
#[test]
fn compute_is_waited_for_when_named() {
    assert!(plan::compute_first(S::COMPUTE_SHADER));
    assert!(plan::compute_first(S::ALL_COMMANDS));
    assert!(plan::compute_first(S::BOTTOM_OF_PIPE));
    assert!(!plan::compute_first(S::FRAGMENT_SHADER | S::COLOR_ATTACHMENT_OUTPUT));
    assert!(!plan::compute_first(S::TOP_OF_PIPE));
}

/// What the card fetches for a plan, in order: for each segment of each
/// send, either the words written into the slot there (as (part, word
/// within it)) or a fetched segment - checking on the way that a send
/// names at most `max` segments and that a slot is written only where a
/// segment will read it.
#[derive(Debug, PartialEq, Clone, Copy)]
enum Fetched {
    Word(usize, u64),
    Segment(u64, u32),
}

fn fetch(parts: &[Part], room: u64, max: usize) -> Vec<Fetched> {
    let steps = plan(parts, room, max).unwrap();
    // The slot's contents: (part, word) at each word written.
    let mut slot: Vec<Option<(usize, u64)>> = Vec::new();
    let mut pending: Vec<Step> = Vec::new();
    let mut out = Vec::new();
    for step in steps {
        match step {
            Step::Slot => {
                assert!(pending.is_empty(), "a slot left with segments not sent");
                slot = vec![None; room as usize];
            }
            Step::Write(n, at) => {
                let Part::Words(w) = parts[n] else { panic!("a fetch written") };
                for k in 0..w {
                    assert!(slot[(at + k) as usize].is_none(), "a word written twice");
                    slot[(at + k) as usize] = Some((n, k));
                }
            }
            Step::Segment(..) | Step::Fetch(..) => pending.push(step),
            Step::Send => {
                assert!(!pending.is_empty() && pending.len() <= max, "a send of {} segments", pending.len());
                for s in pending.drain(..) {
                    match s {
                        Step::Segment(at, words) => {
                            for k in at..at + words {
                                out.push(Fetched::Word(slot[k as usize].expect("a segment reads an unwritten word").0,
                                                       slot[k as usize].unwrap().1));
                            }
                        }
                        Step::Fetch(gpu, words) => out.push(Fetched::Segment(gpu, words)),
                        _ => unreachable!(),
                    }
                }
            }
        }
    }
    assert!(pending.is_empty(), "segments never sent");
    out
}

/// Everything, in the order recorded.
fn want(parts: &[Part]) -> Vec<Fetched> {
    let mut out = Vec::new();
    for (n, p) in parts.iter().enumerate() {
        match *p {
            Part::Words(w) => out.extend((0..w).map(|k| Fetched::Word(n, k))),
            Part::Fetch(gpu, words) => out.push(Fetched::Segment(gpu, words)),
        }
    }
    out
}

#[test]
fn a_fetch_between_words_arrives_between_them() {
    let parts = [Part::Words(6), Part::Words(10), Part::Fetch(0x1000, 20), Part::Words(4)];
    assert_eq!(fetch(&parts, 64, 24), want(&parts));
    // Three segments in one send: the words before, the fetch, the words after.
    let steps = plan(&parts, 64, 24).unwrap();
    assert_eq!(steps, [Step::Slot, Step::Write(0, 0), Step::Write(1, 6), Step::Segment(0, 16),
                       Step::Fetch(0x1000, 20), Step::Write(3, 16), Step::Segment(16, 4), Step::Send]);
}

#[test]
fn slots_fill_and_sends_stay_inside_the_kernels_limit() {
    // Many draws: words, a fetch, words... far past one send and one slot.
    let mut parts = Vec::new();
    for i in 0..200u64 {
        parts.push(Part::Words(7 + i % 5));
        parts.push(Part::Fetch(0x10_0000 + i * 0x100, 20));
        if i % 7 == 0 {
            parts.push(Part::Fetch(0x20_0000 + i * 0x100, 4));
        }
    }
    parts.push(Part::Words(3));
    for max in [2, 3, 24] {
        for room in [16, 50, 4096] {
            assert_eq!(fetch(&parts, room, max), want(&parts), "room {room}, max {max}");
        }
    }
}

#[test]
fn a_fetch_first_and_fetches_back_to_back() {
    let parts = [Part::Fetch(0x40, 2), Part::Fetch(0x80, 3), Part::Words(5), Part::Fetch(0xc0, 1)];
    assert_eq!(fetch(&parts, 8, 24), want(&parts));
    assert_eq!(fetch(&parts, 8, 1), want(&parts));
}

#[test]
fn a_part_larger_than_a_slot_is_refused() {
    assert_eq!(plan(&[Part::Words(65)], 64, 24), None);
    // Empty word parts are nothing.
    let parts = [Part::Words(0), Part::Fetch(0x40, 2), Part::Words(0)];
    assert_eq!(fetch(&parts, 8, 24), want(&parts));
}
