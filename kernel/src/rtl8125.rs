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

const RING: usize = 16;
const BUFFER: usize = 2048;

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
    rx_buffers: [(VirtAddr, u64); RING],
    tx_buffers: [(VirtAddr, u64); RING],
    rx_at: usize,
    tx_at: usize,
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

        let Some((rx_page, rx_phys)) = crate::nvme::Nvme::scratch_frame(mapper, frames, 64)
        else {
            crate::serial_println!("  no page for the Realtek's receive ring");
            return None;
        };
        let Some((tx_page, tx_phys)) = crate::nvme::Nvme::scratch_frame(mapper, frames, 65)
        else {
            crate::serial_println!("  no page for the Realtek's transmit ring");
            return None;
        };
        let mut rx_buffers = [(VirtAddr::new(0), 0u64); RING];
        let mut tx_buffers = [(VirtAddr::new(0), 0u64); RING];
        for pair in 0..RING / 2 {
            let Some((page, phys)) =
                crate::nvme::Nvme::scratch_frame(mapper, frames, 66 + pair as u64)
            else {
                crate::serial_println!("  no page for the Realtek's receive buffers");
                return None;
            };
            rx_buffers[pair * 2] = (page, phys);
            rx_buffers[pair * 2 + 1] = (page + BUFFER as u64, phys + BUFFER as u64);
        }
        for pair in 0..RING / 2 {
            let Some((page, phys)) =
                crate::nvme::Nvme::scratch_frame(mapper, frames, 74 + pair as u64)
            else {
                crate::serial_println!("  no page for the Realtek's transmit buffers");
                return None;
            };
            tx_buffers[pair * 2] = (page, phys);
            tx_buffers[pair * 2 + 1] = (page + BUFFER as u64, phys + BUFFER as u64);
        }

        let card = Rtl8125 {
            regs: VirtAddr::new(REGS),
            mac: [0; 6],
            rx: rx_page.as_mut_ptr(),
            tx: tx_page.as_mut_ptr(),
            rx_buffers,
            tx_buffers,
            rx_at: 0,
            tx_at: 0,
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

        // Nothing is to interrupt: this card is polled and there is no
        // handler for it.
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

        unsafe {
            for i in 0..RING {
                let last = if i == RING - 1 { EOR } else { 0 };
                card.rx.add(i).write_volatile(Desc {
                    flags: OWN | last | BUFFER as u32,
                    vlan: 0,
                    address: rx_buffers[i].1,
                });
                card.tx.add(i).write_volatile(Desc {
                    flags: last,
                    vlan: 0,
                    address: tx_buffers[i].1,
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
        let mut waited = 0;
        while unsafe { self.tx.add(slot).read_volatile().flags } & OWN != 0 {
            waited += 1;
            if waited > 1000 {
                return false;
            }
            crate::time::spin_ms(1);
        }
        let last = if slot == RING - 1 { EOR } else { 0 };
        unsafe {
            core::ptr::copy_nonoverlapping(
                frame.as_ptr(),
                self.tx_buffers[slot].0.as_mut_ptr::<u8>(),
                frame.len(),
            );
            // The buffer and the length first, the ownership last: the
            // card may look the instant that bit is set, and a
            // descriptor it owns with a length not yet written is a
            // packet of whatever was there before.
            self.tx.add(slot).write_volatile(Desc {
                flags: 0,
                vlan: 0,
                address: self.tx_buffers[slot].1,
            });
            self.tx.add(slot).write_volatile(Desc {
                flags: OWN | FS | LS | last | frame.len() as u32,
                vlan: 0,
                address: self.tx_buffers[slot].1,
            });
        }
        self.tx_at = (slot + 1) % RING;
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

        // Who owns each descriptor. `.` is ours, `C` is the card's.
        let mut rx = alloc::string::String::new();
        let mut tx = alloc::string::String::new();
        for i in 0..RING {
            let r = unsafe { self.rx.add(i).read_volatile() };
            let t = unsafe { self.tx.add(i).read_volatile() };
            rx.push(if r.flags & OWN != 0 { 'C' } else { '.' });
            tx.push(if t.flags & OWN != 0 { 'C' } else { '.' });
        }
        say!("  rx owners {}  (at {})", rx, self.rx_at);
        say!("  tx owners {}  (at {})", tx, self.tx_at);
        let first = unsafe { self.rx.add(0).read_volatile() };
        say!("  rx[0] flags {:#010x} length {}",
                               first.flags, first.flags & 0x3FFF);
        let sent = unsafe { self.tx.add(self.tx_at.wrapping_sub(1) % RING).read_volatile() };
        say!("  last tx flags {:#010x}", sent.flags);
    }

    fn poll(&mut self, into: &mut [u8]) -> Option<usize> {
        // Receive descriptors unavailable (bit 4) and receive FIFO
        // overflow (bit 6) say the ring filled while nobody was taking
        // frames. They are cleared by writing them back, which Linux's
        // driver does on every pass; left set, the laptop's card was
        // found taking nothing at all, every slot waiting and none
        // filled, minutes after the boot's own checks had used it.
        const RX_STALLED: u32 = 0x10 | 0x40;
        let status = self.r32(ISR);
        if status & RX_STALLED != 0 {
            self.w32(ISR, status & RX_STALLED);
        }
        let slot = self.rx_at;
        let desc = unsafe { self.rx.add(slot).read_volatile() };
        if desc.flags & OWN != 0 {
            return None;
        }
        // The length includes the frame checksum, which is not part of
        // what was sent.
        let length = ((desc.flags & 0x3FFF) as usize)
            .saturating_sub(4)
            .min(into.len())
            .min(BUFFER);
        unsafe {
            core::ptr::copy_nonoverlapping(
                self.rx_buffers[slot].0.as_ptr::<u8>(),
                into.as_mut_ptr(),
                length,
            );
            let last = if slot == RING - 1 { EOR } else { 0 };
            self.rx.add(slot).write_volatile(Desc {
                flags: OWN | last | BUFFER as u32,
                vlan: 0,
                address: self.rx_buffers[slot].1,
            });
        }
        self.rx_at = (slot + 1) % RING;
        Some(length)
    }
}
