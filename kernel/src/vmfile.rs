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
//! Processes that map the same file share its pages ([`Pages`], one for
//! each file): what one writes the others see at once, as on Windows, and
//! what depends on it (locks in mapped files: boost::interprocess) works.
//! Private copies start from them and go their own way.
//!
//! The processor's dirty bits say what was written. [`sync`] writes those
//! pages to the file: when a view goes, when the program asks and when the
//! process ends. DosRead gets what is in the pages ([`after_read`]), and
//! what is written with DosWrite goes into them ([`after_write`]).
//!
//! Pages not written to need no place in the swap file: when memory is
//! short they are dropped, and read again. Written ones stay.

use alloc::collections::BTreeMap;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU32, AtomicU64, Ordering};

use crate::api::err;
use crate::fs::{mode, OpenFile};
use crate::mm::paging::{self, DIRTY, PRESENT};
use crate::mm::phys;
use crate::sync::SpinLock;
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
}

/// The pages of a file that are in memory for those who map it, by their
/// number in the file.
pub struct Pages {
    map: SpinLock<BTreeMap<u64, Shared>>,
    /// Changes with every write to the file: a page read meanwhile is read
    /// again.
    writes: AtomicU64,
}

struct Shared {
    frame: u64,
    /// Page table entries it is in, in all processes, and writes to the
    /// file going on.
    used: u32,
}

impl Default for Pages {
    fn default() -> Pages {
        Pages { map: SpinLock::new(BTreeMap::new()), writes: AtomicU64::new(0) }
    }
}

impl Pages {
    /// The frame of page `i`, with one more use.
    fn get(&self, i: u64) -> Option<u64> {
        self.map.lock().get_mut(&i).map(|p| {
            p.used += 1;
            p.frame
        })
    }

    /// Page `i` read into `frame`: that, or the one another process has
    /// read meanwhile; with one more use.
    fn add(&self, i: u64, frame: u64) -> u64 {
        let mut m = self.map.lock();
        let p = m.entry(i).or_insert(Shared { frame, used: 0 });
        p.used += 1;
        if p.frame != frame {
            phys::free(frame);
        }
        p.frame
    }

    /// One use of page `i` less; the last one frees it. No CPU may have the
    /// entry it was in any more.
    fn put(&self, i: u64) {
        let mut m = self.map.lock();
        let Some(p) = m.get_mut(&i) else { return };
        p.used -= 1;
        if p.used == 0 {
            phys::free(p.frame);
            m.remove(&i);
        }
    }

    /// `f(page's bytes, where in the range)` for the parts of the pages in
    /// memory that `[off, off + len)` of the file has.
    fn each(&self, off: u64, len: usize, mut f: impl FnMut(*mut u8, usize, usize)) {
        let end = off + len as u64;
        let mut i = off / PAGE64;
        while i * PAGE64 < end {
            // (One page at a time: the lock is not held for long.)
            let m = self.map.lock();
            let Some((&k, p)) = m.range(i..).next().filter(|(k, _)| **k * PAGE64 < end) else { return };
            let (from, to) = (off.max(k * PAGE64), end.min((k + 1) * PAGE64));
            f(unsafe { phys::phys_to_virt(p.frame).add((from % PAGE64) as usize) }, (from - off) as usize, (to - from) as usize);
            i = k + 1;
        }
    }
}

impl FileBack {
    /// The pages it shares with other objects; a private copy's are its
    /// own.
    fn shared(&self) -> Option<&Pages> {
        (!self.copy).then_some(&self.of.locks.pages)
    }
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
        let number = |at: u64| (f.off + (at - base)) / PAGE64;
        // Somebody else has it?
        if let Some(p) = f.shared().and_then(|s| s.get(number(va))) {
            if !paging::map(self.root, va, p, self.page_bits64(va)) {
                f.of.locks.pages.put(number(va));
                return Err(Fault::NoMemory);
            }
            return Ok(());
        }
        // To the end of the 64 KB, as far as nothing is there.
        let most = (CLUSTER - va / PAGE64 % CLUSTER).min((base + size - va) / PAGE64);
        let mut n = 1;
        if phys::free_count() > phys::low_water() {
            while n < most && paging::entry(self.root, va + n * PAGE64).unwrap_or(0) == 0 {
                n += 1;
            }
        }
        let writes = f.of.locks.pages.writes.load(Ordering::SeqCst);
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
        let same = s.region_of(va).is_some_and(|(b, _, g)| b == base && Arc::ptr_eq(&f, &g)) && f.of.locks.pages.writes.load(Ordering::SeqCst) == writes;
        for (k, p) in got.into_iter().enumerate() {
            let at = va + k as u64 * PAGE64;
            if !same || paging::entry(s.root, at).unwrap_or(0) != 0 {
                phys::free(p);
                continue;
            }
            let shared = f.shared();
            let p = match shared {
                Some(s) => s.add(number(at), p),
                None => {
                    // What others have changed in the file is not in it yet.
                    f.of.locks.pages.each(number(at) * PAGE64, PAGE as usize, |from, _, n| unsafe { core::ptr::copy_nonoverlapping(from, phys::phys_to_virt(p), n) });
                    p
                }
            };
            if !paging::map(s.root, at, p, s.page_bits64(at)) {
                match shared {
                    Some(s) => s.put(number(at)),
                    None => phys::free(p),
                }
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

    /// The file `va` is of: whoever frees its object keeps it until the
    /// lock is let go, for closing it may sleep.
    pub(crate) fn file64(&self, va: u64) -> Option<Arc<FileBack>> {
        self.region_of(va).map(|r| r.2)
    }

    /// The page at `va` was taken out of the page table, and no CPU has
    /// the entry any more. True: it was one of a file's shared pages, which
    /// is let go; its frame is not the caller's to free.
    pub(crate) fn let_go64(&self, va: u64) -> bool {
        let Some((base, _, f)) = self.region_of(va) else { return false };
        let Some(s) = f.shared() else { return false };
        s.put((f.off + (va - base)) / PAGE64);
        true
    }
}

impl crate::vm64::Region64 {
    /// Whether its pages are a file's, shared with other processes.
    pub(crate) fn file_shared(&self) -> bool {
        self.file.as_ref().is_some_and(|f| !f.copy)
    }

    /// The shared pages `at` (offsets) of the object, which is gone, are
    /// not in the page table any more.
    pub(crate) fn let_go(&self, at: &[u64]) {
        if let Some((f, s)) = self.file.as_ref().and_then(|f| Some((f, f.shared()?))) {
            at.iter().for_each(|o| s.put((f.off + o) / PAGE64));
        }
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
                // It stays until it is written: who asks for it meanwhile
                // must not get what the file still has.
                f.of.locks.pages.get((f.off + (at - base)) / PAGE64);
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
            f.of.locks.pages.writes.fetch_add(1, Ordering::SeqCst);
        }
        for k in 0..b.len() as u64 / PAGE64 {
            f.of.locks.pages.put(from / PAGE64 + k);
        }
    }
}

/// `data` was read from a file: what is in its pages in memory, changed
/// perhaps, goes over it.
pub fn after_read(of: &OpenFile, off: u64, data: &mut [u8]) {
    if of.locks.mapped.load(Ordering::Relaxed) == 0 {
        return;
    }
    let len = data.len();
    of.locks.pages.each(off, len, |p, at, n| unsafe { core::ptr::copy_nonoverlapping(p, data[at..at + n].as_mut_ptr(), n) });
}

/// `data` was written to a file: its pages in memory get it.
pub fn after_write(of: &OpenFile, off: u64, data: &[u8]) {
    if of.locks.mapped.load(Ordering::Relaxed) == 0 {
        return;
    }
    of.locks.pages.writes.fetch_add(1, Ordering::SeqCst);
    of.locks.pages.each(off, data.len(), |p, at, n| unsafe { core::ptr::copy_nonoverlapping(data[at..at + n].as_ptr(), p, n) });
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
    let f = FileBack { of, off: start, write, copy, views: AtomicU32::new(1) };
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
    // (The file is let go here, without the lock.)
    let _f = {
        let mut s = p.space.lock();
        let Some((base, _, f)) = s.region_of(addr) else { return Err(err::INVALID_ADDRESS) };
        if f.views.fetch_sub(1, Ordering::Relaxed) == 1 {
            let _ = s.release64(base);
        }
        f
    };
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
