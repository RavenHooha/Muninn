//! How deep a core may sleep here, as the firmware says it: `_CST`.
//!
//! A list for each processor, each entry a place to ask, a kind, and how
//! long the way back takes. C1 is the `hlt` instruction everywhere and
//! needs no asking. C2 on an AMD part is a port: reading it stops the core
//! until an interrupt is pending, with more of it switched off.

use crate::aml::{Kind, Namespace, Value};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Deeper {
    pub port: u16,
    /// Microseconds to wake.
    pub latency: u32,
}

/// The C2 of the first processor that has a list, if it is a port. Every
/// core of this laptop's gives the same.
pub fn second(space: &Namespace) -> Option<Deeper> {
    space.nodes.iter().filter(|n| &n.name == b"_CST").find_map(|n| {
        let Kind::Named(Value::Package(list)) = &n.kind else { return None };
        list.iter().find_map(|entry| {
            let Value::Package(e) = entry else { return None };
            let [place, kind, latency, ..] = &e[..] else { return None };
            if kind.as_int() != 2 {
                return None;
            }
            // A generic register descriptor: its tag and length, then
            // the space - 1 is ports - and at 7 the address.
            let b = space.bytes_of(place);
            if b.len() < 15 || b[0] != 0x82 || b[3] != 1 {
                return None;
            }
            let at = u64::from_le_bytes(b[7..15].try_into().ok()?);
            let port = u16::try_from(at).ok().filter(|p| *p != 0)?;
            Some(Deeper { port, latency: latency.as_int() as u32 })
        })
    })
}
