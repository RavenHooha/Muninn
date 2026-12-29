"""Fetch the fonts Muninn's stick carries, in its `Fonts` folder.

Liberation (github.com/liberationfonts, SIL Open Font Licence 1.1) is
three families made to the widths of Arial, Times New Roman and Courier
New, so that text laid out for those takes the same room. dwrite answers
to those names with them where the real ones are not
(userland/dwrite/src/com/collection.rs).

The archive is downloaded once into target/fonts/, checked against the
SHA-256 pinned here (the one Yocto's liberation-fonts_2.1.5 recipe pins
too), and its fonts and licence unpacked into target/fonts/Fonts, which
the stick tool copies and MUNINN_ADD can name for the emulator.

    python3 tools/fonts/fetch.py
"""
import hashlib
import io
import os
import sys
import tarfile
import urllib.request

VERSION = "2.1.5"
NAME = f"liberation-fonts-ttf-{VERSION}"
URL = f"https://github.com/liberationfonts/liberation-fonts/files/7261482/{NAME}.tar.gz"
SHA256 = "7191c669bf38899f73a2094ed00f7b800553364f90e2637010a69c0e268f25d0"

ROOT = os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
CACHE = os.path.join(ROOT, "target", "fonts")
FOLDER = os.path.join(CACHE, "Fonts")


def main():
    os.makedirs(FOLDER, exist_ok=True)
    archive = os.path.join(CACHE, f"{NAME}.tar.gz")
    if not os.path.exists(archive):
        print(f"downloading {URL}")
        with urllib.request.urlopen(URL) as r:
            data = r.read()
        with open(archive, "wb") as f:
            f.write(data)
    with open(archive, "rb") as f:
        data = f.read()
    got = hashlib.sha256(data).hexdigest()
    if got != SHA256:
        aside = f"{archive}.wrong-{got[:8]}"
        os.replace(archive, aside)
        sys.exit(f"the archive's SHA-256 is {got}, not {SHA256} - not using it; "
                 f"kept as {aside}, the next run downloads afresh")
    n = 0
    with tarfile.open(fileobj=io.BytesIO(data), mode="r:gz") as t:
        for m in t.getmembers():
            # Named here and not by the archive.
            name = m.name.rpartition("/")[2]
            if not m.isfile() or not (name.endswith(".ttf") or name == "LICENSE"):
                continue
            out = os.path.join(FOLDER, "Liberation-LICENSE.txt" if name == "LICENSE" else name)
            want = t.extractfile(m).read()
            if not os.path.exists(out) or open(out, "rb").read() != want:
                with open(out, "wb") as f:
                    f.write(want)
            n += name != "LICENSE"
    print(f"Liberation {VERSION}: {n} fonts in {FOLDER}")


if __name__ == "__main__":
    main()
