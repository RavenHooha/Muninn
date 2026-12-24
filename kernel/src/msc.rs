//! USB mass storage, so results land on the stick they came from.
//!
//! The machine this is built for boots from a USB stick and has no
//! serial port. Everything the kernel measures has been read off the
//! screen with a phone camera, which works and does not scale, and the
//! obvious fix — write it to disk — pointed at the internal SSD, where
//! the only block address known to be past the filesystem is also where
//! the GPT keeps its backup. The right disk to write to is the one we
//! booted from, and this is what it takes to reach it.
//!
//! Bulk-Only Transport is a thin wrapper around SCSI, and a deliberately
//! dumb one. Three phases: a 31-byte command block out, data in either
//! direction, a 13-byte status block back. The device will not look at
//! the next command until the status of the last one has been collected,
//! so a driver that gives up halfway leaves the endpoint wedged rather
//! than merely having failed.

use x86_64::structures::paging::{FrameAllocator, Mapper, Size4KiB};
use x86_64::VirtAddr;

use crate::usb::Interface;
use crate::xhci::{Device, Xhci};

const CBW_SIGNATURE: u32 = 0x4342_5355; // "USBC"
const CSW_SIGNATURE: u32 = 0x5342_5355; // "USBS"

const SCSI_TEST_UNIT_READY: u8 = 0x00;
const SCSI_REQUEST_SENSE: u8 = 0x03;
const SCSI_INQUIRY: u8 = 0x12;
const SCSI_READ_CAPACITY_10: u8 = 0x25;
const SCSI_READ_10: u8 = 0x28;
const SCSI_WRITE_10: u8 = 0x2A;
/// Puts whatever the device holds in its write cache onto the medium.
const SCSI_SYNCHRONIZE_CACHE_10: u8 = 0x35;
/// The sense key a device answers a command it does not have with.
const SENSE_ILLEGAL_REQUEST: u8 = 0x05;

/// A disk on the USB bus.
pub struct Storage {
    pub dev: Device,
    in_dci: u8,
    out_dci: u8,
    /// Command and status blocks. Small, and never shared with the data
    /// buffer so a failed transfer cannot be mistaken for a status.
    cmd: VirtAddr,
    cmd_phys: u64,
    /// The data buffer for a transfer: 64 KiB from one contiguous frame,
    /// or one page when no such frame is left. It was always one page -
    /// eight sectors a command - and reading the 38 MB of GPU firmware
    /// off the stick took most of forty seconds.
    data: VirtAddr,
    data_phys: u64,
    data_len: u32,
    tag: u32,
    pub blocks: u64,
    pub block_size: u32,
    pub vendor: [u8; 8],
    pub product: [u8; 16],
    /// Whether the device has said it has no SYNCHRONIZE CACHE, so it is
    /// not asked again on every flush.
    no_sync: bool,
}

impl Storage {
    pub fn attach(
        c: &mut Xhci,
        mut dev: Device,
        iface: Interface,
        mapper: &mut impl Mapper<Size4KiB>,
        frames: &mut (impl FrameAllocator<Size4KiB> + ?Sized),
    ) -> Option<Self> {
        // Endpoint type 2 is bulk; the IN flavour is derived from the
        // address. Both directions, or there is no conversation.
        let packet = iface.bulk_packet.max(64);
        let out_dci =
            c.configure_endpoint(&mut dev, iface.bulk_out, 2, packet, 0, mapper, frames)?;
        let in_dci =
            c.configure_endpoint(&mut dev, iface.bulk_in, 2, packet, 0, mapper, frames)?;

        let (cmd, cmd_phys) = c.alloc_page(mapper, frames)?;
        // A 2 MiB frame is aligned to 2 MiB, so its first 64 KiB never
        // crosses the 64 KiB boundary one transfer descriptor may not.
        let (data, data_phys, data_len) = match crate::memory::huge_frame() {
            Some(phys) => (crate::memory::phys_offset() + phys, phys, 64 * 1024),
            None => {
                let (d, p) = c.alloc_page(mapper, frames)?;
                (d, p, 4096)
            }
        };

        let mut s = Storage {
            dev,
            in_dci,
            out_dci,
            cmd,
            cmd_phys,
            data,
            data_phys,
            data_len,
            tag: 1,
            blocks: 0,
            block_size: 0,
            vendor: [b' '; 8],
            product: [b' '; 16],
            no_sync: false,
        };

        // Which logical unit. A stick has one; a card reader has four
        // and three of them are empty. Not asking means assuming, and
        // the request is one control transfer.
        let mut _luns = 0u8;
        c.control(&mut s.dev, [0xA1, 0xFE, 0, 0, iface.number, 0, 1, 0], 1);

        // A device that just arrived answers the first command with "not
        // ready" and means it. Asking repeatedly is how the spec says to
        // wait, because there is no other signal.
        let mut ready = false;
        for _ in 0..20 {
            if s.test_unit_ready(c) {
                ready = true;
                break;
            }
            s.request_sense(c);
        }
        if !ready {
            return None;
        }

        s.inquiry(c)?;
        s.read_capacity(c)?;
        Some(s)
    }

    /// One Bulk-Only Transport exchange.
    ///
    /// `length` is how much data to move and `into` which way. The status
    /// block is always collected, even after the data phase fails: the
    /// device will not accept another command until it has been, so
    /// skipping it trades one failed read for a dead endpoint.
    fn transact(
        &mut self,
        c: &mut Xhci,
        command: &[u8],
        length: u32,
        into: bool,
    ) -> Option<u32> {
        let tag = self.tag;
        self.tag = self.tag.wrapping_add(1);

        unsafe {
            let p = self.cmd.as_mut_ptr::<u8>();
            core::ptr::write_bytes(p, 0, 31);
            core::ptr::write_volatile(p as *mut u32, CBW_SIGNATURE.to_le());
            core::ptr::write_volatile(p.add(4) as *mut u32, tag);
            core::ptr::write_volatile(p.add(8) as *mut u32, length);
            core::ptr::write_volatile(p.add(12), if into { 0x80 } else { 0x00 });
            core::ptr::write_volatile(p.add(13), 0); // LUN 0
            core::ptr::write_volatile(p.add(14), command.len().min(16) as u8);
            core::ptr::copy_nonoverlapping(command.as_ptr(), p.add(15), command.len().min(16));
        }

        if c.bulk(&mut self.dev, self.out_dci, self.cmd_phys, 31)? != 31 {
            return None;
        }

        let mut moved = 0u32;
        if length > 0 {
            let dci = if into { self.in_dci } else { self.out_dci };
            match c.bulk(&mut self.dev, dci, self.data_phys, length) {
                Some(n) => moved = n,
                None => {
                    // The endpoint halted. Clear it, then still go and
                    // collect the status.
                    c.reset_endpoint(&mut self.dev, dci);
                }
            }
        }

        // Status, into the second half of the command page so a stale
        // command cannot be read back as a status.
        let status_phys = self.cmd_phys + 64;
        unsafe { core::ptr::write_bytes((self.cmd.as_u64() + 64) as *mut u8, 0, 13) };
        if c.bulk(&mut self.dev, self.in_dci, status_phys, 13).is_none() {
            c.reset_endpoint(&mut self.dev, self.in_dci);
            c.bulk(&mut self.dev, self.in_dci, status_phys, 13)?;
        }

        let (signature, got_tag, status) = unsafe {
            let p = (self.cmd.as_u64() + 64) as *const u8;
            (
                u32::from_le(core::ptr::read_volatile(p as *const u32)),
                core::ptr::read_volatile(p.add(4) as *const u32),
                core::ptr::read_volatile(p.add(12)),
            )
        };
        // A status block for a different command is worse than none: it
        // reports success for work that was never done.
        if signature != CSW_SIGNATURE || got_tag != tag || status != 0 {
            return None;
        }
        Some(moved)
    }

    fn test_unit_ready(&mut self, c: &mut Xhci) -> bool {
        let cmd = [SCSI_TEST_UNIT_READY, 0, 0, 0, 0, 0];
        self.transact(c, &cmd, 0, true).is_some()
    }

    /// Ask why the last command failed. The answer is discarded — asking
    /// is the point, because a device will not move on until its pending
    /// sense data has been read.
    fn request_sense(&mut self, c: &mut Xhci) {
        let cmd = [SCSI_REQUEST_SENSE, 0, 0, 0, 18, 0];
        let _ = self.transact(c, &cmd, 18, true);
    }

    fn inquiry(&mut self, c: &mut Xhci) -> Option<()> {
        let cmd = [SCSI_INQUIRY, 0, 0, 0, 36, 0];
        let n = self.transact(c, &cmd, 36, true)?;
        if n < 36 {
            return None;
        }
        unsafe {
            let p = self.data.as_ptr::<u8>();
            core::ptr::copy_nonoverlapping(p.add(8), self.vendor.as_mut_ptr(), 8);
            core::ptr::copy_nonoverlapping(p.add(16), self.product.as_mut_ptr(), 16);
        }
        Some(())
    }

    fn read_capacity(&mut self, c: &mut Xhci) -> Option<()> {
        let cmd = [SCSI_READ_CAPACITY_10, 0, 0, 0, 0, 0, 0, 0, 0, 0];
        let n = self.transact(c, &cmd, 8, true)?;
        if n < 8 {
            return None;
        }
        // SCSI is big-endian, and reports the *last* block rather than
        // the count. Off by one here is one sector of someone's data.
        let (last, size) = unsafe {
            let p = self.data.as_ptr::<u8>();
            let rd = |o: usize| {
                u32::from_be_bytes([
                    core::ptr::read_volatile(p.add(o)),
                    core::ptr::read_volatile(p.add(o + 1)),
                    core::ptr::read_volatile(p.add(o + 2)),
                    core::ptr::read_volatile(p.add(o + 3)),
                ])
            };
            (rd(0), rd(4))
        };
        if size == 0 || size > 4096 {
            return None;
        }
        self.blocks = last as u64 + 1;
        self.block_size = size;
        Some(())
    }

    fn rw10(&mut self, c: &mut Xhci, lba: u64, count: u16, write: bool) -> bool {
        if lba > u32::MAX as u64 {
            return false;
        }
        let l = (lba as u32).to_be_bytes();
        let n = count.to_be_bytes();
        let cmd = [
            if write { SCSI_WRITE_10 } else { SCSI_READ_10 },
            0,
            l[0], l[1], l[2], l[3],
            0,
            n[0], n[1],
            0,
        ];
        let bytes = count as u32 * self.block_size;
        match self.transact(c, &cmd, bytes, !write) {
            Some(moved) => moved == bytes,
            None => false,
        }
    }

    /// The sense key of the last command that failed - asking is also
    /// what lets the device move on - or None if it would not say.
    fn sense_key(&mut self, c: &mut Xhci) -> Option<u8> {
        let cmd = [SCSI_REQUEST_SENSE, 0, 0, 0, 18, 0];
        let n = self.transact(c, &cmd, 18, true)?;
        if n < 3 {
            return None;
        }
        Some(unsafe { core::ptr::read_volatile(self.data.as_ptr::<u8>().add(2)) } & 0x0F)
    }

    /// Tells the device to put everything written so far on the medium,
    /// all of it (block zero, count zero, is the whole device).
    ///
    /// A device that answers "illegal request" has no such command, and
    /// in SCSI terms that means no volatile cache to lose: many sticks
    /// write straight through, and refusing the command is how they say
    /// so. That is taken as done, once, and said in the log. Any other
    /// failure is a flush that did not happen and is reported as one.
    pub fn synchronize(&mut self, c: &mut Xhci) -> bool {
        if self.no_sync {
            return true;
        }
        let cmd = [SCSI_SYNCHRONIZE_CACHE_10, 0, 0, 0, 0, 0, 0, 0, 0, 0];
        if self.transact(c, &cmd, 0, true).is_some() {
            return true;
        }
        if self.sense_key(c) == Some(SENSE_ILLEGAL_REQUEST) {
            self.no_sync = true;
            crate::serial_println!("  usb disk {}: no SYNCHRONIZE CACHE - it writes through, nothing to flush",
                                   self.name());
            return true;
        }
        false
    }

    /// How many blocks fit in the data page.
    pub fn per_transfer(&self) -> u16 {
        (self.data_len / self.block_size.max(512)) as u16
    }

    pub fn read_blocks(&mut self, c: &mut Xhci, lba: u64, count: u16) -> Option<&[u8]> {
        if count == 0 || count > self.per_transfer() {
            return None;
        }
        if !self.rw10(c, lba, count, false) {
            return None;
        }
        let len = count as usize * self.block_size as usize;
        Some(unsafe { core::slice::from_raw_parts(self.data.as_ptr::<u8>(), len) })
    }

    pub fn write_blocks(&mut self, c: &mut Xhci, lba: u64, from: &[u8]) -> bool {
        let bs = self.block_size.max(512) as usize;
        if from.is_empty() || from.len() % bs != 0 {
            return false;
        }
        let count = (from.len() / bs) as u16;
        if count > self.per_transfer() {
            return false;
        }
        unsafe {
            core::ptr::copy_nonoverlapping(
                from.as_ptr(),
                self.data.as_mut_ptr::<u8>(),
                from.len(),
            );
        }
        self.rw10(c, lba, count, true)
    }

    pub fn name(&self) -> alloc::string::String {
        let mut s = alloc::string::String::new();
        for b in self.vendor.iter().chain(self.product.iter()) {
            if (0x20..0x7F).contains(b) {
                s.push(*b as char);
            }
        }
        alloc::string::String::from(s.trim())
    }
}

/// The filesystem's view of a USB disk.
///
/// `Blocks` wants to read and write one sector at a time; the transport
/// moves whole transfers. The controller and the disk are borrowed
/// together here because every transfer needs both, and the borrow
/// checker is right that they cannot be held separately.
pub struct UsbDisk<'a> {
    pub c: &'a mut Xhci,
    pub s: &'a mut Storage,
}

impl crate::fat::Blocks for UsbDisk<'_> {
    fn read(&mut self, lba: u64, into: &mut [u8]) -> bool {
        let bs = self.s.block_size.max(512) as usize;
        let want = into.len().min(bs);
        match self.s.read_blocks(self.c, lba, 1) {
            Some(d) if d.len() >= want => {
                into[..want].copy_from_slice(&d[..want]);
                true
            }
            _ => false,
        }
    }

    fn write(&mut self, lba: u64, from: &[u8]) -> bool {
        let bs = self.s.block_size.max(512) as usize;
        if from.len() < bs {
            // Read-modify-write: the caller has a sector's worth of
            // meaning in fewer bytes than the disk moves at a time.
            let Some(d) = self.s.read_blocks(self.c, lba, 1) else { return false };
            let mut page = [0u8; 4096];
            page[..bs].copy_from_slice(&d[..bs]);
            page[..from.len()].copy_from_slice(from);
            return self.s.write_blocks(self.c, lba, &page[..bs]);
        }
        self.s.write_blocks(self.c, lba, &from[..bs])
    }

    fn block_size(&self) -> u32 {
        self.s.block_size.max(512)
    }

    /// As many blocks as the transfer buffer holds, per command. It was
    /// a command per block, by way of the trait's default - sixteen
    /// commands for each 8 KiB a program wrote.
    fn write_many(&mut self, lba: u64, from: &[u8]) -> bool {
        let bs = self.s.block_size.max(512) as usize;
        if from.len() % bs != 0 {
            // Not whole blocks of this device: a block at a time, each
            // read, changed and written by `write`.
            for (i, chunk) in from.chunks(512).enumerate() {
                if !self.write(lba + i as u64, chunk) {
                    return false;
                }
            }
            return true;
        }
        let per = self.s.per_transfer().max(1) as usize * bs;
        let mut lba = lba;
        for chunk in from.chunks(per) {
            if !self.s.write_blocks(self.c, lba, chunk) {
                return false;
            }
            lba += (chunk.len() / bs) as u64;
        }
        true
    }

    /// The device's write cache, onto the medium.
    fn flush(&mut self) -> bool {
        self.s.synchronize(self.c)
    }

    /// As many blocks as the transfer buffer holds, per command.
    fn read_many(&mut self, lba: u64, into: &mut [u8]) -> bool {
        let bs = self.s.block_size.max(512) as usize;
        let per = self.s.per_transfer().max(1) as usize;
        let mut at = 0usize;
        let mut lba = lba;
        while at < into.len() {
            let blocks = (into.len() - at).div_ceil(bs).min(per);
            let Some(d) = self.s.read_blocks(self.c, lba, blocks as u16) else {
                return false;
            };
            let n = (blocks * bs).min(into.len() - at);
            into[at..at + n].copy_from_slice(&d[..n]);
            at += blocks * bs;
            lba += blocks as u64;
        }
        true
    }
}
