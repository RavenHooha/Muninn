//! Reading SPIR-V: the words into the facts the compiler needs.
//!
//! A module is a header and then instructions, each led by a word with
//! its length in the top half and its opcode in the bottom. This reads
//! what a graphics shader is made of - types, constants, decorations,
//! the interface variables, one function's straight-line body - and
//! refuses what it does not know yet, by name, rather than guessing.
//! Opcode and enumerant numbers are the SPIR-V specification's.

use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

pub type Id = u32;

#[derive(Clone, Debug, PartialEq)]
pub enum Type {
    Void,
    Bool,
    Int { width: u32, signed: bool },
    Float { width: u32 },
    Vector { component: Id, count: u32 },
    /// Columns of a vector type.
    Matrix { column: Id, count: u32 },
    Array { element: Id, length: Id },
    RuntimeArray { element: Id },
    Struct { members: Vec<Id> },
    Pointer { storage: u32, pointee: Id },
    Function,
    /// An image: its dimensionality (SPIR-V's Dim: 0 1D, 1 2D, 2 3D,
    /// 3 cube), and whether it is arrayed, multisampled or a depth image.
    /// An image type: Dim (0 1D, 1 2D, 2 3D, 3 Cube, 5 Buffer), depth,
    /// arrayed, multisampled, Sampled (1 with a sampler, 2 storage), the
    /// image format (0 Unknown) and the sampled component type.
    Image { dim: u32, depth: bool, arrayed: bool, ms: bool, sampled: u32, format: u32, component: Id },
    Sampler,
    SampledImage { image: Id },
}

/// Where an interface variable or struct member is, by decoration.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Decor {
    pub location: Option<u32>,
    pub component: Option<u32>,
    /// A pixel shader output's Index: 1 is the second colour of
    /// location 0, the source of a dual-source blend's SRC1 factors.
    pub index: Option<u32>,
    pub builtin: Option<u32>,
    pub flat: bool,
    pub no_perspective: bool,
    /// A pixel shader input interpolated at the centroid of what the
    /// primitive covers of the pixel, or at each sample (which also
    /// makes the shader run for each sample).
    pub centroid: bool,
    pub sample: bool,
    pub set: Option<u32>,
    pub binding: Option<u32>,
    /// Buffer layout: a member's byte offset, a matrix member's column
    /// (or row) stride and order, an array type's element stride, and
    /// whether a struct is a uniform block.
    pub offset: Option<u32>,
    pub matrix_stride: Option<u32>,
    pub row_major: bool,
    pub array_stride: Option<u32>,
    pub block: bool,
    /// The older spelling of a storage buffer: a Uniform-class struct
    /// decorated BufferBlock.
    pub buffer_block: bool,
    /// A specialization constant's SpecId: the constantID a pipeline's
    /// VkSpecializationInfo names it by.
    pub spec_id: Option<u32>,
}

/// One instruction of the function body, kept as words.
#[derive(Clone, Debug)]
pub struct Inst {
    pub opcode: u16,
    pub words: Vec<u32>,
}

pub struct Module {
    pub model: u32,
    pub entry: Id,
    pub types: BTreeMap<Id, Type>,
    /// Scalar constants by their bits, and composites by their parts.
    pub constants: BTreeMap<Id, u32>,
    pub composites: BTreeMap<Id, Vec<Id>>,
    pub constant_type: BTreeMap<Id, Id>,
    /// Interface and other module-scope variables: (pointer type, storage).
    pub variables: BTreeMap<Id, (Id, u32)>,
    pub decor: BTreeMap<Id, Decor>,
    pub member_decor: BTreeMap<(Id, u32), Decor>,
    pub body: Vec<Inst>,
    /// Every function's instructions (OpFunctionParameter, labels and
    /// all), by function id; `body` is the entry point's.
    pub functions: BTreeMap<Id, Vec<Inst>>,
    /// The shader asked for exact float semantics: no folding of
    /// multiplications by zero or additions of it.
    pub exact: bool,
    /// A compute shader's workgroup size: LocalSize, LocalSizeId, or a
    /// constant decorated BuiltIn WorkgroupSize, which overrides both.
    pub local_size: [u32; 3],
    /// A geometry shader's execution modes.
    pub geometry: Geometry,
}

/// What a geometry shader's execution modes say: how many vertices an
/// input primitive has (InputPoints 1, InputLines 2, Triangles 3,
/// InputLinesAdjacency 4, InputTrianglesAdjacency 6; 0 if none was
/// given), the output strip (OutputPoints, OutputLineStrip,
/// OutputTriangleStrip: 27, 28, 29; 0 if none), OutputVertices, and
/// Invocations (1 if not given).
#[derive(Clone, Copy, Debug, Default)]
pub struct Geometry {
    pub input_vertices: u32,
    pub output: u32,
    pub max_vertices: u32,
    pub invocations: u32,
}

pub mod op {
    pub const NAME: u16 = 5;
    pub const MEMBER_NAME: u16 = 6;
    pub const SOURCE: u16 = 3;
    pub const SOURCE_EXTENSION: u16 = 4;
    pub const STRING: u16 = 7;
    pub const LINE: u16 = 8;
    pub const EXT_INST_IMPORT: u16 = 11;
    pub const MEMORY_MODEL: u16 = 14;
    pub const ENTRY_POINT: u16 = 15;
    pub const EXECUTION_MODE: u16 = 16;
    pub const EXECUTION_MODE_ID: u16 = 331;
    pub const CAPABILITY: u16 = 17;
    pub const TYPE_VOID: u16 = 19;
    pub const TYPE_BOOL: u16 = 20;
    pub const TYPE_INT: u16 = 21;
    pub const TYPE_FLOAT: u16 = 22;
    pub const TYPE_VECTOR: u16 = 23;
    pub const TYPE_IMAGE: u16 = 25;
    pub const TYPE_SAMPLER: u16 = 26;
    pub const TYPE_SAMPLED_IMAGE: u16 = 27;
    pub const TYPE_MATRIX: u16 = 24;
    pub const TYPE_ARRAY: u16 = 28;
    pub const TYPE_RUNTIME_ARRAY: u16 = 29;
    pub const TYPE_STRUCT: u16 = 30;
    pub const TYPE_POINTER: u16 = 32;
    pub const TYPE_FUNCTION: u16 = 33;
    pub const CONSTANT_TRUE: u16 = 41;
    pub const CONSTANT_FALSE: u16 = 42;
    pub const CONSTANT: u16 = 43;
    pub const CONSTANT_COMPOSITE: u16 = 44;
    pub const CONSTANT_NULL: u16 = 46;
    pub const SPEC_CONSTANT_TRUE: u16 = 48;
    pub const SPEC_CONSTANT_FALSE: u16 = 49;
    pub const SPEC_CONSTANT: u16 = 50;
    pub const SPEC_CONSTANT_COMPOSITE: u16 = 51;
    pub const SPEC_CONSTANT_OP: u16 = 52;
    pub const COMPOSITE_INSERT: u16 = 82;
    pub const S_NEGATE: u16 = 126;
    pub const I_MUL: u16 = 132;
    pub const U_DIV: u16 = 134;
    pub const S_DIV: u16 = 135;
    pub const U_MOD: u16 = 137;
    pub const S_REM: u16 = 138;
    pub const S_MOD: u16 = 139;
    pub const LOGICAL_EQUAL: u16 = 164;
    pub const LOGICAL_NOT_EQUAL: u16 = 165;
    pub const LOGICAL_OR: u16 = 166;
    pub const LOGICAL_AND: u16 = 167;
    pub const LOGICAL_NOT: u16 = 168;
    /// The comparisons: IEqual (170) to SLessThanEqual (179), then
    /// FOrdEqual (180) to FUnordGreaterThanEqual (191), ordered and
    /// unordered alternating.
    pub const I_EQUAL: u16 = 170;
    pub const S_LESS_THAN_EQUAL: u16 = 179;
    pub const F_ORD_EQUAL: u16 = 180;
    pub const F_UNORD_GREATER_THAN_EQUAL: u16 = 191;
    pub const SHIFT_RIGHT_LOGICAL: u16 = 194;
    pub const SHIFT_RIGHT_ARITHMETIC: u16 = 195;
    pub const SHIFT_LEFT_LOGICAL: u16 = 196;
    pub const BITWISE_OR: u16 = 197;
    pub const BITWISE_XOR: u16 = 198;
    pub const BITWISE_AND: u16 = 199;
    pub const NOT: u16 = 200;
    pub const FUNCTION: u16 = 54;
    pub const FUNCTION_END: u16 = 56;
    pub const VARIABLE: u16 = 59;
    pub const EXT_INST: u16 = 12;
    pub const FUNCTION_PARAMETER: u16 = 55;
    pub const FUNCTION_CALL: u16 = 57;
    pub const COPY_OBJECT: u16 = 83;
    pub const I_ADD: u16 = 128;
    pub const I_SUB: u16 = 130;
    pub const SELECT: u16 = 169;
    pub const PHI: u16 = 245;
    pub const LOOP_MERGE: u16 = 246;
    pub const SELECTION_MERGE: u16 = 247;
    pub const BRANCH: u16 = 249;
    pub const BRANCH_CONDITIONAL: u16 = 250;
    pub const RETURN_VALUE: u16 = 254;
    pub const SWITCH: u16 = 251;
    pub const UNREACHABLE: u16 = 255;
    pub const ANY: u16 = 154;
    pub const ALL: u16 = 155;
    pub const DEMOTE: u16 = 5380;
    pub const LOAD: u16 = 61;
    pub const STORE: u16 = 62;
    pub const ACCESS_CHAIN: u16 = 65;
    pub const IN_BOUNDS_ACCESS_CHAIN: u16 = 66;
    pub const U_CONVERT: u16 = 113;
    pub const S_CONVERT: u16 = 114;
    pub const BITCAST: u16 = 124;
    pub const DECORATE: u16 = 71;
    pub const MEMBER_DECORATE: u16 = 72;
    pub const VECTOR_SHUFFLE: u16 = 79;
    pub const COMPOSITE_CONSTRUCT: u16 = 80;
    pub const COMPOSITE_EXTRACT: u16 = 81;
    pub const SAMPLED_IMAGE: u16 = 86;
    pub const IMAGE_SAMPLE_IMPLICIT_LOD: u16 = 87;
    pub const IMAGE_FETCH: u16 = 95;
    pub const F_NEGATE: u16 = 127;
    pub const F_ADD: u16 = 129;
    pub const F_SUB: u16 = 131;
    pub const F_MUL: u16 = 133;
    pub const VECTOR_TIMES_SCALAR: u16 = 142;
    pub const MATRIX_TIMES_SCALAR: u16 = 143;
    pub const VECTOR_TIMES_MATRIX: u16 = 144;
    pub const MATRIX_TIMES_VECTOR: u16 = 145;
    pub const MATRIX_TIMES_MATRIX: u16 = 146;
    pub const DOT: u16 = 148;
    pub const LABEL: u16 = 248;
    pub const RETURN: u16 = 253;
    pub const NO_LINE: u16 = 317;
    pub const MODULE_PROCESSED: u16 = 330;
}

pub const MODEL_VERTEX: u32 = 0;
pub const MODEL_GEOMETRY: u32 = 3;
pub const MODE_OUTPUT_POINTS: u32 = 27;
pub const MODE_OUTPUT_LINE_STRIP: u32 = 28;
pub const MODE_OUTPUT_TRIANGLE_STRIP: u32 = 29;
pub const MODEL_FRAGMENT: u32 = 4;
pub const MODEL_GL_COMPUTE: u32 = 5;
pub const STORAGE_WORKGROUP: u32 = 4;
pub const STORAGE_STORAGE_BUFFER: u32 = 12;
pub const STORAGE_UNIFORM_CONSTANT: u32 = 0;
pub const STORAGE_INPUT: u32 = 1;
pub const STORAGE_UNIFORM: u32 = 2;
pub const STORAGE_PUSH_CONSTANT: u32 = 9;
pub const STORAGE_OUTPUT: u32 = 3;
pub const STORAGE_FUNCTION: u32 = 7;
pub const BUILTIN_POSITION: u32 = 0;
pub const BUILTIN_POINT_SIZE: u32 = 1;

const DECORATION_SPEC_ID: u32 = 1;
const DECORATION_BUILTIN: u32 = 11;
const DECORATION_LOCATION: u32 = 30;
const DECORATION_COMPONENT: u32 = 31;
const DECORATION_INDEX: u32 = 32;
const DECORATION_FLAT: u32 = 14;
const DECORATION_NO_PERSPECTIVE: u32 = 13;
const DECORATION_CENTROID: u32 = 16;
const DECORATION_SAMPLE: u32 = 17;
const DECORATION_BLOCK: u32 = 2;
const DECORATION_BUFFER_BLOCK: u32 = 3;
const MODE_LOCAL_SIZE: u32 = 17;
const MODE_LOCAL_SIZE_ID: u32 = 38;
const MODE_SUBGROUPS_PER_WORKGROUP_ID: u32 = 37;
const MODE_LOCAL_SIZE_HINT_ID: u32 = 39;
/// SPV_KHR_float_controls2: the fast-math flags a type's operations get
/// when they carry none of their own - `(target type, flags constant)`.
const MODE_FP_FAST_MATH_DEFAULT: u32 = 6028;
/// The three relaxations "exact" here means not taking: NotNaN, NotInf,
/// NSZ (FPFastMathMode bits 0, 1, 2).
const FAST_MATH_RELAXED: u32 = 0x7;
const BUILTIN_WORKGROUP_SIZE: u32 = 25;
const DECORATION_ROW_MAJOR: u32 = 4;
const DECORATION_ARRAY_STRIDE: u32 = 6;
const DECORATION_MATRIX_STRIDE: u32 = 7;
const DECORATION_OFFSET: u32 = 35;
/// SignedZeroInfNanPreserve: the shader asks that x * 0 stay x * 0.
const MODE_SIGNED_ZERO_INF_NAN_PRESERVE: u32 = 4461;
const DECORATION_BINDING: u32 = 33;
const DECORATION_DESCRIPTOR_SET: u32 = 34;

fn apply(d: &mut Decor, kind: u32, value: Option<u32>) {
    match kind {
        DECORATION_LOCATION => d.location = value,
        DECORATION_COMPONENT => d.component = value,
        DECORATION_INDEX => d.index = value,
        DECORATION_BUILTIN => d.builtin = value,
        DECORATION_FLAT => d.flat = true,
        DECORATION_NO_PERSPECTIVE => d.no_perspective = true,
        DECORATION_CENTROID => d.centroid = true,
        DECORATION_SAMPLE => d.sample = true,
        DECORATION_BINDING => d.binding = value,
        DECORATION_DESCRIPTOR_SET => d.set = value,
        DECORATION_BLOCK => d.block = true,
        DECORATION_BUFFER_BLOCK => d.buffer_block = true,
        DECORATION_ROW_MAJOR => d.row_major = true,
        DECORATION_ARRAY_STRIDE => d.array_stride = value,
        DECORATION_MATRIX_STRIDE => d.matrix_stride = value,
        DECORATION_OFFSET => d.offset = value,
        DECORATION_SPEC_ID => d.spec_id = value,
        _ => {}
    }
}

/// The words of a module, read. An error names what was not understood.
/// Specialization constants keep their defaults.
pub fn parse(words: &[u32]) -> Result<Module, String> {
    parse_specialized(words, &[])
}

/// The words of a module, read with a pipeline's specialization map
/// applied: `spec` is (SpecId, value), the value the map entry's bytes
/// read little-endian and zero-extended. Specialization says "these
/// constants are now known", so every specialization constant becomes
/// an ordinary constant - the map's value if it names the SpecId, the
/// module's default if not - and OpSpecConstantOp is folded here, once,
/// into the constant it computes.
pub fn parse_specialized(words: &[u32], spec: &[(u32, u64)]) -> Result<Module, String> {
    if words.len() < 5 || words[0] != 0x0723_0203 {
        return Err("not SPIR-V (no magic number)".into());
    }
    let mut m = Module {
        model: u32::MAX,
        entry: 0,
        types: BTreeMap::new(),
        constants: BTreeMap::new(),
        composites: BTreeMap::new(),
        constant_type: BTreeMap::new(),
        variables: BTreeMap::new(),
        decor: BTreeMap::new(),
        member_decor: BTreeMap::new(),
        body: Vec::new(),
        functions: BTreeMap::new(),
        exact: false,
        local_size: [1, 1, 1],
        geometry: Geometry { invocations: 1, ..Geometry::default() },
    };
    let mut local_size_id: Option<[Id; 3]> = None;
    let mut fast_math_defaults: Vec<Id> = Vec::new();
    // Constants the reader makes itself (the zero parts of a null
    // composite, the parts of a folded vector) take ids past the
    // module's bound, where no id of its own can be.
    let mut fresh: Id = words[3];
    let mut at = 5;
    let mut current: Option<Id> = None;
    while at < words.len() {
        let head = words[at];
        let (count, opcode) = ((head >> 16) as usize, (head & 0xffff) as u16);
        if count == 0 || at + count > words.len() {
            return Err(format!("a malformed instruction at word {at}"));
        }
        let w = &words[at..at + count];
        at += count;
        if let Some(f) = current {
            match opcode {
                op::FUNCTION_END => current = None,
                op::LINE | op::NO_LINE => {}
                _ => m.functions.entry(f).or_default().push(Inst { opcode, words: w.to_vec() }),
            }
            continue;
        }
        match opcode {
            op::ENTRY_POINT => {
                if m.entry != 0 {
                    return Err("more than one entry point".into());
                }
                m.model = w[1];
                m.entry = w[2];
            }
            op::TYPE_VOID => { m.types.insert(w[1], Type::Void); }
            op::TYPE_BOOL => { m.types.insert(w[1], Type::Bool); }
            op::TYPE_INT => { m.types.insert(w[1], Type::Int { width: w[2], signed: w[3] != 0 }); }
            op::TYPE_FLOAT => { m.types.insert(w[1], Type::Float { width: w[2] }); }
            op::TYPE_VECTOR => { m.types.insert(w[1], Type::Vector { component: w[2], count: w[3] }); }
            op::TYPE_MATRIX => { m.types.insert(w[1], Type::Matrix { column: w[2], count: w[3] }); }
            op::EXECUTION_MODE => {
                if w.get(2) == Some(&MODE_SIGNED_ZERO_INF_NAN_PRESERVE) {
                    m.exact = true;
                }
                if w.len() >= 6 && w[2] == MODE_LOCAL_SIZE {
                    m.local_size = [w[3], w[4], w[5]];
                }
                if w.len() >= 6 && w[2] == MODE_LOCAL_SIZE_ID {
                    local_size_id = Some([w[3], w[4], w[5]]);
                }
                // A geometry shader's: Invocations (0), the input
                // primitive (19-23), OutputVertices (26), the output
                // strip (27-29).
                let g = &mut m.geometry;
                match (w.get(2).copied(), w.get(3).copied()) {
                    (Some(0), Some(n)) => g.invocations = n,
                    (Some(19), _) => g.input_vertices = 1,
                    (Some(20), _) => g.input_vertices = 2,
                    (Some(21), _) => g.input_vertices = 4,
                    (Some(22), _) => g.input_vertices = 3,
                    (Some(23), _) => g.input_vertices = 6,
                    (Some(26), Some(n)) => g.max_vertices = n,
                    (Some(k @ 27..=29), _) => g.output = k,
                    _ => {}
                }
            }
            // The same, with operands that are ids. The workgroup size
            // by id is the one LocalSizeId above already takes; a
            // fast-math default is settled once its constant is known;
            // the hints change nothing compiled here. Any other mode is
            // refused by name rather than passed over, since a mode can
            // change what the code means.
            op::EXECUTION_MODE_ID => match w.get(2).copied() {
                Some(MODE_LOCAL_SIZE_ID) if w.len() >= 6 => local_size_id = Some([w[3], w[4], w[5]]),
                Some(MODE_FP_FAST_MATH_DEFAULT) if w.len() >= 5 => fast_math_defaults.push(w[4]),
                Some(MODE_LOCAL_SIZE_HINT_ID) | Some(MODE_SUBGROUPS_PER_WORKGROUP_ID) => {}
                other => return Err(format!("execution mode {:?} by id is not read yet", other)),
            },
            op::TYPE_ARRAY => { m.types.insert(w[1], Type::Array { element: w[2], length: w[3] }); }
            op::TYPE_RUNTIME_ARRAY => { m.types.insert(w[1], Type::RuntimeArray { element: w[2] }); }
            op::TYPE_STRUCT => { m.types.insert(w[1], Type::Struct { members: w[2..].to_vec() }); }
            op::TYPE_POINTER => { m.types.insert(w[1], Type::Pointer { storage: w[2], pointee: w[3] }); }
            op::TYPE_FUNCTION => { m.types.insert(w[1], Type::Function); }
            op::TYPE_IMAGE => {
                m.types.insert(w[1], Type::Image {
                    dim: w[3], depth: w[4] == 1, arrayed: w[5] != 0, ms: w[6] != 0,
                    sampled: w.get(7).copied().unwrap_or(0), format: w.get(8).copied().unwrap_or(0), component: w[2],
                });
            }
            op::TYPE_SAMPLER => { m.types.insert(w[1], Type::Sampler); }
            op::TYPE_SAMPLED_IMAGE => { m.types.insert(w[1], Type::SampledImage { image: w[2] }); }
            op::CONSTANT => {
                if count != 4 {
                    return Err("a constant wider than 32 bits".into());
                }
                m.constants.insert(w[2], w[3]);
                m.constant_type.insert(w[2], w[1]);
            }
            op::CONSTANT_COMPOSITE | op::SPEC_CONSTANT_COMPOSITE => {
                m.composites.insert(w[2], w[3..].to_vec());
                m.constant_type.insert(w[2], w[1]);
            }
            // Booleans are constants like any other, 1 or 0, their type
            // the Bool type.
            op::CONSTANT_TRUE | op::CONSTANT_FALSE | op::SPEC_CONSTANT_TRUE | op::SPEC_CONSTANT_FALSE => {
                let default = matches!(opcode, op::CONSTANT_TRUE | op::SPEC_CONSTANT_TRUE);
                let special = matches!(opcode, op::SPEC_CONSTANT_TRUE | op::SPEC_CONSTANT_FALSE);
                let value = match spec_value(&m, spec, w[2]) {
                    Some(v) if special => v != 0,
                    _ => default,
                };
                m.constants.insert(w[2], value as u32);
                m.constant_type.insert(w[2], w[1]);
            }
            op::SPEC_CONSTANT => {
                if count != 4 {
                    return Err("a specialization constant wider than 32 bits".into());
                }
                let bits = match (spec_value(&m, spec, w[2]), m.scalar(w[1])) {
                    (Some(v), Some(s)) => v as u32 & mask(s.width()),
                    (Some(_), None) => return Err("a specialization constant that is not a scalar".into()),
                    (None, _) => w[3],
                };
                m.constants.insert(w[2], bits);
                m.constant_type.insert(w[2], w[1]);
            }
            op::CONSTANT_NULL => {
                let n = m.flat_size(w[1]).ok_or("an OpConstantNull of a type not carried yet")?;
                define(&mut m, &mut fresh, w[2], w[1], &vec![0; n])?;
            }
            op::SPEC_CONSTANT_OP => {
                let opcode = w[3] as u16;
                let bits = match m.fold(opcode, w[1], &w[4..], &|id| m.flat(id)) {
                    Fold::Done(bits) => bits,
                    Fold::NotConstant => {
                        return Err(format!("OpSpecConstantOp of opcode {opcode} on an operand that is not a constant"));
                    }
                    Fold::Unsupported => return Err(format!("OpSpecConstantOp of opcode {opcode} is not folded yet")),
                };
                define(&mut m, &mut fresh, w[2], w[1], &bits)?;
            }
            op::VARIABLE => {
                m.variables.insert(w[2], (w[1], w[3]));
            }
            op::DECORATE => {
                let d = m.decor.entry(w[1]).or_default();
                apply(d, w[2], w.get(3).copied());
            }
            op::MEMBER_DECORATE => {
                let d = m.member_decor.entry((w[1], w[2])).or_default();
                apply(d, w[3], w.get(4).copied());
            }
            op::FUNCTION => {
                current = Some(w[2]);
                m.functions.insert(w[2], Vec::new());
            }
            op::NAME | op::MEMBER_NAME | op::SOURCE | op::SOURCE_EXTENSION | op::STRING
            | op::LINE | op::NO_LINE | op::EXT_INST_IMPORT | op::MEMORY_MODEL
            | op::CAPABILITY | op::MODULE_PROCESSED => {}
            // OpExtension: what DXVK declares (subgroup uniform control flow
            // and the like) are hints or are refused where they are used.
            10 => {}
            other => return Err(format!("module-level opcode {other} is not read yet")),
        }
    }
    if m.entry == 0 {
        return Err("no entry point".into());
    }
    m.body = m.functions.get(&m.entry).cloned().ok_or("no body for the entry point")?;
    // The workgroup size by id is known once every constant is (and
    // specialized); a WorkgroupSize constant wins over either mode.
    // A fast-math default that does not allow all three of NotNaN,
    // NotInf and NSZ asks for what SignedZeroInfNanPreserve does: the
    // compiler is to keep signed zeros, infinities and NaNs. Unknown
    // (not a constant) is taken the careful way.
    for id in &fast_math_defaults {
        if m.constants.get(id).map_or(true, |f| f & FAST_MATH_RELAXED != FAST_MATH_RELAXED) {
            m.exact = true;
        }
    }
    if let Some(ids) = local_size_id {
        for (k, id) in ids.iter().enumerate() {
            m.local_size[k] = *m.constants.get(id).ok_or("a LocalSizeId that is not a constant")?;
        }
    }
    let size_constant = m.composites.keys().copied()
        .find(|id| m.decor.get(id).and_then(|d| d.builtin) == Some(BUILTIN_WORKGROUP_SIZE));
    if let Some(id) = size_constant {
        let parts = m.composites[&id].clone();
        for (k, p) in parts.iter().take(3).enumerate() {
            m.local_size[k] = *m.constants.get(p).ok_or("a WorkgroupSize that is not constant")?;
        }
    }
    Ok(m)
}

/// The value the specialization map gives a constant, if it has a
/// SpecId the map names (the first entry for it).
fn spec_value(m: &Module, spec: &[(u32, u64)], id: Id) -> Option<u64> {
    let s = m.decor.get(&id)?.spec_id?;
    spec.iter().find(|e| e.0 == s).map(|e| e.1)
}

/// The low `width` bits.
fn mask(width: u32) -> u32 {
    if width >= 32 { u32::MAX } else { (1 << width) - 1 }
}

/// Constant `id` of type `ty` made from its flattened scalar bits: a
/// scalar into `constants`, anything else a composite whose parts are
/// made the same way under fresh ids.
fn define(m: &mut Module, fresh: &mut Id, id: Id, ty: Id, bits: &[u32]) -> Result<(), String> {
    m.constant_type.insert(id, ty);
    if m.scalar_kind(ty).is_some() {
        m.constants.insert(id, *bits.first().ok_or("a constant with no value")?);
        return Ok(());
    }
    let elements = m.elements(ty).ok_or("a constant of a type not carried yet")?;
    let mut parts = Vec::new();
    let mut at = 0;
    for e in elements {
        let n = m.flat_size(e).ok_or("a constant of a type not carried yet")?;
        *fresh += 1;
        let part = *fresh;
        define(m, fresh, part, e, bits.get(at..at + n).ok_or("a constant with too few parts")?)?;
        parts.push(part);
        at += n;
    }
    m.composites.insert(id, parts);
    Ok(())
}

/// A scalar type, for folding: booleans, integers of a width and
/// signedness, floats of a width.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Scalar {
    Bool,
    Int { width: u32, signed: bool },
    Float { width: u32 },
}

impl Scalar {
    fn width(self) -> u32 {
        match self {
            Scalar::Bool => 1,
            Scalar::Int { width, .. } | Scalar::Float { width } => width,
        }
    }
}

/// What folding an operation on constants came to: its result's
/// flattened scalar bits, or that an operand is not a constant, or that
/// the operation is not one folded.
#[derive(Debug, PartialEq)]
pub enum Fold {
    Done(Vec<u32>),
    NotConstant,
    Unsupported,
}

/// A half's bits as the f32 it is, exactly: the exponent rebiased, the
/// mantissa moved up; a subnormal scaled (exact in f32), infinities and
/// NaNs kept.
fn half(h: u32) -> f32 {
    let (s, e, m) = ((h >> 15) & 1, (h >> 10) & 0x1f, h & 0x3ff);
    let sign = s << 31;
    match e {
        0 => {
            let v = m as f32 * (1.0 / 16_777_216.0);
            if s != 0 { -v } else { v }
        }
        31 => f32::from_bits(sign | 0xff << 23 | m << 13),
        _ => f32::from_bits(sign | (e + 112) << 23 | m << 13),
    }
}

/// One component of an operation on constants: `a` (and `b`) as their
/// scalar types and bits, into the result type's bits. Integers are
/// computed at their width - inputs masked (and sign-extended where the
/// operation is signed), the result masked to the result's width, so a
/// 16-bit result is zero-extended like a 16-bit register. Where SPIR-V
/// leaves the answer undefined (division by zero, a shift by the width
/// or more) it is fixed: all ones for a quotient, the dividend for a
/// remainder, the bits shifted out for a shift.
fn scalar_op(opcode: u16, r: Scalar, a: (Scalar, u32), b: Option<(Scalar, u32)>) -> Option<u32> {
    let zx = |(s, x): (Scalar, u32)| (x & mask(s.width())) as u64;
    let sx = |(s, x): (Scalar, u32)| {
        let w = s.width().min(32);
        (((x as u64) << (64 - w)) as i64) >> (64 - w)
    };
    let fl = |(s, x): (Scalar, u32)| match s {
        Scalar::Float { width: 32 } => Some(f32::from_bits(x)),
        Scalar::Float { width: 16 } => Some(half(x & 0xffff)),
        _ => None,
    };
    let int = |s: Scalar| matches!(s, Scalar::Int { width, .. } if width <= 32);
    let truth = |(_, x): (Scalar, u32)| x != 0;
    match opcode {
        op::I_EQUAL..=op::S_LESS_THAN_EQUAL => {
            let b = b?;
            if r != Scalar::Bool || !int(a.0) || !int(b.0) {
                return None;
            }
            let (p, q) = (zx(a), zx(b));
            let (i, j) = (sx(a), sx(b));
            Some(match opcode {
                170 => p == q, 171 => p != q,
                172 => p > q, 173 => i > j,
                174 => p >= q, 175 => i >= j,
                176 => p < q, 177 => i < j,
                178 => p <= q, _ => i <= j,
            } as u32)
        }
        op::F_ORD_EQUAL..=op::F_UNORD_GREATER_THAN_EQUAL => {
            let (p, q) = (fl(a)?, fl(b?)?);
            if r != Scalar::Bool {
                return None;
            }
            let nan = p.is_nan() || q.is_nan();
            let holds = match (opcode - op::F_ORD_EQUAL) / 2 {
                0 => p == q, 1 => p != q, 2 => p < q, 3 => p > q, 4 => p <= q, _ => p >= q,
            };
            // Ordered (even): false on a NaN; unordered (odd): true.
            Some(if (opcode - op::F_ORD_EQUAL) % 2 == 0 { !nan && holds } else { nan || holds } as u32)
        }
        op::LOGICAL_EQUAL..=op::LOGICAL_NOT => {
            if r != Scalar::Bool {
                return None;
            }
            let p = truth(a);
            Some(match opcode {
                op::LOGICAL_NOT => !p,
                _ => {
                    let q = truth(b?);
                    match opcode {
                        op::LOGICAL_EQUAL => p == q,
                        op::LOGICAL_NOT_EQUAL => p != q,
                        op::LOGICAL_OR => p || q,
                        _ => p && q,
                    }
                }
            } as u32)
        }
        _ => {
            if !int(r) || !int(a.0) || b.is_some_and(|b| !int(b.0)) {
                return None;
            }
            let w = r.width();
            let m = mask(w) as u64;
            let v: u64 = match opcode {
                op::S_NEGATE => zx(a).wrapping_neg(),
                op::NOT => !zx(a),
                op::U_CONVERT => zx(a),
                op::S_CONVERT => sx(a) as u64,
                _ => {
                    let b = b?;
                    let (p, q) = (zx(a), zx(b));
                    let (i, j) = (sx(a), sx(b));
                    match opcode {
                        op::I_ADD => p.wrapping_add(q),
                        op::I_SUB => p.wrapping_sub(q),
                        op::I_MUL => p.wrapping_mul(q),
                        op::U_DIV => if q == 0 { m } else { p / q },
                        op::S_DIV => if j == 0 { m } else { i.wrapping_div(j) as u64 },
                        op::U_MOD => if q == 0 { p } else { p % q },
                        op::S_REM => if j == 0 { i as u64 } else { (i % j) as u64 },
                        op::S_MOD => {
                            if j == 0 {
                                i as u64
                            } else {
                                let r = i % j;
                                (if r != 0 && (r < 0) != (j < 0) { r + j } else { r }) as u64
                            }
                        }
                        op::SHIFT_RIGHT_LOGICAL => if q >= w as u64 { 0 } else { p >> q },
                        op::SHIFT_RIGHT_ARITHMETIC => (i >> q.min(w as u64 - 1)) as u64,
                        op::SHIFT_LEFT_LOGICAL => if q >= w as u64 { 0 } else { p << q },
                        op::BITWISE_OR => p | q,
                        op::BITWISE_XOR => p ^ q,
                        op::BITWISE_AND => p & q,
                        _ => return None,
                    }
                }
            };
            Some((v & m) as u32)
        }
    }
}

impl Module {
    /// How many 32-bit components a type holds, for the types an
    /// interface carries.
    pub fn components(&self, t: Id) -> Option<u32> {
        match self.types.get(&t)? {
            Type::Float { width: 32 } | Type::Int { width: 32 | 16, .. } => Some(1),
            Type::Vector { component, count } => Some(self.components(*component)? * count),
            Type::Matrix { column, count } => Some(self.components(*column)? * count),
            Type::Array { element, length } => Some(self.components(*element)? * *self.constants.get(length)?),
            // A struct's words are its members', one after another (a
            // value in registers, not a block in memory).
            Type::Struct { members } => members.iter().map(|m| self.components(*m)).sum(),
            _ => None,
        }
    }

    /// A scalar type's kind and width; None for anything else.
    pub fn scalar_kind(&self, ty: Id) -> Option<Scalar> {
        match self.types.get(&ty)? {
            Type::Bool => Some(Scalar::Bool),
            Type::Int { width, signed } => Some(Scalar::Int { width: *width, signed: *signed }),
            Type::Float { width } => Some(Scalar::Float { width: *width }),
            _ => None,
        }
    }

    /// A scalar's kind, or a vector's component's.
    pub fn scalar(&self, ty: Id) -> Option<Scalar> {
        match self.types.get(&ty)? {
            Type::Vector { component, .. } => self.scalar_kind(*component),
            _ => self.scalar_kind(ty),
        }
    }

    /// The types of a composite type's elements, in order.
    fn elements(&self, ty: Id) -> Option<Vec<Id>> {
        Some(match self.types.get(&ty)? {
            Type::Vector { component, count } => vec![*component; *count as usize],
            Type::Matrix { column, count } => vec![*column; *count as usize],
            Type::Array { element, length } => vec![*element; *self.constants.get(length)? as usize],
            Type::Struct { members } => members.clone(),
            _ => return None,
        })
    }

    /// How many scalars a value of a type flattens to.
    pub fn flat_size(&self, ty: Id) -> Option<usize> {
        if self.scalar_kind(ty).is_some() {
            return Some(1);
        }
        let mut n = 0;
        for e in self.elements(ty)? {
            n += self.flat_size(e)?;
        }
        Some(n)
    }

    /// The element `index` of a composite type, and where its scalars
    /// start in the flattened value.
    fn element(&self, ty: Id, index: u32) -> Option<(Id, usize)> {
        let elements = self.elements(ty)?;
        let mut at = 0;
        for e in elements.iter().take(index as usize) {
            at += self.flat_size(*e)?;
        }
        Some((*elements.get(index as usize)?, at))
    }

    /// A module constant's type and flattened scalar bits.
    pub fn flat(&self, id: Id) -> Option<(Id, Vec<u32>)> {
        let ty = *self.constant_type.get(&id)?;
        if let Some(bits) = self.constants.get(&id) {
            return Some((ty, vec![*bits]));
        }
        let mut out = Vec::new();
        for p in self.composites.get(&id)? {
            out.extend(self.flat(*p)?.1);
        }
        Some((ty, out))
    }

    /// Operation `opcode`, its result of type `ty`, on operand words
    /// `args` (ids, and the literal indices of an extract, insert or
    /// shuffle), each id's constant value found by `look` (its type and
    /// flattened bits). The same folding serves OpSpecConstantOp, when
    /// the module is read, and the compiler, on values that came out
    /// constant: the integer operations, shifts and bitwise operations,
    /// conversions between integer widths, the comparisons (integer and
    /// float), the logical operations, select, and extract, insert and
    /// shuffle. Vector operations fold component by component.
    pub fn fold(&self, opcode: u16, ty: Id, args: &[u32], look: &dyn Fn(Id) -> Option<(Id, Vec<u32>)>) -> Fold {
        let operand = |k: usize| args.get(k).and_then(|id| look(*id));
        // Walk `indices` into a composite of type `t`: the element's
        // type and the range of its scalars.
        let walk = |mut t: Id, indices: &[u32]| -> Option<(Id, usize, usize)> {
            let mut at = 0;
            for i in indices {
                let (e, off) = self.element(t, *i)?;
                at += off;
                t = e;
            }
            Some((t, at, self.flat_size(t)?))
        };
        match opcode {
            op::COMPOSITE_EXTRACT => {
                let Some((t, v)) = operand(0) else { return Fold::NotConstant };
                let Some((_, at, n)) = walk(t, &args[1..]) else { return Fold::Unsupported };
                match v.get(at..at + n) {
                    Some(part) => Fold::Done(part.to_vec()),
                    None => Fold::Unsupported,
                }
            }
            op::COMPOSITE_INSERT => {
                let (Some((_, object)), Some((t, mut v))) = (operand(0), operand(1)) else {
                    return Fold::NotConstant;
                };
                let Some((_, at, n)) = walk(t, args.get(2..).unwrap_or(&[])) else { return Fold::Unsupported };
                if n != object.len() || at + n > v.len() {
                    return Fold::Unsupported;
                }
                v[at..at + n].copy_from_slice(&object);
                Fold::Done(v)
            }
            op::VECTOR_SHUFFLE => {
                let (Some((_, a)), Some((_, b))) = (operand(0), operand(1)) else { return Fold::NotConstant };
                let mut out = Vec::new();
                for sel in args.get(2..).unwrap_or(&[]) {
                    // 0xFFFFFFFF: the component is undefined; zero.
                    let s = *sel as usize;
                    out.push(if *sel == u32::MAX {
                        0
                    } else if s < a.len() {
                        a[s]
                    } else {
                        match b.get(s - a.len()) {
                            Some(x) => *x,
                            None => return Fold::Unsupported,
                        }
                    });
                }
                Fold::Done(out)
            }
            op::SELECT => {
                let (Some((_, c)), Some((_, a)), Some((_, b))) = (operand(0), operand(1), operand(2)) else {
                    return Fold::NotConstant;
                };
                if c.len() == 1 {
                    return Fold::Done(if c[0] != 0 { a } else { b });
                }
                if c.len() != a.len() || a.len() != b.len() {
                    return Fold::Unsupported;
                }
                Fold::Done((0..c.len()).map(|k| if c[k] != 0 { a[k] } else { b[k] }).collect())
            }
            _ => {
                let unary = matches!(opcode, op::S_NEGATE | op::NOT | op::LOGICAL_NOT | op::U_CONVERT | op::S_CONVERT);
                let binary = matches!(opcode,
                    op::I_ADD | op::I_SUB | op::I_MUL | op::U_DIV | op::S_DIV | op::U_MOD | op::S_REM | op::S_MOD
                    | op::SHIFT_RIGHT_LOGICAL..=op::BITWISE_AND
                    | op::LOGICAL_EQUAL..=op::LOGICAL_AND
                    | op::I_EQUAL..=op::F_UNORD_GREATER_THAN_EQUAL);
                if !unary && !binary {
                    return Fold::Unsupported;
                }
                let Some((ta, a)) = operand(0) else { return Fold::NotConstant };
                let b = if binary {
                    match operand(1) {
                        Some(x) => Some(x),
                        None => return Fold::NotConstant,
                    }
                } else {
                    None
                };
                let (Some(r), Some(sa)) = (self.scalar(ty), self.scalar(ta)) else { return Fold::Unsupported };
                let sb = match &b {
                    Some((tb, v)) => match self.scalar(*tb) {
                        Some(s) if v.len() == a.len() => Some(s),
                        _ => return Fold::Unsupported,
                    },
                    None => None,
                };
                let mut out = Vec::new();
                for k in 0..a.len() {
                    let y = match (&b, sb) {
                        (Some((_, v)), Some(s)) => Some((s, v[k])),
                        _ => None,
                    };
                    match scalar_op(opcode, r, (sa, a[k]), y) {
                        Some(x) => out.push(x),
                        None => return Fold::Unsupported,
                    }
                }
                Fold::Done(out)
            }
        }
    }

    pub fn pointee(&self, pointer: Id) -> Option<Id> {
        match self.types.get(&pointer)? {
            Type::Pointer { pointee, .. } => Some(*pointee),
            _ => None,
        }
    }
}
