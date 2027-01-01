#!/usr/bin/env bash
# Builds a test NTFS volume for ntfscheck, and a manifest of what is on it.
#
#     wsl -d archlinux -- bash tools/ntfscheck/mkimage.sh OUTDIR
#
# SECTOR=4096 in the environment makes a 4K-sector volume, which mkntfs
# gives 4 KiB MFT records, as Windows does on 4K-native disks.
#
# Needs mkntfs (ntfsprogs), ntfs-3g with FUSE, setfattr (attr) and
# python3. Run as root (WSL's default), since it mounts.
#
# OUTDIR/volume.img is a bare NTFS volume, no partition table, made by
# mkntfs and filled through an ntfs-3g FUSE mount. OUTDIR/manifest.txt is
# computed from a second, read-only ntfs-3g mount of the finished image,
# so the manifest is ntfs-3g's reading of the volume and ntfscheck's
# reading is checked against it: two implementations, one image.
#
# The image is built in Linux's own /var/tmp and copied out at the end:
# ntfs-3g does many small writes, and a loop file on a Windows drive
# through WSL's 9p bridge makes that minutes instead of seconds.
#
# Manifest format (tab-separated, UTF-8, paths relative to the root with
# '\' separators and no leading '\'):
#     # muninn ntfs manifest v1
#     D  path                              a directory
#     F  path  size  sha256                a regular file
#     R  path  target                      a symlink or junction, target relative to the root
#     C  path  offset  length  sha256      a chunk of a file (length clipped to the end)
#     X  path  reason                      a file the reader must refuse to open
#     S  path  dosname                     the file also has this DOS 8.3 name
set -euo pipefail

out=${1:?usage: mkimage.sh OUTDIR [EXTRA]}
# EXTRA, if given, is a directory whose tree is copied into the volume
# last, after the fragmented file (tools/mkntfsdisk.py puts a large
# generated library there for the loader to stream).
extra=${2:-}
# Git Bash rewrites a /mnt/c/... argument into C:/Program Files/Git/mnt/c/...
# before WSL sees it; run with MSYS_NO_PATHCONV=1 or give a relative path.
case "$out" in *"Program Files/Git/"*) echo "OUTDIR mangled by Git Bash: $out" >&2; exit 2;; esac
mkdir -p "$out"
out=$(cd "$out" && pwd)

work=$(mktemp -d /var/tmp/ntfscheck.XXXXXX)
img="$work/volume.img"
mnt="$work/mnt"
mkdir -p "$mnt"

cleanup() {
    if mountpoint -q "$mnt" 2>/dev/null; then umount "$mnt" || umount -l "$mnt" || true; fi
    rm -rf "$work"
}
trap cleanup EXIT

start=$(date +%s)
truncate -s 1G "$img"
mkntfs -F -Q -s "${SECTOR:-512}" -c 4096 -L MUNINNTEST "$img" >/dev/null 2>&1
# compression: lets a directory flagged compressed make compressed files,
# which the reader must refuse.
ntfs-3g -o compression "$img" "$mnt"

python3 - "$mnt" "$work/special.tsv" <<'PY'
import os, random, struct, subprocess, sys

root, special_path = sys.argv[1], sys.argv[2]
special = []          # manifest lines for things a plain walk can't describe
J = lambda *p: os.path.join(root, *p)

def put(path, data):
    os.makedirs(os.path.dirname(J(path)), exist_ok=True)
    with open(J(path), "wb") as f:
        f.write(data)

def utf16(s):
    return s.encode("utf-16-le")

def reparse(path, tag, body):
    buf = struct.pack("<IHH", tag, len(body), 0) + body
    subprocess.run(["setfattr", "-h", "-n", "system.ntfs_reparse_data",
                    "-v", "0x" + buf.hex(), J(path)], check=True)

def link_body(sub, prt, flags=None):
    # MS-FSCC 2.1.2.4 / 2.1.2.5: name offsets are relative to the path
    # buffer; the substitute name comes first, each NUL-terminated.
    s, p = utf16(sub), utf16(prt)
    head = struct.pack("<HHHH", 0, len(s), len(s) + 2, len(p))
    if flags is not None:
        head += struct.pack("<I", flags)
    return head + s + b"\0\0" + p + b"\0\0"

rng = random.Random(20261222)

# Plain tree: depth, long names, spaces, non-ASCII.
put("readme.txt", b"Muninn NTFS test volume.\n")
put("nested/level1/level2/level3/level4/deep.txt", b"deep\n" * 10)
put("nested/level1/target.txt", b"the symlink target\n")
put("nested/level1/sibling dir/file with spaces.txt", b"spaces\n")
long = "L" + "ong name " * 12 + "end.txt"
put("nested/" + long, b"long name content\n")
put("unicode/Größe.txt", "Größe\n".encode())
put("unicode/日本語/ファイル.txt", "日本語\n".encode())
put("unicode/emoji \U0001F426.txt", b"bird\n")
put("unicode/Ωmega", b"omega\n")

# Resident and non-resident.
put("data/small.txt", bytes(rng.randrange(256) for _ in range(300)))
put("data/medium.bin", rng.randbytes(200_000 + 123))
put("data/empty.txt", b"")

# A wide directory, for a multi-level $I30 index. Names vary in length
# and case so the collation is exercised, not just the tree.
os.makedirs(J("wide"), exist_ok=True)
for i in range(2000):
    stem = "%s-%04d-%s" % (rng.choice(["alpha", "Beta", "gamma", "DELTA", "_u", "0x"]),
                           i, "z" * rng.randrange(0, 40))
    put("wide/" + stem + ".txt", b"%d\n" % i)

# Hard links: one file, three names, two directories.
put("links/original.txt", b"one file, three names\n")
os.makedirs(J("links/other"), exist_ok=True)
os.link(J("links/original.txt"), J("links/second name.txt"))
os.link(J("links/original.txt"), J("links/other/third.txt"))

# A DOS 8.3 name next to a long one (ntfs-3g makes POSIX names only
# unless asked).
put("data/A long file name.text", b"has a short name\n")
subprocess.run(["setfattr", "-h", "-n", "system.ntfs_dos_name", "-v", "ALONGF~1.TEX",
                J("data/A long file name.text")], check=True)
special.append("S\tdata\\A long file name.text\tALONGF~1.TEX")

# Reparse points, built by hand as MS-FSCC buffers.
os.makedirs(J("links/junction"), exist_ok=True)
reparse("links/junction", 0xA0000003,
        link_body("\\??\\C:\\nested\\level1", "C:\\nested\\level1"))
special.append("R\tlinks\\junction\tnested\\level1")
put("links/abs symlink.txt", b"")
reparse("links/abs symlink.txt", 0xA000000C,
        link_body("\\??\\C:\\nested\\level1\\target.txt", "C:\\nested\\level1\\target.txt", 0))
special.append("R\tlinks\\abs symlink.txt\tnested\\level1\\target.txt")
put("links/rel symlink.bin", b"")
reparse("links/rel symlink.bin", 0xA000000C,
        link_body("..\\data\\medium.bin", "..\\data\\medium.bin", 1))
special.append("R\tlinks\\rel symlink.bin\tdata\\medium.bin")
os.makedirs(J("links/dirlink"), exist_ok=True)
reparse("links/dirlink", 0xA000000C,
        link_body("..\\nested\\level1\\level2", "..\\nested\\level1\\level2", 1))
special.append("R\tlinks\\dirlink\tnested\\level1\\level2")
put("links/offvolume", b"")
reparse("links/offvolume", 0xA000000C,
        link_body("\\??\\UNC\\server\\share\\x", "\\\\server\\share\\x", 0))
special.append("X\tlinks\\offvolume\toffvolume")

# Things the reader must refuse. The tags are set on files with data so
# the refusal comes from the tag, not from an empty stream.
put("refuse/wof.dll", b"pretend system file\n" * 100)
reparse("refuse/wof.dll", 0x80000017, struct.pack("<IIII", 1, 1, 2, 0))
special.append("X\trefuse\\wof.dll\tWOF")
put("refuse/dedup.bin", b"x" * 5000)
reparse("refuse/dedup.bin", 0x80000013, b"\0" * 16)
special.append("X\trefuse\\dedup.bin\tdedup")
# OneDrive: dehydrated (all holes) must be refused; hydrated reads.
with open(J("refuse/online-only.docx"), "wb") as f:
    f.truncate(1 << 20)
reparse("refuse/online-only.docx", 0x9000101A, b"\0" * 32)
special.append("X\trefuse\\online-only.docx\tOneDrive")
import hashlib
cloud = rng.randbytes(50_000)
put("refuse/hydrated.docx", cloud)
reparse("refuse/hydrated.docx", 0x9000101A, b"\0" * 32)
special.append("F\trefuse\\hydrated.docx\t%d\t%s" % (len(cloud), hashlib.sha256(cloud).hexdigest()))
# Files Windows keeps compressed by its overlay filter (WOF) in a way
# that is read: each an empty-looking file as long as what it holds, the
# packed bytes in a second stream, and a reparse point that says how.
# Packed by wimlib, whose WIM resources are the same thing by another
# name, so that what the reader unpacks was packed by somebody else.
# Without wimlib there are none, and the checks of them are absent.
import shutil, tempfile

def wim_packed(files, how, chunk):
    """{name: packed stream} for the files wimlib could make smaller."""
    d = tempfile.mkdtemp()
    for n, b in files.items():
        with open(os.path.join(d, n), "wb") as f:
            f.write(b)
    wim = d + ".wim"
    subprocess.run(["wimlib-imagex", "capture", d, wim, "--compress=" + how, "--chunk-size=%d" % chunk],
                   check=True, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    b = open(wim, "rb").read()
    by_sum = {hashlib.sha1(v).digest(): n for n, v in files.items()}
    hdr = lambda o: (b[o + 7], int.from_bytes(b[o:o + 7], "little")) + struct.unpack_from("<QQ", b, o + 8)
    _, size, at, _ = hdr(48)
    out = {}
    for o in range(at, at + size, 50):
        flags, packed, where, _ = hdr(o)
        # Not the image's own metadata, and only what is stored packed.
        if flags & 4 and not flags & 2 and b[o + 30:o + 50] in by_sum:
            out[by_sum[b[o + 30:o + 50]]] = b[where:where + packed]
    shutil.rmtree(d)
    os.remove(wim)
    return out

if shutil.which("wimlib-imagex"):
    words = [bytes(rng.choice(b"abcdefghijklmnoprstuvw") for _ in range(rng.randrange(2, 9))) for _ in range(400)]
    kept = {
        "words.txt": b" ".join(rng.choice(words) for _ in range(16000)),
        "calls.bin": b"".join(b"\xE8" + struct.pack("<i", rng.randrange(-3000, 90000)) + b"\x90\x90\x48" for _ in range(9000)),
        "runs.bin": b"".join(bytes([i % 251]) * (1 + i * 37 % 5000) for i in range(150)),
        "short.txt": b"said once, and said again, and said again, and said again.\r\n" * 30,
    }
    for how, chunk, number in (("LZX", 32768, 1), ("XPRESS", 4096, 0), ("XPRESS", 8192, 2), ("XPRESS", 16384, 3)):
        for n, stream in sorted(wim_packed(kept, how, chunk).items()):
            # The stream is written as an extended attribute, which is
            # how ntfs-3g shows a named stream, and those end at 64 KiB.
            if len(stream) > 60000:
                continue
            path = "kept compressed/%s %dk/%s" % (how.lower(), chunk // 1024, n)
            os.makedirs(os.path.dirname(J(path)), exist_ok=True)
            with open(J(path), "wb") as f:
                f.truncate(len(kept[n]))
            os.setxattr(J(path), "user.WofCompressedData", stream)
            reparse(path, 0x80000017, struct.pack("<IIII", 1, 2, 1, number))
            special.append("F\t%s\t%d\t%s" % (path.replace("/", "\\"), len(kept[n]), hashlib.sha256(kept[n]).hexdigest()))
            # And parts of it, from the middle of one chunk into others.
            for off, length in ((1, 100), (chunk - 1, 3), (5000, 70000), (len(kept[n]) - 777, 5000)):
                if 0 <= off < len(kept[n]):
                    part = kept[n][off:off + length]
                    special.append("C\t%s\t%d\t%d\t%s" % (path.replace("/", "\\"), off, len(part), hashlib.sha256(part).hexdigest()))

# NTFS compression: files made in a compressed directory.
os.makedirs(J("compressed"), exist_ok=True)
subprocess.run(["setfattr", "-h", "-v", "0x00000800", "-n", "system.ntfs_attrib_be",
                J("compressed")], check=True)
put("compressed/text.txt", b"compress me please " * 4000)
special.append("X\tcompressed\\text.txt\tcompressed")

# A sparse file: 5 GiB logical, data in the middle and near the end.
os.makedirs(J("sparse"), exist_ok=True)
with open(J("sparse/holes.bin"), "wb") as f:
    f.truncate(5 << 30)
    f.seek(3 << 30)
    f.write(rng.randbytes(1 << 20))
    f.seek((5 << 30) - 10_000)
    f.write(rng.randbytes(5_000))

# The fragmented file. ntfs-3g grows each file from just past its own
# last cluster, so interleaved writes stay contiguous; instead the volume
# is filled to the brim with files of random sizes, every other one is
# deleted, and the big file is written into the holes that leaves. The
# remaining fillers go afterwards. Enough runs that $DATA spills into
# extension records through an $ATTRIBUTE_LIST.
os.makedirs(J("filler"), exist_ok=True)
fillers = []
blob = b"\xa5" * (1 << 20)
try:
    while True:
        p = J("filler", "%05d" % len(fillers))
        fillers.append(p)
        with open(p, "wb") as f:
            f.write(blob[:rng.randrange(16 << 10, 128 << 10)])
except OSError:
    pass
for p in fillers[::2]:
    if os.path.exists(p):
        os.unlink(p)
os.makedirs(J("big"), exist_ok=True)
total = 300 << 20
data_rng = random.Random(4242)
with open(J("big/fragmented.bin"), "wb") as f:
    left = total
    while left:
        n = min(left, 1 << 20)
        f.write(data_rng.randbytes(n))
        left -= n
for p in fillers[1::2]:
    if os.path.exists(p):
        os.unlink(p)
os.rmdir(J("filler"))

with open(special_path, "w", encoding="utf-8") as f:
    f.write("\n".join(special) + "\n")
PY

if [ -n "$extra" ]; then cp -r "$extra"/. "$mnt"/; fi
umount "$mnt"
# Read back from a fresh, read-only mount: nothing cached from the writes.
ntfs-3g -o ro "$img" "$mnt"

python3 - "$mnt" "$work/special.tsv" "$out/manifest.txt" <<'PY'
import hashlib, os, sys

root, special_path, manifest = sys.argv[1:4]
special = [l.rstrip("\n").split("\t") for l in open(special_path, encoding="utf-8") if l.strip()]
skip = {s[1] for s in special if s[0] in "RXF"}
lines = ["# muninn ntfs manifest v1"]

def rel(p):
    return os.path.relpath(p, root).replace("/", "\\")

def sha(path, off=0, length=None):
    h = hashlib.sha256()
    with open(path, "rb") as f:
        f.seek(off)
        left = length
        while left is None or left > 0:
            b = f.read(1 << 20 if left is None else min(left, 1 << 20))
            if not b:
                break
            h.update(b)
            if left is not None:
                left -= len(b)
    return h.hexdigest()

for dirpath, dirs, files in os.walk(root, followlinks=False):
    dirs.sort()
    for d in list(dirs):
        p = os.path.join(dirpath, d)
        if rel(p) in skip:
            dirs.remove(d)
            continue
        lines.append("D\t" + rel(p))
    for name in sorted(files):
        p = os.path.join(dirpath, name)
        r = rel(p)
        if r in skip:
            continue
        if os.path.islink(p):
            sys.exit("unexpected symlink from ntfs-3g: " + r)
        lines.append("F\t%s\t%d\t%s" % (r, os.path.getsize(p), sha(p)))

for s in special:
    lines.append("\t".join(s))

def chunks(path, spans):
    p = os.path.join(root, path.replace("\\", "/"))
    size = os.path.getsize(p)
    for off, n in spans:
        n = max(0, min(n, size - off))
        lines.append("C\t%s\t%d\t%d\t%s" % (path, off, n, sha(p, off, n)))

big = 300 << 20
chunks("big\\fragmented.bin", [(0, 4096), (1234567, 100000), (big // 2 - 777, 3 << 20),
                               (12345, 1), (big - 1000, 1 << 20), (big - 5_000_003, 5_000_003),
                               (65536, 4096 * 33)])
chunks("sparse\\holes.bin", [(1 << 30, 1 << 20), ((3 << 30) - 4096, 2 << 20),
                             ((5 << 30) - 20_000, 1 << 20)])

with open(manifest, "w", encoding="utf-8", newline="\n") as f:
    f.write("\n".join(lines) + "\n")
print("manifest: %d lines" % len(lines))
PY

umount "$mnt"
cp "$img" "$out/volume.img"
echo "built $out/volume.img in $(( $(date +%s) - start ))s"
