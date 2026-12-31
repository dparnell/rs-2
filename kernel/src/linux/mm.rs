//! A Linux process's memory: its areas, demand paging, copy on write, and
//! the kernel's way to its bytes (docs/LINUX.md, "Memory").
//!
//! Page table entries of these processes hold a counted reference to their
//! frame. Taking access away, or a frame out, flushes the TLBs of the CPUs
//! that run the process before the frame can get another use.

use alloc::collections::BTreeMap;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU32, AtomicU64, Ordering};

use linux_support::disk::AWAY;
use linux_support::errno::*;

use super::frame::Frame;
use super::vfs::Held;
use crate::mm::paging::{self, ADDR_MASK, NO_EXEC, PRESENT, USER, WRITABLE};
use crate::mm::phys::phys_to_virt;
use crate::vm::AddressSpace;

pub const PAGE: u64 = 4096;
/// The end of what a process may use.
pub const TOP: u64 = 0x7fff_ffff_f000;
/// Nothing is mapped below this. (Above 0x10006 too, where the scheduler
/// looks for an OS/2 process's information segment.)
pub const LOWEST: u64 = 0x2_0000;
/// The stack is below TOP; mappings are placed below this.
pub const STACK_SIZE: u64 = 8 << 20;
const MMAP_TOP: u64 = TOP - (1 << 30);

pub const R: u8 = 1;
pub const W: u8 = 2;
pub const X: u8 = 4;

#[derive(Clone)]
pub enum Backing {
    Zero,
    /// A file, from this page of it on.
    File(Held, u64),
}

#[derive(Clone)]
pub struct Vma {
    pub end: u64,
    pub prot: u8,
    pub shared: bool,
    pub backing: Backing,
    /// "[heap]", "[stack]" for /proc/PID/maps.
    pub name: &'static str,
}

/// Why an access failed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fault {
    /// Nothing there (SIGSEGV, SEGV_MAPERR).
    Unmapped,
    /// Not allowed (SIGSEGV, SEGV_ACCERR).
    Denied,
    /// Beyond the end of a mapped file (SIGBUS).
    Beyond,
    NoMemory,
    /// The page of the file in `Mm::away` has to be read first.
    Away,
}

pub struct Mm {
    pub id: u64,
    pub root: u64,
    cpus: Arc<AtomicU64>,
    pub vmas: BTreeMap<u64, Vma>,
    pub brk_base: u64,
    pub brk: u64,
    /// The arguments and environment on the stack, for /proc.
    pub args: (u64, u64),
    pub env: (u64, u64),
    pub mapped: u64,
    /// The program's file, for /proc.
    pub exe: Option<Held>,
    /// (See Fault::Away.)
    pub away: Option<(Held, u64)>,
    /// System V segments attached at these addresses.
    pub shm: BTreeMap<u64, Arc<super::sys::Shm>>,
}

/// Frames taken out of the page tables, freed after a TLB flush.
struct Gone<'a> {
    mm: (&'a AtomicU64, u64),
    frames: Vec<Frame>,
    flush: bool,
}

fn flush(cpus: &AtomicU64, root: u64) {
    if paging::current_root() == root {
        unsafe { crate::arch::write_cr3(crate::arch::read_cr3()) };
    }
    crate::vm::flush_others(cpus);
}

impl Gone<'_> {
    fn push(&mut self, e: u64) {
        self.flush = true;
        self.frames.push(unsafe { Frame::from_raw(e & ADDR_MASK) });
        if self.frames.len() >= 1024 {
            self.now();
        }
    }
    fn now(&mut self) {
        if core::mem::take(&mut self.flush) {
            flush(self.mm.0, self.mm.1);
        }
        self.frames.clear();
    }
}

impl Drop for Gone<'_> {
    fn drop(&mut self) {
        self.now();
    }
}

impl Mm {
    pub fn new(space: &AddressSpace) -> Mm {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        Mm {
            id: NEXT.fetch_add(1, Ordering::Relaxed),
            root: space.root,
            cpus: space.cpus.clone(),
            vmas: BTreeMap::new(),
            brk_base: 0,
            brk: 0,
            args: (0, 0),
            env: (0, 0),
            mapped: 0,
            exe: None,
            away: None,
            shm: BTreeMap::new(),
        }
    }

    /// A child's memory (fork): the same areas, the private pages shared
    /// until one of the two writes.
    pub fn fork(&mut self, space: &AddressSpace) -> Option<Mm> {
        let mut c = Mm::new(space);
        c.vmas = self.vmas.clone();
        (c.brk_base, c.brk, c.args, c.env, c.mapped) = (self.brk_base, self.brk, self.args, self.env, self.mapped);
        c.exe = self.exe.clone();
        c.shm = self.shm.clone();
        let mut ok = true;
        for (&lo, v) in &self.vmas {
            // Shared pages come back from the file.
            if v.shared {
                continue;
            }
            paging::for_each(self.root, lo, v.end, &mut |va, e| {
                *e &= !WRITABLE;
                let f = unsafe { Frame::another(*e & ADDR_MASK) };
                let bits = *e & !(ADDR_MASK | paging::ACCESSED | paging::DIRTY);
                if ok && paging::map(c.root, va, f.pa(), bits) {
                    f.into_raw();
                } else {
                    ok = false;
                }
            });
        }
        flush(&self.cpus, self.root);
        if !ok {
            c.clear();
            return None;
        }
        Some(c)
    }

    /// Everything goes (exec, the end of the process).
    pub fn clear(&mut self) {
        self.drop_pages(0, TOP);
        self.vmas.clear();
        self.mapped = 0;
        (self.brk_base, self.brk) = (0, 0);
        self.exe = None;
        self.away = None;
        self.shm.clear();
    }

    fn drop_pages(&mut self, lo: u64, hi: u64) {
        let mut g = Gone { mm: (&self.cpus, self.root), frames: Vec::new(), flush: false };
        paging::for_each(self.root, lo, hi, &mut |_, e| {
            let old = core::mem::replace(e, 0);
            g.push(old);
        });
    }

    pub fn find(&self, va: u64) -> Option<(u64, &Vma)> {
        let (&lo, v) = self.vmas.range(..=va).next_back()?;
        (va < v.end).then_some((lo, v))
    }

    fn free_range(&self, lo: u64, hi: u64) -> bool {
        self.vmas.range(..hi).next_back().is_none_or(|(_, v)| v.end <= lo)
    }

    /// Room for `len` bytes, from the top down.
    fn place(&self, len: u64) -> Option<u64> {
        let mut top = MMAP_TOP;
        for (&lo, v) in self.vmas.range(..MMAP_TOP).rev() {
            if v.end < top && top - v.end >= len {
                break;
            }
            top = top.min(lo);
        }
        let at = top.checked_sub(len)?;
        (at >= 1 << 32).then_some(at)
    }

    /// Cut the area `at` is inside of in two there.
    fn split(&mut self, at: u64) {
        let Some((lo, _)) = self.find(at).filter(|&(lo, _)| lo != at) else { return };
        let v = self.vmas.get_mut(&lo).unwrap();
        let mut t = v.clone();
        v.end = at;
        if let Backing::File(_, p) = &mut t.backing {
            *p += (at - lo) / PAGE;
        }
        self.vmas.insert(at, t);
    }

    fn range(addr: u64, len: u64) -> Result<(u64, u64), Errno> {
        let end = addr.checked_add(len).and_then(|e| e.checked_next_multiple_of(PAGE)).ok_or(ENOMEM)?;
        if addr % PAGE != 0 || len == 0 {
            return Err(EINVAL);
        }
        if end > TOP { Err(ENOMEM) } else { Ok((addr, end)) }
    }

    /// `fixed`: exactly at `hint`, in place of what is there (`keep`: only
    /// if nothing is).
    #[allow(clippy::too_many_arguments)]
    pub fn map(&mut self, hint: u64, len: u64, prot: u8, shared: bool, fixed: bool, keep: bool, backing: Backing, name: &'static str) -> Result<u64, Errno> {
        if len == 0 {
            return Err(EINVAL);
        }
        let len = len.checked_next_multiple_of(PAGE).filter(|&l| l < TOP).ok_or(ENOMEM)?;
        let at = if fixed {
            let (lo, hi) = Self::range(hint, len)?;
            if lo < LOWEST {
                return Err(EPERM);
            }
            if keep && !self.free_range(lo, hi) {
                return Err(EEXIST);
            }
            self.unmap(lo, len)?;
            lo
        } else {
            let h = hint & !(PAGE - 1);
            if h >= LOWEST && h < TOP - len && self.free_range(h, h + len) { h } else { self.place(len).ok_or(ENOMEM)? }
        };
        // Grown by one (heaps that mmap piece by piece): one area.
        if let (Backing::Zero, false) = (&backing, shared) {
            if let Some((_, v)) = self.vmas.range_mut(..at).next_back() {
                if v.end == at && !v.shared && v.prot == prot && v.name == name && matches!(v.backing, Backing::Zero) {
                    v.end = at + len;
                    self.mapped += len;
                    return Ok(at);
                }
            }
        }
        if self.vmas.len() > 65530 {
            return Err(ENOMEM);
        }
        self.vmas.insert(at, Vma { end: at + len, prot, shared, backing, name });
        self.mapped += len;
        Ok(at)
    }

    pub fn unmap(&mut self, addr: u64, len: u64) -> Result<(), Errno> {
        let (lo, hi) = Self::range(addr, len).map_err(|_| EINVAL)?;
        self.split(lo);
        self.split(hi);
        let hit: Vec<u64> = self.vmas.range(lo..hi).map(|(&b, _)| b).collect();
        if hit.is_empty() {
            return Ok(());
        }
        // The pages first: a file's must not outlive its area's hold.
        self.drop_pages(lo, hi);
        for b in hit {
            if let Some(v) = self.vmas.remove(&b) {
                self.mapped -= v.end - b;
            }
        }
        Ok(())
    }

    fn covered(&self, lo: u64, hi: u64) -> bool {
        let mut at = lo;
        while at < hi {
            match self.find(at) {
                Some((_, v)) => at = v.end,
                None => return false,
            }
        }
        true
    }

    pub fn protect(&mut self, addr: u64, len: u64, prot: u8) -> Result<(), Errno> {
        if len == 0 {
            return Ok(());
        }
        let (lo, hi) = Self::range(addr, len)?;
        if !self.covered(lo, hi) {
            return Err(ENOMEM);
        }
        self.split(lo);
        self.split(hi);
        for (_, v) in self.vmas.range_mut(lo..hi) {
            v.prot = prot;
        }
        // Access is only taken away here: what is new is found out by the
        // next fault.
        let mut less = false;
        paging::for_each(self.root, lo, hi, &mut |_, e| {
            let mut n = *e;
            if prot & W == 0 {
                n &= !WRITABLE;
            }
            if prot == 0 {
                n &= !USER;
            }
            if prot & X == 0 {
                n |= NO_EXEC;
            }
            less |= n != *e;
            *e = n;
        });
        if less {
            flush(&self.cpus, self.root);
        }
        Ok(())
    }

    /// madvise(MADV_DONTNEED): the pages go; private memory reads as zeros
    /// (or the file) again.
    pub fn discard(&mut self, addr: u64, len: u64) -> Result<(), Errno> {
        if len == 0 {
            return Ok(());
        }
        let (lo, hi) = Self::range(addr, len)?;
        self.drop_pages(lo, hi);
        Ok(())
    }

    pub fn set_brk(&mut self, to: u64) -> u64 {
        if to < self.brk_base || to > self.brk_base + (64 << 30) {
            return self.brk;
        }
        let (old, new) = (self.brk.next_multiple_of(PAGE), to.next_multiple_of(PAGE));
        if new > old {
            if !self.free_range(old, new) || self.map(old, new - old, R | W, false, true, true, Backing::Zero, "[heap]").is_err() {
                return self.brk;
            }
        } else if new < old && self.unmap(new, old - new).is_err() {
            return self.brk;
        }
        self.brk = to;
        to
    }

    /// mremap.
    pub fn remap(&mut self, old: u64, old_len: u64, new_len: u64, may_move: bool, fixed: Option<u64>) -> Result<u64, Errno> {
        if old % PAGE != 0 || new_len == 0 {
            return Err(EINVAL);
        }
        let old_len = old_len.checked_next_multiple_of(PAGE).ok_or(EINVAL)?;
        let new_len = new_len.checked_next_multiple_of(PAGE).filter(|&l| l < TOP).ok_or(ENOMEM)?;
        let (lo, v) = self.find(old).ok_or(EFAULT)?;
        let v = v.clone();
        if old.checked_add(old_len).is_none_or(|e| e > v.end) {
            return Err(EFAULT);
        }
        let end = old + old_len;
        if fixed.is_none() {
            if new_len <= old_len {
                if new_len < old_len {
                    self.unmap(old + new_len, old_len - new_len)?;
                }
                return Ok(old);
            }
            if v.end == end && old + new_len <= TOP && self.free_range(end, old + new_len) {
                self.vmas.get_mut(&lo).unwrap().end = old + new_len;
                self.mapped += new_len - old_len;
                return Ok(old);
            }
            if !may_move {
                return Err(ENOMEM);
            }
        }
        if fixed.is_some_and(|f| f < end && old < f.saturating_add(new_len)) {
            return Err(EINVAL);
        }
        let backing = match &v.backing {
            Backing::Zero => Backing::Zero,
            Backing::File(h, p) => Backing::File(h.clone(), p + (old - lo) / PAGE),
        };
        let to = self.map(fixed.unwrap_or(0), new_len, v.prot, v.shared, fixed.is_some(), false, backing, v.name)?;
        // The pages move along.
        let mut moved: Vec<(u64, u64)> = Vec::new();
        paging::for_each(self.root, old, old + old_len.min(new_len), &mut |va, e| moved.push((va, core::mem::replace(e, 0))));
        for (va, e) in moved {
            if !paging::map(self.root, va - old + to, e & ADDR_MASK, e & !ADDR_MASK) {
                // No memory for page tables: that page's contents are lost.
                drop(unsafe { Frame::from_raw(e & ADDR_MASK) });
            }
        }
        flush(&self.cpus, self.root);
        self.unmap(old, old_len)?;
        Ok(to)
    }

    /// An access to `addr`: take the page in, or copy it to write to it.
    pub fn fault(&mut self, addr: u64, write: bool, exec: bool) -> Result<(), Fault> {
        let va = addr & !(PAGE - 1);
        let (lo, v) = self.find(va).ok_or(Fault::Unmapped)?;
        if v.prot == 0 || write && v.prot & W == 0 || exec && v.prot & X == 0 {
            return Err(Fault::Denied);
        }
        let nx = if v.prot & X == 0 { NO_EXEC } else { 0 };
        let can_write = v.prot & W != 0;
        let shared = v.shared;
        let e = paging::entry(self.root, va).unwrap_or(0);
        if e & PRESENT != 0 {
            let mut n = e & !NO_EXEC | USER | nx;
            if write && e & WRITABLE == 0 {
                let pa = e & ADDR_MASK;
                if !shared && !Frame::sole(pa) {
                    let old = unsafe { Frame::from_raw(pa) };
                    let Some(new) = old.copied() else {
                        old.into_raw();
                        return Err(Fault::NoMemory);
                    };
                    paging::set_entry(self.root, va, new.into_raw() | PRESENT | USER | WRITABLE | nx);
                    crate::vm::flush_others(&self.cpus);
                    drop(old);
                    return Ok(());
                }
                n |= WRITABLE;
            }
            // (The same: another thread was here first.)
            paging::set_entry(self.root, va, n);
            return Ok(());
        }
        let (frame, writable) = match &v.backing {
            Backing::Zero => (Frame::zeroed(), can_write),
            Backing::File(h, first) => {
                let index = first + (va - lo) / PAGE;
                let p = h.fs.fs.lock().map(h.ino, index, shared);
                match p {
                    Err(AWAY) => {
                        self.away = Some((h.clone(), index));
                        return Err(Fault::Away);
                    }
                    Err(EFAULT) => return Err(Fault::Beyond),
                    Err(_) => return Err(Fault::NoMemory),
                    Ok(Some(p)) if shared => (Some(p), can_write),
                    Ok(Some(p)) if write => (p.copied(), true),
                    Ok(Some(p)) => (Some(p), false),
                    Ok(None) => (Frame::zeroed(), can_write),
                }
            }
        };
        let frame = frame.ok_or(Fault::NoMemory)?;
        if !paging::map(self.root, va, frame.pa(), USER | nx | if writable { WRITABLE } else { 0 }) {
            return Err(Fault::NoMemory);
        }
        frame.into_raw();
        Ok(())
    }

    /// The physical address of a byte of the process, for the kernel to
    /// read or write. (AWAY: see `Proc::with_mm`.)
    pub fn at(&mut self, addr: u64, write: bool) -> Result<u64, Errno> {
        if addr >= TOP {
            return Err(EFAULT);
        }
        let need = PRESENT | USER | if write { WRITABLE } else { 0 };
        if self.root == 0 {
            return Err(EFAULT);
        }
        for _ in 0..2 {
            let e = paging::entry(self.root, addr).unwrap_or(0);
            if e & need == need {
                return Ok(e & ADDR_MASK | addr & 0xfff);
            }
            self.fault(addr, write, false).map_err(|e| if e == Fault::Away { AWAY } else { EFAULT })?;
        }
        Err(EFAULT)
    }

    pub fn read(&mut self, addr: u64, out: &mut [u8]) -> Result<(), Errno> {
        let mut done = 0;
        while done < out.len() {
            let a = addr.checked_add(done as u64).ok_or(EFAULT)?;
            let n = (PAGE - a % PAGE).min((out.len() - done) as u64) as usize;
            let pa = self.at(a, false)?;
            unsafe { core::ptr::copy_nonoverlapping(phys_to_virt(pa), out[done..].as_mut_ptr(), n) };
            done += n;
        }
        Ok(())
    }

    pub fn write(&mut self, addr: u64, data: &[u8]) -> Result<(), Errno> {
        let mut done = 0;
        while done < data.len() {
            let a = addr.checked_add(done as u64).ok_or(EFAULT)?;
            let n = (PAGE - a % PAGE).min((data.len() - done) as u64) as usize;
            let pa = self.at(a, true)?;
            unsafe { core::ptr::copy_nonoverlapping(data[done..].as_ptr(), phys_to_virt(pa), n) };
            done += n;
        }
        Ok(())
    }

    /// The 32-bit word at `addr`, to work on atomically while the lock on
    /// this is held.
    pub fn word(&mut self, addr: u64, write: bool) -> Result<&AtomicU32, Errno> {
        if addr % 4 != 0 {
            return Err(EINVAL);
        }
        let pa = self.at(addr, write)?;
        Ok(unsafe { &*(phys_to_virt(pa) as *const AtomicU32) })
    }

    /// What a futex at `addr` is known by: the same in every process that
    /// shares the memory it is in.
    pub fn futex_key(&mut self, addr: u64) -> Result<(u64, u64), Errno> {
        if addr % 4 != 0 {
            return Err(EINVAL);
        }
        match self.find(addr) {
            None => Err(EFAULT),
            Some((lo, Vma { shared: true, backing: Backing::File(h, p), .. })) => {
                Ok((h.fs.id << 40 | h.ino | 1 << 63, p * PAGE + (addr - lo)))
            }
            Some(_) => Ok((self.id, addr)),
        }
    }

    /// Pages in memory (/proc/PID/statm).
    pub fn resident(&self) -> u64 {
        let mut n = 0;
        for (&lo, v) in &self.vmas {
            paging::for_each(self.root, lo, v.end, &mut |_, _| n += 1);
        }
        n
    }
}
