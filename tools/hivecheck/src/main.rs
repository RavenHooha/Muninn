//! Holds crypt32's registry hive reader (userland/crypt32/src/hive.rs)
//! to hives on the host, the way tools/ntfscheck holds the NTFS reader
//! to ntfs-3g.
//!
//!     cargo run --release -- <hive> [key path] ...
//!
//! With only a hive, it walks the whole tree and counts keys and values,
//! reading every value's data - which is a hive Windows wrote, if it is
//! given one (C:\Users\Default\NTUSER.DAT is not loaded by a running
//! Windows and can be read). With paths, it lists those keys' subkeys and
//! values. The build's test hive (target/tlstest/SOFTWARE) is checked
//! against what tools/tlstest/mkpki.py put in it.

extern crate alloc;

#[path = "../../../kernel/src/tzrule.rs"]
#[allow(dead_code)]
mod tzrule;

#[path = "../../../userland/crypt32/src/hive.rs"]
mod hive;

use hive::{Hive, Source};
use std::io::{Read, Seek, SeekFrom};

struct File(std::fs::File, u64);

impl Source for File {
    fn size(&self) -> u64 {
        self.1
    }
    fn read_at(&mut self, offset: u64, into: &mut [u8]) -> bool {
        self.0.seek(SeekFrom::Start(offset)).is_ok() && self.0.read_exact(into).is_ok()
    }
}

fn walk(h: &mut Hive<File>, key: u32, depth: u32, counts: &mut (u64, u64, u64)) {
    counts.0 += 1;
    if depth > 64 {
        return;
    }
    for child in h.subkeys(key) {
        walk(h, child, depth + 1, counts);
    }
    for (name, _, data) in h.values(key) {
        counts.1 += 1;
        counts.2 += data.map(|d| d.len() as u64).unwrap_or_else(|| {
            eprintln!("  a value whose data did not read: {name}");
            0
        });
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let path = &args[1];
    let file = std::fs::File::open(path).expect("cannot open the hive");
    let size = file.metadata().unwrap().len();
    let mut h = match Hive::open(File(file, size)) {
        Ok(h) => h,
        Err(why) => {
            eprintln!("{path}: {why}");
            std::process::exit(1);
        }
    };
    println!("{path}: version 1.{}, {}", h.minor, if h.dirty { "dirty" } else { "clean" });
    if args.len() == 2 {
        let mut counts = (0, 0, 0);
        let root = h.root;
        walk(&mut h, root, 0, &mut counts);
        println!("  {} keys, {} values, {} bytes of value data", counts.0, counts.1, counts.2);
        return;
    }
    for p in &args[2..] {
        let Some(key) = h.path(p) else {
            println!("  {p}: not found");
            continue;
        };
        let subkeys = h.subkeys(key).len();
        println!("  {p}: {subkeys} subkeys");
        for (name, kind, data) in h.values(key) {
            println!("    value {name:?} type {kind} {} bytes", data.map(|d| d.len()).unwrap_or(0));
        }
    }
}
