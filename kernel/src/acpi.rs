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

// ---- turning the machine off ----------------------------------------

/// What the firmware says is needed to reach S5, soft off.
#[derive(Clone, Copy)]
pub struct PowerOff {
    pm1a: u16,
    pm1b: u16,
    slp_typ_a: u16,
    slp_typ_b: u16,
    smi_cmd: u16,
    acpi_enable: u8,
}

/// Finds the registers and the magic numbers for soft off.
///
/// This exists because of a loop. A boot where no keyboard comes up -
/// and on this machine that is a boot where the USB controllers would
/// not reset - has no way to reach the shell, so no way to run the
/// command that stops the controllers before the power goes. The only
/// way out is holding the button, which drops the power with every
/// controller still running, which is the leading suspect for why the
/// *next* boot comes up with controllers that will not reset.
///
/// A kernel that can turn the machine off itself does not have that
/// loop. It is also the correct thing for a kernel to be able to do.
///
/// # Safety
/// `rsdp` must be what the firmware reported and physical memory must
/// be mapped at `phys_offset`.
pub unsafe fn power_off_method(phys_offset: VirtAddr, rsdp: u64) -> Option<PowerOff> {
    let fadt = unsafe { find_table(phys_offset, rsdp, b"FACP")? };
    let f = fadt as *const u8;

    let smi_cmd = unsafe { (f.add(48) as *const u32).read_unaligned() } as u16;
    let acpi_enable = unsafe { *f.add(52) };
    let pm1a = unsafe { (f.add(64) as *const u32).read_unaligned() } as u16;
    let pm1b = unsafe { (f.add(68) as *const u32).read_unaligned() } as u16;
    if pm1a == 0 {
        return None;
    }

    // The DSDT, where the firmware keeps what S5 actually means on this
    // board. Prefer the 64-bit pointer; fall back to the 32-bit one.
    let x_dsdt = unsafe { (f.add(140) as *const u64).read_unaligned() };
    let dsdt_phys = if unsafe { (*fadt).length } >= 148 && x_dsdt != 0 {
        x_dsdt
    } else {
        (unsafe { (f.add(40) as *const u32).read_unaligned() }) as u64
    };
    let dsdt: *const Sdt = unsafe { at(phys_offset, dsdt_phys) };
    if unsafe { (*dsdt).signature } != *b"DSDT" {
        return None;
    }
    let (slp_typ_a, slp_typ_b) = unsafe { find_s5(dsdt)? };

    Some(PowerOff { pm1a, pm1b, slp_typ_a, slp_typ_b, smi_cmd, acpi_enable })
}

unsafe fn find_table(
    phys_offset: VirtAddr,
    rsdp: u64,
    want: &[u8; 4],
) -> Option<*const Sdt> {
    let p: *const u8 = unsafe { at(phys_offset, rsdp) };
    if unsafe { core::slice::from_raw_parts(p, 8) } != b"RSD PTR " {
        return None;
    }
    let revision = unsafe { *p.add(15) };
    let (sdt_phys, wide) = if revision >= 2 {
        (unsafe { (p.add(24) as *const u64).read_unaligned() }, true)
    } else {
        (unsafe { (p.add(16) as *const u32).read_unaligned() } as u64, false)
    };
    let root: *const Sdt = unsafe { at(phys_offset, sdt_phys) };
    let len = unsafe { (*root).length } as usize;
    if len <= core::mem::size_of::<Sdt>() {
        return None;
    }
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
        if unsafe { (*child).signature } == *want {
            return Some(child);
        }
    }
    None
}

/// Where the firmware's root pointer is, kept so anything can ask later
/// rather than only the code that was handed it at boot.
static RSDP_AT: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);

pub fn remember_rsdp(at: u64) {
    RSDP_AT.store(at, core::sync::atomic::Ordering::Release);
}

pub fn rsdp() -> Option<u64> {
    let at = RSDP_AT.load(core::sync::atomic::Ordering::Acquire);
    if at == 0 { None } else { Some(at) }
}

/// Every table the firmware left, as (signature, address, length).
///
/// For getting them off the machine and reading them somewhere with
/// room to think. The interesting ones are not the fixed-format tables
/// this kernel already parses but the DSDT and the SSDTs, which are
/// bytecode - and what is in that bytecode decides how much of an
/// interpreter would be needed to call anything in it.
pub fn tables(phys_offset: VirtAddr, rsdp: u64) -> alloc::vec::Vec<([u8; 4], u64, u32)> {
    let mut out = alloc::vec::Vec::new();
    // Read the same way `topology` reads it: by offset, because the
    // pointer structure grew between revisions and a struct of one shape
    // cannot describe both.
    let p: *const u8 = unsafe { at(phys_offset, rsdp) };
    if unsafe { core::slice::from_raw_parts(p, 8) } != b"RSD PTR " {
        return out;
    }
    let (root_phys, wide) = if unsafe { *p.add(15) } >= 2 {
        (unsafe { (p.add(24) as *const u64).read_unaligned() }, true)
    } else {
        (unsafe { (p.add(16) as *const u32).read_unaligned() } as u64, false)
    };
    let root: *const Sdt = unsafe { at(phys_offset, root_phys) };
    let header = core::mem::size_of::<Sdt>();
    let length = unsafe { (*root).length } as usize;
    if length <= header {
        return out;
    }
    let step = if wide { 8 } else { 4 };
    let count = (length - header) / step;
    let table_base = unsafe { (root as *const u8).add(header) };

    // The root table itself, and then everything it points at.
    out.push((unsafe { (*root).signature }, root_phys, unsafe { (*root).length }));
    for i in 0..count {
        let child_phys = unsafe {
            if wide {
                (table_base.add(i * 8) as *const u64).read_unaligned()
            } else {
                (table_base.add(i * 4) as *const u32).read_unaligned() as u64
            }
        };
        let child: *const Sdt = unsafe { at(phys_offset, child_phys) };
        let sig = unsafe { (*child).signature };
        let len = unsafe { (*child).length };
        // A length that is absurd means the pointer was not a table.
        if len < header as u32 || len > 8 * 1024 * 1024 {
            continue;
        }
        out.push((sig, child_phys, len));

        // The FADT names the DSDT, which nothing points at directly and
        // which is the one that matters most - it is where the methods
        // live.
        if sig == *b"FACP" {
            if let Some((at_phys, dsdt_len)) = dsdt_of(phys_offset, child) {
                out.push((*b"DSDT", at_phys, dsdt_len));
            }
        }
    }
    out
}

/// Where the FADT says the DSDT is.
fn dsdt_of(phys_offset: VirtAddr, fadt: *const Sdt) -> Option<(u64, u32)> {
    let base = fadt as *const u8;
    let len = unsafe { (*fadt).length } as usize;
    // X_DSDT at 140 when the table is long enough, DSDT at 40 otherwise.
    let phys = unsafe {
        if len >= 148 {
            let wide = (base.add(140) as *const u64).read_unaligned();
            if wide != 0 { wide } else { (base.add(40) as *const u32).read_unaligned() as u64 }
        } else if len >= 44 {
            (base.add(40) as *const u32).read_unaligned() as u64
        } else {
            return None;
        }
    };
    if phys == 0 {
        return None;
    }
    let dsdt: *const Sdt = unsafe { at(phys_offset, phys) };
    if unsafe { (*dsdt).signature } != *b"DSDT" {
        return None;
    }
    Some((phys, unsafe { (*dsdt).length }))
}

/// Digs the two sleep-type values out of the DSDT.
///
/// Properly this means interpreting AML, which is a bytecode with a
/// namespace and an interpreter behind it, and writing one of those to
/// find four bits is not a trade worth making. The `_S5_` object has a
/// fixed shape wherever it appears: the name, a package, and two small
/// integers. Finding the name and decoding what follows is a dozen
/// lines and has been how small kernels do this for twenty years.
///
/// It is a parser for one shape and not a general one. If the shape is
/// not there, this says so rather than guessing - a wrong sleep type
/// does not turn the machine off, it does something else.
unsafe fn find_s5(dsdt: *const Sdt) -> Option<(u16, u16)> {
    let len = unsafe { (*dsdt).length } as usize;
    let body = unsafe {
        core::slice::from_raw_parts(dsdt as *const u8, len)
    };
    let mut i = 36;
    while i + 8 < len {
        if &body[i..i + 4] == b"_S5_" {
            let mut j = i + 4;
            // NameOp may precede the name; what follows it is a package.
            if body[j] != 0x12 {
                // Skip a possible preceding byte pattern and look ahead
                // a little for the PackageOp.
                let limit = (j + 4).min(len);
                while j < limit && body[j] != 0x12 {
                    j += 1;
                }
                if j >= limit {
                    i += 1;
                    continue;
                }
            }
            j += 1; // past PackageOp
            // PkgLength: the top two bits say how many extra bytes it
            // uses. We do not need the value, only its width.
            let extra = (body[j] >> 6) as usize;
            j += 1 + extra;
            j += 1; // NumElements
            let a = unsafe { small_int(body, &mut j)? };
            let b = unsafe { small_int(body, &mut j).unwrap_or(0) };
            return Some((a, b));
        }
        i += 1;
    }
    None
}

/// One AML integer, in the only encodings `_S5_` ever uses.
unsafe fn small_int(body: &[u8], j: &mut usize) -> Option<u16> {
    let v = match *body.get(*j)? {
        0x00 => { *j += 1; 0 }            // ZeroOp
        0x01 => { *j += 1; 1 }            // OneOp
        0x0A => { let v = *body.get(*j + 1)? as u16; *j += 2; v }  // BytePrefix
        0x0B => {
            let v = u16::from_le_bytes([*body.get(*j + 1)?, *body.get(*j + 2)?]);
            *j += 3;
            v
        }
        _ => return None,
    };
    Some(v)
}

impl PowerOff {
    /// The two sleep-type values, as the pattern scraper found them.
    ///
    /// Exposed so the bytecode interpreter can be checked against them.
    /// The scraper and the interpreter reach `_S5_` by entirely
    /// different means - one searches the bytes for a name, the other
    /// walks the namespace - so agreement is worth something, and
    /// disagreement means one of them is wrong and both get looked at.
    pub fn sleep_types(&self) -> (u16, u16) {
        (self.slp_typ_a, self.slp_typ_b)
    }

    /// Turns the machine off. Does not return if it works.
    ///
    /// # Safety
    /// Everything that needed stopping should already be stopped. The
    /// power goes without further notice.
    pub unsafe fn now(&self) -> ! {
        use x86_64::instructions::port::Port;

        unsafe {
            // ACPI mode has to be on, or the sleep registers are not
            // listening. Firmware that booted us through UEFI has
            // usually done this already; one that has not needs asking,
            // and asking twice is harmless.
            let mut pm1a: Port<u16> = Port::new(self.pm1a);
            if pm1a.read() & 1 == 0 && self.smi_cmd != 0 {
                let mut smi: Port<u8> = Port::new(self.smi_cmd);
                smi.write(self.acpi_enable);
                // It can take a moment to take effect.
                let until = crate::time::cycles() + crate::time::ms(100);
                while crate::time::cycles() < until {
                    core::hint::spin_loop();
                }
            }

            const SLP_EN: u16 = 1 << 13;
            pm1a.write((self.slp_typ_a << 10) | SLP_EN);
            if self.pm1b != 0 {
                let mut pm1b: Port<u16> = Port::new(self.pm1b);
                pm1b.write((self.slp_typ_b << 10) | SLP_EN);
            }
        }

        // Still here: the firmware did not take it.
        crate::serial_println!("  the firmware would not turn the machine off.");
        loop {
            x86_64::instructions::hlt();
        }
    }

    pub fn describe(&self) -> (u16, u16, u16) {
        (self.pm1a, self.slp_typ_a, self.slp_typ_b)
    }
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

/// The method, kept for whoever asks later. The shell has no boot
/// information and the kernel only walks the tables once.
static METHOD: crate::lock::Mutex<Option<PowerOff>> = crate::lock::Mutex::new(None);

pub fn remember_power_off(m: PowerOff) {
    *METHOD.lock() = Some(m);
}

pub fn power_off() -> Option<PowerOff> {
    *METHOD.lock()
}

/// Where the `HPET` table says the timer is, when there is one.
///
/// After the thirty-six byte header comes a four-byte block id, and
/// then a twelve-byte generic address structure - the shape ACPI uses
/// everywhere for "a register, somewhere, of some width". That puts
/// the space id at offset 40 and the address itself at 44.
///
/// Getting those four bytes wrong reads the HPET number and the
/// minimum tick as if they were an address, which gives a number with
/// bits set above the 52 a physical address is allowed, and panics
/// the moment anything tries to map it. Which is exactly what it did.
///
/// Returns `None` on a machine that leaves the table out, which is not
/// unusual and does not mean there is no timer: see `hpet.rs`, which
/// finds it in bytecode instead.
pub fn hpet_base(phys_offset: VirtAddr, rsdp: u64) -> Option<u64> {
    let (_, at_phys, len) = tables(phys_offset, rsdp)
        .into_iter()
        .find(|(sig, _, _)| sig == b"HPET")?;
    if len < 52 {
        return None;
    }
    let p: *const u8 = unsafe { at(phys_offset, at_phys) };
    // Space id 0 is system memory, 1 is I/O ports. Every HPET is
    // memory mapped; anything else here is a table to disbelieve.
    if unsafe { *p.add(40) } != 0 {
        return None;
    }
    let address = unsafe { (p.add(44) as *const u64).read_unaligned() };
    if address == 0 || address == u64::MAX {
        return None;
    }
    Some(address)
}
