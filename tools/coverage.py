"""Says how much of a Windows program Muninn can actually resolve.

A program's import table names, per library, every function it expects
to find. The loader resolves those against the kernel32 shim's table and
against the export directory of each DLL that ships in the image. What
it cannot resolve is what stops the program, so the useful number is not
"how many functions exist" but "how many of the ones this program asked
for exist" - and, more to the point, which ones do not.

  python tools/coverage.py [program.exe ...]

With no argument it reads every .exe under target/downloaded, which is
where the real programs live. Prints a line per library and then the
names still missing, which is the work list.
"""
import io
import os
import struct
import sys
import glob

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
TARGET = os.path.join(ROOT, "target")


def u16(b, at): return struct.unpack_from("<H", b, at)[0]
def u32(b, at): return struct.unpack_from("<I", b, at)[0]
def u64(b, at): return struct.unpack_from("<Q", b, at)[0]


def sections(b):
    """Every section as (virtual address, virtual size, file offset)."""
    pe = u32(b, 0x3C)
    count = u16(b, pe + 6)
    opt = u16(b, pe + 20)
    at = pe + 24 + opt
    out = []
    for i in range(count):
        s = at + i * 40
        out.append((u32(b, s + 12), u32(b, s + 8), u32(b, s + 20)))
    return out


def at_rva(b, rva):
    """Where an address inside the image lands in the file."""
    for va, size, raw in sections(b):
        if va <= rva < va + max(size, 1):
            return raw + (rva - va)
    return None


def directory(b, which):
    pe = u32(b, 0x3C)
    opt = pe + 24
    magic = u16(b, opt)
    base = opt + (112 if magic == 0x20B else 96)
    return u32(b, base + which * 8), u32(b, base + which * 8 + 4)


def cstring(b, at):
    end = b.index(b"\0", at)
    return b[at:end].decode("latin-1")


def imports(b):
    """What a program asks for: {library: [names]}."""
    rva, _ = directory(b, 1)
    if not rva:
        return {}
    at = at_rva(b, rva)
    want = {}
    while True:
        lookup, _, _, name_rva, first = struct.unpack_from("<IIIII", b, at)
        if name_rva == 0:
            break
        library = cstring(b, at_rva(b, name_rva)).lower()
        names = []
        thunk = at_rva(b, lookup or first)
        while True:
            entry = u64(b, thunk)
            if entry == 0:
                break
            if entry & (1 << 63):
                names.append(f"#{entry & 0xFFFF}")  # by ordinal
            else:
                names.append(cstring(b, at_rva(b, (entry & 0x7FFFFFFF) + 2)))
            thunk += 8
        want.setdefault(library, []).extend(names)
        at += 20
    return want


def dll_exports(path):
    b = io.open(path, "rb").read()
    rva, _ = directory(b, 0)
    if not rva:
        return set()
    at = at_rva(b, rva)
    count = u32(b, at + 24)
    names_at = at_rva(b, u32(b, at + 32))
    out = set()
    for i in range(count):
        out.add(cstring(b, at_rva(b, u32(b, names_at + i * 4))))
    return out


def shim_exports(path):
    b = io.open(path, "rb").read()
    magic, count = struct.unpack_from("<4sI", b, 0)
    if magic != b"SHIM":
        sys.exit(f"{path} is not a shim image")
    out = set()
    for i in range(count):
        name, _ = struct.unpack_from("<64sQ", b, 8 + i * 72)
        out.add(name.rstrip(b"\0").decode("latin-1"))
    return out


def have():
    """Everything the image can resolve, by library."""
    out = {}
    shim = os.path.join(TARGET, "KERNEL32.SHM")
    if os.path.exists(shim):
        out["kernel32.dll"] = shim_exports(shim)
    # Each DLL is a cargo crate of its own, so its build output stays
    # in that crate's target directory - the same paths xtask copies
    # from when it packs the image.
    for name in ("msvcrt", "advapi32", "user32", "ws2_32"):
        path = os.path.join(ROOT, "userland", name, "target",
                            "x86_64-pc-windows-msvc", "release", name + ".dll")
        if os.path.exists(path):
            out[name + ".dll"] = dll_exports(path)
    return out


def main():
    programs = sys.argv[1:]
    if not programs:
        programs = sorted(glob.glob(os.path.join(TARGET, "downloaded", "*.exe")))
    if not programs:
        sys.exit("nothing to measure - pass a program, or put one in "
                 "target/downloaded")

    provided = have()
    for program in programs:
        b = io.open(program, "rb").read()
        want = imports(b)
        print(f"\n{os.path.basename(program)}")
        total = resolved = 0
        gaps = []
        for library in sorted(want):
            names = want[library]
            mine = provided.get(library)
            if mine is None:
                print(f"  {library:<16} 0 of {len(names):<4} "
                      f"(no such library in the image)")
                total += len(names)
                gaps.append((library, names))
                continue
            missing = [n for n in names if n not in mine]
            print(f"  {library:<16} {len(names) - len(missing)} of {len(names)}")
            total += len(names)
            resolved += len(names) - len(missing)
            if missing:
                gaps.append((library, missing))
        print(f"  {'total':<16} {resolved} of {total}")
        for library, missing in gaps:
            print(f"\n  still missing from {library} ({len(missing)}):")
            for i in range(0, len(missing), 4):
                print("    " + "  ".join(f"{n:<28}" for n in missing[i:i + 4]).rstrip())


if __name__ == "__main__":
    main()
