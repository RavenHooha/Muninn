//! FAT32, read-only.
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

use alloc::string::String;
use alloc::vec::Vec;

pub const END: u32 = 0x0FFF_FFF8;

/// Whatever can hand us 512-byte sectors.
pub trait Blocks {
    fn read(&mut self, lba: u64, into: &mut [u8]) -> bool;
    fn write(&mut self, lba: u64, from: &[u8]) -> bool;
    fn block_size(&self) -> u32;
}

pub struct Fat {
    pub bytes_per_sector: u32,
    pub sectors_per_cluster: u32,
    pub fat_start: u64,
    pub fat_sectors: u32,
    pub data_start: u64,
    pub root_cluster: u32,
    pub label: String,
}

fn le16(b: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([b[at], b[at + 1]])
}
fn le32(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]])
}

impl Fat {
    /// Reads the boot sector and works out where everything is.
    pub fn mount(dev: &mut impl Blocks) -> Option<Fat> {
        let mut b = [0u8; 512];
        if !dev.read(0, &mut b) {
            return None;
        }
        // The last two bytes of a boot sector are always this. Checking
        // saves a long and confusing failure on a disk that holds
        // something else entirely.
        if le16(&b, 510) != 0xAA55 {
            return None;
        }
        let bytes_per_sector = le16(&b, 11) as u32;
        let sectors_per_cluster = b[13] as u32;
        let reserved = le16(&b, 14) as u32;
        let fats = b[16] as u32;
        // A FAT32 volume has zero here and keeps the real count in the
        // 32-bit field; a non-zero value means this is FAT12 or FAT16.
        if le16(&b, 17) != 0 || bytes_per_sector == 0 || sectors_per_cluster == 0 {
            return None;
        }
        let fat_sectors = le32(&b, 36);
        let root_cluster = le32(&b, 44);
        let label = String::from_utf8_lossy(&b[71..82]).trim().into();

        Some(Fat {
            bytes_per_sector,
            sectors_per_cluster,
            fat_start: reserved as u64,
            fat_sectors,
            data_start: (reserved + fats * fat_sectors) as u64,
            root_cluster,
            label,
        })
    }

    pub fn cluster_bytes(&self) -> usize {
        (self.bytes_per_sector * self.sectors_per_cluster) as usize
    }

    fn cluster_lba(&self, cluster: u32) -> u64 {
        // Clusters are numbered from two; the first two entries of the
        // table are reserved and describe the media rather than data.
        self.data_start + (cluster as u64 - 2) * self.sectors_per_cluster as u64
    }

    /// The next cluster of a file, or None at the end of the chain.
    pub fn next(&self, dev: &mut impl Blocks, cluster: u32) -> Option<u32> {
        let per_sector = self.bytes_per_sector / 4;
        let sector = self.fat_start + (cluster / per_sector) as u64;
        let mut b = [0u8; 512];
        if !dev.read(sector, &mut b) {
            return None;
        }
        // The top four bits belong to the filesystem, not the chain.
        let v = le32(&b, ((cluster % per_sector) * 4) as usize) & 0x0FFF_FFFF;
        if v >= END || v < 2 {
            None
        } else {
            Some(v)
        }
    }

    pub fn read_cluster(&self, dev: &mut impl Blocks, cluster: u32, into: &mut [u8]) -> bool {
        let lba = self.cluster_lba(cluster);
        let per = self.bytes_per_sector as usize;
        for i in 0..self.sectors_per_cluster as usize {
            let at = i * per;
            if at + per > into.len() {
                break;
            }
            if !dev.read(lba + i as u64, &mut into[at..at + per]) {
                return false;
            }
        }
        true
    }
}

#[derive(Clone)]
pub struct Entry {
    pub name: String,
    pub cluster: u32,
    pub size: u32,
    pub directory: bool,
}

impl Fat {
    /// Lists a directory. Short names only — long filenames are stored
    /// as extra records before the real one, and skipping them loses
    /// nothing for files we wrote ourselves.
    pub fn list(&self, dev: &mut impl Blocks, cluster: u32) -> Vec<Entry> {
        let mut out = Vec::new();
        let mut buf = alloc::vec![0u8; self.cluster_bytes()];
        let mut c = cluster;
        loop {
            if !self.read_cluster(dev, c, &mut buf) {
                break;
            }
            for r in buf.chunks_exact(32) {
                match r[0] {
                    0x00 => return out, // nothing beyond here, ever
                    0xE5 => continue,   // deleted
                    _ => {}
                }
                let attr = r[11];
                if attr & 0x0F == 0x0F || attr & 0x08 != 0 {
                    continue; // long-name fragment, or the volume label
                }
                let base = core::str::from_utf8(&r[0..8]).unwrap_or("").trim_end();
                let ext = core::str::from_utf8(&r[8..11]).unwrap_or("").trim_end();
                let mut name = String::from(base);
                if !ext.is_empty() {
                    name.push('.');
                    name.push_str(ext);
                }
                out.push(Entry {
                    name,
                    cluster: ((le16(r, 20) as u32) << 16) | le16(r, 26) as u32,
                    size: le32(r, 28),
                    directory: attr & 0x10 != 0,
                });
            }
            match self.next(dev, c) {
                Some(n) => c = n,
                None => break,
            }
        }
        out
    }

    /// Reads a whole file by walking its chain.
    pub fn read_file(&self, dev: &mut impl Blocks, e: &Entry) -> Vec<u8> {
        let mut out = Vec::new();
        let mut buf = alloc::vec![0u8; self.cluster_bytes()];
        let mut c = e.cluster;
        while out.len() < e.size as usize {
            if c < 2 || !self.read_cluster(dev, c, &mut buf) {
                break;
            }
            let want = (e.size as usize - out.len()).min(buf.len());
            out.extend_from_slice(&buf[..want]);
            match self.next(dev, c) {
                Some(n) => c = n,
                None => break,
            }
        }
        out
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
    /// test you thought to run.
    fn set_entry(&self, dev: &mut impl Blocks, cluster: u32, value: u32) -> bool {
        let per_sector = self.bytes_per_sector / 4;
        let within = ((cluster % per_sector) * 4) as usize;
        for copy in 0..2u64 {
            let sector = self.fat_start + copy * self.fat_sectors as u64
                + (cluster / per_sector) as u64;
            let mut b = [0u8; 512];
            if !dev.read(sector, &mut b) {
                return false;
            }
            // The top four bits belong to the filesystem; preserve them.
            let old = le32(&b, within) & 0xF000_0000;
            b[within..within + 4].copy_from_slice(&(old | (value & 0x0FFF_FFFF)).to_le_bytes());
            if !dev.write(sector, &b) {
                return false;
            }
        }
        true
    }

    /// Finds a cluster nobody is using.
    ///
    /// A linear scan from the start. A real filesystem keeps a hint of
    /// where it last looked; this one has nothing to gain from that yet
    /// and everything to gain from being obviously correct.
    fn find_free(&self, dev: &mut impl Blocks, after: u32) -> Option<u32> {
        let per_sector = self.bytes_per_sector / 4;
        let total = self.fat_sectors * per_sector;
        let mut b = [0u8; 512];
        let mut sector = u32::MAX;
        for c in after.max(2)..total {
            let want = self.fat_start + (c / per_sector) as u64;
            if want as u32 != sector {
                if !dev.read(want, &mut b) {
                    return None;
                }
                sector = want as u32;
            }
            if le32(&b, ((c % per_sector) * 4) as usize) & 0x0FFF_FFFF == 0 {
                return Some(c);
            }
        }
        None
    }

    fn write_cluster(&self, dev: &mut impl Blocks, cluster: u32, from: &[u8]) -> bool {
        let lba = self.cluster_lba(cluster);
        let per = self.bytes_per_sector as usize;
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

    /// Writes a file into the root directory, replacing any file of the
    /// same name. Returns the number of clusters it took.
    ///
    /// Short names only, upper case, 8.3 — which is all the reader
    /// understands and all anything here needs to write.
    pub fn create(&self, dev: &mut impl Blocks, name: &str, data: &[u8]) -> Option<u32> {
        let (base, ext) = split83(name)?;

        // The chain first, so that if anything fails the directory has
        // not yet been told about a file that does not exist.
        let per_cluster = self.cluster_bytes();
        let needed = data.len().div_ceil(per_cluster).max(1);
        let mut chain = Vec::with_capacity(needed);
        let mut search = 2;
        for _ in 0..needed {
            let c = self.find_free(dev, search)?;
            // Claim it immediately, or the next search finds it again.
            if !self.set_entry(dev, c, END) {
                return None;
            }
            chain.push(c);
            search = c + 1;
        }
        for (i, c) in chain.iter().enumerate() {
            let at = i * per_cluster;
            let end = (at + per_cluster).min(data.len());
            let slice = if at < data.len() { &data[at..end] } else { &[][..] };
            if !self.write_cluster(dev, *c, slice) {
                return None;
            }
            let next = if i + 1 < chain.len() { chain[i + 1] } else { END };
            if !self.set_entry(dev, *c, next) {
                return None;
            }
        }

        // And only now the record that makes it visible.
        self.put_entry(dev, &base, &ext, chain[0], data.len() as u32)?;
        Some(chain.len() as u32)
    }

    fn put_entry(&self, dev: &mut impl Blocks, base: &[u8; 8], ext: &[u8; 3],
                 cluster: u32, size: u32) -> Option<()> {
        let mut buf = alloc::vec![0u8; self.cluster_bytes()];
        let mut c = self.root_cluster;
        loop {
            if !self.read_cluster(dev, c, &mut buf) {
                return None;
            }
            for i in 0..buf.len() / 32 {
                let r = &buf[i * 32..i * 32 + 32];
                let free = r[0] == 0x00 || r[0] == 0xE5;
                let same = r[0..8] == base[..] && r[8..11] == ext[..];
                if !free && !same {
                    continue;
                }
                let e = &mut buf[i * 32..i * 32 + 32];
                e.fill(0);
                e[0..8].copy_from_slice(base);
                e[8..11].copy_from_slice(ext);
                e[11] = 0x20; // an ordinary file
                e[20..22].copy_from_slice(&((cluster >> 16) as u16).to_le_bytes());
                e[26..28].copy_from_slice(&((cluster & 0xFFFF) as u16).to_le_bytes());
                e[28..32].copy_from_slice(&size.to_le_bytes());
                return self.write_cluster(dev, c, &buf).then_some(());
            }
            match self.next(dev, c) {
                Some(n) => c = n,
                // The root is full and extending it is another job.
                None => return None,
            }
        }
    }
}

fn split83(name: &str) -> Option<([u8; 8], [u8; 3])> {
    let (b, e) = match name.split_once('.') {
        Some((b, e)) => (b, e),
        None => (name, ""),
    };
    if b.is_empty() || b.len() > 8 || e.len() > 3 {
        return None;
    }
    let mut base = [b' '; 8];
    let mut ext = [b' '; 3];
    for (i, c) in b.bytes().take(8).enumerate() {
        base[i] = c.to_ascii_uppercase();
    }
    for (i, c) in e.bytes().take(3).enumerate() {
        ext[i] = c.to_ascii_uppercase();
    }
    Some((base, ext))
}
