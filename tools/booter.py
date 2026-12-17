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
patched in. Each member is a run of integer literals followed by a
descriptor giving its compressed and uncompressed sizes. The data is
raw deflate with no zlib or gzip wrapper, which is the one thing about
the format that is not written down anywhere.

NVIDIA changed the generator between driver releases, so there are two
spellings and this reads both. The 535 series writes `NvU8` arrays of
single bytes with lower-case member names; later releases write `NvU64`
arrays of `0x...ULL` literals with `BINDATA_LABEL_` in the name. Same
archive, same deflate, different literals.

**Which release matters.** The booter has to match the firmware it is
booting. The 535.113.01 booter image is 58,880 bytes; the one on the
current branch is 60,928. Taking the newest published booter and
pointing it at a 535 firmware image is a version mismatch, and the
signature will be checked against a key that works - so it would start,
and then fail for a reason that has nothing visible to do with
versions. Extract from the tag that matches the firmware.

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


ARRAY = re.compile(r"\b(\w*(?:BINDATA_LABEL_)?\w+)_data\[\] =")
POINTER = re.compile(r"\b(\w+)_data,\s*//")
WIDE = re.compile(r"0x([0-9a-fA-F]+)ULL")
NARROW = re.compile(r"0x([0-9a-fA-F]{1,2})\b(?!\w)")


def deflated(line):
    """Whether the line after the data pointer says it is compressed.

    Two spellings again. The newer generator writes a flags word with
    `BINDATA_FLAG_COMPRESSED` in it; the 535 series writes a plain
    `NV_TRUE` with the question in the comment beside it. Reading only
    the newer spelling writes the compressed bytes straight to disk and
    the size check is what catches it.
    """
    if "COMPRESSED" in line:
        return True
    return "NV_TRUE" in line and "compressed" in line.lower()


def members(text):
    """Find every member: its packed bytes and its descriptor."""
    lines = text.split("\n")
    found = {}
    i = 0
    while i < len(lines):
        # The data: a named array of either 64-bit or 8-bit literals.
        start = ARRAY.search(lines[i])
        if start:
            wide, narrow = [], []
            j = i + 1
            while j < len(lines) and "};" not in lines[j]:
                wide += [int(x, 16) for x in WIDE.findall(lines[j])]
                narrow += [int(x, 16) for x in NARROW.findall(lines[j])]
                j += 1
            # A line of 64-bit literals matches the byte pattern too, so
            # the wide spelling wins wherever it found anything.
            if wide:
                packed = b"".join(struct.pack("<Q", v) for v in wide)
            else:
                packed = bytes(narrow)
            found.setdefault(start.group(1), {})["bytes"] = packed
            i = j
            continue
        # The descriptor: two sizes, a pointer to the array, flags.
        back = POINTER.search(lines[i])
        if back:
            sizes = [re.search(r"(\d+),", lines[i - k]) for k in (2, 1)]
            if all(sizes):
                found.setdefault(back.group(1), {}).update(
                    plain=int(sizes[0].group(1)),
                    packed=int(sizes[1].group(1)),
                    deflated=deflated(lines[i + 1]),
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
        label = name.split("BINDATA_LABEL_")[-1]
        # The older spelling puts the member name after the archive's,
        # so take everything after the last recognisable boundary.
        label = re.sub(r"^.*?Ucode_\w+?_", "", label).lower()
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
