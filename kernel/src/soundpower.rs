//! The power the sound controller shares with the chip beside it.
//!
//! ## What the firmware says
//!
//! AMD's HD Audio controller is function 6 of a device inside the
//! processor. Function 5 of the same device is an audio coprocessor, which
//! nothing here uses. The laptop's tables give each of the two a `_PS0`
//! and a `_PS3` (`\_SB.PCI0.GP17.AZAL` and `\_SB.PCI0.GP17.ACP_`, in the
//! table AMD signs "AmdTable"), and the four are one piece of bookkeeping,
//! read out of their bytecode on 2026-12-31:
//!
//! ```text
//! Name (M278, 1)                  // the coprocessor is on
//! Name (M279, 1)                  // the controller is on
//!
//! AZAL._PS3:  M279 = 0;  M277 ()
//! ACP_._PS3:  M278 = 0;  M277 ()
//! AZAL._PS0:  M279 = 1;  M276 ()
//! ACP_._PS0:  M278 = 1;  M276 ()
//!
//! M277:  If (M278 or M279) Return        // only when both are off:
//!        the coprocessor's clock or its power is gated
//!        the management unit is sent message 0x66 with 0
//!
//! M276:  If (M278 == M279) Return        // only for the first one on:
//!        the management unit is sent message 0x66 with 200
//!        the gate is taken off again, and waited for
//! ```
//!
//! The gate is in the coprocessor's registers, which the firmware names
//! in what it would print: `ACP_DSP_FUSION_RUNSTALL` chooses between the
//! clock (`mmACP_P1_FUTURE_REG_ACLK_1`) and the power gate (`PGFSM`).
//!
//! So the controller is not a thing by itself. It sits in the
//! coprocessor's power domain, which an operating system switches off by
//! putting both functions in D3 and on again by waking either. Both are
//! in D3 when an operating system has shut down, and may be whenever
//! nothing plays: this laptop's Windows is set to put the codec there
//! five seconds after the last sound.
//!
//! ## Why this is here
//!
//! In about one start in three after a restart from Windows the
//! controller came up with its link's clock running, its registers
//! answering and its codec announcing itself, and never read one command
//! out of the ring in memory (`hda.rs`). Resetting the link changed
//! nothing, nor did D3 and D0 through the function's own power register:
//! neither reaches anything outside the function. The domain around it is
//! the one thing that does, and these four methods are the only way to it
//! that the firmware vouches for.
//!
//! ## Why all four, and in this order
//!
//! A namespace just loaded believes both are on, so `_PS0` by itself
//! returns at its first line. Both are put to sleep, the controller
//! first, which is when the firmware gates; then the controller is woken,
//! which is when it takes the gate off; then the coprocessor, which does
//! nothing more and leaves the firmware's bookkeeping as it was found.
//!
//! The power resource the tables list for each (`PWRS`) only keeps a
//! flag, and is not switched.
//!
//! ## What the methods may not undo
//!
//! Which gate the firmware uses is decided each time by whether the
//! coprocessor's signal processor is stalled at that moment: not stalled,
//! the clock; stalled, the power gate. A restart stalls it. So a clock
//! given up under Windows with the signal processor running is not asked
//! for again by a `_PS0` run after a restart, which finds it stalled and
//! switches on a power gate that was never off - if the clock's register
//! keeps what it was told through a restart, which nothing says. For that
//! case `clock_on` asks for the clock the way the firmware's other branch
//! does, and `hda.rs` uses it when the methods have not helped.
//!
//! That the methods do this with the laptop's own tables, and write
//! nothing else, is checked on the build machine by `tools/amlcheck`.

use crate::aml::{Kind, Machine, Namespace};
use alloc::string::String;

/// The coprocessor's registers the firmware gates it with, as it names
/// them in what it would print, in the processor's inner address space:
/// whether its signal processor is stalled (`ACP_DSP_FUSION_RUNSTALL`),
/// its clock (`mmACP_P1_FUTURE_REG_ACLK_1`) and the register written
/// with it, and its power gate's control and status (`PGFSM`).
pub const STALL: u32 = 0x0124_0644;
pub const CLOCK: u32 = 0x0124_1A48;
pub const CLOCK_ASK: u32 = 0x0124_1A24;
pub const GATE: u32 = 0x0124_1024;
pub const GATE_STATUS: u32 = 0x0124_1028;
/// What the clock's register reads once a clock asked for with 1 is
/// there. Asked to stop with 2 it reads 0x0202.
pub const CLOCK_ON: u32 = 0x0101;

/// The processor's inner registers, by address.
pub trait Inner {
    fn read(&mut self, which: u32) -> u32;
    fn write(&mut self, which: u32, value: u32);
    /// A wait of so many microseconds, where there is time to wait in.
    fn stall(&mut self, _us: u64) {}
}

/// Asks for the coprocessor's clock as the firmware's own method does
/// when the signal processor is not stalled: 1 to the clock's register, 2
/// to the one beside it, and the clock's register read until it says the
/// clock is there, a hundred times at the most with 99 microseconds
/// between. What it read before, and at the end.
pub fn clock_on(inner: &mut dyn Inner) -> (u32, u32) {
    let before = inner.read(CLOCK);
    inner.write(CLOCK, 1);
    inner.write(CLOCK_ASK, 2);
    let mut now = inner.read(CLOCK);
    for _ in 0..100 {
        if now == CLOCK_ON {
            break;
        }
        inner.stall(99);
        now = inner.read(CLOCK);
    }
    (before, now)
}

/// The coprocessor's function, where the controller's is 6.
pub const COPROCESSOR: u8 = 5;

/// The controller's device in the firmware's tables and, if it has one,
/// the coprocessor's.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Pair {
    pub controller: usize,
    pub coprocessor: Option<usize>,
}

/// A PCI device and function as `_ADR` holds them.
fn adr(device: u8, function: u8) -> u64 {
    (device as u64) << 16 | function as u64
}

/// The number a device's `_ADR` was given, if it was given one as a
/// number.
fn adr_of(space: &Namespace, node: usize) -> Option<u64> {
    match &space.nodes[space.child_named(node, b"_ADR")?].kind {
        Kind::Named(v) => Some(space.as_int(v)),
        _ => None,
    }
}

/// A method of a device's that takes nothing.
fn method(space: &Namespace, node: usize, name: &[u8; 4]) -> Option<usize> {
    let m = space.child_named(node, name)?;
    matches!(space.nodes[m].kind, Kind::Method { args: 0, .. }).then_some(m)
}

/// Whether a device can be both woken and put to sleep by the firmware.
fn switched(space: &Namespace, node: usize) -> bool {
    method(space, node, b"_PS0").is_some() && method(space, node, b"_PS3").is_some()
}

/// Finds the controller's device by where it is on the bus: `device` and
/// `function`, behind the bridge at `bridge` on the first bus, or on the
/// first bus itself. None if the firmware has no such device, or gives it
/// no way to be switched.
///
/// By address and not by name: `AZAL` is what this firmware calls it.
pub fn pair(space: &Namespace, bridge: Option<(u8, u8)>, device: u8, function: u8) -> Option<Pair> {
    let controller = (0..space.nodes.len()).find(|&i| {
        if !matches!(space.nodes[i].kind, Kind::Device) || adr_of(space, i) != Some(adr(device, function)) {
            return false;
        }
        let parent = space.nodes[i].parent;
        // The first bus is a device with a hardware id. What is on a bus
        // has an address there and no id.
        let root = |n: usize| space.child_named(n, b"_HID").is_some();
        match bridge {
            Some((d, f)) => adr_of(space, parent) == Some(adr(d, f)) && root(space.nodes[parent].parent),
            None => root(parent),
        }
    })?;
    if !switched(space, controller) {
        return None;
    }
    let parent = space.nodes[controller].parent;
    let coprocessor = space.nodes[parent].children.iter().copied().find(|&c| {
        c != controller && adr_of(space, c) == Some(adr(device, COPROCESSOR)) && switched(space, c)
    });
    Some(Pair { controller, coprocessor })
}

fn run(space: &mut Namespace, m: &mut dyn Machine, node: usize, name: &[u8; 4]) -> Result<(), String> {
    let Some(method) = method(space, node, name) else { return Ok(()) };
    match space.run_method(method, &[], m) {
        Ok(_) => Ok(()),
        Err(e) => Err(alloc::format!("{}.{} stopped: {}", space.full_name(node),
            core::str::from_utf8(name).unwrap_or("?"), e.text())),
    }
}

/// Both asleep, the controller first: the firmware gates what they share.
pub fn off(space: &mut Namespace, m: &mut dyn Machine, p: &Pair) -> Result<(), String> {
    run(space, m, p.controller, b"_PS3")?;
    match p.coprocessor {
        Some(c) => run(space, m, c, b"_PS3"),
        None => Ok(()),
    }
}

/// Both awake again, the controller first: the firmware takes the gate off
/// for it.
pub fn on(space: &mut Namespace, m: &mut dyn Machine, p: &Pair) -> Result<(), String> {
    run(space, m, p.controller, b"_PS0")?;
    match p.coprocessor {
        Some(c) => run(space, m, c, b"_PS0"),
        None => Ok(()),
    }
}

/// The firmware's tables read, and the pair found in them, for one
/// controller on this machine.
#[cfg(target_os = "none")]
pub struct Firmware {
    space: Namespace,
    pair: Pair,
}

#[cfg(target_os = "none")]
impl Firmware {
    /// Reads the tables and finds the controller in them. The reason, if
    /// there is nothing to run.
    pub fn of(d: &crate::pci::Device) -> Result<Firmware, &'static str> {
        let Some(rsdp) = crate::acpi::rsdp() else {
            return Err("this machine was started with no firmware tables");
        };
        // The bridge the controller is behind is the one that says its
        // bus is the one below it.
        let bridge = if d.at.bus == 0 {
            None
        } else {
            let all = crate::pci::scan();
            let Some(b) = all.iter().find(|b| {
                b.class == 0x06 && b.subclass == 0x04 && b.at.bus == 0
                    && (b.at.read(0x18) >> 8) as u8 == d.at.bus
            }) else {
                return Err("it is behind a bridge that is not on the first bus");
            };
            Some((b.at.device, b.at.function))
        };
        let space = crate::aml::load_everything(crate::memory::phys_offset(), rsdp);
        match pair(&space, bridge, d.at.device, d.at.function) {
            Some(pair) => Ok(Firmware { space, pair }),
            None => Err("the firmware's tables give it no _PS0 and _PS3"),
        }
    }

    /// Whether the firmware switches a coprocessor with it.
    pub fn shared(&self) -> bool {
        self.pair.coprocessor.is_some()
    }

    pub fn off(&mut self) -> Result<(), String> {
        off(&mut self.space, &mut crate::aml::Real::new(crate::memory::phys_offset()), &self.pair)
    }

    pub fn on(&mut self) -> Result<(), String> {
        on(&mut self.space, &mut crate::aml::Real::new(crate::memory::phys_offset()), &self.pair)
    }
}

/// The inner registers of an AMD processor, through the pair of registers
/// at 0x60 and 0x64 of the first device on the bus: which one, and its
/// value. It is one of two such pairs; the firmware's own code keeps to
/// the other, at 0xB8, and is not disturbed by this.
#[cfg(target_os = "none")]
struct Root(crate::pci::Address);

#[cfg(target_os = "none")]
impl Root {
    /// None on a machine whose first device is not AMD's.
    fn new() -> Option<Root> {
        let root = crate::pci::Address { bus: 0, device: 0, function: 0 };
        (root.read(0x00) & 0xFFFF == 0x1022).then_some(Root(root))
    }
}

#[cfg(target_os = "none")]
impl Inner for Root {
    fn read(&mut self, which: u32) -> u32 {
        self.0.write(0x60, which);
        self.0.read(0x64)
    }
    fn write(&mut self, which: u32, value: u32) {
        self.0.write(0x60, which);
        self.0.write(0x64, value);
    }
    fn stall(&mut self, us: u64) {
        let until = crate::time::cycles() + crate::time::hz() / 1_000_000 * us.max(1);
        while crate::time::cycles() < until {
            core::hint::spin_loop();
        }
    }
}

/// What the gate's registers hold now, read and not written: stalled, the
/// clock, what was asked of it, the power gate and its status. None on a
/// machine whose first device is not AMD's.
#[cfg(target_os = "none")]
pub fn domain() -> Option<[u32; 5]> {
    let mut root = Root::new()?;
    Some([STALL, CLOCK, CLOCK_ASK, GATE, GATE_STATUS].map(|which| root.read(which)))
}

/// `clock_on` for the controller `d`, on the one coprocessor whose
/// registers these are known to be: AMD's 1022:15e2 of revision 0x60,
/// beside it. What the clock's register read before and after; None for
/// anything else, with nothing written.
#[cfg(target_os = "none")]
pub fn clock_by_hand(d: &crate::pci::Device) -> Option<(u32, u32)> {
    let beside = crate::pci::Address { bus: d.at.bus, device: d.at.device, function: COPROCESSOR };
    if d.vendor != 0x1022 || beside.read(0x00) != 0x15E2_1022 || beside.read(0x08) & 0xFF != 0x60 {
        return None;
    }
    Some(clock_on(&mut Root::new()?))
}

/// The same, as a line.
#[cfg(target_os = "none")]
pub fn domain_said() -> String {
    match domain() {
        Some([stall, clock, asked, gate, status]) => alloc::format!(
            "the coprocessor it shares its power with: stalled {:#x}, clock {:#06x} (asked {:#x}), power gate {:#x} with status {:#x}",
            stall, clock, asked, gate, status),
        None => String::from("no coprocessor of AMD's to share its power with"),
    }
}
