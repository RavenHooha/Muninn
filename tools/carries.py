"""Writes down what a stick carries for the system: SYSTEM.MAN.

Once Muninn has a partition of its own on a machine's disk, what the
stick carries is copied there and read from there (kernel/src/settle.rs).
What is new on the stick is known from this list - a line a file, with
the CRC-32 of its bytes and its length - and not from reading a gigabyte
and a half of stick at every boot (kernel/src/sysman.rs has the format).

    python3 -I tools/carries.py D:/ [folder ...]

Run last, after everything else that stages the stick: a file changed
after its line was written is a file the list is wrong about, and the
kernel refuses to keep one whose bytes are not what the list says.

What is listed is the system and nothing else:

  - what tools/stick.py puts in the stick's root (the programs and
    libraries, HELLO.TXT, dxvk.conf, STAGED.TXT, the wallpaper), and
    AUTORUN.TXT;
  - the folders it fills (FIRMWARE, Fonts);
  - the folders named on the command line, whole: programs that came
    from somewhere else.

Not the loader and the kernel, which are read from the stick before
there is anything else. And not what Muninn itself wrote there - logs,
pictures of the screen, what programs left behind: that is not the
system, and a list that had it would carry it to the partition and keep
bringing it back.
"""
import json
import os
import sys
import zlib

NAME = "SYSTEM.MAN"
HEAD = "MUNINN SYSTEM 1"
ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
# Sums already taken, by path, length and time of change: the stick reads
# forty megabytes a second, and most of what is on it was there before.
CACHE = os.path.join(ROOT, "target", "carries-cache.json")
# In the root beside what stick.py's own list names.
ALSO_FILES = ["HELLO.TXT", "dxvk.conf", "STAGED.TXT", "WALLPAPR.RAW", "AUTORUN.TXT"]
ALSO_FOLDERS = ["FIRMWARE", "Fonts"]
# Read from the stick before anything else is: never the partition's.
NEVER = {"kernel-x86_64", NAME.lower()}


def text(entries):
    """The list, from (path, crc, size) - paths with backslashes."""
    body = HEAD + "\n" + "".join(f"{crc:08x} {size} {path}\n" for path, crc, size in entries)
    return (body + f"END {len(entries)} {zlib.crc32(body.encode('utf-8')) & 0xFFFFFFFF:08x}\n").encode("utf-8")


def of_bytes(files):
    """The list for files held in memory: (path, bytes)."""
    return text(sorted((p.replace("/", "\\"), zlib.crc32(b) & 0xFFFFFFFF, len(b)) for p, b in files))


def crc_of(path):
    crc = 0
    with open(path, "rb") as f:
        while True:
            piece = f.read(4 << 20)
            if not piece:
                return crc & 0xFFFFFFFF
            crc = zlib.crc32(piece, crc)


def main():
    if len(sys.argv) < 2:
        sys.exit(__doc__)
    stick = sys.argv[1]
    folders = ALSO_FOLDERS + sys.argv[2:]
    sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
    import stick as staging
    names = [name for name, _, _ in staging.PIECES] + ALSO_FILES
    paths = []
    for name in names:
        if name.lower() not in NEVER and os.path.isfile(os.path.join(stick, name)):
            paths.append(name)
    for folder in folders:
        top = os.path.join(stick, folder)
        if not os.path.isdir(top):
            print(f"  {folder:<16} not on the stick - not listed")
            continue
        for base, _, files in os.walk(top):
            for f in files:
                paths.append(os.path.relpath(os.path.join(base, f), stick))
    try:
        cache = json.load(open(CACHE))
    except (OSError, ValueError):
        cache = {}
    entries, fresh, summed = [], {}, 0
    for rel in sorted(set(paths), key=str.lower):
        at = os.path.join(stick, rel)
        st = os.stat(at)
        key = f"{os.path.abspath(at)}|{st.st_size}|{st.st_mtime_ns}"
        if key not in cache:
            cache[key] = crc_of(at)
            summed += st.st_size
        fresh[key] = cache[key]
        entries.append((rel.replace("/", "\\"), cache[key], st.st_size))
    out = text(entries)
    with open(os.path.join(stick, NAME), "wb") as f:
        f.write(out)
    os.makedirs(os.path.dirname(CACHE), exist_ok=True)
    json.dump(fresh, open(CACHE, "w"))
    total = sum(size for _, _, size in entries)
    print(f"  {NAME:<16} {len(entries)} files, {total >> 20} MiB listed ({summed >> 20} MiB read to sum)")


if __name__ == "__main__":
    main()
