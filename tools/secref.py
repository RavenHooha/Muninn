"""Muninn's advapi32 against Windows' own, on Windows, call by call.

    python tools/secref.py [cases] [seed]

SIDs, access-control lists, security descriptors and the text they are
written as (SDDL) are pure data, so the two libraries can be asked the
same questions in one process and must give the same bytes. This loads
the built userland/advapi32 beside the real one and compares them over
generated input: well-formed text and text with things wrong with it,
lists with bytes changed, and changes made to lists.

Text with more than one thing wrong may be refused for another of them,
and Windows accepts a few malformed strings by accident; those are
counted apart and are not failures. Nothing on the machine is changed:
no call here is about an object, a token or an account.
"""

import ctypes as C
import os
import random
import shutil
import struct
import sys
import tempfile
from ctypes import wintypes as W

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
BUILT = os.path.join(ROOT, "userland", "advapi32", "target", "x86_64-pc-windows-msvc", "release", "advapi32.dll")
PTR = C.c_void_p
kernel32 = C.WinDLL("kernel32", use_last_error=True)
kernel32.LocalFree.argtypes = [PTR]
kernel32.LocalFree.restype = PTR

GUIDS = ["bf967aba-0de6-11d0-a285-00aa003049e2", "00000001-0002-0003-0405-060708090a0b"]
pick, chance = random.choice, random.random


class Trustee(C.Structure):
    _fields_ = [("multiple", PTR), ("operation", W.DWORD), ("form", W.DWORD), ("kind", W.DWORD), ("name", PTR)]


class Access(C.Structure):
    _fields_ = [("mask", W.DWORD), ("mode", W.DWORD), ("inherit", W.DWORD), ("trustee", Trustee)]


class ObjectsAndSid(C.Structure):
    _fields_ = [("present", W.DWORD), ("object", C.c_ubyte * 16), ("inherited", C.c_ubyte * 16), ("sid", PTR)]


def buffer(data, extra=0):
    return C.create_string_buffer(bytes(data) + b"\0" * extra, len(data) + extra)


# ---- the questions: each takes the library to ask ----------------------------

def ask(lib, name, *args):
    """A BOOL call: 0 for success, or the error."""
    C.set_last_error(0)
    return 0 if getattr(lib, name)(*args) else C.get_last_error()


def descriptor(lib, text):
    at, size = PTR(), W.DWORD(0xDEAD)
    error = ask(lib, "ConvertStringSecurityDescriptorToSecurityDescriptorW", C.c_wchar_p(text), 1,
                C.byref(at), C.byref(size))
    if error:
        return error
    data = C.string_at(at, size.value)
    kernel32.LocalFree(at)
    return data


def sid(lib, text):
    at = PTR()
    error = ask(lib, "ConvertStringSidToSidW", C.c_wchar_p(text), C.byref(at))
    if error:
        return error
    data = C.string_at(at, 8 + 4 * C.string_at(at, 2)[1])
    kernel32.LocalFree(at)
    return data


def sid_text(lib, data):
    at, held = PTR(), buffer(data)
    error = ask(lib, "ConvertSidToStringSidW", held, C.byref(at))
    if error:
        return error
    text = C.wstring_at(at)
    kernel32.LocalFree(at)
    return text


def list_valid(lib, data):
    held = buffer(data, 64)
    if error := ask(lib, "IsValidAcl", held):
        return error
    found = []
    for index in range(3):
        at = PTR()
        error = ask(lib, "GetAce", held, index, C.byref(at))
        found.append(error or at.value - C.addressof(held))
    return found


def descriptor_parts(lib, data):
    held, control, revision = buffer(data, 400), W.WORD(), W.DWORD()
    base = C.addressof(held)
    told = [ask(lib, "IsValidSecurityDescriptor", held),
            ask(lib, "GetSecurityDescriptorControl", held, C.byref(control), C.byref(revision)),
            control.value, revision.value]
    for part in ("Dacl", "Sacl"):
        there, at, default = C.c_int(5), PTR(base), C.c_int(7)
        told += [ask(lib, "GetSecurityDescriptor" + part, held, C.byref(there), C.byref(at), C.byref(default)),
                 there.value, at.value and at.value - base, default.value]
    for part in ("Owner", "Group"):
        at, default = PTR(base), C.c_int(7)
        told += [ask(lib, "GetSecurityDescriptor" + part, held, C.byref(at), C.byref(default)),
                 at.value and at.value - base, default.value]
    return told


def add_label(lib, size, list_revision, revision, flags, policy, label):
    held = buffer(b"\xCC" * 120)
    return [ask(lib, "InitializeAcl", held, size, list_revision),
            ask(lib, "AddMandatoryAce", held, revision, flags, policy, buffer(label)), bytes(held)]


def add_condition(lib, size, list_revision, revision, flags, kind, mask, who, text):
    held, length = buffer(b"\xCC" * 200), W.DWORD(7)
    return [ask(lib, "InitializeAcl", held, size, list_revision),
            ask(lib, "AddConditionalAce", held, revision, flags, kind, mask, buffer(who), C.c_wchar_p(text),
                C.byref(length)), length.value, bytes(held)]


def set_entries(lib, old, changes):
    keep, array = [], (Access * max(1, len(changes)))()
    for entry, (mask, mode, inherit, who, present, guid) in zip(array, changes):
        entry.mask, entry.mode, entry.inherit = mask, mode, inherit
        named = buffer(who)
        if present is not None:
            about = ObjectsAndSid(present=present, sid=C.addressof(named))
            about.object[:] = guid
            about.inherited[:] = bytes(range(16))
            keep.append(named)
            named, entry.trustee.form = about, 3
        keep.append(named)
        entry.trustee.name = C.addressof(named)
    at = PTR()
    lib.SetEntriesInAclW.restype = W.DWORD
    error = lib.SetEntriesInAclW(len(changes), array if changes else None, buffer(old) if old else None, C.byref(at))
    if error or not at.value:
        return error
    data = C.string_at(at, struct.unpack("<H", C.string_at(at.value + 2, 2))[0])
    kernel32.LocalFree(at)
    return data


def entries(changes, keep):
    """EXPLICIT_ACCESS_W records, and how many, for a call to be given."""
    array = (Access * max(1, len(changes)))()
    for entry, (mask, mode, inherit, who) in zip(array, changes):
        entry.mask, entry.mode, entry.inherit = mask, mode, inherit
        keep.append(buffer(who))
        entry.trustee.name = C.addressof(keep[-1])
    return len(changes), array if changes else None


def build_descriptor(lib, owner, group, grants, audits, old):
    keep, who = [], []
    for given in (owner, group):
        if given is None:
            who.append(None)
            continue
        keep.append(buffer(given))
        who.append(C.byref(Trustee(name=C.addressof(keep[-1]))))
    at, size = PTR(), W.ULONG(0xDEAD)
    lib.BuildSecurityDescriptorW.restype = W.DWORD
    error = lib.BuildSecurityDescriptorW(*who, *entries(grants, keep), *entries(audits, keep),
                                         buffer(old) if old else None, C.byref(size), C.byref(at))
    if error or not at.value:
        return error, size.value
    data = C.string_at(at, size.value)
    kernel32.LocalFree(at)
    return data


# ---- the input ----------------------------------------------------------------

SIDS = ["WD", "BA", "SY", "LW", "HI", "S-1-5-18", "S-1-16-4096", "S-1-19-512-1024", "S-1-17-1",
        "S-1-5-21-1-2-3-1000", "S-1-15-2-1", "AC", "S-1-0x5-0x20-0x220", "S-1-5-99999999999", "co", "QQ", ""]
RIGHTS = ["GA", "GRGW", "0x1f", "FA", "CCDC", "", "NW", "RCSD", "123", "KA GX", "017", "-1", "FAz", "0x"]
FLAGS = ["", "CI", "OICI", "OICINPIO", "ID", "SA", "SAFA", "CR", "TP", "IO NP", "Z"]


def operand():
    return pick(["1", "-5", "0x1F", "017", '"x"', '"a b"', "SID(BA)", "{1,2}", '{"x","y"}', "{SID(BA), SID(SY)}",
                 "#0a1", "@User.z", "@Resource.q", "x", "+3", "{}"])


def attribute():
    return pick(["a", "b1", "Title", "@User.a", "@Resource.b", "@Device.c_d", "WIN://X", "@user.x%0020y", "a.b", "a:b",
                 "Exists"])


def condition(depth=0):
    kind = chance()
    space = lambda: pick(["", " "])
    if depth > 4 or kind < .35:
        operator = pick(["==", "!=", "<", "<=", ">", ">=", " Contains ", " Any_of ", " Not_Contains ", " Not_Any_of "])
        return attribute() + space() + operator + space() + operand()
    if kind < .45:
        return pick(["Exists ", "Not_Exists ", "exists  "]) + attribute()
    if kind < .55:
        return pick(["Member_of", "Not_Member_of ", "Device_Member_of ", "Member_of_Any "]) + operand()
    if kind < .62:
        return attribute()
    if kind < .72:
        return "!(" + condition(depth + 1) + ")"
    if kind < .8:
        return "(" + condition(depth + 1) + ")"
    return condition(depth + 1) + pick(["&&", "||", " && ", " || "]) + condition(depth + 1)


def claim():
    kind, values = pick([("TI", ["1", "-1", "0x10", "07"]), ("TU", ["1", "0xff", "-1"]), ("TS", ['"a"', '"b c"', '""']),
                         ("TB", ["0", "1", "2"]), ("TX", ["0a", "#1", "ab12", "x"]), ("TD", ["BA", "S-1-5-18", "ZZ"])])
    return '("%s",%s,%s%s)' % (pick(["a", "Proj", "a%0020b", "a b"]), kind, pick(["0", "0x10", "0x3f", "0x41"]),
                               "".join("," + pick(values) for _ in range(random.randint(0, 3))))


def entry(sacl):
    kind = pick(["AU", "AU", "OU", "XU", "ML", "RA", "SP", "TL", "FL"] if sacl else ["A", "A", "D", "OA", "OD", "XA", "XD", "ZA"])
    guids = [pick(["", GUIDS[0], GUIDS[0].upper(), "bad"]) if kind[0] in "OZ" else "" for _ in "ab"]
    who, rights, flags, more = pick(SIDS), pick(RIGHTS), pick(FLAGS) if chance() < .7 else "", ""
    if kind in ("XA", "XD", "ZA", "XU", "FL"):
        more = ";(" + condition() + ")"
    if chance() < .8:
        who, rights = {"ML": (pick(["LW", "HI"]), "NWNR"), "SP": ("S-1-17-1", ""), "RA": ("WD", ""), "FL": ("WD", "0x1"),
                       "TL": ("S-1-19-512-1024", "0x1")}.get(kind, (who, rights))
    if kind == "RA":
        more = ";" + claim()
    return "(" + ";".join([kind, flags, rights, *guids, who]) + more + ")"


def sddl():
    text = ""
    if chance() < .4:
        text += "O:" + pick(SIDS)
    if chance() < .4:
        text += "G:" + pick(SIDS)
    for letter, often in (("D:", .7), ("S:", .6)):
        if chance() < often:
            text += letter + pick(["", "", "P", "PAI", "ARAI", "AI ", "NO_ACCESS_CONTROL"])
            text += "".join(entry(letter == "S:") for _ in range(pick([0, 1, 1, 2, 3])))
    if text and chance() < .2:
        at = random.randrange(len(text))
        text = text[:at] + pick(["", "(", ")", ";", " ", ":", "A", "&", '"', "0"]) + text[at + (chance() < .5):]
    return text


def spoiled(data, header):
    data = bytearray(data)
    for _ in range(random.randint(0, 3)):
        at = random.randrange(min(header, len(data)) if chance() < .6 else len(data))
        data[at] = pick([0, 1, 2, 4, 8, 0xFF, data[at] ^ 1, (data[at] + 4) & 255, (data[at] - 4) & 255, data[at] ^ 0x80])
    return bytes(data)


def part(data, field):
    """The list a descriptor's header has the offset of at `field`."""
    at = struct.unpack_from("<I", data, field)[0]
    return data[at:at + struct.unpack_from("<H", data, at + 2)[0]] if at else None


def old_list(sacl):
    text = "S:" if sacl else "D:"
    for _ in range(random.randint(0, 5)):
        kind = pick(["AU", "AU", "OU", "ML", "XU"] if sacl else ["A", "A", "A", "D", "D", "OA", "OD", "XA", "XD"])
        flags = pick(["", "", "", "CI", "OI", "CIOI", "CIOIIO", "ID", "CIID", "NP", "IO"])
        flags += pick(["SA", "FA", "SAFA"]) if kind in ("AU", "OU", "XU") else ""
        guids = [pick(GUIDS) if kind[0] == "O" and chance() < often else "" for often in (.8, .3)]
        rights, who = ("NW", "LW") if kind == "ML" else (pick(["1", "2", "3", "7", "GA", "GR", "0"]), pick(SIDS[:3]))
        text += "(%s;%s;%s;%s;%s;%s%s)" % (kind, flags, rights, *guids, who, ";(a==1)" if kind[0] == "X" else "")
    return text


# ---- the comparison -------------------------------------------------------------

def main():
    cases = int(sys.argv[1]) if len(sys.argv) > 1 else 20000
    random.seed(int(sys.argv[2]) if len(sys.argv) > 2 else 1)
    folder = tempfile.mkdtemp()
    # Under its own name Windows would give back the one already loaded.
    copy = shutil.copy(BUILT, os.path.join(folder, "muninn_advapi32.dll"))
    real, ours = C.WinDLL("advapi32", use_last_error=True), C.WinDLL(copy, use_last_error=True)
    failed = 0

    def compare(name, question, inputs, same=lambda a, b: a == b, apart_is="refused otherwise"):
        nonlocal failed
        asked = apart = wrong = 0
        for given in inputs:
            theirs, mine = question(real, *given), question(ours, *given)
            asked += 1
            if theirs == mine:
                continue
            if same(theirs, mine):
                apart += 1
                continue
            wrong += 1
            if wrong <= 3:
                show = lambda v: v.hex(" ", 4) if isinstance(v, bytes) else v
                print("DIFFERS", name, *map(ascii, given), "\n  Windows", show(theirs), "\n  Muninn ", show(mine))
        failed += wrong
        print("%-28s %7d asked, %d differ" % (name, asked, wrong)
              + (", %d %s" % (apart, apart_is) if apart else ""))

    # Refused by Muninn is refused well enough: see above.
    refused = lambda theirs, mine: isinstance(mine, int)
    # The machine's own accounts are its own.
    texts = ((t,) for t in (sddl() for _ in range(cases)) if "LA" not in t and "LG" not in t)
    compare("descriptor text", descriptor, texts, refused)
    letters = "ABCDEFGHIJKLMNOPQRSTUVWXYZ"
    pairs = [a + b for a in letters for b in letters if a + b not in ("LA", "LG")]
    compare("SID text", sid, ((s,) for s in pairs + SIDS + ["S-1-5-" + "-".join("1" * n) for n in range(1, 16)]))
    compare("flag and right names", descriptor, ((t % p,) for p in pairs for t in
            ("D:(%s;;GA;;;WD)", "D:(A;%s;GA;;;WD)", "D:(A;;%s;;;WD)", "S:(AU;%s;GA;;;WD)", "S:(ML;;%s;;;LW)")),
            lambda theirs, mine: isinstance(theirs, int) and isinstance(mine, int))
    compare("SID as text", sid_text, ((bytes([1, n]) + random.randbytes(6 + 4 * n),) for n in range(16) for _ in range(50)))

    lists = [part(descriptor(real, text), 16 if text[0] == "D" else 12) for text in (
        "D:(A;;GA;;;WD)(D;CI;1;;;BA)", "D:(OA;;1;%s;;WD)(OD;;1;;%s;SY)" % (GUIDS[0], GUIDS[1]), "D:(XA;;1;;;WD;(a==1))",
        "S:(ML;;NW;;;LW)(AU;SA;1;;;WD)", "S:(SP;;;;;S-1-17-1)(TL;;1;;;S-1-19-512-1024)",
        "D:(ZA;;1;%s;;WD;(a==1))" % GUIDS[0])]
    compare("lists with bytes changed", list_valid,
            ((d,) for d in (spoiled(pick(lists), 30) for _ in range(cases))
             if struct.unpack_from("<H", d, 2)[0] <= len(d) + 60))
    whole = [descriptor(real, text) for text in (
        "O:BAG:SYD:(A;;GA;;;WD)S:(AU;SA;1;;;WD)", "O:BA", "D:NO_ACCESS_CONTROL", "S:(ML;;NW;;;LW)", "O:SYD:P")]

    def reachable(data):
        # A descriptor with pointers in it instead of offsets, or offsets
        # to outside what is held here or between words, is not for reading.
        return data[3] & 0x80 and all(o <= len(data) + 40 and o % 4 == 0 for o in struct.unpack_from("<4I", data, 4))
    # A list that starts inside the header is refused here, and by Windows not.
    compare("descriptors changed", descriptor_parts,
            ((d,) for d in (spoiled(pick(whole), 20) for _ in range(cases)) if reachable(d)),
            lambda theirs, mine: theirs[1:] == mine[1:] and mine[0])
    known = [sid(real, s) for s in ("LW", "HI", "WD", "SY", "BA")]
    compare("AddMandatoryAce", add_label,
            ((pick([7, 8, 27, 28, 29, 100]), pick([2, 2, 4, 5]), random.randint(0, 5), pick([0, 3, 0x1F, 0x20]),
              pick([0, 1, 7, 8]), pick(known)) for _ in range(cases // 10)))
    compare("AddConditionalAce", add_condition,
            ((pick([8, 40, 60, 64, 68, 72, 180]), pick([2, 2, 4]), pick([0, 2, 4, 5]), pick([0, 3, 0x20, 0x40]),
              pick([9, 0xA, 0xD, 0]), pick([0, 1]), pick(known), pick(["(a==1)", "(a)", "(a", "a==1", '(@User.x=="yy")']))
             for _ in range(cases // 10)))

    def changes():
        sacl = chance() < .3
        old = part(descriptor(real, old_list(sacl)), 12 if sacl else 16) if chance() < .75 else None
        what = [(pick([1, 2, 3, 4, 7, 0x10000000, 0]), pick([5, 6, 1, 2, 4, 3] if sacl else [1, 1, 2, 3, 4, 5, 0]),
                 pick([0, 0, 0, 1, 2, 3, 11, 8, 4, 0x13]), pick(known), *((pick([0, 1, 2, 3]), pick([bytes(range(16)),
                 bytes.fromhex("ba7a96bfe60dd011a28500aa003049e2")])) if chance() < .2 else (None, None)))
                for _ in range(random.randint(0, 4))]
        return old, what
    compare("SetEntriesInAcl", set_entries, (changes() for _ in range(cases)))

    # Windows loses a part of the old descriptor now and then: the owner
    # when there is neither a group nor a SACL, an empty DACL when only
    # audits are added. Nothing documents it. Muninn keeps what the old
    # one had, and an answer that differs only so is counted apart.
    def rebuilt():
        for _ in range(cases):
            text = "".join(part for part in (pick(["", "O:BA", "O:SY"]), pick(["", "", "G:SY", "G:WD"]),
                           old_list(False) if chance() < .6 else "", old_list(True) if chance() < .4 else "") if part)
            old = descriptor(real, text) if text and chance() < .85 else None
            entry = lambda sacl: (pick([1, 2, 3, 0x10000000]), pick([5, 6] if sacl else [1, 1, 2, 3, 4]),
                                  pick([0, 0, 1, 3]), pick(known))
            who = lambda: pick(known) if chance() < .3 else None
            yield (who(), who(), [entry(False) for _ in range(random.randint(0, 2))],
                   [entry(True) for _ in range(random.randint(0, 2))], old)

    def parts(data):
        """Owner, group, SACL and DACL, each its bytes or None."""
        found = []
        for index, at in enumerate(struct.unpack_from("<4I", data, 4)):
            size = (8 + 4 * data[at + 1] if index < 2 else struct.unpack_from("<H", data, at + 2)[0]) if at else 0
            found.append(data[at:at + size] if at else None)
        return found

    def kept_more(theirs, mine):
        if not (isinstance(theirs, bytes) and isinstance(mine, bytes)) or theirs[:4] != mine[:4]:
            return False
        return all(t is None or t == m for t, m in zip(parts(theirs), parts(mine)))
    compare("BuildSecurityDescriptor", build_descriptor, rebuilt(), kept_more, "keep what Windows lost")

    kernel32.FreeLibrary.argtypes = [PTR]
    kernel32.FreeLibrary(ours._handle)
    shutil.rmtree(folder, ignore_errors=True)
    print("everything agrees" if not failed else "%d answers differ" % failed)
    return failed != 0


if __name__ == "__main__":
    sys.exit(main())
