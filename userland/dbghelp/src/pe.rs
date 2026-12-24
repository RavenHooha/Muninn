//! Reading memory without faulting, the process's module list, and a
//! module's export table as it lies in memory.
//!
//! Everything this library reads, it reads out of the calling process:
//! the images the loader mapped and the stack being walked. None of it
//! can be trusted to be there. A stack walk is most often asked for
//! because something already went wrong, and the frame pointer it starts
//! from may be anything. So every address is checked before it is read:
//! the thread's own stack is known from its thread block, and anything
//! else is asked of `VirtualQuery`, which answers from the page tables.

use core::ffi::c_void;

use crate::{Handle, VirtualQuery};

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn K32EnumProcessModules(process: Handle, modules: *mut Handle, bytes: u32, needed: *mut u32) -> i32;
    fn K32GetModuleInformation(process: Handle, module: Handle, info: *mut ModuleInfo, bytes: u32) -> i32;
    fn K32GetModuleFileNameExW(process: Handle, module: Handle, into: *mut u16, room: u32) -> u32;
}

const MEM_COMMIT: u32 = 0x1000;
const PAGE_NOACCESS: u32 = 0x01;
const PAGE_GUARD: u32 = 0x100;
const PAGE: u64 = 0x1000;

/// `GetCurrentProcess()`. Every module this library can name is in the
/// calling process, so the module list is always asked of that one.
const CURRENT: Handle = usize::MAX as Handle;

/// The most modules one enumeration sees. A Unity player on this system
/// loads a few dozen; a module past this one is not named, which is a
/// symbol missing rather than memory overrun.
pub const MAX_MODULES: usize = 128;

/// The current thread's stack, from its thread block: StackLimit at
/// 0x10 is the bottom, StackBase at 0x08 the top.
fn own_stack() -> (u64, u64) {
    let teb: u64;
    unsafe {
        core::arch::asm!("mov {}, gs:[0x30]", out(reg) teb, options(nostack, readonly, preserves_flags));
        if teb == 0 {
            return (0, 0);
        }
        let top = ((teb + 0x08) as *const u64).read_unaligned();
        let bottom = ((teb + 0x10) as *const u64).read_unaligned();
        (bottom, top)
    }
}

/// Whether `len` bytes at `at` can be read without faulting.
pub fn readable(at: u64, len: u64) -> bool {
    if len == 0 {
        return true;
    }
    let Some(end) = at.checked_add(len) else { return false };
    if at < 0x1_0000 {
        // The first 64 KiB are never mapped, on Windows or here, and an
        // address in them is a null pointer plus an offset.
        return false;
    }
    let (bottom, top) = own_stack();
    if at >= bottom && end <= top {
        return true;
    }
    // Region by region. The bound on the loop is for a VirtualQuery that
    // misbehaves; a real range never has this many distinct regions.
    let mut p = at & !(PAGE - 1);
    let mut info = [0u64; 6];
    for _ in 0..4096 {
        if p >= end {
            return true;
        }
        if unsafe { VirtualQuery(p as *const c_void, info.as_mut_ptr() as *mut c_void, 48) } < 48 {
            return false;
        }
        let region = info[0];
        let size = info[3];
        let state = info[4] as u32;
        let protect = (info[4] >> 32) as u32;
        if state != MEM_COMMIT || protect == 0 || protect & PAGE_NOACCESS != 0 || protect & PAGE_GUARD != 0 {
            return false;
        }
        let Some(next) = region.checked_add(size) else { return false };
        if size == 0 || next <= p {
            return false;
        }
        p = next;
    }
    false
}

pub fn read_u64(at: u64) -> Option<u64> {
    readable(at, 8).then(|| unsafe { (at as *const u64).read_unaligned() })
}

// ---- the module list -------------------------------------------------

#[repr(C)]
struct ModuleInfo {
    base: *mut c_void,
    size: u32,
    entry: *mut c_void,
}

/// The process's modules, the program first. kernel32 is not among them:
/// it is Muninn's shim, which is not a PE image and has no export table
/// to read names from.
pub fn modules(into: &mut [Handle; MAX_MODULES]) -> usize {
    let mut needed = 0u32;
    let bytes = (MAX_MODULES * core::mem::size_of::<Handle>()) as u32;
    if unsafe { K32EnumProcessModules(CURRENT, into.as_mut_ptr(), bytes, &mut needed) } == 0 {
        return 0;
    }
    (needed as usize / core::mem::size_of::<Handle>()).min(MAX_MODULES)
}

/// A module's base and size.
pub fn extent(module: Handle) -> Option<(u64, u32)> {
    let mut info = ModuleInfo { base: core::ptr::null_mut(), size: 0, entry: core::ptr::null_mut() };
    let size = core::mem::size_of::<ModuleInfo>() as u32;
    if unsafe { K32GetModuleInformation(CURRENT, module, &mut info, size) } == 0 {
        return None;
    }
    Some((info.base as u64, info.size))
}

/// The loaded module an address lies in: its handle, base and size.
pub fn module_at(at: u64) -> Option<(Handle, u64, u32)> {
    let mut list = [core::ptr::null_mut(); MAX_MODULES];
    let n = modules(&mut list);
    for &m in &list[..n] {
        if let Some((base, size)) = extent(m) {
            if at >= base && at - base < size as u64 {
                return Some((m, base, size));
            }
        }
    }
    None
}

/// The loaded module whose file name (or full path) is `name`, compared
/// without regard to case.
pub fn module_named(name: &[u16]) -> Option<(Handle, u64, u32)> {
    let mut list = [core::ptr::null_mut(); MAX_MODULES];
    let n = modules(&mut list);
    let want = file_part(name);
    let mut buffer = [0u16; 260];
    for &m in &list[..n] {
        let k = path(m, &mut buffer);
        let have = &buffer[..k];
        if same(have, name) || same(file_part(have), want) {
            return extent(m).map(|(b, s)| (m, b, s));
        }
    }
    None
}

/// A module's full path, without the terminator; its length is returned.
pub fn path(module: Handle, into: &mut [u16]) -> usize {
    let n = unsafe { K32GetModuleFileNameExW(CURRENT, module, into.as_mut_ptr(), into.len() as u32) };
    (n as usize).min(into.len())
}

/// What follows the last separator.
pub fn file_part(s: &[u16]) -> &[u16] {
    match s.iter().rposition(|&c| c == b'\\' as u16 || c == b'/' as u16 || c == b':' as u16) {
        Some(k) => &s[k + 1..],
        None => s,
    }
}

/// A file name without its extension, which is what dbghelp calls a
/// module's name ("kernel32" for "C:\...\kernel32.dll").
pub fn stem(s: &[u16]) -> &[u16] {
    let f = file_part(s);
    match f.iter().rposition(|&c| c == b'.' as u16) {
        Some(k) if k > 0 => &f[..k],
        _ => f,
    }
}

/// Equal ignoring ASCII case, which is how Windows compares file names
/// for everything this library is asked about.
pub fn same(a: &[u16], b: &[u16]) -> bool {
    let low = |c: u16| if (b'A' as u16..=b'Z' as u16).contains(&c) { c + 32 } else { c };
    a.len() == b.len() && a.iter().zip(b).all(|(&x, &y)| low(x) == low(y))
}

// ---- an image in memory ------------------------------------------------

/// What a module's headers say, read from where it is mapped.
pub struct Image {
    pub base: u64,
    pub size: u32,
    pub stamp: u32,
    pub checksum: u32,
    pub machine: u16,
    exports: u32,
    exports_size: u32,
}

/// One named export.
pub struct Export {
    pub address: u64,
    /// The name, in the image; ASCII, `len` bytes, terminated.
    pub name: *const u8,
    pub len: usize,
    /// The export's ordinal, biased the way the export table biases it.
    pub ordinal: u32,
}

/// The export directory's arrays, as addresses, each one checked
/// readable for its whole length.
struct Directory {
    functions: u64,
    function_count: u32,
    names: u64,
    ordinals: u64,
    name_count: u32,
    ordinal_base: u32,
}

fn rd16(at: u64) -> u16 {
    unsafe { (at as *const u16).read_unaligned() }
}

fn rd32(at: u64) -> u32 {
    unsafe { (at as *const u32).read_unaligned() }
}

/// The PE image mapped at `base`, if one is: the MZ and PE signatures
/// and a 64-bit optional header, all inside readable memory.
pub fn image(base: u64) -> Option<Image> {
    if !readable(base, 0x40) || rd16(base) != 0x5A4D {
        return None;
    }
    let pe = rd32(base + 0x3C) as u64;
    if pe > 0x1000 {
        return None;
    }
    let pe = base + pe;
    // The signature, the file header (20 bytes) and the optional
    // header's fixed part up to the export directory entry.
    let optional = pe + 24;
    if !readable(pe, 24 + 120) || rd32(pe) != 0x0000_4550 || rd16(optional) != 0x20B {
        return None;
    }
    let machine = rd16(pe + 4);
    let stamp = rd32(pe + 8);
    let size = rd32(optional + 56);
    let checksum = rd32(optional + 64);
    let directories = rd32(optional + 108);
    let (exports, exports_size) = if directories >= 1 {
        (rd32(optional + 112), rd32(optional + 116))
    } else {
        (0, 0)
    };
    Some(Image { base, size, stamp, checksum, machine, exports, exports_size })
}

impl Image {
    fn inside(&self, rva: u32, len: u64) -> bool {
        (rva as u64).checked_add(len).is_some_and(|end| end <= self.size as u64)
    }

    fn directory(&self) -> Option<Directory> {
        if self.exports == 0 || !self.inside(self.exports, 40) || !readable(self.base + self.exports as u64, 40) {
            return None;
        }
        let d = self.base + self.exports as u64;
        let ordinal_base = rd32(d + 16);
        let function_count = rd32(d + 20);
        let name_count = rd32(d + 24);
        let (f, n, o) = (rd32(d + 28), rd32(d + 32), rd32(d + 36));
        let fits = |rva: u32, each: u64, count: u32| {
            let len = each * count as u64;
            self.inside(rva, len) && readable(self.base + rva as u64, len)
        };
        if !fits(f, 4, function_count) || !fits(n, 4, name_count) || !fits(o, 2, name_count) {
            return None;
        }
        Some(Directory {
            functions: self.base + f as u64,
            function_count,
            names: self.base + n as u64,
            ordinals: self.base + o as u64,
            name_count,
            ordinal_base,
        })
    }

    /// The code address of the `i`th named export, unless it is a
    /// forwarder (an address inside the export directory, which is the
    /// name of a function in another library rather than code).
    fn named(&self, d: &Directory, i: u32) -> Option<(u64, u32)> {
        let index = rd16(d.ordinals + i as u64 * 2) as u32;
        if index >= d.function_count {
            return None;
        }
        let rva = rd32(d.functions + index as u64 * 4);
        let forwarder = rva >= self.exports && rva - self.exports < self.exports_size;
        if rva == 0 || forwarder || rva >= self.size {
            return None;
        }
        Some((self.base + rva as u64, index))
    }

    /// A name in the image, checked readable a page at a time as it is
    /// scanned for its end. A name over 1024 bytes is not a name.
    fn string(&self, rva: u32) -> Option<(*const u8, usize)> {
        if rva >= self.size {
            return None;
        }
        let start = self.base + rva as u64;
        let end = self.base + self.size as u64;
        let mut checked = start & !(PAGE - 1);
        let mut p = start;
        while p < end && p - start < 1024 {
            if p >= checked {
                if !readable(checked, PAGE) {
                    return None;
                }
                checked += PAGE;
            }
            if unsafe { *(p as *const u8) } == 0 {
                return Some((start as *const u8, (p - start) as usize));
            }
            p += 1;
        }
        None
    }

    /// How many named exports there are that are code in this image.
    pub fn export_count(&self) -> u32 {
        let Some(d) = self.directory() else { return 0 };
        (0..d.name_count).filter(|&i| self.named(&d, i).is_some()).count() as u32
    }

    /// The named export at or nearest below `at`: the public symbol an
    /// address is named after when exports are all there is, which is
    /// what Windows' dbghelp does with a module that has no PDB.
    pub fn nearest_export(&self, at: u64) -> Option<Export> {
        let d = self.directory()?;
        let mut best: Option<(u64, u32, u32)> = None;
        for i in 0..d.name_count {
            let Some((address, index)) = self.named(&d, i) else { continue };
            if address <= at && best.is_none_or(|(b, _, _)| address > b) {
                best = Some((address, i, index));
            }
        }
        let (address, i, index) = best?;
        let (name, len) = self.string(rd32(d.names + i as u64 * 4))?;
        Some(Export { address, name, len, ordinal: index + d.ordinal_base })
    }
}
