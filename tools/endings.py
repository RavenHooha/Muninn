"""Every way the machine is stopped on purpose, and whether it said why.

A machine that is stopping cannot check itself, so this does it from outside:
one boot in the emulator for each `crash`, and then the box
(kernel/src/blackbox.rs) read out of the stick's image. `killed` is a power
cut: the emulator is ended while the machine is talking.

    python3 -I tools/endings.py            all of them, about half a minute each
    python3 -I tools/endings.py files busy only those
"""
import os, re, subprocess, sys

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
STICK = os.path.join(ROOT, "target", f"endings-stick-{os.getpid()}.img")  # several of these may run at once

# What is typed; what the box has to say; whether it has to say why.
WAYS = {
    "panic": ("crash panic", "asked for at the prompt", True),
    "files": ("crash panic files", "with the volumes held", True),
    "memory": ("crash panic memory", "with the heap held", True),
    # The stick itself is in use: nothing may be written, and the log up to
    # then is there all the same.
    "stick": ("crash panic stick", "4 of 4 cores online", False),
    "busy": ("crash panic busy", "with every core busy", True),
    "pf": ("crash pf", "PAGE FAULT", True),
    "gp": ("crash gp", "GENERAL PROTECTION FAULT", True),
    # And again before it has stopped the others: that there was a first, and
    # where, is said by the second.
    "twice": ("crash twice", "This went wrong while saying what went wrong before it: a fault", True),
    "killed": ("ls", "ls took", False),
    # Not an end at all: the machine goes on.
    "frame": ("crash frame", "was thrown away", False),
    # A write far beside the sound chip's ring: once it is a gap in what is
    # played, and twice the end.
    "sound": ("audio song on;crash sound", "the mixer began again: true", False),
    "sounds": ("audio song on;crash sound;crash sound", "PAGE FAULT", True),
    # Two that go on running, with something wrong that the watchers have to
    # find by themselves: each waits for what the other has, and a core that
    # lets nothing in for 25 s and then does.
    "locks": ("crash locks", "is STUCK: it has waited", False),
    "deaf": ("crash deaf", "moved again", False),
    # The power goes in the middle of a change to the stick's files, and the
    # boot after that finishes it.
    "journal": ("crash journal", "the file from before is there: true", False),
    # Not an end either: a program stopped while one of its threads is some
    # seconds inside a write to a slow stick. What it held - a file, open and
    # shared with nobody - is let go of when that thread is out, and the
    # next program opens it. It used to be held until the machine went off.
    "late": ("limit 3 FILETEST.EXE late;FILETEST.EXE latecheck", "opens again, shared with nobody", False),
}

# Ways that need the stick to be as slow as a real one, and how slow.
SLOW = {"late": "2"}
# And ways that take longer than the rest to come to what is looked for.
LONG = {"locks": 30, "deaf": 30, "late": 40}


def box():
    b = open(STICK, "rb").read()
    at = b.find(b"MUNINN BLACK BOX 1\nboot ")
    if at < 0:
        return None
    b = b[at:at + (1 << 20)]
    state = re.search(rb"^state (.*)$", b[:4096], re.M)[1].decode()
    pieces = {}
    for p in range(65536, len(b), 4096):
        m = re.match(rb"\[\[(\d{8}) (\d{4})\]\]\n", b[p:p + 18])
        if m:
            pieces[int(m[1])] = b[p + 18:p + 18 + int(m[2])]
    log = b"".join(pieces[n] for n in sorted(pieces))
    return state, b[4096:65536].decode("utf-8", "replace").strip(), log.decode("utf-8", "replace")


bad = 0
for way in sys.argv[1:] or WAYS:
    typed, wanted, why = WAYS[way]
    env = dict(os.environ, MUNINN_QUICK="1", MUNINN_AUTORUN=typed, MUNINN_STICK=STICK)
    if way in SLOW:
        env["MUNINN_SLOW"] = SLOW[way]
    subprocess.run([sys.executable, "-I", os.path.join(ROOT, "tools", "mkstick.py"), STICK], env=env, cwd=ROOT,
                   check=True, stdout=subprocess.DEVNULL)
    subprocess.run([sys.executable, "-I", os.path.join(ROOT, "tools", "console.py"), f"wait:{LONG.get(way, 9)}"], env=env, cwd=ROOT,
                   stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, timeout=120)
    found = box()
    if way == "journal" and found and "written down and not done: true" in found[2] and "is there: false" in found[2]:
        subprocess.run([sys.executable, "-I", os.path.join(ROOT, "tools", "console.py"), "wait:9"], env=env, cwd=ROOT,
                       stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, timeout=120)
        found = box()
        found = (found[0], "", found[2]) if found and "of it finished now" in found[2] else None
    if found is None:
        good, said = False, "there is no box"
    else:
        state, cause, log = found
        good = state == ("ended" if why else "running") and wanted in (cause if why else log)
        said = f"{state}; {len(cause)} bytes of why, {len(log)} of log"
    bad += not good
    print(f"  [{'pass' if good else 'FAIL'}] {way:<7} {said}", flush=True)
if os.path.exists(STICK):
    os.remove(STICK)
sys.exit(bad != 0)
