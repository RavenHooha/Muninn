"""Puts a version resource in each of Muninn's own Windows libraries.

A program asks a system library's file which version it is - Chromium
asks kernel32.dll and stops if there is no answer - and the answer is a
resource the linker puts in the file. Rust's build has no step for one,
so this adds it to what the build made: a `.rsrc` section at the end,
holding one RT_VERSION resource. A file that has resources already is
left alone, so running this twice does nothing.

The version is the Windows that Muninn answers as, in the numbers
`GetVersionEx` gives (userland/kernel32), and the names say what the file
is: Muninn's.

kernel32 is not a file of this kind (tools/mkshim.py), so version.dll
carries its version for it, as the version resource numbered 2.

Run by xtask, after the libraries are built.
"""
import io
import os
import struct
import sys

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from programs import LIBRARIES, built_path

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))

VERSION = (10, 0, 19045, 0)
ENGLISH, UTF16 = 0x0409, 1200
RT_VERSION = 16


def pad(data):
    return data + b"\0" * (-len(data) % 4)


def block(name, value=b"", inside=(), text=False):
    """One block of the tree: lengths, name, value, and blocks inside."""
    count = len(value) // 2 if text else len(value)
    body = pad(b"\0" * 6 + name.encode("utf-16-le") + b"\0\0") + value
    for one in inside:
        body = pad(body) + one
    return struct.pack("<3H", len(body), count, int(text)) + body[6:]


def version_info(file_name):
    dotted = ".".join(map(str, VERSION))
    high, low = VERSION[0] << 16 | VERSION[1], VERSION[2] << 16 | VERSION[3]
    # The numbers: signature, structure version, file and product
    # version, no flags, 32-bit Windows NT, a library, no date.
    numbers = struct.pack("<13I", 0xFEEF04BD, 0x10000, high, low, high, low, 0x3F, 0, 0x40004, 2, 0, 0, 0)
    strings = [
        ("CompanyName", "Muninn"),
        ("FileDescription", f"Muninn's {file_name}"),
        ("FileVersion", dotted),
        ("InternalName", file_name),
        ("OriginalFilename", file_name),
        ("ProductName", "Muninn"),
        ("ProductVersion", dotted),
    ]
    table = block(f"{ENGLISH:04X}{UTF16:04X}", inside=[
        block(k, (v + "\0").encode("utf-16-le"), text=True) for k, v in strings], text=True)
    return block("VS_VERSION_INFO", numbers, [
        block("StringFileInfo", inside=[table], text=True),
        block("VarFileInfo", inside=[block("Translation", struct.pack("<2H", ENGLISH, UTF16))], text=True),
    ])


def directory(entries):
    return struct.pack("<4I", 0, 0, 0, len(entries) << 16) + b"".join(struct.pack("<2I", *e) for e in entries)


def resources(address, trees):
    """A `.rsrc` section: type, then number, then language, then where."""
    deeper = 1 << 31
    n = len(trees)
    languages = 24 + 16 + 8 * n
    leaves = languages + 24 * n
    out = directory([(RT_VERSION, 24 | deeper)])
    out += directory([(i + 1, languages + 24 * i | deeper) for i in range(n)])
    for i in range(n):
        out += directory([(ENGLISH, leaves + 16 * i)])
    at = leaves + 16 * n
    data = b""
    for tree in trees:
        out += struct.pack("<4I", address + at + len(data), len(tree), 0, 0)
        data += tree + b"\0" * (-len(tree) % 8)
    return out + data


def stamp(path, trees):
    """Adds the section. True if it did, False if there were resources."""
    with io.open(path, "r+b") as f:
        image = bytearray(f.read())
        pe = struct.unpack_from("<I", image, 60)[0]
        count, optional_size = struct.unpack_from("<H12xH", image, pe + 6)
        optional = pe + 24
        if image[pe:pe + 4] != b"PE\0\0" or struct.unpack_from("<H", image, optional)[0] != 0x20B:
            sys.exit(f"{path}: not a 64-bit Windows library")
        entry = optional + 112 + 8 * 2
        if struct.unpack_from("<I", image, entry)[0]:
            return False
        section_align, file_align = struct.unpack_from("<2I", image, optional + 32)
        headers = struct.unpack_from("<I", image, optional + 60)[0]
        table = optional + optional_size
        new = table + 40 * count
        if new + 40 > headers or any(image[new:new + 40]):
            sys.exit(f"{path}: no room for another section")
        last = struct.unpack_from("<4I", image, new - 40 + 8)
        address = -(-(last[1] + max(last[0], last[2])) // section_align) * section_align
        body = resources(address, trees)
        size = -(-len(body) // file_align) * file_align
        offset = -(-len(image) // file_align) * file_align
        image += b"\0" * (offset - len(image)) + body + b"\0" * (size - len(body))
        # Initialised data, to be read.
        struct.pack_into("<8s6I2HI", image, new, b".rsrc", len(body), address, size, offset, 0, 0, 0, 0, 0x40000040)
        struct.pack_into("<H", image, pe + 6, count + 1)
        struct.pack_into("<2I", image, entry, address, len(body))
        initialised = struct.unpack_from("<I", image, optional + 8)[0]
        struct.pack_into("<I", image, optional + 8, initialised + size)
        end = -(-(address + len(body)) // section_align) * section_align
        struct.pack_into("<I", image, optional + 56, end)
        # In place: cargo's two names for this file are one file, and it
        # puts the other back if they stop being.
        f.seek(0)
        f.write(image)
    return True


def main():
    done = 0
    for crate, triple, built, name in LIBRARIES:
        trees = [version_info(name.lower())]
        if crate == "version":
            trees.append(version_info("kernel32.dll"))
        done += stamp(built_path(ROOT, crate, triple, built), trees)
    print(f"version resources: {done} added")


if __name__ == "__main__":
    main()
