//! Reading a Windows executable.
//!
//! The format is thirty years old and most of it is for things this
//! kernel does not do: resources, exception tables, debug directories,
//! certificates, delay loading, COM. What a loader actually needs is
//! four things - where the sections go, what permissions they want,
//! which addresses need fixing up if it lands somewhere other than
//! where it was linked, and which functions it expects somebody else
//! to provide. Everything else is skipped on purpose and said so.
//!
//! Checked rather than believed, like `exec`. A file on a disk is a
//! claim; a loader that maps what a claim tells it to is a loader that
//! writes over the kernel the first time one is wrong.

use alloc::string::String;
use alloc::vec::Vec;

pub const MACHINE_X64: u16 = 0x8664;
pub const PE32PLUS: u16 = 0x20B;
pub const SUBSYSTEM_CONSOLE: u16 = 3;
/// A program that expects a window system rather than a console. It
/// starts the same way; what differs is what it does once started.
pub const SUBSYSTEM_WINDOWS: u16 = 2;

/// Section characteristics, the three that decide a page's permissions.
const SCN_EXECUTE: u32 = 0x2000_0000;
const SCN_READ: u32 = 0x4000_0000;
const SCN_WRITE: u32 = 0x8000_0000;
/// A section with no file content - .bss by another name.
const SCN_UNINITIALISED: u32 = 0x0000_0080;

#[derive(Clone)]
pub struct Section {
    pub name: String,
    pub rva: u32,
    pub virtual_size: u32,
    pub file_offset: u32,
    pub file_size: u32,
    pub flags: u32,
}

impl Section {
    pub fn readable(&self) -> bool {
        self.flags & SCN_READ != 0
    }
    pub fn writable(&self) -> bool {
        self.flags & SCN_WRITE != 0
    }
    pub fn executable(&self) -> bool {
        self.flags & SCN_EXECUTE != 0
    }
    pub fn zero_filled(&self) -> bool {
        self.flags & SCN_UNINITIALISED != 0
    }
}

/// One function a program expects somebody to provide.
#[derive(Clone)]
pub struct Import {
    pub library: String,
    /// Empty when the import is by ordinal only.
    pub name: String,
    /// The ordinal it asked for, when it asked by number rather than by
    /// name. Winsock's classic calls are imported this way by anything
    /// linked against Microsoft's `ws2_32.lib`, and every `oleaut32`
    /// import is.
    pub ordinal: Option<u16>,
    /// Where in the image to write the address, once there is one.
    pub slot_rva: u32,
}

impl Import {
    /// The import as a person would look it up: its name, or `#115`.
    pub fn label(&self) -> String {
        match self.ordinal {
            Some(n) if self.name.is_empty() => alloc::format!("#{}", n),
            _ => self.name.clone(),
        }
    }
}

pub struct Image {
    pub preferred_base: u64,
    pub entry_rva: u32,
    pub size_in_memory: u32,
    pub headers_size: u32,
    pub section_alignment: u32,
    pub sections: Vec<Section>,
    pub imports: Vec<Import>,
    pub relocations_rva: u32,
    pub relocations_size: u32,
    /// Where the resources are, and how long: the tree a program's
    /// manifest is in (`manifest`). Nothing else of them is read here.
    pub resources_rva: u32,
    pub resources_size: u32,
    /// Where the function table is, and how big.
    ///
    /// Every function with a prologue worth undoing has an entry: where
    /// it starts, where it ends, and how to put the stack back the way
    /// it was. On x86-64 Windows this is not optional and not a
    /// debugging aid - the processor has no frame pointer convention to
    /// fall back on, so this table is the *only* way to walk a stack or
    /// to unwind an exception through one.
    pub functions_rva: u32,
    pub functions_size: u32,
    /// Where the thread-local storage directory is, if there is one.
    pub tls_rva: u32,
    /// How much stack the image asks its threads to have, from its
    /// optional header.
    ///
    /// Windows gives the main thread this much, and gives it again to any
    /// thread created with a stack size of zero - so a program that never
    /// says how big its threads' stacks should be is still saying it,
    /// here. Toolchains disagree about the default (a megabyte from
    /// Microsoft's linker, two from MinGW's), which is exactly why it is
    /// read rather than assumed.
    pub stack_reserve: u64,
    /// Whether this is a library rather than a program. A library's
    /// entry point is `DllMain`, which is called with a reason code
    /// after it is loaded and is not where execution begins.
    pub is_dll: bool,
    /// SUBSYSTEM_CONSOLE or SUBSYSTEM_WINDOWS: whether the program
    /// expects to own a console or to put up windows of its own.
    pub subsystem: u16,
    /// What this image offers to others, if it is a library.
    pub exports: Vec<Export>,
    /// The name it calls itself in its own export directory, which is
    /// not necessarily the name of the file it arrived in. An import
    /// names a DLL by this, so a loader that matches on the filename
    /// gets it wrong for any library that has been renamed.
    pub export_name: Option<alloc::string::String>,
    /// Exports that are really redirections to another library, as
    /// `OTHERDLL.FunctionName`. Kept separately because resolving one
    /// means loading something else first (`user::function_for`), and a
    /// loader that treats the forwarding string as an address jumps into
    /// text.
    pub forwarders: Vec<Forwarder>,
}

/// One function a library offers.
#[derive(Clone)]
pub struct Export {
    pub name: alloc::string::String,
    pub ordinal: u32,
    /// Where it is, relative to wherever the library gets loaded.
    pub rva: u32,
}

/// An export that points at another library's function instead of code.
///
/// Real system libraries are full of these: much of `kernel32` forwards
/// to `api-ms-win-core-*`, which forwards again. The target is a string
/// in the export directory of the form `DLLNAME.FunctionName`, or
/// `DLLNAME.#123` for an ordinal.
#[derive(Clone)]
pub struct Forwarder {
    pub name: alloc::string::String,
    pub ordinal: u32,
    /// `OTHERDLL.FunctionName`, verbatim.
    pub target: alloc::string::String,
}

pub enum Rejected {
    TooSmall,
    NotMZ,
    NotPE,
    NotX64,
    Not64Bit,
    NotConsole,
    NoSections,
    SectionOutsideFile,
    SectionOutsideImage,
    ImageTooBig,
    BadImportTable,
}

impl Rejected {
    pub fn why(&self) -> &'static str {
        match self {
            Rejected::TooSmall => "too short to hold a header",
            Rejected::NotMZ => "does not begin with MZ",
            Rejected::NotPE => "the PE signature is not where the DOS header says",
            Rejected::NotX64 => "built for another processor",
            Rejected::Not64Bit => "a 32-bit image, and this kernel is not",
            Rejected::NotConsole => "not a console or windows program",
            Rejected::NoSections => "nothing to load",
            Rejected::SectionOutsideFile => "a section points past the end of the file",
            Rejected::SectionOutsideImage => "a section lies outside the image it declares",
            Rejected::ImageTooBig => "larger than the window a process gets",
            Rejected::BadImportTable => "the import table does not parse",
        }
    }
}

/// Where an image's bytes come from: the whole file in memory, or a file
/// read where it lies, a piece at a time.
///
/// Everything here used to take the whole file as a slice, so loading a
/// library meant reading all of it into the kernel heap first - a
/// hundred-megabyte `GameAssembly.dll` on a 256 MiB heap. The parser
/// only ever wants a header, a section table and the tables they point
/// at, and the loader wants each section once, straight into the
/// process's own pages; both are a read at an offset.
pub trait Bytes {
    fn len(&self) -> usize;
    /// Fills `into` from file offset `at`. False if any of it lies past
    /// the end or could not be read.
    fn read(&self, at: usize, into: &mut [u8]) -> bool;
}

impl Bytes for [u8] {
    fn len(&self) -> usize {
        <[u8]>::len(self)
    }
    fn read(&self, at: usize, into: &mut [u8]) -> bool {
        match at.checked_add(into.len()).and_then(|end| self.get(at..end)) {
            Some(src) => {
                into.copy_from_slice(src);
                true
            }
            None => false,
        }
    }
}

impl Bytes for Vec<u8> {
    fn len(&self) -> usize {
        Vec::len(self)
    }
    fn read(&self, at: usize, into: &mut [u8]) -> bool {
        self.as_slice().read(at, into)
    }
}

fn u16_at<B: Bytes + ?Sized>(b: &B, at: usize) -> Option<u16> {
    let mut v = [0u8; 2];
    b.read(at, &mut v).then(|| u16::from_le_bytes(v))
}

fn u32_at<B: Bytes + ?Sized>(b: &B, at: usize) -> Option<u32> {
    let mut v = [0u8; 4];
    b.read(at, &mut v).then(|| u32::from_le_bytes(v))
}

fn u64_at<B: Bytes + ?Sized>(b: &B, at: usize) -> Option<u64> {
    let mut v = [0u8; 8];
    b.read(at, &mut v).then(|| u64::from_le_bytes(v))
}

/// Up to `max` bytes from `at`, fewer if the file ends first.
fn piece<B: Bytes + ?Sized>(b: &B, at: usize, max: usize) -> Option<Vec<u8>> {
    if at >= b.len() {
        return None;
    }
    let n = max.min(b.len() - at);
    // At most `max`, for which every caller has a number.
    let mut v = alloc::vec![0u8; n];
    b.read(at, &mut v).then_some(v)
}

/// A NUL-terminated name, bounded so a missing terminator cannot walk
/// off the end of the file.
fn cstr_at<B: Bytes + ?Sized>(b: &B, at: usize, max: usize) -> Option<String> {
    let v = piece(b, at, max)?;
    let end = v.iter().position(|c| *c == 0)?;
    core::str::from_utf8(&v[..end]).ok().map(String::from)
}

pub fn parse<B: Bytes + ?Sized>(b: &B) -> Result<Image, Rejected> {
    if b.len() < 0x40 {
        return Err(Rejected::TooSmall);
    }
    if u16_at(b, 0) != Some(u16::from_le_bytes(*b"MZ")) {
        return Err(Rejected::NotMZ);
    }
    let pe_at = u32_at(b, 0x3C).ok_or(Rejected::TooSmall)? as usize;
    if u32_at(b, pe_at) != Some(u32::from_le_bytes(*b"PE\0\0")) {
        return Err(Rejected::NotPE);
    }

    let coff = pe_at + 4;
    if u16_at(b, coff).ok_or(Rejected::TooSmall)? != MACHINE_X64 {
        return Err(Rejected::NotX64);
    }
    let section_count = u16_at(b, coff + 2).ok_or(Rejected::TooSmall)? as usize;
    let optional_size = u16_at(b, coff + 16).ok_or(Rejected::TooSmall)? as usize;

    let opt = coff + 20;
    if u16_at(b, opt).ok_or(Rejected::TooSmall)? != PE32PLUS {
        return Err(Rejected::Not64Bit);
    }
    let entry_rva = u32_at(b, opt + 16).ok_or(Rejected::TooSmall)?;
    let preferred_base = u64_at(b, opt + 24).ok_or(Rejected::TooSmall)?;
    let section_alignment = u32_at(b, opt + 32).ok_or(Rejected::TooSmall)?;
    let size_in_memory = u32_at(b, opt + 56).ok_or(Rejected::TooSmall)?;
    let headers_size = u32_at(b, opt + 60).ok_or(Rejected::TooSmall)?;
    // A library is not a program and does not have to claim a subsystem
    // the way one does - the field exists but nothing runs it directly,
    // so toolchains fill it in inconsistently. What distinguishes a
    // library is a bit in the COFF characteristics, and the subsystem
    // requirement only makes sense for something meant to be started.
    //
    // The first attempt at reading a real DLL failed here, reporting
    // "not a console program" about a file nobody was asking to run.
    const IMAGE_FILE_DLL: u16 = 0x2000;
    let characteristics = u16_at(b, coff + 18).ok_or(Rejected::TooSmall)?;
    let is_dll = characteristics & IMAGE_FILE_DLL != 0;

    let subsystem = u16_at(b, opt + 68).ok_or(Rejected::TooSmall)?;
    if !is_dll && subsystem != SUBSYSTEM_CONSOLE && subsystem != SUBSYSTEM_WINDOWS {
        return Err(Rejected::NotConsole);
    }

    // The data directories, of which two matter here.
    let dir_count = u32_at(b, opt + 108).ok_or(Rejected::TooSmall)? as usize;
    let dirs = opt + 112;
    let dir = |i: usize| -> (u32, u32) {
        if i >= dir_count {
            return (0, 0);
        }
        (
            u32_at(b, dirs + i * 8).unwrap_or(0),
            u32_at(b, dirs + i * 8 + 4).unwrap_or(0),
        )
    };
    let (export_rva, export_size) = dir(0);
    let (import_rva, _) = dir(1);
    let (resources_rva, resources_size) = dir(2);
    let (functions_rva, functions_size) = dir(3);
    let (relocations_rva, relocations_size) = dir(5);
    let (tls_rva, _) = dir(9);

    if section_count == 0 {
        return Err(Rejected::NoSections);
    }
    // Against the room it will be given, which is the same for both kinds:
    // a program goes first in the region its libraries are in.
    if size_in_memory as u64 > crate::user::PE_DLL_WINDOW {
        return Err(Rejected::ImageTooBig);
    }
    let stack_reserve = u64_at(b, opt + 72).unwrap_or(0);

    let table = coff + 20 + optional_size;
    let mut sections = Vec::new();
    for i in 0..section_count {
        let at = table + i * 40;
        let mut raw = [0u8; 8];
        if !b.read(at, &mut raw) {
            return Err(Rejected::TooSmall);
        }
        let end = raw.iter().position(|c| *c == 0).unwrap_or(8);
        let name = core::str::from_utf8(&raw[..end]).unwrap_or("?");
        let s = Section {
            name: String::from(name),
            virtual_size: u32_at(b, at + 8).ok_or(Rejected::TooSmall)?,
            rva: u32_at(b, at + 12).ok_or(Rejected::TooSmall)?,
            file_size: u32_at(b, at + 16).ok_or(Rejected::TooSmall)?,
            file_offset: u32_at(b, at + 20).ok_or(Rejected::TooSmall)?,
            flags: u32_at(b, at + 36).ok_or(Rejected::TooSmall)?,
        };
        if !s.zero_filled()
            && s.file_size > 0
            && (s.file_offset as usize + s.file_size as usize) > b.len()
        {
            return Err(Rejected::SectionOutsideFile);
        }
        if s.rva as u64 + s.virtual_size as u64 > size_in_memory as u64 {
            return Err(Rejected::SectionOutsideImage);
        }
        sections.push(s);
    }

    let imports = read_imports(b, &sections, import_rva).ok_or(Rejected::BadImportTable)?;
    let (exports, export_name, forwarders) =
        read_exports(b, &sections, export_rva, export_size);

    Ok(Image {
        preferred_base,
        entry_rva,
        size_in_memory,
        headers_size,
        section_alignment,
        sections,
        imports,
        is_dll,
        subsystem,
        exports,
        export_name,
        forwarders,
        relocations_rva,
        relocations_size,
        resources_rva,
        resources_size,
        functions_rva,
        functions_size,
        tls_rva,
        stack_reserve,
    })
}

/// Turns an address-in-memory into an offset-in-file.
///
/// The two differ because sections are aligned one way on disk and
/// another in memory, and the import table is described entirely in
/// memory addresses for a file nobody has loaded yet.
pub fn file_offset(sections: &[Section], rva: u32) -> Option<usize> {
    for s in sections {
        if rva >= s.rva && (rva as u64) < s.rva as u64 + s.virtual_size.max(s.file_size) as u64 {
            let within = rva - s.rva;
            if within >= s.file_size {
                return None;
            }
            return Some((s.file_offset + within) as usize);
        }
    }
    None
}

fn read_imports<B: Bytes + ?Sized>(b: &B, sections: &[Section], rva: u32) -> Option<Vec<Import>> {
    let mut out = Vec::new();
    if rva == 0 {
        return Some(out);
    }
    let mut at = file_offset(sections, rva)?;

    // Each descriptor is twenty bytes and the list ends with a zeroed
    // one. Bounded, because a file without the terminator should be
    // refused rather than read until something faults.
    for _ in 0..4096 {
        let lookup = u32_at(b, at)?;
        let name_rva = u32_at(b, at + 12)?;
        let first_thunk = u32_at(b, at + 16)?;
        if lookup == 0 && name_rva == 0 && first_thunk == 0 {
            return Some(out);
        }

        let library = cstr_at(b, file_offset(sections, name_rva)?, 64)?;
        // The lookup table names the functions; the first-thunk table
        // is where their addresses go. They are the same shape, and on
        // a file that has not been bound they hold the same values -
        // but only the second is the one to write into.
        let names_rva = if lookup != 0 { lookup } else { first_thunk };
        let mut names = file_offset(sections, names_rva)?;
        let mut slot = first_thunk;

        // The list ends with a zero. A longer one than any library can
        // export is a file without that zero, and is refused: this used
        // to stop reading at 256 and say nothing, and Chromium asks
        // kernel32 for 354, so ninety-eight slots kept the file's own
        // bytes and the first call through one was a wild jump.
        let mut left = 65536;
        loop {
            let thunk = u64_at(b, names)?;
            if thunk == 0 {
                break;
            }
            if left == 0 {
                return None;
            }
            left -= 1;
            // The top bit means imported by ordinal: the low sixteen
            // bits are the number, to be found in the target's export
            // table. Dropping these used to leave the slot holding the
            // file's own bytes, which is a wild jump the first time the
            // program calls `WSAStartup` - which it imports as #115.
            if thunk & (1 << 63) != 0 {
                out.push(Import {
                    library: library.clone(),
                    name: String::new(),
                    ordinal: Some(thunk as u16),
                    slot_rva: slot,
                });
            } else {
                let hint = file_offset(sections, thunk as u32)?;
                let name = cstr_at(b, hint + 2, 128).or_else(|| cstr_at(b, hint + 2, 4096))?;
                out.push(Import { library: library.clone(), name, ordinal: None, slot_rva: slot });
            }
            names += 8;
            slot += 8;
        }

        at += 20;
    }
    None
}

/// Reads an import table made here: one library, `count` functions, and
/// whether the list has its end. How many were read, and whether the last
/// is the last one asked for, in the last slot.
pub fn long_import_list(count: u32, ended: bool) -> Option<(usize, bool)> {
    // The descriptors, the library's name, one function's name that every
    // entry but the last uses, the last one's, and the list.
    const LIST: usize = 128;
    // At most what the check asks for.
    let mut file = alloc::vec![0u8; LIST + 8 * count as usize + if ended { 8 } else { 0 }];
    file[0..4].copy_from_slice(&(LIST as u32).to_le_bytes());
    file[12..16].copy_from_slice(&48u32.to_le_bytes());
    file[16..20].copy_from_slice(&0x10_0000u32.to_le_bytes());
    file[48..53].copy_from_slice(b"A.dll");
    file[66..71].copy_from_slice(b"Other");
    file[82..86].copy_from_slice(b"Last");
    for i in 0..count as usize {
        let name = if i + 1 == count as usize { 80u64 } else { 64 };
        file[LIST + 8 * i..LIST + 8 * i + 8].copy_from_slice(&name.to_le_bytes());
    }
    let whole = Section {
        name: String::new(), rva: 0, virtual_size: file.len() as u32,
        file_offset: 0, file_size: file.len() as u32, flags: SCN_READ,
    };
    // At address nought there is by definition no table, so it is read
    // from one byte-for-byte copy placed a page up.
    let placed = Section { rva: 0x100_0000, ..whole.clone() };
    let read = read_imports(&file[..], &[whole, placed], 0x100_0000)?;
    let last = read.last().is_some_and(|i| {
        i.name == "Last" && i.library == "A.dll" && i.slot_rva == 0x10_0000 + 8 * (count - 1)
    });
    Some((read.len(), last))
}

/// Walks the base relocation table, calling `f` with each address that
/// needs the load delta added to it.
///
/// Only one kind is handled, and it is the only kind an x64 image
/// produces: a full 64-bit address in place. The absolutes are padding
/// and are skipped; anything else is from a different architecture and
/// is refused by being counted and reported rather than quietly
/// ignored.
pub fn relocations<B: Bytes + ?Sized>(src: &B, image: &Image, mut f: impl FnMut(u32)) -> (usize, usize) {
    const ABSOLUTE: u16 = 0;
    const DIR64: u16 = 10;

    let (mut applied, mut skipped) = (0, 0);
    if image.relocations_rva == 0 || image.relocations_size == 0 {
        return (0, 0);
    }
    let Some(start) = file_offset(&image.sections, image.relocations_rva) else {
        return (0, 0);
    };
    // A quarter of a megabyte at a time: thousands of small reads of a file
    // would cost more than the table, and the whole of it can be more than
    // there is one block of memory for - the size is the file's to say.
    const PIECE: usize = 1 << 18;
    let end = start.saturating_add(image.relocations_size as usize);
    let mut table = alloc::vec![0u8; PIECE.min(image.relocations_size as usize)];
    // Where in the file what is in `table` begins, and how much there is.
    let (mut from, mut have) = (start, 0);
    let mut word = |at: usize| -> Option<u16> {
        if at < from || at + 2 > from + have {
            if at.checked_add(2)? > end {
                return None;
            }
            (from, have) = (at, table.len().min(end - at));
            if !src.read(from, &mut table[..have]) {
                have = 0;
                return None;
            }
        }
        u16_at(&table, at - from)
    };

    let mut at = start;
    while at + 8 <= end {
        let mut two = |at: usize| Some(word(at)? as u32 | (word(at + 2)? as u32) << 16);
        let (Some(page), Some(size)) = (two(at), two(at + 4)) else { break };
        if size < 8 {
            break;
        }
        let entries = (size as usize - 8) / 2;
        for i in 0..entries {
            let Some(e) = word(at + 8 + i * 2) else { break };
            let kind = e >> 12;
            let offset = (e & 0xFFF) as u32;
            match kind {
                ABSOLUTE => {}
                DIR64 => {
                    f(page + offset);
                    applied += 1;
                }
                _ => skipped += 1,
            }
        }
        at += size as usize;
        crate::thread::give_way();
    }
    (applied, skipped)
}

/// Reads the export directory: what a library offers, and under what
/// names.
///
/// The shape is three parallel arrays and one level of indirection,
/// which is worth spelling out because getting it slightly wrong
/// produces plausible nonsense rather than an error.
///
///   - `AddressOfFunctions` is an array of RVAs, one per *ordinal*,
///     starting at `Base`. This is the real table; everything else is a
///     way of finding an index into it.
///   - `AddressOfNames` is an array of RVAs of strings, sorted so a
///     loader can binary-search them.
///   - `AddressOfNameOrdinals` is an array of `u16` the same length as
///     the names, giving the index into the function array for each
///     name. Not the ordinal - the *index*. The ordinal is that plus
///     `Base`, and conflating the two is the classic way to resolve
///     every import off by one.
///
/// A function may also have no name at all, exported by ordinal only.
/// Those are kept with an empty name, because an import can ask for one.
///
/// And an entry whose RVA falls *inside* the export directory is not
/// code: it is a string naming another library to go and ask instead.
/// Much of a real `kernel32` is these. Treating one as an address jumps
/// into the middle of a string.
fn read_exports<B: Bytes + ?Sized>(
    b: &B,
    sections: &[Section],
    rva: u32,
    size: u32,
) -> (Vec<Export>, Option<alloc::string::String>, Vec<Forwarder>) {
    let mut exports = Vec::new();
    let mut forwarders = Vec::new();
    if rva == 0 || size == 0 {
        return (exports, None, forwarders);
    }
    let Some(at) = file_offset(sections, rva) else {
        return (exports, None, forwarders);
    };
    if at + 40 > b.len() {
        return (exports, None, forwarders);
    }

    let u32_from = |o: usize| u32_at(b, o).unwrap_or(0);
    let name_rva = u32_from(at + 12);
    let base = u32_from(at + 16);
    let func_count = u32_from(at + 20);
    let name_count = u32_from(at + 24);
    let funcs_rva = u32_from(at + 28);
    let names_rva = u32_from(at + 32);
    let ords_rva = u32_from(at + 36);

    let own_name = file_offset(sections, name_rva).and_then(|o| string_at(b, o));

    // A library with a preposterous count is either corrupt or hostile;
    // either way the loop below should not be driven by its number.
    if func_count > 65535 || name_count > 65535 {
        return (exports, own_name, forwarders);
    }

    // Name for each ordinal index, where there is one.
    // At most 65,535.
    let mut named: Vec<Option<alloc::string::String>> = alloc::vec![None; func_count as usize];
    if let (Some(names_at), Some(ords_at)) =
        (file_offset(sections, names_rva), file_offset(sections, ords_rva))
    {
        for i in 0..name_count as usize {
            let Some(s_rva) = u32_at(b, names_at + i * 4) else { break };
            let Some(index) = u16_at(b, ords_at + i * 2) else { break };
            if (index as u32) >= func_count {
                continue;
            }
            if let Some(name) = file_offset(sections, s_rva).and_then(|o| string_at(b, o)) {
                named[index as usize] = Some(name);
            }
        }
    }

    let Some(funcs_at) = file_offset(sections, funcs_rva) else {
        return (exports, own_name, forwarders);
    };
    for i in 0..func_count as usize {
        let Some(target) = u32_at(b, funcs_at + i * 4) else { break };
        if target == 0 {
            continue; // a hole in the ordinal space
        }
        let name = named[i].clone().unwrap_or_default();
        let ordinal = base + i as u32;

        // Inside the directory means it is a forwarding string.
        if target >= rva && target < rva + size {
            if let Some(to) = file_offset(sections, target).and_then(|o| string_at(b, o)) {
                forwarders.push(Forwarder { name, ordinal, target: to });
            }
            continue;
        }
        exports.push(Export { name, ordinal, rva: target });
    }

    (exports, own_name, forwarders)
}

/// A NUL-terminated string in the file, bounded so a missing terminator
/// cannot read to the end of the image.
fn string_at<B: Bytes + ?Sized>(b: &B, at: usize) -> Option<alloc::string::String> {
    cstr_at(b, at, 512)
}
