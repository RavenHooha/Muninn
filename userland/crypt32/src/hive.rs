//! A registry hive file, read.
//!
//! Windows keeps HKEY_LOCAL_MACHINE\SOFTWARE in one file,
//! `%SystemRoot%\System32\config\SOFTWARE`, in the format its
//! configuration manager writes ("regf"). The machine's trusted roots are
//! keys in it. This reads that file through ordinary file calls, which on
//! the laptop reach Windows' own partition, read-only.
//!
//! The format, as far as this needs it:
//!
//! - A 4096-byte base block: "regf", two sequence numbers that differ
//!   while a write is in progress (or its log has not been folded back
//!   in), the version, the offset of the root key, the length of the
//!   data, and an XOR checksum of the first 508 bytes.
//! - Then "hbin" blocks holding cells. A cell is a signed 32-bit size -
//!   negative when in use - and its contents. Every offset in the format
//!   is from the start of the first hbin, 4096 bytes in.
//! - A key is an "nk" cell: its name, how many subkeys and values it has
//!   and where their lists are. A subkey list is "lf", "lh" (offsets with
//!   a name hint or hash), "li" (offsets) or "ri" (a list of lists). A
//!   value is a "vk" cell: name, type, length, and where the data is -
//!   in the offset field itself when four bytes or fewer, in one cell, or
//!   (past 16344 bytes) in a "db" cell listing the segments.
//!
//! Nothing here believes a length or an offset without checking it
//! against the file: a hive is the user's own Windows' and not hostile,
//! but a reader that follows a bad offset off the end of a buffer is a
//! bug whatever the file's intent.
//!
//! What this does not do: replay the transaction logs (SOFTWARE.LOG1,
//! .LOG2). When the base block's sequence numbers differ, Windows had
//! changes in its logs not yet written to the file - the last few seconds
//! before an unclean shutdown, or a Fast Startup. This reads the file as
//! it is and says so. A root installed in that window is not seen, which
//! fails closed; one removed in it would still be seen, which is the
//! gap, stated.

use alloc::vec::Vec;

pub trait Source {
    fn size(&self) -> u64;
    fn read_at(&mut self, offset: u64, into: &mut [u8]) -> bool;
}

const BASE: u64 = 4096;
const PAGE: usize = 4096;
const PAGES: usize = 64;

pub struct Hive<S: Source> {
    source: S,
    /// Bytes of hive-bin data after the base block.
    data: u64,
    pub root: u32,
    pub dirty: bool,
    pub minor: u32,
    cache: Vec<(u64, Vec<u8>)>,
    next: usize,
}

impl<S: Source> Hive<S> {
    pub fn open(mut source: S) -> Result<Hive<S>, &'static str> {
        let mut base = [0u8; 512];
        if source.size() < BASE + 32 || !source.read_at(0, &mut base) {
            return Err("too short to be a hive");
        }
        if &base[0..4] != b"regf" {
            return Err("not a registry hive");
        }
        let word = |at: usize| u32::from_le_bytes([base[at], base[at + 1], base[at + 2], base[at + 3]]);
        let mut sum = 0u32;
        for i in 0..127 {
            sum ^= word(i * 4);
        }
        if sum == 0xFFFF_FFFF {
            sum = 0xFFFF_FFFE;
        } else if sum == 0 {
            sum = 1;
        }
        if sum != word(508) {
            return Err("its header checksum is wrong");
        }
        let (primary, secondary) = (word(4), word(8));
        let (major, minor) = (word(20), word(24));
        if major != 1 || !(2..=6).contains(&minor) {
            return Err("a hive version this does not read");
        }
        if word(28) != 0 {
            return Err("a log or alternate file, not a primary hive");
        }
        if word(32) != 1 {
            return Err("not in the direct-memory-load format");
        }
        let root = word(36);
        let data = word(40) as u64;
        if data == 0 || data % 4096 != 0 || BASE + data > source.size() {
            return Err("its data length runs past the end of the file");
        }
        let mut hive = Hive {
            source,
            data,
            root,
            dirty: primary != secondary,
            minor,
            cache: Vec::new(),
            next: 0,
        };
        let mut first = [0u8; 4];
        if !hive.read(BASE, &mut first) || &first != b"hbin" {
            return Err("no hive bin where the first should be");
        }
        if hive.key_name(root).is_none() {
            return Err("its root key does not read");
        }
        Ok(hive)
    }

    /// Reads bytes at a file offset through a small cache of pages.
    fn read(&mut self, offset: u64, into: &mut [u8]) -> bool {
        let mut done = 0usize;
        while done < into.len() {
            let at = offset + done as u64;
            let page = at / PAGE as u64;
            let within = (at % PAGE as u64) as usize;
            let index = match self.cache.iter().position(|(p, _)| *p == page) {
                Some(i) => i,
                None => {
                    let start = page * PAGE as u64;
                    let length = (self.source.size().saturating_sub(start)).min(PAGE as u64) as usize;
                    if length == 0 {
                        return false;
                    }
                    let mut buffer = alloc::vec![0u8; length];
                    if !self.source.read_at(start, &mut buffer) {
                        return false;
                    }
                    if self.cache.len() < PAGES {
                        self.cache.push((page, buffer));
                        self.cache.len() - 1
                    } else {
                        let slot = self.next % PAGES;
                        self.next += 1;
                        self.cache[slot] = (page, buffer);
                        slot
                    }
                }
            };
            let buffer = &self.cache[index].1;
            if within >= buffer.len() {
                return false;
            }
            let take = (buffer.len() - within).min(into.len() - done);
            into[done..done + take].copy_from_slice(&buffer[within..within + take]);
            done += take;
        }
        true
    }

    /// A cell's contents: an allocated cell inside the data.
    fn cell(&mut self, offset: u32) -> Option<Vec<u8>> {
        let offset = offset as u64;
        if offset % 8 != 0 || offset + 8 > self.data {
            return None;
        }
        let mut head = [0u8; 4];
        if !self.read(BASE + offset, &mut head) {
            return None;
        }
        let size = i32::from_le_bytes(head);
        if size >= 0 {
            // A free cell, where a key or value was expected.
            return None;
        }
        let size = size.unsigned_abs() as u64;
        if size < 8 || offset + size > self.data || size > 64 * 1024 * 1024 {
            return None;
        }
        let mut body = alloc::vec![0u8; (size - 4) as usize];
        if !self.read(BASE + offset + 4, &mut body) {
            return None;
        }
        Some(body)
    }

    /// A key's name, upper-cased where ASCII, as UTF-16 units for
    /// comparison. Names are case-insensitive in the registry.
    fn key_name(&mut self, key: u32) -> Option<Vec<u16>> {
        let nk = self.cell(key)?;
        if nk.len() < 76 || &nk[0..2] != b"nk" {
            return None;
        }
        let flags = u16::from_le_bytes([nk[2], nk[3]]);
        let length = u16::from_le_bytes([nk[72], nk[73]]) as usize;
        let raw = nk.get(76..76 + length)?;
        Some(name_units(raw, flags & 0x20 != 0))
    }

    /// The offsets of a key's subkeys' nk cells.
    pub fn subkeys(&mut self, key: u32) -> Vec<u32> {
        self.entries(key).into_iter().map(|(offset, _)| offset).collect()
    }

    /// A key's subkey list: each nk offset with the list's hint for it -
    /// "lf" keeps the name's first four characters, "lh" a hash of the
    /// upper-cased name, "li" and "ri" nothing.
    fn entries(&mut self, key: u32) -> Vec<(u32, Hint)> {
        let mut out = Vec::new();
        let Some(nk) = self.cell(key) else { return out };
        if nk.len() < 76 || &nk[0..2] != b"nk" {
            return out;
        }
        let count = le32(&nk, 20);
        let list = le32(&nk, 28);
        if count == 0 || count > 1_000_000 {
            return out;
        }
        self.list_into(list, &mut out, 0);
        out
    }

    fn list_into(&mut self, list: u32, out: &mut Vec<(u32, Hint)>, depth: u32) {
        if depth > 2 {
            return;
        }
        let Some(cell) = self.cell(list) else { return };
        if cell.len() < 4 {
            return;
        }
        let count = u16::from_le_bytes([cell[2], cell[3]]) as usize;
        let kind = [cell[0], cell[1]];
        match &kind {
            b"lf" | b"lh" => {
                for i in 0..count {
                    let Some(b) = cell.get(4 + i * 8..12 + i * 8) else { return };
                    let offset = u32::from_le_bytes([b[0], b[1], b[2], b[3]]);
                    let hint = if &kind == b"lf" {
                        Hint::Prefix([b[4], b[5], b[6], b[7]])
                    } else {
                        Hint::Hash(u32::from_le_bytes([b[4], b[5], b[6], b[7]]))
                    };
                    out.push((offset, hint));
                }
            }
            b"li" => {
                for i in 0..count {
                    let Some(b) = cell.get(4 + i * 4..8 + i * 4) else { return };
                    out.push((u32::from_le_bytes([b[0], b[1], b[2], b[3]]), Hint::None));
                }
            }
            b"ri" => {
                for i in 0..count {
                    let Some(b) = cell.get(4 + i * 4..8 + i * 4) else { return };
                    let sub = u32::from_le_bytes([b[0], b[1], b[2], b[3]]);
                    self.list_into(sub, out, depth + 1);
                }
            }
            _ => {}
        }
    }

    /// The subkey of this name, compared without case.
    ///
    /// The list's hints say which entries can be the one, so those are
    /// read first and a key with a thousand siblings costs one or two
    /// reads. A hint is only ever used to choose the order: if nothing it
    /// points at matches, every entry is compared by name, so a hint
    /// computed differently from Windows' (a name outside ASCII) costs
    /// time and never a miss.
    pub fn subkey(&mut self, key: u32, name: &str) -> Option<u32> {
        let wanted: Vec<u16> = name.encode_utf16().map(upper).collect();
        let hash = wanted.iter().fold(0u32, |h, &c| h.wrapping_mul(37).wrapping_add(c as u32));
        let mut prefix = [0u8; 4];
        for (i, &c) in wanted.iter().take(4).enumerate() {
            prefix[i] = if c < 0x80 { c as u8 } else { 0 };
        }
        let entries = self.entries(key);
        let likely = |hint: &Hint| match hint {
            Hint::Hash(h) => *h == hash,
            Hint::Prefix(p) => p.eq_ignore_ascii_case(&prefix),
            Hint::None => false,
        };
        for pass in 0..2 {
            for (offset, hint) in &entries {
                if likely(hint) != (pass == 0) {
                    continue;
                }
                if self.key_name(*offset).as_deref() == Some(&wanted[..]) {
                    return Some(*offset);
                }
            }
        }
        None
    }

    /// A key by its path from the root, `\` between the parts.
    pub fn path(&mut self, path: &str) -> Option<u32> {
        let mut key = self.root;
        for part in path.split('\\').filter(|p| !p.is_empty()) {
            key = self.subkey(key, part)?;
        }
        Some(key)
    }

    /// A key's value by name (empty for the default value): its type and
    /// data.
    pub fn value(&mut self, key: u32, name: &str) -> Option<(u32, Vec<u8>)> {
        let nk = self.cell(key)?;
        if nk.len() < 76 || &nk[0..2] != b"nk" {
            return None;
        }
        let count = le32(&nk, 36) as usize;
        let list = le32(&nk, 40);
        if count == 0 || count > 100_000 {
            return None;
        }
        let offsets = self.cell(list)?;
        let wanted: Vec<u16> = name.encode_utf16().map(upper).collect();
        for i in 0..count {
            let at = offsets.get(i * 4..i * 4 + 4)?;
            let vk_offset = u32::from_le_bytes([at[0], at[1], at[2], at[3]]);
            let Some(vk) = self.cell(vk_offset) else { continue };
            if vk.len() < 20 || &vk[0..2] != b"vk" {
                continue;
            }
            let name_length = u16::from_le_bytes([vk[2], vk[3]]) as usize;
            let flags = u16::from_le_bytes([vk[16], vk[17]]);
            let Some(raw) = vk.get(20..20 + name_length) else { continue };
            if name_units(raw, flags & 1 != 0) != wanted {
                continue;
            }
            let kind = le32(&vk, 12);
            return self.value_data(&vk).map(|d| (kind, d));
        }
        None
    }

    /// Every value of a key: its name, type and data (None for data
    /// that did not read). For tools/hivecheck, which walks whole hives.
    #[allow(dead_code)]
    pub fn values(&mut self, key: u32) -> Vec<(alloc::string::String, u32, Option<Vec<u8>>)> {
        let mut out = Vec::new();
        let Some(nk) = self.cell(key) else { return out };
        if nk.len() < 76 || &nk[0..2] != b"nk" {
            return out;
        }
        let count = le32(&nk, 36) as usize;
        if count == 0 || count > 100_000 {
            return out;
        }
        let Some(offsets) = self.cell(le32(&nk, 40)) else { return out };
        for i in 0..count {
            let Some(at) = offsets.get(i * 4..i * 4 + 4) else { break };
            let Some(vk) = self.cell(u32::from_le_bytes([at[0], at[1], at[2], at[3]])) else { continue };
            if vk.len() < 20 || &vk[0..2] != b"vk" {
                continue;
            }
            let name_length = u16::from_le_bytes([vk[2], vk[3]]) as usize;
            let flags = u16::from_le_bytes([vk[16], vk[17]]);
            let Some(raw) = vk.get(20..20 + name_length) else { continue };
            let name = alloc::string::String::from_utf16_lossy(&name_units(raw, flags & 1 != 0));
            out.push((name, le32(&vk, 12), self.value_data(&vk)));
        }
        out
    }

    fn value_data(&mut self, vk: &[u8]) -> Option<Vec<u8>> {
        let size = le32(vk, 4);
        let offset = le32(vk, 8);
        if size & 0x8000_0000 != 0 {
            // Stored in the offset field itself.
            let length = (size & 0x7FFF_FFFF) as usize;
            if length > 4 {
                return None;
            }
            return Some(vk[8..8 + length].to_vec());
        }
        let length = size as usize;
        if length > 16 * 1024 * 1024 {
            return None;
        }
        if length > 16344 && self.minor >= 4 {
            let db = self.cell(offset)?;
            if db.len() < 8 || &db[0..2] != b"db" {
                return None;
            }
            let segments = u16::from_le_bytes([db[2], db[3]]) as usize;
            let list = self.cell(le32(&db, 4))?;
            let mut out = Vec::with_capacity(length);
            for i in 0..segments {
                let at = list.get(i * 4..i * 4 + 4)?;
                let segment = self.cell(u32::from_le_bytes([at[0], at[1], at[2], at[3]]))?;
                let take = segment.len().min(16344).min(length - out.len());
                out.extend_from_slice(&segment[..take]);
                if out.len() == length {
                    break;
                }
            }
            return if out.len() == length { Some(out) } else { None };
        }
        let cell = self.cell(offset)?;
        cell.get(..length).map(|d| d.to_vec())
    }
}

enum Hint {
    None,
    Prefix([u8; 4]),
    Hash(u32),
}

fn le32(bytes: &[u8], at: usize) -> u32 {
    match bytes.get(at..at + 4) {
        Some(b) => u32::from_le_bytes([b[0], b[1], b[2], b[3]]),
        None => 0,
    }
}

fn upper(unit: u16) -> u16 {
    if (b'a' as u16..=b'z' as u16).contains(&unit) { unit - 32 } else { unit }
}

/// A stored name as upper-cased UTF-16: Latin-1 bytes when the
/// compressed flag is set, UTF-16LE otherwise.
fn name_units(raw: &[u8], compressed: bool) -> Vec<u16> {
    if compressed {
        raw.iter().map(|&b| upper(b as u16)).collect()
    } else {
        raw.chunks_exact(2).map(|p| upper(u16::from_le_bytes([p[0], p[1]]))).collect()
    }
}
