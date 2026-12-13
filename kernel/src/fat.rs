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
