"""What a Windows program asks for, and whether Muninn can answer it.

Reads a PE64 binary's import tables - the normal one and the delay-load
one - and prints every library and function it names. With the tree's
shim sources alongside, it also says which of those names Muninn
already provides, so the gap between a downloaded program and this
kernel is a list rather than a guess.

    python tools/imports.py <program.exe> [--missing]

The program is never run and never mapped; this only reads bytes.
"""

import os
import re
import struct
import sys

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))


def rva_to_off(sections, rva):
    """Where an address the loader would use lives in the file."""
    for virt, vsize, raw, rsize in sections:
        if virt <= rva < virt + max(vsize, rsize):
            return raw + (rva - virt)
    return None


def cstr(data, off):
    if off is None or off >= len(data):
        return ""
    end = data.index(b"\0", off)
    return data[off:end].decode("ascii", "replace")


def imports(path):
    data = open(path, "rb").read()
    pe = struct.unpack_from("<I", data, 0x3C)[0]
    if data[pe:pe + 4] != b"PE\0\0":
        raise SystemExit("not a PE file")
    machine, nsections = struct.unpack_from("<HH", data, pe + 4)
    opt_size = struct.unpack_from("<H", data, pe + 20)[0]
    opt = pe + 24
    magic = struct.unpack_from("<H", data, opt)[0]
    if magic != 0x20B:
        raise SystemExit(f"not PE32+ (magic {magic:#06x}); this kernel "
                         "loads 64-bit programs")

    # The section table, so addresses can be turned into file offsets.
    sec = opt + opt_size
    sections = []
    for i in range(nsections):
        s = sec + i * 40
        vsize, virt, rsize, raw = struct.unpack_from("<IIII", data, s + 8)
        sections.append((virt, vsize, raw, rsize))

    # Data directories: 1 is the import table, 13 the delay-load one.
    ndirs = struct.unpack_from("<I", data, opt + 108)[0]
    dirs = []
    for i in range(ndirs):
        dirs.append(struct.unpack_from("<II", data, opt + 112 + i * 8))

    wanted = {}

    def read_thunks(dll, thunk_rva, by_rva=True):
        names = wanted.setdefault(dll, set())
        off = rva_to_off(sections, thunk_rva)
        if off is None:
            return
        while True:
            (entry,) = struct.unpack_from("<Q", data, off)
            if entry == 0:
                break
            if entry & (1 << 63):
                names.add(f"#{entry & 0xFFFF}")
            else:
                at = rva_to_off(sections, entry & 0x7FFFFFFF)
                names.add(cstr(data, at + 2) if at is not None else "?")
            off += 8

    # The ordinary imports.
    if len(dirs) > 1 and dirs[1][0]:
        off = rva_to_off(sections, dirs[1][0])
        while off is not None:
            first, _, _, name_rva, iat = struct.unpack_from("<IIIII",
                                                            data, off)
            if not (first or name_rva or iat):
                break
            dll = cstr(data, rva_to_off(sections, name_rva)).lower()
            read_thunks(dll, first or iat)
            off += 20

    # And the delay-loaded ones, which a program asks for just as much.
    if len(dirs) > 13 and dirs[13][0]:
        off = rva_to_off(sections, dirs[13][0])
        while off is not None:
            attrs, name_rva, mod, iat, names_rva = struct.unpack_from(
                "<IIIII", data, off)
            if not (name_rva or names_rva):
                break
            dll = cstr(data, rva_to_off(sections, name_rva)).lower()
            read_thunks(dll + " (delayed)", names_rva)
            off += 32

    return machine, wanted


def provided():
    """Every name Muninn's shims export, by library."""
    out = {}
    base = os.path.join(ROOT, "userland")
    if not os.path.isdir(base):
        return out
    # A shim exports under whichever ABI its function needs - the C
    # runtime is mostly plain C, the window libraries are win64 - so
    # the search takes any of them rather than the one that happened
    # to be looked for first. Reading msvcrt as providing nothing is
    # how that was noticed.
    pattern = re.compile(
        r'extern\s+"(?:win64|C|system|cdecl)"\s+fn\s+'
        r'([A-Za-z_][A-Za-z0-9_]*)')
    for lib in sorted(os.listdir(base)):
        src = os.path.join(base, lib, "src")
        if not os.path.isdir(src):
            continue
        names = set()
        for root, _, files in os.walk(src):
            for f in files:
                if not f.endswith(".rs"):
                    continue
                text = open(os.path.join(root, f), encoding="utf-8",
                            errors="replace").read()
                names.update(pattern.findall(text))
        if names:
            out[lib.lower()] = names
    return out


def main():
    args = sys.argv[1:]
    if not args:
        print(__doc__)
        return 2
    only_missing = "--missing" in args
    path = [a for a in args if not a.startswith("--")][0]

    machine, wanted = imports(path)
    have = provided()
    print(f"{os.path.basename(path)}: machine {machine:#06x}, "
          f"{len(wanted)} librar{'y' if len(wanted) == 1 else 'ies'}")

    total = short = 0
    for dll in sorted(wanted):
        names = sorted(wanted[dll])
        stem = dll.replace(" (delayed)", "").replace(".dll", "")
        ours = have.get(stem, set())
        missing = [n for n in names if n not in ours]
        total += len(names)
        short += len(missing)
        mark = "" if ours else "  <- no shim for this library at all"
        print(f"\n  {dll}: {len(names)} wanted, "
              f"{len(names) - len(missing)} provided{mark}")
        for n in (missing if only_missing else names):
            flag = " " if n in ours else "*"
            print(f"    {flag} {n}")

    print(f"\n  {total} imports in all, {short} of them missing")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
