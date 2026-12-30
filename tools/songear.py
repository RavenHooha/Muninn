"""Hears what a stopped machine is singing (kernel/src/song.rs).

    python3 -I tools/songear.py <recording>

A WAV file as QEMU writes it (MUNINN_WAV), or anything ffmpeg can read, such
as a phone's recording. Finds the hail that begins the song, then says how
the machine ended and what it did before that, newest first, with how sure it
is of each. Every trip round the ring is heard on its own and then all of
them together, since a room is noisier than a file.
"""
import array, math, os, subprocess, sys, tempfile

NAMES = ["hail", "froze", "panicked", "faulted", "rest", "files", "memory", "network", "sound",
         "screen", "programs", "waiting", "talk", "trouble"]
NOTES = [[1175, 1760, 2349], [294, 440, 523, 698], [330, 466, 622, 880], [277, 392, 554, 1109], [294, 587],
         [392, 494, 587, 740], [349, 440, 659, 784], [415, 523, 622, 932], [370, 554, 659, 988],
         [466, 698, 880, 1047], [523, 659, 988, 1319], [311, 466, 784], [440, 740, 1109, 1480],
         [349, 494, 831, 1175]]
ENDINGS = (1, 2, 3)
DEEDS = range(4, 14)
NOTE, SLOTS, ROUND = 0.160, 8, 2.56
ALL = sorted({n for c in NOTES[1:] for n in c})


def load(path):
    if not path.lower().endswith(".wav"):
        to = os.path.join(tempfile.mkdtemp(), "heard.wav")
        subprocess.run(["ffmpeg", "-v", "error", "-i", path, "-ac", "2", "-ar", "48000", "-sample_fmt", "s16", to], check=True)
        path = to
    b = open(path, "rb").read()
    f = b.find(b"fmt ")
    channels, rate = int.from_bytes(b[f + 10:f + 12], "little"), int.from_bytes(b[f + 12:f + 16], "little")
    bits = int.from_bytes(b[f + 22:f + 24], "little")
    if bits != 16:
        sys.exit(f"{bits} bits a sample; sixteen are wanted")
    data = b[b.find(b"data") + 8:]
    s = array.array("h", data[:len(data) // (2 * channels) * 2 * channels])
    return rate, s[0::channels]


def power(s, rate, a, n, hz):
    """How much of `hz` there is in `n` samples from `a` (Goertzel)."""
    w = 2 * math.pi * hz / rate
    c, p, q = 2 * math.cos(w), 0.0, 0.0
    for x in s[a:a + n]:
        p, q = x + c * p - q, p
    return max(p * p + q * q - c * p * q, 0.0) * 4 / (n * n)


def hails(s, rate):
    """Where each song begins: its three notes one after the other."""
    third = int(NOTE * rate / 3)
    step = int(0.004 * rate)
    # Loudness first, so that silence is not looked at closely.
    found, a = [], 0
    while a + 3 * third < len(s):
        if max(s[a:a + step], default=0) < 40:
            a += step
            continue
        parts = [power(s, rate, a + k * third, third, NOTES[0][k]) for k in range(3)]
        whole = [sum(x * x for x in s[a + k * third:a + (k + 1) * third]) * 2 / third + 1 for k in range(3)]
        sure = min(p / w for p, w in zip(parts, whole))
        found.append((sure, a))
        a += step
    out = []
    for sure, a in sorted(found, reverse=True):
        if sure < 0.35:
            break
        if all(abs(a - b) > ROUND * rate * 0.8 for _, b in out):
            out.append((sure, a))
    return sorted(a for _, a in out)


def templates():
    t = []
    for c in NOTES:
        v = [1.0 if n in c else 0.0 for n in ALL]
        size = math.sqrt(sum(x * x for x in v)) or 1
        t.append([x / size for x in v])
    return t


def hear(s, rate, begin, slot):
    n = int(NOTE * rate)
    a = begin + slot * n
    v = [math.sqrt(power(s, rate, a + n // 20, int(n * 0.6), hz)) for hz in ALL]
    size = math.sqrt(sum(x * x for x in v)) or 1
    return [x / size for x in v]


def main():
    rate, s = load(sys.argv[1])
    begins = hails(s, rate)
    if not begins:
        sys.exit("no song")
    # Only whole ones.
    whole = [b for b in begins if b + NOTE * SLOTS * rate <= len(s)]
    print(f"heard {len(whole)} time(s), the first at {begins[0] / rate:.2f} s")
    gaps = [(b - a) / rate for a, b in zip(begins, begins[1:])]
    if gaps:
        print("  every " + ", ".join(f"{g:.2f}" for g in gaps[:6]) + " s")
    t = templates()
    said = []
    for slot in range(1, SLOTS):
        heard = [0.0] * len(ALL)
        for b in whole:
            heard = [x + y for x, y in zip(heard, hear(s, rate, b, slot))]
        size = math.sqrt(sum(x * x for x in heard)) or 1
        scores = sorted(((sum(x * y for x, y in zip(heard, t[c])) / size, c)
                         for c in (ENDINGS if slot == 1 else DEEDS)), reverse=True)
        (best, c), (next_best, _) = scores[0], scores[1]
        said.append((NAMES[c], best, best - next_best))
    print(f"  it {said[0][0]} ({said[0][1]:.2f}, {said[0][2]:.2f} ahead of the next)")
    for name, sure, ahead in said[1:]:
        if name != "rest":
            print(f"  after {name} ({sure:.2f}, {ahead:.2f} ahead)")
    print("song: " + " ".join(n for n, _, _ in said))


main()
