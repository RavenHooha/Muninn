//! Talking to the processor inside the graphics card.
//!
//! ## What this is
//!
//! On Ampere and later, an NVIDIA card carries a RISC-V processor - the
//! GPU System Processor - running signed firmware that does the work a
//! driver used to do: initialisation, power, clocks, engine setup,
//! scheduling. The host side is not a driver in the old sense. It is a
//! client, and it asks.
//!
//! So this is the asking: a command queue, a message queue, and a
//! doorbell. Which is the same shape as `hda.rs`, built this morning
//! for the sound codec - commands out one ring, answers back another,
//! with the device owning one end of each pointer pair. The problem
//! recurs because it is the problem of talking to anything that has
//! its own processor.
//!
//! ## Provenance
//!
//! The structure layouts here are transcribed from NVIDIA's own
//! headers, which carry `SPDX-License-Identifier: MIT` and
//! `Copyright (c) NVIDIA CORPORATION`. MIT permits use in a GPL-3
//! work, so these are a transcription of a specification that we are
//! licensed to read and to use - not a reverse engineering, and not a
//! guess. Where a field's meaning is NVIDIA's comment it is quoted as
//! such.
//!
//! ## What is not here
//!
//! The boot itself. Starting the processor needs NVIDIA's signed
//! firmware - a bootloader, a security binary, and the resource
//! manager image - loaded into a write-protected region of the card's
//! memory in a specific order. None of those blobs are on this machine
//! yet, so writing that sequence would be writing something that
//! cannot be run or checked.
//!
//! What *can* be built and checked without them is the transport: the
//! ring arithmetic, the message framing, and the structure the
//! firmware is handed to tell it where its queues are. That is this
//! file, and the arithmetic is wrong in the quiet way rings always are
//! - a wrap computed one slot early is a message that vanishes, not a
//! message that errors.

/// What the firmware's own headers call a page. Four kilobytes, which
/// is `LIBOS_MEMORY_REGION_RADIX_PAGE_SIZE` in NVIDIA's headers, and
/// is also what the queue header's `entryOff` is set to in practice.
pub const PAGE: u32 = 4096;

/// `msgqTxHeader`, the writing end of a queue. Eight 32-bit fields.
///
/// Field order and comments are NVIDIA's:
///
/// ```text
/// version   queue version
/// size      bytes, page aligned
/// msgSize   entry size, bytes, must be power-of-2, 16 is minimum
/// msgCount  number of entries in queue
/// writePtr  message id of next slot
/// flags     if set it means "i want to swap RX"
/// rxHdrOff  Offset of msgqRxHeader from start of backing store
/// entryOff  Offset of entries from start of backing store
/// ```
pub mod tx {
    pub const VERSION: usize = 0;
    pub const SIZE: usize = 4;
    pub const MSG_SIZE: usize = 8;
    pub const MSG_COUNT: usize = 12;
    pub const WRITE_PTR: usize = 16;
    pub const FLAGS: usize = 20;
    pub const RX_HDR_OFF: usize = 24;
    pub const ENTRY_OFF: usize = 28;
    pub const BYTES: usize = 32;
}

/// Flags in a queue header, from `msgq.h`.
pub mod msgq {
    /// Each side's read pointer lives in the other side's block.
    pub const SWAP_RX: u32 = 1;
}

/// `msgqRxHeader`, the reading end. One field: the id of the last
/// message read.
pub mod rx {
    pub const READ_PTR: usize = 0;
    pub const BYTES: usize = 4;
}

/// `GSP_MSG_QUEUE_ELEMENT` - what one slot of a queue holds.
///
/// The first thirty-two bytes are an authentication tag and an
/// additional-authenticated-data buffer, which exist because these
/// messages can be encrypted when the card is in confidential
/// computing mode. They are present in the layout either way, which is
/// why a slot is 4 KiB and a message's own header does not start at
/// its beginning.
pub mod element {
    pub const AUTH_TAG: usize = 0;
    pub const AAD: usize = 16;
    pub const CHECKSUM: usize = 32;
    pub const SEQ_NUM: usize = 36;
    pub const ELEM_COUNT: usize = 40;
    /// The RPC header is declared aligned to eight, and forty-four is
    /// not a multiple of eight, so it begins at forty-eight.
    pub const RPC: usize = 48;
}

/// `rpc_message_header_v03_00` - the header of a message itself.
///
/// Eight 32-bit fields, the last of which is a union of two names for
/// the same four bytes, followed by the message's own data.
pub mod rpc {
    pub const HEADER_VERSION: usize = 0;
    pub const SIGNATURE: usize = 4;
    pub const LENGTH: usize = 8;
    pub const FUNCTION: usize = 12;
    pub const RESULT: usize = 16;
    pub const RESULT_PRIVATE: usize = 20;
    pub const SEQUENCE: usize = 24;
    pub const SPARE: usize = 28;
    pub const BYTES: usize = 32;
}

/// `MESSAGE_QUEUE_INIT_ARGUMENTS` - what the firmware is told about
/// where its queues are.
///
/// Natural alignment, not packed: a 64-bit physical address, a 32-bit
/// count, four bytes of padding the compiler inserts, then four 64-bit
/// offsets. The padding is the easy thing to leave out, and leaving it
/// out shifts every offset after it by four bytes - which the firmware
/// reads as queues in the wrong place and reports as nothing at all.
pub mod init_args {
    pub const SHARED_MEM_PHYS: usize = 0;
    pub const PAGE_TABLE_ENTRIES: usize = 8;
    /// Four bytes of padding sit here.
    pub const CMD_QUEUE_OFFSET: usize = 16;
    pub const STAT_QUEUE_OFFSET: usize = 24;
    pub const LOCKLESS_CMD_OFFSET: usize = 32;
    pub const LOCKLESS_STAT_OFFSET: usize = 40;
    pub const BYTES: usize = 48;
}

/// The magic at the start of the structure describing the firmware's
/// write-protected region. Checked rather than written: if this is not
/// there, the region was not set up the way the firmware expects.
pub const WPR_META_MAGIC: u64 = 0xdc3a_ae21_371a_60b3;
pub const WPR_META_REVISION: u32 = 1;

/// One direction of the conversation.
///
/// Both queues have the same shape and differ only in which side owns
/// which pointer. For commands the host writes and the card reads; for
/// messages the reverse. Keeping one type for both means the
/// arithmetic is written once, and the arithmetic is the part that is
/// wrong quietly.
pub struct Ring {
    /// Where the backing store begins, as the processor sees it.
    pub at: u64,
    /// Where it begins as the card sees it.
    pub phys: u64,
    /// How many slots.
    pub slots: u32,
    /// How large each one is.
    pub slot: u32,
}

impl Ring {
    /// Lay out a fresh queue: a writing header, a reading header, then
    /// the slots.
    ///
    /// The two headers are at the start because that is where the
    /// `rxHdrOff` and `entryOff` fields say they are, and those fields
    /// are how the firmware finds them - so the layout is not a choice
    /// so much as a thing to be described accurately.
    pub fn describe(&self) -> [(usize, u32); 8] {
        [
            (tx::VERSION, 0),
            (tx::SIZE, self.slots * self.slot + PAGE),
            (tx::MSG_SIZE, self.slot),
            (tx::MSG_COUNT, self.slots),
            (tx::WRITE_PTR, 0),
            // "if set it means i want to swap RX" - set, because the
            // host is the side that swaps.
            (tx::FLAGS, 1),
            // The reading header sits immediately after the writing
            // one, and the slots begin a page in.
            (tx::RX_HDR_OFF, tx::BYTES as u32),
            (tx::ENTRY_OFF, PAGE),
        ]
    }

    /// Where a slot is, by message id.
    ///
    /// Message ids count up without end and the queue wraps, so the
    /// slot is the id modulo the count. Taking the id as the slot
    /// directly works until the first wrap and then quietly addresses
    /// memory past the end of the queue.
    pub fn slot_at(&self, id: u32) -> u64 {
        self.at + PAGE as u64 + (id % self.slots) as u64 * self.slot as u64
    }

    /// How many slots are free, given where both ends are.
    ///
    /// One slot is always left empty. A ring whose write pointer has
    /// caught its read pointer is indistinguishable from an empty one
    /// otherwise - the same mistake the sound driver's response ring
    /// made this morning, where waiting for the pointers to be equal
    /// could be stepped over by a second arrival.
    pub fn room(&self, write: u32, read: u32) -> u32 {
        // Message ids count up monotonically and wrap at the end of a
        // 32-bit number, not at the queue's length - so the difference
        // is the true number outstanding and needs no modulo. Taking
        // it modulo the slot count, as this did, turns an overfull
        // queue into an empty-looking one.
        let used = write.wrapping_sub(read);
        if used >= self.slots {
            0
        } else {
            self.slots - used - 1
        }
    }

    /// Whether anything is waiting to be read.
    pub fn pending(&self, write: u32, read: u32) -> bool {
        write != read
    }
}

/// Make a message's header.
///
/// `length` counts the header as well as the data, which is the kind
/// of thing worth stating: a length that excludes its own header is a
/// message the far end reads thirty-two bytes short of.
pub fn header(function: u32, sequence: u32, data: usize) -> [u32; 8] {
    [
        0x0300_0000, // header_version: the version these layouts are from
        0,           // signature, filled by the caller when encrypted
        (rpc::BYTES + data) as u32,
        function,
        0, // result, written by the far end
        0, // result_private
        sequence,
        0, // the spare union
    ]
}

// ---- what the booter is told -----------------------------------------

/// `GspFwWprMeta` - the structure the signed booter reads to find
/// everything else.
///
/// Transcribed field by field from NVIDIA's MIT-licensed header. The
/// offsets below were worked out by hand from the declaration and come
/// to exactly 256 bytes, which is what the structure's own comment says
/// it is padded to - so the transcription agrees with the source about
/// its own size, which is the one cross-check available without a
/// compiler for it.
///
/// Three things in here are easy to get wrong. The union at `0x48`
/// means one pair of fields at initial boot and a different pair at
/// resume. The union at `0xd0` packs a 64-bit address, two 16-bit
/// offsets and five 32-bit fields into the same bytes as a crash
/// report queue, which is why `elfCodeOffset` is at `0xdc` rather than
/// anywhere a reader would guess. And `verified` is written by the
/// booter, not by us - `0xa0a0a0a0a0a0a0a0` means it agreed to boot.
pub mod wpr {
    pub const MAGIC: usize = 0x00;
    pub const REVISION: usize = 0x08;
    /// Where the firmware image's page table is, in system memory.
    pub const RADIX3_ELF_ADDR: usize = 0x10;
    pub const RADIX3_ELF_SIZE: usize = 0x18;
    pub const BOOTLOADER_ADDR: usize = 0x20;
    pub const BOOTLOADER_SIZE: usize = 0x28;
    pub const BOOTLOADER_CODE_OFF: usize = 0x30;
    pub const BOOTLOADER_DATA_OFF: usize = 0x38;
    pub const BOOTLOADER_MANIFEST_OFF: usize = 0x40;
    /// At a first boot these two; at resume, a heap free-list offset.
    pub const SIGNATURE_ADDR: usize = 0x48;
    pub const SIGNATURE_SIZE: usize = 0x50;
    /// Where the firmware's reserved area begins in the card's memory.
    pub const FW_RSVD_START: usize = 0x58;
    pub const NON_WPR_HEAP_OFF: usize = 0x60;
    pub const NON_WPR_HEAP_SIZE: usize = 0x68;
    pub const WPR_START: usize = 0x70;
    pub const HEAP_OFF: usize = 0x78;
    pub const HEAP_SIZE: usize = 0x80;
    pub const FW_OFF: usize = 0x88;
    pub const BOOT_BIN_OFF: usize = 0x90;
    /// The frame buffer's reserved tail, which the security binary
    /// establishes before anything else may use the memory.
    pub const FRTS_OFF: usize = 0x98;
    pub const FRTS_SIZE: usize = 0xA0;
    pub const WPR_END: usize = 0xA8;
    pub const FB_SIZE: usize = 0xB0;
    pub const VGA_WORKSPACE_OFF: usize = 0xB8;
    pub const VGA_WORKSPACE_SIZE: usize = 0xC0;
    pub const BOOT_COUNT: usize = 0xC8;
    /// The second union. These five are 32-bit and share bytes with a
    /// crash report queue.
    pub const ELF_CODE_OFF: usize = 0xDC;
    pub const ELF_DATA_OFF: usize = 0xE0;
    pub const ELF_CODE_SIZE: usize = 0xE4;
    pub const ELF_DATA_SIZE: usize = 0xE8;
    pub const LS_UCODE_VERSION: usize = 0xEC;
    pub const HEAP_VF_PARTITIONS: usize = 0xF0;
    /// Written by the booter. Not by us.
    pub const VERIFIED: usize = 0xF8;
    pub const BYTES: usize = 0x100;

    /// What `verified` reads when the booter has agreed.
    pub const VERIFIED_YES: u64 = 0xa0a0_a0a0_a0a0_a0a0;
    /// What the booter looks for first, and the revision it expects.
    pub const MAGIC_VALUE: u64 = 0xdc3a_ae21_371a_60b3;
    pub const REVISION_VALUE: u64 = 1;
}

// ---- the table the card's own processor walks -------------------------

/// How the firmware image is described to GSP's memory unit.
///
/// Three levels of bare physical addresses - no valid bit, no flags,
/// nothing but a page address per entry, which is unusual enough to be
/// worth saying out loud. Each level is one page of eight-byte entries,
/// so five hundred and twelve of them, and the bottom level names the
/// pages of the image itself.
///
/// A thirty-eight megabyte image is 9,288 pages. That needs nineteen
/// pages at the bottom level, one above them, and one above that:
/// twenty-one pages of table to describe thirty-seven megabytes of
/// firmware.
pub struct Radix3 {
    /// The three levels, outermost first. Each is a physical address.
    pub levels: [u64; 3],
    /// How many pages of table each level occupies.
    pub pages: [usize; 3],
    /// How many pages of image are described.
    pub leaves: usize,
}

/// Entries that fit in one page of a level.
pub const PER_LEVEL: usize = PAGE as usize / 8;

/// How many pages each level of a radix3 table needs for an image of
/// this size.
///
/// Worked out from the bottom up, because that is the direction the
/// sizes depend on each other: the number of image pages decides how
/// many bottom-level pages there are, which decides the level above.
pub fn radix3_shape(bytes: usize) -> ([usize; 3], usize) {
    let leaves = bytes.div_ceil(PAGE as usize);
    let lvl2 = leaves.div_ceil(PER_LEVEL).max(1);
    let lvl1 = lvl2.div_ceil(PER_LEVEL).max(1);
    let lvl0 = lvl1.div_ceil(PER_LEVEL).max(1);
    ([lvl0, lvl1, lvl2], leaves)
}

// ---- where the processor's own registers are ---------------------------

/// The GSP processor's register window, and the offsets inside it.
///
/// This was the one fact the rest of the boot sequence was waiting on.
/// Every offset below is relative to a base, and a base guessed wrong
/// means writes landing somewhere arbitrary in a sixteen-megabyte
/// window on a card that is driving a display. So it is not guessed:
/// `NV_PGSP` is declared in NVIDIA's published GA102 register header as
/// `0x113fff:0x110000`, upper bound first, the way their headers spell
/// a range. Sixteen kilobytes - four pages - starting at `0x110000`.
///
/// Two things corroborate it without taking NVIDIA's word for it. The
/// register sweep we already had sampled one dword per page across the
/// whole window: `0x110000` answers zero while `0x111000` through
/// `0x117fff` answer `0xbadf5040`, which is what this card says when a
/// block is not powered. A lone powered page in a stretch of unpowered
/// ones is the shape of a processor's register file - and it is the
/// same shape, and the same zero, that `0x10a000` has, which is the
/// microcontroller the whole industry already knows is there.
///
/// Headers: `dev_gsp.h`, `dev_falcon_v4.h`, `dev_riscv_pri.h`,
/// `dev_falcon_second_pri.h`, `dev_fbif_v4.h`, all MIT.
pub mod regs {
    /// `NV_PGSP`. The window begins here.
    pub const BASE: u64 = 0x0011_0000;
    /// And ends here, inclusive, which is four pages.
    pub const LAST: u64 = 0x0011_3FFF;

    /// `NV_FALCON2_GSP_BASE`. The second page of the window is a
    /// different processor's registers in the same aperture: the
    /// RISC-V core, and the boot ROM that decides whether it may run.
    pub const SECOND: u64 = 0x0011_1000;

    /// `NV_PGSP_FBIF_BASE`. How the processor reaches memory.
    pub const FBIF: u64 = 0x0011_0600;

    /// Offsets within `BASE`, from `dev_falcon_v4.h`.
    ///
    /// These are a falcon's registers - the same layout every NVIDIA
    /// microcontroller has had for fifteen years. On this chip the
    /// falcon is the junior partner: it holds the mailboxes and the
    /// reset, and the processor that actually runs the firmware is the
    /// RISC-V core behind `SECOND`.
    pub mod falcon {
        /// Write-only. Writing a one *raises* that interrupt, which is
        /// how the host can make the falcon think a source fired
        /// without the source firing. The only way to test whether a
        /// signal routes anywhere when the thing that would send it
        /// will not.
        pub const IRQSSET: u64 = 0x000;
        /// Write-only. Bit 4 clears a halt, bit 6 clears SWGEN0.
        pub const IRQSCLR: u64 = 0x004;
        /// Read-only. Bit 4 halted, bit 6 the firmware's own signal.
        pub const IRQSTAT: u64 = 0x008;
        pub const IRQMSET: u64 = 0x010;
        pub const IRQMCLR: u64 = 0x014;
        pub const IRQMASK: u64 = 0x018;
        pub const IRQDEST: u64 = 0x01C;
        /// Where the address of the arguments is left for the firmware.
        pub const MAILBOX0: u64 = 0x040;
        pub const MAILBOX1: u64 = 0x044;
        /// The firmware's version, once it is running.
        pub const OS: u64 = 0x080;
        pub const RM: u64 = 0x084;
        pub const DEBUGINFO: u64 = 0x094;
        /// Read-only. Bit 10 says the part has a RISC-V core, bit 12
        /// that its memory has finished being scrubbed, bit 31 that it
        /// is ready to be reset.
        pub const HWCFG2: u64 = 0x0F4;
        /// Read-only. Bits 8:0 are instruction memory in 256-byte
        /// blocks.
        pub const HWCFG: u64 = 0x108;
        /// Bit 1 starts the processor, bit 4 reads back halted, bit 6
        /// hands the start bit to the alias below.
        pub const CPUCTL: u64 = 0x100;
        pub const BOOTVEC: u64 = 0x104;
        /// Bits 2:1 read zero when the memories are scrubbed.
        pub const DMACTL: u64 = 0x10C;
        pub const DMATRFBASE: u64 = 0x110;
        pub const DMATRFMOFFS: u64 = 0x114;
        pub const DMATRFCMD: u64 = 0x118;
        pub const DMATRFFBOFFS: u64 = 0x11C;
        pub const DMATRFBASE1: u64 = 0x128;
        /// Write-only. The start bit again, at an address a lower
        /// privilege level is allowed to write.
        pub const CPUCTL_ALIAS: u64 = 0x130;
        /// Write-only, two of them. Re-arms the engine's interrupt so a
        /// second one is noticed after the first has been serviced.
        pub const INTR_RETRIGGER: u64 = 0x3E8;
        pub const INTR_RETRIGGERS: u64 = 2;

        pub const STARTCPU: u32 = 1 << 1;
        pub const HALTED: u32 = 1 << 4;
        pub const ALIAS_EN: u32 = 1 << 6;
        pub const SWGEN0: u32 = 1 << 6;
        pub const HAS_RISCV: u32 = 1 << 10;
        pub const SCRUBBING: u32 = 1 << 12;
        pub const RESET_READY: u32 = 1 << 31;
        /// Bits 2:1 of `DMACTL`: either memory still being scrubbed.
        pub const MEM_SCRUBBING: u32 = 0b110;
    }

    /// Offsets within `BASE`, particular to this engine rather than to
    /// falcons in general. From `dev_gsp.h`.
    pub mod engine {
        /// Bit 0 holds the engine in reset.
        pub const RESET: u64 = 0x3C0;
        /// Four more mailboxes, which is where the firmware leaves
        /// what it wants to say before the queues are up.
        pub const MAILBOX: u64 = 0x804;
        pub const MAILBOXES: usize = 4;
        /// The doorbell. Writing the slot id here is how the card is
        /// told a command is waiting; there are eight of them, eight
        /// bytes apart rather than four.
        pub const QUEUE_HEAD: u64 = 0xC00;
        pub const QUEUE_HEADS: usize = 8;
    }

    /// Offsets within `SECOND`, from `dev_riscv_pri.h`.
    /// The RISC-V half of the processor.
    ///
    /// **Four of these are published and the rest are not.** GA102's
    /// `dev_riscv_pri.h` defines `CPUCTL` at 0x388, `IRQMASK` at
    /// 0x528, `IRQDEST` at 0x52c and `BCR_CTRL` at 0x668, with their
    /// fields. Everything else below is at an address from somewhere
    /// other than that header, and the descriptions were written as
    /// though they were known.
    ///
    /// That matters for one of them in particular. `RPC` is live - it
    /// reads 0x001019b4 when the firmware is stuck and 0x93000134 when
    /// it is running - and the dump has been printing it under "what
    /// the firmware is asking the host for" without that having been
    /// established anywhere. A changing number under an invented label
    /// is worse than no number, because it gets reasoned from.
    ///
    /// The unpublished ones are marked. Reading them is harmless;
    /// believing the labels is not.
    /// A window onto the card's own memory, through BAR0.
    ///
    /// The host has to write the channel's instance block, and the
    /// instance block has to be in the framebuffer - the firmware
    /// insists on it for a GSP client, and the GPU reaches it
    /// physically rather than through any mapping. So there must be
    /// some way for the processor to put 4 KiB of zeros there, and
    /// this is the one that needs nothing built first.
    ///
    /// `NV_PRAMIN` is a megabyte of BAR0 that is a sliding view onto
    /// video memory. `NV_PBUS_BAR0_WINDOW` says which part: `BASE` in
    /// bits 23:0 is the offset shifted right by sixteen, and `TARGET`
    /// in 25:24 picks video memory. The bytes then appear at
    /// `PRAMIN + (offset & 0xFFFF)`.
    ///
    /// The reference driver asserts the offset is 64 KiB-aligned
    /// before writing the base, which is the same thing as saying only
    /// the low sixteen bits are left to the window. This follows that.
    ///
    /// Not a long-term answer - a BAR1 mapping is faster and is what a
    /// real driver uses for bulk work - but a BAR1 mapping needs page
    /// tables, and page tables need memory, and this is how the first
    /// memory gets written.
    pub mod pramin {
        /// `NV_PRAMIN`, a megabyte at the top of BAR0's first eight.
        pub const WINDOW: u64 = 0x0070_0000;
        pub const WINDOW_BYTES: u64 = 0x0010_0000;
        /// `NV_PBUS_BAR0_WINDOW`.
        pub const CONTROL: u64 = 0x0000_1700;
        /// What the window can reach without being moved.
        pub const STRIDE: u64 = 0x0001_0000;

        /// The window is one register's worth of state: aiming it and
        /// using it have to happen together, or a second caller moves it
        /// between the two and the first one writes somewhere else. At
        /// boot there was only ever one caller; once the card is used
        /// after boot - a shell command beside the desktop's witness,
        /// later programs - there are several. `fill`, `read` and `write`
        /// hold this; `aim` on its own is for boot code that owns the
        /// card outright.
        static HELD: spin::Mutex<()> = spin::Mutex::new(());

        /// `_TARGET_VID_MEM`, in bits 25:24.
        pub const TARGET_VIDEO: u32 = 0 << 24;

        /// Point the window at a 64 KiB-aligned offset in the card's
        /// memory. Returns where in BAR0 that offset now appears.
        pub fn aim(card: &crate::nvidia::Card, offset: u64) -> Option<u64> {
            if offset % STRIDE != 0 {
                return None;
            }
            card.write(CONTROL, ((offset >> 16) as u32) | TARGET_VIDEO);
            // Read it back: this register is in a different block from
            // the window itself, and a write that did not land would
            // otherwise be discovered by writing to the wrong place.
            let back = card.read(CONTROL);
            if back & 0x00FF_FFFF != (offset >> 16) as u32 {
                return None;
            }
            Some(WINDOW)
        }

        /// Fill a span of the card's memory with one value.
        ///
        /// Moves the window as it goes, because a span can cross the
        /// 64 KiB the window reaches.
        pub fn fill(card: &crate::nvidia::Card, at: u64, bytes: u64, with: u32)
            -> bool
        {
            let _held = HELD.lock();
            if at % 4 != 0 || bytes % 4 != 0 {
                return false;
            }
            let mut done = 0;
            while done < bytes {
                let here = at + done;
                let base = here & !(STRIDE - 1);
                let Some(window) = aim(card, base) else { return false };
                let into = here - base;
                let room = STRIDE - into;
                let take = core::cmp::min(room, bytes - done);
                let mut n = 0;
                while n < take {
                    card.write(window + into + n, with);
                    n += 4;
                }
                done += take;
            }
            true
        }

        /// Read one word of the card's memory.
        ///
        /// The same window as `fill`, aimed and read once. For
        /// verifying what an engine wrote where no mapping exists -
        /// slow per word and honest for it.
        pub fn read(card: &crate::nvidia::Card, at: u64) -> Option<u32> {
            let _held = HELD.lock();
            read_held(card, at)
        }

        fn read_held(card: &crate::nvidia::Card, at: u64) -> Option<u32> {
            if at % 4 != 0 {
                return None;
            }
            let base = at & !(STRIDE - 1);
            let window = aim(card, base)?;
            Some(card.read(window + (at - base)))
        }

        /// Write bytes into the card's memory, then read every word
        /// back. For the shaders: a one-time upload whose silent
        /// corruption would cost a boot each time, against a readback
        /// that costs microseconds once.
        pub fn write(card: &crate::nvidia::Card, at: u64, bytes: &[u8])
            -> bool
        {
            let _held = HELD.lock();
            if at % 4 != 0 {
                return false;
            }
            let mut n = 0;
            while n < bytes.len() {
                let mut word = [0u8; 4];
                let take = (bytes.len() - n).min(4);
                word[..take].copy_from_slice(&bytes[n..n + take]);
                let here = at + n as u64;
                let base = here & !(STRIDE - 1);
                let Some(window) = aim(card, base) else { return false };
                card.write(window + (here - base),
                           u32::from_le_bytes(word));
                n += 4;
            }
            let mut n = 0;
            while n < bytes.len() {
                let mut word = [0u8; 4];
                let take = (bytes.len() - n).min(4);
                word[..take].copy_from_slice(&bytes[n..n + take]);
                match read_held(card, at + n as u64) {
                    Some(got) if got == u32::from_le_bytes(word) => {}
                    _ => return false,
                }
                n += 4;
            }
            true
        }
    }

    /// The display front end's vblank line, over BAR0.
    ///
    /// Three registers per head, from the GSP-era reference display
    /// code (MIT): a write-1-to-clear status at 0x611800, the
    /// latching stat the CPU side owns at 0x611c00 bit 1, and the
    /// enable at 0x611d80 whose bit 1 - only bit 1; bit 2 is the
    /// firmware's own parallel line - arms it. GSP-RM forwards no
    /// vblank event; this is not the fallback, it is the design.
    pub mod vblank {
        pub const ACK: u64 = 0x61_1800;
        pub const STAT: u64 = 0x61_1c00;
        pub const ENABLE: u64 = 0x61_1d80;

        /// Arm one head's vblank: clear anything stale, then set the
        /// one bit that is ours. Read-modify-write, touching nothing
        /// else in the register.
        pub fn arm(card: &crate::nvidia::Card, head: u64) {
            card.write(ACK + head * 4, 0x2);
            let was = card.read(ENABLE + head * 4);
            if crate::nvidia::answered(was) {
                card.write(ENABLE + head * 4, was | 0x2);
            }
        }

        /// Whether a vblank has arrived since last asked; acked on
        /// the way out so each edge is seen once.
        pub fn pulse(card: &crate::nvidia::Card, head: u64) -> bool {
            let stat = card.read(STAT + head * 4);
            if crate::nvidia::answered(stat) && stat & 0x2 != 0 {
                card.write(ACK + head * 4, 0x2);
                return true;
            }
            false
        }
    }

    /// BAR0's mirror of the card's PCI configuration space.
    ///
    /// `NV_PCFG` is based at `0x88000` and `NV_XVE_CYA_2` sits at
    /// `0x704` inside it. Writing it re-arms message-signalled
    /// interrupt delivery, and the value written does not matter.
    ///
    /// Plain MSI is delivered once per edge on this family and the PCI
    /// side sends nothing further until the host re-arms. NVIDIA's own
    /// driver does it on every interrupt exit, and nouveau writes this
    /// register 5,147 times in the mmiotrace of this card - once for
    /// every service pass it makes. A driver that arms a vector and
    /// never re-arms the PCI side receives exactly one interrupt and
    /// then silence, which is what this one did.
    pub mod config_mirror {
        pub const BASE: u64 = 0x0008_8000;
        /// `NV_XVE_CYA_2`.
        pub const REARM_MSI: u64 = BASE + 0x704;
    }

    pub mod riscv {
        /// Published. Bit 7 is `ACTIVE_STAT`, and 1 there means
        /// active - so 0x80 is running. Bit 4 reading as halted is
        /// the falcon's meaning borrowed, and is not in the header
        /// for this register.
        pub const CPUCTL: u64 = 0x388;
        /// Not published. Debug interface, by the look of the
        /// addresses, and never written to here.
        pub const ICD_CMD: u64 = 0x3D0;
        pub const ICD_ADDR0: u64 = 0x3D4;
        pub const ICD_ADDR1: u64 = 0x3D8;
        pub const ICD_RDATA0: u64 = 0x3E4;
        pub const ICD_RDATA1: u64 = 0x3E8;
        /// **Not published, and the name is a guess.**
        ///
        /// It changes with the firmware's state, which is the only
        /// thing actually known about it: 0x001019b4 while stuck at
        /// the mailbox poll, 0x93000134 once GSP-RM is running. Called
        /// `RPC` here because that is what it was called when it was
        /// written down, not because anything says so.
        pub const RPC: u64 = 0x3EC;
        /// Not published. The trace registers read as a plausible
        /// program counter, which is weak evidence and all there is.
        pub const TRACECTL: u64 = 0x400;
        pub const TRACE_RDIDX: u64 = 0x404;
        pub const TRACE_WTIDX: u64 = 0x408;
        pub const TRACEPC_LO: u64 = 0x40C;
        pub const TRACEPC_HI: u64 = 0x410;
        /// Not published. Said to be why a privileged read failed
        /// and where; has read zero every time it has been looked at,
        /// so even that is unconfirmed.
        pub const PRIV_ERR_STAT: u64 = 0x500;
        pub const PRIV_ERR_INFO: u64 = 0x504;
        pub const PRIV_ERR_ADDR: u64 = 0x508;
        pub const PRIV_ERR_ADDR_HI: u64 = 0x50C;
        pub const HUB_ERR_STAT: u64 = 0x510;
        /// Published.
        pub const IRQMASK: u64 = 0x528;
        /// Published.
        pub const IRQDEST: u64 = 0x52C;
        /// Not published.
        pub const IRQDELEG: u64 = 0x534;
        /// Published, with its fields: `VALID`, `CORE_SELECT` where
        /// 1 is risc-v, and `BRFETCH` asking the boot ROM to fetch the
        /// manifest itself.
        pub const BCR_CTRL: u64 = 0x668;

        pub const HALTED: u32 = 1 << 4;
        pub const ACTIVE: u32 = 1 << 7;
        pub const BCR_VALID: u32 = 1 << 0;
        pub const CORE_IS_RISCV: u32 = 1 << 4;
        pub const BRFETCH: u32 = 1 << 8;
    }

    /// Offsets within `SECOND`, from `dev_falcon_second_pri.h`.
    ///
    /// This is the boot ROM: the part that checks the signature. It is
    /// worth having the names written down even though nothing here
    /// gets around it, because knowing exactly where the check happens
    /// is what tells you it cannot be stepped over rather than leaving
    /// it a rumour. `MOD_SEL` selects the algorithm and the only value
    /// it takes is RSA-3K.
    pub mod brom {
        pub const MOD_SEL: u64 = 0x180;
        pub const MOD_SEL_RSA3K: u32 = 1;
        pub const CURR_UCODE_ID: u64 = 0x198;
        pub const ENGIDMASK: u64 = 0x19C;
        pub const PARAADDR: u64 = 0x210;
    }

    /// Offsets within `FBIF`, from `dev_fbif_v4.h`. How each of the
    /// eight DMA apertures is told which memory it refers to.
    pub mod fbif {
        pub const TRANSCFG: u64 = 0x000;
        pub const APERTURES: usize = 8;
        pub const CTL: u64 = 0x024;

        pub const TARGET_LOCAL_FB: u32 = 0;
        pub const TARGET_COHERENT_SYSMEM: u32 = 1;
        pub const MEM_TYPE_PHYSICAL: u32 = 1 << 2;
        pub const ALLOW_PHYS_NO_CTX: u32 = 1 << 7;
    }

    /// A falcon register's absolute address in the card's register
    /// window.
    pub const fn at(offset: u64) -> u64 {
        BASE + offset
    }

    /// A RISC-V or boot-ROM register's absolute address.
    pub const fn at_second(offset: u64) -> u64 {
        SECOND + offset
    }

    /// An FBIF register's absolute address.
    pub const fn at_fbif(offset: u64) -> u64 {
        FBIF + offset
    }

    /// Instruction memory in bytes, from `HWCFG`.
    pub fn imem_bytes(hwcfg: u32) -> usize {
        (hwcfg & 0x1FF) as usize * 256
    }

    /// Whether a window looks like this processor rather than some
    /// other page that happens to read zero.
    ///
    /// Two things have to agree: the part admits to having a RISC-V
    /// core, and its memories are done scrubbing. A page that is not
    /// powered answers `0xbadf....` to both.
    ///
    /// `RESET_READY` was in here as a third condition and should not
    /// have been. It is not a statement about what the part is, it is
    /// a handshake for one moment - `kflcnPreResetWait_GA102` spins on
    /// it before resetting the engine and nowhere else. NVIDIA's own
    /// comment on that function reads "Bug 3419321: This sometimes may
    /// not get set by HW, so use time out", and their loop breaks on
    /// the timeout and resets anyway. So a card can be perfectly
    /// healthy with the bit clear, and the first GA106 this ran on
    /// was: `HWCFG2 0x000047f7`, RISC-V yes, scrubbing done, and that
    /// bit low. The tool called its own confirmed base unproven.
    pub fn looks_like_gsp(hwcfg2: u32) -> bool {
        crate::nvidia::answered(hwcfg2)
            && hwcfg2 & falcon::HAS_RISCV != 0
            && hwcfg2 & falcon::SCRUBBING == 0
    }
}

// ---- the signed binary that starts everything else --------------------

/// The booter: the one signed thing that has to run before the
/// firmware can.
///
/// The processor's boot ROM checks an RSA-3072 signature against a key
/// burned into the silicon. There is no key here and there is not
/// going to be one - so for a long stretch of this work that looked
/// like where the road ended.
///
/// It is not, because NVIDIA publishes the signed binary. Their
/// open-gpu-kernel-modules tree ships the Booter Load ucode for this
/// exact chip - the image, its descriptor, and its production RSA-3K
/// signature - as generated arrays in a C source file, MIT-licensed
/// like the rest of that tree. `tools/booter.py` unpacks it. Nothing
/// is forged and nothing is stepped around: the signature is NVIDIA's,
/// made by NVIDIA, published by NVIDIA, and the boot ROM will accept
/// it because it is genuine.
///
/// The numbers below are from the production member of the GA102
/// archive, read out of the extracted files rather than assumed.
pub mod booter {
    /// The ucode descriptor: nine 32-bit words, in this order.
    ///
    /// The whole image is accounted for by them, which is the check
    /// worth making: application code runs from `APP_CODE_OFFSET` for
    /// `APP_CODE_SIZE` bytes, the data follows immediately at
    /// `OS_DATA_OFFSET`, and the data's end is the end of the file. A
    /// descriptor that does not add up to the image is a descriptor
    /// read wrong.
    pub mod header {
        pub const OS_CODE_OFFSET: usize = 0;
        pub const OS_CODE_SIZE: usize = 1;
        pub const OS_DATA_OFFSET: usize = 2;
        pub const OS_DATA_SIZE: usize = 3;
        pub const NUM_APPS: usize = 4;
        pub const APP_CODE_OFFSET: usize = 5;
        pub const APP_CODE_SIZE: usize = 6;
        pub const APP_DATA_OFFSET: usize = 7;
        pub const APP_DATA_SIZE: usize = 8;
        pub const WORDS: usize = 9;
    }

    /// What the signature patch metadata says, in its own order.
    pub mod patch {
        pub const FUSE_VERSION: usize = 0;
        pub const ENGINE_ID: usize = 1;
        pub const UCODE_ID: usize = 2;
    }

    /// Transfers move 256 bytes at a time and addresses are in blocks
    /// of this size.
    pub const BLOCK: usize = 256;

    /// One RSA-3072 signature. The archive holds two and the fuse
    /// version read from the security processor decides which.
    pub const SIGNATURE_BYTES: usize = 384;

    /// One build of the booter, as extracted.
    ///
    /// There is more than one because the booter has to match the
    /// firmware it boots, and NVIDIA's published source moves on while
    /// a given firmware release does not. Taking the newest booter and
    /// pointing it at an older firmware image is a version mismatch
    /// that would not announce itself: the signature is genuine, so the
    /// boot ROM accepts it and the failure arrives later wearing
    /// somebody else's clothes.
    pub struct Build {
        pub release: &'static str,
        pub image: usize,
        pub code_at: u32,
        pub code_bytes: u32,
        pub data_at: u32,
        pub data_bytes: u32,
        /// Where in the file the signature is patched in.
        pub patch_at: u32,
        pub signatures: u32,
        pub fuse_version: u32,
        pub engine_id: u32,
        pub ucode_id: u32,
    }

    impl Build {
        /// Whether the descriptor accounts for every byte of the image:
        /// code, then data, ending at the last byte and nowhere else.
        pub fn accounts_for_itself(&self) -> bool {
            (self.code_at + self.code_bytes) == self.data_at
                && (self.data_at + self.data_bytes) as usize == self.image
        }

        /// Where the signature sits once the data is in the
        /// processor's memory: the patch point less where data began.
        pub fn signature_in_dmem(&self) -> u32 {
            self.patch_at - self.data_at
        }
    }

    /// The build that matches the firmware release on the stick, and
    /// the one this kernel should use.
    ///
    /// Verified two ways: NVIDIA's own 535.113.01 source tree and the
    /// blob linux-firmware distributes are byte for byte the same
    /// 58,880 bytes, which is two independent distributions of one
    /// signed binary agreeing. It also settles which of the two signed
    /// variants linux-firmware ships - the production one; the
    /// debug-signed image is the same length and a different file.
    pub const GA102_535_113_01: Build = Build {
        release: "535.113.01",
        image: 58_880,
        code_at: 0x100,
        code_bytes: 0x8300,
        data_at: 0x8400,
        data_bytes: 0x6200,
        patch_at: 0x8410,
        signatures: 2,
        fuse_version: 1,
        engine_id: 1,
        ucode_id: 3,
    };

    /// What the current published source carries, kept so the
    /// difference is visible rather than a surprise. Two kilobytes more
    /// code, everything after it moved, same ids.
    pub const GA102_CURRENT: Build = Build {
        release: "current",
        image: 60_928,
        code_at: 0x100,
        code_bytes: 0x8B00,
        data_at: 0x8C00,
        data_bytes: 0x6200,
        patch_at: 0x8C10,
        signatures: 2,
        fuse_version: 1,
        engine_id: 1,
        ucode_id: 3,
    };

    /// The command written to `DMATRFCMD` for one transfer.
    ///
    /// Reading into the processor, 256 bytes at a time, through DMA
    /// context zero. Instruction memory is also marked secure, which
    /// is what lets signed code land there at all; data memory is not.
    pub fn dma_command(into_imem: bool, tag_data: bool) -> u32 {
        let mut cmd = 6 << 8; // SIZE = 256 bytes
        if into_imem {
            cmd |= 1 << 4; // IMEM
            cmd |= 1 << 2; // SEC = 1
        } else if tag_data {
            cmd |= 1 << 16; // SET_DMTAG
        }
        cmd
    }

    /// `BCR_CTRL` as written to bring the processor out of reset as a
    /// RISC-V core with the boot ROM fetching the manifest itself.
    ///
    /// The valid bit is documented read-only and NVIDIA's own driver
    /// writes it anyway; it is kept here for the same reason, which is
    /// that the sequence is only known to work as it is written.
    pub fn boot_control(rom_fetches: bool) -> u32 {
        let mut v = (1 << 4) | 1; // RISC-V selected, valid
        if rom_fetches {
            v |= 1 << 8; // the boot ROM fetches the manifest
        }
        v
    }

    /// Read a build out of a descriptor and an image size, so a blob
    /// on disk can be checked against the builds written down above
    /// rather than trusted because it is the right length.
    pub fn from_header(
        release: &'static str,
        header: &[u32; header::WORDS],
        image: usize,
        patch_at: u32,
        meta: &[u32; 3],
        signatures: u32,
    ) -> Build {
        Build {
            release,
            image,
            code_at: header[header::APP_CODE_OFFSET],
            code_bytes: header[header::APP_CODE_SIZE],
            data_at: header[header::OS_DATA_OFFSET],
            data_bytes: header[header::OS_DATA_SIZE],
            patch_at,
            signatures,
            fuse_version: meta[patch::FUSE_VERSION],
            engine_id: meta[patch::ENGINE_ID],
            ucode_id: meta[patch::UCODE_ID],
        }
    }
}

// ---- what the card's own firmware did before we arrived ---------------

/// Where the card records its own boot, and where the protected region
/// ended up.
///
/// A card is not untouched when an operating system reaches it. Its own
/// firmware runs at power-on, and part of what it does is carve a
/// write-protected region out of the card's memory for secure code to
/// live in. Whether that already happened decides whether the firmware
/// processor can be booted at all or whether a security binary has to
/// be run first, so it is worth asking rather than assuming - and
/// asking is four reads.
///
/// These registers sit in a block the sweep shows alive: `0x118000`
/// answers data. They are all in NVIDIA's published headers, and two of
/// them put names to addresses that had been floating around this work
/// as bare numbers.
/// Where the firmware says it has left a crash report.
///
/// GA102 turns this on - `kgspConfigureFalcon_GA102` sets
/// `crashcatEngConfig.bEnable` and gives it a page of queue - and
/// `kgspHealthCheck` checks it *first*, falling back to the mailbox
/// error word only when CrashCat is not configured. So on this card
/// the mailbox error path is the one that is never used, and a
/// firmware that has crashed reports it somewhere we have not been
/// looking.
///
/// The entry point is one register. `kcrashcatEngineGetWFL0Offset`
/// returns `NV_PFALCON_FALCON_DEBUGINFO` - 0x094 in the falcon window,
/// so 0x110094 for the firmware processor - and the sixteen bits at
/// the bottom of it are a signature that says whether anything is
/// there at all.
///
/// Reading it costs nothing and settles a question that has been open
/// for several boots: whether a processor that has gone inactive
/// stopped on purpose or fell over.
/// Every register in the GSP block that nouveau reads, and what it reads.
///
/// From an mmiotrace of nouveau booting this same GA106 to a working
/// framebuffer - `trace-2026-12-18/`. Twenty-eight registers in
/// `0x110000..0x112000` are touched; these are the thirteen it *reads*,
/// which is the safe set. A register nouveau only ever writes is not one
/// to go reading on a hunch: some of this block is read-to-clear, and a
/// diagnostic that changes what it measures is worse than no diagnostic.
///
/// The values are what nouveau saw, most frequent first, so our own
/// reading can be held against them at a glance. They are not
/// requirements - nouveau's boot passes through states ours does not -
/// but a register of ours sitting somewhere nouveau never sat is worth
/// knowing about, and that is exactly how `MAILBOX0` holding `0x502`
/// was found.
pub const WHAT_NOUVEAU_READS: &[(u64, &str, &str)] = &[
    (0x040, "MAILBOX0",        "0x00000000 x97, 0x80000000 x1"),
    (0x044, "MAILBOX1",        "0x00000000"),
    (0x048, "unnamed",         "0x00000000, 0xbadf5720"),
    (0x0f4, "unnamed, 164 reads", "0x000047f7, 0x000067f7, 0x000077f7"),
    (0x100, "CPUCTL",          "0x00000000, 0x00000010, 0x00000002"),
    (0x108, "unnamed",         "0x80420100"),
    (0x118, "DMATRFCMD",       "0x00000614, 0x00000616, 0x00000602"),
    (0x12c, "unnamed",         "0xca101136"),
    (0x3c0, "unnamed",         "0x00000000, 0x00000001"),
    (0x600, "FBIF TRANSCFG",   "0x00000110, 0x00000115, 0x00000114"),
    (0x624, "FBIF CTL",        "0x00000110, 0x00000190"),
    (0x1388, "risc-v CPUCTL",  "0x00000080"),
    (0x1668, "risc-v BCR_CTRL", "0x00000110, 0x00000111, 0x00000001"),
];

/// The two interrupt-tree registers worth printing beside nouveau's.
///
/// The tree itself lives in `crate::nvintr` now. What is left here is
/// the comparison: the same three registers, with what nouveau held in
/// them, so a boot can be read against a working driver's.
///
/// These were labelled "leaf 0" and "leaf 1" for as long as they were
/// only being read. They are leaves **4 and 5**: `LEAF(i)` is at
/// `0xb81000 + 4i`, so `0xb81010` is the fifth of them. The label was
/// never load-bearing and the arithmetic was never done, which is how
/// it survived.
///
/// Absolute offsets in BAR0, not offsets into the GSP block.
pub mod intr_tree {
    /// Top-level status. Bit 2 is the subtree holding leaves 4 and 5.
    pub const TOP: u64 = 0x0b81600;
    /// `LEAF(4)`, which holds the firmware processor at bit 27 and the
    /// display at bit 26.
    pub const LEAF4: u64 = 0x0b81010;
    /// `LEAF(5)`.
    pub const LEAF5: u64 = 0x0b81014;
    /// What nouveau held in each, for comparison.
    ///
    /// Bit 26 in leaf 4 is what nouveau serviced 5,126 times, and the
    /// card's own interrupt table says vector 154 is
    /// `MC_ENGINE_IDX_DISP`. So that column is a panel refreshing, and
    /// bit 27 - vector 155, the firmware processor - fired no times in
    /// the whole of nouveau's trace.
    pub const SEEN: &[(u64, &str, &str)] = &[
        (TOP, "intr top", "0x00000004 x5127, 0x00000001 x19"),
        (LEAF4, "intr leaf 4", "0x04000000, 0x04000040 - bit 26 is the display"),
        (LEAF5, "intr leaf 5", "0x000001ef - pending, never enabled"),
    ];
}

/// Making objects, rather than asking about them.
///
/// ## Read the version before you read the struct
///
/// Every parameter layout in here is **535.113.01**, which is the
/// firmware this driver boots. That is not a formality. NVIDIA changes
/// these structures between releases: `NV0000_ALLOC_PARAMETERS` gained
/// an `NvP64 pOsPidInfo` after 535, which took it from 108 bytes to
/// 120, and RM hardcodes `paramsSize = sizeof(...)` for that class - so
/// the wrong version's size is wrong on the wire, not merely wrong in a
/// comment.
///
/// That bug was written here, from a header in an extracted tree whose
/// own `version.mk` said `NVIDIA_VERSION = 570.144`. nouveau carries
/// two copies of that one struct, headed "535.113.01" and "570.144",
/// for exactly this reason - the warning was in a file already to hand.
///
/// So: check `version.mk` first, every time, and cross-check anything
/// load-bearing against nouveau's version-labelled excerpts. A
/// structure that is the right shape for the wrong firmware fails in
/// the worst available way - accepted, `NV_OK`, and not what it looks
/// like.
///
/// `rpc_gsp_rm_alloc_v03_00` is eight words and then the class's own
/// parameters:
///
/// ```c
/// NvHandle hClient;      // 0  whose object this is
/// NvHandle hParent;      // 4  what it hangs under
/// NvHandle hObject;      // 8  the handle being created - the host picks it
/// NvU32    hClass;       // 12 what kind of thing
/// NvU32    status;       // 16 the firmware's answer
/// NvU32    paramsSize;   // 20
/// NvU32    flags;        // 24
/// NvU8     reserved[4];  // 28
/// NvU8     params[];     // 32
/// ```
///
/// The host chooses the handles. That is the part worth saying out
/// loud: these are not addresses and the firmware does not hand them
/// out - they are names, and the only rules are that they are unique
/// within a client and that the parent exists already. nouveau names
/// its clients `0xc1d00000 | n`, which is "cid" with a counter, and
/// GSP-RM's own internal client on this card is `0xc2000005`, so those
/// two namespaces are kept apart by convention rather than by anything
/// enforcing it.
pub mod alloc {
    pub const HCLIENT: usize = 0;
    pub const HPARENT: usize = 4;
    pub const HOBJECT: usize = 8;
    pub const HCLASS: usize = 12;
    pub const STATUS: usize = 16;
    pub const PARAMS_SIZE: usize = 20;
    pub const FLAGS: usize = 24;
    pub const PARAMS: usize = 32;
    pub const BYTES: usize = 32;

    /// `NV01_ROOT` - a client, the root of a handle namespace. Class
    /// zero, which is not a placeholder.
    pub const NV01_ROOT: u32 = 0x0000;
    /// `NV01_DEVICE_0` - one physical GPU under a client.
    pub const NV01_DEVICE_0: u32 = 0x0080;
    /// `NV20_SUBDEVICE_0` - one GPU within a device, which on a card
    /// with one GPU is the same thing wearing a different hat and is
    /// still where most control calls are addressed.
    pub const NV20_SUBDEVICE_0: u32 = 0x2080;

    /// Where this driver's handles live. nouveau uses `0xc1d00000`;
    /// this picks a different prefix so that a handle in a log says
    /// which driver made it without anybody having to work it out.
    pub const OUR_PREFIX: u32 = 0x4d550000;
    pub const OUR_CLIENT: u32 = OUR_PREFIX | 0x0001;
    pub const OUR_DEVICE: u32 = OUR_PREFIX | 0x0002;
    pub const OUR_SUBDEVICE: u32 = OUR_PREFIX | 0x0003;

    /// Lay out an allocation. Returns how long the message body is.
    pub fn build(out: &mut [u8], client: u32, parent: u32, object: u32,
                 class: u32, params: &[u8]) -> Option<usize> {
        let total = BYTES + params.len();
        if out.len() < total {
            return None;
        }
        for b in out[..total].iter_mut() {
            *b = 0;
        }
        let mut put = |at: usize, v: u32| {
            out[at..at + 4].copy_from_slice(&v.to_le_bytes());
        };
        put(HCLIENT, client);
        put(HPARENT, parent);
        put(HOBJECT, object);
        put(HCLASS, class);
        // `status` is the reply's field.
        put(PARAMS_SIZE, params.len() as u32);
        put(FLAGS, 0);
        out[PARAMS..total].copy_from_slice(params);
        Some(total)
    }

    /// What the firmware made of it.
    pub fn answer(reply: &[u8]) -> Option<(u32, u32)> {
        if reply.len() < BYTES {
            return None;
        }
        let status = u32::from_le_bytes(reply[STATUS..STATUS + 4].try_into().ok()?);
        let object = u32::from_le_bytes(reply[HOBJECT..HOBJECT + 4].try_into().ok()?);
        Some((status, object))
    }

    /// `NVOS00_PARAMETERS_v03_00`, which is the whole of `rpc_free_v`.
    ///
    /// ```c
    /// NvHandle hRoot;          // 0  the client
    /// NvHandle hObjectParent;  // 4
    /// NvHandle hObjectOld;     // 8  the thing being destroyed
    /// NvV32    status;         // 12 the firmware's answer
    /// ```
    ///
    /// Four words, and the only RPC in this driver whose whole body is
    /// its parameters - `rpc_free_v03_00` is a struct containing
    /// nothing but this.
    ///
    /// Freeing a client frees everything under it, so the three
    /// allocations come down with one call. Done anyway rather than
    /// left to `UNLOADING_GUEST_DRIVER`: a driver that tells the
    /// firmware it is leaving while still holding objects is asking the
    /// firmware to clean up after it, and the point of owning a
    /// namespace is being the one who closes it.
    pub mod free {
        pub const HROOT: usize = 0;
        pub const HOBJECT_PARENT: usize = 4;
        pub const HOBJECT_OLD: usize = 8;
        pub const STATUS: usize = 12;
        pub const BYTES: usize = 16;

        /// `parent` is `NV01_NULL_OBJECT` - zero - for everything,
        /// including a client. Both reference drivers set it
        /// unconditionally and regardless of what is being freed:
        /// `rpcRmApiFree_GSP` writes `NV01_NULL_OBJECT`, and nouveau
        /// writes a literal `0`. Passing the real parent here reads as
        /// reasonable and produces a refusal, which would then look
        /// exactly like "the objects were never real" - the one wrong
        /// conclusion this call exists to rule out.
        pub fn build(out: &mut [u8], client: u32, parent: u32, object: u32)
            -> Option<usize>
        {
            if out.len() < BYTES {
                return None;
            }
            for b in out[..BYTES].iter_mut() {
                *b = 0;
            }
            let mut put = |at: usize, v: u32| {
                out[at..at + 4].copy_from_slice(&v.to_le_bytes());
            };
            put(HROOT, client);
            put(HOBJECT_PARENT, parent);
            put(HOBJECT_OLD, object);
            Some(BYTES)
        }

        pub fn answer(reply: &[u8]) -> Option<u32> {
            if reply.len() < BYTES {
                return None;
            }
            Some(u32::from_le_bytes(reply[STATUS..STATUS + 4].try_into().ok()?))
        }
    }

    /// `NV0000_ALLOC_PARAMETERS`, the client's own.
    ///
    /// On **535.113.01**, which is the firmware this drives:
    ///
    /// ```c
    /// NvHandle hClient;                              // 0
    /// NvU32    processID;                            // 4
    /// char     processName[NV_PROC_NAME_MAX_LENGTH]; // 8, 100 bytes
    /// ```
    ///
    /// `NV_PROC_NAME_MAX_LENGTH` is 100, every member aligns to four,
    /// and there is no padding anywhere: **108 bytes**.
    ///
    /// This was written as 120 with an `NvP64 pOsPidInfo` at 112, read
    /// out of a header that turned out to be **570.144** - the tree it
    /// came from says `NVIDIA_VERSION = 570.144` in its own
    /// `version.mk`, and the class headers under it are all the 570
    /// ones. That field was added after 535. nouveau carries two copies
    /// of this struct, one headed "535.113.01" with three members and
    /// one headed "570.144" with four, precisely because the size
    /// differs per firmware - which is as clear a warning as a
    /// reference driver can leave.
    ///
    /// It is not a cosmetic difference. RM hardcodes `paramsSize =
    /// sizeof(NV0000_ALLOC_PARAMETERS)` for this class, so the
    /// version-correct size is exactly what goes on the wire, and 120
    /// would have sent twelve trailing bytes the firmware has no field
    /// for.
    ///
    /// The comment in `cl0000.h` says `hClient` must stay first, which
    /// is a thing worth not rearranging.
    pub mod root {
        pub const NAME_BYTES: usize = 100;
        pub const HCLIENT: usize = 0;
        pub const PROCESS_ID: usize = 4;
        pub const PROCESS_NAME: usize = 8;
        pub const BYTES: usize = 108;

        /// `processID` of `~0` is what the reference driver sends for a
        /// kernel-side client - there is no process to name.
        pub const NO_PROCESS: u32 = 0xFFFF_FFFF;

        pub fn build(out: &mut [u8], client: u32, name: &str) -> Option<usize> {
            if out.len() < BYTES {
                return None;
            }
            for b in out[..BYTES].iter_mut() {
                *b = 0;
            }
            out[HCLIENT..HCLIENT + 4].copy_from_slice(&client.to_le_bytes());
            out[PROCESS_ID..PROCESS_ID + 4]
                .copy_from_slice(&NO_PROCESS.to_le_bytes());
            // Truncated to fit and left NUL-terminated: the field is
            // fixed and a name that filled it would not be a string.
            let bytes = name.as_bytes();
            let n = core::cmp::min(bytes.len(), NAME_BYTES - 1);
            out[PROCESS_NAME..PROCESS_NAME + n].copy_from_slice(&bytes[..n]);
            Some(BYTES)
        }
    }

    /// Where a buffer is, as the channel allocation describes it.
    ///
    /// `NV_MEMORY_DESC_PARAMS`: base, size, address space, cache
    /// attribute. 24 bytes.
    ///
    /// **Both enumerations here were reported backwards and both are
    /// verified.** An agent gave `ADDR_FBMEM = 1, ADDR_SYSMEM = 2` and
    /// `UNCACHED = 0, CACHED = 1`, and flagged both as read from usage
    /// sites rather than from a declaration. They are the reverse:
    /// `ctrl0080fb.h:167-169` spells the address spaces out with the
    /// enum names in its comments, and `nv_memory_type.h:30-32` gives
    /// the cache attributes.
    ///
    /// Getting either wrong tells the firmware a buffer is somewhere it
    /// is not - an instance block declared as system memory when it
    /// sits in the framebuffer - and a channel built against the wrong
    /// address space fails the way everything here fails: quietly.
    pub mod memdesc {
        pub const BASE: usize = 0;
        pub const SIZE: usize = 8;
        pub const ADDRESS_SPACE: usize = 16;
        pub const CACHE_ATTRIB: usize = 20;
        pub const BYTES: usize = 24;

        /// `ADDR_UNKNOWN`.
        pub const UNKNOWN: u32 = 0;
        /// `ADDR_SYSMEM` - the host's memory.
        pub const SYSMEM: u32 = 1;
        /// `ADDR_FBMEM` - the card's own.
        pub const FBMEM: u32 = 2;

        /// `NV_MEMORY_CACHED`.
        pub const CACHED: u32 = 0;
        /// `NV_MEMORY_UNCACHED`.
        pub const UNCACHED: u32 = 1;
        /// `NV_MEMORY_WRITECOMBINED`.
        pub const WRITE_COMBINED: u32 = 2;

        pub fn put(out: &mut [u8], at: usize, base: u64, size: u64,
                   space: u32, cache: u32) {
            out[at + BASE..at + BASE + 8].copy_from_slice(&base.to_le_bytes());
            out[at + SIZE..at + SIZE + 8].copy_from_slice(&size.to_le_bytes());
            out[at + ADDRESS_SPACE..at + ADDRESS_SPACE + 4]
                .copy_from_slice(&space.to_le_bytes());
            out[at + CACHE_ATTRIB..at + CACHE_ATTRIB + 4]
                .copy_from_slice(&cache.to_le_bytes());
        }
    }

    /// `AMPERE_CHANNEL_GPFIFO_A` - somewhere to put commands.
    pub const AMPERE_CHANNEL_GPFIFO_A: u32 = 0x0000_C56F;
    /// `NVB0B5_ALLOCATION_PARAMETERS`, eight bytes.
    ///
    /// ```c
    /// NvU32 version;     // 0
    /// NvU32 engineType;  // 4
    /// ```
    ///
    /// `resource_list.h` marks these **optional**, so the object can be
    /// made with no parameters at all - and that is the trap, because
    /// an omitted `version` is `VERSION_0`, under which `engineType` is
    /// read as a *copy engine instance* rather than as an engine type.
    /// Instance 9 is not CE0; it is off the end of the copy engines on
    /// this part. `VERSION_1` is the one that reads the field the way
    /// the device info table reports it.
    pub mod copy_engine {
        pub const VERSION: usize = 0;
        pub const ENGINE_TYPE: usize = 4;
        pub const BYTES: usize = 8;

        /// Interpret `engineType` as a copy engine instance.
        pub const VERSION_0: u32 = 0;
        /// Interpret `engineType` as an `NV2080_ENGINE_TYPE` ordinal,
        /// which is what this driver has.
        pub const VERSION_1: u32 = 1;

        pub fn build(out: &mut [u8], engine: u32) -> Option<usize> {
            if out.len() < BYTES {
                return None;
            }
            out[VERSION..VERSION + 4].copy_from_slice(&VERSION_1.to_le_bytes());
            out[ENGINE_TYPE..ENGINE_TYPE + 4]
                .copy_from_slice(&engine.to_le_bytes());
            Some(BYTES)
        }
    }

    /// `AMPERE_DMA_COPY_B` - a copy engine, the simplest thing that can
    /// be bound to a channel and asked to do work.
    pub const AMPERE_DMA_COPY_B: u32 = 0x0000_C7B5;
    /// `AMPERE_B` - the 3D class on a GA106. Not `0xC597`, which is
    /// `TURING_A`, and not `0xC697`, which is GA100 only.
    pub const AMPERE_B: u32 = 0x0000_C797;
    /// `AMPERE_COMPUTE_B`.
    pub const AMPERE_COMPUTE_B: u32 = 0x0000_C7C0;

    /// `NV2080_ENGINE_TYPE_COPY0`.
    pub const ENGINE_COPY0: u32 = 0x0000_0009;

    /// `NV_CHANNEL_ALLOC_PARAMS`, 360 bytes.
    ///
    /// Verified field by field against `alloc_channel.h`: two handles,
    /// a 64-bit offset at 8, two words, two handles, eight handles,
    /// eight 64-bit offsets at 64, four words, **four 24-byte memory
    /// descriptors at 144, 168, 192 and 216**, two words, two more
    /// descriptors, two words, and three arrays of 3, 3 and 8 words.
    ///
    /// The size is not ours to choose: `rpcRmApiAlloc_GSP` ignores the
    /// size it is passed and uses the one `resource_list.h` names for
    /// the class. For this class that is 360, so 360 is what goes out
    /// whatever the caller thinks.
    ///
    /// ## What the firmware throws away
    ///
    /// `hPhysChannelGroup`, `internalFlags`, both error-notifier
    /// descriptors, both process ids and all three crypto arrays are
    /// cleared by `kchannelConstruct_IMPL` before anything reads them.
    /// The four descriptors above are not in that list and survive -
    /// consistent with them being exactly what the firmware's own
    /// `_kchannelDescribeMemDescsFromParams` reads.
    ///
    /// So they are sent as zero and the error reporting comes from the
    /// `RC_TRIGGERED` and `OS_ERROR_LOG` events instead, which arrive
    /// on the queue this driver already drains.
    pub mod channel {
        pub const HOBJECT_ERROR: usize = 0;
        pub const HOBJECT_BUFFER: usize = 4;
        pub const GPFIFO_OFFSET: usize = 8;
        pub const GPFIFO_ENTRIES: usize = 16;
        pub const FLAGS: usize = 20;
        pub const HCONTEXT_SHARE: usize = 24;
        pub const HVASPACE: usize = 28;
        pub const HUSERD_MEMORY: usize = 32;
        pub const USERD_OFFSET: usize = 64;
        pub const ENGINE_TYPE: usize = 128;
        pub const CID: usize = 132;
        pub const SUBDEVICE_ID: usize = 136;
        pub const HOBJECT_ECC_ERROR: usize = 140;
        pub const INSTANCE_MEM: usize = 144;
        pub const USERD_MEM: usize = 168;
        pub const RAMFC_MEM: usize = 192;
        pub const MTHDBUF_MEM: usize = 216;
        pub const HPHYS_CHANNEL_GROUP: usize = 240;
        pub const INTERNAL_FLAGS: usize = 244;
        pub const ERROR_NOTIFIER_MEM: usize = 248;
        pub const ECC_ERROR_NOTIFIER_MEM: usize = 272;
        pub const PROCESS_ID: usize = 296;
        pub const SUB_PROCESS_ID: usize = 300;
        pub const ENCRYPT_IV: usize = 304;
        pub const DECRYPT_IV: usize = 316;
        pub const HMAC_NONCE: usize = 328;
        pub const BYTES: usize = 360;

        /// The channel id the host is dictating, encoded into `flags`.
        ///
        /// The host has to choose it, because `ALLOC_CHANNEL` does not
        /// hand one back - the reference driver accepts a channel-id
        /// argument on that RPC and discards it. So the id travels in
        /// the flags word instead:
        ///
        /// ```text
        /// USERD_INDEX_VALUE       10:8   id % 8
        /// USERD_INDEX_FIXED       11:11  0 - the firmware asserts this
        /// USERD_INDEX_PAGE_VALUE  20:12  id / 8
        /// USERD_INDEX_PAGE_FIXED  21:21  1
        /// ```
        ///
        /// `CHANNEL_TYPE` in bits 1:0 must be `PHYSICAL`, which is zero
        /// and is hard-asserted.
        pub fn flags_for(channel_id: u32) -> u32 {
            ((channel_id % 8) << 8) | ((channel_id / 8) << 12) | (1 << 21)
                | PRIVILEGED
        }

        /// `NVOS04_FLAGS_PRIVILEGED_CHANNEL`, bit 5. The reference
        /// driver sets it on its own kernel-made channels, and ours are
        /// nothing else.
        pub const PRIVILEGED: u32 = 1 << 5;

        /// `internalFlags`: the word that cost two firmware assertions
        /// a boot. It is not reserved at all - it encodes PRIVILEGE in
        /// bits 1:0 (USER 0, ADMIN 1, KERNEL 2) and the two error
        /// notifier types in 3:2 and 5:4, where **zero means UNKNOWN,
        /// not none** - NONE is 1. A zero word therefore declares both
        /// notifier types unknown, and the firmware's construct path
        /// asserts on each (kernel_channel.c:556-557, "error context
        /// types should be set on all RM configurations") while still
        /// returning NV_OK. Admin privilege, no notifier, no ECC
        /// notifier: 1 | (1 << 2) | (1 << 4).
        pub const INTERNAL_ADMIN_NO_NOTIFIERS: u32 = 0x15;

        /// Everything the firmware has to be told to build a channel.
        ///
        /// A struct rather than fourteen arguments, because every one of
        /// these is an address or a handle and transposing two of them
        /// would build a channel pointed at the wrong memory - which the
        /// firmware would accept and the GPU would fault on later,
        /// somewhere else.
        pub struct Setup {
            /// The address space the channel reads through.
            pub vaspace: u32,
            /// Where the GPU will see the GPFIFO ring. A *virtual*
            /// address, in that space.
            pub ring_va: u64,
            /// How many eight-byte entries the ring holds.
            pub ring_entries: u32,
            /// The instance block, in the card's own memory, physical.
            pub instance_at: u64,
            /// USERD, in host memory, physical.
            pub userd_at: u64,
            /// The fault method buffer, in host memory, physical.
            pub method_at: u64,
            /// How big the firmware said that buffer must be.
            pub method_bytes: u64,
            /// Which engine, as an `NV2080_ENGINE_TYPE_*`.
            pub engine: u32,
            /// The channel id, which the host chooses.
            pub id: u32,
        }

        /// How big an instance block is.
        pub const INSTANCE_BYTES: u64 = 4096;

        /// How much of it is RAMFC. The reference driver describes the
        /// RAMFC region as exactly these 512 bytes at the block's base,
        /// not the whole page, and the firmware builds the channel's
        /// state from what the descriptor says.
        pub const RAMFC_BYTES: u64 = 0x200;

        /// USERD is 512 bytes, and the firmware is told so.
        pub const USERD_BYTES: u64 = 512;

        /// Lay out `NV_CHANNEL_ALLOC_PARAMS`.
        ///
        /// ## What is deliberately zero
        ///
        /// - `hObjectError`, `hObjectEccError` and both notifier
        ///   descriptors. The header marks the last two reserved, and
        ///   an error notifier is a context DMA this driver has no way
        ///   to make yet. A channel without one still runs; it just
        ///   reports its faults through `RC_TRIGGERED` on the message
        ///   queue instead, which this driver already reads.
        /// - `hContextShare`. `resource_list.h` lists `Device` itself
        ///   as a legal parent for `AMPERE_CHANNEL_GPFIFO_A`, so no
        ///   channel group and no context share is needed for one
        ///   channel. That is worth stating because the obvious reading
        ///   of NVIDIA's own driver - which always makes a TSG - is
        ///   that a group is mandatory. It is not.
        /// - `hUserdMemory[0]` and `userdOffset[0]`. The header says
        ///   the handle is ignored when it is zero, and USERD then
        ///   comes from the `userdMem` descriptor instead - which is
        ///   what a GSP client has to use, having no memory object to
        ///   name.
        /// - `cid`, `subDeviceId`, `hPhysChannelGroup`,
        ///   `internalFlags`, the process ids, and the three
        ///   confidential-computing fields.
        ///
        /// ## RAMFC
        ///
        /// `ramfcMem` points at the **same page** as `instanceMem`.
        /// RAMFC lives in the first 512 bytes of the instance block
        /// rather than in an allocation of its own, so two descriptors
        /// naming one address is correct here and not a copy-paste.
        pub fn build(out: &mut [u8], s: &Setup) -> Option<usize> {
            use super::memdesc;
            if out.len() < BYTES {
                return None;
            }
            for b in out[..BYTES].iter_mut() {
                *b = 0;
            }
            let word = |out: &mut [u8], at: usize, v: u32| {
                out[at..at + 4].copy_from_slice(&v.to_le_bytes());
            };
            let long = |out: &mut [u8], at: usize, v: u64| {
                out[at..at + 8].copy_from_slice(&v.to_le_bytes());
            };

            long(out, GPFIFO_OFFSET, s.ring_va);
            word(out, GPFIFO_ENTRIES, s.ring_entries);
            word(out, FLAGS, flags_for(s.id));
            word(out, HVASPACE, s.vaspace);
            word(out, ENGINE_TYPE, s.engine);
            word(out, INTERNAL_FLAGS, INTERNAL_ADMIN_NO_NOTIFIERS);

            // The card's own memory, uncached: the GPU reaches these
            // physically and nothing on the host caches them.
            memdesc::put(out, INSTANCE_MEM, s.instance_at, INSTANCE_BYTES,
                         memdesc::FBMEM, memdesc::UNCACHED);
            memdesc::put(out, RAMFC_MEM, s.instance_at, RAMFC_BYTES,
                         memdesc::FBMEM, memdesc::UNCACHED);
            // Host memory. USERD uncached because the processor writes
            // GPPut into it to say "look now" - a write-combine buffer
            // holding that one word is the whole bug.
            memdesc::put(out, USERD_MEM, s.userd_at, USERD_BYTES,
                         memdesc::SYSMEM, memdesc::UNCACHED);
            // The method buffer is only ever read by the card after a
            // fault, so it may be cached on the host side.
            memdesc::put(out, MTHDBUF_MEM, s.method_at, s.method_bytes,
                         memdesc::SYSMEM, memdesc::CACHED);
            Some(BYTES)
        }

        /// `NVA06F_CTRL_CMD_BIND` - name the engine before scheduling.
        ///
        /// The header says this "alleviates the need to call
        /// GPFIFO_SCHEDULE after objects have been allocated", and in
        /// exchange requires the caller to know which engine it wants.
        /// We do: the device info table named the copy engines and
        /// their runlists.
        pub const BIND: u32 = 0xa06f_0104;
        /// `NVA06F_CTRL_BIND_PARAMS` - one word, the engine type.
        pub const BIND_BYTES: usize = 4;

        pub fn bind_params(out: &mut [u8], engine: u32) -> Option<usize> {
            if out.len() < BIND_BYTES {
                return None;
            }
            out[..4].copy_from_slice(&engine.to_le_bytes());
            Some(BIND_BYTES)
        }

        /// `NVA06F_CTRL_CMD_GPFIFO_SCHEDULE` - put it on the runlist.
        pub const SCHEDULE: u32 = 0xa06f_0103;
        /// `NVA06F_CTRL_GPFIFO_SCHEDULE_PARAMS` - two `NvBool`, which
        /// is to say **two bytes**, not two words. `NvBool` is a byte
        /// and the struct has no padding, so a four-byte `paramsSize`
        /// would describe a structure the firmware does not have.
        pub const SCHEDULE_BYTES: usize = 2;

        pub fn schedule_params(out: &mut [u8], enable: bool) -> Option<usize> {
            if out.len() < SCHEDULE_BYTES {
                return None;
            }
            out[0] = u8::from(enable);
            // `bSkipSubmit` false: let the firmware do the submit it
            // would normally do.
            out[1] = 0;
            Some(SCHEDULE_BYTES)
        }
    }

    /// `FERMI_VASPACE_A` - an address space for the card to see memory
    /// through.
    ///
    /// The first object on the only road to running code: a VA space,
    /// then a channel group, then a channel, then an engine. Nothing
    /// executes without one.
    ///
    /// It carries no RPC flag in `resource_list.h`, and that is the
    /// trap worth naming. Filtering the class table by RPC flag was how
    /// this driver chose `NV20_SUBDEVICE_DIAG` as a control - correct
    /// for that purpose - but it is the wrong filter for finding what
    /// to build next, because the classes that matter RPC from their
    /// **own constructors** rather than through the table.
    /// `vaspace_api.c` reaches `GSP_RM_ALLOC` directly. Filter by the
    /// flag and you get a debugger, a profiler, an I2C controller and
    /// the display stack; everything on the path to a running program
    /// is invisible.
    ///
    /// So this goes through the same door already proven on the metal -
    /// function 103, under a client, device and subdevice this driver
    /// made and whose control call returned the right answer. The only
    /// new variable is whether the firmware will build a stateful,
    /// engine-backed object for us, which a parameterless diagnostic
    /// shim does not establish.
    pub const FERMI_VASPACE_A: u32 = 0x0000_90f1;

    /// `NV_VASPACE_ALLOCATION_PARAMETERS`, 48 bytes.
    ///
    /// ```c
    /// NvU32 index;             //  0
    /// NvV32 flags;             //  4
    /// NvU64 vaSize;            //  8, aligned 8
    /// NvU64 vaStartInternal;   // 16
    /// NvU64 vaLimitInternal;   // 24
    /// NvU32 bigPageSize;       // 32
    /// NvU64 vaBase;            // 40, aligned 8 - so 36 is padding
    /// ```
    ///
    /// **`vaBase` and `vaSize` are `[in, out]`.** Send them zero and
    /// the firmware fills in the base and size it actually chose, which
    /// is the same class of evidence as `limit == size - 1`: a reply it
    /// had no reason to make self-consistent unless it parsed the
    /// structure. That is what makes this worth sending rather than
    /// merely possible to send.
    pub mod vaspace {
        pub const INDEX: usize = 0;
        pub const FLAGS: usize = 4;
        pub const VA_SIZE: usize = 8;
        pub const VA_START_INTERNAL: usize = 16;
        pub const VA_LIMIT_INTERNAL: usize = 24;
        pub const BIG_PAGE_SIZE: usize = 32;
        pub const VA_BASE: usize = 40;
        pub const BYTES: usize = 48;

        /// `NV_VASPACE_ALLOCATION_INDEX_GPU_NEW` - make a new one.
        pub const NEW: u32 = 0x00;
        /// `NV_VASPACE_ALLOCATION_FLAGS_NONE`.
        pub const NO_FLAGS: u32 = 0x0000_0000;
        /// `NV_VASPACE_ALLOCATION_FLAGS_IS_FLA`, bit 9, which must stay
        /// clear: `vaspace_api.c` suppresses the RPC entirely when it
        /// is set, so a mistake here produces a local success, no wire
        /// traffic, and nothing to notice.
        pub const IS_FLA: u32 = 1 << 9;

        /// `NV_VASPACE_ALLOCATION_FLAGS_SHARED_MANAGEMENT`, bit 2.
        ///
        /// The flag that decides who owns the page tables, and the one
        /// this driver got wrong by not setting it. With it clear - as
        /// the first address space was allocated - the firmware owns
        /// every level, and the only way to get a host page mapped is
        /// to ask the firmware to map it. With it set, the range
        /// `vaBase..vaSize` stays the firmware's and **everything
        /// outside that range is the host's**, page tables included.
        ///
        /// `nvos.h` spells out the handover in four steps: the firmware
        /// makes a page directory, the host may replace it with its own
        /// through `NV0080_CTRL_CMD_DMA_SET_PAGE_DIRECTORY` (which
        /// copies the firmware's entries across), the host may replace
        /// it again, and the host may hand it back with
        /// `UNSET_PAGE_DIRECTORY`.
        ///
        /// The constraint to watch is the alignment: the firmware's
        /// range "must be aligned to a top-level PDE's VA coverage",
        /// and on this part the root level has **two bits** - four
        /// entries of 2^47 each. So the split is coarse: 128 TiB at a
        /// time, and any host address has to be above the firmware's
        /// range rather than merely somewhere high.
        pub const SHARED_MANAGEMENT: u32 = 1 << 2;

        /// `NV_VASPACE_ALLOCATION_FLAGS_IS_EXTERNALLY_OWNED`, bit 3.
        ///
        /// "RM will not own the pagetables for this vaspace." Stronger
        /// than shared management and, for our purpose, probably worse:
        /// `SET_PAGE_DIRECTORY` documents that the address space "must
        /// have been created in SHARED_MANAGEMENT mode", so this flag
        /// takes away the firmware's tables without obviously
        /// providing a door to hand ours over.
        pub const IS_EXTERNALLY_OWNED: u32 = 1 << 3;

        /// `NV_VASPACE_ALLOCATION_FLAGS_ALLOW_ZERO_ADDRESS`, bit 8.
        /// Needed if the firmware's range is to start at zero, since
        /// zero is otherwise reserved to mean a null pointer.
        pub const ALLOW_ZERO_ADDRESS: u32 = 1 << 8;

        /// A top-level PDE's VA coverage: the root level consumes two
        /// bits at shift 47, so one entry covers 2^47.
        pub const TOP_PDE_COVERAGE: u64 = 1 << 47;

        /// Everything zero but the index and the flags: no size or
        /// base asked for, and a big page size of zero which the header
        /// says means the system default - 64 KiB on this part,
        /// matching `nvmmu::BIG_PAGE`.
        ///
        /// The flags are the caller's because they are the design
        /// decision: zero makes an address space whose page tables the
        /// firmware owns and which this driver can never put a mapping
        /// into, since there is no map RPC on this part and no memory
        /// objects in this firmware. `IS_EXTERNALLY_OWNED` makes one
        /// whose page tables are ours, handed over through
        /// `SET_PAGE_DIRECTORY` - which is the actual division of
        /// labour in NVIDIA's own GSP mode: the host writes every PDE
        /// and PTE, the firmware only programs instance blocks from
        /// the root it was told about.
        pub fn build(out: &mut [u8], flags: u32) -> Option<usize> {
            if out.len() < BYTES {
                return None;
            }
            for b in out[..BYTES].iter_mut() {
                *b = 0;
            }
            out[INDEX..INDEX + 4].copy_from_slice(&NEW.to_le_bytes());
            out[FLAGS..FLAGS + 4].copy_from_slice(&flags.to_le_bytes());
            Some(BYTES)
        }

        pub fn long(reply: &[u8], at: usize) -> Option<u64> {
            if reply.len() < at + 8 {
                return None;
            }
            Some(u64::from_le_bytes(reply[at..at + 8].try_into().ok()?))
        }
        pub fn word(reply: &[u8], at: usize) -> Option<u32> {
            if reply.len() < at + 4 {
                return None;
            }
            Some(u32::from_le_bytes(reply[at..at + 4].try_into().ok()?))
        }
    }

    /// `NV01_MEMORY_LOCAL_USER` - a piece of the card's own memory.
    pub const NV01_MEMORY_LOCAL_USER: u32 = 0x0040;
    /// `NV01_MEMORY_SYSTEM` - a piece of the host's, lent to the card.
    pub const NV01_MEMORY_SYSTEM: u32 = 0x003E;

    /// `NV_MEMORY_ALLOCATION_PARAMS`, for either memory class.
    ///
    /// Eleven words, then the eight-byte members, then four more
    /// words:
    ///
    /// ```c
    /// NvU32 owner;  NvU32 type;   NvU32 flags;      //  0  4  8
    /// NvU32 width;  NvU32 height; NvS32 pitch;      // 12 16 20
    /// NvU32 attr;   NvU32 attr2;                    // 24 28
    /// NvU32 format; NvU32 comprCovg; NvU32 zcullCovg; // 32 36 40
    /// NvU64 rangeLo, rangeHi;                       // 48 56
    /// NvU64 size, alignment, offset, limit;         // 64 72 80 88
    /// NvP64 address;                                // 96
    /// NvU32 ctagOffset; NvHandle hVASpace;          // 104 108
    /// NvU32 internalflags; NvU32 tag;               // 112 116
    /// ```
    ///
    /// Eleven words reach 44, `NV_ALIGN_BYTES(8)` on `rangeLo` pads to
    /// 48, seven eight-byte members reach 104, four words reach 120,
    /// and 120 is already a multiple of eight. **120 bytes.**
    ///
    /// Several of these are `[IN/OUT]`: `pitch`, `attr`, `attr2`,
    /// `format`, `comprCovg`, `size` and `offset` are requests on the
    /// way in and answers on the way out, which is what makes this
    /// allocation checkable rather than merely accepted.
    pub mod memory {
        pub const OWNER: usize = 0;
        pub const TYPE: usize = 4;
        pub const FLAGS: usize = 8;
        pub const WIDTH: usize = 12;
        pub const HEIGHT: usize = 16;
        pub const PITCH: usize = 20;
        pub const ATTR: usize = 24;
        pub const ATTR2: usize = 28;
        pub const FORMAT: usize = 32;
        pub const COMPR_COVG: usize = 36;
        pub const ZCULL_COVG: usize = 40;
        pub const RANGE_LO: usize = 48;
        pub const RANGE_HI: usize = 56;
        pub const SIZE: usize = 64;
        pub const ALIGNMENT: usize = 72;
        pub const OFFSET: usize = 80;
        pub const LIMIT: usize = 88;
        pub const ADDRESS: usize = 96;
        pub const CTAG_OFFSET: usize = 104;
        pub const HVASPACE: usize = 108;
        pub const INTERNAL_FLAGS: usize = 112;
        pub const TAG: usize = 116;
        pub const BYTES: usize = 120;

        /// `NVOS32_TYPE_IMAGE`, which is the ordinary surface type and
        /// is zero.
        pub const TYPE_IMAGE: u32 = 0;

        /// `NVOS32_ATTR_PHYSICALITY_CONTIGUOUS` in bits 28:27.
        ///
        /// Contiguous because the first allocation this driver makes
        /// should be the one with the fewest moving parts: a
        /// discontiguous allocation is a list of pages and needs a page
        /// table to be of any use.
        pub const ATTR_CONTIGUOUS: u32 = 2 << 27;
        /// `NVOS32_ATTR_LOCATION_VIDMEM` in bits 26:25, which is zero -
        /// written out because a zero that means something is worth
        /// naming.
        pub const ATTR_VIDMEM: u32 = 0 << 25;
        /// `NVOS32_ATTR_FORMAT_PITCH` in bits 17:16, also zero.
        pub const ATTR_PITCH: u32 = 0 << 16;

        /// What comes back.
        pub fn read(reply: &[u8], at: usize) -> Option<u64> {
            if reply.len() < at + 8 {
                return None;
            }
            Some(u64::from_le_bytes(reply[at..at + 8].try_into().ok()?))
        }
        pub fn word(reply: &[u8], at: usize) -> Option<u32> {
            if reply.len() < at + 4 {
                return None;
            }
            Some(u32::from_le_bytes(reply[at..at + 4].try_into().ok()?))
        }
    }

    /// `NV0080_ALLOC_PARAMETERS`, the device's.
    ///
    /// ```c
    /// NvU32    deviceId;         // 0
    /// NvHandle hClientShare;     // 4
    /// NvHandle hTargetClient;    // 8
    /// NvHandle hTargetDevice;    // 12
    /// NvV32    flags;            // 16
    /// NvU64    vaSpaceSize;      // 24, aligned 8
    /// NvU64    vaStartInternal;  // 32
    /// NvU64    vaLimitInternal;  // 40
    /// NvV32    vaMode;           // 48
    /// ```
    ///
    /// Everything zero but `deviceId` asks for the default: no shared
    /// address space, no target to inherit from, and the firmware's own
    /// choice of virtual address range.
    pub mod device {
        pub const DEVICE_ID: usize = 0;
        pub const BYTES: usize = 56;

        pub fn build(out: &mut [u8], device_id: u32) -> Option<usize> {
            if out.len() < BYTES {
                return None;
            }
            for b in out[..BYTES].iter_mut() {
                *b = 0;
            }
            out[DEVICE_ID..DEVICE_ID + 4]
                .copy_from_slice(&device_id.to_le_bytes());
            Some(BYTES)
        }
    }

    /// `NV2080_ALLOC_PARAMETERS`: one word, and that word is zero on a
    /// card with one GPU in it.
    pub mod subdevice {
        pub const BYTES: usize = 4;

        pub fn build(out: &mut [u8], which: u32) -> Option<usize> {
            if out.len() < BYTES {
                return None;
            }
            out[..BYTES].copy_from_slice(&which.to_le_bytes());
            Some(BYTES)
        }
    }
}

pub mod crashcat {
    /// `NV_PFALCON_FALCON_DEBUGINFO`, which is the wayfinder.
    pub const WAYFINDER: u64 = 0x094;

    /// `NV_CRASHCAT_SIGNATURE`, in the bottom sixteen bits.
    pub const SIGNATURE: u32 = 0xDEAD;

    pub fn signature(wfl0: u32) -> u32 {
        wfl0 & 0xFFFF
    }
    pub fn published(wfl0: u32) -> bool {
        signature(wfl0) == SIGNATURE
    }
    pub fn version(wfl0: u32) -> u32 {
        (wfl0 >> 16) & 0xF
    }
    /// Which group of scratch registers the next level is in. Zero is
    /// `NV_CRASHCAT_SCRATCH_GROUP_ID_NONE`.
    pub fn next_level_in(wfl0: u32) -> u32 {
        (wfl0 >> 20) & 0x7
    }
    pub fn group_name(id: u32) -> &'static str {
        match id {
            0 => "none",
            1 => "A", 2 => "B", 3 => "C", 4 => "D", 5 => "E", 6 => "F",
            7 => "implementation defined",
            _ => "out of range",
        }
    }
}

/// The card's own nanosecond clock.
///
/// `tmrSetCurrentTime` writes the wall clock here before the firmware
/// is loaded - the high half first, then the low half, because writing
/// the low half is what loads the pair. NVIDIA's own comment says the
/// real time of day is not really needed, so what matters is that it
/// is running and not that it is right.
///
/// These two addresses are **not** in the published headers, which
/// carry only `NV_PTIMER_ALARM_INTR` at 0x9140 for this block. They
/// are read and checked before anything is written to them: a clock
/// at this address will be counting nanoseconds, which is a thing that
/// can be confirmed by reading it twice. Writing a guessed address on
/// a card that is driving a display is how this work has agreed not to
/// behave.
pub mod ptimer {
    pub const TIME_0: u64 = 0x0000_9400;
    pub const TIME_1: u64 = 0x0000_9410;

    /// Put the two halves together. `TIME_0` is the low half.
    pub fn nanoseconds(lo: u32, hi: u32) -> u64 {
        ((hi as u64) << 32) | lo as u64
    }

    /// Whether a measured tick rate looks like a nanosecond clock.
    ///
    /// Generous either way: the host's own wait is only accurate to a
    /// few per cent, and the question being asked is "is this a clock
    /// at all", not "how fast is it".
    pub fn looks_like_nanoseconds(ticks: u64, over_us: u64) -> bool {
        if over_us == 0 || ticks == 0 {
            return false;
        }
        let want = over_us * 1000;
        ticks > want / 2 && ticks < want * 2
    }
}

pub mod gfw {
    /// `NV_PGC6_AON_SECURE_SCRATCH_GROUP_05(0)`, which NVIDIA's
    /// addendum also calls `GFW_BOOT`. The low eight bits count the
    /// card's own boot progress and `0xFF` means it finished.
    pub const BOOT_PROGRESS: u64 = 0x0011_8234;
    pub const COMPLETED: u32 = 0xFF;

    /// `NV_PGC6_BSI_SECURE_SCRATCH_14`. Bit 26 is the third stage of
    /// that boot handing off - which is the `0x04000000` at
    /// `0x1180f8` that this work had been carrying around as a
    /// number with no name.
    pub const BOOT_STAGE_3: u64 = 0x0011_80F8;
    pub const STAGE_3_DONE: u32 = 1 << 26;

    /// `NV_PGC6_AON_SECURE_SCRATCH_GROUP_03(0)`. How much memory the
    /// card's firmware was asked to protect, in units of four
    /// kilobytes, so `0x100` is a megabyte.
    pub const FRTS_WPR_SIZE: u64 = 0x0011_8214;

    /// Where the second write-protected region is, from the memory
    /// management unit itself. Published for Turing rather than
    /// Ampere, and NVIDIA's driver reads these same two addresses on
    /// an Ampere card - the Ampere code does not override the Turing
    /// implementation, which is as close to a statement that the
    /// address did not move as the source gets.
    pub const WPR2_LO: u64 = 0x001F_A824;
    pub const WPR2_HI: u64 = 0x001F_A828;

    /// The address a region register holds. The value lives in bits
    /// 31:4 and counts four-kilobyte pages, so it is shifted twice:
    /// down four to get the field, up twelve to get the address.
    pub fn region_address(reg: u32) -> u64 {
        ((reg >> 4) as u64) << 12
    }

    /// A size in four-kilobyte pages, as the FRTS request states it.
    pub fn frts_bytes(reg: u32) -> u64 {
        (reg & 0xFFFF) as u64 * 4096
    }
}

// ---- the microcode in the card's own ROM -------------------------------

/// FWSEC: the signed thing that has to run before the booter can.
///
/// The booter will not run until a write-protected region exists in the
/// card's memory, and nothing on this machine creates it. The system
/// firmware brings the card as far as its own GFW boot and stops; under
/// Windows the vendor's driver does the rest. The rest is this: run
/// FWSEC with the FRTS command, and FWSEC carves the region.
///
/// FWSEC is signed, and it does not have to be found anywhere - it is
/// in the ROM soldered to the board. `tools/fwsec.py` takes it out:
/// a 44-byte descriptor, three RSA-3072 signatures, and 59,648 bytes of
/// image whose instruction and data halves add up to exactly that.
///
/// How it is told what to do, which is the part that is not obvious.
/// The image's data half contains an application interface table. One
/// of its entries is a structure that announces itself with the ASCII
/// `DMAP`, and inside that structure is a command word and the offset
/// of a buffer for the command's arguments. Both are patched in system
/// memory, before the data is ever transferred to the card. The card
/// receives a microcode image that already knows what it is for.
pub mod fwsec {
    /// Build the write-protected region. There is also a command 0x19
    /// for secure boot, which this work has no use for.
    pub const CMD_FRTS: u32 = 0x15;
    /// The entry in the interface table that carries the command word.
    pub const ENTRY_DMEMMAPPER: u32 = 4;
    /// What that entry's structure says about itself: `DMAP`, as four
    /// ASCII bytes little-endian. Checking it is the difference between
    /// having found the structure and having found an offset.
    pub const DMAP: u32 = 0x5041_4D44;
    /// Put the region in the card's own memory, not in ours.
    pub const MEDIA_FB: u32 = 2;
    /// One megabyte, counted in four-kilobyte pages. This card's own
    /// firmware asked for exactly this, which is the only independent
    /// confirmation of the constant there is.
    pub const SIZE_1MB_IN_4K: u32 = 0x100;
    /// The flags word of the structure that tells FWSEC to read the
    /// video ROM itself rather than be handed it.
    pub const READ_VBIOS_FLAGS: u32 = 2;
    /// Where the result lands: VBIOS scratch index 0x0E, error code in
    /// the top half, zero meaning it worked.
    pub const RESULT_SCRATCH: u64 = 0x1400 + 0x0E * 4;

    /// A version 3 falcon microcode descriptor, as the ROM stores it.
    #[derive(Clone, Copy, Default)]
    pub struct Desc {
        pub stored_size: u32,
        /// Where in the data half the signature belongs.
        pub signature_at: u32,
        /// Where in the data half the interface table begins.
        pub interface_at: u32,
        pub imem_phys: u32,
        pub imem_bytes: u32,
        pub imem_virt: u32,
        pub dmem_phys: u32,
        pub dmem_bytes: u32,
        pub engine_mask: u32,
        pub ucode_id: u32,
        pub signatures: u32,
        /// Which microcode versions this image carries signatures for,
        /// as a bitmask. 0x7 on this card: versions 0, 1 and 2.
        pub signature_versions: u32,
    }

    impl Desc {
        /// Whether the descriptor accounts for the image it describes.
        ///
        /// The two loads have to add up to the stored size, with nothing
        /// over. On the production FWSEC in this card's ROM they do -
        /// 0xe100 of instructions and 0x800 of data make 0xe900 - and a
        /// descriptor read at a wrong offset does not pass this by
        /// accident.
        pub fn adds_up(&self) -> bool {
            self.stored_size != 0
                && self.imem_bytes.checked_add(self.dmem_bytes) == Some(self.stored_size)
                && self.signatures > 0
                && self.signature_at < self.dmem_bytes
        }

        /// Where the data half starts inside the image.
        pub fn data_at(&self) -> usize {
            self.imem_bytes as usize
        }
    }

    /// Read a descriptor out of the 44 bytes the extraction wrote.
    pub fn parse(bytes: &[u8]) -> Option<Desc> {
        if bytes.len() < 44 {
            return None;
        }
        let w = |n: usize| -> u32 {
            u32::from_le_bytes([bytes[n], bytes[n + 1], bytes[n + 2], bytes[n + 3]])
        };
        let h = |n: usize| -> u32 { u16::from_le_bytes([bytes[n], bytes[n + 1]]) as u32 };
        // The header word carries the version in its second byte. Only
        // version 3 is this layout; refusing anything else is cheaper
        // than reading a version 2 descriptor as though it were one.
        if (w(0) >> 8) & 0xFF != 3 {
            return None;
        }
        Some(Desc {
            stored_size: w(4),
            signature_at: w(8),
            interface_at: w(12),
            imem_phys: w(16),
            imem_bytes: w(20),
            imem_virt: w(24),
            dmem_phys: w(28),
            dmem_bytes: w(32),
            engine_mask: h(36),
            ucode_id: bytes[38] as u32,
            signatures: bytes[39] as u32,
            signature_versions: h(40),
        })
    }

    /// The 44 bytes FWSEC reads as its instructions.
    ///
    /// Two structures end to end. The first tells it to go and read the
    /// video ROM itself - version 1, its own size, no image handed over,
    /// flags of 2. The second describes the region to carve: version 1,
    /// its own size, where it goes in four-kilobyte pages, how big, and
    /// that it belongs in the card's memory.
    pub fn frts_command(region_at: u64) -> [u8; 44] {
        let mut out = [0u8; 44];
        let mut put = |n: usize, v: u32| {
            out[n..n + 4].copy_from_slice(&v.to_le_bytes());
        };
        // FWSECLIC_READ_VBIOS_DESC
        put(0, 1);                      // version
        put(4, 24);                     // size of this structure
        put(8, 0);                      // image offset, low
        put(12, 0);                     // image offset, high
        put(16, 0);                     // image size
        put(20, READ_VBIOS_FLAGS);
        // FWSECLIC_FRTS_REGION_DESC
        put(24, 1);                     // version
        put(28, 20);                    // size of this structure
        put(32, (region_at >> 12) as u32);
        put(36, SIZE_1MB_IN_4K);
        put(40, MEDIA_FB);
        out
    }

    /// Find the structure that carries the command word.
    ///
    /// The interface table is a four-byte header - version, header
    /// size, entry size, entry count - and then entries of an id and an
    /// offset. The one wanted has id 4. Returns where its structure
    /// begins in the data half, having checked that the structure says
    /// `DMAP`, because an offset that lands anywhere is not the same as
    /// an offset that lands on this.
    pub fn find_mapper(data: &[u8], interface_at: usize) -> Option<usize> {
        if interface_at + 4 > data.len() {
            return None;
        }
        let header_size = data[interface_at + 1] as usize;
        let entry_size = data[interface_at + 2] as usize;
        let count = data[interface_at + 3] as usize;
        if entry_size < 8 || count < 2 {
            return None;
        }
        for i in 0..count {
            let at = interface_at + header_size + i * entry_size;
            if at + 8 > data.len() {
                return None;
            }
            let id = u32::from_le_bytes([data[at], data[at + 1], data[at + 2], data[at + 3]]);
            let off = u32::from_le_bytes(
                [data[at + 4], data[at + 5], data[at + 6], data[at + 7]]) as usize;
            if id != ENTRY_DMEMMAPPER {
                continue;
            }
            if off + 0x40 > data.len() {
                return None;
            }
            let signature = u32::from_le_bytes(
                [data[off], data[off + 1], data[off + 2], data[off + 3]]);
            if signature != DMAP {
                return None;
            }
            return Some(off);
        }
        None
    }

    /// Byte offsets inside that structure, counted from its start.
    pub mod mapper {
        /// Where the arguments go, and how much room is there for them.
        pub const CMD_IN_OFFSET: usize = 0x08;
        pub const CMD_IN_SIZE: usize = 0x0C;
        /// The command word itself.
        pub const INIT_CMD: usize = 0x2C;
    }

    /// Where the protected region goes.
    ///
    /// The vendor takes the lowest of two addresses - where the video
    /// BIOS has locked memory, and where the VGA workspace begins -
    /// aligns down to 128 KiB, and puts the region immediately below.
    /// On this card the lock begins at 256 MiB, which is far below any
    /// workspace at the top of a six-gigabyte framebuffer, so the lock
    /// decides it and the framebuffer's size does not come into it.
    ///
    /// Takes the lock's raw register value rather than an address,
    /// because the caller reading that register is the caller that
    /// knows it was valid.
    /// Which of the carried signatures the boot rom will accept.
    ///
    /// The fuse is a thermometer: one bit set for each revocation, so
    /// the version in force is how many bits are set. This card reads
    /// 0x3, which is version two, and version two is the signature
    /// that ran - the other two were refused in a millisecond apiece.
    ///
    /// The walk over the version mask is NVIDIA's, from the FWSEC path
    /// in `kvbiosPrepareFwsecCmd_TU102`, and with every low bit of the
    /// mask set it comes out equal to the version. Their *booter* path
    /// uses a different rule - `count - 1 - version` - which would
    /// give zero here and be wrong. Two rules for two kinds of
    /// microcode, and the one that matches the microcode is the one
    /// that counts.
    ///
    /// An earlier version of this guessed the version was zero because
    /// the card looked new, and then read the fuse and still got it
    /// wrong by decoding the thermometer as a number.
    pub fn signature_for(fuse: u32, versions: u32, count: u32) -> Option<usize> {
        if count == 0 {
            return None;
        }
        let version = fuse.count_ones();
        let mut wanted = 1u32.checked_shl(version)?;
        let mut mask = versions;
        if wanted & mask == 0 {
            return None;
        }
        let mut index = 0usize;
        while wanted & mask & 1 == 0 {
            index += (mask & 1) as usize;
            mask >>= 1;
            wanted >>= 1;
        }
        if index < count as usize { Some(index) } else { None }
    }

    pub const ALIGNMENT: u64 = 128 * 1024;
    pub fn region_below(reserved_at: u64) -> u64 {
        let end = reserved_at & !(ALIGNMENT - 1);
        end.saturating_sub(SIZE_1MB_IN_4K as u64 * 4096)
    }
}

// ---- more than one of these engines ----------------------------------

/// Which microcontroller a sequence is talking to.
///
/// There are several of these falcons on the die and they are the same
/// part at different addresses. Until now everything here assumed the
/// firmware processor, because that was the only one being driven -
/// and then the booter turned out not to run on it. NVIDIA's own code
/// never had this problem: a `KernelFalcon` carries its three bases
/// and the sequence takes one as an argument, so the same bring-up
/// drives whichever engine it is handed.
///
/// Three bases, because a falcon's registers are in three places: its
/// own window, a second window one page up holding the boot ROM and
/// the RISC-V core, and the aperture block that says which memory its
/// transfers refer to.
#[derive(Clone, Copy)]
pub struct Engine {
    pub name: &'static str,
    pub base: u64,
    pub second: u64,
    pub fbif: u64,
}

/// The firmware processor. `NV_PGSP`, `NV_FALCON2_GSP_BASE`,
/// `NV_PGSP_FBIF_BASE`.
pub const GSP: Engine = Engine {
    name: "the firmware processor",
    base: 0x0011_0000,
    second: 0x0011_1000,
    fbif: 0x0011_0600,
};

/// The security processor, which is where the booter runs.
/// `NV_PSEC`, `NV_FALCON2_SEC_BASE`, `NV_PSEC_FBIF_BASE`.
///
/// `kgspExecuteBooterLoad_TU102` resets this one and runs the booter
/// on it, not on the firmware processor - the booter's whole job is to
/// set that processor up, so it cannot be the thing running it.
pub const SEC2: Engine = Engine {
    name: "the security processor",
    base: 0x0084_0000,
    second: 0x0084_1000,
    fbif: 0x0084_0600,
};

impl Engine {
    pub fn at(&self, off: u64) -> u64 {
        self.base + off
    }
    pub fn at_second(&self, off: u64) -> u64 {
        self.second + off
    }
    pub fn at_fbif(&self, off: u64) -> u64 {
        self.fbif + off
    }
}

/// The booter, as the published header describes it.
///
/// A different shape from the microcode in the video ROM, and worth
/// saying why rather than discovering it: the ROM's images carry a
/// version 3 falcon descriptor with its own field names, while the
/// booter is published as nine bare words plus three small files
/// beside it. Nothing about one tells you about the other.
pub mod booter_load {
    /// Nine words: the operating system's code and data, how many
    /// applications follow, and the first application's code and data.
    pub struct Header {
        pub os_code_at: u32,
        pub os_code_bytes: u32,
        pub os_data_at: u32,
        pub os_data_bytes: u32,
        pub apps: u32,
        pub app_code_at: u32,
        pub app_code_bytes: u32,
        pub app_data_at: u32,
        pub app_data_bytes: u32,
    }

    pub fn parse(bytes: &[u8]) -> Option<Header> {
        if bytes.len() < 36 {
            return None;
        }
        let w = |n: usize| -> u32 {
            u32::from_le_bytes([bytes[n * 4], bytes[n * 4 + 1],
                                bytes[n * 4 + 2], bytes[n * 4 + 3]])
        };
        Some(Header {
            os_code_at: w(0), os_code_bytes: w(1),
            os_data_at: w(2), os_data_bytes: w(3),
            apps: w(4),
            app_code_at: w(5), app_code_bytes: w(6),
            app_data_at: w(7), app_data_bytes: w(8),
        })
    }

    impl Header {
        /// Whether the header accounts for the image it describes.
        ///
        /// One application, and the data running to exactly the end.
        /// NVIDIA refuses anything but one application outright, so
        /// this does too.
        pub fn accounts_for(&self, image: usize) -> bool {
            self.apps == 1
                && self.os_data_at as usize + self.os_data_bytes as usize == image
                && self.app_code_at >= self.os_code_at
                && (self.app_code_at + self.app_code_bytes) as usize <= image
        }

        /// What the transfer needs, from `s_allocateUcodeFromBinArchive`.
        ///
        /// The instruction half is the *application's* code and it
        /// does not begin at instruction address zero - it is loaded
        /// at the offset it has in the image, which is also where
        /// execution starts. The data half is the *operating
        /// system's*, loaded at zero. Mixing those up puts the code a
        /// page out and sends the entry vector somewhere harmless.
        pub fn imem_bytes(&self) -> u32 { self.app_code_bytes }
        pub fn imem_at(&self) -> u32 { self.app_code_at }
        pub fn dmem_bytes(&self) -> u32 { self.os_data_bytes }
        pub fn data_at(&self) -> u32 { self.os_data_at }

        /// Where the signature belongs, from the patch location,
        /// which is an offset into the whole image and has to be made
        /// relative to the data half.
        pub fn signature_at(&self, patch_at: u32) -> Option<u32> {
            patch_at.checked_sub(self.os_data_at)
                .filter(|v| *v < self.os_data_bytes)
        }
    }
}

// ---- working out where everything goes --------------------------------

/// The layout of the card's memory that the booter is handed.
///
/// Worked out top down, the way `kgspPopulateWprMeta_TU102` does it:
/// start at the end of usable memory, take off the video BIOS's
/// workspace, then the write-protected region, then the boot binary,
/// then the firmware image, and whatever is left below that is heap.
/// Every boundary that has an alignment has it applied here rather
/// than assumed to fall out, because most of them do not.
pub struct Layout {
    pub fb_bytes: u64,
    pub vga_workspace_at: u64,
    pub vga_workspace_bytes: u64,
    pub reserved_at: u64,
    pub wpr_end: u64,
    pub frts_at: u64,
    pub frts_bytes: u64,
    pub boot_bin_at: u64,
    pub firmware_at: u64,
    pub heap_at: u64,
    pub heap_bytes: u64,
    pub wpr_start: u64,
    pub non_wpr_heap_at: u64,
    pub non_wpr_heap_bytes: u64,
    pub rsvd_start: u64,
}

/// A write-protected region begins on a 128 KiB boundary.
pub const WPR_ALIGNMENT: u64 = 0x2_0000;
/// The video BIOS's scratch space at the top of memory.
pub const VBIOS_WORKSPACE: u64 = 0x2_0000;
/// The smallest heap the firmware will accept. Below this it has
/// nowhere to put anything.
pub const MIN_HEAP: u64 = 64 << 20;

/// What to give it.
///
/// NVIDIA computes this from a per-architecture base, a per-gigabyte
/// term and a client allocation chunk, then clamps it between a
/// minimum and a maximum - and none of those four constants are in
/// any header they publish. So this is a choice rather than a
/// reproduction, and it is said plainly rather than dressed up as
/// their arithmetic: generous, a whole number of megabytes, and well
/// above the minimum. If the firmware wants a particular size it will
/// say so, and then this becomes a number read rather than picked.
pub const DEFAULT_HEAP: u64 = 128 << 20;

/// The heap outside the protected region. Same caveat as above.
pub const NON_WPR_HEAP: u64 = 16 << 20;

/// How much memory the card has, from the memory controller.
///
/// `NV_PFB_PRI_MMU_LOCAL_MEMORY_RANGE` at 0x100ce0 is not published,
/// and this decode is inferred rather than read: the low four bits
/// are a scale and the next six a magnitude, so the size in megabytes
/// is the magnitude shifted left by the scale. This card reads 0x307,
/// which is 48 shifted by 7 - 6144 MiB, and the part is a six
/// gigabyte 3060, which is the only reason to believe any of it.
///
/// Returns nothing rather than a guess when the answer is not
/// plausible, because a wrong size here puts the firmware somewhere
/// arbitrary in the card's memory.
pub fn usable_memory(range: u32) -> Option<u64> {
    if !crate::nvidia::answered(range) || range == 0 {
        return None;
    }
    let scale = (range & 0xF) as u32;
    let magnitude = ((range >> 4) & 0x3F) as u64;
    if magnitude == 0 || scale > 20 {
        return None;
    }
    let megabytes = magnitude.checked_shl(scale)?;
    // Between a quarter of a gigabyte and sixty-four. Anything
    // outside that is a decode that has gone wrong, not a card.
    if !(256..=65_536).contains(&megabytes) {
        return None;
    }
    Some(megabytes << 20)
}

impl Layout {
    /// Lay the card's memory out for a firmware image of this size.
    ///
    /// `reserved_at` is where the video BIOS's workspace begins, at
    /// the top of memory - the same number the FRTS step used, and it
    /// has to be the same number or the region already carved will not
    /// be where this says it is. Everything hangs downward from it:
    /// FRTS immediately below, then the boot binary, the firmware, the
    /// heap, the structure, and the heap outside the region - which is
    /// `gspFwRsvdStart`, and the firmware's convention is that its
    /// carveout runs from there to the end of memory. Hung from the
    /// top, that convention writes off ~170 MiB. Hung from the bottom,
    /// as the first nine GSP boots did, it wrote off 6071 of 6144.
    pub fn plan(fb_bytes: u64, reserved_at: u64, frts_at: u64, frts_bytes: u64,
                firmware_bytes: u64, boot_bin_bytes: u64) -> Option<Layout> {
        const MB: u64 = 1 << 20;
        let align_down = |v: u64, to: u64| v & !(to - 1);
        let align_up = |v: u64, to: u64| (v + to - 1) & !(to - 1);

        let vga_workspace_at = reserved_at;
        let wpr_end = align_down(reserved_at, WPR_ALIGNMENT);
        if frts_at + frts_bytes > wpr_end {
            return None;
        }

        // Downwards from the region: the boot binary on a page
        // boundary, then the firmware image on a 64 KiB one.
        let boot_bin_at = align_down(frts_at.checked_sub(boot_bin_bytes)?, 0x1000);
        let firmware_at = align_down(boot_bin_at.checked_sub(firmware_bytes)?, 0x10000);

        // And then the three that this had in the wrong order and at
        // the wrong alignment.
        //
        // The structure's own space is a whole megabyte - `ALIGN_UP64(
        // sizeof(*pWprMeta), MB)` - not the 256 bytes it occupies.
        // The heap is placed first, aligned down to a megabyte, and
        // the start of the protected region is derived *below* it;
        // this had the start first and put the heap 256 bytes above
        // it, which left every boundary from there down unaligned.
        // NVIDIA's comment says why the padding goes inside: so that
        // it sits in the protected region rather than in the gap
        // underneath it.
        let meta_bytes = align_up(wpr::BYTES as u64, MB);
        let heap_bytes = align_down(DEFAULT_HEAP, MB);
        let heap_at = align_down(firmware_at.checked_sub(heap_bytes)?, MB);
        let heap_bytes = align_down(firmware_at.checked_sub(heap_at)?, MB);
        if heap_bytes < MIN_HEAP {
            return None;
        }
        let wpr_start = heap_at.checked_sub(meta_bytes)?;
        let non_wpr_heap_bytes = align_up(NON_WPR_HEAP, MB);
        let non_wpr_heap_at = wpr_start.checked_sub(non_wpr_heap_bytes)?;

        Some(Layout {
            fb_bytes,
            vga_workspace_at,
            vga_workspace_bytes: fb_bytes - vga_workspace_at,
            reserved_at,
            wpr_end,
            frts_at,
            frts_bytes,
            boot_bin_at,
            firmware_at,
            heap_at,
            heap_bytes,
            wpr_start,
            non_wpr_heap_at,
            non_wpr_heap_bytes,
            rsvd_start: non_wpr_heap_at,
        })
    }

    /// Whether the layout describes a memory that could exist: every
    /// boundary in order, nothing overlapping, nothing past the end.
    pub fn holds_together(&self) -> bool {
        // The pre-scrubbed contract: at boot only the top 256 MiB of
        // memory is guaranteed scrubbed - "no memory outside of this
        // region may be used until the FW RM has scrubbed the
        // remainder", in the vendor's own words - so the whole
        // carveout must sit inside it. The bottom layout survived
        // outside this contract by luck; the check makes the contract
        // load-bearing.
        self.rsvd_start >= self.fb_bytes.saturating_sub(256 << 20)
            && self.rsvd_start <= self.non_wpr_heap_at
            && self.non_wpr_heap_at + self.non_wpr_heap_bytes <= self.wpr_start
            && self.wpr_start < self.heap_at
            && self.heap_at % (1 << 20) == 0
            && self.wpr_start % (1 << 20) == 0
            && self.non_wpr_heap_at % (1 << 20) == 0
            && self.firmware_at % 0x10000 == 0
            && self.boot_bin_at % 0x1000 == 0
            && self.wpr_end % WPR_ALIGNMENT == 0
            && self.heap_at + self.heap_bytes <= self.firmware_at
            && self.firmware_at < self.boot_bin_at
            && self.boot_bin_at <= self.frts_at
            && self.frts_at + self.frts_bytes <= self.wpr_end
            && self.wpr_end <= self.reserved_at
            && self.reserved_at <= self.fb_bytes
            && self.vga_workspace_at + self.vga_workspace_bytes == self.fb_bytes
    }

    /// Write the two hundred and fifty-six bytes the booter reads.
    ///
    /// The addresses of the firmware's page table, the boot binary and
    /// the signature are in our memory, not the card's, and are passed
    /// in because this does not own them.
    pub fn write_into(&self, out: &mut [u8], radix3_at: u64, radix3_bytes: u64,
                      boot_at: u64, boot_bytes: u64,
                      signature_at: u64, signature_bytes: u64) -> bool {
        if out.len() < wpr::BYTES {
            return false;
        }
        for b in out[..wpr::BYTES].iter_mut() {
            *b = 0;
        }
        let mut put = |at: usize, v: u64| {
            out[at..at + 8].copy_from_slice(&v.to_le_bytes());
        };
        put(wpr::MAGIC, wpr::MAGIC_VALUE);
        put(wpr::REVISION, wpr::REVISION_VALUE);
        put(wpr::RADIX3_ELF_ADDR, radix3_at);
        put(wpr::RADIX3_ELF_SIZE, radix3_bytes);
        put(wpr::BOOTLOADER_ADDR, boot_at);
        put(wpr::BOOTLOADER_SIZE, boot_bytes);
        put(wpr::SIGNATURE_ADDR, signature_at);
        put(wpr::SIGNATURE_SIZE, signature_bytes);
        put(wpr::FW_RSVD_START, self.rsvd_start);
        put(wpr::NON_WPR_HEAP_OFF, self.non_wpr_heap_at);
        put(wpr::NON_WPR_HEAP_SIZE, self.non_wpr_heap_bytes);
        put(wpr::WPR_START, self.wpr_start);
        put(wpr::HEAP_OFF, self.heap_at);
        put(wpr::HEAP_SIZE, self.heap_bytes);
        put(wpr::FW_OFF, self.firmware_at);
        put(wpr::BOOT_BIN_OFF, self.boot_bin_at);
        put(wpr::FRTS_OFF, self.frts_at);
        put(wpr::FRTS_SIZE, self.frts_bytes);
        put(wpr::WPR_END, self.wpr_end);
        put(wpr::FB_SIZE, self.fb_bytes);
        put(wpr::VGA_WORKSPACE_OFF, self.vga_workspace_at);
        put(wpr::VGA_WORKSPACE_SIZE, self.vga_workspace_bytes);
        put(wpr::BOOT_COUNT, 0);
        // `verified` is left at zero. The booter writes it.
        true
    }
}

/// Where each part of a radix3 buffer sits, in pages from its start.
///
/// One allocation holds all of it: three levels of table and then the
/// image itself. NVIDIA's working array has four entries for exactly
/// this reason - the fourth is the data, and treating the bottom level
/// of the table as though it were the data is the obvious way to get
/// this wrong.
pub struct Radix3Plan {
    /// Table pages at each level, outermost first.
    pub pages: [usize; 3],
    /// Pages of image.
    pub leaves: usize,
    /// Page offsets of each level and of the data.
    pub at: [usize; 4],
    /// Pages in the whole buffer.
    pub total: usize,
}

pub fn radix3_plan(bytes: usize) -> Option<Radix3Plan> {
    let (pages, leaves) = radix3_shape(bytes);
    // The outermost level has to be a single page. It is the address
    // handed to the card, and there is nowhere to put a second one.
    if pages[0] != 1 || leaves == 0 {
        return None;
    }
    let at = [
        0,
        pages[0],
        pages[0] + pages[1],
        pages[0] + pages[1] + pages[2],
    ];
    Some(Radix3Plan { pages, leaves, at, total: at[3] + leaves })
}

/// Build the table the card's own memory unit walks, over an image
/// copied into the same buffer.
///
/// `buffer` must be physically contiguous and begin at `phys`, which
/// is what makes the entries simple to compute: page *n* of the buffer
/// is at `phys + n * 4096`. NVIDIA's buffer is deliberately not
/// contiguous - the table exists precisely so it need not be - and
/// ours being contiguous changes nothing about the table, which still
/// has to be there and still has to be right.
///
/// Entries are bare physical addresses, eight bytes each, no valid bit
/// and no flags. A level's page holds five hundred and twelve of them.
///
/// Returns where the image ends up in the buffer, for a caller that
/// wants to check it.
pub fn radix3_build(phys: u64, buffer: &mut [u8], image: &[u8]) -> Option<Radix3Plan> {
    let plan = radix3_plan(image.len())?;
    let page = PAGE as usize;
    if buffer.len() < plan.total * page {
        return None;
    }

    // Every table page starts empty. A stale entry is a page the card
    // will read anyway.
    for b in buffer[..plan.at[3] * page].iter_mut() {
        *b = 0;
    }

    // The image, and the tail of its last page cleared so the card is
    // not handed whatever was in that memory before.
    let data_at = plan.at[3] * page;
    buffer[data_at..data_at + image.len()].copy_from_slice(image);
    for b in buffer[data_at + image.len()..plan.total * page].iter_mut() {
        *b = 0;
    }

    // Each level names the pages of the one below it, and the bottom
    // level names the pages of the image.
    let mut fill = |level: usize, first_page: usize, count: usize| {
        let base = plan.at[level] * page;
        for n in 0..count {
            let entry = base + n * 8;
            let address = phys + ((first_page + n) as u64) * PAGE as u64;
            buffer[entry..entry + 8].copy_from_slice(&address.to_le_bytes());
        }
    };
    fill(0, plan.at[1], plan.pages[1]);
    fill(1, plan.at[2], plan.pages[2]);
    fill(2, plan.at[3], plan.leaves);

    Some(plan)
}

// ---- the firmware's own bootloader ------------------------------------

/// The RISC-V bootloader that the booter installs, as linux-firmware
/// ships it.
///
/// Not a raw image. Three things end to end: a twenty-four byte
/// wrapper whose first word is 0x10de, an eighty-four word descriptor,
/// and then the image. The wrapper's own arithmetic checks out on this
/// card's file - data at 108 for 20,480 bytes is exactly its length -
/// and that agreement is what makes the rest of it trustworthy.
pub mod bootloader {
    /// NVIDIA's vendor id, used here as a file magic.
    pub const MAGIC: u32 = 0x10DE;

    pub struct Image {
        /// Where the image begins in the file, and how long it is.
        pub at: usize,
        pub bytes: usize,
        /// The version the firmware processor is told it is running,
        /// written to `FALCON_OS` after the booter has finished.
        pub app_version: u32,
        /// Offsets within the image, which is what the structure the
        /// booter reads wants - not addresses.
        pub code_at: u32,
        pub data_at: u32,
        pub manifest_at: u32,
        pub manifest_bytes: u32,
    }

    pub fn parse(file: &[u8]) -> Option<Image> {
        if file.len() < 24 {
            return None;
        }
        let w = |at: usize| -> u32 {
            u32::from_le_bytes([file[at], file[at + 1], file[at + 2], file[at + 3]])
        };
        if w(0) != MAGIC {
            return None;
        }
        let header_at = w(12) as usize;
        let data_at = w(16) as usize;
        let data_bytes = w(20) as usize;
        // The one check worth making on a file from a disk: it has to
        // account for its own length.
        if data_at.checked_add(data_bytes)? != file.len() {
            return None;
        }
        // Twenty-one words of descriptor, which is exactly the gap the
        // wrapper leaves before the image.
        if header_at + 84 > file.len() || header_at + 84 != data_at {
            return None;
        }
        let d = |n: usize| -> u32 { w(header_at + n * 4) };
        let image = Image {
            at: data_at,
            bytes: data_bytes,
            app_version: d(7),
            manifest_at: d(8),
            manifest_bytes: d(9),
            data_at: d(10),
            code_at: d(12),
        };
        // The monitor's code and data and the manifest all have to sit
        // inside the image they claim to be part of.
        let ends = [
            image.manifest_at + image.manifest_bytes,
            image.data_at + d(11),
            image.code_at + d(13),
        ];
        if ends.iter().any(|e| *e as usize > data_bytes) {
            return None;
        }
        Some(image)
    }
}

// ---- telling the firmware where to talk to us -------------------------

/// The regions the firmware is handed at boot.
///
/// A short array in system memory whose physical address goes into the
/// firmware processor's own mailboxes *before* the booter runs. Four
/// entries: three log buffers and the arguments, each tagged with up
/// to eight characters packed into a sixty-four bit word.
///
/// The ordering is not ours to choose. NVIDIA's comment is "LOGINIT
/// must be first for early init logging to work", which is the sort of
/// requirement that produces a firmware that boots and says nothing.
pub mod libos {
    /// `LibosMemoryRegionInitArgument`: a tag, an address, a size, and
    /// two bytes saying what kind of memory it is. Twenty-six bytes
    /// that the compiler pads to thirty-two.
    pub const ID8: usize = 0x00;
    pub const PA: usize = 0x08;
    pub const SIZE: usize = 0x10;
    pub const KIND: usize = 0x18;
    pub const LOC: usize = 0x19;
    pub const ENTRY_BYTES: usize = 0x20;

    pub const KIND_CONTIGUOUS: u8 = 1;
    pub const LOC_SYSMEM: u8 = 1;

    /// Pack a name into the tag the firmware matches on.
    ///
    /// `id = (id << 8) | c` over at most eight characters, which puts
    /// the first character in the most significant byte - the
    /// opposite of how eight ASCII bytes in memory would read.
    pub fn id8(name: &str) -> u64 {
        let mut id = 0u64;
        for c in name.bytes().take(8) {
            id = (id << 8) | c as u64;
        }
        id
    }

    /// Write one entry.
    pub fn entry(into: &mut [u8], n: usize, tag: &str, at: u64, bytes: u64) {
        let base = n * ENTRY_BYTES;
        into[base + ID8..base + ID8 + 8].copy_from_slice(&id8(tag).to_le_bytes());
        into[base + PA..base + PA + 8].copy_from_slice(&at.to_le_bytes());
        into[base + SIZE..base + SIZE + 8].copy_from_slice(&bytes.to_le_bytes());
        into[base + KIND] = KIND_CONTIGUOUS;
        into[base + LOC] = LOC_SYSMEM;
    }

    /// The three log buffers, in the order the firmware wants them,
    /// and how big each is on a release build.
    pub const LOGS: [(&str, u64); 3] = [
        ("LOGINIT", 0x10000),
        ("LOGINTR", 0x10000),
        ("LOGRM", 0x10000),
    ];
    /// And the arguments, which carry the queues.
    pub const ARGUMENTS: &str = "RMARGS";
}

/// The memory the two queues live in.
///
/// One block, laid out as NVIDIA lays it out: a page table, then the
/// command queue, then the status queue, each page aligned. The page
/// table names every page of the block including its own, which is
/// what lets the firmware map the whole thing from one address.
///
/// Two hundred and fifty-six kilobytes each way. That leaves sixty
/// three slots of four kilobytes in each queue once the first page has
/// been taken by the header, which is the number the ring arithmetic
/// at the top of this file was written against.
pub mod shared {
    use super::PAGE;

    pub const COMMAND_BYTES: u64 = 0x40000;
    pub const STATUS_BYTES: u64 = 0x40000;

    /// How the block is divided.
    pub struct Plan {
        pub entries: usize,
        pub table_bytes: u64,
        pub command_at: u64,
        pub status_at: u64,
        pub total: u64,
    }

    /// Worked out the way `_gspMsgQueueCalculateSize` does it: one
    /// entry per page of queue, then more entries for the pages those
    /// entries themselves need, then the table rounded up to a page so
    /// that the command queue starts aligned.
    pub fn plan() -> Plan {
        let page = PAGE as u64;
        let queues = COMMAND_BYTES + STATUS_BYTES;
        let mut entries = queues / page;
        entries += (entries * 8).div_ceil(page);
        let table_bytes = (entries * 8).div_ceil(page) * page;
        Plan {
            entries: entries as usize,
            table_bytes,
            command_at: table_bytes,
            status_at: table_bytes + COMMAND_BYTES,
            total: table_bytes + queues,
        }
    }

    /// Fill in the page table and both queue headers.
    ///
    /// The headers are deliberately minimal: a version, the size, how
    /// big an element is and how many there are, and where the other
    /// end's read pointer lives. Everything else is zero because
    /// nothing has been sent yet, and a queue that has had something
    /// written into it before the firmware has seen it is a queue the
    /// firmware will read garbage from.
    pub fn write_into(phys: u64, block: &mut [u8], plan: &Plan) -> bool {
        let page = PAGE as u64;
        if (block.len() as u64) < plan.total {
            return false;
        }
        for b in block[..plan.total as usize].iter_mut() {
            *b = 0;
        }

        // Every page of the block, named in order from its start.
        for n in 0..plan.entries {
            let at = n * 8;
            let address = phys + n as u64 * page;
            block[at..at + 8].copy_from_slice(&address.to_le_bytes());
        }

        // And a header at the front of the command queue only.
        //
        // The status queue is the firmware's transmit side and the
        // firmware writes its header, not us. NVIDIA zeroes the whole
        // block and calls `msgqTxCreate` on the command queue alone;
        // `GspStatusQueueInit` then spins in `msgqRxLink` waiting for
        // the other end to have run its own init on the status queue.
        //
        // The first version of this wrote a header into both, which
        // is the kind of helpful that stamps on the thing it is
        // waiting for. Leaving it zero is not an omission - it is how
        // the firmware's header is recognised when it appears.
        for (at, bytes) in [(plan.command_at, COMMAND_BYTES)] {
            let base = at as usize;
            let slots = (bytes / page - 1) as u32;
            let mut put = |off: usize, v: u32| {
                block[base + off..base + off + 4].copy_from_slice(&v.to_le_bytes());
            };
            put(super::tx::VERSION, 0);
            put(super::tx::SIZE, bytes as u32);
            put(super::tx::MSG_SIZE, PAGE);
            put(super::tx::MSG_COUNT, slots);
            put(super::tx::WRITE_PTR, 0);
            // `MSGQ_FLAGS_SWAP_RX`, which is what NVIDIA passes.
            //
            // The flag decides which side's memory holds which read
            // pointer. Swapped - and both ends have to set it for it
            // to take - our report of how much of the firmware's
            // queue we have read lives in *our* block, and the
            // firmware's report of how much of ours it has consumed
            // lives in *its*. A zero here was self-consistent, since
            // neither side would swap, but it was not the arrangement
            // the firmware is built and tested against, and it moved
            // the one number worth watching - the firmware's progress
            // through our queue - to the wrong address.
            put(super::tx::FLAGS, super::msgq::SWAP_RX);
            // The other end's read pointer sits immediately after this
            // header, and the elements start a whole page in.
            put(super::tx::RX_HDR_OFF, super::tx::BYTES as u32);
            put(super::tx::ENTRY_OFF, PAGE);
        }
        true
    }
}

// ---- saying something to the firmware ---------------------------------

/// Framing a command for the command queue.
///
/// An element is a whole number of four-kilobyte slots. The first
/// forty-eight bytes are the queue's own header - a tag and an
/// authentication buffer used only when the card is in confidential
/// mode, then a checksum, a sequence number and how many slots the
/// element occupies - and the remote procedure call's own header
/// follows at forty-eight.
///
pub mod send {
    use super::{element, rpc, PAGE};

    /// The word every call carries, which the far end checks first.
    ///
    /// `NV_VGPU_MSG_SIGNATURE_VALID`, and it is four characters:
    /// 0x43505256 is `VRPC` with the bytes in memory order. This was
    /// written down as unknown for a while - it is in none of the
    /// paths the rest of this work came from - and then turned up in
    /// `rpc_headers.h`, which is published like everything else here.
    pub const SIGNATURE: u32 = 0x4350_5256;

    /// Major three, minor zero, in the top two bytes.
    pub const HEADER_VERSION: u32 = 0x0300_0000;

    /// The first call the host makes, from `rpc_global_enums.h`.
    pub const SET_GUEST_SYSTEM_INFO: u32 = 1;
    /// And the event the firmware raises when it is ready to be used.
    pub const GSP_INIT_DONE: u32 = 0x1001;

    /// `NV_VGPU_MSG_FUNCTION_GSP_RM_ALLOC`, 103.
    ///
    /// The other door. `GSP_RM_CONTROL` asks the firmware questions
    /// about things that already exist; this one makes things. Every
    /// piece of a working GPU - memory, an address space, a channel, an
    /// engine - is an object allocated through here, and until this
    /// exists the card can be asked anything and given nothing to do.
    pub const GSP_RM_ALLOC: u32 = 103;

    /// `NV_VGPU_MSG_FUNCTION_FREE`, 10. The other half of it.
    pub const FREE: u32 = 10;

    /// `NV_VGPU_MSG_FUNCTION_UNLOADING_GUEST_DRIVER`, 47.
    ///
    /// Saying goodbye. One of only five functions nouveau ever sends,
    /// and the one this driver has never sent: every boot so far has
    /// gone straight from a working GSP-RM to `poweroff` with the
    /// firmware still running, the tree still armed and the host simply
    /// gone.
    ///
    /// `rpc_unloading_guest_driver_v1F_07` is three fields:
    ///
    /// ```c
    /// NvBool bInPMTransition;   // not a suspend
    /// NvBool bGc6Entering;      // not entering GC6 either
    /// NvU32  newLevel;          // and no power level to go to
    /// ```
    ///
    /// NVIDIA's own teardown sends `(NV_FALSE, NV_FALSE, 0)` -
    /// `kernel_gsp.c:2561` - which is what an ordinary driver unload
    /// looks like as opposed to a power transition. `NvBool` is one
    /// byte and `NvU32` is four aligned to four, so the body is eight
    /// bytes with two of padding after the two flags.
    pub const UNLOADING_GUEST_DRIVER: u32 = 47;

    /// Its parameters, built the way the reference driver builds them.
    pub mod unloading {
        pub const BYTES: usize = 8;
        pub const IN_PM_TRANSITION: usize = 0;
        pub const GC6_ENTERING: usize = 1;
        pub const NEW_LEVEL: usize = 4;

        /// An ordinary unload: not a power transition, not GC6.
        pub fn build(out: &mut [u8]) -> Option<usize> {
            if out.len() < BYTES {
                return None;
            }
            for b in out[..BYTES].iter_mut() {
                *b = 0;
            }
            Some(BYTES)
        }
    }

    /// The two that go in before the processor is started.
    ///
    /// Seventy-two and seventy-three, and the order is theirs: the
    /// machine first, then what to override about it.
    pub const GSP_SET_SYSTEM_INFO: u32 = 72;
    pub const SET_REGISTRY: u32 = 73;

    /// The one message that is not a notification but a job: a list
    /// of operations for the host to perform on the firmware's
    /// behalf, after which it halts until they are done.
    pub const GSP_RUN_CPU_SEQUENCER: u32 = 0x1002;

    /// Ask the firmware what card this is. The reply is
    /// `GspStaticConfigInfo` - the chip's name as a string, how much
    /// memory it has, its engines, and the three handles everything
    /// afterwards is addressed through.
    pub const GET_GSP_STATIC_INFO: u32 = 65;

    /// Call a control command on one of the firmware's objects. Every
    /// NV2080_CTRL_CMD_* goes through this one message.
    pub const GSP_RM_CONTROL: u32 = 76;

    /// What a result code means, for the ones worth naming.
    ///
    /// From `nvstatuscodes.h`. The point of having any of these is
    /// that a bare number in a log reads as an error whether or not
    /// it is one: `result 0x59` looked alarming and turns out to be
    /// `NV_ERR_OPERATING_SYSTEM` sitting in a field the host does not
    /// read for events.
    /// Every status code this firmware defines, all 133 of them.
    ///
    /// Transcribed from `nvstatuscodes.h` for 535.113.01 by a script,
    /// not by hand, because the hand-written version had ten entries
    /// and **nine of them named the wrong error**:
    ///
    /// ```text
    /// written            actually
    /// 0x01 GENERIC       BROKEN_FB
    /// 0x02 BROKEN_FB     BUFFER_TOO_SMALL
    /// 0x09 INVALID_ARGUMENT   DMA_MEM_NOT_UNLOCKED
    /// 0x1e INVALID_PARAM_STRUCT  INVALID_ADDRESS
    /// 0x29 NOT_SUPPORTED     INVALID_FLAGS
    /// 0x36 OBJECT_NOT_FOUND  INVALID_OBJECT_PARENT
    /// 0x55 TIMEOUT           NOT_READY
    /// 0x65 INVALID_STATE     TIMEOUT
    /// ```
    ///
    /// Only `0x59 NV_ERR_OPERATING_SYSTEM` was right, which is the one
    /// that happened to matter - the `GSP_INIT_DONE` result this driver
    /// spent a morning on - so that diagnosis stands. Every other
    /// status printed in every log of this driver has named a different
    /// error than the one that occurred.
    ///
    /// A wrong name beside a correct number is worse than no name: the
    /// number can be looked up, and the name stops the reader looking.
    /// So this is generated, and the only right way to extend it is to
    /// generate it again.
    /// `NV_VGPU_MSG_EVENT_GSP_SEND_USER_SHARED_DATA`. Named in
    /// `recv::name` since the first boot that saw one, and given a
    /// constant now that something branches on it.
    pub const GSP_SEND_USER_SHARED_DATA: u32 = 0x101b;

    /// What `GSP_SEND_USER_SHARED_DATA` is carrying.
    ///
    /// The body is `GspUserSharedData`, and on this release its only
    /// member is `gspAssertCount` - the firmware's running total of
    /// assertions it has tripped. The host's own handler for this event
    /// copies that word and does nothing else with it.
    ///
    /// Which makes it a free per-call channel: an increment says what
    /// the host just sent made something inside the firmware assert, and
    /// no increment says it was declined by a branch that returned
    /// cleanly. Those are different problems with different fixes, and
    /// nothing else in the interface distinguishes them.
    pub fn assert_count(body: &[u8]) -> Option<u32> {
        if body.len() < 4 {
            return None;
        }
        Some(u32::from_le_bytes(body[..4].try_into().ok()?))
    }

    pub fn result_name(code: u32) -> &'static str {
        match code {
            0x00000000 => "NV_OK",
            0x00000001 => "NV_ERR_BROKEN_FB",
            0x00000002 => "NV_ERR_BUFFER_TOO_SMALL",
            0x00000003 => "NV_ERR_BUSY_RETRY",
            0x00000004 => "NV_ERR_CALLBACK_NOT_SCHEDULED",
            0x00000005 => "NV_ERR_CARD_NOT_PRESENT",
            0x00000006 => "NV_ERR_CYCLE_DETECTED",
            0x00000007 => "NV_ERR_DMA_IN_USE",
            0x00000008 => "NV_ERR_DMA_MEM_NOT_LOCKED",
            0x00000009 => "NV_ERR_DMA_MEM_NOT_UNLOCKED",
            0x0000000a => "NV_ERR_DUAL_LINK_INUSE",
            0x0000000b => "NV_ERR_ECC_ERROR",
            0x0000000c => "NV_ERR_FIFO_BAD_ACCESS",
            0x0000000d => "NV_ERR_FREQ_NOT_SUPPORTED",
            0x0000000e => "NV_ERR_GPU_DMA_NOT_INITIALIZED",
            0x0000000f => "NV_ERR_GPU_IS_LOST",
            0x00000010 => "NV_ERR_GPU_IN_FULLCHIP_RESET",
            0x00000011 => "NV_ERR_GPU_NOT_FULL_POWER",
            0x00000012 => "NV_ERR_GPU_UUID_NOT_FOUND",
            0x00000013 => "NV_ERR_HOT_SWITCH",
            0x00000014 => "NV_ERR_I2C_ERROR",
            0x00000015 => "NV_ERR_I2C_SPEED_TOO_HIGH",
            0x00000016 => "NV_ERR_ILLEGAL_ACTION",
            0x00000017 => "NV_ERR_IN_USE",
            0x00000018 => "NV_ERR_INFLATE_COMPRESSED_DATA_FAILED",
            0x00000019 => "NV_ERR_INSERT_DUPLICATE_NAME",
            0x0000001a => "NV_ERR_INSUFFICIENT_RESOURCES",
            0x0000001b => "NV_ERR_INSUFFICIENT_PERMISSIONS",
            0x0000001c => "NV_ERR_INSUFFICIENT_POWER",
            0x0000001d => "NV_ERR_INVALID_ACCESS_TYPE",
            0x0000001e => "NV_ERR_INVALID_ADDRESS",
            0x0000001f => "NV_ERR_INVALID_ARGUMENT",
            0x00000020 => "NV_ERR_INVALID_BASE",
            0x00000021 => "NV_ERR_INVALID_CHANNEL",
            0x00000022 => "NV_ERR_INVALID_CLASS",
            0x00000023 => "NV_ERR_INVALID_CLIENT",
            0x00000024 => "NV_ERR_INVALID_COMMAND",
            0x00000025 => "NV_ERR_INVALID_DATA",
            0x00000026 => "NV_ERR_INVALID_DEVICE",
            0x00000027 => "NV_ERR_INVALID_DMA_SPECIFIER",
            0x00000028 => "NV_ERR_INVALID_EVENT",
            0x00000029 => "NV_ERR_INVALID_FLAGS",
            0x0000002a => "NV_ERR_INVALID_FUNCTION",
            0x0000002b => "NV_ERR_INVALID_HEAP",
            0x0000002c => "NV_ERR_INVALID_INDEX",
            0x0000002d => "NV_ERR_INVALID_IRQ_LEVEL",
            0x0000002e => "NV_ERR_INVALID_LIMIT",
            0x0000002f => "NV_ERR_INVALID_LOCK_STATE",
            0x00000030 => "NV_ERR_INVALID_METHOD",
            0x00000031 => "NV_ERR_INVALID_OBJECT",
            0x00000032 => "NV_ERR_INVALID_OBJECT_BUFFER",
            0x00000033 => "NV_ERR_INVALID_OBJECT_HANDLE",
            0x00000034 => "NV_ERR_INVALID_OBJECT_NEW",
            0x00000035 => "NV_ERR_INVALID_OBJECT_OLD",
            0x00000036 => "NV_ERR_INVALID_OBJECT_PARENT",
            0x00000037 => "NV_ERR_INVALID_OFFSET",
            0x00000038 => "NV_ERR_INVALID_OPERATION",
            0x00000039 => "NV_ERR_INVALID_OWNER",
            0x0000003a => "NV_ERR_INVALID_PARAM_STRUCT",
            0x0000003b => "NV_ERR_INVALID_PARAMETER",
            0x0000003c => "NV_ERR_INVALID_PATH",
            0x0000003d => "NV_ERR_INVALID_POINTER",
            0x0000003e => "NV_ERR_INVALID_REGISTRY_KEY",
            0x0000003f => "NV_ERR_INVALID_REQUEST",
            0x00000040 => "NV_ERR_INVALID_STATE",
            0x00000041 => "NV_ERR_INVALID_STRING_LENGTH",
            0x00000042 => "NV_ERR_INVALID_READ",
            0x00000043 => "NV_ERR_INVALID_WRITE",
            0x00000044 => "NV_ERR_INVALID_XLATE",
            0x00000045 => "NV_ERR_IRQ_NOT_FIRING",
            0x00000046 => "NV_ERR_IRQ_EDGE_TRIGGERED",
            0x00000047 => "NV_ERR_MEMORY_TRAINING_FAILED",
            0x00000048 => "NV_ERR_MISMATCHED_SLAVE",
            0x00000049 => "NV_ERR_MISMATCHED_TARGET",
            0x0000004a => "NV_ERR_MISSING_TABLE_ENTRY",
            0x0000004b => "NV_ERR_MODULE_LOAD_FAILED",
            0x0000004c => "NV_ERR_MORE_DATA_AVAILABLE",
            0x0000004d => "NV_ERR_MORE_PROCESSING_REQUIRED",
            0x0000004e => "NV_ERR_MULTIPLE_MEMORY_TYPES",
            0x0000004f => "NV_ERR_NO_FREE_FIFOS",
            0x00000050 => "NV_ERR_NO_INTR_PENDING",
            0x00000051 => "NV_ERR_NO_MEMORY",
            0x00000052 => "NV_ERR_NO_SUCH_DOMAIN",
            0x00000053 => "NV_ERR_NO_VALID_PATH",
            0x00000054 => "NV_ERR_NOT_COMPATIBLE",
            0x00000055 => "NV_ERR_NOT_READY",
            0x00000056 => "NV_ERR_NOT_SUPPORTED",
            0x00000057 => "NV_ERR_OBJECT_NOT_FOUND",
            0x00000058 => "NV_ERR_OBJECT_TYPE_MISMATCH",
            0x00000059 => "NV_ERR_OPERATING_SYSTEM",
            0x0000005a => "NV_ERR_OTHER_DEVICE_FOUND",
            0x0000005b => "NV_ERR_OUT_OF_RANGE",
            0x0000005c => "NV_ERR_OVERLAPPING_UVM_COMMIT",
            0x0000005d => "NV_ERR_PAGE_TABLE_NOT_AVAIL",
            0x0000005e => "NV_ERR_PID_NOT_FOUND",
            0x0000005f => "NV_ERR_PROTECTION_FAULT",
            0x00000060 => "NV_ERR_RC_ERROR",
            0x00000061 => "NV_ERR_REJECTED_VBIOS",
            0x00000062 => "NV_ERR_RESET_REQUIRED",
            0x00000063 => "NV_ERR_STATE_IN_USE",
            0x00000064 => "NV_ERR_SIGNAL_PENDING",
            0x00000065 => "NV_ERR_TIMEOUT",
            0x00000066 => "NV_ERR_TIMEOUT_RETRY",
            0x00000067 => "NV_ERR_TOO_MANY_PRIMARIES",
            0x00000068 => "NV_ERR_UVM_ADDRESS_IN_USE",
            0x00000069 => "NV_ERR_MAX_SESSION_LIMIT_REACHED",
            0x0000006a => "NV_ERR_LIB_RM_VERSION_MISMATCH",
            0x0000006b => "NV_ERR_PRIV_SEC_VIOLATION",
            0x0000006c => "NV_ERR_GPU_IN_DEBUG_MODE",
            0x0000006d => "NV_ERR_FEATURE_NOT_ENABLED",
            0x0000006e => "NV_ERR_RESOURCE_LOST",
            0x0000006f => "NV_ERR_PMU_NOT_READY",
            0x00000070 => "NV_ERR_FLCN_ERROR",
            0x00000071 => "NV_ERR_FATAL_ERROR",
            0x00000072 => "NV_ERR_MEMORY_ERROR",
            0x00000073 => "NV_ERR_INVALID_LICENSE",
            0x00000074 => "NV_ERR_NVLINK_INIT_ERROR",
            0x00000075 => "NV_ERR_NVLINK_MINION_ERROR",
            0x00000076 => "NV_ERR_NVLINK_CLOCK_ERROR",
            0x00000077 => "NV_ERR_NVLINK_TRAINING_ERROR",
            0x00000078 => "NV_ERR_NVLINK_CONFIGURATION_ERROR",
            0x00000079 => "NV_ERR_RISCV_ERROR",
            0x0000007a => "NV_ERR_FABRIC_MANAGER_NOT_PRESENT",
            0x0000007b => "NV_ERR_ALREADY_SIGNALLED",
            0x0000ffff => "NV_ERR_GENERIC",
            0x00010001 => "NV_WARN_HOT_SWITCH",
            0x00010002 => "NV_WARN_INCORRECT_PERFMON_DATA",
            0x00010003 => "NV_WARN_MISMATCHED_SLAVE",
            0x00010004 => "NV_WARN_MISMATCHED_TARGET",
            0x00010005 => "NV_WARN_MORE_PROCESSING_REQUIRED",
            0x00010006 => "NV_WARN_NOTHING_TO_DO",
            0x00010007 => "NV_WARN_NULL_OBJECT",
            0x00010008 => "NV_WARN_OUT_OF_RANGE",
            0xFFFF_FFFF => "pending, which is what a call is sent as",
            _ => "not a code this firmware defines",
        }
    }

    /// The element's own header, before the call begins.
    pub const HEADER_BYTES: usize = element::RPC;

    /// How many slots a call of this length occupies.
    pub fn slots(call_bytes: usize) -> usize {
        (HEADER_BYTES + call_bytes).div_ceil(PAGE as usize)
    }

    /// NVIDIA's checksum: exclusive-or of the element as sixty-four
    /// bit words, folded in half.
    ///
    /// Over the whole element including its padding to a slot
    /// boundary, with the checksum field itself zero while it is
    /// computed - a checksum that covered itself could never be
    /// written down.
    pub fn checksum(bytes: &[u8]) -> u32 {
        let mut sum = 0u64;
        for word in bytes.chunks_exact(8) {
            sum ^= u64::from_le_bytes(word.try_into().unwrap());
        }
        (sum >> 32) as u32 ^ sum as u32
    }

    /// Which of the two sequence numbers a call puts in its RPC header.
    ///
    /// There are two, and they do not follow the same rule. The
    /// element header's `seqNum` is a transport counter that advances
    /// on every send, whatever the call is. The RPC header has its own
    /// `sequence` field, and Open RM puts the counter there only for a
    /// call it then waits on; a call it fires and forgets carries zero.
    ///
    /// `GSP_SET_SYSTEM_INFO` and `SET_REGISTRY` are the fire-and-forget
    /// ones, and they are exactly the two we send before the firmware
    /// is running. Writing the counter into both fields - which this
    /// did until now - sent those two with inner sequences 0 and 1
    /// where Open RM sends 0 for both.
    #[derive(Clone, Copy, PartialEq, Eq, Debug)]
    pub enum Waiting {
        /// A command whose answer is read back. The counter goes in.
        ForAnAnswer,
        /// Fire and forget. The RPC header carries zero.
        NotAtAll,
    }

    /// Lay a call into a buffer and return how many slots it took.
    ///
    /// `into` must be at least `slots(call.len())` slots long, and is
    /// zeroed first: the checksum covers the padding, so whatever was
    /// in that memory before would be part of it.
    pub fn frame(into: &mut [u8], signature: u32, function: u32,
                 sequence: u32, waiting: Waiting, call: &[u8])
                 -> Option<usize> {
        let slots = slots(call.len());
        let bytes = slots * PAGE as usize;
        if into.len() < bytes {
            return None;
        }
        for b in into[..bytes].iter_mut() {
            *b = 0;
        }

        // The call's own header, then its body.
        let at = element::RPC;
        let mut put = |off: usize, v: u32| {
            into[at + off..at + off + 4].copy_from_slice(&v.to_le_bytes());
        };
        put(rpc::HEADER_VERSION, HEADER_VERSION);
        put(rpc::SIGNATURE, signature);
        // The length a call declares is its header plus its body, not
        // the slots it is carried in.
        put(rpc::LENGTH, (rpc::BYTES + call.len()) as u32);
        put(rpc::FUNCTION, function);
        put(rpc::RESULT, 0xFFFF_FFFF);
        put(rpc::RESULT_PRIVATE, 0xFFFF_FFFF);
        // The inner field, which is not the outer one.
        put(rpc::SEQUENCE, match waiting {
            Waiting::ForAnAnswer => sequence,
            Waiting::NotAtAll => 0,
        });
        into[at + rpc::BYTES..at + rpc::BYTES + call.len()].copy_from_slice(call);

        // Then the element's header around it, and the checksum last
        // because it covers everything else. `seqNum` here is the
        // transport counter and always carries it, however the RPC
        // header above was filled in.
        into[element::SEQ_NUM..element::SEQ_NUM + 4]
            .copy_from_slice(&sequence.to_le_bytes());
        into[element::ELEM_COUNT..element::ELEM_COUNT + 4]
            .copy_from_slice(&(slots as u32).to_le_bytes());
        let sum = checksum(&into[..bytes]);
        into[element::CHECKSUM..element::CHECKSUM + 4]
            .copy_from_slice(&sum.to_le_bytes());
        Some(slots)
    }

    /// Whether a framed element checks out, which is what the far end
    /// does to it on arrival.
    pub fn verify(bytes: &[u8]) -> bool {
        if bytes.len() < HEADER_BYTES {
            return false;
        }
        let slots = u32::from_le_bytes(
            bytes[element::ELEM_COUNT..element::ELEM_COUNT + 4]
                .try_into().unwrap()) as usize;
        let span = slots * PAGE as usize;
        if slots == 0 || bytes.len() < span {
            return false;
        }
        // Zero the checksum the way the sender did, without disturbing
        // the caller's bytes.
        let mut sum = 0u64;
        for (n, word) in bytes[..span].chunks_exact(8).enumerate() {
            let mut w = u64::from_le_bytes(word.try_into().unwrap());
            if n * 8 == element::CHECKSUM {
                // The checksum is at offset 32, which is eight-byte
                // aligned, so it is the *low* half of that word and
                // the sequence number above it is the high half. Only
                // the low half is cleared. This had the index four
                // bytes early and cleared the wrong half, which would
                // have rejected every element that was in fact fine.
                w &= 0xFFFF_FFFF_0000_0000;
            }
            sum ^= w;
        }
        let want = (sum >> 32) as u32 ^ sum as u32;
        let got = u32::from_le_bytes(
            bytes[element::CHECKSUM..element::CHECKSUM + 4].try_into().unwrap());
        want == got
    }
}

/// The first thing the host says: who it is.
///
/// `rpc_set_guest_system_info_v03_00` - two version numbers, three
/// buffer lengths, a changelist, and three fixed 256-byte strings.
/// 792 bytes, which fits inside one slot with room to spare.
///
/// The version numbers are the ones for this firmware release and not
/// another: 535.113.01 wants 0x23 and 0x05, where a current driver
/// wants 0x30 and 0x0c. Those are different enough that taking the
/// wrong pair would have been a handshake failure with nothing to
/// point at - and the paths the two live under are different too,
/// which is how the wrong ones nearly got used.
///
/// It is a negotiation rather than a match, which is worth knowing
/// before worrying about the numbers. If the firmware disagrees it
/// writes the version it wants into the reply and the host sends
/// again with that.
pub mod system_info {
    pub const MAJOR: u32 = 0x23;
    pub const MINOR: u32 = 0x05;
    /// `NV0000_CTRL_CMD_SYSTEM_GET_VGX_SYSTEM_INFO_BUFFER_SIZE`.
    pub const BUFFER: usize = 256;
    /// `NV_VERSION_STRING` for this release, which is also the version
    /// of the firmware sitting on the stick.
    pub const DRIVER_VERSION: &str = "535.113.01";

    /// Put a different version into a call that is already built.
    ///
    /// For sending the call again after the firmware has said which
    /// version it would rather speak. Nothing else about the call
    /// changes, so nothing else is rebuilt.
    pub fn build_with(out: &mut [u8], major: u32, minor: u32) -> bool {
        if out.len() < BYTES {
            return false;
        }
        out[MAJOR_AT..MAJOR_AT + 4].copy_from_slice(&major.to_le_bytes());
        out[MINOR_AT..MINOR_AT + 4].copy_from_slice(&minor.to_le_bytes());
        true
    }

    pub const MAJOR_AT: usize = 0x00;
    pub const MINOR_AT: usize = 0x04;
    pub const DRIVER_LEN_AT: usize = 0x08;
    pub const VERSION_LEN_AT: usize = 0x0C;
    pub const TITLE_LEN_AT: usize = 0x10;
    pub const CHANGELIST_AT: usize = 0x14;
    pub const DRIVER_AT: usize = 0x18;
    pub const VERSION_AT: usize = DRIVER_AT + BUFFER;
    pub const TITLE_AT: usize = VERSION_AT + BUFFER;
    pub const BYTES: usize = TITLE_AT + BUFFER;

    /// Build it. The strings are fixed-width and zero padded; the
    /// lengths are the buffer size, not the text's length, which is
    /// what the sending code does and is the sort of field that looks
    /// wrong until you read why.
    pub fn build(into: &mut [u8]) -> Option<usize> {
        if into.len() < BYTES {
            return None;
        }
        for b in into[..BYTES].iter_mut() {
            *b = 0;
        }
        let mut put = |at: usize, v: u32| {
            into[at..at + 4].copy_from_slice(&v.to_le_bytes());
        };
        put(MAJOR_AT, MAJOR);
        put(MINOR_AT, MINOR);
        put(DRIVER_LEN_AT, BUFFER as u32);
        put(VERSION_LEN_AT, BUFFER as u32);
        put(TITLE_LEN_AT, BUFFER as u32);
        put(CHANGELIST_AT, 0);
        let text = DRIVER_VERSION.as_bytes();
        into[DRIVER_AT..DRIVER_AT + text.len()].copy_from_slice(text);
        Some(BYTES)
    }

    /// What the firmware put back, which is the version it wants to
    /// speak rather than an echo of ours.
    pub fn reply_version(reply: &[u8]) -> Option<(u32, u32)> {
        if reply.len() < MINOR_AT + 4 {
            return None;
        }
        Some((
            u32::from_le_bytes(reply[MAJOR_AT..MAJOR_AT + 4].try_into().ok()?),
            u32::from_le_bytes(reply[MINOR_AT..MINOR_AT + 4].try_into().ok()?),
        ))
    }
}

// ---- the two things said before the firmware starts ------------------

/// `GspSystemInfo`, which the firmware reads before it has an OBJGPU.
///
/// This and [`registry`] are put into the command queue *before the
/// booter runs* - before the processor is started at all. NVIDIA's
/// comment on the pair is exact about why:
///
/// ```text
/// // Stuff the message queue with async init messages that will be
/// // run before OBJGPU is created.
/// ```
///
/// Which makes them a precondition rather than a conversation. The
/// firmware comes up, reads them out of a queue that was filled while
/// it was still halted, builds its idea of the machine from them, and
/// only then says `GSP_INIT_DONE`. Booting it into an empty queue
/// gets a processor that runs, sets up its end of the link, and then
/// waits for a message that is never coming - which is exactly what
/// this card did, for eight seconds, while we waited back.
///
/// ## The layout
///
/// Offsets are the C structure's, computed from the published header
/// with natural alignment: `NvBool` is a byte, `NV_STATUS` is four,
/// and the three byte-wide flags between `Chipset` and `FHBBusInfo`
/// leave the two `BUSINFO`s sitting at an odd-looking 100 and 110
/// because `BUSINFO` aligns to two, not four.
///
/// Nearly all of it is legitimately zero on a machine like this one:
/// no simulation buffer, no negotiated atomics, no bridge, no
/// virtual functions, no cached ACPI methods. What is *not* zero is
/// listed in [`build`].
pub mod gsp_system_info {
    pub const GPU_PHYS_ADDR: usize = 0;
    pub const GPU_PHYS_FB_ADDR: usize = 8;
    pub const GPU_PHYS_INST_ADDR: usize = 16;
    pub const DOMAIN_BUS_DEVICE_FUNC: usize = 24;
    pub const SIM_ACCESS_BUF: usize = 32;
    pub const PCIE_ATOMICS_MASK: usize = 40;
    pub const CONSOLE_MEM_SIZE: usize = 48;
    pub const MAX_USER_VA: usize = 56;
    pub const PCI_MIRROR_BASE: usize = 64;
    pub const PCI_MIRROR_SIZE: usize = 68;
    pub const OOR_ARCH: usize = 72;
    pub const CL_PDB_PROPERTIES: usize = 80;
    pub const CHIPSET: usize = 88;
    pub const GPU_BEHIND_BRIDGE: usize = 92;
    pub const MNOC_AVAILABLE: usize = 93;
    pub const UPSTREAM_L0S_UNSUPPORTED: usize = 94;
    pub const UPSTREAM_L1_UNSUPPORTED: usize = 95;
    pub const UPSTREAM_L1_POR_SUPPORTED: usize = 96;
    pub const UPSTREAM_L1_POR_MOBILE_ONLY: usize = 97;
    pub const UPSTREAM_ADDRESS_VALID: usize = 98;
    pub const FHB_BUS_INFO: usize = 100;
    pub const CHIPSET_ID_INFO: usize = 110;
    pub const ACPI_METHOD_DATA: usize = 120;
    pub const HYPERVISOR_TYPE: usize = 604;
    pub const IS_PASSTHRU: usize = 608;
    pub const SYS_TIMER_OFFSET_NS: usize = 616;
    pub const VF_INFO: usize = 624;
    pub const BYTES: usize = 664;

    /// `OOR_ARCH_X86_64`, which is the one that happens to be zero.
    pub const ARCH_X86_64: u8 = 0;

    /// `OS_HYPERVISOR_UNKNOWN`. **Not written any more.**
    ///
    /// The reasoning for writing it was that the enum begins
    /// `OS_HYPERVISOR_XEN = 0`, so a zeroed field says Xen rather than
    /// bare metal. That reasoning is wrong, or at least does not
    /// matter: nouveau's `r535_gsp_rpc_set_system_info` does not touch
    /// this field at all, and it boots GSP-RM on this exact card. A
    /// field the working driver leaves zero is not a field we should be
    /// inventing a value for.
    ///
    /// Kept as a constant because the enum is still worth recording.
    #[allow(dead_code)]
    pub const HYPERVISOR_NONE: u32 = 4;

    /// `DEVICE_BASE(NV_PCFG)` - the card's own PCI configuration
    /// space, mirrored into the register window so it can be reached
    /// without going out to the bus.
    pub const PCI_MIRROR_BASE_VALUE: u32 = 0x0008_8000;
    /// `DEVICE_EXTENT(NV_PCFG) - DEVICE_BASE(NV_PCFG) + 1`.
    pub const PCI_MIRROR_SIZE_VALUE: u32 = 0x1000;

    /// Pack a bus address the way nouveau does.
    ///
    /// nouveau passes `pci_dev_id()`, which is `(bus << 8) | devfn`,
    /// and `devfn` is `(device << 3) | function`. So the function
    /// number *is* in it, which the field name said all along; an
    /// earlier comment here claimed otherwise.
    ///
    /// It made no difference on this card, where the device is
    /// 01:00.0 and both readings give 0x100. It would on any device
    /// that is not function zero.
    ///
    /// The domain is kept in the top thirty-two bits for the field's
    /// own name, and is zero on this machine. nouveau does not encode
    /// it at all.
    pub fn bus_address(domain: u32, bus: u8, device: u8, function: u8) -> u64 {
        ((domain as u64) << 32) | ((bus as u64) << 8)
            | (((device as u64) << 3) | (function as u64 & 7))
    }

    /// Fill in the structure. Returns how many bytes it occupies.
    ///
    /// Only the fields nouveau's `r535_gsp_rpc_set_system_info` fills,
    /// and no others. The rest of the 664 bytes stay zero.
    ///
    /// This used to set two more: `consoleMemSize`, with the size of
    /// the framebuffer the card's own firmware left on the screen, and
    /// `hypervisorType`. Neither is touched by the driver that boots
    /// this card. The boot that found this reported
    /// `GSP_INIT_DONE ... result 0x59 (NV_ERR_OPERATING_SYSTEM)` and
    /// then refused every command, having first parked `0x00000502` in
    /// `MAILBOX0` - a value that appears nowhere in 111 mailbox
    /// accesses in an mmiotrace of nouveau, where the same poll reads
    /// `0x80000000` and succeeds.
    ///
    /// `acpiMethodData` at 120 is the remaining difference: nouveau
    /// fills it from the platform's `_DSM` methods and this leaves it
    /// zero, which is what nouveau itself compiles to without
    /// `CONFIG_ACPI`. Left for now, and named here so it is not
    /// forgotten.
    ///
    /// `max_user_va` is the top of our user address space, which the
    /// firmware uses to tell a user pointer from a kernel one.
    #[allow(clippy::too_many_arguments)]
    pub fn build(out: &mut [u8], bar0: u64, bar1: u64, bar3: u64,
                 domain: u32, bus: u8, device: u8, function: u8,
                 max_user_va: u64) -> Option<usize> {
        if out.len() < BYTES {
            return None;
        }
        for b in out[..BYTES].iter_mut() {
            *b = 0;
        }
        let mut put64 = |at: usize, v: u64| {
            out[at..at + 8].copy_from_slice(&v.to_le_bytes());
        };
        // BAR0, BAR1 and BAR3 - the third is the instance window,
        // which is resource 3 and not resource 2. The parameter was
        // called bar2 for a while; the value passed was always right.
        put64(GPU_PHYS_ADDR, bar0);
        put64(GPU_PHYS_FB_ADDR, bar1);
        put64(GPU_PHYS_INST_ADDR, bar3);
        put64(DOMAIN_BUS_DEVICE_FUNC,
              bus_address(domain, bus, device, function));
        put64(MAX_USER_VA, max_user_va);
        let mut put32 = |at: usize, v: u32| {
            out[at..at + 4].copy_from_slice(&v.to_le_bytes());
        };
        put32(PCI_MIRROR_BASE, PCI_MIRROR_BASE_VALUE);
        put32(PCI_MIRROR_SIZE, PCI_MIRROR_SIZE_VALUE);
        // OOR_ARCH is OOR_ARCH_X86_64, which is zero, so the zeroed
        // buffer already says it. Writing it was a no-op dressed as a
        // decision.
        Some(BYTES)
    }
}

/// `PACKED_REGISTRY_TABLE` - the driver's configuration overrides.
///
/// Two counted fields and then a variable array. We send it empty:
/// a size of eight and no entries, which says there is nothing to
/// override and the firmware should use its own defaults. There is
/// nothing we would want to override yet, and inventing a key to put
/// in it would be inventing a value for it too.
///
/// NVIDIA's host actually *fails* this call when it has no entries -
/// `RmPackageRegistry` returns `NV_WARN_NOTHING_TO_DO`, which is not
/// `NV_OK`, and `rpcSetRegistry` treats anything but `NV_OK` as an
/// error. That is a statement about their registry always having
/// something in it on a real Linux box, not about the firmware
/// minding an empty table.
pub mod registry {
    pub const SIZE: usize = 0;
    pub const NUM_ENTRIES: usize = 4;
    pub const BYTES: usize = 8;

    /// One entry, for when there is ever something to say.
    pub mod entry {
        pub const NAME_OFFSET: usize = 0;
        pub const TYPE: usize = 4;
        pub const DATA: usize = 8;
        pub const LENGTH: usize = 12;
        pub const BYTES: usize = 16;
        pub const TYPE_DWORD: u8 = 1;
    }

    pub fn build(out: &mut [u8]) -> Option<usize> {
        if out.len() < BYTES {
            return None;
        }
        out[SIZE..SIZE + 4].copy_from_slice(&(BYTES as u32).to_le_bytes());
        out[NUM_ENTRIES..NUM_ENTRIES + 4].copy_from_slice(&0u32.to_le_bytes());
        Some(BYTES)
    }
}

// ---- listening ------------------------------------------------------

/// Reading the firmware's side of the link.
///
/// The firmware does not answer a question and stop. It posts events
/// as it starts up, in order, and the greeting that says it is ready
/// comes somewhere after them - on this card, after a
/// `GSP_SEND_USER_SHARED_DATA`. Reading one message and judging it is
/// not enough; the queue has to be drained until the greeting turns
/// up, which is what `_kgspRpcDrainEvents` does.
pub mod recv {
    /// How many slots are waiting to be read.
    ///
    /// Both pointers are kept *modulo* the slot count rather than
    /// free-running, so this is a ring distance and never a
    /// subtraction. `msgqTxGetFreeSpace` treats a pointer at or above
    /// the count as a broken queue and reports no space at all, which
    /// is what a free-running counter would eventually look like from
    /// the far end.
    pub fn available(write_ptr: u32, read_ptr: u32, slots: u32) -> u32 {
        if slots == 0 || write_ptr >= slots || read_ptr >= slots {
            return 0;
        }
        (write_ptr + slots - read_ptr) % slots
    }

    /// Move a pointer on by `n` slots, wrapping.
    pub fn advance(ptr: u32, n: u32, slots: u32) -> u32 {
        if slots == 0 {
            return 0;
        }
        (ptr + n) % slots
    }

    /// How much room is left for us to write into.
    ///
    /// One slot is always held back: a full ring and an empty one
    /// would otherwise have the same two pointers.
    pub fn room(write_ptr: u32, read_ptr: u32, slots: u32) -> u32 {
        if slots == 0 || write_ptr >= slots || read_ptr >= slots {
            return 0;
        }
        (read_ptr + slots - write_ptr - 1) % slots
    }

    /// What a function number is called, for the log.
    ///
    /// Events are everything from 0x1000 up, and they are the ones
    /// that arrive unasked. The handful of call numbers below that
    /// are the ones this driver sends.
    pub fn name(function: u32) -> &'static str {
        match function {
            1 => "SET_GUEST_SYSTEM_INFO",
            65 => "GET_GSP_STATIC_INFO",
            72 => "GSP_SET_SYSTEM_INFO",
            73 => "SET_REGISTRY",
            0x1000 => "FIRST_EVENT",
            0x1001 => "GSP_INIT_DONE",
            0x1002 => "GSP_RUN_CPU_SEQUENCER",
            0x1003 => "POST_EVENT",
            0x1004 => "RC_TRIGGERED",
            0x1005 => "MMU_FAULT_QUEUED",
            0x1006 => "OS_ERROR_LOG",
            0x1007 => "RG_LINE_INTR",
            0x1008 => "GPUACCT_PERFMON_UTIL_SAMPLES",
            0x1009 => "SIM_READ",
            0x100a => "SIM_WRITE",
            0x100b => "SEMAPHORE_SCHEDULE_CALLBACK",
            0x100c => "UCODE_LIBOS_PRINT",
            0x100d => "VGPU_GSP_PLUGIN_TRIGGERED",
            0x100e => "PERF_GPU_BOOST_SYNC_LIMITS_CALLBACK",
            0x100f => "PERF_BRIDGELESS_INFO_UPDATE",
            0x1010 => "VGPU_CONFIG",
            0x1011 => "DISPLAY_MODESET",
            0x1012 => "EXTDEV_INTR_SERVICE",
            0x1013 => "NVLINK_INBAND_RECEIVED_DATA_256",
            0x1014 => "NVLINK_INBAND_RECEIVED_DATA_512",
            0x1015 => "NVLINK_INBAND_RECEIVED_DATA_1024",
            0x1016 => "NVLINK_INBAND_RECEIVED_DATA_2048",
            0x1017 => "NVLINK_INBAND_RECEIVED_DATA_4096",
            0x1018 => "TIMED_SEMAPHORE_RELEASE",
            0x1019 => "NVLINK_IS_GPU_DEGRADED",
            0x101a => "PFM_REQ_HNDLR_STATE_SYNC_CALLBACK",
            0x101b => "GSP_SEND_USER_SHARED_DATA",
            0x101c => "NVLINK_FAULT_UP",
            0x101d => "GSP_LOCKDOWN_NOTICE",
            0x101e => "MIG_CI_CONFIG_UPDATE",
            _ => "unknown",
        }
    }

    /// Whether a function number is one the firmware raises by itself.
    pub fn is_event(function: u32) -> bool {
        (0x1000..0x101f).contains(&function)
    }
}

// ---- the program the firmware sends us -------------------------------

/// `GSP_RUN_CPU_SEQUENCER` - a list of operations for the host to
/// perform on the firmware's behalf.
///
/// There are registers the processor cannot reach from where it sits,
/// so rather than reaching them it writes down what it wants done and
/// halts. The host walks the list, performs each operation against
/// the card, and the last one starts the processor again.
///
/// This is the most trusting thing in the interface so far: it is a
/// program, from the firmware, run against the firmware's own
/// registers. Everything here is therefore bounded and printed - a
/// length that does not fit, an opcode that is not one of the nine,
/// or a save-area index out of range stops the whole sequence rather
/// than being skipped.
///
/// From `rmgspseq.h`, which publishes the whole instruction set.
pub mod sequencer {
    /// `rpc_run_cpu_sequencer_v17_00`.
    pub const BUFFER_SIZE_DWORD: usize = 0;
    pub const CMD_INDEX: usize = 4;
    pub const REG_SAVE: usize = 8;
    /// `GSP_SEQ_BUF_REG_SAVE_SIZE`.
    pub const REG_SAVE_SLOTS: usize = 8;
    pub const COMMAND_BUFFER: usize = 40;

    pub const REG_WRITE: u32 = 0;
    pub const REG_MODIFY: u32 = 1;
    pub const REG_POLL: u32 = 2;
    pub const DELAY_US: u32 = 3;
    pub const REG_STORE: u32 = 4;
    pub const CORE_RESET: u32 = 5;
    pub const CORE_START: u32 = 6;
    pub const CORE_WAIT_FOR_HALT: u32 = 7;
    pub const CORE_RESUME: u32 = 8;

    /// How many thirty-two bit words of argument an operation takes,
    /// or `None` if it is not an operation.
    ///
    /// An unknown opcode cannot be stepped over: the arguments are
    /// not length-prefixed, so not knowing the count means not
    /// knowing where the next operation begins. NVIDIA's own
    /// interpreter hands anything it does not recognise to an
    /// architecture-specific handler and that handler returns an
    /// error for anything but `CORE_RESUME`, so the effect is the
    /// same - it just arrives one layer down.
    pub fn arguments(opcode: u32) -> Option<usize> {
        Some(match opcode {
            REG_WRITE => 2,
            REG_MODIFY => 3,
            REG_POLL => 5,
            DELAY_US => 1,
            REG_STORE => 2,
            CORE_RESET | CORE_START | CORE_WAIT_FOR_HALT | CORE_RESUME => 0,
            _ => return None,
        })
    }

    pub fn name(opcode: u32) -> &'static str {
        match opcode {
            REG_WRITE => "write",
            REG_MODIFY => "modify",
            REG_POLL => "poll",
            DELAY_US => "delay",
            REG_STORE => "store",
            CORE_RESET => "reset the core",
            CORE_START => "start the core",
            CORE_WAIT_FOR_HALT => "wait for the core to halt",
            CORE_RESUME => "resume the core",
            _ => "unknown",
        }
    }

    /// What a poll's timeout means, settled from the source rather
    /// than from the comment above it.
    ///
    /// Two things were wrong here, and the second one mattered.
    ///
    /// The unit is **microseconds**. `rmgspseq.h` says "the timeout in
    /// MS", and `gpuSetTimeout` takes `NvU32 timeoutUs`. The comment
    /// is wrong; the parameter name is right.
    ///
    /// And zero does not mean zero. `GPU_TIMEOUT_DEFAULT` *is* zero -
    /// it is the sentinel for "use the platform default", which
    /// `osGetTimeoutParams` gives as four seconds for a graphics-mode
    /// card. Every one of the 101 polls in this card's sequence asks
    /// for zero, so this is not a corner: it is the whole of it.
    ///
    /// The first version clamped the timeout to at least one
    /// millisecond, reasoning that a poll should not be given no time
    /// at all. That turned "wait the longest" into "wait the
    /// shortest", and the very first operation of the program - a
    /// handshake on the mailbox - was abandoned after a millisecond.
    pub const DEFAULT_POLL_US: u64 = 4_000_000;

    /// And a ceiling, so a number we have misread cannot become half
    /// an hour of a locked machine.
    pub const LONGEST_POLL_US: u64 = 10_000_000;

    /// How long to wait for a poll that asks for `timeout`.
    pub fn poll_limit_us(timeout: u32) -> u64 {
        let want = if timeout == 0 { DEFAULT_POLL_US } else { timeout as u64 };
        want.min(LONGEST_POLL_US)
    }

    /// Whether an operation touches the processor rather than a
    /// register. These are the ones that cannot be undone by writing
    /// a different value.
    pub fn touches_the_core(opcode: u32) -> bool {
        matches!(opcode, CORE_RESET | CORE_START | CORE_WAIT_FOR_HALT | CORE_RESUME)
    }

    /// Walk a buffer without performing anything, and say whether
    /// every operation in it is one we know and fits.
    ///
    /// Run before the first write. A sequence that is half performed
    /// and then abandoned at an opcode we cannot read leaves the card
    /// in a state neither side planned, and the only moment at which
    /// that is avoidable is before it starts.
    pub fn check(words: &[u32], used: usize, window: u64)
                 -> Result<usize, (usize, u32, &'static str)> {
        let mut at = 0;
        let mut operations = 0;
        while at < used {
            let opcode = words[at];
            let Some(arguments) = arguments(opcode) else {
                return Err((at, opcode, "not an operation we know"));
            };
            if at + 1 + arguments > used {
                return Err((at, opcode, "its arguments run past the end"));
            }
            // Every operation that names a register names it first,
            // and the address has to be inside the window we mapped.
            //
            // This is not pedantry about a trusted source. The write
            // goes through an aperture that asserts on its own bounds,
            // so an address past the end is a kernel panic rather than
            // a refusal - and the address came from the card. Checking
            // it here means the question is answered before anything
            // has been performed, which is the only point at which the
            // answer is still useful.
            if matches!(opcode, REG_WRITE | REG_MODIFY | REG_POLL | REG_STORE)
                && u64::from(words[at + 1]) + 4 > window {
                return Err((at, words[at + 1], "outside the register window"));
            }
            if opcode == REG_STORE && words[at + 2] as usize >= REG_SAVE_SLOTS {
                return Err((at, words[at + 2], "not a slot in the save area"));
            }
            at += 1 + arguments;
            operations += 1;
        }
        Ok(operations)
    }
}

// ---- what the card says it is ----------------------------------------

/// Reading `GspStaticConfigInfo` from the end rather than the start.
///
/// The reply to `GET_GSP_STATIC_INFO` is the structure that describes
/// the card, and three fields in it are the point: the client, device
/// and subdevice handles that GSP-RM has **already created**. Every
/// control call afterwards is addressed through those, so they are the
/// door to the rest of the interface, and nothing else in the
/// structure is needed to open it.
///
/// Computing where they sit from the front of the structure means
/// laying out twenty kilobytes of nested parameter blocks from eight
/// more headers - graphics caps, a GID, thirty-two GPCs of TPC and
/// ZCULL masks, a SKU record, framebuffer regions, SR-IOV caps, engine
/// caps whose array length is itself derived from an engine
/// enumeration - and one arithmetic slip anywhere in that chain moves
/// every field after it with no sign that anything is wrong.
///
/// From the back it is three fields:
///
/// ```text
///     NvHandle hInternalClient;
///     NvHandle hInternalDevice;
///     NvHandle hInternalSubdevice;
///     NvBool bSelfHostedMode;
///     NvBool bAtsSupported;
///     NvBool bIsGpuUefi;
/// } GspStaticConfigInfo;
/// ```
///
/// The structure contains `NvU64` fields, so it aligns to eight and
/// its size is a multiple of eight. Three bytes of `NvBool` after the
/// last handle therefore take one byte of padding, which fixes the
/// whole tail: the bools are the last four bytes and the handles are
/// the twelve before them. Whatever the front of the structure turns
/// out to be, that holds.
///
/// And the size does not have to be worked out either - the reply
/// carries its own length, so the firmware states it.
pub mod static_config {
    /// Where the card's memory actually is, and which of it is ours.
    ///
    /// `fbRegionInfoParams` sits at byte 840 of `GspStaticConfigInfo` -
    /// inside the 2168 bytes `GET_GSP_STATIC_INFO` already returns, so
    /// this table has been arriving in a reply this driver holds every
    /// boot and nobody had read it. No RPC, no reboot.
    ///
    /// It matters because the division of labour turned out to be the
    /// reverse of the assumption: the firmware reports the *map* of the
    /// framebuffer and the host owns the heap. `NV01_MEMORY_LOCAL_USER`
    /// and `NV01_MEMORY_SYSTEM` both came back `NV_ERR_NOT_SUPPORTED`
    /// from the card. This is the table CPU-RM's own
    /// `memmgrInitBaseFbRegions_FWCLIENT` consumes to build its heap,
    /// and taking that function's job is what the host has to do.
    ///
    /// Sixteen entries of forty-eight bytes behind a count, with four
    /// bytes of padding the eight-byte alignment forces.
    pub mod fb_regions {
        /// `numFBRegions`.
        pub const COUNT: usize = 840;
        /// `fbRegion[0]`.
        pub const FIRST: usize = 848;
        pub const PER_REGION: usize = 48;
        /// `NV2080_CTRL_CMD_FB_GET_FB_REGION_INFO_MAX_ENTRIES`, which is
        /// also `MAX_FB_REGIONS`.
        pub const MAX: usize = 16;

        /// `base` and `limit` are **inclusive** physical offsets, so a
        /// region holds `limit - base + 1` bytes.
        pub const BASE: usize = 0;
        pub const LIMIT: usize = 8;
        /// Not a flag - a **byte count** of how much of this region the
        /// firmware has reserved for itself. CPU-RM treats any non-zero
        /// value as "exclude this whole region", which is the rule to
        /// copy rather than improve on.
        pub const RESERVED: usize = 16;
        pub const PERFORMANCE: usize = 24;
        /// One byte each.
        pub const SUPPORT_COMPRESSED: usize = 28;
        /// False means display, cursor and video surfaces are banned
        /// here. Irrelevant for a compute block, and a useful hint
        /// about where the scanout buffer lives.
        pub const SUPPORT_ISO: usize = 29;
        pub const PROTECTED: usize = 30;
        /// `NvBool[17]`, one per `NVOS32_TYPE_*`.
        pub const BLACK_LIST: usize = 31;

        pub fn count(reply: &[u8]) -> Option<u32> {
            if reply.len() < COUNT + 4 {
                return None;
            }
            let n = u32::from_le_bytes(reply[COUNT..COUNT + 4].try_into().ok()?);
            // Zero is a hard error in the reference driver and so is
            // anything above sixteen; either means this is not the
            // table.
            if n == 0 || n as usize > MAX { None } else { Some(n) }
        }

        pub fn at(reply: &[u8], n: usize) -> Option<usize> {
            if n >= MAX {
                return None;
            }
            let at = FIRST + n * PER_REGION;
            if reply.len() < at + PER_REGION { None } else { Some(at) }
        }

        pub fn long(reply: &[u8], at: usize) -> u64 {
            u64::from_le_bytes(reply[at..at + 8].try_into().unwrap_or([0; 8]))
        }
        pub fn word(reply: &[u8], at: usize) -> u32 {
            u32::from_le_bytes(reply[at..at + 4].try_into().unwrap_or([0; 4]))
        }
        pub fn flag(reply: &[u8], at: usize) -> bool {
            reply.get(at).copied().unwrap_or(0) != 0
        }
    }

    /// How long the structure is, worked out from the published
    /// headers rather than guessed at or avoided.
    ///
    /// This number is the request's own length - `rpcGetGspStaticInfo`
    /// declares the whole structure and sends it zeroed, and nouveau
    /// does the same, because it is how the firmware knows there is
    /// room to write the answer into. Sending a request of no length
    /// and expecting two kilobytes back is why four boots went by with
    /// a call sitting unread.
    ///
    /// Composed from eleven nested parameter blocks across eight
    /// headers, every count cited:
    ///
    /// ```text
    ///   grCapsBits[23]                 ctrl0080gr.h
    ///   gidInfo        268 bytes       u8 data[0x100], ctrl2080gpu.h
    ///   tpcInfo[32]    8 each          MAX_GPC_COUNT, rpc_headers.h
    ///   zcullInfo[32]  8 each
    ///   SKUInfo        32              ctrl2080bios.h
    ///   fbRegion[16]   48 each         17 mem types, 8-aligned u64s
    ///   sriovCaps      72              ctrl0080gpu.h
    ///   engineCaps[2]  (0x3e-1)/32+1   gpu_engine_type.h, nvbitmask.h
    ///   gfxpBuffer[5]  CONTEXT_POOL    ctrl2080gr.h
    ///   name[64] x2 + unicode[64]      NV2080_GPU_MAX_NAME_STRING_LENGTH
    /// ```
    ///
    /// It comes to 2168, which puts the whole call in one slot. The
    /// boot prints this against the length the firmware's reply
    /// declares, so the arithmetic is checked by the card rather than
    /// trusted.
    pub const BYTES: usize = 2168;

    /// Where each field worth reading sits. Offsets from the front,
    /// which only exist because the whole layout was computed.
    pub const GID_INFO: usize = 24;
    pub const GPC_MASK: usize = 292;
    pub const TPC_INFO: usize = 296;
    pub const ZCULL_INFO: usize = 552;
    pub const SKU_INFO: usize = 808;
    pub const ENGINE_CAPS: usize = 1700;
    pub const SM_INFO: usize = 1708;
    pub const FB_LENGTH: usize = 1752;
    pub const FB_BUS_WIDTH: usize = 1764;
    pub const FB_RAM_TYPE: usize = 1768;
    pub const L2_CACHE_SIZE: usize = 1776;
    pub const GPU_NAME: usize = 1820;
    pub const GPU_SHORT_NAME: usize = 1884;

    /// The firmware's own three handles, for internal controls.
    ///
    /// Some controls - the context-buffer sizes among them - are
    /// "internal": the firmware serves them only to the client it made
    /// for itself at boot, and it names that client, device and
    /// subdevice here in the static info rather than anywhere else.
    /// The offsets are computed from the struct at 535.113.01 and
    /// pinned by two measurements: `gpuNameString` lands at 1820,
    /// which is where this card's name has been read from every boot,
    /// and the whole struct comes to 2168, which is the reply length
    /// every boot has observed.
    pub const INTERNAL_CLIENT: usize = 2152;
    pub const INTERNAL_DEVICE: usize = 2156;
    pub const INTERNAL_SUBDEVICE: usize = 2160;

    pub const IS_MOBILE: usize = 2084;
    pub const BAR1_PDE_BASE: usize = 2088;
    pub const BAR2_PDE_BASE: usize = 2096;
    pub const VBIOS_SUB_VENDOR: usize = 2108;
    pub const VBIOS_SUB_DEVICE: usize = 2112;
    /// Names are 64 bytes, NUL padded.
    pub const NAME_BYTES: usize = 64;
    /// One `NV2080_CTRL_GPU_GET_FERMI_TPC_INFO_PARAMS` per cluster:
    /// a gpc id and a mask of its texture clusters.
    pub const PER_GPC: usize = 8;
    pub const MAX_GPC: usize = 32;

    /// `hInternalClient`, `hInternalDevice`, `hInternalSubdevice`.
    pub const HANDLES: usize = 3;
    /// The three `NvBool`s after them, and the byte of padding that
    /// eight-byte alignment forces.
    pub const TAIL: usize = 4;

    /// The smallest a reply could be and still have a tail to read.
    pub const SMALLEST: usize = HANDLES * 4 + TAIL;

    /// The three handles, counted back from the end.
    ///
    /// Returns `None` for a reply too short to hold them, or one whose
    /// length is not a multiple of eight - because if it is not, the
    /// padding assumption this reads by does not hold and the answer
    /// would be three plausible-looking numbers from the wrong place.
    pub fn handles(reply: &[u8]) -> Option<(u32, u32, u32)> {
        if reply.len() < SMALLEST || reply.len() % 8 != 0 {
            return None;
        }
        let word = |back: usize| -> u32 {
            let at = reply.len() - back;
            u32::from_le_bytes(reply[at..at + 4].try_into().unwrap())
        };
        Some((word(16), word(12), word(8)))
    }

    /// The three flags after the handles, in order.
    pub fn flags(reply: &[u8]) -> Option<(bool, bool, bool)> {
        if reply.len() < SMALLEST || reply.len() % 8 != 0 {
            return None;
        }
        let n = reply.len();
        Some((reply[n - 4] != 0, reply[n - 3] != 0, reply[n - 2] != 0))
    }

    /// A NUL-padded name out of the structure.
    pub fn name(reply: &[u8], at: usize) -> Option<&str> {
        let end = at.checked_add(NAME_BYTES)?;
        if reply.len() < end {
            return None;
        }
        let bytes = &reply[at..end];
        let text = &bytes[..bytes.iter().position(|b| *b == 0).unwrap_or(NAME_BYTES)];
        core::str::from_utf8(text).ok()
    }

    pub fn word(reply: &[u8], at: usize) -> Option<u32> {
        Some(u32::from_le_bytes(reply.get(at..at + 4)?.try_into().ok()?))
    }

    pub fn long(reply: &[u8], at: usize) -> Option<u64> {
        Some(u64::from_le_bytes(reply.get(at..at + 8)?.try_into().ok()?))
    }

    /// How many texture clusters the enabled graphics clusters hold.
    ///
    /// Counted the way nouveau counts it: a cluster contributes only
    /// if its bit is set in the mask, and then its own mask is
    /// counted. Reading every entry regardless would add the clusters
    /// that are fused off.
    pub fn clusters(reply: &[u8]) -> Option<(u32, u32)> {
        let mask = word(reply, GPC_MASK)?;
        let mut gpcs = 0;
        let mut tpcs = 0;
        for n in 0..MAX_GPC {
            if mask >> n & 1 == 0 {
                continue;
            }
            gpcs += 1;
            tpcs += word(reply, TPC_INFO + n * PER_GPC + 4)?.count_ones();
        }
        Some((gpcs, tpcs))
    }

    /// Whether three numbers look like handles GSP-RM made rather than
    /// like whatever happened to be at that offset.
    ///
    /// A client, a device and a subdevice are three separate objects,
    /// so their handles are three different non-zero numbers. Zero is
    /// the null handle. This does not prove the offsets are right - it
    /// catches the reading landing in a run of zeroes or a repeated
    /// value, which is what a wrong offset in a mostly-zero structure
    /// looks like.
    pub fn plausible(h: (u32, u32, u32)) -> bool {
        let (a, b, c) = h;
        a != 0 && b != 0 && c != 0 && a != b && b != c && a != c
    }
}

// ---- asking the card a question --------------------------------------

/// `GSP_RM_CONTROL` - call a control command on one of the firmware's
/// own objects.
///
/// This is the door to the rest of the interface. Every one of the
/// hundreds of `NV2080_CTRL_CMD_*` commands is sent through this one
/// message: a handle to call it on, the command number, a size, and
/// the command's own parameters after.
///
/// `rpc_gsp_rm_control_v03_00` is flat and six words long, which makes
/// it the cheapest thing in this interface to get right. The expensive
/// part is each command's parameters, and they are per-command.
pub mod control {
    pub const HCLIENT: usize = 0;
    pub const HOBJECT: usize = 4;
    pub const CMD: usize = 8;
    pub const STATUS: usize = 12;
    pub const PARAMS_SIZE: usize = 16;
    pub const FLAGS: usize = 20;
    pub const PARAMS: usize = 24;
    pub const BYTES: usize = 24;

    /// `RMAPI_RPC_FLAGS_NONE`, which is what a flat command sends.
    /// The other flags are for serialised parameters and for copying
    /// results back on error, neither of which applies here.
    pub const FLAGS_NONE: u32 = 0;

    /// `NV2080_CTRL_CMD_GPU_GET_FERMI_GPC_INFO`.
    ///
    /// Chosen as the first question to ask because its whole parameter
    /// structure is one word - `NvU32 gpcMask` - and because the
    /// answer can be checked against something already known. A GA106
    /// has three graphics processing clusters, so a mask with three
    /// bits set is the card agreeing with its own part number, and
    /// that is the difference between handles that look plausible and
    /// handles that work.
    pub const GET_FERMI_GPC_INFO: u32 = 0x2080_0137;
    /// Its parameters: one word, which the firmware fills in.
    pub const GPC_INFO_BYTES: usize = 4;

    /// What a channel needs to know before it can be built, in three
    /// questions the card can answer through the control path that
    /// already works.
    /// Controls on the **device**, about address spaces.
    ///
    /// These go to the device handle, not the subdevice - the interface
    /// id in the command number says so (`0x8018xx` is
    /// `FINN_NV01_DEVICE_0_DMA_INTERFACE_ID`), and sending one to the
    /// subdevice gets an object-handle error rather than anything
    /// informative.
    pub mod dma {
        /// `NV0080_CTRL_CMD_DMA_SET_PAGE_DIRECTORY`.
        ///
        /// "Move an existing VA space to an externally-managed
        /// top-level page directory. **The VA space must have been
        /// created in SHARED_MANAGEMENT mode.**" - which is the whole
        /// finding, quoted because the first address space this driver
        /// made was allocated with no flags at all, so this call could
        /// never have worked on it.
        ///
        /// The header also warns that every channel on the space must
        /// be idle and unscheduled across this call, and that it is the
        /// caller's job to ensure it. Doing this before any channel
        /// exists satisfies that trivially.
        pub const SET_PAGE_DIRECTORY: u32 = 0x0080_1813;

        /// `NV0080_CTRL_DMA_SET_PAGE_DIRECTORY_PARAMS`:
        ///
        /// ```c
        /// NvU64    physAddress;  //  0, aligned 8
        /// NvU32    numEntries;   //  8
        /// NvU32    flags;        // 12
        /// NvHandle hVASpace;     // 16
        /// NvU32    chId;         // 20
        /// NvU32    subDeviceId;  // 24  - id + 1, or 0 for broadcast
        /// NvU32    pasid;        // 28
        /// ```
        pub const PHYS_ADDRESS: usize = 0;
        pub const NUM_ENTRIES: usize = 8;
        pub const FLAGS: usize = 12;
        pub const HVASPACE: usize = 16;
        pub const CH_ID: usize = 20;
        pub const SUB_DEVICE_ID: usize = 24;
        pub const PASID: usize = 28;
        pub const BYTES: usize = 32;

        /// Which aperture the page directory itself sits in.
        pub const APERTURE_VIDMEM: u32 = 0;
        pub const APERTURE_SYSMEM_COHERENT: u32 = 1;
        pub const APERTURE_SYSMEM_NONCOHERENT: u32 = 2;
        /// Update every channel on the space and ignore `chId`.
        pub const ALL_CHANNELS: u32 = 1 << 3;

        /// `NV0080_CTRL_CMD_DMA_UNSET_PAGE_DIRECTORY` - hand the tables
        /// back. Worth having because leaving the firmware pointed at a
        /// page directory in host memory that this kernel is about to
        /// stop existing is exactly the kind of parting gift that has
        /// already brought the display back wrong twice.
        pub const UNSET_PAGE_DIRECTORY: u32 = 0x0080_1814;

        /// `NV0080_CTRL_DMA_UNSET_PAGE_DIRECTORY_PARAMS` - eight bytes,
        /// the address space handle and a broadcast subdevice id.
        pub const UNSET_BYTES: usize = 8;

        pub fn unset_page_directory(out: &mut [u8], vaspace: u32)
            -> Option<usize>
        {
            if out.len() < UNSET_BYTES {
                return None;
            }
            out[..4].copy_from_slice(&vaspace.to_le_bytes());
            out[4..8].copy_from_slice(&0u32.to_le_bytes());
            Some(UNSET_BYTES)
        }

        pub fn set_page_directory(out: &mut [u8], at: u64, entries: u32,
                                  aperture: u32, vaspace: u32)
            -> Option<usize>
        {
            if out.len() < BYTES {
                return None;
            }
            for b in out[..BYTES].iter_mut() {
                *b = 0;
            }
            out[PHYS_ADDRESS..PHYS_ADDRESS + 8]
                .copy_from_slice(&at.to_le_bytes());
            out[NUM_ENTRIES..NUM_ENTRIES + 4]
                .copy_from_slice(&entries.to_le_bytes());
            out[FLAGS..FLAGS + 4]
                .copy_from_slice(&(aperture | ALL_CHANNELS).to_le_bytes());
            out[HVASPACE..HVASPACE + 4]
                .copy_from_slice(&vaspace.to_le_bytes());
            Some(BYTES)
        }
    }

    /// The graphics engine's context machinery, over two controls.
    ///
    /// A graphics channel does not run on goodwill: before the first
    /// `AMPERE_B` object can exist, the *client* must allocate every
    /// context buffer the engine will ever touch - the firmware
    /// allocates none of them - and tell the firmware where they are.
    /// The firmware then builds the golden context image itself, on
    /// the first 3D-class allocation, with no FECS methods and no
    /// submitted work from this side. Two controls carry the whole
    /// arrangement.
    pub mod gr {
        /// `NV2080_CTRL_CMD_INTERNAL_STATIC_KGR_GET_CONTEXT_BUFFERS_INFO`.
        ///
        /// Internal: the firmware answers it only on its own internal
        /// subdevice, whose handle rides in the static info at 2160.
        /// The reply is 8 engines x 25 buffers x {size, alignment} -
        /// 1600 bytes - and GR0 is engine 0. An entry of 0 or
        /// 0xffffffff means "no such buffer on this part".
        pub const CONTEXT_BUFFERS_INFO: u32 = 0x2080_0a32;
        pub const INFO_BYTES: usize = 1600;
        /// Within engine 0: buffer index `i` sits at `i * 8`.
        pub fn info(reply: &[u8], index: usize) -> Option<(u32, u32)> {
            let at = index * 8;
            let size = reply.get(at..at + 4)
                .and_then(|b| b.try_into().ok())
                .map(u32::from_le_bytes)?;
            let align = reply.get(at + 4..at + 8)
                .and_then(|b| b.try_into().ok())
                .map(u32::from_le_bytes)?;
            Some((size, align))
        }

        /// Indices into that table, from `ctrl0080fifo.h`'s
        /// `ENGINE_CONTEXT_PROPERTIES_ENGINE_ID_*`.
        pub const IDX_MAIN: usize = 0x00;
        pub const IDX_PATCH: usize = 0x10;
        pub const IDX_BUNDLE_CB: usize = 0x11;
        pub const IDX_PAGEPOOL: usize = 0x0d;
        pub const IDX_ATTRIBUTE_CB: usize = 0x13;
        pub const IDX_RTV_CB: usize = 0x14;
        pub const IDX_FECS_EVENT: usize = 0x17;
        pub const IDX_PRIV_ACCESS: usize = 0x18;

        /// `NV2080_CTRL_CMD_GPU_PROMOTE_CTX` - handing the buffer list
        /// over. Issued on **our own subdevice**, naming the channel.
        pub const PROMOTE_CTX: u32 = 0x2080_012b;
        /// 0x30 of header, then sixteen 32-byte entries.
        pub const PROMOTE_BYTES: usize = 0x30 + 16 * 32;
        pub const P_ENGINE_TYPE: usize = 0x00;
        pub const P_HCHANCLIENT: usize = 0x0c;
        pub const P_HOBJECT: usize = 0x10;
        pub const P_ENTRY_COUNT: usize = 0x28;
        pub const P_ENTRIES: usize = 0x30;

        /// One entry: where a buffer is, physically and virtually.
        pub const E_PHYS: usize = 0x00;
        pub const E_VIRT: usize = 0x08;
        pub const E_SIZE: usize = 0x10;
        pub const E_PHYS_ATTR: usize = 0x18;
        pub const E_BUFFER_ID: usize = 0x1c;
        pub const E_INIT: usize = 0x1e;
        pub const E_NONMAPPED: usize = 0x1f;
        pub const E_BYTES: usize = 32;

        /// physAttr: aperture in bits 1:0 (VIDMEM 0), GPU_CACHEABLE_NO
        /// at bit 2 - the value the reference stack passes for every
        /// vidmem context buffer.
        pub const ATTR_VIDMEM_UNCACHED: u32 = 4;

        /// The PROMOTE buffer ids, from `ctrl2080gpu.h`.
        pub const ID_MAIN: u16 = 0;
        pub const ID_PATCH: u16 = 2;
        pub const ID_BUNDLE_CB: u16 = 3;
        pub const ID_PAGEPOOL: u16 = 4;
        pub const ID_ATTRIBUTE_CB: u16 = 5;
        pub const ID_RTV_CB: u16 = 6;
        pub const ID_FECS_EVENT: u16 = 9;
        pub const ID_PRIV_ACCESS: u16 = 10;
        pub const ID_UNRESTRICTED: u16 = 11;

        /// Write the fixed head of the params.
        pub fn begin(out: &mut [u8], client: u32, channel: u32,
                     entries: u32) -> Option<usize> {
            if out.len() < PROMOTE_BYTES {
                return None;
            }
            for b in out[..PROMOTE_BYTES].iter_mut() {
                *b = 0;
            }
            out[P_ENGINE_TYPE..P_ENGINE_TYPE + 4]
                .copy_from_slice(&1u32.to_le_bytes());
            out[P_HCHANCLIENT..P_HCHANCLIENT + 4]
                .copy_from_slice(&client.to_le_bytes());
            out[P_HOBJECT..P_HOBJECT + 4]
                .copy_from_slice(&channel.to_le_bytes());
            out[P_ENTRY_COUNT..P_ENTRY_COUNT + 4]
                .copy_from_slice(&entries.to_le_bytes());
            Some(PROMOTE_BYTES)
        }

        /// Write entry `n`. A `virt` of zero with `initialise` set
        /// marks the entry non-mapped, which is how the one buffer the
        /// golden pass does not map travels.
        pub fn entry(out: &mut [u8], n: usize, id: u16, phys: u64,
                     virt: u64, size: u64, initialise: bool) {
            let at = P_ENTRIES + n * E_BYTES;
            if initialise {
                out[at + E_PHYS..at + E_PHYS + 8]
                    .copy_from_slice(&phys.to_le_bytes());
                out[at + E_SIZE..at + E_SIZE + 8]
                    .copy_from_slice(&size.to_le_bytes());
                out[at + E_PHYS_ATTR..at + E_PHYS_ATTR + 4]
                    .copy_from_slice(&ATTR_VIDMEM_UNCACHED.to_le_bytes());
            }
            out[at + E_VIRT..at + E_VIRT + 8]
                .copy_from_slice(&virt.to_le_bytes());
            out[at + E_BUFFER_ID..at + E_BUFFER_ID + 2]
                .copy_from_slice(&id.to_le_bytes());
            out[at + E_INIT] = u8::from(initialise);
            out[at + E_NONMAPPED] = u8::from(virt == 0);
        }
    }

    pub mod discovery {
        /// `NV2080_CTRL_CMD_INTERNAL_GPU_GET_CHIP_INFO`. 92 bytes.
        ///
        /// Wanted for one field: `regBases[NV_REG_BASE_USERMODE]`,
        /// which is where the doorbell lives. Reading it beats
        /// hardcoding `0x810000`, and the rest of the structure is a
        /// free cross-check - `pciDeviceId` has to match the 0x2520
        /// this driver already found in configuration space, through a
        /// path that shares nothing with this one.
        pub const CHIP_INFO: u32 = 0x2080_0a36;
        pub mod chip {
            pub const CHIP_SUB_REV: usize = 0;
            pub const EMULATION_REV1: usize = 4;
            pub const IS_CMP_SKU: usize = 8;
            pub const BAR1_SIZE: usize = 12;
            pub const PCI_DEVICE_ID: usize = 16;
            pub const PCI_SUB_DEVICE_ID: usize = 20;
            pub const PCI_REVISION_ID: usize = 24;
            pub const REG_BASES: usize = 28;
            pub const REG_BASE_COUNT: usize = 16;
            pub const BYTES: usize = 92;

            /// `NV_REG_BASE_USERMODE`, counted off the enum rather than
            /// taken on trust.
            pub const USERMODE: usize = 4;

            pub fn reg_base(reply: &[u8], which: usize) -> Option<u32> {
                if which >= REG_BASE_COUNT {
                    return None;
                }
                let at = REG_BASES + which * 4;
                if reply.len() < at + 4 {
                    return None;
                }
                Some(u32::from_le_bytes(reply[at..at + 4].try_into().ok()?))
            }
        }

        /// `NV2080_CTRL_CMD_CE_GET_FAULT_METHOD_BUFFER_SIZE`. One word.
        ///
        /// The method buffer is not optional - the firmware asserts the
        /// descriptor has a non-zero base and size - and its size is
        /// the firmware's to state, so it is asked for rather than
        /// assumed.
        pub const CE_METHOD_BUFFER_SIZE: u32 = 0x2080_2a08;
        pub const METHOD_BUFFER_BYTES: usize = 4;

        /// `NV2080_CTRL_CMD_FIFO_GET_DEVICE_INFO_TABLE`. 3212 bytes.
        ///
        /// Which engine is on which runlist. The runlist id goes into
        /// the doorbell token, so getting it wrong rings a bell nobody
        /// is listening for.
        ///
        /// A 32-entry table of 100-byte entries behind three words, and
        /// comfortably inside the ~64 KiB a message can carry.
        pub const DEVICE_INFO_TABLE: u32 = 0x2080_1112;
        pub mod devices {
            pub const BASE_INDEX: usize = 0;
            pub const NUM_ENTRIES: usize = 4;
            pub const B_MORE: usize = 8;
            pub const ENTRIES: usize = 12;
            pub const PER_ENTRY: usize = 100;
            pub const MAX_ENTRIES: usize = 32;
            pub const BYTES: usize = ENTRIES + MAX_ENTRIES * PER_ENTRY;

            /// Within an entry.
            pub const ENGINE_DATA: usize = 0;
            pub const PBDMA_IDS: usize = 64;
            pub const PBDMA_FAULT_IDS: usize = 72;
            pub const NUM_PBDMAS: usize = 80;
            pub const ENGINE_NAME: usize = 84;
            pub const NAME_BYTES: usize = 16;

            /// Indices into `engineData`, counted off the enum in
            /// `g_kernel_fifo_nvoc.h` rather than taken from a summary:
            /// `ENG_DESC` is 0, `FIFO_TAG` 1, and so on.
            pub const RM_ENGINE_TYPE: usize = 2;
            pub const RUNLIST: usize = 3;
            pub const RUNLIST_PRI_BASE: usize = 11;
            pub const CHRAM_PRI_BASE: usize = 14;

            pub fn count(reply: &[u8]) -> Option<usize> {
                if reply.len() < BYTES {
                    return None;
                }
                let n = u32::from_le_bytes(
                    reply[NUM_ENTRIES..NUM_ENTRIES + 4].try_into().ok()?)
                    as usize;
                if n > MAX_ENTRIES { None } else { Some(n) }
            }

            pub fn data(reply: &[u8], entry: usize, which: usize)
                -> Option<u32>
            {
                if entry >= MAX_ENTRIES || which >= 16 {
                    return None;
                }
                let at = ENTRIES + entry * PER_ENTRY + ENGINE_DATA + which * 4;
                if reply.len() < at + 4 {
                    return None;
                }
                Some(u32::from_le_bytes(reply[at..at + 4].try_into().ok()?))
            }

            pub fn name(reply: &[u8], entry: usize) -> &str {
                let at = ENTRIES + entry * PER_ENTRY + ENGINE_NAME;
                let end = core::cmp::min(at + NAME_BYTES, reply.len());
                if at >= end {
                    return "";
                }
                let bytes = &reply[at..end];
                let n = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
                core::str::from_utf8(&bytes[..n]).unwrap_or("")
            }
        }
    }

    /// `NV2080_CTRL_CMD_INTERNAL_INTR_GET_KERNEL_TABLE`.
    ///
    /// Which interrupt vector belongs to which engine. The host does
    /// not get to choose and cannot derive it: on GA100 and later the
    /// assignment is the firmware's, and the only way to learn it is to
    /// ask. An mmiotrace of nouveau on this card shows it arming leaf 4
    /// bit 27 and later leaf 4 bit 26, and only bit 26 ever firing,
    /// while our own boot latched bit 27 - two drivers, one card,
    /// different bits. So a constant here would be a guess that
    /// happened to work on one trace.
    pub const INTERNAL_INTR_GET_KERNEL_TABLE: u32 = 0x2080_0a5c;

    /// `NV2080_CTRL_INTERNAL_INTR_GET_KERNEL_TABLE_PARAMS`.
    ///
    /// ```c
    /// typedef struct {
    ///     NvU16 engineIdx;
    ///     NvU32 pmcIntrMask;
    ///     NvU32 vectorStall;
    ///     NvU32 vectorNonStall;
    /// } ..._ENTRY;                           // 16 bytes, aligned to 4
    ///
    /// typedef struct {
    ///     NvU32 tableLen;                    // at 0
    ///     ..._ENTRY table[128];              // at 4, 2048 bytes
    ///     NV2080_INTR_CATEGORY_SUBTREE_MAP subtreeMap[7];  // at 2052
    /// } ..._PARAMS;                          // 2066, padded to 2068
    /// ```
    ///
    /// `engineIdx` is two bytes followed by two of padding, which is
    /// the only part of this worth getting wrong: reading it as a word
    /// gives an engine index with the bottom of `pmcIntrMask` in it.
    pub mod intr_table {
        pub const MAX_ENTRIES: usize = 128;
        pub const CATEGORIES: usize = 7;
        pub const ENTRY_BYTES: usize = 16;
        pub const TABLE_LEN: usize = 0;
        pub const TABLE: usize = 4;
        pub const SUBTREE_MAP: usize = TABLE + MAX_ENTRIES * ENTRY_BYTES;
        pub const BYTES: usize = {
            let unpadded = SUBTREE_MAP + CATEGORIES * 2;
            (unpadded + 3) & !3
        };

        pub struct Entry {
            pub engine: u16,
            pub pmc_mask: u32,
            pub stall: u32,
            pub non_stall: u32,
        }

        /// How many entries the firmware says it filled in, clamped to
        /// what the structure can hold - a length it cannot be is a
        /// reason to stop reading, not a reason to read past the end.
        pub fn length(params: &[u8]) -> Option<usize> {
            if params.len() < BYTES {
                return None;
            }
            let n = u32::from_le_bytes(
                params[TABLE_LEN..TABLE_LEN + 4].try_into().ok()?) as usize;
            if n > MAX_ENTRIES { None } else { Some(n) }
        }

        pub fn entry(params: &[u8], index: usize) -> Option<Entry> {
            if index >= MAX_ENTRIES || params.len() < BYTES {
                return None;
            }
            let at = TABLE + index * ENTRY_BYTES;
            let word = |o: usize| -> u32 {
                u32::from_le_bytes(params[at + o..at + o + 4].try_into().unwrap())
            };
            Some(Entry {
                engine: u16::from_le_bytes(
                    params[at..at + 2].try_into().ok()?),
                pmc_mask: word(4),
                stall: word(8),
                non_stall: word(12),
            })
        }

        /// The subtree range for one of the seven interrupt categories.
        /// `NV2080_INTR_INVALID_SUBTREE` is 0xff.
        pub fn category(params: &[u8], index: usize) -> Option<(u8, u8)> {
            if index >= CATEGORIES || params.len() < BYTES {
                return None;
            }
            let at = SUBTREE_MAP + index * 2;
            Some((params[at], params[at + 1]))
        }

        pub fn category_name(index: usize) -> &'static str {
            match index {
                0 => "default",
                1 => "esched driven engine",
                2 => "esched driven engine notification",
                3 => "runlist",
                4 => "runlist notification",
                5 => "uvm owned",
                6 => "uvm shared",
                _ => "out of range",
            }
        }

        /// Find one engine's vectors.
        pub fn vectors_for(params: &[u8], engine: u16) -> Option<(u32, u32)> {
            let n = length(params)?;
            for index in 0..n {
                let e = entry(params, index)?;
                if e.engine == engine {
                    return Some((e.stall, e.non_stall));
                }
            }
            None
        }
    }

    /// Lay out a control call. Returns how long the message body is.
    pub fn build(out: &mut [u8], client: u32, object: u32, cmd: u32,
                 params: &[u8]) -> Option<usize> {
        let total = BYTES + params.len();
        if out.len() < total {
            return None;
        }
        for b in out[..total].iter_mut() {
            *b = 0;
        }
        let mut put = |at: usize, v: u32| {
            out[at..at + 4].copy_from_slice(&v.to_le_bytes());
        };
        put(HCLIENT, client);
        put(HOBJECT, object);
        put(CMD, cmd);
        // `status` is the reply's field, not the call's.
        put(PARAMS_SIZE, params.len() as u32);
        put(FLAGS, FLAGS_NONE);
        out[PARAMS..total].copy_from_slice(params);
        Some(total)
    }

    /// What the firmware made of it, and whatever it wrote back.
    pub fn answer(reply: &[u8]) -> Option<(u32, &[u8])> {
        if reply.len() < BYTES {
            return None;
        }
        let status = u32::from_le_bytes(reply[STATUS..STATUS + 4].try_into().ok()?);
        let size = u32::from_le_bytes(
            reply[PARAMS_SIZE..PARAMS_SIZE + 4].try_into().ok()?) as usize;
        // The size it reports has to be a size the reply can hold -
        // otherwise this would hand back a slice built from a number
        // the card chose.
        if BYTES + size > reply.len() {
            return None;
        }
        Some((status, &reply[PARAMS..PARAMS + size]))
    }
}

/// The pushbuffer: what actually goes down the channel.
///
/// Everything in here is encoding, no I/O - the format of a method
/// header, of a GPFIFO entry, and of the one method sequence this
/// driver knows how to say: *write this value to this address and tell
/// me when you have*. All of it from `clc56f.h` at 535.183.01, read
/// rather than remembered, because this class carries **two** semaphore
/// method families with opposite encodings - `SEMAPHORED`'s RELEASE is
/// 0x2 and its WFI field reads EN=0/DIS=1, while `SEM_EXECUTE`'s
/// RELEASE is 0x1 and its WFI field reads DIS=0/EN=1. Two research
/// agents each brought back one family as "the" encoding, and only
/// their disagreement sent anyone to the header. This driver uses the
/// `SEM_ADDR_LO..SEM_EXECUTE` family at 0x5c-0x6c.
pub mod gpfifo {
    /// A method header: `SEC_OP_INC_METHOD` in bits 31:29, the count
    /// of data words in 28:16, the subchannel in 15:13, and the method
    /// address **divided by four** in 11:0. Incrementing, so `count`
    /// consecutive methods take `count` data words after this one.
    pub fn header(method: u32, count: u32, subchannel: u32) -> u32 {
        (1 << 29) | (count << 16) | (subchannel << 13) | (method >> 2)
    }

    /// The host semaphore methods. Host methods: the PBDMA itself
    /// executes them, no engine involved, which is what makes a
    /// semaphore release the first thing worth submitting - it tests
    /// the whole road (ring, fetch, method decode, address
    /// translation, memory write) with no engine on the far end to be
    /// wrong about.
    pub const SEM_ADDR_LO: u32 = 0x5c;
    pub const SEM_ADDR_HI: u32 = 0x60;
    pub const SEM_PAYLOAD_LO: u32 = 0x64;
    pub const SEM_PAYLOAD_HI: u32 = 0x68;
    pub const SEM_EXECUTE: u32 = 0x6c;

    /// `SEM_EXECUTE` for a plain 32-bit release: OPERATION_RELEASE is
    /// **0x1** in bits 2:0 (not the 0x2 of the other family), WFI
    /// disabled (0 in bit 20 - there is no engine work to wait for),
    /// 32-bit payload (0 in bit 24), no timestamp (0 in bit 25).
    pub const EXECUTE_RELEASE: u32 = 0x1;

    /// The five data words of a release, in method order. The address
    /// is split low/high with the low word's bottom two bits clear -
    /// the field is 31:2 - and the high field is eight bits, which
    /// also says how big an address the hardware will take: 40 bits.
    pub fn release(semaphore_va: u64, payload: u32) -> [u32; 6] {
        [
            header(SEM_ADDR_LO, 5, 0),
            (semaphore_va & 0xffff_fffc) as u32,
            ((semaphore_va >> 32) & 0xff) as u32,
            payload,
            0,
            EXECUTE_RELEASE,
        ]
    }

    /// A GPFIFO entry: 64 bits naming a pushbuffer segment.
    ///
    /// The low word is the segment's address, bits 31:2, with bit 0 as
    /// FETCH_UNCONDITIONAL = 0. The high word is address bits 39:32 in
    /// 7:0, the length **in words** in 30:10, LEVEL_MAIN = 0 in bit 9
    /// and SYNC_PROCEED = 0 in bit 31.
    pub fn entry(pushbuffer_va: u64, words: u32) -> (u32, u32) {
        ((pushbuffer_va & 0xffff_fffc) as u32,
         (((pushbuffer_va >> 32) & 0xff) as u32) | (words << 10))
    }

    /// The graphics engine's proof of life: `SET_OBJECT` on
    /// subchannel 0 - the 3D engine's fixed slot - then the four
    /// report-semaphore methods at 0x1b00. D is OPERATION_RELEASE with
    /// PIPELINE_LOCATION_ALL in bits 15:12 and STRUCTURE_SIZE_ONE_WORD
    /// at bit 28: order the release behind everything in the pipe, and
    /// write just the payload word. The exact GR analog of the copy
    /// engine's LAUNCH of nothing.
    pub const GR_SUBCHANNEL: u32 = 0;
    pub const GR_REPORT_SEMAPHORE_A: u32 = 0x1b00;
    pub const GR_REPORT_D_RELEASE_ONE_WORD: u32 = 0x1000_f000;

    /// The same release with AWAKEN at bit 20: the report also raises
    /// the engine's non-stalling interrupt, so a sleeping waiter is
    /// woken instead of a spinning one noticing.
    pub const GR_REPORT_D_RELEASE_AWAKEN: u32 =
        GR_REPORT_D_RELEASE_ONE_WORD | (1 << 20);

    pub fn gr_release(class_engine_id: u32, semaphore_va: u64,
                      payload: u32) -> [u32; 7] {
        [
            header(SET_OBJECT, 1, GR_SUBCHANNEL),
            class_engine_id,
            header(GR_REPORT_SEMAPHORE_A, 4, GR_SUBCHANNEL),
            ((semaphore_va >> 32) & 0xff) as u32,
            (semaphore_va & 0xffff_ffff) as u32,
            payload,
            GR_REPORT_D_RELEASE_ONE_WORD,
        ]
    }

    // ---- the clear ------------------------------------------------------
    //
    // The first work with a visible result: point a render target at
    // memory, bound it with the surface clip, and ask the ROP to fill
    // it with a colour. Every method and field below is from
    // `clc797.h` (the 535 tree, MIT); the two facts that are not in
    // any header - WIDTH is the row pitch in **bytes** under
    // LAYOUT_PITCH, and the clear values are **f32s** - are from
    // Mesa, where an integer where a float belongs clears to black
    // and a pixel width where bytes belong skews every row.

    /// `NVC797_SET_COLOR_CLEAR_VALUE(0)` - four f32s, R G B A.
    pub const GR_SET_COLOR_CLEAR_VALUE: u32 = 0x0d80;
    /// `NVC797_SET_SURFACE_CLIP_HORIZONTAL` / `_VERTICAL` - x | w<<16,
    /// then y | h<<16. This, not the scissor, is what bounds a
    /// CLEAR_SURFACE when the control word below is zero.
    pub const GR_SET_SURFACE_CLIP: u32 = 0x0ff4;
    /// `NVC797_SET_CLEAR_SURFACE_CONTROL` - zero: no stencil mask, no
    /// clear rect, no scissor, no viewport clip. The surface clip
    /// alone bounds the clear.
    pub const GR_SET_CLEAR_SURFACE_CONTROL: u32 = 0x10f8;
    /// `NVC797_SET_CT_SELECT` - how many colour targets, in bits 3:0.
    pub const GR_SET_CT_SELECT: u32 = 0x121c;
    /// `NVC797_SET_COLOR_TARGET_A(0)` - nine consecutive methods:
    /// address upper (7:0) and lower, WIDTH, HEIGHT, FORMAT, MEMORY,
    /// THIRD_DIMENSION, ARRAY_PITCH, LAYER.
    pub const GR_SET_COLOR_TARGET: u32 = 0x0800;
    /// `NVC797_SET_ZT_SELECT` - zero depth targets.
    pub const GR_SET_ZT_SELECT: u32 = 0x1538;
    /// `NVC797_SET_ANTI_ALIAS` - SAMPLES_MODE_1X1 is zero.
    pub const GR_SET_ANTI_ALIAS: u32 = 0x15d0;
    /// `NVC797_SET_RENDER_ENABLE_OVERRIDE` - MODE_ALWAYS_RENDER, so no
    /// unknown render-enable state in the golden image can veto the
    /// clear silently.
    pub const GR_SET_RENDER_ENABLE_OVERRIDE: u32 = 0x1944;
    pub const GR_OVERRIDE_ALWAYS: u32 = 1;
    /// `NVC797_CLEAR_SURFACE`.
    pub const GR_CLEAR_SURFACE: u32 = 0x19d0;
    /// R, G, B and A enables - bits 2 through 5. MRT_SELECT zero
    /// names colour target 0.
    pub const GR_CLEAR_RGBA: u32 = 0x3c;
    /// `_FORMAT_V_A8R8G8B8` - the one that matches a BGRX-in-memory
    /// scanout. Its R/B-swapped twin paints the wrong colour, which
    /// reads as a half-failure and wastes a boot.
    pub const GR_FORMAT_A8R8G8B8: u32 = 0xcf;
    /// `_MEMORY_LAYOUT_PITCH` at bit 12. Everything else in the
    /// MEMORY word stays zero for a linear target.
    pub const GR_LAYOUT_PITCH: u32 = 1 << 12;

    /// A pitch-linear render target. `pitch` is bytes per row, and
    /// both it and `va` must be 128-byte aligned - the reference
    /// drivers use 256 and so does this one.
    #[derive(Clone, Copy)]
    pub struct ClearTarget {
        pub va: u64,
        pub pitch: u32,
        pub height: u32,
    }

    /// The thirty-seven words that clear a rectangle of a target.
    ///
    /// State first - every known silent-failure mode gets an explicit
    /// write - then CLEAR_SURFACE, then the report semaphore, whose
    /// end-of-pipe ordering means its payload lands only after the
    /// clear retired. `clip` is x, y, width, height in pixels;
    /// `rgba` is the four clear values as f32 bit patterns.
    pub fn gr_clear(class_engine_id: u32, target: &ClearTarget,
                    clip: (u32, u32, u32, u32), rgba: [u32; 4],
                    semaphore_va: u64, payload: u32) -> [u32; 37] {
        let (x, y, w, h) = clip;
        [
            header(SET_OBJECT, 1, GR_SUBCHANNEL),
            class_engine_id,
            header(GR_SET_COLOR_CLEAR_VALUE, 4, GR_SUBCHANNEL),
            rgba[0],
            rgba[1],
            rgba[2],
            rgba[3],
            header(GR_SET_SURFACE_CLIP, 2, GR_SUBCHANNEL),
            (x & 0xffff) | (w << 16),
            (y & 0xffff) | (h << 16),
            header(GR_SET_CLEAR_SURFACE_CONTROL, 1, GR_SUBCHANNEL),
            0,
            header(GR_SET_CT_SELECT, 1, GR_SUBCHANNEL),
            1,
            header(GR_SET_COLOR_TARGET, 9, GR_SUBCHANNEL),
            ((target.va >> 32) & 0xff) as u32,
            (target.va & 0xffff_ffff) as u32,
            target.pitch,
            target.height,
            GR_FORMAT_A8R8G8B8,
            GR_LAYOUT_PITCH,
            1, // THIRD_DIMENSION: one layer. Zero layers is a no-op.
            0, // ARRAY_PITCH: irrelevant with one layer.
            0, // LAYER: the zeroth.
            header(GR_SET_ZT_SELECT, 1, GR_SUBCHANNEL),
            0,
            header(GR_SET_ANTI_ALIAS, 1, GR_SUBCHANNEL),
            0,
            header(GR_SET_RENDER_ENABLE_OVERRIDE, 1, GR_SUBCHANNEL),
            GR_OVERRIDE_ALWAYS,
            header(GR_CLEAR_SURFACE, 1, GR_SUBCHANNEL),
            GR_CLEAR_RGBA,
            header(GR_REPORT_SEMAPHORE_A, 4, GR_SUBCHANNEL),
            ((semaphore_va >> 32) & 0xff) as u32,
            (semaphore_va & 0xffff_ffff) as u32,
            payload,
            GR_REPORT_D_RELEASE_ONE_WORD,
        ]
    }

    /// The same clear whose report also interrupts: word 36 - the
    /// REPORT_SEMAPHORE_D - gains AWAKEN, nothing else moves. Kept as
    /// a delegate so the two cannot drift apart.
    pub fn gr_clear_awaken(class_engine_id: u32, target: &ClearTarget,
                           clip: (u32, u32, u32, u32), rgba: [u32; 4],
                           semaphore_va: u64, payload: u32) -> [u32; 37] {
        let mut words = gr_clear(class_engine_id, target, clip, rgba,
                                 semaphore_va, payload);
        words[36] = GR_REPORT_D_RELEASE_AWAKEN;
        words
    }

    /// Where the two ring pointers live inside USERD. `GPGet` the
    /// hardware's, read-only to us; `GPPut` ours. Both are entry
    /// indices, not byte offsets.
    pub const GP_GET: usize = 0x88;
    pub const GP_PUT: usize = 0x8c;

    // ---- the copy engine's own release ---------------------------------
    //
    // The host semaphore proved the road; this proves an *engine*
    // drives on it. The methods are the copy engine class's own -
    // `clc7b5.h` - sent on the engine's subchannel, and the release is
    // a LAUNCH_DMA that transfers nothing: DATA_TRANSFER_TYPE_NONE
    // with SEMAPHORE_TYPE_RELEASE_ONE_WORD_SEMAPHORE, which makes the
    // engine's whole job "write this word here and flush".

    /// Host method 0: name the class an engine's subchannel speaks.
    /// The data is not the class number - it is the `classEngineID`
    /// the firmware computes for the object, asked for through
    /// `NV906F_CTRL_GET_CLASS_ENGINEID` on the channel, which is
    /// exactly what the vendor's own push library does before it
    /// speaks to any engine.
    pub const SET_OBJECT: u32 = 0x0000;

    /// The fixed subchannel for the copy engine. Since Kepler the
    /// subchannel-to-engine routing is a convention of the hardware:
    /// graphics on 0, compute on 1, the copy engine on 4, software on
    /// 5 through 7.
    pub const COPY_SUBCHANNEL: u32 = 4;

    /// `NVC7B5_SET_SEMAPHORE_A` - address bits 48:32 in a 17-bit field.
    pub const CE_SEMAPHORE_A: u32 = 0x240;
    /// `.._B` - address bits 31:0. `.._PAYLOAD` follows at 0x248.
    pub const CE_SEMAPHORE_B: u32 = 0x244;
    /// `NVC7B5_LAUNCH_DMA`.
    pub const CE_LAUNCH: u32 = 0x300;

    /// LAUNCH_DMA for a bare release: transfer type NONE (1:0 = 0),
    /// FLUSH_ENABLE at bit 2, SEMAPHORE_TYPE at 4:3 = 1 for a one-word
    /// release, interrupt NONE.
    pub const CE_LAUNCH_RELEASE: u32 = (1 << 2) | (1 << 3);

    /// A host semaphore acquire: the channel's method processor
    /// stops at this word until the memory reads exactly the
    /// payload. The one ordering tool a single channel needs when
    /// two engines share it - the copy below must not start until
    /// the draw above has retired, and the draw's own report
    /// semaphore is the fence.
    pub const EXECUTE_ACQUIRE: u32 = 0x0;

    pub fn acquire(semaphore_va: u64, payload: u32) -> [u32; 6] {
        [
            header(SEM_ADDR_LO, 5, 0),
            (semaphore_va & 0xffff_fffc) as u32,
            ((semaphore_va >> 32) & 0xff) as u32,
            payload,
            0,
            EXECUTE_ACQUIRE,
        ]
    }

    /// The copy engine's real work: a pitch-linear surface copied to
    /// another, line by line. `OFFSET_IN_UPPER` through `LINE_COUNT`
    /// are eight consecutive methods; the launch word asks for a
    /// non-pipelined multi-line transfer between two pitch layouts in
    /// virtual addresses, flushed, with a one-word semaphore release
    /// to say when the frame has truly moved.
    pub const CE_OFFSET_IN_UPPER: u32 = 0x400;
    pub const CE_LAUNCH_BLIT: u32 = 2 | (1 << 2) | (1 << 3) | (1 << 7)
        | (1 << 8) | (1 << 9);

    /// The same launch with INTERRUPT_TYPE at 6:5 = NON_BLOCKING(2):
    /// the copy's completion also raises the engine's non-stalling
    /// interrupt.
    pub const CE_LAUNCH_BLIT_AWAKEN: u32 = CE_LAUNCH_BLIT | (2 << 5);

    pub fn ce_blit(class_engine_id: u32, src_va: u64, dst_va: u64,
                   pitch: u32, lines: u32, semaphore_va: u64,
                   payload: u32) -> [u32; 17] {
        [
            header(SET_OBJECT, 1, COPY_SUBCHANNEL),
            class_engine_id,
            header(CE_OFFSET_IN_UPPER, 8, COPY_SUBCHANNEL),
            (src_va >> 32) as u32 & 0xff,
            src_va as u32,
            (dst_va >> 32) as u32 & 0xff,
            dst_va as u32,
            pitch,
            pitch,
            pitch,
            lines,
            header(CE_SEMAPHORE_A, 3, COPY_SUBCHANNEL),
            ((semaphore_va >> 32) & 0x1_ffff) as u32,
            (semaphore_va & 0xffff_ffff) as u32,
            payload,
            header(CE_LAUNCH, 1, COPY_SUBCHANNEL),
            CE_LAUNCH_BLIT,
        ]
    }

    /// The same blit whose completion also interrupts: word 16 - the
    /// launch - gains NON_BLOCKING, nothing else moves.
    pub fn ce_blit_awaken(class_engine_id: u32, src_va: u64, dst_va: u64,
                          pitch: u32, lines: u32, semaphore_va: u64,
                          payload: u32) -> [u32; 17] {
        let mut words = ce_blit(class_engine_id, src_va, dst_va, pitch,
                                lines, semaphore_va, payload);
        words[16] = CE_LAUNCH_BLIT_AWAKEN;
        words
    }

    /// The eight words that ask the copy engine itself to write a
    /// word: name the class, say where and what, and launch a transfer
    /// of nothing whose side effect is the write.
    pub fn engine_release(class_engine_id: u32, semaphore_va: u64,
                          payload: u32) -> [u32; 8] {
        [
            header(SET_OBJECT, 1, COPY_SUBCHANNEL),
            class_engine_id,
            header(CE_SEMAPHORE_A, 3, COPY_SUBCHANNEL),
            ((semaphore_va >> 32) & 0x1_ffff) as u32,
            (semaphore_va & 0xffff_ffff) as u32,
            payload,
            header(CE_LAUNCH, 1, COPY_SUBCHANNEL),
            CE_LAUNCH_RELEASE,
        ]
    }

    // ---- the draw --------------------------------------------------------
    //
    // One triangle: the state a bare golden context cannot be assumed
    // to carry, a render target, a viewport, two shaders, one vertex
    // stream, and the draw methods themselves. Every address and field
    // below was read out of `clc797.h`; the packed words are computed
    // by hand from the fields and pinned in the suite. The *choice* of
    // which state to send - and which of the reference driver's ~300
    // canned methods to leave to the golden image - follows NVK's
    // one-time init, pruned to what a single non-indexed,
    // non-instanced, depthless triangle can observe.
    pub mod draw {
        use super::{header, ClearTarget, GR_SUBCHANNEL, SET_OBJECT,
                    GR_REPORT_SEMAPHORE_A, GR_REPORT_D_RELEASE_ONE_WORD,
                    GR_SET_CT_SELECT, GR_SET_COLOR_TARGET, GR_SET_ZT_SELECT,
                    GR_SET_ANTI_ALIAS, GR_SET_SURFACE_CLIP,
                    GR_SET_RENDER_ENABLE_OVERRIDE, GR_OVERRIDE_ALWAYS,
                    GR_FORMAT_A8R8G8B8, GR_LAYOUT_PITCH};

        /// `CHECK_SPH_VERSION` - current 15:0, oldest 31:16; the
        /// reference driver sends 3 and 3 on every generation.
        pub const CHECK_SPH_VERSION: u32 = 0x16a8;
        pub const SPH_VERSION: u32 = 0x0003_0003;
        /// `SET_RENDER_ENABLE_C` - MODE in 2:0, TRUE = 1.
        pub const SET_RENDER_ENABLE_C: u32 = 0x1558;
        /// `SET_WINDOW_ORIGIN` - UPPER_LEFT with FLIP_Y false is zero.
        pub const SET_WINDOW_ORIGIN: u32 = 0x13ac;
        /// `SET_WINDOW_OFFSET_X`, `_Y` right behind it.
        pub const SET_WINDOW_OFFSET_X: u32 = 0x0df8;
        /// `SET_VIEWPORT_PIXEL` - CENTER_AT_HALF_INTEGERS is zero.
        pub const SET_VIEWPORT_PIXEL: u32 = 0x1924;
        /// `SET_VIEWPORT_SCALE_OFFSET` - ENABLE_TRUE.
        pub const SET_VIEWPORT_SCALE_OFFSET: u32 = 0x192c;
        /// `SET_VIEWPORT_CLIP_CONTROL` - the reference word: pixel
        /// min-z and max-z CLAMP (bits 3 and 4), every other field at
        /// its zero encoding (wzero clip, scale-256 guardbands).
        pub const SET_VIEWPORT_CLIP_CONTROL: u32 = 0x193c;
        pub const VIEWPORT_CLIP_CONTROL: u32 = 0x18;
        /// `SET_PRIMITIVE_TOPOLOGY_CONTROL` - topology comes from the
        /// separate state method, not the draw word.
        pub const SET_PRIMITIVE_TOPOLOGY_CONTROL: u32 = 0x1948;
        /// `SET_CT_MRT_ENABLE`.
        pub const SET_CT_MRT_ENABLE: u32 = 0x0fac;
        /// `SET_ANTI_ALIAS_ENABLE` - true even at one sample; the
        /// reference driver calls that out as deliberate.
        pub const SET_ANTI_ALIAS_ENABLE: u32 = 0x1534;
        /// `SET_SHADER_LOCAL_MEMORY_WINDOW`, the 0xff<<24 the
        /// reference driver has carried since Fermi.
        pub const SET_SHADER_LOCAL_MEMORY_WINDOW: u32 = 0x077c;
        pub const LOCAL_MEMORY_WINDOW: u32 = 0xff << 24;
        /// `SET_ATTRIBUTE_DEFAULT` - specular, generic and fixed-fnc
        /// texture default to (0,0,0,1): bits 1, 2 and 3.
        pub const SET_ATTRIBUTE_DEFAULT: u32 = 0x1610;
        pub const ATTRIBUTE_DEFAULT: u32 = 0x0e;
        /// `SET_VERTEX_STREAM_SUBSTITUTE_A`/`_B` - where a disabled
        /// stream reads from. Pointed at a zeroed, mapped page.
        pub const SET_VERTEX_STREAM_SUBSTITUTE_A: u32 = 0x0f84;
        /// `SET_SCISSOR_ENABLE(i)`, sixteen of them, stride 16.
        pub const SET_SCISSOR_ENABLE: u32 = 0x0e00;
        pub const SCISSOR_STRIDE: u32 = 16;
        /// `SET_VIEWPORT_SCALE_X(0)` - X, Y, Z then OFFSET_X, Y, Z,
        /// six consecutive f32 methods.
        pub const SET_VIEWPORT_SCALE_X: u32 = 0x0a00;
        /// `SET_VIEWPORT_CLIP_HORIZONTAL(0)` - then VERTICAL, MIN_Z,
        /// MAX_Z, four consecutive.
        pub const SET_VIEWPORT_CLIP_HORIZONTAL: u32 = 0x0c00;
        /// `SET_VERTEX_ATTRIBUTE_A(i)`, stride 4 - one INC burst
        /// covers all sixteen.
        pub const SET_VERTEX_ATTRIBUTE_A: u32 = 0x1160;
        pub const ATTRIBUTES: usize = 16;
        /// stream 0, source ACTIVE, offset 0, R32_G32_B32 (2 in
        /// 26:21), NUM_FLOAT (7 in 29:27).
        pub const ATTRIBUTE_VEC3_FLOAT: u32 = (2 << 21) | (7 << 27);
        /// source INACTIVE (bit 6), R32_G32_B32_A32 (1), NUM_FLOAT -
        /// the shape the reference driver gives every unused slot, and
        /// the default-vector word above gives it (0,0,0,1) to read.
        pub const ATTRIBUTE_INACTIVE: u32 = (1 << 6) | (1 << 21) | (7 << 27);
        /// `SET_VERTEX_STREAM_A_FORMAT(j)`, stride 16; LOCATION_A and
        /// LOCATION_B right behind each. stride in 11:0, ENABLE bit 12.
        pub const SET_VERTEX_STREAM_A_FORMAT: u32 = 0x1c00;
        pub const STREAM_STRIDE: u32 = 16;
        pub const STREAMS: usize = 32;
        pub const STREAM_VEC3: u32 = 12 | (1 << 12);
        /// `SET_VERTEX_STREAM_SIZE_A(j)`, stride 8 - hi then lo.
        pub const SET_VERTEX_STREAM_SIZE_A: u32 = 0x0600;
        /// `SET_VERTEX_STREAM_INSTANCE_A(i)`, stride 4 - zero is
        /// per-vertex.
        pub const SET_VERTEX_STREAM_INSTANCE_A: u32 = 0x1880;
        /// `SET_VERTEX_STREAM_A_FREQUENCY(j)`, stride 16 - the
        /// reference stream sets 1 explicitly for the live stream.
        pub const SET_VERTEX_STREAM_A_FREQUENCY: u32 = 0x1c0c;
        /// `SET_PIPELINE_SHADER(j)`, stride 64. ENABLE bit 0, TYPE in
        /// 7:4: VERTEX is 1 and PIXEL is 5, and the reference driver
        /// uses the type as the slot index too.
        pub const SET_PIPELINE_SHADER: u32 = 0x2000;
        pub const PIPELINE_STRIDE: u32 = 64;
        pub const VERTEX_SLOT: u32 = 1;
        pub const PIXEL_SLOT: u32 = 5;
        /// `SET_PIPELINE_REGISTER_COUNT(j)` at +0xc, then BINDING,
        /// PROGRAM_ADDRESS_A, PROGRAM_ADDRESS_B, PREFETCH - five
        /// consecutive methods from +0xc to +0x1c.
        pub const PIPELINE_REGISTER_COUNT_AT: u32 = 0x200c;
        /// The bind groups the reference driver assigns.
        pub const VERTEX_BINDING: u32 = 0;
        pub const PIXEL_BINDING: u32 = 4;
        /// `SET_PRIMITIVE_TOPOLOGY` - V_TRIANGLELIST is 4.
        pub const SET_PRIMITIVE_TOPOLOGY: u32 = 0x1970;
        pub const TRIANGLELIST: u32 = 4;
        /// `SET_DRAW_CONTROL_A` - topology TRIANGLES (4 in 3:0),
        /// everything FIRST/NORMAL, INSTANCE_ITERATE_ENABLE bit 9.
        /// `_B` behind it is the instance count.
        pub const SET_DRAW_CONTROL_A: u32 = 0x0260;
        pub const DRAW_CONTROL_TRIANGLES: u32 = 4 | (1 << 9);
        /// `DRAW_VERTEX_ARRAY_BEGIN_END_A` - first vertex; `_B` is the
        /// count, and writing it is what starts the draw.
        pub const DRAW_VERTEX_ARRAY_BEGIN_END_A: u32 = 0x0270;

        /// The texture plumbing, from clc797.h.
        pub const SET_TEX_SAMPLER_POOL_A: u32 = 0x155c;
        pub const SET_TEX_HEADER_POOL_A: u32 = 0x1574;
        pub const INVALIDATE_SAMPLER_CACHE_NO_WFI: u32 = 0x1424;
        pub const INVALIDATE_TEXTURE_HEADER_CACHE_NO_WFI: u32 = 0x1428;
        pub const SET_SAMPLER_BINDING: u32 = 0x1234;
        pub const SET_CONSTANT_BUFFER_SELECTOR_A: u32 = 0x2380;
        /// `BIND_GROUP_CONSTANT_BUFFER(g)`, stride 32: VALID bit 0,
        /// SHADER_SLOT in 8:4. Group 4 is the pixel stage.
        pub const BIND_GROUP_CONSTANT_BUFFER: u32 = 0x2410;
        pub const BIND_GROUP_STRIDE: u32 = 32;
        /// A vec2 of floats: R32_G32 is 4 in 26:21, NUM_FLOAT 7.
        pub const ATTRIBUTE_VEC2_FLOAT: u32 = (4 << 21) | (7 << 27);
        /// The blend: per-target enables at 0x1360, the equation at
        /// 0x1340 - op, colour source and dest coefficients, alpha
        /// op and alpha source consecutive, alpha dest apart at
        /// 0x1358. OGL encodings: FUNC_ADD 0x8006, ONE 0x4001,
        /// SRC_ALPHA 0x4302, ONE_MINUS_SRC_ALPHA 0x4303.
        pub const SET_BLEND: u32 = 0x1360;
        pub const SET_BLEND_COLOR_OP: u32 = 0x1340;
        pub const SET_BLEND_ALPHA_DEST_COEFF: u32 = 0x1358;
        pub const BLEND_ADD: u32 = 0x8006;
        pub const BLEND_ONE: u32 = 0x4001;
        pub const BLEND_SRC_ALPHA: u32 = 0x4302;
        pub const BLEND_ONE_MINUS_SRC_ALPHA: u32 = 0x4303;
        /// The blend constant: four consecutive methods, red first,
        /// each a float. A weight the draw carries rather than one
        /// the pixels carry, which is how a whole opaque surface is
        /// made to show what is behind it.
        pub const SET_BLEND_CONST_RED: u32 = 0x131c;
        pub const BLEND_CONSTANT_ALPHA: u32 = 0xC003;
        pub const BLEND_ONE_MINUS_CONSTANT_ALPHA: u32 = 0xC004;

        /// How a draw meets what the target already holds.
        #[derive(Clone, Copy, PartialEq)]
        pub enum Blend {
            /// Opaque. The blend unit is explicitly disabled.
            Off,
            /// Source-over by the drawn pixel's own alpha - for a
            /// texture that carries a mask, like a glyph or a cursor.
            Alpha,
            /// Source-over by a constant weight, so an opaque surface
            /// shows what is behind it. The float is the weight.
            Constant(f32),
        }

        impl Blend {
            fn emit(self, m: &mut impl FnMut(u32, &[u32])) {
                m(SET_BLEND, &[(self != Blend::Off) as u32]);
                match self {
                    Blend::Off => {}
                    Blend::Alpha => {
                        m(SET_BLEND_COLOR_OP,
                          &[BLEND_ADD, BLEND_SRC_ALPHA,
                            BLEND_ONE_MINUS_SRC_ALPHA, BLEND_ADD,
                            BLEND_ONE]);
                        m(SET_BLEND_ALPHA_DEST_COEFF,
                          &[BLEND_ONE_MINUS_SRC_ALPHA]);
                    }
                    Blend::Constant(a) => {
                        m(SET_BLEND_CONST_RED,
                          &[a.to_bits(), a.to_bits(), a.to_bits(),
                            a.to_bits()]);
                        m(SET_BLEND_COLOR_OP,
                          &[BLEND_ADD, BLEND_CONSTANT_ALPHA,
                            BLEND_ONE_MINUS_CONSTANT_ALPHA, BLEND_ADD,
                            BLEND_ONE]);
                        m(SET_BLEND_ALPHA_DEST_COEFF,
                          &[BLEND_ONE_MINUS_CONSTANT_ALPHA]);
                    }
                }
            }
        }

        /// Everything one textured quad needs named, over and above
        /// what the triangle taught us.
        #[derive(Clone, Copy)]
        pub struct TexturedQuad {
            pub class_engine: u32,
            pub target: ClearTarget,
            pub width: u32,
            pub height: u32,
            pub zero_va: u64,
            /// Six vertices of (x, y, u, v), stride 16.
            pub vertex_buffer_va: u64,
            pub vs_va: u64,
            pub vs_registers: u32,
            pub vs_prefetch: u32,
            pub fs_va: u64,
            pub fs_registers: u32,
            pub fs_prefetch: u32,
            /// The pools, 32 bytes per entry, and how many entries.
            pub tic_pool_va: u64,
            pub tsc_pool_va: u64,
            /// The 256-byte buffer whose first word is the texture
            /// handle - tic index | tsc index << 20 - bound at the
            /// slot the shader's own cbuf map names.
            pub descriptor_va: u64,
            pub descriptor_slot: u32,
            /// The pools' MAXIMUM_INDEX: highest valid entry.
            pub tic_limit: u32,
            /// How the drawn pixels meet what the target holds.
            pub blend: Blend,
            /// How many vertices to draw - six for one quad, more
            /// for a batch of them sharing this texture and state.
            /// Batching is why the chrome of five panes costs one
            /// draw rather than fifteen.
            pub vertices: u32,
            pub semaphore_va: u64,
            pub payload: u32,
        }

        /// The textured quad's stream. The same movements as the
        /// triangle's, plus the texture: pools named and their caches
        /// invalidated, the descriptor buffer bound to the pixel
        /// stage, a second vertex attribute, six vertices.
        pub fn textured(t: &TexturedQuad) -> ::alloc::vec::Vec<u32> {
            let mut w: ::alloc::vec::Vec<u32> =
                ::alloc::vec::Vec::with_capacity(256);
            let mut m = |method: u32, data: &[u32]| {
                w.push(header(method, data.len() as u32, GR_SUBCHANNEL));
                w.extend_from_slice(data);
            };

            // ---- the ground, as the triangle laid it -----------------
            m(SET_OBJECT, &[t.class_engine]);
            m(CHECK_SPH_VERSION, &[SPH_VERSION]);
            m(SET_RENDER_ENABLE_C, &[1]);
            m(GR_SET_RENDER_ENABLE_OVERRIDE, &[GR_OVERRIDE_ALWAYS]);
            m(SET_WINDOW_ORIGIN, &[0]);
            m(SET_WINDOW_OFFSET_X, &[0, 0]);
            m(SET_VIEWPORT_PIXEL, &[0]);
            m(SET_VIEWPORT_SCALE_OFFSET, &[1]);
            m(SET_VIEWPORT_CLIP_CONTROL, &[VIEWPORT_CLIP_CONTROL]);
            m(SET_PRIMITIVE_TOPOLOGY_CONTROL, &[1]);
            m(SET_CT_MRT_ENABLE, &[1]);
            m(SET_ANTI_ALIAS_ENABLE, &[1]);
            m(GR_SET_ANTI_ALIAS, &[0]);
            m(SET_SHADER_LOCAL_MEMORY_WINDOW, &[LOCAL_MEMORY_WINDOW]);
            m(SET_ATTRIBUTE_DEFAULT, &[ATTRIBUTE_DEFAULT]);
            m(SET_VERTEX_STREAM_SUBSTITUTE_A,
              &[(t.zero_va >> 32) as u32, t.zero_va as u32]);
            for i in 0..16u32 {
                m(SET_SCISSOR_ENABLE + i * SCISSOR_STRIDE, &[0]);
            }
            for s in 1..STREAMS as u32 {
                m(SET_VERTEX_STREAM_A_FORMAT + s * STREAM_STRIDE, &[0]);
            }

            // ---- the texture -----------------------------------------
            m(SET_TEX_HEADER_POOL_A,
              &[(t.tic_pool_va >> 32) as u32, t.tic_pool_va as u32,
                t.tic_limit]);
            m(SET_TEX_SAMPLER_POOL_A,
              &[(t.tsc_pool_va >> 32) as u32, t.tsc_pool_va as u32, 0]);
            m(INVALIDATE_TEXTURE_HEADER_CACHE_NO_WFI, &[0]);
            m(INVALIDATE_SAMPLER_CACHE_NO_WFI, &[0]);
            m(SET_SAMPLER_BINDING, &[0]);
            m(SET_CONSTANT_BUFFER_SELECTOR_A,
              &[256,
                (t.descriptor_va >> 32) as u32,
                t.descriptor_va as u32]);
            m(BIND_GROUP_CONSTANT_BUFFER
              + PIXEL_BINDING * BIND_GROUP_STRIDE,
              &[1 | (t.descriptor_slot << 4)]);

            // ---- the blend -------------------------------------------
            t.blend.emit(&mut m);

            // ---- the target ------------------------------------------
            m(GR_SET_SURFACE_CLIP,
              &[t.width << 16, t.height << 16]);
            m(GR_SET_CT_SELECT, &[1]);
            m(GR_SET_COLOR_TARGET,
              &[(t.target.va >> 32) as u32 & 0xff,
                t.target.va as u32,
                t.target.pitch,
                t.target.height,
                GR_FORMAT_A8R8G8B8,
                GR_LAYOUT_PITCH,
                1, 0, 0]);
            m(GR_SET_ZT_SELECT, &[0]);

            // ---- the viewport ----------------------------------------
            let half_w = (t.width as f32) / 2.0;
            let half_h = (t.height as f32) / 2.0;
            m(SET_VIEWPORT_SCALE_X,
              &[half_w.to_bits(), half_h.to_bits(), 1.0f32.to_bits(),
                half_w.to_bits(), half_h.to_bits(), 0.0f32.to_bits()]);
            m(SET_VIEWPORT_CLIP_HORIZONTAL,
              &[t.width << 16, t.height << 16,
                0.0f32.to_bits(), 1.0f32.to_bits()]);

            // ---- the shaders -----------------------------------------
            for slot in [2u32, 3, 4] {
                m(SET_PIPELINE_SHADER + slot * PIPELINE_STRIDE,
                  &[slot << 4]);
            }
            for (slot, binding, va, registers, prefetch) in [
                (VERTEX_SLOT, VERTEX_BINDING, t.vs_va, t.vs_registers,
                 t.vs_prefetch),
                (PIXEL_SLOT, PIXEL_BINDING, t.fs_va, t.fs_registers,
                 t.fs_prefetch),
            ] {
                m(SET_PIPELINE_SHADER + slot * PIPELINE_STRIDE,
                  &[1 | (slot << 4)]);
                m(PIPELINE_REGISTER_COUNT_AT + slot * PIPELINE_STRIDE,
                  &[registers, binding,
                    (va >> 32) as u32 & 0xff, va as u32, prefetch]);
            }

            // ---- the vertices: position and coordinate ---------------
            let mut attributes = [ATTRIBUTE_INACTIVE; ATTRIBUTES];
            attributes[0] = ATTRIBUTE_VEC2_FLOAT;
            attributes[1] = (8 << 7) | ATTRIBUTE_VEC2_FLOAT;
            m(SET_VERTEX_ATTRIBUTE_A, &attributes);
            m(SET_VERTEX_STREAM_A_FORMAT,
              &[16 | (1 << 12),
                (t.vertex_buffer_va >> 32) as u32,
                t.vertex_buffer_va as u32]);
            m(SET_VERTEX_STREAM_SIZE_A, &[0, t.vertices * 16]);
            m(SET_VERTEX_STREAM_INSTANCE_A, &[0]);
            m(SET_VERTEX_STREAM_A_FREQUENCY, &[1]);

            // ---- the vertices, and the signature ---------------------
            m(SET_PRIMITIVE_TOPOLOGY, &[TRIANGLELIST]);
            m(SET_DRAW_CONTROL_A, &[DRAW_CONTROL_TRIANGLES, 1]);
            m(DRAW_VERTEX_ARRAY_BEGIN_END_A, &[0, t.vertices]);
            m(GR_REPORT_SEMAPHORE_A,
              &[(t.semaphore_va >> 32) as u32 & 0xff,
                t.semaphore_va as u32,
                t.payload,
                GR_REPORT_D_RELEASE_ONE_WORD]);
            w
        }

        /// A flat-coloured quad: position and colour per vertex,
        /// interpolated across the face. The wallpaper and every
        /// piece of window chrome is one of these.
        pub struct ColouredQuad {
            pub class_engine: u32,
            pub target: ClearTarget,
            pub width: u32,
            pub height: u32,
            pub zero_va: u64,
            /// Six vertices of (x, y, r, g, b), stride 20.
            pub vertex_buffer_va: u64,
            pub vs_va: u64,
            pub vs_registers: u32,
            pub vs_prefetch: u32,
            pub fs_va: u64,
            pub fs_registers: u32,
            pub fs_prefetch: u32,
            pub blend: Blend,
            /// How many vertices to draw - six for one quad, more for
            /// a batch sharing this state.
            pub vertices: u32,
            pub semaphore_va: u64,
            pub payload: u32,
        }

        /// The coloured quad's stream: the textured quad's shape
        /// with no texture to name - a vec3 of colour where the
        /// coordinate was, stride 20.
        pub fn coloured(t: &ColouredQuad) -> ::alloc::vec::Vec<u32> {
            let mut w: ::alloc::vec::Vec<u32> =
                ::alloc::vec::Vec::with_capacity(256);
            let mut m = |method: u32, data: &[u32]| {
                w.push(header(method, data.len() as u32, GR_SUBCHANNEL));
                w.extend_from_slice(data);
            };

            m(SET_OBJECT, &[t.class_engine]);
            m(CHECK_SPH_VERSION, &[SPH_VERSION]);
            m(SET_RENDER_ENABLE_C, &[1]);
            m(GR_SET_RENDER_ENABLE_OVERRIDE, &[GR_OVERRIDE_ALWAYS]);
            m(SET_WINDOW_ORIGIN, &[0]);
            m(SET_WINDOW_OFFSET_X, &[0, 0]);
            m(SET_VIEWPORT_PIXEL, &[0]);
            m(SET_VIEWPORT_SCALE_OFFSET, &[1]);
            m(SET_VIEWPORT_CLIP_CONTROL, &[VIEWPORT_CLIP_CONTROL]);
            m(SET_PRIMITIVE_TOPOLOGY_CONTROL, &[1]);
            m(SET_CT_MRT_ENABLE, &[1]);
            m(SET_ANTI_ALIAS_ENABLE, &[1]);
            m(GR_SET_ANTI_ALIAS, &[0]);
            m(SET_SHADER_LOCAL_MEMORY_WINDOW, &[LOCAL_MEMORY_WINDOW]);
            m(SET_ATTRIBUTE_DEFAULT, &[ATTRIBUTE_DEFAULT]);
            m(SET_VERTEX_STREAM_SUBSTITUTE_A,
              &[(t.zero_va >> 32) as u32, t.zero_va as u32]);
            for i in 0..16u32 {
                m(SET_SCISSOR_ENABLE + i * SCISSOR_STRIDE, &[0]);
            }
            for s in 1..STREAMS as u32 {
                m(SET_VERTEX_STREAM_A_FORMAT + s * STREAM_STRIDE, &[0]);
            }

t.blend.emit(&mut m);
            m(GR_SET_SURFACE_CLIP,
              &[t.width << 16, t.height << 16]);
            m(GR_SET_CT_SELECT, &[1]);
            m(GR_SET_COLOR_TARGET,
              &[(t.target.va >> 32) as u32 & 0xff,
                t.target.va as u32,
                t.target.pitch,
                t.target.height,
                GR_FORMAT_A8R8G8B8,
                GR_LAYOUT_PITCH,
                1, 0, 0]);
            m(GR_SET_ZT_SELECT, &[0]);

            let half_w = (t.width as f32) / 2.0;
            let half_h = (t.height as f32) / 2.0;
            m(SET_VIEWPORT_SCALE_X,
              &[half_w.to_bits(), half_h.to_bits(), 1.0f32.to_bits(),
                half_w.to_bits(), half_h.to_bits(), 0.0f32.to_bits()]);
            m(SET_VIEWPORT_CLIP_HORIZONTAL,
              &[t.width << 16, t.height << 16,
                0.0f32.to_bits(), 1.0f32.to_bits()]);

            for slot in [2u32, 3, 4] {
                m(SET_PIPELINE_SHADER + slot * PIPELINE_STRIDE,
                  &[slot << 4]);
            }
            for (slot, binding, va, registers, prefetch) in [
                (VERTEX_SLOT, VERTEX_BINDING, t.vs_va, t.vs_registers,
                 t.vs_prefetch),
                (PIXEL_SLOT, PIXEL_BINDING, t.fs_va, t.fs_registers,
                 t.fs_prefetch),
            ] {
                m(SET_PIPELINE_SHADER + slot * PIPELINE_STRIDE,
                  &[1 | (slot << 4)]);
                m(PIPELINE_REGISTER_COUNT_AT + slot * PIPELINE_STRIDE,
                  &[registers, binding,
                    (va >> 32) as u32 & 0xff, va as u32, prefetch]);
            }

            // Position vec2 at 0, colour vec3 at 8 - R32_G32_B32's
            // width code is 2.
            let mut attributes = [ATTRIBUTE_INACTIVE; ATTRIBUTES];
            attributes[0] = ATTRIBUTE_VEC2_FLOAT;
            attributes[1] = (8 << 7) | (2 << 21) | (7 << 27);
            m(SET_VERTEX_ATTRIBUTE_A, &attributes);
            m(SET_VERTEX_STREAM_A_FORMAT,
              &[20 | (1 << 12),
                (t.vertex_buffer_va >> 32) as u32,
                t.vertex_buffer_va as u32]);
            m(SET_VERTEX_STREAM_SIZE_A, &[0, t.vertices * 20]);
            m(SET_VERTEX_STREAM_INSTANCE_A, &[0]);
            m(SET_VERTEX_STREAM_A_FREQUENCY, &[1]);

            m(SET_PRIMITIVE_TOPOLOGY, &[TRIANGLELIST]);
            m(SET_DRAW_CONTROL_A, &[DRAW_CONTROL_TRIANGLES, 1]);
            m(DRAW_VERTEX_ARRAY_BEGIN_END_A, &[0, t.vertices]);
            m(GR_REPORT_SEMAPHORE_A,
              &[(t.semaphore_va >> 32) as u32 & 0xff,
                t.semaphore_va as u32,
                t.payload,
                GR_REPORT_D_RELEASE_ONE_WORD]);
            w
        }

        /// Everything one triangle needs named.
        pub struct Triangle {
            pub class_engine: u32,
            pub target: ClearTarget,
            /// Viewport and clip, in pixels. The target's own size for
            /// an offscreen draw; the panel's for the visible one.
            pub width: u32,
            pub height: u32,
            /// A zeroed, mapped page for the stream substitute.
            pub zero_va: u64,
            pub vertex_buffer_va: u64,
            pub vertex_bytes: u32,
            /// Where each shader's 128-byte header sits; the code
            /// follows it. Register counts and prefetch sizes come
            /// from the compiled shaders.
            pub vs_va: u64,
            pub vs_registers: u32,
            pub vs_prefetch: u32,
            pub fs_va: u64,
            pub fs_registers: u32,
            pub fs_prefetch: u32,
            pub semaphore_va: u64,
            pub payload: u32,
        }

        /// The whole stream, in five movements: ground state, target,
        /// viewport, shaders and vertices, then the draw and the
        /// semaphore ordered behind it.
        pub fn stream(t: &Triangle) -> ::alloc::vec::Vec<u32> {
            let mut w: ::alloc::vec::Vec<u32> =
                ::alloc::vec::Vec::with_capacity(192);
            let mut m = |method: u32, data: &[u32]| {
                w.push(header(method, data.len() as u32, GR_SUBCHANNEL));
                w.extend_from_slice(data);
            };

            // ---- the ground ------------------------------------------
            m(SET_OBJECT, &[t.class_engine]);
            m(CHECK_SPH_VERSION, &[SPH_VERSION]);
            m(SET_RENDER_ENABLE_C, &[1]);
            m(GR_SET_RENDER_ENABLE_OVERRIDE, &[GR_OVERRIDE_ALWAYS]);
            m(SET_WINDOW_ORIGIN, &[0]);
            m(SET_WINDOW_OFFSET_X, &[0, 0]);
            m(SET_VIEWPORT_PIXEL, &[0]);
            m(SET_VIEWPORT_SCALE_OFFSET, &[1]);
            m(SET_VIEWPORT_CLIP_CONTROL, &[VIEWPORT_CLIP_CONTROL]);
            m(SET_PRIMITIVE_TOPOLOGY_CONTROL, &[1]);
            m(SET_CT_MRT_ENABLE, &[1]);
            m(SET_ANTI_ALIAS_ENABLE, &[1]);
            m(GR_SET_ANTI_ALIAS, &[0]);
            m(SET_SHADER_LOCAL_MEMORY_WINDOW, &[LOCAL_MEMORY_WINDOW]);
            m(SET_ATTRIBUTE_DEFAULT, &[ATTRIBUTE_DEFAULT]);
            m(SET_VERTEX_STREAM_SUBSTITUTE_A,
              &[(t.zero_va >> 32) as u32, t.zero_va as u32]);
            for i in 0..16u32 {
                m(SET_SCISSOR_ENABLE + i * SCISSOR_STRIDE, &[0]);
            }
            for s in 1..STREAMS as u32 {
                m(SET_VERTEX_STREAM_A_FORMAT + s * STREAM_STRIDE, &[0]);
            }

            // ---- the target ------------------------------------------
            m(SET_BLEND, &[0]);
            m(GR_SET_SURFACE_CLIP,
              &[t.width << 16, t.height << 16]);
            m(GR_SET_CT_SELECT, &[1]);
            m(GR_SET_COLOR_TARGET,
              &[(t.target.va >> 32) as u32 & 0xff,
                t.target.va as u32,
                t.target.pitch,
                t.target.height,
                GR_FORMAT_A8R8G8B8,
                GR_LAYOUT_PITCH,
                1, 0, 0]);
            m(GR_SET_ZT_SELECT, &[0]);

            // ---- the viewport ----------------------------------------
            let half_w = (t.width as f32) / 2.0;
            let half_h = (t.height as f32) / 2.0;
            m(SET_VIEWPORT_SCALE_X,
              &[half_w.to_bits(), half_h.to_bits(), 1.0f32.to_bits(),
                half_w.to_bits(), half_h.to_bits(), 0.0f32.to_bits()]);
            m(SET_VIEWPORT_CLIP_HORIZONTAL,
              &[t.width << 16, t.height << 16,
                0.0f32.to_bits(), 1.0f32.to_bits()]);

            // ---- the shaders -----------------------------------------
            //
            // The three stages between vertex and pixel, explicitly
            // off - the reference stream disables them rather than
            // trusting any context's defaults, and so does this one.
            // The word is the type in bits 7:4 with enable clear.
            for slot in [2u32, 3, 4] {
                m(SET_PIPELINE_SHADER + slot * PIPELINE_STRIDE,
                  &[slot << 4]);
            }
            for (slot, binding, va, registers, prefetch) in [
                (VERTEX_SLOT, VERTEX_BINDING, t.vs_va, t.vs_registers,
                 t.vs_prefetch),
                (PIXEL_SLOT, PIXEL_BINDING, t.fs_va, t.fs_registers,
                 t.fs_prefetch),
            ] {
                m(SET_PIPELINE_SHADER + slot * PIPELINE_STRIDE,
                  &[1 | (slot << 4)]);
                m(PIPELINE_REGISTER_COUNT_AT + slot * PIPELINE_STRIDE,
                  &[registers, binding,
                    (va >> 32) as u32 & 0xff, va as u32, prefetch]);
            }

            // ---- the vertices ----------------------------------------
            let mut attributes = [ATTRIBUTE_INACTIVE; ATTRIBUTES];
            attributes[0] = ATTRIBUTE_VEC3_FLOAT;
            m(SET_VERTEX_ATTRIBUTE_A, &attributes);
            m(SET_VERTEX_STREAM_A_FORMAT,
              &[STREAM_VEC3,
                (t.vertex_buffer_va >> 32) as u32,
                t.vertex_buffer_va as u32]);
            m(SET_VERTEX_STREAM_SIZE_A, &[0, t.vertex_bytes]);
            m(SET_VERTEX_STREAM_INSTANCE_A, &[0]);
            m(SET_VERTEX_STREAM_A_FREQUENCY, &[1]);

            // ---- the draw, and the word that proves it retired -------
            m(SET_PRIMITIVE_TOPOLOGY, &[TRIANGLELIST]);
            m(SET_DRAW_CONTROL_A, &[DRAW_CONTROL_TRIANGLES, 1]);
            m(DRAW_VERTEX_ARRAY_BEGIN_END_A, &[0, 3]);
            m(GR_REPORT_SEMAPHORE_A,
              &[(t.semaphore_va >> 32) as u32 & 0xff,
                t.semaphore_va as u32,
                t.payload,
                GR_REPORT_D_RELEASE_ONE_WORD]);
            w
        }
    }

    // ---- the compute dispatch --------------------------------------------
    //
    // The one engine block that has never run this kernel's work: the
    // streaming multiprocessors. Compute rides the same channel and the
    // same promoted context as graphics - there is no cheaper road in -
    // but has no shader header and no pipeline state. One 256-byte
    // descriptor, the QMD, names everything: the grid, the code, the
    // registers, and a completion semaphore the grid releases itself.
    // Methods from `clc7c0.h`, QMD fields from `clc7c0qmd.h` (both the
    // 535 tree, MIT), the choice of fields from NAK's own V03_00 fill.
    pub mod compute {
        use super::{header, SET_OBJECT};

        /// Compute's fixed subchannel since Kepler.
        pub const SUBCHANNEL: u32 = 1;
        /// `NVC7C0_INVALIDATE_SKED_CACHES` - hygiene before a launch.
        pub const INVALIDATE_SKED_CACHES: u32 = 0x0298;
        /// `SET_SHADER_SHARED_MEMORY_WINDOW_A/_B` - upper then lower.
        /// The windows are fixed virtual addresses the reference
        /// driver parks at the top of the 32-bit space.
        pub const SET_SHARED_MEMORY_WINDOW_A: u32 = 0x02a0;
        pub const SHARED_WINDOW: u32 = 0xfe00_0000;
        /// `SET_SHADER_LOCAL_MEMORY_WINDOW_A/_B`, likewise.
        pub const SET_LOCAL_MEMORY_WINDOW_A: u32 = 0x07b0;
        pub const LOCAL_WINDOW: u32 = 0xff00_0000;
        /// `SEND_PCAS_A` - the QMD's virtual address, shifted right 8.
        pub const SEND_PCAS_A: u32 = 0x02b4;
        /// `SEND_SIGNALING_PCAS2_B` - INVALIDATE_COPY_SCHEDULE is 3:
        /// take the QMD, own a copy, run it.
        pub const SEND_SIGNALING_PCAS2_B: u32 = 0x02c0;
        pub const INVALIDATE_COPY_SCHEDULE: u32 = 3;

        /// The 256-byte QMD, version 3.0, as sixty-four little-endian
        /// words. Every position below is `MW(hi:lo)` from
        /// `clc7c0qmd.h` turned into (word = lo/32, bit = lo%32), and
        /// the values are NAK's for a 1x1x1 grid of one thread with no
        /// shared memory, no barriers, no constant buffers:
        ///
        /// - word 4 bit 6: SM_GLOBAL_CACHING_ENABLE (MW 134)
        /// - word 11 bit 26: API_VISIBLE_CALL_LIMIT = NO_CHECK (MW 378)
        /// - words 12/13/14: CTA_RASTER_WIDTH/HEIGHT/DEPTH = 1
        /// - word 17: SHARED_MEMORY_SIZE 0 (17:0), MIN_SM_CONFIG 1 at
        ///   bit 18 (MW 567:562), MAX_SM_CONFIG 26 at bit 25
        ///   (MW 574:569) - 0 KiB floor and the GA10x 100 KiB ceiling,
        ///   both in the hardware's (KiB/4)+1 encoding
        /// - word 18: QMD_MAJOR_VERSION 3 at bit 4, minor 0 at bit 0,
        ///   CTA_THREAD_DIMENSION0 = 1 at bit 16 (MW 607:592)
        /// - word 19: DIMENSION1 = 1 (15:0), DIMENSION2 = 1 (31:16)
        /// - word 20: REGISTER_COUNT_V at bit 8 (MW 656:648),
        ///   TARGET_SM_CONFIG 1 at bit 17 (MW 662:657)
        /// - words 24-26: RELEASE0 - address lower, upper(7:0) with
        ///   MEMBAR_TYPE FE_SYSMEMBAR at bit 19, ENABLE at bit 23 and
        ///   STRUCTURE_SIZE ONE_WORD at bit 30, then the payload -
        ///   the grid orders its stores and signs out
        /// - words 48/49: PROGRAM_ADDRESS lower/upper - absolute
        ///   virtual, no shift
        pub fn qmd(code_va: u64, registers: u32, semaphore_va: u64,
                   payload: u32) -> [u32; 64] {
            let mut q = [0u32; 64];
            q[4] = 1 << 6;
            q[11] = 1 << 26;
            q[12] = 1;
            q[13] = 1;
            q[14] = 1;
            q[17] = (1 << 18) | (26 << 25);
            q[18] = (3 << 4) | (1 << 16);
            q[19] = 1 | (1 << 16);
            q[20] = (registers << 8) | (1 << 17);
            q[24] = semaphore_va as u32;
            q[25] = ((semaphore_va >> 32) as u32 & 0xff)
                | (1 << 19) | (1 << 23) | (1 << 30);
            q[26] = payload;
            q[48] = code_va as u32;
            q[49] = (code_va >> 32) as u32 & 0x1ffff;
            q
        }

        /// The first shader: five SM86 instructions, hand-assembled
        /// with NAK's encoder as the format reference. Store one word
        /// at an absolute address and exit. The fourth word of each is
        /// the scheduling control - stall 15, wait on nothing - the
        /// conservative hand-assembler's values. Padded with zeros to
        /// the 128-byte alignment the hardware wants around code.
        pub fn kernel(target_va: u64, value: u32) -> [u32; 32] {
            let mut k = [0u32; 32];
            let instructions: [[u32; 4]; 5] = [
                // MOV R0, lo(target)
                [0x0000_7802, target_va as u32, 0x0000_0f00, 0x000f_de00],
                // MOV R1, hi(target)
                [0x0001_7802, (target_va >> 32) as u32, 0x0000_0f00,
                 0x000f_de00],
                // MOV R2, value
                [0x0002_7802, value, 0x0000_0f00, 0x000f_de00],
                // ST.E.STRONG.SYS [R0.64], R2
                [0x0000_7986, 0x0000_0002, 0x0c11_493f, 0x000f_de00],
                // EXIT
                [0x0000_794d, 0x0000_0000, 0x0380_0000, 0x000f_de00],
            ];
            for (n, i) in instructions.iter().enumerate() {
                k[n * 4..n * 4 + 4].copy_from_slice(i);
            }
            k
        }

        /// The fourteen words that launch it: name the class on
        /// subchannel 1, park the memory windows where the reference
        /// driver parks them, invalidate the scheduler's caches, and
        /// hand over the QMD.
        pub fn dispatch(class_engine: u32, qmd_va: u64) -> [u32; 14] {
            [
                header(SET_OBJECT, 1, SUBCHANNEL),
                class_engine,
                header(SET_SHARED_MEMORY_WINDOW_A, 2, SUBCHANNEL),
                0,
                SHARED_WINDOW,
                header(SET_LOCAL_MEMORY_WINDOW_A, 2, SUBCHANNEL),
                0,
                LOCAL_WINDOW,
                header(INVALIDATE_SKED_CACHES, 1, SUBCHANNEL),
                0,
                header(SEND_PCAS_A, 1, SUBCHANNEL),
                (qmd_va >> 8) as u32,
                header(SEND_SIGNALING_PCAS2_B, 1, SUBCHANNEL),
                INVALIDATE_COPY_SCHEDULE,
            ]
        }
    }

    /// The texture descriptors the sampler hardware reads.
    ///
    /// Two 32-byte blocks: the TIC describes an image, the TSC a way of
    /// sampling it. Both live in pools the 3D class is pointed at, and a
    /// shader names them by index - for the quad, index zero in each.
    /// Every field from the Maxwell+ texture header layout as Mesa's nil
    /// packs it (MIT); pitch-linear sampling is legal for 2D-no-mipmap
    /// with base and pitch 32-byte aligned.
    pub mod tex {
        /// A 2D pitch-linear A8B8G8R8-components (R8G8B8A8 memory) image,
        /// identity swizzle, one level, normalized coordinates.
        pub fn tic_2d_linear(va: u64, width: u32, height: u32,
                             pitch: u32) -> [u32; 8] {
            // sources X,Y,Z,W = IN_R(2), IN_G(3), IN_B(4), IN_A(5).
            tic_2d(va, width, height, pitch, 0x58d2_4908)
        }

        /// The same image with the red and blue sources exchanged, for
        /// surfaces whose bytes run B,G,R,A - which is what an A8R8G8B8
        /// render target or scanout is in memory. Sampling one with the
        /// identity TIC shows red things blue.
        pub fn tic_2d_linear_bgra(va: u64, width: u32, height: u32,
                                  pitch: u32) -> [u32; 8] {
            // sources X,Y,Z,W = IN_B(4), IN_G(3), IN_R(2), IN_A(5).
            tic_2d(va, width, height, pitch, 0x54e2_4908)
        }

        fn tic_2d(va: u64, width: u32, height: u32, pitch: u32,
                  dw0: u32) -> [u32; 8] {
            debug_assert!(va % 32 == 0 && pitch % 32 == 0);
            [
                // component sizes A8B8G8R8(8), four UNORM(2) types, the
                // four sources in bits 21:19, 24:22, 27:25, 30:28.
                dw0,
                // address bits 31:5, in dword bits 31:5.
                va as u32 & 0xffff_ffe0,
                // address bits 47:32, and HEADER_VERSION SELECT_PITCH(2)
                // in bits 23:21.
                ((va >> 32) as u32 & 0xffff) | (2 << 21),
                // pitch in 32-byte units, and the three LOD-quality bits
                // the reference driver always sets.
                (pitch >> 5) | (0b111 << 16),
                // width-1, TWO_D_NO_MIPMAP(7) in 26:23, border source
                // from the sampler (7) in 31:29.
                (width - 1) | (7 << 23) | (7u32 << 29),
                // height-1, depth-1 zero, NORMALIZED_COORDS at bit 31.
                (height - 1) | (1 << 31),
                // anisotropy spread functions, the reference constants.
                0x0300_0000,
                0,
            ]
        }

        /// Nearest-neighbour, clamp-to-edge, no mips.
        pub fn tsc_nearest_clamp() -> [u32; 8] {
            [
                // clamp-to-edge(2) for U,V,P; the sRGB-conversion bit the
                // reference always sets; font filter sizes.
                0x0002_6092,
                // point mag(1)/min(1)/mip(2), cubemap auto-span(2).
                0x0000_0291,
                0, 0, 0, 0, 0, 0,
            ]
        }
    }
}

/// Check the byte layouts that a boot cannot check for us.
///
/// Every structure in this file is a set of offsets copied out of a
/// header, and a transposed pair of them produces a channel pointed at
/// the wrong memory - which the firmware accepts, because the fields
/// are all plausible addresses, and which the GPU faults on later,
/// somewhere else, with nothing to connect the fault to the cause.
///
/// So the layouts are checked here instead, where it is arithmetic and
/// costs nothing. None of this touches a card: it runs in the emulator
/// alongside everything else, which is the point - the one structure
/// that must be right before the next boot is the one the emulator has
/// no hardware to exercise.
pub fn check_the_layouts() {
    use crate::check::record;
    // `self::alloc`, not the `alloc` crate: this module has its own.
    use crate::gsp::alloc::{self, channel};
    use crate::gsp::control;

    // ---- the sizes the headers state -------------------------------
    record("a channel's parameters are 360 bytes",
           channel::BYTES == 360,
           "NV_CHANNEL_ALLOC_PARAMS: 328 for the fields, then an 8-dword \
            hmacNonce");
    record("a memory descriptor is 24 bytes",
           alloc::memdesc::BYTES == 24,
           "two 8-byte addresses and two words");
    record("the four descriptors tile the structure",
           channel::USERD_MEM - channel::INSTANCE_MEM == alloc::memdesc::BYTES
           && channel::RAMFC_MEM - channel::USERD_MEM == alloc::memdesc::BYTES
           && channel::MTHDBUF_MEM - channel::RAMFC_MEM == alloc::memdesc::BYTES,
           "instance, userd, ramfc and mthdbuf are consecutive at 144");

    // ---- what build() actually writes -------------------------------
    //
    // Distinctive values, so a field landing in the wrong place is a
    // value that could not have got there any other way.
    const VASPACE: u32 = 0xAAAA_0001;
    const RING_VA: u64 = 0x0000_1234_5678_9000;
    const INSTANCE: u64 = 0x0000_0000_0222_D000;
    const USERD: u64 = 0x0000_0001_1111_1000;
    const METHOD: u64 = 0x0000_0002_2222_2000;
    const METHOD_BYTES: u64 = 20480;
    const ENGINE: u32 = 9;

    let setup = channel::Setup {
        vaspace: VASPACE,
        ring_va: RING_VA,
        ring_entries: 32,
        instance_at: INSTANCE,
        userd_at: USERD,
        method_at: METHOD,
        method_bytes: METHOD_BYTES,
        engine: ENGINE,
        id: 0,
    };
    let mut p = [0u8; channel::BYTES];
    let built = channel::build(&mut p, &setup);
    record("a channel's parameters build", built == Some(channel::BYTES),
           "360 bytes written");

    let word = |at: usize| u32::from_le_bytes(p[at..at + 4].try_into().unwrap());
    let long = |at: usize| u64::from_le_bytes(p[at..at + 8].try_into().unwrap());

    record("the ring address lands at offset 8", long(channel::GPFIFO_OFFSET) == RING_VA,
           "gpFifoOffset is 8-aligned, so gpFifoEntries is at 16 and not 12");
    record("the entry count lands at offset 16", word(channel::GPFIFO_ENTRIES) == 32,
           "32 entries");
    record("the address space lands at offset 28", word(channel::HVASPACE) == VASPACE,
           "hContextShare at 24 stays zero - no channel group is needed");
    record("the context share stays zero", word(channel::HCONTEXT_SHARE) == 0,
           "Device is a legal parent, so no TSG");
    record("the engine type lands at offset 128", word(channel::ENGINE_TYPE) == ENGINE,
           "after eight userd handles and eight userd offsets");
    record("the userd handle stays zero", word(channel::HUSERD_MEMORY) == 0,
           "zero means 'use the descriptor', which is all a GSP client has");

    // The descriptors, each checked in all four of its fields.
    let desc = |at: usize| (long(at + alloc::memdesc::BASE),
                            long(at + alloc::memdesc::SIZE),
                            word(at + alloc::memdesc::ADDRESS_SPACE),
                            word(at + alloc::memdesc::CACHE_ATTRIB));
    record("the instance block is described as the card's own memory",
           desc(channel::INSTANCE_MEM)
           == (INSTANCE, channel::INSTANCE_BYTES, alloc::memdesc::FBMEM,
               alloc::memdesc::UNCACHED),
           "FBMEM is 2 and UNCACHED is 1 - both were inverted once");
    record("ramfc is the first 512 bytes of the instance block",
           desc(channel::RAMFC_MEM)
           == (INSTANCE, channel::RAMFC_BYTES, alloc::memdesc::FBMEM,
               alloc::memdesc::UNCACHED),
           "same base as instanceMem, 0x200 long - the size the reference             driver describes, not the whole page");
    record("userd is described as 512 bytes of uncached host memory",
           desc(channel::USERD_MEM)
           == (USERD, channel::USERD_BYTES, alloc::memdesc::SYSMEM,
               alloc::memdesc::UNCACHED),
           "SYSMEM is 1; uncached because GPPut is written into it");
    record("the method buffer carries the size the firmware asked for",
           desc(channel::MTHDBUF_MEM)
           == (METHOD, METHOD_BYTES, alloc::memdesc::SYSMEM,
               alloc::memdesc::CACHED),
           "the firmware asserts this size is not zero");

    // And that nothing else was written. The reserved tail is where a
    // stray write would be invisible.
    let mut tail_clear = true;
    for at in channel::PROCESS_ID..channel::BYTES {
        if p[at] != 0 {
            tail_clear = false;
        }
    }
    record("the reserved tail is left alone", tail_clear,
           "process ids, both IVs and the nonce stay zero");
    record("the internal flags say admin, and notifiers none-not-unknown",
           word(channel::INTERNAL_FLAGS) == 0x15,
           "zero here means notifier type UNKNOWN twice over, which is             two firmware assertions per allocation");

    // ---- the channel id, which travels in the flags ------------------
    record("channel zero's flags are the fixed bit and the privilege",
           channel::flags_for(0) == (1 << 21) | (1 << 5),
           "USERD_INDEX_PAGE_FIXED and PRIVILEGED_CHANNEL, index values zero");
    record("channel nine splits across both index fields",
           channel::flags_for(9)
           == (1 << 8) | (1 << 12) | (1 << 21) | (1 << 5),
           "9 % 8 = 1 into bits 10:8, 9 / 8 = 1 into bits 20:12");
    record("the channel type stays physical",
           channel::flags_for(0) & 0b11 == 0,
           "PHYSICAL is zero and the firmware hard-asserts it");

    // ---- the two controls -------------------------------------------
    let mut b = [0u8; 8];
    record("bind carries one word",
           channel::bind_params(&mut b, ENGINE) == Some(4)
           && u32::from_le_bytes(b[..4].try_into().unwrap()) == ENGINE,
           "NVA06F_CTRL_BIND_PARAMS is a single engineType");
    let mut sc = [0u8; 8];
    record("schedule carries two bytes, not two words",
           channel::schedule_params(&mut sc, true) == Some(2)
           && sc[0] == 1 && sc[1] == 0,
           "NvBool is a byte; a paramsSize of 4 would describe a struct the \
            firmware does not have");

    // ---- the engine object ------------------------------------------
    let mut ce = [0u8; alloc::copy_engine::BYTES];
    let ce_built = alloc::copy_engine::build(&mut ce, ENGINE);
    record("a copy engine object asks for version 1",
           ce_built == Some(8)
           && u32::from_le_bytes(ce[..4].try_into().unwrap())
              == alloc::copy_engine::VERSION_1
           && u32::from_le_bytes(ce[4..8].try_into().unwrap()) == ENGINE,
           "version 0 would read engineType as a copy engine instance, and \
            instance 9 is off the end of this part");

    // ---- handing over a page directory -------------------------------
    let mut pd = [0u8; control::dma::BYTES];
    let pd_built = control::dma::set_page_directory(
        &mut pd, 0x1234_5000, 4, control::dma::APERTURE_SYSMEM_COHERENT,
        VASPACE);
    let pw = |at: usize| u32::from_le_bytes(pd[at..at + 4].try_into().unwrap());
    record("a page directory handover is 32 bytes in the right order",
           pd_built == Some(32)
           && u64::from_le_bytes(
                pd[control::dma::PHYS_ADDRESS..control::dma::PHYS_ADDRESS + 8]
                    .try_into().unwrap()) == 0x1234_5000
           && pw(control::dma::NUM_ENTRIES) == 4
           && pw(control::dma::HVASPACE) == VASPACE
           && pw(control::dma::FLAGS)
              == (control::dma::APERTURE_SYSMEM_COHERENT
                  | control::dma::ALL_CHANNELS),
           "physAddress is 8-aligned, so numEntries is at 8 and hVASpace at 16");

    // ---- the pushbuffer encodings -------------------------------------
    record("a method header packs the way the class says",
           gpfifo::header(gpfifo::SEM_ADDR_LO, 5, 0)
           == (1 << 29) | (5 << 16) | 0x17,
           "SEC_OP_INC_METHOD, five words, subchannel 0, address 0x5c/4");
    let words = gpfifo::release(0x20_0000_0800, 0x600d_f00d);
    record("a release is six words in method order",
           words == [(1 << 29) | (5 << 16) | 0x17, 0x800, 0x20,
                     0x600d_f00d, 0, 1],
           "address split 31:2 and 39:32, payload low then high, then \
            EXECUTE with OPERATION_RELEASE = 1 - the 0x5c family, not the \
            0x10 family whose RELEASE is 2");
    let (lo, hi) = gpfifo::entry(0x20_0000_0400, 6);
    record("a ring entry names the segment and its length",
           lo == 0x400 && hi == 0x20 | (6 << 10),
           "FETCH_UNCONDITIONAL, LEVEL_MAIN, SYNC_PROCEED all zero; length \
            counted in words at 30:10");
    record("the ring pointers are where the control structure says",
           gpfifo::GP_GET == 0x88 && gpfifo::GP_PUT == 0x8c,
           "GPGet at 0x88 read-only, GPPut at 0x8c ours, both entry indices");
    let graphics = gpfifo::gr_release(0x0001_c797, 0x20_0000_0820,
                                      0x3d00_f00d);
    record("a graphics release is seven words on subchannel zero",
           graphics == [(1 << 29) | (1 << 16) | (0 << 13),
                        0x0001_c797,
                        (1 << 29) | (4 << 16) | (0 << 13) | (0x1b00 >> 2),
                        0x20, 0x0000_0820, 0x3d00_f00d,
                        0x1000_f000],
           "SET_OBJECT then the four report-semaphore methods; D is \
            RELEASE ordered behind the whole pipeline, one word");
    {
        use alloc::{channel as _, *};
        let mut p = ::alloc::vec![0u8; control::gr::PROMOTE_BYTES];
        let ok = control::gr::begin(&mut p, 0x4d55_0001, 0x4d55_0030, 9)
            .is_some();
        control::gr::entry(&mut p, 1, control::gr::ID_PATCH, 0x1234_5000,
                           0x30_0000_0000, 0x6000, true);
        let w = |at: usize| u32::from_le_bytes(
            p[at..at + 4].try_into().unwrap());
        let l = |at: usize| u64::from_le_bytes(
            p[at..at + 8].try_into().unwrap());
        let e = control::gr::P_ENTRIES + control::gr::E_BYTES;
        record("a promoted buffer entry is 32 bytes in the right order",
               ok && w(control::gr::P_ENGINE_TYPE) == 1
               && w(control::gr::P_ENTRY_COUNT) == 9
               && l(e) == 0x1234_5000
               && l(e + 8) == 0x30_0000_0000
               && l(e + 16) == 0x6000
               && w(e + 24) == 4
               && p[e + 28] == control::gr::ID_PATCH as u8
               && p[e + 30] == 1 && p[e + 31] == 0,
               "physical, virtual, size, vidmem-uncached attr, id, \
                initialise set, nonmapped clear when a VA travels");

        // The global circular buffers go over as a virtual address
        // alone - the reference client leaves physical, size and
        // attribute at zero when initialise is clear, and the firmware
        // refused the promote outright when this driver filled them.
        control::gr::entry(&mut p, 2, control::gr::ID_PAGEPOOL, 0x1234_5000,
                           0x30_0001_0000, 0x20000, false);
        let w2 = |at: usize| u32::from_le_bytes(
            p[at..at + 4].try_into().unwrap());
        let l2 = |at: usize| u64::from_le_bytes(
            p[at..at + 8].try_into().unwrap());
        let e2 = control::gr::P_ENTRIES + 2 * control::gr::E_BYTES;
        record("a buffer not initialised travels as a VA alone",
               l2(e2) == 0 && l2(e2 + 8) == 0x30_0001_0000 && l2(e2 + 16) == 0
               && w2(e2 + 24) == 0
               && p[e2 + 28] == control::gr::ID_PAGEPOOL as u8
               && p[e2 + 30] == 0 && p[e2 + 31] == 0,
               "no physical, no size, no attr; just the address, the id, \
                and both flags clear");
    }

    let engine = gpfifo::engine_release(0x0001_c7b5, 0x20_0000_0810,
                                        0xce00_f00d);
    record("an engine release is eight words on subchannel four",
           engine == [(1 << 29) | (1 << 16) | (4 << 13) | 0,
                      0x0001_c7b5,
                      (1 << 29) | (3 << 16) | (4 << 13) | (0x240 >> 2),
                      0x20, 0x0000_0810, 0xce00_f00d,
                      (1 << 29) | (1 << 16) | (4 << 13) | (0x300 >> 2),
                      0b1100],
           "SET_OBJECT with the firmware's classEngineID, the semaphore \
            address split 48:32 and 31:0, the payload, and a LAUNCH_DMA \
            of transfer-NONE + flush + release-one-word");

    let acq = gpfifo::acquire(0x20_0000_0890, 0xdac0_0007);
    record("an acquire is a release with operation zero",
           acq == [(1 << 29) | (5 << 16) | (0x5c >> 2),
                   0x0000_0890, 0x20, 0xdac0_0007, 0, 0],
           "the channel stops at this word until the memory agrees");

    let blit = gpfifo::ce_blit(0x0001_c7b5, 0x80_0000_0000, 0x50_0000_0000,
                               16384, 1440, 0x20_0000_0890, 0xdac0_0007);
    record("a blit is seventeen words on subchannel four",
           blit == [(1 << 29) | (1 << 16) | (4 << 13),
                    0x0001_c7b5,
                    (1 << 29) | (8 << 16) | (4 << 13) | (0x400 >> 2),
                    0x80, 0, 0x50, 0,
                    16384, 16384, 16384, 1440,
                    (1 << 29) | (3 << 16) | (4 << 13) | (0x240 >> 2),
                    0x20, 0x0000_0890, 0xdac0_0007,
                    (1 << 29) | (1 << 16) | (4 << 13) | (0x300 >> 2),
                    0x38e],
           "offsets split, both pitches, line length and count, the \
            completion semaphore, and a non-pipelined pitch-to-pitch \
            multi-line launch with flush and release");
    let awakened = gpfifo::ce_blit_awaken(0x0001_c7b5, 0x80_0000_0000,
                                          0x50_0000_0000, 16384, 1440,
                                          0x20_0000_0890, 0xdac0_0007);
    record("an awakened blit differs only in its launch",
           awakened[16] == 0x3ce && awakened[..16] == blit[..16],
           "INTERRUPT_TYPE 6:5 = NON_BLOCKING(2) joins the launch word - \
            0x38e to 0x3ce - so the completion also raises the copy \
            engine's non-stalling vector; every other word is the blit's");

    // The clear stream, against an independently computed expectation -
    // every header worked out by hand from the method addresses in
    // clc797.h, every value from the fields' own definitions.
    let clear = gpfifo::gr_clear(
        0x0001_c797,
        &gpfifo::ClearTarget { va: 0x40_0000_0000, pitch: 1024, height: 256 },
        (0, 0, 256, 256),
        [0, 0x3f80_0000, 0, 0x3f80_0000],
        0x20_0000_0830, 0xc1ea_0001);
    record("the clear is thirty-seven words in method order",
           clear == [0x2001_0000, 0x0001_c797,
                     0x2004_0360, 0, 0x3f80_0000, 0, 0x3f80_0000,
                     0x2002_03fd, 0x0100_0000, 0x0100_0000,
                     0x2001_043e, 0,
                     0x2001_0487, 1,
                     0x2009_0200, 0x40, 0, 0x400, 0x100, 0xcf, 0x1000,
                     1, 0, 0,
                     0x2001_054e, 0,
                     0x2001_0574, 0,
                     0x2001_0651, 1,
                     0x2001_0674, 0x3c,
                     0x2004_06c0, 0x20, 0x0000_0830, 0xc1ea_0001,
                     0x1000_f000],
           "clear values as f32 bits, the surface clip bounding, control \
            zero, one colour target - address split, WIDTH carrying the \
            byte pitch, A8R8G8B8, LAYOUT_PITCH, one layer - no depth, no \
            anti-alias, render forced on, RGBA clear, then the report \
            semaphore ordered behind it all");
    let awakened = gpfifo::gr_clear_awaken(
        0x0001_c797,
        &gpfifo::ClearTarget { va: 0x40_0000_0000, pitch: 1024, height: 256 },
        (0, 0, 256, 256),
        [0, 0x3f80_0000, 0, 0x3f80_0000],
        0x20_0000_0830, 0xc1ea_0001);
    record("an awakened clear differs only in its report",
           awakened[36] == 0x1010_f000 && awakened[..36] == clear[..36],
           "AWAKEN at bit 20 joins REPORT_SEMAPHORE_D - 0x1000f000 to \
            0x1010f000 - so the release also raises graphics' \
            non-stalling vector; every other word is the clear's");

    // ---- the draw stream ------------------------------------------------
    //
    // Two readings. The walk proves the stream *parses*: every header
    // is an incrementing method on subchannel 0 with a count that
    // lands exactly on the next header, to the final word. The spot
    // values prove the words that took hand arithmetic - packed
    // fields, f32 viewports, split addresses - are what the fields in
    // clc797.h say they should be.
    {
        let t = gpfifo::draw::Triangle {
            class_engine: 0x0001_c797,
            target: gpfifo::ClearTarget {
                va: 0x40_0000_0000,
                pitch: 1024,
                height: 256,
            },
            width: 256,
            height: 256,
            zero_va: 0x20_0000_0d00,
            vertex_buffer_va: 0x20_0000_0c00,
            vertex_bytes: 36,
            vs_va: 0x60_0000_0000,
            vs_registers: 6,
            vs_prefetch: 2,
            fs_va: 0x60_0000_0200,
            fs_registers: 5,
            fs_prefetch: 1,
            semaphore_va: 0x20_0000_0850,
            payload: 0xd4a3_0001,
        };
        let s = gpfifo::draw::stream(&t);

        let mut at = 0usize;
        let mut sound = true;
        let find = |method: u32| -> Option<usize> {
            let mut n = 0usize;
            let mut found = None;
            while n < s.len() {
                let h = s[n];
                if h >> 29 != 1 || (h >> 13) & 0x7 != 0 {
                    return None;
                }
                if (h & 0xfff) << 2 == method && found.is_none() {
                    found = Some(n + 1);
                }
                n += 1 + ((h >> 16) & 0x1fff) as usize;
            }
            found
        };
        // The walk itself: run find for a method that is not there,
        // which forces it over every header to the end.
        let ran_clean = find(0x0ffc).is_none();
        while at < s.len() {
            let h = s[at];
            if h >> 29 != 1 || (h >> 13) & 0x7 != 0 {
                sound = false;
                break;
            }
            at += 1 + ((h >> 16) & 0x1fff) as usize;
        }
        record("the draw stream parses from end to end",
               sound && at == s.len() && ran_clean && s.len() == 222,
               "every header INC on subchannel 0, every count landing on \
                the next header, 222 words in all");

        let v = |method: u32, n: usize| -> u32 {
            find(method).and_then(|i| s.get(i + n)).copied()
                .unwrap_or(u32::MAX)
        };
        record("the packed state words match their fields",
               v(gpfifo::draw::CHECK_SPH_VERSION, 0) == 0x0003_0003
               && v(gpfifo::draw::SET_VIEWPORT_CLIP_CONTROL, 0) == 0x18
               && v(gpfifo::draw::SET_ATTRIBUTE_DEFAULT, 0) == 0x0e
               && v(gpfifo::draw::SET_SHADER_LOCAL_MEMORY_WINDOW, 0)
                   == 0xff00_0000
               && v(gpfifo::draw::SET_PRIMITIVE_TOPOLOGY_CONTROL, 0) == 1
               && v(gpfifo::draw::SET_PRIMITIVE_TOPOLOGY, 0) == 4
               && v(gpfifo::draw::SET_DRAW_CONTROL_A, 0) == 0x204
               && v(gpfifo::draw::SET_DRAW_CONTROL_A, 1) == 1
               && v(gpfifo::draw::DRAW_VERTEX_ARRAY_BEGIN_END_A, 0) == 0
               && v(gpfifo::draw::DRAW_VERTEX_ARRAY_BEGIN_END_A, 1) == 3,
               "sph 3/3, clip-control clamps only, attribute defaults \
                0001, the local-memory window, separate topology, \
                trianglelist, instance-iterate, and a 3-vertex draw \
                from zero");
        record("the vertex path names the buffer and the shape",
               v(gpfifo::draw::SET_VERTEX_ATTRIBUTE_A, 0) == 0x3840_0000
               && v(gpfifo::draw::SET_VERTEX_ATTRIBUTE_A, 1) == 0x3820_0040
               && v(gpfifo::draw::SET_VERTEX_ATTRIBUTE_A, 15) == 0x3820_0040
               && v(gpfifo::draw::SET_VERTEX_STREAM_A_FORMAT, 0) == 0x100c
               && v(gpfifo::draw::SET_VERTEX_STREAM_A_FORMAT, 1) == 0x20
               && v(gpfifo::draw::SET_VERTEX_STREAM_A_FORMAT, 2)
                   == 0x0000_0c00
               && v(gpfifo::draw::SET_VERTEX_STREAM_SIZE_A, 0) == 0
               && v(gpfifo::draw::SET_VERTEX_STREAM_SIZE_A, 1) == 36,
               "attribute 0 a vec3 of floats, the other fifteen inactive \
                reading (0,0,0,1), stride 12 enabled, the stream at the \
                shared page's vertex slot, 36 bytes");
        record("the shaders are pointed at and sized",
               v(gpfifo::draw::SET_PIPELINE_SHADER
                 + gpfifo::draw::VERTEX_SLOT
                 * gpfifo::draw::PIPELINE_STRIDE, 0) == 0x11
               && v(gpfifo::draw::PIPELINE_REGISTER_COUNT_AT
                    + gpfifo::draw::VERTEX_SLOT
                    * gpfifo::draw::PIPELINE_STRIDE, 0) == 6
               && v(gpfifo::draw::PIPELINE_REGISTER_COUNT_AT
                    + gpfifo::draw::VERTEX_SLOT
                    * gpfifo::draw::PIPELINE_STRIDE, 2) == 0x60
               && v(gpfifo::draw::PIPELINE_REGISTER_COUNT_AT
                    + gpfifo::draw::VERTEX_SLOT
                    * gpfifo::draw::PIPELINE_STRIDE, 4) == 2
               && v(gpfifo::draw::SET_PIPELINE_SHADER
                    + gpfifo::draw::PIXEL_SLOT
                    * gpfifo::draw::PIPELINE_STRIDE, 0) == 0x51
               && v(gpfifo::draw::PIPELINE_REGISTER_COUNT_AT
                    + gpfifo::draw::PIXEL_SLOT
                    * gpfifo::draw::PIPELINE_STRIDE, 1) == 4
               && v(gpfifo::draw::PIPELINE_REGISTER_COUNT_AT
                    + gpfifo::draw::PIXEL_SLOT
                    * gpfifo::draw::PIPELINE_STRIDE, 3) == 0x0000_0200,
               "enable+type for slots 1 and 5, register counts, bind \
                groups 0 and 4, the header addresses split hi/lo, and \
                the prefetch word");
        record("the viewport is the target's size in floats",
               v(gpfifo::draw::SET_VIEWPORT_SCALE_X, 0) == 0x4300_0000
               && v(gpfifo::draw::SET_VIEWPORT_SCALE_X, 2) == 0x3f80_0000
               && v(gpfifo::draw::SET_VIEWPORT_SCALE_X, 3) == 0x4300_0000
               && v(gpfifo::draw::SET_VIEWPORT_SCALE_X, 5) == 0
               && v(gpfifo::draw::SET_VIEWPORT_CLIP_HORIZONTAL, 0)
                   == 0x0100_0000
               && v(gpfifo::draw::SET_VIEWPORT_CLIP_HORIZONTAL, 3)
                   == 0x3f80_0000,
               "scale 128, z scale 1, offset 128, z offset 0, clip 256 \
                wide from 0, depth 0 to 1");
    }

    // ---- the texture descriptors and the textured stream ------------------
    {
        let tic = gpfifo::tex::tic_2d_linear(0x90_0000_0000, 256, 256,
                                             1024);
        record("the TIC is eight dwords of the Maxwell pitch layout",
               tic == [0x58d2_4908, 0, 0x0040_0090, 0x0007_0020,
                       0xe380_00ff, 0x8000_00ff, 0x0300_0000, 0],
               "A8B8G8R8 components, four UNORMs, identity sources, the \
                address split 31:5 and 47:32, SELECT_PITCH version, pitch \
                in 32-byte units, TWO_D_NO_MIPMAP, normalized coords");
        let bgra = gpfifo::tex::tic_2d_linear_bgra(0x90_0000_0000, 256,
                                                   256, 1024);
        record("the BGRA TIC differs only in the swapped sources",
               bgra[0] == 0x54e2_4908 && bgra[1..] == tic[1..],
               "X reads IN_B(4) and Z reads IN_R(2) - bits 21:19 and \
                27:25 of the first dword exchange values, nothing else \
                moves");
        let a = crate::commands::arrow_pixels();
        record("the arrow cursor is drawn before it is shipped",
               a.len() == 16 * 24 * 4
                   && a[0..4] == [0, 0, 0, 255]
                   && a[3 * 64 + 4..3 * 64 + 8] == [255, 255, 255, 255]
                   && a[5 * 4 + 3] == 0
                   && a[20 * 64 + 3] == 0,
               "opaque black at the tip, white one cell inside the \
                outline, transparent beside the tip and in the padding \
                rows");
        let tsc = gpfifo::tex::tsc_nearest_clamp();
        record("the TSC is nearest and clamped",
               tsc == [0x0002_6092, 0x0000_0291, 0, 0, 0, 0, 0, 0],
               "clamp-to-edge three ways, the sRGB bit, point filters");

        let q = gpfifo::draw::TexturedQuad {
            class_engine: 0x0001_c797,
            target: gpfifo::ClearTarget {
                va: 0x40_0000_0000,
                pitch: 1024,
                height: 256,
            },
            width: 256,
            height: 256,
            zero_va: 0x20_0000_0d00,
            vertex_buffer_va: 0x20_0000_0c00,
            vs_va: 0x60_0000_1000,
            vs_registers: 24,
            vs_prefetch: 1,
            fs_va: 0x60_0000_1200,
            fs_registers: 24,
            fs_prefetch: 2,
            tic_pool_va: 0x90_0004_0000,
            tsc_pool_va: 0x90_0004_0100,
            descriptor_va: 0x90_0004_0200,
            descriptor_slot: 1,
            tic_limit: 1,
            blend: gpfifo::draw::Blend::Off,
            vertices: 6,
            semaphore_va: 0x20_0000_08a0,
            payload: 0x7e87_0001,
        };
        let w = gpfifo::draw::textured(&q);
        let mut at = 0usize;
        let mut sound = true;
        while at < w.len() {
            let h = w[at];
            if h >> 29 != 1 || (h >> 13) & 0x7 != 0 {
                sound = false;
                break;
            }
            at += 1 + ((h >> 16) & 0x1fff) as usize;
        }
        let find = |method: u32| -> Option<usize> {
            let mut n = 0usize;
            while n < w.len() {
                let h = w[n];
                if (h & 0xfff) << 2 == method {
                    return Some(n + 1);
                }
                n += 1 + ((h >> 16) & 0x1fff) as usize;
            }
            None
        };
        let v = |method: u32, k: usize| -> u32 {
            find(method).and_then(|i| w.get(i + k)).copied()
                .unwrap_or(u32::MAX)
        };
        record("the textured stream parses and names the texture",
               sound && at == w.len() && w.len() == 242
               && v(gpfifo::draw::SET_TEX_HEADER_POOL_A, 0) == 0x90
               && v(gpfifo::draw::SET_TEX_HEADER_POOL_A, 1) == 0x0004_0000
               && v(gpfifo::draw::SET_TEX_HEADER_POOL_A, 2) == 1
               && v(gpfifo::draw::SET_BLEND, 0) == 0
               && v(gpfifo::draw::SET_TEX_SAMPLER_POOL_A, 1)
                   == 0x0004_0100
               && v(gpfifo::draw::SET_CONSTANT_BUFFER_SELECTOR_A, 0)
                   == 256
               && v(gpfifo::draw::SET_CONSTANT_BUFFER_SELECTOR_A, 2)
                   == 0x0004_0200
               && v(gpfifo::draw::BIND_GROUP_CONSTANT_BUFFER
                    + gpfifo::draw::PIXEL_BINDING
                    * gpfifo::draw::BIND_GROUP_STRIDE, 0) == 0x11
               && v(gpfifo::draw::SET_VERTEX_ATTRIBUTE_A, 0)
                   == 0x3880_0000
               && v(gpfifo::draw::SET_VERTEX_ATTRIBUTE_A, 1)
                   == 0x3880_0400
               && v(gpfifo::draw::SET_VERTEX_STREAM_A_FORMAT, 0) == 0x1010
               && v(gpfifo::draw::DRAW_VERTEX_ARRAY_BEGIN_END_A, 1) == 6,
               "242 words; both pools with their caches invalidated, the \
                handle buffer bound valid at slot 1 of group 4, blending \
                explicitly off, two vec2 attributes at offsets 0 and 8, \
                stride 16, six vertices");

        // And translucent: a constant weight, which is how a whole
        // opaque surface is made to show what is behind it. The
        // coefficients are the constant-alpha pair from the class
        // header, and the four constant words carry the weight.
        let mut q3 = q;
        q3.blend = gpfifo::draw::Blend::Constant(0.75);
        let w3 = gpfifo::draw::textured(&q3);
        record("a constant-weight blend carries its own alpha",
               {
                   let f = |method: u32, k: usize| -> u32 {
                       let mut n = 0usize;
                       while n < w3.len() {
                           let h = w3[n];
                           if (h & 0xfff) << 2 == method {
                               return w3.get(n + 1 + k).copied()
                                   .unwrap_or(u32::MAX);
                           }
                           n += 1 + ((h >> 16) & 0x1fff) as usize;
                       }
                       u32::MAX
                   };
                   f(gpfifo::draw::SET_BLEND, 0) == 1
                       && f(gpfifo::draw::SET_BLEND_CONST_RED, 0)
                           == 0.75f32.to_bits()
                       && f(gpfifo::draw::SET_BLEND_CONST_RED, 3)
                           == 0.75f32.to_bits()
                       && f(gpfifo::draw::SET_BLEND_COLOR_OP, 1)
                           == gpfifo::draw::BLEND_CONSTANT_ALPHA
                       && f(gpfifo::draw::SET_BLEND_COLOR_OP, 2)
                           == gpfifo::draw::BLEND_ONE_MINUS_CONSTANT_ALPHA
               },
               "SET_BLEND on, the weight in all four constant words, \
                and the constant-alpha pair as the coefficients");

        // A batch: the same state, more vertices. One draw carries a
        // pane's whole frame rather than six.
        let mut q4 = q;
        q4.vertices = 36;
        let w4 = gpfifo::draw::textured(&q4);
        record("a batched draw names its own vertex count",
               {
                   let f = |method: u32, k: usize| -> u32 {
                       let mut n = 0usize;
                       while n < w4.len() {
                           let h = w4[n];
                           if (h & 0xfff) << 2 == method {
                               return w4.get(n + 1 + k).copied()
                                   .unwrap_or(u32::MAX);
                           }
                           n += 1 + ((h >> 16) & 0x1fff) as usize;
                       }
                       u32::MAX
                   };
                   f(gpfifo::draw::DRAW_VERTEX_ARRAY_BEGIN_END_A, 1) == 36
                       && f(gpfifo::draw::SET_VERTEX_STREAM_SIZE_A, 1)
                           == 36 * 16
                       && w4.len() == w.len()
               },
               "thirty-six vertices and the stream sized to match, in \
                the same number of words as six");

        // And blended: source-over, the compositor's equation.
        let mut q2 = q;
        q2.blend = gpfifo::draw::Blend::Alpha;
        let w2 = gpfifo::draw::textured(&q2);
        record("the blended stream adds source-over and nothing else",
               w2.len() == 250
               && {
                   let f = |method: u32, k: usize| -> u32 {
                       let mut n = 0usize;
                       while n < w2.len() {
                           let h = w2[n];
                           if (h & 0xfff) << 2 == method {
                               return w2.get(n + 1 + k).copied()
                                   .unwrap_or(u32::MAX);
                           }
                           n += 1 + ((h >> 16) & 0x1fff) as usize;
                       }
                       u32::MAX
                   };
                   f(gpfifo::draw::SET_BLEND, 0) == 1
                   && f(gpfifo::draw::SET_BLEND_COLOR_OP, 0) == 0x8006
                   && f(gpfifo::draw::SET_BLEND_COLOR_OP, 1) == 0x4302
                   && f(gpfifo::draw::SET_BLEND_COLOR_OP, 2) == 0x4303
                   && f(gpfifo::draw::SET_BLEND_COLOR_OP, 4) == 0x4001
                   && f(gpfifo::draw::SET_BLEND_ALPHA_DEST_COEFF, 0)
                       == 0x4303
               },
               "enable, add, source-alpha over one-minus, alpha one \
                over one-minus - eight words more than opaque");
    }

    // ---- the coloured quad ------------------------------------------------
    {
        let q = gpfifo::draw::ColouredQuad {
            class_engine: 0x0001_c797,
            target: gpfifo::ClearTarget {
                va: 0x80_0000_0000,
                pitch: 16384,
                height: 1440,
            },
            width: 2560,
            height: 1440,
            zero_va: 0x20_0000_0d00,
            vertex_buffer_va: 0x20_0000_0c80,
            vs_va: 0x60_0000_2000,
            vs_registers: 24,
            vs_prefetch: 1,
            fs_va: 0x60_0000_2100,
            fs_registers: 24,
            fs_prefetch: 2,
            blend: gpfifo::draw::Blend::Off,
            vertices: 6,
            semaphore_va: 0x20_0000_08c0,
            payload: 0xde57_0001,
        };
        let w = gpfifo::draw::coloured(&q);
        let mut at = 0usize;
        let mut sound = true;
        while at < w.len() {
            let h = w[at];
            if h >> 29 != 1 || (h >> 13) & 0x7 != 0 {
                sound = false;
                break;
            }
            at += 1 + ((h >> 16) & 0x1fff) as usize;
        }
        let v = |method: u32, k: usize| -> u32 {
            let mut n = 0usize;
            while n < w.len() {
                let h = w[n];
                if (h & 0xfff) << 2 == method {
                    return w.get(n + 1 + k).copied().unwrap_or(u32::MAX);
                }
                n += 1 + ((h >> 16) & 0x1fff) as usize;
            }
            u32::MAX
        };
        record("the coloured stream carries position and colour",
               sound && at == w.len() && w.len() == 222
               && v(gpfifo::draw::SET_VERTEX_ATTRIBUTE_A, 0)
                   == 0x3880_0000
               && v(gpfifo::draw::SET_VERTEX_ATTRIBUTE_A, 1)
                   == 0x3840_0400
               && v(gpfifo::draw::SET_VERTEX_STREAM_A_FORMAT, 0) == 0x1014
               && v(gpfifo::draw::SET_VERTEX_STREAM_SIZE_A, 1) == 120
               && v(gpfifo::draw::SET_BLEND, 0) == 0,
               "222 words; a vec2 and a vec3 at offsets 0 and 8, stride \
                20, six vertices of 120 bytes, blending off");
    }

    // ---- the compute dispatch ---------------------------------------------
    //
    // The QMD against its MW() arithmetic, the kernel against the
    // hand-assembly in PLAN.md, the launch against clc7c0.h.
    {
        let q = gpfifo::compute::qmd(0x70_0000_0000, 16, 0x20_0000_0870,
                                     0xc0de_0001);
        let quiet = q.iter().enumerate().all(|(n, &w)| w == 0
            || [4usize, 11, 12, 13, 14, 17, 18, 19, 20, 24, 25, 26, 48, 49]
                .contains(&n));
        record("the QMD is version 3.0 with only the named fields set",
               q[4] == 0x40 && q[11] == 0x0400_0000
               && q[12] == 1 && q[13] == 1 && q[14] == 1
               && q[17] == 0x3404_0000
               && q[18] == 0x0001_0030
               && q[19] == 0x0001_0001
               && q[20] == 0x0002_1000
               && q[24] == 0x0000_0870 && q[25] == 0x4088_0020
               && q[26] == 0xc0de_0001
               && q[48] == 0 && q[49] == 0x70
               && quiet,
               "global caching, call limit no-check, a 1x1x1 grid of one \
                thread, shared-memory bounds 1 and 26, major 3, sixteen \
                registers, a one-word release behind a sysmembar, the \
                program address split, and silence everywhere else");

        let k = gpfifo::compute::kernel(0x20_0000_0880, 0xcafe_f00d);
        record("the kernel is five instructions and silence",
               k[0..4] == [0x0000_7802, 0x0000_0880, 0x0000_0f00,
                           0x000f_de00]
               && k[4..8] == [0x0001_7802, 0x0000_0020, 0x0000_0f00,
                              0x000f_de00]
               && k[8..12] == [0x0002_7802, 0xcafe_f00d, 0x0000_0f00,
                               0x000f_de00]
               && k[12..16] == [0x0000_7986, 0x0000_0002, 0x0c11_493f,
                                0x000f_de00]
               && k[16..20] == [0x0000_794d, 0, 0x0380_0000, 0x000f_de00]
               && k[20..].iter().all(|&w| w == 0),
               "three MOVs building the address pair and the value, a \
                64-bit strong-system store, EXIT, and zero padding to the \
                128-byte line");

        let d = gpfifo::compute::dispatch(0x0001_c7c0, 0x70_0000_0100);
        record("the launch is fourteen words on subchannel one",
               d == [0x2001_2000, 0x0001_c7c0,
                     0x2002_20a8, 0, 0xfe00_0000,
                     0x2002_21ec, 0, 0xff00_0000,
                     0x2001_20a6, 0,
                     0x2001_20ad, 0x7000_0001,
                     0x2001_20b0, 3],
               "SET_OBJECT, both memory windows parked high, the \
                scheduler's caches invalidated, the QMD's address \
                shifted eight, and invalidate-copy-schedule");
    }

    // ---- what a directory entry must not contain ----------------------
    //
    // The regression check for the first submitted work's MMU fault.
    // kgmmuFmtInitPde_GP10X gives a PDE aperture, address and volatile
    // fields and nothing else - no valid bit. Bit zero is the PTE's
    // valid bit, and on this part the middle levels may legally hold
    // PTEs, so a directory entry with bit zero set is read as a
    // huge-page leaf. The builder and the resolver both invented that
    // bit, agreed with each other, and disagreed with the silicon.
    record("a directory entry carries no valid bit",
           crate::nvmmu::directory(0x1234_5000,
               crate::nvmmu::Aperture::SystemCoherent) & 1 == 0,
           "validity is the aperture field being nonzero; bit zero would \
            make the entry a PTE and end the walk early");
    {
        let (big_half, small_half) = crate::nvmmu::dual_directory(
            Some((0x1234_5000, crate::nvmmu::Aperture::SystemCoherent)),
            Some((0x6789_a000, crate::nvmmu::Aperture::SystemCoherent)));
        record("neither half of a dual entry carries one either",
               big_half & 1 == 0 && small_half & 1 == 0,
               "same format rule, sixteen-byte form; bit zero set at the \
                dual level is a 2 MiB page, not a pointer");
        record("a dual entry splits its address fields the published way",
               big_half & 0b1111 == 0b1100
               && (big_half >> 4) & ((1 << 50) - 1) == 0x1234_5000 >> 8
               && small_half & 0b1111 == 0b1100
               && (small_half >> 8) & ((1 << 46) - 1) == 0x6789_a000 >> 12,
               "the big pointer is stored shifted 8 at bit 4, the small \
                shifted 12 at bit 8 - one field is four bits wider; both \
                apertures sit at 2:1 under their own address, with VOL at \
                3 because these tables live in host memory");
    }

    // ---- where the walk actually writes --------------------------------
    //
    // The builder and the resolver share one index helper, so a wrong
    // shift in it would move an entry and its check together and
    // nothing would notice - the same shape as the invented valid bit.
    // So the indices here are hand arithmetic from the published level
    // layout, not calls into the code under test: VA 0x2000000000 is
    // bit 37, which is index 0 at shifts 47 and 38, index 256 at shift
    // 29, and index 0 at 21 and 12.
    {
        let mut tables = crate::nvmmu::Builder::new(false);
        let mut n = 0u64;
        let mut place = |_level: usize, _bytes: u64| -> Option<u64> {
            n += 1;
            Some(0x10_0000 * n)
        };
        let mapped = tables.map(0x20_0000_0000, 0xf00_e000,
                                crate::nvmmu::Aperture::SystemCoherent, true,
                                false, &mut place);
        let only_at = |level: usize, want: usize| -> bool {
            let Some(t) = tables.tables.iter().find(|t| t.level == level)
            else {
                return false;
            };
            t.entries.iter().enumerate().all(|(i, e)| {
                if *e == 0 {
                    i != want
                } else {
                    i == want
                }
            })
        };
        record("the walk writes each level at the hand-computed index",
               mapped
               && only_at(0, 0) && only_at(1, 0) && only_at(2, 256)
               && only_at(4, 0),
               "VA 0x2000000000 is bit 37: index 256 at the shift-29 level \
                - byte 0x800, not byte 8 - and 0 everywhere else");
        let dual_ok = tables.tables.iter().find(|t| t.level == 3)
            .map(|t| {
                t.entries.iter().enumerate().all(|(i, e)| {
                    if *e == 0 { i != 1 } else { i == 1 }
                })
            })
            .unwrap_or(false);
        record("the dual level writes the small half of slot zero",
               dual_ok,
               "sixteen-byte entries stored as qword pairs: index 0 is \
                entries 0 and 1, and only the small (odd) half is written");
        record("and the walk still resolves to the page",
               tables.resolve(0x20_0000_0000) == Some(0xf00_e000),
               "the strict resolver, over the audited tables");

        // The copy, exercised against heap pages standing in for the
        // DMA ones. Four hardware boots ran without any copy at all -
        // the builder and the resolver both read the heap, the card
        // read the memory, and the memory was zero - so the emulator
        // now performs the copy the same way the hardware path does
        // and checks every qword landed.
        let mut pages: ::alloc::vec::Vec<(u64, ::alloc::vec::Vec<u64>)> =
            tables.tables.iter()
                .map(|t| (t.at, ::alloc::vec![0u64; t.entries.len()]))
                .collect();
        let copied = {
            let mut find = |phys: u64| -> Option<*mut u64> {
                pages.iter_mut()
                    .find(|(at, _)| *at == phys)
                    .map(|(_, page)| page.as_mut_ptr())
            };
            tables.write_out(&mut find)
        };
        record("write_out lands every qword in the right page",
               copied.is_ok()
               && tables.tables.iter().all(|t| {
                   pages.iter().any(|(at, page)| {
                       *at == t.at && page[..] == t.entries[..]
                   })
               }),
               "the copy the first four hardware boots never performed, \
                checked entry for entry against heap stand-ins");
        record("the dual level's copy is the whole table",
               tables.tables.iter()
                   .find(|t| t.level == 3)
                   .map(|t| t.entries.len() == 512)
                   .unwrap_or(false),
               "256 sixteen-byte entries are 512 qwords; sized by entry \
                count alone this Vec was half the table, and the guard \
                silently dropped writes past the middle");
    }

    // ---- the flag that makes that call legal at all ------------------
    record("shared management is bit 2",
           alloc::vaspace::SHARED_MANAGEMENT == 0b100,
           "SET_PAGE_DIRECTORY requires it, and the first address space this \
            driver made was allocated with no flags at all");
    record("a top-level PDE covers 2^47",
           alloc::vaspace::TOP_PDE_COVERAGE == 1 << 47
           && alloc::vaspace::TOP_PDE_COVERAGE
              == 1 << crate::nvmmu::SMALL_WALK[0].shift,
           "the root level consumes two bits at shift 47, so the firmware's \
            range can only be split 128 TiB at a time");
}
