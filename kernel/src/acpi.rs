//! Just enough ACPI to find the other processors.
//!
//! Nothing else discovers them. There is no register that says how many
//! cores exist — the firmware writes a table, and the MADT is where the
//! local APIC IDs live. Without this there is no way to send a startup
//! interrupt to anything, because there is nothing to address it to.
//!
//! This parses the two tables it needs and ignores the rest of ACPI,
//! which is an enormous specification almost none of which we want.

use alloc::vec::Vec;
use x86_64::VirtAddr;

#[derive(Clone, Copy, Debug)]
pub struct Cpu {
    pub apic_id: u32,
    pub acpi_id: u32,
    /// Already running and usable.
    pub enabled: bool,
    /// Not currently enabled, but the firmware says it could be started.
    pub online_capable: bool,
}

pub struct Topology {
    pub cpus: Vec<Cpu>,
    pub lapic_phys: u64,
    /// The core we are running on.
    pub bsp: u32,
}

/// Every ACPI table starts with this.
#[repr(C, packed)]
struct Sdt {
    signature: [u8; 4],
    length: u32,
    revision: u8,
    checksum: u8,
    oem_id: [u8; 6],
    oem_table_id: [u8; 8],
    oem_revision: u32,
    creator_id: u32,
    creator_revision: u32,
}

unsafe fn at<T>(phys_offset: VirtAddr, phys: u64) -> *const T {
    (phys_offset + phys).as_ptr()
}

fn sum_ok(bytes: &[u8]) -> bool {
    bytes.iter().fold(0u8, |a, b| a.wrapping_add(*b)) == 0
}

/// # Safety
/// `rsdp` must be the address the firmware reported, and all of physical
/// memory must be mapped at `phys_offset`.
pub unsafe fn topology(phys_offset: VirtAddr, rsdp: u64) -> Option<Topology> {
    let p: *const u8 = unsafe { at(phys_offset, rsdp) };
    let sig = unsafe { core::slice::from_raw_parts(p, 8) };
    if sig != b"RSD PTR " {
        return None;
    }
    let revision = unsafe { *p.add(15) };

    // Revision 0 is ACPI 1.0 with a 32-bit RSDT; anything later has an
    // XSDT with 64-bit pointers and the RSDT is kept only for old
    // operating systems.
    let (sdt_phys, wide) = if revision >= 2 {
        if !sum_ok(unsafe { core::slice::from_raw_parts(p, 36) }) {
            return None;
        }
        (unsafe { (p.add(24) as *const u64).read_unaligned() }, true)
    } else {
        if !sum_ok(unsafe { core::slice::from_raw_parts(p, 20) }) {
            return None;
        }
        (unsafe { (p.add(16) as *const u32).read_unaligned() } as u64, false)
    };

    let root: *const Sdt = unsafe { at(phys_offset, sdt_phys) };
    let len = unsafe { (*root).length } as usize;
    let entries = (len - core::mem::size_of::<Sdt>()) / if wide { 8 } else { 4 };
    let table_base = unsafe { (root as *const u8).add(core::mem::size_of::<Sdt>()) };

    for i in 0..entries {
        let child_phys = unsafe {
            if wide {
                (table_base.add(i * 8) as *const u64).read_unaligned()
            } else {
                (table_base.add(i * 4) as *const u32).read_unaligned() as u64
            }
        };
        let child: *const Sdt = unsafe { at(phys_offset, child_phys) };
        if unsafe { (*child).signature } == *b"APIC" {
            return Some(unsafe { madt(child, phys_offset) });
        }
    }
    None
}

/// Walks the MADT's variable-length entry list.
unsafe fn madt(t: *const Sdt, _phys_offset: VirtAddr) -> Topology {
    let base = t as *const u8;
    let len = unsafe { (*t).length } as usize;
    let header = core::mem::size_of::<Sdt>();

    let lapic_phys = unsafe { (base.add(header) as *const u32).read_unaligned() } as u64;

    let mut cpus = Vec::new();
    let mut off = header + 8; // past the local APIC address and flags
    while off + 2 <= len {
        let kind = unsafe { *base.add(off) };
        let size = unsafe { *base.add(off + 1) } as usize;
        if size < 2 {
            break; // malformed; walking further would loop forever
        }
        match kind {
            // Processor Local APIC
            0 if size >= 8 => {
                let acpi_id = unsafe { *base.add(off + 2) } as u32;
                let apic_id = unsafe { *base.add(off + 3) } as u32;
                let flags = unsafe { (base.add(off + 4) as *const u32).read_unaligned() };
                cpus.push(Cpu {
                    apic_id,
                    acpi_id,
                    enabled: flags & 1 != 0,
                    online_capable: flags & 2 != 0,
                });
            }
            // Processor Local x2APIC, for IDs that do not fit in a byte
            9 if size >= 16 => {
                let apic_id = unsafe { (base.add(off + 4) as *const u32).read_unaligned() };
                let flags = unsafe { (base.add(off + 8) as *const u32).read_unaligned() };
                let acpi_id = unsafe { (base.add(off + 12) as *const u32).read_unaligned() };
                cpus.push(Cpu {
                    apic_id,
                    acpi_id,
                    enabled: flags & 1 != 0,
                    online_capable: flags & 2 != 0,
                });
            }
            _ => {}
        }
        off += size;
    }

    let bsp = crate::apic::id();
    Topology { cpus, lapic_phys, bsp }
}
