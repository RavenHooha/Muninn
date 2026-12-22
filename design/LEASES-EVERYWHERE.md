# Leases over every resource (design, 2026-12-22)

Sean's requirement: the machine should put its resources behind whatever
the user wants, and do it as efficiently as possible. DESIGN.md already
has the mechanism, the lease. This document carries it past cores and
cache to every resource on **this laptop**, says what the hardware
actually offers for each one, with evidence, and puts the work in order.

The rules from DESIGN.md hold throughout:

- A grant is rare and takes the ledger lock. Hot paths read one
  core-local word and take no lock (`lease::owner()` measures 1 cycle per
  call in the suite).
- Enforcement goes into hardware wherever the hardware can do it. A
  register costs nothing per access. Software costs something every time.
- A lever stays only if a measurement shows it pays. Every section below
  says what to measure.
- Leases are granted from outside the process. The leased program is
  never asked and never has to cooperate.

---

## 0. The machine

| Part | What it is | Evidence |
|---|---|---|
| CPU | AMD Ryzen 9 6900HS (Rembrandt, Zen 3+, family 19h). 8 cores / 16 threads, 4 MiB L2 in total (512 KiB per core), 16 MiB L3 in one CCX | `Win32_Processor` (read-only query); boot log `16 of 16 cores online`; TSC 3.294 GHz = the 3.3 GHz base clock |
| Laptop | ASUS ROG Zephyrus G15 GA503RM | `Win32_ComputerSystem` |
| dGPU | NVIDIA GA106 (RTX 3060 Laptop), 10de:2520, MSI only (one vector, no masking). It drives the panel through the mux | boot log `PMC_BOOT_0 = 0xb76000a1`, `msi true, msi-x false` |
| iGPU | Radeon 680M, 1002:1681 | boot log |
| Disk | Micron 2450 512 GB (`MTFDKBA512TFK`, fw V5MA010). DRAM-less. MSI-X with 9 entries | boot log `nvme: Micron_2450...`, `nvme msi-x: 9 entries` |
| Wired NIC | Realtek RTL8125 2.5GbE, 10ec:8125. **Polled**, no interrupt, one 16-descriptor TX ring | `rtl8125.rs` (`RING = 16`, "this card is polled") |
| Wi-Fi | MediaTek 14c3:0616 (MT7922). No driver; out of scope | boot log |
| Firmware | `_CPC`, `_PSS`, `_CST` in SSDT2; `_LPI` in SSDT2/14; ASUS WMI `WMNB` in the DSDT | grep of `acpi-2026-12-19/*.AML` |

The DESIGN.md measurements call this part "Zen 3". It is Zen 3+, which
has the same core and cache layout, so none of those numbers change.

---

## 1. A correction first: this CPU has memory-bandwidth control

This is the most important finding here. **It changes DESIGN.md's
conclusion about "quiet".**

### What the code reads

`cat.rs::detect()` and `pmu.rs::qos()` treat AMD's CPUID leaf
`0x8000_0020` as the cache-allocation leaf:

- `pmu.rs` reads EBX bit 0 as "MBA", bit 1 as "L3 allocation" and bit 2
  as "monitoring".
- `cat.rs` takes sub-leaf 1 EAX+1 as the number of **ways** and EDX as
  the highest **class of service**.

Every hardware run logs the raw words:

```
8000_0020.0  eax 00000000  ebx 00000002  ecx 00000000  edx 00000000
8000_0020.1  eax 0000000b  ebx 00000000  ecx 00000000  edx 0000000f
12 ways, 16 classes, leaf 0x80000020.1, bandwidth control NO
```

### What those words mean

Linux's resctrl code (checked today), which follows AMD's PQoS
specification, reads things differently:

- **L3 cache allocation on AMD uses CPUID leaf `0x10`**, the same leaf
  Intel uses. `rdt_get_cache_alloc_cfg(1, r)` reads
  `cpuid_count(0x10, 1)`. `X86_FEATURE_CAT_L3` is `0x10.0 EBX[1]`.
- **Leaf `0x8000_0020` is about bandwidth.** `__rdt_get_mem_config_amd`
  reads `cpuid_count(0x80000020, 1)`. EAX is the length of the bandwidth
  field and EDX is the highest class. `0x8000_0020.0 EBX[1]` is AMD's
  L3MBE bit ("L3 memory bandwidth enforcement"). Bits 2, 3 and 5 are
  SMBA, BMEC and ABMC. Bit 0 is reserved. The general MBA feature bit is
  `0x8000_0008 EBX[6]`.
- The bandwidth limit for class *n* is written to MSR
  `0xC000_0200 + n` (`MSR_AMD64_MBA_BW_BASE`), in units of 1/8 GB/s. A
  value of `1 << BW_LEN` means unlimited.

Read that way, the logged words say:

- `ebx 00000002`: **memory-bandwidth enforcement is present.**
- `eax 0000000b`: the bandwidth field is 11 bits wide (BW_LEN = 11). That
  is the "12 ways" (11 + 1). It was never a way count.
- `edx 0000000f`: 16 bandwidth classes.

The L3 on Zen 3 and Zen 3+ is **16-way**. The first attempt, which read
leaf `0x10`, reported 16 ways, and DESIGN.md recorded it as the mistake.
It was the right answer. DESIGN.md also records a run with 16-way masks
("8 of 16 ways") that finished and measured. Writing a capacity mask
with bits beyond the mask length raises #GP on Intel, and AMD's spec
says the same. If that holds here, the run is a second piece of evidence
for 16. A one-line dump of leaf `0x10` settles it.

### What it cost

- **A quarter of the L3 was assigned to nobody.** The "correct" run gave
  the victim `0x1ff` (ways 0-8) and everyone else `0xe00` (ways 9-11).
  Ways 12-15, 4 MiB, were in no class's mask. The neighbours ran on 3
  ways when 7 were free. The victim's result is unaffected. The
  neighbours' throughput, which is what efficiency is about, was paid
  for nothing.
- **The bandwidth lever was declared absent.** DESIGN.md says "There is
  no register here that will help" and makes `quiet` (idle fifteen
  cores) the only answer to the bandwidth half. If MBA works on this
  part, the answer can be *throttle the fifteen cores to N GB/s* instead
  of *stop them*. That keeps most of their work and is exactly the
  efficiency Sean asked for.

### Two bugs found while reading

1. A second cache lease rebuilds the masks from way 0, so it overlaps
   the first lease, and it reassigns class 0 relative only to itself.
   Revoking any cache lease sets class 0 back to all ways even while
   another cache lease is held.
2. Classes are `(slot + 1).min(cos_max)`, so ledger slots 15 and above
   share class 15.

Both need a **way allocator**: a bitmap of free ways in the ledger, with
class 0's mask always equal to the complement of every held mask.

### What to build (step 1 of the build order)

- `detect()` on AMD reads leaf `0x10` sub-leaf 1 for ways and classes. It
  reads `0x8000_0020` sub-leaf 1 for BW_LEN and bandwidth classes, gated
  on `0x8000_0008 EBX[6]` or `0x8000_0020.0 EBX[1]`. It prints all three
  raw (the DESIGN.md habit).
- Fix the bit names in `pmu.rs` (`amd_mba` = EBX[1], drop
  `amd_l3_alloc` in favour of leaf `0x10`). `can_limit_bandwidth()`
  should stop returning `rdt_alloc` (CPUID 7.EBX[15] is generic PQE).
- Add the way allocator and `Lease::bandwidth()`. Writing
  `0xC000_0200 + 0` caps class 0 (the free pool). The leased class
  stays unlimited.
- Extend the "three levers" benchmark with two things:
  - Rows "cores + 9 of 16 ways" and "cores + ways + neighbours capped at
    X GB/s" for X in {32, 16, 8, 4, 2}.
  - **The neighbours' own throughput** (bytes streamed per second, summed
    over the 15 cores) beside every row. `quiet` is 100% for the victim
    and 0 for everyone else. The deliverable is the curve between those
    two points. Pick the default cap from it.

About 120 lines (detection 40, allocator 40, MBA 20, benchmark rows 20).
The hot-path cost is zero: the hardware does the enforcement, and
`PQR_ASSOC` is written once per core per grant.

If MBA turns out to be non-functional on a mobile part despite the CPUID
bit, the benchmark will show that. `quiet` stays as the fallback, and
the result is a sentence in DESIGN.md rather than a guess.

---

## 2. CPU cores: what is still missing

Cores work: grant, exclusivity, work stealing that respects leases, and
`quiet`. Four gaps.

**SMT siblings.** A logical CPU shares its L1, its L2 and its execution
ports with its sibling. AMD has no L2 allocation, so CAT cannot protect
the L2. DESIGN.md's 512 KiB row (exactly one L2) showed "a spread of 1123
cycles on a median of 10". The likely cause is the sibling streaming
through the shared L2. **A lease is granted in physical cores.** The
sibling is either given to the same lease or held idle. This is the
"SMT siblings included or explicitly excluded" field in DESIGN.md's
object, and it now has a measured reason. To measure it: rerun the
512 KiB victim with the sibling streaming and with the sibling idle. The
spread is the number. About 30 lines, using the APIC-id topology from
CPUID `0x8000_001E`.

**A housekeeping core that can never be leased.** CPU 0 receives every
device interrupt (`aimed at ... apic 0`). It is also where the shell
lease command starts counting (`for i in 0..n`) and where the benchmark
puts its victim (`CoreSet::of(0)`). Reserve physical core 0 (both
threads) for interrupts, input, the compositor and the shell. That gives
the user a core from which they can always revoke a lease (see §10).
About 15 lines.

**Placement ignores leases.** `thread::another_core()` round-robins over
every core. A free-pool process can be placed on a leased core, and a
leased process is not put on its own cores. Today's lease is a
work-stealing fence, not a placement rule. A lease needs a holder:

```rust
pub struct Lease { id, holder: Option<Pid>, name, cores, ways, cos, bw, quiet, … }
```

The rules become:

- `spawn_process_on` places a process that holds a lease on a core of
  its lease, choosing the least-loaded one.
- Every other placement skips cores where `owner(cpu) != FREE_POOL`.
- A process's threads already stay on one core, so a lease of N cores
  benefits a multi-threaded program only once threads can be spread
  within a lease. That is the subdivision rule in DESIGN.md.

This costs one `owner()` load per candidate core at placement time and
nothing per switch. About 150 lines, including moving the process's
threads at grant time. Threads are moved at their next safe point, which
is the revocation acknowledgement DESIGN.md already notes as "the hard
half".

**Preferred cores.** CPPC (§7) reports a per-core `highest_perf`.
Rembrandt boosts its best cores higher than the rest. A one-core lease
should get the best-ranked physical core, not core 1. To measure it:
APERF/MPERF (MSRs `0xE8`/`0xE7`) on the leased core under the same load.
This counts the effective clock, which the invariant TSC cannot (the
DESIGN.md frequency lesson). About 20 lines once CPPC is read.

---

## 3. CPU cache: the mapping

| Lease field | Hardware | Register | Granularity |
|---|---|---|---|
| `cache_ways: n` | L3 CAT, 16 ways (to be confirmed by the leaf `0x10` dump) | `0xC90 + cos` mask, `0xC8F` `PQR_ASSOC[63:32]` | 1 way = 1 MiB |
| `bandwidth: GB/s` for everyone else | L3 MBA, BW_LEN 11, 16 classes | `0xC000_0200 + cos` | 1/8 GB/s |
| observability | L3 occupancy and bandwidth monitoring (CPUID 7.EBX[12] = 1 here) | `PQR_ASSOC[9:0]` RMID, `QM_EVTSEL`/`QM_CTR` (`0xC8D`/`0xC8E`) | per RMID |

**Class is per core, not per thread.** A lease owns its cores
exclusively, so tagging the core at grant time is enough, and no context
switch ever writes `PQR_ASSOC`. Today `apply_class()` runs only on the
core that performs the grant and in the benchmark loop. A grant must
send an IPI to each affected core so the tag takes effect within
microseconds rather than whenever that core next polls. That is about 30
lines (one vector, a handler that calls `apply_class()`).

**Monitoring is free observability.** Give each lease an RMID, so
`muninn leases` can print measured L3 occupancy and memory bandwidth
per lease. That fits the "measured numbers only" rule in GUI.md. Dump
leaf `0xF` first. About 60 lines.

**Security bonus.** Exclusive ways also close prime+probe cache timing
channels between the lease holder and everyone else. The partition
isolates timing, not only performance.

---

## 4. Disk: the Micron 2450

### What the hardware offers

`nvme.rs` logs CAP on every boot:

```
nvme bar 0xfc900000 cap 0x1000304003ffff vs 0x10400     (Micron, hardware, 122 boots)
nvme bar 0xc000000000 cap 0x4008200f0107ff vs 0x10400   (QEMU)
```

Decoding the Micron's CAP:

| Field | Bits | Value | Meaning |
|---|---|---|---|
| MQES | 15:0 | 0xffff | 65,536-entry queues |
| CQR | 16 | 1 | queues must be contiguous |
| **AMS** | 18:17 | **01b** | **weighted round robin with urgent priority class: supported** |
| TO | 31:24 | 0x40 | 32 s ready timeout |
| DSTRD | 35:32 | 0 | 4-byte doorbell stride |
| NSSRS | 36 | 1 | subsystem reset |
| CSS | 44:37 | NVM | — |
| MPSMIN / MPSMAX | 51:48 / 55:52 | 0 / 1 | 4 KiB / 8 KiB |

QEMU's CAP has AMS = 00 (bit 17 clear), so it does round robin only. That
is convenient: **QEMU tests the software path, and the laptop tests the
hardware path.**

Two caveats:

- Advertising WRR is not the same as implementing it well. Arbitration
  only decides which submission queue the controller *fetches* from
  next. Commands already fetched still compete inside the drive for NAND
  dies, and the drive has no priority for garbage collection. WRR alone
  does not bound latency. Admission control (below) is what does.
- The 2450 is DRAM-less and is designed around a Host Memory Buffer
  (Set Features `0x0D`). `nvme.rs` gives it none. That is not a lease
  lever, but it is likely the single largest random-read gain available
  on this disk. Note it for the storage work.

### Mechanism

The driver today has one I/O queue pair, one lock, 63 commands
outstanding, and every completion interrupt goes to CPU 0. The rewrite:

1. **Ask for queues.** Use Set Features `0x07` (Number of Queues). The
   answer is a measurement; record it. MSI-X has 9 entries: one for
   admin and **eight for I/O, one per physical core**. Each completion
   queue's vector is aimed at the core that owns it, so a completion
   wakes its waiter locally with no cross-core wake.
2. **Enable WRR** when CAP bit 17 is set: `CC.AMS = 001b` (bits 13:11) at
   enable time. Today `cc = (6<<16)|(4<<20)|1` leaves AMS at 0. Then
   program Set Features `0x01` (Arbitration): burst size, and high /
   medium / low weights (say 8 / 4 / 1, to be tuned by measurement).
3. **Submission queues by class, per physical core, sharing that core's
   completion queue.** `QPRIO` is fixed when a queue is created
   (Create I/O SQ cdw11 bits 2:1: 00 urgent, 01 high, 10 medium,
   11 low), so classes are queues, not flags:

   | Class | Who | QPRIO |
   |---|---|---|
   | leased | I/O issued from a core whose owner is not `FREE_POOL` | urgent |
   | normal | free-pool foreground | medium |
   | background | readahead and writeback not on behalf of a lease, the page-cache filler, copies | low |

   8 cores × 3 classes = 24 SQs and 8 CQs. If the controller grants
   fewer, cores are folded together (two cores share a queue under a
   per-queue lock). The class split is kept before core locality.
4. **Admission control**, which is what makes this work on QEMU and is
   the real latency bound on the laptop. While any disk-bearing lease is
   held, background commands in flight are capped (start at 4 commands
   or 1 MiB, whichever comes first). A background submitter that hits
   the cap sleeps on the existing `Wait::Disk`. This is one atomic
   counter per class and is checked in `start()`, which already holds
   the queue lock.

This fits VFS.md §3.1 without changing it: `BlockRequest` gains a
`class` that is filled in from `lease::owner(core)` at submit time, not
from anything the program says. VFS.md's own priorities list "I/O
queues per core, queue depth 32-64". This is that, plus classes.

The hot-path cost is one `owner()` load to pick the queue. The
per-queue lock replaces today's single global lock, so the net cost is
lower than today.

**How to measure it.** A leased thread does 4 KiB random reads (p50,
p99, p99.9 latency). Background threads on free cores do 256 KiB
sequential reads at full queue depth. Run four rows: round robin, WRR,
admission cap only, WRR plus cap. QEMU runs the first and the third. The
laptop runs all four. Writes come later, once there is a scratch
partition (the suite already says "not our disk - skipping the write
test").

About 350 lines in total: queue setup and features 120, class queues and
folding 120, admission 50, benchmark 60. **Depends on VFS M0** (the
block layer). Until something issues background I/O there is nothing to
take priority over, and "no background anything" means that is rare by
design.

---

## 5. Memory

**What exists.** There is no swap, no reclaim and no demand paging.
`virtual_alloc(commit=true)` maps frames eagerly, and stacks are mapped
in full. So **every resident page is already "pinned"**. Nothing can
evict the leased program's memory today, because nothing evicts
anything. `pager.rs` is the transcript pager, not a memory pager.

Three things a memory lease can still do now:

1. **Reservation (admission).** `memory: bytes` takes frames out of the
   free count at grant time and puts them in the lease's budget. A
   free-pool `commit` that would dip into reserved frames fails (the
   free pool gets ERROR_NOT_ENOUGH_MEMORY / ENOMEM), not the leased
   program. On a 15.6 GiB machine this is the difference between a
   background job failing and the game failing. The cost is one atomic
   subtraction per commit, against a per-pool counter. About 80 lines.
2. **Huge pages go to the lease first.** 160 huge pages are reserved at
   boot. The PCID work measured a 64-entry first-level TLB and a
   2048-entry second level. A lease's large commits (≥ 2 MiB, aligned)
   are backed by 2 MiB frames, and free-pool commits are not while a
   lease is held. To measure it: the TLB-walk counters `pmu.rs` already
   programs, on a 64 MiB chase, comparing 4 KiB with 2 MiB backing.
   About 60 lines.
3. **Pre-faulting** is already what commit does. When demand paging
   arrives, DESIGN.md's "pre-faulting is done *to* the process" becomes
   a walk at grant time.

**Later, with the page cache (VFS.md §6.1).** Pages belonging to the
leased process sit on a protected list the shrinker skips. Background
page-cache use is capped (start at 25% of free frames while a lease is
held). Readahead for free-pool handles drops to the minimum window. To
measure it: the leased program's cold-file re-read time after a
background copy of 2× RAM. About 150 lines, written as part of the page
cache, not before it.

---

## 6. GPU: the interface the lease needs

`design/GPU-SPEEDUPS.md` is being written at the same time and owns the
mechanism. GUI.md already settled the policy: "runlist timeslices and
channel priority on the GPU side". The lease needs only this from it:

```rust
/// Every channel group (TSG) a process owns, now and when it creates more.
fn gpu::set_class(pid: Pid, class: GpuClass);   // Leased | Normal | Background
/// Reserve VRAM so a background allocation cannot push the leased one out.
fn gpu::reserve_vram(lease: LeaseId, bytes: u64) -> Result<(), Full>;
fn gpu::release(lease: LeaseId);
/// Measured, for `muninn leases`: busy time per class and VRAM per lease.
fn gpu::usage(lease: LeaseId) -> GpuUsage;
/// Whether the dGPU is needed at all, so a lease with no GPU work on battery can let it power off.
fn gpu::idle_since() -> Option<u64>;
```

The mechanism behind `set_class` on GA106 with GSP-RM 535.113.01 is RM
control calls on the channel group object (KEPLER_CHANNEL_GROUP_A,
class `0xa06c`). Per the open-gpu-kernel-modules headers they are
`NVA06C_CTRL_CMD_SET_TIMESLICE` and `NVA06C_CTRL_CMD_SET_INTERLEAVE_LEVEL`
(LOW / MEDIUM / HIGH). Leased is HIGH with a long timeslice. Background
is LOW. Background copies go to a copy engine on its own runlist.
**Verify the command numbers against the headers before use.** GA106
has no MIG, so there is no hardware partition to grant, and time
slicing is the lever.

The hot-path cost is zero: the GPU's own scheduler enforces it after one
RM call per grant. To measure it: p99 frame time of a leased channel
with a background compute or copy channel running, at each interleave
level.

Power on the GPU side is in §8: Dynamic Boost and the dGPU power switch.

---

## 7. Interrupts and timers

### Interrupt steering

Today every vector is aimed at APIC 0. Rules:

- **Device interrupts never land on a leased core** unless the device
  works for the lease (the NVMe completion queue of a leased core, §4).
  Because §2 makes CPU 0 unleasable, today's default already satisfies
  this. The rule matters once vectors are spread across cores.
- **MSI-X** (NVMe, later others): retarget an entry by mask, write the
  address, unmask (`msix.rs::aim` + `mask`). This is done at grant time.
- **MSI without masking** (GA106: `no masking`): disable, rewrite,
  enable, only while the device is quiescent. Otherwise leave the
  vector on core 0.
- **The polled RTL8125** has no interrupt. Its poller is a thread and
  follows thread placement (§2): it never runs on a leased core.
- **IPIs**: TLB shootdowns go only to cores running the address space.
  Leased cores run only the leased process, so they receive none from
  anyone else. Add a per-core IPI counter to prove it.

The cost is zero per interrupt (it is just the address in the MSI
message). To measure it: the `percpu` interrupt count on the leased core
during an NVMe burst should read 0. About 50 lines.

### Tickless leased cores

The timer is one-shot in name, but `timer_body()` calls `apic::rearm()`
unconditionally, so every core takes an interrupt every `INTERVAL` (3M
TSC ticks by default, about 0.9 ms). The rule: **a leased core with one
runnable thread and no armed sleeper deadline does not rearm.** The
check is `!is_free(cpu) && runnable() < 2 && no_deadline()`, which is
two loads in a handler that is already running. The timer is rearmed
when a second thread becomes runnable on that core (the wake path
already knows the core) or when a sleep deadline is armed.

Be honest about the size of this. At about 1 kHz the direct cost of the
tick is a fraction of a percent. What it buys is **jitter**: no periodic
cache and TLB disturbance and no preemption point. To measure it:
`percpu.ticks` on the leased core over a 1 s chase should go from about
1000 to 0, and compare the max and p99.9 iteration time against the
current timer, not the median.

AMD has no TSC-deadline mode (`tsc-deadline=false`), so the one-shot
countdown stays. Moving the xAPIC timer to the x2APIC MSR interface
(x2APIC is present) removes an uncached MMIO write per arm. That is
small and optional. About 40 lines.

---

## 8. Power

DESIGN.md's argument is that the scarce thing on a thermally limited
laptop is watts, and firmware slows everything uniformly. Here is what
this machine actually exposes.

### Measurement (makes `watts()` return `Some`)

| Source | What | Evidence / status |
|---|---|---|
| AMD RAPL: `0xC001_0299` units, **`0xC001_029A` per-core energy**, `0xC001_029B` package energy | Joules, read-only | Family 19h has these. Gate on CPUID `0x8000_0007 EDX[14]`. **Not yet read on this machine**: the first step is to print it |
| APERF/MPERF (`0xE8`/`0xE7`) | effective clock per core | standard on Zen |
| CPPC status (`0xC001_02B4`) | — | — |

Per-core energy changes DESIGN.md's "attribution is approximate". On
AMD the counter is per core. Leases own whole physical cores, so
**watts per lease is the sum of its cores' counters**, not an estimate.
Only the uncore and package remainder is shared. Read it on the
housekeeping core every 100 ms. The cost is zero on leased cores. About
70 lines.

### Control: three levers, ordered by how direct they are

1. **Per-core CPPC (hardware, per core, cheap).** `_CPC` is present in
   SSDT2. Gate on CPUID `0x8000_0008 EBX[27]`, then write
   `0xC001_02B1` (enable) and `0xC001_02B3` (request: max_perf 7:0,
   min_perf 15:8, desired 23:16, EPP 31:24).
   - Leased cores: `min_perf` raised, EPP = 0 (performance).
   - Free-pool cores while a lease is held: `max_perf` capped, EPP
     toward power saving.

   This is "revoke power from the leases that matter least" done in
   silicon, per core. The firmware's boost algorithm then spends the
   headroom on the leased cores because the others asked for less. The
   cost is one `wrmsr` per core per grant. About 90 lines.
2. **Idle cores really idle.** `runqueue::run_loop` backs off by
   *spinning*. A spinning core counts as active for Precision Boost,
   burns watts, and takes boost headroom from the leased core. `quiet`
   currently idles fifteen cores *at full power*. Idle should halt, and
   eventually enter C6 through `mwait` or the `_CST`/`_LPI` states the
   firmware lists. This lever does not need the lease's permission. It
   is an efficiency bug on its own, and a lease makes it matter more.
   About 60 lines.
3. **Package limits via ASUS WMI (firmware, global, coarse).** The
   DSDT's `WMNB` contains the device ids Linux's asus-wmi uses for power
   limits. All of these are found in `DSDT0.AML` (grep of little-endian
   constants):

   | id | Linux name |
   |---|---|
   | `0x001200A3` | PPT_PL1_SPL |
   | `0x001200A0` | PPT_PL2_SPPT |
   | `0x001200C1` | PPT_FPPT |
   | `0x001200B0` | PPT_APU_SPPT |
   | `0x001200B1` | PPT_PLAT_SPPT |
   | `0x001200C0` | NV_DYN_BOOST |
   | `0x001200C2` | NV_TEMP_TARGET |
   | `0x00110018` | fan boost mode |
   | `0x00110024` / `0x00110025` | CPU / GPU fan curves |

   By `asus.rs`'s own rule these are `sure: false`: the names come from
   Linux, and only their presence was established here. **Do not write
   them until each is confirmed by reading `DSTS` and watching the
   effect.** Their use for a lease is twofold:
   - **Dynamic Boost** shifts the shared budget between CPU and GPU. A
     GPU-bound leased program wants watts on the GPU, and the lease can
     say so.
   - On battery, a lower PL1 for the whole package when nothing is
     leased.

   They are global, so they are policy for the machine state, not
   per-lease enforcement. About 80 lines on top of `asus.rs`.

Also already in `asus.rs`, established: `dgpu` (`0x00090020`) powers the
discrete GPU off. When no lease needs the GPU and the panel is not on
the NVIDIA mux path, that is the largest single idle-power saving on the
machine. It is mux-dependent, and today the mux points at NVIDIA.

**How to measure it.** The same fixed amount of work on the leased core,
reporting TSC time, APERF/MPERF effective clock, and package plus core
joules, under four conditions:

1. Neighbours spinning idle.
2. Neighbours halted.
3. Neighbours CPPC-capped while running.
4. Neighbours running uncapped.

Each lever stays only if it moves the leased core's effective clock or
the joules per unit of work.

---

## 9. Network

**Hardware.** The RTL8125 driver uses one 16-descriptor TX ring and is
polled. Realtek's out-of-tree driver suggests the chip has a second
transmit queue. Mainline Linux (`r8169`) uses one. That is
**unverified**, and nothing here depends on it. The e1000 (82540EM)
under QEMU has one ring and no priority.

**Where network latency actually lives.** The ring drains in about 78 µs
at 2.5 Gb/s. Latency is made in the router or ISP queue when a
background upload fills it (bufferbloat). So the lever is **pacing
background traffic**, not NIC priority.

**Mechanism.** Add two software queues above `Nic::send` in `net.rs`:

- Frames from sockets owned by a leased process go first.
- Background sockets go through a token bucket. While a lease is held,
  background sockets are paced below the measured uplink rate, and
  their share of ring slots is capped (8 of 16).

A socket's class is stamped at creation from its owner's lease. That
costs one field and one branch per frame. The same code runs on the
e1000 and the RTL8125, so QEMU tests it.

**How to measure it.** Ping RTT to the gateway (the suite already pings)
while a bulk TCP upload runs, with and without pacing. Expect nothing on
an idle LAN. The payoff only appears with an uplink bottleneck. About
150 lines. **Ranked last** for that reason.

---

## 10. The user side, and keeping it safe

### One action

**"Give this program the machine"** is one verb: `lease <program>`, or a
key in the process pane. It grants a single `Request` filled in from a
default profile:

- the best-ranked physical cores minus the housekeeping core, with SMT
  siblings included;
- 12 of 16 ways;
- free pool capped at the bandwidth the §1 curve picks;
- CPPC performance on the leased cores, capped elsewhere;
- urgent disk class, protected memory, GPU HIGH, network first.

`quiet` stays available as the "everything" button. Per-dimension
arguments remain for the shell (`lease 4 12 quiet` today).

### Focus follows the window (the default)

GUI.md settled `focus <name>`. Make the focused window's process hold a
**standing focus lease**:

- Cache, bandwidth, disk class, GPU class, power bias and memory
  protection, all of which are free to move.
- **No exclusive cores by default**, because moving exclusive cores
  every time focus changes costs migrations. Cores come only from an
  explicit `lease`.
- When focus changes, the lease is transferred: revoked from one holder
  and granted to the next under one ledger lock. That is the same cost
  as any grant.

### `muninn leases`

One table, all measured:

- per lease: holder, cores, ways, measured L3 occupancy and bandwidth
  (RMID), watts (core energy), disk class and p99 latency, GPU busy %,
  reserved and used memory;
- the free pool's totals;
- thermal headroom;
- a log of revocations with reasons ("process exited", "focus moved",
  "user revoked", "watchdog").

### Lease end

| Event | What happens |
|---|---|
| User revokes / focus moves | revoke: masks back to the way allocator, class 0 bandwidth cap lifted if no lease remains, CPPC requests restored, disk/GPU/net class reset, memory reservation returned, timer rearmed on cores that need it, IPI so each core reapplies its class |
| Process exits | `process::end` calls `lease::release_holder(pid)` before tearing down the address space, so nothing waits on a dead holder |
| Crash | the same path. A crash is an exit. |
| Hang | the lease is **not** taken away automatically (a long load is not a hang). The existing hang reporter shows it, and the user revokes. The housekeeping core guarantees there is somewhere to type that. |
| Child of a holder | inherits nothing unless the holder subdivides (DESIGN.md: subdividable). Subdivision can only hand out what the holder already has. |

### Security

Leases are authority over the machine, so the rules are strict.

1. **No system call grants a lease to its caller.** None exists today.
   `lease` is reached only from the kernel's own shell and `ui.rs`, on
   the physical console. Keep it that way: no `SYS_LEASE` that takes "me".
2. **Granting needs a capability that programs never get.** When the
   compositor and launcher become userland processes, they receive a
   lease-authority capability at boot from the kernel. Nothing else can
   get one, and capabilities are not inherited by children or passed
   through `SYS_SHARE`. Windows and Linux binaries run through the
   personalities can never hold it.
3. **Focus follows real input only.** A focus lease moves only on a
   click or key the kernel's input path delivered (USB, PS/2, I2C),
   never because a program raised its own window. This shuts the
   classic `SetForegroundWindow` abuse. A program that steals focus gets
   the top of the stack, not the lease.
4. **Subdivision only narrows.** A holder can give its children pieces
   of what it holds, never more, and the pieces die with it.
5. **The machine is never fully given away.** The housekeeping core,
   the input path and a minimum frame reserve (say 512 MiB) cannot be
   leased. A kernel-handled secure-attention key (for example
   Ctrl+Alt+End, handled in the keyboard interrupt) revokes every lease
   even if the holder is spinning on all of its cores.
6. **Caps on reservations.** Memory at most 75% of RAM. VRAM at most
   the card minus the scanout surfaces. Ways at most 15 of 16.
7. **What the leases say is itself information.** `muninn leases` and
   RMID counters are readable only by the shell and the compositor.
   Per-lease bandwidth figures would otherwise be a side channel into
   what another program is doing.
8. **Partitioning is a side-channel defence.** Exclusive ways (§3)
   remove prime+probe between the holder and everyone else, so
   security-sensitive work (Raven, keys) is a good lease candidate.

About 300 lines: holder field, exit hook, focus transfer, view, SAK,
authority capability.

---

## 11. Build order

Ranked by measured or likely payoff per line, with dependencies
respected. The first three need nothing that does not exist today.

| # | What | Why first | Lines | Measure |
|---|---|---|---|---|
| 1 | **Fix AMD QoS detection; add MBA; way allocator** | Recovers 4 MiB of L3 for the free pool, and may replace `quiet` (fifteen idle cores) with a bandwidth cap that keeps them working. Highest efficiency per line in this document | ~120 | three-levers bench + neighbour throughput curve |
| 2 | **Physical-core leases, SMT siblings, unleasable housekeeping core** | Closes the L2 hole CAT cannot reach. Protects interrupts and the revoke path | ~50 | 512 KiB chase spread |
| 3 | **Idle that halts** (no spinning back-off) | A pure efficiency bug that steals boost headroom from any lease | ~60 | leased-core APERF/MPERF, package joules |
| 4 | **Leases held by processes: placement, exit/crash release, grant IPI** | Without it, leases are a benchmark feature rather than something a program can hold | ~180 | existing lease checks + new "free process never placed on leased core" check |
| 5 | **User side and security: holder authority, focus lease, `muninn leases`, SAK** | Sean's one action. Security rules land with the first userland granter, not after | ~300 | input-driven focus test; SAK revokes under a spinning holder |
| 6 | **Power: RAPL watts, CPPC per core** | `watts()` returns `Some`. Boost goes to the lease | ~160 | fixed-work joules and effective clock, 4 conditions |
| 7 | **Tickless leased cores + interrupt steering** | Removes jitter, not throughput. Cheap | ~90 | ticks and interrupts on the leased core = 0; p99.9 iteration time |
| 8 | **Memory: reservation, huge-page priority** | Protects the lease from a background hog. Page-cache share comes with VFS | ~140 (+150 later) | commit failure ordering; TLB walks |
| 9 | **RMID monitoring in the view** | Observability, so every other lever can be seen working | ~60 | — |
| 10 | **Disk: per-core CQs, class SQs, WRR, admission cap** | Large but blocked on VFS M0, and only pays once background I/O exists | ~350 | 4 KiB p99 under 256 KiB background, 4 rows |
| 11 | **GPU class and VRAM reserve** (lease side only; mechanism in GPU-SPEEDUPS.md) | Depends on channels belonging to processes | ~80 here | frame-time p99 vs background channel |
| 12 | **ASUS WMI power limits / Dynamic Boost** | Global and coarse, and ids need confirming before any write | ~80 | as row 6, on battery |
| 13 | **Network pacing** | Payoff only with an uplink bottleneck | ~150 | gateway RTT under upload |

Total: about 1,800 lines, roughly 650 of them in the first five rows.

### What not to build

- **Per-thread CAT classes.** A lease owns its cores, so per-core tagging
  is equivalent and never costs a context switch.
- **Page colouring.** DESIGN.md already rejected it. The 16-way CAT
  finding makes that stronger.
- **NIC hardware queues.** Unverified hardware, and the latency is not
  in the NIC.
- **Automatic revocation on a "hang".** A long load looks like a hang.
  The user decides, and the housekeeping core guarantees they can.
