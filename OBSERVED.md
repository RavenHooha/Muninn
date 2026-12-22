# What this card has actually said

A ledger of observed values from `01:00.0`, `10de:2520` — a GA106,
revision `0xa1`, 6144 MiB. Kept because the number that turns out to
matter is rarely the one that looked interesting when it was first
read, and because twice now a value printed under a confident label has
been believed for days before anyone checked where the label came from.

Three statuses, and they are the point of the file:

- **measured** — this machine produced it, repeatedly.
- **explained** — and we know what it means, from a published source.
- **unexplained** — observed and not understood. These are the ones
  worth coming back to.

## The card itself

| what | value | status |
|---|---|---|
| `PMC_BOOT_0` | `0xb76000a1` | explained — GA106, Ampere, rev 0.a1 |
| BAR0, the register window | `0xfb000000`, 16 MiB | explained |
| BAR1, the framebuffer window | `0xfc00000000`, 8192 MiB | explained |
| BAR2, the instance window | `0xfe00000000` | explained |
| memory | 6144 MiB | explained |
| expansion ROM length | `0x93000` (588 KiB) | measured — found by sweep, not by the ROM's own header, which under-reports |
| the video BIOS's MMU lock | `0x10000000`–`0x16ffff000` | explained — forces the GSP carveout into low memory rather than the top of FB, which is where NVIDIA puts it |

## Booting the firmware

| what | value | status |
|---|---|---|
| FWSEC signature fuse `0x8241e0` | `0x00000003` | explained — 2 bits set, so signature index 2 of 3 |
| `DEBUGINFO` after FWSEC and after the booter | `0xda550000` | measured — the shape it takes when secure code has run. Not the crashcat signature, which is `0xdead` in the low sixteen bits |
| WPR2 after FWSEC | `0xff00000`–`0xffe0000`, 896 KiB | explained — exactly where it was asked for |
| WPR2 after Booter Load | `0x5900000`–`0xffe0000`, 167 MiB | explained — starts at our `gspFwWprStart` |
| stage three handoff, `0x1180f8` | `0x11000000` → `0x13100000` → `0x17100000` | explained — bit 26 is the handoff; it reads set only after `CORE_RESUME` |
| `PTIMER` `0x9400`/`0x9410` | counts nanoseconds | measured — 2,000,704 ticks over a 2,000 µs wait, twice. Not in any published header; confirmed by reading before being written to |

## The conversation

| what | value | status |
|---|---|---|
| queue header the firmware writes | version 0, size `0x40000`, element `0x1000`, 63 slots, entries at `0x1000`, flags `0x1`, rx header 32 in | explained — matches ours field for field |
| poll timeout of 0 in a sequencer buffer | means 4,000,000 µs | explained — `GPU_TIMEOUT_DEFAULT` is the sentinel, and nouveau's `?: 4000000` says the same |
| `GSP_INIT_DONE` `rpc_result` | `0x59`, `NV_ERR_OPERATING_SYSTEM` | explained — the host never reads this field for an event |
| libos log buffers, first word | a count of eight-byte records | explained — 1169 → 9360 bytes, 369 → 2960 bytes, both exactly `8 + 8n`, holding across four buffers and two boots |
| `GSP_SEND_USER_SHARED_DATA` | 36 bytes, five or six of them before the greeting | **unexplained** — the four-byte payload has never been printed |
| `MAILBOX0` before the resume | `0x00000502` | **unexplained** — `0x80000000` is `LIBOS_INTERRUPT_PROCESSOR_SUSPENDED` and is the only value of that set NVIDIA publishes. Reads `0` after the resume, so it is transient |
| `SET_GUEST_SYSTEM_INFO` | no reply in 8 s; our write pointer 3, its read pointer 2 | **unexplained** — the call sits in slot 2 unconsumed, so this is not about the message's contents. Either it was never poked, or it read it and would not take it |
| `sizeof(GspStaticConfigInfo)` | — | **unexplained** — the reply's own length will state it |

## The program the firmware sends

1,546 words, 417 operations, 413 of them touching twelve registers in
the GSP falcon window. A hundred DMA transfers of `0x100` bytes from
`0x4609000` in the card's own memory — `TRANSCFG 0x114` is local
framebuffer, physical — so 25,600 bytes into instruction memory, then
`BOOTVEC 0x100`, `MAILBOX0 0xfe`, start, wait for halt, resume. The
whole buffer is in `SEQUENCE.BIN` on the stick and
`tools/sequence.py` decodes it.

The first operation waits for `MAILBOX0` bit 31 and times out every
time. That is correct: it is waiting for the processor to have
suspended, and on a cold boot there is nothing to suspend from.

## Registers we print under labels we cannot source

This is the part of the file that exists because of a mistake.

The published `dev_riscv_pri.h` for GA102 defines **four** registers in
the RISC-V window: `CPUCTL` at `0x388`, `IRQMASK` at `0x528`,
`IRQDEST` at `0x52c`, `BCR_CTRL` at `0x668`. Our dump prints
twenty-one, each with a description.

The other seventeen — `ICD_*`, `RPC`, the trace registers,
`PRIV_ERR_*`, `HUB_ERR_STAT`, `IRQDELEG` — are at addresses from
somewhere other than that header, and their descriptions were written
as though they were known. `RPC` is the one that matters: it reads
`0x001019b4` when the firmware is stuck and `0x93000134` when it is
running, so it is live and it is changing, and the dump has been
calling it "what the firmware is asking the host for" without that
being established.

A value printed under an invented label is worse than an unprinted
value, because it gets reasoned from. These are marked in `gsp.rs` now.

## Checked against a working driver, and matching

nouveau boots this firmware on this silicon. Compared field by field,
these are the same as ours and are therefore not where the problem is:

- The shared block's layout: command queue then status queue, page
  table first, `flags = 1`, `rxHdrOff = 32`, `entryOff = 0x1000`,
  `msgCount = (size - entryOff) / msgSize`.
- Which block holds which read pointer under the swap flag - the
  firmware's progress through our queue lives in *its* header, ours
  through its queue lives in *ours*. Both cross over the same way.
- The send sequence: write the element, a write barrier, set the write
  pointer, a full barrier, then write zero to the doorbell at falcon
  offset `0xc00`.
- A poll's timeout of zero meaning four seconds, and a poll that runs
  out of time not being an error.

The sequence number is tracked differently - nouveau keeps a counter of
its own rather than reusing the write pointer - but for the first three
messages the two coincide, so it cannot explain a call unread at slot
two.

## What a GSP client actually sends

nouveau sends five functions in its entire lifetime:

| function | when |
|---|---|
| `GSP_SET_SYSTEM_INFO` (72) | stuffed into the queue before the booter runs |
| `SET_REGISTRY` (73) | the same |
| `GET_GSP_STATIC_INFO` (65) | the first call after `GSP_INIT_DONE` |
| `UNLOADING_GUEST_DRIVER` | teardown |
| `CONTINUATION_RECORD` | framing for a message too big for one element |

`SET_GUEST_SYSTEM_INFO` (1) is **not among them**, and four boots went
by waiting for a reply to it. It is a vGPU call - a guest driver
announcing itself to a hypervisor. NVIDIA's `kgspInitRm` sends it
because RM shares code between the GSP-client path and the vGPU-guest
path; a driver that is only a GSP client has no reason to.

The lesson for which source to read: NVIDIA's driver does everything,
so its order of operations includes things that are only there for
configurations we are not in. nouveau is in the same position we are -
GSP client, no RM, no vGPU - so where the two disagree, nouveau is the
one describing our situation.

## What an mmiotrace of nouveau says (2026-12-18)

`trace-2026-12-18/` holds a capture of nouveau booting this same card
successfully - `RM version: 570.144`, VRAM sized, framebuffer up -
taken from a Fedora 45 live session with nouveau held back at boot and
loaded by hand under the tracer. 1,125,216 register accesses, 425,850
of them inside BAR0 at `0xfb000000`, bracketed by two markers around
the `modprobe`.

Read it with `tools/mmiotrace.py`. nouveau maps BAR0 **twice** and also
maps sub-windows that fall inside BAR0's physical range, so accesses
are selected by address rather than by mapping id; selecting by id
silently discards most of a trace.

### It settles the doorbell

nouveau writes `0x00000000` to `NV_PGSP_QUEUE_HEAD(0)` at `0x110c00`,
627 times. We write the same value to the same register. The question
of whether the doorbell write is shaped right is closed.

Two of those 627 land before the firmware is running, back to back at
131.436794 and 131.436802, and 625 after. We post two messages before
the booter runs and ring twice. That matches.

### It rules out the explanation we were chasing

The position going in was that the firmware ignores our commands
because of *a register we are not touching*. The trace says there is no
such register. Between servicing one interrupt and ringing the
doorbell, nouveau touches nothing:

```
140.186369  W 0xb81608  0x0000000f    rearm
140.189634  W 0x110c00  0x00000000    doorbell
```

To send a command with the GSP up, nouveau writes the message into
system memory and writes zero to the doorbell. That is the whole
register-level mechanism, and we do both already.

So the fault is in **what we put in memory** - framing, write-pointer
bookkeeping, or where the queue lives - and not in a missing poke. Six
explanations were eliminated by experiment and the seventh by
measurement.

### The interrupt tree at `0xb81000`, which we do not implement

A block we had never touched; the only `0xb8` in our source was an
unrelated VGA workspace constant. Identified against nouveau's
`subdev/mc/ga100.c`, and the trace agrees with every role:

| register | role | seen in the trace |
|---|---|---|
| `0xb81600` | top-level status, bit 2 gates the leaves | 5146 reads, `0x4` / `0x1` |
| `0xb81010` | leaf status, read then written back to clear | 5127 r / 5129 w, `0x04000000`, `0x04000040` |
| `0xb81014` | leaf status, second word | 5127 reads, `0x000001ef` |
| `0xb81200`-`0xb8121c` | mask set, eight leaves | written once at 131.374 |
| `0xb81400`-`0xb8141c` | mask clear, eight leaves | `0xffffffff` each, once at 131.374 |
| `0xb81608` | intr_rearm | 5147 writes of `0x0000000f` |
| `0xb81610` | intr_unarm | 5148 writes of `0x0000000f` |

The service sequence is unarm, read `0xb81600`, read the leaf, write
the leaf back to clear, rearm. Turing added this tree alongside the
original one; Ampere keeps eight leaves of 32 bits.

This is the host's **receive** path - how nouveau learns the firmware
has answered. It is needed for event-driven operation and we will want
it. It is not why the firmware ignores what we send, and it should not
be presented as the fix.

### Smaller things the trace fixes or confirms

- **PTIMER is read 124,060 times** across `0x9400` and `0x9410`, which
  is what a timeout helper reading the card clock looks like. Our own
  use of it is the same shape.
- `0xb830a0` / `0xb830a4` / `0xb830b0`: 336 accesses each from 133.157,
  the first carrying what look like addresses and the last a
  busy-or-done bit in bit 31. Unidentified.
- `0x110100` (GSP `CPUCTL`) is read 16,751 times - polling, not setup.
- **CONFIG_MMIOTRACE is enabled in Fedora's stock kernel**, contrary to
  a 2009 config commit and a 2014 mailing list thread that both say
  otherwise. See TRACE.md.
- The firmware versions differ: nouveau ran `gsp-570.144`, we run
  `535.113.01`. Register sequences compare; RPC struct layouts and
  function numbers do not.

## What the firmware says when it will not take commands (2026-12-19)

The boot that swept the sequence number answered three things.

**The sequence number is not it.** The slot was republished with 2, 3,
4, 5, 6, 7, 8 and 9 in turn, each rung and given 250 ms, and the
firmware consumed none of them - for `GET_GSP_STATIC_INFO` and again
for `SET_GUEST_SYSTEM_INFO`. The three sequence fixes in `e71c572` were
right on their own terms and were not the blocker. The queue mechanics
are sound: `it has read 2 slot(s) of the two we left it`.

**`GSP_INIT_DONE` carries an error, and we were reading it as success.**

```
GSP_INIT_DONE (0x1001), 32 bytes, result 0x59 (NV_ERR_OPERATING_SYSTEM)
```

It was dismissed in the log by a line of ours saying the result is not a
field the host reads for an event. It arrived; it arrived saying
initialisation failed. A firmware that failed to initialise and then
declines to serve RPCs is not refusing us for a reason we have to
find - it is reporting the reason and being ignored.

**`MAILBOX0` said the same thing two and a half seconds earlier.** The
CPU sequencer's first operation polls `0x110040` for bit 31 and ours
reads `0x00000502` for the full four seconds. Against nouveau, from the
mmiotrace:

| value at `0x110040` | nouveau | ours |
|---|---|---|
| `0x00000000` | 97 reads, 10 writes | never |
| `0x80000000` | 1 read - the poll succeeding | never |
| `0x7bfa7000` | 2 writes - the args address | we write `0xefd6000` |
| `0x000000fe` | 1 write | never |
| `0x00000502` | **never, in 111 accesses** | every read |

nouveau writes the args address into the mailbox, and by poll time the
firmware has zeroed it and set bit 31. We write ours, read it back
correctly, and by poll time the firmware has put `0x502` there instead.
So `0x502` is not a value this register takes in normal operation; it is
something our processor put there after reading what we gave it.

### GspSystemInfo, against nouveau's `r535_gsp_rpc_set_system_info`

nouveau sets seven fields and leaves the other 664 bytes zero. Ours set
nine. The two extra:

| offset | field | nouveau | ours, before |
|---|---|---|---|
| 48 | `consoleMemSize` | left zero | the framebuffer size, 23,040 KiB |
| 604 | `hypervisorType` | left zero | `4`, `OS_HYPERVISOR_UNKNOWN` |

The justification for the second was that the enum starts
`OS_HYPERVISOR_XEN = 0`, so a zeroed field claims Xen. That is what the
header says and it is not what the firmware needs: nouveau leaves it
zero and boots GSP-RM on this card. Reading a header tells you what a
value means, not what the far end requires. Both are now left alone.

`acpiMethodData` at 120 is the remaining difference - nouveau fills it
from the platform's `_DSM` methods, we leave it zero, which is also what
nouveau compiles to without `CONFIG_ACPI`. Left as it is, and named in
the code so it is not forgotten.

A real bug found alongside: `bus_address` packed the device number into
the low byte and left the function out, with a comment asserting the
function is not in the field despite it being called
`nvDomainBusDeviceFunc`. nouveau passes `pci_dev_id()`, which is
`(bus << 8) | ((device << 3) | function)`. Both readings give `0x100`
for `01:00.0`, which is the only device the check tested, so it never
showed. There is a check for `01:00.1` now.

## 0x502 is a lost race, and the loss was ours (2026-12-19)

`MAILBOX0` reading `0x00000502` at the sequencer's first poll is not a
state, an error code or a difference between this card and nouveau's. It
is what the firmware leaves there **after** it has already set and
withdrawn `LIBOS_INTERRUPT_PROCESSOR_SUSPENDED`. Arriving to find `0x502`
means arriving late.

StelluxOS, another from-scratch host, hit this on a GA102 and measured it
with a diagnostic build that ran no sequencer: the bit is set about
**0.4 ms** after the firmware sends `GSP_RUN_CPU_SEQUENCER` and is
replaced by `0x502` about **10 ms** later, after which it never changes.
Their fix was to run the sequence straight off the message with no log
line in between; the sequencer then ran in 6 of 6 boots where it had
failed in 3 of 4, and went on to a clean `GSP_INIT_DONE` with result 0.

Their program is described as 1546 words - 312 register writes, 101 polls
and one each of the four falcon steps. That is 417 operations in 1546
words, the same shape as the program this card sends us, which the log
records as `1546 used, 1546 arrived` and `417 operation(s)`.

### What we were doing inside that window

Between taking the message off the queue and performing operation one:

| | cost |
|---|---|
| a ~95-character serial line at 115200 | ~8 ms |
| `SEQUENCE.BIN`, 6,224 bytes, to a USB stick with FAT metadata | milliseconds at best |
| two further serial lines | more |

Against about ten. The poll could not have landed inside the window on
any boot, and had not, across every boot that reached it.

The comment that put the USB write first said it went there "so that a
sequence which hangs rather than failing still leaves it behind". That is
sound in isolation. Nothing in our model said the sequencer had a
deadline, so nothing flagged it.

### And a belief in the code that was simply false

The timeout handler carried this reasoning:

> the first operation is a wait for the processor to suspend: on a cold
> boot it has not suspended and never will, because there is nothing to
> suspend from ... on a first boot it is meant to time out.

The firmware sets that bit on a cold boot, 0.4 ms in. The poll was never
meant to time out. That paragraph is why a lost race read as normal
behaviour for nine boots, and it is why "carrying on, which is what the
working driver does" went unchallenged - nouveau's poll *succeeds*, so
nouveau never exercises the path whose existence we were citing.

### What this rules out

Four candidates died, three of them on data already in hand.

| candidate | why not |
|---|---|
| port to 570.144 | the fix predates 535.113.01; a Zephyrus G15 one generation back worked at 530.41.03 |
| GSP-RM heap too small | we give 128 MiB; the computed requirement for a 6 GB GA106M is 125, range 84-276 |
| `writePtr >= msgCount` silently emptying the queue | ours was 3, `msgCount` is 63 |
| the interrupt tree gating command consumption | not required - NVIDIA's send path is `GspMsgQueueSendCommand` then one register write, and both nouveau and nova-core complete RPCs with the tree untouched |
| `acpiMethodData` zeroed | weak - nouveau's 570 path ships `muxMethodData` entirely zero on Optimus laptops in production, and the only `bValid` check in the open tree is a feature gate whose return value is discarded |

### And a correction to this file

An earlier section here said `GSP_INIT_DONE`'s result is not a field the
host reads, citing `_kgspRpcRecvPoll`. That is true of `_kgspRpcRecvPoll`
and false of its caller: `kgspWaitForRmInitDone_IMPL` ends with
`NV_ASSERT_OK_OR_RETURN(RPC_HDR->rpc_result)`, and field logs from
NVIDIA's own driver show it firing - "Assertion failed: Generic operating
system error ... returned from ((rpc_message_header_v *)...)->rpc_result
@ kernel_gsp.c:2061". So 0x59 is read, and is fatal, in the reference
driver. The claim in this file was wrong.

It is still a *consequence* rather than the fault: GSP-RM reported init
failure because the sequence it asked for was performed against a
processor that had never suspended, and everything after - the resumed
core, the ignored command queue - follows from that.

## The firmware came up (2026-12-19)

The boot after the latency fix. Nothing else changed in it.

```
all 417 operation(s) performed, nothing timed out.
GSP_RUN_CPU_SEQUENCER (0x1002), 6256 bytes, result 0x0 (NV_OK)
GSP_INIT_DONE (0x1001), 32 bytes, result 0x0 (NV_OK)
GSP_INIT_DONE after 6 message(s) in 1047 ms
the firmware is up and ready to be used.
```

`GSP_INIT_DONE` had carried `0x59` (`NV_ERR_OPERATING_SYSTEM`) on every
boot that reached it. It now carries zero. Three RPCs sent afterwards
were each consumed on attempt one, at the sequence number we sent, and
each answered:

- `GET_GSP_STATIC_INFO` - 2168 bytes, exactly the size the published
  headers give. The card calls itself **"NVIDIA GeForce RTX 3060 Laptop
  GPU"**, short name `GA106-A`, 6144 MiB on a 192-bit bus, ram type 17,
  3072 KiB of L2, 3 graphics clusters holding 15 texture clusters, bar1
  page directory at `0x4609000` and bar2 at `0x4893000`. It had already
  made a client (`0xc2000005`), a device (`0xabcd0080`) and a subdevice
  (`0xabcd2080`).
- `0x4c`, asking the subdevice how many graphics clusters it has - the
  enabled mask is `0x00000007`, three. The card has now agreed with its
  own part number through the control interface as well as through
  `PMC_BOOT_0`, and those two paths share nothing. The same reply says
  self-hosted no, ATS no, booted by UEFI yes, and this machine did boot
  through UEFI.
- `SET_GUEST_SYSTEM_INFO`, the call that had gone unanswered for nine
  boots - `NV_OK`, and it speaks back version `0x23.0x5`, the one it was
  offered.

None of the 101 polls in the sequence took as long as a millisecond.
Previously the first one burned the full four-second timeout.

**The latency number in that boot log is wrong and says 565247 us.** The
print was moved to after the sequence, as it had to be, but it still
called `us_since(arrived)`, which at that point measures the whole
sequence - the four falcon steps in it reset and reload the processor
through the booter, which takes most of half a second. It is now stamped
before operation one and reported with `us_between`, and the sequence
duration is reported separately. A log that had just won the race
appeared to report losing it by a factor of fifty.

So the race is confirmed by the outcome, not by that figure: removing a
serial line and a USB write from between the message and operation one
is the only change, and it took the sequence from failing on its first
operation to performing all 417.

**Measured properly two boots later**, once the print was stamped where
the span ends rather than where it is printed:

```text
Operation one began 3 us after the message was read, and all of them
took 565048 us.
```

Three microseconds against a window the firmware holds for about ten
thousand. And the 565,048 is the same number the broken print was
reporting - the whole sequence, whose four falcon steps reset and reload
the processor through the booter.

### What is still not explained

The interrupt tree is still unserviced and `intr leaf 4` reads
`0x08000040` where nouveau reads `0x04000040`. Answered since: bit 27
is the firmware processor and bit 26 is the display, so those two
readings are not the same event seen differently - they are different
events, and ours is the right one. Bit 30 was latched at bring-up
(`0x40000040` before anything was written) and gone by the end of the
boot, which is still unexplained; `MC_ENGINE_IDX_PRIVRING` is 13 and
did not appear in the table. Three registers still read
`0xbadf5720` (`0x110048`, falcon `CPUCTL`, FBIF `TRANSCFG`); the
firmware is in RISC-V mode and these are the falcon core's, so this is
most likely correct behaviour rather than a fault, but it is not proven.

## The interrupt tree, read out of nouveau's trace (2026-12-19)

Thirty thousand nine hundred and thirteen accesses in
`0xb81000`-`0xb82000` across the mmiotrace, and the whole of nouveau's
behaviour is four shapes. Register names from NVIDIA's
`swref/published/ampere/ga100/dev_vm.h`, which is MIT licensed;
`NV_VIRTUAL_FUNCTION_PRIV` is based at `0xb80000` in BAR0.

| what | offset | from the header |
| --- | --- | --- |
| `LEAF(i)`, 8 of them | `0xb81000 + 4i` | status, write-one-to-clear |
| `LEAF_EN_SET(i)` | `0xb81200 + 4i` | write a one to enable |
| `LEAF_EN_CLEAR(i)` | `0xb81400 + 4i` | write a one to disable |
| `TOP` | `0xb81600` | which subtrees have anything |
| `TOP_EN_SET` | `0xb81608` | |
| `TOP_EN_CLEAR` | `0xb81610` | |
| `LEAF_TRIGGER` | `0xb81640` | raise a vector, 12 bits of it |

Eight leaves of thirty-two vectors, paired into four subtrees: subtree
*n* covers leaves *2n* and *2n+1*. Confirmed both ways in the trace -
`TOP` reading `0x4` is followed by reads of `0xb81010` and `0xb81014`
(leaves 4 and 5), and `TOP` reading `0x1` by reads of `0xb81000` and
`0xb81004`.

**Setting up**, once, at 131.374:

```text
W 0x0b81610 0x0000000f      every subtree off
W 0x0b81400 0xffffffff      leaf 0, every vector off
W 0x0b81200 0x00000000      ... and a write of zero to the set register
  ... the same pair for leaves 1 to 7 ...
W 0x0b81608 0x0000000f      every subtree on
```

**Arming one vector**, two writes:

```text
W 0x0b81010 0x08000000      clear it if it is stale
W 0x0b81210 0x08000000      enable it
```

**Servicing**, 5,127 times:

```text
W 0x0b81610 0x0000000f      mask the whole tree
R 0x0b81600 -> 0x00000004   subtree 2
R 0x0b81010 -> 0x04000040   leaf 4: bits 26 and 6
R 0x0b81014 -> 0x000001ef   leaf 5, read even though nothing in it is enabled
W 0x0b81010 0x04000000      clear bit 26 and nothing else
W 0x0b81608 0x0000000f      unmask
```

Two things in that are worth stating because getting either wrong is
silent:

- **The enables gate delivery, not latching.** Leaf 5 reads `0x1ef` for
  the whole trace and is never written - real pending bits for engines
  nouveau has not enabled. Our own first boot is the other half of the
  proof: leaf 4 held bit 27 pending while `TOP` read `0x00000000`, so a
  latched bit that is not enabled does not reach the top either.
- **Only the driver's own bits are written back.** A read-modify-write
  of `LEAF` would clear every pending bit in it, including bits
  belonging to engines nobody has enabled.

### The firmware's vector, asked for and answered

nouveau armed leaf 4 bit 27 (vector 155) at 133.128, then leaf 4 bit 26
(vector 154) at 133.974. Bit 26 fired 5,126 times; **bit 27 never fired
at all.** Our own boots latched bit 27 and not bit 26.

That was read here as "two drivers, one card, different bits, so the
assignment must be dynamic". The card was asked, through
`NV2080_CTRL_CMD_INTERNAL_INTR_GET_KERNEL_TABLE` (`0x20800a5c`), and the
answer is flatter and more useful than that:

```text
engine  49 firmware processor (gsp)   stall 155 (leaf 4 bit 27)
engine   2 display                    stall 154 (leaf 4 bit 26)
engine  58 replayable fault           stall  64 (leaf 2 bit 0)
engine  59 access counter             stall  72 (leaf 2 bit 8)
```

Twenty-five engines in all. So the two bits are two different things,
not one thing moving:

- **Bit 27 is the firmware processor**, and it is the bit *our* boots
  have been latching. What this file called an unexplained difference
  from nouveau was the firmware doing exactly what it should.
- **Bit 26 is the display.** nouveau's 5,126 serviced interrupts are a
  laptop panel refreshing.
- And therefore, across three seconds of nouveau loading with a working
  GSP-RM, **the firmware processor raised its own vector no times at
  all.** Both drivers poll the message queue; nothing in either depends
  on this vector.

The non-stalling column is `0xffffffff` - the table's "none" - for most
engines, but SEC2 and the copy engines have small numbers there: 2, 7,
8, 10. Those are vectors in leaf 0, and they are exactly the bits
nouveau arms in leaf 0 at 133.161. The table reads correctly.

The subtree map that comes with it:

```text
category 1 (esched driven engine)              subtree 3
category 2 (esched driven engine notification) subtree 0
category 5 (uvm owned)                         subtree 1
category 6 (uvm shared)                        subtree 2
```

### Why there is a software trigger in this driver

`LEAF_TRIGGER` raises a vector in hardware exactly as an engine would,
on a cold card, with no firmware running. Without it, "no interrupt
arrived" and "no interrupt was raised" are the same observation, and
that distinction is most of what an interrupt driver needs to know. The
test walks it in an order where each failure means something different:
a disabled vector latches; writing zero does not clear it and writing
the bit does; `TOP` stays silent while it is disabled and names the
subtree once it is enabled; and then the message arrives.

**The first attempt at it did not latch**, and the reason was the choice
of vector. It picked vector 95 - leaf 2 bit 31 - on the reasoning that a
leaf reading zero cannot be confused with an engine's traffic. But the
table above lists leaf 2's real vectors as bits 0 and 8, and nothing on
this part is wired to bit 31: a vector no source implements is one the
trigger has nothing to raise. The leaf was quiet for the same reason the
trigger failed, and the reasoning picked the one bit guaranteed not to
work.

With the candidates taken from the card's own table instead, the whole
path is proven:

```text
testing delivery, 15 vector(s) to try:
  vector 155 latched while disabled - leaf 4 reads 0x08000040.
    and top still reads 0x00000000 - a latched vector that is not
      enabled does not reach it.
    write-one-to-clear confirmed: a zero left it alone and the bit
      cleared it.
    a self-addressed interrupt on 0x51 arrived, so the vector, the idt
      entry and the handler are live.
    armed and triggered: top reads 0x00000004 and names subtree 2
    it arrived after 0 us - 1 event(s) on vector 155, 1 service pass(es)
    and the handler cleared it: leaf 4 reads 0x00000040, top reads
      0x00000000.
```

Seven links, each confirmed separately: the leaf latches a disabled
vector, the enables gate `TOP` and not the latch, `LEAF` is
write-one-to-clear, the IDT entry and handler are live, enabling puts
the subtree in `TOP`, the card's MSI reaches the local APIC, and the
handler clears what woke it. The accounting closes exactly - two host
interrupts on `0x51`, two service passes, one of them empty, and the
empty one is the self-addressed test.

So **an MSI from this card does reach this host**, and AMD-Vi is not
blocking it.

### What still does not arrive: the firmware's own messages

The tree works and the firmware processor's vector is armed, and across
two boots of GSP-RM answering RPCs it has fired **once** - when this
driver raised it by hand. `SET_GUEST_SYSTEM_INFO` was sent and answered
after the vector was armed and did not raise it.

The trace says why, or close to it. In 30,913 accesses nouveau touches
the GSP falcon's own interrupt registers three times:

```text
W 0x0110004 = 0x00000040   IRQSCLR, clearing SWGEN0, once
W 0x0110014 = 0xffffffff   IRQMCLR, masking every interrupt off, twice
```

and never reads `IRQSTAT`. So the working driver masks that falcon's
interrupts off and polls the message queue in memory, which is what this
driver does too, and neither one has ever had a queue message announce
itself. Our own `IRQMASK` reads `0x01000000` - bit 24, not bit 6 - so
`SWGEN0` is masked here as well.

Whether unmasking it routes a queue message into leaf 4 bit 27 is an
open question and the next experiment. It goes beyond what nouveau does,
which is a reason for care and not a reason against: a host that wants
the card running alongside everything else cannot spend a core on a
queue pointer forever.

### What it is not

Not a gate on command consumption, which the boot above settles: every
RPC was consumed and answered with the tree untouched. The host's send
path is a queue slot and one doorbell write. The tree is how the card
says "look now" instead of being asked, and it is needed to stop
polling, not to make the firmware work.

## Four questions the card answered (2026-12-19)

Asked automatically at the end of `gpu booter 0`, because a question
that needs its own boot is a question nobody asks.

### Leaf 4 bit 27 is its own latch

```text
SWGEN0 set it (0x08000040), then clearing SWGEN0 alone left 0x08000040
- IRQSTAT now 0x00000000
```

The bit outlived its cause. This matters because every conclusion about
the firmware not announcing its replies rests on "the leaf would have
latched and stayed latched". If the bit tracked `SWGEN0`'s level
instead, a signal the firmware raised and withdrew would have left no
trace and the whole negative result would be an artifact. It does not,
so the result stands.

Note this is specific to bit 27, and deliberately so: bit 24 in
nouveau's trace and bit 30 in ours both cleared with no host write, so
"leaves latch" is not a property of the register, only of this bit as
tested.

### A service pass costs two microseconds

```text
8 of 8 triggers delivered; 2 us on average from trigger to handler
finished, worst 3 us. The sequencer's window is about 10000.
```

This is the number that moved the interrupt handoff earlier in the boot.
The argument for keeping interrupts off throughout - that an interrupt
in the sequencer's window would cost the race lost nine times - was
made twice in this repository and is wrong by three orders of
magnitude. Two microseconds is 0.02% of the window.

### A retrigger on an idle engine: one empty pass in ten

```text
ten retriggers on an engine with nothing pending: 0 event(s) on vector
155, 1 empty pass(es)
```

The printed conclusion was "it invents them", which overstates what was
measured: one empty pass out of ten retriggers, not ten. The handler
keeps its gating, because the cost of being wrong in that direction is a
loop the driver builds for itself, but this is n=1 and should be
measured again rather than cited.

### Ten seconds of silence, and then the unload

The ten-second idle listen saw nothing: write pointer unmoved, no
events, empty queue. Correctly reported as the absence of a sample
rather than evidence.

The answer arrived from `UNLOADING_GUEST_DRIVER` instead, which was sent
in the same boot for the first time:

```text
unknown (47) into slot 7 as sequence 7
  UCODE_LIBOS_PRINT (0x100c), 72 bytes, result 0x0 (NV_OK)
  unknown (0x2f), 32 bytes, result 0x0 (NV_OK)
acknowledged 1 signal(s) from the firmware (SWGEN0) while reading its queue
```

Saying goodbye made the firmware say something back - an unsolicited
`UCODE_LIBOS_PRINT` alongside the reply - and it raised `SWGEN0` to
announce it. That is the fourth signal caught, and all four accompanied
unsolicited messages. The firmware had nothing to say for ten seconds
because nothing had given it a reason.

## What the emulator cannot test, and what now tests it

The whole GPU path has no coverage in the emulator suite. QEMU has no
GA106 in it, so the two GPU checks that run are arithmetic against
NVIDIA's headers and the rest print "no NVIDIA display adapter on this
machine". A verdict of "112 of 112" is honest about 112 things and
silent about every line of `nvintr.rs`.

In one day that silence allowed: two storm guards that would each have
masked the tree at the moment the card started working, a vector enabled
before it was claimed, a delivery test that cleared the display's and
the fault engines' pending interrupts, and a listening window that
exited in microseconds on the driver's own signal. All four were found
by somebody reading the code, hours apart, after a reboot.

`tools/intrcheck` builds `kernel/src/nvintr.rs` - that file - for an
ordinary computer and runs the real handler against a model of the
register block written from this document rather than from the driver.
Sixteen checks, under a second, in the pre-commit hook.

The measurement that justifies it: today's three bugs were put back one
at a time, and the harness caught the first and third. **It did not
catch the second** - fifteen of fifteen against a driver that would have
gone deaf on its first spurious interrupt, because a pass that finds
nothing of ours must still re-arm the PCI side or no further message is
ever delivered. The check for that exists only because the bug was
reintroduced deliberately to see whether the harness noticed.

## The firmware routes its own signal, and not before it is ready

Read just before `wait_for_the_firmware` - booter handed off, RISC-V
core running, `BCR_CTRL` valid:

```text
the firmware routes 0x01000000 to this host
  (IRQMASK 0x01040002 and IRQDEST 0x01000000)
  and SWGEN0 is not in it
```

Read again once GSP-RM has initialised:

```text
the firmware routes 0x01000040 to this host
  (IRQMASK 0x01049042 and IRQDEST 0x01000040)
```

On a RISC-V falcon the host-visible cause set is
`IRQSTAT & RISCV_IRQMASK & RISCV_IRQDEST`, all three owned by the
firmware, and `RISCV_IRQMASK` is read-only from the host. So **the
firmware does not route `SWGEN0` to the host until it has programmed
that routing itself**, and it does that inside the initialisation whose
progress the three boot-time signals are reporting.

Those three signals are real. The drain acknowledges exactly three
every boot and in the older logs they fall immediately before
`GSP_SEND_USER_SHARED_DATA`, the second one, and `GSP_INIT_DONE`.
`IRQSTAT` reflects a cause whether or not it is routed; routing decides
whether it reaches the tree. So the signals happen, they are visible by
polling, and they are **unroutable while they happen**.

Which kills a day's worth of reasoning about when to arm. The handoff
was moved earlier to collect those three, twice - the first time on an
argument about interrupt cost that was wrong by three orders of
magnitude, the second on the correct observation that GSP-RM raises them
and therefore they cannot precede the RISC-V core. Both were arguments
about *timing*. The obstacle is not timing; the routing is not the
host's to set, and it is not set yet.

What the tree is for, then: unsolicited messages after initialisation,
where no host call is outstanding and polling means a core spinning on a
queue pointer. Not the boot. Replies are never signalled on this
firmware - confirmed four ways now, including 627 doorbell rings in
nouveau's trace with vector 155 armed and the GSP falcon's `IRQSTAT`
read zero times in thirty-two seconds.

The two register reads that found this were nearly left out. They were
added to make arming on a remembered constant honest - and what they
established is that the thing being made honest should not happen at
all.

## The firmware does not serve memory classes (2026-12-19)

Three allocations in one boot, each answering what the others could
not:

```text
attempt 1: video memory, by the book - class 0x0040, parent 0x4d550002
  refused: 0x00000056 - NOT_SUPPORTED
attempt 2: a diagnostic object, which has no parameters at all
           - class 0x208f, parent 0x4d550003, 0 byte(s) of parameters
  **made**
attempt 3: host memory rather than the card's - class 0x003e
  refused: 0x00000056 - NOT_SUPPORTED
```

So the two possibilities are separated by evidence rather than
argument: **this driver's allocation path is correct and the firmware
does not serve memory classes.** `NV20_SUBDEVICE_DIAG` is `RS_NONE` -
zero parameter bytes, nothing in it can be the wrong shape - and its
flags in `resource_list.h` include `RS_FLAGS_ALLOC_RPC_TO_ALL`, so the
reference driver sends it to the firmware and the firmware implements
it. It was made and freed, both `NV_OK`.

Which matches the source exactly. Neither memory class carries
`RS_FLAGS_ALLOC_RPC_TO_PHYS_RM`: of 144 classes in `resource_list.h`,
28 are RPC'd to the firmware and not one is a memory class. And
`stdmemValidateParams` opens with
`NV_ASSERT_OR_RETURN(RMCFG_FEATURE_KERNEL_RM, NV_ERR_NOT_SUPPORTED)`,
a feature the GSP firmware build does not have.

The division of labour, then: **the firmware reports the map of the
framebuffer and the host owns the heap.** CPU-RM builds its FB region
table from `GspStaticConfigInfo.fbRegionInfoParams` and creates the
heap and PMA itself. The host allocates, and then *tells* the firmware
about a block with a different RPC - `ALLOC_MEMORY`, function 4,
carrying `NV01_MEMORY_LIST_FBMEM`.

### A refused allocation makes the firmware speak

Incidental and worth recording. Both refusals were accompanied by an
unsolicited `GSP_SEND_USER_SHARED_DATA` - payloads `0x00000002` and
`0x00000003`, counting up - and an acknowledged `SWGEN0`. The
successful allocation produced neither.

So that is a fifth occasion of the firmware raising its own signal, all
five accompanying unsolicited messages, and the first one that can be
produced on demand: ask for something it will not give, and it says
something about it.

## Every status name this driver printed was wrong but one

The `result_name` table had ten entries and nine named the wrong error:

| written | actually |
| --- | --- |
| `0x01` GENERIC | `BROKEN_FB` |
| `0x02` BROKEN_FB | `BUFFER_TOO_SMALL` |
| `0x09` INVALID_ARGUMENT | `DMA_MEM_NOT_UNLOCKED` |
| `0x1e` INVALID_PARAM_STRUCT | `INVALID_ADDRESS` |
| `0x29` NOT_SUPPORTED | `INVALID_FLAGS` |
| `0x36` OBJECT_NOT_FOUND | `INVALID_OBJECT_PARENT` |
| `0x55` TIMEOUT | `NOT_READY` |
| `0x65` INVALID_STATE | `TIMEOUT` |

Only `0x59 NV_ERR_OPERATING_SYSTEM` was right - which is the one that
mattered, the `GSP_INIT_DONE` result this driver spent a morning on, so
that diagnosis stands. Every other status printed in every log of this
driver has named a different error than the one that occurred.

A wrong name beside a correct number is worse than no name at all: the
number can be looked up, and the name stops the reader looking. The
table is generated from `nvstatuscodes.h` now, all 133 codes, and the
only correct way to extend it is to generate it again.

The same mistake, twice in an hour: the memory-refusal decoder written
beside it had every one of its six values wrong too, including `0x1a`
labelled "wrong parent" when `0x1a` is `INSUFFICIENT_RESOURCES`.
Guessing a constant that can be looked up is not a shortcut, it is a
fabrication with a plausible shape.

## Two semaphore families, with opposite encodings (2026-12-19)

`AMPERE_CHANNEL_GPFIFO_A` has **two** semaphore mechanisms, and their
fields mean opposite things:

| | `SEMAPHOREA..D`, 0x10-0x1c | `SEM_ADDR_LO..SEM_EXECUTE`, 0x5c-0x6c |
| --- | --- | --- |
| `OPERATION_RELEASE` | **0x02** | **0x01** |
| `RELEASE_WFI_EN` | **0** (`_DIS` is 1) | **1** (`_DIS` is 0) |

From `clc56f.h:76-101` and `:206-228`. Two agents researching different
questions each described one of them correctly, and the disagreement is
what exposed the pair. Mixing their values gives a message wrong in both
fields at once - and wrong in a way that produces no fault, because the
bits are individually legal.

Note also that `RELEASE_WFI_EN` is zero in the older family. "Enable
wait-for-idle" is written by *not* setting the bit, so a driver that ORs
in a constant named `_EN` gets the opposite of what it reads like.

## What a channel actually needs, which is less than expected

Read out of 535.113.01. Three findings that shrink the work:

**No channel group, no context share.** When the channel's parent is the
Device, RM allocates the `KEPLER_CHANNEL_GROUP_A` itself with
`RMAPI_ALLOC_FLAGS_SKIP_RPC` - "there is no point in mirroring this
allocation in the host, as the channel is already mirrored" - and
creates its own `FERMI_CONTEXT_SHARE_A`. The firmware does the same on
its side. Two objects and two parameter structures that do not have to
be built. This is the path NVIDIA's own scrubber channel uses.

**Nothing needs BAR1.** The instance block must be in framebuffer, but
the GPU reaches it *physically*, through the channel's instance pointer,
not through any mapping - so the host only needs to zero 4 KiB of it,
which BAR0's `PRAMIN` window does: `NV_PBUS_BAR0_WINDOW` at `0x1700`
takes `base = physAddr >> 16` with `TARGET = VID_MEM`, and the bytes
appear at `BAR0 + 0x700000 + (physAddr & 0xFFFF)`.

Everything else - USERD, the GPFIFO ring, the pushbuffer, the semaphore
target, the method buffer - can live in system memory. Only three of
those need GPU page-table entries (ring, pushbuffer, semaphore) and they
fit in **one 4 KiB page**, which is one PTE under five levels that
`nvmmu.rs` already encodes.

**`paramsSize` is not the caller's to choose.** `rpcRmApiAlloc_GSP`
ignores the size it is passed and uses
`rmapiGetClassAllocParamSize`, which returns the size of the structure
named for that class in `resource_list.h`. So the wire size is fixed per
class: 56 for the device, 4 for the subdevice, 48 for the address space,
**360** for the channel, 8 for the copy engine. Which independently
confirms the three this driver already sends, and explains why
`NV01_ROOT` is special-cased - the 108-versus-120 bug was in the one
class with a hardcoded exception.

### The error channel, and it is better than expected

As a GSP client the firmware clears the host's error-notifier
descriptors before using them, so the notifier is not the channel. The
events are:

- `RC_TRIGGERED` (0x1004), 20 bytes: engine type, channel id,
  `exceptType`, scope, attribution. `exceptType` 31 is an MMU fault - a
  bad ring address, pushbuffer address or missing PTE - and 32 is a
  PBDMA error, meaning a malformed GP entry or method header.
- `OS_ERROR_LOG` (0x1006): `exceptType`, runlist, channel, and
  **`char errString[0x100]`** - the firmware hands over a
  human-readable error string. Print it verbatim.
- `MMU_FAULT_QUEUED` (0x1005).

`drain_until` already walks the queue these arrive on, so the whole
error channel is reachable with no new mechanism and no interrupt
handler.

And one free bisection: USERD's `GPGet` at byte 0x88, read with an
ordinary load from system memory. If it advances from 0 to 1 the host
engine fetched the entry - which separates "the GPU never looked at the
ring" from "it looked and the methods were wrong", the single most
useful split there is, for nothing.

## Still open

- ~~Whether the doorbell still takes host writes.~~ Answered: the
  trace shows nouveau using the same register with the same value, and
  our own probe of the seven unused doorbells came back clean.
- ~~What exactly differs in the memory we hand the firmware.~~
  Nothing did. The queue was right the whole time and the
  sequencer was late.
- What `0xb830a0`/`0xb830b0` are.
- ~~Whether moving to `570.144` would be worth it.~~ Not for this: the
  fix predates `535.113.01`. Still open as a separate question.
- ~~What `0x502` is.~~ Answered: the value the firmware leaves in
  `MAILBOX0` after withdrawing `LIBOS_INTERRUPT_PROCESSOR_SUSPENDED`.
  Reading it means arriving late.
- What `RPC` actually is, and whether `0x93000134` means anything.
- The four bytes in `GSP_SEND_USER_SHARED_DATA`.
- ~~Whether `GET_GSP_STATIC_INFO` is accepted with no body.~~ Moot: it
  is accepted with the body we send, and answered.
- The forward layout of `GspStaticConfigInfo` — the name and the GPC
  count are read out of it correctly, but most of its 2168 bytes are
  still unparsed.

## The first two submissions (2026-12-19, boots at 16:55 and 17:24)

Both boots: channel made under the device, copy engine made under the
channel, bind NV_OK, schedule NV_OK, page directory handover **taken**
(externally-owned vaspace, our root). Six words submitted - a host
semaphore release - GPPut 0 to 1, doorbell 0xbb0090, token 0.

- **Boot A** (invented PDE bit 0 still present): `MMU_FAULT_QUEUED`
  arrived in the exchange after the doorbell. GPGet stayed 0. Fully
  explained by the page-table bug: directory entries with bit 0 set
  read as huge-page leaves on this part's PTE-capable mid levels.
- **Boot B** (bit fixed): *still* `MMU_FAULT_QUEUED`, still GPGet 0,
  semaphore unwritten. The fault snapshot registers read VALID=0 two
  seconds later - the firmware consumes the snapshot within its own
  interrupt latency, so a late read learns nothing. The event itself
  arrived one exchange late, folded into the unschedule.
- **Both boots**: the `AMPERE_CHANNEL_GPFIFO_A` allocation itself
  moves `gspAssertCount` by **two** in its own exchange while
  returning NV_OK and a handle that works. Our `internalFlags` is 0;
  NVIDIA's driver encodes privilege level and error-notifier types
  there.
- `GET_WORK_SUBMIT_TOKEN` (0xc36f0108) on the channel: INVALID_STATE,
  plus one firmware assert. Removed from the path.
- The lock pair 0x1fa82c/0x1fa830 read 0x10000000..0x16ffff000 before
  the firmware ran (static across 500 ms), and lo>hi ("nothing
  locked") after the session - the firmware scrubs the middle of
  memory during init and lifts the fence itself.

Open, pending the next boot's latched snapshot: the faulting VA and
fault type. Open with it: what the two channel-alloc assertions are,
and whether token 0 is the real work-submit token on this part.

## The day the GPU started working for us (2026-12-19, evening)

Four results, in order, each on its own boot:

1. **The first submission executed** (~19:10, build 0aa48c4): a host
   semaphore release - `0x600df00d` written into host memory by the
   GPU, 0 us after the doorbell, through page tables this kernel
   built. The blocker had been that the tables were never copied out
   of the builder's heap; `Builder::write_out` plus a full readback
   fixed it, and the firmware's own fault record (`GET_MMU_FAULT_INFO`:
   VA 0x2000000000, FAULT_PDE) is what named it.
2. **An engine executed our methods** (~19:30, 92476dc): the copy
   engine took `SET_OBJECT` (classEngineID 0xc7b5 from
   `GET_CLASS_ENGINEID`), three semaphore methods and a LAUNCH_DMA of
   nothing, and wrote `0xce00f00d` 22 ms after the doorbell - the
   spin-up of a real engine's first touch. Zero firmware asserts.
3. **The carveout moved to the top of memory** (~19:45, f1cc569):
   anchor from the VGA workspace rule (this card's register reads
   invalid, so the top-megabyte fallback case ran - hardware-proving
   the fallback), FRTS at 0x17fe00000, accepted "exactly where it was
   asked for". The firmware's carveout: 0x175800000..0x17fee0000.
4. **The region table healed**: 25 MiB reserved at the bottom (now
   actually covering the console), **5885 MiB usable**, 232 MiB of
   firmware at the top, zero bytes unaccounted. Both semaphore
   releases landed again in the same boot, instance block at
   0x1716d0000, 5888 MiB clear of the screen.

Steps 1-10 of the ladder are done. The clear (step 11) needs
`AMPERE_B`, GR context buffers - affordable now - and render-target
state. Then the triangle.

## The day the 3D engine signed its name (2026-12-19, night)

Two boots, one bug apart:

1. **Build 5e94fbc (~21:51): the whole graphics stack held except the
   promote.** The firmware answered `CONTEXT_BUFFERS_INFO` on its
   internal subdevice - 17 rows of sizes for this GA106 nobody outside
   NVIDIA has published (main 689 KiB, attribute 8516 KiB; our nine
   total 11,220 KiB with the 64 subcontext headers). All nine carved
   at the top of VRAM, zeroed, mapped at 0x30_0000_0000; VAS made,
   page directory taken, channel and CE made. `PROMOTE_CTX`:
   **INVALID_ARGUMENT**. The submission fell back to host + CE and
   both still wrote back.
2. **The bug**: every entry went over with `bInitialize` set, on the
   invented reasoning that "the golden pass initialises everything."
   The reference GSP client initialises **only the buffers that start
   zeroed** - MAIN, PATCH, FECS_EVENT and the two priv access maps.
   The four global circular buffers (bundle, pagepool, attribute,
   RTV) travel as a **virtual address alone**: phys, size and attr
   stay zero even in the golden pass. The `zero` flag already named
   exactly that set, so the fix was passing `*zero` as the initialise
   flag (0e66271). Struct layout had been verified byte-exact against
   the 535 header first - `bufferId` is NvU16, entry is 32 bytes -
   so the layout was never the suspect once re-checked.
3. **Build 0e66271 (~22:10): everything.** Promote **taken**.
   `AMPERE_B` (0xC797) **made** - the firmware built the golden
   context image from buffers this kernel placed: the first graphics
   object this driver has ever held. Then one 21-word submission,
   three engines in a row on the same channel: host semaphore 0 us,
   copy engine `0xce00f00d` at 22,185 us, and **the graphics engine
   `0x3d00f00d` at 46,379 us** - the 3D engine switched in our
   context, ran four report-semaphore methods and signed its name.
   Teardown clean: unschedule, free 3D object, free CE, free channel,
   all NV_OK, zero firmware asserts.

Facts the boot fixed in place: the golden-context recipe works
end-to-end as specified (client buffers + promote + zero-param
AMPERE_B alloc, no FECS methods from the host); the 3D class on this
part is 0xC797 with classEngineID 0x0000c797; GR spin-up to first
method retirement is ~46 ms from cold; the report-semaphore path is
`SET_REPORT_SEMAPHORE_A..D` with D=0x1000F000 on subchannel 0.

Step 10's engine rung is done for GR too. Next: the clear (step 11) -
render-target state plus CLEAR_SURFACE - then the triangle.

## The clear (2026-12-19, ~22:36, build b65aa27)

Step 11, first try, both legs:

1. **Offscreen**: a 256x256 pitch-linear target pre-filled with
   0xa5a5a5a5, cleared to green by a 37-word stream on subchannel 0.
   The report semaphore landed 0 us after the doorbell and **all five
   readback points - four corners and the centre - read exactly
   0xff00ff00** through the PRAMIN window. No sentinel anywhere: full
   coverage, right pitch, right clip.
2. **The screen itself**: the same methods pointed at the scanout
   (2560x1440, pitch 16384, 5760 pages mapped at 0x5000000000), a
   256-pixel red band across the top, clip-bounded. Pixel (0,0) read
   back **0xffff0000** 579 us after the doorbell - and Sean watched
   the band appear on the panel. First visible output this driver has
   ever produced, seen by machine and human at once.

What the boot pinned down: the defensive state set is sufficient on a
bare golden context (surface clip + control 0 + CT_SELECT 1 + 9-word
colour target + ZT off + AA off + render-override ALWAYS); f32 clear
values convert correctly to A8R8G8B8; WIDTH-as-byte-pitch under
LAYOUT_PITCH is right; the live GOP scanout takes ROP writes with no
display-engine interference; a second and third GP entry on the same
channel submit cleanly (ring slots 1 and 2, GPPut 2 and 3).

Teardown clean. Eleven of twelve. What remains is the triangle:
vertex buffer, ~150 state methods, and two shaders - obtained
offline via Mesa tooling or hand-assembled.

## The SMs ran hand-made bits (2026-12-20, ~01:30, build 7b8a819)

The compute dispatch, first try. AMPERE_COMPUTE_B allocated beside
the 3D object on the same golden context (classEngineID 0x0000c7c0),
then: 128 bytes of SM86 hand-assembled from NAK's encoder tables -
MOV R0/R1 building an address pair, MOV R2 the value, a 64-bit
ST.E.STRONG.SYS, EXIT, scheduling words stall-15-wait-nothing - and
a version 3.0 QMD built field by field from clc7c0qmd.h's MW()
arithmetic, launched as fourteen words on subchannel 1.

Both verdicts, in order: the QMD's release semaphore landed 0 us
after the doorbell, and the store slot read **0xcafef00d** - the
word a streaming multiprocessor was asked to write by instructions
no compiler produced. The encodings were right the first time the
silicon saw them.

Also in the same boot: every prior rung repeated (three engine
semaphores, the 5/5 offscreen clear, the scanout band with pixel
(0,0) verified), the draw's gate held ("waits for its shaders"),
and the teardown freed compute object, 3D object, copy engine,
channel and address space, all NV_OK.

Every block of the GA106 has now executed this kernel's work.
What remains for step 12 is choreography, not capability.

## The triangle (2026-12-20, ~10:40, build b9efc25)

Step 12 of 12. First boot with the shaders aboard, first try, both
legs:

1. **Offscreen**: the 220-word draw stream retired with its report
   semaphore 0 us after the doorbell, and all five probe points
   agreed - centre red where the triangle is, all four corners still
   the clear's green. Vertices this kernel wrote into its shared
   page, fetched by the vertex stream it configured, through shaders
   it carried as bytes and uploaded through the window.
2. **The panel**: the same triangle across the full 2560x1440
   scanout, centre pixel read back 0xffff0000 at 744 us - and held
   three seconds on screen, witnessed.

The shaders came from the same GA106 that morning, through NVK on a
Fedora live stick - a triangle that provably drew, its blobs parsed
out of the driver's serialized form by structural anchors and
cross-checked against its own method stream. The capture's viewport,
clip and topology words matched the stream this kernel had already
built from clc797.h two days earlier, bit for bit.

Zero FAILs in the verdict table. The ladder that began at "the
channel's first submission faults" closed in about thirty hours:
host semaphore, copy engine, carveout, golden context, graphics
engine, clear, screen, compute, triangle. Every block of the GPU
runs this kernel's work, and the last one draws.

## The dance, synced (2026-12-20, afternoon, build 1e40d9d)

The full present loop, first try on hardware, witnessed smooth:

- Head 0's vertical blank answered the three-register arm (enable
  bit 1 at 0x611d80, latching stat at 0x611c00, W1C ack at 0x611800
  - the GSP-era reference display driver's own path; no firmware
  object, console untouched).
- 600 frames in 3628 ms: **165 a second, paced by the panel's own
  blank - the panel's refresh rate, measured by this kernel for the
  first time.**
- Composing (full-screen clear + triangle into the back buffer):
  392 us a frame. Presenting (copy engine, 23 MB to the glass
  behind a semaphore fence): 1157 us. About 1.5 ms of GPU work in a
  6 ms budget - a quarter utilization with a compositor's worth of
  headroom.
- The first boot tore - bars and jagged ghosts, the clear and the
  triangle caught mid-sweep drawing straight into the scanout - and
  the fix was the same shape every stack uses: a back buffer the
  panel never scans, and a present that waits for the beam to
  leave.

Muninn now has compose, sync and tearless present at the panel's
native rate. The compositor's heartbeat exists; what remains is
giving it windows.

## The sampler's first texture (2026-12-21, build 4d109cc)

The textured quad, first boot, all four quarter points exact:
white, blue, blue, white from a 2x2 checkerboard written through
the window, described by a TIC this kernel packed by the Maxwell
pitch layout, sampled through its own nearest-and-clamped TSC,
found by a one-word handle in a buffer bound at slot 1 of group 4 -
the slot the shader's own serialized cbuf map named, with the
capture's assembly as the witness (its TEX reads c[0x1][0x0]
inline). 240 words, report semaphore at 0 us, and the vsync dance
ran unchanged right after.

Facts pinned: pitch-linear TICs sample correctly on GA106
(2D-no-mipmap, 32-byte alignment); the declared-but-unbound
root-descriptor cbuf at slot 0 is harmless, as the triangle had
already proven; the pools live happily in one page beside the image
and the handle.

Drawing, sampling, composing, syncing, presenting, computing:
the compositor's whole toolkit now exists and is boot-proven.
What follows is arrangement, not capability.

## A window over a window (2026-12-21, build 5b8a0fe)

The blended pane, first boot: a half-transparent red quad
source-over the checkerboard. Under the pane, red at half weight
over white read (255,127,127) and over blue (128,0,127) - exact
UNORM arithmetic, probes allowing two counts that the hardware did
not need - and outside the pane the checker was untouched. The
blend state rode the stream: enable, add, source-alpha against
one-minus for colour, one against one-minus for alpha; the opaque
paths now disable the unit explicitly so no draw inherits another's
blending. TIC pool carried two images; the pane found its own
through a second one-word handle.

That completes the drawing toolkit. Geometry, texture, and
transparency - everything a compositor composes with - all proven
on this hardware, all first-boot. Today began with the triangle
still unproven; it ends with the toolkit whole, vsync at the
panel's measured 165 Hz, and the specs for BAR1, page flipping,
non-stall interrupts and the road to the game banked behind it.

## The first desktop frame (2026-12-21, builds 6623858, d613f2f)

A wallpaper the kernel shaded - charcoal-indigo into warm
near-black - a slate window border, and inside the border the
machine's own console, captured as a texture and drawn as a window.
Composed in the back buffer, presented behind the beam, held five
seconds, verdicts scrolling in after.

The first boot shipped it with a lie in the glass: the window showed
red things blue. The scanout is A8R8G8B8 - bytes B,G,R,A - and its
TIC used the identity sources that suit the R,G,B,A test images, so
the sampler sat red in blue's seat. The probes passed anyway,
because they checked only the directly-drawn wallpaper and border;
the sampled content was graded by eye, and the eye objected.

Two commits answered. The console's TIC now swaps its red and blue
sources (one dword, 0x58d24908 to 0x54e24908), and the frame stamps
a red block onto the scanout before capturing it, then probes the
presented glass where the window maps that block. Second boot: the
witness came back 0xffff0000 exactly - red still red through the
sampler - and the console sat in its window in true color.

Facts pinned: an A8R8G8B8 render target or scanout must be sampled
with X and Z sources exchanged; a zero-FAIL boot only vouches for
what a probe actually reads, so every new path through the GPU gets
a witness a probe can check - eyes are the last check, not the only
one.

## A mouse, and an arrow on the glass (2026-12-21, builds eea5f81, 2bbb213)

The G502 on the desk, claimed like the keyboard's sibling: boot
protocol, idle zero, one read in flight, motion folded into
accumulators the rest of the kernel takes and resets. First boot
moved a white square through the dance - 17,009 counts of motion
read off the wire and composed onto frames at 165 Hz. Second boot
retired the square for a classic arrow: a 16 by 24 bitmap drawn in
the kernel, black outline and white fill, alpha-blended over the
spinning triangle with its tip on the hotspot, doubled to 32 by 48
by the nearest-neighbour sampler. 6,294 counts under the arrow.

Arming a second interrupt endpoint exposed what the event ring had
been doing to the first: every waiter took the next transfer event
and threw it away if it was not its own, and control and bulk
accepted the first one as theirs whoever it belonged to. A report
consumed by the wrong waiter is an endpoint that never re-arms and
goes quiet forever. The controller now stashes completions for
whoever they belong to and everything waits by endpoint - a fix the
keyboard and disk had silently needed all along.

Facts pinned: one event ring serves every endpoint, so route, never
drop; at most one completion can be outstanding per endpoint while
reads queue one at a time, so a small stash cannot overflow; a
still mouse at idle zero is silent, so polling between movements
costs nothing.

## The card can wake this kernel (2026-12-21, builds 4e4bd72, a6c62c0)

Until today every GPU wait was a spinning read. Now a release can
interrupt: a clear whose REPORT_SEMAPHORE_D carries AWAKEN, a vector
through the 0xB81000 tree, a handler that raises a flag, a wrapper
that turns it into wake(Wait::Gpu), and a thread that slept twice and
was woken 408 microseconds after the doorbell with its word already
written.

It took two boots because the vector is written down nowhere. The
firmware's interrupt table - the one authority this driver can ask -
has no graphics row at all, and boot one armed its eight non-stall
vectors to watch none of them fire. Boot two let the tree answer
instead: a pulse latches in a leaf's status whether or not anything
enabled it, so the phase diffed all eight leaves around an awakened
clear and found vector 192 - leaf 6 bit 0, the esched subtree the
table's own category map points at for runlist engines - latched and
unlisted. Armed, re-run, slept, woken. Vector 0, the notification
twin the table lists under engine 82, fired alongside it.

The copy engine's finding is the honest negative: its NON_BLOCKING
launch pulse reaches no leaf at all - gated upstream at the runlist's
own registers. Opening that gate is a known next step, not a mystery;
until then CE completions ride GR's semaphores or the spin.

Facts pinned: GR AWAKEN works end to end on GA106 under GSP-RM with
no event RPC; the channel's non-stall vector lives in the esched
subtree (192 here), not the notification column; discovery by
latch-diff works and costs one extra submission; memory stays the
authority - the interrupt is only the alarm clock, and the 1 ms
backstop absorbs whatever never arrives.

## The desktop is alive (2026-12-20, builds 39f3d70 through 6ba6b0c)

The console now runs inside a window on a composed desktop: wallpaper,
border, pointer, and the console's own pixels, sampled live out of the
host pages the kernel prints into, staged through VRAM by the copy
engine, drawn as a textured quad, presented at 165 to the panel's own
blank. The words narrating the phase appear in the window they
describe while it describes them. A red square blitted into the shadow
mid-loop read back red off the presented glass: 0x00ff0000 at the
window coordinates the arithmetic predicted.

The rung cost four boots, and three of them were spent prosecuting an
innocent mapping. Boot one's window was black and its probes read
zeros, so the architecture grew a staging surface and a copy-engine
probe. Boot two's probe faulted - the probe itself wrote its answer
into the read-only texture page, wedged the channel, and took frame
zero with it. Boot three's probe completed and read zeros through
both engines at once, which looked like two liars and was actually
agreement. Boot four, with the witnesses fixed, printed the verdict
on the first try.

The witnesses were the bug, all along, and the lesson is worth the
three boots: **on a live surface, narrating the evidence destroys
it.** The console shadow is mutated by the very print statements that
report on it - a println scrolls, compose rewrites the shadow from
the console layer, and the bytes under test move. The probe printed
between finding ink and copying it; the red square was blitted and
then narrated, erased by its own announcement within the frame. Every
read agreed with every other read at the moment it was taken; the
takes were just at different moments. The fix is discipline, not
code: capture first, fire the copy before anything prints, and let
the talking happen once the evidence is in hand.

Facts pinned: the page tables this kernel builds translate sysmem
truthfully for the sampler's whole path (CE read bit-for-bit what the
CPU captured); a one-shot blit_bgra into the shadow survives exactly
until the next println's compose; the glass can be read back through
PRAMIN mid-loop without disturbing a 165 Hz cadence; and a window
sampling a staging surface the copy engine refills every frame is
indistinguishable from a window sampling the console itself, which is
the point. What remains is to never stop: the loop still ends at
frame 1650, and the next rung is the compositor as a resident thread.

## The desktop grows windows, then terminals (2026-12-21, builds b5964cd through ac66524)

In one night the resident desktop went from a fixed rectangle to a
small windowing system: panes that move by their title strip, resize
by their corner grip, raise on click, and crop their surface texel
for pixel instead of stretching it - and then sessions, where a new
pane stops being a mirror and becomes its own terminal: a Screen
drawn over heap pages the GPU samples, a shell thread bound to it,
prints routed by the calling thread's terminal number, and keys
pumped by the compositor to whichever pane is on top. Closing a pane
detaches; reopening reattaches, text and all. The boot slimmed to
match: every glass-painting proof now rides behind `gpu booter 0
full`, and a plain boot's first GPU pixel is the wallpaper.

Two lessons worth the price of their boots:

**A crop must follow the cursor.** The first session panes were
black, and the transcript showed their shells alive and prompting
the whole time - the viewport was bottom-anchored and a fresh
canvas's two lines of text sat at the top, just out of frame. The
witness that settled it was not a probe but the transcript: output
routing and display are separate questions, and the log answers one
while the glass answers the other.

**Resizing by scaling is not resizing.** Stretching the whole
console into a smaller quad shrank the text with it; the fix was to
stop pretending a pane is a picture of a terminal and let it be a
viewport onto one. The difference between the two is the difference
between a demo and a tool.

Also pinned: a step bound is not a cycle detector (65536 successful
reads is eight minutes of apparent freeze - the tortoise and hare
cost one table read per two clusters and answer immediately); a
check table that silently drops records undercounts exactly when the
system grows (ROOM 160 to 256 took the verdict from 152 to 176 with
no code made better); and the compositor can indict a held lock from
the glass, because composing does not need the lock being held.

## PuTTY's configuration box, drawn by Muninn (2026-12-21)

A downloaded `putty.exe`, never run on Windows, started on Muninn and
put its configuration dialog on the screen: the category tree, the host
and port fields, the connection types, the saved-sessions list and its
buttons, every one of them created by PuTTY's own code through this
system's user32. The picture is `docs/putty-configuration-box-2026-12-21.png`.

What it took, in the order it was found, each by running the program
and reading what stopped it:

- The loader accepted only console-subsystem programs. GUI is subsystem 2.
- 58 kernel32 functions PuTTY imports (locale, resources, the environment
  as a block, the older memory names, times and dates as text, the
  questions a C runtime asks at startup) and 7 in advapi32 (SIDs and
  security descriptors it builds and never uses here).
- The kernel's reader of the shim's export table refused more than 256
  exports; the table holds 455. The only symptom was "no kernel32 shim".
- `LoadLibrary` and `GetProcAddress` were refusals. Now the kernel loads
  a library into a running process on request (`SYS_LIBRARY`), keeps
  each process's libraries by name with their exports, and answers
  lookups; the shim runs the library's `DllMain` once and answers
  kernel32 names from its own table. The first lookup passed the name
  without its length, so every one failed.
- `comctl32.dll` did not exist and PuTTY calls `InitCommonControls`
  unconditionally; a stub library. `ws2_32` lacked `inet_ntoa`,
  `inet_ntop`, `getnameinfo` and `WSAAsyncSelect` (the last refuses
  with WSAEOPNOTSUPP until sockets can post to a window).
- "Out of memory": the shim's heap assumed every chunk the kernel gave it
  was contiguous with the last. Libraries loaded at run time come from
  the same allocator, so the next chunk landed past a gap and the walk
  never reached it. The heap keeps a list of chunks now.
- Every control of the box is a child window PuTTY creates by hand. A
  child of a dialog is now a control of that dialog, by class name, in
  pixels, with the menu argument as its id; `SysTreeView32` is a list
  with an indent per level that answers the TVM_ messages PuTTY sends
  and notifies TVN_SELCHANGED.
- WM_TIMER was offered ahead of WM_PAINT, so PuTTY's timer window was
  answered forever and the dialog never painted. Paint first, as
  Windows orders it. And `MsgWaitForMultipleObjects` consumed the
  message it found, so PuTTY's own `PeekMessage` never saw it.

Tooling that made the loop short: `MUNINN_AUTORUN="PUTTY.EXE"` makes
the emulator's image run a program at boot; `MUNINN_PROMPT_WAIT` bounds
`tools/console.py`'s wait for a prompt that a GUI program never gives;
`mon:screendump <file>` asks QEMU's monitor for the glass as a PPM;
user32 and the shim now narrate windows, dialogs, failed lookups and
refused allocations on the program's console, which is the serial log.

Not yet: typing into the box (keys still go to a program's first
window), the Open button leading to a connection (`WSAAsyncSelect`),
PuTTY's terminal window itself, and the desktop path on hardware.

## PuTTY on the real desktop, and why it could not be used (2026-12-21)

Sean booted d49656c and ran PuTTY from the shell. The configuration box
opened as a pane and could be dragged, but nothing could be typed into
it, it could not be closed, and the terminal it was started from stopped
taking input. Three separate faults, all visible in the code once the
symptom said where to look:

- The shell ran every program on its own thread and returned when the
  program ended. A GUI program does not end, so the shell never came
  back. On the desktop a GUI-subsystem program is now started on its own
  and the prompt returns at once, as a Windows shell does it. On the bare
  console it still has the screen until it ends, since there is nowhere
  else for it to be.
- The kernel handed a program its keys from its first window that had a
  surface. PuTTY makes a hidden window before its configuration box, so
  every key typed into the box sat in the box's queue unread. Keys now
  come from whichever of the program's windows has them, with that
  window's handle; the pointer likewise names the window it is over.
- user32 addressed every key and click to the program's first window
  with a procedure - PuTTY's hidden one - and the dialog's own loop then
  correctly declined messages not addressed to it. Input now goes to the
  window the kernel names, or on the bare console to the most recently
  shown window. IsDialogMessage takes clicks and close requests as well
  as characters.

Closing: a hidden window now gives its surface back (there are two, and
PuTTY's hidden window held one forever); DestroyWindow sends WM_DESTROY
and releases the window; DefWindowProc closes on WM_CLOSE; a dialog
treats being closed as Cancel; and the shell's `close` asks the program
in the top window pane to close. There is no forcing yet - the kernel
cannot end another process.

The first test of Cancel in QEMU crashed PuTTY on its way out: its C
runtime read the process parameters through the PEB, and the PEB had
none. It has a real RTL_USER_PROCESS_PARAMETERS now, with the command
line, image path and current directory, and PuTTY exits with 0.

Not testable in QEMU, which has no compositor: everything about panes,
focus and surfaces. In QEMU, keys reach PuTTY's dialog through the
fallback path - Escape cancels it, and typing `host` put it in the Host
Name field.

## PuTTY talks SSH to GitHub (2026-12-21)

`PUTTY.EXE -ssh -l git github.com` in QEMU: PuTTY resolves the name,
connects to port 22, exchanges versions, runs the key exchange, verifies
GitHub's host key and shows the prompt with GitHub's published ED25519
fingerprint, `SHA256:+DiY3wvvV6TuJJhbpZisF/zLDA0zPMSvHdkr4UvCOqU`
(`docs/putty-github-host-key-2026-12-21.png`). Tab and Enter accept it;
PuTTY switches to the negotiated keys, asks for the user-auth service
over the encrypted channel, and GitHub answers that it takes public
keys only - which PuTTY reports exactly as it does on Windows
(`docs/putty-github-auth-2026-12-21.png`). Every byte after the
key exchange was encrypted and decrypted correctly here.

What it took:

- WSAAsyncSelect. A kernel call reports a socket's readiness without
  taking anything (SYS_SOCKREADY); the shim keeps the table of watched
  sockets, because ws2_32 fills it and user32 delivers from it and
  neither imports the other; user32's message loop posts the program's
  own message with Windows' rules - connect once, write once, read again
  only after a recv, close once. recv grew a non-blocking mode and a
  real MSG_PEEK.
- PeekMessage with PM_NOREMOVE removed the message anyway. PuTTY's main
  loop looks before it waits, so whichever message was next was lost at
  random - in two runs of three, the one saying GitHub had answered.
  The handshake stalled after one read and the cause looked like
  timing until every send and receive was narrated and the read never
  came.
- A multi-line read-only EDIT holds the host-key text, and PuTTY sizes
  it by EM_GETLINECOUNT; answering 0 made it two pixels tall. Edits and
  statics now wrap, and a control holds 512 bytes of text, not 128.
- PuTTY dispatches to its modeless host-key dialog without asking
  IsDialogMessage; DispatchMessage to a dialog's window now goes to the
  dialog manager, as a dialog's own class procedure would take it.
- Return reached Windows programs as a line feed (10); it is 13.

Not yet: PuTTY's terminal window is made with a nonsense size (its font
measurement is wrong somewhere) and has not been seen drawing a session,
since GitHub ends the conversation at authentication. A server that asks
for a password would show it.

## The new stick, and the network going quiet (2026-12-21)

Booted 7d5b001 from the new 64 GB PNY stick. Three findings:

- The boot paused about four minutes at "changing files", on the check
  that makes and removes 140 small files. The stick came formatted with
  32 KiB clusters (the old one had 4 KiB), and the FAT driver wrote a
  whole cluster for every change - a 32-byte directory record or a
  one-byte file meant 64 one-sector USB writes, on flash that is slow
  per write. Records now write only the sector they sit in, and file
  data only the sectors it fills. New directory clusters are still
  zeroed whole, because a zero record ends a directory.
- PuTTY's lookup of github.com failed ("Host does not exist") minutes
  after the boot's own network checks had resolved a name and fetched a
  page. Nothing serviced the card between programs: frames were taken
  only by a program in a network call, so the receive ring filled with
  the home network's broadcasts and nobody answered the router asking
  who had this address. A kernel thread now services the card every
  5 ms once DHCP has an address. A lookup that fails logs the card's
  registers, so the next failure on the laptop says whether the card
  stopped or the network did.
- The mouse lagged while PuTTY looked the name up. Every wait in the
  network stack spun its core: a lookup for up to five seconds, a
  connect for up to ten. They sleep for a millisecond at a time now,
  once the scheduler runs.

## PuTTY's terminal draws (2026-12-21)

PuTTY opened a black terminal window that never showed anything. Two
causes, both in user32, both general:

- GetDesktopWindow returned null. PuTTY, with no monitor functions to
  ask, sizes its window by the desktop's client rectangle; the call
  failed, the rectangle was whatever was on its stack, and the window
  was asked for at -1266960 by -2048. The desktop is now handle
  0x10010, as on Windows, with the screen's rectangle.
- DefWindowProc did nothing with WM_PAINT. On Windows the default
  paint validates the window. PuTTY's hidden timer window passes its
  WM_PAINT straight to the default, so it stayed dirty, was offered
  WM_PAINT forever ahead of every timer, and the terminal - which PuTTY
  redraws from a timer - never redrew.

With both fixed, `PUTTY.EXE -telnet telehack.com` in QEMU shows
telehack's greeting, the date, the user count and its command menu in
PuTTY's own terminal (`docs/putty-telnet-telehack-2026-12-21.png`).
gdi32 logs the first forty non-blank text calls a program makes, which
is what showed that the terminal was not being drawn at all rather than
drawn somewhere wrong.

Boot on the laptop with quick boot and 64 KiB reads: prompt at 20.6 s
after power-on, desktop at 47.5 s (from 120). The GPU booter step is
26 s of that.

Panes have a close box now: a red square at the right end of the title
bar. On a program's window it asks the program to close, as `close`
does; on a terminal pane it folds the pane, unless it is the last.

## The card after boot: questions, memory, channels (2026-12-21)

Three rungs toward programs using the card, each proved on the laptop
the first time it booted:

- `gpu ask` borrows the firmware conversation the desktop parks for
  poweroff and asks the cluster mask again mid-session: mask 0x7 in
  8 ms, and poweroff picked up at the next sequence afterwards. The
  conversation is a resource, not a boot phase.
- `gpu memory`: what the boot's carve leaves (5724 MiB,
  0x1900000..0x1675f8000) is a first-fit heap that frees. A megabyte
  taken, both ends written and read through PRAMIN, given back, taken
  again at the same address. PRAMIN got a lock: its window is one
  register, and it has callers after boot now.
- `gpu channel`: a second channel built while the desktop's runs - its
  own FERMI_VASPACE_A with our page tables handed over, an instance
  block from the heap, channel id 1 on runlist 0 with a copy engine,
  bound and scheduled. The host semaphore (0x5ec0f00d) landed 5 us
  after the doorbell with token 0x00000001; then unscheduled, freed in
  reverse, NV_OK at every step, and the memory given back in 457 ms
  all told. Run twice: the second got the same instance block
  (0x1900000) and the same handles, so the teardown is complete. The
  desktop drew 409 frames through all of it.

The doorbell and runlist are the card's, not the channel's: two
channels share both, and the token's low bits say which one rang.
The kernel also frees device memory now (`dma::free`); until a channel
could come and go, nothing ever did.

## A program uses the card - and the in-band invalidate that did not (2026-12-21)

GPUTEST.EXE, through system call 54: its own channel (slot 0, id 1),
4 KiB at program 0x80040000000 / card 0x1040000000, a six-word release
in that page - and the card wrote 0x9e700001 where the program read it
back. The first program on this system to use the graphics card.

Step 2 did not: a second page mapped while the channel was live, used
at once, and the channel took an MMU fault (RC_TRIGGERED, channel 1,
exception 31). The invalidate was MEM_OP_A..D on the channel itself
ahead of the submission (PDB_ONE, our root, sysmem-coherent aperture,
ACK_GLOBALLY, SYSMEMBAR, MMU_TLB_INVALIDATE) - and every first
submission ran fine behind it (`gpu channel` twice, step 1), which
proves only that it does not break anything when nothing is cached.
The two pages' PTEs are neighbours in one leaf table, so the walk for
the first one is the likeliest source of what went stale. The fault
snapshot had already been consumed by the firmware, so the address was
not recorded; the channel's own record (GET_MMU_FAULT_INFO) is now read
on every fence timeout.

Replaced by the firmware's NV0080_CTRL_CMD_DMA_INVALIDATE_TLB on the
channel's address space after every table change, before `memory` or
`free` returns - "intended to be used for RM clients that manage their
own TLB consistency when updating page tables on their own", which is
this exactly. Why the in-band one did nothing useful is open: a wrong
PDB match, or a stale line the TLB invalidate does not reach (an L2
copy of the table in system memory) are the two candidates.

The teardown after a faulted channel also kept its memory forever: it
required the fence, which a dead channel never writes. It now frees
once the firmware has freed the channel, and names a refusing step.

## Correction: the four invalidates were never tests (2026-12-22)

The entry above says the firmware's INVALIDATE_TLB replaced the in-band
one and "knows this chip". It does nothing here. In NVIDIA's open RM,
`deviceCtrlCmdDmaInvalidateTLB` calls `gvaspaceInvalidateTlb`, which
invalidates only when its own page-table walker has a root
(gpu_vaspace.c ~1897) - and an externally-owned space, whose tables are
ours, never gives it one; it returns NV_OK having touched nothing. It
also never reads its flags, so "this space" and "global" were one call.

The in-band invalidates (PDB_ONE, PDB_ALL, L2_SYSMEM_INVALIDATE first)
were real, and ran too late: every GPFIFO entry here is SYNC_PROCEED,
which lets the host fetch an entry before the one ahead of it has
finished, and the fault was the fetch of the program's pushbuffer at
0x1040001000 - the new page itself. So all four boots tested the same
thing and got the same answer: FAULT_PTE at the new page, from the
neighbour's empty entry the card cached when it walked to the first
page (NVIDIA's UVM: "the GPU TLBs may cache invalid entries").

A second agent's read found this; mine had moved on to CPU cache
aliasing, which would have failed at random rather than at entry 1
every time. Now: the invalidate is a submission of its own, its fence
waited for before `memory` or `free` returns. `free` had been handing
frames back behind the no-op - a page the card could still write.

## A program uses the card, all of it (2026-12-22)

With the invalidate as its own waited submission, GPUTEST.EXE passed
every step on the laptop: one buffer (fence 2 - the mapping's
invalidate was fence 1), the old buffer after a new one was mapped
(fence 4), the new one (5), a third use after a free (7), a foreign
and a freed pushbuffer both refused, the channel closed, exit 0. Both
invalidate targets - this channel's page directory and all of them -
made the new page visible; the narrow one stays the default. Every
`memory` and `free` now costs one round trip through the card, which
is microseconds.

## A program draws with the card (2026-12-22)

GPUTRI.EXE, on the laptop, first boot of the reference promote: a
channel of its own with the 3D engine (SET_OBJECT 0xc797), the boot's
clear (pixel 0 read 0xff00ff00) and the boot's 222-word triangle
(centre 0xffff0000, all four corners still green), drawn into a 256x256
target in the program's own system memory from shaders in the same,
read back by the program and shown in a window. Sean watched it. Two
firsts for the card here: the colour unit writing system memory, and
the shader units fetching code from it - both simply worked.

The promote that made it possible: MAIN and PATCH per channel, the six
engine-wide buffers shared from the boot channel by address,
UNRESTRICTED left out - one 8-entry call, taken. All nine of a
channel's own, initialised, is INVALID_ARGUMENT once a graphics channel
exists. About 1 MB of card memory per program channel.

## The card draws a window directly (2026-12-22)

GPUSPIN.EXE on the laptop: its window's surface (640x480 at pitch
16384, 5760 pages of the full-screen surface) mapped into its channel
at 0x40_0000_0000, and every frame the card cleared it and drew a
turning triangle there - no processor copy anywhere but the
compositor's own staging. 2233 frames in 15004 ms: 148 a second
against the panel's 165. Each frame is a strict round trip (submit,
fence, present, wait for the compositor's copy of it), so a frame that
misses a vblank waits for the next; drawing frame N+1 into a second
surface while N is copied - a swapchain of two - is what takes it to
the panel's rate. Sean watched it turn.

The compositor now copies a window's surface only when its damage
count moved past what it last staged; before, every shown surface was
copied whole every frame.

## The compositor at the panel's rate (2026-12-22)

With copies only of what changed, and of a window only its own
rectangle (c0aa7df), the desktop composed 807 and 826 frames in the
five-second windows GPUSPIN ran through - 161 to 165 a second, the
panel's 165 - composing in 1.8 ms on average, 4.2 ms waiting for vblank
and presenting, about 1.2 MB a frame copied (the 640x480 window) where
it had been the whole 23.6 MB console and surface every frame. GPUSPIN
presented 150 a second (from 148): the compositor no longer limits it;
the strict round trip does - a frame cannot be drawn until the last one
has been copied, so a vblank in ten comes and goes with nothing new.
Two images, the next drawn while the last is copied, is the fix.

Idle, the desktop now copies nothing ("0 MB copied" across whole
five-second windows of cursor and clock frames).

## The 150 was the clock (2026-12-22)

GPUSPIN reported 150 frames a second three boots running - single
image, two images, and again - while the compositor composed 165. The
kernel's own count of presents, added to settle it, said 825 in five
seconds under FIFO: 165 a second, two gaps over a vblank and a half in
the whole run. Mailbox: 23,585 in five seconds (4,717 a second) where
the program said 4,262. Both off by the same 1.10: the program's clock.
kernel32's GetTickCount divided the time-stamp counter by an assumed
3 GHz ("near enough on everything this runs on"); the laptop's counter
runs about ten percent faster. QueryPerformanceFrequency and
GetSystemTimeAsFileTime carried the same guess. System call 55 now
gives programs the rate the kernel calibrated, and all three use it.

So the program was presenting at the panel's rate already, and the
swapchain built to fix the 150 fixed nothing that was broken in this
test. It stays: FIFO presents averaged 5.7 ms of waiting, which a
one-image program can only spend idle, and two images give a real
renderer the whole frame. Mailbox shows the program and card can turn
about 4,700 of these frames a second.

With the calibrated clock (02a927e) the program and the kernel agree:
FIFO 162 a second by GPUSPIN's own count (the kernel's 803 presents in
5004 ms), mailbox 4,718 a second (23,404 in 5000 ms). One FIFO run had
19 gaps over 9.1 ms, the longest 24.6 ms, where the runs either side
had 2 - a hiccup to watch, not yet a pattern.

## A Vulkan program, through Muninn's Vulkan driver (2026-12-22)

VKTRI.EXE - a program that speaks only Vulkan, loading VULKAN-1.DLL -
ran on the laptop the first time it booted: instance, "NVIDIA GA106
(Muninn)", Win32 surface, device (a channel with the 3D engine,
SET_OBJECT 0xc797), a FIFO swapchain of two 640x480 images, a pipeline
from the triangle's own SPIR-V (the driver's cache paired it with the
machine code captured from NVK), a vertex buffer, and a turning
triangle recorded, submitted and presented every frame: 1653 frames in
10004 ms, 165 a second, exit 0. The kernel counted 826 presents in
5003 ms and the compositor composed 826 frames in the same window -
every frame presented reached the glass. No compiler: the next large
piece is the one that turns SPIR-V into SM86.

## Shaders by Muninn's own compiler (2026-12-22)

Build 86b2743, VKTRI through VULKAN-1.DLL with both shaders compiled at
`vkCreateShaderModule` by `userland/shader` (SPIR-V to SM86), no
fallback to the NVK captures:

```text
  vulkan: compiled a Vertex shader: 4 instructions, 24 registers
  vulkan: compiled a Fragment shader: 5 instructions, 24 registers
  1652 frames in 10002 ms - 165 a second, through Vulkan
  VKTRI.EXE exited with 0
```

The vertex shader is NAK's code word for word (the oracle test says
so); the fragment shader is our own choice of instructions (four MOVs
of immediates into r0..r3 and EXIT, where NAK used UMOV), and the card
ran it. Headers for all four captured shaders equal NAK's.

## Textures through Vulkan (2026-12-22)

Build e03d8e3, VKQUAD through VULKAN-1.DLL: an R8G8B8A8 image filled by
the copy engine from a staging buffer on the program's own channel (its
first copy-engine use outside the kernel's channels), two samplers, two
descriptor sets, both shaders compiled by `userland/shader` - the pixel
shader's TEX reading its handle from set 0 at constant buffer 1:

```text
  the upload: 256 of 256 texels where they belong, row pitch 256
  vulkan: compiled a Vertex shader: 9 instructions, 24 registers
  vulkan: compiled a Fragment shader: 12 instructions, 24 registers
  1652 frames in 10004 ms - 165 a second, textured
  VKQUAD.EXE exited with 0
```

Sean watched it and said everything worked. VKTRI in the same boot:
1653 frames in 10001 ms, exit 0.

## Uniform buffers through Vulkan (2026-12-22)

Build 3c2ff32 put VKSPIN's shaders on the card with 128-bit LDCs, and
the SMs refused them - "Graphics SM Warp Exception: Illegal Instruction
Encoding" on two GPCs, the frame's fence never arrived (MISTAKES.md).
Build 64fc64c loads at most 64 bits:

```text
  the upload: 256 of 256 texels where they belong, row pitch 256
  vulkan: compiled a Vertex shader: 23 instructions, 24 registers
  vulkan: compiled a Fragment shader: 14 instructions, 24 registers
  1652 frames in 10002 ms - 165 a second, from uniform buffers
  VKSPIN.EXE exited with 0
```

First runs on the card of LDC, FFMA, FADD, constant buffer slot 5,
dynamic offsets (0 and 256 into one buffer, one set, two draws) and
the per-submit cache invalidation. Sean saw the squares turn.

## DXVK's shaders through Muninn's driver (2026-12-22)

Builds 2c796c8 and e94ad4e: VKHEAP draws with the SPIR-V DXVK 3.2.1 made
of tools/dxvkdump/plain.hlsl, bound the way DXVK binds a draw - a
sampler heap (set 0) indexed by a 16-bit push constant, constant
buffers (set 1, one with a dynamic offset), the image alone (set 2).
First runs on the card of bindless TEX (0x361), LDC.U16, LDC at a
register offset, IMAD, push constants written in-stream with
LOAD_CONSTANT_BUFFER, and constant buffer slot 0.

```text
  vulkan: compiled a Vertex shader: 42 instructions, 24 registers
  vulkan: compiled a Fragment shader: 21 instructions, 24 registers
  sampler 0 at the corner: rgb 0 0 0; sampler 1: 207 207 0
  the sampler heap: draw 0 took the bordered sampler, draw 1 the repeating one
  1653 frames in 10006 ms - 165 a second, DXVK's shaders
  VKHEAP.EXE exited with 0
```

The readback is the proof that each draw's push constant picked its own
sampler: black from sampler 0's border, yellow from sampler 1's repeat
(207 is linear filtering between a full and a half-bright texel). Also
the first render into an image of the program's own, read back by the
processor. Sean watched it and said it looked like it worked.

## Control flow on the card: DXVK's lit shader (2026-12-22)

Build 991190c, VKLIT: the SPIR-V DXVK 3.2.1 made of
tools/dxvkdump/lit.hlsl - two inlined calls, an alpha test, a fog loop
with four phis, pow as exp2/log2 - compiled by userland/shader and run
with DXVK's binding layout. First runs on the card of BRA (forward,
conditional and the back edge), BMOV.CLEAR/BSSY/BSYNC, a predicated
KILL, FSETP and ISETP, guard predicates, and block-boundary scheduling.

```text
  vulkan: compiled a Vertex shader: 60 instructions, 24 registers
  vulkan: compiled a Fragment shader: 86 instructions, 24 registers
  a red texel lit and fogged: rgb 255 107 112; the cut quadrant: 127 127 127
  the shader: lit, fogged by its loop, gamma by exp2/log2, the alpha test killing - as computed by hand
  1652 frames in 10004 ms - 165 a second, DXVK's lit shaders
  VKLIT.EXE exited with 0
```

255 107 112 is exactly the hand computation: red 1.2 lit, three steps of
x*0.9 + fog*0.1 toward (0.5, 0.55, 0.6), then ^(1/2.2). The cut
quadrant kept the clear colour: the alpha test killed it. The loop ran,
reconverged and exited every pixel. Sean watched it and said it worked.
