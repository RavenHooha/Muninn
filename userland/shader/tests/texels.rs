//! The surface instructions and texel buffer fetches VKTEXEL's shaders
//! compile to (userland/vktexel/shaders, built with glslang 16.7.0):
//! every shader compiles, and each SULD, SUST and SUATOM is decoded back
//! out of the machine words - the opcode, the shape, the channel mask,
//! the atomic's op and type - and its handle register traced back to the
//! constant buffer word it was loaded from: the binding's descriptor,
//! used as the header index it is (no sampler above it).
//!
//! VKTEXEL runs the same shaders on the card and checks the values.

use shader::{compile_with, Compiled, Kind};

fn words(bytes: &[u8]) -> Vec<u32> {
    bytes.chunks(4).map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect()
}

/// Set `s` at constant buffer `1 + s`; a one-word descriptor (texture,
/// storage image, texel buffer) at byte 4 * binding, a storage buffer's
/// sixteen bytes at 64 + 16 * binding (apart from the words).
fn binding(set: u32, binding: u32, kind: Kind) -> Option<(u8, u16)> {
    match kind {
        Kind::Texture => Some(((1 + set) as u8, (4 * binding) as u16)),
        Kind::Storage => Some(((1 + set) as u8, (64 + 16 * binding) as u16)),
        Kind::Push => Some((0, 0)),
        _ => None,
    }
}

fn compile(name: &str) -> Compiled {
    let path = format!("{}/../vktexel/shaders/{name}.spv", env!("CARGO_MANIFEST_DIR"));
    let bytes = std::fs::read(&path).unwrap_or_else(|e| panic!("{path}: {e}"));
    compile_with(&words(&bytes), &binding).unwrap_or_else(|e| panic!("{name}: {e}"))
}

fn bits(i: &[u32], at: u32, n: u32) -> u32 {
    let w = ((i[(at / 32) as usize] as u64) | ((i.get((at / 32 + 1) as usize).copied().unwrap_or(0) as u64) << 32)) >> (at % 32);
    (w & ((1u64 << n) - 1)) as u32
}

/// One surface instruction, decoded where NAK and nouveau's gv100
/// emitter put the fields.
#[derive(Debug, PartialEq, Clone, Copy)]
struct Su {
    opcode: u32,
    dim: u32,
    /// The channel mask (75:72) of a load or store, the type (75:73) of
    /// an atomic.
    mask_or_type: u32,
    /// An atomic's op (90:87).
    atom: u32,
    handle: u32,
    coord: u32,
    data: u32,
    dst: u32,
    order: u32,
}

const SULD: u32 = 0x998;
const SUST: u32 = 0x99c;
const SUATOM: u32 = 0x394;
const SUATOM_CAS: u32 = 0x396;
const TLD_BINDLESS: u32 = 0x367;
const TXQ_BINDLESS: u32 = 0x370;
const LDC: u32 = 0xb82;

fn surfaces(code: &[u32]) -> Vec<(usize, Su)> {
    code.chunks(4).enumerate().filter(|(_, i)| [SULD, SUST, SUATOM, SUATOM_CAS].contains(&(i[0] & 0xfff))).map(|(k, i)| {
        let opcode = i[0] & 0xfff;
        let atomic = opcode == SUATOM || opcode == SUATOM_CAS;
        (k, Su {
            opcode,
            dim: bits(i, 61, 3),
            mask_or_type: if atomic { bits(i, 73, 3) } else { bits(i, 72, 4) },
            atom: bits(i, 87, 4),
            handle: bits(i, 64, 8),
            coord: bits(i, 24, 8),
            data: bits(i, 32, 8),
            dst: bits(i, 16, 8),
            order: bits(i, 77, 4),
        })
    }).collect()
}

fn count(code: &[u32], opcode: u32) -> usize {
    code.chunks(4).filter(|i| i[0] & 0xfff == opcode).count()
}

/// The constant buffer word (slot, byte offset) the value in register
/// `r` was last loaded from before instruction `at`, following moves.
fn loaded_from(code: &[u32], at: usize, r: u32) -> Option<(u32, u32)> {
    let mut r = r;
    for k in (0..at).rev() {
        let i = &code[4 * k..4 * k + 4];
        if bits(i, 16, 8) != r {
            continue;
        }
        match i[0] & 0xfff {
            LDC => return Some((bits(i, 54, 5), bits(i, 38, 16))),
            // MOV Rd, Rs (form 1): follow the source.
            0x202 => r = bits(i, 32, 8),
            _ if i[0] & 0x1ff == 0x002 => r = bits(i, 32, 8),
            _ => return None,
        }
    }
    None
}

/// The shape numbers (NAK's set_image_dim).
const D1: u32 = 0;
const BUFFER: u32 = 1;
const D2: u32 = 3;
const ARRAY2: u32 = 4;
const D3: u32 = 5;

#[test]
fn every_vktexel_shader_compiles() {
    for name in ["ubuf_fetch.frag", "ubuf_size.frag", "ubuf_unorm.frag", "ubuf.comp", "sbuf_store.comp",
                 "sbuf_load.comp", "sbuf_rgba8.comp", "sbuf_nofmt.comp", "sbuf_readfmt.comp", "ssbo_atomic.comp",
                 "tbuf_atomic.comp", "img_layer.comp", "img_fetch.comp", "img_r32f.comp", "img_3d.comp",
                 "img_atomic.comp", "g_write.comp", "g_read.frag", "null_rw.comp", "null_sample.comp",
                 "pstore.frag", "pstore_early.frag", "pstore_read.comp", "img_cube.comp"] {
        compile(name);
    }
    let _ = D1;
}

/// imageStore of a uvec4 to an r32ui buffer: SUST.D of one channel (the
/// format's - NAK's shrink_image_store), shape BUFFER, strong GPU order,
/// the handle binding 0's word.
#[test]
fn a_store_to_an_r32ui_buffer_is_one_channel() {
    let c = compile("sbuf_store.comp");
    let s = surfaces(&c.code);
    assert_eq!(s.len(), 1);
    let (at, su) = s[0];
    assert_eq!((su.opcode, su.dim, su.mask_or_type, su.order), (SUST, BUFFER, 1, 0x7));
    assert_eq!(loaded_from(&c.code, at, su.handle), Some((1, 0)));
}

/// A no-format store of a uvec4 keeps all four channels; a no-format
/// load reads four and its size query is TXQ.
#[test]
fn stores_and_loads_without_a_format_take_four_channels() {
    let c = compile("sbuf_nofmt.comp");
    let s = surfaces(&c.code);
    assert_eq!(s.len(), 1);
    assert_eq!((s[0].1.opcode, s[0].1.dim, s[0].1.mask_or_type), (SUST, BUFFER, 0xf));
    let c = compile("sbuf_readfmt.comp");
    let s = surfaces(&c.code);
    assert!(s.iter().any(|(_, x)| (x.opcode, x.dim, x.mask_or_type) == (SULD, BUFFER, 0xf)));
    assert_eq!(count(&c.code, TXQ_BINDLESS), 1);
}

/// imageStore to a 2D rgba8 view: four channels, shape 2D, coordinates
/// two registers aligned to two; the two imageSize queries are TXQ.
#[test]
fn a_store_to_a_2d_level_and_two_size_queries() {
    let c = compile("img_layer.comp");
    let s = surfaces(&c.code);
    assert_eq!(s.len(), 1);
    let (at, su) = s[0];
    assert_eq!((su.opcode, su.dim, su.mask_or_type), (SUST, D2, 0xf));
    assert_eq!(su.coord % 2, 0);
    assert_eq!(su.data % 4, 0);
    assert_eq!(loaded_from(&c.code, at, su.handle), Some((1, 0)));
    assert_eq!(count(&c.code, TXQ_BINDLESS), 2);
}

/// A 3D storage view: SUST shape 3D, three coordinates in a run aligned
/// to four.
#[test]
fn a_store_to_a_3d_view() {
    let c = compile("img_3d.comp");
    let s = surfaces(&c.code);
    assert_eq!(s.len(), 1);
    assert_eq!((s[0].1.opcode, s[0].1.dim, s[0].1.mask_or_type), (SUST, D3, 1));
    assert_eq!(s[0].1.coord % 4, 0);
}

/// Image atomics: ADD.U32 on a 2D array (three coordinates), MAX.S32 and
/// CAS on a 2D image of signed integers; every result register distinct
/// from the sources, the CAS data a pair aligned to two.
#[test]
fn image_atomics_on_a_2d_array_and_a_signed_2d_image() {
    let c = compile("img_atomic.comp");
    let s: Vec<Su> = surfaces(&c.code).into_iter().map(|x| x.1).collect();
    assert_eq!(s.len(), 3);
    let add = s.iter().find(|x| x.opcode == SUATOM && x.atom == 0).expect("an add");
    assert_eq!((add.dim, add.mask_or_type), (ARRAY2, 0));
    assert_eq!(add.coord % 4, 0);
    let max = s.iter().find(|x| x.opcode == SUATOM && x.atom == 2).expect("a max");
    assert_eq!((max.dim, max.mask_or_type), (D2, 1));
    let cas = s.iter().find(|x| x.opcode == SUATOM_CAS).expect("a compare-and-swap");
    assert_eq!(cas.dim, D2);
    assert_eq!(cas.data % 2, 0);
    assert!(cas.dst != cas.data && cas.dst != cas.data + 1 && cas.dst != cas.handle);
}

/// Every atomic VKTEXEL's buffer case does, through storage texel
/// buffers: ADD, EXCH (8), CAS, AND (5), OR (6), XOR (7) on U32, MAX (2)
/// and MIN (1) on S32 - all shape BUFFER.
#[test]
fn texel_buffer_atomics_of_every_kind() {
    let c = compile("tbuf_atomic.comp");
    let s: Vec<Su> = surfaces(&c.code).into_iter().map(|x| x.1).collect();
    assert!(s.iter().all(|x| x.dim == BUFFER));
    let has = |op: u32, ty: u32| s.iter().any(|x| x.opcode == SUATOM && x.atom == op && x.mask_or_type == ty);
    for (op, ty) in [(0, 0), (8, 0), (5, 0), (6, 0), (7, 0), (2, 1), (1, 1)] {
        assert!(has(op, ty), "op {op} type {ty}");
    }
    assert_eq!(s.iter().filter(|x| x.opcode == SUATOM_CAS).count(), 1);
}

/// texelFetch of a samplerBuffer: TLD with a bindless handle, shape 1D,
/// level zero (mode 1), the handle binding 0's word as it is.
#[test]
fn a_texel_buffer_fetch_is_a_1d_tld_at_level_zero() {
    let c = compile("ubuf_fetch.frag");
    let tlds: Vec<(usize, &[u32])> = c.code.chunks(4).enumerate().filter(|(_, i)| i[0] & 0xfff == TLD_BINDLESS).collect();
    assert_eq!(tlds.len(), 4);
    for (at, i) in tlds {
        assert_eq!((bits(i, 61, 3), bits(i, 87, 3), bits(i, 59, 1)), (0, 1, 1));
        // src1 = [handle]: the handle register traced to binding 0.
        assert_eq!(loaded_from(&c.code, at, bits(i, 32, 8)), Some((1, 0)));
    }
}

/// Loads through null descriptors still compile to SULD of a 2D image
/// and a buffer.
#[test]
fn loads_of_2d_images_and_buffers() {
    let c = compile("null_rw.comp");
    let s: Vec<Su> = surfaces(&c.code).into_iter().map(|x| x.1).collect();
    assert!(s.iter().any(|x| x.opcode == SULD && x.dim == D2));
    assert!(s.iter().any(|x| x.opcode == SULD && x.dim == BUFFER));
    assert!(s.iter().any(|x| x.opcode == SUST && x.dim == D2));
}

/// A pixel shader that stores sets the header's DOES_LOAD_OR_STORE (26)
/// and DOES_GLOBAL_STORE (16); one that only fetches sets neither.
#[test]
fn the_header_says_when_a_pixel_shader_touches_memory() {
    let c = compile("ubuf_fetch.frag");
    assert_eq!((c.header[0] >> 26 & 1, c.header[0] >> 16 & 1), (0, 0));
    let c = compile_with(&words(include_bytes!("glsl/store.frag.spv")), &binding).unwrap();
    assert_eq!((c.header[0] >> 26 & 1, c.header[0] >> 16 & 1), (1, 1));
    let s: Vec<Su> = surfaces(&c.code).into_iter().map(|x| x.1).collect();
    assert!(s.iter().any(|x| x.opcode == SUST && x.dim == D2) && s.iter().any(|x| x.opcode == SUATOM && x.dim == BUFFER));
}

/// A coordinate extracted again after OpImageWrite took it, and a
/// constant coordinate used again: both compile (OpImageWrite has no
/// result, so its coordinate is not given the image's type).
#[test]
fn a_coordinate_is_still_itself_after_a_store() {
    // glslang reloads `p` (and `p.x`, by an access chain) from its
    // variable for every use; to make the coordinate itself be read again,
    // the first scalar OpLoad after the first OpImageWrite - `p.x`, an int
    // - becomes an OpCompositeExtract of component 0 of that write's
    // coordinate (the ivec2 `p` loaded for the store).
    let w0 = words(include_bytes!("glsl/reuse.comp.spv"));
    let mut w = w0[..5].to_vec();
    let mut at = 5;
    let (mut coordinate, mut patched) = (None, false);
    while at < w0.len() {
        let (n, opcode) = ((w0[at] >> 16) as usize, w0[at] & 0xffff);
        let i = &w0[at..at + n];
        match (opcode, coordinate) {
            (99, None) => coordinate = Some(i[2]),
            // OpLoad %type %result %pointer of the int `p.x`.
            (61, Some(c)) if !patched => {
                let is_int = w0.windows(4).any(|t| t[0] == (4 << 16 | 21) && t[1] == i[1] && t[2] == 32);
                if is_int {
                    w.extend_from_slice(&[5 << 16 | 81, i[1], i[2], c, 0]);
                    patched = true;
                    at += n;
                    continue;
                }
            }
            _ => {}
        }
        w.extend_from_slice(i);
        at += n;
    }
    assert!(patched, "no scalar load after the store");
    let c = compile_with(&w, &binding).unwrap_or_else(|e| panic!("reuse.comp: {e}"));
    let s: Vec<Su> = surfaces(&c.code).into_iter().map(|x| x.1).collect();
    assert_eq!(s.iter().filter(|x| x.opcode == SUST).count(), 2);
}
