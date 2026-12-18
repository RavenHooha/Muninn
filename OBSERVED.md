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

## Still open

- **Whether the doorbell still takes host writes.** This card has
  refused host writes in silence twice: after its own firmware booted,
  and again after secure microcode ran on an engine. The booter is
  secure microcode and the processor resumed through it, so a doorbell
  that is accepted is an assumption and has never been tested. The
  header says the register is read-write with a readable field, so the
  next boot writes a pattern to queue one - which nothing uses - and
  reads it back.
- What `0x502` is.
- What `RPC` actually is, and whether `0x93000134` means anything.
- The four bytes in `GSP_SEND_USER_SHARED_DATA`.
- Whether `GET_GSP_STATIC_INFO` is accepted with no body.
- The forward layout of `GspStaticConfigInfo` — only its tail is read.
