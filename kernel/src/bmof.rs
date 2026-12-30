//! DS-01, the compression inside a WMI binary MOF.
//!
//! ## What this is and why it is here
//!
//! The firmware's `WQMO` buffer holds the compiled class definitions
//! for its WMI methods - what `WMNB`'s three arguments mean, in a form
//! Windows reads and nothing else was expected to. It is compressed,
//! and not with anything modern: the algorithm is DS-01, the LZ77
//! variant Microsoft shipped in DoubleSpace to compress FAT-16 volumes
//! in 1993. It survives in firmware because the WMI tooling that
//! produces these blobs was written when that was the compressor on
//! hand, and nothing has had a reason to change it since.
//!
//! ## On provenance, because it matters for the licence
//!
//! The only working implementation in public is `bmfdec` by Pali
//! Rohár, which carries code from the `dmsdos` project. Both are
//! GPL-2.0 **only** - no "or any later version" - and this kernel is
//! GPL-3.0, with which GPL-2.0-only cannot be combined. So none of
//! that code is here.
//!
//! What is here was written from the format itself: the bit widths,
//! the token tags, the offset biases and the length series. Those are
//! facts about how bytes are arranged, not anybody's expression of
//! them, and an implementation written from them is its own work. The
//! structure below - a byte-wise bit cursor, a leading-zero count for
//! the length - is not how `bmfdec` is written, because it is not how
//! this reads most clearly in Rust.
//!
//! Said plainly so that nobody has to guess later: the format was
//! learned from published analysis of a GPL-2 program, and the code
//! was not taken from it.
//!
//! ## The format
//!
//! A bit stream, least significant bit of each byte first. Every token
//! begins with a two-bit tag:
//!
//! | tag | following | means |
//! |-----|-----------|-------|
//! | 0 | 6 bits | a match at offset 0 to 63 |
//! | 1 | 7 bits | a literal byte with its top bit set |
//! | 2 | 7 bits | a literal byte with its top bit clear |
//! | 3, then 0 | 8 bits | a match at offset 64 to 319 |
//! | 3, then 1 | 12 bits | a match at offset 320 to 4415 |
//!
//! Splitting literals by their top bit is the one unusual choice, and
//! it is a sensible one for text: ASCII never sets that bit, so every
//! literal in a run of text takes the same nine bits and the tag
//! effectively costs nothing.
//!
//! A match is followed by a length, coded as a count of leading zeroes
//! `n`, a one bit, then `n` more bits of value - so lengths 2, 3 to 4,
//! 5 to 8, and so on by doubling, up to 512.
//!
//! Offset 4415 - every bit of a long offset set - is not a match. It
//! is a sync mark, which in the original was how a decompressor found
//! its footing partway into a disk; it carries no length and may only
//! appear where a multiple of 512 bytes have been produced. The stream
//! ends with one.

use alloc::vec::Vec;

/// What went wrong, in enough detail to tell a truncated buffer from
/// a misread one.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Broken {
    /// No `FOMB` at the front - this is not a binary MOF at all.
    NotMof,
    /// `FOMB` but no `DS` behind it.
    NotCompressed,
    /// The container is shorter than its own header says.
    Short,
    /// The header claims an expanded size past what is sane to
    /// allocate on the word of a firmware table.
    TooBig(usize),
    /// A length code with nine leading zeroes, which is not a length.
    BadLength,
    /// A match reaching back further than there is output to reach.
    BadOffset,
    /// A sync mark somewhere other than a 512-byte boundary.
    BadSync(usize),
    /// Ran out of input with output still owed.
    Truncated { got: usize, want: usize },
    /// Produced a different number of bytes than the header promised.
    WrongSize { got: usize, want: usize },
    /// No final sync mark. The output may still be good, so this is
    /// reported with it rather than instead of it.
    /// Kept for callers that want to treat a missing trailer as fatal.
    NoTrailer,
}

/// A cursor that reads single bits, least significant first.
///
/// Reading past the end gives zeroes rather than failing, because the
/// last token can legitimately need bits the final byte does not have
/// - the stream is bit-granular and the buffer is not.
struct Bits<'a> {
    data: &'a [u8],
    at: usize,
}

impl<'a> Bits<'a> {
    fn new(data: &'a [u8]) -> Bits<'a> {
        Bits { data, at: 0 }
    }

    /// The next `n` bits without consuming them.
    fn peek(&self, n: u32) -> u32 {
        let mut v = 0;
        for i in 0..n {
            let b = self.at + i as usize;
            let byte = self.data.get(b >> 3).copied().unwrap_or(0);
            v |= u32::from((byte >> (b & 7)) & 1) << i;
        }
        v
    }

    fn skip(&mut self, n: u32) {
        self.at += n as usize;
    }

    fn take(&mut self, n: u32) -> u32 {
        let v = self.peek(n);
        self.skip(n);
        v
    }

    /// Whether any whole bit of input remains.
    fn spent(&self) -> bool {
        self.at >= self.data.len() * 8
    }
}

/// A match length: `n` zeroes, a one, then `n` bits of value.
///
/// The series is 2, then 3-4, 5-8, 9-16 and so on, each band twice the
/// last. Nine zeroes is not a length and says the stream has been
/// misread - which is the useful property, because a decoder that has
/// lost bit alignment hits this almost at once instead of quietly
/// producing rubbish.
fn length(bits: &mut Bits) -> Result<usize, Broken> {
    let mut n = 0u32;
    while bits.take(1) == 0 {
        n += 1;
        if n > 8 {
            return Err(Broken::BadLength);
        }
    }
    let v = if n == 0 { 0 } else { bits.take(n) };
    Ok((1usize << n) + 1 + v as usize)
}

/// Offset 4415: not a match but a place-keeping mark.
const SYNC: u32 = 0x113F;

/// The most a blob is allowed to claim it expands to.
///
/// The expanded size is a number out of firmware, and it is used to
/// reserve memory before a single byte has been shown to decode. A
/// table claiming four gigabytes would take the kernel out on the
/// allocation, having proved nothing. Sixteen megabytes is already
/// three orders of magnitude past the largest of these anybody has
/// seen - this laptop's is thirteen kilobytes.
pub const CEILING: usize = 16 * 1024 * 1024;

/// Decompress a DS-01 stream into exactly `want` bytes.
///
/// `want` comes from the container and is not a hint: it is how the
/// decoder knows when to stop, since the stream's own end is a mark
/// that follows the last token rather than preceding it.
pub fn inflate(stream: &[u8], want: usize) -> Result<(Vec<u8>, bool), Broken> {
    let mut bits = Bits::new(stream);
    if bits.take(16) != 0x5344 {
        return Err(Broken::NotCompressed);
    }
    // A version, stored big-endian where everything else is little.
    // Read and discarded: every blob seen is version 1, and a
    // different one would show up as a stream that does not decode
    // rather than as something to handle differently.
    let _version = bits.take(16).swap_bytes() >> 16;

    // At most what is checked above.
    let mut out: Vec<u8> = Vec::with_capacity(want);
    while out.len() < want {
        if bits.spent() {
            return Err(Broken::Truncated { got: out.len(), want });
        }
        let u = bits.peek(16);
        let offset = match u & 3 {
            0 => {
                bits.skip(2 + 6);
                (u >> 2) & 63
            }
            1 => {
                bits.skip(2 + 7);
                out.push(0x80 | ((u >> 2) & 0x7F) as u8);
                continue;
            }
            2 => {
                bits.skip(2 + 7);
                out.push(((u >> 2) & 0x7F) as u8);
                continue;
            }
            _ if u & 4 != 0 => {
                bits.skip(3 + 12);
                ((u >> 3) & 4095) + 320
            }
            _ => {
                bits.skip(3 + 8);
                ((u >> 3) & 255) + 64
            }
        };

        if offset == SYNC {
            // Only legal on a 512-byte boundary, and checking that is
            // most of what makes a misaligned decode show up here
            // instead of in the output.
            if out.len() % 512 != 0 {
                return Err(Broken::BadSync(out.len()));
            }
            continue;
        }
        if offset == 0 || offset as usize > out.len() {
            return Err(Broken::BadOffset);
        }

        let len = length(&mut bits)?;
        // Byte at a time on purpose. A match may reach back fewer
        // bytes than it copies - offset 1 and length 100 is a hundred
        // of the same byte - so this has to read what it has just
        // written. Copying the range wholesale would be wrong.
        let from = out.len() - offset as usize;
        for i in 0..len {
            if out.len() == want {
                break;
            }
            let b = out[from + i];
            out.push(b);
        }
    }

    if out.len() != want {
        return Err(Broken::WrongSize { got: out.len(), want });
    }

    // The stream signs off with a sync mark: tag 3, long form, every
    // offset bit set - fifteen one bits. Its absence does not spoil
    // the output, so it is returned alongside rather than instead of
    // it, and the caller decides whether to care.
    let signed_off = bits.take(3) == 7 && bits.take(12) == 4095;
    Ok((out, signed_off))
}

/// A binary MOF container: `FOMB`, a version, the two sizes, then the
/// compressed stream.
pub struct Mof {
    pub version: u32,
    pub compressed: usize,
    pub expanded: usize,
}

impl Mof {
    pub fn read(bytes: &[u8]) -> Result<Mof, Broken> {
        if bytes.len() < 16 || &bytes[0..4] != b"FOMB" {
            return Err(Broken::NotMof);
        }
        let n = |i: usize| {
            u32::from_le_bytes([bytes[i], bytes[i + 1], bytes[i + 2], bytes[i + 3]])
        };
        let m = Mof {
            version: n(4),
            compressed: n(8) as usize,
            expanded: n(12) as usize,
        };
        if m.expanded > CEILING {
            return Err(Broken::TooBig(m.expanded));
        }
        if bytes.len() < 16 + m.compressed {
            return Err(Broken::Short);
        }
        Ok(m)
    }
}

/// Unpack a whole  buffer.
///
/// Returns the decompressed bytes and whether the stream signed off
/// properly, so a blob with a missing trailer still yields its
/// contents and still says that something was odd about it.
pub fn unpack(bytes: &[u8]) -> Result<(Vec<u8>, bool), Broken> {
    let head = Mof::read(bytes)?;
    inflate(&bytes[16..16 + head.compressed], head.expanded)
}

impl Broken {
    pub fn text(&self) -> alloc::string::String {
        use alloc::format;
        match self {
            Broken::NotMof => "not a binary MOF - no FOMB".into(),
            Broken::NotCompressed => "FOMB, but the stream is not DS compressed".into(),
            Broken::Short => "the container is shorter than its header says".into(),
            Broken::TooBig(n) => format!("the header claims it expands to {} bytes", n),
            Broken::BadLength => "a length code with nine leading zeroes".into(),
            Broken::BadOffset => "a match reaching further back than there is output".into(),
            Broken::BadSync(at) => format!("a sync mark at {}, not a multiple of 512", at),
            Broken::Truncated { got, want } =>
                format!("input ran out with {} of {} bytes produced", got, want),
            Broken::WrongSize { got, want } =>
                format!("produced {} bytes, the header promised {}", got, want),
            Broken::NoTrailer => "no final sync mark".into(),
        }
    }
}

/// The printable UTF-16 strings in a decompressed MOF.
///
/// Not a parse of the class structure - that is a further job - but
/// enough to see what the firmware calls things, which for this
/// laptop means the method names and the English descriptions beside
/// them. The strings are UTF-16 because WMI is, and they are stored
/// null-terminated end to end.
///
/// Only strings of printable ASCII in the low plane are returned,
/// which is what names and descriptions are. It skips the rest rather
/// than guessing at an encoding.
pub fn strings(plain: &[u8], least: usize) -> Vec<alloc::string::String> {
    let mut out = Vec::new();
    let mut current = alloc::string::String::new();
    let mut i = 0;
    while i + 1 < plain.len() {
        let unit = u16::from_le_bytes([plain[i], plain[i + 1]]);
        i += 2;
        match unit {
            0x20..=0x7E => current.push(unit as u8 as char),
            _ => {
                if current.chars().count() >= least {
                    out.push(core::mem::take(&mut current));
                } else {
                    current.clear();
                }
            }
        }
    }
    if current.chars().count() >= least {
        out.push(current);
    }
    out
}

// ---------------------------------------------------------------
// Compression
// ---------------------------------------------------------------
//
// ## Why a compressor exists here at all
//
// Nothing in this kernel needs to *produce* a binary MOF. This is
// written for two reasons, and the engineering one is the better of
// them.
//
// A decompressor validated against one sample is a decompressor
// validated against one sample. The laptop's blob is 2,608 bytes and
// exercises whatever subset of the format ASUS's tooling happened to
// emit - which is certainly not matches at every offset boundary, not
// the maximum length of 512, and not a long run encoded as a
// self-overlapping copy. Those are precisely the cases a decoder gets
// wrong. With a compressor, any input becomes a test: compress it,
// decompress it, compare. Disagreement is a bug in one half or the
// other, and either way it is a bug worth having found.
//
// The second reason is provenance. The published implementation of
// this format decompresses only. There is nothing to have copied here,
// so this half is unambiguously original - which settles a question
// about the other half that the other half's own differences only
// argued.

/// Writes bits, least significant first - the mirror of `Bits`.
struct Writer {
    out: Vec<u8>,
    bit: usize,
}

impl Writer {
    fn new() -> Writer {
        Writer { out: Vec::new(), bit: 0 }
    }

    /// The low `n` bits of `value`, least significant first.
    fn push(&mut self, value: u32, n: u32) {
        for i in 0..n {
            if self.bit % 8 == 0 {
                self.out.push(0);
            }
            if (value >> i) & 1 != 0 {
                let last = self.out.len() - 1;
                self.out[last] |= 1 << (self.bit % 8);
            }
            self.bit += 1;
        }
    }
}

/// The longest match is 512 bytes, because the length code runs out of
/// bands at nine.
pub const LONGEST: usize = 512;
/// The furthest back a match may reach. 4415 is the sync mark, so the
/// last usable offset is one less.
pub const FURTHEST: usize = 4414;
/// A match of two bytes already costs fewer bits than two literals -
/// nine against eighteen at the shortest offset, sixteen against
/// eighteen at the longest - so there is no length too short to be
/// worth taking.
pub const SHORTEST: usize = 2;

/// Emit a length: `n` zeroes, a one, then `n` bits of value.
fn put_length(w: &mut Writer, len: usize) {
    // len = 2^n + 1 + v, so n is the band and v the position in it.
    let mut n = 0u32;
    while (1usize << (n + 1)) + 1 <= len {
        n += 1;
    }
    let v = len - (1usize << n) - 1;
    w.push(0, n);
    w.push(1, 1);
    if n > 0 {
        w.push(v as u32, n);
    }
}

/// Emit a match.
fn put_match(w: &mut Writer, offset: usize, len: usize) {
    if offset <= 63 {
        w.push(0, 2);
        w.push(offset as u32, 6);
    } else if offset <= 319 {
        w.push(3, 2);
        w.push(0, 1);
        w.push((offset - 64) as u32, 8);
    } else {
        w.push(3, 2);
        w.push(1, 1);
        w.push((offset - 320) as u32, 12);
    }
    put_length(w, len);
}

/// Emit one byte as a literal. The format splits literals by their top
/// bit, which costs the same nine bits either way.
fn put_literal(w: &mut Writer, b: u8) {
    if b & 0x80 != 0 {
        w.push(1, 2);
    } else {
        w.push(2, 2);
    }
    w.push(u32::from(b & 0x7F), 7);
}

/// The longest match for `at`, searched back through `window`.
///
/// Among matches of equal length the nearest wins, because a nearer
/// offset is encoded in fewer bits. Candidates come from a table of
/// where each two-byte pair was last seen, newest first, which is
/// bounded so that highly repetitive input cannot make this quadratic.
fn longest_match(data: &[u8], at: usize, chain: &[usize]) -> Option<(usize, usize)> {
    let limit = (data.len() - at).min(LONGEST);
    if limit < SHORTEST {
        return None;
    }
    let mut best: Option<(usize, usize)> = None;
    for &candidate in chain {
        if candidate >= at {
            continue;
        }
        let offset = at - candidate;
        if offset > FURTHEST {
            break;
        }
        let mut len = 0;
        // A match may read bytes this copy is itself producing - the
        // decoder copies one at a time, so offset 1 over 300 bytes is
        // one byte repeated. Comparing against `data` rather than
        // against the output makes that fall out for free.
        while len < limit && data[candidate + len] == data[at + len] {
            len += 1;
        }
        if len >= SHORTEST {
            match best {
                Some((_, b)) if b >= len => {}
                _ => best = Some((offset, len)),
            }
        }
        if best.map_or(false, |(_, l)| l == limit) {
            break;
        }
    }
    best
}

/// Compress into a DS-01 stream, header and trailer included.
pub fn deflate(data: &[u8]) -> Vec<u8> {
    let mut w = Writer::new();
    // "DS", then a version stored big-endian.
    w.push(0x5344, 16);
    w.push(0x0100, 16);

    // Where each two-byte pair was last seen. Two bytes because that
    // is the shortest match worth emitting.
    const SLOTS: usize = 1 << 16;
    const DEPTH: usize = 24;
    let mut recent: Vec<Vec<usize>> = Vec::new();
    recent.resize_with(SLOTS, Vec::new);

    let key = |d: &[u8], i: usize| -> usize {
        usize::from(d[i]) | (usize::from(d[i + 1]) << 8)
    };

    let mut at = 0usize;
    while at < data.len() {
        let found = if at + 1 < data.len() {
            longest_match(data, at, &recent[key(data, at)])
        } else {
            None
        };
        let step = match found {
            Some((offset, len)) => {
                put_match(&mut w, offset, len);
                len
            }
            None => {
                put_literal(&mut w, data[at]);
                1
            }
        };
        // Record every position stepped over, not just the first -
        // a match that skips ten bytes still leaves ten places a
        // later match could usefully point at.
        for i in at..(at + step).min(data.len().saturating_sub(1)) {
            let slot = &mut recent[key(data, i)];
            slot.insert(0, i);
            slot.truncate(DEPTH);
        }
        at += step;
    }

    // Sign off with the sync mark: tag 3, long form, every offset bit
    // set - fifteen ones.
    w.push(0x7FFF, 15);
    w.out
}

/// Wrap compressed data in a `FOMB` container.
pub fn pack(data: &[u8]) -> Vec<u8> {
    let stream = deflate(data);
    // At most a header more than there is.
    let mut out = Vec::with_capacity(stream.len() + 16);
    out.extend_from_slice(b"FOMB");
    out.extend_from_slice(&1u32.to_le_bytes());
    out.extend_from_slice(&(stream.len() as u32).to_le_bytes());
    out.extend_from_slice(&(data.len() as u32).to_le_bytes());
    out.extend_from_slice(&stream);
    out
}
