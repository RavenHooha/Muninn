//! ELF64, and the reading of it.
//!
//! The second foreign executable format this kernel learns, and much the
//! easier of the two. A Windows binary arrives wanting a `kernel32.dll`
//! to resolve its imports against, which is why `win32.rs` and a shim of
//! a hundred and one hand-written functions exist. A statically linked
//! ELF wants none of that: it asks the kernel directly, with a number in
//! `rax`, against an interface that has been stable for twenty years and
//! is written down. There is no import table, no base relocation, and
//! nothing to fake.
//!
//! So the loader is nearly the whole of the work, and the loader is this
//! file: a header, a table of program headers, and the bytes each one
//! names. Sections are ignored entirely - they are for linkers, and a
//! program that is already linked does not need them. Only `PT_LOAD`
//! matters for getting it into memory, plus `PT_TLS` for where its
//! thread-local block comes from and `PT_INTERP` for noticing the case
//! we cannot do yet.
//!
//! What this deliberately refuses:
//!
//!   - dynamic executables. A `PT_INTERP` means the program expects the
//!     kernel to load an interpreter - `ld-linux` or `ld-musl` - and
//!     hand control to *that*, which then maps the libraries and
//!     relocates everything. That is a real and reasonable thing to
//!     support and it is not a small one, so it is refused by name
//!     rather than loaded and left to fault somewhere unhelpful.
//!   - anything but x86-64, little-endian, 64-bit. Saying so is cheaper
//!     than finding out.
//!
//! Position-independent executables (`ET_DYN` with no interpreter, which
//! is what a modern toolchain produces by default) are accepted and
//! loaded at the address their headers ask for, which for a static PIE
//! is zero-based. The caller gives them a base.

use alloc::vec::Vec;

/// \x7fELF
const MAGIC: &[u8; 4] = &[0x7F, b'E', b'L', b'F'];

const CLASS64: u8 = 2;
const LITTLE_ENDIAN: u8 = 1;
const MACHINE_X86_64: u16 = 0x3E;

const ET_EXEC: u16 = 2;
const ET_DYN: u16 = 3;

const PT_LOAD: u32 = 1;
const PT_INTERP: u32 = 3;
const PT_TLS: u32 = 7;

const PF_X: u32 = 1;
const PF_W: u32 = 2;
const PF_R: u32 = 4;

const EHDR: usize = 64;
const PHDR: usize = 56;

#[derive(Clone, Copy)]
pub struct Segment {
    pub vaddr: u64,
    pub file_offset: u64,
    pub file_size: u64,
    /// What it occupies once loaded. The difference above `file_size`
    /// is zeroed, which is the whole of what `.bss` is.
    pub mem_size: u64,
    pub read: bool,
    pub write: bool,
    pub execute: bool,
}

/// What a thread-local block has to be built from, when there is one.
///
/// A static musl binary has one even when the program itself declares no
/// thread-local variables, because the C runtime keeps its own there.
/// The block is `mem_size` bytes, of which the first `file_size` are
/// initialised from the file and the rest are zero.
#[derive(Clone, Copy)]
pub struct Tls {
    pub file_offset: u64,
    pub file_size: u64,
    pub mem_size: u64,
    pub align: u64,
}

pub struct Image {
    pub entry: u64,
    pub segments: Vec<Segment>,
    pub tls: Option<Tls>,
    /// True for `ET_DYN`, which is linked against zero and expects the
    /// loader to pick a base.
    pub relocatable: bool,
}

impl Image {
    /// The span from the lowest page any segment touches to the highest,
    /// which is how much address space it needs in one piece.
    pub fn extent(&self) -> (u64, u64) {
        let mut low = u64::MAX;
        let mut high = 0u64;
        for s in &self.segments {
            low = low.min(s.vaddr & !0xFFF);
            high = high.max((s.vaddr + s.mem_size + 0xFFF) & !0xFFF);
        }
        if low == u64::MAX { (0, 0) } else { (low, high) }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Rejected {
    TooSmall,
    NotElf,
    Not64Bit,
    NotLittleEndian,
    NotX86_64,
    NotExecutable,
    NeedsInterpreter,
    HeadersOutOfRange,
    SegmentOutOfRange,
    NoSegments,
}

impl Rejected {
    pub fn why(self) -> &'static str {
        match self {
            Rejected::TooSmall => "shorter than an ELF header",
            Rejected::NotElf => "does not begin with \\x7fELF",
            Rejected::Not64Bit => "not a 64-bit object",
            Rejected::NotLittleEndian => "not little-endian",
            Rejected::NotX86_64 => "not built for x86-64",
            Rejected::NotExecutable => "neither an executable nor a shared object",
            Rejected::NeedsInterpreter => {
                "dynamically linked - needs an interpreter we do not load yet"
            }
            Rejected::HeadersOutOfRange => "its program headers are past the end of the file",
            Rejected::SegmentOutOfRange => "a segment names bytes past the end of the file",
            Rejected::NoSegments => "nothing to load",
        }
    }
}

fn u16_at(b: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([b[at], b[at + 1]])
}

fn u32_at(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]])
}

fn u64_at(b: &[u8], at: usize) -> u64 {
    let mut v = [0u8; 8];
    v.copy_from_slice(&b[at..at + 8]);
    u64::from_le_bytes(v)
}

/// Reads the headers. Does not touch the segment contents, so that a
/// program can be described before anything is mapped for it.
pub fn parse(bytes: &[u8]) -> Result<Image, Rejected> {
    if bytes.len() < EHDR {
        return Err(Rejected::TooSmall);
    }
    if &bytes[0..4] != MAGIC {
        return Err(Rejected::NotElf);
    }
    if bytes[4] != CLASS64 {
        return Err(Rejected::Not64Bit);
    }
    if bytes[5] != LITTLE_ENDIAN {
        return Err(Rejected::NotLittleEndian);
    }
    if u16_at(bytes, 18) != MACHINE_X86_64 {
        return Err(Rejected::NotX86_64);
    }
    let kind = u16_at(bytes, 16);
    if kind != ET_EXEC && kind != ET_DYN {
        return Err(Rejected::NotExecutable);
    }

    let entry = u64_at(bytes, 24);
    let phoff = u64_at(bytes, 32) as usize;
    let phentsize = u16_at(bytes, 54) as usize;
    let phnum = u16_at(bytes, 56) as usize;

    // A program header table that runs past the file would otherwise be
    // read as whatever follows it in memory.
    let span = phnum.checked_mul(phentsize.max(PHDR)).ok_or(Rejected::HeadersOutOfRange)?;
    if phentsize < PHDR || phoff.checked_add(span).is_none_or(|e| e > bytes.len()) {
        return Err(Rejected::HeadersOutOfRange);
    }

    let mut segments = Vec::new();
    let mut tls = None;
    for i in 0..phnum {
        let at = phoff + i * phentsize;
        let kind = u32_at(bytes, at);
        let flags = u32_at(bytes, at + 4);
        let offset = u64_at(bytes, at + 8);
        let vaddr = u64_at(bytes, at + 16);
        let filesz = u64_at(bytes, at + 32);
        let memsz = u64_at(bytes, at + 40);
        let align = u64_at(bytes, at + 48);

        match kind {
            PT_INTERP => return Err(Rejected::NeedsInterpreter),
            PT_LOAD => {
                if memsz == 0 {
                    continue;
                }
                // The file half has to be inside the file. The memory
                // half may be larger - that is `.bss` - and is zeroed.
                if offset
                    .checked_add(filesz)
                    .is_none_or(|e| e > bytes.len() as u64)
                {
                    return Err(Rejected::SegmentOutOfRange);
                }
                if filesz > memsz {
                    return Err(Rejected::SegmentOutOfRange);
                }
                segments.push(Segment {
                    vaddr,
                    file_offset: offset,
                    file_size: filesz,
                    mem_size: memsz,
                    read: flags & PF_R != 0,
                    write: flags & PF_W != 0,
                    execute: flags & PF_X != 0,
                });
            }
            PT_TLS => {
                if offset
                    .checked_add(filesz)
                    .is_none_or(|e| e > bytes.len() as u64)
                {
                    return Err(Rejected::SegmentOutOfRange);
                }
                tls = Some(Tls {
                    file_offset: offset,
                    file_size: filesz,
                    mem_size: memsz,
                    align: align.max(1),
                });
            }
            _ => {}
        }
    }

    if segments.is_empty() {
        return Err(Rejected::NoSegments);
    }

    Ok(Image {
        entry,
        segments,
        tls,
        relocatable: kind == ET_DYN,
    })
}

/// Whether a file looks like an ELF at all, for deciding which loader to
/// hand it to without committing to parsing it.
pub fn looks_like_elf(bytes: &[u8]) -> bool {
    bytes.len() >= 4 && &bytes[0..4] == MAGIC
}
