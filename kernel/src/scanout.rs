//! `gpu display`: what the display engine is showing, and the firmware's
//! account of it. The first two steps of design/DISPLAY.md. They change
//! nothing: one reads registers, the other asks questions and gives back
//! the one object it makes.

use crate::commands::{desktop_card, status_name, with_firmware_within, Firmware};
use crate::display::*;
use crate::gsp::alloc::{OUR_DEVICE, OUR_PREFIX};
use crate::gsp::regs::pramin;
use crate::nvidia::{answered, show, Card};
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

pub fn command(words: &[&str]) {
    let Some(card) = desktop_card() else {
        crate::log_println!("  display: the desktop holds no card");
        return;
    };
    match words {
        [] => read(&card),
        ["ask"] => ask(&card),
        _ => crate::println!("  gpu display [ask]"),
    }
}

fn wait(ms: u64) {
    let began = crate::time::cycles();
    while crate::time::us_since(began) < ms * 1000 {
        crate::thread::sleep_at_most(5);
    }
}

/// Whether the picture lives and nobody complained (section 5). Said before
/// and after anything that could change it. True when the head counts frames.
fn witness(card: &Card, why: &str) -> bool {
    let (before, began) = (card.read(0x61_6330), crate::time::cycles());
    wait(200);
    let (after, us) = (card.read(0x61_6330), crate::time::us_since(began));
    let frames = frames_between(before, after);
    let alive = answered(before) && answered(after) && frames > 0;
    crate::log_println!("  display: witness, {}: {} frame(s) in {} us, line {}, head mode {} - {}", why,
        frames, us, after & 0xffff, card.read(0x61_2078) >> 8 & 3,
        if alive { "the head counts" } else { "THE HEAD STANDS STILL" });
    crate::log_println!("  display:   window 0 offset {} context {} put {} get {}; states: core {} window {}",
        show(card.read(window_armed(0, OFFSET))), show(card.read(window_armed(0, CONTEXT_DMA_ISO))),
        show(card.read(0x69_0000)), show(card.read(0x69_0004)),
        show(card.read(0x61_0630)), show(card.read(0x61_0664)));
    for channel in 0..2u64 {
        let at = 0x61_1020 + 12 * channel;
        crate::log_println!("  display:   channel {} exception {} {} {}", channel, show(card.read(at)),
            show(card.read(at + 4)), show(card.read(at + 8)));
    }
    crate::log_println!("  display:   supervisor {} window exceptions {} other {} blank enable {}",
        show(card.read(0x61_1c30)), show(card.read(0x61_1ec0)), show(card.read(0x61_07a8)),
        show(card.read(0x61_1d80)));
    alive
}

/// One table of methods, armed beside assembly. A method that is 0 in both
/// is only named. How many did not have the value they were due.
fn say_methods(card: &Card, what: &str, table: &[Method], armed: impl Fn(u32) -> u64,
               assembly: impl Fn(u32) -> u64) -> u32 {
    let mut zero = Vec::new();
    let mut wrong = 0;
    for Method(at, name, due) in table {
        let (a, b) = (card.read(armed(*at)), card.read(assembly(*at)));
        let as_due = due.map_or(true, |d| d == a);
        wrong += !as_due as u32;
        if (a, b) == (0, 0) && as_due {
            zero.push(*name);
            continue;
        }
        crate::log_println!("  display: {} {:#06x} {:<24} armed {} assembly {}{}", what, at, name, show(a),
            show(b), match due {
                Some(d) if !as_due => format!(" - {:#010x} was due", d),
                Some(_) => String::from(" - as due"),
                None => String::new(),
            });
    }
    crate::log_println!("  display: {} 0 in both: {}", what, zero.join(", "));
    wrong
}

/// The names the UEFI gave its memory, from its own table. The pieces with
/// their names, for whoever wants to look one up.
fn names(card: &Card) -> Vec<(Name, Piece)> {
    let (place, at) = (card.read(0x61_0010), card.read(0x61_0014));
    crate::log_println!("  display: instance memory: {} at {}", show(place), show(at));
    let mut found = Vec::new();
    if !answered(place) || !answered(at) || place & 0xb != 0x9 {
        crate::log_println!("  display:   not in the card's memory, or not in use: no names to read");
        return found;
    }
    let base = (at as u64) << 16;
    let read = |offset: u64| pramin::read(card, base + offset).filter(|v| answered(*v));
    for slot in 0..HASH_ENTRIES as u64 {
        let (Some(handle), Some(context)) = (read(slot * 8), read(slot * 8 + 4)) else {
            crate::log_println!("  display:   slot {} could not be read; stopping", slot);
            break;
        };
        let Some(name) = Name::read(handle, context) else { continue };
        let mut words = [0; 5];
        for (i, w) in words.iter_mut().enumerate() {
            // One at the very end has its last words past the end.
            if name.at as u64 + i as u64 * 4 < INSTANCE_BYTES {
                *w = read(name.at as u64 + i as u64 * 4).unwrap_or(0);
            }
        }
        let piece = Piece::read(words);
        if found.len() < 40 {
            crate::log_println!("  display:   slot {} name {:#010x} client {:#x} channel {} at {:#x}: {:x?}, \
                {:#x}-{:#x} in {}{}", slot, handle, name.client, name.channel, name.at, words, piece.first,
                piece.last, piece.place(),
                if hash_slot(name.client, name.channel, handle) as u64 == slot { "" }
                else { " - not the slot it hashes to" });
        }
        found.push((name, piece));
    }
    crate::log_println!("  display:   {} name(s)", found.len());
    found
}

fn read(card: &Card) {
    crate::serial::save_now("before reading the display engine");
    let counts = witness(card, "before reading");
    crate::log_println!("  display: owner {} lock {}", show(card.read(0x62_54e8)), show(card.read(0x62_5f04)));
    say_methods(card, "core", CORE, core_armed, core_assembly);
    let head_wrong = say_methods(card, "head 0", HEAD, core_armed, core_assembly);
    let window_wrong = say_methods(card, "window 0", WINDOW, |a| window_armed(0, a), |a| window_assembly(0, a));
    let other = card.read(window_armed(1, CONTEXT_DMA_ISO));
    crate::log_println!("  display: window 1 context dma, surface: {}", show(other));
    for sor in 0..4 {
        let v = card.read(core_armed(0x300 + sor * 0x20));
        if answered(v) && v & 0xff != 0 {
            let (heads, how) = output(v);
            crate::log_println!("  display: output {} has heads {:#x} by {}", sor, heads, how);
        }
    }
    let mode = Mode::of(|a| card.read(core_armed(a)));
    let names = names(card);

    let surface = card.read(window_armed(0, CONTEXT_DMA_ISO));
    let offset = card.read(window_armed(0, OFFSET));
    // Window 0 is channel 1.
    let base = names.iter().find(|(n, _)| n.handle == surface && n.channel == 1).map(|(_, p)| p.first);
    match mode {
        Some(m) => crate::println!("  display: head 0 is {}x{} at {}.{:03} Hz, {} of its words not as due",
            m.width, m.height, m.millihertz() / 1000, m.millihertz() % 1000, head_wrong),
        None => crate::println!("  display: head 0 has no mode"),
    }
    if surface == 0 || !answered(surface) || !answered(offset) {
        crate::println!("  display: window 0 names no surface: {} {}", show(surface), show(offset));
    } else {
        crate::println!("  display: window 0 shows {:#x} into {:#010x}, which {}; {} of its words not as due",
            (offset as u64) << 8, surface, match base {
                Some(b) => format!("begins at {:#x}", b),
                None => String::from("is a name not found"),
            }, window_wrong);
    }
    let still = witness(card, "after reading");
    crate::println!("  display: the head {}", if counts && still { "counts frames" } else { "STANDS STILL" });
    crate::serial::save_now("the display engine is read");
}

/// `NV04_DISPLAY_COMMON`, and the handle ours goes by.
const COMMON: u32 = 0x73;
const OUR_COMMON: u32 = OUR_PREFIX | 0xd73;

/// Ask, and say how it went. The answer when it is one.
fn asked(fw: &mut Firmware, name: &str, cmd: u32, bytes: usize, words: &[(usize, u32)]) -> Option<Vec<u8>> {
    let p = params(bytes, words);
    // The two of the 0x2080 class are the firmware's own, for its own
    // client; the rest are for the display object.
    let (status, answer) = match cmd >> 16 {
        0x2080 => fw.internal(cmd, &p),
        _ => fw.control(OUR_COMMON, cmd, &p),
    };
    let words: Vec<u32> = (0..bytes / 4).filter_map(|i| word(&answer, i * 4)).collect();
    crate::log_println!("  display: {} ({:#x}): {} {:x?}", name, cmd, status_name(status), words);
    (status == 0 && answer.len() >= bytes).then_some(answer)
}

fn ask(card: &Card) {
    crate::serial::save_now("before asking the firmware about the display");
    let before = witness(card, "before asking");
    let made = with_firmware_within(2000, |fw| {
        let version = asked(fw, "ip version", 0x2080_0a4b, 4, &[]);
        let facts = asked(fw, "static info", 0x2080_0a01, 28, &[]);
        if version.is_none() || facts.is_none() {
            crate::println!("  display: the firmware will not speak of the display to its own client");
        }
        let status = fw.make(OUR_DEVICE, OUR_COMMON, COMMON, &[]);
        crate::println!("  display: the display object: {}", status_name(status));
        if status != 0 {
            return false;
        }
        asked(fw, "heads", 0x73_0102, 12, &[]);
        asked(fw, "head mask", 0x73_0287, 8, &[]);
        let at = |a: &Option<Vec<u8>>, i| a.as_ref().and_then(|a| word(a, i)).unwrap_or(0);
        let supported = at(&asked(fw, "displays there can be", 0x73_0120, 12, &[]), 4);
        // 1 at 4: from what is known already, without asking the cables.
        let there = at(&asked(fw, "displays there are", 0x73_0122, 16, &[(4, 1), (8, supported)]), 8);
        let lit = at(&asked(fw, "displays lit at boot", 0x73_0166, 8, &[]), 4);
        for head in 0..4 {
            asked(fw, &format!("head {} shows", head), 0x73_0126, 16, &[(4, head)]);
        }
        for display in (0..32).map(|i| 1u32 << i).filter(|d| (supported | there | lit) & d != 0) {
            asked(fw, &format!("display {:#x} output", display), 0x73_028b, 56, &[(4, display)]);
            let flags = at(&asked(fw, &format!("display {:#x} panel", display), 0x73_1140, 16, &[(4, display)]), 8);
            // Bit 15: a panel built in. Only that has a light, and only a
            // lit one has a link.
            if flags >> 15 & 1 != 0 || lit & display != 0 {
                asked(fw, &format!("display {:#x} link", display), 0x73_1360, 16, &[(4, display)]);
                asked(fw, &format!("display {:#x} light", display), 0x73_0291, 16, &[(4, display)]);
            }
        }
        crate::log_println!("  display: the display object given back: {}", status_name(fw.free(OUR_COMMON)));
        true
    });
    let after = witness(card, "after asking");
    match made {
        None => crate::println!("  display: no firmware to ask"),
        Some(made) => crate::println!("  display: {}; the head {}",
            if made { "asked" } else { "the object was refused" },
            if before && after { "counts frames" } else { "STANDS STILL" }),
    }
    crate::serial::save_now("the firmware has been asked about the display");
}
