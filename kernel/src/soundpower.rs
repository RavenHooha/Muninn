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
//! putting both functions in D3 and on again by waking either - and
//! Windows does put both in D3, whenever nothing has played for a while
//! and again when it shuts down.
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
//! That the methods do this with the laptop's own tables, and write
//! nothing else, is checked on the build machine by `tools/amlcheck`.

use crate::aml::{Kind, Machine, Namespace};
use alloc::string::String;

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

/// The coprocessor's registers the firmware reads and writes to gate it,
/// as it names them, in the processor's inner address space: whether its
/// signal processor is stalled, its clock and what was last asked of the
/// clock, and its power gate's control and status.
#[cfg(target_os = "none")]
const INNER: [u32; 5] = [0x0124_0644, 0x0124_1A48, 0x0124_1A24, 0x0124_1024, 0x0124_1028];

/// What those registers hold now, read and not written. None on a machine
/// whose first device is not AMD's.
///
/// Through the pair of registers at 0x60 and 0x64 of the first device on
/// the bus, which is one of two such pairs; the firmware's own code keeps
/// to the other, at 0xB8, and is not disturbed by this.
#[cfg(target_os = "none")]
pub fn domain() -> Option<[u32; 5]> {
    let root = crate::pci::Address { bus: 0, device: 0, function: 0 };
    if root.read(0x00) & 0xFFFF != 0x1022 {
        return None;
    }
    let was = root.read(0x60);
    let mut held = [0u32; 5];
    for (h, which) in held.iter_mut().zip(INNER) {
        root.write(0x60, which);
        *h = root.read(0x64);
    }
    root.write(0x60, was);
    Some(held)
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
