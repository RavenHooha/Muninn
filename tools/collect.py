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


def main():
    stick = find_stick()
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
    for line in summarise(text):
        print(f"  {line}")


if __name__ == "__main__":
    main()
