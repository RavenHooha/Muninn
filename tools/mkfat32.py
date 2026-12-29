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

# From tools/programs.py, because the stick tool writes the same bytes
# and the two had drifted - see HELLO_TEXT there.
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import programs
payload = programs.HELLO_TEXT

files = [("HELLO", "TXT", payload)]

# The program, if it has been built. Not an error when it has not:
# the filesystem checks do not depend on it, and the loader says so
# for itself when it looks and finds nothing.
prog = os.path.join(os.path.dirname(os.path.dirname(os.path.abspath(__file__))),
                    "target", "HELLO.HK")
if os.path.exists(prog):
    files.append(("HELLO", "HK", io.open(prog, "rb").read()))

# Every program and library the image carries, read from one list that
# the stick tool reads too - see tools/programs.py for why it is not
# written out here.
root = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import programs

for crate, triple, built, on_disk in programs.PROGRAMS:
    path = programs.built_path(root, crate, triple, built)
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

for crate, built, on_disk in programs.C_PROGRAMS:
    path = programs.c_built_path(root, crate, built)
    if os.path.exists(path):
        stem, _, extension = on_disk.rpartition(".")
        files.append((stem, extension, io.open(path, "rb").read()))

# The libraries. A C runtime as a real library the loader finds rather
# than a table the kernel carries, and three more a real program asks
# for and this system mostly cannot answer - they exist so it can start
# and be told no. From the same list as the programs.
for crate, triple, built, on_disk in programs.LIBRARIES:
    path = programs.built_path(root, crate, triple, built)
    if os.path.exists(path):
        stem, _, extension = on_disk.rpartition(".")
        files.append((stem, extension, io.open(path, "rb").read()))

shim = os.path.join(root, "target", "KERNEL32.SHM")
if os.path.exists(shim):
    files.append(("KERNEL32", "SHM", io.open(shim, "rb").read()))

# The test registry hive, where crypt32 looks for the machine's root
# store when the Windows directory is C:\ - which it is here, with no
# Windows partition: \System32\config\SOFTWARE. Made by
# tools/tlstest/mkpki.py. Only this image, the emulator's own disk,
# carries it: tools/programs.py does not list it, so the stick the
# laptop boots from never does, and the test root in it is trusted
# nowhere but here.
hive = os.path.join(root, "target", "tlstest", "SOFTWARE")
directories = []
if os.path.exists(hive):
    directories.append((("SYSTEM32", "CONFIG"), [("SOFTWARE", "", io.open(hive, "rb").read())]))

def put_fat(i, v):
    for n in range(FATS):
        at = (RESERVED + n * fat_sectors) * SECTOR + i * 4
        struct.pack_into("<I", img, at, v)

put_fat(0, 0x0FFFFFF8)   # media descriptor
put_fat(1, 0x0FFFFFFF)   # end of chain marker
put_fat(2, 0x0FFFFFFF)   # root directory, which grows as it fills

def entry(name, ext, cluster, size, attr=0x20):
    e = bytearray(32)
    e[0:8] = name.ljust(8).encode()
    e[8:11] = ext.ljust(3).encode()
    e[11] = attr
    struct.pack_into("<H", e, 20, cluster >> 16)
    struct.pack_into("<H", e, 26, cluster & 0xFFFF)
    struct.pack_into("<I", e, 28, size)
    return e

def lfn_entries(text, shortname):
    """The long-name records that go before a short entry, last piece
    first - as tools/mkstick.py writes them, where the format is
    explained."""
    s = 0
    for b in shortname.encode():
        s = (((s & 1) << 7) + (s >> 1) + b) & 0xFF
    chunks = [text[i:i + 13] for i in range(0, len(text), 13)] or [""]
    out = []
    for i, chunk in enumerate(chunks):
        e = bytearray(32)
        e[0] = (i + 1) | (0x40 if i == len(chunks) - 1 else 0)
        e[11] = 0x0F
        e[13] = s
        padded = chunk + "\0" + "\uffff" * (13 - len(chunk) - 1)
        u = padded[:13].encode("utf-16-le")
        e[1:11] = u[0:10]
        e[14:26] = u[10:22]
        e[28:32] = u[22:26]
        out.append(e)
    return list(reversed(out))


CLUSTER = SPC * SECTOR

# Cluster 2 is the root directory; everything else is laid down after
# it, each file taking as many clusters as it needs and chained through
# the FAT the way a reader will follow it.
next_cluster_box = [3]
listed = []
slot = 0
root_cluster = 2
aliases = 0


def in_root(record):
    """One more record in the root directory, and one more cluster chained
    to it when the last is full."""
    global slot, root_cluster
    per = CLUSTER // 32
    if slot == per:
        more = next_cluster_box[0]
        next_cluster_box[0] += 1
        put_fat(root_cluster, more)
        put_fat(more, 0x0FFFFFFF)
        root_cluster, slot = more, 0
    at = (data_start + (root_cluster - 2) * SPC) * SECTOR + slot * 32
    img[at:at + 32] = record
    slot += 1


for name, ext, data in files:
    need = max(1, (len(data) + CLUSTER - 1) // CLUSTER)
    first = next_cluster_box[0]
    next_cluster_box[0] += need
    for n in range(need):
        c = first + n
        put_fat(c, 0x0FFFFFFF if n == need - 1 else c + 1)
        at = (data_start + (c - 2) * SPC) * SECTOR
        img[at:at + CLUSTER] = data[n * CLUSTER:(n + 1) * CLUSTER].ljust(CLUSTER, b"\0")
    records = []
    if len(name) > 8 or len(ext) > 3:
        # A name that is not 8.3 (UIAutomationCore.dll): a long name, and
        # an alias of the usual shape for readers that know only short
        # ones. Numbered across the volume, so no two aliases collide.
        aliases += 1
        tail = f"~{aliases}"
        short_name = name[:8 - len(tail)].upper() + tail
        short_ext = ext[:3].upper()
        records += lfn_entries(f"{name}.{ext}" if ext else name,
                               short_name.ljust(8) + short_ext.ljust(3))
        records.append(entry(short_name, short_ext, first, len(data)))
    else:
        records.append(entry(name, ext, first, len(data)))
    for r in records:
        in_root(r)
    listed.append(f"{name}.{ext} = {len(data)} bytes over {need} cluster(s)")

# Subdirectories: a cluster of entries each, "." and ".." first, chained
# from the directory above the way a reader walks down a path.
def place(data):
    need = max(1, (len(data) + CLUSTER - 1) // CLUSTER)
    first = next_cluster_box[0]
    for n in range(need):
        c = first + n
        put_fat(c, 0x0FFFFFFF if n == need - 1 else c + 1)
        at = (data_start + (c - 2) * SPC) * SECTOR
        img[at:at + CLUSTER] = data[n * CLUSTER:(n + 1) * CLUSTER].ljust(CLUSTER, b"\0")
    next_cluster_box[0] += need
    return first


for path, contents in directories:
    # Clusters for each level first, so each can name its parent.
    clusters = []
    for level in path:
        clusters.append(next_cluster_box[0])
        put_fat(next_cluster_box[0], 0x0FFFFFFF)
        next_cluster_box[0] += 1
    files_at = [(n, e, place(d), len(d)) for n, e, d in contents]
    for depth, level in enumerate(path):
        c = clusters[depth]
        parent = clusters[depth - 1] if depth else 0
        entries = [entry(".", "", c, 0, 0x10), entry("..", "", parent, 0, 0x10)]
        if depth + 1 < len(path):
            entries.append(entry(path[depth + 1], "", clusters[depth + 1], 0, 0x10))
        else:
            entries += [entry(n, e, first, size) for n, e, first, size in files_at]
        at = (data_start + (c - 2) * SPC) * SECTOR
        for i, e in enumerate(entries):
            img[at + i * 32:at + (i + 1) * 32] = e
    in_root(entry(path[0], "", clusters[0], 0, 0x10))
    listed.append("\\".join(path) + "\\" + ", ".join(n for n, _, _ in contents))

io.open(PATH, "wb").write(img)
print(f"{PATH}: {TOTAL} sectors, {clusters} clusters, "
      f"fat at {RESERVED}, data at {data_start}")
for line in listed:
    print(f"  {line}")
