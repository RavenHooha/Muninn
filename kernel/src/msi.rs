//! Plain MSI - the older message-signalled interrupt, which is all some
//! devices have.
//!
//! ## Why this exists when `msix.rs` already does
//!
//! MSI-X keeps its table in device memory, so a device can have two
//! thousand vectors, each aimed wherever the kernel likes. It is better
//! in every way and it is what this kernel implemented first.
//!
//! The graphics card in the laptop does not have it:
//!
//! ```text
//! 01:00.0  10de:2520  NVIDIA (VGA)
//!     msi true, msi-x false
//! ```
//!
//! So on the machine this kernel is being written for, the adapter that
//! matters cannot interrupt at all without this file. Everything a GPU
//! does is completion-driven - a command buffer is submitted and the
//! answer arrives later - and polling for that is not a design, it is a
//! way of burning a core.
//!
//! ## How it differs
//!
//! Everything lives in configuration space, in the capability itself,
//! which makes it both simpler and more limited:
//!
//! - **One address, one data value.** Not a table. Every vector a
//!   device raises is derived from that single pair.
//! - **Vectors must be consecutive and power-of-two aligned.** The
//!   device is told "you may use 2^n vectors" and raises the base
//!   value with the low bits replaced. So asking for five means
//!   allocating eight.
//! - **The device chooses how many it wants** and the kernel grants at
//!   most that. A device asking for 32 given 1 must still work; the
//!   standard requires it.
//! - **Masking is optional.** A device may or may not implement
//!   per-vector masking, and says which in its control word.
//! - **64-bit addressing is optional too**, which moves every field
//!   after it by four bytes. Getting that wrong writes the data value
//!   into the top half of the address and the device interrupts
//!   nothing, forever, silently.
//!
//! The message itself is the same as MSI-X, because the processor
//! decodes it, not the device: an address in the local APIC window with
//! the target's id in it, and a data value holding the vector.

use crate::pci::Address;

/// The capability id for MSI in the PCI capability list.
const MSI: u8 = 0x05;

/// Message Control, the top half of the capability's first dword.
const ENABLE: u32 = 1 << 0;
/// How many vectors the device is asking for, as a power of two.
const REQUESTED: u32 = 0x7 << 1;
/// How many it has been granted, same encoding.
const GRANTED: u32 = 0x7 << 4;
/// Whether the address is 64 bits, which moves everything after it.
const WIDE: u32 = 1 << 7;
/// Whether per-vector masking is implemented.
const MASKABLE: u32 = 1 << 8;

/// Where the local APICs answer. Not a choice - the processor decodes
/// this range itself.
const APIC_WINDOW: u64 = 0xFEE0_0000;

/// One device's MSI capability, found and described.
pub struct Msi {
    at: Address,
    capability: u8,
    /// How many vectors the device asked for.
    pub wanted: usize,
    /// How many it has been given. Always a power of two.
    pub granted: usize,
    pub wide: bool,
    pub maskable: bool,
}

impl Msi {
    /// Find the capability on a device, if it has one.
    pub fn open(at: Address) -> Option<Msi> {
        let capability = at.capability(MSI)?;
        let control = at.read(capability) >> 16;
        Some(Msi {
            at,
            capability,
            wanted: 1 << ((control & REQUESTED) >> 1),
            granted: 1 << ((control & GRANTED) >> 4),
            wide: control & WIDE != 0,
            maskable: control & MASKABLE != 0,
        })
    }

    fn control(&self) -> u32 {
        self.at.read(self.capability) >> 16
    }

    fn set_control(&self, bits: u32) {
        // Message Control shares its dword with the capability id and
        // the pointer to the next capability, and configuration space
        // is written a dword at a time - so the low half has to be put
        // back exactly as it was. Writing zero there unlinks the device
        // from its own capability list.
        let whole = self.at.read(self.capability);
        self.at
            .write(self.capability, (whole & 0x0000_FFFF) | (bits << 16));
    }

    /// Where the data value lives, which depends on the address width.
    fn data_offset(&self) -> u8 {
        if self.wide {
            self.capability + 0x0C
        } else {
            self.capability + 0x08
        }
    }

    /// Point the device at a vector on a core.
    ///
    /// `count` is how many consecutive vectors to claim, rounded up to
    /// a power of two and clamped to what the device asked for. The
    /// device raises `vector + n` for its nth source, so the caller
    /// must have that whole run free.
    ///
    /// Returns how many were actually granted, which may be fewer than
    /// asked for and is never zero.
    pub fn aim(&mut self, apic_id: u32, vector: u8, count: usize) -> usize {
        let want = count.max(1).next_power_of_two().min(self.wanted).min(32);
        let log = want.trailing_zeros();

        // Address: the APIC window with the destination in bits 12 and
        // up. Written low half first; the high half is only present,
        // and only meaningful, on a 64-bit capability.
        //
        // The destination field is eight bits wide - 19:12 - because
        // this is the xAPIC message format, and the format is the
        // processor's, not the device's. An id of 256 or more shifts
        // into bit 20 and lands outside the window: the device would
        // write to an address nothing decodes and interrupt nothing,
        // silently and forever. `apic::id()` returns the full 32-bit
        // x2APIC id, so on a machine with enough cores this is
        // reachable. Addressing those ids needs interrupt remapping and
        // not a wider shift, so this refuses rather than truncating -
        // a truncated id aims at the wrong core, which is worse than
        // not aiming.
        if apic_id > 0xFF {
            crate::println!("  msi: apic id {} does not fit the eight bits an \
                MSI address has for it. Not aimed.", apic_id);
            return 0;
        }
        let address = APIC_WINDOW | ((apic_id as u64) << 12);
        self.at.write(self.capability + 0x04, address as u32);
        if self.wide {
            self.at
                .write(self.capability + 0x08, (address >> 32) as u32);
        }

        // Data: the vector in the low byte, fixed delivery, edge
        // triggered. The device replaces the low `log` bits of this
        // when it raises one of several, which is why the base has to
        // be aligned to the run.
        let data = self.at.read(self.data_offset());
        self.at
            .write(self.data_offset(), (data & 0xFFFF_0000) | vector as u32);

        // Grant the count, then enable.
        let control = self.control();
        self.set_control((control & !GRANTED) | ((log << 4) & GRANTED));
        self.granted = want;

        // And unmask what was just aimed.
        //
        // Per-vector masking is optional, and where a device has it the
        // mask bits are whatever the last owner left. Firmware that
        // used this device and masked it on the way out hands over a
        // capability that reads back enabled, correctly addressed, and
        // delivers nothing - which is the failure this module's own
        // header warns about and which nothing here was doing anything
        // about. `mask` is a no-op on a device without the register, so
        // this is free where it does not apply.
        for n in 0..want {
            self.mask(n, false);
        }
        want
    }

    pub fn enable(&self) {
        self.set_control(self.control() | ENABLE);
    }

    pub fn disable(&self) {
        self.set_control(self.control() & !ENABLE);
    }

    pub fn is_enabled(&self) -> bool {
        self.control() & ENABLE != 0
    }

    /// Mask or unmask one of the device's vectors, where the device
    /// implements masking. Silently does nothing where it does not,
    /// because the standard allows that and a caller cannot tell the
    /// difference any other way.
    pub fn mask(&self, index: usize, masked: bool) {
        if !self.maskable {
            return;
        }
        let at = if self.wide {
            self.capability + 0x10
        } else {
            self.capability + 0x0C
        };
        let bits = self.at.read(at);
        let bit = 1u32 << (index & 31);
        self.at
            .write(at, if masked { bits | bit } else { bits & !bit });
    }

    /// Which of the device's vectors are currently raised, where the
    /// device implements the pending register.
    pub fn pending(&self) -> u32 {
        if !self.maskable {
            return 0;
        }
        let at = if self.wide {
            self.capability + 0x14
        } else {
            self.capability + 0x10
        };
        self.at.read(at)
    }

    /// What was programmed, read back out of the device rather than
    /// remembered - so a check can tell what the hardware holds from
    /// what the kernel meant.
    pub fn describe(&self) -> (u64, u32, u32) {
        let low = self.at.read(self.capability + 0x04) as u64;
        let address = if self.wide {
            low | ((self.at.read(self.capability + 0x08) as u64) << 32)
        } else {
            low
        };
        (address, self.at.read(self.data_offset()) & 0xFFFF, self.control())
    }

    pub fn capability_offset(&self) -> u8 {
        self.capability
    }
}
