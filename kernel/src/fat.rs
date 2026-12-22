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

use alloc::string::String;
use alloc::vec::Vec;

pub const END: u32 = 0x0FFF_FFF8;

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

    /// Makes everything written so far survive a power cut. A device
    /// with no cache to lose, or no way to be told, has nothing to do.
    fn flush(&mut self) -> bool {
        true
    }
}

pub struct Fat {
    /// The volume's first sector on the disk. Zero for a bare volume,
    /// and whatever the partition table said otherwise.
    pub base: u64,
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
        if fat_sectors == 0 || root_cluster < 2 {
            return None;
        }

        Some(Fat {
            base,
            bytes_per_sector,
            sectors_per_cluster,
            fat_start: base + reserved as u64,
            fat_sectors,
            data_start: base + (reserved + fats * fat_sectors) as u64,
            root_cluster,
            label,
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

    pub fn cluster_bytes(&self) -> usize {
        (self.bytes_per_sector * self.sectors_per_cluster) as usize
    }

    fn cluster_lba(&self, cluster: u32) -> u64 {
        // Clusters are numbered from two; the first two entries of the
        // table are reserved and describe the media rather than data.
        self.data_start + (cluster as u64 - 2) * self.sectors_per_cluster as u64
    }

    /// The next cluster of a file, or None at the end of the chain.
    pub fn next(&self, dev: &mut (impl Blocks + ?Sized), cluster: u32) -> Option<u32> {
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

    pub fn read_cluster(&self, dev: &mut (impl Blocks + ?Sized), cluster: u32, into: &mut [u8]) -> bool {
        let lba = self.cluster_lba(cluster);
        let per = self.bytes_per_sector as usize;
        let whole = (self.sectors_per_cluster as usize * per).min(into.len() / per * per);
        dev.read_many(lba, &mut into[..whole])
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
    pub fn list(&self, dev: &mut (impl Blocks + ?Sized), cluster: u32) -> Vec<Entry> {
        let mut out = Vec::new();
        let mut buf = alloc::vec![0u8; self.cluster_bytes()];
        let mut c = cluster;
        // A chain that cycles - a corrupt table entry, or one misread
        // in flight - walks forever, and this walk runs while the
        // caller holds the USB stack's lock, so forever here is a
        // machine that looks dead: no cursor, no keys, no frames, no
        // message. The first guard against it was a step bound of
        // 65536, which was arithmetic done wrong: with every read
        // succeeding, that is eight minutes under the lock before
        // giving up, indistinguishable from forever to anyone at the
        // keyboard. The tortoise below is exact and immediate instead:
        // it follows the chain at half speed through the table alone,
        // and the walk abandoning the moment the hare laps it costs
        // one extra table read per two clusters listed. The step cap
        // stays as the backstop for a chain that is absurdly long
        // without cycling - no real directory spans 4096 clusters.
        let mut tortoise = cluster;
        let mut steps = 0u32;
        loop {
            steps += 1;
            if steps > 4096 {
                crate::serial_println!("  fat: a directory chain ran \
                    past 4096 clusters without ending - abandoned at \
                    cluster {}", c);
                break;
            }
            // Not at step two: there the tortoise's first move lands
            // exactly where a linear chain's hare stands - one move
            // each - and every two-cluster directory reads as a cycle.
            // From step four on the hare is strictly ahead on any
            // chain that does not really loop.
            if steps % 2 == 0 && steps > 2 {
                tortoise = match self.next(dev, tortoise) {
                    Some(n) => n,
                    None => tortoise,
                };
                if tortoise == c {
                    crate::serial_println!("  fat: a directory chain \
                        cycles - the hare lapped the tortoise at \
                        cluster {} after {} steps; abandoned", c,
                        steps);
                    break;
                }
            }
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
    /// The cluster after `c`, reading the table sector only when it is
    /// not the one already in `table`.
    fn next_cached(&self, dev: &mut (impl Blocks + ?Sized), c: u32,
                   table: &mut [u8; 512], table_at: &mut u64) -> Option<u32> {
        let per_sector = (self.bytes_per_sector / 4).max(1);
        let sector = self.fat_start + (c / per_sector) as u64;
        if sector != *table_at {
            if !dev.read(sector, table) {
                return None;
            }
            *table_at = sector;
        }
        let v = le32(table, ((c % per_sector) * 4) as usize) & 0x0FFF_FFFF;
        if v >= END || v < 2 { None } else { Some(v) }
    }

    /// A file's bytes, read as runs of consecutive clusters - a file the
    /// stick was given in one copy is usually one run - with the table
    /// sector that says where the chain goes kept between steps rather
    /// than read again for every cluster.
    pub fn read_file(&self, dev: &mut (impl Blocks + ?Sized), e: &Entry) -> Vec<u8> {
        let size = e.size as usize;
        let cluster = self.cluster_bytes();
        let per_sector = (self.bytes_per_sector / 4).max(1);
        let mut out: Vec<u8> = Vec::with_capacity(size);
        let _ = per_sector;
        let mut table = [0u8; 512];
        let mut table_at = u64::MAX;
        let mut c = e.cluster;
        let mut buf: Vec<u8> = Vec::new();
        while out.len() < size && c >= 2 {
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
            buf.resize(sectors * self.bytes_per_sector as usize, 0);
            if !dev.read_many(self.cluster_lba(start), &mut buf) {
                break;
            }
            out.extend_from_slice(&buf[..want]);
            match after {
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
    fn set_entry(&self, dev: &mut (impl Blocks + ?Sized), cluster: u32, value: u32) -> bool {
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
    /// The volume's own hint about where free space starts.
    ///
    /// Without it the search begins at cluster two and walks the table.
    /// On a 64 MiB fixture that is instant; on a 7 GB stick with 6 GB
    /// used it is one and a half million table entries read a sector at
    /// a time over USB, which is not a hang but is long enough to be
    /// mistaken for one.
    fn free_hint(&self, dev: &mut (impl Blocks + ?Sized)) -> u32 {
        let mut b = [0u8; 512];
        // FSInfo sits one sector into the volume on every FAT32 volume
        // Windows has ever made.
        let where_ = self.base + 1;
        if !dev.read(where_, &mut b) {
            return 2;
        }
        if le32(&b, 0) != 0x4161_5252 || le32(&b, 484) != 0x6141_7272 {
            return 2;
        }
        let hint = le32(&b, 492);
        if hint < 2 || hint == 0xFFFF_FFFF {
            return 2;
        }
        hint
    }

    fn find_free(&self, dev: &mut (impl Blocks + ?Sized), after: u32) -> Option<u32> {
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
        // The hint is a hint. A stale one points past the last free
        // cluster, and giving up there would report a full disk with
        // gigabytes free on it.
        if after > 2 {
            return self.find_free(dev, 2);
        }
        None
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
        let per = self.bytes_per_sector as usize;
        let lba = self.cluster_lba(cluster);
        let end = to.min(buf.len()).min(self.sectors_per_cluster as usize * per);
        if from >= end {
            return true;
        }
        let mut sec = alloc::vec![0u8; per];
        for i in from / per..end.div_ceil(per) {
            let at = i * per;
            sec.fill(0);
            let n = (buf.len().saturating_sub(at)).min(per);
            sec[..n].copy_from_slice(&buf[at..at + n]);
            if !dev.write(lba + i as u64, &sec) {
                return false;
            }
        }
        true
    }

    fn write_cluster(&self, dev: &mut (impl Blocks + ?Sized), cluster: u32, from: &[u8]) -> bool {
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
    pub fn create(&self, dev: &mut (impl Blocks + ?Sized), name: &str, data: &[u8]) -> Option<u32> {
        // The directory it goes in, which used to be the root and only
        // the root. A name with no separator still resolves to the root,
        // so every existing caller is unaffected.
        let (dir, leaf) = self.split_parent(dev, name)?;
        let (base, ext) = split83(leaf)?;

        // The chain first, so that if anything fails the directory has
        // not yet been told about a file that does not exist.
        let per_cluster = self.cluster_bytes();
        let needed = data.len().div_ceil(per_cluster).max(1);
        let mut chain = Vec::with_capacity(needed);
        let mut search = self.free_hint(dev);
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
            // The sectors the data fills and no more: past a file's size
            // the bytes are never read, so they need not be written.
            if !self.write_span(dev, *c, slice, 0, slice.len()) {
                return None;
            }
            let next = if i + 1 < chain.len() { chain[i + 1] } else { END };
            if !self.set_entry(dev, *c, next) {
                return None;
            }
        }

        // And only now the record that makes it visible.
        let Some(displaced) = self.put_entry(dev, dir, &base, &ext,
                                             chain[0], data.len() as u32,
                                             0x20)
        else {
            // The chain is nobody's if the directory never learned of
            // it. Without this, every failed create leaked its
            // clusters - the stick carries a little row of orphaned
            // end-of-chain markers from the days when it happened
            // twice a boot.
            self.release(dev, chain[0]);
            return None;
        };

        // The clusters the old copy of this file used are nobody's now.
        // Without this, rewriting the same file every boot leaks a
        // cluster a boot - slowly, silently, on the one disk we write to.
        if displaced >= 2 && displaced != chain[0] {
            self.release(dev, displaced);
        }
        Some(chain.len() as u32)
    }

    /// Mark a cluster chain free.
    fn release(&self, dev: &mut (impl Blocks + ?Sized), first: u32) {
        let mut c = first;
        // Bounded: a corrupt chain that loops would otherwise never end,
        // and clearing the table forever is worse than leaking.
        for _ in 0..4096 {
            let next = self.next(dev, c);
            if !self.set_entry(dev, c, 0) {
                return;
            }
            match next {
                Some(n) => c = n,
                None => return,
            }
        }
    }

    /// Place a directory record, returning the first cluster of whatever
    /// file it replaced, or zero if it replaced nothing.
    /// Writes a directory record into `dir`, which used to be the root
    /// and nothing else. A filesystem with subdirectories needs to put
    /// records in them.
    #[allow(clippy::too_many_arguments)]
    fn put_entry(&self, dev: &mut (impl Blocks + ?Sized), dir: u32,
                 base: &[u8; 8], ext: &[u8; 3],
                 cluster: u32, size: u32, attr: u8) -> Option<u32> {
        let mut buf = alloc::vec![0u8; self.cluster_bytes()];
        let mut c = dir;
        loop {
            if !self.read_cluster(dev, c, &mut buf) {
                return None;
            }
            for i in 0..buf.len() / 32 {
                let r = &buf[i * 32..i * 32 + 32];
                // Long-name entries hold UTF-16 fragments where a name
                // would be. Comparing against them is comparing against
                // noise.
                if r[11] & 0x0F == 0x0F && r[0] != 0x00 && r[0] != 0xE5 {
                    continue;
                }
                let free = r[0] == 0x00 || r[0] == 0xE5;
                let same = r[0..8] == base[..] && r[8..11] == ext[..];
                if !free && !same {
                    continue;
                }
                // What this entry displaced, so the caller can release
                // the clusters it used to point at.
                let displaced = if same {
                    ((le16(r, 20) as u32) << 16) | le16(r, 26) as u32
                } else {
                    0
                };
                let was_end = r[0] == 0x00;

                let e = &mut buf[i * 32..i * 32 + 32];
                e.fill(0);
                e[0..8].copy_from_slice(base);
                e[8..11].copy_from_slice(ext);
                e[11] = attr; // 0x20 a file, 0x10 a directory
                e[20..22].copy_from_slice(&((cluster >> 16) as u16).to_le_bytes());
                e[26..28].copy_from_slice(&((cluster & 0xFFFF) as u16).to_le_bytes());
                e[28..32].copy_from_slice(&size.to_le_bytes());

                // A zero first byte is not a free slot - it is the end
                // of the directory, and everything past it is ignored
                // rather than empty. Filling it without putting the
                // marker back makes whatever stale bytes sit behind it
                // into the next directory entry, on a stick that has
                // had files deleted from it.
                let mut to = i * 32 + 32;
                if was_end && (i + 1) * 32 + 32 <= buf.len() {
                    buf[(i + 1) * 32..(i + 1) * 32 + 32].fill(0);
                    to = (i + 1) * 32 + 32;
                }
                // Only the sector or two this record touches.
                return self.write_span(dev, c, &buf, i * 32, to).then(|| displaced);
            }
            match self.next(dev, c) {
                Some(n) => c = n,
                None => {
                    // The directory is out of slots. It grows the way
                    // any file does: one more cluster on its chain.
                    //
                    // This used to be refused as "another job", and
                    // the refusal stayed invisible until the stick's
                    // root crossed exactly one cluster of records -
                    // then every create failed while every replace
                    // worked, for days of verdict tables, and the
                    // first unrelated Windows copy that grew the
                    // directory "fixed" it. A full directory is not
                    // an error; it is Tuesday.
                    let hint = self.free_hint(dev);
                    let grown = self.find_free(dev, hint)?;
                    if !self.set_entry(dev, grown, END) {
                        return None;
                    }
                    // Zeroed before it is linked: a fresh directory
                    // cluster holding stale bytes is a directory full
                    // of ghost records.
                    if !self.write_cluster(dev, grown, &[])
                        || !self.set_entry(dev, c, grown)
                    {
                        self.set_entry(dev, grown, 0);
                        return None;
                    }
                    c = grown;
                }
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
    pub fn walk(&self, dev: &mut (impl Blocks + ?Sized), path: &str) -> Option<Entry> {
        let mut here = Entry {
            name: String::new(),
            cluster: self.root_cluster,
            size: 0,
            directory: true,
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
            let entries = self.list(dev, here.cluster);
            let found = entries
                .into_iter()
                .find(|e| e.name.eq_ignore_ascii_case(part))?;
            here = found;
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
        let (parent, name) = self.split_parent(dev, path)?;
        if name.is_empty() {
            return None;
        }
        // Already there, and already a directory, is success. Already
        // there as a file is not.
        if let Some(found) = self.walk(dev, path) {
            return if found.directory { Some(found.cluster) } else { None };
        }
        let (base, ext) = split83(name)?;

        let hint = self.free_hint(dev);
        let c = self.find_free(dev, hint)?;
        if !self.set_entry(dev, c, END) {
            return None;
        }

        // Its own contents: the two records, then nothing. Nothing
        // matters - a zero first byte is what tells a reader the
        // directory ends here, and a cluster left holding whatever the
        // last file put there would be read as entries.
        let mut buf = alloc::vec![0u8; self.cluster_bytes()];
        let dot_cluster = c;
        let dotdot_cluster = if parent == self.root_cluster { 0 } else { parent };
        for (i, (nm, cl)) in [(b".       ", dot_cluster), (b"..      ", dotdot_cluster)]
            .into_iter()
            .enumerate()
        {
            let e = &mut buf[i * 32..i * 32 + 32];
            e[0..8].copy_from_slice(nm);
            e[8..11].copy_from_slice(b"   ");
            e[11] = 0x10;
            e[20..22].copy_from_slice(&((cl >> 16) as u16).to_le_bytes());
            e[26..28].copy_from_slice(&(cl as u16).to_le_bytes());
            // Size is zero for a directory, always. A reader that trusts
            // a size here walks off the end of it.
        }
        if !self.write_cluster(dev, c, &buf) {
            return None;
        }

        // And only now the record that makes it visible, which is the
        // same ordering `create` uses and for the same reason: a
        // directory entry pointing at a chain that does not exist is
        // worse than no entry at all.
        self.put_entry(dev, parent, &base, &ext, c, 0, 0x10)?;
        Some(c)
    }
}

// ---- changing what is already there ----------------------------------

impl Fat {
    /// Finds the directory record for a path and hands its position to a
    /// closure, writing the cluster back if the closure changed it.
    ///
    /// Every operation below needs the same three things - which cluster
    /// of which directory holds the record, and where in it - and
    /// getting that wrong writes a 32-byte record over something else's.
    /// Doing it once is the difference between three careful functions
    /// and three chances to be careless.
    fn with_record<T>(
        &self,
        dev: &mut (impl Blocks + ?Sized),
        path: &str,
        f: impl FnOnce(&mut [u8]) -> Option<T>,
    ) -> Option<T> {
        let (dir, leaf) = self.split_parent(dev, path)?;
        let (base, ext) = split83(leaf)?;
        let mut buf = alloc::vec![0u8; self.cluster_bytes()];
        let mut c = dir;
        loop {
            if !self.read_cluster(dev, c, &mut buf) {
                return None;
            }
            for i in 0..buf.len() / 32 {
                let r = &buf[i * 32..i * 32 + 32];
                // The end of the directory. Nothing beyond it is a
                // record, and reading on would read whatever the cluster
                // held before.
                if r[0] == 0x00 {
                    return None;
                }
                // Deleted, or a long-name fragment, which holds UTF-16
                // where a name would be.
                if r[0] == 0xE5 || r[11] & 0x0F == 0x0F {
                    continue;
                }
                if r[0..8] != base[..] || r[8..11] != ext[..] {
                    continue;
                }
                let out = f(&mut buf[i * 32..i * 32 + 32])?;
                // The record's own sector, not the cluster around it.
                return self.write_span(dev, c, &buf, i * 32, i * 32 + 32).then_some(out);
            }
            match self.next(dev, c) {
                Some(n) => c = n,
                None => return None,
            }
        }
    }

    /// Deletes a file.
    ///
    /// Two halves, and the order is the whole of the correctness: the
    /// record is marked deleted *first*, then the clusters are freed. The
    /// other way round leaves, for a moment, a directory entry pointing
    /// at clusters the allocator may already have handed to something
    /// else - and a reader in that moment sees a file whose contents are
    /// another file's.
    ///
    /// A directory is refused unless it is empty, because freeing its
    /// chain would orphan everything inside it with nothing left to say
    /// where any of it went.
    pub fn remove(&self, dev: &mut (impl Blocks + ?Sized), path: &str) -> bool {
        let Some(found) = self.walk(dev, path) else { return false };
        if found.directory {
            let inside = self.list(dev, found.cluster);
            if inside.iter().any(|e| e.name != "." && e.name != "..") {
                return false;
            }
        }
        let chain = self.with_record(dev, path, |r| {
            let first = ((le16(r, 20) as u32) << 16) | le16(r, 26) as u32;
            r[0] = 0xE5;
            Some(first)
        });
        match chain {
            Some(first) if first >= 2 => {
                self.release(dev, first);
                true
            }
            Some(_) => true,
            None => false,
        }
    }

    /// Renames a file within the directory it is already in.
    ///
    /// Moving between directories is a different operation - it needs a
    /// record written in one place and removed from another, with a
    /// window in between where the file is in both or neither - and
    /// refusing it is better than doing half of it.
    pub fn rename(&self, dev: &mut (impl Blocks + ?Sized), from: &str, to: &str) -> bool {
        if to.contains(['/', '\\']) {
            return false;
        }
        let Some((_, leaf)) = self.split_parent(dev, from) else { return false };
        if leaf.eq_ignore_ascii_case(to) {
            return true;
        }
        let Some((base, ext)) = split83(to) else { return false };

        // The destination must not already exist, or renaming would make
        // two records with one name and a reader would find whichever it
        // reached first.
        let parent = match from.rfind(['/', '\\']) {
            None => alloc::string::String::new(),
            Some(at) => alloc::format!("{}/", &from[..at]),
        };
        if self.walk(dev, &alloc::format!("{}{}", parent, to)).is_some() {
            return false;
        }

        self.with_record(dev, from, |r| {
            r[0..8].copy_from_slice(&base);
            r[8..11].copy_from_slice(&ext);
            Some(())
        })
        .is_some()
    }

    /// Adds to the end of a file.
    ///
    /// Reads what is there, joins the new bytes, writes it back. That is
    /// honest rather than clever: appending in place means finding the
    /// last cluster, filling the unused tail of it, and extending the
    /// chain - which is three partial writes that each have to survive
    /// being interrupted. Rewriting the whole file is one `create`, and
    /// `create` already releases what the old copy used.
    ///
    /// The cost is real and worth stating: appending to a large file
    /// reads and writes all of it. A program doing that in a loop is
    /// quadratic. It is correct, and the faster version is a later
    /// problem.
    pub fn append(&self, dev: &mut (impl Blocks + ?Sized), path: &str, data: &[u8]) -> bool {
        let mut all = match self.walk(dev, path) {
            Some(e) if !e.directory => self.read_file(dev, &e),
            Some(_) => return false,
            None => Vec::new(),
        };
        all.extend_from_slice(data);
        self.create(dev, path, &all).is_some()
    }
}
