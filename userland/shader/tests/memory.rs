//! The memory, system-register and barrier instructions compute and
//! storage buffers need, each expected word built field by field from
//! where Mesa's NAK encoder puts the field (sm70_encode.rs: OpLd, OpSt,
//! OpAtom, OpIMad64, OpS2R, OpBar, OpMemBar, OpCCtl, and the UGPR-mode
//! address helpers set_reg_addr / set_ureg_addr / set_rev_pred_src),
//! independently of our encoder's code. One word is also anchored in
//! silicon: the 64-bit store the kernel's hand-assembled compute
//! dispatch ran on the card (OBSERVED.md, 2026-12-20).

use shader::encode::{encode, sr, Atom, AtomTy, Deps, Instr, Mem, Op, Scope, Src};

fn word(fields: &[(usize, usize, u64)]) -> [u32; 4] {
    let mut w = [0u32; 4];
    let mut put = |lo: usize, width: usize, v: u64| {
        for i in 0..width {
            if (v >> i) & 1 == 1 {
                w[(lo + i) / 32] |= 1 << ((lo + i) % 32);
            }
        }
    };
    for &(lo, width, v) in fields {
        put(lo, width, v);
    }
    put(110, 3, 7); // write scoreboard: none
    put(113, 3, 7); // read scoreboard: none
    w
}

fn op(o: Op) -> [u32; 4] {
    encode(&Instr { op: o, deps: Deps::default() })
}

const PT: u64 = 7;
const URZ: u64 = 63;
/// MemOrder::Strong(MemScope::GPU) on SM80+, at 80:77.
const STRONG_GPU: u64 = 0x7;
/// MemEvictionPriority::Normal, at 86:84.
const NORMAL: u64 = 1;

#[test]
fn the_store_the_card_ran_differs_only_in_its_order() {
    // ST.E.STRONG.SYS [R0.64], R2 - the fourth instruction of
    // nvpush's compute::kernel, run on the card 2026-12-20. Ours is
    // the same store at GPU scope: 0x7 where the card ran 0xa.
    let ran = [0x0000_7986u32, 0x0000_0002, 0x0c11_493f, 0x000f_de00];
    let mut ours = encode(&Instr {
        op: Op::Stg { addr: 0, offset: 0, data: 2, mem: Mem::B32, guard: None },
        deps: Deps { delay: 15, yld: false, wr: None, rd: None, wait: 0, reuse: 0 },
    });
    // 80:77 is bits 13..16 of word 2: put the card's order back.
    ours[2] = (ours[2] & !(0xf << 13)) | (0xa << 13);
    assert_eq!(ours, ran);
}

#[test]
fn ldg_bounded_by_a_predicate() {
    // LDG.E.128.STRONG.GPU R4, [R2.64+0x10], P1 (zeros where P1 fails):
    // 0x981; dst 23:16; addr 31:24 with .64 at 90; URZ 37:32 counted
    // 64-bit at 72; the predicate backwards at 66:64 (7 - 1 = 6), not at
    // 67; fault predicate PT 83:81; B128 (6) at 75:73; order, eviction;
    // offset 63:40; UGPR mode 91.
    assert_eq!(
        op(Op::Ldg { dst: 4, addr: 2, offset: 0x10, mem: Mem::B128, pred: Some((1, false)), constant: false }),
        word(&[(0, 12, 0x981), (12, 3, PT), (16, 8, 4), (24, 8, 2), (90, 1, 1), (32, 6, URZ), (72, 1, 1),
               (64, 3, 6), (81, 3, PT), (73, 3, 6), (77, 4, STRONG_GPU), (84, 3, NORMAL),
               (40, 24, 0x10), (91, 1, 1)]),
    );
    // No predicate is PT, encoded 0; a negated one sets 67; a negative
    // offset is 24-bit two's complement.
    assert_eq!(
        op(Op::Ldg { dst: 9, addr: 6, offset: -8, mem: Mem::B32, pred: Some((3, true)), constant: false }),
        word(&[(0, 12, 0x981), (12, 3, PT), (16, 8, 9), (24, 8, 6), (90, 1, 1), (32, 6, URZ), (72, 1, 1),
               (64, 3, 4), (67, 1, 1), (81, 3, PT), (73, 3, 4), (77, 4, STRONG_GPU), (84, 3, NORMAL),
               (40, 24, 0xff_fff8), (91, 1, 1)]),
    );
    assert_eq!(
        op(Op::Ldg { dst: 0, addr: 2, offset: 0, mem: Mem::B64, pred: None, constant: false }),
        word(&[(0, 12, 0x981), (12, 3, PT), (16, 8, 0), (24, 8, 2), (90, 1, 1), (32, 6, URZ), (72, 1, 1),
               (64, 3, 0), (81, 3, PT), (73, 3, 5), (77, 4, STRONG_GPU), (84, 3, NORMAL), (91, 1, 1)]),
    );
    // The read-only path, LDG.E.64.CONSTANT: order 0x4 (NAK set_mem_order
    // for SM80; nvdisasm reads it back as .CONSTANT).
    assert_eq!(
        op(Op::Ldg { dst: 0, addr: 2, offset: 0, mem: Mem::B64, pred: None, constant: true }),
        word(&[(0, 12, 0x981), (12, 3, PT), (16, 8, 0), (24, 8, 2), (90, 1, 1), (32, 6, URZ), (72, 1, 1),
               (64, 3, 0), (81, 3, PT), (73, 3, 5), (77, 4, 0x4), (84, 3, NORMAL), (91, 1, 1)]),
    );
}

#[test]
fn stg_under_a_guard() {
    // @!P2 STG.E.64.STRONG.GPU [R10.64+0x8], R4: 0x986; URZ at 69:64
    // (64-bit, 72); data 39:32; the guard 14:12 with its not at 15.
    assert_eq!(
        op(Op::Stg { addr: 10, offset: 8, data: 4, mem: Mem::B64, guard: Some((2, true)) }),
        word(&[(0, 12, 0x986), (12, 3, 2), (15, 1, 1), (24, 8, 10), (90, 1, 1), (64, 6, URZ), (72, 1, 1),
               (73, 3, 5), (77, 4, STRONG_GPU), (84, 3, NORMAL), (32, 8, 4), (40, 24, 8), (91, 1, 1)]),
    );
}

#[test]
fn atomg_add_and_compare_and_swap() {
    // ATOMG.E.ADD.STRONG.GPU PT, R7, [R2.64+0x4], R5: 0x9a8; op 90:87
    // (ADD 0); addr 31:24, its .64 at 70; URZ 69:64 with 72; data
    // 39:32; type 75:73 (U32 0); fault PT 83:81; UGPR 91.
    assert_eq!(
        op(Op::AtomG { dst: 7, addr: 2, offset: 4, data: 5, cmp: None, op: Atom::Add, ty: AtomTy::U32, guard: None }),
        word(&[(0, 12, 0x9a8), (12, 3, PT), (16, 8, 7), (24, 8, 2), (87, 4, 0), (70, 1, 1), (64, 6, URZ), (72, 1, 1),
               (32, 8, 5), (40, 24, 4), (81, 3, PT), (73, 3, 0), (77, 4, STRONG_GPU), (84, 3, NORMAL), (91, 1, 1)]),
    );
    // A signed max with no result wanted (RZ), under P0.
    assert_eq!(
        op(Op::AtomG { dst: 255, addr: 4, offset: 0, data: 8, cmp: None, op: Atom::Max, ty: AtomTy::I32, guard: Some((0, false)) }),
        word(&[(0, 12, 0x9a8), (12, 3, 0), (16, 8, 255), (24, 8, 4), (87, 4, 2), (70, 1, 1), (64, 6, URZ), (72, 1, 1),
               (32, 8, 8), (81, 3, PT), (73, 3, 1), (77, 4, STRONG_GPU), (84, 3, NORMAL), (91, 1, 1)]),
    );
    // ATOMG.E.CAS: 0x3a9, the address's .64 at 72, the comparand at
    // 39:32, the new value at 71:64; no op field, no UGPR bit.
    assert_eq!(
        op(Op::AtomG { dst: 1, addr: 2, offset: 0, data: 6, cmp: Some(5), op: Atom::CmpExch, ty: AtomTy::U32, guard: None }),
        word(&[(0, 12, 0x3a9), (12, 3, PT), (16, 8, 1), (24, 8, 2), (72, 1, 1), (32, 8, 5), (64, 8, 6),
               (81, 3, PT), (73, 3, 0), (77, 4, STRONG_GPU), (84, 3, NORMAL)]),
    );
}

#[test]
fn shared_loads_stores_and_atomics() {
    // LDS.U.128 R8, [R3+0x40]: 0x984; URZ 37:32; type 75:73; stride
    // 79:78 x1; offset 63:40; UGPR 91. No order or eviction.
    assert_eq!(
        op(Op::Lds { dst: 8, addr: 3, offset: 0x40, mem: Mem::B128 }),
        word(&[(0, 12, 0x984), (12, 3, PT), (16, 8, 8), (24, 8, 3), (32, 6, URZ), (73, 3, 6), (40, 24, 0x40), (91, 1, 1)]),
    );
    // STS [RZ+0x100], R2: 0x988; URZ 69:64; data 39:32.
    assert_eq!(
        op(Op::Sts { addr: 255, offset: 0x100, data: 2, mem: Mem::B32 }),
        word(&[(0, 12, 0x988), (12, 3, PT), (24, 8, 255), (64, 6, URZ), (32, 8, 2), (73, 3, 4), (40, 24, 0x100), (91, 1, 1)]),
    );
    // ATOMS.ADD R4, [R1], R2: 0x98c; URZ 69:64; UGPR 91; op 90:87.
    assert_eq!(
        op(Op::AtomS { dst: 4, addr: 1, offset: 0, data: 2, cmp: None, op: Atom::Add, ty: AtomTy::U32 }),
        word(&[(0, 12, 0x98c), (12, 3, PT), (16, 8, 4), (24, 8, 1), (64, 6, URZ), (91, 1, 1), (32, 8, 2), (87, 4, 0)]),
    );
    // ATOMS.CAS R4, [R1+0x8], R2, R3: 0x38d, comparand 39:32, data 71:64.
    assert_eq!(
        op(Op::AtomS { dst: 4, addr: 1, offset: 8, data: 3, cmp: Some(2), op: Atom::CmpExch, ty: AtomTy::U32 }),
        word(&[(0, 12, 0x38d), (12, 3, PT), (16, 8, 4), (24, 8, 1), (32, 8, 2), (64, 8, 3), (40, 24, 8)]),
    );
}

#[test]
fn imad_wide_adds_an_offset_to_an_address() {
    // IMAD.WIDE.U32 R4, R9, 0x1, R2: encode_alu(0x025, ...) form 4 -
    // the immediate in 63:32, the pair c at 71:64; carry-out PT 83:81;
    // signedness 73 clear.
    assert_eq!(
        op(Op::IMadWide { dst: 4, a: Src::R(9), b: Src::Imm(1), c: 2, signed: false }),
        word(&[(0, 9, 0x025), (9, 3, 4), (12, 3, PT), (16, 8, 4), (24, 8, 9), (32, 32, 1), (64, 8, 2), (81, 3, PT)]),
    );
    // Both registers: form 1, b at 39:32.
    assert_eq!(
        op(Op::IMadWide { dst: 6, a: Src::R(1), b: Src::R(3), c: 8, signed: true }),
        word(&[(0, 9, 0x025), (9, 3, 1), (12, 3, PT), (16, 8, 6), (24, 8, 1), (32, 8, 3), (64, 8, 8), (73, 1, 1), (81, 3, PT)]),
    );
}

#[test]
fn popc_counts_bits() {
    // POPC R3, R7: encode_alu(0x109, dst, None, src, None) - the source
    // in the second slot, form 1, its bitwise not at 63 clear.
    assert_eq!(op(Op::PopC { dst: 3, src: Src::R(7) }),
               word(&[(0, 9, 0x109), (9, 3, 1), (12, 3, PT), (16, 8, 3), (32, 8, 7)]));
}

#[test]
fn system_registers_and_barriers() {
    // S2R R0, SR_TID.Y: 0x919, the index at 79:72.
    assert_eq!(op(Op::S2R { dst: 0, sr: sr::TID_Y }), word(&[(0, 12, 0x919), (12, 3, PT), (16, 8, 0), (72, 8, 0x22)]));
    assert_eq!(op(Op::S2R { dst: 5, sr: sr::CTAID_Z }), word(&[(0, 12, 0x919), (12, 3, PT), (16, 8, 5), (72, 8, 0x27)]));
    // BAR.SYNC: 0xb1d and nothing else.
    assert_eq!(op(Op::Bar), word(&[(0, 12, 0xb1d), (12, 3, PT)]));
    // MEMBAR.GPU / .CTA: 0x992, the scope at 78:76.
    assert_eq!(op(Op::MemBar { scope: Scope::Gpu, guard: None }), word(&[(0, 12, 0x992), (12, 3, PT), (76, 3, 2)]));
    assert_eq!(op(Op::MemBar { scope: Scope::Cta, guard: None }), word(&[(0, 12, 0x992), (12, 3, PT)]));
    // @P3 MEMBAR.SYS: the scope 3, the guard 14:12 as any instruction's
    // (the shared memory check's barrier, only where a record was written).
    assert_eq!(op(Op::MemBar { scope: Scope::Sys, guard: Some((3, false)) }), word(&[(0, 12, 0x992), (12, 3, 3), (76, 3, 3)]));
    // CCTL.IVALL and .WBALL: 0x98f, RZ at 31:24, the op at 90:87
    // (CCtlOp::IVAll 4, WBAll 7).
    assert_eq!(op(Op::CCtl { op: 4 }), word(&[(0, 12, 0x98f), (12, 3, PT), (24, 8, 255), (87, 4, 4)]));
    assert_eq!(op(Op::CCtl { op: 7 }), word(&[(0, 12, 0x98f), (12, 3, PT), (24, 8, 255), (87, 4, 7)]));
}
