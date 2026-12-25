"""Pull the shaders the Vulkan driver logged out of a boot log.

The driver says every shader it compiles as hex lines (userland/vulkan
pipeline.rs, `dump`): the layout and specialization line, the SPIR-V it
was given and the code it made. This writes them back out as files, one
set per dump number, so the code the card ran can be disassembled and
the compile repeated here:

    python3 -I tools/shaderdump.py runs/<boot>-hardware.log <out-dir>

gives <out-dir>/<n>.spv, <n>.code (header then code for a graphics
stage) and <n>.txt (the layout, uniform buffers, dynamic storage
buffers and specialization constants, as the driver said them).

Since 2026-12-25 the driver writes those files itself, to \DUMPS on the
stick (collect.py files them as runs/<stamp>-dumps), and logs the hex
lines only when it cannot. This is for those logs and older ones.
"""
import os
import re
import sys

LINE = re.compile(r"vulkan: dump (\d+) (spirv|code) (\d{4}) ([0-9a-f]+)\s*$")
META = re.compile(r"vulkan: dump (\d+) layout:(.*)$")
STAGE = re.compile(r"vulkan: compiled a (\w+) shader: (\d+) instructions, (\d+) registers \(dump (\d+)\)")


def main():
    if len(sys.argv) != 3:
        print(__doc__)
        return 2
    log, out = sys.argv[1], sys.argv[2]
    os.makedirs(out, exist_ok=True)
    parts = {}  # (n, tag) -> {k: bytes}
    meta = {}
    stage = {}
    with open(log, encoding="utf-8", errors="replace") as f:
        for raw in f:
            m = LINE.search(raw)
            if m:
                n, tag, k, hexs = int(m[1]), m[2], int(m[3]), m[4]
                parts.setdefault((n, tag), {})[k] = bytes.fromhex(hexs)
                continue
            m = META.search(raw)
            if m:
                meta[int(m[1])] = m[2].strip()
                continue
            m = STAGE.search(raw)
            if m:
                stage[int(m[4])] = (m[1], int(m[2]), int(m[3]))
    numbers = sorted({n for (n, _) in parts} | set(meta))
    for n in numbers:
        for tag, ext in (("spirv", "spv"), ("code", "code")):
            chunks = parts.get((n, tag), {})
            if not chunks:
                continue
            missing = [k for k in range(max(chunks) + 1) if k not in chunks]
            data = b"".join(chunks[k] for k in sorted(chunks))
            with open(os.path.join(out, f"{n}.{ext}"), "wb") as w:
                w.write(data)
            if missing:
                print(f"dump {n}: {tag} is missing lines {missing[:8]} - the log dropped them")
        with open(os.path.join(out, f"{n}.txt"), "w", encoding="utf-8") as w:
            w.write(f"stage {stage.get(n)}\nlayout:{meta.get(n, '')}\n")
        s = stage.get(n)
        print(f"dump {n}: {s[0] if s else '?'}, {s[1] if s else '?'} instructions")
    print(f"{len(numbers)} shader(s) written to {out}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
