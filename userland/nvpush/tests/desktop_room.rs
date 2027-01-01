//! The desktop's push budgets (kernel/src/deskplan.rs) on the build
//! machine: the largest frame the compositor can ask for - every pane
//! there can be, each with its frame - built from the same streams the
//! compositor builds, and held to the pages it is written into. The
//! compositor checks the same thing every frame and stops the desktop
//! rather than submit a frame cut short; this is so that it never has
//! to, found out here and not on the laptop.

extern crate alloc;

#[path = "../../../kernel/src/deskplan.rs"]
#[allow(dead_code)]
mod deskplan;

use deskplan::{span, PANES_MOST};
use nvpush::gpfifo::{self, draw};
use nvpush::gpfifo::draw::Blend;

/// Addresses as high as any the desktop names: a stream's length does
/// not depend on them, and this says so by being checked below.
const HIGH: u64 = 0xff_ffff_f000;

fn target() -> gpfifo::ClearTarget {
    gpfifo::ClearTarget { va: HIGH, pitch: 16384, height: 1440 }
}

/// One coloured draw as `Rig::coloured_stream` asks for it: clipped to
/// the damage, as every draw of a frame is.
fn coloured(blend: Blend, vertices: u32) -> usize {
    draw::coloured(&draw::ColouredQuad {
        scissor: Some([1, 2, 2558, 1438]),
        class_engine: 0x1234,
        target: target(),
        width: 2560,
        height: 1440,
        zero_va: HIGH,
        vertex_buffer_va: HIGH,
        vs_va: HIGH,
        vs_registers: 8,
        vs_prefetch: 64,
        fs_va: HIGH,
        fs_registers: 8,
        fs_prefetch: 64,
        blend,
        vertices,
        semaphore_va: HIGH,
        payload: 0,
    }).len()
}

/// And one textured draw, as `Rig::textured_stream` does.
fn textured(blend: Blend, vertices: u32) -> usize {
    draw::textured(&draw::TexturedQuad {
        scissor: Some([1, 2, 2558, 1438]),
        class_engine: 0x1234,
        target: target(),
        width: 2560,
        height: 1440,
        zero_va: HIGH,
        vertex_buffer_va: HIGH,
        vs_va: HIGH,
        vs_registers: 8,
        vs_prefetch: 64,
        fs_va: HIGH,
        fs_registers: 8,
        fs_prefetch: 64,
        tic_pool_va: HIGH,
        tsc_pool_va: HIGH,
        descriptor_va: HIGH,
        descriptor_slot: 3,
        tic_limit: deskplan::texture::tic::MOST,
        blend,
        vertices,
        semaphore_va: HIGH,
        payload: 0,
    }).len()
}

/// A pane with its frame, in words: the chrome, the corners, the
/// content, the title and the close box. A terminal's content is the
/// longest there is - blended by a constant, as a window with one weight
/// over all of it is; a window blended by its own pixels' alpha is
/// shorter, and one laid down whole shorter still (checked below).
fn framed_pane() -> usize {
    coloured(Blend::Constant(0.92), 36)
        + textured(Blend::Alpha, 12)
        + textured(Blend::Constant(0.88), 6)
        + textured(Blend::Alpha, 6)
        + coloured(Blend::Off, 6)
}

/// A window with no frame is its content and nothing else: laid down
/// whole, or - a menu with a shadow round it - blended by its own alpha.
fn bare_pane() -> usize {
    textured(Blend::Off, 6).max(textured(Blend::Premultiplied, 6))
}

/// What follows the panes every frame: the pointer, the heartbeat, and
/// the time the drawing was done.
fn tail() -> usize {
    textured(Blend::Alpha, 6) + coloured(Blend::Off, 6)
        + nvpush::report::timestamp(0x1234, HIGH, nvpush::report::location::ALL).len()
}

#[test]
fn the_largest_frame_fits_the_panes_push_pages() {
    let words = PANES_MOST * framed_pane() + tail();
    let room = (span::PANE_PUSH_BYTES / 4) as usize;
    println!("a pane with its frame is {} words, one with none {}; {} panes and the tail are {} of {}",
             framed_pane(), bare_pane(), PANES_MOST, words, room);
    assert!(words <= room, "{PANES_MOST} panes need {words} words and the pages hold {room}");
    // And not by a hair: a method added to a stream should not be what
    // stops the desktop.
    assert!(words + words / 10 <= room, "{words} of {room} words leaves under a tenth spare");
}

#[test]
fn the_largest_background_pass_fits_its_slice() {
    // The times, a copy for every pane's surface, the wait for the last
    // of them, the caches, and the wallpaper.
    let copy = gpfifo::ce_blit_rect(0x5678, HIGH, HIGH, 16384, 10240, 1440, HIGH, 0).len();
    let words = gpfifo::release_timed(HIGH, 1).len() * 2
        + PANES_MOST * copy
        + gpfifo::acquire(HIGH, 0).len()
        + draw::invalidate_caches_no_wfi(0x1234).len()
        + textured(Blend::Off, 6).max(coloured(Blend::Off, 6));
    let room = (span::BACKGROUND_PUSH_BYTES / 4) as usize;
    println!("the background pass is {words} of {room} words at most, {copy} a copy");
    assert!(words <= room, "{PANES_MOST} copies and the wallpaper need {words} words of {room}");
}

/// A stream is as long whatever it is told to draw and wherever: the
/// budget above is every frame's, not one frame's.
#[test]
fn a_streams_length_does_not_depend_on_its_numbers() {
    let low = draw::textured(&draw::TexturedQuad {
        scissor: Some([0, 0, 1, 1]),
        class_engine: 1,
        target: gpfifo::ClearTarget { va: 0x1000, pitch: 64, height: 1 },
        width: 1,
        height: 1,
        zero_va: 0,
        vertex_buffer_va: 0,
        vs_va: 0,
        vs_registers: 0,
        vs_prefetch: 0,
        fs_va: 0,
        fs_registers: 0,
        fs_prefetch: 0,
        tic_pool_va: 0,
        tsc_pool_va: 0,
        descriptor_va: 0,
        descriptor_slot: 0,
        tic_limit: 0,
        blend: Blend::Constant(0.5),
        vertices: 6,
        semaphore_va: 0,
        payload: 0,
    }).len();
    assert_eq!(low, textured(Blend::Constant(0.88), 36));
    // The blends, longest first; and a clip costs the same four words on
    // both kinds of draw.
    assert!(textured(Blend::Constant(1.0), 6) > textured(Blend::Alpha, 6));
    assert!(textured(Blend::Alpha, 6) > textured(Blend::Off, 6));
    // A window seen through by its own pixels is as long as any other
    // blend by the pixel, and no longer than the terminal's the budget
    // is made from: a see-through window costs the frame no room.
    assert_eq!(textured(Blend::Premultiplied, 6), textured(Blend::Alpha, 6));
    assert!(bare_pane() <= framed_pane());
    assert!(coloured(Blend::Constant(1.0), 6) > coloured(Blend::Off, 6));
}
