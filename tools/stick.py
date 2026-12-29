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
import re
import shutil
import subprocess
import sys
import time

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import programs
import firmware

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))

# What a boot needs, and where each piece comes from. The name on the
# stick is on the left because that is what the kernel looks for.
PIECES = [
    ("kernel-x86_64",
     "kernel/target/x86_64-unknown-none/release/muninn-kernel",
     ("kernel/src",)),
    ("HELLO.HK", "target/HELLO.HK", ("userland/hello",)),
    ("KERNEL32.SHM", "target/KERNEL32.SHM", ("userland/kernel32",)),
] + [
    # Every program and library, from the one list that also packs the
    # image - see tools/programs.py. This used to be written out here
    # as well, and a program added to the image and not to this was on
    # the volume in the emulator and absent on the machine that matters.
    (on_disk,
     os.path.relpath(programs.built_path(ROOT, crate, triple, built), ROOT)
         .replace(os.sep, "/"),
     ("userland/" + crate,))
    for crate, triple, built, on_disk in programs.PROGRAMS + programs.LIBRARIES
] + [
    (on_disk,
     os.path.relpath(programs.c_built_path(ROOT, crate, built), ROOT).replace(os.sep, "/"),
     ("userland/" + crate,))
    for crate, built, on_disk in programs.C_PROGRAMS
] + [
    # Anything dropped in target/downloaded, which is where a program
    # that came from somewhere else goes. The image packer has always
    # copied these and this did not, so the machine that matters booted
    # without `busybox` on it and reported four checks as "no downloaded
    # program on this disk" - which reads as a deliberate absence rather
    # than a tool that forgot.
    #
    # No sources to compare against, because there are none: the file was
    # downloaded, not built. An empty tuple of folders means nothing can
    # make it stale.
    (
        entry.rsplit(".", 1)[0].upper()[:8] + "." + entry.rsplit(".", 1)[1].upper()[:3],
        "target/downloaded/" + entry,
        (),
    )
    for entry in (
        sorted(os.listdir(os.path.join(ROOT, "target", "downloaded")))
        if os.path.isdir(os.path.join(ROOT, "target", "downloaded"))
        else []
    )
    if "." in entry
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


def build_stamp():
    """The commit this was staged from, marked when the tree is dirty.

    The same string the kernel's build script bakes in and the kernel
    prints on line three of every boot. Written to the stick so the two
    can be compared: a boot log whose stamp is not this one booted
    something else, and a stick with no STAGED.TXT at all was never
    staged. Both of those have happened, and the second cost a hardware
    boot - `gpu gsp` was typed on a kernel built twenty-two minutes
    before that command existed, and the shell's reply to an unknown
    word read exactly like the command working.
    """
    def git(*args):
        try:
            out = subprocess.run(["git", *args], cwd=ROOT,
                                 capture_output=True, text=True, timeout=30)
        except (OSError, subprocess.SubprocessError):
            return None
        return out.stdout.strip() if out.returncode == 0 else None

    commit = git("rev-parse", "--short", "HEAD") or "unknown"
    dirty = git("status", "--porcelain")
    return f"{commit}+changes" if dirty else commit


def baked_stamp(path, expect):
    """The stamp the kernel will actually print, read out of the kernel.

    `build_stamp` asks git what the tree looks like *now*. The kernel
    prints what `build.rs` baked in when it was *compiled*. Those are
    the same answer right up until something is committed between the
    build and the staging, and then STAGED.TXT says one commit and the
    boot log says the one before it.

    That happened, and the cost was not a wasted boot - the binary was
    fine, it held the right code - but a false alarm that read exactly
    like the real failure this whole mechanism exists to catch. Ten
    minutes went on establishing that the kernel was not stale. A check
    that cries wolf is worse than no check, because the next real one
    is argued with.

    So: confirm the expected stamp is in the binary. If it is not,
    find what is, and say so.
    """
    try:
        with open(path, "rb") as f:
            image = f.read()
    except OSError:
        return None
    if expect.encode("ascii") in image:
        return expect
    # Not there. Find the stamp that is, so the message can name it.
    found = re.findall(rb"\b[0-9a-f]{7,12}\+changes\b", image)
    if not found:
        found = [m for m in re.findall(rb"\b[0-9a-f]{7}\b", image)]
    return found[0].decode("ascii") if found else "unreadable"


def digest(path):
    h = hashlib.sha256()
    with open(path, "rb") as f:
        for block in iter(lambda: f.read(1 << 20), b""):
            h.update(block)
    return h.hexdigest()


def find_stick():
    """A drive that already has a kernel on it, or one named on the line.

    A new stick has no kernel to be found by, so it is named:
    `tools/stick.py E:/`. Everything it needs to boot is then written.
    """
    if len(sys.argv) > 1:
        return sys.argv[1]
    for letter in "DEFGH":
        at = f"{letter}:/"
        if os.path.exists(os.path.join(at, "kernel-x86_64")):
            return at
    sys.exit("no stick found - pass the drive, e.g. tools/stick.py E:/")


def keep_the_last_boot(stick):
    """File the boot log that is on the stick before overwriting it.

    The kernel writes one BOOT.LOG to the volume it booted from, so
    staging a new kernel is the moment the previous boot's log stops
    being recoverable. `tools/collect.py` has always been able to file
    it into runs/, with deduplication so the same boot is not filed
    twice - and it was being run by hand, which meant it mostly was
    not. Eleven hardware boots in one day overwrote each other while
    the tool to keep them sat in the same directory.

    A log nobody reads today is not useless; it is waiting for a
    question nobody has asked yet. Every value in OBSERVED.md that
    turned out to matter looked like noise when it was first printed.
    """
    at = os.path.join(stick, "BOOT.LOG")
    if not os.path.exists(at):
        return
    out = subprocess.run([sys.executable, os.path.join(ROOT, "tools", "collect.py")],
                         cwd=ROOT, capture_output=True, text=True, timeout=60)
    for line in out.stdout.splitlines():
        line = line.strip()
        if line.startswith("runs/") or "already filed" in line:
            print(f"  kept the last boot: {line}")
            return
    print("  the last boot's log could not be filed - staging anyway")


def the_loader():
    """The UEFI loader xtask's own build produced.

    The bootloader crate builds it as part of xtask's build and leaves it
    under target/debug/build/bootloader/*/out/bin - nothing copies it out,
    so a fresh stick used to get it by hand. Debug, not "the newest": xtask
    is built in debug and that is the loader its images carry and the
    laptop has booted. The first version of this took the newest of any
    profile and put a stale release-profile loader on a new stick, one
    that had never booted anything.
    """
    import glob
    found = glob.glob(os.path.join(ROOT, "target", "debug", "build", "bootloader",
                                   "*", "out", "bin", "bootloader-x86_64-uefi.efi"))
    return max(found, key=os.path.getmtime) if found else None


def make_bootable(stick):
    """EFI/BOOT/BOOTX64.EFI, which is what makes a stick start at all.

    Copied whenever it differs, so a stick that was only ever refreshed
    and one that came out of the packet end up the same. A new stick in
    December had every file of Muninn on it and nothing to boot them.
    """
    src = the_loader()
    if src is None:
        sys.exit("no UEFI loader in target/ - run `cargo run -p xtask` first")
    folder = os.path.join(stick, "EFI", "BOOT")
    dst = os.path.join(folder, "BOOTX64.EFI")
    want = digest(src)
    if os.path.exists(dst) and digest(dst) == want:
        print(f"  {'EFI/BOOT/BOOTX64.EFI':<16} already current")
        return
    os.makedirs(folder, exist_ok=True)
    shutil.copyfile(src, dst)
    if digest(dst) != want:
        sys.exit("BOOTX64.EFI copied but does not match - bad write")
    print(f"  {'EFI/BOOT/BOOTX64.EFI':<16} copied, {os.path.getsize(dst)} bytes - the stick boots")


# The last wallpaper made, kept beside the build by tools/wallpaper.py.
WALLPAPER = os.path.join(ROOT, "target", "WALLPAPR.RAW")


def keep_wallpaper(stick):
    """The desktop's picture, if the stick has none.

    A stick that already has one keeps it - choosing a picture is the
    user's, and this only fills a gap. The picture comes from the copy
    tools/wallpaper.py leaves in target/ each time it is run.
    """
    dst = os.path.join(stick, "WALLPAPR.RAW")
    if os.path.exists(dst):
        print(f"  {'WALLPAPR.RAW':<16} already there - kept")
        return
    if not os.path.exists(WALLPAPER):
        print(f"  {'WALLPAPR.RAW':<16} none made yet - the desktop will be plain; "
              "tools/wallpaper.py <picture> makes one")
        return
    want = digest(WALLPAPER)
    shutil.copyfile(WALLPAPER, dst)
    if digest(dst) != want:
        sys.exit("WALLPAPR.RAW copied but does not match - bad write")
    print(f"  {'WALLPAPR.RAW':<16} copied, {os.path.getsize(dst)} bytes")


# What tools/fonts/fetch.py unpacks.
FONTS = os.path.join(ROOT, "target", "fonts", "Fonts")


def put_fonts(stick):
    """The fonts programs draw text with, in the folder they are looked
    for. Fonts somebody else put there stay."""
    folder = os.path.join(stick, "Fonts")
    os.makedirs(folder, exist_ok=True)
    copied = 0
    names = sorted(os.listdir(FONTS))
    for name in names:
        src, dst = os.path.join(FONTS, name), os.path.join(folder, name)
        want = digest(src)
        if os.path.exists(dst) and digest(dst) == want:
            continue
        shutil.copyfile(src, dst)
        if digest(dst) != want:
            sys.exit(f"Fonts/{name} copied but does not match - bad write")
        copied += 1
    print(f"  {'Fonts':<16} {copied} of {len(names)} copied, the rest already current")


def main():
    stick = find_stick()
    print(f"stick: {stick}")

    # Before anything is written over.
    keep_the_last_boot(stick)

    # The last boot's shader dumps, which collect.py has filed by now (or
    # which belonged to a boot nobody collected): a new build's are its
    # own, and dumps of two builds side by side would read as one.
    # And its pictures of the screen, filed the same way.
    shots = [n for n in os.listdir(stick) if n.upper().startswith("SHOT-") and n.upper().endswith(".BMP")]
    for n in shots:
        os.remove(os.path.join(stick, n))
    if shots:
        print(f"  {'SHOT-*.BMP':<16} cleared, {len(shots)} from the last boot")
    dumps = os.path.join(stick, "DUMPS")
    if os.path.isdir(dumps):
        n = len(os.listdir(dumps))
        shutil.rmtree(dumps)
        print(f"  {'DUMPS':<16} cleared, {n} files from the last boot")
    # And the frame the Vulkan driver captured, the same way.
    frames = os.path.join(stick, "FRAMES")
    if os.path.isdir(frames):
        n = len(os.listdir(frames))
        shutil.rmtree(frames)
        print(f"  {'FRAMES':<16} cleared, {n} files from the last boot")

    # The one file nothing builds. Written rather than copied, from the
    # same bytes the image packer uses, because the copy here was
    # whatever had been put there last - three evenings old, still saying
    # "Heka", and the subject of a check that hashed it. It passed in the
    # emulator and failed on hardware, which is the worst way for two
    # copies of a file to differ.
    at = os.path.join(stick, "HELLO.TXT")
    if not os.path.exists(at) or open(at, "rb").read() != programs.HELLO_TEXT:
        with open(at, "wb") as f:
            f.write(programs.HELLO_TEXT)
        print(f"  {'HELLO.TXT':<16} written, {len(programs.HELLO_TEXT)} bytes")
    # DXVK's configuration, beside everything that runs through it.
    at = os.path.join(stick, "dxvk.conf")
    if not os.path.exists(at) or open(at, "rb").read() != programs.DXVK_CONF:
        with open(at, "wb") as f:
            f.write(programs.DXVK_CONF)
        print(f"  {'dxvk.conf':<16} written, {len(programs.DXVK_CONF)} bytes")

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
    # The kernel's own stamp, which is a staleness question and belongs
    # with the others. Checked here rather than at the end: the first
    # version refused *after* copying, which left the stick holding a
    # new kernel and an old STAGED.TXT - the half-staged state this
    # file's own comment calls worse than none.
    stamp = build_stamp()
    baked = baked_stamp(os.path.join(ROOT, PIECES[0][1]), stamp)
    if baked != stamp:
        stale.append(f"kernel-x86_64: built from {baked}, tree says {stamp}")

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

    # What was staged, left on the stick itself. Nothing reads this at
    # boot; it is here so that afterwards the boot log's own stamp can
    # be held against it.
    note = (f"{stamp}\n"
            f"staged {time.strftime('%Y-%m-%d %H:%M:%S', time.localtime())}\n"
            f"kernel {digest(os.path.join(ROOT, PIECES[0][1]))}\n")
    with open(os.path.join(stick, "STAGED.TXT"), "w", encoding="ascii") as f:
        f.write(note)

    # The card's firmware, under the 8.3 names the kernel reads it with.
    # This used to be a hand rename nothing recorded, and when the stick
    # was wiped the mapping had to be dug back out of a boot log.
    if not firmware.stage(stick, quiet=True):
        sys.exit("the firmware did not stage - the stick is not bootable for "
                 "the GPU work")

    # What makes a stick a boot stick rather than a folder of files.
    make_bootable(stick)
    keep_wallpaper(stick)
    put_fonts(stick)

    print(f"{changed} file(s) updated, all verified")
    print(f"staged build:   {stamp}")
    print("a boot log's third line must say the same, or it booted something else")


if __name__ == "__main__":
    main()
