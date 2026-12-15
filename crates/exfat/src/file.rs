//! File data: reading and writing through a file's cluster runs, the
//! valid data length (beyond it a file reads as zeros), growing and
//! truncating.

use alloc::vec;
use alloc::vec::Vec;

use crate::{attr, BlockDevice, Chain, Entry, Error, Result, Time, Volume};

/// Zeros written at once when a write starts past the valid data.
const ZERO_CHUNK: usize = 64 * 1024;

impl<D: BlockDevice> Volume<D> {
    /// Disk byte ranges (offset, length) holding bytes `off..off+len` of
    /// a chain.
    fn map(&mut self, ch: Chain, off: u64, len: u64) -> Result<Vec<(u64, u64)>> {
        let runs = self.chain_runs(ch)?;
        let cs = self.csize as u64;
        let mut out = Vec::new();
        let (mut pos, end) = (off, off + len);
        let mut vstart = 0u64;
        for (c, n) in runs {
            let vend = vstart + n as u64 * cs;
            if pos < vend && pos < end {
                let e = end.min(vend);
                out.push((self.cluster_off(c) + (pos - vstart), e - pos));
                pos = e;
            }
            vstart = vend;
            if pos >= end {
                break;
            }
        }
        if pos < end {
            return Err(crate::corrupt!());
        }
        Ok(out)
    }

    /// Read from a file at `offset`; the number of bytes read.
    pub fn read(&mut self, e: &Entry, offset: u64, buf: &mut [u8]) -> Result<usize> {
        if offset >= e.size {
            return Ok(0);
        }
        let n = (buf.len() as u64).min(e.size - offset) as usize;
        let valid_end = e.valid.min(offset + n as u64);
        let from_disk = valid_end.saturating_sub(offset) as usize;
        if from_disk > 0 {
            let mut o = 0usize;
            for (at, len) in self.map(e.data, offset, from_disk as u64)? {
                self.read_at(at, &mut buf[o..o + len as usize])?;
                o += len as usize;
            }
        }
        buf[from_disk..n].fill(0);
        Ok(n)
    }

    fn write_data(&mut self, ch: Chain, offset: u64, data: &[u8]) -> Result<()> {
        let mut o = 0usize;
        for (at, len) in self.map(ch, offset, data.len() as u64)? {
            self.write_at(at, &data[o..o + len as usize])?;
            o += len as usize;
        }
        Ok(())
    }

    /// Give `e` the clusters `size` bytes need.
    fn alloc_for(&mut self, e: &mut Entry, size: u64) -> Result<()> {
        let want = size.div_ceil(self.csize as u64);
        if want > u32::MAX as u64 {
            return Err(Error::DiskFull);
        }
        let mut ch = e.data;
        self.resize(&mut ch, want as u32, true)?;
        e.data = ch;
        Ok(())
    }

    /// Write to a file at `offset` (growing it as needed); the number of
    /// bytes written.
    pub fn write(&mut self, e: &mut Entry, offset: u64, data: &[u8], now: impl Into<Time>) -> Result<usize> {
        self.check_writable()?;
        if e.is_dir() {
            return Err(Error::IsADirectory);
        }
        let end = offset.checked_add(data.len() as u64).ok_or(Error::DiskFull)?;
        if end > e.size {
            let r = self.alloc_for(e, end);
            if let Err(err) = r {
                let _ = self.flush();
                return Err(err);
            }
            e.size = end;
        }
        // Bytes between the valid data and the write become zeros.
        if offset > e.valid {
            let zero = vec![0u8; ZERO_CHUNK];
            let mut p = e.valid;
            while p < offset {
                let n = (offset - p).min(ZERO_CHUNK as u64) as usize;
                self.write_data(e.data, p, &zero[..n])?;
                p += n as u64;
            }
        }
        if !data.is_empty() {
            self.write_data(e.data, offset, data)?;
        }
        e.valid = e.valid.max(end);
        e.modified = now.into();
        e.attr |= attr::ARCHIVE;
        self.write_set(e)?;
        self.flush()?;
        Ok(data.len())
    }

    /// Change a file's size; new bytes read as zeros.
    pub fn set_size(&mut self, e: &mut Entry, len: u64, now: impl Into<Time>) -> Result<()> {
        self.check_writable()?;
        if e.is_dir() {
            return Err(Error::IsADirectory);
        }
        if len != e.size {
            self.alloc_for(e, len)?;
            e.size = len;
            e.valid = e.valid.min(len);
        }
        e.modified = now.into();
        e.attr |= attr::ARCHIVE;
        self.write_set(e)?;
        self.flush()
    }

    /// Bytes allocated to a file.
    pub fn allocated(&self, e: &Entry) -> u64 {
        e.size.next_multiple_of(self.csize as u64)
    }
}
