#!/usr/bin/env python3
"""Write userland/kernel32/src/nlsdata.rs: code pages and letter case.

Both are facts about what Windows answers, so they are asked of Windows,
through the documented calls, rather than copied from anywhere: what each
byte of a code page is in UTF-16, what each UTF-16 unit is as a byte when
the page has no exact one ("best fit": A with a macron becomes A), and
what each unit is in upper and lower case.

Run on Windows. The output is checked in; it changes only if this does.
"""
import ctypes
import os
import struct

PAGES = [437, 850, 852, 866, 874, 1250, 1251, 1252, 1253, 1254, 1255, 1256,
         1257, 1258, 10000, 20127, 20866, 28591, 28592, 28595, 28597, 28599,
         28605]
k = ctypes.WinDLL("kernel32")


def units():
    return (c for c in range(1, 0x10000) if not 0xD800 <= c < 0xE000)


def to_wide(page, byte):
    out = ctypes.create_string_buffer(4)
    n = k.MultiByteToWideChar(page, 0, bytes([byte]), 1, out, 2)
    assert n == 1, (page, byte)
    return struct.unpack("<H", out.raw[:2])[0]


def to_byte(page, unit):
    out, lost = ctypes.create_string_buffer(4), ctypes.c_int(0)
    n = k.WideCharToMultiByte(page, 0, struct.pack("<H", unit), 1, out, 4,
                              None, ctypes.byref(lost))
    return out.raw[0] if n == 1 and not lost.value else None


def case_runs(flag):
    """(first, last, step, delta): every `step`-th unit moves by delta."""
    moves = []
    for c in units():
        a, b = struct.pack("<H", c), ctypes.create_string_buffer(2)
        assert k.LCMapStringW(0x409, flag, a, 1, b, 1) == 1
        to = struct.unpack("<H", b.raw)[0]
        if to != c:
            moves.append((c, (to - c) & 0xFFFF))
    runs = []
    for c, d in moves:
        if runs:
            first, last, step, delta = runs[-1]
            if d == delta and c - last <= 2 and (first == last or c - last == step):
                runs[-1] = (first, c, c - last, delta)
                continue
        runs.append((c, c, 1, d))
    return runs


def rows(values, form, per):
    for i in range(0, len(values), per):
        yield "    " + " ".join(form(v) + "," for v in values[i:i + per])


out = ["// Written by tools/mknls.py. Do not edit.", "",
       "/// (first, last, step, what is added) for each run of units."]
for name, flag in (("UPPER", 0x200), ("LOWER", 0x100)):
    runs = case_runs(flag)
    out.append(f"pub static {name}: [(u16, u16, u16, u16); {len(runs)}] = [")
    out += rows(runs, lambda r: "(0x%04X, 0x%04X, %d, 0x%04X)" % r, 3)
    out += ["];", ""]
listed = []
for page in PAGES:
    wide = [to_wide(page, b) for b in range(256)]
    assert wide[:128] == list(range(128)), page
    back = {}
    for b, u in enumerate(wide):
        back.setdefault(u, b)
    fits = [(u, b) for u in units() if (b := to_byte(page, u)) is not None and back.get(u) != b]
    out.append(f"static HIGH_{page}: [u16; 128] = [")
    out += rows(wide[128:], lambda u: "0x%04X" % u, 10)
    out += ["];", f"static FIT_{page}: [u16; {len(fits)}] = ["]
    out += rows([u for u, _ in fits], lambda u: "0x%04X" % u, 10)
    out += ["];", f"static FIT_{page}_AS: [u8; {len(fits)}] = ["]
    out += rows([b for _, b in fits], lambda b: "0x%02X" % b, 14)
    out += ["];", ""]
    listed.append(f"    (&Page {{ number: {page}, high: &HIGH_{page}, fit: &FIT_{page}, fit_as: &FIT_{page}_AS }}),")
out += ["use super::codepage::Page;", "", f"pub static PAGES: [&Page; {len(PAGES)}] = ["]
out += [l.replace("(&", "&", 1).replace("}),", "},") for l in listed] + ["];", ""]
here = os.path.dirname(os.path.abspath(__file__))
path = os.path.join(here, "..", "userland", "kernel32", "src", "nlsdata.rs")
with open(path, "w", encoding="ascii", newline="\n") as f:
    f.write("\n".join(out))
print(f"{os.path.normpath(path)}: {len(PAGES)} pages, {os.path.getsize(path)} bytes")
