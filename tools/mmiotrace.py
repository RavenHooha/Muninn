#!/usr/bin/env python3
"""Turn an mmiotrace of nouveau booting the GSP into register accesses.

Our driver stops at the first operation of the program the firmware
sends - a poll on NV_PGSP_FALCON_MAILBOX0 for bit 31 that never
arrives. nouveau boots the same firmware on the same silicon, so a
trace of it is the list of what it does, in order, with values.

    tools/mmiotrace.py gsp-trace.txt                 # everything
    tools/mmiotrace.py gsp-trace.txt --block GSP     # one block
    tools/mmiotrace.py gsp-trace.txt --at 0x110040   # one register
    tools/mmiotrace.py gsp-trace.txt --summary       # counts only
    tools/mmiotrace.py gsp-trace.txt --story         # the GSP window, in order
    tools/mmiotrace.py gsp-trace.txt --around 0x110c00   # one register, in context

The format is from Documentation/trace/mmiotrace.rst. Rather than
assume which column is which, the first MAP line found is reported so
the reading can be checked against the file by eye.
"""

import re
import sys

# Which block of BAR0 an offset falls in. The same names the kernel's
# own sweep uses, so a trace and a boot log can be read side by side.
BLOCKS = [
    (0x000000, 0x001000, "PMC"),
    (0x001000, 0x002000, "PBUS"),
    (0x009000, 0x009500, "PTIMER"),
    (0x00a000, 0x00b000, "PRIV ring"),
    (0x010000, 0x011000, "PGC6/BSI"),
    (0x013000, 0x014000, "PGC6 island"),
    (0x020000, 0x022000, "PTHERM"),
    (0x082000, 0x083000, "fuse"),
    (0x084000, 0x085000, "fuse (second)"),
    (0x088000, 0x089000, "the card's own PCI config"),
    (0x08a000, 0x08b000, "XVE"),
    (0x0f0000, 0x0f1000, "PFB broadcast"),
    (0x100000, 0x101000, "PFB"),
    (0x10a000, 0x10b000, "PMU falcon"),
    (0x110000, 0x111000, "GSP falcon"),
    (0x111000, 0x112000, "GSP risc-v"),
    (0x112000, 0x114000, "GSP (rest)"),
    (0x117000, 0x119000, "PGC6 secure scratch"),
    (0x1fa000, 0x1fb000, "MMU regions"),
    (0x840000, 0x841000, "SEC2 falcon"),
    (0x841000, 0x842000, "SEC2 risc-v"),
    (0x8a0000, 0x8b0000, "XVE (second)"),
    (0x900000, 0xa00000, "PFB (second)"),
]

# The handful worth naming outright, because these are the ones the
# firmware's own program touches.
NAMED = {
    0x110004: "GSP IRQSCLR",
    0x110008: "GSP IRQSTAT",
    0x110040: "GSP MAILBOX0",
    0x110044: "GSP MAILBOX1",
    0x110080: "GSP FALCON_OS",
    0x110094: "GSP DEBUGINFO (crashcat wayfinder)",
    0x110100: "GSP CPUCTL",
    0x110104: "GSP BOOTVEC",
    0x11010c: "GSP DMACTL",
    0x110110: "GSP DMATRFBASE",
    0x110114: "GSP DMATRFMOFFS",
    0x110118: "GSP DMATRFCMD",
    0x11011c: "GSP DMATRFFBOFFS",
    0x110128: "GSP DMATRFBASE1",
    0x110130: "GSP CPUCTL_ALIAS",
    0x110600: "GSP FBIF TRANSCFG",
    0x110624: "GSP FBIF CTL",
    0x110804: "GSP MAILBOX(0) - the error word",
    0x110c00: "GSP QUEUE_HEAD(0) - the doorbell",
    0x111388: "GSP risc-v CPUCTL",
    0x111668: "GSP risc-v BCR_CTRL",
    0x1180f8: "BSI_SECURE_SCRATCH_14 (stage three handoff)",
    0x118234: "GFW boot progress",
    0x1fa824: "WPR2 lo",
    0x1fa828: "WPR2 hi",
    0x009400: "PTIMER TIME_0",
    0x009410: "PTIMER TIME_1",
}


def block(off):
    for lo, hi, name in BLOCKS:
        if lo <= off < hi:
            return name
    return ""


def main():
    args = [a for a in sys.argv[1:]]
    if not args:
        sys.exit(__doc__)
    path = None
    want_block = None
    want_at = None
    summary = False
    story = False
    around = None
    i = 0
    while i < len(args):
        a = args[i]
        if a == "--block":
            i += 1
            want_block = args[i].lower()
        elif a == "--at":
            i += 1
            want_at = int(args[i], 0)
        elif a == "--summary":
            summary = True
        elif a == "--story":
            story = True
        elif a == "--around":
            i += 1
            around = int(args[i], 0)
        else:
            path = a
        i += 1
    if path is None:
        sys.exit(__doc__)

    maps = {}          # map id -> (phys base, length)
    first_map_line = None
    rows = []
    marks = []
    unparsed = 0

    with open(path, "r", errors="replace") as f:
        for line in f:
            line = line.strip()
            if not line or line.startswith("#"):
                continue
            parts = line.split()
            kind = parts[0]
            if kind == "MAP" and len(parts) >= 5:
                if first_map_line is None:
                    first_map_line = line
                # The column order of a MAP line is not worth
                # guessing at: different kernels have shuffled the
                # trailing fields, and a parser that is wrong by one
                # column produces addresses that look entirely
                # plausible. So the fields are identified by what they
                # are rather than by where they sit - a BAR base is a
                # large aligned address and its length is a power of
                # two - and the first MAP line is printed so the
                # reading can be checked against the file by eye.
                nums = []
                for part in parts[1:]:
                    try:
                        nums.append(int(part, 0))
                    except ValueError:
                        pass
                phys = next((n for n in nums
                             if n >= 0x1000_0000 and n % 0x1000 == 0), None)
                if phys is None:
                    unparsed += 1
                    continue
                after = nums[nums.index(phys) + 1:]
                length = next((n for n in after
                               if n >= 0x1000 and n & (n - 1) == 0), 0)
                mid = next((n for n in nums if n < 0x100), len(maps))
                maps[mid] = (phys, length)
            elif kind == "UNMAP":
                pass
            elif kind == "MARK":
                marks.append((len(rows), " ".join(parts[2:])))
            elif kind in ("R", "W") and len(parts) >= 6:
                # R <width> <time> <map id> <address> <value> [pc]
                #
                # Whether the fourth field is an address or already an
                # offset has differed between kernels. Both are
                # handled below by subtracting the window's base when
                # the value is above it, which is right either way and
                # does not need the question answered.
                try:
                    width = int(parts[1])
                    when = float(parts[2])
                    mid = int(parts[3], 0)
                    off = int(parts[4], 0)
                    val = int(parts[5], 0)
                except ValueError:
                    unparsed += 1
                    continue
                rows.append((kind, width, when, mid, off, val))
            else:
                unparsed += 1

    print(f"{len(rows)} register access(es), {len(maps)} mapping(s), "
          f"{len(marks)} marker(s), {unparsed} line(s) not understood")
    if first_map_line:
        print(f"first MAP line, to check the reading by eye:")
        print(f"  {first_map_line}")
    for mid, (phys, length) in sorted(maps.items()):
        print(f"  map {mid}: {phys:#x} for {length:#x} ({length // 1024} KiB)"
              f"{'   <- BAR0, the register window' if length in (0x1000000, 0x2000000) else ''}")
    for at, text in marks:
        print(f"  marker after {at} access(es): {text}")
    print()

    # Which mapping is the register window: the 16 or 32 MiB one.
    #
    # Selecting accesses by map id is wrong, and wrong in a way that
    # quietly discards most of a trace. A driver may ioremap BAR0 more
    # than once - this card's trace has it as both map 1 and map 22 -
    # and may also map sub-windows that fall inside BAR0's own physical
    # range. Each of those is a separate id, and all of them are the
    # register window.
    #
    # The R and W lines carry absolute physical addresses, so the id is
    # not needed: what belongs to BAR0 is whatever lands inside its
    # physical range, however it was mapped.
    bar0 = None
    for mid, (phys, length) in maps.items():
        if length in (0x1000000, 0x2000000):
            bar0 = mid
            break
    if bar0 is None and maps:
        bar0 = max(maps, key=lambda m: maps[m][1])

    window_base, window_len = maps.get(bar0, (0, 0))
    window_end = window_base + window_len

    def in_bar0(off):
        """True for an access inside the register window, by address."""
        return window_base <= off < window_end

    if window_len:
        inside = sum(1 for r in rows if in_bar0(r[4]))
        byid = {}
        for r in rows:
            if in_bar0(r[4]):
                byid[r[3]] = byid.get(r[3], 0) + 1
        print(f"register window {window_base:#x}-{window_end - 1:#x}: "
              f"{inside} access(es) through {len(byid)} mapping(s) "
              f"({', '.join(f'map {m}: {n}' for m, n in sorted(byid.items(), key=lambda kv: -kv[1]))})")
        print()

    if summary:
        base = window_base
        counts = {}
        for kind, _, _, mid, off, _ in rows:
            if not in_bar0(off):
                continue
            off -= base
            counts[off] = counts.get(off, 0) + 1
        byblock = {}
        for off, n in counts.items():
            b = block(off) or "unknown"
            byblock.setdefault(b, [0, 0])
            byblock[b][0] += n
            byblock[b][1] += 1
        print("blocks touched, most used first:")
        for b in sorted(byblock, key=lambda k: -byblock[k][0]):
            n, distinct = byblock[b]
            print(f"  {n:>7} access(es) over {distinct:>4} register(s)  {b}")
        print()
        print("the registers this work cares about:")
        for off in sorted(NAMED):
            if off in counts:
                print(f"  {counts[off]:>7}x  {off:#08x}  {NAMED[off]}")
        return

    base = maps.get(bar0, (0, 0))[0]

    # The questions this was built to answer, asked directly.
    #
    # Our driver gets the firmware booted and greeted and then it stops
    # reading the command queue - a queue it can plainly reach, because
    # it writes nine messages into the same shared block. So the
    # question is not what the queue looks like. mmiotrace cannot see
    # the queue at all: it is ordinary system memory, not registers.
    #
    # The question is what makes the firmware *look*. That is a
    # register poke, and registers are exactly what this captures.
    if story:
        base = maps.get(bar0, (0, 0))[0]
        gsp = [(k, w, t, off - base if off >= base else off, v)
               for k, w, t, m, off, v in rows if m == bar0
               and 0x110000 <= (off - base if off >= base else off) < 0x114000]
        print(f'{len(gsp)} access(es) in the GSP window, in order:')
        print()
        last = None
        for k, w, t, off, v in gsp:
            gap = '' if last is None else f'  (+{(t - last) * 1000:.3f} ms)'
            print(f'  {t:>12.6f}{gap:<16} {k} {w}  {off:#08x}  {v:#010x}'
                  f'  {NAMED.get(off, "")}')
            last = t
        print()
        print('what to read out of that:')
        print('  - every write to 0x110c00 is a doorbell ring; count them and')
        print('    note what else happens immediately before each one')
        print('  - writes to 0x110004 are interrupt acknowledgements')
        print('  - anything in the GSP window we never touch is the answer')
        return

    if around is not None:
        base = maps.get(bar0, (0, 0))[0]
        seq = [(k, w, t, off - base if off >= base else off, v)
               for k, w, t, m, off, v in rows if m == bar0]
        hits = [i for i, r in enumerate(seq) if r[3] == around]
        print(f'{len(hits)} access(es) to {around:#08x} '
              f'({NAMED.get(around, "unnamed")}), with context:')
        for h in hits:
            print()
            for i in range(max(0, h - 6), min(len(seq), h + 7)):
                k, w, t, off, v = seq[i]
                mark = '>>' if i == h else '  '
                print(f'  {mark} {t:>12.6f}  {k} {w}  {off:#08x}  {v:#010x}'
                      f'  {NAMED.get(off, "")}')
        return

    n = 0
    for kind, width, when, mid, off, val in rows:
        if mid != bar0:
            continue
        if off >= base:
            off -= base
        if want_at is not None and off != want_at:
            continue
        b = block(off)
        if want_block is not None and want_block not in b.lower():
            continue
        n += 1
        name = NAMED.get(off, "")
        print(f"{n:>7}  {when:>12.6f}  {kind} {width}  {off:#08x}  {val:#010x}"
              f"  {b:<22} {name}")


if __name__ == "__main__":
    main()
