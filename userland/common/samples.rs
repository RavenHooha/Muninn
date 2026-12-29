//! Samples: what formats a program's can be in, and turning them into the
//! one the kernel's mixer takes. Included by path by the libraries that
//! play (`mmdevapi`, `winmm`).
//!
//! Everything goes through 32-bit floats, two channels: a sample of any
//! width becomes one, more channels are folded into two by where their
//! loudspeakers stand, and another rate than 48 kHz is resampled.

#![allow(dead_code)]

use super::com::Guid;
use alloc::vec::Vec;
use core::arch::x86_64::*;

/// What the mixer works at.
pub const RATE: u32 = 48_000;

#[derive(Clone, Copy, PartialEq)]
pub enum Kind {
    U8,
    S16,
    S24,
    /// 24 or 32 bits in four bytes. The low byte of the one is nothing and
    /// may as well be read.
    S32,
    F32,
    F64,
}

#[derive(Clone, Copy)]
pub struct Format {
    pub kind: Kind,
    pub channels: u32,
    pub rate: u32,
    /// Bytes of a frame.
    pub align: u32,
    /// Which loudspeaker each channel is for, 0 when it does not say.
    pub mask: u32,
}

/// Why a WAVEFORMATEX is not one of those.
#[derive(Clone, Copy, PartialEq)]
pub enum Wrong {
    /// It contradicts itself.
    Broken,
    /// Its sizes do not add up, in a way that Windows takes for another
    /// format and not for a mistake.
    Uneven,
    /// It has more than two channels and does not say where each goes,
    /// which only an extensible one can.
    Crowded,
    /// It is something else: compressed, or a width there is none of.
    Unknown,
}

const PCM: u16 = 1;
const FLOAT: u16 = 3;
const EXTENSIBLE: u16 = 0xFFFE;
/// KSDATAFORMAT_SUBTYPE_PCM and _IEEE_FLOAT are the tag and this.
const MEDIA: [u8; 8] = [0x80, 0, 0, 0xAA, 0, 0x38, 0x9B, 0x71];

/// Reads a WAVEFORMATEX, or the WAVEFORMATEXTENSIBLE it may begin.
///
/// # Safety
/// `at` is a WAVEFORMATEX, with as much after it as it says.
pub unsafe fn parse(at: *const u8) -> Result<Format, Wrong> {
    unsafe {
        let u16_at = |o: usize| (at.add(o) as *const u16).read_unaligned();
        let u32_at = |o: usize| (at.add(o) as *const u32).read_unaligned();
        let tag = u16_at(0);
        let (channels, rate, bytes) = (u16_at(2) as u32, u32_at(4), u32_at(8));
        let (align, bits) = (u16_at(12) as u32, u16_at(14) as u32);
        let (mut what, mut mask) = (tag, 0);
        match tag {
            PCM | FLOAT => {}
            EXTENSIBLE => {
                if u16_at(16) < 22 || u16_at(18) as u32 > bits {
                    return Err(Wrong::Broken);
                }
                mask = u32_at(20);
                let sub = (at.add(24) as *const Guid).read_unaligned();
                if sub.data2 != 0 || sub.data3 != 0x10 || sub.data4 != MEDIA || sub.data1 > 0xFFFF {
                    return Err(Wrong::Unknown);
                }
                what = sub.data1 as u16;
            }
            _ => return Err(Wrong::Unknown),
        }
        if tag != EXTENSIBLE && channels > 2 {
            return Err(Wrong::Crowded);
        }
        if channels == 0 {
            return Err(Wrong::Broken);
        }
        if align != channels * bits / 8 {
            return Err(if what == PCM { Wrong::Uneven } else { Wrong::Broken });
        }
        if bytes != rate.wrapping_mul(align) {
            return Err(Wrong::Uneven);
        }
        let kind = match (what, bits) {
            (PCM, 8) => Kind::U8,
            (PCM, 16) => Kind::S16,
            (PCM, 24) => Kind::S24,
            (PCM, 32) => Kind::S32,
            (FLOAT, 32) => Kind::F32,
            (FLOAT, 64) => Kind::F64,
            _ => return Err(Wrong::Unknown),
        };
        Ok(Format { kind, channels, rate, align, mask })
    }
}

/// How much of what is meant for each loudspeaker goes to the left and to
/// the right, by its bit in a channel mask. One at a side goes there, one
/// in the middle to both, all but the front pair 3 dB down, as ITU-R
/// BS.775 folds 5.1 into two. The subwoofer's goes nowhere: what is on it
/// is on top of the rest, and small loudspeakers cannot play it.
const FOLD: [[f32; 2]; 18] = [
    [1.0, 0.0], [0.0, 1.0], [H, H], [0.0, 0.0], [H, 0.0], [0.0, H],
    [1.0, 0.0], [0.0, 1.0], [0.5, 0.5], [H, 0.0], [0.0, H], [0.5, 0.5],
    [H, 0.0], [0.5, 0.5], [0.0, H], [0.5, 0.0], [0.35, 0.35], [0.0, 0.5],
];
const H: f32 = core::f32::consts::FRAC_1_SQRT_2;

/// The mask Windows assumes for so many channels when none is given.
const USUAL: [u32; 9] = [0, 0x4, 0x3, 0x7, 0x33, 0x37, 0x3F, 0x70F, 0x63F];

fn weights(f: &Format) -> Vec<[f32; 2]> {
    if f.channels == 1 {
        return alloc::vec![[1.0, 1.0]];
    }
    let of = |mask: u32| -> Vec<[f32; 2]> {
        let mut bits = (0..FOLD.len()).filter(|b| mask >> b & 1 != 0);
        (0..f.channels).map(|_| bits.next().map_or([0.0; 2], |b| FOLD[b])).collect()
    };
    let usual = USUAL.get(f.channels as usize).copied().unwrap_or(0x63F);
    let named = of(if f.mask == 0 { usual } else { f.mask });
    // One that leaves nothing to hear says nothing useful.
    if named.iter().all(|w| *w == [0.0; 2]) { of(usual) } else { named }
}

/// The compiler asks for this in anything that has floating point in it; a
/// C runtime would have it.
#[unsafe(no_mangle)]
pub static _fltused: i32 = 0;

/// How many frames are worked on at a time.
const BLOCK: usize = 256;

pub struct Converter {
    format: Format,
    weights: Vec<[f32; 2]>,
    /// The same without the volumes.
    plain: Vec<[f32; 2]>,
    resampler: Option<Resampler>,
    /// `BLOCK` samples each. On the heap, since a frame over a page would
    /// need a stack probe, and there is no C runtime to bring one.
    left: Vec<f32>,
    right: Vec<f32>,
}

impl Converter {
    pub fn new(format: Format) -> Converter {
        let resampler = (format.rate != RATE).then(|| Resampler::new(format.rate));
        let plain = weights(&format);
        Converter { format, weights: plain.clone(), plain, resampler, left: alloc::vec![0.0; BLOCK], right: alloc::vec![0.0; BLOCK] }
    }

    /// How loud each of the format's channels is to be, for more than the
    /// two whose volume the mixer can set.
    pub fn volumes(&mut self, by: &[f32]) {
        for ((w, p), v) in self.weights.iter_mut().zip(&self.plain).zip(by) {
            *w = p.map(|x| x * v);
        }
    }

    /// Forgets what came before, for a stream that starts over.
    pub fn reset(&mut self) {
        if let Some(r) = &mut self.resampler {
            r.reset();
        }
    }

    /// Turns `frames` frames at `data` - or that much silence, for null -
    /// into 48 kHz, two channels, and hands them to `out` a piece at a
    /// time.
    ///
    /// # Safety
    /// `data` is null or `frames` frames of the format.
    pub unsafe fn feed(&mut self, data: *const u8, frames: usize, mut out: impl FnMut(&[f32], &[f32])) {
        let mut done = 0;
        while done < frames {
            let n = (frames - done).min(BLOCK);
            if data.is_null() {
                self.left[..n].fill(0.0);
                self.right[..n].fill(0.0);
            } else {
                unsafe { self.read(data.add(done * self.format.align as usize), n) };
            }
            match &mut self.resampler {
                None => out(&self.left[..n], &self.right[..n]),
                Some(r) => r.feed(&self.left[..n], &self.right[..n], &mut out),
            }
            done += n;
        }
    }

    unsafe fn read(&mut self, data: *const u8, n: usize) {
        unsafe {
            // The two that nearly everything is.
            let plain = self.format.channels == 2 && self.weights[..] == [[1.0, 0.0], [0.0, 1.0]];
            if plain && self.format.kind == Kind::F32 {
                let from = data as *const f32;
                for i in 0..n {
                    self.left[i] = from.add(i * 2).read_unaligned();
                    self.right[i] = from.add(i * 2 + 1).read_unaligned();
                }
                return;
            }
            if plain && self.format.kind == Kind::S16 {
                let from = data as *const i16;
                for i in 0..n {
                    self.left[i] = from.add(i * 2).read_unaligned() as f32 * (1.0 / 32768.0);
                    self.right[i] = from.add(i * 2 + 1).read_unaligned() as f32 * (1.0 / 32768.0);
                }
                return;
            }
            self.left[..n].fill(0.0);
            self.right[..n].fill(0.0);
            let align = self.format.align as usize;
            let width = align / self.format.channels as usize;
            for (c, w) in self.weights.iter().enumerate().filter(|(_, w)| **w != [0.0; 2]) {
                for i in 0..n {
                    let s = one(self.format.kind, data.add(i * align + c * width));
                    self.left[i] += s * w[0];
                    self.right[i] += s * w[1];
                }
            }
        }
    }
}

unsafe fn one(kind: Kind, at: *const u8) -> f32 {
    unsafe {
        match kind {
            Kind::U8 => (at.read() as f32 - 128.0) * (1.0 / 128.0),
            Kind::S16 => (at as *const i16).read_unaligned() as f32 * (1.0 / 32768.0),
            Kind::S24 => {
                let v = i32::from_le_bytes([0, at.read(), at.add(1).read(), at.add(2).read()]);
                v as f32 * (1.0 / 2_147_483_648.0)
            }
            Kind::S32 => (at as *const i32).read_unaligned() as f32 * (1.0 / 2_147_483_648.0),
            Kind::F32 => (at as *const f32).read_unaligned(),
            Kind::F64 => (at as *const f64).read_unaligned() as f32,
        }
    }
}

// ---- another rate ---------------------------------------------------------

/// Turns one rate into 48 kHz with a windowed sinc: each sample that comes
/// out is a weighted sum of the ones around its place in what went in.
///
/// The weights are worked out once for 256 places between two samples and
/// interpolated in between, which leaves an error 90 dB down whatever the
/// two rates are. Where a sample falls is kept as a fraction in whole
/// numbers, so nothing drifts however long it plays.
struct Resampler {
    /// Frames per second that go in.
    rate: u32,
    /// How many samples make one, a multiple of four: 64, and more when
    /// the rate comes down, since the filter is then that much longer.
    taps: usize,
    /// `PLACES + 1` rows of `taps`.
    table: Vec<f32>,
    left: Vec<f32>,
    right: Vec<f32>,
    /// How many of those are samples.
    have: usize,
    /// Where the next one that comes out begins: a whole sample, and a
    /// fraction in 1/`RATE`.
    at: usize,
    part: u32,
    out: [Vec<f32>; 2],
}

const PLACES: usize = 256;
const TAPS: usize = 64;

impl Resampler {
    fn new(rate: u32) -> Resampler {
        // Going down, the filter has to cut at the new rate's half.
        let taps = if rate <= RATE { TAPS } else {
            (TAPS as u64 * rate as u64).div_ceil(RATE as u64).next_multiple_of(4) as usize
        };
        // In halves of the incoming rate. A little under the most there
        // is: the filter needs some room to fall in.
        let cut = 0.97 * if rate <= RATE { 1.0 } else { RATE as f64 / rate as f64 };
        let mut table = Vec::with_capacity((PLACES + 1) * taps);
        let half = taps as f64 / 2.0;
        let widest = bessel(BETA);
        for place in 0..=PLACES {
            let part = place as f64 / PLACES as f64;
            let row = table.len();
            let mut sum = 0.0;
            for i in 0..taps {
                // From the place the sample is for, which is `part` after
                // tap `taps / 2 - 1`.
                let x = i as f64 - (half - 1.0) - part;
                let edge = x / half;
                let window = if edge.abs() >= 1.0 { 0.0 } else { bessel(BETA * root(1.0 - edge * edge)) / widest };
                let v = cut * sinc(cut * x) * window;
                sum += v;
                table.push(v as f32);
            }
            // So that a constant comes out as itself at every place.
            for v in &mut table[row..] {
                *v = (*v as f64 / sum) as f32;
            }
        }
        let mut r = Resampler {
            rate, taps, table,
            left: alloc::vec![0.0; taps + BLOCK],
            right: alloc::vec![0.0; taps + BLOCK],
            have: 0, at: 0, part: 0,
            out: [alloc::vec![0.0; BLOCK], alloc::vec![0.0; BLOCK]],
        };
        r.reset();
        r
    }

    fn reset(&mut self) {
        // Nothing before the first sample, so that it comes out first.
        self.left.fill(0.0);
        self.right.fill(0.0);
        self.have = self.taps / 2 - 1;
        self.at = 0;
        self.part = 0;
    }

    fn feed(&mut self, left: &[f32], right: &[f32], out: &mut impl FnMut(&[f32], &[f32])) {
        let n = left.len();
        self.left[self.have..self.have + n].copy_from_slice(left);
        self.right[self.have..self.have + n].copy_from_slice(right);
        self.have += n;
        let mut made = 0;
        while self.at + self.taps <= self.have {
            let place = self.part as f32 * (PLACES as f32 / RATE as f32);
            let row = (place as usize).min(PLACES - 1);
            let (l, r) = self.sum(row, place - row as f32);
            self.out[0][made] = l;
            self.out[1][made] = r;
            made += 1;
            if made == BLOCK {
                out(&self.out[0], &self.out[1]);
                made = 0;
            }
            let next = self.part as u64 + self.rate as u64;
            self.at += (next / RATE as u64) as usize;
            self.part = (next % RATE as u64) as u32;
        }
        if made > 0 {
            out(&self.out[0][..made], &self.out[1][..made]);
        }
        // What is still needed goes to the front. Coming down from a high
        // rate, the next may begin past everything there is.
        let gone = self.at.min(self.have);
        self.left.copy_within(gone..self.have, 0);
        self.right.copy_within(gone..self.have, 0);
        self.have -= gone;
        self.at -= gone;
    }

    /// The sum at `self.at`, with the weights `t` of the way from one row
    /// to the next.
    fn sum(&self, row: usize, t: f32) -> (f32, f32) {
        let a = &self.table[row * self.taps..(row + 2) * self.taps];
        let l = &self.left[self.at..self.at + self.taps];
        let r = &self.right[self.at..self.at + self.taps];
        // SSE2 is part of every 64-bit processor, and the slices above are
        // as long as what is read here.
        unsafe {
            let t = _mm_set1_ps(t);
            let (mut sl, mut sr) = (_mm_setzero_ps(), _mm_setzero_ps());
            let mut i = 0;
            while i < self.taps {
                let from = _mm_loadu_ps(a.as_ptr().add(i));
                let to = _mm_loadu_ps(a.as_ptr().add(self.taps + i));
                let w = _mm_add_ps(from, _mm_mul_ps(t, _mm_sub_ps(to, from)));
                sl = _mm_add_ps(sl, _mm_mul_ps(w, _mm_loadu_ps(l.as_ptr().add(i))));
                sr = _mm_add_ps(sr, _mm_mul_ps(w, _mm_loadu_ps(r.as_ptr().add(i))));
                i += 4;
            }
            (across(sl), across(sr))
        }
    }
}

unsafe fn across(v: __m128) -> f32 {
    unsafe {
        let v = _mm_add_ps(v, _mm_movehl_ps(v, v));
        _mm_cvtss_f32(_mm_add_ss(v, _mm_shuffle_ps::<1>(v, v)))
    }
}

/// The Kaiser window's shape: 80 dB down where the filter stops.
const BETA: f64 = 8.0;

/// The modified Bessel function of order zero, by its series.
fn bessel(x: f64) -> f64 {
    let (mut sum, mut term, mut k) = (1.0, 1.0, 1.0);
    while term > sum * 1e-12 {
        term *= (x / 2.0) * (x / 2.0) / (k * k);
        sum += term;
        k += 1.0;
    }
    sum
}

fn root(x: f64) -> f64 {
    unsafe { _mm_cvtsd_f64(_mm_sqrt_sd(_mm_setzero_pd(), _mm_set_sd(x))) }
}

/// sin(pi x) / (pi x)
fn sinc(x: f64) -> f64 {
    if x.abs() < 1e-9 {
        return 1.0;
    }
    // The nearest whole number of half turns away, where the series needs
    // few terms.
    let whole = (x + if x < 0.0 { -0.5 } else { 0.5 }) as i64;
    let y = (x - whole as f64) * core::f64::consts::PI;
    let (mut sum, mut term) = (y, y);
    let mut k = 1.0;
    while term.abs() > 1e-17 {
        term *= -y * y / ((2.0 * k) * (2.0 * k + 1.0));
        sum += term;
        k += 1.0;
    }
    (if whole & 1 == 0 { sum } else { -sum }) / (x * core::f64::consts::PI)
}

/// Two channels of floats as the mixer's integers, 1.0 at 2^27, in pairs.
/// Past what fits - sixteen times full scale - is cut, and something that
/// is not a number is silence.
///
/// # Safety
/// `to` has room for as many pairs as `left` has samples.
pub unsafe fn to_mixer(left: &[f32], right: &[f32], to: *mut i32) {
    const ONE: f32 = 134_217_728.0;
    const MOST: f32 = 15.99;
    let n = left.len().min(right.len());
    unsafe {
        let whole = |x: __m128| {
            let x = _mm_and_ps(x, _mm_cmpord_ps(x, x));
            let x = _mm_max_ps(_mm_min_ps(x, _mm_set1_ps(MOST)), _mm_set1_ps(-MOST));
            _mm_cvtps_epi32(_mm_mul_ps(x, _mm_set1_ps(ONE)))
        };
        let mut i = 0;
        while i + 4 <= n {
            let l = whole(_mm_loadu_ps(left.as_ptr().add(i)));
            let r = whole(_mm_loadu_ps(right.as_ptr().add(i)));
            _mm_storeu_si128(to.add(i * 2) as *mut __m128i, _mm_unpacklo_epi32(l, r));
            _mm_storeu_si128(to.add(i * 2 + 4) as *mut __m128i, _mm_unpackhi_epi32(l, r));
            i += 4;
        }
        while i < n {
            to.add(i * 2).write(_mm_cvtsi128_si32(whole(_mm_set_ss(left[i]))));
            to.add(i * 2 + 1).write(_mm_cvtsi128_si32(whole(_mm_set_ss(right[i]))));
            i += 1;
        }
    }
}
