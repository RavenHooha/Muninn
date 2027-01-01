//! Files Windows keeps compressed: its overlay filter's own format
//! ("WOF" - what `compact /exe` and CompactOS make).
//!
//! Such a file looks empty on the disk: its unnamed data is a hole as
//! long as the file. What it holds is in a second stream of the same
//! file, `WofCompressedData`, and a reparse point says how that was
//! packed. Windows unpacks it as it is read, and a program never knows.
//! Google's Chrome installs its 55 language files this way, and stopped
//! at the first of them here (2027-01-01).
//!
//! The stream is the file cut into chunks of one size - 4, 8 or 16 KiB
//! for XPRESS, 32 KiB for LZX - each packed by itself, so that any part
//! of the file can be read without the parts before it. It begins with a
//! table of where each chunk but the first starts, counted from the
//! table's end: four bytes a chunk (eight when the file is 4 GiB or
//! more). A chunk that would not shrink is stored as it is, and is known
//! by being as long packed as unpacked.
//!
//! Two ways of packing:
//!
//! - **XPRESS with Huffman codes** ([MS-XCA] 2.2): 512 symbols - 256
//!   bytes and 256 "copy from behind" - with the length of each one's
//!   code in the chunk's first 256 bytes, four bits each.
//! - **LZX** as WIM files have it: a 32 KiB window, blocks that carry
//!   their own codes, three offsets remembered from the last matches,
//!   and x86 `call` targets rewritten so that they pack better.
//!
//! The formats are Microsoft's, published in [MS-XCA] and in the LZX
//! description that came with the Cabinet SDK; the places where the WIM
//! kind of LZX differs from that one are known from wimlib's
//! documentation of them. The code here is Muninn's own.
//!
//! Nothing in this file reads a disk, and it is built on the computer it
//! is written on as well (`tools/ntfscheck`), where what it unpacks is
//! held against what wimlib - another implementation - packed.

use alloc::vec::Vec;

/// How a file's chunks are packed: the number the reparse point gives.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Algorithm {
    Xpress4k,
    Lzx,
    Xpress8k,
    Xpress16k,
}

impl Algorithm {
    pub fn of(n: u32) -> Option<Algorithm> {
        match n {
            0 => Some(Algorithm::Xpress4k),
            1 => Some(Algorithm::Lzx),
            2 => Some(Algorithm::Xpress8k),
            3 => Some(Algorithm::Xpress16k),
            _ => None,
        }
    }

    /// Bytes of the file in each chunk but the last.
    pub fn chunk(self) -> usize {
        match self {
            Algorithm::Xpress4k => 4 << 10,
            Algorithm::Xpress8k => 8 << 10,
            Algorithm::Xpress16k => 16 << 10,
            Algorithm::Lzx => 32 << 10,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Algorithm::Xpress4k => "XPRESS4K",
            Algorithm::Xpress8k => "XPRESS8K",
            Algorithm::Xpress16k => "XPRESS16K",
            Algorithm::Lzx => "LZX",
        }
    }
}

/// What a WOF reparse point says, from its bytes as they are on the
/// disk (tag, length, and then the filter's two small records): which
/// algorithm, if it is a file packed by the filter itself. Files backed
/// by a WIM image somewhere else are the other provider, and are not
/// this.
pub fn reparse(data: &[u8]) -> Option<Algorithm> {
    let u32_at = |o: usize| data.get(o..o + 4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]));
    // WOF_EXTERNAL_INFO: version 1, provider 2 (file).
    // FILE_PROVIDER_EXTERNAL_INFO_V1: version 1, algorithm.
    if u32_at(8)? != 1 || u32_at(12)? != 2 || u32_at(16)? != 1 {
        return None;
    }
    Algorithm::of(u32_at(20)?)
}

/// Where the chunks of a file of `size` bytes are in its packed stream.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Layout {
    pub algorithm: Algorithm,
    pub size: u64,
    pub chunks: u64,
    /// Bytes of each entry of the table, and of the whole table.
    pub entry: usize,
    pub table: u64,
}

impl Layout {
    pub fn of(algorithm: Algorithm, size: u64) -> Layout {
        let chunks = size.div_ceil(algorithm.chunk() as u64);
        let entry = if size > u32::MAX as u64 { 8 } else { 4 };
        Layout { algorithm, size, chunks, entry, table: chunks.saturating_sub(1) * entry as u64 }
    }

    /// How many bytes of the file chunk `i` holds.
    pub fn unpacked(&self, i: u64) -> usize {
        let chunk = self.algorithm.chunk() as u64;
        (self.size - i * chunk).min(chunk) as usize
    }

    /// Where chunk `i` is in the stream and how long, from the table's
    /// bytes and the stream's length. None for a table that does not
    /// hold: a chunk that ends before it begins, is longer unpacked than
    /// packed allows, or lies outside the stream.
    pub fn packed(&self, table: &[u8], stream: u64, i: u64) -> Option<(u64, usize)> {
        if i >= self.chunks {
            return None;
        }
        let at = |n: u64| -> Option<u64> {
            if n == 0 {
                return Some(0);
            }
            let o = (n - 1) as usize * self.entry;
            let b = table.get(o..o + self.entry)?;
            Some(if self.entry == 4 {
                u32::from_le_bytes([b[0], b[1], b[2], b[3]]) as u64
            } else {
                u64::from_le_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]])
            })
        };
        let data = stream.checked_sub(self.table)?;
        let from = at(i)?;
        let to = if i + 1 == self.chunks { data } else { at(i + 1)? };
        let len = to.checked_sub(from)?;
        if to > data || len == 0 || len > self.unpacked(i) as u64 {
            return None;
        }
        Some((self.table + from, len as usize))
    }
}

/// One chunk unpacked into `out`, which is as long as the chunk is
/// unpacked. False for bytes that are not a chunk of this kind.
pub fn chunk(algorithm: Algorithm, packed: &[u8], out: &mut [u8]) -> bool {
    if packed.len() == out.len() {
        out.copy_from_slice(packed);
        return true;
    }
    match algorithm {
        Algorithm::Lzx => lzx(packed, out).is_some(),
        _ => xpress(packed, out).is_some(),
    }
}

// ---- codes ----------------------------------------------------------

/// A Huffman code given as the length of each symbol's codeword, the
/// codewords being handed out in order of length and then of symbol, as
/// both formats do. Read a bit at a time from the top.
struct Code {
    /// How many symbols have each length.
    count: [u16; 17],
    /// The symbols, in the order of their codewords.
    symbols: Vec<u16>,
}

impl Code {
    /// None for lengths no code can have: more codewords of some length
    /// than there are. One that leaves codewords unused is taken - there
    /// are blocks with a single symbol - and a codeword nobody has is
    /// found out when it is read.
    fn new(lens: &[u8]) -> Option<Code> {
        let mut count = [0u16; 17];
        for &l in lens {
            *count.get_mut(l as usize)? += 1;
        }
        count[0] = 0;
        let mut left = 1i32;
        for len in 1..=16 {
            left = (left << 1) - count[len] as i32;
            if left < 0 {
                return None;
            }
        }
        let mut at = [0u16; 18];
        for len in 1..=16 {
            at[len + 1] = at[len] + count[len];
        }
        // At most 656 symbols.
        let mut symbols = alloc::vec![0u16; at[17] as usize];
        for (sym, &l) in lens.iter().enumerate() {
            if l != 0 {
                symbols[at[l as usize] as usize] = sym as u16;
                at[l as usize] += 1;
            }
        }
        Some(Code { count, symbols })
    }

    /// The symbol whose codeword the top bits of `next` (sixteen bits,
    /// the first to come in bit 15) begin with, and how long it is.
    fn read(&self, next: u32) -> Option<(u16, u32)> {
        let (mut code, mut first, mut index) = (0i32, 0i32, 0i32);
        for len in 1..=16u32 {
            code |= (next >> (16 - len) & 1) as i32;
            let count = self.count[len as usize] as i32;
            if code - count < first {
                return self.symbols.get((index + code - first) as usize).map(|&s| (s, len));
            }
            index += count;
            first = (first + count) << 1;
            code <<= 1;
        }
        None
    }
}

/// `len` bytes from `offset` back, a byte at a time: a match may run
/// into what it is writing.
fn copy(out: &mut [u8], at: usize, offset: usize, len: usize) -> Option<usize> {
    if offset == 0 || offset > at || len > out.len() - at {
        return None;
    }
    for i in at..at + len {
        out[i] = out[i - offset];
    }
    Some(at + len)
}

// ---- XPRESS ---------------------------------------------------------

/// [MS-XCA] 2.2. Bits come sixteen at a time, the low byte first, and
/// are used from the top; a long match's length is in whole bytes that
/// lie in the same stream, where the bits are not.
fn xpress(packed: &[u8], out: &mut [u8]) -> Option<()> {
    let table = packed.get(..256)?;
    let mut lens = [0u8; 512];
    for (i, &b) in table.iter().enumerate() {
        lens[2 * i] = b & 15;
        lens[2 * i + 1] = b >> 4;
    }
    let code = Code::new(&lens)?;
    let mut pos = 256usize;
    // Past the end there are zeroes: the last bits of a chunk are looked
    // at with more behind them than it has.
    let byte = |pos: &mut usize| -> u32 {
        let b = packed.get(*pos).copied().unwrap_or(0) as u32;
        *pos += 1;
        b
    };
    let word = |pos: &mut usize| -> u32 { byte(pos) | byte(pos) << 8 };
    let mut bits = word(&mut pos) << 16;
    bits |= word(&mut pos);
    let mut spare = 16i32;
    let mut at = 0usize;
    while at < out.len() {
        let (sym, used) = code.read(bits >> 16)?;
        bits <<= used;
        spare -= used as i32;
        if spare < 0 {
            bits |= word(&mut pos) << -spare;
            spare += 16;
        }
        if sym < 256 {
            out[at] = sym as u8;
            at += 1;
            continue;
        }
        let sym = sym as u32 - 256;
        let (mut len, offset_bits) = (sym & 15, sym >> 4);
        if len == 15 {
            len = byte(&mut pos);
            if len == 255 {
                len = word(&mut pos);
                if len == 0 {
                    len = word(&mut pos);
                    len |= word(&mut pos) << 16;
                }
                len = len.checked_sub(15)?;
            }
            len = len.checked_add(15)?;
        }
        let len = len.checked_add(3)? as usize;
        let offset = (if offset_bits == 0 { 0 } else { bits >> (32 - offset_bits) }) + (1 << offset_bits);
        bits <<= offset_bits;
        spare -= offset_bits as i32;
        if spare < 0 {
            bits |= word(&mut pos) << -spare;
            spare += 16;
        }
        at = copy(out, at, offset as usize, len)?;
    }
    Some(())
}

// ---- LZX ------------------------------------------------------------

/// Bits of an LZX stream: sixteen at a time, the low byte first, used
/// from the top.
struct Bits<'a> {
    from: &'a [u8],
    pos: usize,
    /// The bits read and not used, in the low `have` bits.
    held: u32,
    have: u32,
}

impl Bits<'_> {
    /// At least `n` bits held, `n` at most 17. Past the end, zeroes.
    fn ensure(&mut self, n: u32) {
        while self.have < n {
            let lo = self.from.get(self.pos).copied().unwrap_or(0) as u32;
            let hi = self.from.get(self.pos + 1).copied().unwrap_or(0) as u32;
            self.pos += 2;
            self.held = self.held << 16 | hi << 8 | lo;
            self.have += 16;
        }
    }

    fn read(&mut self, n: u32) -> u32 {
        if n == 0 {
            return 0;
        }
        self.ensure(n);
        self.have -= n;
        self.held >> self.have & ((1 << n) - 1)
    }

    fn symbol(&mut self, code: &Code) -> Option<u32> {
        self.ensure(16);
        let (sym, used) = code.read(self.held >> (self.have - 16) & 0xFFFF)?;
        self.have -= used;
        Some(sym as u32)
    }

    /// To the next boundary of sixteen bits - one to sixteen bits on, so
    /// a stream already at one goes a whole word further - and whatever
    /// was read ahead of that is given back: what follows is bytes.
    fn to_bytes(&mut self) {
        let used = self.pos as u32 * 8 - self.have;
        self.read(16 - used % 16);
        self.pos -= (self.have / 8) as usize;
        (self.held, self.have) = (0, 0);
    }
}

/// For the tests: how many LZX blocks of each kind were unpacked, so that
/// a test that means to have met all three can say whether it did.
#[cfg(test)]
pub static LZX_BLOCKS: [core::sync::atomic::AtomicU32; 4] = [const { core::sync::atomic::AtomicU32::new(0) }; 4];

const LZX_CHARS: usize = 256;
/// Offsets up to 32 KiB back are in thirty slots, and each goes with
/// eight lengths in the main code.
const LZX_SLOTS: usize = 30;
const LZX_MAIN: usize = LZX_CHARS + LZX_SLOTS * 8;
const LZX_LENGTHS: usize = 249;
/// What `call` targets were reckoned against when the file was packed:
/// the same number for every file, in a WIM and here.
const LZX_FILE_SIZE: i32 = 12_000_000;

/// The lengths of `lens.len()` codewords, as a block gives them: by a
/// small code of its own, each as how far it is from what was there
/// before, with runs of zeroes and of the same.
fn lzx_lens(bits: &mut Bits, lens: &mut [u8]) -> Option<()> {
    let mut pre = [0u8; 20];
    for l in pre.iter_mut() {
        *l = bits.read(4) as u8;
    }
    let pre = Code::new(&pre)?;
    let from = |was: u8, sym: u32| ((was as u32 + 17 - sym) % 17) as u8;
    let mut i = 0;
    while i < lens.len() {
        let sym = bits.symbol(&pre)?;
        let (run, len) = match sym {
            0..=16 => (1, from(lens[i], sym)),
            17 => (4 + bits.read(4) as usize, 0),
            18 => (20 + bits.read(5) as usize, 0),
            _ => {
                let run = 4 + bits.read(1) as usize;
                let sym = bits.symbol(&pre)?;
                if sym > 16 {
                    return None;
                }
                (run, from(lens[i], sym))
            }
        };
        // A run that goes past the end is cut off there, as Windows' own
        // reading of it does.
        let end = (i + run).min(lens.len());
        lens[i..end].fill(len);
        i = end;
    }
    Some(())
}

/// A chunk of LZX as WIM files have it. Every chunk begins anew: no
/// lengths from before, and the three remembered offsets all one.
fn lzx(packed: &[u8], out: &mut [u8]) -> Option<()> {
    let mut bits = Bits { from: packed, pos: 0, held: 0, have: 0 };
    let mut main_lens = [0u8; LZX_MAIN];
    let mut length_lens = [0u8; LZX_LENGTHS];
    let mut recent = [1usize; 3];
    let mut at = 0usize;
    while at < out.len() {
        let kind = bits.read(3);
        let size = if bits.read(1) == 1 { 32768 } else { bits.read(16) as usize };
        if size == 0 || size > out.len() - at {
            return None;
        }
        let end = at + size;
        #[cfg(test)]
        if let Some(n) = LZX_BLOCKS.get(kind as usize) {
            n.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
        }
        match kind {
            // Verbatim, and with the low three bits of far offsets in a
            // code of their own.
            1 | 2 => {
                let aligned = if kind == 2 {
                    let mut lens = [0u8; 8];
                    for l in lens.iter_mut() {
                        *l = bits.read(3) as u8;
                    }
                    Some(Code::new(&lens)?)
                } else {
                    None
                };
                lzx_lens(&mut bits, &mut main_lens[..LZX_CHARS])?;
                lzx_lens(&mut bits, &mut main_lens[LZX_CHARS..])?;
                let main = Code::new(&main_lens)?;
                lzx_lens(&mut bits, &mut length_lens)?;
                let lengths = Code::new(&length_lens)?;
                while at < end {
                    let sym = bits.symbol(&main)? as usize;
                    if sym < LZX_CHARS {
                        out[at] = sym as u8;
                        at += 1;
                        continue;
                    }
                    let sym = sym - LZX_CHARS;
                    let (mut len, slot) = (sym & 7, sym >> 3);
                    if len == 7 {
                        len += bits.symbol(&lengths)? as usize;
                    }
                    len += 2;
                    let offset = if slot < 3 {
                        // One of the last three, which comes to the front.
                        recent.swap(0, slot);
                        recent[0]
                    } else {
                        // Slots come in pairs that take a bit more each:
                        // where one begins, and how many bits say how far
                        // into it.
                        let extra = ((slot >> 1) - 1).min(17) as u32;
                        let base = (2 + (slot & 1)) << extra;
                        let within = match &aligned {
                            Some(code) if extra >= 3 => (bits.read(extra - 3) << 3) + bits.symbol(code)?,
                            _ => bits.read(extra),
                        };
                        let offset = (base + within as usize).checked_sub(2)?;
                        recent = [offset, recent[0], recent[1]];
                        offset
                    };
                    if len > end - at {
                        return None;
                    }
                    at = copy(out, at, offset, len)?;
                }
            }
            // As it is: the three offsets first, and a byte after an odd
            // number of them to keep to sixteen bits.
            3 => {
                bits.to_bytes();
                for r in recent.iter_mut() {
                    let b = packed.get(bits.pos..bits.pos + 4)?;
                    *r = u32::from_le_bytes([b[0], b[1], b[2], b[3]]) as usize;
                    bits.pos += 4;
                }
                out[at..end].copy_from_slice(packed.get(bits.pos..bits.pos + size)?);
                bits.pos += size + (size & 1);
                at = end;
            }
            _ => return None,
        }
    }
    // The `call`s back as they were: each E8 but in the last ten bytes
    // is followed by where it calls, which was written as an address in
    // the file and is put back as a distance.
    if out.len() > 10 {
        let mut i = 0;
        while i < out.len() - 10 {
            if out[i] != 0xE8 {
                i += 1;
                continue;
            }
            let target = i32::from_le_bytes([out[i + 1], out[i + 2], out[i + 3], out[i + 4]]);
            let here = i as i32;
            let back = if target >= 0 {
                (target < LZX_FILE_SIZE).then(|| target - here)
            } else {
                (target >= -here).then(|| target + LZX_FILE_SIZE)
            };
            if let Some(distance) = back {
                out[i + 1..i + 5].copy_from_slice(&distance.to_le_bytes());
            }
            i += 5;
        }
    }
    Some(())
}
