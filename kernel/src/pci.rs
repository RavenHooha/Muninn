//! Finding the hardware.
//!
//! Nothing else discovers devices. There is no register that lists what
//! is plugged in — there is a configuration space, addressed by bus,
//! device and function, and you walk it asking each slot whether anything
//! answers.
//!
//! This uses the legacy port pair at 0xCF8/0xCFC rather than the memory
//! mapped extended space. The ports reach the first 256 bytes of every
//! device's configuration, which holds the identity, the class and the
//! base addresses — everything needed to find a disk and talk to it.
//! Extended space matters for PCIe capabilities we do not use yet.

use alloc::vec::Vec;
use x86_64::instructions::port::Port;

const ADDRESS: u16 = 0xCF8;
const DATA: u16 = 0xCFC;

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Address {
    pub bus: u8,
    pub device: u8,
    pub function: u8,
}

impl Address {
    /// Find a capability by id, returning its offset in config space.
    ///
    /// The list is a chain through configuration space, and a device
    /// with a broken one would otherwise loop forever - hence the
    /// bound, and the refusal to follow a pointer below 0x40, which is
    /// the standard header and cannot hold a capability.
    pub fn capability(&self, id: u8) -> Option<u8> {
        // Bit 20 of the status/command dword says there is a list at
        // all. Without it, 0x34 holds whatever the device felt like.
        if self.read(0x04) & (1 << 20) == 0 {
            return None;
        }
        let mut off = (self.read(0x34) & 0xFC) as u8;
        for _ in 0..48 {
            if off < 0x40 {
                return None;
            }
            let word = self.read(off);
            if word & 0xFF == id as u32 {
                return Some(off);
            }
            off = ((word >> 8) & 0xFC) as u8;
        }
        None
    }

    fn encode(&self, offset: u8) -> u32 {
        // Bit 31 enables the access; the offset's low two bits are always
        // zero because configuration space is read a dword at a time.
        1 << 31
            | (self.bus as u32) << 16
            | (self.device as u32) << 11
            | (self.function as u32) << 8
            | (offset as u32 & 0xFC)
    }

    pub fn read(&self, offset: u8) -> u32 {
        unsafe {
            Port::<u32>::new(ADDRESS).write(self.encode(offset));
            Port::<u32>::new(DATA).read()
        }
    }

    pub fn write(&self, offset: u8, value: u32) {
        unsafe {
            Port::<u32>::new(ADDRESS).write(self.encode(offset));
            Port::<u32>::new(DATA).write(value);
        }
    }
}

#[derive(Clone, Copy)]
pub struct Device {
    pub at: Address,
    pub vendor: u16,
    pub id: u16,
    pub class: u8,
    pub subclass: u8,
    pub prog_if: u8,
    pub header: u8,
}

impl Device {
    /// Who built the board this device is soldered to, as opposed to
    /// who made the chip.
    ///
    /// Two devices with the same vendor and device id are the same
    /// silicon; this is what says which laptop it is in. It matters
    /// because the part of a driver that cannot be derived - which pin
    /// goes to which speaker, which wire enables which amplifier - is
    /// indexed by exactly this pair in every operating system that
    /// gets it right, and there is no other key for it.
    pub fn subsystem(&self) -> (u16, u16) {
        let v = self.at.read(0x2C);
        (v as u16, (v >> 16) as u16)
    }

    /// Mass storage, NVM subsystem, NVM Express programming interface.
    pub fn is_nvme(&self) -> bool {
        self.class == 0x01 && self.subclass == 0x08 && self.prog_if == 0x02
    }

    pub fn is_ahci(&self) -> bool {
        self.class == 0x01 && self.subclass == 0x06
    }

    pub fn what(&self) -> &'static str {
        match (self.class, self.subclass) {
            (0x01, 0x01) => "IDE",
            (0x01, 0x06) => "SATA / AHCI",
            (0x01, 0x08) => "NVMe",
            (0x01, _) => "storage",
            (0x02, _) => "network",
            (0x03, _) => "display",
            (0x04, _) => "multimedia",
            (0x06, 0x00) => "host bridge",
            (0x06, 0x04) => "PCI bridge",
            (0x06, _) => "bridge",
            (0x0C, 0x03) => "USB",
            (0x0C, _) => "serial bus",
            _ => "other",
        }
    }

    /// A base address register, resolved.
    ///
    /// Bit 0 says whether it is memory or I/O space. For memory, bits
    /// 2:1 say whether it is 64-bit, in which case the next register is
    /// the high half and must be folded in — a 64-bit BAR read as 32
    /// gives an address that is wrong rather than merely truncated.
    pub fn bar(&self, n: u8) -> Option<u64> {
        let off = 0x10 + n * 4;
        let lo = self.at.read(off);
        if lo == 0 {
            return None;
        }
        if lo & 1 == 1 {
            return Some((lo & !0x3) as u64); // I/O space
        }
        let addr = (lo & !0xF) as u64;
        if (lo >> 1) & 0b11 == 0b10 {
            let hi = self.at.read(off + 4) as u64;
            Some(addr | (hi << 32))
        } else {
            Some(addr)
        }
    }

    /// Whether a memory window is prefetchable (bit 3): memory, which may
    /// be mapped write-combining, rather than registers, which may not.
    pub fn bar_prefetchable(&self, n: u8) -> bool {
        let lo = self.at.read(0x10 + n * 4);
        lo & 1 == 0 && lo & 0x8 != 0
    }

    /// Whether a window's address is sixty-four bits wide, and so
    /// takes the slot above it as well.
    ///
    /// Bits 2:1 of the register say which: `0b10` is the wide kind.
    /// This has to be asked before walking to the next slot, because
    /// the upper half of a wide address looks exactly like the base
    /// of another window and reads as a perfectly plausible one.
    pub fn bar_is_64(&self, n: u8) -> bool {
        let lo = self.at.read(0x10 + n * 4);
        lo & 1 == 0 && (lo >> 1) & 0b11 == 0b10
    }

    /// How large a BAR's window is, in bytes.
    ///
    /// There is no register that says. The size is discovered by
    /// writing all ones and reading back: the device only implements
    /// the upper address bits it actually decodes, so the low bits
    /// come back zero, and the size is the lowest set bit of what
    /// remains. A 256 MiB aperture reads back `0xF0000000`, whose
    /// lowest set bit is `0x10000000`.
    ///
    /// This is a destructive probe - for the duration of it the BAR
    /// holds nonsense - so memory decoding is turned off first and the
    /// original value is put back afterwards. Leaving decoding on
    /// while a BAR reads as all ones points the device at the top of
    /// the address space, where on some chipsets it overlaps the local
    /// APIC window. That is a hang, not an error.
    ///
    /// Returns `None` for a BAR that is not implemented, and for the
    /// upper half of a 64-bit pair, which is not a BAR of its own.
    pub fn bar_size(&self, n: u8) -> Option<u64> {
        let off = 0x10 + n * 4;
        let lo = self.at.read(off);
        if lo == 0 {
            return None;
        }
        let io = lo & 1 == 1;
        let wide = !io && (lo >> 1) & 0b11 == 0b10;
        let hi = if wide { self.at.read(off + 4) } else { 0 };

        // Decoding off while the BAR is nonsense.
        let command = self.at.read(0x04) & 0xFFFF;
        self.at.write(0x04, command & !((1 << 0) | (1 << 1)));

        self.at.write(off, 0xFFFF_FFFF);
        let back_lo = self.at.read(off);
        let back_hi = if wide {
            self.at.write(off + 4, 0xFFFF_FFFF);
            self.at.read(off + 4)
        } else {
            0
        };

        // Exactly as it was, before anything can decode again.
        self.at.write(off, lo);
        if wide {
            self.at.write(off + 4, hi);
        }
        self.at.write(0x04, command);

        let mask = if io {
            (back_lo & !0x3) as u64
        } else {
            ((back_lo & !0xF) as u64) | ((back_hi as u64) << 32)
        };
        if mask == 0 {
            return None;
        }
        // The lowest set bit of the mask is the size: every bit below
        // it is one the device does not decode.
        Some(1u64 << mask.trailing_zeros())
    }

    /// Whether a BAR is the upper half of the one before it, and so
    /// not a window of its own.
    pub fn bar_is_upper_half(&self, n: u8) -> bool {
        if n == 0 {
            return false;
        }
        let before = self.at.read(0x10 + (n - 1) * 4);
        before & 1 == 0 && (before >> 1) & 0b11 == 0b10
    }

    /// Lets the device write to memory and respond to its addresses.
    /// Firmware usually leaves this on, but it costs nothing to be sure
    /// and a driver that assumes it is silently broken when it is not.
    ///
    /// The high half of this register is status, and those bits are
    /// write-one-to-clear, so only the command half is written back.
    /// Writing a read value whole acknowledges errors nobody has looked
    /// at.
    pub fn enable(&self) {
        self.wake();
        let cmd = self.at.read(0x04) & 0xFFFF;
        // bit 1 memory space, bit 2 bus master.
        self.at.write(0x04, cmd | (1 << 1) | (1 << 2));
    }

    /// Put the device in D0, the state in which it answers at all.
    ///
    /// Firmware hands the machine over with devices it is no longer
    /// using parked in D3, where the registers are powered down and
    /// every read returns all ones. Nothing about that looks like a
    /// power state from a driver's side: NVMe reads a status register of
    /// 0xFFFFFFFF and concludes the controller is busy forever, xHCI
    /// reads a capability length of 0xFF and concludes this is not an
    /// xHCI controller. Two unrelated drivers, the same cause, and
    /// neither of them says "power".
    pub fn wake(&self) {
        // Bit 4 of the status half says there is a capability list.
        if self.at.read(0x04) & (1 << 20) == 0 {
            return;
        }
        let mut off = (self.at.read(0x34) & 0xFC) as u8;
        for _ in 0..48 {
            if off < 0x40 {
                return;
            }
            let word = self.at.read(off);
            // Capability 0x01 is power management; the control and
            // status register is one dword further in, and the state
            // lives in its bottom two bits.
            if word & 0xFF == 0x01 {
                let pmcsr = self.at.read(off + 4);
                if pmcsr & 0b11 != 0 {
                    self.at.write(off + 4, pmcsr & !0b11);
                    // Coming out of D3hot takes 10ms before any other
                    // access is allowed to mean anything.
                    let until = crate::time::cycles() + crate::time::ms(20);
                    while crate::time::cycles() < until {
                        core::hint::spin_loop();
                    }
                }
                return;
            }
            off = ((word >> 8) & 0xFC) as u8;
        }
    }

    /// Puts the device into D3hot and brings it straight back.
    ///
    /// The last lever when a controller will not reset itself. A
    /// function level reset is the clean way, and on this laptop's
    /// xHCI controllers Device Capabilities says there is not one. The
    /// power transition is the older way: on the move out of D3hot a
    /// device is required to reinitialise its internal state, which is
    /// most of what a reset was for.
    ///
    /// It is not free. The device forgets everything, including its
    /// BARs on some hardware, so the caller re-enables it afterwards.
    /// Only worth reaching for when the alternative is a controller
    /// that is not going to work at all.
    ///
    /// Returns false when there is no power management capability to
    /// use, which is the one case where this cannot be attempted.
    pub fn power_cycle(&self) -> bool {
        let Some(pm) = self.capability(0x01) else { return false };

        let pmcsr = self.at.read(pm + 4);
        // Into D3hot. The spec allows 10ms to get there.
        self.at.write(pm + 4, (pmcsr & !0b11) | 0b11);
        let until = crate::time::cycles() + crate::time::ms(20);
        while crate::time::cycles() < until {
            core::hint::spin_loop();
        }

        // And back to D0. Coming out of D3hot, nothing else may be
        // touched for 10ms; twenty, because this path exists for
        // hardware that has already been difficult.
        let pmcsr = self.at.read(pm + 4);
        self.at.write(pm + 4, pmcsr & !0b11);
        let until = crate::time::cycles() + crate::time::ms(20);
        while crate::time::cycles() < until {
            core::hint::spin_loop();
        }

        // Bus mastering and memory decoding do not survive it.
        self.enable();
        true
    }

    /// Find a capability by id, returning its offset in config space.
    ///
    /// The walk itself needs only the address, and both MSI and MSI-X
    /// want it from places that have one without a whole `Device`, so
    /// the work lives on `Address` and this defers to it.
    pub fn capability(&self, id: u8) -> Option<u8> {
        self.at.capability(id)
    }

    /// Reset the function at the bus level.
    ///
    /// A controller that will not complete its own reset cannot be
    /// talked back into working, because every way of asking goes
    /// through the part that is stuck. This does not ask it: PCIe
    /// defines a reset of the whole function, driven from config space,
    /// which is the one lever that does not depend on the device being
    /// in a reasonable state.
    ///
    /// Needed because this machine sometimes hands over a disk and five
    /// USB controllers still running from the last boot, and their own
    /// resets are refused from there. Base addresses survive a function
    /// level reset; the command register does not, so it is put back.
    pub fn flr(&self) -> bool {
        // Capability 0x10 is PCI Express. Device Capabilities is one
        // dword in, and bit 28 says whether a function level reset is
        // supported at all.
        let Some(express) = self.capability(0x10) else { return false };
        if self.at.read(express + 0x04) & (1 << 28) == 0 {
            return false;
        }
        let control = self.at.read(express + 0x08);
        self.at.write(express + 0x08, control | (1 << 15));
        // The spec allows 100ms before the function has to respond
        // again, and reading config space before that is not allowed to
        // mean anything.
        let until = crate::time::cycles() + crate::time::ms(200);
        while crate::time::cycles() < until {
            core::hint::spin_loop();
        }
        self.enable();
        true
    }

    /// The power state the device reports, or None if it has no power
    /// management capability.
    pub fn power_state(&self) -> Option<u8> {
        if self.at.read(0x04) & (1 << 20) == 0 {
            return None;
        }
        let mut off = (self.at.read(0x34) & 0xFC) as u8;
        for _ in 0..48 {
            if off < 0x40 {
                return None;
            }
            let word = self.at.read(off);
            if word & 0xFF == 0x01 {
                return Some((self.at.read(off + 4) & 0b11) as u8);
            }
            off = ((word >> 8) & 0xFC) as u8;
        }
        None
    }
}

fn probe(at: Address) -> Option<Device> {
    let id = at.read(0x00);
    let vendor = (id & 0xFFFF) as u16;
    // An absent slot reads as all ones — the bus is pulled high and
    // nothing drove it low.
    if vendor == 0xFFFF {
        return None;
    }
    let class = at.read(0x08);
    Some(Device {
        at,
        vendor,
        id: (id >> 16) as u16,
        class: (class >> 24) as u8,
        subclass: (class >> 16) as u8,
        prog_if: (class >> 8) as u8,
        header: (at.read(0x0C) >> 16) as u8 & 0x7F,
    })
}

/// Everything on the bus.
///
/// Brute force over every bus rather than following bridges. Sixty-five
/// thousand configuration reads sounds expensive and takes a few tens of
/// milliseconds once, which is cheaper than the bridge-walking code it
/// replaces and cannot miss a device behind a bridge the firmware set up
/// in a way we did not expect.
pub fn scan() -> Vec<Device> {
    let mut found = Vec::new();
    for bus in 0..=255u8 {
        for device in 0..32u8 {
            let zero = Address { bus, device, function: 0 };
            let Some(d) = probe(zero) else { continue };
            found.push(d);
            // Bit 7 of the header type says there are more functions
            // here; without it, asking is wasted time.
            let multi = (zero.read(0x0C) >> 16) & 0x80 != 0;
            if !multi {
                continue;
            }
            for function in 1..8u8 {
                if let Some(d) = probe(Address { bus, device, function }) {
                    found.push(d);
                }
            }
        }
    }
    found
}
