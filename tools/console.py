"""Boots Heka and talks to its shell over a socket.

QEMU's stdio character device does not forward piped input on Windows,
so the guest's serial port is exposed as a TCP socket instead. That also
makes a shell session scriptable: boot, wait for the prompt, send
commands, keep everything that came back.
"""
import socket, subprocess, sys, time, os

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
QEMU = r"C:\Program Files\qemu\qemu-system-x86_64.exe"
PORT = 4555
MONITOR = 4556

# A command of the form key:a,b,enter is typed on the emulated USB
# keyboard through QEMU's monitor instead of sent down the serial line.
# Serial proves the shell works; only this proves the keyboard does.
cmds = sys.argv[1:] or ["help", "exit"]

args = [
    QEMU, "-accel", "whpx", "-smp", "4",
    "-drive", f"format=raw,file={ROOT}/target/heka-bios.img",
    "-drive", f"file={ROOT}/target/heka-disk.img,if=none,id=nvm,format=raw",
    "-device", "nvme,serial=heka0,drive=nvm",
    "-device", "qemu-xhci,id=xhci",
    "-device", "usb-kbd,bus=xhci.0",
    "-drive", f"file={ROOT}/target/heka-stick.img,if=none,id=stick,format=raw",
    "-device", "usb-storage,bus=xhci.0,drive=stick",
    "-serial", f"tcp:127.0.0.1:{PORT},server,nowait",
    "-monitor", f"tcp:127.0.0.1:{MONITOR},server,nowait",
    "-m", "4096M", "-no-reboot", "-display", "none",
]
def refuse_if_stale():
    """Stops a stale image being mistaken for a tested one.

    A build that fails leaves the previous image in place, and this
    harness will happily boot it - so a change that does not compile
    looks exactly like a change that compiles and does nothing. That
    cost a commit that did not build and an evening spent debugging a
    fault in code the binary did not contain.

    The check is one line of arithmetic and it is not optional.
    """
    image = os.path.join(ROOT, "target", "heka-bios.img")
    if not os.path.exists(image):
        sys.exit("no image at all - build first")
    built = os.path.getmtime(image)
    newest, which = 0, None
    for folder in ("kernel/src", "userland"):
        for base, _, files in os.walk(os.path.join(ROOT, folder)):
            if "target" in base.split(os.sep):
                continue
            for f in files:
                if f.endswith((".rs", ".ld", ".toml")):
                    at = os.path.join(base, f)
                    when = os.path.getmtime(at)
                    if when > newest:
                        newest, which = when, at
    if newest > built:
        rel = os.path.relpath(which, ROOT)
        sys.exit(f"the image is older than {rel} - the build did not take")


refuse_if_stale()
qemu = subprocess.Popen(args, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)

s = None
for _ in range(100):
    try:
        s = socket.create_connection(("127.0.0.1", PORT), timeout=2)
        break
    except OSError:
        time.sleep(0.1)
if s is None:
    qemu.kill()
    sys.exit("could not reach the guest's serial port")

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
end = time.time() + 180
while b"heka>" not in out and time.time() < end:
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

for c in cmds:
    if c.startswith("key:"):
        sendkeys(c[4:])
        pump(1)
        continue
    s.sendall(c.encode() + b"\r")
    pump(6 if c.startswith(("contend", "chase")) else 2)

pump(2)
qemu.terminate()
sys.stdout.write(out.decode("utf-8", "replace"))
