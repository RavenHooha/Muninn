//! The frame capture's arithmetic (userland/vulkan/src/pixels.rs) on the
//! build machine: reading a block-linear level back against the layout
//! the driver gives its images (nvpush's `image::Layout`) and the one the
//! copy engine and zeta target are told (`depth::BlockLinear::of_level`),
//! the float formats a black picture's numbers come from, the format
//! table's every row, and the BMP header the kernel's pictures use.

extern crate alloc;

#[path = "../../vulkan/src/pixels.rs"]
#[allow(dead_code)]
mod pixels;

#[path = "../../vulkan/src/format.rs"]
#[allow(dead_code)]
mod format;

use ash::vk;
use nvpush::depth::BlockLinear;
use nvpush::image::{Dim, Element, Layout};
use pixels::{decoder, detile_row, gob, half, Stats, Tiled, Val};

/// The GOB's swizzle written the other way - as the bit interleave the
/// layout is: address bits 3:0 are x's 3:0, bit 4 is y's bit 0, bit 5
/// x's bit 4, bits 7:6 y's 2:1 and bit 8 x's bit 5. A slip in either
/// transcription of the published layout breaks the agreement. (The
/// independent reader is the copy engine: capture.rs compares this
/// de-tiling with the card's own on every image it reads.)
fn gob_bits(x: u32, y: u32) -> u32 {
    (x & 0xf) | (y & 1) << 4 | (x >> 4 & 1) << 5 | (y >> 1 & 3) << 6 | (x >> 5 & 1) << 8
}

#[test]
fn the_gob_is_the_published_interleave_and_a_permutation() {
    let mut seen = [false; 512];
    for y in 0..8 {
        for x in 0..64 {
            let o = gob(x, y);
            assert_eq!(o, gob_bits(x, y), "byte {x} of row {y}");
            assert!(!seen[o as usize], "{o} twice");
            seen[o as usize] = true;
        }
    }
    // Four fixed points worth reading: the second 16-byte run of row 0
    // is the second sector, row 1 follows row 0 inside a sector, rows 2
    // and 3 are the next pair of sectors, and the right half of the GOB
    // starts half way.
    assert_eq!((gob(16, 0), gob(0, 1), gob(0, 2), gob(32, 0)), (32, 16, 64, 256));
}

/// Images whose level 0 reads as nvpush lays it out: (texel bytes,
/// width, height, levels).
const SHAPES: [(u32, u32, u32, u32); 6] = [
    (4, 64, 256, 1),    // 256 bytes a row, 16-GOB tiles: whole tiles, no padding
    (4, 37, 50, 1),     // 148 bytes: not whole GOBs across; 8-GOB tiles
    (8, 100, 20, 1),    // 800 bytes; 2-GOB tiles
    (16, 33, 7, 1),     // one GOB tall
    (2, 1280, 720, 3),  // a screen's worth, with levels
    (4, 2560, 1440, 1), // the game's
];

#[test]
fn the_reader_agrees_with_both_layouts_the_driver_uses() {
    for (bytes, w, h, levels) in SHAPES {
        let l = Layout::tiled(Dim::Two, Element::texel(bytes), w, h, 1, 1, levels, false);
        for level in 0..levels {
            let t = Tiled::of_level(&l, level);
            let z = BlockLinear::of_level(&l, level);
            assert_eq!((t.row_stride, t.y_log2, t.z_log2), (z.row_stride, z.y_log2, z.z_log2),
                       "{w}x{h} level {level}");
            // The level is whole rows of tiles, each band_bytes long.
            let size = l.level_layer_size(level);
            assert_eq!(size % t.band_bytes(), 0, "{w}x{h} level {level}");
            assert_eq!(size / t.band_bytes(), z.rows as u64 / t.band_rows() as u64);
        }
    }
}

/// Where every byte of a level whose rows are whole GOBs and whose
/// height is whole tiles goes: each byte of the level's memory exactly
/// once - the addressing and nvpush's sizes describe the same thing.
#[test]
fn whole_tiles_cover_their_memory_exactly_once() {
    for (bytes, w, h) in [(4u32, 64u32, 256u32), (4, 128, 64), (16, 4, 16), (8, 32, 8)] {
        let l = Layout::tiled(Dim::Two, Element::texel(bytes), w, h, 1, 1, 1, false);
        let t = Tiled::of_level(&l, 0);
        let size = l.level_layer_size(0) as usize;
        assert_eq!(size, (w * bytes * h) as usize, "{w}x{h}x{bytes} has padding");
        let mut hit = vec![false; size];
        for y in 0..h {
            for x in 0..w * bytes {
                let o = t.offset(x, y) as usize;
                assert!(o < size && !hit[o], "{w}x{h}x{bytes}: byte {x} row {y} -> {o}");
                hit[o] = true;
            }
        }
    }
}

/// A known picture tiled byte by byte where the addressing says, into an
/// image of the driver's layout, comes back out of the reader exactly -
/// band by band and sixteen bytes at a time, as capture.rs reads the
/// card - for every level, two layers deep, at several tile heights and
/// widths that are not whole GOBs. Nothing lands outside the level.
#[test]
fn a_picture_tiled_and_read_back_is_the_same_picture() {
    let pattern = |level: u32, x: u32, y: u32| (x.wrapping_mul(7) ^ y.wrapping_mul(13) ^ level * 101) as u8 | 1;
    let mut heights = Vec::new();
    for (bytes, w, h, levels) in SHAPES {
        let l = Layout::tiled(Dim::Two, Element::texel(bytes), w, h, 1, 2, levels, false);
        let mut memory = vec![0u8; l.size as usize];
        let layer = 1;
        for level in 0..levels {
            let t = Tiled::of_level(&l, level);
            heights.push(t.y_log2);
            let (wb, rows, _) = l.level_extent_bytes(level);
            let base = l.level_layer_offset(level, layer) as usize;
            let size = l.level_layer_size(level);
            for y in 0..rows {
                for x in 0..wb {
                    let o = t.offset(x, y);
                    assert!(o < size, "{w}x{h} level {level}: byte {x} row {y} past the level");
                    memory[base + o as usize] = pattern(level, x, y);
                }
            }
        }
        for level in 0..levels {
            let t = Tiled::of_level(&l, level);
            let (wb, rows, _) = l.level_extent_bytes(level);
            let base = l.level_layer_offset(level, layer) as usize;
            let mut row = vec![0u8; wb as usize];
            for y in 0..rows {
                let band = base + (y / t.band_rows()) as usize * t.band_bytes() as usize;
                detile_row(&memory[band..band + t.band_bytes() as usize], &t, y, &mut row);
                for x in 0..wb {
                    assert_eq!(row[x as usize], pattern(level, x, y), "{w}x{h} level {level} byte {x} row {y}");
                }
            }
        }
    }
    heights.sort_unstable();
    heights.dedup();
    assert!(heights.len() >= 3, "tile heights tried: {heights:?}");
}

/// Slice 0 of a 3D level whose tiles are several slices deep: its GOBs
/// are the first plane of every tile, and the bands step over the rest.
#[test]
fn slice_zero_of_a_deep_tile_is_its_first_plane() {
    let l = Layout::tiled(Dim::Three, Element::texel(4), 16, 16, 8, 1, 1, false);
    let t = Tiled::of_level(&l, 0);
    assert!(t.z_log2 > 0);
    let plane = 512u64 << t.y_log2;
    for y in 0..16 {
        for x in 0..64 {
            let o = t.offset(x, y);
            assert!(o % t.tile_bytes() < plane, "byte {x} row {y} -> {o}, outside plane 0");
        }
    }
}

/// Halves, all 65536, against the definition in doubles.
#[test]
fn halves_are_the_definition() {
    for h in 0..=u16::MAX {
        let (s, e, m) = ((h >> 15) as i32, ((h >> 10) & 0x1f) as i32, (h & 0x3ff) as f64);
        let got = half(h);
        if e == 31 {
            assert!(if m == 0.0 { got.is_infinite() } else { got.is_nan() }, "{h:#x}");
            continue;
        }
        let v = if e == 0 { m * 2f64.powi(-24) } else { (1.0 + m / 1024.0) * 2f64.powi(e - 15) };
        let want = if s == 1 { -v } else { v };
        assert_eq!(got as f64, want, "{h:#x}");
        assert_eq!(got.is_sign_negative(), s == 1, "{h:#x}");
    }
    assert_eq!((half(0x3c00), half(0xc000), half(0x7bff)), (1.0, -2.0, 65504.0));
}

/// B10G11R11's channels, every value of each width, and where they sit.
#[test]
fn small_floats_are_the_definition() {
    for mbits in [6u32, 5] {
        for v in 0..(1u32 << (5 + mbits)) {
            let (e, m) = ((v >> mbits) as i32, (v & ((1 << mbits) - 1)) as f64);
            let got = pixels::ufloat(v, mbits);
            if e == 31 {
                assert!(if m == 0.0 { got.is_infinite() } else { got.is_nan() });
                continue;
            }
            let scale = (1u32 << mbits) as f64;
            let want = if e == 0 { m / scale * 2f64.powi(-14) } else { (1.0 + m / scale) * 2f64.powi(e - 15) };
            assert_eq!(got as f64, want, "{v:#x} of {mbits} mantissa bits");
        }
    }
    // R 1.0 (exponent 15), G 2.0 (16), B 0.5 (14, five mantissa bits).
    let w = (15 << 6) | (16 << 6) << 11 | (14 << 5) << 22;
    assert_eq!(pixels::b10g11r11(w), [1.0, 2.0, 0.5]);
    // Shared exponent: 256 * 2^(16 - 24) = 1, 128 of it a half.
    assert_eq!(pixels::e5b9g9r9(256 | 128 << 9 | 16 << 27), [1.0, 0.5, 0.0]);
}

fn texel(f: vk::Format, t: &[u8]) -> ([Val; 4], [u8; 4]) {
    let d = decoder(f).unwrap();
    assert_eq!(t.len(), d.bytes as usize);
    let v = d.decode(t);
    (v, d.preview(&v))
}

#[test]
fn texels_become_the_right_pixels() {
    // RGBA and BGRA byte orders, both as they are; the BMP wants B G R.
    assert_eq!(texel(vk::Format::R8G8B8A8_UNORM, &[10, 20, 30, 40]).1, [30, 20, 10, 255]);
    let (v, p) = texel(vk::Format::B8G8R8A8_SRGB, &[10, 20, 30, 40]);
    assert_eq!((v[0], v[2], p), (Val::I(30), Val::I(10), [10, 20, 30, 255]));
    // Floats clamped; a NaN anywhere shown is magenta.
    let h = |x: u16| x.to_le_bytes();
    let rgba: Vec<u8> = [0x4000u16, 0xbc00, 0x3800, 0x3c00].iter().flat_map(|x| h(*x)).collect();
    assert_eq!(texel(vk::Format::R16G16B16A16_SFLOAT, &rgba).1, [128, 0, 255, 255]);
    let nan: Vec<u8> = [0x3c00u16, 0x7e00, 0, 0].iter().flat_map(|x| h(*x)).collect();
    assert_eq!(texel(vk::Format::R16G16B16A16_SFLOAT, &nan).1, [255, 0, 255, 255]);
    // One channel is grey, two are red and green.
    assert_eq!(texel(vk::Format::R32_SFLOAT, &0.5f32.to_le_bytes()).1, [128, 128, 128, 255]);
    let rg: Vec<u8> = [0x3c00u16, 0].iter().flat_map(|x| h(*x)).collect();
    assert_eq!(texel(vk::Format::R16G16_SFLOAT, &rg).1, [0, 0, 255, 255]);
    // Integers: the low eight bits.
    assert_eq!(texel(vk::Format::R32_UINT, &0x1234u32.to_le_bytes()).1, [0x34, 0x34, 0x34, 255]);
    // Depth: grey from the depth, the stencil only in the numbers.
    let (v, p) = texel(vk::Format::D24_UNORM_S8_UINT, &0x5a00_0000u32.to_le_bytes());
    assert_eq!((v[0], v[1], p), (Val::F(0.0), Val::I(0x5a), [0, 0, 0, 255]));
    let mut d32s8 = 1.0f32.to_le_bytes().to_vec();
    d32s8.extend_from_slice(&[7, 0, 0, 0]);
    let (v, p) = texel(vk::Format::D32_SFLOAT_S8_UINT, &d32s8);
    assert_eq!((v[0], v[1], p), (Val::F(1.0), Val::I(7), [255, 255, 255, 255]));
    // R11G11B10: R 1.0, G 0, B 0.5.
    let w: u32 = (15 << 6) | (14 << 5) << 22;
    assert_eq!(texel(vk::Format::B10G11R11_UFLOAT_PACK32, &w.to_le_bytes()).1, [128, 0, 255, 255]);
    // A2B10G10R10: R at bit 0.
    assert_eq!(texel(vk::Format::A2B10G10R10_UNORM_PACK32, &0x3ffu32.to_le_bytes()).1, [0, 0, 255, 255]);
}

#[test]
fn the_numbers_say_zeros_nans_and_range() {
    let d = decoder(vk::Format::R16_SFLOAT).unwrap();
    let mut s = Stats::default();
    for h in [0u16, 0x3e00, 0x7e00, 0xc000, 0x7c00] {
        s.add(&d.decode(&h.to_le_bytes()), 1);
    }
    assert_eq!(s.summary(&d), "5 texels; R -2.000e0..inf nan 1 inf 1 zero 1");
    let d = decoder(vk::Format::D24_UNORM_S8_UINT).unwrap();
    let mut s = Stats::default();
    s.add(&d.decode(&0xff00_0000u32.to_le_bytes()), 2);
    assert_eq!(s.summary(&d), "1 texels; depth 0..0 nan 0 inf 0 zero 1; stencil 255..255 zero 0");
    let d = decoder(vk::Format::R32_SFLOAT).unwrap();
    let mut s = Stats::default();
    s.add(&d.decode(&f32::NAN.to_le_bytes()), 1);
    assert_eq!(s.summary(&d), "1 texels; R all NaN (1)");
}

#[test]
fn floats_are_written_by_hand_right() {
    use pixels::sci;
    assert_eq!(sci(1.0), "1.000e0");
    assert_eq!(sci(1.5), "1.500e0");
    assert_eq!(sci(0.0015), "1.500e-3");
    assert_eq!(sci(-123456.0), "-1.235e5");
    assert_eq!(sci(9.9996), "1.000e1");
    assert_eq!(sci(65504.0), "6.550e4");
    assert_eq!(sci(f32::from_bits(1)), "1.401e-45");
    assert_eq!(sci(f32::MAX), "3.403e38");
    assert_eq!((sci(0.0), sci(-0.0), sci(f32::NAN), sci(f32::NEG_INFINITY)),
               ("0".into(), "-0".into(), "nan".into(), "-inf".into()));
}

/// Every format the driver makes images of has a name, and every one
/// that is neither block-compressed nor twelve bytes a decoder of its
/// element's size.
#[test]
fn every_row_of_the_format_table_is_read() {
    let all = (0..=184).map(vk::Format::from_raw).chain([vk::Format::A8_UNORM_KHR]);
    let mut n = 0;
    for f in all {
        let Some(i) = format::info(f) else { continue };
        n += 1;
        assert!(pixels::format_name(f).is_some(), "format {} has no name", f.as_raw());
        if i.compressed() || i.el.bytes == 12 {
            assert!(decoder(f).is_none());
            continue;
        }
        let d = decoder(f).unwrap_or_else(|| panic!("format {} has no decoder", f.as_raw()));
        assert_eq!(d.bytes, i.el.bytes, "format {}", f.as_raw());
        assert_eq!(d.is_depth(), i.zeta.is_some(), "format {}", f.as_raw());
    }
    assert!(n > 60, "{n} formats");
}

/// The kernel's header (kernel/src/shots.rs `header`), as written there,
/// against the driver's: the same 54 bytes, and the fields where a BMP
/// reader looks.
#[test]
fn the_bmp_header_is_the_kernels() {
    fn kernel(width: usize, height: usize) -> Vec<u8> {
        let data = width * height * 4;
        let mut out = Vec::with_capacity(54);
        out.extend_from_slice(b"BM");
        out.extend_from_slice(&((54 + data) as u32).to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&54u32.to_le_bytes());
        out.extend_from_slice(&40u32.to_le_bytes());
        out.extend_from_slice(&(width as i32).to_le_bytes());
        out.extend_from_slice(&(-(height as i32)).to_le_bytes());
        out.extend_from_slice(&1u16.to_le_bytes());
        out.extend_from_slice(&32u16.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&(data as u32).to_le_bytes());
        out.extend_from_slice(&2835u32.to_le_bytes());
        out.extend_from_slice(&2835u32.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        out
    }
    for (w, h) in [(2, 1), (2560, 1440), (37, 50)] {
        assert_eq!(pixels::bmp_header(w, h).to_vec(), kernel(w as usize, h as usize));
    }
    let f = pixels::bmp_header(2, 1);
    assert_eq!(i32::from_le_bytes([f[22], f[23], f[24], f[25]]), -1);
    assert_eq!(u16::from_le_bytes([f[28], f[29]]), 32);
}
