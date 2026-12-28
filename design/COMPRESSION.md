# Compressed render targets

2026-12-28. A colour or depth target in the card's own memory can be
compressed by the card as it is drawn, and the card then moves less
memory a frame. The test laptop (RTX 3060 Laptop, GA106) is limited by
heat: Unity's HDRPTest at 1280x720 holds it at 87 C with the clock down
from 1956 to about 1300 MHz. Less traffic should be less heat. Whether it
is, and how much, is not known until it is measured there.

Written from sources, and right on the card the first time it ran
(2026-12-28, results at the end). Sources, all MIT:
NVIDIA's open kernel modules 535.183.01 (paths under `src/nvidia/src`
unless they start elsewhere; the one structure used was compared with
535.113.01, the firmware's version, and is the same) and Mesa (paths
under `src/nouveau`). Facts about Linux's nouveau are from its patch
descriptions; no code of it was used.

## Who sets it up

The memory that says which tiles are compressed (compression bits, and
the cache of them, the CBC) was thought to need an allocator of ours. It
does not:

- **The firmware reserves the backing store at boot**, at the bottom of
  video memory: `kernel/gpu/mem_mgr/arch/turing/mem_mgr_tu102.c:593` ("When
  GSP is in use, CBC is placed at the beginning of memory") and `:619`,
  where whether there is one is `!bDisableCompbitBacking`. In the boot log
  it is part of region 0, 0x0-0x18fffff, reserved. The next region, which
  the pool is made from, is reported as "compressed yes".
- **The card finds a page's tags by itself in raw mode.**
  `kernel/gpu/mmu/kern_gmmu.c:898`: "In raw mode or when SR-IOV is enabled,
  HW handles compression tags", and the entry's COMPTAGLINE is 1 whatever
  the page. Without raw mode the host works a line out for every page.
- **The host only asks.** `kernel/gpu/mem_sys/kern_mem_sys.c:317-365`
  (`kmemsysAllocComprResources_KERNEL`) allocates nothing; it requires raw
  mode or one-to-one. Both, and the page a tag covers, are in the answer to
  `NV2080_CTRL_CMD_INTERNAL_MEMSYS_GET_STATIC_CONFIG`, 0x20800a1c
  (`src/common/sdk/nvidia/inc/ctrl/ctrl2080/ctrl2080internal.h`).
- nouveau says the same: compression works only with GSP firmware, which
  initialises the backing store with enough tags for all of video memory;
  and it leaves COMPTAGLINE zero from GA100 on.

Nothing in the card is programmed by this kernel for it. The page kind is
the switch.

## What a compressed image must keep to

- **Whole compression pages.** `kernel/gpu/mem_mgr/arch/maxwell/mem_mgr_gm107.c:198-206`:
  "Both size and offset should be aligned to compression pagesize", and
  pages of 64 KiB or more.
- **One kind for everyone who reads it.** The bytes in memory are
  compressed. The 3D engine, the texture units and the copy engine read
  them right through a mapping of the compressible kind, and nobody does
  through another kind or BAR1. NVK for that reason refuses images the host
  copies (`vulkan/nvk_image.c:804`).
- **The 3D engine is told** per target, SET_COLOR_COMPRESSION(i),
  SET_Z_COMPRESSION, SET_STENCIL_COMPRESSION: `vulkan/nvk_cmd_draw.c:1365,
  1380, 1455`.
- **Kinds** (`src/common/inc/swref/published/turing/tu102/dev_mmu.h`; RM's
  choice `mem_mgr_tu102.c:117-290`, Mesa's `nil/image.rs:776`):

  | format | plain | compressed |
  |---|---|---|
  | colour | 0x06 | 0x08, or 0x09 without post-L2 compression |
  | D32_SFLOAT | 0x06 | 0x09 (RM; Mesa takes 0x08) |
  | D16_UNORM | 0x01 | 0x0B |
  | D24_UNORM_S8_UINT | 0x03 | 0x0C |
  | D32_SFLOAT_S8_UINT | 0x04 | 0x0D |

- **Freed memory.** A plain kind ignores the tags, so memory that was
  compressed and is used again plainly holds what is written to it. Used
  again compressed, it holds nothing defined, which is what Vulkan says of
  a new image. The scrub stays a physical fill, as RM's is, now with
  LAUNCH_DMA's DISABLE_PLC, which RM sets on every fill from Turing on
  (`kernel/gpu/mem_mgr/channel_utils.c:972`).
- **Clears.** Nothing is written to the zero-bandwidth-clear tables; NVK
  does not either. A clear is compressed like any other drawing.

## What is done

Kernel:

- `compression.rs` reads the answer and decides. Compression is offered
  only with a backing store, raw mode, a pool the firmware says can be
  compressed, and a page size that agrees with its shift. Anything else, a
  refusal included, leaves every image as it was.
- `nvmmu.rs` packs the entry; `gpu.rs`'s `vram_alias` maps a compressible
  kind only over whole compression pages, physical ones too, of memory the
  program's processor has no view of.
- SYS_GPU 24 tells a program's driver. `gpu compress off` stops the offer
  for programs started after it, `on` restores it.

Vulkan driver (`image.rs`, `may_squeeze` and `squeeze`):

- An image of optimal tiling with colour or depth attachment usage, no
  smaller than a compression page and not made with
  `VK_IMAGE_CREATE_ALIAS_BIT`, asks for memory in whole compression pages.
  So nothing else in the same allocation shares a page with it, which is
  what NVK gets from dedicated allocations and DXVK's suballocation does
  not give.
- When it is bound to video memory it is seen through a compressible alias
  of those pages, and everything the driver does with it goes through that
  address. If any of it cannot be had, it gets what it had before.
- One line an image: `vulkan: target I12 format 97 1280x720, 7200 KiB:
  kind 0x8, compressed`, or `kind 0x6, not compressed: ` and why.
- `MUNINN_VK_COMPRESS=off` turns it off for one program.

## Tests

- tools/memcheck: the answer's offsets, every reason to refuse, the page
  table entry. nvpush: the words for a compressed target, and that the next
  one is not left enabled.
- `VKPRESS.EXE` (userland/vkpress): six colour and four depth formats,
  cleared, partly cleared, drawn, blended, read by a shader, copied in and
  out, their neighbours in the allocation, their memory used again as a
  buffer and as a plain image; every texel compared. It is right on
  NVIDIA's Windows driver on the same card, and says WRONG for a single
  changed texel or word (three such changes were tried).
- Its last two lines time 100 blended passes over a 2560x1440 RGBA16F
  target, of a flat colour and of noise. NVIDIA's driver: 11.1 ms and
  20.3 ms. The shader work differs a little too, so the comparison that
  counts is each line with itself, compression on and off.

## On the laptop (2026-12-28, e62fac0)

**Off by default since the evening of the same day.** HDRPTest's sky had
black tiles, smears and coloured streaks in every run with compression on,
and in none with it off. VKPRESS did not see it: it has no 3D image, no
cube and nothing written by a compute shader. `gpu compress on` turns it on.

- The firmware: raw mode yes, tags backed, a tag's page 64 KiB, and bug
  3046774 yes - so colour goes without post-L2 compression, kind 0x9.
- VKPRESS.EXE: every texel right with compression on and with it off, and
  no fault from the card.
- 100 blended passes of a flat colour: 8.4 ms compressed, 20.0 ms not.
  Of noise, which does not compress: 19.8 ms and 19.9 ms.
- HDRPTest settled, off, on, off: 99.1, 101.6 and 98.3 frames a second,
  the shader clock 1435, 1435 and 1421 MHz with the card at 86 to 87 C.
  About 3%; the card is held back by its heat, not by its memory.
- What stays uncompressed is mostly too small to matter: of the targets
  refused as not a kind of image that is compressed, most are 4x4.
