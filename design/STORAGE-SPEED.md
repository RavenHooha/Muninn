# Making Mimir and the storage stack fast (design addendum, 2026-12-22)

An addendum to STORAGE-OWN.md (Mimir), VFS.md (page cache, readahead,
async I/O) and LEASES-EVERYWHERE.md §4 (queues, WRR, admission control).
It does not repeat them. It answers one question: **what makes storage on
this laptop as fast as the hardware allows, and which of those things have
to be decided in Mimir's on-disk format before the format freezes.**

Research and design only. Nothing here was built or run. Numbers carry
their source; anything not measured on this laptop or not confirmed in a
primary source is marked **verify**. The `bench.rs`/`check.rs` rule holds:
no number below counts as a Muninn result until Muninn measures it.

Sean's priorities, in his words: speed, ease of use, security,
compatibility — "fast and adaptable".

---

## 0. What we actually know about this disk

| Fact | Value | Source |
|---|---|---|
| Model | Micron 2450 512 GB, `MTFDKBA512TFK` (M.2 2280), fw V5MA010 | Muninn boot log |
| Controller | Phison PS5019-E19 family (E19T is the DRAM-less variant) | Notebookcheck listing — **verify** (Micron does not say) |
| NAND | Micron 176-layer | Notebookcheck; StorageReview calls the 2450 QLC — the two disagree, **verify** |
| DRAM | none; HMB-designed ("SSD uses system memory for SSD internal operations") | Micron product brief |
| Rated | 3,500 MB/s seq read, 3,000 MB/s seq write, 380K random-read IOPS, 500K random-write IOPS (2280; FOB, 128 KiB seq / 4 KiB random); 300 TBW | Micron product brief |
| Power | PS4 sleep < 3 mW, PS3 < 30 mW, active idle < 400 mW | Micron product brief |
| Measured on Windows | 4K QD1 read **69 MB/s** (≈17K IOPS, 76 µs access); 4K-64 read **1,164 MB/s**; seq read 2,743 MB/s (AS SSD) | Notebookcheck, same model number |
| CAP | `0x1000304003ffff`: MQES 65,536, **WRR supported**, NVM command set only, MPS 4–8 KiB, **no CMB, no PMR** | Muninn boot log, decoded below |
| VS | `0x10400` = NVMe 1.4 | boot log |
| MDTS | **256 KiB** per command | boot log: "256 KiB per command" (driver cap is 2 MiB, so MDTS set it) |
| VWC | volatile write cache present | boot log: "flush: true (the drive has a volatile write cache)" |
| MSI-X | 9 entries | boot log |
| Muninn read | "8 MiB in 2 ms (4000 MiB/s), 256 KiB per command, up to 32 queued" | `runs/20261222-163709-hardware.log` |

**The 4,000 MiB/s figure is not a real measurement yet.** It is above the
drive's 3,500 MB/s rating. `the_disk_reads_in_large_commands` (main.rs)
times with `time::ms_since(...).max(1)`, so 2 ms means anywhere from 1.0
to 2.99 ms: 2.7 to 8 GB/s. It also reads LBA 0–8 MiB. That range is the
GPT, the 1 MiB alignment gap and the start of the first partition, and
much of it was probably never written. Deallocated LBAs are answered from
the mapping table without touching NAND. The fix is cheap: time with TSC
cycles (3.294 GHz is known) and read ≥ 256 MiB from inside a partition
that holds real data. See §9, B1.

**CAP decode, the parts this document uses.** Upper dword `0x00100030`:
bit 37 (CSS bit 0, NVM) is set. Bit 43 (CSS bit 6, "I/O command sets") is
clear, so the controller cannot be put into the multi-command-set mode
that **Zoned Namespaces** need. Together with NVMe 1.4, that settles ZNS:
**not on this drive** (verified from CAP). Bits 57:56 (CMBS, PMRS) are
clear: no controller memory buffer and no persistent memory region.

**What the boot log does not tell us yet**, and every later section needs:
HMPRE/HMMIN/HMMINDS/HMMAXD (HMB sizes), ONCS (DSM, Write Zeroes), NPSS and
the power-state table (ENLAT/EXLAT), APSTA, DLFEAT, NOIOB/NPWG/NOWS
(preferred write granularity), FNA, OACS, SGLS. **Step 0 of everything
below:** log these from the Identify data `identify()` already fetches.
That is about 60 lines, writes nothing, and turns a dozen **verify**s in
this document into facts.

---

## 1. NVMe features

### 1.1 Host Memory Buffer — the biggest single win on this disk

**What it is.** A DRAM-less drive keeps its logical-to-physical (L2P)
mapping table on NAND and caches part of it in on-controller SRAM. HMB
lets the host lend it ordinary RAM to cache more of that table. A study of
DRAM-less drives found they "mainly exploit the host memory buffer as an
address mapping table cache rather than a read cache or write buffer"
(Kim & Kim, PLoS ONE 2020). That is why the win shows up in **random
reads**: each read needs a mapping entry, and without a cached one the
drive does an extra NAND read first.

**How much.** Tom's Hardware's SM2263XT preview: **280K random-read IOPS
with HMB, 140K without** (2×). AnandTech's Samsung 980 review describes
its HMB-off runs as showing "how important [HMB] is to enabling random IO
performance". No 2450-specific HMB-on/off number was found (**verify** on
this laptop, §9 B2). Muninn gives the drive **no HMB today**, so every
Muninn random read is the HMB-off case. Windows gives it one, so
Notebookcheck's 69 MB/s QD1 figure is the HMB-on case.

**Why the size is a geometry question.** An L2P table with 4-byte entries
per 4 KiB page is about 1/1000 of capacity: ~512 MiB for this drive. An
HMB of *S* MiB therefore covers roughly *S* GiB of LBA span (estimate,
assuming 4-byte entries and a 4 KiB mapping unit; the E19T's real layout
is **verify**). An 11 GB game installed contiguously fits a ~16 MiB HMB
entirely. That is one more reason Mimir's delayed allocation and
group-local placement matter: **a compact footprint is what makes a small
HMB enough.**

**How the host provides it** (NVMe 1.4 §5.21.1.13; offsets **verify**
against the spec PDF before coding):

1. Identify Controller: HMPRE (bytes 275:272) preferred size and HMMIN
   (279:276) minimum, both in 4 KiB units. HMMINDS (335:332) is the
   minimum descriptor size and HMMAXD (337:336) the most descriptors.
2. Allocate up to HMPRE as physically contiguous chunks, each ≥ HMMINDS
   and a multiple of the page size, no more than HMMAXD of them. Muninn's
   frame allocator already reserves 2 MiB huge pages (boot log: "160 huge
   pages reserved"), so 2 MiB chunks are the natural unit. Linux's
   allocator tries large chunks first and halves the size on failure.
   A 2022 linux-nvme report shows that loop leaving a drive that wanted
   200 MiB with 32 MiB, because of its 128 MiB `max_host_mem_size_mb`
   default.
3. Build the descriptor list in one page. Each entry is 16 bytes: BADD
   (u64, page-aligned address), BSIZE (u32, in pages), 4 reserved.
4. Set Features FID `0x0D`: CDW11 bit 0 EHM = 1 (enable) and bit 1 MR
   (memory return: 1 only when re-enabling the *same* buffer after a
   controller reset, which says its contents survived). CDW12 HSIZE in
   pages; CDW13/14 the list address; CDW15 the entry count.
5. Before shutdown or controller reset, Set Features `0x0D` with EHM = 0.
   Only then may the memory be freed.

**How much to give.** Give `min(HMPRE, 64 MiB)` and log both numbers.
The 64 MiB cap is a deliberate choice, not a hardware limit. Windows
StorNVMe's default allocation is reported as 64 MiB (community sources;
Microsoft does not document `HMBAllocationPolicy`, **verify**). Consumer
firmware is tested against Windows. Windows 11 24H2 gave WD SN770/SN580
drives the 200 MB they asked for, and those drives then blue-screened
until users capped the allocation (Tom's Hardware, Neowin). A drive
behaving the way Windows trained it to is the safe target.

**Risks.**

- *The drive DMAs into our RAM for as long as HMB is enabled.* The host
  must never touch, move or free those frames. A frame-allocator bug that
  hands an HMB frame to a process would let the drive silently overwrite
  process memory and leak FTL state into it. Mark the frames permanently
  reserved, and under the IOMMU (IDEAS-ISOLATION.md) map them into the
  NVMe domain only.
- *Panic and hang paths.* A panic that warm-restarts without disabling
  HMB leaves a drive writing into memory the next boot may reuse. Muninn
  always cold-boots through firmware, which resets PCIe, so this is safe
  today. Any future kexec or soft reboot must do `EHM = 0` plus CC.SHN
  first.
- *Firmware bugs.* See the WD case above. Keep a boot option
  `nvme.hmb=0`. The bench (§9 B2) runs both ways.
- *Security.* HMB holds mapping tables, not user data, but a hostile
  drive is a DMA master anyway. HMB does not widen the threat beyond the
  IOMMU's scope.

**Cost:** about 150 lines (Identify fields, allocation, descriptor list,
enable/disable on shutdown, log line). **No format impact.**

### 1.2 Flush vs FUA

- **Flush** (opcode 0x00) makes the whole volatile cache durable
  (`nsid = 0xFFFFFFFF` means every namespace). **FUA** (Write CDW12
  bit 30) makes one write durable before it completes. The driver has
  both since commit 05e6c4c.
- **Cost on consumer drives: unknown for the 2450, and widely variable.**
  Percona measured ~3.5 ms per fsync (≈300/s) on a 2018 consumer NVMe
  drive and notes that some consumer drives acknowledge a flush early.
  TechPowerUp calls consumer fsync performance "very low and varies
  widely". No DRAM-less-specific figure was found. Plausible but
  **unverified**: on an HMB drive, a flush also has to persist the
  mapping updates that live in HMB, which may make flush relatively
  expensive on exactly this class of drive.
- **Mimir's commit** (STORAGE-OWN §Crash consistency) is: data and nodes,
  then Flush, then the commit record with FUA. That is two durability
  points per txg. Measure (§9 B3): Flush with nothing dirty; Flush after
  1 / 16 / 256 MiB of writes; a 4 KiB FUA write; a 4 KiB write followed
  by Flush. If **FUA ≪ write+Flush**, the commit record should use FUA,
  and the intent log (§2.4) should be built on FUA writes.
- **Do not drop the first flush to save time.** ext4's
  `journal_async_commit` tried to make checksums replace ordering, and
  it has a poor record. A commit record whose root verifies says nothing
  about whether every *deeper* new node reached the media. The intent log
  (§2.4) is the correct way to make fsync cheap.

### 1.3 Deallocate (TRIM) and Write Zeroes

- **DSM** (opcode 0x09, CDW11 bit 2 AD = deallocate). Up to 256 ranges per
  command, 16 bytes each (attributes, length in LBAs, start LBA).
  **Write Zeroes** (0x08, CDW12 bit 25 DEAC = deallocate too). Support is
  in ONCS bits 2 and 3; whether deallocated LBAs read back as zeros is
  DLFEAT bits 2:0 in Identify Namespace. Both are **verify** (step 0). A
  Phison client controller almost certainly has DSM.
- **Why it matters for speed, not only for wear.** Client TLC/QLC drives
  use a *dynamic* SLC cache sized from free space. A drive that is never
  told what is free believes it is full. Its SLC cache shrinks and
  sustained writes drop to native TLC/QLC speed (the general
  dynamic-SLC mechanism; the 2450's exact policy is **verify**).
  Discarding freed space keeps game-install copy speed up.
- **The Mimir-specific rule (a correctness rule, not a tuning knob):** a
  block freed in txg *T* must not be **discarded** before *T + 4*, for the
  same reason it is not reused before then. The four rewind roots still
  point at it. Discarding it early turns "mount --rewind" into
  reading zeros. Implementation: the in-memory free map keeps a
  "freed-at txg" per range. A batch discards ranges older than
  *committed − 4*, merged and at least 1 MiB each, **at the low I/O
  class** (LEASES §4), after a commit. That is batched online discard
  (the Linux `discard=async` shape), not a scheduled fstrim, which
  respects "no background anything": it only runs because a commit
  happened.
- **Write Zeroes** is for `SetFileValidData`/fallocate-style zeroing
  that must really be zeros on disk. Mimir needs it rarely, because holes
  and unwritten extents (§2.2) read as zeros without I/O.
- **Cost:** about 200 lines (DSM command, batching, rewind rule, ONCS
  checks). No format impact beyond the rule.

### 1.4 Namespaces and ZNS

- **ZNS: no.** CAP proves the drive has no I/O-command-set mode (§0), and
  it is a client drive. Mimir should not take on zoned-allocation
  complexity for hardware it will never run on.
- **Namespace management** (OACS bit 3) would let Muninn carve its own
  namespace instead of a GPT partition. Client drives usually have one
  namespace and no management (**verify** OACS). It also gains nothing
  over a GPT partition on a drive shared with Windows. Skip.

### 1.5 APST and power states vs latency

- APST (Set Features FID `0x0C`) is a 32-entry table. For each state it
  holds an idle time (ITPT, ms) and a target state (ITPS). The controller
  then drops power states on its own. The real cost of a deep state is its
  **exit latency** (EXLAT, in µs, in the power-state descriptor at
  Identify byte 2048 + 32·n). That cost is paid by the first I/O after
  idle: in a game, the first read after a quiet spell, which is a
  hitch.
- Linux caps the states it will use at `default_ps_max_latency_us` =
  **100,000 µs** (raised from 25 ms in 2017 so drives reach their deepest
  state). APST is also a long-running source of laptop NVMe dropouts;
  Ubuntu's bug 1678184 and many quirks exist. No measured read-latency
  penalty was found in the literature (**verify** here, §9 B4).
- **Lease-aware policy** (fits LEASES-EVERYWHERE §8, power):
  - *On battery, no disk-bearing lease:* APST on, all states the drive
    lists, with an ITPT of a few seconds.
  - *While a game holds a lease:* rewrite the table so the drive never
    goes below the state whose EXLAT is ≤ ~1 ms. One Set Features call
    at grant and one at release.
  - *On AC:* the same cap as leased, which is cheap.
  - Every APST change is a rare admin command at lease grant or release,
    never on the I/O path.
- **Cost:** about 120 lines (parse power-state descriptors, build tables,
  switch at lease events), plus a `disk power` line in the `disk` shell
  command. No format impact.

### 1.6 Interrupt coalescing

- FID `0x08`: THR (bits 7:0, completions, zero-based) and TIME (bits 15:8,
  in 100 µs units). FID `0x09` turns coalescing off per vector (CD,
  bit 16).
- The arithmetic for this drive: game streaming at 3.5 GB/s in 256 KiB
  commands is ~14K completions/s. That is nothing, so coalescing gains
  nothing. Random 4 KiB at the rated 380K IOPS is 380K interrupts/s
  spread over eight vectors: real, but not a workload a game produces.
  Coalescing adds up to TIME × 100 µs of latency to every completion.
  That is the wrong trade for a latency-first system.
- **Decision: leave coalescing off** (the reset default, and what Linux
  does). The right answer for interrupt cost under a lease is **polling
  on the leased core**: the leased thread spins on its own CQ for a
  bounded time before sleeping, which is Linux's hybrid/`IOPOLL` idea.
  It fits "tickless leased cores" (LEASES §7). About 80 lines, later and
  only if B5 shows interrupt cost.

### 1.7 Queue per core

Fully designed in LEASES-EVERYWHERE §4: eight I/O CQs (MSI-X has nine
entries) with SQs per class, WRR on, and admission control (~350 lines).
Two additions from this research:

- **Checksum verification and decompression run on the completing core**,
  which is the core that issued the I/O when queues are per core. The
  data is hot in that core's L2 (512 KiB) when it is verified, and the
  waking thread runs where the data already is.
- **MDTS is 256 KiB**, so a 2 MiB readahead window is eight commands and
  a 128 MiB extent is 512. Command count, not bytes, is what the queue
  depth has to absorb.

---

## 2. Copy-on-write: costs and mitigations

### 2.1 Write amplification: where it comes from in Mimir

Measured elsewhere: across ext2/ext4/XFS/btrfs/F2FS, data operations show
**2–32× write amplification**, and **a single rename costs 648 KB of write
I/O on btrfs** (Mohan et al., "Analyzing IO Amplification in Linux File
Systems", arXiv 1707.08514). Btrfs is the 32× end with default options;
F2FS the low end.

Mimir's sources, per small isolated change:

| Source | Cost | Mitigation |
|---|---|---|
| Path copy | leaf + ancestors, ~4 levels × 16 KiB = 64 KiB | txg batching: one path copy covers every change under it in the txg |
| Metadata DUP | × 2 | keep it (self-healing is worth it); it only doubles the metadata share |
| Commit record | 2 × 4 KiB + 2 durability points | shared by every fsync in the txg |
| Space log | small append per txg | already batched |
| fsync forcing an early txg | the whole path set, now | **intent log**, §2.4 |

So a 4 KiB fsync'd write costs roughly 4 KiB of data, about 128 KiB of
metadata and two flushes: ~33× by bytes, which is the btrfs end of the
range. A 5-second txg holding a 2 GB game-asset copy costs well under 1%
of metadata. **The write-amplification problem is fsync, not
throughput.** The bulk-write path is already fine.

Lessons from the others, all on the metadata side:

- **bcachefs** uses large (256 KiB default) btree nodes that are
  *log-structured inside*: updates append sorted "bsets" to the node, and
  a journal makes them durable. A small update does not rewrite the node.
- **Fxfs** (Fuchsia RFC-0136) keeps metadata in LSM trees with a journal
  ("mutations are written out sequentially in batches, rather than
  piecemeal") and delays persistence "as much as possible". Data writes
  are copy-on-write by default, with an **overwrite mode** that skips
  metadata updates.
- **ZFS** keeps COW metadata but answers sync writes with the ZIL (§2.4).

None of these needs Mimir to change its tree. The 16 KiB COW B+tree plus
txg batching is the right baseline (btrfs's default node size is also
16 KiB). The one thing to borrow is a **log for fsync**.

### 2.2 Fragmentation of game files patched in place

- **The case.** A launcher patches a 2 GB `.assets` file by overwriting
  scattered ranges. Under COW, each overwritten range moves to new space,
  so the file becomes many extents. Many launchers write a new copy and
  rename it, which COW handles perfectly. Others patch in place: which
  ones, and how big their writes are, is **verify** (trace them, §9 B7).
- **How much fragmentation costs on NVMe.** It costs much less than on
  disks. What matters is *fragment size against MDTS*. A fragment of
  ≥ 256 KiB is one full-size command either way. With the queue deep, a
  file in 1 MiB fragments reads at essentially sequential speed. The
  drive's own figures show the damage from small fragments: 4K at QD64
  reaches 1,164 MB/s, about a third of sequential. **Fragments under
  ~256 KiB hurt; fragments over ~1 MiB do not** (inferred from MDTS and
  the drive's numbers, not measured on Mimir).
- **Mitigation, in order of cost:**
  1. *Write-window coalescing (autodefrag, bounded).* When an overwrite
     smaller than 1 MiB lands inside an extent, the commit rewrites the
     whole aligned 1 MiB window around it if the rest of the window is
     already in the page cache, or cheaply readable. The amplification is
     bounded at ≤ 1 MiB per dirty window, and fragments never fall below
     1 MiB. Btrfs's `autodefrag` does a version of this. It is a commit
     policy, with no format change. About 300 lines.
  2. *Per-file overwrite-in-place* (Fxfs's overwrite mode), for files
     that want it: VM images and databases, and, if traces show it, a
     game's own patch target. It needs an extent flag (§2.3) so that
     birth-time and snapshot accounting know which extents are
     overwritable. A file with snapshots sharing its extents falls back
     to COW for the shared ones. Data checksums on an overwrite extent
     are the hard part: the data write and its checksum update must be
     atomic, which needs the intent log. Without the log, such extents
     run without data checksums, as btrfs `nodatacow` does.
  3. `mimir defrag <file>` (already planned), and layout defrag from
     traces (§3.4).

### 2.3 Extent allocation: log-structured vs allocate-in-place

| Design | Data | Metadata | Fit for Mimir |
|---|---|---|---|
| Pure log-structured (F2FS, LFS) | appended, cleaner reclaims | appended | needs a cleaner, which is background work against the principle; poor at large contiguous files |
| bcachefs | COW into buckets; copygc evacuates fragmented buckets | journal + log-structured nodes | copygc is background work |
| Fxfs | COW default, overwrite mode per object | journal + LSM | closest to Mimir; its overwrite mode is the idea to keep |
| ZFS | COW, metaslab allocator; switches to best-fit when a metaslab is nearly full | COW + ZIL | allocator lessons apply directly |
| **Mimir (STORAGE-OWN)** | COW with delayed allocation, best-fit from an in-memory free-extent map, groups for locality | COW B+tree + (later) intent log | **keep**; add the extent states below |

**What to reserve in the extent format now:**

- `UNWRITTEN`: space allocated by fallocate, `SetEndOfFile` +
  `SetFileValidData`, or `FILE_ALLOCATION_INFO`. It reads as zeros. This
  gives preallocation a real meaning for installers that preallocate
  before writing, so the copy lands contiguous.
- `OVERWRITE`: overwrite-in-place is allowed (§2.2, option 2).
- **Compression fields** (§4): logical length separate from physical
  length, plus an algorithm id.

**Allocator policy (in memory, not on disk):**

- Align data extents ≥ 1 MiB to 1 MiB, and nodes to 16 KiB. If Identify
  Namespace reports NPWG/NOWS (optimal write granularity, NVMe 1.4,
  **verify** the 2450 fills them), align to those as well.
- When a group is more than ~90% full, switch from first-fit-near-hint to
  best-fit (ZFS's metaslab allocator does the same) so the large free
  runs survive.
- The allocator must know what the game's lease is doing. A background
  copy should not take the large free runs next to the game's directory
  group.

### 2.4 fsync and an intent log (ZIL-like)

- **Why.** §2.1: fsync forces a full txg (~128 KiB of metadata, two
  flushes). Linux software that fsyncs a lot (SQLite, package managers,
  Steam's own state files; Windows `FlushFileBuffers` callers) pays that
  every time.
- **Shape (ZFS's ZIL, Btrfs's log tree; ideas only):** a per-volume chain
  of log blocks. Each holds records ("write object X range R",
  "create/rename/unlink …") plus a checksum, the txg it belongs to, and a
  sequence number. Replay stops at the first block that fails to verify,
  so the chain needs **no ordering flush inside itself**. fsync becomes:
  write the log block(s) with FUA (or write + one Flush). The txg commits
  later as usual and the log is truncated behind it.
- **Large writes are not copied into the log.** ZFS writes sync data
  larger than `zfs_immediate_write_sz` (default 32 KiB) to its final
  location and logs only a pointer ("indirect" records). Mimir already
  writes data COW to fresh space, so a log record can point at the new
  extent. There is no double write for big data.
- **Format impact now:** the commit record needs a `log_head` block
  pointer (zero = no log), and an **incompat** feature bit set whenever
  the log is non-empty. An old kernel must refuse to mount a volume with
  unreplayed fsynced data rather than silently lose it. Reserve the
  field now (~20 lines); build the log later (~1.5k lines, M9) if B3
  shows fsync matters.

### 2.5 ENOSPC

STORAGE-OWN already reserves max(256 MiB, 1%) and reserves worst-case
metadata per operation; that is the right model. Points to add:

- For comparison: OpenZFS holds back "slop space" of 1/32 of the pool
  (`spa_slop_shift = 5`). Mimir's 1% (~5 GB here) is less conservative
  but has rewind and DUP to pay for too. **Measure** worst-case metadata
  per txg under a fill test before freezing the number.
- The **SSD** needs free space as much as Mimir does (dynamic SLC,
  §1.3). Discard (§1.3) is what lets Mimir's free space count as the
  drive's free space.
- The T+4 reuse rule means freed space returns four txgs late (≈ 20 s at
  the 5 s cadence). Near full, `unlink` + immediate write can therefore
  fail. When the reserve is in use, force txg commits (not waits) so
  freed space ages out quickly. Btrfs's ENOSPC history comes from this
  kind of delayed-free accounting.

---

## 3. The read path for games

### 3.1 What the game actually does (expected; trace it first)

Unity reads `.assets`/`.resS`/`.bundle` files. AssetBundles are usually
**LZ4 chunk-compressed** already: Unity compresses each 128 KB chunk
separately, so only the needed chunks load (Unity manual). LZMA bundles
must be decompressed whole and are much slower. Textures are BCn,
already compressed for the GPU. Two consequences:

1. Most of a game's bytes are **incompressible to the filesystem**
   (§4).
2. The loader decompresses on the CPU after reading. Read bandwidth and
   CPU decompression compete for the same eight cores.

### 3.2 Readahead policy

VFS.md §6.3 (on-demand windows, 128 KiB growing to a 2 MiB cap on NVMe)
is right. Adjustments:

- **Cap in commands, not bytes.** 2 MiB is eight 256 KiB commands. One
  stream at QD8 of 256 KiB, at ~3.5 GB/s, keeps ~0.6 ms of transfer in
  flight. That is enough for one stream; several concurrent files share
  the queue. STORAGE-OWN says 4 MiB and VFS.md says 2 MiB. **Settle the
  number by B6**, starting at 2 MiB, raised for a file under a lease.
- **Issue readahead at the requesting process's class.** A leased game's
  readahead is the game's I/O and goes in the urgent class. Readahead for
  unleased work is low class (LEASES §4 already says background
  readahead is low; the clarification is that a *leased* stream's
  readahead is not background).
- **Drop-behind for scans.** `FILE_FLAG_SEQUENTIAL_SCAN` /
  `POSIX_FADV_SEQUENTIAL` / `POSIX_FADV_NOREUSE`: pages behind the reader
  go straight to the inactive list. A 2 GB one-pass read must not evict
  the game's working set; this is the same idea as the lease reserving
  cache.

### 3.3 Page cache vs direct I/O; huge pages

- **Default: page cache**, with mmap sharing it (VFS.md §6.5). Most games
  use buffered `ReadFile`.
- **`FILE_FLAG_NO_BUFFERING` reads go straight to the user's pages**
  (VFS.md §6.5 already plans this). This is the DirectStorage path:
  DirectStorage opens files unbuffered and issues many overlapped reads,
  and Windows 11 added **BypassIO** to cut filesystem-stack overhead per
  request on that path. Mimir's equivalent: the per-handle cached extent
  map (STORAGE-OWN) turns an unbuffered read into *extent lookup in
  memory → PRP list → doorbell*, with no tree walk and no cache. That is
  BypassIO by construction.
- **2 MiB folios for large sequential files.** The frame allocator
  already has huge pages. A 2 MiB folio is eight 256 KiB commands that
  DMA into one contiguous frame, needs one page-cache index entry
  instead of 512, and maps through one TLB entry when mmapped (Unity's
  mmapped `.resS`, the PE loader mapping a 100 MB player DLL). Use them
  when the file is ≥ 8 MiB *and* its extent run is ≥ 2 MiB contiguous
  and 2 MiB-aligned in the file. This is the second reason the allocator
  aligns large extents (§2.3). The cost is internal waste on partial
  folios and a harder eviction policy. Start with 4 KiB plus 64 KiB
  folios and add 2 MiB after B6.

### 3.4 Prefetch from access traces

**Prior art.** Windows' prefetcher records the files and directories each
program touches in its first seconds and prefetches them at the next
launch. It also writes `Layout.ini`, which defrag uses "to order files on
disk in the sequence an application reads them"; ReadyBoot does the same
for boot. macOS BootCache replays a block playlist recorded at boot.
Linux's `preload` daemon learns which binaries and libraries to read
ahead. Android 11's **iorap** recorded the (file, offset, length) touched
at app launch from perfetto traces, prefetched them at the next launch,
and discarded the list after an app update (Android Developers blog;
iorap was later removed, **verify** when and why). On SSDs the *layout*
half gives little (Wikipedia's Prefetcher article, consensus). The
*prefetch* half still pays.

**Why it pays on NVMe: parallelism, not seek time.** This drive does 4K
reads at **69 MB/s at QD1 and 1,164 MB/s at QD64** (Notebookcheck): 17×.
A loader that reads *A*, parses it, then reads *B* is a QD1 workload. A
trace replayed at launch turns the whole known read set into one deep
queue before the program asks for any of it.

**Design for Mimir/Muninn:**

- *Key:* program identity, which Mimir's policy model already has:
  `Principal::Program(sha256 of image or package id)`.
- *Record:* during the first ~30 s of a launch, or until the program's
  first idle period, log the first touch of each (object id, page range)
  from the page-cache miss path, coalesced into ranges. Include the
  extent's **birth txg** and order by first touch. The cost is one append
  per cache miss, only while recording.
- *Store:* as a named stream on the program's image object
  (`game.exe:muninn.trace`). The format already supports streams, so
  this needs **no on-disk change**. Size: a few thousand ranges, tens of
  KiB.
- *Replay:* at the next launch, before the entry point runs, issue the
  ranges at the game's lease class at a bounded depth (say 32). Skip any
  range whose extent birth txg differs from the recorded one: **the file
  changed, so the entry is stale**. Mimir gets per-extent staleness
  detection for free, where iorap had to throw away the whole list on
  update. Stop replaying if the cache comes under pressure.
- *Layout (optional, later):* `mimir defrag --layout <trace>` rewrites
  the trace's ranges in first-touch order into one contiguous region.
  This is Windows' Layout.ini idea. On NVMe, expect little from it (it
  reduces command count only). Build it only if B8 says so.
- *User control:* `muninn trace <program>` lists what is recorded, and
  `--forget` drops it. Recording is on by default only for programs
  launched under a lease (the games).
- **Cost:** recorder ~250 lines, replay ~250, stream I/O and tooling
  ~200. **~700 lines, no format change.** It is the highest-value
  read-side item after HMB that does not need D3D12.

### 3.5 Placement of hot files

- Already in STORAGE-OWN: delayed allocation, Orlov-style spreading,
  per-group metadata bands.
- **Add a per-inode placement hint**, one byte in `INODE`: default,
  sequential-asset, random, or cold. The allocator uses it to pick the
  group and the alignment (sequential-asset gets 1 MiB/2 MiB alignment
  and contiguous best-fit). The launcher sets it on install trees, or a
  trace sets it after one launch. It is one byte in the format now (§10)
  and policy later.
- On NVMe, "hot" placement is about **HMB coverage** (§1.1) and
  **command count**, not seek distance. Keep each game's files in as few
  groups as possible so its L2P footprint stays small.

---

## 4. Compression, and GPU decompression

### 4.1 CPU compression per extent

- **Speeds.** LZ4 decompresses at ~4,000 MB/s per core and zstd at
  level 1 at ~1,580 MB/s (lzbench on Silesia, Core i7-6700K, zstd
  project figures). Zstd's decompression speed stays roughly the same at
  all levels. Zen 3+ per-core numbers are **verify** (§9 B9). The
  ballpark: LZ4 on two cores, or zstd on three, out-runs the 3.5 GB/s
  disk at a 1:1 ratio.
- **Fit for games: poor** (§3.1). Already-LZ4'd bundles and BCn textures
  compress little. Compressing them wastes write CPU and adds read
  latency for nothing. Compression helps the system partition,
  documents, source trees and logs.
- **Policy:**
  - Off by default.
  - On per directory (inheritable), with zstd for the system and
    sealed subvolumes and LZ4 elsewhere.
  - **Give up per extent when the gain is small.** Compress the first
    128 KiB; if it does not shrink by ≥ 12.5%, store the rest raw and
    mark the inode "incompressible" (btrfs's heuristic does the same).
- **Format, which has to be right now:**
  - A compressed extent needs a **logical length** (bytes of file) and a
    **physical length** (bytes on disk). The block pointer has one
    `len`, so the logical length goes in the `EXTENT` item body.
  - An **algorithm id** (u8): 0 none, 1 LZ4, 2 zstd. Reserve 3 for
    GDeflate and 4 for zstd with a dictionary.
  - A **compression unit cap of 128 KiB logical**, as btrfs uses. A 4 KiB
    random read then decompresses at most 128 KiB. That is the price of
    compression for random access; the cap bounds it.
  - **Data checksums cover the physical (compressed) blocks.** A scrub
    then verifies without decompressing, and the `CSUM` per 4 KiB
    physical block scheme stays unchanged.
  - Encrypted plus compressed: compress, then encrypt. The order is
    fixed by the format.
- **Cost:** format fields now ~80 lines (parse, refuse unknown ids). LZ4
  encode/decode ~800 lines of our own. A zstd decoder is ~3k lines
  (a `no_std` Rust decoder exists, `ruzstd`; licence and `no_std` status
  **verify**). The encoder can be host-side only at first: the system
  partition is built on the host.

### 4.2 GPU decompression (DirectStorage + GDeflate, RTX IO)

**What it is.** DirectStorage 1.1+ reads compressed assets with
unbuffered overlapped I/O into system memory, copies them to the GPU and
decompresses them there with GDeflate, a Deflate variant built so that
many GPU threads can decode one stream. RTX IO is NVIDIA's name for its
implementation of the same pipeline. Microsoft released the GDeflate
reference codec and an **HLSL GPU decompressor under Apache-2.0**
(DirectX blog, Dec 2022; github.com/microsoft/DirectStorage/GDeflate).

**Numbers (desktop, vendor or press runs):** RX 7900 XT, Arc A770 and RTX
4080 decompressed ~14.6–16.8 GB/s, against 5.2 GB/s on a Core i9-12900K
(PCGH/Compusemble via Tom's Hardware). Microsoft's demo scene loaded in
0.8 s with GPU GDeflate against 2.36 s with CPU zlib. The real-game
picture is mixed: Ratchet & Clank users reported better frame rates with
DirectStorage *off* on NVIDIA. Tom's Hardware saw a frame-rate drop with
GPU decompression on an RTX 4060, but not on the 50 series.

**On this laptop (estimates, all verify):**

- GA106 laptop: 30 SMs against the 4080's 76. Linear scaling from
  ~15 GB/s gives **~6 GB/s**, roughly 1.7× the disk's 3.5 GB/s. Whether
  the GA106 gets anywhere near that, and what it costs in frame time, is
  **verify** (a laptop power and thermal budget shared with rendering).
- The CPU alternative: 8 Zen 3+ cores at roughly 1 GB/s of
  Deflate-class decompression each make ~8 GB/s, if all cores are given
  to it. During a load screen those cores are mostly idle anyway.
- **Verdict: it does not pay at the filesystem level on this laptop.**
  The disk is the bottleneck, and the CPU can already keep up with it at
  plausible ratios.

**What it would take on Muninn, and the right split:**

1. *Filesystem-level GPU decompression: no.* The page cache holds
   decompressed bytes that the CPU reads. Sending Mimir's compressed
   extents to the GPU only helps when the destination is a GPU resource,
   which only an API like DirectStorage knows. Doing it in the filesystem
   would break the "one cache" model (VFS.md §6.5).
2. *DirectStorage as the game uses it: yes, and it costs the kernel almost
   nothing.* `dstorage.dll`/`dstoragecore.dll` ship with the game. They
   need **D3D12** (DXVK is D3D11 only, so this means vkd3d-proton on
   Muninn's Vulkan driver), unbuffered overlapped `ReadFile` with
   completion ports (VFS.md §9), and fast unbuffered reads (§3.3). The
   GPU decompressor is a compute shader (or a vendor metacommand, which
   we would not expose, so the runtime falls back to its shader). There
   is no kernel GDeflate work. Until D3D12 exists, DirectStorage titles
   either fail or use their CPU path.
3. *True peer-to-peer (NVMe DMA straight into VRAM through BAR1).*
   Muninn owns both drivers, so it is possible in principle. It saves
   one system-memory copy, which is small next to DDR5 bandwidth. It
   depends on the AMD root complex routing P2P between the root ports
   (**verify**) and on the BAR1 size. **Not worth it**; park it.
4. *The CPU/GPU split policy* (where leases come in): during a load
   screen the GPU is idle, so GPU decompression is free. During gameplay
   it steals frame time (the 4060 result). Muninn can steer this only
   through DirectStorage's own configuration: its runtime can be told to
   disable GPU decompression, and then it uses its CPU path on free
   cores. Exposing that as a per-game lease setting is ~50 lines once
   D3D12 runs.
5. *The idle iGPU* (Radeon 680M, idle while the mux gives the panel to
   the dGPU) as a decompressor: Muninn has no AMD GPU driver, so the
   cost is enormous. No.

---

## 5. Checksums

| Algorithm | Speed (single core) | Cost at 3.5 GB/s | Use |
|---|---|---|---|
| crc32c, 3-way `crc32q` | 27–33 GB/s on Broadwell/Skylake at 4 KiB (crc-32c crate table); plain one-stream 10–13 GB/s; Go saw 8.9 → 21.8 GB/s from interleaving | ~0.12–0.35 of a core | default, metadata + data |
| crc32c, `crc32q` + VPCLMULQDQ in parallel | Linux's x86 code says this is "the optimal strategy on Zen 3–5"; Zen 3+ has 256-bit VPCLMULQDQ | lower still | later optimisation |
| BLAKE3, AVX2 | **4.9 GB/s** on a laptop at 64 KiB inputs (8.8 GB/s with AVX-512, which Zen 3+ lacks) | ~0.7 core | proposed secure mode |
| SHA-256, SHA-NI | **1.8 GB/s** (same laptop, OpenSSL; that run's use of SHA-NI is unconfirmed) | ~2 cores | STORAGE-OWN's sealed mode today |

The table's measurements come from Intel parts. **Zen 3+ figures are
verify** (§9 B9). Per GB: crc32c costs ~30–100 ms of one core, BLAKE3
~200 ms, SHA-256 ~550 ms.

**Recommendation: make BLAKE3 the secure-mode hash instead of SHA-256,
or alongside it.** It is about 3× faster per core, its output is 256-bit
(it fits the 32-byte `check` field), and it has a keyed mode, so a
per-volume key turns integrity into authenticity without HMAC. It is also
a tree hash: a large extent can be hashed across cores. One caveat
matters for Mimir: STORAGE-OWN checksums **per 4 KiB block**. BLAKE3's
SIMD parallelism is across 1 KiB chunks, so one 4 KiB block fills only 4
of AVX2's 8 lanes. Per-block hashing runs below the 64 KiB-input figure
unless independent blocks are batched through the reference
implementation's `hash_many` path (**verify** by measuring per-4 KiB
BLAKE3 on this CPU). Keep SHA-256 as an allowed id for interop or if
review prefers it. **The format must carry the algorithm per subvolume**
(the anchor's single field is not enough once sealed and ordinary
subvolumes share a volume). That is a decision for now (§10).

crc32c implementation: three interleaved `crc32q` streams over 4 KiB plus
a combine step. ~150 lines, `unsafe`-free with `core::arch` intrinsics
behind a feature check. It lives in the kernel and host tools; the Mimir
crate takes it through a trait, which keeps `forbid(unsafe_code)`.
BLAKE3: the official `blake3` crate has a `no_std`, portable plus SIMD
build (**verify** licence: it is CC0/Apache-2.0, which fits GPL-3.0).
Using it costs ~50 lines of glue; writing our own would be ~1.5k.

---

## 6. Metadata

- **Node size 16 KiB: keep.** At QD1 a 16 KiB read costs little more than
  4 KiB on NVMe (latency-dominated, ~70–80 µs either way at this
  drive's QD1 figures). It gives ~200-way fanout and matches btrfs's
  proven default. bcachefs's 256 KiB log-structured nodes trade COW
  write cost for a journal, which Mimir does not have.
- **Node cache:** internal nodes pinned (STORAGE-OWN). A game install's
  whole metadata is small: 11 GB of files at ~16 extents per 2 GB file,
  plus directories, fits in a few hundred nodes. Mount can **prefetch a
  subvolume's internal nodes in one deep batch** (they sit in per-group
  metadata bands, so it is a few large reads). That is ~100 lines.
- **Windows DLL probing.** For every import the PE loader tries the
  program directory, then System32, then the rest of the search path;
  most probes miss. VFS.md §6.2 already plans negative dentries keyed by
  folded name. Add a **"directory complete" bit** on a cached directory:
  once every entry of a directory under ~4,096 entries has been read into
  the dentry cache (a full `readdir` or a sweep), *any* miss in it is
  answered "no" with no negative entry needed. This bounds negative-cache
  growth under probe storms, and System32-style directories are read
  whole once. A create, rename or unlink in the directory keeps the bit
  valid, because all changes go through the VFS. About 60 lines, no
  format change.
- **Case-insensitive lookup cost.** The fold-hash index makes a Windows
  open one B-tree descent plus a bucket compare. Wine on a case-sensitive
  filesystem has to scan the directory to find a case-insensitive match;
  that cost is why ext4 gained casefolding (Collabora's work for
  Wine/Proton). Mimir avoids the cost by design. The fold itself (one
  table lookup per code point) is noise next to the I/O.
- **Readdir in hash order** (STORAGE-OWN Risks). Sorting in the Win32
  layer for small directories costs O(n log n) in memory. Fine.

---

## 7. CPU and GPU in tandem — where each belongs

| Work | Where | Why |
|---|---|---|
| Command submission, completion | the issuing core, its own queue | no cross-core wake (LEASES §4) |
| crc32c verify | completing core, right after DMA | data hot in L2; < 0.35 core at disk speed |
| BLAKE3 (sealed) | completing core; a large extent fans out to idle free-pool cores | tree hash parallelises |
| LZ4 / zstd decompress (filesystem) | the reading thread's core | the page cache needs plain bytes on the CPU anyway |
| Game's own LZ4 bundle decompress | the game's threads, on leased cores | ours only to schedule |
| GDeflate (DirectStorage titles) | GPU at load screens, CPU in gameplay | via the runtime's own setting, per lease |
| Trace replay, readahead | submitted at the lease's class; no CPU cost beyond submission | parallelism is the whole point |
| Discard, scrub, defrag | low class, admission-capped | never competes with a lease |

The GPU has **no** role inside the filesystem. That is the honest result
of the arithmetic, not a gap.

---

## 8. Lease integration summary

Everything above that changes behaviour under a lease plugs into the
existing mechanism (`lease::owner(core)` at submit time). Nothing asks
the program:

- I/O class: the game's reads, readahead and trace replay are urgent;
  other work is medium or low.
- APST capped at ≤ ~1 ms exit latency while a disk-bearing lease is held.
- Cache: the leased working set is protected and scans drop behind.
- Discard and other low-class work is admission-capped (LEASES §4).
- Optional: completion polling on the leased core (§1.6).

---

## 9. Benchmarks and methodology on this laptop

Rules: time with TSC cycles, never `ms_since(...).max(1)`. Report each run
as p50/p99/p99.9 or MB/s with the run count. Use `check::record` for
pass/fail and `check::absent` when a test cannot run. **Writes need a
scratch partition.** The suite already says "not our disk - skipping the
write test". Shrinking the Windows partition to create one (a Mimir
partition plus a scratch area) is Sean's call, and every write benchmark
below waits for it.

| # | Benchmark | Measures | Needs |
|---|---|---|---|
| B0 | Log Identify fields (step 0) | HMPRE/HMMIN/HMMINDS/HMMAXD, ONCS, DLFEAT, NPSS + PS table, APSTA, NPWG/NOWS, OACS, SGLS | nothing |
| B1 | Raw sequential read, ≥ 256 MiB from a written region, 128 K/256 K commands at QD 1/4/8/16/32/63 | the real ceiling (vs 3,500 MB/s rated) and the QD knee | nothing (read-only) |
| B2 | 4 KiB random read at QD1 and QD32 over spans of 1 GiB, 16 GiB, 64 GiB and 400 GiB, **HMB off vs HMB on** | the HMB win and its span dependence (§1.1) | HMB code |
| B3 | Flush when idle; Flush after 1/16/256 MiB dirty; 4 KiB FUA write; 4 KiB write + Flush | commit and intent-log design (§1.2, §2.4) | scratch partition |
| B4 | Idle 0/10/100/1,000/5,000 ms, then one 4 KiB read; with and without APST; battery drain via ACPI `_BST` over 10 min idle | APST latency vs power (§1.5) | APST code |
| B5 | 4 KiB QD32 random read, CPU time per I/O, interrupts on vs polling on a leased core | whether interrupt cost matters (§1.6) | per-core queues |
| B6 | Cold game load, the headline: time from launch to the first interactive frame, cache dropped; readahead caps 512 KiB/2 MiB/4 MiB; 4 KiB vs 64 KiB vs 2 MiB folios | readahead and folio policy | VFS M0 + Mimir M3 |
| B7 | Trace a real launcher patch: write sizes, in place or new file; extent count before and after | whether §2.2 mitigation is needed | Mimir M3 |
| B8 | Cold load with trace replay off/on; with and without layout defrag | §3.4 | recorder + replay |
| B9 | Hash and compression speed on this CPU at 4 KiB and 128 KiB: crc32c (1-way, 3-way), BLAKE3 (per 4 KiB and batched), SHA-256 SHA-NI, LZ4 and zstd decode | §4, §5 tables become facts | nothing (CPU only; fits `bench.rs` today) |
| B10 | Fragmentation sweep: read a 1 GiB file laid out in 4 KiB / 64 KiB / 256 KiB / 1 MiB / contiguous fragments | the §2.2 threshold | scratch partition |

B0, B1 and B9 can run today on the existing driver, are read-only, and
answer the largest unknowns. They come first. The same benchmarks run
on Windows (CrystalDiskMark/fio on the same drive) give a baseline,
because Windows gives the drive HMB.

---

## 10. Ranked: what to bake into the on-disk format NOW vs later

### Decide before the format freezes (M1 work; all small)

| Rank | Item | Why it cannot wait | Lines now (later) |
|---|---|---|---|
| 1 | **Per-subvolume checksum algorithm id**, with ids for crc32c, SHA-256, **BLAKE3** and keyed BLAKE3 | sealed and ordinary subvolumes share a volume; a block pointer must be verifiable without guessing | ~40 (BLAKE3 glue ~50) |
| 2 | **Compressed-extent fields**: logical vs physical length, algorithm id (LZ4, zstd, GDeflate reserved), a 128 KiB unit cap, checksums over physical blocks, compress-then-encrypt order | the block pointer has one `len`; retrofitting compression changes every extent reader | ~80 (LZ4 ~800, zstd decode ~3k or a crate) |
| 3 | **Extent states `UNWRITTEN` and `OVERWRITE`** | preallocation for installers (contiguous copies) and Fxfs-style overwrite mode both need a bit every reader honours | ~50 (unwritten ~300, overwrite mode ~1k) |
| 4 | **`log_head` pointer in the commit record + an incompat bit while the log is non-empty** | an old kernel must never mount past unreplayed fsynced data | ~20 (intent log ~1.5k) |
| 5 | **"Freed at T: not reused *or discarded* before T+4"** as stated format semantics | discard that breaks rewind is a silent data-loss bug | ~0 (discard ~200) |
| 6 | **Unknown item kinds and feature-bit discipline**: unknown kinds are rejected unless marked by a compat/ro-compat bit; leave the u8 range open for `TRACE`, placement and similar | so traces, hints and later items do not become incompat events | ~30 |
| 7 | **One placement-hint byte in `INODE`** (default / sequential-asset / random / cold) | free now; costs a format bump later | ~10 (allocator use ~150) |
| 8 | **Alignment guarantees written down**: nodes 16 KiB-aligned, data extents ≥ 1 MiB aligned to 1 MiB when free space allows | lets 2 MiB folios and command-count math rely on it; the allocator enforces it, the format only records the intent | ~0 (allocator ~100) |

Total now: **about 230 lines** on top of M1's ~5k. Each is cheap now and
expensive after real data exists.

**Considered and not changed:** 16 KiB nodes, 4 KiB blocks, per-4 KiB
`CSUM` items, the 128 MiB extent cap, inline data ≤ 2 KiB, the 64-byte
block pointer (its 32-byte `check` already fits BLAKE3) and the
fold-hash directory. All of them hold up against this research.

### Later, no format impact (ranked by expected gain per line)

| Rank | Item | Gain | Lines | Depends on |
|---|---|---|---|---|
| 1 | B0 + B1 + B9 measurement fixes | turns guesses into facts; fixes the 4,000 MiB/s figure | ~150 | nothing |
| 2 | **HMB**, capped at min(HMPRE, 64 MiB) | likely ~2× random-read IOPS (literature); Windows already gets this and Muninn does not | ~150 | nothing |
| 3 | Per-core queues + WRR + admission (LEASES §4) | latency under a lease, parallel completions | ~350 | VFS M0 |
| 4 | **Trace record and replay** | turns QD1 launch reads into deep queues (QD1→QD64 is 17× on this drive) | ~700 | page cache, Mimir streams |
| 5 | Batched discard at low class | sustained write speed (dynamic SLC), drive wear | ~200 | Mimir M3 |
| 6 | APST, lease-aware | battery life without load hitches | ~120 | B0 |
| 7 | Directory-complete bit + mount-time node prefetch | DLL-probe storms, first-open latency | ~160 | VFS dentry cache |
| 8 | 2 MiB folios for aligned large files | TLB and per-page overhead on mmapped assets | ~300 | page cache, B6 |
| 9 | Intent log (ZIL-like) | fsync from ~128 KiB + 2 flushes to ~1 write + 1 flush | ~1,500 | B3 says fsync matters |
| 10 | Write-window coalescing (bounded autodefrag) | keeps patched files ≥ 1 MiB per fragment | ~300 | B7 says launchers patch in place |
| 11 | LZ4/zstd compression | space on the system partition; not games | ~1–4k | — |
| 12 | Completion polling on leased cores | CPU per I/O at high IOPS | ~80 | B5 |
| 13 | Layout defrag from traces | small on NVMe | ~400 | B8 |
| — | D3D12 (vkd3d-proton) for DirectStorage GPU decompression | real for DirectStorage titles; it is a GPU-stack milestone, not storage | 0 in storage | the GPU ladder |
| — | Interrupt coalescing, ZNS, namespace management, P2P NVMe→VRAM, iGPU decompression | none on this hardware (§1.4, §1.6, §4.2) | 0 | — |

---

## Sources

- Micron 2450 product brief — specs, HMB footnote, power states:
  <https://www.micron.cn/content/dam/micron/global/public/products/product-flyer/micron-2450-ssd-product-brief.pdf>;
  Mouser listing <https://www.mouser.co.uk/new/micron-technology/micron-2450-ssd>
- Notebookcheck, Micron 2450 512 GB (MTFDKBA512TFK) — AS SSD / CDM numbers,
  controller listing: <https://www.notebookcheck.net/Micron-2450-512GB-MTFDKBA512TFK-SSD-Benchmarks.612747.0.html>;
  1 TB page <https://www.notebookcheck.net/Micron-2450-1TB-MTFDKBA1T0TFK-SSD-Benchmarks.615146.0.html>
- StorageReview (2450 described as QLC): <https://www.storagereview.com/review/micron-3400-ssd-review>
- Tom's Hardware, SM2263XT HMB preview (280K vs 140K IOPS):
  <https://www.tomshardware.com/reviews/silicon-motion-sm2263xt-controller-preview,5404.html>
- Kim & Kim, PLoS ONE 2020, HMB used as an L2P cache: <https://pmc.ncbi.nlm.nih.gov/articles/PMC7051071>
- AnandTech, Samsung 980 HMB-off testing: <https://www.anandtech.com/show/16504/the-samsung-ssd-980-500gb-1tb-review/3>;
  Toshiba RC100 HMB exploration: <https://at-web1.www.anandtech.com/show/12819/the-toshiba-rc100-ssd-review/2>
- linux-nvme, HMB size calculation (200 MiB requested, 32 MiB allocated):
  <https://lists.infradead.org/pipermail/linux-nvme/2022-April/031800.html>,
  <https://lore.kernel.org/all/f94565db-f217-4a56-83c3-c6429807185c@t-8ch.de/T/>;
  HMB descriptor-table fix CVE-2024-56756: <https://www.rapid7.com/db/vulnerabilities/cve-2024-56756/>
- WD SN770/SN580 + Windows 11 24H2 HMB BSODs, 64 MB policy:
  <https://www.tomshardware.com/pc-components/external-ssds/western-digital-nvme-ssd-users-beware-windows-11-24h2-is-causing-bsods-unless-you-tweak-your-registry>,
  <https://www.neowin.net/news/registry-hack-fixes-wd-sn770-sn580-windows-11-24h2-blue-screens-bsod/>;
  StorPortAllocateHostMemoryBuffer: <https://learn.microsoft.com/en-us/windows-hardware/drivers/ddi/storport/nf-storport-storportallocatehostmemorybuffer>
- Linux APST default 100 ms: <https://chromium.googlesource.com/chromiumos/third_party/kernel/+/73ed5e4a867572a4da19e5d8f97161fe5b1cd012>;
  APST laptop failures: <https://bugs.launchpad.net/ubuntu/+source/linux/+bug/1678184>;
  2026 skip-logging patch: <https://lists.infradead.org/pipermail/linux-nvme/2026-May/063208.html>
- Percona, consumer SSD fsync (~3.5 ms): <https://www.percona.com/blog/why-consumer-ssd-reviews-are-useless-for-database-performance-use-case/>;
  TechPowerUp NV3 fsync remark: <https://techpowerup.com/review/kingston-nv3/5.html>;
  Small Datum 2026 fsync/PLP: <https://smalldatum.blogspot.com/2026/01/ssds-power-loss-protection-and-fsync.html>
- Mohan et al., "Analyzing IO Amplification in Linux File Systems": <https://arxiv.org/abs/1707.08514>
- Fuchsia RFC-0136 Fxfs: <https://fuchsia.dev/docs/contribute/governance/rfcs/0136_fxfs>
- DirectStorage GPU decompression benchmarks: <https://www.tomshardware.com/uk/news/directstorage-performance-amd-intel-nvidia>,
  <https://www.tomshardware.com/pc-components/gpus/testing-directstorage-with-gpu-decompression-do-blackwell-gpus-have-the-upper-hand>;
  Intel: <https://www.intel.com/content/www/us/en/developer/articles/news/directstorage-on-intel-gpus.html>;
  NVIDIA GDeflate: <https://developer.nvidia.com/blog/accelerating-load-times-for-directx-games-and-apps-with-gdeflate-for-directstorage>;
  DirectStorage 1.1: <https://devblogs.microsoft.com/directx/directstorage-1-1-now-available/>;
  GDeflate reference (Apache-2.0, HLSL decompressor): <https://devblogs.microsoft.com/directx/directstorage-gdeflate-reference-implementation-now-available/>,
  <https://github.com/microsoft/DirectStorage/blob/main/GDeflate/README.md>
- Unity AssetBundle compression (128 KB LZ4 chunks): <https://docs.unity3d.com/Manual/assetbundles-optimizing.html>,
  <https://docs.unity3d.com/ru/540/Manual/AssetBundleCompression.html>
- lzbench / zstd figures: <https://github.com/inikep/lzbench>, <https://android.googlesource.com/platform/external/zstd/>
- BLAKE3 vs SHA-256 measurements: <https://bugs.python.org/msg415948>; eBASH: <https://bench.cr.yp.to/results-hash/amd64-alder2,big.html>
- crc32c speeds: crc-32c crate <https://lib.rs/crates/crc-32c>; Go issue <https://golang.org/issue/16107>;
  Linux crc32c on Zen comment: <https://gbmc.googlesource.com/linux/+/refs/heads/dev-6.18/lib/crc/x86/crc32c-3way.S>
- Windows prefetcher / Layout.ini / ReadyBoot: <https://en.wikipedia.org/wiki/Prefetcher>,
  <https://learn.microsoft.com/en-my/archive/blogs/chadduffey/what-is-application-launch-prefetching>,
  <https://learn.microsoft.com/en-us/archive/blogs/markrenoden/windows-enterprise-client-boot-and-logon-optimization-part-7-readyboot-analysis>
- Android iorap: <https://medium.com/androiddevelopers/improving-app-startup-with-i-o-prefetching-62fbdb9c9020> (not fetched: 403; summary from search only)
- From memory, not re-fetched this session (**verify** before relying on details): NVMe 1.4 base
  specification field offsets (HMB, APST, power-state descriptors, DSM/Write Zeroes, coalescing
  FIDs); OpenZFS `zfs_immediate_write_sz` and `spa_slop_shift`; btrfs default node size and
  autodefrag; bcachefs node size; Windows 11 BypassIO; Collabora's ext4 casefold work for Wine/Proton.
