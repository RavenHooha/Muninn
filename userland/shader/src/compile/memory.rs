//! Memory a shader reads and writes by address: storage buffers, the
//! workgroup's shared memory, atomics on either, and what compute
//! shaders add - their system values and barriers.
//!
//! **Storage buffers.** A buffer's descriptor is sixteen bytes in its
//! set's constant buffer (descriptor.rs in the driver): the 64-bit card
//! address, then the range in bytes. A load reads both with LDC and
//! the data with LDG; a store is STG, an atomic ATOMG. Every access is
//! bounds-checked against the range, as robustBufferAccess(2) asks:
//! LDG under a predicate that is false out of bounds - NAK's
//! load_global_nv, which returns zeros there - and stores and atomics
//! guarded by it. A null descriptor is address 0 and range 0: nothing
//! is in bounds, loads read zeros, stores go nowhere. The check is
//! `offset + bytes - 1 < range`, NAK's form; a run-time offset is first
//! clamped to the range, so it cannot wrap past it, and the address is
//! made from the clamped offset - out of bounds the access never
//! happens, in bounds the clamp changed nothing. A dynamic storage
//! buffer's offset (Kind::DynamicOffset, if the layout has one) moves
//! the address and not the range, as Vulkan's dynamic offsets do.
//!
//! **Layout.** Byte offsets come from the decorations (std430 or
//! whatever the shader declared): Offset on members, ArrayStride on
//! arrays, MatrixStride and RowMajor on matrix members. Workgroup
//! memory has no decorations; its layout is std430's, worked out here,
//! every variable starting on 16 bytes. A load or store moves its words
//! in as few instructions as the alignment the compiler can prove
//! allows: 128, 64 or 32 bits.
//!
//! **Compute.** The invocation and workgroup ids are system registers
//! (S2R, NAK's indices); the global id and flat index are worked out
//! from them and the workgroup size, which the module fixes. The group
//! counts are in the push constants' constant buffer at byte 256, where
//! the driver puts them for each dispatch. OpControlBarrier is BAR.SYNC
//! with the memory barrier its semantics ask for, in NAK's order and
//! with NAK's scopes: CCTL.WBALL before for a release of global memory,
//! MEMBAR.CTA (shared memory only) or MEMBAR.GPU (anything global)
//! after, then CCTL.IVALL for an acquire of global memory.

use super::*;
use crate::encode::{sr, Atom, AtomTy, Scope};

/// The alignment every storage buffer's address keeps: the driver's
/// minStorageBufferOffsetAlignment.
const BUFFER_ALIGN: u32 = 16;
/// Where a compute shader's group counts (NumWorkgroups) are in its
/// push constants' constant buffer: just past the 256 bytes of push
/// constants.
pub const NUM_WORKGROUPS_AT: u16 = 256;

/// SPIR-V's BuiltIn numbers for compute's system values.
mod builtin {
    pub const NUM_WORKGROUPS: u32 = 24;
    pub const WORKGROUP_ID: u32 = 26;
    pub const LOCAL_INVOCATION_ID: u32 = 27;
    pub const GLOBAL_INVOCATION_ID: u32 = 28;
    pub const LOCAL_INVOCATION_INDEX: u32 = 29;
    pub const SUBGROUP_SIZE: u32 = 36;
    pub const SUBGROUP_LOCAL_INVOCATION_ID: u32 = 41;
}

/// The largest power of two dividing both `a` (itself a power of two)
/// and `b`: the alignment a run-time multiple of `b` keeps.
pub(super) fn align_with(a: u32, b: u32) -> u32 {
    let x = a | b;
    x.isolate_lowest_one()
}

/// The memory type of a run of `n` words.
fn mem_of(n: usize) -> Mem {
    match n {
        4 => Mem::B128,
        2 => Mem::B64,
        _ => Mem::B32,
    }
}

impl Lower<'_> {
    /// Workgroup variables, laid out once before anything is lowered:
    /// each on a 16-byte boundary, in id order, std430 inside.
    pub(super) fn lay_out_shared(&mut self) -> Result<(), String> {
        let vars: Vec<(Id, Id)> = self.m.variables.iter()
            .filter(|(_, (_, storage))| *storage == spirv::STORAGE_WORKGROUP)
            .map(|(id, (ptr, _))| (*id, *ptr))
            .collect();
        for (var, ptr) in vars {
            let ty = self.m.pointee(ptr).ok_or("a workgroup variable that is not a pointer")?;
            let (size, _) = self.natural(ty)?;
            let at = self.shared_bytes.next_multiple_of(16);
            self.shared.insert(var, at);
            self.shared_bytes = at + size;
        }
        Ok(())
    }

    /// A type's size and alignment where SPIR-V gives no layout - std430.
    fn natural(&self, ty: Id) -> Result<(u32, u32), String> {
        Ok(match self.m.types.get(&ty) {
            Some(Type::Float { width: 32 }) | Some(Type::Int { width: 32, .. }) => (4, 4),
            Some(Type::Vector { component, count }) => {
                let (s, _) = self.natural(*component)?;
                (s * count, s * if *count == 3 { 4 } else { *count })
            }
            Some(Type::Matrix { column, count }) => {
                let (s, a) = self.natural(*column)?;
                (s.next_multiple_of(a) * count, a)
            }
            Some(Type::Array { element, length }) => {
                let (s, a) = self.natural(*element)?;
                let n = *self.m.constants.get(length).ok_or("an array of no constant length")?;
                (s.next_multiple_of(a) * n, a)
            }
            Some(Type::Struct { members }) => {
                let (mut at, mut align) = (0u32, 4u32);
                for m in members {
                    let (s, a) = self.natural(*m)?;
                    at = at.next_multiple_of(a) + s;
                    align = align.max(a);
                }
                (at.next_multiple_of(align), align)
            }
            _ => return Err("a type in workgroup memory not carried yet (booleans, 16 or 64 bits)".into()),
        })
    }

    /// The byte offset of member `i` of a struct with no layout.
    fn natural_member(&self, ty: Id, i: u32) -> Result<u32, String> {
        let Some(Type::Struct { members }) = self.m.types.get(&ty) else { unreachable!() };
        let mut at = 0u32;
        for (k, m) in members.iter().enumerate() {
            let (s, a) = self.natural(*m)?;
            at = at.next_multiple_of(a);
            if k as u32 == i {
                return Ok(at);
            }
            at += s;
        }
        Err("a member past the end".into())
    }

    /// The place a storage buffer variable names: the buffer, or an
    /// array of them to be indexed first.
    pub(super) fn buffer_variable(&self, pointee: Id, d: spirv::Decor) -> Result<Place, String> {
        let (Some(set), Some(binding)) = (d.set, d.binding) else {
            return Err("a storage buffer without a descriptor set and binding".into());
        };
        if let Some(Type::Array { element, .. }) | Some(Type::RuntimeArray { element }) = self.m.types.get(&pointee) {
            return Ok(Place::BufferArray { set, binding, ty: *element });
        }
        self.buffer_at(set, binding, None, pointee)
    }

    /// Whether a Uniform-class variable's struct (or array of them) is
    /// a storage buffer in the old spelling, BufferBlock.
    pub(super) fn is_buffer_block(&self, pointee: Id) -> bool {
        let t = match self.m.types.get(&pointee) {
            Some(Type::Array { element, .. }) | Some(Type::RuntimeArray { element }) => *element,
            _ => pointee,
        };
        self.m.decor.get(&t).is_some_and(|d| d.buffer_block)
    }

    /// A uniform buffer read by address (Kind::UniformMemory): a
    /// storage buffer's place, its descriptor where the layout says,
    /// and its dynamic offset if it has one. None: not in the layout.
    pub(super) fn uniform_memory(&self, set: u32, binding: u32, ty: Id) -> Option<Place> {
        let (cb, desc) = (self.bind)(set, binding, Kind::UniformMemory)?;
        let dynamic = (self.bind)(set, binding, Kind::DynamicOffset);
        Some(Place::Mem {
            space: Space::Buffer { cb, desc, index: None, dynamic, uniform: true },
            offset: 0, dynoff: None, ty, mstride: 0, row_major: false, vstride: 4, align: BUFFER_ALIGN,
        })
    }

    fn buffer_at(&self, set: u32, binding: u32, index: Option<Val>, ty: Id) -> Result<Place, String> {
        let (cb, desc) = (self.bind)(set, binding, Kind::Storage).ok_or_else(|| {
            format!("storage buffer set {set} binding {binding} is not in the pipeline layout")
        })?;
        let dynamic = (self.bind)(set, binding, Kind::DynamicOffset);
        Ok(Place::Mem {
            space: Space::Buffer { cb, desc, index, dynamic, uniform: false },
            offset: 0, dynoff: None, ty, mstride: 0, row_major: false, vstride: 4, align: BUFFER_ALIGN,
        })
    }

    /// A workgroup variable's place.
    pub(super) fn shared_variable(&self, var: Id, ty: Id) -> Result<Place, String> {
        let at = *self.shared.get(&var).ok_or("a workgroup variable not laid out")?;
        Ok(Place::Mem { space: Space::Shared, offset: at, dynoff: None, ty, mstride: 0, row_major: false, vstride: 4, align: 16 })
    }

    /// One index of an access chain, as a value: a constant or a
    /// 32-bit register.
    fn index(&self, id: Id) -> Result<Val, String> {
        match self.get(id)?.as_slice() {
            [v @ (Val::Imm(_) | Val::V(_))] => Ok(*v),
            _ => Err("an access chain index that is not one integer".into()),
        }
    }

    /// `stride * index` added to a place's offset: a constant into the
    /// constant part, a run-time index into the run-time part.
    pub(super) fn step(&mut self, idx: Val, stride: u32, offset: &mut u32, dynoff: &mut Option<V>, align: &mut u32) {
        match idx {
            Val::Imm(i) => *offset = offset.wrapping_add(i.wrapping_mul(stride)),
            v => {
                let d = self.value();
                let c = dynoff.map(Val::V).unwrap_or(Val::Imm(0));
                self.ir.push(Ir::IMad { dst: d, a: v, b: Val::Imm(stride), c });
                *dynoff = Some(d);
                if stride != 0 {
                    *align = align_with(*align, stride);
                }
            }
        }
    }

    /// An access chain into memory, an array of buffers, or a compute
    /// system value vector.
    pub(super) fn mem_chain(&mut self, base: Place, indices: &[Id]) -> Result<Place, String> {
        let mut indices = indices;
        let base = match base {
            Place::BufferArray { set, binding, ty } => {
                let (first, rest) = indices.split_first().ok_or("an access chain into an array of buffers with no index")?;
                let i = self.index(*first)?;
                indices = rest;
                self.buffer_at(set, binding, Some(i), ty)?
            }
            Place::Builtin { which, comp: None } => {
                return match indices {
                    [i] => match self.index(*i)? {
                        Val::Imm(c) => Ok(Place::Builtin { which, comp: Some(c) }),
                        _ => Err("a dynamic index into a system value".into()),
                    },
                    _ => Err("an access chain into a system value".into()),
                };
            }
            p => p,
        };
        let Place::Mem { space, mut offset, mut dynoff, mut ty, mut mstride, mut row_major, mut vstride, mut align } = base else {
            return Err("an access chain not carried yet".into());
        };
        let shared = matches!(space, Space::Shared);
        for id in indices {
            let idx = self.index(*id)?;
            match self.m.types.get(&ty).cloned() {
                Some(Type::Struct { members }) => {
                    let Val::Imm(i) = idx else { return Err("a struct member chosen at run time".into()) };
                    if shared {
                        offset += self.natural_member(ty, i)?;
                    } else {
                        let d = self.m.member_decor.get(&(ty, i)).copied().unwrap_or_default();
                        offset += d.offset.ok_or("a storage buffer member without an offset")?;
                        if let Some(s) = d.matrix_stride {
                            mstride = s;
                            row_major = d.row_major;
                        }
                    }
                    ty = *members.get(i as usize).ok_or("a member past the end")?;
                }
                Some(Type::Array { element, .. }) | Some(Type::RuntimeArray { element }) => {
                    let stride = if shared {
                        let (s, a) = self.natural(element)?;
                        s.next_multiple_of(a)
                    } else {
                        self.m.decor.get(&ty).and_then(|d| d.array_stride).ok_or("a storage buffer array without a stride")?
                    };
                    self.step(idx, stride, &mut offset, &mut dynoff, &mut align);
                    ty = element;
                }
                Some(Type::Matrix { column, .. }) => {
                    if shared && mstride == 0 {
                        let (s, a) = self.natural(column)?;
                        mstride = s.next_multiple_of(a);
                    }
                    if row_major {
                        self.step(idx, 4, &mut offset, &mut dynoff, &mut align);
                        vstride = mstride;
                    } else {
                        self.step(idx, mstride, &mut offset, &mut dynoff, &mut align);
                    }
                    ty = column;
                }
                Some(Type::Vector { component, .. }) => {
                    self.step(idx, vstride, &mut offset, &mut dynoff, &mut align);
                    ty = component;
                }
                _ => return Err("an access chain into a memory type not carried yet".into()),
            }
        }
        Ok(Place::Mem { space, offset, dynoff, ty, mstride, row_major, vstride, align })
    }

    /// Where each 32-bit word of a value of type `ty` lies, in bytes from
    /// the value's start, in the order the compiler holds its words.
    fn mem_words(&self, ty: Id, mstride: u32, row_major: bool, vstride: u32, shared: bool) -> Result<Vec<u32>, String> {
        Ok(match self.m.types.get(&ty).cloned() {
            Some(Type::Float { width: 32 }) | Some(Type::Int { width: 32, .. }) => vec![0],
            Some(Type::Vector { component, count }) => {
                if self.mem_words(component, 0, false, 4, shared)? != [0] {
                    return Err("a vector in memory of components other than 32 bits".into());
                }
                (0..count).map(|k| k * vstride).collect()
            }
            Some(Type::Matrix { column, count }) => {
                let mstride = if mstride == 0 && shared {
                    let (s, a) = self.natural(column)?;
                    s.next_multiple_of(a)
                } else {
                    mstride
                };
                let mut out = Vec::new();
                for c in 0..count {
                    let (at, vs) = if row_major { (4 * c, mstride) } else { (mstride * c, 4) };
                    out.extend(self.mem_words(column, 0, false, vs, shared)?.into_iter().map(|w| at + w));
                }
                out
            }
            Some(Type::Array { element, length }) => {
                let n = *self.m.constants.get(&length).ok_or("an array of no constant length")?;
                let stride = if shared {
                    let (s, a) = self.natural(element)?;
                    s.next_multiple_of(a)
                } else {
                    self.m.decor.get(&ty).and_then(|d| d.array_stride).ok_or("a storage buffer array without a stride")?
                };
                let inner = self.mem_words(element, mstride, row_major, 4, shared)?;
                let mut out = Vec::new();
                for k in 0..n {
                    out.extend(inner.iter().map(|w| k * stride + w));
                }
                out
            }
            Some(Type::Bool) => return Err("a boolean in memory is not carried yet".into()),
            // A whole struct: its members' words one after another (the
            // order a struct value is held in, Module::components), each
            // at its member's offset - the Offset decoration in a buffer,
            // the natural layout in shared memory - with that member's
            // own matrix layout.
            Some(Type::Struct { members }) => {
                let mut out = Vec::new();
                for (i, member) in members.iter().enumerate() {
                    let i = i as u32;
                    let (at, ms, rm) = if shared {
                        (self.natural_member(ty, i)?, 0, false)
                    } else {
                        let d = self.m.member_decor.get(&(ty, i)).copied().unwrap_or_default();
                        (d.offset.ok_or("a storage buffer member without an offset")?,
                         d.matrix_stride.unwrap_or(0), d.row_major)
                    };
                    out.extend(self.mem_words(*member, ms, rm, 4, shared)?.into_iter().map(|w| at + w));
                }
                out
            }
            _ => return Err("a type in memory not carried yet (16 or 64 bits)".into()),
        })
    }

    /// The words cut into runs one instruction moves: consecutive bytes,
    /// four, two or one words as the run's alignment allows. (start, n).
    fn runs(words: &[u32], offset: u32, align: u32) -> Vec<(usize, usize)> {
        let mut out = Vec::new();
        let mut i = 0;
        while i < words.len() {
            let mut run = 1;
            while i + run < words.len() && run < 4 && words[i + run] == words[i] + 4 * run as u32 {
                run += 1;
            }
            let a = align_with(align, offset.wrapping_add(words[i]));
            let n = if run >= 4 && a >= 16 { 4 } else if run >= 2 && a >= 8 { 2 } else { 1 };
            out.push((i, n));
            i += n;
        }
        out
    }

    /// A storage buffer's address and range, and the run-time offset
    /// clamped to the range: (address pair, range, clamped offset).
    /// A place whose constant offset is past what an instruction's
    /// 24-bit offset holds has it moved into the run-time offset first.
    fn buffer(&mut self, space: Space, offset: &mut u32, dynoff: Option<V>, end: u32) -> Result<([V; 2], V, Option<V>), String> {
        let Space::Buffer { cb, desc, index, dynamic, .. } = space else { unreachable!() };
        let mut dynoff = dynoff;
        if offset.wrapping_add(end) >= 0x7f_ffff {
            let d = self.value();
            let c = dynoff.map(Val::V).unwrap_or(Val::Imm(0));
            self.ir.push(Ir::IMad { dst: d, a: Val::Imm(*offset), b: Val::Imm(1), c });
            dynoff = Some(d);
            *offset = 0;
        }
        // The element of an array of buffers: sixteen bytes further,
        // a register offset when chosen at run time.
        let (at, idx) = match index {
            None => (desc as u32, None),
            Some(Val::Imm(k)) => (desc as u32 + 16 * k, None),
            Some(i) => {
                let x = self.value();
                self.ir.push(Ir::IMad { dst: x, a: i, b: Val::Imm(16), c: Val::Imm(0) });
                (desc as u32, Some(Val::V(x)))
            }
        };
        if at + 12 > 65536 {
            return Err("a storage buffer descriptor past 64 KiB".into());
        }
        let base = [self.value(), self.value()];
        self.ir.push(Ir::Ldc { dst: base.to_vec(), cb, offset: at as u16, mem: Mem::B64, index: idx });
        let range = self.value();
        self.ir.push(Ir::Ldc { dst: vec![range], cb, offset: (at + 8) as u16, mem: Mem::B32, index: idx });
        let clamped = dynoff.map(|d| {
            let c = self.value();
            self.ir.push(Ir::IMnMx { dst: c, a: Val::V(d), b: Val::V(range), max: false, signed: false });
            c
        });
        // A dynamic buffer's offset moves the address, not the range.
        let mut total = clamped;
        if let Some((dcb, doff)) = dynamic {
            let (o, di) = match index {
                None => (doff as u32, None),
                Some(Val::Imm(k)) => (doff as u32 + 4 * k, None),
                Some(i) => {
                    let x = self.value();
                    self.ir.push(Ir::IMad { dst: x, a: i, b: Val::Imm(4), c: Val::Imm(0) });
                    (doff as u32, Some(Val::V(x)))
                }
            };
            if o >= 65536 {
                return Err("a dynamic offset past 64 KiB".into());
            }
            let w = self.value();
            self.ir.push(Ir::Ldc { dst: vec![w], cb: dcb, offset: o as u16, mem: Mem::B32, index: di });
            total = Some(match total {
                None => w,
                Some(t) => {
                    let s = self.value();
                    self.ir.push(Ir::IMad { dst: s, a: Val::V(t), b: Val::Imm(1), c: Val::V(w) });
                    s
                }
            });
        }
        let addr = match total {
            None => base,
            Some(t) => {
                let a = [self.value(), self.value()];
                self.ir.push(Ir::IMadWide { dst: a, a: t, b: Val::Imm(1), c: base });
                a
            }
        };
        Ok((addr, range, clamped))
    }

    /// Whether bytes `at..at + bytes` past the (clamped) run-time offset
    /// lie in the range: a predicate value.
    fn in_bounds(&mut self, range: V, dynoff: Option<V>, at: u32, bytes: u32) -> (V, bool) {
        let end = at + bytes - 1;
        let p = self.value();
        self.preds.insert(p);
        match dynoff {
            None => self.ir.push(Ir::SetP { dst: p, a: Val::V(range), b: Val::Imm(end), cmp: Cmp::I(ICmp::Gt, false) }),
            // The room left past the clamped offset - range - d, which
            // cannot wrap: d is clamped to the range - against the end:
            // d + end < range as range - d > end. The room is the same
            // value for every field read through the same offset, so
            // value numbering makes it once and each field is one
            // comparison, not an add and a comparison (223 of each in
            // HDRP's lighting grid, 2026-12-27).
            Some(d) => {
                let room = self.value();
                self.ir.push(Ir::IMad { dst: room, a: Val::V(d), b: Val::Imm(0xffff_ffff), c: Val::V(range) });
                self.ir.push(Ir::SetP { dst: p, a: Val::V(room), b: Val::Imm(end), cmp: Cmp::I(ICmp::Gt, false) });
            }
        }
        (p, false)
    }

    /// A load from memory.
    pub(super) fn load_mem(&mut self, p: Place) -> Result<Vec<Val>, String> {
        let Place::Mem { space, mut offset, dynoff, ty, mstride, row_major, vstride, align } = p else { unreachable!() };
        let shared = matches!(space, Space::Shared);
        let words = self.mem_words(ty, mstride, row_major, vstride, shared)?;
        let end = words.iter().max().copied().unwrap_or(0) + 4;
        let mut out = Vec::new();
        if shared {
            for (i, n) in Self::runs(&words, offset, align) {
                let dst: Vec<V> = (0..n).map(|_| self.value()).collect();
                self.ir.push(Ir::Lds { dst: dst.clone(), addr: dynoff, offset: offset.wrapping_add(words[i]) as i32 });
                out.extend(dst.into_iter().map(Val::V));
            }
            return Ok(out);
        }
        let (addr, range, clamped) = self.buffer(space, &mut offset, dynoff, end)?;
        for (i, n) in Self::runs(&words, offset, align) {
            let at = offset + words[i];
            let pred = self.in_bounds(range, clamped, at, 4 * n as u32);
            let dst: Vec<V> = (0..n).map(|_| self.value()).collect();
            let fixed = matches!(space, Space::Buffer { uniform: true, .. });
            self.ir.push(Ir::Ldg { dst: dst.clone(), addr, offset: at as i32, pred: Some(pred), fixed });
            out.extend(dst.into_iter().map(Val::V));
        }
        Ok(out)
    }

    /// A store to memory.
    pub(super) fn store_mem(&mut self, p: Place, vals: Vec<Val>) -> Result<(), String> {
        let Place::Mem { space, mut offset, dynoff, ty, mstride, row_major, vstride, align } = p else { unreachable!() };
        let shared = matches!(space, Space::Shared);
        let words = self.mem_words(ty, mstride, row_major, vstride, shared)?;
        if words.len() != vals.len() {
            return Err("a store of the wrong size to memory".into());
        }
        let vals: Vec<Val> = vals.into_iter().map(|v| self.plain(v)).collect();
        let end = words.iter().max().copied().unwrap_or(0) + 4;
        if shared {
            for (i, n) in Self::runs(&words, offset, align) {
                self.ir.push(Ir::Sts { addr: dynoff, offset: offset.wrapping_add(words[i]) as i32, vals: vals[i..i + n].to_vec() });
            }
            return Ok(());
        }
        let (addr, range, clamped) = self.buffer(space, &mut offset, dynoff, end)?;
        for (i, n) in Self::runs(&words, offset, align) {
            let at = offset + words[i];
            let pred = self.in_bounds(range, clamped, at, 4 * n as u32);
            self.ir.push(Ir::Stg { addr, offset: at as i32, vals: vals[i..i + n].to_vec(), pred: Some(pred) });
        }
        Ok(())
    }

    /// A compute system value, whole or one component.
    pub(super) fn load_builtin(&mut self, which: u32, comp: Option<u32>) -> Result<Vec<Val>, String> {
        use builtin::*;
        // A pixel shader's are its sample's (compile/sample.rs).
        if self.stage == Stage::Fragment {
            return self.load_sample(which, comp);
        }
        if self.stage != Stage::Compute {
            return Err(format!("system value {which} outside a compute shader is not compiled yet"));
        }
        let scalar = matches!(which, LOCAL_INVOCATION_INDEX | SUBGROUP_SIZE | SUBGROUP_LOCAL_INVOCATION_ID);
        let comps: Vec<u32> = match comp {
            Some(c) if c < 3 && !scalar => vec![c],
            Some(_) => return Err("a component past a system value's end".into()),
            None if scalar => vec![0],
            None => vec![0, 1, 2],
        };
        let size = self.m.local_size;
        let mut out = Vec::new();
        for c in comps {
            out.push(match which {
                LOCAL_INVOCATION_ID => self.s2r(sr::TID_X + c as u8),
                WORKGROUP_ID => self.s2r(sr::CTAID_X + c as u8),
                SUBGROUP_LOCAL_INVOCATION_ID => self.s2r(sr::LANE_ID),
                SUBGROUP_SIZE => Val::Imm(32),
                NUM_WORKGROUPS => {
                    let (cb, _) = (self.bind)(0, 0, Kind::Push).ok_or("group counts the pipeline layout has no room for")?;
                    let d = self.value();
                    self.ir.push(Ir::Ldc { dst: vec![d], cb, offset: NUM_WORKGROUPS_AT + 4 * c as u16, mem: Mem::B32, index: None });
                    Val::V(d)
                }
                GLOBAL_INVOCATION_ID => {
                    let group = self.s2r(sr::CTAID_X + c as u8);
                    let local = self.s2r(sr::TID_X + c as u8);
                    let d = self.value();
                    self.ir.push(Ir::IMad { dst: d, a: group, b: Val::Imm(size[c as usize]), c: local });
                    Val::V(d)
                }
                // x + X (y + Y z), the parts a size of one leaves out.
                LOCAL_INVOCATION_INDEX => {
                    let x = self.s2r(sr::TID_X);
                    let mut acc: Option<Val> = None;
                    if size[2] > 1 {
                        acc = Some(self.s2r(sr::TID_Z));
                    }
                    if size[1] > 1 || acc.is_some() {
                        let y = self.s2r(sr::TID_Y);
                        acc = Some(match acc {
                            None => y,
                            Some(z) => {
                                let d = self.value();
                                self.ir.push(Ir::IMad { dst: d, a: z, b: Val::Imm(size[1]), c: y });
                                Val::V(d)
                            }
                        });
                    }
                    match acc {
                        None => x,
                        Some(yz) => {
                            let d = self.value();
                            self.ir.push(Ir::IMad { dst: d, a: yz, b: Val::Imm(size[0]), c: x });
                            Val::V(d)
                        }
                    }
                }
                other => return Err(format!("compute system value {other} is not compiled yet")),
            });
        }
        Ok(out)
    }

    fn s2r(&mut self, r: u8) -> Val {
        let d = self.value();
        self.ir.push(Ir::S2R { dst: d, sr: r });
        Val::V(d)
    }

    /// A constant operand (a scope or memory semantics id).
    fn constant(&self, id: Id) -> Result<u32, String> {
        match self.get(id)?.as_slice() {
            [Val::Imm(k)] => Ok(*k),
            _ => Err("a scope or semantics that is not a constant".into()),
        }
    }

    /// A memory barrier as its semantics ask, around an execution
    /// barrier if `bar`.
    fn barrier(&mut self, bar: bool, scope: u32, semantics: u32) -> Result<(), String> {
        const GLOBAL: u32 = 0x40 | 0x200 | 0x800; // uniform, cross-workgroup, image
        const SHARED: u32 = 0x100;
        let global = semantics & GLOBAL != 0;
        let ordered = semantics & 0x1e != 0 && semantics & (GLOBAL | SHARED) != 0;
        let release = semantics & (0x4 | 0x8 | 0x10) != 0;
        let acquire = semantics & (0x2 | 0x8 | 0x10) != 0;
        if ordered && global && release {
            self.ir.push(Ir::CCtl { op: 7 });
        }
        if bar {
            if self.stage != Stage::Compute {
                return Err("a workgroup barrier outside a compute shader".into());
            }
            self.barrier = true;
            self.ir.push(Ir::Bar);
        }
        if ordered {
            // SPIR-V scopes: 0 cross-device, 1 device, 2 workgroup, 3
            // subgroup, 4 invocation, 5 queue family.
            let s = match scope {
                3 | 4 => Scope::Cta,
                2 if !global => Scope::Cta,
                _ => Scope::Gpu,
            };
            self.ir.push(Ir::MemBar { scope: s, pred: None });
            if global && acquire {
                self.ir.push(Ir::CCtl { op: 4 });
            }
        }
        Ok(())
    }

    /// The instructions this file lowers that are not loads, stores or
    /// access chains: OpArrayLength, barriers, atomics.
    pub(super) fn memory_inst(&mut self, inst: &Inst) -> Result<(), String> {
        let w = &inst.words;
        match inst.opcode {
            // The elements of a buffer's runtime array: what of the range
            // lies past the array's start, over its stride, never less
            // than none.
            68 => {
                let p = self.place(w[3])?;
                let Place::Mem { space: space @ Space::Buffer { .. }, mut offset, dynoff, ty, .. } = p else {
                    return Err("an array length of something not a storage buffer".into());
                };
                let Some(Type::Struct { members }) = self.m.types.get(&ty).cloned() else {
                    return Err("an array length of something not a struct".into());
                };
                let member = w[4];
                let arr = *members.get(member as usize).ok_or("a member past the end")?;
                let start = offset + self.m.member_decor.get(&(ty, member)).and_then(|d| d.offset).ok_or("a member without an offset")?;
                let stride = self.m.decor.get(&arr).and_then(|d| d.array_stride).ok_or("a runtime array without a stride")?;
                if dynoff.is_some() {
                    return Err("an array length through a run-time offset".into());
                }
                let (_, range, _) = self.buffer(space, &mut offset, None, 0)?;
                // max(range, start) - start, then the division.
                let m = self.value();
                self.ir.push(Ir::IMnMx { dst: m, a: Val::V(range), b: Val::Imm(start), max: true, signed: false });
                let left = self.value();
                self.ir.push(Ir::IMad { dst: left, a: Val::V(m), b: Val::Imm(1), c: Val::Imm(start.wrapping_neg()) });
                if !stride.is_power_of_two() {
                    return Err("an array length with a stride that is not a power of two is not compiled yet".into());
                }
                let k = stride.trailing_zeros() as u8;
                let r = if k == 0 {
                    Val::V(left)
                } else {
                    let d = self.value();
                    self.ir.push(Ir::Shf { dst: d, x: left, by: k, right: true, signed: false });
                    Val::V(d)
                };
                self.set_values(w[2], vec![r]);
            }
            // OpControlBarrier: execution, memory scope, semantics.
            224 => {
                let exec = self.constant(w[1])?;
                let (scope, sem) = (self.constant(w[2])?, self.constant(w[3])?);
                // A subgroup's threads run together here: only a
                // workgroup barrier waits.
                self.barrier(exec == 2, scope, sem)?;
            }
            // OpMemoryBarrier: memory scope, semantics.
            225 => {
                let (scope, sem) = (self.constant(w[1])?, self.constant(w[2])?);
                self.barrier(false, scope, sem)?;
            }
            // OpAtomicLoad and OpAtomicStore: plain accesses - every
            // memory access here is already strong at GPU scope.
            // Any of them on a texel of a storage image: the surface
            // instructions (compile/image.rs).
            227 | 229 | 230 | 232..=242 | 6035 if matches!(self.place(w[3]), Ok(Place::Texel { .. })) => {
                let p = self.place(w[3])?;
                self.texel_atomic(inst, p)?;
            }
            228 if matches!(self.place(w[1]), Ok(Place::Texel { .. })) => {
                let p = self.place(w[1])?;
                self.texel_atomic(inst, p)?;
            }
            227 => {
                let p = self.place(w[3])?;
                let v = self.load(p)?;
                self.set_values(w[2], v);
            }
            228 => {
                let p = self.place(w[1])?;
                let v = self.get(w[4])?;
                self.store(p, v)?;
            }
            229 | 230 | 232..=242 | 6035 => self.atomic(inst)?,
            other => return Err(format!("opcode {other} is not compiled yet")),
        }
        Ok(())
    }

    /// An atomic read-modify-write on one 32-bit word of memory.
    fn atomic(&mut self, inst: &Inst) -> Result<(), String> {
        let w = &inst.words;
        let p = self.place(w[3])?;
        let Place::Mem { space, mut offset, dynoff, ty, .. } = p else {
            return Err("an atomic on something not in memory".into());
        };
        let signed = matches!(self.m.types.get(&ty), Some(Type::Int { signed: true, .. }));
        let int = if signed { AtomTy::I32 } else { AtomTy::U32 };
        let value = |l: &Self, k: usize| -> Result<Val, String> {
            match l.get(w[k])?.as_slice() {
                [v] => Ok(*v),
                _ => Err("an atomic on more than one word".into()),
            }
        };
        let (op, aty, data, cmp) = match inst.opcode {
            229 => (Atom::Exch, AtomTy::U32, value(self, 6)?, None),
            230 => (Atom::CmpExch, AtomTy::U32, value(self, 7)?, Some(value(self, 8)?)),
            232 => (Atom::Add, AtomTy::U32, Val::Imm(1), None),
            233 => (Atom::Add, AtomTy::U32, Val::Imm(u32::MAX), None),
            234 => (Atom::Add, AtomTy::U32, value(self, 6)?, None),
            235 => {
                let v = match value(self, 6)? {
                    Val::Imm(k) => Val::Imm(k.wrapping_neg()),
                    v => {
                        let d = self.value();
                        self.ir.push(Ir::IMad { dst: d, a: v, b: Val::Imm(u32::MAX), c: Val::Imm(0) });
                        Val::V(d)
                    }
                };
                (Atom::Add, AtomTy::U32, v, None)
            }
            236 => (Atom::Min, AtomTy::I32, value(self, 6)?, None),
            237 => (Atom::Min, AtomTy::U32, value(self, 6)?, None),
            238 => (Atom::Max, AtomTy::I32, value(self, 6)?, None),
            239 => (Atom::Max, AtomTy::U32, value(self, 6)?, None),
            240 => (Atom::And, int, value(self, 6)?, None),
            241 => (Atom::Or, int, value(self, 6)?, None),
            242 => (Atom::Xor, int, value(self, 6)?, None),
            _ => (Atom::Add, AtomTy::F32, value(self, 6)?, None), // OpAtomicFAddEXT
        };
        if matches!(self.mem_words(ty, 0, false, 4, true)?.as_slice(), [0]) {
            // one 32-bit word: fine
        } else {
            return Err("an atomic on more than one word".into());
        }
        let data = self.plain(data);
        let dst = self.value();
        match space {
            Space::Shared => {
                self.ir.push(Ir::AtomS { dst, addr: dynoff, offset: offset as i32, data, cmp, op, ty: aty });
            }
            Space::Buffer { .. } => {
                let (addr, range, clamped) = self.buffer(space, &mut offset, dynoff, 4)?;
                let pred = self.in_bounds(range, clamped, offset, 4);
                self.ir.push(Ir::AtomG { dst, addr, offset: offset as i32, data, cmp, op, ty: aty, pred: Some(pred) });
            }
        }
        self.set_values(w[2], vec![Val::V(dst)]);
        Ok(())
    }
}

impl Alloc {
    /// Values in a run of consecutive registers aligned as a vector
    /// operand must be - where they already sit if they do, else moved
    /// into fresh ones, returned to be given back after.
    pub(super) fn run_of(&mut self, vals: &[Val]) -> Result<(u8, Vec<u8>), String> {
        let n = vals.len();
        if let Val::V(x) = vals[0] {
            let b = self.reg[&x];
            if (b as usize).is_multiple_of(n.next_power_of_two())
                && (0..n).all(|k| matches!(vals[k], Val::V(y) if self.reg[&y] == b + k as u8))
            {
                return Ok((b, Vec::new()));
            }
        }
        let b = self.take(n)?;
        for (k, v) in vals.iter().enumerate() {
            let s = self.src(*v);
            self.out.push(Op::Mov { dst: b + k as u8, src: s });
        }
        Ok((b, (b..b + n as u8).collect()))
    }

    /// One value in a register: a constant moved into a fresh one
    /// (zero is RZ).
    fn reg_of(&mut self, v: Val, temps: &mut Vec<u8>) -> Result<u8, String> {
        match v {
            Val::V(x) => Ok(self.reg[&x]),
            Val::Imm(0) => Ok(255),
            other => {
                let r = self.take(1)?;
                let s = self.src(other);
                self.out.push(Op::Mov { dst: r, src: s });
                temps.push(r);
                Ok(r)
            }
        }
    }

    /// Registers given back, and results nothing reads freed at once.
    pub(super) fn done(&mut self, temps: Vec<u8>, dst: &[V]) {
        for r in temps {
            self.used[r as usize] = false;
        }
        for v in dst {
            if !self.last_use.contains_key(v) {
                self.free(*v);
            }
        }
    }

    /// The memory, system-register and barrier operations, allocated.
    pub(super) fn memory(&mut self, at: usize, i: &Ir) -> Result<(), String> {
        let mut temps = Vec::new();
        match i {
            Ir::Ldg { dst, addr, offset, pred, .. } => {
                let (a, t) = self.run_of(&[Val::V(addr[0]), Val::V(addr[1])])?;
                temps.extend(t);
                let p = pred.map(|(p, n)| (self.pred_reg(p), n));
                let base = self.take(dst.len())?;
                for (k, v) in dst.iter().enumerate() {
                    self.assign(*v, base + k as u8);
                }
                self.out.push(Op::Ldg { dst: base, addr: a, offset: *offset, mem: mem_of(dst.len()), pred: p,
                                        constant: self.constant_loads });
                self.done(temps, dst);
            }
            Ir::Stg { addr, offset, vals, pred } => {
                let (a, t) = self.run_of(&[Val::V(addr[0]), Val::V(addr[1])])?;
                temps.extend(t);
                let (d, t) = self.run_of(vals)?;
                temps.extend(t);
                let g = pred.map(|(p, n)| (self.pred_reg(p), n));
                self.out.push(Op::Stg { addr: a, offset: *offset, data: d, mem: mem_of(vals.len()), guard: g });
                self.done(temps, &[]);
            }
            Ir::AtomG { dst, addr, offset, data, cmp, op, ty, pred } => {
                let (a, t) = self.run_of(&[Val::V(addr[0]), Val::V(addr[1])])?;
                temps.extend(t);
                let d = self.reg_of(*data, &mut temps)?;
                let c = match cmp { Some(c) => Some(self.reg_of(*c, &mut temps)?), None => None };
                let g = pred.map(|(p, n)| (self.pred_reg(p), n));
                // Out of bounds the atomic does not happen: its result
                // is zero, written first.
                let r = if self.last_use.contains_key(dst) {
                    let r = self.take(1)?;
                    self.assign(*dst, r);
                    if g.is_some() {
                        self.out.push(Op::Mov { dst: r, src: Src::Zero });
                    }
                    r
                } else {
                    255
                };
                self.out.push(Op::AtomG { dst: r, addr: a, offset: *offset, data: d, cmp: c, op: *op, ty: *ty, guard: g });
                self.done(temps, &[]);
            }
            Ir::Lds { dst, addr, offset } => {
                let a = addr.map(|x| self.reg[&x]).unwrap_or(255);
                let base = self.take(dst.len())?;
                for (k, v) in dst.iter().enumerate() {
                    self.assign(*v, base + k as u8);
                }
                self.out.push(Op::Lds { dst: base, addr: a, offset: *offset, mem: mem_of(dst.len()) });
                self.done(temps, dst);
            }
            Ir::Sts { addr, offset, vals } => {
                let a = addr.map(|x| self.reg[&x]).unwrap_or(255);
                let (d, t) = self.run_of(vals)?;
                temps.extend(t);
                self.out.push(Op::Sts { addr: a, offset: *offset, data: d, mem: mem_of(vals.len()) });
                self.done(temps, &[]);
            }
            Ir::AtomS { dst, addr, offset, data, cmp, op, ty } => {
                let a = addr.map(|x| self.reg[&x]).unwrap_or(255);
                let d = self.reg_of(*data, &mut temps)?;
                let c = match cmp { Some(c) => Some(self.reg_of(*c, &mut temps)?), None => None };
                let r = if self.last_use.contains_key(dst) {
                    let r = self.take(1)?;
                    self.assign(*dst, r);
                    r
                } else {
                    255
                };
                self.out.push(Op::AtomS { dst: r, addr: a, offset: *offset, data: d, cmp: c, op: *op, ty: *ty });
                self.done(temps, &[]);
            }
            Ir::S2R { dst, sr } => {
                let r = self.take(1)?;
                self.assign(*dst, r);
                self.out.push(Op::S2R { dst: r, sr: *sr });
                self.done(temps, &[*dst]);
            }
            Ir::IMadWide { dst, a, b, c } => {
                let sa = self.src(Val::V(*a));
                let sb = self.src(*b);
                let (cr, t) = self.run_of(&[Val::V(c[0]), Val::V(c[1])])?;
                temps.extend(t);
                for r in temps.drain(..) {
                    self.used[r as usize] = false;
                }
                self.release_dead(at, &uses(i));
                let r = self.take(2)?;
                self.assign(dst[0], r);
                self.assign(dst[1], r + 1);
                self.out.push(Op::IMadWide { dst: r, a: sa, b: sb, c: cr, signed: false });
            }
            Ir::Bar => self.out.push(Op::Bar),
            Ir::MemBar { scope, pred } => {
                let g = pred.map(|(p, n)| (self.pred_reg(p), n));
                self.out.push(Op::MemBar { scope: *scope, guard: g });
            }
            Ir::CCtl { op } => self.out.push(Op::CCtl { op: *op }),
            _ => unreachable!(),
        }
        Ok(())
    }
}
