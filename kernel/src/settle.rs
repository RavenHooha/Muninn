//! Muninn's partition of the internal disk: made a volume when somebody
//! says so, and kept up to date from the stick.
//!
//! The laptop's disk is Windows' but for one partition, which its owner
//! made for Muninn. The driver lets a write through to those blocks and
//! no others (`nvme.rs`, `gpt::own`). Here is what is done with them.
//!
//! **Made** (`make`). Nothing is written to the partition until
//! somebody types `settle`: a partition of Muninn's type with no volume
//! of Muninn's on it is left exactly as it was found, every boot, for as
//! long as nobody asks. Asked, Muninn makes a FAT32 volume on it itself
//! (`fat::format`), and from then on mounts it at every boot, before the
//! stick. One that holds a volume of some other kind is not made over
//! unless that is asked for in as many words.
//!
//! **Brought up to date** (`bring`). The stick is how a build gets to the
//! machine, and it is slow: forty megabytes a second read and one
//! written. So what it carries for the system (`sysman.rs`) is copied to
//! the partition - at `settle`, and at each boot whatever its list says
//! is new - and read from there. Each file's bytes are summed on the way
//! and held against the list; one that does not match is not kept.
//!
//! After that the stick is the loader and the kernel, the way a new
//! build arrives, and what is to be carried away - a boot log is still
//! written to the stick, where another machine can read it. What
//! programs make is made on the partition (`vfs::keep`).
//!
//! Muninn runs the same without any of this: with no partition, or one
//! nobody has said `settle` to, everything is as it was, on the stick.

use crate::sysman::{self, Carried};
use crate::vfs::{self, Disk};
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

/// How much of a file is moved at a time.
const PIECE: usize = 8 << 20;

/// What a partition that is not a volume of Muninn's holds in its first
/// block, as far as it says.
fn what_is_there(first: &[u8]) -> Option<&'static str> {
    let at = |o: usize, s: &[u8]| first.get(o..o + s.len()) == Some(s);
    if at(3, b"NTFS    ") {
        Some("an NTFS volume")
    } else if at(3, b"EXFAT   ") {
        Some("an exFAT volume")
    } else if at(82, b"FAT32") || at(54, b"FAT1") {
        Some("a FAT volume that is not Muninn's")
    } else if at(0, b"-FVE-FS-") || at(3, b"-FVE-FS-") {
        Some("a BitLocker volume")
    } else {
        None
    }
}

/// Makes Muninn's partition a volume of Muninn's and brings it up to
/// date from the stick. `over` for one that holds a volume of another
/// kind. What was done, or why nothing was.
pub fn make(over: bool) -> Result<String, String> {
    let nvme = crate::nvme::disk().ok_or("there is no internal disk")?;
    let own = nvme.own().ok_or("this machine's disk has no partition of Muninn's type, or its partition table did not hold in every part - the boot log says which")?;
    if vfs::own_mounted() {
        return Err("Muninn's partition is a volume of Muninn's already, and mounted; nothing done".into());
    }
    let blocks = own.end - own.first;
    let mut first = [0u8; 4096];
    let mut second = [0u8; 4096];
    let read = crate::nvme::with_own(|b| b.read_many(0, &mut first) && b.read_many(8, &mut second)).unwrap_or(false);
    if !read {
        return Err("the partition's first blocks could not be read; nothing done".into());
    }
    // ext2/3/4 says so in its second kilobyte.
    let there = what_is_there(&first).or((first[1080..1082] == [0x53, 0xEF]).then_some("an ext volume"));
    match there {
        Some(what) if !over => return Err(format!(
            "the partition holds {} - `settle over` makes it Muninn's all the same, and what is on it is gone", what)),
        Some(what) => crate::println!("  the partition held {}; made over as asked", what),
        None if first.iter().chain(second.iter()).any(|&b| b != 0) =>
            crate::println!("  the partition's first blocks are not empty, and are no volume anything here knows"),
        None => {}
    }
    let mut serial = [0u8; 4];
    crate::random::fill(&mut serial);
    let began = crate::time::cycles();
    let made = crate::nvme::with_own(|b| {
        crate::fat::format(b, blocks, own.first as u32, vfs::OWN_LABEL, u32::from_le_bytes(serial))
    }).flatten().ok_or("the volume could not be written; the partition is no volume now, and `settle` can be said again")?;
    // What was read of it before it was one.
    crate::stick::forget_all(crate::stick::OWN);
    crate::println!("  made: {} MiB in clusters of {} KiB, {} ms",
        made.clusters as u64 * made.sectors_per_cluster as u64 / 2048, made.sectors_per_cluster / 2,
        crate::time::ms_since(began));
    if !vfs::mount_own_now() {
        return Err("the volume was made and does not mount".into());
    }
    let brought = bring();
    Ok(format!("Muninn's partition is a volume of its own now: {}", brought))
}

/// One file from the stick to the partition, a piece at a time, summed
/// on the way. Its directories are made as needed.
fn copy(from: Disk, to: Disk, c: &Carried, buf: &mut Vec<u8>, moved: &mut dyn FnMut(usize)) -> Result<(), &'static str> {
    let runs = vfs::looked(from, |fs, b| {
        let e = fs.walk(b, &c.path).filter(|e| !e.directory && e.size as u64 == c.size)?;
        Some(fs.extents(b, e.cluster, e.size as u64))
    }).flatten().ok_or("it is not on the stick as the list has it")?;
    // Each directory on the way down, where it is not there yet.
    for (at, _) in c.path.match_indices('\\') {
        let dir = &c.path[..at];
        match vfs::looked(to, |fs, b| fs.walk(b, dir)).flatten() {
            Some(e) if e.directory => {}
            Some(_) => return Err("a file is where its directory would be"),
            None => {
                vfs::altered(to, |fs, b| fs.mkdir(b, dir)).flatten().ok_or("its directory could not be made")?;
            }
        }
    }
    vfs::altered(to, |fs, b| fs.create(b, &c.path, &[])).flatten().ok_or("it could not be made")?;
    let (mut at, mut sum) = (0u64, !0u32);
    while at < c.size {
        let n = ((c.size - at) as usize).min(PIECE);
        let piece = &mut buf[..n];
        if !vfs::looked(from, |fs, b| fs.read_extents(b, &runs, at, piece)).unwrap_or(false) {
            return Err("the stick could not be read");
        }
        sum = crate::journal::more(sum, piece);
        // Found again each time, and not remembered: between two pieces
        // the volumes are let go, and the record may have moved.
        let wrote = vfs::altered(to, |fs, b| {
            let (mut place, e) = fs.locate(b, &c.path)?;
            let mut body = crate::fat::Body::of(fs, b, &e);
            (body.size == at && fs.write_at(b, &mut place, &mut body, at, piece)).then_some(())
        }).flatten();
        if wrote.is_none() {
            return Err("the partition did not take it");
        }
        at += n as u64;
        moved(n);
    }
    if !sum != c.sum {
        vfs::altered(to, |fs, b| fs.remove(b, &c.path));
        return Err("what the stick gave is not what the list says it carries");
    }
    Ok(())
}

/// Brings Muninn's partition up to date with what the stick carries, if
/// there is a partition of its own mounted and a stick with a list. What
/// was done, in a line.
pub fn bring() -> String {
    let Some(to) = vfs::own_disk() else { return "no partition of Muninn's own is mounted".into() };
    let Some(from) = vfs::carrier(sysman::NAME) else {
        return format!("no stick here carries a list of the system ({}); nothing brought", sysman::NAME);
    };
    let read = |disk: Disk| vfs::looked(disk, |fs, b| {
        let e = fs.walk(b, sysman::NAME).filter(|e| !e.directory)?;
        fs.read_file(b, &e)
    }).flatten();
    let Some(text) = read(from) else { return "the stick's list of the system could not be read".into() };
    let Some(stick) = sysman::parse(&text) else {
        return "the stick's list of the system is not whole; nothing brought".into();
    };
    // The partition's own: none the first time, and one that is not
    // whole is none.
    let own = read(to).and_then(|t| sysman::parse(&t)).unwrap_or_default();
    let plan = sysman::plan(&stick, &own, |path, size| {
        vfs::looked(to, |fs, b| fs.walk(b, path)).flatten().is_some_and(|e| !e.directory && e.size as u64 == size)
    });
    if plan.copy.is_empty() && plan.remove.is_empty() {
        return format!("up to date with the stick, {} files", plan.same);
    }
    let bytes: u64 = plan.copy.iter().map(|c| c.size).sum();
    let room = vfs::looked(to, |fs, _| fs.free_clusters().map(|n| n as u64 * fs.cluster_bytes() as u64)).flatten();
    // A cluster's worth more for each, at the worst, and their directories.
    let cluster = vfs::looked(to, |fs, _| fs.cluster_bytes() as u64).unwrap_or(32 << 10);
    if room.is_some_and(|room| room < bytes + (plan.copy.len() as u64 + 64) * cluster) {
        return format!("{} MiB to bring from the stick and {} MiB free on the partition; nothing brought",
            bytes >> 20, room.unwrap_or(0) >> 20);
    }
    crate::println!("  bringing {} files, {} MiB, from the stick to Muninn's partition ({} as they are)",
        plan.copy.len(), bytes >> 20, plan.same);
    let began = crate::time::cycles();
    let Some(mut buf) = crate::heap::filled(PIECE, 0u8) else { return "no memory to bring anything with".into() };
    let (mut done, mut said) = (0u64, 0u64);
    let mut failed: Vec<&Carried> = Vec::new();
    for c in plan.copy.iter() {
        let copied = copy(from, to, c, &mut buf, &mut |n| {
            done += n as u64;
            if done - said >= 128 << 20 {
                said = done;
                crate::println!("    {} of {} MiB", done >> 20, bytes >> 20);
            }
        });
        if let Err(why) = copied {
            crate::println!("    {}: {}", c.path, why);
            failed.push(c);
        }
    }
    let mut removed = 0;
    for path in plan.remove.iter() {
        if vfs::altered(to, |fs, b| fs.remove(b, path)).unwrap_or(false) {
            removed += 1;
        }
    }
    let ms = crate::time::ms_since(began).max(1);
    // What was summed on the way across was what the stick gave. Whether
    // the disk has it is another question, and the first time anything
    // is written to a machine's own disk it is the one that matters. So
    // everything is put on the disk, and then each file that came is read
    // back from the disk itself - past what is kept of it in memory - and
    // held against the list. One that is not what was written is not
    // listed, and is brought again.
    vfs::sync();
    let checking = crate::time::cycles();
    let (mut read_back, mut wrong) = (0u64, 0usize);
    let came: Vec<&Carried> = plan.copy.iter().filter(|c| !failed.iter().any(|f| f.path == c.path)).collect();
    for c in came {
        match on_the_disk(to, c, &mut buf) {
            Some(sum) if sum == c.sum => read_back += c.size,
            got => {
                crate::println!("    {}: THE DISK DOES NOT HOLD WHAT WAS WRITTEN ({})", c.path,
                    got.map_or("it could not be read back".into(), |sum| format!("sum {:08x}, written {:08x}", sum, c.sum)));
                wrong += 1;
                failed.push(c);
            }
        }
    }
    crate::println!("    read back from the disk itself: {} MiB, {} - {} ms", read_back >> 20,
        if wrong == 0 { "every file the same as was written".into() } else { format!("{} FILES NOT WHAT WAS WRITTEN", wrong) },
        crate::time::ms_since(checking));
    // The list last, and only of what is there: what did not come is
    // tried again the next time.
    let kept: Vec<Carried> = stick.iter().filter(|c| !failed.iter().any(|f| f.path == c.path)).cloned().collect();
    let listed = vfs::altered(to, |fs, b| fs.create(b, sysman::NAME, sysman::write(&kept).as_bytes())).flatten().is_some();
    vfs::sync();
    crate::imgcache::changed("");
    format!("{} files brought from the stick, {} MiB in {}.{} s ({} MiB/s){}{}{}{}",
        plan.copy.len() - failed.len(), done >> 20, ms / 1000, ms % 1000 / 100, (done >> 20) * 1000 / ms,
        if removed > 0 { format!(", {} it no longer carries removed", removed) } else { String::new() },
        if failed.is_empty() { String::new() } else { format!(", {} DID NOT COME", failed.len()) },
        if listed { "" } else { "; its list could not be written, and all of it is brought again next time" },
        if wrong == 0 { "" } else { "; THE DISK DOES NOT HOLD WHAT WAS WRITTEN TO IT - this volume is not to be relied on" })
}

/// The sum of a file's bytes as the disk has them: its blocks read from
/// the partition past everything that is kept of it in memory.
fn on_the_disk(to: Disk, c: &Carried, buf: &mut Vec<u8>) -> Option<u32> {
    // Where it lies: (first block, how many), in order.
    let runs: Vec<(u64, u64)> = vfs::looked(to, |fs, b| {
        let e = fs.walk(b, &c.path).filter(|e| !e.directory && e.size as u64 == c.size)?;
        let per = (fs.cluster_bytes() / 512) as u64;
        Some(fs.extents(b, e.cluster, e.size as u64).iter()
            .map(|&(first, count)| (fs.cluster_lba(first), count as u64 * per)).collect())
    }).flatten()?;
    let (mut left, mut sum) = (c.size, !0u32);
    for (mut lba, mut blocks) in runs {
        while blocks > 0 && left > 0 {
            let n = (blocks as usize * 512).min(buf.len());
            let piece = &mut buf[..n];
            if !crate::nvme::with_own(|b| b.read_many(lba, piece)).unwrap_or(false) {
                return None;
            }
            let counted = (n as u64).min(left) as usize;
            sum = crate::journal::more(sum, &piece[..counted]);
            left -= counted as u64;
            lba += (n / 512) as u64;
            blocks -= (n / 512) as u64;
        }
    }
    (left == 0).then_some(!sum)
}

/// What there is to say about the partition, for whoever asks.
pub fn say() {
    let Some(nvme) = crate::nvme::disk() else {
        crate::println!("  no internal disk.");
        return;
    };
    let Some(own) = nvme.own() else {
        crate::println!("  this machine's disk has no partition of Muninn's type that the boot could take as Muninn's.");
        return;
    };
    crate::println!("  Muninn's partition: namespace {}, blocks {} to {}, {} MiB",
        own.nsid, own.first, own.end - 1, (own.end - own.first) >> 11);
    match vfs::own_disk() {
        Some(disk) => {
            let free = vfs::looked(disk, |fs, _| fs.free_clusters().map(|n| n as u64 * fs.cluster_bytes() as u64)).flatten();
            let list = vfs::looked(disk, |fs, b| {
                let e = fs.walk(b, sysman::NAME).filter(|e| !e.directory)?;
                fs.read_file(b, &e)
            }).flatten().and_then(|t| sysman::parse(&t));
            crate::println!("  a volume of Muninn's ({}), mounted{}; {}",
                vfs::OWN_LABEL,
                free.map_or(String::new(), |f| format!(", {} MiB free", f >> 20)),
                list.map_or("nothing brought from a stick yet".into(), |l| format!("{} files brought from the stick", l.len())));
        }
        None => crate::println!("  no volume of Muninn's on it: nothing is written there until `settle` is said"),
    }
}
