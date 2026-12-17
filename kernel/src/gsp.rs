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
