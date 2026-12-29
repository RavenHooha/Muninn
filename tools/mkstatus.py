"""Asks Windows which error each NTSTATUS means, and writes the table
kernel32's `RtlNtStatusToDosError` looks in.

    python3 tools/mkstatus.py        (on Windows; the table is committed)

The answers are facts read from the running system, one call a status,
over the facilities that have statuses a program meets here: none (0),
RPC (2 and 3) and side-by-side (0x15). Two rules cover the rest and are
in the code: facilities 1 and 7 carry a Windows error in their low half,
and the bit that marks a status inside an HRESULT is ignored in an error
(0xD.......). A few mean themselves or another number as big.
"""
import ctypes
import os

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
OUT = os.path.join(ROOT, "userland", "kernel32", "src", "statusdata.rs")
NONE = 317
RANGES = (0, 0x40000000, 0x80000000, 0xC0000000, 0xC0020000, 0xC0030000, 0xC0150000)

ask = ctypes.WinDLL("ntdll").RtlNtStatusToDosError
ask.argtypes, ask.restype = [ctypes.c_uint32], ctypes.c_uint32


def main():
    for low in (5, 170, 10061):
        assert ask(0xC0010000 + low) == ask(0xC0070000 + low) == low
    pairs = [(s, e) for base in RANGES for s in range(base, base + 0x10000) if (e := ask(s)) != NONE]
    assert all(ask(s | 0x10000000) == e for s, e in pairs if s >> 30 == 3)
    with open(OUT, "w", encoding="utf-8", newline="\n") as f:
        f.write("//! Written by tools/mkstatus.py from Windows' own answers. Not by hand.\n\n")
        f.write("/// Statuses, rising, and the error each means.\n#[rustfmt::skip]\n")
        f.write(f"pub static STATUSES: [(u32, u32); {len(pairs)}] = [\n")
        for i in range(0, len(pairs), 6):
            f.write("    " + " ".join(f"({s:#x}, {e if e < 0x10000 else hex(e)})," for s, e in pairs[i:i + 6]) + "\n")
        f.write("];\n")
    print(f"{OUT}: {len(pairs)} statuses")


if __name__ == "__main__":
    main()
