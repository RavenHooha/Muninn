//! FAT32.
//!
//! Chosen for being ugly and universal. Every machine can already read
//! it, which means a disk written here can be read by the laptop it came
//! from — and that is the point of having storage at all right now: the
//! kernel's own results stop living on a photographed screen.
//!
//! The layout is three regions. A boot sector describing the geometry,
//! then the file allocation table itself — an array of 32-bit entries,
//! one per cluster, each holding the number of the next cluster in the
//! file, so a file is a linked list walked through a side table. Then
//! the data region, where directories are just files whose contents are
//! 32-byte records.
//!
//! Names are VFAT's: every file has an 8.3 short name in its record,
//! and any name that is not already an upper-case 8.3 name is stored as
//! well, in UTF-16, in a run of extra records placed immediately before
//! the short one (see "names" below). Lookups are case-insensitive and
//! case-preserving, as on Windows. Facts here come from Microsoft's FAT
//! specification (fatgen103); where Windows does something the
//! specification leaves open, that is said where it happens.

use alloc::collections::BTreeSet;
use alloc::string::String;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, AtomicU32, Ordering};

pub const END: u32 = 0x0FFF_FFF8;

/// The attribute byte that marks a long-name record: read-only, hidden,
/// system and volume label all at once, a combination no real file has,
/// which is why old readers skipped these records rather than showing
/// them.
const LONG: u8 = 0x0F;

/// A directory may hold 65 536 records and no more (fatgen103: the
/// limit is what keeps a record's index within sixteen bits). It is the
/// natural bound on how long a directory's chain can honestly be.
const MOST_RECORDS: usize = 65_536;

/// The longest name, in UTF-16 units. Twenty records of thirteen units
/// each is 260, but the specification stops at 255.
pub const NAME_UNITS: usize = 255;

/// Where a long-name record keeps its thirteen UTF-16 units: five, six,
/// then two, split around the fields that sit where a short record's
/// attribute byte and first cluster are.
const PIECES: [usize; 13] = [1, 3, 5, 7, 9, 14, 16, 18, 20, 22, 24, 28, 30];

/// Whatever can hand us 512-byte sectors.
///
/// Taken as `&mut (impl Blocks + ?Sized)` everywhere below, so that a
/// `&mut dyn Blocks` works as well as a concrete device. The VFS needs
/// that: it holds two kinds of disk and cannot name both in one type
/// without erasing one of them.
pub trait Blocks {
    fn read(&mut self, lba: u64, into: &mut [u8]) -> bool;
    fn write(&mut self, lba: u64, from: &[u8]) -> bool;
    fn block_size(&self) -> u32;

    /// Consecutive blocks into one buffer. A block at a time unless the
    /// device can do better - a USB stick does sixty-four kilobytes a
    /// command, which is the difference between seconds and a minute for
    /// the GPU's firmware.
    fn read_many(&mut self, lba: u64, into: &mut [u8]) -> bool {
        let bs = self.block_size().max(512) as usize;
        for (i, chunk) in into.chunks_mut(bs).enumerate() {
            if !self.read(lba + i as u64, chunk) {
                return false;
            }
        }
        true
    }

    /// Consecutive blocks from one buffer. A block at a time unless the
    /// device can do better.
    fn write_many(&mut self, lba: u64, from: &[u8]) -> bool {
        let bs = self.block_size().max(512) as usize;
        for (i, chunk) in from.chunks(bs).enumerate() {
            if !self.write(lba + i as u64, chunk) {
                return false;
            }
        }
        true
    }

    /// `read_many` for what is in a file, and not where files are: for a
    /// disk that keeps in memory what it has read and has to choose what to
    /// let go of (`pages.rs`).
    fn read_data(&mut self, lba: u64, into: &mut [u8]) -> bool {
        self.read_many(lba, into)
    }

    /// The same for what is in a file, and not where files are: for a disk
    /// that has to know which is which (`journal.rs`).
    fn write_data(&mut self, lba: u64, from: &[u8]) -> bool {
        self.write_many(lba, from)
    }

    /// Makes everything written so far survive a power cut. A device
    /// with no cache to lose, or no way to be told, has nothing to do.
    fn flush(&mut self) -> bool {
        true
    }

    /// What was written to these blocks is a file that is about to be
    /// given a name: another's place, or a new name for itself. A disk
    /// that writes later (`pages.rs`) puts them on the medium ahead of
    /// anything that says where files are, so that a power cut leaves the
    /// name with the file whole behind it, or does not leave the name.
    fn ahead(&mut self, _lba: u64, _count: u64) {}

    /// These blocks were a file's and are nobody's now. A disk that writes
    /// later need not write what it still owed them. And it keeps them
    /// from the next file (`held_back`) until it has written that they
    /// are free: a power cut before that brings the old file back, and it
    /// must find its own bytes there, not the next one's.
    fn let_go(&mut self, _lba: u64, _count: u64) {}

    /// The blocks that were let go of and are not to be given out yet, as
    /// runs: the first and how many.
    fn held_back(&mut self) -> Vec<(u64, u64)> {
        Vec::new()
    }
}

/// Whether a cluster is in one of these runs: from which to before which,
/// in order, none touching the next.
fn among(runs: &[(u32, u32)], c: u32) -> bool {
    let i = runs.partition_point(|r| r.0 <= c);
    i > 0 && c < runs[i - 1].1
}

pub struct Fat {
    /// The volume's first sector on the disk. Zero for a bare volume,
    /// and whatever the partition table said otherwise. (Everything
    /// below is already offset by it; kept for anything that wants to
    /// say where the volume is.)
    #[allow(dead_code)]
    pub base: u64,
    pub bytes_per_sector: u32,
    pub sectors_per_cluster: u32,
    /// Where the first copy of the table starts.
    pub fat_start: u64,
    pub fat_sectors: u32,
    pub data_start: u64,
    pub root_cluster: u32,
    pub label: String,
    /// How many data clusters the volume has. Valid cluster numbers run
    /// from 2 to `clusters + 1`, and nothing outside that range is ever
    /// read, written, followed or handed out.
    ///
    /// Without it the driver trusted the size of the table instead, and
    /// the table is routinely bigger than the data region - it is sized
    /// before the region is known, and rounded up to whole sectors. The
    /// entries past the last real cluster read as free, so a nearly full
    /// volume would have allocated clusters that do not exist and
    /// written file data past the end of the partition.
    pub clusters: u32,
    /// How many copies of the table there are. Two nearly always, but
    /// the boot sector says, and one copy is legal.
    copies: u32,
    /// Whether every copy is kept up to date (the usual case), or only
    /// `active` (bit 7 of the extended flags; fatgen103).
    mirrored: bool,
    active: u32,
    /// The FSInfo sector, if the volume has a valid one: a free-cluster
    /// count and a hint about where to look for the next free one.
    fsinfo: Option<u64>,
    /// The free count, kept up to date as clusters are claimed and let
    /// go, or `u32::MAX` for "unknown", which is what the specification
    /// says that value means. It used to be left alone, so every file
    /// written here made the count wrong, and Windows - which shows free
    /// space from this number without checking it - showed a free space
    /// that drifted further from the truth with every boot.
    free: AtomicU32,
    /// Where the last cluster was claimed; the next search starts there.
    hint: AtomicU32,
    /// Whether `free` or `hint` changed since FSInfo was last written.
    fsinfo_stale: AtomicBool,
}

/// How a new volume of `sectors` 512-byte sectors is laid out.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Layout {
    pub sectors: u32,
    pub sectors_per_cluster: u32,
    pub fat_sectors: u32,
    pub clusters: u32,
}

/// Sectors before the first table on a volume made here, as on one
/// Windows makes: the boot sector, FSInfo at 1, their copies at 6 and 7.
const RESERVED: u32 = 32;

impl Layout {
    /// The layout for a volume of that many sectors, or None for one too
    /// small to be FAT32 at all.
    ///
    /// Cluster sizes are the ones Microsoft's own table gives for FAT32
    /// (fatgen103, "FAT Volume Initialization"): a sector up to 260 MiB,
    /// 4 KiB to 8 GiB, 8 KiB to 16 GiB, 16 KiB to 32 GiB and 32 KiB
    /// above. A volume counts as FAT32 to everybody else by having 65,525
    /// clusters or more, and is refused here with fewer. One of more
    /// sectors than 32 bits count is made as large as they do: 2 TiB.
    pub fn of(sectors: u64) -> Option<Layout> {
        let sectors = sectors.min(u32::MAX as u64) as u32;
        let mib = |n: u32| n * 2048;
        let spc = match sectors {
            s if s < mib(260) => 1,
            s if s < mib(8 * 1024) => 8,
            s if s < mib(16 * 1024) => 16,
            s if s < mib(32 * 1024) => 32,
            _ => 64,
        };
        if sectors <= RESERVED {
            return None;
        }
        // A table entry for every cluster there could be if the tables
        // took no room, and the two that stand for none: a sector or two
        // more than is needed, and never one too few.
        let fat_sectors = ((sectors - RESERVED) / spc + 2).div_ceil(128);
        let clusters = sectors.checked_sub(RESERVED + 2 * fat_sectors)? / spc;
        (65_525..=0x0FFF_FFF5).contains(&clusters).then_some(Layout { sectors, sectors_per_cluster: spc, fat_sectors, clusters })
    }
}

/// Makes an empty FAT32 volume of `sectors` sectors from block 0 of
/// `dev`, which is a partition or a disk of Muninn's own and nothing
/// else: whatever was there is gone. Laid out as Windows lays one out,
/// so that anything able to read FAT32 reads it.
///
/// `hidden` is what the boot sector says comes before the volume on its
/// disk, which is where its partition starts; `serial` is the volume's
/// number.
///
/// The boot sector goes last. Cut off before it, the volume is not one
/// - its first sector was emptied before anything else - and is made
/// again; there is no moment at which a half-made one would mount.
pub fn format(dev: &mut (impl Blocks + ?Sized), sectors: u64, hidden: u32, label: &str, serial: u32) -> Option<Layout> {
    let l = Layout::of(sectors)?;
    if dev.block_size() != 512 {
        return None;
    }
    let zero = [0u8; 512];
    if !dev.write(0, &zero) || !dev.flush() {
        return None;
    }
    // Everything before the data, and the root's cluster, as zeroes: the
    // tables' free entries are zeroes and so is an empty directory. A
    // megabyte at a time - the tables of a large volume are tens of them.
    let meta = RESERVED as u64 + 2 * l.fat_sectors as u64;
    let upto = meta + l.sectors_per_cluster as u64;
    // At most a megabyte.
    let zeroes = alloc::vec![0u8; 1 << 20];
    let mut at = 1u64;
    while at < upto {
        let n = ((upto - at) as usize * 512).min(zeroes.len());
        if !dev.write_many(at, &zeroes[..n]) {
            return None;
        }
        at += (n / 512) as u64;
    }
    let mut name = [b' '; 11];
    for (to, from) in name.iter_mut().zip(label.bytes()) {
        *to = from.to_ascii_uppercase();
    }
    // The first two entries stand for no cluster, and the root's is the
    // end of its own chain.
    let mut first = [0u8; 512];
    first[0..4].copy_from_slice(&0x0FFF_FFF8u32.to_le_bytes());
    first[4..8].copy_from_slice(&0x0FFF_FFFFu32.to_le_bytes());
    first[8..12].copy_from_slice(&0x0FFF_FFFFu32.to_le_bytes());
    for copy in 0..2u64 {
        if !dev.write(RESERVED as u64 + copy * l.fat_sectors as u64, &first) {
            return None;
        }
    }
    // The label again, as a record in the root, where Windows and
    // fsck.fat both look for it.
    let mut root = [0u8; 512];
    root[..11].copy_from_slice(&name);
    root[11] = 0x08;
    if !dev.write(meta, &root) {
        return None;
    }
    let mut fsi = [0u8; 512];
    fsi[0..4].copy_from_slice(&0x4161_5252u32.to_le_bytes());
    fsi[484..488].copy_from_slice(&0x6141_7272u32.to_le_bytes());
    fsi[488..492].copy_from_slice(&(l.clusters - 1).to_le_bytes());
    fsi[492..496].copy_from_slice(&3u32.to_le_bytes());
    fsi[508..512].copy_from_slice(&0xAA55_0000u32.to_le_bytes());
    let mut bs = [0u8; 512];
    bs[0..3].copy_from_slice(&[0xEB, 0x58, 0x90]);
    bs[3..11].copy_from_slice(b"MUNINN  ");
    bs[11..13].copy_from_slice(&512u16.to_le_bytes());
    bs[13] = l.sectors_per_cluster as u8;
    bs[14..16].copy_from_slice(&(RESERVED as u16).to_le_bytes());
    bs[16] = 2;
    bs[21] = 0xF8;
    bs[24..26].copy_from_slice(&63u16.to_le_bytes());
    bs[26..28].copy_from_slice(&255u16.to_le_bytes());
    bs[28..32].copy_from_slice(&hidden.to_le_bytes());
    bs[32..36].copy_from_slice(&l.sectors.to_le_bytes());
    bs[36..40].copy_from_slice(&l.fat_sectors.to_le_bytes());
    bs[44..48].copy_from_slice(&2u32.to_le_bytes());
    bs[48..50].copy_from_slice(&1u16.to_le_bytes());
    bs[50..52].copy_from_slice(&6u16.to_le_bytes());
    bs[64] = 0x80;
    bs[66] = 0x29;
    bs[67..71].copy_from_slice(&serial.to_le_bytes());
    bs[71..82].copy_from_slice(&name);
    bs[82..90].copy_from_slice(b"FAT32   ");
    bs[510] = 0x55;
    bs[511] = 0xAA;
    let made = dev.write(7, &fsi) && dev.write(6, &bs) && dev.write(1, &fsi) && dev.flush()
        && dev.write(0, &bs) && dev.flush();
    made.then_some(l)
}

fn le16(b: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([b[at], b[at + 1]])
}
fn le32(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]])
}

impl Fat {
    /// Reads the boot sector and works out where everything is.
    /// Mount the volume starting at `base`.
    ///
    /// The checks here are deliberately paranoid. The old version looked
    /// only for 0xAA55 at the end of the sector, which every bootable
    /// sector ever written also has - including the protective MBR on a
    /// GPT disk. A mount that succeeds on a disk holding someone else's
    /// partition table computes plausible-looking addresses inside their
    /// data, and the first write goes straight into it. A filesystem
    /// driver that is merely probably right about what it mounted is a
    /// disk eraser with extra steps.
    pub fn mount_at(dev: &mut (impl Blocks + ?Sized), base: u64) -> Option<Fat> {
        let mut b = [0u8; 512];
        if !dev.read(base, &mut b) {
            return None;
        }
        if le16(&b, 510) != 0xAA55 {
            return None;
        }
        // A boot sector begins with a jump over the parameter block -
        // a short jump and a nop, or a near jump. An MBR begins with
        // whatever the bootloader author felt like.
        if !(b[0] == 0xEB && b[2] == 0x90) && b[0] != 0xE9 {
            return None;
        }
        // Media descriptor: 0xF8 for a fixed disk, 0xF0 for removable.
        if b[21] < 0xF0 {
            return None;
        }
        // And FAT32 says so about itself, in ASCII, at offset 82.
        if &b[82..87] != b"FAT32" {
            return None;
        }
        let bytes_per_sector = le16(&b, 11) as u32;
        let sectors_per_cluster = b[13] as u32;
        let reserved = le16(&b, 14) as u64;
        let copies = b[16] as u32;
        // A FAT32 volume has zero here and keeps the real count in the
        // 32-bit field; a non-zero value means this is FAT12 or FAT16.
        if le16(&b, 17) != 0 || bytes_per_sector == 0 || sectors_per_cluster == 0 {
            return None;
        }
        // Every buffer below is one 512-byte sector, and the table is
        // indexed as 128 entries a sector. A volume with 4 KiB sectors
        // would have been mounted and then indexed past the end of those
        // buffers - a panic on the first cluster number above 127 - so it
        // is refused here instead, where refusing costs nothing.
        if bytes_per_sector != 512 || !sectors_per_cluster.is_power_of_two() || copies == 0 {
            return None;
        }
        let fat_sectors = le32(&b, 36);
        let root_cluster = le32(&b, 44);
        let label = String::from_utf8_lossy(&b[71..82]).trim().into();
        if fat_sectors == 0 || root_cluster < 2 {
            return None;
        }

        // The size of the volume, and from it the number of clusters
        // that really exist. The 16-bit field is used when it is not
        // zero, which on FAT32 it always is - but the specification says
        // to look, so this looks.
        let total = match le16(&b, 19) {
            0 => le32(&b, 32) as u64,
            n => n as u64,
        };
        let meta = reserved + copies as u64 * fat_sectors as u64;
        if total <= meta {
            return None;
        }
        let by_size = (total - meta) / sectors_per_cluster as u64;
        let by_table = (fat_sectors as u64 * (bytes_per_sector as u64 / 4)).saturating_sub(2);
        // 0x0FFFFFF6 is the highest number a cluster can have; 0x0FFFFFF7
        // means a bad cluster and everything above it, the end of a chain.
        let clusters = by_size.min(by_table).min(0x0FFF_FFF5) as u32;
        if root_cluster >= clusters + 2 {
            return None;
        }

        // Bit 7 of the extended flags turns mirroring off, and then the
        // low four bits say which copy is the live one.
        let flags = le16(&b, 40);
        let mirrored = flags & 0x80 == 0;
        let active = if mirrored { 0 } else { (flags & 0x0F) as u32 };
        if active >= copies {
            return None;
        }

        // FSInfo is wherever the boot sector says, which is sector one
        // on every volume Windows has made - so the old code read sector
        // one and never noticed it was assuming.
        let mut fsinfo = None;
        let mut free = u32::MAX;
        let mut hint = 2;
        let at = le16(&b, 48) as u64;
        if at != 0 && at != 0xFFFF && at < reserved {
            let mut s = [0u8; 512];
            if dev.read(base + at, &mut s)
                && le32(&s, 0) == 0x4161_5252
                && le32(&s, 484) == 0x6141_7272
            {
                fsinfo = Some(base + at);
                free = le32(&s, 488);
                if free != u32::MAX && free > clusters {
                    free = u32::MAX;
                }
                let h = le32(&s, 492);
                if h >= 2 && h < clusters + 2 {
                    hint = h;
                }
            }
        }

        Some(Fat {
            base,
            bytes_per_sector,
            sectors_per_cluster,
            fat_start: base + reserved,
            fat_sectors,
            data_start: base + meta,
            root_cluster,
            label,
            clusters,
            copies,
            mirrored,
            active,
            fsinfo,
            free: AtomicU32::new(free),
            hint: AtomicU32::new(hint),
            fsinfo_stale: AtomicBool::new(false),
        })
    }

    /// Find a FAT32 volume on a disk, partitioned or not.
    ///
    /// A bare volume starts at sector zero. A real USB stick does not -
    /// it has a partition table there, and the filesystem begins
    /// wherever that table says. Both are tried, the whole volume first,
    /// because the strict checks above make a wrong guess fail rather
    /// than mount something else.
    pub fn mount(dev: &mut (impl Blocks + ?Sized)) -> Option<Fat> {
        if let Some(f) = Fat::mount_at(dev, 0) {
            return Some(f);
        }
        let mut b = [0u8; 512];
        if !dev.read(0, &mut b) || le16(&b, 510) != 0xAA55 {
            return None;
        }
        // Four sixteen-byte entries at 0x1BE. Byte 4 is the type and
        // bytes 8..12 are the first sector. Type 0x0B and 0x0C are
        // FAT32; 0xEF is an EFI system partition, which is also FAT.
        for i in 0..4 {
            let e = 0x1BE + i * 16;
            let kind = b[e + 4];
            if !matches!(kind, 0x0B | 0x0C | 0xEF) {
                continue;
            }
            let start = le32(&b, e + 8) as u64;
            if start == 0 {
                continue;
            }
            if let Some(f) = Fat::mount_at(dev, start) {
                return Some(f);
            }
        }
        None
    }

    /// The block after the volume's last: where its data region ends,
    /// counted from the start of the device.
    pub fn end(&self) -> u64 {
        self.data_start + self.clusters as u64 * self.sectors_per_cluster as u64
    }

    /// How many clusters are free, if the volume's count is known.
    pub fn free_clusters(&self) -> Option<u32> {
        let f = self.free.load(Ordering::Relaxed);
        (f != u32::MAX).then_some(f)
    }

    pub fn cluster_bytes(&self) -> usize {
        (self.bytes_per_sector * self.sectors_per_cluster) as usize
    }

    /// Whether a number names a cluster this volume has.
    fn valid(&self, cluster: u32) -> bool {
        cluster >= 2 && cluster < self.clusters + 2
    }

    /// The copy of the table that is read.
    fn table(&self) -> u64 {
        self.fat_start + self.active as u64 * self.fat_sectors as u64
    }

    pub fn cluster_lba(&self, cluster: u32) -> u64 {
        // Clusters are numbered from two; the first two entries of the
        // table are reserved and describe the media rather than data.
        self.data_start + (cluster as u64 - 2) * self.sectors_per_cluster as u64
    }

    /// The next cluster of a file, or None at the end of the chain.
    ///
    /// Also None for a link to a cluster the volume does not have. A
    /// corrupt table can say anything, and following it off the end of
    /// the data region reads somebody else's partition as a directory.
    pub fn next(&self, dev: &mut (impl Blocks + ?Sized), cluster: u32) -> Option<u32> {
        if !self.valid(cluster) {
            return None;
        }
        let per_sector = self.bytes_per_sector / 4;
        let sector = self.table() + (cluster / per_sector) as u64;
        let mut b = [0u8; 512];
        if !dev.read(sector, &mut b) {
            return None;
        }
        // The top four bits belong to the filesystem, not the chain.
        let v = le32(&b, ((cluster % per_sector) * 4) as usize) & 0x0FFF_FFFF;
        self.valid(v).then_some(v)
    }

    pub fn read_cluster(&self, dev: &mut (impl Blocks + ?Sized), cluster: u32, into: &mut [u8]) -> bool {
        if !self.valid(cluster) {
            return false;
        }
        let lba = self.cluster_lba(cluster);
        let per = self.bytes_per_sector as usize;
        let whole = (self.sectors_per_cluster as usize * per).min(into.len() / per * per);
        dev.read_many(lba, &mut into[..whole])
    }
}

#[derive(Clone)]
pub struct Entry {
    /// The name to show and to match: the long name if the record has
    /// one, otherwise the short one.
    pub name: String,
    /// The 8.3 alias, as `NAME~1.TXT`. The same as `name` for a file
    /// that has no long name, apart from case. Empty for the root.
    pub short: String,
    pub cluster: u32,
    pub size: u32,
    pub directory: bool,
    /// When it was made, last written and last looked at (the day only),
    /// as Windows counts time - 100 ns since 1601 - or zero where the
    /// record does not say.
    pub created: u64,
    pub modified: u64,
    pub accessed: u64,
}

// ---- names -----------------------------------------------------------
//
// A long name is stored in pieces of thirteen UTF-16 units, one piece
// to a 32-byte record, the records placed immediately before the short
// record they belong to and in reverse: the piece holding the end of
// the name comes first, and its sequence number carries 0x40 to say it
// is the last. Each piece also carries a checksum of the short name, so
// that a reader which does not know about long names - and renames or
// deletes the short record without touching the others - leaves pieces
// that no longer match anything, rather than pieces that quietly attach
// themselves to whichever file lands in that slot next.
//
// A name shorter than a whole number of pieces ends with one 0x0000 and
// is padded with 0xFFFF.

/// The checksum a long name's pieces carry, over the eleven bytes of the
/// short name exactly as they sit in the record (fatgen103).
fn checksum(short: &[u8; 11]) -> u8 {
    let mut sum = 0u8;
    for &b in short {
        sum = ((sum & 1) << 7).wrapping_add(sum >> 1).wrapping_add(b);
    }
    sum
}

/// One character, upper-cased the way Windows compares FAT names.
///
/// Windows folds with a fixed table; this has the parts of it that
/// matter for names typed in Western European languages: ASCII, the
/// Latin-1 supplement (with `ÿ` to `Ÿ`, and not `ß` or `µ`, which Windows
/// leaves alone too), and Latin Extended-A, except the dotless `ı`,
/// whose Windows mapping is not reproduced here. Anything else - Greek,
/// Cyrillic, and the rest - is compared exactly, so two names that
/// differ only in the case of such letters are two names here and one
/// on Windows. That is the known limit, and the one place to widen it.
pub fn upcase(c: char) -> char {
    let u = c as u32;
    let up = match u {
        0x61..=0x7A => u - 0x20,
        0xE0..=0xFE if u != 0xF7 => u - 0x20,
        0xFF => 0x178,
        0x100..=0x137 | 0x14A..=0x177 if u & 1 == 1 && u != 0x131 => u - 1,
        0x139..=0x148 | 0x179..=0x17E if u & 1 == 0 => u - 1,
        _ => u,
    };
    char::from_u32(up).unwrap_or(c)
}

/// Whether two names are the same name on FAT: case-insensitively, by
/// `upcase`.
pub fn same_name(a: &str, b: &str) -> bool {
    let mut x = a.chars().map(upcase);
    let mut y = b.chars().map(upcase);
    loop {
        match (x.next(), y.next()) {
            (None, None) => return true,
            (Some(p), Some(q)) if p == q => {}
            _ => return false,
        }
    }
}

/// Code page 437's upper half, which is what a short name's bytes above
/// 0x7F mean on a volume written by an English-language Windows. Only
/// ever read: names written here never put such bytes in a short name.
const CP437_HIGH: &str = "ÇüéâäàåçêëèïîìÄÅÉæÆôöòûùÿÖÜ¢£¥₧ƒáíóúñÑªº¿⌐¬½¼¡«»\
░▒▓│┤╡╢╖╕╣║╗╝╜╛┐└┴┬├─┼╞╟╚╔╩╦╠═╬╧╨╤╥╙╘╒╓╫╪┘┌█▄▌▐▀\
αßΓπΣσµτΦΘΩδ∞φε∩≡±≥≤⌠⌡÷≈°∙·√ⁿ²■\u{A0}";

/// A short name as text: `NAME.EXT`, trailing spaces gone.
///
/// `nt` is the byte Windows NT keeps at offset 12, which records a name
/// written in lower case without a long name: bit 3 for the base, bit 4
/// for the extension. Zero means show it as stored.
fn short_text(raw: &[u8; 11], nt: u8) -> String {
    fn part(out: &mut String, bytes: &[u8], lower: bool, first: bool) {
        let n = bytes.iter().rposition(|&b| b != b' ').map_or(0, |p| p + 1);
        for (i, &b) in bytes[..n].iter().enumerate() {
            // A name really beginning with 0xE5 is stored as 0x05, since
            // 0xE5 there means the record is deleted.
            let b = if first && i == 0 && b == 0x05 { 0xE5 } else { b };
            let c = if b < 0x80 {
                let c = b as char;
                if lower { c.to_ascii_lowercase() } else { c }
            } else {
                CP437_HIGH.chars().nth(b as usize - 0x80).unwrap_or('?')
            };
            out.push(c);
        }
    }
    let mut out = String::new();
    part(&mut out, &raw[..8], nt & 0x08 != 0, true);
    if raw[8..11].iter().any(|&b| b != b' ') {
        out.push('.');
        part(&mut out, &raw[8..11], nt & 0x10 != 0, false);
    }
    out
}

/// Whether a byte may appear in a stored short name. Upper case only:
/// a lower-case letter in a short record is a corrupt record.
fn short_char(b: u8) -> bool {
    b > 0x20 && b < 0x7F && !b.is_ascii_lowercase()
        && !b"\"*+,./:;<=>?[\\]|".contains(&b)
}

/// The record bytes for a name that already is an 8.3 name, ignoring
/// case: one to eight characters, then optionally a dot and one to
/// three more, every one of them allowed in a short name.
fn as_short_any_case(name: &str) -> Option<[u8; 11]> {
    if !name.is_ascii() {
        return None;
    }
    let (b, e) = match name.split_once('.') {
        Some((b, e)) => (b, Some(e)),
        None => (name, None),
    };
    if b.is_empty() || b.len() > 8 {
        return None;
    }
    if let Some(e) = e {
        if e.is_empty() || e.len() > 3 {
            return None;
        }
    }
    // Checked on the name itself, not on the padded record: a space is
    // padding there, and inside a name it is a reason for a long name.
    let ok = |s: &str| s.bytes().all(|c| short_char(c.to_ascii_uppercase()));
    if !ok(b) || !ok(e.unwrap_or("")) {
        return None;
    }
    let mut out = [b' '; 11];
    for (i, c) in b.bytes().enumerate() {
        out[i] = c.to_ascii_uppercase();
    }
    for (i, c) in e.unwrap_or("").bytes().enumerate() {
        out[8 + i] = c.to_ascii_uppercase();
    }
    Some(out)
}

/// The record bytes for a name that needs no long name at all: an 8.3
/// name, already in upper case.
///
/// Windows NT would also store an all-lower-case 8.3 name this way,
/// with the case recorded in byte 12. That byte means nothing to Windows
/// 95, DOS or a camera, which show such a file in capitals; a long name
/// costs one record and is read the same way by all of them, so a name
/// with any lower case in it gets one. This reads byte 12 when someone
/// else wrote it, and never sets it.
fn as_short(name: &str) -> Option<[u8; 11]> {
    if name.bytes().any(|b| b.is_ascii_lowercase()) {
        return None;
    }
    as_short_any_case(name)
}

/// Why a name cannot be created. Windows' rules, which are stricter
/// than FAT's own in two places (reserved device names and trailing
/// dots or spaces); both are refused because a file Windows cannot
/// open, on a disk whose whole purpose is that Windows can read it, is
/// a file nobody can delete on the other machine.
fn creatable(name: &str) -> Option<Vec<u16>> {
    if name.is_empty() || name == "." || name == ".." {
        return None;
    }
    if name.ends_with(['.', ' ']) {
        return None;
    }
    if name.chars().any(|c| (c as u32) < 0x20 || "\"*/:<>?\\|".contains(c)) {
        return None;
    }
    if reserved_device(name) {
        return None;
    }
    let units: Vec<u16> = name.encode_utf16().collect();
    if units.len() > NAME_UNITS {
        return None;
    }
    Some(units)
}

/// `CON`, `PRN`, `AUX`, `NUL`, `COM0`-`COM9`, `LPT0`-`LPT9` and the
/// superscript-digit forms, with or without an extension: Windows opens
/// a device for any of these, wherever they are, so a file of that name
/// is a file it can never open.
fn reserved_device(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or("").trim_end_matches(' ');
    let up: String = stem.chars().map(upcase).collect();
    if matches!(up.as_str(), "CON" | "PRN" | "AUX" | "NUL") {
        return true;
    }
    let mut cs = up.chars();
    let head: String = cs.by_ref().take(3).collect();
    let digit = cs.next();
    if (head == "COM" || head == "LPT") && cs.next().is_none() {
        if let Some(d) = digit {
            return d.is_ascii_digit() || matches!(d, '\u{B9}' | '\u{B2}' | '\u{B3}');
        }
    }
    false
}

/// The basis of a short name for a long one, by fatgen103's steps:
/// upper case; anything outside this driver's OEM set (ASCII) becomes
/// `_`; spaces go, leading dots go; up to eight characters before the
/// first dot; up to three after the last. Characters a short name may
/// not hold (`+ , ; = [ ]`) become `_` as well. The flag says whether
/// anything was lost in the conversion, which forces a numeric tail.
fn basis(name: &str) -> ([u8; 11], bool) {
    let mut lossy = false;
    let mut chars: Vec<u8> = Vec::new();
    for c in name.chars() {
        let u = upcase(c);
        if (u as u32) < 0x80 {
            chars.push(u as u8);
        } else {
            chars.push(b'_');
            lossy = true;
        }
    }
    chars.retain(|&b| b != b' ');
    let lead = chars.iter().take_while(|&&b| b == b'.').count();
    chars.drain(..lead);
    for b in chars.iter_mut() {
        if *b != b'.' && !short_char(*b) {
            *b = b'_';
            lossy = true;
        }
    }
    let mut out = [b' '; 11];
    let mut n = 0;
    while n < chars.len() && chars[n] != b'.' && n < 8 {
        out[n] = chars[n];
        n += 1;
    }
    if n == 0 {
        // Nothing usable before the first dot. Validation leaves a name
        // something that is neither a space nor a dot, so this cannot
        // happen through `creatable`; it is here so that the record can
        // never begin with a space, which would read as no name at all.
        out[0] = b'_';
        lossy = true;
    }
    if let Some(p) = chars.iter().rposition(|&b| b == b'.') {
        for (k, &b) in chars[p + 1..].iter().take(3).enumerate() {
            out[8 + k] = b;
        }
    }
    (out, lossy)
}

/// The short name a new long name gets in a directory, given a test for
/// which short names are already taken there.
///
/// The basis on its own when the long name was an 8.3 name in all but
/// case and nothing holds that short name yet; otherwise the basis with
/// `~1`, `~2`... cut into the end of its first part, the lowest number
/// that is free. The specification allows tails up to `~999999`. Windows
/// NT switches to a hashed form after `~4`; that is an implementation
/// choice of theirs, not part of the format, and plain numbering is what
/// the specification describes.
fn alias(name: &str, taken: impl Fn(&[u8; 11]) -> bool) -> Option<[u8; 11]> {
    let (b, lossy) = basis(name);
    if !lossy && as_short_any_case(name).is_some() && !taken(&b) {
        return Some(b);
    }
    let len = b[..8].iter().position(|&c| c == b' ').unwrap_or(8);
    for n in 1..=999_999u32 {
        let tail = alloc::format!("~{}", n);
        let keep = len.min(8 - tail.len());
        let mut s = b;
        s[keep..8].fill(b' ');
        s[keep..keep + tail.len()].copy_from_slice(tail.as_bytes());
        if !taken(&s) {
            return Some(s);
        }
    }
    None
}

/// The records a name needs, in the order they go on the disk: the
/// long-name pieces, last piece first, then the short record. `body` is
/// bytes 11 to 31 of the short record - attribute, times, cluster, size
/// - which this does not interpret.
fn records_for(units: &[u16], short: &[u8; 11], long: bool, body: &[u8; 21]) -> Vec<[u8; 32]> {
    let mut out = Vec::new();
    if long {
        let sum = checksum(short);
        let n = units.len().div_ceil(13);
        for k in (0..n).rev() {
            let mut r = [0u8; 32];
            r[0] = (k + 1) as u8 | if k + 1 == n { 0x40 } else { 0 };
            r[11] = LONG;
            r[13] = sum;
            for (j, &off) in PIECES.iter().enumerate() {
                let i = k * 13 + j;
                let u = match i.cmp(&units.len()) {
                    core::cmp::Ordering::Less => units[i],
                    core::cmp::Ordering::Equal => 0x0000,
                    core::cmp::Ordering::Greater => 0xFFFF,
                };
                r[off..off + 2].copy_from_slice(&u.to_le_bytes());
            }
            out.push(r);
        }
    }
    let mut r = [0u8; 32];
    r[..11].copy_from_slice(short);
    r[11..].copy_from_slice(body);
    // The case byte describes a name stored without a long one; with
    // one, it is meaningless and is left clear.
    r[12] = 0;
    out.push(r);
    out
}

/// Bytes 11..32 of a short record: attribute, cluster split across its
/// two halves, size; every time field zero.
// ---- when ------------------------------------------------------------
//
// A record says when its file was made, when it was last written and the
// day it was last looked at: a date as years from 1980, month and day in
// sixteen bits, a time as hours, minutes and seconds by twos in sixteen
// more, and for the making a byte of hundredths to make up the odd
// second. No zone: the time is the one on the wall of whoever wrote it.
// Muninn's wall is UTC until it has a zone of its own to be set to.
//
// Everything Muninn wrote said 1980-00-00 0:00, which is no date at all:
// the fields were left zero. On a stick that did not matter much. With
// the system on a disk of its own, programs keep what they know by when
// a file last changed.

/// The time new and changed records are stamped with, as Windows counts
/// it (100 ns since 1601, UTC), or zero for none: the driver has no clock
/// of its own, and whoever changes a volume says when it is (`set_now`).
static NOW: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);

/// Says what time it is, for the records written from here on.
pub fn set_now(filetime: u64) {
    NOW.store(filetime, Ordering::Relaxed);
}

const SECOND: u64 = 10_000_000;
/// From 1601 to 1970, in seconds.
const TO_1970: u64 = 11_644_473_600;

/// Days from 1970-01-01 to a date of the calendar in use.
fn days_to(year: i64, month: i64, day: i64) -> i64 {
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let doy = (153 * (if month > 2 { month - 3 } else { month + 9 }) + 2) / 5 + day - 1;
    era * 146_097 + yoe * 365 + yoe / 4 - yoe / 100 + doy - 719_468
}

/// The date that many days from 1970-01-01.
fn date_of(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let (day, month) = (doy - (153 * mp + 2) / 5 + 1, if mp < 10 { mp + 3 } else { mp - 9 });
    (yoe + era * 400 + (month <= 2) as i64, month, day)
}

/// A record's date, time and hundredths as Windows counts time, or zero
/// for a date that is none (all zeroes, a month or a day that is not).
pub fn when(date: u16, time: u16, hundredths: u8) -> u64 {
    let (year, month, day) = (1980 + (date >> 9) as i64, (date >> 5 & 15) as i64, (date & 31) as i64);
    let (hour, minute, second) = ((time >> 11) as u64, (time >> 5 & 63) as u64, (time & 31) as u64 * 2);
    if !(1..=12).contains(&month) || day == 0 || hour > 23 || minute > 59 || second > 59 || hundredths > 199 {
        return 0;
    }
    let seconds = days_to(year, month, day) as u64 * 86_400 + hour * 3600 + minute * 60 + second;
    (seconds + TO_1970) * SECOND + hundredths as u64 * (SECOND / 100)
}

/// The other way: (date, time, hundredths), or None for a time a record
/// cannot hold - before 1980, after 2107, or none.
pub fn stamp(filetime: u64) -> Option<(u16, u16, u8)> {
    let seconds = (filetime / SECOND).checked_sub(TO_1970)?;
    let (year, month, day) = date_of((seconds / 86_400) as i64);
    if filetime == 0 || !(1980..=2107).contains(&year) {
        return None;
    }
    let of_day = seconds % 86_400;
    let date = ((year - 1980) << 9 | month << 5 | day) as u16;
    let time = (of_day / 3600 << 11 | of_day / 60 % 60 << 5 | of_day % 60 / 2) as u16;
    Some((date, time, (of_day % 2 * 100 + filetime % SECOND / (SECOND / 100)) as u8))
}

/// A short record written to now: when, and the day it was looked at.
fn touch(record: &mut [u8]) {
    if let Some((date, time, _)) = stamp(NOW.load(Ordering::Relaxed)) {
        record[18..20].copy_from_slice(&date.to_le_bytes());
        record[22..24].copy_from_slice(&time.to_le_bytes());
        record[24..26].copy_from_slice(&date.to_le_bytes());
    }
}

fn body(attr: u8, cluster: u32, size: u32) -> [u8; 21] {
    let mut r = [0u8; 32];
    r[11] = attr;
    // Made now, and written now.
    if let Some((date, time, hundredths)) = stamp(NOW.load(Ordering::Relaxed)) {
        r[13] = hundredths;
        r[14..16].copy_from_slice(&time.to_le_bytes());
        r[16..18].copy_from_slice(&date.to_le_bytes());
        touch(&mut r);
    }
    r[20..22].copy_from_slice(&((cluster >> 16) as u16).to_le_bytes());
    r[26..28].copy_from_slice(&(cluster as u16).to_le_bytes());
    r[28..32].copy_from_slice(&size.to_le_bytes());
    let mut out = [0u8; 21];
    out.copy_from_slice(&r[11..]);
    out
}

// ---- directories -----------------------------------------------------

/// A directory read whole: its chain, and its clusters' bytes end to
/// end, so that a run of records can be found and written without
/// caring which cluster each one falls in. Long-name runs cross cluster
/// boundaries as a matter of course - a 512-byte cluster holds sixteen
/// records, and one long name can need twenty-one.
struct Dir {
    chain: Vec<u32>,
    bytes: Vec<u8>,
}

impl Dir {
    fn slots(&self) -> usize {
        self.bytes.len() / 32
    }
    fn slot(&self, i: usize) -> &[u8] {
        &self.bytes[i * 32..i * 32 + 32]
    }
    /// Where the directory ends: the first record whose first byte is
    /// zero. Nothing at or past it is a record, whatever bytes it holds.
    fn end(&self) -> usize {
        (0..self.slots()).find(|&i| self.bytes[i * 32] == 0).unwrap_or(self.slots())
    }
}

/// One file or directory as its directory describes it.
struct Record {
    name: String,
    alias: String,
    short: [u8; 11],
    /// The slot of the first record that belongs to it - its first
    /// long-name piece if it has a long name - and of its short record.
    first: usize,
    at: usize,
    attr: u8,
    cluster: u32,
    size: u32,
    /// When it was made, last written and last looked at, as Windows
    /// counts time; zero for what the record does not say.
    created: u64,
    modified: u64,
    accessed: u64,
}

impl Record {
    fn directory(&self) -> bool {
        self.attr & 0x10 != 0
    }
    fn slots(&self) -> core::ops::RangeInclusive<usize> {
        self.first..=self.at
    }
}

/// Every file and directory a directory's bytes describe, with its long
/// name put together.
///
/// A long name is believed only whole: pieces numbered down from the
/// one marked last, no gaps, every one carrying the checksum of the
/// short record that follows them. Anything else - a run cut short by
/// a deleted record, pieces left by a reader that renamed the short
/// record without knowing about them - is ignored, and the file shows
/// under its short name, which is what Windows does with the same
/// records.
fn records(d: &Dir) -> Vec<Record> {
    let mut out = Vec::new();
    let mut units = [0u16; 20 * 13];
    // The run being put together: the number of the piece wanted next
    // (zero once all are in), the checksum they carry, the slot of the
    // first, how many pieces in all.
    let mut run: Option<(u8, u8, usize, u8)> = None;
    for i in 0..d.slots() {
        let r = d.slot(i);
        if r[0] == 0x00 {
            break;
        }
        if r[0] == 0xE5 {
            run = None;
            continue;
        }
        let attr = r[11];
        if attr & 0x3F == LONG {
            let ord = r[0];
            let piece = if ord & 0x40 != 0 {
                let n = ord & 0x1F;
                if n == 0 || n > 20 {
                    run = None;
                    continue;
                }
                run = Some((n, r[13], i, n));
                n
            } else {
                match run {
                    Some((want, sum, _, _)) if want != 0 && ord == want && r[13] == sum => ord,
                    _ => {
                        run = None;
                        continue;
                    }
                }
            };
            let at = (piece as usize - 1) * 13;
            for (j, &off) in PIECES.iter().enumerate() {
                units[at + j] = le16(r, off);
            }
            if let Some(ref mut s) = run {
                s.0 = piece - 1;
            }
            continue;
        }
        if attr & 0x08 != 0 {
            // The volume's label, which lives in the root as a record but
            // is not a file.
            run = None;
            continue;
        }
        let mut short = [0u8; 11];
        short.copy_from_slice(&r[..11]);
        let mut long = None;
        let mut first = i;
        if let Some((0, sum, start, total)) = run {
            if sum == checksum(&short) {
                let all = &units[..total as usize * 13];
                let n = all.iter().position(|&u| u == 0).unwrap_or(all.len());
                if n > 0 {
                    let text: String = char::decode_utf16(all[..n].iter().copied())
                        .map(|c| c.unwrap_or(char::REPLACEMENT_CHARACTER))
                        .collect();
                    long = Some(text);
                    first = start;
                }
            }
        }
        run = None;
        let alias = short_text(&short, 0);
        out.push(Record {
            name: long.unwrap_or_else(|| short_text(&short, r[12])),
            alias,
            short,
            first,
            at: i,
            attr,
            cluster: ((le16(r, 20) as u32) << 16) | le16(r, 26) as u32,
            size: le32(r, 28),
            created: when(le16(r, 16), le16(r, 14), r[13]),
            modified: when(le16(r, 24), le16(r, 22), 0),
            accessed: when(le16(r, 18), 0, 0),
        });
    }
    out
}

/// The record a name refers to, by its long name or its short one.
fn find<'r>(recs: &'r [Record], name: &str) -> Option<&'r Record> {
    recs.iter().find(|r| same_name(&r.name, name) || same_name(&r.alias, name))
}

impl Fat {
    fn entry(&self, r: &Record) -> Entry {
        let directory = r.directory();
        // `..` in a directory whose parent is the root holds zero: the
        // root is cluster zero from inside a record. Followed as is, a
        // walk through `..` read "cluster zero", which is two clusters
        // before the data region begins - the table, read as records.
        let cluster = if directory && r.cluster == 0 { self.root_cluster } else { r.cluster };
        Entry {
            name: r.name.clone(),
            short: r.alias.clone(),
            cluster,
            size: if directory { 0 } else { r.size },
            directory,
            created: r.created,
            modified: r.modified,
            accessed: r.accessed,
        }
    }

    /// Reads a directory's clusters.
    ///
    /// `whole` reads every cluster of the chain, which writing needs - a
    /// new record may have to go at the very end. Otherwise reading
    /// stops after the cluster that holds the end-of-directory marker,
    /// because nothing past it is a record.
    ///
    /// A chain that cycles - a corrupt table entry, or one misread in
    /// flight - would walk forever, and this runs while the caller holds
    /// the volume's lock and, on a stick, the USB stack's: a machine that
    /// looks dead. It used to be caught by a tortoise and hare racing
    /// down the table, with a step cap of 4096 clusters behind it. Now
    /// every cluster visited is remembered, so a cycle is caught the
    /// moment it closes with no extra table reads, and the cap is the
    /// specification's: a directory holds at most 65 536 records, so a
    /// chain longer than that many records' worth of clusters is not a
    /// directory, whatever it is.
    fn load(&self, dev: &mut (impl Blocks + ?Sized), first: u32, whole: bool) -> Option<Dir> {
        let cb = self.cluster_bytes();
        let most = (MOST_RECORDS * 32).div_ceil(cb);
        let mut seen = BTreeSet::new();
        let mut d = Dir { chain: Vec::new(), bytes: Vec::new() };
        let mut c = first;
        if !self.valid(c) {
            return None;
        }
        loop {
            if !seen.insert(c) {
                crate::serial_println!("  fat: the directory at cluster {} cycles back \
                    to cluster {} - read as far as the loop", first, c);
                break;
            }
            if d.chain.len() == most {
                crate::serial_println!("  fat: the directory at cluster {} runs past \
                    {} clusters, more than any directory may hold - abandoned there",
                    first, most);
                break;
            }
            let at = d.bytes.len();
            // At most the 65,536 records a directory may have.
            d.bytes.resize(at + cb, 0);
            if !self.read_cluster(dev, c, &mut d.bytes[at..]) {
                return None;
            }
            d.chain.push(c);
            if !whole && d.bytes[at..].chunks_exact(32).any(|r| r[0] == 0) {
                break;
            }
            match self.next(dev, c) {
                Some(n) => c = n,
                None => break,
            }
        }
        Some(d)
    }

    /// Writes the sectors that hold bytes `from..to` of a directory.
    fn store(&self, dev: &mut (impl Blocks + ?Sized), d: &Dir, from: usize, to: usize) -> bool {
        let cb = self.cluster_bytes();
        let to = to.min(d.bytes.len());
        let mut at = from;
        while at < to {
            let i = at / cb;
            let lo = at - i * cb;
            let hi = to.min((i + 1) * cb) - i * cb;
            if !self.write_span(dev, d.chain[i], &d.bytes[i * cb..(i + 1) * cb], lo, hi) {
                return false;
            }
            at = (i + 1) * cb;
        }
        true
    }

    /// Lists a directory, long names and all.
    pub fn list(&self, dev: &mut (impl Blocks + ?Sized), cluster: u32) -> Vec<Entry> {
        match self.load(dev, cluster, false) {
            Some(d) => records(&d).iter().map(|r| self.entry(r)).collect(),
            None => Vec::new(),
        }
    }

    /// Puts `new` into a directory as one unbroken run of records and
    /// writes it, returning the slot of the first.
    ///
    /// A long name's pieces must sit immediately before their short
    /// record, so the run is found whole: deleted slots are reused when
    /// enough of them are together, otherwise the run goes at the end,
    /// and the directory grows by as many clusters as that takes. Slots
    /// in `keep` are treated as taken - rename uses that to place the
    /// new name before it lets go of the old one.
    fn place(
        &self,
        dev: &mut (impl Blocks + ?Sized),
        d: &mut Dir,
        new: &[[u8; 32]],
        keep: Option<core::ops::RangeInclusive<usize>>,
    ) -> Option<usize> {
        let n = new.len();
        let end = d.end();
        let free = |d: &Dir, i: usize| {
            (i >= end || d.bytes[i * 32] == 0xE5) && !keep.as_ref().is_some_and(|k| k.contains(&i))
        };
        let mut start = None;
        let mut run = 0;
        for i in 0..d.slots() {
            if free(d, i) {
                run += 1;
                if run == n {
                    start = Some(i + 1 - n);
                    break;
                }
            } else {
                run = 0;
            }
        }
        let start = match start {
            Some(s) => s,
            None => {
                // The directory is out of room. It grows the way any file
                // does: more clusters on its chain.
                //
                // This used to be refused as "another job", and the
                // refusal stayed invisible until the stick's root crossed
                // exactly one cluster of records - then every create
                // failed while every replace worked, for days of verdict
                // tables, and the first unrelated Windows copy that grew
                // the directory "fixed" it. A full directory is not an
                // error; it is Tuesday.
                let s = d.slots() - run;
                let more = ((n - run) * 32).div_ceil(self.cluster_bytes());
                if (d.slots() + more * self.cluster_bytes() / 32) > MOST_RECORDS {
                    return None;
                }
                for _ in 0..more {
                    if !self.grow(dev, d) {
                        return None;
                    }
                }
                s
            }
        };
        for (k, r) in new.iter().enumerate() {
            let i = start + k;
            d.bytes[i * 32..i * 32 + 32].copy_from_slice(r);
        }
        // A zero first byte is not a free slot - it is the end of the
        // directory, and everything past it is ignored rather than
        // empty. Filling it without putting the marker back makes
        // whatever stale bytes sit behind it into the next directory
        // entry, on a stick that has had files deleted from it.
        let mut to = (start + n) * 32;
        if start + n > end && start + n < d.slots() {
            let i = start + n;
            d.bytes[i * 32..i * 32 + 32].fill(0);
            to += 32;
        }
        self.store(dev, d, start * 32, to).then_some(start)
    }

    /// One more cluster on the end of a directory, zeroed before it is
    /// linked: a fresh directory cluster holding stale bytes is a
    /// directory full of ghost records.
    fn grow(&self, dev: &mut (impl Blocks + ?Sized), d: &mut Dir) -> bool {
        let Some(c) = self.claim(dev) else { return false };
        let last = *d.chain.last().unwrap_or(&0);
        if !self.write_cluster(dev, c, &[]) || !self.set_entry(dev, last, c) {
            self.set_entry(dev, c, 0);
            return false;
        }
        d.chain.push(c);
        let len = d.bytes.len();
        // At most a cluster more.
        d.bytes.resize(len + self.cluster_bytes(), 0);
        true
    }

    /// The records for a new name in this directory, with a short name
    /// that does not collide with any already there (other than `skip`,
    /// the slot of a record about to give its name up).
    fn name_records(&self, recs: &[Record], skip: Option<usize>, leaf: &str,
                    body: &[u8; 21]) -> Option<Vec<[u8; 32]>> {
        let units = creatable(leaf)?;
        let (short, long) = match as_short(leaf) {
            Some(s) => (s, false),
            None => {
                let text = |s: &[u8; 11]| short_text(s, 0);
                let s = alias(leaf, |s| {
                    recs.iter().filter(|r| Some(r.at) != skip).any(|r| {
                        r.short == *s || same_name(&r.name, &text(s))
                    })
                })?;
                (s, true)
            }
        };
        Some(records_for(&units, &short, long, body))
    }
}

/// Reads a whole file by walking its chain.
impl Fat {
    /// The cluster after `c`, reading the table sector only when it is
    /// not the one already in `table`.
    fn next_cached(&self, dev: &mut (impl Blocks + ?Sized), c: u32,
                   table: &mut [u8; 512], table_at: &mut u64) -> Option<u32> {
        if !self.valid(c) {
            return None;
        }
        let per_sector = (self.bytes_per_sector / 4).max(1);
        let sector = self.table() + (c / per_sector) as u64;
        if sector != *table_at {
            if !dev.read(sector, table) {
                return None;
            }
            *table_at = sector;
        }
        let v = le32(table, ((c % per_sector) * 4) as usize) & 0x0FFF_FFFF;
        self.valid(v).then_some(v)
    }

    /// Where a file's clusters are, as runs of consecutive clusters:
    /// `(first cluster, how many)`. Walked once when a file is opened, so
    /// that a read at any offset afterwards costs no table reads at all.
    /// Stops at the end of the chain, at `size` worth of clusters, or at
    /// the volume's cluster count - a corrupt table that loops cannot
    /// make it run forever.
    pub fn extents(&self, dev: &mut (impl Blocks + ?Sized), first: u32, size: u64) -> Vec<(u32, u32)> {
        let cluster = self.cluster_bytes() as u64;
        let want = size.div_ceil(cluster.max(1));
        let mut out: Vec<(u32, u32)> = Vec::new();
        let mut table = [0u8; 512];
        let mut table_at = u64::MAX;
        let mut c = first;
        let mut have = 0u64;
        while have < want && have <= self.clusters as u64 && self.valid(c) {
            match out.last_mut() {
                Some((start, n)) if *start as u64 + *n as u64 == c as u64 => *n += 1,
                _ => out.push((c, 1)),
            }
            have += 1;
            if have >= want {
                break;
            }
            match self.next_cached(dev, c, &mut table, &mut table_at) {
                Some(n) => c = n,
                None => break,
            }
        }
        out
    }

    /// Reads `into.len()` bytes of a file at byte `offset`, through the
    /// runs `extents` made. False if the runs end before the bytes do.
    /// Partial sectors at either end go through one sector's copy; the
    /// middle is read straight into `into`, a run at a time.
    pub fn read_extents(&self, dev: &mut (impl Blocks + ?Sized), runs: &[(u32, u32)],
                        offset: u64, into: &mut [u8]) -> bool {
        let cluster = self.cluster_bytes() as u64;
        let sector = self.bytes_per_sector as u64;
        let mut done = 0usize;
        let mut run_start = 0u64; // file offset where the run begins
        for &(first, count) in runs {
            if done == into.len() {
                break;
            }
            let run_len = count as u64 * cluster;
            let at = offset + done as u64;
            if at >= run_start + run_len {
                run_start += run_len;
                continue;
            }
            // Within this run, from `at` to the end of the run or of what
            // is wanted, whichever comes first.
            let within = at - run_start;
            let n = ((run_len - within) as usize).min(into.len() - done);
            let lba = self.cluster_lba(first) + within / sector;
            let skip = (within % sector) as usize;
            let piece = &mut into[done..done + n];
            if skip == 0 && n % sector as usize == 0 {
                if !dev.read_data(lba, piece) {
                    return false;
                }
            } else {
                let sectors = (skip + n).div_ceil(sector as usize);
                // At most what is wanted and a sector.
                let mut tmp = alloc::vec![0u8; sectors * sector as usize];
                if !dev.read_data(lba, &mut tmp) {
                    return false;
                }
                piece.copy_from_slice(&tmp[skip..skip + n]);
            }
            done += n;
            run_start += run_len;
        }
        done == into.len()
    }

    /// A file's bytes, read as runs of consecutive clusters - a file the
    /// stick was given in one copy is usually one run - with the table
    /// sector that says where the chain goes kept between steps rather
    /// than read again for every cluster. None if the chain ends or the
    /// device fails before the file does, or there is no memory for it.
    pub fn read_file(&self, dev: &mut (impl Blocks + ?Sized), e: &Entry) -> Option<Vec<u8>> {
        let size = e.size as usize;
        let cluster = self.cluster_bytes();
        let mut out: Vec<u8> = Vec::new();
        out.try_reserve_exact(size).ok()?;
        let mut table = [0u8; 512];
        let mut table_at = u64::MAX;
        let mut c = e.cluster;
        let mut buf: Vec<u8> = Vec::new();
        while out.len() < size && self.valid(c) {
            // The run: clusters that follow one another on the disk, up
            // to what the file still needs and a megabyte at a time.
            let start = c;
            let mut run = 1usize;
            let mut after = self.next_cached(dev, c, &mut table, &mut table_at);
            let still = size - out.len();
            while after == Some(c + 1) && run * cluster < still && run * cluster < (1 << 20) {
                c += 1;
                run += 1;
                after = self.next_cached(dev, c, &mut table, &mut table_at);
            }
            let want = (run * cluster).min(still);
            let sectors = want.div_ceil(self.bytes_per_sector as usize);
            let more = (sectors * self.bytes_per_sector as usize).saturating_sub(buf.len());
            buf.try_reserve_exact(more).ok()?;
            // At most a megabyte, which is how much of a run is read at once.
            buf.resize(sectors * self.bytes_per_sector as usize, 0);
            if !dev.read_data(self.cluster_lba(start), &mut buf) {
                return None;
            }
            out.extend_from_slice(&buf[..want]);
            match after {
                Some(n) => c = n,
                None => break,
            }
        }
        (out.len() == size).then_some(out)
    }
}

// ---- writing ---------------------------------------------------------
//
// Three things have to agree or the volume is corrupt: the table says
// which clusters a file occupies, the data region holds the bytes, and
// the directory record says where the chain starts and how long it is.
// Writing any one without the others leaves something that mounts and
// then lies.

impl Fat {
    /// Sets a cluster's entry in **every** copy of the table.
    ///
    /// There are two, and they are supposed to match. Updating only the
    /// first produces a volume that works until something consults the
    /// other one, which is the worst kind of broken — it passes every
    /// test you thought to run. (Every copy the volume has, which the
    /// boot sector says; this used to write exactly two whatever it
    /// said. With mirroring turned off, only the live copy.)
    fn set_entry(&self, dev: &mut (impl Blocks + ?Sized), cluster: u32, value: u32) -> bool {
        if !self.valid(cluster) {
            return false;
        }
        let per_sector = self.bytes_per_sector / 4;
        let within = ((cluster % per_sector) * 4) as usize;
        let mut was = None;
        for copy in 0..self.copies {
            if !self.mirrored && copy != self.active {
                continue;
            }
            let sector = self.fat_start + copy as u64 * self.fat_sectors as u64
                + (cluster / per_sector) as u64;
            let mut b = [0u8; 512];
            if !dev.read(sector, &mut b) {
                return false;
            }
            // The top four bits belong to the filesystem; preserve them.
            let raw = le32(&b, within);
            if copy == self.active {
                was = Some(raw & 0x0FFF_FFFF);
            }
            b[within..within + 4].copy_from_slice(&((raw & 0xF000_0000) | (value & 0x0FFF_FFFF)).to_le_bytes());
            if !dev.write(sector, &b) {
                return false;
            }
        }
        if let Some(was) = was {
            self.count(was == 0, value & 0x0FFF_FFFF == 0);
        }
        true
    }

    /// Keeps the free count in step with a table entry that went from
    /// free or not to free or not.
    fn count(&self, was_free: bool, now_free: bool) {
        if was_free == now_free {
            return;
        }
        let f = self.free.load(Ordering::Relaxed);
        if f != u32::MAX {
            let f = if now_free { f + 1 } else { f.saturating_sub(1) };
            self.free.store(f, Ordering::Relaxed);
        }
        self.fsinfo_stale.store(true, Ordering::Relaxed);
    }

    /// Writes the free count and the hint back to FSInfo, if either
    /// changed. Once per operation rather than once per cluster: it is a
    /// hint and a count that the specification says not to trust, so a
    /// power cut between the table and this costs a wrong number, not a
    /// file.
    fn sync_fsinfo(&self, dev: &mut (impl Blocks + ?Sized)) {
        let Some(at) = self.fsinfo else { return };
        if !self.fsinfo_stale.swap(false, Ordering::Relaxed) {
            return;
        }
        let mut s = [0u8; 512];
        if !dev.read(at, &mut s) || le32(&s, 0) != 0x4161_5252 || le32(&s, 484) != 0x6141_7272 {
            return;
        }
        s[488..492].copy_from_slice(&self.free.load(Ordering::Relaxed).to_le_bytes());
        s[492..496].copy_from_slice(&self.hint.load(Ordering::Relaxed).to_le_bytes());
        dev.write(at, &s);
    }

    /// The volume's own hint about where free space starts.
    ///
    /// Without it the search begins at cluster two and walks the table.
    /// On a 64 MiB fixture that is instant; on a 7 GB stick with 6 GB
    /// used it is one and a half million table entries read a sector at
    /// a time over USB, which is not a hang but is long enough to be
    /// mistaken for one. Read from FSInfo at mount, and moved along by
    /// every cluster claimed since.
    fn free_hint(&self) -> u32 {
        let h = self.hint.load(Ordering::Relaxed);
        if self.valid(h) { h } else { 2 }
    }

    /// The clusters that were let go of and that the disk still has as
    /// somebody's (`Blocks::held_back`): runs, from which to before which,
    /// in order.
    fn held_back(&self, dev: &mut (impl Blocks + ?Sized)) -> Vec<(u32, u32)> {
        let per = self.sectors_per_cluster.max(1) as u64;
        let mut runs: Vec<(u32, u32)> = dev.held_back().iter().filter(|r| r.0 >= self.data_start && r.1 > 0)
            .map(|&(lba, count)| {
                (((lba - self.data_start) / per) as u32 + 2, (lba + count - self.data_start).div_ceil(per) as u32 + 2)
            })
            .collect();
        runs.sort_unstable();
        let mut joined: Vec<(u32, u32)> = Vec::new();
        for r in runs {
            match joined.last_mut() {
                Some(last) if r.0 <= last.1 => last.1 = last.1.max(r.1),
                _ => joined.push(r),
            }
        }
        joined
    }

    /// Finds a cluster nobody is using, from `after` to the volume's last
    /// cluster and then from the start. One that was just let go of only
    /// if there is no other.
    fn find_free(&self, dev: &mut (impl Blocks + ?Sized), after: u32) -> Option<u32> {
        let held = self.held_back(dev);
        match self.find_free_but(dev, after, &held) {
            None if !held.is_empty() => self.find_free_but(dev, after, &[]),
            found => found,
        }
    }

    fn find_free_but(&self, dev: &mut (impl Blocks + ?Sized), after: u32, held: &[(u32, u32)]) -> Option<u32> {
        let per_sector = self.bytes_per_sector / 4;
        let mut b = [0u8; 512];
        let mut sector = u64::MAX;
        for c in after.max(2)..self.clusters + 2 {
            let want = self.table() + (c / per_sector) as u64;
            if want != sector {
                if !dev.read(want, &mut b) {
                    return None;
                }
                sector = want;
            }
            if le32(&b, ((c % per_sector) * 4) as usize) & 0x0FFF_FFFF == 0 && !among(held, c) {
                return Some(c);
            }
        }
        // The hint is a hint. A stale one points past the last free
        // cluster, and giving up there would report a full disk with
        // gigabytes free on it.
        if after > 2 {
            return self.find_free_but(dev, 2, held);
        }
        None
    }

    /// Finds a free cluster and marks it as the end of a chain, so that
    /// the next search does not find it again.
    fn claim(&self, dev: &mut (impl Blocks + ?Sized)) -> Option<u32> {
        let c = self.find_free(dev, self.free_hint())?;
        if !self.set_entry(dev, c, END) {
            return None;
        }
        self.hint.store(c, Ordering::Relaxed);
        self.fsinfo_stale.store(true, Ordering::Relaxed);
        Some(c)
    }

    /// Only the sectors of a cluster that hold bytes `from..to` of it.
    ///
    /// The driver wrote whole clusters for every change: a 32-byte
    /// directory record or a one-byte file meant every sector of the
    /// cluster written, one USB transfer each. On a stick formatted with
    /// 4 KiB clusters that was eight; the 64 GB stick came with 32 KiB
    /// clusters, so sixty-four, and the boot's check that makes and
    /// removes 140 small files took four minutes on cheap flash.
    fn write_span(&self, dev: &mut (impl Blocks + ?Sized), cluster: u32, buf: &[u8],
                  from: usize, to: usize) -> bool {
        if !self.valid(cluster) {
            return false;
        }
        let per = self.bytes_per_sector as usize;
        let lba = self.cluster_lba(cluster);
        let end = to.min(buf.len()).min(self.sectors_per_cluster as usize * per);
        if from >= end {
            return true;
        }
        self.write_sectors(dev, lba, buf, from / per, end.div_ceil(per), false)
    }

    /// Sectors `first..last` of `buf`, written from `lba` (the sector
    /// `buf` starts at): every whole sector in one `write_many` - one
    /// command per sixty-four kilobytes on a stick - and a last sector
    /// that `buf` only partly fills, zero-padded, on its own.
    ///
    /// It was a command per sector. A 3.5 MB boot log saved while a
    /// program ran was some seven thousand of them on the 64 GB stick,
    /// over a minute, with the volume table held throughout - so the
    /// program's own file reads, on another disk entirely, waited the
    /// minute out, and the game sat on a black window.
    fn write_sectors(&self, dev: &mut (impl Blocks + ?Sized), lba: u64, buf: &[u8],
                     first: usize, last: usize, contents: bool) -> bool {
        let mut put = |lba: u64, from: &[u8]| if contents { dev.write_data(lba, from) } else { dev.write_many(lba, from) };
        let per = self.bytes_per_sector as usize;
        if first >= last {
            return true;
        }
        let whole_end = (buf.len() / per).min(last);
        if whole_end > first && !put(lba + first as u64, &buf[first * per..whole_end * per]) {
            return false;
        }
        for i in whole_end.max(first)..last {
            let at = i * per;
            // At most a sector.
            let mut sec = alloc::vec![0u8; per];
            let n = buf.len().saturating_sub(at).min(per);
            sec[..n].copy_from_slice(&buf[at..at + n]);
            if !put(lba + i as u64, &sec) {
                return false;
            }
        }
        true
    }

    /// `n` free clusters, found in one pass over the table from the
    /// hint (and from the start if the hint was past them) - nothing
    /// written. The caller links them with `set_entries`; file
    /// operations are serialised by the volume table's lock, so nothing
    /// else claims them in between.
    fn find_free_run(&self, dev: &mut (impl Blocks + ?Sized), n: usize) -> Option<Vec<u32>> {
        // Those that were just let go of only if there are not enough
        // others.
        let held = self.held_back(dev);
        match self.find_free_run_but(dev, n, &held) {
            None if !held.is_empty() => self.find_free_run_but(dev, n, &[]),
            found => found,
        }
    }

    fn find_free_run_but(&self, dev: &mut (impl Blocks + ?Sized), n: usize, held: &[(u32, u32)]) -> Option<Vec<u32>> {
        let per_sector = self.bytes_per_sector / 4;
        let mut found = Vec::new();
        found.try_reserve_exact(n).ok()?;
        if n == 0 {
            return Some(found);
        }
        let hint = self.free_hint().max(2);
        let mut b = [0u8; 512];
        let mut sector = u64::MAX;
        for c in (hint..self.clusters + 2).chain(2..hint) {
            let want = self.table() + (c / per_sector) as u64;
            if want != sector {
                if !dev.read(want, &mut b) {
                    return None;
                }
                sector = want;
            }
            if le32(&b, ((c % per_sector) * 4) as usize) & 0x0FFF_FFFF == 0 && !among(held, c) {
                found.push(c);
                if found.len() == n {
                    return Some(found);
                }
            }
        }
        None
    }

    /// Many table entries at once: each table sector they fall in read
    /// and written once per copy, rather than once per entry - linking a
    /// chain of a hundred clusters was four commands a cluster.
    fn set_entries(&self, dev: &mut (impl Blocks + ?Sized), entries: &[(u32, u32)]) -> bool {
        if entries.iter().any(|&(c, _)| !self.valid(c)) {
            return false;
        }
        let per_sector = self.bytes_per_sector / 4;
        let mut order: Vec<(u32, u32)> = entries.to_vec();
        order.sort_unstable_by_key(|e| e.0);
        let mut at = 0;
        while at < order.len() {
            let s = order[at].0 / per_sector;
            let mut end = at;
            while end < order.len() && order[end].0 / per_sector == s {
                end += 1;
            }
            let group = &order[at..end];
            let mut was: Vec<u32> = Vec::new();
            for copy in 0..self.copies {
                if !self.mirrored && copy != self.active {
                    continue;
                }
                let sector = self.fat_start + copy as u64 * self.fat_sectors as u64 + s as u64;
                let mut b = [0u8; 512];
                if !dev.read(sector, &mut b) {
                    return false;
                }
                for &(c, value) in group {
                    let within = ((c % per_sector) * 4) as usize;
                    // The top four bits belong to the filesystem.
                    let raw = le32(&b, within);
                    if copy == self.active {
                        was.push(raw & 0x0FFF_FFFF);
                    }
                    b[within..within + 4].copy_from_slice(&((raw & 0xF000_0000) | (value & 0x0FFF_FFFF)).to_le_bytes());
                }
                if !dev.write(sector, &b) {
                    return false;
                }
            }
            for (k, &(_, value)) in group.iter().enumerate() {
                if let Some(&w) = was.get(k) {
                    self.count(w == 0, value & 0x0FFF_FFFF == 0);
                }
            }
            at = end;
        }
        true
    }

    fn write_cluster(&self, dev: &mut (impl Blocks + ?Sized), cluster: u32, from: &[u8]) -> bool {
        if !self.valid(cluster) {
            return false;
        }
        let lba = self.cluster_lba(cluster);
        let per = self.bytes_per_sector as usize;
        // At most a sector.
        let mut sec = alloc::vec![0u8; per];
        for i in 0..self.sectors_per_cluster as usize {
            let at = i * per;
            sec.fill(0);
            if at < from.len() {
                let n = (from.len() - at).min(per);
                sec[..n].copy_from_slice(&from[at..at + n]);
            }
            if !dev.write(lba + i as u64, &sec) {
                return false;
            }
        }
        true
    }

    /// Writes a file, replacing any file of the same name. Returns the
    /// number of clusters it took.
    ///
    /// Any name Windows could create: a long one gets its pieces and a
    /// generated short alias, an upper-case 8.3 one gets only the short
    /// record, as it always did. Replacing keeps the name already on the
    /// disk, case and all - creating `readme.txt` over `README.TXT`
    /// rewrites `README.TXT`, which is what Windows does.
    ///
    /// A directory of that name is refused. It used to be replaced: the
    /// record was overwritten to describe the new file and the
    /// directory's chain released, orphaning everything in it.
    pub fn create(&self, dev: &mut (impl Blocks + ?Sized), name: &str, data: &[u8]) -> Option<u32> {
        let made = self.create_inner(dev, name, data);
        self.sync_fsinfo(dev);
        made
    }

    fn create_inner(&self, dev: &mut (impl Blocks + ?Sized), name: &str, data: &[u8]) -> Option<u32> {
        // The directory it goes in, which used to be the root and only
        // the root. A name with no separator still resolves to the root,
        // so every existing caller is unaffected.
        let (dir, leaf) = self.split_parent(dev, name)?;
        creatable(leaf)?;
        let mut d = self.load(dev, dir, true)?;
        let recs = records(&d);
        let there = find(&recs, leaf);
        if there.is_some_and(|r| r.directory()) {
            return None;
        }

        // The chain first, so that if anything fails the directory has
        // not yet been told about a file that does not exist.
        let per_cluster = self.cluster_bytes();
        // An empty file has no clusters at all: first cluster zero, no
        // chain. It used to be given one, which fsck.fat reports as a
        // chain longer than the file and truncates - every `truncate`
        // and every empty file written here left that behind.
        let needed = data.len().div_ceil(per_cluster);
        // Found in one pass and linked in one batch: each table sector
        // the chain touches is written once per copy.
        let chain = self.find_free_run(dev, needed)?;
        let links: Vec<(u32, u32)> = chain.iter().enumerate()
            .map(|(i, &c)| (c, chain.get(i + 1).copied().unwrap_or(END)))
            .collect();
        let first = chain.first().copied().unwrap_or(0);
        if !self.set_entries(dev, &links) {
            // Whatever was linked goes back; what was not is still free.
            if first != 0 {
                self.release(dev, first);
            }
            return None;
        }
        if let Some(&last) = chain.last() {
            self.hint.store(last, Ordering::Relaxed);
            self.fsinfo_stale.store(true, Ordering::Relaxed);
        }
        // The data, a run of consecutive clusters at a time: the sectors
        // the data fills and no more - past a file's size the bytes are
        // never read, so they need not be written.
        let per = self.bytes_per_sector as usize;
        let mut i = 0;
        while i < chain.len() {
            let mut k = 1;
            while i + k < chain.len() && chain[i + k] == chain[i] + k as u32 {
                k += 1;
            }
            let at = i * per_cluster;
            let end = ((i + k) * per_cluster).min(data.len());
            let slice = &data[at..end];
            if !self.valid(chain[i])
                || !self.write_sectors(dev, self.cluster_lba(chain[i]), slice, 0, slice.len().div_ceil(per), true)
            {
                self.release(dev, first);
                return None;
            }
            // In the place of a file that was there: the old one or this
            // one, whole, whenever the power goes.
            if there.is_some() {
                dev.ahead(self.cluster_lba(chain[i]), k as u64 * self.sectors_per_cluster as u64);
            }
            i += k;
        }

        // And only now the record that makes it visible.
        let displaced = match there {
            Some(r) => {
                // Same record, new chain and size; the name stays.
                let at = r.at;
                let old = r.cluster;
                let rec = &mut d.bytes[at * 32..at * 32 + 32];
                rec[11] |= 0x20; // changed since the last backup
                touch(rec);
                rec[20..22].copy_from_slice(&((first >> 16) as u16).to_le_bytes());
                rec[26..28].copy_from_slice(&(first as u16).to_le_bytes());
                rec[28..32].copy_from_slice(&(data.len() as u32).to_le_bytes());
                if !self.store(dev, &d, at * 32, at * 32 + 32) {
                    self.release(dev, first);
                    return None;
                }
                old
            }
            None => {
                let new = self.name_records(&recs, None, leaf,
                                            &body(0x20, first, data.len() as u32));
                let placed = new.and_then(|new| self.place(dev, &mut d, &new, None));
                if placed.is_none() {
                    // The chain is nobody's if the directory never learned
                    // of it. Without this, every failed create leaked its
                    // clusters - the stick carries a little row of
                    // orphaned end-of-chain markers from the days when it
                    // happened twice a boot.
                    self.release(dev, first);
                    return None;
                }
                0
            }
        };

        // The clusters the old copy of this file used are nobody's now.
        // Without this, rewriting the same file every boot leaks a
        // cluster a boot - slowly, silently, on the one disk we write to.
        if displaced >= 2 && displaced != first {
            self.release(dev, displaced);
        }
        Some(chain.len() as u32)
    }

    /// Mark a cluster chain free.
    ///
    /// Bounded by the volume's own size: no honest chain is longer than
    /// the volume has clusters. The bound used to be 4096, which was
    /// meant as loop protection and was also a file-size limit - freeing
    /// anything over 4096 clusters, 16 MiB at 4 KiB clusters, stopped
    /// there and leaked the rest of it, permanently, every time.
    ///
    /// A chain that loops cannot run away either way: each entry is set
    /// free before the walk moves on, so coming back round to one reads
    /// zero, which is not a cluster, and the walk ends.
    ///
    /// The table is changed a sector at a time - every entry of the
    /// chain that falls in the sector in hand is cleared before the
    /// sector is written - rather than a read and a write per cluster
    /// per copy, which for a large file is the difference between one
    /// write per 128 clusters and four.
    fn release(&self, dev: &mut (impl Blocks + ?Sized), first: u32) {
        let per_sector = self.bytes_per_sector / 4;
        let mut sector = [0u8; 512];
        let mut held: Option<u32> = None;
        let mut cleared: Vec<u32> = Vec::new();
        let mut c = first;
        let mut steps = 0u32;
        // What is let go of, a run at a time: the first and how many.
        let mut run = (first, 0u32);
        let per = self.sectors_per_cluster as u64;
        while self.valid(c) && steps < self.clusters {
            steps += 1;
            let s = c / per_sector;
            if held != Some(s) {
                if let Some(h) = held {
                    if !self.clear(dev, h, &cleared) {
                        return;
                    }
                }
                cleared.clear();
                if !dev.read(self.table() + s as u64, &mut sector) {
                    return;
                }
                held = Some(s);
            }
            let at = ((c % per_sector) * 4) as usize;
            let raw = le32(&sector, at);
            let next = raw & 0x0FFF_FFFF;
            if next == 0 {
                break; // already free: a loop come round, or a bad link
            }
            sector[at..at + 4].copy_from_slice(&(raw & 0xF000_0000).to_le_bytes());
            cleared.push(c % per_sector);
            if c != run.0 + run.1 {
                dev.let_go(self.cluster_lba(run.0), run.1 as u64 * per);
                run = (c, 0);
            }
            run.1 += 1;
            c = next;
        }
        if run.1 != 0 {
            dev.let_go(self.cluster_lba(run.0), run.1 as u64 * per);
        }
        if let Some(h) = held {
            self.clear(dev, h, &cleared);
        }
    }

    /// Frees the given entries of one table sector, in every copy.
    fn clear(&self, dev: &mut (impl Blocks + ?Sized), sector: u32, entries: &[u32]) -> bool {
        if entries.is_empty() {
            return true;
        }
        for copy in 0..self.copies {
            if !self.mirrored && copy != self.active {
                continue;
            }
            let lba = self.fat_start + copy as u64 * self.fat_sectors as u64 + sector as u64;
            let mut b = [0u8; 512];
            if !dev.read(lba, &mut b) {
                return false;
            }
            for &e in entries {
                let at = (e * 4) as usize;
                let raw = le32(&b, at);
                if copy == self.active {
                    self.count(raw & 0x0FFF_FFFF == 0, true);
                }
                b[at..at + 4].copy_from_slice(&(raw & 0xF000_0000).to_le_bytes());
            }
            if !dev.write(lba, &b) {
                return false;
            }
        }
        true
    }
}

// ---- paths -----------------------------------------------------------

impl Fat {
    /// Finds whatever a path names, following it one component at a time.
    ///
    /// Both separators are accepted. A Windows program writes `\` and a
    /// Linux one writes `/`, and a filesystem that only understood one of
    /// them would make the choice of program a choice of path syntax -
    /// which is exactly the sort of thing that is invisible until a
    /// program nobody wrote here is being loaded.
    ///
    /// Empty components are skipped, so a leading separator means the
    /// root and a doubled one means nothing. A trailing separator is
    /// likewise ignored: `DIR\` and `DIR` name the same directory.
    ///
    /// Each component matches a long name or a short one, in any case:
    /// `Monsters and Memories`, `MONSTERS AND MEMORIES` and `MONSTE~1`
    /// are one directory.
    pub fn walk(&self, dev: &mut (impl Blocks + ?Sized), path: &str) -> Option<Entry> {
        let mut here = Entry {
            name: String::new(),
            short: String::new(),
            cluster: self.root_cluster,
            size: 0,
            directory: true,
            created: 0,
            modified: 0,
            accessed: 0,
        };
        for part in path.split(['/', '\\']) {
            if part.is_empty() || part == "." {
                continue;
            }
            // Only a directory has anything inside it, and saying so is
            // better than listing a file's bytes as though they were
            // entries - which is what reading a file's cluster as a
            // directory does, and it produces plausible nonsense.
            if !here.directory {
                return None;
            }
            let d = self.load(dev, here.cluster, false)?;
            let recs = records(&d);
            here = self.entry(find(&recs, part)?);
        }
        Some(here)
    }

    /// The directory a path lives in, and the name within it.
    ///
    /// For creating something: the parent has to exist and the last
    /// component must not be looked up, because it is what is about to
    /// be made.
    pub fn split_parent<'a>(
        &self,
        dev: &mut (impl Blocks + ?Sized),
        path: &'a str,
    ) -> Option<(u32, &'a str)> {
        let trimmed = path.trim_end_matches(['/', '\\']);
        match trimmed.rfind(['/', '\\']) {
            None => Some((self.root_cluster, trimmed)),
            Some(at) => {
                let parent = self.walk(dev, &trimmed[..at])?;
                if !parent.directory {
                    return None;
                }
                Some((parent.cluster, &trimmed[at + 1..]))
            }
        }
    }
}

impl Fat {
    /// Makes a directory.
    ///
    /// A FAT directory is an ordinary cluster chain whose contents are
    /// records rather than file bytes, plus two records it must start
    /// with: `.` pointing at itself and `..` pointing at its parent.
    /// Those are not a convention a reader may ignore - every tool that
    /// walks upward reads `..` - and a directory created without them is
    /// one that chkdsk calls corrupt.
    ///
    /// The one piece of folklore worth writing down: `..` in a directory
    /// whose parent is the root holds **zero**, not the root's cluster
    /// number. The root is addressed as cluster zero from inside a
    /// directory entry and as `root_cluster` everywhere else, and writing
    /// the real number there is a corruption that every other
    /// implementation will notice and this one would not.
    pub fn mkdir(&self, dev: &mut (impl Blocks + ?Sized), path: &str) -> Option<u32> {
        let made = self.mkdir_inner(dev, path);
        self.sync_fsinfo(dev);
        made
    }

    fn mkdir_inner(&self, dev: &mut (impl Blocks + ?Sized), path: &str) -> Option<u32> {
        let (parent, name) = self.split_parent(dev, path)?;
        creatable(name)?;
        let mut d = self.load(dev, parent, true)?;
        let recs = records(&d);
        // Already there, and already a directory, is success. Already
        // there as a file is not.
        if let Some(found) = find(&recs, name) {
            return if found.directory() { Some(self.entry(found).cluster) } else { None };
        }
        let new = self.name_records(&recs, None, name, &body(0x10, 0, 0))?;

        let c = self.claim(dev)?;

        // Its own contents: the two records, then nothing. Nothing
        // matters - a zero first byte is what tells a reader the
        // directory ends here, and a cluster left holding whatever the
        // last file put there would be read as entries.
        // At most a cluster, 64 KiB.
        let mut buf = alloc::vec![0u8; self.cluster_bytes()];
        let dotdot_cluster = if parent == self.root_cluster { 0 } else { parent };
        for (i, (nm, cl)) in [(b".          ", c), (b"..         ", dotdot_cluster)]
            .into_iter()
            .enumerate()
        {
            // Size is zero for a directory, always. A reader that trusts
            // a size here walks off the end of it.
            let mut short = [0u8; 11];
            short.copy_from_slice(nm);
            let r = records_for(&[], &short, false, &body(0x10, cl, 0));
            buf[i * 32..i * 32 + 32].copy_from_slice(&r[0]);
        }
        if !self.write_cluster(dev, c, &buf) {
            self.set_entry(dev, c, 0);
            return None;
        }

        // And only now the record that makes it visible, which is the
        // same ordering `create` uses and for the same reason: a
        // directory entry pointing at a chain that does not exist is
        // worse than no entry at all.
        let mut new = new;
        let last = new.len() - 1;
        new[last][20..22].copy_from_slice(&((c >> 16) as u16).to_le_bytes());
        new[last][26..28].copy_from_slice(&(c as u16).to_le_bytes());
        if self.place(dev, &mut d, &new, None).is_none() {
            self.set_entry(dev, c, 0);
            return None;
        }
        Some(c)
    }
}

// ---- changing what is already there ----------------------------------

impl Fat {
    /// Deletes a file.
    ///
    /// Two halves, and the order is the whole of the correctness: the
    /// record is marked deleted *first*, then the clusters are freed. The
    /// other way round leaves, for a moment, a directory entry pointing
    /// at clusters the allocator may already have handed to something
    /// else - and a reader in that moment sees a file whose contents are
    /// another file's.
    ///
    /// Every record of the name is marked: the long-name pieces as well
    /// as the short record. Marking only the short one, which is all
    /// this used to know about, leaves pieces behind that Windows'
    /// chkdsk reports as orphans.
    ///
    /// A directory is refused unless it is empty, because freeing its
    /// chain would orphan everything inside it with nothing left to say
    /// where any of it went. So is `.` or `..` as the last component:
    /// `DIR\.` used to find the `.` record inside `DIR`, mark it deleted
    /// and free its cluster - which is `DIR`'s own, still in use.
    pub fn remove(&self, dev: &mut (impl Blocks + ?Sized), path: &str) -> bool {
        let done = self.remove_inner(dev, path);
        self.sync_fsinfo(dev);
        done
    }

    fn remove_inner(&self, dev: &mut (impl Blocks + ?Sized), path: &str) -> bool {
        let Some((dir, leaf)) = self.split_parent(dev, path) else { return false };
        if leaf.is_empty() || leaf == "." || leaf == ".." {
            return false;
        }
        let Some(mut d) = self.load(dev, dir, true) else { return false };
        let recs = records(&d);
        let Some(r) = find(&recs, leaf) else { return false };
        if r.directory() {
            let inside = self.list(dev, r.cluster);
            if inside.iter().any(|e| e.name != "." && e.name != "..") {
                return false;
            }
            if r.cluster == self.root_cluster || r.cluster == dir {
                return false;
            }
        }
        for i in r.slots() {
            d.bytes[i * 32] = 0xE5;
        }
        if !self.store(dev, &d, r.first * 32, r.at * 32 + 32) {
            return false;
        }
        if r.cluster >= 2 {
            self.release(dev, r.cluster);
        }
        true
    }

    /// Renames a file within the directory it is already in.
    ///
    /// Moving between directories is a different operation - it needs a
    /// record written in one place and removed from another, with a
    /// window in between where the file is in both or neither - and
    /// refusing it is better than doing half of it.
    ///
    /// The new name's records are written before the old ones are marked
    /// deleted, and never into the old ones' slots, so that a power cut
    /// between the two leaves the file under both names - which chkdsk
    /// reports and repairs - rather than under neither, which loses it.
    /// A rename that changes only case does change it: `readme.txt` to
    /// `ReadMe.txt` is a real rename on Windows, and used to be a no-op
    /// here that reported success.
    pub fn rename(&self, dev: &mut (impl Blocks + ?Sized), from: &str, to: &str) -> bool {
        let done = self.rename_inner(dev, from, to);
        self.sync_fsinfo(dev);
        done
    }

    fn rename_inner(&self, dev: &mut (impl Blocks + ?Sized), from: &str, to: &str) -> bool {
        if to.contains(['/', '\\']) {
            return false;
        }
        let Some((dir, leaf)) = self.split_parent(dev, from) else { return false };
        if leaf.is_empty() || leaf == "." || leaf == ".." {
            return false;
        }
        let Some(mut d) = self.load(dev, dir, true) else { return false };
        let recs = records(&d);
        let Some(src) = find(&recs, leaf) else { return false };
        if src.name == to {
            return true;
        }
        // The destination must not already exist, or renaming would make
        // two records with one name and a reader would find whichever it
        // reached first. Itself under another case is not another file.
        if find(&recs, to).is_some_and(|r| r.at != src.at) {
            return false;
        }
        let mut old = [0u8; 21];
        old.copy_from_slice(&d.slot(src.at)[11..32]);
        let Some(new) = self.name_records(&recs, Some(src.at), to, &old) else { return false };
        let slots = src.slots();
        if self.place(dev, &mut d, &new, Some(slots.clone())).is_none() {
            return false;
        }
        for i in slots.clone() {
            d.bytes[i * 32] = 0xE5;
        }
        self.store(dev, &d, slots.start() * 32, slots.end() * 32 + 32)
    }

    /// Adds to the end of a file, creating it if there is none.
    ///
    /// In place: the tail of the last cluster is filled and the chain
    /// grows by what the rest needs (`write_at`). It read the whole file,
    /// joined the new bytes and wrote all of it back as a new file, which
    /// was simple and quadratic - every line a program appended to a log
    /// cost the whole log, read and written, and on the stick that was
    /// seconds a line by the time the log was a few hundred kilobytes.
    /// (The kernel appends through `write_at` itself; this is the same
    /// for the host-side tests.)
    #[allow(dead_code)]
    pub fn append(&self, dev: &mut (impl Blocks + ?Sized), path: &str, data: &[u8]) -> bool {
        match self.locate(dev, path) {
            Some((_, e)) if e.directory => false,
            Some((mut place, e)) => {
                let mut body = Body::of(self, dev, &e);
                let at = body.size;
                self.write_at(dev, &mut place, &mut body, at, data)
            }
            None => self.create(dev, path, data).is_some(),
        }
    }
}

// ---- writing in place --------------------------------------------------
//
// A file changed where it lies rather than rewritten: bytes written at an
// offset into the clusters already there, the chain grown or cut at its
// end, and the record's size and first cluster brought up to date last.
// The order is the same one `create` keeps, for the same reason - the
// record is what makes the change visible, so it never describes clusters
// that are not yet in the chain or still describes ones being let go:
//
// - growing: clusters claimed and linked, the gap zeroed, the data
//   written, then the record;
// - shrinking: the record first, then the clusters past the new end freed.
//
// A power cut in the middle leaves either the old file or the new one,
// plus at worst clusters marked used that nothing owns - which fsck.fat
// reports and frees - never a record pointing at somebody else's bytes.

/// Where a file's record is: the first cluster of the directory it is in
/// and its short name, which no other record in that directory shares.
/// Two opens of one file reach the same place however they spelled the
/// name - long, short, either case, either separator - so this is also
/// how the layer above tells that two handles are on one file.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Place {
    pub dir: u32,
    pub short: [u8; 11],
    /// The slot the record was last seen in. Checked before it is
    /// trusted: a rename puts the name in a new slot.
    pub slot: usize,
}

impl Place {
    /// The same file, whatever slot either was last seen in.
    pub fn same(&self, other: &Place) -> bool {
        self.dir == other.dir && self.short == other.short
    }
}

/// A file being written in place: where its chain starts, how long it
/// is, and the runs of consecutive clusters the chain makes.
#[derive(Clone, Default)]
pub struct Body {
    pub first: u32,
    pub size: u64,
    pub runs: Vec<(u32, u32)>,
}

impl Body {
    pub fn of(fs: &Fat, dev: &mut (impl Blocks + ?Sized), e: &Entry) -> Body {
        let size = e.size as u64;
        Body { first: e.cluster, size, runs: fs.extents(dev, e.cluster, size) }
    }

    /// How many clusters the runs hold.
    pub fn clusters(&self) -> u64 {
        self.runs.iter().map(|&(_, n)| n as u64).sum()
    }

    /// The `index`th cluster of the chain, counted from zero.
    fn cluster(&self, index: u64) -> Option<u32> {
        let mut left = index;
        for &(first, n) in &self.runs {
            if left < n as u64 {
                return Some(first + left as u32);
            }
            left -= n as u64;
        }
        None
    }

    fn last(&self) -> Option<u32> {
        self.runs.last().map(|&(first, n)| first + n - 1)
    }

    fn push(&mut self, c: u32) {
        match self.runs.last_mut() {
            Some((first, n)) if *first as u64 + *n as u64 == c as u64 => *n += 1,
            _ => self.runs.push((c, 1)),
        }
    }

    /// Keeps the first `keep` clusters of the runs.
    fn cut(&mut self, keep: u64) {
        let mut left = keep;
        let mut out = Vec::new();
        for &(first, n) in &self.runs {
            if left == 0 {
                break;
            }
            let take = (n as u64).min(left);
            out.push((first, take as u32));
            left -= take;
        }
        self.runs = out;
    }
}

/// The largest file FAT32 can describe: the record's size is 32 bits.
pub const MOST_BYTES: u64 = u32::MAX as u64;

impl Fat {
    /// The record a path names, and where it is. None for the root,
    /// which has no record, and for `.` and `..`, which are records of
    /// the directory they sit in rather than of a file.
    pub fn locate(&self, dev: &mut (impl Blocks + ?Sized), path: &str) -> Option<(Place, Entry)> {
        let (dir, leaf) = self.split_parent(dev, path)?;
        if leaf.is_empty() || leaf == "." || leaf == ".." {
            return None;
        }
        let d = self.load(dev, dir, false)?;
        let recs = records(&d);
        let r = find(&recs, leaf)?;
        Some((Place { dir, short: r.short, slot: r.at }, self.entry(r)))
    }

    /// The disk sector holding the record in `slot` of a directory, and
    /// the record's offset in it, if that record carries this short name.
    fn record_in(&self, dev: &mut (impl Blocks + ?Sized), dir: u32, slot: usize,
                 short: &[u8; 11]) -> Option<(u64, usize, [u8; 512])> {
        let cb = self.cluster_bytes();
        let byte = slot.checked_mul(32)?;
        let mut c = dir;
        for _ in 0..byte / cb {
            c = self.next(dev, c)?;
        }
        if !self.valid(c) {
            return None;
        }
        let within = byte % cb;
        let per = self.bytes_per_sector as usize;
        let lba = self.cluster_lba(c) + (within / per) as u64;
        let mut s = [0u8; 512];
        if !dev.read(lba, &mut s) {
            return None;
        }
        let at = within % per;
        let live = s[at] != 0 && s[at] != 0xE5 && s[at + 11] & 0x3F != LONG && s[at + 11] & 0x18 == 0;
        (live && s[at..at + 11] == short[..]).then_some((lba, at, s))
    }

    /// The record for a place: where it was last seen, or found again by
    /// its short name if a rename has moved it since.
    fn record(&self, dev: &mut (impl Blocks + ?Sized), place: &mut Place) -> Option<(u64, usize, [u8; 512])> {
        if let Some(found) = self.record_in(dev, place.dir, place.slot, &place.short) {
            return Some(found);
        }
        let d = self.load(dev, place.dir, false)?;
        let r = records(&d).into_iter().find(|r| r.short == place.short && !r.directory())?;
        place.slot = r.at;
        self.record_in(dev, place.dir, r.at, &place.short)
    }

    /// Points a file's record at a chain and gives it a size: one sector
    /// read and written, wherever in its directory the record is.
    fn set_record(&self, dev: &mut (impl Blocks + ?Sized), place: &mut Place, first: u32, size: u64) -> bool {
        let Some((lba, at, mut s)) = self.record(dev, place) else { return false };
        s[at + 11] |= 0x20; // changed since the last backup
        touch(&mut s[at..at + 32]);
        s[at + 20..at + 22].copy_from_slice(&((first >> 16) as u16).to_le_bytes());
        s[at + 26..at + 28].copy_from_slice(&(first as u16).to_le_bytes());
        s[at + 28..at + 32].copy_from_slice(&(size as u32).to_le_bytes());
        dev.write(lba, &s)
    }

    /// Says when the file at `place` was made, last looked at and last
    /// written, as Windows counts time; a zero, or a time a record cannot
    /// hold, leaves that one as it is. What `SetFileTime` asks for.
    pub fn set_times(&self, dev: &mut (impl Blocks + ?Sized), place: &mut Place,
                     created: u64, accessed: u64, written: u64) -> bool {
        let Some((lba, at, mut s)) = self.record(dev, place) else { return false };
        let r = &mut s[at..at + 32];
        if let Some((date, time, hundredths)) = stamp(created) {
            r[13] = hundredths;
            r[14..16].copy_from_slice(&time.to_le_bytes());
            r[16..18].copy_from_slice(&date.to_le_bytes());
        }
        if let Some((date, _, _)) = stamp(accessed) {
            r[18..20].copy_from_slice(&date.to_le_bytes());
        }
        if let Some((date, time, _)) = stamp(written) {
            r[22..24].copy_from_slice(&time.to_le_bytes());
            r[24..26].copy_from_slice(&date.to_le_bytes());
        }
        dev.write(lba, &s)
    }

    /// Claims `n` free clusters and chains them to one another, the last
    /// marked as the end. The table is read a sector at a time while
    /// looking, and each sector of it that changes is written once per
    /// copy rather than once per cluster: for a fifty-megabyte file of
    /// 4 KiB clusters that is about two hundred sector writes instead of
    /// fifty thousand.
    fn claim_many(&self, dev: &mut (impl Blocks + ?Sized), n: usize) -> Option<Vec<u32>> {
        if n == 0 {
            return Some(Vec::new());
        }
        let per = self.bytes_per_sector / 4;
        let start = self.free_hint();
        let mut got: Vec<u32> = Vec::new();
        got.try_reserve_exact(n).ok()?;
        let mut b = [0u8; 512];
        let mut held = u64::MAX;
        // Those that were just let go of only if there are not enough
        // others.
        let kept = self.held_back(dev);
        for kept in [&kept[..], &[]] {
            got.clear();
            // From the hint to the end, then from the start to the hint.
            for (from, to) in [(start, self.clusters + 2), (2, start)] {
                let mut c = from;
                while c < to && got.len() < n {
                    let sector = self.table() + (c / per) as u64;
                    if sector != held {
                        if !dev.read(sector, &mut b) {
                            return None;
                        }
                        held = sector;
                    }
                    if le32(&b, ((c % per) * 4) as usize) & 0x0FFF_FFFF == 0 && !among(kept, c) {
                        got.push(c);
                    }
                    c += 1;
                }
            }
            if got.len() == n || kept.is_empty() {
                break;
            }
        }
        if got.len() < n {
            return None;
        }
        // Each entry to the next, a sector's worth of entries at a time.
        let mut i = 0;
        while i < got.len() {
            let sector = got[i] / per;
            let mut j = i;
            while j < got.len() && got[j] / per == sector {
                j += 1;
            }
            for copy in 0..self.copies {
                if !self.mirrored && copy != self.active {
                    continue;
                }
                let lba = self.fat_start + copy as u64 * self.fat_sectors as u64 + sector as u64;
                let mut s = [0u8; 512];
                if !dev.read(lba, &mut s) {
                    if i > 0 {
                        self.release(dev, got[0]);
                    }
                    return None;
                }
                for k in i..j {
                    let at = ((got[k] % per) * 4) as usize;
                    let next = if k + 1 < got.len() { got[k + 1] } else { END };
                    let raw = le32(&s, at);
                    s[at..at + 4].copy_from_slice(&((raw & 0xF000_0000) | (next & 0x0FFF_FFFF)).to_le_bytes());
                }
                if !dev.write(lba, &s) {
                    if i > 0 {
                        self.release(dev, got[0]);
                    }
                    return None;
                }
            }
            for _ in i..j {
                self.count(true, false);
            }
            i = j;
        }
        self.hint.store(*got.last().unwrap_or(&2), Ordering::Relaxed);
        self.fsinfo_stale.store(true, Ordering::Relaxed);
        Some(got)
    }

    /// Makes the chain at least `want` clusters long.
    fn grow_chain(&self, dev: &mut (impl Blocks + ?Sized), body: &mut Body, want: u64) -> bool {
        let have = body.clusters();
        if want <= have {
            return true;
        }
        let Some(more) = self.claim_many(dev, (want - have) as usize) else { return false };
        match body.last() {
            Some(last) => {
                if !self.set_entry(dev, last, more[0]) {
                    self.release(dev, more[0]);
                    return false;
                }
            }
            None => body.first = more[0],
        }
        for c in more {
            body.push(c);
        }
        true
    }

    /// Cuts the chain to its first `keep` clusters and frees the rest -
    /// the record must already say no more than `keep` clusters' worth.
    fn cut_chain(&self, dev: &mut (impl Blocks + ?Sized), body: &mut Body, keep: u64) -> bool {
        if keep >= body.clusters() {
            return true;
        }
        let Some(after) = body.cluster(keep) else { return true };
        if keep == 0 {
            body.first = 0;
        } else {
            let Some(last) = body.cluster(keep - 1) else { return false };
            if !self.set_entry(dev, last, END) {
                return false;
            }
        }
        self.release(dev, after);
        body.cut(keep);
        true
    }

    /// Writes `data` at byte `offset` of a file through its runs, which
    /// must already reach that far. A sector only partly covered is read
    /// first if any of it is still the file's (`valid` is how much of the
    /// file holds real bytes), so what is around the new bytes survives;
    /// sectors covered whole go out as one command per run.
    fn write_range(&self, dev: &mut (impl Blocks + ?Sized), runs: &[(u32, u32)], offset: u64,
                   data: &[u8], valid: u64) -> bool {
        let cluster = self.cluster_bytes() as u64;
        let per = self.bytes_per_sector as u64;
        let mut done = 0usize;
        let mut run_start = 0u64;
        for &(first, count) in runs {
            if done == data.len() {
                break;
            }
            let run_len = count as u64 * cluster;
            let at = offset + done as u64;
            if at >= run_start + run_len {
                run_start += run_len;
                continue;
            }
            let within = at - run_start;
            let n = ((run_len - within) as usize).min(data.len() - done);
            let mut lba = self.cluster_lba(first) + within / per;
            let mut piece = &data[done..done + n];
            // Where in the file the sector at `lba` begins.
            let mut sector_at = at - within % per;
            let mut skip = (within % per) as usize;
            while !piece.is_empty() {
                if skip == 0 && piece.len() >= per as usize {
                    // Whole sectors, as many as there are in one go.
                    let whole = piece.len() / per as usize * per as usize;
                    if !dev.write_data(lba, &piece[..whole]) {
                        return false;
                    }
                    lba += (whole as u64) / per;
                    sector_at += whole as u64;
                    piece = &piece[whole..];
                    continue;
                }
                // Part of one sector.
                let take = (per as usize - skip).min(piece.len());
                let mut s = [0u8; 512];
                if sector_at < valid && !dev.read(lba, &mut s) {
                    return false;
                }
                s[skip..skip + take].copy_from_slice(&piece[..take]);
                if !dev.write_data(lba, &s) {
                    return false;
                }
                piece = &piece[take..];
                lba += 1;
                sector_at += per;
                skip = 0;
            }
            done += n;
            run_start += run_len;
        }
        done == data.len()
    }

    /// Zeroes bytes `from..to` of a file. The clusters a file grows into
    /// hold whatever was there before, and the gap between the old end
    /// and a write past it must read as zeroes - on Windows it does.
    fn zero_range(&self, dev: &mut (impl Blocks + ?Sized), runs: &[(u32, u32)], from: u64, to: u64,
                  valid: u64) -> bool {
        const PIECE: usize = 64 * 1024;
        let zeroes = alloc::vec![0u8; PIECE.min((to - from) as usize)];
        let mut at = from;
        while at < to {
            let n = ((to - at) as usize).min(PIECE);
            if !self.write_range(dev, runs, at, &zeroes[..n], valid) {
                return false;
            }
            at += n as u64;
        }
        true
    }

    /// Writes `data` at `offset` in the file at `place`, growing it if
    /// the write ends past its end, and zero-filling between the old end
    /// and `offset` if it starts past it. Only the clusters the bytes
    /// land in are written, plus the record when the size or the first
    /// cluster changed. `body` is the caller's picture of the file and is
    /// kept up to date.
    pub fn write_at(&self, dev: &mut (impl Blocks + ?Sized), place: &mut Place, body: &mut Body,
                    offset: u64, data: &[u8]) -> bool {
        let done = self.write_at_inner(dev, place, body, offset, data);
        self.sync_fsinfo(dev);
        done
    }

    fn write_at_inner(&self, dev: &mut (impl Blocks + ?Sized), place: &mut Place, body: &mut Body,
                      offset: u64, data: &[u8]) -> bool {
        if data.is_empty() {
            return true;
        }
        let Some(end) = offset.checked_add(data.len() as u64) else { return false };
        if end > MOST_BYTES {
            return false;
        }
        let cluster = self.cluster_bytes() as u64;
        let (old_first, old_size, old_clusters) = (body.first, body.size, body.clusters());
        let new_size = end.max(old_size);
        if !self.grow_chain(dev, body, new_size.div_ceil(cluster)) {
            return false;
        }
        let written = (offset <= old_size || self.zero_range(dev, &body.runs, old_size, offset, old_size))
            && self.write_range(dev, &body.runs, offset, data, old_size.max(offset))
            && ((new_size == old_size && body.first == old_first)
                || self.set_record(dev, place, body.first, new_size));
        if !written {
            // Whatever was claimed for this write goes back; the record
            // never learned of it.
            self.cut_chain(dev, body, old_clusters);
            body.first = old_first;
            return false;
        }
        body.size = new_size;
        true
    }

    /// Makes a file `len` bytes long: zeroes on the end if it grows,
    /// clusters freed if it shrinks. What `SetEndOfFile` asks for.
    pub fn set_len(&self, dev: &mut (impl Blocks + ?Sized), place: &mut Place, body: &mut Body, len: u64) -> bool {
        let done = self.set_len_inner(dev, place, body, len);
        self.sync_fsinfo(dev);
        done
    }

    fn set_len_inner(&self, dev: &mut (impl Blocks + ?Sized), place: &mut Place, body: &mut Body, len: u64) -> bool {
        if len > MOST_BYTES {
            return false;
        }
        let cluster = self.cluster_bytes() as u64;
        let keep = len.div_ceil(cluster);
        if len == body.size {
            return true;
        }
        if len > body.size {
            let (old_first, old_clusters) = (body.first, body.clusters());
            if !self.grow_chain(dev, body, keep)
                || !self.zero_range(dev, &body.runs, body.size, len, body.size)
                || !self.set_record(dev, place, body.first, len)
            {
                self.cut_chain(dev, body, old_clusters);
                body.first = old_first;
                return false;
            }
            body.size = len;
            return true;
        }
        // Shorter: the record first, then the clusters it no longer
        // claims. An empty file has no chain at all, as `create` makes
        // one: first cluster zero.
        let first = if keep == 0 { 0 } else { body.first };
        if !self.set_record(dev, place, first, len) {
            return false;
        }
        body.size = len;
        self.cut_chain(dev, body, keep)
    }
}

/// The pieces above that only make sense from inside this file, exposed
/// for the host-side tests in `tools/fatcheck`, which build this file
/// as it is rather than a copy of it.
#[allow(dead_code)]
pub mod inspect {
    pub fn checksum(short: &[u8; 11]) -> u8 {
        super::checksum(short)
    }
    pub fn creatable(name: &str) -> bool {
        super::creatable(name).is_some()
    }
    /// The alias a name would get in a directory already holding the
    /// given short names, as `NAME~1.TXT`; and whether it needs a long
    /// name at all.
    pub fn alias_among(name: &str, taken: &[&str]) -> Option<(alloc::string::String, bool)> {
        if let Some(s) = super::as_short(name) {
            return Some((super::short_text(&s, 0), false));
        }
        let s = super::alias(name, |s| {
            let t = super::short_text(s, 0);
            taken.iter().any(|x| super::same_name(x, &t))
        })?;
        Some((super::short_text(&s, 0), true))
    }
    pub fn cp437_len() -> usize {
        super::CP437_HIGH.chars().count()
    }
}
