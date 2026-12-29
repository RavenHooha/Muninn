//! The Realtek RTL8125, which is the laptop's wired card.
//!
//! The one that matters. Everything above the driver was written against
//! the emulator's Intel card because that can be tested on every run;
//! this one costs a reboot per question, so it is written to say as much
//! as possible about what happened in a single boot rather than to be
//! debugged a round-trip at a time.
//!
//! Three things differ from the older Realtek parts this chip is
//! otherwise compatible with, and all three are places a driver written
//! from the 8169's register map goes quietly wrong:
//!
//!  - the interrupt mask and status moved to 0x38 and 0x3C and became
//!    thirty-two bits wide, where the 8169 has sixteen-bit ones at 0x3C
//!    and 0x3E;
//!  - transmit is poked at 0x90 rather than 0x38, which on this chip is
//!    the interrupt mask - so an 8169 driver asks for a transmit by
//!    writing the interrupt mask and then waits for a packet that was
//!    never sent;
//!  - the registers are in the second memory window, not the first,
//!    because the first is a port window kept for compatibility.
//!
//! What is not done here: the PHY. A full driver programs it through
//! this chip's on-chip-programming registers, with a table of values per
//! revision. This one leaves it as the firmware set it up, which is the
//! honest thing to try first and may be why there is a link or may be
//! why there is not - the boot log says which.

use x86_64::structures::paging::{
    FrameAllocator, Mapper, Page, PageTableFlags, PhysFrame, Size4KiB,
};
use x86_64::{PhysAddr, VirtAddr};

use crate::nicring::{self, Slots, BUFFER};

/// This card's window, clear of the disk's and the Intel card's.
const REGS: u64 = 0x_7777_0000_0000 + 0x8_0000;

const IDR0: u64 = 0x00;
const CR: u64 = 0x37;
const IMR: u64 = 0x38;
const ISR: u64 = 0x3C;
const TCR: u64 = 0x40;
const RCR: u64 = 0x44;
const EEPROM_CR: u64 = 0x50;
const PHY_STATUS: u64 = 0x6C;
const TPPOLL: u64 = 0x90;
const RMS: u64 = 0xDA;
const CPCR: u64 = 0xE0;
const RDSAR: u64 = 0xE4;
const TNPDS: u64 = 0x20;
const MTPS: u64 = 0xEC;

const CR_RST: u8 = 0x10;
const CR_RE: u8 = 0x08;
const CR_TE: u8 = 0x04;

/// Accept: broadcast, multicast, and frames addressed to us.
const RCR_AB: u32 = 1 << 3;
const RCR_AM: u32 = 1 << 2;
const RCR_APM: u32 = 1 << 1;

const LINK_OK: u8 = 0x02;

/// Descriptors own themselves until the card is finished with them.
const OWN: u32 = 1 << 31;
/// The last descriptor of the ring wraps to the beginning.
const EOR: u32 = 1 << 30;
/// This descriptor is a whole packet, start and end.
const FS: u32 = 1 << 29;
const LS: u32 = 1 << 28;

/// How many frames may be waiting to be taken, and to go. At a gigabit a
/// thousand of the largest are twelve milliseconds; the sixteen there used
/// to be were a fifth of one, looked at once a millisecond.
const RX: usize = 1024;
const TX: usize = 256;

// What holds interrupts back on this chip. The names and what clearing
// them does are from OpenBSD's rge(4), (c) 2019-2025 Kevin Lo, ISC
// licence; nothing else of it is here.
const INT_CFG0: u64 = 0x34;
const INT_CFG0_HELD_BACK: u8 = 0x01 | 0x02 | 0x04;
const INT_CFG1: u64 = 0x7A;
const TIMERINT: [u64; 4] = [0x58, 0x5C, 0x8C, 0xF4];
const INTMITI: u64 = 0xA00;
const IM: u64 = 0xE2;

/// What to be interrupted for: a frame, a bad one, no descriptor to put
/// one in, the link changing, the card's own memory over, the bus.
const WANTED: u32 = 0x01 | 0x02 | 0x10 | 0x20 | 0x40 | 0x8000;

/// Realtek's descriptor: flags and length in one word, two words of
/// vlan and checksum fields, then the buffer. Sixteen bytes, and the
/// ring has to be aligned to 256 of them.
#[repr(C)]
#[derive(Clone, Copy)]
struct Desc {
    flags: u32,
    vlan: u32,
    address: u64,
}

pub struct Rtl8125 {
    regs: VirtAddr,
    mac: [u8; 6],
    rx: *mut Desc,
    tx: *mut Desc,
    rx_buffers: Slots,
    tx_buffers: Slots,
    rx_at: usize,
    tx_at: usize,
    /// As the Intel card's: nobody waits for a ring that does not empty.
    stuck: bool,
}

unsafe impl Send for Rtl8125 {}

impl Rtl8125 {
    fn r8(&self, at: u64) -> u8 {
        unsafe { ((self.regs.as_u64() + at) as *const u8).read_volatile() }
    }
    fn w8(&self, at: u64, v: u8) {
        unsafe { ((self.regs.as_u64() + at) as *mut u8).write_volatile(v) }
    }
    fn w16(&self, at: u64, v: u16) {
        unsafe { ((self.regs.as_u64() + at) as *mut u16).write_volatile(v) }
    }
    fn r32(&self, at: u64) -> u32 {
        unsafe { ((self.regs.as_u64() + at) as *const u32).read_volatile() }
    }
    fn w32(&self, at: u64, v: u32) {
        unsafe { ((self.regs.as_u64() + at) as *mut u32).write_volatile(v) }
    }
    fn w64(&self, at: u64, v: u64) {
        // High half first, then low. This was the other way round, with
        // a comment confidently explaining why - and the comment was
        // made up. Realtek's own driver writes high then low, which says
        // the card acts on the low write: the other order hands it an
        // address whose top half is still whatever was there, and on a
        // machine with more than four gigabytes that is a ring the card
        // writes to somewhere nobody is reading.
        self.w32(at + 4, (v >> 32) as u32);
        self.w32(at, v as u32);
    }

    /// # Safety
    /// `bar` is this device's memory window.
    pub unsafe fn new(
        bar: u64,
        at: crate::pci::Address,
        mapper: &mut impl Mapper<Size4KiB>,
        frames: &mut (impl FrameAllocator<Size4KiB> + ?Sized),
    ) -> Option<Self> {
        at.write(0x04, at.read(0x04) | 0x06);

        for i in 0..16u64 {
            let page: Page<Size4KiB> =
                Page::containing_address(VirtAddr::new(REGS + i * 4096));
            let f: PhysFrame<Size4KiB> =
                PhysFrame::containing_address(PhysAddr::new(bar + i * 4096));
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
                    crate::serial_println!("  the Realtek's registers would not map: {:?}", e);
                    return None;
                }
            }
        }

        let Some(((rx, rx_phys), (tx, tx_phys))) = nicring::ring(RX, mapper).zip(nicring::ring(TX, mapper))
        else {
            crate::serial_println!("  no memory for the Realtek's rings");
            return None;
        };
        let Some((rx_buffers, tx_buffers)) = Slots::new(RX, mapper).zip(Slots::new(TX, mapper)) else {
            crate::serial_println!("  no memory for the Realtek's buffers");
            return None;
        };

        let card = Rtl8125 {
            regs: VirtAddr::new(REGS),
            mac: [0; 6],
            rx,
            tx,
            rx_buffers,
            tx_buffers,
            rx_at: 0,
            tx_at: 0,
            stuck: false,
        };

        // What it looked like before anything was done to it, because a
        // card that is already wrong at this point is a different problem
        // from one this driver breaks.
        crate::serial_println!("  realtek before reset: cr {:#04x} phy {:#04x} isr {:#010x}",
                               card.r8(CR), card.r8(PHY_STATUS), card.r32(ISR));

        card.w8(CR, CR_RST);
        let mut reset_took = 0;
        for i in 0..1000 {
            if card.r8(CR) & CR_RST == 0 {
                reset_took = i;
                break;
            }
            crate::time::spin_ms(1);
            reset_took = i;
        }
        if card.r8(CR) & CR_RST != 0 {
            crate::serial_println!("  the Realtek did not finish resetting");
            return None;
        }
        crate::serial_println!("  realtek reset in {} ms", reset_took);

        // Nothing is to interrupt until there is somebody to have it
        // (`listen`).
        card.w32(IMR, 0);
        card.w32(ISR, 0xFFFF_FFFF);

        let mut mac = [0u8; 6];
        for (i, b) in mac.iter_mut().enumerate() {
            *b = card.r8(IDR0 + i as u64);
        }
        let mut card = card;
        card.mac = mac;

        // The configuration registers are locked after reset and have to
        // be asked for by name.
        card.w8(EEPROM_CR, 0xC0);

        // And when it does, at once, for the first of them: what comes
        // while that one is being seen to is held back by the mask.
        for at in TIMERINT {
            card.w32(at, 0);
        }
        for i in 0..32 {
            card.w32(INTMITI + i * 4, 0);
        }
        card.w8(INT_CFG0, card.r8(INT_CFG0) & !INT_CFG0_HELD_BACK);
        card.w16(INT_CFG1, 0);
        card.w16(IM, 0);

        unsafe {
            for i in 0..RX {
                card.rx.add(i).write_volatile(Desc {
                    flags: OWN | if i == RX - 1 { EOR } else { 0 } | BUFFER as u32,
                    vlan: 0,
                    address: card.rx_buffers.phys(i),
                });
            }
            for i in 0..TX {
                card.tx.add(i).write_volatile(Desc {
                    flags: if i == TX - 1 { EOR } else { 0 },
                    vlan: 0,
                    address: card.tx_buffers.phys(i),
                });
            }
        }

        // The largest frame to accept, and how much to collect before
        // starting to send. 0x3F is "whole packet", which is what a
        // driver without interrupts wants - there is nothing to overlap
        // the wait with.
        //
        // The laptop reads this back as 0xFFFF rather than what is
        // written, so either it is not here on this chip or it is not
        // writable yet at this point. Left in and reported by `nic`
        // rather than quietly assumed: receive works regardless, because
        // each descriptor carries its own buffer size and the card
        // respects that.
        card.w16(RMS, (BUFFER as u16) - 8);
        card.w8(MTPS, 0x3F);

        // The C+ command register: this chip's rings only work with it
        // on, and the older one it is compatible with would run without.
        card.w16(CPCR, 0x0001);

        card.w64(RDSAR, rx_phys);
        card.w64(TNPDS, tx_phys);

        // What to accept and how big a burst to use. The low bits are a
        // DMA burst size; unlimited, because this card is faster than
        // anything asking it for data here.
        card.w32(RCR, RCR_AB | RCR_AM | RCR_APM | (0x7 << 8) | (0x7 << 13));
        card.w32(TCR, (0x3 << 8) | (0x7 << 24));

        card.w8(CR, CR_RE | CR_TE);
        // Locked again, which is what a driver is supposed to leave them.
        card.w8(EEPROM_CR, 0x00);

        crate::serial_println!("  realtek after setup: cr {:#04x} phy {:#04x} rcr {:#010x}",
                               card.r8(CR), card.r8(PHY_STATUS), card.r32(RCR));

        Some(card)
    }
}

impl crate::net::Nic for Rtl8125 {
    fn mac(&self) -> [u8; 6] {
        self.mac
    }

    fn link_up(&self) -> bool {
        self.r8(PHY_STATUS) & LINK_OK != 0
    }

    fn send(&mut self, frame: &[u8]) -> bool {
        if frame.is_empty() || frame.len() > BUFFER {
            return false;
        }
        let slot = self.tx_at;
        let tx = self.tx;
        if !nicring::room(&mut self.stuck, || unsafe { tx.add(slot).read_volatile().flags } & OWN == 0) {
            return false;
        }
        let last = if slot == TX - 1 { EOR } else { 0 };
        unsafe {
            core::ptr::copy_nonoverlapping(frame.as_ptr(), self.tx_buffers.at(slot), frame.len());
            // The buffer and the length first, the ownership last: the
            // card may look the instant that bit is set, and a
            // descriptor it owns with a length not yet written is a
            // packet of whatever was there before.
            self.tx.add(slot).write_volatile(Desc {
                flags: 0,
                vlan: 0,
                address: self.tx_buffers.phys(slot),
            });
            self.tx.add(slot).write_volatile(Desc {
                flags: OWN | FS | LS | last | frame.len() as u32,
                vlan: 0,
                address: self.tx_buffers.phys(slot),
            });
        }
        self.tx_at = (slot + 1) % TX;
        // Ring the doorbell. Two things differ from the older chip and
        // this had one of them: the register moved to 0x90, which was
        // right, and the write is sixteen bits of bit zero rather than a
        // byte of 0x40. A byte of 0x40 lands in the same place and means
        // nothing to this chip, so every descriptor was queued correctly
        // and never looked at - which is exactly what the laptop showed:
        // the card owning all sixteen transmit descriptors and handing
        // none back, while receive, which needs no doorbell, worked.
        self.w16(TPPOLL, 0x0001);
        true
    }

    /// Everything that distinguishes the three ways this can be broken.
    ///
    /// Whether the card has taken each transmit descriptor back tells
    /// whether it is reading the ring at all. The counters tell whether
    /// what it sent reached the wire. Whether any receive descriptor has
    /// been handed back tells whether anything is arriving. A card with
    /// transmits completing, nothing received, and a link up is a card
    /// talking into a network that is not answering - which is a
    /// different problem from a card that is not talking.
    fn diagnose(&self, quiet: bool) {
        macro_rules! say {
            ($($t:tt)*) => {
                if quiet { crate::log_println!($($t)*) } else { crate::serial_println!($($t)*) }
            };
        }
        say!("  cr {:#04x}  phy {:#04x}  isr {:#010x}  imr {:#010x}",
                               self.r8(CR), self.r8(PHY_STATUS),
                               self.r32(ISR), self.r32(IMR));
        say!("  rcr {:#010x}  tcr {:#010x}  cpcr {:#06x}  rms {}",
                               self.r32(RCR), self.r32(TCR),
                               self.r32(CPCR) as u16, self.r32(RMS) as u16);
        say!("  rx ring at {:#x}, tx ring at {:#x}",
                               self.r32(RDSAR) as u64 | ((self.r32(RDSAR + 4) as u64) << 32),
                               self.r32(TNPDS) as u64 | ((self.r32(TNPDS + 4) as u64) << 32));

        // Who owns each descriptor.
        let owned = |ring: *mut Desc, n: usize| {
            (0..n).filter(|&i| unsafe { ring.add(i).read_volatile() }.flags & OWN != 0).count()
        };
        say!("  rx: the card has {} of {}, and we look at {}", owned(self.rx, RX), RX, self.rx_at);
        say!("  tx: the card has {} of {}, and we are at {}", owned(self.tx, TX), TX, self.tx_at);
        let first = unsafe { self.rx.add(0).read_volatile() };
        say!("  rx[0] flags {:#010x} length {}",
                               first.flags, first.flags & 0x3FFF);
        let sent = unsafe { self.tx.add((self.tx_at + TX - 1) % TX).read_volatile() };
        say!("  last tx flags {:#010x}", sent.flags);
    }

    fn poll(&mut self, into: &mut [u8]) -> Option<usize> {
        let slot = self.rx_at;
        let desc = unsafe { self.rx.add(slot).read_volatile() };
        if desc.flags & OWN != 0 {
            // Receive descriptors unavailable (bit 4) and receive FIFO
            // overflow (bit 6) say the ring filled while nobody was taking
            // frames. They are cleared by writing them back, which Linux's
            // driver does on every pass; left set, the laptop's card was
            // found taking nothing at all, every slot waiting and none
            // filled, minutes after the boot's own checks had used it.
            // Asked once a pass and not once a frame: a read of the card
            // takes longer than taking a frame does.
            const RX_STALLED: u32 = 0x10 | 0x40;
            let status = self.r32(ISR);
            if status & RX_STALLED != 0 {
                self.w32(ISR, status & RX_STALLED);
            }
            return None;
        }
        // The length includes the frame checksum, which is not part of
        // what was sent.
        let length = ((desc.flags & 0x3FFF) as usize)
            .saturating_sub(4)
            .min(into.len())
            .min(BUFFER);
        unsafe {
            core::ptr::copy_nonoverlapping(self.rx_buffers.at(slot), into.as_mut_ptr(), length);
            let last = if slot == RX - 1 { EOR } else { 0 };
            self.rx.add(slot).write_volatile(Desc {
                flags: OWN | last | BUFFER as u32,
                vlan: 0,
                address: self.rx_buffers.phys(slot),
            });
        }
        self.rx_at = (slot + 1) % RX;
        Some(length)
    }

    fn hush(&self) -> Option<(u64, u32)> {
        Some((self.regs.as_u64() + IMR, 0))
    }

    fn listen(&mut self) {
        // What has happened is forgotten by writing it back. Anything
        // between that and the mask interrupts as soon as it may.
        let status = self.r32(ISR);
        self.w32(ISR, status);
        self.w32(IMR, WANTED);
    }
}
