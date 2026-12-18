# Images for bg.html (docs/BROWSER.md): tile.png (a 20x20 checker for a
# repeated background), stripe.png (8x48, a vertical gradient repeated
# along x), icon.png (32x32, a disc with alpha, placed once). Usage:
# tiles.py DIR
import zlib, struct, sys, os

def png(path, w, h, px):
    raw = b''
    for y in range(h):
        raw += b'\0' + bytes(c for x in range(w) for c in px(x, y))
    def chunk(t, d):
        return struct.pack('>I', len(d)) + t + d + struct.pack('>I', zlib.crc32(t + d) & 0xffffffff)
    data = b'\x89PNG\r\n\x1a\n' + chunk(b'IHDR', struct.pack('>IIBBBBB', w, h, 8, 6, 0, 0, 0)) + chunk(b'IDAT', zlib.compress(raw)) + chunk(b'IEND', b'')
    open(path, 'wb').write(data)

d = sys.argv[1]
png(os.path.join(d, 'tile.png'), 20, 20, lambda x, y: (232, 236, 245, 255) if (x < 10) != (y < 10) else (248, 249, 252, 255))
png(os.path.join(d, 'stripe.png'), 8, 48, lambda x, y: (40 + y * 2, 60 + y * 2, 120 + y * 2, 255))
def disc(x, y):
    r2 = (x - 15.5) ** 2 + (y - 15.5) ** 2
    a = 255 if r2 < 196 else 0
    return (220, 120 if x < 16 else 60, 40, a)
png(os.path.join(d, 'icon.png'), 32, 32, disc)
