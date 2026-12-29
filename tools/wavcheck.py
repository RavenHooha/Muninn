"""Looks at what Muninn played, from the file QEMU wrote it into.

    MUNINN_WAV=C:/tmp/out.wav python3 tools/console.py "run PLAYTEST.EXE" exit
    python3 -I tools/wavcheck.py C:/tmp/out.wav [440:0.25,1000:0.25[@0.8-1.9]+...]

Says where there was sound and for how long, every gap inside it, and - for
the tones named, as frequency:amplitude - how loud each really is and how
much of the sound is neither of them. A gap, a click, a sample played twice
or a stream mixed in at the wrong rate all end up in that remainder; an ear
would hear most of them, and nobody is listening.

One list of tones is for every sound there was; several, parted by a plus,
are for the first, the second and so on, and an x is for one that is not
looked at, such as the kernel's own check at boot. After an @ is which part of it, in
seconds, for a tone that joins another. What PLAYTEST.EXE plays:

    x+997:.5+440:.25+1000:.25+600:.2,1500:.3@.8-2+1000:.2+1000:.1189+1200:.35
"""
import array, math, sys


def load(path):
    b = open(path, "rb").read()
    at = b.find(b"fmt ")
    channels = int.from_bytes(b[at + 10:at + 12], "little")
    rate = int.from_bytes(b[at + 12:at + 16], "little")
    bits = int.from_bytes(b[at + 22:at + 24], "little")
    if (channels, bits) != (2, 16):
        sys.exit(f"not sixteen bits and two channels: {channels} of {bits}")
    # The length in the header is only written when QEMU closes the file,
    # so the file's own is what counts.
    data = b[b.find(b"data") + 8:]
    s = array.array("h", data[:len(data) // 4 * 4])
    return rate, s[0::2], s[1::2]


def stretches(l, r, rate, quiet):
    """(from, to) of each sound: silences of `quiet` seconds part them."""
    out, start, last = [], None, None
    for i in range(len(l)):
        if l[i] or r[i]:
            if start is None:
                start = i
            elif i - last > quiet * rate:
                out.append((start, last + 1))
                start = i
            last = i
    if start is not None:
        out.append((start, last + 1))
    return out


def gaps(l, r, a, b, least):
    """Runs of nothing on both channels, `least` frames or longer."""
    out, run = [], 0
    for i in range(a, b):
        if l[i] or r[i]:
            if run >= least:
                out.append((i - run, run))
            run = 0
        else:
            run += 1
    return out


def solve(m, v):
    n = len(v)
    for i in range(n):
        p = max(range(i, n), key=lambda k: abs(m[k][i]))
        m[i], m[p], v[i], v[p] = m[p], m[i], v[p], v[i]
        for k in range(i + 1, n):
            q = m[k][i] / m[i][i]
            for j in range(i, n):
                m[k][j] -= q * m[i][j]
            v[k] -= q * v[i]
    for i in reversed(range(n)):
        v[i] = (v[i] - sum(m[i][j] * v[j] for j in range(i + 1, n))) / m[i][i]
    return v


def fit(x, rate, tones):
    """The amplitude of each tone in x, and what is left (RMS), 1.0 = full."""
    rows = []
    for f in tones:
        w = 2 * math.pi * f / rate
        rows.append([math.sin(w * i) for i in range(len(x))])
        rows.append([math.cos(w * i) for i in range(len(x))])
    m = [[sum(p * q for p, q in zip(a, b)) for b in rows] for a in rows]
    c = solve(m, [sum(p * q for p, q in zip(a, x)) for a in rows])
    left = 0.0
    for i, s in enumerate(x):
        left += (s - sum(k * row[i] for k, row in zip(c, rows))) ** 2
    amps = [math.hypot(c[2 * i], c[2 * i + 1]) / 32768 for i in range(len(tones))]
    return amps, math.sqrt(left / len(x)) / 32768


def one(text):
    """The tones of one list, and which part of the sound they are in."""
    if text == "x":
        return None, None
    tones, _, part = text.partition("@")
    return ([tuple(map(float, t.split(":"))) for t in tones.split(",")],
            [float(t) for t in part.split("-")] if part else None)


def main():
    rate, l, r = load(sys.argv[1])
    print(f"{len(l) / rate:.2f} s at {rate} Hz")
    lists = [one(t) for t in sys.argv[2].split("+")] if len(sys.argv) > 2 else []
    found = stretches(l, r, rate, 0.3)
    good = len(lists) in (0, 1, len(found))
    if not good:
        print(f"{len(found)} sounds, and {len(lists)} were expected")
    for i, (a, b) in enumerate(found):
        top = [max(abs(s) for s in c[a:b]) / 32768 for c in (l, r)]
        print(f"sound from {a / rate:.3f} s for {(b - a) / rate:.3f} s, peaks {top[0]:.3f} {top[1]:.3f}")
        for at, n in gaps(l, r, a, b, 24):
            print(f"  a gap of {n / rate * 1000:.1f} ms at {at / rate:.3f} s")
        # Every tenth of a second on its own: a click in one of them stands
        # out, where over the whole it would be lost.
        if i < len(lists) or len(lists) == 1:
            want, part = lists[i % len(lists)]
            if not want:
                continue
            # The tenths leave out how a sound begins and ends.
            most = sum(amp for _, amp in want)
            if max(top) > most + 0.005:
                print(f"  louder than {most:.3f} somewhere")
                good = False
            if part:
                a, b = a + int(part[0] * rate), a + int(part[1] * rate)
            step, worst, seen = rate // 10, 0.0, []
            for at in range(a + step // 2, b - step - step // 2, step):
                for c in (l, r):
                    amps, left = fit(c[at:at + step], rate, [f for f, _ in want])
                    seen.append(amps)
                    worst = max(worst, left)
                    if left > 0.001:
                        print(f"  {left:.4f} of something else at {at / rate:.3f} s")
            if not seen:
                good = False
                continue
            for k, (f, amp) in enumerate(want):
                lo, hi = min(s[k] for s in seen), max(s[k] for s in seen)
                print(f"  {f:.0f} Hz: {lo:.4f} to {hi:.4f}, wanted {amp}")
            print(f"  everything else: {20 * math.log10(worst + 1e-9):.1f} dB at the most")
            good &= worst < 0.001 and all(
                abs(s[k] - amp) < 0.01 for s in seen for k, (_, amp) in enumerate(want))
    sys.exit(0 if good else 1)


main()
