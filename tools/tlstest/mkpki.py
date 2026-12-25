"""Makes the certificates, keys and registry hive the TLS checks use.

    python tools/tlstest/mkpki.py            (from the repository root)

Everything goes in target/tlstest/ and none of it is committed:

  *.der           certificates, which HTTPSTEST carries (include_bytes!)
  *.pem           chains and keys for tools/tlstest/serve.py
  SOFTWARE        a registry hive in Windows' format holding a root store,
                  which tools/mkfat32.py puts at \\System32\\config\\SOFTWARE
                  on the emulator's own disk - where crypt32 looks when the
                  Windows directory is C:\\, as it is in the emulator

Why a hive and not a list: crypt32 trusts what the machine's Windows
trusts by reading Windows' own SOFTWARE hive. The emulator has no
Windows, so it gets a hive built here, and crypt32 reads it with the code
that reads the laptop's. It holds:

  ROOT        the test root, and the public roots in kernel/src/roots.rs
              (so a test program can check a real site's chain)
  AuthRoot    two more test roots, each restricted by a property Windows
              uses: one trusted only for client authentication (property
              9), one whose certificates issued after a date are not
              trusted for servers (properties 126 and 127)
  CA          an intermediate no server sends, to complete a chain from
  Disallowed  an intermediate that must be refused
  AuthRoot\\AutoUpdate\\DisallowedCertEncodedCtl
              a certificate trust list naming one more certificate to
              refuse, padded past 16 KB so its value is stored the way
              Windows stores big values (a "db" cell)

The keys are made fresh the first time and kept in target/tlstest/keys/.
The test root's private key exists only there: it is never committed and
never trusted anywhere but the emulator's disk, whose hive this writes.
The stick the laptop boots from never carries the hive (tools/programs.py
does not list it), and on the laptop crypt32 reads the laptop's own
Windows hive instead.

Pure Python - RSA and ECDSA signing and DER by hand - so the build needs
nothing installed. Certificates are made again every build, so their
dates are always relative to now.
"""
import hashlib
import json
import os
import random
import re
import secrets
import struct
import sys
import time

ROOT = os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
OUT = os.path.join(ROOT, "target", "tlstest")
KEYS = os.path.join(OUT, "keys")
DAY = 86400
NOW = int(time.time())

# ---- DER ------------------------------------------------------------------


def length(n):
    if n < 0x80:
        return bytes([n])
    b = n.to_bytes((n.bit_length() + 7) // 8, "big")
    return bytes([0x80 | len(b)]) + b


def tlv(tag, body):
    return bytes([tag]) + length(len(body)) + body


def seq(*parts):
    return tlv(0x30, b"".join(parts))


def set_(*parts):
    return tlv(0x31, b"".join(parts))


def integer(n):
    b = n.to_bytes(max(1, (n.bit_length() + 8) // 8), "big")
    return tlv(0x02, b)


def oid(text):
    arcs = [int(a) for a in text.split(".")]
    out = bytearray()
    for v in [arcs[0] * 40 + arcs[1]] + arcs[2:]:
        chunk = [v & 0x7F]
        v >>= 7
        while v:
            chunk.append(0x80 | (v & 0x7F))
            v >>= 7
        out += bytes(reversed(chunk))
    return tlv(0x06, bytes(out))


NULL = b"\x05\x00"


def octets(b):
    return tlv(0x04, b)


def bits(b, unused=0):
    return tlv(0x03, bytes([unused]) + b)


def boolean(v):
    return tlv(0x01, b"\xff" if v else b"\x00")


def utf8(s):
    return tlv(0x0C, s.encode())


def when(t):
    s = time.strftime("%Y%m%d%H%M%SZ", time.gmtime(t))
    if 1950 <= int(s[:4]) < 2050:
        return tlv(0x17, s[2:].encode())
    return tlv(0x18, s.encode())


def name(cn):
    return seq(set_(seq(oid("2.5.4.10"), utf8("Muninn Test"))),
               set_(seq(oid("2.5.4.3"), utf8(cn))))


def context(n, body, constructed=True):
    return tlv((0xA0 if constructed else 0x80) | n, body)


# ---- keys -----------------------------------------------------------------


def probable_prime(n, rounds=40):
    if n < 2:
        return False
    for p in (2, 3, 5, 7, 11, 13, 17, 19, 23, 29, 31, 37):
        if n % p == 0:
            return n == p
    d, r = n - 1, 0
    while d % 2 == 0:
        d //= 2
        r += 1
    for _ in range(rounds):
        a = random.randrange(2, n - 1)
        x = pow(a, d, n)
        if x in (1, n - 1):
            continue
        for _ in range(r - 1):
            x = pow(x, 2, n)
            if x == n - 1:
                break
        else:
            return False
    return True


def prime(bits_):
    while True:
        c = secrets.randbits(bits_) | (3 << (bits_ - 2)) | 1
        if c % 65537 != 1 and probable_prime(c):
            return c


def rsa_key(size):
    e = 65537
    while True:
        p, q = prime(size // 2), prime(size // 2)
        if p == q:
            continue
        n = p * q
        if n.bit_length() != size:
            continue
        d = pow(e, -1, (p - 1) * (q - 1))
        return {"kind": "rsa", "n": n, "e": e, "d": d, "p": p, "q": q}


class Curve:
    def __init__(self, name_, p, a, b, gx, gy, n, oid_, width):
        self.name, self.p, self.a, self.b, self.g, self.n = name_, p, a, b, (gx, gy), n
        self.oid, self.width = oid_, width

    def add(self, P, Q):
        if P is None:
            return Q
        if Q is None:
            return P
        p = self.p
        if P[0] == Q[0]:
            if (P[1] + Q[1]) % p == 0:
                return None
            m = (3 * P[0] * P[0] + self.a) * pow(2 * P[1], -1, p) % p
        else:
            m = (Q[1] - P[1]) * pow(Q[0] - P[0], -1, p) % p
        x = (m * m - P[0] - Q[0]) % p
        return (x, (m * (P[0] - x) - P[1]) % p)

    def mul(self, k, P):
        R = None
        while k:
            if k & 1:
                R = self.add(R, P)
            P = self.add(P, P)
            k >>= 1
        return R


P256 = Curve("P-256",
             0xffffffff00000001000000000000000000000000ffffffffffffffffffffffff,
             -3,
             0x5ac635d8aa3a93e7b3ebbd55769886bc651d06b0cc53b0f63bce3c3e27d2604b,
             0x6b17d1f2e12c4247f8bce6e563a440f277037d812deb33a0f4a13945d898c296,
             0x4fe342e2fe1a7f9b8ee7eb4a7c0f9e162bce33576b315ececbb6406837bf51f5,
             0xffffffff00000000ffffffffffffffffbce6faada7179e84f3b9cac2fc632551,
             "1.2.840.10045.3.1.7", 32)


def ec_key(curve):
    d = secrets.randbelow(curve.n - 1) + 1
    Q = curve.mul(d, curve.g)
    return {"kind": "ec", "curve": curve.name, "d": d, "x": Q[0], "y": Q[1]}


def curve_of(key):
    return P256


def spki(key):
    if key["kind"] == "rsa":
        return seq(seq(oid("1.2.840.113549.1.1.1"), NULL), bits(seq(integer(key["n"]), integer(key["e"]))))
    c = curve_of(key)
    point = b"\x04" + key["x"].to_bytes(c.width, "big") + key["y"].to_bytes(c.width, "big")
    return seq(seq(oid("1.2.840.10045.2.1"), oid(c.oid)), bits(point))


def key_bits(key):
    if key["kind"] == "rsa":
        return seq(integer(key["n"]), integer(key["e"]))
    c = curve_of(key)
    return b"\x04" + key["x"].to_bytes(c.width, "big") + key["y"].to_bytes(c.width, "big")


def key_pem(key):
    if key["kind"] == "rsa":
        p, q, d = key["p"], key["q"], key["d"]
        der = seq(integer(0), integer(key["n"]), integer(key["e"]), integer(d), integer(p), integer(q),
                  integer(d % (p - 1)), integer(d % (q - 1)), integer(pow(q, -1, p)))
        label = "RSA PRIVATE KEY"
    else:
        c = curve_of(key)
        der = seq(integer(1), octets(key["d"].to_bytes(c.width, "big")), context(0, oid(c.oid)),
                  context(1, bits(key_bits(key))))
        label = "EC PRIVATE KEY"
    return pem(label, der)


def pem(label, der):
    import base64
    body = base64.b64encode(der).decode()
    lines = [body[i:i + 64] for i in range(0, len(body), 64)]
    return "-----BEGIN %s-----\n%s\n-----END %s-----\n" % (label, "\n".join(lines), label)


def load_key(label, make):
    os.makedirs(KEYS, exist_ok=True)
    path = os.path.join(KEYS, label + ".json")
    if os.path.exists(path):
        with open(path) as f:
            return json.load(f)
    key = make()
    with open(path, "w") as f:
        json.dump(key, f)
    return key


# ---- signing ----------------------------------------------------------------

SHA256_INFO = bytes.fromhex("3031300d060960864801650304020105000420")
SHA1_INFO = bytes.fromhex("3021300906052b0e03021a05000414")


def alg_id(scheme):
    if scheme == "rsa-sha256":
        return seq(oid("1.2.840.113549.1.1.11"), NULL)
    if scheme == "rsa-sha1":
        return seq(oid("1.2.840.113549.1.1.5"), NULL)
    if scheme == "ecdsa-sha256":
        return seq(oid("1.2.840.10045.4.3.2"))
    if scheme == "rsa-pss-sha256":
        sha256 = seq(oid("2.16.840.1.101.3.4.2.1"), NULL)
        return seq(oid("1.2.840.113549.1.1.10"),
                   seq(context(0, sha256), context(1, seq(oid("1.2.840.113549.1.1.8"), sha256)),
                       context(2, integer(32))))
    raise ValueError(scheme)


def rsa_raw(key, m):
    return pow(m, key["d"], key["n"]).to_bytes((key["n"].bit_length() + 7) // 8, "big")


def mgf1(seed, n):
    out = b""
    counter = 0
    while len(out) < n:
        out += hashlib.sha256(seed + counter.to_bytes(4, "big")).digest()
        counter += 1
    return out[:n]


def sign(key, scheme, data):
    if scheme in ("rsa-sha256", "rsa-sha1"):
        if scheme == "rsa-sha256":
            t = SHA256_INFO + hashlib.sha256(data).digest()
        else:
            t = SHA1_INFO + hashlib.sha1(data).digest()
        k = (key["n"].bit_length() + 7) // 8
        em = b"\x00\x01" + b"\xff" * (k - len(t) - 3) + b"\x00" + t
        return rsa_raw(key, int.from_bytes(em, "big"))
    if scheme == "rsa-pss-sha256":
        bits_ = key["n"].bit_length() - 1
        em_len = (bits_ + 7) // 8
        salt = secrets.token_bytes(32)
        h = hashlib.sha256(b"\x00" * 8 + hashlib.sha256(data).digest() + salt).digest()
        db = b"\x00" * (em_len - 32 - 32 - 2) + b"\x01" + salt
        masked = bytes(a ^ b for a, b in zip(db, mgf1(h, len(db))))
        masked = bytes([masked[0] & (0xFF >> (8 * em_len - bits_))]) + masked[1:]
        em = masked + h + b"\xbc"
        return rsa_raw(key, int.from_bytes(em, "big"))
    if scheme == "ecdsa-sha256":
        c = curve_of(key)
        z = int.from_bytes(hashlib.sha256(data).digest(), "big")
        while True:
            k = secrets.randbelow(c.n - 1) + 1
            r = c.mul(k, c.g)[0] % c.n
            s = pow(k, -1, c.n) * (z + r * key["d"]) % c.n
            if r and s:
                return seq(integer(r), integer(s))
    raise ValueError(scheme)


# ---- certificates -------------------------------------------------------------

SERVER_AUTH = "1.3.6.1.5.5.7.3.1"
CLIENT_AUTH = "1.3.6.1.5.5.7.3.2"


def ext(oid_text, value, critical=False):
    return seq(oid(oid_text), boolean(True) if critical else b"", octets(value))


def key_usage(*names_):
    order = ["digitalSignature", "nonRepudiation", "keyEncipherment", "dataEncipherment",
             "keyAgreement", "keyCertSign", "cRLSign"]
    v = 0
    for n in names_:
        v |= 0x80 >> order.index(n)
    unused = (v & -v).bit_length() - 1 if v else 0
    return bits(bytes([v]), unused)


serial_counter = [0x1000]


def certificate(subject_cn, subject_key, issuer_cn, issuer_key, *, ca=False, path_len=None,
                not_before=None, not_after=None, dns=(), ips=(), eku=(SERVER_AUTH,), scheme=None,
                extra=(), no_basic_constraints=False, issuer_key_for_aki=None):
    serial_counter[0] += 1
    nb = NOW - 2 * DAY if not_before is None else not_before
    na = NOW + 60 * DAY if not_after is None else not_after
    if scheme is None:
        scheme = "rsa-sha256" if issuer_key["kind"] == "rsa" else "ecdsa-sha256"
    exts = []
    if not no_basic_constraints:
        bc = boolean(True) if ca else b""
        if path_len is not None:
            bc += integer(path_len)
        exts.append(ext("2.5.29.19", seq(bc), critical=True))
    if ca:
        exts.append(ext("2.5.29.15", key_usage("keyCertSign", "cRLSign"), critical=True))
    else:
        exts.append(ext("2.5.29.15", key_usage("digitalSignature", "keyEncipherment"), critical=True))
    if eku:
        exts.append(ext("2.5.29.37", seq(*[oid(e) for e in eku])))
    names_ = [tlv(0x82, d.encode()) for d in dns] + [tlv(0x87, bytes(i)) for i in ips]
    if names_:
        exts.append(ext("2.5.29.17", seq(*names_)))
    exts.append(ext("2.5.29.14", octets(hashlib.sha1(key_bits(subject_key)).digest())))
    exts.append(ext("2.5.29.35", seq(tlv(0x80, hashlib.sha1(key_bits(issuer_key)).digest()))))
    exts += list(extra)
    tbs = seq(context(0, integer(2)), integer(serial_counter[0]), alg_id(scheme), name(issuer_cn),
              seq(when(nb), when(na)), name(subject_cn), spki(subject_key), context(3, seq(*exts)))
    return seq(tbs, alg_id(scheme), bits(sign(issuer_key, scheme, tbs)))


def tbs_of(der):
    # The first element inside the outer SEQUENCE.
    def header(b, i):
        n = b[i + 1]
        if n < 0x80:
            return i + 2, n
        k = n & 0x7F
        return i + 2 + k, int.from_bytes(b[i + 2:i + 2 + k], "big")
    body, _ = header(der, 0)
    start, n = header(der, body)
    return der[body:start + n]


# ---- the registry hive ------------------------------------------------------------


class HiveWriter:
    """A minimal hive in the format Windows writes: a base block and one
    hive bin. Subkey lists alternate between "lf", "lh" and, for a key
    with many subkeys, "ri" over two "lh" lists, so the reader meets each
    form; a value over 16344 bytes goes in a "db" cell."""

    def __init__(self):
        self.data = bytearray(b"\0" * 32)  # the hbin header, filled in at the end
        self.toggle = 0

    def cell(self, body):
        size = (len(body) + 4 + 7) & ~7
        at = len(self.data)
        self.data += struct.pack("<i", -size) + body + b"\0" * (size - 4 - len(body))
        return at

    def value(self, name_, kind, data):
        if len(data) <= 4:
            offset = int.from_bytes(data.ljust(4, b"\0"), "little")
            size = len(data) | 0x80000000
        elif len(data) > 16344:
            segments = [self.cell(data[i:i + 16344]) for i in range(0, len(data), 16344)]
            listing = self.cell(b"".join(struct.pack("<I", s) for s in segments))
            offset = self.cell(b"db" + struct.pack("<HI", len(segments), listing))
            size = len(data)
        else:
            offset = self.cell(data)
            size = len(data)
        n = name_.encode("latin-1")
        return self.cell(b"vk" + struct.pack("<HIIIHH", len(n), size, offset, kind, 1, 0) + n)

    @staticmethod
    def lh_hash(text):
        h = 0
        for c in text.upper():
            h = (h * 37 + ord(c)) & 0xFFFFFFFF
        return h

    def key(self, name_, tree, parent=0, root=False):
        """tree: {"values": [(name, kind, data)], "keys": {name: tree}}"""
        children = []
        for child_name in sorted(tree.get("keys", {}), key=lambda s: s.upper()):
            children.append((child_name, self.key(child_name, tree["keys"][child_name])))
        values = [self.value(*v) for v in tree.get("values", [])]
        value_list = self.cell(b"".join(struct.pack("<I", v) for v in values)) if values else 0xFFFFFFFF
        if not children:
            sub_list = 0xFFFFFFFF
        elif len(children) > 12:
            half = len(children) // 2
            parts = [children[:half], children[half:]]
            lists = [self.cell(b"lh" + struct.pack("<H", len(p)) +
                               b"".join(struct.pack("<II", o, self.lh_hash(n)) for n, o in p)) for p in parts]
            sub_list = self.cell(b"ri" + struct.pack("<H", len(lists)) + b"".join(struct.pack("<I", l) for l in lists))
        else:
            self.toggle ^= 1
            if self.toggle:
                sub_list = self.cell(b"lh" + struct.pack("<H", len(children)) +
                                     b"".join(struct.pack("<II", o, self.lh_hash(n)) for n, o in children))
            else:
                sub_list = self.cell(b"lf" + struct.pack("<H", len(children)) +
                                     b"".join(struct.pack("<I", o) + n.encode("latin-1")[:4].ljust(4, b"\0")
                                              for n, o in children))
        n = name_.encode("latin-1")
        flags = 0x20 | (0x0C if root else 0)
        body = (b"nk" + struct.pack("<H", flags) + struct.pack("<Q", 0) + struct.pack("<I", 0) +
                struct.pack("<I", parent) + struct.pack("<II", len(children), 0) +
                struct.pack("<II", sub_list, 0xFFFFFFFF) + struct.pack("<II", len(values), value_list) +
                struct.pack("<II", 0xFFFFFFFF, 0xFFFFFFFF) + struct.pack("<IIIII", 0, 0, 0, 0, 0) +
                struct.pack("<HH", len(n), 0) + n)
        return self.cell(body)

    def finish(self, root_offset):
        size = (len(self.data) + 4095) & ~4095
        free = size - len(self.data)
        if free:
            self.data += struct.pack("<i", free) + b"\0" * (free - 4)
        struct.pack_into("<4sII", self.data, 0, b"hbin", 0, size)
        base = bytearray(4096)
        struct.pack_into("<4sII", base, 0, b"regf", 7, 7)
        struct.pack_into("<IIIIII", base, 20, 1, 5, 0, 1, root_offset, size)
        struct.pack_into("<I", base, 44, 1)
        s = 0
        for i in range(127):
            s ^= struct.unpack_from("<I", base, i * 4)[0]
        s = 0xFFFFFFFE if s == 0xFFFFFFFF else (1 if s == 0 else s)
        struct.pack_into("<I", base, 508, s)
        return bytes(base) + bytes(self.data)


def blob(der, properties=()):
    out = b""
    for pid, data in [(3, hashlib.sha1(der).digest())] + list(properties) + [(32, der)]:
        out += struct.pack("<III", pid, 1, len(data)) + data
    return out


def filetime(t):
    return struct.pack("<Q", (t + 11644473600) * 10_000_000)


def certificates_key(entries):
    return {"keys": {"Certificates": {"keys": {
        hashlib.sha1(der).hexdigest().upper(): {"values": [("Blob", 3, blob(der, props))]}
        for der, props in entries}}}}


def public_roots():
    """The DER of each root in kernel/src/roots.rs."""
    text = open(os.path.join(ROOT, "kernel", "src", "roots.rs"), encoding="utf-8").read()
    out = []
    for m in re.finditer(r"der:\s*&\[(.*?)\]", text, re.S):
        out.append(bytes(int(x, 16) for x in re.findall(r"0x([0-9a-fA-F]{2})", m.group(1))))
    return out


def ctl(identifiers):
    """A certificate trust list in a PKCS#7 SignedData with no signers:
    the shape of Windows' disallowed list, which is only ever read for
    its subjects."""
    subjects = seq(*[seq(octets(i)) for i in identifiers])
    body = seq(seq(oid("1.3.6.1.4.1.311.10.3.30")), octets("DisallowedCert_Test".encode("utf-16-le")),
               integer(1), when(NOW), seq(oid("1.3.6.1.4.1.311.10.11.15"), NULL), subjects)
    signed = seq(integer(1), set_(seq(oid("2.16.840.1.101.3.4.2.1"), NULL)),
                 seq(oid("1.3.6.1.4.1.311.10.1"), context(0, body)), set_())
    return seq(oid("1.2.840.113549.1.7.2"), context(0, signed))


# ---- the set ---------------------------------------------------------------------


def main():
    os.makedirs(OUT, exist_ok=True)
    root_key = load_key("root", lambda: rsa_key(2048))
    inter_key = load_key("intermediate", lambda: rsa_key(2048))
    leaf_key = load_key("leaf", lambda: rsa_key(2048))
    other_key = load_key("other", lambda: rsa_key(2048))
    # Every authority has a key of its own. Windows finds an issuer by
    # its key as well as its name (authorityKeyIdentifier), so two
    # authorities sharing a key would let a chain go through either.
    ca = {label: load_key(label, lambda: rsa_key(2048))
          for label in ("not-ca", "deep", "constrained", "refused", "stored", "client-root", "dated-root",
                        "untrusted-root")}
    weak_key = load_key("weak", lambda: rsa_key(1024))
    ec_inter_key = load_key("ec-intermediate", lambda: ec_key(P256))
    ec_leaf_key = load_key("ec-leaf", lambda: ec_key(P256))

    R = "Muninn Test Root"
    I = "Muninn Test RSA Intermediate"
    E = "Muninn Test EC Intermediate"
    certs = {}
    certs["root"] = certificate(R, root_key, R, root_key, ca=True, eku=(), not_before=NOW - 400 * DAY,
                                not_after=NOW + 3650 * DAY)
    certs["intermediate"] = certificate(I, inter_key, R, root_key, ca=True, path_len=0,
                                        eku=(SERVER_AUTH, CLIENT_AUTH))
    certs["ec_intermediate"] = certificate(E, ec_inter_key, R, root_key, ca=True, path_len=0, eku=())
    good_names = ("good.muninn.test", "*.wild.muninn.test")
    certs["leaf"] = certificate("good.muninn.test", leaf_key, I, inter_key, dns=good_names, ips=([10, 0, 2, 2],))
    certs["ec_leaf"] = certificate("ec.muninn.test", ec_leaf_key, E, ec_inter_key, dns=("ec.muninn.test",))
    certs["expired"] = certificate("expired.muninn.test", leaf_key, I, inter_key, dns=("expired.muninn.test",),
                                   not_before=NOW - 90 * DAY, not_after=NOW - 3 * DAY)
    certs["not_yet"] = certificate("later.muninn.test", leaf_key, I, inter_key, dns=("later.muninn.test",),
                                   not_before=NOW + 30 * DAY, not_after=NOW + 90 * DAY)
    certs["pss"] = certificate("pss.muninn.test", leaf_key, I, inter_key, dns=("pss.muninn.test",),
                               scheme="rsa-pss-sha256")
    certs["client_only"] = certificate("client.muninn.test", leaf_key, I, inter_key, dns=("client.muninn.test",),
                                       eku=(CLIENT_AUTH,))
    certs["sha1"] = certificate("sha1.muninn.test", leaf_key, I, inter_key, dns=("sha1.muninn.test",),
                                scheme="rsa-sha1")
    certs["weak_key"] = certificate("weak.muninn.test", weak_key, I, inter_key, dns=("weak.muninn.test",))
    certs["critical"] = certificate("critical.muninn.test", leaf_key, I, inter_key, dns=("critical.muninn.test",),
                                    extra=(ext("1.3.6.1.4.1.55555.1", NULL, critical=True),))
    bad = bytearray(certs["leaf"])
    bad[-10] ^= 0x01
    certs["bad_signature"] = bytes(bad)
    # An issuer that is not an authority: an ordinary certificate whose key
    # signs another.
    certs["not_ca"] = certificate("Muninn Test Not An Authority", ca["not-ca"], R, root_key, dns=("notca.muninn.test",))
    certs["under_not_ca"] = certificate("good.muninn.test", leaf_key, "Muninn Test Not An Authority", ca["not-ca"],
                                        dns=good_names)
    # A second intermediate under the first, whose path length is 0.
    certs["deep_intermediate"] = certificate("Muninn Test Deep Intermediate", ca["deep"], I, inter_key, ca=True,
                                             eku=())
    certs["deep_leaf"] = certificate("good.muninn.test", leaf_key, "Muninn Test Deep Intermediate", ca["deep"],
                                     dns=good_names)
    # An authority constrained to one subtree.
    C = "Muninn Test Constrained Intermediate"
    constraints = ext("2.5.29.30", seq(context(0, seq(tlv(0x82, b"allowed.muninn.test")))), critical=True)
    certs["constrained"] = certificate(C, ca["constrained"], R, root_key, ca=True, eku=(), extra=(constraints,))
    certs["constrained_ok"] = certificate("a.allowed.muninn.test", leaf_key, C, ca["constrained"], dns=("a.allowed.muninn.test",))
    certs["constrained_bad"] = certificate("evil.muninn.test", leaf_key, C, ca["constrained"], dns=("evil.muninn.test",))
    # Refused by the Disallowed store, and by the list.
    D = "Muninn Test Refused Intermediate"
    certs["refused_intermediate"] = certificate(D, ca["refused"], R, root_key, ca=True, eku=())
    certs["under_refused"] = certificate("refused.muninn.test", leaf_key, D, ca["refused"], dns=("refused.muninn.test",))
    certs["listed"] = certificate("listed.muninn.test", leaf_key, I, inter_key, dns=("listed.muninn.test",))
    # Completed from the CA store: a server that sends only its own.
    H = "Muninn Test Stored Intermediate"
    certs["stored_intermediate"] = certificate(H, ca["stored"], R, root_key, ca=True, eku=())
    certs["under_stored"] = certificate("stored.muninn.test", leaf_key, H, ca["stored"], dns=("stored.muninn.test",))
    # Roots restricted by store properties.
    U = "Muninn Test Client-Only Root"
    N = "Muninn Test Distrusted-After Root"
    certs["client_root"] = certificate(U, ca["client-root"], U, ca["client-root"], ca=True, eku=(), not_before=NOW - 400 * DAY)
    certs["under_client_root"] = certificate("usage.muninn.test", leaf_key, U, ca["client-root"], dns=("usage.muninn.test",))
    certs["dated_root"] = certificate(N, ca["dated-root"], N, ca["dated-root"], ca=True, eku=(), not_before=NOW - 400 * DAY)
    certs["under_dated_new"] = certificate("dated.muninn.test", leaf_key, N, ca["dated-root"], dns=("dated.muninn.test",))
    certs["under_dated_old"] = certificate("dated.muninn.test", leaf_key, N, ca["dated-root"], dns=("dated.muninn.test",),
                                           not_before=NOW - 40 * DAY)
    # The review's two forgeries. A certificate with the test root's name
    # and public key, signed by some other key, naming a victim: it must
    # not be taken for the root. And a SHA-1 certificate whose signature
    # is rubbish: never verified, it must fail even for a caller that
    # says to ignore weak signatures.
    certs["forged_root"] = certificate(R, root_key, R, other_key, dns=("victim.muninn.test",))
    forged = bytearray(certs["sha1"])
    for i in range(1, 200):
        forged[-i] = (forged[-i] * 7 + 13) & 0xFF
    certs["sha1_forged"] = bytes(forged)
    # A root nothing trusts.
    X = "Muninn Untrusted Root"
    certs["untrusted_root"] = certificate(X, ca["untrusted-root"], X, ca["untrusted-root"], ca=True, eku=(), not_before=NOW - 400 * DAY)
    certs["untrusted"] = certificate("untrusted.muninn.test", leaf_key, X, ca["untrusted-root"], dns=("untrusted.muninn.test",))

    for label, der in certs.items():
        with open(os.path.join(OUT, label + ".der"), "wb") as f:
            f.write(der)

    def chain_pem(*labels):
        return "".join(pem("CERTIFICATE", certs[l]) for l in labels)

    servers = {
        "good": (chain_pem("leaf", "intermediate"), leaf_key),
        "ec": (chain_pem("ec_leaf", "ec_intermediate"), ec_leaf_key),
        "expired": (chain_pem("expired", "intermediate"), leaf_key),
        "untrusted": (chain_pem("untrusted", "untrusted_root"), leaf_key),
    }
    for label, (chain, key) in servers.items():
        with open(os.path.join(OUT, label + ".chain.pem"), "w") as f:
            f.write(chain)
        with open(os.path.join(OUT, label + ".key.pem"), "w") as f:
            f.write(key_pem(key))

    # The hive.
    sha256_tbs = hashlib.sha256(tbs_of(certs["listed"])).digest()
    padding = [secrets.token_bytes(16) for _ in range(1100)]
    usage = lambda *o: seq(*[oid(x) for x in o])
    tree = {"keys": {
        "Microsoft": {"keys": {
            "SystemCertificates": {"keys": {
                "ROOT": certificates_key([(certs["root"], [])] + [(d, []) for d in public_roots()]),
                "AuthRoot": {"keys": {
                    "Certificates": certificates_key([
                        (certs["client_root"], [(9, usage(CLIENT_AUTH))]),
                        (certs["dated_root"], [(9, usage(SERVER_AUTH, CLIENT_AUTH)),
                                               (126, filetime(NOW - 20 * DAY)), (127, usage(SERVER_AUTH))]),
                    ])["keys"]["Certificates"],
                    "AutoUpdate": {"values": [("DisallowedCertEncodedCtl", 3, ctl(padding[:550] + [sha256_tbs] + padding[550:]))]},
                }},
                "CA": certificates_key([(certs["stored_intermediate"], [])]),
                "Disallowed": certificates_key([(certs["refused_intermediate"], [])]),
                "My": {"keys": {"Certificates": {}}},
            }},
            "Windows": {"values": [("Muninn", 1, "test hive".encode("utf-16-le"))]},
        }},
        "Policies": {"keys": {"Microsoft": {"keys": {}}}},
    }}
    w = HiveWriter()
    root_offset = w.key("ROOT", tree, root=True)
    with open(os.path.join(OUT, "SOFTWARE"), "wb") as f:
        f.write(w.finish(root_offset))
    with open(os.path.join(OUT, "MADE"), "w") as f:
        f.write("%d\n" % NOW)
    print("tlstest: %d certificates, %d public roots, a hive of %d bytes in %s"
          % (len(certs), len(public_roots()), os.path.getsize(os.path.join(OUT, "SOFTWARE")), OUT))


if __name__ == "__main__":
    main()
