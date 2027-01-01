"""Chunks packed the way Windows packs a file it keeps compressed, made by
somebody else: test vectors for kernel/src/wof.rs.

A WOF-compressed file's stream is a WIM resource by another name: the
same table of chunks, the same XPRESS and LZX. wimlib writes WIM files,
and is not Muninn's code. So this makes a folder of files that are hard
in different ways, has wimlib (in WSL) pack it four times - LZX at 32 KiB,
XPRESS at 4, 8 and 16 - and takes each file's packed stream back out of
the WIM, beside what it unpacks to.

    python3 -I tools/ntfscheck/mkwof.py        writes target/wof/vectors.bin

Each vector: algorithm (u32: 0 XPRESS4K, 1 LZX, 2 XPRESS8K, 3 XPRESS16K),
unpacked length (u64), packed length (u64), a name (u16 length, bytes),
the packed stream, the unpacked bytes. `tools/ntfscheck`'s tests read the
file if it is there, and say so if it is not.
"""
import hashlib, os, random, shutil, struct, subprocess, sys

ROOT = os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
WORK = os.path.join(ROOT, "target", "wof")
SRC = os.path.join(WORK, "src")
# (wimlib's name, chunk size, WOF's number, and wimlib's effort)
KINDS = [("LZX", 32768, 1, 50), ("LZX", 32768, 1, 100), ("LZX", 32768, 1, 20),
         ("XPRESS", 4096, 0, 50), ("XPRESS", 8192, 2, 50), ("XPRESS", 16384, 3, 80)]


def wsl_path(p):
    p = os.path.abspath(p).replace("\\", "/")
    return f"/mnt/{p[0].lower()}{p[2:]}"


def sources():
    rng = random.Random(1)
    shutil.rmtree(SRC, ignore_errors=True)
    os.makedirs(SRC)
    files = {}
    text = open(os.path.join(ROOT, "kernel", "src", "ntfs.rs"), "rb").read()
    files["text.rs"] = text
    files["text-odd.rs"] = text[:100_001]
    # Programs: full of calls, which LZX rewrites.
    for name in ("userland/apitest/target/x86_64-pc-windows-msvc/release/apitest.exe",
                 "userland/kernel32/target/x86_64-pc-windows-msvc/release/kernel32.dll"):
        at = os.path.join(ROOT, name)
        if os.path.exists(at):
            files[os.path.basename(name)] = open(at, "rb").read()
    files["random.bin"] = rng.randbytes(100_000)            # does not shrink: stored as it is
    files["zeroes.bin"] = bytes(200_000)
    files["calls.bin"] = b"\xE8" * 70_000                   # every byte a call
    files["calls-mixed.bin"] = b"".join(b"\xE8" + struct.pack("<i", rng.randrange(-40000, 13_000_000)) + bytes([rng.randrange(256)])
                                        for _ in range(20_000))
    files["one-chunk.bin"] = (text * 2)[:32768]
    files["one-over.bin"] = (text * 2)[:32769]
    files["small.txt"] = b"a few words, said a few times. " * 40
    files["tiny.txt"] = b"abcabcabcabcabcabcabcabcabcabcabcabcabcabc"
    files["half-random.bin"] = b"".join(rng.randbytes(3000) + bytes(3000) + text[i * 997:i * 997 + 3000] for i in range(40))
    files["long-runs.bin"] = b"".join(bytes([i % 251]) * (1 + i * 37 % 5000) for i in range(300))
    for name, data in files.items():
        open(os.path.join(SRC, name), "wb").write(data)
    return files


def resources(wim):
    """(flags, packed bytes, unpacked length, sha1) of each thing in a WIM."""
    b = open(wim, "rb").read()
    assert b[:8] == b"MSWIM\0\0\0", "not a WIM"

    def reshdr(o):
        size = int.from_bytes(b[o:o + 7], "little")
        return b[o + 7], size, *struct.unpack_from("<QQ", b, o + 8)

    _, size, at, _ = reshdr(48)
    for o in range(at, at + size, 50):
        flags, packed, where, unpacked = reshdr(o)
        yield flags, b[where:where + packed], unpacked, b[o + 30:o + 50]


def main():
    files = sources()
    by_sum = {hashlib.sha1(d).digest(): (n, d) for n, d in files.items()}
    out = bytearray()
    count = 0
    for name, chunk, number, level in KINDS:
        wim = os.path.join(WORK, f"{name}-{chunk}-{level}.wim")
        if os.path.exists(wim):
            os.remove(wim)
        r = subprocess.run(["wsl", "-d", "archlinux", "--", "wimlib-imagex", "capture", wsl_path(SRC), wsl_path(wim),
                            f"--compress={name}:{level}", f"--chunk-size={chunk}"], capture_output=True, text=True)
        if r.returncode != 0:
            sys.exit(f"wimlib did not run: {r.stderr.strip()[-300:] or r.stdout.strip()[-300:]}")
        for flags, packed, unpacked, sha in resources(wim):
            # Metadata is not a file; a resource that did not shrink is
            # stored whole and is nothing a WOF stream would be.
            if flags & 0x02 or not flags & 0x04 or sha not in by_sum:
                continue
            fname, data = by_sum[sha]
            assert len(data) == unpacked
            label = f"{name}{chunk // 1024}K/{level} {fname}".encode()
            out += struct.pack("<IQQH", number, unpacked, len(packed), len(label)) + label + packed + data
            count += 1
    open(os.path.join(WORK, "vectors.bin"), "wb").write(out)
    print(f"  {count} packed files in target/wof/vectors.bin, {len(out) >> 10} KiB")


if __name__ == "__main__":
    main()
