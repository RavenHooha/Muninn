//! NTFS, read-only.
//!
//! Windows' own filesystem, read so that Muninn can see the laptop's
//! Windows partition: list it, open files, read them byte for byte. There
//! is no way to write. The device handle this takes (`Sectors`) has no
//! write method, so read-only is a fact of the types rather than a flag
//! something could forget to check.
//!
//! The format in one paragraph. Everything on the volume, the metadata
//! included, is a file, and a file is a record in the Master File Table
//! ($MFT). A record is a list of typed attributes. An attribute's value is
//! either resident (inside the record) or non-resident (in clusters that a
//! run list describes). A file whose attributes do not fit in one record
//! spills into extension records named by an $ATTRIBUTE_LIST. Directories
//! are B+ trees of file names, the root in the record ($INDEX_ROOT) and the
//! rest in fixed-size INDX records ($INDEX_ALLOCATION). The $MFT is itself
//! a file, record 0, so reading anything starts by reading record 0 from
//! where the boot sector says it is.
//!
//! NTFS has no public specification. Facts here come from Microsoft's
//! published documents (MS-FSCC for reparse points and attribute flags)
//! and the Linux-NTFS project's format documentation; `design/NTFS.md`
//! has the details and the list of sources. No code from any other
//! implementation was used.
//!
//! Every byte read from the disk is treated as hostile. Offsets and
//! lengths are checked before use, arithmetic on disk values is checked,
//! and every loop that follows disk structure has a bound: at most 512
//! attributes per record, 1,024 extension records per file, an index 32
//! levels deep (with a visited set against cycles), a million runs per
//! stream, 32 reparse points followed per path. A structure that fails a
//! check makes the file it belongs to `Corrupt`, with a reason; the rest
//! of the volume stays readable.
//!
//! What this refuses, with a reason rather than wrong bytes: BitLocker
//! volumes, NTFS-compressed files, EFS-encrypted files, files that are
//! backed by a WIM image somewhere else, OneDrive files whose data is not
//! on the disk, deduplicated files, and links that point off this volume.
//! Files Windows keeps compressed by its overlay filter are read
//! (`wof.rs`).
//!
//! The file builds both in the kernel and on the host (`tools/ntfscheck`
//! includes it by path), so it uses only `core` and `alloc` and reports
//! everything through return values.

use alloc::boxed::Box;
use alloc::collections::{BTreeMap, BTreeSet};
use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec;
use alloc::vec::Vec;
use core::cmp::Ordering;

/// Whatever can hand us sectors of the volume. Read-only: there is no write method.
pub trait Sectors {
    /// Reads `into.len() / sector_size()` consecutive sectors starting at `lba`
    /// (relative to the start of the volume). `into.len()` is always a non-zero
    /// multiple of `sector_size()`. False on any failure (including out of range).
    fn read(&mut self, lba: u64, into: &mut [u8]) -> bool;
    fn sector_size(&self) -> u32;
    fn sectors(&self) -> u64;
}

#[derive(Debug, Clone, PartialEq)]
pub enum Error {
    NotFound,
    NotADirectory,
    IsADirectory,
    /// Sector 0 says -FVE-FS-: BitLocker. Never parsed as plaintext.
    Bitlocker,
    NotNtfs,
    /// On-disk structure failed a check; the String says which (record number etc).
    Corrupt(String),
    /// A feature we refuse clearly: "NTFS-compressed", "EFS-encrypted",
    /// "WOF-compressed (CompactOS)", "OneDrive online-only", "dedup",
    /// "reparse point leads off this volume", etc.
    Unsupported(String),
    Io,
    /// Reparse points nested past the limit.
    Loop,
}

#[derive(Debug, Clone)]
pub struct VolumeInfo {
    pub label: String,
    pub serial: u64,
    pub sector_size: u32,
    pub cluster_size: u32,
    pub record_size: u32,
    pub index_record_size: u32,
    pub total_clusters: u64,
    pub mft_lcn: u64,
    pub version: (u8, u8),
    /// $VOLUME_INFORMATION flag 0x0001.
    pub dirty: bool,
    /// From the $LogFile restart area: Some(true) clean, Some(false) not clean
    /// (Windows hibernated / Fast Startup / crashed), None if it couldn't be judged.
    pub log_clean: Option<bool>,
    /// From the first 4 bytes of \hiberfil.sys: Some(true) if 'hibr'/'HIBR'
    /// (live image), Some(false) if present but not live, None if no hiberfil.sys
    /// (or it could not be read).
    pub hiberfil_live: Option<bool>,
}

/// One file's attributes, Windows-shaped.
#[derive(Debug, Clone, Default)]
pub struct Attr {
    /// File reference: record number in the low 48 bits, sequence in the high 16.
    pub file: u64,
    pub directory: bool,
    /// Unnamed $DATA data size (0 for directories).
    pub size: u64,
    pub allocated: u64,
    /// FILETIMEs (100 ns since 1601) from $STANDARD_INFORMATION (or the $FILE_NAME copy in list()).
    pub created: u64,
    pub modified: u64,
    pub changed: u64,
    pub accessed: u64,
    /// Windows FILE_ATTRIBUTE_* bits (from $STANDARD_INFORMATION's DOS flags, plus
    /// FILE_ATTRIBUTE_DIRECTORY 0x10 for directories, REPARSE_POINT 0x400 when a
    /// reparse point exists; 0x80 NORMAL when nothing else is set).
    pub attributes: u32,
    /// The record's link count. Zero in list(), which does not read records.
    pub links: u16,
    /// 0 if none.
    pub reparse_tag: u32,
}

#[derive(Debug, Clone)]
pub struct DirEntry {
    /// The Win32 (or POSIX) name, UTF-8 (unpaired surrogates become U+FFFD).
    pub name: String,
    /// The DOS 8.3 name if the file has a separate one.
    pub short: Option<String>,
    /// From the index entry's $FILE_NAME copy - no per-entry record read (this is
    /// what Windows' FindFirstFile returns too; sizes may be stale, stat() is authoritative).
    pub attr: Attr,
}

/// A file's unnamed $DATA, ready for positional reads: either the bytes
/// themselves (resident) or the run list merged from every extent.
pub struct Stream {
    size: u64,
    init: u64,
    data: Data,
}

enum Data {
    Resident(Vec<u8>),
    Runs(Vec<Run>),
    /// A file Windows keeps compressed (`wof.rs`): what it holds is in
    /// another stream of it, in chunks, and is unpacked as it is read.
    Wof(alloc::boxed::Box<Wof>),
}

struct Wof {
    layout: crate::wof::Layout,
    /// The packed stream's table of where its chunks are.
    table: Vec<u8>,
    packed: Stream,
}

impl Stream {
    pub fn size(&self) -> u64 {
        self.size
    }

    /// Bytes from here to `size()` were never written and read as zeros.
    pub fn initialized(&self) -> u64 {
        self.init
    }

    /// How many runs the merged run list has (0 when resident). For
    /// diagnostics: how fragmented the file is.
    pub fn runs(&self) -> usize {
        match &self.data {
            Data::Resident(_) => 0,
            Data::Runs(r) => r.len(),
            Data::Wof(w) => w.packed.runs(),
        }
    }

    pub fn resident(&self) -> bool {
        matches!(self.data, Data::Resident(_))
    }

    /// How the file is packed, if Windows keeps it compressed.
    pub fn packed_as(&self) -> Option<&'static str> {
        match &self.data {
            Data::Wof(w) => Some(w.layout.algorithm.name()),
            _ => None,
        }
    }

    fn empty() -> Stream {
        Stream { size: 0, init: 0, data: Data::Resident(Vec::new()) }
    }
}

/// One run of a run list: `len` clusters starting at virtual cluster
/// `vcn`, stored from logical cluster `lcn`, or a hole if `lcn` is None.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Run {
    pub vcn: u64,
    pub lcn: Option<u64>,
    pub len: u64,
}

// Record numbers with meaning of their own.
const MFT: u64 = 0;
const LOGFILE: u64 = 2;
const VOLUME: u64 = 3;
const ROOT: u64 = 5;
const UPCASE: u64 = 10;
/// Records below this are metafiles ($MFT ... $Extend and reserved ones),
/// hidden from the root listing as Explorer hides them.
const FIRST_USER: u64 = 16;

const REF_MASK: u64 = (1 << 48) - 1;

// Attribute types.
const AT_STANDARD_INFORMATION: u32 = 0x10;
const AT_ATTRIBUTE_LIST: u32 = 0x20;
const AT_FILE_NAME: u32 = 0x30;
const AT_VOLUME_NAME: u32 = 0x60;
const AT_VOLUME_INFORMATION: u32 = 0x70;
const AT_DATA: u32 = 0x80;
const AT_INDEX_ROOT: u32 = 0x90;
const AT_INDEX_ALLOCATION: u32 = 0xA0;
const AT_BITMAP: u32 = 0xB0;
const AT_REPARSE_POINT: u32 = 0xC0;
const AT_LOGGED_UTILITY_STREAM: u32 = 0x100;
const AT_END: u32 = 0xFFFF_FFFF;

// Attribute header flags.
const ATTR_COMPRESSED: u16 = 0x0001;
const ATTR_ENCRYPTED: u16 = 0x4000;

// Record header flags.
const REC_IN_USE: u16 = 0x0001;
const REC_DIRECTORY: u16 = 0x0002;

// Windows file attribute bits we add or test.
const FILE_ATTRIBUTE_DIRECTORY: u32 = 0x10;
const FILE_ATTRIBUTE_NORMAL: u32 = 0x80;
const FILE_ATTRIBUTE_SPARSE_FILE: u32 = 0x200;
const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
const FILE_ATTRIBUTE_OFFLINE: u32 = 0x1000;
const FILE_ATTRIBUTE_ENCRYPTED: u32 = 0x4000;
const FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS: u32 = 0x40_0000;
/// In $FILE_NAME flags only: the file is a directory (has an $I30 index).
const FILE_NAME_DIRECTORY: u32 = 0x1000_0000;
/// In $FILE_NAME flags only: the file has a view index ($Secure and the like).
const FILE_NAME_VIEW_INDEX: u32 = 0x2000_0000;

// Reparse tags (MS-FSCC 2.1.2.1).
const IO_REPARSE_TAG_MOUNT_POINT: u32 = 0xA000_0003;
const IO_REPARSE_TAG_SYMLINK: u32 = 0xA000_000C;
const IO_REPARSE_TAG_DEDUP: u32 = 0x8000_0013;
const IO_REPARSE_TAG_WOF: u32 = 0x8000_0017;
/// The cloud-file tags are 0x9000_001A with any value in bits 12-15.
const IO_REPARSE_TAG_CLOUD_MASK: u32 = 0xFFFF_0FFF;
const IO_REPARSE_TAG_CLOUD: u32 = 0x9000_001A;
/// Symlink flag: the target is relative to the link's directory.
const SYMLINK_FLAG_RELATIVE: u32 = 1;

// $FILE_NAME namespaces.
const NS_DOS: u8 = 2;
const NS_WIN32_AND_DOS: u8 = 3;

// Bounds on work, from design/NTFS.md "Security".
const MAX_ATTRS: usize = 512;
const MAX_EXTENSIONS: usize = 1024;
const MAX_DEPTH: usize = 32;
const MAX_RUNS: usize = 1 << 20;
const MAX_FOLLOWS: usize = 32;
/// Index nodes visited by one listing. System32 has around a thousand.
const MAX_NODES: usize = 1 << 16;
/// Entries in one index node: a 64 KiB node of 16-byte entries.
const MAX_NODE_ENTRIES: usize = 4096;
/// The most names one directory listing gathers. Windows' biggest
/// directories (WinSxS, System32) hold tens of thousands; the bound is
/// what keeps a hostile index - 65,536 nodes of 4,096 entries each - from
/// asking the kernel heap for gigabytes.
const MAX_LIST_ENTRIES: usize = 1 << 17;
/// An attribute list larger than this is not one a real file has: 1,024
/// extension records' worth of entries is well under it.
const MAX_LIST_BYTES: u64 = 1 << 20;
/// An index bitmap: one bit per INDX record, so this many bytes is eight
/// million nodes.
const MAX_BITMAP_BYTES: u64 = 1 << 20;
/// A reparse point's data is at most 16 KiB (MS-FSCC).
const MAX_REPARSE_BYTES: u64 = 16 * 1024;
/// Fixed-up records kept in memory. Directory walks and stats touch the
/// same few records again and again; 256 is up to 1 MiB at 4 KiB records.
const CACHE_RECORDS: usize = 256;

/// The update sequence stride. Every 512 bytes of a multi-sector structure
/// carries a check value in its last two bytes, whatever the sector size.
const STRIDE: usize = 512;

// ---------------------------------------------------------------------
// Little-endian fields that cannot panic: None when out of range.

fn u8_at(b: &[u8], o: usize) -> Option<u8> {
    b.get(o).copied()
}

fn u16_at(b: &[u8], o: usize) -> Option<u16> {
    Some(u16::from_le_bytes(b.get(o..o.checked_add(2)?)?.try_into().ok()?))
}

fn u32_at(b: &[u8], o: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(o..o.checked_add(4)?)?.try_into().ok()?))
}

fn u64_at(b: &[u8], o: usize) -> Option<u64> {
    Some(u64::from_le_bytes(b.get(o..o.checked_add(8)?)?.try_into().ok()?))
}

fn utf16(b: &[u8]) -> Vec<u16> {
    b.as_chunks::<2>().0.iter().map(|c| u16::from_le_bytes(*c)).collect()
}

fn to_string(units: &[u16]) -> String {
    char::decode_utf16(units.iter().copied())
        .map(|r| r.unwrap_or(char::REPLACEMENT_CHARACTER))
        .collect()
}

fn corrupt(what: String) -> Error {
    Error::Corrupt(what)
}

fn short(what: &str) -> Error {
    Error::Corrupt(String::from(what))
}

fn unsupported(what: &str) -> Error {
    Error::Unsupported(String::from(what))
}

// ---------------------------------------------------------------------
// Building blocks. Public so the host harness can test each one alone.

/// What the boot sector says, after checking.
#[derive(Debug, Clone, Copy)]
pub struct Boot {
    pub bytes_per_sector: u32,
    pub cluster_size: u32,
    pub record_size: u32,
    pub index_record_size: u32,
    pub total_sectors: u64,
    pub total_clusters: u64,
    pub mft_lcn: u64,
    pub mftmirr_lcn: u64,
    pub serial: u64,
}

/// Checks a boot sector. `volume_bytes` is how long the volume is, so a
/// boot sector claiming more than that is caught here.
pub fn parse_boot(b: &[u8], volume_bytes: u64) -> Result<Boot, Error> {
    let oem = b.get(3..11).ok_or(Error::NotNtfs)?;
    // BitLocker keeps its own boot sector and the volume behind it is
    // ciphertext; say so rather than reporting garbage as corruption.
    if oem == b"-FVE-FS-" {
        return Err(Error::Bitlocker);
    }
    if oem != b"NTFS    " {
        return Err(Error::NotNtfs);
    }
    if b.get(510..512) != Some(&[0x55, 0xAA][..]) {
        return Err(Error::NotNtfs);
    }
    let bps = u16_at(b, 0x0B).ok_or(Error::NotNtfs)? as u32;
    if !matches!(bps, 512 | 1024 | 2048 | 4096) {
        return Err(corrupt(format!("boot sector: {} bytes per sector", bps)));
    }
    // Sectors per cluster is a power of two up to 128 as itself; above
    // 0x80 it is a negative exponent, 2^(256 - v), which is how Windows 10
    // encodes clusters of 128 KiB and more.
    let spc = u8_at(b, 0x0D).ok_or(Error::NotNtfs)? as u32;
    let shift = if spc == 0 {
        return Err(short("boot sector: zero sectors per cluster"));
    } else if spc <= 0x80 {
        if !spc.is_power_of_two() {
            return Err(corrupt(format!("boot sector: {} sectors per cluster", spc)));
        }
        spc.trailing_zeros()
    } else {
        256 - spc
    };
    // Clusters go up to 2 MiB.
    if shift > 12 {
        return Err(corrupt(format!("boot sector: cluster of 2^{} sectors", shift)));
    }
    let cluster = bps << shift;
    if cluster > 2 * 1024 * 1024 {
        return Err(corrupt(format!("boot sector: {}-byte clusters", cluster)));
    }
    let total_sectors = u64_at(b, 0x28).ok_or(Error::NotNtfs)?;
    let bytes = total_sectors
        .checked_mul(bps as u64)
        .ok_or_else(|| short("boot sector: volume size overflows"))?;
    if total_sectors == 0 || bytes > volume_bytes {
        return Err(corrupt(format!(
            "boot sector: {} bytes of volume in a {}-byte partition",
            bytes, volume_bytes
        )));
    }
    let total_clusters = bytes / cluster as u64;
    let mft_lcn = u64_at(b, 0x30).ok_or(Error::NotNtfs)?;
    let mftmirr_lcn = u64_at(b, 0x38).ok_or(Error::NotNtfs)?;
    if mft_lcn >= total_clusters || mftmirr_lcn >= total_clusters {
        return Err(short("boot sector: $MFT or $MFTMirr outside the volume"));
    }
    let record_size = record_bytes(u8_at(b, 0x40).ok_or(Error::NotNtfs)? as i8, cluster)
        .ok_or_else(|| short("boot sector: bad MFT record size"))?;
    let index_record_size = record_bytes(u8_at(b, 0x44).ok_or(Error::NotNtfs)? as i8, cluster)
        .ok_or_else(|| short("boot sector: bad index record size"))?;
    Ok(Boot {
        bytes_per_sector: bps,
        cluster_size: cluster,
        record_size,
        index_record_size,
        total_sectors,
        total_clusters,
        mft_lcn,
        mftmirr_lcn,
        serial: u64_at(b, 0x48).ok_or(Error::NotNtfs)?,
    })
}

/// The boot sector's size encoding for MFT and index records: a positive
/// value counts clusters, a negative one -n means 2^n bytes (0xF6 = 1024).
/// The result must be a power of two between 512 bytes and 64 KiB, since
/// the fixups work in 512-byte strides.
fn record_bytes(v: i8, cluster: u32) -> Option<u32> {
    let bytes = if v > 0 {
        cluster.checked_mul(v as u32)?
    } else if v < 0 {
        let n = -(v as i32);
        if !(9..=16).contains(&n) {
            return None;
        }
        1u32 << n
    } else {
        return None;
    };
    if !bytes.is_power_of_two() || !(512..=65536).contains(&bytes) {
        return None;
    }
    Some(bytes)
}

/// Undoes the update sequence (fixups) of a multi-sector structure in
/// place. The last two bytes of every 512-byte stride were replaced, when
/// the structure was written, by the update sequence number; the real
/// bytes are kept in the update sequence array. A stride whose last two
/// bytes are not the sequence number was not written with the rest - the
/// structure was torn by a partial write - and the whole thing is refused.
pub fn apply_fixups(buf: &mut [u8]) -> Result<(), &'static str> {
    if buf.is_empty() || !buf.len().is_multiple_of(STRIDE) {
        return Err("size is not a multiple of 512");
    }
    let usa = u16_at(buf, 4).ok_or("too short")? as usize;
    let count = u16_at(buf, 6).ok_or("too short")? as usize;
    let strides = buf.len() / STRIDE;
    if count != strides + 1 {
        return Err("update sequence size doesn't match the structure");
    }
    // The array sits in the first stride, before the bytes it protects,
    // and starts on an even offset past the header's first eight bytes.
    let end = usa + 2 * count;
    if usa < 8 || usa % 2 != 0 || end > STRIDE - 2 {
        return Err("update sequence array out of place");
    }
    let usn = [buf[usa], buf[usa + 1]];
    for i in 0..strides {
        let at = (i + 1) * STRIDE - 2;
        if buf[at..at + 2] != usn {
            return Err("torn write (update sequence mismatch)");
        }
    }
    for i in 0..strides {
        let at = (i + 1) * STRIDE - 2;
        let from = usa + 2 + 2 * i;
        buf[at] = buf[from];
        buf[at + 1] = buf[from + 1];
    }
    Ok(())
}

/// Decodes a run list (mapping pairs). Each run is a header byte - low
/// nibble the byte count of the length, high nibble the byte count of the
/// LCN offset - then the length (unsigned) and the offset (signed,
/// relative to the previous run's LCN). An offset of zero bytes is a
/// hole. A zero header ends the list. The runs must cover exactly the
/// VCNs the attribute says, `start` to `last`, and stay inside the
/// volume's `clusters`.
pub fn decode_runs(b: &[u8], start: u64, last: u64, clusters: u64) -> Result<Vec<Run>, &'static str> {
    // An empty attribute is written with last = start - 1 (so -1 for one
    // that starts at zero).
    let want = if last == start.wrapping_sub(1) {
        0
    } else if last >= start {
        (last - start).checked_add(1).ok_or("VCN range overflows")?
    } else {
        return Err("last VCN before first");
    };
    let mut runs = Vec::new();
    let mut at = 0usize;
    let mut lcn: i64 = 0;
    let mut vcn = start;
    loop {
        let h = *b.get(at).ok_or("run list runs off its attribute")?;
        if h == 0 {
            break;
        }
        let ln = (h & 0x0F) as usize;
        let on = (h >> 4) as usize;
        if ln == 0 || ln > 8 || on > 8 {
            return Err("bad run header");
        }
        let body = b.get(at + 1..at + 1 + ln + on).ok_or("run list runs off its attribute")?;
        let mut len = 0u64;
        for (i, &x) in body[..ln].iter().enumerate() {
            len |= (x as u64) << (8 * i);
        }
        if len == 0 || len > i64::MAX as u64 {
            return Err("bad run length");
        }
        let run_lcn = if on == 0 {
            None
        } else {
            let mut d = 0i64;
            for (i, &x) in body[ln..].iter().enumerate() {
                d |= (x as i64) << (8 * i);
            }
            // Sign-extend from the top byte actually stored.
            if on < 8 && body[ln + on - 1] & 0x80 != 0 {
                d |= -1i64 << (8 * on);
            }
            lcn = lcn.checked_add(d).ok_or("run LCN overflows")?;
            if lcn < 0 {
                return Err("run before the start of the volume");
            }
            let end = (lcn as u64).checked_add(len).ok_or("run overflows")?;
            if end > clusters {
                return Err("run past the end of the volume");
            }
            Some(lcn as u64)
        };
        if runs.len() >= MAX_RUNS {
            return Err("more than a million runs");
        }
        runs.push(Run { vcn, lcn: run_lcn, len });
        vcn = vcn.checked_add(len).ok_or("VCN overflows")?;
        at += 1 + ln + on;
    }
    if vcn - start != want {
        return Err("runs don't cover the attribute's VCNs");
    }
    Ok(runs)
}

/// $I30 collation: each UTF-16 unit mapped through the volume's $UpCase
/// table, compared as numbers, the shorter name first on a common prefix;
/// names equal that way are then ordered by their raw units, so names
/// that differ only in case (possible in the POSIX namespace) still have
/// an order.
pub fn collate(upcase: &[u16], a: &[u16], b: &[u16]) -> Ordering {
    match collate_ci(upcase, a, b) {
        Ordering::Equal => a.cmp(b),
        o => o,
    }
}

fn up(upcase: &[u16], c: u16) -> u16 {
    upcase.get(c as usize).copied().unwrap_or(c)
}

/// The case-insensitive half of `collate`.
pub fn collate_ci(upcase: &[u16], a: &[u16], b: &[u16]) -> Ordering {
    for (x, y) in a.iter().zip(b.iter()) {
        match up(upcase, *x).cmp(&up(upcase, *y)) {
            Ordering::Equal => {}
            o => return o,
        }
    }
    a.len().cmp(&b.len())
}

/// The fields of a record header this reader uses, after checking.
#[derive(Debug, Clone, Copy)]
pub struct Header {
    pub seq: u16,
    pub links: u16,
    pub flags: u16,
    pub first: usize,
    pub used: usize,
    pub base: u64,
}

/// Checks a fixed-up MFT record's header against the record size and,
/// when the record carries its own number (XP and later), against `n`.
pub fn record_header(buf: &[u8], n: u64) -> Result<Header, String> {
    if buf.get(0..4) != Some(&b"FILE"[..]) {
        return Err(String::from("not a FILE record"));
    }
    let usa = u16_at(buf, 4).ok_or("short")? as usize;
    let first = u16_at(buf, 0x14).ok_or("short")? as usize;
    let used = u32_at(buf, 0x18).ok_or("short")? as usize;
    let alloc = u32_at(buf, 0x1C).ok_or("short")? as usize;
    if alloc != buf.len() || used > alloc || used < 0x18 {
        return Err(format!("bad sizes (used {}, allocated {})", used, alloc));
    }
    if first < 0x18 || first % 8 != 0 || first.checked_add(4).is_none_or(|e| e > used) {
        return Err(format!("first attribute at {}", first));
    }
    if usa >= 0x30 {
        let own = u32_at(buf, 0x2C).ok_or("short")? as u64;
        if own != n & 0xFFFF_FFFF {
            return Err(format!("says it is record {}", own));
        }
    }
    Ok(Header {
        seq: u16_at(buf, 0x10).ok_or("short")?,
        links: u16_at(buf, 0x12).ok_or("short")?,
        flags: u16_at(buf, 0x16).ok_or("short")?,
        first,
        used,
        base: u64_at(buf, 0x20).ok_or("short")?,
    })
}

/// One attribute, copied out of its record.
#[derive(Debug, Clone)]
struct Attribute {
    ty: u32,
    name: Vec<u16>,
    flags: u16,
    value: Value,
}

#[derive(Debug, Clone)]
enum Value {
    Resident(Vec<u8>),
    NonResident(Extent),
}

/// How many runs a set of attributes holds, for the budget in `gather`.
fn run_count(attrs: &[Attribute]) -> usize {
    attrs.iter().map(|a| match &a.value {
        Value::NonResident(e) => e.runs.len(),
        Value::Resident(_) => 0,
    }).sum()
}

/// A non-resident attribute's piece in one record. Sizes are meaningful
/// only in the extent that starts at VCN 0.
#[derive(Debug, Clone)]
struct Extent {
    start: u64,
    last: u64,
    alloc: u64,
    size: u64,
    init: u64,
    runs: Vec<Run>,
}

/// Walks a fixed-up record's attributes, keeping those `want` accepts.
/// Returns how many attributes there were in all, for the fuzz harness.
fn parse_attrs(
    buf: &[u8],
    h: &Header,
    clusters: u64,
    want: &dyn Fn(u32) -> bool,
    out: &mut Vec<Attribute>,
) -> Result<usize, String> {
    let mut at = h.first;
    for count in 0..MAX_ATTRS {
        let ty = u32_at(buf, at).ok_or("attribute walk runs off the record")?;
        if ty == AT_END {
            return Ok(count);
        }
        if at.checked_add(0x18).is_none_or(|e| e > h.used) {
            return Err(format!("attribute at {} runs off the record", at));
        }
        let len = u32_at(buf, at + 4).ok_or("short")? as usize;
        if len < 0x18 || len % 8 != 0 || at.checked_add(len).is_none_or(|e| e > h.used) {
            return Err(format!("attribute at {}: length {}", at, len));
        }
        let a = &buf[at..at + len];
        at += len;
        if !want(ty) {
            continue;
        }
        let nonres = u8_at(a, 8).ok_or("short")?;
        let name_len = u8_at(a, 9).ok_or("short")? as usize;
        let name_off = u16_at(a, 10).ok_or("short")? as usize;
        let flags = u16_at(a, 12).ok_or("short")?;
        let name = a
            .get(name_off..name_off + 2 * name_len)
            .ok_or_else(|| format!("attribute 0x{:x}: name outside it", ty))?;
        let name = utf16(name);
        let value = if nonres == 0 {
            let vlen = u32_at(a, 0x10).ok_or("short")? as usize;
            let voff = u16_at(a, 0x14).ok_or("short")? as usize;
            let v = a
                .get(voff..voff.checked_add(vlen).ok_or("overflow")?)
                .ok_or_else(|| format!("attribute 0x{:x}: value outside it", ty))?;
            Value::Resident(v.to_vec())
        } else {
            if len < 0x40 {
                return Err(format!("attribute 0x{:x}: non-resident header too short", ty));
            }
            let start = u64_at(a, 0x10).ok_or("short")?;
            let last = u64_at(a, 0x18).ok_or("short")?;
            let roff = u16_at(a, 0x20).ok_or("short")? as usize;
            let runs = a
                .get(roff..)
                .filter(|_| roff >= 0x40)
                .ok_or_else(|| format!("attribute 0x{:x}: run list outside it", ty))?;
            let runs = decode_runs(runs, start, last, clusters)
                .map_err(|e| format!("attribute 0x{:x}: {}", ty, e))?;
            Value::NonResident(Extent {
                start,
                last,
                alloc: u64_at(a, 0x28).ok_or("short")?,
                size: u64_at(a, 0x30).ok_or("short")?,
                init: u64_at(a, 0x38).ok_or("short")?,
                runs,
            })
        };
        out.push(Attribute { ty, name, flags, value });
    }
    Err(String::from("more than 512 attributes"))
}

/// Applies fixups to a raw record and walks every attribute. For the
/// host harness's corruption tests: any input must come back as Ok or
/// Err, never a panic.
pub fn check_record(buf: &mut [u8], n: u64, clusters: u64) -> Result<usize, String> {
    apply_fixups(buf).map_err(String::from)?;
    let h = record_header(buf, n)?;
    let mut out = Vec::new();
    parse_attrs(buf, &h, clusters, &|_| true, &mut out)
}

/// A $FILE_NAME value: from a record's attribute or an index key.
#[derive(Debug, Clone)]
struct FileName {
    created: u64,
    modified: u64,
    changed: u64,
    accessed: u64,
    alloc: u64,
    size: u64,
    flags: u32,
    reparse: u32,
    ns: u8,
    name: Vec<u16>,
}

impl FileName {
    fn parse(v: &[u8]) -> Option<FileName> {
        let n = u8_at(v, 0x40)? as usize;
        let name = v.get(0x42..0x42 + 2 * n)?;
        Some(FileName {
            created: u64_at(v, 0x08)?,
            modified: u64_at(v, 0x10)?,
            changed: u64_at(v, 0x18)?,
            accessed: u64_at(v, 0x20)?,
            alloc: u64_at(v, 0x28)?,
            size: u64_at(v, 0x30)?,
            flags: u32_at(v, 0x38)?,
            reparse: u32_at(v, 0x3C)?,
            ns: u8_at(v, 0x41)?,
            name: utf16(name),
        })
    }
}

/// One index entry. The last entry of a node has no key; it exists to
/// carry the right-most child.
#[derive(Debug, Clone)]
struct Entry {
    file: u64,
    child: Option<u64>,
    key: Option<FileName>,
}

/// Parses the entries of an index node whose node header is at `hdr`
/// (offsets in it are relative to the header itself).
fn parse_entries(buf: &[u8], hdr: usize) -> Result<Vec<Entry>, String> {
    let first = u32_at(buf, hdr).ok_or("node header outside the node")? as usize;
    let end = u32_at(buf, hdr + 4).ok_or("short")? as usize;
    let alloc = u32_at(buf, hdr + 8).ok_or("short")? as usize;
    let room = buf.len() - hdr.min(buf.len());
    if first < 0x10 || first > end || end > alloc || alloc > room {
        return Err(format!("node header (entries {}..{}, allocated {})", first, end, alloc));
    }
    let stop = hdr + end;
    let mut at = hdr + first;
    let mut out = Vec::new();
    while out.len() < MAX_NODE_ENTRIES {
        if at.checked_add(0x10).is_none_or(|e| e > stop) {
            return Err(String::from("index node ends without a last entry"));
        }
        let file = u64_at(buf, at).ok_or("short")?;
        let len = u16_at(buf, at + 8).ok_or("short")? as usize;
        let klen = u16_at(buf, at + 10).ok_or("short")? as usize;
        let flags = u16_at(buf, at + 12).ok_or("short")?;
        if len < 0x10 || len % 8 != 0 || at + len > stop {
            return Err(format!("index entry of length {}", len));
        }
        let e = &buf[at..at + len];
        let child = if flags & 1 != 0 {
            if len < 0x18 {
                return Err(String::from("index entry too short for its sub-node"));
            }
            Some(u64_at(e, len - 8).ok_or("short")?)
        } else {
            None
        };
        if flags & 2 != 0 {
            out.push(Entry { file, child, key: None });
            return Ok(out);
        }
        let room = len - 0x10 - if child.is_some() { 8 } else { 0 };
        if klen < 0x42 || klen > room {
            return Err(format!("index key of length {}", klen));
        }
        let key = FileName::parse(&e[0x10..0x10 + klen]).ok_or("index key's name outside it")?;
        out.push(Entry { file, child, key: Some(key) });
        at += len;
    }
    Err(String::from("too many entries in one index node"))
}

/// Reads bytes at any byte address of the volume, a sector at a time
/// through a bounce buffer only at an unaligned start or end; the aligned
/// middle goes from the device straight into `out`.
fn read_bytes(dev: &mut dyn Sectors, volume: u64, addr: u64, out: &mut [u8]) -> Result<(), Error> {
    let ss = dev.sector_size() as u64;
    let end = addr.checked_add(out.len() as u64).ok_or_else(|| short("read address overflows"))?;
    if end > volume || ss == 0 {
        return Err(corrupt(format!("read at byte {} past the end of the volume", addr)));
    }
    let mut a = addr;
    let mut o = 0usize;
    let mut bounce: Vec<u8> = Vec::new();
    while o < out.len() {
        let inside = (a % ss) as usize;
        let left = out.len() - o;
        if inside == 0 && left as u64 >= ss {
            let whole = left - left % ss as usize;
            if !dev.read(a / ss, &mut out[o..o + whole]) {
                return Err(Error::Io);
            }
            o += whole;
            a += whole as u64;
        } else {
            if bounce.is_empty() {
                // At most a sector.
                bounce = vec![0u8; ss as usize];
            }
            if !dev.read(a / ss, &mut bounce) {
                return Err(Error::Io);
            }
            let take = (ss as usize - inside).min(left);
            out[o..o + take].copy_from_slice(&bounce[inside..inside + take]);
            o += take;
            a += take as u64;
        }
    }
    Ok(())
}

/// Positional read from a stream; see `Ntfs::read`.
/// `Ntfs::read` for somebody who has a stream and the volume's `geometry`,
/// and not the volume: a file's bytes are where the stream says, and reading
/// them asks nothing of what the volume keeps.
pub fn read_at(dev: &mut dyn Sectors, geometry: (u64, u64), s: &Stream, offset: u64, into: &mut [u8]) -> Result<usize, Error> {
    stream_read(dev, geometry.0, geometry.1, s, offset, into)
}

fn stream_read(
    dev: &mut dyn Sectors,
    volume: u64,
    cluster: u64,
    s: &Stream,
    offset: u64,
    into: &mut [u8],
) -> Result<usize, Error> {
    if offset >= s.size {
        return Ok(0);
    }
    let n = (s.size - offset).min(into.len() as u64) as usize;
    let into = &mut into[..n];
    match &s.data {
        Data::Resident(v) => {
            let from = (offset as usize).min(v.len());
            let have = (v.len() - from).min(n);
            into[..have].copy_from_slice(&v[from..from + have]);
            into[have..].fill(0);
        }
        Data::Wof(w) => {
            // A chunk at a time: its packed bytes from the other stream,
            // unpacked straight into place when all of it is wanted and
            // by way of a chunk's worth of room when only part is.
            let chunk = w.layout.algorithm.chunk() as u64;
            let (mut packed, mut whole) = (Vec::new(), Vec::new());
            let mut done = 0usize;
            while done < n {
                let pos = offset + done as u64;
                let (i, inside) = (pos / chunk, (pos % chunk) as usize);
                let unpacked = w.layout.unpacked(i);
                let (from, len) = w.layout.packed(&w.table, w.packed.size, i)
                    .ok_or_else(|| corrupt(format!("a compressed file's chunk {} has no place in its stream", i)))?;
                // At most a chunk: 32 KiB.
                packed.resize(len, 0);
                if stream_read(dev, volume, cluster, &w.packed, from, &mut packed)? != len {
                    return Err(short("a compressed file's stream ends inside a chunk"));
                }
                let take = (unpacked - inside).min(n - done);
                let good = if inside == 0 && take == unpacked {
                    crate::wof::chunk(w.layout.algorithm, &packed, &mut into[done..done + take])
                } else {
                    // At most a chunk: 32 KiB.
                    whole.resize(unpacked, 0);
                    let good = crate::wof::chunk(w.layout.algorithm, &packed, &mut whole);
                    into[done..done + take].copy_from_slice(&whole[inside..inside + take]);
                    good
                };
                if !good {
                    return Err(corrupt(format!("a compressed file's chunk {} ({}) does not unpack", i, w.layout.algorithm.name())));
                }
                done += take;
            }
        }
        Data::Runs(runs) => {
            // Bytes from the initialized size on were never written: zeros,
            // whatever the clusters under them hold.
            let real = s.init.saturating_sub(offset).min(n as u64) as usize;
            into[real..].fill(0);
            let mut pos = offset;
            let mut done = 0usize;
            while done < real {
                let vcn = pos / cluster;
                let inside = pos % cluster;
                let i = runs.partition_point(|r| r.vcn + r.len <= vcn);
                let r = match runs.get(i) {
                    Some(r) if r.vcn <= vcn => *r,
                    _ => return Err(corrupt(format!("no run covers VCN {}", vcn))),
                };
                // Take as many following runs as continue this one on the
                // disk (or as holes), so the device sees one long read.
                let mut end = r.vcn + r.len;
                let mut j = i + 1;
                while let Some(nx) = runs.get(j) {
                    let follows = match (r.lcn, nx.lcn) {
                        (None, None) => true,
                        (Some(a), Some(b)) => b == a + (end - r.vcn),
                        _ => false,
                    };
                    if !follows || nx.vcn != end {
                        break;
                    }
                    end += nx.len;
                    j += 1;
                }
                let span = (end - vcn)
                    .checked_mul(cluster)
                    .and_then(|b| b.checked_sub(inside))
                    .ok_or_else(|| short("run span overflows"))?;
                let take = span.min((real - done) as u64) as usize;
                let piece = &mut into[done..done + take];
                match r.lcn {
                    None => piece.fill(0),
                    Some(l) => {
                        let addr = (l + (vcn - r.vcn))
                            .checked_mul(cluster)
                            .and_then(|b| b.checked_add(inside))
                            .ok_or_else(|| short("cluster address overflows"))?;
                        read_bytes(dev, volume, addr, piece)?;
                    }
                }
                done += take;
                pos += take as u64;
            }
        }
    }
    Ok(n)
}

/// A file's attributes, gathered from its base record and any extension
/// records its $ATTRIBUTE_LIST names.
struct File {
    rec: u64,
    seq: u16,
    flags: u16,
    links: u16,
    attrs: Vec<Attribute>,
    /// How many extension records the attributes came from.
    ext: usize,
}

impl File {
    fn fref(&self) -> u64 {
        self.rec | (self.seq as u64) << 48
    }

    fn find(&self, ty: u32, name: &[u16]) -> Option<&Attribute> {
        self.attrs.iter().find(|a| a.ty == ty && a.name == name)
    }

    fn resident(&self, ty: u32, name: &[u16]) -> Option<&[u8]> {
        match &self.find(ty, name)?.value {
            Value::Resident(v) => Some(v),
            Value::NonResident(_) => None,
        }
    }

    fn directory(&self) -> bool {
        self.flags & REC_DIRECTORY != 0
    }

    /// $STANDARD_INFORMATION's DOS attribute flags.
    fn dos(&self) -> u32 {
        self.resident(AT_STANDARD_INFORMATION, &[])
            .and_then(|v| u32_at(v, 0x20))
            .unwrap_or(0)
    }

    fn reparse(&self) -> Option<&Attribute> {
        self.attrs.iter().find(|a| a.ty == AT_REPARSE_POINT)
    }
}

/// The stream a file Windows keeps compressed has its bytes in.
const WOF_STREAM: [u16; 17] = {
    let name = b"WofCompressedData";
    let mut out = [0u16; 17];
    let mut i = 0;
    while i < 17 {
        out[i] = name[i] as u16;
        i += 1;
    }
    out
};

/// A file Windows keeps compressed is shown by Windows as a plain file:
/// its filter hides the reparse point it hangs the packing on and the
/// hole its data is. A program that saw either would treat the file as
/// something it is not.
fn as_windows_shows(attributes: &mut u32, tag: &mut u32) {
    if *tag == IO_REPARSE_TAG_WOF {
        *attributes &= !(FILE_ATTRIBUTE_REPARSE_POINT | FILE_ATTRIBUTE_SPARSE_FILE);
        if *attributes == 0 {
            *attributes = FILE_ATTRIBUTE_NORMAL;
        }
        *tag = 0;
    }
}

const I30: [u16; 4] = [b'$' as u16, b'I' as u16, b'3' as u16, b'0' as u16];
const EFS: [u16; 4] = [b'$' as u16, b'E' as u16, b'F' as u16, b'S' as u16];

/// Joins an attribute's extents into one stream. With `prefix`, used only
/// while bootstrapping the $MFT, extents that are missing are tolerated
/// and the stream ends where the first gap is.
fn assemble(attrs: &[&Attribute], cluster: u64, what: u64, prefix: bool) -> Result<Stream, Error> {
    let bad = |why: &str| corrupt(format!("record {}: {}", what, why));
    if let [one] = attrs {
        if let Value::Resident(v) = &one.value {
            return Ok(Stream { size: v.len() as u64, init: v.len() as u64, data: Data::Resident(v.clone()) });
        }
    }
    let mut ext: Vec<&Extent> = Vec::new();
    for a in attrs {
        match &a.value {
            Value::NonResident(e) => ext.push(e),
            Value::Resident(_) => return Err(bad("attribute both resident and not")),
        }
    }
    ext.sort_by_key(|e| e.start);
    let first = match ext.first() {
        Some(e) if e.start == 0 => *e,
        _ => return Err(bad("no extent starts at VCN 0")),
    };
    let mut runs: Vec<Run> = Vec::new();
    let mut next = 0u64;
    for e in &ext {
        if e.start != next {
            if prefix {
                break;
            }
            return Err(bad("extents leave a gap or overlap"));
        }
        if runs.len() + e.runs.len() > MAX_RUNS {
            return Err(bad("more than a million runs"));
        }
        runs.extend_from_slice(&e.runs);
        next = if e.runs.is_empty() { e.start } else { e.last.wrapping_add(1) };
    }
    let covered = next.checked_mul(cluster).ok_or_else(|| bad("stream size overflows"))?;
    let mut size = first.size;
    if size > covered {
        if !prefix {
            return Err(bad("data size beyond its runs"));
        }
        size = covered;
    }
    Ok(Stream { size, init: first.init.min(size), data: Data::Runs(runs) })
}

/// A small least-recently-used cache of fixed-up records.
struct Cache {
    slots: Vec<(u64, u64, Arc<[u8]>)>,
    tick: u64,
}

impl Cache {
    fn get(&mut self, n: u64) -> Option<Arc<[u8]>> {
        self.tick += 1;
        let t = self.tick;
        let s = self.slots.iter_mut().find(|s| s.0 == n)?;
        s.1 = t;
        Some(s.2.clone())
    }

    fn put(&mut self, n: u64, b: Arc<[u8]>) {
        self.tick += 1;
        if self.slots.len() < CACHE_RECORDS {
            self.slots.push((n, self.tick, b));
        } else if let Some(s) = self.slots.iter_mut().min_by_key(|s| s.1) {
            *s = (n, self.tick, b);
        }
    }
}

/// Which attributes `gather` should copy out. `first_only` skips the
/// extension records that hold only later extents of $DATA - enough for
/// sizes, which live in the first extent.
#[derive(Clone, Copy)]
struct Want<'a> {
    types: &'a [u32],
    first_only: bool,
    lenient: bool,
}

impl Want<'_> {
    fn has(&self, ty: u32) -> bool {
        self.types.is_empty() || self.types.contains(&ty)
    }
}

/// Where a link points, on this volume.
enum Target {
    /// From the root.
    Absolute(Vec<String>),
    /// From the link's own directory.
    Relative(Vec<String>),
}

pub struct Ntfs {
    boot: Boot,
    volume: u64,
    mft: Stream,
    records: u64,
    cache: Cache,
    upcase: Box<[u16]>,
    root: u64,
    info: VolumeInfo,
}

impl Ntfs {
    pub fn mount(dev: &mut dyn Sectors) -> Result<Ntfs, Error> {
        let ss = dev.sector_size();
        if !ss.is_power_of_two() || !(512..=4096).contains(&ss) {
            return Err(unsupported("device sector size"));
        }
        let volume = dev.sectors().checked_mul(ss as u64).ok_or(Error::Io)?;
        // At most a sector.
        let mut first = vec![0u8; ss as usize];
        if !dev.read(0, &mut first) {
            return Err(Error::Io);
        }
        let boot = parse_boot(&first, volume)?;
        let cluster = boot.cluster_size as u64;
        let rs = boot.record_size as u64;
        // Until record 0 is read, all we know of the $MFT is where it
        // starts: enough clusters for record 0 itself.
        let first_clusters = rs.div_ceil(cluster).max(1);
        let mut fs = Ntfs {
            boot,
            volume,
            mft: Stream {
                size: first_clusters * cluster,
                init: first_clusters * cluster,
                data: Data::Runs(vec![Run { vcn: 0, lcn: Some(boot.mft_lcn), len: first_clusters }]),
            },
            records: first_clusters * cluster / rs,
            cache: Cache { slots: Vec::new(), tick: 0 },
            upcase: Box::new([]),
            root: ROOT,
            info: VolumeInfo {
                label: String::new(),
                serial: boot.serial,
                sector_size: boot.bytes_per_sector,
                cluster_size: boot.cluster_size,
                record_size: boot.record_size,
                index_record_size: boot.index_record_size,
                total_clusters: boot.total_clusters,
                mft_lcn: boot.mft_lcn,
                version: (0, 0),
                dirty: false,
                log_clean: None,
                hiberfil_live: None,
            },
        };
        fs.bootstrap(dev).map_err(|e| match e {
            Error::Corrupt(s) => corrupt(format!("$MFT: {}", s)),
            Error::NotFound => short("$MFT: record 0 not in use"),
            e => e,
        })?;

        // $Volume: version, dirty flag, label.
        let v = fs.gather(dev, VOLUME, Want { types: &[AT_VOLUME_NAME, AT_VOLUME_INFORMATION], first_only: true, lenient: false })?;
        let vi = v.resident(AT_VOLUME_INFORMATION, &[]).ok_or_else(|| short("$Volume has no $VOLUME_INFORMATION"))?;
        let major = u8_at(vi, 8).ok_or_else(|| short("$VOLUME_INFORMATION too short"))?;
        let minor = u8_at(vi, 9).ok_or_else(|| short("$VOLUME_INFORMATION too short"))?;
        let vflags = u16_at(vi, 10).ok_or_else(|| short("$VOLUME_INFORMATION too short"))?;
        if major != 3 || minor > 1 {
            return Err(Error::Unsupported(format!("NTFS version {}.{}", major, minor)));
        }
        fs.info.version = (major, minor);
        fs.info.dirty = vflags & 1 != 0;
        fs.info.label = v.resident(AT_VOLUME_NAME, &[]).map(|b| to_string(&utf16(b))).unwrap_or_default();

        // $UpCase: the volume's own case table, 65,536 UTF-16 units.
        let u = fs.gather(dev, UPCASE, Want { types: &[AT_DATA], first_only: false, lenient: false })?;
        let us = fs.unnamed_data(&u)?.ok_or_else(|| short("$UpCase has no data"))?;
        if us.size != 131072 {
            return Err(corrupt(format!("$UpCase is {} bytes, not 128 KiB", us.size)));
        }
        let mut raw = vec![0u8; 131072];
        if stream_read(dev, fs.volume, cluster, &us, 0, &mut raw)? != raw.len() {
            return Err(short("$UpCase short read"));
        }
        fs.upcase = utf16(&raw).into_boxed_slice();

        // The root must be a directory in use; its sequence number makes
        // the reference root() hands out.
        let r = fs.gather(dev, ROOT, Want { types: &[AT_INDEX_ROOT], first_only: true, lenient: false })
            .map_err(|e| corrupt(format!("root directory: {:?}", e)))?;
        if r.find(AT_INDEX_ROOT, &I30).is_none() {
            return Err(short("root directory has no $I30 index"));
        }
        fs.root = r.fref();

        fs.info.log_clean = fs.log_state(dev);
        fs.info.hiberfil_live = fs.hiberfil(dev);
        Ok(fs)
    }

    /// Reads the $MFT's own run list from record 0. A big or fragmented
    /// $MFT keeps part of its run list in extension records named by
    /// record 0's $ATTRIBUTE_LIST; those records are themselves in the
    /// $MFT, normally in its first extent, so the run list is built in
    /// passes, each reading the extension records the previous pass made
    /// reachable.
    fn bootstrap(&mut self, dev: &mut dyn Sectors) -> Result<(), Error> {
        let cluster = self.boot.cluster_size as u64;
        let rs = self.boot.record_size as u64;
        let mut covered = 0u64;
        for _ in 0..8 {
            self.cache.slots.clear();
            let f = self.gather(dev, MFT, Want { types: &[AT_DATA], first_only: false, lenient: true })?;
            let parts: Vec<&Attribute> = f.attrs.iter().filter(|a| a.ty == AT_DATA && a.name.is_empty()).collect();
            let s = assemble(&parts, cluster, MFT, true)?;
            if s.resident() || s.size < rs {
                return Err(short("record 0 has no usable $DATA"));
            }
            let now = s.size;
            self.records = s.size / rs;
            self.mft = s;
            if now == covered {
                break;
            }
            covered = now;
        }
        // Once more, strictly: every extent must now be readable.
        self.cache.slots.clear();
        let f = self.gather(dev, MFT, Want { types: &[AT_DATA], first_only: false, lenient: false })?;
        let parts: Vec<&Attribute> = f.attrs.iter().filter(|a| a.ty == AT_DATA && a.name.is_empty()).collect();
        let s = assemble(&parts, cluster, MFT, false)?;
        self.records = s.size / rs;
        self.mft = s;
        Ok(())
    }

    pub fn info(&self) -> &VolumeInfo {
        &self.info
    }

    /// The root directory's file reference (record 5).
    pub fn root(&self) -> u64 {
        self.root
    }

    /// How many extension records hold a file's attributes: 0 when it has
    /// no $ATTRIBUTE_LIST. For diagnostics.
    pub fn extensions(&mut self, dev: &mut dyn Sectors, file: u64) -> Result<usize, Error> {
        Ok(self.gather(dev, file, Want { types: &[], first_only: false, lenient: false })?.ext)
    }

    /// How many records the $MFT holds.
    pub fn record_count(&self) -> u64 {
        self.records
    }

    /// Reads, fixes up and checks MFT record `n`. A record not in use is
    /// NotFound; a torn or malformed one is Corrupt. Records 0-3 that are
    /// torn are read again from $MFTMirr.
    fn record(&mut self, dev: &mut dyn Sectors, n: u64) -> Result<Arc<[u8]>, Error> {
        if let Some(b) = self.cache.get(n) {
            return Ok(b);
        }
        if n >= self.records {
            return Err(Error::NotFound);
        }
        let rs = self.boot.record_size as usize;
        let cluster = self.boot.cluster_size as u64;
        // At most a record, whose size `Boot` limits.
        let mut buf = vec![0u8; rs];
        let at = n.checked_mul(rs as u64).ok_or(Error::NotFound)?;
        if stream_read(dev, self.volume, cluster, &self.mft, at, &mut buf)? != rs {
            return Err(corrupt(format!("record {}: short read", n)));
        }
        let h = match Self::fix_record(&mut buf, n) {
            Ok(h) => h,
            Err(Error::Corrupt(why)) if n < 4 => {
                let mirror = self
                    .boot
                    .mftmirr_lcn
                    .checked_mul(cluster)
                    .and_then(|b| b.checked_add(at))
                    .ok_or_else(|| short("$MFTMirr address overflows"))?;
                read_bytes(dev, self.volume, mirror, &mut buf)?;
                Self::fix_record(&mut buf, n)
                    .map_err(|_| corrupt(format!("record {}: {} (and $MFTMirr too)", n, why)))?
            }
            Err(e) => return Err(e),
        };
        if h.flags & REC_IN_USE == 0 {
            return Err(Error::NotFound);
        }
        let b: Arc<[u8]> = buf.into();
        self.cache.put(n, b.clone());
        Ok(b)
    }

    fn fix_record(buf: &mut [u8], n: u64) -> Result<Header, Error> {
        match buf.get(0..4) {
            // Never written: as good as not in use.
            Some([0, 0, 0, 0]) => return Err(Error::NotFound),
            Some(b"BAAD") => return Err(corrupt(format!("record {}: marked bad", n))),
            _ => {}
        }
        if buf.get(0..4) != Some(&b"FILE"[..]) {
            return Err(corrupt(format!("record {}: not a FILE record", n)));
        }
        apply_fixups(buf).map_err(|e| corrupt(format!("record {}: {}", n, e)))?;
        record_header(buf, n).map_err(|e| corrupt(format!("record {}: {}", n, e)))
    }

    /// A file's attributes, from its base record and the extension
    /// records its $ATTRIBUTE_LIST names. A reference whose sequence
    /// number doesn't match the record (the record was freed and reused)
    /// is NotFound, as is one that names an extension record. A sequence
    /// number of zero is not checked.
    fn gather(&mut self, dev: &mut dyn Sectors, fref: u64, want: Want) -> Result<File, Error> {
        let n = fref & REF_MASK;
        let seq = (fref >> 48) as u16;
        let buf = self.record(dev, n)?;
        let h = Self::fix_header(&buf, n)?;
        if (seq != 0 && h.seq != seq) || h.base != 0 {
            return Err(Error::NotFound);
        }
        let clusters = self.boot.total_clusters;
        let mut attrs = Vec::new();
        let keep = |ty: u32| ty == AT_ATTRIBUTE_LIST || want.has(ty);
        parse_attrs(&buf, &h, clusters, &keep, &mut attrs).map_err(|e| corrupt(format!("record {}: {}", n, e)))?;
        let list = match attrs.iter().position(|a| a.ty == AT_ATTRIBUTE_LIST) {
            Some(i) => attrs.swap_remove(i),
            None => return Ok(File { rec: n, seq: h.seq, flags: h.flags, links: h.links, attrs, ext: 0 }),
        };
        let bytes = match list.value {
            Value::Resident(v) => v,
            Value::NonResident(_) => {
                let s = assemble(&[&list], self.boot.cluster_size as u64, n, false)?;
                if s.size > MAX_LIST_BYTES {
                    return Err(corrupt(format!("record {}: attribute list of {} bytes", n, s.size)));
                }
                // At most what is checked above.
                let mut v = vec![0u8; s.size as usize];
                let got = stream_read(dev, self.volume, self.boot.cluster_size as u64, &s, 0, &mut v)?;
                v.truncate(got);
                v
            }
        };
        // Which extension records hold attributes we want.
        let mut ext: BTreeSet<u64> = BTreeSet::new();
        let mut at = 0usize;
        while at < bytes.len() {
            let ty = u32_at(&bytes, at).ok_or_else(|| corrupt(format!("record {}: attribute list entry cut off", n)))?;
            let len = u16_at(&bytes, at + 4).ok_or_else(|| corrupt(format!("record {}: attribute list entry cut off", n)))? as usize;
            if len < 0x1A || at + len > bytes.len() {
                return Err(corrupt(format!("record {}: attribute list entry of length {}", n, len)));
            }
            let start = u64_at(&bytes, at + 8).unwrap_or(0);
            let r = u64_at(&bytes, at + 0x10).unwrap_or(0);
            at += len;
            if !want.has(ty) || (want.first_only && start != 0) || r & REF_MASK == n {
                continue;
            }
            ext.insert(r);
            if ext.len() > MAX_EXTENSIONS {
                return Err(corrupt(format!("record {}: more than 1,024 extension records", n)));
            }
        }
        // A budget for runs across every record gathered, not only per
        // attribute: 1,024 extension records of 64 KiB can each hold tens
        // of thousands, which together is more memory than the kernel has.
        let mut runs = run_count(&attrs);
        let mut read = 0usize;
        for r in ext {
            let m = r & REF_MASK;
            let eb = match self.record(dev, m) {
                Ok(b) => b,
                Err(_) if want.lenient => continue,
                Err(Error::NotFound) => {
                    return Err(corrupt(format!("record {}: extension record {} not in use", n, m)))
                }
                Err(e) => return Err(e),
            };
            let eh = Self::fix_header(&eb, m)?;
            let rseq = (r >> 48) as u16;
            if (rseq != 0 && eh.seq != rseq) || eh.base & REF_MASK != n {
                return Err(corrupt(format!("record {}: extension record {} belongs elsewhere", n, m)));
            }
            let before = attrs.len();
            parse_attrs(&eb, &eh, clusters, &|ty| want.has(ty), &mut attrs)
                .map_err(|e| corrupt(format!("record {}: {}", m, e)))?;
            runs += run_count(&attrs[before..]);
            if runs > MAX_RUNS {
                return Err(corrupt(format!("record {}: more than {} runs across its extension records", n, MAX_RUNS)));
            }
            read += 1;
        }
        Ok(File { rec: n, seq: h.seq, flags: h.flags, links: h.links, attrs, ext: read })
    }

    fn fix_header(buf: &[u8], n: u64) -> Result<Header, Error> {
        record_header(buf, n).map_err(|e| corrupt(format!("record {}: {}", n, e)))
    }

    /// The file's unnamed $DATA, all extents joined; None if it has none.
    fn unnamed_data(&self, f: &File) -> Result<Option<Stream>, Error> {
        let parts: Vec<&Attribute> = f.attrs.iter().filter(|a| a.ty == AT_DATA && a.name.is_empty()).collect();
        if parts.is_empty() {
            return Ok(None);
        }
        assemble(&parts, self.boot.cluster_size as u64, f.rec, false).map(Some)
    }

    /// Reads a whole small stream (attribute lists, bitmaps, reparse
    /// data), refusing one larger than `cap`.
    fn slurp(&mut self, dev: &mut dyn Sectors, a: &Attribute, rec: u64, cap: u64) -> Result<Vec<u8>, Error> {
        match &a.value {
            Value::Resident(v) => Ok(v.clone()),
            Value::NonResident(_) => {
                let s = assemble(&[a], self.boot.cluster_size as u64, rec, false)?;
                if s.size > cap {
                    return Err(corrupt(format!("record {}: attribute 0x{:x} of {} bytes", rec, a.ty, s.size)));
                }
                // At most what is checked above.
                let mut v = vec![0u8; s.size as usize];
                let got = stream_read(dev, self.volume, self.boot.cluster_size as u64, &s, 0, &mut v)?;
                v.truncate(got);
                Ok(v)
            }
        }
    }

    // -----------------------------------------------------------------
    // Directories.

    /// The $I30 index of a directory: the root's entries, the allocation
    /// holding the other nodes, and the bitmap of which nodes are live.
    fn index(&mut self, dev: &mut dyn Sectors, dir: u64) -> Result<Index, Error> {
        let f = self.gather(dev, dir, Want { types: &[AT_INDEX_ROOT, AT_INDEX_ALLOCATION, AT_BITMAP], first_only: false, lenient: false })?;
        let n = f.rec;
        let root = match f.find(AT_INDEX_ROOT, &I30) {
            Some(Attribute { value: Value::Resident(v), .. }) => v,
            Some(_) => return Err(corrupt(format!("record {}: non-resident $INDEX_ROOT", n))),
            None => return Err(Error::NotADirectory),
        };
        if u32_at(root, 0) != Some(AT_FILE_NAME) {
            return Err(corrupt(format!("record {}: $I30 doesn't index file names", n)));
        }
        if u32_at(root, 4) != Some(1) {
            return Err(Error::Unsupported(format!("record {}: index collation rule", n)));
        }
        let block = u32_at(root, 8).ok_or_else(|| corrupt(format!("record {}: $INDEX_ROOT too short", n)))?;
        if !block.is_power_of_two() || !(512..=65536).contains(&block) {
            return Err(corrupt(format!("record {}: index records of {} bytes", n, block)));
        }
        let entries = parse_entries(root, 0x10).map_err(|e| corrupt(format!("record {}: index root: {}", n, e)))?;
        let alloc_parts: Vec<&Attribute> = f.attrs.iter().filter(|a| a.ty == AT_INDEX_ALLOCATION && a.name == I30).collect();
        let alloc = if alloc_parts.is_empty() {
            None
        } else {
            Some(assemble(&alloc_parts, self.boot.cluster_size as u64, n, false)?)
        };
        let bitmap = match f.find(AT_BITMAP, &I30) {
            Some(a) => {
                let a = a.clone();
                self.slurp(dev, &a, n, MAX_BITMAP_BYTES)?
            }
            None => Vec::new(),
        };
        Ok(Index { rec: n, block, root: entries, alloc, bitmap })
    }

    /// Reads and checks the INDX record at `vcn` of a directory's index.
    fn node(&self, dev: &mut dyn Sectors, idx: &Index, vcn: u64) -> Result<Vec<Entry>, Error> {
        let n = idx.rec;
        let alloc = idx
            .alloc
            .as_ref()
            .ok_or_else(|| corrupt(format!("record {}: index sub-node but no $INDEX_ALLOCATION", n)))?;
        let cluster = self.boot.cluster_size as u64;
        let block = idx.block as u64;
        // Sub-node VCNs count clusters, unless index records are smaller
        // than a cluster; then they count 512-byte units.
        let unit = if block >= cluster { cluster } else { STRIDE as u64 };
        let at = vcn
            .checked_mul(unit)
            .filter(|a| a % block == 0)
            .ok_or_else(|| corrupt(format!("record {}: index VCN {}", n, vcn)))?;
        let bit = at / block;
        let live = idx.bitmap.get((bit / 8) as usize).is_some_and(|b| b & (1 << (bit % 8)) != 0);
        if !live {
            return Err(corrupt(format!("record {}: index VCN {} not in the bitmap", n, vcn)));
        }
        // At most an index block, whose size `Boot` limits.
        let mut buf = vec![0u8; block as usize];
        if stream_read(dev, self.volume, cluster, alloc, at, &mut buf)? != buf.len() {
            return Err(corrupt(format!("record {}: index VCN {} outside the allocation", n, vcn)));
        }
        if buf.get(0..4) != Some(&b"INDX"[..]) {
            return Err(corrupt(format!("record {}: index VCN {}: not an INDX record", n, vcn)));
        }
        apply_fixups(&mut buf).map_err(|e| corrupt(format!("record {}: index VCN {}: {}", n, vcn, e)))?;
        if u64_at(&buf, 0x10) != Some(vcn) {
            return Err(corrupt(format!("record {}: index VCN {} says it is somewhere else", n, vcn)));
        }
        parse_entries(&buf, 0x18).map_err(|e| corrupt(format!("record {}: index VCN {}: {}", n, vcn, e)))
    }

    /// Steps into a sub-node, enforcing the depth and cycle bounds.
    fn descend(
        &self,
        dev: &mut dyn Sectors,
        idx: &Index,
        vcn: u64,
        depth: usize,
        seen: &mut BTreeSet<u64>,
    ) -> Result<Vec<Entry>, Error> {
        if depth >= MAX_DEPTH {
            return Err(corrupt(format!("record {}: index deeper than 32", idx.rec)));
        }
        if !seen.insert(vcn) || seen.len() > MAX_NODES {
            return Err(corrupt(format!("record {}: index revisits VCN {}", idx.rec, vcn)));
        }
        self.node(dev, idx, vcn)
    }

    /// B+ tree search for `key`. Descends only where the key can be:
    /// left of the first entry not less than it. Names equal to the key
    /// case-insensitively but not exactly are collected in collation
    /// order; an exact match ends the search at once.
    #[allow(clippy::too_many_arguments)]
    fn search(
        &self,
        dev: &mut dyn Sectors,
        idx: &Index,
        entries: &[Entry],
        key: &[u16],
        depth: usize,
        seen: &mut BTreeSet<u64>,
        found: &mut Vec<(u64, FileName)>,
    ) -> Result<Option<(u64, FileName)>, Error> {
        for e in entries {
            let k = match &e.key {
                Some(k) => k,
                None => {
                    if let Some(c) = e.child {
                        let sub = self.descend(dev, idx, c, depth + 1, seen)?;
                        return self.search(dev, idx, &sub, key, depth + 1, seen, found);
                    }
                    return Ok(None);
                }
            };
            match collate_ci(&self.upcase, key, &k.name) {
                Ordering::Less => {
                    if let Some(c) = e.child {
                        let sub = self.descend(dev, idx, c, depth + 1, seen)?;
                        return self.search(dev, idx, &sub, key, depth + 1, seen, found);
                    }
                    return Ok(None);
                }
                Ordering::Equal => {
                    if k.name == key {
                        return Ok(Some((e.file, k.clone())));
                    }
                    if let Some(c) = e.child {
                        let sub = self.descend(dev, idx, c, depth + 1, seen)?;
                        if let Some(x) = self.search(dev, idx, &sub, key, depth + 1, seen, found)? {
                            return Ok(Some(x));
                        }
                    }
                    found.push((e.file, k.clone()));
                }
                Ordering::Greater => {}
            }
        }
        Ok(None)
    }

    /// Every entry of the tree, in order.
    fn collect(
        &self,
        dev: &mut dyn Sectors,
        idx: &Index,
        entries: &[Entry],
        depth: usize,
        seen: &mut BTreeSet<u64>,
        out: &mut Vec<(u64, FileName)>,
    ) -> Result<(), Error> {
        for e in entries {
            if let Some(c) = e.child {
                let sub = self.descend(dev, idx, c, depth + 1, seen)?;
                self.collect(dev, idx, &sub, depth + 1, seen, out)?;
            }
            if let Some(k) = &e.key {
                if out.len() >= MAX_LIST_ENTRIES {
                    return Err(corrupt(format!("record {}: more than {} names in one directory", idx.rec, MAX_LIST_ENTRIES)));
                }
                out.push((e.file, k.clone()));
            }
        }
        Ok(())
    }

    /// How many levels a directory's index has (1: everything in the
    /// root) and how many INDX nodes. For diagnostics.
    pub fn index_shape(&mut self, dev: &mut dyn Sectors, dir: u64) -> Result<(usize, usize), Error> {
        let idx = self.index(dev, dir)?;
        let mut seen = BTreeSet::new();
        let levels = self.levels(dev, &idx, &idx.root, 0, &mut seen)?;
        Ok((levels, seen.len()))
    }

    fn levels(
        &self,
        dev: &mut dyn Sectors,
        idx: &Index,
        entries: &[Entry],
        depth: usize,
        seen: &mut BTreeSet<u64>,
    ) -> Result<usize, Error> {
        let mut most = 1;
        for c in entries.iter().filter_map(|e| e.child) {
            let sub = self.descend(dev, idx, c, depth + 1, seen)?;
            most = most.max(1 + self.levels(dev, idx, &sub, depth + 1, seen)?);
        }
        Ok(most)
    }

    fn lookup_entry(&mut self, dev: &mut dyn Sectors, dir: u64, name: &str) -> Result<(u64, FileName), Error> {
        let key: Vec<u16> = name.encode_utf16().collect();
        if key.is_empty() || key.len() > 255 {
            return Err(Error::NotFound);
        }
        let idx = self.index(dev, dir)?;
        let mut seen = BTreeSet::new();
        let mut found = Vec::new();
        let hit = match self.search(dev, &idx, &idx.root, &key, 0, &mut seen, &mut found)? {
            Some(x) => x,
            None => found.into_iter().next().ok_or(Error::NotFound)?,
        };
        // A stale entry (the record was freed and reused since) is as
        // good as absent.
        let n = hit.0 & REF_MASK;
        let buf = self.record(dev, n)?;
        let h = Self::fix_header(&buf, n)?;
        if h.seq != (hit.0 >> 48) as u16 || h.base != 0 {
            return Err(Error::NotFound);
        }
        Ok(hit)
    }

    /// One name in one directory. Case-insensitive through the volume's own $UpCase,
    /// exact-case match preferred; DOS (8.3) names resolve too. Does NOT follow a
    /// reparse point on the result.
    pub fn lookup(&mut self, dev: &mut dyn Sectors, dir: u64, name: &str) -> Result<u64, Error> {
        self.lookup_entry(dev, dir, name).map(|(f, _)| f)
    }

    /// Everything in a directory, in collation order: Win32/POSIX names only (DOS-only
    /// entries skipped, each hard link listed under each of its names), no "." / "..";
    /// in the root, the metafiles (records < 16) are skipped as Explorer does.
    pub fn list(&mut self, dev: &mut dyn Sectors, dir: u64) -> Result<Vec<DirEntry>, Error> {
        let idx = self.index(dev, dir)?;
        let mut seen = BTreeSet::new();
        let mut all = Vec::new();
        self.collect(dev, &idx, &idx.root, 0, &mut seen, &mut all)?;
        let me = idx.rec;
        let mut dos: BTreeMap<u64, String> = BTreeMap::new();
        for (f, k) in &all {
            if k.ns == NS_DOS {
                dos.insert(*f, to_string(&k.name));
            }
        }
        let mut out = Vec::new();
        for (f, k) in all {
            let rec = f & REF_MASK;
            if k.ns == NS_DOS || rec == me || (me == ROOT && rec < FIRST_USER) {
                continue;
            }
            let short = if k.ns == NS_WIN32_AND_DOS { None } else { dos.get(&f).cloned() };
            out.push(DirEntry { name: to_string(&k.name), short, attr: attr_from_name(f, &k) });
        }
        Ok(out)
    }

    // -----------------------------------------------------------------
    // Paths and reparse points.

    /// A path relative to the root, components separated by '\' or '/', empty
    /// components ignored ("" or "\" is the root). Follows junctions and symlinks
    /// in every component including the last, when the target stays on this
    /// volume.
    ///
    /// Drive letters: an absolute target "\??\X:\rest" is taken as "rest" on
    /// this volume, whatever X is. The reader can't know what letter Windows
    /// gave this volume or any other, so it assumes the link points at
    /// itself; a link to another drive's path therefore resolves (or fails
    /// with NotFound) against this volume. "\??\Volume{...}", UNC and other
    /// targets are refused as leading off the volume.
    pub fn walk(&mut self, dev: &mut dyn Sectors, path: &str) -> Result<u64, Error> {
        let mut pending: Vec<String> = path
            .split(['\\', '/'])
            .filter(|c| !c.is_empty())
            .map(String::from)
            .collect();
        pending.reverse();
        let mut stack: Vec<u64> = vec![self.root];
        let mut follows = 0usize;
        while let Some(c) = pending.pop() {
            if c == "." {
                continue;
            }
            if c == ".." {
                if stack.len() > 1 {
                    stack.pop();
                }
                continue;
            }
            let here = *stack.last().unwrap_or(&self.root);
            let child = self.lookup(dev, here, &c)?;
            match self.link_of(dev, child)? {
                None => stack.push(child),
                Some(t) => {
                    follows += 1;
                    if follows > MAX_FOLLOWS {
                        return Err(Error::Loop);
                    }
                    let comps = match t {
                        Target::Absolute(c) => {
                            stack.truncate(1);
                            c
                        }
                        Target::Relative(c) => c,
                    };
                    pending.extend(comps.into_iter().rev());
                }
            }
        }
        Ok(*stack.last().unwrap_or(&self.root))
    }

    /// The target of a junction or symlink, or None if the file is not
    /// one (other reparse points are left alone: walk lands on them).
    fn link_of(&mut self, dev: &mut dyn Sectors, file: u64) -> Result<Option<Target>, Error> {
        let f = self.gather(dev, file, Want { types: &[AT_REPARSE_POINT], first_only: false, lenient: false })?;
        let a = match f.reparse() {
            Some(a) => a.clone(),
            None => return Ok(None),
        };
        let v = self.slurp(dev, &a, f.rec, MAX_REPARSE_BYTES + 8)?;
        parse_link(&v).map_err(|e| match e {
            Error::Corrupt(s) => corrupt(format!("record {}: reparse point: {}", f.rec, s)),
            e => e,
        })
    }

    // -----------------------------------------------------------------
    // Files.

    /// Authoritative attributes from the file's own record (through $ATTRIBUTE_LIST).
    pub fn stat(&mut self, dev: &mut dyn Sectors, file: u64) -> Result<Attr, Error> {
        let f = self.gather(
            dev,
            file,
            Want {
                types: &[AT_STANDARD_INFORMATION, AT_FILE_NAME, AT_DATA, AT_REPARSE_POINT],
                first_only: true,
                lenient: false,
            },
        )?;
        let dir = f.directory();
        let mut a = Attr { file: f.fref(), directory: dir, links: f.links, ..Attr::default() };
        if !dir {
            if let Some(d) = f.attrs.iter().find(|x| x.ty == AT_DATA && x.name.is_empty()) {
                match &d.value {
                    Value::Resident(v) => {
                        a.size = v.len() as u64;
                        a.allocated = (v.len() as u64).div_ceil(8) * 8;
                    }
                    Value::NonResident(e) => {
                        // first_only guarantees the extent at VCN 0 is the
                        // one here, if the record is sound.
                        let e = f
                            .attrs
                            .iter()
                            .filter_map(|x| match &x.value {
                                Value::NonResident(e) if x.ty == AT_DATA && x.name.is_empty() && e.start == 0 => Some(e),
                                _ => None,
                            })
                            .next()
                            .unwrap_or(e);
                        a.size = e.size;
                        a.allocated = e.alloc;
                    }
                }
            }
        }
        let si = f.resident(AT_STANDARD_INFORMATION, &[]);
        let times = si.and_then(|v| Some((u64_at(v, 0)?, u64_at(v, 8)?, u64_at(v, 0x10)?, u64_at(v, 0x18)?)));
        let times = match times {
            Some(t) => t,
            None => {
                let k = f
                    .attrs
                    .iter()
                    .find_map(|x| match &x.value {
                        Value::Resident(v) if x.ty == AT_FILE_NAME => FileName::parse(v),
                        _ => None,
                    })
                    .ok_or_else(|| corrupt(format!("record {}: no $STANDARD_INFORMATION or $FILE_NAME", f.rec)))?;
                (k.created, k.modified, k.changed, k.accessed)
            }
        };
        (a.created, a.modified, a.changed, a.accessed) = times;
        let mut attrs = f.dos() & !(FILE_NAME_DIRECTORY | FILE_NAME_VIEW_INDEX);
        if dir {
            attrs |= FILE_ATTRIBUTE_DIRECTORY;
        }
        if let Some(r) = f.reparse() {
            attrs |= FILE_ATTRIBUTE_REPARSE_POINT;
            a.reparse_tag = match &r.value {
                Value::Resident(v) => u32_at(v, 0).unwrap_or(0),
                Value::NonResident(_) => {
                    let r = r.clone();
                    let v = self.slurp(dev, &r, f.rec, MAX_REPARSE_BYTES + 8)?;
                    u32_at(&v, 0).unwrap_or(0)
                }
            };
        }
        as_windows_shows(&mut attrs, &mut a.reparse_tag);
        if attrs == 0 {
            attrs = FILE_ATTRIBUTE_NORMAL;
        }
        a.attributes = attrs;
        Ok(a)
    }

    /// The unnamed $DATA of a file, ready for positional reads. Gathers extents across
    /// $ATTRIBUTE_LIST. Refuses directories, NTFS-compressed and EFS-encrypted data,
    /// WOF (CompactOS) and dedup reparse points, and OneDrive files whose data is not
    /// on the disk.
    pub fn open(&mut self, dev: &mut dyn Sectors, file: u64) -> Result<Stream, Error> {
        let f = self.gather(
            dev,
            file,
            Want {
                types: &[AT_STANDARD_INFORMATION, AT_DATA, AT_REPARSE_POINT, AT_LOGGED_UTILITY_STREAM],
                first_only: false,
                lenient: false,
            },
        )?;
        if f.directory() {
            return Err(Error::IsADirectory);
        }
        let (tag, said) = match f.reparse() {
            Some(r) => {
                let r = r.clone();
                let v = self.slurp(dev, &r, f.rec, MAX_REPARSE_BYTES + 8)?;
                (u32_at(&v, 0).unwrap_or(0), v)
            }
            None => (0, Vec::new()),
        };
        match tag {
            IO_REPARSE_TAG_WOF => return self.open_wof(dev, &f, &said),
            IO_REPARSE_TAG_DEDUP => return Err(unsupported("dedup")),
            _ => {}
        }
        let dos = f.dos();
        let efs = f.find(AT_LOGGED_UTILITY_STREAM, &EFS).is_some();
        let parts: Vec<&Attribute> = f.attrs.iter().filter(|a| a.ty == AT_DATA && a.name.is_empty()).collect();
        if efs || dos & FILE_ATTRIBUTE_ENCRYPTED != 0 || parts.iter().any(|a| a.flags & ATTR_ENCRYPTED != 0) {
            return Err(unsupported("EFS-encrypted"));
        }
        // Resident data is never stored compressed, even in a compressed
        // file; only non-resident compressed data needs LZNT1.
        let compressed = parts.iter().any(|a| match &a.value {
            Value::NonResident(_) => a.flags & ATTR_COMPRESSED != 0,
            Value::Resident(_) => false,
        });
        if compressed {
            return Err(unsupported("NTFS-compressed"));
        }
        let s = if parts.is_empty() { Stream::empty() } else { assemble(&parts, self.boot.cluster_size as u64, f.rec, false)? };
        if tag & IO_REPARSE_TAG_CLOUD_MASK == IO_REPARSE_TAG_CLOUD {
            let local = match &s.data {
                Data::Resident(_) => true,
                Data::Runs(r) => s.size == 0 || r.iter().any(|r| r.lcn.is_some()),
                // Never here: a file is one or the other.
                Data::Wof(_) => true,
            };
            if !local || dos & (FILE_ATTRIBUTE_OFFLINE | FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS) != 0 {
                return Err(unsupported("OneDrive online-only"));
            }
        }
        Ok(s)
    }

    /// A file Windows keeps compressed: its length from the unnamed data,
    /// which is a hole that long, and what it holds from the stream
    /// beside it. One backed by a WIM image somewhere else, or packed in
    /// a way not known here, is refused by name.
    fn open_wof(&mut self, dev: &mut dyn Sectors, f: &File, said: &[u8]) -> Result<Stream, Error> {
        let algorithm = crate::wof::reparse(said)
            .ok_or_else(|| unsupported("WOF-compressed in a way not known here (CompactOS from a WIM image)"))?;
        let cluster = self.boot.cluster_size as u64;
        let plain: Vec<&Attribute> = f.attrs.iter().filter(|a| a.ty == AT_DATA && a.name.is_empty()).collect();
        let size = if plain.is_empty() { 0 } else { assemble(&plain, cluster, f.rec, false)?.size };
        let parts: Vec<&Attribute> = f.attrs.iter().filter(|a| a.ty == AT_DATA && a.name == WOF_STREAM).collect();
        if parts.is_empty() {
            return Err(corrupt(format!("record {}: a WOF-compressed file with no compressed stream", f.rec)));
        }
        let packed = assemble(&parts, cluster, f.rec, false)?;
        let layout = crate::wof::Layout::of(algorithm, size);
        if layout.table > packed.size {
            return Err(corrupt(format!("record {}: a WOF-compressed file's stream is shorter than its table", f.rec)));
        }
        // Four bytes a chunk: a megabyte for a gigabyte of file.
        let mut table = Vec::new();
        table.try_reserve_exact(layout.table as usize).map_err(|_| short("no memory for a compressed file's table"))?;
        // At most the packed stream's own length, and reserved just above.
        table.resize(layout.table as usize, 0u8);
        stream_read(dev, self.volume, cluster, &packed, 0, &mut table)?;
        Ok(Stream { size, init: size, data: Data::Wof(alloc::boxed::Box::new(Wof { layout, table, packed })) })
    }

    /// Positional read: copies up to into.len() bytes starting at `offset`; returns how many
    /// (0 at or past end). Bytes in [initialized size, size) and sparse runs read as zeros.
    /// Non-resident data goes from the device straight into `into` in the largest contiguous
    /// pieces the runlist allows (bounce buffer only for a partial sector at either end).
    pub fn read(&mut self, dev: &mut dyn Sectors, s: &Stream, offset: u64, into: &mut [u8]) -> Result<usize, Error> {
        stream_read(dev, self.volume, self.boot.cluster_size as u64, s, offset, into)
    }

    /// What `read_at` needs of the volume: nothing that changes.
    pub fn geometry(&self) -> (u64, u64) {
        (self.volume, self.boot.cluster_size as u64)
    }

    // -----------------------------------------------------------------
    // Was Windows shut down properly?

    /// Judges the $LogFile restart area. Two restart pages sit at the
    /// start of the log, the second one page in; the newer (higher
    /// current LSN) of the valid ones counts. The volume is clean if its
    /// restart area says so (flag 0x0002) or no log client is in use. A
    /// log that is entirely 0xFF has been reset - nothing to replay -
    /// which is clean too. Anything that can't be read is None, not a
    /// failure: this only decides what the user is told.
    fn log_state(&mut self, dev: &mut dyn Sectors) -> Option<bool> {
        let f = self.gather(dev, LOGFILE, Want { types: &[AT_DATA], first_only: false, lenient: false }).ok()?;
        let s = self.unnamed_data(&f).ok()??;
        let cluster = self.boot.cluster_size as u64;
        let mut head = [0u8; 512];
        if stream_read(dev, self.volume, cluster, &s, 0, &mut head).ok()? != 512 {
            return None;
        }
        // The page size, from whichever page header is readable; fall back
        // to the usual 4 KiB.
        let page = match u32_at(&head, 0x10) {
            Some(p) if p.is_power_of_two() && (512..=65536).contains(&p) && &head[0..4] != b"\xFF\xFF\xFF\xFF" => p as usize,
            _ => 4096,
        };
        // At most 128 KiB.
        let mut pages = vec![0u8; 2 * page];
        if stream_read(dev, self.volume, cluster, &s, 0, &mut pages).ok()? != pages.len() {
            return None;
        }
        if pages.iter().all(|&b| b == 0xFF) {
            return Some(true);
        }
        let mut best: Option<(u64, bool)> = None;
        for p in pages.chunks_exact_mut(page) {
            if let Some((lsn, clean)) = restart_page(p) {
                if best.is_none_or(|(l, _)| lsn >= l) {
                    best = Some((lsn, clean));
                }
            }
        }
        best.map(|(_, c)| c)
    }

    /// Looks at the first four bytes of \hiberfil.sys, if there is one.
    fn hiberfil(&mut self, dev: &mut dyn Sectors) -> Option<bool> {
        let f = self.lookup(dev, self.root, "hiberfil.sys").ok()?;
        let s = self.open(dev, f).ok()?;
        let mut m = [0u8; 4];
        let n = self.read(dev, &s, 0, &mut m).ok()?;
        Some(n == 4 && (&m == b"hibr" || &m == b"HIBR"))
    }
}

/// A directory's $I30 index, ready to search.
struct Index {
    rec: u64,
    block: u32,
    root: Vec<Entry>,
    alloc: Option<Stream>,
    bitmap: Vec<u8>,
}

/// One $LogFile restart page: (current LSN, clean), or None if the page
/// isn't a valid restart page. The page header has the restart area's
/// offset at 0x18; in the restart area the current LSN is at 0, the
/// client-in-use list head at 0x0C (0xFFFF: no client) and the flags at
/// 0x0E (0x0002: volume cleanly unmounted).
pub fn restart_page(p: &mut [u8]) -> Option<(u64, bool)> {
    if p.get(0..4) != Some(&b"RSTR"[..]) && p.get(0..4) != Some(&b"CHKD"[..]) {
        return None;
    }
    apply_fixups(p).ok()?;
    let ra = u16_at(p, 0x18)? as usize;
    let lsn = u64_at(p, ra)?;
    let in_use = u16_at(p, ra + 0x0C)?;
    let flags = u16_at(p, ra + 0x0E)?;
    Some((lsn, flags & 0x0002 != 0 || in_use == 0xFFFF))
}

/// The attributes Windows' directory listing shows, from an index
/// entry's copy of $FILE_NAME.
fn attr_from_name(file: u64, k: &FileName) -> Attr {
    let dir = k.flags & FILE_NAME_DIRECTORY != 0;
    let mut attributes = k.flags & !(FILE_NAME_DIRECTORY | FILE_NAME_VIEW_INDEX);
    if dir {
        attributes |= FILE_ATTRIBUTE_DIRECTORY;
    }
    if attributes == 0 {
        attributes = FILE_ATTRIBUTE_NORMAL;
    }
    let mut reparse_tag = if k.flags & FILE_ATTRIBUTE_REPARSE_POINT != 0 { k.reparse } else { 0 };
    as_windows_shows(&mut attributes, &mut reparse_tag);
    Attr {
        file,
        directory: dir,
        size: if dir { 0 } else { k.size },
        allocated: if dir { 0 } else { k.alloc },
        created: k.created,
        modified: k.modified,
        changed: k.changed,
        accessed: k.accessed,
        attributes,
        links: 0,
        reparse_tag,
    }
}

/// Parses a $REPARSE_POINT value into a link target on this volume, None
/// if the tag is not a junction or symlink. The buffer layouts are
/// MS-FSCC 2.1.2.4 (symlink) and 2.1.2.5 (mount point): offsets and
/// lengths of a substitute name and a print name inside a path buffer,
/// and for symlinks a flags word whose bit 0 says "relative".
pub fn parse_link_target(v: &[u8]) -> Result<Option<(bool, Vec<String>)>, Error> {
    Ok(parse_link(v)?.map(|t| match t {
        Target::Absolute(c) => (true, c),
        Target::Relative(c) => (false, c),
    }))
}

fn parse_link(v: &[u8]) -> Result<Option<Target>, Error> {
    let tag = u32_at(v, 0).ok_or_else(|| short("shorter than its header"))?;
    if tag != IO_REPARSE_TAG_MOUNT_POINT && tag != IO_REPARSE_TAG_SYMLINK {
        return Ok(None);
    }
    let len = u16_at(v, 4).ok_or_else(|| short("shorter than its header"))? as usize;
    let data = v.get(8..8 + len).ok_or_else(|| short("data length past the value"))?;
    let sub_off = u16_at(data, 0).ok_or_else(|| short("cut off"))? as usize;
    let sub_len = u16_at(data, 2).ok_or_else(|| short("cut off"))? as usize;
    let prt_off = u16_at(data, 4).ok_or_else(|| short("cut off"))? as usize;
    let prt_len = u16_at(data, 6).ok_or_else(|| short("cut off"))? as usize;
    let (relative, buf) = if tag == IO_REPARSE_TAG_SYMLINK {
        let flags = u32_at(data, 8).ok_or_else(|| short("cut off"))?;
        (flags & SYMLINK_FLAG_RELATIVE != 0, data.get(12..).unwrap_or(&[]))
    } else {
        (false, data.get(8..).unwrap_or(&[]))
    };
    let name = |off: usize, len: usize| buf.get(off..off.checked_add(len)?).map(|b| to_string(&utf16(b)));
    let sub = name(sub_off, sub_len).ok_or_else(|| short("substitute name outside the buffer"))?;
    let target = if sub.is_empty() {
        name(prt_off, prt_len).ok_or_else(|| short("print name outside the buffer"))?
    } else {
        sub
    };
    let off_volume = || unsupported("reparse point leads off this volume");
    let comps = |s: &str| -> Vec<String> { s.split('\\').filter(|c| !c.is_empty()).map(String::from).collect() };
    // "X:" followed by nothing or a separator: a drive-letter path, taken
    // as this volume's (see Ntfs::walk).
    let drive = |s: &str| -> Option<String> {
        let b = s.as_bytes();
        if b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':' && (b.len() == 2 || b[2] == b'\\') {
            Some(String::from(&s[2..]))
        } else {
            None
        }
    };
    if let Some(rest) = target.strip_prefix("\\??\\") {
        return match drive(rest) {
            Some(p) => Ok(Some(Target::Absolute(comps(&p)))),
            None => Err(off_volume()),
        };
    }
    if tag == IO_REPARSE_TAG_MOUNT_POINT {
        // A junction's substitute name is always an NT path.
        return Err(off_volume());
    }
    if let Some(p) = drive(&target) {
        return Ok(Some(Target::Absolute(comps(&p))));
    }
    if target.starts_with("\\\\") {
        return Err(off_volume());
    }
    if target.starts_with('\\') {
        // Rooted but without a drive: the root of the link's own volume.
        return Ok(Some(Target::Absolute(comps(&target))));
    }
    if relative {
        return Ok(Some(Target::Relative(comps(&target))));
    }
    Err(off_volume())
}
