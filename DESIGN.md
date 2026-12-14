# The lease

A design proposal for Muninn's core abstraction, and an honest assessment of
whether it is worth building. Two ideas raised earlier are rejected here.

## The inversion

Conventional kernels **multiplex**. Every resource is shared among all
comers by default, fairly, and you override that with priorities, nice
values and affinity masks bolted on afterwards. Fairness is the default and
exclusivity is the exception you fight for.

Muninn inverts it. Resources are **granted**. Nothing holds a resource it was
not given, and the ordinary case is a small grant. "Give this thing the
machine" stops being a mode bolted onto the side and becomes an unusually
large instance of the only mechanism there is.

That matters beyond tidiness: a mode is a special case that every subsystem
has to remember to honour, and one that forgets is a stutter nobody can
explain. A single abstraction that everything already routes through cannot
be forgotten.

## The object

```
Lease {
    cores       physical cores, SMT siblings included or explicitly excluded
    cache       L3 ways, via CAT / L3 QoS where the hardware has it
    bandwidth   memory bandwidth share, via MBA where present
    power       watts, as a share of the live thermal budget
    memory      pinned frames, pre-faulted, excluded from reclaim
    interrupts  which IRQs may be delivered to these cores
    deadline    optional period and budget, for latency-bound work
    term        until revoked | until the holder exits | until a deadline
}
```

Four properties it must have:

**Revocable.** The kernel can take any of it back. The holder may register
to be told first, and may be given a grace period, but cannot refuse.

**Accounted.** At any instant the kernel can say who holds what and what is
unallocated. No resource is implicitly shared.

**Subdividable.** A holder can carve its lease up and hand pieces to its
children. A compiler given twelve cores can lease one per job.

**Observable.** `muninn leases` prints the whole picture — who has what, what
is free, what the thermal headroom is, what was revoked and why. A mode you
cannot see into is one you stop trusting the first time something feels
wrong.

## Power as the scheduler's currency

Every mainstream scheduler allocates *time* and leaves power to the
firmware. On a thermally limited machine that is the wrong currency: the
scarce resource is watts, and handing a task more cores can make it slower
by pushing the package into throttling.

The firmware's response to running out of thermal headroom is to slow
**everything down uniformly**. It has no idea which process you care about.
A kernel that tracks the budget can instead revoke power from the leases
that matter least and leave the one you are using at full clock. That is the
whole argument, and it is a good one.

### What is actually achievable

Being honest about the hardware, because this is where the idea could be
oversold:

- **Attribution is approximate.** RAPL reports energy per package and per
  domain, not per process. Attributing watts to a task means estimating from
  per-core residency and frequency. Good enough to rank consumers; not
  precise accounting.
- **Control is partial.** PL1/PL2 limits and frequency hints shape the
  firmware's control loop, they do not replace it. On a laptop the OEM
  embedded controller has opinions we cannot override.
- **We cannot create headroom.** A hot machine is a hot machine. All this
  buys is choosing who gets the headroom that exists.

So the honest claim is **budget-aware scheduling**, not power accounting.
That is still something no desktop kernel does.

## Rejected: page colouring

Raised earlier as a cheap win. On inspection it is weaker than I made it
sound.

Physical addresses do determine cache set placement, so colouring works in
principle. But modern x86 L3 is **hashed across slices** by an undocumented
addressing function, so naive colouring does not map cleanly onto L3 sets
at all. It still helps for L1 and L2, which is a far smaller effect.

More to the point, **CAT makes it redundant** where the hardware has it. Way
partitioning in silicon is cleaner, documented, and does not constrain the
allocator.

**Decision:** keep the frame allocator *able* to allocate by colour — the
structure costs almost nothing and cannot be retrofitted — but build no
colouring policy. It becomes relevant only on hardware without CAT, and is
not worth a line of policy code until then.

## Rejected: single address space

Put every process in one address space and let Rust's type system enforce
isolation instead of page tables. Context switches stop flushing the TLB,
IPC becomes a pointer pass. Singularity did it in 2005 with managed code;
Theseus is doing it in Rust now.

Two things kill it here.

**PCID already captures most of the benefit** at a fraction of the risk.
The TLB cost of a context switch is the main prize, and process context
identifiers remove it without betting the system on a safety argument.

**It is incompatible with phases 6 and 8.** Muninn exists partly to run
Windows and Linux binaries. A PE or ELF file is arbitrary machine code — it
cannot be type-checked, and nothing in Rust's guarantees extends to it.
Theseus can make this trade because everything it runs is Rust it compiled.
We cannot, because running foreign binaries is the point.

**Decision:** no. Hardware address spaces, with PCID.

## Does this make sense for Muninn?

**Yes, with one discipline attached.**

For it: the lease is the formalisation of the thing already decided — that
whatever you are running gets the machine. It gives the project one idea
rather than a pile of features, it makes the isolation mode principled
rather than a hack, and it composes cleanly with the tickless design and
core isolation already committed to. It is also a real reason for this OS to
exist, which "I wrote a kernel" is not.

Against it: every subsystem has to be lease-aware — scheduler, frame
allocator, interrupt routing, block I/O. That is pervasive, which means it
must be designed in from phase 3 rather than added at phase 8. And there is
a real failure mode here, the classic one: elaborating an abstraction before
any workload exists to test it against. Designs built in that vacuum are
usually wrong in ways that only show up once something real runs.

**The discipline: commit to the interface early, the implementation late.**

From phase 3 there is a `Lease` type and every resource request routes
through it. But the first implementation grants **cores and interrupt
affinity only**. Cache, bandwidth, power and deadlines are dimensions added
to an existing object once there is something running worth measuring.

The interface is what is expensive to change. The policy is cheap, and
should not be written until a workload can prove it wrong.

---

## Two regimes

Accepted. The system is governed two different ways at once, and the split
is by whether a promise was made.

```
leased        explicit, deterministic, granted by the arbiter,
              accountable to the watt. decisions seconds apart.

free pool     no arbiter at all. per-core run queues, work stealing,
              pressure gradients. cores pull work from neighbours when
              idle and shed it when loaded. nobody coordinates.
```

This is better than either alone, and it answers the contention worry
directly: the arbiter only ever governs leases, which are rare. Everything
the system does *constantly* happens in the free pool, where there is no
central structure to contend on.

It also degrades correctly. A core lost from the free pool is routed around
by the gradient with no decision taken anywhere. A core lost from a lease
notifies the holder, because that one was a promise.

The useful part of the mycelium analogy is the topology — local sensing, no
centre, flow toward demand — not the biology. Work stealing has been the
proven implementation of that topology since Cilk in the nineties. Keep the
analogy for thinking and the literature for building.

## The constraint that foreign binaries impose

Muninn has to run Windows and Linux programs. That is not a feature bolted on
at phase 6; it constrains the lease design now, in one specific way.

**A lease must be grantable entirely from outside the leased process.**

Nearly every resource-management design assumes the application
participates — that it calls an API to declare its needs, register for
revocation callbacks, or hint at its deadlines. We cannot assume any of
that. A Windows executable compiled in 2019 will never call
`lease_request()`. It does not know Muninn exists.

So:

- **Granting is third-party.** The user, a shell, or a supervising process
  names a PID and the resources. The target is not consulted and does not
  need to cooperate.
- **Revocation cannot require acknowledgement from the process.** The
  kernel notifies a core, not a program. A process that would like to be
  told may register for it; one that cannot is simply descheduled.
- **Deadlines are observed, not declared.** A task that cannot say "I need
  16.6ms" has to have it inferred — from its presentation rate, from its
  wakeup pattern. Inference is worse than declaration, and it is the only
  option for most of what will run here.
- **Pre-faulting is done to the process, not by it.** The kernel walks the
  mappings and touches them; the program never knows.

This also rules out anything that needs the application to be
well-behaved, which is the second reason — after the type-safety argument —
that a single address space was never going to work here.

---

## The governing principle

**Nothing fights anything else. Whatever you are running gets the machine.**

This is not a mood. Contention *is* slowness — almost every unexplained
stall in a modern system is two things wanting the same thing at the same
time:

- **Lock contention.** Two cores want the same lock; one stops. Pure waste.
- **False sharing.** Two cores write different variables that happen to
  share a cache line. The line ping-pongs between caches forever. Invisible
  in profiles, brutal in effect, and a fight over nothing at all.
- **TLB shootdowns.** One core changes a mapping and must interrupt every
  other core to invalidate theirs. Everyone stops to serve one.
- **Priority inversion.** A background thread holds the lock your game
  needs, and the scheduler does not know it matters.
- **Migration thrash.** Threads bounced between cores, abandoning a warm
  cache each time.

The architecture's answer is the same in every case: **remove the occasion
for conflict rather than arbitrate it well.**

- **Per-CPU state.** Nothing shared means nothing to fight over.
- **Cache-line alignment** on every per-CPU structure, so neighbours in
  memory are not neighbours in contention.
- **Work stealing**, which is cooperative by construction — you only take
  work when you are idle, and only from someone who has too much.
- **Leases**, because explicit ownership makes a dispute impossible rather
  than resolvable.
- **Splitting under pressure**, so a structure two parties are contending
  for becomes two structures.

A kernel that arbitrates conflict well is still a kernel where conflict
happens. The goal is a machine where the question does not come up.

---

# What the numbers actually are

Everything above was argued from first principles. These are measured, on
a ROG Zephyrus G15 — Zen 3, eight cores, sixteen threads — booted from
USB with no hypervisor in the way.

```
L1 hit                           3 cycles
L2 hit                           9 cycles
L3 hit                          28-32 cycles
DRAM                            not yet measured
context switch                  53-62 cycles      (under a hypervisor)
map one 4KiB page              132 cycles
int3 round trip                263 cycles
heap alloc+free                 27 cycles
physical frame, bump path        2 cycles
memcpy                           8.3 bytes/cycle
```

## Where this leaves the argument

**The cache spread is 11x, not the 66x taken from a hypervisor.** The
sweep never left cache: a Zen 3 CCX has 16 MiB of L3 and the largest
working set tested was 4 MiB. DRAM is still unmeasured and needs a heap
larger than the last level cache to reach.

Eleven is enough. A context switch is roughly two L3 misses, so the cost
of letting another thread touch a core is still dominated by what it
evicts rather than by the switch itself, and that is the whole premise.
But the margin is narrower than it looked, and the number that would
settle it — DRAM latency — is the one still missing.

**Fragmentation is not a problem.** 27,192 cycles clean against 27,720
with five hundred live blocks. Under emulation the same test reported a
2x penalty and justified replacing the allocator. It was an artifact.

## What emulation got wrong, and how

Worth recording, because every one of these looked like a result.

- **A cursor bump appeared to cost 250 cycles.** It costs 2. The floor of
  TCG's interpreter was in the hundreds, so everything near it was the
  emulator.
- **The latency curve was flat, then wrong.** Flat under TCG, which models
  no cache. Then flat *under the hypervisor too*, which is what revealed
  a bug of our own rather than the emulator's.
- **DRAM at 266 cycles.** There is no DRAM in that measurement.
- **The heap looked ten times worse than it is**, and nearly bought a
  rewrite it did not need.

The pattern: emulated numbers are not merely imprecise, they are
plausible. Each of these was the right order of magnitude for the thing
it claimed to measure, which is exactly why none of them were questioned
until the kernel ran on hardware.

---

# The measurement this was all for

One core does a cache-sensitive job and is timed. Then every other core
streams through memory as hard as it can and the same job is timed again.
Nothing is scheduled on the victim's core in either case.

```
victim size    alone    loud    effect
    128 KiB      11      12     within noise
    512 KiB      15      59     within noise, spread 52
   4096 KiB      82     422     514%
  24576 KiB     347     454     130%
```

## It is a band, not a number

**Fits private cache — immune.** 128 KiB lives in L1 and L2, which belong
to one core. No neighbour can reach it however hard it tries.

**At the L2 boundary — unpredictable.** 512 KiB is exactly this part's L2.
The spread of 52 cycles *is* the finding: sometimes it fits, sometimes it
does not, and which one depends on what else is running. For anything
with a deadline, unpredictable is worse than slow.

**Depends on shared L3 — destroyed.** 4 MiB gets five times slower.
Neighbours evict it and every access falls through to memory.

**Exceeds L3 — already paying.** 24 MiB was going to memory anyway, so
there was less left to lose.

So contention is not a constant tax. It is a band, and the band is
exactly the work that depends on the shared last level.

## What this refutes

**A lease over cores does not prevent any of it.** Nothing ran on the
victim's core in any row. Core isolation is the only thing a lease grants
today and it bought nothing, because the damage arrives through shared L3
and the memory bus, underneath the scheduler entirely.

The dimensions that would close the gap are the ones already declared and
returning None: `cache_ways()` for L3 partitioning, `bandwidth()` for the
memory bus. They stop being speculative. A 5x effect on exactly the band
CAT partitions is a measured reason for them to exist.

## How this was got wrong first

The first version ran the quiet case once, then the noisy case once, and
reported the ratio. It said 173%, which was committed here as a result.
Run again it said 82% — the victim apparently going *faster* with three
cores hammering memory.

The cause was frequency scaling against an invariant TSC. The counter
ticks at a fixed rate whatever the core clock does, so identical work
takes fewer ticks once the part boosts. The quiet measurement ran first,
straight off idle, at a low clock. The order of the experiment was the
experiment.

Fixed by interleaving the conditions, repeating, taking medians, warming
the clock before the first sample, and refusing to report a difference
smaller than the run-to-run spread. That last rule is what turned the
original 173% into "nothing shown" — which was the correct answer for a
victim that fits in L2, and the reason the size sweep exists at all.

Single run of the corrected method. The shape matches what the cache
hierarchy predicts, which is the main reason to believe it.


---

# On the hardware, with fifteen neighbours

Same experiment on the laptop — sixteen cores, 16 MiB of L3, no
hypervisor — with every other core streaming rather than three.

```
victim size    alone    loud    effect
    128 KiB      10      12      120%
    512 KiB      10     480      within noise, spread 1123
   4096 KiB      38    1725     4539%
  24576 KiB     195    1750      897%
```

**Forty-five times.** Work that depends on shared L3 takes 45x longer
when the rest of the machine is busy, and nothing ran on its core. At
sixty frames a second that band is the difference between a frame and a
slideshow.

The L2 boundary is worse than slow, it is unstable: a spread of 1123
cycles on a median of 10. Sometimes the working set fits and sometimes
it has been evicted, and nothing in software decides which.

Even past L3, where the work was already going to memory, it is 9x
worse — that is the memory bus itself being taken, not the cache.

## The hardware can fix it

```
[ok]  cache partitioning   the hardware can enforce a share
```

CPUID 8000_0020 reports L3 allocation enforcement on this part. AMD's
L3 QoS has historically been an EPYC feature and the expectation here
was that a mobile Ryzen would not have it. It does.

So `Lease::cache_ways()` can stop returning None. The gap between what a
lease claims and what it enforces is closable on the machine this is
being built for, and the thing that closes it is sitting in the silicon
unused.

That makes CAT the next thing worth building — ahead of userland, ahead
of storage. A 45x effect with a hardware remedy available is not a
future dimension of the design. It is the design.

---

# Dividing the cache, and what is left over

```
                         loud / alone     against shared
cache shared                  4970%              —
8 of 16 ways (bad masks)      2232%             49%
9 of 12 ways (correct)        2594%             52%
```

Partitioning removes **about half** the penalty, and giving the victim
more ways does not improve on that. Two runs with different splits land
within three points of each other, which is the useful part: this is the
shape of the problem rather than a tuning result.

The penalty has two halves and only one of them is a cache problem.

**Eviction, roughly half.** Neighbours throwing the victim's lines out of
L3. A capacity bitmask fixes this and now does.

**Bandwidth, the other half.** Neighbours saturating the path to memory.
The victim's lines survive in cache and it still queues behind fifteen
cores streaming. `CPUID 8000_0020.0 EBX` bit 0 is clear on this part:
**no memory bandwidth enforcement.** There is no register here that will
help.

## What that settles

Scheduling is not the weaker alternative to hardware partitioning. For
the bandwidth half, on this machine, it is the **only** lever that
exists — and its cost is explicit: you buy bandwidth back by not running
the neighbours, which means idling cores on purpose.

So a lease on this hardware is three things, not one:

- **cores** — stops interruption. Measured: worth little on its own.
- **cache ways** — stops eviction. Measured: worth about half.
- **concurrency** — refusing to run noisy work alongside. The only thing
  left for the rest, and the only one that costs throughput.

That last one is what `Lease` has no representation for yet, and it is
now the gap rather than `bandwidth()` — because `bandwidth()` cannot be
implemented on a part that does not have MBA, and refusing to co-schedule
can be implemented anywhere.

## On the detection

The first attempt read Intel's leaf 0x10 on an AMD part and got 16 ways
where the chip has 12 — plausible enough to use, wrong enough that the
masks set bits for ways that do not exist. It was caught only because
the raw CPUID words were printed next to the conclusion drawn from them.
Worth keeping as a habit: print what the hardware said, not just what
was concluded.

---

# Ask for the machine, and get it

All three levers, granted through `lease::grant`, measured on the laptop
with fifteen cores streaming memory as hard as they can.

```
undisturbed                        35
with neighbours, no lease        1743   4980%
lease: cores                     1749   4997%
lease: cores + 9 of 12 ways       890   2542%
lease: cores + cache + quiet       34     97%
```

Thirty-four against an undisturbed thirty-five.

## What each lever is worth

**Cores: nothing.** 4997% against 4980%. The resource every operating
system in existence allocates — priorities, nice values, affinity,
Game Mode — and on this workload it bought precisely zero. The victim
already had its whole core and was never descheduled. It was never
short of CPU time; CPU time was never the scarce thing.

**Cache ways: half.** A class of service with a mask nobody else holds.
The hardware then refuses the neighbours the ways they do not own, and
half the damage disappears.

**Quiet: the rest.** Nothing else runs. This is the only answer to
memory bandwidth on a part with no MBA, and it is expensive on purpose —
fifteen cores idle so that one can have the bus.

## What this settles

The thing worth distributing is not processor time. It is **cache and
memory bandwidth**, and no desktop operating system distributes either.
Linux has the mechanism in `resctrl` and nothing drives it. Windows does
not expose it. Both schedulers allocate the one resource that turned out
not to matter.

A lease is therefore three grants, not one, and the right question to
ask of any resource is not "how much time does it get" but "what is
actually scarce here".
