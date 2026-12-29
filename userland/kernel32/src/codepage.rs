//! Code pages and letter case: the tables, and looking things up in them.
//!
//! Three pages have jobs. 1252 is the ANSI page, which every `A` call's
//! bytes are in; 437 is the OEM page, which a console starts in; and
//! UTF-8 is neither, but is what a program asks for by number. The rest
//! are here because a program may name them. A page that is not here is
//! refused, as Windows refuses one that is not installed: the double-byte
//! pages (932, 936, 949, 950) are the ones to know about.
//!
//! Nothing here calls anything, so `tools/pathcheck` tests it as it is.

use super::nlsdata::{LOWER, PAGES, UPPER};

pub const ANSI: u32 = 1252;
pub const OEM: u32 = 437;
pub const UTF8: u32 = 65001;

/// One single-byte page. ASCII is ASCII in all of them.
pub struct Page {
    pub number: u32,
    /// What 0x80 and up are. A byte the page leaves undefined is a
    /// private-use unit from U+F8xx, which is what Windows gives.
    pub high: &'static [u16; 128],
    /// Units the page has not got but has something close to, in order,
    /// and the byte for each.
    pub fit: &'static [u16],
    pub fit_as: &'static [u8],
}

/// How a unit went into a page.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Fit {
    Exact(u8),
    /// Not the character, but the nearest there is.
    Best(u8),
    None,
}

impl Page {
    pub fn wide(&self, b: u8) -> u16 {
        if b < 0x80 { b as u16 } else { self.high[b as usize - 0x80] }
    }

    pub fn byte(&self, u: u16) -> Fit {
        if u < 0x80 {
            return Fit::Exact(u as u8);
        }
        if let Some(i) = self.high.iter().position(|&h| h == u) {
            return Fit::Exact(0x80 + i as u8);
        }
        match self.fit.binary_search(&u) {
            Ok(i) => Fit::Best(self.fit_as[i]),
            Err(_) => Fit::None,
        }
    }

    /// Whether a byte is one the page does not define.
    pub fn undefined(&self, b: u8) -> bool {
        (0xF800..0xF900).contains(&self.wide(b))
    }
}

/// The number a program's code page means: `CP_ACP`, `CP_OEMCP`,
/// `CP_MACCP` and `CP_THREAD_ACP` are names for others.
pub fn number(named: u32) -> u32 {
    match named {
        0 | 3 => ANSI,
        1 => OEM,
        2 => 10000,
        n => n,
    }
}

/// A single-byte page by number, `number` having been asked first.
pub fn page(number: u32) -> Option<&'static Page> {
    PAGES.iter().copied().find(|p| p.number == number)
}

/// One byte of an `A` call as UTF-16.
pub fn wide_from_ansi(b: u8) -> u16 {
    if b < 0x80 { b as u16 } else { page(ANSI).map_or(b as u16, |p| p.wide(b)) }
}

/// One UTF-16 unit as an `A` call gives it back, if the page has it or
/// anything near it.
pub fn ansi_from_wide(u: u16) -> Option<u8> {
    match page(ANSI)?.byte(u) {
        Fit::Exact(b) | Fit::Best(b) => Some(b),
        Fit::None => None,
    }
}

fn moved(c: u16, by: &[(u16, u16, u16, u16)]) -> u16 {
    let i = by.partition_point(|r| r.1 < c);
    match by.get(i) {
        Some(&(first, _, step, delta)) if c >= first && (c - first) % step == 0 => c.wrapping_add(delta),
        _ => c,
    }
}

/// The capital of a letter, or the unit itself. One unit to one unit,
/// so a sharp s stays one.
pub fn upper(c: u16) -> u16 {
    match c {
        0x61..=0x7A => c - 0x20,
        0..=0x7F => c,
        _ => moved(c, &UPPER),
    }
}

pub fn lower(c: u16) -> u16 {
    match c {
        0x41..=0x5A => c + 0x20,
        0..=0x7F => c,
        _ => moved(c, &LOWER),
    }
}
