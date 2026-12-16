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
use spin::Mutex;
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
            if kind == RUNTIME_CODE || kind == RUNTIME_DATA {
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
