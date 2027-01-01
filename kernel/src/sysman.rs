//! The list of what the stick carries for the system, and what to do
//! about it: `SYSTEM.MAN`.
//!
//! The stick is how a build gets to the machine. Once Muninn has a
//! partition of its own there (`settle.rs`), what the stick carries is
//! copied to it and read from it, and the stick is not read again for
//! anything that has not changed. What has changed is known from this
//! list and not from looking: the stick reads forty megabytes a second,
//! and a gigabyte and a half of it read to find out that nothing is new
//! would be forty seconds of every boot.
//!
//! `tools/carries.py` writes the list when the stick is staged, a line a
//! file - the checksum of its bytes, its length, its path:
//!
//! ```text
//! MUNINN SYSTEM 1
//! 1c291ca3 52736 KERNEL32.DLL
//! 0f3b9a11 1200 page\PAGE.HTM
//! END 2 5e0c77a1
//! ```
//!
//! The last line counts the others and sums every byte before it, so a
//! list cut short or changed is no list. The partition keeps the list it
//! was last brought up to date from, under the same name, written after
//! everything it speaks of: what that copy says is there, is.
//!
//! Only what is listed is ever copied, written over or removed there. A
//! file a program made on the partition is in no list, and nothing here
//! touches it.
//!
//! Nothing in this file reads a disk: it is built on the computer this is
//! written on as well (`tools/fatcheck`).

use alloc::string::String;
use alloc::vec::Vec;

pub const NAME: &str = "SYSTEM.MAN";
const HEAD: &str = "MUNINN SYSTEM 1";
/// More lines than this is not a list anybody wrote.
const MOST: usize = 200_000;

/// One file the stick carries: the CRC-32 of its bytes, how many, and its
/// path from the root, with backslashes.
#[derive(Clone, Debug, PartialEq)]
pub struct Carried {
    pub sum: u32,
    pub size: u64,
    pub path: String,
}

/// The files a list names, or None if it is not a whole one.
pub fn parse(text: &[u8]) -> Option<Vec<Carried>> {
    let text = core::str::from_utf8(text).ok()?;
    let end = text.rfind("END ")?;
    if end != 0 && !text[..end].ends_with('\n') {
        return None;
    }
    // The last line whole, to its end: eight digits and the line's end.
    let mut last = text[end..].strip_suffix('\n')?.split(' ');
    let (_, count, sum) = (last.next()?, last.next()?.parse::<usize>().ok()?, last.next()?);
    if last.next().is_some() || sum.len() != 8 || count > MOST
        || u32::from_str_radix(sum, 16).ok()? != crate::journal::sum(text[..end].as_bytes())
    {
        return None;
    }
    let mut lines = text[..end].lines();
    if lines.next()? != HEAD {
        return None;
    }
    let mut all = Vec::new();
    all.try_reserve_exact(count).ok()?;
    for line in lines {
        let mut parts = line.splitn(3, ' ');
        let sum = u32::from_str_radix(parts.next()?, 16).ok()?;
        let size = parts.next()?.parse::<u64>().ok()?;
        let path = parts.next()?;
        // A path from the root and down, and nothing that could mean
        // anywhere else.
        if path.is_empty() || path.starts_with('\\') || path.ends_with('\\') || path.contains('/')
            || path.split('\\').any(|part| part.is_empty() || part == "." || part == "..")
        {
            return None;
        }
        all.push(Carried { sum, size, path: String::from(path) });
    }
    (all.len() == count).then_some(all)
}

/// A list as `parse` reads it.
pub fn write(all: &[Carried]) -> String {
    use core::fmt::Write;
    let mut text = String::new();
    let _ = writeln!(text, "{}", HEAD);
    for c in all {
        let _ = writeln!(text, "{:08x} {} {}", c.sum, c.size, c.path);
    }
    let sum = crate::journal::sum(text.as_bytes());
    let _ = writeln!(text, "END {} {:08x}", all.len(), sum);
    text
}

/// Two paths that are one file on a volume that does not tell case apart.
fn same(a: &str, b: &str) -> bool {
    a.eq_ignore_ascii_case(b)
}

/// What bringing the partition up to date comes to.
#[derive(Debug, Default, PartialEq)]
pub struct Plan {
    /// To be copied from the stick: new there, changed there, or not on
    /// the partition as its own list says it is.
    pub copy: Vec<Carried>,
    /// To be removed from the partition: what its list says came from the
    /// stick and the stick no longer carries.
    pub remove: Vec<String>,
    /// As they are: listed the same on both, and there.
    pub same: usize,
}

/// `stick` is what the stick carries now, `own` what the partition's list
/// says it was brought up to date from (nothing, the first time), and
/// `there` says whether the partition has a file of that length at a path.
pub fn plan(stick: &[Carried], own: &[Carried], mut there: impl FnMut(&str, u64) -> bool) -> Plan {
    let mut plan = Plan::default();
    for c in stick {
        let listed = own.iter().any(|o| same(&o.path, &c.path) && o.sum == c.sum && o.size == c.size);
        if listed && there(&c.path, c.size) {
            plan.same += 1;
        } else {
            plan.copy.push(c.clone());
        }
    }
    for o in own {
        if !stick.iter().any(|c| same(&c.path, &o.path)) {
            plan.remove.push(o.path.clone());
        }
    }
    plan
}
