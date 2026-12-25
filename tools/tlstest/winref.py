"""Runs HTTPSTEST's chain cases through the host's real Windows crypt32.

    python tools/tlstest/winref.py          (on Windows, after mkpki.py)

The reference for what Muninn's crypt32 should answer: the same chains,
the same calls Unity makes, against Windows itself. Windows is given a
chain engine whose only trusted roots are the test roots
(hExclusiveRoot), with the same store properties the test hive gives
them, and the test hive's CA-store intermediate as an extra store, so
nothing on the machine is consulted or changed. URL retrieval is
limited to the cache, so nothing is fetched.

What this cannot reproduce: the Disallowed store and Windows' list of
refused certificates are the machine's own, and adding test
certificates to them would change the machine - so the two "refused"
cases are expected to differ here, and say so.

It prints, per case, Windows' first policy error, its chain's errors per
element, and Unity's verdict computed from them, beside what cases.rs
expects.
"""
import ctypes
import ctypes.wintypes as w
import os
import re
import struct
import sys
import time

ROOT = os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
DIR = os.path.join(ROOT, "target", "tlstest")
crypt32 = ctypes.WinDLL("crypt32", use_last_error=True)
c_void_p = ctypes.c_void_p


class BLOB(ctypes.Structure):
    _fields_ = [("cbData", w.DWORD), ("pbData", c_void_p)]


class ENHKEY_USAGE(ctypes.Structure):
    _fields_ = [("cUsageIdentifier", w.DWORD), ("rgpszUsageIdentifier", ctypes.POINTER(ctypes.c_char_p))]


class USAGE(ctypes.Structure):
    _fields_ = [("dwType", w.DWORD), ("Usage", ENHKEY_USAGE)]


class CHAIN_PARA(ctypes.Structure):
    _fields_ = [("cbSize", w.DWORD), ("RequestedUsage", USAGE)]


class ENGINE_CONFIG(ctypes.Structure):
    _fields_ = [("cbSize", w.DWORD), ("hRestrictedRoot", c_void_p), ("hRestrictedTrust", c_void_p),
                ("hRestrictedOther", c_void_p), ("cAdditionalStore", w.DWORD), ("rghAdditionalStore", ctypes.POINTER(c_void_p)),
                ("dwFlags", w.DWORD), ("dwUrlRetrievalTimeout", w.DWORD), ("MaximumCachedCertificates", w.DWORD),
                ("CycleDetectionModulus", w.DWORD), ("hExclusiveRoot", c_void_p), ("hExclusiveTrustedPeople", c_void_p),
                ("dwExclusiveFlags", w.DWORD)]


class SSL_EXTRA(ctypes.Structure):
    _fields_ = [("cbSize", w.DWORD), ("dwAuthType", w.DWORD), ("fdwChecks", w.DWORD), ("pwszServerName", w.LPCWSTR)]


class POLICY_PARA(ctypes.Structure):
    _fields_ = [("cbSize", w.DWORD), ("dwFlags", w.DWORD), ("pvExtraPolicyPara", c_void_p)]


class POLICY_STATUS(ctypes.Structure):
    _fields_ = [("cbSize", w.DWORD), ("dwError", w.DWORD), ("lChainIndex", w.LONG), ("lElementIndex", w.LONG), ("pvExtra", c_void_p)]


crypt32.CertOpenStore.restype = c_void_p
crypt32.CertOpenStore.argtypes = [c_void_p, w.DWORD, c_void_p, w.DWORD, c_void_p]
crypt32.CertAddEncodedCertificateToStore.argtypes = [c_void_p, w.DWORD, ctypes.c_char_p, w.DWORD, w.DWORD, ctypes.POINTER(c_void_p)]
crypt32.CertSetCertificateContextProperty.argtypes = [c_void_p, w.DWORD, w.DWORD, c_void_p]
crypt32.CertCreateCertificateChainEngine.argtypes = [ctypes.POINTER(ENGINE_CONFIG), ctypes.POINTER(c_void_p)]
crypt32.CertGetCertificateChain.argtypes = [c_void_p, c_void_p, c_void_p, c_void_p, ctypes.POINTER(CHAIN_PARA), w.DWORD, c_void_p, ctypes.POINTER(c_void_p)]
crypt32.CertVerifyCertificateChainPolicy.argtypes = [c_void_p, c_void_p, ctypes.POINTER(POLICY_PARA), ctypes.POINTER(POLICY_STATUS)]
crypt32.CertFreeCertificateChain.argtypes = [c_void_p]
crypt32.CertFreeCertificateContext.argtypes = [c_void_p]
crypt32.CertCloseStore.argtypes = [c_void_p, w.DWORD]


def der(label):
    return open(os.path.join(DIR, label + ".der"), "rb").read()


def memory_store():
    return crypt32.CertOpenStore(c_void_p(2), 0, None, 0, None)


def add(store, label):
    ctx = c_void_p()
    data = der(label)
    if not crypt32.CertAddEncodedCertificateToStore(store, 1, data, len(data), 4, ctypes.byref(ctx)):
        raise OSError(ctypes.get_last_error())
    return ctx


def set_property(ctx, pid, data):
    buf = ctypes.create_string_buffer(data)
    b = BLOB(len(data), ctypes.cast(buf, c_void_p))
    if not crypt32.CertSetCertificateContextProperty(ctx, pid, 0, ctypes.byref(b)):
        raise OSError(ctypes.get_last_error())


sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import mkpki  # noqa: E402  (for the DER helpers and the property encodings)


def cases():
    text = open(os.path.join(ROOT, "userland", "httpstest", "src", "cases.rs"), encoding="utf-8").read()
    consts = {m.group(1): int(m.group(2).replace("_", ""), 16)
              for m in re.finditer(r"pub const (\w+): u32 = 0x([0-9A-Fa-f_]+);", text)}
    consts["OK"] = 0
    out = []
    for m in re.finditer(r'Case \{ what: "(.*?)", chain: &\[(.*?)\], host: "(.*?)", error: (\w+), unity: ([\w | ]+) \}', text):
        chain = re.findall(r'"(\w+)"', m.group(2))
        unity = 0
        for part in m.group(5).split("|"):
            part = part.strip()
            unity |= int(part) if part.isdigit() else consts[part]
        out.append((m.group(1), chain, m.group(3), consts[m.group(4)], unity))
    return out


def main():
    roots = memory_store()
    add(roots, "root")
    client_root = add(roots, "client_root")
    set_property(client_root, 9, mkpki.seq(mkpki.oid(mkpki.CLIENT_AUTH)))
    dated = add(roots, "dated_root")
    made = int(open(os.path.join(DIR, "MADE")).read())
    set_property(dated, 9, mkpki.seq(mkpki.oid(mkpki.SERVER_AUTH), mkpki.oid(mkpki.CLIENT_AUTH)))
    set_property(dated, 126, mkpki.filetime(made - 20 * mkpki.DAY))
    set_property(dated, 127, mkpki.seq(mkpki.oid(mkpki.SERVER_AUTH)))
    extra = memory_store()
    add(extra, "stored_intermediate")
    stores = (c_void_p * 1)(extra)
    config = ENGINE_CONFIG()
    config.cbSize = ctypes.sizeof(ENGINE_CONFIG)
    config.cAdditionalStore = 1
    config.rghAdditionalStore = stores
    config.dwUrlRetrievalTimeout = 1
    config.hExclusiveRoot = roots
    engine = c_void_p()
    if not crypt32.CertCreateCertificateChainEngine(ctypes.byref(config), ctypes.byref(engine)):
        raise OSError(ctypes.get_last_error())

    usages = (ctypes.c_char_p * 3)(b"1.3.6.1.5.5.7.3.1", b"1.3.6.1.4.1.311.10.3.3", b"2.16.840.1.113730.4.1")
    para = CHAIN_PARA(ctypes.sizeof(CHAIN_PARA), USAGE(1, ENHKEY_USAGE(3, usages)))
    CACHE_ONLY_URL = 0x4
    DISABLE_AUTO_UPDATE = 0x100
    sys.path.insert(0, os.path.join(ROOT, "userland", "httpstest", "src"))
    for what, chain, host, want_error, want_unity in cases():
        store = memory_store()
        leaf = None
        for i, label in enumerate(chain):
            ctx = add(store, label)
            if i == 0:
                leaf = ctx
            else:
                crypt32.CertFreeCertificateContext(ctx)
        context = c_void_p()
        if not crypt32.CertGetCertificateChain(engine, leaf, None, store, ctypes.byref(para),
                                               CACHE_ONLY_URL | DISABLE_AUTO_UPDATE, None, ctypes.byref(context)):
            print("%-44s CertGetCertificateChain failed %d" % (what, ctypes.get_last_error()))
            continue
        # CERT_CHAIN_CONTEXT -> rgpChain[0] -> elements' TrustStatus.
        base = context.value
        chain_error = struct.unpack("<I", ctypes.string_at(base + 4, 4))[0]
        simple = struct.unpack("<Q", ctypes.string_at(base + 16, 8))[0]
        simple = struct.unpack("<Q", ctypes.string_at(simple, 8))[0]
        count = struct.unpack("<I", ctypes.string_at(simple + 12, 4))[0]
        elements = struct.unpack("<Q", ctypes.string_at(simple + 16, 8))[0]
        errors = []
        for i in range(count):
            e = struct.unpack("<Q", ctypes.string_at(elements + 8 * i, 8))[0]
            errors.append(struct.unpack("<I", ctypes.string_at(e + 16, 4))[0])

        def policy(flags):
            extra_para = SSL_EXTRA(ctypes.sizeof(SSL_EXTRA), 2, 0, host)
            p = POLICY_PARA(16, flags, ctypes.cast(ctypes.pointer(extra_para), c_void_p))
            s = POLICY_STATUS(ctypes.sizeof(POLICY_STATUS))
            crypt32.CertVerifyCertificateChainPolicy(c_void_p(4), context, ctypes.byref(p), ctypes.byref(s))
            return s.dwError

        first = policy(0)
        second = third = None
        if unity_policy(first) == 8:
            second, third = policy(0x10), policy(0x17)
        unity = unity_all(first, second, third, errors)
        same = first == want_error and unity == want_unity
        note = "" if same else "   (cases.rs: %#x, unity %#x)" % (want_error, want_unity)
        print("%s %-44s %d certs, errors %#x %s, policy %#x, unity %#x%s"
              % ("same " if same else "DIFF ", what, count, chain_error, [hex(e) for e in errors], first, unity, note))
        crypt32.CertFreeCertificateChain(context)
        crypt32.CertFreeCertificateContext(leaf)
        crypt32.CertCloseStore(store, 0)


def unity_policy(e):
    if e == 0:
        return 0
    if e in (0x80092010, 0x80092012, 0x80092013):
        return 2
    if e in (0x80096004, 0x80096019, 0x800B0102, 0x800B0103, 0x800B0105, 0x800B0106, 0x800B0109, 0x800B010A,
             0x800B010D, 0x800B0110, 0x800B0113):
        return 8
    if e == 0x800B0101:
        return 1
    if e in (0x800B010F, 0x800B0114):
        return 4
    return 0x8000000


ELEMENT = [(0x1, 1), (0x4, 2), (0x8, 8), (0x10, 8), (0x20, 8), (0x40, 2), (0x80, 8), (0x100, 8), (0x200, 8),
           (0x400, 8), (0x800, 0x8000000), (0x1000, 0x8000000), (0x2000, 0x8000000), (0x4000, 0x8000000),
           (0x1000000, 2), (0x2000000, 8), (0x4000000, 8), (0x8000000, 8), (0x100000, 8), (0x10000, 8),
           (0x20000, 1), (0x40000, 8), (0x80000, 8)]


def unity_all(first, second, third, errors):
    p = unity_policy(first)
    if p == 8:
        if second is not None:
            p = unity_policy(second) | 8
        if third is not None:
            p |= unity_policy(third)
    for e in errors:
        if e:
            f = 0
            for bit, u in ELEMENT:
                if e & bit:
                    f |= u
            p |= f or 0x8000000
    return p


if __name__ == "__main__":
    main()
