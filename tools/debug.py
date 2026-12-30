"""Boots Muninn under QEMU's own debugging, which sees what the guest cannot.

Two modes.

  python tools/debug.py trace [cmd ...]
      Logs every exception and interrupt the processor takes, with the
      full register state at the moment it is taken, written by the
      hypervisor from outside. For a fault the guest cannot survive long
      enough to report - a triple fault, a bad descriptor, anything in
      the first instructions after a privilege change - this is the only
      account there is.

  python tools/debug.py gdb
      Starts QEMU halted with a gdb stub on :1234 and prints what to
      attach with. Breakpoints and single stepping.

The guest's own fault dump stays the tool of record on real hardware,
where there is no hypervisor to ask and no serial port to ask over.
This is for the emulator, where there is.
"""
import os
import subprocess
import sys
import socket
import time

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
LOG = os.path.join(ROOT, "target", "qemu-trace.log")


def base_args():
    return [
        QEMU, "-smp", "4",
        "-drive", f"format=raw,file={ROOT}/target/muninn-bios.img",
        "-drive", f"file={ROOT}/target/muninn-disk.img,if=none,id=nvm,format=raw",
        "-device", "nvme,serial=muninn0,drive=nvm",
        "-device", "qemu-xhci,id=xhci",
        "-device", "usb-kbd,bus=xhci.0",
        "-drive", f"file={ROOT}/target/muninn-stick.img,if=none,id=stick,format=raw",
        "-device", "usb-storage,bus=xhci.0,drive=stick",
        "-m", "4096M", "-no-reboot", "-display", "none",
    ]


def trace(cmds):
    # No whpx: the hardware accelerator runs the guest on the real CPU,
    # so there is nothing for QEMU to narrate. Tracing needs the
    # interpreter, which is slower and tells you everything.
    args = base_args() + [
        "-d", "int,guest_errors,cpu_reset",
        "-D", LOG,
        "-serial", f"tcp:127.0.0.1:{PORT},server,nowait",
    ]
    qemu = subprocess.Popen(args, stdout=subprocess.DEVNULL,
                            stderr=subprocess.DEVNULL)
    s = None
    for _ in range(200):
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
    end = time.time() + 240
    while time.time() < end and qemu.poll() is None:
        try:
            b = s.recv(4096)
            if not b:
                break
            out.extend(b)
            if b"muninn>" in bytes(out[-200:]) and cmds:
                s.sendall((cmds.pop(0) + "\n").encode())
        except socket.timeout:
            pass
        except OSError:
            break
    try:
        qemu.kill()
    except Exception:
        pass
    sys.stdout.write(out.decode("utf-8", "replace"))
    print(f"\n---- qemu trace written to {LOG} ----")


def gdb():
    args = base_args() + ["-s", "-S", "-serial",
                          f"tcp:127.0.0.1:{PORT},server,nowait"]
    print("qemu is halted at the first instruction. attach with:")
    print("  gdb -ex 'target remote :1234'")
    print(f"serial is on tcp:127.0.0.1:{PORT}")
    subprocess.call(args)


if __name__ == "__main__":
    mode = sys.argv[1] if len(sys.argv) > 1 else "trace"
    if mode == "gdb":
        gdb()
    else:
        trace(sys.argv[2:])
