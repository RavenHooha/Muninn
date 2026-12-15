"""Writes a small FAT32 volume with one file in it.

A fixture for the kernel's reader. Deliberately boring: 512-byte
sectors, 8 sectors to a cluster, two copies of the table like every
other FAT volume, so that anything able to read FAT32 can read this —
including the laptop it will eventually be carried to.
"""
import io
import os, struct, sys

PATH = sys.argv[1] if len(sys.argv) > 1 else "target/muninn-disk.img"
SECTOR, SPC, RESERVED, FATS = 512, 8, 32, 2
TOTAL = 64 * 1024 * 1024 // SECTOR

clusters = (TOTAL - RESERVED) // SPC
fat_sectors = (clusters * 4 + SECTOR - 1) // SECTOR
data_start = RESERVED + FATS * fat_sectors

img = bytearray(TOTAL * SECTOR)

bs = bytearray(SECTOR)
bs[0:3] = b"\xEB\x58\x90"
bs[3:11] = b"MUNINN    "
struct.pack_into("<H", bs, 11, SECTOR)
bs[13] = SPC
struct.pack_into("<H", bs, 14, RESERVED)
bs[16] = FATS
struct.pack_into("<H", bs, 17, 0)      # FAT32 keeps root in a cluster
struct.pack_into("<H", bs, 19, 0)      # and the count in the 32-bit field
bs[21] = 0xF8
struct.pack_into("<H", bs, 22, 0)
struct.pack_into("<H", bs, 24, 63)
struct.pack_into("<H", bs, 26, 255)
struct.pack_into("<I", bs, 32, TOTAL)
struct.pack_into("<I", bs, 36, fat_sectors)
struct.pack_into("<I", bs, 44, 2)      # root directory cluster
struct.pack_into("<H", bs, 48, 1)      # fsinfo
struct.pack_into("<H", bs, 52, 6)      # backup boot sector
bs[64] = 0x80
bs[66] = 0x29
struct.pack_into("<I", bs, 67, 0x4845_4B41)
bs[71:82] = b"MUNINN       "
bs[82:90] = b"FAT32   "
struct.pack_into("<H", bs, 510, 0xAA55)
img[0:SECTOR] = bs
img[6 * SECTOR:7 * SECTOR] = bs        # the backup

payload = (b"Muninn read this off the disk.\n"
           b"Written by tools/mkfat32.py, read by kernel/src/fat.rs.\n")

files = [("HELLO", "TXT", payload)]

# The program, if it has been built. Not an error when it has not:
# the filesystem checks do not depend on it, and the loader says so
# for itself when it looks and finds nothing.
prog = os.path.join(os.path.dirname(os.path.dirname(os.path.abspath(__file__))),
                    "target", "HELLO.HK")
if os.path.exists(prog):
    files.append(("HELLO", "HK", io.open(prog, "rb").read()))

# Every program the image carries, as (crate, target triple, built
# file, name on the volume). One table rather than a stanza each: this
# list used to be written out ten times, and adding a program meant
# remembering all three places that name it - xtask to build it, this to
# pack it, and the artifact table to report it. A program added to xtask
# and not to this was built, reported as current, and then not found on
# the disk, which reads as the loader being broken rather than the file
# being absent. The two lists still have to agree; at least each is now
# one line.
root = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
PROGRAMS = [
    # A Windows binary built by a toolchain that has never heard of this
    # kernel.
    ("win", "x86_64-pc-windows-msvc", "winhello.exe", "WINHELLO.EXE"),
    ("realwin", None, "realwin.exe", "REALWIN.EXE"),
    # A Linux one, built by a toolchain that has never heard of this
    # kernel either - but which asks for nothing except system calls.
    ("linux", "x86_64-unknown-none", "linuxhello", "LINUX.ELF"),
    # And one built by a real Linux toolchain, which knows nothing of
    # this kernel and brings a whole C runtime with it.
    ("muslhello", "x86_64-unknown-linux-musl", "muslhello", "MUSL.ELF"),
    # A real DLL, whose export directory was laid out by MSVC rather
    # than by a tool of ours that agrees with our reader by
    # construction.
    ("testdll", "x86_64-pc-windows-msvc", "muninn.dll", "MUNINN.DLL"),
    # And the program that imports from it, whose import table names two
    # libraries rather than one.
    ("dlluser", "x86_64-pc-windows-msvc", "dlluser.exe", "DLLUSER.EXE"),
    # And one with two threads in it.
    ("threads", "x86_64-pc-windows-msvc", "threads.exe", "THREADS.EXE"),
    # And one that starts another program.
    ("launcher", "x86_64-pc-windows-msvc", "launcher.exe", "LAUNCHER.EXE"),
    # And one that reads its command line and its input.
    ("args", "x86_64-pc-windows-msvc", "args.exe", "ARGS.EXE"),
    # And one that churns the heap harder than a bump allocator
    # survives.
    ("heaptest", "x86_64-pc-windows-msvc", "heaptest.exe", "HEAPTEST.EXE"),
    # And one that does nothing but enumerate a directory, which is how
    # a failing directory search gets separated from the program that
    # was failing to do one.
    ("finddir", "x86_64-pc-windows-msvc", "finddir.exe", "FINDDIR.EXE"),
    # And one that makes a region of memory, starts a copy of itself, and
    # checks that what the copy wrote came back - which is only true if
    # both were looking at the same physical frames.
    ("shared", "x86_64-pc-windows-msvc", "shared.exe", "SHARED.EXE"),
    # And one that writes down a pipe in one process and reads it in
    # another.
    ("pipetest", "x86_64-pc-windows-msvc", "pipetest.exe", "PIPETEST.EXE"),
    # And one that asks for its C runtime the way a binary built in the
    # last decade does - from ucrtbase and the api-ms-win-crt-* pieces
    # rather than from msvcrt by name.
    ("modern", "x86_64-pc-windows-msvc", "modern.exe", "MODERN.EXE"),
]

for crate, triple, built, on_disk in PROGRAMS:
    parts = [root, "userland", crate, "target"]
    if triple:
        parts.append(triple)
    parts += ["release", built]
    path = os.path.join(*parts)
    if os.path.exists(path):
        stem, _, extension = on_disk.rpartition(".")
        files.append((stem, extension, io.open(path, "rb").read()))

# Anything dropped in target/downloaded, which is where a program that
# came from somewhere else goes. Not in the repository - it is not ours
# to redistribute - and not required to be there, so a clone without it
# builds the same image minus one file.
downloaded = os.path.join(root, "target", "downloaded")
if os.path.isdir(downloaded):
    for entry in sorted(os.listdir(downloaded)):
        stem, _, extension = entry.rpartition(".")
        if not stem:
            continue
        name = stem.upper()[:8]
        files.append((name, extension.upper()[:3],
                      io.open(os.path.join(downloaded, entry), "rb").read()))

# A C runtime, as a real library the loader finds rather than a table
# the kernel carries.
msvcrt = os.path.join(root, "userland", "msvcrt", "target",
                      "x86_64-pc-windows-msvc", "release", "msvcrt.dll")
if os.path.exists(msvcrt):
    files.append(("MSVCRT", "DLL", io.open(msvcrt, "rb").read()))

# And the program that checks it against the standard.
crttest = os.path.join(root, "userland", "crttest", "target",
                       "x86_64-pc-windows-msvc", "release", "crttest.exe")
if os.path.exists(crttest):
    files.append(("CRTTEST", "EXE", io.open(crttest, "rb").read()))

# The libraries a real program asks for and this system mostly
# cannot answer. They exist so it can start and be told no.
advapi32 = os.path.join(root, "userland", "advapi32", "target",
            "x86_64-pc-windows-msvc", "release", "advapi32.dll")
if os.path.exists(advapi32):
    files.append(("ADVAPI32", "DLL", io.open(advapi32, "rb").read()))

user32 = os.path.join(root, "userland", "user32", "target",
          "x86_64-pc-windows-msvc", "release", "user32.dll")
if os.path.exists(user32):
    files.append(("USER32", "DLL", io.open(user32, "rb").read()))

ws2_32 = os.path.join(root, "userland", "ws2_32", "target",
          "x86_64-pc-windows-msvc", "release", "ws2_32.dll")
if os.path.exists(ws2_32):
    files.append(("WS2_32", "DLL", io.open(ws2_32, "rb").read()))

shim = os.path.join(root, "target", "KERNEL32.SHM")
if os.path.exists(shim):
    files.append(("KERNEL32", "SHM", io.open(shim, "rb").read()))

def put_fat(i, v):
    for n in range(FATS):
        at = (RESERVED + n * fat_sectors) * SECTOR + i * 4
        struct.pack_into("<I", img, at, v)

put_fat(0, 0x0FFFFFF8)   # media descriptor
put_fat(1, 0x0FFFFFFF)   # end of chain marker
put_fat(2, 0x0FFFFFFF)   # root directory, one cluster

def entry(name, ext, cluster, size, attr=0x20):
    e = bytearray(32)
    e[0:8] = name.ljust(8).encode()
    e[8:11] = ext.ljust(3).encode()
    e[11] = attr
    struct.pack_into("<H", e, 20, cluster >> 16)
    struct.pack_into("<H", e, 26, cluster & 0xFFFF)
    struct.pack_into("<I", e, 28, size)
    return e

CLUSTER = SPC * SECTOR
root = data_start * SECTOR

# Cluster 2 is the root directory; everything else is laid down after
# it, each file taking as many clusters as it needs and chained through
# the FAT the way a reader will follow it.
next_cluster = 3
listed = []
for i, (name, ext, data) in enumerate(files):
    need = max(1, (len(data) + CLUSTER - 1) // CLUSTER)
    first = next_cluster
    for n in range(need):
        c = first + n
        put_fat(c, 0x0FFFFFFF if n == need - 1 else c + 1)
        at = (data_start + (c - 2) * SPC) * SECTOR
        img[at:at + CLUSTER] = data[n * CLUSTER:(n + 1) * CLUSTER].ljust(CLUSTER, b"\0")
    img[root + i * 32:root + (i + 1) * 32] = entry(name, ext, first, len(data))
    listed.append(f"{name}.{ext} = {len(data)} bytes over {need} cluster(s)")
    next_cluster += need

io.open(PATH, "wb").write(img)
print(f"{PATH}: {TOTAL} sectors, {clusters} clusters, "
      f"fat at {RESERVED}, data at {data_start}")
for line in listed:
    print(f"  {line}")
