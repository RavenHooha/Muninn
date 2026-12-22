"""Builds a USB stick that looks like a real one, not like a fixture.

tools/mkfat32.py makes a bare FAT32 volume starting at sector zero, which
is the easy case and the one the kernel already passed. A stick anybody
actually owns is partitioned, carries an FSInfo sector, has long filename
entries in its root, has had files deleted from it, and has stale bytes
sitting behind the end-of-directory marker from the files that are gone.

Every one of those is a way a filesystem writer can be wrong while
looking right on a fixture. So this builds all of them on purpose:

  - an MBR at sector 0 with one partition of type 0x0C at LBA 2048
  - FSInfo with a free-cluster hint, so the hint path is exercised
  - a volume label, a long filename run, and a deleted entry in the root
  - 0xDE padding behind the directory terminator, which must stay unread

Layout mirrors what Windows produces: 512-byte sectors, 4 KiB clusters,
32 reserved sectors, two copies of the table.
"""
import io, os, struct, sys

PATH = sys.argv[1] if len(sys.argv) > 1 else "target/muninn-stick.img"
SECTOR, SPC, RESERVED, FATS = 512, 8, 32, 2
PART_START = 2048
VOLUME_SECTORS = 256 * 1024 * 1024 // SECTOR
TOTAL = PART_START + VOLUME_SECTORS

clusters = (VOLUME_SECTORS - RESERVED) // SPC
fat_sectors = (clusters * 4 + SECTOR - 1) // SECTOR
data_start = RESERVED + FATS * fat_sectors

img = bytearray(TOTAL * SECTOR)


def put(off, data):
    img[off:off + len(data)] = data


# ---- the master boot record ------------------------------------------
mbr = bytearray(SECTOR)
# One entry at 0x1BE. Bootable, type 0x0C (FAT32 with INT13 extensions),
# which is exactly what Windows writes onto a install stick.
entry = bytearray(16)
entry[0] = 0x80
entry[4] = 0x0C
struct.pack_into("<I", entry, 8, PART_START)
struct.pack_into("<I", entry, 12, VOLUME_SECTORS)
mbr[0x1BE:0x1CE] = entry
struct.pack_into("<H", mbr, 510, 0xAA55)
put(0, mbr)

VOL = PART_START * SECTOR

# ---- the volume boot record ------------------------------------------
bs = bytearray(SECTOR)
bs[0:3] = b"\xEB\x58\x90"
bs[3:11] = b"MSWIN4.1"
struct.pack_into("<H", bs, 11, SECTOR)
bs[13] = SPC
struct.pack_into("<H", bs, 14, RESERVED)
bs[16] = FATS
struct.pack_into("<H", bs, 17, 0)      # FAT32 keeps no fixed root
struct.pack_into("<H", bs, 19, 0)      # the 16-bit total is unused
bs[21] = 0xF8                          # fixed disk
struct.pack_into("<H", bs, 22, 0)      # 16-bit FAT size unused
struct.pack_into("<H", bs, 24, 63)
struct.pack_into("<H", bs, 26, 255)
struct.pack_into("<I", bs, 28, PART_START)   # hidden sectors before us
struct.pack_into("<I", bs, 32, VOLUME_SECTORS)
struct.pack_into("<I", bs, 36, fat_sectors)
struct.pack_into("<H", bs, 40, 0)
struct.pack_into("<H", bs, 42, 0)
struct.pack_into("<I", bs, 44, 2)      # root cluster
struct.pack_into("<H", bs, 48, 1)      # FSInfo sector
struct.pack_into("<H", bs, 50, 6)      # backup boot sector
bs[64] = 0x80
bs[66] = 0x29
struct.pack_into("<I", bs, 67, 0x1234ABCD)
bs[71:82] = b"ESD-USB    "
bs[82:90] = b"FAT32   "
struct.pack_into("<H", bs, 510, 0xAA55)
put(VOL, bs)
put(VOL + 6 * SECTOR, bs)              # the backup copy Windows keeps

# ---- FSInfo ----------------------------------------------------------
# The hint deliberately points past the clusters in use, which is what a
# real volume's hint does and what makes the fast path worth having.
fsi = bytearray(SECTOR)
struct.pack_into("<I", fsi, 0, 0x41615252)
struct.pack_into("<I", fsi, 484, 0x61417272)
struct.pack_into("<I", fsi, 488, clusters - 7)   # free count
struct.pack_into("<I", fsi, 492, 7)              # next free cluster
struct.pack_into("<I", fsi, 508, 0xAA550000)
put(VOL + SECTOR, fsi)

# ---- the allocation table --------------------------------------------
# Clusters 2 (root), 3 (HELLO.TXT), 4-5 (the long-named file),
# 6 (AUTORUN.TXT).
END = 0x0FFFFFFF
chain = {2: END, 3: END, 4: 5, 5: END, 6: END}
for fat in range(FATS):
    at = VOL + (RESERVED + fat * fat_sectors) * SECTOR
    struct.pack_into("<I", img, at + 0, 0x0FFFFFF8)
    struct.pack_into("<I", img, at + 4, END)
    for c, v in chain.items():
        struct.pack_into("<I", img, at + c * 4, v)


def cluster_offset(c):
    return VOL + (data_start + (c - 2) * SPC) * SECTOR


def short_entry(name, ext, cluster, size, attr=0x20):
    e = bytearray(32)
    e[0:8] = name.ljust(8).encode()
    e[8:11] = ext.ljust(3).encode()
    e[11] = attr
    struct.pack_into("<H", e, 20, (cluster >> 16) & 0xFFFF)
    struct.pack_into("<H", e, 26, cluster & 0xFFFF)
    struct.pack_into("<I", e, 28, size)
    return e


def lfn_entries(text, shortname):
    """The long-name run that precedes a short entry, newest first."""
    # The checksum ties the run to its short entry; a mismatched one is
    # ignored, which would hide the very thing being tested.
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
        padded = chunk + "\0" + "￿" * (13 - len(chunk) - 1)
        u = padded[:13].encode("utf-16-le")
        e[1:11] = u[0:10]
        e[14:26] = u[10:22]
        e[28:32] = u[22:26]
        out.append(e)
    return list(reversed(out))


# ---- the root directory ----------------------------------------------
root = bytearray(SPC * SECTOR)
# Stale bytes everywhere first. Everything past the terminator must stay
# unread; filling with zeros would make the test pass for free.
for i in range(len(root)):
    root[i] = 0xDE

pos = 0


hello = b"Muninn read this off a partitioned stick, past an MBR.\n"

# So the emulator puts itself away.
#
# Without this the shell opens a prompt and QEMU sits there until
# something kills it, which meant every suite run needed a timeout, died
# with exit 143, and left a QEMU process behind to be found later. The
# checks all run before the shell starts, so a `poweroff` here costs
# nothing and the run ends with an exit code that means something.
#
# Not the real stick's AUTORUN.TXT, which tools/firmware.py writes and
# which drives the graphics card. This volume is the emulator's and the
# emulator has no card.
autorun = (
    b"# The emulator's own, written by tools/mkstick.py. The checks have\r\n"
    b"# already run by the time the shell reads this; this is only so\r\n"
    b"# that QEMU exits instead of waiting at a prompt nobody is at.\r\n"
    b"poweroff\r\n"
)
# An experiment can say what the emulator runs instead - commands
# separated by semicolons in MUNINN_AUTORUN - which is how a downloaded
# program gets started in QEMU without anyone at the prompt. Without
# poweroff at the end, QEMU stays up until the tool that started it
# ends it.
if os.environ.get("MUNINN_AUTORUN"):
    autorun = (
        b"# The emulator's own, from MUNINN_AUTORUN, written by tools/mkstick.py.\r\n"
        + b"".join(c.strip().encode("ascii") + b"\r\n"
                   for c in os.environ["MUNINN_AUTORUN"].split(";") if c.strip())
    )


def add(entry):
    global pos
    root[pos:pos + 32] = entry
    pos += 32


add(short_entry("ESD-USB", "", 0, 0, attr=0x08))        # volume label
add(short_entry("HELLO", "TXT", 3, len(hello)))
for e in lfn_entries("a long file name.txt", "ALONGF~1TXT"):
    add(e)
add(short_entry("ALONGF~1", "TXT", 4, 5000))
add(short_entry("AUTORUN", "TXT", 6, len(autorun)))
# MUNINN_QUICK puts an empty QUICK.TXT here, which makes the kernel take
# the quick boot even in the emulator - the only way to run that path
# anywhere but the laptop. Empty, so it needs no cluster.
if os.environ.get("MUNINN_QUICK"):
    add(short_entry("QUICK", "TXT", 0, 0))
# A deleted slot is the easy place for a new file to land, which means
# leaving one here hides the hard case. Pass --no-deleted to force the
# writer to claim the end-of-directory marker instead.
if "--no-deleted" not in sys.argv:
    deleted = short_entry("GONE", "TXT", 0, 0)
    deleted[0] = 0xE5                                    # a deleted file
    add(deleted)
add(bytearray(32))                                       # the terminator

put(cluster_offset(2), root)

# ---- file contents ---------------------------------------------------
# The size in the directory entry is this length and not a constant.
# They had drifted: the entry said 85 and the text was 55, padded out
# with thirty spaces so the two agreed - which they did, and which meant
# the file was thirty bytes of nothing and the line printed below said
# otherwise.
put(cluster_offset(3), hello)
put(cluster_offset(4), bytes(5000)[:SPC * SECTOR])
put(cluster_offset(6), autorun)

io.open(PATH, "wb").write(img)
print(f"{PATH}: partition at LBA {PART_START}, {VOLUME_SECTORS} sectors, "
      f"{clusters} clusters, fat at {RESERVED}, data at {data_start}, "
      f"free hint 7, HELLO.TXT = {len(hello)} bytes, "
      f"AUTORUN.TXT = {len(autorun)} bytes")
