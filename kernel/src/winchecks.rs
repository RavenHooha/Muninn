//! The checks for the Windows drive, and the report that lets the laptop's
//! own Windows be the judge of what Muninn read from it.
//!
//! Two halves. In the emulator, the second NVMe namespace is a GPT disk
//! whose Windows partition is the ntfscheck test volume, and a fourth
//! partition carries the manifest ntfs-3g wrote from that same volume:
//! every directory, every file's size and SHA-256, chunks at awkward
//! offsets, the links, the files that must be refused. The checks hold
//! the reader to it, through the same calls a program's `ReadFile` lands
//! in.
//!
//! On the laptop there is no manifest - nobody but Windows knows what is
//! on that drive - so the report prints what Windows can be asked for
//! too: the label and serial (`fsutil fsinfo ntfsinfo C:`), the cluster
//! and record sizes, a few directories, and sizes and SHA-256s of a few
//! system files (`Get-FileHash`). If they match, the reader read Windows'
//! own drive right. A `WINPATHS.TXT` on the stick, one Windows path per
//! line, adds paths of the user's choosing - the game's folder, say -
//! without any of them being written into this source.

use alloc::string::String;
use alloc::vec::Vec;

use crate::check;
use crate::crypto::Sha256;
use crate::serial_println as say;

fn hex(h: &[u8]) -> String {
    use core::fmt::Write;
    let mut s = String::with_capacity(h.len() * 2);
    for b in h {
        let _ = write!(s, "{:02x}", b);
    }
    s
}

/// A path as the manifest writes it (`a\b`), as the VFS takes it (`\a\b`).
fn rooted(p: &str) -> String {
    alloc::format!("\\{}", p)
}

/// Streams a file through a VFS handle - the path `ReadFile` takes - in
/// pieces of an awkward size, hashing as it goes. The size and hash, and
/// the least free heap seen on the way.
fn stream(path: &str, piece: usize) -> Option<(u64, [u8; 32], usize)> {
    let h = crate::vfs::open(path)?;
    let mut buf = alloc::vec![0u8; piece];
    let mut sha = Sha256::new();
    let mut total = 0u64;
    let mut least = usize::MAX;
    let mut n_reads = 0u64;
    let ok = loop {
        match crate::vfs::read_handle(h, &mut buf) {
            Some(0) => break true,
            Some(n) => {
                sha.update(&buf[..n]);
                total += n as u64;
                n_reads += 1;
                // Every thirty-two reads: the free list is walked to count it.
                if n_reads % 32 == 0 {
                    least = least.min(crate::heap::room().0);
                }
            }
            None => break false,
        }
    };
    crate::vfs::close(h);
    ok.then(|| (total, sha.finish(), least))
}

/// A file that hashed wrong, told apart: read again whole (the same
/// wrong answer, or another - whether it is the bytes on the way in or
/// the way they are put together), then each megabyte's hash on its own,
/// for comparing with what ntfs-3g reads of the same image
/// (`ntfscat IMG PATH | split -b 1M` and a hash of each piece).
fn localize(path: &str) {
    if let Some((n, h, _)) = stream(path, 1024 * 1024 + 7) {
        say!("    read again: {} bytes, sha256 {}", n, hex(&h));
    }
    let Some(h) = crate::vfs::open(path) else { return };
    let mut buf = alloc::vec![0u8; 1024 * 1024];
    let mut index = 0u64;
    loop {
        let mut got = 0usize;
        while got < buf.len() {
            match crate::vfs::read_handle(h, &mut buf[got..]) {
                Some(0) | None => break,
                Some(n) => got += n,
            }
        }
        if got == 0 {
            break;
        }
        let mut sha = Sha256::new();
        sha.update(&buf[..got]);
        let d = sha.finish();
        say!("    MiB {:4}: {}", index, hex(&d[..8]));
        index += 1;
        if got < buf.len() {
            break;
        }
    }
    crate::vfs::close(h);
}

/// `len` bytes at `offset` through a handle: seek, read.
fn chunk(path: &str, offset: u64, len: usize) -> Option<[u8; 32]> {
    let h = crate::vfs::open(path)?;
    let mut buf = alloc::vec![0u8; len];
    let mut got = 0usize;
    let ok = crate::vfs::seek(h, offset as i64, 0).is_some() && loop {
        if got == len {
            break true;
        }
        match crate::vfs::read_handle(h, &mut buf[got..]) {
            Some(0) => break true,
            Some(n) => got += n,
            None => break false,
        }
    };
    crate::vfs::close(h);
    ok.then(|| crate::crypto::sha256(&buf[..got]))
}

/// The manifest from the test disk's `muninn-manifest` partition, if the
/// Windows volume is on a disk that has one.
fn manifest() -> Option<String> {
    let (_, place) = crate::vfs::windows_info()?;
    let nvme = crate::nvme::disk()?;
    let ns = nvme.namespace(place.nsid)?;
    let table = crate::gpt::read(ns.block_size, ns.max_lba, &mut |lba, into| nvme.read_ns(ns.nsid, lba, into)).ok()?;
    let p = table.partitions.iter().find(|p| p.name == "muninn-manifest")?;
    let bs = ns.block_size as usize;
    let mut first = alloc::vec![0u8; bs];
    if !nvme.read_ns(ns.nsid, p.first, &mut first) {
        return None;
    }
    let len = u64::from_le_bytes(first[0..8].try_into().ok()?) as usize;
    let total = 8 + len;
    if total as u64 > p.blocks() * bs as u64 {
        return None;
    }
    let mut all = alloc::vec![0u8; total.div_ceil(bs) * bs];
    if !nvme.read_ns(ns.nsid, p.first, &mut all) {
        return None;
    }
    String::from_utf8(all[8..total].to_vec()).ok()
}

/// Runs the checks. Called with the rest of the suite.
pub fn run() {
    the_fence_fails_closed();
    the_boot_decided_every_namespace();
    the_partition_is_all_that_opens();
    let Some((info, place)) = crate::vfs::windows_info() else {
        check::absent("the Windows drive mounts read-only", "no NTFS Windows partition on this machine's disk");
        check::absent("the Windows drive refuses every write", "no Windows drive");
        return;
    };
    say!("");
    say!("  ---- the Windows drive ----");
    report();
    check::record("the Windows drive mounts read-only", true, "found by its GPT entry, mounted through a handle that cannot write");

    the_drive_refuses_writes(&place);

    match manifest() {
        Some(text) => {
            against_the_manifest(&text);
            through_win32(&text);
        }
        None => {
            say!("  no manifest on this disk - the report above is for comparing with Windows");
            let _ = info;
        }
    }
}

/// Every way a change can be asked for, aimed at the Windows drive, and
/// none of them may land - nor may any of them get as far as the device.
fn the_drive_refuses_writes(place: &crate::vfs::WindowsPlace) {
    let nvme = match crate::nvme::disk() {
        Some(n) => n,
        None => return,
    };
    use core::sync::atomic::Ordering;
    let refused_before = nvme.refused_writes.load(Ordering::Relaxed);

    // A directory that is on the Windows drive and on none of Muninn's.
    let dir = crate::vfs::listing("\\").into_iter()
        .find(|e| e.directory && crate::vfs::protected(&rooted(&e.name)))
        .map(|e| rooted(&e.name));
    let Some(dir) = dir else {
        check::absent("the Windows drive refuses every write", "no directory of its own to aim at");
        return;
    };
    let new_file = alloc::format!("{}\\MUNINN-WROTE-THIS.TXT", dir);
    let existing = crate::vfs::listing(&dir).into_iter()
        .find(|e| !e.directory)
        .map(|e| alloc::format!("{}\\{}", dir, e.name));

    let mut landed: Vec<&str> = Vec::new();
    if crate::vfs::write(&new_file, b"muninn").is_some() { landed.push("write"); }
    if crate::vfs::append(&new_file, b"muninn").is_some() { landed.push("append"); }
    if crate::vfs::truncate(&new_file).is_some() { landed.push("truncate"); }
    if crate::vfs::mkdir(&alloc::format!("{}\\MUNINN-DIR", dir)).is_some() { landed.push("mkdir"); }
    if crate::vfs::remove(&dir).is_some() { landed.push("remove a directory"); }
    if crate::vfs::rename(&dir, "MUNINN-RENAMED").is_some() { landed.push("rename"); }
    if let Some(f) = existing.as_deref() {
        if crate::vfs::append(f, b"x").is_some() { landed.push("append to a file"); }
        if crate::vfs::remove(f).is_some() { landed.push("remove a file"); }
        if crate::vfs::truncate(f).is_some() { landed.push("truncate a file"); }
    }
    let says = crate::vfs::writable(&new_file) == Some(false);
    // Fenced, and fenced by the decision made at bring-up - before any
    // self-test could write - not by anything that ran since.
    let reason = nvme.fence_reason(place.nsid);
    let fenced = !nvme.write_allowed(place.nsid, place.first_lba, 1)
        && !nvme.write_allowed(place.nsid, 0, 1)
        && !matches!(reason, crate::nvme::Fence::Muninn | crate::nvme::Fence::Undecided);
    say!("  namespace {} was fenced at bring-up: {}", place.nsid, reason.why());
    let sent = nvme.refused_writes.load(Ordering::Relaxed) - refused_before;
    say!("  aimed at {}: {} of 9 changes landed{}; the driver would {} a write there; {} reached it",
         dir, landed.len(),
         if landed.is_empty() { String::new() } else { alloc::format!(" ({})", landed.join(", ")) },
         if fenced { "refuse" } else { "ALLOW" }, sent);
    check::record("the Windows drive refuses every write",
                  landed.is_empty() && says && fenced && sent == 0,
                  "refused in the VFS, reported write-protected, and the namespace fenced in the driver");
}

fn against_the_manifest(text: &str) {
    let mut dirs = (0usize, 0usize);
    let mut files = (0usize, 0usize);
    let mut chunks = (0usize, 0usize);
    let mut links = (0usize, 0usize);
    let mut refused = (0usize, 0usize);
    let mut aliases = (0usize, 0usize);
    let mut bad: Vec<String> = Vec::new();
    let mut children: alloc::collections::BTreeMap<String, Vec<String>> = alloc::collections::BTreeMap::new();
    let mut big: Vec<String> = Vec::new();

    let note = |bad: &mut Vec<String>, line: String| {
        if bad.len() < 12 {
            say!("  WRONG {}", line);
        }
        bad.push(line);
    };

    for line in text.lines() {
        if line.starts_with('#') || line.is_empty() {
            continue;
        }
        let f: Vec<&str> = line.split('\t').collect();
        let parent_child = |p: &str| -> (String, String) {
            match p.rfind('\\') {
                Some(at) => (String::from(&p[..at]), String::from(&p[at + 1..])),
                None => (String::new(), String::from(p)),
            }
        };
        match f.as_slice() {
            ["D", p] => {
                let (a, b) = parent_child(p);
                children.entry(a).or_default().push(b);
                children.entry(String::from(*p)).or_default();
                dirs.1 += 1;
                if crate::vfs::stat_size(&rooted(p)).is_some_and(|(d, _)| d) {
                    dirs.0 += 1;
                } else {
                    note(&mut bad, alloc::format!("directory {} not found as one", p));
                }
            }
            ["F", p, size, sha] => {
                let (a, b) = parent_child(p);
                children.entry(a).or_default().push(b);
                files.1 += 1;
                let size: u64 = size.parse().unwrap_or(u64::MAX);
                if size > 64 * 1024 * 1024 {
                    // Streamed on their own below, with the memory watched.
                    big.push(String::from(line));
                    continue;
                }
                match stream(&rooted(p), 64 * 1024 + 7) {
                    Some((n, h, _)) if n == size && hex(&h) == *sha => files.0 += 1,
                    Some((n, h, _)) => note(&mut bad, alloc::format!("{}: {} bytes {} (manifest {} {})", p, n, hex(&h), size, sha)),
                    None => note(&mut bad, alloc::format!("{}: did not open and read", p)),
                }
            }
            ["C", p, off, len, sha] => {
                chunks.1 += 1;
                let off: u64 = off.parse().unwrap_or(0);
                let len: usize = len.parse().unwrap_or(0);
                match chunk(&rooted(p), off, len) {
                    Some(h) if hex(&h) == *sha => chunks.0 += 1,
                    _ => note(&mut bad, alloc::format!("{} at {} for {}: wrong bytes", p, off, len)),
                }
            }
            ["R", p, target] => {
                let (a, b) = parent_child(p);
                children.entry(a).or_default().push(b);
                links.1 += 1;
                let here = crate::vfs::windows_attr(&rooted(p)).map(|a| a.file);
                let there = crate::vfs::windows_attr(&rooted(target)).map(|a| a.file);
                if here.is_some() && here == there {
                    links.0 += 1;
                } else {
                    note(&mut bad, alloc::format!("{} does not lead to {}", p, target));
                }
            }
            ["X", p, why] => {
                let (a, b) = parent_child(p);
                children.entry(a).or_default().push(b);
                refused.1 += 1;
                // Listed, and either refused at open or (for a link off the
                // volume) not followed at all.
                let opened = crate::vfs::open(&rooted(p));
                if let Some(h) = opened {
                    crate::vfs::close(h);
                    note(&mut bad, alloc::format!("{} ({}) opened, and must not", p, why));
                } else {
                    refused.0 += 1;
                }
            }
            ["S", p, dos] => {
                aliases.1 += 1;
                let (dir, _) = parent_child(p);
                let short = if dir.is_empty() { String::from(*dos) } else { alloc::format!("{}\\{}", dir, dos) };
                let a = crate::vfs::windows_attr(&rooted(p)).map(|a| a.file);
                let b = crate::vfs::windows_attr(&rooted(&short)).map(|a| a.file);
                if a.is_some() && a == b {
                    aliases.0 += 1;
                } else {
                    note(&mut bad, alloc::format!("{} is not also {}", p, dos));
                }
            }
            _ => {}
        }
    }

    // Each directory's listing, through the same `entry` FindFirstFile
    // reads, against the names the manifest says are in it. The root is
    // left out: Muninn's own volumes are listed there too.
    let mut listings = (0usize, 0usize);
    for (dir, want) in children.iter().filter(|(d, _)| !d.is_empty()) {
        listings.1 += 1;
        let path = rooted(dir);
        let mut got: Vec<String> = crate::vfs::listing(&path).into_iter().map(|e| e.name).collect();
        let mut want = want.clone();
        got.sort();
        want.sort();
        want.dedup();
        if got == want {
            listings.0 += 1;
        } else {
            note(&mut bad, alloc::format!("listing of {}: {} names, manifest {}", dir, got.len(), want.len()));
        }
    }

    // The big ones: streamed in pieces, with the heap watched. The
    // whole file in memory would be more than the kernel heap has.
    let mut bounded = big.len() > 0;
    for line in big.iter() {
        let f: Vec<&str> = line.split('\t').collect();
        let (p, size, sha) = (f[1], f[2].parse::<u64>().unwrap_or(0), f[3]);
        let before = crate::heap::room().0;
        let began = crate::time::cycles();
        let got = stream(&rooted(p), 1024 * 1024 + 7);
        let ms = crate::time::ms_since(began).max(1);
        match got {
            Some((n, h, least)) => {
                let spent = before.saturating_sub(least);
                let right = n == size && hex(&h) == sha;
                say!("  {}: {} MiB in {} ms ({} MiB/s), sha256 {}, heap at most {} KiB below where it started",
                     p, n >> 20, ms, (n >> 20) * 1000 / ms, if right { "matches" } else { "DIFFERS" }, spent / 1024);
                if right {
                    files.0 += 1;
                } else {
                    note(&mut bad, alloc::format!("{}: {} bytes {}", p, n, hex(&h)));
                    localize(&rooted(p));
                }
                bounded &= spent < 32 * 1024 * 1024;
            }
            None => {
                note(&mut bad, alloc::format!("{}: did not open and read", p));
                bounded = false;
            }
        }
    }
    check::record("ntfs: every directory and file matches ntfs-3g",
                  dirs.1 > 0 && files.1 > 0 && dirs.0 == dirs.1 && files.0 == files.1,
                  "sizes and SHA-256 of every file on the test volume, read through handles");
    if big.is_empty() {
        check::absent("ntfs: a 300 MB file streams in bounded memory", "no large file in the manifest");
    } else {
        check::record("ntfs: a 300 MB file streams in bounded memory", bounded,
                      "byte-exact through 1 MiB reads, never more than the cache in memory");
    }
    say!("  manifest: {}/{} directories, {}/{} files byte-exact, {}/{} chunks, {}/{} links, {}/{} refused, {}/{} 8.3 names, {}/{} listings",
         dirs.0, dirs.1, files.0, files.1, chunks.0, chunks.1, links.0, links.1,
         refused.0, refused.1, aliases.0, aliases.1, listings.0, listings.1);
    check::record("ntfs: reads at an offset", chunks.1 > 0 && chunks.0 == chunks.1,
                  "seek and read at unaligned offsets, across runs, into holes, past the end");
    check::record("ntfs: listings, links, junctions and 8.3 names",
                  listings.0 == listings.1 && links.0 == links.1 && aliases.0 == aliases.1 && links.1 > 0,
                  "each directory listed as ntfs-3g lists it; links lead where they say");
    check::record("ntfs: what it can't read is refused, by name", refused.1 > 0 && refused.0 == refused.1,
                  "compressed, WOF, dedup, online-only and off-volume links are not read as zeros");

    let (blocks, bytes, hits, misses) = crate::vfs::cache_stats();
    say!("  block cache: {} blocks, {} KiB, {} hits, {} misses", blocks, bytes / 1024, hits, misses);
}

/// What the Windows drive says about itself, in terms Windows can be
/// asked for too. For the laptop, where there is no manifest.
pub fn report() {
    let Some((i, place)) = crate::vfs::windows_info() else {
        say!("  no Windows drive mounted");
        return;
    };
    say!("  Windows drive: namespace {} partition {} [{}], from block {}, {} MiB",
         place.nsid, place.partition, place.name, place.first_lba,
         place.blocks * place.block_size as u64 / (1024 * 1024));
    say!("  label [{}]  serial {:#018x} (`fsutil fsinfo ntfsinfo C:` says \"NTFS Volume Serial Number\"; `vol C:` shows {:04X}-{:04X})",
         i.label, i.serial, (i.serial >> 16) & 0xFFFF, i.serial & 0xFFFF);
    say!("  NTFS {}.{}, {} bytes a sector, {} a cluster, {} an MFT record, {} an index record, {} clusters, $MFT at cluster {}",
         i.version.0, i.version.1, i.sector_size, i.cluster_size, i.record_size, i.index_record_size,
         i.total_clusters, i.mft_lcn);
    say!("  dirty flag {}, $LogFile {}, hiberfil.sys {}",
         if i.dirty { "SET" } else { "clear" },
         match i.log_clean { Some(true) => "clean", Some(false) => "NOT clean (Fast Startup, hibernation or a crash)", None => "not judged" },
         match i.hiberfil_live { Some(true) => "LIVE (hibernated)", Some(false) => "present, not live", None => "absent or unreadable" });
    if i.log_clean == Some(false) || i.hiberfil_live == Some(true) {
        say!("  Windows wasn't fully shut down: what is read may be out of date. Shift+Shut down in Windows for a current view.");
    }

    for dir in ["\\", "\\Windows", "\\Windows\\System32", "\\Program Files", "\\Users"] {
        let names: Vec<crate::vfs::Listed> = match crate::vfs::with_windows(|fs, dev| {
            let f = fs.walk(dev, dir).ok()?;
            fs.list(dev, f).ok()
        }).flatten() {
            Some(entries) => entries.iter().map(|e| crate::vfs::Listed {
                name: e.name.clone(), short: String::new(), size: e.attr.size,
                directory: e.attr.directory, attributes: e.attr.attributes,
                created: 0, modified: 0, accessed: 0,
            }).collect(),
            None => {
                say!("  {}: not there", dir);
                continue;
            }
        };
        let shown: Vec<&str> = names.iter().take(12).map(|e| e.name.as_str()).collect();
        say!("  {} ({} entries): {}{}", dir, names.len(), shown.join(", "),
             if names.len() > shown.len() { ", ..." } else { "" });
    }

    // System files: size and SHA-256, whole and in 4 KiB pieces at four
    // offsets. On Windows, `Get-FileHash <path>` gives the whole-file
    // hash and `(Get-Item <path>).Length` the size; the pieces are for
    // when the whole differs, to say where.
    let mut hashed = 0;
    for path in ["\\Windows\\System32\\drivers\\etc\\hosts", "\\Windows\\win.ini",
                 "\\Windows\\System32\\ntdll.dll", "\\Windows\\explorer.exe",
                 "\\Windows\\System32\\kernel32.dll", "\\Windows\\System32\\notepad.exe"] {
        if hashed >= 4 {
            break;
        }
        if describe(path, true) {
            hashed += 1;
        }
    }

    // The user's own paths, from the stick - never from this source.
    if let Some(list) = crate::vfs::read("WINPATHS.TXT") {
        let text = String::from_utf8_lossy(&list);
        for line in text.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#')) {
            describe(&kernel_path(line), false);
        }
    }
}

/// A Windows path as the user writes it (`C:\Games\X`) as the kernel
/// takes it (`\Games\X`).
fn kernel_path(line: &str) -> String {
    let rest = match line.as_bytes() {
        [d, b':', ..] if d.is_ascii_alphabetic() => &line[2..],
        _ => line,
    };
    let mut s = String::from(rest.trim_end_matches(['\\', '/']));
    if !s.starts_with(['\\', '/']) {
        s.insert(0, '\\');
    }
    s
}

/// Lists a directory, or sizes and hashes a file. True if a file was read.
fn describe(path: &str, pieces: bool) -> bool {
    let Some(a) = crate::vfs::windows_attr(path) else {
        say!("  {}: not there", path);
        return false;
    };
    if a.directory {
        let entries = crate::vfs::with_windows(|fs, dev| {
            let f = fs.walk(dev, path).ok()?;
            fs.list(dev, f).ok()
        }).flatten().unwrap_or_default();
        say!("  {} ({} entries):", path, entries.len());
        for e in entries.iter().take(40) {
            say!("      {:<48} {}", e.name, if e.attr.directory { String::from("<dir>") } else { alloc::format!("{}", e.attr.size) });
        }
        return false;
    }
    match stream(path, 1024 * 1024) {
        Some((n, h, _)) => {
            say!("  {}: {} bytes, attributes {:#x}, SHA-256 {}", path, n, a.attributes, hex(&h));
            if pieces && n > 0 {
                let mut offs: Vec<u64> = alloc::vec![0, n / 3 + 123, n / 2, n.saturating_sub(4096)];
                offs.dedup();
                for off in offs {
                    let len = (4096u64).min(n - off.min(n)) as usize;
                    if let Some(c) = chunk(path, off, len) {
                        say!("      {} bytes at {}: {}", len, off, hex(&c));
                    }
                }
            }
            true
        }
        None => {
            say!("  {}: {} bytes on the drive, not readable here (the log line above says why)", path, a.size);
            false
        }
    }
}

/// FNV-1a, 64 bits: what WINREAD.EXE hashes with, being too small a
/// program to carry SHA-256.
fn fnv(bytes: &[u8]) -> u64 {
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    for &b in bytes {
        h ^= b as u64;
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    h
}

/// `WINREAD.EXE`, started from a directory of its own on the internal
/// volume with `BESIDE.DLL` next to it, reading `C:\big\fragmented.bin`
/// through `CreateFileA`, `GetFileSizeEx`, `SetFilePointerEx` and one
/// three-megabyte `ReadFile`, every change refused ERROR_WRITE_PROTECT,
/// and the library search (see the program).
///
/// Only where the internal volume is ours - the emulator - because the
/// program and the library have to be put somewhere to be found beside
/// each other, and that is a write.
fn through_win32(manifest: &str) {
    const NAME: &str = "the Windows drive through Win32: big reads, write-protected, libraries beside the program";
    let Some(line) = manifest.lines().find(|l| l.starts_with("F\tbig\\fragmented.bin\t")) else {
        check::absent(NAME, "no big\\fragmented.bin on the test volume");
        return;
    };
    let size: u64 = line.split('\t').nth(2).and_then(|s| s.parse().ok()).unwrap_or(0);
    let (Some(exe), Some(dll)) = (crate::vfs::read("WINREAD.EXE"), crate::vfs::read("MUNINN.DLL")) else {
        check::absent(NAME, "WINREAD.EXE or MUNINN.DLL is not on this disk");
        return;
    };
    let placed = crate::vfs::on_internal(|fs, dev| {
        let _ = fs.mkdir(dev, "APPDIR");
        fs.create(dev, "APPDIR\\WINREAD.EXE", &exe).is_some()
            && fs.create(dev, "APPDIR\\BESIDE.DLL", &dll).is_some()
    });
    match placed {
        None => {
            check::absent(NAME, "no volume of ours on the internal disk to put the program in");
            return;
        }
        Some(false) => {
            check::record(NAME, false, "could not put the program and its library in a directory");
            return;
        }
        Some(true) => {}
    }
    // The stretch it reads, and its hash, worked out here first.
    let (offset, length) = (157_285_623u64, 3 * 1024 * 1024usize);
    let want = match crate::vfs::open("\\big\\fragmented.bin") {
        Some(h) => {
            let mut buf = alloc::vec![0u8; length];
            let ok = crate::vfs::seek(h, offset as i64, 0).is_some()
                && crate::vfs::read_handle(h, &mut buf) == Some(length);
            crate::vfs::close(h);
            ok.then(|| fnv(&buf))
        }
        None => None,
    };
    let Some(want) = want else {
        check::record(NAME, false, "the kernel could not read the stretch itself");
        return;
    };
    let line = alloc::format!("WINREAD.EXE C:\\big\\fragmented.bin {} {} {} {:x}", size, offset, length, want);
    let slot = unsafe { crate::user::spawn_process("\\APPDIR\\WINREAD.EXE", &line) };
    let status = match slot {
        Some(slot) => {
            let began = crate::time::cycles();
            while !crate::thread::finished(slot) && crate::time::ms_since(began) < 60_000 {
                crate::thread::yield_now();
            }
            if crate::thread::finished(slot) { Some(crate::thread::status(slot)) } else { None }
        }
        None => None,
    };
    let _ = crate::vfs::on_internal(|fs, dev| {
        let _ = fs.remove(dev, "APPDIR\\WINREAD.EXE");
        let _ = fs.remove(dev, "APPDIR\\BESIDE.DLL");
        let _ = fs.remove(dev, "APPDIR");
    });
    let log = crate::serial::log_text();
    let said = log.contains("winread: all ");
    // The large library, if the test volume has one: bigger than the
    // kernel's whole heap, so loading it at all says it was not read whole
    // into the kernel - and the words checked say it landed right.
    let huge = manifest.lines().any(|l| l.starts_with("F\tbig\\huge.dll\t"));
    if huge {
        let (_, largest) = crate::heap::room();
        check::record("a 320 MB library loads from the Windows drive, read where it lies",
                      log.contains("winread: ok and every word checked is the one the file holds"),
                      "larger than the kernel heap; sections read from NTFS straight into the program's pages");
        say!("  (the kernel heap's largest free block now: {} MiB)", largest >> 20);
    } else {
        check::absent("a 320 MB library loads from the Windows drive, read where it lies", "no big\\huge.dll on the test volume");
    }
    say!("  WINREAD.EXE ended with {:?}", status);
    match status {
        Some(0) if said => check::record(NAME, true,
            "CreateFile/GetFileSizeEx/SetFilePointerEx/ReadFile on C:, changes ERROR_WRITE_PROTECT, BESIDE.DLL found, LoadLibraryW by path"),
        Some(s) if (100..=250).contains(&s) => check::record(NAME, false, "a check did not pass - its MISMATCH line says which"),
        Some(_) => check::record(NAME, false, "it did not finish its checks"),
        None => check::record(NAME, false, "it did not start, or did not finish within a minute"),
    }
}

/// The fence decision put to every case it has to refuse, with blocks
/// made up here: it must end fenced unless every condition holds.
fn the_fence_fails_closed() {
    use crate::nvme::{classify, Fence};
    let zero = [0u8; 512];
    let mut gpt = [0u8; 512];
    gpt[..8].copy_from_slice(b"EFI PART");
    let mut mbr = [0u8; 512];
    mbr[0x1BE + 4] = 0x07;
    let yes = || Some(true);
    let cases: [(&str, Fence, Fence); 9] = [
        ("all of it true", classify(512, Some(&zero), Some(&zero), Some(&zero), yes), Fence::Muninn),
        ("4 KiB blocks", classify(4096, Some(&zero), Some(&zero), Some(&zero), yes), Fence::BlockSize),
        ("block 0 unreadable", classify(512, None, Some(&zero), Some(&zero), yes), Fence::ReadFailed),
        ("last block unreadable", classify(512, Some(&zero), Some(&zero), None, yes), Fence::ReadFailed),
        ("a GPT", classify(512, Some(&zero), Some(&gpt), Some(&gpt), yes), Fence::PartitionTable),
        ("only the backup GPT", classify(512, Some(&zero), Some(&zero), Some(&gpt), yes), Fence::BackupTable),
        ("MBR partitions", classify(512, Some(&mbr), Some(&zero), Some(&zero), yes), Fence::MbrPartitions),
        ("FAT, not MUNINN", classify(512, Some(&zero), Some(&zero), Some(&zero), || Some(false)), Fence::NotMuninn),
        ("no FAT at all", classify(512, Some(&zero), Some(&zero), Some(&zero), || None), Fence::NotMuninn),
    ];
    let mut wrong = 0;
    for (what, got, want) in cases.iter() {
        if got != want {
            say!("  WRONG fence decision for {}: {:?}, wanted {:?}", what, got, want);
            wrong += 1;
        }
    }
    check::record("the NVMe write fence fails closed", wrong == 0,
                  "unfenced only for a MUNINN FAT32 volume from block 0 with no partition table, read whole");
}

/// On a disk that is somebody else's but for one partition: the driver
/// lets a write through to that partition and to no other block. Asked of
/// the function `start` asks, so nothing is sent to find out - on the
/// laptop the blocks outside are Windows.
fn the_partition_is_all_that_opens() {
    const NAME: &str = "on a disk with a partition table, only Muninn's partition can be written";
    let Some(nvme) = crate::nvme::disk() else {
        check::absent(NAME, "no NVMe disk");
        return;
    };
    let Some(own) = nvme.own() else {
        check::absent(NAME, "no disk here has a partition of Muninn's type");
        return;
    };
    let Some(ns) = nvme.namespace(own.nsid) else {
        check::record(NAME, false, "the partition is on a namespace the driver does not have");
        return;
    };
    let len = own.end - own.first;
    let mut wrong = 0u32;
    let mut expect = |lba: u64, blocks: u64, allowed: bool, what: &str| {
        if nvme.write_allowed(own.nsid, lba, blocks) != allowed {
            say!("  WRONG: {} blocks at {} ({}) would be {}", blocks, lba, what,
                 if allowed { "refused" } else { "ALLOWED" });
            wrong += 1;
        }
    };
    expect(own.first, 1, true, "its first block");
    expect(own.end - 1, 1, true, "its last block");
    expect(own.first, len.min(65536), true, "a long write from its start");
    expect(own.end - len.min(65536), len.min(65536), true, "a long write to its end");
    expect(own.first + len / 2, 8, true, "its middle");
    expect(0, 1, false, "block 0");
    expect(1, 1, false, "the table's header");
    expect(2, 32, false, "the table's entries");
    expect(ns.max_lba - 1, 1, false, "the second header");
    expect(ns.max_lba - 33, 32, false, "the second entries");
    expect(own.first - 1, 1, false, "the block before it");
    expect(own.first - 1, 2, false, "a write that starts one block early");
    expect(own.end - 1, 2, false, "a write that runs one block over");
    expect(own.end, 1, false, "the block after it");
    expect(own.first, len + 1, false, "all of it and one more");
    expect(own.first, 0, false, "a write of nothing");
    expect(u64::MAX - 3, 8, false, "a block number that wraps");
    // Every other partition the table names, end to end.
    let mut others = 0;
    if let Ok(table) = crate::gpt::read(ns.block_size, ns.max_lba, &mut |lba, into| nvme.read_ns(own.nsid, lba, into)) {
        for p in table.partitions.iter().filter(|p| p.first != own.first) {
            expect(p.first, 1, false, "another partition's first block");
            expect(p.last, 1, false, "another partition's last block");
            expect(p.first + p.blocks() / 2, 1, false, "another partition's middle");
            others += 1;
        }
    }
    // And the whole disk at even steps: allowed exactly inside.
    let step = (ns.max_lba / 4096).max(1);
    let mut at = 0;
    while at < ns.max_lba {
        expect(at, 1, at >= own.first && at < own.end, "a block of the disk, stepped through");
        at += step;
    }
    let reason = nvme.fence_reason(own.nsid);
    say!("  namespace {}: blocks {} to {} are Muninn's ({} MiB); {} other partitions and the table refused",
         own.nsid, own.first, own.end - 1, len * ns.block_size as u64 >> 20, others);
    check::record(NAME, wrong == 0 && reason == crate::nvme::Fence::Partition && others > 0,
                  "inside allowed; the table, every other partition, a block either side and a write across the edge refused");
}

/// What the boot decided for each namespace, said again, and held to the
/// rule: writable exactly when the decision was "Muninn's".
fn the_boot_decided_every_namespace() {
    let Some(nvme) = crate::nvme::disk() else {
        check::absent("every NVMe namespace has a fence decision", "no NVMe disk");
        return;
    };
    let mut right = true;
    for ns in nvme.namespaces() {
        let reason = nvme.fence_reason(ns.nsid);
        let writable = nvme.write_allowed(ns.nsid, 0, 1);
        say!("  namespace {}: {} - {}", ns.nsid, if writable { "writable" } else { "fenced" }, reason.why());
        right &= reason != crate::nvme::Fence::Undecided
            && writable == (reason == crate::nvme::Fence::Muninn);
    }
    check::record("every NVMe namespace has a fence decision", right,
                  "decided at bring-up; writable exactly where the decision was Muninn's own volume");
}
