# The tally - extensive, nearly-free logging (design, 2026-12-20)

Sean's charter: the OS keeps extensive logs so long as they hardly
cost anything, so that Claude can mine them and adapt the system to
what the machine actually experiences. This has been the working
method all along - every bug this project killed was killed by a
log - made into standing policy.

## Three layers, by cost

1. **Counters - always on, effectively free.** One named atomic per
   event kind: syscalls, interrupts, switches, GPU submissions, FAT
   operations, packets, faults, wakes. A `tally!(name)` macro; the
   whole table printed at shutdown as a machine-parseable STATS
   block in BOOT.LOG. Since runs/ archives every boot in git, each
   boot extends a diffable corpus - regressions and drifts become
   greps across history.
2. **The event ring - always on, bounded RAM.** The existing trace!
   machinery widened: fixed-size binary records in a few MB of ring
   that overwrites itself, flushed on demand and on fault, so the
   last N thousand events before any crash are always in evidence.
3. **Narration - opt-in.** Prose logging per subsystem, toggled at
   the shell. The only layer allowed to cost, and only when asked.

## The budget rule

Telemetry accounts for itself. If a layer appears in its own
measurements, it gets cheaper or it dies.

## The adapt loop

Boot -> STATS + ring + transcript land on the stick -> collect.py
archives into runs/ -> Claude mines the corpus across boots ->
changes proposed with the numbers attached. The loop this project
already lives, with the data made deliberate.

## Build notes

A tally module (~150 lines: registry of named atomics, macro, dump)
plus call sites that accrete naturally as subsystems are touched.
The STATS block format should be stable and boring: one line per
counter, name then value, sorted.
