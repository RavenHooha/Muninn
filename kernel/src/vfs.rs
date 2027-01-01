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

use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use crate::lock::Mutex;

use crate::fat::Fat;

/// Which disk a volume lives on.
///
/// Not a trait object, because the two cases need entirely different
/// things borrowed for the duration of a read and neither can hand out
/// a `&mut dyn Blocks` that outlives its lock. An enum of the two
/// disks this kernel has is honest about that and is two arms long.
#[derive(Clone, Copy, PartialEq)]
pub enum Disk {
    /// The internal NVMe, when all of it is Muninn's: the emulator's.
    Internal,
    /// A volume kept by `stick.rs`, by its place there: a USB mass
    /// storage device by position in the controller list, or - at
    /// `stick::OWN` - Muninn's partition of an internal disk that is
    /// otherwise somebody else's.
    Stick(usize),
}

impl Disk {
    /// Muninn's partition: where the system is kept once it has one.
    const OWN: Disk = Disk::Stick(crate::stick::OWN);

    /// A stick: what can be taken out and read on another machine.
    fn carried(self) -> bool {
        matches!(self, Disk::Stick(i) if i != crate::stick::OWN)
    }
}

/// What a new file is for, which decides the volume it is offered to
/// first. Only where there is something to choose: a file that is there
/// already is changed where it is, and a directory that is on one volume
/// only gets what is made in it.
#[derive(Clone, Copy, PartialEq)]
enum For {
    /// To be carried away: a log, a verdict, a picture of the screen -
    /// what the kernel saves for whoever will read it on another machine.
    /// A stick first, because that is the disk that goes there.
    Carrying,
    /// To be kept: what programs make. Muninn's partition first, because
    /// that is the disk the system is on, and the fast one.
    Keeping,
}

/// The volumes in the order a new file is offered to them. The whole
/// internal disk last in both: it is the emulator's, and was always the
/// fallback.
fn offered(mounts: &[Mount], what: For) -> Vec<&Mount> {
    let rank = |m: &Mount| match (m.disk, what) {
        (Disk::Internal, _) => 2,
        (d, For::Carrying) => if d.carried() { 0 } else { 1 },
        (d, For::Keeping) => if d.carried() { 1 } else { 0 },
    };
    let mut all: Vec<&Mount> = mounts.iter().collect();
    all.sort_by_key(|m| rank(m));
    all
}

/// The label of the volume Muninn makes on its partition.
pub const OWN_LABEL: &str = "MUNINN-DISK";

pub struct Mount {
    pub disk: Disk,
    pub label: String,
    /// Shared with whoever reads a file's bytes, which is done without the
    /// table (`fill`).
    fs: Arc<Fat>,
}

/// Looked at by any number at once - is it there, how large, what is in it,
/// its bytes - and had alone by whoever changes a file (`lock::Shared`).
/// Nobody writes to a disk with it held: what a change left owed is the
/// writer's (`stick.rs`).
static MOUNTS: crate::lock::Shared<Vec<Mount>> = crate::lock::Shared::new(Vec::new());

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
///
/// One per file, however many handles are open on it: every open of a
/// FAT file finds the `File` already there by where its record is
/// (`fat::Place`), so a write through one handle is seen at once by a
/// read through another, and the share modes the handles were opened
/// with can be weighed against each other.
pub struct File {
    volume: usize,
    /// The path it was opened by, or renamed to since. Used to find it
    /// again after something else changed its volume by name.
    name: Mutex<String>,
    /// Where its record is, for a FAT file or directory; None for a root,
    /// which has none, and for the Windows volume's files, which nothing
    /// here can change.
    place: Mutex<Option<crate::fat::Place>>,
    /// Looked at by all who read the file at once, and had alone by whoever
    /// changes it or finds out again where it is. One reader waiting for a
    /// stick used to keep the others from what was in memory.
    inner: crate::lock::Shared<FileInner>,
    /// Deleted while open, with every handle sharing delete: it goes when
    /// the last of them closes, as on Windows.
    delete_pending: AtomicBool,
    /// `FAT_GEN` as it was when this file was last found to be where
    /// `inner` says it is.
    seen: AtomicU64,
}

struct FileInner {
    size: u64,
    backing: Backing,
}

enum Backing {
    /// A directory: opens, holds no bytes (see `open`).
    Nothing,
    /// A FAT file: its first cluster and the runs its chain makes.
    /// `stamp` is `FAT_GEN` when the runs were made. A change to any FAT
    /// volume by name since the file was last looked for (`File.seen`: a
    /// whole file rewritten, removed, renamed) means it may be somewhere
    /// else now, so before the next read or write its record is looked at
    /// again, and the runs are made again if it is (`refresh`). Changes
    /// made through a handle keep these up to date themselves and do not
    /// count.
    Fat { first: u32, runs: Vec<(u32, u32)>, stamp: u64 },
    /// A file on the Windows volume, which nothing can change while
    /// Muninn runs.
    Ntfs { file: u64, stream: crate::ntfs::Stream },
}

/// What a handle may do with its file, as `open_ex` is asked for it.
pub const READ: u32 = 1;
pub const WRITE: u32 = 2;
/// Write, but only ever at the end: `FILE_APPEND_DATA` without
/// `FILE_WRITE_DATA`.
pub const APPEND: u32 = 4;
pub const DELETE: u32 = 8;

/// What a handle lets others do while it is open: Windows' FILE_SHARE_*
/// bits, with Windows' values.
pub const SHARE_READ: u32 = 1;
pub const SHARE_WRITE: u32 = 2;
pub const SHARE_DELETE: u32 = 4;
pub const SHARE_ALL: u32 = 7;

/// How a handle behaves.
pub const DELETE_ON_CLOSE: u32 = 1;
/// Opened for overlapped I/O: a read or write at a stated offset leaves
/// the handle's position alone.
pub const OVERLAPPED: u32 = 2;
/// Every write reaches the medium before it returns.
pub const WRITE_THROUGH: u32 = 4;
/// A directory's own handle is what is asked for (Windows'
/// FILE_FLAG_BACKUP_SEMANTICS): without it a directory is not opened to
/// write, with it it may be, where it can be changed.
pub const AS_DIRECTORY: u32 = 8;

/// Windows' dispositions, by their values.
pub const CREATE_NEW: u32 = 1;
pub const CREATE_ALWAYS: u32 = 2;
pub const OPEN_EXISTING: u32 = 3;
#[allow(dead_code)]
pub const OPEN_ALWAYS: u32 = 4;
pub const TRUNCATE_EXISTING: u32 = 5;

/// Why a file operation was refused, as the Win32 error a program will
/// be given for it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Error {
    NotFound,
    PathNotFound,
    Denied,
    BadHandle,
    WriteProtect,
    Sharing,
    Exists,
    Invalid,
    Full,
    NegativeSeek,
    TooLarge,
    Device,
    Memory,
}

impl Error {
    pub fn win32(self) -> u32 {
        match self {
            Error::NotFound => 2,      // ERROR_FILE_NOT_FOUND
            Error::PathNotFound => 3,  // ERROR_PATH_NOT_FOUND
            Error::Denied => 5,        // ERROR_ACCESS_DENIED
            Error::BadHandle => 6,     // ERROR_INVALID_HANDLE
            Error::Memory => 8,        // ERROR_NOT_ENOUGH_MEMORY
            Error::WriteProtect => 19, // ERROR_WRITE_PROTECT
            Error::Sharing => 32,      // ERROR_SHARING_VIOLATION
            Error::Exists => 80,       // ERROR_FILE_EXISTS
            Error::Invalid => 87,      // ERROR_INVALID_PARAMETER
            Error::Full => 112,        // ERROR_DISK_FULL
            Error::NegativeSeek => 131, // ERROR_NEGATIVE_SEEK
            Error::TooLarge => 223,    // ERROR_FILE_TOO_LARGE
            Error::Device => 1117,     // ERROR_IO_DEVICE
        }
    }
}

/// One open of a file: what `CreateFile` made. Duplicating a handle
/// gives a second number for the same object - the same position, the
/// same access - which is what Windows does too.
struct Object {
    file: Arc<File>,
    /// Where this open reads and writes next.
    at: AtomicU64,
    access: u32,
    share: u32,
    flags: AtomicU32,
    /// The kernel's own reads, the old `open` call, and a mapping's own
    /// handle: never weighed against share modes, in either direction.
    internal: bool,
}

/// What a handle names, and what it allows: what the open does, or less
/// where it is a duplicate that was asked for with less.
#[derive(Clone)]
struct Held {
    object: Arc<Object>,
    access: u32,
}

impl core::ops::Deref for Held {
    type Target = Object;
    fn deref(&self) -> &Object {
        &self.object
    }
}

/// Every holder's table of handles, by process id - zero for the
/// kernel's own. A handle is an index into its holder's table (plus
/// `FIRST_HANDLE`), and the object behind it is reached only through
/// that table: the same number in another process is another entry, or
/// nothing.
///
/// It was one table for the machine, numbered from 3 up in order, and
/// every file call took the bare number - so any program could read,
/// overwrite, cut or mark for deletion another program's open file, or
/// the loader's open of an image, by counting (MISTAKES.md, 2026-12-23).
struct Tables(BTreeMap<u64, Vec<Option<Held>>>);

impl Tables {
    /// Every open in every table: for the questions about a file rather
    /// than a handle - is it open already, does every open share delete.
    fn objects(&self) -> impl Iterator<Item = &Arc<Object>> {
        self.0.values().flat_map(|t| t.iter().flatten()).map(|h| &h.object)
    }

    fn get(&self, who: u64, h: u64) -> Option<Held> {
        self.0.get(&who)?.get(slot_of(h)?)?.clone()
    }

    fn claim(&mut self, who: u64, obj: Held) -> u64 {
        let table = self.0.entry(who).or_default();
        let slot = table.iter().position(|s| s.is_none()).unwrap_or_else(|| {
            table.push(None);
            table.len() - 1
        });
        table[slot] = Some(obj);
        slot as u64 + FIRST_HANDLE
    }

    /// The same object at the same number in another table - for a child
    /// inheriting the handles it was handed. False if the number is taken
    /// there.
    fn claim_at(&mut self, who: u64, h: u64, obj: Held) -> bool {
        let Some(slot) = slot_of(h) else { return false };
        let table = self.0.entry(who).or_default();
        if table.len() <= slot {
            // At most a number the parent's own table goes up to.
            table.resize(slot + 1, None);
        }
        if table[slot].is_some() {
            return false;
        }
        table[slot] = Some(obj);
        true
    }

    fn take(&mut self, who: u64, h: u64) -> Option<Held> {
        let table = self.0.get_mut(&who)?;
        let gone = table.get_mut(slot_of(h)?)?.take();
        if table.iter().all(|s| s.is_none()) {
            self.0.remove(&who);
        }
        gone
    }
}

static OPEN: Mutex<Tables> = Mutex::new(Tables(BTreeMap::new()));

/// The kernel's own table, for the opens it makes for itself.
const KERNEL: u64 = 0;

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
    stamp: u64,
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
    fn copy(&mut self, volume: usize, file: u64, index: u64, stamp: u64, skip: usize, into: &mut [u8]) -> bool {
        self.clock += 1;
        let clock = self.clock;
        match self.blocks.iter_mut().find(|b| b.volume == volume && b.file == file && b.index == index && b.stamp == stamp) {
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

    fn put(&mut self, volume: usize, file: u64, index: u64, stamp: u64, data: Vec<u8>) {
        self.clock += 1;
        let used = self.clock;
        // The same block again (two readers missed at once), or a stale
        // copy of it: replaced in place.
        if let Some(b) = self.blocks.iter_mut().find(|b| b.volume == volume && b.file == file && b.index == index) {
            *b = Cached { volume, file, index, stamp, used, data };
            return;
        }
        if self.blocks.len() < CACHE_BLOCKS {
            self.blocks.push(Cached { volume, file, index, stamp, used, data });
            return;
        }
        if let Some(oldest) = self.blocks.iter_mut().min_by_key(|b| b.used) {
            *oldest = Cached { volume, file, index, stamp, used, data };
        }
    }
}

impl Cache {
    /// Drops a file's blocks from `from` to `to` (block numbers, `to`
    /// not included): what a write through a handle changed. Only those,
    /// and only that file's - a write in place moves nothing else, so
    /// nothing else is stale.
    fn forget(&mut self, volume: usize, file: u64, from: u64, to: u64) {
        self.blocks.retain(|b| !(b.volume == volume && b.file == file && b.index >= from && b.index < to));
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
/// Whether there is one, for whoever only wants to know that: asking the
/// lock meant waiting for somebody listing System32.
static HAS_WINDOWS: AtomicBool = AtomicBool::new(false);

/// What reading a file's bytes from the Windows volume takes, to do it with
/// nothing held: a library of a hundred megabytes is read for as long as
/// that takes, and everybody else's names are looked up meanwhile.
fn windows_reader() -> Option<((u64, u64), crate::nvme::ReadOnlyPart)> {
    let held = crate::thread::hold(&WINDOWS);
    let w = held.as_ref()?;
    Some((w.fs.geometry(), w.dev))
}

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
                        found = Some(Windows { fs, dev, place });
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
    HAS_WINDOWS.store(true, Ordering::Release);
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
        let mounts = MOUNTS.look();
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
    // Its blocks are known by number and are written whoever it belongs to.
    if crate::blackbox::is_it(path) || crate::stick::is_journal(path) {
        return true;
    }
    if !HAS_WINDOWS.load(Ordering::Acquire) {
        return false;
    }
    let on_ours = |p: &str| -> bool {
        let mounts = MOUNTS.look();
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

/// The same, asked by whoever is about to change it: a library read from
/// there is not to be had from memory any more.
fn refused(path: &str) -> bool {
    crate::imgcache::changed(path);
    protected(path)
}

/// Whether somebody has this file open to write to it.
pub fn open_for_writing(path: &str) -> bool {
    let Some(found) = find_fat(path) else { return false };
    let Some(file) = opened(&found) else { return false };
    OPEN.lock().objects().any(|o| Arc::ptr_eq(&o.file, &file) && o.access & (WRITE | APPEND) != 0)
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
    let mounts = MOUNTS.look();
    let parent = parent_of(path);
    let there = |p: &str| mounts.iter().any(|m| with_disk(m.disk, |b| m.fs.walk(b, p)).flatten().is_some());
    (there(path) || is_root(parent) || there(parent)).then_some(true)
}

/// Runs `f` with block access to whichever disk this volume is on.
fn with_disk<T>(disk: Disk, f: impl FnOnce(&mut dyn crate::fat::Blocks) -> T) -> Option<T> {
    crate::trace!(Deed, 0);
    match disk {
        Disk::Internal => crate::nvme::with_blocks(f),
        Disk::Stick(i) => {
            crate::stick::block(i)?;
            Some(f(&mut crate::stick::Kept(i)))
        }
    }
}

/// `with_disk` for an operation that changes the volume. On the internal
/// disk, everything is on the medium before this returns. On a stick it is
/// in memory (`stick.rs`), and on the stick within a second, or when
/// somebody asks for it: `sync`, or a program's `FlushFileBuffers`.
fn durable<T>(disk: Disk, f: impl FnOnce(&mut dyn crate::fat::Blocks) -> T) -> Option<T> {
    let _changing = crate::thread::hold(&CHANGING);
    changed(disk, f)
}

/// `durable` for whoever has `CHANGING` already.
fn changed<T>(disk: Disk, f: impl FnOnce(&mut dyn crate::fat::Blocks) -> T) -> Option<T> {
    // Before and after: a reader that made its runs while this was
    // under way must not keep them.
    FAT_GEN.fetch_add(1, Ordering::AcqRel);
    say_when();
    with_disk(disk, |b| {
        let done = f(b);
        FAT_GEN.fetch_add(1, Ordering::AcqRel);
        if !b.flush() {
            crate::serial_println!("  vfs: the device refused a cache flush - the write may not survive a power cut");
        }
        done
    })
}

/// What time it is, for the records a change writes: the FAT driver has
/// no clock. Nothing, on a machine whose clock could not be read. Said by
/// whoever is about to change a volume.
fn say_when() {
    crate::fat::set_now(crate::clock::now().map_or(0, |s| (s + 11_644_473_600) * 10_000_000));
}

/// Held by whoever is in the middle of changing a file, for as long as the
/// change takes, and by a stick's writer for the moment in which it takes
/// what says where files are, so that it has all of a change or none of it
/// (`between`).
///
/// Whoever changes a file has the volumes alone as well, and the writer
/// used to wait for those: which is to wait for everybody who only looks,
/// one of whom may be reading a directory from the stick, while nobody new
/// may look. It takes its moment several times a second.
static CHANGING: Mutex<()> = Mutex::new(());

fn sync_disk(disk: Disk) -> Option<bool> {
    match disk {
        Disk::Internal => with_disk(disk, |b| b.flush()),
        Disk::Stick(i) => Some(crate::stick::sync(i)),
    }
}

/// Everything written so far is on its medium when this returns.
pub fn sync() {
    let disks: Vec<Disk> = MOUNTS.look().iter().map(|m| m.disk).collect();
    for d in disks {
        sync_disk(d);
    }
}

/// A file of exactly `bytes` on the first stick there is, made if it is not
/// there: which stick, how large its blocks are, and which of them are the
/// file's, in order, as runs. For somebody who writes them by number
/// (`blackbox.rs`); never the internal disk.
pub fn fixed_file(name: &str, bytes: usize) -> Option<(usize, usize, Vec<(u64, u64)>)> {
    let sticks: Vec<Disk> = MOUNTS.look().iter().map(|m| m.disk).filter(|d| d.carried()).collect();
    sticks.into_iter().find_map(|disk| fixed_on(disk, name, bytes))
}

/// The same on one volume that `stick.rs` keeps.
fn fixed_on(disk: Disk, name: &str, bytes: usize) -> Option<(usize, usize, Vec<(u64, u64)>)> {
    let there = || {
        let mounts = MOUNTS.look();
        let m = mounts.iter().find(|m| m.disk == disk)?;
        runs_of(m, name, bytes)
    };
    there().or_else(|| {
        let empty = crate::heap::filled(bytes, b'\n')?;
        {
            let mounts = MOUNTS.alone();
            let m = mounts.iter().find(|m| m.disk == disk)?;
            durable(disk, |b| m.fs.create(b, name, &empty)).flatten()?;
        }
        // Whoever asks reads and writes it past what is in memory.
        sync_disk(disk);
        there()
    })
}

/// The blocks of a file of exactly `bytes` on this volume, if it is there.
fn runs_of(m: &Mount, name: &str, bytes: usize) -> Option<(usize, usize, Vec<(u64, u64)>)> {
    let Disk::Stick(stick) = m.disk else { return None };
    with_disk(m.disk, |b| {
        let e = m.fs.walk(b, name).filter(|e| !e.directory && e.size as usize == bytes)?;
        let block = b.block_size().max(512) as usize;
        let per = (m.fs.cluster_bytes() / block) as u64;
        let runs = m.fs.extents(b, e.cluster, bytes as u64).iter()
            .map(|&(first, count)| (m.fs.cluster_lba(first), count as u64 * per)).collect();
        Some((stick, block, runs))
    }).flatten()
}

/// Nobody is in the middle of changing a file for as long as this is held.
pub fn between() -> impl Sized {
    crate::thread::hold(&CHANGING)
}

/// A stick's volume, once whatever the last boot left half done on it is
/// done (`journal.rs`).
fn mount_stick(i: usize) -> Option<Mount> {
    let look = || {
        let fs = with_disk(Disk::Stick(i), |b| Fat::mount(b))??;
        Some(Mount { disk: Disk::Stick(i), label: fs.label.clone(), fs: Arc::new(fs) })
    };
    mount_kept(i, look)
}

/// The volume on Muninn's partition, if it has made one there (`settle.rs`):
/// the one it makes, by its label, from the partition's first block and
/// ending inside it. Anything else there is not mounted and so not
/// written to - a partition of Muninn's type with somebody's volume in it
/// is left for whoever is asked to make it Muninn's.
fn mount_own() -> Option<Mount> {
    let blocks = crate::nvme::disk()?.own().map(|o| o.end - o.first)?;
    let look = || {
        let fs = with_disk(Disk::OWN, |b| Fat::mount_at(b, 0))??;
        (fs.label == OWN_LABEL && fs.end() <= blocks)
            .then(|| Mount { disk: Disk::OWN, label: fs.label.clone(), fs: Arc::new(fs) })
    };
    mount_kept(crate::stick::OWN, look)
}

/// A volume `stick.rs` keeps, looked at, and looked at again if its
/// journal had something of the last boot's to finish.
fn mount_kept(i: usize, look: impl Fn() -> Option<Mount>) -> Option<Mount> {
    let m = look()?;
    match runs_of(&m, crate::journal::NAME, crate::journal::SIZE) {
        Some((_, _, runs)) => if crate::stick::finish_the_last(i, runs) { look() } else { Some(m) },
        None => Some(m),
    }
}

/// The first stick's journal, from now on. Without one its files are safe as
/// well, and slower to change.
fn begin_journal() {
    let begun = fixed_file(crate::journal::NAME, crate::journal::SIZE)
        .is_some_and(|(stick, _, runs)| crate::stick::begin_journal(stick, runs));
    if !begun && MOUNTS.look().iter().any(|m| m.disk.carried()) {
        crate::serial_println!("  vfs: no journal on the stick; every change to its files is written at once");
    }
}

/// And the partition's own, on it.
fn begin_own_journal() {
    if !MOUNTS.look().iter().any(|m| m.disk == Disk::OWN) {
        return;
    }
    let begun = fixed_on(Disk::OWN, crate::journal::NAME, crate::journal::SIZE)
        .is_some_and(|(place, _, runs)| crate::stick::begin_journal(place, runs));
    if !begun {
        crate::serial_println!("  vfs: no journal on Muninn's partition; every change to its files is written at once");
    }
}

/// Muninn's partition has just been made a volume (`settle::make`): it is
/// mounted, after the whole internal disk if there is one and before
/// every stick, as `mount_all` would have. Whether it is there now.
pub fn mount_own_now() -> bool {
    if MOUNTS.look().iter().any(|m| m.disk == Disk::OWN) {
        return true;
    }
    let Some(m) = mount_own() else { return false };
    crate::imgcache::changed("");
    {
        let mut mounts = MOUNTS.alone();
        let at = mounts.iter().position(|m| m.disk != Disk::Internal).unwrap_or(mounts.len());
        mounts.insert(at, m);
    }
    begin_own_journal();
    true
}

/// Whether Muninn's partition is mounted.
pub fn own_mounted() -> bool {
    MOUNTS.look().iter().any(|m| m.disk == Disk::OWN)
}

/// Muninn's partition, if it is mounted: for `settle.rs`, which moves files
/// between two volumes by which they are and not by name.
pub fn own_disk() -> Option<Disk> {
    own_mounted().then_some(Disk::OWN)
}

/// The first stick that has a file of this name in its root.
pub fn carrier(name: &str) -> Option<Disk> {
    let mounts = MOUNTS.look();
    mounts.iter().filter(|m| m.disk.carried())
        .find(|m| with_disk(m.disk, |b| m.fs.walk(b, name)).flatten().is_some_and(|e| !e.directory))
        .map(|m| m.disk)
}

/// Something read from one volume, with the volumes held to look.
pub fn looked<T>(disk: Disk, f: impl FnOnce(&Fat, &mut dyn crate::fat::Blocks) -> T) -> Option<T> {
    let mounts = MOUNTS.look();
    let m = mounts.iter().find(|m| m.disk == disk)?;
    with_disk(m.disk, |b| f(&m.fs, b))
}

/// Something changed on one volume, with the volumes had alone for it;
/// and, once they are let go, whoever left a lot owed waits for the
/// writer (`stick::catch_up`).
pub fn altered<T>(disk: Disk, f: impl FnOnce(&Fat, &mut dyn crate::fat::Blocks) -> T) -> Option<T> {
    let done = {
        let mounts = MOUNTS.alone();
        let m = mounts.iter().find(|m| m.disk == disk)?;
        durable(m.disk, |b| f(&m.fs, b))
    };
    crate::stick::catch_up();
    done
}

/// Something done with the table of volumes held: for `crash`.
pub fn held<T>(f: impl FnOnce() -> T) -> T {
    let _held = MOUNTS.alone();
    f()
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
                found.push(Mount { disk: Disk::Internal, label: fs.label.clone(), fs: Arc::new(fs) });
            } else {
                crate::serial_println!("  internal disk: FAT volume [{}] is not ours - left unmounted", fs.label);
            }
        }
    }

    // Muninn's partition of a disk that is otherwise somebody else's,
    // before every stick: what is on both is read from here.
    found.extend(mount_own());

    let count = crate::thread::hold(&crate::usb::STACK).len().min(crate::stick::OWN);
    for i in 0..count {
        found.extend(mount_stick(i));
    }

    let n = found.len();
    *MOUNTS.alone() = found;
    begin_journal();
    begin_own_journal();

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
/// Mounts a USB disk that arrived after `mount_all` (see `usb::rescan`),
/// leaving every volume already mounted as it is. Returns how many.
pub fn mount_new_sticks() -> usize {
    let count = crate::thread::hold(&crate::usb::STACK).len().min(crate::stick::OWN);
    let mut n = 0;
    for i in 0..count {
        if MOUNTS.look().iter().any(|m| m.disk == Disk::Stick(i)) {
            continue;
        }
        if let Some(m) = mount_stick(i) {
            crate::serial_println!("  mounted {} - a usb disk that arrived after the scan", m.label);
            // What is on it comes before what is on others.
            crate::imgcache::changed("");
            MOUNTS.alone().push(m);
            n += 1;
        }
    }
    if n > 0 && !crate::stick::stick_has_journal() {
        begin_journal();
    }
    n
}

pub fn volumes() -> Vec<(String, bool)> {
    MOUNTS
        .look()
        .iter()
        .map(|m| (m.label.clone(), !m.disk.carried()))
        .collect()
}

/// The same, with what each is on in words.
pub fn volumes_said() -> Vec<(String, &'static str)> {
    MOUNTS.look().iter().map(|m| (m.label.clone(), match m.disk {
        Disk::Internal => "the internal disk",
        Disk::OWN => "Muninn's partition of the internal disk",
        Disk::Stick(_) => "a usb disk",
    })).collect()
}

/// Everything in the root of every volume.
pub fn list() -> Vec<(String, String, u32)> {
    let mounts = MOUNTS.look();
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

/// Reads a whole file by name, from whichever volume has it. None if no
/// volume does, if any of it could not be read, or if it is more than
/// `WHOLE_MAX` or than the heap has room for.
///
/// First match wins, and volumes are in mount order - the internal
/// disk before any stick. A real namespace would make this a question
/// of path rather than of luck; this one has no directories above the
/// root and two disks.
pub fn read(name: &str) -> Option<Vec<u8>> {
    let mounts = MOUNTS.look();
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
            if e.size as usize > WHOLE_MAX {
                return None;
            }
            return with_disk(m.disk, |b| m.fs.read_file(b, &e)).flatten();
        }
    }
    drop(mounts);
    read_windows_whole(name)
}

/// The most `read` will hold in memory. A whole-file read is for small
/// things - a config, a manifest, the card's firmware; programs and
/// libraries are read where they lie (`image::Source`), and a reservation
/// of hundreds of megabytes that succeeded would leave the rest of the
/// kernel without a heap.
const WHOLE_MAX: usize = 64 << 20;

/// A whole file from the Windows volume, up to `WHOLE_MAX`.
fn read_windows_whole(name: &str) -> Option<Vec<u8>> {
    let stream = with_windows(|fs, dev| {
        let f = fs.walk(dev, name).ok()?;
        fs.open(dev, f).ok()
    })
    .flatten()?;
    let (geometry, mut dev) = windows_reader()?;
    let size = usize::try_from(stream.size()).ok().filter(|&n| n <= WHOLE_MAX)?;
    let mut out = crate::heap::zeroed(size)?;
    let mut at = 0usize;
    while at < size {
        let n = crate::ntfs::read_at(&mut dev, geometry, &stream, at as u64, &mut out[at..]).ok()?;
        if n == 0 {
            return None;
        }
        at += n;
    }
    Some(out)
}

/// Makes a directory, on the first volume that will take it.
///
/// Removable first, the same order and for the same reason as `write`:
/// the stick is the disk that is ours and that can be carried to another
/// machine and read.
pub fn mkdir(path: &str) -> Option<String> {
    let done = mkdir_now(path);
    // With the volumes let go: see `stick::catch_up`.
    crate::stick::catch_up();
    done
}

fn mkdir_now(path: &str) -> Option<String> {
    // The Windows volume is read-only, and a change meant for it does
    // not go to the stick instead.
    if refused(path) {
        return None;
    }
    let mounts = MOUNTS.alone();
    // Where the directory it is made in is, and of those where things
    // are kept (`For`): a directory is somewhere to put what programs
    // make.
    for m in offered(&mounts, For::Keeping) {
        if durable(m.disk, |b| m.fs.mkdir(b, path)).flatten().is_some() {
            return Some(m.label.clone());
        }
    }
    None
}

/// Lists what is inside a directory, by path.
pub fn list_dir(path: &str) -> Option<(String, Vec<crate::fat::Entry>)> {
    let mounts = MOUNTS.look();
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
        created: e.attr.created,
        modified: e.attr.modified,
        accessed: e.attr.accessed,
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
    let mounts = MOUNTS.try_alone()?;
    let _changing = CHANGING.try_lock()?;
    if crate::usb::STACK.try_lock().is_none() {
        return None;
    }
    for m in offered(&mounts, For::Carrying) {
        if changed(m.disk, |b| m.fs.create(b, name, data)).flatten().is_some() {
            return Some(m.label.clone());
        }
    }
    None
}

pub fn write(name: &str, data: &[u8]) -> Option<String> {
    let done = write_now(name, data, For::Carrying);
    // With the volumes let go: see `stick::catch_up`.
    crate::stick::catch_up();
    done
}

/// Writes a whole file that a program made, or that is the system's own
/// to keep: on Muninn's partition first, where there is one. Otherwise as
/// `write`.
pub fn keep(name: &str, data: &[u8]) -> Option<String> {
    let done = write_now(name, data, For::Keeping);
    crate::stick::catch_up();
    done
}

fn write_now(name: &str, data: &[u8], what: For) -> Option<String> {
    // The Windows volume is read-only, and a change meant for it does
    // not go to the stick instead.
    if refused(name) {
        return None;
    }
    let mounts = MOUNTS.alone();
    // What is kept is read back by name, and a name is read from the
    // first volume that has it: a file of that name already there is the
    // one written over, wherever a new one would have gone. What is
    // carried goes to the stick whatever else has the name - it is for
    // reading on another machine, and only the stick gets there.
    let first = mounts.iter().filter(|_| what == For::Keeping)
        .find(|m| with_disk(m.disk, |b| m.fs.walk(b, name)).flatten().is_some_and(|e| !e.directory));
    if let Some(m) = first {
        return durable(m.disk, |b| m.fs.create(b, name, data)).flatten().map(|_| m.label.clone());
    }
    for m in offered(&mounts, what) {
        if durable(m.disk, |b| m.fs.create(b, name, data)).flatten().is_some() {
            return Some(m.label.clone());
        }
    }
    None
}

// ---- handles --------------------------------------------------------
//
// A handle is a number standing for an `Object`, and an object is one
// open of a `File`. A FAT file opened twice is one `File` with two
// objects: one size, one set of runs, one place in the block cache, so
// what one handle writes the other reads; and two sets of access and
// share bits, so the second open can be refused when the first said no
// to what it asks (ERROR_SHARING_VIOLATION).
//
// Writes go where they are aimed - at the handle's position, at an
// offset, or at the end - and touch only the clusters they land in
// (`fat::write_at`). They used to be appends by name: the file read
// whole, the bytes added, the whole file written back, and nothing could
// be written anywhere but the end.

/// The process asking, or zero for the kernel itself.
fn owner() -> u64 {
    crate::process::current().map_or(0, |p| p.id)
}

/// The number the first slot of the table is given. Not zero, so zero
/// is always "no file"; and not one or two either, which kernel32 and the
/// Linux personality both read as standard output and standard error -
/// a file given handle 1 was written to the console. (Handles started at
/// 1, which was harmless while no handle could be written.)
const FIRST_HANDLE: u64 = 3;

fn slot_of(h: u64) -> Option<usize> {
    h.checked_sub(FIRST_HANDLE).map(|i| i as usize)
}

fn new_handle(object: Arc<Object>, who: u64) -> u64 {
    let access = object.access;
    OPEN.lock().claim(who, Held { object, access })
}

/// The object behind one of `who`'s handles - taken out under the
/// table's lock, so a close racing on another thread cannot free it in
/// between; the reference keeps it whole for as long as the call uses it.
fn object(who: u64, h: u64) -> Option<Held> {
    OPEN.lock().get(who, h)
}

/// The `File` already open at a place, if any handle has it open. The
/// tables are the registry: a file nobody has open is in no list.
fn registered(open: &Tables, volume: usize, place: &crate::fat::Place) -> Option<Arc<File>> {
    open.objects().map(|o| &o.file).find(|f| {
        f.volume == volume && f.place.lock().as_ref().is_some_and(|p| p.same(place))
    }).cloned()
}

/// Whether two opens of one file may stand together: neither asks for
/// what the other did not share. Opens that ask for no data access at
/// all (attributes only) never conflict, as on Windows.
fn compatible(a_access: u32, a_share: u32, b_access: u32, b_share: u32) -> bool {
    let refused = |access: u32, share: u32| {
        (access & READ != 0 && share & SHARE_READ == 0)
            || (access & (WRITE | APPEND) != 0 && share & SHARE_WRITE == 0)
            || (access & DELETE != 0 && share & SHARE_DELETE == 0)
    };
    !refused(a_access, b_share) && !refused(b_access, a_share)
}

/// A FAT file or directory found by name: which volume, its record, where
/// that is, and for a file the runs its chain makes.
struct Found {
    volume: usize,
    entry: crate::fat::Entry,
    place: Option<crate::fat::Place>,
    body: crate::fat::Body,
}

fn find_fat(name: &str) -> Option<Found> {
    let mounts = MOUNTS.look();
    for (i, m) in mounts.iter().enumerate() {
        let Some(entry) = with_disk(m.disk, |b| m.fs.walk(b, name)).flatten() else { continue };
        if entry.directory {
            let place = with_disk(m.disk, |b| m.fs.locate(b, name)).flatten().map(|(p, _)| p);
            return Some(Found { volume: i, entry, place, body: Default::default() });
        }
        let (place, body) = with_disk(m.disk, |b| {
            let place = m.fs.locate(b, name).map(|(p, _)| p);
            (place, crate::fat::Body::of(&m.fs, b, &entry))
        })?;
        return Some(Found { volume: i, entry, place, body });
    }
    None
}

/// The `File` for something `find_fat` found: the one already open
/// there, or a new one. Called with the handle table held, so that two
/// opens of one file at the same moment cannot make two.
fn file_for(open: &Tables, found: Found, name: &str) -> Arc<File> {
    if let Some(place) = &found.place {
        if let Some(f) = registered(open, found.volume, place) {
            return f;
        }
    }
    let backing = if found.entry.directory {
        Backing::Nothing
    } else {
        Backing::Fat { first: found.body.first, runs: found.body.runs, stamp: FAT_GEN.load(Ordering::Acquire) }
    };
    Arc::new(File {
        volume: found.volume,
        name: Mutex::new(String::from(name)),
        place: Mutex::new(found.place),
        inner: crate::lock::Shared::new(FileInner { size: found.body.size, backing }),
        delete_pending: AtomicBool::new(false),
        seen: AtomicU64::new(FAT_GEN.load(Ordering::Acquire)),
    })
}

/// Which of Windows' two "not there" errors a missing path gets: the
/// file, if its directory is there, and the path if not.
fn missing(path: &str) -> Error {
    let parent = parent_of(path);
    if is_root(parent) || matches!(stat(parent), Some(true)) {
        Error::NotFound
    } else {
        Error::PathNotFound
    }
}

/// Opens a file for reading, the kernel's own way: no share modes, no
/// creating. Returns a number to refer to it by.
///
/// Numbers start at 1 so that zero is always "no file", which saves
/// every caller from inventing its own sentinel.
///
/// Muninn's own volumes first, in mount order, then the Windows volume:
/// the same order every other lookup here uses, so that a name opens the
/// file `stat` described.
///
/// The handle belongs to the kernel, not to whatever process happens to
/// be running: the loader opens a program's image while its parent runs,
/// and closing it when the parent ended would pull the file out from
/// under the child - and leave the loader closing a number since given
/// to somebody else.
pub fn open(name: &str) -> Option<u64> {
    open_inner(name, READ, SHARE_ALL, OPEN_EXISTING, 0, true, KERNEL).ok().map(|(h, _)| h)
}

/// `open`, for a process's own `SYS_OPEN`: the handle is the process's,
/// and goes when it does.
pub fn open_for_process(name: &str) -> Option<u64> {
    open_inner(name, READ, SHARE_ALL, OPEN_EXISTING, 0, true, owner()).ok().map(|(h, _)| h)
}

/// Opens a file the way `CreateFile` does: with the access asked for,
/// the sharing allowed to others, a disposition saying whether to make
/// it, empty it or insist it exists, and flags. Returns the handle and
/// whether the file was already there.
pub fn open_ex(name: &str, access: u32, share: u32, disposition: u32, flags: u32) -> Result<(u64, bool), Error> {
    if !(CREATE_NEW..=TRUNCATE_EXISTING).contains(&disposition) {
        return Err(Error::Invalid);
    }
    open_inner(name, access, share, disposition, flags, false, owner())
}

fn open_inner(name: &str, access: u32, share: u32, disposition: u32, flags: u32,
              internal: bool, owner: u64) -> Result<(u64, bool), Error> {
    let writes = access & (WRITE | APPEND) != 0;
    let empties = matches!(disposition, CREATE_ALWAYS | TRUNCATE_EXISTING);
    if let Some(found) = find_fat(name) {
        if disposition == CREATE_NEW {
            return Err(Error::Exists);
        }
        if writes || empties || access & DELETE != 0 {
            crate::imgcache::changed(name);
        }
        // A directory is opened to write to by whoever means to put
        // something in it - the same two bits are FILE_ADD_FILE and
        // FILE_ADD_SUBDIRECTORY there - and that is how a program finds
        // out whether it may: a browser asks it of the folder downloads
        // go to, was refused, and kept nothing it fetched. It may, when
        // it asked for the directory's own handle (`AS_DIRECTORY`) and
        // the directory can be changed; what it gets holds no bytes, so
        // nothing written to the handle itself goes anywhere. Asked as a
        // file is asked, a directory is refused as Windows refuses it;
        // and emptying one is nothing that can be asked either way.
        if found.entry.directory && (empties || (writes && flags & AS_DIRECTORY == 0)) {
            return Err(Error::Denied);
        }
        if found.entry.directory && writes && protected(name) {
            return Err(Error::WriteProtect);
        }
        let obj = {
            let mut open = OPEN.lock();
            let file = file_for(&open, found, name);
            if file.delete_pending.load(Ordering::Acquire) {
                return Err(Error::Denied);
            }
            if !internal {
                let clash = open.objects().any(|o| {
                    Arc::ptr_eq(&o.file, &file) && !o.internal
                        && !compatible(access, share, o.access, o.share)
                });
                if clash {
                    return Err(Error::Sharing);
                }
            }
            let obj = Arc::new(Object { file, at: AtomicU64::new(0), access, share,
                                        flags: AtomicU32::new(flags), internal });
            // Claimed while the table is held, so the next open's check
            // sees this one.
            (open.claim(owner, Held { object: obj.clone(), access }), obj)
        };
        let (h, obj) = obj;
        if empties {
            let emptied = {
                let mut inner = obj.file.inner.alone();
                refresh(&obj.file, &mut inner).ok_or(Error::NotFound)
                    .and_then(|_| change_length(&obj.file, &mut inner, 0))
            };
            if let Err(e) = emptied {
                close_in(owner, h);
                return Err(e);
            }
        }
        return Ok((h, true));
    }
    // The Windows volume's, read and nothing else.
    if let Some((_, _)) = windows_stat(name) {
        if disposition == CREATE_NEW {
            return Err(Error::Exists);
        }
        if writes || empties || access & DELETE != 0 {
            return Err(Error::WriteProtect);
        }
        let file = open_windows(name).ok_or(Error::Denied)?;
        let obj = Arc::new(Object { file: Arc::new(file), at: AtomicU64::new(0), access, share,
                                    flags: AtomicU32::new(flags), internal });
        return Ok((new_handle(obj, owner), true));
    }
    // Nowhere: made, if that was asked for, on the first of Muninn's
    // volumes that will take it (`write`'s order), and then opened.
    if matches!(disposition, OPEN_EXISTING | TRUNCATE_EXISTING) {
        return Err(missing(name));
    }
    if refused(name) {
        return Err(Error::WriteProtect);
    }
    if missing(name) == Error::PathNotFound {
        return Err(Error::PathNotFound);
    }
    if keep(name, &[]).is_none() {
        // The name was checked and its directory is there: a name FAT
        // reserves, or a full disk.
        return Err(Error::Denied);
    }
    match open_inner(name, access, share, OPEN_EXISTING, flags, internal, owner) {
        Ok((h, _)) => Ok((h, false)),
        Err(e) => Err(e),
    }
}

fn open_windows(name: &str) -> Option<File> {
    let made = |size: u64, backing: Backing| File {
        volume: WINDOWS_VOLUME,
        name: Mutex::new(String::from(name)),
        place: Mutex::new(None),
        inner: crate::lock::Shared::new(FileInner { size, backing }),
        delete_pending: AtomicBool::new(false),
        seen: AtomicU64::new(0),
    };
    with_windows(|fs, dev| {
        let f = fs.walk(dev, name).ok()?;
        let a = fs.stat(dev, f).ok()?;
        if a.directory {
            return Some(made(0, Backing::Nothing));
        }
        match fs.open(dev, f) {
            Ok(stream) => Some(made(stream.size(), Backing::Ntfs { file: f, stream })),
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

/// Another number for the open one of `from`'s names, for `to`: the same
/// position, and what it allows or, asked for with less, that. None if
/// there is no such handle, or it was asked for with more.
pub fn duplicate(h: u64, from: u64, to: u64, access: Option<u32>) -> Result<u64, Error> {
    let mut open = OPEN.lock();
    let mut held = open.get(from, h).ok_or(Error::BadHandle)?;
    if let Some(access) = access {
        if access & !held.access & !held.object.access != 0 {
            return Err(Error::Denied);
        }
        held.access = access;
    }
    Ok(open.claim(to, held))
}

/// Which open file a handle is on: the same number for a duplicate of it,
/// and for no other.
pub fn which(h: u64, who: u64) -> Option<u64> {
    object(who, h).map(|held| Arc::as_ptr(&held.object) as u64)
}

/// A second, private open of the file behind a handle, with the same
/// access but a position of its own that nothing moves, outside the
/// share modes: for a file mapping, which reads and writes its file at
/// offsets after the program may have closed every handle it had.
pub fn reopen(h: u64) -> Option<u64> {
    let obj = object(owner(), h)?;
    let own = Arc::new(Object { file: obj.file.clone(), at: AtomicU64::new(0), access: obj.access,
                                share: SHARE_ALL, flags: AtomicU32::new(OVERLAPPED), internal: true });
    Some(new_handle(own, owner()))
}

/// Copies the next `into.len()` bytes out of an open file. Returns how
/// many there were, which is zero at the end.
///
/// The position is read, the bytes are read with no table lock held -
/// a read can sleep on the disk - and the position is moved after.
pub fn read_handle(h: u64, into: &mut [u8]) -> Option<usize> {
    read_in(KERNEL, h, None, into).ok()
}

/// Reads at the handle's position (`None`) or at an offset. A read at an
/// offset moves the position past what it read unless the handle was
/// opened for overlapped I/O - which is what Windows does with an
/// OVERLAPPED on each kind of handle.
pub fn read_ex(h: u64, offset: Option<u64>, into: &mut [u8]) -> Result<usize, Error> {
    read_in(owner(), h, offset, into)
}

fn read_in(who: u64, h: u64, offset: Option<u64>, into: &mut [u8]) -> Result<usize, Error> {
    let obj = object(who, h).ok_or(Error::BadHandle)?;
    if obj.access & READ == 0 {
        return Err(Error::Denied);
    }
    let at = offset.unwrap_or_else(|| obj.at.load(Ordering::Acquire));
    let n = read_file_at(&obj.file, at, into).ok_or(Error::Device)?;
    if offset.is_none() || obj.flags.load(Ordering::Relaxed) & OVERLAPPED == 0 {
        obj.at.store(at + n as u64, Ordering::Release);
    }
    Ok(n)
}

/// Reads at a stated offset without moving the handle's position.
#[allow(dead_code)]
pub fn read_at(h: u64, offset: u64, into: &mut [u8]) -> Option<usize> {
    let obj = object(KERNEL, h)?;
    read_file_at(&obj.file, offset, into)
}

/// Where a write goes.
#[derive(Clone, Copy)]
pub enum Where {
    /// The handle's position, which moves past what was written.
    Position,
    /// The end of the file, whatever it is when the write happens.
    End,
    /// A stated offset.
    At(u64),
}

/// Writes through a handle. Returns how many bytes were written, which
/// is all of them or an error: a short write on a disk file would mean a
/// full disk, and that is said as ERROR_DISK_FULL.
pub fn write_ex(h: u64, at: Where, data: &[u8]) -> Result<usize, Error> {
    let done = write_ex_now(h, at, data);
    // With the volumes let go: see `stick::catch_up`.
    crate::stick::catch_up();
    done
}

fn write_ex_now(h: u64, at: Where, data: &[u8]) -> Result<usize, Error> {
    let obj = object(owner(), h).ok_or(Error::BadHandle)?;
    if obj.access & (WRITE | APPEND) == 0 {
        return Err(Error::Denied);
    }
    if obj.file.volume == WINDOWS_VOLUME {
        return Err(Error::WriteProtect);
    }
    // A handle that may only append writes at the end whatever it is
    // aimed at, as on Windows.
    let at = if obj.access & WRITE == 0 { Where::End } else { at };
    let flags = obj.flags.load(Ordering::Relaxed);
    let mut inner = obj.file.inner.alone();
    refresh(&obj.file, &mut inner).ok_or(Error::NotFound)?;
    let offset = match at {
        Where::Position => obj.at.load(Ordering::Acquire),
        Where::End => inner.size,
        Where::At(o) => o,
    };
    write_file_at(&obj.file, &mut inner, offset, data)?;
    drop(inner);
    let moves = matches!(at, Where::Position) || flags & OVERLAPPED == 0;
    if moves {
        obj.at.store(offset + data.len() as u64, Ordering::Release);
    }
    if flags & WRITE_THROUGH != 0 {
        flush_file(&obj.file)?;
    }
    Ok(data.len())
}

/// Makes the file behind a handle `len` bytes long - `SetEndOfFile`.
/// The position is left where it was, past the end or not.
pub fn set_len(h: u64, len: u64) -> Result<(), Error> {
    let done = set_len_now(h, len);
    // With the volumes let go: see `stick::catch_up`.
    crate::stick::catch_up();
    done
}

fn set_len_now(h: u64, len: u64) -> Result<(), Error> {
    let obj = object(owner(), h).ok_or(Error::BadHandle)?;
    if obj.access & WRITE == 0 {
        return Err(Error::Denied);
    }
    if obj.file.volume == WINDOWS_VOLUME {
        return Err(Error::WriteProtect);
    }
    let mut inner = obj.file.inner.alone();
    refresh(&obj.file, &mut inner).ok_or(Error::NotFound)?;
    change_length(&obj.file, &mut inner, len)
}

/// Puts everything written through a handle on the medium before it
/// returns - `FlushFileBuffers`: what is held back in memory here, and then
/// the device's own cache.
pub fn flush(h: u64) -> Result<(), Error> {
    let obj = object(owner(), h).ok_or(Error::BadHandle)?;
    if obj.access & (WRITE | APPEND) == 0 {
        return Err(Error::Denied);
    }
    flush_file(&obj.file)
}

/// The file's own bytes, its length and where it is, on the medium. On a
/// stick that is the file's own pages and what says where files are, and
/// not what other files are owed (`stick::sync_file`).
fn flush_file(file: &File) -> Result<(), Error> {
    if file.volume == WINDOWS_VOLUME {
        return Ok(());
    }
    // Not with the volumes held, as in `flush_volume`.
    let (disk, fs) = MOUNTS.look().get(file.volume).map(|m| (m.disk, m.fs.clone())).ok_or(Error::Device)?;
    let Disk::Stick(stick) = disk else { return flush_volume(file.volume) };
    // Where its bytes are now. A directory has none here: everything.
    let runs: Option<Vec<(u64, u64)>> = match &current(file).ok_or(Error::NotFound)?.backing {
        Backing::Fat { runs, .. } => {
            let per = fs.sectors_per_cluster as u64;
            Some(runs.iter().map(|&(first, count)| (fs.cluster_lba(first), count as u64 * per)).collect())
        }
        _ => None,
    };
    let done = match &runs {
        Some(runs) => crate::stick::sync_file(stick, runs),
        None => crate::stick::sync(stick),
    };
    if done {
        Ok(())
    } else {
        crate::serial_println!("  vfs: the device refused a cache flush - the write may not survive a power cut");
        Err(Error::Device)
    }
}

fn flush_volume(volume: usize) -> Result<(), Error> {
    if volume == WINDOWS_VOLUME {
        return Ok(());
    }
    // Not with the volumes held: on a slow stick this is seconds, and
    // everybody else goes on in memory meanwhile.
    let disk = MOUNTS.look().get(volume).ok_or(Error::Device)?.disk;
    match sync_disk(disk) {
        Some(true) => Ok(()),
        _ => {
            crate::serial_println!("  vfs: the device refused a cache flush - the write may not survive a power cut");
            Err(Error::Device)
        }
    }
}

/// Marks an open to delete its file when it closes, or unmarks it -
/// `FileDispositionInfo`. Only an open that asked for DELETE may.
pub fn set_delete_on_close(h: u64, on: bool) -> Result<(), Error> {
    let obj = object(owner(), h).ok_or(Error::BadHandle)?;
    if obj.access & DELETE == 0 {
        return Err(Error::Denied);
    }
    if obj.file.volume == WINDOWS_VOLUME {
        return Err(Error::WriteProtect);
    }
    if on {
        obj.flags.fetch_or(DELETE_ON_CLOSE, Ordering::AcqRel);
    } else {
        obj.flags.fetch_and(!DELETE_ON_CLOSE, Ordering::AcqRel);
    }
    Ok(())
}

/// Says when the file or directory a handle has open was made, last
/// looked at and last written (`SetFileTime`): each as Windows counts
/// time, and a zero leaves that one as it is.
pub fn set_times(h: u64, created: u64, accessed: u64, written: u64) -> Result<(), Error> {
    let done = set_times_now(h, created, accessed, written);
    crate::stick::catch_up();
    done
}

fn set_times_now(h: u64, created: u64, accessed: u64, written: u64) -> Result<(), Error> {
    let obj = object(owner(), h).ok_or(Error::BadHandle)?;
    if obj.file.volume == WINDOWS_VOLUME {
        return Err(Error::WriteProtect);
    }
    // Nobody else changes the file meanwhile.
    let _inner = obj.file.inner.alone();
    let mut place = obj.file.place.lock().ok_or(Error::Denied)?;
    let mounts = MOUNTS.alone();
    let m = mounts.get(obj.file.volume).ok_or(Error::Device)?;
    let done = {
        let _changing = crate::thread::hold(&CHANGING);
        with_disk(m.disk, |b| m.fs.set_times(b, &mut place, created, accessed, written)).unwrap_or(false)
    };
    drop(mounts);
    *obj.file.place.lock() = Some(place);
    if done { Ok(()) } else { Err(Error::Device) }
}

/// Writes `data` at `offset` into a FAT file, `inner` already current.
fn write_file_at(file: &File, inner: &mut FileInner, offset: u64, data: &[u8]) -> Result<(), Error> {
    if data.is_empty() {
        return Ok(());
    }
    if offset.saturating_add(data.len() as u64) > crate::fat::MOST_BYTES {
        return Err(Error::TooLarge);
    }
    let old_size = inner.size;
    let grows = (offset + data.len() as u64).saturating_sub(old_size);
    in_place(file, inner, grows, |fs, b, place, body| fs.write_at(b, place, body, offset, data))?;
    // The blocks the bytes fell in, and the zeroes before them if the
    // write began past the old end.
    let from = offset.min(old_size) / BLOCK as u64;
    let to = (offset + data.len() as u64).div_ceil(BLOCK as u64);
    forget_blocks(file, inner, from, to);
    Ok(())
}

/// Makes a FAT file `len` bytes long, `inner` already current.
fn change_length(file: &File, inner: &mut FileInner, len: u64) -> Result<(), Error> {
    if matches!(inner.backing, Backing::Nothing) {
        return Err(Error::Denied);
    }
    if len > crate::fat::MOST_BYTES {
        return Err(Error::TooLarge);
    }
    let old_size = inner.size;
    if len == old_size {
        return Ok(());
    }
    in_place(file, inner, len.saturating_sub(old_size), |fs, b, place, body| fs.set_len(b, place, body, len))?;
    forget_blocks(file, inner, len.min(old_size) / BLOCK as u64, u64::MAX);
    Ok(())
}

/// Drops cached blocks of a file that a change made stale.
fn forget_blocks(file: &File, inner: &FileInner, from: u64, to: u64) {
    if let Backing::Fat { first, .. } = &inner.backing {
        CACHE.lock().forget(file.volume, *first as u64, from, to);
    }
}

/// Runs a change on a FAT file in place, with the volume held, and keeps
/// `inner` and the file's place in step with what it did. If the first
/// cluster changed - a file emptied, or an empty one written - every
/// block cached under the old one is dropped, because the cache knows a
/// file by its first cluster and that one may soon be somebody else's.
fn in_place(file: &File, inner: &mut FileInner, grows: u64,
            change: impl FnOnce(&Fat, &mut dyn crate::fat::Blocks, &mut crate::fat::Place,
                                &mut crate::fat::Body) -> bool) -> Result<(), Error> {
    let Backing::Fat { first, runs, stamp } = &mut inner.backing else { return Err(Error::Denied) };
    let mut place = file.place.lock().ok_or(Error::Denied)?;
    let mut body = crate::fat::Body { first: *first, size: inner.size, runs: core::mem::take(runs) };
    let old_first = body.first;
    let mounts = MOUNTS.alone();
    let m = mounts.get(file.volume).ok_or(Error::Device)?;
    let done = {
        let _changing = crate::thread::hold(&CHANGING);
        say_when();
        with_disk(m.disk, |b| change(&m.fs, b, &mut place, &mut body)).unwrap_or(false)
    };
    // Refused for want of room, as far as the free count can say: what
    // the change needed is more than the volume had.
    let full = !done && grows > 0 && m.fs.free_clusters().is_some_and(|free| {
        (free as u64 + 1) * (m.fs.cluster_bytes() as u64) <= grows
    });
    drop(mounts);
    if old_first != body.first && old_first >= 2 {
        CACHE.lock().forget(file.volume, old_first as u64, 0, u64::MAX);
    }
    *first = body.first;
    *runs = body.runs;
    let _ = stamp; // unchanged: a change through a handle moves nothing else
    inner.size = body.size;
    *file.place.lock() = Some(place);
    if done {
        Ok(())
    } else if full {
        Err(Error::Full)
    } else {
        Err(Error::Device)
    }
}

/// The bytes of a file from `offset`, through the block cache.
///
/// Read without the volumes: where its bytes are was made with them
/// (`refresh`), and a stick takes milliseconds for what is not in memory,
/// which everybody looking up a name then waited for. Nothing changes this
/// file's bytes meanwhile but through its own lock, held here, or by name -
/// and that moves `FAT_GEN`, so what was read across such a change is read
/// again.
fn read_file_at(file: &File, offset: u64, into: &mut [u8]) -> Option<usize> {
    for _ in 0..16 {
        let inner = current(file)?;
        let got = read_as_it_is(file, &inner, offset, into);
        let Backing::Fat { stamp, .. } = &inner.backing else { return got };
        if file.seen.load(Ordering::Acquire) == FAT_GEN.load(Ordering::Acquire) {
            return got;
        }
        // Something was changed by name meanwhile. Nearly always something
        // else: read again only if this file's runs were made again.
        let made = *stamp;
        drop(inner);
        let inner = current(file)?;
        if matches!(&inner.backing, Backing::Fat { stamp, .. } if *stamp == made) {
            return got;
        }
    }
    None
}

/// A file's size and where its bytes are, to look at, as they are now.
///
/// Something changed by name since the file was last looked for is nearly
/// always another file, and to see that looking is enough. Every read
/// after such a change used to have the file alone, look it up and walk
/// its whole chain again - eighty-eight thousand clusters for a browser's
/// library - with everybody else who read the file waiting, behind the
/// one of them that was reading from the stick (2026-12-31).
fn current(file: &File) -> Option<crate::lock::Looking<'_, FileInner>> {
    loop {
        let inner = file.inner.look();
        let Backing::Fat { first, .. } = &inner.backing else { return Some(inner) };
        let now = FAT_GEN.load(Ordering::Acquire);
        if file.seen.load(Ordering::Acquire) == now {
            return Some(inner);
        }
        if found_again(file).is_some_and(|(place, e)| unmoved(file, &place, &e, *first, inner.size)) {
            file.seen.store(now, Ordering::Release);
            return Some(inner);
        }
        drop(inner);
        refresh(file, &mut file.inner.alone())?;
    }
}

/// The record a file's name finds now, and where it is. None if there is
/// no such file any more.
fn found_again(file: &File) -> Option<(crate::fat::Place, crate::fat::Entry)> {
    let name = file.name.lock().clone();
    let mounts = MOUNTS.look();
    let m = mounts.get(file.volume)?;
    with_disk(m.disk, |b| m.fs.locate(b, &name))?.filter(|(_, e)| !e.directory)
}

/// Whether that record is the one the file was opened by, and still says
/// what is known of the file: its first cluster and its size. A file
/// written whole by name has another first cluster - the old one's were
/// still its own while the new ones were found - and nothing else changes
/// a file's chain but the file's own handles, which keep what is known up
/// to date themselves.
fn unmoved(file: &File, place: &crate::fat::Place, e: &crate::fat::Entry, first: u32, size: u64) -> bool {
    e.cluster == first && e.size as u64 == size && file.place.lock().is_some_and(|was| was.same(place))
}

fn read_as_it_is(file: &File, inner: &FileInner, offset: u64, into: &mut [u8]) -> Option<usize> {
    if offset >= inner.size || into.is_empty() {
        return Some(0);
    }
    let n = ((inner.size - offset) as usize).min(into.len());
    let (key, stamp) = match &inner.backing {
        Backing::Nothing => return Some(0),
        Backing::Fat { first, stamp, .. } => (*first as u64, *stamp),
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
            if !fill(file.volume, &inner.backing, at, &mut into[done..done + whole]) {
                return if done > 0 { Some(done) } else { None };
            }
            done += whole;
            continue;
        }
        let take = (BLOCK - skip).min(n - done);
        let out = &mut into[done..done + take];
        if !CACHE.lock().copy(file.volume, key, index, stamp, skip, out) {
            // Not cached: read the whole block - or what of it the file
            // has - and keep it.
            let start = index * BLOCK as u64;
            let len = ((inner.size - start) as usize).min(BLOCK);
            let mut block = alloc::vec![0u8; len];
            if !fill(file.volume, &inner.backing, start, &mut block) {
                return if done > 0 { Some(done) } else { None };
            }
            out.copy_from_slice(&block[skip..skip + take]);
            CACHE.lock().put(file.volume, key, index, stamp, block);
        }
        done += take;
    }
    Some(n)
}

/// A FAT file's runs made again if a FAT volume has been changed by name
/// since they were made - it may have been rewritten elsewhere on its
/// volume, or removed. None if it no longer exists.
fn refresh(file: &File, inner: &mut FileInner) -> Option<()> {
    let Backing::Fat { first, .. } = &inner.backing else { return Some(()) };
    let now = FAT_GEN.load(Ordering::Acquire);
    if file.seen.load(Ordering::Acquire) == now {
        return Some(());
    }
    let (place, e) = found_again(file)?;
    if !unmoved(file, &place, &e, *first, inner.size) {
        let mounts = MOUNTS.look();
        let m = mounts.get(file.volume)?;
        let body = with_disk(m.disk, |b| crate::fat::Body::of(&m.fs, b, &e))?;
        inner.size = body.size;
        inner.backing = Backing::Fat { first: body.first, runs: body.runs, stamp: now };
        *file.place.lock() = Some(place);
    }
    file.seen.store(now, Ordering::Release);
    Some(())
}

/// Reads one cache block's worth of a file from its volume.
fn fill(volume: usize, backing: &Backing, start: u64, into: &mut [u8]) -> bool {
    match backing {
        Backing::Nothing => true,
        Backing::Fat { runs, .. } => {
            let Some((disk, fs)) = MOUNTS.look().get(volume).map(|m| (m.disk, m.fs.clone())) else { return false };
            with_disk(disk, |b| fs.read_extents(b, runs, start, into)).unwrap_or(false)
        }
        Backing::Ntfs { stream, .. } => windows_reader().is_some_and(|(geometry, mut dev)| {
            matches!(crate::ntfs::read_at(&mut dev, geometry, stream, start, into), Ok(n) if n == into.len())
        }),
    }
}

/// Moves the position. `from` is 0 for the start of the file, 1 for the
/// current position and 2 for the end, which is what every caller of
/// this has meant by those numbers since the 1970s.
///
/// Returns the new position. A seek past the end is allowed and reads
/// nothing - a write there fills the gap with zeroes - which is what a
/// file system is supposed to do; a seek before the start is refused.
pub fn seek(h: u64, offset: i64, from: u32) -> Option<u64> {
    seek_in(KERNEL, h, offset, from).ok()
}

/// `seek` with the reason when it is refused: ERROR_NEGATIVE_SEEK for a
/// position before the start, which a C runtime opening a file checks
/// for by name.
pub fn seek_ex(h: u64, offset: i64, from: u32) -> Result<u64, Error> {
    seek_in(owner(), h, offset, from)
}

fn seek_in(who: u64, h: u64, offset: i64, from: u32) -> Result<u64, Error> {
    let obj = object(who, h).ok_or(Error::BadHandle)?;
    let base = match from {
        0 => 0i128,
        1 => obj.at.load(Ordering::Acquire) as i128,
        2 => size_in(who, h).ok_or(Error::BadHandle)? as i128,
        _ => return Err(Error::Invalid),
    };
    let want = base + offset as i128;
    if want < 0 {
        return Err(Error::NegativeSeek);
    }
    if want > i64::MAX as i128 {
        return Err(Error::Invalid);
    }
    obj.at.store(want as u64, Ordering::Release);
    Ok(want as u64)
}

/// How long an open file is. For a FAT file, what it is now, not when it
/// was opened - the same file can grow under a handle.
pub fn size(h: u64) -> Option<u64> {
    size_in(KERNEL, h)
}

/// `size`, for a process's own `SYS_SIZE`.
pub fn size_ex(h: u64) -> Option<u64> {
    size_in(owner(), h)
}

fn size_in(who: u64, h: u64) -> Option<u64> {
    let obj = object(who, h)?;
    let size = current(&obj.file)?.size;
    Some(size)
}

/// What a handle is: its access bits, its flags, and whether it is on a
/// volume that cannot be written.
pub fn handle_info(h: u64) -> Option<(u32, u32, bool)> {
    info_in(h, owner())
}

pub fn info_in(h: u64, who: u64) -> Option<(u32, u32, bool)> {
    let obj = object(who, h)?;
    Some((obj.access, obj.flags.load(Ordering::Relaxed), obj.file.volume == WINDOWS_VOLUME))
}

/// Gives one of the kernel's own handle numbers back.
pub fn close(handle: u64) -> bool {
    close_in(KERNEL, handle)
}

/// `close`, for a process's own `SYS_CLOSE`: one of its own handles.
pub fn close_by(handle: u64) -> bool {
    close_in(owner(), handle)
}

/// Gives a handle number back. When it was the last number for its open,
/// in any table, the open ends - and a file deleted while open, or opened
/// to be deleted on close, goes when the last open of it does.
pub fn close_in(who: u64, handle: u64) -> bool {
    let doomed = {
        let mut open = OPEN.lock();
        let Some(obj) = open.take(who, handle) else { return false };
        if open.objects().any(|o| Arc::ptr_eq(o, &obj.object)) {
            None
        } else {
            if obj.flags.load(Ordering::Acquire) & DELETE_ON_CLOSE != 0 {
                obj.file.delete_pending.store(true, Ordering::Release);
            }
            let last = !open.objects().any(|o| Arc::ptr_eq(&o.file, &obj.file));
            (last && obj.file.delete_pending.load(Ordering::Acquire)).then(|| obj.file.clone())
        }
    };
    if let Some(file) = doomed {
        let name = file.name.lock().clone();
        let mounts = MOUNTS.alone();
        if let Some(m) = mounts.get(file.volume) {
            if durable(m.disk, |b| m.fs.remove(b, &name)) != Some(true) {
                crate::serial_println!("  vfs: {} was deleted while open and could not be removed at its last close", name);
            }
        }
        drop(mounts);
        crate::stick::catch_up();
    }
    true
}

/// Closes every handle a process still holds - it has ended, and a
/// program that exits without closing is the normal case. Without this a
/// file it held open for writing, sharing nothing, could never be opened
/// again until the machine restarted.
pub fn close_all(owner: u64) {
    if owner == KERNEL {
        return;
    }
    let held: Vec<u64> = OPEN.lock().0.get(&owner).map(|t| {
        t.iter().enumerate().filter(|(_, s)| s.is_some()).map(|(i, _)| i as u64 + FIRST_HANDLE).collect()
    }).unwrap_or_default();
    for h in held {
        close_in(owner, h);
    }
}

/// A child holds an open its parent does, at the same number.
pub fn inherit(h: u64, parent: u64, child: u64) -> bool {
    let mut open = OPEN.lock();
    match open.get(parent, h) {
        Some(held) => open.claim_at(child, h, held),
        None => false,
    }
}

/// For the places that want to say which volume a handle came from.
pub fn describe(h: u64) -> Option<(String, String)> {
    let obj = object(KERNEL, h)?;
    let name = obj.file.name.lock().clone();
    if obj.file.volume == WINDOWS_VOLUME {
        let label = windows_info().map(|(i, _)| i.label).unwrap_or_default();
        return Some((label, name));
    }
    let mounts = MOUNTS.look();
    let label = mounts.get(obj.file.volume)?.label.clone();
    Some((label, name))
}

/// The open `File` for a path, if any handle has it open, and what the
/// opens of it allow.
fn opened(found: &Found) -> Option<Arc<File>> {
    let place = found.place.as_ref()?;
    registered(&OPEN.lock(), found.volume, place)
}

/// Whether every open of a file that counts shares delete - which is
/// what deleting or renaming it while it is open needs.
fn all_share_delete(file: &Arc<File>) -> bool {
    OPEN.lock().objects()
        .filter(|o| Arc::ptr_eq(&o.file, file) && !o.internal)
        .all(|o| o.share & SHARE_DELETE != 0)
}

/// Whether anything but the kernel's own reads has a file open.
fn held_open(file: &Arc<File>) -> bool {
    OPEN.lock().objects().any(|o| Arc::ptr_eq(&o.file, file) && !o.internal)
}

/// Deletes a file or an empty directory, on whichever volume has it.
pub fn remove(path: &str) -> Option<String> {
    remove_ex(path).ok()
}

/// `remove`, with the reason when it is refused.
///
/// A file somebody has open is deleted as Windows deletes it: refused
/// with ERROR_SHARING_VIOLATION if any open of it did not share delete,
/// and otherwise marked, so it goes when the last handle closes - until
/// then it is still there and can no longer be opened.
pub fn remove_ex(path: &str) -> Result<String, Error> {
    let done = remove_ex_now(path);
    // With the volumes let go: see `stick::catch_up`.
    crate::stick::catch_up();
    done
}

fn remove_ex_now(path: &str) -> Result<String, Error> {
    // The Windows volume is read-only, and a change meant for it does
    // not go to the stick instead.
    if refused(path) {
        return Err(Error::WriteProtect);
    }
    if let Some(found) = find_fat(path) {
        if let Some(file) = opened(&found) {
            if held_open(&file) {
                if !all_share_delete(&file) {
                    return Err(Error::Sharing);
                }
                // The filesystem says this of one nobody has open.
                if found.entry.directory && entry(path, 0).is_some() {
                    return Err(Error::Denied);
                }
                file.delete_pending.store(true, Ordering::Release);
                let mounts = MOUNTS.look();
                return Ok(mounts.get(found.volume).map(|m| m.label.clone()).unwrap_or_default());
            }
        }
    }
    let mounts = MOUNTS.alone();
    for m in mounts.iter() {
        if durable(m.disk, |b| m.fs.remove(b, path)).unwrap_or(false) {
            return Ok(m.label.clone());
        }
    }
    Err(Error::Denied)
}

/// Renames within a directory.
pub fn rename(from: &str, to: &str) -> Option<String> {
    rename_ex(from, to, false).ok()
}

/// `rename`, with the reason when refused, and optionally over a file
/// that is already there.
///
/// A file somebody has open can be renamed when every open of it shares
/// delete, as on Windows, and its handles follow it to the new name. A
/// file in the way can be replaced only when nothing has it open -
/// ERROR_ACCESS_DENIED otherwise, which is what NTFS answers too - and
/// is removed and the rename made with the volume held throughout, so
/// nothing sees the moment between.
pub fn rename_ex(from: &str, to: &str, replace: bool) -> Result<String, Error> {
    let done = rename_ex_now(from, to, replace);
    // With the volumes let go: see `stick::catch_up`.
    crate::stick::catch_up();
    done
}

fn rename_ex_now(from: &str, to: &str, replace: bool) -> Result<String, Error> {
    if refused(from) | refused(to) {
        return Err(Error::WriteProtect);
    }
    let source = find_fat(from).ok_or_else(|| missing(from))?;
    let moving = opened(&source);
    if let Some(file) = &moving {
        if !all_share_delete(file) {
            return Err(Error::Sharing);
        }
    }
    // The new name, in the old one's directory: `to` is the name alone.
    let dir = parent_of(from);
    let target = if is_root(dir) { String::from(to) } else { alloc::format!("{}\\{}", dir, to) };
    let mut doomed = None;
    if let Some(there) = find_fat(&target) {
        let itself = there.volume == source.volume
            && match (&there.place, &source.place) {
                (Some(a), Some(b)) => a.same(b),
                _ => false,
            };
        if !itself {
            if !replace {
                return Err(Error::Exists);
            }
            if there.entry.directory || source.entry.directory {
                return Err(Error::Denied);
            }
            if opened(&there).is_some_and(|f| held_open(&f)) {
                return Err(Error::Denied);
            }
            doomed = Some(there.volume);
        }
    }
    let mounts = MOUNTS.alone();
    let m = mounts.get(source.volume).ok_or(Error::Device)?;
    let done = durable(m.disk, |b| {
        // Its bytes before its new name (`fat::Blocks::ahead`).
        for &(first, count) in &source.body.runs {
            b.ahead(m.fs.cluster_lba(first), count as u64 * m.fs.sectors_per_cluster as u64);
        }
        if doomed == Some(source.volume) && !m.fs.remove(b, &target) {
            return None;
        }
        if !m.fs.rename(b, from, to) {
            return None;
        }
        // Where its record is now, for the handles that follow it.
        m.fs.locate(b, &target).map(|(p, _)| p)
    })
    .flatten();
    let label = m.label.clone();
    drop(mounts);
    let Some(place) = done else { return Err(Error::Denied) };
    if let Some(file) = moving {
        *file.name.lock() = target;
        *file.place.lock() = Some(place);
    }
    Ok(label)
}

/// Empties a file, or makes an empty one.
///
/// What `"w"` means and what this filesystem could not do: a program
/// rewriting a file in place was appending to it instead, so writing
/// the same config twice produced it twice. Nothing said so at the time
/// - the writes succeeded and the file was simply wrong.
///
/// A file somebody has open is emptied through its open `File`, so the
/// handles see it at once; anything else is `write` with nothing, which
/// releases whatever the old copy used. It must also work for a file
/// that is not there, because `CREATE_ALWAYS` means "make it, or empty
/// it".
pub fn truncate(path: &str) -> Option<String> {
    if refused(path) {
        return None;
    }
    if let Some(found) = find_fat(path) {
        if let Some(file) = opened(&found) {
            let mut inner = file.inner.alone();
            refresh(&file, &mut inner)?;
            change_length(&file, &mut inner, 0).ok()?;
            drop(inner);
            flush_file(&file).ok();
            let mounts = MOUNTS.look();
            return mounts.get(file.volume).map(|m| m.label.clone());
        }
    }
    write(path, &[])
}

/// Adds to the end of a file, creating it if there is none.
///
/// In place: the end of the file is extended where it lies and nothing
/// else is written, so an append costs the bytes appended and not the
/// whole file - it read and rewrote all of it, and a log appended to a
/// line at a time grew slower with every line. Through the open `File`
/// when a handle has it open, so the handles see the new bytes.
///
/// Removable first for a new file, the same order `write` uses; an
/// existing file is extended wherever it already is.
pub fn append(path: &str, data: &[u8]) -> Option<String> {
    let done = append_now(path, data, For::Carrying);
    // With the volumes let go: see `stick::catch_up`.
    crate::stick::catch_up();
    done
}

/// `append` for a program: a new file is one to keep (`keep`).
pub fn append_keep(path: &str, data: &[u8]) -> Option<String> {
    let done = append_now(path, data, For::Keeping);
    crate::stick::catch_up();
    done
}

fn append_now(path: &str, data: &[u8], what: For) -> Option<String> {
    // The Windows volume is read-only, and a change meant for it does
    // not go to the stick instead.
    if refused(path) {
        return None;
    }
    match find_fat(path) {
        Some(found) if found.entry.directory => None,
        Some(found) => {
            let volume = found.volume;
            let file = {
                let open = OPEN.lock();
                file_for(&open, found, path)
            };
            let mut inner = file.inner.alone();
            refresh(&file, &mut inner)?;
            let end = inner.size;
            write_file_at(&file, &mut inner, end, data).ok()?;
            drop(inner);
            flush_file(&file).ok();
            let mounts = MOUNTS.look();
            mounts.get(volume).map(|m| m.label.clone())
        }
        None => write_now(path, data, what),
    }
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
/// When something on one of Muninn's own volumes was made, last written
/// and last looked at, as Windows counts time; zero for what its record
/// does not say. None if it is on none of them.
pub fn stat_times(path: &str) -> Option<(u64, u64, u64)> {
    let mounts = MOUNTS.look();
    mounts.iter()
        .find_map(|m| with_disk(m.disk, |b| m.fs.walk(b, path)).flatten())
        .map(|e| (e.created, e.modified, e.accessed))
}

pub fn stat_size(path: &str) -> Option<(bool, u64)> {
    let mounts = MOUNTS.look();
    for m in mounts.iter() {
        if let Some(e) = with_disk(m.disk, |b| m.fs.walk(b, path)).flatten() {
            return Some((e.directory, e.size as u64));
        }
    }
    drop(mounts);
    windows_stat(path)
}

/// Everything in a directory, skipping `.` and `..`, each with its long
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
///
/// All of it at once, as it is at one moment. It was asked for a name at a
/// time by number, the directory read and put together again for each: a
/// search of a thousand names was a million, with the volumes held, and it
/// was what a browser's programs waited for most (2026-12-30). And a program
/// that removes what it finds as it goes - how a directory is emptied - was
/// given every other name, because the numbers moved under it.
pub fn listing(path: &str) -> Vec<Listed> {
    use alloc::collections::BTreeSet;
    let mut listed: Vec<Listed> = Vec::new();
    {
        let mounts = MOUNTS.look();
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
                listed.push(Listed::from_fat(&e));
                this.push(e);
            }
        }
    }
    // Then the Windows volume's, after everything of Muninn's, leaving
    // out names already listed.
    let entries = with_windows(|fs, dev| {
        let f = fs.walk(dev, path).ok()?;
        fs.list(dev, f).ok()
    })
    .flatten()
    .unwrap_or_default();
    let ours: BTreeSet<String> = listed.iter().map(|e| e.name.chars().map(crate::fat::upcase).collect()).collect();
    listed.extend(entries.iter()
        .filter(|e| ours.is_empty() || !ours.contains(&e.name.chars().map(crate::fat::upcase).collect::<String>()))
        .map(Listed::from_ntfs));
    listed
}

/// The nth of `listing`: for a check that wants one.
pub fn entry(path: &str, index: usize) -> Option<Listed> {
    listing(path).into_iter().nth(index)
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
            created: e.created,
            modified: e.modified,
            accessed: e.accessed,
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
    let mounts = MOUNTS.alone();
    let m = mounts.iter().find(|m| m.disk == Disk::Internal)?;
    durable(m.disk, |b| f(&m.fs, b))
}
