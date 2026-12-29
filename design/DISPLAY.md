# The display, taken over from the UEFI

2026-12-28. The panel still scans the picture the UEFI set up, at 0 in the
card's memory. The firmware keeps the tags of compressed memory in the
same place (design/COMPRESSION.md), so compressed targets draw black lines
on the glass and the desktop destroys their tags. This is how Muninn takes
the display: first the same picture from memory of our own, then flips
instead of a copy. Steps 1 to 7 have run on the card (section 7).

What a claim rests on:

- **[S]** source, with file and line. Unless another version is named, the
  line was read in NVIDIA's open modules at tag **535.113.01**, the
  firmware's own version, under `src/nvidia/src/kernel/gpu/disp/`,
  `src/nvidia-modeset/src/` (nvkms-*) or `src/common/sdk/nvidia/inc/`
  (class/, ctrl/, nvos.h). MIT. No number here is from 620.
- **[S183]** the same at 535.183.01, where the 113 file was not fetched.
- **[N]** `disp_r535.c` and `disp_gv100.c` of nouveau, MIT (Red Hat).
  Facts only. gv100's registers are Volta's; the ones used here still have
  to be shown to mean the same on GA106, which step 1 does.
- **[T]** `trace-2026-12-18`, nouveau on this card.
- **[H]** our own boot logs on this laptop.
- **[I]** inferred. Not known until a step below shows it.

**What the trace cannot say.** It is of firmware **570.144**, and the
firmware's queues and the display's push buffers were in system memory,
which mmiotrace does not see. So no RM call and no method can be read out
of it. What it has is the order and the times, how many bytes were pushed
each time, the armed state of the head, and what was *not* touched. The
pushes can still be named: their lengths are exactly those of nouveau's
method lists (section 3.6).

## The plan

One new command, `gpu display <step>`, nothing in the boot path until all
of it is proven. Section 7 has each step in full.

| step | does | can it darken the panel |
|---|---|---|
| 1 | reads registers, says them | no |
| 2 | asks the firmware about heads, outputs, link, backlight | no [I] |
| 3 | gives the firmware our instance memory, makes the display object | it should not |
| 4 | core channel; no method sent | it should not |
| 5 | window channel 0; no method sent | it might |
| 6 | one window update that names the UEFI's own surface | it might |
| 7 | the same, with the surface in memory of ours | it might |
| 8 | sixty flips between two surfaces, counted | as 7 |
| 9 | the desktop flips; console, panic and poweroff follow it | as 7 |

**The bet:** the window alone is updated and the core channel is never
sent an UPDATE. The head, its timing, the output and the link are core
state. They stay as the UEFI left them, because nothing commits anything
else. Section 2 says what that rests on and what to do if it is wrong.

**The rule that makes the bet safer:** we do not compose the window's
state, we *copy* it. Step 1 reads what the UEFI's window has armed, step 6
sends those words back, and only the surface's name and address are ours.

## 1. The objects, in order

Handles follow the kernel's own (`gsp.rs`, `alloc::OUR_PREFIX`
0x4d550000). "Internal" means the call goes to the firmware's own client
and subdevice, which the static info names (`INTERNAL_CLIENT`,
`INTERNAL_SUBDEVICE` in `commands.rs`).

| # | call | on | parameters |
|---|---|---|---|
| 1 | control 0x20800a4b GET_IP_VERSION | internal | 4 bytes: `u32 version` |
| 2 | control 0x20800a01 GET_STATIC_INFO | internal | 28 bytes, below |
| 3 | control 0x20800a49 WRITE_INST_MEM | internal | 24 bytes, below |
| 4 | alloc 0x0073 NV04_DISPLAY_COMMON | parent OUR_DEVICE, handle 0x4d550d73 | none |
| 5 | alloc 0xC670 NVC670_DISPLAY | parent OUR_DEVICE, handle 0x4d550d70 | none |
| 6 | control 0x20800a58 CHANNEL_PUSHBUFFER, class 0xC67D | internal | 40 bytes, below |
| 7 | alloc 0xC67D core channel | parent 0x4d550d70, handle 0x4d550d7d | 32 bytes, below |
| 8 | control 0x20800a58, class 0xC67E, instance 0 | internal | 40 bytes |
| 9 | alloc 0xC67E window channel 0 | parent 0x4d550d70, handle 0x4d550d7e | 32 bytes |

The order is OpenRM's (`kern_disp.c:276-519` then the client) and
nouveau's (`disp_r535.c:1433-1580`, `:1420`, `:175-193`). The two differ
in where 4 comes; it does not matter to 3. NVKMS always makes the core
channel before any window (`nvkms-evo.c:4433`), and so do we.

Not needed for the first picture, and so not in the list: the caps object
0xC673, the cursor 0xC67A, window-immediate 0xC67B (it moves a window),
the events, and INIT_BRIGHTC_STATE_LOAD 0x20800ac6. That last one carries
the laptop's backlight tables from ACPI; see section 2.3.

### 1.1 The parameters

All [S], `ctrl/ctrl2080/ctrl2080internal.h` (:67, :869, :899, :1348) and
`nvos.h` (`NV50VAIO_CHANNELDMA_ALLOCATION_PARAMETERS`). Offsets in bytes.

```
GET_STATIC_INFO, 28, all out        WRITE_INST_MEM, 24
  0 u32 feHwSysCap                    0 u64 physical address of ours
  4 u32 windowPresentMask             8 u64 size          0x10000
  8 u8  bFbRemapperEnabled           16 u32 address space 2 (FBMEM)
 12 u32 numHeads                     20 u32 cache         2 (WRITECOMBINED)
 16 u8  bPrimaryVga
 20 u32 i2cPort
 24 u32 internalDispActiveMask

CHANNEL_PUSHBUFFER, 40              the channel's allocation, 32
  0 u32 address space 1 (SYSMEM)      0 u32 channelInstance 0
  8 u64 physical address              4 u32 hObjectBuffer   0
 16 u64 limit         0xfff           8 u32 hObjectNotify   0
 24 u32 cacheSnoop    1              12 u32 offset          0
 28 u32 hclass        0xC67D/0xC67E  16 u64 pControl        0
 32 u32 channelInstance 0            24 u32 flags           0
 36 u8  valid         1
```

`hObjectBuffer` stays 0: the firmware takes the push buffer from the
control sent just before the allocation, not from a handle (nouveau does
exactly this, `disp_r535.c:81-118,175-193`; OpenRM's kernel half resolves
the handle itself and sends the same control, `disp_channel.c:738-788`).

### 1.2 Instance memory: ours to write

64 KiB of the card's memory, 64 KiB aligned. Under GSP the *host* writes
everything in it. No call binds anything. [S]
`inst_mem/arch/v03/disp_inst_mem_0300.c:93-260`, `dev_disp.h` (v03_00).

- 0x0000-0x1fff: hash table, 1024 entries of `u32 handle, u32 context`.
- 0x2000-0xffff: context DMAs, 32-byte aligned. The first is left unused.

```
context = (client & 0x3fff) | (byte offset >> 5) << 14 | channel << 25
slot    = h[9:0] ^ h[19:10] ^ h[29:20]
        ^ ((client & 0xff) << 2 | h >> 30)
        ^ ((channel & 0xf) << 6 | (client >> 8) & 0x3f)
        ^ ((channel >> 4) & 7)              taken? then the next slot
```

`channel` is 0 for core, 1+i for window i. `client` is OUR_CLIENT.

A context DMA is five words. It is the display's replacement for page
tables: a physical range, so **the display takes physical, contiguous
addresses**.

| word | |
|---|---|
| 0 | bits 1:0 where: 1 card, 2 system, 3 system snooped; bit 2: 1 = may write; bit 20: 0 pitch, 1 block-linear |
| 1, 2 | first byte >> 8, low and high |
| 3, 4 | last byte >> 8, low and high |

Ours, for the first picture:

| handle | what | at | words |
|---|---|---|---|
| 0x4d550d00 | all of the card's memory, pitch | 0x2020 | 5, 0, 0, 0x17fffff, 0 |
| 0x4d550d01 | the notifiers' page | 0x2040 | 5, page >> 8, 0, (page + 0xfff) >> 8, 0 |

One range over all memory (6144 MiB, [T] dmesg) means a surface is named by
its own address, and the UEFI's surface at 0 can be named too. nouveau does
the same. Test vectors, client 0x4d550001:

| entry | slot | byte | context |
|---|---|---|---|
| 0x4d550d00 on window 0 | 211 | 0x698 | 0x02404001 |
| 0x4d550d01 on window 0 | 210 | 0x690 | 0x02408001 |
| 0x4d550d01 on core | 146 | 0x490 | 0x00408001 |

**The UEFI's entries are copied in first.** Its window names its surface
through *its* table. If 0x610014 says where that is (step 1), its 64 KiB
are copied word for word into ours - contexts hold offsets, so they stay
true - and our entries go into free slots, our context DMAs into space
that is zero (move them up if 0x2020 is taken). Then a look-up under the
old handle still finds the surface at 0, whether or not the hardware does
one. The cost is a copy of 64 KiB.

### 1.3 Channels: not GPFIFO

- A push buffer is one 4 KiB page of plain words, in system memory,
  snooped. [T]: nouveau's were in system memory on this card, since
  neither they nor writes to them appear.
- `PUT` is at +0 and `GET` at +4 of the channel's registers, in **bytes**
  ([T]: 0xa8 after 42 words; the class header's field `9:0` does not say
  so). Core 0x680000, window i 0x690000 + i * 0x1000. There is no other
  doorbell. `sfence` before `PUT` (`nvkms-dma.c:109-118`).
- A header is `count << 18 | method`, then `count` words for that method
  and those after it. At the end of the page, 0x20000000 jumps to the
  start (`class/clc67e.h`; `nvkms-dma.c:192`). `PUT` must not be made equal
  to `GET` by wrapping.
- What is sent collects in the *assembly* state. `UPDATE` commits **all**
  of it to the *armed* state, which the hardware shows. Both are readable:
  core armed at 0x688000 + method, window i armed at 0x690800 + i * 0x1000
  + method; assembly at the same without 0x8000 and 0x800
  ([S] v03_00 `dev_disp.h:60-62` for core; [N] `disp_gv100.c` for windows).

## 2. Can the surface move without a modeset?

**Probably yes, by a window update alone. About four in five.** That is
[I]: no driver read for this does it without a modeset first.

### 2.1 What it rests on

1. **The firmware taking the display does not put the head out.**
   NVKMS: after the core channel is allocated "the boot display/heads are
   still active" (`nvkms-modeset.c:3923-3934`), and it asks which head the
   UEFI lit only *after* that allocation (`nvkms-rm.c:3374-3379`). It
   turns heads off itself when it wants them off (`nvkms-evo.c:4838-4862`).
2. **The UEFI's head state outlives the allocation and even an update.**
   [T]: nouveau allocated everything by 134.003, sent its first core UPDATE
   at 134.060, and read the head at 134.1488: raster, clock and blanking
   are the panel's 2560x1440 mode. Its own mode was only sent at 134.1495.
   That first update carried no raster at all (13 words, section 3.6).
3. **The UEFI maps windows as everyone does:** 2n and 2n+1 to head n
   (`nvkms-modeset.c:3053-3057`). So window 0 is the one, and its owner,
   which cannot change on a lit head, need not.
4. **A window can be updated without the core.** The interlock flags are
   bits that may be 0. Every ordinary flip works this way.

### 2.2 What speaks against it

- NVKMS warns that the core's assembly after the allocation is state it
  does "not want to commit" (`nvkms-modeset.c:3693-3706`), and it refuses
  flips until a modeset has moved the channel "from vbios to driver"
  (`nvkms-flip.c:501-511`). The first is why we never send a core UPDATE.
  The second is NVKMS's rule. It does not say the hardware refuses.
- Point 2 is from firmware 570.144, not ours. And in it the head had
  stopped: its line and frame counters read 0 from 134.1488 until nouveau's
  own mode ran. nouveau's update had taken the output away; so it shows
  that the *state* stays, not that the light does.
- Allocating a window channel the UEFI is still using could reset it. In
  the trace a modeset follows too soon to tell. This is the largest single
  doubt, and step 5 is nothing but this question.

### 2.3 If it is wrong: the same mode, set by us

Then step 6 becomes: one core UPDATE interlocked with one window UPDATE.
Every core method is again copied from the armed state read in step 1. The
mode, for checking ([T], and measured by us at 164.96 Hz):

| method (head 0) | armed at | value | means |
|---|---|---|---|
| 0x2004 CONTROL_OUTPUT_RESOURCE | 0x68a004 | 0xfc00004c | 8 bits a colour, both syncs negative, no packet window |
| 0x200c PIXEL_CLOCK_FREQUENCY | 0x68a00c | 0x29b46c10 | 699,690,000 Hz |
| 0x2064 RASTER_SIZE | 0x68a064 | 0x06170aa0 | 2720 x 1559 |
| 0x2068 RASTER_SYNC_END | 0x68a068 | 0x0009001f | 31, 9 |
| 0x206c RASTER_BLANK_END | 0x68a06c | 0x0070006f | 111, 112 |
| 0x2070 RASTER_BLANK_START | 0x68a070 | 0x06100a6f | 2671, 1552 |

The rest of the list, in the order to send it: `SET_CONTEXT_DMA_NOTIFIER`
0x208; for windows 0 and 1 `WINDOW_SET_CONTROL` 0x1000 + w * 0x80 (owner
head 0), the format bounds 0x1004 and 0x1008, `WINDOW_USAGE_BOUNDS` 0x1010;
`SOR_SET_CONTROL` 0x300 + s * 0x20 (owner mask bit 0, protocol in 11:8, 8
or 9 for DisplayPort); for head 0 every method of `clc67d.h` from 0x2000 to
0x2030 and 0x2048 to 0x2078, `DISPLAY_ID` 0x2020 (from step 2),
`PIXEL_CLOCK_FREQUENCY_MAX` 0x2028, `HEAD_USAGE_BOUNDS` 0x2030, viewports
0x204c and 0x2058, `MIN_FRAME_IDLE` 0x2218, the output LUT 0x2280-0x228c
(copied to memory of ours if there is one), and the DSC block 0x22d4-0x235c
if 0x22d4 is not 0. Then notifier control, interlocks, `UPDATE`.

**The link.** While the output keeps its owner and the clock does not
change, there is nothing to train [I]. If the head has gone out, the link
has to be brought up, by calls on object 0x0073 and not by registers:
`DFP_ASSIGN_SOR` 0x731152 (80 bytes) **only after** the core channel
exists - before it, the firmware unroutes the lit output and the channel
hangs (`nvkms-evo.c:4838-4847`) - then `DP_CTRL` 0x731343 (28 bytes: lanes
and rate as step 2 read them), then `DP_CONFIG_STREAM` 0x731362. 699.69 MHz
at 24 bits is 16.8 Gbit/s, so without DSC the link is four lanes at 5.4 or
more [I]. In the trace, turning off took 78 ms and turning on 25 ms.

**The backlight.** Unknown after a head has gone out. The call is
`SPECIFIC_SET_BACKLIGHT_BRIGHTNESS` 0x730292; reading it was refused in the
trace (-22, `nouveau-dmesg.txt`), though nouveau had done
INIT_BRIGHTC_STATE_LOAD. A black panel with a head that counts frames and
no underflow is most likely this. The window-only way never touches it,
which is one more reason to try it first.

## 3. The methods

Offsets and fields [S] `class/clc67e.h`, `class/clc67d.h`.

### 3.1 The window, whole (step 6)

Words in the push buffer. "armed" is the word step 1 read at 0x690800 +
method. 72 words, and more only if a CSC is found on.

| header | methods | words |
|---|---|---|
| 0x0008021c | CONTEXT_DMA_NOTIFIER, NOTIFIER_CONTROL | 0x4d550d01, byte offset of the notifier (bits 11:4) |
| 0x00040218 | CONTEXT_DMA_SEMAPHORE | 0 |
| 0x00040338 | CONTEXT_DMA_ACQ_SEMAPHORE | 0 |
| 0x00040308 | PRESENT_CONTROL | 1: every blank, not tearing, no timestamp |
| 0x00100224 | SIZE, STORAGE, PARAMS, PLANAR_STORAGE(0) | armed; expected 0x05a00a00, 0, 0xcf or 0xe6, 0x100 |
| 0x00040240 | CONTEXT_DMA_ISO(0) | 0x4d550d00 |
| 0x00040260 | OFFSET(0) | card address >> 8 |
| 0x00040290 | POINT_IN(0) | armed; 0 |
| 0x00040298 | SIZE_IN | armed; 0x05a00a00 |
| 0x000402a4 | SIZE_OUT | armed; 0x05a00a00 |
| 0x000402a8 | CONTROL_INPUT_SCALER | armed; 0x11, two taps |
| 0x001c02ec | composition control, alpha, factors, four keys | armed |
| 0x0004033c | SCAN_DIRECTION | armed; 0 |
| 0x00300400 | FMT_COEFFICIENT, 12 of them | armed; identity is 0x10000 at 0x400, 0x414, 0x428 |
| 0x000c0440 | ILUT_CONTROL, CONTEXT_DMA_ILUT, OFFSET_ILUT | section 3.2 |
| 0x0004045c, 0x000404a0, 0x000404bc | CSC00CONTROL, CSC0LUT_CONTROL, CSC01CONTROL | armed |
| 0x00040528 | CONTEXT_DMA_TMO_LUT | 0 |
| 0x0004053c, 0x00040580, 0x0004059c | CSC10CONTROL, CSC1LUT_CONTROL, CSC11CONTROL | armed |
| 0x00080370 | INTERLOCK_FLAGS, WINDOW_INTERLOCK_FLAGS | 0, 0 |
| 0x00040200 | UPDATE | 1 (RELEASE_ELV) |

A CSC whose control word is on needs its 12 coefficients too, at control +
4. Pitch is in units of 64 bytes. On this class STORAGE has no pitch bit
(`nvkms-evo3.c:7937`, supportsSetStorageMemoryLayout FALSE); bit 20 of the
context DMA says it.

### 3.2 The input LUT

NVKMS gives every window one unless the surface is FP16, because the
pipe behind it is FP16 (`nvkms-evo3.c:4400`). We do what the UEFI did:

- armed 0x444 is 0: send 0.
- it is not 0: find it through the UEFI's table, copy the table to a page
  of ours, name it by 0x4d550d00 and its address. The core's bounds
  (0x689010 bit 16, ILUT_ALLOWED) allow it, since the UEFI's window has it.
- the UEFI's table cannot be found: write the identity. [T] has the bytes:
  32 zero bytes, then 1025 entries of four u16 (R, G, B, 0), FP16 of i /
  1024 - 0, 0x1400, 0x1800, 0x1a00 ... 0x3bfe - with the last repeated.
  ILUT_CONTROL is DIRECT10, not interpolated, size 4 + 1025:
  `(1029 << 8) | (2 << 2)` = 0x00040508.

### 3.3 A flip (step 8 on)

```
0x0008021c  0x4d550d01  notifier offset
0x00040260  address >> 8
0x00080370  0  0
0x00040200  1
```

Ten words. It is taken at the next vertical blank. In the trace the one
window update there is went from PUT to taken in 6.5 ms, one frame. The
pitch, size and format may change in the same way.

### 3.4 Knowing that it was taken

A notifier is 16 bytes: word 0 has the present count in 7:0 and the status
in 31:30, words 2 and 3 a time. The host writes 0 first. A window's goes to
**1 (BEGUN)** when its surface is on the glass; a core's to **2
(FINISHED)** ([T] both; [S] `clc67d.h`, NV_DISP_NOTIFIER). BEGUN also means the
surface before it is free.

For the card to wait rather than us: `ACQ_SEMAPHORE` (0x330-0x338) holds a
flip until a value is there, so a frame can be queued before it is drawn;
the release semaphore (0x20c SKIP_ACQ, 0x214, 0x218) tells the 3D engine a
surface is free (`nvkms-evo3.c:3532-3606`). Neither before step 9.

### 3.5 Interlocks

A window's INTERLOCK_FLAGS bit 0 names the core, WINDOW_INTERLOCK_FLAGS
bit w a window; the core's are 0x218 and 0x21c. Channels that name each
other wait, and take their updates on the same blank. If one names another
that never sends its UPDATE, **both hang**. So: all zero, until a core
UPDATE has to go with a window's. A window's owner may not change in an
update interlocked with it (`nvkms-modeset.c:3037-3040`).

### 3.6 The trace's pushes, named

The lengths against nouveau's lists; every one fits exactly.

| time | channel | words | what |
|---|---|---|---|
| 133.9764 | core | 42 | notifier 2, bounds of 8 windows x 5; no UPDATE |
| 134.0602 | core | 13 | output owner 2, display id 2, UPDATE with notifier 9: head off |
| 134.1495 | core | 50 | owners 16, raster and clocks 15, viewport 4, output 2, id 2, resource 2, UPDATE 9 |
| 134.1918 | window 0 | 37 | notifier 3, image 17, blend 8, ILUT 4, UPDATE 5 |
| 134.1918 | core | 14 | output LUT 5, UPDATE 9, interlocked with the window |

## 4. What a surface must be

- In the card's memory, **contiguous**, named by physical address. No page
  table is involved. `vram_take` gives that.
- Its address a multiple of 256 (the method); NVKMS wants 1 KiB
  (`nvkms-surface.c:178`) and a base of 4 KiB ([S183]
  `nvkms-types.h:86`). We take 64 KiB.
- Pitch a multiple of 64, at most 0x1fff * 64 bytes. The first surface
  keeps the UEFI's 16384 so that one thing changes at a time: 0x1680000
  bytes. Later 10240, which is 14.1 MiB.
- Pitch layout, generic kind 0 in our page tables, uncompressed. The
  display also scans block-linear up to 32 GOBs high, by a context DMA with
  bit 20 set. It never scans a depth kind.
- Not to be given back while on the glass: `vram_give` has it wiped, or
  hands it to the next one who asks.

The processor reaches it: BAR1 maps the pool at its own addresses, checked
at boot [H]. That is what keeps the console and a panic visible later.

## 5. Knowing without a camera

`display::witness(why)` prints one block, before and after every risky
call, and the log is saved to the stick both times:

| read | good |
|---|---|
| 0x616330 twice, 200 ms apart: line 15:0, frame 31:16 | frame up by 33 |
| 0x612078 bits 9:8, the head's mode | 2, awake |
| 0x68a064, 0x68a00c, 0x688300 + s * 0x20 | as in step 1 |
| 0x690a60, 0x690a40: armed OFFSET and context DMA | what was asked for |
| window GET, PUT | equal |
| the notifier | BEGUN within 20 ms |
| 0x610630 core state, 0x610664 window 0 state | [N]: bits 20:16 = 0xb, bits 19:16 = 4, when idle |
| 0x611020 + 12 * channel: status, data, code | unchanged since step 1. [N]: method = bits 11:0 << 2, reason 14:12 |
| 0x611c30, 0x611ec0, 0x6107a8 | 0 but for the blank's own bit |
| 0x611d80 | bit 1 still set, which is ours |
| from step 3: control 0x50700203 on 0x4d550d70, 24 bytes, head at 4 | `underflow` at 12 and `epfifoUnderflow` at 16 are 0 |
| from step 3: control 0xc3700104 on 0x4d550d70, 20 bytes: class at 4, instance at 8 | the channel's state at 16: bit 13 is the UEFI's, bit 0 idle |

**Supervisor interrupts: nothing to do.** They are the three pauses in a
modeset where software sets clocks and links. In the trace nouveau, on GSP,
never read or wrote one supervisor register through two core updates that
needed them. The firmware does them. We only log 0x611c30. If one of bits
2:0 stays set, the firmware is stuck, and that is worth knowing.

**Exceptions** are the hardware refusing an update: a bad handle, a window
wider than its bounds. The channel stops, and the last picture normally
stays [I]. We log the three words and do not acknowledge them: they are the
firmware's.

**A black panel with a good witness** means the light or the link. A black
panel with a frame count that stands still means the head.

## 6. When it goes wrong

- **The log comes first.** `serial::save_now` before each risky call names
  the call, so a machine that hangs in it still says which it was.
- **Can you read this?** After each risky call the command prints a line
  and waits 20 seconds for a digit it names, a new one each time: any other
  key is what somebody at a black panel tries. That digit: done. No digit: it goes back (next
  item), waits 20 seconds more, and then runs `poweroff`. The person at a
  black panel need do nothing.
- **The way back** exists from step 6 on: the same window update with OFFSET
  0. It needs the window channel only. The 23 MB at 0 are still the last
  picture drawn there. Before step 6 there is nothing to undo; a head put
  out by step 3, 4 or 5 is brought back only by section 2.3, or by turning
  the machine off.
- **A channel that will not move** (`GET` behind `PUT` after 100 ms):
  `SET_ACCL` 0xc3700102, 20 bytes, lets it skip what it waits for (bit 0 the
  present interval, bit 2 semaphores, bit 3 interlocks). Logged, tried once,
  then left alone.
- **No firmware answer:** the 8 second wait in `ask_the_firmware` ends the
  step. The machine stays up; the desktop's drawing does not use the
  firmware.

**At poweroff.** Freeing a display channel makes the firmware put its heads
out, unless it is told not to just before *each* free: control 0x50700117
SET_RMFREE_FLAGS on 0x4d550d70, 8 bytes, `u32 0, u32 1` (PRESERVE_HW;
`ctrl5070chnc.h:900-932`, `nvkms-rm.c:2857-2888`). So, in
`desktop_shutdown`, before the graphics objects: the console moved to the
front surface; flag, free window; flag, free core; free 0xC670; free 0x0073;
then all that is there today. The UEFI sets the display up from nothing at
the next start, so the next system finds what it always finds. There is no
reboot command today; one added later goes the same way.

## 7. The steps

Each is one boot and one log. A step that went well may be followed by the
next in the same boot. New code goes in two files: `kernel/src/display.rs`,
plain arithmetic tested in `tools/`, and `kernel/src/scanout.rs`, which
touches the card. Line counts are guesses.

### Step 1: `gpu display` - read and say (about 180 lines)

Registers only, no call. Read *named* methods, not whole ranges, each
through `nvidia::answered`:

- 0x6254e8 ([N]: bit 1, the UEFI still owns the display), 0x625f04,
  0x610010 and 0x610014 ([N]: instance memory: where in bits 1:0, bit 3
  valid; address >> 16);
- core, armed and assembly: 0x208-0x21c, SOR_SET_CONTROL 0-3, windows 0 and
  1 at 0x1000-0x1010 and 0x1080-0x1090, head 0's methods as in section 2.3;
- window 0, armed and assembly: every method in section 3.1, and the ISO
  context DMA of window 1 (armed at 0x691a40), which should be 0;
- the witness of section 5, without its two controls;
- if 0x610014 answers: its 64 KiB through PRAMIN, and each hash entry in
  use: handle, client, channel, and the context DMA's five words.

Go on when: head 0 is the table in 2.3; the window's OFFSET << 8 plus the
base of its context DMA is 0; SIZE is 2560x1440 and PLANAR_STORAGE 0x100;
the frame count moves.

Proves the plan wrong: window 0 armed with no surface (another window or a
VGA path shows the picture; then find which), or `0xbad.....` for the
window's armed state (then nothing can be copied: section 3.1 is sent with
the expected values, and step 6 is a bigger bet). If only 0x6100xx and
0x6254e8 are refused, go on; the UEFI's table is then not copied.

### Step 2: `gpu display ask` (about 200 lines)

The firmware asked, nothing set. Internal: GET_IP_VERSION, GET_STATIC_INFO.
Then 0x0073 is made, and on it, `u32 0` (the subdevice) first in each:

| control | bytes | in | out |
|---|---|---|---|
| 0x730102 GET_NUM_HEADS | 12 | | heads at 8 |
| 0x730287 GET_ALL_HEAD_MASK | 8 | | mask at 4 |
| 0x730120 GET_SUPPORTED | 12 | | displays at 4 |
| 0x730122 GET_CONNECT_STATE | 16 | flags 1 (cached) at 4, displays at 8 | displays at 8 |
| 0x730126 GET_ACTIVE | 16 | head at 4 | display id at 12 |
| 0x730166 GET_BOOT_DISPLAYS | 8 | | mask at 4 |
| 0x73028b OR_GET_INFO | 56 | display at 4 | output at 8, type at 12 (2 = SOR), protocol at 16, "lit by VBIOS" at 48 |
| 0x731140 DFP_GET_INFO | 16 | display at 4 | flags at 8: bit 15 embedded, 19:17 link rate |
| 0x731360 DP_GET_LINK_CONFIG | 16 | display at 4 | lanes at 8, rate at 12 |
| 0x730291 GET_BACKLIGHT_BRIGHTNESS | 16 | display at 4 | level at 8 |

Then 0x0073 is freed, and the witness is printed before and after.

All ten numbers and layouts were read again in the 535.113.01 headers before
any was sent. It matters: in 620 the number 0x730120 is another call,
SYSTEM_EXECUTE_ACPI_METHOD.

Go on when: 0x0073 is made, the IP version is 4.x, and the witness did not
change. GET_ACTIVE may answer 0: NVKMS says it is only right once the core
channel is there (`nvkms-rm.c:3374`), so step 4 asks again. Refusals are
answers; only the first two calls and the object are needed.

Proves the plan wrong: 0x0073 or the internal controls refused. Then our
start of the firmware leaves its display side out, and that is the thing to
find first (the registry we send is empty).

**Steps 1 and 2 on the card, 2026-12-28, build db0e034.** Every value that
was due was there: the mode, the size, the pitch, a surface at 0, 33 frames
in 200 ms before, between and after. What was not known:

- 0x610010 reads 1 and 0x610014 reads 0. The UEFI's instance memory is
  switched off, so its table cannot be copied. The head shows its picture
  all the same: the window holds what the look-up gave. Its name is
  0x45564144, and as its base is 0, step 3 defines that name itself.
- The window's update was interlocked with the core's (0x370 and 0x374 are
  1). Ours sends 0.
- No input LUT, no colour conversion, no output LUT, no DSC. Format 0xcf.
  The format coefficients are 0xfffc and not 0x10000.
- PUT of window 0 reads 0x80000000: locked, to the UEFI.
- An exception word at rest is 0x80: its low bits name the last method,
  0x200. 0x611ec0 is the interrupts pending, and bit 0 is the blank.
- IP version 4.1.0. Four heads, eight windows. The panel is display 0x400,
  on output 1, DisplayPort B, 4 lanes at 5.4 Gbit/s. Its brightness is
  refused (0x56), as in the trace. Others there can be: 0x100
  (DisplayPort), 0x200 and 0x800 (HDMI).

### Step 3: `gpu display take` (about 220 lines)

1. 64 KiB from `vram_take`, 64 KiB aligned; zeroed through PRAMIN; the
   UEFI's table copied in; our two context DMAs and three entries added; all
   of it read back and compared.
2. Witness; log saved: "before WRITE_INST_MEM".
3. WRITE_INST_MEM. Witness. 0x610010 and 0x610014 again: they should name
   our memory. Our entries read back: the firmware may have cleared it. If
   so, write them again.
4. Log saved: "before the display object". Alloc 0xC670. Witness, now with
   the two controls: the channel states of core and window 0 are the
   firmware's own word on who holds them.
5. "Can you read this?" The desktop is up and draws all the while, so a
   living picture is a clock that ticks and a pointer that moves.

Go on when: both calls answer 0, the frame count moves, no exception, and
the picture lives. Leave it all in place; it is freed at poweroff.

Proves the plan wrong: the picture goes when instance memory changes. If the
UEFI's table had been copied, the head was put out by the firmware itself:
go to section 2.3. If it had not been, that is the first suspect.

### Step 4: `gpu display core` (about 130 lines)

Log saved; a push page; CHANNEL_PUSHBUFFER; alloc 0xC67D. **Not one method,
and PUT is not written.** Witness. Then the core's assembly beside its
armed state, method by method: equal means that even a core UPDATE would be
harmless; different is what NVKMS warns of. GET_ACTIVE and OR_GET_INFO
again. Both answers decide how hard section 2.3 would be.

Go on when: the picture lives. Wrong if: the head stops.

### Step 5: `gpu display window` (about 50 lines)

The same for 0xC67E, instance 0. The armed state of window 0 must be the one
from step 1, and the picture must live. Assembly beside armed again.

If the window's armed surface is now 0 and the head still counts, the
allocation cleared the window. Then step 6 is what brings the picture back,
and it is worth going on at once, in the same command, before giving up.

### Step 6: `gpu display same` (about 170 lines)

Section 3.1 with OFFSET 0. Nothing should be seen at all. The log must
show BEGUN within 20 ms, GET at PUT, armed 0x690a40 = 0x4d550d00, no
exception. An exception names the method the hardware minds: correct that
word and try again, next boot.

### Step 7: `gpu display ours` (about 90 lines)

A surface from the pool, 0x1680000 bytes. A test card is drawn into it
through BAR1: the picture at 0 copied, a green border 32 pixels wide and the
words "THIS IS MUNINN'S OWN MEMORY". One flip to it, ten seconds, one flip
back. The desktop keeps drawing at 0 and is frozen on the test card
meanwhile, which is right. The person says whether there was a green border
with straight edges.

This is the first goal. After it `gpu compress on` can be tried while the
card shows our surface, with nothing at 0 on the glass.

**Steps 3 to 7 on the card, 2026-12-28, build 2d70f1f.** All went well the
first time, and the bet was won: the window alone was updated, the core was
never sent a word, and the head did not miss a frame.

- New instance memory did not disturb the head. The names were kept.
- The core's assembly after the allocation is the UEFI's state: 0 of 62
  words differ. A core UPDATE would change nothing.
- Making window channel 0 left its armed state and the picture alone, and
  its assembly blank. So the first update must be the whole of 3.1.
- PUT to BEGUN: 4.0, 4.1 and 5.5 ms, within a frame of 6.06. Colours in
  their order, borders straight.
- With the window channel just made, its exception word reads 0x178: the
  reason is 0, and the method 0x5e0, past the last that is known. After the
  first update it reads 0x80 again.
- Freed with PRESERVE_HW, each answered 0.

### Step 8: `gpu display flip` (about 110 lines)

Two surfaces, a bar that moves by 16 pixels a frame, 600 flips. Logged: time
from PUT to BEGUN (least, most, mean), the present count, flips that took
more than one frame, blanks counted beside them. Expected: 600 flips in 3.64
seconds, none late. One flip is held back by an acquire semaphore released
after 100 ms, to see that work, and the release semaphore is watched, to
see *when* it is written.

### Step 9: the desktop (about 300 lines)

Behind `gpu display on` at first; at boot when it has been good for some
days. The parts are section 8 and section 9's list.

**First half, `gpu display desktop`, still with a copy.** The bottom 23 MB of
the pool are kept out of it at boot and mapped beside the UEFI's picture.
The desktop is told to copy its frames there and draws one whole; the
window is flipped to it; the console and a panic follow (`screen::move_to`).
Then the memory at 0 is cleared to zeros, which is what it held when the
firmware laid the tags out [I], and compression is allowed again. The way
back is the same in the other order. At poweroff the panel is put back on
the first picture before the channels are freed.

**Second half: two screens and flips instead of the copy.** Both are the
bottom of the pool, 0x1900000 and 0x2f80000: the back buffer used to be
carved from the top of the card's memory, past the end of the piece the
display's name `ALL` covers and past what BAR1 maps, and a flip to it would
have been refused. They take turns (`redraw::Turns`):

- A frame is drawn in the one that is not on the glass, then the panel is
  pointed at it (`scanout::flip`, ten words) and the compositor sleeps until
  the notifier says BEGUN. Then the other is free.
- That other one missed the frame just shown, so the next frame draws its own
  damage and the last one's. After a copy both hold the frame and nothing is
  owed. `tools/drawcheck` paints it both ways, flips and copies mixed.
- The push page is a ring: ten words at a time, a jump in place of the words
  that would reach its last one. That is every hundred flips.
- The console and a panic are told where to draw as soon as the flip is asked
  for (`screen::will_be_at`), and go there when they next draw to the glass.
- They begin when the console has followed at boot. `gpu display flips off`
  goes back to copies, onto whichever screen is on the glass; `on` flips
  again. Going back to the UEFI's picture stops them first (`still`).
- A flip not taken within 100 ms gets `unstick`, and if that does not help
  there are no more this boot: the panel is asked what it shows, and frames
  are copied there.
- A resting desktop's small signs of life are still copied: a flip would draw
  the last one's place and everything between again.
- A panic stops the desktop first and lets a flip under way end, 20 ms at
  most. Before a review of this, the frame being composed on the other core
  would have been flipped over the panic's words.

**f2bb119 (2026-12-29), the first run on the card: right.** 10440 updates
went in, some hundred times round the push page, and none was lost; the
panel went back to the UEFI's picture at poweroff. HDRPTest, frames in five
seconds after the first five:

| shown by | frames in 5 s | average | on the card, for showing one |
|---|---|---|---|
| flips | 595 574 555 543 538 | 561 | 0 us |
| copies | 550 545 542 543 551 | 546 | 108 us |

That does not say flips are faster: the first run had cold fans at 4100 rpm,
the second began with a hot card, and cooling took the processor's boost
away half way through the first and ten seconds into the second. 108 us of a
frame of 9 ms is about what there was to win for a window that size. The
copies waited 1.2 ms for a blank on average and the flips 5.8: most copies
found a blank's mark from before the frame was drawn and went out in the
middle of a scan, which can tear. A flip cannot.

A flip asked for late in a frame takes the blank after next: one in six of
HDRPTest's took over 8.5 ms.

**46d3cdb (2026-12-28): the switch went right, and every program after it
lost its channel** - "Shader Program Header 11 Error" and 18, compression on
or off, four of four. The clearing of the picture at 0 went through BAR1
offset 0, and BAR1 has mapped nothing there since the firmware took it over:
the boot log's survey of BAR1 shows one live PD0 entry, whose first page is
not valid. The clearing did not land (the first word read back as a pixel of
the wallpaper). An access to an address BAR1 does not map is an MMU fault of
engine 128, after which NVIDIA's driver binds BAR1 again
(`kgmmuServicePriFaults_GV100`); we did not look for one. Programs' shaders
are written through BAR1, so with it jammed the card would run whatever lay
in that memory: that fits all four, and is not yet seen for itself.

Since: the picture is mapped through BAR1 at 7 GiB (`picture_build`), the
console draws there, the clearing is read back before compression is allowed,
and a held BAR1 fault is said and mended at boot, after the clearing and
when a program opens a channel (`bar1_mend`).

**41facb4 (2026-12-28): right.** The clearing landed, 5760 of 5760 words
looked at zero, and VKPRESS, D3DTEST and HDRPTest ran after the switch with
compression off and on; no channel lost but GPUSAFE's own. So the clearing
through offset 0 was the cause. How it did the harm is not shown: no BAR1
fault was held at boot, where the console had been drawing at offset 0 just
the same and one was expected, nor at any time after. Either the register
does not say it here, or the firmware takes such faults itself.

**At boot** (`scanout::at_boot`, after ead8aa9). `gpu booter 0` runs the
steps itself, between the desktop's thread starting and the scrub of the
card's free memory, which blacks out whatever is on the tags:

1. `take`, `core`, `window`, `same`, each watched for 50 ms and not 200,
   the log saved once before them and once after. The desktop has drawn
   nothing and the boot's text is on the panel.
2. The desktop draws its first frame in memory of ours, and the panel is
   pointed at it.
3. The kernel's channel, the scrub, BAR1's tables.
4. `settle`: the console follows, the first picture's memory is cleared, and
   compression may be offered.

A step that does not go well leaves the panel on the first picture, and the
desktop's first frame then waits for the scrub. `gpu booter 0 uefi` leaves
the display alone. Nobody is asked whether they can read the screen: a panel
gone black with a head that counts would not be noticed, and the way out is
that word in AUTORUN.TXT.

On the laptop (844e2a0, 2026-12-28): every step went well, the desktop was on
memory of ours 1394 ms after the first, `update 2` was taken after 4.8 ms, and
the console followed. Nothing black between the boot's text and the desktop.

### Pure pieces, to be written with their steps

Listed, not written yet:

- `display::hash_slot`, `hash_context`, `context_dma`: section 1.2, with its
  test vectors;
- `display::method(at, words)`, `jump()`, and the push page's arithmetic:
  room, wrap, never PUT = GET;
- the parameter blocks of 1.1 and step 2, as builders and readers with
  lengths checked;
- `Window::from_armed`, `Window::stream(surface, notifier)`, `flip_stream`;
- `Mode::from_armed`: size, totals, rate; the table in 2.3 is its test;
- the FP16 identity LUT, tested against the trace's values;
- decoding a notifier, an exception, a channel's state.

## 8. What the desktop gets

- **No copy to the glass.** `present_rect` and its 1157 us for a whole
  screen (OBSERVED.md) become ten words. While something moves over the
  whole screen that is 3.9 GB/s of traffic less at 165 Hz, read and written
  each. It needs `back_va` to be one of two surfaces, both mapped where
  `SCANOUT_VA` and `BACK_VA` are now, and the frame's streams built for each
  or their target patched.
- **Damage with two buffers.** The buffer drawn into is two frames old. So
  each frame draws the union of its own damage and the last frame's.
  `redraw::damage` gives the first; one `Rect` has to be kept for the
  second. A still desktop then costs what it does now.
- **Pacing by the notifier.** `wait_vblank_*` goes. The next frame starts
  when BEGUN says the old surface is free. MODE bit 0 of NOTIFIER_CONTROL
  makes it an interrupt (0x611c30 bit 8, on vector 154), for later.
- **Compression.** The picture is off the tags, so `cz::in_the_way` can
  become false; section 10 has what must be asked first.
- **A game's image flipped directly.** When one opaque pane covers the
  screen: OFFSET is its image. It needs the image in the card's memory,
  contiguous, 2560x1440, uncompressed, pitch or block-linear with a second
  context DMA; and the swapchain's `acquire` must wait for BEGUN of the
  *next* flip, not for the compositor's copy. A smaller image needs
  scaling, and that is core state (usage bounds): a core UPDATE.
- **A game in a window without a copy.** Head 0 has a second window, 1,
  unused. It can lie over the desktop at any place, by 0xC67B. Its bounds
  are core state too.
- **A second monitor and other modes** are section 2.3 for another head,
  with the link calls and a hotplug event. They also need the firmware's word
  that memory is fast enough (`NVC372 IS_MODE_POSSIBLE`, 0xc3720101).
  Nothing above stands in their way: the instance memory, core channel and
  notifiers are for all heads.

## 9. What it breaks in Muninn as it is

| where | today | must become |
|---|---|---|
| `commands.rs`, `SCANOUT_VA` mapped to card address 0; `sc_va` in `Rig` | every present copies to 0 | the surface on the glass, or a flip |
| `screen.rs`, `Screen.fb` = BAR1 offset 0 | the console off the desktop, `windowed(false)`, and **the panic text** are written where nobody looks | `fb` pointed at BAR1 + the front surface at every flip that stays; one atomic, so a panic needs no lock and no card |
| `commands.rs`, the `desktop` command | reads its red square at card address 0 through PRAMIN, and its boot check would fail | reads the front surface |
| `desktop_shutdown` | frees the client with the display objects under it: the firmware would put the head out with the last messages on it | the order in section 6 |
| `compression.rs`, `in_the_way` | worked out once, at boot, from `screen::where_it_is` | asked again after the takeover |
| `Firmware::control_as` | private, and holds 640 bytes of parameters | a way for `scanout.rs` to reach the internal client; more room if INIT_BRIGHTC_STATE_LOAD (4104) is ever sent |
| `regs::vblank::pulse` | one reader acknowledges the blank for all | still right while only the compositor reads it; step 8 must not run beside it |

Everything at boot that reads the framebuffer itself (the screen checks in
`main.rs`) runs before any takeover and stays true as long as the takeover
comes after it.

## 10. Not known, and what settles each

| question | settled by |
|---|---|
| Do gv100's 0x6100xx, 0x6254e8 and 0x6110xx mean the same here, and may we read them? | step 1 |
| What does the UEFI's window use: format, LUT, handles? | step 1 |
| Does new instance memory disturb the lit head? | step 3 |
| Is the core's assembly after allocation the UEFI's state or a blank one? | step 4 |
| Does allocating window 0 keep what it shows? | step 5; the one most in doubt |
| Does the hardware take a window update on a head it was not given by a modeset? | step 6 |
| When is the release semaphore written: when taken, or when replaced? | step 8 |
| Does the backlight come back after a head was off? | only if section 2.3 is needed: step 2's level, then a SET with it |
| After the picture has lain on them, are the tags at 0 usable, or must they be reset first? | after step 7, with our surface showing: VKPRESS with compression on, once as it is and once with 0x0-0x167ffff zeroed first |
| Does PRESERVE_HW keep the light on through our frees? | step 4 onward, at each poweroff: is the last text readable until the power goes |
