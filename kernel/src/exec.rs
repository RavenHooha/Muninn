//! Muninn's executable format, and the reading of it.
//!
//! The smallest thing that is still honest: a header, a table of
//! segments, and the bytes. No relocations, because a program is
//! linked for the address it is loaded at. No symbols, no imports, no
//! dynamic anything.
//!
//! PE and ELF both do far more, and doing far more is exactly why
//! neither is a good first loader. Every field is one more thing that
//! can be subtly wrong while the machine says nothing useful about it,
//! and the point of this one is that when a program does not run, the
//! reason is in sight. Phase 6 adds PE; by then the machinery
//! underneath it will have been proven against something simple.
//!
//! Written by tools/mkprog.py. The two descriptions of the format have
//! to agree, and there is no third place to check them against.

use alloc::vec::Vec;

const MAGIC: &[u8; 4] = b"MUNI";
const VERSION: u16 = 1;
const HEADER: usize = 24;
const SEGMENT: usize = 40;

pub const READ: u64 = 1;
pub const WRITE: u64 = 2;
pub const EXECUTE: u64 = 4;

#[derive(Clone, Copy)]
pub struct Segment {
    pub vaddr: u64,
    pub file_offset: u64,
    pub file_size: u64,
    /// What it occupies once loaded. The difference above `file_size`
    /// is zeroed, which is the whole of what `.bss` is.
    pub mem_size: u64,
    pub flags: u64,
}

impl Segment {
    pub fn writable(&self) -> bool {
        self.flags & WRITE != 0
    }
    pub fn executable(&self) -> bool {
        self.flags & EXECUTE != 0
    }
}

pub struct Image {
    pub entry: u64,
    pub segments: Vec<Segment>,
}

/// Why an image was refused.
///
/// Named rather than numbered, because the one thing worse than a
/// program that will not load is a program that will not load and says
/// `Err(3)`.
pub enum Rejected {
    TooSmall,
    NotOurs,
    WrongVersion,
    NoSegments,
    TooManySegments,
    SegmentOutsideFile,
    SegmentOutsideUserSpace,
    EntryOutsideSegments,
    WritableAndExecutable,
}

impl Rejected {
    pub fn why(&self) -> &'static str {
        match self {
            Rejected::TooSmall => "too short to hold a header",
            Rejected::NotOurs => "does not begin with MUNI",
            Rejected::WrongVersion => "a version this kernel does not read",
            Rejected::NoSegments => "nothing to load",
            Rejected::TooManySegments => "more segments than a program needs",
            Rejected::SegmentOutsideFile => "a segment points past the end of the file",
            Rejected::SegmentOutsideUserSpace => "a segment is addressed outside user space",
            Rejected::EntryOutsideSegments => "the entry point is in none of its segments",
            Rejected::WritableAndExecutable => "a segment is both writable and executable",
        }
    }
}

fn u16_at(b: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([b[at], b[at + 1]])
}

fn u64_at(b: &[u8], at: usize) -> u64 {
    let mut v = [0u8; 8];
    v.copy_from_slice(&b[at..at + 8]);
    u64::from_le_bytes(v)
}

/// Reads an image, and refuses one it cannot vouch for.
///
/// Everything here is a claim made by a file on a disk. A loader that
/// believes the claims is a loader that will map a segment over the
/// kernel the first time a file is corrupt, which is a much harder
/// failure to read than a refusal.
pub fn parse(bytes: &[u8]) -> Result<Image, Rejected> {
    if bytes.len() < HEADER {
        return Err(Rejected::TooSmall);
    }
    if &bytes[0..4] != MAGIC {
        return Err(Rejected::NotOurs);
    }
    if u16_at(bytes, 4) != VERSION {
        return Err(Rejected::WrongVersion);
    }
    let count = u16_at(bytes, 6) as usize;
    if count == 0 {
        return Err(Rejected::NoSegments);
    }
    if count > 8 || bytes.len() < HEADER + count * SEGMENT {
        return Err(Rejected::TooManySegments);
    }
    let entry = u64_at(bytes, 8);

    let top = crate::process::USER_BASE + crate::process::SLOT_SIZE;
    let mut segments = Vec::new();
    for i in 0..count {
        let at = HEADER + i * SEGMENT;
        let s = Segment {
            vaddr: u64_at(bytes, at),
            file_offset: u64_at(bytes, at + 8),
            file_size: u64_at(bytes, at + 16),
            mem_size: u64_at(bytes, at + 24),
            flags: u64_at(bytes, at + 32),
        };

        let Some(end) = s.file_offset.checked_add(s.file_size) else {
            return Err(Rejected::SegmentOutsideFile);
        };
        if end > bytes.len() as u64 || s.mem_size < s.file_size {
            return Err(Rejected::SegmentOutsideFile);
        }

        let Some(vend) = s.vaddr.checked_add(s.mem_size) else {
            return Err(Rejected::SegmentOutsideUserSpace);
        };
        if s.vaddr < crate::process::USER_BASE || vend > top {
            return Err(Rejected::SegmentOutsideUserSpace);
        }

        // Nothing is given both permissions. A page that can be written
        // and then executed is the mechanism behind most of what the
        // word "exploit" refers to, and refusing it costs a program
        // nothing it legitimately wanted.
        if s.writable() && s.executable() {
            return Err(Rejected::WritableAndExecutable);
        }

        segments.push(s);
    }

    let lands_somewhere = segments.iter().any(|s| {
        s.executable() && entry >= s.vaddr && entry < s.vaddr + s.mem_size
    });
    if !lands_somewhere {
        return Err(Rejected::EntryOutsideSegments);
    }

    Ok(Image { entry, segments })
}

/// A program found on a disk, kept until there is a good moment to run
/// it.
///
/// The disks are mounted at different points in the boot and only one
/// of them is ours on any given machine - the emulator keeps its
/// programs on the NVMe fixture, the laptop's internal disk is NTFS and
/// its programs are on the stick. Whichever finds one first stashes it
/// here, and the loader runs it once the machine has settled rather
/// than in the middle of bringing up a bus.
static PENDING: crate::lock::Mutex<Option<Vec<u8>>> = crate::lock::Mutex::new(None);

pub fn stash(bytes: Vec<u8>) {
    let mut p = PENDING.lock();
    if p.is_none() {
        *p = Some(bytes);
    }
}

pub fn pending() -> Option<Vec<u8>> {
    PENDING.lock().take()
}
