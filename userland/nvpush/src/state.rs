//! The 3D engine's state, shadowed: words sent only where they change.
//!
//! Every word a command buffer sends to the 3D engine (subchannel 0)
//! goes through a [`Shadow`] of the class's method file. A run of
//! consecutive methods is sent only if one of its words differs from
//! the shadow, or the shadow does not know that method's value. Clears,
//! inline writes, push constants and draws all write through the same
//! shadow, so nothing can change state behind its back: a clear that
//! moves the surface clip is seen, and the next draw sends its own clip
//! again. This is where correctness lives (design/GPU-SPEEDUPS.md §1.1,
//! layer 1).
//!
//! On top of it, a draw's state is cut into groups - ground, pools,
//! target, viewport, shaders, vertex input, bindings, depth, blend - and a group whose
//! inputs are what they were last time is not even recomputed (layer 2,
//! purely a CPU saving). A group's memo is dropped whenever any method
//! the group wrote is changed by anything else, so skipping it is only
//! ever skipping words the shadow would have dropped anyway. With
//! `check` on, a skipped group is recomputed dry and any word it would
//! have sent is counted in `violations` - the self-check of §1.5 B.
//!
//! Each command buffer begins with [`Shadow::forget`]: everything
//! unknown, so a command buffer never depends on what ran before it.
//!
//! What changed from the always-emit stream (`draw::draw_stream`), on
//! purpose and checked by the replay tests below:
//! - the texture header and sampler caches are invalidated once per
//!   command buffer, when the pools are first named, not per draw
//!   (NVK's `nvk_cmd_buffer_begin_graphics` does the same: the CPU
//!   writes TIC/TSC entries before submitting, and Vulkan forbids
//!   changing what a pending command buffer uses);
//! - the per-draw `REPORT_SEMAPHORE` release, which nothing reads, is
//!   gone. Clears keep theirs;
//! - `SET_VIEWPORT_CLIP_CONTROL` is the depth group's alone: the
//!   always-emit stream writes the ground's fixed word and then the
//!   draw's own over it, the shadow only the draw's.

use crate::blend::{Blend, MAX_TARGETS};
use crate::depth::{self, Color, Depth, Zeta};
use crate::gpfifo::draw::{self, Draw, Stream, Textures};
use crate::gpfifo::{header, header_once, ClearTarget, GR_SUBCHANNEL, SET_OBJECT};
use alloc::boxed::Box;
use alloc::vec::Vec;

/// The 3D class's methods 0x0000..0x4000, one word each.
pub const METHODS: usize = 0x1000;

/// The groups a draw's state is cut into. Zero is "no group": a clear,
/// a push, an inline write, a draw's trigger words.
pub const GROUND: u8 = 1;
pub const POOLS: u8 = 2;
pub const TARGET: u8 = 3;
pub const VIEWPORT: u8 = 4;
pub const SHADERS: u8 = 5;
pub const VERTEX: u8 = 6;
pub const BINDINGS: u8 = 7;
/// The draw call's own state: never memoised, always compared.
pub const CALL: u8 = 8;
/// The depth and stencil tests, bias, clamp and clip.
pub const DEPTH: u8 = 9;
/// Blending, write masks, the logic op, alpha to coverage, the sample
/// mask, where the samples are - for as many colour targets, of as many
/// samples, as the target group binds.
pub const BLEND: u8 = 10;

/// A derived constant buffer binding: what BIND_GROUP_CONSTANT_BUFFER
/// bound, which is the selector at bind time.
#[derive(Clone, Copy, PartialEq, Default)]
struct Cbuf {
    va: u64,
    bytes: u32,
    /// 0 unknown, 1 bound invalid, 2 bound.
    state: u8,
}

const UNKNOWN: u8 = 0;
const INVALID: u8 = 1;
const BOUND: u8 = 2;

/// The inputs each group was last emitted from. All-zero is a valid
/// value (the shadow is allocated zeroed), and nothing here is read
/// unless the group's `valid` bit says it was emitted since `forget`.
#[derive(Clone, Copy)]
struct Memo {
    ground: (u32, u64),
    pools: (u64, u32, u64, u32),
    /// The surface clip, the colour targets and their count, the zeta
    /// target as (bound, target) - an Option is not known to be valid as
    /// zero bytes, which is how the memo is made - and their samples.
    target: (u32, u32, [Color; MAX_TARGETS], u32, (bool, Zeta), u32),
    depth: Depth,
    /// The blend state, and the colour target count and the sample
    /// count it was sent for.
    blend: (Blend, u32, u32),
    /// Every viewport's six words, and how many were sent.
    viewport: ([[u32; 6]; draw::VIEWPORTS], u32),
    shaders: [(u64, u32, u32); 3],
    attributes: [u32; draw::ATTRIBUTES],
    streams: [Stream; draw::STREAMS],
    used: usize,
    sets: [(u64, u32); draw::SETS],
    buffers: [(u64, u32); draw::BUFFERS],
    push: u64,
    null: u16,
    /// The constant buffers went to the geometry stage's group too.
    geometry: bool,
}

/// One command buffer's view of the 3D engine. About 21 KiB; allocate
/// it with [`Shadow::boxed`], which never builds it on the stack.
pub struct Shadow {
    value: [u32; METHODS],
    known: [u64; METHODS / 64],
    /// Which group last wrote each method (0: none).
    owner: [u8; METHODS],
    /// [group][slot], five groups of eighteen slots.
    cbuf: [[Cbuf; 18]; 5],
    class: u32,
    class_known: bool,
    /// The texture header and sampler caches dropped since `forget`.
    tex_invalidated: bool,
    /// Bit per group: its memo holds the inputs of what the shadow
    /// still holds.
    valid: u16,
    /// The group emitting now; 0 outside any.
    emitting: u8,
    /// Recomputing a skipped group: compare, count, send nothing.
    dry: bool,
    /// Recompute every skipped group dry and count what it would send.
    pub check: bool,
    /// Words a skipped group would have sent: always zero unless a
    /// rule is wrong.
    pub violations: u32,
    /// Groups recomputed (not skipped): how much CPU the memo saves.
    pub groups_run: u32,
    memo: Memo,
}

impl Shadow {
    /// A shadow knowing nothing, allocated zeroed on the heap - 21 KiB
    /// on the stack would need `__chkstk`, which the driver has not got.
    pub fn boxed() -> Box<Shadow> {
        let layout = core::alloc::Layout::new::<Shadow>();
        // SAFETY: every field of Shadow is an integer, a float, a bool or
        // a struct, array or tuple of them, for which all-zero bytes is a valid
        // value - and all-zero is exactly "nothing known".
        unsafe {
            let at = alloc::alloc::alloc_zeroed(layout) as *mut Shadow;
            if at.is_null() {
                alloc::alloc::handle_alloc_error(layout);
            }
            Box::from_raw(at)
        }
    }

    /// Everything unknown: the start of every command buffer.
    pub fn forget(&mut self) {
        self.known = [0; METHODS / 64];
        for group in self.cbuf.iter_mut() {
            for c in group.iter_mut() {
                c.state = UNKNOWN;
            }
        }
        self.class_known = false;
        self.tex_invalidated = false;
        self.valid = 0;
        self.emitting = 0;
        self.dry = false;
    }

    fn is_known(&self, k: usize) -> bool {
        self.known[k / 64] & (1 << (k % 64)) != 0
    }

    /// Method `k` (an index, method / 4) is no longer what its owner
    /// last wrote: the owner's memo goes, unless the owner is writing.
    fn disturb(&mut self, k: usize) {
        let o = self.owner[k];
        if o != self.emitting {
            self.valid &= !(1 << o);
            if self.emitting != 0 {
                self.owner[k] = self.emitting;
            }
        }
    }

    /// `data` at `method`, `method + 4`, ... as one INC run - unless
    /// every word is known and equal. Returns the words sent.
    pub fn set(&mut self, out: &mut Vec<u32>, method: u32, data: &[u32]) -> usize {
        let first = (method >> 2) as usize;
        let same = data.iter().enumerate()
            .all(|(i, &d)| self.is_known(first + i) && self.value[first + i] == d);
        if self.emitting != 0 && !self.dry {
            // Claim the methods even when nothing is sent: a later
            // change to any of them by anyone else must drop this
            // group's memo.
            for k in first..first + data.len() {
                if self.owner[k] != self.emitting {
                    self.disturb(k);
                }
            }
        }
        if same {
            return 0;
        }
        if self.dry {
            self.violations += 1;
            return 0;
        }
        out.push(header(method, data.len() as u32, GR_SUBCHANNEL));
        out.extend_from_slice(data);
        for (i, &d) in data.iter().enumerate() {
            let k = first + i;
            if !self.is_known(k) || self.value[k] != d {
                self.disturb(k);
            }
            self.value[k] = d;
            self.known[k / 64] |= 1 << (k % 64);
        }
        1 + data.len()
    }

    /// Methods whose value is not to be trusted any more: written by a
    /// trigger, or by an increment-once run.
    fn unknown(&mut self, method: u32, n: usize) {
        let first = (method >> 2) as usize;
        for k in first..first + n {
            self.known[k / 64] &= !(1 << (k % 64));
            self.disturb(k);
        }
    }

    /// Triggers and side-effect methods: always sent, never compared
    /// (DRAW_*, CLEAR_SURFACE, LAUNCH_DMA, INVALIDATE_*, WAIT_FOR_IDLE,
    /// REPORT_SEMAPHORE_*, BIND_GROUP_*).
    pub fn always(&mut self, out: &mut Vec<u32>, method: u32, data: &[u32]) {
        if self.dry {
            return;
        }
        out.push(header(method, data.len() as u32, GR_SUBCHANNEL));
        out.extend_from_slice(data);
        self.unknown(method, data.len());
    }

    /// The same as one increment-once run (SEC_OP 5): the first word to
    /// `method`, every later one to the method after it.
    pub fn always_once(&mut self, out: &mut Vec<u32>, method: u32, data: &[u32]) {
        if self.dry {
            return;
        }
        out.push(header_once(method, data.len() as u32, GR_SUBCHANNEL));
        out.extend_from_slice(data);
        self.unknown(method, if data.len() > 1 { 2 } else { 1 });
    }

    /// SET_OBJECT on subchannel 0, once per command buffer.
    pub fn object(&mut self, out: &mut Vec<u32>, class: u32) {
        if self.class_known && self.class == class {
            return;
        }
        if self.dry {
            self.violations += 1;
            return;
        }
        out.extend_from_slice(&[header(SET_OBJECT, 1, GR_SUBCHANNEL), class]);
        self.class = class;
        self.class_known = true;
    }

    /// Constant buffer slot `slot` of bind group `group` bound to
    /// (address, bytes), or bound invalid for None: the selector and
    /// the bind sent only when the derived binding differs. The
    /// selector is nobody's state - a push moves it - so it is written
    /// outside any group.
    pub fn bind_cbuf(&mut self, out: &mut Vec<u32>, group: u32, slot: u32, b: Option<(u64, u32)>) {
        let want = match b {
            Some((va, bytes)) => Cbuf { va, bytes, state: BOUND },
            None => Cbuf { va: 0, bytes: 0, state: INVALID },
        };
        let (g, s) = (group as usize, slot as usize);
        if self.cbuf[g][s] == want {
            return;
        }
        if self.dry {
            self.violations += 1;
            return;
        }
        let emitting = core::mem::replace(&mut self.emitting, 0);
        let bind = draw::BIND_GROUP_CONSTANT_BUFFER + group * draw::BIND_GROUP_STRIDE;
        match b {
            Some((va, bytes)) => {
                self.set(out, draw::SET_CONSTANT_BUFFER_SELECTOR_A, &[bytes, (va >> 32) as u32, va as u32]);
                self.always(out, bind, &[1 | (slot << 4)]);
            }
            None => self.always(out, bind, &[slot << 4]),
        }
        self.emitting = emitting;
        self.cbuf[g][s] = want;
        if emitting != BINDINGS {
            self.valid &= !(1 << BINDINGS);
        }
    }

    /// Run group `g`'s emission unless its memo is valid and `same`
    /// (its inputs are what they were); with `check`, a skipped group
    /// is run dry.
    fn group(&mut self, out: &mut Vec<u32>, g: u8, same: bool, f: impl FnOnce(&mut Shadow, &mut Vec<u32>)) {
        if same && self.valid & (1 << g) != 0 {
            if self.check {
                self.dry = true;
                f(self, out);
                self.dry = false;
            }
            return;
        }
        self.emitting = g;
        f(self, out);
        self.emitting = 0;
        self.valid |= 1 << g;
        self.groups_run += 1;
    }
}

/// Words written into a command buffer through its shadow.
pub struct Recorder<'a> {
    pub shadow: &'a mut Shadow,
    pub out: &'a mut Vec<u32>,
}

impl Recorder<'_> {
    /// One draw: the same state `draw::draw_stream` writes, each group
    /// through the shadow, then the trigger words. No semaphore, and the
    /// texture caches dropped once per command buffer (see the top).
    // Never inlined: with eight colour targets and their blend state a
    // draw's memo tuples are large, and the driver has no __chkstk to
    // grow a caller's frame past a page.
    #[inline(never)]
    pub fn draw(&mut self, t: &Draw<'_>) {
        use draw::*;
        self.draw_state(t);
        let (s, out) = (&mut *self.shadow, &mut *self.out);
        let control = t.draw_topology | INSTANCE_ITERATE;
        match &t.index {
            Some(ix) => s.always(out, SET_DRAW_CONTROL_A, &[control, t.instances.0, ix.first, ix.count]),
            None => {
                s.always(out, SET_DRAW_CONTROL_A, &[control, t.instances.0]);
                s.always(out, DRAW_VERTEX_ARRAY_BEGIN_END_A, &[t.first_vertex, t.vertex_count]);
            }
        }
    }

    /// Everything a draw sends but its trigger: what an indirect draw
    /// sends before the fragment that carries its arguments.
    #[inline(never)]
    pub fn draw_state(&mut self, t: &Draw<'_>) {
        use draw::*;
        let s = &mut *self.shadow;
        let out = &mut *self.out;
        s.object(out, t.class_engine);

        // ---- the ground: once per command buffer, in effect --------
        let ground = (t.class_engine, t.zero_va);
        let same = s.memo.ground == ground;
        s.memo.ground = ground;
        s.group(out, GROUND, same, |s, out| {
            s.set(out, CHECK_SPH_VERSION, &[SPH_VERSION]);
            s.set(out, SET_RENDER_ENABLE_C, &[1]);
            s.set(out, crate::gpfifo::GR_SET_RENDER_ENABLE_OVERRIDE, &[crate::gpfifo::GR_OVERRIDE_ALWAYS]);
            s.set(out, SET_WINDOW_ORIGIN, &[0]);
            s.set(out, SET_WINDOW_OFFSET_X, &[0, 0]);
            s.set(out, SET_VIEWPORT_PIXEL, &[0]);
            s.set(out, SET_VIEWPORT_SCALE_OFFSET, &[1]);
            // SET_VIEWPORT_CLIP_CONTROL is the depth group's.
            s.set(out, SET_PRIMITIVE_TOPOLOGY_CONTROL, &[1]);
            s.set(out, SET_CT_MRT_ENABLE, &[1]);
            s.set(out, SET_ANTI_ALIAS_ENABLE, &[1]);
            // SET_ANTI_ALIAS is the target group's: it is the targets'
            // sample layout.
            s.set(out, SET_SHADER_LOCAL_MEMORY_WINDOW, &[LOCAL_MEMORY_WINDOW]);
            s.set(out, SET_ATTRIBUTE_DEFAULT, &[ATTRIBUTE_DEFAULT]);
            s.set(out, SET_VERTEX_STREAM_SUBSTITUTE_A, &[(t.zero_va >> 32) as u32, t.zero_va as u32]);
            // Scissor 0 is the draw call's; streams' enables are the
            // vertex input's. The always-emit stream zeroes both here
            // and sets them again later - the net is the same.
            for i in 1..16u32 {
                s.set(out, SET_SCISSOR_ENABLE + i * SCISSOR_STRIDE, &[0]);
            }
        });

        // ---- the textures --------------------------------------------
        if let Some(x) = &t.textures {
            textures(s, out, x, t.gs.is_some());
        }

        // ---- the target ------------------------------------------------
        // SET_BLEND(0), which the always-emit stream clears here, is the
        // blend group's below: it sends the draw's after.
        let zeta = (t.targets.zeta.is_some(), t.targets.zeta.unwrap_or_default());
        let target = (t.width, t.height, t.targets.colors, t.targets.count, zeta, t.targets.samples);
        let same = s.memo.target == target;
        s.memo.target = target;
        s.group(out, TARGET, same, |s, out| {
            use crate::gpfifo::*;
            s.set(out, GR_SET_SURFACE_CLIP, &[t.width << 16, t.height << 16]);
            t.targets.emit(&mut |m, d| { s.set(out, m, d); });
            s.set(out, GR_SET_ANTI_ALIAS, &[t.targets.anti_alias()]);
        });

        // ---- the depth and stencil tests -------------------------------
        let same = s.memo.depth == t.depth;
        s.memo.depth = t.depth;
        s.group(out, DEPTH, same, |s, out| {
            t.depth.emit(&mut |m, d| { s.set(out, m, d); });
        });

        // ---- how the pixels meet the colour targets --------------------
        let blend = (t.blend, t.targets.count, t.targets.samples);
        let same = s.memo.blend == blend;
        s.memo.blend = blend;
        s.group(out, BLEND, same, |s, out| {
            t.blend.emit(t.targets.count, t.targets.samples, &mut |m, d| { s.set(out, m, d); });
        });

        // ---- the viewport ----------------------------------------------
        let more = &t.more_viewports[..t.more_viewports.len().min(draw::VIEWPORTS - 1)];
        let mut viewport = ([[0u32; 6]; draw::VIEWPORTS], 1 + more.len() as u32);
        viewport.0[0] = t.viewport.map(f32::to_bits);
        for (i, e) in more.iter().enumerate() {
            viewport.0[i + 1] = e.0.map(f32::to_bits);
        }
        let same = s.memo.viewport == viewport;
        s.memo.viewport = viewport;
        s.group(out, VIEWPORT, same, |s, out| {
            for (i, v) in core::iter::once(t.viewport).chain(more.iter().map(|e| e.0)).enumerate() {
                let [vx, vy, vw, vh, near, far] = v;
                let (half_w, half_h) = (vw / 2.0, vh / 2.0);
                s.set(out, SET_VIEWPORT_SCALE_X + i as u32 * draw::VIEWPORT_STRIDE,
                      &[half_w.to_bits(), half_h.to_bits(), (far - near).to_bits(),
                        (vx + half_w).to_bits(), (vy + half_h).to_bits(), near.to_bits()]);
                s.set(out, SET_VIEWPORT_CLIP_HORIZONTAL + i as u32 * draw::VIEWPORT_CLIP_STRIDE,
                      &draw::viewport_clip(v));
            }
        });

        // ---- the shaders -----------------------------------------------
        // A geometry shader's slot is the third: (0, 0, 0) when none.
        let shaders = [(t.vs_va, t.vs_registers, t.vs_prefetch), (t.fs_va, t.fs_registers, t.fs_prefetch),
                       t.gs.unwrap_or((0, 0, 0))];
        let same = s.memo.shaders == shaders;
        s.memo.shaders = shaders;
        s.group(out, SHADERS, same, |s, out| {
            for slot in [2u32, 3] {
                s.set(out, SET_PIPELINE_SHADER + slot * PIPELINE_STRIDE, &[slot << 4]);
            }
            match t.gs {
                Some((va, registers, prefetch)) => {
                    s.set(out, SET_PIPELINE_SHADER + GEOMETRY_SLOT * PIPELINE_STRIDE, &[1 | (GEOMETRY_SLOT << 4)]);
                    s.set(out, PIPELINE_REGISTER_COUNT_AT + GEOMETRY_SLOT * PIPELINE_STRIDE,
                          &[registers, GEOMETRY_BINDING, (va >> 32) as u32 & 0xff, va as u32, prefetch]);
                }
                None => {
                    s.set(out, SET_PIPELINE_SHADER + GEOMETRY_SLOT * PIPELINE_STRIDE, &[GEOMETRY_SLOT << 4]);
                }
            }
            for (slot, binding, (va, registers, prefetch)) in
                [(VERTEX_SLOT, VERTEX_BINDING, shaders[0]), (PIXEL_SLOT, PIXEL_BINDING, shaders[1])]
            {
                s.set(out, SET_PIPELINE_SHADER + slot * PIPELINE_STRIDE, &[1 | (slot << 4)]);
                s.set(out, PIPELINE_REGISTER_COUNT_AT + slot * PIPELINE_STRIDE,
                      &[registers, binding, (va >> 32) as u32 & 0xff, va as u32, prefetch]);
            }
        });

        // ---- the vertices ----------------------------------------------
        // Stream 0 always - as nothing when there are no streams - and
        // every stream past the last given disabled.
        let none = [Stream::default()];
        let streams = if t.streams.is_empty() { &none[..] } else { t.streams };
        let streams = &streams[..streams.len().min(STREAMS)];
        let same = s.memo.attributes == t.attributes && s.memo.used == streams.len()
            && s.memo.streams[..streams.len()] == *streams;
        if !same {
            s.memo.attributes = t.attributes;
            s.memo.used = streams.len();
            s.memo.streams[..streams.len()].copy_from_slice(streams);
        }
        s.group(out, VERTEX, same, |s, out| {
            s.set(out, SET_VERTEX_ATTRIBUTE_A, &t.attributes);
            for (n, st) in streams.iter().enumerate() {
                let n = n as u32;
                s.set(out, SET_VERTEX_STREAM_A_FORMAT + n * STREAM_STRIDE,
                      &[(st.stride & 0xfff) | STREAM_ENABLE, (st.va >> 32) as u32, st.va as u32]);
                s.set(out, SET_VERTEX_STREAM_SIZE_A + n * 8, &[0, st.bytes]);
                s.set(out, SET_VERTEX_STREAM_INSTANCE_A + n * 4, &[(st.divisor != 0) as u32]);
                s.set(out, SET_VERTEX_STREAM_A_FREQUENCY + n * STREAM_STRIDE, &[st.divisor.max(1)]);
            }
            for n in streams.len() as u32..STREAMS as u32 {
                s.set(out, SET_VERTEX_STREAM_A_FORMAT + n * STREAM_STRIDE, &[0]);
            }
        });

        // ---- what a draw call adds: compared every time ----------------
        s.emitting = CALL;
        // The vertex ID the shader reads is SET_VERTEX_ID_BASE plus the
        // vertex's place in the draw counted from zero - the first vertex
        // of a vertex array is not in it, as the card showed (2026-12-24:
        // VKSYNC's draws with a first vertex of 8 to 56 all landed in
        // column 0). So a vertex array's base is its first vertex; an
        // indexed draw's, its vertex offset, which also offsets the
        // fetch through SET_GLOBAL_BASE_VERTEX_INDEX - an array's fetch
        // already starts at its first vertex, so that one stays 0.
        let base = t.index.map(|i| i.base_vertex as u32).unwrap_or(0);
        let id_base = t.index.map(|i| i.base_vertex as u32).unwrap_or(t.first_vertex);
        s.set(out, SET_VERTEX_ID_BASE, &[id_base]);
        s.set(out, SET_GLOBAL_BASE_VERTEX_INDEX, &[base, t.instances.1]);
        let all_ones = match t.index.map(|i| i.size) {
            Some(INDEX_SIZE_ONE_BYTE) => 0xff,
            Some(INDEX_SIZE_TWO_BYTES) => 0xffff,
            _ => u32::MAX,
        };
        s.set(out, SET_DA_PRIMITIVE_RESTART, &[t.restart as u32, all_ones]);
        s.set(out, SET_API_MANDATED_EARLY_Z, &[t.early_z as u32]);
        s.set(out, SET_RT_LAYER, &[if t.layer_from_shader { RT_LAYER_FROM_SHADER } else { 0 }]);
        s.set(out, OGL_SET_CULL, &[t.cull.is_some() as u32, t.front_face, t.cull.unwrap_or(CULL_BACK)]);
        match t.scissor {
            Some([x, y, sw, sh]) => {
                s.set(out, SET_SCISSOR_ENABLE,
                      &[1, x | (x + sw).min(0xffff) << 16, y | (y + sh).min(0xffff) << 16]);
            }
            None => {
                s.set(out, SET_SCISSOR_ENABLE, &[0]);
            }
        }
        for (i, (_, sc)) in t.more_viewports.iter().take(draw::VIEWPORTS - 1).enumerate() {
            let at = SET_SCISSOR_ENABLE + (i as u32 + 1) * SCISSOR_STRIDE;
            match *sc {
                Some([x, y, sw, sh]) => {
                    s.set(out, at, &[1, x | (x + sw).min(0xffff) << 16, y | (y + sh).min(0xffff) << 16]);
                }
                None => {
                    s.set(out, at, &[0]);
                }
            }
        }
        if let Some(ix) = &t.index {
            s.set(out, SET_INDEX_BUFFER_A, &[(ix.va >> 32) as u32, ix.va as u32]);
            s.set(out, SET_INDEX_BUFFER_SIZE_A, &[0, ix.bytes]);
            s.set(out, SET_INDEX_BUFFER_E, &[ix.size]);
        }
        s.set(out, SET_PRIMITIVE_TOPOLOGY, &[t.topology]);
        s.emitting = 0;
    }

    /// Words for subchannel 0 that are not state the shadow can track -
    /// reports, counters, an event's release - sent as they are: a
    /// SET_OBJECT through the shadow's own, every other method marked
    /// unknown (a report's address or a counter's enable is no longer
    /// what the shadow held). Headers must be incrementing (SEC_OP 1) or
    /// increment-once (5), all on subchannel 0.
    pub fn raw(&mut self, words: &[u32]) {
        let (s, out) = (&mut *self.shadow, &mut *self.out);
        let mut i = 0;
        while i < words.len() {
            let h = words[i];
            let (op, count, sub, method) = (h >> 29, ((h >> 16) & 0x1fff) as usize, (h >> 13) & 7, (h & 0xfff) << 2);
            assert!(sub == GR_SUBCHANNEL && (op == 1 || op == 5) && i + count < words.len() + 1);
            let data = &words[i + 1..i + 1 + count];
            if method == SET_OBJECT && op == 1 && count == 1 {
                s.object(out, data[0]);
            } else if op == 1 {
                s.always(out, method, data);
            } else {
                s.always_once(out, method, data);
            }
            i += 1 + count;
        }
    }

    /// Methods something outside the shadow has written - an indirect
    /// draw's fragment, fetched from memory the copy engine patched: their
    /// values are no longer known.
    pub fn forget(&mut self, methods: &[(u32, usize)]) {
        for &(m, n) in methods {
            self.shadow.unknown(m, n);
        }
    }

    /// `gpfifo::gr_clear_as` through the shadow.
    #[allow(clippy::too_many_arguments)]
    pub fn clear(&mut self, class_engine: u32, target: &ClearTarget, format: u32,
                 clip: (u32, u32, u32, u32), rgba: [u32; 4], semaphore_va: u64, payload: u32) {
        use crate::gpfifo::*;
        let (s, out) = (&mut *self.shadow, &mut *self.out);
        let (x, y, w, h) = clip;
        s.object(out, class_engine);
        s.set(out, GR_SET_COLOR_CLEAR_VALUE, &rgba);
        s.set(out, GR_SET_SURFACE_CLIP, &[(x & 0xffff) | (w << 16), (y & 0xffff) | (h << 16)]);
        s.set(out, GR_SET_CLEAR_SURFACE_CONTROL, &[0]);
        s.set(out, GR_SET_CT_SELECT, &[1]);
        s.set(out, GR_SET_COLOR_TARGET,
              &[((target.va >> 32) & 0xff) as u32, (target.va & 0xffff_ffff) as u32, target.pitch,
                target.height, format, GR_LAYOUT_PITCH, 1, 0, 0]);
        s.set(out, GR_SET_ZT_SELECT, &[0]);
        s.set(out, GR_SET_ANTI_ALIAS, &[0]);
        s.set(out, GR_SET_RENDER_ENABLE_OVERRIDE, &[GR_OVERRIDE_ALWAYS]);
        s.always(out, GR_CLEAR_SURFACE, &[GR_CLEAR_RGBA]);
        s.always(out, GR_REPORT_SEMAPHORE_A,
                 &[((semaphore_va >> 32) & 0xff) as u32, (semaphore_va & 0xffff_ffff) as u32,
                   payload, GR_REPORT_D_RELEASE_ONE_WORD]);
    }

    /// `depth::gr_clear_targets` through the shadow: a clear of any of a
    /// pass's targets.
    pub fn clear_targets(&mut self, class_engine: u32, t: &depth::Targets, clip: (u32, u32, u32, u32),
                         c: &depth::Clear, semaphore_va: u64, payload: u32) {
        use crate::gpfifo::*;
        let (s, out) = (&mut *self.shadow, &mut *self.out);
        s.object(out, class_engine);
        c.emit(t, clip, &mut |m, d| { s.set(out, m, d); });
        s.always(out, GR_CLEAR_SURFACE, &[c.word()]);
        s.always(out, GR_REPORT_SEMAPHORE_A,
                 &[((semaphore_va >> 32) & 0xff) as u32, (semaphore_va & 0xffff_ffff) as u32,
                   payload, GR_REPORT_D_RELEASE_ONE_WORD]);
    }

    /// The 3D engine idle before what follows - a copy engine reading
    /// what the draws above wrote. Both halves: the engine's own wait,
    /// and the host held until that engine is idle, since the copy
    /// engine takes its methods from the host and not from the 3D
    /// engine. With the first alone a copy could read memory a grid or
    /// a draw before it had not finished writing - which is how
    /// VKSYNC's indirect draw whose arguments a compute shader wrote
    /// drew nothing on the card (2026-12-24).
    pub fn wait_for_idle(&mut self, class_engine: u32) {
        let (s, out) = (&mut *self.shadow, &mut *self.out);
        s.object(out, class_engine);
        s.always(out, draw::WAIT_FOR_IDLE, &[0]);
        out.extend_from_slice(&crate::gpfifo::wait_for_engine(GR_SUBCHANNEL));
    }

    /// `draw::push_constants` through the shadow: the selector compared,
    /// the load always sent.
    pub fn push_constants(&mut self, class_engine: u32, va: u64, offset: u32, data: &[u32]) {
        self.load_constants(class_engine, va, draw::PUSH_BYTES, offset, data);
    }

    /// `draw::load_constants` through the shadow.
    fn load_constants(&mut self, class_engine: u32, va: u64, bytes: u32, offset: u32, data: &[u32]) {
        let (s, out) = (&mut *self.shadow, &mut *self.out);
        s.object(out, class_engine);
        s.set(out, draw::SET_CONSTANT_BUFFER_SELECTOR_A, &[bytes, (va >> 32) as u32, va as u32]);
        out.push(header_once(draw::LOAD_CONSTANT_BUFFER_OFFSET, 1 + data.len() as u32, GR_SUBCHANNEL));
        out.push(offset);
        out.extend_from_slice(data);
        s.unknown(draw::LOAD_CONSTANT_BUFFER_OFFSET, 2);
    }

    /// `draw::draw_params` through the shadow: the words always (each
    /// draw has its own), the binding only when it changed.
    pub fn draw_params(&mut self, class_engine: u32, va: u64, data: &[u32; 3]) {
        self.load_constants(class_engine, va, draw::DRAW_PARAMS_BYTES, 0, data);
        let (s, out) = (&mut *self.shadow, &mut *self.out);
        s.bind_cbuf(out, draw::VERTEX_BINDING, draw::DRAW_PARAMS_SLOT, Some((va, draw::DRAW_PARAMS_BYTES)));
    }

    /// The draw parameters' constant buffer bound for the vertex stage,
    /// without loading it: an indirect draw's fragment loads it.
    pub fn bind_draw_params(&mut self, va: u64) {
        let (s, out) = (&mut *self.shadow, &mut *self.out);
        s.bind_cbuf(out, draw::VERTEX_BINDING, draw::DRAW_PARAMS_SLOT, Some((va, draw::DRAW_PARAMS_BYTES)));
    }

    /// `gpfifo::gr_inline_write` through the shadow.
    pub fn inline_write(&mut self, class_engine: u32, dst_va: u64, data: &[u32]) {
        use crate::gpfifo::*;
        let (s, out) = (&mut *self.shadow, &mut *self.out);
        s.object(out, class_engine);
        s.set(out, GR_SET_RENDER_ENABLE_OVERRIDE, &[GR_OVERRIDE_ALWAYS]);
        for (k, chunk) in data.chunks(1024).enumerate() {
            let va = dst_va + k as u64 * 4096;
            s.always(out, GR_LINE_LENGTH_IN, &[chunk.len() as u32 * 4, 1, (va >> 32) as u32, va as u32]);
            out.push(header_once(GR_LAUNCH_DMA, 1 + chunk.len() as u32, GR_SUBCHANNEL));
            out.push(GR_LAUNCH_DMA_PITCH_FLUSH);
            out.extend_from_slice(chunk);
            s.unknown(GR_LAUNCH_DMA, 2);
        }
    }

    /// `draw::invalidate_texture_data` through the shadow.
    pub fn barrier(&mut self, class_engine: u32) {
        let (s, out) = (&mut *self.shadow, &mut *self.out);
        s.object(out, class_engine);
        s.always(out, draw::INVALIDATE_SHADER_CACHES, &[draw::FLUSH_SHADER_DATA]);
        s.always(out, draw::INVALIDATE_TEXTURE_DATA_CACHE, &[0]);
        s.always(out, draw::INVALIDATE_SHADER_CACHES_NO_WFI, &[draw::INVALIDATE_INSTRUCTION_AND_CONSTANT]);
    }

    /// The same, only what `b` asks (`draw::barrier_words`'s order).
    pub fn barrier_as(&mut self, class_engine: u32, b: draw::Barrier) {
        let (s, out) = (&mut *self.shadow, &mut *self.out);
        s.object(out, class_engine);
        if b.flush_data {
            s.always(out, draw::INVALIDATE_SHADER_CACHES, &[draw::FLUSH_SHADER_DATA]);
        } else if b.wait {
            s.always(out, draw::WAIT_FOR_IDLE, &[0]);
        }
        if b.texels {
            s.always(out, draw::INVALIDATE_TEXTURE_DATA_CACHE_NO_WFI, &[0]);
        }
        if b.constants {
            s.always(out, draw::INVALIDATE_SHADER_CACHES_NO_WFI, &[draw::INVALIDATE_INSTRUCTION_AND_CONSTANT]);
        }
    }
}

/// The pools and the constant buffer bindings of a draw that samples.
fn textures(s: &mut Shadow, out: &mut Vec<u32>, x: &Textures, geometry: bool) {
    use draw::*;
    let pools = (x.tic_va, x.tic_limit, x.tsc_va, x.tsc_limit);
    let same = s.memo.pools == pools;
    s.memo.pools = pools;
    s.group(out, POOLS, same, |s, out| {
        let sent = s.set(out, SET_TEX_HEADER_POOL_A, &[(x.tic_va >> 32) as u32, x.tic_va as u32, x.tic_limit])
            + s.set(out, SET_TEX_SAMPLER_POOL_A, &[(x.tsc_va >> 32) as u32, x.tsc_va as u32, x.tsc_limit]);
        // Once per command buffer, and again if a pool moved.
        if sent > 0 || !s.tex_invalidated {
            if s.dry {
                s.violations += 1;
            } else {
                s.always(out, INVALIDATE_TEXTURE_HEADER_CACHE_NO_WFI, &[0]);
                s.always(out, INVALIDATE_SAMPLER_CACHE_NO_WFI, &[0]);
                s.tex_invalidated = true;
            }
        }
        s.set(out, SET_SAMPLER_BINDING, &[0]);
    });

    let same = s.memo.sets == x.sets && s.memo.buffers == x.buffers && s.memo.push == x.push
        && s.memo.null == x.null_buffers && s.memo.geometry == geometry;
    s.memo.geometry = geometry;
    s.memo.sets = x.sets;
    s.memo.buffers = x.buffers;
    s.memo.push = x.push;
    s.memo.null = x.null_buffers;
    s.group(out, BINDINGS, same, |s, out| {
        for k in 0..BUFFERS as u32 {
            if x.null_buffers & (1 << k) != 0 {
                for &group in bind_groups(geometry) {
                    s.bind_cbuf(out, group, BUFFER_SLOT + k, None);
                }
            }
        }
        let push = [(x.push, if x.push != 0 { PUSH_BYTES } else { 0 })];
        let slots = push.iter().map(|b| (0u32, b))
            .chain(x.sets.iter().enumerate().map(|(n, b)| (1 + n as u32, b)))
            .chain(x.buffers.iter().enumerate().map(|(k, b)| (BUFFER_SLOT + k as u32, b)));
        for (slot, &(va, bytes)) in slots {
            if bytes == 0 {
                continue;
            }
            for &group in bind_groups(geometry) {
                s.bind_cbuf(out, group, slot, Some((va, bytes)));
            }
        }
    });
}

#[cfg(test)]
mod replay;
