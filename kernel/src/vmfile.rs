//! Files in memory above 4 GB: Windows' file mappings for 64-bit programs
//! (W32KERN's mapping.rs; docs/WIN64.md, "File mappings").
//!
//! A mapped file is an object of the 64-bit arena ([`Kind64::File`]) that
//! stands for the file from its start (or, a private copy, from an offset):
//! every view a process has of a file is a part of the same object, so
//! views see each other. Its pages come from the file when they are
//! touched ([`AddressSpace::load_file`], 64 KB at once, without the lock,
//! as pages come back from the swap file); what is past the end of the
//! file is zeros.
//!
//! The processor's dirty bits say what was written. [`sync`] writes those
//! pages to the file: when a view goes, when the program asks, when the
//! process ends, and before the process reads that part of the file with
//! DosRead ([`before_read`]). What it writes with DosWrite goes into the
//! pages that are there ([`after_write`]). So memory and file agree within
//! the process; another process's views see changes once they are written
//! and only in pages they have not read yet.
//!
//! Pages not written to need no place in the swap file: when memory is
//! short they are dropped, and read again. Written ones stay.

use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU32, AtomicU64, Ordering};

use crate::api::err;
use crate::fs::{mode, OpenFile};
use crate::mm::paging::{self, DIRTY, PRESENT};
use crate::mm::phys;
use crate::task::Process;
use crate::vm::{pag, AddressSpace, Fault, PageState, VmError, PAGE};
use crate::vm64::{Kind64, ARENA64_BASE, ARENA64_TOP};

const PAGE64: u64 = PAGE as u64;
/// Pages read at once.
const CLUSTER: u64 = 16;
/// Address space for a file that may grow (what of it lies past the end of
/// the file costs a byte a page).
const ROOM: u64 = 1 << 30;

/// Rs2MapFile's flags.
pub const WRITE: u32 = 1;
pub const COPY: u32 = 2;

/// The file behind an object.
pub struct FileBack {
    of: Arc<OpenFile>,
    /// Where in the file the object starts.
    off: u64,
    write: bool,
    copy: bool,
    /// Views of it.
    views: AtomicU32,
    /// Changes with every write to the file: a page read meanwhile is read
    /// again.
    writes: AtomicU64,
}

impl AddressSpace {
    /// The object of `of`'s file that can hold a view of `[off, end)`.
    fn file_object(&self, of: &OpenFile, end: u64, write: bool) -> Option<(u64, Arc<FileBack>)> {
        self.high64.values().find_map(|r| {
            let f = r.file.as_ref()?;
            let fits = !f.copy && Arc::ptr_eq(&f.of.locks, &of.locks) && end <= r.size && (f.write || !write);
            fits.then(|| (r.base, f.clone()))
        })
    }

    /// The page at `va`, of a file's object, was never read or has been
    /// dropped: read it and those after it, with the lock let go.
    #[inline(never)]
    pub(crate) fn load_file(&mut self, va: u64) -> Result<(), Fault> {
        if !self.can_wait() {
            crate::swap::cannot_wait("mapped file's page", va);
            return Err(Fault::NoMemory);
        }
        let Some((base, size, f)) = self.region_of(va) else { return Err(Fault::Invalid) };
        // To the end of the 64 KB, as far as nothing is there.
        let most = (CLUSTER - va / PAGE64 % CLUSTER).min((base + size - va) / PAGE64);
        let mut n = 1;
        if phys::free_count() > phys::low_water() {
            while n < most && paging::entry(self.root, va + n * PAGE64).unwrap_or(0) == 0 {
                n += 1;
            }
        }
        let writes = f.writes.load(Ordering::SeqCst);
        let got = self.relaxed(|| {
            let mut b = Vec::new();
            b.try_reserve_exact((n * PAGE64) as usize).map_err(|_| Fault::NoMemory)?;
            b.resize((n * PAGE64) as usize, 0u8);
            let at = f.off + (va - base);
            let mut done = 0;
            while done < b.len() && at + (done as u64) < f.of.file.size() {
                match f.of.file.read(at + done as u64, &mut b[done..]) {
                    Ok(0) => break,
                    Ok(k) => done += k,
                    Err(rc) => {
                        crate::println!("mapped file {}: offset {at:#x} cannot be read (error {rc})", f.of.path.display());
                        return Err(Fault::Invalid);
                    }
                }
            }
            let mut frames = Vec::new();
            while (frames.len() as u64) < n {
                match phys::alloc_user() {
                    Some(p) => frames.push(p),
                    None if !frames.is_empty() => break,
                    None if crate::swap::wait_for_memory() => {}
                    None => return Err(Fault::NoMemory),
                }
            }
            for (p, b) in frames.iter().zip(b.chunks(PAGE as usize)) {
                unsafe { core::ptr::copy_nonoverlapping(b.as_ptr(), phys::phys_to_virt(*p), PAGE as usize) };
            }
            Ok(frames)
        })?;
        // Other threads have changed the objects meanwhile, which the
        // compiler does not expect of what `&mut self` stands for: from
        // here on through a pointer it knows nothing about.
        let s = unsafe { &mut *core::hint::black_box(self as *mut AddressSpace) };
        // The same object still, and the file as it was read?
        let same = s.region_of(va).is_some_and(|(b, _, g)| b == base && Arc::ptr_eq(&f, &g)) && f.writes.load(Ordering::SeqCst) == writes;
        for (k, p) in got.into_iter().enumerate() {
            let at = va + k as u64 * PAGE64;
            if !same || paging::entry(s.root, at).unwrap_or(0) != 0 || !paging::map(s.root, at, p, s.page_bits64(at)) {
                phys::free(p);
            }
        }
        Ok(())
    }

    fn region_of(&self, va: u64) -> Option<(u64, u64, Arc<FileBack>)> {
        let (_, r) = self.high64.range(..=va).next_back()?;
        let f = r.file.as_ref()?;
        (va < r.end()).then(|| (r.base, r.size, f.clone()))
    }

    /// Whether `va` is in a mapped file: the swapper drops such pages when
    /// they are clean and leaves them when they are not.
    pub(crate) fn is_file64(&self, va: u64) -> bool {
        self.high64.range(..=va).next_back().is_some_and(|(_, r)| va < r.end() && r.file.is_some())
    }

    /// The objects with a file, taken from it: the file is let go by the
    /// caller, without the lock.
    pub(crate) fn take_file(&mut self, base: u64) -> Option<Arc<FileBack>> {
        self.high64.get_mut(&base).and_then(|r| r.file.take())
    }
}

/// Write the changed pages of `[addr, addr + len)`, in one object, to its
/// file.
pub fn sync(p: &Process, addr: u64, len: u64) -> Result<(), u32> {
    const BATCH: u64 = 64;
    let mut at = addr & !(PAGE64 - 1);
    let end = addr.saturating_add(len);
    let mut first = Ok(());
    loop {
        // One run of changed pages at a time, copied with the lock held.
        let (f, from, b) = {
            let s = p.space.lock();
            let Some((base, size, f)) = s.region_of(at) else { return Err(err::INVALID_ADDRESS) };
            let end = end.min(base + size);
            if f.copy || !f.write {
                return Ok(());
            }
            let dirty = |va: u64| paging::entry(s.root, va).filter(|e| e & (PRESENT | DIRTY) == PRESENT | DIRTY);
            while at < end && dirty(at).is_none() {
                // No page table: nothing in these 2 MB.
                at = if paging::entry(s.root, at).is_none() { (at / (2 << 20) + 1) * (2 << 20) } else { at + PAGE64 };
            }
            if at >= end {
                return first;
            }
            let from = at;
            let mut run = Vec::new();
            while at < end && (run.len() as u64) < BATCH {
                let Some(e) = dirty(at) else { break };
                paging::set_entry(s.root, at, e & !DIRTY);
                run.push(e & paging::ADDR_MASK);
                at += PAGE64;
            }
            // From now on a write marks its page again.
            s.shootdown();
            let mut b = alloc::vec![0u8; run.len() * PAGE as usize];
            for (b, pa) in b.chunks_mut(PAGE as usize).zip(run) {
                unsafe { core::ptr::copy_nonoverlapping(phys::phys_to_virt(pa), b.as_mut_ptr(), PAGE as usize) };
            }
            (f.clone(), f.off + (from - base), b)
        };
        // (Never longer than it is: the last page's rest is not the file's.)
        let n = f.of.file.size().saturating_sub(from).min(b.len() as u64) as usize;
        if n > 0 {
            if let Err(rc) = f.of.file.write(from, &b[..n]) {
                crate::println!("mapped file {}: offset {from:#x} cannot be written (error {rc})", f.of.path.display());
                first = first.and(Err(rc));
            }
        }
    }
}

/// The parts of the process's objects that show `[off, off + len)` of the
/// file.
fn shown(p: &Process, of: &OpenFile, off: u64, len: u64) -> Vec<(u64, u64, Arc<FileBack>)> {
    let s = p.space.lock();
    s.high64
        .values()
        .filter_map(|r| {
            let f = r.file.as_ref()?;
            if f.copy || !Arc::ptr_eq(&f.of.locks, &of.locks) {
                return None;
            }
            let (from, to) = (off.max(f.off), (off + len).min(f.off + r.size));
            (from < to).then(|| (r.base + (from - f.off), to - from, f.clone()))
        })
        .collect()
}

/// The process reads part of a file: what its views changed there goes to
/// the file first.
pub fn before_read(p: &Process, of: &OpenFile, off: u64, len: u64) {
    if of.locks.mapped.load(Ordering::Relaxed) == 0 {
        return;
    }
    for (at, n, f) in shown(p, of, off, len) {
        if f.write {
            let _ = sync(p, at, n);
        }
    }
}

/// The process has written `data` to a file: its views get it.
pub fn after_write(p: &Process, of: &OpenFile, off: u64, data: &[u8]) {
    if of.locks.mapped.load(Ordering::Relaxed) == 0 {
        return;
    }
    for (at, n, f) in shown(p, of, off, data.len() as u64) {
        let s = p.space.lock();
        if !s.is_file64(at) {
            continue;
        }
        f.writes.fetch_add(1, Ordering::SeqCst);
        // Where the object's part starts in `data`.
        let base = s.region_of(at).map_or(at, |r| r.0);
        let skip = (f.off + (at - base) - off) as usize;
        let mut done = 0u64;
        while done < n {
            let va = at + done;
            let k = (PAGE64 - va % PAGE64).min(n - done);
            if let Some(e) = paging::entry(s.root, va).filter(|e| e & PRESENT != 0) {
                let pa = (e & paging::ADDR_MASK) | va % PAGE64;
                unsafe { core::ptr::copy_nonoverlapping(data[skip + done as usize..].as_ptr(), phys::phys_to_virt(pa), k as usize) };
            }
            done += k;
        }
    }
}

/// A view of `[off, off + len)` of an open file (`off` on a 64 KB
/// boundary): its address.
pub fn map(p: &Process, of: Arc<OpenFile>, off: u64, len: u64, flags: u32) -> Result<u64, u32> {
    let Some(end) = off.checked_add(len).filter(|&e| len != 0 && off % 0x1_0000 == 0 && e < ARENA64_TOP - ARENA64_BASE) else {
        return Err(err::INVALID_PARAMETER);
    };
    let copy = flags & COPY != 0;
    // Whether views may write is up to the handle: a view for reading may
    // be followed by one for writing, of the same object.
    let write = of.access() != mode::READONLY && !copy;
    if flags & WRITE != 0 && !write && !copy {
        return Err(err::ACCESS_DENIED);
    }
    let size = of.file.size();
    let mut s = p.space.lock();
    if !copy {
        if let Some((base, f)) = s.file_object(&of, end, write) {
            f.views.fetch_add(1, Ordering::Relaxed);
            return Ok(base + off);
        }
    }
    let (start, room) = if copy {
        (off, len)
    } else if write {
        (0, end.max(size).max(ROOM))
    } else {
        (0, end.max(size))
    };
    let prot = if write || copy { pag::READ | pag::WRITE | pag::EXECUTE } else { pag::READ | pag::EXECUTE };
    let base = s.reserve64(0, room, prot | pag::COMMIT).map_err(VmError::code)?;
    of.locks.mapped.fetch_add(1, Ordering::Relaxed);
    let f = FileBack { of, off: start, write, copy, views: AtomicU32::new(1), writes: AtomicU64::new(0) };
    let r = s.high64.get_mut(&base).unwrap();
    r.kind = Kind64::File;
    r.file = Some(Arc::new(f));
    Ok(base + (off - start))
}

impl Drop for FileBack {
    fn drop(&mut self) {
        self.of.locks.mapped.fetch_sub(1, Ordering::Relaxed);
    }
}

/// A view goes: what was changed in it is written, and with the last one
/// the object goes.
pub fn unmap(p: &Process, addr: u64, len: u64) -> Result<(), u32> {
    let r = sync(p, addr, len);
    let last = {
        let mut s = p.space.lock();
        let Some((base, _, f)) = s.region_of(addr) else { return Err(err::INVALID_ADDRESS) };
        if f.views.fetch_sub(1, Ordering::Relaxed) == 1 { Some((base, s.take_file(base), f)) } else { None }
    };
    if let Some((base, _f, _g)) = last {
        // (Nothing finds the object any more: no new view of it.)
        let _ = p.space.lock().release64(base);
    }
    r
}

/// The process ends: what its views changed goes to their files.
pub fn sync_all(p: &Process) {
    let all: Vec<(u64, u64)> = p.space.lock().high64.values().filter(|r| r.file.is_some()).map(|r| (r.base, r.size)).collect();
    for (at, n) in all {
        let _ = sync(p, at, n);
    }
}

/// A page of an object whose file is gone (`unmap`) or that is not
/// committed is no page to load.
pub(crate) fn loads(kind: Kind64, state: PageState) -> bool {
    kind == Kind64::File && state == PageState::Committed
}
