"""pmtype.py IN OUT: a copy of a 64-bit program marked as a Presentation
Manager program (its symbol RS2_APPTYPE becomes 3). A second link would not
do: Emacs's start-up image belongs to one link."""
import struct, sys

data = bytearray(open(sys.argv[1], "rb").read())
assert data[:5] == b"\x7fELF\x02"
shoff, = struct.unpack_from("<Q", data, 0x28)
shentsize, shnum = struct.unpack_from("<HH", data, 0x3A)
sections = [struct.unpack_from("<IIQQQQIIQQ", data, shoff + i * shentsize) for i in range(shnum)]
places = set()
for s in sections:
    if s[1] != 11:  # SHT_DYNSYM
        continue
    strings = sections[s[6]][4]
    for at in range(s[4], s[4] + s[5], 24):
        name, _, _, shndx, value, size = struct.unpack_from("<IBBHQQ", data, at)
        if data[strings + name:].startswith(b"RS2_APPTYPE\0") and shndx:
            assert size == 4
            places.add(sections[shndx][4] + value - sections[shndx][3])
assert len(places) == 1, "no RS2_APPTYPE"
struct.pack_into("<I", data, places.pop(), 3)
open(sys.argv[2], "wb").write(data)
