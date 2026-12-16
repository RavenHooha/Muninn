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


def built_stamp():
    """Which build the tree would produce right now."""
    try:
        commit = subprocess.run(
            ["git", "rev-parse", "--short", "HEAD"],
            cwd=ROOT, capture_output=True, text=True, check=True).stdout.strip()
        dirty = subprocess.run(
            ["git", "status", "--porcelain"],
            cwd=ROOT, capture_output=True, text=True, check=True).stdout.strip()
    except Exception:
        return None
    return commit + "+changes" if dirty else commit


def booted_stamp(text):
    """Which build the log says it came from."""
    for line in text.splitlines():
        stripped = line.strip()
        if stripped.startswith("build "):
            return stripped.split(None, 1)[1].strip()
    return None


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
    booted = booted_stamp(text)
    want = built_stamp()
    if booted is None:
        print("")
        print("  this log does not say which build it is - so it is from a kernel")
        print("  older than the one that started stamping itself. Run tools/stick.py")
        print("  and boot again if the new work is what was being tested.")
    elif want is not None and booted != want:
        print("")
        print(f"  THIS BOOT RAN {booted}, THE TREE IS NOW {want}")
        print("  Whatever was being tested, this log does not show it. Run")
        print("  tools/stick.py and boot again.")
    elif want is not None:
        print("")
        print(f"  build {booted} - the kernel that booted is the tree as it stands")


if __name__ == "__main__":
    main()
