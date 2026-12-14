# How Muninn works

Fifteen thousand lines of Rust across forty files. This describes what
each part does, why it is built that way, which choices are load-bearing,
and where it is still thin.

PLAN.md says what we are building and in what order. DESIGN.md holds the
numbers that came off real hardware. This says how the thing is put
together.

---

## The one idea

**Whatever you are running gets the machine. Everything else gets out of
the way or does not exist.**

That is not a slogan about aesthetics, and it is the reason several
things below look unusual. A core running one task takes no timer
interrupts. A lease over cores is an ordinary operation, not an obscure
boot parameter. There is no daemon, no indexer, no background anything —
not because they were cut, but because nothing has justified being added.

---

## The boot, end to end

1. **The bootloader** (`bootloader` crate, UEFI and BIOS images) loads
   the kernel, hands over a memory map, a framebuffer, and the address it
   mapped all of physical memory at.
2. **`gdt::init`** installs segments and a task state segment. The
   double-fault handler gets a stack of its own here, because a double
   fault with no separate stack is a triple fault and a triple fault
   tells you nothing.
3. **SSE is enabled** (`percpu::enable_vector_instructions`). The kernel
   is built soft-float and never uses a vector register; every Windows
   binary uses them from its first instruction.
4. **`syscall::init`** turns on the `syscall` instruction and points it
   at the stub.
5. **Memory** comes up: a frame allocator over the bootloader's map, then
   a heap, then `Box` and `Vec` work.
6. **Interrupts**: the IDT, then the local APIC, then the timer.
7. **Devices**: PCI enumeration, NVMe, xHCI and USB, PS/2, I2C.
8. **The filesystem layer** mounts every FAT32 volume it can find.
9. **Checks run throughout**, each recording a pass, a failure, or "this
   machine cannot do that". The boot ends with a verdict of N of N.
10. **Programs run** — built-in, loaded, and Windows.
11. **The verdict and the whole boot transcript are written to the USB
    stick**, because the machine this is really for has no serial port.
12. **A shell**, and `poweroff` turns the machine off through ACPI.

---

## Memory (`memory.rs`, `heap.rs`)

A physical frame allocator over the bootloader's memory map, able to hand
out 4 KiB frames and 2 MiB huge pages. Page tables are managed through
the `x86_64` crate's `OffsetPageTable`, which works because the
bootloader maps all of physical memory at a known offset — so a page
table at physical address P is readable at `phys_offset + P`.

The heap is a free-list allocator. It had one memorable bug: `take()`
skipped any block whose alignment padding was non-zero but smaller than
the minimum block size. Once the free list collapsed to a single large
block, every 64-byte-aligned allocation failed with 128 MiB free, and SMP
died on a 320-byte `Box`. It now advances to the next boundary leaving a
gap it can give back.

**Load-bearing:** huge-page support exists from the start. A virtual
memory layer written for 4 KiB only has to be reworked to add them, and
2 MiB pages are most of what keeps TLB pressure down for anything with a
large working set.

---

## Interrupts and time (`interrupts.rs`, `apic.rs`, `time.rs`)

The IDT has handlers for the faults that matter. The **fatal** ones go
through naked assembly stubs that push all sixteen registers before
calling into Rust, so a fault dump shows the whole machine state rather
than the five words the processor pushes. Vectors without an error code
push a zero so every handler sees the same frame shape.

A fault report prints registers, CR3, the ring it came from, and the top
of the stack. It **breaks the screen and serial locks first**: a fault
can land on a thread that is halfway through printing, and a handler that
blocks on a lock whose owner will never run again is a machine that locks
up with nothing on screen. We are halting anyway.

`crash pf|gp|ud|div` at the prompt faults on purpose. A debugger nobody
has run is a debugger that does not work.

**Time** is the TSC, calibrated against the 8254 — and that calibration is
load-bearing in a way that is easy to miss. Every device timeout and the
preemption window are written in milliseconds, so one bad measurement
does not fail by itself, it fails as half a dozen dead devices. For
months this wrote mode 1 to the PIT while its own comment said mode 0; in
mode 1 the output pin starts high, the poll loop raced it, and on the
boots it lost the measurement came back a million times too small. It was
positive, so it passed. The lesson is in the shape rather than the
register: a measurement nothing downstream can sanity-check is a
single point of failure wearing the costume of a detail. It is now bounded
to a range a real processor can be in, and an answer outside that range is
reported as no answer.

On the laptop this reads 3.294 GHz, and the hardware dump carries both the
frequency and what it makes of a 200 ms window - 658,800,600 cycles, where
the boots that lost every device computed zero. Several hardware boots have
since come up clean where they used to fail often. That is good evidence
rather than proof: the fault depended on PIT clock phase, so it was never
certain to fire on any given boot.

The local APIC timer is one-shot — armed when something needs it, silent otherwise. That is the
tickless design and it is why `disarmed: 0 interrupts in the next billion
cycles` is a check rather than a comment.

**The APIC's mode is an atomic, not a mutex.** `rearm` and `eoi` are both
called from inside the timer handler, and a lock there is a deadlock with
a delay fuse: the handler interrupts whatever held it and spins for a
thread that cannot run until the handler returns.

---

## Scheduling (`thread.rs`, `percpu.rs`, `lease.rs`, `runqueue.rs`)

A thread is a stack pointer. Everything else lives on the stack it points
at. `switch` saves six callee-saved registers, swaps stacks, and returns
onto the other thread's stack — the `ret` at the end jumps to whatever
that stack has at the top.

`switch` takes the RFLAGS image to restore **as an argument** rather than
reading it with `pushfq`. The scheduler's bookkeeping runs with
interrupts off, so `pushfq` would capture IF=0 and every thread that
yielded voluntarily would come back deaf. Passing it in makes both paths
fall out of one mechanism: a thread preempted inside the timer handler
saves IF=0, resumes with IF=0, and returns into the handler whose `iret`
restores the real flags.

**Preemption** is real. The timer handler re-arms, acknowledges, and then
switches. A thread that spins forever and never yields is taken off the
core anyway.

A **preempt count** exists because a spinlock on one core and a
preemptive scheduler are a deadlock looking for a venue: switch away from
a thread holding the screen lock, schedule a thread that prints, and the
second spins on a lock the first will never return to release. The heap,
the screen and the serial port raise it while they hold theirs.

**Five things move with a thread on every switch**, and every one of them
is a silent wrong answer rather than a fault if left behind:

- its **vector registers** (`fxsave`/`fxrstor`), which the kernel never
  touches and a user program uses constantly;
- its **landing stack** — the stack the processor lands on when it leaves
  ring 3. The task state segment holds one pointer for the whole
  processor, which is fine while one thread at a time is in ring 3 and a
  disaster the moment two are. Each thread has a stack that exists only
  to be landed on, which cannot be in use because a thread can only be in
  ring 3 once;
- the **system call stack**, for the same reason;
- its **page tables**;
- its **GS base** — the thread block a Windows program finds everything
  else through.

A fresh thread's vector save area is **not zeroed**. In an `FXSAVE`
image, `MXCSR = 0` means every SSE exception unmasked, and the first
inexact result raises a vector with no handler.

**Leases** are the distinctive part. A lease hands one or more cores to a
task outright: no other thread scheduled there, no timer, no kernel
housekeeping. Work stealing respects a lease — a leased queue is not
yours to touch — and `lease delivers the machine` is a check that a full
lease returns the undisturbed number.

---

## Devices

**PCI** (`pci.rs`): configuration space through 0xCF8/0xCFC, 64-bit BARs,
capability walking. `enable()` wakes a device from D3 to D0 first and
writes only the low sixteen bits of the command register, because the
status half is write-one-to-clear. There are two recovery levers for a
device that will not reset: a function level reset, and — when the device
has none, which is every xHCI controller on the test laptop — a trip
through D3hot and back.

**NVMe** (`nvme.rs`): admin and I/O queues, identify, read and write. The
controller lives in a global behind a mutex so that a system call can
reach it; it used to be a local in `main`, which works for code the boot
calls and is impossible for code that arrives from ring 3.

**xHCI and USB** (`xhci.rs`, `usb.rs`, `msc.rs`): BIOS handoff, reset,
command and event rings, device slots, HID boot-protocol keyboards, and
bulk-only mass storage over SCSI. This is the largest single file and
cost the most debugging.

Three bugs from it are worth knowing:

- **The TRB cycle bit must be read first.** A `read_volatile` of the
  16-byte structure compiles to two 8-byte loads, parameter first, and
  the controller's write can land between them — giving a stale parameter
  with a fresh cycle bit. Every command completion was being rejected as
  somebody else's.
- **A completion that names an older TRB is stale and must be dropped,
  not given up on.** One slow failure used to poison every command after
  it, because the next command collected its predecessor's answer.
- **The reset must be set once.** A controller clears HCHalted as soon as
  a reset begins, so a retry sets the reset bit on a controller that
  reports itself not halted, which the specification forbids. A retry
  written on a guess about warm reboots was the cause of four boots that
  came up with every controller on the machine dead.

---

## The filesystem (`fat.rs`, `vfs.rs`)

FAT32, because it is what firmware can read and what the stick is
formatted as. Mounting is strict: five separate checks, because a
protective MBR also ends in 0xAA55 and mounting somebody's GPT disk as
FAT32 is how you write over a partition table.

Above it is a layer that stopped caring which disk a file is on. Volumes
mount once and stay mounted, files open by name and are referred to by a
handle afterwards, and nothing above it knows what a cluster is. `ls`
lists every file on every volume.

**Writes prefer removable disks.** The stick is the one disk we know is
ours, it is the one that can be carried to another computer, and it is
the reason the USB mass storage driver exists at all. That preference
used to live in one function and nearly vanished when the layer went in
underneath it — mount order put the internal disk first and results
quietly started landing somewhere nobody could carry away.

---

## Userland (`user.rs`, `process.rs`, `syscall.rs`, `exec.rs`)

### Getting to ring 3

Two routes, deliberately. `iret` builds the frame an interrupt return
expects — ss, rsp, rflags, cs, rip — and returns from an interrupt that
never happened; the processor does not check that it did. `sysret` takes
the selectors from STAR and the address from a register. They share
nothing but the destination, so both working says the descriptors are
right *and* that STAR agrees with them.

The GDT's order is not a style choice. `syscall` loads CS from
STAR[47:32]; `sysret` loads SS from STAR[63:48]+8 and CS from +16 — data
first on the way out. Get it wrong and `sysret` returns to ring 3 with a
garbage CS and no obvious cause.

**The GDT in `gdt.rs` is not the GDT the processor has.** Every core
builds its own in `percpu` and loads it over the top. That cost an
afternoon: `iret` kept refusing a selector that was textbook correct in a
table nothing had loaded.

### A process

`Process` owns its address space, its heap cursor, its exit status, the
kernel stack to return to, its thread block, and its entry point. All of
that used to be statics — one copy of each — which is correct for exactly
one program and is the shape of several bugs. The one holding the core is
reachable by raw pointer, because the system call path arrives from
ring 3 with no borrow of anything and cannot wait on a lock the program
it is serving might hold.

Each process gets its own top-level page table. Every one of the kernel's
slots is copied in, because interrupts, system calls and faults all run
with the process's tables loaded. One slot — number 16, at 8 TiB — is
left out of the copy and built fresh. That slot is the process. The
address its code sits at translates to **nothing** in the kernel's own
tables.

### The boundary

`syscall`/`sysret`, with `swapgs` at both ends. Ring 3 can zero the GS
base with no privilege at all — just load a selector — so a stub that
trusted GS would read its kernel stack pointer from address 8.

The caller's stack pointer is kept **on the kernel stack**, not in a slot
in the per-core block. One word for one processor is right while one
thread at a time can be inside a call, and two programs with identical
virtual layouts make a wrong value look like a plausible one.

Every pointer that arrives from ring 3 is checked before anything
dereferences it — bounded to the process's slot, and **every page walked**
for presence, and for writability when the kernel is about to write.
CR0.WP is set, so a write from ring 0 to a read-only page faults exactly
as a ring 3 write would, at ring 0, which halts. Without that check a
program could stop the machine by asking the kernel to read a file into
its own instructions.

The calls: `exit`, `write`, `yield`, `alloc`, `uptime`, `open`, `read`,
`close`, `size`, `seek`. `open` returns zero on failure because a handle
is a small number and zero can never be a valid one; `read` returns zero
at end of file and a distinct refusal value on error, because those are
different and a program treating them the same reads garbage forever.

### A fault from ring 3 ends the program, not the machine

A fault from ring 0 still halts — that one is ours, and carrying on past
a kernel bug turns a diagnosable fault into a mystery. This is proved
rather than asserted: a program is handed the address of the kernel's own
instructions and told to read them, and the boot carries on to the
prompt.

### The executable format

`exec.rs` reads a format that is the smallest honest thing: magic,
version, a table of segments, the bytes. No relocations, because a
program is linked for the address it is loaded at. A segment that points
past the end of the file, or outside user space, or asks to be writable
and executable at once, is refused **by name** — the one thing worse than
a program that will not load is one that says `Err(3)`.

---

## The Windows personality (`pe.rs`, `win32.rs`, `userland/kernel32`)

### The loader

A PE loader that reads the four things a loader actually needs: where the
sections go, what permissions they want, which addresses need moving, and
which functions the program expects somebody else to provide. Resources,
exception tables, debug directories, certificates, delay loading and COM
are skipped, and the code says so rather than implying it handled them.

A thread environment block is built at a known address and GS points at
it, because `gs:[0x30]` is compiled into the first instructions of the C
runtime, which reads it and dereferences what it finds. Thread-local
storage is set up from the TLS directory: the program holds an index, the
thread block holds an array, and a variable is `array[index]` — with the
array empty that is a null pointer dereferenced one instruction later.

Images are relocated if they need it. A 140 KiB Rust binary needs 295
fixups.

### The shim

`userland/kernel32` is a hundred-odd functions of kernel32, ntdll and the
universal CRT, **compiled separately**, linked for the address it is
mapped at, and read off a disk. The loader reads a table at the front of
the image — written by `tools/mkshim.py` from the symbols the linker
actually produced — so the kernel does not know the list and does not get
rebuilt when it changes.

Three things about it are not obvious:

- Nothing in the shim calls its own functions, so the linker drops every
  one of them as unreachable. They are named as link roots, and the build
  tool checks the same list and fails if one is missing — a typo becomes
  a build error rather than an import that quietly resolves to nothing.
- They are `extern "win64"`, not `extern "system"`. Those mean the same
  thing when the target is Windows; this is built for bare metal, where
  "system" is SysV. It builds, links, resolves, and does not fault —
  every function just reads whatever was in the registers it happened to
  look at.
- Three kinds of function live there and the difference matters: real
  implementations, honest answers (`GetEnvironmentVariableW` returns zero
  because there is no environment, not because it failed), and stubs that
  are only correct while nothing exercises them (the structured-exception
  functions are there so the runtime can take their addresses during
  startup; if anything throws they will not save it). Each says which it
  is.

### What runs

An ordinary Rust program built for Windows: full C runtime, 90 imports
across nine libraries, `println!` through the entire standard library,
`Vec` through `HeapAlloc`, and `std::fs::File::open` through
`CreateFileW`, `GetFileInformationByHandle` and `NtReadFile` down to a
FAT32 volume on a USB stick.

---

## Decisions that cannot be walked back

These were made deliberately and early because retrofitting them is a
rewrite rather than a refactor.

- **Monolithic, not a microkernel.** Every service call in a microkernel
  becomes inter-process communication — a context switch where a function
  call would do. L4 spent decades making that cheap and it is still the
  dominant cost.
- **`syscall`/`sysret`, never `int 0x80`.** Two orders of magnitude.
- **Huge pages from day one.**
- **Per-CPU structures, no big kernel lock.** Linux spent ten years
  removing theirs.
- **Tickless from the start.** Linux retrofitted this painfully as
  `nohz_full`.
- **UEFI is the real target.** The BIOS image is a convenience for QEMU
  and nothing should come to depend on it.
- **PCID**, decided and not yet used. Every address-space switch flushes
  the TLB without it, and there are address spaces to switch between now.

---

## How it is tested

`cargo run -p xtask` builds the kernel and the boot images.
`python tools/mkprog.py` and `tools/mkshim.py` build the user programs.
`python tools/mkfat32.py` makes the disk image with everything on it.

`python tools/console.py` boots QEMU and talks to the shell over a
socket, so a boot is scriptable and its output is a file. It **refuses to
run an image older than the sources** — a failed build leaves the
previous image in place, and a change that does not compile then looks
exactly like a change that compiles and does nothing. That cost a commit
that did not build and an evening debugging a fault in code the binary
did not contain.

`python tools/debug.py trace` runs QEMU's own exception log, which sees
what the guest cannot. It is what found the loaded-GDT problem in one
line after an afternoon of reasoning from inside the guest.

**On real hardware** every boot writes `BOOT.LOG` and `VERDICT.TXT` to
the stick. Before that, every question cost a reboot and a photograph of
a screen that scrolls. There had been a working disk and a working FAT32
writer for most of a day while the dump was repeatedly made easier to
*photograph*.

The boot ends in a verdict: N of N checks, with a third outcome for
things this machine cannot do, so a chip without cache partitioning is
not counted as a failure.

---

## Where it is thin

Written down because a plan that marks a phase done on the strength of
its headline is how a gap survives.

- **Two programs run at once; one of them cannot have a C runtime.** The
  big one returns from a shim function to a zero after the first switch
  between two user threads. Ruled out by test: the import table, the GS
  registers, the shared parked-stack slot, landing stack size, and
  running under another process's page tables. It survives preemption
  against a *kernel* thread, and both programs finish with the timer off.
- **No PCID.** Every address-space switch flushes the TLB.
- **`alloc` is a bump pointer with no `free`.** A program that exhausts
  its region gets zero. A real allocator needs the frame allocator
  reachable from a system call, which means making it global — a real
  decision, not a side effect of wanting `alloc` to work.
- **One core runs user code.** The current process, the syscall stacks
  and the GS block are single-valued; they become per-CPU with the run
  queues.
- **Structured exception handling is a stub.** A program that throws will
  be stopped by the kernel.
- **The shim is one region that is both code and data.** Splitting them
  needs the build tool to say where the boundary is; until then it is a
  weaker position than the program's own sections get.
- **No hub support**, so a keyboard behind one is invisible. The I2C-HID
  touchpad is described and not driven.
- **One port needs a retry to enumerate.** Port 2 of controller 06:00.4
  fails Address Device with a USB transaction error on the first attempt,
  every boot, and comes up after a forced port reset. The recovery ladder
  handles it and enumeration completes, so nothing downstream notices.
  That makes it the most comfortable kind of unfinished business and the
  easiest to stop seeing: a retry is standing in for an explanation.
