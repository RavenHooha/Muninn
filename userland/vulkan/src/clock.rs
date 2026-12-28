//! The card's clock, measured every five seconds a program presents and
//! said in the log beside its frame rate: the firmware lowers it as the
//! card heats or draws too much, and a frame rate that slides is one
//! thing if the clock slid with it and another if it did not
//! (HDRPTest's went from 100 to 92 in ninety seconds, 2026-12-28).
//!
//! The measurement is `shader::clock`'s program, one thread of it, sent
//! behind a presented frame: some thirty-five microseconds of the card's
//! time in five seconds. What it stored is read when the next is sent.

use crate::device::{submit_words, Device, GetTickCount};
use crate::log;
use nvpush::gpfifo::compute::{barrier, grid_qmd, launch, Grid};
use shader::clock::{megahertz, program, REGISTERS, WORDS};

const EVERY_MS: u32 = 5000;

/// Where things are in the scratch page, past the draw parameters: the
/// program's six words, its constant buffer (the words' address), its
/// QMD.
const RESULT_AT: u64 = 0x800;
const SLOT0_AT: u64 = 0x900;
const QMD_AT: u64 = 0xa00;

#[derive(Default)]
pub struct Probe {
    /// When the last was sent, and whether one was.
    sent: Option<u32>,
    /// The program's card address, once placed.
    code: Option<u64>,
    /// Readings in a row that made no sense.
    bad: u32,
    /// The program could not be placed or sent, or its answers make no
    /// sense: not tried again.
    off: bool,
}

/// After a present: a measurement read and the next one sent, when five
/// seconds have passed.
pub fn presented(dev: &mut Device) {
    let now = unsafe { GetTickCount() };
    if dev.compute == 0 || dev.clock.off || dev.clock.sent.is_some_and(|t| now.wrapping_sub(t) < EVERY_MS) {
        return;
    }
    // Never a wait: the submission below takes the next ring slot, and
    // one still in use - the card far behind, or held at an event the
    // program sets after this present - would hold the present for it.
    if !dev.slot_free() {
        return;
    }
    let (cpu, gpu) = dev.scratch;
    let result = (cpu + RESULT_AT) as *mut u32;
    if dev.clock.sent.is_some() {
        let words: [u32; WORDS] = core::array::from_fn(|k| unsafe { core::ptr::read_volatile(result.add(k)) });
        match megahertz(&words) {
            Some((mhz, us)) => {
                log!("vulkan: the card's shader clock is {mhz} MHz (timed over {us} us)");
                dev.clock.bad = 0;
            }
            None => {
                log!("vulkan: the card's shader clock could not be read: {words:x?}");
                dev.clock.bad += 1;
                // The cycle counter is the last thing stored: not there
                // yet, and the words are still the last run's to write.
                if words[5] == 0 || dev.clock.bad >= 3 {
                    dev.clock.off = dev.clock.bad >= 3;
                    dev.clock.sent = Some(now);
                    return;
                }
            }
        }
    }
    if dev.clock.code.is_none() {
        let code: alloc::vec::Vec<u8> = program().iter().flat_map(|w| w.to_le_bytes()).collect();
        dev.clock.code = dev.place_code(&code);
    }
    let Some(code_va) = dev.clock.code else {
        dev.clock.off = true;
        return;
    };
    let mut cbs = [(0u64, 0u32); 8];
    cbs[0] = (gpu + SLOT0_AT, 256);
    let qmd = grid_qmd(&Grid {
        code_va, registers: REGISTERS, groups: [1; 3], local: [1; 3], shared_bytes: 0, barriers: false, cbs,
    });
    unsafe {
        for k in 0..WORDS {
            core::ptr::write_volatile(result.add(k), 0);
        }
        core::ptr::write_volatile((cpu + SLOT0_AT) as *mut u64, gpu + RESULT_AT);
        for (k, w) in qmd.iter().enumerate() {
            core::ptr::write_volatile(((cpu + QMD_AT) as *mut u32).add(k), *w);
        }
    }
    let mut w = launch(dev.compute, gpu + QMD_AT, None);
    w.extend_from_slice(&barrier(dev.compute));
    match submit_words(dev, &w) {
        Some(_) => dev.clock.sent = Some(now),
        None => dev.clock.off = true,
    }
}
