//! NVIDIA's firmware files as linux-firmware has them (release 570.144):
//! `gsp` (GSP-RM, an ELF file of named sections), `fmc` (what the FSP
//! starts on Blackwell, the same) and `bootloader` (nouveau's header, a
//! descriptor, the image).

use alloc::vec::Vec;

use crate::{rd16, rd32, Error, Result};

pub const PAGE: usize = 4096;

fn rd64(b: &[u8], at: usize) -> Result<u64> {
    Ok(u64::from(rd32(b, at)?) | u64::from(rd32(b, at.checked_add(4).ok_or(Error::Truncated)?)?) << 32)
}

fn part(b: &[u8], at: u64, len: u64) -> Result<&[u8]> {
    let at = usize::try_from(at).map_err(|_| Error::Truncated)?;
    let len = usize::try_from(len).map_err(|_| Error::Truncated)?;
    b.get(at..).and_then(|s| s.get(..len)).ok_or(Error::Truncated)
}

/// The section `name` of an ELF file, 32 or 64 bits.
pub fn section<'a>(elf: &'a [u8], name: &str) -> Result<&'a [u8]> {
    if elf.get(..4) != Some(b"\x7fELF") {
        return Err(Error::BadMagic);
    }
    let wide = match elf.get(4) {
        Some(1) => false,
        Some(2) => true,
        _ => return Err(Error::Unsupported),
    };
    let (table, at) = if wide { (rd64(elf, 40)?, 58) } else { (rd32(elf, 32)?.into(), 46) };
    let (size, count, names) = (rd16(elf, at)?, rd16(elf, at + 2)?, rd16(elf, at + 4)?);
    // (name, offset, size) of section `i`.
    let header = |i: u16| -> Result<(u32, u64, u64)> {
        let h = part(elf, table.checked_add(u64::from(i) * u64::from(size)).ok_or(Error::Truncated)?, size.into())?;
        Ok(if wide { (rd32(h, 0)?, rd64(h, 24)?, rd64(h, 32)?) } else { (rd32(h, 0)?, rd32(h, 16)?.into(), rd32(h, 20)?.into()) })
    };
    let (_, at, len) = header(names)?;
    let strings = part(elf, at, len)?;
    for i in 0..count {
        let (n, at, len) = header(i)?;
        let Some(s) = strings.get(n as usize..) else { continue };
        if s.strip_prefix(name.as_bytes()).is_some_and(|r| r.first() == Some(&0)) {
            return part(elf, at, len);
        }
    }
    Err(Error::NotFound)
}

/// The `bootloader` file: GSP-RM's own boot loader on the GSP.
#[derive(Clone, Copy, Debug)]
pub struct Bootloader<'a> {
    pub image: &'a [u8],
    pub code: u32,
    pub data: u32,
    pub manifest: u32,
    pub version: u32,
}

pub fn bootloader(b: &[u8]) -> Result<Bootloader<'_>> {
    if rd32(b, 0)? != 0x10de {
        return Err(Error::BadMagic);
    }
    let desc = rd32(b, 12)? as usize;
    let image = part(b, rd32(b, 16)?.into(), rd32(b, 20)?.into())?;
    let d = |i: usize| rd32(b, desc.checked_add(i * 4).ok_or(Error::Truncated)?);
    let r = Bootloader { image, version: d(7)?, manifest: d(8)?, data: d(10)?, code: d(12)? };
    if [r.code, r.data, r.manifest].iter().any(|&o| o as usize >= image.len()) {
        return Err(Error::BadLayout);
    }
    Ok(r)
}

/// The FSP's image with what proves it is NVIDIA's.
#[derive(Clone, Copy, Debug)]
pub struct Fmc<'a> {
    pub image: &'a [u8],
    pub hash: &'a [u8],
    pub signature: &'a [u8],
    pub key: &'a [u8],
}

pub fn fmc(elf: &[u8]) -> Result<Fmc<'_>> {
    let f = Fmc {
        image: section(elf, "image")?,
        hash: section(elf, "hash")?,
        signature: section(elf, "signature")?,
        key: section(elf, "publickey")?,
    };
    // Blackwell's sizes (Hopper's keys are 384 bytes).
    if f.hash.len() != 48 || f.signature.len() != 96 || f.key.len() != 97 || f.image.is_empty() {
        return Err(Error::BadLayout);
    }
    Ok(f)
}

/// The three levels of page lists GSP-RM's image is read through: page 0
/// lists the pages of the second level, those the third's, those the
/// image's. All of it as one block of pages; `table(i)` is where the i-th
/// of them will be, `data` where the image's pages are.
pub struct Radix3 {
    pub pages: usize,
    second: usize,
    third: usize,
}

const PER_PAGE: usize = PAGE / 8;

impl Radix3 {
    pub fn new(image_pages: usize) -> Result<Radix3> {
        if image_pages == 0 {
            return Err(Error::BadLayout);
        }
        let third = image_pages.div_ceil(PER_PAGE);
        let second = third.div_ceil(PER_PAGE);
        if second > PER_PAGE {
            return Err(Error::BadLayout);
        }
        Ok(Radix3 { pages: 1 + second + third, second, third })
    }

    pub fn fill(&self, table: impl Fn(usize) -> u64, data: &[u64]) -> Vec<u8> {
        let mut out = alloc::vec![0u8; self.pages * PAGE];
        let mut put = |page: usize, i: usize, v: u64| {
            let at = page * PAGE + i * 8;
            out[at..at + 8].copy_from_slice(&v.to_le_bytes());
        };
        (0..self.second).for_each(|i| put(0, i, table(1 + i)));
        (0..self.third).for_each(|i| put(1, i, table(1 + self.second + i)));
        data.iter().take(self.third * PER_PAGE).enumerate().for_each(|(i, &p)| put(1 + self.second, i, p));
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An ELF file with the sections given.
    pub fn elf(wide: bool, sections: &[(&str, &[u8])]) -> Vec<u8> {
        let mut f = alloc::vec![0u8; 64];
        f[..5].copy_from_slice(&[0x7f, b'E', b'L', b'F', 1 + u8::from(wide)]);
        let mut names = alloc::vec![0u8];
        let mut heads = alloc::vec![(0usize, 0usize, 0usize)];
        for (n, d) in sections {
            heads.push((names.len(), f.len(), d.len()));
            names.extend(n.bytes().chain([0]));
            f.extend(*d);
        }
        heads.push((names.len(), f.len(), names.len() + 5));
        names.extend(b"name\0");
        f.extend(&names);
        let table = f.len();
        for &(n, at, len) in &heads {
            let mut h = alloc::vec![0u8; if wide { 64 } else { 40 }];
            h[..4].copy_from_slice(&(n as u32).to_le_bytes());
            if wide {
                h[24..32].copy_from_slice(&(at as u64).to_le_bytes());
                h[32..40].copy_from_slice(&(len as u64).to_le_bytes());
            } else {
                h[16..20].copy_from_slice(&(at as u32).to_le_bytes());
                h[20..24].copy_from_slice(&(len as u32).to_le_bytes());
            }
            f.extend(h);
        }
        let (at, sizes) = if wide { (40, 58) } else { (32, 46) };
        f[at..at + 4].copy_from_slice(&(table as u32).to_le_bytes());
        for (i, v) in [if wide { 64u16 } else { 40 }, heads.len() as u16, heads.len() as u16 - 1].into_iter().enumerate() {
            f[sizes + i * 2..sizes + i * 2 + 2].copy_from_slice(&v.to_le_bytes());
        }
        f
    }

    #[test]
    fn sections() {
        for wide in [false, true] {
            let f = elf(wide, &[(".fw", b"abc"), (".fwimage", b"image"), ("x", b"")]);
            assert_eq!(section(&f, ".fwimage"), Ok(&b"image"[..]));
            assert_eq!(section(&f, ".fw"), Ok(&b"abc"[..]));
            assert_eq!(section(&f, "x"), Ok(&b""[..]));
            assert_eq!(section(&f, ".fwim"), Err(Error::NotFound));
            // Cut or damaged anywhere: an error or an answer, no panic.
            for i in 0..f.len() {
                let _ = section(&f[..i], ".fwimage");
                let mut g = f.clone();
                g[i] = 0xff;
                let _ = section(&g, ".fwimage");
            }
        }
        assert_eq!(section(b"MZ", "x"), Err(Error::BadMagic));
    }

    #[test]
    fn radix3() {
        // 1025 pages: 3 lists on the third level.
        let r = Radix3::new(1025).unwrap();
        assert_eq!(r.pages, 1 + 1 + 3);
        let data: Vec<u64> = (0..1025).map(|i| 0x100_0000 + i * 4096).collect();
        let t = r.fill(|i| 0x8000 + i as u64 * 4096, &data);
        let q = |page: usize, i: usize| u64::from_le_bytes(t[page * PAGE + i * 8..][..8].try_into().unwrap());
        assert_eq!((q(0, 0), q(0, 1)), (0x9000, 0));
        assert_eq!((q(1, 0), q(1, 2), q(1, 3)), (0xa000, 0xc000, 0));
        assert_eq!((q(2, 0), q(4, 0), q(4, 1)), (data[0], data[1024], 0));
        assert!(Radix3::new(0).is_err());
    }

    /// The real files, where the build machine has them.
    #[test]
    fn real_files() {
        extern crate std;
        let Some(dir) = std::env::var_os("RS2_NVIDIA_FW") else { return };
        let read = |n: &str| std::fs::read(std::path::Path::new(&dir).join(n)).unwrap();
        let gsp = read("gsp-570.144.bin");
        assert_eq!(section(&gsp, ".fwimage").unwrap().len(), 0x3c9_9000);
        assert_eq!(section(&gsp, ".fwversion").unwrap(), b"570.144\0");
        assert_eq!(section(&gsp, ".fwsignature_gb20x").unwrap().len(), 0x1000);
        let f = read("fmc-570.144.bin");
        assert_eq!(fmc(&f).unwrap().image.len(), 0x3_0a48);
        let b = read("bootloader-570.144.bin");
        let b = bootloader(&b).unwrap();
        assert_eq!((b.image.len(), b.manifest, b.data, b.code), (0x3_1000, 0, 0xa00, 0xb200));
    }
}
