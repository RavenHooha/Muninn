"""Makes a large library out of a small one, for the loader to stream.

    python tools/mkbigdll.py IN.dll OUT.dll MIB

A copy of IN.dll with one more section, `.big`, of MIB mebibytes of
initialised data: 32-bit word i holds (i * 2654435761) mod 2^32, so a
program that loads it can check any part of the section landed where it
belongs without the kernel or the program holding a copy to compare.
Nothing refers to the section; it is there to be large. Used for the
emulator's NTFS test volume (tools/mkntfsdisk.py), as `big\\huge.dll`.
"""
import struct
import sys

MULT = 2654435761


def align(v, a):
    return (v + a - 1) // a * a


def main():
    src, dst, mib = sys.argv[1], sys.argv[2], int(sys.argv[3])
    b = bytearray(open(src, "rb").read())
    pe = struct.unpack_from("<I", b, 0x3C)[0]
    assert b[pe:pe + 4] == b"PE\0\0"
    coff = pe + 4
    count = struct.unpack_from("<H", b, coff + 2)[0]
    opt_size = struct.unpack_from("<H", b, coff + 16)[0]
    opt = coff + 20
    file_align = struct.unpack_from("<I", b, opt + 36)[0]
    sect_align = struct.unpack_from("<I", b, opt + 32)[0]
    headers = struct.unpack_from("<I", b, opt + 60)[0]
    table = opt + opt_size
    new = table + count * 40
    if new + 40 > headers:
        sys.exit("no room in the headers for another section")
    if any(b[new:new + 40]):
        sys.exit("the slot after the section table is not empty")
    last_rva = max(struct.unpack_from("<II", b, table + i * 40 + 8) [1] +
                   struct.unpack_from("<II", b, table + i * 40 + 8)[0] for i in range(count))
    rva = align(last_rva, sect_align)
    size = mib << 20
    raw = align(len(b), file_align)
    b.extend(b"\0" * (raw - len(b)))
    struct.pack_into("<8sIIIIIIHHI", b, new, b".big", size, rva, size, raw, 0, 0, 0, 0,
                     0x40000040)  # initialised data, readable
    struct.pack_into("<H", b, coff + 2, count + 1)
    struct.pack_into("<I", b, opt + 56, align(rva + size, sect_align))  # SizeOfImage
    init = struct.unpack_from("<I", b, opt + 8)[0]
    struct.pack_into("<I", b, opt + 8, (init + size) & 0xFFFFFFFF)
    with open(dst, "wb") as f:
        f.write(b)
        words = 1 << 18  # a megabyte at a time
        for m in range(mib):
            base = m * words
            f.write(struct.pack("<%dI" % words,
                                *(((base + i) * MULT) & 0xFFFFFFFF for i in range(words))))
    print(f"  {dst}: .big at RVA {rva:#x}, {mib} MiB")


if __name__ == "__main__":
    main()
