#!/usr/bin/env python3
"""Turn a Windows Installer package's Registry table into a REGEDIT4 file,
for installing by hand a program whose MSI setup cannot run on rs2
(REGIMP.EXE merges the file: docs/WIN32.md, "Delphi 7").

    python3 -I tools/scripts/msi2reg.py PACKAGE.msi OUT.reg [NAME=VALUE ...] [--skip REGEX]

NAME=VALUE sets an installer property ([INSTALLDIR] and the like), over
the package's Property table; properties nobody sets become empty, and
rows whose value needs one of [AUTH_KEY], [PRODUCT_ID] (licence data the
installer asks for) are left out. --skip leaves out the keys (below the
root) that match REGEX (case-insensitive; may be given more than once).
Values "#n" are DWORDs, others strings. Root -1 (per-user or per-machine)
is written as HKEY_LOCAL_MACHINE.

Reads the OLE compound file and the MSI string pool and tables itself,
with nothing but the standard library.
"""
import re
import sys

import struct

def cfb(path):
    d = open(path, 'rb').read()
    ssz = 1 << struct.unpack_from('<H', d, 30)[0]
    mssz = 1 << struct.unpack_from('<H', d, 32)[0]
    nfat, dirstart, _, cutoff, minifat, nminifat, difat, ndifat = struct.unpack_from('<IIIIIIII', d, 44)
    def sec(i): return d[(i + 1) * ssz:(i + 2) * ssz]
    fatsecs = list(struct.unpack_from('<109I', d, 76))
    while difat != 0xFFFFFFFE and ndifat:
        s = sec(difat); vals = struct.unpack('<%dI' % (ssz // 4), s)
        fatsecs += vals[:-1]; difat = vals[-1]; ndifat -= 1
    fat = []
    for f in fatsecs[:nfat]:
        fat += struct.unpack('<%dI' % (ssz // 4), sec(f))
    def chain(start):
        out = []
        while start < 0xFFFFFFFA:
            out.append(start); start = fat[start]
        return out
    def read(start): return b''.join(sec(i) for i in chain(start))
    dirs = read(dirstart)
    ents = []
    for o in range(0, len(dirs), 128):
        e = dirs[o:o + 128]
        nl = struct.unpack_from('<H', e, 64)[0]
        name = e[:max(nl - 2, 0)].decode('utf-16-le', 'replace')
        typ = e[66]
        start, size = struct.unpack_from('<IQ', e, 116)
        ents.append((name, typ, start, size & 0xFFFFFFFF))
    root = ents[0]
    ministream = read(root[2])
    minifatv = []
    for i in chain(minifat):
        minifatv += struct.unpack('<%dI' % (ssz // 4), sec(i))
    streams = {}
    for name, typ, start, size in ents:
        if typ != 2: continue
        if size < cutoff:
            out = []; s = start
            while s < 0xFFFFFFFA:
                out.append(ministream[s * mssz:(s + 1) * mssz]); s = minifatv[s]
            data = b''.join(out)[:size]
        else:
            data = read(start)[:size]
        streams[decode(name)] = data
    return streams

ALPH = '0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz._'
def decode(n):
    out = ''
    for ch in n:
        c = ord(ch)
        if 0x3800 <= c < 0x4800:
            c -= 0x3800; out += ALPH[c & 0x3f] + ALPH[(c >> 6) & 0x3f]
        elif 0x4800 <= c < 0x4840:
            out += ALPH[c - 0x4800]
        elif c == 0x4840:
            out += '!'
        else:
            out += ch
    return out


def tables(path):
    st = cfb(path)
    pool, data = st['!_StringPool'], st['!_StringData']
    _, flags = struct.unpack_from('<HH', pool, 0)
    ssize = 3 if flags & 0x8000 else 2
    strings = [None]
    o, p = 4, 0
    while o < len(pool):
        ln, rc = struct.unpack_from('<HH', pool, o)
        o += 4
        if ln == 0 and rc:
            ln = struct.unpack_from('<I', pool, o)[0]
            o += 4
        strings.append(data[p:p + ln].decode('cp1252', 'replace'))
        p += ln

    def s(i):
        return strings[i] if 0 < i < len(strings) else ''

    def col(buf, n, offs, w):
        return [int.from_bytes(buf[offs + i * w: offs + (i + 1) * w], 'little') for i in range(n)]

    c = st['!_Columns']
    n = len(c) // (ssize * 2 + 4)
    tab, num = col(c, n, 0, ssize), col(c, n, n * ssize, 2)
    nam, typ = col(c, n, n * (ssize + 2), ssize), col(c, n, n * (2 * ssize + 2), 2)

    def table(name):
        cols = sorted((num[i] ^ 0x8000, s(nam[i]), typ[i] ^ 0x8000) for i in range(n) if s(tab[i]) == name)
        buf = st.get('!' + name, b'')
        widths = [ssize if t & 0x0800 else 4 if (t & 0xff) == 4 else 2 for _, _, t in cols]
        rows = len(buf) // sum(widths) if widths else 0
        off, values = 0, []
        for (_, _, t), w in zip(cols, widths):
            v = col(buf, rows, off, w)
            off += rows * w
            values.append([s(x) for x in v] if t & 0x0800 else [(x ^ (0x8000 if w == 2 else 0x80000000)) if x else None for x in v])
        return [{cols[k][1]: values[k][r] for k in range(len(cols))} for r in range(rows)]

    return table


ROOTS = {0: 'HKEY_CLASSES_ROOT', 1: 'HKEY_CURRENT_USER', 2: 'HKEY_LOCAL_MACHINE', 3: 'HKEY_USERS', -1: 'HKEY_LOCAL_MACHINE'}


def main():
    args = sys.argv[1:]
    skips, sets, pos = [], {}, []
    while args:
        a = args.pop(0)
        if a == '--skip':
            skips.append(re.compile(args.pop(0), re.I))
        elif '=' in a and not a.lower().endswith(('.msi', '.reg')):
            k, v = a.split('=', 1)
            sets[k] = v
        else:
            pos.append(a)
    if len(pos) != 2:
        sys.exit(__doc__)
    table = tables(pos[0])
    props = {r['Property']: r['Value'] for r in table('Property')}
    props.update(sets)

    def res(v):
        return re.sub(r'\[([\w.]+)\]', lambda m: props.get(m.group(1), ''), v)

    keys = {}
    for r in table('Registry'):
        key, name, value = r['Key'], r['Name'], r['Value']
        if any(x.search(key) for x in skips) or '[AUTH_KEY]' in value or '[PRODUCT_ID]' in value:
            continue
        if name in ('+', '-', '*'):
            name = ''
        root = ROOTS.get(r['Root'], 'HKEY_LOCAL_MACHINE')
        keys.setdefault(f'{root}\\{res(key)}', {})[res(name)] = value
    out = ['REGEDIT4', '']
    for k in sorted(keys):
        out.append(f'[{k}]')
        for nm, v in keys[k].items():
            q = '@' if nm == '' else '"%s"' % nm.replace('\\', '\\\\').replace('"', '\\"')
            if re.fullmatch(r'#-?\d+', v):
                out.append(f'{q}=dword:{int(v[1:]) & 0xffffffff:08x}')
            else:
                out.append('%s="%s"' % (q, res(v).replace('\\', '\\\\').replace('"', '\\"')))
        out.append('')
    open(pos[1], 'w', newline='\r\n').write('\n'.join(out))
    print(f'{len(keys)} keys')


main()
