//! Images a shader reads and writes by texel rather than samples:
//! storage images, storage texel buffers, uniform texel buffers - and
//! the atomics on any of the storage ones.
//!
//! **Descriptors.** Each is one word of its descriptor set, like a
//! sampled image's: the index of a texture header in the device's pool
//! (the driver's `image::storage_header` for a storage view, its
//! `BufferView` for a texel buffer). The word is the instruction's handle
//! as it is: the surface instructions take a header index alone, with no
//! sampler above it (NVK's nvk_storage_image_descriptor and
//! nvk_buffer_view_descriptor are the same twenty bits).
//!
//! **Storage images and storage texel buffers** are read with SULD.D,
//! written with SUST.D and changed with SUATOM - the forms NAK emits for
//! bindless_image_load, _store and _atomic on SM70 and later. The
//! surface unit converts by the header's format, so a shader needs no
//! format of its own (Unknown is how DXVK declares a typed UAV); a load
//! asks for all four components and gets the format's with zero, zero,
//! one after them - NAK shrinks a load only when the format is known and
//! the alpha unread, which changes the cost, not the values. A store
//! writes the texel's components, trimmed to the format's when the
//! shader names one (NAK's shrink_image_store), as one, two or four
//! registers. Out of bounds a load reads zeros and a store or atomic
//! does nothing: the hardware bounds-checks against the header, which
//! for a buffer view is its element count. Coordinates are integers,
//! the layer last; a cube or cube array is a 2D array of faces (the
//! driver's storage header is one), so SPIR-V's face-and-layer index is
//! the layer. Every access is strong at GPU scope (NAK's MemOrder for
//! images it does not know to be read-only), so a memory barrier needs
//! only MEMBAR to order them; the L1 never holds them stale.
//!
//! **Atomics** go through OpImageTexelPointer, which only names a texel:
//! the atomic that uses the pointer is SUATOM on it, CAS taking the
//! comparand and the new value as a pair (NAK's AtomCmpSrc::Packed, the
//! comparand first as nir_intrinsic_image_atomic_swap has it). 32-bit
//! integers only, as the formats offering atomics are.
//!
//! **Uniform texel buffers** are fetched with TLD of a 1D texture at
//! level zero - NAK's TexDim::_1D for GLSL_SAMPLER_DIM_BUF - the header
//! being ONE_D_BUFFER. A texel buffer's size and a storage image's are
//! TXQ's, as for sampled images.

use super::*;

/// What an image binding is to the instructions that use it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum ImageKind {
    /// An image sampled through a sampler, of a texture's shape.
    Sampled(TexDim),
    /// A multisampled image, 2D or a 2D array: a fetch names the sample
    /// it reads, a query its size or its sample count.
    Multisampled(TexDim),
    /// A uniform texel buffer (Dim Buffer, Sampled 1).
    TexelBuffer,
    /// A storage image or a storage texel buffer: its shape to the
    /// surface instructions, whether it is a cube (arrayed or not), its
    /// component type, and its format's component count (0: the shader
    /// names no format).
    Storage { dim: SuDim, cube: Option<bool>, ty: Comp, comps: u8 },
}

/// A storage image's component type.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Comp {
    Uint,
    Int,
    Float,
}

/// The components a SPIR-V image format has (the Image Format enum):
/// one for R*, two for Rg*, four for the rest - R11fG11fB10f's three
/// stored as four; 0 for Unknown.
fn format_comps(format: u32) -> u8 {
    match format {
        0 => 0,
        3 | 9 | 14 | 15 | 19 | 20 | 24 | 28 | 29 | 33 | 38 | 39 | 40 | 41 => 1,
        6 | 7 | 12 | 13 | 17 | 18 | 25 | 26 | 27 | 35 | 36 | 37 => 2,
        _ => 4,
    }
}

impl Lower<'_> {
    /// What an image type is: sampled (its texture shape, and whether it
    /// is multisampled), a uniform texel buffer, or a storage image or
    /// buffer - never a multisampled one of those.
    pub(super) fn image_kind(&self, image: Id) -> Result<ImageKind, String> {
        let Some(Type::Image { dim, arrayed, ms, sampled, format, component, .. }) = self.m.types.get(&image).cloned()
        else {
            return Err("an image of a type that is not an image".into());
        };
        if ms && (sampled == 2 || dim == 6) {
            return Err("a multisampled storage image or subpass input is not compiled".into());
        }
        if dim == 6 {
            return Err("a subpass input (input attachment) is not compiled".into());
        }
        if sampled != 2 {
            if dim == 5 {
                return Ok(ImageKind::TexelBuffer);
            }
            let (shape, ms) = self.image_shape(image)?;
            return Ok(if ms { ImageKind::Multisampled(shape) } else { ImageKind::Sampled(shape) });
        }
        let ty = match self.m.types.get(&component) {
            Some(Type::Int { signed: true, .. }) => Comp::Int,
            Some(Type::Int { .. }) => Comp::Uint,
            Some(Type::Float { .. }) => Comp::Float,
            _ => return Err("a storage image of a component type not carried".into()),
        };
        let (su, cube) = match (dim, arrayed) {
            (0, false) => (SuDim::D1, None),
            (0, true) => (SuDim::Array1, None),
            (1, false) => (SuDim::D2, None),
            (1, true) => (SuDim::Array2, None),
            (2, false) => (SuDim::D3, None),
            (3, a) => (SuDim::Array2, Some(a)),
            (5, false) => (SuDim::Buffer, None),
            _ => return Err(format!("a storage image of dimension {dim}{} is not compiled",
                                    if arrayed { " arrayed" } else { "" })),
        };
        if matches!(format, 40 | 41) {
            return Err("a 64-bit storage image is not compiled".into());
        }
        Ok(ImageKind::Storage { dim: su, cube, ty, comps: format_comps(format) })
    }

    /// A loaded storage image: its descriptor word and kind.
    fn storage_of(&self, id: Id) -> Result<(Word, SuDim, Comp, u8), String> {
        match self.parts.get(&id) {
            Some((word, Some(ImageKind::Storage { dim, ty, comps, .. }))) => Ok((*word, *dim, *ty, *comps)),
            _ => Err("a storage access to an image that is not a loaded storage image".into()),
        }
    }

    /// The image operands of a read or write from word `at`: the memory
    /// model's (NonPrivateTexel, VolatileTexel, MakeTexelAvailable and
    /// Visible with their scope) and SignExtend/ZeroExtend change
    /// nothing here - every access is strong at GPU scope, and the
    /// surface unit extends by the format. Anything else is refused.
    fn storage_operands(&self, w: &[u32], at: usize) -> Result<(), String> {
        let Some(&mask) = w.get(at) else { return Ok(()) };
        let allowed = 0x100 | 0x200 | 0x400 | 0x800 | 0x1000 | 0x2000;
        if mask & !allowed != 0 {
            return Err(format!("image operands {mask:#x} on a storage access are not compiled"));
        }
        Ok(())
    }

    /// The coordinate registers of a storage access: the first as many
    /// integer components as the shape takes.
    fn su_coords(&mut self, id: Id, dim: SuDim) -> Result<Vec<Val>, String> {
        let all = self.get(id)?;
        let n = dim.coords() as usize;
        if all.len() < n {
            return Err("a storage image coordinate with too few components".into());
        }
        Ok(all[..n].iter().map(|c| self.plain(*c)).collect())
    }

    /// A descriptor word as the instruction's handle register.
    fn handle(&mut self, word: Word) -> Result<V, String> {
        let t = self.word(word)?;
        Ok(self.int_reg(t))
    }

    /// OpImageRead: SULD.D of all four components, the result the first
    /// as many as its type has.
    pub(super) fn storage_read(&mut self, w: &[u32]) -> Result<(), String> {
        let (word, dim, _, _) = self.storage_of(w[3])?;
        self.storage_operands(w, 5)?;
        let coord = self.su_coords(w[4], dim)?;
        let handle = self.handle(word)?;
        let dst: Vec<V> = (0..4).map(|_| self.value()).collect();
        self.ir.push(Ir::Su { op: SuOp::Ld { mask: 0xf }, dst: dst.clone(), coord, data: Vec::new(), handle, dim });
        let wanted = self.m.components(w[1]).unwrap_or(1).clamp(1, 4) as usize;
        self.set_values(w[2], dst[..wanted].iter().map(|v| Val::V(*v)).collect());
        self.types.insert(w[2], w[1]);
        Ok(())
    }

    /// OpImageWrite: SUST.D of the texel's components - trimmed to the
    /// format's when the image names one - as one, two or four
    /// registers, a three-component texel padded with a zero.
    pub(super) fn storage_write(&mut self, w: &[u32]) -> Result<(), String> {
        let (word, dim, _, comps) = self.storage_of(w[1])?;
        self.storage_operands(w, 4)?;
        let coord = self.su_coords(w[2], dim)?;
        let mut data: Vec<Val> = self.get(w[3])?.iter().map(|v| self.plain(*v)).collect();
        if data.is_empty() || data.len() > 4 {
            return Err("a texel of no or more than four components".into());
        }
        if comps != 0 && (comps as usize) < data.len() {
            data.truncate(comps as usize);
        }
        while !matches!(data.len(), 1 | 2 | 4) {
            data.push(Val::Imm(0));
        }
        let mask = (1u8 << data.len()) - 1;
        let handle = self.handle(word)?;
        self.ir.push(Ir::Su { op: SuOp::St { mask }, dst: Vec::new(), coord, data, handle, dim });
        Ok(())
    }

    /// OpImageTexelPointer: a place naming one texel of a storage image,
    /// for the atomic that uses it. The image operand is the variable
    /// (or access chain) itself, not a loaded image. The sample must be
    /// zero (no multisampled storage here).
    pub(super) fn texel_pointer(&mut self, w: &[u32]) -> Result<(), String> {
        let Place::Part { set, binding, dim: Some(ImageKind::Storage { dim, ty, .. }), index } = self.place(w[3])? else {
            return Err("a texel pointer into something not a storage image".into());
        };
        let (cb, offset) = (self.bind)(set, binding, Kind::Texture).ok_or_else(|| {
            format!("descriptor set {set} binding {binding} is not in the pipeline layout")
        })?;
        let c = self.su_coords(w[4], dim)?;
        let mut coord = [Val::Imm(0); 3];
        coord[..c.len()].copy_from_slice(&c);
        self.places.insert(w[2], Place::Texel { word: Word { cb, offset, index }, dim, coord, ty });
        Ok(())
    }

    /// An atomic on a texel pointer (opcodes as `memory_inst`'s): SUATOM,
    /// or for an atomic load or store SULD or SUST of the one component.
    pub(super) fn texel_atomic(&mut self, inst: &Inst, p: Place) -> Result<(), String> {
        let Place::Texel { word, dim, coord, ty } = p else { unreachable!() };
        let w = &inst.words;
        let coord = coord[..dim.coords() as usize].to_vec();
        let value = |l: &mut Self, k: usize| -> Result<Val, String> {
            match l.get(w[k])?.as_slice() {
                [v] => Ok(l.plain(*v)),
                _ => Err("an image atomic on more than one component".into()),
            }
        };
        let handle = self.handle(word)?;
        if inst.opcode == 228 {
            let v = value(self, 4)?;
            self.ir.push(Ir::Su { op: SuOp::St { mask: 1 }, dst: Vec::new(), coord, data: vec![v], handle, dim });
            return Ok(());
        }
        if inst.opcode == 227 {
            let d = self.value();
            self.ir.push(Ir::Su { op: SuOp::Ld { mask: 1 }, dst: vec![d], coord, data: Vec::new(), handle, dim });
            self.set_values(w[2], vec![Val::V(d)]);
            return Ok(());
        }
        let (op, aty, data) = match inst.opcode {
            229 => (Atom::Exch, AtomTy::U32, vec![value(self, 6)?]),
            // Comparand (w[8]) first, then the new value (w[7]).
            230 => (Atom::CmpExch, AtomTy::U32, vec![value(self, 8)?, value(self, 7)?]),
            232 => (Atom::Add, AtomTy::U32, vec![Val::Imm(1)]),
            233 => (Atom::Add, AtomTy::U32, vec![Val::Imm(u32::MAX)]),
            234 => (Atom::Add, AtomTy::U32, vec![value(self, 6)?]),
            235 => {
                let v = match value(self, 6)? {
                    Val::Imm(k) => Val::Imm(k.wrapping_neg()),
                    v => {
                        let d = self.value();
                        self.ir.push(Ir::IMad { dst: d, a: v, b: Val::Imm(u32::MAX), c: Val::Imm(0) });
                        Val::V(d)
                    }
                };
                (Atom::Add, AtomTy::U32, vec![v])
            }
            // Bitwise ops and adds are U32 whatever the image's sign, as
            // NAK's get_atomic_type has them; only min and max differ.
            236 => (Atom::Min, AtomTy::I32, vec![value(self, 6)?]),
            237 => (Atom::Min, AtomTy::U32, vec![value(self, 6)?]),
            238 => (Atom::Max, AtomTy::I32, vec![value(self, 6)?]),
            239 => (Atom::Max, AtomTy::U32, vec![value(self, 6)?]),
            240 => (Atom::And, AtomTy::U32, vec![value(self, 6)?]),
            241 => (Atom::Or, AtomTy::U32, vec![value(self, 6)?]),
            242 => (Atom::Xor, AtomTy::U32, vec![value(self, 6)?]),
            _ => return Err("a float atomic on an image is not compiled".into()),
        };
        if ty == Comp::Float && op != Atom::Exch && op != Atom::CmpExch {
            return Err("an integer atomic on a float image".into());
        }
        let d = self.value();
        self.ir.push(Ir::Su { op: SuOp::Atom { op, ty: aty }, dst: vec![d], coord, data, handle, dim });
        self.set_values(w[2], vec![Val::V(d)]);
        Ok(())
    }

    /// OpImageFetch of a uniform texel buffer: TLD of a 1D texture at
    /// level zero, the coordinate alone in the first vector and the
    /// handle in the second.
    pub(super) fn buffer_fetch(&mut self, w: &[u32], word: Word) -> Result<(), String> {
        let o = self.image_operands(w, 5)?;
        if o.bias.is_some() || o.grad.is_some() || o.lod.is_some() || o.offset.is_some() {
            return Err("a texel buffer fetch with a level, bias, gradients or offsets".into());
        }
        let x = *self.get(w[4])?.first().ok_or("a texel buffer fetch with no coordinate")?;
        let h = self.handle(word)?;
        let dst = self.tex(TexOp::Tld, vec![x], vec![Val::V(h)], None, TexDim::D1, 1, false, false, 0xf)?;
        let wanted = self.m.components(w[1]).unwrap_or(4).clamp(1, 4) as usize;
        self.set_values(w[2], dst[..wanted].iter().map(|v| Val::V(*v)).collect());
        Ok(())
    }

    /// OpImageQuerySize of a texel buffer or a storage image: TXQ's
    /// dimensions at level 0 of what the header names - a buffer's
    /// elements, a storage view's level (its header's base level, or the
    /// one level a 3D view is) - the components as the shape has them. A
    /// cube's are its faces' width and height; a cube array's third is
    /// its cubes, the header's layers over six.
    pub(super) fn surface_query(&mut self, w: &[u32], word: Word, kind: ImageKind) -> Result<(), String> {
        let h = self.handle(word)?;
        let dst = self.tex(TexOp::Txq(0), vec![Val::V(h), Val::Imm(0)], Vec::new(), None, TexDim::D2, 0, false, false, 0xf)?;
        let mut out: Vec<Val> = match kind {
            ImageKind::TexelBuffer | ImageKind::Storage { dim: SuDim::Buffer | SuDim::D1, .. } => vec![Val::V(dst[0])],
            ImageKind::Storage { cube: Some(false), .. } => vec![Val::V(dst[0]), Val::V(dst[1])],
            ImageKind::Storage { cube: Some(true), .. } => {
                let cubes = self.udiv_const(dst[2], 6);
                vec![Val::V(dst[0]), Val::V(dst[1]), cubes]
            }
            ImageKind::Storage { dim: SuDim::Array1 | SuDim::D2, .. } => vec![Val::V(dst[0]), Val::V(dst[1])],
            ImageKind::Storage { .. } => vec![Val::V(dst[0]), Val::V(dst[1]), Val::V(dst[2])],
            ImageKind::Sampled(_) | ImageKind::Multisampled(_) => unreachable!(),
        };
        let wanted = self.m.components(w[1]).unwrap_or(1) as usize;
        out.truncate(wanted);
        self.set_values(w[2], out);
        Ok(())
    }
}

impl Alloc {
    /// A surface instruction, allocated: the coordinates, data and handle
    /// in registers (the vectors aligned, moved if they are not already),
    /// the results in fresh registers - not over the sources, which the
    /// surface unit reads late, as the texture unit does.
    pub(super) fn surface(&mut self, i: &Ir) -> Result<(), String> {
        let Ir::Su { op, dst, coord, data, handle, dim } = i else { unreachable!() };
        let mut temps = Vec::new();
        let (c, t) = self.run_of(coord)?;
        temps.extend(t);
        let d = if data.is_empty() {
            255
        } else {
            let (d, t) = self.run_of(data)?;
            temps.extend(t);
            d
        };
        let h = self.reg[handle];
        let r = if dst.is_empty() {
            255
        } else {
            let r = self.take(op.dst_regs() as usize)?;
            for (k, v) in dst.iter().enumerate() {
                self.assign(*v, r + k as u8);
            }
            r
        };
        self.out.push(Op::Su { op: *op, dst: r, coord: c, data: d, handle: h, dim: *dim });
        self.done(temps, dst);
        Ok(())
    }
}
