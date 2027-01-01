#!/usr/bin/env python3
"""Everything that can be checked on the build machine, and only what a
change can have touched.

    python3 -I tools/check.py            what is not known to pass
    python3 -I tools/check.py --list     the same, said and not run
    python3 -I tools/check.py --all      everything, known or not

Every crate is built and every host test run - the shader compiler's, the
pushbuffer library's, and the harnesses that compile the kernel's own
files for this computer. A check that passes is remembered by the hash of
everything that went into it: the crate's files, the files it includes
from elsewhere, the crates it depends on, the toolchain, the command.
While that hash is the same the answer is the same, and it is not asked
again. The idea is Blood's compiler's, and older than it; a commit used
to build ninety crates to learn what the last commit had, and ran none of
the tests.

What would make it lie is a file that goes into a check and not into its
hash. So the hash is wide - a crate's whole directory, not its sources -
and it is audited: rustc writes down every file it read, and one of ours
that is not in the hash fails the check rather than passing it.

Kept in target/check.json; deleting it costs one full run.
"""

import concurrent.futures
import glob
import hashlib
import json
import os
import pathlib
import re
import subprocess
import sys
import time

ROOT = pathlib.Path(__file__).resolve().parent.parent
CACHE = ROOT / "target" / "check.json"
# Enough to use the machine and leave it usable: each cargo may use four
# threads more.
WORKERS = 4

INCLUDE = re.compile(r'(?:#\s*\[\s*path\s*=\s*|include(?:_str|_bytes)?!\s*\(\s*)"([^"]+)"')
# Any string that climbs out of its directory: a file a test opens as it
# runs, which rustc never hears of.
CLIMBS = re.compile(r'"/?((?:\.\./)+[^"\s{}]+)"')
DEPENDS = re.compile(r'path\s*=\s*"([^"]+)"')


class Check:
    def __init__(self, name, folder, command, lock, needs=()):
        self.name = name
        self.folder = ROOT / folder
        self.command = command
        self.lock = lock          # checks that share a target directory run one at a time
        self.needs = [ROOT / n for n in needs]


def checks():
    out = [Check("kernel", "kernel", ["cargo", "build", "--release", "--target", "x86_64-unknown-none", "-q"], "kernel")]
    out.append(Check("one kind of lock", "kernel", [sys.executable, "-I", "../tools/onelock.py"], "locks",
                     needs=["tools/onelock.py"]))
    out.append(Check("memory asked for politely", "kernel", [sys.executable, "-I", "../tools/polite.py"], "polite",
                     needs=["tools/polite.py"]))
    # Found, not listed: a list has to be remembered.
    for manifest in sorted((ROOT / "userland").glob("*/Cargo.toml")):
        d = manifest.parent.relative_to(ROOT).as_posix()
        out.append(Check(d, d, ["cargo", "+nightly", "build", "--release", "-q"], d))
    for d in ("userland/shader", "userland/nvpush"):
        out.append(Check(d + " tests", d, ["cargo", "test", "-q"], d))
    for t in ("amlcheck", "drawcheck", "fatcheck", "manifestcheck", "memcheck", "needscheck", "ntfscheck", "pathcheck", "tcpcheck", "unwindcheck"):
        out.append(Check(f"tools/{t} tests", f"tools/{t}", ["cargo", "test", "-q", "-p", t], "workspace"))
    # DirectWrite's modules name each other the plain way, by `mod`, which
    # is not followed: so the whole library is named here.
    out.append(Check("tools/dwritecheck tests", "tools/dwritecheck", ["cargo", "test", "-q", "-p", "dwritecheck"],
                     "workspace", needs=["userland/dwrite"]))
    # GDI's fonts: gdi32's own file for them, on DirectWrite's font code.
    out.append(Check("tools/gdicheck tests", "tools/gdicheck", ["cargo", "test", "-q", "-p", "gdicheck"],
                     "workspace", needs=["userland/dwrite", "userland/gdi32/src/face.rs"]))
    # The C runtime's maths, against this machine's own msvcrt.dll.
    out.append(Check("tools/mathcheck tests", "tools/mathcheck", ["cargo", "test", "-q", "-p", "mathcheck"],
                     "workspace", needs=["userland/msvcrt/src/math.rs"]))
    out.append(Check("tools/intrcheck", "tools/intrcheck", ["cargo", "run", "-q", "-p", "intrcheck"], "workspace"))
    out.append(Check("xtask", "xtask", ["cargo", "build", "-q", "-p", "xtask"], "workspace"))
    out.append(Check("tools/hivecheck", "tools/hivecheck", ["cargo", "build", "--release", "-q"], "tools/hivecheck"))
    # The certificates are made by tools/tlstest/mkpki.py, which the suite
    # runs; without them there is nothing to hold the engine to.
    if (ROOT / "target/tlstest/SOFTWARE").exists():
        out.append(Check("tools/certcheck", "tools/certcheck", ["cargo", "run", "--release", "-q"],
                         "tools/certcheck", needs=["target/tlstest"]))
    return out


class Files:
    """What is in the repository, and each file's hash, read once."""

    def __init__(self):
        listed = subprocess.run(["git", "ls-files", "-z", "-co", "--exclude-standard"], cwd=ROOT,
                                capture_output=True, check=True).stdout.decode("utf-8").split("\0")
        self.all = sorted(n for n in listed if n)
        self.hashes = {}
        self.outside = {}

    def under(self, folder):
        prefix = folder.relative_to(ROOT).as_posix() + "/"
        return {n for n in self.all if n.startswith(prefix)}

    def hash(self, name):
        if name not in self.hashes:
            try:
                self.hashes[name] = hashlib.sha256((ROOT / name).read_bytes()).hexdigest()
            except OSError:
                self.hashes[name] = "missing"
        return self.hashes[name]

    def reaches(self, name):
        """The files and folders `name`, a source or a manifest, names outside itself."""
        if name in self.outside:
            return self.outside[name]
        found = set()
        path = ROOT / name
        try:
            text = path.read_text("utf-8", errors="replace")
        except OSError:
            text = ""
        if path.name == "Cargo.toml":
            wanted = [(path.parent, p) for p in DEPENDS.findall(text)]
        elif path.suffix == ".rs":
            crate = next((p for p in path.parents if (p / "Cargo.toml").exists()), path.parent)
            wanted = [(path.parent, p) for p in INCLUDE.findall(text)]
            wanted += [(base, p) for p in CLIMBS.findall(text) for base in (path.parent, crate)]
        else:
            wanted = []
        for base, p in wanted:
            at = pathlib.Path(os.path.normpath(base / p))
            if at == ROOT or not at.is_relative_to(ROOT):
                continue
            if at.exists():
                found.add(at)
            elif path.suffix == ".rs" and at.parent != ROOT and at.parent.is_dir():
                # The start of a name a macro finishes: all it could be.
                found.update(at.parent.glob(glob.escape(at.name) + "*"))
        self.outside[name] = found
        return found


def inputs(check, files):
    """Every file that goes into `check`, by name from the root."""
    # Cargo's settings are read from every directory above, too.
    names = {n for n in files.all if n in ("Cargo.toml", "Cargo.lock", "rust-toolchain.toml")
             or n.startswith(".cargo/") or n == "userland/.cargo/config.toml"}
    waiting = [check.folder, *check.needs]
    seen = set()
    while waiting:
        at = waiting.pop()
        if at in seen:
            continue
        seen.add(at)
        if at.is_dir():
            new = files.under(at)
            if not new:           # ignored by git, and named all the same
                new = {p.relative_to(ROOT).as_posix() for p in at.rglob("*") if p.is_file()}
        else:
            new = {at.relative_to(ROOT).as_posix()}
        for n in new - names:
            names.add(n)
            waiting.extend(files.reaches(n) - seen)
    return names


def fingerprint(check, names, files, toolchain):
    h = hashlib.sha256()
    h.update(json.dumps([check.command, toolchain]).encode())
    for n in sorted(names):
        h.update(f"{n}\0{files.hash(n)}\n".encode())
    return h.hexdigest()


def unhashed(check, names):
    """Files of ours rustc read for this check that its hash leaves out."""
    target = ROOT / "target" if check.lock == "workspace" else check.folder / "target"
    crate = check.folder.name.replace("-", "_")
    known = {n.lower() for n in names}
    # A library compiled for this one is audited as its own check, except
    # where it is a path dependency - which is in the hash as a folder.
    missing = set()
    for d in target.glob("**/*.d"):
        if not re.match(rf"(lib)?{re.escape(crate)}[-.]", d.name) and check.lock == "workspace":
            continue
        for line in d.read_text("utf-8", errors="replace").splitlines():
            if not line.endswith(":") or line.startswith("#"):
                continue
            p = pathlib.Path(line[:-1].replace("\\ ", " "))
            p = pathlib.Path(os.path.normpath(p if p.is_absolute() else
                                              (ROOT if check.lock == "workspace" else check.folder) / p))
            if p.is_relative_to(ROOT) and p.is_file():
                n = p.relative_to(ROOT).as_posix()
                if n.lower() not in known and "/target/" not in f"/{n}":
                    missing.add(n)
    return missing


def run(check):
    env = dict(os.environ, CARGO_BUILD_JOBS="4")
    began = time.time()
    r = subprocess.run(check.command, cwd=check.folder, env=env, stdin=subprocess.DEVNULL,
                       stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
    return r.returncode, r.stdout.decode("utf-8", errors="replace"), time.time() - began


def main():
    began = time.time()
    everything, only_say = "--all" in sys.argv, "--list" in sys.argv
    toolchain = subprocess.run(["rustc", "-vV"], cwd=ROOT, capture_output=True, check=True).stdout.decode()
    try:
        passed = {k: v for k, v in json.loads(CACHE.read_text()).items() if isinstance(v, list)}
    except (OSError, ValueError):
        passed = {}
    files = Files()
    todo, known = [], 0
    for c in checks():
        names = inputs(c, files)
        mark = fingerprint(c, names, files, toolchain)
        if mark in passed.get(c.name, []) and not everything:
            known += 1
        else:
            todo.append((c, names, mark))
    print(f"check: {known} unchanged since they passed, {len(todo)} to run", flush=True)
    if only_say:
        for c, _, _ in todo:
            print(f"  {c.name}")
        return 0

    # One queue a target directory, since cargo locks it; the longest
    # queues first.
    queues = {}
    for item in todo:
        queues.setdefault(item[0].lock, []).append(item)

    def work(queue):
        return [(c, names, mark, *run(c)) for c, names, mark in queue]

    failed = 0
    with concurrent.futures.ThreadPoolExecutor(WORKERS) as pool:
        jobs = [pool.submit(work, q) for q in sorted(queues.values(), key=lambda q: (q[0][0].name != "kernel", -len(q)))]
        for job in concurrent.futures.as_completed(jobs):
            for c, names, mark, code, said, took in job.result():
                missing = unhashed(c, names) if code == 0 else set()
                if code == 0 and not missing:
                    print(f"  ok      {c.name} ({took:.1f} s)", flush=True)
                    # Only if nothing moved while it ran.
                    again = Files()
                    if fingerprint(c, inputs(c, again), again, toolchain) == mark:
                        # The last few, so a change taken back, or another
                        # branch, is known too.
                        was = [m for m in passed.get(c.name, []) if m != mark]
                        passed[c.name] = [*was, mark][-8:]
                    continue
                failed += 1
                print(f"  FAILED  {c.name} ({took:.1f} s): {' '.join(c.command)}", flush=True)
                if missing:
                    print("    it passed, but reads files its hash leaves out, so tools/check.py would miss a "
                          "change to them:\n      " + "\n      ".join(sorted(missing)[:12]))
                else:
                    print("    " + "\n    ".join(said.strip().splitlines()[-60:]))
    CACHE.parent.mkdir(exist_ok=True)
    CACHE.write_text(json.dumps(passed, indent=1, sort_keys=True))
    print(f"check: {'FAILED - ' + str(failed) if failed else 'all pass'}, {time.time() - began:.1f} s")
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main())
