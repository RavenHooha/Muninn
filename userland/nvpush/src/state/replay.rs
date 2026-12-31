//! The proof that the shadow renders the same (design/GPU-SPEEDUPS.md
//! §1.5 A): a decoder that runs a pushbuffer through a model of the 3D
//! engine's method state, and a fuzz that records the same command
//! sequences twice - the always-emit stream (`draw::draw_stream`,
//! `gr_clear_as`, `push_constants`, `gr_inline_write`,
//! `invalidate_texture_data`) and the shadowed [`Recorder`] - and
//! requires identical state at every draw, clear and launch.
//!
//! Identical means: every state method's value (everything but the
//! selector, the constant-buffer load and bind methods, the report
//! semaphore and the texture header and sampler invalidations), the
//! class bound on subchannel 0, the derived constant buffer binding
//! table, every word written to memory by a constant-buffer load or an
//! inline write (address and value, in order), and every other event
//! (cache invalidations, waits, the clears' reports) in order. The two
//! things removed on purpose are checked separately: the per-draw
//! report is gone, and the texture header and sampler caches are
//! dropped exactly once per command buffer, before its first draw that
//! samples.
//!
//! Both machines start from the same random register file, so a value
//! the shadow believes it sent but did not shows up as a difference.

extern crate std;

use super::{Recorder, Shadow};
use crate::blend::{Blend, Target};
use crate::depth::{self, BlockLinear, Color, Depth, Face, Zeta};
use crate::gpfifo::draw::{self, Draw, Index, Stream, Textures};
use crate::gpfifo::{self, ClearTarget};
use std::vec::Vec;
use std::{format, println, string::String, vec};

const SUBCHANNELS: usize = 8;

fn mix(k: u64, v: u64) -> u64 {
    // splitmix64 of the pair: a good enough hash to xor into a set.
    let mut z = k.wrapping_mul(0x9e37_79b9_7f4a_7c15) ^ v.wrapping_add(0x632b_e59b_d9b4_e015);
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    z ^ (z >> 31)
}

/// Not state: values that do not describe what a draw draws.
fn excluded(m: u32) -> bool {
    matches!(m, 0x2380..=0x23cc)                  // selector, load offset and loads
        || (0x2410..=0x2490).contains(&m) && (m - 0x2410) % 32 == 0   // BIND_GROUP_CONSTANT_BUFFER
        || matches!(m, 0x1b00..=0x1b0c)           // REPORT_SEMAPHORE_A..D
        || m == draw::INVALIDATE_TEXTURE_HEADER_CACHE_NO_WFI
        || m == draw::INVALIDATE_SAMPLER_CACHE_NO_WFI
}

/// What the engine is at a trigger.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Snap {
    pub trigger: u32,
    regs: u64,
    class: u32,
    cbuf: u64,
    writes: (usize, u64),
    events: (usize, u64),
}

/// The engine's state as a pushbuffer leaves it.
pub struct Machine {
    regs: Vec<Vec<u32>>,
    class: [u32; SUBCHANNELS],
    hash: u64,
    /// [group][slot]: (0 what it held before / 1 invalid / 2 bound, va, bytes).
    cbuf: [[(u8, u64, u32); 18]; 5],
    writes: (usize, u64),
    events: (usize, u64),
    inline_at: u64,
    /// Reports to this address are the always-emit stream's per-draw
    /// release, which the shadow drops on purpose.
    pub skip_report: u64,
    /// Texture header and sampler invalidations since `begin`.
    pub tic: u32,
    pub tsc: u32,
    pub snaps: Vec<Snap>,
    /// (tic, tsc) at each snapshot.
    pub tex: Vec<(u32, u32)>,
    /// Full register copies at each snapshot, for a diagnosis.
    pub full: Option<Vec<Vec<u32>>>,
}

impl Machine {
    /// A machine whose registers hold `seed`'s random values.
    pub fn new(seed: u64) -> Machine {
        let mut r = Rng(seed | 1);
        let mut regs: Vec<Vec<u32>> = (0..SUBCHANNELS).map(|_| vec![0; super::METHODS]).collect();
        for v in regs[0].iter_mut() {
            *v = r.next() as u32;
        }
        let mut hash = 0;
        for (k, v) in regs[0].iter().enumerate() {
            if !excluded((k as u32) << 2) {
                hash ^= mix(k as u64, *v as u64);
            }
        }
        Machine {
            regs, class: [0xdead; SUBCHANNELS], hash, cbuf: [[(0, 0, 0); 18]; 5],
            writes: (0, 0), events: (0, 0), inline_at: 0, skip_report: u64::MAX,
            tic: 0, tsc: 0, snaps: Vec::new(), tex: Vec::new(), full: None,
        }
    }

    fn event(&mut self, what: u64, value: u64) {
        self.events.0 += 1;
        self.events.1 = mix(self.events.1 ^ what, value);
    }

    fn memory(&mut self, va: u64, value: u32) {
        self.writes.0 += 1;
        self.writes.1 = mix(self.writes.1 ^ va, value as u64);
    }

    fn reg(&self, m: u32) -> u32 {
        self.regs[0][(m >> 2) as usize]
    }

    fn snapshot(&mut self, trigger: u32) {
        let mut cbuf = 0u64;
        for (g, group) in self.cbuf.iter().enumerate() {
            for (s, c) in group.iter().enumerate() {
                cbuf = mix(cbuf ^ (g * 32 + s) as u64, mix(c.0 as u64 ^ (c.2 as u64) << 8, c.1));
            }
        }
        self.snaps.push(Snap { trigger, regs: self.hash, class: self.class[0], cbuf,
                               writes: self.writes, events: self.events });
        self.tex.push((self.tic, self.tsc));
        if let Some(full) = &mut self.full {
            let mut r = self.regs[0].clone();
            r.push(self.class[0]);
            full.push(r);
        }
    }

    fn write(&mut self, sub: usize, m: u32, v: u32) {
        if m == 0 {
            self.class[sub] = v;
            return;
        }
        if sub != 0 {
            self.regs[sub][(m >> 2) as usize] = v;
            return;
        }
        let k = (m >> 2) as usize;
        let old = self.regs[0][k];
        if !excluded(m) {
            self.hash ^= mix(k as u64, old as u64) ^ mix(k as u64, v as u64);
        }
        self.regs[0][k] = v;
        match m {
            0x2390..=0x23cc => {
                let at = ((self.reg(0x2384) as u64 & 0xff) << 32 | self.reg(0x2388) as u64)
                    + self.reg(0x238c) as u64;
                self.memory(at, v);
                self.regs[0][0x238c >> 2] = self.reg(0x238c).wrapping_add(4);
            }
            0x2410..=0x2490 if (m - 0x2410) % 32 == 0 => {
                let g = ((m - 0x2410) / 32) as usize;
                let slot = ((v >> 4) & 0x1f) as usize;
                let addr = (self.reg(0x2384) as u64 & 0xff) << 32 | self.reg(0x2388) as u64;
                self.cbuf[g][slot] = if v & 1 != 0 { (2, addr, self.reg(0x2380)) } else { (1, 0, 0) };
            }
            draw::INVALIDATE_TEXTURE_HEADER_CACHE_NO_WFI => self.tic += 1,
            draw::INVALIDATE_SAMPLER_CACHE_NO_WFI => self.tsc += 1,
            draw::INVALIDATE_TEXTURE_DATA_CACHE | draw::INVALIDATE_TEXTURE_DATA_CACHE_NO_WFI
            | draw::INVALIDATE_SHADER_CACHES_NO_WFI | draw::INVALIDATE_SHADER_CACHES | draw::WAIT_FOR_IDLE => {
                self.event(m as u64, v as u64)
            }
            0x1b0c => {
                let at = (self.reg(0x1b00) as u64 & 0xff) << 32 | self.reg(0x1b04) as u64;
                if at != self.skip_report {
                    self.event(at, mix(self.reg(0x1b08) as u64, v as u64));
                }
            }
            gpfifo::GR_LAUNCH_DMA => {
                self.inline_at = 0;
                self.snapshot(m);
            }
            0x01b4 => {
                let at = (self.reg(0x0188) as u64) << 32 | self.reg(0x018c) as u64;
                self.memory(at + self.inline_at, v);
                self.inline_at += 4;
            }
            0x026c | 0x0274 | gpfifo::GR_CLEAR_SURFACE => self.snapshot(m),
            _ => {}
        }
    }

    /// Run words through the machine.
    pub fn run(&mut self, words: &[u32]) {
        let mut i = 0;
        while i < words.len() {
            let h = words[i];
            i += 1;
            let (op, count, sub, m) = (h >> 29, (h >> 16) & 0x1fff, ((h >> 13) & 7) as usize, (h & 0xfff) << 2);
            match op {
                1 | 3 | 5 => {
                    for j in 0..count {
                        let at = match op {
                            1 => m + 4 * j,
                            3 => m,
                            _ => m + 4 * j.min(1),
                        };
                        self.write(sub, at, words[i + j as usize]);
                    }
                    i += count as usize;
                }
                4 => self.write(sub, m, count),
                _ => panic!("header {h:#x} at word {}", i - 1),
            }
        }
    }
}

/// xorshift64*.
pub struct Rng(pub u64);

impl Rng {
    pub fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_f491_4f6c_dd1d)
    }
    pub fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
    pub fn pick<T: Copy>(&mut self, of: &[T]) -> T {
        of[self.below(of.len() as u64) as usize]
    }
    pub fn chance(&mut self, percent: u64) -> bool {
        self.below(100) < percent
    }
}

// ---- the command sequences --------------------------------------------------

const GR: u32 = 0xc797;
const CE: u32 = 0xc7b5;
const DRAW_SEM: u64 = 0x20_0000_0110;
const CLEAR_SEM: u64 = 0x20_0000_0100;
const COPY_WORD: u64 = 0x20_0000_0200;
const PUSH: u64 = 0x20_0000_0400;
const ZERO: u64 = 0x20_0000_0000;
const TIC: u64 = 0x30_0000_0000;
const TSC: u64 = 0x30_0001_0000;

/// A pipeline, as `record_draw` takes it.
#[derive(Clone, Debug)]
pub struct Pipe {
    vs: (u64, u32, u32),
    fs: (u64, u32, u32),
    attributes: [u32; draw::ATTRIBUTES],
    topology: (u32, u32),
    restart: bool,
    early_z: bool,
    /// (stride, divisor) for each stream it reads, by binding.
    streams: Vec<(u32, u32)>,
    /// A geometry shader, and whether the last stage writes the layer.
    gs: Option<(u64, u32, u32)>,
    layer: bool,
}

/// One recorded command, the level `cmd.rs` calls nvpush at.
#[derive(Clone, Debug)]
pub enum Op {
    Pipeline(usize),
    Target(usize),
    Viewport([f32; 6]),
    Scissor(Option<[u32; 4]>),
    Cull(Option<u32>, u32),
    Stream(usize, u64, u32),
    Index(Option<(u64, u32, u32)>),
    Set(usize, (u64, u32)),
    Buffer(usize, (u64, u32)),
    Null(u16),
    Push(u32, Vec<u32>),
    Draw { first: u32, count: u32, instances: (u32, u32) },
    Indexed { first: u32, count: u32, base: i32, instances: (u32, u32) },
    Clear(usize, (u32, u32, u32, u32), [u32; 4]),
    /// A clear of any of a target's colour, depth and stencil.
    Clears(usize, (u32, u32, u32, u32), depth::Clear),
    /// The depth and stencil state for the draws after it.
    Depth(Depth),
    /// The blend state for the draws after it.
    Blend(Blend),
    Inline(u64, Vec<u32>),
    Barrier,
    Copy(u64, u64, u32),
    /// The command buffer ends; the next begins (vkBeginCommandBuffer).
    End,
}

/// The state a command buffer holds between draws (cmd.rs's
/// CommandBuffer, reduced).
#[derive(Clone)]
struct Bound {
    pipe: usize,
    target: usize,
    viewport: [f32; 6],
    scissor: Option<[u32; 4]>,
    cull: (Option<u32>, u32),
    streams: [(u64, u32); draw::STREAMS],
    index: Option<(u64, u32, u32)>,
    sets: [(u64, u32); draw::SETS],
    buffers: [(u64, u32); draw::BUFFERS],
    null: u16,
    pushed: bool,
    depth: Depth,
    blend: Blend,
}

impl Bound {
    fn new() -> Bound {
        Bound { pipe: 0, target: 0, viewport: [0.0, 0.0, 64.0, 64.0, 0.0, 1.0], scissor: None,
                cull: (None, draw::FRONT_FACE_CCW), streams: [(0, 0); draw::STREAMS], index: None,
                sets: [(0, 0); draw::SETS], buffers: [(0, 0); draw::BUFFERS], null: 0, pushed: false,
                depth: Depth::OFF, blend: Blend::OPAQUE }
    }
}

/// The world a sequence runs in: its pipelines and targets.
pub struct World {
    pub pipes: Vec<Pipe>,
    pub targets: Vec<(ClearTarget, u32, u32, u32)>,
    /// Each target's colour MEMORY word and zeta target; a target past
    /// the end of this is pitch-linear with none.
    pub zetas: Vec<(u32, Option<Zeta>)>,
    /// Each target's colour targets past the first (a pass with several
    /// colour attachments, some of them NVK's unused target); none past
    /// the end of this.
    pub extra: Vec<Vec<Color>>,
}

impl World {
    fn zeta(&self, t: usize) -> (u32, Option<Zeta>) {
        self.zetas.get(t).copied().unwrap_or((gpfifo::GR_LAYOUT_PITCH, None))
    }

    fn targets_of(&self, t: usize) -> depth::Targets {
        let (color, _, _, format) = self.targets[t];
        let (memory, zeta) = self.zeta(t);
        let (third, array_pitch) = self.layers_of(t);
        let mut targets = depth::Targets::new(color, format, memory, zeta);
        targets.colors[0].third = third;
        targets.colors[0].array_pitch = array_pitch;
        for (i, c) in self.extra.get(t).map(|e| &e[..]).unwrap_or(&[]).iter().enumerate() {
            targets.colors[1 + i] = Color { third: if c.format == 0 { third } else { c.third }, ..*c };
            targets.count = 2 + i as u32;
        }
        // Every other block-linear target has four samples, so that the
        // sequences go between sample counts: the sample layout, the
        // samples' places and the mask must follow the target each time.
        if memory != gpfifo::GR_LAYOUT_PITCH && t % 2 == 1 {
            targets.samples = 4;
        }
        targets
    }

    /// A layered pass's colour layers and layer stride: as many as its
    /// zeta target has, a block-linear target's whole surface apart.
    fn layers_of(&self, t: usize) -> (u32, u32) {
        match self.zeta(t).1 {
            Some(z) if z.layers > 1 => (z.layers, 0x10_0000),
            _ => (1, 0),
        }
    }
}

/// Two pushbuffers - always-emit and shadowed - per command buffer,
/// and which of each one's triggers is a draw that samples.
pub struct Recorded {
    pub old: Vec<Vec<u32>>,
    pub new: Vec<Vec<u32>>,
    /// Per command buffer, per trigger: Some(samples) for a draw.
    pub draws: Vec<Vec<Option<bool>>>,
    pub violations: u32,
    /// Words of the draw commands alone, summed, and how many.
    pub draw_words: (usize, usize, usize),
    /// Each draw command's words, (always-emit, shadowed).
    pub each: Vec<(usize, usize)>,
}

/// Record `ops` both ways. `check` runs the shadow's self-check.
pub fn record(world: &World, ops: &[Op], check: bool) -> Recorded {
    let mut shadow = Shadow::boxed();
    shadow.check = check;
    shadow.forget();
    let mut r = Recorded { old: vec![Vec::new()], new: vec![Vec::new()], draws: vec![Vec::new()],
                           violations: 0, draw_words: (0, 0, 0), each: Vec::new() };
    let mut b = Bound::new();
    for op in ops {
        let (old, new) = (r.old.last_mut().unwrap(), r.new.last_mut().unwrap());
        let draws = r.draws.last_mut().unwrap();
        let mut rec = Recorder { shadow: &mut shadow, out: new };
        match op {
            Op::Pipeline(p) => b.pipe = *p,
            Op::Depth(d) => b.depth = *d,
            Op::Blend(x) => b.blend = *x,
            Op::Clears(t, clip, c) => {
                let targets = world.targets_of(*t);
                old.extend_from_slice(&depth::gr_clear_targets(GR, &targets, *clip, c, CLEAR_SEM, 0));
                rec.clear_targets(GR, &targets, *clip, c, CLEAR_SEM, 0);
                draws.push(None);
            }
            Op::Target(t) => b.target = *t,
            Op::Viewport(v) => b.viewport = *v,
            Op::Scissor(s) => b.scissor = *s,
            Op::Cull(c, f) => b.cull = (*c, *f),
            Op::Stream(n, va, bytes) => b.streams[*n] = (*va, *bytes),
            Op::Index(i) => b.index = *i,
            Op::Set(n, s) => b.sets[*n] = *s,
            Op::Buffer(k, s) => {
                b.buffers[*k] = *s;
                b.null &= !(1 << k);
            }
            Op::Null(mask) => {
                b.null = *mask;
                for k in 0..draw::BUFFERS {
                    if mask & (1 << k) != 0 {
                        b.buffers[k] = (0, 0);
                    }
                }
            }
            Op::Push(offset, data) => {
                old.extend_from_slice(&draw::push_constants(GR, PUSH, *offset, data));
                rec.push_constants(GR, PUSH, *offset, data);
                b.pushed = true;
            }
            Op::Draw { .. } | Op::Indexed { .. } => {
                let pipe = &world.pipes[b.pipe];
                let (_, width, height, _) = world.targets[b.target];
                let streams: Vec<Stream> = pipe.streams.iter().enumerate()
                    .map(|(n, &(stride, divisor))| Stream {
                        va: b.streams[n].0, bytes: b.streams[n].1, stride, divisor,
                    }).collect();
                let (index, first_vertex, vertex_count, instances) = match op {
                    Op::Draw { first, count, instances } => (None, *first, *count, *instances),
                    Op::Indexed { first, count, base, instances } => {
                        let Some((va, bytes, size)) = b.index else { continue };
                        (Some(Index { va, bytes, size, first: *first, count: *count, base_vertex: *base }),
                         0, 0, *instances)
                    }
                    _ => unreachable!(),
                };
                let samples = b.pushed || b.null != 0
                    || b.sets.iter().chain(b.buffers.iter()).any(|s| s.1 != 0);
                let d = Draw {
                    class_engine: GR, targets: world.targets_of(b.target), blend: b.blend, width, height,
                    viewport: b.viewport, depth: b.depth, scissor: b.scissor, more_viewports: &[], zero_va: ZERO, streams: &streams,
                    attributes: pipe.attributes, vs_va: pipe.vs.0, vs_registers: pipe.vs.1,
                    vs_prefetch: pipe.vs.2, fs_va: pipe.fs.0, fs_registers: pipe.fs.1,
                    fs_prefetch: pipe.fs.2, gs: pipe.gs, layer_from_shader: pipe.layer, topology: pipe.topology.0, draw_topology: pipe.topology.1,
                    first_vertex, vertex_count, instances, index, restart: pipe.restart, early_z: pipe.early_z,
                    cull: b.cull.0, front_face: b.cull.1, semaphore_va: DRAW_SEM, payload: 0,
                    textures: samples.then_some(Textures {
                        tic_va: TIC, tic_limit: 4095, tsc_va: TSC, tsc_limit: 4095,
                        sets: b.sets, buffers: b.buffers,
                        push: if b.pushed { PUSH } else { 0 }, null_buffers: b.null,
                    }),
                };
                let w = draw::draw_stream(&d);
                old.extend_from_slice(&w);
                let before = rec.out.len();
                rec.draw(&d);
                r.draw_words.0 += w.len();
                r.draw_words.1 += rec.out.len() - before;
                r.draw_words.2 += 1;
                r.each.push((w.len(), rec.out.len() - before));
                draws.push(Some(samples));
            }
            Op::Clear(t, clip, rgba) => {
                let (target, _, _, format) = world.targets[*t];
                old.extend_from_slice(&gpfifo::gr_clear_as(GR, &target, format, *clip, *rgba, CLEAR_SEM, 0));
                rec.clear(GR, &target, format, *clip, *rgba, CLEAR_SEM, 0);
                draws.push(None);
            }
            Op::Inline(va, data) => {
                old.extend_from_slice(&gpfifo::gr_inline_write(GR, *va, data));
                rec.inline_write(GR, *va, data);
                for _ in data.chunks(1024) {
                    draws.push(None);
                }
            }
            Op::Barrier => {
                old.extend_from_slice(&draw::invalidate_texture_data(GR));
                rec.barrier(GR);
            }
            Op::Copy(from, to, bytes) => {
                // The copy engine, untouched by the shadow: the same words.
                let mut w = Vec::new();
                w.extend_from_slice(&gpfifo::release(COPY_WORD, 0));
                w.extend_from_slice(&gpfifo::ce_copy_rect(CE, *from, *bytes, *to, *bytes, *bytes, 1, COPY_WORD, 1));
                w.extend_from_slice(&gpfifo::acquire(COPY_WORD, 1));
                old.extend_from_slice(&w);
                new.extend_from_slice(&w);
            }
            Op::End => {
                r.violations += shadow.violations;
                shadow.violations = 0;
                shadow.forget();
                r.old.push(Vec::new());
                r.new.push(Vec::new());
                r.draws.push(Vec::new());
                b = Bound::new();
            }
        }
    }
    r.violations += shadow.violations;
    r
}

/// Replay both, one submission per command buffer in recording order
/// (behind the submission's cache invalidation, as `device::submit`
/// sends it), from the same random registers. Ok, or what differs.
pub fn compare(r: &Recorded, prior: u64, full: bool) -> Result<(), String> {
    let order: Vec<usize> = (0..r.old.len()).collect();
    compare_in(r, &order, true, prior, full)
}

/// The same with the command buffers submitted in `order` - any order,
/// any repeats: a recorded command buffer may not depend on what ran
/// before it. Without `head`, not even on the submission's own SET_OBJECT.
pub fn compare_in(r: &Recorded, order: &[usize], head: bool, prior: u64, full: bool) -> Result<(), String> {
    let with_head = head;
    let head = draw::invalidate_caches_no_wfi(GR);
    let mut a = Machine::new(prior);
    let mut b = Machine::new(prior);
    a.skip_report = DRAW_SEM;
    if full {
        a.full = Some(Vec::new());
        b.full = Some(Vec::new());
    }
    for &cb in order {
        let (old, new) = (&r.old[cb], &r.new[cb]);
        if with_head {
            a.run(&head);
            b.run(&head);
        }
        let (sa, sb) = (a.snaps.len(), b.snaps.len());
        a.tic = 0;
        a.tsc = 0;
        b.tic = 0;
        b.tsc = 0;
        a.run(old);
        b.run(new);
        // The per-draw invalidations, moved: exactly once in a command
        // buffer that samples, before its first draw that does.
        let draws = &r.draws[cb];
        if b.snaps.len() - sb != draws.len() || a.snaps.len() - sa != draws.len() {
            return Err(format!("command buffer {cb}: {} triggers old, {} new, {} recorded",
                               a.snaps.len() - sa, b.snaps.len() - sb, draws.len()));
        }
        let samples = draws.iter().any(|d| *d == Some(true));
        let want = if samples { (1, 1) } else { (0, 0) };
        if (b.tic, b.tsc) != want {
            return Err(format!("command buffer {cb}: {} header and {} sampler invalidations", b.tic, b.tsc));
        }
        for (i, d) in draws.iter().enumerate() {
            if *d == Some(true) && b.tex[sb + i] != (1, 1) {
                return Err(format!("command buffer {cb}: draw {i} samples before the caches are dropped"));
            }
        }
    }
    if a.snaps == b.snaps {
        return Ok(());
    }
    let at = a.snaps.iter().zip(b.snaps.iter()).position(|(x, y)| x != y).unwrap_or(a.snaps.len());
    let mut why = format!("trigger {at} of {}/{} differs:\n old {:?}\n new {:?}",
                          a.snaps.len(), b.snaps.len(), a.snaps.get(at), b.snaps.get(at));
    if let (Some(fa), Some(fb)) = (&a.full, &b.full) {
        if let (Some(x), Some(y)) = (fa.get(at), fb.get(at)) {
            for k in 0..x.len() {
                if x[k] != y[k] && !excluded((k as u32) << 2) {
                    why += &format!("\n method {:#06x}: old {:#x} new {:#x}", k << 2, x[k], y[k]);
                }
            }
        }
    }
    Err(why)
}

// ---- the random sequences ---------------------------------------------------

fn world(rng: &mut Rng) -> World {
    let mut pipes = Vec::new();
    for p in 0..3u64 {
        let n = rng.below(4) as usize;
        let mut attributes = [draw::ATTRIBUTE_INACTIVE; draw::ATTRIBUTES];
        for a in attributes.iter_mut().take(rng.below(5) as usize) {
            *a = draw::attribute_on(rng.below(n.max(1) as u64) as u32, rng.below(4) as u32 * 4,
                                    draw::WIDTHS_R32_G32, draw::NUM_FLOAT);
        }
        pipes.push(Pipe {
            vs: (0x60_0000_0000 + p * 0x1000, rng.pick(&[16, 24, 32]), 1),
            fs: (0x60_0000_0800 + p * 0x1000, rng.pick(&[16, 24]), rng.pick(&[1, 2])),
            attributes,
            topology: rng.pick(&[draw::TOPOLOGY_TRIANGLES, draw::TOPOLOGY_TRIANGLE_STRIP, draw::TOPOLOGY_LINES]),
            restart: rng.chance(30),
            early_z: rng.chance(30),
            streams: (0..n).map(|_| (rng.pick(&[12, 16, 32]), rng.pick(&[0, 0, 0, 1, 3]))).collect(),
            gs: rng.chance(30).then(|| (0x60_0000_0400 + p * 0x1000, rng.pick(&[16, 24]), 1)),
            layer: rng.chance(40),
        });
    }
    let mut targets = Vec::new();
    let mut zetas = Vec::new();
    for t in 0..3u64 {
        let (w, h) = rng.pick(&[(64u32, 64u32), (640, 480), (256, 128)]);
        let format = rng.pick(&[gpfifo::GR_FORMAT_A8R8G8B8, gpfifo::GR_FORMAT_A8B8G8R8]);
        if rng.chance(50) {
            // A pass with depth: the colour target block-linear (its
            // width in texels), a zeta target of some format beside it.
            let colour = BlockLinear::new(w, h, 4);
            let z = rng.pick(&[depth::D16, depth::D24S8, depth::D32, depth::D32S8]);
            let zeta = Zeta { va: 0x48_0000_0000 + t * 0x100_0000, format: z.zt,
                              layout: BlockLinear::new(w, h, z.texel), texel: z.texel, height: h, layer: 0,
                              layers: rng.pick(&[1, 1, 2, 6]), compressed: rng.chance(50) };
            targets.push((ClearTarget { va: 0x44_0000_0000 + t * 0x100_0000, pitch: colour.row_stride / 4,
                                        height: h }, w, h, format));
            zetas.push((depth::block_linear_memory(&colour), Some(zeta)));
        } else {
            targets.push((ClearTarget { va: 0x40_0000_0000 + t * 0x100_0000, pitch: w * 4, height: h }, w, h,
                          format));
            zetas.push((gpfifo::GR_LAYOUT_PITCH, None));
        }
    }
    // Passes with several colour targets: block-linear beside a zeta
    // target, pitch-linear without, of other formats, some slots NVK's
    // unused target.
    let mut extra = Vec::new();
    for t in 0..3u64 {
        let n = rng.pick(&[0usize, 0, 1, 3, 7]);
        let (_, w, h, _) = targets[t as usize];
        let blocky = zetas[t as usize].1.is_some();
        let colours: Vec<Color> = (0..n).map(|i| {
            if rng.chance(20) {
                return Color::none(1);
            }
            let (format, texel) = rng.pick(&[(0xca, 8), (0xe0, 4), (0xe4, 4), (0xd5, 4)]);
            let va = 0x4c_0000_0000 + t * 0x1000_0000 + i as u64 * 0x100_0000;
            if blocky {
                let l = BlockLinear::new(w, h, texel);
                Color { compressed: rng.chance(50),
                        ..Color::new(ClearTarget { va, pitch: l.row_stride / texel, height: h }, format,
                                     depth::block_linear_memory(&l)) }
            } else {
                Color::new(ClearTarget { va, pitch: w * texel, height: h }, format, gpfifo::GR_LAYOUT_PITCH)
            }
        }).collect();
        extra.push(colours);
    }
    World { pipes, targets, zetas, extra }
}

fn blend_target(rng: &mut Rng) -> Target {
    if rng.chance(30) {
        return Target { write: rng.pick(&[0xf, 0xf, 0x7, 0x1, 0x8, 0]), ..Target::OPAQUE };
    }
    Target {
        enable: rng.chance(80),
        src_color: rng.below(19) as u32, dst_color: rng.below(19) as u32, color_op: rng.below(5) as u32,
        src_alpha: rng.below(19) as u32, dst_alpha: rng.below(19) as u32, alpha_op: rng.below(5) as u32,
        write: rng.pick(&[0xf, 0xf, 0x7, 0x9, 0x2, 0]),
    }
}

fn blend_state(rng: &mut Rng) -> Blend {
    if rng.chance(15) {
        return Blend::OPAQUE;
    }
    let mut b = Blend::OPAQUE;
    let first = blend_target(rng);
    for t in b.targets.iter_mut() {
        // Often every target the same (one mask: the single control on).
        *t = if rng.chance(40) { first } else { blend_target(rng) };
    }
    b.constants = rng.pick(&[[0; 4], [0x3f00_0000, 0x3e80_0000, 0, 0x3f80_0000]]);
    b.logic = rng.chance(10);
    b.logic_op = rng.below(16) as u32;
    b.alpha_to_coverage = rng.chance(10);
    b.passes = rng.pick(&[0, 0, 0, 1, 2, 4]);
    b.sample_mask = rng.pick(&[0xffff, 0xffff, 0x1, 0]);
    b
}

fn face(rng: &mut Rng) -> Face {
    Face { fail: rng.below(8) as u32, pass: rng.below(8) as u32, depth_fail: rng.below(8) as u32,
           compare: rng.below(8) as u32, compare_mask: rng.pick(&[0xff, 0x0f]),
           write_mask: rng.pick(&[0xff, 0, 0x80]), reference: rng.pick(&[0, 1, 0x5a]) }
}

fn depth_state(rng: &mut Rng) -> Depth {
    if rng.chance(20) {
        return Depth::OFF;
    }
    let front = face(rng);
    Depth {
        test: rng.chance(70), write: rng.chance(60), compare: rng.pick(&[1, 3, 7, 4]),
        bounds_test: rng.chance(10), bounds: rng.pick(&[(0.0, 1.0), (0.25, 0.75)]),
        stencil_test: rng.chance(30), front, back: if rng.chance(50) { front } else { face(rng) },
        bias: rng.chance(20), bias_factors: rng.pick(&[[0.0; 3], [1.0, 0.0, 2.0], [4.0, 0.01, 1.5]]),
        clamp: rng.chance(70), clip: rng.chance(80), float_depth: rng.chance(60),
    }
}

fn ops(rng: &mut Rng) -> Vec<Op> {
    let mut v = Vec::new();
    let n = 1 + rng.below(60);
    let va = |rng: &mut Rng| 0x50_0000_0000 + rng.below(4) * 0x1_0000;
    for _ in 0..n {
        let op = match rng.below(110) {
            0..=7 => Op::Pipeline(rng.below(3) as usize),
            8..=11 => Op::Target(rng.below(3) as usize),
            12..=15 => Op::Viewport(rng.pick(&[[0.0, 0.0, 64.0, 64.0, 0.0, 1.0],
                                               [0.0, 0.0, 640.0, 480.0, 0.0, 1.0],
                                               [10.0, 20.0, 100.0, 50.0, 0.25, 0.75]])),
            16..=18 => Op::Scissor(rng.pick(&[None, Some([0, 0, 64, 64]), Some([8, 16, 100, 50])])),
            19..=20 => Op::Cull(rng.pick(&[None, Some(draw::CULL_BACK), Some(draw::CULL_FRONT)]),
                                rng.pick(&[draw::FRONT_FACE_CCW, draw::FRONT_FACE_CW])),
            21..=27 => Op::Stream(rng.below(4) as usize, va(rng), rng.pick(&[0, 96, 4096])),
            28..=30 => Op::Index(rng.pick(&[None, Some((0x50_0010_0000, 600, draw::INDEX_SIZE_TWO_BYTES)),
                                            Some((0x50_0020_0000, 1200, draw::INDEX_SIZE_FOUR_BYTES)),
                                            Some((0x50_0030_0000, 64, draw::INDEX_SIZE_ONE_BYTE))])),
            // The same address at another size, and the same buffer
            // in two kinds of slot, on purpose.
            31..=36 => Op::Set(rng.below(draw::SETS as u64) as usize,
                               rng.pick(&[(0, 0), (0x70_0000_0000, 256), (0x70_0000_0000, 512),
                                          (0x70_0000_1000, 512), (0x71_0000_0000, 256)])),
            37..=42 => Op::Buffer(rng.below(3) as usize,
                                  rng.pick(&[(0, 0), (0x71_0000_0000, 256), (0x71_0000_0000, 65536),
                                             (0x71_0000_0100, 256), (0x71_0001_0000, 65536)])),
            43 => Op::Null(rng.pick(&[0, 1, 2, 5])),
            44..=50 => {
                let words = 1 + rng.below(8) as u32;
                let offset = rng.below(64 - words as u64) as u32 * 4;
                Op::Push(offset, (0..words).map(|_| rng.below(4) as u32).collect())
            }
            51..=79 => Op::Draw { first: rng.below(4) as u32, count: rng.pick(&[3, 6, 300]),
                                  instances: rng.pick(&[(1, 0), (1, 0), (4, 2)]) },
            80..=86 => Op::Indexed { first: rng.below(4) as u32, count: rng.pick(&[3, 6, 30]),
                                     base: rng.pick(&[0, 0, -4, 100]), instances: rng.pick(&[(1, 0), (2, 1)]) },
            87..=90 => Op::Clear(rng.below(3) as usize,
                                 rng.pick(&[(0, 0, 64, 64), (0, 0, 640, 480), (8, 8, 16, 16)]),
                                 rng.pick(&[[0; 4], [0x3f80_0000; 4]])),
            91..=92 => {
                let n = if rng.chance(5) { 1500 } else { 1 + rng.below(20) as usize };
                Op::Inline(va(rng), (0..n).map(|_| rng.next() as u32).collect())
            }
            93 => Op::Barrier,
            94..=95 => Op::Copy(va(rng), va(rng), 256),
            100..=105 => Op::Depth(depth_state(rng)),
            106..=109 => Op::Clears(rng.below(3) as usize,
                                    rng.pick(&[(0, 0, 64, 64), (0, 0, 640, 480), (8, 8, 16, 16)]),
                                    depth::Clear {
                                        rgba: rng.pick(&[None, Some([0x3f80_0000; 4])]),
                                        depth: rng.pick(&[None, Some(1.0), Some(0.5)]),
                                        layer: 0,
                                        stencil: rng.pick(&[None, Some(0), Some(0x5a)]),
                                        target: rng.below(8) as u32,
                                    }),
            96..=97 => Op::Blend(blend_state(rng)),
            _ => Op::End,
        };
        v.push(op);
    }
    v
}

#[test]
fn the_shadow_draws_what_the_full_stream_draws() {
    let runs: u64 = std::env::var("NVPUSH_FUZZ").ok().and_then(|s| s.parse().ok()).unwrap_or(10_000);
    let (mut old, mut new, mut draws) = (0usize, 0usize, 0usize);
    for seed in 1..=runs {
        let mut rng = Rng(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1);
        let w = world(&mut rng);
        let ops = ops(&mut rng);
        let r = record(&w, &ops, true);
        assert_eq!(r.violations, 0, "seed {seed}: a skipped group would have sent words\n{ops:#?}");
        if let Err(why) = compare(&r, seed, false) {
            let why = compare(&r, seed, true).err().unwrap_or(why);
            panic!("seed {seed}: {why}\npipelines {:#?}\nops {ops:#?}", w.pipes);
        }
        // And submitted again out of order, with repeats.
        let n = r.old.len();
        let order: Vec<usize> = (0..n + rng.below(n as u64 + 2) as usize)
            .map(|_| rng.below(n as u64) as usize).collect();
        let head = rng.chance(50);
        if let Err(why) = compare_in(&r, &order, head, seed ^ 0xabcd, false) {
            let why = compare_in(&r, &order, head, seed ^ 0xabcd, true).err().unwrap_or(why);
            panic!("seed {seed}, order {order:?}: {why}\npipelines {:#?}\nops {ops:#?}", w.pipes);
        }
        old += r.old.iter().map(Vec::len).sum::<usize>();
        new += r.new.iter().map(Vec::len).sum::<usize>();
        draws += r.draw_words.2;
    }
    println!("{runs} sequences, {draws} draws: {old} words always-emit, {new} shadowed");
}

/// A broken rule is caught: a shadow that wrongly believes a value it
/// never sent makes the replay differ.
#[test]
fn a_stale_shadow_is_caught() {
    let mut rng = Rng(7);
    let w = world(&mut rng);
    // Three command buffers: the first and last draw the same, the
    // middle one into another target.
    let one = [Op::Stream(0, 0x50_0000_0000, 96), Op::Draw { first: 0, count: 3, instances: (1, 0) }];
    let mut ops = one.to_vec();
    ops.extend([Op::End, Op::Target(1)]);
    ops.extend(one.iter().cloned());
    ops.push(Op::End);
    ops.extend(one.iter().cloned());
    let mut r = record(&w, &ops, false);
    assert!(compare(&r, 3, false).is_ok());
    // The last recorded as if its shadow had not forgotten the first:
    // only the trigger words of its draw. The middle one moved the
    // target, so that is wrong, and the replay must say so.
    let mut shadow = Shadow::boxed();
    shadow.forget();
    let mut scratch = Vec::new();
    let mut stale = Vec::new();
    let streams: Vec<Stream> = w.pipes[0].streams.iter().enumerate().map(|(n, &(stride, divisor))| Stream {
        va: if n == 0 { 0x50_0000_0000 } else { 0 }, bytes: if n == 0 { 96 } else { 0 }, stride, divisor,
    }).collect();
    let (target, width, height, format) = w.targets[0];
    let d = Draw {
        class_engine: GR, targets: depth::Targets::new(target, format, gpfifo::GR_LAYOUT_PITCH, None),
        blend: Blend::OPAQUE, width, height, viewport: [0.0, 0.0, 64.0, 64.0, 0.0, 1.0],
        depth: crate::depth::Depth::OFF, scissor: None, more_viewports: &[], zero_va: ZERO, streams: &streams,
        attributes: w.pipes[0].attributes, vs_va: w.pipes[0].vs.0, vs_registers: w.pipes[0].vs.1,
        vs_prefetch: w.pipes[0].vs.2, fs_va: w.pipes[0].fs.0, fs_registers: w.pipes[0].fs.1,
        fs_prefetch: w.pipes[0].fs.2, gs: None, layer_from_shader: false, topology: w.pipes[0].topology.0,
        draw_topology: w.pipes[0].topology.1, first_vertex: 0, vertex_count: 3, instances: (1, 0),
        index: None, restart: w.pipes[0].restart, early_z: w.pipes[0].early_z, cull: None, front_face: draw::FRONT_FACE_CCW,
        semaphore_va: DRAW_SEM, payload: 0, textures: None,
    };
    Recorder { shadow: &mut shadow, out: &mut scratch }.draw(&d);
    Recorder { shadow: &mut shadow, out: &mut stale }.draw(&d);
    r.new[2] = stale;
    assert!(compare(&r, 3, false).is_err());
}

/// A blend the shadow wrongly believes it sent is caught the same way:
/// the third command buffer blends as the first, the second does not,
/// and a third recorded against the first's shadow sends no blend words.
#[test]
fn a_stale_blend_is_caught() {
    let mut rng = Rng(9);
    let w = world(&mut rng);
    let mut add = Blend::OPAQUE;
    add.targets[0] = Target { enable: true, src_color: 1, dst_color: 1, color_op: 0, src_alpha: 1, dst_alpha: 1,
                              alpha_op: 0, write: 0xf };
    let one = [Op::Blend(add), Op::Stream(0, 0x50_0000_0000, 96), Op::Draw { first: 0, count: 3, instances: (1, 0) }];
    let mut ops = one.to_vec();
    ops.extend([Op::End, Op::Blend(Blend::OPAQUE), Op::Draw { first: 0, count: 3, instances: (1, 0) }, Op::End]);
    ops.extend(one.iter().cloned());
    let mut r = record(&w, &ops, false);
    assert!(compare(&r, 3, false).is_ok());
    // The last command buffer again, recorded by a shadow that never
    // forgot the first: everything it sends is what changed since then -
    // nothing - so the blend the middle one turned off stays off.
    let mut shadow = Shadow::boxed();
    shadow.forget();
    let first = record(&w, &one, false);
    let mut scratch = Vec::new();
    let mut stale = Vec::new();
    let machine_ops = |shadow: &mut Shadow, out: &mut Vec<u32>| {
        let pipe = &w.pipes[0];
        let streams: Vec<Stream> = pipe.streams.iter().enumerate().map(|(n, &(stride, divisor))| Stream {
            va: if n == 0 { 0x50_0000_0000 } else { 0 }, bytes: if n == 0 { 96 } else { 0 }, stride, divisor,
        }).collect();
        let (_, width, height, _) = w.targets[0];
        let d = Draw {
            class_engine: GR, targets: w.targets_of(0), blend: add, width, height,
            viewport: [0.0, 0.0, 64.0, 64.0, 0.0, 1.0], depth: Depth::OFF, scissor: None, more_viewports: &[], zero_va: ZERO,
            streams: &streams, attributes: pipe.attributes, vs_va: pipe.vs.0, vs_registers: pipe.vs.1,
            vs_prefetch: pipe.vs.2, fs_va: pipe.fs.0, fs_registers: pipe.fs.1, fs_prefetch: pipe.fs.2, gs: pipe.gs,
            layer_from_shader: pipe.layer, topology: pipe.topology.0, draw_topology: pipe.topology.1,
            first_vertex: 0, vertex_count: 3, instances: (1, 0), index: None, restart: pipe.restart,
            early_z: pipe.early_z, cull: None, front_face: draw::FRONT_FACE_CCW, semaphore_va: DRAW_SEM, payload: 0,
            textures: None,
        };
        Recorder { shadow, out }.draw(&d);
    };
    machine_ops(&mut shadow, &mut scratch);
    machine_ops(&mut shadow, &mut stale);
    assert!(first.new[0].len() > stale.len());
    r.new[2] = stale;
    assert!(compare(&r, 3, false).is_err());
}

/// The self-check catches a memo that outlived what it describes.
#[test]
fn the_self_check_catches_a_stale_memo() {
    let mut rng = Rng(11);
    let w = world(&mut rng);
    let ops = vec![Op::Draw { first: 0, count: 3, instances: (1, 0) }];
    let r = record(&w, &ops, true);
    assert_eq!(r.violations, 0);
    let mut shadow = Shadow::boxed();
    shadow.forget();
    shadow.check = true;
    let mut out = Vec::new();
    let (target, width, height, format) = w.targets[0];
    let streams: Vec<Stream> = Vec::new();
    let mut d = Draw {
        class_engine: GR, targets: depth::Targets::new(target, format, gpfifo::GR_LAYOUT_PITCH, None),
        blend: Blend::OPAQUE, width, height, viewport: [0.0, 0.0, 64.0, 64.0, 0.0, 1.0],
        depth: crate::depth::Depth::OFF, scissor: None, more_viewports: &[], zero_va: ZERO, streams: &streams,
        attributes: [draw::ATTRIBUTE_INACTIVE; draw::ATTRIBUTES], vs_va: 0, vs_registers: 16,
        vs_prefetch: 1, fs_va: 0, fs_registers: 16, fs_prefetch: 1, gs: None, layer_from_shader: false, topology: 4, draw_topology: 4,
        first_vertex: 0, vertex_count: 3, instances: (1, 0), index: None, restart: false, early_z: false, cull: None,
        front_face: draw::FRONT_FACE_CCW, semaphore_va: DRAW_SEM, payload: 0, textures: None,
    };
    Recorder { shadow: &mut shadow, out: &mut out }.draw(&d);
    // Corrupt what the shadow knows of the viewport behind the memo's
    // back: the dry recompute must notice.
    shadow.value[(draw::SET_VIEWPORT_SCALE_X >> 2) as usize] ^= 1;
    d.first_vertex = 1;
    Recorder { shadow: &mut shadow, out: &mut out }.draw(&d);
    assert!(shadow.violations > 0);
}

// ---- the test programs' command buffers -------------------------------------

/// The five Vulkan programs' frame command buffers, as cmd.rs turns
/// their calls into nvpush calls (userland/vk*/src/main.rs, the
/// per-frame recording; addresses are stand-ins, shapes are theirs).
fn programs() -> Vec<(&'static str, World, Vec<Op>)> {
    use draw::{attribute, ATTRIBUTE_INACTIVE, NUM_FLOAT, WIDTHS_R32_G32, WIDTHS_R32_G32_B32};
    let target = |w: u32, h: u32| (ClearTarget { va: 0x40_0000_0000, pitch: w * 4, height: h }, w, h,
                                   gpfifo::GR_FORMAT_A8B8G8R8);
    let pipe = |attrs: &[u32], stride: u32| {
        let mut attributes = [ATTRIBUTE_INACTIVE; draw::ATTRIBUTES];
        attributes[..attrs.len()].copy_from_slice(attrs);
        Pipe { vs: (0x60_0000_0000, 24, 1), fs: (0x60_0000_0800, 24, 1), attributes,
               topology: draw::TOPOLOGY_TRIANGLES, restart: false, early_z: false, streams: vec![(stride, 0)],
               gs: None, layer: false }
    };
    let (w, h) = (1280u32, 800u32);
    let begin = |v: &mut Vec<Op>| {
        v.push(Op::Clear(0, (0, 0, w, h), [0x3df5_c28f, 0x3df5_c28f, 0x3e05_1eb8, 0x3f80_0000]));
        v.push(Op::Viewport([0.0, 0.0, w as f32, h as f32, 0.0, 1.0]));
        v.push(Op::Scissor(Some([0, 0, w, h])));
        v.push(Op::Stream(0, 0x50_0000_0000, 4096));
    };
    let mut out = Vec::new();

    // vktri: one triangle.
    let mut v = Vec::new();
    begin(&mut v);
    v.push(Op::Draw { first: 0, count: 3, instances: (1, 0) });
    out.push(("vktri", World { pipes: vec![pipe(&[attribute(0, WIDTHS_R32_G32_B32, NUM_FLOAT)], 12)],
                               targets: vec![target(w, h)], zetas: Vec::new(), extra: Vec::new() }, v));

    // vkquad: two textured quads, a set each.
    let mut v = Vec::new();
    begin(&mut v);
    for k in 0..2u32 {
        v.push(Op::Set(0, (0x70_0000_0000 + k as u64 * 0x100, 256)));
        v.push(Op::Draw { first: 6 * k, count: 6, instances: (1, 0) });
    }
    let quad = pipe(&[attribute(0, WIDTHS_R32_G32, NUM_FLOAT), attribute(8, WIDTHS_R32_G32, NUM_FLOAT)], 16);
    out.push(("vkquad", World { pipes: vec![quad.clone()], targets: vec![target(w, h)], zetas: Vec::new(), extra: Vec::new() }, v));

    // vkspin: one set, its dynamic uniform buffer at two offsets.
    let mut v = Vec::new();
    begin(&mut v);
    for k in 0..2u64 {
        v.push(Op::Set(0, (0x70_0000_0000, 256)));
        v.push(Op::Buffer(0, (0x71_0000_0000 + k * 256, 256)));
        v.push(Op::Draw { first: 0, count: 6, instances: (1, 0) });
    }
    out.push(("vkspin", World { pipes: vec![quad], targets: vec![target(w, h)], zetas: Vec::new(), extra: Vec::new() }, v));

    // vkheap and vklit: sets 2 and 0, then per square set 1 with its
    // dynamic matrix and its tint, a push constant, a draw.
    for name in ["vkheap", "vklit"] {
        let mut v = Vec::new();
        begin(&mut v);
        v.push(Op::Set(2, (0x70_0000_2000, 256)));
        v.push(Op::Set(0, (0x70_0000_0000, 256)));
        for k in 0..2u64 {
            v.push(Op::Set(1, (0x70_0000_1000, 256)));
            v.push(Op::Buffer(0, (0x71_0000_0000 + k * 256, 256)));
            v.push(Op::Buffer(1, (0x71_0001_0000, 256)));
            v.push(Op::Push(32, vec![k as u32]));
            v.push(Op::Draw { first: 0, count: 6, instances: (1, 0) });
        }
        let lit = pipe(&[attribute(0, WIDTHS_R32_G32_B32, NUM_FLOAT), attribute(12, WIDTHS_R32_G32_B32, NUM_FLOAT),
                         attribute(24, WIDTHS_R32_G32, NUM_FLOAT)], 32);
        out.push((name, World { pipes: vec![lit], targets: vec![target(w, h)], zetas: Vec::new(), extra: Vec::new() }, v));
    }

    // vkdepth: a pass with depth - the colour target block-linear (the
    // linear image's tiled shadow), a D32 zeta target, both cleared,
    // LESS with writes, two overlapping triangles.
    let colour = BlockLinear::new(w, h, 4);
    let z = Zeta { va: 0x48_0000_0000, format: depth::ZT_ZF32, layout: BlockLinear::new(w, h, 4), texel: 4,
                   height: h, layer: 0, layers: 1, compressed: false };
    let mut v = Vec::new();
    v.push(Op::Clears(0, (0, 0, w, h), depth::Clear { rgba: Some([0; 4]), depth: Some(1.0), stencil: None, layer: 0, target: 0 }));
    v.push(Op::Viewport([0.0, 0.0, w as f32, h as f32, 0.0, 1.0]));
    v.push(Op::Scissor(Some([0, 0, w, h])));
    v.push(Op::Stream(0, 0x50_0000_0000, 4096));
    v.push(Op::Depth(Depth { test: true, write: true, compare: 1, float_depth: true, ..Depth::OFF }));
    v.push(Op::Draw { first: 0, count: 3, instances: (1, 0) });
    v.push(Op::Draw { first: 3, count: 3, instances: (1, 0) });
    let col = pipe(&[attribute(0, WIDTHS_R32_G32_B32, NUM_FLOAT), attribute(12, WIDTHS_R32_G32_B32, NUM_FLOAT)], 24);
    out.push(("vkdepth", World {
        pipes: vec![col],
        targets: vec![(ClearTarget { va: 0x44_0000_0000, pitch: colour.row_stride / 4, height: h }, w, h,
                       gpfifo::GR_FORMAT_A8R8G8B8)],
        zetas: vec![(depth::block_linear_memory(&colour), Some(z))],
        extra: Vec::new(),
    }, v));
    out
}

#[test]
fn the_programs_draw_the_same_in_fewer_words() {
    println!("program   draws  CB words old -> new   words/draw old -> new   each draw command (old, new)");
    for (name, world, ops) in programs() {
        // Two frames: the second command buffer re-recorded from
        // nothing, as each frame's vkBeginCommandBuffer does.
        let mut two = ops.clone();
        two.push(Op::End);
        two.extend(ops.iter().cloned());
        let r = record(&world, &two, true);
        assert_eq!(r.violations, 0, "{name}");
        for prior in 1..=20 {
            compare(&r, prior, true).unwrap_or_else(|why| panic!("{name}: {why}"));
        }
        let (old, new) = (r.old[0].len(), r.new[0].len());
        let draws = r.draws[0].iter().filter(|d| d.is_some()).count();
        let each: Vec<(usize, usize)> = r.each[..draws].to_vec();
        println!("{name:8} {draws:6}  {old:8} -> {new:<6}  {:10.1} -> {:<6.1}  each draw {each:?}",
                 old as f64 / draws as f64, new as f64 / draws as f64);
        assert!(new < old, "{name}");
    }
}

/// A draw that repeats the last one's state recomputes no group and
/// sends only its trigger words; the steady state of the programs
/// recomputes only what they change.
#[test]
fn a_repeated_draw_recomputes_nothing() {
    for (name, world, mut ops) in programs() {
        let mut shadow = Shadow::boxed();
        shadow.forget();
        shadow.check = true;
        // The program's own last draw again: its first vertex is part of
        // the call's state (the vertex ID's base), so a draw at another
        // first vertex is not a repeat and rightly sends it.
        let draw = ops.iter().rev().find(|o| matches!(o, Op::Draw { .. })).cloned()
            .unwrap_or(Op::Draw { first: 0, count: 6, instances: (1, 0) });
        ops.push(draw.clone());
        let r = record(&world, &ops, true);
        let last = r.each.last().unwrap().1;
        assert_eq!(last, 6, "{name}: a repeated draw sent {last} words");
        // Count the groups the repeated draw ran, by recording it twice.
        let (_, width, height, _) = world.targets[0];
        let streams = [Stream { va: 0x50_0000_0000, bytes: 4096, stride: world.pipes[0].streams[0].0, divisor: 0 }];
        let p = &world.pipes[0];
        let zeta = world.zeta(0).1;
        let targets = world.targets_of(0);
        let wipe = depth::Clear { rgba: Some([0; 4]), depth: zeta.map(|_| 1.0), stencil: None, layer: 0, target: 0 };
        let d = Draw {
            class_engine: GR, targets: world.targets_of(0), blend: Blend::OPAQUE, width, height,
            viewport: [0.0, 0.0, width as f32, height as f32, 0.0, 1.0],
            depth: Depth { test: zeta.is_some(), write: zeta.is_some(), compare: 1, ..Depth::OFF },
            scissor: Some([0, 0, width, height]), more_viewports: &[], zero_va: ZERO, streams: &streams,
            attributes: p.attributes, vs_va: p.vs.0, vs_registers: p.vs.1, vs_prefetch: p.vs.2,
            fs_va: p.fs.0, fs_registers: p.fs.1, fs_prefetch: p.fs.2, gs: None, layer_from_shader: false, topology: p.topology.0,
            draw_topology: p.topology.1, first_vertex: 0, vertex_count: 6, instances: (1, 0), index: None,
            restart: false, early_z: false, cull: None, front_face: draw::FRONT_FACE_CCW, semaphore_va: DRAW_SEM,
            payload: 0,
            textures: Some(Textures { tic_va: TIC, tic_limit: 4095, tsc_va: TSC, tsc_limit: 4095,
                                      sets: [(0x70_0000_0000, 256), (0, 0), (0, 0), (0, 0)],
                                      buffers: [(0, 0); draw::BUFFERS], push: PUSH, null_buffers: 0 }),
        };
        let mut out = Vec::new();
        let mut rec = Recorder { shadow: &mut shadow, out: &mut out };
        rec.draw(&d);
        rec.push_constants(GR, PUSH, 32, &[1]);
        rec.clear_targets(GR, &targets, (0, 0, width, height), &wipe, CLEAR_SEM, 0);
        let before = rec.shadow.groups_run;
        rec.draw(&d);
        assert_eq!(rec.shadow.groups_run - before, 0, "{name}: groups rerun after a push and a full clear");
        rec.clear_targets(GR, &targets, (0, 0, 16, 16), &wipe, CLEAR_SEM, 0);
        let before = rec.shadow.groups_run;
        rec.draw(&d);
        assert_eq!(rec.shadow.groups_run - before, 1, "{name}: a partial clear moves the clip: target only");
        assert_eq!(shadow.violations, 0);
    }
}

/// The golden check (§1.5 step 5): the first draw of a fresh command
/// buffer sends every state method the full stream does, with the same
/// value - only the per-draw report is gone - so the boot triangle's
/// word-for-word tests keep their meaning.
#[test]
fn a_fresh_command_buffer_sends_the_whole_state() {
    for (name, world, ops) in programs() {
        let r = record(&world, &ops, false);
        let mut a = Machine::new(5);
        let mut b = Machine::new(6);
        a.skip_report = DRAW_SEM;
        a.run(&r.old[0]);
        b.run(&r.new[0]);
        // Different random priors: equal only if every state method
        // either side ever reads was written by both.
        let (sa, sb) = (a.snaps.last().unwrap(), b.snaps.last().unwrap());
        assert_eq!(sa.class, sb.class, "{name}");
        assert_eq!(sa.cbuf, sb.cbuf, "{name}");
        assert_eq!(sa.writes, sb.writes, "{name}");
        // The registers differ only where neither stream wrote.
        let mut written = std::vec![false; super::METHODS];
        for words in [&r.old[0], &r.new[0]] {
            let mut i = 0;
            while i < words.len() {
                let h = words[i];
                let (op, count, sub, m) = (h >> 29, ((h >> 16) & 0x1fff) as usize, (h >> 13) & 7, (h & 0xfff) as usize);
                if sub == 0 && op == 1 {
                    for j in 0..count {
                        written[m + j] = true;
                    }
                }
                i += 1 + if op == 4 { 0 } else { count };
            }
        }
        // Method 0 is SET_OBJECT: the class, compared above.
        for k in 1..super::METHODS {
            let m = (k as u32) << 2;
            if written[k] && !excluded(m) && !(0x2380..=0x23cc).contains(&m) {
                assert_eq!(a.regs[0][k], b.regs[0][k], "{name}: method {m:#06x}");
            }
        }
    }
}
