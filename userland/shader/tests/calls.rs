//! Calls to functions with control flow, booleans held in predicates,
//! and the variables DXVK's presenter writes a part at a time: SPIR-V
//! assembled by hand. Where specialization decides everything, the code
//! must be byte for byte the code of the shader written with only what
//! was decided; elsewhere the code is checked by shape - which
//! instructions, how many, on which predicate.

use shader::{compile_specialized, compile_with, Kind};

fn op(opcode: u16, args: &[u32]) -> Vec<u32> {
    let mut v = vec![((args.len() as u32 + 1) << 16) | opcode as u32];
    v.extend_from_slice(args);
    v
}

fn bind(set: u32, binding: u32, kind: Kind) -> Option<(u8, u16)> {
    match kind {
        Kind::Texture => Some(((1 + set) as u8, (4 * binding) as u16)),
        Kind::Uniform => Some(((5 + binding) as u8, 0)),
        Kind::Push => Some((0, 0)),
        Kind::Storage => Some(((1 + set) as u8, (16 * binding) as u16)),
        Kind::DynamicOffset | Kind::UniformMemory => None,
    }
}

// Opcodes.
const DECORATE: u16 = 71;
const CONSTANT: u16 = 43;
const CONSTANT_COMPOSITE: u16 = 44;
const SPEC_CONSTANT_TRUE: u16 = 48;
const SPEC_CONSTANT: u16 = 50;
const FUNCTION: u16 = 54;
const FUNCTION_PARAMETER: u16 = 55;
const FUNCTION_END: u16 = 56;
const FUNCTION_CALL: u16 = 57;
const VARIABLE: u16 = 59;
const LOAD: u16 = 61;
const STORE: u16 = 62;
const ACCESS_CHAIN: u16 = 65;
const EXT_INST: u16 = 12;
const COMPOSITE_CONSTRUCT: u16 = 80;
const BITCAST: u16 = 124;
const CONVERT_S_TO_F: u16 = 111;
const F_ADD: u16 = 129;
const ALL: u16 = 155;
const SELECT: u16 = 169;
const F_ORD_LESS_THAN: u16 = 184;
const F_ORD_GREATER_THAN: u16 = 186;
const PHI: u16 = 245;
const SELECTION_MERGE: u16 = 247;
const LABEL: u16 = 248;
const BRANCH: u16 = 249;
const BRANCH_CONDITIONAL: u16 = 250;
const SWITCH: u16 = 251;
const RETURN: u16 = 253;
const RETURN_VALUE: u16 = 254;
const UNREACHABLE: u16 = 255;
const SPEC_ID: u32 = 1;
const STORAGE_FUNCTION: u32 = 7;

// The ids every module here shares.
const MAIN: u32 = 1;
const OUT: u32 = 2;
const VOID: u32 = 3;
const FN: u32 = 4;
const FLOAT: u32 = 5;
const V4: u32 = 6;
const PTR_OUT: u32 = 7;
const BOOL: u32 = 8;
const UINT: u32 = 9;
const INT: u32 = 10;
const ENTRY: u32 = 11;
const IN: u32 = 14;
const PTR_IN: u32 = 15;
const RED: u32 = 16;
const BLUE: u32 = 17;
const ZERO: u32 = 18;
const ONE: u32 = 19;
const GLSL: u32 = 20;
/// Function types: vec4 f(), vec4 f(float).
const FN_V4: u32 = 21;
const FN_V4_F: u32 = 22;
const PTR_FN_V4: u32 = 23;
const PTR_FN_F: u32 = 24;
const BV4: u32 = 25;
const HALF: u32 = 26;
const TWO: u32 = 27;
const INT_IDX2: u32 = 28;
const FIVE: u32 = 29;

/// A pixel shader: one vec4 output at location 0, one float input at
/// location 0, red, blue, 0.0, 0.5, 1.0, 2.0 as constants; `decor`
/// after the interface decorations, `constants` after the types; then
/// main's body (from its first label) and other functions, whole.
fn module(decor: &[Vec<u32>], constants: &[Vec<u32>], main: &[Vec<u32>], others: &[Vec<Vec<u32>>]) -> Vec<u32> {
    let mut m = vec![0x0723_0203, 0x0001_0000, 0, 200, 0];
    let mut put = |i: Vec<u32>| m.extend(i);
    put(op(17, &[1])); // Capability Shader
    let mut name = b"GLSL.std.450".to_vec();
    name.resize(16, 0);
    let mut imp = vec![GLSL];
    imp.extend(name.chunks(4).map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]])));
    put(op(11, &imp)); // ExtInstImport
    put(op(14, &[0, 1])); // MemoryModel Logical GLSL450
    put(op(15, &[4, MAIN, u32::from_le_bytes(*b"main"), 0, OUT, IN])); // EntryPoint Fragment
    put(op(16, &[MAIN, 7])); // ExecutionMode OriginUpperLeft
    put(op(DECORATE, &[OUT, 30, 0])); // Location 0
    put(op(DECORATE, &[IN, 30, 0]));
    for d in decor {
        put(d.clone());
    }
    put(op(19, &[VOID]));
    put(op(33, &[FN, VOID]));
    put(op(22, &[FLOAT, 32]));
    put(op(23, &[V4, FLOAT, 4]));
    put(op(32, &[PTR_OUT, 3, V4]));
    put(op(32, &[PTR_IN, 1, FLOAT]));
    put(op(20, &[BOOL]));
    put(op(21, &[UINT, 32, 0]));
    put(op(21, &[INT, 32, 1]));
    put(op(33, &[FN_V4, V4]));
    put(op(33, &[FN_V4_F, V4, FLOAT]));
    put(op(32, &[PTR_FN_V4, STORAGE_FUNCTION, V4]));
    put(op(32, &[PTR_FN_F, STORAGE_FUNCTION, FLOAT]));
    put(op(23, &[BV4, BOOL, 4]));
    put(op(CONSTANT, &[FLOAT, ZERO, 0]));
    put(op(CONSTANT, &[FLOAT, HALF, 0.5f32.to_bits()]));
    put(op(CONSTANT, &[FLOAT, ONE, 1f32.to_bits()]));
    put(op(CONSTANT, &[FLOAT, TWO, 2f32.to_bits()]));
    put(op(CONSTANT, &[INT, INT_IDX2, 2]));
    put(op(CONSTANT, &[INT, FIVE, 5]));
    put(op(CONSTANT_COMPOSITE, &[V4, RED, ONE, ZERO, ZERO, ONE]));
    put(op(CONSTANT_COMPOSITE, &[V4, BLUE, ZERO, ZERO, ONE, ONE]));
    for c in constants {
        put(c.clone());
    }
    put(op(VARIABLE, &[PTR_OUT, OUT, 3]));
    put(op(VARIABLE, &[PTR_IN, IN, 1]));
    put(op(FUNCTION, &[VOID, MAIN, 0, FN]));
    for b in main {
        put(b.clone());
    }
    put(op(FUNCTION_END, &[]));
    for f in others {
        for i in f {
            put(i.clone());
        }
    }
    m
}

/// Main storing `colour` and returning.
fn store(colour: u32) -> Vec<Vec<u32>> {
    vec![op(LABEL, &[ENTRY]), op(STORE, &[OUT, colour]), op(RETURN, &[])]
}

/// Main storing what a call of `f` returns (with the input as its
/// argument when `arg`).
fn store_call(f: u32, arg: bool) -> Vec<Vec<u32>> {
    let mut v = vec![op(LABEL, &[ENTRY])];
    if arg {
        v.push(op(LOAD, &[FLOAT, 60, IN]));
        v.push(op(FUNCTION_CALL, &[V4, 61, f, 60]));
    } else {
        v.push(op(FUNCTION_CALL, &[V4, 61, f]));
    }
    v.push(op(STORE, &[OUT, 61]));
    v.push(op(RETURN, &[]));
    v
}

fn code(words: &[u32], spec: &[(u32, u64)]) -> (Vec<u32>, [u32; 32]) {
    let c = compile_specialized(words, &bind, spec).unwrap();
    (c.code, c.header)
}

fn plain(words: &[u32]) -> (Vec<u32>, [u32; 32]) {
    let c = compile_with(words, &bind).unwrap();
    (c.code, c.header)
}

/// The instructions' opcodes (12 bits; an ALU op's low 9 are its kind).
fn ops(code: &[u32]) -> Vec<u32> {
    code.chunks(4).map(|i| i[0] & 0xfff).collect()
}

fn count(code: &[u32], alu: u32) -> usize {
    ops(code).iter().filter(|o| **o & 0x1ff == alu).count()
}

const SEL: u32 = 0x007;
const IMNMX: u32 = 0x017;
const FSETP: u32 = 0x00b;
const ISETP: u32 = 0x00c;
const PLOP3: u32 = 0x81c;
const BRA: u32 = 0x947;
const BSSY: u32 = 0x945;

/// `vec4 f() { if (B) return red; return blue; }` with B a boolean
/// specialization constant: an early return inside a selection, the
/// merge returning too. Each value compiles to main storing that colour.
#[test]
fn a_return_decided_by_a_spec_constant_is_the_side_it_takes() {
    const B: u32 = 40;
    const F: u32 = 41;
    let f = vec![
        op(FUNCTION, &[V4, F, 0, FN_V4]),
        op(LABEL, &[50]),
        op(SELECTION_MERGE, &[52, 0]),
        op(BRANCH_CONDITIONAL, &[B, 51, 52]),
        op(LABEL, &[51]), op(RETURN_VALUE, &[RED]),
        op(LABEL, &[52]), op(RETURN_VALUE, &[BLUE]),
        op(FUNCTION_END, &[]),
    ];
    let m = module(&[op(DECORATE, &[B, SPEC_ID, 0])], &[op(SPEC_CONSTANT_TRUE, &[BOOL, B])], &store_call(F, false), &[f]);
    let red = plain(&module(&[], &[], &store(RED), &[]));
    let blue = plain(&module(&[], &[], &store(BLUE), &[]));
    assert_eq!(code(&m, &[]), red);
    assert_eq!(code(&m, &[(0, 0)]), blue);
}

/// A switch on a specialization constant (DXVK's colour spaces), every
/// case returning and the merge unreachable: the case the value picks,
/// or the default.
#[test]
fn a_switch_on_a_spec_constant_takes_its_case() {
    const C: u32 = 40;
    const F: u32 = 41;
    let f = vec![
        op(FUNCTION, &[V4, F, 0, FN_V4]),
        op(LABEL, &[50]),
        op(SELECTION_MERGE, &[53, 0]),
        op(SWITCH, &[C, 51, 1000104013, 51, 7, 52]),
        op(LABEL, &[51]), op(RETURN_VALUE, &[BLUE]),
        op(LABEL, &[52]), op(RETURN_VALUE, &[RED]),
        op(LABEL, &[53]), op(UNREACHABLE, &[]),
        op(FUNCTION_END, &[]),
    ];
    let m = module(&[op(DECORATE, &[C, SPEC_ID, 2])], &[op(SPEC_CONSTANT, &[UINT, C, 0])], &store_call(F, false), &[f]);
    let red = plain(&module(&[], &[], &store(RED), &[]));
    let blue = plain(&module(&[], &[], &store(BLUE), &[]));
    assert_eq!(code(&m, &[(2, 7)]), red);
    assert_eq!(code(&m, &[(2, 1000104013)]), blue);
    assert_eq!(code(&m, &[]), blue, "0: no case, the default");
}

/// `vec4 f(float x) { if (x < 1) { if (x < 0.5) return red; } return blue; }`:
/// the outer selection's merge is reached from two places, but a thread
/// can also leave the construct by the return - a barrier there would
/// wait for threads that never arrive. Instead the whole call gets one:
/// armed before the callee's first comparison, waited on after its last
/// branch, where its returns meet - so the code after the call runs with
/// the threads together again.
#[test]
fn a_return_inside_a_construct_waits_where_the_returns_meet() {
    const F: u32 = 41;
    let f = vec![
        op(FUNCTION, &[V4, F, 0, FN_V4_F]),
        op(FUNCTION_PARAMETER, &[FLOAT, 42]),
        op(LABEL, &[50]),
        op(F_ORD_LESS_THAN, &[BOOL, 43, 42, ONE]),
        op(SELECTION_MERGE, &[54, 0]),
        op(BRANCH_CONDITIONAL, &[43, 51, 54]),
        op(LABEL, &[51]),
        op(F_ORD_LESS_THAN, &[BOOL, 44, 42, HALF]),
        op(SELECTION_MERGE, &[53, 0]),
        op(BRANCH_CONDITIONAL, &[44, 52, 53]),
        op(LABEL, &[52]), op(RETURN_VALUE, &[RED]),
        op(LABEL, &[53]), op(BRANCH, &[54]),
        op(LABEL, &[54]), op(RETURN_VALUE, &[BLUE]),
        op(FUNCTION_END, &[]),
    ];
    let c = compile_with(&module(&[], &[], &store_call(F, true), &[f]), &bind).unwrap();
    assert_eq!(count(&c.code, FSETP), 2);
    let o = ops(&c.code);
    let at = |x: u32| o.iter().enumerate().filter(|(_, y)| **y == x).map(|(k, _)| k).collect::<Vec<_>>();
    let (bssy, bsync, bra) = (at(BSSY), at(0x941), at(BRA));
    assert_eq!((bssy.len(), bsync.len()), (1, 1), "one barrier, the call's");
    let first_fsetp = o.iter().position(|x| x & 0x1ff == FSETP).unwrap();
    assert!(bssy[0] < first_fsetp, "armed before the callee's code");
    assert!(bra.len() >= 2 && bra.iter().all(|b| *b < bsync[0]), "waited on after every branch");
    assert_eq!(*o.last().unwrap(), 0x94d);
    assert_eq!(run(&c.code, 0.25), [1.0, 0.0, 0.0, 1.0]);
    assert_eq!(run(&c.code, 0.75), [0.0, 0.0, 1.0, 1.0]);
    assert_eq!(run(&c.code, 2.0), [0.0, 0.0, 1.0, 1.0]);
}

/// A select on a comparison: one FSETP, and a SEL on its predicate for
/// each component the two colours disagree in (red and blue differ in
/// x and z only).
#[test]
fn a_select_on_a_comparison_is_sel_on_its_predicate() {
    let m = module(&[], &[], &[
        op(LABEL, &[ENTRY]),
        op(LOAD, &[FLOAT, 30, IN]),
        op(F_ORD_LESS_THAN, &[BOOL, 31, 30, ONE]),
        op(SELECT, &[V4, 32, 31, RED, BLUE]),
        op(STORE, &[OUT, 32]),
        op(RETURN, &[]),
    ], &[]);
    let c = compile_with(&m, &bind).unwrap();
    assert_eq!(count(&c.code, FSETP), 1);
    assert_eq!(count(&c.code, SEL), 2);
    let insts: Vec<&[u32]> = c.code.chunks(4).collect();
    let fsetp = insts.iter().find(|i| i[0] & 0x1ff == FSETP).unwrap();
    let p = (fsetp[2] >> (81 - 64)) & 7;
    for s in insts.iter().filter(|i| i[0] & 0x1ff == SEL) {
        assert_eq!((s[2] >> (87 - 64)) & 7, p, "SEL on the comparison's predicate");
    }
}

/// all(lessThan(vec4(x), blue)): four comparisons, their and as three
/// PLOP3s (table 0xc0), then the select.
#[test]
fn a_vector_comparison_and_all() {
    let m = module(&[], &[], &[
        op(LABEL, &[ENTRY]),
        op(LOAD, &[FLOAT, 30, IN]),
        op(COMPOSITE_CONSTRUCT, &[V4, 31, 30, 30, 30, 30]),
        op(F_ORD_LESS_THAN, &[BV4, 32, 31, BLUE]),
        op(ALL, &[BOOL, 33, 32]),
        op(SELECT, &[V4, 34, 33, RED, BLUE]),
        op(STORE, &[OUT, 34]),
        op(RETURN, &[]),
    ], &[]);
    let c = compile_with(&m, &bind).unwrap();
    assert_eq!(count(&c.code, FSETP), 4);
    let plops: Vec<&[u32]> = c.code.chunks(4).filter(|i| i[0] & 0xfff == PLOP3).collect();
    assert_eq!(plops.len(), 3);
    for p in plops {
        let lut = ((p[2] & 7) | (((p[2] >> 8) & 0x1f) << 3)) as u8;
        assert_eq!(lut, 0xc0, "and");
    }
    assert_eq!(count(&c.code, SEL), 2);
}

/// `x < 1 && x > 0`, short-circuited as glslang writes it: a boolean
/// phi at the merge. Held in a register (a SEL of 1 or 0 on each edge),
/// turned back into a predicate (one ISETP) where the select reads it;
/// the merge has two ways in and none out, so it gets a barrier.
#[test]
fn a_short_circuit_and_is_a_boolean_phi() {
    let m = module(&[], &[], &[
        op(LABEL, &[ENTRY]),
        op(LOAD, &[FLOAT, 30, IN]),
        op(F_ORD_LESS_THAN, &[BOOL, 31, 30, ONE]),
        op(SELECTION_MERGE, &[52, 0]),
        op(BRANCH_CONDITIONAL, &[31, 51, 52]),
        op(LABEL, &[51]),
        op(F_ORD_GREATER_THAN, &[BOOL, 32, 30, ZERO]),
        op(BRANCH, &[52]),
        op(LABEL, &[52]),
        op(PHI, &[BOOL, 33, 31, ENTRY, 32, 51]),
        op(SELECT, &[V4, 34, 33, RED, BLUE]),
        op(STORE, &[OUT, 34]),
        op(RETURN, &[]),
    ], &[]);
    let c = compile_with(&m, &bind).unwrap();
    assert_eq!(count(&c.code, FSETP), 2);
    assert_eq!(count(&c.code, ISETP), 1);
    assert_eq!(count(&c.code, SEL), 2 + 2, "two edges' 1-or-0, two components selected");
    assert_eq!(ops(&c.code).iter().filter(|o| **o == BSSY).count(), 1);
}

/// A local vector written whole, then one component through an access
/// chain, then read: with nothing unknown it is a constant, and the
/// code is that of storing the constant.
#[test]
fn a_store_to_part_of_a_local() {
    const PURPLE: u32 = 40;
    let purple = op(CONSTANT_COMPOSITE, &[V4, PURPLE, ONE, ZERO, ONE, ONE]);
    let m = module(&[], &[purple.clone()], &[
        op(LABEL, &[ENTRY]),
        op(VARIABLE, &[PTR_FN_V4, 30, STORAGE_FUNCTION]),
        op(STORE, &[30, RED]),
        op(ACCESS_CHAIN, &[PTR_FN_F, 31, 30, INT_IDX2]),
        op(STORE, &[31, ONE]),
        op(LOAD, &[V4, 32, 30]),
        op(STORE, &[OUT, 32]),
        op(RETURN, &[]),
    ], &[]);
    assert_eq!(plain(&m), plain(&module(&[], &[purple], &store(PURPLE), &[])));
}

/// Code that is only register moves (and EXIT) run: R0..R3 at the end.
fn run_moves(code: &[u32]) -> [u32; 4] {
    let mut r = [0u32; 256];
    for i in code.chunks(4) {
        match i[0] & 0xfff {
            0x94d => break,
            0x202 => r[((i[0] >> 16) & 0xff) as usize] = r[(i[1] & 0xff) as usize],
            0x802 => r[((i[0] >> 16) & 0xff) as usize] = i[1],
            other => panic!("not a move: {other:#x}"),
        }
        r[255] = 0; // RZ
    }
    [r[0], r[1], r[2], r[3]]
}

/// The same with control flow in the shader (a call to a function with
/// a branch decided by a specialization constant): the parts go through
/// the variable's registers - moves of constants, not constants, since
/// a variable written in two blocks is not folded - and the outputs end
/// up the colour either way.
#[test]
fn a_store_to_part_of_a_local_under_control_flow() {
    const B: u32 = 41;
    const F: u32 = 42;
    let f = vec![
        op(FUNCTION, &[V4, F, 0, FN_V4]),
        op(LABEL, &[50]),
        op(VARIABLE, &[PTR_FN_V4, 30, STORAGE_FUNCTION]),
        op(STORE, &[30, RED]),
        op(SELECTION_MERGE, &[52, 0]),
        op(BRANCH_CONDITIONAL, &[B, 51, 52]),
        op(LABEL, &[51]),
        op(ACCESS_CHAIN, &[PTR_FN_F, 31, 30, INT_IDX2]),
        op(STORE, &[31, ONE]),
        op(BRANCH, &[52]),
        op(LABEL, &[52]),
        op(LOAD, &[V4, 32, 30]),
        op(RETURN_VALUE, &[32]),
        op(FUNCTION_END, &[]),
    ];
    let m = module(&[op(DECORATE, &[B, SPEC_ID, 0])], &[op(SPEC_CONSTANT_TRUE, &[BOOL, B])], &store_call(F, false), &[f]);
    let (one, zero) = (1f32.to_bits(), 0);
    assert_eq!(run_moves(&code(&m, &[]).0), [one, zero, one, one]);
    assert_eq!(run_moves(&code(&m, &[(0, 0)]).0), [one, zero, zero, one]);
}

/// An output stored, read back and stored again (DXVK passes its colour
/// along this way): the second store is of what the first stored.
#[test]
fn an_output_is_read_back() {
    const SUM: u32 = 40;
    let sum = op(CONSTANT_COMPOSITE, &[V4, SUM, ONE, ZERO, ONE, TWO]);
    let m = module(&[], &[sum.clone()], &[
        op(LABEL, &[ENTRY]),
        op(STORE, &[OUT, RED]),
        op(LOAD, &[V4, 30, OUT]),
        op(F_ADD, &[V4, 31, 30, BLUE]),
        op(STORE, &[OUT, 31]),
        op(RETURN, &[]),
    ], &[]);
    assert_eq!(plain(&m), plain(&module(&[], &[sum], &store(SUM), &[])));
}

/// max(int(x bits), 5) at run time: one IMNMX, signed, maximum, the
/// constant its immediate.
#[test]
fn an_integer_max_at_run_time_is_imnmx() {
    let m = module(&[], &[], &[
        op(LABEL, &[ENTRY]),
        op(LOAD, &[FLOAT, 30, IN]),
        op(BITCAST, &[INT, 31, 30]),
        op(EXT_INST, &[INT, 32, GLSL, 42, 31, FIVE]), // SMax
        op(CONVERT_S_TO_F, &[FLOAT, 33, 32]),
        op(COMPOSITE_CONSTRUCT, &[V4, 34, 33, 33, 33, 33]),
        op(STORE, &[OUT, 34]),
        op(RETURN, &[]),
    ], &[]);
    let c = compile_with(&m, &bind).unwrap();
    let mnmx: Vec<&[u32]> = c.code.chunks(4).filter(|i| i[0] & 0x1ff == IMNMX).collect();
    assert_eq!(mnmx.len(), 1);
    let i = mnmx[0];
    assert_eq!((i[0] >> 9) & 7, 4, "the constant as the immediate");
    assert_eq!(i[1], 5);
    assert_eq!((i[2] >> (73 - 64)) & 1, 1, "signed");
    assert_eq!((i[2] >> (90 - 64)) & 1, 1, "!PT: the maximum");
}

/// One thread of the code run, as far as these tests' code goes:
/// interpolation (the input at a[0x80] is `x`, w at a[0x7c] is 1), the
/// float and integer ALU ops, comparisons, SEL, PLOP3, branches (the
/// barrier ops are nothing to one thread). R0..R3 at EXIT, as floats.
/// The decoding is the encoder's field layout read back.
fn run(code: &[u32], x: f32) -> [f32; 4] {
    let f = |w: u128, lo: u32, n: u32| ((w >> lo) & ((1u128 << n) - 1)) as u32;
    let mut r = [0u32; 256];
    let mut p = [false; 8];
    let insts: Vec<u128> = code.chunks(4)
        .map(|c| c[0] as u128 | (c[1] as u128) << 32 | (c[2] as u128) << 64 | (c[3] as u128) << 96)
        .collect();
    let mut k = 0usize;
    for _ in 0..100_000 {
        let w = insts[k];
        k += 1;
        r[255] = 0;
        p[7] = true;
        let guard = p[f(w, 12, 3) as usize] != (f(w, 15, 1) == 1);
        let reg = |r: &[u32; 256], at: u32, neg: u32| {
            let v = r[f(w, at, 8) as usize];
            if f(w, neg, 1) == 1 { v ^ 0x8000_0000 } else { v }
        };
        let a = reg(&r, 24, 72);
        // The second and third sources by form: 1 both registers, 4 an
        // immediate then a register, 2 a register then an immediate.
        let (s1, s2) = match f(w, 9, 3) {
            1 => (reg(&r, 32, 63), reg(&r, 64, 75)),
            4 => (f(w, 32, 32), reg(&r, 64, 75)),
            2 => (reg(&r, 64, 75), f(w, 32, 32)),
            other => (other, other),
        };
        let fl = f32::from_bits;
        let dst = f(w, 16, 8) as usize;
        let pr = |p: &[bool; 8], at: u32, not: u32| p[f(w, at, 3) as usize] != (f(w, not, 1) == 1);
        match f(w, 0, 12) {
            0x94d => return [fl(r[0]), fl(r[1]), fl(r[2]), fl(r[3])],
            0x947 => {
                if guard {
                    let mut rel = ((w >> 34) & ((1u128 << 48) - 1)) as i64;
                    if rel >> 47 != 0 {
                        rel -= 1 << 48;
                    }
                    k = (k as i64 + rel / 4) as usize;
                }
                continue;
            }
            0x945 | 0x941 | 0x355 | 0x918 => continue,
            0x326 => {
                r[dst] = match f(w, 64, 8) * 4 { 0x7c => 1f32.to_bits(), 0x80 => x.to_bits(), a => panic!("attribute {a:#x}") };
                continue;
            }
            0x81c => {
                let lut = f(w, 64, 3) | f(w, 72, 5) << 3;
                let (x0, x1, x2) = (pr(&p, 87, 90), pr(&p, 77, 80), pr(&p, 68, 71));
                let bit = (x0 as u32) << 2 | (x1 as u32) << 1 | x2 as u32;
                p[f(w, 81, 3) as usize] = lut >> bit & 1 == 1;
                continue;
            }
            _ => {}
        }
        if !guard {
            continue;
        }
        match f(w, 0, 9) {
            0x002 => r[dst] = s1,
            0x021 => r[dst] = (fl(a) + fl(if f(w, 9, 3) == 2 { s2 } else { s1 })).to_bits(),
            0x020 => r[dst] = (fl(a) * fl(s1)).to_bits(),
            0x023 => r[dst] = (fl(a) * fl(s1) + fl(s2)).to_bits(),
            0x024 => r[dst] = a.wrapping_mul(s1).wrapping_add(s2),
            0x009 => r[dst] = if f(w, 90, 1) == 1 { fl(a).max(fl(s1)) } else { fl(a).min(fl(s1)) }.to_bits(),
            0x108 => r[dst] = match f(w, 74, 6) {
                4 => 1.0 / fl(s1), 2 => fl(s1).exp2(), 3 => fl(s1).log2(), 5 => 1.0 / fl(s1).sqrt(), 8 => fl(s1).sqrt(),
                o => panic!("mufu {o}"),
            }.to_bits(),
            0x007 => r[dst] = if pr(&p, 87, 90) { a } else { s1 },
            0x00b => {
                let (x, y) = (fl(a), fl(s1));
                let c = f(w, 76, 4);
                let unord = x.is_nan() || y.is_nan();
                let v = match c & 7 { 1 => x < y, 2 => x == y, 3 => x <= y, 4 => x > y, 5 => x != y, 6 => x >= y, o => panic!("fsetp {o}") };
                p[f(w, 81, 3) as usize] = if c & 8 != 0 { v || unord } else { v && !unord };
            }
            0x00c => {
                let s = f(w, 73, 1) == 1;
                let (x, y) = if s { (a as i32 as i64, s1 as i32 as i64) } else { (a as i64, s1 as i64) };
                p[f(w, 81, 3) as usize] = match f(w, 76, 3) { 1 => x < y, 2 => x == y, 3 => x <= y, 4 => x > y, 5 => x != y, 6 => x >= y, o => panic!("isetp {o}") };
            }
            o => panic!("not simulated: {o:#x} at {}", k - 1),
        }
    }
    panic!("ran too long");
}

/// `vec4 f(bool b) { return b ? red : blue; }` called twice, once on a
/// comparison and once on `true`, in either order. A function inlined
/// twice defines the same ids twice: the second inlining must not see
/// the first's (a stale constant made the run-time call constant; a
/// stale predicate made the constant call select).
#[test]
fn a_function_inlined_twice_does_not_see_its_first_inlining() {
    const F: u32 = 41;
    const FN_V4_B: u32 = 70;
    const TRUE: u32 = 71;
    let f = vec![
        op(FUNCTION, &[V4, F, 0, FN_V4_B]),
        op(FUNCTION_PARAMETER, &[BOOL, 42]),
        op(LABEL, &[50]),
        op(SELECT, &[V4, 43, 42, RED, BLUE]),
        op(RETURN_VALUE, &[43]),
        op(FUNCTION_END, &[]),
    ];
    for first_true in [false, true] {
        let (a, b) = if first_true { (TRUE, 61) } else { (61, TRUE) };
        let main = vec![
            op(LABEL, &[ENTRY]),
            op(LOAD, &[FLOAT, 60, IN]),
            op(F_ORD_GREATER_THAN, &[BOOL, 61, 60, HALF]),
            op(FUNCTION_CALL, &[V4, 62, F, a]),
            op(FUNCTION_CALL, &[V4, 63, F, b]),
            op(F_ADD, &[V4, 64, 62, 63]),
            op(STORE, &[OUT, 64]),
            op(RETURN, &[]),
        ];
        let m = module(&[], &[op(33, &[FN_V4_B, V4, BOOL]), op(41, &[BOOL, TRUE])], &main, &[f.clone()]);
        let c = compile_with(&m, &bind).unwrap();
        // The run-time call selects where red and blue differ (x, z).
        assert_eq!(count(&c.code, SEL), 2, "true first: {first_true}");
        assert_eq!(run(&c.code, 0.75), [2.0, 0.0, 0.0, 2.0]);
        assert_eq!(run(&c.code, 0.25), [1.0, 0.0, 1.0, 2.0]);
    }
}

/// The same with a vector of booleans: `all(b) ? red : blue`, called on
/// a comparison of four components and then on a constant vector.
#[test]
fn a_function_inlined_twice_does_not_see_its_first_vector_of_booleans() {
    const F: u32 = 41;
    const FN_V4_BV: u32 = 70;
    const TRUE: u32 = 71;
    const TRUE4: u32 = 72;
    let f = vec![
        op(FUNCTION, &[V4, F, 0, FN_V4_BV]),
        op(FUNCTION_PARAMETER, &[BV4, 42]),
        op(LABEL, &[50]),
        op(ALL, &[BOOL, 44, 42]),
        op(SELECT, &[V4, 43, 44, RED, BLUE]),
        op(RETURN_VALUE, &[43]),
        op(FUNCTION_END, &[]),
    ];
    let main = vec![
        op(LABEL, &[ENTRY]),
        op(LOAD, &[FLOAT, 60, IN]),
        op(COMPOSITE_CONSTRUCT, &[V4, 65, 60, 60, 60, 60]),
        op(F_ORD_GREATER_THAN, &[BV4, 61, 65, BLUE]),
        op(FUNCTION_CALL, &[V4, 62, F, 61]),
        op(FUNCTION_CALL, &[V4, 63, F, TRUE4]),
        op(F_ADD, &[V4, 64, 62, 63]),
        op(STORE, &[OUT, 64]),
        op(RETURN, &[]),
    ];
    let m = module(&[], &[op(33, &[FN_V4_BV, V4, BV4]), op(41, &[BOOL, TRUE]),
                          op(CONSTANT_COMPOSITE, &[BV4, TRUE4, TRUE, TRUE, TRUE, TRUE])], &main, &[f]);
    let c = compile_with(&m, &bind).unwrap();
    assert_eq!(count(&c.code, SEL), 2);
    // x > (0, 0, 1, 1) everywhere only for x > 1: red then; blue below.
    assert_eq!(run(&c.code, 1.5), [2.0, 0.0, 0.0, 2.0]);
    assert_eq!(run(&c.code, 0.5), [1.0, 0.0, 1.0, 2.0]);
}

/// `float l; for (float i = 0; i < 2; i++) { float v = i + x; if (i < 0.5) l = v; }`
/// then `l` out: the variable is written once, in the loop, from a value
/// the loop redefines every time round. Reading the value instead of
/// the variable after the loop reads the last iteration's (1 + x).
#[test]
fn a_variable_written_once_in_a_loop_keeps_what_was_written() {
    const VL: u32 = 79;
    const LOOP_MERGE: u16 = 246;
    let main = vec![
        op(LABEL, &[ENTRY]),
        op(VARIABLE, &[PTR_FN_F, VL, STORAGE_FUNCTION]),
        op(LOAD, &[FLOAT, 60, IN]),
        op(BRANCH, &[80]),
        op(LABEL, &[80]),
        op(PHI, &[FLOAT, 81, ZERO, ENTRY, 83, 85]),
        op(LOOP_MERGE, &[89, 85, 0]),
        op(F_ORD_LESS_THAN, &[BOOL, 82, 81, TWO]),
        op(BRANCH_CONDITIONAL, &[82, 84, 89]),
        op(LABEL, &[84]),
        op(F_ORD_LESS_THAN, &[BOOL, 86, 81, HALF]),
        op(F_ADD, &[FLOAT, 87, 81, 60]),
        op(SELECTION_MERGE, &[88, 0]),
        op(BRANCH_CONDITIONAL, &[86, 90, 88]),
        op(LABEL, &[90]),
        op(STORE, &[VL, 87]),
        op(BRANCH, &[88]),
        op(LABEL, &[88]),
        op(BRANCH, &[85]),
        op(LABEL, &[85]),
        op(F_ADD, &[FLOAT, 83, 81, ONE]),
        op(BRANCH, &[80]),
        op(LABEL, &[89]),
        op(LOAD, &[FLOAT, 91, VL]),
        op(COMPOSITE_CONSTRUCT, &[V4, 92, 91, 91, 91, 91]),
        op(STORE, &[OUT, 92]),
        op(RETURN, &[]),
    ];
    let c = compile_with(&module(&[], &[], &main, &[]), &bind).unwrap();
    assert_eq!(run(&c.code, 0.25), [0.25; 4]);
}

/// A vector variable written a component at a time in a loop: z on the
/// second time round, x on the first. Its first write (in program
/// order, z's) must not zero the rest each time it runs - x, written
/// the time before, survives.
#[test]
fn a_part_written_in_a_loop_does_not_clear_the_rest() {
    const VL: u32 = 79;
    const I0: u32 = 95;
    const LOOP_MERGE: u16 = 246;
    let main = vec![
        op(LABEL, &[ENTRY]),
        op(VARIABLE, &[PTR_FN_V4, VL, STORAGE_FUNCTION]),
        op(LOAD, &[FLOAT, 60, IN]),
        op(BRANCH, &[80]),
        op(LABEL, &[80]),
        op(PHI, &[FLOAT, 81, ZERO, ENTRY, 83, 85]),
        op(LOOP_MERGE, &[89, 85, 0]),
        op(F_ORD_LESS_THAN, &[BOOL, 82, 81, TWO]),
        op(BRANCH_CONDITIONAL, &[82, 84, 89]),
        op(LABEL, &[84]),
        op(F_ORD_GREATER_THAN, &[BOOL, 86, 81, HALF]),
        op(F_ADD, &[FLOAT, 87, 81, 60]),
        op(SELECTION_MERGE, &[88, 0]),
        op(BRANCH_CONDITIONAL, &[86, 90, 93]),
        op(LABEL, &[90]),
        op(ACCESS_CHAIN, &[PTR_FN_F, 96, VL, INT_IDX2]),
        op(STORE, &[96, 87]),
        op(BRANCH, &[88]),
        op(LABEL, &[93]),
        op(ACCESS_CHAIN, &[PTR_FN_F, 97, VL, I0]),
        op(STORE, &[97, 87]),
        op(BRANCH, &[88]),
        op(LABEL, &[88]),
        op(BRANCH, &[85]),
        op(LABEL, &[85]),
        op(F_ADD, &[FLOAT, 83, 81, ONE]),
        op(BRANCH, &[80]),
        op(LABEL, &[89]),
        op(LOAD, &[V4, 91, VL]),
        op(STORE, &[OUT, 91]),
        op(RETURN, &[]),
    ];
    let c = compile_with(&module(&[], &[op(CONSTANT, &[INT, I0, 0])], &main, &[]), &bind).unwrap();
    let out = run(&c.code, 0.25);
    assert_eq!((out[0], out[2]), (0.25, 1.25), "x from the first time round, z from the second");
}
