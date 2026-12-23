//! One name for a file, whatever disk it is on.
//!
//! Until now every piece of code that wanted a file knew which disk it
//! was on, how to get block access to that disk, and that the
//! filesystem was FAT32. That is workable for code the boot calls,
//! which has all of those things in scope. It is impossible for a
//! system call, which arrives from ring 3 holding a name and nothing
//! else.
//!
//! So: volumes are mounted once and kept, files are opened by name and
//! referred to afterwards by a number, and nothing above this layer
//! knows what a cluster is. FAT32 stays the only implementation - it
//! is what the firmware can read and what the stick is formatted as -
//! but it is now behind something, which is the point. The plan has
//! said "a virtual filesystem layer so the ugly part is replaceable
//! later" since before there was a disk driver.

use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU64, Ordering};
use spin::Mutex;

use crate::fat::Fat;

/// Which disk a volume lives on.
///
/// Not a trait object, because the two cases need entirely different
/// things borrowed for the duration of a read and neither can hand out
/// a `&mut dyn Blocks` that outlives its lock. An enum of the two
/// disks this kernel has is honest about that and is two arms long.
#[derive(Clone, Copy, PartialEq)]
pub enum Disk {
    /// The internal NVMe.
    Internal,
    /// A USB mass storage device, by position in the controller list.
    Stick(usize),
}

pub struct Mount {
    pub disk: Disk,
    pub label: String,
    fs: Fat,
}

static MOUNTS: Mutex<Vec<Mount>> = Mutex::new(Vec::new());

/// Which volume an open file is on: an index into `MOUNTS`, or this for
/// the Windows volume, which is not in that table.
const WINDOWS_VOLUME: usize = usize::MAX;

/// A file somebody has open: what it is and where its bytes are, never
/// the bytes themselves.
///
/// It used to hold the whole file, read at open time. That was fine for
/// a boot log and impossible for a game whose largest file is 1.9 GB on
/// a 256 MiB kernel heap - and every process that opened the file paid
/// for its own copy. Now opening costs a path walk (and for FAT, one walk
/// of the cluster chain), and a read at offset N reads the blocks around
/// N through the block cache below.
pub struct File {
    volume: usize,
    name: String,
    inner: Mutex<FileInner>,
}

struct FileInner {
    size: u64,
    backing: Backing,
}

enum Backing {
    /// A directory: opens, holds no bytes (see `open`).
    Nothing,
    /// A FAT file: its first cluster and the runs its chain makes. `gen`
    /// is `FAT_GEN` when the runs were made; a write to any FAT volume
    /// since then means the file may have been rewritten somewhere else,
    /// so the runs are made again from the name before the next read.
    Fat { first: u32, runs: Vec<(u32, u32)>, gen: u64 },
    /// A file on the Windows volume, which nothing can change while
    /// Muninn runs.
    Ntfs { file: u64, stream: crate::ntfs::Stream },
}

/// An open handle: the file, and where this handle reads next.
struct Open {
    file: Arc<File>,
    at: u64,
}

static OPEN: Mutex<Vec<Option<Open>>> = Mutex::new(Vec::new());

/// Bumped by every operation that changes a FAT volume. Cached blocks
/// and open files' cluster runs carry the value they were made under,
/// and anything older is made again: a rewrite can move a file to other
/// clusters, and reading the old ones would return whatever is there now.
static FAT_GEN: AtomicU64 = AtomicU64::new(1);

// ---- the block cache --------------------------------------------------
//
// File contents, in blocks of `BLOCK` bytes keyed by (volume, file,
// block number). Bounded: `CACHE_BLOCKS` blocks, eight megabytes, least
// recently used out first. A read of a 300 MB file streams through it in
// eight megabytes; a program reading the same small region over and over
// (a header, an index) reads the disk once.
//
// Keyed by file rather than by disk block because NTFS has files whose
// bytes are not plain disk blocks (resident data, sparse runs), and
// because a key by file is what lets a FAT rewrite be told apart: the
// key carries `FAT_GEN`.

const BLOCK: usize = 128 * 1024;
const CACHE_BLOCKS: usize = 64;

struct Cached {
    volume: usize,
    file: u64,
    index: u64,
    gen: u64,
    used: u64,
    data: Vec<u8>,
}

struct Cache {
    blocks: Vec<Cached>,
    clock: u64,
    hits: u64,
    misses: u64,
}

static CACHE: Mutex<Cache> = Mutex::new(Cache { blocks: Vec::new(), clock: 0, hits: 0, misses: 0 });

impl Cache {
    /// Copies `into.len()` bytes from `skip` into a cached block, if it
    /// is there and current.
    fn copy(&mut self, volume: usize, file: u64, index: u64, gen: u64, skip: usize, into: &mut [u8]) -> bool {
        self.clock += 1;
        let clock = self.clock;
        match self.blocks.iter_mut().find(|b| b.volume == volume && b.file == file && b.index == index && b.gen == gen) {
            Some(b) if b.data.len() >= skip + into.len() => {
                b.used = clock;
                into.copy_from_slice(&b.data[skip..skip + into.len()]);
                self.hits += 1;
                true
            }
            _ => {
                self.misses += 1;
                false
            }
        }
    }

    fn put(&mut self, volume: usize, file: u64, index: u64, gen: u64, data: Vec<u8>) {
        self.clock += 1;
        let used = self.clock;
        // The same block again (two readers missed at once), or a stale
        // copy of it: replaced in place.
        if let Some(b) = self.blocks.iter_mut().find(|b| b.volume == volume && b.file == file && b.index == index) {
            *b = Cached { volume, file, index, gen, used, data };
            return;
        }
        if self.blocks.len() < CACHE_BLOCKS {
            self.blocks.push(Cached { volume, file, index, gen, used, data });
            return;
        }
        if let Some(oldest) = self.blocks.iter_mut().min_by_key(|b| b.used) {
            *oldest = Cached { volume, file, index, gen, used, data };
        }
    }
}

/// How the cache is doing: blocks held, bytes held, hits, misses.
pub fn cache_stats() -> (usize, usize, u64, u64) {
    let c = CACHE.lock();
    (c.blocks.len(), c.blocks.iter().map(|b| b.data.len()).sum(), c.hits, c.misses)
}

// ---- the Windows volume -----------------------------------------------

/// The laptop's Windows partition, mounted read-only. Not in `MOUNTS`:
/// every volume there is a write target, and this one is never anything
/// but read. Its device is a `nvme::ReadOnlyPart`, which has no way to
/// write, over a namespace the NVMe driver has fenced against writes.
struct Windows {
    fs: crate::ntfs::Ntfs,
    dev: crate::nvme::ReadOnlyPart,
    /// Where it is, for the log and the checks.
    place: WindowsPlace,
    /// The last directory listed, by path: `entry` is asked for one name
    /// at a time, and System32 has twenty thousand of them.
    listed: Option<(String, Vec<crate::ntfs::DirEntry>)>,
}

/// Where the Windows volume was found.
#[derive(Clone, Debug)]
pub struct WindowsPlace {
    pub nsid: u32,
    pub partition: u32,
    pub first_lba: u64,
    pub blocks: u64,
    pub block_size: u32,
    pub name: String,
}

static WINDOWS: Mutex<Option<Windows>> = Mutex::new(None);

/// Runs `f` on the Windows volume and its read-only device, if one is
/// mounted.
pub fn with_windows<T>(f: impl FnOnce(&mut crate::ntfs::Ntfs, &mut dyn crate::ntfs::Sectors) -> T) -> Option<T> {
    let mut held = crate::thread::hold(&WINDOWS);
    let w = held.as_mut()?;
    Some(f(&mut w.fs, &mut w.dev))
}

/// What the Windows volume says about itself, and where it was found.
pub fn windows_info() -> Option<(crate::ntfs::VolumeInfo, WindowsPlace)> {
    let held = crate::thread::hold(&WINDOWS);
    let w = held.as_ref()?;
    Some((w.fs.info().clone(), w.place.clone()))
}

/// Finds a Windows NTFS volume on the internal disk and mounts it
/// read-only. Only GPT Basic Data partitions are looked at: the EFI
/// system partition, Microsoft's reserved partition and the recovery
/// partition are listed and never opened. Returns a line for the log.
fn mount_windows() -> Option<String> {
    use crate::gpt::Role;
    let nvme = crate::nvme::disk()?;
    if nvme.is_dead() {
        return None;
    }
    let mut found: Option<Windows> = None;
    for ns in nvme.namespaces() {
        let table = match crate::gpt::read(ns.block_size, ns.max_lba, &mut |lba, into| nvme.read_ns(ns.nsid, lba, into)) {
            Ok(t) => t,
            Err(_) => continue,
        };
        // A namespace with a table was fenced by the boot's decision. If
        // it somehow is not, nothing on it is mounted: the read-only
        // promise rests on that decision, not on this function.
        if nvme.write_allowed(ns.nsid, 0, 1) {
            crate::serial_println!("  namespace {} has a partition table and is not fenced - not mounting anything on it", ns.nsid);
            continue;
        }
        for p in table.partitions.iter() {
            crate::serial_println!("  namespace {} partition {}: {:?} at block {}, {} MiB [{}]",
                ns.nsid, p.index + 1, p.role, p.first,
                p.blocks() * ns.block_size as u64 / (1024 * 1024), p.name);
        }
        for p in table.partitions.iter().filter(|p| p.role == Role::BasicData) {
            let Some(mut dev) = crate::nvme::ReadOnlyPart::new(nvme, ns.nsid, p.first, p.blocks()) else { continue };
            match crate::ntfs::Ntfs::mount(&mut dev) {
                Ok(mut fs) => {
                    let has_windows = fs.walk(&mut dev, "Windows").is_ok();
                    let place = WindowsPlace {
                        nsid: ns.nsid, partition: p.index + 1, first_lba: p.first,
                        blocks: p.blocks(), block_size: ns.block_size, name: p.name.clone(),
                    };
                    let better = match &found {
                        None => true,
                        Some(_) => has_windows,
                    };
                    if better {
                        found = Some(Windows { fs, dev, place, listed: None });
                    }
                    if has_windows {
                        break;
                    }
                }
                Err(crate::ntfs::Error::Bitlocker) => {
                    crate::serial_println!("  partition {}: BitLocker-encrypted - Muninn can't read it without the recovery key", p.index + 1);
                }
                Err(crate::ntfs::Error::NotNtfs) => {}
                Err(e) => {
                    crate::serial_println!("  partition {}: NTFS that did not mount: {:?}", p.index + 1, e);
                }
            }
        }
    }
    let w = found?;
    let i = w.fs.info();
    let mut line = alloc::format!("Windows (NTFS {}.{}) [{}] serial {:016X}, read-only",
                                  i.version.0, i.version.1, i.label, i.serial);
    // Never written, whatever these say - but they say how far what is
    // read can be trusted, and that is worth one sentence.
    if i.hiberfil_live == Some(true) || i.log_clean == Some(false) {
        line.push_str(" - Windows wasn't fully shut down (Fast Startup or hibernation): files may be out of date; Shift+Shut down in Windows for a current view");
    }
    if i.dirty {
        line.push_str(" - marked dirty: Windows will check this drive on its next start");
    }
    *crate::thread::hold(&WINDOWS) = Some(w);
    Some(line)
}

/// Whether the Windows volume has this path: `Some(true)` a directory,
/// `Some(false)` a file.
fn windows_stat(path: &str) -> Option<(bool, u64)> {
    with_windows(|fs, dev| {
        let f = fs.walk(dev, path).ok()?;
        let a = fs.stat(dev, f).ok()?;
        Some((a.directory, a.size))
    })
    .flatten()
}

/// The Windows volume's attributes for a path, but only when that is
/// where the path resolves - when none of Muninn's volumes has it first.
pub fn windows_attr_if_windows(path: &str) -> Option<crate::ntfs::Attr> {
    {
        let mounts = crate::thread::hold(&MOUNTS);
        if mounts.iter().any(|m| with_disk(m.disk, |b| m.fs.walk(b, path)).flatten().is_some()) {
            return None;
        }
    }
    windows_attr(path)
}

/// Full attributes of a path on the Windows volume.
pub fn windows_attr(path: &str) -> Option<crate::ntfs::Attr> {
    with_windows(|fs, dev| {
        let f = fs.walk(dev, path).ok()?;
        fs.stat(dev, f).ok()
    })
    .flatten()
}

/// The part of a path before its last component, and whether that is
/// the root.
fn parent_of(path: &str) -> &str {
    let trimmed = path.trim_end_matches(['\\', '/']);
    match trimmed.rfind(['\\', '/']) {
        Some(at) => &trimmed[..at],
        None => "",
    }
}

fn is_root(path: &str) -> bool {
    path.chars().all(|c| c == '\\' || c == '/')
}

/// Whether a change to `path` would land on the Windows volume and must
/// be refused.
///
/// Muninn's own volumes come first in every lookup, so a path that is
/// on one of them is theirs to change, even when Windows has the same
/// path. A path on none of them is the Windows volume's if Windows has
/// it - or, for something not there yet, if Windows has its directory.
/// The root is Muninn's: a new file in the root goes to the stick, as it
/// always has.
pub fn protected(path: &str) -> bool {
    if crate::thread::hold(&WINDOWS).is_none() {
        return false;
    }
    let on_ours = |p: &str| -> bool {
        let mounts = crate::thread::hold(&MOUNTS);
        mounts.iter().any(|m| with_disk(m.disk, |b| m.fs.walk(b, p)).flatten().is_some())
    };
    if on_ours(path) {
        return false;
    }
    if windows_stat(path).is_some() {
        return true;
    }
    let parent = parent_of(path);
    if is_root(parent) || on_ours(parent) {
        return false;
    }
    matches!(windows_stat(parent), Some((true, _)))
}

/// Whether a path can be changed: `Some(true)` if it is (or would be)
/// on a volume of Muninn's own, `Some(false)` if it is on the read-only
/// Windows volume, `None` if neither has it or its directory. The system
/// call behind it lets kernel32 give a refused write Windows' own reason,
/// ERROR_WRITE_PROTECT, rather than a guess.
pub fn writable(path: &str) -> Option<bool> {
    if protected(path) {
        return Some(false);
    }
    let mounts = crate::thread::hold(&MOUNTS);
    let parent = parent_of(path);
    let there = |p: &str| mounts.iter().any(|m| with_disk(m.disk, |b| m.fs.walk(b, p)).flatten().is_some());
    (there(path) || is_root(parent) || there(parent)).then_some(true)
}

/// Runs `f` with block access to whichever disk this volume is on.
fn with_disk<T>(disk: Disk, f: impl FnOnce(&mut dyn crate::fat::Blocks) -> T) -> Option<T> {
    match disk {
        Disk::Internal => crate::nvme::with_blocks(f),
        Disk::Stick(i) => {
            if crate::usb::STACK.lock().get(i).and_then(|s| s.disk.as_ref()).is_none() {
                return None;
            }
            Some(f(&mut OneBlockAtATime { stick: i }))
        }
    }
}

/// `with_disk` for an operation that changes the volume: when it is
/// done, the device is told to put everything on media before this
/// returns, so "saved" means saved and not "in the drive's cache".
///
/// The flush is per operation, which is the right cost for a filesystem
/// that writes whole files at a time and the wrong one for the page cache
/// that will replace it - that one flushes per `fsync` and per writeback.
fn durable<T>(disk: Disk, f: impl FnOnce(&mut dyn crate::fat::Blocks) -> T) -> Option<T> {
    // Before and after: a reader that made its runs while this was
    // under way must not keep them.
    FAT_GEN.fetch_add(1, Ordering::AcqRel);
    with_disk(disk, |b| {
        let done = f(b);
        FAT_GEN.fetch_add(1, Ordering::AcqRel);
        if !b.flush() {
            crate::serial_println!("  vfs: the device refused a cache flush - the write may not survive a power cut");
        }
        done
    })
}

/// A USB stick reached one block at a time, with the USB stack's lock
/// taken for each block and let go between them.
///
/// It was held for the whole operation, which is a whole file: the
/// desktop reads the mouse through the same lock and only tries for it,
/// so for as long as a file was being written the pointer stood still.
/// On the 64 GB stick, slow per write, saving a 170 KB log was seconds
/// of frozen mouse, and a boot that saved its log every fifteen seconds
/// while PuTTY ran looked like a machine freezing over and over. Each
/// block is a whole command to the stick on its own, so nothing is lost
/// by letting go between them; file operations still do not interleave
/// with each other, because the volume table's lock is held around
/// each of them.
///
/// Letting go did not give the mouse its turn, though (MISTAKES.md,
/// 2026-12-23): what does is each block serving the input devices
/// before it lets go - `usb::serve_input`.
struct OneBlockAtATime {
    stick: usize,
}

impl OneBlockAtATime {
    fn with<T>(&mut self, f: impl FnOnce(&mut crate::msc::UsbDisk) -> T) -> Option<T> {
        let mut stacks = crate::usb::STACK.lock();
        let stack = stacks.get_mut(self.stick)?;
        let s = stack.disk.as_mut()?;
        let mut shim = crate::msc::UsbDisk { c: &mut stack.c, s };
        let done = f(&mut shim);
        // Letting go between blocks was not enough: the desktop tries
        // for this lock once every few milliseconds and the next block
        // takes it back within a microsecond. So the block that holds
        // it serves the keyboard and mouse on its way out, and the
        // desktop reads what was taken without needing the lock.
        crate::usb::serve_input(&mut stacks);
        Some(done)
    }
}

impl crate::fat::Blocks for OneBlockAtATime {
    fn read(&mut self, lba: u64, into: &mut [u8]) -> bool {
        use crate::fat::Blocks;
        self.with(|d| d.read(lba, into)).unwrap_or(false)
    }
    fn write(&mut self, lba: u64, from: &[u8]) -> bool {
        use crate::fat::Blocks;
        self.with(|d| d.write(lba, from)).unwrap_or(false)
    }
    /// Sixty-four kilobytes per hold of the lock: one command to the
    /// stick, a few milliseconds, then the mouse gets its turn.
    fn read_many(&mut self, lba: u64, into: &mut [u8]) -> bool {
        use crate::fat::Blocks;
        let bs = self.block_size().max(512) as usize;
        let piece = (64 * 1024 / bs).max(1) * bs;
        let mut lba = lba;
        for chunk in into.chunks_mut(piece) {
            if !self.with(|d| d.read_many(lba, chunk)).unwrap_or(false) {
                return false;
            }
            lba += (chunk.len().div_ceil(bs)) as u64;
        }
        true
    }

    fn block_size(&self) -> u32 {
        let stacks = crate::usb::STACK.lock();
        stacks.get(self.stick)
            .and_then(|s| s.disk.as_ref())
            .map_or(512, |d| d.block_size)
    }
}

/// Mounts everything that will mount. Called once, after the devices
/// are up.
pub fn mount_all() -> usize {
    let mut found = Vec::new();

    // The internal disk only if the volume on it is one we made. Every
    // mounted volume is a write target, and a FAT volume on an internal
    // disk is far more likely to be somebody's EFI system partition than
    // ours - on an MBR disk this would have mounted it and written to it.
    //
    // "One we made" is the NVMe driver's fence decision, the same one
    // that decides whether the disk can be written at all: a FAT32 volume
    // labelled MUNINN from block 0, on 512-byte blocks, with no partition
    // table. A volume found any other way is not mounted, so it cannot be
    // a write target.
    if crate::nvme::present() && crate::nvme::disk().is_some_and(|d| d.is_ours(1)) {
        if let Some(Some(fs)) = crate::nvme::with_blocks(|b| Fat::mount_at(b, 0)) {
            if fs.label == "MUNINN" {
                found.push(Mount { disk: Disk::Internal, label: fs.label.clone(), fs });
            } else {
                crate::serial_println!("  internal disk: FAT volume [{}] is not ours - left unmounted", fs.label);
            }
        }
    }

    let count = crate::usb::STACK.lock().len();
    for i in 0..count {
        if let Some(Some(fs)) = with_disk(Disk::Stick(i), |b| Fat::mount(b)) {
            found.push(Mount { disk: Disk::Stick(i), label: fs.label.clone(), fs });
        }
    }

    let n = found.len();
    *crate::thread::hold(&MOUNTS) = found;

    // And Windows' own drive, if the internal disk has one, read-only.
    // After Muninn's volumes, so it is last in every lookup.
    match mount_windows() {
        Some(line) => {
            crate::serial_println!("  {}", line);
            n + 1
        }
        None => n,
    }
}

/// What is mounted, as labels, for anything that wants to say so.
pub fn volumes() -> Vec<(String, bool)> {
    MOUNTS
        .lock()
        .iter()
        .map(|m| (m.label.clone(), m.disk == Disk::Internal))
        .collect()
}

/// Everything in the root of every volume.
pub fn list() -> Vec<(String, String, u32)> {
    let mounts = crate::thread::hold(&MOUNTS);
    let mut out = Vec::new();
    for m in mounts.iter() {
        let root = m.fs.root_cluster;
        if let Some(entries) = with_disk(m.disk, |b| m.fs.list(b, root)) {
            for e in entries {
                if !e.directory {
                    out.push((m.label.clone(), e.name.clone(), e.size));
                }
            }
        }
    }
    out
}

/// Reads a whole file by name, from whichever volume has it.
///
/// First match wins, and volumes are in mount order - the internal
/// disk before any stick. A real namespace would make this a question
/// of path rather than of luck; this one has no directories above the
/// root and two disks.
pub fn read(name: &str) -> Option<Vec<u8>> {
    let mounts = crate::thread::hold(&MOUNTS);
    for m in mounts.iter() {
        // Through the path walker rather than by scanning the root, so
        // that `DIR\\FILE.TXT` means what it says. A bare name still
        // works: walking a path with no separator in it looks in the
        // root and stops, which is exactly what the old code did.
        let found = with_disk(m.disk, |b| m.fs.walk(b, name)).flatten();
        if let Some(e) = found {
            if e.directory {
                continue;
            }
            return with_disk(m.disk, |b| m.fs.read_file(b, &e));
        }
    }
    drop(mounts);
    read_windows_whole(name)
}

/// The most `read` will hold in memory for a file from the Windows
/// volume. A whole-file read is for small things - a config, a manifest;
/// programs and libraries are read where they lie (`image::Source`), and
/// a reservation of hundreds of megabytes that succeeded would leave the
/// rest of the kernel without a heap.
const WHOLE_MAX: usize = 64 << 20;

/// A whole file from the Windows volume, up to `WHOLE_MAX`.
fn read_windows_whole(name: &str) -> Option<Vec<u8>> {
    with_windows(|fs, dev| {
        let f = fs.walk(dev, name).ok()?;
        let stream = fs.open(dev, f).ok()?;
        let size = usize::try_from(stream.size()).ok().filter(|&n| n <= WHOLE_MAX)?;
        let mut out = Vec::new();
        out.try_reserve_exact(size).ok()?;
        out.resize(size, 0);
        let mut at = 0usize;
        while at < size {
            let n = fs.read(dev, &stream, at as u64, &mut out[at..]).ok()?;
            if n == 0 {
                return None;
            }
            at += n;
        }
        Some(out)
    })
    .flatten()
}

/// Makes a directory, on the first volume that will take it.
///
/// Removable first, the same order and for the same reason as `write`:
/// the stick is the disk that is ours and that can be carried to another
/// machine and read.
pub fn mkdir(path: &str) -> Option<String> {
    // The Windows volume is read-only, and a change meant for it does
    // not go to the stick instead.
    if protected(path) {
        return None;
    }
    let mounts = crate::thread::hold(&MOUNTS);
    // Removable first, the same two-pass shape `write` uses - a mount
    // does not record whether it is removable, it is known from the disk.
    for removable in [true, false] {
        for m in mounts.iter() {
            if (m.disk != Disk::Internal) != removable {
                continue;
            }
            if durable(m.disk, |b| m.fs.mkdir(b, path)).flatten().is_some() {
                return Some(m.label.clone());
            }
        }
    }
    None
}

/// Lists what is inside a directory, by path.
pub fn list_dir(path: &str) -> Option<(String, Vec<crate::fat::Entry>)> {
    let mounts = crate::thread::hold(&MOUNTS);
    for m in mounts.iter() {
        let found = with_disk(m.disk, |b| m.fs.walk(b, path)).flatten();
        if let Some(e) = found {
            if !e.directory {
                continue;
            }
            let entries = with_disk(m.disk, |b| m.fs.list(b, e.cluster))?;
            return Some((m.label.clone(), entries));
        }
    }
    drop(mounts);
    // The Windows volume's, in the same shape. A size past what a FAT
    // record holds is shown as the most it can hold; this is for the
    // shell's `ls`, and `stat` has the real one.
    let mut held = crate::thread::hold(&WINDOWS);
    let w = held.as_mut()?;
    let f = w.fs.walk(&mut w.dev, path).ok()?;
    if !w.fs.stat(&mut w.dev, f).ok()?.directory {
        return None;
    }
    let entries = w.fs.list(&mut w.dev, f).ok()?;
    let label = w.fs.info().label.clone();
    Some((label, entries.into_iter().map(|e| crate::fat::Entry {
        name: e.name,
        short: e.short.unwrap_or_default(),
        cluster: 0,
        size: e.attr.size.min(u32::MAX as u64) as u32,
        directory: e.attr.directory,
    }).collect()))
}

/// Writes a whole file. Returns the volume it landed on.
///
/// Removable disks first, deliberately. The stick is the one disk we
/// know is ours, it is the one that can be carried to another computer
/// and read, and it is the reason the USB mass storage driver exists
/// at all. The internal disk is a fallback.
///
/// This was a property of `save_verdict` before there was a filesystem
/// layer, and moving the layer underneath it nearly lost it - mount
/// order put the internal disk first and the results quietly started
/// going somewhere nobody could carry away.
/// The same as `write`, but only if nothing holds the volume table or
/// the USB stack: for a machine that is dying, which must not wait on a
/// lock the thing that killed it may be holding.
pub fn write_if_free(name: &str, data: &[u8]) -> Option<String> {
    let mounts = MOUNTS.try_lock()?;
    if crate::usb::STACK.try_lock().is_none() {
        return None;
    }
    for removable in [true, false] {
        for m in mounts.iter() {
            if (m.disk != Disk::Internal) != removable {
                continue;
            }
            if durable(m.disk, |b| m.fs.create(b, name, data)).flatten().is_some() {
                return Some(m.label.clone());
            }
        }
    }
    None
}

pub fn write(name: &str, data: &[u8]) -> Option<String> {
    // The Windows volume is read-only, and a change meant for it does
    // not go to the stick instead.
    if protected(name) {
        return None;
    }
    let mounts = crate::thread::hold(&MOUNTS);
    for removable in [true, false] {
        for m in mounts.iter() {
            if (m.disk != Disk::Internal) != removable {
                continue;
            }
            if durable(m.disk, |b| m.fs.create(b, name, data)).flatten().is_some() {
                return Some(m.label.clone());
            }
        }
    }
    None
}

// ---- handles --------------------------------------------------------

/// Opens a file and returns a number to refer to it by.
///
/// Numbers start at 1 so that zero is always "no file", which saves
/// every caller from inventing its own sentinel.
///
/// Muninn's own volumes first, in mount order, then the Windows volume:
/// the same order every other lookup here uses, so that a name opens the
/// file `stat` described.
pub fn open(name: &str) -> Option<u64> {
    let file = open_fat(name).or_else(|| open_windows(name))?;
    let mut open = OPEN.lock();
    let slot = open.iter().position(|s| s.is_none()).unwrap_or_else(|| {
        open.push(None);
        open.len() - 1
    });
    open[slot] = Some(Open { file: Arc::new(file), at: 0 });
    Some(slot as u64 + 1)
}

fn open_fat(name: &str) -> Option<File> {
    let mounts = crate::thread::hold(&MOUNTS);
    for (i, m) in mounts.iter().enumerate() {
        let Some(e) = with_disk(m.disk, |b| m.fs.walk(b, name)).flatten() else { continue };
        // A directory opens, and holds no bytes.
        //
        // A program asks for a handle on a directory to keep a reference
        // to it - a shell opens `.` at startup so it can come back to it
        // - and refusing meant `busybox ash` exited before running
        // anything. Reading one gives zero bytes, which is the one honest
        // answer: a FAT directory's cluster holds records, not contents.
        if e.directory {
            return Some(File { volume: i, name: String::from(name),
                               inner: Mutex::new(FileInner { size: 0, backing: Backing::Nothing }) });
        }
        let gen = FAT_GEN.load(Ordering::Acquire);
        let size = e.size as u64;
        let runs = with_disk(m.disk, |b| m.fs.extents(b, e.cluster, size)).unwrap_or_default();
        return Some(File {
            volume: i,
            name: String::from(name),
            inner: Mutex::new(FileInner { size, backing: Backing::Fat { first: e.cluster, runs, gen } }),
        });
    }
    None
}

fn open_windows(name: &str) -> Option<File> {
    with_windows(|fs, dev| {
        let f = fs.walk(dev, name).ok()?;
        let a = fs.stat(dev, f).ok()?;
        if a.directory {
            return Some(File { volume: WINDOWS_VOLUME, name: String::from(name),
                               inner: Mutex::new(FileInner { size: 0, backing: Backing::Nothing }) });
        }
        match fs.open(dev, f) {
            Ok(stream) => Some(File {
                volume: WINDOWS_VOLUME,
                name: String::from(name),
                inner: Mutex::new(FileInner { size: stream.size(), backing: Backing::Ntfs { file: f, stream } }),
            }),
            Err(why) => {
                // Said once per open, with the reason, because the program
                // only sees "access denied" and that alone explains nothing.
                crate::serial_println!("  vfs: {} on the Windows volume can't be read: {:?}", name, why);
                None
            }
        }
    })
    .flatten()
}

/// The open file behind a handle, and where the handle reads next.
fn handle(handle: u64) -> Option<(Arc<File>, u64)> {
    let open = OPEN.lock();
    let slot = open.get((handle.checked_sub(1)?) as usize)?.as_ref()?;
    Some((slot.file.clone(), slot.at))
}

/// Copies the next `into.len()` bytes out of an open file. Returns how
/// many there were, which is zero at the end.
///
/// The position is read, the bytes are read with no table lock held -
/// a read can sleep on the disk - and the position is moved after.
pub fn read_handle(h: u64, into: &mut [u8]) -> Option<usize> {
    let (file, at) = handle(h)?;
    let n = read_file_at(&file, at, into)?;
    let mut open = OPEN.lock();
    if let Some(Some(slot)) = open.get_mut((h - 1) as usize) {
        if Arc::ptr_eq(&slot.file, &file) {
            slot.at = at + n as u64;
        }
    }
    Some(n)
}

/// Reads at a stated offset without moving the handle's position.
#[allow(dead_code)]
pub fn read_at(h: u64, offset: u64, into: &mut [u8]) -> Option<usize> {
    let (file, _) = handle(h)?;
    read_file_at(&file, offset, into)
}

/// The bytes of a file from `offset`, through the block cache.
fn read_file_at(file: &File, offset: u64, into: &mut [u8]) -> Option<usize> {
    let mut inner = crate::thread::hold(&file.inner);
    refresh(file, &mut inner)?;
    if offset >= inner.size || into.is_empty() {
        return Some(0);
    }
    let n = ((inner.size - offset) as usize).min(into.len());
    let (key, gen) = match &inner.backing {
        Backing::Nothing => return Some(0),
        Backing::Fat { first, gen, .. } => (*first as u64, *gen),
        Backing::Ntfs { file, .. } => (*file, 0),
    };
    let mut done = 0usize;
    while done < n {
        let at = offset + done as u64;
        let index = at / BLOCK as u64;
        let skip = (at % BLOCK as u64) as usize;
        // A large read that starts on a block boundary goes to the disk
        // in one piece of up to four megabytes - a few commands in
        // flight at once rather than one block at a time - and is not
        // kept: a program reading a file through in large pieces will
        // not ask for the same bytes again, and keeping them would push
        // out everything that will be.
        let whole = ((n - done) / BLOCK * BLOCK).min(32 * BLOCK);
        if skip == 0 && whole >= 2 * BLOCK {
            let mut piece = alloc::vec![0u8; whole];
            if !fill(file.volume, &inner.backing, at, &mut piece) {
                return if done > 0 { Some(done) } else { None };
            }
            into[done..done + whole].copy_from_slice(&piece);
            done += whole;
            continue;
        }
        let take = (BLOCK - skip).min(n - done);
        let out = &mut into[done..done + take];
        if !CACHE.lock().copy(file.volume, key, index, gen, skip, out) {
            // Not cached: read the whole block - or what of it the file
            // has - and keep it.
            let start = index * BLOCK as u64;
            let len = ((inner.size - start) as usize).min(BLOCK);
            let mut block = alloc::vec![0u8; len];
            if !fill(file.volume, &inner.backing, start, &mut block) {
                return if done > 0 { Some(done) } else { None };
            }
            out.copy_from_slice(&block[skip..skip + take]);
            CACHE.lock().put(file.volume, key, index, gen, block);
        }
        done += take;
    }
    Some(n)
}

/// A FAT file's runs made again if any FAT volume has changed since they
/// were made - it may have been rewritten elsewhere on its volume, or
/// removed. None if it no longer exists.
fn refresh(file: &File, inner: &mut FileInner) -> Option<()> {
    let Backing::Fat { gen, .. } = &inner.backing else { return Some(()) };
    let now = FAT_GEN.load(Ordering::Acquire);
    if *gen == now {
        return Some(());
    }
    let mounts = crate::thread::hold(&MOUNTS);
    let m = mounts.get(file.volume)?;
    let e = with_disk(m.disk, |b| m.fs.walk(b, &file.name)).flatten()?;
    if e.directory {
        return None;
    }
    let runs = with_disk(m.disk, |b| m.fs.extents(b, e.cluster, e.size as u64)).unwrap_or_default();
    inner.size = e.size as u64;
    inner.backing = Backing::Fat { first: e.cluster, runs, gen: now };
    Some(())
}

/// Reads one cache block's worth of a file from its volume.
fn fill(volume: usize, backing: &Backing, start: u64, into: &mut [u8]) -> bool {
    match backing {
        Backing::Nothing => true,
        Backing::Fat { runs, .. } => {
            let mounts = crate::thread::hold(&MOUNTS);
            let Some(m) = mounts.get(volume) else { return false };
            with_disk(m.disk, |b| m.fs.read_extents(b, runs, start, into)).unwrap_or(false)
        }
        Backing::Ntfs { stream, .. } => {
            with_windows(|fs, dev| matches!(fs.read(dev, stream, start, into), Ok(n) if n == into.len()))
                .unwrap_or(false)
        }
    }
}

/// Moves the read position. `from` is 0 for the start of the file, 1
/// for the current position and 2 for the end, which is what every
/// caller of this has meant by those numbers since the 1970s.
///
/// Returns the new position. A seek past the end is allowed and reads
/// nothing, which is what a file system is supposed to do; a seek
/// before the start is refused.
pub fn seek(h: u64, offset: i64, from: u32) -> Option<u64> {
    let size = size(h)?;
    let mut open = OPEN.lock();
    let slot = open.get_mut((h.checked_sub(1)?) as usize)?.as_mut()?;
    let base = match from {
        0 => 0i128,
        1 => slot.at as i128,
        2 => size as i128,
        _ => return None,
    };
    let want = base + offset as i128;
    if want < 0 || want > i64::MAX as i128 {
        return None;
    }
    slot.at = want as u64;
    Some(slot.at)
}

/// How long an open file is. For a FAT file, what the directory says now,
/// not when it was opened - the same file can grow under a handle.
pub fn size(h: u64) -> Option<u64> {
    let (file, _) = handle(h)?;
    let mut inner = crate::thread::hold(&file.inner);
    refresh(&file, &mut inner)?;
    Some(inner.size)
}

pub fn close(handle: u64) -> bool {
    let Some(index) = handle.checked_sub(1) else { return false };
    let mut open = OPEN.lock();
    match open.get_mut(index as usize) {
        Some(slot @ Some(_)) => {
            *slot = None;
            true
        }
        _ => false,
    }
}

/// For the places that want to say which volume a handle came from.
pub fn describe(h: u64) -> Option<(String, String)> {
    let (file, _) = handle(h)?;
    if file.volume == WINDOWS_VOLUME {
        let label = windows_info().map(|(i, _)| i.label).unwrap_or_default();
        return Some((label, file.name.clone()));
    }
    let mounts = crate::thread::hold(&MOUNTS);
    let label = mounts.get(file.volume)?.label.clone();
    Some((label, file.name.clone()))
}

/// Deletes a file or an empty directory, on whichever volume has it.
///
/// Every volume is tried rather than the first that mounts, because a
/// name that exists on two disks has to be deleted from the one it was
/// read from - and `read` searches in the same order, so they agree.
pub fn remove(path: &str) -> Option<String> {
    // The Windows volume is read-only, and a change meant for it does
    // not go to the stick instead.
    if protected(path) {
        return None;
    }
    let mounts = crate::thread::hold(&MOUNTS);
    for m in mounts.iter() {
        if durable(m.disk, |b| m.fs.remove(b, path)).unwrap_or(false) {
            return Some(m.label.clone());
        }
    }
    None
}

/// Renames within a directory.
pub fn rename(from: &str, to: &str) -> Option<String> {
    if protected(from) || protected(to) {
        return None;
    }
    let mounts = crate::thread::hold(&MOUNTS);
    for m in mounts.iter() {
        if durable(m.disk, |b| m.fs.rename(b, from, to)).unwrap_or(false) {
            return Some(m.label.clone());
        }
    }
    None
}

/// Adds to the end of a file, creating it if there is none.
///
/// Removable first, the same order `write` uses, so that a file appended
/// to repeatedly stays on one disk instead of being created on the stick
/// and extended on the internal one.
/// Empties a file, or makes an empty one.
///
/// What `"w"` means and what this filesystem could not do: a program
/// rewriting a file in place was appending to it instead, so writing
/// the same config twice produced it twice. Nothing said so at the time
/// - the writes succeeded and the file was simply wrong.
///
/// It is `write` with nothing, which already releases whatever the old
/// copy used. The subtlety is that it must also work for a file that
/// is not there, because `CREATE_ALWAYS` means "make it, or empty it".
pub fn truncate(path: &str) -> Option<String> {
    write(path, &[])
}

pub fn append(path: &str, data: &[u8]) -> Option<String> {
    // The Windows volume is read-only, and a change meant for it does
    // not go to the stick instead.
    if protected(path) {
        return None;
    }
    let mounts = crate::thread::hold(&MOUNTS);
    // An existing file is extended where it already is, wherever that
    // is - otherwise the first append would move it.
    for m in mounts.iter() {
        let there = with_disk(m.disk, |b| m.fs.walk(b, path)).flatten().is_some();
        if there && durable(m.disk, |b| m.fs.append(b, path, data)).unwrap_or(false) {
            return Some(m.label.clone());
        }
    }
    for removable in [true, false] {
        for m in mounts.iter() {
            if (m.disk != Disk::Internal) != removable {
                continue;
            }
            if durable(m.disk, |b| m.fs.append(b, path, data)).unwrap_or(false) {
                return Some(m.label.clone());
            }
        }
    }
    None
}

/// Whether something is there, and whether it is a directory.
///
/// `Some(true)` is a directory, `Some(false)` a file, `None` nothing of
/// that name on any volume. Three answers rather than two because a
/// program asking "does this exist" and one asking "is this a folder"
/// are asking different questions of the same call.
pub fn stat(path: &str) -> Option<bool> {
    stat_size(path).map(|(directory, _)| directory)
}

/// `stat`, and the size: what the directory record says, which for a
/// directory is zero. Answered from the record, so asking costs a walk
/// and not a read of the file.
pub fn stat_size(path: &str) -> Option<(bool, u64)> {
    let mounts = crate::thread::hold(&MOUNTS);
    for m in mounts.iter() {
        if let Some(e) = with_disk(m.disk, |b| m.fs.walk(b, path)).flatten() {
            return Some((e.directory, e.size as u64));
        }
    }
    drop(mounts);
    windows_stat(path)
}

/// The nth thing in a directory, skipping `.` and `..`, with its long
/// name and its 8.3 alias both.
///
/// Those two are real entries and a program enumerating a directory does
/// not want them - every caller would filter them out, so filtering here
/// means one place rather than every place.
///
/// A long name used to be swapped for its alias when it was over 55
/// bytes, because the record a program read it into had room for 55.
/// The alias opens the same file, but a program looking through a
/// directory for a name it knows compares names, and never found it.
/// The record has room for any name FAT can hold now, so the name is
/// the name.
///
/// Every volume that has the directory is listed, in mount order, a name
/// already listed from an earlier one left out - the same union that
/// `stat`, `open` and `read` search. It listed only the first volume that
/// had the directory, and every volume has a root: a file written to the
/// stick could be opened by name and was missing from a listing of the
/// root, because the internal disk's root was the one listed.
pub fn entry(path: &str, index: usize) -> Option<Listed> {
    use alloc::collections::BTreeSet;
    let mut listed: Vec<Listed> = Vec::new();
    {
        let mounts = crate::thread::hold(&MOUNTS);
        // Upper-cased names from the volumes already listed; only filled
        // once a second volume turns out to have the directory too, so a
        // directory on one volume costs nothing extra.
        let mut earlier: BTreeSet<String> = BTreeSet::new();
        let mut this: Vec<crate::fat::Entry> = Vec::new();
        for m in mounts.iter() {
            let Some(dir) = with_disk(m.disk, |b| m.fs.walk(b, path)).flatten() else { continue };
            if !dir.directory {
                continue;
            }
            let Some(entries) = with_disk(m.disk, |b| m.fs.list(b, dir.cluster)) else { continue };
            for e in this.drain(..) {
                earlier.insert(e.name.chars().map(crate::fat::upcase).collect());
            }
            for e in entries {
                if e.name == "." || e.name == ".." {
                    continue;
                }
                if !earlier.is_empty() {
                    let up: String = e.name.chars().map(crate::fat::upcase).collect();
                    if earlier.contains(&up) {
                        continue;
                    }
                }
                if listed.len() == index {
                    return Some(Listed::from_fat(&e));
                }
                listed.push(Listed::from_fat(&e));
                this.push(e);
            }
        }
    }
    // Then the Windows volume's, after everything of Muninn's, leaving
    // out names already listed. The listing is kept between calls: this
    // is asked for one name at a time, and System32 has twenty thousand.
    let mut held = crate::thread::hold(&WINDOWS);
    let w = held.as_mut()?;
    let fresh = !matches!(&w.listed, Some((p, _)) if p == path);
    if fresh {
        let f = w.fs.walk(&mut w.dev, path).ok()?;
        let entries = w.fs.list(&mut w.dev, f).ok()?;
        w.listed = Some((String::from(path), entries));
    }
    let (_, entries) = w.listed.as_ref()?;
    let want = index - listed.len();
    if listed.is_empty() {
        return entries.get(want).map(Listed::from_ntfs);
    }
    let ours: BTreeSet<String> = listed.iter().map(|e| e.name.chars().map(crate::fat::upcase).collect()).collect();
    entries
        .iter()
        .filter(|e| !ours.contains(&e.name.chars().map(crate::fat::upcase).collect::<String>()))
        .nth(want)
        .map(Listed::from_ntfs)
}

/// One thing in a directory, from whichever volume it is on.
#[derive(Clone, Debug)]
pub struct Listed {
    pub name: String,
    /// The 8.3 alias, if the file has one apart from its name.
    pub short: String,
    pub size: u64,
    pub directory: bool,
    /// Windows FILE_ATTRIBUTE_* bits.
    pub attributes: u32,
    /// FILETIMEs, zero where the volume keeps none.
    pub created: u64,
    pub modified: u64,
    pub accessed: u64,
}

impl Listed {
    fn from_fat(e: &crate::fat::Entry) -> Listed {
        Listed {
            name: e.name.clone(),
            short: e.short.clone(),
            size: e.size as u64,
            directory: e.directory,
            attributes: if e.directory { 0x10 } else { 0x80 },
            created: 0,
            modified: 0,
            accessed: 0,
        }
    }
    fn from_ntfs(e: &crate::ntfs::DirEntry) -> Listed {
        Listed {
            name: e.name.clone(),
            short: e.short.clone().unwrap_or_default(),
            size: e.attr.size,
            directory: e.attr.directory,
            // Read-only, as the volume is: a program that checks before
            // writing learns the truth up front.
            attributes: e.attr.attributes | 0x01,
            created: e.attr.created,
            modified: e.attr.modified,
            accessed: e.attr.accessed,
        }
    }
}

/// Runs `f` on the internal disk's volume, holding the volume table for
/// the whole of it and flushing the device after.
///
/// That volume is mounted only when it is one this project made - the
/// `MUNINN` label `mount_all` insists on - which in QEMU is the emulated
/// NVMe image and on the laptop is nothing at all. So this is the place
/// for a check that has to write things a bug could get wrong: it can
/// only ever reach a disk image, never the stick the machine boots from.
pub fn on_internal<T>(f: impl FnOnce(&Fat, &mut dyn crate::fat::Blocks) -> T) -> Option<T> {
    let mounts = crate::thread::hold(&MOUNTS);
    let m = mounts.iter().find(|m| m.disk == Disk::Internal)?;
    durable(m.disk, |b| f(&m.fs, b))
}
