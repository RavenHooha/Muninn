"""Pulls the transcript of a hardware boot off the stick and files it.

The kernel writes BOOT.LOG to the volume it booted from, because the
laptop has no serial port and a photograph of a screen that pages is not
a record. This is the other half: it takes that file, names it by when it
was collected, and puts it next to the emulator's logs so a hardware run
and a QEMU run of the same build sit side by side.

Named by collection time rather than by the file's own timestamp, which
is 1 January 1970 - FAT keeps a date and the kernel has no clock that
knows one. Close enough: the log is read within minutes of the boot that
wrote it.

Run it with no arguments after a boot. Pass a drive to be explicit.
"""

import os
import shutil
import subprocess
import sys
import time

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(HERE)
RUNS = os.path.join(ROOT, "runs")


def find_stick():
    """A drive with a kernel on it, or one named on the command line."""
    for arg in sys.argv[1:]:
        if not arg.startswith("-"):
            return arg
    for letter in "DEFGH":
        at = f"{letter}:/"
        if os.path.exists(os.path.join(at, "kernel-x86_64")):
            return at
    sys.exit("no stick found - pass the drive, e.g. tools/collect.py E:/")


def summarise(text):
    """The lines worth reading without opening the file."""
    keep = []
    for line in text.splitlines():
        stripped = line.strip()
        if (stripped.startswith("---- verdict:")
                or "[FAIL]" in stripped
                or "[n/a " in stripped
                or stripped.startswith("tsc ")
                or stripped.startswith("framebuffer ")):
            keep.append(stripped)
    return keep


def kernel_carries(path, stamp):
    """Whether a kernel image was built with that stamp in it."""
    try:
        with open(path, "rb") as f:
            return stamp.encode() in f.read()
    except OSError:
        return None


def booted_stamp(text):
    """Which build the log says it came from."""
    for line in text.splitlines():
        stripped = line.strip()
        if stripped.startswith("build "):
            return stripped.split(None, 1)[1].strip()
    return None


def bmp_to_png(path):
    """A 32-bit BMP (the kernel's shots) as PNG bytes, colour only."""
    import struct, zlib
    b = open(path, "rb").read()
    if b[:2] != b"BM" or len(b) < 54:
        return None
    off = struct.unpack_from("<I", b, 10)[0]
    w, h = struct.unpack_from("<ii", b, 18)
    bpp = struct.unpack_from("<H", b, 28)[0]
    if bpp != 32 or w <= 0:
        return None
    top_down = h < 0
    h = abs(h)
    rows = []
    for y in range(h):
        src = y if top_down else h - 1 - y
        row = b[off + src * w * 4: off + (src + 1) * w * 4]
        out = bytearray(1 + w * 3)
        out[1::3] = row[2::4]
        out[2::3] = row[1::4]
        out[3::3] = row[0::4]
        rows.append(bytes(out))
    def chunk(kind, data):
        c = kind + data
        return struct.pack(">I", len(data)) + c + struct.pack(">I", zlib.crc32(c) & 0xffffffff)
    ihdr = struct.pack(">IIBBBBB", w, h, 8, 2, 0, 0, 0)
    return (b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", ihdr)
            + chunk(b"IDAT", zlib.compress(b"".join(rows), 6)) + chunk(b"IEND", b""))


def last_words(stick):
    """What the black box says (kernel/src/blackbox.rs): the boot that is in
    it, if that one was not turned off, filed as runs/<stamp>-stopped.txt.
    The next boot of Muninn moves it to STOPS.LOG, which is filed too."""
    import re
    os.makedirs(RUNS, exist_ok=True)
    stamp = time.strftime("%Y%m%d-%H%M%S")
    def file(text, kind):
        for name in sorted(os.listdir(RUNS), reverse=True):
            if name.endswith(kind):
                if open(os.path.join(RUNS, name), encoding="utf-8", errors="replace").read() == text:
                    return
                break
        with open(os.path.join(RUNS, stamp + kind), "w", encoding="utf-8", newline="") as f:
            f.write(text)
        print(f"runs/{stamp}{kind}  ({len(text)} bytes)")
    stops = os.path.join(stick, "STOPS.LOG")
    if os.path.exists(stops):
        file(open(stops, encoding="utf-8", errors="replace", newline="").read(), "-stops.txt")
    path = os.path.join(stick, "LASTWORD.TXT")
    if not os.path.exists(path):
        return
    b = open(path, "rb").read()
    head = b[:4096].decode("utf-8", "replace")
    state = re.search(r"^state (.*)$", head, re.M)
    if not head.startswith("MUNINN BLACK BOX 1\n") or not state or state[1] == "turned off":
        return
    pieces = {}
    for at in range(65536, len(b), 4096):
        m = re.match(rb"\[\[(\d{8}) (\d{4})\]\]\n", b[at:at + 18])
        if m:
            pieces[int(m[1])] = b[at + 18:at + 18 + int(m[2])]
    n = max(pieces, default=-1)
    log = b""
    while n in pieces:
        log = pieces[n] + log
        n -= 1
    cause = b[4096:65536].decode("utf-8", "replace").strip()
    build = re.search(r"^build (.*)$", head, re.M)
    print(f"THE LAST BOOT ({build[1] if build else '?'}) WAS NOT TURNED OFF" + (", and says why:" if cause else ". Its last lines:"))
    for line in (cause.splitlines()[:12] if cause else log.decode("utf-8", "replace").splitlines()[-12:]):
        print(f"  | {line}")
    file(f"{head.strip()}\n\n{cause}\n\n---- what it said ----\n{log.decode('utf-8', 'replace')}", "-stopped.txt")


def main():
    stick = find_stick()
    last_words(stick)
    src = os.path.join(stick, "BOOT.LOG")
    if not os.path.exists(src):
        sys.exit(f"no BOOT.LOG on {stick} - did the checks finish?")

    text = open(src, "r", encoding="utf-8", errors="replace").read()
    os.makedirs(RUNS, exist_ok=True)
    stamp = time.strftime("%Y%m%d-%H%M%S")
    into = os.path.join(RUNS, f"{stamp}-hardware.log")

    # Don't file the same boot twice. The stick keeps one BOOT.LOG and
    # running this again without rebooting would otherwise pile up
    # identical copies that look like separate runs.
    for name in sorted(os.listdir(RUNS), reverse=True):
        if not name.endswith("-hardware.log"):
            continue
        prior = os.path.join(RUNS, name)
        if open(prior, "r", encoding="utf-8", errors="replace").read() == text:
            print(f"already filed as runs/{name} - same boot, nothing new")
            return
        break

    shutil.copyfile(src, into)
    print(f"runs/{os.path.basename(into)}  ({len(text)} bytes)")
    # The shaders the boot's programs compiled, which the Vulkan driver
    # writes to \DUMPS on the stick rather than into the log: beside the
    # log, as a directory the shader corpus test runs as it is
    # (SHADER_CORPUS=runs/<stamp>-dumps).
    # Pictures of the screen the kernel kept (kernel/src/shots.rs), as
    # PNG beside each BMP: the colour without the alpha, which a program's
    # frames often leave at zero and a viewer would show as nothing.
    shots = sorted(n for n in os.listdir(stick) if n.upper().startswith("SHOT-") and n.upper().endswith(".BMP"))
    if shots:
        to = os.path.join(RUNS, f"{stamp}-shots")
        os.makedirs(to, exist_ok=True)
        for n in shots:
            shutil.copyfile(os.path.join(stick, n), os.path.join(to, n))
            png = bmp_to_png(os.path.join(to, n))
            if png:
                with open(os.path.join(to, n[:-4] + ".png"), "wb") as f:
                    f.write(png)
        print(f"runs/{os.path.basename(to)}/  ({len(shots)} picture(s))")
    # And what programs drew into files of their own: a browser's pages.
    drawn = sorted(n for n in os.listdir(stick) if n.upper().endswith(".PNG"))
    if drawn:
        to = os.path.join(RUNS, f"{stamp}-shots")
        os.makedirs(to, exist_ok=True)
        for n in drawn:
            shutil.copyfile(os.path.join(stick, n), os.path.join(to, n))
        print(f"runs/{os.path.basename(to)}/  ({', '.join(drawn)})")
    dumps = os.path.join(stick, "DUMPS")
    if os.path.isdir(dumps):
        to = os.path.join(RUNS, f"{stamp}-dumps")
        shutil.copytree(dumps, to)
        print(f"runs/{os.path.basename(to)}/  ({len(os.listdir(to))} files)")
    # The frame the Vulkan driver captured (userland/vulkan/src/capture.rs):
    # every image one frame drew into, as BMPs in \FRAMES, each with a PNG
    # beside it like the shots. The trace and each image's numbers are in
    # the log.
    frames = os.path.join(stick, "FRAMES")
    if os.path.isdir(frames):
        to = os.path.join(RUNS, f"{stamp}-frames")
        shutil.copytree(frames, to)
        pictures = sorted(n for n in os.listdir(to) if n.upper().endswith(".BMP"))
        for n in pictures:
            png = bmp_to_png(os.path.join(to, n))
            if png:
                with open(os.path.join(to, n[:-4] + ".png"), "wb") as f:
                    f.write(png)
        print(f"runs/{os.path.basename(to)}/  ({len(pictures)} image(s) of one frame)")
    for line in summarise(text):
        print(f"  {line}")

    # Which kernel this boot actually ran.
    #
    # A boot that tests the wrong kernel and says nothing is the most
    # expensive mistake here, because each one costs a reboot and a walk
    # back to the desk. It has happened: the emulator had the new code
    # all day and the stick still had the night before's, because
    # building the image and putting it on the stick are two commands and
    # only the first had been run. Every check passed. The only sign was
    # lines missing from a log that otherwise read as a clean pass, and
    # that had to be noticed by eye.
    # Two separate questions, asked separately because the answers mean
    # different things.
    #
    # First: did this boot run the kernel that is on the stick now? If
    # not, the stick was rewritten after the boot and the log is about
    # something else.
    #
    # Second: does the stick's kernel match the one the build produced?
    # That is the question that was answered wrongly this morning.
    #
    # The comparison is against the stick rather than against the commit
    # the tree is on, because the stamp is baked into the kernel - so
    # every commit changes the binary, including a commit that only
    # touches a comment. Comparing to the tree would call a perfectly
    # good boot stale as soon as anything at all was committed after it.
    booted = booted_stamp(text)
    print("")
    if booted is None:
        print("  this log does not say which build it is, so it is from a kernel")
        print("  older than the one that started stamping itself. If the new work")
        print("  is what was being tested: tools/stick.py, then boot again.")
        return
    print(f"  this boot ran build {booted}")

    on_stick = os.path.join(stick, "kernel-x86_64")
    if kernel_carries(on_stick, booted) is False:
        print("  the stick now holds a different kernel than the one that booted -")
        print("  it was rewritten since, so this log is about the older one.")

    built = os.path.join(ROOT, "kernel/target/x86_64-unknown-none/release/muninn-kernel")
    if os.path.exists(built) and os.path.exists(on_stick):
        same = open(built, "rb").read() == open(on_stick, "rb").read()
        if not same:
            print("  THE STICK DOES NOT MATCH THE BUILD. Run tools/stick.py and boot")
            print("  again - whatever was being tested, this log does not show it.")
        else:
            print("  and the stick matches the build, so that is the current kernel")


if __name__ == "__main__":
    main()
