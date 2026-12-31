//! The fans, through the laptop's own firmware and a controller made of
//! memory: what `fan turbo` does there, before it does it here.

use crate::aml::{Machine, Namespace};
use crate::fan::{self, Curve, Fan, Mode};
use crate::asus;
use crate::cooling::{Boost, Clock, Fans, Look, Rule, STEPS};
use std::collections::BTreeMap;

/// Where the DSDT puts the controller: ERAM, and ERM2 with the curves.
const ERAM: u64 = 0xFEDD_8300;
const ERM2: u64 = 0xFEDD_8B00;

#[derive(Default)]
struct Controller {
    bytes: BTreeMap<u64, u8>,
    written: Vec<u64>,
    ports_written: Vec<u16>,
}

impl Machine for Controller {
    fn read_memory(&mut self, at: u64, w: u8) -> u64 {
        (0..w as u64).map(|i| (*self.bytes.get(&(at + i)).unwrap_or(&0) as u64) << (8 * i)).sum()
    }
    fn write_memory(&mut self, at: u64, w: u8, v: u64) {
        for i in 0..w as u64 {
            self.bytes.insert(at + i, (v >> (8 * i)) as u8);
            self.written.push(at + i);
        }
    }
    fn read_port(&mut self, _: u16, _: u8) -> u64 {
        0
    }
    fn write_port(&mut self, port: u16, _: u8, _: u64) {
        self.ports_written.push(port);
    }
}

/// Six curves, all different, where the controller keeps ASUS's: balanced
/// at 0xA0, silent at 0xC0, turbo at 0xE0, the card's sixteen bytes on.
fn curve(fan: Fan, mode: Mode) -> Curve {
    let k = mode as u8 * 4 + fan as u8;
    Curve {
        degrees: core::array::from_fn(|i| 40 + k + 7 * i as u8),
        percent: core::array::from_fn(|i| 5 + k + 11 * i as u8),
    }
}

fn laptop() -> (Namespace, Controller) {
    let mut space = Namespace::new();
    space.provide();
    let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../../acpi-2026-12-19");
    space.load(std::fs::read(format!("{dir}/DSDT0.AML")).unwrap());
    for i in 1..=19 {
        space.load(std::fs::read(format!("{dir}/SSDT{i}.AML")).unwrap());
    }
    space.settle();
    let mut c = Controller::default();
    for (mode, base) in [(Mode::Balanced, 0xA0), (Mode::Silent, 0xC0), (Mode::Turbo, 0xE0)] {
        for fan in Fan::BOTH {
            let v = curve(fan, mode);
            for (i, b) in v.degrees.iter().chain(&v.percent).enumerate() {
                c.bytes.insert(ERM2 + base + 16 * fan as u64 + i as u64, *b);
            }
        }
    }
    // 95 degrees; the processor's fan 400 a turn's count, the card's 500.
    c.bytes.insert(ERAM + 0x58, 95);
    c.write_memory(ERAM + 0x68, 2, 400);
    c.write_memory(ERAM + 0x66, 2, 500);
    c.written.clear();
    (space, c)
}

#[test]
fn asus_own_curves_are_read_by_fan_and_mode() {
    let (mut space, mut c) = laptop();
    for fan in Fan::BOTH {
        for mode in Mode::ALL {
            assert_eq!(fan::factory(&mut space, &mut c, fan, mode), Ok(curve(fan, mode)), "{fan:?} {mode:?}");
        }
    }
    assert!(c.written.is_empty(), "looking wrote {:x?}", c.written);
}

#[test]
fn a_mode_is_followed_and_nothing_else_is_written() {
    for mode in Mode::ALL {
        let (mut space, mut c) = laptop();
        let want = [curve(Fan::Processor, mode), curve(Fan::Card, mode)];
        assert_eq!(fan::follow(&mut space, &mut c, mode), Ok(want));
        // The thirty-two bytes of the curves in use, and the byte with
        // FMAE in it, which has the controller follow them.
        let mut at = c.written.clone();
        at.sort();
        at.dedup();
        let mut allowed: Vec<u64> = (0..0x20).map(|i| ERM2 + i).collect();
        allowed.insert(0, ERAM + 0xCA);
        assert_eq!(at, allowed, "{:x?}", at);
        assert_eq!(c.bytes[&(ERAM + 0xCA)], 1 << 2);
    }
}

#[test]
fn a_controller_that_keeps_no_curve_is_left_alone() {
    let (mut space, mut c) = laptop();
    // The card's turbo gone, the processor's still there: neither written.
    for i in 0..16 {
        c.bytes.insert(ERM2 + 0xF0 + i, 0);
    }
    assert!(fan::follow(&mut space, &mut c, Mode::Turbo).is_err());
    assert!(c.written.is_empty());
    for (i, b) in [(7, 200u8), (0, 109), (15, 10), (8, 90)] {
        let mut v = curve(Fan::Card, Mode::Turbo);
        if i < 8 { v.degrees[i] = b } else { v.percent[i - 8] = b }
        assert!(!v.sane(), "{v:?}");
    }
}

/// What the laptop's controller answered on 2026-12-28, which the test
/// above had no way to make up: 254 percent.
#[test]
fn the_laptops_own_turbo_is_followed() {
    let (mut space, mut c) = laptop();
    let own: [[u8; 16]; 2] = [
        [52, 56, 60, 64, 68, 72, 76, 76, 21, 23, 30, 38, 47, 55, 100, 100],
        [0x2c, 0x31, 0x36, 0x3b, 0x40, 0x45, 0x4a, 0x4a, 0x11, 0x1a, 0x21, 0x29, 0x33, 0x3b, 0x64, 0xfe],
    ];
    for (i, b) in own.iter().flatten().enumerate() {
        c.bytes.insert(ERM2 + 0xE0 + i as u64, *b);
    }
    let [processor, card] = fan::follow(&mut space, &mut c, Mode::Turbo).unwrap();
    assert_eq!(processor.percent, [21, 23, 30, 38, 47, 55, 100, 100]);
    assert_eq!(card.degrees, [44, 49, 54, 59, 64, 69, 74, 74]);
    assert_eq!(card.percent, [17, 26, 33, 41, 51, 59, 100, 100]);
    assert_eq!(c.bytes[&(ERM2 + 0x1F)], 100);
}

#[test]
fn the_gauges_are_where_the_firmware_reads_them() {
    let (mut space, mut c) = laptop();
    let g = fan::gauges(&space).unwrap();
    assert_eq!(g, fan::Gauges {
        degrees: ERAM + 0x58,
        turn: [ERAM + 0x68, ERAM + 0x66],
        table: ERAM + 6,
        handed: (ERAM + 0xCA, 2),
        curves: [[ERM2, ERM2 + 8], [ERM2 + 16, ERM2 + 24]],
    });
    let r = g.read(&mut c);
    assert_eq!((r.degrees, r.rpm), (95, [5390, 4312]));
    // The firmware's own answer: nothing until it is told of the
    // controller, and then the same speeds in hundreds.
    let speed = |space: &mut Namespace, c: &mut Controller, id| asus::read(space, c, id).ok().unwrap();
    assert!(!speed(&mut space, &mut c, asus::CPU_FAN).present());
    fan::announce(&mut space, &mut c);
    assert_eq!(speed(&mut space, &mut c, asus::CPU_FAN).raw, 0x1_0000 | 53);
    assert_eq!(speed(&mut space, &mut c, asus::GPU_FAN).raw, 0x1_0000 | 43);
    assert_eq!(speed(&mut space, &mut c, asus::CPU_DEGREES).raw, 0x1_0000 | 95);
}

/// Handing a curve over is taken back by the one bit, and its byte's
/// other seven are the controller's.
#[test]
fn a_curve_handed_over_is_taken_back() {
    let (mut space, mut c) = laptop();
    let g = fan::gauges(&space).unwrap();
    c.bytes.insert(ERAM + 0xCA, 0b0101_0010);
    fan::follow(&mut space, &mut c, Mode::Turbo).unwrap();
    assert_eq!(c.bytes[&(ERAM + 0xCA)], 0b0101_0110);
    assert!(g.read(&mut c).handed);
    c.written.clear();
    g.follow_handed(&mut c, false);
    assert_eq!((c.bytes[&(ERAM + 0xCA)], c.written.clone()), (0b0101_0010, vec![ERAM + 0xCA]));
    assert!(!g.read(&mut c).handed);
    g.follow_handed(&mut c, true);
    assert_eq!(c.bytes[&(ERAM + 0xCA)], 0b0101_0110);
}

/// All they have goes where the firmware puts a curve, bit for bit what its
/// method would write, and what was there comes back.
#[test]
fn all_they_have_and_back() {
    let (mut space, mut c) = laptop();
    let g = fan::gauges(&space).unwrap();
    let quiet = fan::follow(&mut space, &mut c, Mode::Silent).unwrap();
    assert_eq!(g.curves(&mut c), quiet);
    c.written.clear();
    assert!(g.hand_over(&mut c, &[fan::FULL; 2]));
    assert!(c.written.iter().all(|at| (ERM2..ERM2 + 0x20).contains(at) || *at == ERAM + 0xCA), "{:x?}", c.written);
    assert!(g.read(&mut c).handed && fan::FULL.sane());
    for f in Fan::BOTH {
        assert_eq!(fan::held(&mut space, &mut c, f), Some(fan::FULL));
    }
    assert!(g.hand_over(&mut c, &quiet));
    assert_eq!(fan::held(&mut space, &mut c, Fan::Card), Some(quiet[1]));
}

#[test]
fn a_core_is_held_between_its_two_clocks() {
    use crate::cppc::{hold_at, Scale};
    let s = Scale::read(0xA6_70_2A_0D).unwrap();
    assert_eq!(s, Scale { highest: 0xA6, nominal: 0x70, lowest: 0x0D });
    assert_eq!((s.step(3294, 3294), s.step(1, 3294), s.step(9999, 3294)), (0x70, 0x70, 0xA6));
    let step = s.step(4200, 3294);
    assert!(step > 0x70 && step < 0xA6 && (4150..=4200).contains(&s.mhz(step, 3294)));
    assert_eq!(hold_at(0x8E), 0x8E8E);
    assert_eq!((Scale::read(0), Scale::read(0x10_20_00_05)), (None, None));
}

const fn at(processor: u32, card: Option<u32>, power: Option<u64>) -> Look {
    Look { processor, card, power }
}
const DESK: Look = at(71, Some(65), Some(85));
const GAME: Look = at(95, Some(86), Some(300));
const BETWEEN: Look = at(80, Some(76), Some(170));

/// Quiet at a desk, all they have when something is hot, quiet again a
/// while after, and no back and forth in between.
#[test]
fn a_curve_gives_way_to_work() {
    let mut k = Fans::default();
    for _ in 0..100 { assert_eq!(k.look(DESK), None) }
    // One busy moment is not work.
    assert_eq!(k.look(GAME), None);
    assert_eq!(k.look(DESK), None);
    assert_eq!(k.look(GAME), None);
    assert_eq!(k.look(GAME), Some(Rule::Full));
    for _ in 0..100 { assert_eq!(k.look(GAME), None) }
    for _ in 0..100 { assert_eq!(k.look(BETWEEN), None) }
    for _ in 0..14 { assert_eq!(k.look(DESK), None) }
    assert_eq!(k.look(BETWEEN), None);
    for _ in 0..14 { assert_eq!(k.look(DESK), None) }
    assert_eq!(k.look(DESK), Some(Rule::Curve));
    for _ in 0..100 { assert_eq!(k.look(BETWEEN), None) }
    // Any one of the three is enough, and what cannot be read is no work.
    // Work is enough by itself: it is warm soon, and the controller left to
    // judge that was minutes late.
    let busy = at(50, None, Some(200));
    for (one, rule) in [(at(85, None, None), Rule::Full), (at(50, Some(78), None), Rule::Full), (busy, Rule::Full)] {
        let mut k = Fans::default();
        assert_eq!((k.look(one), k.look(one)), (None, Some(rule)));
        for _ in 0..100 { assert_eq!(k.look(one), None) }
        assert_eq!((k.look(GAME), k.look(GAME)).1, (rule != Rule::Full).then_some(Rule::Full));
        for _ in 0..100 { assert_eq!(k.look(busy), None) }
    }
    // At boot it begins as the controller's.
    let mut k = Fans::new(Rule::Controller);
    for _ in 0..14 { assert_eq!(k.look(DESK), None) }
    assert_eq!(k.look(DESK), Some(Rule::Curve));
}

/// Boost goes when the card has been hot for ten seconds, and is back ten
/// seconds after the card has cooled.
#[test]
fn boost_gives_way_to_the_card() {
    let mut b = Boost::default();
    let hot = |c| at(81, Some(c), Some(170));
    for _ in 0..100 { assert_eq!(b.look(at(91, Some(84), Some(400)), true), None) }
    for _ in 0..4 { assert_eq!(b.look(hot(86), true), None) }
    assert_eq!(b.look(hot(84), true), None);
    for _ in 0..4 { assert_eq!(b.look(hot(86), true), None) }
    assert_eq!(b.look(hot(85), true), Some(false));
    for _ in 0..100 { assert_eq!(b.look(hot(86), false), None) }
    for _ in 0..100 { assert_eq!(b.look(hot(76), false), None) }
    for _ in 0..4 { assert_eq!(b.look(DESK, false), None) }
    assert_eq!(b.look(DESK, false), Some(true));
    // No card to read is no card to make room for.
    let mut b = Boost::default();
    for _ in 0..100 { assert_eq!(b.look(at(91, None, None), true), None) }
    let mut b = Boost::default();
    for _ in 0..4 { assert_eq!(b.look(at(79, None, None), false), None) }
    assert_eq!(b.look(at(79, None, None), false), Some(true));
}

/// The processor at its own limit comes down a clock at a time, six seconds
/// for each, as far as no boost at all; and comes back up a clock at a time
/// once it has been well under the limit for ten. Between the two it stays
/// where it is.
#[test]
fn the_clock_comes_down_a_step_at_a_time() {
    let mut c = Clock::default();
    let (hot, warm, cool) = (at(94, Some(64), Some(280)), at(88, Some(64), Some(200)), at(84, None, Some(150)));
    // Not for a moment at the limit.
    assert_eq!((c.look(hot), c.look(hot), c.look(warm), c.look(hot), c.look(hot)), (None, None, None, None, None));
    for step in 1..=STEPS.len() + 1 {
        assert_eq!(c.look(hot), Some(step));
        assert_eq!((c.look(hot), c.look(hot)), (None, None));
    }
    // No lower than no boost.
    for _ in 0..100 { assert_eq!(c.look(hot), None) }
    for _ in 0..100 { assert_eq!(c.look(warm), None) }
    for step in (0..=STEPS.len()).rev() {
        for _ in 0..4 { assert_eq!(c.look(cool), None) }
        assert_eq!(c.look(cool), Some(step));
    }
    for _ in 0..100 { assert_eq!(c.look(cool), None) }
    // A processor that cannot be read is a reason for neither.
    let mut c = Clock::default();
    for _ in 0..100 { assert_eq!(c.look(at(0, Some(64), None)), None) }
    assert_eq!(c.step(), 0);
}

/// The card slows down after five still seconds and not before, and the
/// desktop's own frame a second does not keep it awake.
#[test]
fn the_card_slows_with_nothing_to_do() {
    use crate::cardpower::{Burst, Pace};
    let mut p = Pace::default();
    for _ in 0..4 { assert!(!p.look(0, false, 2)) }
    assert!(p.look(0, false, 2));
    // Any one of the three starts it over: something submitted, something
    // still running, the desktop drawing away.
    for (asked, working, frames) in [(1, false, 0), (0, true, 0), (0, false, 10)] {
        let mut p = Pace::default();
        for _ in 0..4 { assert!(!p.look(0, false, 0)) }
        assert!(!p.look(asked, working, frames));
        for _ in 0..4 { assert!(!p.look(0, false, 0)) }
        assert!(p.look(0, false, 0));
    }
    // A window dragged at the panel's rate wakes it at the fourth frame;
    // frames 40 ms apart, a fast typist's, do not.
    let mut b = Burst::default();
    let woke = (0..20u64).position(|i| b.frame(5000 + i * 6));
    assert_eq!(woke, Some(3));
    let mut b = Burst::default();
    assert!((0..200u64).all(|i| !b.frame(5000 + i * 40)));
}

#[test]
fn the_laptops_c2_is_a_port() {
    let (space, _) = laptop();
    assert_eq!(crate::cstates::second(&space), Some(crate::cstates::Deeper { port: 0x414, latency: 18 }));
}

#[test]
fn not_supported_is_not_present() {
    let (mut space, mut c) = laptop();
    let a = asus::read(&mut space, &mut c, 0x0006_0023).ok().unwrap();
    assert_eq!(a.raw, asus::UNSUPPORTED);
    assert!(!a.present());
}
