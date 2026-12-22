# System performance: where the time goes, and what to change (design, 2026-12-22)

This is a survey, not a build. Nothing here has been built or booted.
It reads the kernel as it stands at `90060fa+changes` and the hardware boot
logs in `runs/`. The newest is `runs/20261222-163709-hardware.log`, called
**L** below; `L:1719` means line 1719 of that file. Older logs are named in
full.

Every claim is marked:

- **[M]** measured: a number from a log, with the line.
- **[C]** read from code: what the source does, with file and line.
- **[I]** inferred: reasoning from [M] and [C]. Not yet measured. Each one
  says how to measure it.
- **[V]** verify: an outside fact I have not checked on this machine.

The project rule applies throughout: keep only what a measurement shows pays.
So every proposal names the number that should move. §6 is the
infrastructure that makes those numbers cheap to get.

Related designs, not repeated here: `LEASES-EVERYWHERE.md` (cores, cache,
power, steering), `GPU-SPEEDUPS.md` (the application GPU path: dirty state,
VRAM, user-mode submission), `IDEAS-ISOLATION.md` (speculation mitigations
and their cost), `VFS.md` §6 and §9 (page cache, readahead, async I/O).

---

## 0. The short answer

Ten findings, most important first.

1. **Printing to the console is the biggest single cost in the boot [M+I].**
   The boot log is timestamped by section. Dividing time by lines gives
   7–9 ms per printed line before the desktop is up (L, "volumes": 155 lines
   in 1.1 s). Each line scrolls a 22.5 MiB console three times: a memmove, a
   compose copy, and a flush to the screen (§1.2). About 600 lines come
   before the prompt and about 590 more during `gpu booter`, so printing is
   plausibly 8–9 s of the ~20 s Muninn itself spends. It also inflates every
   GSP round trip the log reports: the "8–14 ms per RPC" includes printing
   (§1.3).
2. **Idle application cores spin, and the spinning loop is a thread that
   competes for its core [C+M].** Each AP's first thread is
   `runqueue::run_loop` or the noise loop (`smp.rs:216-234`). It never
   yields and is always runnable. Any thread placed on that core shares it
   round-robin with a spinner, so it gets about half the core [I]. Every
   tick that switches to the spinner also loads the kernel's tables, which
   empties the whole TLB because this CPU has no PCID (§2.4). The cores burn
   full power doing this, which takes boost headroom from the core that
   matters and, on a laptop, from the GPU.
3. **Every `NoPreempt` now costs about 60 cycles more than it did
   yesterday [M].** Heap alloc+free went from 34 to 155 cycles and the frame
   bump from 17 to 79 (`20261222-143348-hardware.log:40,44` →
   `L:40,44`). It happened in exactly one build, the one carrying `e85511c`.
   That commit made the preemption count per core, indexed by
   `percpu::core_index()`, which is an `rdtscp` (`percpu.rs:371`). The same
   `rdtscp` sits on every system call 3–4 times (§2.2).
4. **The compositor uploads the whole console, 22.5 MiB, whenever any of it
   changes [M+C].** The upload includes 37.5% padding, because the pitch is
   4096 pixels on a 2560-pixel screen. While programs print, that is 1.6
   GiB/s of PCIe for a text window: 8145 MiB in 376 frames, `L:1719`.
5. **Composing takes 2.3–3 ms a frame whether it copies 5 MiB or 22 MiB
   [M].** So the copy is not the floor. The likely floor is the CPU
   spin-waiting on three serial GPU round trips, while sharing core 1 with
   the spinner from finding 2 [I] (§3).
6. **The tick is 3.3 kHz on all 16 cores, not ~1 kHz [M].** `L:157` reads
   1,000,942 TSC cycles per tick, 0.304 ms. LEASES-EVERYWHERE §7 says
   ~0.9 ms, which is the deadline-mode constant. The xAPIC one-shot path
   that this machine uses computes `per/30` (`main.rs:4836-4840`).
7. **Waking a sleeper on another core can take a whole tick or more [C+I].**
   `thread::wake` sets a flag and sends no IPI (`thread.rs:1185-1228`).
   It scans 16×64 slots and wakes every waiter, not N. Game job systems and
   DXVK live on this path.
8. **There is no PCID on this CPU [M]** (`L:12-13`: CPUID.1:ECX bit 17 is
   clear, INVPCID is set). Kernel mappings are not global (`tlb.rs:281`), so
   every CR3 write discards the kernel's own translations too. Marking them
   global is the one TLB lever this part has.
9. **USB bring-up is 2.6 s, and most of it is fixed spin-waits run one
   controller at a time [M+C].** That is 220 ms of settle per controller
   × 5 (`xhci.rs:652-662`), plus 50 ms per port reset (`xhci.rs:980`).
10. **There is no sampling profiler, no per-core event trace and no GPU
    timestamps [C].** The bench harness exists (`bench.rs`), but nothing
    compares runs. The 4.5× allocator regression in finding 3 sat in a log
    unnoticed. A diff tool would have flagged it at once (§6.1).

The ranked top ten is §7.

---

## 1. Where time goes today

### 1.1 Boot timeline (L, and three earlier logs that agree to ±0.1 s)

Timestamps are TSC ticks since reset, so they include firmware time.

| span | time | what | mark |
|---|---:|---|---|
| reset → first kernel line | ~10–11 s | firmware POST, boot menu, the loader reading the kernel off the stick. **Not separable today:** nothing records the TSC at kernel entry. | [I] |
| first line → `[1.5 s gap]` (`L:11`) | 1.5 s | Between "frames ... reachable from a system call" and "tagged tlb" (`main.rs:261-352`). The only expensive thing there is `screen::enable_shadow()`, which reads the whole 22.5 MiB framebuffer back once. At that point the mapping is uncached (WC is set later, `L:16`), and uncached reads across PCIe are slow. | [I] |
| measurements, TLB sweep, unit masks (`L:30-151`) | 0.8 s | benchmarks run on every boot, not only with CHECKS | [M] |
| interrupts (`L:152-177`) | 0.5 s | includes "0 interrupts in the next billion cycles" (`L:158`), a 0.30 s quiet wait | [M] |
| bus, GPU probe, NVMe, channel (`L:178-366`) | 1.6 s | 152 lines in the channel section alone | [M] |
| network (`L:366-385`) | 0.3 s | DHCP, ping, DNS, an HTTP fetch | [M] |
| **usb** (`L:385-410`) | **2.6 s** | 25 lines; 5 controllers serially; a 0.7 s gap inside (`L:396`) | [M] |
| volumes (`L:418-573`) | 1.1 s | 155 lines of directory listing | [M] |
| SMP bring-up and thread test (`L:573-700`) | 0.4 s | | [M] |
| prompt | ~20.4 s | (`L:643`: dns finished at 20.5 s) | [M] |
| `gpu fwsec` | 0.7 s | the FWSEC run itself is 227 ms | [M] |
| **`gpu booter`** | **10.1 s** (`L:1268`) | the 38 MB firmware read off the stick (0.9 s gap, `L:702`); a deliberate 0.5 s "did not move in half a second" check (`L:746`); GSP_INIT_DONE 1241 ms; ~60 RPCs at 8–39 ms; ~590 printed lines | [M] |
| desktop resident | 31.6 s (`L:1305`) | | [M] |

### 1.2 Printing costs 7–9 ms a line

Time per section divided by lines printed in it is steady across four logs:
volumes 6.9–7.1 ms/line, channel 8.6–9.2, TLB sweep 7.4 [M]. The volume
listing does almost nothing but print, so it is the cleanest estimate.

Why one line costs that much [C]:

- The console's pitch is 16,384 bytes: a 4096-pixel stride. 23,040 KiB is
  the firmware screen (`L:216`), which is 22.5 MiB for a 2560×1440 screen.
- Once the screen is full, every newline scrolls. `tune_scrolling` picked
  one line per scroll because the write-combined redraw measured 2644 µs,
  under the 3000 µs threshold (`screen.rs:40-45`, `L:17`).
- A scroll is `copy_within` over the whole `base` (22.5 MiB,
  `screen.rs:680`). Then `touch(0, height)`. Then `compose()` copies all
  of `base` into `shadow` (22.5 MiB, `screen.rs:384-395`). Then `flush()`
  writes all of it to the WC framebuffer (2.6 ms measured, `L:16`).
- That is about 67 MiB of traffic per line, under `SCREEN.lock()` and a
  `NoPreempt` (`screen.rs:1505`). Two DRAM-speed memcpys at roughly
  1.2–1.5 ms each plus the 2.6 ms flush is about 5 ms [I]. The serial port
  adds the rest: two port I/Os per byte to a COM1 that this laptop does not
  have, at about 1 µs each [I/V].

Once the desktop is resident, `flush()` returns early (`WINDOWED`), but the
memmove and compose still run. Then the compositor uploads the whole 22.5
MiB to the GPU on its next frame (§3).

**To measure:** add `bench("console: one scrolled line")` and a `quiet`
boot flag that sends lines to the transcript only. Compare the
"since power on" at the prompt.

### 1.3 The GSP is probably not as slow as the log says

223 RPC replies in L, timed "after N message(s) in X ms": 27 at 8 ms, 149 at
9, 22 at 14, 10 at 26, 8 at 113, one at 316 and one at 1241 (GSP_INIT_DONE)
[M]. The timer starts in the receive loop. The loop prints each arrived
message (2+ lines) **before** it reads the clock for the report
(`commands.rs:14514-14520`). So each figure includes its own printing [C].

- 14 ms ≈ two lines at ~7 ms, before the desktop.
- 8–9 ms ≈ two lines once printing is cheaper with the desktop up.
- The 113 ms replies all come at poweroff, after "the console has the glass
  back". 56 ms a line matches the **uncached** full redraw, 70 ms (`L:16`).
  That suggests the framebuffer lost its WC mapping when the desktop took
  the glass and gave it back [I].

**To measure:** stamp `cycles()` at doorbell and at slot arrival, and
report that difference without printing in between. A guess [V] is that
real round trips are in the tens to hundreds of µs, which would make
`gpu booter` mostly printing plus three fixed waits.

### 1.4 The compositor (core 1)

| line | frames / 5 s | composing avg / max | vblank+present avg | MiB copied | MiB/frame |
|---|---:|---|---:|---:|---:|
| `L:1719` | 376 | 2947 / 4769 µs | 2829 µs | 8145 | 21.7 |
| `L:2065` | 323 | 2790 / 3695 | 3009 | 5981 | 18.5 |
| `L:2384` | 382 | 2878 / 4732 | 2923 | 5519 | 14.4 |
| `L:2653` | 576 | 2302 / 4002 | 3582 | 4613 | 8.0 |
| `L:2961` | 432 | 2603 / 4821 | 3308 | 4856 | 11.2 |
| `L:3227` | 259 | 3061 / 10311 | 2808 | 3987 | 15.4 |
| `L:3386` | 263 | 2962 / 13383 | 3196 | 1351 | 5.1 |
| `L:3388` | 14 | 17088 / 23811 | 4803 | 180 | 12.9 |

What the table shows:

- **The panel is 165 Hz, so a frame has 6.06 ms** (OBSERVED.md:1174). Compose
  plus vblank/present averages 5.3–6.0 ms, which leaves no headroom [M].
- **Composing does not scale with bytes.** 21.7 MiB/frame costs 2947 µs;
  5.1 MiB/frame costs 2962 µs; 8.0 MiB/frame costs 2302 µs [M]. On
  2026-12-21, a clear plus a triangle took 392 µs, and a 23 MB present copy
  took 1157 µs (OBSERVED.md:1177-1180). So there is a ~2 ms floor that is
  neither copy nor draw [I]. Candidates, in §3.3: three serial round trips,
  each spin-polling a semaphore, plus timeslices lost to core 1's spinner.
- **The 17 ms frames** (`L:3388`) come when a user program has faulted a
  channel ("fence did not arrive", `L:3374`, `L:3384`). The desktop shares
  engines with the programs and has no priority over them [I].
- **The "copies" column undercounts.** `st_copies` counts window copies only
  (`commands.rs:12523`), so console uploads show up as "8145 MB in 0
  copies" [C].

### 1.5 Switches, syscalls and interrupts

| what | cost | source |
|---|---:|---|
| kernel thread switch, yield ping-pong | 732 cycles (731–830 over six boots) | `20261221-193802-hardware.log:554` [M] |
| `int3` round trip | 297 (median 330) | `L:155` [M] |
| per-core block via GS | 1 cycle | `20261221-193802-hardware.log:1629` [M] |
| APIC id via MMIO | 149 cycles | same, `:1630` [M] |
| `core_index()` via `rdtscp` | ~60 cycles (derived from the regression) | §0 item 3 [I] |
| null syscall round trip | **never measured on hardware** | IDEAS-ISOLATION §7 says the same [C] |
| TLB shootdown, 15 cores | 12,331 cycles a round (3.7 µs) | `L:612` [M] |
| map one 4 KiB page | 230 cycles | `L:45` [M] |
| timer tick | 0.304 ms (3.29 kHz) per core | `L:157` [M] |

Cycles here are TSC cycles. The core ran 1.25× the TSC during the
measurement ("13141 cycles by the counter over 10527 by the clock",
`L:121`).

### 1.6 Memory and the TLB

- Load latency by working set: 4 cycles up to 16 KiB, 10 to 256 KiB, 31 at
  1 MiB, 43 at 4 MiB, 89 at 16 MiB (`L:48-55`) [M]. That is L1, L2, L3, and
  DRAM beginning.
- A 512 KiB copy runs at 10.6 bytes/cycle, about 35 GB/s in cache
  (`L:46`) [M].
- Refilling a 4 KiB translation after a flush costs 3–11 cycles per page
  while the page tables are cached. The kept column breaks down between
  1024 and 2048 pages (`L:67-101`, and the hardware walk counts at
  `L:123-128`) [M]. Zen 3's L2 DTLB has 2048 entries [V].
- No PCID (`L:12-13`) [M]. INVPCID is present, but `tlb.rs` correctly
  refuses to tag without PCID.
- NVMe sequential read: 8 MiB in 2 ms, "4000 MiB/s", 256 KiB a command, 32
  deep (`L:363`) [M]. That is at the drive's rated speed. The 1 ms timer
  resolution makes the figure ±25%.

---

## 2. Kernel hot paths, against what modern kernels do

### 2.1 Syscall entry and exit

[C] `syscall.rs:412-455`: `swapgs`, a stack switch, 15 pushes, a call, 15
pops, `swapgs`, `sysretq`. That is lean, and it has no KPTI. KPTI is right
to leave out: Zen 3 is not vulnerable to Meltdown [V], so there is no CR3
switch per entry.

What sits on the path after the stub [C]:

- `serve()` makes two `trace!` calls. Each is a `fetch_add` on one global
  `NEXT`, an `rdtsc`, and five stores into a shared ring.
- `CALLS.fetch_add` is another global atomic.
- `process::current()` calls `here()`, which is one `rdtscp`.
- `dispatch()` calls `park_while_suspended()` (`threads()`, an `rdtscp`)
  and then `process::ending()` (another).

So a null call pays 3–4 `rdtscp` (about 200 cycles [I]), three atomics on
cache lines that all 16 cores share, and three TSC reads. Linux on Zen 3
without mitigations does a null syscall in about 100 cycles [V]. Muninn is
probably at 400–600 [I].

**Interrupts are off for the whole of every syscall** (`thread.rs:1231-1237`)
[C]. A long call, such as a file read, a GPU RPC or a 22 MiB console
scroll, holds its core against the tick. Linux re-enables interrupts right
after the stack switch. The deadlock that `hold()` documents is the reason
it is off here. Fixing it means every lock that can be held across a sleep
is taken with `NoPreempt` or `hold`, which is already the rule for the heap
and the screen. Medium effort; the gain is latency, not throughput.

**Spectre.** IDEAS-ISOLATION §3 requires retpolines, because Zen 3+ has no
automatic IBRS. It also asks for RSB filling on switch, an SRSO decision,
and IBPB at distrusting switches. Each makes an indirect branch or a
crossing dearer. Two consequences for this design:

- Keep the syscall dispatch as direct compares, not a table of function
  pointers. Under retpolines, a `match` that compiles to a jump table is an
  indirect jump; check the codegen.
- Measure the null syscall before and after the mitigations, so that their
  cost is a number rather than folklore.

### 2.2 "Which core am I on?" is now on every hot path

[C] `percpu::core_index()` is `rdtscp` (`percpu.rs:371-383`). It is
deliberate: interrupt handlers other than the timer do not `swapgs`, so GS
cannot be trusted in them (`thread.rs:516-524`). Since `e85511c` it runs in
every `NoPreempt::new` (`thread.rs:1565`), every `threads()` call, and every
`process::current()`.

[M] Cost: the heap and frame benches moved by +121 and +62 cycles, matching
two and one `NoPreempt` respectively.

Options, cheapest first:

1. **Measure `rdpid`.** It reads TSC_AUX without reading the TSC. It is
   CPUID.7:ECX bit 22, present on Zen 2 and later [V]. Add it as a
   `bench` row beside "this() via gs" and "apic::id() via mmio".
2. **Make GS trustworthy everywhere.** This is Linux's arrangement: every
   entry from ring 3 does `swapgs`, faults and device interrupts included,
   not just the syscall stub and the timer. Then `gs:[index]` is 1 cycle
   ([M], `20261221-193802-hardware.log:1629`). Add an `lfence` after a
   conditional `swapgs` for the swapgs speculation variant [V].
3. **Cache-line pad the per-core arrays.** `PREEMPT_OFF` (`thread.rs:1556`)
   and `process::CURRENT` are arrays of 8-byte atomics, eight cores to a
   cache line. Every `NoPreempt` on core 3 invalidates that line for cores
   0–7. A single-core bench cannot see this; a 16-core allocation storm
   would. Better still, move them into `CpuLocal`.

### 2.3 Context switch and vector state

[M] 732 cycles. [C] `yield_now` (`thread.rs:1267-1378`) does:

- a linear scan for the next runnable thread,
- two `trace!` calls,
- an `rdtsc` for the ledger,
- `fxsave` + `fxrstor`, 512 bytes each way, on **every** switch, including
  kernel→kernel,
- `install()`, which writes TSS.RSP0, the syscall stack, CR3 (skipped when
  unchanged), KERNEL_GS_BASE and the FS MSR.

Changes, in order of value:

- **Skip the vector save when neither thread is a user thread.** The kernel
  is soft-float (`x86_64-unknown-none`), so kernel threads have no vector
  state to save. Tiny change; saves about 100–200 cycles on kernel switches
  [I].
- **Lazy TLB for kernel threads.** In `install()`'s `None` arm, a kernel
  thread loads the kernel's own tables (`thread.rs:1528-1531`). Every
  address space already maps the kernel half, so it can keep whatever CR3
  is loaded, as Linux does with `active_mm`. On this PCID-less CPU, the
  switch to the spinner and back currently costs a user program its whole
  TLB twice per tick pair [C+I]. The care needed: a space that is freed
  while a kernel thread still borrows it must be swapped out first.
- **XSAVE and AVX are not enabled at all** [C]. There is no `xsetbv`
  anywhere, and CPUID shows OSXSAVE clear (`L:13`, ECX bit 27 = 0). A game
  built with AVX gets #UD. That is a correctness gap first. When fixed, use
  `xsaveopt` (or `xsaves` with the init and modified optimisations), so an
  unchanged YMM state is not written [V]. Measure the switch before and
  after, because the save area grows from 512 bytes to 832+.

### 2.4 Scheduler and idle

[C] Each core keeps a fixed list of 64 threads, scheduled round-robin, with
a weight for extra slices (`thread.rs:475`, `1634-1680`). Placement is
round-robin over cores in `another_core()` (`thread.rs:743`). Separately,
`runqueue.rs` holds per-core `Work` queues with stealing.

Problems, worst first:

1. **The AP idle loop is a runnable thread that never yields**
   (`smp.rs:216-234`). `preempt()` counts it in `runnable()` and
   round-robins to it. So:
   - A thread on an AP gets about 1/(n+1) of its core when n threads are
     runnable there [I]. `L:619` shows the loop kept turning, 453,853
     times, while core 1 ran its given thread.
   - Each switch to the spinner reloads the kernel's CR3 and empties the
     TLB (§2.3).
   - The desktop thread lives on core 1 (`L:1719`). Its spin in `fire()`
     loses a 0.3 ms slice to the spinner whenever a tick lands [I].
   - The cores spin at full power. LEASES-EVERYWHERE §8 item 2 says the
     same from the power side.

   **Fix:** a per-core idle thread that is chosen only when nothing else is
   runnable. It checks the run queue, then `sti; hlt`, and later `mwait`
   for C-states. A push onto another core's work queue, or a wake that
   targets that core, sends it a reschedule IPI. About 80 lines.

   **Measure:** a CPU-bound loop counting iterations for 1 s on core 5,
   before and after; the expected gain is about 2× [I]. Also measure the
   desktop's composing average and APERF/MPERF on a busy core while the
   others idle.
2. **Programs pile onto core 0** [M]. The autorun's GPU programs present
   from core 0 (`L:2412, 2775, 3146`, "gpu pacing ... on core 0"). Core 0
   also takes every device interrupt (`L:220`, "aimed at vector 0x50 on
   apic 0"), runs the shell, and runs the console's printing, while 14 cores
   spin. LEASES-EVERYWHERE §2 already argues for a housekeeping core 0 and
   lease-aware placement. The perf half of that argument: spread new
   processes to the least-loaded free core, by count of runnable threads
   (one load per core), not by a global round-robin counter.
3. **Work stealing takes the victim's spin lock on every probe**
   (`runqueue.rs:78-84`). The module comment says owner and thief "touch
   different cache lines and never contend". That is true of a lock-free
   Chase–Lev deque, not of a `Mutex<VecDeque>`: the mutex word is shared.
   It only matters once real work flows through `runqueue`. When it does,
   use Chase–Lev, or check `len` without the lock before locking.
4. **`runnable()` and the next-thread search are O(64) scans per tick**
   [C]. That is fine at 64 slots. A per-core runnable bitmask (`u64`, one
   `tzcnt` after rotation) makes both O(1) and is about 30 lines.

### 2.5 Timer: rate and ticklessness

[M] 3.29 kHz on every core is 52,600 interrupts a second machine-wide.
[C] Each tick runs `TICKS.fetch_add` (global, shared line), an xAPIC MMIO
rearm, an MMIO EOI and `preempt()` (`interrupts.rs:405-415`).

The right shape is the Linux `NO_HZ` arrangement:

- One-shot deadlines at min(end of the current slice, earliest sleeper's
  `waiting_until`).
- No timer at all on an idle (halted) core with no sleepers.
- No tick on a core with one runnable thread. LEASES-EVERYWHERE §7 has this
  for leased cores; make it the default.
- A slice of about 1–4 ms. Interactive response comes from wakes
  preempting, not from a fast tick.
- `sleep()`'s 1 ms backstop (`thread.rs:1138`) becomes unnecessary once
  wakes are reliable.
- On x2APIC (present, `L:18`), EOI and the initial count are MSR writes,
  not uncached MMIO [V for the per-write cost; bench it].

**Measure:** interrupts per core per second (§6.2 counters), and the p99.9
of a fixed compute loop.

### 2.6 Waits on an address (futex) and wakes

[C] `address_wait` (`syscall.rs:1674`) arms `Wait::Address(va)` and
sleeps. `wake` walks all 16 cores × 64 slots and CASes every match
(`thread.rs:1185-1228`).

- **No IPI.** The woken thread runs when its core next reschedules: on its
  tick (≤0.3 ms), or not until the spinner's slice ends [I]. Linux's
  `futex_wake` sends a reschedule IPI to an idle core and wakes in a few µs
  [V].
- **Wake-all, keyed by virtual address only.** There is no `wake(n)`, so a
  mutex unlock stampedes every waiter. Two processes waiting on the same VA
  wake each other; that is correct but wasteful.
- **O(1024) per wake** in a handler that may run per NVMe completion.

**Fix:**

- A hashed table of wait queues, keyed by (address-space id, VA) for
  address waits, or by the existing `Wait` packing.
- `wake(key, n)`.
- After marking a thread runnable on another core, send a reschedule IPI
  if that core is idle or the woken thread outranks its current one.

**Measure:** a two-thread ping-pong through `SYS_ADDRESS` across two
cores, reporting the round-trip histogram. Today's expectation is hundreds
of µs [I]; the target is under 10 µs.

### 2.7 Locks and per-core data

[C] Everything is `spin::Mutex`: the heap, `SCREEN`, `MOUNTS`, `OPEN`,
`CHANNELS`, the frame allocator. Some are wrapped in `NoPreempt`, and
`hold()` yields instead of spinning for locks held across a sleep. That is
a sound small-kernel arrangement. What is missing is evidence. Add a
contended-acquire counter and a spin-cycles counter per lock class (§6.2).
Then make the contended ones per-core or sleeping, and leave the others
alone.

Known hot shared lines, beyond §2.2:

- `trace::NEXT` and the trace ring (every syscall and switch on every core).
- `syscall::CALLS`.
- `interrupts::TICKS`.
- `runqueue::OUTSTANDING`.
- `thread::another_core`'s `NEXT`.

Each should be a per-core counter that is summed when read.

### 2.8 Kernel heap

[C] `heap.rs` is a sorted, address-ordered first-fit free list with
coalescing behind one global spin lock. Allocation walks from the head;
free walks to the insertion point. Both are O(free blocks). The file says
it is a placeholder "replaced by slab once allocation patterns are
visible".

[M] 155 cycles today (34 before §2.2's regression). 500 held blocks add 11
(`L:41`). 47 MB were live at boot (`L:27`), almost all of it the console's
`base` and `shadow`.

**Proposal:** a per-core magazine front end for small classes (16 B to
2 KiB, powers of two plus a few in between). Each core keeps a lock-free
array of free objects per class and refills or drains in batches of 32
from a global depot per class, which keeps the global lock. Big
allocations stay on the current list. About 300 lines.

**Measure:** the existing heap rows (target about 20 cycles), plus a new
"16 cores × 100k alloc+free" storm row that today will show the global
lock.

### 2.9 Paging: global pages, huge pages, demand paging, zeroing

- **Global kernel pages** [C+M]. No PCID here, so CR4.PGE is the only way
  to keep the kernel's translations across a CR3 write. To do it:
  - Set G on kernel-half leaf entries.
  - Make `tlb::here(Everything)` toggle CR4.PGE rather than reload CR3,
    which does not flush global entries.
  - Keep `invlpg` for single pages; it does flush global entries.

  This is safe only because there is no KPTI. About 40 lines. **Measure:**
  add a "kernel working set after an address-space switch" row to the
  flush sweep.
- **Targeted shootdowns** [C+M]. `tlb::everywhere` interrupts all 15 other
  cores, at 12,331 cycles a round (`L:612`). Track a per-address-space
  `cpumask` of cores that loaded it since their last flush, and IPI only
  those. Batch a range unmap into one request. A single-threaded program's
  unmaps then cost zero IPIs.
- **User memory is mapped eagerly in 4 KiB pages and zeroed**
  (`user.rs:521-580`, `3114-3166`) [C].
  - At 230 cycles a map (`L:45`) plus zeroing, 1 GiB is about 50 ms [I].
  - Games reserve far more than they touch: Windows `MEM_RESERVE`, and
    DXVK's heaps. So demand paging is a capacity question before it is a
    speed one. A not-present fault inside a reserved range maps a zeroed
    frame.
  - Use 2 MiB pages for large, aligned commits. The measured knee at about
    1–2K pages (4–8 MiB of 4 KiB pages) is where game working sets start
    missing the TLB. With 2 MiB pages, 2048 L2 entries cover 4 GiB [V].
- **Pre-zeroed frames from idle cores** [I]. Zeroing dominates big
  commits. An idle core can keep a pool of zeroed 4 KiB and 2 MiB frames
  topped up, as Windows does with its zero-page thread. Pair it with §2.4:
  idle cores `hlt` once the pool is full.

### 2.10 Copy avoidance (CPU side)

- The console copies each line three times plus a GPU upload (§1.2, §3).
  §3.2 removes all of it.
- Window surfaces are staged sysmem→VRAM every changed frame. GPU-SPEEDUPS
  §2 (render targets in VRAM) removes that for GPU-drawn windows.
- File reads copy disk → buffer → user today. VFS.md §6.1 (page cache) and
  §9 (async I/O) are the place to land zero-copy reads, mapping cache pages
  into the reader.

---

## 3. The compositor

### 3.1 Why it moves megabytes a frame

[C] The frame loop is `commands.rs:12045-12556`:

1. For each pane whose damage counter moved, add a copy-engine blit
   (`blit_rect`). The console and sessions are copied **whole**:
   `con_pitch × con_h`, which is 16,384 × 1440 = 22.5 MiB. A window is
   copied only within its own rectangle (`commands.rs:12406-12466`).
2. Submit #1 (`fire(pa)`): the copies, an acquire, and the background.
   The CPU spin-waits on its semaphore (`commands.rs:11546-11558`).
3. Submit #2 (`fire(push)`): the pane passes (chrome, corners, content
   with constant alpha, label, close box), the cursor and the heartbeat.
   The CPU spin-waits again.
4. Wait for vblank in 1 ms naps.
5. Submit #3 (`present_frame`): a copy-engine copy of the back buffer to
   the glass, and another spin-wait.

The console is damaged by **any** print. During the autorun, programs
print constantly, so 96% of frames in `L:1719` carried a full console
upload. A one-character change costs the same 22.5 MiB as a scroll.

### 3.2 Damage tracking that matches the damage

Three steps, each measurable on its own:

1. **Copy only the visible width.** Use `width × 4` bytes a row, not the
   pitch. This is −37.5% at once, and `blit_rect` already takes a line
   length. About 5 lines.
2. **Copy only dirty rows.** `Screen` already keeps a dirty row range
   (`screen.rs:195`, `touch`). Publish it next to `GENERATION` and
   blit that band. Typing a character becomes one text row, about 24 px ×
   10 KB = 240 KB, not 22.5 MiB. About 40 lines.
3. **Stop moving pixels to scroll.**
   - Make `base` and `shadow` ring buffers of rows. A scroll then advances
     a row origin and clears one line, with no memmove.
   - The GPU samples the console texture with the origin as a V offset,
     drawn as two quads or with wrap addressing.
   - The upload is then one new line per scroll.
   - Before the desktop exists, `flush()` must still redraw the WC
     framebuffer, because the scanout cannot be offset without a display
     driver. Coalesce flushes there: at most one per 16 ms, plus one when
     printing goes idle. That alone removes most of §1.2's boot cost.

   About 150 lines.

The end state is a GPU text console. Upload the character grid (180×60
cells × 8 bytes ≈ 86 KB) and let a fragment shader index a glyph atlas.
The console then costs nothing per pixel on the CPU. That needs a shader
beyond the current quad shaders, so it waits until the shader compiler can
build kernel shaders.

**Measure:** the desktop line's MiB/frame (target: under 1 while
printing), composing average, and the boot's ms/line.

### 3.3 GPU composition is already the design; the CPU waiting is the cost

Muninn already composites on the GPU (3D engine quads, copy-engine
uploads and present), so "CPU blits vs GPU composition" is settled. What
remains [C+I]:

- **Three synchronous round trips a frame,** each spin-polling a sysmem
  semaphore with `spin_loop()` (`fire`, `commands.rs:11515-11558`). The
  core is busy for the whole GPU execution, and any tick in that window
  goes to the spinner (§2.4).
- **Fix:** one submission per frame. Order copies before draws before the
  present on the GPU, with semaphore acquire and release between engines;
  the code already uses an acquire between the copies and the background.
  The CPU waits once, after the present, by sleeping on the non-stall
  interrupt. The log says the card can now wake the kernel ("**the card
  can wake this kernel.**", `runs/20261220-160929-hardware.log:2525`). Then the CPU builds frame
  N+1 while the GPU runs frame N.
- **GPU timestamps first.** Without them the 2 ms floor of §1.4 cannot be
  attributed. A four-word report-semaphore release writes the payload and
  a 64-bit GPU timestamp [V: `clc797.h` `SET_REPORT_SEMAPHORE_D`
  structure size]. Put one after each pass (uploads, background, panes,
  present) and log the per-pass µs on the "desktop:" line. That is the
  measurement that decides between "GPU clocks are low", "the round trip
  is slow" and "the spinner steals the slice".
- **GPU clocks are unknown** [V]. Nothing reads the performance level the
  firmware runs the card at. If the GSP keeps the card at its boot or idle
  clocks, every pass is several times slower than it needs to be. Read it
  before tuning anything else on the GPU side.

### 3.4 Present: copy vs flip, and fullscreen games

- **Today the present is a full-screen copy:** 1157 µs for 23 MB,
  OBSERVED.md:1180 [M]. A flip, pointing the head at the back buffer during
  vblank, costs nothing per pixel. But it needs display-channel
  programming through GSP-RM (window and core channels) that Muninn does
  not have. That is high effort, and right for later.
- **Intermediate fullscreen bypass** [I]. When the top pane is opaque and
  covers the screen (a game), skip staging, background and panes. Copy the
  game's image straight to the glass. That is one pass over the pixels
  instead of four (stage, background, blend, present), and no blending
  read. Medium effort, all with existing pieces.
- **The real direct scanout for games** is flipping the game's swapchain
  image itself. It needs the image in VRAM in a layout the display engine
  scans (GPU-SPEEDUPS §2) plus the flip. Linux and Windows call this direct
  scanout or independent flip. It is the reason fullscreen games have no
  compositor cost there.
- **Do not blend opaque content.** `CONTENT_ALPHA` constant blending reads
  the destination for every pane pixel. A window marked opaque, as every
  game is, should draw with blending off.

### 3.5 Write-combining

[M] Write-combining took the framebuffer redraw from 70,069 µs to 2,644 µs
(`L:16`). The rules that follow:

- CPU writes to anything behind a BAR (VRAM via BAR1, the framebuffer) go
  through WC mappings, with wide or non-temporal stores, written once and
  never read back.
- §1.1's 1.5 s gap is a read back through an uncached mapping [I]. Build
  the shadow from the text transcript instead (`Screen.text` exists), or
  read only the rows above the cursor after WC is on.
- §1.3 suggests WC is lost when the desktop hands the glass back [I].
  `mark_write_combining` should be re-asserted there. To check, time one
  redraw after `poweroff` stops the desktop.
- GPU-visible sysmem, such as the console shadow and window surfaces,
  stays write-back and snooped. That is correct for CPU-drawn surfaces the
  GPU reads.

---

## 4. Boot time: what dominates, what can move

From §1.1, assuming the printing fix lands first:

| item | today | after | how | mark |
|---|---:|---:|---|---|
| console printing (kernel part) | ~4 s | <0.3 s | §3.2 step 3 (coalesced flush, ring scroll). Plus a `verbose` flag: the screen shows section summaries; BOOT.LOG keeps every line. | [I] |
| shadow read-back | 1.5 s | ~0 | rebuild from text | [I] |
| USB | 2.6 s | ~0.4 s | power the ports of all 5 controllers, then **one** 220 ms settle (not five); enumerate each controller in its own thread on its own core. That means bringing SMP up before devices: it takes 0.2–0.3 s (`L:573-608`) and nothing before it needs to be serial. | [C+I] |
| benchmarks every boot | ~1.3 s | 0 | the TLB sweep, unit-mask experiment and the billion-cycle quiet check move under CHECKS like the other checks (`L:567` "checks skipped") | [M] |
| network | 0.3 s | 0 on the critical path | DHCP and the rest in a background thread; the `dns` autorun line waits on it | [I] |
| `gpu booter` | 10.1 s | ~3 s? | Printing fix (~4–5 s). Drop the 0.5 s observation wait (`L:746`) to a diagnostic flag. Start the 38 MB firmware read in a thread at boot so it overlaps USB and volumes; later read it from NVMe, not the stick. GSP_INIT_DONE's 1.24 s is the firmware's own and probably stays. | [M+I] |
| firmware + loader | ~10 s | ? | **unmeasured.** Record `rdtsc` at kernel entry, and in the loader if possible. Even a stamp shows how much is ASUS POST (fast-boot settings) and how much is the stick read. | [I] |

Of the ~20 s Muninn itself spends, about 12 s look removable with work of
small to medium size [I]. Every row's measurement is the section
timestamps the log already prints; §6.4 adds the missing kernel-entry
stamp.

---

## 5. Using the CPU and GPU together

The user asked for this specifically. What it comes to on this machine:

1. **Stop the CPU waiting for the GPU** (§3.3, and GPU-SPEEDUPS §3.5 for
   programs). Today the compositor and `gpu::wait` both spin or yield-poll
   while the GPU works, so CPU and GPU alternate instead of overlapping. An
   interrupt wait plus one frame in flight is the classic two-stage
   pipeline: CPU frame N+1 while the GPU does frame N.
2. **Use the engines in parallel.** The copy engine can upload frame N+1's
   damaged rows while the 3D engine draws frame N. That needs a second
   channel for the copy engine with semaphore hand-off; the code already
   orders the two engines with semaphores.
3. **Give the GPU the power budget.** The 6900HS and the 3060 share one
   chassis cooling and power envelope, and ASUS firmware moves watts
   between them [V]. Fifteen spinning cores (§2.4) are the largest
   avoidable draw on the CPU side. Halting idle cores is the cheapest GPU
   speed-up in this document [I]. **Measure:** GPU clock during a
   sustained draw with cores spinning versus halted, once clocks are
   readable (§3.3).
4. **Move the CPU's bulk byte work onto the GPU.** Clearing and copying
   large GPU-visible buffers belongs on the copy engine, which does it at
   VRAM speed without a CPU core. The kernel already zeroes some regions
   on the card ("zeroed in 3 ms").
5. **Move GPU-feeding CPU work off the critical path.**
   - Shader compilation (the SPIR-V compiler in `userland/shader`) should
     run on worker cores in parallel.
   - Keep a persistent cache keyed by SPIR-V hash on the NVMe. Shader
     compile hitches are the most visible CPU/GPU interaction in games
     [V].
   - Pre-zero frames on idle cores (§2.9).
6. **Keep the CPU out of pixels entirely** once the GPU is up: the GPU
   text console of §3.2.

---

## 6. Profiling infrastructure

The rule is "keep only what a measurement shows pays". That makes
measuring a feature to build, not a side effect. In order of
cost-effectiveness:

### 6.1 A bench diff (do this first)

`tools/benchdiff.py OLD.log NEW.log` parses every
`label ... N cyc (P per op, median M)` row and every "desktop:", "gpu
pacing:" and section-timestamp line. It prints rows that moved more than
15%. `xtask` runs it against the previous hardware log after each laptop
boot. It would have flagged `heap: 34 → 155` on the first boot after
`e85511c`. About 80 lines of Python.

### 6.2 Per-core counters (in `CpuLocal`, summed when read)

These are plain increments on the core's own line, so they cost nothing
measurable.

- **Already there:** `ticks`, `ran`, `stolen_*`, `starved`.
- **To add:**
  - syscalls;
  - switches, voluntary and forced;
  - interrupts per vector;
  - IPIs sent and received, by kind;
  - TLB flushes and shootdowns received;
  - idle cycles (TSC spent in `hlt`);
  - heap allocations;
  - pages mapped;
  - for each of the hottest ~8 locks: contended acquisitions and spin
    cycles.
- **Readout:** a `stat` shell command prints a per-core table and its delta
  over N seconds, like `vmstat`/`mpstat`, and the same goes into BOOT.LOG
  on demand.

### 6.3 Sampling profiler and flame graphs

**PMU sampling.**

- `pmu.rs` today reads the AMD core counters by polling
  (`PERF_CTL`/`PERF_CTR` at 0xC0010200 + 2n, six of them, `L:120`).
- Sampling adds: set INT (bit 20) in `PERF_CTL` [V], preload the counter
  with −period, and point the local APIC's performance-counter LVT
  (offset 0x340) at NMI delivery.
- The NMI handler records RIP, CR3, the core and a frame-pointer stack walk
  (bounded depth, reading kernel stacks only, or user stacks through the
  current tables with fault-safe copies) into a **per-core** ring.
- Events: retired instructions for "where is the CPU", cycles not in halt
  for "where is the time", and the L1 DTLB-miss events `pmu.rs` already
  names for TLB work.

**IBS (AMD Instruction-Based Sampling)** [V: CPUID 0x8000_0001:ECX bit 10
and leaf 0x8000_001B on this part]. IBS op sampling gives the exact RIP of
a sampled micro-op with its data address, load latency, and whether it
missed the cache or TLB. It is the precise tool for the questions §2.9 and
§1.6 raise.

**Frame pointers.** Build the kernel with
`-C force-frame-pointers=yes` (in `.cargo/config.toml` rustflags). Measure
its cost with the bench diff; it is usually 1–2% [V]. Without it, kernel
stacks cannot be walked cheaply in an NMI.

**Export.**

- The kernel writes `PERF.TXT` to the stick the way it writes BOOT.LOG:
  raw addresses, one stack per line.
- `cargo xtask profile` reads it, symbolises against
  `kernel/target/.../muninn-kernel` with `llvm-symbolizer` (the toolchain
  already ships `llvm-tools`, `rust-toolchain.toml`), writes folded stacks,
  and renders an SVG with `inferno`.
- A `perf top` shell command shows a live histogram by function on the
  machine itself.

### 6.4 Tracing and a boot timeline

**Make the ring per core.** `trace.rs` is one global ring with one global
`NEXT`; every syscall and switch on 16 cores contends for it, and its
40-byte records straddle cache lines. One ring per core in `CpuLocal`
removes the contention, and the reader merges rings by TSC.

**More events:**

- interrupt in and out (vector);
- wake (waker core → wakee core, Wait kind);
- IPI send and receive;
- lock contended (lock id, spin cycles);
- GPU submit and fence-signalled;
- page fault;
- section begin and end.

**Export as Chrome trace JSON.** `xtask trace` converts TRACE.TXT into a
JSON file Perfetto opens. That gives a per-core timeline of the boot and of
a frame, which is what §1.3 and §3.3 need to settle their [I]s.

**Kernel-entry stamp.** Record `rdtsc` in the first instruction of
`kernel_main`, and in the loader if possible, and print the firmware time
as its own row. The boot table in §1.1 then has no unmeasured first row.

### 6.5 GPU timestamps

Use the per-pass report-semaphore timestamps from §3.3, in the compositor
and in `gpu.rs` submit and fence. Report GPU-busy µs per frame beside the
CPU's compose µs. That is what tells "CPU-bound" from "GPU-bound" for every
later GPU change in GPU-SPEEDUPS.

---

## 7. Top ten, ranked by expected gain ÷ effort

Effort: XS < 50 lines, S < 150, M < 400. The gain column marks what is
measured [M] and what is inferred [I].

| # | Change | Expected gain | Effort | Measure it by |
|---:|---|---|---|---|
| 1 | **Idle that halts and is not round-robined against work,** plus lazy TLB for kernel threads (§2.4, §2.3) | Up to ~2× CPU for any thread on an AP [I]. Stops a full TLB flush twice per tick for programs on APs [C]. Removes 0.3 ms slices from the compositor [I]. Frees power and boost for the busy core and the GPU [I]. | S (~80) | Iterations/s of a CPU loop on core 5; desktop composing avg; APERF/MPERF on the busy core; `stat` idle cycles |
| 2 | **Core index without `rdtscp`:** GS made trustworthy in every entry (or `rdpid`, if it benches fast), and pad `PREEMPT_OFF`/`CURRENT` to cache lines (§2.2) | Heap alloc+free 155 → ~35 cycles and frame alloc 79 → ~17, back to before `e85511c` [M baseline]. About 200 cycles off every syscall [I]. | XS–S | The existing `heap:`/`frames:` rows; new `core_index` and `rdpid` rows; null-syscall bench |
| 3 | **`benchdiff` and a kernel-entry TSC stamp** (§6.1, §6.4) | Catches the next 4.5× regression on its first boot; turns §1.1's first row from unknown to measured | XS | It is the measurement |
| 4 | **Cheap console output:** coalesced flush, ring-buffer scroll, quiet-by-default screen with the full transcript in BOOT.LOG (§1.2, §3.2 step 3) | ~4 s off the kernel boot and ~4–5 s off `gpu booter` [I]. Honest GSP RPC times. | S | ms/line per section (7.1 → <0.5); "since power on" at prompt and at desktop |
| 5 | **Parallel USB and deferred boot benchmarks** (§4) | ~2.2 s (USB) + ~1.3 s (benchmarks) off boot [M for the parts, I for the total] | S | Section timestamps for `usb` and `measurements` |
| 6 | **GPU per-pass timestamps** and reading the GPU clock level (§3.3, §6.5) | Settles where the ~2 ms compose floor goes before effort is spent on it | S | It is the measurement |
| 7 | **Console damage upload:** visible width, then dirty rows only (§3.2 steps 1–2) | 21.7 → <1 MiB/frame while printing; 1.6 GiB/s of PCIe freed [M baseline] | XS + S | The "MB copied" field on the desktop line; composing avg |
| 8 | **Wakes that land:** reschedule IPI to the wakee's core, hashed wait queues, `wake(n)` (§2.6) | Cross-core wake from up to a tick (300+ µs) to <10 µs [I]. This is the hot path for game job systems and DXVK. | M (~250) | SYS_ADDRESS ping-pong round-trip histogram across two cores |
| 9 | **One compositor submission a frame, sleeping on the interrupt** instead of three spin-polled round trips (§3.3) | Core 1 mostly free; CPU and GPU overlap; compose wall time down by whatever #6 shows is waiting [I] | M | #6's timestamps; core 1 idle cycles; frames held at 165 Hz under load |
| 10 | **PMU sampling + flame graphs** (§6.3), frame pointers on | Turns every later "[I]" into a profile. Needed before the allocator, lock and syscall work below the line. | M | The frame-pointer cost through benchdiff; a flame graph of a boot and of VKSPIN |

**Below the line,** worth doing but lower ratio:

- global kernel pages and targeted shootdowns (§2.9, S–M);
- the per-core slab front end (§2.8, M);
- tickless with a 1–4 ms slice (§2.5, M);
- syscalls with interrupts on (§2.1, M, with risk);
- XSAVE/AVX, which is correctness first (§2.3, S);
- demand paging, 2 MiB user pages and pre-zeroed frames (§2.9, M–L);
- fullscreen bypass and then a real flip (§3.4, M then L);
- a no-UART check before writing COM1 (§1.2, XS: small gain, trivial).

**Order note.** Do #3 first, since it is the instrument for everything
else. #1 and #2 are each an afternoon and change numbers almost everything
else depends on. #4, #5 and #7 are what Sean will feel: about 10 s less
boot, and a desktop that does not move 22 MiB to show a typed character.

---

## 8. Things not to do

- **KPTI.** Zen 3 is not Meltdown-affected [V]; it would put a CR3 switch,
  a full TLB flush on this PCID-less part, on every syscall.
- **A faster tick for responsiveness.** Latency comes from wakes with IPIs
  (#8), not from 3.3 kHz polling.
- **Tuning the copy before timing the GPU.** §1.4 shows the bytes are not
  the floor. #6 comes before compositor surgery beyond #7.
- **Smooth-scrolling a 4096-pixel-pitch console on the CPU.**
  `tune_scrolling`'s own comment already found the ceiling. The fix is to
  stop moving pixels (§3.2), not to move them faster.
