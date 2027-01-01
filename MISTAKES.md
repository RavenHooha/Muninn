# What went wrong, and what kind of wrong it was

A record of the bugs in this project, kept because the pattern is more
useful than any one of them. Not a changelog: the commit messages already
say what changed. This is about *how* each one was wrong and how long it
hid, because that is the part that repeats.

Written by Claude, about Claude's own code, at Sean's request. The
temptation in a document like this is to list the clever catches and
leave out the four hours spent looking in the wrong place. The four
hours are the content.

---

## The classes

Nearly every bug here falls into one of five kinds. They are listed in
order of how long each took to find, worst first.

### 1. A structure the program compiles against

The worst kind, and the most common once real programs started running.

A program built by somebody else's compiler does not call a function to
read a `FILE` or a `WIN32_FIND_DATA` — it was handed the structure
definition in a header and reads the fields by offset, often from code
the compiler inlined so there is no call to intercept. Getting a field in
the wrong place is not a wrong answer; it is a program dereferencing
whatever happens to be there.

- **`FILE` had `_ptr` and `_cnt` in the wrong slots.** A program's `getc`
  is a macro: it decrements the count at offset 8 and dereferences the
  pointer at offset 0 without calling anything. Those offsets held a
  flags word and a file handle, so `busybox wc` faulted on the address 3
  — the handle, used as a buffer pointer. The fault was in the program,
  at an address with no symbol, and looked like the program being
  broken.
- **`WIN32_FIND_DATAA` put the filename four bytes late.** `FILETIME` is
  two 32-bit words; written as a `u64`, Rust aligned it to eight and
  moved everything after it. Every directory entry came back as the empty
  string, because the first four bytes a program read were the tail of
  the preceding field.
- **`_environ` was the wrong shape entirely** — the Windows environment
  block (a run of strings) under the C name (an array of pointers). A
  program walking it read a byte's address as its first entry.

**The lesson that generalises:** when the other side was compiled against
a specification, the specification is the interface — not the function.
Every `#[repr(C)]` struct that a foreign program also declares needs its
offsets checked against the real header, not reasoned about. Rust's
alignment rules and C's are not the same, and the difference is silent.

### 2. A contract, not a signature

A function with the right name, the right arguments and the right return
type can still be wrong, and this kind hides the longest because
everything type-checks and most calls work.

- **`_vsnprintf(NULL, 0, ...)` returned -1.** That is Microsoft's answer
  when the result does not fit — correct, and not for this case: a null
  buffer with a count of zero is the documented way to ask how long the
  result *would* be. `busybox` asks that way before building every error
  message, so it allocated nothing and wrote the message's newline one
  byte before the message, over the space after the applet's name.

  **Every error the program printed came out as `ash:` or `ls::` with the
  message missing.** Four other bugs were sitting behind those empty
  messages. Fixing this one made all four legible in a single run. The
  cost was not the bug; it was that the bug disabled the program's
  ability to say anything about any other bug.
- **`_getcwd(NULL, 0)` and `_fullpath(NULL, ...)` did not allocate.** Both
  are asked that way by anything that will not guess a length.
- **`Sleep` span on the clock instead of yielding** — the one call whose
  entire purpose is to give up the core. A program that slept held the
  processor for exactly as long as it had asked to be off it.

**The lesson:** read what the call promises, including the special cases,
not what its name suggests. The special case is usually the one a real
program depends on.

### 3. A rule that outlived its reason

Code that was right when it was written and wrong once something else
changed. Nothing fails; the guard simply refuses something that is now
legitimate.

- **`name_from_user` rejected every path containing a separator.** Right
  when the filesystem had no directories and wrong once it did — it
  rejected the root, so no directory could be enumerated from ring 3 at
  all and the system call never reached the dispatcher. The symptom was
  `busybox ls` failing with no trace of anything happening. Hours went
  into the loader and the shim before the refusal was found three layers
  below where the search started.
- **`_dup2` refused the standard descriptors**, which is the only thing
  anybody calls it for. The refusal dated from when those descriptors
  were not in the same table as the rest.
- **`vfs::open` refused a directory**, and looked names up by listing the
  root rather than walking — so nothing outside the root could be opened.
  A shell opens `.` at startup; being refused killed it before it ran
  anything.

**The lesson:** a guard should say what it is guarding against, not what
it happens to exclude. `name_from_user`'s comment explained the `..`
traversal it was worried about; had it checked for `..` instead of for
separators, it would never have broken.

### 4. Ownership across a boundary

Bugs where two parties each believed the other was responsible, or where
one party's bookkeeping was invisible to the other.

- **Releasing a process freed its shared frames.** Nothing in its page
  tables said they were not its own, so the parent read its child's
  answer as a page table. Fixed with one of the three bits a page table
  entry leaves to the operating system.
- **The descriptor table lived in `msvcrt.dll`**, and every process maps
  its own copy of that. A child handed a pipe end by descriptor number
  looked it up in a table that had never heard of it.
- **A pipe end was counted per descriptor rather than per process.**
  `dup2` gives an end a second number, so the reader held it twice and
  never let go; closing by handle as well as by descriptor dropped the
  hold twice and freed the pipe with its bytes still unread.

**The lesson:** the thing that outlives both parties should hold the
count. All three were fixed by moving the bookkeeping to the kernel,
which is the only party that sees every process.

### 5. The measurement moved the thing being measured

The most embarrassing kind, because the time is spent chasing a result
the investigation produced.

- **The window check's own diagnostics scrolled the window off the
  screen.** The console and the windows share one buffer. Every line of
  output moved the picture up, so the comparison failed — and the
  displacement changed every time another line of diagnostics was added
  to find out why. The displacement *was* the diagnostics. It took three
  rounds to notice, and two wrong theories first: a frame-ordering
  problem, and an off-by-thirteen-pages mapping error, both reasoned out
  carefully from numbers that were artefacts.
- **The lease check was flaky, not broken.** An afternoon went into
  blaming a layout change before `git stash` proved the baseline varied
  75/181/315 across runs of a single build.

**The lesson:** before explaining a number, check whether the act of
reading it could have produced it. And when a measurement varies, find
out whether it varies for an unchanged build before explaining the
change.

---

## What actually worked

- **An event trace.** A lock-free ring in the kernel, dumped on demand,
  found two bugs that four rounds of print statements had not — because
  the prints changed the timing and the trace did not.
- **Checking against an outside answer.** The strongest checks here
  compare against something computed elsewhere: a downloaded binary's
  md5 of a file against this machine's md5 of the same bytes, a window's
  pixels against the arithmetic that drew them. An exit code only says
  the program believed it worked.
- **Reasoning to form the hypothesis, measuring to kill it.** The cost is
  asymmetric: a wrong hypothesis costs a test, and a wrong conclusion
  costs however long it takes to notice. Several of the bugs above were
  found by a cheap decisive test after a careful wrong argument — and
  the careful wrong argument was still worth having, because it said
  which test to run.
- **Writing the limitation down at the point of the code.** Every honest
  refusal in the shim says which of three kinds it is: a real
  implementation, an honest answer, or a stub that is only correct while
  nothing exercises it. The third kind is the one that bites, and
  labelling it is cheaper than remembering it.

## What did not

- **Reasoning further when a measurement was available.** More than once
  the next cheap test was obvious in hindsight and three more rounds of
  inference happened first. "Reason your way through, guessing is a last
  resort" is right, and so is its converse: once the reasoning has
  produced two hypotheses that both fit, stop reasoning and measure.
- **Trusting a count that nothing verified.** `busybox`'s resolved-import
  figure was tracked by hand through five revisions; when a tool was
  finally written to compute it the real number was eighty higher than
  the last hand count. Nothing was wrong with the code — the bookkeeping
  was wrong, and it had been quoted in four commit messages.
- **Five copies of one list.** What a boot carries was written out in
  five places. Four programs reached the emulator and not the USB stick,
  which on the machine that matters would have read as a loader fault.
  Each copy was added for a good local reason.

## The console wrote to a layer nothing read

`screen::_print` wrote the text into the console layer and then called
`flush`, which sends the *picture* - and `flush` takes the dirty range
with it, so the `compose` on the next line, the one that copies the
console layer into the picture, found nothing to do. From the moment the
shadow turned on, every line of kernel output went into a buffer that
nothing ever read. The display held what the framebuffer held when the
heap came up and never changed again.

Fifty-six checks passed. They always would have. Every pixel check in
this kernel reads the picture back out of RAM, because reading video
memory is a hundred times slower than reading RAM - and the step that was
broken was the one *before* the picture. Comparing the framebuffer to the
shadow would not have caught it either: the stale layer was being sent
faithfully, over and over. And QEMU runs headless here, so there was no
screen to look at even in principle.

What made it possible was a function named for an action instead of a
layer. `draw` was used both for console drawing, which goes into the
console layer and must be composed forward, and for window drawing, which
goes straight into the picture and must not be - and it ended with a flush
either way. Two callers with opposite requirements, one function, no name
to tell them apart.

Now `console` and `overlay` say which layer they are for, and the whole
ordering - write, compose, windows over the top, send - lives inside
`console` instead of being three steps spread across callers that each
had to get it right. And one check reads the framebuffer itself: with no
window up, what the display shows must equal the console layer, byte for
byte. Checked by putting the bug back; it fails with 4,792 bytes wrong.

The lesson that generalises: a check that reads back through the same
buffer the code under test writes is not testing the path, it is testing
the buffer. Somewhere the measurement has to come from the far end.

## A field left at zero because nothing had needed it

`DISPATCHER_CONTEXT` has a `FunctionEntry` field. Nothing read it, so
both places that build one filled it with zero - honestly, as a
placeholder, and with no comment saying it was one.

The compressed C++ tables write continuation addresses relative to the
start of the function, and `FunctionEntry` is the only thing that says
where the function starts. So the first FH4 catch worked, returned an
index, resolved it against a function starting at zero, and transferred
control to the image base plus 0x22 - which is inside the PE headers.

What it looked like was a decoding error, and that is the trap: the
tables had just been decoded by hand and there was every reason to
suspect them. What settled it in one step was that 0x22 was *exactly*
the value the probe's listing gave for that continuation address. A
decode that is wrong gives a wrong number; this gave the right number
in the wrong place, which points at the base, not the offset.

The fix was to fill the field - the kernel now reports which `.pdata`
entry a frame belongs to - rather than to compute the function start
some other way in the one caller that needed it. A zero placeholder in a
structure someone else's code reads is a bug with a delay on it.

## Four tests that never walked a stack

The C++ throw tests passed in both table formats, and all four threw and
caught inside one function. The throw, the destructor and the catch
shared a frame, so nothing walked a stack - a reader of these tables
could have been wrong about every frame except the first and all four
would still have come up green.

It was not wrong, as it turned out: a fifth case that throws three frames
deep, with a destructor in each frame between, passed first time in both
formats with the destructors running innermost first. So this is not a
bug that was found. It is a test that was weaker than its name for an
evening, in exactly the area the name claimed.

Worth keeping for the shape of it: "a C++ throw lands in a catch" sounds
like it covers throwing. What it covered was throwing *within a frame*.
The question to ask of a passing check is not whether it passes but what
it would still do if the thing underneath it were broken.

## One image base where there were two

`catchable_for` compares the mangled type name a `catch` asks for
against the names in the thrown object's list. Both are image-relative
offsets, and it resolved both against the image the exception was thrown
from.

Those are the same image whenever a program throws and catches its own
exceptions, which is every test here, so it passed. They are different
the moment a library throws something a program catches - and that is
not an exotic case, it is what `std::out_of_range` is: thrown by the C++
runtime, caught by the program. The program's offset would have been
read against the runtime's image and the comparison would have been
against whatever happened to sit there.

The handler even carried a comment saying a library may throw something
a program catches, next to code that could not do it. A comment is not a
test, and this one described an intention rather than the behaviour.

Found while working out what `_Xout_of_range` would need, which is the
useful part: the bug was in the path that the next piece of work was
about to be the first user of. Scoping something is a decent way to find
what is wrong with what it stands on.

## A check that vanished instead of reporting

Comparing the hardware log against the emulator's, the totals were two
apart and three checks explained only part of it. `read a file`
registered nothing at all on hardware - not a pass, not a failure, not
an n/a. It sat inside the internal disk's mount path, and the laptop's
internal disk is Windows's, so the function returned before reaching it.

The missing check was invisible by construction: `filesystem` said n/a
and named a reason, so the eye stopped there, and nothing anywhere said
the words "read a file". It took diffing the two lists of check names to
see it, which is not something anybody does by habit.

Both skips say so now. And the thing they were standing in for got a
check of its own that runs everywhere: the kernel does have a working
filesystem on hardware - it loads programs and writes BOOT.LOG to the
stick - and the only evidence for that was indirect. Now a file goes
onto whatever volume the kernel booted from, comes back byte for byte,
and is removed.

The general shape: a check nested inside a conditional is a check that
can disappear, and a total that quietly differs between two machines is
the only symptom.

## Two counters that only went up

`std::call_once` from two threads failed, after two threads under a
mutex and one waiting on a condition variable had worked. Five threads
over the life of the program, never more than two at once - and the
fifth was refused with every stack sitting idle.

Two tables, the same mistake in both. The shim's table of thread
starting points was claimed with `fetch_add` and never given back, and
the kernel's thread stacks the same. Neither was a limit on threads at
once; both were limits on threads *ever*. Four of each, so a program got
four threads in its entire life however carefully it joined them.

The fix is not a bigger number, which is what it looked like. A slot in
the shim's table stops being needed the moment the new thread reads
where to begin - microseconds - and a stack stops being needed when the
thread leaves ring 3, which is where the kernel regains control anyway.
Both are bitmaps now, claimed and released. The numbers went up as well,
but that was the smaller half: with reuse, sixteen stacks is sixteen
threads at once rather than sixteen for all time.

The symptom pointed at the wrong place twice over: first at
`std::call_once`, which was innocent, then at the shim, which was only
the first of the two. Worth remembering that a resource exhausted at a
suspiciously round number is usually not exhausted at all.

## A doorbell nobody answered

The Realtek driver configured the card correctly, the link came up at
100 Mbit full duplex, and receive worked - real frames off a real
network, handed back by the ring. Transmit queued descriptors that the
card never touched: it owned all sixteen and gave none back, so the ring
filled and the next send was refused.

Two things differ about this chip's transmit doorbell. The register
moved from 0x38 to 0x90, which I had, and the write is sixteen bits of
bit zero rather than a byte of 0x40, which I did not. A byte of 0x40
lands at the right address and means nothing, so every descriptor was
built correctly, handed over correctly, and never looked at.

Worth keeping for how it was found rather than what it was. The driver
was written to report, in one boot, which of three things had gone
wrong: the card never took the frame, took it and the wire did not, or
received frames and never handed them over. One boot printed who owned
each descriptor in both rings, and the answer was none of those three -
it was a fourth, "the card never looked" - but the ownership map said so
in one line. Guessing from "DHCP got nothing" would have taken a week of
reboots.

The general point: when a thing can only be asked by rebooting, spend
the first boot asking what state it is in rather than whether the fix
worked.

## A kernel panic from a padded ARP

The transmit doorbell fix worked: the laptop got an address by DHCP,
which is the first time this project has been on a real network. Then
something on that network asked it who it was, and the machine stopped.

`reply.copy_from_slice(body)`, into a twenty-eight byte array. Ethernet
will not carry a frame under sixty bytes, so a real network pads an ARP
request out to it and the body arrives as forty-six. `copy_from_slice`
wants both sides the same length and panics otherwise - so the correct
reply to a perfectly ordinary question was the whole machine halting.

The path had never run. Nothing in the emulator ever asks this machine
who it is, so the ARP responder went from written to running on a real
network in a kernel, and the first thing it met was a frame one byte
longer than it expected. Which is the same shape as the frozen console,
the vanished check, and the four throw tests that never walked a stack:
not a hard bug, an unexercised path.

What came out of it is worth more than the fix. Everything in a network
stack reads bytes somebody else wrote, and in a kernel a length taken on
trust is not a wrong answer - it is the machine stopping. So there is now
a check that feeds the parsers frames nothing friendly would send: short
ones, padded ones, ones claiming to be longer than they are, ones whose
header says it begins after the end. There is no assertion in it beyond
arriving at the other side, because a parser that reads past its buffer
takes the kernel with it - the check passing at all is the result.

## A check that corrupted the disk it was testing

The registry work was finished and the suite came back with one failure:
a Linux binary that printed all its output and then took a general
protection fault, executing bytes that read as ASCII. Nothing in the
registry had run yet when it faulted, and the program never called any
of the new system calls. Disabling the registry at boot changed nothing.
Disabling the new randomness changed nothing. Turning off frame
recycling changed nothing. The only difference between a working boot
and a broken one was that the kernel was one page bigger.

The bytes were `6e 69 6e 6e 20 77 72 6f` - "ninn wro" - which is a
*kernel* string: "muninn wrote this", the sentence the NVMe read/write
check writes to block 1000 to prove a write lands.

Block 1000 is inside the volume. The filesystem starts at block zero and
covers the whole disk, so that check had always been writing seventeen
bytes into whatever file owned that block. For a long time it owned
nothing. Then two files were added to the image, every file after them
moved by a few clusters, and block 1000 landed inside a 451 KB binary -
which loaded, ran, printed its three lines, and jumped into the middle of
the sentence. The byte it tried to execute was an I/O instruction, which
in ring 3 is a protection fault, which is how a check that corrupts the
disk it is testing finally said so.

The comment above that code already read: "On the laptop it was the
middle of a 512 GB SSD holding an operating system... Nothing was
damaged. Nothing about the code made that true." That was exactly right
and about the wrong disk. The dangerous one was always this one, and the
comment had been written while looking straight at it.

It reads the block first and puts it back now, and checks the restore by
reading it again - a restore that silently failed would leave precisely
the damage this is meant to avoid.

Two things worth keeping. First: four hypotheses were eliminated by
experiment before the evidence was read properly, and the evidence - a
string from the kernel inside a program's text - had been sitting in the
first fault report the whole time. Reading the bytes would have been
faster than any of the four. Second: "it only breaks when the kernel
grows" is never about size. It means something was always wrong and the
layout was hiding it.

## A test where both halves were the same certificate

Certificate verification went in and the root store came back clean:
twenty roots parsed, were authorities, were in date, verified their own
signatures, and refused a forgery made by flipping a byte. Then every
real connection failed with "a signature in the chain did not verify" -
Google, Cloudflare, GitHub, all of them.

The function was four lines long:

```rust
pub fn signed_by(&self, issuer: &Certificate) -> bool {
    ...
    self.verify(self.scheme, &[self.tbs], self.signature, salt)
}
```

It verified the certificate's signature against the certificate's own
public key. The `issuer` argument was accepted and never used for
anything but reading a salt length. Every chain in the world fails that
way, and the test passed anyway - because a root certificate is signed by
its own key, so for a root, `self` and `issuer` are the same object.
A test built entirely out of self-signed certificates cannot distinguish
a function that uses the issuer from one that uses the subject.

The fix was one word. The fix to the test was the real work: four real
intermediate certificates are now embedded with the roots that signed
them, and each must verify against its own issuer *and fail against every
other root in the store*. The second half is the half that matters. A
verifier that ignores which key it was handed passes the first half, and
the twenty roots were nothing but first half.

The general shape, which is worth more than the bug: when a function
takes two things and could confuse them, a test where those two things
are equal proves nothing about which one it used. Self-signed
certificates, a cache with one entry, a copy where source and
destination are the same buffer, a comparison against itself - all the
same hole. The test has to use two *different* things, and it has to
check the negative case, because "verifies when it should" and "refuses
when it should" are different claims and only the second one catches
a function that says yes to everything.

## Asking one number and waiting on another

The first translation-cache shootdown reported that none of the other
three cores had answered. Three rounds, three timeouts, and a message
each time saying a mapping had been taken away that another core might
still have cached.

The cores were fine. Nobody had asked them anything.

The sender worked out how many replies to wait for from `ONLINE`, which
counts cores that have started - three others. The loop that actually
sent the interrupts walked `CORES`, a different number, set by the
work-distribution test much later in boot and still one at that point.
So the loop considered only cpu 0, which is the sender, skipped it, and
sent nothing. Then the sender waited for three replies to a question it
had not asked.

Before that there was a second version of the same shape: the sender
asked `CORES` in `tlb.rs`, which counted cores that had switched
*tagging* on - and tagging was off, so that count was zero, so the early
return fired, so nothing was sent and the check passed. A test that
passes because it did nothing is worse than one that fails.

The fix was to have the function that sends return how many it sent to,
and wait on that. The two counts cannot disagree if there is only one.

The shape worth keeping: any time code asks for N things and then waits
for N replies, the two Ns must come from the same place. Two separate
sources for the same count will drift, and the failure does not look
like a counting bug - it looks like the far end being broken.

## The device had been told not to, by code already read

Message-signalled interrupts went in, and the controller raised none.
Three boots went into the plumbing. The capability was found at 0x40.
The table decoded to BAR 0 offset 0x2000, which is where the emulator
really does put it - proved by reading the table before writing anything
and seeing a reset state of all zeros with the vector-control word set
to one, masked, which is what a real table looks like and what the
device's registers do not. The entry read back exactly what was written.
The enable bit was set. The pin interrupt was disabled. Bus mastering
was on. The local APIC had nothing requested and nothing in service, so
the message was not merely late - it was never sent.

Then a fourth look, at the driver rather than at the new code:

```rust
self.submit(true, Command {
    opcode: 0x05, prp1: cq_phys,
    cdw10: (slots << 16) | 1, cdw11: 1, ..Default::default()
})?;
```

Bit 0 of cdw11 says the completion queue is physically contiguous. Bit 1
says it raises an interrupt, and it is not set. The queue had been
created, long before any of this, with interrupts switched off - because
the driver polls, and had no reason to ask for anything else. The
controller was doing exactly as it had been told.

A completion queue is told at birth whether it interrupts and on which
vector. There is no way to change its mind short of deleting it, so the
fix was ordering: find the table and aim an entry *before* creating the
queue, then create the queue pointing at that entry. It raised two on
the first read.

Two things worth keeping. The reset-state dump was the right move and
should have come first: reading back what you wrote proves nothing,
because device registers and ordinary memory read back the same way -
what proves the address is reading something you did *not* write and
recognising it. And the untested new code is the obvious suspect and is
not always the culprit; the thing it talks to had a switch in it,
already in the repository, already read, in a line whose comment
explained the other bit in the same word.

## A boot that tested the wrong kernel and said so about nothing

A hardware boot came back with seventy-one checks passing and no sign of
anything wrong. It had also tested none of the day's work.

Building the bootable image and putting it on the USB stick are two
separate commands. `cargo run -p xtask` had been run perhaps a dozen
times over a long session; `tools/stick.py` had not been run once. So
the stick still held the kernel from the night before, and the boot
exercised the previous day's code - correctly, and completely
pointlessly.

Nothing announced it. The log read as a clean pass. The only evidence
was lines that should have been in it and were not: no clock, no root
store, no `tagged tlb`. That had to be noticed by eye, by someone who
already knew what the log was supposed to contain.

That is the most expensive shape of mistake in this project, because
each hardware boot costs a reboot and a walk back to the desk, and this
one spent that for nothing.

The fix is that the kernel now prints the commit it was built from.
`tools/collect.py` reads it back and compares the booted kernel against
the one on the stick and the one in the build directory, so a stale boot
says so in words.

Then the fix was wrong on its first outing, in exactly the way it exists
to catch. The build script found the commit itself and asked cargo to
re-run when `.git/HEAD` changed - which sounds right and is not.
Committing on a branch does not touch HEAD; HEAD holds `ref:
refs/heads/main` and it is the ref underneath that moves. So the kernel
written to the stick claimed to be the commit before the one it was
built from, and that was only caught by checking the string in the
binary rather than trusting the mechanism that had just been built.
Now the build runner works the stamp out and hands it over as an
environment variable, which cargo compares by value.

Two things worth keeping. A verification step is code, and new code is
wrong until it has been checked - including, especially, code whose job
is to tell you when something is wrong. And the comparison has to be
against the right thing: the obvious version compared the boot against
the commit the tree is on, which would call a good boot stale the moment
anything was committed after it, because the stamp is inside the binary
and so every commit changes the kernel.

## A filter that was written, shipped, and never typed

`roots` lists the certificate authorities in the store, and takes a word
to narrow the list. The narrowing read `words.get(1)`.

The shell hands a command `&parts[1..]`, so the command's own name is
already gone by the time it arrives and the first argument is element
nought. Reading element one meant the filter only ever saw a *second*
argument, so `roots digicert` ignored the word and listed all
twenty-three. It went in, got committed, and was never once typed.

The same line was then written again in a new command, where it was
caught immediately - because that one got exercised: the test was `log
tlbcost`, and it paged the whole transcript instead of the matching
lines. One minute of looking found both.

Nothing clever here. Code that has never been run is not finished, and
"it is only a filter" is exactly the reasoning that leaves it untested -
the small conveniences are where this happens, because nothing fails
loudly when they are wrong. They just quietly do the unfiltered thing,
which looks like working.

## A deadlock out of three correct things

Giving the disk an interrupt to wait on hung the machine, on the first
read a user program made. No panic, no output, nothing.

Three boots went into guessing. Then the emulator's monitor was asked
where the processor actually was, which took two minutes and produced
the whole answer:

```
RIP=000001000008cf72 RFL=00000002 CPL=0
```

`vfs::stat` plus fifty bytes, which is where it takes the mount table's
lock. And RFLAGS reading 0x2 - the interrupt flag clear.

Three things, none of them wrong on its own:

The syscall entry stub clears the interrupt flag through SFMASK, because
it runs several instructions on the user's stack pointer before it has
one of its own, and an interrupt in that window would push the kernel's
state onto a stack ring 3 chose. Nothing turns them back on, so a
syscall runs with interrupts off from end to end.

A thread waiting for the disk now gives up the core instead of polling,
which is the entire point of giving the controller a vector - and it
does so holding whatever lock the read was taken under.

A second thread wants that lock and spins for it. Inside a syscall, with
interrupts off, the timer cannot preempt it. So the thread holding the
lock is never scheduled back to release it, and the machine stops.

The fix is that spinning needs the timer and yielding does not. A
voluntary switch works with interrupts off, which is precisely the
situation it has to work in. The locks that can be held across a sleep
are now taken by trying and yielding rather than by spinning.

Three things worth keeping.

A lock held across a sleep is a different kind of lock, and nothing in
the type system says so. The waits that already worked - pipes - sleep
at the syscall level holding nothing, which is why they never found
this.

The diagnostic written to catch it was itself wrong, and in a way that
made it silent rather than noisy:

```rust
if !SAID.swap(true, Relaxed) && cycles() > started + ms(500)
```

`&&` evaluates left to right and `swap` is a side effect, so the first
pass through spent the say-once token while no time had passed, and the
report could never fire again. It cost a boot, and the lesson is the
same as the `roots` filter two entries up: the code that checks is code,
and it is wrong until it has been run.

And: ask the machine before reasoning about it. `info registers` on a
stuck emulator is two minutes and gives an address and a flags word.
Three boots of hypotheses gave nothing. The instruction pointer was
available the entire time.

## Asking GS which core this is

Giving each core its own thread list needs one thing first: a core has to
be able to say which core it is. The obvious answer is the per-CPU block,
which is what GS points at, so `which_core` read `percpu::this().index`.

It page faulted on a read of address 0x18. `index` sits at offset 0x18 of
`CpuLocal`, and the register holding the base was zero.

What is certain: the read went through GS, the base was zero, and it
faulted at exactly the offset where `index` lives.

What is not: which path got there with a zero base. The first
explanation written here was that interrupt handlers do not swap GS -
and the timer handler does, checking the saved code segment and swapping
both ways around its body. So that explanation was wrong, and it is
left here corrected rather than quietly deleted, because a confident
wrong reason on the record is worse than an open question. The remaining
candidates are the paths that write GS directly around entering ring 3,
and a thread whose block is zero leaving a stale value behind it.

The point stands either way: the answer depended on what some other code
had last put in a segment register, which is not a thing this read can
check.

`percpu.rs` says so, in a comment above the static that exists for this
very reason: "Reading it out of GS works for exactly as long as GS holds
it, which stops being true the moment ring 3 has a thread block of its
own." The warning was already written, by this project, about this
exact register, and it did not stop the same mistake being made again
four hundred lines away.

The fix is the instruction built for the question. IA32_TSC_AUX is
per-core, nothing else uses it, and `rdtscp` returns it in one
instruction with no segment base involved. Each core writes its index
there when it starts.

Worth keeping: a comment warning about a hazard protects the code it sits
next to and nothing else. The thing that would have caught this is the
question "what does this read depend on, and is that true everywhere it
runs" - which is cheap to ask and was not asked.

## Two warnings I wrote and then walked past

Both in the same session, both about code I had just written.

The first: `percpu.rs` carries a comment above the static that exists for
this very reason - "Reading it out of GS works for exactly as long as GS
holds it, which stops being true the moment ring 3 has a thread block of
its own." Four hundred lines away, `which_core` read the core number out
of GS. It page faulted.

The second: `spawn_with_on` carries a comment saying "A thread's slot
number is only meaningful alongside the core that holds it: slot three on
core one and slot three on core two are different threads." An hour
later, children were placed on another core and the parent joined them by
slot. The parent joined the wrong thread, found it already finished, and
returned while its child was still printing. The two outputs interleaved
in the log, which is the only reason it was caught rather than shipped -
the exit code came back as nothing, and nothing is easy to read as a
different kind of failure.

What is common to them is not carelessness about the warning. It is that
both warnings were about an *invariant*, and an invariant written as
prose next to one function does not travel to the next place that breaks
it. The GS comment protected `this()`. The slot comment protected
`spawn_with_on`. Neither could protect a caller.

The thing that would have caught both, and is cheap: when a function
returns a name for something - a core, a slot, a handle - ask what that
name is scoped to, and whether the caller is inside that scope. GS is
scoped to "the kernel entered this way". A slot is scoped to one core.
Both failures are a name used outside the scope it is valid in.

A type can carry a scope where a comment cannot. A slot that was a
`(core, slot)` pair could not have been joined on the wrong core, and the
compiler would have said so.

That is what was built. A thread is now named by a `Handle` holding both,
and the conversion of thirty-odd call sites was almost entirely the
compiler pointing at each place a bare number was being used as a name.
It prints as "3 on core 2" rather than "3", deliberately: printing the
slot alone is how a reader comes to believe a slot is a name.

## Three notes I wrote and then walked past, in one day

The third was the worst, because it was addressed to me by name.

`process.rs` held one pointer for the whole machine saying which process
was running, under this comment:

> One core runs user code today, so one of these is enough. It becomes
> per-CPU at the same time as the run queues do, and the comment is here
> so that whoever does that finds this.

That same day the run queues became per-CPU. Whoever did that did not
find this.

What it cost: core zero running a program, core two running its child,
and core two storing null there when the child finished. Core zero's
program then asked which process it was, was told none, concluded it had
nowhere to return to, and halted the core. The machine stopped with a
screen full of successful output and no error.

On four cores the timing hid it and the emulator passed ninety of
ninety. On sixteen it did not. That is the first bug in this project
that only real hardware could find, and the argument for booting the
laptop more rather than less.

The three in one day were: reading the core number out of GS, which
`percpu.rs` warned about; naming a thread by a slot across cores, which
`spawn_with_on` warned about; and this. In each case the warning was
accurate, specific, and already written.

So the lesson is not "read the comments". It is that a comment is
attached to a *place*, and all three failures were somewhere else - a
caller, a different module, a different day. Prose cannot travel to the
code that will break it.

What did work, once: before finishing this one, grepping the whole
kernel for the phrases those comments share - "one core", "per-CPU",
"becomes an array" - turned up `LAST_CR3`, the same mistake in a third
module, before it had a chance to be a bug. That is the move. When a
single-core assumption is being lifted, the first step is finding every
other place that made it, because they were all written by someone who
knew it was temporary and trusted a note to carry that forward.

## A parser that reported success on five per cent of the table

The namespace walker was written, compiled, and reported this about the
laptop's main firmware table:

    names        107
                 0 devices, 6 methods, 19 fields, 75 values

The table is 49,801 bytes and holds 1,733 names, 146 devices and 435
methods. The walker had read 2,428 bytes of it and stopped. Nothing in
that report says so. Every number in it is true; there are indeed 107
names and 6 methods, and had the table been small that is exactly what a
healthy run would look like.

The cause was one decision made while writing it. A term list can hold
declarations and statements, and the first version handled declarations
and gave up at the first statement, on the reasoning that skipping one
correctly needs the whole opcode table and guessing a length is worse
than stopping. That reasoning is right. What it missed is that the very
first byte of that table is `0xA0` - an `If` - and the second term is
another, and after those the walker had one hundred and seven names and
a clean exit.

Two things to take from it.

The first is about instrumenting. I had written, in the file's own doc
comment, that "a parser that loses its place does not fail - it carries
on reading whatever comes next, and the result is a namespace full of
plausible nonsense," and that "the counts are the check". Then I printed
counts that cannot distinguish a table fully read from a table abandoned
at byte 2,428. The counter that found this in one run was four lines:
record where a term list stops and how many bytes were left. The report
now leads with `unread nothing - every term list ran to its end`,
because that is the only line in it that can fail.

A count of what was found cannot tell you what was missed. Measure the
gap, not the haul.

The second is about where the real fix was. Skipping a statement
correctly does need the whole opcode table - that part was true - and
the executor needs that table anyway. So the "expensive" fix was work
already on the list, and doing it turned the honest refusal into a full
read of all twenty-one tables with no unhandled opcodes at all. When a
shortcut is taken because the proper thing looks expensive, it is worth
checking whether the proper thing is already owed.

Also built, afterwards: `tools/amlcheck`, which compiles
`kernel/src/aml.rs` for this computer and runs it on tables dumped off
the laptop. Every iteration above would have cost a reboot. It cost a
second instead, and the harness builds the kernel's own file rather
than a copy, so it cannot drift away from what actually ships.

## A buffer that was forty bytes and was stored as none

Firmware writes this, and it is ordinary:

    Name (GPSP, Buffer (0x28) {})

Forty bytes, with nothing in them yet. Later, from inside a method, it
carves names into bytes 4, 8 and 12 of that buffer and fills them in.

The loader read the declared size, assigned it to `_size`, and kept only
the initializer - which is empty. So `GPSP` became a buffer of length
zero, and every later write into it landed on a byte that was not there.
The write code refuses to grow a buffer, correctly, so each of those
writes did nothing at all and said nothing about it.

Nothing failed. The namespace loaded, the counts were right, the method
ran to its end and returned. The only visible trace was one line of
output:

    \_SB_.PCI0.GPP0.PEGP.GPSP   value = buffer[0]

which I happened to read while looking for something else, and which
only looks wrong if you also know that something carves fields into
byte 12 of it.

The lesson is about the shape of the bug rather than the bug. A value
with a declared size and a shorter initializer is a place where two
numbers mean different things, and taking the wrong one produces
something that is the right *type* and the wrong *size* - which no type
checks, no count counts, and nothing refuses. Wherever a format has a
declared length and separate contents, the two have to be reconciled
explicitly at the point of reading, not assumed to be the same.

## Fifteen methods that looked broken and were not

The executor was run against every method in the firmware that takes no
arguments, with a fake machine behind it. Four hundred and fifty-one of
seven hundred and twenty ran. After implementing what the failures
named, it reached seven hundred and six - and seventeen were left
saying "a loop did not end", among them `GC6I` and `GC6O`, which are
exactly the methods that power the graphics card down and back up.

The obvious reading was a bug in the interpreter: a loop whose condition
never changes usually means a variable that is not being written back.
Two things found out otherwise.

The first was running the sweep twice, once answering every hardware
read with zeroes and once with ones. A method waiting on a status bit
finishes under one answer and not the other; a method the executor
cannot run is stuck under both. That split seventeen into two and
thirteen - useful, and not yet an answer, because thirteen were still
stuck either way.

The second was a trace, and the trace settled it. One loop was given
`0x13BB` turns - five thousand and fifty-one - before giving up on a
status bit, and the harness was cutting every loop off at two thousand.
That is not a bug in the interpreter; it is a bug in the instrument, and
it had been reporting bounded loops as broken ones. Another waited on
`\_SB.PCI0.GPP0.PEGP.NVID` becoming `0x10DE` - the card's own vendor id
reappearing on the bus after it wakes - with no counter at all. Nothing
uniform satisfies that, which is why neither answer worked.

Proving it took one line: answer every read with `0x10DE` and run `GC6O`
again. It walked straight past that loop and stopped at a later one.

Two things worth keeping. A harness that imposes a limit is making a
claim about the thing it measures, and that claim needs checking against
the thing - the firmware's own timeouts were there to be read. And when
something looks broken in a way that would be expensive if true, the
cheapest next move is usually an experiment that would distinguish the
two explanations, not more reasoning about which is likelier.

The trace also could not say which of twenty-one tables an offset was
in, which cost a wrong guess at a file before I noticed. It names the
table now.

## A check that asserted something the specification does not say

The interpreter's four boot checks included one meant to be the
strongest of them: find the device whose `_HID` is `PNP0103`, run its
`_STA`, and compare the answer against whether the firmware left an
`HPET` table. A table, an interpreter and a hardware register, all
saying the same thing.

On the laptop it failed. The tables have no `HPET` anywhere in the
list; the bytecode answers `0x0F` - present, enabled, working.

My first instinct was that the interpreter had read something wrong,
and that instinct was the mistake inside the mistake. The interpreter
was right. The check was wrong, and it was wrong in the way that is
hardest to see: not a bug in its code, but a false premise in its
comment. "The firmware leaves a fixed-format HPET table if, and only
if, the machine has a high precision timer" is not a rule. Nothing in
ACPI requires it. Windows picks its platform timer from that table, so
a vendor who wants Windows on the TSC leaves the table out - and keeps
the device in the bytecode anyway, so the address stays reserved and
anything that goes looking can still find it. Both things are true at
once: no table, and a timer.

A check is an assertion, and an assertion can be false. This one had
been passing in the emulator, which publishes the table, so it had
never been tested against a machine where its premise could fail. It
passed for two days for the same reason a stopped clock is right twice.

What replaced it asks the hardware. `_CRS` returns `0xFED00000`; map
that address, read the capability register, and either a timer answers
or it does not. That is a cross-check with no premise about what
firmware authors choose to publish - and it is a better test of the
interpreter besides, because `_CRS` is a method, so the address only
exists if the executor, the buffer handling and the resource reader are
all correct.

The useful shape of this: when a check fails on new hardware, the
question is not only "what did the code get wrong" but "what did the
check assume". I had written the premise down, in a comment, in the
words "if, and only if" - and I had not noticed I was asserting
something I had never verified.

It also turned out I had been reading "0 embedded controller regions"
as "this machine has no embedded controller". It has one. The firmware
drives it through ports `0x62` and `0x66` rather than an
`EmbeddedControl` region, and both ports were sitting in the list the
sweep had already printed.

## Two bugs in the fix for that one

The replacement check needed the HPET table read for machines that
publish one, which is nine lines, and I got four bytes wrong in them.
After the thirty-six byte header comes a four-byte block id and then a
twelve-byte generic address structure, which puts the space id at
offset 40 and the address at 44. I put them at 44 and 52. Offset 52 is
the HPET number and the minimum clock tick, so reading eight bytes
there produces a number with bits set above the fifty-two a physical
address is allowed to have.

Then the second bug, which is the one worth keeping. `probe` takes that
address and decides whether a timer is behind it - its entire purpose
is to judge an address that came from firmware and might be anything.
It built a `PhysAddr` with `PhysAddr::new`, which panics above 52 bits.
So the function whose job was to answer "no" took the kernel down
instead.

That is a category of mistake, not an incident: a validator that
assumes its input is valid. The guard clauses were all there - vendor
not zero, revision not 0xFF, period in range - and every one of them
was downstream of a line that could not survive bad input reaching it.
It uses `try_new` now, and also refuses anything below the first
megabyte, which the laptop turns out to need as well: `\_SB.UBTC`
reports a base address of `0x1d`.

Worth noting which machine found which. The laptop found the false
premise, because its firmware omits the table. The emulator found the
offset bug and the panic, because its firmware publishes one and the
laptop never runs that path at all. Two machines, two disjoint sets of
bugs, in code written the same hour.

## A whole boot path that nothing had ever run

Adding UEFI runtime services needed the UEFI image booted, and booting
it revealed that it never had been. Every check this kernel makes -
ninety-four of them - had only ever run on the BIOS image, while the
USB stick on the desk boots through `EFI/boot/bootx64.efi`. Two code
paths, one of them tested constantly and the other not once.

The first boot through it panicked three lines in: `uefi::remember`
keeps a `Vec` of the firmware's runtime regions, and I had called it
from the memory-map section, which runs before the heap is set up. The
allocator said so plainly - "memory allocation of 64 bytes failed" -
and the fix was to move the call below `heap::init`, where the memory
map is still in scope.

A trivial bug. The point is where it was found. It had nothing to do
with UEFI; any allocation placed there would have done the same thing,
and it would have gone to the laptop had the emulator not been able to
boot that path at all. The emulator could not, until `console.py
--uefi` existed, which took twenty lines and should have existed from
the first day there were two images.

Worth stating as a rule: if a build produces two artifacts and the
tests only exercise one, the untested one is not "probably fine", it
is untested - and it is usually the one that runs on real hardware,
because real hardware is what has the firmware the other image was
built for.

## Reading a variable and writing one are not the same operation

The runtime-services work was verified by reading: the system table
found, the regions mapped, 29 variables enumerated, `BootOrder` and
`PlatformLang` read back with values and attribute bits that could be
checked against what they ought to be. All of it correct, and none of
it evidence about writing.

The first `SetVariable` page-faulted inside the firmware, at
`0xFFC0283E`. Reads come out of a cache in RAM, so they work with only
the runtime code and data regions mapped. A write has to reach the
flash part itself, through an aperture just below four gigabytes that
nothing had said anything about - `bootloader_api` forwards UEFI memory
types but drops the runtime attribute that marks such a window.

So the firmware faulted on its own variable store, and the fault looked
like evidence that writing flash is dangerous when the actual defect
was a missing page table entry.

Two things worth keeping.

The emulator earned its place twice over here. That crash would have
gone to the laptop, on the first write anybody tried, and it would have
been read as "the write bricked something" rather than "a page was not
mapped". `console.py --uefi` cost twenty lines.

And: a capability verified in one direction is verified in one
direction. "The runtime services work" was a claim about reads that I
had no business extending to writes, and extending it is exactly what
reporting it as working did.


## A path remembered from compile time

Renaming the checkout from `Heka` to `Munin` broke the build with "The
directory name is invalid", from a code path that looks nothing like a
path problem.

`xtask` took the repository root from `env!("CARGO_MANIFEST_DIR")`,
which is baked in when the binary is compiled. The binary still
pointed at the old directory, and cargo had no reason to rebuild it -
no source file had changed, only the folder containing them. So a
correct program, correctly compiled, went looking for a directory that
no longer existed.

`cargo clean -p xtask` fixes it in about two seconds and leaves the
trap set for the next rename. The root is found at runtime now, by
walking up from wherever the tool is running until a directory holds
both `kernel/Cargo.toml` and `xtask/Cargo.toml`.

Worth keeping: `env!` is a value from the past. Anything derived from
where the source *was* is wrong the moment it moves, and cargo will
not notice, because cargo watches file contents and not file
locations.

The thing that caught it was `console.py` refusing to boot an image
older than `commands.rs`. Without that guard the emulator would have
booted a kernel built before the feature being tested existed, and the
conclusion would have been that the feature did not work. The harness
had no such problem - it compiles from source every run - so the two
tools disagreed about what "current" meant, and only one of them says
so out loud.

## Several boots spent chasing a no-op

`asus set dgpu` appeared not to work: the state read the same before
and after, every time. That produced a hunt through the read path's EC
gate, a suspicion that the interpreter's `Notify` was evaluating its
operand wrong, and a new shell command to read fields directly.

The write had been setting the device to the value it already had.
Nothing moved because nothing was asked to move.

The new command is worth having and the gate was worth understanding,
so the boots were not wasted - but the reasoning was. Two specific
errors made it last longer than it should have.

The first was a label that said the opposite of the truth. The device
is named for what setting it to one *does* - disable - so its state
bit set means the card is off. Printing "on" for a set bit read
`0x00010000` off a working graphics card and reported it as off, which
made a correct reading look like a broken one.

The second was reaching for an interpreter bug on thin evidence. A
`Notify` of `0x0` where the bytecode at the site I had read says
`0x81` looked like a wrong operand. It was a different `Notify`, in
the branch for the other value - which the firmware takes when asked
to do what it has already done.

What would have found it faster: the first thing to establish about a
write that appears to do nothing is whether it was a write at all. The
tool printed "was X ... is now X" several times and that is exactly
what "you asked for what was already true" looks like. It reads the
same as a failure and is not one.

## The direct mapping covers memory, not addresses

Checking the new aperture mapper read the same bytes two ways - once
through the aperture and once through the kernel's mapping of all
physical memory - and compared. If the aperture were off by a page, a
bit or a shift, the two would differ.

On the laptop it page-faulted at `0x37c00000000`. Subtract the
bootloader's physical offset and that is `0xfc00000000`, which is where
the graphics card's BAR1 lives: 1008 gigabytes, about a terabyte above
the top of installed memory. The kernel maps *memory* at an offset. It
does not map the whole physical address space, and a device aperture
sits far outside what it does map. There was nothing to compare
against and never had been.

The emulator could not show this. Its largest BAR is at `0xfd000000`,
below four gigabytes and comfortably inside the mapped range, so the
comparison worked there every time and the assumption stayed invisible.

What replaced it is better regardless. Comparing bytes *infers* a
correct mapping from data that matches; the page tables can be asked
outright. `translate_addr` on each address in the aperture returns the
physical address it really resolves to, and that either is `phys +
offset` or it is not. No device read, no second mapping, no inference,
and it works for an aperture anywhere in the address space.

Twice in one evening the same shape: something verified in the
emulator, where the emulator's configuration quietly satisfied an
assumption nobody had written down. The other was `SetVariable`, which
works in OVMF because OVMF writes flash directly and does not ring an
SMI doorbell to do it.

## "Not powered" was a guess wearing a fact's clothes

The graphics card answers much of its register space with
`0xBADF____`, which is NVIDIA's marker for a read that did not land. I
wrote that up as "that block is not powered" - in the output, in the
commit message, and in a doc comment where it would be believed later.

It was plausible. The laptop was in hybrid mode, the discrete card was
not driving the panel, and firmware idles it there. Plausible, and
untested.

The sweep in the other multiplexer mode settled it. With the panel on
the discrete card - awake, scanning out a display, unambiguously
powered - the same addresses return the same sentinel. Of 4,096
sampled addresses six changed between the two modes, all in the
display block, and not one of them changed between answering and not
answering.

So it is about access, not power. Most likely the privilege ring
refusing reads to blocks no driver has brought up, which a running
card does as readily as a sleeping one.

The lesson is not "check before claiming", which is obvious and which
I would have said I was doing. It is that the explanation arrived
*with* the observation and felt like part of it. The card was idle and
the registers were quiet, and those two facts fitted so neatly that
the join never got examined. What exposed it was changing one variable
and looking again - and that only happened because the next experiment
was interesting for other reasons.

What the output says now is what is known: the read did not land.

## Two real bugs found while chasing the wrong one

The sound codec answered the first question and nothing after it. The
output said `revision 0x00000000, 0 function group(s)`, and that was
`unwrap_or(0)` quietly turning "the verb never answered" into "the
codec answered zero" - two different facts collapsed into one number.

Reading it as a stalled ring, I went looking in the ring code and
found two genuine bugs: `RIRBSTS` was never acknowledged, and the wait
condition compared the controller's write pointer for *equality* with
the next slot, which a second response steps over and never satisfies
again. Both are real. Both are fixed. Neither was the problem.

The output after fixing them was identical, which is the only reason
it did not end there.

What found it was printing the controller's own pointers instead of
reasoning about them:

```
corb wp 2 rp 1, rirb wp 1, sts 0x00, ctl 0x02/0x02
corb wp 3 rp 1, rirb wp 1, ...
corb wp 4 rp 1, rirb wp 1, ...
```

The write pointer climbing, the read pointer frozen, the engine
reporting itself running. Three facts, one explanation: the controller
was refusing to fetch. `RINTCNT` had been set to 1, and that register
is not only "interrupt after this many responses", it is also how many
the controller will accept before treating the response ring as full
and stopping. For a driver that polls, one is the worst possible
value - and the comment above that line, written an hour earlier, had
reasoned carefully about why it should not be zero.

Two things worth keeping. `unwrap_or` on a fallible read destroys the
distinction the caller most needs; the failure and the zero have to
stay apart. And finding real bugs while chasing the wrong one is the
most misleading kind of progress available, because it feels exactly
like converging.

## An instrument that read the thing after turning it off

The `audio play` command printed, among other things, what the codec
had been told: pin control, external amplifier, stream tag. The first
run reported `converter stream 0x00` - no tag - after two hundred
milliseconds of a stream that had demonstrably played.

Both facts were true. The settings were read *after* the code that
stops the stream and releases the codec, which sets the tag to zero;
so the line was a correct report of a silenced codec, which is not
the question anyone would be asking. One statement moved four lines
up and it reads `0x10`, which is tag 1 in the high nibble, which is
what was written.

The same shape as the `unwrap_or(0)` mistake one file over: an
instrument that answers plausibly and tells you nothing. That one
collapsed two facts into one number; this one measured the right thing
at the wrong moment. Neither looks wrong in the output, which is what
makes them expensive.

## A ranking used as a filter, twice, before the hardware saw it

Two near-misses in the same hour, both caught by thinking about the
machine this is for rather than by the emulator, which has one sound
device and one way out of it.

The first: output pins get a score - speakers above line out above
headphones - and digital pins were scored fifteen below everything, to
keep a tone from going down an HDMI cable to a monitor in another
room. Scores below zero were then filtered out as "not an output".
Which is correct until the machine's only outputs are digital, at
which point a working sound device reports *nothing playable* and the
check fails. A preference and a requirement are different things, and
subtracting from a score turns one into the other as soon as something
crosses zero. Digital pins are now capped low rather than penalised.

The second, worse: the controller was found with `find(|d| d.class ==
4 && d.subclass == 3)` - the first HD Audio controller on the bus.
This laptop has two. One is in the AMD chipset and wired to the
speakers; the other is inside the graphics card and carries audio down
an HDMI cable, and it is on bus 1 while the chipset's is on bus 5. The
first match is the wrong one, and the symptom would have been a check
that passes, a graph that looks reasonable, and no sound - on a
machine where every other explanation was still open. Every controller
is now opened and the best way out of any of them wins.

Both would have cost a boot and an evening. Neither was found by a
test, because the only test available does not have the problem.

## Three causes asserted, none established

One session, one feature, three times I said what had happened instead
of what I knew.

**"You typed it."** A hardware boot ended with `no such command or
program: no`. I reported that Sean had typed `no`. He had not, and
BOOT.LOG could not have told me either way - the prompt and the
keystrokes go to the screen and the serial port, and neither of those
is what gets written to the stick. So a hardware session reads back as
a list of answers with the questions missing, and I filled one in.
`serial_note!` now writes the typed line into the transcript. The very
next log showed `audio sweeep`, a typo, exactly where the mystery had
been.

**"The reset did it."** His external display stopped being detected. I
found that the audio code had been resetting the Radeon's display-audio
controller five times a session - true, and bad - and said that was
probably why. Then he power-cycled and it was still broken, and I
reasoned: a power cycle clears volatile device state, it is still
broken, therefore my device pokes are not the cause. Both premises of
that are fine and the conclusion was wrong, because a shutdown does not
drain the Type-C power-delivery controller, which sits on a standby rail
and keeps its own state. Charger out and the power button held for
thirty seconds fixed it. It *was* the device pokes. I had used a false
generalisation to exonerate my own change, which is the direction that
error always runs in.

**"Same bus and device means it belongs to the display."** The fix for
all that was to identify a graphics card's audio function by topology:
same bus, same device number as a display controller. On an AMD laptop
that is the whole package. The Radeon is `06:00.0`, its display audio
is `06:00.1`, and the chipset's ordinary HD Audio controller - the one
wired to the speakers - is `06:00.6`. Three functions of one device.
So the test called the sound chip a display's, left it alone, opened
the Radeon's HDMI audio instead, and played a test tone down a
DisplayPort cable. The build meant to stop touching the display touched
it harder and went silent doing it. The vendor id separates them:
`1002` is the graphics, `1022` is the chipset.

What the three have in common is not carelessness about facts. It is
that each explanation was *available* and I stopped there. The log, the
standby rail and the function number were all askable, and in each case
the answer was one command away.

The last of those is also why the boot check no longer opens a
display's audio function at all - not "prefers not to", not "only if
nothing else answers". The cost of refusing is one check marked not
applicable on a machine with no speakers. The cost of not refusing was
somebody's actual monitor.

## A baseline assumed instead of read, twice in one file

The sound device tracks how far the hardware has got by watching a
position register that counts through the buffer and starts again.
Every time it is seen to decrease, a trip round the buffer has passed.
That only works if the number it is compared against is right, and
twice it was not.

**At open.** The baseline was zero, on the reasoning that a stream
descriptor just taken out of reset starts at the beginning. The
register disagreed - it holds the position left by whoever used that
descriptor before, and this kernel uses it twice in one boot. So the
first write concluded the engine had already played forty thousand
bytes, decided the writer had fallen behind, zeroed the buffer and
resynchronised, before a single sample had moved.

**At start.** Fixed the first one by reading the register at open, and
the same bug came back one step later: starting a stream resets the
position, so the first reading after the start saw the counter go
*backwards*, read that as a trip round the buffer, and credited the
engine with twenty-five thousand bytes it never played.

Neither looked like a wrong number. Both looked like an underrun -
which is a thing that does happen, has an obvious cause, and had me
reaching for buffer sizes and priming thresholds instead. Priming the
buffer before starting the engine was a real improvement and fixed
nothing, which is the most expensive kind of change.

The rule that falls out: a baseline is a thing to read, and it has to
be re-read at every point the hardware might have reset it. Not once,
at the moment that seems like the beginning.

## An interpretation written before the source was finished

This one was caught before it reached hardware, which is the only
reason it is a short entry rather than a long one.

The firmware processor on the graphics card has two halves of register
window. Reading the second half on a card whose firmware has never
booted returns `0xbadf....`, which this card uses to mean a read did
not land. I wrote a reader that printed "the core is not powered yet,
which is what a card whose firmware has never been booted looks like" -
a confident sentence, and a plausible one.

Then I kept reading NVIDIA's source past the point where I had what I
needed, and found `kflcnIsRiscvSelected_GA102`, which reads exactly
that value at exactly that register and concludes the opposite: that
the core *is* in use, because the privilege level mask is refusing the
read. Their comment says so outright. Both readings are possible from
the value alone, and the honest answer is that a `0xbadf....` means we
cannot see the register from where we are standing and nothing more.

What makes it worth writing down is the order of operations. I had the
register map, the offsets all agreed with the headers, the check
passed, and the code was written - and only then did I read the part of
the source that said what the value meant. Stopping at the point where
the code compiles and the arithmetic checks out is stopping one step
early. The arithmetic being right says nothing about the prose, and the
prose is what gets believed later.

The reader now says it cannot tell which, and names both.

## A command that existed only on my side of the reboot

I wrote a new shell command, `gpu gsp`, ran it in the emulator four
times, committed it, pushed it, and then asked for it to be run on the
hardware. It was never put on the stick. The kernel over there was
built at 15:33 from a commit made at 15:00; the command landed at
15:55. So the word was typed into a shell that had never heard of it.

What makes this worse than forgetting a step is what the shell did
next. `gpu` dispatched on its first word, and the arm that handled "no
word at all" also caught every word it did not recognise. So an
unknown word printed the card's own summary - a PCI address, a chip
name, three registers - which is a perfectly good-looking answer. It
does not say "ran nothing". It reads like the command working and
finding little. I spent the first minutes of looking at that log
thinking about why the register window might have come back empty,
which was time spent on a question that did not exist.

Two things were sitting in plain view the whole time. The third line
of every boot log is the build it came from - `build 6c47706+changes`,
right there, forty lines above the part I was reading. And the
staging tool, `tools/stick.py`, exists precisely for this: it was
written after an earlier stale-build boot, it refuses to copy anything
that is older than its sources, and it verifies every byte it writes.
It was not run. A guard you do not invoke is not a guard.

A hardware boot is the expensive unit of work here. Each one costs a
reboot, a walk to the desk, and the trust that the next request is
worth getting up for. Spending one to discover that I had not copied a
file is the kind of waste that is entirely mine.

Three changes. An unknown `gpu` word now says it is unknown and lists
the ones that exist. `tools/stick.py` writes `STAGED.TXT` next to the
kernel, holding the build stamp, the time and the kernel's hash - so
the boot log's third line can be held against what was actually
staged, and a stick that was never staged says so by having no file at
all. And the order is fixed in my head: build, stage, verify the stamp,
*then* ask.

## A probe that landed on a hole, and a bit that was never evidence

Two errors from the same hour, both found by a single read of real
silicon, and both of the same kind: a thing that reads like absence
and is not.

**The probe.** The sweep samples one dword per four-kilobyte page
across the sixteen megabytes of register space and collapses the runs,
which is how the card's VBIOS was found and how the firmware
processor's window was found. It reported `0x111000-0x117fff asleep
0xbadf5040`, and I built an argument on top of that: the processor's
second page is not powered, which is what a card whose firmware has
never booted looks like. It read well. The register map, the offsets
and the headers all agreed with it.

The second window's lowest register is `MOD_SEL` at 0x180. Offset zero
is a hole, and a hole on this card answers `0xbadf....` - the same
value an unpowered block answers. The page was live the whole time.
Reading 0x111180 at the prompt returned `rsa-3k`, which is a register
answering, in a window I had written down as dead.

So the conclusion was right and one of the four reasons for it was
wrong, which is worse than it sounds. A wrong reason that agrees with
the answer never gets examined. The sweep now probes four offsets
spread across each page and calls it dead only if every one is silent;
one read per page was cheap in a way that cost a map.

**The bit.** `HWCFG2` has a `RESET_READY` flag at bit 31, and I put it
in `looks_like_gsp` alongside "has a RISC-V core" and "memories are
scrubbed", on the reasoning that a page of nothing cannot fake three
things at once. Three agreeing conditions, one verdict line: *all three
agree - this is the processor, not a page of nothing.*

The GA106 returned `HWCFG2 0x000047f7`. RISC-V core yes, scrubbing
done, reset handshake low. So the tool printed *those do not agree with
each other. Treat the base as unproven* about a base that four separate
sources, and every other register in the window, had just confirmed.

`RESET_READY` is read in exactly one place in NVIDIA's driver -
`kflcnPreResetWait_GA102`, which spins on it before resetting the
engine. The comment above that function reads: "Bug 3419321: This
sometimes may not get set by HW, so use time out." Their loop breaks on
the timeout and resets anyway. The bit is a handshake for one moment,
the hardware sometimes never raises it, and NVIDIA does not care. It
was never a statement about what the part is.

What the two share is that I reasoned from a register reading low to a
fact about the world, twice, without checking what makes it read low.
`0xbadf....` means "this read did not land" and nothing about power.
A clear handshake bit means "not this instant" and nothing about
identity. Both times the honest reading was narrower than the one I
wrote down, and both times the narrow reading was available in the
source I already had open.

The value the card returned is now in the test, as a case that must be
accepted.

## The same dump, cut short three times

The card's ROM was read at 256 KiB first. It parsed: a valid header, a
PCI structure, a BIT table. It was also wrong - the image's own
pointers reached 0x7e141, past the end of what had been read, so every
table they indexed resolved to nothing and the board strings came back
empty. Raised to 512 KiB, with a comment explaining why 256 had been
the mistake.

512 parsed too. Header, structures, BIT table, eighteen tokens, board
strings, all of it. And when the falcon microcode table was finally
needed - the table that says where FWSEC is, which is the next thing
this work requires - it was not there. Not corrupt, not misparsed:
absent. A scan of the whole dump for anything with the shape of that
table found nothing.

The pointer to it reads 0x7e0db, which sits inside 512 KiB, and I had
quietly taken that as evidence the dump was long enough. It is not an
absolute offset. It counts from the expansion ROM, which on this card
begins 0x14800 further in, so the table is at roughly 0x928db - outside
a 512 KiB read by about 75 kilobytes.

Three readings, each one parsing cleanly, each one short. What they
have in common is that I checked whether the dump parsed and called
that checking whether it was complete. A video ROM is a chain of images
and each one states how long it is; the length is not a thing to
estimate. Worse, the chain was being walked wrongly as well: the
standard PCI structure marks the second image as the last, and NVIDIA's
own extension structure beside it says it is not - and the extension
structure is the one the vendor's driver believes. So the walker
stopped at two images and never asked for the third, which is the one
that holds the microcode.

And the honest part: the length was already known. The register sweep
had reported it on the sixteenth, in a log read several times since -
data to 0x391fff, a page of zeroes, then nothing from 0x393000. 588
kilobytes, written down, two days before three guesses were made about
it.

The span is now 0x93000, taken from the sweep. `gpu rom` prints the
chain it walked, how many images there should be, and whether the last
one runs past what was read - so a short dump says so out loud instead
of parsing cleanly and lying. And the walker follows the extension
structure, with a check built around exactly the case this card
presents: a standard structure claiming the chain ends and an extension
structure denying it.

## Two numbers that were both 0x70

The extension image inside a video ROM - the one that carries the
falcon microcode tables - has PCI code type 0xE0. The BIT token that
points at the microcode table has id 0x70. I wrote 0x70 into the code
that looks for the image.

It did not crash and it did not warn. `expansion_rom_offset` looks for
an image of the extension type, finds none, and returns zero, which is
the documented behaviour for a ROM that has no extension image. So the
kernel printed *the expansion rom begins at 0x0* with complete
confidence, and that is also exactly what it would print if the
constant were right and the image simply were not there.

Which, as it turns out, it is not. There are two images in this card's
ROM and neither is type 0xE0, so the right constant produces the same
answer as the wrong one and the bug would have sat there indefinitely.
It was caught by reading NVIDIA's header for an unrelated reason.

The lesson is narrower than the usual one. Two constants in the same
area of work had the same value for different things, and a wrong
default that matches a plausible real case hides the error completely.
The comment in `vbios.rs` now says the number and says what the other
0x70 is, because the next person to read that line will be me.

## A success message that described a card it had not read

`gpu reset` worked. The engine reset write landed, the reset cleared
whatever was refusing host writes, and a scratch register that would
not hold a value before the reset held both test patterns after it.
That is the result the command existed to get.

It then printed: *the reset cleared it. The processor is halted, in
falcon mode, and takes host writes.*

Two thirds of that sentence was false on the run that printed it. Four
lines above, the same command had reported `BCR_CTRL 0x00000110` -
RISC-V selected, not falcon - and `CPUCTL 0xbadf5620`, which is this
card's way of saying a read did not land, not a state. The sentence was
written while designing the sequence, as a description of what the
sequence was expected to produce, and nothing ever compared it to what
the sequence produced.

The CPUCTL line was wrong in its own right. It tested the halted bit of
`0xbadf5620` and reported "NOT halted", which is a statement about bit
four of a number that was never a number. A falcon with the RISC-V core
selected does not decode the falcon-side control register at all - the
one to read is `NV_PRISCV_RISCV_CPUCTL`, a page further in. So the
reader had to choose which register to read based on which core
`BCR_CTRL` says is selected, and it was not choosing, it was assuming.
The `answered()` guard existed and was used everywhere else in the same
function.

What this shares with the `RESET_READY` entry earlier in this file is
the direction of the error: a conclusion written before the evidence,
and then not checked against it. What is new is that the conclusion was
in a *success* message, which is the place such a thing survives
longest - nobody re-reads the line that says it worked.

The reader now picks its register from `BCR_CTRL`, guards every read,
and the closing line states only the one thing the command actually
established: that this engine refused host writes before the reset and
takes them after.

## A clock measured against itself

The HPET check failed on a busy host. It compared the timer's count
against a nominal fifty-millisecond wait and allowed ten per cent, and
a loaded machine pushed it to 55.3 ms. The diagnosis was easy and
right: a tolerance on the host's scheduling, not on the timer.

The fix was wrong, and wrong in a way worth writing down. I read the
cycle counter either side of the same wait and compared the two
elapsed times, on the reasoning that if the host steals a moment it
lands on both clocks equally and cancels. I wrote that reasoning into
the comment as settled fact. The next run printed:

    counted 6241370 ticks across a 50 ms wait, which it makes 62 ms;
    the cycle counter makes the same wait 50 ms

Fifty exactly. Not approximately fifty - exactly, every run, by
construction, because `spin_ms` is itself driven by the cycle counter
and exits the moment that counter says fifty milliseconds have passed.
I had measured a clock against itself and presented it as two
independent clocks agreeing. The number I added carried no information
at all, and the check was still comparing the timer against a constant
50 ms with a different sentence written above it.

The real effect is the one the first failure hinted at and I stopped
short of: under this hypervisor the guest's cycle counter stops while
the guest is off the processor, and the emulated timer keeps tracking
the host's wall clock. They diverge by exactly how long the guest was
descheduled. That is a fact about the host. No tolerance removes it and
no second reading of the same clock detects it.

What does work is sampling. Being descheduled is sporadic, so taking
several short windows and keeping the one with the least divergence
finds a window that ran uninterrupted, and that window reports the
timer's true rate. A timer whose stated period is genuinely wrong is
wrong in every window, the best one included, which is the failure the
check exists to catch. The output now also prints the worst window, so
the host's interference is visible rather than silently discarded.

Three entries in this file now share one shape: an explanation written
before the evidence and not checked against it. This one is the worst
of them, because the explanation was written *as part of fixing* an
earlier instance of the same thing, and it made the code longer, slower
and no more correct while reading as though it had been reasoned
through.

## Three goes at a check that could not work

The timer check compares a high precision timer's count against how
long it should have taken. It failed, and the fix failed, and the fix
for that failed.

First it compared the timer against a nominal fifty milliseconds and
allowed ten per cent. A busy host pushed it to 55.3 ms. The diagnosis
was right - that is a tolerance on the host's scheduling, not on the
timer.

So it read the cycle counter either side of the same wait and compared
the two, on the reasoning that a stolen moment lands on both clocks
and cancels. The next run printed the timer at 62 ms and the cycle
counter at 50. Exactly fifty, every time, by construction: `spin_ms`
is driven by the cycle counter and exits when *that* says fifty. I had
measured a clock against itself and written "two independent clocks
agreeing" in the comment.

So it took the best of five short windows, on the reasoning that being
descheduled is bursty and the quietest window tells the truth, and
reported itself unmeasurable when the windows disagreed by more than a
millisecond. That run came back 9.2 per cent out with 929 microseconds
of spread. Sustained load is not bursty. Every window was wrong by
about the same amount, so they agreed with each other and all missed
together, and the spread test waved them through.

Three fixes, each one reasoned from the failure in front of it, none
of them touching the actual problem: a guest cannot measure a clock
rate. It is descheduled and the emulated timer keeps tracking the
host's, so the quantity being measured is the host's scheduler. There
is no tolerance, no sampling strategy and no spread test that recovers
a number that is not there.

It now asks CPUID whether it is virtualised at all, and asserts the
rate only where it is real. Which is what the comment in `bench.rs`
has said about its own measurements since long before any of this.

What this is really about is the shape of the error. Each fix was a
response to the most recent symptom rather than to the question "can
this be measured here at all", and each one made the code longer while
leaving it as wrong as it was. Two of the three were committed with
confident explanations in the commit message.

## Initialising the far end's half of a queue

The firmware boots and posts nothing. The status queue's write pointer
stays at zero for four seconds.

The queue block holds two queues, and I wrote a header into both -
version, size, element size, slot count, where the entries begin. It
seemed obviously right: the memory is ours to lay out and both queues
need headers, so write both.

The status queue is the firmware's transmit side. NVIDIA zeroes the
whole block and calls `msgqTxCreate` on the command queue *only*;
`GspStatusQueueInit` then spins in `msgqRxLink` waiting for the other
end to run its own init on the status queue. The header appearing
there is the signal. Writing one in advance stamps on exactly the
thing being waited for.

Leaving it zero is not an omission. It is how the firmware's header is
recognised when it arrives.

The related error, in the same hour: the wait watched the write
pointer rather than the size field, so even once the firmware did
initialise its end, a queue that was set up and empty would have read
as a queue that had said nothing. Two different states, one reading.

## Writing a conclusion into the log and then believing it

The firmware came up, set up its end of the link, and said nothing.
The log said:

```
its end of the queue is set up and empty - the link is made.
Nothing will be said until it is asked something.
```

and then asked it something, waited eight seconds, and reported
silence.

Every clause of that line is wrong. The firmware speaks first.
`kgspBootstrapRiscvOSEarly` ends in `kgspWaitForRmInitDone`, which
blocks on `GSP_INIT_DONE` arriving unprompted; NVIDIA's host does not
send a single message until it has been greeted. And the greeting is
conditional on two calls - `GSP_SET_SYSTEM_INFO` and `SET_REGISTRY` -
that are written into the command queue *before the booter runs*,
while the processor is still halted, with a comment saying exactly
that:

```c
// Stuff the message queue with async init messages that will be run
// before OBJGPU is created.
```

So the card was behaving correctly throughout. It booted, found an
empty queue, and waited for the machine description it needs before it
can build anything. We waited back.

The thing worth keeping is not the protocol error. It is that the
sentence was printed as a finding, in the same confident register as
the lines around it that had been checked against the source, and it
had not been checked against anything. I wrote down what would explain
the silence and then read it back as the reason for the silence. Three
hardware boots went past with that line in the log.

A log line that states why something is the way it is carries the same
weight as a check, and it gets believed the same way - by me, on the
next read, with no memory of having guessed. If it has not been
verified it should be phrased as the question it actually is.

## A field that is wrong when it is zero

`GspSystemInfo` is 664 bytes and almost all of it is legitimately zero
on a desktop: no simulation buffer, no negotiated atomics, no bridge,
no virtual functions, no cached ACPI methods. Zeroing the structure
and filling in the six fields that matter is the obvious approach and
is nearly right.

`hypervisorType` is the exception. The enum begins
`OS_HYPERVISOR_XEN = 0`, and "none" is `OS_HYPERVISOR_UNKNOWN = 4`. A
cleared field does not say bare metal - it says Xen, to firmware that
will act on it.

Caught by reading the enum rather than assuming, which only happened
because the whole structure was being transcribed field by field. In a
buffer that is deliberately mostly zeros there is nothing to make one
wrong zero look different from all the right ones.

## The same mistake again, one commit later

The entry above this one is about printing a guess as a finding. The
very next hardware boot produced:

```
which is not GSP_INIT_DONE (4097), so something else happened first.
```

Function 0x101b is `GSP_SEND_USER_SHARED_DATA`. Nothing else happened
first. It is a routine event the firmware posts while starting up, and
the greeting comes after it. `_kgspRpcDrainEvents` loops, handling
whatever arrives, until the one it is waiting for turns up; I had
written a one-shot read that took the first message, compared it
against the one I wanted, and reported the difference as a problem.

So the shape is identical to the previous entry - a line that explains
away an observation, written in the same voice as the checked lines
around it - and it was written *while documenting that exact habit*.
Knowing the name of a failure mode does not stop it. What stops it is
not having anywhere to put the guess: the log now prints the event's
name and number and nothing about what it means.

Worth noting what was not wrong: the card had done everything asked of
it. Both stuffed messages read, its queue header matching ours field
for field, and it spoke after 793 ms.

## A pointer that runs on in a ring that wraps

Our write pointer did `wrapping_add` on a `u32` - free-running, with
the slot worked out as `pointer % slots` at the point of use. That is
a perfectly reasonable ring, and it is not the one at the other end of
this link.

`msgqTxSubmitBuffers` and `msgqRxMarkConsumed` both keep the pointer
itself modulo the slot count:

```c
pQueue->tx.writePtr += n;
if (pQueue->tx.writePtr >= pQueue->tx.msgCount)
    pQueue->tx.writePtr -= pQueue->tx.msgCount;
```

and `msgqTxGetFreeSpace` returns **zero** for a pointer at or above
the count - it reads an out-of-range pointer as a broken queue rather
than as a number to take a modulus of. A free-running counter looks
exactly like that from the far end, the first time it goes round.

Which it would have, on message sixty-four, having worked perfectly
for sixty-three. Found by reading `msgq.c` for something else
entirely, not by anything failing.

## A check that cried wolf

The boot log said `c7fbafe+changes`. `STAGED.TXT` said
`d4777ba+changes`. The rule - the third line of a boot log must match
what was staged, or something else booted - is there because a boot
that tests the wrong kernel and says nothing is the most expensive
mistake available here.

The kernel was fine. It had been built at 08:12 with the fixes in the
working tree; the commit went in at 08:16. `build.rs` bakes in what
git said at *compile* time and `stick.py` wrote what git said at
*staging* time, and between those two moments something was committed.
Both numbers were right about different instants.

The cost was not a wasted boot. It was ten minutes spent establishing
that a kernel was not stale, at the start of a session where the
actual question was interesting. A check that produces false alarms is
worse than no check, because the next real one gets argued with.

`stick.py` now reads the stamp out of the binary it is about to copy
and refuses to stage when that disagrees with the tree, rather than
reporting a stamp the kernel will not print.

## Dividing before multiplying, in a unit a thousand times smaller

`ms(n)` has always been `hz / 1000 * n`. Truncating the frequency to
whole kilohertz loses under a thousandth of a percent, and nothing
that waits in milliseconds cares.

A microsecond version written the same way - `hz / 1_000_000 * n` -
throws away a thousand times more. On this machine `hz` is
3,294,297,xxx, so `hz / 1_000_000` is 3,294 and the 297 is gone; a
thousand microseconds built from it came out 297 cycles short of the
millisecond it should equal exactly.

Caught by a check asserting the two functions agree, written in the
same commit as the function. Not by anything failing - 297 cycles in
3.3 million is 0.009% and no device wait would ever notice.

The fix is multiplying first, which is exact and overflows only past
about five seconds expressed in microseconds, where `saturating_mul`
turns it into a wait that is too long rather than one that wrapped to
nothing.

Worth keeping for the shape: the bug arrived by copying the structure
of a function that was correct for its own units into one where the
divisor had grown by a thousand. The copied line was still true; the
thing it was true about had changed.

## Clamping a sentinel into its own opposite

The firmware's program opens with a poll: wait for bit 31 of the GSP
mailbox, timeout 0.

I had written `timeout.clamp(1, LONGEST_POLL_MS)`, reasoning that a
poll should not be given no time at all to succeed. The first
operation of the program was abandoned after one millisecond, 416
operations never ran, and the log said the card had stopped
responding.

`GPU_TIMEOUT_DEFAULT` is 0. It is the sentinel for "use the platform
default", which `osGetTimeoutParams` gives as four seconds for a
graphics-mode card. Zero does not mean no time; it means the most
time. Clamping it to a minimum turned the longest wait available into
the shortest, which is as close to exactly backwards as a one-line
guard can get.

And it was not a corner case. **All 101 polls in this sequence ask for
zero.** The sentinel was not an edge of the input space, it was the
whole of it - the clamp applied to every poll in the program.

Two smaller things fell out of the same reading. The unit is
microseconds, not the milliseconds `rmgspseq.h`'s comment claims -
`gpuSetTimeout` takes `NvU32 timeoutUs`, and the parameter name beats
the prose above it. And the earlier note here that said "one of those
is wrong in their own source" was itself a guess dressed as a finding,
of exactly the kind this file already has two entries about; the
answer was in `gpu_timeout.h` and I had not looked.

What makes this worth keeping is that the guard was *defensive*. It
was added to stop a bad input causing a hang, it was reasoned about
for a sentence in a comment, and it broke the only input that ever
arrives. A bound on a value whose meaning you have not checked is not
a safety measure, it is an assumption with a guard's uniform on.

The check now asserts that the default poll is *longer* than an
explicit millisecond one, which is the shape of the error rather than
the value.

## A gap that documented itself and sat there

`put` - the function that writes a value to wherever the bytecode
aimed it - ended like this:

```rust
// Anything else is an expression that names a place - an Index
// into a package, most often. Evaluated for its position, and
// the write is not yet done through one of these.
```

So the write was parsed, the position was computed, and then the
value was dropped. Every boot printed "writes through an Index into a
package do not land" in its list of known gaps, and that line had been
read many times without anyone acting on it, including by me, several
times today while looking for something else in the same file.

The fix is about eighty lines and needed no new concepts: a buffer
already has identity so a byte can be set directly, and a package lives
on a namespace node so the element is changed by reading the name,
replacing the element and writing it back.

What is worth keeping is the shape of the delay. The gap was not
hidden, not subtle, and not hard - it was *labelled*, in the code and
in the boot output, and a clear label is apparently a good place for
something to sit untouched. "Known gap" reads like a decision when it
is often just a note.

Verified both ways rather than asserted: a 116-byte table built for
the purpose returns 0x42 and 0x5a after the change and 0x22 and 0x09
before it, which is exactly what a write going nowhere looks like from
inside the method. And the 435 methods in this laptop's DSDT run
identically either way - 321 ran, 14 stopped - so nothing that worked
before depended on the write being dropped.

## Treating "reference only" as "do not look"

The licensing position has been right all session: nouveau is GPL-2,
this work is GPL-3, so its code cannot be copied. What I did with that
was stop reading it.

Which is the wrong conclusion from the right premise. Copying
expression is the thing that is not allowed. Reading an implementation
to learn the order of operations, and treating register values and
structure layouts as the facts they are, is exactly what has been done
with NVIDIA's own source for days.

The cost was measurable. Several hardware boots went into narrowing by
inference why the firmware's program stopped on its first operation,
and a trace of a working driver was being planned as a two-hour
expedition with a USB stick, when the answer was forty lines of C that
could have been read at any point:

```c
u32 usec = cmd->payload.regPoll.timeout ?: 4000000;
nvkm_rd32(device, addr);
nvkm_usec(device, usec,
        if ((nvkm_rd32(device, addr) & mask) == data)
                break;
);
```

Two answers in one place. The `?: 4000000` independently confirms that
a timeout of zero means four seconds, which had been worked out the
long way from `GPU_TIMEOUT_DEFAULT` and `osGetTimeoutParams`. And the
return value of `nvkm_usec` is never looked at - a poll that runs out
of time is not a failure, and the sequence carries on. So is
`CORE_WAIT_FOR_HALT`. Only the stage-three handoff inside `CORE_RESUME`
and SEC2's mailbox afterwards are checked.

Our interpreter stopped the whole sequence on a failed poll, which is
the first operation of the buffer, which on a cold boot can never
succeed - it waits for the processor to suspend, and there is nothing
to suspend from until the resume path replays the same buffer against
a running processor.

The shape of the error is familiar from two other entries today: a
defensive choice, argued for in a comment, about a mechanism whose
tolerances had not been checked. "A sequence abandoned halfway leaves
the card in a state neither side planned" is a true sentence that
turned out to describe the wrong failure.

What is worth keeping is the self-imposed part. The constraint was
real, the conclusion drawn from it was broader than the constraint, and
nothing ever re-examined it because it felt like rigour.

## Four tools that already existed

In one day:

- `nouveau`'s GSP implementation was read once, opportunistically,
  after days of narrowing the same problem by inference. The read took
  twenty minutes and answered it.
- `random.rs` already implemented `RDSEED` properly - CPUID detection,
  carry-flag retries, a refusal to half-fill a key buffer - and I
  proposed writing it, from an emulator log line saying there was no
  generator.
- `random::describe()` existed and was called only in the branch where
  there was no generator, so the log named the entropy source exactly
  when there wasn't one.
- `tools/collect.py` files the boot log into `runs/` with
  deduplication, and warns when the stick no longer matches what
  booted. It was never run. Eleven hardware boots in one day
  overwrote each other's logs while it sat in the same directory, and
  the stamp comparison it does automatically was being done by hand
  from `STAGED.TXT` every single time.

The common shape is not forgetting. It is that each of these was
*reachable from where I was standing* and I did not look, because the
thing in front of me was a problem to solve rather than a repository to
know. A codebase of this size has more facility in it than anyone holds
in their head, and the cost of re-deriving something that exists is
paid in the most expensive currency here - reboots.

The one with a real cost attached is the last. The logs are gone. Every
value in `OBSERVED.md` that turned out to matter looked like noise when
it was first printed - the poll timeout, the log buffers' first word,
the stage-three handoff bit - and the boots that would have let those
be checked across versions were thrown away by my own staging step.

`stick.py` now files the previous boot's log before writing over the
stick, so it cannot be skipped by whoever is not paying attention,
which is the only arrangement that has ever worked.

## The firmware tables lived in one place, and it was the stick

The reference case above was finished and tested against a table built
for the purpose, and then the regression run against this laptop's real
firmware could not happen: `/d/DSDT0.AML` and the twenty SSDTs beside
it existed only on the USB stick, and the stick had just been
reformatted for Ventoy.

So the change ships with half its evidence. The synthetic table proves
the behaviour changed - 0x33 and 0x09 before, 0x77 and 0x3c after - and
nothing proves the three hundred and twenty-one methods that run in
this machine's DSDT still run.

This is the same shape as the boot logs earlier today, found a second
time in a single afternoon: data that only existed in one place, and
that place was the volume we keep overwriting. `acpi dump` writes the
tables to whatever it booted from, and nothing ever copied them
anywhere else.

The fix is the same too - the tables belong in the repository, next to
`tools/amlcheck`, which exists specifically so the interpreter can be
tested without a reboot and which is useless without them.


## The print that measured the wrong thing and named the right one

The fix for the sequencer race moved the summary print from before the
sequence to after it, which was the whole point: a serial write between
taking the message and performing operation one is the bug. But the
print still read

```rust
crate::time::us_since(arrived)
```

and called the result "the first register access came {} us after the
message was read". Moved to after the sequence, `us_since(arrived)`
measures the whole sequence - and the four falcon steps in this program
reset and reload the processor through the booter, which takes most of
half a second.

So the boot that finally won the race reported losing it by a factor of
fifty: 565,247 us against a ten-millisecond window. I read the log,
saw `GSP_INIT_DONE` return zero and the card name itself, and then read
a number saying the thing that caused all of it was still happening.

Two separate errors in one line, and only one of them is arithmetic:

- The span was measured at the wrong moment. A span has two ends and
  this took one of them wherever the print happened to sit, which is
  exactly the thing the change was about.
- The sentence asserted what the number was. "The first register
  access came" is a claim, and nothing checked it against the
  expression beside it. A print that said "{} us elapsed" would have
  been useless but not wrong.

Fixed by stamping `first_access` before operation one runs and adding
`time::us_between`, so a span can be measured when it ends and reported
when there is room to report it. The sequence duration is printed
separately, because it turns out to be worth having.

The general version: moving a print changes what every relative
measurement inside it means, and `us_since(x)` is a relative
measurement wearing an absolute name.


## A guard that fires when the thing starts working

Written twice in one morning, four hours apart, with the second version
written as the fix for the first.

The interrupt handler needed a floor under a storm: a vector behind a
source nothing can acknowledge re-asserts the moment the tree is
unmasked, and the machine then delivers interrupts as fast as the card
can send them while the main thread advances a few instructions between
each. From outside that is a hang with no cause.

The first version compared the handler's **lifetime** pass count against
a hundred thousand. nouveau's own trace is 5,127 passes in three seconds
of driver load - about 1,700 a second - so an hour of ordinary use
crosses a hundred thousand, and the count was never reset, so every
interrupt after that re-tripped it. The guard would have masked the tree
permanently, roughly an hour after the card started working properly.

An agent found it and the fix was to make it a rate: passes within a
window, the window closed by whoever is watching the card, because the
handler has no clock and an interrupt is the wrong place to read one.
That is the right shape.

Nothing closed the window. `close_the_window` was called from exactly
one place - inside a diagnostic that runs once - so `IN_WINDOW`
accumulated for the life of the boot and the ten-thousandth pass would
have masked the tree in the middle of ordinary work. The same bug,
reachable by a different route, written in the same morning as its own
fix, and found by a second agent reading the same file.

Two things worth keeping from it.

**A guard that fires when the system starts working is worse than no
guard**, because it fires at the exact moment somebody concludes the
driver is finished and stops looking. Both versions had that property
and both were written while thinking about the failure case and not
about the success case.

**Changing a counter's meaning is not the same as changing its
resets.** The fix changed "lifetime" to "per window" in the comparison
and in the comment, and left the only caller of the reset where it
already was - in a diagnostic. The comment was correct about what the
guard measured and silent about who was supposed to close it, which is
the kind of thing a comment cannot catch and a test can.

`tools/intrcheck` now has both: a busy card driven through 20,000 passes
across 40 closed windows which must survive, and the same traffic with
nobody closing the window, which must trip. Reintroducing the lifetime
version fails three checks.


## The failure was being taught nothing

Three things in one session, and the common shape is the point rather
than any one of them.

**A status table where nine of ten entries named the wrong error.**
`result_name` had been printing `NV_ERR_NOT_SUPPORTED` for `0x29`,
which is `INVALID_FLAGS`; `INVALID_ARGUMENT` for `0x09`, which is
`DMA_MEM_NOT_UNLOCKED`; `TIMEOUT` for `0x55`, which is `NOT_READY`. It
had done so in every log this driver has ever written. Only `0x59` was
right, and only by luck - it is the one that mattered.

**A decoder written beside it, in the same hour, with all six values
wrong.** Including `0x1a` labelled "wrong parent, so try the other
handle" when `0x1a` is `INSUFFICIENT_RESOURCES`. Written to make
refusals legible; it would have made them misleading.

**Two latency prints that measured the wrong span.** Both reported
accurate numbers under sentences asserting they measured something
else: one called a whole sequence "the first register access", the
other anchored a race at the moment the host read a message when the
firmware's clock starts when the firmware sends it.

### What they have in common

None of them is a wrong *number*. They are wrong numbers that are
**self-consistent and confidently labelled**, which is the only kind
that survives. A log that says `result 0x56` is a question somebody
looks up. A log that says `result 0x56 (NV_ERR_INVALID_FLAGS)` is an
answer, and the reader stops.

Sean put it better than this file had: *us getting taught nothing was
the failure*. The wrong constant costs nothing by itself. The cost is a
session's worth of logs that read as information and contain none, and
a reader - including the author - who had no reason to check.

### The rule it produces

**Anything a log asserts has to be checkable against something that did
not come from the same place.** Worked examples from the same session:

- `limit == size - 1` - the firmware sets it, so the two agreeing means
  the field offsets were read from the right place. No outside fact
  needed and one wrong offset breaks it.
- The graphics-cluster count from a control call, against the part
  number from `PMC_BOOT_0`. Two paths that share nothing.
- `0x208f` succeeding in the same boot that `0x0040` was refused. One
  refusal is "something is wrong"; a refusal beside a success is
  "*this* is wrong".

And: a constant that can be looked up is never to be guessed. It is not
a shortcut, it is a fabrication with a plausible shape. The status table
is generated from the header now, and the only correct way to extend it
is to generate it again.

## The verifier that shared the author's head (2026-12-19)

The first work ever submitted to the GPU faulted the MMU on its first
fetch. The page tables were wrong: every directory entry carried a
"valid bit" at bit zero. No PDE form has one - a directory entry is
valid when its aperture field is nonzero, and bit zero belongs to the
PTE format. On GA10x the middle levels may legally hold PTEs, so the
invented bit turned a pointer into a 512 MiB page and the walk ended
three levels early, in garbage.

The part worth writing down is not the bit. It is that the resolver -
built specifically to walk the tables "the way the card would" and
praised in its own comment for being "written from the entry formats
rather than from the code that built them" - checked the same invented
bit. The builder and its checker were two transcriptions of one
misreading. Every emulator run agreed with every other emulator run,
and the first reader that had not been written by this project's
author - the silicon - refused at the first opportunity.

### The rule it produces

**A verifier is only as independent as its source.** Two readings of
the same wrong memory agree. Where possible the check must be pinned to
the published artifact itself - the header's field names and positions,
quoted - not to an understanding of it, however careful. The fix added
exactly that: the resolver now rejects any bit outside the fields the
header names, which is the check that would have refused the invention
the day it was written.

And the counterpart: when the hardware is the only independent reader,
arrange for its refusal to be *articulate*. The MMU fault snapshot
registers were added the same hour - fault address, fault type by
name, faulting channel - so the next wrong walk names its own broken
level instead of costing a guess and a reboot.

## The commit that described code that did not exist (2026-12-19, evening)

A script that was to add two diagnostics died on an anchor assertion -
inside a command that had been moved to the background. The build
chained after it with a semicolon, so the command's exit code was the
build's, which was zero. Only the tail of the output file was checked:
"build done". The commit went out with a message describing the probe
and the echo in detail. Neither was in it. Two hardware boots then
flew without the main diagnostic, and their logs were read as "the
probe silently failed" when the truth was "the probe was never there".

### The rules it produces

- **A chained script's success is not the chain's success.** The edit
  and the build must fail together or be checked separately - `&&`
  between them, or read the whole output, not its tail.
- **Before committing a change that a message describes, grep the
  staged diff for the thing described.** Thirty seconds against two
  boot cycles and a false history. The message is a claim about the
  code; claims get checked against something that did not come from
  the same head that wrote them - the same rule the page tables
  taught, wearing different clothes.

## The tables that were never built (2026-12-19, night)

Four hardware boots submitted work to a channel whose page tables were
empty. Not wrong - empty. The builder wrote every entry into heap Vecs
and recorded where the DMA pages were; nothing copied the one into the
other, and the comment on the Table struct promised a copy "later"
that no code performed. The GPU walked zeroed pages, found aperture
INVALID at the root, and faulted PDE on the first fetch, identically,
every boot. Meanwhile two genuine encoding bugs were found and fixed
in those Vecs - an invented valid bit, missing VOL bits - and neither
fix changed the hardware's behaviour, which should have been the loudest
clue: fixes that change nothing mean the thing being fixed is not the
thing being run.

The resolver deserves its own line. It was built to walk the tables
"the way the card would" and it walked the heap, because the heap was
where the tables were - to every piece of code on this side. The card
dissented, in the only language it has, and it took the firmware's own
per-channel fault record (address 0x2000000000, FAULT_PDE) to make the
dissent legible.

### The rules it produces

- **Verify the artifact the consumer consumes, not the artifact the
  producer produced.** The readback now reads every qword from the
  real pages - the only reading the hardware shares.
- **A fix that changes nothing observable is evidence about the test,
  not just the fix.** Two no-effect fixes in a row meant the encodings
  were never load-bearing; that inference was available two boots
  before it was drawn.
- A comment that promises future machinery ("copied to the card
  later") is a claim like any other and gets checked against the code
  the day it is written.

## Two layers that look identical until one of them is the one being read (2026-12-21)

Giving terminals a memory - characters instead of pixels, so a window
can rewrap and scroll back - broke twice in the same afternoon, and
both breaks were about *where* a thing lives rather than what it does.

The first killed every boot on its first word. The model allocated on
the first character printed, and this console prints before the memory
manager runs: its own bring-up narrates through here. So `muninn:
serial up` asked for ninety-six bytes from a 256 MiB heap that did not
exist yet, panicked, and the panic handler printed, and that print
asked again. A recursive panic, before any of the new machinery had
been exercised at all. The code had been read several times by then,
and the comment explaining the hazard sat four lines above the
constructor, in the file being edited: *"Starts without a shadow,
because the screen has to work before there is a heap to allocate one
from."*

The second was quieter and would have reached the hardware. The
console keeps two layers - its own, and the shadow that the screen
shows and the GPU samples - and the new redraw wrote the first without
composing to the second. Everything about the rewrap and the scroll
was correct, and none of it would have been visible to anyone. It was
caught by the check written in the same hour, which read pixels back
off the surface rather than trusting the code that wrote them.

### The rules it produces

- **An invariant is worth more than an example.** The check that
  caught the compose bug does not assert that the text looks right; it
  asserts that narrowing takes more rows, that widening takes exactly
  as many as before, and that a view which goes away and comes back
  lands on the same pixels. Invariants survive retuning; examples do
  not.
- **"Before the heap" is a real place in a kernel, and it has
  residents.** Any structure that allocates needs to know whether it
  is being used by one of them. The gate is cheap; finding out the
  hard way costs a boot.
- A second layer that exists for a reason will be forgotten by the
  next person to write into the first one, including when the next
  person is the same one an hour later.

## A table that was kept by hand, and one half of a pair (2026-12-21)

The kernel32 shim's exports are named twice: once as Rust functions
in `userland/kernel32/src/main.rs`, and once in the `WANTED` list in
`tools/mkshim.py`, which is what the kernel actually resolves against.
I added `muninn_mouse` to the first and not the second, so every
program that loaded `user32` got "wants muninn_mouse and nothing
provides it" - and because a missing import becomes a jump to a small
number, the first program to touch the pointer would have faulted with
nothing to say which function was wanted. It was caught by reading the
suite log, not by a build failure, which is what the list was meant to
make it.

The pattern: when a name has to exist in two places, the first thing
to check after adding it to one is the other. `mkshim.py` fails the
build for a typo in `WANTED`, but not for an omission, because it
cannot know what was meant to be there. A check that the Rust file's
`extern "win64"` exports and the `WANTED` list agree would close this,
and belongs in `mkshim.py`.

Found at the same time, from the same run: a hand-built dialog test
was first run against the real `user32` on the host, and real Windows
disagreed with my expectation for `EnableWindow` (it answers "was it
disabled before", not "is it enabled now"). The template, the parsing
order and the proc were all confirmed that way in twenty seconds,
against the real thing, before any ten-minute suite run. When a shim
mimics a library that is installed on the dev machine, the dev machine
is a free referee for the program side of a test.

Correction, an hour later: it is three places, not two. The shim is a
bare-metal ELF and its linker keeps only what is reachable, so
`userland/kernel32/.cargo/config.toml` names every export again with
`--undefined=`. I found the second place by reading the log and the
third by the next build failing. The check that belongs in
`mkshim.py` has to compare all three.

## A helper that called itself, and two wrong diagnoses before I read it (2026-12-21)

Building the dialog manager I changed `muninn_fill` to take a width
and height, and rewrote every call in `dialog.rs` by regular
expression into a `box_()` helper that takes corners. The rewrite also
hit the one call inside `box_` itself, so the helper called itself
with the same arguments forever. In a release build that is a loop,
not a stack overflow, and it showed as a program that never returned
from its dialog, with an unpainted black window over the console.

I then explained the hang twice without having read the eight lines
that caused it. First as a shim import that resolved to nothing (real,
and fixed, but a fault would have ended the program, not hung it);
then as hundreds of full-screen flushes from a present-per-primitive
design (also real, also worth fixing, and also not the hang - the run
after that fix stalled at the same line). Both times I told Sean I had
found it. A reviewing agent found the recursion in one read of the
function, because it read the function.

The pattern: when a mechanical rewrite touches a file, read the thing
the rewrite was built around - here, the helper every rewritten call
now goes through - before trusting any of it. And when a theory does
not explain every symptom (a fault is not a hang; slowness ends), say
"a candidate" rather than "found it".

## The allocator had one customer, and I added a second (2026-12-21)

The shim's heap grew by asking the kernel for pages and assumed each
new run began where the last ended - true for as long as it was the
only thing asking. When I made `LoadLibrary` real, the kernel placed
each library with the same allocator, between two of the heap's
growths. The heap's next chunk landed past the library, its walk from
the first block never reached it, and every allocation after that
failed while the heap's end advanced 64 KiB a time. PuTTY said "Out of
memory", its handler tried to build a message box, that allocation
failed too, and the stack ran out. The heap keeps its chunks as a list
now and the empty `else if end == base {}` that marked the known gap
is gone.

The pattern: when a new consumer is added to a shared resource, read
the existing consumers for what they assume about being alone. The
empty branch was the assumption, written down and left.

Twice more today a mechanical replacement hit the line it was built
around: a regex that turned `&c.text, c.len` into `&shown.0, shown.1`
also rewrote the line that defined `shown` from `c.text`. The same
shape as the `box_` recursion that cost the afternoon. The rule from
then stands, and now has a corollary: insert the new line after the
replacement, not before it.

And I ordered WM_TIMER ahead of WM_PAINT on the reasoning that "a
paint is always available" - it is available only while a window is
dirty - and the result was a timer answered forever ahead of a dialog
that had never been drawn. Windows' own order (input, paint, timer)
exists for this reason; I should have taken it rather than reasoned
my way to the other one.

## Read the test tool's trigger before reading its timing (2026-12-21)

A QEMU run said PuTTY had died around second 31, and I concluded my new
code had broken it on its own, before the Escape I meant to send. It had
not: `tools/console.py` waits for the text `muninn>` before sending
anything, and the shell echoes an AUTORUN command as `muninn> PUTTY.EXE`
- so the wait ended at once and Escape went in seconds after the box
appeared. The crash was PuTTY's real Cancel path, and it was a real bug
(no process parameters in the PEB). The wrong theory cost one detour,
not a wrong fix, because I added narration before changing anything.

The pattern: when timing looks impossible, check what the harness keys
on before building a theory on the clock.

## The instrument that made the fault (2026-12-21)

To catch a desktop freeze that left no log, I added a background job
that saved BOOT.LOG every 15 seconds while a windowed program ran. Two
things I did not check: a file write held the USB stack's lock for the
whole file, and the desktop reads the mouse through that same lock -
so on the slow 64 GB stick every save froze the pointer for seconds.
And each save logged a line saying it had saved, so the log always
grew, so it always saved again. The next boot "crashed" while Sean was
dragging a window, fifteen seconds into the run, and the log the
instrument produced stopped exactly there.

The pattern: before adding a probe to a live system, read what the
probe itself locks and what it changes. A probe that writes to the
thing it measures (a log that logs its own saves) is a loop.

## Bring-up hidden inside tests (2026-12-21)

To make the laptop boot quickly I skipped the check suite, treating
every function in it as a test. Two of them were also the only place a
piece of bring-up happened: the thread check called `thread::init()`,
which creates the boot core's scheduler, and the preemption check
called `allow_preemption()` and armed the timer. The first quick boot
panicked on "this core has no thread list"; with that fixed, QEMU
showed the second - threads handed to other cores never ran.

What I did wrong was shipping the quick path to the laptop untested,
because QEMU always took the full path. The fix for that was cheap: an
empty QUICK.TXT forces the quick path in the emulator. The pattern:
when a change adds a path the test bench never takes, make the bench
take it before the hardware does.

Found on the way: with every core up, the two pipe checks lose output
(`wc -c` reporting "70" for 707072). A full boot runs them before the
other cores start, so they had never been run across cores.

Fixed the same evening, and the diagnosis was wrong twice before it
was right. The pipe never lost a byte - run from the shell, `wc`
printed 707072 every time, after the prompt. The shell had exited
before its child: busybox-w32's waitpid opens the child by id and our
OpenProcess refused every id (and GetProcessId said 1 for everyone),
so every wait failed at once. I first rewrote WaitForMultipleObjects,
which did wait on only the first handle - a real bug, and not this
one; the run after it failed the same way. What found it was reading
the order of the lines, not the count: "exited" before the answer.

## 2026-12-21 — one window word for every index

user32's GetWindowLongPtr/SetWindowLongPtr kept one slot per window and
ignored the index. The comment above them said so ("a lie if two
indices are used at once"), and it stood because the programs run so
far only used GWLP_USERDATA. PuTTY keeps its state pointer there and,
once its window could be resized, read and rewrote GWL_STYLE - which
replaced the state pointer with a style. The next WM_PAINT dereferenced
it and the program died at +0x1b72. I first suspected my new
synchronous WM_SIZE; the disassembly showed r13 came straight from
GetWindowLongPtr(-21). The pattern: a shortcut documented as a lie is
still a lie, and the first program to step on it pays. Each index now
has its own place, cleared when a window slot is reused.

## 2026-12-22 — four boots of invalidates that could not work

I took the firmware's NV_OK as "invalidated" without reading what the
call does for an externally-owned space (nothing), and put an in-band
invalidate in the GPFIFO entry ahead of the faulting fetch without
checking the entry's SYNC bit (PROCEED: no ordering). Then I tested
more variants of both instead of asking whether either could reach the
fault at all, and wrote "the firmware's call knows this chip" into the
log as a finding. When Sean said to consult another agent it found both
in one read. The pattern: when every variant fails identically, the
experiment is wrong, not the variants - check what each call actually
does and when it runs before adding a fifth. And `free` shipped trusting
the no-op, which is a cross-process write waiting to happen.

## 2026-12-22 — the recipe was in my own notes

Program channels copied the boot's promote - all nine context buffers
their own, the firmware to initialise them - and every one came back
INVALID_ARGUMENT. The research I did on 12/19 (gr_report.md, step 4)
had already written down how every channel after the golden one is
promoted: MAIN and PATCH its own, the six engine-wide buffers shared
from the first by address alone, UNRESTRICTED skipped - which is what
NVIDIA's RM and nouveau both do. I built from the boot's code instead
of from that note. Then the fallback I staged would have shared any
refused buffer, MAIN included - two channels on one live context - and
a second initialisation the firmware accepted would have left
engine-wide state in memory a program's exit frees. The consult caught
both before a boot. The pattern: before copying a working path for a
second instance, ask what is per-instance and what is global; and read
my own earlier research before re-deriving it.

## 2026-12-22 — a swapchain built on a wrong clock

GPUSPIN said 150 frames a second against a 165 Hz compositor, and I
diagnosed the protocol and built a swapchain - which then also said
150. The previous boot's own log already disagreed: the compositor made
one window copy per frame, 826 in five seconds, which can only happen
if a new frame was presented every vblank. I had the evidence that the
program was at 165 and read its self-report instead. The program timed
itself with GetTickCount, which assumed a 3 GHz counter. The pattern:
when a program's measurement and the kernel's disagree, check the
measuring stick before building the fix - a number that does not move
when the thing it measures changes is a broken ruler.

## 2026-12-22 — "every header equals NAK's", checked against values I typed

The compiler's first end-to-end tests compared our shader headers to
NAK's, and I reported that every header matched. The expected values
were ones I had typed from reading the capture log, not words read out
of NAK's binaries; they left out bit 611 (USES_INNER_COVERAGE), which
NAK set in every pixel shader of the capture. Extracting the headers
from the .nvkbin files found it the next day. The bit is NVK's choice
for shaders compiled with no pipeline state - which is how the capture
tool compiled them - and is off for a normal pipeline, so our headers
were right for real use; the claim was still wrong as stated. The tests
now read NAK's headers from the binaries and clear that one bit, with
the reason written beside it. The pattern: an oracle test is only as
good as the path from the oracle to the expected value - take expected
values out of the artefact by program, not by hand.

## 2026-12-22 — a 128-bit LDC, which does not exist

The first uniform-buffer shaders loaded a vec4 or a matrix column with
one LDC of 128 bits. The card refused both shaders: "Graphics SM Warp
Exception: Illegal Instruction Encoding", the frame's fence never came.
I had taken the size field from NAK's memory-type list - which has a
B128 - without asking whether LDC itself takes it. NAK's own vectoriser
says it does not: nak_mem_vectorize_cb caps ldc_nv at 8 bytes. The
pre-boot review read the same list and agreed with me. Loads are now 64
bits at most, and the encoder asserts it. The pattern: a field's legal
values belong to the instruction, not to the enum that names them - for
an instruction never yet run, find where the reference compiler decides
what it emits, not only how it encodes it.

## 2026-12-22 — an unwinder written against the one caller it had

DXVK's first `throw` ended the process with 0x21474343 - GCC's
STATUS_GCC_UNWIND - where its own `catch` should have taken it.
`RtlUnwindEx` and the dispatcher had been written and tested against
the Microsoft compiler's handlers, which live in the shim and never
call back into either. GCC's handler, in libgcc, uses both as
documented: to stop at a destructor during the unwind it raises a
second exception from inside the handler, and the landing pad that runs
the destructor starts a new unwind from where it stands. Our
`RtlUnwindEx` walked from its context argument (scratch space in the
real call) instead of from its caller, never asked the target frame's
handler (which is where GCC puts the catch's selector in rdx), and any
walk that stepped into the shim's own frames - which have no function
table - stopped there as the end of the stack. Three more turned up on
the way: the kernel's stack walk treated a recursive call as a loop
because the caller's address equalled the callee's, `__p___argv`
returned the array instead of the variable holding it, and MinGW's
startup code needed three CRT getters nobody had asked for. The
pattern: an implementation of a documented call that is tested only by
callers written in the same codebase is tested against its own
assumptions - the first foreign caller is the real test, and it is
worth building one deliberately (GCCTEST.EXE) before the program that
needs it.

## 2026-12-22 — a disk declared dead before it was

The NVMe rewrite stops the controller when a command never completes,
so that a late transfer cannot land in a buffer its caller has freed.
My first version published "dead" first and then disabled the
controller - so every other waiter saw "dead", returned, and freed its
buffer during exactly the window the stop existed to close. And
disabling alone was never the guarantee: a controller may keep moving
data until it reports idle, which the spec bounds only by CAP.TO (up to
127 s). Clearing bus master enable is the one hard stop. The review
agent also caught that a namespace with separate metadata would have
been driven with a metadata pointer of zero - every read writing
physical address 0 - and that the 5 s timeout was per wait, so a full
queue could kill a healthy disk. The pattern: a safety path is a
sequence, and the step that releases others has to come after every
step it is protecting, not before.

## 2026-12-22 — a loop guard that was a file-size limit

`Fat::release` stopped after 4096 clusters, so that a corrupt chain
that loops could not run forever. At 4 KiB clusters that is 16 MiB:
every larger file deleted or replaced leaked everything past its first
16 MiB, permanently, and nothing said so. The guard was not even needed
for its stated job - each entry is set free before the walk moves on,
so a loop comes back round to a zero and stops by itself. It was found
while adding long file names, with five more of the same family, each a
number or a case the code assumed instead of reading: the allocator
searched the whole table, which is bigger than the data region (sized
before the region is known, rounded up), so a nearly full volume would
have handed out clusters past the end of the partition; FSInfo was read
from sector one rather than where the boot sector says, and its free
count was never updated, so the free space Windows shows drifted with
every write; an empty file was given a cluster, which `fsck.fat`
reports and truncates; `remove("DIR\\.")` found the `.` record inside
`DIR`, marked it deleted and freed `DIR`'s own chain; and `..` to the
root, stored as cluster 0, was followed as cluster 0 - the table, read
as a directory. None of these can show on the 64 MiB fixture the suite
boots with, and `fsck.fat -n` found the empty-file one on its first
run. The pattern: a bound written "for safety" is a limit like any
other, and the question is what else it limits; and a filesystem
checked only by the code that wrote it is checked against its own
assumptions - an independent reader (dosfstools, mtools) is the cheap
second opinion, so `tools/fatcheck/roundtrip.sh` now asks for one.

## 2026-12-23 — letting go of a lock is not giving somebody else a turn

The pointer froze while files were written to the stick, so the stick
was changed to take the USB stack's lock one block at a time and let
it go between blocks, "so the mouse gets its turn". It never did. The
desktop only ever *tries* for that lock, once every few milliseconds;
the writer takes it back within a microsecond of letting go. A try
landing in that gap is a fraction of a percent per block, so the
pointer still stood still for the whole of every write - and on the
laptop's D3DTEST boot that was DXVK appending 295 log lines to files
on the stick (each append a rewrite of the file, several logged at
300-700 ms), then a 242 KB log save. A boot check written now,
`input_reached_while_a_file_is_written`, measured the old code: a
256 KB write took 373 ms and the input devices went unreached for
372 of them. Now the block that holds the lock serves the keyboard
and mouse before letting go, and the desktop reads what was taken
without the lock: 2 ms. The pattern: a fix for starvation is a claim
about the starved side, and the only measurement that tests it is
taken from that side - "the lock is released between blocks" was true
and said nothing about whether anyone else ever got it.

## 2026-12-23 — the reason for a hang, in a file nobody opened

D3DTEST hung after a shader failed to compile, and the boot log said
only that it was "still running". The reason was on the stick the
whole time, in DXVK's own log: "Exception on CS thread! Failed to
create built-in graphics pipeline: VK_ERROR_INVALID_SHADER_NV". DXVK
compiles its presenter's pipeline on its command-stream thread; the
error is thrown there, caught at the top of that thread's loop, logged,
and the thread ends - after which the program's next Present waits for
a frame the dead thread will never finish, for ever. DXVK wrote that
to `D3DTEST_d3d11.log` because ntdll had no `__wine_dbg_output`, which
is where its logger sends lines when it finds one. Now it does, and
DXVK's log is in BOOT.LOG with everything else. The same boot showed
two smaller things of ours: a zero-timeout fence poll logged itself as
a timeout and asked the firmware for a fault record, and the close box
could only ask - a program blocked for good inside a library never
reads the ask, so there was no way to close it but `kill` or the power
button. The pattern: when a library has its own log, the first
question about it is where that log went.

## 2026-12-23 — three miscompiles in the presenter work, found by a reviewer

The commit that made DXVK's presenter compile shipped three wrong
answers and one risk, all found by an independent review, none by my
tests:

- **A function inlined twice saw its first inlining.** What an id was
  lowered to lives in one of three maps (values, predicates, vectors
  of predicates); setting it in one never cleared the others, and the
  lookups try them in turn. `f(x > 0.5) + f(true)` compiled the second
  call as a select on the first call's predicate, or the first as a
  constant. Each test I had called a function once.
- **Copy propagation trusted "defined once" across a loop.** A
  variable written once inside a loop, from a value the loop
  recomputes, was replaced by that value - which after the loop holds
  the last iteration's, not the one the store saw. My argument for
  the transformation said "a value defined once never changes"; that
  is true of the program text and false of the program running.
- **A partial store's zero-fill ran wherever the first store was.**
  Inside a loop it ran every time round and wiped what earlier
  iterations had written to the other components.
- The risk: a call whose returns were on predicates left the warp
  split for whatever came after the call, with no barrier anywhere.

The pattern: every transformation was argued about straight-line
code, and every one of the tests that would have caught them needed
the same thing - a loop, or a second call. The fix for the testing
was a small simulator in tests/calls.rs that runs the generated code
for one thread, so a test can say what the output is instead of what
the code looks like; the loop cases were checked that way, against
values worked out by hand.

## 2026-12-23 — "depth is clipped", said by a driver that never clipped depth

The Vulkan driver reported VK_EXT_depth_clip_enable and, for a pipeline
that turned depth clipping off, logged "not done yet, depth is clipped".
Depth was not clipped at all. The one SET_VIEWPORT_CLIP_CONTROL word
every draw sent (0x18, from NVK's one-time init) selects WZERO_CLIP -
primitives are cut at w = 0 and nowhere else in z - with depth clamped
per pixel; NVK replaces that word on the first draw with one built from
the pipeline's clamp and clip state, and only that one clips z (XYZ
frustum, with a tight Z guardband so the geometry clipper does it). We
copied the init word and never the draw-time one. With no depth buffer
nothing showed it: a clamped depth writes nowhere. The depth work found
it by reading `nvk_flush_rs_state` for the clip bits and seeing that
none of our words matched any combination it builds. The word is now
the depth group's, from the pipeline (`depth::clip_control`). The
pattern: a log line describing what the hardware does is a claim, and
it was written from the method's name, not from the bits sent.

## 2026-12-23 — every name-taking call had its own idea of a name

Monsters & Memories keeps its data four directories down under names
sixty characters long. None of it could be opened, and there was no
one bug to find: each call that takes a file's name converted it its
own way, and each way was a limit somebody had once thought generous.
`CreateFileW` narrowed into 64 bytes and refused anything past ASCII
with "file not found"; the narrow calls measured names to 255 bytes;
`CreateDirectoryW` and `DeleteFileW` narrowed into 260 with `?` for
anything past Latin-1; `SetCurrentDirectoryW` into 16; the kernel
refused any path over 64 bytes as "long enough for anything FAT32 can
hold" - while the FAT driver underneath it held 255-unit names in
UTF-16 correctly the whole time. A directory listing handed a name over
55 bytes back as its 8.3 alias, which opens the file but is not its
name, so a program looking for a file by name in a listing never found
it. Three more turned up on the way through:

- **`WIN32_FIND_DATAW` was missing its two reserved words.** The narrow
  record had them - a comment there tells the story of the same mistake
  made with `FILETIME` - and the wide one, written later, did not, so
  `FindFirstFileW` put the name eight bytes early and a program read it
  from its fifth character. The same class as the narrow one: a
  structure the program compiles against.
- **Write handles were never given back.** A file opened for writing is
  a name kernel32 keeps in a table of eight; `CloseHandle` passed the
  handle to the kernel, which had never seen it, and the slot stayed
  taken. A program's ninth file opened for writing failed for want of
  memory, however many it had closed.
- **A listing showed one volume and a lookup searched all of them.**
  Every volume has a root, so listing `\` listed the internal disk's,
  while the file just written had gone to the stick, where `open` and
  `stat` found it. The new test's first run in the emulator caught it:
  `GetFileAttributesW` saw the file and `FindFirstFileA` did not.
- **The wide command line was one unit per byte**, so a program path
  with an `é` came back from `GetModuleFileNameW` as two characters that
  are not an `é`, and a line over 2 047 bytes was written past the end
  of its page - the units are two bytes and the page was measured in one.

And one of mine, caught before shipping: I wrote that Windows answers a
path past MAX_PATH with ERROR_FILENAME_EXCED_RANGE. Running the new
test program on Windows 11 itself said ERROR_PATH_NOT_FOUND, that
Windows lists `.` and `..`, that a narrow `\\?\` path is not held to
MAX_PATH any more, and that a new file's attributes say ARCHIVE. The
pattern: a limit chosen as "plenty" in each of several places is a
limit nobody owns, and the fix is one conversion that every call goes
through; and where the answer is "what Windows does", Windows is on
the next desk and can be asked.

## 2026-12-23 — a "single-user bargain" that crossed processes

Programs' GPU channels were made privileged because the TLB invalidate
the kernel sent on each one (MEM_OP) needs a privileged channel. The
comment at the top of `gpu.rs` called that a single-user system's
bargain: a program's pushbuffer could say anything a privileged channel
may, but it was the user's own program. It was not contained to the
user's own program. The fence the kernel waited on after each invalidate
sat in `KERNEL_VA`, a page mapped writable, and not privileged, in the
same channel's address space. A pushbuffer could release a big number
into it, `free` would read "invalidate finished", and the frames went
back to the allocator while the card's TLB still mapped them - a GPU
write into whatever process was given those frames next. A privileged
channel could very likely also write the desktop's shared graphics
context buffers through `CONTEXT_VA`. The design pass for GPU speed-ups
found it by asking, for every value the kernel reads back from the card,
who else can write it. Now the invalidates go on a channel of the
kernel's own, whose ring and fence no program's address space maps;
programs' channels are unprivileged; `free` waits only on the kernel's
fence; and a closed channel's page directory is invalidated before its
frames go back (that last one was missing too: a reused page-directory
frame could have served the next program the last one's translations).
The pattern: "it is only the user's own program" is a claim about
everything that program can reach, and the reach was checked in one
direction - what the kernel gives the program - and not in the other:
which of the kernel's own decisions read memory the program can write.

## 2026-12-23 — a security test that judged the refusal by its side effect

GPUSAFE, written with the fix above to prove it, said 4 of 7 on its
first hardware boot: steps 1, 4 and 5 printed WRONG because "the release
landed". In the same log the firmware had refused all three - MEM_OP
from the unprivileged channel came back as RC exception 32 (a PBDMA
method error), and both copy-engine accesses to `CONTEXT_VA` as fault
records saying FAULT_PRIV_VIOLATION, with nothing copied. The protection
worked; the test's idea of what a refusal looks like was wrong. It
judged each step by whether a semaphore release placed after the
forbidden thing landed, on the theory that a faulted channel stops. It
does not stop at once: the PBDMA reports a bad method and carries on to
the next one, and a copy-engine fault arrives after the host has already
run the release that follows the copy (only a release with
wait-for-idle - the kernel's own fence - waits for the engine). The
three steps that happened to pass did so because their faults were in
the host's own release, which does stop. Nothing on the program's side
had ever been given the real evidence: the RC events sat unread in the
firmware's queue until the kernel's next call, and no system call
exposed them. Now the kernel marks a channel lost when RC names it,
`STATUS` says why, and GPUSAFE judges each step by the exception and
fault record it expects, on the page it aimed at - and, for the writes,
by a witness page that must still be all zeros afterwards. The same
missing evidence hung VKCOMPUT.EXE for ever when its shader faulted: a
dead channel's fence never comes, and an infinite wait had nothing else
to go by. The pattern: a test of "this was refused" has to read the
thing that does the refusing, not a downstream effect whose timing
nobody measured.

## 2026-12-23 - memory instructions read their registers a cycle early

The compute work classed LDG, STG, the atomics, LDS, STS, BAR and CCTL as
plain decoupled ops, which wait four cycles after a coupled (IMAD, LOP3)
writer. NAK's sm80 table has them as DecoupledAgu: five. On the card,
every warp of a grid using shared memory faulted with "Misaligned
Address": the STS read its address one cycle before the IMAD that scaled
the thread id by four had written it, so it stored at the raw thread id.
Global accesses got away with it only because their addresses came from
IMAD.WIDE, which the scheduler already gave six cycles. The host
simulator could not see it: it models results, not latency. The class
of every new op is now taken from NAK's table line by line, not by
analogy with a neighbour.

## 2026-12-23 - a firmware call under a spun-for lock froze the machine

The lost-channel work fetched the fault record (a firmware call) inside
`notice_loss`, with CHANNELS held. A firmware call waits for its answer
with interrupts let in, so the holder could be preempted - and CHANNELS
and the firmware conversation were plain spin locks taken with `lock()`,
spun for with interrupts off by syscalls. A D3D11 program has five or
more threads on one core making GPU calls; when its channel was lost,
one took CHANNELS and the conversation, was preempted mid-call, and
another on the same core spun for CHANNELS for ever. The shell on that
core stopped, so did the log saves, and poweroff spun for the
conversation. A one-thread compute program had lost its channel the
same way an hour earlier and come through, which hid it. Now: no
firmware call with CHANNELS held; CHANNELS, the kernel channel and the
conversation are taken with `thread::hold`, which yields; poweroff
saves the log first and gives a held conversation two seconds. And
DXVK's presenter, which sleeps on a condition only a present notifies,
is woken every 100 ms by an infinite condition-variable sleep.

## 2026-12-23 - a write fence that failed open

The NVMe write fence for the Windows drive (`fence_partitioned`) started
every namespace unfenced and fenced one only if a read of block 1 worked
and said `EFI PART`. Every way that read could not prove a partition
table - the read failing, a damaged primary header with the backup
intact, an MBR-partitioned disk, a GPT laid out for another block size -
left the disk writable, and the "is this disk ours" test that gated the
NVMe self-test write was a separate decision (a MUNINN label found by a
FAT mount that also looks through MBR partitions), so the two could
disagree. Nothing wrote to the laptop's disk, because nothing in the
write paths aimed there; the fence was the one thing meant to make that
a property rather than a fact about the callers, and it was the wrong
way round. Caught by review before it shipped. Now every namespace
starts fenced and `decide_fences` unfences one only when it reads, whole,
a FAT32 volume labelled MUNINN from block 0 on 512-byte blocks with no
GPT in block 1 or the last block and no MBR entries; the internal mount
and the self-test's "ours" are read from that one decision, the
self-test writes only inside that volume, and a boot check puts every
refusal case to the decision. The lesson is the usual one for safety
code: write the default as the safe state and make the exception prove
itself, never the reverse.
## 2026-12-23 - a region handle that was the whole system's number

File mappings backed by the paging file are shared regions in the
kernel, and the handle a program got for one was the region's index in
the kernel's one table. `MapViewOfFile` passed that number to the kernel,
which looked the region up and mapped it - without asking whether the
caller had ever been given it. Any program could count upwards and map
another program's region read-write. Closing had the same hole from the
other side: `SYS_UNSHARE` dropped the region's count whether or not the
handle was in the caller's list, so a second `CloseHandle` of the same
handle took the count to zero while a view still mapped the frames. Those
pages are marked shared, so nothing freed them from under the view, and
they went to the next allocation while the program was still writing to
them. And a view took its hold after mapping, so a close racing the
mapping freed frames already mapped. The independent review found all
three, before this was pushed. It hid because every test was one
process, used its own handles, and closed once. The handle shown to a
program is now an index into that process's own table (`mappings`); a
close takes the handle out once and closes the region only then; a view
looks up and holds the region in one step under the table's lock. A
child gets a copy of its parent's table, so a number handed down on a
command line still means the same region in the child. The pattern: a
number a program hands back is a claim, and the kernel has to check the
claim against something that is that program's own, not against what
exists.

## 2026-12-23 - a checked buffer is not a buffer that stays

`readable` and `writable` walked a buffer's pages before a system call
used it, and that was taken as the end of the question. A pipe read
checks the buffer, sleeps until a writer comes, then copies in. Another
thread of the same program can free the buffer or make it read-only
meanwhile; the copy then faults in ring 0 at an address the program no
longer has, the new fault path finds nothing to resolve, and a ring 0
fault halts the machine - any program could stop it with two threads
and a pipe. Before the address-space work it could not happen, because
nothing could be freed or protected; giving programs `VirtualFree` and
`VirtualProtect` made the old check-then-use pattern a hole, and the
review found it, before this was pushed. Calls that sleep (pipe, console
and socket reads and writes, file reads and appends, address waits) now
copy through the kernel and out after, through a copy whose faulting
instruction the fault handler knows: a fault there fails the copy. Any
other ring 0 fault on a program's address that the program took away
ends that program and lets the kernel's access finish on a page of the
program's own; it never halts the machine. MEMTEST frees, and protects,
the buffer of a pipe read asleep in another thread, and the read fails
and the program goes on. The pattern: a check made before a wait is
about the moment before the wait. When a feature makes a thing
revocable, every place that checked it once has to be looked at again.

## 2026-12-23 - a weak generator under a cryptographic name

`advapi32`'s `RtlGenRandom` (exported as `SystemFunction036`) and
`CryptGenRandom` were a splitmix64 seeded from the clock and the
performance counter, and the C runtime's `rand_s` the same seeded from
the timestamp counter. All three are documented as the secure source -
the one a program makes keys, nonces and session tokens from - and
anyone who knows roughly when a program started can replay a
clock-seeded sequence. The comments said "weak, and not claimed to be
more", but the name claimed it, and the name is what callers read. A
later change put RDRAND in front of the mix and kept the mix as the
fallback, which made the weakness conditional rather than gone: on a
processor without RDRAND (QEMU's default model is one) every caller got
guessable bytes reported as success. `CoCreateGuid` was written the same
way. Now all of them, and `bcrypt`'s `BCryptGenRandom`, draw from one
file (`userland/common/hwrandom.rs`): RDRAND, then RDSEED, all-ones
words refused, and with neither a documented failure and a zeroed
buffer. APITEST checks both cases - real bytes where the processor has a
generator, a refusal with zeros where it has none. The lesson: a
fallback for a security property is a second implementation of it, and
"weaker but documented" is not an answer the caller ever sees.

## 2026-12-23 - every thread ended with 0

`ExitThread(code)` took the code and dropped it, and a thread whose
routine returned had its return value discarded the same way: both
ended with `SYS_LEAVE` and no argument, so `GetExitCodeThread` read 0
for every finished thread. Nothing checked a thread's code until
APITEST's `FreeLibraryAndExitThread(module, 7)` did, so it hid for as
long as there were threads. `SYS_LEAVE` now takes the code and stores it
where `SYS_STATUS` reads it. A value passed down to be recorded needs a
check that reads it back, or nobody notices it never arrived.

## 2026-12-23 - CreateProcessA read STARTUPINFO at 32-bit offsets

The flag that says the standard handles are given was read at offset
44 (dwYSize on x64) and the handles at 56, 64 and 72; on x64 they are
at 60 and 80, 88, 96 - the layout GetStartupInfoW in the same file
already wrote. No program in the repository passes a STARTUPINFO, so
no test could see it; a third-party program that hands its child pipes
through it got none. Found by the agent filling in Unity's imports.

## 2026-12-23 - a borrowed thread parked the borrowed process's GS

A program's `CreateProcess` lays the child out on the program's own
thread: `prepare_pe` attaches the child to that thread with
`swap_process`, writes into its address space, and swaps the program
back at the end. `install` parks a GS base in KERNEL_GS_BASE on every
switch, chosen from whatever process the thread has attached at that
moment - and with the child attached and no thread block made for it
yet, it parked nothing, leaving the block of the kernel thread that ran
before: this core's own. `swap_process` put the program back as the
thread's process but not its block, so when the layout had slept (a
disk read, a held lock) and nothing switched again before the call
returned, `swapgs` handed ring 3 the kernel's block as GS. The next
`gs:[0x30]` faulted touching kernel heap, and so did the program's
exception dispatcher, which reads the same field - "the handler itself
faulted 4 deep", in kernel32's `in_flight_push`, nearest name
`WriteFile`. The shell pipeline and the large-file check died this way
the day `CreateProcessA` started passing STARTUPINFO's handles, which
changed nothing about GS; what it changed (not confirmed) is that the
child no longer wrote to the console, so the parent no longer met it on
the serial lock after the layout - a switch that had been parking the
right block back by accident. The fault report pointed at the child,
the pipe and the new memory manager, and the audit that found it was a
check at each way back to ring 3 that the GS base about to go live is
not a kernel address: the first one to trip named the parent, leaving
`SYS_RUN`. The block is now worked out in one place
(`Thread::parked_block`), parked whatever it is - this core's block
rather than nothing when there is no program block - and parked again
by `swap_process` whenever the attachment changes. GSPIPE.EXE checks
it with the layout made to sleep at that moment every run. The lesson:
state derived from "what is attached now" has to be derived again when
the attachment is handed back, not only at the next switch.

## 2026-12-23 - inet_addr answered in host order

`inet_addr` is documented to return the address in network order: its
bytes in memory are the octets in the order they are written, so a
program can store it straight into `sin_addr`. Ours built the value with
`u32::from_be_bytes`, which is the host-order number - 127.0.0.1 came
back as 01 00 00 7F in memory - and `getaddrinfo`, its only caller in
the library, turned it round again with `to_be_bytes`, so the one path
that was exercised came out right. A program calling `inet_addr` itself
and connecting to the result would have reached 1.0.0.127. It shipped
with the first sockets (2026-12-15) and was found when
WSAAsyncGetHostByName, the second caller, laid out a HOSTENT with the
octets reversed and APITEST compared it with the address it was given.
Two wrongs that cancel along the tested path are still two wrongs; an
API that returns a value a program uses directly needs a check of the
value, not only of something built from it.

## 2026-12-23 - every locale name was en-US

`LocaleNameToLCID` returned 0x0409 for any name at all, "fr-FR" and
"no-such-locale" included, and `GetDateFormatW` and `GetTimeFormatW`
ignored the LCID they were given, along with a date that did not exist
and flags that contradicted each other. A runtime that asks "is this
locale here?" by converting a name and checking for zero was told yes
for everything, and then formatted French dates in American. Found
while adding the `Ex` forms Unity looks up: the new functions refuse a
locale this system has no data for, and the old ones now share their
engine (nls.rs) and refuse the same way. An answer that cannot be wrong
because it ignores the question is wrong for every question but one.

## 2026-12-23 - "saved" on the stick told the stick nothing

`durable()` was the one place that promised a write would survive a
power cut: after each filesystem change it called the device's `flush`.
On the stick the device is `OneBlockAtATime`, which wraps the USB disk
to give the mouse its turn between blocks - and which implemented
`read`, `write` and `read_many` and nothing else. `flush` fell through
to the trait's default, `true`, so every durable write to the stick
returned "flushed" without a command being sent; the USB disk had no
`flush` of its own either, so wrapping it properly would have changed
nothing. The NVMe disk, which does flush, is the one the boot checks
exercise, and the check for the flush is against NVMe - so the path that
mattered for the machine's own boot volume was never looked at. A
reviewer reading the wrapper found it. Both are fixed: the wrapper
forwards `flush` and `write_many`, and the USB disk sends SYNCHRONIZE
CACHE (a stick that answers "illegal request" has no cache to lose and
is said so once in the log). The lesson is class 2's: a default method
on a trait is a contract every wrapper silently signs; a wrapper that
forwards some methods and not others needs every one of them checked.

## 2026-12-23 - Unity's log would not open because seeking failed

Monsters & Memories' player exited 127, "Unable to open log file", with
nothing else said. Its C runtime (statically linked into UnityPlayer)
opens the log with `_wfsopen(path, L"w+", _SH_DENYNO)`, and in text mode
with read access it looks for a trailing Ctrl+Z by seeking to one byte
before the end - on an empty file that has to fail with
ERROR_NEGATIVE_SEEK, which it checks for by number. Here a file opened
for writing was a name kernel32 kept for appending to, the kernel had
never seen its handle, and the seek failed with ERROR_INVALID_PARAMETER;
the runtime took that as a real failure and gave up. Nothing logged a
failed file call, so the reason was found by disassembling UnityPlayer
around the message. Handles are now the kernel's and seek properly, and
every failed file call says what it was asked and what it answered in
the boot log - the next one like this will be one line to read rather
than an afternoon in a disassembler.

## 2026-12-23 - any program could write any other's files by number

The writable-file work kept the kernel's file handles as one table for
the whole machine, numbered from 3 upwards in order, and every file call
took the bare number. `close` alone was made to check who held the
handle; read, write, seek, set-length, flush, delete-on-close, duplicate
and the mapping reopen did not. So a program could read, overwrite, cut
or mark for deletion another program's open file - or the loader's open
of a program image - by trying 3, 4, 5. It was the hole the shared-memory
handles had had the same day and had just been closed for, and the
review that caught it was the coordinator's, before the branch merged.
The table was a leftover from when a handle could only read and only
the kernel's own code used most of them; making the handles writable
changed what a guessed number was worth, and the check that was added
was the one for the call that had been thought about. Each process now
has its own table, a handle is an index into it, and every file call
from a process looks the number up there and nowhere else (ERROR_INVALID_
HANDLE otherwise); the kernel's opens are in a table of their own; a
child is given entries of its own for the handles it is handed, which
keep the files open after the parent exits. FILETEST's isolation run
checks each call from a second process. The lesson: when what a handle
can do grows, every call that takes one is a new door, not only the one
being worked on.

## 2026-12-23 - four exceptions a program could raise stopped the machine

The interrupt table had gates for the faults the kernel had met - divide,
invalid opcode, general protection, page fault, double fault - and none
for four a program can raise on purpose or by accident: the debug trap
(the trap flag set with `popfq`, or the one-byte `int1`), an unmasked
x87 exception, an alignment check, and an unmasked SIMD floating-point
exception (one `ldmxcsr` away). Each arrived at a gate that was not
there, which is a double fault, and the double fault halts. So any
program could stop the machine in two instructions, which is the one
thing phase 4 says a program cannot do. Found while making
`SetThreadContext` and `RtlRestoreContext` refuse the trap flag and
reserved MXCSR bits - refusing them there closed nothing, because ring
3 can set both itself. The four now go through the fault stubs and on
to the program as SINGLE_STEP, FLOAT_INVALID_OPERATION, DATATYPE_
MISALIGNMENT and FLOAT_MULTIPLE_TRAPS, or end it. The lesson is the
`readable`/`writable` one in another shape: the faults the kernel has
seen are not the faults a program can make.

## 2026-12-23 - the exception CONTEXT carried half the registers

`seh.rs` filled a delivered CONTEXT with the sixteen general registers
and `rip`, under flags named CONTEXT_FULL with the value 0x100007 -
which is CONTROL | INTEGER | SEGMENTS; x64's CONTEXT_FULL is 0x10000B,
with FLOATING_POINT and without SEGMENTS. EFlags, the selectors, MXCSR
and the vector state were left zero, and `RtlRestoreContext` restored
neither the flags nor any vector register, so a handler that answered
EXCEPTION_CONTINUE_EXECUTION resumed the program with the dispatcher's
flags and XMM registers rather than its own, and a handler reading an
XMM register out of the CONTEXT read zero. Nothing in the repository
continued past a fault that depended on either, so no check failed.
There is now one CONTEXT layout and fill (`context.rs`), shared with
`GetThreadContext`; the delivered context carries every part, and
`RtlCaptureContext` and `RtlRestoreContext` handle all of them.

## 2026-12-24 - a stopped thread's call still ran on the frame being rewritten

The thread-context work made a thread asleep inside a system call count
as stopped, and let `SetThreadContext` write its trap frame. The system
call was still running on that same frame: `dispatch` handed it to
`serve` as `&mut Regs`, and every call read its arguments out of it -
some of them after a sleep. So a sibling thread could let a call check
that its buffer was the program's (`SYS_ENTRY`: `writable(r.r10)`),
wait for it to sleep on the disk or a lock, set R10 to a kernel address,
and have the call write its record there when it woke: an arbitrary
kernel write from ring 3, and undefined behaviour besides, since the
frame was behind a mutable reference something else was writing. The
same window let `SuspendThread` return while the call went on writing
into the frame, and let the call's answer overwrite an `Rax` that
`SetThreadContext` had just set. Found in review before the branch
merged. The design had one owner for the frame on paper - whoever held
the thread - and two in the code. Now the call runs on a copy taken
before the frame is published, the frame is touched by its thread only
after `leave_frame` has taken it back from every holder, and the answer
goes in then, unless the program's own `SetThreadContext` wrote the
registers. CTXTEST rewrites a sleeping call's arguments hundreds of
times and checks the call never notices. Two smaller holes of the same
family went with it: a thread whose process was ending left its frame
while a holder could still be writing it, and a hold count could be
raised on a slot that had just been given to another thread and stay
raised for ever.

## 2026-12-24 - a library's throw that its own runtime could not catch

Monsters & Memories' GameAssembly.dll raised its first managed exception
and Muninn reported 0xE06D7363 as caught by nobody, though the frame
seven calls out had `catch (Il2CppExceptionWrapper&)` covering the call
(read out of its FH4 tables). The library links Microsoft's C++ runtime
statically, so its own `_CxxThrowException` asks `RtlPcToFileHeader`
which image the thrown type's tables are in - and ours answered for the
program alone, a decision written for the C runtime's startup and never
revisited. Given zero, the runtime marks the throw with the "pure" magic
number, and its own `__CxxFrameHandler4` treats that as a foreign
exception and passes over every typed catch. Behind it were five more
gaps that only a runtime brought by the program could reach, because
every Microsoft-compiler test here imported its exception functions
from the shim, whose handlers run catch blocks their own way: no
consolidating unwinds (STATUS_UNWIND_CONSOLIDATE, which is how
Microsoft's runtime runs every catch block) and no STATUS_LONGJUMP in
`RtlRestoreContext`; the establisher frame reported as `rsp` for
functions with a frame register, which is wrong after `alloca` and
which the stack-cookie handler checks against; XMM6 to XMM15 never
restored by an unwind, so a catching function's caller got the
thrower's values; a chained entry lying before its parent unwound as if
inside the parent's prologue (47 such in GameAssembly), and version-2
epilogue codes counted as three slots; and handlers called in both
passes whatever their function's flags said. The new test found one
more on its first run: `GetModuleHandleExW` ignored
GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS and read the address as a name,
though its `A` twin had been fixed for DXVK. The 2026-12-22 lesson
again, one level further: a runtime the program links in is a foreign
caller even when the compiler is one we already test - EHTEST.EXE is
built /MT for that reason, and it was run on Windows first to be sure
every check it makes is one Windows passes.

## 2026-12-24 - capabilities reported for images the driver could not make

The Vulkan driver reported imageCubeArray, textureCompressionBC and
samplerAnisotropy, and its format query answered every image shape with
"one 2D level, one layer". The two disagreed with each other in a way
nothing on the driver's side noticed: DXVK reads the features, believes
them, and then asks for Unity's default textures - a 4x4 RGBA8 with
three levels, a cube, a 3D texture, a cube array - and was refused all
of them at `CheckImageSupport`. Unity crashed on its first frame. The
feature list said "refused at creation, and says so", which was true and
was the bug: a capability is a promise to the program, and a refusal
logged after the promise is not honesty, it is the crash moved later.
Building the real thing (`nvpush::image`, block-linear levels, layers
and slices as nil lays them out; texture headers and samplers decoded
back by field name against the class headers; the compiler's TEX, TLD,
TLD4, TXD, TMML and TXQ forms) turned up a second, quieter version of
the same mistake: five test programs (VKQUAD, VKHEAP, VKLIT, VKDEPTH,
VKCOMPUT) read the memory of images they had made with optimal tiling,
which Vulkan does not define, because "every image is linear here" had
been true. The day images became tiled, every one of those checks would
have read swizzled memory and failed - against a driver doing nothing
wrong. They now ask for linear tiling, which is what they were relying
on. Two small ones on the way, both caught before they cost anything:
an expected value in a header test that was itself wrong (65535 has no
bit 16; the test meant a height above 65536), and a test helper that
counted any earlier move into a register as part of a source vector.
The pattern: a shortcut in a driver leaks into everything that runs on
it; a test that depends on behaviour the API leaves undefined is a test
of the shortcut, and the capability list has to be checked against what
the creation paths actually accept, not against a comment that says the
gap is logged.

## 2026-12-24 - three texture miscompiles a test could not see

An independent review of the image work, before any boot, found what
the host tests and VKTEX would both have passed: cube directions went to
the sampler as the shader gave them, where NAK and nouveau's GL compiler
both divide by the largest magnitude first (VKTEX's cube cases were all
unit axis vectors, which are already divided); a 1D array's layer count
was taken from TXQ's third component when both reference compilers take
the second (VKTEX queried only a 2D array); and textureQueryLod refused
every arrayed image, because SPIR-V's coordinate for it has no layer and
the code popped one anyway. And a copy of one aspect of a depth-stencil
image was carried out as a copy of both. The tests I wrote checked the
cases I had thought of - each was chosen so that the thing I had built
gave a clean answer - and so they shared the blind spot of the code. The
pattern is the verifier that shares the author's head, again: VKTEX now
samples a cube with a direction that lands on a different texel unless
it is divided, and the one-aspect copies are refused by name until they
are done with the copy engine's remapping.

## 2026-12-24 - a duplicate that meant "whoever asks", and a current directory with no drive

Monsters & Memories hung for good with nothing on screen, and its log
ended in a TypeInitializationException for System.Console. Both were
answers the shim gave that no Windows gives.

`DuplicateHandle` handed back every handle it did not recognise
unchanged - right for nothing in particular, written when pipes and
files were the only handles with anything to count. One of the things
it passed through was -2, the pseudo-handle for "this thread". Its
duplicate is meant to be a real handle to the thread that made it;
-2 means whichever thread uses it. IL2CPP's Boehm collector registers
every thread by duplicating its own pseudo-handle, and stops the world
by suspending each registered thread through that handle. Every one
was -2, so the main thread's first collection - an allocation inside
`il2cpp_type_get_object`, called from UnityPlayer - suspended the main
thread itself, inside `GC_stop_world`, and nothing would ever resume
it. The hang report showed exactly that (a `suspend` call with "which"
= me), and it took naming GameAssembly's frames against the libil2cpp
and bdwgc sources to read it. The pattern is class 2's: a function that
answers "same as before" for inputs it was never designed around is a
contract silently broken for each of them.

`GetCurrentDirectoryW` said `\`. Windows always names a current
directory with its drive, and Mono's `Path.GetFullPath` reads the
second character of it to see whether that is a drive letter; on a
one-character string that is an IndexOutOfRangeException, thrown out of
`File.Exists("/system/lib/liblog.so")`, which System.Console's static
constructor calls to see whether it is on Android - and `File.Exists`
catches IOException and its kin, not that. The code pages, which looked
like the suspect, were fine: the narrow calls really do convert through
437. The shim already called the volume `C:` in `GetFullPathName` and
`GetLogicalDrives`; only this answer disagreed. The lesson: when one call
spells a thing one way, every call that names the same thing must spell
it the same way, or the program's own code finds the seam.

Two smaller ones from the same boot. The hang report labelled every
frame past the shim "after a scan", though they were unwound by their
own tables; and the scan out of the shim took the first plausible
return address, which can be a stale one from the program's earlier
calls. It now prefers a word whose call goes into the shim, and says
which it found. And forty "boot log could not be saved - the disk was
busy" lines were true: a `poweroff` typed at another session was
writing the 813 KB log at the same moment, and the save path had been
written as though one thread saved at a time. Saves now take turns, the
one under way writing again for any asked for meanwhile.

## 2026-12-24 - a handle that was its object's name

`DuplicateHandle` gave a real second handle for files and pipe ends and
handed every other handle back as the same number - events, mutexes,
semaphores, timers, threads, processes, completion ports, mappings,
sockets, the console. So "close the duplicate" closed the original, which
IL2CPP, Unity and DXVK all do. It was not one function's bug: for every
kind but files and pipes the handle *was* the object - its slot with a
mark on it - so there was nothing a second handle could be. A name opened
twice gave the same number twice; a closed thread handle went on working,
and a wait on it said the thread had finished; `SetHandleInformation`
said yes and kept nothing; the process options and DUPLICATE_CLOSE_SOURCE
were never read. The same number-is-the-object shortcut had already cost
the file and mapping handles their isolation (above); this is its other
half - not who may use a number, but how many numbers one object may
have. Each kind now has a table of handles that name objects, and each
object counts its handles.

Three more answers with the same root came out of the audit. The sound
device's handle was 0x6000_0000 - the socket mark, and exactly the first
socket's handle - so `CloseHandle` on that socket released the sound card
and `WriteFile` to any socket played it. `GetConsoleMode` said yes for any
handle, so a runtime that asks it whether it is writing to a console
(Rust's does) put a pipe's or a file's bytes on the screen; and
`NtWriteFile` sent everything that was not a file to the console.
`GetCurrentProcessId` was 1 in every process, so a handle to "this
process" named whatever kernel thread had that number.

`CreateFile("CONOUT$")` made a file of that name (53 bytes on the stick,
left there): the console's names were never looked for, so they were
taken as file names. And `GetModuleFileName` answered the command line's
first word for every module - no drive, sometimes no directory, never a
library's own file - because the loader kept no paths; psapi's version
rebuilt one by guessing (`C:\Windows\System32`, which is not here). The
kernel keeps each module's path now. The pattern under all of these is
class 2's: an answer that is right for the cases somebody was looking at
- one handle per object, standard output that is the console, a program
started from the root - written as though it were the whole contract.

## 2026-12-24 - one place, three spellings; and a prediction checked before it shipped

The Wwise sound engine stopped the game by asking for the computer's
name, and the work around it turned up the same fault three times: one
thing named in several places that did not agree. The machine's name
was written out in kernel32 (`MUNINN`), in ws2_32 (`muninn`) and in the
registry the kernel seeds (`MUNINN`), each a literal, agreeing only by
coincidence; nothing but a comment tied gethostname to GetComputerName.
The root of drive C: was `C:\` to `GetCurrentDirectory` and
`GetFullPathName` but `\` to `GetTempPath`, `GetWindowsDirectory`,
`GetSystemDirectory`, `USERPROFILE` and `TEMP` - and `\` plus a name is
`\\name`, a UNC path, which the path layer rightly refuses as
ERROR_BAD_NETPATH. So `GetSystemDirectory() + "\x.dll"` could never
have opened anything. And the thread block's ClientId still said
process 1 and thread 0, from before `GetCurrentProcessId` and
`GetCurrentThreadId` were made true; code that reads those through GS
rather than calling was told something no call said. The environment
block that `USERPROFILE` lived in had room for sixteen variables and a
Windows process starts with more than that. It is the rule from the
"current directory with no drive" entry above, missed in the places
nobody happened to be looking: when one call spells a thing one way,
every call that names it must spell it the same way, and the cheapest
way to make sure is to keep it in one place and make the rest from it.

The other half went the right way, and is written down because of how
close it came. `ReadFileEx`'s rules were reasoned out from its
documentation and from memory of how the I/O manager completes a
request, and then - before any of it was built - checked by calling
Windows 11 on the build machine. Three of the four predictions were
wrong: a read past the end is not a synchronous failure (the call
returns TRUE and the routine runs with ERROR_HANDLE_EOF); a handle
opened without FILE_FLAG_OVERLAPPED is not refused (the read happens and
no routine is ever queued); success does not clear the last error. The
same probe settled the computer-name buffer rules, the NTSTATUS order
NtQueryInformationProcess checks class, length and handle in, and every
XInput answer for an absent controller. The reasoning was careful and
still mostly wrong; the measurement took ten minutes. When the machine
the contract comes from is on the desk, ask it first.

## 2026-12-24 - texel buffers and storage images: what the old code assumed, and what review caught

DXVK refused Unity's buffer views because the driver had no texel buffers
or storage images. Building them turned up four things the existing code
had wrong, each invisible until something wrote memory from a shader:

- **The null descriptor was a real texture.** Header 0 was a 1x1 image
  over the driver's zero page - fine while descriptors were only read. A
  store through an unwritten storage descriptor would have written the
  page every null read depends on. It is now nil's null header: no level
  in view, so loads read zeros and stores and atomics land nowhere.
- **A barrier never flushed what pixel shaders stored.**
  fragmentStoresAndAtomics was reported, but the 3D engine's barrier only
  dropped texture and constant caches; only a dispatch was followed by
  INVALIDATE_SHADER_CACHES with DATA and FLUSH_DATA. Every barrier now
  sends it (NVK's FLUSH_SHADER_DATA).
- **The program header never said a shader touches memory.** Graphics
  shaders using storage buffers ran without DOES_LOAD_OR_STORE and
  DOES_GLOBAL_STORE. Setting them, as NAK does, makes the hardware run a
  storing pixel shader before the depth test - so the shader's
  EarlyFragmentTests, which the driver had never read, now has to be sent
  (SET_API_MANDATED_EARLY_Z), or a D3D [earlydepthstencil] UAV shader
  would write for fragments the depth test kills.
- **A view without its own usage list was assumed to be SAMPLED**, not
  given the image's usage - wrong for a storage-only image.

And mine, in the new code, found before any boot - three by the
independent review, not by my tests:

- OpImageWrite has no result, but the compiler recorded "word 1 is the
  type of word 2" for every instruction of three words or more not named
  as an exception - so after a store the coordinate (often a shared
  constant) carried the image's type, and any later extract or fold of it
  failed. The same was already true of the barriers. Every shader in the
  test program used its coordinate once, so nothing saw it; the test that
  catches it rewrites a shader to reuse the coordinate, and fails without
  the fix with the error the reviewer predicted.
- R10G10B10A2_UNORM was left out of storage on a misreading of nil's caps
  column (TCBASD has the S), though D3D needs it for typed UAVs.
- The limits said texel buffer offsets need 16-byte alignment while the
  views were made at any offset DXVK asked for (which is element-aligned,
  as NVK reports). Now single-texel alignment is reported and checked.
- Near miss: raising the header pool for DXVK's texel buffer views, the
  sampler pool was about to grow with it - but a sampler index has twelve
  bits in a combined handle. The pools now have separate sizes.

The pattern is the old one in a new place: a path that was only ever
read (the null header, the barrier, the header bits) looked complete
because nothing wrote through it; and tests chosen to exercise the new
instruction share the author's idea of how it is used.

## 2026-12-24 - a metric that was zero by default, and a 1x1 that looked like a window

Monsters & Memories opened a large black window and drew into a 1x1
swapchain. The readback was faithful - the kernel's window really was
1x1 when DXVK made its swapchain, and the GPU log said so - so the fault
was in what was asked. Read off UnityPlayer.dll: Unity holds the
resolution it wants within the virtual screen (`min(want,
GetSystemMetrics(SM_CXVIRTUALSCREEN))`, then at least 1), and
`GetSystemMetrics` answered 0 for every index it did not list. 1280x720
became 0x0 became 1x1. The display file promised that "the monitor, the
desktop and the metrics cannot disagree", and for the metrics it named
they could not; the virtual screen, the monitor count and the maximized
and track sizes disagreed by omission. It is class 2 again: a catch-all
`_ => 0` is an answer, given for every input nobody looked at, and zero
is a plausible-looking size. The screen's size there was also two
literals (2560x1440, and 60 Hz) - right for the laptop's resolution by
coincidence, wrong for its 165 Hz panel and wrong in the emulator, whose
screen is 1280x720. Everything now comes from one kernel question.

Three more answers hid it or made it worse. The Vulkan surface turned a
failed or empty `GetClientRect` into 1x1 with `max(1)`, so a lost window
would have looked like a tiny working one. A swapchain never went out of
date: the window was later sized to what was asked (most likely by the
second Unity path that sizes windows from the monitor's rectangle), and
the 1x1 images went on being shown in its corner, which is the black
window. And `ShowWindow` told the kernel to show an already-shown window
(the log's two "window 0 shown") and always returned 1, while
`IsWindowVisible` was true for any window at all. In the same boot the
Windows directory was `C:\` although the laptop's real Windows tree was
readable, so Unity's `GetWindowsDirectory() + "Fonts"` found nothing and
its legacy UI font had no face.

How it was found matters more than the fix: the first lead, the
readback path, was checked and was sound; the cause came from reading
the caller's arithmetic in the binary (`cmovl` against the metric, then
a floor of 1, at 0x180ef22e4), not from guessing which of a dozen calls
could produce a 1.

## 2026-12-24 - features promised over stubs, again; and one command too big for a slot

Monsters & Memories stopped at `vkCreateEvent`, a stub. The driver had
advertised synchronization2, hostQueryReset, occlusionQueryPrecise,
multiDrawIndirect and drawIndirectFirstInstance while every event, query
and indirect entry point stopped the program - and maxDrawIndirectCount
was 1, below what multiDrawIndirect itself requires. It is the
capabilities mistake of the same morning in another place: DXVK requires
those features, so they were reported to get a device, and the stub list
was where the debt was kept. A required feature is a promise the next
program collects on; the audit of every stub against what DXVK can reach
is now in the commit that implements them, and the stubs left are behind
extensions or features not reported.

Two smaller ones in the new code, both caught before a boot. The
independent review found that vkCmdCopyQueryPoolResults without WAIT or
PARTIAL built every query's render-enable and copies into one recorded
command, which a submission never cuts: past about 2,800 queries it would
have been larger than a pushbuffer slot and the submit would have
reported the device lost. Each query is now its own command. And a test
shader indexed push constants with a loop variable, which the compiler
refuses; compiling VKSYNC's shaders on the host (shader/tests/sync.rs)
caught it before the program was built, which is the reason that test
exists. The pattern for the first: a size that grows with an argument
has to be checked against the fixed sizes it lands in, not only the
common case.

## 2026-12-24 - an instruction set advertised and never enabled

The game died in Wwise on `vmovaps [rsp+0xb0], xmm6`, a VEX instruction
in a function's prologue, with 0xC000001D. The processor's CPUID said
AVX and AVX2; the kernel had set OSFXSR and nothing else, so every AVX
instruction was an invalid opcode. A program decides whether it may use
AVX from CPUID's AVX bit, OSXSAVE and XCR0 - it never asks the operating
system in any other way - and Windows always turns AVX on where the
processor has it. ARCHITECTURE.md said "there is no XSAVE and no AVX",
and the shim's `GetEnabledXStateFeatures` said 3, both truthfully; what
nobody had asked was what a compiler sitting on an AVX machine emits.
It is the morning's capabilities mistake from the other side: there a
feature was reported and not implemented, here the hardware reported it
and the kernel was the stub. `ctxtest` even asserted the 3, so the suite
defended the gap. The emulator could not have caught it either: QEMU's
default CPU model has no XSAVE, so the suite ran on a processor unlike
the laptop in exactly this respect. It now runs with `-cpu host`, and
`cpu=qemu64` runs the fallback.

Three smaller ones in the fix, all found by the independent review
before a boot. The boot processor published "XSAVE mode" before it had
set CR4.OSXSAVE, a window in which any save would have been an invalid
opcode in ring 0 - nothing ran there, but nothing stopped it. Every core
re-read CPUID.0xD and could narrow the global mask after earlier cores
had loaded the wider one, which would lose upper halves on some cores
and fault restoring on others; only the boot processor decides now, and
a core that does not end up with its XCR0 stops the boot. And the
kernel took any 24 bytes after a CONTEXT flagged XSTATE as a CONTEXT_EX
- an address to write 320 bytes to - while the shim checked the same
structure properly: two readers of one format, one strict and one not,
in the same change that made every exception's CONTEXT say XSTATE -
which programs copy with `*ContextRecord`, extension left behind.
The kernel makes the shim's checks now. And under WHPX,
CPUID.0xD.0:EBX reports 576 with AVX enabled - the size for x87 and SSE
alone - so a save area sized from it would have been too small; nothing
here sizes anything by it.

## 2026-12-24: the vertex ID's base, and an engine's wait taken for the host's

Two wrong beliefs about the card, both in the driver since it first drew,
both shown by VKSYNC on the laptop.

The shader compiler said the vertex ID attribute "already includes the
draw's first vertex", and the driver set SET_VERTEX_ID_BASE to 0 for a
vertex array. It does not include it: the ID is the base plus the vertex's
place in the draw from zero. Every non-indexed draw with a first vertex
past 0 - direct or indirect - read the wrong gl_VertexIndex; VKSYNC's
cells all landed in column 0, in their own draw-index colours, which is
what settled it. Nothing before had a first vertex other than 0, so every
test passed over it, and DXVK's ordinary Draw(count, startVertex) has had
it the whole time. The indexed path was right only because its base is the
vertex offset. The base is now the first vertex for an array.

And `wait_for_idle` sent the 3D engine's WAIT_FOR_IDLE before every copy
engine operation, on the belief that it ordered the copy after the draws
and grids before it. It stalls the 3D engine; the host goes on handing the
copy engine its methods. An indirect draw whose arguments a compute shader
had just written was patched from memory the grid had not finished
writing, and drew nothing. The host's own wait - SET_REFERENCE on the 3D
subchannel, NVK's pre-Hopper host WFI - follows it now. Every copy after a
draw had the same race; the texture and storage tests passed because their
copies were far enough behind.

## 2026-12-24: a symptom fixed where the gap was in plain sight

The laptop booted twice to a bare prompt with the stick unmounted: a USB 3
link that finished training after the kernel's one look at the ports. The
kernel looks at USB once, at boot, and never again - and that was seen and
written down the first time ("a hot-plug gap worth fixing later") and then
not fixed. What was fixed instead was the timing of that one look: wait
longer for a link in Polling. One more boot showed it was not enough, and
that a few ports sit in Polling with nothing on them, so every boot paid
the wait as well. A missed stick ends the boot with nothing saved, which is
the worst way one can end - a gap with that cost is not a later. Now the
ports are looked at again (`usb::rescan`), a late stick is mounted
(`vfs::mount_new_sticks`), and the autorun waits for one before it gives up.

## 2026-12-24: a layer nobody wrote, a viewport nobody programmed, and gl_PerVertex read by position

Monsters & Memories died in DXVK's own meta pipeline: a vertex shader
writing gl_Layer, which the compiler refused, while the driver reported
geometryShader (DXVK requires it) over a compiler that refused every
geometry shader, and maxFramebufferLayers 1 while "layered rendering -
the first layer is drawn" was the whole of layered rendering. Building
the real thing (the layer and viewport index written at 0x64 and 0x68,
every layer of a pass bound and cleared, SET_RT_LAYER from the shader,
geometry shaders with ISBERD, OUT and their program header) turned up
three things already wrong and one of mine, the last two found by the
independent review, not by my tests:

- **Attribute stores ignored alignment.** Output words were merged into
  one store up to the next 16-byte boundary from wherever the run began,
  so the layer at 0x64 beside the viewport index and point size would
  have been one three-word store from an address that is not 16-aligned.
  NAK stores four (or three) only from a 16-byte boundary, two from an
  8-byte one, else one. Nothing had stored below the position before.
- **gl_PerVertex was read by member number.** A member with no BuiltIn
  decoration was taken as the BuiltIn its index named, so member 0 of
  any block was the position - a geometry shader's `in VS_OUT { vec4
  color; } gs_in[]` would have read every vertex's position as its
  colour. Now a member must say which built-in it is, and a block of
  the shader's own varyings is refused by name.
- **An access chain's second index into gl_Position was dropped.**
  `gl_Position.y = -gl_Position.y` is one chain with two indices; the
  compiler took the whole position, and negated and stored all four
  words. Vertex shaders have had this since the first; the geometry
  stage inherited it.
- **Mine: shaderOutputViewportIndex reported over one viewport.** The
  compiler writes the viewport index, but only the first viewport and
  scissor are ever programmed, so an index of 1 would have drawn with
  state nobody set. It is the morning's capabilities mistake for the
  fourth time today: a feature is reported when what it promises works,
  not when its first half does. It is not reported until viewports past
  the first are.

And a test of mine that did not test: the check for the gl_Position.y
fix passed on the unfixed compiler too, because it only looked for the
negation, not for the other three words left alone. Each new test of a
fix is now run against the code before the fix, and must fail there.

## 2026-12-24: trust taken from the wrong evidence, three ways, and a clock that was honest at the wrong layer

Building crypt32's chain engine (the part of Windows Unity's TLS asks
whether to believe a server), four things went wrong, each worth the
lesson more than the fix.

A trusted root was recognised by its name and public key, so that a
cross-signed copy of a root would count as the root. An independent
review found what that meant at the start of a chain: a certificate an
attacker wrote with a root's name and public key, signed by any key at
all, was taken for the root itself - its signature was never checked,
because roots are not checked, and its subject-alternative names were
then read as gospel. Identity was inferred from two fields that are
public, instead of from the one thing that cannot be copied, a
signature. Roots now match byte for byte, and the real root is tried as
the forgery's issuer, where the signature fails.

Signatures over SHA-1 were reported "weak" and never computed - weak
being a flag a caller may choose to ignore. With that flag, a SHA-1
certificate with a rubbish signature passed. "We do not do this
arithmetic" was reported as "this arithmetic came out weak". Not
computed now means not verified, which no flag overrides.

The store properties Windows uses to cut a root off for some purposes
(127, 122: lists of purposes taken away) were decoded with the same
helper as the one that lists purposes allowed (9), which reads an
unreadable list as empty. Empty is the safe reading of an allow list
and the unsafe reading of a deny list: an unreadable restriction
restricted nothing. The same helper served opposite polarities.

The test certificates were checked against Windows' own crypt32 as a
reference (tools/tlstest/winref.py), and the first comparison disagreed
on half the cases in ways that made no sense - an untrusted root
trusted, a chain with no issuer finding one. Windows was right: it finds
an issuer by key as well as by name, and the test set had several
authorities sharing one key, so Windows built paths the test never
meant. A reference comparison is only as good as the independence of
its inputs; every authority has its own key now, and the two agree on
every case Windows can run.

And every certificate in the world was "not yet valid" on the first
run in the emulator, because GetSystemTimeAsFileTime reported time
since boot counted from 1970 - deliberately, "honestly wrong about the
date rather than dishonestly right", written when the kernel had no
clock to offer. The kernel has had a battery-backed clock since; the
shim never asked it. A decision documented as honest stays honest only
while the fact behind it does - the comment was true when written and
quietly became the reason the date was wrong.

## 2026-12-24: blending promised and never done, and an output layout argued from location 0

Monsters & Memories ran for minutes into a black window. Two of the
reasons were in the driver's capability list again: independentBlend and
dualSrcBlend were reported (DXVK requires them) while the driver did no
blending at all - a pipeline that blended logged "draws overwrite" once
and drew opaque - and maxColorAttachments was 1, so HDRP's G-buffer
pipelines, four or more targets, were refused or drew only the first.
It is the morning's mistake a fifth time in one day: a required feature
reported to get a device, the debt kept in a log line.

Building the real thing turned up one older mistake that every test had
been blind to. The compiler left a pixel shader's output at register
4 * location + component, and its header named the same bits. That is
NAK's layout only while every location below the highest is written:
NAK (copy_fs_outputs_nv) packs the outputs a vec4 per *written* target,
and the hardware reads them that way, so a shader writing locations 0
and 2 has location 2 in R4..R7, not R8..R11. Every shader the driver had
compiled wrote location 0 alone, where the two rules agree - the layout
was argued from the one case it had, which is the unwinder of 12-22 and
the vertex ID base of this afternoon in a third place. tests/outputs.rs
now runs the code and checks the registers for a gap, a lone location 2
and a dual-source pair; four of its tests fail on the old mapping.

Smaller ones, all caught before a boot. Eight colour targets and their
blend state made each draw's description eight times larger, and the
driver's draw function went past a page of stack - the link failed on
__chkstk, which the driver does not have. The frame was measured from
the disassembly (3,832 bytes after the first fix, 3,160 before the
change) rather than guessed at, and the vertex streams moved to the
heap. And the independent review found three things my tests did not:
the colour blend and multisample state read through pointers Vulkan says
may be anything when rasterization is discarded, the compression word
left to the reset value for targets past the first (which nothing had
ever bound), and a "cannot blend" log that fired for attachments with no
format at all. The pattern of the first is the old one about reading
what a structure says without asking whether it means anything in this
case.

None of this has run on the card yet: VKBLEND is in the autorun with
the bytes every target should hold, and the first boot will say.

## 2026-12-24: limits that were a table, outputs at the wrong registers, and a modifier carried into integer code

Working through what stopped Monsters & Memories' shaders (the compiler
gaps of the first real boot) turned up three older mistakes, each of the
kind this file keeps meeting.

**Limits read off a table instead of off the machinery.** Uniform
buffers were each given a constant buffer slot, and the reported limit
was the slot count: eleven a stage - below Vulkan's minimum of twelve,
which nothing checked - and for a compute grid, whose QMD binds eight
slots of which five are taken, really three. DXVK's compute shaders bind
more, and every one past the third was refused with "binding N is not in
the pipeline layout", which was not what was wrong: the binding was in
the layout; there was no slot to put it in. Inline uniform blocks were
reported supported and never written. The limit a driver reports is a
claim about every path that consumes it; this one was a number copied
from one of them. Uniform buffers past the slots are read by address now,
and the limits are what the set memory holds.

**A register layout nobody had compared.** A pixel shader's outputs went
to register 4 * location + component. The hardware (NAK's
copy_fs_outputs_nv) takes four registers per written target, packed - a
shader writing only location 1 has it in R0..R3. Every test shader wrote
location 0, where the two rules agree, so nothing showed it; reading NAK
to place the depth output found it. The same lesson as the 128-bit LDC: a
layout that is a fact about the hardware gets read from where the
reference compiler decides it, not inferred from the one case that runs.

**A modifier that changes meaning between domains.** OpFNegate is kept
as a negation modifier on the value, free on float ALU sources. An
OpBitcast of the same width passed it on unchanged, so integer code got
a MOV with the negation bit set (MOV takes none) or an IMAD whose
negation is two's complement - in both, bits other than the float's
with its sign flipped. It was there before this work; the new division,
negation, switch and unpack paths were four more ways in, and the
independent review found it by writing a shader nobody had, bitcast of
-x into integer arithmetic. The same review found that a run-time index
into a local made every comparison before any select and ran out of the
seven predicates at eight elements - the test used three.

**And one thing not found.** The GPU fault of that boot ("Illegal
Instruction Encoding", one warp, no PC in the report) was narrowed to
the shaders first run on the card in that boot, and every instruction in
them was compared with NAK's encoder field by field without a mismatch.
The cause is not established; see the report of that work. Written here
so the next fault of the kind does not start from "probably an
encoding": the fault report carried no PC, and that - not more reading -
is what would have settled it.

## 2026-12-25: a register mask read as a PC, a reference read at the wrong layer, and the wrong shader suspected

The shader fault that stopped Monsters & Memories twice ("Illegal
Instruction Encoding", GPC 0 TPC 2 SM 1, warp 0x2c) had been chased for a
day without the one fact that settles a fault like it: where the warp was.

**A message read as if it held a PC.** The firmware's "Graphics
Exception: ESR 0x5057b0=0x2c0009 0x5057b4=0x0 0x5057a8=0xc81eb60
0x5057ac=0x1174" was taken to be warp ESR, report mask, PC and PC_HI. The
last two are the warp and global *report masks* (SM base + 0x728 and
0x72c in nvgpu's hw_gr_ga10b.h; the PC is at 0x738 and 0x73c), and the
values say so: 0xc81eb60 is exactly the sum of the warp-error report bits,
0x1174 of the global ones. The message has never carried a PC - NVIDIA's
own driver prints the same string. Register addresses in a message are
read against the register list, not against what the reader hoped to
find. The kernel now asks for the PC (the firmware's SM error state
through a debugger object made after the RC, and the SM's PC registers
read when the message comes), places it in the code the driver
registers, and GPUSAFE step 8 proves the capture with an instruction
that cannot decode at a known address.

**"Every encoding matches NAK" was the wrong check.** The previous
session compared the suspect shaders' encodings with NAK's encoder field
by field and found no mismatch. True, and beside the point: NAK's encoder
will write LOP3 with an immediate third source (form 2) if asked; its
legalizer never asks - OpLop3::legalize forces the third source into a
register, while FFMA, IMAD, IADD3, SHF and LEA may keep an immediate
there. Our bitfield insert put its mask in LOP3's third source. It is the
LDC.128 mistake of 12-22 again, one layer over: which forms exist is a
fact of the legalizer, not of the encoder or of an operand enum.

**The wrong pipeline was suspected.** The previous narrowing named
DXVK's meta-blit shaders; laid side by side, the two faulting boots have
one new pipeline in common right before the fault - HDRP's full-screen
pass (a vertex shader with the LOP3 form 2, and a pixel shader with
BREV and three other forms the card had not run before, all of which NAK
does emit). A narrowing done on one boot is a list of candidates; the
second boot is what intersects it.

What is not established: no PC has been captured yet, so LOP3 form 2 is
the prime suspect by elimination and by the reference compiler's rule,
not by observation. The fix (the constant moved to the second source, or
into a register) and its tests stand either way; GPUSAFE step 9 runs that
exact LOP3 at a known place on the next boot and will say whether the
card refuses it - and if the game still faults, the kernel's log will now
name the instruction.

## 2026-12-25: graphics shaders' register count left out the two the hardware keeps

On Volta and later every thread loses two registers to its program
counter, so the count given to the card is the highest register used
plus one plus two. NAK adds the two for every stage (hw_reserved_gprs);
we added them for compute only, and gave vertex, geometry and pixel
shaders highest + 1 with a floor of 24. Every shader the card ran stayed
at R21 or below, inside the floor's slack, until M&M's first to reach
R23: sixteen SMs stopped with "register out of range" and the channel
was lost. The rule now lives in one function for all stages, the
allocator never hands out R253/R254, and the corpus test checks every
shader's count against the registers its code writes - a check that
fails under the old rule. Same shape as the LOP3 entry: a hardware rule
the reference compiler states was applied in one place and not the
other.

The PC capture from 12-24 did its job on its first boot: GPUSAFE's
step 9 shows the card refusing the LOP3 form (so that fix was right),
and the game's fault came back as one instruction at one address.

## 2026-12-25: a file written to the stick a sector at a time, with the volume table held

The stick's driver could take 64 KiB a command (`write_many`, used for
reads of the GPU firmware), but the FAT driver wrote file data one
sector per command and linked each new cluster with four more. The
boot log, saved every 30 s while a program runs, grew to 3.5 MB under
M&M: 7,864 commands, over a minute on the 64 GB stick, all of it with
the volume table locked - so M&M's file reads from the Windows drive
waited the minute out and the window sat black. It read as a stall in
the game. Now data goes in runs and the chain's table entries in one
batch per table sector: 128 commands for the same file, counted by a
fatcheck test. The fast path existed and was used on the read side
only; the write side was never measured at the sizes it now sees.

## 2026-12-25: a barrier test where nobody waited, and a cause announced before the card agreed

M&M's light-binning pass reads a count over a barrier, got garbage, and
ran its loop to index 7,224 of a 128-entry array - the "address out of
range" that took the channel down. It took three boots and a diagnostic
to see because the one barrier test on hardware (VKCOMPUTE step 3) had
every thread do equal work: no warp ever had to wait for another, and a
barrier that does not hold passed it. A test of a synchronisation
primitive has to make somebody wait. Steps 7-9 do (one warp 4,096 loads
late): 7 and 8 fail on the card, 9 - a MEMBAR.GPU before the barrier -
passes.

Then the second mistake. NAK gives the yield hint (bit 109) to BAR as
well as BSYNC, ours gave it to BSYNC only, and I told Sean that was the
cause before the card had run it. It was not: with the hint, steps 7 and
8 failed exactly as before. The hint stays (it is NAK's rule), but a
difference from the reference is a candidate, not a cause, until the
test that failed passes. Steps 10-12 now split what is left: the
barrier holding but the late store still in flight, a CTA-scope MEMBAR,
and BAR's bit 80, which NVIDIA's compiler sets and NAK does not.

What the card then said, steps 10-23: the barrier holds - a read a few
instructions after it is right (21, 22) - but an LDS the cycle after it
is not (7, 20, 23), whatever its encoding. The scheduler gave BAR and
MEMBAR one cycle; NAK gives them six (exec_latency on SM80) and a NOP
of two after, as NVIDIA's compiler does. That is now in, with a test;
and on the next boot (e14eccf) VKCOMPUTE went 23 of 23 and M&M's light
pass stopped running off the end of shared memory - that was the cause.
The latency table had been carried over from NAK for what reads and
writes registers, and not for what has latency of its own.


## 2026-12-25: a gigabyte that never gave anything back

Monsters & Memories ran a hundred seconds on the card, its first frames
drawn, and then DXVK asked for 96 MiB with 944 MiB allocated and 808 in
use, the kernel said "out of memory", and Unity crashed on the null
buffer. The machine had fifteen gigabytes. What ran out was a program's
card window: a gigabyte, sized when the largest user was a triangle, and
handed out by a bump whose comment gave its reason - "a freed address
is never a live one". That reason had already been answered by `free`
itself, which clears the entries and waits for the card's TLB to be
told before a frame goes back; the bump kept protecting against a
hazard the free path had closed, and every freed range was lost for the
life of the program. Neither number was wrong when written. Both were
left standing after what they were sized for had changed, and the
driver reported the same gigabyte as its heap, so DXVK planned for
exactly the wall it then hit. A limit has to say what it is the limit
of, and be read again when that changes.

Reading the path to change it found two old bugs in the refusals. A
program mapping that failed part way gave its frames back with the
pages it had mapped still pointing at them; and a card mapping whose
tables did not write out gave its frames back without the card being
told, the entries possibly already in the copy the card reads. Neither
is known to have happened. Both now take back what they entered, tell
the card, and only then free - the order `free` always had - and keep
the frames if the card cannot be told. Error paths are read less often
than the path that works; they are where the rules the working path
follows get left out.

## 2026-12-25: a screenshot that panicked the kernel

The screenshot capture copied a frame with an allocation that may fail,
then, writing it, built the file in a second buffer with one that may
not. At 640x480 nobody noticed. M&M's first 2560x1440 frame needed two
fourteen-megabyte buffers at once in the kernel's heap; the second did
not fit and the kernel panicked mid-game. A diagnostic took the machine
down. The first version had also spent the whole boot's budget on the
test programs, overwriting its own files, so it never reached the one
program it was built for. Now one buffer, header first, reserved with
try_reserve; no room means no picture and a line in the log. Anything
the kernel allocates on behalf of a program's data - whose size the
program sets - has to be able to fail.

The scheduler kept one read scoreboard per register. Two LDCs indexed by
R13 each took one; the second replaced the first in the table, so the
MOV that next wrote R13 waited only for the second. The first, still to
read its index, read the MOV's 0x6a and made an LDC.64 at an odd
address - HDRP's first frame faulted "Misaligned Address". NAK's rule
was right in needs_read_scoreboard and lost in the bookkeeping. A table
keyed by register holds every pending reader, not the latest one.

The frame capture and the shader dumps, both tools for chasing M&M's
black frames, stayed on for HDRPTest. The capture held the render
thread for over a minute writing a frame's images to the stick and the
window stayed blank; the dumps cost 0.6 s a shader, 79 seconds of the
start. A hunting tool is switched off when the hunt ends.

The register allocator's sweep scanned every value it had ever placed
before each instruction: quadratic, unseen on test shaders, seven
seconds on one of HDRP's twelve-thousand-instruction ones and 94 of the
start. Now a queue by last use. Speed has to be measured on the real
program's shaders, not the small ones the tests carry.

## 2026-12-27: a third image that stopped the boot

Three swapchain images a window instead of two, for presents that do not
wait. The card's address space was checked for room; the memory the
images come from was not. Each is 22 MiB at the laptop's size, all of
them came out of the kernel's fixed 256 MiB heap, and the heap was
already nearly full of screens. The last did not fit and an assert
panicked before the desktop. The suite passed twice, the review agent
passed it, and none of it could have seen this: QEMU has no card, so the
desktop's surfaces are never carved there. A bigger constant is a bigger
allocation - find where it comes from and how much is left. Screen-sized
surfaces are frames of their own now and may fail; the suite carves one
at the laptop's size.

## 2026-12-28: a fix that was never checked against the next boot

The entry of 12/24 says why VKSYNC's indirect draw with card-written
arguments drew nothing: the copy engine did not wait for the grid. The
host wait it added is right to have, and it did not fix the draw - the
same line has read WRONG in every boot log since, and nobody read it
back. A cause is not found until the check it explains passes on the
card; until then it is a guess with a commit.

The test had also never been run anywhere but on the driver it tests.
Made to run on Windows it passed whole on NVIDIA's driver on this same
card, which settled in a minute that the test and its shaders are right.
Every VK test can be proved that way before the laptop boots for it.

## 2026-12-28: one buffer loaded as two sizes

A direct draw's parameters - first vertex, first instance, draw index -
were loaded through push constants' 512-byte selector and bound at 256.
A comment said the binding took the selector's size and so selected again
at 256 before binding; nobody asked what the load took. The card keeps
the old values for draws still running only in the buffer it takes the
load to be for, so a direct draw changed the parameters under the draw
before it. That is what VKSYNC's line had said since 12/24: the draw lost
was the one a direct draw followed, not the one the card had written.
Blaming the feature the test was named after cost four days; what comes
*after* the failing case is as much a part of it as what comes before.
The next boot, 269fa16, says it is right: every line of VKSYNC on the
card, exit 0, the first time since 12/24.

## 2026-12-28: sixteen cores that never stopped

Every core had a loop at its bottom that looked for work, and nothing
ever told it to stop looking. An empty desktop drew 26 watts, the
processor sat at 95 degrees, and the card, on the same cooler, slowed
itself down for it. The loop did not give way either: a woken thread
waited for the timer to take the core from it, and a busy one shared the
core with it. It was written for a test at boot, kept running after it,
and was found only when something first counted the watts. What a machine
does when it has nothing to do is work like any other, and nobody had
looked at it.

Taking the loop out of the round took out something nobody had written
down: it was the one thing on the core that always ran with interrupts
on. Two threads polling in turn inside system calls then kept them off
for good. The suite passed; the agent that read the change found it, and
the check written for it failed on every shootdown with the fix taken
out. Before removing a thing for what it costs, ask what else it does.

## 2026-12-28: a line in the log for two days

"A TLB shootdown went unanswered: 14 of 15 cores replied." Up to six
times a boot since 12/27, always one core short, always beside two calls
to `VirtualFree` that had each taken 508 ms - and I read those logs for
frame rates and said nothing of it. Two cores were telling each other at
once: one held the right to ask, the other waited for that right with
interrupts off, and so could not answer. After half a second the first
went on without it, which is a page given away that another core could
still reach. The comment above the wait said why giving up would be
wrong, and the code below it gave up. A line that says memory may be
corrupt is not a warning to come back to. Now any core that waits for a
lock answers as it waits, a request has a number, and the two checks fail
without that.

The agent that read the fix found the worse one next to it, older and
silent: the right to ask was taken by threads the timer could stop, and a
system call on the same core would then have waited for it for ever.

## 2026-12-28: turbo, unmeasured

`fan turbo` handed the controller ASUS's own turbo curve and called that
what Windows does. Under it the card's fan went from 8000 turns to 4600
with the card at 87 degrees. The firmware sets a bit as it takes a curve,
which puts both fans on the tables and off the controller's judgement;
the bit was in the test, as "has the controller follow them", and I did
not ask what it had followed before. Nothing had measured the fans under
load before the change. The next boot compared them in one run: 83
frames a second on the controller's own judgement, 66 on the curve, 81
once it was taken back. Measure first, then change, then measure.

## 2026-12-28: committed on a suite that had not run

"Completed, exit code 0" was the code of the last command in the line,
a grep, and the commit was chained after the look at the verdict instead
of behind it. The suite had stopped before it built anything. Not pushed,
and run again in full before it was. A commit waits for the verdict to be
read.

What stopped it: DXVK's tarball, right for six days, no longer matched
its hash, and fetch.py deleted it - so whether the file had changed or a
read had gone wrong can never be known. The drive was fenced for the
whole of the boot between, both repositories and 889 packages with known
hashes were intact. A thing that fails a check is evidence; it is kept
now.

## 2026-12-28: compression called right without looking at a picture

HDRPTest ran compressed, 101 frames a second, and VKPRESS said every texel
was right, so compression was reported as working and left on. The
screenshots of that same run, on disk, had black tiles and smears across
the sky. Sean saw them on the next boot. A frame rate says nothing about
what is in the frame: the pictures are looked at every boot, before the
numbers are reported.

## 2026-12-28: a test and its subject wrong together

kernel32 took attribute 0x30003 for a thread's ideal processor, and so did
the two tests of it. It is 0x30005; 0x30003 is a set of cores, of which
kernel32 then read the third byte as a core's number. The tests passed for
as long as they were only run here. Running one on Windows found it in a
second.

## 2026-12-28: "which this kernel has always left alone"

Said of the region the firmware keeps its compression tags in, in the
header of compression.rs, and not looked at. The picture on the screen is
in that region: the boot log prints both addresses, sixty lines of it
apart. It cost a day of looking for a fault in the images, and the card's
slow speed was blamed for lines that were this. A claim that memory is
free is checked against everything that lives in it.

## 2026-12-28: a check that said no, printed and passed

Moving the desktop to its own memory ended by clearing the old picture. The
code read a word back, printed it - a pixel of the wallpaper, not zero - and
said the step went well. The clearing had gone through a window address that
nothing maps, which the same boot log says a few thousand lines earlier, and
the next four programs all lost the card. A value that is read back is
compared, and the step fails on it.

## 2026-12-29: a thread that was started and never was

The net keeper takes frames off the card while no program is asking, and
was written for a lookup that failed minutes after the boot. It was
started when the network got its address, which is before this core has
any threads. `spawn` said nothing, the flag beside it said "started", and
no boot ever had one. Every program so far waited inside a call that
asked the card itself, so nothing showed it until one waited on a
completion port. What cannot be done is said by whoever could not do it,
and "done" is written down after.

## 2026-12-29: the desktop's limit taken for the window's

The desktop does not let a pane be dragged smaller than 320 by 200, and
user32 gave that as the smallest a window may be. Nothing used it at
creation, so it did no harm. The new window core applied it there, as
Windows applies its own, and a program that asked for 256 by 160 was given
320 by 200. The quick checks passed; only the full suite, which starts a
program that measures its window, said so.

## 2026-12-29: a test whose child failed, and passed

PIPETEST gives a pipe to a child and waits for it. When pipes learned to
go only to a child they are marked for, the test did not mark its own, so
the child could read nothing, said so, and exited with 1. The parent
waited, said "the child is done" and passed, for days. It looks at the
child's code now. A test in two programs has two results.

## 2026-12-29: odd events

Handles counted 1, 2, 3 here. On Windows they are multiples of four, and
the lowest bit of an event's in an OVERLAPPED means that no completion
port is to be told. So every other event lost its packets and set its
neighbour instead. Two people found it on one day, reading for something
else. A number handed to programs keeps every property the real one has,
used here yet or not.

## 2026-12-29: two suites, one set of ports

Three HTTPS checks failed on a change that touched only drawing. Another
worktree's suite was running, and both had test servers on port 47443:
SO_REUSEADDR on Windows lets a second program listen on a port the first
still has. The guest was given the other suite's certificates, signed by
an authority it had never heard of, and refused them, which was right. The
servers hold their ports alone now, and the second suite waits.

## 2026-12-29: what the drawing comparison did not see

- The harness that held gdi32 to Windows had a stand-in for the kernel
  whose glyphs were as tall as their cell. The kernel's leave out the gap
  between lines, so text drew nothing on Muninn while every comparison
  passed. A stand-in hides exactly what it assumes.
- A link that fails leaves the old program there, and that one said "all 0
  checks passed". A pass of nothing is not a pass.
- gditest gave a bitmap's handle where a context belongs, for months. Every
  handle was an address then, and any would do.

## 2026-12-29: a push that never ended

The 16-byte exchange under the lock-free lists keeps rbx for itself, and
the compiler, told nothing about it, put the "did it work" byte in bl. The
next line wrote over it. A push that had worked was done again, forever,
with the entry linked to itself, whenever the caller's rbx ended in a zero
byte. Its test had passed for months on what rbx happened to hold. Assembly
that borrows a register names every other one it uses, and its test sets
the borrowed one to the worst value.

## 2026-12-29: a library that stopped by turning

msvcrt's `_spawnve` looked for the last open descriptor from the longest
record there may be, 7281, in a table of 2048, and panicked. Every library
but two had a panic handler that spun for ever, so nothing was said: a
pipeline gave no answer, and a check three further on seemed to hang the
kernel. An hour went on looking for a deadlock. They stop on an illegal
instruction now, and the kernel's report names the library and the place.
APITEST and DLLTEST had passed: neither starts a program through a C
runtime. What a change touches decides which programs are to be run, not
which are quickest.

## 2026-12-29: waits that leaned on being woken for nothing

A wait on what the kernel keeps came back to its program every tenth of a
second to look again. When it was made to stay in the kernel, a thread sent
elsewhere with SetThreadContext while it waited never went: it had only
ever gone by the next needless return. The opposite had shown just before,
the same day: a program that came back to look found its handle closed by
another and the wait failed. A second look put in as a precaution hides
what depends on it. When one is taken out, ask who else was living off it.

## 2026-12-29: two runs ended for frozen ones

A test run's log stood still and the run was ended as frozen, twice in ten
minutes. The first was near its end: that log is written in blocks. The
second had sat for three and a half minutes in the clock's calibration and
had just come out of it. What settled it was in the log all along, the time
the run began beside the time the guest read off its clock, and that was
the bug: a measurement that failed after seven seconds in every emulator
boot, and said nothing. Standing still is a reason to measure, not to end.
A measurement that fails says so.

## 2026-12-29: one question with two things changed

Windows was asked how long a sound buffer it gives, for a dozen rates, and
the answers were written down as facts. The test written from them failed
on Windows itself: the questions had left out the flag every real program
sets with the other, and with it each buffer is 52 frames longer. "Any
number of channels will do" was true only of the long form of a format.
What was asked, flags and all, belongs beside the answer, and the test is
run on Windows before anything is built to it.

## 2026-12-29: a handle that grew a number

The file called `audio` had one handle. With a mixer there may be many, so
the kernel put each stream's number in it, and kernel32 went on comparing
with the one. The check at boot passed, since it is in the kernel; BEEP
could open the device and not write to it. A check on one side of a
boundary says nothing about the boundary.

## 2026-12-29: a sound nobody heard

The check at boot plays two streams, muted, and closed them. The chip was
to stop by itself two seconds later, in an interrupt - and right after the
check the boot goes on with interrupts off, so it went round the last
80 ms until they came back. Every check passed. The file the emulator
writes of what was played had it in the first line. What starts a device
stops it, and what a device did is looked at where it comes out.

## 2026-12-29: printed, and not compared

The tool that looks at what was played printed the peak of each sound and
judged only the tones, a tenth of a second at a time, without the ends. A
tone that was to be 0.119 had begun at 0.393 in every run: the volume,
turned down just before, slid there from the old one. The number stood in
the output each time and the line under it said all was well. A tool that
can tell what is wrong from what it prints has to say so.

## 2026-12-29: the clock that every tenth boot had wrong

A new check, that sound events come 10 ms apart, failed in the suite and
never in a run of its own. Two causes, and neither was the sound. Windows
gives a silent program behind other windows coarse timers, and the
suite's emulator has a window where the other tool's has none. And in one
boot of ten the processor's clock had been measured too fast, by up to
60 %. That number had been in the first lines of every log for months. A
check of time that fails now and then is measuring something, and "the PC
was busy" is a guess until it is shown.

The repair was then a guess as well. "The smallest of three windows, and
all three were stretched", so it measured up to thirty until two agreed.
There had never been three: in the emulator every window after the first
waited seven seconds for a pin that does not fall there before a count is
loaded, and gave up. Thirty of them stood for minutes at the start of each
boot, and the next one still came out at 4.5 GHz. What the three windows
had measured was one line of output away.

## 2026-12-29: the loader was careful, and the prompt in front of it was not

Programs have been read where they lie for a while, a megabyte at a time,
because one can be larger than the kernel's heap. The prompt still read
the whole file first, to see from its first four bytes which loader it
was for, and threw it away. In the emulator, minutes into a boot, the
heap had room for a browser of 227 MB. On the laptop, after a game had
run, it had not, and the machine stopped where it should have said no.
Two lessons in one line of code. A rule kept in one place is not kept
until everything on the way there has been looked at. And a size that
comes from a file or a program is asked for in a way that can be refused.

## 2026-12-29: a limit that was read off a neighbour

winmm refused a timer period over 1,000,000 ms and counted every one up
to a second. The million is what `timeGetDevCaps` reports, and it was
taken for what `timeBeginPeriod` checks. Windows, asked, takes any period
at all but 0 and counts only 1 to 15, the ones shorter than its own tick:
ending a period of 16 that was never begun is no error there. The test
asked 1 and 0 and nothing between. A limit one function reports is not
another function's rule until that one is asked.

## 2026-12-29: two port numbers, and an emulator nobody listened to

console.py gave the emulator ports 4555 and 4556. Windows sets ranges of
ports aside at each start, a different set each time, and today's held
both. The emulator said so in one line and ended; its output went
nowhere, and the tool tried the port for three and a half minutes and
then blamed the guest. An empty log from a run that built is the tool
failing, not the test. The ports are asked of the system now, and what
the emulator says is kept and shown when it does not answer.

## 2026-12-29: an answer thrown away with the line

A pipe's server answered and disconnected in the next call, and the
client's `TransactNamedPipe` came back "not connected". Disconnecting
empties the pipe, which is right for what nobody was reading. But on
Windows a read that is already waiting has the bytes the moment they are
written; here they sat in the pipe until the reader ran, and the reader
ran after the disconnect. Chromium's crash handler talks this way to
every program it serves. A buffer between two programs is not the same
as a hand-over: who has the bytes at each moment is part of what the
call promises.

## 2026-12-29: a test that stopped halfway on Windows

APITEST's event-tracing check listed providers into room for sixteen and
then looked at as many as it was told there were. Windows has more, so
there the test ran off its array and ended, and nothing after that line
in the section had ever been checked against Windows. It read as "run on
Windows" all the same. A run on Windows counts when it gets to the end.

## 2026-12-29: eight menus of an id and a flag

user32's menus kept a number and some flags for each of 32 items in 8
menus, and that had been enough for every program so far to build one
and never look at it. A browser reads back what it put in. The list of
missing functions said seven were missing; what was missing was the
menu. When a family of calls is half there, look at what the half that
is there keeps before adding the other half on top of it.

## 2026-12-29: "who are you" refused along with "be less"

There were no tokens, on purpose: nothing here withholds a right, so no
program was to be handed something that says rights are held back. But
a token answers two questions, and only one of them is about holding
back. The other is who the user is, and advapi32 already knew - it had
the user's SID for every other call. Refusing both made a browser that
only asks its user's name stop dead. A refusal is owed to the thing that
cannot be done, not to the whole object it would be done with.

## 2026-12-29: two imports that bound to whatever was second and fourth

Chromium imports `SHChangeNotifyRegister` and `SHChangeNotifyDeregister`
from shell32 by number, 2 and 4. shell32 had no numbers of its own, so
the linker gave its exports 1, 2, 3 and on in its own order, and the tool
that lists what is missing saw a 2 and a 4 and said they were there.
They were other functions. Nothing had called them yet. A library that
is imported from by number pins Windows' numbers and moves the rest out
of their way, or a number means whatever the linker made of it - and a
check that an import "resolves" says nothing about to what.

## 2026-12-29: every thread in one apartment, whatever it asked

`CoGetApartmentType` said "the multithreaded apartment" to every thread,
with a comment explaining why that was the truth here, and a test that
agreed. Windows tells a thread what it asked to be, and says so to a
thread that asked for nothing. The test had never been made to hold on
Windows. A comment that argues an answer is right is where to look for
one that was not asked of anything.

## 2026-12-29: three constants that programs wrote to

msvcrt exported `_fmode`, `_commode` and `_timezone` as constants. They
are variables: a C program sets its file mode by writing to `_fmode`,
and busybox does it first thing. It had always worked, because every
page of every library was writable and executable - the loader left
them so after writing relocations into them. The day libraries were
given their sections' own protections, busybox faulted on its first
instruction but one, and the quick tests, which run none of it, were
clean; the suite said so. A thing that only works because something
else is too loose is found when the other thing is tightened, and the
full suite is what runs the programs nobody thought of.

## 2026-12-30: the same fix three times

The kernel asked for a large block in a way that could not be refused, had
none, and stopped: a screenshot on the 25th, a third image for the desktop
on the 27th, a browser at the prompt on the 29th. Each was mended where it
happened, each with a line here saying that what a file or a program
decides must be able to fail. Nobody counted until Sean asked how many of
the crashes a better kernel would have lived through. A lesson written down
is not a check: `tools/polite.py` reads every such place now, and found a
seventeenth, where a program could name sixteen megabytes.

The other half was that there was no block to be had: a heap of 256 MiB on
a machine with 15 GB. It grows now.

## 2026-12-30: sixty-four counters in eight cache lines

Preemption is held off by a counter for each core, so that no core waits for
another. They lay side by side, eight to a line, and every lock that is held
that way writes to its core's twice. Alone, taking 64 bytes and giving them
back cost 53 cycles; with four cores at it, 4,406. The benchmarks at boot
had always been run by one core. What is made so that cores need not share
has to be measured with all of them at it.

## 2026-12-30: every program was told it had one processor

`GetSystemInfo` and the affinity masks said one, with a comment saying why:
a process's threads stay together on the core it was placed on. That was so
when it was written. New threads have gone to the quietest core since the
change that made them, which did not look for who else said otherwise. So a
game asked how many workers to make and made none, on a laptop with sixteen,
through a month of measuring its frame rate. The check asked that the
answers agree with each other, and they did. A number a comment explains is
a number to look for when the explanation stops being true, and one that
says what the machine is should be held against the machine.

## 2026-12-30: the timer that came back later

A timer tick that found a lock held declined to switch threads and waited for
the next tick. The comment beside the counter said to watch it: "if this is
large, something holds a lock far too long". Nobody has to hold one for long.
A thread that takes one again and again, as anything that prints does, is
found holding it nearly every time, and the others on its core wait for luck.

It was found by a test for something else, a panic with every core busy, whose
own thread was never woken. The kind: *a refusal that nobody remembers*. What
is put off has to be written down where the one who caused it will see it.

## 2026-12-30: writing the stick's pages back in the order of their numbers

The first page cache wrote what had changed back lowest block first, which is
quick, and passed every test there was. FAT is safe against the power going
only because of the order its writes are made in: the data, then the chain,
then the name. A cache that sorts them undoes that, and no test took the
power away. An agent asked for ideas, not for a review, proposed replaying
the writes with a cut after each one, and doing that lost something at 1,594
places. There is a journal now, and none.

The kind: *a layer slipped in under a promise somebody else had made*. Before
putting something between two parts, ask what the upper one relies on that
nothing says out loud. For anything under a filesystem, that is order.

## 2026-12-30: a limit taken away, and the next one behind it

The thread slots of a process went from 64 to 1,024, and the browser was
still refused its sixty-fifth thread on a core, by a different table; and
after that one, by a third. Each had a comment saying it was no real limit.
The change was tested by making threads one after another, never by having
that many alive. A limit that has been raised is tested at the new number.


## 2026-12-30: the switch that waited for exactly the wrong moment

`with_card` holds off thread switches, locks the network card on its last
line, and returns. In Rust before the edition of 2024 what is made in a
function's last expression outlives the function's own variables, so the
switches were allowed again while the card was still locked. That had been so
from the start, in 22 places, the frame allocator and the screen among them,
and had never been seen: the timer had to come between two instructions.

Then "the timer that came back later", above, was fixed by making an owed
switch at the moment they are allowed again. The change was right, and it
turned one chance in millions into every time: 200 of 200 in a check. On the
laptop `nic` lost its core with the card locked, and the card's keeper waited
for it on that core for good.

The kernel is built with the edition of 2024 now, where the order is the one
the code looks as if it has, and a boot check fails if it is ever the other.

The first version of that check failed as it should have, before the fix, and
for the wrong reason: no switch had happened at all. Only the numbers it
printed said so.

The kind: *a rare fault made regular by a repair next to it*. Before making
something happen at a precise moment, look at what is still held there.

## 2026-12-30: a limit narrower than what it measured

The sound's timing check failed now and then: the middle one of fifty periods
had to be within 200 us of ten milliseconds. The periods themselves wander by
1.2 ms in the emulator, so the middle one of fifty does by some 270.

What it led to was worse than the check. Twelve samples without a failure, and
the new kernel was said to be cleared. Then four failures of twelve against
none of twelve, and it was said to be at fault. With sixty-four of each it was
17 and 17. Both had been told to Sean as found out.

The kind: *a conclusion from too few*. Before comparing two builds by how often
something fails, measure how much the thing varies on one, and take the
number of samples from that.

## 2026-12-30: a thread that died between two rules

Chrome's second window on the laptop took the whole machine. A function
missing for one of Windows' own libraries ended a thread that was not the
program's first. A fault did not swap GS on the way into the kernel, because
a fault never gave its core up: whatever was in GS when it came was there
when it went. The night before, a lock had learnt to give the core up after
2 ms, and ending a thread takes locks. So the core went on to other work with
the dead thread's block in GS, and took its kernel stack from there.

The thread the program starts with leaves by another road, which put GS
right. Every test of a program that faults had only that thread.

Faults swap GS as the other ways in do. Every core checks its own once a
beat, puts it right if it is not, and says so; a boot check wants none.
Before the fix it counted 8 for 8 threads.

The second fault then hid the first. It came while the first was being
written down, and a second end stopped neither the other cores nor said what
the first had been. It does both now, and `crash twice` tries it.

The kind: *a rule nobody wrote down, broken from far away*. "A fault never
gives up the core" was in no comment and no check. When something is safe
only because another thing never happens, write that where the other thing is.

## 2026-12-30: tried once, called working

Chrome opened, drew its page and was counted as working. It could not be
opened a second time. Once it has been run it looks up a function of ntdll's,
and not by asking: it reads ntdll's own export directory in memory. What
stood for ntdll began with a table of our own shape, and it found nothing.
Past that, after a session that ended badly it asks the event log whether the
machine went down, and there was no library to ask. Every run in the emulator
had started from an empty disk, so every run was a first run.

The function was missing as well, and adding it was taken for the repair
until the same three starts were tried again.

The kind: *only ever the first time*. A program that keeps things is to be
started twice on the same disk before it is said to run.

## 2026-12-30: a bench faster than the machine

On the laptop a browser's dozen programs stood behind one lock for two and
three seconds at a time, and the emulator had never shown it: its stick is a
file on an NVMe drive and answers in microseconds, so whoever held the
volumes while the stick was busy held them for no time at all. Everything
that was wrong was there to be seen - one lock for every question, the stick
written to with it held, a directory read again for every name in it - and
it took a slow device to make it cost anything.

In the same code, a search gave out a directory's names by number, counted
afresh each time in the directory as it was by then. A program that deletes
what it finds, which is how a directory is emptied, was shown every other
name. Nothing here did that, so nothing here saw it.

The kind: *the bench is kinder than the machine*. What the machine is slow
at, the bench is to be slow at too (`MUNINN_SLOW`), and a timing that is fine
on the bench says nothing until it is.

## 2026-12-30: said to be Windows' answer, and never asked

The keyboard's tables were written from what the documentation says a
layout is, and their checks beside them, each ending "as Windows answers".
When Windows was asked - every key, every state, by a tool - three of the
checks were holding the library to something Windows does not say. The
scan code of VK_UP with its prefix is 0x48, the keypad's key, and not
0xE048. Scan code 0x7F is a key, F16, with a name. And `ToUnicode` shifts
for VK_SHIFT alone: a state with only VK_LSHIFT down types a small letter,
where the library took either. All three passed here, because the library
and its check had been written from the same belief on the same day.

The kind: *a check that agrees with the code because one hand wrote both*.
"As Windows answers" is to be written only under an answer Windows gave;
where it can be asked for the whole table at once, the table is made from
the asking (`tools/mklayout.py`) and not typed.

## 2026-12-31: whole by name and length

The journal's test cuts the power after every sector and holds what the
next boot finds to one rule: the names and the lengths are those of a
moment at which they were written down. What is in the files it did not
look at - "bytes put into a file that was there are not promised", which
is true of a file written to where it lies, and was read as true of all
of them.

So nothing saw that a file removed gave its clusters to the next file at
once - the search for a free one begins at the last that was given out,
and that one had just been let go of - and that the next file's bytes go
to the stick before anything says that the old file is gone. A power cut
between the two brought the old file back with another's bytes in its
last cluster; had it been a directory, with a file's bytes for records.
It was found on the day the promise was first written down, line by line
(ARCHITECTURE.md, "What a power cut leaves"), and a test made to hold the
code to each line: its first run failed on one that the change it was
written for had not touched.

The kind: *a test that checks what is easy to say of the result*. What is
promised is written down first, and the test is made from its lines; a
rule that some bytes are not promised names which.

## 2026-12-31: one cause found, and the fault called explained

Two browsers on the laptop took no presses of the mouse and a third did.
The log showed the two changing their window in front forty times a
minute - a tooltip and a dropped list taking the front from the window
they were opened over - and the third, whose popups had nowhere to be
drawn, not at all. That was a real fault and it was mended, and it was
written down as why the presses went nowhere.

It was not why. The two stood on the right of the screen and the third
on the left: the pointer's place was kept inside the console's size, and
on the desktop the console is a pane smaller than the glass, so every
press past its width was told to the program as made on that line. The
owner found it by dragging a window to the left and to the right. The
log had the three windows' places in it all along, and the one that
worked differed from the two that did not in two ways, of which one was
looked at.

The kind: *a cause that fits, taken for the cause*. What differs between
the case that works and the one that does not is listed whole before any
of it is believed, and a mend that cannot be tried where the fault is
seen is said to be a mend of what it mends, not of the fault.

## 2026-12-31: eight windows, counted over a program's whole life

The desktop was given room for eight programs' windows at once, and the
build machine was made to check every address that follows from the
eight. A window's number in the kernel, though, was the window's for as
long as its program ran: destroying a window hid it and gave its surface
back, and kept the number. user32 refuses a number past the eighth. So a
program had eight windows in its life, not eight at a time - and to
Chrome a tooltip is a window, and so is every menu and every list under
the address bar. Its ninth was refused, it took the refusal for Windows
running out of GDI handles, and ended itself. Two boots' logs end the
same way - `window asked` twice with no window made, then Chrome's own
fatal line - and the first was read as the popups' fault, because the
popups were what was being looked at.

The same day's other find is of a kind with it. `DLLTEST.EXE` held
`DwmExtendFrameIntoClientArea` on no window to E_HANDLE, under a heading
that says every answer is Windows'. Windows says E_INVALIDARG; E_HANDLE
was what the two calls beside it answer, and was written down without
being asked.

The kind: *a count of what there is at once, kept as a count of what
there has ever been*; and *an answer like its neighbours', taken for
asked*. A limit is tested by reaching it twice - making, destroying and
making again - and an answer in a check that claims Windows' name is one
Windows gave, with the date it was asked.

## 2026-12-31: a check that did the system's part for it

The file picker is kept above the window it is for, and the check for
that brought the asking window to the front, looked at which window was
on top, and then brought the picker to the front again so as to go on
with its keys. It passed. Run after another program it failed in a way
that looked like something else entirely - every dialog given the piece
meant for the one after it. The asking window, brought to the front,
had kept the keyboard: it is disabled while a dialog is up and can do
nothing with it, and on Windows it is the dialog that comes forward
then. Nothing here made it come forward. The check had been doing that
itself, and so had been hiding the one thing about the front that was
wrong, and passing or failing by whether the asking program's thread
took the front before or after the check gave it back.

The same day, what the shell answers for moving and copying files was
written from memory before Windows was asked: nine things wrong in one
file, among them the number of an error and whether `PerformOperations`
fails when a thing in it could not be done. They cost nothing, because
the program that checks them was run on Windows before a line of it was
believed - which is the only reason they are a note here and not a
fault somewhere.

The kind: *a check that puts right what it is there to find wrong*. What
a check does to get to its next step is either something a person or a
program would do there, or it is the thing under test and the check
waits for the system to do it.

## 2027-01-01: given up for good, where waiting was all it took

A program that is stopped has its threads leave, and then what it held
is given back. A thread that had not left in two seconds was taken for
one stuck in the kernel, and the whole process was kept, "all of it, for
good", so that its memory would not be freed under it. That was right
about the memory and wrong about the rest: the thread was six seconds
in a write to a slow stick and then left, and nothing came back for the
process. A browser stopped at its time limit on the laptop kept its
window on the desktop and its lock file open until the machine went off;
the next two starts of it found their profile in use, so the boot that
was to say what the browser tells a page of the machine said nothing.
The shell said "everything it held is released" all the same, because it
was only told that the thread it watched had finished.

A run of the case in the emulator passed and showed nothing: no thread
was slow there, so the changed lines never ran. The check that holds it
now makes a thread slow on purpose (`endings.py late`).

The kind: *a limit on waiting that turns slow into never*. What is
given up after a time is given up for that caller, not for good: the
work is handed on and finished when it can be, and what is said of it
is what happened.

## 2027-01-01: a new file written over one that was there

The module for Muninn's partition was to be `own.rs`. There was an
`own.rs` already - the kernel's own code, looked at again and again -
and the new one was written straight over it, with a redirect, without
looking whether the name was taken. The compiler said so a minute later,
with errors about functions of the old file that were gone. It was in
the repository and unchanged, so it came back whole with one command;
a file that had not been committed would not have.

The kind: *writing to a name without looking at what has it*. A new
file's name is looked for first - in the tree, and as a module and a
command - and a file is made with a tool that refuses one that exists.

## 2027-01-01: the thing under test, changed while it was tested

The partition's outside-in test boots the kernel ten times and takes
some minutes. While it ran, the next change to the kernel was begun in
the same tree. The console tool refuses to boot an image older than its
sources - rightly - so every boot after the first edit was refused, and
the run came back with 21 failures that said nothing about the kernel.
Ten minutes, and a result that had to be thrown away and run again.

The kind: *a long check and the next edit in one tree*. While a check
runs, what it builds from is left alone: the next change waits, or is
made somewhere the check does not read.
