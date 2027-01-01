//! The sound controller's power, through the laptop's own firmware and a
//! processor made of memory: what is written where, before it is written
//! there.

use crate::aml::{Machine, Namespace};
use crate::soundpower::{self, Inner, Pair, CLOCK, CLOCK_ASK, GATE, GATE_STATUS, STALL};
use std::collections::BTreeMap;

/// Where the stand-in puts configuration space, which the firmware reads
/// out of its own notes (`M083`) and does not assume.
const ECAM: u64 = 0xF000_0000;
/// `M083`: the firmware's note of where configuration space is.
const M083: u64 = 0x7907_B01C;
/// The register pair in the first device on the bus through which the
/// processor's inner registers are reached: which one, and its value.
const WHICH: u64 = ECAM + 0xB8;
const VALUE: u64 = ECAM + 0xBC;
/// The same for the pair the firmware keeps for the management unit. Its
/// address is written into the table as it stands.
const UNIT_WHICH: u64 = 0xE000_00C4;
const UNIT_VALUE: u64 = 0xE000_00C8;

/// The other gate, in the management unit's own registers, for a machine
/// the firmware says has no coprocessor to ask.
const UNIT_GATE: u32 = 0x0900_E784;
/// The management unit's letterbox: the message, its answer, its argument.
const MESSAGE: u32 = 0x03B1_0528;
const ANSWER: u32 = 0x03B1_0578;
const ARGUMENT: u32 = 0x03B1_0998;

/// A processor whose inner registers are a table, with a coprocessor that
/// does as it is told at once.
#[derive(Default)]
pub struct Processor {
    bytes: BTreeMap<u64, u8>,
    inner: BTreeMap<u32, u32>,
    which: u32,
    unit_which: u32,
    /// Every inner register written, in order, with what was written.
    pub written: Vec<(u32, u32)>,
    /// Every message the management unit was sent, with its argument.
    pub messages: Vec<(u32, u32)>,
    /// A register that reads this whatever is written to it.
    pub stuck: Option<(u32, u32)>,
    read: Vec<u32>,
}

impl Processor {
    fn poke(&mut self, at: u64, w: u8, v: u64) {
        for i in 0..w as u64 {
            self.bytes.insert(at + i, (v >> (8 * i)) as u8);
        }
    }

    fn write_inner(&mut self, which: u32, v: u32) {
        self.written.push((which, v));
        self.inner.insert(which, v);
        match which {
            // Asked for 1 it says 0x0101 and asked for 2, 0x0202: what the
            // firmware waits to read.
            CLOCK => drop(self.inner.insert(CLOCK, v | v << 8)),
            // 7 is on, which reads 0; anything else off, which reads 10.
            GATE => drop(self.inner.insert(GATE_STATUS, if v == 7 { 0 } else { 0x0A })),
            MESSAGE => {
                let argument = self.inner.get(&ARGUMENT).copied().unwrap_or(0);
                self.messages.push((v, argument));
                self.inner.insert(ANSWER, 1);
            }
            _ => {}
        }
    }

    pub fn inner(&self, which: u32) -> u32 {
        match self.stuck {
            Some((stuck, v)) if stuck == which => v,
            _ => self.inner.get(&which).copied().unwrap_or(0),
        }
    }

    /// How often the firmware read a register.
    pub fn reads_of(&self, which: u32) -> usize {
        self.read.iter().filter(|r| **r == which).count()
    }

    pub fn set_inner(&mut self, which: u32, v: u32) {
        self.inner.insert(which, v);
    }
}

impl Inner for Processor {
    fn read(&mut self, which: u32) -> u32 {
        self.read.push(which);
        self.inner(which)
    }
    fn write(&mut self, which: u32, value: u32) {
        self.write_inner(which, value);
    }
}

impl Machine for Processor {
    fn read_memory(&mut self, at: u64, w: u8) -> u64 {
        match at {
            WHICH => self.which as u64,
            VALUE => Inner::read(self, self.which) as u64,
            UNIT_WHICH => self.unit_which as u64,
            UNIT_VALUE => self.inner(self.unit_which) as u64,
            _ => (0..w as u64).map(|i| (*self.bytes.get(&(at + i)).unwrap_or(&0) as u64) << (8 * i)).sum(),
        }
    }
    fn write_memory(&mut self, at: u64, w: u8, v: u64) {
        match at {
            WHICH => self.which = v as u32,
            VALUE => self.write_inner(self.which, v as u32),
            UNIT_WHICH => self.unit_which = v as u32,
            UNIT_VALUE => self.write_inner(self.unit_which, v as u32),
            _ => self.poke(at, w, v),
        }
    }
    fn read_port(&mut self, _: u16, _: u8) -> u64 {
        0
    }
    fn write_port(&mut self, _: u16, _: u8, _: u64) {}
}

/// The laptop's tables, and a processor with the bridge at 00:08.1 leading
/// to bus `bus`, where AMD's coprocessor is function 5 of the first device.
/// Bus 0 is a bridge with nothing behind it.
pub fn laptop(bus: u8) -> (Namespace, Processor) {
    let mut space = Namespace::new();
    space.provide();
    let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../../acpi-2026-12-19");
    space.load(std::fs::read(format!("{dir}/DSDT0.AML")).unwrap());
    for i in 1..=19 {
        space.load(std::fs::read(format!("{dir}/SSDT{i}.AML")).unwrap());
    }
    space.settle();
    let mut p = Processor::default();
    p.poke(M083, 4, ECAM);
    p.poke(ECAM + (8 << 15) + (1 << 12) + 0x19, 1, bus as u64);
    p.poke(ECAM + ((bus as u64) << 20) + (5 << 12), 4, 0x15E2_1022);
    (space, p)
}

fn run(space: &mut Namespace, p: &mut Processor, name: &str) {
    let node = space.find(name).unwrap_or_else(|| panic!("no {name}"));
    space.run_method(node, &[], p).unwrap_or_else(|e| panic!("{name}: {}", e.text()));
}

/// The firmware reaches an inner register through a bank field whose bank
/// is the method's fourth argument. Taken as zero, every one of its reads
/// and writes went to inner register 0.
#[test]
fn an_inner_register_is_reached_by_the_address_asked_for() {
    let (mut space, mut p) = laptop(6);
    p.set_inner(STALL, 0x55);
    let read = space.find("\\M249").unwrap();
    let write = space.find("\\M250").unwrap();
    use crate::aml::Value::Int;
    let got = space.run_method(read, &[Int(0), Int(0), Int(0), Int(STALL as u64)], &mut p).unwrap();
    assert_eq!(space.as_int(&got), 0x55);
    space.run_method(write, &[Int(0), Int(0), Int(0), Int(GATE as u64), Int(7)], &mut p).unwrap();
    assert_eq!(p.written, [(GATE, 7)]);
}

/// With no bus behind the bridge the firmware leaves the coprocessor alone -
/// and does not go on to the management unit's gate either, which is the
/// "otherwise" of a test that passed. It was run, as the "otherwise" of the
/// last test inside, which is the last thing in the block and had none.
#[test]
fn an_otherwise_belongs_to_its_own_if() {
    let (mut space, mut p) = laptop(0);
    run(&mut space, &mut p, "\\_SB.PCI0.GP17.AZAL._PS3");
    run(&mut space, &mut p, "\\_SB.PCI0.GP17.ACP._PS3");
    assert!(p.written.iter().all(|(which, _)| ![UNIT_GATE, CLOCK, GATE].contains(which)), "{:x?}", p.written);
    // The clock is still given up: that is asked of the management unit.
    assert_eq!(p.messages, [(0x66, 0)]);
}

/// The bridge the controller is behind, and where it is behind it.
const BRIDGE: Option<(u8, u8)> = Some((8, 1));

fn pair(space: &Namespace) -> Pair {
    soundpower::pair(space, BRIDGE, 0, 6).expect("the controller, by its place on the bus")
}

/// Only what the firmware gates with, the management unit's letterbox and
/// nothing else may be written, and every write to the letterbox's message
/// register is a message.
fn gate_writes(p: &Processor) -> Vec<(u32, u32)> {
    let letterbox = |which: u32| which == MESSAGE || which == ANSWER || (ARGUMENT..ARGUMENT + 0x18).contains(&which);
    for (which, v) in &p.written {
        assert!([CLOCK, CLOCK_ASK, GATE].contains(which) || letterbox(*which), "{which:#x} written with {v:#x}");
    }
    p.written.iter().copied().filter(|(which, _)| !letterbox(*which)).collect()
}

#[test]
fn the_controller_and_the_coprocessor_are_found_by_where_they_are() {
    let (space, _) = laptop(6);
    let p = pair(&space);
    assert_eq!(space.full_name(p.controller), "\\_SB_.PCI0.GP17.AZAL");
    assert_eq!(p.coprocessor.map(|c| space.full_name(c)).as_deref(), Some("\\_SB_.PCI0.GP17.ACP_"));
    // Not behind a bridge that is not there, not on the first bus, and not
    // the display's audio function two doors down, which has its own
    // methods. The bridge next door has a sixth function of its own.
    assert_eq!(soundpower::pair(&space, Some((9, 0)), 0, 6), None);
    assert_eq!(soundpower::pair(&space, None, 0, 6), None);
    let next_door = soundpower::pair(&space, Some((8, 3)), 0, 6).map(|n| space.full_name(n.controller));
    assert_ne!(next_door.as_deref(), Some("\\_SB_.PCI0.GP17.AZAL"), "{next_door:?}");
    let display = soundpower::pair(&space, BRIDGE, 0, 1).expect("the display's");
    assert_eq!(space.full_name(display.controller), "\\_SB_.PCI0.GP17.HDAU");
    assert_ne!(display.controller, p.controller);
}

/// A namespace just loaded believes both are on, so waking either does
/// nothing at all: which is why `hda.rs` puts both to sleep first.
#[test]
fn waking_what_the_firmware_believes_awake_does_nothing() {
    let (mut space, mut p) = laptop(6);
    let pair = pair(&space);
    soundpower::on(&mut space, &mut p, &pair).unwrap();
    assert!(p.written.is_empty(), "{:x?}", p.written);
    assert!(p.messages.is_empty());
}

/// Asleep, the controller alone changes nothing: the gate is for the two
/// together.
#[test]
fn the_controller_asleep_alone_is_not_gated() {
    let (mut space, mut p) = laptop(6);
    let mut pair = pair(&space);
    pair.coprocessor = None;
    soundpower::off(&mut space, &mut p, &pair).unwrap();
    assert!(p.written.is_empty(), "{:x?}", p.written);
}

/// The whole of it with the coprocessor's signal processor not stalled,
/// which is the clock: given up and asked for again, and the management
/// unit told each time.
#[test]
fn off_and_on_gates_the_clock_and_takes_the_gate_off() {
    let (mut space, mut p) = laptop(6);
    let pair = pair(&space);
    soundpower::off(&mut space, &mut p, &pair).unwrap();
    assert_eq!(gate_writes(&p), [(CLOCK, 2), (CLOCK_ASK, 2)]);
    assert_eq!(p.messages, [(0x66, 0)]);
    assert_eq!(p.inner(CLOCK), 0x0202);

    p.written.clear();
    soundpower::on(&mut space, &mut p, &pair).unwrap();
    assert_eq!(gate_writes(&p), [(CLOCK, 1), (CLOCK_ASK, 2)]);
    assert_eq!(p.messages, [(0x66, 0), (0x66, 200)]);
    assert_eq!(p.inner(CLOCK), 0x0101);

    // And the firmware's books are as they were: once more round does the
    // same again.
    p.written.clear();
    soundpower::off(&mut space, &mut p, &pair).unwrap();
    soundpower::on(&mut space, &mut p, &pair).unwrap();
    assert_eq!(gate_writes(&p), [(CLOCK, 2), (CLOCK_ASK, 2), (CLOCK, 1), (CLOCK_ASK, 2)]);
}

/// With it stalled, the power gate: 6 is off and 7 is on.
#[test]
fn off_and_on_gates_the_power_of_a_stalled_coprocessor() {
    let (mut space, mut p) = laptop(6);
    p.set_inner(STALL, 1);
    let pair = pair(&space);
    soundpower::off(&mut space, &mut p, &pair).unwrap();
    assert_eq!(gate_writes(&p), [(GATE, 6)]);
    assert_eq!(p.inner(GATE_STATUS), 0x0A);
    p.written.clear();
    soundpower::on(&mut space, &mut p, &pair).unwrap();
    assert_eq!(gate_writes(&p), [(GATE, 7)]);
    assert_eq!(p.inner(GATE_STATUS), 0);
    assert_eq!(p.messages, [(0x66, 0), (0x66, 200)]);
}

/// A gate that never answers is waited for a hundred times and no longer,
/// and the rest is still done.
#[test]
fn a_gate_that_does_not_answer_is_not_waited_for_for_ever() {
    let (mut space, mut p) = laptop(6);
    let pair = pair(&space);
    soundpower::off(&mut space, &mut p, &pair).unwrap();
    // Whatever is asked of the clock from here on, it goes on saying off.
    p.stuck = Some((CLOCK, 0x0202));
    soundpower::on(&mut space, &mut p, &pair).unwrap();
    assert_eq!(p.messages, [(0x66, 0), (0x66, 200)]);
    assert!(p.reads_of(CLOCK) >= 100 && p.reads_of(CLOCK) < 110, "{}", p.reads_of(CLOCK));
}

/// The clock asked for by hand is what the firmware's own method writes
/// when it takes the clock's gate off, and no more.
#[test]
fn the_clock_by_hand_is_the_firmwares_own_asking() {
    let (mut space, mut p) = laptop(6);
    let pair = pair(&space);
    soundpower::off(&mut space, &mut p, &pair).unwrap();
    p.written.clear();
    soundpower::on(&mut space, &mut p, &pair).unwrap();
    let firmware = gate_writes(&p);

    let (_, mut by_hand) = laptop(6);
    by_hand.set_inner(CLOCK, 0x0202);
    assert_eq!(soundpower::clock_on(&mut by_hand), (0x0202, soundpower::CLOCK_ON));
    assert_eq!(by_hand.written, firmware);
}

/// What a restart may leave: the clock given up, and the signal processor
/// stalled again. The firmware's methods then work the power gate and the
/// clock stays as it was, which is what asking by hand is for.
#[test]
fn a_clock_given_up_before_a_restart_is_not_asked_for_by_the_firmware() {
    let (mut space, mut p) = laptop(6);
    let pair = pair(&space);
    soundpower::off(&mut space, &mut p, &pair).unwrap();
    assert_eq!(p.inner(CLOCK), 0x0202);
    // The restart: the tables' books start again, and it is stalled.
    let (mut space, _) = laptop(6);
    p.set_inner(STALL, 1);
    soundpower::off(&mut space, &mut p, &pair).unwrap();
    soundpower::on(&mut space, &mut p, &pair).unwrap();
    assert_eq!(p.inner(GATE_STATUS), 0);
    assert_eq!(p.inner(CLOCK), 0x0202);
    assert_eq!(soundpower::clock_on(&mut p), (0x0202, soundpower::CLOCK_ON));
}

/// A clock that never comes is asked for once and read a hundred times.
#[test]
fn a_clock_that_does_not_come_is_not_waited_for_for_ever() {
    let (_, mut p) = laptop(6);
    p.stuck = Some((CLOCK, 0x0202));
    assert_eq!(soundpower::clock_on(&mut p), (0x0202, 0x0202));
    assert_eq!(p.written, [(CLOCK, 1), (CLOCK_ASK, 2)]);
    assert_eq!(p.reads_of(CLOCK), 102);
}
