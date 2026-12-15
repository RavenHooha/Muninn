"""Puts the current build on the USB stick, and refuses to put a stale one.

This exists because of a boot that failed for a reason that had nothing to
do with the code being tested. The executable magic changed from HEKA to
MUNI during the rename; the kernel on the stick was rebuilt and the
programs beside it were not, so the loader correctly refused a file it no
longer recognised and the verdict read "loads a program off the disk:
the image was refused". That looks exactly like a loader bug.

tools/console.py already refuses to boot a stale image in the emulator.
The stick had no equivalent, which left the machine that matters as the
only one without the guard - and hardware boots are the expensive ones,
because each costs a reboot and a walk back to the desk.

So: one command copies everything a boot depends on, checks each piece
against its own sources first, and verifies the bytes afterwards.
"""
import hashlib
import os
import shutil
import sys

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))

# What a boot needs, and where each piece comes from. The name on the
# stick is on the left because that is what the kernel looks for.
PIECES = [
    ("kernel-x86_64",
     "kernel/target/x86_64-unknown-none/release/muninn-kernel",
     ("kernel/src",)),
    ("HELLO.HK", "target/HELLO.HK", ("userland/hello",)),
    ("KERNEL32.SHM", "target/KERNEL32.SHM", ("userland/kernel32",)),
    ("WINHELLO.EXE",
     "userland/win/target/x86_64-pc-windows-msvc/release/winhello.exe",
     ("userland/win",)),
    ("REALWIN.EXE",
     "userland/realwin/target/release/realwin.exe",
     ("userland/realwin",)),
    ("LINUX.ELF",
     "userland/linux/target/x86_64-unknown-none/release/linuxhello",
     ("userland/linux",)),
    ("MUSL.ELF", "userland/muslhello/target/x86_64-unknown-linux-musl/release/muslhello", ("userland/muslhello",)),
    ("MUNINN.DLL", "userland/testdll/target/x86_64-pc-windows-msvc/release/muninn.dll", ("userland/testdll",)),
    ("MSVCRT.DLL", "userland/msvcrt/target/x86_64-pc-windows-msvc/release/msvcrt.dll", ("userland/msvcrt",)),
    ("ADVAPI32.DLL", "userland/advapi32/target/x86_64-pc-windows-msvc/release/advapi32.dll", ("userland/advapi32",)),
    ("USER32.DLL", "userland/user32/target/x86_64-pc-windows-msvc/release/user32.dll", ("userland/user32",)),
    ("WS2_32.DLL", "userland/ws2_32/target/x86_64-pc-windows-msvc/release/ws2_32.dll", ("userland/ws2_32",)),

    ("DLLUSER.EXE", "userland/dlluser/target/x86_64-pc-windows-msvc/release/dlluser.exe", ("userland/dlluser",)),
    ("THREADS.EXE", "userland/threads/target/x86_64-pc-windows-msvc/release/threads.exe", ("userland/threads",)),
    ("LAUNCHER.EXE", "userland/launcher/target/x86_64-pc-windows-msvc/release/launcher.exe", ("userland/launcher",)),
    ("ARGS.EXE", "userland/args/target/x86_64-pc-windows-msvc/release/args.exe", ("userland/args",)),
    ("HEAPTEST.EXE", "userland/heaptest/target/x86_64-pc-windows-msvc/release/heaptest.exe", ("userland/heaptest",)),
    ("CRTTEST.EXE", "userland/crttest/target/x86_64-pc-windows-msvc/release/crttest.exe", ("userland/crttest",)),
]


def newest_source(*folders):
    newest, which = 0, None
    for folder in folders:
        for base, _, files in os.walk(os.path.join(ROOT, folder)):
            if "target" in base.split(os.sep):
                continue
            for f in files:
                if f.endswith((".rs", ".ld", ".toml")):
                    at = os.path.join(base, f)
                    when = os.path.getmtime(at)
                    if when > newest:
                        newest, which = when, at
    return newest, which


def digest(path):
    h = hashlib.sha256()
    with open(path, "rb") as f:
        for block in iter(lambda: f.read(1 << 20), b""):
            h.update(block)
    return h.hexdigest()


def find_stick():
    """A drive that already has a kernel on it, or one named on the line."""
    if len(sys.argv) > 1:
        return sys.argv[1]
    for letter in "DEFGH":
        at = f"{letter}:/"
        if os.path.exists(os.path.join(at, "kernel-x86_64")):
            return at
    sys.exit("no stick found - pass the drive, e.g. tools/stick.py E:/")


def main():
    stick = find_stick()
    print(f"stick: {stick}")

    # Everything is checked before anything is copied. A stick with half
    # of a build on it is worse than one with none of it, because the
    # half that copied looks current.
    stale = []
    for name, built, folders in PIECES:
        at = os.path.join(ROOT, built)
        if not os.path.exists(at):
            stale.append(f"{name}: not built ({built})")
            continue
        newest, which = newest_source(*folders)
        if newest > os.path.getmtime(at):
            rel = os.path.relpath(which, ROOT)
            stale.append(f"{name}: older than {rel}")
    if stale:
        print("refusing to copy - the build is not current:")
        for s in stale:
            print(f"  {s}")
        sys.exit("run `cargo run -p xtask` first")

    changed = 0
    for name, built, _ in PIECES:
        src = os.path.join(ROOT, built)
        dst = os.path.join(stick, name)
        want = digest(src)
        if os.path.exists(dst) and digest(dst) == want:
            print(f"  {name:<16} already current")
            continue
        shutil.copyfile(src, dst)
        # Read it back. A stick that reported a successful write and
        # holds different bytes is a thing that happens.
        if digest(dst) != want:
            sys.exit(f"{name} copied but does not match - bad write")
        print(f"  {name:<16} copied, {os.path.getsize(dst)} bytes")
        changed += 1

    print(f"{changed} file(s) updated, all verified")


if __name__ == "__main__":
    main()
