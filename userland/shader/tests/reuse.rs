//! Operand reuse: which register each reuse bit names, read back out of
//! compiled code by a table of our own - the one nvdisasm gave for SM86
//! on 2026-12-27, every ALU form the compiler emits with each bit set
//! alone - and that the next instruction reads that register through
//! the same port.

use shader::encode::{reuse_slots, Op, Round, Src};

fn words(bytes: &[u8]) -> Vec<u32> {
    bytes.chunks(4).map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect()
}

fn bits(w: &[u32], lo: usize, width: usize) -> u32 {
    let mut v = 0u32;
    for i in 0..width {
        let b = lo + i;
        v |= ((w[b / 32] >> (b % 32)) & 1) << i;
    }
    v
}

/// The register an instruction reads through `port` (0 a, 1 b, 2 c), by
/// opcode and form, as nvdisasm draws the reuse bit: a in 31:24; b in
/// 39:32 when both sources after a are registers (form 1) and in 71:64
/// when the third is not (forms 2, 3, 7); c in 71:64 - except FADD, whose
/// register second source in 39:32 is port c. MOV's source is port b.
fn port_reg(w: &[u32], port: usize) -> Option<u32> {
    let op = bits(w, 0, 9);
    let form = bits(w, 9, 3);
    let field = match (op, port, form) {
        (0x002, 1, 1) => 32,
        (0x002, _, _) => return None,
        (0x021, 0, _) => 24,
        (0x021, 2, 1) => 32,
        (0x021, _, _) => return None,
        (_, 0, _) => 24,
        (_, 1, 1) => 32,
        (_, 1, 2 | 3 | 7) => 64,
        (_, 2, 1 | 4 | 5 | 6) => 64,
        _ => return None,
    };
    Some(bits(w, field, 8))
}

#[test]
fn fadd_reads_its_second_register_through_the_third_port() {
    let rn = Round::NearestEven;
    let fadd = Op::FAdd { dst: 0, a: Src::R(1), b: Src::R(2), rnd: rn, ftz: false, sat: false };
    assert_eq!(reuse_slots(&fadd), Some(([Some(1), None, Some(2)], Some(0))));
    let fadd_c = Op::FAdd { dst: 0, a: Src::R(1), b: Src::Imm(0x3f80_0000), rnd: rn, ftz: false, sat: false };
    assert_eq!(reuse_slots(&fadd_c), Some(([Some(1), None, None], Some(0))));
    let ffma_rrc = Op::FFma { dst: 4, a: Src::R(5), b: Src::R(6), c: Src::Cb { bank: 3, offset: 0x10, neg: false }, rnd: rn, ftz: false };
    assert_eq!(reuse_slots(&ffma_rrc), Some(([Some(5), Some(6), None], Some(4))));
    let ffma_rir = Op::FFma { dst: 4, a: Src::Neg(5), b: Src::Imm(1), c: Src::R(7), rnd: rn, ftz: false };
    assert_eq!(reuse_slots(&ffma_rir), Some(([Some(5), None, Some(7)], Some(4))));
    assert_eq!(reuse_slots(&Op::Mov { dst: 3, src: Src::R(9) }), Some(([None, Some(9), None], Some(3))));
    assert_eq!(reuse_slots(&Op::Mov { dst: 3, src: Src::Zero }), Some(([None, None, None], Some(3))));
}

#[test]
fn every_reuse_is_read_again_by_the_next_instruction() {
    let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/glsl");
    let mut marked = 0;
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().map(|e| e != "spv").unwrap_or(true) {
            continue;
        }
        let Ok(c) = shader::compile(&words(&std::fs::read(&path).unwrap())) else { continue };
        let code: Vec<&[u32]> = c.code.chunks(4).collect();
        for (k, w) in code.iter().enumerate() {
            let reuse = bits(w, 122, 4);
            if reuse == 0 {
                continue;
            }
            let name = path.file_name().unwrap().to_string_lossy();
            assert_eq!(bits(w, 109, 1), 1, "{name}: instruction {k} keeps a reuse without bit 109");
            let next = code.get(k + 1).unwrap_or_else(|| panic!("{name}: a reuse on the last instruction"));
            let op = bits(w, 0, 9);
            for port in 0..3 {
                if reuse & (1 << port) == 0 {
                    continue;
                }
                marked += 1;
                let here = port_reg(w, port).unwrap_or_else(|| panic!("{name}: {k} ({op:#x}) reuses port {port}, which reads no register"));
                assert_ne!(here, 255, "{name}: {k} reuses RZ");
                assert_eq!(port_reg(next, port), Some(here), "{name}: {k} keeps R{here} in port {port}, and the next does not read it there");
                // SETPs write predicates; everything else here its 23:16.
                if !matches!(op, 0x00b | 0x00c) {
                    assert_ne!(bits(w, 16, 8), here, "{name}: {k} keeps R{here} it writes itself");
                }
            }
        }
    }
    assert!(marked > 0, "no shader kept a single operand");
}
