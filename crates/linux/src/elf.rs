//! ELF64 program headers, as execve needs them.

use alloc::vec::Vec;

use crate::errno::*;

pub const PF_X: u32 = 1;
pub const PF_W: u32 = 2;
pub const PF_R: u32 = 4;

pub const EHDR: usize = 64;
pub const PHDR: usize = 56;

/// A PT_LOAD segment.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Segment {
    pub flags: u32,
    pub offset: u64,
    pub vaddr: u64,
    pub filesz: u64,
    pub memsz: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Elf {
    /// Position-independent (ET_DYN): loaded where there is room.
    pub dynamic: bool,
    pub entry: u64,
    pub phoff: u64,
    pub phnum: u16,
    pub segments: Vec<Segment>,
    /// The program interpreter's place in the file (PT_INTERP).
    pub interp: Option<(u64, u64)>,
    /// The program headers' address, relative to the load address.
    pub phdr: Option<u64>,
}

/// The highest address a program may use.
pub const TOP: u64 = 0x7fff_ffff_f000;

fn u16_at(d: &[u8], o: usize) -> Option<u16> {
    Some(u16::from_le_bytes(d.get(o..o + 2)?.try_into().ok()?))
}
fn u32_at(d: &[u8], o: usize) -> Option<u32> {
    Some(u32::from_le_bytes(d.get(o..o + 4)?.try_into().ok()?))
}
fn u64_at(d: &[u8], o: usize) -> Option<u64> {
    Some(u64::from_le_bytes(d.get(o..o + 8)?.try_into().ok()?))
}

impl Elf {
    /// Where the program headers are: (offset, bytes), from the file's
    /// first [`EHDR`] bytes.
    pub fn table(head: &[u8]) -> Result<(u64, usize), Errno> {
        let bad = ENOEXEC;
        if head.get(..4) != Some(b"\x7fELF") || head.get(4) != Some(&2) || head.get(5) != Some(&1) {
            return Err(bad);
        }
        // x86-64, with program headers of the size known here.
        if u16_at(head, 18) != Some(62) || u16_at(head, 54) != Some(PHDR as u16) {
            return Err(bad);
        }
        let n = u16_at(head, 56).ok_or(bad)? as usize;
        if n == 0 || n > 128 {
            return Err(bad);
        }
        Ok((u64_at(head, 32).ok_or(bad)?, n * PHDR))
    }

    /// `head`: the file's first [`EHDR`] bytes, `ph` what [`Elf::table`]
    /// said to read.
    pub fn parse(head: &[u8], ph: &[u8]) -> Result<Elf, Errno> {
        let bad = ENOEXEC;
        let (phoff, len) = Elf::table(head)?;
        if ph.len() < len {
            return Err(bad);
        }
        let ty = u16_at(head, 16).ok_or(bad)?;
        if ty != 2 && ty != 3 {
            return Err(bad);
        }
        let mut e = Elf {
            dynamic: ty == 3,
            entry: u64_at(head, 24).ok_or(bad)?,
            phoff,
            phnum: (len / PHDR) as u16,
            segments: Vec::new(),
            interp: None,
            phdr: None,
        };
        let mut end = 0;
        for p in ph[..len].chunks_exact(PHDR) {
            let f = |o| u64_at(p, o).ok_or(bad);
            let (kind, flags) = (u32_at(p, 0).ok_or(bad)?, u32_at(p, 4).ok_or(bad)?);
            let (offset, vaddr, filesz, memsz) = (f(8)?, f(16)?, f(32)?, f(40)?);
            match kind {
                1 if memsz != 0 => {
                    let top = vaddr.checked_add(memsz).ok_or(bad)?;
                    // In order, apart, and file and memory at the same
                    // place in a page (they are mapped).
                    if filesz > memsz || top > TOP || vaddr & 0xfff != offset & 0xfff || vaddr < end || offset.checked_add(filesz).is_none() {
                        return Err(bad);
                    }
                    end = top;
                    if phoff >= offset && phoff + len as u64 <= offset + filesz {
                        e.phdr = Some(phoff - offset + vaddr);
                    }
                    e.segments.push(Segment { flags, offset, vaddr, filesz, memsz });
                }
                3 => e.interp = Some((offset, filesz)),
                _ => {}
            }
        }
        if e.segments.is_empty() {
            return Err(bad);
        }
        Ok(e)
    }

    /// The pages it takes: (first address, end), page-aligned.
    pub fn span(&self) -> (u64, u64) {
        let lo = self.segments[0].vaddr & !0xfff;
        let l = self.segments[self.segments.len() - 1];
        (lo, (l.vaddr + l.memsz).next_multiple_of(4096))
    }
}

/// A script's interpreter line: (`#!`'s program, its one argument).
pub fn shebang(head: &[u8]) -> Option<(&[u8], Option<&[u8]>)> {
    let line = head.strip_prefix(b"#!")?;
    let line = line.split(|&b| b == b'\n').next()?.trim_ascii();
    let n = line.iter().position(|b| b.is_ascii_whitespace()).unwrap_or(line.len());
    let arg = line[n..].trim_ascii();
    (n > 0).then_some((&line[..n], (!arg.is_empty()).then_some(arg)))
}
