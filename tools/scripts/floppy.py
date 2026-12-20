#!/usr/bin/env python3
"""A 1.44 MB FAT diskette image with the files given (8.3 names, small):
floppy.py IMAGE FILE..."""
import os, struct, sys

img, files = sys.argv[1], sys.argv[2:]
d = bytearray(1474560)
d[0:3] = b"\xeb\x3c\x90"
d[3:11] = b"RS2     "
struct.pack_into("<HBHBHHBHHHII", d, 11, 512, 1, 1, 2, 224, 2880, 0xF0, 9, 18, 2, 0, 0)
d[38:62] = b"\x29\x12\x34\x56\x78" + b"TEST       " + b"FAT12   "
d[510:512] = b"\x55\xaa"
fat = [0xFF0, 0xFFF]
root, data = 19 * 512, 33 * 512
for i, f in enumerate(files):
    b = open(f, "rb").read()
    n = max(1, -(-len(b) // 512))
    first = len(fat)
    fat += [first + k + 1 for k in range(n - 1)] + [0xFFF]
    at = data + (first - 2) * 512
    d[at : at + len(b)] = b
    name, _, ext = os.path.basename(f).upper().partition(".")
    struct.pack_into("<8s3sB10xHHHI", d, root + 32 * i, name.ljust(8).encode(), ext.ljust(3).encode(), 0x20, 0, 0x5D94, first, len(b))
for i, v in enumerate(fat):
    o = i * 3 // 2
    for base in (512, 10 * 512):
        w = struct.unpack_from("<H", d, base + o)[0]
        struct.pack_into("<H", d, base + o, w | (v << 4 if i & 1 else v))
open(img, "wb").write(d)
