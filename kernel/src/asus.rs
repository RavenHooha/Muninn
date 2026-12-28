//! The vendor interface, reached by running the firmware's own code.
//!
//! ## How this was learned
//!
//! Nothing here comes from a specification, because there is none.
//! `WMNB` is a 5,060-byte method in this laptop's DSDT and its calling
//! convention was read out of its own bytecode:
//!
//! ```text
//! Method(WMNB, 3 args, Serialized) {
//!   P8XH(0, 0x11)                      // a POST code, to port 80
//!   CreateDWordField(Arg2, 0,  IIA0)   // the argument buffer, carved
//!   CreateDWordField(Arg2, 4,  IIA1)   // into five 32-bit slots
//!   CreateDWordField(Arg2, 8,  IIA2)
//!   CreateDWordField(Arg2, 12, IIA3)
//!   CreateDWordField(Arg2, 16, IIA4)
//!   Local0 = Arg1 & 0xFFFFFFFF
//!   If (Local0 == "DSTS") { ... }      // four characters as an integer
//!   If (Local0 == "DEVS") { ... }
//!   ...
//! }
//! ```
//!
//! So: the first argument is an instance number the method ignores,
//! the second is a four-character code packed little-endian into a
//! `u32`, and the third is a buffer holding up to five more arguments.
//! Twelve codes exist. Ten are thin wrappers; the two that matter are
//! `DSTS`, which reads a device's state, and `DEVS`, which writes one -
//! each dispatching again on the first slot, the device id.
//!
//! Which devices exist is also a fact about this firmware rather than
//! about ASUS: 109 ids appear in the `DSTS` chain and 57 in `DEVS`.
//! The graphics multiplexer is readable and not writable - it appears
//! once in 228 kilobytes of bytecode, in a read - which is why setting
//! it needs the firmware variable instead. The discrete GPU's power is
//! in both.

use crate::aml::{Machine, Namespace, Value};
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

/// Four characters as the firmware compares them: little-endian, so
/// the first character is the low byte.
const fn code(s: &[u8; 4]) -> u64 {
    (s[0] as u64) | ((s[1] as u64) << 8) | ((s[2] as u64) << 16) | ((s[3] as u64) << 24)
}

pub const DSTS: u64 = code(b"DSTS");
pub const DEVS: u64 = code(b"DEVS");
pub const INIT: u64 = code(b"INIT");
pub const SFUN: u64 = code(b"SFUN");
pub const SPEC: u64 = code(b"SPEC");

/// Device identifiers, as this firmware's own dispatch chains list
/// them. Only the ones whose meaning is established.
pub const GPU_MUX: u32 = 0x0009_0016;
pub const DGPU_DISABLE: u32 = 0x0009_0020;
pub const EGPU_ENABLE: u32 = 0x0009_0019;
/// Turns a minute in hundreds, once the firmware knows its controller can
/// be reached (`fan::announce`), and the curves the fans follow.
pub const CPU_FAN: u32 = 0x0011_0013;
pub const GPU_FAN: u32 = 0x0011_0014;
pub const CPU_FAN_CURVE: u32 = 0x0011_0024;
pub const GPU_FAN_CURVE: u32 = 0x0011_0025;
pub const CPU_DEGREES: u32 = 0x0012_0094;

/// What `DSTS` puts in its answer besides the state itself.
///
/// The high half is about the device and the low half is about its
/// setting, which is why a status of zero and a device that is not
/// there look different: an absent device answers without the presence
/// bit at all.
pub const PRESENT: u32 = 0x0001_0000;
pub const SET_BY_USER: u32 = 0x0002_0000;
pub const SET_BY_BIOS: u32 = 0x0004_0000;
pub const STATE: u32 = 0x0000_0001;
pub const BRIGHTNESS: u32 = 0x0000_00FF;

/// What the chain answers for an id it lists and this model has not got:
/// minus two. Read as flags it has every bit but one - present, set by
/// the user, level 254 - which is what `asus list` said of 82 devices
/// that are not there until 2026-12-28.
pub const UNSUPPORTED: u32 = 0xFFFF_FFFE;

/// What came back from one call.
#[derive(Clone, Copy)]
pub struct Answer {
    pub raw: u32,
}

impl Answer {
    pub fn present(&self) -> bool {
        self.raw != UNSUPPORTED && self.raw & PRESENT != 0
    }
    pub fn on(&self) -> bool {
        self.raw & STATE != 0
    }
    /// The answer in words.
    ///
    /// `inverted` is for a device whose state bit counts the opposite
    /// way - `DGPU_DISABLE` is named for what setting it to one does,
    /// so its bit set means the card is *off*. Reporting that as "on"
    /// because the bit is one is how the first version of this read
    /// `0x00010000` off a working graphics card and called it off.
    pub fn described(&self, inverted: bool) -> String {
        let mut s = self.text();
        if self.present() {
            let on = if inverted { !self.on() } else { self.on() };
            s.push_str(if on { "  -> on" } else { "  -> off" });
        }
        s
    }

    /// The answer in words, for a device whose meaning is not known.
    pub fn text(&self) -> String {
        if self.raw == 0 {
            return "0 - this firmware does not implement that device".into();
        }
        if self.raw == UNSUPPORTED {
            return "not supported on this model".into();
        }
        let mut s = format!("{:#010x}", self.raw);
        if !self.present() {
            s.push_str("  (no presence bit - the device is not fitted)");
            return s;
        }
        s.push_str("  present");
        // The bare bit, not an interpretation of it - what the bit
        // means depends on the device, and `described` is where that
        // gets decided.
        s.push_str(if self.on() { ", bit set" } else { ", bit clear" });
        if self.raw & SET_BY_USER != 0 {
            s.push_str(", set by the user");
        }
        if self.raw & SET_BY_BIOS != 0 {
            s.push_str(", set by firmware");
        }
        let level = self.raw & BRIGHTNESS;
        if level > 1 {
            s.push_str(&format!(", level {}", level));
        }
        s
    }
}

/// Why a call did not happen.
pub enum Refused {
    /// No `WMNB` in the namespace - not an ASUS machine, or an older
    /// interface.
    NoInterface,
    /// The method ran and stopped.
    Stopped(String),
}

impl Refused {
    pub fn text(&self) -> String {
        match self {
            Refused::NoInterface =>
                "this firmware has no \\_SB.ATKD.WMNB - nothing to call".into(),
            Refused::Stopped(why) => format!("the method stopped: {}", why),
        }
    }
}

/// Call `WMNB` with a method code and up to five arguments.
///
/// The buffer is always twenty bytes whatever is put in it, because
/// the method carves five fields out of it unconditionally and a
/// shorter buffer would make those reads land outside it.
pub fn call(
    space: &mut Namespace,
    m: &mut impl Machine,
    method: u64,
    args: &[u32],
) -> Result<Answer, Refused> {
    ask(space, m, method, args).map(|v| Answer { raw: space.as_int(&v) as u32 })
}

/// The same, for a question answered with more than a number.
pub fn ask(
    space: &mut Namespace,
    m: &mut impl Machine,
    method: u64,
    args: &[u32],
) -> Result<Value, Refused> {
    let node = space.find("\\_SB.ATKD.WMNB").ok_or(Refused::NoInterface)?;
    let mut buffer = alloc::vec![0u8; 20];
    for (i, a) in args.iter().take(5).enumerate() {
        buffer[i * 4..i * 4 + 4].copy_from_slice(&a.to_le_bytes());
    }
    let held = space.hold(buffer);
    let given = [Value::Int(0), Value::Int(method), held];
    space.run_method(node, &given, m).map_err(|e| Refused::Stopped(e.text().into()))
}

/// Read a device's state.
pub fn read(
    space: &mut Namespace,
    m: &mut impl Machine,
    device: u32,
) -> Result<Answer, Refused> {
    call(space, m, DSTS, &[device])
}

/// Set a device's state.
///
/// This changes hardware. Nothing here decides to call it.
pub fn set(
    space: &mut Namespace,
    m: &mut impl Machine,
    device: u32,
    value: u32,
) -> Result<Answer, Refused> {
    call(space, m, DEVS, &[device, value])
}

/// A name for a device id, so nobody has to type `0x00090020`.
pub struct Known {
    pub name: &'static str,
    pub id: u32,
    /// Whether the state bit counts backwards - set means off.
    pub inverted: bool,
    /// Whether what this device *is* was established on this machine,
    /// or only matches what Linux's `asus-wmi` calls the same number.
    ///
    /// The distinction is not pedantry. A name taken from a driver
    /// written for other models is a hypothesis about this one, and
    /// the place it matters is a write: acting on a guessed meaning
    /// changes hardware on the strength of something nobody checked.
    pub sure: bool,
    pub what: &'static str,
}

pub const KNOWN: &[Known] = &[
    Known {
        name: "mux",
        id: GPU_MUX,
        inverted: false,
        // Established here: it is the only reference to this id in all
        // 228 KB, it returns the field DGPM, and DGPM's two values
        // were each observed alongside a different adapter holding the
        // framebuffer.
        sure: true,
        what: "which GPU drives the panel - readable only, set through the firmware variable",
    },
    Known {
        name: "dgpu",
        id: DGPU_DISABLE,
        inverted: true,
        // Established here, including which value means what.
        //
        // DSTS recognises exactly two: CUMA == 1 answers 0x00010001
        // and CUMA == 0 answers 0x00010000, and anything else falls
        // through to a plain zero, which is how this interface says
        // "no such device". DEVS settles the direction - on IIA1 == 1
        // it sets WOSR and GPCE and then notifies
        // \_SB.PCI0.GPP0.PEGP, the discrete card itself, with event
        // 0x81. Telling the card to go away is what turning it off
        // looks like from here.
        sure: true,
        what: "the discrete GPU's power - 1 turns it off, 0 turns it on",
    },
    Known {
        name: "egpu",
        inverted: false,
        id: EGPU_ENABLE,
        sure: false,
        what: "external GPU enable, by the name Linux gives this id",
    },
    Known {
        name: "kbdlight",
        inverted: false,
        id: 0x0005_0011,
        sure: false,
        what: "keyboard backlight, by the name Linux gives this id",
    },
    // These three are read off the bytecode: the controller's two fan
    // counts turned into hundreds of turns a minute, and its CTMP, which
    // is also what the processor's thermal zone reports.
    Known {
        name: "cpufan",
        inverted: false,
        id: CPU_FAN,
        sure: true,
        what: "the processor's fan, hundreds of turns a minute in the low half",
    },
    Known {
        name: "gpufan",
        inverted: false,
        id: GPU_FAN,
        sure: true,
        what: "the card's fan, the same",
    },
    Known {
        name: "cputemp",
        inverted: false,
        id: CPU_DEGREES,
        sure: true,
        what: "the processor's temperature, degrees in the low byte",
    },
    Known {
        name: "charge",
        inverted: false,
        id: 0x0012_0057,
        sure: false,
        what: "battery charge limit, by the name Linux gives this id",
    },
];

/// A device id from a name, or from a number written either way.
pub fn by_name(text: &str) -> Option<u32> {
    let t = text.trim();
    if let Some(k) = KNOWN.iter().find(|k| k.name.eq_ignore_ascii_case(t)) {
        return Some(k.id);
    }
    if let Some(hex) = t.strip_prefix("0x").or_else(|| t.strip_prefix("0X")) {
        return u32::from_str_radix(hex, 16).ok();
    }
    t.parse::<u32>().ok()
}

/// What a device id is, and whether that is known or inherited.
pub fn describe(id: u32) -> Option<&'static Known> {
    KNOWN.iter().find(|k| k.id == id)
}

/// Every device id this firmware's `DSTS` chain mentions, read back
/// out of the bytecode rather than from a list anybody wrote down.
///
/// The ids are compared against `IIA0` with a 32-bit constant, so the
/// chain can be read by finding that comparison - and because the
/// comparison happens at whatever depth the firmware nests it, this
/// looks for the shape anywhere in the method rather than walking the
/// structure. Six specific bytes is not something stray data is.
pub fn devices(space: &Namespace, which: u64) -> Vec<u32> {
    let mut out = Vec::new();
    let Some(node) = space.find("\\_SB.ATKD.WMNB") else {
        return out;
    };
    let crate::aml::Kind::Method { table, from, to, .. } = space.nodes[node].kind else {
        return out;
    };
    let Some(body) = space.tables.get(table).and_then(|t| t.get(from..to)) else {
        return out;
    };
    // Find where this method code's branch begins, then collect the
    // device comparisons until the next branch starts.
    let mut start = None;
    let mut end = body.len();
    for i in 0..body.len().saturating_sub(7) {
        if body[i] == 0x93 && body[i + 1] == 0x60 && body[i + 2] == 0x0C {
            let c = u32::from_le_bytes([body[i + 3], body[i + 4], body[i + 5], body[i + 6]]);
            if c as u64 == which {
                start = Some(i + 7);
            } else if start.is_some() && start.unwrap() < i {
                end = i;
                break;
            }
        }
    }
    let Some(start) = start else { return out };
    let mut i = start;
    while i + 10 <= end {
        if body[i] == 0x93
            && &body[i + 1..i + 5] == b"IIA0"
            && body[i + 5] == 0x0C
        {
            let v = u32::from_le_bytes([body[i + 6], body[i + 7], body[i + 8], body[i + 9]]);
            if !out.contains(&v) {
                out.push(v);
            }
        }
        i += 1;
    }
    out
}
