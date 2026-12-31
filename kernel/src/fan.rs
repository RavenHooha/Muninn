//! The laptop's fans: which curve they follow, and how fast they turn.
//!
//! The embedded controller runs them by itself from a table of eight
//! temperatures and eight duties, one table a fan. ASUS put three of its
//! own in it - balanced, silent, turbo - and the vendor interface
//! (`asus.rs`) reads them and takes one to follow. Windows on this laptop
//! runs turbo; a system that says nothing gets whatever the controller
//! woke with. Written here are ASUS's own three, and `FULL`, which is a
//! hundred percent at any temperature.
//!
//! How that is asked is this firmware's bytecode: `DSTS` on a curve's id
//! with 0, 1 or 2 calls CFCV, CSFV or CTFV, which copy sixteen bytes out
//! of the controller, and `DEVS` with four words calls SFTC or SFTG, which
//! put sixteen in. SFTC's caller also sets FMAE, and from then on the
//! controller follows the tables it was handed, for both fans, instead of
//! its own judgement; nothing in the firmware ever clears it. `fan auto`
//! does, and that is how this laptop is left: measured in one run of
//! HDRPTest (2026-12-28), its own judgement kept both fans at 8000 turns
//! and the program at 83 frames a second; ASUS's turbo curve took the
//! card's fan to 4600 and the frames to 66, and its own judgement brought
//! both back. What it seems to go by for the card (ERM2, byte 0x6C) read
//! 73 to 75 while the card said 87, and that curve falls from 100 percent
//! to 59 below 74. That the first eight are temperatures and the rest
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

/// All a fan has, whatever the temperature.
pub const FULL: Curve = Curve { degrees: [30, 40, 50, 60, 70, 80, 90, 100], percent: [100; 8] };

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
    /// Which of its own tables the controller is on (FTBL): a byte. The
    /// firmware tells the card's driver 75 degrees when it is 2 and 87
    /// otherwise, so 2 is the quiet one.
    pub table: u64,
    /// The byte and the bit that say it follows a curve it was handed.
    pub handed: (u64, u8),
    /// Where it keeps those, by fan: the temperatures' eight bytes, then the
    /// percents'.
    pub curves: [[u64; 2]; 2],
}

/// The firmware divides this by a fan's count to have turns a minute.
const TURNS: u32 = 0x20_E6DA;

pub fn gauges(space: &Namespace) -> Option<Gauges> {
    let at = |name: &str, wide: usize| {
        let node = space.find(&format!("{CONTROLLER}.{name}"))?;
        let Kind::Field { through: Through::Region(r), bit, bits, .. } = space.nodes[node].kind else { return None };
        let Kind::Region { space: 0, offset, .. } = space.nodes[r].kind else { return None };
        (offset != 0 && bits == wide && (wide == 1 || bit % wide == 0))
            .then_some((offset + bit as u64 / 8, (bit % 8) as u8))
    };
    // Eight fields of a byte, one after the other.
    let eight = |name: &str| {
        let first = at(&format!("{name}0"), 8)?.0;
        (1..8).all(|i| at(&format!("{name}{i}"), 8) == Some((first + i, 0))).then_some(first)
    };
    let mut curves = [[0; 2]; 2];
    for (fan, to) in Fan::BOTH.into_iter().zip(&mut curves) {
        let [degrees, percent] = fan.fields();
        *to = [eight(degrees)?, eight(percent)?];
    }
    Some(Gauges {
        curves,
        degrees: at("CTMP", 8)?.0,
        turn: [at("FRS2", 16)?.0, at("FRMS", 16)?.0],
        table: at("FTBL", 8)?.0,
        handed: at("FMAE", 1)?,
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Measured {
    pub degrees: u32,
    /// Turns a minute, the processor's fan and the card's; 0 stands still.
    pub rpm: [u32; 2],
    pub table: u8,
    pub handed: bool,
}

impl Gauges {
    /// Has the controller follow the curves it was last handed, or its own
    /// judgement: the one bit, the rest of its byte as it was - which is
    /// how the firmware sets it.
    pub fn follow_handed(&self, m: &mut impl Machine, yes: bool) {
        let (at, bit) = self.handed;
        let was = m.read_memory(at, 1) as u8;
        let now = was & !(1 << bit) | (yes as u8) << bit;
        if now != was {
            m.write_memory(at, 1, now as u64);
        }
    }

    /// The two curves it was last handed, as they lie there.
    pub fn curves(&self, m: &mut impl Machine) -> [Curve; 2] {
        self.curves.map(|[degrees, percent]| {
            let mut eight = |at: u64| core::array::from_fn(|i| m.read_memory(at + i as u64, 1) as u8);
            Curve { degrees: eight(degrees), percent: eight(percent) }
        })
    }

    /// Hands it two curves the way the firmware's method does - these bytes
    /// and the bit - without following them half written. False, and its own
    /// judgement, when they do not read back.
    pub fn hand_over(&self, m: &mut impl Machine, curves: &[Curve; 2]) -> bool {
        self.follow_handed(m, false);
        for ([degrees, percent], c) in self.curves.iter().zip(curves) {
            for i in 0..8 {
                m.write_memory(degrees + i as u64, 1, c.degrees[i] as u64);
                m.write_memory(percent + i as u64, 1, c.percent[i] as u64);
            }
        }
        let good = self.curves(m) == *curves;
        self.follow_handed(m, good);
        good
    }

    pub fn read(&self, m: &mut impl Machine) -> Measured {
        let mut rpm = |at| TURNS.checked_div(m.read_memory(at, 2) as u32 & 0xFFFF).unwrap_or(0);
        let rpm = [rpm(self.turn[0]), rpm(self.turn[1])];
        Measured {
            degrees: m.read_memory(self.degrees, 1) as u32 & 0xFF,
            rpm,
            table: m.read_memory(self.table, 1) as u8,
            handed: m.read_memory(self.handed.0, 1) as u8 >> self.handed.1 & 1 != 0,
        }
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
        s.push_str(&format!("; fans {} and {} rpm, {}", r.rpm[0], r.rpm[1],
            if r.handed { "on a curve handed over".into() } else { format!("the controller's own table {}", r.table) }));
    }
    s
}

/// Whether this machine has a fan controller this kernel knows.
#[cfg(target_os = "none")]
pub fn known() -> bool {
    GAUGES.get().is_some()
}

/// How fast the two fans turn, the processor's and the card's.
#[cfg(target_os = "none")]
pub fn turns() -> Option<[u32; 2]> {
    GAUGES.get().map(|g| g.read(&mut crate::aml::Real::new(crate::memory::phys_offset())).rpm)
}

/// How hot the processor is.
#[cfg(target_os = "none")]
pub fn degrees() -> Option<u32> {
    GAUGES.get().map(|g| g.read(&mut crate::aml::Real::new(crate::memory::phys_offset())).degrees)
}

/// What was last asked for the fans: the low two bits, and above them a
/// number that makes every asking a new one.
#[cfg(target_os = "none")]
static ASKED: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(LEAVE);
/// Nothing to look after: the controller has them.
#[cfg(target_os = "none")]
const LEAVE: u64 = 0;
/// The curve last handed over, which it follows already.
#[cfg(target_os = "none")]
const NOW: u64 = 1;
/// The same curve, from when there is no work.
#[cfg(target_os = "none")]
const LATER: u64 = 2;

/// Held by whoever writes the controller's curves, from before the last
/// keeper is told to stop until the next is told to begin.
#[cfg(target_os = "none")]
static WRITING: crate::lock::Mutex<()> = crate::lock::Mutex::new(());
#[cfg(target_os = "none")]
pub fn writing() -> crate::lock::MutexGuard<'static, ()> {
    crate::thread::hold(&WRITING)
}

#[cfg(target_os = "none")]
fn ask(what: u64) {
    use core::sync::atomic::Ordering;
    let _ = ASKED.fetch_update(Ordering::SeqCst, Ordering::SeqCst, |a| Some((a & !3) + 4 | what));
}

/// `cooling.rs` looks after the curve just handed over, until the next or
/// `hand_back`.
#[cfg(target_os = "none")]
pub fn keep() {
    ask(NOW);
}

/// ASUS's quiet curve, for when this machine has nothing to do: handed
/// over at boot and not followed until `cooling.rs` sees that.
#[cfg(target_os = "none")]
pub fn quiet_when_idle(space: &mut Namespace) {
    if !known() || space.find("\\_SB.ATKD.WMNB").is_none() {
        return;
    }
    let mut m = crate::aml::Real::new(crate::memory::phys_offset());
    announce(space, &mut m);
    let done = follow(space, &mut m, Mode::Silent);
    hand_back();
    match done {
        Ok(_) => {
            ask(LATER);
            crate::serial_println!("  cooling: ASUS's quiet curve is with the controller, for when there is nothing to do");
        }
        Err(why) => crate::serial_println!("  cooling: the fans stay the controller's: {}", why),
    }
}

/// What `cooling.rs` remembers of the fans from one look to the next.
#[cfg(target_os = "none")]
#[derive(Default)]
pub struct Keeping {
    asked: u64,
    fans: crate::cooling::Fans,
    /// The curves that all they have is in place of.
    before: Option<[Curve; 2]>,
}

#[cfg(target_os = "none")]
impl Keeping {
    /// Acts on one look, and says what the fans go by from now on if that
    /// changes.
    pub fn look(&mut self, l: crate::cooling::Look) -> Option<crate::cooling::Rule> {
        use crate::cooling::{Fans, Rule};
        use core::sync::atomic::Ordering;
        let g = GAUGES.get()?;
        let _alone = writing();
        let asked = ASKED.load(Ordering::SeqCst);
        if asked != self.asked {
            let rule = if asked & 3 == LATER { Rule::Controller } else { Rule::Curve };
            *self = Keeping { asked, fans: Fans::new(rule), before: None };
        }
        if asked & 3 == LEAVE {
            return None;
        }
        let rule = self.fans.look(l)?;
        let mut m = crate::aml::Real::new(crate::memory::phys_offset());
        let good = match rule {
            Rule::Controller => {
                g.follow_handed(&mut m, false);
                true
            }
            Rule::Full => {
                self.before = Some(g.curves(&mut m));
                g.hand_over(&mut m, &[FULL; 2])
            }
            Rule::Curve => match self.before.take() {
                Some(b) => g.hand_over(&mut m, &b),
                None => {
                    g.follow_handed(&mut m, true);
                    true
                }
            },
        };
        if !good {
            crate::log_println!("  cooling: the controller did not take the curves; it has the fans");
            ask(LEAVE);
            return None;
        }
        Some(rule)
    }
}

/// Puts the controller back on its own judgement. False on a machine
/// whose controller this kernel does not know.
#[cfg(target_os = "none")]
pub fn hand_back() -> bool {
    let Some(g) = GAUGES.get() else { return false };
    ask(LEAVE);
    g.follow_handed(&mut crate::aml::Real::new(crate::memory::phys_offset()), false);
    true
}
