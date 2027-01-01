# Muninn

An operating system, written from scratch, in Rust.

Named for Muninn, one of the two ravens Odin sends out over the world at
dawn. Huginn is thought; Muninn is memory. They fly out, see everything,
and come back to tell him what they found. Memory is the harder of the
two and the one Odin was said to fear losing.

A kernel is the thing that remembers: what is mapped, what is running,
what each thread was doing when it was last interrupted. Nearly every bug
worth the name in this project has been it forgetting one of those.

## What this is for

Full control of the machine. Nothing running that we did not put there, and
nothing leaving it that we did not send. Every line readable.

## The honest shape of it

This is a long project. Not "a big weekend" long — long. The plan below is
staged so that **every stage ends in something that visibly works**, because a
project measured in years dies if the only reward is at the end.

Phases 1-6 are reachable by two people. Phase 7 is reachable. Phase 8 is where
real operating systems spend decades, and it is laid out honestly rather than
pretended away.

---

## Phase 0 — Rust (ongoing, parallel to everything)

Kernel work is a bad first Rust project: no standard library, no allocator, no
`println!`, and every mistake is a triple fault with no message. Learn the
language on normal code first.

- **The Book** — doc.rust-lang.org/book. Chapters 1-10 cover everything needed
  for phases 1-3. Ownership and borrowing are the whole game; the rest is syntax.
- **rustlings** — small broken programs you fix. Best drill for ownership.
- You already ship Rust in Vision and Isimud. Change those rather than read about
  changing them. [[sean-learns-by-doing]]

The kernel will wait. It is not going anywhere.

---

## Phase 1 — It boots and says something

**Deliverable: QEMU opens, the screen is ours, text comes out over serial.**

- `bootloader_api` hands us a framebuffer and a memory map
- Serial driver (COM1, port 0x3F8) — ~40 lines, and it is how we debug everything
  after this. First thing that works, last thing to break.
- Framebuffer writer: pixels, then a bitmap font, then a scrolling console
- Panic handler that prints instead of silently halting

Weeks. The hard part is the build plumbing, not the code.

## Phase 2 — Memory

**Deliverable: `Box::new` works. We have a heap.**

- Physical frame allocator over the bootloader's memory map
- Page tables: map, unmap, and understand why the recursive trick exists
- A heap allocator, then `alloc` — `Vec`, `String`, `Box`
- Guard pages, so a stack overflow is a fault and not silent corruption

This is the phase that teaches you what an OS actually is.

## Phase 3 — Interrupts and time — done

**Deliverable: two things run at once.**

- IDT, exception handlers that print a useful register dump — done. All
  sixteen registers, cr3, the ring the fault came from, and the top of
  the stack. `crash` at the prompt faults on purpose, because a
  debugger nobody has run is a debugger that does not work.
- PIC or APIC, timer interrupt — done
- Context switching, then a preemptive round-robin scheduler — done. A
  thread that spins and never yields is taken off the core anyway.
- Spinlocks, and the first real lesson in what "interrupt safety" means
  — learned the hard way, twice. A preempt count, because switching away
  from a thread holding the screen lock deadlocks the next thread that
  prints. And the APIC's mode moved off a mutex, because `rearm` and
  `eoi` both read it from inside the timer handler.

## Phase 4 — Userland — done

**Deliverable: an unprivileged program runs, and cannot crash the kernel.**

- Ring 3, TSS, separate address spaces per process — done. Entered both
  by `iret` and by `sysret`. Each process gets its own top-level page
  table with the kernel's slots copied in and one slot of its own, and
  the address its code sits at translates to nothing in the kernel's
  tables.
- `syscall`/`sysret` — done, with per-core state reached through GS
  behind `swapgs`, because ring 3 can zero the GS base just by loading
  a selector.
- A tiny syscall set — write, exit, yield and uptime. `alloc` is still a
  stub that returns zero; a program can use what it was given and
  cannot ask for more.
- A loader for our own executable format — done. `userland/hello`
  compiles on its own, is linked for the address it is mapped at, and
  is read off FAT32 at boot. A segment that points past the end of the
  file, outside user space, or asks to be writable and executable at
  once is refused by name.

A program that faults is stopped; the kernel keeps the machine. Proved
by a program handed the address of the kernel's own instructions and
told to read them.

## Phase 5 — Storage

**Deliverable: it boots off a real disk and reads real files.**

- PCI enumeration (needed again, much harder, in phase 8)
- AHCI or NVMe driver
- FAT32 to start — ugly, documented, and every machine can read it
- A virtual filesystem layer so the ugly part is replaceable later

## Phase 5b — Input

**Deliverable: you can type at it on the laptop.**

Not in the original plan, and it should have been. Everything through phase 5
was readable only off the screen or out of a serial port, and the machine this
is really for has no serial port and no PS/2 controller behind its keys. A
kernel you cannot type at is a kernel that prints at you.

- xHCI: BIOS handoff, reset, command and event rings, device slots — done
- USB enumeration: descriptors, configurations, endpoints — done
- HID boot protocol keyboards — done
- Still open: hubs (a keyboard behind one is invisible today), USB mass
  storage, and laptops whose built-in keyboard is on an I2C bus rather than
  this one

## Phase 6 — The Win32 personality

**Deliverable: a Windows `.exe` we did not compile, running on our kernel.**

This is the milestone that makes the project feel real.

- PE loader: headers, section mapping, import resolution, relocations
- A `ntdll` shim mapping Win32 calls to our syscalls
- `kernel32` subset: `GetStdHandle`, `WriteConsoleW`, `ReadConsoleW`, `HeapAlloc`,
  `HeapFree`, `GetCommandLineW`, `ExitProcess`, `CreateFileW`, `GetLastError`
- Target: console-mode binaries (PE subsystem 3). Start with something tiny
  compiled by MSVC, work up to real CLI tools.

Thirty-ish functions gets the first one running. This is weeks, not years,
**provided phases 1-5 are solid.**

## Phase 7 — Our own graphics

**Deliverable: windows, drawn by us.**

- Compositor over the framebuffer
- Window manager, input routing, a shell
- Our own GUI API — *not* GDI. We design this one.

Still CPU rendering. Still no GPU. Entirely achievable.

---

## Phase 8 — The long tier

Everything above gets us a real, usable, self-written OS. It does not get us
M&M. This is what stands between those two, laid out in order of difficulty.

### 8a. Networking
TCP/IP stack, an e1000 or Realtek driver. Well-trodden; `smoltcp` exists in Rust
and is a legitimate shortcut. **Months.**

### 8b. Audio
Intel HDA driver, a mixer. Tedious, documented, bounded. **Months.**

### 8c. The GPU

Your point stands and it changes the picture. The open pieces:

- **nvidia-open** — NVIDIA's kernel modules, GPL/MIT, Turing and newer. Your 3060
  qualifies.
- **GSP firmware** — a RISC-V core *on the card* runs NVIDIA's firmware. This is
  why they could open the kernel module: most of the logic moved onto the GPU.
  The blob stays closed, but we load it rather than write it.
- **NVK** — a fully open Vulkan driver in Mesa, now genuinely usable.

So the stack exists in source. The cost is not secrecy, it is shape: every one of
those is written against Linux's DMA mapping, IOMMU, PCI, scheduler and DRM
subsystems. Porting means either building a Linux-compatible kernel API layer, or
rewriting against ours. Plus porting Mesa, which assumes a POSIX userland.

**Years. The single largest item in this document, and the one most likely to
decide whether the project reaches phase 9.**

### 8d. Direct3D
M&M is Unity on D3D11. **DXVK** translates D3D to Vulkan and is open source.
Once Vulkan works, this is a port rather than an invention. **Months.**

### 8e. Win32 GUI
`user32`, `gdi32`, the message pump, the window manager the apps expect, plus
the C runtime, COM, and whatever Unity touches. Wine has spent thirty-three
years here with hundreds of contributors. Either we port Wine's code, or we
write it. **This is the decade.**

---

## Phase 9 — M&M

Needs: kernel, drivers, filesystem, network, audio, GPU, Vulkan, D3D, Win32 GUI.
Everything above, working together.

Stated plainly so nobody is surprised later: **phases 1-7 are a project. Phase 8
is a career.** Both are legitimate. The ordering is what matters — each phase is
worth having on its own, so stopping anywhere still leaves something real.

---

## What we are not doing

- Writing a GPU driver from nothing. We port the open one or we do not have a GPU.
- Writing our own Vulkan. NVK exists.
- Writing our own D3D. DXVK exists.
- Chasing binary driver compatibility with Windows. That is the wall ReactOS has
  been standing in front of since 1996.

## Next action

Phases 1 through 5b are done and measured — see DESIGN.md for the
numbers that came off real hardware rather than out of an emulator.

Phase 6, the Win32 personality, is largely done: a PE loader, DLLs that
load and relocate and run their own `DllMain`, about 240 `kernel32`
exports, 190 of a C runtime, a window system, a `gdi32`, processes,
pipes, shared memory, and exceptions all the way up to a C++ `throw`
finding its `catch`. `busybox` off the internet runs scripts, loops and
pipelines on it. Every piece of that is held down by a check.

The C++ runtime is answered now - not a library, about fifteen symbols,
measured from a program that was built properly rather than guessed at.
`operator new` and `operator delete`, `_Xout_of_range` and its
relatives, `__std_exception_copy` and `__std_exception_destroy`, the
deleting destructors a program's own vftable refers to, and
`__std_search_1`. The real `<string>`, `<vector>` and `<stdexcept>`
compile against it and run: a string that allocates, a vector grown and
sorted, and `at()` past the end caught both by its own type and as
`std::exception`.

`std::mutex`, `std::thread`, `std::condition_variable` and
`std::call_once` work too, through the C11 threads interface the
standard library actually calls - `_Mtx_*`, `_Cnd_*`, `_Thrd_*` - built
on `WaitOnAddress`. What is not there: `std::iostream`, which is a real
subsystem rather than a dozen functions (eighteen imported member calls
for one `std::cout <<`, over `basic_streambuf`, `basic_ios` and
`ios_base` with their own vtables and state), `std::system_error`, and
`notify_all_at_thread_exit`.

Throwing `std::out_of_range` meant building its type tables by hand,
because a `catch` matches on the mangled name the compiler wrote down -
so the names have to be exactly those, and the chain of base classes has
to be listed or catching it as an `exception` silently fails. The tables
are filled in at load time, since every field in them is an offset from
an image base that is not known until the library is placed.

Both C++ table formats are read now: the fixed FH3 layout and the
compressed FH4 one a recent compiler emits by default. The same program,
built from one source each way, passes all four of its tests under both
- so a C++ binary compiled by someone else can have its throws caught.

Certificates are done - the network authenticates as well as encrypts,
which was the one gap in it worth the name.

PCID is in, and with it the thing it needed: the other cores can now be
sent an interrupt and told to drop cached translations, and they answer.
That was a hole before any of the tagging - the flush this kernel used,
a CR3 reload, only ever affected the core that ran it, so a kernel
mapping changed on one core was never dropped from another's cache.
Nothing had ever told another core anything.

**The tagging itself is unexercised, and cannot be exercised here.**
Neither emulator implements it, and the laptop does not have it either:
a Ryzen 9 6900HS reports `cpuid 1.ecx 0x76f8320b`, with bit 17 clear.
INVPCID is there and PCID is not, which is an odd pair and a legal one -
the invalidate instruction is useful with tag zero on its own. The best
evidence found says AMD shipped process context identifiers starting
with Zen 3 but only on EPYC and Threadripper, not on client parts, which
fits what this machine reports.

So the code is written, falls back cleanly, and waits for a processor
that has the feature. That is worth keeping rather than deleting: it is
inert, the check reads `n/a` with the reason, and the work it needed -
telling the other cores - is live and is the half that mattered.

Measured on the laptop rather than in the emulator: a shootdown to
fifteen other cores, acknowledged by all of them, in about eight
thousand cycles - two and a half microseconds for the whole round trip.
The emulator took sixty thousand.

What is owed now, in the order it matters:

1. **A processor with PCID**, to find out whether the tagging works.
   Nothing available has it.
2. **Revocation.** A withdrawn certificate still verifies. OCSP
   stapling is the version that does not cost a round trip.
3. **Interrupt-driven drivers - the disk is done.** A thread waiting on
   a read now gives up the core and the controller's interrupt wakes it:
   sixteen reads, sixteen waits by sleeping, none by polling. The
   network cards still poll.

   Getting there turned up something structural. A syscall runs with
   interrupts disabled from end to end - the entry stub clears the flag
   through SFMASK, for a good reason, and nothing turns it back on - so
   a thread spinning on a lock inside a syscall can never be preempted.
   With a disk wait that sleeps while holding a lock, that is a
   deadlock, and it was one. Locks that can be held across a sleep are
   now taken by yielding rather than spinning, because a voluntary
   switch does not need the timer. Re-enabling interrupts once a syscall
   is on its own stack would be the deeper fix, and it conflicts with
   `threads()` assuming interrupts are off around every use.
4. **Interrupt remapping.** Without an IOMMU table in the way, a device
   told to misbehave can write any vector to any core. Named rather than
   left to be discovered.
5. **The other cores run threads now - but not processes.** Each has its
   own thread list, an armed timer, and schedules for itself: in the
   check, three threads handed to three cores each reported executing on
   the core they were given to, each preempted a hundred and ninety-eight
   times by that core's own timer, while the boot processor waited. Four
   processors rather than one pretending.

   Ring 3 on them works and is switched on. A child process starts on
   another core, runs there, and its parent waits for it and collects
   its exit status - which is the half that failed the first time. The
   stacks it needs were per-core already; what was missing was a name.

   A thread is named by a `Handle` carrying a core and a slot, because a
   slot alone names a different thread on every core. That was known and
   written in a comment before it was got wrong anyway, and a type is
   what a comment could not be.

   Found on hardware and not in the emulator: which process holds a
   core was one pointer for the whole machine. With a program on one
   core and its child on another, the child finishing cleared it, and
   the parent then believed it had no process and halted its core. Four
   cores hid the race; sixteen did not. It is per-core now, and so is
   the record of which tables a program last ran under.

   Nothing migrates, by design. A thread lives on the core it was given
   to, which is the half of the arrangement that needs no lock on the
   scheduling path. Balancing comes after there is something to
   balance.

Still open from phase 5b: hubs, and the I2C-HID touchpad, which is
described but not driven. Still open on hardware: whether the USB 2
port reset fixed the two ports that needed a forced reset.

# Performance

Speed in an operating system is not won by micro-optimising. It is won by a
handful of architectural choices made early, each of which puts a ceiling on
everything above it. Those are listed here so they are made deliberately
rather than by accident.

## Decisions that cannot be walked back

**Monolithic kernel, not a microkernel.** Microkernels are the more elegant
design and every service call becomes inter-process communication — a context
switch where a function call would do. L4 spent decades making that cheap and
it is still the dominant cost. Linux and NT are both effectively monolithic
for this reason. Changing this later is a rewrite, not a refactor.

**`syscall` / `sysret`, never `int 0x80`.** Roughly two orders of magnitude
apart. There is no reason to implement the slow one first.

**PCID from the start.** Every address-space switch flushes the TLB unless
process context identifiers are used. Retrofitting PCID means touching every
mapping path. Design for it in phase 2, use it in phase 4.

Done, and then measured on the laptop rather than argued about - which
changed how much it matters. `tlbcost` at the prompt walks a chain of
pointers one link per 4 KiB page, with and without a CR3 write between
passes, and - since AMD's performance counters went in - counts the page
walks a flush forces rather than inferring them from a stopwatch.

The counted version validates against a number known in advance, which
is the only reason any of it can be believed: at 256 and at 1024 pages
the walks without a flush come back **zero** and the walks after one come
back **exactly 256 and exactly 1024**.

  - A forced page walk costs **4 to 12 cycles**. Higher when the data
    access would have hit cache, lower when it would have missed anyway
    and the walk's own memory traffic overlaps with it.
  - So a switch costs a program about a microsecond: 0.93 us for a 1 MB
    working set, 1.24 us for 4 MB, 1.87 us for 8 MB. At three thousand
    switches a second - a desktop with a browser, which is dozens of
    processes - that is **a third of a percent of one core**.
  - Without a flush the walks stay at zero until about 2048 pages and
    then climb to the page count. That is the second-level translation
    buffer's capacity, measured directly rather than read off a
    datasheet, and Zen 3's is documented at 2048 entries for 4 KiB pages.

So PCID was worth a third of a percent here, and the processor does not
have it anyway. The honest conclusion is that it was never the thing
worth worrying about: the same machine's contention measurement shows a
neighbour hammering memory costing **642%** on shared-cache work. Three
orders of magnitude apart. The lease and the cache-partition levers are
aimed at the one that matters.

Two things the measurement found that were not being looked for, and
both are limits on it:

**The first-level buffer holds 64 entries.** Counting *reloads* rather
than walks showed a flush changing nothing at all, which looked like a
broken counter and was a correct one: above 64 pages every access misses
the first level either way. What a flush changes is whether the second
level answers or the page tables have to be walked. That distinction is
the whole measurement and it was invisible until the counter made it
visible.

**Zen coalesces adjacent translations.** The unit mask for coalesced
entries carries real traffic here - several hundred of them - because the
frames behind this window come from a bump allocator and are largely
contiguous, so the hardware folds runs of 4 KiB entries into single TLB
entries. It is why the walk counts above 2048 pages fall short of the
page count. A program's pages are not usually contiguous, so the real
figure is a little worse than this one.

And the page tables in this test are small enough to stay hot in cache,
so 4 to 12 cycles is a floor rather than a typical cost. A walk against
cold page tables is several memory accesses.

**Huge page support in the page tables from day one.** 2MB pages collapse TLB
pressure for anything with a large working set. A virtual memory layer written
for 4KB only has to be reworked to add them.

**Per-CPU data structures, no big kernel lock.** Linux spent ten years
removing theirs. Start where they finished: per-CPU run queues, per-CPU
allocator caches, and locks that protect one structure rather than a
subsystem.

**Completion-based I/O, not blocking calls everywhere.** Shared-memory
submission and completion rings — io_uring's model — rather than a syscall per
operation. This was hard to retrofit onto Linux precisely because the blocking
model came first.

**Measurement infrastructure in phase 1.** A cycle counter, a way to time a
region, and a way to dump the numbers over serial. Built before there is
anything worth measuring, because "we will add benchmarks later" means there
is no baseline when a regression lands.

## Shortcuts that are allowed, because they are reversible

These get taken to keep the project moving. Each one is behind an interface so
replacing it is local work.

- **Round-robin scheduler first.** A good scheduler needs real workloads to
  tune against. Swap it once there are any.
- **FAT32 first.** Ugly and slow, universally readable, and behind a VFS layer
  so a real filesystem replaces it without touching callers.
- **A simple heap allocator first,** replaced by slab/slub once allocation
  patterns are visible.
- **CPU rendering in phase 7.** The GPU is phase 8 regardless.

## The thing that actually makes it feel fast

Not the kernel. Windows is not slow because NT is slow — NT is good. It is
slow because of what runs on top: indexing, telemetry, Defender scanning every
read, a deep compositor, and a service for everything.

An OS with nothing running on it is fast by default. Keeping it that way is a
discipline about what gets added, and it is the same discipline as the privacy
goal. Every daemon has to justify itself.

---

# The design principle

**Whatever you are running gets the machine. Everything else gets out of the
way or does not exist.**

Boot to a console. The graphical shell is a program you start, not a layer
that is always underneath you. When it is not running it costs nothing —
no compositor, no window server, no process at all. Hyprland on a minimal
Linux is the right reference point for how it should feel.

This is not a preference about aesthetics. It decides several things in the
kernel, and they belong on the list that cannot be walked back.

## Tickless from the start

A conventional kernel fires a timer interrupt on every core hundreds or
thousands of times a second, whether or not there is anything to do. A core
running one task should receive **no** interrupts at all.

Linux calls this `nohz_full` and it was retrofitted painfully. Designing the
scheduler and timer subsystem around dynamic ticks from the beginning is the
difference between "all resources to that thing" as a slogan and as a fact.

## Core isolation as a normal operation

Hand a task one or more cores outright — no other thread scheduled there, no
timer, no kernel housekeeping. The rest of the system runs on what is left.
On Linux this is `isolcpus` and it is an obscure boot parameter. Here it
should be the ordinary way to run something that matters.

## Focus is a kernel concept

Most operating systems treat every process as equal and bolt priority on
afterwards. The kernel should know which task has the user's attention and
bias scheduling, I/O ordering and memory reclaim toward it by default,
without the task asking.

## The compositor must be able to disappear

On Windows, DWM composites every frame: the application renders, then the
compositor copies and composes it, costing GPU time and a frame of latency.
Exclusive fullscreen exists to escape that.

Our compositor gets direct scanout as the normal path, not an optimisation —
a fullscreen surface goes straight to the display with no composition pass.
And since the compositor is only a program, it can simply not be running.

## No background anything

No indexer. No telemetry. No update service. No scanner reading every file.
Nothing periodic that the user did not ask for.

This is the same rule as the privacy goal arrived at from the other
direction, which is a good sign the project has one idea rather than two.
Every daemon has to justify its existence, and the default answer is no.

---

# Boot integrity

A bootkit loads before the operating system does, which means the operating
system can never detect it — by the time our code runs, we are already
running on top of the thing we would be looking for. The defence has to come
from below us, which means the firmware and the TPM, and it has to be
designed into the boot chain rather than added to it.

Most of this belongs to phase 5, when there is a disk worth protecting. Two
decisions are free now and expensive later.

## Decided now

**UEFI is the real target; BIOS is a convenience.** Legacy BIOS boot has no
verification of any kind. We build a BIOS image today because it is the
shorter path in QEMU, but nothing should come to depend on it, and it gets
dropped rather than carried.

**Leave a slot for signatures in the boot chain.** Each stage should have a
defined place to carry a signature over the next stage, even while that
field is empty. Retrofitting verification means restructuring the handoff;
leaving room for it costs nothing.

## Phase 5 and later

**Secure Boot with our own key.** The firmware verifies the bootloader before
running it. There is no need to pay to be signed by Microsoft's CA — enroll
our own Platform Key on our own machine, which is strictly better anyway
because the trust root is ours.

**Measured boot into the TPM.** Each stage hashes the next into a PCR before
handing control over. Then seal the disk encryption key to those PCRs. This
does not prevent tampering; it makes a tampered chain unable to unseal
anything, which is the stronger property.

**Verified all the way up.** Bootloader checks the kernel, kernel checks
whatever it loads. No gap in which unsigned code executes.

**Merkle-tree root filesystem.** Read-only system partition with every block
verified as it is read, the way ChromeOS does it. This is why ChromeOS
bootkits are effectively not a thing.

**No runtime module loading.** Drivers compiled in means there is no
module-loading path to subvert. This costs flexibility and is worth it.

Below all of this is Intel Boot Guard or AMD PSB verifying the firmware
itself. We do not control that layer, but it is worth knowing it is the
floor — if firmware is compromised, nothing above it can help.

## Where this is going

Stated plainly, 2026-12-14: **a hybrid system that runs both Windows and Linux
programs, Windows first.** Not test programs written for it — real software,
installed and working, up to and including a Unity game.

The stages below are in dependency order, and each is useful before the next
exists.

### Stage 1 — programs install and run — mostly done

- **Real DLL loading** — *done.* PE DLLs are read off the disk, placed,
  relocated, have their own imports resolved and their `DllMain` called. A
  program's import table may name several libraries and they resolve against
  each other.
- **`ucrtbase` and the `api-ms-win-crt-*` pieces** — *done as names.* Every
  modern binary asks for its C runtime under those names and they all answer to
  the one C runtime here, which is what Wine does. `msvcp140` (the C++ library)
  and `vcruntime140` do not exist yet; `vcruntime` maps to the same place,
  which answers `_CxxThrowException` and both frame handlers.
- **Threads** — *done.* `CreateThread`, `WaitForSingleObject`, `ExitThread`,
  and the kernel's threads under them.
- **A heap that frees** — *done*, and `VirtualAlloc` is a real reserve-and-
  commit allocator with a window of its own rather than a wrapper over the heap.
- **Filesystem writes** — *done.* Create, append, rename, delete, directories.
  Truncation works too: `"w"` on an existing file replaces it. What is
  missing is shortening a file to a length other than zero.
- **Processes and pipes** — *done, and not on the original list.* A program can
  start another, wait for it, read its exit status, and join two with a pipe.
  `busybox ash` runs scripts, loops and pipelines on top of that.
- **Shared memory** — *done, also not on the list.* Named regions mapped into
  two address spaces, which is what the shell's fork emulation needs.
- **Exceptions** — *done, and the largest thing not on the original list.*
  A fault in a program is turned into an `EXCEPTION_RECORD` and a `CONTEXT`
  on that program's own stack and handed to its own dispatcher. `.pdata` and
  `.xdata` are read, the stack is walked, `__try`/`__except`/`__finally`
  work, and a C++ `throw` finds its `catch` with the object intact, running
  destructors on the way - in both table formats, including the compressed
  one a recent compiler emits unless told otherwise. `throw;` works too,
  both to another frame and to an enclosing `try` in the same one. No
  exception specifications.
- **A registry** — not started. Windows installers assume one.

### Stage 2 — windows on screen — begun

`user32` is a window system rather than a file of refusals: a program
registers a class, creates a window, is handed a back buffer of its own,
paints into it, shows it, and receives paint and character messages that
`DispatchMessage` routes to its own window procedure. A check reads the screen
back pixel by pixel, so this is verified rather than asserted.

`gdi32` exists now: `CreateDIBSection`, `BitBlt`, brushes, `TextOut` with the
kernel's own glyphs. A device context here is the address of the pixels, which
is what a software renderer wants and is enough for a program drawing with
brushes and text.

The screen is two layers - the console, and the console with windows composited
over it - so a window no longer survives its own closing and console output no
longer scrolls a window's pixels away.

What is still not there: no decoration, no moving or resizing, no mouse, no
focus or z-order beyond creation order, no child windows or controls, and
`StretchDIBits` does not actually stretch.

### The registry — done

A tree of keys with named values, in the kernel, kept in REGISTRY.DAT
across reboots. `advapi32` has the Windows side, A and W both, and a
program uses it the way programs do - including asking how much room a
value needs before reading it. Seeded with what a program asking which
version of Windows this is expects to find, answered honestly.

Not there: no security descriptors, no `RegNotifyChangeKeyValue`, no
hives beyond the one, and the file is written at poweroff rather than on
every change - so a machine that loses power loses what changed since it
booted.

### The network — done, on the machine it is for

Measured on the laptop rather than in the emulator: an address from its
own router by DHCP, its router's hardware address by ARP, a one
millisecond ping, a name resolved through it, and thirty-three thousand
bytes of a real page over TCP - which is the number that matters, since
one segment proves a handshake and twenty-three prove sequencing,
acknowledgement, the window and retransmission.

Both personalities reach it: a Windows program through Winsock and a
Linux ELF through `socket` 41 and `connect` 42, both fetching a page.

TLS 1.3 works too: X25519, HKDF, ChaCha20-Poly1305, and a real page off
a Cloudflare server in a handshake of about 130 ms. The primitives are
checked against the vectors in the documents that define them, because
each of those either agrees with the rest of the world exactly or is
useless and does not look it.

### Certificates - done

TLS now checks who it is talking to, which is what makes the encryption
mean anything. A connection fails unless the certificate carries the
name that was asked for, is inside its validity window against the
machine's clock, chains by signature to a root in the store with every
link signed by something allowed to sign certificates, and unless the
server proves it holds the private key by signing the handshake
transcript.

What that took: DER, X.509, big-number arithmetic by Montgomery
multiplication, RSA with both PKCS#1 v1.5 and PSS padding, ECDSA over
P-256 and P-384 with Jacobian point arithmetic, SHA-384 and SHA-512, a
root store, and a wall clock out of the battery-backed chip - because
"valid until" cannot be checked by a machine that does not know what day
it is.

Twenty-three roots, most read off this machine's own Windows certificate
store and five downloaded. A download is evidence of nothing, so each of
those was checked by whether its key actually verifies an intermediate
that a live server presents under it, which a substituted root could not
do. Four of those real intermediates are kept as test data with the
roots that signed them, and each must verify against its own issuer and
fail against every other root in the store.

Not there: **revocation**. A certificate issued honestly and later
withdrawn still verifies. That means OCSP or a revocation list, which
means fetching something mid-handshake, or stapling, which means reading
a signed OCSP response. Also no name constraints and no policy
processing.

What is also not there: IPv6, out-of-order reassembly, congestion
control beyond the window, and anything at all for the MediaTek wireless
card, which needs firmware and an 802.11 stack.

### Stage 3 — games

A network stack (the Realtek 8125 is already in the PCI enumeration), TLS,
audio, and a graphics driver. An MMO needs all of it at once.

Network and TLS are done. **Audio plays.**

`hda.rs` is the controller: it comes out of reset, builds its CORB and
RIRB rings in DMA memory, carries verbs to the codecs and answers
back, and owns the stream descriptors - a DMA engine, a buffer
descriptor list, a format word and a stream tag.

When no codec answers it says what it found and tries what it can, in
one pass, so that one start says which fault it was (`revive`). On the
laptop that is about one start in three after a restart from Windows,
with a controller that never reads its ring; the best account is that
its power domain, shared with AMD's audio coprocessor and switched by
the firmware's `_PS0` and `_PS3`, was left gated. `soundpower.rs` runs
those methods, `audio why` does all of it to a controller that works,
and whether it is the cure is for the laptop to say.

`audio.rs` is the sound. A codec is not a device but a small graph of
widgets - converters, mixers, selectors, and pins that are the actual
holes in the side of the laptop - and the shape of that graph differs
between two machines carrying the same codec part number, because the
wiring is the manufacturer's and only the firmware knows it. So this
surveys rather than assumes: every widget's type, its channel count,
which other widgets feed it, and for each pin the *configuration
default*, a word the manufacturer programmed saying whether this one
is a jack or the wires to the built-in speakers. Then it walks
backwards from the most promising output pin until it reaches a
converter, and that path is the thing it configures.

Seven things have to be true for a sound to come out, and six of them
are silent when wrong: the function group powered, every widget on the
path powered, each selector aimed, every amplifier unmuted and above
zero, the pin's driver on and its external amplifier enabled, the
format identical on both sides, and the stream tag identical on both
sides. The last two are the only ones the codec will confirm, so those
two are read back; the rest are set and trusted, which is the honest
description of where this stands.

What a machine can check, it checks. `a stream runs` builds a
descriptor list, fills the buffer with silence, starts the engine, and
watches the link position register climb through it - which only
happens if the addresses handed over are the ones the controller sees,
the list is well formed, and the codec took the tag. It is deliberately
silent, because a boot check that beeps is a boot check that gets
deleted.

What a machine cannot check is whether a sound came out, and `audio
play` is for that: a sine wave, by Bhaskara's approximation so there
is no floating point and no table, for as long as you ask, out of the
pin it picked or one you name. Naming one matters on this laptop,
where the built-in speakers may be driven by an amplifier chip the
codec does not control while the headphone jack works perfectly.

Every HD Audio controller on the machine is opened, not the first.
A laptop with a discrete graphics card has two, they are the same
class of device, and the graphics card's is the lower bus number - so
taking the first would mean testing sound on an HDMI port with nothing
plugged into it.

**And a program can open it.** `sound.rs` is the handover: a name,
bytes written to it, and the kernel keeping a DMA engine fed from the
other side. `\\.\audio` through `CreateFile` and `WriteFile` on the
Windows side, `/dev/audio` through `open` and `write` on the other -
one implementation, because a device reached by name needs nothing new
from either personality, and `waveOut` can be a wrapper over it rather
than a second path beside it.

The writing is the easy half. A DMA engine walks a circular buffer
forever: it does not stop at the end of what was written and has no
concept of running out, it simply plays whatever is in the memory when
it arrives. So the work is staying ahead of it - counting the position
register's wraps into a monotonic number of bytes played, keeping a
guard band in front of the play cursor so a write never tears across
what is being read, waiting until there is something there before
starting the engine at all, and when the writer does fall behind,
zeroing the buffer and resynchronising rather than letting the engine
replay the last trip round. A gap is honest; a loop is not.

`userland/beep` is the proof: a separate program, built by an MSVC
toolchain that has never heard of this kernel, that opens the device
and streams two seconds of a sine wave into it. Nothing in it knows
what an HD Audio codec is, how many speaker pins the laptop has, or
which of them the board wired - which is the entire point of a device.
It reports back:

    opening the sound device...
    open. playing.
    wrote 384000 bytes, waited 329 times for room.
    closed.

Three hundred and twenty-nine waits is the part that matters. The
hardware consumes 192,000 bytes a second and nothing can hurry it, so a
program that generates faster *must* be made to wait - and a program
that ignores the returned count writes over audio that is still
playing. The back pressure is exercised, not merely present.

What is left: an interrupt instead of a poll, a format other than
48 kHz stereo, and more than one program at a time. None of that is
hard in the way the graphics driver is hard.

#### The second pair of speakers, and where that stopped

This laptop declares two speaker devices. Pin 20 is configuration
default `0x90170110` and pin 23 is `0x90170120` - speaker, internal,
other analogue, sequence zero, identical in every field but the
association. Both are driven. Pin 23 plays. Pin 20 produces a faint
click when the stream starts and stops and nothing in between, which
means it reaches a real transducer through an amplifier that is not
switched on.

Everything reachable has been tried, and each of these is a measured
answer rather than an attempt that failed:

- **The amplifier enable bit.** Set. Reads back set.
- **Balanced output.** Not implemented on that pin - writing bit 0
  reads back zero, and `0x03` and `0x07` both read `0x02`. That is the
  pin saying it has no such mode.
- **All three of the codec's general purpose wires**, each driven high,
  each driven low, all three high, all three low. Eight states, every
  one confirmed latching in the readback, every one silent.
- **An I2C amplifier.** There is none. No `CSC3551`, no `TAS2781`,
  nothing on the I2C controllers; the only `SPKR` device in the tables
  is `PNP0800`, the legacy beeper.
- **An ACPI method.** `\_SB_.PCI0.GP17.AZAL` contains an `_ADR` and
  nothing else. The firmware describes where the controller is and
  says nothing about what is behind it. (Not the whole of it: that is
  the DSDT. One of AMD's own tables gives it a `_PS0` and a `_PS3`,
  which are about the power it shares with the audio coprocessor and
  say nothing of an amplifier either - `kernel/src/soundpower.rs`.)
- **What the vendor's driver leaves behind.** Windows, then a restart
  without cutting power, then this kernel - which no longer resets a
  controller it finds running, and found this one running. All 128 of
  the codec's private registers came back byte for byte identical to
  the cold-boot baseline. Either the platform resets the codec at POST
  so nothing survives to be read, which the identical values suggest,
  or the configuration is not kept there.

And then the information from outside arrived, and closed it.

The board is `1043:1c52`, "ASUS Zephyrus G15 2022". Linux maps that to
a fixup whose entire substance is a preferred converter pairing - pin
`0x14` to DAC `0x02` - and two software policies. No register writes,
no wire, no amplifier enable. That pairing is exactly what this kernel
already does for node 20. There is nothing special being done to that
pin by anyone.

Nor is there anything to do it to. Every string-form hardware id in all
twenty-one of this machine's ACPI tables is accounted for: the
touchpad, the I2C controller itself, and the two ASUS WMI devices. No
Cirrus, no TI, no amplifier of any kind.

What the raw pin capabilities say, once they were printed instead of
decoded into flags:

    pin 20   pincap 0x00010014   presence detect, output, EAPD
    pin 23   pincap 0x0000001c   presence detect, output, headphone drive

Pin 23 has the high-current output stage. Pin 20 does not - it has
`EAPD`, the bit that says "there is an amplifier chip out there".
Which is the answer: pin 20 is the weak-drive pin that expects
something downstream to do the work, and on this unit that something
is not populated. ASUS ships one codec configuration across the whole
G15 2022 line; a pin marked as a speaker is not evidence of a speaker
soldered to it.

Confirmed by the last test, which was the one that should have come
first: at 100 Hz and 150 Hz - frequencies a woofer would actually
reproduce, where every earlier test had been at 480 Hz - pin 20
produces nothing at all, not even the clicks heard during the sweeps.
Pin 23 at 480 Hz in the same session plays. Those faint clicks were
most likely crosstalk from the many rapid stream transitions a sweep
makes, not a transducer.

So: closed, and not with a shrug. Pin 20 is driven anyway, because
driving it costs nothing and on a unit that does have the amplifier it
would work.

The sound works.

### What a graphics driver will need, and what of it exists

FreeBSD's compatibility layer works because the kernel underneath it
already had threads, virtual memory, DMA mapping, interrupt routing and
PCI power management. Of those: threads and virtual memory are done,
power management is done, and interrupt routing is now real - a device
can be given a vector of its own and raise it by writing to memory,
which is the only way anything modern interrupts and the only way a
graphics adapter interrupts at all. DMA is answered too: `dma.rs` hands
out runs of contiguous physical memory with the caching a device needs,
and reports the address a device would actually see - which is the one
thing about a DMA buffer that can be wrong without anything noticing.

Both interrupt formats exist now. MSI-X came first because it is better
in every way: a table in device memory, thousands of vectors, each
aimed anywhere. Plain MSI came second because the card this is for does
not have MSI-X - `01:00.0 10de:2520` reports `msi true, msi-x false` -
so without `msi.rs` the graphics adapter in this laptop cannot
interrupt at all.

Large windows map too. Nothing in configuration space states a BAR's
size - the device is asked, by writing all ones and seeing which bits
it keeps - and `aperture.rs` then maps the whole window with 2 MiB
pages wherever the addresses allow. A device aperture is the ideal
case for them: physically contiguous by construction, aligned to its
own size by the standard, and uniform in what it needs. Sixteen
megabytes costs eight page table entries instead of four thousand.

What is left before the card can be addressed at all: its bus master
bit is off, so it cannot reach memory.

### What the cards actually said, and what is built

Written 2026-12-17, after a day of asking rather than assuming. Most of
what this file said about graphics before today was inference from PCI
identifiers and from what the vendors are reputed to publish. Nearly
all of it was wrong in the direction of pessimism.

**The integrated adapter is not what was recorded here.** `1002:1681`
was written down as Cezanne - Radeon Vega, GFX9. The card's own
discovery table reports `GC 10.3.3` and `DMU 3.1.3`, which is RDNA2
and DCN 3.1: a Radeon 680M, roughly GTX 1650 class rather than a Vega
8. A name looked up by identifier is worth less than a version number
read out of silicon.

**AMD chips describe themselves.** There is a table in the card's
memory, 64 KiB below the top, listing every block, its version, and
the register bases that are in no header - AMD's own driver reads it
from the hardware for exactly that reason. `amd discover` parses it:
34 blocks on this machine, including the graphics core, two memory
controllers, seven clock blocks and the security processor. Reaching
it needs an indirect read through an address pair at the bottom of the
register window, and the memory size is measured the same way rather
than assumed - 512 MiB here.

**NVIDIA publishes more than was assumed.** `nvidia.github.io/open-gpu-doc`
carries MIT-licensed register references for Ampere, including the page
tables, the instance block, the pushbuffer ring and the runlist, plus
specifications for the devinit script bytecode, the BIOS information
table and the display configuration block. And
`open-gpu-kernel-modules` is MIT per file, which covers the host side
of the resource manager and the GSP message definitions.

**The discrete card's ROM is readable without touching anything.** It
appears at offset `0x300000` of the register window this kernel already
maps - found not in a document but in a register sweep this kernel had
already written to a log, where the run beginning there reported
`0xeb7faa55`: the option ROM signature, a length, and a jump
instruction. `gpu rom` pulls all 512 KiB of it. Inside: the board's own
identifier (`E4735 SKU 110 VGA BIOS ASID: N133GA503RM.001`), a BIT
table with eighteen tokens, and the voltage rail, voltage policy and
memory strap tables where the specification says they are.

**What is built.** `gpuvm.rs` allocates the address space the card
sees, which is separate from the processor's and is the most common
silent failure in a first graphics driver. `nvmmu.rs` is the Ampere
page table: entry formats transcribed from NVIDIA's reference, the
five-level walk and both page sizes, a builder that makes tables in
ordinary memory, and a reader written from the formats rather than the
builder so that a self-check means something. `amd.rs` reads the
Radeon's registers and has no write path at all - not a discipline, an
absence.

**Where the performance question stands.** Unknown, and the number this
file should not quote is the 40-60% figure for the open stack: it is
from December 2023, was measured the moment power management first
worked, and the same post says 2024 would be the year of making games
fast. Two years of that work have happened since. What is established
is that on Ampere with GSP running, command submission and memory
hand off to the firmware - nouveau's `ga102_fifo_new` returns
`r535_fifo_new` when GSP is active - so a kernel driver has little room
to beat the existing one. The headroom is in userspace, which means
porting NVK gets NVK's performance and improving on it means improving
NVK.

**Where the firmware processor is.** `NV_PGSP` is `0x113fff:0x110000`
- sixteen kilobytes, four pages - declared in NVIDIA's published GA102
header. This was the one fact the whole boot sequence waited on, since
every offset in that sequence is relative to a base and a guessed base
means writes landing anywhere in a sixteen-megabyte window on the card
driving the screen.

It was not guessed, and it was not taken on NVIDIA's word either. Two
things from this machine agree with the header. The register sweep,
which samples one dword per page, shows `0x110000` answering zero while
`0x111000` through `0x117fff` answer `0xbadf5040` - this card's way of
saying a block is not powered. A lone powered page in a stretch of dead
ones is the shape of a processor's register file, and it is the same
shape that `0x10a000` has, which is the microcontroller everyone
already knows is there. The sweep has now paid for itself twice: it
found the VBIOS at `0x300000` and it found this.

The window has two halves. The first page is a falcon - the same
register layout every NVIDIA microcontroller has had for fifteen years
- holding the mailboxes, the DMA engine and the reset. The second page,
`NV_FALCON2_GSP_BASE` at `0x111000`, is the RISC-V core that actually
runs the firmware, and its boot ROM. All of it is in `gsp::regs`, and
`gpu gsp` reads it out without writing anything.

**The signed booter, which is published.** The boot ROM checks an
RSA-3072 signature against a key in the silicon. There is no key here
and there is not going to be one, and for a while that looked like the
end of the road.

It is not. NVIDIA ships the signed Booter Load ucode for this exact
chip in open-gpu-kernel-modules - image, descriptor and production
signature - as generated arrays, MIT-licensed like the rest of that
tree. `tools/booter.py` unpacks it: raw deflate with no wrapper, a
nine-word descriptor, and two RSA-3072 signatures of which the fuse
version picks one. The descriptor accounts for the file to the byte -
for 535.113.01, code at `0x100` for `0x8300`, data at `0x8400` for
`0x6200`, ending exactly at 58,880 - which is how a misread offset gets
caught. Nothing is forged and nothing is stepped around. The signature
is genuine, which is why the boot ROM will take it.

**And it checks out against a second source.** The blob linux-firmware
distributes, which is already on the stick, turns out to be byte for
byte the same 58,880 bytes as NVIDIA's own 535.113.01 tree - two
independent distributions of one signed binary agreeing. It also
settles which of the two signed variants linux-firmware ships: the
production one. The debug-signed image is the same length and a
different file, and nothing about the blob says which it is.

**The version is the trap.** The booter has to match the firmware it
boots. The current published source carries a 60,928-byte booter, two
kilobytes longer in code with everything after it moved. Point that at
a 535 firmware image and the signature is still genuine, so the boot
ROM accepts it and the failure arrives later wearing somebody else's
clothes. `gsp::booter` therefore holds both builds and the check
confirms each accounts for its own image and neither for the other's.

**The sequence, from NVIDIA's own source.** Disable the context
requirement; point DMA aperture zero at physical system memory; pull
code into instruction memory 256 bytes at a time, polling the queue
before each block and for idle after the last; pull data into data
memory the same way; write the signature's address, the engine mask and
the ucode id into the boot ROM's registers and select RSA-3K; set the
boot vector; write the mailboxes; start the processor; wait for it to
halt; read the mailboxes back for its verdict. Then bring the RISC-V
core out of reset with `BCR_CTRL`, and the firmware runs.

**What the card already did.** A card is not untouched when an
operating system reaches it: its own firmware runs at power-on and
carves a write-protected region out of its memory. Whether that
happened decides whether the processor can be booted or whether a
security binary has to run first, so `gpu gsp` asks - four reads, all
in published registers. Two of them put names to numbers this work had
been carrying around bare: `0x118234` is the card's own boot progress,
`0xFF` meaning finished, and bit 26 of `0x1180f8` is its third stage
handing off, which is the `0x04000000` that had been a value with no
meaning attached. `0x1fa824` and `0x1fa828` hold where the protected
region ended up. Those last two are published for Turing rather than
Ampere, and NVIDIA's Ampere code does not override the Turing
implementation that reads them - which is as close to a statement that
the address did not move as the source gets.

**What the card said when asked.** `gpu gsp` ran on the GA106 and the
base is no longer an inference. Every register in the window answered,
including the ones in the second page, and the boot ROM's algorithm
select at 0x111180 read `rsa-3k` - a register that exists only on a
falcon with a boot ROM, returning the one value the header defines.

What the registers say about the state of the thing:

- `HWCFG 0x80420100` - 64 KiB of instruction memory. The booter's code
  segment is 0x8300, so it fits with room to spare.
- `CPUCTL 0x00000010` - halted. `OS 0x00000000` - no firmware has
  reported a version. `BCR_CTRL 0x00000001` - configuration valid,
  falcon selected, manifest fetched by the host. Taken together: the
  processor has never been booted. Nothing of NVIDIA's is running on
  it, which is the state this work wanted to find.
- `DMACTL 0x00000080` - memories clean. `ENGINE 0x00000000` - out of
  reset. All eight doorbells read zero, not `0xbadf....`.
- `FBIF CTL 0x00000190`, all eight apertures pointing at the card's own
  memory. Aperture zero will have to be pointed at coherent system
  memory, physically addressed, to feed the booter in from our side.
- `HWCFG2 0x000047f7` - RISC-V core present, memories scrubbed, reset
  handshake low. The handshake being low is not a fault; see
  `MISTAKES.md`.

**And the thing that decides the next step.** The card's own firmware
finished - `GFW_BOOT` progress reads `0xff`. But the stage-three
handoff bit is clear, `WPR2` reads empty, and the FRTS size register
says the card was asked to protect 1024 KiB that nothing has protected.
So the write-protected region does not exist yet, and on this machine
nothing is going to create it for us: the system firmware brings the
card up to GFW-complete and stops. Under Windows the NVIDIA driver does
the rest.

`kgspBootstrap_TU102`, which Ampere does not override, says what the
rest is:

```c
if (kgspGetFrtsSize_HAL(...) > 0) {
    kflcnReset_HAL(...);
    kvbiosExecuteFwsecFrtsCmd_HAL(..., pWprMeta->frtsOffset);
}
kflcnResetIntoRiscv_HAL(...);
kgspProgramLibosBootArgsAddr_HAL(...);
kgspExecuteBooterLoad_HAL(...);
```

FRTS size is greater than zero on this card, so FWSEC-FRTS runs first
and the booter does not go in until it has. FWSEC is signed, and it is
not something that has to be found: it is inside the VBIOS, which is
already dumped to `VBIOS.ROM` and already parsed far enough to locate
the BIT table. So the next piece of reading is the BIT table's
`falcon ucode` entry, which is where FWSEC's image and its command
interface live.

**Where FWSEC is, and why the dump has to be read again.** The route to
it is published: BIT token 0x70 carries a `FalconUcodeTablePtr`, the
table holds one six-byte entry per microcode, and the entry wanted is
application id 0x85, `FWSEC_PROD` (0x45 is the debug build, 0x05 the
licence handler). The BIT table on this card is at 0x1b0 with eighteen
tokens, token 0x70 is present, and its pointer reads 0x7e0db.

That pointer counts from the expansion ROM, not from the start of the
image - `pVbiosImg->expansionRomOffset + falconData.FalconUcodeTablePtr`
in `kern_vbios.c`. The offset is the position of the first NVIDIA
extension image less the size of the first base image, which on this
card puts the table at roughly 0x928db. The 512 KiB dump stops about 75
kilobytes short of it, and a scan of everything read for anything
shaped like that table comes back empty. See `MISTAKES.md`; this is the
third time the dump has been cut short.

Two things were wrong and both are fixed. The read now covers 0x93000,
which is what the register sweep said the ROM window holds - data to
0x391fff, then zeroes, then nothing from 0x393000. And the chain of
images is walked the way the vendor walks it: the standard PCI
structure marks the second image as the last, NVIDIA's `NPDE` structure
beside it says it is not, and `NPDE` is the one that counts. Reading
only the standard one is how an entire third image went missing.
`gpu rom` now prints the chain, says where the expansion ROM begins,
and says out loud when the last image runs past what was read.

**FWSEC, found and extracted.** The whole ROM is 602,112 bytes and the
table is at 0x928db: version 1, sixteen slots, descriptor version 1.
Seven are filled, and two of them are the ones that matter - appid 0x45
is the debug FWSEC and appid 0x85 the production build. The production
descriptor is at 0x411ac, version 3:

- stored size 0xe900, which is instruction load 0xe100 plus data load
  0x800 exactly
- three RSA-3072 signatures, and `44 + 3 x 384 = 1196` is precisely the
  descriptor size the header declares
- `UcodeId` 9, `EngineIdMask` 0x400, signature data 0x5a4 into the
  image, interface at 0x1c
- 57,600 bytes of instruction load against the 64 KiB of instruction
  memory `HWCFG` reports, so it fits

The strongest evidence that the offset is right is not any single
pointer. It is that the images all touch: the debug FWSEC image ends at
0x411ac, which is where the production descriptor begins; the
production image ends at 0x4ff58, which is where the next entry's
descriptor begins; and the pair at 0x49 and 0x89 do the same to each
other. Four boundaries landing on each other cannot happen at a wrong
base.

`tools/fwsec.py` does the extraction, and the three pieces are staged on
the stick as `FWSIMG.BIN`, `FWSDESC.BIN` and `FWSSIG.BIN`.

One thing is still not understood. The offset of 0x14800 is supposed to
come from the chain of images: the position of NVIDIA's own extension
image, code type 0xE0, less the size of the base image. There is no
image of that type in this dump. There are exactly two, x86 and EFI,
and nothing else anywhere in 588 kilobytes has a valid structure - so
the vendor's own arithmetic would come up empty here as well, which
means they read the ROM by some route that presents an image this one
does not. Until that is known the offset is found by looking for the
value that makes the pointer resolve to a table that parses, and
checked against those touching boundaries. The tool says which of the
two it did.

**How FWSEC is told what to do.** The descriptor's `InterfaceOffset`
of 0x1c counts into the microcode's data segment - the last 0x800 bytes
of the image, from 0xe100. At that offset is an application interface
header: version 1, two entries of eight bytes. Entry zero has id 4,
`DMEMMAPPER`, pointing at 0x560, and the structure there announces
itself:

- `signature 0x50414d44`, which is `DMAP`
- version 3, size 0x40
- `cmd_in_buffer_offset 0x7c0`, `cmd_in_buffer_size 0x40` - and 0x7c0
  plus 0x40 is 0x800, the exact end of the data segment
- `ucode_feature 4`, `ucode_cmd_mask0 0x44000`

So a command is given by writing `init_cmd` inside that structure and
putting the arguments at 0x7c0 before the data segment is loaded. For
FRTS the command is 0x15 and the argument is a 44-byte
`FWSECLIC_FRTS_CMD`: a `READ_VBIOS_DESC` of version, size, a 64-bit
image offset, an image size and flags of 2, followed by a
`FRTS_REGION_DESC` of version, size, the region offset in 4 KiB units,
its size, and media type 2 for the card's own memory. NVIDIA's constant
for that size is `FWSECLIC_FRTS_REGION_SIZE_1MB_IN_4K`, 0x100 - which is
exactly what the FRTS register on this card reports. The result comes
back in scratch register index 0x0E, bits 31:16, zero meaning no error.

Every number in that paragraph was read either out of NVIDIA's MIT
source or out of this card's own ROM, and three of them - the region
size, the signature, and the end of the data segment - corroborate
independently.

**What the card said when written to.** The first write this kernel ever
made to a graphics card was refused. A scratch mailbox took neither
test pattern while every read of the window kept working - and the same
write path drives the audio controller and the other card, so it was
never a wiring fault. The gate was simply in the wrong place: NVIDIA
resets the engine before touching anything else, and this part refuses
host writes until it has been. Reordered so the reset is tried first
and its own register is its own test, the reset write landed, and the
mailbox then held both patterns. So the card's own GFW boot leaves the
falcon locked, and the reset is not a tidying step at the front of the
sequence - it is what makes the sequence possible.

NVIDIA's header names the mechanism: every one of these registers has a
`__PRIV_LEVEL_MASK` companion, at 0x1fa7c8 and 0x1fa7cc for the memory
region pair.

The reset also leaves the part with the RISC-V core selected and its
configuration not yet valid, which is why the falcon's own `CPUCTL` at
0x110100 then answers `0xbadf....` - in that mode it is not decoded at
all and the register to read is `NV_PRISCV_RISCV_CPUCTL`, a page
further in.

**Where the protected region goes, read rather than guessed.** The
registers behind NVIDIA's arithmetic are not in any published header,
so `gpu layout` reads the neighbourhood and the arithmetic happens
afterwards. On this card:

- `MMU_WPR1` and `MMU_WPR2` both read empty - lo at the maximum, hi at
  zero.
- `MMU_LOCK_ADDR_LO` at 0x1fa82c reads 0x00100000 and `_HI` at 0x1fa830
  reads 0x016ffff0, which with the 31:4 field and its twelve-bit
  alignment is a locked range from 256 MiB to 5.75 GiB. The video BIOS
  locked it; it is valid.
- BAR1 is 8 GiB, and the screen the firmware left is at 0xfc00000000,
  which is BAR1's base exactly. So the live framebuffer sits at offset
  zero of this card's memory and runs for 23,040 KiB.

NVIDIA takes the lower of the lock and the VGA workspace, aligns down
to 128 KiB and puts the region immediately below. The lock at 256 MiB
is far below any workspace at the top of a six-gigabyte framebuffer, so
the lock decides it and the framebuffer's size never enters into it:
the region goes at **0x0ff00000**, 255 MiB in. That is 232 MiB clear of
the screen being scanned out, and the loader re-reads both numbers and
refuses to run if that separation is not there.

**The loader.** `gpu fwsec` does the whole thing. It reads the lock
registers and works out the region; reads the three files off the
stick; checks the descriptor accounts for its own image; stages the
microcode in contiguous memory of ours and patches it there - the
chosen signature into the data half where the descriptor says, then the
command word and its arguments into the structure that announces itself
`DMAP`. Only then does it touch the card: reset, stop the engine
demanding a context, point aperture zero at coherent system memory
addressed physically, transfer the instruction half and the data half
256 bytes at a time, tell the boot ROM where the signature is and which
microcode this claims to be, point the entry vector at the start, clear
both mailboxes, and start it. Then wait for the halt and ask the card
what happened - the error code in the top half of VBIOS scratch index
0x0e, and whether `WPR2` now describes a region.

Which of the three signatures is right is decided by a fuse this work
cannot read, so it is an argument with a default of zero. A wrong one
is refused by the boot ROM rather than acted on.

**It ran, and the region exists.** On the GA106, `gpu fwsec 2`:

```
it started in 0 ms and halted after 227 ms, CPUCTL 0x00000010
the card's result register reads 0x00000000 - error code 0x0 (none)
a protected region exists: 0xff00000 to 0xffe0000, exactly where it
was asked for
```

FWSEC loaded, authenticated against the boot rom, executed for 227
milliseconds and carved WPR2 at the address the memory lock arithmetic
chose. The booter's precondition is met.

What made it work, after several that did not:

- **The signature index.** Three signatures are carried and only one
  is accepted. The version fuse at 0x8241e0 - unpublished; for engine
  mask 0x400 it is 0x8241c0 indexed by microcode id - reads 0x3, and
  it is a thermometer, so that is version two, so signature two. The
  wrong two were refused in a millisecond each.
- **Telling a refusal from a silence.** Seeding both mailboxes with
  0xcafebeef before starting, which is what nouveau does. Clearing
  them to zero said nothing, because zero is also what success leaves.
- **Waiting for the halted bit to clear, not to be set.** A falcon is
  halted before it is started, so the old wait returned instantly and
  reported a halt that had never been preceded by a start.

The three failures halted after 1 ms with `DEBUGINFO 0x007e0009` and
`0x00780009`; the run that worked took 227 ms and left `0xda550000`.
That register is not published and those values are not decoded here,
but the difference between them is a reliable sign of a boot rom
refusal, and worth remembering for the booter.

**The booter ran, and the firmware is up.** On the GA106:

```
it started and ran for 150 ms
the booter reports success.
...
the risc-v core's own registers at 0x111000:
  CPUCTL  0x00000080  running, active
  BCR_CTRL 0x00000111  valid, risc-v selected, manifest fetched by the boot rom
```

The booter took the layout it was handed and did what it describes.
`WPR2` had been the one megabyte FWSEC carved at 0xff00000; it now
runs 0x5900000 to 0xffe0000 - 167 megabytes beginning exactly at the
`gspFwWprStart` the structure specified. It protected the region,
installed thirty-eight megabytes of firmware into it, and started the
processor, which is executing.

So the chain is complete: FWSEC out of the card's own ROM carves the
region; the signed booter authenticates on the security processor and
installs the firmware; the firmware processor runs it. Nothing forged
and no keys - every signature is NVIDIA's own, on binaries they
publish.

What it took, in the order the failures came:

- Resetting the engine before anything, because the card's own GFW
  boot leaves the falcon refusing host writes.
- Bus mastering, which had never been enabled for this device -
  register access is the host reaching the card, a transfer is the
  card reaching the host, and only the second needs it.
- `ALLOW_PHYS_NO_CTX`, without which the engine takes thirty-two DMA
  requests, refuses all of them, and reports itself full forever.
- Signature two of three, chosen by a thermometer fuse at 0x8241e0.
- Four alignments: the structure's own space is a megabyte, the heap
  is placed before the region's start rather than after it, and the
  region's bounds are the ones FWSEC was asked for rather than the
  page-granular values read back from WPR2.
- Resetting the firmware processor into risc-v *before* programming
  its mailboxes, because a falcon returns to privilege lockdown after
  a secure microcode has run on it.

**Where the messages go.** The firmware is handed a short array of
regions whose address goes in its own mailboxes before the booter
runs - three log buffers and the arguments, `LOGINIT` first because
early logging does not work otherwise. The arguments carry the
address of a block holding both queues: a page table naming every
page of itself, then 256 KiB of command queue, then 256 KiB of
status queue. Sixty-three slots of four kilobytes each way, which is
the number the ring arithmetic at the top of `gsp.rs` was written
against long before there was any firmware to check it on.

The status queue is left entirely zero. It is the firmware's
transmit side and the firmware writes its header; the host spins
waiting for that to appear. See `MISTAKES.md`.

**The order of the conversation.** This was had backwards once and
is worth stating plainly. The firmware speaks first. Two calls are
written into the command queue *before the booter runs*, while the
processor is still halted -
`GSP_SET_SYSTEM_INFO` (function 72) and `SET_REGISTRY` (73) - and the
firmware reads them as the first thing it does. Only then does it post
`GSP_INIT_DONE` of its own accord, and only then does the host say
anything, starting with `SET_GUEST_SYSTEM_INFO` (1). Booting it into
an empty queue gets a processor that comes up, initialises its end of
the link, and waits for a machine description that never arrives.

There is no doorbell for those first two, or rather there is one and
it goes nowhere: NVIDIA rings it for every call including these, and
at that point in the sequence it is a write to an engine that is not
running. What carries the message is the write pointer sitting in
memory, read once the processor starts.

**What the machine description carries.** `GspSystemInfo`, 664 bytes,
and nearly all of it is correctly zero on a desktop. What is not: the
three window addresses out of the card's own BARs, the bus address
packed as domain:bus:device with the function left out despite the
field's name, the card's configuration space mirrored into the
register window at 0x88000 for 0x1000, the size of the console the
card's firmware is still drawing, the top of our user address space,
and `hypervisorType`, which is the one field in the structure that is
*wrong* when it is zero - that enum starts at Xen. The registry table
goes in empty: eight bytes saying there is nothing to override.

**The framing is settled.** An element is a whole number of slots,
forty-eight bytes of queue header then the call's own thirty-two, and
a checksum that is an exclusive-or of the whole element as 64-bit
words folded in half, computed with its own field zeroed so the
receiver's total comes out zero. Every field has been checked against
`rpcWriteCommonHeader` and `msgqTxCreate`: header version 0x03000000,
signature 0x43505256, both result fields 0xFFFFFFFF, spare zero, read
pointer 32 bytes in, entries one page in, sixty-three slots, swap flag
set. The signature word that was listed here as missing turned up in
`rpc_headers.h` as `NV_VGPU_MSG_SIGNATURE_VALID`, and spells VRPC.

**The program the firmware sends.** Before it will say it is ready,
the processor posts `GSP_RUN_CPU_SEQUENCER` - on this card 6,256
bytes, two slots, about 1,500 words - and halts itself. There are
registers it cannot reach from where it sits, so instead of reaching
them it writes down what it wants done and waits for the host to do
it. Nine operations, published in `rmgspseq.h`: write a register;
read-modify-write one; poll one until it matches, with a timeout;
wait some microseconds; store a register into an eight-slot save area;
reset the core; start it; wait for it to halt; and resume it.

`CORE_RESUME` is the one with any depth to it. On Ampere it means:
reset the processor into RISC-V, write the arguments address into its
mailboxes again because the reset cleared them, then **start the
security processor** - SEC2 still holds Booter Load from earlier, and
running it again is what puts the firmware back. The test is
`BOOT_STAGE_3_HANDOFF` in the card's scratch register reading done,
which `gpu gsp` has printed every boot as "stage three handoff" since
before there was a reason to care, and then SEC2's mailbox zero
reading zero.

The interpreter walks the whole buffer before performing any of it.
The arguments are not length-prefixed - each opcode's count is known
from the opcode alone - so an unknown opcode is not something to step
over, it is the end of being able to find where anything after it
begins. The walk also refuses an address outside the mapped register
window, because the aperture asserts on its own bounds and the
addresses came from the card: performing one would be a panic rather
than a refusal. A sequence that fails its walk has nothing performed
at all.

After that the resource manager's own interface, which is where this
stops being a fixed sequence with one right answer and becomes a large
API.

**The older note on the booter, kept because it is still true.** It
does not run on this engine.
`kgspExecuteBooterLoad_TU102` resets SEC2 and runs there: base
0x840000, second window 0x841000, FBIF 0x840600. The machinery is the
same `kgspExecuteHsFalcon` path that now works, so what changes is the
register bases and the payload. Its mailboxes carry the physical
address of a 256-byte `GspFwWprMeta` describing the firmware layout,
which has to be built first, and its verdict is mailbox zero reading
zero. Before that -
which is already extracted, already verified against linux-firmware,
and already staged. After that the GSP firmware itself, and the
message transport: reset, FWSEC-FRTS, reset into RISC-V, boot args,
Booter Load. It also needs the radix3 table built in our memory - that
much is already described in `gsp.rs` - and then the message transport,
which is a command queue, a message queue and a doorbell: the same
shape as the audio rings in `hda.rs`. Then NVK, then a D3D layer over
it. Windows first by order of work, not by whose driver runs the card:
this kernel owns the hardware, so both personalities reach it.

Two things to be careful of when reading the card, both learned the
hard way. NVIDIA's own driver treats a `0xbadf....` read of `BCR_CTRL`
as meaning the RISC-V core *is* in use, because the privilege level
mask refuses the read - the opposite of the obvious reading. `gpu gsp`
says it cannot tell which, rather than picking one. And `0xbadf....`
from a sweep means the probe found nothing at that offset, which is not
the same as the page being unpowered: offset zero of the second falcon
window is a hole, and the sweep called a live page dead for it.

### The graphics driver, and why it is last

A driver is not a program against a published interface, it is a plugin into one
kernel's internals. The Linux module calls thousands of Linux-internal
functions, and Linux has no stable in-kernel ABI by policy — which is why it
ships as a blob plus an interface layer recompiled against each kernel. The
Windows module plugs into the display driver model and the NT executive. And the
kernel half is only half: the user-mode driver is what turns draw calls into
command buffers and compiles shaders.

FreeBSD's LinuxKPI implements enough of Linux's internal API to run the real
`amdgpu` and `i915` drivers unmodified, so the approach is proven. It also shows
that the compatibility layer *is* the project, and FreeBSD built theirs on a
kernel that already had threads, virtual memory, DMA mapping, interrupt routing
and PCI power management. Stage 1 and 2 build exactly those, which is the
argument for the ordering rather than against the goal.

### The firmware's bytecode

Nothing about this machine's two graphics adapters can be controlled
without running AML. Which adapter owns the panel, whether either can be
powered down, what the battery charges to, how fast the fans turn - all
of them are methods written by the firmware vendor and left in tables
for the operating system to execute. There is no register for any of it
and no other way in.

**Stage one, done: the namespace.** All twenty-one tables on this laptop
- 228,391 bytes of bytecode - parse, with every term list running to its
end and no opcode left unhandled. That yields 3,695 names: 172 devices,
1,223 methods, 979 fields and 1,205 values. Nothing is executed; a
method is recorded as a range into its table, not copied.

What it found, that the rest of this plan depends on:

- `\_SB.ATKD.WMNB`, 3 arguments, 5,060 bytes - the method `asus-wmi`
  calls on Linux, and the way the MUX gets switched without Armoury
  Crate or a Windows install.
- `_ON_` and `_OFF` power methods under the PCIe root ports and under
  `GP17.VGA_`, which is the integrated adapter - the handle for turning
  either card off.
- `_DSM` on the root ports, which is how Optimus-style switching is
  asked for.
- **No `EmbeddedControl` regions at all**, on any of the twenty-one
  tables. An embedded-controller driver had been assumed to be a
  prerequisite for fans and battery. It is not one, on this machine.

How it is known to be right rather than merely plausible. A parser that
loses its place does not stop; it reads on and reports a namespace full
of things that look like names. So three independent checks:

1. `unread`, printed every boot, is the number of bytes a term list gave
   up on. It is zero. Most of the parser's development was spent getting
   it there, and the first version read five per cent of the main table
   while reporting nothing wrong.
2. `_S5_` - the pair of values that tells the chipset to cut power - is
   already read by an older scraper that searches the bytes for four
   characters and knows nothing of the namespace. The two routes have
   nothing in common and must agree on the numbers. That is a boot
   check, and it passes.
3. The independent survey done off the machine said WMNB is 5,060 bytes
   with 3 arguments. The walker agrees exactly.

**Stage two, done: the executor.** Method bodies run - arithmetic,
comparison, control flow, locals and arguments, calls, buffers and
packages, regions declared on the fly, and reads and writes through
fields into memory and ports. Of the 720 methods in this laptop's
firmware that take no arguments, **706 run to completion** against a
recording machine on the development computer.

The thirteen that do not are waiting for hardware, which was
established rather than assumed: `\_SB.PCI0.GPP0.PEGP.NVID` becoming
`0x10DE` is the graphics card's vendor id reappearing on the bus after
it wakes, and answering that read with `0x10DE` walks the method
straight past the loop.

Everything the bytecode can reach outside itself goes through one
trait, `Machine`. The kernel passes one that reads and writes real
addresses and ports. The harness passes one that records every access
and returns a chosen value, which is how a thousand firmware methods
get run without a single write reaching the laptop.

How the executor is known to work rather than merely to finish:

- **86 `_STA` methods**, run on the machine itself. The specification
  defines five bits; a legal answer is at most `0x1F`. An interpreter
  reading the wrong address does not return `0x1F`, it returns a vendor
  id or a pointer. All of them come back legal.
- **A timer nothing else could have found.** This laptop publishes no
  `HPET` table at all - twenty-one tables, none of them that one. Its
  bytecode describes the timer anyway: `_HID` of `PNP0103`, `_STA`
  answering `0x0F`, and a `_CRS` that returns `0xFED00000` with
  interrupts 0 and 8. Mapping that address finds a real timer behind
  it, which states its own rate, and whose counter agrees with the TSC
  to within a per cent over a measured interval. Two clocks derived
  from different hardware, neither able to fake agreement with the
  other - a boot check, and the strongest one the interpreter has.

  An earlier version of this check compared the bytecode against the
  table and asserted the two must agree. They need not: see MISTAKES.md.
- **`_HID` values decode.** `\HPET._HID` reads as `0x0301D041`, which
  is `PNP0103` under the compressed-EISA rule, and `\_SB.PCI0._HID` as
  `0x030AD041`, which is `PNP0A03`. Neither number was looked up.
- **A temperature.** `\_TZ_.THRM._TMP` returns tenths of a kelvin, and
  a running laptop is between freezing and boiling. Checked each boot.

`aml run <name>` runs one method from the shell; `aml trace <name>`
narrates it, which is the only way to find out what firmware does,
there being no source for any of it.

**Resources, out of `_CRS`.** A device's addresses and interrupts are
not in any table either. They are in a byte string a method builds and
returns, in the Plug and Play descriptor format ACPI inherited from ISA
configuration and never replaced. `aml::resources` reads it: small
items and large, memory ranges in three widths, port ranges fixed and
adjustable, the old sixteen-bit interrupt mask and the modern
descriptor that names interrupts by number, bridge windows, GPIO and
serial-bus connections.

Checked against all 172 devices on this laptop, off the machine:
149 descriptors, none truncated, every tag decoded. The output is
verifiable without trusting the parser, because much of what it finds
is hardware whose addresses have been fixed since the PC/AT -
`SBRG.PIC_` gives ports `0x20` and `0xA0` with IRQ 2 for the cascade,
`TMR_` gives `0x40` with IRQ 0, `RTC0` gives `0x70` with IRQ 8,
`PS2K` gives `0x60` and `0x64` with IRQ 1, and `PCI0` gives `0xCF8`
and bus numbers 0 to 255. A parser that were guessing would not land
on all of those.

It also found the embedded controller, at ports `0x62` and `0x66`.
The report had been saying "0 embedded controller" for days, which is
true of regions and not of the machine: this firmware drives its EC
through plain port writes instead.

**Stage three, part one: what the firmware says its own methods are.**

`WMNB` is not a name ASUS chose. A `_WDG` buffer binds a GUID to a
two-character object id, and the AML method name is two fixed letters
plus those characters - `WM` to call a method, `WQ` and `WS` to read
and write a data block, `WC` to switch on an expensive one. Object id
`NB` with the method flag gives `WMNB`. `wmi.rs` reads that table and
checks every name it implies against the namespace, which on this
laptop finds `WMNB` with three arguments exactly where the table says,
and `WSMO` named by the rule and deliberately absent.

The third entry turned out to be the one that mattered:
`05901221-D566-11D1-B2F0-00A0C9062910` is Microsoft's fixed GUID for
the binary MOF - the compiled class definitions, which say what
`WMNB`'s three arguments mean. On this machine it is not a method but
a 2,624-byte value sitting in the namespace.

**The compression.** DS-01, the LZ77 variant from DoubleSpace, which
compressed FAT-16 volumes in 1993 and survives here because the tool
that builds these blobs has never had a reason to change. `bmof.rs`
decompresses it: 2,608 bytes to 13,774, with the final sync mark where
it should be.

What came out names every method the firmware offers - `DSTS` to read
a device's state and `DEVS` to write one, both addressed by a
`Device_ID`, which is the mechanism the graphics multiplexer sits
behind - along with `SFUN`, `SPEC`, `GDSP`, `SDSP`, `GLCD`, `SPBL`,
`INIT`, `WDOG`, `KBNI`, `CBIF` and `SCDG`, each with the English
description ASUS compiled in beside it.

Two things confirm the decode independently of the decoder: both
`_WDG` GUIDs reappear inside the decompressed data in UTF-16, matching
bytes read separately out of the raw table, and asking for a truncated
64-byte decode gives a byte-exact prefix of the full one.

What it does **not** do is verify content. DS-01 carries no checksum,
so structural checks - the length coding and the reach of each match -
are all there is. Of five single-byte corruptions, three were refused
and two produced structurally valid, wrong output. That is the format,
not the reader, and it is why the decoder is strict about everything
it *can* check.

On the licence, because this is a public GPL-3.0 repository: the only
working implementation in public is `bmfdec`, GPL-2.0-**only**, which
carries `dmsdos` code. GPL-2.0-only cannot be combined with GPL-3.0,
so none of it is here. `bmof.rs` was written from the format - tag
widths, offset biases, the length series - which are facts about an
encoding rather than anybody's expression of it. The file says so in
its own header.

**The other half of the codec.** Nothing in Muninn needs to *produce*
a binary MOF, and `bmof.rs` compresses anyway, for a reason that is
about testing rather than about MOFs.

A decompressor checked against one sample is checked against one
sample. The laptop's blob exercises whatever subset of the format
ASUS's tooling emitted - not matches at every offset boundary, not the
maximum length of 512, and not a long run encoded as a copy that reads
the bytes it is still writing. Those are the cases a decoder gets
wrong. With a compressor, any input is a test: compress, decompress,
compare, and a disagreement is a bug in one half or the other.

359 cases pass and none fail - every offset boundary either side of 64
and 320 where the tag changes, 4414 where the sync mark begins, every
length band from 2 to 512 and the splits past it, self-overlapping
runs, both literal paths, and 300 generated cases across alphabet
sizes.

Two results carry weight on their own. Incompressible data expands by
exactly the predicted amount - 4,096 random bytes to 4,591, where nine
bits a literal predicts 4,608 - which a misread tag width would spoil.
And compressing the laptop's own 13,774-byte MOF gives 2,607 bytes
where ASUS's tooling gave 2,608. Agreement to within one byte on real
data, from an implementation written separately, says the model of
what each token costs is the same model. Decoding their stream only
ever showed the format was readable.

The `wmi` command does this on the machine too: decompress the real
blob, recompress it, read it back, and print both sizes together.

It also settles the provenance question as a side effect. The
published implementation decompresses only, so there is nothing this
half could have been taken from.

**Still to do: calling it.** The MOF gives the method names and the
shape of their parameters; turning that into a call needs the
`WmiMethodId` values parsed out of the class structure rather than
read as strings, and the `Device_ID` for the multiplexer. Both are in
the 13,774 bytes already decoded.


## The vendor interface

`WMNB` is callable now, which was the point of stage three.

Its convention came out of its own bytecode and from nowhere else:
`Arg0` is an instance number it ignores, `Arg1` is four characters
packed little-endian into an integer, and `Arg2` is a twenty-byte
buffer the method carves into five 32-bit fields. Twelve codes exist;
ten are thin wrappers and two matter - `DSTS` reads a device's state
and `DEVS` writes one, each dispatching again on the first field, the
device id.

Which devices exist is a fact about this firmware, read back out of
the bytecode rather than from any list: **109 ids in the `DSTS` chain,
57 in `DEVS`**. The Rust reader and an independent scan written
separately agree on both numbers and on every id checked.

| device | id | read | write |
|--------|-----|------|-------|
| graphics multiplexer | `0x00090016` | yes | **no** |
| discrete GPU power | `0x00090020` | yes | yes |
| external GPU enable | `0x00090019` | yes | yes |

The multiplexer appears exactly once in 228 kilobytes of bytecode and
it is a read, which is why moving it needs the firmware variable
instead. The discrete GPU's power does not - so `asus set 0x00090020 1`
turns the card off through the firmware's own method.

Reads and writes are deliberately asymmetric. `asus` and `asus read`
are free and tell the truth about absent hardware: a device that is
not fitted answers without its presence bit, which is different from
one that is fitted and off. A write needs the word `set` and an
explicit value, and is refused for any id not in this firmware's
`DEVS` chain - so a write to the multiplexer declines rather than
quietly doing nothing.

Verified off the machine against the laptop's own tables: a `DSTS`
call runs end to end - through `WMNB`, past the `Arg1` dispatch, into
the device branch - and returns `0x00010000`, the presence bit set by
the firmware's logic with the state bits zero because every hardware
read is stubbed. Under the emulator, which has no `ATKD` at all, it
says so rather than failing.

**Turning the discrete GPU off, verified.** On the laptop:

```
\CUMA = 0x0
asus set dgpu 1
  was 0x00010000  present, bit clear  -> on
  firmware notified \_SB_.PCI0.GPP0.PEGP of event 0x81
  firmware notified \_SB_.PCI0.GPP0.PEGP of event 0x3
  is now 0x00010001  present, bit set  -> off
\CUMA = 0x1
asus set dgpu 0   ->  back to 0x00010000, \CUMA = 0x0
```

Three independent levels agree: `DSTS` reports the change, the field
`\CUMA` that `DEVS` writes holds the value, and it reverses. The
`Notify` of `0x81` is the one the bytecode carries at that site.

Two suspicions died here, both mine. The interpreter's `Notify` was
never broken - an earlier `event 0x0` came from the `IIA1 == 0` branch,
a different `Notify` entirely. And the write was never failing: every
earlier attempt set the device to the value it already had, so nothing
moved and there was nothing to see. Several boots went into chasing a
no-op.

What this does is set the firmware's control field and notify the
card, which is the operating system's half of the transaction.
Whether the silicon drops power depends on nothing else holding the
device, and this kernel has no driver attached to it.

## Reaching the firmware's own variables

Some settings are in no table, no bytecode and behind no ACPI method.
They are variables in the motherboard's flash, reachable only through
function pointers UEFI leaves for the operating system.

The case that forced it: this laptop's graphics multiplexer - which
GPU is physically wired to the panel. `DSTS` reads its state from a
field called `DGPM`, and nothing writes it. All 228 KB of bytecode
hold exactly one reference to device `0x00090016` and it is a read.
The setting itself lives in flash, which is why changing it today
needs a Windows application and a reboot: Armoury Crate writes flash,
POST programs the multiplexer and mirrors the answer into `DGPM`.

`uefi.rs` gets there. Three problems, each with one answer:

- **The pointer is not passed in.** `bootloader_api` hands over a
  memory map, a framebuffer and an RSDP, and not the system table -
  though the loader plainly has it. So it is found again, by scanning
  the regions the firmware marked as runtime data for the signature
  `"IBI SYST"`, then following that candidate's runtime-services
  pointer and checking *its* signature too. Two signatures agreeing,
  one reached through the other, is not what stray bytes do.

- **The addresses have to still work.** A kernel may call
  `SetVirtualAddressMap` once to tell the firmware where it moved the
  runtime code; ours never does, which is the easier case. The
  firmware's code is still built for the physical addresses it loaded
  at, so every runtime region is mapped to itself before any call -
  all of them, not just the pages in use, because there is no way to
  learn what firmware code will reach for and no second chance if it
  reaches somewhere unmapped. That is not a reportable fault. It is a
  triple fault and the machine restarts.

- **It must not be able to break the boot.** Hence a command and not a
  boot step. A wrong mapping then costs one crash and a reboot instead
  of a kernel that no longer starts.

Verified under OVMF: system table at revision 2.70, vendor `EDK II`,
837 pages mapped, 29 variables enumerated in the correct global GUID
namespace. `BootOrder` reads back as nine `u16` option numbers matching
the `Boot0000`-`Boot0008` entries beside it, and `PlatformLang` as
`65 6e 00`, which is `"en"`. The attribute words differ correctly per
variable - `BootCurrent` without the non-volatile bit, `BootOrder`
with it - and that distinction came from the firmware, not from here.

**Reads only.** `SetVariable` is in the table at a known offset and is
deliberately not wired up. Writing the motherboard's flash with a
guessed name or value is close to the only thing this kernel could do
that a power cycle would not undo. The intended route is to capture
what Armoury Crate writes - dump the variables, change the mode, dump
again, diff - and then replay a value the firmware itself produced.

It also closed a gap that had been open all along: every check in this
kernel had only ever run on the BIOS image, while the stick boots UEFI.
`console.py --uefi` runs the other path through OVMF, and the first
boot through it found a real bug - `remember` keeps a `Vec` and was
being called before the heap existed.

Known gaps, all measured and all printed every boot: nineteen
conditional blocks are stepped over at load time, so a name declared
inside one is missing until those are evaluated; a method invocation
inside an expression can only be stepped over correctly when the method
is already in the namespace, which is why the namespace is built before
anything runs; writes through an `Index` into a package do not land;
and one interpreter runs at a time, so `Acquire` always succeeds, which
is the right answer for one thread and the wrong one for two.

Writes through an `Index` were on that list until `Index` learned to
yield a reference rather than a copy. `Value::Ref(Place)` names either a
package element or a byte of a buffer, `DerefOf` is its own opcode
rather than a synonym for `RefOf`, and a store through one lands where
it points: `\REFT` evaluates to `0x77` where it used to give `0x33`,
and `\RBUF` to `0x3c` where it gave `0x09`. That went in untested
against real firmware, because the dumped tables had been wiped off the
stick. They are dumped again and committed under `acpi-2026-12-19` now:
twenty tables, 227,931 bytes, 3,674 names, every term list running to
its end and nothing unhandled.

`tools/amlcheck` compiles `kernel/src/aml.rs` for this computer and
runs it against tables dumped by `acpi dump`, so a parser change is
tested in a second instead of a reboot. It builds the kernel's own file,
not a copy.


## The firmware processor answers (2026-12-19)

GSP-RM initialised, and the card named itself through its own control
interface: `NVIDIA GeForce RTX 3060 Laptop GPU`, `GA106-A`, 6144 MiB on
a 192-bit bus, three graphics clusters of fifteen texture clusters. The
enabled cluster mask came back as `0x7` through a path that shares
nothing with `PMC_BOOT_0`, so the card has now agreed with its own part
number twice by two routes.

What stood in the way for nine boots was not the queue, the heap, the
firmware version, the machine description or the interrupt tree. All of
those were investigated and all of them were fine. It was a deadline
nothing in the model knew about: the firmware sends
`GSP_RUN_CPU_SEQUENCER`, whose first operation polls for a bit it sets
about 0.4 ms later and withdraws about 10 ms after that. Between taking
that message off the queue and performing operation one, this driver was
writing a ninety-five character serial line - eight milliseconds at
115200 - and 6,224 bytes to a USB stick. The race was lost
deterministically, every boot, and the 4-second timeout, the sequence
run against a processor that had never suspended, and
`GSP_INIT_DONE` returning `NV_ERR_OPERATING_SYSTEM` all followed from
it.

The fix is that the dispatch now happens immediately after the slot is
consumed, with nothing between it and the first register access but
arithmetic. The save and the summary happen afterwards. All 417
operations now perform and none of the 101 polls in the program takes as
long as a millisecond.

**What is now possible and was not.** Any of the hundreds of
`NV2080_CTRL_CMD_*` commands, sent through `GSP_RM_CONTROL` and
answered. That is the control plane entire.

**What is still missing to put the card to work.** Object allocation.
Memory, channels and engines are made with `NV_RM_ALLOC`, which is a
different RPC and is not implemented. Until it is, the card can be asked
anything and given nothing to do.

### The interrupt tree

Built next, because every event the firmware raises on its own arrives
through it and the alternative is a core spinning on a queue pointer.
`kernel/src/nvintr.rs`: eight leaves of thirty-two vectors in four
subtrees, write-one-to-clear status, separate set and clear registers
for the enables, and a handler that clears only the bits this driver
armed. The sequences are taken from 30,913 accesses to the block in an
mmiotrace of nouveau on this same card, recorded in `OBSERVED.md`.

Two things that file settles. The enables gate delivery and not
latching - a vector nobody enabled still sets its bit, which is why one
leaf reads the same non-zero value for the whole of nouveau's trace and
is never written. And the firmware's own vector is asked for rather than
assumed: `NV2080_CTRL_CMD_INTERNAL_INTR_GET_KERNEL_TABLE` publishes a
stalling and a non-stalling vector per engine, and the card has now
answered it. Twenty-five engines; the firmware processor is engine 49
and owns vector 155, which is leaf 4 bit 27.

That answer corrected a reading taken from the trace. nouveau armed bit
27 and then bit 26, and bit 26 fired 5,126 times while bit 27 never
fired, which had been read as the assignment moving. It is not: 155 is
the firmware processor and 154 is the display. The five thousand
interrupts are a panel refreshing, the bit our own boots latch is the
firmware processor doing exactly what it should, and across three
seconds of nouveau loading with a working GSP-RM the firmware processor
raised its own vector no times at all. Both drivers poll.

The card has a software trigger, `LEAF_TRIGGER`, which raises any vector
in hardware as an engine would. So the whole delivery path - leaf,
enable, subtree, top, MSI, APIC, IDT, handler - can be tested with no
firmware running, in an order where each failure means something
different. Without it, "no interrupt arrived" and "no interrupt was
raised" are the same observation, and telling those apart is most of
what an interrupt driver needs to know.

The first attempt picked a vector in a leaf that read zero, reasoning
that a quiet leaf cannot be confused with an engine's traffic - and
nothing on this part is wired to that bit, so the leaf was quiet for the
same reason the trigger had nothing to raise. With the candidates taken
from the card's own table instead, every link is confirmed separately:
the leaf latches a disabled vector, the enables gate `TOP` and not the
latch, `LEAF` is write-one-to-clear, a self-addressed interrupt proves
the IDT entry and handler are live without the card taking part,
enabling puts the subtree in `TOP`, the card's MSI reaches the local
APIC, and the handler clears what woke it. Two host interrupts, two
service passes, one empty, and the empty one is the self-addressed test.

So an MSI from this card reaches this host, and AMD-Vi is not blocking
it. What has not happened is the firmware announcing a message of its
own: the vector has fired once in two boots and that once was this
driver raising it by hand. nouveau masks every interrupt on that falcon
off and polls, and so does this; whether unmasking `SWGEN0` routes a
queue message into leaf 4 bit 27 is the next experiment.

The firmware boot itself still polls, with interrupts off, deliberately:
an interrupt taken between a sequencer message and its first operation
is the race above, and re-introducing it to collect a statistic would be
a poor trade.


## The road to the first picture (2026-12-19)

The decision is to write this ourselves as far as a first triangle and
then choose about porting Mesa, with a working channel in hand rather
than a guess. Everything below is needed either way - a Vulkan driver's
kernel backend wants exactly these pieces - so nothing here is spent if
the answer later is "port it".

### Not a clear first. A semaphore.

The obvious first target is a surface cleared to a colour, because it
needs no shaders. It is the wrong first target, and the reason is the
same one this project keeps relearning: **a clear has eight ways to come
back blank for reasons that have nothing to do with whether the GPU
ran.**

An unaligned pitch or base. A surface clip left zero-sized. Zero colour
targets selected. A target format of `V_DISABLED`, which is what a
zeroed context looks like. Zero layers in the third dimension.
Conditional-render state inherited from an uninitialised context. The
clear's own RGBA enable bits clear. Or a stale CPU view of memory that
was in fact written. Every one of those produces no fault, no error
notifier, no signal - a channel that completes normally and a surface
that is unchanged.

A **host semaphore release** has none of them. Five methods, six dwords:
`SEM_ADDR_LO`, `SEM_ADDR_HI`, `SEM_PAYLOAD_LO`, `SEM_PAYLOAD_HI`, then
`SEM_EXECUTE` with `RELEASE | RELEASE_WFI_EN`. No engine object, no
`SET_OBJECT`, no graphics context, no render target. It is a host/PBDMA
method, so it executes even when everything about the engine is wrong,
and `RELEASE_WFI_EN` orders it after everything ahead of it in the
stream.

What that buys is the thing worth having: it isolates **everything this
driver has never done** - GPU page tables, a BAR1 mapping, channel
creation, GPFIFO entry encoding, USERD `GPPut`, the doorbell, the
work-submit token - from **everything about the graphics engine**. The
bugs will be in the first group. A distinctive payload appearing at a
pre-zeroed address proves the whole submission path in one observation,
and its absence points at one layer instead of three.

So: semaphore, then `SET_OBJECT` plus a report semaphore from the engine,
then the clear. By the third stage every silent failure above is
attributable to render-target state alone, because the first two have
already excluded the submission path and the engine.

### Allocate an error notifier before the first submission

This driver is a GSP client, and **GSP writes the error notifier into
the host's memory directly** rather than the host deriving it from an
interrupt. The address is passed at channel allocation. The record's
`status` field is written last, so poll that and then read `info32`,
which carries a `ROBUST_CHANNEL_*` code - a wrong class, an MMU fault,
an illegal method, a PBDMA error.

It turns most of the loud failures from "something went wrong somewhere"
into one polled dword naming which. Worth an hour before the first
submission rather than after the first mystery.

### Facts, against guesses that were wrong

The 3D class on a GA106 is **`AMPERE_B`, 0xC797**. `0xC597` is
`TURING_A` and `0xC697` is GA100 only, so a plausible-looking guess at
"the Ampere 3D class" lands on the wrong chip generation in both
directions. The channel is `AMPERE_CHANNEL_GPFIFO_A` 0xC56F, compute is
`AMPERE_COMPUTE_B` 0xC7C0, the copy engine `AMPERE_DMA_COPY_B` 0xC7B5.

There is **no** `NV2080_CTRL_CMD_GPU_GET_CLASSLIST`. The call is
`NV0080_CTRL_CMD_GPU_GET_CLASSLIST_V2`, 0x800292, and it is on the
*device* rather than the subdevice; V1 passes a user pointer and should
be avoided. Ask the card rather than hardcoding the class.

**`SET_OBJECT` does not take a class id.** It takes an opaque
`classEngineID` returned by `NVA06F_CTRL_GET_CLASS_ENGINEID`,
0xa06f0101, called on the channel. Writing 0xC797 there would be wrong
in a way that looks right.

And with a linear layout, **`SET_COLOR_TARGET_WIDTH` is the row pitch in
bytes, not a pixel count**, with both base address and pitch required to
be 128-byte aligned. That is stated nowhere in NVIDIA's kernel tree - it
exists only as an assertion in Mesa. It is the single fact most likely
to cost a day.

The method definitions themselves *are* in the kernel tree, MIT
licensed, at `src/common/sdk/nvidia/inc/class/clc797.h` - 4,481 lines of
generated method and field definitions. No reverse engineering required
for any address in the stream.

## Parked direction: compartments and a content-addressed system (2026-12-19)

Two ideas Sean raised, held for after the GPU ladder:

- **Containers**: per-process views of the one VFS namespace (private
  mounts, private process table). The layering that makes it cheap
  already exists; keep the VFS layerable. A natural fit for an OS that
  runs Windows and Linux programs side by side - each app in its own
  world with exactly its own libraries.
- **Nix-style identity**: components addressed by the hash of what
  built them, the running system a set of pointers into an immutable
  store, upgrades atomic, rollback free. The embryo exists: the stick
  stages a build stamped with its commit and the boot log must say the
  same "or it booted something else." Scale the philosophy, not the
  implementation.

## Compute dispatch, specified (2026-12-19, research)

Compute on GA10x runs on the GR engine - there is no cheaper path
around the context machinery; the graphics bring-up IS the compute
bring-up. Once the context is promoted and a class object exists:

- `AMPERE_COMPUTE_B` (0xC7C0) under the channel, zero params,
  subchannel 1, SET_OBJECT {class, engine 0}.
- One-time: shared/local memory windows (0x02a0/0x02a4 = 0/0xfe000000,
  0x07b0/0x07b4 = 0/0xff000000); SLM setup skippable at slm_size 0.
- The QMD: version 3.0, 256 bytes, 256-aligned, in the channel's VAS.
  Minimal fields: major 3 at MW583:580; raster 1/1/1; thread dims
  1/1/1; PROGRAM_ADDRESS = absolute VA (no shift) at MW1567:1536 +
  MW1584:1568; REGISTER_COUNT 16; sm-config shared-mem min/target 1,
  max 26; API_VISIBLE_CALL_LIMIT = NO_CHECK(1); GLOBAL_CACHING 1.
  Completion: RELEASE0 address/payload fields + ENABLE + MEMBAR
  FE_SYSMEMBAR + ONE_WORD - the grid signs its own completion and
  orders its stores first.
- Launch: SEND_PCAS_A (0x02b4) = qmd_va >> 8, then
  SEND_SIGNALING_PCAS2_B (0x02c0) = 3 (INVALIDATE_COPY_SCHEDULE).
  INVALIDATE_SKED_CACHES (0x0298) first as hygiene.
- No SPH for compute - the QMD is the header. Code 0x80-aligned,
  absolute addressing, EXIT at the end, nothing else required.

The first shader, hand-assembled (research agent, from NAK's encoder
as the format reference; verify with nvdisasm -b SM86 if available):

```
MOV R0, lo(TARGET) : 0x00007802 <lo32>     0x00000F00 0x000FDE00
MOV R1, hi(TARGET) : 0x00017802 <hi32>     0x00000F00 0x000FDE00
MOV R2, 0xCAFEF00D : 0x00027802 0xCAFEF00D 0x00000F00 0x000FDE00
ST.E.STRONG.SYS [R0.64], R2
                   : 0x00007986 0x00000002 0x0C11493F 0x000FDE00
EXIT               : 0x0000794D 0x00000000 0x03800000 0x000FDE00
```

Scheduling word 0x000FDE00 = stall 15, no barriers - the conservative
hand-assembler's values. Pad with zeros to 0x80 after EXIT.

## The textured quad, specified (2026-12-20, research)

Everything the kernel builds; the shaders come from tridump v2's
capture. Pitch-linear sampling is legal on Maxwell+ (TEXHEAD_PITCH,
TWO_D_NO_MIPMAP only, base and pitch 32-byte aligned, pitch under
2 MiB) - no blocklinear needed.

**TIC** (8 dwords, 256x256 R8G8B8A8_UNORM pitch 1024, identity
swizzle): dw0 0x58d24908 (A8B8G8R8 sizes, UNORM x4, sources RGBA);
dw1 = address bits 31:5 in dword bits 31:5 (addr & 0xffffffe0);
dw2 = addr>>32 (15:0) | HEADER_VERSION SELECT_PITCH(2) at 23:21
(0x00400000); dw3 0x00070020 (pitch>>5 in 15:0 = 0x20, the three
LOD-quality bits 16..18); dw4 0xe38000ff (width-1, TWO_D_NO_MIPMAP
at 26:23, border 31:29); dw5 0x800000ff (height-1, depth-1 zero,
NORMALIZED_COORDS bit 31); dw6 0x03000000 (aniso spread funcs);
dw7 0.

**TSC** (8 dwords, nearest/clamp): dw0 0x00026092 (clamp-to-edge
x3, sRGB-conversion bit 13, font filters); dw1 0x00000291 (point
mag/min/mip, cubemap auto-span); dw2..7 zero. Linear filtering:
dw1 filters become 2/2.

**State sequence** (clc797.h): TEX_HEADER_POOL_A/B/C 0x1574/8/c
(va hi, lo, MAXIMUM_INDEX 21:0 = count-1); TEX_SAMPLER_POOL_A/B/C
0x155c/60/64 (…, max 19:0); INVALIDATE_TEXTURE_HEADER_CACHE_NO_WFI
0x1428 = 0; INVALIDATE_SAMPLER_CACHE_NO_WFI 0x1424 = 0;
SET_SAMPLER_BINDING 0x1234 = 0 (independently). Pools are 32 B per
entry. Then the descriptor-set buffer (256 B, 256-aligned) bound as
the FS cbuf: SET_CONSTANT_BUFFER_SELECTOR_A/B/C 0x2380/4/8 (size,
va hi, va lo) + BIND_GROUP_CONSTANT_BUFFER(4) 0x2410+4*32 =
VALID(bit0) | shader_slot<<4.

**The handshake**: a combined-image-sampler descriptor is one u32,
tic_index | tsc_index<<20 - for us 0. It goes at offset 0 of the
set buffer. The FS finds it by ldc from the cbuf whose slot the
blob's own cbuf_map names: the 132 bytes after nak_shader_info
(26.2.3 blob bytes 944..1076) = cbuf_count u32 + 16 x {type u8
(3 = DESC_SET), desc_set u8, dynamic_idx u8, pad, desc_offset u32};
find the DESC_SET entry's map index i, bind at SHADER_SLOT = i.
Read the map before wiring - if the capture's FS carries type
UBO_DESC(5) instead, the bind path differs (NVK's MME cbuf-desc
route) and the app's set layout should be simplified until it maps
as DESC_SET.

**Quad vertex path**: stride 16, attribute 0 = R32_G32 FLOAT at 0,
attribute 1 = R32_G32 FLOAT at 8 (verify R32_G32's
COMPONENT_BIT_WIDTHS code in clc797.h - likely 4 - before boot).

**Capture diff list**: expect the pools, both invalidates, the
selector+bind-group (plain, not the MME), and the second
SET_VERTEX_ATTRIBUTE_A in tridump v2's push_dump.

Open risks: TSC max-LOD must mirror the capture app's sampler
(ours is 0); min cbuf alignment unverified - 256 is safe.

## BAR1 windows, specified (2026-12-20, research)

The firmware owns BAR1's root page directory and expects the client
to edit it in place - the GSP-era reference (bar/r535.c, MIT)
adopts the page named by the static info's bar1PdeBase and writes
entries directly; no RPC, no RM objects. Our static-info decoder
already carries BAR1_PDE_BASE at reply offset 2088.

Sequence per mapping:
1. Once: BAR1 CPU base/size from PCI BAR 1 (64-bit; laptop GA106 is
   typically 256 MiB). The BAR1 VAS spans exactly the aperture.
2. Pick a BAR1 offset top-down from the aperture's end, and walk
   the firmware's tables from the root (PRAMIN reads) to prove the
   path unpopulated before claiming it - the console's scanout is
   mapped through the low offsets of this very table, and every
   glyph the kernel draws traverses it.
3. Build the missing subtree with the existing nvmmu Builder - same
   ver2 format, full 5-level chain - vidmem-backed via FbCarve,
   PRAMIN-written with readback, then splice into the live root by
   read-modify-write of only the entries on the path.
4. Invalidate: 0xb830a0 = pde_base >> 8, 0xb830a4 = 0, 0xb830b0 =
   0x80000000 | 0x7, poll bit 31 clear (vmmtu102.c ordering; these
   MMU registers stay client-writable under GSP).
5. CPU access at BAR1_base + offset, write-combining; a readback
   through the window flushes posted writes.

Hard rules: never touch a populated entry; never use the
UPDATE_BAR_PDE RPC for BAR1 (function 70 would replace the
firmware's root and orphan the console's mapping - the reference
only does that for BAR2). Follow-up someday: adopt BAR2 the same
way (instmem/r535.c) to write page tables without PRAMIN.

## Page flipping, specified as far as source allows (2026-12-20)

The display chapter's opening move. All reference code involved
(disp_r535.c, wndwc67e.c and kin) is MIT.

**Takeover, once**: 64 KiB VRAM 64K-aligned as display instance
memory -> INTERNAL_DISPLAY_WRITE_INST_MEM on the internal subdevice
{phys, 0x10000, ADDR_FBMEM, WRITECOMBINED}; NV04_DISPLAY_COMMON
(0x0073, zero params); INTERNAL_DISPLAY_GET_STATIC_INFO for
windowPresentMask; a client-formatted RAMHT inside the instance
memory; NVC670_DISPLAY root (zero params). GA10x: windows 2h/2h+1
serve head h - the console is window 0, head 0.

**Window channel 0xC67E**: INTERNAL_DISPLAY_CHANNEL_PUSHBUFFER
{addrSpace, phys, limit, hclass 0xC67E, instance, valid} then the
class alloc under the root with NV50VAIO_CHANNELDMA params
(channelInstance). Push model is NOT GPFIFO: flat ring the hardware
polls, header = count<<18 | method>>2, GET/PUT byte offsets in BAR0
at 0x690000 + window*0x1000. Surfaces are named by ctxdma
(NV_DMA_IN_MEMORY, kind 0 = pitch-linear) hashed into the RAMHT
(entry byte format = the one open read: nvkm/core/ramht.c).

**The flip** (clc67e.h): PRESENT_CONTROL 0x308 (interval 1,
NON_TEARING), SIZE 0x224, STORAGE 0x228=0, PARAMS 0x22c (format
0xCF), PLANAR_STORAGE(0) 0x230 = pitch>>6 (= 256 for us),
CONTEXT_DMA_ISO(0) 0x240, **OFFSET(0) 0x260 = phys>>8 - the flip is
this word**, POINT_IN 0, SIZE_IN/OUT w|h<<16, interlocks 0, UPDATE
0x200 (RELEASE_ELV) - latches at the head's next vblank. Steady
state = rewrite OFFSET + UPDATE. Completion = the channel's own
semaphore release. Supervisor interrupts: firmware's problem
entirely; the client never sees SV1/2/3 under GSP.

**The one unknowable-from-source**: whether WRITE_INST_MEM blanks
the lit GOP raster (its surface resolves through the OLD context
arena). The four-boot ladder answers it safely, console as canary,
boot log reaching the stick as the recovery channel either way:
- Boot A: takeover only. Pass = console still scrolling.
- Boot B: + window channel alloc'd, no methods.
- Boot C: + image_set naming the console's own surface + UPDATE,
  semaphore polled - proves the machinery with zero visual change.
- Boot D: alternate OFFSET between console and back buffer per
  vblank: zero-copy presents, the dance drops its 23 MB copy.
If A fails, flip-only is dead and the chapter grows into core
channel 0xC67D + full head state (a different month); the current
copy-engine present remains the working fallback throughout.

## Non-stall completion, specified (2026-12-21, research)

Pure hardware, client-owned; the firmware's only role was handing us
the vector table we already parse ("non-stall" column = leaf-0
vectors 2, 7, 8, 10). No event RPC.

Method changes that make a release also interrupt:
- Host: after SEM_EXECUTE, method 0x0020 NON_STALL_INTERRUPT data 0
  (release grows 6 -> 8 words).
- CE: LAUNCH_DMA INTERRUPT_TYPE bits 6:5 = NON_BLOCKING(2) - release
  word 0xC -> 0x4C, blit 0x38E -> 0x3CE.
- GR: REPORT_SEMAPHORE_D AWAKEN bit 20 - 0x1000F000 -> 0x1010F000.
- Compute QMD: no verified awaken field; keep polling it.

Routing: GA100+ = one vector per runlist through the same 0xB81000
leaf/top tree nvintr already services; the firmware wired our
channel's vector into RAMFC at alloc. Which table value it picked is
unverifiable until a boot: arm every listed vectorNonStall and log
which fires. Register semantics identical to nvintr's existing
leaf/enable/rearm model.

Handler: W1C the leaf bit, wake a single Wait::Gpu kind, existing
top+MSI rearm tail; waiters re-check their semaphore word in a
bounded wait - memory stays the authority, so spurious and lost
wakes are both absorbed by design.

Policy: spin for sub-millisecond waits (the 165 Hz dance), interrupt
-wait past ~1 ms (GR spin-up, compute, one-shot legs).

## The road to the game, scoped (2026-12-21, research)

DXVK's floor: Vulkan 1.3 + ~50 required features (its own device
checks). NVK on THIS GA106 reports Vulkan 1.4 (our capture's
system.log) with every load-bearing bit present - DXVK-on-NVK is a
routinely tested upstream pair. Feasibility therefore reduces to:
give NVK a kernel to stand on and an OS to compile against.

The chosen shape:
- Kernel GPU surface = the nvkmd five verbs (memory incl. BAR1 CPU
  mappings, VA alloc/bind, queue = channel + userspace USERD/
  doorbell, exec-by-VA, timeline sync objects - the one new kernel
  object). BAR1 and the rest are already specced above.
- Userspace Vulkan = Mesa/NVK/NAK cross-built with MinGW as a PE
  vulkan-1.dll: Mesa's own Windows abstractions do the portability
  work against Muninn's growing win32 floor; NAK targets
  x86_64-pc-windows-gnu. Plus a small Muninn nvkmd backend
  (nouveau's is six files) and one WSI surface type over our
  compositor.
- DXVK and FAudio ride as unmodified PE DLLs.

From-scratch minimal Vulkan: rejected with the reason stated -
Unity ships DXBC translated to SPIR-V at runtime, thousands of
variants, so a real SPIR-V -> SM86 compiler is mandatory either
way, and the only one is NAK. From-scratch = NAK port plus
rewriting what NVK already is.

Milestones: GPU syscalls -> NVK compiles and clears a screen ->
DXVK's d3d11-triangle -> Unity player. Honest sizing: months, with
the win32+Mono breadth (Unity ships its own Mono; we owe VirtualAlloc
W^X, threading depth, file/registry edges) comparable to the
remaining graphics work.
