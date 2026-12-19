"""Stages GSP-RM firmware out of the files linux-firmware ships.

The kernel reads GSPIMAGE.BIN, GSPBOOT.BIN and GSPSIG.BIN. None of those
are names anything ships: they come out of two files per driver version,
and the rule had never been written down - firmware/stage was built by
hand once for 535.113.01 and nothing recorded how.

Worked out by parsing what was already there, and every size checks:

  gsp-<ver>.bin is an ELF.
    .fwimage              -> GSPIMAGE.BIN   38,043,648 for 535.113.01
    .fwsignature_ga10x    -> GSPSIG.BIN          4,096
    .fwversion            -> GSPVER.TXT             11

    There is a signature section per chip family - cc_gh100, gh100,
    ad10x, ga10x. GA106 is a GA10x part, so ga10x is the one. Picking
    the wrong one would be a signed image that will not run, with
    nothing to say why.

  bootloader-<ver>.bin is NOT an ELF. It is an nvfw_bin_hdr - magic
    0x10de - and the kernel is given it whole, so it is copied whole.
    Verified byte for byte against the GSPBOOT.BIN that was there.

    tools/booter.py handles booter_load separately; this does not touch
    it.

Usage:

    tools/gspfw.py 570.144 [--from <dir>] [--into firmware/stage]

With --from, reads gsp-<ver>.bin and bootloader-<ver>.bin out of that
directory; otherwise firmware/nvidia/ga102/gsp. Either may be .xz, which
is how linux-firmware ships them.
"""
import lzma, os, struct, sys

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
FAMILY = "ga10x"


def read_maybe_xz(path):
    """The file, decompressed if it is one, trying .xz if the plain name is absent."""
    if not os.path.exists(path) and os.path.exists(path + ".xz"):
        path += ".xz"
    if not os.path.exists(path):
        return None, path
    with open(path, "rb") as f:
        data = f.read()
    if data[:6] == b"\xfd7zXZ\x00":
        data = lzma.decompress(data)
    return data, path


def elf_sections(d):
    """Name -> bytes, for a little-endian ELF64. Returns None if it is not one."""
    if d[:4] != b"\x7fELF" or d[4] != 2:
        return None
    shoff = struct.unpack("<Q", d[0x28:0x30])[0]
    entsize = struct.unpack("<H", d[0x3A:0x3C])[0]
    num = struct.unpack("<H", d[0x3C:0x3E])[0]
    strndx = struct.unpack("<H", d[0x3E:0x40])[0]
    head = lambda i: d[shoff + i * entsize: shoff + (i + 1) * entsize]
    h = head(strndx)
    so = struct.unpack("<Q", h[0x18:0x20])[0]
    ss = struct.unpack("<Q", h[0x20:0x28])[0]
    strs = d[so:so + ss]
    out = {}
    for i in range(num):
        hh = head(i)
        at = struct.unpack("<I", hh[0:4])[0]
        name = strs[at:strs.index(b"\0", at)].decode()
        off = struct.unpack("<Q", hh[0x18:0x20])[0]
        size = struct.unpack("<Q", hh[0x20:0x28])[0]
        if size:
            out[name] = d[off:off + size]
    return out


def stage(version, source, into):
    os.makedirs(into, exist_ok=True)

    gsp, where = read_maybe_xz(os.path.join(source, f"gsp-{version}.bin"))
    if gsp is None:
        return f"no gsp-{version}.bin (or .xz) in {source}"
    print(f"  read {os.path.basename(where)}, {len(gsp)} bytes")

    sections = elf_sections(gsp)
    if sections is None:
        return f"gsp-{version}.bin is not an ELF64 - the format has changed"

    sig = f".fwsignature_{FAMILY}"
    for want in (".fwimage", sig, ".fwversion"):
        if want not in sections:
            have = ", ".join(sorted(sections))
            return f"{want} is not in gsp-{version}.bin. It has: {have}"

    said = sections[".fwversion"].rstrip(b"\0").decode("ascii", "replace")
    if said.strip() != version:
        return (f"the image says it is {said.strip()!r} and {version!r} was "
                f"asked for")

    boot, where = read_maybe_xz(os.path.join(source, f"bootloader-{version}.bin"))
    if boot is None:
        return f"no bootloader-{version}.bin (or .xz) in {source}"
    magic = struct.unpack("<I", boot[0:4])[0]
    if magic != 0x10DE:
        return f"bootloader-{version}.bin starts {magic:#x}, not 0x10de"
    print(f"  read {os.path.basename(where)}, {len(boot)} bytes")

    for name, data in [("GSPIMAGE.BIN", sections[".fwimage"]),
                       ("GSPSIG.BIN", sections[sig]),
                       ("GSPBOOT.BIN", boot),
                       ("GSPVER.TXT", sections[".fwversion"])]:
        with open(os.path.join(into, name), "wb") as f:
            f.write(data)
        print(f"  {name:<14} {len(data):>10} bytes")
    print(f"  staged {said.strip()} into {into}")
    return None


def main():
    source = os.path.join(ROOT, "firmware", "nvidia", "ga102", "gsp")
    into = os.path.join(ROOT, "firmware", "stage")
    positional = []
    rest = sys.argv[1:]
    while rest:
        a = rest.pop(0)
        # A flag takes the next word with it. Filtering on the "--"
        # prefix alone left the value behind in the positional list,
        # which made every run with a flag print the usage.
        if a == "--from" and rest:
            source = rest.pop(0)
        elif a == "--into" and rest:
            into = rest.pop(0)
        elif a.startswith("--"):
            sys.exit(f"  unknown option {a}")
        else:
            positional.append(a)
    if len(positional) != 1:
        sys.exit(__doc__)
    version = positional[0]
    trouble = stage(version, source, into)
    if trouble:
        sys.exit("  " + trouble)


if __name__ == "__main__":
    main()
