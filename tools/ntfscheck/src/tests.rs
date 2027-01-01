//! Tests that need no image: the building blocks one at a time, and
//! hostile inputs that must come back as errors rather than panics.

use super::ntfs::{self, Error, Ntfs, Run, Sectors};
use super::Rng;
use core::cmp::Ordering;

/// A 1 KiB MFT record with $STANDARD_INFORMATION, $FILE_NAME and a
/// non-resident $DATA, fixups not yet applied (`protect` does that).
fn record() -> Vec<u8> {
    let mut r = vec![0u8; 1024];
    r[0..4].copy_from_slice(b"FILE");
    r[4..6].copy_from_slice(&0x30u16.to_le_bytes());
    r[6..8].copy_from_slice(&3u16.to_le_bytes());
    r[0x10..0x12].copy_from_slice(&7u16.to_le_bytes()); // sequence
    r[0x12..0x14].copy_from_slice(&1u16.to_le_bytes()); // links
    r[0x14..0x16].copy_from_slice(&0x38u16.to_le_bytes()); // first attribute
    r[0x16..0x18].copy_from_slice(&1u16.to_le_bytes()); // in use
    r[0x1C..0x20].copy_from_slice(&1024u32.to_le_bytes());
    r[0x2C..0x30].copy_from_slice(&42u32.to_le_bytes());
    let mut at = 0x38;
    // $STANDARD_INFORMATION, resident, 0x48 bytes of value.
    let si = attr_resident(0x10, &[0x11u8; 0x48]);
    r[at..at + si.len()].copy_from_slice(&si);
    at += si.len();
    // $FILE_NAME "hello.txt".
    let name: Vec<u16> = "hello.txt".encode_utf16().collect();
    let mut fname = vec![0u8; 0x42 + 2 * name.len()];
    fname[0..8].copy_from_slice(&(5u64 | 5 << 48).to_le_bytes());
    fname[0x40] = name.len() as u8;
    fname[0x41] = 1;
    for (i, u) in name.iter().enumerate() {
        fname[0x42 + 2 * i..0x44 + 2 * i].copy_from_slice(&u.to_le_bytes());
    }
    let fna = attr_resident(0x30, &fname);
    r[at..at + fna.len()].copy_from_slice(&fna);
    at += fna.len();
    // $DATA, non-resident: 16 clusters at 100, a 4-cluster hole, 8
    // clusters at 90 (a negative delta).
    let runs = [0x21u8, 0x10, 100, 0, 0x01, 0x04, 0x11, 0x08, 0xF6, 0x00];
    let len = (0x40 + runs.len() + 7) / 8 * 8;
    let d = &mut r[at..at + len];
    d[0..4].copy_from_slice(&0x80u32.to_le_bytes());
    d[4..8].copy_from_slice(&(len as u32).to_le_bytes());
    d[8] = 1;
    d[10..12].copy_from_slice(&0x40u16.to_le_bytes());
    d[0x18..0x20].copy_from_slice(&27u64.to_le_bytes()); // last VCN
    d[0x20..0x22].copy_from_slice(&0x40u16.to_le_bytes());
    d[0x28..0x30].copy_from_slice(&(28u64 * 4096).to_le_bytes());
    d[0x30..0x38].copy_from_slice(&(27u64 * 4096 + 5).to_le_bytes());
    d[0x38..0x40].copy_from_slice(&(27u64 * 4096 + 5).to_le_bytes());
    d[0x40..0x40 + runs.len()].copy_from_slice(&runs);
    at += len;
    r[at..at + 4].copy_from_slice(&0xFFFF_FFFFu32.to_le_bytes());
    at += 8;
    r[0x18..0x1C].copy_from_slice(&(at as u32).to_le_bytes());
    r
}

fn attr_resident(ty: u32, value: &[u8]) -> Vec<u8> {
    let len = (0x18 + value.len() + 7) / 8 * 8;
    let mut a = vec![0u8; len];
    a[0..4].copy_from_slice(&ty.to_le_bytes());
    a[4..8].copy_from_slice(&(len as u32).to_le_bytes());
    a[10..12].copy_from_slice(&0x18u16.to_le_bytes());
    a[0x10..0x14].copy_from_slice(&(value.len() as u32).to_le_bytes());
    a[0x14..0x16].copy_from_slice(&0x18u16.to_le_bytes());
    a[0x18..0x18 + value.len()].copy_from_slice(value);
    a
}

/// What a writer does: the last two bytes of each 512-byte stride go into
/// the update sequence array and the sequence number takes their place.
fn protect(r: &mut [u8], usn: u16) {
    let usa = u16::from_le_bytes([r[4], r[5]]) as usize;
    r[usa..usa + 2].copy_from_slice(&usn.to_le_bytes());
    for i in 0..r.len() / 512 {
        let end = (i + 1) * 512;
        let (a, b) = (r[end - 2], r[end - 1]);
        r[usa + 2 + 2 * i] = a;
        r[usa + 3 + 2 * i] = b;
        r[end - 2..end].copy_from_slice(&usn.to_le_bytes());
    }
}

#[test]
fn fixups_restore_and_detect_tears() {
    let mut plain = record();
    plain[510] = 0xAB;
    plain[511] = 0xCD;
    plain[1022] = 0x12;
    plain[1023] = 0x34;
    let mut r = plain.clone();
    protect(&mut r, 0x0102);
    assert_eq!(&r[510..512], &[2, 1]);
    let mut ok = r.clone();
    ntfs::apply_fixups(&mut ok).unwrap();
    assert_eq!(ok[..0x30], plain[..0x30]);
    assert_eq!(ok[0x38..], plain[0x38..]);

    // The second sector didn't make it to the disk: its check bytes are
    // still the old sequence number.
    let mut torn = r.clone();
    torn[1022..1024].copy_from_slice(&0x0101u16.to_le_bytes());
    assert!(ntfs::apply_fixups(&mut torn).unwrap_err().contains("torn"));

    // An update sequence array that claims the wrong size, or sits off
    // the end, is refused before it is used.
    let mut wrong = r.clone();
    wrong[6..8].copy_from_slice(&5u16.to_le_bytes());
    assert!(ntfs::apply_fixups(&mut wrong).is_err());
    let mut off = r.clone();
    off[4..6].copy_from_slice(&0x1FCu16.to_le_bytes());
    assert!(ntfs::apply_fixups(&mut off).is_err());
    assert!(ntfs::apply_fixups(&mut [0u8; 100]).is_err());
    assert!(ntfs::apply_fixups(&mut []).is_err());
}

#[test]
fn record_parses() {
    let mut r = record();
    protect(&mut r, 9);
    assert_eq!(ntfs::check_record(&mut r, 42, 1000), Ok(3));
    // Its own number is checked.
    let mut r = record();
    protect(&mut r, 9);
    assert!(ntfs::check_record(&mut r, 43, 1000).unwrap_err().contains("record 42"));
    // A run past the end of a 100-cluster volume.
    let mut r = record();
    protect(&mut r, 9);
    assert!(ntfs::check_record(&mut r, 42, 100).unwrap_err().contains("past the end"));
}

#[test]
fn runs_decode() {
    let d = |b: &[u8], s, l| ntfs::decode_runs(b, s, l, 1 << 40);
    let r = d(&[0x21, 0x10, 0x00, 0x01, 0x01, 0x04, 0x11, 0x08, 0xF0, 0x00], 0, 27).unwrap();
    assert_eq!(
        r,
        vec![
            Run { vcn: 0, lcn: Some(0x100), len: 0x10 },
            Run { vcn: 0x10, lcn: None, len: 4 },
            Run { vcn: 0x14, lcn: Some(0xF0), len: 8 },
        ]
    );
    // An extent that starts later.
    let r = d(&[0x11, 0x05, 0x20, 0x00], 100, 104).unwrap();
    assert_eq!(r, vec![Run { vcn: 100, lcn: Some(0x20), len: 5 }]);
    // Empty attribute: last VCN is one before the first.
    assert_eq!(d(&[0x00], 0, u64::MAX).unwrap(), vec![]);
    // Eight-byte offset, negative.
    let mut b = vec![0x81, 0x01];
    b.extend_from_slice(&(1u64 << 30).to_le_bytes());
    b.extend_from_slice(&[0x81, 0x01]);
    b.extend_from_slice(&(-(1i64 << 29)).to_le_bytes());
    b.push(0);
    let r = d(&b, 0, 1).unwrap();
    assert_eq!(r[1].lcn, Some(1 << 29));

    // Bad headers: zero-byte length, nine-byte length or offset.
    assert!(d(&[0x10, 0x05, 0x00], 0, 4).is_err());
    assert!(d(&[0x19, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 0], 0, 0).is_err());
    assert!(d(&[0x91, 0x01, 1, 1, 1, 1, 1, 1, 1, 1, 1, 0], 0, 0).is_err());
    // Zero length.
    assert!(d(&[0x11, 0x00, 0x05, 0x00], 0, 0).is_err());
    // No terminator.
    assert!(d(&[0x11, 0x05, 0x05], 0, 4).is_err());
    // Doesn't cover the VCNs it should.
    assert!(d(&[0x11, 0x05, 0x05, 0x00], 0, 5).is_err());
    assert!(d(&[0x11, 0x05, 0x05, 0x00], 0, 3).is_err());
    // Before the start of the volume.
    assert!(d(&[0x11, 0x05, 0xFB, 0x00], 0, 4).is_err());
    // Past the end.
    assert!(ntfs::decode_runs(&[0x11, 0x05, 0x10, 0x00], 0, 4, 20).is_err());
    assert!(ntfs::decode_runs(&[0x11, 0x05, 0x0F, 0x00], 0, 4, 20).is_ok());
    // Last before first.
    assert!(d(&[0x00], 10, 5).is_err());
}

fn boot(spc: u8, rec: u8, idx: u8) -> Vec<u8> {
    let mut b = vec![0u8; 512];
    b[0..3].copy_from_slice(&[0xEB, 0x52, 0x90]);
    b[3..11].copy_from_slice(b"NTFS    ");
    b[0x0B..0x0D].copy_from_slice(&512u16.to_le_bytes());
    b[0x0D] = spc;
    b[0x28..0x30].copy_from_slice(&(1u64 << 21).to_le_bytes()); // 1 GiB
    b[0x30..0x38].copy_from_slice(&4u64.to_le_bytes());
    b[0x38..0x40].copy_from_slice(&2u64.to_le_bytes());
    b[0x40] = rec;
    b[0x44] = idx;
    b[0x48..0x50].copy_from_slice(&0x1122_3344_5566_7788u64.to_le_bytes());
    b[510] = 0x55;
    b[511] = 0xAA;
    b
}

#[test]
fn boot_sector_checks() {
    let gib = 1u64 << 30;
    let b = ntfs::parse_boot(&boot(8, 0xF6, 1), gib).unwrap();
    assert_eq!((b.cluster_size, b.record_size, b.index_record_size), (4096, 1024, 4096));
    assert_eq!(b.total_clusters, gib / 4096);
    assert_eq!(b.serial, 0x1122_3344_5566_7788);
    // Large clusters: 0xF4 is 2^12 sectors, 2 MiB; records then must be
    // given in bytes.
    let b = ntfs::parse_boot(&boot(0xF4, 0xF4, 0xF4), gib).unwrap();
    assert_eq!((b.cluster_size, b.record_size, b.index_record_size), (2 << 20, 4096, 4096));
    // 0xF3 would be 4 MiB clusters: too big.
    assert!(matches!(ntfs::parse_boot(&boot(0xF3, 0xF6, 0xF4), gib), Err(Error::Corrupt(_))));
    // 128 sectors per cluster as itself (64 KiB).
    assert_eq!(ntfs::parse_boot(&boot(0x80, 0xF6, 0xF4), gib).unwrap().cluster_size, 65536);
    // Not a power of two.
    assert!(ntfs::parse_boot(&boot(3, 0xF6, 1), gib).is_err());
    assert!(ntfs::parse_boot(&boot(0, 0xF6, 1), gib).is_err());
    // A record size of a whole 4 KiB cluster, and silly sizes.
    assert_eq!(ntfs::parse_boot(&boot(8, 1, 1), gib).unwrap().record_size, 4096);
    assert!(ntfs::parse_boot(&boot(8, 0, 1), gib).is_err());
    assert!(ntfs::parse_boot(&boot(8, 0xEF, 1), gib).is_err()); // 128 KiB
    assert!(ntfs::parse_boot(&boot(8, 0xF8, 1), gib).is_err()); // 256 bytes
    assert!(ntfs::parse_boot(&boot(8, 0x7F, 1), gib).is_err()); // 127 clusters
    // Longer than the partition.
    assert!(ntfs::parse_boot(&boot(8, 0xF6, 1), gib - 512).is_err());
    // BitLocker, other filesystems, no signature.
    let mut fve = boot(8, 0xF6, 1);
    fve[3..11].copy_from_slice(b"-FVE-FS-");
    assert_eq!(ntfs::parse_boot(&fve, gib).unwrap_err(), Error::Bitlocker);
    let mut fat = boot(8, 0xF6, 1);
    fat[3..11].copy_from_slice(b"MSDOS5.0");
    assert_eq!(ntfs::parse_boot(&fat, gib).unwrap_err(), Error::NotNtfs);
    let mut nosig = boot(8, 0xF6, 1);
    nosig[511] = 0;
    assert_eq!(ntfs::parse_boot(&nosig, gib).unwrap_err(), Error::NotNtfs);
    assert_eq!(ntfs::parse_boot(&[0u8; 10], gib).unwrap_err(), Error::NotNtfs);
    // $MFT outside the volume.
    let mut far = boot(8, 0xF6, 1);
    far[0x30..0x38].copy_from_slice(&(1u64 << 40).to_le_bytes());
    assert!(ntfs::parse_boot(&far, gib).is_err());
}

#[test]
fn boot_record_size_minus_16() {
    // -16 is 64 KiB, the largest allowed.
    assert_eq!(ntfs::parse_boot(&boot(8, 0xF6, 0xF0), 1 << 30).unwrap().index_record_size, 65536);
}

fn upcase() -> Vec<u16> {
    (0..=0xFFFFu32)
        .map(|c| match c {
            0x61..=0x7A => (c - 0x20) as u16,
            0xE0..=0xFE if c != 0xF7 => (c - 0x20) as u16,
            _ => c as u16,
        })
        .collect()
}

#[test]
fn collation() {
    let u = upcase();
    let w = |s: &str| -> Vec<u16> { s.encode_utf16().collect() };
    assert_eq!(ntfs::collate(&u, &w("a"), &w("B")), Ordering::Less);
    assert_eq!(ntfs::collate(&u, &w("b"), &w("A")), Ordering::Greater);
    // Equal ignoring case; then raw units, upper case first.
    assert_eq!(ntfs::collate_ci(&u, &w("abc"), &w("ABC")), Ordering::Equal);
    assert_eq!(ntfs::collate(&u, &w("ABC"), &w("abc")), Ordering::Less);
    assert_eq!(ntfs::collate(&u, &w("abc"), &w("abc")), Ordering::Equal);
    // Shorter first on a common prefix.
    assert_eq!(ntfs::collate(&u, &w("ab"), &w("ABC")), Ordering::Less);
    // '_' (0x5F) sorts after letters once they are upper-cased (0x41-0x5A).
    assert_eq!(ntfs::collate(&u, &w("z"), &w("_")), Ordering::Less);
    // Through the table, not ASCII rules: ö and Ö are one letter.
    assert_eq!(ntfs::collate_ci(&u, &w("größe"), &w("GRÖßE")), Ordering::Equal);
    // A table that says nothing (all identity) makes it case-sensitive.
    let id: Vec<u16> = (0..=0xFFFFu32).map(|c| c as u16).collect();
    assert_eq!(ntfs::collate_ci(&id, &w("a"), &w("A")), Ordering::Greater);
}

fn link(tag: u32, sub: &str, flags: Option<u32>) -> Vec<u8> {
    let s: Vec<u8> = sub.encode_utf16().flat_map(|u| u.to_le_bytes()).collect();
    let mut body = Vec::new();
    body.extend_from_slice(&0u16.to_le_bytes());
    body.extend_from_slice(&(s.len() as u16).to_le_bytes());
    body.extend_from_slice(&(s.len() as u16 + 2).to_le_bytes());
    body.extend_from_slice(&0u16.to_le_bytes());
    if let Some(f) = flags {
        body.extend_from_slice(&f.to_le_bytes());
    }
    body.extend_from_slice(&s);
    body.extend_from_slice(&[0, 0]);
    let mut v = Vec::new();
    v.extend_from_slice(&tag.to_le_bytes());
    v.extend_from_slice(&(body.len() as u16).to_le_bytes());
    v.extend_from_slice(&[0, 0]);
    v.extend_from_slice(&body);
    v
}

#[test]
fn link_targets() {
    let t = |v: &[u8]| ntfs::parse_link_target(v);
    let p = |s: &[&str]| s.iter().map(|x| x.to_string()).collect::<Vec<_>>();
    assert_eq!(t(&link(0xA0000003, "\\??\\C:\\Users\\x", None)), Ok(Some((true, p(&["Users", "x"])))));
    assert_eq!(t(&link(0xA0000003, "\\??\\D:\\", None)), Ok(Some((true, vec![]))));
    assert_eq!(t(&link(0xA000000C, "..\\a\\b", Some(1))), Ok(Some((false, p(&["..", "a", "b"])))));
    assert_eq!(t(&link(0xA000000C, "\\??\\C:\\a", Some(0))), Ok(Some((true, p(&["a"])))));
    assert_eq!(t(&link(0xA000000C, "\\a", Some(1))), Ok(Some((true, p(&["a"])))));
    let off = |r: Result<Option<(bool, Vec<String>)>, Error>| matches!(r, Err(Error::Unsupported(s)) if s.contains("off this volume"));
    assert!(off(t(&link(0xA0000003, "\\??\\Volume{1234}\\", None))));
    assert!(off(t(&link(0xA000000C, "\\??\\UNC\\server\\share", Some(0)))));
    assert!(off(t(&link(0xA000000C, "\\\\server\\share", Some(1)))));
    // Not a link at all.
    assert_eq!(t(&link(0x80000017, "x", None)), Ok(None));
    // Cut off.
    let v = link(0xA000000C, "\\??\\C:\\a", Some(0));
    for n in 0..v.len() {
        assert!(t(&v[..n]).is_err() || n >= v.len() - 2, "cut at {}", n);
    }
}

#[test]
fn hostile_records_dont_panic() {
    let mut base = record();
    protect(&mut base, 0x0303);
    let mut rng = Rng(12345);
    let mut parsed = 0;
    for _ in 0..200_000 {
        let mut r = base.clone();
        for _ in 0..1 + rng.below(8) {
            let at = rng.below(r.len() as u64) as usize;
            // Bias toward the header and the attribute headers, where
            // the offsets and lengths are.
            let at = if rng.below(2) == 0 { at % 0x120 } else { at };
            r[at] = match rng.below(4) {
                0 => 0,
                1 => 0xFF,
                _ => rng.next() as u8,
            };
        }
        if ntfs::check_record(&mut r, 42, 1 << 20).is_ok() {
            parsed += 1;
        }
    }
    // Plenty of mutations land in values rather than structure.
    assert!(parsed > 1000, "{}", parsed);
}

#[test]
fn hostile_links_dont_panic() {
    let mut rng = Rng(777);
    let base = link(0xA000000C, "..\\nested\\level1\\target.txt", Some(1));
    for _ in 0..100_000 {
        let mut v = base.clone();
        for _ in 0..1 + rng.below(4) {
            let at = rng.below(v.len() as u64) as usize;
            v[at] = rng.next() as u8;
        }
        let n = rng.below(v.len() as u64 + 1) as usize;
        let _ = ntfs::parse_link_target(&v[..n]);
    }
}

/// A volume in memory.
struct Mem {
    bytes: Vec<u8>,
    sector: u32,
}

impl Sectors for Mem {
    fn read(&mut self, lba: u64, into: &mut [u8]) -> bool {
        let at = lba as usize * self.sector as usize;
        match self.bytes.get(at..at + into.len()) {
            Some(b) => {
                into.copy_from_slice(b);
                true
            }
            None => false,
        }
    }
    fn sector_size(&self) -> u32 {
        self.sector
    }
    fn sectors(&self) -> u64 {
        self.bytes.len() as u64 / self.sector as u64
    }
}

#[test]
fn hostile_volumes_dont_panic() {
    // A valid boot sector over noise, over zeros, and with the $MFT
    // pointing at a record that is ours to break.
    let mut rng = Rng(99);
    for round in 0..300 {
        let mut bytes = vec![0u8; 1 << 20];
        if round % 3 == 0 {
            for b in bytes.iter_mut() {
                *b = rng.next() as u8;
            }
        }
        let mut bs = boot(8, 0xF6, 1);
        bs[0x28..0x30].copy_from_slice(&2047u64.to_le_bytes());
        bs[0x30..0x38].copy_from_slice(&4u64.to_le_bytes());
        bytes[..512].copy_from_slice(&bs);
        if round % 3 == 2 {
            let mut r = record();
            protect(&mut r, 1);
            for _ in 0..rng.below(6) {
                let at = 0x38 + rng.below(0x100) as usize;
                r[at] = rng.next() as u8;
            }
            r[0x2C..0x30].copy_from_slice(&0u32.to_le_bytes());
            bytes[4 * 4096..4 * 4096 + 1024].copy_from_slice(&r);
        }
        let mut dev = Mem { bytes, sector: 512 };
        assert!(Ntfs::mount(&mut dev).is_err());
    }
    // BitLocker is named, through mount too.
    let mut bytes = vec![0u8; 1 << 20];
    let mut bs = boot(8, 0xF6, 1);
    bs[3..11].copy_from_slice(b"-FVE-FS-");
    bytes[..512].copy_from_slice(&bs);
    assert_eq!(Ntfs::mount(&mut Mem { bytes, sector: 512 }).err(), Some(Error::Bitlocker));
}

fn restart(in_use: u16, flags: u16, lsn: u64) -> Vec<u8> {
    let mut p = vec![0u8; 4096];
    p[0..4].copy_from_slice(b"RSTR");
    p[4..6].copy_from_slice(&0x1Eu16.to_le_bytes());
    p[6..8].copy_from_slice(&9u16.to_le_bytes());
    p[0x10..0x14].copy_from_slice(&4096u32.to_le_bytes());
    p[0x14..0x18].copy_from_slice(&4096u32.to_le_bytes());
    p[0x18..0x1A].copy_from_slice(&0x30u16.to_le_bytes());
    p[0x30..0x38].copy_from_slice(&lsn.to_le_bytes());
    p[0x3C..0x3E].copy_from_slice(&in_use.to_le_bytes());
    p[0x3E..0x40].copy_from_slice(&flags.to_le_bytes());
    protect(&mut p, 0x0505);
    p
}

#[test]
fn logfile_restart_pages() {
    assert_eq!(ntfs::restart_page(&mut restart(0xFFFF, 0, 10)), Some((10, true)));
    assert_eq!(ntfs::restart_page(&mut restart(0, 2, 11)), Some((11, true)));
    // A client still in the log and no clean flag: Windows didn't finish.
    assert_eq!(ntfs::restart_page(&mut restart(0, 0, 12)), Some((12, false)));
    let mut torn = restart(0xFFFF, 0, 10);
    torn[2046] ^= 1;
    assert_eq!(ntfs::restart_page(&mut torn), None);
    let mut other = restart(0xFFFF, 0, 10);
    other[0..4].copy_from_slice(b"RCRD");
    assert_eq!(ntfs::restart_page(&mut other), None);
}

/// GPT: a table this builds checks out, and one with a byte changed in
/// the header or in the entries is refused rather than half-believed.
#[test]
fn gpt_tables_are_checked() {
    use crate::gpt;
    let blocks = 4096u64;
    let mut disk = vec![0u8; blocks as usize * 512];
    let mut entries = vec![0u8; 128 * 128];
    entries[0..16].copy_from_slice(&gpt::BASIC_DATA);
    entries[32..40].copy_from_slice(&2048u64.to_le_bytes());
    entries[40..48].copy_from_slice(&3000u64.to_le_bytes());
    for (i, u) in "Basic data partition".encode_utf16().enumerate() {
        entries[56 + i * 2..58 + i * 2].copy_from_slice(&u.to_le_bytes());
    }
    let mut h = vec![0u8; 512];
    h[0..8].copy_from_slice(b"EFI PART");
    h[8..12].copy_from_slice(&0x00010000u32.to_le_bytes());
    h[12..16].copy_from_slice(&92u32.to_le_bytes());
    h[24..32].copy_from_slice(&1u64.to_le_bytes());
    h[32..40].copy_from_slice(&(blocks - 1).to_le_bytes());
    h[40..48].copy_from_slice(&34u64.to_le_bytes());
    h[48..56].copy_from_slice(&(blocks - 34).to_le_bytes());
    h[72..80].copy_from_slice(&2u64.to_le_bytes());
    h[80..84].copy_from_slice(&128u32.to_le_bytes());
    h[84..88].copy_from_slice(&128u32.to_le_bytes());
    h[88..92].copy_from_slice(&gpt::crc32(&entries).to_le_bytes());
    let crc = gpt::crc32(&h[..92]);
    h[16..20].copy_from_slice(&crc.to_le_bytes());
    disk[512..1024].copy_from_slice(&h);
    disk[1024..1024 + entries.len()].copy_from_slice(&entries);

    let read = |d: &Vec<u8>| {
        let d = d.clone();
        gpt::read(512, blocks, &mut move |lba, into: &mut [u8]| {
            let at = lba as usize * 512;
            match d.get(at..at + into.len()) {
                Some(src) => { into.copy_from_slice(src); true }
                None => false,
            }
        })
    };
    let t = read(&disk).expect("a good table");
    assert_eq!(t.partitions.len(), 1);
    assert_eq!(t.partitions[0].role, gpt::Role::BasicData);
    assert_eq!((t.partitions[0].first, t.partitions[0].last), (2048, 3000));
    assert_eq!(t.partitions[0].name, "Basic data partition");
    assert_eq!(gpt::guid_text(&gpt::BASIC_DATA), "EBD0A0A2-B9E5-4433-87C0-68B6B72699C7");
    // The CRC-32 GPT uses is zlib's.
    assert_eq!(gpt::crc32(b"123456789"), 0xCBF43926);

    let mut torn = disk.clone();
    torn[512 + 40] ^= 1;
    assert!(read(&torn).is_err(), "header change not caught");
    let mut torn = disk.clone();
    torn[1024 + 33] ^= 1;
    assert!(read(&torn).is_err(), "entry change not caught");
    let mut none = disk.clone();
    none[512] = b'X';
    assert!(read(&none).is_err());
}

/// A disk with a whole table, both copies, kept as the blocks that are
/// not zero: what `gpt::own` is asked about. `parts` are (type, first
/// block, last block).
fn tabled(blocks: u64, parts: &[([u8; 16], u64, u64)]) -> std::collections::BTreeMap<u64, [u8; 512]> {
    tabled_as(blocks, parts, 34, blocks - 1)
}

/// The same, with the first usable block and where the first header says
/// the second is as given: for tables whole by their checksums and wrong
/// in what they say.
fn tabled_as(blocks: u64, parts: &[([u8; 16], u64, u64)], first_usable: u64, says_second_at: u64)
    -> std::collections::BTreeMap<u64, [u8; 512]>
{
    use crate::gpt;
    let mut entries = vec![0u8; 128 * 128];
    for (i, (ty, first, last)) in parts.iter().enumerate() {
        let e = &mut entries[i * 128..(i + 1) * 128];
        e[0..16].copy_from_slice(ty);
        e[16] = i as u8 + 1;
        e[32..40].copy_from_slice(&first.to_le_bytes());
        e[40..48].copy_from_slice(&last.to_le_bytes());
    }
    let header = |mine: u64, other: u64, entries_at: u64| {
        let mut h = [0u8; 512];
        h[0..8].copy_from_slice(b"EFI PART");
        h[8..12].copy_from_slice(&0x00010000u32.to_le_bytes());
        h[12..16].copy_from_slice(&92u32.to_le_bytes());
        h[24..32].copy_from_slice(&mine.to_le_bytes());
        h[32..40].copy_from_slice(&other.to_le_bytes());
        h[40..48].copy_from_slice(&first_usable.to_le_bytes());
        h[48..56].copy_from_slice(&(blocks - 34).to_le_bytes());
        h[56] = 7;
        h[72..80].copy_from_slice(&entries_at.to_le_bytes());
        h[80..84].copy_from_slice(&128u32.to_le_bytes());
        h[84..88].copy_from_slice(&128u32.to_le_bytes());
        h[88..92].copy_from_slice(&gpt::crc32(&entries).to_le_bytes());
        let crc = gpt::crc32(&h[..92]);
        h[16..20].copy_from_slice(&crc.to_le_bytes());
        h
    };
    let mut disk = std::collections::BTreeMap::new();
    let mut mbr = [0u8; 512];
    mbr[446 + 4] = 0xEE;
    mbr[446 + 8] = 1;
    mbr[510] = 0x55;
    mbr[511] = 0xAA;
    disk.insert(0, mbr);
    disk.insert(1, header(1, says_second_at, 2));
    disk.insert(blocks - 1, header(blocks - 1, 1, blocks - 33));
    for (i, chunk) in entries.chunks(512).enumerate() {
        let mut b = [0u8; 512];
        b.copy_from_slice(chunk);
        disk.insert(2 + i as u64, b);
        disk.insert(blocks - 33 + i as u64, b);
    }
    disk
}

fn own_of(blocks: u64, disk: &std::collections::BTreeMap<u64, [u8; 512]>) -> Result<Option<crate::gpt::Own>, &'static str> {
    crate::gpt::own(512, blocks, &mut |lba, into: &mut [u8]| {
        for (i, chunk) in into.chunks_mut(512).enumerate() {
            match disk.get(&(lba + i as u64)) {
                Some(b) => chunk.copy_from_slice(&b[..chunk.len()]),
                None => chunk.fill(0),
            }
        }
        lba + (into.len() as u64).div_ceil(512) <= blocks
    })
}

/// Which blocks of somebody else's disk are Muninn's to write: the one
/// partition of its type, and only from a table that holds in every part.
/// Each way a table can fail to is tried, and each must give no leave.
#[test]
fn only_a_whole_table_gives_leave_to_write() {
    use crate::gpt::{self, BASIC_DATA, EFI_SYSTEM, MUNINN};
    const BLOCKS: u64 = 4 << 20;
    const OURS: (u64, u64) = (2_000_000, 2_999_999);
    let usual = [(EFI_SYSTEM, 2048, 4095), (BASIC_DATA, 4096, 1_999_999), (MUNINN, OURS.0, OURS.1),
                 (gpt::WINDOWS_RECOVERY, 3_000_000, 3_100_000)];
    let good = tabled(BLOCKS, &usual);
    let own = own_of(BLOCKS, &good).expect("a whole table").expect("a partition of Muninn's");
    assert_eq!((own.first, own.end, own.index), (OURS.0, OURS.1 + 1, 2));
    assert_eq!(gpt::guid_text(&MUNINN), "8C06C72A-5588-4EA4-8CB2-EEF9609457AA");

    // A whole table with nothing of Muninn's in it: no leave, and no fault.
    assert_eq!(own_of(BLOCKS, &tabled(BLOCKS, &usual[..2])), Ok(None));

    // Refused, and for the reason meant: a table turned away by some
    // other test than the one aimed at says nothing about that one.
    let refused = |what: &str, disk: &std::collections::BTreeMap<u64, [u8; 512]>, blocks: u64, why: &str| {
        match own_of(blocks, disk) {
            Err(said) => assert!(said.contains(why), "{what}: refused, but as \"{said}\""),
            Ok(got) => panic!("{what}: not refused - {got:?}"),
        }
    };
    let flipped = |at: u64, byte: usize| {
        let mut d = good.clone();
        d.entry(at).or_insert([0u8; 512])[byte] ^= 1;
        d
    };
    refused("first header changed", &flipped(1, 40), BLOCKS, "header's checksum");
    refused("second header changed", &flipped(BLOCKS - 1, 48), BLOCKS, "header's checksum");
    refused("first entries changed", &flipped(2, 2 * 128 + 32), BLOCKS, "entries' checksum");
    refused("second entries changed", &flipped(BLOCKS - 33, 2 * 128 + 40), BLOCKS, "entries' checksum");
    refused("an unused entry changed", &flipped(20, 5), BLOCKS, "entries' checksum");
    let mut d = good.clone();
    d.remove(&(BLOCKS - 1));
    refused("no second header", &d, BLOCKS, "is not one");
    let mut d = good.clone();
    d.remove(&1);
    refused("no first header", &d, BLOCKS, "is not one");
    // A disk that grew after its table was written: the second copy is no
    // longer in the last block.
    refused("the disk is longer than its table says", &good, BLOCKS + 2048, "is not one");
    // The two copies each whole, and not of the same table.
    let mut d = good.clone();
    let other = tabled(BLOCKS, &[(EFI_SYSTEM, 2048, 4095), (MUNINN, 4096, 2_999_999)]);
    for at in BLOCKS - 33..BLOCKS {
        match other.get(&at) {
            Some(b) => { d.insert(at, *b); }
            None => { d.remove(&at); }
        }
    }
    refused("two copies that differ", &d, BLOCKS, "do not say the same");
    // Block 0 giving its own account of the disk.
    let mut d = good.clone();
    d.get_mut(&0).unwrap()[446 + 16 + 4] = 0x07;
    refused("a second record in block 0", &d, BLOCKS, "protective record");
    let mut d = good.clone();
    d.remove(&0);
    refused("no protective record", &d, BLOCKS, "protective record");

    refused("two of Muninn's type", &tabled(BLOCKS, &[(MUNINN, 2048, 999_999), (MUNINN, 1_000_000, 1_999_999)]), BLOCKS, "more than one");
    refused("sharing blocks with another", &tabled(BLOCKS, &[(BASIC_DATA, 4096, 2_000_000), (MUNINN, OURS.0, OURS.1)]), BLOCKS, "share a block");
    refused("inside another", &tabled(BLOCKS, &[(BASIC_DATA, 4096, 3_500_000), (MUNINN, OURS.0, OURS.1)]), BLOCKS, "share a block");
    refused("around another", &tabled(BLOCKS, &[(MUNINN, 4096, 3_500_000), (BASIC_DATA, OURS.0, OURS.1)]), BLOCKS, "share a block");
    refused("running backwards", &tabled(BLOCKS, &[(MUNINN, OURS.1, OURS.0)]), BLOCKS, "runs backwards");
    refused("over the first table", &tabled(BLOCKS, &[(MUNINN, 2, 999_999)]), BLOCKS, "outside the usable");
    refused("over the second table", &tabled(BLOCKS, &[(MUNINN, OURS.0, BLOCKS - 2)]), BLOCKS, "outside the usable");
    refused("past the end", &tabled(BLOCKS, &[(MUNINN, OURS.0, BLOCKS + 5)]), BLOCKS, "outside the usable");
    refused("a table among the blocks it hands out", &tabled_as(BLOCKS, &usual, 20, BLOCKS - 1), BLOCKS, "among the blocks");
    refused("a first header that points elsewhere", &tabled_as(BLOCKS, &usual, 34, BLOCKS - 9), BLOCKS, "point at each other");
    refused("too small to be meant", &tabled(BLOCKS, &[(MUNINN, 2048, 4095)]), BLOCKS, "too small");
    assert!(gpt::own(4096, BLOCKS, &mut |_, _| true).is_err(), "4 KiB blocks");
    assert!(gpt::own(512, BLOCKS, &mut |_, _| false).is_err(), "a disk that cannot be read");
}

/// Files packed the way Windows packs one it keeps compressed, by wimlib
/// - somebody else's code - and unpacked by `wof.rs`: every chunk of every
/// file, in all four ways of packing, is what went in. The vectors are
/// made by `tools/ntfscheck/mkwof.py`; without them this says so and
/// passes nothing.
#[test]
fn wof_unpacks_what_wimlib_packed() {
    use crate::wof::{self, Algorithm, Layout};
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../../target/wof/vectors.bin");
    let Ok(all) = std::fs::read(path) else {
        eprintln!("no target/wof/vectors.bin - run tools/ntfscheck/mkwof.py (needs wimlib in WSL): not checked");
        return;
    };
    let (mut at, mut files, mut chunks, mut raw) = (0usize, 0, 0u64, 0u64);
    let mut kinds = std::collections::BTreeMap::new();
    while at < all.len() {
        let number = u32::from_le_bytes(all[at..at + 4].try_into().unwrap());
        let unpacked = u64::from_le_bytes(all[at + 4..at + 12].try_into().unwrap()) as usize;
        let packed = u64::from_le_bytes(all[at + 12..at + 20].try_into().unwrap()) as usize;
        let name_len = u16::from_le_bytes(all[at + 20..at + 22].try_into().unwrap()) as usize;
        let name = std::str::from_utf8(&all[at + 22..at + 22 + name_len]).unwrap();
        let stream = &all[at + 22 + name_len..][..packed];
        let want = &all[at + 22 + name_len + packed..][..unpacked];
        at += 22 + name_len + packed + unpacked;

        let algorithm = Algorithm::of(number).unwrap();
        let l = Layout::of(algorithm, unpacked as u64);
        let table = &stream[..l.table as usize];
        let mut got = vec![0u8; unpacked];
        for i in 0..l.chunks {
            let (from, len) = l.packed(table, stream.len() as u64, i).unwrap_or_else(|| panic!("{name}: chunk {i} has no place"));
            let out = &mut got[i as usize * algorithm.chunk()..][..l.unpacked(i)];
            raw += (len == out.len()) as u64;
            assert!(wof::chunk(algorithm, &stream[from as usize..][..len], out), "{name}: chunk {i} of {} did not unpack", l.chunks);
            let start = i as usize * algorithm.chunk();
            if out[..] != want[start..start + out.len()] {
                let first = out.iter().zip(&want[start..]).position(|(a, b)| a != b).unwrap();
                panic!("{name}: chunk {i} differs from byte {first} of {}", out.len());
            }
            chunks += 1;
        }
        files += 1;
        *kinds.entry(algorithm.name()).or_insert(0) += 1;
    }
    let blocks: Vec<u32> = wof::LZX_BLOCKS.iter().map(|n| n.load(std::sync::atomic::Ordering::Relaxed)).collect();
    eprintln!("wof: {files} files, {chunks} chunks ({raw} stored as they are), {kinds:?}; LZX blocks verbatim {}, aligned {}, as they are {}",
              blocks[1], blocks[2], blocks[3]);
    assert!(files >= 40 && kinds.len() == 4, "too few vectors to mean anything");
    // wimlib stores a chunk that will not shrink as it is and never writes
    // LZX's own "as it is" block; that one is made by hand below.
    assert!(raw > 0 && blocks[1] > 0 && blocks[2] > 0, "not every kind of chunk and block was met");
}

/// LZX's third kind of block - bytes as they are, after the three
/// remembered offsets - which wimlib never writes and Windows may. Made
/// here by hand from the format's description: its three bits, a length,
/// the bits left over to the next sixteen, twelve bytes of offsets, the
/// bytes, and one more when there is an odd number of them.
#[test]
fn wof_lzx_blocks_stored_as_they_are() {
    use crate::wof::{self, Algorithm};
    for len in [11usize, 12, 300, 301, 20_000] {
        let want: Vec<u8> = (0..len).map(|i| (i * 7 + i / 13) as u8).collect();
        // 011, then 0 and sixteen bits of length: twenty bits, from the
        // top of two words, each written low byte first.
        let bits: u32 = 0b011 << 29 | (len as u32) << 12;
        let mut packed = vec![(bits >> 16) as u8, (bits >> 24) as u8, bits as u8, (bits >> 8) as u8];
        for _ in 0..3 {
            packed.extend_from_slice(&1u32.to_le_bytes());
        }
        packed.extend_from_slice(&want);
        if len % 2 == 1 {
            packed.push(0);
        }
        let mut got = vec![0u8; len];
        assert!(wof::chunk(Algorithm::Lzx, &packed, &mut got), "{len} bytes did not unpack");
        // No `call` in these bytes is rewritten: none of them is E8
        // followed by an address in range... so they come back as they are.
        let mut plain = want.clone();
        let mut i = 0;
        while plain.len() > 10 && i < plain.len() - 10 {
            if plain[i] == 0xE8 {
                let t = i32::from_le_bytes(plain[i + 1..i + 5].try_into().unwrap());
                let back = if t >= 0 { (t < 12_000_000).then(|| t - i as i32) } else { (t >= -(i as i32)).then(|| t + 12_000_000) };
                if let Some(d) = back {
                    plain[i + 1..i + 5].copy_from_slice(&d.to_le_bytes());
                }
                i += 5;
            } else {
                i += 1;
            }
        }
        assert_eq!(got, plain, "{len} bytes");
    }
}

/// What is not a chunk is refused and nothing is read or written past an
/// end: every vector's first chunk cut short at each length, and with
/// each of its first bytes changed, unpacks or does not, and never panics.
#[test]
fn wof_hostile_chunks_dont_panic() {
    use crate::wof::{self, Algorithm, Layout};
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../../target/wof/vectors.bin");
    let mut tried = 0u64;
    let mut rng = 0x2027_0101u32;
    let mut next = move || { rng ^= rng << 13; rng ^= rng >> 17; rng ^= rng << 5; rng };
    // With nothing to go on: noise, as every kind of chunk.
    for algorithm in [Algorithm::Xpress4k, Algorithm::Lzx, Algorithm::Xpress8k, Algorithm::Xpress16k] {
        for len in [0usize, 1, 2, 255, 256, 257, 300, 1000, 5000] {
            for _ in 0..40 {
                let noise: Vec<u8> = (0..len).map(|_| next() as u8).collect();
                let mut out = vec![0u8; algorithm.chunk()];
                let _ = wof::chunk(algorithm, &noise, &mut out);
                tried += 1;
            }
        }
    }
    if let Ok(all) = std::fs::read(path) {
        let mut at = 0usize;
        while at < all.len() {
            let number = u32::from_le_bytes(all[at..at + 4].try_into().unwrap());
            let unpacked = u64::from_le_bytes(all[at + 4..at + 12].try_into().unwrap()) as usize;
            let packed = u64::from_le_bytes(all[at + 12..at + 20].try_into().unwrap()) as usize;
            let name_len = u16::from_le_bytes(all[at + 20..at + 22].try_into().unwrap()) as usize;
            let stream = &all[at + 22 + name_len..][..packed];
            at += 22 + name_len + packed + unpacked;
            let algorithm = Algorithm::of(number).unwrap();
            let l = Layout::of(algorithm, unpacked as u64);
            let Some((from, len)) = l.packed(&stream[..l.table as usize], stream.len() as u64, 0) else { continue };
            let chunk = &stream[from as usize..][..len];
            let mut out = vec![0u8; l.unpacked(0)];
            for cut in (0..chunk.len()).step_by(1 + chunk.len() / 200) {
                let _ = wof::chunk(algorithm, &chunk[..cut], &mut out);
                tried += 1;
            }
            for _ in 0..200 {
                let mut changed = chunk.to_vec();
                let n = next() as usize % changed.len();
                changed[n] ^= 1 << (next() % 8);
                let _ = wof::chunk(algorithm, &changed, &mut out);
                tried += 1;
            }
            // And a table that lies about where its chunks are.
            let mut table = stream[..l.table as usize].to_vec();
            for b in table.iter_mut().step_by(3) {
                *b ^= 0xA5;
            }
            for i in 0..l.chunks.min(64) {
                if let Some((from, len)) = l.packed(&table, stream.len() as u64, i) {
                    assert!(from as usize + len <= stream.len(), "a chunk placed outside its stream");
                }
            }
        }
    }
    assert!(tried > 1000);
}
