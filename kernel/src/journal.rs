//! What is about to change on a disk, written down first.
//!
//! A file made, renamed or removed is a change in several places: the table
//! of clusters, twice, and one directory or two. `fat.rs` writes them in an
//! order that is safe to be cut off in, but they no longer go to the stick
//! one by one. They wait in memory (`pages.rs`), and a second's worth goes
//! out together, in the order it lies on the stick. A power cut in the middle
//! of that would leave a name whose clusters are free already, or a file with
//! no name.
//!
//! So what belongs together goes first into one file, in one row, with a sum
//! over all of it. Then to its places. If the power goes before the sum is
//! right, nothing was changed yet; if it goes after, the next boot does it
//! again from the file. What is in files is not written down: it goes to the
//! stick before anything says where it is.
//!
//! The stick may have been in another computer in between. For each sector
//! the file also has the sum of what was there before, and if any of them is
//! neither what it was nor what it should become, somebody else was at it,
//! and nothing is done.
//!
//! ```text
//!   a sector  who, how many pages, the sum of the rest
//!   n * 48    which pages, which sectors of each, and the sums of what
//!             was there: to the end of a sector
//!   the rest  those sectors
//! ```
//!
//! Only the sectors that change, and not the pages they are in. A change
//! to a file is a sector of the table, twice, and a sector of a directory;
//! written down as pages that was 4 KiB each for 512 bytes of news, and the
//! laptop's stick takes a megabyte a second (2026-12-31). A program asks
//! for its file to be safe several times a second, and each asking is one
//! of these. The file as it was until then, every page whole, is still
//! finished if the last boot left one (`recover`), and never written.
//!
//! No lock and no disk of its own, as `pages.rs`: `tools/fatcheck` cuts the
//! power after every single sector of it.

use crate::pages::{Dev, PAGE, SECTOR};
use alloc::boxed::Box;
use alloc::vec::Vec;

pub const NAME: &str = "JOURNAL.BIN";
pub const SIZE: usize = 4 << 20;
const MAGIC: &[u8; 32] = b"MUNINN JOURNAL 2: do not change\n";
/// With every page whole, as it was.
const MAGIC_WHOLE: &[u8; 32] = b"MUNINN JOURNAL 1: do not change\n";
const ENTRY: usize = 48;
const PER: usize = PAGE / SECTOR;
/// The most pages one go can have.
pub const MOST: usize = (SIZE - PAGE) / (PAGE + ENTRY) - 1;
/// One command's worth.
const PIECE: usize = 64 << 10;

/// CRC-32, eight tables of it, so that a second's worth costs next to
/// nothing.
static TABLES: [[u32; 256]; 8] = {
    let mut t = [[0u32; 256]; 8];
    let mut i = 0;
    while i < 256 {
        let mut c = i as u32;
        let mut k = 0;
        while k < 8 {
            c = if c & 1 != 0 { c >> 1 ^ 0xEDB8_8320 } else { c >> 1 };
            k += 1;
        }
        t[0][i] = c;
        i += 1;
    }
    let mut n = 1;
    while n < 8 {
        let mut i = 0;
        while i < 256 {
            t[n][i] = t[n - 1][i] >> 8 ^ t[0][(t[n - 1][i] & 0xFF) as usize];
            i += 1;
        }
        n += 1;
    }
    t
};

pub fn sum(data: &[u8]) -> u32 {
    !more(!0, data)
}

/// The same a piece at a time: begun with all ones, each piece in the
/// order it comes, and all of its bits turned over at the end.
pub fn more(sum: u32, data: &[u8]) -> u32 {
    let mut c = sum;
    let (eights, rest) = data.as_chunks::<8>();
    for b in eights {
        let v = u64::from_le_bytes(*b) ^ c as u64;
        c = 0;
        for (n, t) in TABLES.iter().rev().enumerate() {
            c ^= t[(v >> (8 * n) & 0xFF) as usize];
        }
    }
    for &b in rest {
        c = c >> 8 ^ TABLES[0][((c ^ b as u32) & 0xFF) as usize];
    }
    c
}

/// A page that is to change: its number on the disk, which of its sectors,
/// what it will be, and of the sectors in `known` the sum of what the disk
/// has now.
pub struct Owed {
    pub page: u64,
    pub sectors: u8,
    pub data: Box<[u8; PAGE]>,
    pub known: u8,
    pub before: [u32; PER],
}

/// The file's own sectors: runs of them, the first and how many.
#[derive(Clone)]
pub struct Place(pub Vec<(u64, u64)>);

impl Place {
    /// The sectors that `len` bytes from `at` are, as runs with where each
    /// begins in those bytes.
    fn each(&self, at: usize, len: usize, mut f: impl FnMut(u64, usize, usize) -> bool) -> bool {
        let (mut skip, mut done) = ((at / SECTOR) as u64, 0usize);
        for &(first, count) in &self.0 {
            if done == len {
                break;
            }
            if skip >= count {
                skip -= count;
                continue;
            }
            while skip < count && done < len {
                let n = (((count - skip) as usize) * SECTOR).min(len - done).min(PIECE);
                if !f(first + skip, done, n) {
                    return false;
                }
                skip += (n / SECTOR) as u64;
                done += n;
            }
            skip = 0;
        }
        done == len
    }
    fn read(&self, dev: &mut impl Dev, at: usize, into: &mut [u8]) -> bool {
        self.each(at, into.len(), |lba, from, n| dev.read(lba, &mut into[from..from + n]))
    }
    fn write(&self, dev: &mut impl Dev, at: usize, from: &[u8]) -> bool {
        self.each(at, from.len(), |lba, a, n| dev.write(lba, &from[a..a + n]))
    }
}

#[derive(Debug, PartialEq, Clone, Copy)]
pub enum Failed {
    /// The disk refused something, or there is no memory. It is all still
    /// owed.
    Refused,
    /// The file is not this boot's: another stick.
    Another,
}

fn head(id: u64, count: u32, rest: u32) -> [u8; SECTOR] {
    let mut h = [0u8; SECTOR];
    h[..32].copy_from_slice(MAGIC);
    h[32..40].copy_from_slice(&id.to_le_bytes());
    h[40..44].copy_from_slice(&count.to_le_bytes());
    h[44..48].copy_from_slice(&rest.to_le_bytes());
    let own = sum(&h[..48]);
    h[48..52].copy_from_slice(&own.to_le_bytes());
    h
}

/// Whose it is, how many pages, and their sum: of a file that begins with
/// `magic`.
fn read_head(h: &[u8], magic: &[u8; 32]) -> Option<(u64, u32, u32)> {
    let u32_at = |at: usize| u32::from_le_bytes([h[at], h[at + 1], h[at + 2], h[at + 3]]);
    (h[..32] == magic[..] && u32_at(48) == sum(&h[..48]))
        .then(|| (u32_at(32) as u64 | (u32_at(36) as u64) << 32, u32_at(40), u32_at(44)))
}

/// From now on it is `id`'s, and there is nothing in it.
pub fn claim(dev: &mut impl Dev, place: &Place, id: u64) -> bool {
    place.write(dev, 0, &head(id, 0, 0)) && dev.flush()
}

/// How long the list of pages is: to the end of a sector, or of a page in a
/// file with every page whole.
fn index_bytes(count: usize, whole: bool) -> usize {
    (count * ENTRY).next_multiple_of(if whole { PAGE } else { SECTOR })
}

/// The sectors of a page that `sectors` names, in order.
fn named(sectors: u8) -> impl Iterator<Item = usize> {
    (0..PER).filter(move |s| sectors & 1 << s != 0)
}

fn ok(b: bool) -> Result<(), Failed> {
    if b { Ok(()) } else { Err(Failed::Refused) }
}

/// All of `pages`, or none of them, whenever the power goes. At most `MOST`,
/// by their numbers. Both halves at once: the kernel tells whoever waits
/// between the two (`stick.rs`).
#[allow(dead_code)]
pub fn commit(dev: &mut impl Dev, place: &Place, id: u64, pages: &[Owed]) -> Result<(), Failed> {
    if pages.is_empty() {
        return Ok(());
    }
    write_down(dev, place, id, pages)?;
    finish(dev, place, id, pages)
}

/// The second half of it: each page to its place, and then the file says
/// that there is nothing left to do.
pub fn finish(dev: &mut impl Dev, place: &Place, id: u64, pages: &[Owed]) -> Result<(), Failed> {
    let sectors = pages.iter().flat_map(|p| named(p.sectors).map(move |s| (p.page * PER as u64 + s as u64, &p.data[s * SECTOR..][..SECTOR])));
    ok(put(dev, sectors) && dev.flush())?;
    // Done with. If this does not get there, the next boot finds every page
    // as it should be and leaves them.
    place.write(dev, 0, &head(id, 0, 0));
    Ok(())
}

/// The first half of it. From here on it will be done, now or at the next
/// boot.
pub fn write_down(dev: &mut impl Dev, place: &Place, id: u64, pages: &[Owed]) -> Result<(), Failed> {
    let mut first = [0u8; SECTOR];
    ok(place.read(dev, 0, &mut first))?;
    if read_head(&first, MAGIC).is_none_or(|h| h.0 != id) {
        return Err(Failed::Another);
    }
    let mut all: Vec<u8> = Vec::new();
    let index = index_bytes(pages.len(), false);
    let sectors: usize = pages.iter().map(|p| p.sectors.count_ones() as usize).sum();
    let size = SECTOR + index + sectors * SECTOR;
    ok(pages.len() <= MOST && size <= SIZE && all.try_reserve_exact(size).is_ok())?;
    // At most the file.
    all.resize(size, 0u8);
    let mut at = SECTOR + index;
    for (i, p) in pages.iter().enumerate() {
        let e = &mut all[SECTOR + i * ENTRY..][..ENTRY];
        e[..8].copy_from_slice(&p.page.to_le_bytes());
        (e[8], e[9]) = (p.sectors, p.known);
        for (to, b) in e[16..].chunks_exact_mut(4).zip(p.before) {
            to.copy_from_slice(&b.to_le_bytes());
        }
        for s in named(p.sectors) {
            all[at..at + SECTOR].copy_from_slice(&p.data[s * SECTOR..][..SECTOR]);
            at += SECTOR;
        }
    }
    let rest = sum(&all[SECTOR..]);
    all[..SECTOR].copy_from_slice(&head(id, pages.len() as u32, rest));
    ok(place.write(dev, 0, &all) && dev.flush())
}

/// Sectors to their places - each its number and what it is to be - those
/// that lie in a row in one go.
fn put<'a>(dev: &mut impl Dev, sectors: impl Iterator<Item = (u64, &'a [u8])>) -> bool {
    let mut row: Vec<u8> = Vec::new();
    let mut from = 0u64;
    if row.try_reserve_exact(PIECE).is_err() {
        return false;
    }
    for (lba, data) in sectors {
        if !row.is_empty() && (lba != from + (row.len() / SECTOR) as u64 || row.len() == PIECE) {
            if !dev.write(from, &row) {
                return false;
            }
            row.clear();
        }
        if row.is_empty() {
            from = lba;
        }
        row.extend_from_slice(&data[..SECTOR]);
    }
    row.is_empty() || dev.write(from, &row)
}

#[derive(Debug, PartialEq, Clone, Copy)]
pub enum Found {
    /// There was nothing to do.
    Nothing,
    /// The last thing it did was cut off, and is done now: so many pages.
    Finished(usize),
    /// It was cut off, and somebody has changed the disk since.
    Overtaken,
    /// The disk would not.
    Refused,
}

/// At a boot, before anything on the disk is believed.
pub fn recover(dev: &mut impl Dev, place: &Place) -> Found {
    let mut first = [0u8; SECTOR];
    if !place.read(dev, 0, &mut first) {
        return Found::Refused;
    }
    // As it is written now, or with every page whole, as it was.
    let ((id, count, rest), whole) = match (read_head(&first, MAGIC), read_head(&first, MAGIC_WHOLE)) {
        (Some(said), _) => (said, false),
        (None, Some(said)) => (said, true),
        (None, None) => return Found::Nothing,
    };
    let count = count as usize;
    if count == 0 || count > MOST {
        return Found::Nothing;
    }
    let (from, index) = (if whole { PAGE } else { SECTOR }, index_bytes(count, whole));
    let mut all: Vec<u8> = Vec::new();
    if all.try_reserve_exact(index).is_err() {
        return Found::Refused;
    }
    // At most the file.
    all.resize(index, 0u8);
    if !place.read(dev, from, &mut all) {
        return Found::Refused;
    }
    // The list says how much follows it. Cut off while it was written, it
    // may say anything.
    let sectors: usize = if whole { count * PER } else { (0..count).map(|i| all[i * ENTRY + 8].count_ones() as usize).sum() };
    if from + index + sectors * SECTOR > SIZE {
        return Found::Nothing;
    }
    if all.try_reserve_exact(sectors * SECTOR).is_err() {
        return Found::Refused;
    }
    // At most the file, and reserved.
    all.resize(index + sectors * SECTOR, 0u8);
    if !place.read(dev, from + index, &mut all[index..]) {
        return Found::Refused;
    }
    if sum(&all) != rest {
        // Cut off while it was written down: its places are as they were.
        return Found::Nothing;
    }
    // Where each page's sectors begin in it.
    let all = &all[..];
    let mut begins: Vec<usize> = Vec::new();
    if begins.try_reserve_exact(count).is_err() {
        return Found::Refused;
    }
    let mut at = index;
    for i in 0..count {
        begins.push(at);
        at += if whole { PAGE } else { all[i * ENTRY + 8].count_ones() as usize * SECTOR };
    }
    let begins = &begins[..];
    // Each sector that is to change: its number, whether what was there is
    // known and its sum, and what it is to be.
    let each = || {
        (0..count).flat_map(move |i| {
            let e = &all[i * ENTRY..][..ENTRY];
            let mut n = [0u8; 8];
            n.copy_from_slice(&e[..8]);
            let (page, sectors, known) = (u64::from_le_bytes(n), e[8], e[9]);
            named(sectors).enumerate().map(move |(nth, s)| {
                let data = &all[begins[i] + if whole { s } else { nth } * SECTOR..][..SECTOR];
                (page * PER as u64 + s as u64, known & 1 << s != 0, &e[16 + s * 4..][..4], data)
            })
        })
    };
    let mut there = [0u8; SECTOR];
    let mut missing = false;
    for (lba, known, before, data) in each() {
        if !dev.read(lba, &mut there) {
            return Found::Refused;
        }
        if there[..] == data[..] {
            continue;
        }
        missing = true;
        if known && sum(&there).to_le_bytes() != before[..] {
            return Found::Overtaken;
        }
    }
    if missing && !(put(dev, each().map(|e| (e.0, e.3))) && dev.flush()) {
        return Found::Refused;
    }
    place.write(dev, 0, &head(id, 0, 0));
    if missing { Found::Finished(count) } else { Found::Nothing }
}
