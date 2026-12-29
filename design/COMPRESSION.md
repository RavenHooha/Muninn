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
- Its two "time" lines are 100 blended passes over a 2560x1440 RGBA16F
  target, of a flat colour and of noise. NVIDIA's driver: 11.1 ms and
  20.3 ms. The shader work differs a little too, so the comparison that
  counts is each line with itself, compression on and off.

## On the laptop (2026-12-28, e62fac0)

**Off by default since the evening of the same day.** HDRPTest's sky had
black tiles, smears and coloured streaks in every run with compression on,
and in none with it off. VKPRESS did not see it: it has no 3D image, no
cube and nothing written by a compute shader. On again since 844e2a0 proved
itself: the end of this file.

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

## What VKPRESS did not see (2026-12-28)

HDRPTest is wrong with compression on, in every run, and right with it
off: black tiles and coloured streaks in the sky near the horizon,
different each time. VKPRESS was right on the same card with it on. The
cause is not known. What is known:

- **From reading, no definite bug.** The driver's clears cover every
  level, layer and slice, and what it sends the card for a clear, a
  store, a fetch, a copy and the barriers between is what NVK sends. NVK
  compresses 3D, cube, mipped and storage images as this driver does, and
  has nothing for the compute or copy engine to be told. DXVK clears every
  image it makes without contents, so an image never written is not a
  likely answer.
- **From the log of a wrong run**, HDRP's three sky tables (3D,
  128x32x1024, 32 MiB) and both fog volumes (3D, 220x124x128) lie on
  2 MiB boundaries. `gpu.rs` maps such memory with 2 MiB pages, here of a
  compressible kind. The images VKPRESS compared were small and began
  64 KiB into their memory, so all of them had 64 KiB pages.
- They are format 91, R16G16B16A16_UNORM: DXVK makes a typeless image so
  and views it as SFLOAT.

So these had never been checked on the card, and any of them may be it:

1. a compressible kind in a 2 MiB page;
2. a compute shader's stores to a compressed image: over what an earlier
   image left, over a clear, over what was drawn, and over part of a
   tile (HDRP's 4x4x4 groups write half of one);
3. 3D images, with tiles one slice deep (made to be drawn into by slice)
   or up to sixteen;
4. levels and cube faces beyond two of each;
5. the texture unit and the copy engine reading any of these differently;
6. kind 0x9, which this card's firmware asks for and NVK never uses.

VKPRESS's second part (userland/vkpress/src/shapes.rs) is there to tell
the first five apart. Six shapes, made as DXVK makes HDRP's; the sky
table, the cube and a 2D image each both at the start of their memory
(2 MiB pages, but for what is left over past the last whole one) and
64 KiB into it (64 KiB pages); each cleared, stored to, copied into and
drawn into, whole and in part, in memory another compressed target has
just filled. A line for every step names the pages and says right or
WRONG, and a wrong one what was wrong by either reader: how many texels,
how many whole tiles, where, and whether they are zero or what was there
before. How to read it:

| wrong | points to |
|---|---|
| "2 MiB pages" only | the 2 MiB pages |
| "store" steps only | compute's stores |
| "store all" but not "clear, store all" | tags an earlier image left |
| "store part", "store sparse" only | tiles written in part |
| 3D only; "sliced" only or "plain" only | the slices; how deep a tile is |
| "clear black", in whole slices, layers or levels | the clear leaving them out |
| "copied out" or "fetched" alone | that reader |
| nothing | something HDRP does that is not here |
| the same with compression off | not compression |

The sixth takes a boot with the kind changed. The shaders are built with
`glslang -V`, those of store.comp and load.comp once with `-DTHREE` and
once without.

### What it said (2026-12-28, 1c1f3be)

All 111 steps right on the laptop with compression on - every image of
them logged as compressed, kind 0x9 - and all 111 with it off. So none of
the first five by itself; what is left is the kind, or something HDRP
does that is not in the list.

HDRPTest is asked instead, one group of its images at a time:
`gpu compress on 3d`, `layers`, `depth`, `stored` (2D, written by
shaders) and `drawn` (2D, only drawn into). The wrong patches of sky are
smooth and stay where they are from frame to frame, as a few wrong cells
of a table read with filtering would look; the tables are in `3d`.

### One group at a time (2026-12-28, 268c723)

HDRPTest six times. With any one of the five groups compressed: black
lines near the top of the screen as it starts and stripes across it as
it closes, outside the program's window as well. With none: neither. The
sky was right in all six.

So it is not a kind of image. **The tags are kept where the picture is.**
The firmware puts the backing store at the bottom of video memory, in
region 0, 0x0-0x18fffff; the panel still scans the UEFI's framebuffer,
0x0-0x167ffff. "Who sets it up" above quotes the first and did not ask
about the second. The card writes tags over the picture, and the desktop
draws over the tags: lines on the screen with little compressed, and with
much of it compressed, images whose tags are gone - the sky. VKPRESS's
images are few and small enough for their tags to stay in the card's
cache. The lines on the wallpaper on 5274ef0, blamed on the card's slow
memory, were most likely these; compression was on in that boot.

The firmware says so too: asked for the store's address (0x801306, build
db0e034) it answered 0x0, 0x1900000 bytes, in video memory. The picture is
in the first 0x1680000 of that. Until the picture
is somewhere else nothing is offered compression, whatever the switch
says (`compression::in_the_way`). Moving it takes a display driver.

## On our own screen: right (41facb4, 2026-12-28)

With the desktop on memory of ours and the old picture cleared, VKPRESS found
every texel right with compression on, and HDRPTest's pictures were clean,
sky and all. HDRPTest, five seconds at a time after the first five:

| compression | frames in 5 s | average | gaps over 9.1 ms |
|---|---|---|---|
| off | 579 560 547 544 544 | 555 | 1294 |
| on | 587 563 558 554 552 | 563 | 695 |

One run of each, the compressed one second. A little faster, and half as many
frames late.

## The scrub writes tags too (adaa77c, 2026-12-28)

Sean saw a black window over the whole screen for most of a second as the
desktop came up. Twenty small pictures of the glass over its first seconds
showed it: with no frame drawn in between, the picture at 0 went black from
near its top down to about 0x1540000 while the kernel's channel zeroed the
pool, 0x2f80000 to 0x1675f8000. The fill names no address down there. It
does have a tag for everything it zeroes, and the tags are kept there: what
was wiped begins and ends about where a 256th of the pool's range would.

Waiting with the desktop's first frame until the scrub was over (ead8aa9)
only moved the black to before it: half a second of nothing between the
boot's text and the desktop. The picture has to be off the tags before
anything is scrubbed, so the display is taken over as the desktop starts
(DISPLAY.md, "At boot").

On the laptop (844e2a0) the same twenty pictures go from the boot's text to
the whole desktop, 98% lit through the scrub and after it, with no black one
between. The pictures' code is gone again; it is in that commit.

## On by default (2026-12-28)

Compression is offered from the start, and `in_the_way` alone holds it back:
until the old picture has been cleared and read back as zeros, or for good
where the display was left to the UEFI. `gpu compress off` is still there.

HDRPTest on 844e2a0, compression on: 610 607 596 576 577 frames in five
seconds, 593 on average, with 99 gaps over 9.1 ms. One run.
