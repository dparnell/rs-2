//! A made-up flash image for tests, with the structures of an Ada card's:
//! an "NVGI" header, a PC BIOS image with the BIT, a UEFI image and
//! NVIDIA's own with FWSEC. No byte of it is from a real card.

use alloc::vec;
use alloc::vec::Vec;

pub const BASE: usize = 0x9400;
const PC: usize = 0x2000;
const UEFI: usize = 0x1000;
pub const IMEM: u32 = 0x600;
pub const DMEM: u32 = 0x480;
/// In the data: FWSEC's mapper and its command buffer.
pub const MAPPER: u32 = 0x300;
pub const BUFFER: u32 = 0x380;
pub const SIGNATURES: u8 = 2;
/// Signatures for fuse versions 1 and 3.
pub const FUSE_VERSIONS: u16 = 0b1010;

fn put(b: &mut [u8], at: usize, v: &[u8]) {
    b[at..at + v.len()].copy_from_slice(v);
}

fn header(b: &mut [u8], at: usize, len: usize, kind: u8, last: bool) {
    put(b, at, &[0x55, 0xaa]);
    put(b, at + 0x18, &0x40u16.to_le_bytes());
    let p = at + 0x40;
    put(b, p, b"PCIR");
    put(b, p + 0xa, &0x18u16.to_le_bytes());
    // The PCI length is not the real one; NPDE's is.
    put(b, p + 0x10, &1u16.to_le_bytes());
    b[p + 0x14] = kind;
    b[p + 0x15] = 0x80;
    let n = (p + 0x18 + 0xf) & !0xf;
    put(b, n, b"NPDE");
    put(b, n + 4, &0x101u16.to_le_bytes());
    put(b, n + 6, &0xcu16.to_le_bytes());
    put(b, n + 8, &((len / 512) as u16).to_le_bytes());
    b[n + 0xa] = (last as u8) << 7;
}

/// The PROM window of a card, with FWSEC's descriptor of `version`.
pub fn prom(version: u8) -> Vec<u8> {
    let mut b = vec![0xffu8; 0x10_0000];
    b[..BASE].fill(0);
    // Version 3 of the header names a directory.
    put(&mut b, 0, b"NVGI");
    b[5] = 3;
    put(&mut b, 8, &0x100u32.to_le_bytes());
    put(&mut b, 0x100, &0x1000u32.to_le_bytes());
    put(&mut b, 0x2000, b"RFRD");
    put(&mut b, 0x2008, &(BASE as u32).to_le_bytes());

    let nv = PC + UEFI;
    let desc_len = if version == 3 { 44 + SIGNATURES as usize * 384 } else { 60 };
    let nv_len = (0x200 + desc_len + (IMEM + DMEM) as usize + 0x1ff) & !0x1ff;
    let rom = &mut b[BASE..BASE + nv + nv_len];
    rom.fill(0);
    header(rom, 0, PC, 0, false);
    header(rom, PC, UEFI, 3, false);
    header(rom, nv, nv_len, 0xe0, true);

    // Table addresses past the first image go on in NVIDIA's.
    let far = |at: usize| (at - nv + PC) as u32;
    put(rom, 0x200, b"\xff\xb8BIT\0");
    rom[0x209] = 6;
    rom[0x20a] = 2;
    put(rom, 0x20c, &[b'i', 2, 8, 0, 0x00, 0x03]);
    put(rom, 0x212, &[b'p', 2, 4, 0, 0x10, 0x03]);
    put(rom, 0x300, &[0x31, 0x04, 0x04, 0x95, 0xf1]);
    put(rom, 0x303, &[0x95]);
    let table = nv + 0x100;
    put(rom, 0x310, &far(table).to_le_bytes());
    put(rom, table, &[1, 6, 6, 3]);
    let desc = nv + 0x200;
    // Another microcode, FWSEC of a version nobody has, FWSEC.
    put(rom, table + 6, &[0x04, 0]);
    put(rom, table + 12, &[0x85, 0]);
    put(rom, table + 14, &far(nv + 0x1c0).to_le_bytes());
    put(rom, nv + 0x1c0, &(60u32 << 16 | 9 << 8 | 1).to_le_bytes());
    put(rom, table + 18, &[0x85, 0]);
    put(rom, table + 20, &far(desc).to_le_bytes());
    put(rom, desc, &((desc_len as u32) << 16 | u32::from(version) << 8 | 1).to_le_bytes());
    // The interface table in the data: something else, then the mapper,
    // whose command buffer is after it.
    let data = desc + desc_len + IMEM as usize;
    put(rom, data + 0x40, &[1, 4, 8, 2, 1, 0, 0, 0, 0, 0, 0, 0, 4, 0, 0, 0]);
    put(rom, data + 0x50, &MAPPER.to_le_bytes());
    put(rom, data + MAPPER as usize, b"DMAP");
    put(rom, data + MAPPER as usize + 8, &BUFFER.to_le_bytes());
    if version == 3 {
        (0..SIGNATURES as usize).for_each(|i| rom[desc + 44 + i * 384..][..384].fill(0xa1 + i as u8));
    }
    let mut d = |off: usize, v: u32| put(rom, desc + off, &v.to_le_bytes());
    if version == 3 {
        d(8, 0x80); // the signature's place in the data
        d(12, 0x40);
        d(20, IMEM);
        d(32, DMEM);
        put(rom, desc + 36, &0x400u16.to_le_bytes());
        rom[desc + 38] = 9;
        rom[desc + 39] = SIGNATURES;
        put(rom, desc + 40, &FUSE_VERSIONS.to_le_bytes());
    } else {
        d(16, 0x40);
        d(24, IMEM);
        d(40, IMEM);
        d(48, DMEM);
    }
    b
}

pub fn dword(prom: &[u8], at: u32) -> u32 {
    crate::rd32(prom, at as usize).unwrap()
}
