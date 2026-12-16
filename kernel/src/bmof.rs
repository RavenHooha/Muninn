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
