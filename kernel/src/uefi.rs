//! Reaching the firmware's runtime services after the boot loader has
//! let go of them.
//!
//! ## What this is for
//!
//! Some firmware settings are not in a table, not in bytecode, and not
//! behind any ACPI method. They are variables in the motherboard's
//! flash, and the only documented way to touch them is a handful of
//! function pointers UEFI leaves behind for the operating system:
//! `GetVariable`, `GetNextVariableName`, `SetVariable`.
//!
//! The case that forced the issue is this laptop's graphics
//! multiplexer - which GPU is physically wired to the panel. Its
//! current state is readable through ACPI, as a field named `DGPM`
//! that the firmware fills in at power-on. Nothing writes it. All 228
//! kilobytes of this machine's bytecode contain exactly one reference
//! to that device and it is a read. The real setting lives somewhere
//! the OS can only reach through these pointers, which is why
//! changing it today needs a Windows application.
//!
//! ## Why it has to be found rather than passed in
//!
//! The boot loader has the system table - it must, it used boot
//! services - but `bootloader_api` hands the kernel a memory map, a
//! framebuffer and an RSDP, and not that pointer. So it has to be
//! found again, and it can be: the table begins with a signature
//! chosen to be findable, `"IBI SYST"`, and the firmware is required
//! to leave it in memory marked as runtime data.
//!
//! ## Why the addresses still work
//!
//! A kernel may call `SetVirtualAddressMap` once, to tell the firmware
//! where it has moved the runtime code to. Ours never does - the boot
//! loader calls `exit_boot_services` and nothing else - and that is
//! the easier case to be in. The firmware's code is still built for
//! the physical addresses it was loaded at, so all that is needed is
//! to map those addresses to themselves and call them.
//!
//! That mapping is the whole risk here. Firmware runtime code reaches
//! for its own data, and anything it reaches for that is not mapped is
//! not a fault that can be reported - it is a triple fault and the
//! machine restarts. Hence: every region the firmware marked as
//! runtime code or runtime data gets identity mapped before any call,
//! not just the pages the table itself sits in.

use alloc::string::String;
use alloc::vec::Vec;
use crate::lock::Mutex;
use x86_64::structures::paging::{
    Mapper, Page, PageTableFlags, PhysFrame, Size4KiB,
};
use x86_64::{PhysAddr, VirtAddr};

/// `"IBI SYST"`, little-endian.
const SYSTEM_TABLE: u64 = 0x5453_5953_2049_4249;
/// `"RUNTSERV"`, little-endian.
const RUNTIME_SERVICES: u64 = 0x5652_4553_544E_5552;

/// UEFI memory types for code and data the firmware keeps after boot
/// services end. Everything else it used is ours to reclaim; these two
/// are not.
const RUNTIME_CODE: u32 = 5;
const RUNTIME_DATA: u32 = 6;
/// Memory-mapped registers a runtime driver still needs.
///
/// Included once, to reach the flash, and then taken out again. On the
/// laptop these apertures come to 837 megabytes - 214,384 pages, most
/// of a gigabyte mapped writable to reach one flash window, and the
/// window turned out not to be in them anyway. `bootloader_api`
/// forwards the UEFI memory type but drops the runtime attribute, so
/// there is no way from here to tell an aperture a runtime service
/// needs from one that merely exists. Mapping all of them to find out
/// is the wrong trade.
const MAPPED_IO: u32 = 11;
const MAPPED_IO_PORTS: u32 = 12;

/// Whether to map every memory-mapped aperture as well.
///
/// Off. The flash window below four gigabytes is what `SetVariable`
/// needs and is mapped explicitly; if some other machine's firmware
/// reaches somewhere else, this is the switch to try, and the symptom
/// will be a page fault naming the address it wanted.
const MAP_EVERY_APERTURE: bool = false;

/// The firmware's own flash, which on every x86 machine ever built
/// ends at the top of the 32-bit address space - the processor fetches
/// its first instruction from `0xFFFFFFF0`, so the flash has to be
/// decoded there.
///
/// This is mapped because reading a variable and writing one are not
/// the same operation. Reads come out of a cache in RAM, so they work
/// with only the runtime regions mapped. A write has to reach the
/// flash, and the first attempt at one page-faulted inside the
/// firmware at `0xFFC0283E` - its own store, in a window nothing had
/// told us about, because `bootloader_api` passes on UEFI memory types
/// but not the runtime attribute that would have marked it.
///
/// Sixteen megabytes. Larger than any flash part in use and still
/// nothing next to the address space.
const FLASH_TOP: u64 = 0x1_0000_0000;
const FLASH_BOTTOM: u64 = 0xFF00_0000;

/// The chipset's fixed register block.
///
/// `0xFEC00000` to `0xFEF00000` is where the parts of a PC that are
/// not on any bus have lived since the IO-APIC was put at
/// `0xFEC00000` and the local APIC at `0xFEE00000`. Between them sits
/// whatever the south bridge wants, and on AMD that is the FCH at
/// `0xFED80000` - the block this laptop's firmware reaches into at
/// offset `0x2B0` to raise a system management interrupt.
///
/// Which is how AMI writes a variable: not by programming the flash
/// itself but by ringing a doorbell, after which the handler does the
/// work in system management mode. So reaching the flash was never
/// enough - the doorbell has to be reachable too, and it is nowhere
/// near the flash.
///
/// The machine's own tables say the same thing, from the other
/// direction. `\_SB.PCI0.S900`, the motherboard resource device, lists
/// `0xFEC00000`, `0xFED80000+0x10000`, `0xFEE00000` and
/// `0xFF000000+0x1000000` among the ranges it holds so that nothing
/// else claims them. Both windows mapped here are in that list.
///
/// Three megabytes, against the 837 that mapping every aperture cost.
const CHIPSET_BOTTOM: u64 = 0xFEC0_0000;
const CHIPSET_TOP: u64 = 0xFEF0_0000;

/// Where the firmware's runtime regions are, recorded at boot because
/// the memory map is not available later.
static REGIONS: Mutex<Vec<(u64, u64)>> = Mutex::new(Vec::new());
/// Whether those regions have been mapped to themselves yet.
static MAPPED: Mutex<bool> = Mutex::new(false);

/// Keep the firmware's runtime regions. Called once, at boot, while
/// the memory map still exists.
pub fn remember(regions: &bootloader_api::info::MemoryRegions) {
    use bootloader_api::info::MemoryRegionKind;
    let mut out = REGIONS.lock();
    for r in regions.iter() {
        if let MemoryRegionKind::UnknownUefi(kind) = r.kind {
            let wanted = matches!(kind, RUNTIME_CODE | RUNTIME_DATA)
                || (MAP_EVERY_APERTURE
                    && matches!(kind, MAPPED_IO | MAPPED_IO_PORTS));
            if wanted {
                out.push((r.start, r.end));
            }
        }
    }
}

/// How much the firmware kept, for the report.
pub fn runtime_bytes() -> (usize, u64) {
    let r = REGIONS.lock();
    (r.len(), r.iter().map(|(a, b)| b - a).sum())
}

#[repr(C)]
struct Header {
    signature: u64,
    revision: u32,
    size: u32,
    crc32: u32,
    reserved: u32,
}

/// The parts of the runtime services table this needs, by offset.
/// Spelled out rather than declared as a struct so that a mistake is a
/// wrong number in one place instead of a silently wrong layout.
const GET_VARIABLE: usize = 72;
const GET_NEXT_VARIABLE_NAME: usize = 80;
const SET_VARIABLE: usize = 88;

/// A vendor GUID, as UEFI stores one: three little-endian integers
/// and then eight bytes in order.
#[derive(Clone, Copy, PartialEq, Default)]
pub struct Guid(pub [u8; 16]);

impl Guid {
    pub fn text(&self) -> String {
        let g = &self.0;
        alloc::format!(
            "{:08X}-{:04X}-{:04X}-{:02X}{:02X}-{:02X}{:02X}{:02X}{:02X}{:02X}{:02X}",
            u32::from_le_bytes([g[0], g[1], g[2], g[3]]),
            u16::from_le_bytes([g[4], g[5]]),
            u16::from_le_bytes([g[6], g[7]]),
            g[8], g[9], g[10], g[11], g[12], g[13], g[14], g[15])
    }
}

/// The firmware's runtime services, once found.
#[derive(Clone, Copy)]
pub struct Firmware {
    /// Physical address of the system table, which is also its
    /// virtual address once the runtime regions are identity mapped.
    pub table: u64,
    pub services: u64,
    pub revision: u32,
    pub vendor_ptr: u64,
}

/// Look for the system table in the regions the firmware kept.
///
/// The signature is eight bytes on an eight-byte boundary, so the
/// search is cheap, and a false positive is ruled out by following the
/// candidate's runtime-services pointer and checking *its* signature
/// too. Two signatures agreeing, one reached through the other, is not
/// something stray data does.
pub fn find() -> Option<Firmware> {
    let phys_offset = crate::memory::phys_offset();
    let regions = REGIONS.lock().clone();
    for (start, end) in regions {
        let mut at = start;
        while at + 128 <= end {
            let p = (phys_offset + at).as_ptr::<Header>();
            let h = unsafe { core::ptr::read_volatile(p) };
            if h.signature == SYSTEM_TABLE && h.size as u64 >= 120 {
                // The runtime services pointer lives at offset 88.
                let services = unsafe {
                    core::ptr::read_volatile((phys_offset + at + 88u64).as_ptr::<u64>())
                };
                if services != 0 {
                    let sig = unsafe {
                        core::ptr::read_volatile((phys_offset + services).as_ptr::<u64>())
                    };
                    if sig == RUNTIME_SERVICES {
                        let vendor_ptr = unsafe {
                            core::ptr::read_volatile(
                                (phys_offset + at + 24u64).as_ptr::<u64>())
                        };
                        return Some(Firmware {
                            table: at,
                            services,
                            revision: h.revision,
                            vendor_ptr,
                        });
                    }
                }
            }
            at += 8;
        }
    }
    None
}

/// Map every runtime region to itself, so the firmware's own code and
/// data are where that code expects them.
///
/// Done once, and for all the regions rather than only the pages in
/// use, because there is no way to discover what the firmware will
/// reach for and no second chance if it reaches somewhere unmapped.
pub fn prepare(
    mapper: &mut impl Mapper<Size4KiB>,
    frames: &mut (impl x86_64::structures::paging::FrameAllocator<Size4KiB> + ?Sized),
) -> Result<u64, &'static str> {
    let mut done = MAPPED.lock();
    let regions = REGIONS.lock().clone();
    if regions.is_empty() {
        return Err("the firmware kept no runtime regions - was this a UEFI boot?");
    }
    let mut pages = 0u64;
    // The firmware's regions, plus the two windows it reaches into
    // that appear in no region list and are at fixed places by the
    // architecture: the flash, and the chipset block it rings to make
    // the flash get written.
    let mut regions = regions;
    regions.push((FLASH_BOTTOM, FLASH_TOP));
    regions.push((CHIPSET_BOTTOM, CHIPSET_TOP));
    for (start, end) in regions {
        let mut at = start & !0xFFF;
        while at < end {
            let page: Page<Size4KiB> = Page::containing_address(VirtAddr::new(at));
            let frame: PhysFrame<Size4KiB> =
                PhysFrame::containing_address(PhysAddr::new(at));
            // Writable because runtime *data* is among these, and
            // executable because runtime *code* is. Both, for every
            // page, because the two are not distinguished here and
            // getting it wrong one way faults on a read and the other
            // way faults on a call.
            let flags = PageTableFlags::PRESENT | PageTableFlags::WRITABLE;
            match unsafe { mapper.map_to(page, frame, flags, frames) } {
                Ok(f) => { f.flush(); pages += 1; }
                // Already mapped is fine - something else got here
                // first and the mapping is the same.
                Err(_) => x86_64::instructions::tlb::flush(VirtAddr::new(at)),
            }
            at += 4096;
        }
    }
    *done = true;
    Ok(pages)
}

pub fn ready() -> bool {
    *MAPPED.lock()
}

type GetNext = unsafe extern "efiapi" fn(*mut usize, *mut u16, *mut Guid) -> usize;
type Get = unsafe extern "efiapi" fn(
    *const u16, *const Guid, *mut u32, *mut usize, *mut u8) -> usize;

/// One variable the firmware holds.
pub struct Variable {
    pub name: String,
    pub guid: Guid,
}

/// Every variable name the firmware will admit to.
///
/// `GetNextVariableName` is an iterator with the state kept in the
/// caller's buffer: start with an empty name, and each call overwrites
/// it with the next one. A short buffer is not an error, it is a
/// request to call again with a bigger one, which is why the size
/// comes back out as well as going in.
///
/// # Safety
/// The runtime regions must be identity mapped - call `prepare` first.
pub unsafe fn variables(f: &Firmware, most: usize) -> Result<Vec<Variable>, usize> {
    if !ready() {
        return Err(0);
    }
    let next: GetNext = unsafe {
        core::mem::transmute(
            core::ptr::read_volatile(
                (crate::memory::phys_offset() + f.services + GET_NEXT_VARIABLE_NAME as u64)
                    .as_ptr::<u64>()))
    };

    // UEFI names are UTF-16 and the specification sets no limit, but
    // nothing real is longer than this and a buffer has to be some
    // size.
    let mut name = alloc::vec![0u16; 512];
    let mut guid = Guid::default();
    let mut out = Vec::new();

    loop {
        let mut size = name.len() * 2;
        // Interrupts off across the call. The firmware's runtime code
        // runs on our stack with our page tables, and a timer tick
        // landing inside it would re-enter the scheduler from a
        // context the scheduler knows nothing about.
        let status = x86_64::instructions::interrupts::without_interrupts(|| unsafe {
            next(&mut size, name.as_mut_ptr(), &mut guid)
        });
        match status {
            0 => {
                let chars: Vec<u16> = name.iter().copied()
                    .take_while(|&c| c != 0).collect();
                out.push(Variable {
                    name: String::from_utf16_lossy(&chars),
                    guid,
                });
                if out.len() >= most {
                    return Ok(out);
                }
            }
            // EFI_NOT_FOUND, with the high bit set as all errors are:
            // the end of the list, not a failure.
            s if s == 0x8000_0000_0000_000E => return Ok(out),
            s => return if out.is_empty() { Err(s) } else { Ok(out) },
        }
    }
}

/// Read one variable.
///
/// # Safety
/// The runtime regions must be identity mapped - call `prepare` first.
pub unsafe fn read(
    f: &Firmware,
    name: &str,
    guid: &Guid,
) -> Result<(Vec<u8>, u32), usize> {
    if !ready() {
        return Err(0);
    }
    let get: Get = unsafe {
        core::mem::transmute(
            core::ptr::read_volatile(
                (crate::memory::phys_offset() + f.services + GET_VARIABLE as u64)
                    .as_ptr::<u64>()))
    };
    let mut wide: Vec<u16> = name.encode_utf16().collect();
    wide.push(0);

    let mut data = alloc::vec![0u8; 1024];
    let mut size = data.len();
    let mut attrs = 0u32;
    let status = x86_64::instructions::interrupts::without_interrupts(|| unsafe {
        get(wide.as_ptr(), guid, &mut attrs, &mut size, data.as_mut_ptr())
    });
    // EFI_BUFFER_TOO_SMALL comes back with the size it wanted, so one
    // retry is always enough.
    if status == 0x8000_0000_0000_0005 {
        // What the firmware says, so not to be believed without a limit.
        const MOST: usize = 1 << 20;
        if size > MOST {
            return Err(status);
        }
        // At most MOST.
        data = alloc::vec![0u8; size];
        let mut again = size;
        let status = x86_64::instructions::interrupts::without_interrupts(|| unsafe {
            get(wide.as_ptr(), guid, &mut attrs, &mut again, data.as_mut_ptr())
        });
        if status != 0 {
            return Err(status);
        }
        data.truncate(again);
        return Ok((data, attrs));
    }
    if status != 0 {
        return Err(status);
    }
    data.truncate(size);
    Ok((data, attrs))
}

/// What a status code means, for the ones that come up.
pub fn why(status: usize) -> &'static str {
    match status {
        0 => "success",
        0x8000_0000_0000_0002 => "invalid parameter",
        0x8000_0000_0000_0003 => "unsupported",
        0x8000_0000_0000_0005 => "buffer too small",
        0x8000_0000_0000_0009 => "bad buffer size",
        0x8000_0000_0000_000E => "not found",
        0x8000_0000_0000_0015 => "device error",
        0x8000_0000_0000_001A => "security violation",
        _ => "unrecognised status",
    }
}

/// A cheap fingerprint of a variable's contents.
///
/// For finding which of several hundred variables changed between two
/// boots, which is the only way to learn what a vendor's Windows
/// application writes. Printing every byte would work and would also
/// bury a boot log under a `dbx` of thirty kilobytes; a number per
/// variable diffs just as well and fits on a line.
///
/// FNV-1a, because the requirement is "different contents give
/// different numbers, usually" and not anything stronger. A collision
/// here costs one wasted look at one variable.
pub fn fingerprint(data: &[u8]) -> u64 {
    let mut h: u64 = 0xCBF2_9CE4_8422_2325;
    for b in data {
        h ^= *b as u64;
        h = h.wrapping_mul(0x0000_0100_0000_01B3);
    }
    h
}

/// Everything the firmware will tell us about every variable it has.
///
/// Reading a variable can fail for an ordinary reason: a variable
/// without the runtime-access bit simply is not there once boot
/// services have ended, and that is a fact about the variable rather
/// than a fault. Those come back with `None` for the contents so the
/// listing still shows they exist.
///
/// # Safety
/// The runtime regions must be identity mapped - call `prepare` first.
pub unsafe fn inventory(f: &Firmware, most: usize) -> Result<Vec<Entry>, usize> {
    let names = unsafe { variables(f, most)? };
    let mut out = Vec::with_capacity(names.len());
    for v in names {
        let got = unsafe { read(f, &v.name, &v.guid) };
        out.push(match got {
            Ok((data, attrs)) => Entry {
                name: v.name,
                guid: v.guid,
                size: data.len(),
                attributes: attrs,
                mark: fingerprint(&data),
                trouble: 0,
            },
            Err(status) => Entry {
                name: v.name,
                guid: v.guid,
                size: 0,
                attributes: 0,
                mark: 0,
                trouble: status,
            },
        });
    }
    Ok(out)
}

pub struct Entry {
    pub name: String,
    pub guid: Guid,
    pub size: usize,
    pub attributes: u32,
    pub mark: u64,
    /// Non-zero if the contents could not be read, with the reason.
    pub trouble: usize,
}

impl Entry {
    /// The attribute bits that matter, spelled out.
    pub fn flags(&self) -> String {
        let mut s = String::new();
        if self.attributes & 0x01 != 0 { s.push_str("nv ") }
        if self.attributes & 0x02 != 0 { s.push_str("boot ") }
        if self.attributes & 0x04 != 0 { s.push_str("run ") }
        if self.attributes & 0x10 != 0 { s.push_str("auth ") }
        if self.attributes & 0x20 != 0 { s.push_str("time-auth ") }
        if self.attributes & 0x40 != 0 { s.push_str("append ") }
        s.trim_end().into()
    }
}

type Set = unsafe extern "efiapi" fn(
    *const u16, *const Guid, u32, usize, *const u8) -> usize;

/// Write a variable back to the firmware's flash.
///
/// ## What makes this safe enough to exist
///
/// Writing a motherboard's variable store is one of the few things a
/// kernel can do that a power cycle does not undo, and a store the
/// firmware cannot parse is a machine that may not boot. So this is
/// not a general-purpose writer and should not become one. The caller
/// is expected to have found the variable by enumeration first, which
/// means:
///
/// - the name exists already, so nothing new is created;
/// - its GUID came from the firmware rather than from a person typing;
/// - its attributes are the ones it already has, carried over rather
///   than chosen;
/// - and its length is unchanged.
///
/// Under those four conditions the write puts back something shaped
/// exactly like what the firmware itself put there. That is a long way
/// from guessing.
///
/// # Safety
/// The runtime regions must be identity mapped - call `prepare` first.
pub unsafe fn write(
    f: &Firmware,
    name: &str,
    guid: &Guid,
    attributes: u32,
    data: &[u8],
) -> Result<(), usize> {
    if !ready() {
        return Err(0);
    }
    let set: Set = unsafe {
        core::mem::transmute(
            core::ptr::read_volatile(
                (crate::memory::phys_offset() + f.services + SET_VARIABLE as u64)
                    .as_ptr::<u64>()))
    };
    let mut wide: Vec<u16> = name.encode_utf16().collect();
    wide.push(0);
    let status = x86_64::instructions::interrupts::without_interrupts(|| unsafe {
        set(wide.as_ptr(), guid, attributes, data.len(), data.as_ptr())
    });
    if status == 0 { Ok(()) } else { Err(status) }
}

/// Find one variable by name, as the firmware describes it.
///
/// The point of looking it up rather than being told: the GUID and the
/// attributes then come from the firmware. Nobody types them, so
/// nobody mistypes them.
///
/// # Safety
/// The runtime regions must be identity mapped - call `prepare` first.
pub unsafe fn locate(f: &Firmware, name: &str) -> Option<Entry> {
    let all = unsafe { inventory(f, 1024) }.ok()?;
    all.into_iter().find(|e| e.name == name)
}

/// Find a variable by name, forgiving the ways a long name gets typed
/// wrong.
///
/// Exact match first. Then case, because nothing about a variable name
/// suggests which letters are capital. Then anything whose name differs
/// by one edit - a dropped, doubled, swapped or mistyped character -
/// because `GNVSProtocolDGPM` is sixteen characters of mixed case with
/// a four-letter acronym in front, and the V went missing on the first
/// real attempt at it.
///
/// Returns the match and whether it was exact, so a caller can say what
/// it did rather than quietly reading something else.
///
/// # Safety
/// The runtime regions must be identity mapped - call `prepare` first.
pub unsafe fn resolve(f: &Firmware, name: &str) -> Option<(Entry, bool)> {
    let all = unsafe { inventory(f, 1024) }.ok()?;
    if let Some(e) = all.iter().find(|e| e.name == name) {
        return Some((clone_entry(e), true));
    }
    let lower = lowered(name);
    if let Some(e) = all.iter().find(|e| lowered(&e.name) == lower) {
        return Some((clone_entry(e), false));
    }
    all.iter()
        .find(|e| within_one(&lowered(&e.name), &lower))
        .map(|e| (clone_entry(e), false))
}

/// Names close enough to be what was meant, for when nothing matches.
///
/// # Safety
/// The runtime regions must be identity mapped - call `prepare` first.
pub unsafe fn near(f: &Firmware, name: &str, most: usize) -> Vec<String> {
    let Ok(all) = (unsafe { inventory(f, 1024) }) else {
        return Vec::new();
    };
    let want = lowered(name);
    let mut out: Vec<String> = Vec::new();
    // Anything that contains the typed text, or is contained by it, or
    // shares its first four characters. A typo keeps most of a name.
    for e in &all {
        let have = lowered(&e.name);
        let close = have.contains(&want)
            || want.contains(&have)
            || (have.len() >= 4 && want.len() >= 4 && have[..4] == want[..4]);
        if close && !out.contains(&e.name) {
            out.push(e.name.clone());
            if out.len() >= most {
                break;
            }
        }
    }
    out
}

fn clone_entry(e: &Entry) -> Entry {
    Entry {
        name: e.name.clone(),
        guid: e.guid,
        size: e.size,
        attributes: e.attributes,
        mark: e.mark,
        trouble: e.trouble,
    }
}

fn lowered(s: &str) -> String {
    s.chars().map(|c| c.to_ascii_lowercase()).collect()
}

/// Whether two names differ by at most one insertion, deletion or
/// substitution. Enough for a dropped letter, which is the mistake
/// these names invite.
fn within_one(a: &str, b: &str) -> bool {
    let (x, y): (Vec<char>, Vec<char>) = (a.chars().collect(), b.chars().collect());
    if x.len().abs_diff(y.len()) > 1 {
        return false;
    }
    let (long, short) = if x.len() >= y.len() { (&x, &y) } else { (&y, &x) };
    let mut i = 0;
    let mut j = 0;
    let mut slack = 1;
    while i < long.len() && j < short.len() {
        if long[i] == short[j] {
            i += 1;
            j += 1;
        } else if slack == 0 {
            return false;
        } else {
            slack -= 1;
            if long.len() == short.len() {
                i += 1;
                j += 1;
            } else {
                i += 1;
            }
        }
    }
    slack as usize >= long.len() - i
}
