//! A compound file's bytes, by [MS-CFB]: a header, and 512-byte sectors
//! chained through a table as a FAT volume's clusters are. A stream
//! shorter than 4096 bytes is in 64-byte sectors of its own, which
//! together are the root's stream. The directory is one entry for each
//! storage and stream, and what is in a storage a binary tree of them.
//!
//! Written whole from what is in memory, version 3 of the format, which
//! every reader takes.

use alloc::vec::Vec;

use crate::com::Guid;

const SECTOR: usize = 512;
const MINI: usize = 64;
/// A stream this long or longer is in the file's own sectors.
const CUTOFF: usize = 4096;

const DIFSECT: u32 = 0xFFFF_FFFC;
const FATSECT: u32 = 0xFFFF_FFFD;
const ENDOFCHAIN: u32 = 0xFFFF_FFFE;
const FREESECT: u32 = 0xFFFF_FFFF;
const NOSTREAM: u32 = 0xFFFF_FFFF;

/// How many of the table's own sectors the header has room to name.
const NAMED_IN_HEADER: usize = 109;
const NUMBERS: usize = SECTOR / 4;

#[derive(Clone, Copy, PartialEq)]
pub enum Kind {
    Storage = 1,
    Stream = 2,
    Root = 5,
}

/// One storage or stream, as the directory has it.
pub struct Entry {
    pub kind: Kind,
    pub name: Vec<u16>,
    pub class: Guid,
    pub state: u32,
    pub created: u64,
    pub modified: u64,
    pub data: Vec<u8>,
    /// Which entries are in it, in the order of `docfile::order`.
    pub inside: Vec<usize>,
}

/// The table under construction.
struct Sectors {
    next: Vec<u32>,
    bytes: Vec<u8>,
    size: usize,
}

impl Sectors {
    fn new(size: usize) -> Sectors {
        Sectors { next: Vec::new(), bytes: Vec::new(), size }
    }

    /// Puts bytes at the end, in as many sectors as they need, and gives
    /// the first of them.
    fn put(&mut self, data: &[u8]) -> u32 {
        if data.is_empty() {
            return ENDOFCHAIN;
        }
        let first = self.next.len() as u32;
        let count = data.len().div_ceil(self.size);
        self.next.extend((1..count).map(|i| first + i as u32));
        self.next.push(ENDOFCHAIN);
        self.bytes.extend_from_slice(data);
        self.bytes.resize(self.next.len() * self.size, 0);
        first
    }
}

/// Where in the tree each of a storage's entries is.
#[derive(Clone, Copy)]
struct Links {
    left: u32,
    right: u32,
    red: bool,
}

/// Makes a balanced tree of a sorted run and gives its top. Only the
/// deepest level can have gaps, and red there is what makes every path as
/// black as the others.
fn tree(sorted: &[usize], depth: u32, deepest: u32, links: &mut [Links]) -> u32 {
    if sorted.is_empty() {
        return NOSTREAM;
    }
    let middle = sorted.len() / 2;
    let left = tree(&sorted[..middle], depth + 1, deepest, links);
    let right = tree(&sorted[middle + 1..], depth + 1, deepest, links);
    links[sorted[middle]] = Links { left, right, red: depth == deepest && depth != 0 };
    sorted[middle] as u32
}

fn numbers(of: &[u32]) -> Vec<u8> {
    of.iter().flat_map(|n| n.to_le_bytes()).collect()
}

fn guid(of: &Guid, to: &mut Vec<u8>) {
    to.extend_from_slice(&of.data1.to_le_bytes());
    to.extend_from_slice(&of.data2.to_le_bytes());
    to.extend_from_slice(&of.data3.to_le_bytes());
    to.extend_from_slice(&of.data4);
}

/// The file. The first entry is the root.
pub fn file(entries: &[Entry]) -> Vec<u8> {
    let mut file = Sectors::new(SECTOR);
    let mut mini = Sectors::new(MINI);
    let mut starts: Vec<u32> = entries
        .iter()
        .map(|e| if e.data.len() < CUTOFF { mini.put(&e.data) } else { file.put(&e.data) })
        .collect();
    starts[0] = file.put(&mini.bytes);
    let mini_table_at = file.put(&numbers(&mini.next));
    let mini_table_count = (mini.next.len() * 4).div_ceil(SECTOR);
    // What is past the end of the mini table is free, not sector 0.
    let end = file.bytes.len();
    let used = mini.next.len() * 4 % SECTOR;
    if used != 0 {
        file.bytes[end - (SECTOR - used)..].fill(0xFF);
    }

    // The directory.
    let mut links: Vec<Links> = entries.iter().map(|_| Links { left: NOSTREAM, right: NOSTREAM, red: false }).collect();
    let tops: Vec<u32> = entries
        .iter()
        .map(|e| match e.inside.len() {
            0 => NOSTREAM,
            n => tree(&e.inside, 0, n.ilog2(), &mut links),
        })
        .collect();
    let mut directory = Vec::new();
    for (i, e) in entries.iter().enumerate() {
        let start = directory.len();
        directory.extend(e.name.iter().flat_map(|c| c.to_le_bytes()));
        directory.resize(start + 64, 0);
        directory.extend_from_slice(&((e.name.len() as u16 + 1) * 2).to_le_bytes());
        directory.extend_from_slice(&[e.kind as u8, !links[i].red as u8]);
        directory.extend(numbers(&[links[i].left, links[i].right, tops[i]]));
        guid(&e.class, &mut directory);
        directory.extend_from_slice(&e.state.to_le_bytes());
        directory.extend_from_slice(&e.created.to_le_bytes());
        directory.extend_from_slice(&e.modified.to_le_bytes());
        let (at, size) = match e.kind {
            Kind::Storage => (0, 0),
            Kind::Stream => (starts[i], e.data.len()),
            Kind::Root => (starts[i], mini.bytes.len()),
        };
        directory.extend_from_slice(&at.to_le_bytes());
        directory.extend_from_slice(&(size as u64).to_le_bytes());
    }
    while directory.len() % SECTOR != 0 {
        // An unused entry: nothing, with no neighbours.
        let start = directory.len();
        directory.resize(start + 128, 0);
        directory[start + 68..start + 80].fill(0xFF);
    }
    let directory_at = file.put(&directory);

    // The table has to have room for its own sectors, and for those that
    // name them past what the header can.
    let others = file.next.len();
    let (mut table, mut named) = (0, 0);
    loop {
        let need = (others + table + named).div_ceil(NUMBERS);
        let need_named = need.saturating_sub(NAMED_IN_HEADER).div_ceil(NUMBERS - 1);
        if need == table && need_named == named {
            break;
        }
        (table, named) = (need, need_named);
    }
    let table_at = others as u32;
    let named_at = table_at + table as u32;
    let mut next = file.next;
    next.resize(others + table, FATSECT);
    next.resize(others + table + named, DIFSECT);
    next.resize(table * NUMBERS, FREESECT);
    let mut names: Vec<u32> = (table_at..named_at).collect();
    names.resize(NAMED_IN_HEADER + named * (NUMBERS - 1), FREESECT);
    let (in_header, further) = names.split_at(NAMED_IN_HEADER);

    let mut out = Vec::new();
    out.extend_from_slice(&[0xD0, 0xCF, 0x11, 0xE0, 0xA1, 0xB1, 0x1A, 0xE1]);
    out.resize(24, 0);
    // Version 3.62, low byte first, sectors of 2^9 and 2^6 bytes.
    for n in [0x3Eu16, 3, 0xFFFE, 9, 6, 0, 0, 0] {
        out.extend_from_slice(&n.to_le_bytes());
    }
    let or_none = |count: usize, at: u32| if count == 0 { ENDOFCHAIN } else { at };
    out.extend(numbers(&[
        0, table as u32, directory_at, 0, CUTOFF as u32, or_none(mini_table_count, mini_table_at),
        mini_table_count as u32, or_none(named, named_at), named as u32,
    ]));
    out.extend(numbers(in_header));
    out.extend_from_slice(&file.bytes);
    out.extend(numbers(&next));
    for (i, some) in further.chunks(NUMBERS - 1).enumerate() {
        out.extend(numbers(some));
        out.extend(numbers(&[if i + 1 == named { ENDOFCHAIN } else { named_at + i as u32 + 1 }]));
    }
    out
}
