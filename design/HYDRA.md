# Hydra: when the kernel itself goes wrong

Sean's question was what if the kernel had an aide, so that a problem in it
did not take the machine down. Then a mirror; then one that watches; then
one body with many heads, that grow back. This is what has been built of it,
in the order it helps: the machine is watched, it says where it hurts, and
it leaves word when it dies. Growing back comes last, and stands on these.

One rule goes before the rest: **a part that makes Muninn measurably slower
is made faster or taken out.**

| part | file | what it is |
|---|---|---|
| the song | `song.rs`, `design/SOUND.md` | the sound chip plays how it died, with no core alive |
| the box | `blackbox.rs` | the log is on the stick within a second, always |
| the fence | `fence.rs` | a panic in there costs what was being done, and not the machine |
| the watch | `watch.rs`, `lock.rs` | every core comes round, and who has waited too long is named |
| the end | `ending.rs` | everybody stops, says where they were, and why is written down |

## The box

`BOOT.LOG` is written when somebody asks. A machine that stops while it is
in the middle of a file cannot be asked, and then the only record is a
photograph of the screen.

So the box does not wait for the end. `serial::log` puts every line into a
ring in memory as well: a place is claimed by one addition and then filled,
with nobody waiting. About once a second, if there is anything new, a thread
writes it to `LASTWORD.TXT`. The blocks of that file were found at boot, and
are written by number, so no lock of the filesystem's is needed, nor any
memory. Whatever stops the machine then, a power cut among it, at most the
last second is missing.

- It is text from end to end, and opens in Notepad.
- Only ever on a stick, never on the internal disk. Before each write the
  first block is read, and if it does not carry this boot's number, nothing
  is written: the stick may have been changed for another.
- Programs may not write to it, move it or remove it (`vfs::protected`).
- The next boot reads it. If the last one was not turned off as it should
  be, that is said on the screen and added to `STOPS.LOG`.
- `box` says how it stands. `tools/collect.py` files both.

## The end

A panic used to stop the core it was on. The others went on drawing over
what was being said and holding what it needed. Now:

1. The song is told how it ended. It needs nobody.
2. The stick's lock is waited for, up to 0.3 s, **while everybody else still
   runs** - threads on this core too, since one of them may have it.
3. Every other core gets the one interrupt that cannot be put off, writes
   down its registers and stops.
4. Why is said, on the screen and into the box: the message, where each core
   was, and the last 160 events with their gaps.

If the stick was not to be had, or a core did not stop, nothing is written:
a command sent into the middle of another could be taken for its data. The
log up to a second before is there all the same.

The core that is ending things has memory of its own (`heap::ending`), since
whoever had the heap locked is not coming back. If it faults while saying
why, it says that where nothing can go wrong, on the wire and in the box,
and goes straight to writing. If it faults again, that is all there is.

`tools/endings.py` boots once for each way to stop - a panic with the
volumes held, with the heap held, in the middle of the stick, with every core
busy, two faults, a power cut - and reads the box out of the stick's image.

## The watch

A kernel that has stopped somewhere does not say so. The rest go on, more of
them behind the same door each second, until somebody holds the power button.

- Every core leaves the time in a place of its own whenever its timer goes,
  which is every ten milliseconds or less, asleep or not, as long as it lets
  interrupts in. That is one store.
- Whoever has waited a millisecond for a lock writes down which, where in the
  source it was asked for, and since when. A lock that is free costs what it
  did.
- Two threads on different cores look at that once a second. The second does
  nothing but see that the first still does. The first also writes the box.

A core silent for ten seconds is asked where it is, by the interrupt nothing
puts off, and the log says so; at twenty it is called stuck, with the last
events; and if it moves again after all, that is said as well. Nobody is
stopped for being slow. `watch` shows the longest silence of every core and
every place that waited, with how often and how long, which is also the way to
see what holds the machine up when nothing is wrong. `watch clear` begins
again.

And one thing is put right instead of only being named. Whoever waits two
milliseconds for a lock gives the core to somebody else, if it may: the one who
has the lock may be a thread of this very core that the timer took it from, and
with interrupts off, as they are in a system call, nothing else would bring
that thread back.

## The fence

This is a head that grows back. Some of the kernel works on one table, under
one lock, and calls nothing that keeps anything of its own. Everything it can
have half done is in that table, and a table can be put right.

`fence::run(|| ...)` is `None` if what is inside panicked. Nothing is unwound:
the registers are put away on the way in, and a panic goes back to them. So
what the inside had allocated is lost, it may take no lock, and it runs with
interrupts off. A panic while a lock is held that counts, the heap's or the
screen's, stops the machine as before, and so does a processor's fault: that is
memory gone wrong, not a mistake somebody noticed.

The network is the first behind it, for it reads what strangers send, and it
has stopped a real machine that way.

- What takes a frame apart (`net::understand`) keeps nothing. A mistake in it
  loses the frame.
- Everything that is done to the table of sockets goes through one function
  (`socket::enter`). A mistake in there throws away the one connection that was
  being worked on, tells both its ends, and works out from the sockets who has
  which port and which connection is whose. If it was at no connection, nobody
  loses anything the first time; the second time within a second, they all go.

A check does it a hundred times at every boot, with another connection talking
in between that must not notice. `crash net 5` and `crash frame` do it on
demand. It costs 32 cycles a call.

The sound mixer is the second. It is one table too, and runs a hundred times
a second in an interrupt. If something in it goes wrong there is a gap, the
ring is emptied, and it goes on from where the chip is; the streams keep their
places. For the mixer a processor's fault is caught as well, once each time the
machine is started, and the next one stops it (`run_even_faulting`). `crash
sound` does it, and `tools/endings.py sound sounds` looks from outside.

TLS and certificates, seven thousand lines, should not be in the kernel at all.

## The first real one (2026-12-30)

The first time the laptop ran with all of this, it stopped by itself, 117 s in,
in the middle of the sound test, and sang. What was in the box:

    page fault on core 0, interrupts off, writing 0x2221c10646fc
    rip = Output::mix, the store into the chip's ring

The place is worked out from a frame's number, 0x3b25bf, which was in a register
and right. Less 31 trips round the ring, 31 x 0x78000 = 0x00e88000. What had been
taken away was 0x40e88000. One bit, in a register, between a multiplication and
the subtraction after it, with interrupts off. Everything before and after it
was right, and the address the processor complained of agrees.

No code of ours is known that could do that, and one time is not enough to say
that the processor did. So:

- the mixer is behind the fence, as above;
- a core is asked what it has written down about itself, when it comes up and
  at the end (`mca.rs`), and may say so as it happens;
- whoever sits in front of it gets a page that says what to do. What there was
  before stood in the desktop's last picture, down to where the terminal ended,
  and was taken for a window that would not open.

If it comes again at the same instruction, it is ours after all.

### And again (the same day)

It came twice more, fourteen seconds into the sound test of another build: the
same instruction, the same core, the same thirtieth bit. The fence caught the
first and the sound went on; the second stopped the machine, as it should.

So by the line above it is ours. That line was too simple. A particle hits
anywhere; a part of a processor that is a little too slow fails at the same
sum and the same bit each time. What is known:

- the frame's number, the ring and the four-fold place were in registers and
  right, all three times; interrupts were off, and nothing here sends the
  kind that comes anyway;
- in Windows the same instructions gave fifteen thousand million right answers
  on the same machine, flat out on every core and in bursts;
- the microcode is the same one in both, the firmware's own.

What is left is how this kernel runs the processor: asleep and awake, fast and
slow. `arith.rs` counts it. The mixer no longer multiplies for each frame, so
it cannot fail there, and does the old sum beside its own and says when they
differ. The `arith` command does the sum with the cores asleep in between and
not, and with boost and without.

## What it found

The first run with every core busy never got as far as its own panic. The
timer that finds a lock held goes away again, and used to leave it at that; a
thread that prints without pause holds a lock nearly all of the time, so the
thread that was to panic after 1.5 s was still waiting after ten. Now the
timer leaves a mark, in the same word as the count of locks held, and the one
who lets go of the last lock makes the switch (`thread::pay`). It costs one
branch that is not taken.

The first suite after that stopped for good in the middle of a directory. The
box's writer had the stick, the timer had taken the core from it, and the
thread that got the core wanted the stick, waited in a plain loop, and never
gave way. Any system call on the core of any thread that had the stick could do
that, and it may be some of the freezes on the laptop that left nothing. Now it
gives way after two milliseconds.

## The stick, in memory

A browser made its profile on the stick at 0.3 to 2 seconds a file, with
fourteen threads waiting for the one that had the stick. Every small write was
a write of the stick, and read two tables first.

Now what is read from a stick stays in memory, up to 96 MiB, and what is
written goes there and is owed (`pages.rs` keeps the pages, `stick.rs` pays). A
thread of its own pays once a second, in long writes, in the order of the
blocks; so does whoever asks for a flush, and whoever finds more than 32 MiB
owed. Turning the machine off pays first.

What it costs: a stick that is pulled out, or a machine that dies, loses the
last second. The black box does not go this way. Its blocks are written past
the memory, by number, and so are there when nothing else is.

### Cut off in the middle

The first version of this was wrong, and an agent asked to find fault with
something else found it. `fat.rs` takes care of the order it writes in: a name
goes before its clusters are freed. Paid in the order of the blocks, the table
goes first, and a power cut leaves a name whose clusters somebody else gets.

So what says where files are is written down first (`journal.rs`), all that
belongs together, in one row in `JOURNAL.BIN` with a sum over it, and then goes
to its places. It is only taken from memory between two operations. What is in
files goes before it. The next boot finishes what was cut off, unless another
computer has written to those blocks since, which it can tell.

`tools/fatcheck` does a day of small changes and then cuts the power after
every sector that went to the disk, some thousands of times. With the journal
each boot finds one of the moments at which it was written out. Without it,
1,594 of those cuts lose something. `crash journal` does it to a whole machine,
and `tools/endings.py journal` looks at what the next boot makes of it.

Only the first stick has a journal, the one with the black box. On another,
what says where files are is written when it is said, as it always was.

Two hundred calls on small files take 33 ms, then 40 writes in 15 ms, and no
reads. A check does this at every boot and compares the stick with the memory.
