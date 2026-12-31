//! A pixel shader and the samples of its pixel: where its inputs are
//! interpolated, which sample it is, where that is, which samples it
//! covers and which it keeps.
//!
//! Everything here is NAK's way of doing it (Mesa, MIT:
//! src/nouveau/compiler/nak_nir_lower_fs_inputs.c and nak/from_nir.rs),
//! with one difference of plumbing. NVK's shaders read two small tables
//! from a constant buffer the driver keeps - where each sample is, and
//! which samples each run of the shader covers - because its pipelines'
//! sample count can change after a shader is compiled. Here a shader is
//! compiled for its pipeline, whose sample count and sample shading are
//! fixed (`Options`), so the same numbers are constants of the compile
//! (`sample_location`, `pass_samples`).
//!
//! **How often the shader runs** is the pipeline's to say to the card
//! (SET_HYBRID_ANTI_ALIAS_CONTROL's PASSES): once a pixel; once a sample
//! when the shader reads which sample it is or where, or has an input
//! interpolated at the sample (`Compiled::per_sample`); or as often as
//! the pipeline's minSampleShading asks (`Options::force_sample_shading`,
//! `passes`).
//!
//! **Where an input is interpolated** is IPA's location field. The
//! default is the pixel's centre. CENTROID is the centroid of what this
//! run of the shader covers - of the whole fragment when the shader runs
//! once, of its own samples when it runs more often (the card takes the
//! centroid per pass then), which for one sample a run is the sample's
//! own place. So an input decorated Centroid or Sample is interpolated
//! at CENTROID, and Sample also makes the shader run for each sample;
//! every input is, when the pipeline asks for sample shading; and the
//! position (gl_FragCoord) is whenever the shader runs more than once a
//! pixel, so that its x and y are the sample's. An input with neither
//! decoration in a shader that runs per sample only because of what it
//! reads stays at the pixel's centre, as NAK leaves it.
//!
//! **interpolateAtCentroid** is IPA at CENTROID; **interpolateAtSample**
//! and **interpolateAtOffset** are IPA at an offset from the pixel's
//! centre, x in the low half of a register and y in the high, each in
//! 4096ths of a pixel - for a sample, its place less the centre; for an
//! offset, the offset held to -0.5 .. 0.4375 (NAK's
//! load_barycentric_offset).
//!
//! **gl_SampleID** is PIXLD's MY_INDEX. **gl_SamplePosition** is that
//! sample's standard location. **gl_SampleMaskIn** is PIXLD's coverage
//! mask - which is the whole pixel's, whichever run reads it - cut to
//! the samples this run covers: the one sample when the shader runs per
//! sample, the run's samples when the pipeline's sample shading makes it
//! run more than once, all of them otherwise. **gl_SampleMask** written
//! is an output register of its own, after the colour targets'.

use super::*;

impl Lower<'_> {
    /// Where IPA interpolates an input at `addr` decorated `at`.
    pub(super) fn input_loc(&self, addr: u16, at: At) -> Loc {
        let shaded_per_run = self.per_sample || self.opts.force_sample_shading;
        if (POSITION..POSITION + 16).contains(&addr) {
            return if shaded_per_run { Loc::Centroid } else { Loc::Default };
        }
        match at {
            At::Centroid | At::Sample => Loc::Centroid,
            At::Pixel if self.opts.force_sample_shading => Loc::Centroid,
            At::Pixel => Loc::Default,
        }
    }

    /// 1 / w at `loc`: interpolated once a shader for the centre and for
    /// the centroid, each time for an offset.
    fn rcp_w_at(&mut self, loc: Loc, offset: Option<V>) -> V {
        let slot = match loc {
            Loc::Default => Some(0),
            Loc::Centroid => Some(1),
            Loc::Offset => None,
        };
        if let Some(r) = slot.and_then(|s| self.rcp_w[s]) {
            return r;
        }
        let w = self.value();
        self.ir.push(Ir::Ipa { dst: w, addr: POSITION_W, freq: Freq::Pass, loc, offset });
        let r = self.value();
        self.ir.push(Ir::MuFu { dst: r, op: MuFu::Rcp, src: Val::V(w) });
        if let Some(s) = slot {
            self.rcp_w[s] = Some(r);
        }
        r
    }

    /// `comps` words of a pixel shader's input from `addr`, interpolated
    /// at `loc`: constant for a flat one (whatever the location),
    /// screen-linear, or perspective - the attribute over w, both
    /// interpolated at the same place, as NAK's interp_fs_input does it
    /// (the product rounded toward zero).
    pub(super) fn interpolate(&mut self, addr: u16, comps: u32, flat: bool, linear: bool, loc: Loc,
                              offset: Option<V>) -> Vec<Val> {
        let mut out = Vec::new();
        for c in 0..comps as u16 {
            let a = addr + 4 * c;
            if flat {
                self.inputs.insert(a, PixelImap::Constant);
                let d = self.value();
                self.ir.push(Ir::Ipa { dst: d, addr: a, freq: Freq::Constant, loc: Loc::Default, offset: None });
                out.push(Val::V(d));
            } else if linear {
                self.inputs.insert(a, PixelImap::ScreenLinear);
                let d = self.value();
                self.ir.push(Ir::Ipa { dst: d, addr: a, freq: Freq::Pass, loc, offset });
                out.push(Val::V(d));
            } else {
                self.inputs.insert(a, PixelImap::Perspective);
                let rcp = self.rcp_w_at(loc, offset);
                let i = self.value();
                self.ir.push(Ir::Ipa { dst: i, addr: a, freq: Freq::Pass, loc, offset });
                let d = self.value();
                self.ir.push(Ir::FMul { dst: d, a: Val::V(i), b: Val::V(rcp), rnd: Round::Zero, ftz: true });
                out.push(Val::V(d));
            }
        }
        out
    }

    /// PIXLD's MY_INDEX: which run of the shader this is for its pixel -
    /// the sample's number when it runs once a sample.
    fn sample_index(&mut self) -> V {
        let d = self.value();
        self.ir.push(Ir::PixLd { dst: d, val: PixVal::MyIndex });
        d
    }

    /// `a & b` of two integers.
    fn and(&mut self, a: V, b: Val) -> V {
        let d = self.value();
        self.ir.push(Ir::Lop3 { dst: d, a, b, c: Val::Imm(0), lut: 0xc0 });
        d
    }

    /// `x << by`, `x` a constant.
    fn constant_shifted(&mut self, x: u32, by: V, right: bool) -> V {
        let c = self.int_reg(Val::Imm(x));
        let d = self.value();
        self.ir.push(Ir::ShfR { dst: d, x: c, by, right, signed: false });
        d
    }

    /// Coordinate `c` (0 x, 1 y) of sample `s`'s place in its pixel, in
    /// sixteenths: the standard locations for the pipeline's sample
    /// count, a nibble a sample of one constant, picked by a shift.
    fn sample_place(&mut self, s: Val, c: u32) -> Val {
        let samples = self.opts.samples;
        let of = |k: u32| {
            let (x, y) = sample_location(samples, k);
            if c == 0 { x } else { y }
        };
        if samples <= 1 {
            return Val::Imm(of(0));
        }
        if let Val::Imm(k) = s {
            return Val::Imm(of(k));
        }
        let table = (0..samples as u32).fold(0, |t, k| t | of(k) << (4 * k));
        let nibble = self.value();
        self.ir.push(Ir::IMad { dst: nibble, a: s, b: Val::Imm(4), c: Val::Imm(0) });
        let shifted = self.constant_shifted(table, nibble, true);
        Val::V(self.and(shifted, Val::Imm(0xf)))
    }

    /// A pixel shader's read of SampleId, SamplePosition or SampleMask:
    /// the whole of it, or component `comp`.
    pub(super) fn load_sample(&mut self, which: u32, comp: Option<u32>) -> Result<Vec<Val>, String> {
        match which {
            BUILTIN_SAMPLE_ID => Ok(vec![Val::V(self.sample_index())]),
            BUILTIN_SAMPLE_POSITION => {
                let comps: Vec<u32> = match comp {
                    None => vec![0, 1],
                    Some(c) if c < 2 => vec![c],
                    Some(_) => return Err("a component past the sample position's two".into()),
                };
                let mut out = Vec::new();
                for c in comps {
                    // One sample: the pixel's centre, a constant.
                    if self.opts.samples <= 1 {
                        out.push(Val::Imm(0.5f32.to_bits()));
                        continue;
                    }
                    // Its place in sixteenths, as a float, over sixteen
                    // (NAK's load_sample_pos_at).
                    let s = self.sample_index();
                    let p = self.sample_place(Val::V(s), c);
                    let p = self.int_reg(p);
                    let f = self.value();
                    self.ir.push(Ir::Cvt { dst: f, src: p, to_float: true, signed: false, frnd: None });
                    let d = self.value();
                    self.ir.push(Ir::FMul { dst: d, a: Val::V(f), b: Val::Imm((1.0f32 / 16.0).to_bits()),
                                            rnd: Round::NearestEven, ftz: false });
                    out.push(Val::V(d));
                }
                Ok(out)
            }
            BUILTIN_SAMPLE_MASK => {
                if comp.is_some_and(|c| c != 0) {
                    return Err("a word of the sample mask past its first (maxSampleMaskWords is one)".into());
                }
                let covered = self.value();
                self.ir.push(Ir::PixLd { dst: covered, val: PixVal::CovMask });
                let samples = (self.opts.samples as u32).max(1);
                // How many runs a pixel, when that cuts the mask: one a
                // sample for a shader that is per sample by what it
                // reads, the pipeline's count under its sample shading.
                let passes = if self.per_sample {
                    samples
                } else if self.opts.force_sample_shading {
                    (self.opts.passes as u32).max(1)
                } else {
                    1
                };
                if self.per_sample || (passes > 1 && passes >= samples) {
                    // This run's one sample: 1 << MY_INDEX.
                    let s = self.sample_index();
                    let bit = self.constant_shifted(1, s, false);
                    return Ok(vec![Val::V(self.and(covered, Val::V(bit)))]);
                }
                if passes <= 1 {
                    return Ok(vec![Val::V(covered)]);
                }
                // Two runs over four samples: 0x5 for the first, 0xa for
                // the second - 0x5 << (MY_INDEX & 1).
                match (pass_samples(samples, passes, 0), pass_samples(samples, passes, 1)) {
                    (Some(first), Some(second)) if second == first << 1 => {
                        let s = self.sample_index();
                        let odd = self.and(s, Val::Imm(1));
                        let mine = self.constant_shifted(first, odd, false);
                        Ok(vec![Val::V(self.and(covered, Val::V(mine)))])
                    }
                    _ => Err(format!("the sample mask of a shader run {passes} times over {samples} samples - \
                                      which samples each run covers is not known here")),
                }
            }
            _ => Err(format!("system value {which} in a pixel shader is not compiled yet")),
        }
    }

    /// An offset from the pixel's centre as IPA takes it: x in the low
    /// sixteen bits, y in the high, each signed, in 4096ths of a pixel.
    fn packed_offset(&mut self, x: Val, y: Val) -> V {
        if let (Val::Imm(x), Val::Imm(y)) = (x, y) {
            return self.int_reg(Val::Imm((x & 0xffff) | (y << 16)));
        }
        let (x, y) = (self.int_reg(x), self.int_reg(y));
        let low = self.and(x, Val::Imm(0xffff));
        let d = self.value();
        self.ir.push(Ir::IMad { dst: d, a: Val::V(y), b: Val::Imm(1 << 16), c: Val::V(low) });
        d
    }

    /// GLSL.std.450's InterpolateAtCentroid (76), InterpolateAtSample
    /// (77) and InterpolateAtOffset (78): the input its first operand
    /// points at, interpolated there.
    pub(super) fn interpolate_at(&mut self, w: &[u32]) -> Result<(), String> {
        if self.stage != Stage::Fragment {
            return Err("an interpolation function outside a pixel shader".into());
        }
        let Place::Input { addr, comps, flat, linear, .. } = self.place(*w.get(5).ok_or("an interpolation of nothing")?)?
        else {
            return Err("an interpolation function of something that is not an input".into());
        };
        let (loc, offset) = match w[4] {
            76 => (Loc::Centroid, None),
            77 => {
                // The sample's place less the centre: sixteenths times
                // 256, less 2048 (NAK: `(u4 << 8) - 2048`).
                let s = *self.get(*w.get(6).ok_or("an interpolation at no sample")?)?.first().ok_or("no sample")?;
                let part = |l: &mut Self, c: u32| match l.sample_place(s, c) {
                    Val::Imm(p) => Val::Imm((p << 8).wrapping_sub(2048)),
                    p => {
                        let d = l.value();
                        l.ir.push(Ir::IMad { dst: d, a: p, b: Val::Imm(256), c: Val::Imm(2048u32.wrapping_neg()) });
                        Val::V(d)
                    }
                };
                let (x, y) = (part(self, 0), part(self, 1));
                (Loc::Offset, Some(self.packed_offset(x, y)))
            }
            _ => {
                let o = self.get(*w.get(6).ok_or("an interpolation at no offset")?)?;
                if o.len() < 2 {
                    return Err("an interpolation offset of fewer than two components".into());
                }
                // Held to -0.5 .. 0.4375, times 4096, to an integer.
                let part = |l: &mut Self, v: Val| -> Val {
                    if let Val::Imm(bits) = v {
                        let f = f32::from_bits(bits).clamp(-0.5, 0.4375);
                        return Val::Imm((f * 4096.0) as i32 as u32);
                    }
                    let v = l.plain(v);
                    let lo = l.min_max(v, Val::Imm((-0.5f32).to_bits()), true);
                    let hi = l.min_max(lo, Val::Imm(0.4375f32.to_bits()), false);
                    let scaled = l.value();
                    l.ir.push(Ir::FMul { dst: scaled, a: hi, b: Val::Imm(4096.0f32.to_bits()), rnd: Round::NearestEven,
                                         ftz: false });
                    let i = l.value();
                    l.ir.push(Ir::Cvt { dst: i, src: scaled, to_float: false, signed: true, frnd: None });
                    Val::V(i)
                };
                let (x, y) = (part(self, o[0]), part(self, o[1]));
                (Loc::Offset, Some(self.packed_offset(x, y)))
            }
        };
        let v = self.interpolate(addr, comps, flat, linear, loc, offset);
        self.set_values(w[2], v);
        self.types.insert(w[2], w[1]);
        Ok(())
    }
}
