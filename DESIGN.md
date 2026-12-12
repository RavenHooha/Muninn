# The lease

A design proposal for Heka's core abstraction, and an honest assessment of
whether it is worth building. Two ideas raised earlier are rejected here.

## The inversion

Conventional kernels **multiplex**. Every resource is shared among all
comers by default, fairly, and you override that with priorities, nice
values and affinity masks bolted on afterwards. Fairness is the default and
exclusivity is the exception you fight for.

Heka inverts it. Resources are **granted**. Nothing holds a resource it was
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

**Observable.** `heka leases` prints the whole picture — who has what, what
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

**It is incompatible with phases 6 and 8.** Heka exists partly to run
Windows and Linux binaries. A PE or ELF file is arbitrary machine code — it
cannot be type-checked, and nothing in Rust's guarantees extends to it.
Theseus can make this trade because everything it runs is Rust it compiled.
We cannot, because running foreign binaries is the point.

**Decision:** no. Hardware address spaces, with PCID.

## Does this make sense for Heka?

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

Heka has to run Windows and Linux programs. That is not a feature bolted on
at phase 6; it constrains the lease design now, in one specific way.

**A lease must be grantable entirely from outside the leased process.**

Nearly every resource-management design assumes the application
participates — that it calls an API to declare its needs, register for
revocation callbacks, or hint at its deadlines. We cannot assume any of
that. A Windows executable compiled in 2019 will never call
`lease_request()`. It does not know Heka exists.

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
