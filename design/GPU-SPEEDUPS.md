# GPU speed-ups after DXVK draws (design, 2026-12-22)

Three speed-ups Sean approved for after DXVK draws, plus GPU priority for
leases. This is a design only. Nothing here has been built, booted or run.
Every register, method and control below was read from the header or source
named next to it (fetched 2026-12-22). Where a fact has not been checked on
this card it says **verify**.

Sources (licence, and how each is used):

| Source | Licence | Use |
|---|---|---|
| open-gpu-doc `classes/3d/clc797.h`, `clb097tex.h`, `classes/dma-copy/clc7b5.h`, `classes/host/clc56f.h` | MIT | method/field numbers, quoted |
| open-gpu-kernel-modules **535.183.01** (the firmware this kernel runs): `ctrla06c.h`, `ctrla06fgpfifo.h`, `ctrlc36f.h`, `ctrl2080fifo.h`, `ctrl2080gr.h`, `nvos.h`, `clc361.h`, `clc561.h`, `kernel_channel.c`, `kernel_channel_group_api.c`, `kernel_fifo_ga100.c`, `kernel_fifo_gv100.c`, `usermode_api.c`, `swref/published/turing/tu102/dev_mmu.h`, `dev_vm.h` | MIT | controls, structs, defaults, quoted |
| open-gpu-kernel-modules `main` (newer than 535) | MIT | only where it adds something; marked as such |
| Mesa `src/nouveau/nil/{image.rs,tiling.rs}`, `src/nouveau/vulkan/{nvk_cmd_draw.c,nvk_cmd_copy.c,nvk_image.c}` | MIT | layout algorithm and the CE/RT/ZT recipe. May be ported with its copyright notice kept |
| nouveau kernel | GPL-2 | facts only, nothing copied |

What the code does today (read 2026-12-22):

- **Every draw re-sends everything** (`userland/vulkan/src/cmd.rs::record_draw` →
  `nvpush::gpfifo::draw::draw_stream` → `words(t, true)`, `nvpush/src/lib.rs:1319`).
  Each draw sends the "ground" state again: `SET_OBJECT`, 14 single
  methods, 16 scissor disables and 31 stream disables (about 128 words).
  Then it re-sends the texture pools and invalidates the TIC/TSC caches,
  rebinds every constant buffer, and re-sends the target, viewport, all
  shader slots, all 16 attributes and the streams. It ends with a
  `REPORT_SEMAPHORE` release that nothing reads. That comes to roughly
  **300 words (1.2 KB) per draw**. Each draw also allocates two `Vec`s,
  and `submit_slot` copies every word into a ring slot with volatile
  stores.
- **All memory is system memory, and every image is pitch-linear**
  (`image.rs`: "every image is pitch-linear", one level, one layer, 2D
  only). The Vulkan driver reports a single heap and memory type
  (`instance.rs:544`). The kernel's `gpu::memory` hands out 4 KiB host
  frames, mapped `SystemCoherent`, `VOL=1`, kind `GENERIC` (0x06)
  (`nvmmu.rs::Builder::map`, which hard-codes both). The card's own
  memory is a freeing first-fit heap (`commands.rs::VRAM`). At boot it
  held 0x1900000..0x1675f8000, **5724 MiB free**
  (`runs/20261221-*-hardware.log`). Today only kernel structures use it,
  and they are written through the 1 MiB PRAMIN window. BAR1 is
  **8 GiB** on this card (resizable BAR, OBSERVED.md), and the windows
  over it are specified in PLAN.md ("BAR1 windows, specified") but not
  built.
- **Submission is a system call.** `gpu::submit` takes the global
  `CHANNELS` spin lock and writes the ring entry plus a kernel fence
  release into `KERNEL_VA`, a page in the channel's GPU address space.
  It then writes GP_PUT and rings the doorbell at `usermode + 0x90`.
  `gpu::wait` polls that fence in a `yield_now` loop, so a waiter
  **spins through the scheduler**. `vkWaitSemaphores` loops on
  `Sleep(1)`.
- **Program channels are privileged, ADMIN, and not in a TSG**
  (`gsp.rs::channel::flags_for` sets `PRIVILEGED`, bit 5;
  `INTERNAL_ADMIN_NO_NOTIFIERS`). The firmware wraps each one in an
  internal TSG that we have no handle to (`kernel_channel.c:320-366` at
  535). The comment at the top of `gpu.rs` already says this is a
  single-user bargain.

---

## Summary

| # | What | Main win | Rough size |
|---|---|---|---|
| 1 | Dirty-state tracking | ~300 → ~30–60 words per draw. No per-draw TIC/TSC invalidate, semaphore or heap allocation. | ~1,300 lines |
| 2 | VRAM + block-linear | Render targets and textures move from PCIe (~13–26 GB/s) to GDDR6 (~336 GB/s), with 2D-local layout. Block-linear is also **required** for depth buffers, mipmaps, arrays and cubes, which DXVK games need. | ~2,500 lines |
| 3 | User-mode submission | No kernel entry or global lock per submit. The bigger gain is that waits **sleep on an interrupt instead of spinning a core**. | ~1,800 lines |
| 4 | GPU priority for leases | A lease sets its holder's TSG interleave level and timeslice, and can unschedule everyone else ("GPU quiet"). This happens at grant time, so it costs nothing per frame. | ~800 lines |

**One security finding to act on before any of this.** Today a program's
pushbuffer can forge the kernel's fence. A user channel can write
`KERNEL_VA` (mapped writable, not privileged) and is itself privileged.
With a forged fence, `gpu::free` can return frames to the allocator while
the card's TLB still maps them. That is a GPU use-after-free of physical
memory another process may get next. §3.4 has the details. The fix (a
kernel-owned MMU channel and unprivileged program channels) is step B of
the build order. It is worth doing even if user-mode submission waits.

**Built 2026-12-23** (`gpu.rs`, "the kernel's own channel"): §3.2 steps 1
and 2 of §3.8, plus page-directory retirement on close. Not yet booted on
the card; `GPUSAFE.EXE` in the hardware boot is the test that answers the
**verify** items in §3.2 and open question 5.

---

## 1. Dirty-state tracking

> **Built 2026-12-22 (branch wt-dirty), not yet booted on the card.**
> `nvpush::state` (`Shadow`, `Recorder`) and the replay proof in
> `nvpush/src/state/replay.rs`; `cmd.rs` records through it. Where the
> build differs from the design below:
> - **Layer 2 is a memo, not Vulkan-call dirty bits.** Each group keeps
>   the inputs it was last emitted from and is skipped when they are
>   equal. The shadow remembers which group last wrote each method, and
>   any other write that changes one of those methods drops that group's
>   memo. Skipping is then provably only skipping words the shadow would
>   have dropped, with no rule table in `cmd.rs` to get wrong, and the
>   whole thing runs under `cargo test`. The §1.4 rules are subsumed:
>   a pipeline bind, a new target, a clear or a push changes inputs or
>   methods, and that is what drops the memo.
> - Ground is the memoised `GROUND` group, so it goes once per command
>   buffer in effect. Scissor 0's enable and the unused streams' enables
>   moved out of it (to the call state and the vertex input), because
>   draws change them.
> - The self-check (§1.5 B) is `Shadow::check`: on in the fuzz, and in
>   the driver with `MUNINN_VK_STATE=check`. `full` reproduces the old
>   words exactly. Counters (draws, words a draw) are logged at
>   `vkDestroyDevice`. Not built: p99, rdtsc cycles, the `vkdraws`
>   program, GPU timestamps.
> - Clears keep their report release. Only the per-draw one is gone.

### 1.1 Shape: two layers

**Layer 1: a method shadow. This is where correctness is enforced.**
Each command buffer keeps a copy of the 3D class's method file. Every word
sent to subchannel 0 goes through it. A run of consecutive methods is sent
only if at least one word differs from the shadow, or the shadow does not
know that method's value yet. Because clears, inline writes and draws all
write through the same shadow, nothing can clobber state behind its back.
For example, `gr_clear_as` sets `SURFACE_CLIP` to the clear rectangle;
the next draw sees the difference and sends its own clip again.

**Layer 2: group dirty bits. These are purely a CPU fast path.**
Recomputing a whole group (shaders, vertex input, descriptors) just to
find out the shadow already holds it wastes CPU time. So a draw only
recomputes groups whose dirty bit is set. In debug builds, every skipped
group is still recomputed and the build asserts that the shadow would
have sent nothing. A wrong invalidation rule then fails a test instead of
showing up as a wrong pixel.

The split also fixes where the code lives. **The shadow and the emitter
move into `nvpush`**, which is pure encoding and already tested on the
host (`mod same`). `cmd.rs` keeps only the Vulkan semantics: what is
bound, and which groups a Vulkan call dirties. The fuzz test in §1.5 can
then run under `cargo test` with no device.

### 1.2 Data structures

```rust
// nvpush::state (new). Pure, no_std + alloc.

/// The 3D class's methods 0x0000..0x4000, one u32 each, plus which are
/// known. 16 KiB + 512 B per command buffer.
pub struct Shadow {
    value: [u32; 0x1000],      // indexed by method >> 2
    known: [u64; 0x40],        // bit per method
    /// What BIND_GROUP_CONSTANT_BUFFER binds: the selector at bind
    /// time. Shadowed as derived state, not as method values.
    cbuf: [[Option<(u64, u32)>; 18]; 5],   // [group][slot] -> (va, bytes)
    bound_class: Option<u32>,  // last SET_OBJECT on subchannel 0
}

impl Shadow {
    pub fn forget(&mut self);                       // all unknown
    /// Send `data` at methods method, method+4, ... unless all known
    /// and equal. One INC header for the run. Returns words sent.
    pub fn set(&mut self, out: &mut Vec<u32>, method: u32, data: &[u32]) -> usize;
    /// Triggers and side-effect methods: always sent, never deduplicated
    /// (DRAW_*, CLEAR_SURFACE, LAUNCH_DMA, LOAD_CONSTANT_BUFFER*,
    /// INVALIDATE_*, WAIT_FOR_IDLE, REPORT_SEMAPHORE_*).
    pub fn always(&mut self, out: &mut Vec<u32>, method: u32, data: &[u32]);
    pub fn always_once(&mut self, out: &mut Vec<u32>, method: u32, data: &[u32]); // SEC_OP 5
    /// Bind cbuf slot `slot` of `group`: sends SELECTOR (through `set`)
    /// and BIND only if the derived binding differs.
    pub fn bind_cbuf(&mut self, out: &mut Vec<u32>, group: u32, slot: u32, b: Option<(u64, u32)>);
}

// nvpush::gpfifo::draw (reshaped): the state a draw needs, by group.
pub struct Target   { va: u64, pitch_or_width: u32, height: u32, format: u32,
                      memory: u32 /* SET_COLOR_TARGET_MEMORY */, zt: Option<DepthTarget>,
                      clip: (u32, u32) }
pub struct Viewport { xywh_nf: [f32; 6] }
pub struct Raster   { cull: Option<u32>, front: u32, depth_bias: [f32; 3] /* later */ }
pub struct Shaders  { vs: (u64, u32, u32), fs: (u64, u32, u32) }
pub struct VertexInput { attributes: [u32; 16], strides_divisors: [(u32, u32); 32], used: u32 }
pub struct Streams  { va_bytes: [(u64, u32); 32] }
pub struct Bindings { sets: [(u64, u32); 4], buffers: [(u64, u32); 11], null: u16, push: u64 }
pub struct Call     { topology: (u32, u32), restart: bool, index: Option<Index>,
                      first_vertex: u32, count: u32, instances: (u32, u32), base_vertex: i32 }

/// Replaces `draw_stream`. Writes straight into the command buffer's
/// word vector: no Vec per draw.
pub struct Recorder<'a> { shadow: &'a mut Shadow, out: &'a mut Vec<u32>, class: u32 }
impl Recorder<'_> {
    pub fn ground(&mut self, zero_va: u64);           // once per command buffer
    pub fn pools(&mut self, tic: (u64, u32), tsc: (u64, u32));
    pub fn target(&mut self, t: &Target);
    pub fn viewport(&mut self, v: &Viewport);
    pub fn scissor(&mut self, s: Option<[u32; 4]>);
    pub fn raster(&mut self, r: &Raster);
    pub fn shaders(&mut self, s: &Shaders);
    pub fn vertex_input(&mut self, v: &VertexInput);
    pub fn streams(&mut self, s: &Streams, mask: u32);
    pub fn bindings(&mut self, b: &Bindings, sets_mask: u8, buffers_mask: u16);
    pub fn draw(&mut self, c: &Call);
}
```

```rust
// userland/vulkan/src/cmd.rs: CommandBuffer gains
dirty: Dirty,               // u32 bitflags, below
dirty_streams: u32,         // one bit per vertex binding
dirty_sets: u8,             // one bit per descriptor set
dirty_buffers: u16,         // one bit per uniform-buffer slot
shadow: Box<nvpush::state::Shadow>,   // kept across vkBeginCommandBuffer for its room
ground_sent: bool,
last_pipeline: *const Pipeline,
last_layout: vk::PipelineLayout,
```

`Dirty` groups: `GROUND`, `POOLS`, `TARGET`, `VIEWPORT`, `SCISSOR`,
`RASTER` (cull, front face, later depth bias and polygon mode), `BLEND`
(enables, equations, constants), `DEPTH_STENCIL` (once depth exists),
`SHADERS`, `VERTEX_INPUT`, `STREAMS`, `INDEX`, `BINDINGS`, `PRIMITIVE`
(topology, restart).

### 1.3 Method groups (all NVC797, `clc797.h`; addresses as `nvpush` names them)

| Group | Methods |
|---|---|
| ground | SET_OBJECT, CHECK_SPH_VERSION 0x16a8, SET_RENDER_ENABLE_C 0x1558, SET_RENDER_ENABLE_OVERRIDE 0x1944, SET_WINDOW_ORIGIN 0x13ac, SET_WINDOW_OFFSET_X 0x0df8, SET_VIEWPORT_PIXEL 0x1924, SET_VIEWPORT_SCALE_OFFSET 0x192c, SET_VIEWPORT_CLIP_CONTROL 0x193c, SET_PRIMITIVE_TOPOLOGY_CONTROL 0x1948, SET_CT_MRT_ENABLE 0x0fac, SET_ANTI_ALIAS_ENABLE 0x1534, SET_ANTI_ALIAS 0x15d0, SET_SHADER_LOCAL_MEMORY_WINDOW 0x077c, SET_ATTRIBUTE_DEFAULT 0x1610, SET_VERTEX_STREAM_SUBSTITUTE_A 0x0f84, SET_SCISSOR_ENABLE(1..15), SET_VERTEX_STREAM_A_FORMAT(unused streams) |
| pools | SET_TEX_HEADER_POOL_A 0x1574, SET_TEX_SAMPLER_POOL_A 0x155c, SET_SAMPLER_BINDING 0x1234 |
| target | SET_SURFACE_CLIP 0x0ff4, SET_CT_SELECT 0x121c, SET_COLOR_TARGET_A..LAYER (0x0800 + 64·j, 9 words), SET_ZT_SELECT 0x1538; later SET_ZT_A..ARRAY_PITCH 0x0fe0..0x0ff0 and SET_ZT_SIZE_A..C 0x1228..0x1230 |
| viewport | SET_VIEWPORT_SCALE_X.. (0x0a00, 6 words), SET_VIEWPORT_CLIP_HORIZONTAL.. (0x0c00, 4 words) |
| scissor | SET_SCISSOR_ENABLE(0) 0x0e00 (3 words) |
| raster | OGL_SET_CULL 0x1918 (3 words) |
| blend | SET_BLEND 0x1360, SET_BLEND_COLOR_OP.. 0x1340, SET_BLEND_CONST_RED.. 0x131c |
| shaders | SET_PIPELINE_SHADER(slot) 0x2000 + 64·slot, the five words at 0x200c + 64·slot |
| vertex input | SET_VERTEX_ATTRIBUTE_A 0x1160 (16 words), stream FORMAT stride/enable (0x1c00 + 16·s), SET_VERTEX_STREAM_INSTANCE_A 0x1880 + 4·s, FREQUENCY 0x1c0c + 16·s |
| streams | FORMAT address words (0x1c04/0x1c08 + 16·s), SET_VERTEX_STREAM_SIZE_A 0x0600 + 8·s |
| index | SET_INDEX_BUFFER_A 0x17c8, SIZE_A 0x0238, E 0x17d8 |
| bindings | SET_CONSTANT_BUFFER_SELECTOR_A 0x2380 (3 words), BIND_GROUP_CONSTANT_BUFFER 0x2410 + 32·group (derived) |
| primitive | SET_PRIMITIVE_TOPOLOGY 0x1970, SET_DA_PRIMITIVE_RESTART 0x1644 (2 words) |
| per draw (through the shadow) | SET_VERTEX_ID_BASE 0x1118, SET_GLOBAL_BASE_VERTEX_INDEX 0x1434 (2 words) |
| triggers (always) | SET_DRAW_CONTROL_A.. 0x0260, DRAW_VERTEX_ARRAY_BEGIN_END_A 0x0270, DRAW_INDEX_BUFFER_BEGIN_END_A 0x0268, CLEAR_SURFACE 0x19d0, LAUNCH_DMA 0x01b0, LOAD_CONSTANT_BUFFER_OFFSET 0x238c / LOAD_CONSTANT_BUFFER 0x2390, INVALIDATE_* (0x1424, 0x1428, 0x1288, 0x1338, 0x0da4), WAIT_FOR_IDLE 0x0110, REPORT_SEMAPHORE_A..D 0x1b00 |

Push constants stay as they are: inline `LOAD_CONSTANT_BUFFER` writes in
stream order (NVK's way). Those writes move the selector, and the shadow
tracks the selector, so the next `BIND_GROUP` cannot bind the wrong one.

### 1.4 Invalidation rules

| Event | Shadow | Dirty |
|---|---|---|
| `vkBeginCommandBuffer` / `vkResetCommandBuffer` / pool reset | `forget()`; `ground_sent = false` | ALL |
| first GR word of a command buffer | sends SET_OBJECT + ground (about 128 words once per command buffer, not per draw) | — |
| `vkCmdBindPipeline(p)`, `p == last_pipeline` | — | nothing |
| `vkCmdBindPipeline(p)`, different pipeline | — | SHADERS, VERTEX_INPUT, PRIMITIVE, BLEND, RASTER (static parts), VIEWPORT/SCISSOR if the pipeline makes them static, STREAMS for every binding whose stride comes from the pipeline. If the layout differs from `last_layout`, also BINDINGS (the uniform-buffer slot numbering `BUFFER_SLOT + k` depends on the layout) |
| `vkCmdBindVertexBuffers{,2}(first, n)` | — | `dirty_streams` bits first..first+n (and VERTEX_INPUT if strides are given dynamically) |
| `vkCmdBindIndexBuffer{,2}` | — | INDEX |
| `vkCmdSetViewport*` / `Scissor*` | — | VIEWPORT / SCISSOR |
| `vkCmdSetCullMode`, `SetFrontFace`, `SetDepthBias` | — | RASTER |
| `vkCmdSetBlendConstants` | — | BLEND |
| `vkCmdBindDescriptorSets{,2}` | — | `dirty_sets` bits, `dirty_buffers` for the slots `bind_sets` rewrote |
| `vkCmdPushConstants*` | trigger words sent now | BINDINGS only the first time (binding slot 0) |
| `vkCmdBeginRendering` | clears go through the shadow | TARGET |
| `vkCmdEndRendering` | — | TARGET (the next pass must re-establish it) |
| `vkCmdClear*` (3D clear) | through the shadow | TARGET (the clip was changed) |
| `vkCmdUpdateBuffer` (3D inline write) | through the shadow | — |
| copies and fills (copy engine, subchannel 4) | untouched: the copy engine is not GR | — |
| barriers | INVALIDATE_* are triggers | — |
| `vkCmdExecuteCommands` (secondary buffers; not implemented yet) | primary `forget()` afterwards | ALL except the render-pass *description*. TARGET is still set dirty so the methods are re-sent |
| secondary begin with RENDER_PASS_CONTINUE | its own `forget()` | ALL; target from the inheritance info |
| submission boundary | nothing extra: each command buffer starts from `forget()`. A pushbuffer never depends on the one before it, which is the property `cmd.rs` promises today ("a draw never depends on what an earlier one left behind"), now per command buffer instead of per draw | — |

Removed outright:

- The per-draw `INVALIDATE_TEXTURE_HEADER_CACHE_NO_WFI` /
  `INVALIDATE_SAMPLER_CACHE_NO_WFI`. They are sent once at the start of
  each command buffer instead, exactly as NVK does in
  `nvk_cmd_buffer_begin_graphics` (`nvk_cmd_draw.c:788`). The CPU writes
  TIC/TSC entries before submitting, and Vulkan forbids updating a
  descriptor while it is in use, so invalidating at command-buffer start
  is enough.
- The per-draw `REPORT_SEMAPHORE` release to `REPORT_AT + 16`. Nothing
  reads it.

Why sharing GR state across command buffers is safe even though one
process's VkDevices share its single channel: every command buffer begins
with everything unknown. Other channels never see this state, because GR
context switching saves and restores the whole class state per context.

### 1.5 Proving identical rendering: the pushbuffer diff test

**A. Host replay-equivalence fuzz (`cargo test -p nvpush`), the main gate.**

1. `nvpush::replay` (new, test-only or `pub` for tools) decodes a
   pushbuffer: header SEC_OP 1 (INC) and 5 (ONE_INC) as `header` /
   `header_once` encode them, plus 3 (NON_INC) and 4 (IMMD) for
   completeness. It applies writes to a register map per subchannel, and
   interprets the few methods with semantics:
   - `BIND_GROUP_CONSTANT_BUFFER` binds the current selector, giving a
     derived binding table.
   - `LOAD_CONSTANT_BUFFER_OFFSET` / `LOAD_CONSTANT_BUFFER` are memory
     writes at (selector address + offset), appended to a write log.
   - INVALIDATE_* and WAIT_FOR_IDLE are events in the log.
2. At every trigger (DRAW_*, CLEAR_SURFACE, LAUNCH_DMA) it takes a
   snapshot: the values of every *state* method (all non-trigger methods
   ever written), the cbuf binding table, and the length and hash of the
   write log.
3. A seeded generator produces random command sequences: 1–3 pipelines,
   viewport and scissor changes, vertex and index binds, descriptor sets,
   push constants, clears, inline writes, barriers and draws. It feeds
   each sequence to the old `draw_stream` (which stays under
   `#[cfg(test)]` as the reference, like `old_stream` today) and to the
   new `Recorder`.
4. **Pass if the two snapshot sequences are identical**, apart from the
   removed per-draw semaphore and cache invalidations. Those are checked
   separately: one TIC/TSC invalidate per command buffer, before its
   first draw. Run 10,000 sequences per `cargo test`. A failing seed
   prints a minimal reproducing sequence.
5. Golden check: the first draw of a fresh command buffer in shadow mode
   decodes to the same snapshot as today's stream, so the boot triangle's
   word-for-word tests keep their meaning.

**B. Debug self-check.** With `debug_assertions`, every group skipped
because it was clean is recomputed into a scratch `Vec` through a cloned
shadow. Any word that would have been sent is a panic naming the group and
the Vulkan call that should have dirtied it.

**C. On hardware.** The driver gets a switch, `MUNINN_VK_STATE=full|shadow`
(the registry or environment mechanism the Win32 layer already has). The
existing programs (`vktri`, `vkquad`, `vklit`, `vkspin`, `vkheap`, and the
DXVK triangle once it draws) render N frames in each mode. A copy-engine
readback of the final image is hashed, and the hashes must match exactly.

### 1.6 Expected gain and how to measure it

Estimates, from counting today's encoder:

- **Words per draw:** about 300 today, for a typical DXVK draw with 1–2
  streams, 4–6 cbufs and push constants. Afterwards, about 30–60: the
  draw call (~12), call state (~10), and whatever changed, usually
  1–3 cbuf rebinds at 8 words each plus a vertex or index rebind. That
  is **5–10× fewer pushbuffer bytes**. At 5k draws per frame it is about
  6 MB down to under 1 MB per frame. The volatile word-by-word copy in
  `submit_slot` shrinks in proportion.
- **CPU per `vkCmdDraw*`:** two heap allocations and about 300 pushes
  become a handful of compares. Likely 3–10× less time recording.
- **GPU front end:** with tiny draws, no more per-draw texture
  header/sampler cache invalidations and no per-draw report release.
  Draw-bound scenes should improve noticeably. Fill-bound scenes will not
  change.

Measured by:

- driver counters printed at `vkDestroyDevice`: words per draw (mean,
  p99), draws per command buffer, bytes submitted, and rdtsc cycles in
  `record_draw`;
- a new `vkdraws` program: 1k and 10k small quads in three patterns
  (same pipeline with a changing VB offset and push constant; two
  pipelines alternating; a new descriptor set per draw);
- GPU time per frame from timestamped reports: `REPORT_SEMAPHORE_D`
  with `STRUCTURE_SIZE_FOUR_WORDS` (0 at bit 28) writes a payload plus a
  64-bit PTIMER timestamp, at frame start and end.

Both modes are compared on the same build.

### 1.7 Risks

- A missing dirty rule gives a stale value and a wrong pixel. Layer 1
  plus the self-check and the fuzz test exist for exactly this.
- Methods with hidden side effects that get deduplicated. The trigger
  list must be complete, and anything new that `nvpush` learns defaults
  to `always` until it is classified.
- 16.5 KiB of shadow per command buffer. DXVK keeps tens of command
  buffers, so this is under 1 MiB. The shadow survives `vkBeginCommandBuffer`.

### 1.8 Build order and size

1. `nvpush::state::Shadow` and `replay`, with unit tests: ~450 lines.
2. `Recorder`, with `draw_stream` re-expressed through it (the old one
   kept under `cfg(test)`): ~350.
3. `cmd.rs` dirty bits and rules, `clear` and inline writes through the
   shadow, ground state once per command buffer: ~300 changed.
4. Fuzz generator and golden tests: ~250.
5. The `vkdraws` benchmark and counters: ~200.

**About 1,300 lines.** Userland only: no kernel change and no new firmware
risk, which is why it goes first.

---

## 2. VRAM and block-linear images

### 2.1 Why both, and why block-linear is not optional

- **Bandwidth.** GA106 laptop: 6 GiB GDDR6, 192-bit bus. At this part's
  14 Gbps that is about **336 GB/s** (data rate not read from this
  card; **verify** with the benchmark). Today every render-target write,
  depth access and texture fetch crosses PCIe instead (gen4 ×8/×16 is
  ~13–26 GB/s in practice; this laptop's link width is unmeasured).
- **Functionality.** A pitch TIC is only legal as `TWO_D_NO_MIPMAP`
  (PLAN.md, "pitch-linear sampling is legal for 2D-no-mipmap"). The
  depth target has **no pitch layout at all**: `SET_ZT_*` has
  `SET_ZT_BLOCK_SIZE` and no LAYOUT field (`clc797.h:1714`). Without
  block-linear there is no depth buffer, and no mipmaps, arrays, cubes or
  3D textures. DXVK games use all of them.
- **Locality.** A pitch surface puts vertically adjacent texels in
  different 32-byte sectors. A block-linear GOB (64 B × 8 rows, 512 B in
  32 B sectors) keeps 2D neighbourhoods together for the texture cache
  and the ROP.

### 2.2 The pieces

**(a) A user VRAM allocator in the kernel.** This is a new `gpu` op,
`MEMORY_VRAM(bytes, flags)`:

1. `vram_take(bytes.next_multiple_of(64 KiB), align)`. Use 2 MiB
   alignment when the size is ≥ 2 MiB, so a dual-PDE leaf can map it
   (`nvmmu::two_meg_possible`).
2. **Scrub before handing it over.** The heap returns whatever the last
   owner left (`commands.rs:6978`), so this is a cross-process leak
   otherwise. Scrub with the copy engine on the kernel MMU channel (§3.2),
   using physical addressing so no mapping is needed: `SET_DST_PHYS_MODE`
   (0x264) `TARGET_LOCAL_FB` (0), and `LAUNCH_DMA` with `DST_TYPE_PHYSICAL`
   (bit 13), `REMAP_ENABLE` (bit 10) and a zero constant, like
   `ce_fill_rect`. Then wait on a kernel-only fence. PRAMIN is not an
   option: "seconds per buffer" (`commands.rs:6936`).
3. Map it into the channel's GPU VA in a **separate VRAM zone**
   (proposal: 0x80_0000_0000 and up). Keep 2 MiB regions single-sized:
   all 64 KiB pages or all 4 KiB, never mixed. That avoids depending on
   how the MMU resolves a dual PDE with both halves live. PTE:
   `Aperture::Video` (0), **VOL = 0** so L2 caches it (today's builder
   forces VOL = 1, which is right for snooped sysmem and wrong here),
   PRIVILEGE 0, and the kind chosen by the caller.
4. If `HOST_VISIBLE` is asked for: a BAR1 window over the range, exactly
   as specified in PLAN.md "BAR1 windows, specified". That means
   adopting the firmware's root at `BAR1_PDE_BASE` (static info offset
   2088), splicing in our own subtree, invalidating through 0xb830a0/a4/b0,
   and never touching a populated entry. The BAR1 range is then mapped
   into the process **write-combining** (`aperture.rs` WC flags, as user
   pages with `USER_ACCESSIBLE | NO_EXECUTE`). BAR1 is 8 GiB here, so
   all of VRAM fits.
5. Issue the TLB invalidate through the kernel MMU channel (§3.2), wait,
   and return `(cpu or 0, gpu)`.

Freeing reverses this: CPU unmap and shootdown, BAR1 PTE clear and BAR1
invalidate, GPU PTE clear and channel TLB invalidate (waited for), then
`vram_give`.

**(b) `nvmmu::Builder` changes.**

- `map(va, phys, aperture, writable, privileged, kind, volatile, page)`:
  kind and VOL become parameters.
- Both leaf sizes under one hierarchy. The builder keeps big and small
  tables side by side, and `dual_directory` is written with whichever
  half exists for that 2 MiB region.
- 2 MiB PDE leaves for large aligned VRAM allocations.

**(c) Page tables in VRAM (optional, measured).** Today a TLB miss walks
five levels of tables in uncached host memory over PCIe. Moving a
channel's tables to VRAM (written through a BAR1 window, or BAR2 adopted
the same way, as PLAN.md suggests) removes that. Do it only if the
random-access texture benchmark shows walk-bound behaviour **after**
64 KiB pages, which already cut misses 16×.

**(d) Vulkan memory types** (`instance.rs`):

| type | flags | backing | for |
|---|---|---|---|
| 0 | DEVICE_LOCAL | VRAM | images, render targets, static buffers |
| 1 | DEVICE_LOCAL \| HOST_VISIBLE \| HOST_COHERENT | VRAM through BAR1, WC | dynamic buffers. DXVK uses this when the device-local heap is host-visible (ReBAR) |
| 2 | HOST_VISIBLE \| HOST_COHERENT \| HOST_CACHED | sysmem, snooped (today's memory) | staging, readback (WC reads from BAR1 are very slow) |

Heaps: heap 0 is VRAM (the free size minus a kernel reserve, about
5.5 GiB); heap 1 is system memory. Coherence for type 1: the CPU's WC
writes are flushed by `sfence` before the doorbell. The writes to BAR1
and the doorbell write to BAR0 go to the same device and are posted in
order.

**(e) Image layout: a port of nil (MIT).** The algorithm is
`nil::Tiling::choose` plus `Image::new_tiled`:

- **GOB** 64 B × 8 rows × 1 deep = 512 B (`nil_tiling.rs:159-168`).
  The GOB type is `TuringColor2D` for colour and `FermiZS` for depth on
  Turing and later (`GOBType::choose`). It matters only for CPU access.
  The engines tile and untile themselves.
- **Block (tile) size** in GOBs, as log2: `x_log2 = 0` always ("tiles are
  always 1 GOB wide", `nvk_cmd_copy.c`). For 2D, `y_log2` comes from the
  height in pixels: ≥86 → 4, ≥43 → 3, ≥22 → 2, ≥11 → 1, else 0. For 3D,
  `z_log2` comes from the depth: ≥11 → 4, ≥6 → 3, ≥3 → 2, 2 → 1. Images
  with a 2D-view usage get `z_log2 = 0`. Then `clamp` caps
  `y_log2 ≤ ceil_log2(height in GOBs)` and likewise for z, and resets
  `x_log2` when the extent is smaller than a tile. The hardware clamps the
  same way at each mip level (`nil_tiling.rs:250-280, 381-440`).
- **Levels:** for each level, `lvl_tiling = tiling.clamp(lvl_extent_B)`.
  The level extent is aligned to `lvl_tiling.extent_B()`, `row_stride_B`
  is the aligned width, `offset_B` is the running layer size, and the
  layer size grows by the aligned extent's size.
  `array_stride_B = layer_size.next_multiple_of(level0 tile size)`.
  Image alignment is the level-0 tile size, at least 4 KiB, and 64 KiB if
  big-page mapped (`nil_image.rs` `new_tiled`, 302-465).
- **PTE kind** (`tu102_choose_pte_kind`, `nil_image.rs:776`; values from
  `tu102/dev_mmu.h:97-112`). Uncompressed for now:

  | format | kind |
  |---|---|
  | colour, D32_SFLOAT | `GENERIC_MEMORY` 0x06 |
  | D16_UNORM | `Z16` 0x01 |
  | D24_UNORM_S8_UINT, X8_D24 | `S8Z24` 0x03 (pipe `Z24_UNORM_S8_UINT`; note the name order is inverted) |
  | (pipe `S8_UINT_Z24_UNORM`) | `Z24S8` 0x05 |
  | D32_SFLOAT_S8_UINT | `ZF32_X24S8` 0x04 |
  | S8_UINT | `S8` 0x02 |
  | linear (pitch) images | 0 (`PITCH`), as `new_linear` sets |

  Compressible kinds (0x08–0x0E) were deferred here, as needing tag lines
  and a backing store that belong to RM. RM's firmware has set both up by
  the time the kernel runs; render targets use them since 2026-12-28
  (COMPRESSION.md).

- **Kind lives in the mapping, not the memory.** DXVK suballocates images
  out of large allocations. So an image whose kind is not the memory's
  (depth kinds) gets an **alias mapping**: the same frames at a new GPU
  VA with the image's kind. This is what NVK does (`nvk_image.c:1229-1238`:
  a separate VA mapped with `plane->nil.pte_kind`). New op:
  `ALIAS(memory, offset, bytes, kind) → gpu_va`, page-aligned
  (64 KiB in the VRAM zone).

**(f) TIC for block-linear** (`clb097tex.h`, `TEXHEAD_BL`, bits within
the 256-bit header):

| field | bits | value |
|---|---|---|
| ADDRESS_BITS31TO9 | 63:41 (dw1 31:9) | address must be 512-aligned (GOB) |
| GOB_DEPTH_OFFSET | 38:37 | 0 |
| ADDRESS_BITS47TO32 | 79:64 (dw2 15:0) | |
| HEADER_VERSION | 87:85 (dw2 23:21) | `SELECT_BLOCKLINEAR` = 3 (pitch is 2) |
| GOBS_PER_BLOCK_WIDTH / HEIGHT / DEPTH | 98:96 / 101:99 / 104:102 (dw3 2:0, 5:3, 8:6) | 0 / `y_log2` / `z_log2` |
| TILE_WIDTH_IN_GOBS | 108:106 | 0 |
| GOB3D | 109 | 0 for 2D |
| LOD quality bits | 112..114 | as today (0b111 at dw3 18:16) |
| MAX_MIP_LEVEL | 127:124 (dw3 31:28) | levels − 1 |
| WIDTH_MINUS_ONE | 143:128 | |
| TEXTURE_TYPE | 154:151 | TWO_D 1, THREE_D 2, CUBEMAP 3, TWO_D_ARRAY 5, CUBEMAP_ARRAY 8 (no more `TWO_D_NO_MIPMAP` 7) |
| HEIGHT_MINUS_ONE / DEPTH_MINUS_ONE | 175:160 / 189:176 | depth − 1 or layers − 1 |
| RES_VIEW_MIN/MAX_MIP_LEVEL | 227:224 / 231:228 | the view's level range |

Everything else stays as `nvpush::tex::tic_2d` writes it today: dw0
components and sources, the anisotropy constants in dw6, and the border
size in dw4. Add `tex::tic_bl(...)` beside `tic_2d`, with a word-for-word
test against hand-worked values.

**(g) Render target and depth target** (`clc797.h`; recipe from
`nvk_cmd_draw.c:1296-1451`):

- `SET_COLOR_TARGET_MEMORY(j)` at 0x0814 + 64·j: BLOCK_WIDTH 3:0 = 0,
  BLOCK_HEIGHT 7:4 = `y_log2`, BLOCK_DEPTH 11:8 = `z_log2`, **LAYOUT 12:12
  = 0 (BLOCKLINEAR)** (pitch is 1, which is today's `GR_LAYOUT_PITCH`),
  THIRD_DIMENSION_CONTROL 16 = 0 for arrays and 1 for 3D.
  `SET_COLOR_TARGET_WIDTH` is **`row_stride_B / bytes_per_pixel`**
  (pixels) under block-linear. Under pitch it is bytes. HEIGHT is in
  pixels. THIRD_DIMENSION is the number of layers, ARRAY_PITCH is
  `array_stride_B >> 2`, and LAYER is the base layer.
- Depth: `SET_ZT_A/B` 0x0fe0/0x0fe4 take the address. `SET_ZT_FORMAT`
  0x0fe8 takes Z16 0x13, Z24S8 0x14, X8Z24 0x15, S8Z24 0x16, ZF32 0x0A,
  ZF32_X24S8 0x19 or S8 0x17. `SET_ZT_BLOCK_SIZE` 0x0fec: width 0,
  height `y_log2`, depth 0. `SET_ZT_ARRAY_PITCH` 0x0ff0 is
  `array_stride_B >> 2`. `SET_ZT_SIZE_A` 0x1228 is the row stride in
  pixels and `SIZE_B` 0x122c is the height. `SIZE_C` 0x1230 is
  third_dimension = layers with CONTROL 0. `SET_ZT_SELECT` 0x1538 is 1.
  Depth test and write go through SET_DEPTH_TEST 0x12cc,
  SET_DEPTH_WRITE 0x12e8 and SET_DEPTH_FUNC 0x130c (OGL_* 0x200–0x207).
  These form the DEPTH_STENCIL group of §1.

**(h) Copy-engine copies between pitch and block-linear** (`clc7b5.h`;
recipe from `nvk_cmd_copy.c:225-365`):

- `OFFSET_IN_UPPER/LOWER`, `OFFSET_OUT_UPPER/LOWER` (0x400..0x40c),
  `PITCH_IN/OUT` 0x410/0x414 (for a block-linear side this is its
  `row_stride_B`), `LINE_LENGTH_IN` 0x418 = width × bytes per pixel,
  `LINE_COUNT` 0x41c = rows.
- Block-linear source: `SET_SRC_BLOCK_SIZE` 0x728 {WIDTH 3:0 = 0,
  HEIGHT 7:4 = `y_log2`, DEPTH 11:8 = `z_log2`, GOB_HEIGHT 15:12 =
  `GOB_HEIGHT_FERMI_8` (1)}. `SET_SRC_WIDTH` 0x72c = `row_stride_B`
  (bytes, since there is no remap; NVK: "stride divided by bpp" times
  component bytes). `SET_SRC_HEIGHT` 0x730, `SET_SRC_DEPTH` 0x734,
  `SET_SRC_LAYER` 0x738. The origin goes to **`SRC_ORIGIN_X` 0x744
  (bytes) / `SRC_ORIGIN_Y` 0x748**, the Pascal-and-later form, not
  `SET_SRC_ORIGIN`.
- The destination mirrors this at 0x70c..0x71c, with `DST_ORIGIN_X/Y` at
  0x74c/0x750.
- `LAUNCH_DMA` 0x300: SRC_MEMORY_LAYOUT bit 7 and DST_MEMORY_LAYOUT
  bit 8 are **0 for block-linear** and 1 for pitch. MULTI_LINE_ENABLE
  bit 9, FLUSH_ENABLE bit 2. DATA_TRANSFER_TYPE 1:0: NVK uses PIPELINED.
  `cmd.rs::copy` uses NON_PIPELINED plus a release and acquire around
  **every** region. Changing that to pipelined copies, with ordering left
  to barriers, is a separate win (see 2.4).
- Array layers and 3D slices are one launch each, with the address
  stepped by `array_stride_B` (NVK's loop).

**(i) Swapchain.** Window surfaces stay as they are: the compositor's
pitch-linear sysmem images. The game renders into a VRAM block-linear
image. At `vkQueuePresentKHR` the driver adds one CE copy into the
window's surface, which detiles it (BL → pitch). That is one PCIe write
of the finished frame, about 8 MB at 1080p, about 1.3 GB/s at 165 Hz,
instead of every ROP access crossing PCIe. Scanning out of VRAM directly
belongs to the page-flip chapter in PLAN.md.

### 2.3 Proving it renders the same

1. **Layout oracle on the host.** Port nil's `Tiling`/`Image`
   (MIT, notice kept) together with its own test vectors, then add tests
   for this card's formats: offsets, strides and sizes for a list of
   (format, extent, levels, layers).
2. **Three-way on hardware.** These catch errors that cancel out in a
   round trip:
   - (i) CE upload pitch → BL, CE readback BL → pitch: bytes equal.
   - (ii) Upload a pattern pitch → BL, **sample it** with the BL TIC in
     a shader that writes each texel to a pitch buffer, and compare with
     the source. A wrong block height that the CE applies symmetrically
     is still caught by the texture unit.
   - (iii) Render the same scene into a pitch sysmem target (today's
     path) and a BL VRAM target, detile the second, and compare hashes.
3. **Depth.** A test that is impossible today: two overlapping
   triangles with depth test LESS, in both submission orders, give the
   same image.
4. **CPU oracle (optional).** A port of nil's `CopyGOBTuring2D` for one
   readback check, so the hardware isn't checking itself.

### 2.4 Expected gain and how to measure it

All of this is measured with GPU timestamps (§1.6), on a new `vkbench`
with four cases:

| case | expectation |
|---|---|
| full-screen quads, N× overdraw, blend on: sysmem-pitch vs VRAM-pitch vs VRAM-BL | VRAM-pitch should be many times faster, bounded by PCIe today. BL adds ROP efficiency on top |
| texture sampling, large texture, rotated and minified, mips on: pitch (no mips possible) vs BL with mips | large, though partly not comparable: this is the mipmapping that pitch cannot do |
| CE copy GB/s: sysmem → VRAM, VRAM → VRAM, BL ↔ pitch | establishes the upload budget for DXVK's staging |
| a DXVK sample frame (once it draws) | the number Sean cares about |

Also measured: `cmd.rs::copy`'s per-region release and acquire against
pipelined copies with barrier ordering. Every copy currently drains the
copy engine.

### 2.5 Risks

- **BAR1 under GSP.** The firmware owns the root, and the console's
  scanout runs through it. PLAN.md's hard rules apply: never touch a
  populated entry, and never send `UPDATE_BAR_PDE` for BAR1.
- **VRAM scrubbing correctness and cost.** The CE fill must be waited
  for before the PTEs go live. Fill rate is expected around 100+ GB/s
  (**verify**).
- **Wrong kinds or alias mappings.** If the ZROP reads a depth surface
  through a GENERIC mapping, it may misinterpret it. Follow nil's table,
  and test D24S8 specifically.
- **Fragmentation.** The heap is first-fit and DXVK allocates big chunks,
  so it is acceptable at first.
- **No eviction yet.** VRAM exhaustion returns
  `ERROR_OUT_OF_DEVICE_MEMORY`, and DXVK falls back to the sysmem heap.
- **TLB thrash** while the page tables stay in sysmem. Measured; see
  2.2(c).
- **Compression was left out** of this plan, and forgoes some
  render-target bandwidth (often cited as tens of percent). Done since for
  render targets: COMPRESSION.md.

### 2.6 Build order and size

1. Builder: kind/VOL/page-size parameters, mixed leaves, 2 MiB leaves,
   with host tests: ~250 lines.
2. Kernel MMU channel with its CE: physical fill, scrub, TLB invalidates
   (shared with §3): ~300, counted in §3.
3. `MEMORY_VRAM` / `ALIAS` / free, plus process accounting: ~300.
4. BAR1 windows per PLAN.md, and user WC mapping: ~350.
5. Vulkan memory types and heaps, buffers in VRAM, **VRAM pitch images
   first** (measure the bandwidth win on its own): ~150.
6. nil layout port and tests: ~550.
7. BL TIC, BL colour target, CE BL copies, swapchain detile copy: ~350.
8. Depth images and the DEPTH_STENCIL state group: ~300.
9. `vkbench` and the three-way tests: ~300.

**About 2,500 lines.**

---

## 3. User-mode submission

### 3.1 What gets mapped into the process

| Object | Today | User-mode | CPU mapping in the process | GPU mapping |
|---|---|---|---|---|
| **USERD** (512 B; GP_GET at 0x88 written by the GPU, GP_PUT at 0x8c written by us; `nvpush::gpfifo`) | `host(512, 512, Uncached)`, possibly sharing a page | **its own 4 KiB page**, zeroed | UC (PCD\|PWT), RW. A WC buffer holding GP_PUT was a real bug once (`gsp.rs:1643`) | none: the host reaches USERD **physically**, through RAMFC, which the firmware built from our descriptor (`channel::USERD_MEM`). The process cannot point it anywhere else |
| **GPFIFO ring** | 32 entries in `KERNEL_VA` | **512 entries = one 4 KiB page**, its own | WB (snooped sysmem), RW | at a fixed VA given to the firmware as `gpFifoOffset` at channel creation. Must be below 1 TiB (40-bit GP entry address, `nvpush::gpfifo::entry`) |
| **Doorbell** | kernel writes `usermode + 0x90` | the single **4 KiB page at the usermode base** | UC, RW | — |
| **Work submit token** | computed `(runlist << 16) \| chid` | asked once through `NVC36F_CTRL_CMD_GPFIFO_GET_WORK_SUBMIT_TOKEN` (0xc36f0108, `{u32 workSubmitToken}`) and compared with the computed one (GA100 forms it as `VF_DOORBELL_RUNLIST_ID` \| `VF_DOORBELL_VECTOR` = chid, `kernel_fifo_ga100.c`) | returned by `INFO` | — |
| **Timeline semaphore** | the kernel fence in `KERNEL_VA` | a page of the process's own memory | WB | normal user mapping |

What the usermode page contains. On Turing and later, the usermode
registers sit in the virtual-function window: `NV_VIRTUAL_FUNCTION_TIME_0`
at VF+0x30080 (NSEC 31:5), `TIME_1` at VF+0x30084 (NSEC 28:0), and
`NV_VIRTUAL_FUNCTION_DOORBELL` at VF+0x30090 (`tu102/dev_vm.h:206-211`).
The VF window starts at 0xb80000 (`nvintr.rs::BASE`), so the usermode
base is expected at **0xbb0000**. The kernel reads it from `CHIP_INFO`
anyway. That page holds only TIME_0, TIME_1 and DOORBELL. The privileged
VF registers (the CPU interrupt tree at VF+0x1000..0x1640, `PRIV_DOORBELL`
at VF+0x2200, the mailboxes at VF+0x2100) are in **other pages** and are
never mapped. NVIDIA hands this same region to unprivileged clients
through `VOLTA_USERMODE_A` / `AMPERE_USERMODE_A` (`usermode_api.c`; the
privileged mapping needs `RS_PRIV_LEVEL_KERNEL` and exists only from
Hopper on).

Submission from userland (the new `vulkan::queue`):

```text
write ring[put] = entry(va, words)  (as many entries as needed)
put = (put + n) % 512
sfence                       // ring writes, and BAR1 WC writes, ordered before GP_PUT
write_volatile(USERD + 0x8c, put)
sfence
write_volatile(DOORBELL, token)   // UC store to BAR0
```

Room check: `(put + 512 - read_volatile(USERD + 0x88)) % 512 > n`. No
lock between threads of different processes. Within a process, one
queue-level lock already exists (`Device::lock`).

### 3.2 The kernel MMU channel, which is also the security fix

A **kernel-owned privileged channel** on a copy engine whose runlist is
not the GR runlist (pick it from the device-info table `channel_facts`
already reads), so it never takes GR time. Its ring, pushes and fence sit
in kernel-only memory that is mapped into **no** program's GPU address
space. It does three things:

1. **TLB invalidates for every program's address space.** MEM_OP_A..D
   name the PDB they invalidate (`MEM_OP_C` PDB_ONE plus aperture and
   address, `MEM_OP_D` ADDR_HI and `TLB_INVALIDATE`, `clc56f.h:118-155`;
   the same words `gpu::ring` builds today), so one channel serves every
   space. That is the path `gpu.rs`'s own header names ("invalidates sent
   from a privileged channel of the kernel's own").
2. **VRAM scrubbing** (§2.2a).
3. **Kernel copies**, such as BAR1 uploads and swapchain work the kernel
   does for itself.

`gpu::memory`, `free`, `map_window` and the VRAM ops use it in place of
`invalidate(ch)`. **The user channel then has nothing of the kernel's in
it**: no `KERNEL_VA` page, no kernel pushes, and no fence the kernel
trusts.

Program channels become **unprivileged**:

- `channel::flags_for` drops `PRIVILEGED` (bit 5).
- `internalFlags` becomes PRIVILEGE_USER (0) with both notifier types
  NONE: `0 | (1 << 2) | (1 << 4)` = **0x14**.

On GSP the privilege comes from these parameters (`kernel_channel.c:213-231`).
NVIDIA's CPU-RM sets PRIVILEGED only for kernel and admin clients
(lines 248-261). Effects:

- `MEM_OP` and other privileged host methods from a program fault on its
  own channel. **Verify** with a test pushbuffer.
- PTEs with the PRIVILEGE bit become unreachable from the program's
  engines. That covers the GR context buffers `lay_out_the_context`
  already maps privileged at `CONTEXT_VA`. Several of those (bundle CB,
  page pool, attribute CB, RTV, FECS event buffer, priv-access map) are
  **the boot channel's, shared with the desktop**. A privileged program
  channel can very likely write them today, for example with a CE copy
  to `CONTEXT_VA`. **Verify** by test before and after the change.

### 3.3 TSG per process (also needed by §4)

Allocate `KEPLER_CHANNEL_GROUP_A` (0xa06c) explicitly per process, under
`OUR_DEVICE`, with `NV_CHANNEL_GROUP_ALLOCATION_PARAMETERS`
(`nvos.h:2443`, 20 bytes): `hObjectError 0`, `hObjectEccError 0`,
`hVASpace = space`, `engineType = 1` (GRAPHICS),
`bIsCallingContextVgpuPlugin 0`. The channel's parent becomes the TSG,
with `hContextShare` 0. RM then uses the TSG's legacy sync context share
(`kernel_channel_group_api.c`, the legacy-kctxshare path around line 891
at main).

Schedule with `NVA06C_CTRL_CMD_GPFIFO_SCHEDULE` (0xa06c0101, `{bEnable,
bSkipSubmit}`, 2 bytes) on the TSG instead of the channel-level 0xa06f0103.

**Verify:**

- the promote-ctx flow under an explicit TSG (RM keeps the graphics
  context per TSG);
- that channel-level BIND still applies.

### 3.4 Security: what a process can do with its own channel

Threat model: a hostile local program that holds a channel and has all of
§3.1 mapped.

| It can… | Effect | Why that is contained |
|---|---|---|
| put any pushbuffer and any ring entry on the ring | the card executes it **through the channel's own address space** | Every engine access is translated through the channel's PDB (its own `FERMI_VASPACE_A`, page tables written only by the kernel). Only the program's memory, its ring, its window surfaces and privileged-only context pages are mapped. A bad address faults, RC hits **that channel's TSG**, and the kernel reports `DEVICE_LOST` to that process |
| write garbage to GP_PUT or the USERD fields | its own channel misbehaves or faults | USERD is per channel, physically addressed by RAMFC, and on its own page |
| ring **other channels'** doorbells | the host looks at that channel's GP_PUT, finds nothing new, and does nothing | the doorbell is only a "look now" hint. NVIDIA maps this page to every unprivileged client |
| read TIME_0/1 | a nanosecond GPU timer | no worse than `rdtsc` |
| loop forever, or `ACQUIRE` a value that never comes | holds GR until its timeslice ends | the host scheduler switches TSGs when the timeslice expires. Semaphore acquires can switch out (`SEM_EXECUTE` ACQUIRE_SWITCH_TSG, bit 12). Under WFI graphics preemption, a single endless *draw* cannot be preempted. It runs into the context-switch timeout and RC kills **its** channel (`NV2080_CTRL_CMD_FIFO_CONFIG_CTXSW_TIMEOUT`, 0x20801110). GfxP (§4.4) makes this kinder |
| issue `MEM_OP` or touch privileged PTEs | faults (once channels are unprivileged, §3.2) | the privilege level of the channel and the PRIVILEGE bit of the PTE |
| spam `NON_STALL_INTERRUPT` (0x20) or AWAKEN releases | an interrupt load on the CPU | Interrupts coalesce: while the leaf bit is pending, more events add nothing. The kernel rate-limits (masks the non-stall vector for a few hundred µs once it exceeds N per ms, and polls waiters during the mask). The vector is routed **away from leased cores**, which is what the lease's `interrupts` field is for |
| read stale data from memory it is given | — | sysmem frames are zeroed today (`gpu::memory`). VRAM is **scrubbed by the CE before mapping** (§2.2a) |
| forge the kernel's fence | **possible today** (`KERNEL_VA` is mapped writable and not privileged, and the channel is privileged). `invalidate()` then reports a TLB invalidate finished that has not, and `free()` returns frames still in the card's TLB: a GPU-side use-after-free of physical memory | after §3.2 the kernel's fences live only in the kernel MMU channel, which no program can address |
| map another process's window into its channel | refused | `map_window` checks `surface_for(handle, owner)` |

Isolation between processes rests on four separate mechanisms:

1. **Separate address spaces**: one VA space and one root per channel,
   written by the kernel.
2. **Separate TSGs and graphics contexts**: MAIN and PATCH are per
   channel, and GR state is saved and restored on every context switch.
3. **Privilege**: shared context buffers are reachable only through
   privileged PTEs.
4. **The kernel never trusting a value a program's channel can write.**
   That is new. It covers fences, and also "is the program's GPU work
   done": teardown (below) preempts instead of waiting on the program's
   fence.

**Teardown.** When a process ends or calls `CLOSE`:

1. `NVA06C_CTRL_CMD_GPFIFO_SCHEDULE{0}` takes the TSG off the runlist.
2. `NVA06C_CTRL_CMD_PREEMPT` (0xa06c0105, `{bWait, bManualTimeout, pad,
   u32 timeoutUs}`, 8 bytes; manual timeout at most 1 s) takes it off the
   engine.
3. Free the objects in reverse, CPU-unmap USERD, the ring and the
   doorbell page, then free memory.

None of this depends on the program's cooperation.

**Freeing memory while GPU work is in flight.** Vulkan forbids it. If a
program does it anyway: unmap, invalidate through the kernel channel and
wait, then free. Outstanding work then **faults on its own channel**
instead of touching freed frames. So the kernel no longer needs to wait
for the program's fence before freeing (`gpu::free` waits today).

### 3.5 Completion waiting

- **Fast path (no kernel):** each submission ends with a host release of
  a 64-bit timeline value: `SEM_EXECUTE` OPERATION_RELEASE (1),
  RELEASE_WFI_EN (bit 20), PAYLOAD_SIZE_64BIT (bit 24) (`clc56f.h:213-233`),
  then `NON_STALL_INTERRUPT` (0x20). `vkWaitForFences`,
  `vkWaitSemaphores` and `vkQueueWaitIdle` read the timeline value first,
  then spin for up to ~20 µs. That covers the "it's already done" case at
  zero syscalls.
- **Slow path (sleep):** a new op, `WAIT_VALUE(va, value, timeout)`. The
  kernel resolves `va` to a frame of this process's own `gpu::memory`,
  refusing anything else. It registers a waiter (frame, offset, value,
  thread) and sleeps. On each **non-stall interrupt** of the GR or CE
  runlist (`nvintr::wake_on` already exists), it checks every registered
  waiter's word and wakes those that are satisfied. There is no channel
  id to dispatch on, and that is fine: there are a handful of waiters and
  checking each is a few memory reads. This is how Linux drivers process
  fences on a shared non-stall vector.
- **Present:** `PRESENT(window, image, va, value)`. The compositor shows
  the image once `*va ≥ value`. Trusting that value is safe: a forged
  value only shows the program **its own** half-drawn window.
- The 64-bit payload removes the 32-bit wrap that `gpu.rs` handles today
  with `wrapping_sub`.

### 3.6 Expected gain and how to measure it

Being honest about where the win is:

- **Per-submit cost:** a syscall, the `CHANNELS` lock, `ring()` and the
  doorbell become four stores and two fences. DXVK submits a few times
  per frame, so this alone is **microseconds per frame**: small for
  throughput.
- **Waiting:** `gpu::wait`'s `yield_now` loop and `Sleep(1)` polling
  become sleeping until the interrupt. On a laptop, a core spinning
  through the scheduler costs **watts the GPU could have used**, which is
  DESIGN.md's whole argument about power. It also lands on whatever core
  the waiter is on, which might be a leased one. **This is the main
  win.**
- **Latency and jitter:** no shared kernel lock across processes, and no
  "ring stayed full" `yield_now` loop. The ring grows from 32 to 512
  entries.
- It enables smaller and earlier submissions (DXVK's latency tuning)
  without paying a syscall each time.

Measured by:

- submit-to-start latency: the CPU reads PTIMER (TIME_1, TIME_0, TIME_1)
  just before the doorbell, and the first method of the pushbuffer is a
  host release with `RELEASE_TIMESTAMP_EN` (bit 25). The difference is
  the latency, given as a histogram;
- cycles burned in waits per frame (rdtsc around wait paths), and
  package power from RAPL across a fixed GPU-bound run;
- the `vkdraws` frame time with tiny frames, at submits per frame
  of 1 vs 32.

### 3.7 Risks

- The firmware might reject TSG-parented channels or the unprivileged
  flags, or change what promote-ctx needs. Bring this up first with the
  existing `gpu channel` shell test, which builds, proves and takes down
  a second channel.
- The token from `GET_WORK_SUBMIT_TOKEN` might differ from the computed
  one. Log both, and use the firmware's.
- The non-stall interrupt routing for program channels' runlists needs
  checking. **Verify** that the vector `gsp::vectors` reports for GR
  fires on a host `NON_STALL_INTERRUPT`.
- Mapping BAR0 pages into user space is a new kind of mapping for the
  kernel (`user.rs` maps only frames today). It needs a `map_mmio_page`
  that never accepts anything but the single computed usermode page.
- RC handling: a fault on a program's channel must not take the desktop
  down. The `RC_TRIGGERED` event names the channel, and the kernel marks
  that process's device lost. **Verify** that the engine reset leaves
  other TSGs' contexts intact.

### 3.8 Build order and size

1. Kernel MMU channel: ring, fence and pushes in kernel memory, MEM_OP
   for any PDB, CE fill. Move `memory`, `free` and `map_window`
   invalidates onto it: ~300 lines.
2. Program channels unprivileged, `KERNEL_VA` dropped from their spaces,
   and a test that `MEM_OP` and a `CONTEXT_VA` write fault from a
   program: ~150.
3. TSG per process; schedule, preempt and teardown at TSG level: ~200.
4. `WAIT_VALUE` with non-stall wakeup and the rate limit. `wait` stops
   spinning. This is useful even before step 5: ~250.
5. Map USERD, the ring and the usermode page; `INFO` returns them; work
   submit token: ~250.
6. Userland queue: ring, GP_PUT, doorbell, timeline, waits; `SUBMIT`
   kept as a fallback for one release: ~350.
7. Present by (va, value): ~100.
8. Tests and benchmarks: ~200.

**About 1,800 lines.**

---

## 4. GPU priority for leases

### 4.1 What Ampere and GSP-RM offer (535.183.01 headers)

| Control | Id | Params | What it does |
|---|---|---|---|
| `NVA06C_CTRL_CMD_SET_TIMESLICE` | 0xa06c0103 | `{NvU64 timesliceUs}` (8 B, 8-aligned) | the TSG's slice on the runlist; "rounded down to a valid hardware value", "takes effect immediately, the channel may be forced off". Below `kfifoRunlistGetMinTimeSlice` returns INVALID_ARGUMENT (`kernel_fifo.c:1609`). Default **1024 µs** (`TIMESLICE_TIMEOUT_128 << SCALE_3`, `kernel_fifo_gv100.c:49`) |
| `NVA06C_CTRL_CMD_GET_TIMESLICE` | 0xa06c0104 | same | returns the requested value, not the programmed one |
| `NVA06C_CTRL_CMD_SET_INTERLEAVE_LEVEL` | 0xa06c0107 | `{NvU32 tsgInterleaveLevel}` LOW 0 / MEDIUM 1 / HIGH 2 | how often the TSG appears in the runlist. LOW: once. MEDIUM: L times. HIGH: (M+1)·L times (L = number of LOW TSGs, M = number of MEDIUM). "Requires PRIVILEGED". New TSGs default to **MEDIUM** (`kernel_channel_group_api.c:293` at 535) |
| `NVA06F_CTRL_CMD_SET_INTERLEAVE_LEVEL` | 0xa06f0109 | `{NvU32}` | the same per channel (it sets the whole TSG). Usable for the boot/desktop channel without a TSG handle |
| `NVA06C_CTRL_CMD_GPFIFO_SCHEDULE` | 0xa06c0101 | `{NvBool bEnable, NvBool bSkipSubmit}` | on or off the runlist |
| `NVA06C_CTRL_CMD_PREEMPT` | 0xa06c0105 | `{bWait, bManualTimeout, u32 timeoutUs}` | take it off the engine now |
| `NVA06C_CTRL_CMD_MAKE_REALTIME` | 0xa06c0110 | `{NvBool bRealtime}` | highest interleave, placed ahead of every non-realtime TSG in the runlist; non-realtime compute becomes CTA-preemptible. Must be followed by `NVA06F_CTRL_CMD_RESTART_RUNLIST` (0xa06f0111, `{bForceRestart, bBypassWait}`, privileged) on kick-off |
| `NV2080_CTRL_CMD_GR_SET_CTXSW_PREEMPTION_MODE` | 0x20801210 | `{u32 flags (CILP 0:0, GFXP 1:1), hChannel, gfxpPreemptMode (WFI 0, GFXP 1, GFXP_POOL 2), cilpPreemptMode (WFI 0, CTA 1, CILP 2), GR_ROUTE_INFO}` | how finely GR can be preempted. GfxP needs per-context preemption buffers bound with `NV2080_CTRL_CMD_GR_CTXSW_PREEMPTION_BIND` (0x20801211; MAIN, SPILL, PAGEPOOL, BETACB, RTV, …) |
| `NV2080_CTRL_CMD_FIFO_RUNLIST_SET_SCHED_POLICY` | 0x20801115 | `{flags, schedPolicy}` DEFAULT 0 / CHANNEL_INTERLEAVED 1 | in **newer** trees the interleave level is "inert" unless the GR runlist is interleaved (or the host says so in GspSystemInfo). The 535 tree has no such gate. **Verify on this firmware** with the two-hog test. If levels do nothing, set CHANNEL_INTERLEAVED once at boot |

Every one of these needs a **TSG handle**, which is why §3.3 comes first.
They are RPC'd to GSP like the controls Muninn already sends. The
privilege checks see Muninn as the kernel-side client (**verify** HIGH is
accepted).

### 4.2 The arithmetic: which lever does what

- **1 foreground and 1 background competitor.** Interleave does
  **nothing**: L = 1 and M = 0, so HIGH appears (0+1)·1 = 1 time, as does
  LOW. The share is decided by the **timeslice ratio** when both are busy.
  A 4 ms foreground against a 1 ms background gives the foreground about
  80%.
- **1 foreground and many competitors.** Interleave matters. HIGH among
  three LOW appears 3 times per pass, between each LOW, so about 50%
  against about 17% each, before timeslice weighting.
- **Start latency** for a foreground that was idle (vsync-bound) and now
  has work is up to **the running competitor's remaining slice** plus the
  context switch. So competitors get the **minimum** timeslice. Their
  slice bounds how long the foreground waits.
- **Long draws.** With WFI graphics preemption a slice can only end at a
  draw boundary, so one huge background draw overruns any slice. GfxP on
  non-foreground TSGs fixes that (phase 2).
- **Exclusive.** Unscheduling everyone else gives the foreground 100% of
  the GR runlist apart from the compositor. This is the GPU counterpart
  of `quiet`.

### 4.3 How a lease maps onto them

```rust
// lease.rs
#[derive(Clone, Copy, Default, PartialEq)]
pub enum GpuLevel { #[default] Normal, Foreground, Background }

#[derive(Clone, Copy, Default)]
pub struct GpuShare {
    pub level: GpuLevel,
    /// The holder's TSG timeslice in µs; 0 means the level's default.
    pub timeslice_us: u32,
    /// Everyone else's GPU work parked (TSG unscheduled) while held.
    pub exclusive: bool,
    /// VRAM held back for the holder; others' allocations stop short.
    pub vram: u64,
}
// Request gains `gpu: Option<GpuShare>`; Lease gains `gpu` and `holder:
// Option<ProcessId>` (DESIGN.md: "the user, a shell, or a supervising
// process names a PID"). Children inherit through the parent chain.
```

```rust
// gpu.rs
struct Policy { level: u32, timeslice_us: u64, scheduled: bool }
// Channel gains: tsg: u32 (handle), applied: Policy.

/// Pure: what this TSG should be, given the ledger. Unit-tested.
fn desired(owner: u64, is_compositor: bool, leases: &[Lease]) -> Policy;
/// Diff each TSG's desired against applied; send only the changes.
pub fn apply_policy();   // called by lease::grant, lease::revoke, gpu::open, process end
```

`desired`:

| who | interleave | timeslice | scheduled |
|---|---|---|---|
| compositor (the desktop's boot channel, set through the channel-level 0xa06f0109) | HIGH | minimum | always |
| holder of a Foreground lease | HIGH | `timeslice_us` or **2 ms** (below one 165 Hz frame of 6.06 ms, so the compositor's copy still lands in time) | yes |
| holder of a Background lease | LOW | minimum | yes |
| anyone else, no GPU lease held anywhere | MEDIUM (RM default) | 1024 µs (default) | yes |
| anyone else, while a Foreground lease is held | LOW | minimum | yes |
| anyone else, while an **exclusive** lease is held | — | — | **no**: parked |

"Minimum" is probed once at boot. Try SET_TIMESLICE with 100, 250, 500
and 1000 µs, take the smallest one accepted, and confirm it on the
throughput test, since GET only echoes the request.

Parked channels: their waiters keep sleeping, and the kernel suspends the
fault-on-timeout diagnosis for a parked TSG (`gpu::wait`'s
`say_the_fault_record` must not fire). On revoke, `apply_policy`
reschedules them. VRAM reservations: `vram_take` for a non-holder fails
once it would cut into reserved bytes. Moving background VRAM out is
later work.

**Efficiency.** This is the answer to "as efficient as possible". Every
decision is made at grant and revoke time, seconds apart, as a handful of
RPCs. Per frame, the **hardware runlist** does the arbitration at zero CPU
cost. Once §3 is in, the kernel is not on the submit path at all, so there
is nothing per-submit to make priority-aware. Priority lives where the
work is scheduled.

**Observable.** `leases` (the shell command DESIGN.md asks for) prints,
per TSG: owner, level, timeslice, scheduled or parked, VRAM held.

### 4.4 Phase 2 (only if measurement asks for it)

- **GfxP for non-foreground TSGs.** This means allocating and mapping
  the preemption buffers in each such channel's space, then
  `CTXSW_PREEMPTION_BIND` with GFXP. A background TSG's long draw then
  yields mid-draw. The cost is memory per context (**measure**) and the
  save/restore time.
- **Realtime compositor.** `MAKE_REALTIME` on the compositor's TSG plus
  `RESTART_RUNLIST{bForceRestart 0, bBypassWait 1}` after each composite
  submit. That is an RPC per compositor frame. Use it only if the
  latency test shows missed vblanks with the 2 ms foreground slice.
- **Power.** The thermal budget is shared between CPU and GPU (the
  laptop's dynamic boost). DESIGN.md's currency is watts. GPU perf and
  power controls are not researched here, and no claims are made.

### 4.5 Expected gain and how to measure it

There is a new `gpuhog` program: an endless stream of heavy full-screen
draws. Run `vkspin` (frame time) together with N hogs, N in {0, 1, 3},
under each of these:

1. no lease
2. Foreground
3. Foreground + exclusive
4. Foreground with the hog using GfxP (phase 2)

Report:

- foreground frame time p50 and p99;
- foreground start latency: the GPU timestamp of the first method minus
  the CPU's PTIMER read at submit;
- the compositor's present-to-scanout latency (missed vblanks per
  thousand);
- the RPC count and time per grant.

Expected, to be confirmed: with one hog and no lease, the foreground
gets about half the engine. With Foreground it gets about 2 ms of every
3 ms (≈67%) under the 2 ms / 1 ms default. With exclusive it gets
everything but the compositor's slices. p99 frame time should fall
furthest in the exclusive case.

### 4.6 Risks

- Interleave being inert on this firmware: the probe settles it, and
  the fallback is `RUNLIST_SET_SCHED_POLICY`.
- HIGH or MAKE_REALTIME refused for privilege: GSP sees our client as
  kernel-level today. **Verify.**
- Timeslice granularity unknown: the probe.
- Parking a TSG mid-frame stalls a background app indefinitely. That is
  the design ("the holder may be told first, but cannot refuse" applies
  in reverse: background programs are not asked).
- The compositor starving under a long foreground slice: the latency
  test catches it, and phase 2 has the fix.

### 4.7 Build order and size

1. `lease.rs`: `GpuShare`, `holder`, and inheritance lookup: ~120 lines.
2. RPC builders for 0xa06c0101/0103/0105/0107/0110, 0xa06f0109/0111 and
   0x20801210, with layout tests like the existing `channel::build`
   tests: ~180.
3. `gpu.rs`: `desired` (pure, unit-tested), `apply_policy`, parking-aware
   waits, VRAM reserve: ~250.
4. The timeslice-minimum probe and the interleave-effect probe (boot or
   shell): ~80.
5. `leases` output: ~50.
6. `gpuhog` and the latency harness: ~150.

**About 830 lines.**

---

## Build order across all four

| Step | What | Depends on | Why here |
|---|---|---|---|
| A | §1 dirty-state tracking | nothing | userland only, no firmware risk, immediate DXVK win |
| B | §3.2 kernel MMU channel + unprivileged program channels | — | **closes the fence-forging hole**; prerequisite for VRAM scrubbing and user-mode submission |
| C | §3.3 TSG per process + §3.5 interrupt-driven `WAIT_VALUE` | B | priority needs TSG handles; the waits stop burning a core |
| D | §4 lease GPU priority | C | small once TSGs exist; it is what Sean asked for |
| E | §2 VRAM (pitch first, measured), then block-linear and depth | B | the biggest frame-time win, and depth buffers for real games |
| F | §3.1/3.6 user-mode submission proper | B, C | the smallest throughput win at DXVK's submit rate. It finishes taking the kernel off the per-frame path |

Total is about **6,400 lines** across the kernel, `nvpush` and the
Vulkan driver, plus the benchmarks. Each step ships on its own, with its
measurement taken before and after.

## Open questions, all marked **verify** above

1. Whether interleave levels have any effect on 535 without
   `RUNLIST_SET_SCHED_POLICY`.
2. The minimum accepted timeslice.
3. Whether HIGH / realtime is accepted from our client.
4. Whether the firmware accepts TSG-parented, unprivileged channels with
   our promote-ctx flow.
5. Whether a program's privileged channel can write `CONTEXT_VA` today
   (the test should be run now; it decides how urgent step B is).
6. Which non-stall vector a host `NON_STALL_INTERRUPT` raises for a
   program's runlist.
7. This laptop's PCIe link width and VRAM data rate, which set the
   expected size of §2's win.
