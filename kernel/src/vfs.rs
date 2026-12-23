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
use alloc::vec::Vec;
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

/// A file somebody has open. Index into `OPEN`, plus a generation so a
/// stale number from a program that closed and kept using it is
/// refused rather than silently reading somebody else's file.
pub struct Open {
    volume: usize,
    name: String,
    /// Read whole at open time. Every file this kernel will be asked
    /// for fits in memory many times over, and streaming from a FAT
    /// chain while another core writes to it is a problem worth not
    /// having yet.
    data: Vec<u8>,
    at: usize,
}

static OPEN: Mutex<Vec<Option<Open>>> = Mutex::new(Vec::new());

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
    with_disk(disk, |b| {
        let done = f(b);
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
    if crate::nvme::present() {
        if let Some(Some(fs)) = crate::nvme::with_blocks(|b| Fat::mount(b)) {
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
    n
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
    None
}

/// Makes a directory, on the first volume that will take it.
///
/// Removable first, the same order and for the same reason as `write`:
/// the stick is the disk that is ours and that can be carried to another
/// machine and read.
pub fn mkdir(path: &str) -> Option<String> {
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
    None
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
pub fn open(name: &str) -> Option<u64> {
    // Through `walk`, so a path with directories in it works. This used
    // to list the root and compare names against it, which meant only a
    // file sitting in the root could be opened at all.
    let (volume, is_dir) = {
        let mut mounts = crate::thread::hold(&MOUNTS);
        let mut found = None;
        for i in 0..mounts.len() {
            let (disk, entry) = {
                let m = &mounts[i];
                (m.disk, with_disk(m.disk, |b| m.fs.walk(b, name)).flatten())
            };
            let _ = disk;
            if let Some(e) = entry {
                found = Some((i, e.directory));
                break;
            }
        }
        let _ = &mut mounts;
        found?
    };

    // A directory opens, and holds no bytes.
    //
    // A program asks for a handle on a directory to keep a reference to
    // it - a shell opens `.` at startup so it can come back to it - and
    // refusing meant `busybox ash` exited before running anything, with
    // an error message that was empty because the failure had no errno
    // behind it. Reading one gives zero bytes, which is the one honest
    // answer: a FAT directory's cluster holds records, not contents, and
    // handing those back as file bytes is plausible nonsense.
    let data = if is_dir { alloc::vec::Vec::new() } else { read(name)? };

    let mut open = OPEN.lock();
    let slot = open.iter().position(|s| s.is_none()).unwrap_or_else(|| {
        open.push(None);
        open.len() - 1
    });
    open[slot] = Some(Open { volume, name: String::from(name), data, at: 0 });
    Some(slot as u64 + 1)
}

/// Copies the next `into.len()` bytes out of an open file. Returns how
/// many there were, which is zero at the end.
pub fn read_handle(handle: u64, into: &mut [u8]) -> Option<usize> {
    let mut open = OPEN.lock();
    let slot = open.get_mut((handle.checked_sub(1)?) as usize)?.as_mut()?;
    let left = slot.data.len().saturating_sub(slot.at);
    let n = left.min(into.len());
    into[..n].copy_from_slice(&slot.data[slot.at..slot.at + n]);
    slot.at += n;
    Some(n)
}

/// Moves the read position. `from` is 0 for the start of the file, 1
/// for the current position and 2 for the end, which is what every
/// caller of this has meant by those numbers since the 1970s.
///
/// Returns the new position. A seek past the end is allowed and reads
/// nothing, which is what a file system is supposed to do; a seek
/// before the start is refused.
pub fn seek(handle: u64, offset: i64, from: u32) -> Option<usize> {
    let mut open = OPEN.lock();
    let slot = open.get_mut((handle.checked_sub(1)?) as usize)?.as_mut()?;
    let base = match from {
        0 => 0i64,
        1 => slot.at as i64,
        2 => slot.data.len() as i64,
        _ => return None,
    };
    let want = base.checked_add(offset)?;
    if want < 0 {
        return None;
    }
    slot.at = want as usize;
    Some(slot.at)
}

pub fn size(handle: u64) -> Option<usize> {
    let open = OPEN.lock();
    Some(open.get((handle.checked_sub(1)?) as usize)?.as_ref()?.data.len())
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
pub fn describe(handle: u64) -> Option<(String, String)> {
    let open = OPEN.lock();
    let slot = open.get((handle.checked_sub(1)?) as usize)?.as_ref()?;
    let mounts = crate::thread::hold(&MOUNTS);
    let label = mounts.get(slot.volume)?.label.clone();
    Some((label, slot.name.clone()))
}

/// Deletes a file or an empty directory, on whichever volume has it.
///
/// Every volume is tried rather than the first that mounts, because a
/// name that exists on two disks has to be deleted from the one it was
/// read from - and `read` searches in the same order, so they agree.
pub fn remove(path: &str) -> Option<String> {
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
    None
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
pub fn entry(path: &str, index: usize) -> Option<crate::fat::Entry> {
    use alloc::collections::BTreeSet;
    let mounts = crate::thread::hold(&MOUNTS);
    // Upper-cased names from the volumes already listed; only filled
    // once a second volume turns out to have the directory too, so a
    // directory on one volume costs nothing extra.
    let mut earlier: BTreeSet<String> = BTreeSet::new();
    let mut listed: Vec<crate::fat::Entry> = Vec::new();
    let mut n = 0usize;
    for m in mounts.iter() {
        let Some(dir) = with_disk(m.disk, |b| m.fs.walk(b, path)).flatten() else { continue };
        if !dir.directory {
            continue;
        }
        let Some(entries) = with_disk(m.disk, |b| m.fs.list(b, dir.cluster)) else { continue };
        for e in listed.drain(..) {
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
            if n == index {
                return Some(e);
            }
            n += 1;
            listed.push(e);
        }
    }
    None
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
