#!/usr/bin/env python3
"""Decode a GSP sequencer buffer dumped by `gpu booter`.

The firmware hands the host a list of operations to perform against the
card and halts until they are done. `run_the_sequence` writes the whole
buffer to SEQUENCE.BIN before performing any of it; this reads it back
and prints every operation, which is the only way to see what the
program is actually asking for. The log's own summary is enough to see
the interpreter working and not enough to see that.

    tools/sequence.py D:/SEQUENCE.BIN

The layout is `rpc_run_cpu_sequencer_v17_00` and the opcodes are from
`rmgspseq.h`, both published.
"""

import struct
import sys

# rpc_run_cpu_sequencer_v17_00
BUFFER_SIZE_DWORD = 0
CMD_INDEX = 4
REG_SAVE = 8
REG_SAVE_SLOTS = 8
COMMAND_BUFFER = 40

REG_WRITE, REG_MODIFY, REG_POLL, DELAY_US, REG_STORE = 0, 1, 2, 3, 4
CORE_RESET, CORE_START, CORE_WAIT_FOR_HALT, CORE_RESUME = 5, 6, 7, 8

ARGUMENTS = {REG_WRITE: 2, REG_MODIFY: 3, REG_POLL: 5, DELAY_US: 1,
             REG_STORE: 2, CORE_RESET: 0, CORE_START: 0,
             CORE_WAIT_FOR_HALT: 0, CORE_RESUME: 0}

NAME = {REG_WRITE: "write", REG_MODIFY: "modify", REG_POLL: "poll",
        DELAY_US: "delay", REG_STORE: "store", CORE_RESET: "core reset",
        CORE_START: "core start", CORE_WAIT_FOR_HALT: "core wait for halt",
        CORE_RESUME: "core resume"}

# Which block of the register window an address falls in. Enough to read
# a trace by eye rather than looking every address up.
BLOCKS = [
    (0x000000, 0x001000, "PMC"),
    (0x001000, 0x002000, "PBUS"),
    (0x009000, 0x009400, "PTIMER"),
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
    (0x110000, 0x114000, "GSP falcon"),
    (0x117000, 0x119000, "PGC6 secure scratch"),
    (0x1fa000, 0x1fb000, "MMU regions"),
    (0x840000, 0x842000, "SEC2 falcon"),
    (0x8a0000, 0x8b0000, "XVE (second)"),
    (0x900000, 0xa00000, "PFB (second)"),
]


def block(addr):
    for lo, hi, name in BLOCKS:
        if lo <= addr < hi:
            return name
    return ""


def main():
    if len(sys.argv) < 2:
        sys.exit(__doc__)
    with open(sys.argv[1], "rb") as f:
        raw = f.read()
    if len(raw) < COMMAND_BUFFER:
        sys.exit(f"{len(raw)} bytes is too short to hold the header")

    size, used = struct.unpack_from("<II", raw, BUFFER_SIZE_DWORD)
    save = struct.unpack_from("<8I", raw, REG_SAVE)
    room = (len(raw) - COMMAND_BUFFER) // 4
    print(f"{len(raw)} bytes: {size} word(s) of room declared, {used} used, "
          f"{room} arrived")
    print(f"save area on arrival: {' '.join(f'{v:#010x}' for v in save)}")
    if used > room:
        sys.exit("it declares more used than arrived")

    words = list(struct.unpack_from(f"<{used}I", raw, COMMAND_BUFFER))

    at = 0
    n = 0
    touched = {}
    counts = {}
    while at < used:
        opcode = words[at]
        if opcode not in ARGUMENTS:
            print(f"  word {at}: {opcode:#x} is not an operation")
            break
        arguments = ARGUMENTS[opcode]
        if at + 1 + arguments > used:
            print(f"  word {at}: {NAME[opcode]} runs past the end")
            break
        a = words[at + 1:at + 1 + arguments]
        n += 1
        counts[opcode] = counts.get(opcode, 0) + 1

        if opcode == REG_WRITE:
            detail = f"{a[0]:#010x} <- {a[1]:#010x}"
        elif opcode == REG_MODIFY:
            detail = f"{a[0]:#010x} &= ~{a[1]:#010x} |= {a[2]:#010x}"
        elif opcode == REG_POLL:
            detail = (f"{a[0]:#010x} until {a[2]:#010x} under {a[1]:#010x}, "
                      f"{a[3]} timeout, error {a[4]}")
        elif opcode == DELAY_US:
            detail = f"{a[0]} us"
        elif opcode == REG_STORE:
            detail = f"{a[0]:#010x} -> slot {a[1]}"
        else:
            detail = ""
        where = block(a[0]) if opcode in (REG_WRITE, REG_MODIFY, REG_POLL,
                                          REG_STORE) else ""
        if opcode in (REG_WRITE, REG_MODIFY, REG_POLL, REG_STORE):
            touched[a[0]] = touched.get(a[0], 0) + 1
        print(f"{n:>5}  word {at:>5}  {NAME[opcode]:<20} {detail:<58} {where}")
        at += 1 + arguments

    print()
    print(f"{n} operation(s):")
    for opcode in sorted(counts):
        print(f"  {counts[opcode]:>5}  {NAME[opcode]}")
    print()
    print("blocks touched:")
    byblock = {}
    for addr, times in touched.items():
        byblock.setdefault(block(addr) or "unknown", [0, set()])
        byblock[block(addr) or "unknown"][0] += times
        byblock[block(addr) or "unknown"][1].add(addr)
    for name in sorted(byblock, key=lambda k: -byblock[k][0]):
        times, addrs = byblock[name]
        print(f"  {times:>5} operation(s) over {len(addrs):>4} register(s)  {name}")


if __name__ == "__main__":
    main()
