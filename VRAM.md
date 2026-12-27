# Programs' memory in the card's own

Status: 2026-12-27 - types 0 and 2 built (as types 1 and 0, see "As
built") and run on the card: HDRPTest 4.7 -> 13 fps on VRAM alone, 48
with the fixes after it. BAR1 and the DeviceMapped type (as type 2)
built, not yet run on the card.

## As built

- The ABI is new ops, not placement bits on op 1, so nothing written
  against op 1, 2 or 10 changes: 18 takes VRAM and answers its card
  address, 19 frees by card address, 20 aliases a VRAM range with a
  depth kind, 21 answers {heap, this program's, the pool's free} - or
  is refused when programs get none (the scrub did not run, or the card
  does not walk 64 KiB big pages). 17 is GPUSAFE's VRAM witness.
- The driver's types are 0 HOST_VISIBLE|HOST_COHERENT|HOST_CACHED on the
  system heap and 1 DEVICE_LOCAL on the VRAM heap. Neither's flags are a
  subset of the other's, so the specification leaves the order free;
  host-visible first keeps every program that maps type 0 working.
- Big-page size asked for (0x10000) and read back; the kernel channel
  is built at boot; the pool scrubbed; quarantine on every give.
- Pieces: one contiguous run if the pool has one, else 2 MiB pieces and
  64 KiB ones; the dedicated small-piece blocks below are not built yet.
- **BAR1** (`gpu.rs bar1_build`): the firmware's PD3[0] -> PD2[0] -> PD1
  kept, PD0[0] (its big-page table for BAR1 0..2 MiB) left alone; the
  pool mapped at BAR1 offset = VRAM address in 2 MiB PTEs from
  align_down(base) to align_up(limit) - so the 1 MiB below the pool and
  the 32 KiB above it are in BAR1 too, reached only by the kernel's own
  view; a program maps only its own extents. New PD0 tables come out of
  the pool, kept. Any live entry where the pool goes refuses the build.
  The BAR1 PDB is invalidated through the kernel channel (MEM_OP, PDB
  aperture VID_MEM), then three free places are checked PRAMIN -> BAR1
  and BAR1 -> PRAMIN. Fails: no type 2.
- **Type 2** is DEVICE_LOCAL|HOST_VISIBLE|HOST_COHERENT on the VRAM heap,
  after type 1 (whose flags are a strict subset). Op 22 takes it and
  answers {processor address, card address}; op 23 says whether it is
  offered. The processor view is 4 KiB pages of BAR1, write-combining,
  shared, in the channel's window; `unmap_device_view` puts the
  attribute back before unmapping (a 4 KiB entry with bit 7 set is a
  "huge frame" to the page-table walker, which then unmaps nothing).
- Every core programs the PAT (`write_combining_on_this_core` in
  `ap_main`): only the first did, so index 4 was write-back on the rest.
- Submit: the driver issues `sfence` before SUBMIT/SUBMIT_LIST; the
  kernel's `ring` does `mfence` and a read through BAR1 before the
  doorbell when the channel has type 2. Writes another thread made are
  drained by that thread's own fences and locked instructions - as on
  Linux and Windows, the program's own synchronisation covers it.
- Reviewed before the card: the unmap that did nothing, the PAT on the
  other cores, PRAMIN aimed past bit 39, directory entries followed
  unmasked, sfence where mfence was meant, a second mapping of a window
  under another cache type, and the aperture check mapping a register
  BAR write-combining - all fixed.

## Why

HDRPTest - a ring of lit shapes under a sky, HDRP's ordinary frame - runs
at 4.7 frames a second on the GA106: every frame waits 213 ms for the
card (`gpu pacing: 24 presents in 5152 ms; fence 212735 us average`). A
3060 draws that scene in a few milliseconds. The reason is where the
memory is: every byte a program gives the card - render targets, depth,
textures, vertex and constant buffers - is system RAM, mapped
`Aperture::SystemCoherent`, so HDRP's G-buffer writes, depth tests,
texture reads and post-processing passes all cross the PCIe link and
are snooped against the processor's caches. And every program PTE is
entered volatile (`map_kind` sets VOL), so none of it is held in the
card's L2 either. Only the firmware's and the context's buffers live in
VRAM.

The card has 6 GiB of its own memory at a few hundred GB/s. The fix is
the one every driver makes: what the card works on lives there.

## What is already here

- **A VRAM allocator.** `commands.rs` keeps `VRAM: Mutex<Option<gpuvm::Space>>`
  over what the boot carve left: 5724 MiB, `0x1900000..0x1675f8000` on
  this machine. `vram_take(bytes, align, what)` / `vram_give(at)`. It
  does not zero. Programs' instance blocks and MAIN+PATCH contexts come
  from it today.
- **A BAR1 window larger than VRAM.** The PCI probe reads BAR1 as 8 GiB,
  64-bit, at 0xfc00000000 - resizable BAR is on. The GOP scanout is BAR1
  offset 0 = VRAM 0. But BAR1 is a *virtual* window: under GSP the host
  driver owns its address space and page tables, the firmware supplying
  only the root (`bar1PdeBase`, 0x1732a6000 here; open-gpu-kernel-modules
  kern_bus.c, `kbusPatchBar1Pdb_GSPCLIENT`: "Patch CPU-RM's SW cache of
  BAR1 PDB to GSP-RM's BAR1 PDB so that CPU-RM can do TLB invalidation
  to correct VA space"). Nothing but the console is mapped through it,
  and nothing says the rest is. A boot check maps BAR1 (uncached, 1 GiB
  pages); nothing uses it.
- **Big pages in the page-table code.** `nvmmu.rs` has `BIG_WALK` (a
  64 KiB leaf, 256-byte tables) and `two_meg_possible`, unused: every
  builder is `Builder::new(false)`, all-small.
- **The copy engine on the kernel's own channel**, idle: "VRAM scrubbing
  will use it". Its constant-fill (`SET_REMAP_CONST` with the
  components remapped to CONST_A) is what the driver's vkCmdFillBuffer
  already uses.
- **Fail-closed frees**: unmap, write and verify the tables, invalidate
  through the kernel's privileged channel, wait for the kernel's fence,
  only then return the frames; any failure keeps the memory.

## The shape: three memory types, two heaps

What NVK reports for a discrete card with resizable BAR, and what DXVK
is written against:

| type | flags | heap | what DXVK puts there |
|---|---|---|---|
| 0 | DEVICE_LOCAL | 0 VRAM | images, render targets, depth, static buffers |
| 1 | DEVICE_LOCAL, HOST_VISIBLE, HOST_COHERENT | 0 VRAM | constant buffers and other per-frame CPU-written data |
| 2 | HOST_VISIBLE, HOST_COHERENT, HOST_CACHED | 1 system | staging uploads, readback |

- Heap 0 is DEVICE_LOCAL, sized to what programs may take of the VRAM
  pool (the pool less a reserve for the desktop and later channels).
  Heap 1 has no flags: `heap_bytes()` as today. Taking DEVICE_LOCAL off
  the system heap matters - while it is on, DXVK treats system RAM as
  VRAM, which is the bug.
- Type 1 is BAR1-mapped VRAM: the CPU writes it through a
  write-combining mapping, the card reads it at full speed. The BAR is
  larger than VRAM and the kernel maps the whole pool through it, so
  type 1 shares heap 0 (NVK does the same when `bar_size >= vram_size`)
  - no separate 256 MiB heap.
- VK_EXT_memory_budget: per heap, what is in use and what is left, so
  DXVK budgets against real numbers and falls back to system memory
  before it is refused.

## Kernel

### Allocation

`SYS_GPU` op 1 (`memory`) gains a placement in the high bits of its size
argument - `System` (today's), `Device`, `DeviceMapped` - and keeps its
16-byte answer `{cpu, card}`; `cpu` is 0 for `Device`.

**Every op that names an allocation names it by card address**: FREE,
ALIAS and UNALIAS take the allocation's card address (ALIAS and UNALIAS
with an offset into it). Today they take the CPU address and look the
allocation up by `m.cpu == cpu`; with several `Device` allocations at
cpu 0 that finds the wrong one, and `unmap_view(0, frames)` would unmap
the program's lowest pages - a 32-bit image at 0x400000. `unmap_view`
runs only for a backing that has a CPU view.

A VRAM allocation is a list of extents. The pool is managed in 2 MiB
blocks: an allocation takes whole blocks - one contiguous run if there
is one, else separate blocks - and a tail under 2 MiB is carved in
64 KiB pieces out of a block reserved for small pieces, so 64 KiB tails
never break up the 2 MiB runs. Each extent is 64 KiB-aligned in VRAM
and in the card's address space; a 2 MiB block sits at a card address
congruent to its VRAM address modulo 2 MiB, which a 2 MiB PTE needs.
The channel's `Memory` becomes:

```text
Memory { cpu: Option<u64>, gpu, backing: System { frames } | Video { extents }, aliases }
```

and every place that walks `frames` (free, alias, discard, the submit
segment check) goes through the backing.

Card addresses for VRAM come from a second window in the program's
space, `DEVICE_AT`, 2 MiB-aligned and separate from today's
`GPU_MEMORY_AT` range, so the fixed `cpu - MEMORY_AT + GPU_MEMORY_AT`
rule stays true for system memory. Both windows stay below
0x20_0000_0000.

Accounting: a per-process VRAM total, charged at allocation and
credited when the extents leave quarantine. A program past its share
is refused with out-of-device-memory, which DXVK answers by falling
back to system memory (`fallbackInfo.properties &=
~VK_MEMORY_PROPERTY_DEVICE_LOCAL_BIT`). A new op answers what is in use
and what is free, for the budget. No eviction in this design.

### Scrubbing: the only way back into the pool

VRAM is not zeroed by `vram_take`, and a program must never see another
program's pixels, or a context image, or an instance block. So nothing
returns to the pool directly. `vram_give` puts extents on a quarantine
list; they rejoin the pool only after a zero-fill of them, submitted on
the kernel's privileged channel, has signalled its fence. That covers
programs' allocations, their MAIN/PATCH contexts and instance blocks,
failure paths, and the shell's `gpu memory` test alike.

- The fill uses the copy engine in physical mode (destination LOCAL_FB),
  so the kernel channel does not have to map the pool. One push carries
  invalidate, membar, fill and release; the free returns once the push
  is queued, and the extents wait in quarantine until the fence passes
  - no lock is held across the fill, so a 256 MiB free does not stall
  every other program's submits.
- At boot the kernel channel is built before the first program, the
  whole pool less what is already taken (the kernel channel's own
  instance block) is filled, and the pool opens to programs only when
  that fence has passed.
- A fill that does not complete keeps the extents out of the pool (the
  `stuck` rule the invalidation already has).
- **Checked on the card:** an unprivileged program channel cannot use
  copy-engine physical mode. It is the one GPU path that could reach
  VRAM outside a program's extents. If a program channel *can*, VRAM
  is not offered.

### Page tables

- VRAM PTEs: `Aperture::Video`, VOL clear (cached in L2), kind generic
  or the depth kinds through alias. `map_kind` takes VOL as a parameter
  instead of setting it always.
- System-memory PTEs keep VOL set: coherence with the processor's caches
  is what that memory is for.
- **The big page size is asked for, not assumed.** The vaspace is
  allocated with bigPageSize 0x10000, and the instance block's big-page
  bit (dword 128 bit 11) is read back through PRAMIN at channel set-up.
  RM accepts 64 or 128 KiB; the page tables are built for 64.
- **64 KiB pages** for VRAM. The dual PDE carries a big-table pointer
  for the 2 MiB regions of `DEVICE_AT` and a small-table pointer
  elsewhere; one 2 MiB region is never both, so nothing depends on how
  the MMU falls through from an invalid big PTE to a small table, which
  open documentation does not specify. The builder's whole-space `big`
  flag becomes per-region: `walk`, `covers`, `unmap` and `resolve` key
  on the address's window.
- **2 MiB pages** where an extent is a whole 2 MiB block: the PD0 entry
  is the PTE (PD0 `bPageTable` in RM's GP10x format; `IS_PTE` set, a
  2 MiB-aligned address, the high quadword zero). Changing a PD0 entry
  between table pointer and PTE is followed by an invalidate of all
  levels.
- Directories stay in host memory and SysCoherent, as now.

### BAR1: our tables, and the CPU's view of DeviceMapped

The kernel builds the BAR1 address space itself under the root the
firmware names: the console's mapping at offset 0 kept, and the whole
pool mapped linearly at offset = VRAM address with 2 MiB PTEs, then the
BAR1 PDB invalidated through the kernel channel (Video aperture). After
that BAR1 offset X is VRAM X for the pool, by construction - checked by
reading the tables back and by a data probe, not inferred from one.

A `DeviceMapped` allocation's extents are mapped into the program at
its `cpu` address as BAR1 physical pages - 0xfc00000000 + VRAM address
- write-combining, user, not executable, and through the same SHARED
path `map_frames_at` uses: a leaf not marked SHARED is freed into the
RAM allocator when the process ends, and an MMIO address must never
reach `GlobalFrames`. Only its own extents. The kernel's own BAR1 view
is mapped write-combining too (or dropped after the checks), so no
physical page has two cache types.

**Lifetime**: a Video backing's extents enter quarantine only after
the owning address space no longer maps them. `free` unmaps the CPU
view in the owner's tables before the TLB shootdown, as `unmap_view`
does for system memory. `discard` - a channel closed from another
context, where today it skips the unmap - does not quarantine Video
extents with a CPU view until that address space is destroyed.

### Coherence

- CPU writes through BAR1 sit in write-combining buffers. The driver
  issues `sfence` before every submit, and the kernel's SUBMIT does
  too before the doorbell. When the owner has DeviceMapped memory the
  kernel also reads one word back through BAR1 before ringing it: the
  read cannot complete before the posted writes ahead of it on the
  link, so the data is in the card before the work that reads it is.
- BAR1 traffic goes through the card's L2, so a VOL-clear PTE sees what
  the CPU wrote. Believed, and checked on the card under a stress loop,
  not a single shot.
- The CPU does not read back what the card wrote through BAR1 in this
  design (an uncached read across PCIe is slow anyway). Queries, events
  and anything the CPU reads stay in system memory.

## Driver

- `memory()` reports the three types and two heaps; MemoryProperties2
  fills `VkPhysicalDeviceMemoryBudgetPropertiesEXT` from the kernel's
  in-use and free numbers (DXVK enforces the budget on a discrete GPU,
  less its own usage and about 1%); the extension is listed.
- `vkAllocateMemory` reads `memoryTypeIndex` and asks for that
  placement. `Memory.cpu` is `Option<u64>`; `vkMapMemory` on type 0 is
  an error. No 60 KiB padding for VRAM: the kernel aligns it.
- **`image.cpu` is 0 when the memory has no CPU view** - not
  `mem.cpu + offset`, which for suballocated Device memory is the
  offset, and which capture.rs would dereference.
- Requirements: buffers and images allow all three types; dedicated
  allocation preferred for render targets and depth. DXVK chooses: with
  a system type present it sends plain HOST_VISIBLE requests there, so
  type 1 gets only explicit DEVICE_LOCAL|HOST_VISIBLE requests.
- **The driver's own data moves to VRAM where the CPU only writes it**:
  shader code (written once by `place_code`), the TIC/TSC pools, the
  uploads ring (slot-0 constant buffers, QMDs, indirect fragments) -
  `DeviceMapped`. Descriptor pools too, with a CPU-side mirror of the
  descriptor words, which `uniform_buffer()` reads at bind. The linear
  colour shadow, touched only by the card, is `Device`. Without this,
  every instruction and constant cache miss still crosses PCIe uncached,
  which NVK avoids by putting the same things in VRAM. The pushbuffer
  ring, queries, events and the shared-check buffer stay system memory;
  the submit check learns that a segment may lie in DeviceMapped memory
  for the uploads.
- `CPU_MINUS_GPU` stops being a global: `card_words` / `describe_draw`
  look the allocation up (with a bounds check) and do not touch one
  with no CPU view.
- Depth images in VRAM alias by card address with the zeta kind.
- `sfence` before `SUBMIT` and `SUBMIT_LIST`.

## Boot checks (before anything is offered)

1. **Our BAR1 tables.** Built, read back, the BAR1 PDB invalidated; then
   at offsets across the pool a word written through PRAMIN reads back
   through BAR1, and one written through BAR1 (write-combining, sfence)
   reads back through PRAMIN. Fails: no `DeviceMapped`.
2. **The big page size** read back from the instance block is 64 KiB.
   Fails: no 64 KiB pages (2 MiB and 4 KiB only).
3. **The scrub.** The kernel copy engine, physical mode, fills 64 MiB of
   pool over a pattern written through PRAMIN; spot reads see zeros;
   the bandwidth is logged. Then the whole pool. Fails: no VRAM.
4. **A program channel cannot use physical mode.** A copy in physical
   mode submitted on a program channel faults (and the channel is
   recovered). Fails: no VRAM.
5. **Big and huge pages.** A channel maps one extent with 64 KiB PTEs
   and one with a 2 MiB PDE-PTE; the copy engine copies a pattern
   between them and a system page, and the CPU reads it back.
6. **The card sees what the CPU wrote through BAR1**, VOL clear, in a
   loop: write, sfence, read-back, submit a copy to system memory,
   compare - many times.

And a hardware test program (VKHEAP grows): allocate each type, draw and
dispatch into type 0, write type 1 from the CPU and read it in a shader,
stage through type 2, read everything back; the budget numbers.

## Order

1. Boot checks 1-6 with what they need: our BAR1 tables, the kernel
   channel at boot, quarantine and the physical-mode fill, big-page size,
   per-region page tables, 2 MiB PTEs.
2. Kernel: placements, extents in 2 MiB blocks, card-address ops,
   Video + VOL-clear PTEs, the BAR1 CPU view and its lifetime,
   accounting and the budget op, the submit check. Suite, then VKHEAP on
   the card.
3. Driver: types, heaps, budget, placement, `image.cpu`, the
   `CPU_MINUS_GPU` removal, internal data in VRAM, depth alias, sfence.
4. HDRPTest on the card: frame time before and after. Then M&M.

## Not in this design

- **Compression** (compressible kinds with comptags for depth and colour
  targets) - a real bandwidth win in HDRP's passes, its own design.
- **VRAM swapchain surfaces**: a window's surfaces stay system memory
  the desktop copies into VRAM staging every frame (3.5 MiB at
  1280x720 - not where the time goes).
- **Eviction** and paging VRAM out under pressure.
- The **pipeline cache on disk**, for the three-minute start - separate.

## Notes

- The "bar1 is 7 MiB" log line prints GET_CHIP_INFO's `bar1Size`, which
  RM fills from its BAR1 size register - an encoding, not MiB. The
  label is wrong and the number is not used.
- Reviewed 2026-12-26 before building: the first draft assumed the
  firmware's BAR1 mapping was linear over all of VRAM (it is the host's
  to build), let every path give VRAM back unscrubbed (contexts and
  instance blocks would have reached the next program), looked
  allocations up by a CPU address a VRAM allocation does not have, and
  left the driver's own code and descriptors in system memory.
