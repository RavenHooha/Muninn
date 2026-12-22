# Isolating our own drivers: language, hardware, or both (ideas, 2026-12-22)

Research only. Nothing here is decided and no code was changed for it.

**The question.** Muninn's drivers and system services (NVMe, xHCI and
USB, the GPU and GSP, the network cards, the filesystems) are all
written by us, in Rust. Should they be kept apart from each other and
from the core kernel by **language safety**, the way Microsoft
Research's Singularity kept its software-isolated processes apart, or by
**hardware** (page tables, ring 3, the IOMMU), or by both?

**Out of scope:** Windows and Linux binaries. They are arbitrary machine
code, so they stay hardware-isolated. DESIGN.md's "Rejected: single
address space" settled that and this document does not reopen it.

---

## 0. The short answer

1. **Rust already gives Muninn memory safety, whatever the
   architecture.** So "language safety or not" is the wrong question. The
   real question is what contains a component when something fails: its
   `unsafe` core, its logic, the device it drives, the compiler, or the
   CPU's speculation.
2. **The biggest hole has nothing to do with languages. It is DMA.**
   Every bus-mastering device on the laptop can read and write all of
   physical memory today, including the GPU, which runs NVIDIA's closed
   signed firmware. No isolation scheme, language or hardware, means
   anything until the IOMMU (AMD-Vi on this machine) is on. That is
   stage 1 whatever else is decided.
3. **Language isolation in ring 0 is a fault-containment and
   code-structure tool. It is not a security boundary.** Spectre ended
   language-enforced confidentiality within one address space (V8's
   conclusion, section 3). Between components we wrote ourselves, all
   equally trusted, that is acceptable. For anything we did not compile
   from our own source, it is not.
4. **Recommendation: a hybrid (option D).**
   - Confine `unsafe` to a small audited hardware layer, as Asterinas
     does, and write everything else in safe Rust.
   - Take Singularity's *interface* ideas, without its runtime machinery:
     data handed over by ownership, typed channels, no shared mutable
     globals across subsystem lines.
   - Turn the IOMMU on, with one domain per device and deny by default.
   - Move the few components that parse hostile input and are not on a
     hot path into restartable ring-3 hosts: USB enumeration and class
     drivers, filesystems on removable media, and later the network
     protocol stack and TLS.
   - Keep NVMe, the GPU's kernel side and the core in ring 0.
   - Write the components so that which side of the boundary they run on
     is a build-time choice, as Singularity's protection domains and
     Fuchsia's driver-host colocation both allow.
5. **Rejected for now:** RedLeaf/Singularity-style full ring-0 domains,
   meaning private heaps, an exchange heap, proxies and unwinding-based
   recovery. Rejected as a security boundary, and rejected as a
   reliability mechanism until panics in ring-0 drivers are shown to be a
   real problem. Also rejected: a full microkernel. ARCHITECTURE.md's
   "monolithic, not a microkernel" stands for the core.

---

## 1. What exists today

### Where the drivers live

All drivers live in the kernel, compiled in, in one address space, at
ring 0. The tree is 94 files and 87,577 lines. (ARCHITECTURE.md's
"fifteen thousand lines across forty files" is out of date.)

| file | lines | lines mentioning `unsafe` | what the unsafe is for |
|---|---:|---:|---|
| `nvme.rs` | 1134 | 21 | MMIO, doorbells, PRP lists, its own `map_to` calls |
| `xhci.rs` | 1419 | 32 | MMIO, TRB rings, contexts |
| `usb.rs` / `msc.rs` | 801 / 378 | 5 / 7 | descriptor buffers, the bulk data buffer |
| `gpu.rs` | 1130 | 21 | `unsafe impl Send`, mapping frames into user space, freeing frames |
| `gsp.rs` | 5756 | **0** | (pure protocol: rings, framing, RPC) |
| `nvidia.rs` | 454 | **0** | (registers through `aperture.rs`) |
| `aperture.rs` / `dma.rs` | 255 / 250 | 7 / 9 | BAR mapping and caching modes, device buffers |
| `e1000.rs` / `rtl8125.rs` | 401 / 436 | 10 / 17 | MMIO, descriptor rings |
| `net.rs`, `tls.rs`, `x509.rs`, `asn1.rs` | 3,400 together | **0** | (TCP/IP and TLS: hostile-input parsers) |
| `fat.rs`, `vfs.rs`, `pe.rs`, `elf.rs` | 2,470 together | **0** | (format parsers) |
| `aml.rs` | 3787 | 5 | firmware bytecode interpreter |

Some totals:

- About 1,020 lines across the tree mention `unsafe`.
- **40 of the 94 files (23,220 lines) have none at all.**
- The large concentrations are in `user.rs` (127 `unsafe {` blocks),
  `commands.rs` (90), `syscall.rs` (76) and `main.rs` (62).

### Unsafe is already separating from safe code, without a rule

`gsp.rs`, the largest driver file, contains no unsafe code. It talks
through `aperture.rs`, which holds the MMIO, and `dma.rs`, which holds
device memory. That is the shape this document recommends, reached by
accident. Nothing enforces it: no file carries `#![forbid(unsafe_code)]`.

### The unsafe that does not need to be there

Much of the unsafe in the drivers is repetition rather than necessity:

- **Every driver writes its own raw MMIO accessors:** `nvme.rs:160-168`,
  `e1000.rs:113-117`, `rtl8125.rs:100-112` and `aperture.rs:125-131`.
- **Several drivers call `map_to` on the kernel's page tables
  themselves** (`nvme.rs:194`, `nvme.rs:224`). They should go through
  one mapping primitive.
- **Descriptor rings are read through raw pointer arithmetic:**
  `nvme.rs:415`, `e1000.rs:344`, `rtl8125.rs:383`.
- **`dma::Buffer::bytes` (`dma.rs:113`) builds a `&mut [u8]` over memory
  the device can write.** Under Rust's aliasing rules a `&mut` asserts
  that nothing else changes that memory while the reference lives. A
  device can change it at any moment, so the pattern is undefined
  behaviour in principle even when it works in practice. Asterinas
  solves the same problem with "untyped memory": copy plain-old-data in
  and out, and never hand out a reference.

### Devices are given raw physical addresses

Physical addresses go straight onto the bus. Nothing in the kernel
programs the IOMMU:

- `msix.rs:25` and PLAN.md "Next action" item 4 already name the missing
  interrupt remapping.
- `commands.rs:16188` names AMD-Vi as a suspect when an interrupt
  message goes missing.

### A panic anywhere stops the machine

`panic = "abort"` is set in both profiles, and the handler
(`main.rs:5057`) breaks the console locks, writes the transcript and
halts. VFS.md 7.5 already requires that filesystem parsers "never a
panic", because of this.

### The kernel maps all of physical memory

The kernel maps all of physical memory at `phys_offset` (ARCHITECTURE.md,
"Memory"). That makes any kernel bug or speculative read gadget a window
onto everything (section 3).

### No speculation mitigations

There is no speculation mitigation of any kind in the tree. There is no
`lfence`, retpoline, IBPB, STIBP or `SPEC_CTRL` use.

### The hardware

From the Fedora boot captured in `trace-2026-12-18/`:

- **CPU:** Ryzen 9 6900HS, Zen 3+ ("Rembrandt"), family 0x19 model 0x44.
- **IOMMU: AMD-Vi is present and works under Linux.**
  - The IVRS table is there, and the IOMMU is PCI function `00:00.2`.
  - Extended features `0x246577efa2254afa`: PPR, NX, GT, IA, GA, PC and
    GA_vAPIC.
  - Linux ran it with "Default domain type: Translated" and "Interrupt
    remapping enabled".
- **Every device Muninn drives is in its own IOMMU group,** so one DMA
  domain per device is possible on this machine without compromise:

  | device | address | group |
  |---|---|---:|
  | GPU, and its HDA function | 01:00.0 / .1 | 14 |
  | RTL8125 | 02:00.0 | 15 |
  | MT7922 wifi | 03:00.0 | 16 |
  | Micron 2450 NVMe | 05:00.0 | 18 |
  | PSP/CCP | 06:00.2 | 21 |
  | xHCI | 06:00.3 / 06:00.4 | 22 / 23 |
  | xHCI | 07:00.0 / .3 / .4 | 26–28 |

- **The xHCI controllers are USB4 controllers.** USB4 can tunnel PCIe,
  which is how a hostile external device gets onto the bus (Thunderclap,
  section 5). Muninn has no USB4 connection manager, so it sets up no
  tunnels itself. Whether the firmware sets any up before boot is
  **unknown**.
- **The same Linux boot reported this CPU as still exposed** to
  Speculative Return Stack Overflow ("Vulnerable: Safe RET, no
  microcode") and to Transient Scheduler Attacks ("Vulnerable: No
  microcode"). It used retpolines for Spectre v2.

---

## 2. What are we isolating against?

Naming the threats is most of the answer, because each option stops a
different subset.

| | threat | example on this machine |
|---|---|---|
| T1 | hostile **input** reaching our parsers | USB descriptors, a stick's FAT/exFAT/NTFS, network packets, TLS records, X.509, PE/ELF files, GSP RPC replies |
| T2 | a bug in our **unsafe core** | a wrong `map_to`, an off-by-one in a ring, a `&mut` over device memory |
| T3 | a **logic** bug in safe code | a wrong LBA or PRP entry, a panic, an infinite loop, a lock held forever |
| T4 | a hostile or buggy **device or firmware** doing DMA or raising interrupts | GSP firmware (closed), NVMe/NIC/wifi firmware, a USB4 or Thunderbolt peripheral |
| T5 | **foreign programs** attacking the kernel | syscalls, and Spectre from ring 3 |
| T6 | the **toolchain** | rustc or LLVM soundness holes and miscompiles, crates in the kernel |
| T7 | **resource exhaustion** | one component leaking heap or frames, or never yielding |

**The machine has one user, and every driver is our own code.** Our
drivers do not need confidentiality from *each other*. They are equally
trusted, and one leaking another's memory is not an attack anybody is
making.

What matters:

- hostile data reaching privileged code (T1);
- devices (T4);
- programs (T5);
- that today **any one failure stops the whole machine** (T2, T3, T7).

That frames everything below. Between equal-trust components, language
isolation protects against *bugs*. It does not protect against an
*attacker* who already has code running on the CPU. A ring-3 program is
exactly that, and Muninn's purpose is to run other people's programs.

---

## 3. Spectre: why language isolation is not a security boundary

### What the people who tried concluded

**V8 tried to defend one address space in software and gave up.**

- Their 2019 write-up says that in principle untrusted code can read a
  process's entire address space using Spectre and side channels.
- Barriers on every critical branch cost them 2-3x on Octane.
- Their cheaper "poisoning" mitigation cost up to 20% and was still
  incomplete.
- They judged variant 4 (speculative store bypass) infeasible to
  mitigate in software.
- Their conclusion: "the only effective mitigation is to move sensitive
  data out of the process's address space". Chrome "no longer assumes
  language-enforced confidentiality within a renderer process".

The companion paper, McIlroy et al., "Spectre is here to stay" (2019),
built a universal read gadget. It concludes that speculative
vulnerabilities "defeat all language-enforced confidentiality with no
known comprehensive software mitigations".

Chrome's answer was **site isolation**, which is hardware isolation. It
cost 9-13% memory and under 2.25% page-load latency (Reis et al., USENIX
Security 2019). Google paid that because nothing cheaper worked.

### What that means for Muninn

**Components in ring 0 sharing an address space cannot keep secrets
from each other, or from an attacker who can steer speculation in any
of them.** Singularity predates Spectre by a decade. RedLeaf, Theseus
and Asterinas do not claim side-channel resistance. Asterinas's ATC '25
paper treats the CPU as trusted and does not discuss Spectre at all.

**The attacker that matters is a ring-3 program plus a kernel gadget.**
The program runs on the CPU, so it can measure the cache, and it feeds
data that the kernel or a driver indexes with. That is classic Spectre
v1 against the kernel. **It exists in options A, B and D equally**,
because the kernel keeps the physmap and handles syscalls in all of
them. Language isolation in ring 0 neither adds to that risk nor reduces
it.

**What hardware isolation does buy here is a smaller window.** A ring-3
driver host maps its own rings, buffers and registers, not the physmap.
A gadget in a USB descriptor parser running in a ring-3 host can leak
only what that host maps. The same gadget in ring 0 can leak all of RAM.
This is the strongest *security* argument for moving the hostile-input
parsers out of ring 0. It is a real argument, and a narrower one than
"microkernels are safer".

### Mitigations that every option needs

Every option needs a speculation baseline at the ring 3 / ring 0 line:

- index masking on syscall-reachable array accesses (Linux's
  `array_index_nospec`);
- a Spectre v2 mitigation, meaning retpolines, since Zen 3+ has no
  automatic IBRS;
- return stack buffer filling on context switch;
- a decision about SRSO (safe-RET return thunks, or IBPB on entry,
  which Linux calls the heavier option);
- STIBP while SMT is on;
- speculative store bypass disable.

None exist today. **They make every hardware crossing more expensive**,
which matters for section 7. IBPB in particular is expensive. No
measured Zen 3+ figure was found, so `bench.rs` should measure it here
before anything is designed around it.

### The rule this gives

**Nothing that was not compiled from Muninn's own source ever runs in
ring 0.** That covers third-party drivers, eBPF-like extensions,
in-kernel JIT, WASM and plugins. Language isolation is never the
boundary for anything foreign. That is consistent with DESIGN.md, and it
holds even if every component is someday written in Rust.

---

## 4. `unsafe`: how much is unavoidable, and how to confine it

### What cannot be written in safe Rust

- MMIO and port I/O;
- memory a device can write (DMA);
- page tables and CR3, MSRs, CPUID, the IDT, GDT and TSS;
- the context switch and the `syscall` entry stubs;
- allocator internals and frame ownership;
- the IOMMU's own tables;
- firmware calls (UEFI runtime services).

That is all of it. Every one of these can sit behind a safe interface.

### The model: Asterinas's "framekernel"

In Asterinas only the privileged framework, OSTD, may use `unsafe`. Every
service and driver is written entirely in safe Rust. OSTD is 10,571 of
75,285 lines, 14%. By the same paper's count, the trusted fraction is
43.8% in Tock, 62.4% in Theseus and 66.1% in RedLeaf.

OSTD exposes safe types:

- `IoMem` and `IoPort` for registers;
- `DmaCoherent` and `DmaStream` for device memory;
- `UFrame` and `USegment`, "untyped memory" that offers only
  plain-old-data copy in and out;
- `VmSpace`, `IrqLine`, and locks.

Their checker, KernMiri (Miri adapted for a kernel), found **two cases
of undefined behaviour in OSTD**: a data race in a reference-count path,
and mutation through a pointer derived from a shared reference. It
reached 93% line coverage and all 145 unsafe blocks. Even a small,
deliberately audited core had bugs a tool had to find.

### For Muninn: one hardware-access module

Call it `hal`. Everything else is `#![forbid(unsafe_code)]`.

- **`Mmio<R>`.** A mapped register window that knows its own length.
  Typed register offsets, so a read past the BAR is a compile error or a
  refusal, and width-correct volatile access. This replaces the four
  hand-written copies.
- **`DmaBuffer` and `DmaRing<T: Pod>`.**
  - Ownership states: the CPU owns it, or the device does.
  - Volatile, index-checked descriptor access.
  - **The device-visible address is only obtainable from the buffer
    itself.** Safe code never handles a `u64` physical address, so "a
    PRP entry pointing at the kernel" cannot be expressed in safe code.
  - No `&mut [u8]` over device-writable memory.
- **`IommuDomain`** (section 5): map and unmap, read-only or read-write.
- **`IrqLine`**, wrapping MSI-X through the remapping table.
- **Mapping goes through one primitive.** `aperture::map` already
  exists. Drivers stop calling `map_to` themselves.
- **No `unsafe impl Send` in drivers.** A struct holding raw pointers
  becomes a struct holding the `hal` types, which are `Send` for a
  reason the `hal` writes down once.

### DMA lifetimes need ownership, not guards

`mem::forget` is safe in Rust. So an API that relies on a guard's
destructor to stop an in-flight transfer before the buffer is freed is
unsound: forget the guard, free the buffer, and the device writes into
whatever owns those frames next (the Embedded Rust Embedonomicon's DMA
chapter, and the `embedded-dma` crate's `'static` buffer traits).

The sound shapes are:

- the transfer *takes ownership* of the buffer and gives it back on
  completion; or
- the buffer is `'static`.

`dma.rs` happens to be close to the second shape: a bump allocator,
"never reused". `gpu.rs` does free frames, so a typed rule is needed
there.

### Cheapest first step

Put `#![forbid(unsafe_code)]` at the top of the 40 files that already
have no unsafe. Lint attributes work per module. That costs nothing and
locks the status quo in, so `gsp.rs` or `tls.rs` cannot quietly gain
unsafe.

### What a bug in the `hal` can do

Anything: ring 0, the physmap, every device. **The point of the `hal`
is not that it cannot fail. The point is that it is the only place that
can fail that way.** That makes it small enough to review line by line,
test under Miri-style checking, and fuzz at its interfaces.

---

## 5. DMA and the IOMMU

### Where language safety stops

Language safety ends at the PCIe link. Four cases on this machine:

- **NVMe.** `nvme.rs:975` writes page addresses into a PRP list. One
  wrong entry and the drive writes your file over the kernel's page
  tables. No type system sees the device do it.
- **xHCI.** TRBs carry physical addresses the controller dereferences.
- **The network cards.** Descriptors name buffers. The cards' firmware
  is not ours.
- **The GPU.** The GSP is a RISC-V processor running **NVIDIA's closed,
  signed firmware**, the largest body of code on the machine that we
  cannot read. The GPU and its copy engines are bus masters. PLAN.md
  says what Muninn is for: "nothing running that we did not put there,
  and nothing leaving it that we did not send". Without an IOMMU that is
  not true at the bus level. Turning on the IOMMU is how that promise
  gets kept against firmware.

**Ring-3 drivers without an IOMMU isolate nothing.** A user-mode driver
that can program a device to DMA can write anywhere, so it is ring 0 in
everything but name. Every microkernel that takes driver isolation
seriously assumes an IOMMU:

- seL4 and Hubris assume an MMU-equivalent;
- Fuchsia's Zircon makes DMA a capability. A driver holds a **BTI** (bus
  transaction initiator) object created from an IOMMU handle and the
  device's bus ID, and can only *pin* memory objects it already holds,
  getting device addresses back.

Muninn should copy that shape: **DMA is a grant, held as a handle, not
an address.**

### An IOMMU is necessary, not sufficient

Thunderclap (Markettos et al., NDSS 2019) built a malicious peripheral on
an FPGA and broke the IOMMU protection of macOS, FreeBSD and Linux. It
used ways the OS used the IOMMU, not flaws in the IOMMU itself:

- **Sub-page sharing.** IOMMU granularity is 4 KiB. A DMA buffer that
  shares a page with kernel data exposes that data. `dma.rs` already
  allocates whole pages, so keep that as a rule. Never DMA-map a page
  that holds a kernel structure, a network buffer allocated next to a
  socket object, or anything from the heap.
- **Deferred invalidation.** Linux's default is "lazy" (the dmesg here
  says "DMA domain TLB invalidation policy: lazy mode"), so an unmapped
  page stays reachable for a window. Muninn should invalidate strictly
  on unmap, or never unmap and use static pools (below).
- **Devices trusted with ATS** (address translation they cache
  themselves). Leave ATS off.
- **Map read-only wherever the device only reads.** That covers NVMe
  write data, transmit buffers and command rings the device consumes.
  AMD-Vi page entries carry separate read and write permissions.

### What Muninn must build for AMD-Vi

A VT-d version would follow the same trait for Intel machines. Both
should be checked in QEMU, which emulates `amd-iommu` and `intel-iommu`,
before hardware. Whether WHPX exposes a virtual IOMMU is **unknown**.

1. **Parse IVRS:**
   - the IVHD blocks (types 10h, 11h and 40h), which give the IOMMU's
     MMIO base and the device entries (ranges, aliases);
   - the special devices (IOAPIC, HPET);
   - the IVMD unity-map ranges that some devices need left mapped.
2. **The device table.** One 32-byte entry per bus/device/function. It
   can be sized to the bus range in use instead of the full 2 MiB.
3. **Per-domain I/O page tables** in AMD's v1 format, with 2 MiB pages
   where possible (below).
4. **The command buffer:** `INVALIDATE_DEVTAB_ENTRY`,
   `INVALIDATE_IOMMU_PAGES` and `COMPLETION_WAIT`.
5. **The event log.** `IO_PAGE_FAULT` reports the device, the address and
   the access. In Muninn's habit it goes into the boot transcript naming
   the driver: print what the hardware said.
6. **Interrupt remapping.** An entry per MSI or MSI-X vector, so a device
   can raise only the vectors it was given. That closes PLAN.md Next
   action 4, and `msix.rs` would allocate through it.

### Order matters

The IOMMU comes up, then each device's domain is created, and only then
does `pci::enable` set bus mastering. A device mastered before its
domain exists is unconstrained.

Also add a deliberate-fault check in the style of `crash pf`: tell a
device to DMA outside its domain and require the boot to report an
`IO_PAGE_FAULT` instead of corruption. A protection nobody has seen
refuse something is a protection that does not work.

### The GPU under an IOMMU

The GPU's own page tables (`nvmmu.rs`) would hold I/O virtual addresses
instead of physical ones. The least disruptive mapping is identity
(IOVA = PA) but *only for granted pages*: GPU code changes not at all,
and the domain still refuses everything else. nouveau and nvidia both
run with the IOMMU on, so the hardware tolerates it.

### Cost

**IOTLB misses are the real cost of an IOMMU, not the page walks.**

- **ixy:** a TUM thesis on the ixy user-space drivers, in C and Rust,
  found no significant performance cost with the IOMMU on, using 2 MiB
  pages.
- **The "IOTLB wall":** a 2023 PeerJ paper shows 4 KiB mappings losing
  throughput at 100G and above, and hugepage-backed buffers recovering
  it.
- **Asterinas:**
  - mapping per I/O caused "considerable" degradation for both network
    and block devices;
  - static pooling (map once at initialisation) brought Nginx and Redis
    to near zero, at worst 2.3%;
  - SQLite still showed up to 8.3%, which they attribute to incomplete
    pooling in the block driver.

### The decision the page cache forces

VFS.md 3.1 hands page-cache frames straight to the controller ("physical
frames in, no bounce copies"). Under an IOMMU that means one of three
things:

- **(a)** map and unmap per I/O, which is the slow path;
- **(b)** keep the page cache in one region mapped into the storage
  domains up front, so the disk can reach cached file data but nothing
  else;
- **(c)** bounce-copy.

**(b) is the right trade.** It is how Asterinas's static strategy
applies here, and a disk that can reach the page cache is a much smaller
thing than a disk that can reach the kernel. Put it in VFS.md when the
page cache is built.

### Who else needs the IOMMU

GUESTS.md's tier 2 (Windows and Linux guests under SVM) needs the same
IOMMU for device passthrough, and interrupt remapping for posted
interrupts. **This work is shared with the hypervisor chapter, not
spent only on isolation.**

---

## 6. Other trust: toolchain, panics, resources, recovery

### The toolchain

Language isolation trusts all of these:

- rustc and LLVM;
- `core` and `alloc`;
- every crate compiled into the kernel: `x86_64`, `spin`,
  `bootloader_api`, `uart_16550`, the font crate and `nvpush`.

rustc has long-standing soundness holes. Issue #25860 (implied bounds,
open since 2015) is what the `cve-rs` crate uses to produce buffer
overflows and segfaults in code with no `unsafe` in it (RUSTSEC-2025-0028
marks it "unsound").

**Two things keep this tolerable for Muninn:**

- Exploiting a soundness hole means *writing* adversarial Rust. Data
  cannot trigger it. With only our code in ring 0, a hole is a bug
  class, not an attack path. That is one more reason for the section 3
  rule.
- Singularity trusted its Bartok compiler the same way. Its authors
  listed hardware isolation as defence in depth "against failures in
  the software mechanisms" ("Deconstructing Process Isolation", 2006).

**One concrete gap:** `rust-toolchain.toml` says
`channel = "nightly"` with no date. Every clone and every CI run can
compile the kernel with a different compiler. Pin a dated nightly. That
is cheap, and it also makes "the image is older than the sources"
reasoning reliable.

### Panics

Today a panic is the end of the machine. Containing a panic in a ring-0
component would need one of three things:

1. **Unwinding in ring 0.** Theseus does it, and RedLeaf recovers
   domains with it. The costs:
   - an unwinder and `.eh_frame` in the kernel;
   - unwinding through code that was halfway through changing an
     invariant;
   - `spin::Mutex` has no poisoning, so a lock held at panic time stays
     held.

   Burtsev et al. ("Isolation in Rust: What is Missing?", PLOS '21) say
   that isolation in Rust "is possible but requires complex, ad hoc, and
   arguably error-prone mechanisms". This is the expensive one.
2. **Make ring-0 components panic-free by construction.** Clippy lints
   `indexing_slicing`, `unwrap_used`, `expect_used`, `panic` and
   `arithmetic_side_effects` on the `forbid(unsafe)` modules, with a
   link-time no-panic check where it can be had. VFS.md already demands
   this of filesystem parsers. It is a discipline, so it fails quietly.
3. **Run the component in ring 3.** Muninn already proved "a fault from
   ring 3 ends the program, not the machine". A ring-3 host can abort,
   and the kernel cleans up.

Midori's error model is the right philosophy. A bug *abandons* the unit
it happened in, immediately, without running any more of its code, and
isolation is what makes abandonment cheap. Midori's drivers ran as
isolated user-mode processes. **Muninn has no cheap unit of abandonment
in ring 0, and one in ring 3 for free.**

### Recovery needs the device, not just the code

Restarting a crashed driver requires all of these:

- discard its state without touching anyone else's: heap isolation in
  RedLeaf, the address space in ring 3;
- **stop the device** with a function-level reset or a D3hot cycle.
  `pci.rs` already has both levers;
- **revoke its DMA domain before its memory is reused**, or the device's
  last in-flight writes land in somebody else's frames.

The last item is only possible with an IOMMU. That is the other reason
it comes first.

### Shared locks

A component that dies holding a kernel lock deadlocks everyone. NVMe
today is "a global behind a mutex". Singularity's answer was no shared
memory between processes: channels and an exchange heap with single
ownership. The cheap version for Muninn is a code rule. **A component
never holds a lock across a call into another component, and talks to
it through owned messages.** That gets most of the structure without
Singularity's runtime.

### Resource exhaustion

There is one kernel heap, so one leaking component starves all of them.
Tock says outright that capsules, its language-isolated kernel
components, "must be trusted for system liveness". A ring-3 host can be
given a **lease** (DESIGN.md): memory, cores and interrupts, accounted
and revocable. That is the same object Muninn already has, put to one
more use.

Ring-0 domains would need per-domain allocators, as RedLeaf has, to get
the same thing.

### Livelock

PLAN.md Next action 3 records that a syscall runs with interrupts off
from end to end. A driver spinning inside one cannot be preempted. A
ring-3 driver can always be preempted and killed.

---

## 7. What the crossings cost, at the speeds Muninn needs

### Numbers

| what | cost | source |
|---|---|---|
| thread switch, same address space | 53-62 cycles | DESIGN.md, under a hypervisor |
| address-space switch with no PCID, measured as TLB refill | ~0.9-1.9 µs for a 1-8 MB working set | PLAN.md `tlbcost` |
| seL4 IPC call, x86-64, other address space | 741-791 cycles | sel4.systems (Haswell; Skylake without Meltdown mitigation) |
| RedLeaf cross-domain call (language) | 124 cycles; 141 passing an `RRef`; 279 via a shadow domain | RedLeaf, OSDI '20 |
| seL4 on RedLeaf's machine | 834 cycles | same table |
| hardware crossing if the switch instruction cost **zero** | 178-209 cycles (saving and restoring registers) | Li et al., PLOS '21 |
| language crossing, unwind-based | 16-18 cycles | same group, 2021 |
| Singularity, hardware vs software isolation | 25-33% vs under 5% on an IPC-heavy macrobenchmark | Aiken et al., 2006 |

**Mitigations make hardware crossings dearer** (section 3, IBPB and
SRSO). They do nothing to language crossings, which also do not protect
against speculation. Muninn has not measured a syscall round trip or a
ring-3 IPC on the laptop. That is stage 0.

### The honest reading

**Language crossings are 5-50 times cheaper than hardware crossings.**
That only matters when a component crosses often per unit of useful
work. So go device by device.

#### NVMe

The Micron 2450 is a DRAM-less client drive. Its rated random-read IOPS
was not checked, so measure it with the existing driver.

- **At 4 KiB random reads.** At a few hundred thousand IOPS the budget is
  a few µs per I/O. A ring-3 driver adds a second wakeup (interrupt →
  driver → client), roughly 1-2 µs, against device latency in the tens
  of µs. That is a few percent of latency, but a large fraction of a
  core at saturation.
- **At game loading.** Game loading, which VFS.md 6.3 says is the case
  that matters, is large sequential reads. Crossings per byte are
  negligible.
- **What SPDK shows.** User-space NVMe can beat the kernel's, when the
  driver owns the queues and polls.

So ring 3 is *possible* for NVMe. **It is still the wrong place:**

- NVMe is the root device under the page cache, so it is in the TCB
  regardless;
- it does not parse hostile input; the drive's firmware is handled by
  the IOMMU instead;
- it is the hot path of "whatever you are running gets the machine".

Keep it in ring 0, behind the `hal` and an IOMMU domain.

#### GPU

**The per-frame hot path does not go through the kernel at all once
NVK's shape is in.** Push buffers live in GPU virtual memory and are
rung through a user-mapped doorbell (PLAN.md "The road to the game":
"queue = channel + userspace USERD/doorbell").

The kernel does memory binding, synchronisation objects and page flips:
tens of operations per frame, not thousands. A ring-3 GPU host would
cost little per frame. Against it:

- it is tightly coupled to frame ownership and to mapping memory into
  user space (`gpu.rs` with `user::map_frames_at`);
- the bigger GPU risk is GSP firmware, which only the IOMMU addresses.

Keep it in ring 0 through the first triangle. `gsp.rs` is already
unsafe-free and RPC-shaped, so it is the GPU piece that could move later.

#### Network

The RTL8125 at 2.5 Gb/s is about 0.2 million packets per second at 1500
bytes and about 3.7 million at minimum size. Ring-3 stacks (DPDK, ixy)
reach line rate far above that with batching. The extra latency is a few
µs against internet round trips of tens of milliseconds.

**Everything the network brings in is hostile.** `net.rs`, `tls.rs`,
`x509.rs` and `asn1.rs` are about 3,400 lines of parsers of attacker
data running in ring 0 with the physmap. They are safe Rust, which is
good, and they are still exactly what section 3 says to move out. TLS in
a kernel is unusual in any case. **A strong candidate for ring 3, after
the IOMMU.**

#### USB

The rates are low: HID polls at up to 1 kHz, and mass storage moves
64 KiB per bulk transfer. USB is the textbook hostile-input boundary:
malicious descriptors, BadUSB, fuzzing rigs that pretend to be any
device. `xhci.rs` is "the largest single file and cost the most
debugging" (ARCHITECTURE.md).

Split it:

- **ring 0, behind the `hal` and IOMMU:** the host-controller core,
  meaning rings, DMA and slots;
- **ring-3 host:** enumeration, descriptor parsing, hubs (still to come)
  and the class drivers (HID, mass storage).

The cost is negligible.

#### Filesystems on removable media

VFS.md 7.5 already names "a user-mode driver host for removable-media
formats" as the escape hatch. VFS.md's own design makes it cheap. With
`map` (iomap), **file data never passes through the driver**: the driver
returns extents and the page cache does the I/O. A ring-3 filesystem
driver crosses per lookup and per extent, not per byte. The internal
NTFS volume belongs to another OS and is hostile-ish too.

#### AML, HDA, audio

- **AML** is the firmware's own bytecode. The firmware already runs SMM,
  so there is no trust to gain. Keep it in ring 0.
- **HDA and audio** do not take hostile input. Keep them in ring 0.

---

## 8. The options

### A. Status quo: monolithic, ad hoc unsafe, no IOMMU

- **Security:**
  - T1: Rust's memory safety, applied everywhere, is real and is most
    of what any option buys.
  - T2: unsafe is scattered.
  - T3: any panic halts the machine.
  - T4: **wide open**.
  - T5: there is no Spectre mitigation at all.
- **Performance:** best possible; no crossings.
- **Cost:** none.
- **Fit:** fine for a research kernel booted from a stick. **Not fine
  for "nothing running that we did not put there"** while closed GPU
  firmware can write all of RAM.

### B. Language-isolated components in ring 0

**B1 is the framekernel discipline** (Asterinas):

- one `hal` holding all unsafe; everything else forbids it;
- typed MMIO and DMA;
- still one heap, panic = abort.

**B2 is full domains** (Singularity, RedLeaf):

- private heaps and an exchange heap with ownership tracking;
- typed channel contracts, proxies on every call;
- unwinding recovery and per-domain resources.

On security:

- **B1** shrinks T2 to one reviewable place. It makes "a device address
  from nowhere" impossible to write in safe code, which pairs with the
  IOMMU for T4. It does nothing for T3 containment, T5, T6 or T7.
- **B2** adds containment and restart for T3 and T7, against bugs only.
  It is no boundary against speculation (section 3) or the toolchain
  (section 6).

On performance:

- **B1** costs nothing at run time.
- **B2** costs about 100-300 cycles per proxied call, plus ownership
  bookkeeping. That is cheap next to hardware crossings, and not free.

On cost and fit:

- **B1 is weeks.** It is mostly moving existing unsafe into one place and
  adding lints, and it fits everything Muninn already believes.
- **B2 is months and a permanent tax.** It means an exchange heap, proxy
  generation, an in-kernel unwinder and per-domain allocators, and
  Burtsev et al. say Rust is missing pieces for it. Its main prize is
  restart in ring 0, which ring 3 provides already for the components
  most likely to need it.

### C. Hardware-isolated user-space drivers (seL4, Hubris, Redox, Fuchsia, DriverKit)

- **Security:** strongest for T1, T3 and T7. Each host maps only its own
  memory, so Spectre exposure is smaller and restart is real (Hubris's
  supervisor). It needs an IOMMU to mean anything (T4). T5 is unchanged
  for the core.
- **Performance:**
  - for NVMe, at most a few percent of latency, but a meaningful CPU cost
    at saturation;
  - negligible for USB, filesystems over iomap, and networking at
    2.5 Gb/s;
  - the GPU hot path is unaffected anyway.
- **Cost:** large, if *everything* moves. That needs:
  - a driver-host process type;
  - grants for MMIO, DMA and IRQs as handles;
  - interrupt delivery to ring 3;
  - shared-memory rings;
  - a restart supervisor;
  - reworking every driver and the VFS and block-layer boundaries.
- **Fit:** it contradicts ARCHITECTURE.md's load-bearing "monolithic,
  not a microkernel" for the core, and costs most where Muninn wants
  speed most.

### D. Hybrid (recommended)

- **B1 everywhere**, plus Singularity's interface discipline (owned
  messages, no cross-component locks) as code rules rather than runtime.
- **The IOMMU on**, deny by default, one domain per device, interrupt
  remapping.
- **C only for the hostile-input, low-rate components:** USB enumeration
  and class drivers, removable-media filesystems, later the network
  stack and TLS.
- **Components written against the same traits either way**, so
  placement is a build-time choice. Singularity let a deployment put
  processes in ring 0 or in a hardware protection domain; Fuchsia
  colocates drivers in one host "for performance" or splits them "for
  security or stability", and says plainly that colocated drivers are
  one trust domain.

Assessment:

- **Security:** T4 closed by the IOMMU. T2 confined. T1 contained where
  the input is hostile. T3 and T7 restartable where it matters most. T5
  needs the speculation baseline regardless. T6 accepted, because only
  our code is in ring 0.
- **Performance:** hot paths (NVMe, the GPU kernel side, the scheduler)
  stay at ring-0 cost. The crossings land where rates are low.
- **Cost:** the IOMMU, B1, and **one** driver-host mechanism. Most of
  that mechanism Muninn needs anyway: user-mapped GPU doorbells, the
  io_uring-shaped rings from the Performance decisions, and device
  passthrough for GUESTS tier 2.
- **Fit:** keeps "monolithic" for the core and "whatever you are running
  gets the machine" for the hot paths. It makes PLAN.md's privacy
  promise true at the bus. A driver host must be **visible**, a named
  process holding a lease, because "no background anything" means
  nothing runs that the user cannot see.

### Summary

| | A | B1 | B2 | C | **D** |
|---|---|---|---|---|---|
| DMA (T4) | open | open without IOMMU | open without IOMMU | needs IOMMU | **IOMMU** |
| unsafe confined (T2) | no | yes | yes | yes, per host | **yes** |
| hostile-input blast radius (T1) | all RAM | all RAM | all RAM (speculation) | the host | **the host, where it matters** |
| a crash (T3) | machine | machine | the domain | the host | **the host for the risky parts; the machine for the core** |
| Spectre between components | n/a | none | none | yes | **where it matters** |
| hot-path cost | 0 | 0 | small | real | **0** |
| build cost | 0 | weeks | months+ | many months | **weeks + the IOMMU + one host mechanism** |

---

## 9. Why D, and what would change the answer

**Why D:**

- The safety Singularity bought with Sing# and a verified runtime,
  Muninn already has from Rust at no runtime cost.
- What Singularity's *architecture* added on top was containment.
  Against bugs, containment is worth most for the components that eat
  hostile input. Against attackers it needs a hardware boundary, because
  of Spectre.
- Those components are also the ones with low rates, so the hardware
  boundary is cheap exactly where it is needed.
- The fast components are our own code processing our own data. Ring 0
  with a confined `hal` and an IOMMU domain is the right trade for them.

**What D does not do:**

- It does not make the core kernel smaller.
- It does not protect against the CPU (the speculation baseline is a
  separate job).
- It does not protect against the compiler.

**This would be wrong if:**

- **Measurement shows ring-3 crossings costing far more than estimated
  on the laptop**, for instance because IBPB and SRSO mitigations are
  required on every entry. Then the network stack might stay in ring 0
  under B1, and only USB and removable filesystems move.
- **Ring-0 driver panics turn out to be frequent in practice.** Then
  B2-style recovery for NVMe and the GPU earns its cost. The boot
  verdict and hang reports are where that would show.
- **Anything foreign is ever wanted in ring 0.** Then it gets C, never
  B, without exception.

---

## 10. What must be true before any of it is safe

1. **AMD-Vi is on.**
   - One domain per device, deny by default, set up before bus
     mastering.
   - Interrupt remapping on.
   - Strict invalidation, or static pools that are never unmapped.
   - ATS off.
   - The event log reported in the boot verdict.
   - A deliberate out-of-domain DMA proved to be refused.
2. **Device addresses come only from typed DMA handles.** No `u64`
   physical address in safe code. DMA buffers are whole pages, never
   shared with kernel data. Read-only mappings wherever the device only
   reads.
3. **`unsafe` lives only in the `hal`.** Every other module carries
   `#![forbid(unsafe_code)]`. Every unsafe block carries a SAFETY
   comment. The pre-commit hook in `githooks/` refuses unsafe outside
   the `hal`.
4. **No references over device-writable memory.** Use copy in and out,
   or volatile access (fixing `dma.rs:113`'s pattern).
5. **DMA ownership is by move or `'static`**, never by guard.
6. **A pinned toolchain** (a dated nightly), and an audit of the crates
   compiled into ring 0.
7. **A panic policy per placement.** Ring-0 components are panic-free
   by lint. Ring-3 hosts abort and are restarted.
8. **The speculation baseline at the ring 3 / ring 0 line**, measured:
   - v1 index masking;
   - retpolines;
   - return stack buffer filling;
   - an SRSO decision;
   - STIBP and SSBD.
9. **Restart is device-correct.** A function-level reset or D3hot cycle,
   then the DMA domain revoked, then the memory freed, in that order.
10. **Driver hosts hold leases**, so their memory, cores and interrupts
    are accounted, revocable and visible.

---

## 11. A staged plan

Each stage ends in something that visibly works, per PLAN.md.

### Stage 0: measure

Use `bench.rs`/`pmu.rs` on the laptop for:

- a syscall round trip;
- a ring-3 to ring-3 handoff through the kernel;
- IBPB;
- an address-space switch.

Done when DESIGN.md gets a table of real crossing costs to argue from.
Days.

### Stage 1: lock in what is already true

- `#![forbid(unsafe_code)]` on the 40 unsafe-free files.
- Pin the nightly.
- Clippy no-panic lints on the filesystem and network parsers.

Done when the hook refuses a commit that adds unsafe to `gsp.rs`. Days.

### Stage 2: the IOMMU

AMD-Vi as in section 5, in this order:

1. in QEMU with `-device amd-iommu` (or `intel-iommu` to exercise the
   trait), then on hardware;
2. interrupt remapping;
3. NVMe first, then xHCI, the NICs and the GPU.

Done when the boot verdict carries "a device is refused memory it was
not given", proved by a deliberate fault. **Weeks. The most important
stage in this document.**

### Stage 3: the `hal`

- Typed `Mmio`, `DmaBuffer` and `DmaRing`, IOMMU domains, IRQ lines.
- Move the drivers' raw MMIO, `map_to` and ring pointer arithmetic into
  it, one driver at a time, starting with `e1000.rs`, the smallest.

Done when every driver file forbids unsafe. Weeks.

### Stage 4: interface discipline

- No lock held across a component boundary.
- Blocks, extents and messages handed over by ownership.
- The VFS's `BlockDevice` and `Volume` traits (VFS.md section 3) written
  so a proxy can stand behind them.

This gets done as the VFS rework happens anyway.

### Stage 5: one driver host

The mechanism, built once:

- a ring-3 process holding grants for MMIO, DMA and IRQs as handles;
- shared rings to the kernel;
- a lease;
- a supervisor that resets the device, revokes the domain and restarts
  the host.

The first tenant is **USB enumeration and class drivers**. Done when a
deliberately malformed descriptor (the `faulter` habit) kills the host,
the controller is reset, and the keyboard works again without a reboot.

### Stage 6: more tenants, by evidence

- Removable-media filesystems first (cheap, because of iomap).
- Then the network stack and TLS, if stage 0's numbers allow.

Each move is a build-time placement change, not a rewrite. NVMe and the
GPU stay in ring 0 unless the boot verdicts and hang reports say
otherwise.

---

## Sources

- **Singularity**
  - Hunt & Larus, "Singularity: Rethinking the Software Stack", OSR 2007.
  - Aiken, Fähndrich, Hawblitzel, Hunt & Larus, "Deconstructing Process
    Isolation", MSPC 2006 (hardware isolation 25-33% vs software under
    5%; protection domains as an optional hardware layer).
- **Midori:** Joe Duffy, "The Error Model" (2016): abandonment, and
  drivers as isolated user-mode processes.
- **Theseus:** Boos et al., OSDI 2020.
- **RedLeaf**
  - Narayanan et al., OSDI 2020 (124/141/279-cycle cross-domain calls;
    seL4 834).
  - Li et al., "Understanding the Overheads of Hardware and
    Language-Based IPC Mechanisms", PLOS '21.
  - Burtsev et al., "Isolation in Rust: What is Missing?", PLOS '21.
- **Asterinas:** Peng et al., USENIX ATC 2025 (OSTD 14% TCB, untyped
  memory, IOMMU static pooling, KernMiri).
- **Tock:** design documentation (capsules trusted for liveness;
  processes isolated by the MPU).
- **Hubris:** Oxide reference (MPU-isolated tasks, supervisor restarts
  drivers).
- **Fuchsia:** DFv2 driver framework, RFC-0126 (colocated drivers are
  one trust domain), and Zircon's bus transaction initiator object.
- **seL4:** sel4.systems performance page (x86-64 IPC 741-791 cycles).
- **Spectre**
  - V8, "A year with Spectre: a V8 perspective" (2019).
  - McIlroy et al., "Spectre is here to stay" (arXiv 1902.05178).
  - Reis et al., "Site Isolation", USENIX Security 2019 (9-13% memory).
  - Linux kernel documentation, Speculative Return Stack Overflow.
- **DMA and the IOMMU**
  - Markettos et al., "Thunderclap", NDSS 2019.
  - TUM thesis on ixy with the IOMMU (2019).
  - "Overcoming the IOTLB wall", PeerJ CS 2023.
  - The Embedded Rust Embedonomicon, DMA chapter, and the
    `embedded-dma` crate.
- **Rust:** rust-lang/rust#25860, `cve-rs` / RUSTSEC-2025-0028.
- **Why drivers:** Swift et al., Nooks, SOSP 2003 (drivers 85% of
  recently reported Windows XP failures); Chou et al. 2001 (Linux driver
  error rate seven times the rest of the kernel).
- **This machine:** `trace-2026-12-18/dmesg.txt` and `lspci-all.txt`
  (CPU, IVRS and AMD-Vi features, IOMMU groups, speculation status).
