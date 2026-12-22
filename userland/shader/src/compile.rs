//! SPIR-V to SM86: lowering, register allocation, scheduling, header.
//!
//! The shape is the textbook one, kept small enough to read in one go:
//!
//! 1. **Lower** the SPIR-V body to a straight-line list of operations
//!    on scalar values (`Ir`), each value numbered once. Interface loads
//!    become attribute loads (vertex) or interpolations (pixel);
//!    interface stores are collected and written once at the end.
//! 2. **Allocate** registers in one pass: a value takes the lowest free
//!    register (or block, for a load of several words), gives it back
//!    after its last use, and a store whose words already sit in a run
//!    of registers is stored from where they are.
//! 3. **Schedule**: the stall counts and scoreboards the hardware leaves
//!    to the compiler. The rule is NAK's, read back out of its output on
//!    this card: a long-latency op takes the lowest free scoreboard and
//!    a wait frees it; fixed latencies are covered by stalls (Ampere's
//!    table, from NAK's sm80_instr_latencies.rs); an instruction that
//!    sets a scoreboard the next one waits on stalls two.
//! 4. **Header**: what the shader reads and writes, for the hardware.

use crate::encode::{Deps, Freq, Instr, MuFu, Op, Round, Src};
use crate::spirv::{self, op, Id, Module, Type};
use crate::sph::{Header, PixelImap, Stage};
use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

/// What the card runs: the program header, the code, and how many
/// registers a thread needs (SET_PIPELINE_REGISTER_COUNT).
pub struct Compiled {
    pub stage: Stage,
    pub header: [u32; 32],
    pub code: Vec<u32>,
    pub registers: u32,
}

impl Compiled {
    /// Header then code, as bytes: the blob a pipeline points at.
    pub fn bytes(&self) -> Vec<u8> {
        self.header.iter().chain(self.code.iter()).flat_map(|w| w.to_le_bytes()).collect()
    }
}

// ---- the intermediate form ------------------------------------------------

type V = u32;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Val {
    Imm(u32),
    V(V),
}

#[derive(Clone, Debug)]
enum Ir {
    /// Load attribute words from `addr` into consecutive values.
    Ald { dst: Vec<V>, addr: u16 },
    Ipa { dst: V, addr: u16, freq: Freq },
    Rcp { dst: V, src: V },
    FMul { dst: V, a: V, b: Val, rnd: Round, ftz: bool },
    FAdd { dst: V, a: V, b: Val },
    /// Store words to consecutive attributes from `addr`.
    Ast { addr: u16, vals: Vec<Val> },
    /// The pixel shader's outputs, in the registers the header names.
    Out { vals: Vec<(u8, Val)> },
}

/// The attribute address of an input or output word.
const GENERIC: u16 = 0x80;
const POSITION: u16 = 0x70;
const POSITION_W: u16 = 0x7c;

/// Where a pointer points: an interface word, or a local variable.
#[derive(Clone, Copy, Debug)]
enum Place {
    Input { addr: u16, comps: u32, flat: bool, linear: bool },
    Output { addr: u16, comps: u32 },
    PerVertex,
    Local(Id),
}

struct Lower<'a> {
    m: &'a Module,
    stage: Stage,
    ir: Vec<Ir>,
    next: V,
    values: BTreeMap<Id, Vec<Val>>,
    places: BTreeMap<Id, Place>,
    locals: BTreeMap<Id, Vec<Val>>,
    /// Output words by attribute address (vertex) or register (pixel).
    outputs: BTreeMap<u16, Val>,
    /// Input words read, and the pixel interpolation of each.
    inputs: BTreeMap<u16, PixelImap>,
    rcp_w: Option<V>,
}

impl Lower<'_> {
    fn value(&mut self) -> V {
        self.next += 1;
        self.next
    }

    fn get(&self, id: Id) -> Result<Vec<Val>, String> {
        if let Some(v) = self.values.get(&id) {
            return Ok(v.clone());
        }
        if let Some(bits) = self.m.constants.get(&id) {
            return Ok(vec![Val::Imm(*bits)]);
        }
        if let Some(parts) = self.m.composites.get(&id) {
            let mut out = Vec::new();
            for p in parts {
                out.extend(self.get(*p)?);
            }
            return Ok(out);
        }
        Err(format!("value %{id} is not known"))
    }

    fn place_of_variable(&self, var: Id) -> Result<Place, String> {
        let (ptr, storage) = self.m.variables[&var];
        let pointee = self.m.pointee(ptr).ok_or("a variable that is not a pointer")?;
        let d = self.m.decor.get(&var).copied().unwrap_or_default();
        if storage == spirv::STORAGE_FUNCTION {
            return Ok(Place::Local(var));
        }
        if let Some(Type::Struct { .. }) = self.m.types.get(&pointee) {
            return Ok(Place::PerVertex);
        }
        let comps = self.m.components(pointee).ok_or("an interface variable of a type not carried yet")?;
        let addr = |loc: u32| GENERIC + (loc as u16) * 16 + (d.component.unwrap_or(0) as u16) * 4;
        match (storage, d.builtin, d.location) {
            (spirv::STORAGE_OUTPUT, Some(spirv::BUILTIN_POSITION), _) => {
                Ok(Place::Output { addr: POSITION, comps: 4 })
            }
            (spirv::STORAGE_INPUT, None, Some(loc)) => Ok(Place::Input {
                addr: addr(loc), comps, flat: d.flat, linear: d.no_perspective,
            }),
            (spirv::STORAGE_OUTPUT, None, Some(loc)) => Ok(Place::Output { addr: addr(loc), comps }),
            _ => Err(format!("an interface variable (storage {storage}, builtin {:?}) not carried yet", d.builtin)),
        }
    }

    fn load(&mut self, place: Place) -> Result<Vec<Val>, String> {
        match place {
            Place::Input { addr, comps, flat, linear } => match self.stage {
                Stage::Vertex => {
                    let dst: Vec<V> = (0..comps).map(|_| self.value()).collect();
                    for c in 0..comps as u16 {
                        self.inputs.insert(addr + 4 * c, PixelImap::Unused);
                    }
                    self.ir.push(Ir::Ald { dst: dst.clone(), addr });
                    Ok(dst.into_iter().map(Val::V).collect())
                }
                Stage::Fragment => {
                    let mut out = Vec::new();
                    for c in 0..comps as u16 {
                        let a = addr + 4 * c;
                        if flat {
                            self.inputs.insert(a, PixelImap::Constant);
                            let d = self.value();
                            self.ir.push(Ir::Ipa { dst: d, addr: a, freq: Freq::Constant });
                            out.push(Val::V(d));
                        } else if linear {
                            self.inputs.insert(a, PixelImap::ScreenLinear);
                            let d = self.value();
                            self.ir.push(Ir::Ipa { dst: d, addr: a, freq: Freq::Pass });
                            out.push(Val::V(d));
                        } else {
                            // Perspective: the attribute over w, w
                            // interpolated once per shader.
                            self.inputs.insert(a, PixelImap::Perspective);
                            let rcp = match self.rcp_w {
                                Some(r) => r,
                                None => {
                                    let w = self.value();
                                    self.ir.push(Ir::Ipa { dst: w, addr: POSITION_W, freq: Freq::Pass });
                                    let r = self.value();
                                    self.ir.push(Ir::Rcp { dst: r, src: w });
                                    self.rcp_w = Some(r);
                                    r
                                }
                            };
                            let i = self.value();
                            self.ir.push(Ir::Ipa { dst: i, addr: a, freq: Freq::Pass });
                            let d = self.value();
                            self.ir.push(Ir::FMul { dst: d, a: i, b: Val::V(rcp), rnd: Round::Zero, ftz: true });
                            out.push(Val::V(d));
                        }
                    }
                    Ok(out)
                }
            },
            Place::Local(var) => self.locals.get(&var).cloned().ok_or_else(|| "a local read before it was written".into()),
            _ => Err("a load from an output".into()),
        }
    }

    fn store(&mut self, place: Place, vals: Vec<Val>) -> Result<(), String> {
        match place {
            Place::Output { addr, comps } => {
                for (c, v) in vals.into_iter().take(comps as usize).enumerate() {
                    let key = match self.stage {
                        Stage::Vertex => addr + 4 * c as u16,
                        // A pixel output's word goes to register
                        // 4 * location + component.
                        Stage::Fragment => (addr - GENERIC) / 4 + c as u16,
                    };
                    self.outputs.insert(key, v);
                }
                Ok(())
            }
            Place::Local(var) => {
                self.locals.insert(var, vals);
                Ok(())
            }
            _ => Err("a store to an input".into()),
        }
    }

    fn binary(&mut self, a: &[Val], b: &[Val], add: bool, negate_b: bool) -> Result<Vec<Val>, String> {
        let mut out = Vec::new();
        for (x, y) in a.iter().zip(b.iter()) {
            let y = match (*y, negate_b) {
                (Val::Imm(bits), true) => Val::Imm(bits ^ 0x8000_0000),
                (Val::V(_), true) => return Err("a subtraction of a non-constant (needs negation)".into()),
                (v, false) => v,
            };
            let r = match (*x, y) {
                (Val::Imm(p), Val::Imm(q)) => {
                    let (p, q) = (f32::from_bits(p), f32::from_bits(q));
                    Val::Imm(if add { p + q } else { p * q }.to_bits())
                }
                (Val::V(a), b) | (b, Val::V(a)) => {
                    let d = self.value();
                    self.ir.push(if add {
                        Ir::FAdd { dst: d, a, b }
                    } else {
                        Ir::FMul { dst: d, a, b, rnd: Round::NearestEven, ftz: false }
                    });
                    Val::V(d)
                }
            };
            out.push(r);
        }
        Ok(out)
    }

    fn run(&mut self) -> Result<(), String> {
        let body = self.m.body.clone();
        for inst in &body {
            let w = &inst.words;
            match inst.opcode {
                op::LABEL | op::RETURN => {}
                op::VARIABLE => {
                    self.places.insert(w[2], Place::Local(w[2]));
                }
                op::ACCESS_CHAIN => {
                    let base = self.place(w[3])?;
                    let index = |i: usize| self.m.constants.get(&w[i]).copied();
                    let p = match base {
                        Place::PerVertex => match (index(4), self.stage) {
                            (Some(0), Stage::Vertex) => Place::Output { addr: POSITION, comps: 4 },
                            _ => return Err("a gl_PerVertex member other than Position".into()),
                        },
                        Place::Output { addr, .. } if w.len() == 5 => match index(4) {
                            Some(i) => Place::Output { addr: addr + 4 * i as u16, comps: 1 },
                            None => return Err("a dynamic index".into()),
                        },
                        Place::Input { addr, flat, linear, .. } if w.len() == 5 => match index(4) {
                            Some(i) => Place::Input { addr: addr + 4 * i as u16, comps: 1, flat, linear },
                            None => return Err("a dynamic index".into()),
                        },
                        _ => return Err("an access chain not carried yet".into()),
                    };
                    self.places.insert(w[2], p);
                }
                op::LOAD => {
                    let p = self.place(w[3])?;
                    let v = self.load(p)?;
                    self.values.insert(w[2], v);
                }
                op::STORE => {
                    let p = self.place(w[1])?;
                    let v = self.get(w[2])?;
                    self.store(p, v)?;
                }
                op::COMPOSITE_CONSTRUCT => {
                    let mut out = Vec::new();
                    for part in &w[3..] {
                        out.extend(self.get(*part)?);
                    }
                    self.values.insert(w[2], out);
                }
                op::COMPOSITE_EXTRACT => {
                    if w.len() != 5 {
                        return Err("a nested extract".into());
                    }
                    let v = self.get(w[3])?;
                    let c = *v.get(w[4] as usize).ok_or("an extract past the end")?;
                    self.values.insert(w[2], vec![c]);
                }
                op::VECTOR_SHUFFLE => {
                    let (a, b) = (self.get(w[3])?, self.get(w[4])?);
                    let mut out = Vec::new();
                    for sel in &w[5..] {
                        let s = *sel as usize;
                        out.push(if s < a.len() { a[s] } else { *b.get(s - a.len()).ok_or("a shuffle past the end")? });
                    }
                    self.values.insert(w[2], out);
                }
                op::F_MUL => {
                    let (a, b) = (self.get(w[3])?, self.get(w[4])?);
                    let r = self.binary(&a, &b, false, false)?;
                    self.values.insert(w[2], r);
                }
                op::F_ADD => {
                    let (a, b) = (self.get(w[3])?, self.get(w[4])?);
                    let r = self.binary(&a, &b, true, false)?;
                    self.values.insert(w[2], r);
                }
                op::F_SUB => {
                    let (a, b) = (self.get(w[3])?, self.get(w[4])?);
                    let r = self.binary(&a, &b, true, true)?;
                    self.values.insert(w[2], r);
                }
                op::VECTOR_TIMES_SCALAR => {
                    let (a, s) = (self.get(w[3])?, self.get(w[4])?);
                    let b = vec![s[0]; a.len()];
                    let r = self.binary(&a, &b, false, false)?;
                    self.values.insert(w[2], r);
                }
                other => return Err(format!("opcode {other} is not compiled yet")),
            }
        }
        Ok(())
    }

    fn place(&self, id: Id) -> Result<Place, String> {
        if let Some(p) = self.places.get(&id) {
            return Ok(*p);
        }
        if self.m.variables.contains_key(&id) {
            return self.place_of_variable(id);
        }
        Err(format!("pointer %{id} is not known"))
    }

    /// The collected outputs, stored: vertex outputs one store per run
    /// of consecutive words within a vector, pixel outputs at the exit.
    fn finish(&mut self) {
        match self.stage {
            Stage::Vertex => {
                let words: Vec<(u16, Val)> = self.outputs.iter().map(|(a, v)| (*a, *v)).collect();
                let mut i = 0;
                while i < words.len() {
                    let start = words[i].0;
                    let mut vals = vec![words[i].1];
                    let mut j = i + 1;
                    while j < words.len() && words[j].0 == start + 4 * vals.len() as u16
                        && (words[j].0 & 0xf) != 0 && vals.len() < 4
                    {
                        vals.push(words[j].1);
                        j += 1;
                    }
                    self.ir.push(Ir::Ast { addr: start, vals });
                    i = j;
                }
            }
            Stage::Fragment => {
                let vals = self.outputs.iter().map(|(r, v)| (*r as u8, *v)).collect();
                self.ir.push(Ir::Out { vals });
            }
        }
    }
}

// ---- register allocation and instruction selection -----------------------

struct Alloc {
    reg: BTreeMap<V, u8>,
    used: [bool; 255],
    last_use: BTreeMap<V, usize>,
    out: Vec<Op>,
    highest: u8,
}

fn uses(ir: &Ir) -> Vec<V> {
    let vals = |vs: &[Val]| vs.iter().filter_map(|v| if let Val::V(x) = v { Some(*x) } else { None }).collect::<Vec<_>>();
    match ir {
        Ir::Ald { .. } | Ir::Ipa { .. } => vec![],
        Ir::Rcp { src, .. } => vec![*src],
        Ir::FMul { a, b, .. } | Ir::FAdd { a, b, .. } => {
            let mut v = vec![*a];
            v.extend(vals(&[*b]));
            v
        }
        Ir::Ast { vals: vs, .. } => vals(vs),
        Ir::Out { vals: vs } => vals(&vs.iter().map(|x| x.1).collect::<Vec<_>>()),
    }
}

impl Alloc {
    /// The lowest free run of `n` registers, aligned to `n` rounded up
    /// to a power of two - a vector operand of the hardware's must be.
    fn take(&mut self, n: usize) -> Result<u8, String> {
        let align = n.next_power_of_two();
        'base: for base in (0..=(255 - n)).step_by(align) {
            for r in base..base + n {
                if self.used[r] {
                    continue 'base;
                }
            }
            for r in base..base + n {
                self.used[r] = true;
            }
            self.highest = self.highest.max((base + n - 1) as u8);
            return Ok(base as u8);
        }
        Err("out of registers".into())
    }

    fn release_dead(&mut self, at: usize, vs: &[V]) {
        for v in vs {
            if self.last_use.get(v).copied().unwrap_or(0) <= at {
                if let Some(r) = self.reg.get(v) {
                    self.used[*r as usize] = false;
                }
            }
        }
    }

    fn src(&self, v: Val) -> Src {
        match v {
            Val::Imm(0) => Src::Zero,
            Val::Imm(bits) => Src::Imm(bits),
            Val::V(x) => Src::R(self.reg[&x]),
        }
    }

    fn mov(&mut self, dst: u8, v: Val) {
        if let Val::V(x) = v {
            if self.reg[&x] == dst {
                return;
            }
        }
        let src = self.src(v);
        self.out.push(Op::Mov { dst, src });
    }

    fn run(&mut self, ir: &[Ir]) -> Result<(), String> {
        for (at, i) in ir.iter().enumerate() {
            let read = uses(i);
            match i {
                Ir::Ald { dst, addr } => {
                    let base = self.take(dst.len())?;
                    for (k, v) in dst.iter().enumerate() {
                        self.reg.insert(*v, base + k as u8);
                    }
                    self.out.push(Op::ALd { dst: base, addr: *addr, comps: dst.len() as u8, output: false });
                }
                Ir::Ipa { dst, addr, freq } => {
                    let r = self.take(1)?;
                    self.reg.insert(*dst, r);
                    self.out.push(Op::Ipa { dst: r, addr: *addr, freq: *freq });
                }
                Ir::Rcp { dst, src } => {
                    let s = self.src(Val::V(*src));
                    self.release_dead(at, &read);
                    let r = self.take(1)?;
                    self.reg.insert(*dst, r);
                    self.out.push(Op::MuFu { dst: r, op: MuFu::Rcp, src: s });
                }
                Ir::FMul { dst, a, b, rnd, ftz } => {
                    let (sa, sb) = (self.src(Val::V(*a)), self.src(*b));
                    self.release_dead(at, &read);
                    let r = self.take(1)?;
                    self.reg.insert(*dst, r);
                    self.out.push(Op::FMul { dst: r, a: sa, b: sb, rnd: *rnd, ftz: *ftz });
                }
                Ir::FAdd { dst, a, b } => {
                    let (sa, sb) = (self.src(Val::V(*a)), self.src(*b));
                    self.release_dead(at, &read);
                    let r = self.take(1)?;
                    self.reg.insert(*dst, r);
                    self.out.push(Op::FAdd { dst: r, a: sa, b: sb, rnd: Round::NearestEven, ftz: false });
                }
                Ir::Ast { addr, vals } => {
                    let n = vals.len();
                    // Stored from where its words already are, when they
                    // sit in a run whose other slots are free.
                    let fits = |a: &Alloc, base: u8| -> bool {
                        base as usize % n.next_power_of_two() == 0
                            && (base as usize + n) <= 255
                            && (0..n).all(|k| {
                                let r = base as usize + k;
                                match vals[k] {
                                    Val::V(x) if a.reg.get(&x) == Some(&(r as u8)) => true,
                                    _ => !a.used[r],
                                }
                            })
                    };
                    let base = match vals[0] {
                        Val::V(x) if fits(self, self.reg[&x]) => self.reg[&x],
                        _ => {
                            let b = self.take(n)?;
                            for r in b..b + n as u8 {
                                self.used[r as usize] = false;
                            }
                            b
                        }
                    };
                    for k in 0..n {
                        let r = base + k as u8;
                        self.used[r as usize] = true;
                        self.highest = self.highest.max(r);
                        self.mov(r, vals[k]);
                    }
                    self.out.push(Op::ASt { data: base, addr: *addr, comps: n as u8 });
                    // The slots that held no live value are free again.
                    for k in 0..n {
                        let r = base + k as u8;
                        let live = self.reg.iter().any(|(v, reg)| {
                            *reg == r && self.last_use.get(v).copied().unwrap_or(0) > at
                        });
                        if !live {
                            self.used[r as usize] = false;
                        }
                    }
                }
                Ir::Out { vals } => {
                    // Every value sitting in an output register it is not
                    // headed for moves out of the way first.
                    let targets: Vec<u8> = vals.iter().map(|x| x.0).collect();
                    for (_, v) in vals {
                        if let Val::V(x) = v {
                            let r = self.reg[x];
                            if targets.contains(&r) && !vals.iter().any(|(t, w)| *t == r && w == v) {
                                let tmp = (0..255u8).find(|q| !self.used[*q as usize] && !targets.contains(q))
                                    .ok_or("out of registers")?;
                                self.used[tmp as usize] = true;
                                self.out.push(Op::Mov { dst: tmp, src: Src::R(r) });
                                self.reg.insert(*x, tmp);
                            }
                        }
                    }
                    for (t, v) in vals {
                        self.highest = self.highest.max(*t);
                        self.mov(*t, *v);
                    }
                }
            }
            if !matches!(i, Ir::Rcp { .. } | Ir::FMul { .. } | Ir::FAdd { .. }) {
                self.release_dead(at, &read);
            }
        }
        self.out.push(Op::Exit);
        Ok(())
    }
}

// ---- scheduling ----------------------------------------------------------

#[derive(Clone, Copy, PartialEq)]
enum Class {
    Alu,
    Fma,
    /// Attribute and interpolation ops: variable latency, read late.
    Agu,
    /// Other variable-latency ops.
    Decoupled,
}

fn class(op: &Op) -> Class {
    match op {
        Op::Mov { .. } | Op::UMov { .. } | Op::Nop => Class::Alu,
        Op::FMul { .. } | Op::FAdd { .. } | Op::FFma { .. } => Class::Fma,
        Op::ALd { .. } | Op::ASt { .. } | Op::Ipa { .. } => Class::Agu,
        Op::MuFu { .. } | Op::Exit => Class::Decoupled,
    }
}

/// Cycles from a fixed-latency writer to a reader of its result
/// (Ampere; NAK's sm80_instr_latencies.rs).
fn raw(writer: Class, reader: Class) -> u8 {
    match (writer, reader) {
        (Class::Alu, Class::Alu) => 4,
        (Class::Alu, Class::Fma) | (Class::Fma, Class::Alu) => 5,
        (Class::Fma, Class::Fma) => 4,
        (_, Class::Agu) => 5,
        (_, Class::Decoupled) => 4,
        _ => 1,
    }
}

fn regs(op: &Op) -> (Vec<u8>, Vec<u8>) {
    let r = |s: &Src| if let Src::R(x) = s { vec![*x] } else { vec![] };
    match op {
        Op::Mov { dst, src } => (vec![*dst], r(src)),
        Op::UMov { .. } | Op::Exit | Op::Nop => (vec![], vec![]),
        Op::ALd { dst, comps, .. } => ((*dst..*dst + *comps).collect(), vec![]),
        Op::ASt { data, comps, .. } => (vec![], (*data..*data + *comps).collect()),
        Op::Ipa { dst, .. } => (vec![*dst], vec![]),
        Op::MuFu { dst, src, .. } => (vec![*dst], r(src)),
        Op::FMul { dst, a, b, .. } | Op::FAdd { dst, a, b, .. } => {
            let mut s = r(a);
            s.extend(r(b));
            (vec![*dst], s)
        }
        Op::FFma { dst, a, b, c, .. } => {
            let mut s = r(a);
            s.extend(r(b));
            s.extend(r(c));
            (vec![*dst], s)
        }
    }
}

fn schedule(ops: &[Op]) -> Result<Vec<Instr>, String> {
    let mut out: Vec<Instr> = Vec::new();
    // Per register: the scoreboard a pending long write or read holds,
    // and when a fixed-latency write is ready.
    let mut write_bar: BTreeMap<u8, u8> = BTreeMap::new();
    let mut read_bar: BTreeMap<u8, u8> = BTreeMap::new();
    let mut ready: BTreeMap<u8, (u64, Class)> = BTreeMap::new();
    let mut busy = [false; 6];
    let mut cycle: Vec<u64> = Vec::new();
    let mut set_by_prev: Option<(Option<u8>, Option<u8>)> = None;

    for o in ops {
        let (dsts, srcs) = regs(o);
        let c = class(o);
        let mut wait = 0u8;
        if matches!(o, Op::Exit) {
            for (b, held) in busy.iter().enumerate() {
                if *held {
                    wait |= 1 << b;
                }
            }
        } else {
            for r in srcs.iter().chain(dsts.iter()) {
                if let Some(b) = write_bar.get(r) {
                    wait |= 1 << b;
                }
            }
            for r in &dsts {
                if let Some(b) = read_bar.get(r) {
                    wait |= 1 << b;
                }
            }
        }
        // A wait frees what it waited for.
        for b in 0..6u8 {
            if wait & (1 << b) != 0 {
                busy[b as usize] = false;
                write_bar.retain(|_, x| *x != b);
                read_bar.retain(|_, x| *x != b);
            }
        }
        let mut take = || -> Result<u8, String> {
            let b = (0..6u8).find(|b| !busy[*b as usize]).ok_or("out of scoreboards")?;
            busy[b as usize] = true;
            Ok(b)
        };
        let variable = matches!(c, Class::Agu | Class::Decoupled) && !matches!(o, Op::Exit);
        let wr = if variable && !dsts.is_empty() { Some(take()?) } else { None };
        let rd = if matches!(o, Op::ASt { .. }) { Some(take()?) } else { None };

        // When it may issue.
        let mut earliest = cycle.last().map(|c| c + 1).unwrap_or(0);
        if !matches!(o, Op::Exit) {
            for r in &srcs {
                if let Some((at, wc)) = ready.get(r) {
                    earliest = earliest.max(at + raw(*wc, c) as u64);
                }
            }
        }
        if let (Some(prev), Some((pw, pr))) = (cycle.last(), set_by_prev) {
            let mask = pw.map(|b| 1 << b).unwrap_or(0) | pr.map(|b| 1 << b).unwrap_or(0);
            if wait & mask != 0 {
                earliest = earliest.max(prev + 2);
            }
        }
        if let (Some(prev), Some(last)) = (cycle.last().copied(), out.last_mut()) {
            let delay = earliest - prev;
            if delay > 15 {
                return Err("a stall longer than an instruction can say (needs NOPs)".into());
            }
            last.deps.delay = delay as u8;
        }
        cycle.push(earliest);

        for r in &dsts {
            if let Some(b) = wr {
                write_bar.insert(*r, b);
                ready.remove(r);
            } else {
                ready.insert(*r, (earliest, c));
            }
        }
        if let Some(b) = rd {
            for r in &srcs {
                read_bar.insert(*r, b);
            }
        }
        set_by_prev = Some((wr, rd));
        out.push(Instr { op: *o, deps: Deps { delay: 1, yld: false, wr, rd, wait, reuse: 0 } });
    }
    Ok(out)
}

// ---- the whole thing -------------------------------------------------------

/// SPIR-V words to what the card runs.
pub fn compile(words: &[u32]) -> Result<Compiled, String> {
    let m = spirv::parse(words)?;
    let stage = match m.model {
        spirv::MODEL_VERTEX => Stage::Vertex,
        spirv::MODEL_FRAGMENT => Stage::Fragment,
        other => return Err(format!("execution model {other} is not compiled yet")),
    };
    let mut l = Lower {
        m: &m, stage, ir: Vec::new(), next: 0, values: BTreeMap::new(), places: BTreeMap::new(),
        locals: BTreeMap::new(), outputs: BTreeMap::new(), inputs: BTreeMap::new(), rcp_w: None,
    };
    l.run()?;
    l.finish();

    let mut last_use = BTreeMap::new();
    for (at, i) in l.ir.iter().enumerate() {
        for v in uses(i) {
            last_use.insert(v, at);
        }
    }
    let mut a = Alloc { reg: BTreeMap::new(), used: [false; 255], last_use, out: Vec::new(), highest: 0 };
    a.run(&l.ir)?;
    let instrs = schedule(&a.out)?;

    let mut h = Header::new(stage);
    match stage {
        Stage::Vertex => {
            let mut mask: u128 = 0;
            for addr in l.inputs.keys() {
                mask |= 1 << ((addr - GENERIC) / 4);
            }
            h.set_vertex_inputs(mask);
            let mut out_mask: u128 = 0;
            let mut position = 0u8;
            for addr in l.outputs.keys() {
                if (POSITION..POSITION + 16).contains(addr) {
                    position |= 1 << ((addr - POSITION) / 4);
                } else {
                    out_mask |= 1 << ((addr - GENERIC) / 4);
                }
            }
            h.set_vertex_outputs(out_mask);
            h.set_writes_position(position);
            if let (Some(first), Some(last)) = (l.outputs.keys().next(), l.outputs.keys().last()) {
                h.set_store_range((first / 4) as u8, (last / 4) as u8);
            }
        }
        Stage::Fragment => {
            h.set_system_values_in_ab(0x8000_0000);
            for (addr, imap) in &l.inputs {
                h.set_pixel_input(((addr - GENERIC) / 4) as usize, *imap);
            }
            let mut targets = 0u32;
            for r in l.outputs.keys() {
                targets |= 1 << r;
            }
            h.set_pixel_outputs(targets);
        }
    }
    Ok(Compiled {
        stage,
        header: h.words,
        code: crate::encode::encode_all(&instrs),
        registers: (a.highest as u32 + 1).max(24),
    })
}
