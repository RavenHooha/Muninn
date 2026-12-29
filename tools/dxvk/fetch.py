"""Fetch DXVK's Direct3D 11 DLLs for Muninn's image.

DXVK (github.com/doitsujin/dxvk, zlib licence) turns Direct3D 9/10/11
into Vulkan; on Muninn its d3d11.dll and dxgi.dll run over WINEVULKAN.DLL.
The release tarball is downloaded once into cache/ (not committed - 13
MB of someone else's binaries), checked against the SHA-256 pinned here,
and the two x64 DLLs and the licence unpacked beside it - and copied
into target/downloaded/, which the image packer and the stick tool
stage from, as D3D11.DLL and DXGI.DLL.

    python3 tools/dxvk/fetch.py
"""
import hashlib
import io
import os
import sys
import tarfile
import urllib.request

VERSION = "3.2.1"
URL = f"https://github.com/doitsujin/dxvk/releases/download/v{VERSION}/dxvk-{VERSION}.tar.gz"
SHA256 = "18798917339c189a6b310f7f72a52fb85bbffc3b2c947b7934b5d271e522405c"
LICENSE_SHA256 = "a5cb1a6ded7d2d7e92d550ba28edd21be2d1d4044662b399887351023e30ce64"
WANTED = {f"dxvk-{VERSION}/x64/d3d11.dll": "d3d11.dll", f"dxvk-{VERSION}/x64/dxgi.dll": "dxgi.dll"}

here = os.path.dirname(os.path.abspath(__file__))
cache = os.path.join(here, "cache")
tarball = os.path.join(cache, f"dxvk-{VERSION}.tar.gz")


def main():
    os.makedirs(cache, exist_ok=True)
    if not os.path.exists(tarball):
        print(f"downloading {URL}")
        with urllib.request.urlopen(URL) as r:
            data = r.read()
        with open(tarball, "wb") as f:
            f.write(data)
    data = open(tarball, "rb").read()
    got = hashlib.sha256(data).hexdigest()
    if got != SHA256:
        # Kept aside, not deleted: on 2026-12-28 a copy that had passed for
        # days failed here, was removed, and nothing was left to compare.
        again = open(tarball, "rb").read()
        same = "the same" if again == data else "different - the read went wrong, not the file"
        aside = f"{tarball}.wrong-{got[:8]}"
        os.replace(tarball, aside)
        with open(aside + ".first-read", "wb") as f:
            f.write(data)
        sys.exit(f"the tarball's SHA-256 is {got}, not {SHA256} - not using it; a second read is {same}; "
                 f"kept as {aside}, the next run downloads afresh")
    with tarfile.open(fileobj=io.BytesIO(data), mode="r:gz") as t:
        for m in t.getmembers():
            if m.name in WANTED:
                out = os.path.join(cache, WANTED[m.name])
                with open(out, "wb") as f:
                    f.write(t.extractfile(m).read())
                print(f"  {WANTED[m.name]}: {m.size} bytes")
    # The licence travels with the binaries - fetched from the tagged
    # source (the release tarball carries only the DLLs) and checked
    # against its own pinned hash, like them.
    lic = os.path.join(cache, "LICENSE")
    if not os.path.exists(lic):
        with urllib.request.urlopen(f"https://raw.githubusercontent.com/doitsujin/dxvk/v{VERSION}/LICENSE") as r:
            open(lic, "wb").write(r.read())
    got = hashlib.sha256(open(lic, "rb").read()).hexdigest()
    if got != LICENSE_SHA256:
        os.remove(lic)
        sys.exit(f"the licence's SHA-256 is {got}, not {LICENSE_SHA256} - removed; not using it")
    downloaded = os.path.join(here, "..", "..", "target", "downloaded")
    os.makedirs(downloaded, exist_ok=True)
    for name in WANTED.values():
        src = os.path.join(cache, name)
        dst = os.path.join(downloaded, name)
        data = open(src, "rb").read()
        if not os.path.exists(dst) or open(dst, "rb").read() != data:
            open(dst, "wb").write(data)
    print(f"DXVK {VERSION} ready in {cache}, staged from target/downloaded")


if __name__ == "__main__":
    main()
