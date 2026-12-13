"""Builds the kernel32 shim and writes its export table into it.

The table has to say where each function ended up, and only the linker
knows that. So the linker script leaves two kilobytes empty at the
front of the image and this fills them in from the symbols the link
actually produced. Nothing has to agree with anything by hand, and
adding a function to the shim is one line in one place.

  magic    4   "SHIM"
  count    4
then, per export:
  name    32   NUL-padded
  address  8   where it is, once mapped
"""
import io
import os
import struct
import subprocess
import sys

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
CRATE = os.path.join(ROOT, "userland", "kernel32")
OUT = os.path.join(ROOT, "target", "KERNEL32.SHM")

TOOLS = os.path.expanduser(
    "~/.rustup/toolchains/nightly-x86_64-pc-windows-msvc/lib/rustlib/"
    "x86_64-pc-windows-msvc/bin")
NM = os.path.join(TOOLS, "llvm-nm.exe")
OBJCOPY = os.path.join(TOOLS, "llvm-objcopy.exe")

# Every function the shim provides. Named here so that a typo is a
# build failure rather than an import that silently resolves to
# nothing.
WANTED = [
    "GetStdHandle", "WriteConsoleA", "WriteConsoleW",
    "CreateFileW", "ReadFile", "GetFileSize", "CloseHandle",
    "GetProcessHeap", "HeapAlloc", "HeapFree", "VirtualAlloc",
    "ExitProcess", "GetLastError", "SetLastError",
    "GetTickCount", "GetCommandLineW", "GetCurrentProcessId", "Sleep",
]

TABLE_AT = 0
TABLE_SIZE = 0x800
HEADER = struct.Struct("<4sI")
ENTRY = struct.Struct("<32sQ")


def main():
    r = subprocess.run(["cargo", "+nightly", "build", "--release"], cwd=CRATE)
    if r.returncode != 0:
        sys.exit("the shim did not build")
    elf = os.path.join(CRATE, "target", "x86_64-unknown-none",
                       "release", "kernel32")

    out = subprocess.run([NM, elf], capture_output=True, text=True).stdout
    symbols = {}
    for line in out.splitlines():
        parts = line.split()
        if len(parts) == 3:
            symbols[parts[2]] = int(parts[0], 16)

    missing = [w for w in WANTED if w not in symbols]
    if missing:
        sys.exit(f"the shim does not export: {', '.join(missing)}")
    if "__shim_table" not in symbols:
        sys.exit("link.ld reserved no room for the table")

    flat = os.path.join(ROOT, "target", "kernel32.bin")
    subprocess.run([OBJCOPY, "-O", "binary", elf, flat], check=True)

    # objcopy lays the image out from the lowest *section*, and the
    # space link.ld reserves for the table is not a section - it is a
    # hole. So the flat file starts at the code, and the table bytes
    # go in front of it to put file offset zero back at the base.
    # Without this the table is written over the first instructions and
    # the first call into the shim executes it.
    image = bytearray(b"\0" * TABLE_SIZE) + bytearray(io.open(flat, "rb").read())

    need = HEADER.size + len(WANTED) * ENTRY.size
    if need > TABLE_SIZE:
        sys.exit(f"{len(WANTED)} exports need {need} bytes, link.ld reserves {TABLE_SIZE}")

    HEADER.pack_into(image, TABLE_AT, b"SHIM", len(WANTED))
    at = TABLE_AT + HEADER.size
    for w in WANTED:
        ENTRY.pack_into(image, at, w.encode(), symbols[w])
        at += ENTRY.size

    io.open(OUT, "wb").write(image)
    base = symbols["__shim_table"]
    first = min(symbols[w] for w in WANTED)
    if first < base + TABLE_SIZE:
        sys.exit(f"a function at {first:#x} is inside the table space at {base:#x}")
    print(f"{OUT}: {len(WANTED)} exports, {len(image)} bytes, based at {base:#x}")


if __name__ == "__main__":
    main()
