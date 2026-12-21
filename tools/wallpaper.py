"""Turn a picture into WALLPAPR.RAW for the Muninn desktop.

The kernel decodes nothing: it reads raw BGRA at exactly the panel's
size under a sixteen-byte header, or it keeps its gradient. All the
decoding, resizing and byte-ordering happens here, on the machine that
has an image library.

    python tools/wallpaper.py <image> [width height] [out]

Defaults: 2560x1440 (the laptop's panel) and D:/WALLPAPR.RAW (the boot
stick). Prints the corner pixel the kernel's witnesses will expect.

Header, sixteen bytes: b"MNWP", width u32 LE, height u32 LE, four
bytes of zero. Then height rows of width BGRA pixels, no padding.
"""

import os
import struct
import sys

from PIL import Image


def main() -> int:
    args = [a for a in sys.argv[1:]]
    if not args:
        print(__doc__)
        return 2
    src = args.pop(0)
    w, h = 2560, 1440
    if len(args) >= 2 and args[0].isdigit() and args[1].isdigit():
        w, h = int(args.pop(0)), int(args.pop(0))
    out = args.pop(0) if args else "D:/WALLPAPR.RAW"

    image = Image.open(src).convert("RGB")
    if image.size != (w, h):
        print(f"resizing {image.size[0]}x{image.size[1]} -> {w}x{h}")
        image = image.resize((w, h), Image.LANCZOS)

    rgb = image.tobytes()
    body = bytearray(w * h * 4)
    body[0::4] = rgb[2::3]  # B
    body[1::4] = rgb[1::3]  # G
    body[2::4] = rgb[0::3]  # R
    body[3::4] = b"\xff" * (w * h)  # A

    with open(out, "wb") as f:
        f.write(b"MNWP" + struct.pack("<IIi", w, h, 0))
        f.write(body)

    at = (16 * w + 16) * 4
    corner = struct.unpack_from("<I", body, at)[0]
    print(f"wrote {out}: {w}x{h}, {16 + len(body)} bytes")

    # And a copy beside the build, so tools/stick.py can give the same
    # picture to a stick that has none.
    keep = os.path.join(os.path.dirname(os.path.dirname(os.path.abspath(__file__))),
                        "target", "WALLPAPR.RAW")
    if os.path.abspath(out) != os.path.abspath(keep):
        os.makedirs(os.path.dirname(keep), exist_ok=True)
        with open(keep, "wb") as f:
            f.write(b"MNWP" + struct.pack("<IIi", w, h, 0))
            f.write(body)
        print(f"kept a copy at {os.path.relpath(keep)} for tools/stick.py")
    print(f"corner (16,16) = {corner:#010x} - the witnesses' expectation")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
