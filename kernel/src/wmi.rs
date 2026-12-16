//! `_WDG`: the table that says what a firmware's WMI methods are called.
//!
//! ## The problem it solves
//!
//! A vendor wants a Windows driver to be able to call into firmware.
//! ACPI already allows that - a method is a method - but a Windows
//! driver does not want to know AML method names, and a vendor does not
//! want to publish them. So Microsoft defined a mapping: the firmware
//! declares a buffer called `_WDG` listing GUIDs, and each GUID is
//! bound to a two-character object id. A driver asks for a GUID; the
//! ACPI-WMI layer looks it up here and calls the method whose name is
//! two fixed letters plus those two characters.
//!
//! The letters say what kind of call it is:
//!
//! | Name | Called for |
//! |------|-----------|
//! | `WM__` | a method, when the entry has the method flag |
//! | `WQ__` | reading a data block |
//! | `WS__` | writing a data block |
//! | `WC__` | turning collection of an expensive block on or off |
//!
//! So `WMNB` - the 5,060-byte method on this laptop that everything
//! about the graphics multiplexer goes through - is not a name anybody
//! chose. It is `WM` plus the object id `NB`, and the only reason to
//! know that is to read this table.
//!
//! ## What is in this laptop's
//!
//! Sixty bytes, three entries:
//!
//! - `97845ED0-4E6D-11DE-8A39-0800200C9A66`, object id `NB`, a method.
//!   This is the GUID the Linux `asus-wmi` driver knows as the ASUS
//!   management interface, and `WMNB` is what it ends up calling.
//! - `0B3CBB35-E3C2-45ED-91C2-4C5A6D195D1C`, an event with
//!   notification id `0xFF`, which arrives through `_WED`.
//! - `05901221-D566-11D1-B2F0-00A0C9062910`, object id `MO`, a plain
//!   data block. That GUID is not ASUS's: it is the fixed one for the
//!   binary MOF, the compiled class definitions that tell Windows what
//!   the methods in the first entry actually mean. Reading `WQMO`
//!   gets the descriptions rather than having to infer them.
//!
//! ## On the GUID byte order
//!
//! A GUID is not sixteen bytes in order. The first three fields are
//! integers and are stored little-endian; the last eight bytes are
//! stored as written. Getting this wrong produces a GUID that looks
//! plausible, matches nothing, and gives no hint why - so the text
//! form here is built field by field rather than byte by byte.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

/// An expensive block: collecting it costs something, so it has to be
/// switched on with `WC__` before it can be read.
pub const EXPENSIVE: u8 = 0x01;
/// A method, called through `WM__`, rather than a data block.
pub const METHOD: u8 = 0x02;
/// The block's data is a string.
pub const STRING: u8 = 0x04;
/// An event. The object id field holds a notification id instead of
/// two characters, and the firmware delivers it through `_WED`.
pub const EVENT: u8 = 0x08;

/// One twenty-byte entry.
#[derive(Clone, Copy)]
pub struct Block {
    pub guid: [u8; 16],
    /// Two characters for a method or data block; for an event, the
    /// first byte is the notification id and the second is reserved.
    pub object_id: [u8; 2],
    pub instances: u8,
    pub flags: u8,
}

impl Block {
    pub fn is_method(&self) -> bool {
        self.flags & METHOD != 0
    }
    pub fn is_event(&self) -> bool {
        self.flags & EVENT != 0
    }
    pub fn is_expensive(&self) -> bool {
        self.flags & EXPENSIVE != 0
    }
    pub fn is_string(&self) -> bool {
        self.flags & STRING != 0
    }

    /// The notification id, for an event.
    pub fn notify_id(&self) -> Option<u8> {
        if self.is_event() { Some(self.object_id[0]) } else { None }
    }

    /// The AML method this entry binds to, given the two letters that
    /// say what kind of access it is. `None` for an event, which has
    /// no object id to build a name out of.
    pub fn method(&self, kind: &[u8; 2]) -> Option<[u8; 4]> {
        if self.is_event() {
            return None;
        }
        // An object id is meant to be two printable characters. One
        // that is not means this entry is something other than what it
        // claims, and building a method name from it would invent a
        // name nothing answers to.
        let ok = |b: u8| b.is_ascii_alphanumeric() || b == b'_';
        if !ok(self.object_id[0]) || !ok(self.object_id[1]) {
            return None;
        }
        Some([kind[0], kind[1], self.object_id[0], self.object_id[1]])
    }

    /// Every method name this entry could bind, with what each is for.
    ///
    /// A method entry binds one; a data block binds a reader, a writer
    /// and - if it is expensive - a switch. Which of them the firmware
    /// actually defines is a separate question, answered by looking
    /// them up in the namespace.
    pub fn candidates(&self) -> Vec<([u8; 4], &'static str)> {
        let mut out = Vec::new();
        if self.is_event() {
            return out;
        }
        if self.is_method() {
            if let Some(m) = self.method(b"WM") {
                out.push((m, "call"));
            }
            return out;
        }
        if let Some(m) = self.method(b"WQ") {
            out.push((m, "read"));
        }
        if let Some(m) = self.method(b"WS") {
            out.push((m, "write"));
        }
        if self.is_expensive() {
            if let Some(m) = self.method(b"WC") {
                out.push((m, "enable collection"));
            }
        }
        out
    }

    /// The GUID in the form everything else writes it.
    pub fn guid_text(&self) -> String {
        let g = &self.guid;
        let d1 = u32::from_le_bytes([g[0], g[1], g[2], g[3]]);
        let d2 = u16::from_le_bytes([g[4], g[5]]);
        let d3 = u16::from_le_bytes([g[6], g[7]]);
        format!(
            "{:08X}-{:04X}-{:04X}-{:02X}{:02X}-{:02X}{:02X}{:02X}{:02X}{:02X}{:02X}",
            d1, d2, d3, g[8], g[9], g[10], g[11], g[12], g[13], g[14], g[15]
        )
    }

    /// What is known about this GUID from outside the machine.
    ///
    /// Only the ones whose meaning is fixed rather than guessed: the
    /// MOF block is defined by Microsoft, and the two ASUS ones are
    /// named by the Linux driver that has been talking to this
    /// interface for years.
    pub fn known(&self) -> Option<&'static str> {
        match self.guid_text().as_str() {
            "05901221-D566-11D1-B2F0-00A0C9062910" =>
                Some("the binary MOF - compiled class definitions"),
            "97845ED0-4E6D-11DE-8A39-0800200C9A66" =>
                Some("ASUS management interface (asus-wmi)"),
            "0B3CBB35-E3C2-45ED-91C2-4C5A6D195D1C" =>
                Some("ASUS hotkey and status events (asus-wmi)"),
            "466747A0-70EC-11DE-8A39-0800200C9A66" =>
                Some("ASUS WMI event, alternative GUID"),
            "ABBC0F6D-8EA1-11D1-00A0-C90629100000" =>
                Some("Microsoft WMI method block"),
            _ => None,
        }
    }

    /// Whether the entry is self-consistent. A declared instance count
    /// of zero means the block exists and has nothing in it, which no
    /// driver can use and no firmware should publish.
    pub fn sane(&self) -> bool {
        self.instances > 0 && (self.is_event() || self.method(b"WM").is_some())
    }
}

/// Read a `_WDG` buffer into entries.
///
/// A trailing partial entry is dropped rather than guessed at: twenty
/// bytes is the unit, and firmware that produced a buffer which is not
/// a multiple of twenty has said something this cannot interpret.
pub fn blocks(bytes: &[u8]) -> Vec<Block> {
    let mut out = Vec::new();
    for entry in bytes.chunks_exact(20) {
        let mut guid = [0u8; 16];
        guid.copy_from_slice(&entry[0..16]);
        out.push(Block {
            guid,
            object_id: [entry[16], entry[17]],
            instances: entry[18],
            flags: entry[19],
        });
    }
    out
}

/// Every `_WDG` in the namespace, with the device it belongs to.
pub fn tables(space: &crate::aml::Namespace) -> Vec<(usize, Vec<Block>)> {
    let mut out = Vec::new();
    for i in 0..space.nodes.len() {
        if space.nodes[i].name != *b"_WDG" {
            continue;
        }
        if let crate::aml::Kind::Named(v) = &space.nodes[i].kind {
            let bytes = space.bytes_of(v);
            if bytes.len() >= 20 {
                out.push((space.nodes[i].parent, blocks(&bytes)));
            }
        }
    }
    out
}

/// What a `_WDG` entry promises, checked against what the firmware
/// actually defines.
///
/// The table is a claim: it says a method of a given name exists and
/// takes a given kind of call. Looking each name up turns that claim
/// into something verified - and a name in the table with no method
/// behind it is a real fault in the firmware, not in the reader.
pub struct Bound {
    pub name: [u8; 4],
    pub purpose: &'static str,
    /// The node, if the firmware defines it.
    pub node: Option<usize>,
    pub args: usize,
    pub body: usize,
    /// Whether what is there is a method at all. A data block is
    /// allowed to be a plain value instead - `WQMO` on this laptop is
    /// a 2,624-byte buffer sitting in the namespace, not a method that
    /// returns one - and reporting that as a method with no arguments
    /// and no body says the wrong thing twice.
    pub is_method: bool,
    /// For a value, how many bytes it holds.
    pub size: usize,
}

pub fn bind(space: &crate::aml::Namespace, device: usize, b: &Block) -> Vec<Bound> {
    b.candidates()
        .into_iter()
        .map(|(name, purpose)| {
            let node = space.child_named(device, &name);
            let mut args = 0;
            let mut body = 0;
            let mut is_method = false;
            let mut size = 0;
            match node.map(|n| &space.nodes[n].kind) {
                Some(crate::aml::Kind::Method { args: a, from, to, .. }) => {
                    args = *a as usize;
                    body = to.saturating_sub(*from);
                    is_method = true;
                }
                Some(crate::aml::Kind::Named(v)) => {
                    size = space.bytes_of(v).len();
                }
                _ => {}
            }
            Bound { name, purpose, node, args, body, is_method, size }
        })
        .collect()
}
