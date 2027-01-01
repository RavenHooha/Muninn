//! GUID partition tables, read and never written.
//!
//! And the one thing that is decided from a table: which blocks of a
//! disk with somebody else's system on it are Muninn's own (`own`). That
//! is asked far more of than finding a volume to read is - both copies of
//! the table whole and saying the same, one partition of Muninn's type
//! and no more, touching no other - because what comes of it is leave to
//! write.
//!
//! The laptop's internal disk is GPT, like every disk Windows has been
//! installed on this decade: a protective MBR in block 0 that claims the
//! whole disk with one partition of type 0xEE, the real table's header in
//! block 1, and an array of 128-byte entries after it. Each entry is a
//! type GUID, a unique GUID, the first and last block, flags and a name.
//!
//! This is only the reading half, and only enough of it to find things
//! by type and keep away from the rest. Nothing in here can write: it is
//! handed blocks and returns a list. Kept free of the rest of the kernel
//! so that `tools/ntfscheck` can build it on the host.
//!
//! The format is in the UEFI specification (chapter 5, "GUID Partition
//! Table Disk Layout"); the type GUIDs are Microsoft's published ones.

use alloc::string::String;
use alloc::vec::Vec;

/// A type GUID as it sits on disk: the first three fields little-endian,
/// the last two bytes as written. Compared as raw bytes, so the
/// constants below are spelled in that on-disk order.
pub type Guid = [u8; 16];

/// Turns the conventional text order (`EBD0A0A2-B9E5-4433-87C0-...`)
/// into the on-disk byte order, so the constants can be written the way
/// every document writes them.
const fn guid(a: u32, b: u16, c: u16, d: [u8; 8]) -> Guid {
    let a = a.to_le_bytes();
    let b = b.to_le_bytes();
    let c = c.to_le_bytes();
    [a[0], a[1], a[2], a[3], b[0], b[1], c[0], c[1], d[0], d[1], d[2], d[3], d[4], d[5], d[6], d[7]]
}

/// What Windows puts NTFS, FAT and exFAT data volumes in. The type does
/// not say which filesystem: the volume's own boot sector does.
pub const BASIC_DATA: Guid = guid(0xEBD0A0A2, 0xB9E5, 0x4433, [0x87, 0xC0, 0x68, 0xB6, 0xB7, 0x26, 0x99, 0xC7]);
/// The firmware's partition. It belongs to the boot path and is never
/// opened by anything that finds it here.
pub const EFI_SYSTEM: Guid = guid(0xC12A7328, 0xF81F, 0x11D2, [0xBA, 0x4B, 0x00, 0xA0, 0xC9, 0x3E, 0xC9, 0x3B]);
/// Space Windows keeps for itself, with no filesystem in it.
pub const MICROSOFT_RESERVED: Guid = guid(0xE3C9E316, 0x0B5C, 0x4DB8, [0x81, 0x7D, 0xF9, 0x2D, 0xF0, 0x02, 0x15, 0xAE]);
/// The recovery environment. NTFS inside, and not the Windows drive.
pub const WINDOWS_RECOVERY: Guid = guid(0xDE94BBA4, 0x06D1, 0x4D40, [0xA1, 0x6A, 0xBF, 0xD5, 0x01, 0x79, 0xD6, 0xAC]);
/// Muninn's own: 8C06C72A-5588-4EA4-8CB2-EEF9609457AA, made for it on
/// 2027-01-01 and belonging to nothing else. A partition of this type is
/// one its owner gave to Muninn - no other system gives it a letter,
/// mounts it or offers to format it - and is the only place on a disk
/// with a partition table that Muninn may write.
pub const MUNINN: Guid = guid(0x8C06C72A, 0x5588, 0x4EA4, [0x8C, 0xB2, 0xEE, 0xF9, 0x60, 0x94, 0x57, 0xAA]);

/// What a partition is for, as far as anything here cares.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Role {
    BasicData,
    EfiSystem,
    MicrosoftReserved,
    WindowsRecovery,
    Muninn,
    Other,
}

#[derive(Clone, Debug)]
pub struct Partition {
    /// Position in the entry array, from zero.
    pub index: u32,
    pub type_guid: Guid,
    pub unique: Guid,
    pub first: u64,
    pub last: u64,
    /// The GPT attribute bits. Bit 60 is "read-only" and bit 0 "required
    /// by the platform"; both are reported, neither is needed - nothing
    /// here writes.
    pub flags: u64,
    pub name: String,
    pub role: Role,
}

impl Partition {
    pub fn blocks(&self) -> u64 {
        self.last - self.first + 1
    }
}

/// The table, as read: where the usable space is, and the partitions.
#[derive(Clone, Debug)]
pub struct Table {
    pub block_size: u32,
    pub first_usable: u64,
    pub last_usable: u64,
    pub disk_guid: Guid,
    pub partitions: Vec<Partition>,
}

fn le32(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(at..at + 4)?.try_into().ok()?))
}
fn le64(b: &[u8], at: usize) -> Option<u64> {
    Some(u64::from_le_bytes(b.get(at..at + 8)?.try_into().ok()?))
}

/// CRC-32 as GPT uses it (the IEEE polynomial, reflected, inverted on
/// both ends) - the same one zlib and Ethernet use. Bitwise, because the
/// table is read a handful of times per boot.
pub fn crc32(data: &[u8]) -> u32 {
    let mut crc = !0u32;
    for &b in data {
        crc ^= b as u32;
        for _ in 0..8 {
            crc = if crc & 1 != 0 { (crc >> 1) ^ 0xEDB8_8320 } else { crc >> 1 };
        }
    }
    !crc
}

/// Whether block 1 is a GPT header, without reading the rest. A disk
/// whose block 1 says `EFI PART` has a partition table on it, which here
/// means it belongs to an operating system and is to be read, not written.
pub fn looks_like_gpt(block1: &[u8]) -> bool {
    block1.get(0..8) == Some(b"EFI PART")
}

/// Reads the primary table.
///
/// `read(lba, into)` fills `into` (a whole number of blocks) from block
/// `lba`. `blocks` is the size of the disk, which every field is checked
/// against. The header's CRC and the entry array's CRC are both checked:
/// a table that fails either is refused rather than half-believed. The
/// backup table at the end of the disk is not consulted - a disk whose
/// primary is damaged is reported as having none, which is the safe
/// direction for a reader that only wants to find a Windows volume.
pub fn read(
    block_size: u32,
    blocks: u64,
    read: &mut dyn FnMut(u64, &mut [u8]) -> bool,
) -> Result<Table, &'static str> {
    let bs = block_size as usize;
    if !(512..=4096).contains(&bs) || !bs.is_power_of_two() {
        return Err("block size the table can't be laid out in");
    }
    // At most 4,096.
    let mut h = alloc::vec![0u8; bs];
    if !read(1, &mut h) {
        return Err("could not read block 1");
    }
    if !looks_like_gpt(&h) {
        return Err("no GPT header");
    }
    let header_size = le32(&h, 12).ok_or("short header")? as usize;
    if !(92..=bs).contains(&header_size) {
        return Err("header size out of range");
    }
    let stored_crc = le32(&h, 16).ok_or("short header")?;
    let mut copy = h[..header_size].to_vec();
    copy[16..20].fill(0);
    if crc32(&copy) != stored_crc {
        return Err("header CRC does not match");
    }
    let my_lba = le64(&h, 24).ok_or("short header")?;
    let first_usable = le64(&h, 40).ok_or("short header")?;
    let last_usable = le64(&h, 48).ok_or("short header")?;
    let mut disk_guid = [0u8; 16];
    disk_guid.copy_from_slice(h.get(56..72).ok_or("short header")?);
    let entries_lba = le64(&h, 72).ok_or("short header")?;
    let count = le32(&h, 80).ok_or("short header")? as usize;
    let entry_size = le32(&h, 84).ok_or("short header")? as usize;
    let entries_crc = le32(&h, 88).ok_or("short header")?;
    if my_lba != 1 {
        return Err("header does not say it is at block 1");
    }
    if first_usable > last_usable || last_usable >= blocks {
        return Err("usable range outside the disk");
    }
    // 128 bytes is what every writer uses; the specification allows any
    // multiple of eight from 128 up. 1,024 entries is far past what any
    // tool makes (128 is usual) and keeps the read bounded.
    if entry_size < 128 || entry_size % 8 != 0 || entry_size > 1024 || count == 0 || count > 1024 {
        return Err("entry array shape out of range");
    }
    let array_bytes = count.checked_mul(entry_size).ok_or("entry array too large")?;
    let array_blocks = array_bytes.div_ceil(bs) as u64;
    if entries_lba < 2 || entries_lba.checked_add(array_blocks).is_none_or(|end| end > blocks) {
        return Err("entry array outside the disk");
    }
    // At most 1,024 entries of 1,024 bytes.
    let mut array = alloc::vec![0u8; array_blocks as usize * bs];
    if !read(entries_lba, &mut array) {
        return Err("could not read the entry array");
    }
    if crc32(&array[..array_bytes]) != entries_crc {
        return Err("entry array CRC does not match");
    }

    let mut partitions = Vec::new();
    for i in 0..count {
        let e = &array[i * entry_size..(i + 1) * entry_size];
        let mut type_guid = [0u8; 16];
        type_guid.copy_from_slice(&e[0..16]);
        if type_guid == [0u8; 16] {
            continue;
        }
        let mut unique = [0u8; 16];
        unique.copy_from_slice(&e[16..32]);
        let first = le64(e, 32).ok_or("short entry")?;
        let last = le64(e, 40).ok_or("short entry")?;
        let flags = le64(e, 48).ok_or("short entry")?;
        // An entry outside the usable range, or backwards, is skipped
        // rather than trusted: whatever it describes is not a place
        // anything should be read from as a volume.
        if first > last || first < first_usable || last > last_usable {
            continue;
        }
        let units: Vec<u16> = e[56..128]
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .take_while(|&u| u != 0)
            .collect();
        let name = String::from_utf16_lossy(&units);
        let role = if type_guid == BASIC_DATA {
            Role::BasicData
        } else if type_guid == EFI_SYSTEM {
            Role::EfiSystem
        } else if type_guid == MICROSOFT_RESERVED {
            Role::MicrosoftReserved
        } else if type_guid == WINDOWS_RECOVERY {
            Role::WindowsRecovery
        } else if type_guid == MUNINN {
            Role::Muninn
        } else {
            Role::Other
        };
        partitions.push(Partition { index: i as u32, type_guid, unique, first, last, flags, name, role });
    }
    Ok(Table { block_size, first_usable, last_usable, disk_guid, partitions })
}

/// What a table's header says, from either copy of it.
struct Header {
    /// Where this copy says it is, and where it says the other is.
    at: u64,
    other: u64,
    first_usable: u64,
    last_usable: u64,
    disk_guid: Guid,
    entries_at: u64,
    count: usize,
    entry_size: usize,
    entries_crc: u32,
}

/// Reads one copy of the header, at block `at`, and holds it to its own
/// checksum and to the disk's size.
fn header(bs: usize, blocks: u64, at: u64, read: &mut dyn FnMut(u64, &mut [u8]) -> bool)
    -> Result<Header, &'static str>
{
    // At most 4,096.
    let mut h = alloc::vec![0u8; bs];
    if !read(at, &mut h) {
        return Err("a copy of the table's header could not be read");
    }
    if !looks_like_gpt(&h) {
        return Err("a copy of the table's header is not one");
    }
    let header_size = le32(&h, 12).ok_or("short header")? as usize;
    if !(92..=bs).contains(&header_size) {
        return Err("header size out of range");
    }
    let stored_crc = le32(&h, 16).ok_or("short header")?;
    let mut copy = h[..header_size].to_vec();
    copy[16..20].fill(0);
    if crc32(&copy) != stored_crc {
        return Err("a header's checksum does not match");
    }
    let mut disk_guid = [0u8; 16];
    disk_guid.copy_from_slice(h.get(56..72).ok_or("short header")?);
    let head = Header {
        at: le64(&h, 24).ok_or("short header")?,
        other: le64(&h, 32).ok_or("short header")?,
        first_usable: le64(&h, 40).ok_or("short header")?,
        last_usable: le64(&h, 48).ok_or("short header")?,
        disk_guid,
        entries_at: le64(&h, 72).ok_or("short header")?,
        count: le32(&h, 80).ok_or("short header")? as usize,
        entry_size: le32(&h, 84).ok_or("short header")? as usize,
        entries_crc: le32(&h, 88).ok_or("short header")?,
    };
    if head.at != at {
        return Err("a header does not say it is where it is");
    }
    if head.first_usable > head.last_usable || head.last_usable >= blocks {
        return Err("usable range outside the disk");
    }
    if head.entry_size < 128 || head.entry_size % 8 != 0 || head.entry_size > 1024
        || head.count == 0 || head.count > 1024
    {
        return Err("entry array shape out of range");
    }
    Ok(head)
}

/// The entries a header points at, held to the checksum it gives for
/// them: the bytes of all of them.
fn entries(bs: usize, blocks: u64, head: &Header, read: &mut dyn FnMut(u64, &mut [u8]) -> bool)
    -> Result<Vec<u8>, &'static str>
{
    let bytes = head.count.checked_mul(head.entry_size).ok_or("entry array too large")?;
    let in_blocks = bytes.div_ceil(bs) as u64;
    if head.entries_at < 2 || head.entries_at.checked_add(in_blocks).is_none_or(|end| end > blocks) {
        return Err("entry array outside the disk");
    }
    // At most 1,024 entries of 1,024 bytes.
    let mut array = alloc::vec![0u8; in_blocks as usize * bs];
    if !read(head.entries_at, &mut array) {
        return Err("a copy of the entries could not be read");
    }
    array.truncate(bytes);
    if crc32(&array) != head.entries_crc {
        return Err("the entries' checksum does not match");
    }
    Ok(array)
}

/// The blocks of a disk that are Muninn's own.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Own {
    /// The first block, and the one after the last.
    pub first: u64,
    pub end: u64,
    /// Which partition it is: its place in the table and its own GUID.
    pub index: u32,
    pub unique: Guid,
}

/// The smallest a partition of Muninn's may be: less is a mistake in a
/// table, not somewhere to keep a system.
pub const OWN_LEAST_BLOCKS: u64 = (64 << 20) / 512;

/// Which blocks of a disk with a partition table are Muninn's to write.
///
/// `read(lba, into)` fills `into` from block `lba`; `blocks` is how many
/// the disk has. `Ok(None)` is a table that is whole and has no partition
/// of Muninn's type, which is every disk Muninn was not given part of.
/// An error is a table that could not be held to all of this, and leave
/// is not given on any such:
///
/// - blocks of 512 bytes, which is what is written to it in;
/// - the header in block 1 and the one in the last block both there, each
///   matching its own checksum, each saying where the other is, and
///   agreeing on the disk, the usable blocks and the entries' checksum;
/// - block 0 a protective record, and no other account of the disk in it;
/// - both copies of the entries matching that checksum, and lying outside
///   the usable blocks;
/// - no entry that runs backwards or lies outside the usable blocks, and
///   no two that share a block;
/// - exactly one entry of Muninn's type, at least `OWN_LEAST_BLOCKS` long.
///
/// The checksums are what stands between a table half written when the
/// power went and a range read out of the half that was.
pub fn own(block_size: u32, blocks: u64, read: &mut dyn FnMut(u64, &mut [u8]) -> bool)
    -> Result<Option<Own>, &'static str>
{
    if block_size != 512 {
        return Err("blocks are not 512 bytes");
    }
    let bs = block_size as usize;
    if blocks < 68 {
        return Err("too small a disk for a table");
    }
    // Block 0 says what a system that knows nothing of this table takes
    // the disk for. One entry of type EE from block 1 is "all of it is
    // spoken for"; anything else there is a second account of the disk,
    // and with two accounts neither is believed.
    let mut b0 = [0u8; 512];
    if !read(0, &mut b0) {
        return Err("block 0 could not be read");
    }
    let slot = |i: usize| &b0[446 + i * 16..462 + i * 16];
    let used = (0..4).filter(|&i| slot(i)[4] != 0).count();
    if b0[510..512] != [0x55, 0xAA] || used != 1 || slot(0)[4] != 0xEE || le32(slot(0), 8) != Some(1) {
        return Err("block 0 is not a protective record and nothing else");
    }
    let first = header(bs, blocks, 1, read)?;
    let second = header(bs, blocks, blocks - 1, read)?;
    if first.other != blocks - 1 || second.other != 1 {
        return Err("the two copies of the header do not point at each other");
    }
    if first.first_usable != second.first_usable || first.last_usable != second.last_usable
        || first.disk_guid != second.disk_guid || first.count != second.count
        || first.entry_size != second.entry_size || first.entries_crc != second.entries_crc
    {
        return Err("the two copies of the header do not say the same");
    }
    // The table itself lies outside the blocks it hands out: its first
    // copy before them and its second after. One that lay among them
    // could be written over by writing a partition it describes.
    let table_blocks = (first.count * first.entry_size).div_ceil(bs) as u64;
    if first.entries_at + table_blocks > first.first_usable
        || second.entries_at <= first.last_usable
        || second.entries_at + table_blocks > blocks - 1
    {
        return Err("the table lies among the blocks it hands out");
    }
    let array = entries(bs, blocks, &first, read)?;
    if entries(bs, blocks, &second, read)? != array {
        return Err("the two copies of the entries are not the same");
    }
    // Every entry that is not empty: (first block, last block, whose).
    let mut all: Vec<(u64, u64, u32, bool, Guid)> = Vec::new();
    for i in 0..first.count {
        let e = &array[i * first.entry_size..(i + 1) * first.entry_size];
        if e[0..16] == [0u8; 16] {
            continue;
        }
        let (from, to) = (le64(e, 32).ok_or("short entry")?, le64(e, 40).ok_or("short entry")?);
        if from > to || from < first.first_usable || to > first.last_usable {
            return Err("an entry runs backwards or lies outside the usable blocks");
        }
        let mut unique = [0u8; 16];
        unique.copy_from_slice(&e[16..32]);
        all.push((from, to, i as u32, e[0..16] == MUNINN, unique));
    }
    for (k, a) in all.iter().enumerate() {
        if all[k + 1..].iter().any(|b| a.0 <= b.1 && b.0 <= a.1) {
            return Err("two entries share a block");
        }
    }
    let mut ours = all.iter().filter(|e| e.3);
    let Some(&(from, to, index, _, unique)) = ours.next() else { return Ok(None) };
    if ours.next().is_some() {
        return Err("more than one partition of Muninn's type");
    }
    if to - from + 1 < OWN_LEAST_BLOCKS {
        return Err("the partition of Muninn's type is too small to be meant");
    }
    Ok(Some(Own { first: from, end: to + 1, index, unique }))
}

/// A GUID in the conventional text form, for the log.
pub fn guid_text(g: &Guid) -> String {
    use core::fmt::Write;
    let mut s = String::new();
    let a = u32::from_le_bytes([g[0], g[1], g[2], g[3]]);
    let b = u16::from_le_bytes([g[4], g[5]]);
    let c = u16::from_le_bytes([g[6], g[7]]);
    let _ = write!(s, "{:08X}-{:04X}-{:04X}-{:02X}{:02X}-", a, b, c, g[8], g[9]);
    for x in &g[10..16] {
        let _ = write!(s, "{:02X}", x);
    }
    s
}
