//! Runs the kernel's NTFS reader on this computer, against volume images
//! in files.
//!
//! The reader is `kernel/src/ntfs.rs` and this builds *that file*, the
//! way `fatcheck` builds the FAT driver: a copy would drift, and a bug
//! that only exists in the copy is worse than no harness at all.
//!
//!     cargo test -p ntfscheck                        unit tests, no image needed
//!     cargo run -p ntfscheck --release -- verify IMG MANIFEST [--sector 4096]
//!     cargo run -p ntfscheck -- list IMG [PATH]
//!     cargo run -p ntfscheck -- cat IMG PATH
//!     cargo run -p ntfscheck -- stat IMG PATH
//!     cargo run -p ntfscheck -- tear IMG OUT PATH    copy IMG to OUT with PATH's record torn
//!     cargo run -p ntfscheck --release -- fuzz IMG [ROUNDS]
//!
//! The images come from `mkimage.sh` (run it in WSL), which builds a
//! volume with mkntfs, fills it through ntfs-3g, and writes a manifest of
//! what ntfs-3g reads back. `verify` checks this reader against that
//! manifest: two independent implementations agreeing on one image. Every
//! image is a file opened read-only; nothing here touches a real disk.
extern crate alloc;

#[path = "../../../kernel/src/ntfs.rs"]
#[allow(dead_code)]
mod ntfs;

#[path = "../../../kernel/src/wof.rs"]
#[allow(dead_code)]
mod wof;
#[path = "../../../kernel/src/gpt.rs"]
#[allow(dead_code)]
mod gpt;

#[path = "../../../kernel/src/crypto.rs"]
#[allow(dead_code)]
mod crypto;

use ntfs::{Error, Ntfs, Sectors};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::process::ExitCode;

/// A volume image in a file, opened read-only, with optional patched
/// bytes laid over it (for the corruption runs) so the file itself is
/// never changed.
struct Image {
    file: File,
    sector: u32,
    sectors: u64,
    patches: HashMap<u64, u8>,
}

impl Image {
    fn open(path: &str, sector: u32) -> Image {
        let file = File::open(path).unwrap_or_else(|e| panic!("{}: {}", path, e));
        let len = file.metadata().unwrap().len();
        Image { file, sector, sectors: len / sector as u64, patches: HashMap::new() }
    }
}

impl Sectors for Image {
    fn read(&mut self, lba: u64, into: &mut [u8]) -> bool {
        let ss = self.sector as u64;
        assert!(!into.is_empty() && into.len() as u64 % ss == 0, "read of {} bytes", into.len());
        let n = into.len() as u64 / ss;
        if lba.checked_add(n).map_or(true, |e| e > self.sectors) {
            return false;
        }
        let at = lba * ss;
        if self.file.seek(SeekFrom::Start(at)).is_err() || self.file.read_exact(into).is_err() {
            return false;
        }
        if !self.patches.is_empty() {
            for (i, b) in into.iter_mut().enumerate() {
                if let Some(p) = self.patches.get(&(at + i as u64)) {
                    *b = *p;
                }
            }
        }
        true
    }
    fn sector_size(&self) -> u32 {
        self.sector
    }
    fn sectors(&self) -> u64 {
        self.sectors
    }
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{:02x}", x)).collect()
}

/// One manifest record.
#[derive(Debug)]
enum Line {
    Dir(String),
    File(String, u64, String),
    Link(String, String),
    Chunk(String, u64, u64, String),
    Refuse(String, String),
    Short(String, String),
}

fn parse_manifest(text: &str) -> Vec<Line> {
    let mut out = Vec::new();
    for (i, l) in text.lines().enumerate() {
        if l.is_empty() || l.starts_with('#') {
            continue;
        }
        let f: Vec<&str> = l.split('\t').collect();
        let bad = || -> ! { panic!("manifest line {}: {:?}", i + 1, l) };
        let s = |k: usize| f.get(k).map(|x| x.to_string()).unwrap_or_else(|| bad());
        let n = |k: usize| f.get(k).and_then(|x| x.parse::<u64>().ok()).unwrap_or_else(|| bad());
        out.push(match f[0] {
            "D" => Line::Dir(s(1)),
            "F" => Line::File(s(1), n(2), s(3)),
            "R" => Line::Link(s(1), s(2)),
            "C" => Line::Chunk(s(1), n(2), n(3), s(4)),
            "X" => Line::Refuse(s(1), s(2)),
            "S" => Line::Short(s(1), s(2)),
            _ => bad(),
        });
    }
    out
}

fn parent(p: &str) -> (&str, &str) {
    match p.rfind('\\') {
        Some(i) => (&p[..i], &p[i + 1..]),
        None => ("", p),
    }
}

fn join(a: &str, b: &str) -> String {
    if a.is_empty() {
        b.to_string()
    } else {
        format!("{}\\{}", a, b)
    }
}

fn print_info(fs: &Ntfs) {
    let i = fs.info();
    println!(
        "volume {:?} serial {:016x} NTFS {}.{}: {}-byte sectors, {}-byte clusters, {} clusters, \
         {}-byte records ({} in the MFT at LCN {}), {}-byte index records, dirty {}, log clean {:?}, hiberfil live {:?}",
        i.label,
        i.serial,
        i.version.0,
        i.version.1,
        i.sector_size,
        i.cluster_size,
        i.total_clusters,
        i.record_size,
        fs.record_count(),
        i.mft_lcn,
        i.index_record_size,
        i.dirty,
        i.log_clean,
        i.hiberfil_live
    );
}

/// Streams a whole file through open + read in odd-sized pieces, so
/// reads start and end at every kind of offset, and hashes it.
fn hash_file(fs: &mut Ntfs, dev: &mut Image, file: u64) -> Result<(u64, String, usize), Error> {
    let s = fs.open(dev, file)?;
    let mut buf = vec![0u8; (1 << 20) + 7];
    let mut h = crypto::Sha256::default();
    let mut off = 0u64;
    loop {
        let n = fs.read(dev, &s, off, &mut buf)?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
        off += n as u64;
    }
    Ok((off, hex(&h.finish()), s.runs()))
}

fn verify(img: &str, manifest: &str, sector: u32) -> ExitCode {
    let text = std::fs::read_to_string(manifest).unwrap_or_else(|e| panic!("{}: {}", manifest, e));
    let lines = parse_manifest(&text);
    let mut dev = Image::open(img, sector);
    let mut fs = match Ntfs::mount(&mut dev) {
        Ok(f) => f,
        Err(e) => {
            println!("mount: {:?}", e);
            return ExitCode::FAILURE;
        }
    };
    print_info(&fs);
    let mut bad: Vec<String> = Vec::new();
    let mut counts: BTreeMap<&str, usize> = BTreeMap::new();
    let start = std::time::Instant::now();

    // What each directory should hold, from the manifest.
    let mut children: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut dirs: BTreeSet<String> = BTreeSet::new();
    dirs.insert(String::new());
    for l in &lines {
        let p = match l {
            Line::Dir(p) => {
                dirs.insert(p.clone());
                p
            }
            Line::File(p, ..) | Line::Link(p, _) | Line::Refuse(p, _) => p,
            _ => continue,
        };
        let (dir, name) = parent(p);
        children.entry(dir.to_string()).or_default().insert(name.to_string());
    }

    macro_rules! check {
        ($kind:expr, $path:expr, $res:expr) => {{
            *counts.entry($kind).or_default() += 1;
            if let Err(why) = $res {
                bad.push(format!("{} {}: {}", $kind, $path, why));
            }
        }};
    }

    for l in &lines {
        match l {
            Line::Dir(p) => check!("D", p, (|| -> Result<(), String> {
                let f = fs.walk(&mut dev, p).map_err(|e| format!("walk: {:?}", e))?;
                let a = fs.stat(&mut dev, f).map_err(|e| format!("stat: {:?}", e))?;
                if !a.directory || a.attributes & 0x10 == 0 {
                    return Err(format!("not a directory: {:?}", a));
                }
                Ok(())
            })()),
            Line::File(p, size, sha) => check!("F", p, (|| -> Result<(), String> {
                let f = fs.walk(&mut dev, p).map_err(|e| format!("walk: {:?}", e))?;
                let a = fs.stat(&mut dev, f).map_err(|e| format!("stat: {:?}", e))?;
                if a.directory || a.size != *size {
                    return Err(format!("stat says size {} directory {}, manifest {}", a.size, a.directory, size));
                }
                let (n, h, runs) = hash_file(&mut fs, &mut dev, f).map_err(|e| format!("read: {:?}", e))?;
                if n != *size || h != *sha {
                    return Err(format!("read {} bytes hashing {}, manifest {} {}", n, h, size, sha));
                }
                if runs > 100 {
                    println!("  {}: {} runs", p, runs);
                }
                // The same file by an upper-cased path: case-insensitive
                // lookup through the volume's $UpCase.
                let upper: String = p
                    .chars()
                    .map(|c| {
                        let mut u = c.to_uppercase();
                        match (u.next(), u.next()) {
                            (Some(x), None) if (x as u32) < 0x10000 => x,
                            _ => c,
                        }
                    })
                    .collect();
                let g = fs.walk(&mut dev, &upper).map_err(|e| format!("walk {:?}: {:?}", upper, e))?;
                if g != f {
                    return Err(format!("{:?} is {:x}, not {:x}", upper, g, f));
                }
                Ok(())
            })()),
            Line::Chunk(p, off, len, sha) => check!("C", format!("{}@{}+{}", p, off, len), (|| -> Result<(), String> {
                let f = fs.walk(&mut dev, p).map_err(|e| format!("walk: {:?}", e))?;
                let s = fs.open(&mut dev, f).map_err(|e| format!("open: {:?}", e))?;
                let mut buf = vec![0u8; *len as usize + 4096];
                let n = fs.read(&mut dev, &s, *off, &mut buf[..*len as usize]).map_err(|e| format!("read: {:?}", e))?;
                let h = hex(&crypto::sha256(&buf[..n]));
                if n as u64 != *len || h != *sha {
                    return Err(format!("read {} bytes hashing {}", n, h));
                }
                // Past the end reads nothing; a read crossing the end is clipped.
                let tail = fs.read(&mut dev, &s, s.size(), &mut buf).map_err(|e| format!("read at end: {:?}", e))?;
                if tail != 0 {
                    return Err(format!("read at the end returned {}", tail));
                }
                Ok(())
            })()),
            Line::Link(p, target) => check!("R", p, (|| -> Result<(), String> {
                let f = fs.walk(&mut dev, p).map_err(|e| format!("walk: {:?}", e))?;
                let t = fs.walk(&mut dev, target).map_err(|e| format!("walk target: {:?}", e))?;
                if f != t {
                    return Err(format!("lands on {:x}, target is {:x}", f, t));
                }
                // The link itself, not followed, is a reparse point.
                let (d, name) = parent(p);
                let dir = fs.walk(&mut dev, d).map_err(|e| format!("walk parent: {:?}", e))?;
                let own = fs.lookup(&mut dev, dir, name).map_err(|e| format!("lookup: {:?}", e))?;
                let a = fs.stat(&mut dev, own).map_err(|e| format!("stat: {:?}", e))?;
                if a.reparse_tag == 0 || a.attributes & 0x400 == 0 {
                    return Err(format!("not a reparse point: {:?}", a));
                }
                // Through a directory link, every child resolves to the
                // target's child.
                if dirs.contains(target) {
                    for c in children.get(target).into_iter().flatten() {
                        let via = fs.walk(&mut dev, &join(p, c)).map_err(|e| format!("walk via {}: {:?}", c, e))?;
                        let direct = fs.walk(&mut dev, &join(target, c)).map_err(|e| format!("walk {}: {:?}", c, e))?;
                        if via != direct {
                            return Err(format!("{} via the link is {:x}, directly {:x}", c, via, direct));
                        }
                    }
                }
                Ok(())
            })()),
            Line::Refuse(p, reason) => check!("X", p, (|| -> Result<(), String> {
                let want = match reason.as_str() {
                    "WOF" => "WOF",
                    "dedup" => "dedup",
                    "OneDrive" => "OneDrive",
                    "compressed" => "compressed",
                    "offvolume" => "off this volume",
                    "EFS" => "EFS",
                    r => return Err(format!("unknown reason {}", r)),
                };
                let r = fs.walk(&mut dev, p).and_then(|f| fs.open(&mut dev, f).map(|_| ()));
                match r {
                    Err(Error::Unsupported(s)) if s.contains(want) => Ok(()),
                    other => Err(format!("expected Unsupported({:?}), got {:?}", want, other.err())),
                }
            })()),
            Line::Short(p, dos) => check!("S", p, (|| -> Result<(), String> {
                let (d, name) = parent(p);
                let dir = fs.walk(&mut dev, d).map_err(|e| format!("walk parent: {:?}", e))?;
                let a = fs.lookup(&mut dev, dir, name).map_err(|e| format!("lookup long: {:?}", e))?;
                let b = fs.lookup(&mut dev, dir, dos).map_err(|e| format!("lookup short: {:?}", e))?;
                if a != b {
                    return Err(format!("short name is {:x}, long {:x}", b, a));
                }
                let l = fs.list(&mut dev, dir).map_err(|e| format!("list: {:?}", e))?;
                match l.iter().find(|e| e.name == name) {
                    Some(e) if e.short.as_deref() == Some(dos.as_str()) => Ok(()),
                    Some(e) => Err(format!("list gives short name {:?}", e.short)),
                    None => Err("not in the listing".into()),
                }
            })()),
        }
    }

    // Every directory's listing against the manifest, names case-exact,
    // and every listed entry looked up and stat'ed.
    for d in &dirs {
        check!("L", if d.is_empty() { "\\" } else { d.as_str() }, (|| -> Result<(), String> {
            let f = fs.walk(&mut dev, d).map_err(|e| format!("walk: {:?}", e))?;
            let l = fs.list(&mut dev, f).map_err(|e| format!("list: {:?}", e))?;
            if l.len() > 100 {
                let (levels, nodes) = fs.index_shape(&mut dev, f).map_err(|e| format!("index shape: {:?}", e))?;
                println!("  {}: {} entries, index {} levels, {} INDX nodes", d, l.len(), levels, nodes);
            }
            let got: BTreeSet<String> = l.iter().map(|e| e.name.clone()).collect();
            let want = children.get(d).cloned().unwrap_or_default();
            if got.len() != l.len() {
                return Err("a name listed twice".into());
            }
            if got != want {
                let extra: Vec<_> = got.difference(&want).collect();
                let missing: Vec<_> = want.difference(&got).collect();
                return Err(format!("extra {:?}, missing {:?}", extra, missing));
            }
            for e in &l {
                let r = fs.lookup(&mut dev, f, &e.name).map_err(|x| format!("lookup {:?}: {:?}", e.name, x))?;
                if r != e.attr.file {
                    return Err(format!("{:?} lists as {:x}, looks up as {:x}", e.name, e.attr.file, r));
                }
                let a = fs.stat(&mut dev, r).map_err(|x| format!("stat {:?}: {:?}", e.name, x))?;
                if a.directory != e.attr.directory {
                    return Err(format!("{:?}: listing and stat disagree on directory", e.name));
                }
            }
            Ok(())
        })());
    }

    // Hard links: every name of one file is the same record, with the
    // record's link count.
    let mut by_hash: BTreeMap<(&str, u64), Vec<&str>> = BTreeMap::new();
    for l in &lines {
        if let Line::File(p, size, sha) = l {
            if p.starts_with("links\\") {
                by_hash.entry((sha.as_str(), *size)).or_default().push(p);
            }
        }
    }
    for names in by_hash.values().filter(|v| v.len() > 1) {
        check!("H", names.join(" = "), (|| -> Result<(), String> {
            let mut refs = BTreeSet::new();
            for p in names {
                let f = fs.walk(&mut dev, p).map_err(|e| format!("walk {}: {:?}", p, e))?;
                let a = fs.stat(&mut dev, f).map_err(|e| format!("stat {}: {:?}", p, e))?;
                if a.links as usize != names.len() {
                    return Err(format!("{} has {} links", p, a.links));
                }
                refs.insert(f);
            }
            if refs.len() != 1 {
                return Err(format!("{} different files", refs.len()));
            }
            Ok(())
        })());
    }

    // A stale reference: the right record with the wrong sequence number.
    check!("Q", "stale reference", (|| -> Result<(), String> {
        let f = fs.walk(&mut dev, "readme.txt").map_err(|e| format!("walk: {:?}", e))?;
        let stale = f.wrapping_add(1 << 48);
        match fs.stat(&mut dev, stale) {
            Err(Error::NotFound) => Ok(()),
            r => Err(format!("stat of a stale reference gave {:?}", r)),
        }
    })());
    check!("Q", "missing name", (|| -> Result<(), String> {
        match fs.walk(&mut dev, "nested\\no such file") {
            Err(Error::NotFound) => Ok(()),
            r => Err(format!("{:?}", r)),
        }
    })());
    check!("Q", "file as directory", (|| -> Result<(), String> {
        match fs.walk(&mut dev, "readme.txt\\x") {
            Err(Error::NotADirectory) => Ok(()),
            r => Err(format!("{:?}", r)),
        }
    })());
    check!("Q", "open directory", (|| -> Result<(), String> {
        let f = fs.walk(&mut dev, "nested").map_err(|e| format!("walk: {:?}", e))?;
        match fs.open(&mut dev, f) {
            Err(Error::IsADirectory) => Ok(()),
            r => Err(format!("{:?}", r.err())),
        }
    })());

    for (k, n) in &counts {
        print!("{} {}  ", k, n);
    }
    println!("in {:.1}s", start.elapsed().as_secs_f64());
    for b in &bad {
        println!("MISMATCH {}", b);
    }
    println!("{} mismatches", bad.len());
    if bad.is_empty() {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

fn mount(img: &str) -> (Image, Ntfs) {
    let mut dev = Image::open(img, 512);
    let fs = Ntfs::mount(&mut dev).unwrap_or_else(|e| {
        eprintln!("mount: {:?}", e);
        std::process::exit(1)
    });
    (dev, fs)
}

fn list(img: &str, path: &str) {
    let (mut dev, mut fs) = mount(img);
    print_info(&fs);
    let d = fs.walk(&mut dev, path).expect("walk");
    for e in fs.list(&mut dev, d).expect("list") {
        println!(
            "{:>12} {:08x} {:016x} {}{}{}",
            if e.attr.directory { "<dir>".to_string() } else { e.attr.size.to_string() },
            e.attr.attributes,
            e.attr.file,
            e.name,
            e.short.map(|s| format!("  [{}]", s)).unwrap_or_default(),
            if e.attr.reparse_tag != 0 { format!("  reparse {:08x}", e.attr.reparse_tag) } else { String::new() }
        );
    }
}

/// Writes a file to standard output, read in pieces of `piece` bytes
/// (1 MiB unless given) - 131072 reads it as the kernel's block cache
/// does, one aligned 128 KiB block at a time.
fn cat(img: &str, path: &str, piece: usize) {
    use std::io::Write;
    let (mut dev, mut fs) = mount(img);
    let f = fs.walk(&mut dev, path).expect("walk");
    let s = fs.open(&mut dev, f).expect("open");
    let mut buf = vec![0u8; piece.max(1)];
    let mut off = 0;
    let out = std::io::stdout();
    let mut out = out.lock();
    loop {
        let n = fs.read(&mut dev, &s, off, &mut buf).expect("read");
        if n == 0 {
            break;
        }
        out.write_all(&buf[..n]).unwrap();
        off += n as u64;
    }
}

fn stat(img: &str, path: &str) {
    let (mut dev, mut fs) = mount(img);
    let f = fs.walk(&mut dev, path).expect("walk");
    println!("{:#?}", fs.stat(&mut dev, f));
    match fs.open(&mut dev, f) {
        Ok(s) => println!(
            "stream: size {} initialized {} runs {} resident {} extension records {:?}",
            s.size(),
            s.initialized(),
            s.runs(),
            s.resident(),
            fs.extensions(&mut dev, f)
        ),
        Err(e) => println!("open: {:?}", e),
    }
}

/// Copies IMG to OUT with one byte at the end of the first 512-byte
/// stride of PATH's MFT record changed, so its fixup no longer matches:
/// what a torn write looks like.
fn tear(img: &str, out: &str, path: &str) {
    let (mut dev, mut fs) = mount(img);
    let f = fs.walk(&mut dev, path).expect("walk");
    let i = fs.info().clone();
    let at = i.mft_lcn * i.cluster_size as u64 + (f & 0xFFFF_FFFF_FFFF) * i.record_size as u64;
    let mut bytes = std::fs::read(img).unwrap();
    assert_eq!(&bytes[at as usize..at as usize + 4], b"FILE", "record not in the $MFT's first run");
    bytes[at as usize + 510] ^= 0x5A;
    std::fs::write(out, bytes).unwrap();
    println!("tore record {} at byte {}", f & 0xFFFF_FFFF_FFFF, at);
}

/// A tiny deterministic generator, so a failing round can be replayed.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn below(&mut self, n: u64) -> u64 {
        self.next() % n.max(1)
    }
}

/// Visits everything reachable from the root: lists every directory,
/// stats and opens every file and reads a little of it. Bounded, since a
/// corrupt image can make a directory list itself.
fn walk_all(fs: &mut Ntfs, dev: &mut Image) -> (usize, usize) {
    let mut ok = 0;
    let mut errs = 0;
    let mut todo = vec![fs.root()];
    let mut seen = BTreeSet::new();
    let mut buf = vec![0u8; 65536];
    while let Some(d) = todo.pop() {
        if !seen.insert(d) || seen.len() > 5000 {
            continue;
        }
        let l = match fs.list(dev, d) {
            Ok(l) => l,
            Err(_) => {
                errs += 1;
                continue;
            }
        };
        for e in l {
            let _ = fs.lookup(dev, d, &e.name);
            match fs.stat(dev, e.attr.file) {
                Ok(a) if a.directory => todo.push(e.attr.file),
                Ok(_) => match fs.open(dev, e.attr.file) {
                    Ok(s) => {
                        let mid = s.size() / 2;
                        if fs.read(dev, &s, 0, &mut buf).is_ok() && fs.read(dev, &s, mid, &mut buf).is_ok() {
                            ok += 1;
                        } else {
                            errs += 1;
                        }
                    }
                    Err(_) => errs += 1,
                },
                Err(_) => errs += 1,
            }
        }
    }
    for p in ["links\\junction\\target.txt", "links\\dirlink", "links\\rel symlink.bin"] {
        let _ = fs.walk(dev, p);
    }
    (ok, errs)
}

/// Rounds of random byte changes in the $MFT records in use and the
/// first 32 MiB of the volume, each followed by a mount and a walk of everything. Counts
/// what still reads and what is refused; any panic is a bug.
fn fuzz(img: &str, rounds: u64) -> ExitCode {
    let (_, fs) = mount(img);
    let i = fs.info().clone();
    let mft = i.mft_lcn * i.cluster_size as u64;
    let mft_len = fs.record_count() * i.record_size as u64;
    let mut rng = Rng(0x9E37_79B9_7F4A_7C15);
    let mut panics = 0;
    for round in 0..rounds {
        let mut dev = Image::open(img, 512);
        let flips = 1 + rng.below(64);
        for _ in 0..flips {
            // Half the changes go into the records in use (the first few
            // thousand on these images, and often the first hundred: the
            // metafiles and directories), the rest anywhere in the first
            // 32 MiB, where the directories' index records are.
            let at = if rng.below(2) == 0 {
                let rs = i.record_size as u64;
                let span = if rng.below(2) == 0 { 100 } else { 2300 };
                mft + rng.below((mft_len / rs).min(span)) * rs + rng.below(0x1C0)
            } else {
                rng.below(32 << 20)
            };
            // Leave the fixup bytes alone half the time, so the change
            // reaches the parser instead of being caught as torn.
            let at = if at % 512 >= 510 && rng.below(2) == 0 { at - 8 } else { at };
            dev.patches.insert(at, rng.next() as u8);
        }
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| match Ntfs::mount(&mut dev) {
            Ok(mut fs) => {
                let (ok, errs) = walk_all(&mut fs, &mut dev);
                format!("mounted, {} files read, {} refused", ok, errs)
            }
            Err(e) => format!("mount: {:?}", e),
        }));
        match r {
            Ok(s) => {
                if round % 50 == 0 {
                    println!("round {}: {} flips: {}", round, flips, s);
                }
            }
            Err(_) => {
                panics += 1;
                println!("round {}: PANIC", round);
            }
        }
    }
    println!("{} rounds, {} panics", rounds, panics);
    if panics == 0 {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

/// The emulator's partitioned test disk (tools/mkntfsdisk.py), read the
/// way the kernel reads the laptop's: the table through `gpt.rs`, then the
/// Basic Data partition mounted as NTFS through a window on the disk -
/// and nothing else opened.
fn gpt_disk(path: &str) -> ExitCode {
    let mut disk = Image::open(path, 512);
    let blocks = disk.sectors;
    let table = match gpt::read(512, blocks, &mut |lba, into| disk.read(lba, into)) {
        Ok(t) => t,
        Err(e) => {
            eprintln!("{}: {}", path, e);
            return ExitCode::FAILURE;
        }
    };
    for p in &table.partitions {
        println!("partition {}: {:?} {} {}..{} [{}]", p.index + 1, p.role, gpt::guid_text(&p.type_guid),
                 p.first, p.last, p.name);
    }
    let Some(p) = table.partitions.iter().find(|p| p.role == gpt::Role::BasicData) else {
        eprintln!("no Basic Data partition");
        return ExitCode::FAILURE;
    };
    struct Window<'a> { disk: &'a mut Image, first: u64, blocks: u64 }
    impl Sectors for Window<'_> {
        fn read(&mut self, lba: u64, into: &mut [u8]) -> bool {
            let n = into.len() as u64 / 512;
            if lba.checked_add(n).map_or(true, |e| e > self.blocks) {
                return false;
            }
            self.disk.read(self.first + lba, into)
        }
        fn sector_size(&self) -> u32 { 512 }
        fn sectors(&self) -> u64 { self.blocks }
    }
    let mut w = Window { disk: &mut disk, first: p.first, blocks: p.blocks() };
    match Ntfs::mount(&mut w) {
        Ok(fs) => {
            println!("partition {} mounts: [{}] serial {:016x}", p.index + 1, fs.info().label, fs.info().serial);
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("partition {} does not mount: {:?}", p.index + 1, e);
            ExitCode::FAILURE
        }
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let a = |i: usize| args.get(i).map(String::as_str);
    match (a(0), a(1), a(2)) {
        (Some("verify"), Some(img), Some(man)) => {
            let sector = match (a(3), a(4)) {
                (Some("--sector"), Some(n)) => n.parse().expect("sector size"),
                _ => 512,
            };
            verify(img, man, sector)
        }
        (Some("list"), Some(img), p) => {
            list(img, p.unwrap_or(""));
            ExitCode::SUCCESS
        }
        (Some("cat"), Some(img), Some(p)) => {
            let piece = args.get(3).and_then(|n| n.parse().ok()).unwrap_or(1 << 20);
            cat(img, p, piece);
            ExitCode::SUCCESS
        }
        (Some("stat"), Some(img), Some(p)) => {
            stat(img, p);
            ExitCode::SUCCESS
        }
        (Some("tear"), Some(img), Some(out)) => {
            tear(img, out, a(3).expect("PATH"));
            ExitCode::SUCCESS
        }
        (Some("fuzz"), Some(img), n) => fuzz(img, n.map_or(500, |n| n.parse().expect("rounds"))),
        (Some("gpt"), Some(disk), _) => gpt_disk(disk),
        _ => {
            eprintln!("usage: ntfscheck verify IMG MANIFEST [--sector N] | list IMG [PATH] | cat IMG PATH | stat IMG PATH | tear IMG OUT PATH | fuzz IMG [ROUNDS] | gpt DISK");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests;
