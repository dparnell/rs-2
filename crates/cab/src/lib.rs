//! Microsoft cabinet files: the header, folders and files, and their data
//! decompressed in pieces (stored, MSZIP, LZX). Reads through [`Source`],
//! so a cabinet of hundreds of megabytes needs only its blocks in memory.
//! Cabinets of a set (files that go on in the next cabinet) are not read.

#![cfg_attr(not(test), no_std)]

extern crate alloc;

pub mod lzx;

use alloc::collections::VecDeque;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

/// Where a cabinet's bytes are.
pub trait Source {
    /// Fill `buf` from `off`; false if the cabinet is shorter.
    fn read_at(&mut self, off: u64, buf: &mut [u8]) -> bool;
}

impl Source for &[u8] {
    fn read_at(&mut self, off: u64, buf: &mut [u8]) -> bool {
        let off = off as usize;
        match self.get(off..off + buf.len()) {
            Some(s) => {
                buf.copy_from_slice(s);
                true
            }
            None => false,
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum Error<E> {
    /// Not a cabinet, or cut short.
    NotCabinet,
    /// The data does not decompress.
    Damaged,
    /// Quantum, or a file that goes on in another cabinet.
    Unsupported,
    /// What the receiver of the data said.
    Sink(E),
}

#[derive(Debug, Clone)]
pub struct File {
    /// The name as stored: the code page's bytes, or UTF-8 if `utf8`.
    pub name: Vec<u8>,
    pub utf8: bool,
    pub size: u32,
    /// Where the file starts in its folder's data.
    pub offset: u32,
    pub folder: u16,
    /// MS-DOS date and time.
    pub date: u16,
    pub time: u16,
    pub attribs: u16,
}

impl File {
    /// The name, the code page read as Latin-1.
    pub fn name(&self) -> String {
        if self.utf8 {
            String::from_utf8_lossy(&self.name).into_owned()
        } else {
            self.name.iter().map(|&b| b as char).collect()
        }
    }
}

#[derive(Debug, Clone)]
pub struct Folder {
    pub data_offset: u32,
    pub blocks: u16,
    pub compression: u16,
}

#[derive(Debug, Clone)]
pub struct Cabinet {
    pub size: u32,
    pub set_id: u16,
    pub index: u16,
    pub folders: Vec<Folder>,
    pub files: Vec<File>,
    data_reserve: u8,
    pub next_cabinet: Option<Vec<u8>>,
}

fn u16_at(b: &[u8], o: usize) -> u16 {
    u16::from_le_bytes([b[o], b[o + 1]])
}
fn u32_at(b: &[u8], o: usize) -> u32 {
    u32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]])
}

/// A NUL-ended string from `off`.
fn read_str(src: &mut dyn Source, off: &mut u64) -> Option<Vec<u8>> {
    let mut v = Vec::new();
    loop {
        let mut c = [0u8];
        if !src.read_at(*off, &mut c) {
            return None;
        }
        *off += 1;
        if c[0] == 0 {
            return Some(v);
        }
        v.push(c[0]);
        if v.len() > 1024 {
            return None;
        }
    }
}

impl Cabinet {
    pub fn open<E>(src: &mut dyn Source) -> Result<Cabinet, Error<E>> {
        let bad = || Error::NotCabinet;
        let mut h = [0u8; 36];
        if !src.read_at(0, &mut h) || &h[0..4] != b"MSCF" {
            return Err(bad());
        }
        let size = u32_at(&h, 8);
        let files_off = u32_at(&h, 16) as u64;
        let nfolders = u16_at(&h, 26) as usize;
        let nfiles = u16_at(&h, 28) as usize;
        let flags = u16_at(&h, 30);
        let mut off = 36u64;
        let (mut folder_reserve, mut data_reserve) = (0u8, 0u8);
        if flags & 4 != 0 {
            let mut r = [0u8; 4];
            if !src.read_at(off, &mut r) {
                return Err(bad());
            }
            folder_reserve = r[2];
            data_reserve = r[3];
            off += 4 + u16_at(&r, 0) as u64;
        }
        if flags & 1 != 0 {
            read_str(src, &mut off).ok_or_else(bad)?;
            read_str(src, &mut off).ok_or_else(bad)?;
        }
        let mut next_cabinet = None;
        if flags & 2 != 0 {
            next_cabinet = Some(read_str(src, &mut off).ok_or_else(bad)?);
            read_str(src, &mut off).ok_or_else(bad)?;
        }
        let mut folders = Vec::with_capacity(nfolders);
        for _ in 0..nfolders {
            let mut f = [0u8; 8];
            if !src.read_at(off, &mut f) {
                return Err(bad());
            }
            folders.push(Folder { data_offset: u32_at(&f, 0), blocks: u16_at(&f, 4), compression: u16_at(&f, 6) });
            off += 8 + folder_reserve as u64;
        }
        let mut files = Vec::with_capacity(nfiles);
        let mut off = files_off;
        for _ in 0..nfiles {
            let mut f = [0u8; 16];
            if !src.read_at(off, &mut f) {
                return Err(bad());
            }
            off += 16;
            let name = read_str(src, &mut off).ok_or_else(bad)?;
            let attribs = u16_at(&f, 14);
            files.push(File {
                name,
                utf8: attribs & 0x80 != 0,
                size: u32_at(&f, 0),
                offset: u32_at(&f, 4),
                folder: u16_at(&f, 8),
                date: u16_at(&f, 10),
                time: u16_at(&f, 12),
                attribs,
            });
        }
        Ok(Cabinet { size, set_id: u16_at(&h, 32), index: u16_at(&h, 34), folders, files, data_reserve, next_cabinet })
    }

    /// The data blocks of a folder: (offset of the compressed bytes,
    /// their size, the uncompressed size).
    fn blocks<E>(&self, src: &mut dyn Source, folder: usize) -> Result<Vec<(u64, u16, u16)>, Error<E>> {
        let f = self.folders.get(folder).ok_or(Error::NotCabinet)?;
        let mut v = Vec::with_capacity(f.blocks as usize);
        let mut off = f.data_offset as u64;
        for _ in 0..f.blocks {
            let mut h = [0u8; 8];
            if !src.read_at(off, &mut h) {
                return Err(Error::NotCabinet);
            }
            let data = off + 8 + self.data_reserve as u64;
            let cb = u16_at(&h, 4);
            v.push((data, cb, u16_at(&h, 6)));
            off = data + cb as u64;
        }
        Ok(v)
    }

    /// A folder's data, handed to `sink` in order, in pieces (a data
    /// block's, 32 KB at most).
    pub fn extract_folder<E>(&self, src: &mut dyn Source, folder: usize, sink: &mut dyn FnMut(&[u8]) -> Result<(), E>) -> Result<(), Error<E>> {
        let blocks = self.blocks(src, folder)?;
        let kind = self.folders[folder].compression;
        let mut out: Vec<u8> = Vec::new();
        match kind & 0xf {
            0 => {
                for &(off, cb, _) in &blocks {
                    out.resize(cb as usize, 0);
                    if !src.read_at(off, &mut out) {
                        return Err(Error::NotCabinet);
                    }
                    sink(&out).map_err(Error::Sink)?;
                }
            }
            1 => {
                // MSZIP: each block "CK" and deflate data, going on from
                // the previous block's 32 KB.
                let mut dict: Vec<u8> = Vec::new();
                let mut inb: Vec<u8> = Vec::new();
                for &(off, cb, ucb) in &blocks {
                    inb.resize(cb as usize, 0);
                    if !src.read_at(off, &mut inb) || cb < 2 || &inb[..2] != b"CK" {
                        return Err(Error::Damaged);
                    }
                    out.clear();
                    inflate::inflate_dict::<()>(&dict, &inb[2..], &mut |d| {
                        out.extend_from_slice(d);
                        Ok(())
                    })
                    .map_err(|_| Error::Damaged)?;
                    if out.len() != ucb as usize {
                        return Err(Error::Damaged);
                    }
                    sink(&out).map_err(Error::Sink)?;
                    core::mem::swap(&mut dict, &mut out);
                }
            }
            3 => {
                let mut l = lzx::Lzx::new(((kind >> 8) & 0x1f) as u32).ok_or(Error::Unsupported)?;
                struct In<'a> {
                    src: &'a mut dyn Source,
                    blocks: &'a [(u64, u16, u16)],
                    next: usize,
                    bad: bool,
                }
                impl lzx::Input for In<'_> {
                    fn more(&mut self, buf: &mut Vec<u8>) -> bool {
                        let Some(&(off, cb, _)) = self.blocks.get(self.next) else { return false };
                        self.next += 1;
                        let at = buf.len();
                        buf.resize(at + cb as usize, 0);
                        if !self.src.read_at(off, &mut buf[at..]) {
                            self.bad = true;
                            return false;
                        }
                        true
                    }
                }
                let mut input = In { src, blocks: &blocks, next: 0, bad: false };
                let (mut carry, mut pos) = (Vec::new(), 0usize);
                for &(_, _, ucb) in &blocks {
                    l.frame(&mut input, &mut carry, &mut pos, ucb as usize, &mut out).map_err(|_| Error::Damaged)?;
                    sink(&out).map_err(Error::Sink)?;
                }
                if input.bad {
                    return Err(Error::NotCabinet);
                }
            }
            _ => return Err(Error::Unsupported),
        }
        Ok(())
    }

    /// Every file's data, in pieces: `sink(file index, piece)`, the files
    /// of a folder in the order of their offsets, each whole before the
    /// next. A file of size 0 gets one empty piece. Files may share data
    /// (Microsoft's cabinets keep equal files once): what a file has in
    /// common with one that is not done yet waits in memory.
    pub fn extract<E>(&self, src: &mut dyn Source, sink: &mut dyn FnMut(usize, &[u8]) -> Result<(), E>) -> Result<(), Error<E>> {
        for folder in 0..self.folders.len() {
            let mut list: Vec<usize> = (0..self.files.len()).filter(|&i| self.files[i].folder as usize == folder).collect();
            if list.is_empty() {
                continue;
            }
            list.sort_by_key(|&i| self.files[i].offset);
            let files = &self.files;
            let span = |i: usize| (files[i].offset as u64, files[i].offset as u64 + files[i].size as u64);
            let mut at = 0u64;
            let mut next = 0;
            // The files begun and not finished: the first's data goes
            // straight out, the others' is kept.
            let mut open: VecDeque<(usize, Vec<u8>)> = VecDeque::new();
            let mut emit = |data: &[u8]| -> Result<(), E> {
                let end = at + data.len() as u64;
                while next < list.len() && (span(list[next]).0 < end || files[list[next]].size == 0 && span(list[next]).0 <= end) {
                    open.push_back((list[next], vec![]));
                    next += 1;
                }
                for (k, (i, kept)) in open.iter_mut().enumerate() {
                    let (fs, fe) = span(*i);
                    let (s, e) = (fs.max(at), fe.min(end));
                    if s < e {
                        let d = &data[(s - at) as usize..(e - at) as usize];
                        if k == 0 {
                            sink(*i, d)?;
                        } else {
                            kept.extend_from_slice(d);
                        }
                    }
                }
                at = end;
                while let Some(&(i, _)) = open.front()
                    && span(i).1 <= end
                {
                    if files[i].size == 0 {
                        sink(i, &[])?;
                    }
                    open.pop_front();
                    if let Some((i, kept)) = open.front_mut()
                        && !kept.is_empty()
                    {
                        sink(*i, &core::mem::take(kept))?;
                    }
                }
                Ok(())
            };
            self.extract_folder(src, folder, &mut |d| emit(d))?;
            emit(&[]).map_err(Error::Sink)?;
        }
        Ok(())
    }

    /// One file's data, whole (for small files).
    pub fn read_file<E>(&self, src: &mut dyn Source, index: usize) -> Result<Vec<u8>, Error<()>> {
        let f = self.files.get(index).ok_or(Error::NotCabinet)?;
        let mut v = vec![];
        v.reserve(f.size as usize);
        let (s, e) = (f.offset as u64, f.offset as u64 + f.size as u64);
        let mut at = 0u64;
        let r = self.extract_folder::<()>(src, f.folder as usize, &mut |d| {
            let end = at + d.len() as u64;
            if end > s && at < e {
                let a = s.max(at) - at;
                let b = e.min(end) - at;
                v.extend_from_slice(&d[a as usize..b as usize]);
            }
            at = end;
            if at >= e { Err(()) } else { Ok(()) }
        });
        match r {
            Ok(()) | Err(Error::Sink(())) if v.len() == f.size as usize => Ok(v),
            Ok(()) | Err(Error::Sink(())) => Err(Error::Damaged),
            Err(e) => Err(match e {
                Error::NotCabinet => Error::NotCabinet,
                Error::Unsupported => Error::Unsupported,
                _ => Error::Damaged,
            }),
        }
    }
}

#[cfg(test)]
mod tests;
