//! Runs the kernel's FAT32 driver on this computer, against disk images
//! in memory or in files.
//!
//! The driver is `kernel/src/fat.rs` and this builds *that file*, the
//! same way `amlcheck` builds the AML walker: a copy would drift, and a
//! bug that only exists in the copy is worse than no harness at all.
//!
//!     cargo test -p fatcheck                       the unit tests and the scenario, in memory
//!     cargo run -p fatcheck -- format IMG [MiB] [sectors-per-cluster]
//!     cargo run -p fatcheck -- make IMG [MiB]      a volume as the kernel makes one for itself
//!     cargo run -p fatcheck -- scenario IMG        long names made, renamed and deleted on IMG
//!     cargo run -p fatcheck -- inplace IMG         files written at offsets, grown and cut where they lie
//!     cargo run -p fatcheck -- poke IMG            changes inside an image mtools made (see below)
//!     cargo run -p fatcheck -- list IMG            every file, recursively: long name, alias, size
//!
//! The point of the file modes is the second opinion. An image this
//! writes is checked with `fsck.fat -n` and listed with `mdir -/` from
//! dosfstools and mtools, which are independent implementations; an
//! image those tools wrote is listed by this one. Agreement both ways is
//! what says the long names are VFAT's and not merely self-consistent.
//! Nothing here touches a real disk: every image is a file or a buffer.
extern crate alloc;

#[macro_export]
macro_rules! serial_println {
    ($($t:tt)*) => { eprintln!($($t)*) };
}

#[path = "../../../kernel/src/fat.rs"]
#[allow(dead_code)]
mod fat;

#[path = "../../../kernel/src/journal.rs"]
#[allow(dead_code)]
mod journal;

#[path = "../../../kernel/src/pages.rs"]
#[allow(dead_code)]
mod pages;

#[path = "../../../kernel/src/sysman.rs"]
#[allow(dead_code)]
mod sysman;

use fat::{Blocks, Fat};

/// A disk that is a vector of bytes.
struct Image {
    bytes: Vec<u8>,
    writes: usize,
    /// Commands a device would see: a read, a write, or a run of
    /// sectors written as one (`write_many`, as a stick does it).
    commands: usize,
}

impl Blocks for Image {
    fn read(&mut self, lba: u64, into: &mut [u8]) -> bool {
        let at = lba as usize * 512;
        if at + into.len() > self.bytes.len() {
            return false;
        }
        into.copy_from_slice(&self.bytes[at..at + into.len()]);
        self.commands += 1;
        true
    }
    fn write(&mut self, lba: u64, from: &[u8]) -> bool {
        let at = lba as usize * 512;
        if at + from.len() > self.bytes.len() {
            return false;
        }
        self.bytes[at..at + from.len()].copy_from_slice(from);
        self.writes += 1;
        self.commands += 1;
        true
    }
    /// One command per 64 KiB, as the stick's driver issues them.
    fn write_many(&mut self, lba: u64, from: &[u8]) -> bool {
        let at = lba as usize * 512;
        if from.len() % 512 != 0 || at + from.len() > self.bytes.len() {
            return false;
        }
        self.bytes[at..at + from.len()].copy_from_slice(from);
        self.writes += from.len() / 512;
        self.commands += from.len().div_ceil(64 * 1024);
        true
    }
    fn block_size(&self) -> u32 {
        512
    }
}

/// A blank FAT32 volume, laid out the way Windows lays one out: 32
/// reserved sectors, FSInfo at 1, the backup boot sector at 6, two
/// copies of the table, the root at cluster 2.
fn format(mib: usize, spc: u8, label: &str) -> Vec<u8> {
    let total = mib * 1024 * 1024 / 512;
    let reserved = 32usize;
    let spc_n = spc as usize;
    let fat_sectors = ((total - reserved) / spc_n + 2).div_ceil(128);
    let clusters = (total - reserved - 2 * fat_sectors) / spc_n;
    let mut img = vec![0u8; total * 512];
    let mut bs = [0u8; 512];
    bs[0..3].copy_from_slice(&[0xEB, 0x58, 0x90]);
    bs[3..11].copy_from_slice(b"MSWIN4.1");
    bs[11..13].copy_from_slice(&512u16.to_le_bytes());
    bs[13] = spc;
    bs[14..16].copy_from_slice(&(reserved as u16).to_le_bytes());
    bs[16] = 2;
    bs[21] = 0xF8;
    bs[24..26].copy_from_slice(&63u16.to_le_bytes());
    bs[26..28].copy_from_slice(&255u16.to_le_bytes());
    bs[32..36].copy_from_slice(&(total as u32).to_le_bytes());
    bs[36..40].copy_from_slice(&(fat_sectors as u32).to_le_bytes());
    bs[44..48].copy_from_slice(&2u32.to_le_bytes());
    bs[48..50].copy_from_slice(&1u16.to_le_bytes());
    bs[50..52].copy_from_slice(&6u16.to_le_bytes());
    bs[64] = 0x80;
    bs[66] = 0x29;
    bs[67..71].copy_from_slice(&0x1234_5678u32.to_le_bytes());
    let mut l = [b' '; 11];
    l[..label.len()].copy_from_slice(label.as_bytes());
    bs[71..82].copy_from_slice(&l);
    bs[82..90].copy_from_slice(b"FAT32   ");
    bs[510] = 0x55;
    bs[511] = 0xAA;
    img[0..512].copy_from_slice(&bs);
    img[6 * 512..7 * 512].copy_from_slice(&bs);
    let mut fsi = [0u8; 512];
    fsi[0..4].copy_from_slice(&0x4161_5252u32.to_le_bytes());
    fsi[484..488].copy_from_slice(&0x6141_7272u32.to_le_bytes());
    fsi[488..492].copy_from_slice(&(clusters as u32 - 1).to_le_bytes());
    fsi[492..496].copy_from_slice(&3u32.to_le_bytes());
    fsi[508..512].copy_from_slice(&0xAA55_0000u32.to_le_bytes());
    img[512..1024].copy_from_slice(&fsi);
    img[7 * 512..8 * 512].copy_from_slice(&fsi);
    for copy in 0..2 {
        let at = (reserved + copy * fat_sectors) * 512;
        img[at..at + 4].copy_from_slice(&0x0FFF_FFF8u32.to_le_bytes());
        img[at + 4..at + 8].copy_from_slice(&0x0FFF_FFFFu32.to_le_bytes());
        img[at + 8..at + 12].copy_from_slice(&0x0FFF_FFFFu32.to_le_bytes());
    }
    // The label again, as a record in the root, where Windows and
    // fsck.fat both expect to find it as well.
    let root = (reserved + 2 * fat_sectors) * 512;
    img[root..root + 11].copy_from_slice(&l);
    img[root + 11] = 0x08;
    img
}

/// Free clusters, counted from the table itself.
fn free_by_table(fs: &Fat, dev: &mut Image) -> u32 {
    let mut n = 0;
    for c in 2..fs.clusters + 2 {
        let at = (fs.fat_start as usize + c as usize / 128) * 512 + (c as usize % 128) * 4;
        let v = u32::from_le_bytes(dev.bytes[at..at + 4].try_into().unwrap()) & 0x0FFF_FFFF;
        if v == 0 {
            n += 1;
        }
    }
    n
}

/// Free clusters, as FSInfo says.
fn free_by_fsinfo(fs: &Fat, dev: &mut Image) -> u32 {
    let at = (fs.base as usize + 1) * 512;
    u32::from_le_bytes(dev.bytes[at + 488..at + 492].try_into().unwrap())
}

/// A directory's raw records, read through a chain the test walks
/// itself.
fn raw_dir(fs: &Fat, dev: &mut Image, first: u32) -> Vec<[u8; 32]> {
    let mut out = Vec::new();
    let mut c = first;
    let mut buf = vec![0u8; fs.cluster_bytes()];
    loop {
        assert!(fs.read_cluster(dev, c, &mut buf));
        for r in buf.chunks_exact(32) {
            out.push(r.try_into().unwrap());
        }
        match fs.next(dev, c) {
            Some(n) => c = n,
            None => break,
        }
    }
    out
}

/// Long-name pieces that belong to nothing: not deleted, not followed
/// (through a complete, descending run) by a short record whose
/// checksum they carry. Windows' chkdsk reports each one.
fn orphans(recs: &[[u8; 32]]) -> usize {
    let mut bad = 0;
    let mut i = 0;
    while i < recs.len() {
        let r = &recs[i];
        if r[0] == 0 {
            break;
        }
        if r[0] == 0xE5 || r[11] & 0x3F != 0x0F {
            i += 1;
            continue;
        }
        let n = (r[0] & 0x1F) as usize;
        let ok = r[0] & 0x40 != 0
            && i + n < recs.len()
            && (0..n).all(|k| {
                let p = &recs[i + k];
                p[0] & 0x1F == (n - k) as u8 && p[11] == 0x0F && p[13] == r[13] && p[0] != 0xE5
            })
            && {
                let s = &recs[i + n];
                s[11] & 0x3F != 0x0F && s[0] != 0xE5 && s[0] != 0
                    && fat::inspect::checksum(s[..11].try_into().unwrap()) == r[13]
            };
        if ok {
            i += n + 1;
        } else {
            bad += 1;
            i += 1;
        }
    }
    bad
}

macro_rules! ensure {
    ($cond:expr, $($why:tt)*) => {
        if !$cond {
            return Err(format!($($why)*));
        }
    };
}

/// Lists a directory as (name, alias, size, directory), dots left out.
fn names(fs: &Fat, dev: &mut Image, path: &str) -> Vec<(String, String, u32, bool)> {
    let e = fs.walk(dev, path).expect("directory to list");
    fs.list(dev, e.cluster)
        .into_iter()
        .filter(|e| e.name != "." && e.name != "..")
        .map(|e| (e.name, e.short, e.size, e.directory))
        .collect()
}

const MM: &str = "Monsters and Memories";

/// Long names made, found, read, renamed and deleted; the same sequence
/// the kernel's boot check runs, and more of it.
fn scenario(fs: &Fat, dev: &mut Image) -> Result<(), String> {
    let free0 = free_by_table(fs, dev);

    // A short, upper-case name stays a short record and nothing else.
    ensure!(fs.create(dev, "HELLO.TXT", b"hi\n").is_some(), "HELLO.TXT");
    ensure!(fs.create(dev, "EMPTY.TXT", b"").is_some(), "EMPTY.TXT");
    ensure!(fs.walk(dev, "EMPTY.TXT").map(|e| (e.cluster, e.size)) == Some((0, 0)), "empty file, no chain");
    // Lower case needs a long name; its alias is the plain basis.
    ensure!(fs.create(dev, "readme.txt", b"read me\n").is_some(), "readme.txt");
    ensure!(fs.create(dev, &format!("{MM}.txt"), b"file\n").is_some(), "file");
    ensure!(fs.mkdir(dev, MM).is_some(), "mkdir");
    // Again, in any case: it exists, it is a directory, that is success.
    ensure!(fs.mkdir(dev, &MM.to_uppercase()).is_some(), "mkdir again");
    ensure!(fs.mkdir(dev, &format!("{MM}/Data Files")).is_some(), "nested mkdir");

    let root = names(fs, dev, "");
    let want = [
        ("HELLO.TXT", "HELLO.TXT"),
        ("readme.txt", "README.TXT"),
        ("Monsters and Memories.txt", "MONSTE~1.TXT"),
        ("Monsters and Memories", "MONSTE~1"),
    ];
    for (n, a) in want {
        ensure!(root.iter().any(|e| e.0 == n && e.1 == a),
                "root should hold {n} as {a}: {root:?}");
    }

    // Forty names with one basis: ~1 to ~9, then the number eats into
    // the name - MONST~10 - as the specification says it must.
    for i in 1..=40 {
        let name = format!("{MM}/Monsters and Memories Log {i:02}.txt");
        ensure!(fs.create(dev, &name, format!("log {i}\n").as_bytes()).is_some(), "{name}");
    }
    let inside = names(fs, dev, MM);
    ensure!(inside.len() == 41, "41 entries in the directory, saw {}", inside.len());
    let alias_of = |n: &str| inside.iter().find(|e| e.0 == n).map(|e| e.1.clone());
    ensure!(alias_of("Monsters and Memories Log 01.txt").as_deref() == Some("MONSTE~1.TXT"), "~1");
    ensure!(alias_of("Monsters and Memories Log 09.txt").as_deref() == Some("MONSTE~9.TXT"), "~9");
    ensure!(alias_of("Monsters and Memories Log 10.txt").as_deref() == Some("MONST~10.TXT"), "~10");
    ensure!(alias_of("Data Files").as_deref() == Some("DATAFI~1"), "dir alias");

    // Found by long name in any case, by alias, through a long-named
    // directory.
    let paths = [
        "monsters and memories\\MONSTERS AND MEMORIES LOG 07.TXT",
        "MONSTE~1/MONSTE~7.TXT",
        "/Monsters and Memories/./Monsters and Memories Log 07.txt",
    ];
    for p in paths {
        let e = fs.walk(dev, p).ok_or_else(|| format!("walk {p}"))?;
        ensure!(fs.read_file(dev, &e).expect("read whole") == b"log 7\n", "contents via {p}");
    }
    // `..` from a child of the root comes back to the root.
    let up = fs.walk(dev, &format!("{MM}/Data Files/../..")).ok_or("walk ..")?;
    ensure!(up.cluster == fs.root_cluster, ".. of a child of the root is the root, got {}", up.cluster);

    // Latin-1 folds; the alias loses what the OEM set cannot hold.
    ensure!(fs.create(dev, "Café Ünïcode.txt", b"u\n").is_some(), "unicode");
    ensure!(fs.walk(dev, "CAFÉ ÜNÏCODE.TXT").is_some(), "Latin-1 folding");
    let u = fs.walk(dev, "café ünïcode.txt").unwrap();
    ensure!(u.short == "CAF__N~1.TXT", "unicode alias {}", u.short);

    // The longest name there is, twenty pieces and a short record:
    // twenty-one slots, across a cluster boundary at 512-byte clusters.
    let longest: String = (0..255).map(|i| (b'a' + (i % 26) as u8) as char).collect();
    ensure!(fs.create(dev, &format!("{MM}/{longest}"), b"long\n").is_some(), "255");
    ensure!(fs.walk(dev, &format!("{MM}/{}", longest.to_uppercase())).is_some(), "255 found");
    let too_long: String = (0..256).map(|_| 'x').collect();
    ensure!(fs.create(dev, &too_long, b"").is_none(), "256 units refused");
    // 255 units, but more than 255 bytes - units are what is counted.
    let wide: String = (0..255).map(|_| 'é').collect();
    ensure!(fs.create(dev, &wide, b"w").is_some(), "255 two-byte characters");
    ensure!(fs.remove(dev, &wide), "remove 255 two-byte characters");

    for bad in ["a<b.txt", "a|b", "what?", "star*", "colon:", "quote\"", "CON", "con.txt",
                "Lpt1.log", "COM¹", "trailing.", "trailing ", ".", "..", "", "tab\tname"] {
        ensure!(fs.create(dev, bad, b"x").is_none(), "{bad:?} should be refused");
    }
    // Allowed in a long name though not in a short one.
    ensure!(fs.create(dev, "a+b,c;d=e[f]g.txt", b"ok").is_some(), "+,;=[] allowed");
    let e = fs.walk(dev, "a+b,c;d=e[f]g.txt").unwrap();
    ensure!(e.short == "A_B_C_~1.TXT", "alias with replaced characters: {}", e.short);
    ensure!(fs.create(dev, ".gitignore", b"target\n").is_some(), ".gitignore");
    ensure!(fs.walk(dev, ".GITIGNORE").map(|e| e.short) == Some("GITIGN~1".into()), "leading dot");

    // Replacing keeps the name that is there.
    ensure!(fs.create(dev, "README.TXT", b"again\n").is_some(), "replace by alias");
    let r = names(fs, dev, "");
    ensure!(r.iter().filter(|e| e.0.eq_ignore_ascii_case("readme.txt")).count() == 1, "one readme");
    ensure!(r.iter().any(|e| e.0 == "readme.txt" && e.2 == 6), "name kept, contents replaced");
    // A directory is not replaced by a file.
    ensure!(fs.create(dev, MM, b"no").is_none(), "file over a directory refused");

    // Renames: long to long, case only, long to short, onto another name.
    let from = format!("{MM}/Monsters and Memories Log 01.txt");
    ensure!(fs.rename(dev, &from, "Renamed, and longer than it was before.log"), "rename long");
    ensure!(fs.walk(dev, &from).is_none(), "old name gone");
    let e = fs.walk(dev, &format!("{MM}/renamed, AND longer than it was before.LOG")).ok_or("new name")?;
    ensure!(fs.read_file(dev, &e).expect("read whole") == b"log 1\n", "renamed contents");
    ensure!(fs.rename(dev, "readme.txt", "ReadMe.txt"), "case-only rename");
    ensure!(names(fs, dev, "").iter().any(|e| e.0 == "ReadMe.txt"), "case changed");
    ensure!(fs.rename(dev, &format!("{MM}/Monsters and Memories Log 02.txt"), "LOG02.TXT"), "to short");
    ensure!(fs.walk(dev, &format!("{MM}/LOG02.TXT")).map(|e| e.name) == Some("LOG02.TXT".into()), "short");
    ensure!(!fs.rename(dev, &format!("{MM}/LOG02.TXT"), "Monsters and Memories Log 03.txt"),
            "rename onto another file refused");
    ensure!(!fs.rename(dev, &format!("{MM}/LOG02.TXT"), "bad|name"), "rename to a bad name refused");
    ensure!(fs.rename(dev, MM, "Monsters & Memories"), "rename a directory");
    let mm2 = "Monsters & Memories";
    ensure!(fs.walk(dev, &format!("{mm2}/Data Files")).is_some(), "inside the renamed directory");
    ensure!(fs.rename(dev, mm2, MM), "and back");

    // Deleting takes every piece of the name with it.
    for i in (3..=40).step_by(2) {
        let name = format!("{MM}/Monsters and Memories Log {i:02}.txt");
        ensure!(fs.remove(dev, &name), "remove {name}");
        ensure!(fs.walk(dev, &name).is_none(), "{name} still there");
    }
    ensure!(!fs.remove(dev, MM), "a directory with things in it is refused");
    ensure!(!fs.remove(dev, &format!("{MM}/.")), "removing . refused");
    ensure!(!fs.remove(dev, &format!("{MM}/..")), "removing .. refused");
    let dir = fs.walk(dev, MM).unwrap();
    let raw = raw_dir(fs, dev, dir.cluster);
    ensure!(orphans(&raw) == 0, "{} orphaned long-name records", orphans(&raw));
    let rootraw = raw_dir(fs, dev, fs.root_cluster);
    ensure!(orphans(&rootraw) == 0, "orphans in the root");

    // New long names land in the holes the deleted ones left.
    let slots_before = raw.len();
    for i in 0..10 {
        let name = format!("{MM}/Second wave of long names {i}.dat");
        ensure!(fs.create(dev, &name, b"2").is_some(), "{name}");
    }
    let raw = raw_dir(fs, dev, dir.cluster);
    ensure!(raw.len() == slots_before, "reused deleted slots instead of growing ({} -> {})",
            slots_before, raw.len());
    ensure!(orphans(&raw) == 0, "orphans after reuse");

    // A path as deep as a game's install tree, which is what Win32 now
    // hands down whole: four long-named directories with é, ß and Ł in
    // their names, then a 200-unit name, the whole well over 400
    // characters. Left in place, so that the round trip's mdir listing
    // has to agree on every one of these names too.
    let deep = [
        "Monsters and Memories_Data, a directory with a long name é",
        "StreamingAssets and a second directory, also long - Straße",
        "aa StandaloneWindows64 and a third one - Łódź and more",
        "il2cpp_data Metadata, the fourth directory down the long path",
    ];
    let mut dir = String::new();
    for d in deep {
        if !dir.is_empty() {
            dir.push('/');
        }
        dir.push_str(d);
        ensure!(fs.mkdir(dev, &dir).is_some(), "mkdir {dir}");
    }
    let mut name = String::from("Global-Metadata é ß Ł ");
    let mut k = 0u8;
    while name.encode_utf16().count() < 196 {
        name.push((b'0' + k % 10) as char);
        k += 1;
    }
    name.push_str(".dat");
    ensure!(name.encode_utf16().count() == 200, "200 units");
    let full = format!("{dir}/{name}");
    ensure!(full.encode_utf16().count() > 400, "the path is over 400 characters");
    ensure!(fs.create(dev, &full, b"deep\n").is_some(), "create the deep file");
    // Found again with every part in upper case - ß has no capital and
    // stays - and through the directories' aliases.
    let shout: String = full.chars().map(|c| if c == 'ß' { c } else { fat::upcase(c) }).collect();
    let e = fs.walk(dev, &shout).ok_or("the deep file by its upper-case path")?;
    ensure!(fs.read_file(dev, &e).expect("read whole") == b"deep\n", "deep contents");
    ensure!(e.short == "GLOBAL~1.DAT", "deep alias {}", e.short);
    let mut by_alias = String::new();
    let mut so_far = String::new();
    for d in deep {
        so_far = if so_far.is_empty() { d.to_string() } else { format!("{so_far}/{d}") };
        let a = fs.walk(dev, &so_far).ok_or("a deep directory")?.short;
        ensure!(a.len() <= 8 && a.contains('~'), "a deep directory's alias {a}");
        by_alias = format!("{by_alias}/{a}");
    }
    let by_alias = format!("{by_alias}/{}", e.short);
    ensure!(fs.walk(dev, &by_alias).is_some(), "the deep file by aliases alone: {by_alias}");
    let mut other = String::from("Renamed ÉßŁ ");
    while other.encode_utf16().count() < 196 {
        other.push('r');
    }
    other.push_str(".bin");
    ensure!(fs.rename(dev, &full, &other), "rename the deep file");
    ensure!(fs.walk(dev, &full).is_none(), "the old deep name is gone");
    ensure!(fs.walk(dev, &format!("{dir}/{}", other.to_lowercase())).is_some(), "the new deep name, lower-cased");

    // A file over 4096 clusters, freed whole. This was the release bug:
    // it stopped at 4096 and leaked the rest.
    let free1 = free_by_table(fs, dev);
    let big = vec![0x5Au8; fs.cluster_bytes() * 5000 + 17];
    ensure!(fs.create(dev, "Big file over four thousand clusters.bin", &big).is_some(), "big");
    let e = fs.walk(dev, "big file over four thousand clusters.bin").unwrap();
    ensure!(fs.read_file(dev, &e).expect("read whole") == big, "big contents");
    ensure!(fs.remove(dev, "Big file over four thousand clusters.bin"), "remove big");
    let free2 = free_by_table(fs, dev);
    ensure!(free1 == free2, "free clusters {} before the big file, {} after it was removed", free1, free2);
    ensure!(free_by_fsinfo(fs, dev) == free2, "FSInfo says {} free, the table {}",
            free_by_fsinfo(fs, dev), free2);
    ensure!(free2 < free0, "something should still be in use");
    Ok(())
}

/// A small xorshift, so a run is the same every time.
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

/// Files changed where they lie - written at offsets inside and past
/// their ends, grown and cut with `set_len`, appended to - with every
/// file read back after every change and compared with a copy kept in
/// memory. Three files are changed in turn so their chains interleave,
/// which is what puts a write across a break in a chain. Afterwards the
/// free count must agree with the table, and removing everything must
/// give back every cluster that was taken.
fn inplace(fs: &Fat, dev: &mut Image) -> Result<(), String> {
    let free0 = free_by_table(fs, dev);
    let cb = fs.cluster_bytes() as u64;
    let names = ["In place one.bin", "IN2.BIN", "a third, in place.log"];
    let mut model: Vec<Vec<u8>> = vec![Vec::new(); names.len()];
    for n in names {
        ensure!(fs.create(dev, n, b"").is_some(), "create {n}");
    }
    let mut rng = Rng(0x9E37_79B9_7F4A_7C15);
    let mut fill = 1u8;
    for step in 0..400 {
        let i = rng.below(names.len() as u64) as usize;
        let (mut place, e) = fs.locate(dev, names[i]).ok_or(format!("step {step}: locate {}", names[i]))?;
        let mut body = fat::Body::of(fs, dev, &e);
        ensure!(body.size == model[i].len() as u64, "step {step}: size {} vs {}", body.size, model[i].len());
        let size = model[i].len() as u64;
        match rng.below(10) {
            // A write somewhere in or just past the file, of any length
            // from a byte to a few clusters.
            0..=4 => {
                let at = rng.below(size + 3 * cb);
                let len = 1 + rng.below(4 * cb) as usize;
                fill = fill.wrapping_add(1).max(1);
                let data: Vec<u8> = (0..len).map(|k| fill ^ (k as u8)).collect();
                ensure!(fs.write_at(dev, &mut place, &mut body, at, &data), "step {step}: write {len} at {at}");
                let end = at as usize + len;
                if model[i].len() < end {
                    model[i].resize(end, 0);
                }
                model[i][at as usize..end].copy_from_slice(&data);
            }
            // Appended to, the way a log is.
            5 | 6 => {
                let len = 1 + rng.below(300) as usize;
                let data: Vec<u8> = (0..len).map(|k| b'a' + (k % 26) as u8).collect();
                ensure!(fs.write_at(dev, &mut place, &mut body, size, &data), "step {step}: append");
                model[i].extend_from_slice(&data);
            }
            // Cut: to nothing now and then, otherwise anywhere.
            7 => {
                let len = if rng.below(4) == 0 { 0 } else { rng.below(size + 1) };
                ensure!(fs.set_len(dev, &mut place, &mut body, len), "step {step}: shrink to {len}");
                model[i].truncate(len as usize);
            }
            // Grown with zeroes.
            _ => {
                let len = size + rng.below(5 * cb);
                ensure!(fs.set_len(dev, &mut place, &mut body, len), "step {step}: grow to {len}");
                model[i].resize(len as usize, 0);
            }
        }
        ensure!(body.size == model[i].len() as u64, "step {step}: the body says {} bytes, the model {}",
                body.size, model[i].len());
        let e = fs.walk(dev, names[i]).ok_or("walk")?;
        ensure!(e.size as usize == model[i].len(), "step {step}: the record says {}, the model {}",
                e.size, model[i].len());
        ensure!(e.size != 0 || e.cluster == 0, "step {step}: an empty file kept a chain");
        let got = fs.read_file(dev, &e).expect("read whole");
        ensure!(got == model[i], "step {step}: {} differs from the model", names[i]);
        // The chain is exactly as long as the size needs: fsck.fat calls
        // anything else an error.
        let runs = fs.extents(dev, e.cluster, u64::MAX);
        let chain: u64 = runs.iter().map(|&(_, n)| n as u64).sum();
        ensure!(chain == (e.size as u64).div_ceil(cb), "step {step}: a chain of {chain} clusters for {} bytes",
                e.size);
    }
    // A short append through the old entry point lands in place too.
    ensure!(fs.append(dev, names[2], b"one more line\n"), "append");
    model[2].extend_from_slice(b"one more line\n");
    let e = fs.walk(dev, names[2]).ok_or("walk")?;
    ensure!(fs.read_file(dev, &e).expect("read whole") == model[2], "append contents");
    ensure!(free_by_fsinfo(fs, dev) == free_by_table(fs, dev), "FSInfo says {} free, the table {}",
            free_by_fsinfo(fs, dev), free_by_table(fs, dev));
    // A file grown to ten megabytes and written in 64 KiB pieces at
    // shuffled offsets, then cut and read back.
    let big = "Written at random offsets.bin";
    ensure!(fs.create(dev, big, b"").is_some(), "create big");
    let (mut place, e) = fs.locate(dev, big).ok_or("locate big")?;
    let mut body = fat::Body::of(fs, dev, &e);
    const PIECE: usize = 64 * 1024;
    const PIECES: usize = 160;
    ensure!(fs.set_len(dev, &mut place, &mut body, (PIECE * PIECES) as u64), "grow big");
    let mut order: Vec<usize> = (0..PIECES).collect();
    for k in (1..PIECES).rev() {
        order.swap(k, rng.below(k as u64 + 1) as usize);
    }
    let mut want = vec![0u8; PIECE * PIECES];
    for &k in &order {
        let piece: Vec<u8> = (0..PIECE).map(|j| (rng.next() as u8) ^ (j as u8)).collect();
        ensure!(fs.write_at(dev, &mut place, &mut body, (k * PIECE) as u64, &piece), "big piece {k}");
        want[k * PIECE..(k + 1) * PIECE].copy_from_slice(&piece);
    }
    let e = fs.walk(dev, big).ok_or("walk big")?;
    ensure!(fs.read_file(dev, &e).expect("read whole") == want, "big contents");
    ensure!(fs.set_len(dev, &mut place, &mut body, 3 * PIECE as u64 + 5), "cut big");
    let e = fs.walk(dev, big).ok_or("walk big")?;
    ensure!(fs.read_file(dev, &e).expect("read whole") == want[..3 * PIECE + 5], "big after the cut");
    // Everything left in place for fsck.fat to look at, apart from a
    // count: remove copies of it all and every cluster comes back.
    let free1 = free_by_table(fs, dev);
    ensure!(free_by_fsinfo(fs, dev) == free1, "FSInfo agrees after the big file");
    for n in names.iter().chain([big].iter()) {
        let e = fs.walk(dev, n).ok_or("walk")?;
        let bytes = fs.read_file(dev, &e).expect("read whole");
        let copy = format!("copy of {n}");
        ensure!(fs.create(dev, &copy, &bytes).is_some(), "copy {n}");
        ensure!(fs.remove(dev, &copy), "remove copy {n}");
    }
    ensure!(free_by_table(fs, dev) == free1, "copies made and removed leaked clusters");
    ensure!(free1 < free0, "the files should still be there");
    Ok(())
}

/// Changes made inside a directory somebody else's tools made: the
/// image `tools/fatcheck` is pointed at with `poke` is one mtools wrote.
fn poke(fs: &Fat, dev: &mut Image) -> Result<(), String> {
    ensure!(fs.create(dev, &format!("{MM}/Written by Muninn into their directory.txt"),
                      b"from muninn\n").is_some(), "create");
    ensure!(fs.rename(dev, &format!("{MM}/player settings backup.json"),
                      "Player Settings (old).json"), "rename theirs");
    ensure!(fs.remove(dev, &format!("{MM}/A fairly long file name number 3.asset")), "remove theirs");
    for i in 0..25 {
        ensure!(fs.create(dev, &format!("{MM}/Data Files/Muninn wrote this long name {i}.bin"),
                          &vec![i as u8; 700 * i]).is_some(), "create {i}");
    }
    ensure!(fs.mkdir(dev, &format!("{MM}/Data Files/A directory Muninn made")).is_some(), "mkdir");
    ensure!(fs.rename(dev, "lower.txt", "Lower Case, Renamed.txt"), "rename an NT-case name");
    // Empty files have no chain at all.
    ensure!(fs.create(dev, "An empty file.txt", b"").is_some(), "empty");
    ensure!(fs.walk(dev, "an empty file.txt").map(|e| e.cluster) == Some(0), "empty has cluster 0");
    ensure!(fs.create(dev, "UPPER.TXT", b"").is_some(), "emptied");
    // The deep path mtools made: three directories with é, ß and Ł, a
    // 200-character name at the bottom. Found in upper case, read, and
    // renamed to another long name for mdir to agree on.
    let deep = "Deep directory é/Second, Straße ß/Third, Łódź Ł";
    let long = format!("Written by mtools é ß Ł {}.txt", "0".repeat(172));
    ensure!(long.encode_utf16().count() == 200, "200 units");
    let shout: String = format!("{deep}/{long}").chars()
        .map(|c| if c == 'ß' { c } else { fat::upcase(c) }).collect();
    let e = fs.walk(dev, &shout).ok_or("mtools' deep file, in upper case")?;
    ensure!(fs.read_file(dev, &e).expect("read whole") == b"one\n", "mtools' deep file's contents");
    ensure!(fs.rename(dev, &format!("{deep}/{long}"), &format!("Renamed by Muninn ł {}.txt", "1".repeat(170))),
            "rename mtools' deep file");
    Ok(())
}

/// Everything under a directory, for comparing with `mdir -/`.
fn list_all(fs: &Fat, dev: &mut Image, path: &str, out: &mut Vec<String>) {
    let Some(e) = fs.walk(dev, path) else { return };
    for c in fs.list(dev, e.cluster) {
        if c.name == "." || c.name == ".." {
            continue;
        }
        let full = if path.is_empty() { c.name.clone() } else { format!("{path}/{}", c.name) };
        out.push(format!("{}\t{}\t{}", full, c.short,
                         if c.directory { "<DIR>".to_string() } else { c.size.to_string() }));
        if c.directory {
            list_all(fs, dev, &full, out);
        }
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let usage = "fatcheck format IMG [MiB] [spc] | scenario IMG | inplace IMG | poke IMG | list IMG";
    let mode = args.get(1).map(String::as_str).unwrap_or("");
    let path = args.get(2).expect(usage);
    match mode {
        "format" => {
            let mib = args.get(3).and_then(|s| s.parse().ok()).unwrap_or(40);
            let spc = args.get(4).and_then(|s| s.parse().ok()).unwrap_or(1);
            std::fs::write(path, format(mib, spc, "MUNINN")).expect("write image");
        }
        // As the kernel makes one for itself (`fat::format`), for the
        // same second opinion.
        "make" => {
            let mib: usize = args.get(3).and_then(|s| s.parse().ok()).unwrap_or(96);
            let mut dev = Image { bytes: vec![0xA5u8; mib << 20], writes: 0, commands: 0 };
            fat::format(&mut dev, (mib << 11) as u64, 2048, "MUNINN-DISK", 0x2027_0101).expect("too small to be FAT32");
            std::fs::write(path, &dev.bytes).expect("write image");
        }
        "scenario" | "inplace" | "poke" | "list" => {
            let mut dev = Image { bytes: std::fs::read(path).expect("read image"), writes: 0, commands: 0 };
            let fs = Fat::mount(&mut dev).expect("not a FAT32 volume this driver mounts");
            if mode != "list" {
                let run = match mode {
                    "scenario" => scenario(&fs, &mut dev),
                    "inplace" => inplace(&fs, &mut dev),
                    _ => poke(&fs, &mut dev),
                };
                match run {
                    Ok(()) => println!("{mode}: ok ({} sector writes)", dev.writes),
                    Err(why) => {
                        eprintln!("{mode}: FAILED - {why}");
                        std::process::exit(1);
                    }
                }
                std::fs::write(path, &dev.bytes).expect("write image");
            } else {
                let mut out = Vec::new();
                list_all(&fs, &mut dev, "", &mut out);
                for l in out {
                    println!("{l}");
                }
            }
        }
        _ => {
            eprintln!("{usage}");
            std::process::exit(2);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fat::inspect;

    /// The disk under the cache: how often it was asked, and whether it
    /// takes writes just now.
    struct Slow {
        bytes: Vec<u8>,
        reads: usize,
        writes: usize,
        refuses: bool,
    }
    impl crate::pages::Dev for Slow {
        fn read(&mut self, sector: u64, into: &mut [u8]) -> bool {
            self.reads += 1;
            let at = sector as usize * 512;
            self.bytes.get(at..at + into.len()).map(|b| into.copy_from_slice(b)).is_some()
        }
        fn write(&mut self, sector: u64, from: &[u8]) -> bool {
            self.writes += 1;
            let at = sector as usize * 512;
            !self.refuses && self.bytes.get_mut(at..at + from.len()).map(|b| b.copy_from_slice(from)).is_some()
        }
        fn flush(&mut self) -> bool {
            true
        }
    }

    /// A disk that remembers every sector it was given, in order, so that
    /// the power can go after any of them.
    #[derive(Clone)]
    struct Mortal {
        bytes: Vec<u8>,
        log: Vec<(u64, [u8; 512])>,
    }
    impl crate::pages::Dev for Mortal {
        fn read(&mut self, sector: u64, into: &mut [u8]) -> bool {
            let at = sector as usize * 512;
            self.bytes.get(at..at + into.len()).map(|b| into.copy_from_slice(b)).is_some()
        }
        fn write(&mut self, sector: u64, from: &[u8]) -> bool {
            assert!(from.len() % 512 == 0);
            for (i, s) in from.chunks(512).enumerate() {
                let at = (sector as usize + i) * 512;
                self.bytes[at..at + 512].copy_from_slice(s);
                self.log.push((sector + i as u64, s.try_into().unwrap()));
            }
            true
        }
        fn flush(&mut self) -> bool {
            true
        }
    }

    /// `stick.rs` without its locks.
    struct Cached {
        pages: crate::pages::Pages,
        disk: Mortal,
    }
    impl Blocks for Cached {
        fn read(&mut self, lba: u64, into: &mut [u8]) -> bool {
            self.pages.read(&mut self.disk, lba, into)
        }
        fn write(&mut self, lba: u64, from: &[u8]) -> bool {
            self.pages.write(&mut self.disk, lba, from, true)
        }
        fn write_many(&mut self, lba: u64, from: &[u8]) -> bool {
            self.pages.write(&mut self.disk, lba, from, true)
        }
        fn write_data(&mut self, lba: u64, from: &[u8]) -> bool {
            self.pages.write(&mut self.disk, lba, from, false)
        }
        fn ahead(&mut self, lba: u64, count: u64) {
            self.pages.want(lba, count)
        }
        fn let_go(&mut self, lba: u64, count: u64) {
            self.pages.let_go(lba, count, true)
        }
        fn held_back(&mut self) -> Vec<(u64, u64)> {
            self.pages.held_back()
        }
        fn block_size(&self) -> u32 {
            512
        }
    }
    impl Cached {
        fn row(&mut self, which: crate::pages::Which) {
            let mut from = 0;
            while let Some(b) = self.pages.take(from, 1 << 16, which) {
                from = b.sector + (b.data.len() / 512) as u64;
                let taken = crate::pages::Dev::write(&mut self.disk, b.sector, &b.data);
                self.pages.done(&b, taken);
            }
        }
        fn sync(&mut self, place: Option<&crate::journal::Place>) {
            let Some(place) = place else { return self.row(crate::pages::Which::All) };
            self.said(place, crate::pages::Which::Files);
        }
        /// As `stick.rs` does it: what says where files are, taken between
        /// two changes; `which` of what is in files; and then the first
        /// written down and put in its places. How many sectors had gone
        /// to the disk when the writing down began, and when whoever asked
        /// would be told that it is safe. (It may count from a few sectors
        /// before that: the last of them can be what the file had already.)
        fn said(&mut self, place: &crate::journal::Place, which: crate::pages::Which) -> (usize, usize) {
            let map = self.pages.take_map().unwrap();
            self.row(which);
            let began = self.disk.log.len();
            assert_eq!(crate::journal::write_down(&mut self.disk, place, 7, &map), Ok(()));
            let safe = self.disk.log.len();
            assert_eq!(crate::journal::finish(&mut self.disk, place, 7, &map), Ok(()));
            self.pages.done_map(&map, true);
            (began, safe)
        }
    }

    /// Everything on a volume: each path and what is in it. An error if a
    /// chain is broken, too short, or shared by two.
    fn whole(fs: &Fat, dev: &mut Image) -> Result<std::collections::BTreeMap<String, Vec<u8>>, String> {
        let mut out = std::collections::BTreeMap::new();
        let mut owner = std::collections::HashMap::new();
        let mut dirs = vec![(String::new(), fs.root_cluster)];
        while let Some((at, first)) = dirs.pop() {
            for e in fs.list(dev, first) {
                if e.name == "." || e.name == ".." || e.name == crate::journal::NAME {
                    continue;
                }
                let path = format!("{at}/{}", e.name);
                let mut c = e.cluster;
                let mut n = 0u64;
                while c >= 2 && c < 0x0FFF_FFF8 {
                    if let Some(who) = owner.insert(c, path.clone()) {
                        return Err(format!("cluster {c} is {who}'s and {path}'s"));
                    }
                    n += 1;
                    c = fs.next(dev, c).ok_or("a link out of the volume").or_else(|e| if n * fs.cluster_bytes() as u64 >= e.len() as u64 { Ok(0) } else { Err(e) })?;
                    if c == 0 { break; }
                }
                if e.directory {
                    if n == 0 {
                        return Err(format!("{path} has no cluster"));
                    }
                    dirs.push((path.clone(), e.cluster));
                    out.insert(path, Vec::new());
                } else {
                    if n < (e.size as u64).div_ceil(fs.cluster_bytes() as u64) {
                        return Err(format!("{path} is {} bytes in {n} clusters", e.size));
                    }
                    let data = fs.read_file(dev, &e).ok_or(format!("{path} cannot be read"))?;
                    out.insert(path, data);
                }
            }
        }
        Ok(out)
    }

    /// A day of small changes, written out now and then as the kernel does,
    /// and then the power goes after every single sector that ever went to
    /// the disk. With the journal, what the next boot finds is one of the
    /// moments at which it was written out, whole. Without it, it is not
    /// always, or this test is no test.
    fn cut(journalled: bool, seed: u64) -> (usize, usize) {
        use crate::journal::*;
        let bytes = format(12, 1, "CUT");
        let mut image = Image { bytes, writes: 0, commands: 0 };
        let fs = Fat::mount(&mut image).unwrap();
        fs.create(&mut image, NAME, &vec![b'\n'; SIZE]).unwrap();
        let e = fs.walk(&mut image, NAME).unwrap();
        let per = (fs.cluster_bytes() / 512) as u64;
        let place = Place(fs.extents(&mut image, e.cluster, SIZE as u64).iter().map(|&(c, n)| (fs.cluster_lba(c), n as u64 * per)).collect());
        let mut c = Cached { pages: crate::pages::Pages::new(4096), disk: Mortal { bytes: image.bytes, log: Vec::new() } };
        assert!(claim(&mut c.disk, &place, 7));
        let start = c.disk.bytes.clone();
        c.disk.log.clear();
        // What there was each time it had been written out.
        let mut moments = vec![std::collections::BTreeMap::new()];
        let mut dice = 0x2545_F491_4F6C_DD1Du64.wrapping_mul(seed);
        let mut roll = move |n: usize| {
            dice ^= dice << 13;
            dice ^= dice >> 7;
            dice ^= dice << 17;
            (dice % n as u64) as usize
        };
        let mut said = 0;
        for n in 0..240 {
            let a = format!("a folder {}", roll(4));
            let one = format!("{a}/a file with a long name {}.txt", roll(6));
            let two = format!("a folder {}/another {}.txt", roll(4), roll(6));
            let data: Vec<u8> = (0..roll(14_000)).map(|i| (i ^ n) as u8).collect();
            match roll(8) {
                0..=3 => { fs.mkdir(&mut c, &a); fs.create(&mut c, &one, &data); }
                4 => { fs.rename(&mut c, &one, &two); }
                5 => { fs.remove(&mut c, &one); fs.remove(&mut c, &a); }
                6 => { fs.append(&mut c, &one, &data); }
                _ => { fs.remove(&mut c, &two); }
            }
            if roll(6) == 0 {
                c.sync(journalled.then_some(&place));
                said += 1;
                let mut now = Image { bytes: c.disk.bytes.clone(), writes: 0, commands: 0 };
                moments.push(whole(&Fat::mount(&mut now).unwrap(), &mut now).unwrap());
            }
        }
        let mut disk = Mortal { bytes: start, log: Vec::new() };
        let mut bad = 0;
        let log = std::mem::take(&mut c.disk.log);
        for (n, (sector, data)) in log.iter().enumerate() {
            disk.bytes[*sector as usize * 512..][..512].copy_from_slice(data);
            // The sectors of the file itself are many and all alike.
            let own = place.0.iter().any(|&(a, b)| (a..a + b).contains(sector));
            if own && n % 97 != 0 && log.get(n + 1).is_some_and(|l| place.0.iter().any(|&(a, b)| (a..a + b).contains(&l.0))) {
                continue;
            }
            let mut after = Mortal { bytes: disk.bytes.clone(), log: Vec::new() };
            if journalled {
                let found = recover(&mut after, &place);
                assert!(matches!(found, Found::Nothing | Found::Finished(_)), "{found:?} at {n}");
                assert_eq!(recover(&mut after, &place), Found::Nothing);
            }
            let mut now = Image { bytes: after.bytes, writes: 0, commands: 0 };
            let there = Fat::mount(&mut now).ok_or("no volume".to_string()).and_then(|fs| whole(&fs, &mut now));
            // Bytes put into a file that was there are not promised.
            let known = match &there {
                Ok(t) => moments.iter().any(|m| m.len() == t.len() && m.iter().zip(t).all(|(a, b)| a.0 == b.0 && a.1.len() == b.1.len())),
                Err(_) => false,
            };
            if !known {
                bad += 1;
                assert!(!journalled, "after {n} of {} sectors: {:?}", log.len(), there.map(|t| t.into_keys().collect::<Vec<_>>()));
            }
        }
        (bad, said)
    }

    #[test]
    fn the_power_may_go_at_any_time() {
        for seed in 1..=4 {
            let (bad, said) = cut(true, seed);
            assert!(bad == 0 && said > 20);
        }
    }

    /// What a power cut leaves when programs ask for single files, as
    /// ARCHITECTURE.md promises it ("What a power cut leaves").
    ///
    /// The same day of small changes, with files written to where they lie
    /// as well, and the writer doing what `stick.rs` has it do: now for
    /// somebody who asked for one file (that file's pages and what says
    /// where files are), now for somebody else's that nothing here was
    /// marked for, now everything. Then the power goes after every sector.
    /// Each time what says where files are is whole and is one of the
    /// moments at which it was written down; a file that somebody asked
    /// for, or that was given a name by `rename` or over another's, or
    /// that was there when everything was written, has every byte it had
    /// then - from the moment the asker would have been told until
    /// somebody changes the file again; and a file that was replaced or
    /// removed is still the old one, whole, until that is written down.
    fn asked(seed: u64) -> (usize, usize, usize) {
        use crate::journal::*;
        use crate::pages::Which;
        use std::collections::{BTreeMap, BTreeSet};
        struct Promise {
            path: String,
            data: Vec<u8>,
            from: usize,
            until: usize,
            /// Replaced or removed: over when that is written down.
            ending: bool,
        }
        let bytes = format(12, 1, "ASK");
        let mut image = Image { bytes, writes: 0, commands: 0 };
        let fs = Fat::mount(&mut image).unwrap();
        fs.create(&mut image, NAME, &vec![b'\n'; SIZE]).unwrap();
        let e = fs.walk(&mut image, NAME).unwrap();
        let per = (fs.cluster_bytes() / 512) as u64;
        let place = Place(fs.extents(&mut image, e.cluster, SIZE as u64).iter().map(|&(c, n)| (fs.cluster_lba(c), n as u64 * per)).collect());
        let mut c = Cached { pages: crate::pages::Pages::new(4096), disk: Mortal { bytes: image.bytes, log: Vec::new() } };
        assert!(claim(&mut c.disk, &place, 7));
        let start = c.disk.bytes.clone();
        c.disk.log.clear();
        let mut dice = 0x2545_F491_4F6C_DD1Du64.wrapping_mul(seed);
        let mut roll = move |n: usize| {
            dice ^= dice << 13;
            dice ^= dice >> 7;
            dice ^= dice << 17;
            (dice % n as u64) as usize
        };
        // What each file has, as the programs see it; which of them have
        // bytes that nothing has seen to; and what is promised.
        let mut model: BTreeMap<String, Vec<u8>> = BTreeMap::new();
        let mut loose: BTreeSet<String> = BTreeSet::new();
        let mut promises: Vec<Promise> = Vec::new();
        let mut open: BTreeMap<String, usize> = BTreeMap::new();
        let mut moments = vec![(0usize, 0usize, BTreeMap::new())];
        let (mut asks, mut others, mut alls) = (0, 0, 0);
        // The file's own sectors, as `vfs::flush_file` gives them.
        let runs = |c: &mut Cached, path: &str| -> Vec<(u64, u64)> {
            let e = fs.walk(c, path).unwrap();
            fs.extents(c, e.cluster, e.size as u64).iter().map(|&(first, n)| (fs.cluster_lba(first), n as u64 * per)).collect()
        };
        for n in 0..320 {
            let a = format!("a folder {}", roll(3));
            let one = format!("{a}/a file with a long name {}.txt", roll(5));
            let leaf = format!("another {}.txt", roll(3));
            let two = format!("{a}/{leaf}");
            let data: Vec<u8> = (0..1 + roll(14_000)).map(|i| (i ^ n) as u8).collect();
            let now = c.disk.log.len();
            // The file is changed where it lies: what was promised of it
            // is over now. Or it goes whole: over when that is written down.
            let mut ends = |path: &str, promises: &mut Vec<Promise>, whole: bool| {
                if let Some(i) = open.remove(path) {
                    if whole { promises[i].ending = true } else { promises[i].until = now }
                }
            };
            match roll(10) {
                0..=2 => {
                    fs.mkdir(&mut c, &a);
                    let there = model.contains_key(&one);
                    if fs.create(&mut c, &one, &data).is_some() {
                        ends(&one, &mut promises, true);
                        // Over one that was there, it is marked (`ahead`).
                        if there { loose.remove(&one); } else { loose.insert(one.clone()); }
                        model.insert(one, data);
                    }
                }
                3 => if model.contains_key(&one) && one != two {
                    // As `vfs::rename_ex` does it.
                    for (first, count) in runs(&mut c, &one) {
                        c.ahead(first, count);
                    }
                    if model.remove(&two).is_some() {
                        assert!(fs.remove(&mut c, &two));
                        ends(&two, &mut promises, true);
                        loose.remove(&two);
                    }
                    assert!(fs.rename(&mut c, &one, &leaf));
                    ends(&one, &mut promises, true);
                    loose.remove(&one);
                    let moved = model.remove(&one).unwrap();
                    model.insert(two, moved);
                }
                4 => if model.remove(&one).is_some() {
                    assert!(fs.remove(&mut c, &one));
                    ends(&one, &mut promises, true);
                    loose.remove(&one);
                }
                5 | 6 => if let Some(has) = model.get_mut(&one) {
                    assert!(fs.append(&mut c, &one, &data));
                    has.extend_from_slice(&data);
                    ends(&one, &mut promises, false);
                    loose.insert(one);
                }
                _ => {}
            }
            // The writer's turn, one time in three.
            let which = match roll(9) {
                0 => {
                    // Somebody asks for a file of theirs.
                    let Some(path) = model.keys().nth(roll(model.len().max(1))).cloned() else { continue };
                    for (first, count) in runs(&mut c, &path) {
                        c.pages.want(first, count);
                    }
                    loose.remove(&path);
                    asks += 1;
                    Which::Wanted
                }
                // Somebody asked for a file that is none of these.
                1 => { others += 1; Which::Wanted }
                2 => { alls += 1; loose.clear(); Which::Files }
                _ => continue,
            };
            let (began, safe) = c.said(&place, which);
            for p in promises.iter_mut().filter(|p| p.ending && p.until == usize::MAX) {
                p.until = began;
            }
            for (path, data) in model.iter().filter(|(path, _)| !loose.contains(*path)) {
                if open.contains_key(path) {
                    continue;
                }
                open.insert(path.clone(), promises.len());
                promises.push(Promise { path: path.clone(), data: data.clone(), from: safe, until: usize::MAX, ending: false });
            }
            let mut now = Image { bytes: c.disk.bytes.clone(), writes: 0, commands: 0 };
            moments.push((began, safe, whole(&Fat::mount(&mut now).unwrap(), &mut now).unwrap()));
        }
        let mut disk = Mortal { bytes: start, log: Vec::new() };
        let log = std::mem::take(&mut c.disk.log);
        let mut held = 0;
        for (n, (sector, data)) in log.iter().enumerate() {
            disk.bytes[*sector as usize * 512..][..512].copy_from_slice(data);
            // The sectors of the file itself are many and all alike.
            let own = place.0.iter().any(|&(a, b)| (a..a + b).contains(sector));
            if own && n % 97 != 0 && log.get(n + 1).is_some_and(|l| place.0.iter().any(|&(a, b)| (a..a + b).contains(&l.0))) {
                continue;
            }
            let gone = n + 1;
            let mut after = Mortal { bytes: disk.bytes.clone(), log: Vec::new() };
            let found = recover(&mut after, &place);
            assert!(matches!(found, Found::Nothing | Found::Finished(_)), "{found:?} at {n}");
            let mut now = Image { bytes: after.bytes, writes: 0, commands: 0 };
            let there = whole(&Fat::mount(&mut now).expect("no volume"), &mut now)
                .unwrap_or_else(|e| panic!("after {gone} of {} sectors: {e}", log.len()));
            // The last moment that was written down by then, by name and
            // length, or the one that was being written down.
            let last = moments.iter().rposition(|m| m.1 <= gone).unwrap();
            let same = |m: &BTreeMap<String, Vec<u8>>| m.len() == there.len() && m.iter().zip(&there).all(|(a, b)| a.0 == b.0 && a.1.len() == b.1.len());
            assert!(same(&moments[last].2) || moments.get(last + 1).is_some_and(|m| m.0 < gone && same(&m.2)),
                "after {gone} of {} sectors: {:?}, and {:?} was written down", log.len(), there.iter().map(|(k, v)| (k, v.len())).collect::<Vec<_>>(), moments[last].2.iter().map(|(k, v)| (k, v.len())).collect::<Vec<_>>());
            for p in promises.iter().filter(|p| p.from <= gone && gone < p.until) {
                held += 1;
                assert!(there.get(&format!("/{}", p.path)) == Some(&p.data),
                    "after {gone} of {} sectors {} is not what it was promised to be from {} to {}", log.len(), p.path, p.from, p.until);
            }
        }
        assert!(held > 1000, "few promises to keep: {held}");
        (asks, others, alls)
    }

    #[test]
    fn a_file_asked_for_is_all_there_whenever_the_power_goes() {
        for seed in 1..=4 {
            let (asks, others, alls) = asked(seed);
            assert!(asks > 10 && others > 10 && alls > 10, "{asks} {others} {alls}");
        }
    }

    #[test]
    fn and_without_the_journal_it_may_not() {
        let (bad, said) = cut(false, 1);
        eprintln!("without the journal, {bad} moments in {said} goes at which something is lost");
        assert!(bad > 0);
    }

    /// The stick was in another computer after the power went.
    #[test]
    fn a_journal_that_was_overtaken_is_left_alone() {
        use crate::journal::*;
        let mut d = Mortal { bytes: vec![0u8; SIZE + (1 << 20)], log: Vec::new() };
        let place = Place(vec![(2048, (SIZE / 512) as u64)]);
        assert!(claim(&mut d, &place, 7));
        let old = sum(&[0u8; 512]);
        let owed = |page| Owed { page, sectors: 0b11, data: Box::new([page as u8 + 1; 4096]), known: 0b11, before: [old; 8] };
        let pages: Vec<Owed> = [3, 4, 9].map(owed).into();
        let before = d.bytes.clone();
        assert_eq!(commit(&mut d, &place, 8, &pages), Err(Failed::Another));
        d.log.clear();
        assert_eq!(commit(&mut d, &place, 7, &pages), Ok(()));
        // Cut off one sector into its places.
        let first = d.log.iter().position(|l| l.0 == 24).unwrap();
        let mut cut = Mortal { bytes: before, log: Vec::new() };
        for (s, b) in &d.log[..=first] {
            cut.bytes[*s as usize * 512..][..512].copy_from_slice(b);
        }
        let mut other = cut.clone();
        assert_eq!(recover(&mut cut, &place), Found::Finished(3));
        assert!(cut.bytes[9 * 4096..][..1024].iter().all(|&b| b == 10) && cut.bytes[9 * 4096 + 1024] == 0);
        other.bytes[9 * 4096 + 5] = 77;
        let was = other.bytes.clone();
        assert_eq!(recover(&mut other, &place), Found::Overtaken);
        assert!(was == other.bytes);
        assert_eq!(sum(b"123456789"), 0xCBF4_3926);
    }

    /// The last boot was a kernel from before 2026-12-31, and left its
    /// journal written down and not done, with every page whole as it wrote
    /// them: it is finished all the same.
    #[test]
    fn a_journal_with_every_page_whole_is_still_finished() {
        use crate::journal::*;
        let mut d = Mortal { bytes: vec![0u8; SIZE + (1 << 20)], log: Vec::new() };
        let place = Place(vec![(2048, (SIZE / 512) as u64)]);
        // A page of who and how many, a page of which, and the pages.
        let pages: [(u64, u8); 3] = [(3, 0b11), (4, 0b1000_0000), (9, 0b101)];
        let mut all = vec![0u8; 4096 + 4096 + pages.len() * 4096];
        for (i, (page, sectors)) in pages.iter().enumerate() {
            let e = &mut all[4096 + i * 48..][..48];
            e[..8].copy_from_slice(&page.to_le_bytes());
            (e[8], e[9]) = (*sectors, *sectors);
            for before in e[16..].chunks_exact_mut(4) {
                before.copy_from_slice(&sum(&[0u8; 512]).to_le_bytes());
            }
            all[8192 + i * 4096..][..4096].fill(*page as u8 + 1);
        }
        let rest = sum(&all[4096..]);
        all[..32].copy_from_slice(b"MUNINN JOURNAL 1: do not change\n");
        all[32..40].copy_from_slice(&7u64.to_le_bytes());
        all[40..44].copy_from_slice(&(pages.len() as u32).to_le_bytes());
        all[44..48].copy_from_slice(&rest.to_le_bytes());
        let own = sum(&all[..48]);
        all[48..52].copy_from_slice(&own.to_le_bytes());
        d.bytes[2048 * 512..][..all.len()].copy_from_slice(&all);
        assert_eq!(recover(&mut d, &place), Found::Finished(3));
        let sector = |d: &Mortal, page: usize, s: usize| d.bytes[page * 4096 + s * 512..][..512].to_vec();
        assert!(sector(&d, 3, 0) == [4u8; 512] && sector(&d, 3, 1) == [4u8; 512] && sector(&d, 3, 2) == [0u8; 512]);
        assert!(sector(&d, 4, 7) == [5u8; 512] && sector(&d, 4, 6) == [0u8; 512]);
        assert!(sector(&d, 9, 0) == [10u8; 512] && sector(&d, 9, 1) == [0u8; 512] && sector(&d, 9, 2) == [10u8; 512]);
        assert_eq!(recover(&mut d, &place), Found::Nothing);
        // And from then on it is written as it is now.
        assert!(claim(&mut d, &place, 8));
        let owed = Owed { page: 20, sectors: 0b10, data: Box::new([6; 4096]), known: 0, before: [0; 8] };
        d.log.clear();
        assert_eq!(write_down(&mut d, &place, 8, &[owed]), Ok(()));
        assert_eq!(d.log.len(), 3, "a sector of who, one of which, and the one that changes");
        assert_eq!(recover(&mut d, &place), Found::Finished(1));
        assert!(sector(&d, 20, 1) == [6u8; 512] && sector(&d, 20, 0) == [0u8; 512]);
    }

    /// Forty thousand reads and writes of all sizes through a cache a
    /// quarter the size of the disk, with its writer always half way
    /// through something and sometimes refused, and every byte read is what
    /// was last written; and at the end the disk has it all.
    /// A page is read from the disk with nothing held (`stick.rs`). What
    /// was written to it before is on its way to the disk meanwhile, gets
    /// there, and the page would be let go of for others: the reader comes
    /// back with what the disk had before, and that must not become the page.
    #[test]
    fn what_lands_while_a_page_is_read_stays() {
        use crate::pages::*;
        let mut disk = Slow { bytes: vec![0u8; 512 * 8 * 64], reads: 0, writes: 0, refuses: false };
        let mut cache = Pages::new(4);
        assert!(cache.write(&mut disk, 3, &[7u8; 512], false));
        let flying = cache.take(0, 1 << 16, Which::All).unwrap();
        let mut got = [0u8; 4096];
        let Look::Missing(m) = cache.look(0, &mut got, false) else { panic!("the page is not whole") };
        let mut all = vec![0u8; m.bytes()];
        assert!(crate::pages::Dev::read(&mut disk, m.sector(), &mut all));
        assert!(crate::pages::Dev::write(&mut disk, flying.sector, &flying.data));
        cache.done(&flying, true);
        for page in 1..40 {
            assert!(cache.read(&mut disk, page * 8, &mut [0u8; 4096]));
        }
        assert!(cache.bring(m, Some(&all[..]), 0, &mut got));
        assert!(got[3 * 512..4 * 512] == [7u8; 512] && got[..3 * 512] == [0u8; 3 * 512], "the reader has it");
        let mut again = [0u8; 4096];
        assert!(cache.read(&mut disk, 0, &mut again));
        assert!(again == got, "and so has the next");
        assert!(cache.size().0 <= 8 * PAGE, "and it is let go of after");
    }

    /// Somebody needs the memory: what the disk has too is given back, as
    /// much as was asked for, what it does not have stays, and every byte
    /// read after that is what it should be.
    #[test]
    fn what_the_disk_has_too_is_given_back() {
        use crate::pages::*;
        let mut truth: Vec<u8> = (0..512 * 8 * 300).map(|i| (i / 512 * 7) as u8).collect();
        let mut disk = Slow { bytes: truth.clone(), reads: 0, writes: 0, refuses: false };
        let mut cache = Pages::new(1000);
        for page in 0..200u64 {
            assert!(cache.read(&mut disk, page * 8, &mut [0u8; 4096]));
        }
        for page in 0..10usize {
            assert!(cache.write(&mut disk, page as u64 * 16, &[9u8; 512], false));
            truth[page * 16 * 512..][..512].fill(9);
        }
        assert_eq!(cache.size(), (200 * PAGE, 10 * PAGE));
        assert_eq!(cache.give_back(100, 50), 100);
        assert_eq!((cache.size(), cache.most()), ((100 * PAGE, 10 * PAGE), 90));
        assert_eq!(cache.give_back(1000, 50), 90);
        assert_eq!((cache.size(), cache.most()), ((10 * PAGE, 10 * PAGE), 50));
        let before = disk.reads;
        for page in 0..300usize {
            let mut got = [0u8; 4096];
            assert!(cache.read(&mut disk, page as u64 * 8, &mut got));
            assert!(got[..] == truth[page * 4096..][..4096], "page {page}");
        }
        assert!(disk.reads - before >= 290, "read from the disk again");
        while let Some(b) = cache.take(0, 1 << 16, Which::All) {
            assert!(crate::pages::Dev::write(&mut disk, b.sector, &b.data));
            cache.done(&b, true);
        }
        assert!(disk.bytes == truth);
    }

    #[test]
    fn a_disk_in_memory_never_lies() {
        use crate::pages::*;
        /// What goes on while somebody reads the disk with nothing held.
        fn meanwhile(cache: &mut Pages, disk: &mut Slow, flying: &mut Vec<Batch>, roll: &mut impl FnMut(usize) -> usize) {
            while !flying.is_empty() && roll(3) != 0 {
                let b = flying.swap_remove(roll(flying.len()));
                let taken = crate::pages::Dev::write(disk, b.sector, &b.data);
                cache.done(&b, taken);
            }
            // Sometimes enough of them to push out everything that was here.
            for _ in 0..if roll(4) == 0 { 32 } else { roll(3) } {
                let mut far = vec![0u8; 512 * (1 + roll(250))];
                let other = roll(8 * 1024 - 600);
                assert!(cache.read(disk, other as u64, &mut far));
            }
        }
        // Not a whole number of pages, so that the last one cannot be read.
        const SECTORS: usize = 8 * 1024 + 3;
        let mut dice = 0x9E37_79B9_7F4A_7C15u64;
        let mut roll = move |n: usize| {
            dice ^= dice << 13;
            dice ^= dice >> 7;
            dice ^= dice << 17;
            (dice % n as u64) as usize
        };
        let mut truth: Vec<u8> = (0..SECTORS * 512).map(|i| (i * 7 + i / 512) as u8).collect();
        let mut disk = Slow { bytes: truth.clone(), reads: 0, writes: 0, refuses: false };
        let mut cache = Pages::new(256);
        let mut flying: Vec<Batch> = Vec::new();
        for n in 0..40_000 {
            let long = roll(200) == 0;
            let len = if long { 512 * (300 + roll(300)) } else if roll(3) == 0 { 1 + roll(9000) } else { 512 * (1 + roll(20)) };
            let sector = roll(SECTORS - len.div_ceil(512) + 1);
            let at = sector * 512;
            match roll(5) {
                0 => {
                    let mut got = vec![0u8; len];
                    assert!(cache.read(&mut disk, sector as u64, &mut got), "read {n}");
                    assert!(got == truth[at..at + len], "read {n} of {len} at {sector}");
                }
                1 => {
                    // As the kernel reads: the disk's part with nothing
                    // held, and meanwhile what was flying lands and others
                    // read and push pages out.
                    let mut got = vec![0u8; len];
                    let over = match cache.look(sector as u64, &mut got, roll(2) == 0) {
                        Look::Here => None,
                        Look::Past(over) => Some(over.unwrap()),
                        Look::Missing(m) => {
                            let mut all = vec![0u8; m.bytes()];
                            let whole = crate::pages::Dev::read(&mut disk, m.sector(), &mut all);
                            meanwhile(&mut cache, &mut disk, &mut flying, &mut roll);
                            (!cache.bring(m, whole.then_some(&all[..]), sector as u64, &mut got)).then(|| cache.over(sector as u64, len).unwrap())
                        }
                    };
                    // What was owed when it looked lands before the disk
                    // is read, while it is, and after.
                    if let Some(over) = over {
                        meanwhile(&mut cache, &mut disk, &mut flying, &mut roll);
                        assert!(plain(&mut disk, sector as u64, &mut got), "read {n}");
                        meanwhile(&mut cache, &mut disk, &mut flying, &mut roll);
                        over.lay(&mut got);
                    }
                    assert!(got == truth[at..at + len], "read in steps {n} of {len} at {sector}");
                }
                2 | 3 => {
                    let new: Vec<u8> = (0..len).map(|i| (i ^ n) as u8).collect();
                    // Kept, or put on the disk past it, as the kernel does.
                    if cache.write(&mut disk, sector as u64, &new, roll(4) == 0) {
                        truth[at..at + len].copy_from_slice(&new);
                    } else {
                        assert!(len % 512 != 0 && sector + len.div_ceil(512) > SECTORS / 8 * 8, "refused {len} at {sector}");
                    }
                }
                _ => {
                    if flying.len() < 3 {
                        flying.extend(cache.take(roll(SECTORS) as u64, 1 << 16, if roll(2) == 0 { Which::All } else { Which::Files }));
                    }
                    if !flying.is_empty() && roll(2) == 0 {
                        let b = flying.swap_remove(roll(flying.len()));
                        disk.refuses = roll(4) == 0;
                        let taken = crate::pages::Dev::write(&mut disk, b.sector, &b.data);
                        disk.refuses = false;
                        cache.done(&b, taken);
                    }
                }
            }
        }
        for b in flying {
            let taken = crate::pages::Dev::write(&mut disk, b.sector, &b.data);
            cache.done(&b, taken);
        }
        let before = disk.writes;
        while let Some(b) = cache.take(0, 1 << 16, Which::All) {
            assert!(crate::pages::Dev::write(&mut disk, b.sector, &b.data));
            cache.done(&b, true);
        }
        assert!(disk.bytes == truth, "the disk has what was written");
        assert!(cache.size().0 <= (256 + 32 + 40) * PAGE && cache.size().1 == 0);
        assert!(disk.writes - before < 700, "in rows");
    }

    #[test]
    fn checksum_matches_the_specification() {
        // Worked by hand from fatgen103's ChkSum over "FOO     BAR".
        let mut sum = 0u8;
        for &b in b"FOO     BAR" {
            sum = (if sum & 1 != 0 { 0x80u8 } else { 0 }).wrapping_add(sum >> 1).wrapping_add(b);
        }
        assert_eq!(inspect::checksum(b"FOO     BAR"), sum);
    }

    #[test]
    fn aliases() {
        let none: [&str; 0] = [];
        let a = |n: &str| inspect::alias_among(n, &none).unwrap();
        assert_eq!(a("HELLO.TXT"), ("HELLO.TXT".into(), false));
        assert_eq!(a("hello.txt"), ("HELLO.TXT".into(), true));
        assert_eq!(a("Hello.Txt"), ("HELLO.TXT".into(), true));
        assert_eq!(a("long file name.txt"), ("LONGFI~1.TXT".into(), true));
        assert_eq!(a("a.b.c.d"), ("A~1.D".into(), true));
        assert_eq!(a("archive.tar.gz"), ("ARCHIV~1.GZ".into(), true));
        assert_eq!(a("extension.html"), ("EXTENS~1.HTM".into(), true));
        assert_eq!(a(".profile"), ("PROFIL~1".into(), true));
        assert_eq!(a("x y"), ("XY~1".into(), true));
        let taken = ["LONGFI~1.TXT", "LONGFI~2.TXT"];
        assert_eq!(inspect::alias_among("long file name.txt", &taken).unwrap().0, "LONGFI~3.TXT");
        let taken = ["HELLO.TXT"];
        assert_eq!(inspect::alias_among("hello.txt", &taken).unwrap().0, "HELLO~1.TXT");
    }

    #[test]
    fn names_windows_refuses() {
        for bad in ["", ".", "..", "a/b", "a\\b", "a:b", "nul", "NUL.txt", "com9", "LPT0.x",
                    "end.", "end ", "a\u{1}b"] {
            assert!(!inspect::creatable(bad), "{bad:?}");
        }
        for good in ["console", "COM10", "a b", " lead", "a..b", "ok.txt", "Ünïcode"] {
            assert!(inspect::creatable(good), "{good:?}");
        }
    }

    #[test]
    fn code_page_437_is_whole() {
        assert_eq!(inspect::cp437_len(), 128);
    }

    #[test]
    fn upcase() {
        assert!(fat::same_name("straße", "STRAßE"));
        assert!(!fat::same_name("straße", "STRASSE"));
        assert!(fat::same_name("ÿ", "Ÿ"));
        assert!(fat::same_name("łódź", "ŁÓDŹ"));
        assert!(!fat::same_name("÷", "×"));
    }

    fn fresh(spc: u8) -> (Fat, Image) {
        let mut dev = Image { bytes: format(40, spc, "MUNINN"), writes: 0, commands: 0 };
        let fs = Fat::mount(&mut dev).unwrap();
        (fs, dev)
    }

    /// A boot log's save, as the 64 GB stick is formatted (32 KiB
    /// clusters): 3.5 MB written, then written again over itself. Each
    /// is a few hundred commands, not the eight thousand single sectors
    /// it was; the contents come back; the old chain is freed and the
    /// free counts agree.
    #[test]
    fn a_big_file_saved_twice_in_few_commands() {
        let mut dev = Image { bytes: format(64, 64, "MUNINN"), writes: 0, commands: 0 };
        let fs = Fat::mount(&mut dev).unwrap();
        let free0 = free_by_table(&fs, &mut dev);
        for pass in 0..2u8 {
            let data: Vec<u8> = (0..3_500_123usize).map(|i| (i as u8) ^ pass.wrapping_mul(0x5a)).collect();
            dev.commands = 0;
            assert!(fs.create(&mut dev, "BOOT.LOG", &data).is_some(), "pass {pass}: create");
            let used = dev.commands;
            assert!(used < 400, "pass {pass}: {used} commands to write 3.5 MB");
            let e = fs.walk(&mut dev, "BOOT.LOG").unwrap();
            assert!(fs.read_file(&mut dev, &e).expect("read whole") == data, "pass {pass}: contents");
            let clusters = data.len().div_ceil(32 * 1024) as u32;
            assert_eq!(free_by_table(&fs, &mut dev), free0 - clusters, "pass {pass}: the old chain freed");
        }
        assert_eq!(free_by_table(&fs, &mut dev), free_by_fsinfo(&fs, &mut dev), "FSInfo agrees with the table");
    }

    /// A volume the kernel makes itself (`fat::format`) is one: it mounts,
    /// says what it was told, counts its free clusters right, and takes
    /// the whole scenario the others take. With the sizes its clusters
    /// change at, by the numbers, up to the 81 GiB of a laptop's partition
    /// and past what 32 bits count.
    #[test]
    fn a_volume_made_here_is_one() {
        for mib in [96usize, 300] {
            let mut dev = Image { bytes: vec![0xA5u8; mib << 20], writes: 0, commands: 0 };
            let l = fat::format(&mut dev, (mib << 11) as u64, 4096, "muninn-disk", 0x2027_0101).expect("a volume");
            let fs = Fat::mount_at(&mut dev, 0).expect("it mounts");
            assert_eq!(fs.label, "MUNINN-DISK");
            assert_eq!(fs.end(), 32 + 2 * l.fat_sectors as u64 + l.clusters as u64 * l.sectors_per_cluster as u64);
            assert!(fs.end() <= (mib << 11) as u64, "it fits what it was given");
            assert_eq!(free_by_table(&fs, &mut dev), l.clusters - 1, "everything free but the root");
            assert_eq!(free_by_table(&fs, &mut dev), free_by_fsinfo(&fs, &mut dev));
            assert!(names(&fs, &mut dev, "").is_empty(), "nothing in it: {:?}", names(&fs, &mut dev, ""));
            // Its two tables are the same, and nothing of what was there
            // before is in them or in the root.
            let (a, b) = (32 * 512, (32 + l.fat_sectors as usize) * 512);
            let len = l.fat_sectors as usize * 512;
            assert!(dev.bytes[a..a + len] == dev.bytes[b..b + len]);
            assert!(dev.bytes[a + 12..a + len].iter().all(|&x| x == 0));
            assert_eq!(dev.bytes[6 * 512..7 * 512], dev.bytes[0..512], "the boot sector's copy");
            scenario(&fs, &mut dev).unwrap();
            inplace(&fs, &mut dev).unwrap();
        }
        let of = |gib: u64| fat::Layout::of(gib << 21).unwrap();
        assert_eq!(fat::Layout::of(96 << 11).unwrap().sectors_per_cluster, 1);
        assert_eq!(fat::Layout::of(300 << 11).unwrap().sectors_per_cluster, 8);
        assert_eq!((of(7).sectors_per_cluster, of(8).sectors_per_cluster), (8, 16));
        assert_eq!((of(16).sectors_per_cluster, of(32).sectors_per_cluster), (32, 64));
        // The laptop's: 169,863,168 sectors.
        let l = fat::Layout::of(169_863_168).unwrap();
        assert_eq!(l.sectors_per_cluster, 64);
        assert!(l.fat_sectors as u64 * 128 >= l.clusters as u64 + 2, "an entry for every cluster");
        assert!(32 + 2 * l.fat_sectors as u64 + l.clusters as u64 * 64 <= 169_863_168);
        assert!(169_863_168 - (32 + 2 * l.fat_sectors as u64 + l.clusters as u64 * 64) < 64 + 2 * 8, "and little left over");
        assert_eq!(fat::Layout::of(5 << 41).unwrap().sectors, u32::MAX);
        assert!(fat::Layout::of(16 << 11).is_none(), "too small to be FAT32");
        assert!(fat::Layout::of(0).is_none());
    }

    /// The list of what the stick carries: read back as written, refused
    /// when it is cut short, changed or names anywhere but down from the
    /// root; and what is made of two of them - copy what is new, changed or
    /// gone missing, remove what the stick no longer carries, and leave
    /// alone what is in neither.
    #[test]
    fn the_list_of_what_the_stick_carries() {
        use sysman::{parse, plan, write, Carried};
        let c = |sum: u32, size: u64, path: &str| Carried { sum, size, path: path.into() };
        let stick = vec![c(0x1c291ca3, 52736, "KERNEL32.DLL"), c(0xf3b9a11, 1200, "page\\PAGE.HTM"),
                         c(7, 0, "a name with spaces.txt"), c(0xffffffff, 5 << 30, "vlc\\plugins\\x.dll")];
        let text = write(&stick);
        assert!(text.starts_with("MUNINN SYSTEM 1\n1c291ca3 52736 KERNEL32.DLL\n0f3b9a11 1200 page\\PAGE.HTM\n"));
        assert_eq!(parse(text.as_bytes()), Some(stick.clone()));
        assert_eq!(parse(write(&[]).as_bytes()), Some(vec![]));
        // The same sum zlib gives, which is what the tool that writes the
        // list uses.
        assert_eq!(journal::sum(b"123456789"), 0xCBF43926);
        assert_eq!(!journal::more(journal::more(!0, b"1234"), b"56789"), 0xCBF43926);

        for cut in 0..text.len() {
            assert_eq!(parse(text[..cut].as_bytes()), None, "cut at {cut}");
        }
        for at in 0..text.len() {
            let mut changed = text.clone().into_bytes();
            changed[at] ^= 1;
            assert_eq!(parse(&changed), None, "a bit changed at {at}");
        }
        for bad in ["\\from the root", "..\\up", "a\\..\\b", "a\\\\b", "ends\\", "a/b", "."] {
            assert_eq!(parse(write(&[c(1, 1, bad)]).as_bytes()), None, "{bad}");
        }

        // The first time: everything.
        let first = plan(&stick, &[], |_, _| false);
        assert_eq!((first.copy.len(), first.remove.len(), first.same), (4, 0, 0));
        // Nothing new: nothing.
        let again = plan(&stick, &stick, |_, _| true);
        assert_eq!((again.copy.len(), again.remove.len(), again.same), (0, 0, 4));
        // One changed, one no longer carried, one new, one gone from the
        // partition though its list has it - and case is no difference.
        let own = vec![c(0x1c291ca3, 52736, "kernel32.dll"), c(1, 1200, "page\\PAGE.HTM"),
                       c(9, 9, "OLD.DLL"), c(7, 0, "a name with spaces.txt")];
        let next = plan(&stick, &own, |path, _| path != "a name with spaces.txt");
        let copied: Vec<&str> = next.copy.iter().map(|c| c.path.as_str()).collect();
        assert_eq!(copied, ["page\\PAGE.HTM", "a name with spaces.txt", "vlc\\plugins\\x.dll"]);
        assert_eq!(next.remove, ["OLD.DLL"]);
        assert_eq!(next.same, 1);
    }

    /// When: a record's date and time to Windows' count and back, and what
    /// the driver writes when it is told the time - a file made now, one
    /// written later with its making kept, a name changed with both kept,
    /// a file put in another's place with the first one's making kept, a
    /// directory - and that with no time said, nothing is written, as it
    /// always was.
    #[test]
    fn records_say_when() {
        // 2027-01-01 12:34:56.78 UTC.
        let then: u64 = (1_798_806_896 + 11_644_473_600) * 10_000_000 + 7_800_000;
        let (date, time, hundredths) = fat::stamp(then).unwrap();
        assert_eq!((date >> 9, date >> 5 & 15, date & 31), (47, 1, 1));
        assert_eq!((time >> 11, time >> 5 & 63, time & 31, hundredths), (12, 34, 28, 78));
        assert_eq!(fat::when(date, time, hundredths), then);
        // The last day of a leap February, the first second of 1980 and
        // the last a record can hold.
        for (y, m, d, h, mi, sec) in [(2028u64, 2u64, 29u64, 23u64, 59u64, 58u64), (1980, 1, 1, 0, 0, 0), (2107, 12, 31, 23, 59, 58)] {
            let date = ((y - 1980) << 9 | m << 5 | d) as u16;
            let time = (h << 11 | mi << 5 | sec / 2) as u16;
            assert_eq!(fat::stamp(fat::when(date, time, 0)), Some((date, time, 0)), "{y}-{m}-{d}");
        }
        assert_eq!(fat::when(0, 0, 0), 0, "no date is none");
        assert_eq!(fat::stamp(0), None);
        assert_eq!(fat::stamp(116_444_736_000_000_000), None, "1970 is before a record's first year");

        let (fs, mut dev) = fresh(8);
        let later = then + 3_600 * 10_000_000;
        fat::set_now(0);
        fs.create(&mut dev, "UNSAID.TXT", b"x").unwrap();
        fat::set_now(then);
        fs.create(&mut dev, "made now.txt", b"first").unwrap();
        fs.create(&mut dev, "REPLACED.TXT", b"first").unwrap();
        fs.mkdir(&mut dev, "a folder").unwrap();
        let made = fs.walk(&mut dev, "made now.txt").unwrap();
        assert_eq!(made.created, then);
        // Written to the two seconds, looked at to the day.
        assert_eq!(made.modified, then - then % 20_000_000);
        assert_eq!(made.accessed, then - then % 864_000_000_000);
        assert_eq!(fs.walk(&mut dev, "a folder").unwrap().created, then);
        assert_eq!(fs.walk(&mut dev, "UNSAID.TXT").unwrap().created, 0);

        fat::set_now(later);
        assert!(fs.append(&mut dev, "made now.txt", b" and more"));
        fs.create(&mut dev, "REPLACED.TXT", b"second, and longer").unwrap();
        assert!(fs.rename(&mut dev, "made now.txt", "called otherwise.txt"));
        for name in ["called otherwise.txt", "REPLACED.TXT"] {
            let e = fs.walk(&mut dev, name).unwrap();
            assert_eq!(e.created, then, "{name}: made when it was made");
            assert_eq!(e.modified, later - later % 20_000_000, "{name}: written when it was written");
        }
        // And told otherwise: made in 2001, written an hour after, the
        // day it was looked at left as it is.
        let told = (981_173_106 + 11_644_473_600) * 10_000_000u64;
        let (mut place, before) = fs.locate(&mut dev, "REPLACED.TXT").unwrap();
        assert!(fs.set_times(&mut dev, &mut place, told, 0, told + 36_000_000_000));
        let e = fs.walk(&mut dev, "REPLACED.TXT").unwrap();
        assert_eq!((e.created, e.modified, e.accessed), (told, told + 36_000_000_000, before.accessed));
        assert_eq!((e.size, e.cluster), (before.size, before.cluster), "and nothing else of it changed");
        fat::set_now(0);
    }

    #[test]
    fn scenario_small_clusters() {
        let (fs, mut dev) = fresh(1);
        scenario(&fs, &mut dev).unwrap();
    }

    #[test]
    fn in_place_small_clusters() {
        let (fs, mut dev) = fresh(1);
        inplace(&fs, &mut dev).unwrap();
    }

    #[test]
    fn in_place_4k_clusters() {
        let (fs, mut dev) = fresh(8);
        inplace(&fs, &mut dev).unwrap();
    }

    #[test]
    fn scenario_4k_clusters() {
        let (fs, mut dev) = fresh(8);
        scenario(&fs, &mut dev).unwrap();
    }

    /// Positional reads through the cluster runs give the same bytes as
    /// reading the whole file, at every awkward offset: inside a sector,
    /// across sectors, across clusters, across a break in the chain.
    #[test]
    fn reads_at_an_offset_match_the_whole_file() {
        let (fs, mut dev) = fresh(1);
        // Two files written alternately so the chain of the first is in
        // pieces: a short one in between keeps taking the next cluster.
        let mut data = Vec::new();
        let mut x = 12345u32;
        for _ in 0..20_000 {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            data.push(x as u8);
        }
        fs.create(&mut dev, "A.BIN", &data[..3000]).unwrap();
        fs.create(&mut dev, "GAP.BIN", b"gap").unwrap();
        assert!(fs.append(&mut dev, "A.BIN", &data[3000..]));
        let e = fs.walk(&mut dev, "A.BIN").unwrap();
        let whole = fs.read_file(&mut dev, &e).expect("read whole");
        assert_eq!(whole, data);
        let runs = fs.extents(&mut dev, e.cluster, e.size as u64);
        assert!(!runs.is_empty());
        for &(at, len) in &[(0usize, 1usize), (1, 511), (511, 2), (500, 1100), (2999, 2), (4095, 4097),
                            (0, 20_000), (19_999, 1), (12_345, 6_789)] {
            let mut buf = vec![0u8; len];
            assert!(fs.read_extents(&mut dev, &runs, at as u64, &mut buf), "read at {at}+{len}");
            assert_eq!(&buf[..], &data[at..at + len], "bytes at {at}+{len}");
        }
        // Past the end of the runs is refused, not zero-filled.
        let mut buf = vec![0u8; 4096];
        assert!(!fs.read_extents(&mut dev, &runs, 19_000, &mut buf));
    }

    #[test]
    fn cluster_count_excludes_table_slack() {
        let (fs, _) = fresh(8);
        let total = 40 * 1024 * 1024 / 512;
        let data = total - (fs.data_start as usize);
        assert_eq!(fs.clusters as usize, data / 8);
    }

    #[test]
    fn a_directory_grows_across_clusters_for_one_name() {
        // Sixteen records to a 512-byte cluster. Fill the root to one
        // short of a cluster boundary so a long name has to straddle it.
        let (fs, mut dev) = fresh(1);
        for i in 0..14 {
            assert!(fs.create(&mut dev, &format!("F{i}.X"), b"").is_some());
        }
        let name = "a name long enough to need three records.txt";
        assert!(fs.create(&mut dev, name, b"x").is_some());
        let raw = raw_dir(&fs, &mut dev, fs.root_cluster);
        assert!(raw.len() >= 32, "the root grew");
        assert_eq!(orphans(&raw), 0);
        assert!(fs.walk(&mut dev, name).is_some());
    }
}
