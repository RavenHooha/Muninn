"""Builds the emulator's second NVMe namespace: a GPT disk laid out the
way Windows lays out a laptop's drive, with the ntfscheck test volume as
its Windows partition.

    python tools/mkntfsdisk.py            (from the repository root)

Partitions, in order, each starting on a 1 MiB boundary:

  1  EFI system partition         1 MiB, a marker in it - never opened
  2  Microsoft reserved           1 MiB
  3  Basic data (NTFS)            target/ntfs/volume.img
  5  Muninn                       96 MiB of nothing, of Muninn's own partition
                                  type: the one stretch of this disk the
                                  kernel may write, as on the laptop
  4  muninn-manifest              target/ntfs/manifest.txt, raw: an 8-byte
                                  length, then the text. A type of its own,
                                  so nothing mistakes it for a volume.

The kernel finds the NTFS partition the way it finds it on the laptop,
checks what it reads against the manifest - which ntfs-3g wrote from the
same image - and must never write to any of it.

The volume comes from tools/ntfscheck/mkimage.sh, run in WSL. If there is
no volume yet this tries to make one; if WSL is not there it says so and
stops without failing the build: the NTFS checks are then absent, not
failed. The disk is only rebuilt when the volume or manifest is newer.
"""
import os
import struct
import subprocess
import sys
import uuid
import zlib

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
VOLUME = os.path.join(ROOT, "target", "ntfs", "volume.img")
MANIFEST = os.path.join(ROOT, "target", "ntfs", "manifest.txt")
OUT = os.path.join(ROOT, "target", "muninn-ntfs-disk.img")
EXTRA = os.path.join(ROOT, "target", "ntfs", "extra")
STAMP = os.path.join(ROOT, "target", "ntfs", "VERSION")
# Raised whenever what goes on the volume changes, so an old volume is
# made again rather than checked against expectations it predates.
VERSION = "3: files Windows keeps compressed"
# The library the large one is made from, and how large: past 300 MiB,
# so that loading it whole into a 256 MiB kernel heap could not work.
SMALL_DLL = os.path.join(ROOT, "userland", "testdll", "target", "x86_64-pc-windows-msvc", "release", "muninn.dll")
HUGE_MIB = 320

BLOCK = 512
MIB = 1024 * 1024
ENTRIES = 128
ENTRY_SIZE = 128

ESP = "C12A7328-F81F-11D2-BA4B-00A0C93EC93B"
MSR = "E3C9E316-0B5C-4DB8-817D-F92DF00215AE"
BASIC = "EBD0A0A2-B9E5-4433-87C0-68B6B72699C7"
# Ours, made up for this and for nothing else.
MANIFEST_TYPE = "6D756E69-6E6E-4D61-6E69-666573740001"
# Muninn's partition type (kernel/src/gpt.rs, MUNINN), and how large the
# one on this disk is.
MUNINN_TYPE = "8C06C72A-5588-4EA4-8CB2-EEF9609457AA"
MUNINN_MIB = 96


def guid(text):
    return uuid.UUID(text).bytes_le


def wsl_path(p):
    drive, rest = os.path.splitdrive(os.path.abspath(p))
    return "/mnt/" + drive[0].lower() + rest.replace("\\", "/")


def make_volume():
    """Runs mkimage.sh in WSL. True if it produced a volume."""
    out = os.path.dirname(VOLUME)
    os.makedirs(out, exist_ok=True)
    wsl_out = wsl_path(out)
    extra_args = []
    if os.path.exists(SMALL_DLL):
        os.makedirs(os.path.join(EXTRA, "big"), exist_ok=True)
        subprocess.run([sys.executable, os.path.join(ROOT, "tools", "mkbigdll.py"), SMALL_DLL,
                        os.path.join(EXTRA, "big", "huge.dll"), str(HUGE_MIB)], check=True)
        extra_args = [wsl_path(EXTRA)]
    script = os.path.relpath(os.path.join(ROOT, "tools", "ntfscheck", "mkimage.sh"), ROOT).replace("\\", "/")
    env = dict(os.environ, MSYS_NO_PATHCONV="1")
    try:
        r = subprocess.run(["wsl", "-d", "archlinux", "--", "bash", script, wsl_out] + extra_args,
                           cwd=ROOT, env=env)
    except OSError as e:
        print(f"note: no WSL to build the NTFS test volume ({e}) - NTFS checks will be absent")
        return False
    if r.returncode != 0 or not os.path.exists(VOLUME):
        print("note: tools/ntfscheck/mkimage.sh failed - NTFS checks will be absent")
        return False
    with open(STAMP, "w") as f:
        f.write(VERSION)
    return True


def newer(a, b):
    return os.path.getmtime(a) > os.path.getmtime(b)


def main():
    current = os.path.exists(STAMP) and open(STAMP).read() == VERSION
    if not os.path.exists(VOLUME) or not os.path.exists(MANIFEST) or not current:
        if not make_volume():
            return 0
    if os.path.exists(OUT) and not newer(VOLUME, OUT) and not newer(MANIFEST, OUT) \
            and not newer(os.path.abspath(__file__), OUT):
        print("  ntfs disk     up to date")
        return 0

    volume_bytes = os.path.getsize(VOLUME)
    manifest = open(MANIFEST, "rb").read()
    manifest_blob = struct.pack("<Q", len(manifest)) + manifest

    def mib_blocks(n):
        return (n + MIB - 1) // MIB * (MIB // BLOCK)

    layout = []  # (type, name, first, blocks)
    at = MIB // BLOCK
    for type_guid, name, size in [(ESP, "EFI system partition", MIB),
                                  (MSR, "Microsoft reserved partition", MIB),
                                  (BASIC, "Basic data partition", volume_bytes),
                                  (MANIFEST_TYPE, "muninn-manifest", len(manifest_blob)),
                                  (MUNINN_TYPE, "Muninn", MUNINN_MIB * MIB)]:
        blocks = mib_blocks(size)
        layout.append((type_guid, name, at, blocks))
        at += blocks
    entry_blocks = ENTRIES * ENTRY_SIZE // BLOCK
    total = at + MIB // BLOCK  # room at the end for the backup table
    last_usable = total - 1 - entry_blocks - 1

    entries = bytearray(ENTRIES * ENTRY_SIZE)
    for i, (t, name, first, blocks) in enumerate(layout):
        e = bytearray(ENTRY_SIZE)
        e[0:16] = guid(t)
        e[16:32] = uuid.uuid5(uuid.NAMESPACE_URL, f"muninn-ntfs-test-{i}").bytes_le
        struct.pack_into("<QQQ", e, 32, first, first + blocks - 1, 0)
        n = name.encode("utf-16-le")[:72]
        e[56:56 + len(n)] = n
        entries[i * ENTRY_SIZE:(i + 1) * ENTRY_SIZE] = e
    entries_crc = zlib.crc32(entries) & 0xFFFFFFFF
    disk_guid = uuid.uuid5(uuid.NAMESPACE_URL, "muninn-ntfs-test-disk").bytes_le

    def header(mine, other, entries_at):
        h = bytearray(BLOCK)
        h[0:8] = b"EFI PART"
        struct.pack_into("<IIII", h, 8, 0x00010000, 92, 0, 0)
        struct.pack_into("<QQQQ", h, 24, mine, other, MIB // BLOCK, last_usable)
        h[56:72] = disk_guid
        struct.pack_into("<QIII", h, 72, entries_at, ENTRIES, ENTRY_SIZE, entries_crc)
        struct.pack_into("<I", h, 16, zlib.crc32(bytes(h[:92])) & 0xFFFFFFFF)
        return h

    mbr = bytearray(BLOCK)
    # One partition of type 0xEE covering the disk: the protective MBR.
    struct.pack_into("<B3sB3sII", mbr, 446, 0, b"\x00\x02\x00", 0xEE, b"\xff\xff\xff",
                     1, min(total - 1, 0xFFFFFFFF))
    mbr[510:512] = b"\x55\xAA"

    tmp = OUT + ".part"
    with open(tmp, "wb") as f:
        f.truncate(total * BLOCK)
        f.seek(0)
        f.write(mbr)
        f.write(header(1, total - 1, 2))
        f.write(entries)
        f.seek((total - 1 - entry_blocks) * BLOCK)
        f.write(entries)
        f.write(header(total - 1, 1, total - 1 - entry_blocks))
        # A marker in the EFI system partition, so a dump of the disk
        # after a run shows at a glance it is untouched.
        f.seek(layout[0][2] * BLOCK)
        f.write(b"MUNINN TEST ESP - NEVER OPENED".ljust(BLOCK, b"\0"))
        f.seek(layout[2][2] * BLOCK)
        with open(VOLUME, "rb") as v:
            while True:
                chunk = v.read(8 * MIB)
                if not chunk:
                    break
                f.write(chunk)
        f.seek(layout[3][2] * BLOCK)
        f.write(manifest_blob)
    # Read back and compared before it is used. A copy of the volume that
    # is not the volume tests the copy, not the reader: on 2026-12-24 one
    # bit of a cluster flipped somewhere on the host while this file was
    # written (0x95 became 0x9d, bit 3), and the boot check read that bit
    # faithfully and failed the NTFS reader for it. The manifest is
    # ntfs-3g's reading of the volume, so the volume is the truth here.
    with open(tmp, "rb") as f, open(VOLUME, "rb") as v:
        f.seek(layout[2][2] * BLOCK)
        at = 0
        while True:
            want = v.read(8 * MIB)
            if not want:
                break
            got = f.read(len(want))
            if got != want:
                bad = next(i for i in range(len(want)) if i >= len(got) or got[i] != want[i])
                f.close()
                os.remove(tmp)
                w, g = want[bad], (got[bad] if bad < len(got) else None)
                bits = "" if g is None else f", bits {w ^ g:#04x} differ"
                sys.exit(f"mkntfsdisk: the disk image's copy of the volume differs at byte {at + bad} "
                         f"(volume {w:#04x}, copy {g if g is None else hex(g)}{bits}) - not written; "
                         f"run again, and if it repeats, suspect this machine's memory or disk")
            at += len(want)
    os.replace(tmp, OUT)
    print(f"  ntfs disk     {OUT} ({total * BLOCK // MIB} MiB)")
    return 0


if __name__ == "__main__":
    sys.exit(main())
