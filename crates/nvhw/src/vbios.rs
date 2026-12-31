//! The VBIOS: a chain of PCI expansion ROM images in the card's flash,
//! read through the PROM window of BAR 0, and FWSEC in it, the signed
//! microcode that sets up the write-protected region GSP-RM boots from.

use alloc::vec::Vec;

use crate::{rd16, rd32, rd8, Error, Result};

/// The PROM window in BAR 0, and its size.
pub const PROM: u32 = 0x30_0000;
pub const PROM_SIZE: u32 = 0x10_0000;

const NVGI: u32 = u32::from_le_bytes(*b"NVGI");
const RFRD: u32 = u32::from_le_bytes(*b"RFRD");
const NPDE: u32 = u32::from_le_bytes(*b"NPDE");

fn image_signature(v: u16) -> bool {
    matches!(v, 0xaa55 | 0xbb77 | 0x4e56)
}

/// "PCIR", "NPDS" or "RGIS".
fn data_signature(v: u32) -> bool {
    matches!(v, 0x5249_4350 | 0x5344_504e | 0x5349_4752)
}

/// One image of the chain.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Image {
    size: u32,
    /// 0 PC BIOS, 3 UEFI, 0xe0 NVIDIA's own.
    kind: u8,
    last: bool,
}

/// Read the image at `at` through `rd` (a byte count of 1, 2 or 4). Its own
/// signature is the caller's to check: NVIDIA's driver does for the first
/// one only.
fn image(at: u32, rd: &mut impl FnMut(u32, u32) -> Result<u32>) -> Result<Image> {
    let pcir = at + rd(at + 0x18, 2)?;
    if !data_signature(rd(pcir, 4)?) {
        return Err(Error::BadMagic);
    }
    let mut blocks = rd(pcir + 0x10, 2)?;
    let kind = rd(pcir + 0x14, 1)? as u8;
    let mut last = rd(pcir + 0x15, 1)? & 0x80 != 0;
    // NVIDIA's extension after it, on 16 bytes, has the real length: the
    // PCI one may cover several images.
    let ext = (pcir + rd(pcir + 0xa, 2)? + 0xf) & !0xf;
    if rd(ext, 4) == Ok(NPDE) && matches!(rd(ext + 4, 2)?, 0x100 | 0x101) {
        let len = rd(ext + 6, 2)?;
        let sub = rd(ext + 8, 2)?;
        if len > 0xa {
            last = rd(ext + 0xa, 1)? & 0x80 != 0;
        } else if sub < blocks {
            last = false;
        }
        blocks = sub;
    }
    Ok(Image { size: blocks * 512, kind, last })
}

/// Where the VBIOS is in the flash: (offset, bytes). `rd32` reads a dword
/// of the PROM window. The images start at 0, or where the "NVGI" header
/// of newer cards says.
pub fn extent(mut rd32: impl FnMut(u32) -> u32) -> Result<(u32, u32)> {
    let mut rd = |at: u32, n: u32| -> Result<u32> {
        if at > PROM_SIZE - n {
            return Err(Error::Truncated);
        }
        let mut v = 0;
        let mut word = (u32::MAX, 0);
        for i in 0..n {
            let a = at + i;
            if word.0 != a & !3 {
                word = (a & !3, rd32(a & !3));
            }
            v |= (word.1 >> ((a & 3) * 8) & 0xff) << (i * 8);
        }
        Ok(v)
    };
    let mut base = 0;
    if !image_signature(rd(0, 2)? as u16) {
        if rd(0, 4)? != NVGI {
            return Err(Error::BadMagic);
        }
        let h = rd(4, 4)?;
        base = match h >> 8 & 0xff {
            1 | 2 => rd((h >> 16 & 0x7fff) + 4, 4)?,
            3 => {
                let at = rd(8, 4)? & 0xf_ffff;
                let dir = rd(at, 4)?;
                if dir >= PROM_SIZE || rd(dir + 0x1000, 4)? != RFRD {
                    return Err(Error::BadMagic);
                }
                rd(dir + 0x1008, 4)?
            }
            _ => return Err(Error::Unsupported),
        };
        if base & 3 != 0 || base >= PROM_SIZE {
            return Err(Error::BadLayout);
        }
        if !image_signature(rd(base, 2)? as u16) {
            return Err(Error::BadMagic);
        }
    }
    let mut at = base;
    loop {
        let i = image(at, &mut rd)?;
        if i.size == 0 {
            return Err(Error::BadLayout);
        }
        at += i.size;
        if at > PROM_SIZE {
            return Err(Error::BadLayout);
        }
        if i.last {
            return Ok((base, at - base));
        }
    }
}

/// The VBIOS from the flash.
pub fn read(mut rd32: impl FnMut(u32) -> u32) -> Result<Vec<u8>> {
    let (base, len) = extent(&mut rd32)?;
    let mut rom = Vec::with_capacity(len as usize);
    for at in (base..base + len).step_by(4) {
        rom.extend_from_slice(&rd32(at).to_le_bytes());
    }
    Ok(rom)
}

/// A VBIOS with its image chain and its BIT (BIOS information table).
pub struct Vbios<'a> {
    rom: &'a [u8],
    /// The size of the first image, and where NVIDIA's (0xe0) starts:
    /// the tables' addresses go on in the second after the first.
    first: u32,
    second: u32,
    bit: usize,
    pub images: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Fwsec {
    /// The descriptor's version (2 on Turing, 3 since) and its place.
    pub version: u8,
    pub desc: u32,
    /// The code and data in the ROM: one after the other.
    pub image: u32,
    pub imem: u32,
    pub dmem: u32,
    /// Where they go in the Falcon (version 3).
    pub imem_base: u32,
    pub dmem_base: u32,
    /// The application interface table, in the data.
    pub interface: u32,
    /// Version 3 only: the signatures in the ROM, how many, the fuse
    /// versions they are for, where the chosen one goes in the data, and
    /// the engine and microcode numbers that name the fuse.
    pub signatures: u32,
    pub signature_count: u8,
    pub fuse_versions: u16,
    pub signature_at: u32,
    pub engine: u16,
    pub ucode: u8,
}

/// Bytes of one signature (RSA 3072).
pub const SIGNATURE_SIZE: u32 = 384;

impl<'a> Vbios<'a> {
    pub fn parse(rom: &'a [u8]) -> Result<Vbios<'a>> {
        let mut rd = |at: u32, n: u32| -> Result<u32> {
            Ok(match n {
                1 => rd8(rom, at as usize)?.into(),
                2 => rd16(rom, at as usize)?.into(),
                _ => rd32(rom, at as usize)?,
            })
        };
        if rom.len() > PROM_SIZE as usize {
            return Err(Error::BadLayout);
        }
        if !image_signature(rd(0, 2)? as u16) {
            return Err(Error::BadMagic);
        }
        let (mut first, mut second, mut images, mut at) = (0, 0, 0, 0);
        loop {
            let i = image(at, &mut rd)?;
            if images == 0 {
                first = i.size;
            } else if i.kind == 0xe0 && second == 0 {
                second = at;
            }
            images += 1;
            at += i.size;
            if i.last || i.size == 0 || at as usize >= rom.len() {
                break;
            }
        }
        let bit = rom.windows(5).position(|w| w == b"\xff\xb8BIT").ok_or(Error::NotFound)?;
        Ok(Vbios { rom, first, second, bit, images })
    }

    /// An address in the tables as an offset in the ROM.
    fn place(&self, a: u32) -> Result<u32> {
        if a >= self.first && self.second != 0 {
            (a - self.first).checked_add(self.second).ok_or(Error::Truncated)
        } else {
            Ok(a)
        }
    }

    /// The data of BIT entry `id`: (version, offset, length).
    fn entry(&self, id: u8) -> Result<(u8, u32, u16)> {
        let size = rd8(self.rom, self.bit + 9)? as usize;
        if size < 6 {
            return Err(Error::Unsupported);
        }
        for i in 0..rd8(self.rom, self.bit + 10)? as usize {
            let e = self.bit + 12 + i * size;
            if rd8(self.rom, e)? == id {
                let at = self.place(rd16(self.rom, e + 4)?.into())?;
                return Ok((rd8(self.rom, e + 1)?, at, rd16(self.rom, e + 2)?));
            }
        }
        Err(Error::NotFound)
    }

    /// The version as NVIDIA's tools write it: 95.04.31.00.f1.
    pub fn version(&self) -> Result<[u8; 5]> {
        let (_, at, len) = self.entry(b'i')?;
        if len < 5 {
            return Err(Error::Truncated);
        }
        let b = |n: usize| rd8(self.rom, at as usize + n);
        Ok([b(3)?, b(2)?, b(1)?, b(0)?, b(4)?])
    }

    /// FWSEC, the production one, with a descriptor of version `want`.
    pub fn fwsec(&self, want: u8) -> Result<Fwsec> {
        let (version, at, len) = self.entry(b'p')?;
        if version != 2 || len < 4 {
            return Err(Error::Unsupported);
        }
        let table = self.place(rd32(self.rom, at as usize)?)? as usize;
        let header = rd8(self.rom, table.checked_add(1).ok_or(Error::Truncated)?)? as usize;
        let size = rd8(self.rom, table + 2)? as usize;
        let count = rd8(self.rom, table + 3)? as usize;
        if size < 6 {
            return Err(Error::Unsupported);
        }
        for i in 0..count {
            let e = table + header + i * size;
            if !matches!(rd8(self.rom, e)?, 0x05 | 0x85) {
                continue;
            }
            let desc = self.place(rd32(self.rom, e + 2)?)?;
            // An entry of another version is for another boot path.
            let Ok(head) = rd32(self.rom, desc as usize) else { continue };
            if head & 1 != 0 && (head >> 8) as u8 == want {
                return self.descriptor(desc, head);
            }
        }
        Err(Error::NotFound)
    }

    fn descriptor(&self, desc: u32, head: u32) -> Result<Fwsec> {
        let size = head >> 16;
        let d = |off: usize| rd32(self.rom, desc as usize + off);
        let mut f = match (head >> 8) as u8 {
            2 if size >= 60 => {
                let imem = d(24)?;
                // The data has a place of its own; the boot path of
                // Turing, which needs the rest, is not written yet.
                if d(40)? < imem {
                    return Err(Error::BadLayout);
                }
                Fwsec {
                    version: 2,
                    desc,
                    image: 0,
                    imem,
                    dmem: d(48)?,
                    imem_base: 0,
                    dmem_base: 0,
                    interface: d(16)?,
                    signatures: 0,
                    signature_count: 0,
                    fuse_versions: 0,
                    signature_at: 0,
                    engine: 0,
                    ucode: 0,
                }
            }
            3 if size >= 44 => Fwsec {
                version: 3,
                desc,
                image: 0,
                imem: d(20)?,
                dmem: d(32)?,
                imem_base: d(16)?,
                dmem_base: d(28)?,
                interface: d(12)?,
                signatures: desc + 44,
                signature_count: rd8(self.rom, desc as usize + 39)?,
                fuse_versions: rd16(self.rom, desc as usize + 40)?,
                signature_at: d(8)?,
                engine: rd16(self.rom, desc as usize + 36)?,
                ucode: rd8(self.rom, desc as usize + 38)?,
            },
            _ => return Err(Error::Unsupported),
        };
        f.image = desc + size;
        let end = |at: u32, len: u64| u64::from(at) + len;
        let rom = self.rom.len() as u64;
        if f.imem == 0 || f.imem & 0xff != 0 || f.dmem == 0 || f.interface >= f.dmem {
            return Err(Error::BadLayout);
        }
        if end(f.image, u64::from(f.imem) + u64::from(f.dmem)) > rom {
            return Err(Error::Truncated);
        }
        if f.version == 3 {
            let sigs = u64::from(f.signature_count) * u64::from(SIGNATURE_SIZE);
            if sigs == 0 || end(f.signature_at, SIGNATURE_SIZE.into()) > u64::from(f.dmem) {
                return Err(Error::BadLayout);
            }
            if end(f.signatures, sigs) > end(f.image, 0) {
                return Err(Error::BadLayout);
            }
        }
        Ok(f)
    }
}

impl Fwsec {
    /// The register with the fuse version that picks the signature.
    pub fn fuse_register(&self) -> Result<u32> {
        // FWSEC runs on the GSP.
        if self.version != 3 || self.engine & 0x400 == 0 {
            return Err(Error::Unsupported);
        }
        let n = u32::from(self.ucode).checked_sub(1).filter(|n| *n < 16).ok_or(Error::BadLayout)?;
        Ok(0x82_41c0 + n * 4)
    }

    /// Which signature is for a card whose fuse register reads `fuse`: the
    /// versions present are a bit set, the signatures in its order.
    pub fn signature_index(&self, fuse: u32) -> Result<u32> {
        let version = 32 - fuse.leading_zeros();
        let set = u32::from(self.fuse_versions);
        if version >= 16 || set >> version & 1 == 0 {
            return Err(Error::NotFound);
        }
        let i = (set & ((1 << version) - 1)).count_ones();
        if i < self.signature_count.into() { Ok(i) } else { Err(Error::NotFound) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testrom::*;

    #[test]
    fn whole_chain() {
        let p = prom(3);
        let rom = read(|a| dword(&p, a)).unwrap();
        assert_eq!(rom[..], p[BASE..BASE + rom.len()]);
        let v = Vbios::parse(&rom).unwrap();
        assert_eq!(v.images, 3);
        assert_eq!(v.version(), Ok([0x95, 0x04, 0x04, 0x31, 0xf1]));
        let f = v.fwsec(3).unwrap();
        assert_eq!((f.imem, f.dmem, f.interface, f.ucode), (IMEM, DMEM, 0x40, 9));
        assert_eq!(f.image, f.desc + 44 + 2 * SIGNATURE_SIZE);
        assert_eq!(f.fuse_register(), Ok(0x82_41e0));
        assert_eq!(v.fwsec(2), Err(Error::NotFound));
        // Fuse 0b1 is version 1, 0b111 version 3; there is none for 2.
        assert_eq!(f.signature_index(1), Ok(0));
        assert_eq!(f.signature_index(7), Ok(1));
        assert_eq!(f.signature_index(3), Err(Error::NotFound));
        assert_eq!(f.signature_index(u32::MAX), Err(Error::NotFound));
    }

    #[test]
    fn turing_descriptor() {
        let p = prom(2);
        let rom = read(|a| dword(&p, a)).unwrap();
        let f = Vbios::parse(&rom).unwrap().fwsec(2).unwrap();
        assert_eq!((f.version, f.imem, f.dmem), (2, IMEM, DMEM));
        assert_eq!(f.fuse_register(), Err(Error::Unsupported));
    }

    #[test]
    fn no_flash() {
        assert_eq!(read(|_| u32::MAX), Err(Error::BadMagic));
        assert_eq!(read(|_| 0), Err(Error::BadMagic));
        assert_eq!(read(|_| 0xbadf_5040), Err(Error::BadMagic));
    }

    /// Damaged flash ends in an error or a wrong answer, never a panic or
    /// an endless loop.
    #[test]
    fn damage() {
        let good = prom(3);
        let mut x = 0x2545_f491_4f6c_dd1du64;
        let mut next = |n: usize| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            (x >> 16) as usize % n
        };
        let mut p = good.clone();
        for _ in 0..20_000 {
            let mut undo = Vec::new();
            for _ in 0..1 + next(3) {
                // The header, or the images' first 0x600 bytes each.
                let at = match next(5) {
                    0 => next(12),
                    1 => 0x1000 + next(0x1010),
                    n => BASE + [0, 0x2000, 0x3000][n - 2] + next(0x600),
                };
                undo.push(at);
                p[at] = [0, 0xff, 0x80, next(256) as u8][next(4)];
            }
            if let Ok(rom) = read(|a| dword(&p, a)) {
                if let Ok(v) = Vbios::parse(&rom) {
                    let _ = v.version();
                    if let Ok(f) = v.fwsec(3) {
                        let _ = (f.fuse_register(), f.signature_index(1));
                        assert!((f.image + f.imem + f.dmem) as usize <= rom.len());
                    }
                }
            }
            for at in undo {
                p[at] = good[at];
            }
        }
    }
}
