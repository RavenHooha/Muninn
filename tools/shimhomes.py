"""Which of Windows' libraries exports each name the kernel32 shim answers.

    python3 -I tools/shimhomes.py

The shim is one image that stands for three of Windows' libraries:
kernel32.dll, kernelbase.dll and ntdll.dll. A program that asks one of
them for a function by name - `GetProcAddress` - is often asking whether
the function is there at all, and does something else if it is not. VLC
asks kernel32 for `WaitOnAddress`, which Windows' kernel32 does not
export (kernelbase does), and only on being refused sets up the condition
variables it then uses. Told yes, it called one that was never set up.

So the shim has to know, name by name, which of the three a name is
Windows' export of. This reads that off the three libraries of the
Windows this is run on (their export tables, in System32; nothing is run
or loaded) for every name in tools/mkshim.py's WANTED, and writes
tools/shimhomes.txt: a name and the letters k, b and n for the libraries
that export it, or a dash for a name that is none of theirs - the C
runtime's startup functions and Muninn's own, which the shim answers
under whatever name it is asked by.

mkshim.py refuses to build a shim with a name that has no line there;
add the name to WANTED and run this again. On a machine that is not
Windows there is nothing to read: write the line by hand from Microsoft's
documentation, which says which library a function is in.
"""
import io
import os
import re
import struct
import sys

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
OUT = os.path.join(ROOT, "tools", "shimhomes.txt")
LIBRARIES = (("k", "kernel32.dll"), ("b", "kernelbase.dll"), ("n", "ntdll.dll"))


def exports(path):
    """The names in a library's export directory."""
    data = io.open(path, "rb").read()
    pe = struct.unpack_from("<I", data, 0x3C)[0]
    count, optional = struct.unpack_from("<H", data, pe + 6)[0], struct.unpack_from("<H", data, pe + 20)[0]
    sections = []
    for i in range(count):
        size, rva, held, raw = struct.unpack_from("<IIII", data, pe + 24 + optional + 40 * i + 8)
        sections.append((rva, max(size, held), raw))

    def off(rva):
        for start, size, raw in sections:
            if start <= rva < start + size:
                return rva - start + raw
        sys.exit(f"{path}: nothing holds {rva:#x}")

    directory = off(struct.unpack_from("<I", data, pe + 24 + 112)[0])
    names, list_at = struct.unpack_from("<I", data, directory + 24)[0], struct.unpack_from("<I", data, directory + 32)[0]
    out = set()
    for i in range(names):
        at = off(struct.unpack_from("<I", data, off(list_at) + 4 * i)[0])
        out.add(data[at:data.index(b"\0", at)].decode("ascii"))
    return out


def wanted():
    """The names mkshim.py's WANTED gives programs."""
    source = io.open(os.path.join(ROOT, "tools", "mkshim.py"), encoding="utf-8").read()
    body = re.sub(r"#.*", "", re.search(r"^WANTED = \[(.*?)^\]", source, re.S | re.M).group(1))
    return sorted({a or b for a, b in re.findall(r'\(\s*"([^"]+)"\s*,\s*"[^"]+"\s*\)|"([^"]+)"', body)})


def main():
    system = os.path.join(os.environ.get("SystemRoot", r"C:\Windows"), "System32")
    if not os.path.isdir(system):
        sys.exit("this is not Windows: there are no libraries to read (see the top of this file)")
    theirs = [(letter, exports(os.path.join(system, name))) for letter, name in LIBRARIES]
    lines = []
    for name in wanted():
        homes = "".join(letter for letter, names in theirs if name in names)
        lines.append(f"{name} {homes or '-'}\n")
    io.open(OUT, "w", encoding="ascii", newline="\n").write("".join(lines))
    print(f"{len(lines)} names, {sum(1 for line in lines if line.endswith(' -' + chr(10)))} of them in none of the three")


if __name__ == "__main__":
    main()
