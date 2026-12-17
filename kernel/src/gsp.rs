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
