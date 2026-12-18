"""Add the characters the Cyrillic, Greek and Hebrew code pages need
(866, 1125, 1131, 855, 915, 869, 813, 862) and unscii lacks to the
kernel's fonts (kernel/assets/unscii-{8,14,16}.bin), composed from
glyphs unscii has: Є is Э mirrored, Ў is У with Й's breve, Ѓ is Г with
Á's acute, Њ and љ come from Љ, and so on. Run once after mkfont.py; glyphs already present
are left alone.

usage: python3 -I tools/scripts/addglyphs.py kernel/assets
"""
import functools, struct, sys


def load(path, h):
    d = open(path, 'rb').read()
    rec = 4 + h
    return {struct.unpack_from('<I', d, i)[0]: list(d[i + 4:i + rec]) for i in range(0, len(d), rec)}


def save(path, font):
    with open(path, 'wb') as f:
        for cp in sorted(font):
            f.write(struct.pack('<I', cp) + bytes(font[cp]))


def make(font, h):
    g = lambda c: list(font[ord(c)])
    orr = lambda *gs: [functools.reduce(lambda a, b: a | b, x) for x in zip(*gs)]
    minus = lambda a, b: [x & ~y & 0xff for x, y in zip(a, b)]
    mirror = lambda a: [int('{:08b}'.format(x)[::-1], 2) for x in a]
    shift = lambda a, n: [(x >> n) if n > 0 else (x << -n) & 0xff for x in a]
    down = lambda a, n: ([0] * n + a[:h - n]) if n >= 0 else (a[-n:] + [0] * -n)

    def squeeze(a, cols):
        # 8 columns into the leftmost `cols`, a column set if any of its
        # source columns is.
        out = []
        for x in a:
            bits = [(x >> (7 - c)) & 1 for c in range(8)]
            nb = 0
            for i in range(cols):
                lo, hi = i * 8 // cols, max(i * 8 // cols + 1, (i + 1) * 8 // cols)
                if any(bits[lo:hi]):
                    nb |= 0x80 >> i
            out.append(nb)
        return out

    def rows(a):
        r = [i for i, x in enumerate(a) if x]
        return (r[0], r[-1]) if r else (0, 0)

    def keep(a, first, last):
        return [x if first <= i <= last else 0 for i, x in enumerate(a)]

    breve_cap, breve_low = minus(g('Й'), g('И')), minus(g('й'), g('и'))
    acute_cap, acute_low = minus(g('Á'), g('A')), minus(g('á'), g('a'))

    def upturn(a, n):
        # Ґ: the top bar's right end turned up n rows.
        top, _ = rows(a)
        x = a[top]
        right = x & -x
        a = list(a)
        for i in range(1, n + 1):
            if top - i >= 0:
                a[top - i] |= right
        return a

    def hooked(a):
        # ђ, Ђ: the right leg ends in a hook below the baseline.
        _, bottom = rows(a)
        a = list(a)
        right = a[bottom] & -a[bottom]
        if bottom + 1 < h:
            a[bottom + 1] |= right
        if bottom + 2 < h:
            a[bottom + 2] |= right >> 1 if right > 1 else right
            a[bottom] &= ~0 & 0xff
        return a

    def dzhe(a):
        # Џ, џ: П, п with a stem below the middle.
        _, bottom = rows(a)
        a = list(a)
        for i in (1, 2) if h > 8 else (1,):
            if bottom + i < h:
                a[bottom + i] |= 0x18
        return a

    def nje(lje):
        # Њ from Љ: the left part a straight leg, joined to the stem by
        # the bar where the bowl starts.
        top, bottom = rows(lje)
        out = list(lje)
        bar = next((r for r in range(top + 1, bottom) if lje[r] & 0x03), top + 1)
        for r in range(top, bottom + 1):
            out[r] = (lje[r] & 0x0f) | 0x60 | 0x0c
        out[bar] |= 0x70
        return out

    def small(cap, like):
        # A lower-case letter from its capital: the capital's rows
        # thinned to the x-height of `like`.
        ct, cb = rows(cap)
        xt, xb = rows(like)
        n = xb - xt + 1
        out = [0] * h
        for i in range(n):
            out[xt + i] = cap[ct + round(i * (cb - ct) / max(n - 1, 1))]
        return out

    tshe_cap = orr(keep(g('Т'), rows(g('Т'))[0], rows(g('Т'))[0] + (1 if h > 8 else 0)),
                   keep(shift(g('h'), 0), rows(g('Т'))[0] + (2 if h > 8 else 1), h))
    numero = orr(squeeze(g('N'), 5), shift(squeeze(g('°'), 3), 5))
    _, nb = rows(g('N'))
    numero[nb - 1 if h > 8 else nb] |= 0x06 if h == 8 else 0x07
    new = {
        'Є': mirror(g('Э')), 'є': mirror(g('э')),
        'Ў': orr(g('У'), breve_cap), 'ў': orr(g('у'), breve_low),
        'Ґ': upturn(g('Г'), 2 if h > 8 else 1), 'ґ': upturn(g('г'), 2 if h > 8 else 1),
        'Ѓ': orr(g('Г'), acute_cap), 'ѓ': orr(g('г'), acute_low),
        'Ќ': orr(g('К'), acute_cap), 'ќ': orr(g('к'), acute_low),
        'Ћ': tshe_cap, 'ћ': g('ħ'), 'Ђ': hooked(tshe_cap), 'ђ': hooked(g('ħ')),
        'Њ': nje(g('Љ')), 'љ': small(g('Љ'), g('л')), 'њ': small(nje(g('Љ')), g('н')),
        'Џ': dzhe(g('П')), 'џ': dzhe(g('п')),
        '№': numero, '∙': g('·'), '⌐': mirror(g('¬')),
        '΄': g('´'), '΅': orr(g('¨'), down(g('´'), -1)),
        'ΐ': orr(g('ϊ'), acute_low), 'ΰ': orr(g('ϋ'), acute_low),
        'ͺ': g('¸'), '₯': g('₧'),
    }
    added = []
    for ch, glyph in new.items():
        if ord(ch) not in font:
            font[ord(ch)] = glyph
            added.append(ch)
    return added


if __name__ == '__main__':
    for h in (8, 14, 16):
        path = '%s/unscii-%d.bin' % (sys.argv[1], h)
        font = load(path, h)
        added = make(font, h)
        save(path, font)
        print(h, ''.join(added))
