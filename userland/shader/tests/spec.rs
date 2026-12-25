//! Specialization constants: SPIR-V assembled by hand, compiled with a
//! specialization map, against the same shader written with the values
//! the map gives as plain constants (or with only the side of a branch
//! the map takes). Specialization means "these constants are known",
//! so the two must compile to the same code, byte for byte.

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
const CONSTANT_TRUE: u16 = 41;
const CONSTANT_FALSE: u16 = 42;
const CONSTANT: u16 = 43;
const CONSTANT_COMPOSITE: u16 = 44;
const CONSTANT_NULL: u16 = 46;
const SPEC_CONSTANT_TRUE: u16 = 48;
const SPEC_CONSTANT: u16 = 50;
const SPEC_CONSTANT_COMPOSITE: u16 = 51;
const SPEC_CONSTANT_OP: u16 = 52;
const LOAD: u16 = 61;
const STORE: u16 = 62;
const VARIABLE: u16 = 59;
const COMPOSITE_CONSTRUCT: u16 = 80;
const COPY_OBJECT: u16 = 83;
const BITCAST: u16 = 124;
const I_ADD: u16 = 128;
const F_ADD: u16 = 129;
const SELECT: u16 = 169;
const I_EQUAL: u16 = 170;
const I_NOT_EQUAL: u16 = 171;
const F_ORD_LESS_THAN: u16 = 184;
const F_UNORD_LESS_THAN: u16 = 185;
const LOGICAL_NOT: u16 = 168;
const PHI: u16 = 245;
const SELECTION_MERGE: u16 = 247;
const LABEL: u16 = 248;
const BRANCH: u16 = 249;
const BRANCH_CONDITIONAL: u16 = 250;
const RETURN: u16 = 253;
const DEMOTE: u16 = 5380;
const SPEC_ID: u32 = 1;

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
const SHORT: u32 = 12;
const USHORT: u32 = 13;
const IN: u32 = 14;
const PTR_IN: u32 = 15;
const RED: u32 = 16;
const BLUE: u32 = 17;
const ZERO: u32 = 18;
const ONE: u32 = 19;

/// A pixel shader: one vec4 output at location 0, one float input at
/// location 0, red and blue and 0.0 and 1.0 as constants; `decor`
/// after the interface decorations, `constants` after the types, then
/// `body` - which starts with its first label - as main.
fn frag(decor: &[Vec<u32>], constants: &[Vec<u32>], body: &[Vec<u32>]) -> Vec<u32> {
    let mut m = vec![0x0723_0203, 0x0001_0000, 0, 100, 0];
    let mut put = |i: Vec<u32>| m.extend(i);
    put(op(17, &[1])); // Capability Shader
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
    put(op(21, &[SHORT, 16, 1]));
    put(op(21, &[USHORT, 16, 0]));
    put(op(CONSTANT, &[FLOAT, ZERO, 0]));
    put(op(CONSTANT, &[FLOAT, ONE, 1f32.to_bits()]));
    put(op(CONSTANT_COMPOSITE, &[V4, RED, ONE, ZERO, ZERO, ONE]));
    put(op(CONSTANT_COMPOSITE, &[V4, BLUE, ZERO, ZERO, ONE, ONE]));
    for c in constants {
        put(c.clone());
    }
    put(op(VARIABLE, &[PTR_OUT, OUT, 3]));
    put(op(VARIABLE, &[PTR_IN, IN, 1]));
    put(op(54, &[VOID, MAIN, 0, FN])); // Function
    for b in body {
        put(b.clone());
    }
    put(op(56, &[])); // FunctionEnd
    m
}

/// Main storing `colour` and returning.
fn store(colour: u32) -> Vec<Vec<u32>> {
    vec![op(LABEL, &[ENTRY]), op(STORE, &[OUT, colour]), op(RETURN, &[])]
}

fn code(words: &[u32], spec: &[(u32, u64)]) -> (Vec<u32>, [u32; 32]) {
    let c = compile_specialized(words, &bind, spec).unwrap();
    (c.code, c.header)
}

fn plain(words: &[u32]) -> (Vec<u32>, [u32; 32]) {
    let c = compile_with(words, &bind).unwrap();
    (c.code, c.header)
}

/// A float specialization constant as a colour's red and alpha: its
/// default with no map (or a map naming another SpecId), the map's
/// value with one.
#[test]
fn a_float_spec_constant_takes_its_default_or_the_map() {
    const C: u32 = 30;
    let body = vec![
        op(LABEL, &[ENTRY]),
        op(COMPOSITE_CONSTRUCT, &[V4, 31, C, ZERO, ZERO, C]),
        op(STORE, &[OUT, 31]),
        op(RETURN, &[]),
    ];
    let spec = frag(&[op(DECORATE, &[C, SPEC_ID, 7])], &[op(SPEC_CONSTANT, &[FLOAT, C, 0.75f32.to_bits()])], &body);
    let with = |x: f32| frag(&[], &[op(CONSTANT, &[FLOAT, C, x.to_bits()])], &body);
    assert_eq!(code(&spec, &[]), plain(&with(0.75)));
    assert_eq!(code(&spec, &[(6, 0.5f32.to_bits() as u64)]), plain(&with(0.75)), "another SpecId");
    let (half, _) = code(&spec, &[(7, 0.5f32.to_bits() as u64)]);
    assert_eq!((half.clone(), plain(&with(0.5)).1), plain(&with(0.5)));
    assert!(half.contains(&0.5f32.to_bits()), "0.5 is in the code");
    assert_ne!(half, code(&spec, &[]).0);
}

/// DXVK's own shape: a 32-bit uint specialization constant read
/// through OpCopyObject, added to, bitcast to the colour's red. The
/// map's value is zero-extended from its bytes, truncated to the type.
#[test]
fn a_uint_spec_constant_through_copy_object_folds() {
    const C: u32 = 30;
    let body = vec![
        op(LABEL, &[ENTRY]),
        op(COPY_OBJECT, &[UINT, 31, C]),
        op(I_ADD, &[UINT, 32, 31, 40]),
        op(BITCAST, &[FLOAT, 33, 32]),
        op(COMPOSITE_CONSTRUCT, &[V4, 34, 33, ZERO, ZERO, ONE]),
        op(STORE, &[OUT, 34]),
        op(RETURN, &[]),
    ];
    let three = op(CONSTANT, &[UINT, 40, 3]);
    let spec = frag(&[op(DECORATE, &[C, SPEC_ID, 0])], &[op(SPEC_CONSTANT, &[UINT, C, 0]), three.clone()], &body);
    let with = |x: u32| frag(&[], &[op(CONSTANT, &[UINT, C, x]), three.clone()], &body);
    assert_eq!(code(&spec, &[]), plain(&with(0)));
    assert_eq!(code(&spec, &[(0, 0x3f00_0000 - 3)]), plain(&with(0x3f00_0000 - 3)));
    assert_eq!(code(&spec, &[(0, 0x1_3f00_0000 - 3)]), plain(&with(0x3f00_0000 - 3)), "truncated to 32 bits");
}

/// A boolean specialization constant choosing between two stores:
/// each value compiles to the shader written with only the side it
/// takes - no barrier, no predicate, the other side gone.
#[test]
fn a_bool_spec_constant_takes_one_side_of_a_branch() {
    const B: u32 = 30;
    let (t, f, m) = (41, 42, 43);
    let branch = vec![
        op(LABEL, &[ENTRY]),
        op(SELECTION_MERGE, &[m, 0]),
        op(BRANCH_CONDITIONAL, &[B, t, f]),
        op(LABEL, &[t]), op(STORE, &[OUT, RED]), op(BRANCH, &[m]),
        op(LABEL, &[f]), op(STORE, &[OUT, BLUE]), op(BRANCH, &[m]),
        op(LABEL, &[m]), op(RETURN, &[]),
    ];
    let only = |side: u32, colour: u32| frag(&[], &[], &[
        op(LABEL, &[ENTRY]), op(BRANCH, &[side]),
        op(LABEL, &[side]), op(STORE, &[OUT, colour]), op(BRANCH, &[m]),
        op(LABEL, &[m]), op(RETURN, &[]),
    ]);
    let spec = frag(&[op(DECORATE, &[B, SPEC_ID, 3])], &[op(SPEC_CONSTANT_TRUE, &[BOOL, B])], &branch);
    let red = plain(&only(t, RED));
    let blue = plain(&only(f, BLUE));
    assert_ne!(red, blue);
    assert_eq!(code(&spec, &[]), red, "default true");
    assert_eq!(code(&spec, &[(3, 0)]), blue);
    assert_eq!(code(&spec, &[(3, 1)]), red);
    assert_eq!(code(&spec, &[(3, 0x100)]), red, "any non-zero value is true");
    // Plain OpConstantTrue and OpConstantFalse decide the same way.
    assert_eq!(plain(&frag(&[], &[op(CONSTANT_TRUE, &[BOOL, B])], &branch)), red);
    assert_eq!(plain(&frag(&[], &[op(CONSTANT_FALSE, &[BOOL, B])], &branch)), blue);
}

/// A comparison of a specialization constant made in the body (DXVK's
/// OpCopyObject, then INotEqual), negated, deciding a branch whose
/// merge takes a phi: the phi's copy is the taken edge's only.
#[test]
fn a_comparison_of_spec_constants_decides_a_branch_with_a_phi() {
    const C: u32 = 30;
    let (t, f, m) = (41, 42, 43);
    let branch = vec![
        op(LABEL, &[ENTRY]),
        op(COPY_OBJECT, &[UINT, 31, C]),
        op(I_NOT_EQUAL, &[BOOL, 32, 31, 40]),
        op(LOGICAL_NOT, &[BOOL, 33, 32]),
        op(SELECTION_MERGE, &[m, 0]),
        op(BRANCH_CONDITIONAL, &[33, t, f]),
        op(LABEL, &[t]), op(BRANCH, &[m]),
        op(LABEL, &[f]), op(BRANCH, &[m]),
        op(LABEL, &[m]), op(PHI, &[V4, 50, RED, t, BLUE, f]), op(STORE, &[OUT, 50]), op(RETURN, &[]),
    ];
    let zero = op(CONSTANT, &[UINT, 40, 0]);
    let only = |side: u32, colour: u32| frag(&[], &[], &[
        op(LABEL, &[ENTRY]), op(BRANCH, &[side]),
        op(LABEL, &[side]), op(BRANCH, &[m]),
        op(LABEL, &[m]), op(PHI, &[V4, 50, colour, side]), op(STORE, &[OUT, 50]), op(RETURN, &[]),
    ]);
    let spec = frag(&[op(DECORATE, &[C, SPEC_ID, 2])], &[op(SPEC_CONSTANT, &[UINT, C, 0]), zero], &branch);
    // C == 0: not (C != 0) is true, the red side.
    assert_eq!(code(&spec, &[]), plain(&only(t, RED)));
    assert_eq!(code(&spec, &[(2, 5)]), plain(&only(f, BLUE)));
}

/// A conditional demote on a boolean specialization constant: true
/// demotes unconditionally (and the header says the shader kills),
/// false leaves no demote at all.
#[test]
fn a_bool_spec_constant_decides_a_conditional_demote() {
    const B: u32 = 30;
    let (d, m) = (41, 43);
    let spec = frag(&[op(DECORATE, &[B, SPEC_ID, 1])], &[op(SPEC_CONSTANT_TRUE, &[BOOL, B])], &[
        op(LABEL, &[ENTRY]),
        op(STORE, &[OUT, RED]),
        op(SELECTION_MERGE, &[m, 0]),
        op(BRANCH_CONDITIONAL, &[B, d, m]),
        op(LABEL, &[d]), op(DEMOTE, &[]), op(BRANCH, &[m]),
        op(LABEL, &[m]), op(RETURN, &[]),
    ]);
    // The demote where the branch was, then on to the merge.
    let demotes = plain(&frag(&[], &[], &[
        op(LABEL, &[ENTRY]), op(STORE, &[OUT, RED]), op(DEMOTE, &[]), op(BRANCH, &[m]),
        op(LABEL, &[m]), op(RETURN, &[]),
    ]));
    let keeps = plain(&frag(&[], &[], &[
        op(LABEL, &[ENTRY]), op(STORE, &[OUT, RED]), op(BRANCH, &[m]),
        op(LABEL, &[m]), op(RETURN, &[]),
    ]));
    assert_eq!(demotes.1[0] & (1 << 15), 1 << 15, "KILLS_PIXELS");
    assert_eq!(keeps.1[0] & (1 << 15), 0);
    assert_eq!(code(&spec, &[]), demotes);
    assert_eq!(code(&spec, &[(1, 0)]), keeps);
}

/// OpSpecConstantOp folded when the module is read: IAdd, IEqual and
/// Select on a specialization constant, as the colour's red bits.
#[test]
fn spec_constant_ops_fold() {
    const C: u32 = 30;
    let constants = |c: Vec<u32>| vec![
        c,
        op(CONSTANT, &[UINT, 40, 3]),
        op(CONSTANT, &[UINT, 41, 8]),
        op(CONSTANT, &[UINT, 42, 0x3f00_0000]),
        op(CONSTANT, &[UINT, 43, 0x3e80_0000]),
        op(SPEC_CONSTANT_OP, &[UINT, 44, I_ADD as u32, C, 40]),
        op(SPEC_CONSTANT_OP, &[BOOL, 45, I_EQUAL as u32, 44, 41]),
        op(SPEC_CONSTANT_OP, &[UINT, 46, SELECT as u32, 45, 42, 43]),
    ];
    let body = vec![
        op(LABEL, &[ENTRY]),
        op(BITCAST, &[FLOAT, 50, 46]),
        op(COMPOSITE_CONSTRUCT, &[V4, 51, 50, ZERO, ZERO, ONE]),
        op(STORE, &[OUT, 51]),
        op(RETURN, &[]),
    ];
    let spec = frag(&[op(DECORATE, &[C, SPEC_ID, 4])], &constants(op(SPEC_CONSTANT, &[UINT, C, 5])), &body);
    let with = |bits: u32| frag(&[], &[op(CONSTANT, &[UINT, 46, bits])], &body);
    // 5 + 3 == 8: the first.
    assert_eq!(code(&spec, &[]), plain(&with(0x3f00_0000)));
    assert_eq!(code(&spec, &[(4, 1)]), plain(&with(0x3e80_0000)));
}

/// What the folding computes, read straight out of the module: 32-bit
/// wrapping, signed and unsigned division and remainders, shifts, and
/// 16-bit results kept to 16 bits.
#[test]
fn spec_constant_op_arithmetic_is_exact() {
    let neg7 = (-7i32) as u32;
    let ops: Vec<(u16, u32, u32, u32, u32)> = vec![
        // (opcode, type, a, b, expected)
        (128, UINT, u32::MAX, 2, 1),                  // IAdd wraps
        (130, UINT, 1, 2, u32::MAX),                  // ISub
        (132, UINT, 0x1_0001, 0x1_0001, 0x2_0001),    // IMul wraps
        (134, UINT, neg7, 2, 0x7fff_fffc),            // UDiv
        (135, INT, neg7, 2, (-3i32) as u32),          // SDiv truncates
        (137, UINT, 7, 3, 1),                         // UMod
        (138, INT, neg7, 2, (-1i32) as u32),          // SRem: the dividend's sign
        (139, INT, neg7, 2, 1),                       // SMod: the divisor's sign
        (139, INT, 7, (-2i32) as u32, (-1i32) as u32),
        (194, UINT, 0x8000_0000, 31, 1),              // ShiftRightLogical
        (195, INT, 0x8000_0000, 31, u32::MAX),        // ShiftRightArithmetic
        (196, UINT, 3, 30, 0xc000_0000),              // ShiftLeftLogical
        (197, UINT, 0xf0, 0x0f, 0xff),                // BitwiseOr
        (198, UINT, 0xff, 0x0f, 0xf0),                // BitwiseXor
        (199, UINT, 0xff, 0x0f, 0x0f),                // BitwiseAnd
        (128, SHORT, 0x7fff, 1, 0x8000),              // 16-bit IAdd: wraps at 16
        (128, USHORT, 0xffff, 1, 0),
        (135, SHORT, 0xfff9, 2, 0xfffd),              // 16-bit SDiv: -7 / 2 = -3
        (195, SHORT, 0x8000, 4, 0xf800),              // 16-bit arithmetic shift
        (173, BOOL, neg7, 1, 0),                      // SGreaterThan -7 > 1
        (172, BOOL, neg7, 1, 1),                      // UGreaterThan
        (177, BOOL, 0xfff9, 1, 1),                    // 16-bit SLessThan, typed below
    ];
    let mut constants = Vec::new();
    let mut id = 100;
    let mut want = Vec::new();
    for (k, (opc, ty, a, b, expect)) in ops.iter().enumerate() {
        let operand_ty = if *ty == BOOL { if k == ops.len() - 1 { SHORT } else { INT } } else { *ty };
        constants.push(op(CONSTANT, &[operand_ty, id, *a]));
        constants.push(op(CONSTANT, &[if matches!(opc, 194..=196) { UINT } else { operand_ty }, id + 1, *b]));
        constants.push(op(SPEC_CONSTANT_OP, &[*ty, id + 2, *opc as u32, id, id + 1]));
        want.push((id + 2, *expect, *opc));
        id += 3;
    }
    // Unary: SNegate, Not, SConvert and UConvert across widths.
    constants.push(op(CONSTANT, &[SHORT, id, 0x8000]));
    constants.push(op(SPEC_CONSTANT_OP, &[INT, id + 1, 114, id])); // SConvert 16 -> 32
    constants.push(op(SPEC_CONSTANT_OP, &[UINT, id + 2, 113, id])); // UConvert 16 -> 32
    constants.push(op(CONSTANT, &[UINT, id + 3, 0x1_2345]));
    constants.push(op(SPEC_CONSTANT_OP, &[USHORT, id + 4, 113, id + 3])); // UConvert 32 -> 16
    constants.push(op(SPEC_CONSTANT_OP, &[INT, id + 5, 126, id + 3])); // SNegate
    constants.push(op(SPEC_CONSTANT_OP, &[UINT, id + 6, 200, id + 3])); // Not
    want.push((id + 1, 0xffff_8000, 114));
    want.push((id + 2, 0x8000, 113));
    want.push((id + 4, 0x2345, 113));
    want.push((id + 5, 0x1_2345u32.wrapping_neg(), 126));
    want.push((id + 6, !0x1_2345u32, 200));
    let m = shader::spirv::parse_specialized(&frag(&[], &constants, &store(RED)), &[]).unwrap();
    for (id, expect, opc) in want {
        assert_eq!(m.constants[&id], expect, "opcode {opc} (%{id})");
    }
}

/// An OpSpecConstantComposite of a specialization constant: the
/// composite carries the map's value.
#[test]
fn a_spec_constant_composite_carries_the_map() {
    const C: u32 = 30;
    let spec = frag(&[op(DECORATE, &[C, SPEC_ID, 9])], &[
        op(SPEC_CONSTANT, &[FLOAT, C, 0.25f32.to_bits()]),
        op(SPEC_CONSTANT_COMPOSITE, &[V4, 31, C, ZERO, C, ONE]),
    ], &store(31));
    let with = |x: f32| frag(&[], &[
        op(CONSTANT, &[FLOAT, C, x.to_bits()]),
        op(CONSTANT_COMPOSITE, &[V4, 31, C, ZERO, C, ONE]),
    ], &store(31));
    assert_eq!(code(&spec, &[]), plain(&with(0.25)));
    assert_eq!(code(&spec, &[(9, 0.125f32.to_bits() as u64)]), plain(&with(0.125)));
}

/// OpConstantNull of a vector: four zeros.
#[test]
fn a_null_vector_is_zeros() {
    let null = frag(&[], &[op(CONSTANT_NULL, &[V4, 31])], &store(31));
    let zeros = frag(&[], &[op(CONSTANT_COMPOSITE, &[V4, 31, ZERO, ZERO, ZERO, ZERO])], &store(31));
    assert_eq!(plain(&null), plain(&zeros));
}

/// Float comparisons of constants fold, ordered and unordered alike on
/// a NaN: a select on each picks the colour.
#[test]
fn float_comparisons_of_constants_fold_with_nan_semantics() {
    let nan = op(CONSTANT, &[FLOAT, 40, 0x7fc0_0000]);
    let pick = |cmp: u16| frag(&[], &[nan.clone()], &[
        op(LABEL, &[ENTRY]),
        op(cmp, &[BOOL, 31, 40, ONE]),
        op(SELECT, &[V4, 32, 31, RED, BLUE]),
        op(STORE, &[OUT, 32]),
        op(RETURN, &[]),
    ]);
    let (red, blue) = (plain(&frag(&[], &[], &store(RED))), plain(&frag(&[], &[], &store(BLUE))));
    assert_eq!(plain(&pick(F_ORD_LESS_THAN)), blue, "NaN < 1 ordered: false");
    assert_eq!(plain(&pick(F_UNORD_LESS_THAN)), red, "NaN < 1 unordered: true");
}

/// What is not folded is refused by name.
#[test]
fn an_unfolded_spec_constant_op_is_refused() {
    let m = frag(&[], &[op(SPEC_CONSTANT_OP, &[FLOAT, 31, F_ADD as u32, ONE, ONE])], &store(RED));
    let e = compile_with(&m, &bind).err().expect("refused");
    assert!(e.contains("OpSpecConstantOp of opcode 129 is not folded yet"), "{e}");
}

/// A select between booleans on a real comparison (of an input) is not
/// compiled yet - it would need a predicate select - and says so
/// rather than picking a side. (A select of values on one is SEL:
/// tests/calls.rs.)
#[test]
fn a_select_of_booleans_on_a_comparison_is_refused() {
    let m = frag(&[], &[op(CONSTANT_TRUE, &[BOOL, 40]), op(CONSTANT_FALSE, &[BOOL, 41])], &[
        op(LABEL, &[ENTRY]),
        op(LOAD, &[FLOAT, 30, IN]),
        op(F_ORD_LESS_THAN, &[BOOL, 31, 30, ONE]),
        op(SELECT, &[BOOL, 32, 31, 40, 41]),
        op(SELECT, &[V4, 33, 32, RED, BLUE]),
        op(STORE, &[OUT, 33]),
        op(RETURN, &[]),
    ]);
    let e = compile_with(&m, &bind).err().expect("refused");
    assert!(e.contains("select between booleans"), "{e}");
}
