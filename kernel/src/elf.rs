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
const PT_DYNAMIC: u32 = 2;
const PT_INTERP: u32 = 3;
const PT_TLS: u32 = 7;

/// Entries of the dynamic table that matter to a static position-
/// independent executable. There is no interpreter and no library to
/// bind against, so almost all of the table is irrelevant; what remains
/// is the list of addresses inside the program that have to be adjusted
/// once it is known where the program landed.
const DT_NULL: u64 = 0;
const DT_RELA: u64 = 7;
const DT_RELASZ: u64 = 8;
const DT_RELAENT: u64 = 9;

/// `*(base + offset) = base + addend`. The only relocation a static PIE
/// normally needs, and the only one that can be applied without running
/// any of the program's own code.
const R_X86_64_RELATIVE: u32 = 8;
/// A resolver inside the program has to be *called* to find the address,
/// which means running its code before it has been relocated. Counted
/// and reported rather than attempted.
const R_X86_64_IRELATIVE: u32 = 37;

const RELA: u64 = 24;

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

/// One address inside the program that has to be adjusted.
///
/// Held as a plain pair rather than applied during parsing, because
/// parsing happens before anything is mapped and the writes have to
/// happen afterwards, under the program's own page tables.
#[derive(Clone, Copy)]
pub struct Relative {
    /// Where to write, as linked.
    pub at: u64,
    /// What to write, before the base is added.
    pub addend: u64,
}

pub struct Image {
    pub entry: u64,
    pub segments: Vec<Segment>,
    pub tls: Option<Tls>,
    /// True for `ET_DYN`, which is linked against zero and expects the
    /// loader to pick a base.
    pub relocatable: bool,
    /// Addresses to fix up once a base is chosen.
    pub relatives: Vec<Relative>,
    /// Relocations that need the program's own code run to resolve them.
    /// Not applied; reported, so that a binary which needs them says so
    /// rather than faulting in its first few instructions.
    pub ifuncs: usize,
    /// Relocation types this loader does not know. Same reasoning.
    pub unknown_relocs: usize,
    /// Where the program headers sit, as a *virtual* address once the
    /// program is loaded, with their size and count.
    ///
    /// A C runtime needs these. musl's startup walks the program headers
    /// to find its own thread-local segment and its read-only-after-
    /// relocation range, and it finds them through the auxiliary vector
    /// rather than by reading the file again - it has no file. Passing
    /// zero there does not make it skip the work; it makes it walk from
    /// a null pointer.
    pub phdr_vaddr: u64,
    pub phentsize: u64,
    pub phnum: u64,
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
    let mut dynamic = None;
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
            PT_DYNAMIC => {
                if offset
                    .checked_add(filesz)
                    .is_none_or(|e| e > bytes.len() as u64)
                {
                    return Err(Rejected::SegmentOutOfRange);
                }
                dynamic = Some((offset, filesz));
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

    // The relocation table lives at a *virtual* address, as linked, so
    // finding it in the file means mapping that address back through the
    // segment that contains it. A static PIE is linked against zero, so
    // the two differ by whatever the segment's own offset is - and
    // assuming they are the same number is the classic way to read the
    // wrong bytes and apply them as addresses.
    let mut relatives = Vec::new();
    let mut ifuncs = 0usize;
    let mut unknown_relocs = 0usize;
    if let Some((dyn_off, dyn_len)) = dynamic {
        let mut rela_at = 0u64;
        let mut rela_size = 0u64;
        let mut rela_ent = RELA;
        let mut at = dyn_off as usize;
        let end = (dyn_off + dyn_len) as usize;
        while at + 16 <= end {
            let tag = u64_at(bytes, at);
            let val = u64_at(bytes, at + 8);
            match tag {
                DT_NULL => break,
                DT_RELA => rela_at = val,
                DT_RELASZ => rela_size = val,
                DT_RELAENT => rela_ent = val,
                _ => {}
            }
            at += 16;
        }

        if rela_at != 0 && rela_size != 0 && rela_ent >= RELA {
            let Some(file_at) = virt_to_file(&segments, rela_at) else {
                return Err(Rejected::SegmentOutOfRange);
            };
            if file_at
                .checked_add(rela_size)
                .is_none_or(|e| e > bytes.len() as u64)
            {
                return Err(Rejected::SegmentOutOfRange);
            }
            let count = rela_size / rela_ent;
            for i in 0..count {
                let e = (file_at + i * rela_ent) as usize;
                let r_offset = u64_at(bytes, e);
                let r_info = u64_at(bytes, e + 8);
                let r_addend = u64_at(bytes, e + 16);
                match (r_info & 0xFFFF_FFFF) as u32 {
                    R_X86_64_RELATIVE => relatives.push(Relative {
                        at: r_offset,
                        addend: r_addend,
                    }),
                    R_X86_64_IRELATIVE => ifuncs += 1,
                    _ => unknown_relocs += 1,
                }
            }
        }
    }

    // The headers are in the file at `phoff`; where that lands once
    // loaded is whichever segment covers it. For every normal layout
    // the first PT_LOAD starts at file offset zero and contains them.
    let phdr_vaddr = segments
        .iter()
        .find(|s| {
            (phoff as u64) >= s.file_offset
                && (phoff as u64) < s.file_offset + s.file_size
        })
        .map(|s| s.vaddr + (phoff as u64 - s.file_offset))
        .unwrap_or(0);

    Ok(Image {
        entry,
        segments,
        tls,
        relocatable: kind == ET_DYN,
        relatives,
        ifuncs,
        unknown_relocs,
        phdr_vaddr,
        phentsize: phentsize as u64,
        phnum: phnum as u64,
    })
}

/// Where a linked address lives in the file, through whichever segment
/// contains it.
fn virt_to_file(segments: &[Segment], vaddr: u64) -> Option<u64> {
    for s in segments {
        if vaddr >= s.vaddr && vaddr < s.vaddr + s.file_size {
            return Some(s.file_offset + (vaddr - s.vaddr));
        }
    }
    None
}

/// Whether a file looks like an ELF at all, for deciding which loader to
/// hand it to without committing to parsing it.
pub fn looks_like_elf(bytes: &[u8]) -> bool {
    bytes.len() >= 4 && &bytes[0..4] == MAGIC
}
