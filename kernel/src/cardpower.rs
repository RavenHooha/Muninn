//! How fast the card runs when nobody asks anything of it.
//!
//! The card sits at 71 to 75 degrees at an idle desktop (2026-12-28), and
//! until now nothing here had ever said a word to it about power: the
//! firmware and the card's own power controller are left to decide. This
//! is what asks them what they decided, what times the card to see whether
//! that is so, and the levers NVIDIA's headers describe for a driver that
//! knows the card is idle. Which of them works is a question for the card:
//! `gpu power` reads, `gpu power <lever>` pulls one, `gpu power watch <s>`
//! writes down what follows.
//!
//! The numbers are from NVIDIA's open kernel modules (MIT): ctrl2080perf.h
//! and ctrl2080internal.h of 535.183.01, and for the reads of the P-state
//! and the power source, which that release left out, 620.85.02's. A
//! firmware that knows no such control says so and does nothing.

use crate::commands::Firmware;
use crate::gsp::alloc::OUR_SUBDEVICE;
use alloc::format;
use alloc::string::String;

/// `NV2080_CTRL_CMD_PERF_GET_CURRENT_PSTATE`: one word, bit n for Pn.
const GET_CURRENT_PSTATE: u32 = 0x2080_2068;
/// `NV2080_CTRL_CMD_PERF_GET_POWERSTATE` and `_SET_`: 0 mains, 1 battery.
const GET_POWER_SOURCE: u32 = 0x2080_205a;
const SET_POWER_SOURCE: u32 = 0x2080_205b;
/// `NV2080_CTRL_CMD_PERF_SET_AUX_POWER_STATE`: the ceiling a laptop's
/// firmware asks for through ACPI, 0 (D1, none) to 4 (D5, the slowest).
const SET_CEILING: u32 = 0x2080_2092;
/// `NV2080_CTRL_CMD_INTERNAL_PERF_GET_AUX_POWER_STATE`: asked of the
/// firmware's own subdevice.
const GET_CEILING: u32 = 0x2080_0a81;
/// `NV2080_CTRL_CMD_PERF_GPU_IS_IDLE`: { prevPstate, action }, 1 for idle
/// and 2 for not.
const GPU_IS_IDLE: u32 = 0x2080_2089;
/// `NV2080_CTRL_CMD_PERF_AGGRESSIVE_PSTATE_NOTIFY`: { NvBool bGpuIsIdle,
/// NvBool bRestoreToMax, NvU64 idleTimeUs at 8, NvU64 busyTimeUs at 16 }.
/// Idle holds the card to its lowest P-state; not idle lets it go.
const AGGRESSIVE_NOTIFY: u32 = 0x2080_208f;
const AGGRESSIVE_BYTES: usize = 24;

/// The P-state in the one-bit-each answer: Some(8) for P8.
const fn pstate(word: u32) -> Option<u32> {
    if word.is_power_of_two() && word < 1 << 16 { Some(word.trailing_zeros()) } else { None }
}
const _: () = assert!(matches!(pstate(1), Some(0)) && matches!(pstate(0x100), Some(8)));
const _: () = assert!(pstate(0).is_none() && pstate(3).is_none() && pstate(1 << 16).is_none());

fn aggressive(idle: bool) -> [u8; AGGRESSIVE_BYTES] {
    let mut p = [0u8; AGGRESSIVE_BYTES];
    p[0] = idle as u8;
    p[1] = !idle as u8;
    // The share of the last second that went to each.
    p[if idle { 8 } else { 16 }..][..8].copy_from_slice(&1_000_000u64.to_le_bytes());
    p
}

fn word(fw: &mut Firmware, internal: bool, cmd: u32) -> Result<u32, String> {
    let (status, a) = if internal { fw.internal_control(cmd, &[0; 4]) }
        else { fw.control(OUR_SUBDEVICE, cmd, &[0; 4]) };
    match (status, a.first_chunk::<4>()) {
        (0, Some(w)) => Ok(u32::from_le_bytes(*w)),
        (0, None) => Err("no answer in the reply".into()),
        (s, _) => Err(crate::commands::status_name(s)),
    }
}

fn pstate_said(r: Result<u32, String>) -> String {
    match r {
        Ok(w) => pstate(w).map_or_else(|| format!("P-state word {:#x}", w), |p| format!("P{}", p)),
        Err(why) => format!("P-state unread, {}", why),
    }
}

/// One line: the P-state, how fast the card fills its own memory from
/// idle and once it has been at it, and how hot everything is. The fill
/// is the check on the P-state's word, and it wakes the card for well
/// under a millisecond.
fn line() -> String {
    // The speed first: asking the firmware may wake something.
    let speed = match crate::gpu::own_fill_speed() {
        Ok((first, best)) => format!("fills its memory at {} MB/s at first, {} at best", first, best),
        Err(why) => format!("fill not timed, {}", why),
    };
    let p = crate::commands::with_firmware(|fw| pstate_said(word(fw, false, GET_CURRENT_PSTATE)))
        .unwrap_or_else(|| "no firmware to ask".into());
    format!("{}; {}; {}", p, speed, crate::gpu::heat())
}

fn state() {
    let said = crate::commands::with_firmware(|fw| {
        let source = match word(fw, false, GET_POWER_SOURCE) {
            Ok(0) => "mains".into(),
            Ok(1) => "battery".into(),
            Ok(n) => format!("{}?", n),
            Err(why) => why,
        };
        let ceiling = word(fw, true, GET_CEILING).map_or_else(|why| why, |n| format!("D{}", n + 1));
        format!("it believes its power is from: {}; the laptop's ceiling: {}", source, ceiling)
    });
    crate::log_println!("  gpu power: {}", said.unwrap_or_else(|| "no firmware to ask".into()));
    crate::log_println!("  gpu power: {}", line());
}

/// Every five seconds, for `seconds`.
fn watch(seconds: u32) {
    let began = crate::time::cycles();
    loop {
        let gone = crate::time::us_since(began) / 1_000_000;
        crate::log_println!("  gpu power {:>3} s: {}", gone, line());
        if gone >= seconds as u64 {
            return;
        }
        let until = crate::time::cycles() + crate::time::ms(5000);
        crate::thread::arm(crate::thread::Wait::Until(until));
        crate::thread::sleep();
        crate::thread::disarm();
    }
}

/// `gpu power [watch <seconds> | cap | uncap | idle | busy | ceiling
/// <1-5> | mains | battery]`.
pub fn command(words: &[&str]) {
    let number = words.get(1).and_then(|w| w.parse::<u32>().ok());
    let pull = |what: &str, cmd: u32, params: &[u8]| {
        let status = crate::commands::with_firmware(|fw| fw.control(OUR_SUBDEVICE, cmd, params).0);
        crate::log_println!("  gpu power: {} - {}", what,
            status.map_or_else(|| "no firmware to ask".into(), crate::commands::status_name));
    };
    match (words.first().copied(), number) {
        (None, _) => state(),
        (Some("watch"), Some(s)) => watch(s.min(600)),
        (Some("cap"), _) => pull("held to its lowest P-state", AGGRESSIVE_NOTIFY, &aggressive(true)),
        (Some("uncap"), _) => pull("let go of, back to full", AGGRESSIVE_NOTIFY, &aggressive(false)),
        (Some("idle"), _) => pull("told it is idle", GPU_IS_IDLE, &[0, 0, 0, 0, 1, 0, 0, 0]),
        (Some("busy"), _) => pull("told it is not idle", GPU_IS_IDLE, &[0, 0, 0, 0, 2, 0, 0, 0]),
        (Some("ceiling"), Some(d @ 1..=5)) =>
            pull(&format!("the laptop's ceiling set to D{}", d), SET_CEILING, &(d - 1).to_le_bytes()),
        (Some("mains"), _) => pull("told it runs on mains", SET_POWER_SOURCE, &0u32.to_le_bytes()),
        (Some("battery"), _) => pull("told it runs on battery", SET_POWER_SOURCE, &1u32.to_le_bytes()),
        _ => crate::println!("  gpu power [watch <seconds> | cap | uncap | idle | busy | ceiling <1-5> | mains | battery]"),
    }
}
