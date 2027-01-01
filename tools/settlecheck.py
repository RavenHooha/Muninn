"""Muninn's partition on somebody else's disk, looked at from outside.

The kernel says it writes only inside the partition of its own type, and
only once somebody has typed `settle`. A kernel that was wrong about that
would be the last to know. So this boots it in the emulator against a disk
laid out like the laptop's - a partition table, other partitions full of
bytes that are theirs, one partition of Muninn's type - and then reads the
disk's image itself:

  untouched   booted and not told to settle: not one byte of the disk changed
  settled     told to: a volume of its own on the partition, what the stick
              carries copied there whole, and every byte outside the
              partition as it was
  kept        what programs make goes to the partition, what is to be
              carried goes to the stick
  brought     a stick with something changed, something gone and something
              new: those and no others copied and removed, and what was
              made on the partition left alone
  current     the same stick again: nothing copied
  cut         the power goes in the middle of a change to the partition's
              files, and the boot after finishes it
  torn        a partition table with one byte of its second copy changed:
              no partition taken, nothing written, `settle` refused
  foreign     a partition of Muninn's type with another system's volume in
              it: refused until `settle over`

    python3 -I tools/settlecheck.py          all of it, about three minutes

The volume is checked by fsck.fat and read back with mtools where WSL has
them (dosfstools, mtools): another implementation's opinion of what the
kernel made. Without them that part is said to be absent, not passed.
"""
import hashlib, os, random, shutil, struct, subprocess, sys, uuid, zlib

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
WORK = os.path.join(ROOT, "target", f"settle-{os.getpid()}")
DISK = os.path.join(WORK, "disk.img")
STICK = os.path.join(WORK, "stick.img")
TREE = os.path.join(WORK, "system")
MIB = 1 << 20
MUNINN = "8C06C72A-5588-4EA4-8CB2-EEF9609457AA"
BASIC = "EBD0A0A2-B9E5-4433-87C0-68B6B72699C7"
ESP = "C12A7328-F81F-11D2-BA4B-00A0C93EC93B"
# (type, MiB): somebody's disk, with Muninn's partition in the middle of it.
LAYOUT = [(ESP, 4), (BASIC, 24), (MUNINN, 320), (BASIC, 8)]

bad = 0


def say(good, what, why=""):
    global bad
    bad += not good
    print(f"  [{'pass' if good else 'FAIL'}] {what}{(' - ' + why) if why else ''}", flush=True)


def make_disk(first_block_of_ours=None):
    """The disk, every block of it filled: nothing on it is zeroes that a
    write of zeroes would not show against. Where Muninn's partition is."""
    rng = random.Random(20270101)
    total = (2 + sum(m for _, m in LAYOUT)) * MIB // 512
    entries = bytearray(128 * 128)
    at, ours = MIB // 512, None
    for i, (kind, mib) in enumerate(LAYOUT):
        blocks = mib * MIB // 512
        e = bytearray(128)
        e[0:16] = uuid.UUID(kind).bytes_le
        e[16:32] = uuid.uuid5(uuid.NAMESPACE_URL, f"settlecheck-{i}").bytes_le
        struct.pack_into("<QQ", e, 32, at, at + blocks - 1)
        entries[i * 128:(i + 1) * 128] = e
        if kind == MUNINN:
            ours = (at, at + blocks)
        at += blocks
    crc = zlib.crc32(entries) & 0xFFFFFFFF

    def header(mine, other, entries_at):
        h = bytearray(512)
        h[0:8] = b"EFI PART"
        struct.pack_into("<IIII", h, 8, 0x00010000, 92, 0, 0)
        struct.pack_into("<QQQQ", h, 24, mine, other, 34, total - 34)
        h[56:72] = uuid.uuid5(uuid.NAMESPACE_URL, "settlecheck-disk").bytes_le
        struct.pack_into("<QIII", h, 72, entries_at, 128, 128, crc)
        struct.pack_into("<I", h, 16, zlib.crc32(bytes(h[:92])) & 0xFFFFFFFF)
        return h

    mbr = bytearray(512)
    struct.pack_into("<B3sB3sII", mbr, 446, 0, b"\x00\x02\x00", 0xEE, b"\xff\xff\xff", 1, total - 1)
    mbr[510:512] = b"\x55\xAA"
    with open(DISK, "wb") as f:
        for _ in range(total * 512 // MIB):
            f.write(rng.randbytes(MIB))
        f.seek(0)
        f.write(mbr + header(1, total - 1, 2) + entries)
        f.seek((total - 33) * 512)
        f.write(entries + header(total - 1, 1, total - 33))
        if first_block_of_ours is not None:
            f.seek(ours[0] * 512)
            f.write(first_block_of_ours)
    return ours


def outside(ours):
    """A sum of every byte of the disk that is not Muninn's partition."""
    h = hashlib.sha256()
    with open(DISK, "rb") as f:
        at, end = 0, os.path.getsize(DISK)
        while at < end:
            piece = f.read(MIB)
            lo, hi = at, at + len(piece)
            if hi <= ours[0] * 512 or lo >= ours[1] * 512:
                h.update(piece)
            else:
                h.update(piece[:max(0, ours[0] * 512 - lo)])
                h.update(piece[max(0, ours[1] * 512 - lo):])
            at = hi
    return h.hexdigest()


def whole():
    h = hashlib.sha256()
    with open(DISK, "rb") as f:
        for piece in iter(lambda: f.read(MIB), b""):
            h.update(piece)
    return h.hexdigest()


def make_tree():
    rng = random.Random(7)
    shutil.rmtree(TREE, ignore_errors=True)
    files = {
        "small.txt": b"what the stick carried first\r\n",
        "a long file name with spaces in it.txt": b"long names come across\r\n",
        "empty.dat": b"",
        "big.bin": rng.randbytes(37 * MIB + 12345),
        "deep/er/and deeper/still.bin": rng.randbytes(3 * MIB + 1),
        "goes.txt": b"carried once and then not\r\n",
        # A file of commands, for `script`.
        "AFTER.TXT": b"# what a person would otherwise type\r\nmkdir FROM-SCRIPT\r\nwrite FROM-SCRIPT/SAID.TXT so\r\n",
    }
    for n in range(150):
        files[f"many/file number {n:03}.txt"] = f"file {n}\r\n".encode() * (n + 1)
    # A list of two of them with their sums, for `sums`; and one that is
    # wrong about the second.
    sys.path.insert(0, os.path.join(ROOT, "tools"))
    import carries
    listed = [("system\\big.bin", files["big.bin"]), ("system\\small.txt", files["small.txt"])]
    files["SUMS.TXT"] = carries.of_bytes(listed)
    files["WRONG.TXT"] = carries.of_bytes([listed[0], ("system\\small.txt", b"something else\r\n")])
    for name, data in files.items():
        at = os.path.join(TREE, name)
        os.makedirs(os.path.dirname(at), exist_ok=True)
        open(at, "wb").write(data)


def tree_of(top):
    out = {}
    for d, _, fs in os.walk(top):
        for f in fs:
            at = os.path.join(d, f)
            out[os.path.relpath(at, top).replace(os.sep, "/").lower()] = hashlib.sha256(open(at, "rb").read()).hexdigest()
    return out


def boot(typed, seconds=25, carries=True):
    """One boot with `typed` as the stick's AUTORUN. What it said."""
    env = dict(os.environ, MUNINN_QUICK="1", MUNINN_AUTORUN=typed, MUNINN_STICK=STICK, MUNINN_OWN=DISK,
               MUNINN_ADD=TREE, MUNINN_NO_FONTS="1")
    if carries:
        env["MUNINN_CARRIES"] = "1"
    py = [sys.executable, "-I"]
    subprocess.run(py + [os.path.join(ROOT, "tools", "mkstick.py"), STICK], env=env, cwd=ROOT, check=True,
                   stdout=subprocess.DEVNULL)
    subprocess.run(py + [os.path.join(ROOT, "tools", "console.py"), f"wait:{seconds}"], env=env, cwd=ROOT,
                   stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, timeout=seconds + 120)
    return open(os.path.join(ROOT, "runs", "latest.log"), encoding="utf-8", errors="replace").read()


def wsl(cmd):
    try:
        r = subprocess.run(["wsl", "-e", "sh", "-c", cmd], capture_output=True, text=True, timeout=300)
    except (OSError, subprocess.SubprocessError):
        return None
    return r


def wsl_path(p):
    p = os.path.abspath(p).replace("\\", "/")
    return f"/mnt/{p[0].lower()}{p[2:]}"


HAVE = None


def second_opinion(ours, what):
    """The partition out of the image: fsck.fat's opinion of it, and its
    files as mtools reads them. None without the tools."""
    global HAVE
    if HAVE is None:
        r = wsl("which fsck.fat mcopy")
        HAVE = bool(r and r.returncode == 0)
    if not HAVE:
        return None
    part = os.path.join(WORK, "part.img")
    with open(DISK, "rb") as f, open(part, "wb") as o:
        f.seek(ours[0] * 512)
        left = (ours[1] - ours[0]) * 512
        while left:
            piece = f.read(min(left, 8 * MIB))
            o.write(piece)
            left -= len(piece)
    out = os.path.join(WORK, "read-back")
    shutil.rmtree(out, ignore_errors=True)
    os.makedirs(out)
    fsck = wsl(f"fsck.fat -n '{wsl_path(part)}'")
    say(fsck is not None and fsck.returncode == 0, f"{what}: fsck.fat finds nothing wrong with the volume",
        "" if fsck and fsck.returncode == 0 else (fsck.stdout + fsck.stderr)[-400:] if fsck else "did not run")
    got = wsl(f"mcopy -s -n -i '{wsl_path(part)}' ::/ '{wsl_path(out)}'")
    if got is None or got.returncode != 0:
        say(False, f"{what}: mtools reads the volume", (got.stdout + got.stderr)[-300:] if got else "did not run")
        return {}
    return tree_of(out)


def main():
    shutil.rmtree(WORK, ignore_errors=True)
    os.makedirs(WORK)
    make_tree()
    ours = make_disk()
    before_all, before_out = whole(), outside(ours)

    # ---- untouched ----
    log = boot("settle state;sync;poweroff")
    say("partition 3 is Muninn's" in log and "left as it is until `settle` is said" in log,
        "the boot finds the partition and leaves it", "" if "is Muninn's" in log else "no such line")
    say(whole() == before_all, "not told to settle: not one byte of the disk changed")
    say("nvme: refused" not in log, "and nothing was sent that had to be refused")

    # ---- settled, kept ----
    log = boot("settle;settle state;mkdir KEPT;write KEPT/NOTE.TXT kept on the partition;write LOOSE.TXT carried;"
               "cat system/small.txt;script system/AFTER.TXT;sums system/SUMS.TXT;sums system/WRONG.TXT;sync;poweroff", 40)
    want = tree_of(os.path.dirname(TREE))
    want = {k: v for k, v in want.items() if k.startswith("system/")}
    say("Muninn's partition is a volume of its own now" in log and f"{len(want)} files brought" in log
        and "DID NOT COME" not in log, "told to settle: a volume made and what the stick carries brought",
        next((l.strip() for l in log.splitlines() if "volume of its own" in l or "settle" in l and "nothing" in l), "no line"))
    say("read back from the disk itself" in log and "every file the same as was written" in log and "NOT WHAT WAS WRITTEN" not in log,
        "what was written is read back from the disk and is the same")
    say("what the stick carried first" in log, "a file of the stick's is read after it")
    say("made KEPT on MUNINN-DISK" in log and "KEPT/NOTE.TXT - 22 bytes on MUNINN-DISK" in log,
        "a directory, and what is made in it, are on the partition")
    say("LOOSE.TXT - 8 bytes on ESD-USB" in log, "what is to be carried goes to the stick")
    say("system/AFTER.TXT: 2 command(s)" in log and "made FROM-SCRIPT on MUNINN-DISK" in log
        and "FROM-SCRIPT/SAID.TXT - 3 bytes on MUNINN-DISK" in log, "a file of commands is run when `script` names it")
    say("sums: 2 of 2 files are what system/SUMS.TXT says" in log
        and "sums: 1 of 2 files are what system/WRONG.TXT says" in log and "THE REST ARE NOT" in log,
        "files are held to a list of their sums, and one that is not what its list says is found")
    say(outside(ours) == before_out, "settled: every byte outside the partition is as it was")
    say("nvme: refused" not in log, "and nothing was sent that had to be refused")
    got = second_opinion(ours, "settled")
    if got is None:
        print("  [n/a ] no fsck.fat and mtools in WSL: the volume has no second opinion")
    else:
        missing = [k for k, v in want.items() if got.get(k) != v]
        say(not missing, "settled: every file the stick carries is on the partition, byte for byte",
            f"{len(missing)} differ, the first {missing[:3]}" if missing else f"{len(want)} files")
        say("kept/note.txt" in got and "system.man" in got, "settled: the note and the list are there")

    # ---- brought ----
    open(os.path.join(TREE, "small.txt"), "wb").write(b"what the stick carries now\r\n")
    os.remove(os.path.join(TREE, "goes.txt"))
    open(os.path.join(TREE, "deep", "new.bin"), "wb").write(random.Random(9).randbytes(MIB + 7))
    log = boot("settle state;cat system/small.txt;cat KEPT/NOTE.TXT;sync;poweroff", 30)
    line = next((l.strip() for l in log.splitlines() if "Muninn's partition:" in l and "brought" in l), "no line")
    say("2 files brought" in line and "1 it no longer carries removed" in line and "DID NOT COME" not in line,
        "a changed stick: two files brought, one removed, no others", line)
    say("what the stick carries now" in log and "kept on the partition" in log,
        "the changed file is the new one, and what was made on the partition is still there")
    say(outside(ours) == before_out, "brought: every byte outside the partition is as it was")
    got = second_opinion(ours, "brought")
    if got is not None:
        want = {k: v for k, v in tree_of(os.path.dirname(TREE)).items() if k.startswith("system/")}
        here = {k: v for k, v in got.items() if k.startswith("system/")}
        say(here == want, "brought: the partition has what the stick carries now and nothing it dropped",
            "" if here == want else f"{sorted(set(here) ^ set(want))[:4]}")

    # ---- current ----
    log = boot("sync;poweroff", 25)
    say(f"up to date with the stick, {len(tree_of(TREE))} files" in log, "the same stick again: nothing copied",
        next((l.strip() for l in log.splitlines() if "Muninn's partition:" in l), "no line"))

    # ---- cut ----
    log = boot("crash journal", 12)
    cut = "written down and not done: true" in log and "is there: false" in log
    log = boot("crash journal;cat CUT OFF/a file.txt", 14)
    say(cut and "Muninn's partition: the last boot was cut off" in log and "of it finished now" in log
        and "is there: true" in log,
        "the power goes in the middle of a change to the partition's files, and the next boot finishes it",
        "" if cut else "the first boot did not get as far as the cut")
    say(outside(ours) == before_out, "cut: every byte outside the partition is as it was")
    log = boot("sync;poweroff", 25)
    second_opinion(ours, "after the cut")

    # ---- torn ----
    with open(DISK, "r+b") as f:
        f.seek(os.path.getsize(DISK) - 512 + 60)
        b = f.read(1)
        f.seek(-1, 1)
        f.write(bytes([b[0] ^ 1]))
    torn = whole()
    log = boot("settle;mkdir NOWHERE;sync;poweroff", 25)
    say("no partition of it is taken as Muninn's" in log and "has no partition of Muninn's type" in log
        and whole() == torn, "a table with a byte of its second copy changed: no partition taken, settle refused, nothing written",
        next((l.strip() for l in log.splitlines() if "taken as Muninn's" in l), "no line"))

    # ---- foreign ----
    ntfs = bytearray(512)
    ntfs[0:3] = b"\xEB\x52\x90"
    ntfs[3:11] = b"NTFS    "
    ntfs[510:512] = b"\x55\xAA"
    ours = make_disk(bytes(ntfs))
    before_all, before_out = whole(), outside(ours)
    log = boot("settle;sync;poweroff", 25)
    say("the partition holds an NTFS volume" in log and whole() == before_all,
        "another system's volume in the partition: refused, and not a byte changed")
    log = boot("settle over;sync;poweroff", 40)
    say("made over as asked" in log and "volume of its own now" in log and outside(ours) == before_out,
        "asked in as many words: made over, and every byte outside as it was")

    shutil.rmtree(WORK, ignore_errors=True)
    print(f"settlecheck: {'all pass' if not bad else str(bad) + ' FAILED'}")
    sys.exit(bad != 0)


if __name__ == "__main__":
    main()
