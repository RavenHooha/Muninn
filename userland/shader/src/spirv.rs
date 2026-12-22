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
    Image { dim: u32, depth: bool, arrayed: bool, ms: bool },
    Sampler,
    SampledImage { image: Id },
}

/// Where an interface variable or struct member is, by decoration.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Decor {
    pub location: Option<u32>,
    pub component: Option<u32>,
    pub builtin: Option<u32>,
    pub flat: bool,
    pub no_perspective: bool,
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
    pub const CONSTANT: u16 = 43;
    pub const CONSTANT_COMPOSITE: u16 = 44;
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
pub const MODEL_FRAGMENT: u32 = 4;
pub const STORAGE_UNIFORM_CONSTANT: u32 = 0;
pub const STORAGE_INPUT: u32 = 1;
pub const STORAGE_UNIFORM: u32 = 2;
pub const STORAGE_PUSH_CONSTANT: u32 = 9;
pub const STORAGE_OUTPUT: u32 = 3;
pub const STORAGE_FUNCTION: u32 = 7;
pub const BUILTIN_POSITION: u32 = 0;
pub const BUILTIN_POINT_SIZE: u32 = 1;

const DECORATION_BUILTIN: u32 = 11;
const DECORATION_LOCATION: u32 = 30;
const DECORATION_COMPONENT: u32 = 31;
const DECORATION_FLAT: u32 = 14;
const DECORATION_NO_PERSPECTIVE: u32 = 13;
const DECORATION_BLOCK: u32 = 2;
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
        DECORATION_BUILTIN => d.builtin = value,
        DECORATION_FLAT => d.flat = true,
        DECORATION_NO_PERSPECTIVE => d.no_perspective = true,
        DECORATION_BINDING => d.binding = value,
        DECORATION_DESCRIPTOR_SET => d.set = value,
        DECORATION_BLOCK => d.block = true,
        DECORATION_ROW_MAJOR => d.row_major = true,
        DECORATION_ARRAY_STRIDE => d.array_stride = value,
        DECORATION_MATRIX_STRIDE => d.matrix_stride = value,
        DECORATION_OFFSET => d.offset = value,
        _ => {}
    }
}

/// The words of a module, read. An error names what was not understood.
pub fn parse(words: &[u32]) -> Result<Module, String> {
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
    };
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
            }
            op::TYPE_ARRAY => { m.types.insert(w[1], Type::Array { element: w[2], length: w[3] }); }
            op::TYPE_RUNTIME_ARRAY => { m.types.insert(w[1], Type::RuntimeArray { element: w[2] }); }
            op::TYPE_STRUCT => { m.types.insert(w[1], Type::Struct { members: w[2..].to_vec() }); }
            op::TYPE_POINTER => { m.types.insert(w[1], Type::Pointer { storage: w[2], pointee: w[3] }); }
            op::TYPE_FUNCTION => { m.types.insert(w[1], Type::Function); }
            op::TYPE_IMAGE => {
                m.types.insert(w[1], Type::Image {
                    dim: w[3], depth: w[4] == 1, arrayed: w[5] != 0, ms: w[6] != 0,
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
            op::CONSTANT_COMPOSITE => {
                m.composites.insert(w[2], w[3..].to_vec());
                m.constant_type.insert(w[2], w[1]);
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
            other => return Err(format!("module-level opcode {other} is not read yet")),
        }
    }
    if m.entry == 0 {
        return Err("no entry point".into());
    }
    m.body = m.functions.get(&m.entry).cloned().ok_or("no body for the entry point")?;
    Ok(m)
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
            _ => None,
        }
    }

    pub fn pointee(&self, pointer: Id) -> Option<Id> {
        match self.types.get(&pointer)? {
            Type::Pointer { pointee, .. } => Some(*pointee),
            _ => None,
        }
    }
}
