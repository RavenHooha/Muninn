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

## Memory (`memory.rs`, `heap.rs`, `pool.rs`)

A physical frame allocator over the bootloader's memory map, able to hand
out 4 KiB frames and 2 MiB huge pages. Page tables are managed through
the `x86_64` crate's `OffsetPageTable`, which works because the
bootloader maps all of physical memory at a known offset — so a page
table at physical address P is readable at `phys_offset + P`.

The kernel's heap is three things, each filled from the one after it and
each letting go of its lock before it asks: cells of 16 to 2048 bytes, a
stack for each size on each core, so that taking one is a load and a store;
a sorted free list for up to a megabyte; and another for what is larger,
which grows by runs from the frame allocator, joins them, and gives them up
again when a program is refused memory (`heap::trim`). Nothing is mapped or
unmapped for it: it is all seen through the view of physical memory. It
begins with 256 MiB. It was that and no more until 2026-12-30, one list for
everything, and every free walked it.

What the kernel asks for whose size a file, a program or the screen decides
is asked for with `heap::zeroed` or `try_reserve`, which can say no;
`tools/polite.py` refuses anything else. `bench` at the prompt says what an
allocation costs, alone and with every core at it, and `SYSBENCH.EXE` the
same of a system call and a wake.

The list had one memorable bug: `take()` skipped any block whose alignment padding was non-zero but smaller than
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

- its **vector registers** (`xsave`/`xrstor`, or `fxsave`/`fxrstor` on a
  processor without XSAVE - `xstate.rs`), which the kernel never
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
(or XSAVE) image, `MXCSR = 0` means every SSE exception unmasked, and the first
inexact result raises a vector with no handler.

**Urgent threads** are the ones that play. A thread with time-critical
priority, or that asked `avrt.dll` for a task about sound, goes ahead of
the others on its core when it wakes. All of them together get half of a
core that way, counted over each 10 ms, and wait their turn past that. The
other priorities are kept and given back, and change nothing yet.

**Leases** are the distinctive part. A lease hands one or more cores to a
task outright: no other thread scheduled there, no timer, no kernel
housekeeping. Work stealing respects a lease — a leased queue is not
yours to touch — and `lease delivers the machine` is a check that a full
lease returns the undisturbed number.

### A thread's registers (`interrupts::Frame`, `context.rs`)

Every way out of ring 3 leaves the program's registers in one place and
one shape: a **trap frame** of twenty-one words at the top of the
thread's landing stack — fifteen general registers, a slot that says
how it got there, then `rip`, `cs`, `rflags`, `rsp`, `ss`. An interrupt
or fault has the processor push the last five; the stub (`trap_stub!`,
the fault stubs) pushes the rest. The system call stub builds all
twenty-one itself, with `rcx` and `r11` in the `rip` and `rflags` slots
because that is where `syscall` put them, and goes back with `sysret`
unless something rewrote the frame, in which case `iretq`. No interrupt
handler is compiler-generated any more, so nothing about a thread
interrupted in ring 3 is "wherever the compiler put it".

**Stopping a thread** for `SuspendThread` or `GetThreadContext` is a
handshake, not a hope. A thread that comes into the kernel from ring 3
by a way that checks for suspension on the way out (a call, the timer,
the nudge) publishes its frame's address in `user_frame`; once it has
also saved its vector registers (at a switch, a sleep, or parking) it is
*stopped*. From then until it takes the frame back, the frame is the
holder's alone: a system call runs on a private copy of the registers,
taken before the frame is published, and its answer is written in only
after. On the way out the thread clears `user_frame` and then reads its
hold counts, while a holder raises a count and then reads `user_frame`,
both sequentially consistent — so a holder never sees a thread as
stopped while it can touch its frame or reach ring 3. *Stopped* means
the program's registers are frozen, not that the kernel is idle for the
thread: a call it was inside may still finish its work and write the
buffers it was given, as a suspended thread's I/O completes on Windows. A thread running the
program on another core is brought in by the **nudge**, an IPI whose
handler does nothing but arrive. `SuspendThread` on another thread
returns once it is stopped; `GetThreadContext` and `SetThreadContext`
hold the thread by a count of their own for the length of the call, so
they work on a thread nobody suspended without changing what the next
`SuspendThread` returns.

The frame and the saved vector image are what `context.rs` turns into
Windows' `CONTEXT` and back: one layout and one fill, which the
exception path (`seh.rs`) uses too. Writes are checked — user addresses
for `rip` and `rsp`, only arithmetic flags and DF, the user selectors
whatever was asked, MXCSR masked to its writable bits — because a bad
value would make the way back fault in ring 0.

**AVX is on wherever the processor has it**, because Windows turns it on
and a program that sees AVX in CPUID uses it - Wwise did, from a
function's prologue, and died on the first VEX instruction while the
kernel had only OSFXSR set. Every core gets CR4.OSXSAVE and XCR0 = x87 |
SSE | AVX (only components the processor reports, and nothing the kernel
does not save - never AVX-512 or AMX); a processor or emulator model
without XSAVE gets FXSAVE, and CPUID then truthfully says no OSXSAVE.
A thread's image is 1024 bytes, 64-byte aligned, in the standard XSAVE
layout: the FXSAVE region (which is `FltSave`), the header, the YMM upper
halves. Plain `xsave`, never the optimised forms, so every byte is the
register's when `GetThreadContext` reads it. The upper halves travel in
an extended CONTEXT - CONTEXT, `CONTEXT_EX`, then an XSAVE header and
AVX's 256 bytes on a 64-byte boundary - for `GetThreadContext` and
`SetThreadContext` with CONTEXT_XSTATE and for every exception delivered
(`seh.rs`), and `RtlRestoreContext` loads them back. Anything a program
wrote that will be `xrstor`ed in ring 0 goes through one door,
`xstate::sanitize` in `with_stopped`: header in standard form, only
enabled components, MXCSR masked. QEMU runs with `-cpu host` so the suite
exercises all of it; `cpu=qemu64` runs the fallback.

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

**Sound** (`hda.rs`, `audio.rs`, `sound.rs`; `design/SOUND.md`): the HD
Audio controller, the codec's graph and the way through it to a
loudspeaker, and the mixer. Each stream is a ring in its program's own
memory, 48 kHz and two channels of 32-bit integers; the chip interrupts
every 10 ms and the handler adds the streams up, a few milliseconds ahead
of what is being played. Everything about formats and rates is done in the
program (`userland/common/samples.rs`). A number a program writes into the
ring's first page is cut to what is possible before it is used.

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

**Opening a file does not read it.** A handle is the file's place - FAT
cluster runs walked once at open, or the NTFS run list - and a read at
offset N reads the 128 KiB blocks around N through a block cache bounded
at eight megabytes. A FAT write by name anywhere bumps a generation
number, because a rewrite can move a file: an open file then looks at
its own record again before its next read, and only one that was itself
rewritten has its runs and its cached blocks made again.

**Who waits for whom** (`lock.rs` `Shared`, `stick.rs`, `pages.rs`).
The table of volumes is looked at by any number at once and had alone
only by whoever changes a file; a file's own lock is the same. Nobody
holds either while a stick is busy, in so far as it can be helped:

- a file's bytes are read without the volumes, and read again if the
  file was changed by name meanwhile;
- what is not in memory is read from the stick with the page cache let
  go, the pages it belongs in marked so that they are still there after;
- one thread writes to the stick. A program that wants its file safe
  (`FlushFileBuffers`) asks and sleeps until that file's own pages are
  on the stick and what says where files are is written down after
  them - one write for everybody who asked meanwhile. It does not wait
  for what other files are owed: that goes out when nobody waits, a
  piece at a time, and whoever asks is served between two pieces. One
  that left a lot owed waits for all of it, after it has let go of the
  volumes;
- whoever reads the stick goes first. What nobody waits for stands back
  for as long as reads come one behind the other, up to a fifth of a
  second a piece. What somebody waits for stands back five
  milliseconds, and then has the stick for the whole of it, a tenth of
  a second at a time, with those who read standing back in their turn:
  the lock on the stick is had for one command and goes to whoever asks
  at the right moment, which is no order at all. Between two such
  writes the stick is left to those who read it for 150 ms, if anybody
  is reading;
- the writer takes what says where files are between two changes to
  them, and for that it keeps out those who change files and not those
  who look (`vfs.rs` `CHANGING`);
- what says where files are stays in memory ahead of what is in them,
  and what is in memory of a stick is as much as the machine has to
  spare: half of what is free and promised to nobody, in frames of its
  own, given back the moment somebody needs them (`stick::give_back`);
- a directory search is the whole directory at one moment
  (`SYS_LIST`), kept by the program that searches;
- a core waiting for a stick or the disk answers the other cores
  (`tlb.rs`), as one waiting for a lock does.

Measured with `MUNINN_SLOW=1` (`tools/console.py`), which makes the
emulator's stick as slow as a real one: three starts of a browser had
their threads wait 890 seconds for each other in a run of 110, and 58
after. `MUNINN_SLOW=2` is the laptop's own stick as it was timed, a
megabyte a second written. There the calls of those three starts that
took more than a quarter of a second came to 573 seconds between them
while every asking was for everything, and to 129 after; those among
them that asked for a file to be safe to 282 seconds and to 11, and
each asking waited 930 ms then and 133 now.

### What a power cut leaves (`stick.rs`, `journal.rs`, `pages.rs`)

A write is done when it is in memory, and the stick has it a little
later. What is promised of that "later", on the stick with the journal:

- **What says where files are is whole.** The table, the directories
  and the records in them are on the stick as they were at one moment
  between two changes, the last that was written down: every change
  before it is there entire, and none after it by halves
  (`journal.rs`).
- **A file somebody asked for is all there.** When `FlushFileBuffers`
  returns - or a write through a handle opened to write through - the
  file's bytes, its length, its name and its place are on the medium.
  The call returns once the journal has what says so, which may be
  before each sector of it is in its place; the next boot puts them
  there. (The journal has the sectors that change and not their pages
  since 2026-12-31. A kernel from before that does not know such a
  journal and leaves it: it is not to be started on a stick whose last
  boot was cut off under this one.)
- **A file is there before its name is.** One that is renamed, or
  written whole over one that was there (`vfs::write`), has its bytes
  on the stick before the change of names is written down
  (`fat::Blocks::ahead`). After a power cut the name has the old file
  or the new one, whole - the way programs replace a file they must
  not lose, and most of them do not ask first.
- **A file that was removed is whole until that is written down.** The
  clusters it gave up are not given to another file before then
  (`fat::Blocks::let_go`); they were, at once, and a power cut brought
  back the old file with the new one's bytes in its last cluster -
  or a directory with a file's bytes in it. Only a volume with no
  other cluster free gives them out sooner.
- **A file nobody asked for may be behind what is written about it.**
  When a program asks for its own file, what says where files are is
  written down for every file, and of the others only what belongs to
  that asking. So a file that was being written just then, and that
  nobody asked for, can have its name, its length and its clusters on
  the stick before its newest bytes; those clusters hold what they
  held before. That is what NTFS promises on Windows, where only what
  says where files are goes through the journal, and more than FAT
  does there, which has no journal. When nobody asks, everything is
  written once a second, what is in files before what says where they
  are, and then no file is behind.
- **Bytes written into a file where it lies** are the old ones or the
  new ones, sector by sector, until somebody asks for the file.
- **How long "later" is.** A second, when nothing reads the stick.
  While programs read it without a pause, what nobody asked for goes
  out between their reads, a piece of 64 KiB every fifth of a second
  at the least, until 32 MiB are owed; then whoever writes more waits
  for the stick.

A stick without the journal - any but the first - has what says where
files are written at once, after everything in files that was owed
before it, as it always was.

`tools/fatcheck` cuts the power after every sector of a day of this
(`a_file_asked_for_is_all_there_whenever_the_power_goes`) and holds
what is found to each of these lines.

### The Windows drive (`gpt.rs`, `ntfs.rs`)

The laptop's internal disk is GPT, and Windows' partition on it is NTFS.
It is mounted **read-only, by construction, three times over**:

- the NVMe driver fences any namespace whose block 1 says `EFI PART`, as
  soon as its I/O queue exists, and `start` - which every command goes
  through - refuses everything but read and flush to a fenced namespace,
  but for a write that lies whole inside Muninn's own partition of it,
  where there is one (below);
- the NTFS driver's device is `nvme::ReadOnlyPart`, a type with no write
  method that does not implement `fat::Blocks`;
- the VFS refuses any change whose path resolves to the Windows volume
  before a filesystem is asked, and kernel32 reports it as
  `ERROR_WRITE_PROTECT`, which is what Windows says about a
  write-protected volume.

Only GPT Basic Data partitions are probed; the EFI system, Microsoft
reserved and recovery partitions are listed in the log and never opened.
The volume is last in every lookup: a path on Muninn's own volumes is
theirs, anything else that Windows has is read from Windows. `C:\...`
paths therefore reach the Windows drive (`winpath` drops the letter, as
it always has) while every file on the stick stays where it was.
Files Windows keeps compressed by its overlay filter - `compact /exe`,
CompactOS, and what some installers do to their own files: Google's
Chrome arrives with 55 of them - are read (`wof.rs`): the file is a hole
as long as what it holds, the packed bytes are in a second stream of it
in chunks, each packed by itself with XPRESS or LZX, and a chunk is
unpacked as it is read. They are shown as Windows shows them, as plain
files. `tools/ntfscheck` holds the unpacking to what wimlib packed, and
`sums` holds a list of files on the real drive to what Windows itself
read out of them. NTFS-compressed, EFS-encrypted, dedup, WIM-backed and
online-only OneDrive files are refused by name rather than read as zeros; a Fast
Startup or hibernated Windows is mounted anyway and said so, since
nothing is written. `tools/ntfscheck` holds the reader to ntfs-3g on a
WSL-built image, and the emulator boots with that image as the Windows
partition of a GPT disk on a second NVMe namespace (`tools/mkntfsdisk.py`).

### Muninn's own partition (`gpt.rs`, `nvme.rs`, `settle.rs`, `sysman.rs`)

A disk that is somebody else's can have one partition that is Muninn's:
one of type `8C06C72A-5588-4EA4-8CB2-EEF9609457AA`, which its owner makes
beside the other system. No other system gives a partition of that type
a letter, mounts it or offers to format it. It is the only place on a
disk with a partition table that Muninn writes, and the rule has three
parts that do not depend on each other:

- **Which blocks.** `gpt::own` gives leave only from a table that holds
  in every part: a protective record in block 0 and no other account of
  the disk there, both headers whole by their checksums and each pointing
  at the other, both copies of the entries whole, the same, and outside
  the blocks they hand out, no entry backwards or outside those, no two
  sharing a block, and exactly one of Muninn's type, 64 MiB at the least.
  Anything else is no leave at all, and the boot log says which part
  failed. The decision is made once, at bring-up, before anything can
  write.
- **Every write.** The namespace stays fenced. `start` reads the blocks
  out of the command itself, as the drive will, and lets a write through
  only if all of it is inside the partition: one block over and the whole
  write is refused. `write_allowed` asks the same function, so a check
  can hold the driver to it without sending anything.
- **When.** Nothing is written to the partition until somebody types
  `settle`. One with no volume of Muninn's on it is left as it was found,
  every boot. `settle` makes a FAT32 volume there (`fat::format`, laid out
  as Windows lays one out), and refuses a partition that holds another
  system's volume unless told `settle over`.

The volume is kept as the stick is (`stick.rs`, at `OWN`): a write is
done when it is in memory, what says where files are goes by way of a
journal on the volume itself, and a program that asks for its file waits
for that file. So a power cut leaves it as it leaves the stick. The disk
under it does many things at once, so nobody stands back for anybody
there.

It is mounted before the stick, and what the stick carries for the system
is copied to it: at `settle`, and at each boot whatever is new
(`settle::bring`). What is new is known from a list, `SYSTEM.MAN`, which
`tools/carries.py` writes when the stick is staged - a line a file with
the CRC-32 of its bytes - and not from reading the stick, which would be
forty seconds of every boot. Each file is summed on its way across and
one that is not what the list says is not kept. The partition keeps the
list it was brought up to date from, written after everything it speaks
of; what the stick no longer carries is removed by that list, and a file
that is in no list - anything a program made - is never touched.

Which volume a new file goes to (`vfs::For`): what programs make is made
on the partition, and what the kernel saves to be carried away - the
boot log, a verdict, a picture of the screen - on the stick, where
another machine can read it. A file that is there already is changed
where it is, and a directory that is on one volume only gets what is
made in it: a folder that exists on the stick alone is how a program's
output is sent to the stick on purpose.

A file on any of Muninn's volumes says when it was made and when it was
last written (`fat::set_now`, `vfs::stat_times`): the driver has no
clock, so whoever changes a volume says what time it is, and a record is
stamped with it. Every file used to say 1980. The time is UTC, which is
the wall Muninn has until it has a zone of its own to be set to.

With no such partition, or one nobody has said `settle` to, everything is
as it was, on the stick. `tools/settlecheck.py` holds all of this from
outside, in the emulator, against a disk every block of which is filled:
not told to settle, not one byte changes; told to, every byte outside the
partition is as it was, the volume passes `fsck.fat`, and its files are
the stick's byte for byte as mtools reads them.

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

### Virtual memory (`vad.rs`, `vm.rs`)

The slot is 512 GiB. The loader keeps three fixed stretches of it: the
image, the shim and the window buffers in the first 160 MiB; the card's
window, the libraries and the thread slots from 1 GiB to 6 GiB; the
import traps in the last 4 GiB. The rest - about 503 GiB, in two pieces -
is `VirtualAlloc`'s, kept per process as a map of reservations
(`vad.rs`): each starts on a 64 KiB boundary and holds runs of reserved
or committed pages with a protection. That map is pure bookkeeping and
is tested on the build machine (`tools/memcheck`).

**A commit is a promise, not a frame.** A committed page gets a zeroed
frame the first time anything touches it - the program, or the kernel on
its behalf, since `readable`/`writable` fault pages in too. A commit is
refused when the free frames would not cover every committed-and-untouched
page on the machine; with no paging file, the commit limit is the memory.
Shared regions, copy-on-write views and the card's memory take frames
only past that promise (`vm::take`). Page tables, window buffers and the
kernel's own frames are not checked against it: they come out of 32 MiB
held back for them, and page tables under a released range are given
back. So the promise holds while those stay inside the slack, which is
not the same as never failing.

A system call that sleeps copies through the kernel and out after
(`vm::copy_to_user`), so a buffer freed meanwhile fails the call. Any
other ring 0 fault on an address the program no longer has ends that
program (`vm::rescue`) and never the machine. Protection lives in the page
tables: no-access and guard pages keep their frame and lose the user bit,
and a guard page faults once into STATUS_GUARD_PAGE_VIOLATION.
`VirtualQuery` answers from the map, and over the loader's ranges from
the page tables, so a walk from the lowest address to the highest is
truthful the whole way. Mappings are taken away under the process's
lock, every core is told after it is dropped, and frames go back last.

The heap (`userland/kernel32/src/heap.rs`) sits on top: sixty size
classes with a free list each, carved from reserved arenas a run at a
time, one lock per heap, and anything over 508 KiB a reservation of its
own.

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

Every thread gets a **thread slot** of its own (`user::PE_THREADS`): a
thread environment block, which GS points at while the thread runs,
because `gs:[0x30]` is compiled into the first instructions of the C
runtime; its `TlsAlloc` slots and fibre-local values; a copy of every
module's implicit thread-local storage; and a stack as large as it asked
for. Implicit TLS is set up from each module's TLS directory — the
program's and every library's: the module holds an index the loader
writes, the thread block holds an array, and a variable is
`array[index]` plus an offset. A library loaded at run time gets a block
in every thread already running. Slot zero is the main thread; there are
sixty-four.

Libraries start in **dependency order** — each after the libraries it
imports from — whether placed with the program or loaded later, with
their TLS callbacks before their `DllMain`. The kernel works the order
out and appends to the shim's `DLL_TABLE`; the shim calls the entry
points, and tells every started library about each thread that starts
and ends. All of it happens under the loader lock, which is a critical
section the process block points at (`LoaderLock`, 0x110), because
programs look: Chromium asks whether its own thread holds it by reading
the section's owner through that pointer.

Images are relocated if they need it. A 140 KiB Rust binary needs 295
fixups. Once a library is placed, moved, bound and given its
thread-local storage - all written by the kernel through the program's
own pages - each of its sections is given the protection its header
asks for, as the program's own are: code that cannot be written, data
that cannot be run.

Imports are found **by name or by ordinal**: an import whose thunk has
the top bit set names an export by number, which is how anything linked
against Microsoft's `ws2_32.lib` imports the classic Winsock calls
(`ws2_32`'s `build.rs` pins those to Windows' ordinals). `GetProcAddress`
takes an ordinal too. An import **nothing provides** is not left holding
the file's bytes: it is bound to a trap address of its own in
`user::PE_TRAPS`, a range that is never mapped. The program loads - most
programs import functions they never call - and the first call through
one faults on that address, which the page-fault handler recognises: it
prints `library!function called but not implemented` with the caller as
`image + offset` and its call stack, and ends the process with
STATUS_ENTRYPOINT_NOT_FOUND (0xC0000139), before the program's own
exception handlers are asked. `IMPTEST.EXE` is the check.

### The shim

`userland/kernel32` is seven hundred and fifty functions of kernel32
and ntdll, **compiled separately**, linked for the address it is
mapped at, and read off a disk. It starts as any Windows library does, with
headers, sections and an export directory, written by `tools/mkshim.py` from
the symbols the linker actually produced. The loader reads that, so the
kernel does not know the list and does not get rebuilt when it changes; the
shim's own `GetProcAddress` reads it; and so may a program, as Chromium does
to ntdll. Its code cannot be written and its data cannot be run.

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
  implementations, honest answers (`IsDebuggerPresent` returns zero
  because nothing is debugging, not because it did not look), and stubs that
  are only correct while nothing exercises them. Each says which it is.
- **Exceptions are Windows' x64 model, done in ring 3.** The kernel
  turns a fault into an `EXCEPTION_RECORD` and `CONTEXT` on the
  program's stack and resumes it at the shim's dispatcher; the kernel
  keeps only the unwinder (`unwind.rs`: every unwind code, chained
  entries, epilogues, the establisher frame, XMM6 to XMM15), reached
  through one call that does what `RtlVirtualUnwind` does. The
  dispatcher, `RtlUnwindEx` (consolidating unwinds included, which is
  how Microsoft's C++ runtime runs a catch block) and `RtlRestoreContext`
  are the shim's, and are exact enough that a C++ runtime linked into a
  program - Microsoft's or GCC's - works against them unchanged
  (`EHTEST.EXE`, `GCCTEST.EXE`). The shim has no function table of its
  own; a walk that meets its frames goes on from where the program
  called in (`InFlight` in `main.rs`). Every exception is logged on its
  way in - the first chance, as a debugger would see it - with a short
  stack: the first 32 of a process, then a count. A C++ exception says
  the type it threw, and IL2CPP's wrapper the managed exception and its
  message inside it.

### The libraries

`msvcrt.dll` is a real PE library the loader finds on a volume rather
than a table the kernel carries: about a hundred and ninety exports, with
a printf that formats, a scanner, a calendar, `setjmp`/`longjmp` in naked
assembly, stdio, descriptors and the heap. `advapi32`, `user32`, `gdi32`
and `ws2_32` sit beside it — the first and last mostly saying no, the
middle two a window system.

Every modern binary asks for its C runtime as `ucrtbase.dll` or through
one of the dozens of `api-ms-win-crt-*` forwarder libraries Microsoft
split it into. They all answer to `msvcrt.dll`, which is what Wine does
and for the same reason: shipping dozens of near-empty forwarders would
copy a decision made for independent servicing, and nothing here is
serviced. `api-ms-win-core-*` is the kernel32 split and is skipped the
same way kernel32 is - except the Windows Runtime's sets
(`api-ms-win-core-winrt-*`, `-winrt-string-*`, `-winrt-error-*`), which
go to `combase.dll` as Windows' API set schema sends them, and
`api-ms-win-shcore-scaling-*`, which goes to `shcore.dll`.

What Unity's player imports beyond those has a library each, under the
name Windows gives it: `winmm` (`waveOut`; nothing records, and no MIDI;
its timer is kernel32's, on the same clock as `GetTickCount64`, and
winmm's five names are forwards to it, as on Windows), `hid` (no devices), `UIAutomationCore`
(no clients), `oleaut32` (BSTR, VARIANT and SAFEARRAY, real, at Windows'
ordinals), `crypt32` (stores, chains and the SSL policy, real - see
"Trusting a server" below),
`opengl32` (no context), `winhttp` (sessions, and no proxy), `iphlpapi`
(no ICMP for programs), `dwmapi` (composition is on; a window whose frame
is extended over all of it is blended by its own alpha, and hints about a
frame Windows would draw are refused), `shlwapi`, `bcrypt`
(`RDRAND`, then `RDSEED`, or a failure - never a weak substitute),
`bcryptprimitives` (`ProcessPrng`, from the same source; it has no way to
report a failure, so without a generator it ends the program),
`shcore` (96 dpi), `secur32` (a table with no packages) and `combase`
(real HSTRINGs and apartments; no classes to activate). Each says what is
true here, in its own comments. `DLLTEST.EXE` calls every function.
DirectWrite (`dwrite`) is there for Chromium, behind its one export: the
fonts in `C:\Windows\Fonts` by family, weight, stretch and style, a font
from any bytes through a program's own loader, and glyph numbers,
measurements, tables, outlines and pixels. The TrueType, CFF and
variable-font reading and the rasteriser are written here, know nothing of
Windows, and are held to Microsoft's answers on the build machine
(`tools/dwritecheck`, which also feeds them broken fonts). Glyphs'
hinting instructions are not run, and there is no text layout or
analyser: Chromium lays its text out itself. `DWTEST.EXE` draws a font it
makes.
XInput is there under all three names a game probes for -
`xinput1_4`, `xinput1_3`, `xinput9_1_0`, each with Windows' export
numbers, the guide-button calls by number only - and says what is true:
no controller is connected.

Chromium delay-loads a library for each kind of hardware and service it
might meet, and a name missing from one ends it. For what Muninn has none
of, each of these says so in the words Windows has for a machine
without it: `tbs` (no TPM), `wevtapi` (an event log whose service is
stopped), `wintrust` (nobody who could judge a signature, which is never
"signed"), `netapi32` (a machine that stands alone in
WORKGROUP, joined to no domain and no directory), `ncrypt` (no key
storage provider),
`winusb`, `cfgmgr32` (a device tree that is only its root), `pdh` (a
query, and no object to count), `dhcpcsvc` (no option can be asked for),
`bthprops.cpl` (no radio), and `powrprof` but for the processors' speed.
Real are the parts that are data and not devices: Bluetooth's service
records, `userenv`'s environment blocks, app container SIDs and group
policy that is never applied,
`wtsapi32`'s one session, `urlmon`'s zones (from the address alone;
nobody has named an intranet, so it guesses at none) and `propsys`'s
property store and order of variants. `apitest only devices nowrite`
asks the same of Windows, and `only setup nowrite` for the device tree,
sets of devices (`setupapi`), report arithmetic (`hid`) and logins by
package (`secur32`, which has none).

`shell32` has the shell's tree as items and folders (`places.rs`,
`items.rs`): the drives hang from the desktop, a path is taken as
strictly as Windows' shell takes one, and comes back as the disk spells
it. An item list is checked in full before it is used, since it comes
back from the program it was given to. `ShellExecuteEx` starts programs
and says ERROR_NO_ASSOCIATION for everything else; no call here opens a
window. Files and folders are moved, copied, renamed, deleted and made
through the shell both ways a program asks (`fileop.rs`): the
`IFileOperation` object, which is how Chromium puts a finished download
under its name, and `SHFileOperation` with its lists of names. The work
is `ops.rs`'s: a move is a rename where the filesystem can make one,
which is within a folder, and a copy and then the original taken away
anywhere else; a folder onto a folder is the two made one. What each
answers - to `PerformOperations`, to the listener given with an
operation, to `GetAnyOperationsAborted`, with and without
FOFX_EARLYFAILURE - is what Windows 11 answered to the same program
(`FILEOPT.EXE`), for everything that can be asked there without a window
coming up. Where Windows would put one up there is none, and nobody to
answer it: progress is not shown; a question the program said not to ask
is answered yes, as Windows answers it unasked; a question that would
have been asked - replace this? delete that for good? make this folder? -
is answered no, so that nothing is replaced or destroyed on a yes nobody
gave, and that one thing is said to have been cancelled. Deleting "to
the recycle bin" is refused (ERROR_NOT_SUPPORTED): there is no bin, and
what was asked to be undoable is not deleted for good. A change on the
laptop's Windows volume comes back as the kernel refused it,
ERROR_WRITE_PROTECT. A window has a property store of its own, and the program's
name for itself is kept; the desktop's furniture - a notification area,
a taskbar, a file manager, icons for files - is not there, and its
calls say so (`wanted_by_chromium.rs`). The functions programs import by
number have Windows' numbers and every other export is numbered past
them (`build.rs`). `oleacc` has the standard accessible object for a window - its
frame parts, which no window here has, are invisible - and hands an
object of a window's own to whoever asks, inside one process. `dxcore`
lists adapters with a Direct3D 12 or compute driver, and there are none.

`ole32` has COM's streams, initialising with its counts and spies, and
the ends of clipboard media. Classes are Muninn's own - the sound
devices, the two file dialogs and the shell's file operation so far -
and those a program registered with a library to be in; none that would
run in another process. A new compound file
(`docfile/`) is a tree in memory, written whole to its byte array when it
is committed or let go; an old one is not opened. A thread is told the
apartment it asked for - its own, the shared one, or none - because
programs check, though nothing is ever marshalled between threads here.
A window can be made a place to drop on (`drag.rs`), and its object is
held and never called: nothing is dragged.

`mmdevapi` is the sound device and WASAPI, for FMOD, Wwise and Chromium:
one endpoint when the codec has a way out, none otherwise, and no
microphone. A program's samples are converted and written into its ring
when it gives a buffer back, without a system call, and a thread of the
library's sets its events by the mixer's period. The answers are Windows
11's (`apitest only audio nowrite`). `winmm`'s `waveOut` goes to the same
mixer, and `avrt` makes a thread urgent. `PLAYTEST.EXE` plays known tones,
which the emulator writes to a file (`MUNINN_WAV`) and
`tools/wavcheck.py` compares.

### Security descriptors, and a token that says one thing (`userland/advapi32`)

SIDs, access-control lists, security descriptors and SDDL are data
formats, and advapi32 has them whole (`security/`): text into
descriptors with conditional, object, label and attribute entries,
validity, `SetEntriesInAclW`'s merging and `BuildSecurityDescriptorW`'s
rebuilding of a descriptor around it. `tools/secref.py` loads the
built library beside Windows' own and asks both the same generated
questions; the bytes agree, but where Windows loses a part of the old
descriptor that Muninn keeps, which is counted apart.

Accounts have names (`accounts.rs`): the ones every Windows has, the
machine, and the one user, `MUNINN\muninn`, with the domain and kind
Windows gives each. A bare name that is both the machine's and a user's
is the machine's, as there.

What a descriptor is for is not there. There is one user and no access
check, so the answer to "how is this protected" is the descriptor that
means not at all - owned by Everyone, a NULL DACL - and setting any other
fails with `ERROR_NOT_SUPPORTED`.

A token says who a process runs as, and it says the same of every
process: the one user, in the groups of one who may do everything, with
no privileges, no restrictions and no app container. It is the kernel's
object (`handles::Object::Token`), opened, held and closed like any
other, because programs ask - Chromium's browser will not start without
its user's SID. What a token cannot do is be made less:
`CreateRestrictedToken` and `CreateProcessAsUserW` with a token fail,
so a program that would build a sandbox from them hears that it has
none.

### Sockets (`kernel/src/tcp.rs`, `kernel/src/socket.rs`, `userland/ws2_32`)

TCP is a state machine that touches nothing: `tcp.rs` is given segments
and the time and says what to send, so `tools/tcpcheck` runs two of them
against each other on the build machine, over a wire that loses, repeats
and reorders. `socket.rs` holds every socket in one table under one lock -
streams, listeners, datagram sockets - with who is bound where, which
connection a segment belongs to, and who is waiting. A process may have
4096 and all of them together 32768. A segment or datagram for this
machine is handed from one to the other there and never reaches the card;
the rest goes through `net.rs`. A kernel thread, the net keeper, takes
what the card brings and moves the clocks on. The card's interrupt brings
it (`Nic::hush` and `listen`): the handler masks the card and wakes the
keeper, which takes frames until there are none, unmasks it, and looks
once more. While anybody has a socket it also looks at the clocks every
five milliseconds. A card whose interrupts turn out not to arrive is asked
every millisecond instead, and the log says so. `NETSPEED.EXE` says how
fast it all is, on Windows as well.

A lost segment is asked for by name: selective acknowledgement both ways,
and a probe when the end of what was sent is not answered for, because
nothing after it would show it missing. The window begins at 256 KB and
grows to 4 MB for a reader that keeps up with a line that can carry more.
One acknowledgement answers for all that was taken off the card in one go,
eight segments at most.

What happens to a socket is written down as it happens - data came, there
is room again, it connected, the other end finished - in Winsock's own
bits, whether or not a program has asked. `SYS_SOCKNEWS` reads and takes
them, and `SYS_SOCKWAIT` sleeps until any of a process's watched sockets
has some. ws2_32 builds everything that is told later on those two:

- `WSAEventSelect`, `WSAEnumNetworkEvents` and `WSAAsyncSelect`
  (`events.rs`), with Windows' rules for when an event is said again;
- overlapped operations (`pending.rs`): what cannot be finished at once
  returns `WSA_IO_PENDING`, is written down, and is finished in order by
  one thread of the library's own. `closesocket` ends what is left as
  aborted, and `muninn_ws2_cancel` is there for kernel32's `CancelIo`;
- the functions had through `WSAIoctl` (`extensions.rs`): ConnectEx,
  AcceptEx, GetAcceptExSockaddrs, DisconnectEx, TransmitFile, WSARecvMsg
  and WSASendMsg.

An option that asks for something not done is refused, not accepted
(`options.rs`): multicast groups, the control data of a datagram, urgent
data. A datagram to another machine has to fit one frame, 1472 bytes,
because nothing is sent in fragments; to this one it may be 65507.

`SOCKTEST.EXE` asks all of this between sockets of its own, 252 checks. It
was run on Windows 11 first, and what Windows answered is what it expects.

### Trusting a server (`userland/crypt32`)

The game's TLS is Unity's own - mbedTLS inside UnityPlayer.dll, for
UnityWebRequest and for the .NET HttpClient its IL2CPP runtime provides.
Read off the binary, what it asks of the system is Winsock, random bytes
(`BCryptGenRandom`, the processor's generator) and one question to
crypt32: does this chain lead to a root this machine trusts, for this
name. The question is a fixed sequence (UnityPlayer's
X509VerifyWindows.cpp): a memory store with the server's certificates,
`CertGetCertificateChain` for "server authentication or Server Gated
Crypto", `CertVerifyCertificateChainPolicy(SSL)` with the host name -
twice more with flags that collect every problem - every element's
status, and each key re-encoded through `CryptEncodeObject`. Any problem
at all and Unity refuses. Secur32 is imported for curl's SSPI
authentication and WinHTTP for proxy settings; neither carries TLS, and
Schannel is not implemented.

So crypt32 is real where that sequence goes:

- **The root store is the user's own Windows'.** crypt32 reads
  `<Windows directory>\System32\config\SOFTWARE` - on the laptop, his
  Windows partition, read-only - with a registry hive reader
  (`hive.rs`), and takes the machine's ROOT, AuthRoot, group-policy and
  enterprise roots as anchors, its CA stores as intermediates, and its
  Disallowed stores and Microsoft's list of refused certificates as
  refusals. The properties Microsoft attaches to a root (purposes it is
  trusted for; certificates issued after a date not trusted; the root
  cut off after a date) are honoured, and only ever take trust away. No
  hive, no roots: everything is refused, and the log says why. There is
  no built-in list to fall back on, because that would be trust Muninn
  decided rather than trust his Windows decided. In the emulator the
  Windows directory is C:\ and the build writes a test hive there
  (tools/tlstest/mkpki.py); the stick never carries one.
- **The chain engine** (`chain.rs`) builds the best path it can -
  trusted roots first, then the caller's certificates and the CA store,
  every link's signature checked - and reports every problem per
  certificate, as Windows does: dates against the machine's clock,
  signatures (RSA PKCS#1 and PSS, ECDSA on P-256 and P-384: the
  kernel's arithmetic, shared by path), basic constraints and path
  length, key usage, name constraints, critical extensions, purposes
  intersected along the chain, refusals. SHA-1 and MD5 signatures are
  never verified and so never believed, and RSA keys under 2048 bits
  are weak - both stricter than Windows. Revocation is answered "offline"
  when asked for, and not set when not asked, which is Windows' rule.
- **The policy** (`policy.rs`) turns those into the error Windows would
  give, in Windows' order; the SSL policy adds the purpose and the host
  name (subject-alternative names only, one leftmost wildcard label).

It is checked three ways. tools/certcheck runs the engine and the policy
on the host against thirty-two chains made for the purpose; on the same
chains, tools/tlstest/winref.py asks Windows' own crypt32, and every
element's status and every verdict agree, except where Muninn is
stricter and the two cases that need the machine's own Disallowed
store. In the emulator HTTPSTEST runs the kernel's TLS 1.3 client
(`tls.rs`, compiled into a Windows program) over Winsock with crypt32
deciding in Unity's sequence: the calls, the thirty-two chains, real
HTTPS to test servers on the host (tools/tlstest/serve.py - a page from
the good ones, refusals from the expired, wrong-name, untrusted and
tampered ones), and example.com's real chain against the root store.
On the laptop the last one runs against the laptop's own Windows store.

Chromium builds its chains itself and asks crypt32 for the material: each
registry place of ROOT, CA, Disallowed and TrustedPeople on its own, in a
collection, and for each root what it is trusted for. That is answered
from the same hive. The user's own part of the store is not read (it is
in NTUSER.DAT), so a root or a refusal added for one user is not seen.

`CryptProtectData` is real encryption with a key in a readable file,
because there is no password to lock it with: it protects a blob that has
gone somewhere without that file, and not from another program here or
from someone who has the disk. `protect.rs` says it in full.

`GetSystemTimeAsFileTime` is the battery-backed clock the kernel read at
boot, carried forward by the cycle counter (`SYS_WALLCLOCK`). A
certificate's dates are only as right as that clock, and the clock is
read as UTC: on a Windows machine that keeps the clock in local time,
Muninn's date is off by the time zone.

### Names

Every kernel32 call that takes a file's name goes through one
conversion, `userland/kernel32/src/winpath.rs`, into the one spelling
the kernel takes: UTF-8, rooted, `\` between the parts, nothing left to
interpret. A `\\?\` path is taken as written and may run to 32 767
UTF-16 units; any other is rewritten the way Windows rewrites it (`/`,
`.`, `..`, the drive letter, trailing dots and spaces) and held to
MAX_PATH. A program's current directory is its own, given by whoever
started it and kept where Windows keeps it, in the process parameters the
PEB points at (`kernel/src/start.rs`), with the command line, the
environment and the rest of a STARTUPINFO. It is said with its drive,
`C:`, the one `GetLogicalDrives` reports: code that takes it apart (Mono's
`Path`) relies on that.
Names run to 255 units, in any script, stored by the FAT
driver as the UTF-16 a long-name record holds. The narrow calls widen
through code page 1252, which is what `GetACP` says, and are then the
wide ones. A change to the Windows drive fails `ERROR_WRITE_PROTECT`.
Libraries are searched in Windows' order (`dllpath.rs`): a path names one
file; a known DLL comes from the system directory; then the program's
own directory, the directory of a library loaded by full path,
`SetDllDirectoryW`'s, and the system directory - the volume roots. An
export that is another library's function (`OTHER.Function`) is followed,
and brings that library in only when somebody asks for it. Where
Windows' answer to a bad name was in doubt,
`userland/pathtest` was run on Windows 11 and its answers are the ones
given; `tools/pathcheck` tests the rules on the host as built.

Every place the shim names is spelled with its drive, as Windows
spells them: `GetTempPath` and `GetSystemDirectory` are `C:\`. The **Windows directory** is the
laptop's own `C:\Windows` when its Windows partition is visible (a
`\Windows` directory on the read-only volume), and `C:\` otherwise;
`%windir%`, `%SystemRoot%`, `GetSystemWindowsDirectory`,
FOLDERID_Windows and FOLDERID_Fonts (`<windir>\Fonts`) are made from that
one answer (`windows_dir` in kernel32). That is how a program finds
Windows' real fonts, read-only - Unity appends `Fonts` to it. The
**system directory** stays the root, where Muninn's own libraries are,
and FOLDERID_System with it: `GetSystemDirectory() + "\d3d11.dll"` must
load Muninn's library, never Windows' own. Nothing a program is told to
write lands under the Windows directory, and a write there fails
`ERROR_WRITE_PROTECT`. The user's profile is the root
of C: too (`USERPROFILE=C:\`; shell32's `folders.rs` says why), so
`LOCALAPPDATA`, `APPDATA` and the known folders are under `C:\AppData`,
which no Windows partition has and so lands on Muninn's own writable
volume. The machine's name is kept once, in the registry, as the DNS
host name (`Tcpip\Parameters\Hostname`, `muninn`);
`GetComputerName`, `COMPUTERNAME` and `gethostname` are made from it
(`machine.rs`).

### Handles

A handle is a number with a mark in its high byte saying what kind of
thing it names, and each kind keeps a table of handles that name
objects (`userland/kernel32/src/handles.rs` says which is where). The
point of the table is that two handles can name one object and be
closed independently: `DuplicateHandle`, a second `CreateEvent` or
`OpenEvent` of a name, `CONOUT$` opened twice. Files, pipe ends, sockets,
file mappings, the console, processes and threads are in the kernel's
tables (`SYS_HANDLE`, `kernel/src/handles.rs`), by process, with what each
handle allows and its two flags. Events, semaphores and mutexes are in
tables of the program's own memory, where setting one or finding it set
takes no system call; when a second program is given one it moves to the
kernel, and so does one with a name (`kernel/src/signals.rs`). Waitable
timers and completion ports are the shim's alone. A closed handle is
refused everywhere, waits included.

A child is given what its parent marked `HANDLE_FLAG_INHERIT`, or the
handles in an attribute list, at the same numbers. `DuplicateHandle`
reaches into any process there is a handle to that allows it; for a timer
or a port it says ERROR_NOT_SUPPORTED.
`design/PROCESSES.md` has the whole of it, and what Windows does.

`CONIN$`, `CONOUT$` and `CON` open the console, not a file, whatever
standard output points at. A module's file name is the path the loader
read it from (the kernel keeps it per module, `SYS_LIBRARY` 9), with the
drive: `C:\APITEST.EXE`, `C:\ws2_32.dll`, and `C:\KERNEL32.SHM` for the
names the shim answers to.

### What runs

An ordinary Rust program built for Windows: full C runtime, 90 imports
across nine libraries, `println!` through the entire standard library,
`Vec` through `HeapAlloc`, and `std::fs::File::open` through
`CreateFileW`, `GetFileInformationByHandle` and `NtReadFile` down to a
FAT32 volume on a USB stick.

And `busybox64.exe` — 707 KB, downloaded, built by somebody else, never
run on Windows here. All 322 of its imports resolve across five
libraries, and `ls`, `cat`, `wc`, `md5sum`, `sha256sum`, `sort`, `head`,
`date`, `seq`, `printf`, `expr` and `ash` work. The shell runs scripts,
loops, `;` sequences, redirection and pipelines: `cat HELLO.TXT |
md5sum` prints the file's real hash, and `ls | sort -r | head -3` works
three deep.

---

## Processes, pipes and shared memory (`shm.rs`, `pipe.rs`)

A program can start another, wait for it, and read its exit status. A
process and a thread are each an object (`life.rs`) that is there for as
long as somebody has a handle to it, with its number, its times and its
exit code, while the memory and the slot of what has ended are free for
the next. A process ends with its last thread or when it is ended, closes
its handles, and is then signalled, in that order: who waited for it finds
its pipes broken. Opening one by its number asks `life::may_open`, which
says yes to everything now and is where a sandbox will say no.

**Waiting** is one sleep on everything waited for (`wait.rs`): the kernel's
objects by handle and the program's own words by address. A thread is
marked as waiting for each first and looks at them after, so nothing that
changes in between is slept through.

**A job** is programs taken together (`job.rs`): counted, held to a number,
and ended at one stroke, or when the job's last handle closes. A browser
puts its children in one so that none outlives it. What they start is in it
too.

**Shared memory** is one named region's frames mapped into two address
spaces. It is the deliberate exception to every other mapping being
private, and it exists because a program asked: `busybox`'s shell has no
`fork` on Windows, so it re-runs itself and hands the child the state it
would have inherited, through a named mapping. A page table entry has
three bits the processor ignores; one of them now means *shared, not this
process's to free*, and the walk that releases a process skips those
leaves. Without it the parent read its child's answer as a page table.

**Pipes** are a bounded ring with a reader at one end and a writer at the
other. Bounded is the design: a writer that fills it waits for the
reader, so two programs that produce and consume at different speeds stay
in step without either being told to. The waiting is a yield and a retry
rather than a wait queue, which is the right amount of machinery for a
scheduler this size and the wrong amount for one with many blocked
readers.

A named pipe keeps its name as its first instance was made with it, and
a handle at either end is told it (`GetFileInformationByHandleEx`). A
program that holds a server's end of a name may make more instances of
it, which is how a browser's crash handler serves a pipe the browser
began. And what a server writes to a client whose read is waiting - or
that asked with `TransactNamedPipe`, where the read comes with the write -
is that read's even if the server disconnects straight after, as on
Windows, where it is in the reader's buffer by then.

**The descriptor table is `msvcrt.dll`'s**, and a child's runtime is told
of its parent's through the reserved field of the startup record
(lpReserved2), as Microsoft's runtimes do it. The kernel kept that table
for a while, for a shell that calls `CreateProcess` directly and names no
descriptors; what such a child needs are its standard handles, and those
it has.

## Windows on screen (`window.rs`, `userland/user32`, `userland/gdi32`)

A window is a rectangle of the screen a program owns and draws into. The
smallest thing that deserves the name, and what makes it a window rather
than a program writing to the framebuffer:

- The back buffer is the program's own pages. A program cannot reach the
  framebuffer or another program's buffer at all, so two can draw at once
  without either seeing the other's work in progress.
- Position and size belong to the kernel. A program draws from zero and
  does not know where on the screen that lands.
- Showing is a separate act from drawing, so a half-drawn frame is never
  on the glass.

Pixels are four bytes — blue, green, red, ignored — because that is what
a Windows bitmap holds. The screen's own order may differ and the
conversion is the kernel's.

`user32` is the window system: classes, `CreateWindowEx`, paint and
character messages, `DispatchMessage` calling the class's own procedure.
`gdi32` is the path a software renderer uses: `CreateDIBSection` for a
bitmap of the program's own, then `SetDIBitsToDevice`, `StretchDIBits` or
`BitBlt` to get it onto the window.

Shapes are worked out as the pixels they are and drawn in one go, and a
**path** (`gdi32/src/path.rs`) is the same calls kept instead of drawn:
figures of lines and curves, as `GetPath` gives them back, to be filled,
drawn round, made the clipping or a region. What each call puts into one
was asked of Windows. Printing and metafiles are not there, and their
calls say so (`absent.rs`).

**Text** is drawn with the machine's font files. A `LOGFONT` is matched
to a face of a file as Windows' mapper matches it - by its name, by a
name that stands for it, by pitch and family, then a default
(`gdi32/src/face.rs`) - and measured and drawn at the size asked:
`GetTextMetrics`, `GetTextFace` and the extents say what `ExtTextOut`
then draws, in grey, a whole number of pixels to a letter. The files are
read and their letters drawn by DirectWrite's code (`userland/dwrite`),
which gdi32 takes in by path, so there is one reader of fonts. The rules
gdi32 adds - which pixel size a height means, what `TEXTMETRIC` says,
when a bold is made up - were asked of Windows and are held to its GDI on
the build machine (`tools/gdicheck`). The fonts are those of the Windows
folder's `Fonts`: the laptop's own Windows fonts where its volume is
there, else the Liberation fonts the stick carries, which stand for
Arial, Times New Roman and Courier New and the names that go by them.
Where there is no font file at all the kernel's cell font is the one font,
and says so. What is not done - fitting letters to pixels by a font's own
instructions, scripts that need ordering, a second font for a character
the first lacks, ClearType - is at the head of `gdi32/src/text.rs`.

**A device context here is the address of the pixels, not an opaque
handle.** Unusual, stated rather than hidden, and it has a cost:
`SelectObject` cannot attach a bitmap to a context, so a program that
creates a memory context and selects a bitmap into it draws into the
context instead.

**Sizes, showing and the display are Windows' contract, in Windows'
order.** `SetWindowPos`, `MoveWindow` and a user's drag of a pane send
WM_WINDOWPOSCHANGING (DefWindowProc holds the size within the track
sizes WM_GETMINMAXINFO settles on), make the change, and send
WM_WINDOWPOSCHANGED, which DefWindowProc turns into WM_SIZE and WM_MOVE
when the client area changed. `ShowWindow` answers whether the window
was visible, sends WM_SHOWWINDOW and the position change only when the
state changes, and keeps WS_VISIBLE in the style, which is what
`IsWindowVisible` reads; a window's first showing brings its first
WM_SIZE. A window has no frame, so window and client rectangles are one
(`AdjustWindowRectEx` agrees). A top-level window is where it is on the
screen - its pane's picture, on the desktop - which is the kernel's to
say (`SYS_WINDOW` 8) and a program's to change (`SYS_WINDOW` 9), so the
screen's coordinates are one space for every window and the pointer.
Every monitor, metric and mode answer comes from one kernel question
(`SYS_WINDOW` 7): the panel's mode as the firmware set it, its refresh
rate as the desktop measured it from the head's vertical blank, and the
smallest pane. The virtual screen is the one monitor; the CCD calls
(`QueryDisplayConfig` and its kin) say ERROR_NOT_SUPPORTED, because a
target mode is a video signal nothing here reads. A Vulkan swapchain
whose window has since changed size is out of date, as on Windows.

**Menus are data** (`user32/src/menus.rs`): items with all of
MENUITEMINFO, found by place or by number through submenus, and the
menu's own MENUINFO, as Windows keeps them - and shown nowhere, so
`TrackPopupMenu` has nothing chosen. DDE is there to be set up and told
that nobody serves (`wanted_by_chromium.rs`, with what else a browser
names and may never call: touch and pens, of which there are none, and
hiding a window from capture, which is refused).

**Low-level keyboard and mouse hooks are real** (`user32/src/hooks.rs`):
called newest first, on the installing thread as it retrieves messages,
ahead of the window, with `CallNextHookEx` passing the event on and a
nonzero answer stopping it. They are told what the desk tells their
program - each key going down and coming up, what the pointer does over
the program's windows - and not, as on Windows, the whole machine's
input. LLKHF_INJECTED / LLMHF_INJECTED are never set, because nothing
here injects input: `SendInput` sends none and says so.

### The keyboard, the pointer and the front (`desk.rs`, `user32/src/events.rs`)

There is one keyboard, one pointer and one window in front, and they are
the machine's and no program's. Before this a program asked for "a
character that has been typed" and whoever asked first had it, and the
pointer was a place with one button that only the card's desktop wrote.

**The devices are read in one place** (`desk::pump`). A USB keyboard's
reports are states - the modifiers as bits, six keys held - and what
went down or came up is the difference from the report before, as scan
codes, by the table Microsoft publishes for a USB keyboard (`usb.rs`
`scan_of`); a PS/2 keyboard says scan codes itself (`i8042.rs`). The
mouse's reports are kept as steps - how far, the wheel, the buttons
after - so that a click made and let go between two looks is a press and
a release in that order. A held key repeats after half a second, thirty
times a second, which are Windows' defaults; a PS/2 keyboard repeats by
itself. The serial line is not the keyboard: it is the console's
terminal, whatever is in front, so a test can type at the shell while a
browser has the keys.

**What they did is told as events** (`desk::Event`, thirty-two bytes),
each to the process it concerns, which takes them with `SYS_INPUT`:

- a key, by its scan code, to the process whose window is in front - and
  with no window in front to the console, as the character the US layout
  makes of it;
- what the pointer did - moving, a button, the wheel - to the process
  whose window it is over or that captured it, and to the process in
  front as well when that is another, as the mouse's own motion: a game
  reads the mouse wherever the pointer is;
- the front gained or lost; the pointer gone from a window; and what the
  user asked of a window through the desktop, to close or to be a size.

Which keys and buttons are held this instant is kept for the machine
(`desk::Now`), whoever was told. On the bare console the desk owns the
pointer's place, draws an arrow on the glass while a window is up -
never in the picture programs draw into (`screen::pointer`) - and the
windows have an order,
the one in front drawn last (`window.rs` `ORDER`). On the card's desktop
the compositor owns the pointer and the panes' order and tells the desk
where the pointer is and which pane is on top; a press inside a window's
picture is left for its program to answer, and a press on the frame
raises the pane as before. A program asks for the front, the pointer
captured, moved, confined or hidden with the same call.

**An event becomes messages in two steps, because Windows does it in
two** (`user32/src/events.rs`). When it arrives - whichever thread looks
for input brings it in - the low-level hooks are called, a registered
hot key is taken, raw input is recorded for a program that registered
(`input.rs`: a mouse's motion as the mouse counted it, every button and
the wheel; a key's scan code with RI_KEY_E0 and RI_KEY_E1, virtual key
and message), and the rest waits in the queue of the thread whose window
it is for, still as the event. When that thread comes to it, it is made
the message it is *then*: a key for the window with the focus -
WM_KEYDOWN and WM_KEYUP, or WM_SYSKEYDOWN and WM_SYSKEYUP while Alt is
held without Ctrl, for F10, for Alt let go with nothing typed, and for
every key when no window has the focus - with the scan code, extended
bit, context code, previous state and transition in lParam; the
pointer's doing for the window that captured it, or the innermost
enabled child under it, which is sent WM_NCHITTEST, WM_SETCURSOR and -
for a press in a window that is not the active one - WM_MOUSEACTIVATE,
before the mouse message itself with the buttons and Shift and Ctrl held
in wParam and the place in the window's own coordinates in lParam. A
second press in the same window within half a second and four pixels is
a double click for a class that asked for them. The wheel goes to the
window under the pointer, which is what Windows 11 does as it comes.
`TranslateMessage` posts WM_CHAR or WM_SYSCHAR for a key that types.

**The layout is US English as Windows has it** (`keyboard.rs`,
`layout.rs`): every table - scan code to virtual key and back, the
character each key makes alone and with Shift, Ctrl and Ctrl+Shift, what
key types each character, every key's name - is what Windows 11 on the
build machine answered for the layout 00000409, written into the source
by a tool and not by hand. Its answers settled what the documentation
does not: `ToUnicode` reads Shift, Ctrl and Alt only from the three keys
that do not tell left from right; `MapVirtualKey` says 0x48 and not
0xE048 for VK_UP; Alt with a keypad digit makes no character. There are
no dead keys on this layout, so WM_DEADCHAR never comes.

**Two pictures of the keys are kept, as on Windows.** `GetKeyState` and
`GetKeyboardState` answer from the thread's own, which moves when the
thread takes an input message; `GetAsyncKeyState` asks the kernel what is
held now. A thread that gains the front is given the machine's.

**Activation and focus are a thread's** (`focus.rs`): its active window,
the one with the keyboard, the one that captured the pointer, kept in
its queue. The messages come in Windows' order - WM_NCACTIVATE and
WM_ACTIVATE to the window losing, WM_ACTIVATEAPP to every top-level
window when the program gains or loses the front, WM_NCACTIVATE and
WM_ACTIVATE (WA_CLICKACTIVE for a press) to the window gaining, and
WM_KILLFOCUS then WM_SETFOCUS as `DefWindowProc` answers WM_ACTIVATE by
taking the focus. A program that loses the front has no active window
and no focus, as on Windows. That order is Microsoft's documentation and
what its tools show; nothing may put a window up on the build machine,
so it has not been asked of Windows itself.

`userland/inputtest` is the check: a program that writes down every such
message with its parameters and the key-state answers, a piece played to
it on the desk by the kernel's checks (`the_desk`), and the two held
against each other message by message. It is an ordinary Windows
program, and running it on Windows is the capture still owed.

**The compositor is one function: redraw every visible window after any
change.** The console and the windows share one buffer, so a line of text
scrolled a window's pixels along with it — a program could not print
anything after showing a window without moving the window. Redrawing
everything on every change is the simplest thing that works and not the
cheapest; nothing here draws enough for that to matter.

## Choosing a file (`userland/picker`, `userland/comdlg32`)

There is one way of asking the person at the machine for a file, and it
belongs to the desktop, not to either kind of guest. `PICKER.EXE` is a
program of Muninn's own: a window with the folder's path, the places a
person goes, what is in the folder, a box for the name, the kinds of file
and two buttons, in the desktop's own colours. A program never draws a
file dialog and no library has one inside it. The library a program calls
for one is an **adapter**: it starts the picker, says what is wanted, and
hands back what was chosen in the shape its caller expects. `comdlg32` is
the adapter for Windows programs; one for Linux programs would say the
same lines and need nothing changed here. (The picker is itself built on
`user32` and `gdi32`, because those are the windows and the drawing
Muninn has. That is how it is made, not what it is: nothing of theirs is
in what it says.)

**What is said.** The asker starts the picker with a pipe as its standard
input and another as its standard output. Each side writes lines of
UTF-8 ending in a line feed: a word, and after one space the rest of the
line. A word a side does not know it skips, so more can be said later.
Paths are as the kernel spells them - from the root, `\` between the
parts, no drive - and each adapter turns them into its guest's spelling.

The asker's request, in any order, ended by `show`:

| line | means |
|---|---|
| `muninn-picker 1` | this conversation, and its version |
| `want open` \| `open-many` \| `save` \| `folder` | one file that is there; one or more; a name to write under; a folder |
| `title Save page as` | the words at the top; the picker has its own for each `want` |
| `accept Upload` | the words on the button that says yes |
| `folder \Downloads` | where to begin; the person's own folder if it is not there or not said |
| `name page.htm` | the name to begin with |
| `type Web pages<tab>*.htm;*.html` | a kind of file: its words, a tab, its patterns; one line each, in order |
| `type-at 2` | which kind is chosen at first, counted from 1 |
| `extension htm` | what a name typed without an ending is saved with - or the chosen kind's own ending, if its first pattern is a plain one |
| `must file` | what is chosen must be there already |
| `must folder` | the folder of what is chosen must be there |
| `ask replace` | ask before a name that is already a file is the answer (saving) |
| `ask create` | ask before a name that is no file is the answer (opening) |
| `hidden` | show what is hidden too |
| `for 3` | the desktop's number for the window this is for; the picker comes up over it |
| `show` | that is all: come up |

The picker, while it is up:

| line | means |
|---|---|
| `shown 5` | it is on the screen, as the desktop's window 5 |
| `folder \Downloads` | the folder it shows, at first and whenever it changes |
| `type 2` | the kind of file chosen, at first (if any were named) and whenever it changes |
| `marked \Downloads\a.txt` | what is lit in the list; `marked` alone for nothing |
| `chose \Downloads\a.txt` | one of what the person chose; one line each |
| `settle` | those are the choice: will they do? |
| `none` | nothing was chosen, and the picker is ending |
| `error` and words | the request made no sense, and the picker is ending |

and the asker, while it is up:

| line | means |
|---|---|
| `yes` | to `settle`: the picker ends, and the `chose` lines before it stand |
| `no` and words | to `settle`: the picker stays up and shows the words, if there are any |
| `front` | the window this is for was brought to the front: come forward over it |
| `close` | go away: the picker answers `none` and ends |

A pipe that closes is the other side gone: the picker ends when the
asker's does, and a picker that ends without a `yes` has chosen nothing.
It ends with 0 for something chosen, 1 for nothing and 2 for a request it
could not take. The choice is put to the asker before it stands because
some askers have a say (a Windows program's `OnFileOk`; a buffer the
answer does not fit), and the person should still be at the dialog when
they are told no.

**What the picker holds a choice to** is what the asker said it must be,
and what is true of this machine whatever the asker said: a name to save
under is refused, with the reason, when the file would land on the
laptop's Windows volume, which Muninn only reads (`vfs::writable`, asked
through kernel32's `muninn_writable`) - there, in front of the person,
and not later when the program's write fails. A folder where nothing can
be saved says so as soon as it is shown.

**Keys and the pointer.** Typing always goes to the name, and lights the
first thing in the list that begins with it; Tab finishes the name from
what is lit. The arrows, Page Up and Down and Ctrl+Home and End move
through the list and put a file's name in the box. Enter takes the box if
it was typed in - a name here, a path from the root, a folder to go to, a
pattern such as `*.log` to show - and what is lit if it was not: a folder
is gone into, a file is the answer. Backspace on an empty box, or Alt+Up,
goes up a folder. Escape is no. Where several may be chosen, Shift with
the arrows or a press marks a run, Ctrl with a press one more, Ctrl+A
every file. F4 or Alt+Down opens the kinds, F5 reads the folder again,
Ctrl+H shows what is hidden. For a folder, Enter goes into the one lit
and Ctrl+Enter or the button chooses it - or the folder shown, when none
is lit. "Replace it?" is answered Y or N, and Enter is not an answer to
it. The pointer does the same: a row, a row twice, the parts of the path,
the places, the headings to order by, the bar, the buttons.

**The Windows adapter** (`userland/comdlg32`). `GetOpenFileName` and
`GetSaveFileName`, wide and ANSI, take an `OPENFILENAME` for what it
says - filters and which is chosen, the default extension, the folder to
begin in, a name to begin with, `OFN_ALLOWMULTISELECT`,
`OFN_FILEMUSTEXIST`, `OFN_PATHMUSTEXIST`, `OFN_OVERWRITEPROMPT`,
`OFN_CREATEPROMPT` - and put back what Windows puts back: the path, where
its name and extension begin, the name alone, the filter chosen, for
several files the folder and each name with a zero after each and after
the last, `OFN_EXTENSIONDIFFERENT`, the current folder moved unless
`OFN_NOCHANGEDIR`, and for a buffer too small FNERR_BUFFERTOOSMALL with
the room needed in its first two bytes. A hook or a template of the
program's is not called or shown. `IFileOpenDialog` and `IFileSaveDialog`
(`CLSID_FileOpenDialog`, `CLSID_FileSaveDialog`, which `ole32` knows as
classes of `comdlg32.dll`) are the same through an object: `Show` is
where the picker comes up, and the results are shell items and lists of
them (`shell32`'s, which has an item for a path that is not yet a file).
A listener (`Advise`) hears the folder shown, what is lit, the kind
chosen and `OnFileOk`, whose refusal keeps the picker up;
`OnFolderChanging` comes after the fact and `OnOverwrite` never, because
the picker has asked the person itself by then. `IOleWindow::GetWindow`
gives a window of comdlg32's that stands for the picker and is never
seen, and closing it closes the picker. There is no `IFileDialogCustomize`:
a program's own controls are not in the picker. `ChooseFont` and
`ChooseColor` are as they were - cancelled, as far as a program can tell.

**Modal, as a Windows program expects.** While the picker is up the
calling thread goes on taking its messages, as a thread inside
`DialogBox` does, and the window the dialog is for is disabled, so that
no key or press reaches it; it is enabled and brought to the front again
after. If that window is brought to the front meanwhile - by its
program, or by a press on its frame - the adapter tells the picker
(`front`), and the picker comes forward, as on Windows it is the dialog
that comes forward when its disabled owner is pressed. And the picker
stays above that window, whichever of the two is
brought to the front: the adapter says which window the dialog is for by
the desktop's number for it (`for`), the picker tells `user32` that its
window is owned by that one (`muninn_owned_by` - the owner is another
program's, and has no handle in the picker's), and the kernel keeps an
owned window above its owner whoever's either is (`kernel/src/stack.rs`).

An asker may be a program started to ask on another's behalf. Chromium's
dialogs are asked for by a helper process, with the browser's window as
the one they are for, and a window's handle means something in its own
program only (see "Where it is thin"). So `user32` tells the kernel what
each program calls its windows, and the adapter finds the window that a
program up the line of who started it calls by the handle it was given
(`muninn_glass_of`; `window::started_by`) - the nearest first, and
nowhere else. The picker is then over the browser's window and held
above it like any other; the browser disables that window itself for as
long as the dialog is up.

`PICKT.EXE` asks every one of those ways while the kernel's check plays
the person (`kernel/src/pickcheck.rs`), and brings the asking window to
the front to see that the picker is still on top of it and comes
forward by itself. The lines it expects are the ones Windows 11 printed
for the same program, its own dialogs given a name and an OK by messages
on a desktop that is never shown (`tools/unseen.py`,
`tools/pickdrive.py`) - all but a name that is not there and a file to
be replaced, which bring up a box of Windows' own that makes a sound and
were not asked of it. What the objects answer before anything is shown
is held to Windows 11's answers too (`apitest only dialogs nowrite`).

## The graphics card and Vulkan (`userland/vulkan`, `userland/nvpush`, `userland/shader`)

Muninn's Vulkan driver is its own, for one card: an RTX 3060, whose 3D
engine is class C797. It is `WINEVULKAN.DLL`, the name DXVK asks for;
`VULKAN-1.DLL` (`userland/vulkan1`) has the same functions and says they
are the driver's. Direct3D 11 programs reach it through DXVK, unmodified.

**Three crates, one below the other.** `nvpush` is the words the card
runs: every method number and field in it is checked by a test against
NVIDIA's published class headers (`nvpush/tests/nvidia`), and where
every level, layer and sample of an image lies in memory is Mesa's nil
library's layout, worked by hand in the tests. `shader` is the compiler,
SPIR-V to the card's machine code, with NVK's compiler as its reference
for every encoding. `vulkan` is the API over the two and over the
kernel's GPU system call: a device is a channel, memory is memory both
sides see or the card's own, a submit is a pushbuffer and a fence.

**What is said is what is done.** Which formats can be what is one table
(`format.rs`), and both the answers to a program's questions and the
refusals when it asks anyway are read from it. A function DXVK names
that the driver does not do is a stub that says so in the log and stops
the program; it is never a null to jump through.

**Recording is building the card's words** (`cmd.rs`). Everything for
the 3D engine goes through a shadow of the engine's state, so only what
changed is sent; a fuzz records random sequences both ways and requires
the same state at every draw. Copies are the copy engine's; clears are
the 3D engine's.

**An image may have four samples a pixel**, when it is a 2D image of
optimal tiling in a format that is drawn into, and not a cube or a
storage image (`format::sample_counts`, which is also what the device
answers when asked). It is laid out as the image of its samples: a pixel
is a 2x2 square of them, sample `s` at `(s & 1, s >> 1)` in it, so the
memory is that of an image twice as wide and twice as tall. Two and
eight samples have layouts on the card too; nothing here makes them, so
nothing here offers them.

- A pass draws into attachments of four samples with the engine told the
  sample layout (`SET_ANTI_ALIAS`), each target's height its rows of
  samples; the render area, viewports and scissors stay pixels. Every
  draw says where the samples are in a pixel - Vulkan's standard
  locations - and how many times the pixel shader runs for a pixel.
- That is once, unless the shader reads which sample it is or where, or
  has an input interpolated at the sample - then once for each sample,
  whatever the pipeline says - or the pipeline enables sample shading,
  then as often as its minSampleShading asks (one, two or four times
  for four samples). The card works the centroid out for each run, so
  an input interpolated there is at the run's own samples. A shader is
  compiled for its pipeline, so where a sample is and which samples a
  run covers are constants in it (`shader/src/compile/sample.rs`).
- A shader reads one sample by number (`texelFetch` on a `sampler2DMS`:
  the fetch instruction's multisample bit, the sample its last source)
  and asks the sample count. The texture header names the layout.
- A resolve makes one sample of four (`cmd/resolve.rs`). Colour is drawn:
  a pixel shader of the driver's own fetches the four samples and writes
  their mean, or sample zero for an integer format. Depth and stencil
  are sample zero, which is every other element of every other row, and
  the copy engine takes them in two copies. vkCmdResolveImage does the
  first; a pass's resolve attachments do either when the pass ends.
- A copy between two images of four samples is a rectangle of samples.
  A copy between a buffer and one is not Vulkan, and is said and not
  done.

`VKMSAA.EXE` draws a triangle with a slanted edge into four samples,
with depth, and reads all of this back.

**A vertex attribute is any format NVK fetches** (`format::vertex`):
8-, 16- and 32-bit components, one to four, normalised, scaled, integer
or float, the packed 10-10-10-2 orders, and blue-first by the class's
swap bit - not the 64-bit ones. A pipeline with a format outside the
table is refused whole, and DXVK then leaves its draws out without
another word: Chrome's text was that for a day, its glyph quads carrying
their atlas coordinates as R16G16_UINT. `VKATLAS.EXE` does what that
text asks - glyphs copied into R8 and R5G6B5 atlases at odd places,
quads of shorts sampled from them and blended, R8 masks drawn and
resolved - and compares every texel and pixel with its own arithmetic.
It runs on Windows too, where NVIDIA's driver gets every line right.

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

- **No PCID.** Every address-space switch flushes the TLB.
- **Images have one sample or four, not two or eight**, and nothing
  about samples has run on the card yet but through `VKMSAA.EXE`.
- **A window whose program has exited cannot be redrawn.** Its buffer went
  with it, so anything underneath shows through. Windows do not outlive
  their programs, which is the right end of that trade and is why a check
  that reads the screen has to do it while the program is still running.
- **Files are written in place, on Muninn's own volumes only.** A handle
  reads, writes at offsets, sets its end and flushes, with Windows' share
  modes between handles (`vfs.rs`, `fat.rs` `write_at`/`set_len`). Not
  yet: times and attributes, moving a file between directories, filling
  a file mapping lazily, and handle numbers per process rather than one
  table for the machine.
- **No `msvcp140`.** The registry is the kernel's (`registry.rs`): one
  flat tree for the machine, written to the stick as `REGISTRY.DAT`.
- **The shim's own frames are not described.** A walk from outside -
  a crash handler's - crosses them by the dispatcher's notes, or by
  scanning for a return address when there is no note, which recovers
  no callee-saved registers. The kernel's walks (fault, hang and
  first-chance reports) prefer a word whose call can be read as going
  into the shim - through an import slot or a thunk - over a nearer one
  left behind by the program's earlier calls, and say which they found.
  Windows' system libraries have tables.
- **`StretchDIBits` does not stretch.** It copies the overlapping part. A
  program scaling a small buffer up to a window gets a small picture.
- **A window's handle means something in its own process only.** The
  desk is the machine's - one pointer, one front, one order of windows
  across every program - but `EnumWindows`, `FindWindow`,
  `GetForegroundWindow` and `WindowFromPoint` answer with this process's
  windows, and a message cannot be posted to another's. The one thing
  a program can do with another's handle is say which window on the
  desktop the program that started it means by it (`muninn_glass_of`),
  which is how a file dialog asked for by a browser's helper process is
  tied to the browser's window.
- **Input not done:** no horizontal wheel (no device here reports one);
  RIDEV_INPUTSINK is taken and gives no input in the background; the
  low-level hooks see their own program's input, not the machine's; a
  window dragged by the desktop is where `GetWindowRect` says and hears
  no WM_MOVE; the cursor a program sets is remembered and not drawn - the
  pointer is always the arrow; Shift with the keypad under Num Lock does
  not lift Shift for the key, and Ctrl+Pause is Pause, not Break.
- **One core runs user code.** The current process, the syscall stacks
  and the GS block are single-valued; they become per-CPU with the run
  queues.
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
