#!/usr/bin/env python3
"""Check the sounds MM32.EXE, MM16.EXE and WASAPI32.EXE played, as QEMU recorded them.

    python3 -I tools/scripts/mmcheck.py out.wav            lists the sounds
    python3 -I tools/scripts/mmcheck.py out.wav mm32       checks them
    python3 -I tools/scripts/mmcheck.py out.wav mm32 mci   one part's

A sound ends at 60 ms of silence. Each one's length and strongest
frequencies must be those the program plays (its source numbers them).
"""
import array
import cmath
import math
import sys

# (what, the program's part, frequencies, least and most seconds)
PLAYS = {
    "mm32": [
        ("1 waveOut, 8 buffers", "wave", [440], 0.77, 0.84),
        ("2 waveOut, a loop", "wave", [660], 0.47, 0.54),
        ("3 waveOut, to the pause", "wave", [880], 0.1, 0.45),
        ("3 waveOut, after the pause", "wave", [880], 0.1, 0.5),
        ("4 waveOut, reset", "wave", [550], 0.2, 0.65),
        ("5 PlaySound, memory", "sound", [700], 0.47, 0.54),
        ("6 PlaySound, a loop", "sound", [700], 1.0, 1.5),
        ("7 midiOut", "midi", [440], 0.4, 1.2),
        ("8 midiStream", "midi", [659], 0.4, 1.2),
        ("9 MCI, a wave", "mci", [700], 0.47, 0.54),
        ("10 MCI, half of it", "mci", [700], 0.22, 0.29),
        ("11 MCI, MIDI", "mci", [523], 0.4, 1.2),
        ("12 MCI, not opened", "mci", [700], 0.47, 0.54),
    ],
    "wasapi": [
        ("1 an event", "play", [440], 0.47, 0.54),
        ("2 polling", "play", [880], 0.37, 0.44),
    ],
    "mm16": [
        ("1 waveOut, a window", "wave", [440], 3.95, 4.05),
        ("2 waveOut, a function", "wave", [660], 0.47, 0.54),
        ("3 sndPlaySound", "wave", [700], 0.47, 0.54),
        ("4 MCI, a string", "rest", [700], 0.47, 0.54),
        ("5 MCI, a command", "rest", [700], 0.47, 0.54),
        ("6 midiOut", "rest", [440], 0.4, 1.2),
        ("1 WAVEMIX, two at once", "mix", [300, 800], 0.57, 0.65),
        ("2 WAVEMIX, loops and a queue", "mix", [500, 800], 1.2, 1.4),
        ("3 WAVEMIX, a queue cleared", "mix", [300, 800], 1.2, 2.0),
        ("4 WAVEMIX, a resource flushed", "mix", [600], 0.4, 0.8),
    ],
}


def read(path):
    b = open(path, "rb").read()
    at, fmt, data = 12, None, None
    while at + 8 <= len(b):
        cid, size = b[at:at + 4], int.from_bytes(b[at + 4:at + 8], "little")
        # A QEMU that was killed left the sizes 0.
        body = b[at + 8:at + 8 + size] if size else b[at + 8:]
        if cid == b"fmt ":
            fmt = body
        elif cid == b"data":
            data = body
            break
        at += 8 + size + (size & 1)
    ch, rate = int.from_bytes(fmt[2:4], "little"), int.from_bytes(fmt[4:8], "little")
    s = array.array("h", data[:len(data) // (2 * ch) * 2 * ch])
    return rate, s[::ch]


def fft(x):
    n = len(x)
    if n == 1:
        return x
    a, b = fft(x[::2]), fft(x[1::2])
    t = [cmath.exp(-2j * math.pi * k / n) * b[k] for k in range(n // 2)]
    return [a[k] + t[k] for k in range(n // 2)] + [a[k] - t[k] for k in range(n // 2)]


def strongest(rate, s, middle, bits, most):
    """The peaks of the spectrum around a sample: (Hz, strength)."""
    n = 1 << bits
    m = max(0, middle - n // 2)
    w = [s[m + i] * (0.5 - 0.5 * math.cos(2 * math.pi * i / n)) for i in range(n)]
    f = [abs(v) for v in fft(w)[:n // 2]]
    top = []
    for k in sorted(range(2, n // 2 - 1), key=lambda k: -f[k]):
        if f[k] < 0.1 * max(f[2:]) or len(top) == most:
            break
        if f[k] >= f[k - 1] and f[k] >= f[k + 1]:
            top.append((k * rate / n, f[k]))
    return top


def tones(rate, s):
    """(start, seconds, [(Hz, strength)...], peak) of each sound."""
    out, start, last, gap = [], None, 0, int(rate * 0.06)
    for i, v in enumerate(s):
        if abs(v) > 200:
            if start is None:
                start = i
            last = i
        elif start is not None and i - last > gap:
            out.append((start, last + 1))
            start = None
    if start is not None:
        out.append((start, last + 1))
    res = []
    for a, b in out:
        if b - a < rate * 0.03:
            continue
        # Its middle, closely; its start and end too, for what follows
        # what within it.
        top = strongest(rate, s, a + (b - a) // 2, min(15, (b - a).bit_length() - 1), 6)
        if b - a > rate // 2:
            for m in (a + 6000, b - 6000):
                top += [x for x in strongest(rate, s, m, 13, 2) if all(abs(x[0] - y[0]) > 8 for y in top)]
        res.append((a / rate, (b - a) / rate, top, max(abs(v) for v in s[a:b])))
    return res


def main():
    rate, s = read(sys.argv[1])
    got = tones(rate, s)
    for at, n, top, peak in got:
        print(f"{at:8.2f} s: {n:5.3f} s, peak {peak:5}: " + ", ".join(f"{f:.0f}" for f, _ in top) + " Hz")
    if len(sys.argv) < 3:
        return 0
    want, bad = PLAYS[sys.argv[2]], 0
    if len(sys.argv) > 3:
        want = [w for w in want if w[1] == sys.argv[3].lower()]
        if not want:
            sys.exit(f"{sys.argv[2]} plays nothing in a part {sys.argv[3]}")
    want = [w[:1] + w[2:] for w in want]
    for i, (what, hz, lo, hi) in enumerate(want):
        if i >= len(got):
            print(f"MISSING: {what}")
            bad += 1
            continue
        _, n, top, _ = got[i]
        ok = lo <= n <= hi and all(any(abs(f - h) < 8 for f, _ in top) for h in hz)
        # The strongest is one of them.
        ok = ok and bool(top) and any(abs(top[0][0] - h) < 8 for h in hz)
        print(("ok    " if ok else "WRONG ") + what)
        bad += not ok
    if len(got) > len(want):
        print(f"{len(got) - len(want)} sounds too many")
        bad += 1
    return bad != 0


sys.exit(main())
