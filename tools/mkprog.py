"""Builds a user program and wraps it in Muninn's executable format.

The format is deliberately the smallest thing that is still honest: a
header, a table of segments, and the bytes. No relocations, because the
program is linked for the address it is loaded at. No symbols, no
imports, no dynamic anything. PE and ELF both do far more, and doing
far more is the reason neither of them is a good first loader - every
field is one more thing that can be subtly wrong while the machine
says nothing useful about it.

  magic    4   "MUNI"
  version  2   1
  segments 2   how many follow
  entry    8   virtual address to start at
  reserved 8

then, per segment:

  vaddr       8
  file_offset 8   where its bytes are in this file
  file_size   8   how many there are
  mem_size    8   how much space it occupies once loaded; the difference
                  is zeroed, which is what .bss is
  flags       8   1 read, 2 write, 4 execute
"""
import io
import os
import struct
import subprocess
import sys

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
CRATE = os.path.join(ROOT, "userland", "hello")
OUT = os.path.join(ROOT, "target", "HELLO.HK")

TOOLS = os.path.expanduser(
    "~/.rustup/toolchains/nightly-x86_64-pc-windows-msvc/lib/rustlib/"
    "x86_64-pc-windows-msvc/bin")
NM = os.path.join(TOOLS, "llvm-nm.exe")
OBJCOPY = os.path.join(TOOLS, "llvm-objcopy.exe")

R, W, X = 1, 2, 4
HEADER = struct.Struct("<4sHHQQ")
SEGMENT = struct.Struct("<QQQQQ")


def build():
    r = subprocess.run(["cargo", "+nightly", "build", "--release"],
                       cwd=CRATE)
    if r.returncode != 0:
        sys.exit("the program did not build")
    return os.path.join(CRATE, "target", "x86_64-unknown-none",
                        "release", "hello")


def symbols(elf):
    out = subprocess.run([NM, elf], capture_output=True, text=True).stdout
    found = {}
    for line in out.splitlines():
        parts = line.split()
        if len(parts) == 3:
            found[parts[2]] = int(parts[0], 16)
    return found


def main():
    elf = build()
    s = symbols(elf)
    for want in ("_start", "__rx_start", "__rx_end", "__rw_start",
                 "__data_end", "__rw_end"):
        if want not in s:
            sys.exit(f"the program has no {want} - check link.ld")

    flat = os.path.join(ROOT, "target", "hello.bin")
    subprocess.run([OBJCOPY, "-O", "binary", elf, flat], check=True)
    image = io.open(flat, "rb").read()

    base = s["__rx_start"]
    rx_len = s["__rx_end"] - s["__rx_start"]
    data_len = s["__data_end"] - s["__rw_start"]
    rw_mem = s["__rw_end"] - s["__rw_start"]

    # objcopy lays the image out by address from the lowest section, so
    # an offset in the file is its address less the base - including the
    # alignment gap, which it has already filled with zeroes.
    rx_off = 0
    rw_off = s["__rw_start"] - base

    payload = image
    first = HEADER.size + 2 * SEGMENT.size
    out = bytearray()
    out += HEADER.pack(b"MUNI", 1, 2, s["_start"], 0)
    out += SEGMENT.pack(base, first + rx_off, rx_len, rx_len, R | X)
    out += SEGMENT.pack(s["__rw_start"], first + rw_off, data_len, rw_mem, R | W)
    out += payload

    io.open(OUT, "wb").write(out)
    print(f"{OUT}: entry {s['_start']:#x}, "
          f"rx {rx_len} bytes at {base:#x}, "
          f"rw {data_len} of {rw_mem} bytes at {s['__rw_start']:#x}, "
          f"{len(out)} bytes total")


if __name__ == "__main__":
    main()
