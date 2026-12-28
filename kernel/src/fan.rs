//! The laptop's fans: which curve they follow, and how fast they turn.
//!
//! The embedded controller runs them by itself from a table of eight
//! temperatures and eight duties, one table a fan. ASUS put three of its
//! own in it - balanced, silent, turbo - and the vendor interface
//! (`asus.rs`) reads them and takes one to follow. Windows on this laptop
//! runs turbo; a system that says nothing gets whatever the controller
//! woke with. Only ASUS's own three are ever written here.
//!
//! How that is asked is this firmware's bytecode: `DSTS` on a curve's id
//! with 0, 1 or 2 calls CFCV, CSFV or CTFV, which copy sixteen bytes out
//! of the controller, and `DEVS` with four words calls SFTC or SFTG, which
//! put sixteen in. That the first eight are temperatures and the rest
//! percent, and which of 1 and 2 is silent, are facts Linux's asus-wmi
//! states; the names CSB and CTB in the bytecode agree with the second.
//!
//! tools/amlcheck runs all of this on the build machine, against the
//! laptop's own tables and a controller made of memory.

use crate::aml::{Kind, Machine, Namespace, Through, Value};
use crate::asus;
use alloc::format;
use alloc::string::String;

const CONTROLLER: &str = "\\_SB.PCI0.SBRG.EC0";

/// One of the two: the processor's fan or the card's.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fan {
    Processor,
    Card,
}

impl Fan {
    pub const BOTH: [Fan; 2] = [Fan::Processor, Fan::Card];
    pub fn name(self) -> &'static str {
        match self {
            Fan::Processor => "processor",
            Fan::Card => "card",
        }
    }
    fn curve_id(self) -> u32 {
        match self {
            Fan::Processor => asus::CPU_FAN_CURVE,
            Fan::Card => asus::GPU_FAN_CURVE,
        }
    }
    /// The controller's fields for the curve in use, less their digit.
    fn fields(self) -> [&'static str; 2] {
        match self {
            Fan::Processor => ["CTP", "SCT"],
            Fan::Card => ["GTP", "SGT"],
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Balanced = 0,
    Silent = 1,
    Turbo = 2,
}

impl Mode {
    pub const ALL: [Mode; 3] = [Mode::Silent, Mode::Balanced, Mode::Turbo];
    pub fn name(self) -> &'static str {
        match self {
            Mode::Balanced => "balanced",
            Mode::Silent => "silent",
            Mode::Turbo => "turbo",
        }
    }
    pub fn by_name(text: &str) -> Option<Mode> {
        Mode::ALL.into_iter().find(|m| m.name().eq_ignore_ascii_case(text))
    }
}

/// Eight temperatures, and what the fan does from each: percent.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Curve {
    pub degrees: [u8; 8],
    pub percent: [u8; 8],
}

impl Curve {
    /// The first sixteen of what is given: the firmware answers in a
    /// buffer of thirty-two and fills half.
    fn from_bytes(b: &[u8]) -> Option<Curve> {
        let b = b.get(..16)?;
        let mut c = Curve { degrees: [0; 8], percent: [0; 8] };
        c.degrees.copy_from_slice(&b[..8]);
        // More than all of it is all of it. This laptop's own turbo for
        // the card ends in 254, a second point at the 74 degrees where it
        // already asks for 100 (2026-12-28).
        c.percent = core::array::from_fn(|i| b[8 + i].min(100));
        Some(c)
    }
    /// As `DEVS` takes it: four words, the first byte lowest.
    fn words(&self) -> [u32; 4] {
        let w = |b: &[u8]| u32::from_le_bytes([b[0], b[1], b[2], b[3]]);
        [w(&self.degrees[..4]), w(&self.degrees[4..]), w(&self.percent[..4]), w(&self.percent[4..])]
    }
    /// Whether a fan can be left to it. An empty table is a fan that
    /// never turns, and is what a controller that keeps none answers.
    pub fn sane(&self) -> bool {
        let climbs = |v: &[u8; 8]| v.windows(2).all(|p| p[0] <= p[1]);
        climbs(&self.degrees)
            && climbs(&self.percent)
            && (60..=110).contains(&self.degrees[7])
            && (20..=100).contains(&self.percent[7])
    }
    pub fn text(&self) -> String {
        let mut s = String::new();
        for (d, p) in self.degrees.iter().zip(&self.percent) {
            s.push_str(&format!("{}{}C {}%", if s.is_empty() { "" } else { ", " }, d, p));
        }
        s
    }
}

/// Tell the firmware its controller can be reached: `_REG`, which an
/// operating system owes it before anything else. Until then its methods
/// answer for the fans' speed as if there were none. True for this
/// `Namespace` only, which is where the firmware writes it down.
pub fn announce(space: &mut Namespace, m: &mut impl Machine) {
    let path = format!("{CONTROLLER}._REG");
    if space.find(&path).is_some() {
        // 3 is the embedded controller's address space, 1 is "here".
        let _ = space.call(&path, &[Value::Int(3), Value::Int(1)], m);
    }
}

/// ASUS's own curve for a fan in a mode, as the controller keeps it.
pub fn factory(space: &mut Namespace, m: &mut impl Machine, fan: Fan, mode: Mode) -> Result<Curve, String> {
    let v = asus::ask(space, m, asus::DSTS, &[fan.curve_id(), mode as u32]).map_err(|e| e.text())?;
    let bytes = space.bytes_of(&v);
    let c = Curve::from_bytes(&bytes).ok_or_else(|| format!("no curve but {} byte(s): {:02x?}", bytes.len(), bytes))?;
    if c.sane() {
        Ok(c)
    } else {
        Err(format!("not a curve to leave a fan to: {:02x?}", bytes))
    }
}

/// The curve handed to the controller, read out of it.
pub fn held(space: &mut Namespace, m: &mut impl Machine, fan: Fan) -> Option<Curve> {
    let mut b = [0u8; 16];
    for (half, name) in fan.fields().into_iter().enumerate() {
        for i in 0..8 {
            let node = space.find(&format!("{CONTROLLER}.{name}{i}"))?;
            let v = space.read_node(node, m).ok()?;
            b[half * 8 + i] = space.as_int(&v) as u8;
        }
    }
    Curve::from_bytes(&b)
}

/// Both fans onto ASUS's curves for `mode`. Both are read and looked at
/// before either is written, and what the controller then holds is read
/// back: that is the answer, not what the method returned.
pub fn follow(space: &mut Namespace, m: &mut impl Machine, mode: Mode) -> Result<[Curve; 2], String> {
    let curves = [factory(space, m, Fan::Processor, mode)?, factory(space, m, Fan::Card, mode)?];
    for (fan, c) in Fan::BOTH.into_iter().zip(&curves) {
        let w = c.words();
        asus::ask(space, m, asus::DEVS, &[fan.curve_id(), w[0], w[1], w[2], w[3]]).map_err(|e| e.text())?;
    }
    for (fan, c) in Fan::BOTH.into_iter().zip(&curves) {
        let now = held(space, m, fan);
        if now != Some(*c) {
            return Err(format!("the {} fan's curve reads back as {:?}", fan.name(), now));
        }
    }
    Ok(curves)
}

/// Where the controller keeps what it measures, in physical memory. The
/// addresses come out of the firmware's names, so a machine without them
/// has none.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Gauges {
    /// The processor's temperature: a byte, in degrees.
    pub degrees: u64,
    /// The time a turn takes, by fan: two bytes.
    pub turn: [u64; 2],
}

/// The firmware divides this by a fan's count to have turns a minute.
const TURNS: u32 = 0x20_E6DA;

pub fn gauges(space: &Namespace) -> Option<Gauges> {
    let at = |name: &str, wide: usize| {
        let node = space.find(&format!("{CONTROLLER}.{name}"))?;
        let Kind::Field { through: Through::Region(r), bit, bits, .. } = space.nodes[node].kind else { return None };
        let Kind::Region { space: 0, offset, .. } = space.nodes[r].kind else { return None };
        (offset != 0 && bits == wide && bit % wide == 0).then_some(offset + bit as u64 / 8)
    };
    Some(Gauges { degrees: at("CTMP", 8)?, turn: [at("FRS2", 16)?, at("FRMS", 16)?] })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Measured {
    pub degrees: u32,
    /// Turns a minute, the processor's fan and the card's; 0 stands still.
    pub rpm: [u32; 2],
}

impl Gauges {
    pub fn read(&self, m: &mut impl Machine) -> Measured {
        let mut rpm = |at| TURNS.checked_div(m.read_memory(at, 2) as u32 & 0xFFFF).unwrap_or(0);
        let rpm = [rpm(self.turn[0]), rpm(self.turn[1])];
        Measured { degrees: m.read_memory(self.degrees, 1) as u32 & 0xFF, rpm }
    }
}

#[cfg(target_os = "none")]
static GAUGES: spin::Once<Gauges> = spin::Once::new();

/// Once, at boot: the addresses do not move.
#[cfg(target_os = "none")]
pub fn find_gauges(space: &Namespace) {
    if let Some(g) = gauges(space) {
        GAUGES.call_once(|| g);
        crate::serial_println!("  cooling: the controller's gauges at {:#x} (processor), {:#x} and {:#x} (fans)",
            g.degrees, g.turn[0], g.turn[1]);
    }
}

/// What it says now, in words, with the processor's power since this was
/// last asked. Empty on a machine that has neither.
#[cfg(target_os = "none")]
pub fn now() -> String {
    let mut s = String::new();
    let seen = GAUGES.get().map(|g| g.read(&mut crate::aml::Real::new(crate::memory::phys_offset())));
    if let Some(r) = seen {
        s = format!("processor at {} C", r.degrees);
    }
    if let Some(t) = crate::power::tenths_of_a_watt() {
        s.push_str(&format!("{}{}.{} W", if s.is_empty() { "processor " } else { " and " }, t / 10, t % 10));
    }
    if let Some(r) = seen {
        s.push_str(&format!("; fans {} and {} rpm", r.rpm[0], r.rpm[1]));
    }
    s
}
