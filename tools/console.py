"""Boots Muninn and talks to its shell over a socket.

QEMU's stdio character device does not forward piped input on Windows,
so the guest's serial port is exposed as a TCP socket instead. That also
makes a shell session scriptable: boot, wait for the prompt, send
commands, keep everything that came back.
"""
import socket, subprocess, sys, time, os

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
QEMU = r"C:\Program Files\qemu\qemu-system-x86_64.exe"
def free_port():
    """A local port nobody has, asked of the system.

    Not a fixed number: Windows sets ranges of ports aside for itself at
    each start (`netsh int ipv4 show excludedportrange protocol=tcp`),
    a different set each time, and the emulator cannot have one of those.
    """
    with socket.socket() as s:
        s.bind(("127.0.0.1", 0))
        return s.getsockname()[1]


PORT = free_port()
MONITOR = free_port()

# A command of the form key:a,b,enter is typed on the emulated USB
# keyboard through QEMU's monitor instead of sent down the serial line.
# Serial proves the shell works; only this proves the keyboard does.
cmds = sys.argv[1:] or ["help", "exit"]

# The Windows hypervisor hides some of the processor from the guest -
# process context identifiers among them, even when asked for by name.
# Software emulation shows the whole instruction set, slowly, which is
# the only way to exercise those paths without rebooting the laptop.
#   set MUNINN_ACCEL=tcg
ACCEL = os.environ.get("MUNINN_ACCEL", "whpx")

# BIOS by default, because it boots faster and is what every other test
# has used. --uefi boots the other image through OVMF instead, which is
# the only way to exercise anything that calls the firmware's runtime
# services: a BIOS boot leaves none behind, so that code is unreachable
# here without it.
UEFI = "--uefi" in sys.argv
# Another stick than the suite's: one made with MUNINN_ADD, say.
STICK = os.environ.get("MUNINN_STICK", f"{ROOT}/target/muninn-stick.img")
# MUNINN_SLOW=1: the stick is as slow as a real one. The file behind it
# answers in microseconds, and what queues for a stick never queued here.
#
# MUNINN_SLOW=2: as slow as the one the laptop starts from was when it was
# timed from Windows with nothing held back (2026-12-31): 39 MB/s and
# 2.6 ms for four kilobytes read, 2.3 ms for four kilobytes written, and
# a megabyte a second of anything longer, because it stands still for half
# a second every few hundred kilobytes. Here that megabyte is spread
# evenly, so whoever waits behind one write waits less than on the stick.
SLOW = {"": "", "0": "",
        "2": ",".join(["", "throttling.iops-read=380", "throttling.bps-read=39000000",
                       "throttling.iops-write=430", "throttling.bps-write=1000000"]),
        }.get(os.environ.get("MUNINN_SLOW", ""),
              ",".join(["", "throttling.iops-read=800", "throttling.bps-read=60000000",
                        "throttling.iops-write=120", "throttling.bps-write=12000000"]))
WAV = os.environ.get("MUNINN_WAV", "")
FORWARD = "".join(f",hostfwd=tcp:127.0.0.1:{a}-:{b}" for a, b in
                  (pair.split(":") for pair in os.environ.get("MUNINN_FWD", "").split(",") if pair))
if UEFI:
    sys.argv.remove("--uefi")
FIRMWARE = "uefi" if UEFI else "bios"
OVMF = os.environ.get("MUNINN_OVMF",
    r"C:/Program Files/qemu/share/edk2-x86_64-code.fd")
CPU = "max" if ACCEL == "tcg" else "host,+pcid,+invpcid"

if UEFI:
    # The variable store is copied per run. OVMF writes to it, and a
    # shared read-only one makes it refuse to boot - while a persistent
    # one would let a run leave state behind for the next.
    import shutil
    VARS = f"{ROOT}/target/ovmf-vars.fd"
    if not os.path.exists(VARS):
        shutil.copyfile(r"C:/Program Files/qemu/share/edk2-i386-vars.fd", VARS)

args = [
    QEMU, "-accel", ACCEL, "-smp", "4",
    # The host's own feature set, so RDRAND is there. Without it the
    # emulator reports no hardware random generator, TLS correctly
    # refuses to make a key out of a guessable one, and the whole of it
    # can only be tested by rebooting the laptop.
    # +pcid,+invpcid because the Windows hypervisor does not pass those
    # two through by default, and without them the tagged translation
    # buffer can only be exercised by rebooting the laptop.
    "-cpu", CPU,
    *(["-drive", f"if=pflash,format=raw,readonly=on,file={OVMF}",
       "-drive", f"if=pflash,format=raw,file={ROOT}/target/ovmf-vars.fd"]
      if UEFI else []),
    "-drive", f"format=raw,file={ROOT}/target/muninn-{FIRMWARE}.img",
    "-drive", f"file={ROOT}/target/muninn-disk.img,if=none,id=nvm,format=raw",
    # MUNINN_OWN=<image>: a second namespace behind the same controller, as
    # the suite has - a disk with a partition table, for what is done with
    # a partition of Muninn's own on somebody else's disk.
    *(["-drive", f"file={os.environ['MUNINN_OWN']},if=none,id=own,format=raw",
       "-device", "nvme,id=nvme0,serial=muninn0",
       "-device", "nvme-ns,drive=nvm,bus=nvme0,nsid=1",
       "-device", "nvme-ns,drive=own,bus=nvme0,nsid=2"]
      if os.environ.get("MUNINN_OWN") else ["-device", "nvme,serial=muninn0,drive=nvm"]),
    "-device", "qemu-xhci,id=xhci",
    "-device", "usb-kbd,bus=xhci.0",
    # MUNINN_MOUSE=1: a mouse as well, moved with mon:mouse_move and
    # mon:mouse_button.
    *(["-device", "usb-mouse,bus=xhci.0"] if os.environ.get("MUNINN_MOUSE") else []),
    "-drive", f"file={STICK},if=none,id=stick,format=raw{SLOW}",
    "-device", "usb-storage,bus=xhci.0,drive=stick",
    # A network card, and a network behind it. `user` mode gives the
    # guest a gateway, a DHCP server and a way out to the real internet
    # without needing anything of the host - which is what makes the
    # protocols testable on every run instead of once a reboot.
    # An HD Audio controller, the one device QEMU offers with a plain
    # MSI capability and no MSI-X.
    "-device", "intel-hda",
    # The controller alone has nothing on its serial link, so a reset
    # finds no codecs and there is nobody to send a verb to. This is
    # the codec: a separate device on the HDA bus, which is exactly how
    # the hardware is arranged.
    # What it plays goes nowhere - or, with MUNINN_WAV=<file>, into that
    # file, which tools/wavcheck.py looks at. Never out loud: this runs on
    # a PC somebody is using.
    # MUNINN_CODEC=none leaves it out: a controller with nobody behind it,
    # which is as near as the emulator comes to the laptop's codec that
    # does not answer, and has everything said that is said then.
    *([] if os.environ.get("MUNINN_CODEC") == "none" else ["-device", "hda-duplex,audiodev=snd0"]),
    "-audiodev", (f"wav,id=snd0,path={WAV},out.frequency=48000" if WAV else "none,id=snd0"),
    # MUNINN_FWD=9333:9223: a port of this machine, on its loopback address
    # only, carried to that port of the guest - how a test here reaches a
    # program listening in Muninn. Unset, nothing reaches in.
    "-netdev", "user,id=net0" + FORWARD,
    # The 82574L, for it interrupts by a message, as the laptop's card
    # does. MUNINN_NIC=e1000 has the older one, which can only be asked.
    "-device", os.environ.get("MUNINN_NIC", "e1000e") + ",netdev=net0",
    "-serial", f"tcp:127.0.0.1:{PORT},server,nowait",
    "-monitor", f"tcp:127.0.0.1:{MONITOR},server,nowait",
    # MUNINN_MEM=6144M: more than the usual, for a program that wants it.
    "-m", os.environ.get("MUNINN_MEM", "4096M"), "-no-reboot", "-display", "none",
]
def newest_source(*folders):
    """The most recently touched source file under any of these, and when."""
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


def refuse_if_stale():
    """Stops a stale artifact being mistaken for a tested one.

    A build that fails leaves the previous artifact in place, and this
    harness will happily boot it - so a change that does not compile
    looks exactly like a change that compiles and does nothing. That
    cost a commit that did not build and an evening spent debugging a
    fault in code the binary did not contain.

    The first version of this checked one thing: the kernel image
    against every source file in the project. That is too coarse in a
    way that matters. The kernel image does not contain the user
    programs - they are separate crates, built by separate tools, and
    they travel in the disk image. So editing a program, rebuilding
    only the kernel, and booting would pass this check with a stale
    program on the disk, which is the same bug one layer down.

    So each artifact is checked against the sources that are actually
    its own, and the disk image against the artifacts it was packed
    from. Every entry here is a boot that could otherwise lie.
    """
    pairs = [
        (f"target/muninn-{FIRMWARE}.img", ("kernel/src",)),
        ("target/HELLO.HK", ("userland/hello",)),
        ("target/KERNEL32.SHM", ("userland/kernel32",)),
        ("userland/win/target/x86_64-pc-windows-msvc/release/winhello.exe",
         ("userland/win",)),
        ("userland/realwin/target/release/realwin.exe", ("userland/realwin",)),
        ("userland/linux/target/x86_64-unknown-none/release/linuxhello",
         ("userland/linux",)),
        ("userland/muslhello/target/x86_64-unknown-linux-musl/release/muslhello", ("userland/muslhello",)),
        ("userland/testdll/target/x86_64-pc-windows-msvc/release/muninn.dll", ("userland/testdll",)),
        ("userland/msvcrt/target/x86_64-pc-windows-msvc/release/msvcrt.dll", ("userland/msvcrt",)),
        ("userland/advapi32/target/x86_64-pc-windows-msvc/release/advapi32.dll", ("userland/advapi32",)),
        ("userland/user32/target/x86_64-pc-windows-msvc/release/user32.dll", ("userland/user32",)),
        ("userland/ws2_32/target/x86_64-pc-windows-msvc/release/ws2_32.dll", ("userland/ws2_32",)),

        ("userland/dlluser/target/x86_64-pc-windows-msvc/release/dlluser.exe", ("userland/dlluser",)),
        ("userland/threads/target/x86_64-pc-windows-msvc/release/threads.exe", ("userland/threads",)),
        ("userland/launcher/target/x86_64-pc-windows-msvc/release/launcher.exe", ("userland/launcher",)),
        ("userland/args/target/x86_64-pc-windows-msvc/release/args.exe", ("userland/args",)),
        ("userland/heaptest/target/x86_64-pc-windows-msvc/release/heaptest.exe", ("userland/heaptest",)),
        ("userland/crttest/target/x86_64-pc-windows-msvc/release/crttest.exe", ("userland/crttest",)),
    ]
    for artifact, folders in pairs:
        at = os.path.join(ROOT, artifact)
        if not os.path.exists(at):
            sys.exit(f"no {artifact} - run `cargo run -p xtask` first")
        built = os.path.getmtime(at)
        newest, which = newest_source(*folders)
        if newest > built:
            rel = os.path.relpath(which, ROOT)
            sys.exit(f"{artifact} is older than {rel} - the build did not take")

    # And the disk image against everything packed into it. A fresh
    # program that never reached the filesystem is not on the machine.
    disk = os.path.join(ROOT, "target", "muninn-disk.img")
    if not os.path.exists(disk):
        sys.exit("no target/muninn-disk.img - run `cargo run -p xtask` first")
    packed = os.path.getmtime(disk)
    for artifact, _ in pairs[1:]:
        at = os.path.join(ROOT, artifact)
        if os.path.getmtime(at) > packed:
            sys.exit(f"the disk image is older than {artifact} - "
                     "it was not packed in")


refuse_if_stale()
# What the emulator says for itself is kept, and shown if it never
# answers: it is the only one that knows why it could not start.
SAID = f"{ROOT}/target/qemu-console.err"
with open(SAID, "wb") as said:
    qemu = subprocess.Popen(args, stdout=subprocess.DEVNULL, stderr=said)

s = None
for _ in range(100):
    if qemu.poll() is not None:
        break
    try:
        s = socket.create_connection(("127.0.0.1", PORT), timeout=2)
        break
    except OSError:
        time.sleep(0.1)
if s is None:
    how = "is running" if qemu.poll() is None else f"ended with {qemu.returncode}"
    qemu.kill()
    qemu.wait()
    with open(SAID, encoding="utf-8", errors="replace") as said:
        sys.exit(f"could not reach the guest's serial port; the emulator {how} and said:\n{said.read()}")

s.settimeout(0.5)
out = bytearray()

def pump(seconds):
    end = time.time() + seconds
    while time.time() < end:
        try:
            b = s.recv(4096)
            if not b:
                return
            out.extend(b)
        except socket.timeout:
            pass
        except OSError:
            # The guest turned the machine off and qemu went with it.
            # That is a result, not a crash.
            return

# Wait for the prompt rather than guessing how long boot takes.
#
# Three hundred rather than one hundred and eighty, because the boot grew
# past the old budget and the symptom was indistinguishable from a hang:
# the log simply stopped mid-check, with no prompt and no poweroff, and
# the kernel was read as having deadlocked. It had not. Asking the
# monitor where every core was found one at the prompt polling for a key
# and the rest halted - a perfectly finished boot that the harness had
# given up on. The measurements are worth the minutes; a timeout that
# looks like a crash is not.
# A program started from AUTORUN.TXT that never returns - a GUI program
# at its dialog, say - means no prompt; MUNINN_PROMPT_WAIT shortens the
# wait for one so the run ends with whatever the program said.
end = time.time() + float(os.environ.get("MUNINN_PROMPT_WAIT", "300"))
while b"muninn>" not in out and time.time() < end:
    pump(0.5)

def sendkeys(spec):
    """Type on the emulated keyboard, one key name at a time."""
    try:
        m = socket.create_connection(("127.0.0.1", MONITOR), timeout=2)
    except OSError:
        out.extend(b"\n[monitor unreachable]\n")
        return
    m.settimeout(1)
    time.sleep(0.2)
    for name in spec.split(","):
        name = name.strip()
        if not name:
            continue
        m.sendall(f"sendkey {name}\n".encode())
        time.sleep(0.15)
        pump(0.15)
    m.close()

def monitor(line):
    """One command to QEMU's own monitor - `screendump <file>` is the
    one that matters: what the guest has on the glass, which the serial
    line cannot say, written as a PPM."""
    try:
        m = socket.create_connection(("127.0.0.1", MONITOR), timeout=2)
    except OSError:
        out.extend(b"\n[monitor unreachable]\n")
        return
    m.settimeout(1)
    time.sleep(0.2)
    m.sendall(line.encode() + b"\n")
    time.sleep(1.0)
    m.close()

for c in cmds:
    if c.startswith("key:"):
        sendkeys(c[4:])
        pump(1)
        continue
    if c.startswith("mon:"):
        monitor(c[4:])
        pump(1)
        continue
    # wait:N - let N seconds pass, reading what comes back; for a program
    # that has to talk to the network before there is anything to see.
    if c.startswith("wait:"):
        pump(float(c[5:]))
        continue
    # The machine gone - a panic ends QEMU - is when what it said last
    # matters most, so the log is still written.
    try:
        s.sendall(c.encode() + b"\r")
    except OSError:
        out.extend(f"\n[the machine was gone before {c!r} could be typed]\n".encode())
        break
    pump(6 if c.startswith(("contend", "chase")) else 2)

pump(2)
qemu.terminate()
text = out.decode("utf-8", "replace")

# Every run, kept whole, before anything gets to filter it.
#
# This is here because the output of a run is routinely read through a
# pipeline - grep for the verdict, sed for one section - and a pipeline
# silently discards the part of the answer that was not asked for. Twice
# in one evening the thing being hunted was printed by the kernel and
# thrown away by a `head` on the far end of a pipe. The terminal copy is
# a convenience; this one is the record.
runs = os.path.join(ROOT, "runs")
os.makedirs(runs, exist_ok=True)
stamp = time.strftime("%Y%m%d-%H%M%S")
path = os.path.join(runs, f"{stamp}-console.log")
with open(path, "w", encoding="utf-8") as f:
    f.write(text)

# And a stable name, so "the last run" never has to be looked up.
latest = os.path.join(runs, "latest.log")
with open(latest, "w", encoding="utf-8") as f:
    f.write(text)

# A Windows console's own encoding has not every letter the log can hold.
sys.stdout.reconfigure(encoding="utf-8")
sys.stdout.write(text)
sys.stdout.write(f"\n  log: {path}\n")
