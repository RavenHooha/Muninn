"""Which imports of a set of Windows binaries Muninn cannot bind.

    python tools/importgaps.py <directory> <file.dll|exe> [more files...]

For each binary, reads its import table and its delay-load table and
resolves every imported name the way Muninn's loader would:

- the library name goes through the loader's substitutions - the C
  runtime's names to msvcrt, and API set names through Windows' schema
  as kernel/src/apiset.rs translates it (the table and the translation
  are read from the kernel's own source, so this cannot disagree with
  the loader about where a set goes);
- a name answered by the shim is looked up in the shim's export list
  (WANTED in tools/mkshim.py);
- any other library is looked up in the export table of the DLL this
  tree builds for it (the paths xtask puts on the disk), by name or by
  ordinal, falling back to the shim by name as the loader does;
- a library the directory itself provides (the program's own DLLs) is
  skipped.

Prints, per binary and library, the names nothing provides. Nothing is
run; the binaries are only read. Build the userland DLLs first, or every
name in them reads as missing.
"""

import io
import os
import re
import struct
import sys

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))


def pe_tables(path):
    data = io.open(path, "rb").read()
    pe = struct.unpack_from("<I", data, 0x3C)[0]
    count = struct.unpack_from("<H", data, pe + 6)[0]
    optional = struct.unpack_from("<H", data, pe + 20)[0]
    opt = pe + 24
    magic = struct.unpack_from("<H", data, opt)[0]
    dirs = opt + (112 if magic == 0x20B else 96)
    sections = []
    for i in range(count):
        at = pe + 24 + optional + 40 * i
        vsize, va, rsize, raw = struct.unpack_from("<IIII", data, at + 8)
        sections.append((va, max(vsize, rsize), raw))

    def off(rva):
        for va, size, raw in sections:
            if va <= rva < va + size:
                return rva - va + raw
        return rva

    def directory(i):
        return struct.unpack_from("<II", data, dirs + 8 * i)

    def cstr(rva):
        o = off(rva)
        return data[o:data.index(b"\0", o)].decode("latin1")

    return data, off, directory, cstr, magic


def exports(path):
    """{ordinal: name or None} for a DLL, forwarders included."""
    data, off, directory, cstr, _ = pe_tables(path)
    rva, size = directory(0)
    if not rva:
        return {}
    o = off(rva)
    base, nfunc, nname, afunc, aname, aord = struct.unpack_from("<IIIIII", data, o + 16)
    names = {}
    for i in range(nname):
        n = struct.unpack_from("<I", data, off(aname) + 4 * i)[0]
        k = struct.unpack_from("<H", data, off(aord) + 2 * i)[0]
        names[k] = cstr(n)
    out = {}
    for i in range(nfunc):
        if struct.unpack_from("<I", data, off(afunc) + 4 * i)[0]:
            out[base + i] = names.get(i)
    return out


def imports(path):
    """[(library, delay, [names or '#ordinal'])]."""
    data, off, directory, cstr, magic = pe_tables(path)
    width = 8 if magic == 0x20B else 4
    out = []
    for which in (1, 13):
        rva, _ = directory(which)
        if not rva:
            continue
        o = off(rva)
        while True:
            if which == 1:
                lookup, _, _, name, iat = struct.unpack_from("<IIIII", data, o)
                o += 20
            else:
                _, name, _, iat, lookup, _, _, _ = struct.unpack_from("<8I", data, o)
                o += 32
            if name == 0:
                break
            names = []
            p = off(lookup or iat)
            while True:
                v = struct.unpack_from("<Q" if width == 8 else "<I", data, p)[0]
                p += width
                if v == 0:
                    break
                if v >> (width * 8 - 1):
                    names.append("#%d" % (v & 0xFFFF))
                else:
                    names.append(cstr((v & 0x7FFFFFFF) + 2))
            out.append((cstr(name), which == 13, names))
    return out


def read(rel):
    return io.open(os.path.join(ROOT, rel), encoding="utf-8").read()


def shim_names():
    src = read("tools/mkshim.py")
    body = re.sub(r"#.*", "", re.search(r"^WANTED = \[(.*?)^\]", src, re.S | re.M).group(1))
    names = set()
    for m in re.finditer(r'\(\s*"([^"]+)"\s*,\s*"[^"]+"\s*\)|"([^"]+)"', body):
        names.add(m.group(1) or m.group(2))
    return names


def built_libraries():
    """{lower file name: path} for every DLL xtask puts on the disk."""
    xt = read("xtask/src/main.rs")
    out = {}
    for label, path in re.findall(r'\("([A-Za-z0-9_.]+\.(?:DLL|DRV|CPL|dll))", root\.join\("([^"]+)"\)\)', xt):
        out[label.lower()] = os.path.join(ROOT, path)
    return out


class Routing:
    """kernel/src/apiset.rs, read rather than restated."""

    def __init__(self):
        table = read("kernel/src/apiset_table.rs")
        self.sets = dict(re.findall(r'\("([^"]+)", "([^"]*)"\)', table))
        src = read("kernel/src/apiset.rs")
        here = re.search(r"const HERE_INSTEAD.*?\];", src, re.S).group(0)
        self.instead = re.findall(r'\("([^"]+)", Host::Library\("([^"]+)"\)\)', here)
        body = re.search(r"fn translate\(.*?\n}\n", src, re.S).group(0)
        self.translate = {}
        for left, right in re.findall(r"^\s*(\"[^\n]*?)=>\s*(Host::[A-Za-z]+(?:\(\"[^\"]+\"\))?)", body, re.M):
            target = "SHIM" if "Shim" in right else ("" if "Absent" in right else re.search(r'"([^"]+)"', right).group(1))
            for name in re.findall(r'"([^"]*)"', left):
                self.translate[name] = target

    def library(self, name):
        """The file a library name is answered by: 'SHIM', a file name,
        or '' for a set with no host."""
        lower = name.lower()
        if not lower.endswith((".dll", ".drv", ".cpl")):
            lower += ".dll"
        crt = lower.startswith(("ucrtbase", "api-ms-win-crt", "vcruntime", "msvcp", "msvcr"))
        if crt and not lower.startswith("msvcrt"):
            return "msvcrt.dll"
        if lower.startswith(("kernel32", "kernelbase", "ntdll")):
            return "SHIM"
        if lower.startswith(("api-", "ext-")):
            key = lower[:-4].rsplit("-", 1)[0]
            for start, lib in self.instead:
                if key.startswith(start):
                    return lib
            if key in self.sets:
                host = self.sets[key]
                return self.translate.get(host, host)
            if lower.startswith("api-ms-win-core-"):
                return "SHIM"
        return lower


def main():
    if len(sys.argv) < 3:
        sys.exit(__doc__)
    folder, files = sys.argv[1], sys.argv[2:]
    shim = shim_names()
    libs = built_libraries()
    routing = Routing()
    cache = {}

    def exported(lib):
        if lib not in cache:
            path = libs.get(lib)
            cache[lib] = exports(path) if path and os.path.exists(path) else None
        return cache[lib]

    grand = 0
    for f in files:
        print("=== %s" % f)
        total = 0
        for library, delay, names in imports(os.path.join(folder, f)):
            target = routing.library(library)
            if target not in ("SHIM", "") and target not in libs and os.path.exists(os.path.join(folder, library)):
                continue
            table = None if target in ("SHIM", "") else exported(target)
            by_name = {n for n in table.values() if n} if table else set()
            missing = []
            for n in names:
                if target == "SHIM":
                    ok = n in shim
                elif n.startswith("#"):
                    ok = table is not None and int(n[1:]) in table
                else:
                    ok = n in by_name or n in shim
                if not ok:
                    missing.append(n)
            if missing:
                where = {"SHIM": "the shim", "": "no host"}.get(target, target)
                absent = "" if target in ("SHIM",) or table is not None else " (no such library here)"
                print("  %s%s -> %s%s: %d imported, %d unresolved" % (
                    library, " [delay]" if delay else "", where, absent, len(names), len(missing)))
                print("      missing: " + ", ".join(missing))
                total += len(missing)
        print("  total unresolved: %d" % total)
        grand += total
    print("all: %d unresolved" % grand)


if __name__ == "__main__":
    main()
