"""Pull the signed booter out of NVIDIA's published source.

Why this exists
---------------

The firmware processor on an Ampere card will not run anything that is
not signed, and the signature is checked by a boot ROM in silicon
against a key we do not have and are not going to get. For a long
stretch of this work that looked like the end of the road.

It is not, because NVIDIA publishes the signed binary. Their
open-gpu-kernel-modules repository ships the Booter Load ucode for this
exact chip - image, descriptor and RSA-3K signature - as generated
arrays of 64-bit integers in a C source file, under the MIT licence
like the rest of that tree. Nothing here forges, patches or steps
around a signature. It unpacks a file NVIDIA put on the internet on
purpose, which is the difference between a locked door and a door with
the key hanging beside it.

What it does
------------

The generated file holds several members per archive: a debug-signed
image and a production-signed one, a descriptor for each, the
signatures, and four small values describing where the signature is
patched in. Each member is a run of `0x...ULL` literals followed by a
descriptor giving its compressed and uncompressed sizes. The data is
raw deflate with no zlib or gzip wrapper, which is the one thing about
the format that is not written down anywhere.

The sizes are the check. Every member's descriptor states what it
should decompress to, so a parse that drifted by one array element
produces the wrong length and says so, rather than writing a file that
looks fine and is garbage.

Usage
-----

    python tools/booter.py <generated .c file> <output directory>

The input is, for a GA102 card:

    src/nvidia/generated/g_bindata_kgspGetBinArchiveBooterLoadUcode_GA102.c
"""

import pathlib
import re
import struct
import sys
import zlib


def members(text):
    """Find every member: its packed bytes and its descriptor."""
    lines = text.split("\n")
    found = {}
    i = 0
    while i < len(lines):
        # The data: a named array of 64-bit literals.
        start = re.search(r"(\w+_BINDATA_LABEL_\w+)_data\[\] =", lines[i])
        if start:
            values = []
            j = i + 1
            while j < len(lines) and "};" not in lines[j]:
                values += [int(x, 16)
                           for x in re.findall(r"0x([0-9a-fA-F]+)ULL", lines[j])]
                j += 1
            packed = b"".join(struct.pack("<Q", v) for v in values)
            found.setdefault(start.group(1), {})["bytes"] = packed
            i = j
            continue
        # The descriptor: two sizes, a pointer to the array, flags.
        back = re.search(r"(\w+_BINDATA_LABEL_\w+)_data,\s*//", lines[i])
        if back:
            found.setdefault(back.group(1), {}).update(
                plain=int(re.search(r"(\d+),", lines[i - 2]).group(1)),
                packed=int(re.search(r"(\d+),", lines[i - 1]).group(1)),
                deflated="COMPRESSED" in lines[i + 1],
            )
        i += 1
    return found


def main():
    if len(sys.argv) != 3:
        print(__doc__.strip().split("Usage\n-----\n")[-1].strip())
        return 2

    text = pathlib.Path(sys.argv[1]).read_text(errors="replace")
    out = pathlib.Path(sys.argv[2])
    out.mkdir(parents=True, exist_ok=True)

    trouble = 0
    for name, m in sorted(members(text).items()):
        label = name.split("BINDATA_LABEL_")[-1].lower()
        if "plain" not in m:
            print(f"  {label}: no descriptor - skipped")
            trouble += 1
            continue
        data = m.get("bytes", b"")[: m["packed"]]
        if m["deflated"]:
            # Raw deflate. No wrapper, so the window size has to be
            # given as negative or nothing will come out.
            data = zlib.decompress(data, -15)
        if len(data) != m["plain"]:
            print(f"  {label}: came to {len(data)} bytes, "
                  f"the descriptor says {m['plain']}")
            trouble += 1
            continue
        (out / f"{label}.bin").write_bytes(data)
        print(f"  {label}: {len(data)} bytes")

    if trouble:
        print(f"  {trouble} member(s) did not come out right")
    return 1 if trouble else 0


if __name__ == "__main__":
    sys.exit(main())
