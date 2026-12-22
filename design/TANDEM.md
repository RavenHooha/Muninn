# The CPU and the GPU in tandem (design, 2026-12-22)

Sean asked for three things: optimise the CPU, optimise the GPU, and use them
**in tandem**. This is research and design only. Nothing here has been built,
booted or run. It reads the tree as of 2026-12-22, the ACPI dumps in
`acpi-2026-12-19/`, the hardware logs in `runs/`, and outside sources fetched
today.

Every claim is marked, the same way SYSTEM-PERF.md does it:

- **[M]** measured: a number from a log or a dump, with where it came from.
- **[C]** read from code or bytecode: what the source does, with file and line.
- **[I]** inferred: reasoning from [M] and [C]. Not yet measured. Each one
  says how to measure it.
- **[V]** an outside fact I have not checked on this machine, or could not
  confirm at all.

The project rule holds: a lever stays only if a measurement shows it pays.

Related designs, which this one does not repeat: `DESIGN.md` (the lease),
`LEASES-EVERYWHERE.md` (cores, CAT/MBA, CPPC, RAPL, interrupt steering),
`GPU-SPEEDUPS.md` (dirty state, VRAM, user-mode submission, TSG priority),
`SYSTEM-PERF.md` (§2.4 idle spinning, §3 the compositor, §5 a short tandem
list, §6 profiling). Where one of those already owns a mechanism, this
document names the section and adds only what is specific to running the
two processors together.

---

## 0. The short answer

Eight findings, most important first.

1. **A game cannot use more than one logical CPU today [C].** A process's
   threads all live on one core (`thread.rs:722-728`: "a process's threads
   stay together on one core and only whole processes are placed
   elsewhere"). `GetSystemInfo` reports **one processor**
   (`kernel32/src/main.rs:3261-3264`). `SetThreadPriority` is accepted and
   ignored (`wanted_by_dxvk.rs:96`). So Unity's main, render and job threads,
   and DXVK's CS, submit, queue, frame and compiler threads (§6.1), all share
   one hardware thread, with no priorities. Nothing else in this document
   matters until a process's threads can spread across its lease. **This is
   the first item of the plan, and it is a CPU change, not a GPU one.**
2. **The present waits for the GPU inside the system call [C].**
   `gpu::present` calls `wait(owner, fence, 1000)` before it flips
   (`gpu.rs:956`). DXVK presents from its submit thread (§4.1), so while
   frame N renders, frame N+1's command buffers cannot be submitted. The
   GPU drains, and then waits for the CPU. That is the opposite of a
   pipeline. Swapchains are fixed at exactly two images (`wsi.rs:73-74`).
   **Fix:** present by (image, fence value) and let the compositor's GPU
   work wait on the GPU (GPU-SPEEDUPS §3.5), with 3 images.
3. **Dynamic Boost on this laptop is a controller nobody runs under Muninn
   [C+V].** The firmware side is decoded in §3.1. ASUS WMI writes the
   boost budget into the `\_SB.NPCF` device (HID `NVDA0820`) and raises
   `Notify(NPCF, 0xC0)`. On Windows, NVIDIA's driver consumes that. On
   Linux, the closed `nvidia-powerd` daemon does, and it lowers the CPU's
   `scaling_max_freq` while it raises the GPU's limit. Muninn replaces the
   kernel driver, so **the CPU↔GPU power controller is ours to write**. That
   is a chance to write it better, and to drive it from the lease.
4. **The firmware's power knobs are reachable through the AML interpreter
   Muninn already has [C].** The `WMNB` `DEVS` branches for the CPU
   sustained, slow and fast limits call AMD's `ALIB` function 0x0C with
   parameter ids 5, 7 and 6 and the value in milliwatts. The Dynamic Boost
   and GPU temperature-target ids write NVIDIA ACPI fields. All five
   branches are decoded in §3.1. **None has been run on the hardware.**
5. **Idle cores spin [C, SYSTEM-PERF §2.4].** On a laptop where the CPU and
   GPU share one cooler and one adapter, fifteen spinning cores take boost
   headroom from both the render thread and the GPU. Halting idle cores is
   the cheapest tandem win in this document [I].
6. **No GPU timestamps exist [C].** `timestamp_valid_bits: 0`
   (`instance.rs:519`), so DXVK's HUD and queries cannot time the GPU, and
   neither can the policy in §3.4. GPU-bound versus CPU-bound cannot be told
   apart without them. This is cheap, and it comes first among the
   measurement items.
7. **DXVK 3.2.1 (the version Muninn stages) uses a transfer-only queue for
   uploads into VRAM if one exists, and no async compute for D3D11 [V].**
   Muninn exposes one queue family with one queue (`instance.rs:514-521`).
   A transfer family on an async copy engine pays only once VRAM exists
   (GPU-SPEEDUPS §2). An async compute queue would pay nothing for this
   game: D3D11 HDRP does not use one (§5).
8. **The Radeon 680M should stay off, not be put to work [I].** The panel is
   on the NVIDIA mux path. Bringing up a second GPU stack for compositing or
   decode buys nothing this game uses. The one honest item is putting it in
   PCI D3hot if that measurably saves package watts (§9).

The ranked plan is §11.

---

## 1. The machine, for this question

| Part | Fact | Mark |
|---|---|---|
| CPU | Ryzen 9 6900HS, Zen 3+, 8 cores / 16 threads, one CCX, 16 MiB L3, base 3.3 GHz, boost up to 4.9 GHz. TSC 3.294 GHz | [M] boot log, LEASES-EVERYWHERE §0; boost [V] ASUS spec |
| GPU | GA106 (RTX 3060 Laptop), 3 GPCs with 15 TPCs (30 SMs), 6 GiB GDDR6, **5724 MiB free** after boot | [M] `runs/20261221-*-hardware.log` |
| BAR1 | **8192 MiB**, 64-bit at `0xfc00000000`. Resizable BAR is active, and all of VRAM fits | [M] `runs/20261222-163709-hardware.log` |
| PCIe link | width and speed unmeasured | — |
| Panel | 2560×1440, **165 Hz measured** (6.06 ms a frame). Driven by the NVIDIA display engine through the mux | [M] OBSERVED.md "compositor at the panel's rate" |
| Panel VRR | ASUS lists "Adaptive-Sync" and "MUX Switch + Optimus" for the G15 2022 series. It does not list G-Sync. The series spec also lists 240 Hz options. This unit runs at 165 Hz. One review names the panel BOE `NE156QHM-NZ2`. No EDID is in the repo | [V] rog.asus.com G15 2022 spec; ultrabookreview.com GA503RW review |
| GPU power | ASUS: "1475 MHz at 120 W (100 W + 20 W Dynamic Boost)". Notebookcheck says 100 W including 20 W. The **firmware default** boost budget in `NPCF.AMAT` is 0x78 = 15 W (§3.1) | [V] for the spec; [C] for the default |
| Modes | Silent / Performance / Turbo / Manual. One review of a sibling model (GA503RW) measured CPU ~45 / ~50 / ~68 W sustained and GPU ~55 / 80+20 / 100+20 W. **No throttle-policy id (0x00120075) exists in this DSDT**, so the modes are probably composed by Windows software from the individual limits | [V] for the watts; [C] for the absent id |
| iGPU | Radeon 680M (1002:1681). Not used | [M] boot log |

---

## 2. What stops any tandem today

These four come before everything in §3–§9. Three are owned elsewhere and
are listed here only because the tandem depends on them.

| # | Blocker | Where it is owned | Why it blocks tandem |
|---|---|---|---|
| P1 | One core per process, `GetSystemInfo` says 1, no thread priorities [C] | **here, §6** | The CPU half of the pipeline is one hardware thread. DXVK sizes its compiler pool from the processor count (§6.1). Unity sizes its job workers the same way [V] |
| P2 | `present` waits for the fence in the kernel [C] | here §4, mechanism GPU-SPEEDUPS §3.5 | It serialises CPU and GPU frame by frame |
| P3 | Idle cores spin [C] | SYSTEM-PERF §2.4, LEASES-EVERYWHERE §8 lever 2 | It spends the shared thermal budget on nothing |
| P4 | No GPU timestamps, and cross-core wakes send no IPI [C] | timestamps: SYSTEM-PERF §6.5; wakes: SYSTEM-PERF §2.6 / finding 7 | Without timestamps, the bound cannot be detected (§3.4). Without IPI wakes, every producer→consumer hand-off between the game's threads can cost up to a tick (0.3 ms) once the threads are on different cores, and a frame has several such hand-offs (§6.2) |

---

## 3. Power sharing

### 3.1 What the firmware actually does (decoded from `DSDT0.AML` and `SSDT3.AML`)

The `WMNB` dispatcher is described in `asus.rs`. I decoded the `DEVS` (write)
branches for the power ids by hand, from the bytecode at the offsets given.
The `DSTS` (read) branches for the same ids return only a constant:
`0x00010000` (present) or `0xFFFFFFFE` (unsupported). **The firmware cannot
report the current value of any power limit** [C, DSDT 0x8478-0x8508].

| id | Linux name | `DSTS` | `DEVS` body (DSDT offset) | Mark |
|---|---|---|---|---|
| `0x001200A3` | PPT_PL1_SPL | present | `M255 = 5; M256 = IIA1 * 1000; ALIB(0x0C, UTDP); Sleep(20); Return(1)` (0x8a6e) | [C] |
| `0x001200A0` | PPT_PL2_SPPT | present | the same with `M255 = 7` (0x8a19) | [C] |
| `0x001200C1` | PPT_FPPT | present | the same with `M255 = 6` (0x8b51) | [C] |
| `0x001200B0` / `0x001200B1` | APU_SPPT / PLAT_SPPT | unsupported | `Return(0xFFFFFFFE)`: not on this machine | [C] |
| `0x001200C0` | NV_DYN_BOOST | present | `NBFM = 1; if IIA1 < 5 { NPCF.DBAC = 1; NPCF.DBDC = 1; NPCF.AMAT = 0 } else { DBAC = 0; DBDC = 0; Local0 = IIA1 << 3; if Local0 != AMAT { AMAT = Local0 } }; Notify(NPCF, 0xC0); Return(1)` (0x8ac4) | [C] |
| `0x001200C2` | NV_TEMP_TARGET | present | `NBFM = 1; GTPM = IIA1; PEGP.NLIM = 1; PEGP.TGPU = GTPM; Notify(PEGP, 0xC0); Return(1)` (0x8b83) | [C] |
| `0x00110018` | fan boost mode | unsupported | `Return(0xFFFFFFFE)` | [C] |
| `0x00110024` / `0x00110025` | CPU / GPU fan curve | present | EC methods `_CFCV`/`_GFCV` (read) and `_SFTC`/`_SFTG` (write, 4 args) | [C] |

What this says:

- **CPU limits go to AMD's ALIB, in watts × 1000 (milliwatts).** ALIB
  function 0x0C is the AGESA interface for platform power limits. Parameter
  ids 5 / 7 / 6 match the Linux names: sustained (STAPM/SPL) / slow PPT /
  fast PPT. This is the same path Armoury Crate uses, and it needs no SMU
  mailbox poking of our own. The id meanings are [V]: they agree with
  Linux's names, but nothing here has watched the effect.
- **The Dynamic Boost budget is in watts, stored ×8** (1/8 W units) in
  `NPCF.AMAT`. A value below 5 W disables boost on AC and DC. Linux's
  `asus-wmi` clamps this id to 5–25 W [V]. The firmware defaults are in
  SSDT3 (0x21d3): `DBAC = 0` (boost allowed on AC), `DBDC = 1` (not on
  battery), `AMAT = 0x78` (15 W), `ATPP = 0x168` (45 W in the same units,
  meaning unverified) [C].
- **`\_SB.NPCF` has `_HID "NVDA0820"`** (SSDT3 0x2295) [C]. It has a `_DSM`,
  `_INI`, `_STA`/`_DIS`, and helpers `GMIN`/`GMAX`, `CMPC`, `MAVT` (an
  averager over `AVG0..AVG4`), and fan-index tables `SCFI`/`SGFI`. The dGPU
  `PEGP` has `GPS_`, `NVJT`, `NVOP` and `NBCI`.
- **Nothing in the firmware moves watts between the CPU and the GPU.** It
  stores a budget and notifies. The controller that moves the watts is in
  the GPU driver stack (§3.2).

### 3.2 What Dynamic Boost is, and who runs it

From NVIDIA's Linux README for 535.183.01 (chapter "Dynamic Boost") and
open-gpu-kernel-modules at the same tag [V, read today by the research
agent]:

- Dynamic Boost is a **system-wide controller** in the closed
  `nvidia-powerd` daemon. It needs a notebook, Ampere or later, SBIOS
  support, and AC power. It acts only under enough GPU load. On the CPU side
  it works by writing `/sys/devices/system/cpu/cpu*/cpufreq/scaling_max_freq`.
  On the GPU side it raises the GPU's power limit by up to the NPCF budget.
- The kernel RM's part is small:
  - It finds `\_SB.NPCF` and evaluates its `_DSM`: GUID
    `36B49710-2483-11E7-9598-0800200C9A66`, revision 0x200, functions 0
    (supported), 1 (static config tables) and 2 (dynamic params).
  - It turns `Notify(NPCF, 0xC0)` into the userspace event
    `NV2080_NOTIFIERS_NVPCF_EVENTS` (177).
  - It answers `NV0000_CTRL_CMD_SYSTEM_NVPCF_GET_POWER_MODE_INFO` (0x13b)
    by evaluating the `_DSM` on the CPU. Nothing goes to GSP.
- The GPU-limit control `nvidia-powerd` sends is **not in the open
  headers**. A public bug report shows it issuing raw `GSP_RM_CONTROL` cmd
  `0x2080a613`. What that command is, is unknown.
- What the open tree does send to GSP for SBIOS-driven limits is the
  **platform request handler** (`platform/platform_request_handler.c`,
  CPU-RM). It evaluates the GPS `_DSM` on the GPU device: GUID
  `A3132D01-8CDA-49BA-A52E-BC9D46DF6B81`, functions `PSHARESTATUS` 0x20,
  `PSHAREPARAMS` 0x2A, `GETTRL`/`SETTRL` 0x26/0x27, `GETPPL`/`SETPPL`
  0x24/0x25, `SETEDPPLIMITINFO` 0x2B, `GETEDPPLIMIT` 0x2C. It then pushes
  the results with internal controls:
  - `NV2080_CTRL_CMD_INTERNAL_PMGR_PFM_REQ_HNDLR_CONFIGURE_TURBO_V2`
    0x20800ad3 (`ctgpOffsetmW`)
  - `..._CONFIGURE_TGP_MODE` 0x20800ad2
  - `..._UPDATE_EDPP_LIMIT` 0x20800ad0
  - `THERM_..._UPDATE_TGPU_LIMIT` 0x20800ad1
  - `PMGR_..._STATE_LOAD_SYNC` 0x20800acc and `THERM_..._STATE_INIT_SYNC`
    0x20800acd
  - and `NV2080_CTRL_CMD_INTERNAL_PMGR_UNSET_DYNAMIC_BOOST_LIMIT` 0x20800a7b
    when `nvidia-powerd` exits.
- A published limit control does exist:
  `NV2080_CTRL_CMD_PERF_RATED_TDP_SET_CONTROL` 0x2080206f, `{client,
  input}`. Its actions are `DEFAULT` 0, `FORCE_EXCEED` 1, `FORCE_LIMIT` 2,
  `FORCE_LOCK` 3 and `FORCE_FLOOR` 4. CPU-RM dispatches it.
  `RATED_TDP_GET_CONTROL` 0x2080206e is routed to GSP. Whether the set
  control works when sent straight to GSP from our client is unknown.

**What this means for Muninn [I]:** two GPU-side things that the Windows and
Linux drivers do are not done today.

1. **The SBIOS limits are not applied.** The platform request handler's
   state-load and the cTGP offset (the "+20 W" that ASUS's spec quotes) are
   never sent. So the card may be running at its base TGP. **Verify** by
   reading `PERF_RATED_TDP_GET_CONTROL` and by timing a fixed GPU-bound
   workload (§10).
2. **No CPU↔GPU controller exists.** That is fine. It is the piece we want
   to own, because ours can know which process is leased and whether that
   process is GPU-bound. NVIDIA's controller only sees aggregate load.

Whether GSP-RM 535 reclocks the GPU on its own under load (DVFS and boost
inside the firmware) is not established on this machine. Nouveau's GSP
support is reported to get reclocking "for free" from the firmware [V]. If
GSP does reclock, the levers in this section move limits and budgets, not
clocks. **Read the clocks first**: SYSTEM-PERF §3.3 makes the same point.

### 3.3 The levers, ordered by how cheap and how direct

| Lever | Granularity | Cost per change | Mechanism | Mark |
|---|---|---|---|---|
| L1 Halt idle cores (C1, then C6 via `_CST`/`_LPI`) | per core | none | SYSTEM-PERF §2.4 | [C] it is a bug today |
| L2 Per-core CPPC request: `max_perf`, `min_perf`, EPP | per core | one `wrmsr` 0xC001_02B3 | LEASES-EVERYWHERE §8 lever 1 | [V] MSRs per AMD PPR; [C] `_CPC` is present |
| L3 CPU package limits SPL / SPPT / FPPT | package | one `WMNB DEVS` call: AML execution, an ALIB call into the SMU, then a 20 ms `Sleep` in the method itself | §3.1 | [C] decoded, never run |
| L4 Dynamic Boost budget 5–25 W | platform | one `WMNB DEVS` + `Notify` | §3.1. Has no effect until L5 exists | [C] |
| L5 GPU power limit up or down | GPU | one RM control | `CONFIGURE_TURBO_V2` (cTGP offset) and/or `RATED_TDP_SET_CONTROL` | [V] both unproven from our client |
| L6 GPU temperature target | GPU | `WMNB DEVS 0x001200C2` + GPS `GETTRL` → `UPDATE_TGPU_LIMIT` | §3.1, §3.2 | [V] |
| L7 Fan curves | EC | `WMNB DEVS 0x00110024/25` | §3.1 | [C] decoded; leave alone at first |

The CPU-side levers (L1, L2) act in microseconds, per core, and need no
firmware. The platform levers (L3, L4, L6) take milliseconds, are global,
and change the EC's and SMU's own control loops. So the policy uses L1 and
L2 continuously and L3–L6 rarely, as a **mode** that tracks the lease and
the bound (§3.5).

### 3.4 Detecting which side is the bottleneck

The leased game is observed, not asked (DESIGN.md). Four signals, all
cheap, all available to the kernel once P1–P4 are in:

| Signal | Source | Cost |
|---|---|---|
| **G**: GPU busy fraction of the leased TSG | Sum of (end − start) GPU timestamps around each of the holder's submissions, ÷ wall time. Fallback: `NV2080_CTRL_CMD_PERF_GET_GPUMON_PERFMON_UTIL_SAMPLES_V2` 0x20802096 (GR utilisation ×100 per sample, routed to GSP) [V] | timestamps: 2 reports per submission; util: 1 RPC per second |
| **W**: CPU time the game spends waiting on the GPU | the kernel already measures fence waits and acquire waits in `PACE` (`gpu.rs`, "fence_us", "acquire_us") [C]. With user-mode submission this becomes the `WAIT_VALUE` sleep time | free |
| **C**: busy fraction of the game's hottest thread | per-thread run time, which the scheduler has. Take the top thread, not the process average: one saturated render thread is CPU-bound even at 15% process load | free |
| **F**: frame interval and its spread | present timestamps (`PACE` again) | free |

Classification, over a sliding 1 s window with hysteresis (enter a state
after 2 consecutive windows, leave after 3):

| State | Rule | Meaning |
|---|---|---|
| **GPU-bound** | G > 0.95 and W > 10% of F | The CPU is ahead and waits on the card |
| **CPU-bound** | G < 0.85 and C > 0.90 | The card idles between frames while one thread is saturated |
| **Paced** | G < 0.85 and C < 0.90 and F ≈ a whole number of vblanks | vsync or a frame cap. Both have headroom |
| **Unclear** | anything else | Do nothing |

This is the same reasoning as PresentMon's "GPU Busy" metric and Reflex's
CPU/GPU split [V]. It does not need the game to say anything.

### 3.5 Policy, following the lease

| State | CPU (L1/L2 every window; L3 on entry) | GPU (L4/L5 on entry) | Why |
|---|---|---|---|
| no lease | firmware defaults; idle cores halt | defaults | do nothing, by default |
| lease, **GPU-bound** | Hot cores keep EPP 0. Every other core gets `max_perf` capped (start at the nominal 3.3 GHz point) and EPP toward saving. L3: SPL to the "Performance" figure (~50 W) | boost budget to the maximum (L4, 25 W if accepted), and GPU limit raised (L5) | The CPU has slack. Its watts become GPU watts through the shared cooler and adapter |
| lease, **CPU-bound** | Hot cores at EPP 0 with `min_perf` raised. Non-hot lease cores get their SMT siblings parked if that measurably raises the hot cores' clock (§6.3). L3: SPL/SPPT to the "Turbo" figures (~65–70 W) | boost budget to its minimum (5 W); leave the GPU limit alone (an idle GPU already draws less) | Watts go to the cores that set the frame time |
| lease, **Paced** | Non-hot cores capped. Hot cores keep EPP 0 but no `min_perf` raise | default | Finish the frame and sleep. The vblank sets the pace, not the clock |
| battery | everything above, with L3 and L5 clamped to battery figures; boost off (firmware default `DBDC = 1`) | | |
| lease revoked | every lever back to its pre-grant value, in reverse | | lease end table, LEASES-EVERYWHERE §10 |

Rules that keep this safe:

- **Never write a platform limit above what Armoury Crate's Turbo/Manual
  writes.** Those figures need confirming first. Read what Windows writes
  by tracing `WMNB` calls (Armoury Crate's WMI calls are visible in ETW
  `Microsoft-Windows-WMI-Activity`) [V], or start strictly at or below the
  firmware defaults.
- **L3–L6 change at most once per 2 s**, and only on a state change. The
  `WMNB` method itself sleeps 20 ms per call [C].
- The EC and SMU thermal protections stay in charge. The CPU's PROCHOT and
  the GPU's slowdown are not touched. Muninn picks who gets the headroom,
  and the firmware still guards the silicon (DESIGN.md: "We cannot create
  headroom").

### 3.6 Summary for this section

| | |
|---|---|
| **Needs from Muninn** | P1–P4. RAPL readout (LEASES-EVERYWHERE §8). CPPC writes. A `WMNB` write path used only by this policy, behind the `sure: true` rule in `asus.rs`. RM control builders for 0x2080206e/f, 0x20800ad3, and GSP util samples. NPCF `_DSM` evaluation (read-only functions 0–2) through the AML interpreter |
| **Expected benefit** | GPU-bound: the GPU gains its boost budget, up to +20 W on a 100 W base [V]. Typical laptop reviews show single-digit to ~10% FPS between the "Performance" and "Turbo" modes [V]. CPU-bound: the hot cores hold a higher clock. L1 (halting) is likely the largest single part [I] |
| **Cost** | L1/L2 ~150 lines (owned elsewhere). Classifier and policy ~250 lines. `WMNB` writes and NPCF/GPS evaluation ~150. RM controls ~120 |
| **Risk** | Platform limits are global and act on hardware. A wrong id or a wrong unit (watts vs milliwatts) could run the APU outside its intended envelope. Mitigation: every id is read-tested and effect-tested at the default value before any other value is written, using RAPL to see the effect. GPU limit controls may be refused by GSP from our client. |
| **Measure** | A fixed scene (`vkbench` or M&M's login scene) under each state, recording FPS, G, RAPL package watts, APERF/MPERF on the hot cores, and the GPU limit read back. Compare policy on/off, interleaved, medians, as DESIGN.md requires. Plus `WMNB` effect tests: write SPL = the current default, read RAPL; write SPL −10 W, read RAPL under an all-core load |

---

## 4. Frame pipelining and latency

### 4.1 Today's path [C]

```
game thread ─ D3D11 calls ─► DXVK CS thread (records Vulkan)
                               │
                       dxvk-submit thread ─ vkQueueSubmit (syscall SUBMIT)
                               │
                       vkQueuePresentKHR ─► kernel gpu::present:
                                              wait(fence)           ◄─ blocks until the GPU finishes the frame
                                              FIFO: wait until the last present was staged
                                              flip, mark damage
compositor (core 1, vblank-paced):
   stage the window's image (CE copy sysmem → VRAM staging)
   compose: background + panes (3D)
   present: copy the 23 MB back buffer → scanout surface (1157 µs [M])
```

- The game's swapchain images are in **system memory**, pitch-linear
  (GPU-SPEEDUPS §2). The compositor's surfaces are in VRAM.
- A full-screen 2560×1440 game frame is copied **three times** after it is
  drawn: sysmem → window staging, staging → back buffer (as a textured
  quad), back buffer → scanout.
- The `wait(fence)` in present uses `yield_now` polling (`gpu::wait`).
- DXVK's latency control: the app thread blocks in `Present` once more than
  the D3D11 frame latency (DXVK default 3 for `IDXGIDevice1`, 1 for a
  waitable swapchain) frames are in flight. DXVK's `dxvk-frame` thread
  signals frame completion [V, dxvk 3.2.1 source].

### 4.2 Frames in flight: let the GPU queue up

The classic two-stage pipeline is that the CPU builds frame N+1 while the
GPU draws frame N. It needs three things.

1. **Present returns without waiting.** `PRESENT(window, image, va, value)`
   from GPU-SPEEDUPS §3.5. The compositor's stage copy for that image does
   a **GPU semaphore acquire** on the game's timeline value. The CPU never
   waits, and the copy runs the moment the frame is done. A forged value
   only shows the game its own half-drawn frame (GPU-SPEEDUPS §3.4).
2. **Three swapchain images** (`min_image_count` 2, `max_image_count` 3 or
   4). With two images, FIFO and a compositor holding one image for its
   copy, the game can run at most one frame ahead. Mailbox needs three to
   be non-blocking at all.
3. **No kernel round trip per submit** (GPU-SPEEDUPS §3): small, but it
   removes the `CHANNELS` lock from the hand-off.

Expected gain [I]: the GPU bubble per frame today is the fence-poll wake
latency plus the time to get the next submission through the kernel, plus
the compositor's GR work in between. Estimate 0.3–1 ms on a 10 ms GPU frame,
so 3–10% throughput in GPU-bound scenes. More where DXVK splits a frame into
several submissions. **Measure:** GPU idle gaps between the game's
submissions, from timestamps, before and after.

### 4.3 Low latency: start the CPU just in time

Frames in flight buy throughput and cost latency. With 3 queued frames at
60 FPS, input is ~50 ms old when it reaches the glass. The fixes, cheapest
first:

1. **`dxgi.maxFrameLatency = 1`** in a `dxvk.conf` Muninn ships next to the
   game, or points at with `DXVK_CONFIG_FILE` [V: the option exists in
   3.2.1; range 0–16, 0 = the app's own value]. With 1, the CPU may still
   build frame N+1 while the GPU draws N, so throughput is kept unless the
   CPU and GPU frame times are both near the limit. **Cost: a config file.**
   This is the equivalent of NVIDIA's driver "Low Latency Mode: On".
2. **An OS-level "Reflex" without the game.** NVIDIA's Reflex SDK and
   `VK_NV_low_latency2` need the game to call them. DXVK 2.6+ forwards
   Reflex only if the game uses it, and whether M&M does is unknown [V].
   AMD's original Anti-Lag and NVIDIA's "Ultra Low Latency" mode are
   driver-side: they delay the CPU's next frame so it finishes just as the
   GPU becomes free [V]. Muninn owns both the driver and the kernel, so it
   can do the same. Hold the game's thread at the point where it waits for
   frame latency until

   ```
   t_release = t_gpu_free_predicted − t_cpu_frame_predicted − margin
   ```

   where `t_gpu_free_predicted` comes from the GPU timestamps of the last
   frames, `t_cpu_frame_predicted` is the p90 of the hot thread's
   frame-start → submit time, and the margin is 0.5 ms. Where to apply it:
   in the kernel's `ACQUIRE` (the call `vkAcquireNextImageKHR` makes), which
   DXVK's presenter reaches once per frame. Or, simpler, in the
   frame-latency wait itself, if Muninn implements `VK_KHR_present_wait`,
   which DXVK uses in FIFO [V].
   - **Evidence:** NVIDIA claims up to 33% lower system latency for Reflex
     in GPU-bound scenes [V, NVIDIA developer blog]. The netborg-afps
     DXVK fork's `dxvk.framePace = low-latency` does exactly this inside
     DXVK [V].
   - **Only in GPU-bound and Paced states.** In CPU-bound frames there is no
     queue to remove.
3. **The compositor out of the way** (§4.5): direct flip removes one
   vblank of latency outright.

### 4.4 Present modes

- **FIFO** (vsync) is the default. With the compositor pacing at 165 Hz,
  FIFO frames land on 6.06 ms boundaries. At a rendered 100 FPS, intervals
  alternate 6.06/12.1 ms. That judder is small at 165 Hz, but it is there
  [I].
- **Mailbox** today means "newest wins at the compositor's tick", and the
  game runs uncapped. On this laptop, uncapped is **watts burned on frames
  never shown**, which come out of the GPU's shared budget. Under a lease,
  mailbox should be paired with a frame cap at the panel rate. DXVK has
  `dxvk.maxFrameRate`, and the OS-level JIT pacing above can also enforce
  one [I].
- **Immediate/tearing** needs flips without vblank interlock. That is the
  display chapter, and not worth it before direct flip.
- DXVK's choice, for reference: sync interval 1 gives FIFO (FIFO_RELAXED
  only if `tearFree=False`); sync interval 0 gives IMMEDIATE, then MAILBOX
  [V, `dxvk_presenter.cpp`].

### 4.5 The compositor's role

SYSTEM-PERF §3.3–3.4 owns this: one submission per compositor frame, an
interrupt wait instead of a spin, a fullscreen bypass, and then real direct
scanout. Two things matter for the tandem specifically:

- **Its GR work preempts the game.** Every compositor frame is a TSG switch
  on the graphics runlist. GPU-SPEEDUPS §4 gives the compositor the minimum
  timeslice. For a full-screen game, the bypass should leave the
  compositor with **copy-engine work only**, on a copy engine that is not
  the GR runlist's (§5). The game's GR context is then never switched out
  for composition at all [I].
- **Direct flip removes two of the three copies and one vblank of latency**
  for a full-screen game. It needs the game's swapchain images in VRAM
  (GPU-SPEEDUPS §2) plus page flipping (PLAN.md "Page flipping,
  specified").

### 4.6 Variable refresh (Adaptive-Sync / G-Sync) on the internal panel

- **Does the panel support it?** ASUS lists "Adaptive-Sync" for the series
  [V]. That this unit's panel advertises a range in its EDID is
  **unverified**: no EDID is in the repo. To check, read the EDID through
  GSP (`NV0073_CTRL_CMD_SPECIFIC_GET_EDID_V2` on the display object, [V]
  id) or the panel's DDC/AUX, and decode the Display Range Limits
  descriptor (min–max vertical Hz). On eDP, also check DPCD
  `DOWN_STREAM_PORT_COUNT` bit 6 (`MSA_TIMING_PAR_IGNORED`) [V]. Logging
  both is ~60 lines and should happen at the next display-chapter boot.
- **What it would buy:** frames shown when they finish, so no FIFO
  quantisation and no tearing. This is a smoothness win in exactly the
  range M&M on a 3060 at 1440p is likely to run (60–120 FPS) [I]. It is not
  a throughput win.
- **What it costs:** VRR needs the head programmed for it through the core
  display channel (`0xC67D`), which is "a different month" in PLAN.md's own
  words. Muninn does not yet flip.
- **Verdict:** rank it last among the display items. Do direct flip first.
  Dump the EDID now, because it is cheap and settles the question.
- **Stopgap without VRR [I]:** cap the game at a divisor of the refresh
  rate (82.5 FPS at 165 Hz) when it cannot hold 165. Every frame then
  lasts exactly two vblanks, and the judder is gone.

---

## 5. Engines in parallel: graphics, compute, copy

### 5.1 What GA106 has [V, open-gpu-kernel-modules `kernel_ce_ga102.c`, nouveau]

- **1 graphics engine (GR)** with **AMPERE_COMPUTE_B (0xC7C0)** alongside
  it. Compute concurrency with graphics comes from **async subcontexts
  (VEIDs 1–63)** on the same GR engine, not from a separate runlist.
- **Up to 5 logical copy engines.** LCE0 and LCE1 are GRCEs, which share
  the GR runlist. LCE2 and LCE3 are async CEs for sysmem/PCIe traffic.
  LCE4 is an async CE. The exact runlist ids and PCE map on this card come
  from the device-info table (`FIFO_GET_DEVICE_INFO_TABLE` 0x20801112),
  which `channel_facts` already reads [C].
- For reference: NVIDIA's own Vulkan driver on an RTX 3060 Laptop exposes
  G|C|T ×16, T ×2, C|T ×8, plus video families. NVK exposes G|C|T ×1 and a
  transfer-only family ×2, and no compute-only family [V].

### 5.2 What the game will use [V]

- **DXVK 3.x (D3D11):**
  - It looks for a transfer-only family first, then compute-only, then
    falls back to the graphics family.
  - It uses the transfer queue for uploads into VRAM. 3.0 does this "more
    aggressively".
  - There is **no async compute for D3D11.**
- **Unity 6 HDRP on DX11:** no async compute (Unity's DX11 feature table).

### 5.3 What to build

| Item | Benefit | When | Mark |
|---|---|---|---|
| **A transfer-only queue family**, backed by a channel on an async CE (LCE2 or LCE3), in the same GPU VA space as the process's graphics channel. Cross-queue order goes through timeline semaphores (GPU semaphore release and acquire on shared memory) | DXVK's texture and buffer uploads to VRAM run beside rendering instead of in the graphics stream. M&M streams zones: a 100 MB upload over a ~13–26 GB/s link is 4–8 ms that would otherwise stall the graphics queue, which is a hitch | **After VRAM** (GPU-SPEEDUPS §2). Before VRAM everything is host-visible and DXVK has nothing to upload | [I], DXVK behaviour [V] |
| Pipelined CE copies with barrier ordering, in place of today's release+acquire around every region | Removes a CE drain per copy (GPU-SPEEDUPS §2.2h) | with VRAM | [C] |
| The compositor's full-screen work on an async CE runlist (§4.5) | No GR context switch per compositor frame | with the fullscreen bypass | [I] |
| VRAM scrubbing and big clears on the kernel's CE channel | Frees the CPU of byte work (SYSTEM-PERF §5.4) | with VRAM | [C] |
| **Async compute queue** | **None for this game.** D3D11 and HDRP-on-DX11 do not use one | **don't build** | [V] |
| NVDEC/NVENC | None: the game does not need them, as far as known | don't build | [I] |

**Measure:** a `vkbench` case that uploads N MB per frame while drawing a
fixed GR load. Compare frame GPU time with the upload on the graphics queue
and on the transfer queue. Then M&M zone-transition frame-time p99.

**Risk:** a second channel per process doubles the per-process GPU objects.
Cross-channel semaphore ordering bugs show up as torn textures, not
crashes. Use a debug mode that puts transfers on the graphics queue to
compare against.

---

## 6. The CPU side of rendering

### 6.1 The threads that feed the GPU [V unless marked]

| Thread | Owner | Work | Critical path? |
|---|---|---|---|
| main | Unity | game logic, scripts (Mono), culling setup | **yes** |
| render (`UnityGfxDeviceWorker`, name [V]) | Unity | issues D3D11 calls. Graphics jobs on DX11 are "Legacy jobified" only; native and split modes are DX12 only | **yes** |
| job workers ×N | Unity | culling, skinning, physics. `JobWorkerCount` defaults to the maximum, capped at the logical core count; override with `-job-worker-count` | partly |
| `dxvk-cs` | DXVK | turns D3D11 calls into Vulkan, in 16 KiB chunks. The app blocks after 256 queued chunks | **yes** |
| `dxvk-submit` | DXVK | `vkQueueSubmit` and present | **yes** (short) |
| `dxvk-queue` | DXVK | waits on timelines, recycles | no |
| `dxvk-frame` | DXVK | present wait, frame limiter, latency signal | no |
| `dxvk-shader-h/n/l` | DXVK | pipeline compiles at `ThreadPriority::Lowest`. Count from `hardware_concurrency()`: on 16 threads roughly 10 at normal-or-higher tiers and 4 low-only; with `numCompilerThreads = 0`, all cores | no, until a draw waits on one |
| audio, loading, Mono GC, network | Unity, Wwise/FMOD, LiteNetLib | — | rarely |

The frame's critical path is **main → render → dxvk-cs → dxvk-submit →
GPU**. Four threads hand work to each other every frame, several times.

### 6.2 What Muninn must provide (P1 in detail)

1. **Threads of one process on many cores.** Today a thread `Handle` is
   (cpu, slot, generation), so joins by slot are core-local, and that is
   why processes are kept on one core (`thread.rs:722`). A thread must be
   placeable on any core of its process's lease and still joinable and
   waitable from any other core. This is the subdivision rule in DESIGN.md
   applied to threads. Size: substantial, ~400–600 lines across `thread`,
   `runqueue`, `process` and the wait paths [I]. It touches every
   wait/wake path.
2. **Cross-core wakes by IPI** (SYSTEM-PERF finding 7). Without it, each
   hand-off on the critical path waits up to a tick (0.3 ms). With 4–8
   hand-offs a frame that is 1–2 ms a frame, 10–20% of a 10 ms frame [I].
3. **The processor count a program sees is its lease.**
   `GetSystemInfo`, `GetActiveProcessorCount`,
   `GetLogicalProcessorInformation(Ex)` and `GetProcessAffinityMask` all
   report the lease's logical CPUs: 14 for a lease of cores 1–7 with
   siblings. Programs then size their pools to what they actually have.
   Report the topology honestly too (which logical CPUs are SMT siblings,
   and one L3), because Unity's job system reads it [V].
4. **Priorities that mean something.** `SetThreadPriority` stops being a
   no-op. Only three classes are needed: **hot**, **normal** and
   **background** (DXVK's `Lowest`/`Idle` compiler workers, Unity's
   `BelowNormal` background loaders). Background threads run only on lease
   cores whose hot thread is not runnable, or on SMT siblings that §6.3
   allows.
5. **Hot threads are found by observing, not by asking.** The leased
   process's threads are ranked by run time over the last second, and by
   who wakes whom: the thread whose wake follows a present is upstream of
   it. The top 3–4 become hot. Thread names
   (`SetThreadDescription`, which DXVK and Unity both set [V]) are a hint
   that confirms the ranking. They are never trusted alone, because a
   program can name a thread anything. Re-ranking happens at most once a
   second, so threads do not bounce.

### 6.3 Placement on Zen 3+ (one CCX, 8 cores, SMT)

The facts that shape it:

- **One CCX, one 16 MiB L3** [M]. There is no cross-CCX penalty to avoid,
  so any core can talk to any other at L3 latency (28–32 cycles [M]).
  Hand-offs between the four hot threads are cheap wherever they sit.
- **Boost depends on how many cores are active, and on temperature and
  current** (Precision Boost 2) [V]. Few busy cores boost higher, and a
  spinning idle core counts as busy (P3).
- **Per-core CPPC `highest_perf` differs by core** on many Ryzen parts
  ("preferred cores") [V]. Whether Rembrandt ranks its cores is unknown.
  Read `CPPC_CAP1` (MSR 0xC001_02B0, `highest_perf` bits 7:0) per core and
  print it. That is one line of output.
- **An SMT sibling shares L1, L2 and execution ports** (LEASES-EVERYWHERE
  §2). DESIGN.md's measurement already showed the 512 KiB L2 boundary going
  unstable when the machine is loud [M].

The layout for a full-machine lease:

```
core 0 (cpu 0+1)   housekeeping: interrupts, compositor, input, shell   — never leased
core a (best CPPC) main          sibling: idle or background only
core b             render        sibling: idle or background only
core c             dxvk-cs       sibling: idle or background only
core d             dxvk-submit + dxvk-frame + dxvk-queue   (all short; share one core)
cores e,f,g        Unity job workers on both siblings; DXVK compiler workers at background class
```

The choice between "the hot core's sibling idle" and "its sibling runs
background work" is the measurement. Run the scene with siblings idle, with
siblings running compiler/job threads, and with the default free placement.
Record the hot threads' APERF/MPERF clock, the frame time p50/p99, and the
L2 miss rate.

Leases already provide the rest:

- **Cache ways and the bandwidth cap** for the leased cores (LEASES-EVERYWHERE
  §1, §3).
- **Tickless hot cores** (LEASES-EVERYWHERE §7). They matter more here,
  because the tick is 3.3 kHz, not 1 kHz (SYSTEM-PERF finding 6).
- **No device interrupts on hot cores.** The GA106 has one MSI vector with
  no masking [M], so it stays on core 0. Its non-stall completion interrupt
  wakes waiters on other cores **by IPI** (P4).
- **TLB shootdowns** go only to cores running the address space. That now
  means the game's own cores, so batching `VirtualProtect`/`VirtualFree`
  shootdowns matters (Mono's GC and JIT do both) [I].

| | |
|---|---|
| **Expected benefit** | P1 is the difference between the game being CPU-starved on one hardware thread and having eight cores. It is not a percentage: it decides whether M&M is playable [I]. Placement and SMT policy on top: single-digit percent and better p99, to be measured |
| **Cost** | P1 ~400–600 lines; IPI wakes ~80; processor-count reporting ~60; priorities ~100; hot-thread ranking ~150 |
| **Risk** | P1 changes every wait path. Races there are the classic kernel bug. It needs a multi-thread stress program (several hundred threads, cross-core joins, mutexes and events) under QEMU with `-smp 8` before the laptop sees it |
| **Measure** | `threads` test program frame-like hand-off ping-pong across cores (µs per hand-off, p99); the DXVK triangle with `DXVK_HUD=fps,frametimes,submissions`; then M&M login scene CPU frame time |

---

## 7. Shader compilation

What DXVK 3.2.1 does [V]:

- **The state cache is gone.** 2.7 removed `.dxvk-cache`. DXVK now relies
  on `VK_EXT_graphics_pipeline_library` (GPL), which is optional in 3.x and
  used only if `graphicsPipelineLibraryIndependentInterpolationDecoration`
  is supported, and on the driver's own disk cache.
- **With GPL**, shaders compile when the game creates its D3D shaders,
  usually at load, on worker threads. Optimised pipelines are then built in
  the background.
- **Without GPL**, pipelines compile at first draw, which stutters. 3.0
  says compilation is "fully offloaded to worker threads". Whether that
  means draws are skipped or the CS thread waits without GPL is
  **unverified**: check by reading `dxvk_context.cpp` at v3.2.1.

What Muninn's driver should do:

1. **An implicit on-disk cache in the driver** for Muninn's own compiler's
   output (`userland/shader`, SPIR-V → SM86). Every modern driver has one
   (Mesa's shader disk cache, NVIDIA's `DXCache`/`GLCache`) and DXVK now
   assumes it [V].
   - Key: hash of (SPIR-V words, specialisation constants, the pipeline
     state the compiler actually reads, compiler build id).
   - Value: the SM86 binary and the SPH header.
   - Stored per game under a Muninn-owned directory on the NVMe, written
     from a background thread, and read with one `open` per miss.
   - `vkGetPipelineCacheData` and `vkCreatePipelineCache` (currently
     accepted and ignored, `lib.rs:377`) serialise the same entries, so an
     app-managed cache also works.
   - **The compiler build id is part of the key**, so a compiler change
     invalidates everything at once. A stale binary from an old compiler
     would be a silent wrong pixel.
2. **GPL, or shader objects.** NVIDIA hardware bakes very little pipeline
   state into shader binaries. Vertex fetch, blend and depth are all
   methods (GPU-SPEEDUPS §1.3), which is why NVK can offer GPL cheaply [V].
   If Muninn's compiler compiles each stage on its own, GPL is mostly
   bookkeeping. **It moves every compile from draw time to load time.**
   This is the single biggest anti-stutter item [I], and it must satisfy
   DXVK's independent-interpolation requirement.
3. **Compiles off the hot cores.** The compiler threads are background class
   (§6.2.4). With P1, DXVK's ~14 workers share the non-hot cores with
   Unity's job workers. Set `dxvk.numCompilerThreads` in the shipped
   `dxvk.conf` to the number of non-hot logical CPUs (8 in the §6.3 layout),
   so DXVK does not create more workers than can run.
4. **Background precompile on first install [I].** Once one run has filled
   the cache, a later run hits it. A Muninn-side "warm" pass can replay the
   cache's keys through the compiler after a compiler upgrade, on idle
   cores, before the game is launched.
5. **The compiler's own speed** is a number nobody has. Log µs per shader
   at `vkDestroyDevice` (count, mean, p99, total), next to the GPU-SPEEDUPS
   §1.6 counters.

Unity's `GraphicsStateCollection` warm-up falls back to legacy warm-up on
D3D11 from 6.1. That is the game developer's choice and out of our hands
[V].

| | |
|---|---|
| **Expected benefit** | Compile stutter is the most visible CPU↔GPU interaction in DXVK games, with hitches of tens to hundreds of milliseconds on first sight of each pipeline [V]. Disk cache: second-run hitches go to near zero. GPL: first-run hitches move into loading screens |
| **Cost** | disk cache ~300 lines; GPL ~600–900 lines in the driver [I]; counters ~50 |
| **Risk** | a cache key that misses a state the compiler reads gives a wrong shader that persists across runs. Mitigation: build id in the key, and a debug mode that recompiles and compares bytes on every hit |
| **Measure** | DXVK HUD `compiler`; driver compile counters; frame time p99 on a scripted walk through a zone, first run vs second run |

---

## 8. Memory between the two processors

### 8.1 Facts

- **BAR1 is 8 GiB and covers all 6 GiB of VRAM** [M]. Every VRAM byte can
  be mapped CPU-visible and write-combining. That is the "ReBAR" case DXVK
  looks for when it offers `DEVICE_LOCAL | HOST_VISIBLE` memory.
- Today **all GPU memory is system memory, 4 KiB pages**. GPU PTEs are 4 KiB,
  `VOL=1`, and the page tables themselves are in sysmem (GPU-SPEEDUPS §2).
- PCIe link width and speed: **unmeasured**. Rembrandt-H laptops commonly
  wire the dGPU at Gen4 ×8 [V]. Reading the link status of `01:00.0` (PCIe
  capability, Link Status register: speed bits 3:0, width bits 9:4) is a
  ten-line print. It sets the size of every sysmem-vs-VRAM win below.

### 8.2 Where each kind of data should live

| Data | CPU does | GPU does | Home | Why |
|---|---|---|---|---|
| Render targets, depth, static textures and meshes | nothing after upload | reads/writes many times | VRAM, block-linear | ~336 GB/s vs PCIe (GPU-SPEEDUPS §2) |
| Dynamic constant and vertex buffers (D3D11 `MAP_WRITE_DISCARD`) | writes once per frame, never reads | reads a few times | **VRAM through BAR1, WC** (type 1 in GPU-SPEEDUPS §2.2d) | The GPU's reads stay local. The CPU's WC writes stream over PCIe at about the same cost as writing sysmem |
| Upload staging | writes once | the CE reads once | sysmem, write-back, snooped | The async CE (§5.3) pulls it |
| Readback, queries, timestamps | reads | writes | sysmem, `HOST_CACHED` | **Never read BAR1 from the CPU**: WC/UC reads cost microseconds per line |
| Window surfaces drawn by the CPU (GDI) | writes | reads | sysmem (today) | SYSTEM-PERF §3.5 |

This is what the three memory types in GPU-SPEEDUPS §2.2(d) already give
DXVK. Nothing new is needed beyond building them. The tandem point is
type 1: with ReBAR, DXVK's per-frame constant data never crosses PCIe on
the GPU's side.

### 8.3 Large pages for memory both processors touch

- **GPU side:** 64 KiB and 2 MiB GPU pages cut GPU TLB misses 16–512×, and
  each miss currently walks sysmem page tables over PCIe. This is planned
  for VRAM (GPU-SPEEDUPS §2.2b). It is equally possible for **sysmem**
  allocations backed by physically contiguous 64 KiB/2 MiB frames. Until
  VRAM exists, that is the only way to cut walk cost for sysmem textures
  [I].
- **CPU side:** the 160 boot-reserved huge pages (LEASES-EVERYWHERE §5) go
  first to the leased process's large GPU-shared allocations: staging rings
  and BAR1 mappings. BAR1 mappings in 2 MiB CPU pages are just PDE leaves
  over MMIO with the WC PAT [I].
- **Pinned:** GPU-shared sysmem is already never evicted (there is no
  reclaim, LEASES-EVERYWHERE §5). When reclaim arrives, GPU-mapped frames
  must be on the protected list. Moving them would need a GPU TLB
  invalidate first.

| | |
|---|---|
| **Needs** | VRAM types (GPU-SPEEDUPS §2), BAR1 windows (PLAN.md), contiguous-frame allocation for GPU memory, the PCIe link print |
| **Expected benefit** | Dynamic buffers in VRAM: per-draw constant fetch becomes local. Large pages: fewer walks, measured by the random-texture case in GPU-SPEEDUPS §2.4 at 4 KiB, 64 KiB and 2 MiB |
| **Cost** | mostly inside GPU-SPEEDUPS §2. Sysmem big pages ~120 lines. Link print ~10 |
| **Risk** | BAR1 under GSP (PLAN.md hard rules) |
| **Measure** | `vkbench` constant-buffer-heavy case: sysmem vs BAR1-VRAM; texture random-access at three page sizes |

---

## 9. The Radeon 680M

Honest cost and benefit:

| Use | Benefit | Cost | Verdict |
|---|---|---|---|
| Composite the desktop while the 3060 renders | None. The panel is wired to the NVIDIA display engine in this mux position [M], so every composed frame would cross PCIe to the dGPU anyway. The dGPU's compositor work is small, and with direct flip it is zero | A whole second GPU stack: PSP/SMU firmware bring-up, rings, display, a shader compiler for RDNA2 | **no** |
| Video decode (VCN) | M&M needs no video decode as far as known. Unity on Windows decodes video through Media Foundation, which Muninn would have to provide anyway | the same stack plus VCN firmware | **no** |
| Compute offload (12 RDNA2 CUs) | The game uses no compute queue at all (§5.2) | the same stack | **no** |
| Running the panel in Optimus/iGPU mode, so the dGPU can power off when idle | Large idle and battery savings (LEASES-EVERYWHERE §8: `dgpu` off) | AMD display bring-up. It is the opposite of the game path | **later, battery work only** |
| **Put it in PCI D3hot** while unused | Possibly 0.5–2 W of package power back to the shared budget [I]. Whether firmware left it power-gated or idling in D0 is unknown | ~20 lines: the PCI PM capability, PMCSR bits 1:0 = 3. Nothing else touches it | **measure, then keep or drop.** Read RAPL package power with the iGPU in D0, then D3hot, at idle and under a GPU-bound load. Keep the change only if the difference is outside the run-to-run spread |

The same D3hot measurement applies to the MediaTek Wi-Fi (no driver), with
the same rule.

---

## 10. The measurement kit

Everything above names a number. These are what produce them, in order:

1. **GPU timestamps** in the Vulkan driver: `timestamp_valid_bits = 64`,
   `vkCmdWriteTimestamp*` through `REPORT_SEMAPHORE_D` four-word reports
   (GPU-SPEEDUPS §1.6), and the same reports around each submission for the
   kernel's G signal. With this, `DXVK_HUD=fps,frametimes,gpuload` works
   [V for gpuload's source].
2. **Per-thread run time and wake chains** in the scheduler, printed per
   process every 5 s beside `PACE`.
3. **RAPL package and per-core energy, and APERF/MPERF** on every core
   (LEASES-EVERYWHERE §8), on the same 5 s line.
4. **GPU limits and utilisation, read back**: `PERF_RATED_TDP_GET_CONTROL`
   and `GPUMON_PERFMON_UTIL_SAMPLES_V2`.
5. **Firmware facts, printed once at boot:**
   - CPPC `highest_perf` per core;
   - PCIe link speed and width of the dGPU;
   - the EDID's range descriptor;
   - the NPCF `_DSM` functions 0/1/2 (read-only), and the GPS `_DSM`
     supported mask.
6. **One `tandem` line every 5 s**: state (GPU/CPU/Paced), G, W, C, F p50/p99,
   package W, hot-core MHz, GPU limit.

Rules from DESIGN.md apply: interleave conditions, warm clocks first, take
medians, and report nothing smaller than the run-to-run spread.

---

## 11. Ranked plan

Ranked by expected gain for M&M divided by cost, with dependencies
respected. "Owned" means another design holds the mechanism and this one
only depends on it.

| # | What | Gain | Lines | Depends on | Measure |
|---|---|---|---|---|---|
| 1 | **Halt idle cores** (owned: SYSTEM-PERF §2.4) | Boost headroom for hot cores and watts for the GPU, on every workload | ~60 | — | RAPL package W at idle; hot-core APERF/MPERF |
| 2 | **Measurement kit items 1, 5** (GPU timestamps; boot facts: CPPC ranks, PCIe link, EDID, NPCF/GPS `_DSM` reads) | Makes every later row measurable; settles the VRR and link-width questions | ~250 | — | — |
| 3 | **Threads of a process on many cores, IPI wakes, lease-sized processor count, real priorities** (§6.2) | Decisive: from one hardware thread to the machine | ~650–850 | 1 | hand-off µs; DXVK triangle frame time; M&M CPU frame time |
| 4 | **Non-blocking present + 3 images** (§4.2; mechanism GPU-SPEEDUPS §3.5) | Removes the per-frame GPU bubble: 3–10% GPU-bound [I] | ~200 | 2 | GPU idle gaps from timestamps |
| 5 | **Ship a `dxvk.conf`**: `dxgi.maxFrameLatency = 1`, `dxvk.numCompilerThreads = <non-hot CPUs>` | Up to a frame or two less latency, for free | ~20 | 3 | latency proxy: present-to-scanout plus queued frames |
| 6 | **Driver disk cache for compiled shaders** (§7.1) | Second-run compile hitches go to ~0 | ~300 | — | zone-walk p99, run 1 vs run 2 |
| 7 | **Hot-thread ranking and placement, SMT policy** (§6.2.5, §6.3) | Better p99, single-digit p50 [I] | ~250 | 3 | APERF/MPERF on hot cores; p99 |
| 8 | **Bound classifier + CPU-side power policy** (L1/L2 per state, §3.4–3.5) | Watts to whichever side sets the frame time | ~250 | 2, 3, RAPL/CPPC (LEASES-EVERYWHERE row 6) | FPS and package W per state, policy on/off |
| 9 | **GPL (or shader objects) in the driver** (§7.2) | First-run hitches move to loading | ~600–900 | 6 | first-run zone-walk p99 |
| 10 | **Platform levers: ALIB limits through `WMNB`, NPCF boost budget, GPU limit control** (L3–L6) | GPU-bound: up to +20 W GPU budget [V]; mode-level single-digit to ~10% [V] | ~300 | 8, plus each id effect-tested | FPS, RAPL, GPU limit read back |
| 11 | **JIT CPU start ("OS Reflex")** (§4.3.2) | Lower latency in GPU-bound scenes; NVIDIA claims up to 33% for Reflex [V] | ~200 | 2, 4, 8 | present-to-scanout + queue depth |
| 12 | **Transfer queue on an async CE** (§5.3) | Streaming uploads stop stalling rendering | ~400 | VRAM (GPU-SPEEDUPS §2) | upload-while-draw case; zone-transition p99 |
| 13 | **Fullscreen bypass, then direct flip** (owned: SYSTEM-PERF §3.4, PLAN.md page flipping) | Two fewer full-frame copies; one vblank less latency | owned | VRAM for direct flip | present cost µs; latency |
| 14 | **Sysmem big pages for GPU memory; huge pages to the lease** (§8.3) | Fewer GPU walks before VRAM; fewer CPU TLB misses on staging | ~150 | — | texture random-access at 3 page sizes |
| 15 | **iGPU (and Wi-Fi) D3hot** (§9) | 0–2 W [I] | ~20 | RAPL | package W D0 vs D3hot |
| 16 | **VRR on the panel** (§4.6) | Smoothness below 165 FPS | large (display chapter) | direct flip; EDID says yes | frame-interval histogram |
| — | **Not built:** async compute queue; iGPU compositing, decode or compute; fan-curve writes | — | — | — | — |

Rows 1–6 come to about 1,500 lines. They contain the decisive change (3)
and the latency and stutter basics. Rows 7–11 are the tandem policy proper,
about 1,800 lines. Everything from 12 down waits on VRAM or the display
chapter.

---

## Open questions (all marked [V] above)

1. Does GSP-RM 535 reclock the GA106 under load by itself, and at what TGP
   does it run with no platform-request-handler init? (§3.2)
2. Are the ALIB parameter ids 5 / 7 / 6 sustained / slow / fast as Linux
   names them, and what are Armoury Crate's per-mode values on this
   machine? (§3.1, §3.5)
3. Does GSP accept `PERF_RATED_TDP_SET_CONTROL` and
   `PFM_REQ_HNDLR_CONFIGURE_TURBO_V2` from our client, and does either move
   the GPU's power? (§3.3 L5)
4. Does the panel's EDID carry a VRR range, and does its DPCD allow
   MSA-timing-ignored? (§4.6)
5. Does Rembrandt rank its cores through CPPC `highest_perf`? (§6.3)
6. Without GPL, does DXVK 3.2.1 stall the CS thread or skip draws while a
   pipeline compiles? (§7)
7. Does M&M call NVIDIA Reflex? If it does, `VK_NV_low_latency2` in the
   driver replaces row 11's heuristic with the game's own markers. (§4.3)
8. The PCIe link of `01:00.0`: speed and width. (§8.1)
