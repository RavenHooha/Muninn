//! The Intel 82540EM, which is the network card the emulator provides.
//!
//! There are two cards to drive. This project's real target is a laptop
//! with a Realtek 8125, and that one can only be tested by rebooting the
//! machine - which is a reboot per question. The emulator has an Intel
//! card, so the protocols above the driver can be written and checked on
//! every run, and the Realtek driver has only to be the same shape.
//!
//! That is the whole reason for a `Nic` trait with two implementations:
//! not because two cards are interesting, but because a stack that can
//! only be tested by rebooting is a stack that will not get written.

use x86_64::structures::paging::{
    FrameAllocator, Mapper, Page, PageTableFlags, PhysFrame, Size4KiB,
};
use x86_64::{PhysAddr, VirtAddr};

/// Where this card's registers are mapped. Clear of the disk's window.
const REGS: u64 = 0x_7777_0000_0000 + 0x6_0000;

// Registers, by their names in the datasheet.
const CTRL: u64 = 0x0000;
const STATUS: u64 = 0x0008;
const EERD: u64 = 0x0014;
const ICR: u64 = 0x00C0;
const IMC: u64 = 0x00D8;
const RCTL: u64 = 0x0100;
const TCTL: u64 = 0x0400;
const RDBAL: u64 = 0x2800;
const RDBAH: u64 = 0x2804;
const RDLEN: u64 = 0x2808;
const RDH: u64 = 0x2810;
const RDT: u64 = 0x2818;
const TDBAL: u64 = 0x3800;
const TDBAH: u64 = 0x3804;
const TDLEN: u64 = 0x3808;
const TDH: u64 = 0x3810;
const TDT: u64 = 0x3818;
const RAL: u64 = 0x5400;
const RAH: u64 = 0x5404;
const MTA: u64 = 0x5200;

const CTRL_RST: u32 = 1 << 26;
const CTRL_ASDE: u32 = 1 << 5;
const CTRL_SLU: u32 = 1 << 6;

const STATUS_LU: u32 = 1 << 1;

/// Receive: enabled, broadcast accepted, 2048-byte buffers, and the
/// Ethernet checksum stripped so what arrives is just the frame.
const RCTL_EN: u32 = 1 << 1;
const RCTL_BAM: u32 = 1 << 15;
const RCTL_SECRC: u32 = 1 << 26;

const TCTL_EN: u32 = 1 << 1;
const TCTL_PSP: u32 = 1 << 3;

/// Transmit descriptor command bits: this is the end of a packet, insert
/// the frame checksum, and report when it has gone.
const TX_EOP: u8 = 1 << 0;
const TX_IFCS: u8 = 1 << 1;
const TX_RS: u8 = 1 << 3;
const TX_DONE: u8 = 1 << 0;

const RX_DONE: u8 = 1 << 0;

/// How many of each. Sixteen is enough to not drop a burst of replies
/// and small enough that the rings and their buffers are a handful of
/// pages.
const RING: usize = 16;
const BUFFER: usize = 2048;

#[repr(C)]
#[derive(Clone, Copy)]
struct RxDesc {
    address: u64,
    length: u16,
    checksum: u16,
    status: u8,
    errors: u8,
    special: u16,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct TxDesc {
    address: u64,
    length: u16,
    checksum_offset: u8,
    command: u8,
    status: u8,
    checksum_start: u8,
    special: u16,
}

pub struct E1000 {
    regs: VirtAddr,
    mac: [u8; 6],
    rx: *mut RxDesc,
    tx: *mut TxDesc,
    /// Where each ring's buffers are, so a frame can be read or written.
    rx_buffers: [(VirtAddr, u64); RING],
    tx_buffers: [(VirtAddr, u64); RING],
    rx_at: usize,
    tx_at: usize,
}

// The card is reached from one place at a time, behind a lock.
unsafe impl Send for E1000 {}

impl E1000 {
    fn read(&self, at: u64) -> u32 {
        unsafe { ((self.regs.as_u64() + at) as *const u32).read_volatile() }
    }

    fn write(&self, at: u64, value: u32) {
        unsafe { ((self.regs.as_u64() + at) as *mut u32).write_volatile(value) }
    }

    /// Brings the card up: reset, read its address, hang the rings off
    /// it, and turn receive and transmit on.
    ///
    /// # Safety
    /// `bar0` is this device's memory window and nothing else is using
    /// the scratch pages below.
    pub unsafe fn new(
        bar0: u64,
        at: crate::pci::Address,
        mapper: &mut impl Mapper<Size4KiB>,
        frames: &mut (impl FrameAllocator<Size4KiB> + ?Sized),
    ) -> Option<Self> {
        // Bus mastering, or the card cannot reach the rings at all - it
        // would be told where they are and not be allowed to look.
        at.write(0x04, at.read(0x04) | 0x06);

        // Uncached: these are registers, and a cached read of a status
        // bit never changes.
        for i in 0..32u64 {
            let page: Page<Size4KiB> =
                Page::containing_address(VirtAddr::new(REGS + i * 4096));
            let f: PhysFrame<Size4KiB> =
                PhysFrame::containing_address(PhysAddr::new(bar0 + i * 4096));
            let mapped = unsafe {
                mapper.map_to(
                    page,
                    f,
                    PageTableFlags::PRESENT
                        | PageTableFlags::WRITABLE
                        | PageTableFlags::NO_CACHE
                        | PageTableFlags::WRITE_THROUGH,
                    frames,
                )
            };
            match mapped {
                Ok(flush) => flush.flush(),
                Err(e) => {
                    crate::serial_println!(
                        "  the card's registers would not map at page {}: {:?}", i, e);
                    return None;
                }
            }
        }

        let Some((rx_page, rx_phys)) = crate::nvme::Nvme::scratch_frame(mapper, frames, 32)
        else {
            crate::serial_println!("  no page for the receive ring");
            return None;
        };
        let Some((tx_page, tx_phys)) = crate::nvme::Nvme::scratch_frame(mapper, frames, 33)
        else {
            crate::serial_println!("  no page for the transmit ring");
            return None;
        };
        let mut rx_buffers = [(VirtAddr::new(0), 0u64); RING];
        let mut tx_buffers = [(VirtAddr::new(0), 0u64); RING];
        // Two 2048-byte buffers to a page, which is why there are half as
        // many pages as descriptors.
        // Two 2048-byte buffers to a page, so a page is asked for once
        // and split - asking twice for the same one fails, because the
        // second request finds it already mapped.
        for pair in 0..RING / 2 {
            let Some((page, phys)) =
                crate::nvme::Nvme::scratch_frame(mapper, frames, 34 + pair as u64)
            else {
                crate::serial_println!("  no page for receive buffers {} and {}",
                                       pair * 2, pair * 2 + 1);
                return None;
            };
            rx_buffers[pair * 2] = (page, phys);
            rx_buffers[pair * 2 + 1] = (page + BUFFER as u64, phys + BUFFER as u64);
        }
        for pair in 0..RING / 2 {
            let Some((page, phys)) =
                crate::nvme::Nvme::scratch_frame(mapper, frames, 42 + pair as u64)
            else {
                crate::serial_println!("  no page for transmit buffers {} and {}",
                                       pair * 2, pair * 2 + 1);
                return None;
            };
            tx_buffers[pair * 2] = (page, phys);
            tx_buffers[pair * 2 + 1] = (page + BUFFER as u64, phys + BUFFER as u64);
        }

        let mut card = E1000 {
            regs: VirtAddr::new(REGS),
            mac: [0; 6],
            rx: rx_page.as_mut_ptr(),
            tx: tx_page.as_mut_ptr(),
            rx_buffers,
            tx_buffers,
            rx_at: 0,
            tx_at: 0,
        };

        // Reset, then wait for it to finish. The card clears the bit
        // itself; reading it back is the only way to know.
        card.write(CTRL, card.read(CTRL) | CTRL_RST);
        for _ in 0..1000 {
            if card.read(CTRL) & CTRL_RST == 0 {
                break;
            }
            crate::time::spin_ms(1);
        }
        // Every interrupt masked off. This card is polled - there is no
        // handler for it and an unexpected interrupt is worse than none.
        card.write(IMC, 0xFFFF_FFFF);
        let _ = card.read(ICR);

        let Some(mac) = card.address() else {
            crate::serial_println!("  the card would not say what its address is");
            return None;
        };
        card.mac = mac;

        // The multicast table, which comes up undefined and would
        // otherwise accept whatever it happened to contain.
        for i in 0..128u64 {
            card.write(MTA + i * 4, 0);
        }

        unsafe {
            for i in 0..RING {
                card.rx.add(i).write_volatile(RxDesc {
                    address: rx_buffers[i].1,
                    length: 0,
                    checksum: 0,
                    status: 0,
                    errors: 0,
                    special: 0,
                });
                card.tx.add(i).write_volatile(TxDesc {
                    address: tx_buffers[i].1,
                    length: 0,
                    checksum_offset: 0,
                    command: 0,
                    status: TX_DONE,
                    checksum_start: 0,
                    special: 0,
                });
            }
        }

        card.write(RDBAL, rx_phys as u32);
        card.write(RDBAH, (rx_phys >> 32) as u32);
        card.write(RDLEN, (RING * 16) as u32);
        card.write(RDH, 0);
        // The tail is the last descriptor the card may use, so it points
        // one short of the head: a full ring with nothing for us to read.
        card.write(RDT, (RING - 1) as u32);
        card.write(RCTL, RCTL_EN | RCTL_BAM | RCTL_SECRC);

        card.write(TDBAL, tx_phys as u32);
        card.write(TDBAH, (tx_phys >> 32) as u32);
        card.write(TDLEN, (RING * 16) as u32);
        card.write(TDH, 0);
        card.write(TDT, 0);
        card.write(TCTL, TCTL_EN | TCTL_PSP | (0x0F << 4) | (0x40 << 12));

        // Ask for a link, and let the card work out the speed.
        card.write(CTRL, card.read(CTRL) | CTRL_SLU | CTRL_ASDE);

        Some(card)
    }

    /// The card's own address, out of its EEPROM.
    ///
    /// Read a word at a time through a register rather than from memory:
    /// the EEPROM is a serial part and this is the only way to it. The
    /// receive-address registers would be easier and are not filled in
    /// on every card, which is the sort of difference that works on one
    /// machine and not the next.
    fn address(&self) -> Option<[u8; 6]> {
        let mut mac = [0u8; 6];
        for word in 0..3usize {
            self.write(EERD, ((word as u32) << 8) | 1);
            let mut got = 0u32;
            for _ in 0..1000 {
                let v = self.read(EERD);
                if v & (1 << 4) != 0 {
                    got = v;
                    break;
                }
                crate::time::spin_ms(1);
            }
            if got == 0 {
                // No EEPROM answered. Fall back to the address registers,
                // which is where a card that was set up by firmware put
                // it.
                let low = self.read(RAL);
                let high = self.read(RAH);
                if low == 0 && high & 0xFFFF == 0 {
                    return None;
                }
                mac[0..4].copy_from_slice(&low.to_le_bytes());
                mac[4..6].copy_from_slice(&(high as u16).to_le_bytes());
                return Some(mac);
            }
            let value = (got >> 16) as u16;
            mac[word * 2] = value as u8;
            mac[word * 2 + 1] = (value >> 8) as u8;
        }
        Some(mac)
    }
}

impl crate::net::Nic for E1000 {
    fn mac(&self) -> [u8; 6] {
        self.mac
    }

    fn link_up(&self) -> bool {
        self.read(STATUS) & STATUS_LU != 0
    }

    fn send(&mut self, frame: &[u8]) -> bool {
        if frame.is_empty() || frame.len() > BUFFER {
            return false;
        }
        let slot = self.tx_at;
        // The card sets DONE when it has sent what was there before.
        // Waiting for it is what makes a ring of sixteen usable rather
        // than one descriptor used sixteen times.
        let mut waited = 0;
        while unsafe { self.tx.add(slot).read_volatile().status } & TX_DONE == 0 {
            waited += 1;
            if waited > 1000 {
                return false;
            }
            crate::time::spin_ms(1);
        }
        unsafe {
            core::ptr::copy_nonoverlapping(
                frame.as_ptr(),
                self.tx_buffers[slot].0.as_mut_ptr::<u8>(),
                frame.len(),
            );
            self.tx.add(slot).write_volatile(TxDesc {
                address: self.tx_buffers[slot].1,
                length: frame.len() as u16,
                checksum_offset: 0,
                command: TX_EOP | TX_IFCS | TX_RS,
                status: 0,
                checksum_start: 0,
                special: 0,
            });
        }
        self.tx_at = (slot + 1) % RING;
        self.write(TDT, self.tx_at as u32);
        true
    }

    fn poll(&mut self, into: &mut [u8]) -> Option<usize> {
        let slot = self.rx_at;
        let desc = unsafe { self.rx.add(slot).read_volatile() };
        if desc.status & RX_DONE == 0 {
            return None;
        }
        let length = (desc.length as usize).min(into.len()).min(BUFFER);
        unsafe {
            core::ptr::copy_nonoverlapping(
                self.rx_buffers[slot].0.as_ptr::<u8>(),
                into.as_mut_ptr(),
                length,
            );
            self.rx.add(slot).write_volatile(RxDesc {
                address: self.rx_buffers[slot].1,
                length: 0,
                checksum: 0,
                status: 0,
                errors: 0,
                special: 0,
            });
        }
        self.rx_at = (slot + 1) % RING;
        // Handing the descriptor back is what lets the card fill it
        // again. A ring whose tail never moves receives sixteen frames
        // and then goes quiet, which looks like the network stopping.
        self.write(RDT, slot as u32);
        Some(length)
    }
}
