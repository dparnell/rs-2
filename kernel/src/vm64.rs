//! Memory above 4 GB, for 64-bit processes (docs/API64.md, "Memory").
//!
//! A 64-bit process has, besides the OS/2 arenas below 4 GB (vm.rs), the
//! 64-bit arena from 4 GB up to 512 GB: private objects only (DosAllocMem
//! from 64-bit code with OBJ_ANY), on 64 KB boundaries, bottom up, with
//! the same page states as below 4 GB (reserved, committed, guard) and
//! demand paging. It is the first PML4 entry's range, so thread-local
//! memory's per-CPU copies of the top table levels (mm::tlm) cover it as
//! they cover high memory. 32-bit code never sees it: nothing below 4 GB
//! changes, and only 64-bit callers get addresses here.
//!
//! Access (read, write, execute) is kept per page. Besides the DosAllocMem
//! family there are calls on ranges, as mmap needs them (rs2libc, RS2API
//! 722-725): `map64` at a given address, `unmap64` of any part of one or
//! more objects (what is left stays, as objects of their own),
//! `protect64`, also to no access at all, and `discard64`.
//!
//! Driver processes (drvproc.rs) also have objects the kernel makes for
//! them there (`place64`, `install64`): the driver's image and DMA memory,
//! and device registers. The process can use them, but not free, move or
//! change them ([`Kind64`]).

use alloc::vec::Vec;

use crate::mm::paging::{self, PRESENT, USER, WRITABLE};
use crate::mm::phys;
use crate::vm::{pag, AddressSpace, Backing, Fault, Freed, PageState, SharedMem, VmError, PAGE, TILE};

pub const ARENA64_BASE: u64 = 0x1_0000_0000;
pub const ARENA64_TOP: u64 = 0x80_0000_0000;
/// The largest object (DosAllocMem's size is a ULONG).
pub const MAX_OBJECT: u64 = 0xffff_f000;

const PAGE64: u64 = PAGE as u64;
const TILE64: u64 = TILE as u64;

/// A page's state and access: the state in bits 0-2, `pag::READ | WRITE |
/// EXECUTE` in bits 4-6.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Page64(u8);

impl Page64 {
    fn new(state: PageState, prot: u32) -> Page64 {
        Page64(state as u8 | ((prot & 7) as u8) << 4)
    }
    pub fn state(self) -> PageState {
        match self.0 & 7 {
            0 => PageState::Reserved,
            1 => PageState::Committed,
            2 => PageState::Guard,
            _ => PageState::NoAccess,
        }
    }
    pub fn prot(self) -> u32 {
        (self.0 >> 4) as u32
    }
    fn set_state(&mut self, s: PageState) {
        *self = Page64::new(s, self.prot());
    }
    fn set_prot(&mut self, p: u32) {
        *self = Page64::new(self.state(), p);
    }
    /// The page table bits of a mapped page: the user's only if the page
    /// may be touched, writable only if it may be written.
    fn bits(self) -> u64 {
        if self.state() != PageState::Committed || self.prot() == 0 {
            0
        } else if self.prot() & pag::WRITE != 0 {
            USER | WRITABLE
        } else {
            USER
        }
    }
}

/// Give the mapped page at `va` the access `p` has. True if access was
/// taken away: other CPUs' TLBs have to be flushed.
fn apply(root: u64, va: u64, p: Page64) -> bool {
    let Some(old) = paging::entry(root, va) else { return false };
    if old & PRESENT == 0 {
        return false;
    }
    let new = old & !(USER | WRITABLE) | p.bits();
    if new != old {
        paging::set_entry(root, va, new);
    }
    old & !new & (USER | WRITABLE) != 0
}

/// Whose an object is.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind64 {
    /// The process's own: it may do anything with it.
    Private,
    /// Made by the kernel, every page there from the start. The frames
    /// belong to the address space and are freed with it.
    Fixed,
    /// Made by the kernel, of frames that are not the address space's:
    /// device registers. Never freed, and never touched by the kernel for
    /// the process (`read_bytes64` and its like fail there).
    Foreign,
    /// A file in memory (vmfile.rs): the process may change its pages'
    /// access, not free or move it.
    File,
    /// One more view of shared memory below 4 GB ([`AddressSpace::view64`]):
    /// the frames are the shared object's.
    Shared,
}

/// The shared memory a [`Kind64::Shared`] object shows.
#[derive(Clone)]
pub struct Shown {
    of: alloc::sync::Arc<SharedMem>,
    /// Its page that is the first here.
    first: usize,
}

/// An object in the 64-bit arena.
#[derive(Clone)]
pub struct Region64 {
    pub kind: Kind64,
    pub base: u64,
    /// Bytes, rounded up to pages.
    pub size: u64,
    pub pages: Vec<Page64>,
    /// The file its pages come from.
    pub file: Option<alloc::sync::Arc<crate::vmfile::FileBack>>,
    pub shows: Option<Shown>,
}

impl Region64 {
    pub fn end(&self) -> u64 {
        self.base + self.size
    }
    fn reserved_end(&self) -> u64 {
        self.end().next_multiple_of(TILE64)
    }
}

/// True for an address in the 64-bit arena.
pub fn in_arena(addr: u64) -> bool {
    (ARENA64_BASE..ARENA64_TOP).contains(&addr)
}

impl AddressSpace {
    fn region64(&self, addr: u64) -> Option<&Region64> {
        let (_, r) = self.high64.range(..=addr).next_back()?;
        (addr < r.end()).then_some(r)
    }

    fn region64_mut(&mut self, addr: u64) -> Option<&mut Region64> {
        let (_, r) = self.high64.range_mut(..=addr).next_back()?;
        (addr < r.end()).then_some(r)
    }

    /// DosAllocMem in the 64-bit arena: first fit from 4 GB up.
    pub fn alloc64(&mut self, size: u64, flags: u32) -> Result<u64, VmError> {
        if size == 0 || size > MAX_OBJECT {
            return Err(VmError::InvalidParameter);
        }
        let size = size.next_multiple_of(PAGE64);
        let span = size.next_multiple_of(TILE64);
        let base = self.find64(span).ok_or(VmError::NoMemory)?;
        let state = if flags & pag::COMMIT != 0 {
            if flags & pag::GUARD != 0 { PageState::Guard } else { PageState::Committed }
        } else {
            PageState::Reserved
        };
        self.insert64(base, size, Page64::new(state, flags))?;
        Ok(base)
    }

    /// VirtualAlloc of a Windows program: an object of any size, reserved
    /// or committed as `flags` say, at `at` exactly (0: where there is room).
    pub fn reserve64(&mut self, at: u64, size: u64, flags: u32) -> Result<u64, VmError> {
        if size == 0 || size > ARENA64_TOP - ARENA64_BASE || at % TILE64 != 0 {
            return Err(VmError::InvalidParameter);
        }
        let size = size.next_multiple_of(PAGE64);
        let base = if at == 0 {
            self.find64(size.next_multiple_of(TILE64)).ok_or(VmError::NoMemory)?
        } else {
            let (at, end) = Self::range64(at, size)?;
            if self.high64.range(..end).next_back().is_some_and(|(_, r)| r.reserved_end() > at) {
                return Err(VmError::InvalidAddress);
            }
            at
        };
        let state = match flags & (pag::COMMIT | pag::GUARD) {
            0 | pag::GUARD => PageState::Reserved,
            pag::COMMIT => PageState::Committed,
            _ => PageState::Guard,
        };
        self.insert64(base, size, Page64::new(state, flags))?;
        Ok(base)
    }

    /// The base of the object `addr` is in.
    pub fn base64(&self, addr: u64) -> Option<u64> {
        self.region64(addr).map(|r| r.base)
    }

    /// First fit from 4 GB up for `span` bytes (whole tiles).
    fn find64(&self, span: u64) -> Option<u64> {
        let mut base = ARENA64_BASE;
        for r in self.high64.values() {
            if r.base >= base.checked_add(span)? {
                break;
            }
            base = base.max(r.reserved_end());
        }
        (base.checked_add(span)? <= ARENA64_TOP).then_some(base)
    }

    fn insert64(&mut self, base: u64, size: u64, page: Page64) -> Result<(), VmError> {
        let n = (size / PAGE64) as usize;
        let mut pages = Vec::new();
        pages.try_reserve_exact(n).map_err(|_| VmError::NoMemory)?;
        pages.resize(n, page);
        self.high64.insert(base, Region64 { kind: Kind64::Private, base, size, pages, file: None, shows: None });
        Ok(())
    }

    /// Room for an object the kernel makes (`kind` not Private); its pages
    /// come with [`AddressSpace::install64`].
    pub fn place64(&mut self, size: u64, kind: Kind64) -> Result<u64, VmError> {
        if size == 0 || size > MAX_OBJECT {
            return Err(VmError::InvalidParameter);
        }
        let size = size.next_multiple_of(PAGE64);
        // A free tile after it: running off its end must fault.
        let base = self.find64(size.next_multiple_of(TILE64) + TILE64).ok_or(VmError::NoMemory)?;
        self.insert64(base, size, Page64::new(PageState::Committed, pag::READ))?;
        self.high64.get_mut(&base).unwrap().kind = kind;
        Ok(base)
    }

    /// Another view, with an address of its own, of the `size` bytes at
    /// `addr` of shared memory the process has: Windows' MapViewOfFile,
    /// which never gives the same address twice. It is at `at` if that is
    /// not 0. Access `prot`.
    pub fn view64(&mut self, at: u64, addr: u32, size: u32, prot: u32) -> Result<u64, VmError> {
        let r = self.region(addr).ok_or(VmError::InvalidAddress)?;
        let Backing::Shared(of) = &r.backing else { return Err(VmError::InvalidAddress) };
        let first = addr - r.base;
        if of.device || addr % PAGE != 0 || size == 0 || first.checked_add(size).is_none_or(|e| e > of.size) {
            return Err(VmError::InvalidParameter);
        }
        let shown = Shown { of: of.clone(), first: (first / PAGE) as usize };
        let base = if at == 0 {
            self.place64(size as u64, Kind64::Shared)?
        } else {
            let base = self.reserve64(at, size as u64, 0)?;
            self.high64.get_mut(&base).unwrap().kind = Kind64::Shared;
            base
        };
        let r = self.high64.get_mut(&base).unwrap();
        r.pages.fill(Page64::new(PageState::Committed, prot));
        r.shows = Some(shown);
        Ok(base)
    }

    /// The end of a view: true if `base` is one's.
    pub fn end_view64(&mut self, base: u64) -> bool {
        self.high64.get(&base).is_some_and(|r| r.kind == Kind64::Shared) && self.release64(base).is_ok()
    }

    /// Map `frame` as page `index` of the object [`AddressSpace::place64`]
    /// made at `base`, with access `prot` and the page table bits `extra`
    /// (caching). Pages that are not executable get NO_EXEC. False: no
    /// memory for the page tables (the frame stays the caller's).
    pub fn install64(&mut self, base: u64, index: u64, frame: u64, prot: u32, extra: u64) -> bool {
        let root = self.root;
        let Some(r) = self.high64.get_mut(&base).filter(|r| r.kind != Kind64::Private && index < r.size / PAGE64) else { return false };
        let page = Page64::new(PageState::Committed, prot);
        let nx = if prot & pag::EXECUTE == 0 { paging::NO_EXEC } else { 0 };
        if !paging::map(root, base + index * PAGE64, frame, page.bits() | nx | extra) {
            return false;
        }
        r.pages[index as usize] = page;
        true
    }

    /// The frames of the object at `base` are not the address space's any
    /// more: they are never freed.
    pub fn disown64(&mut self, base: u64) {
        if let Some(r) = self.high64.get_mut(&base) {
            r.kind = Kind64::Foreign;
        }
    }

    /// Whether `[addr, end)` touches an object that is not the process's
    /// to change.
    fn kernels64(&self, addr: u64, end: u64) -> bool {
        self.high64.range(..end).rev().take_while(|(_, r)| r.end() > addr).any(|(_, r)| r.kind != Kind64::Private)
    }

    /// The page range `[addr, addr+size)` in the arena, checked.
    fn range64(addr: u64, size: u64) -> Result<(u64, u64), VmError> {
        let end = addr.checked_add(size).and_then(|e| e.checked_next_multiple_of(PAGE64)).ok_or(VmError::InvalidParameter)?;
        if size == 0 || addr % PAGE64 != 0 || addr < ARENA64_BASE || end > ARENA64_TOP {
            return Err(VmError::InvalidParameter);
        }
        Ok((addr, end))
    }

    /// mmap: zeroed memory with access `prot` (0: none), taken in as it is
    /// touched. `fixed`: at `hint`, in place of what is there; otherwise at
    /// `hint` if that is free, else where there is room. No size limit but
    /// the arena's.
    pub fn map64(&mut self, hint: u64, size: u64, prot: u32, fixed: bool) -> Result<u64, VmError> {
        if size == 0 || size > ARENA64_TOP - ARENA64_BASE {
            return Err(VmError::InvalidParameter);
        }
        let size = size.next_multiple_of(PAGE64);
        let page = Page64::new(PageState::Committed, prot);
        let wanted = Self::range64(hint, size);
        if fixed {
            let (at, end) = wanted?;
            if self.kernels64(at, end) {
                return Err(VmError::InvalidAddress);
            }
            // Inside one object (committing part of a reservation): the
            // object stays in one piece.
            if self.region64(at).is_some_and(|r| end <= r.end()) {
                self.drop_frames64(at, end);
                let r = self.region64_mut(at).unwrap();
                let first = ((at - r.base) / PAGE64) as usize;
                r.pages[first..first + (size / PAGE64) as usize].fill(page);
                return Ok(at);
            }
            self.unmap64(at, size)?;
            self.insert64(at, size, page)?;
            return Ok(at);
        }
        let at = match wanted {
            Ok((at, end)) if self.high64.range(..end).next_back().is_none_or(|(_, r)| r.end() <= at) => at,
            _ => self.find64(size.next_multiple_of(TILE64)).ok_or(VmError::NoMemory)?,
        };
        self.insert64(at, size, page)?;
        Ok(at)
    }

    /// munmap: free the pages of `[addr, addr+size)`, whatever objects they
    /// belong to (holes are fine). What is left of an object before and
    /// after the range stays.
    pub fn unmap64(&mut self, addr: u64, size: u64) -> Result<(), VmError> {
        let (addr, end) = Self::range64(addr, size)?;
        if self.kernels64(addr, end) {
            return Err(VmError::InvalidAddress);
        }
        // Room for the pieces first, so that running out of memory leaves
        // everything as it is.
        let hit: Vec<u64> = self.overlapping64(addr, end);
        let mut tails: Vec<(u64, Vec<Page64>)> = Vec::new();
        for b in &hit {
            let r = &self.high64[b];
            if r.end() > end {
                let from = ((end - r.base) / PAGE64) as usize;
                let mut t = Vec::new();
                t.try_reserve_exact(r.pages.len() - from).map_err(|_| VmError::NoMemory)?;
                t.extend_from_slice(&r.pages[from..]);
                tails.push((r.end() - end, t));
            }
        }
        self.drop_frames64(addr, end);
        for b in hit {
            if b >= addr {
                self.high64.remove(&b);
            } else if let Some(r) = self.high64.get_mut(&b) {
                r.size = addr - b;
                r.pages.truncate((r.size / PAGE64) as usize);
                r.pages.shrink_to_fit();
            }
        }
        for (size, pages) in tails {
            self.high64.insert(end, Region64 { kind: Kind64::Private, base: end, size, pages, file: None, shows: None });
        }
        Ok(())
    }

    /// The bases of the objects with pages in `[addr, end)`.
    fn overlapping64(&self, addr: u64, end: u64) -> Vec<u64> {
        let mut v: Vec<u64> = self.high64.range(..end).rev().take_while(|(_, r)| r.end() > addr).map(|(&b, _)| b).collect();
        v.reverse();
        v
    }

    /// Whether every page of `[addr, end)` belongs to an object.
    fn covered64(&self, addr: u64, end: u64) -> bool {
        let mut at = addr;
        while at < end {
            match self.region64(at) {
                Some(r) => at = r.end(),
                None => return false,
            }
        }
        true
    }

    /// Unmap and free the frames of `[addr, end)`.
    fn drop_frames64(&mut self, addr: u64, end: u64) {
        let mut frames = Freed::new(self);
        for b in self.overlapping64(addr, end) {
            let r = &self.high64[&b];
            let mut va = addr.max(r.base);
            let stop = end.min(r.end());
            while va < stop {
                if r.pages[((va - r.base) / PAGE64) as usize].state() != PageState::Reserved {
                    if let Some(old) = paging::unmap(self.root, va) {
                        frames.push(old);
                    }
                }
                va += PAGE64;
            }
        }
        drop(frames);
    }

    /// mprotect: the pages of `[addr, addr+size)` get access `prot` (0:
    /// none; what is in them stays). All of them must be in objects.
    /// Reserved pages stay reserved, with that access once committed.
    pub fn protect64(&mut self, addr: u64, size: u64, prot: u32) -> Result<(), VmError> {
        let (addr, end) = Self::range64(addr, size)?;
        let whole = |r: &Region64| matches!(r.kind, Kind64::File | Kind64::Shared) && addr >= r.base && end <= r.end();
        if !self.covered64(addr, end) || self.kernels64(addr, end) && !self.region64(addr).is_some_and(whole) {
            return Err(VmError::InvalidAddress);
        }
        let root = self.root;
        let mut changed = false;
        for b in self.overlapping64(addr, end) {
            let r = self.high64.get_mut(&b).unwrap();
            let (base, stop) = (r.base, end.min(r.end()));
            let mut va = addr.max(base);
            while va < stop {
                let p = &mut r.pages[((va - base) / PAGE64) as usize];
                p.set_prot(prot);
                changed |= apply(root, va, *p);
                va += PAGE64;
            }
        }
        if changed {
            self.shootdown();
        }
        Ok(())
    }

    /// madvise(MADV_DONTNEED): give back the frames of `[addr, addr+size)`;
    /// the pages stay and are zero when they are next touched.
    pub fn discard64(&mut self, addr: u64, size: u64) -> Result<(), VmError> {
        let (addr, end) = Self::range64(addr, size)?;
        if !self.covered64(addr, end) || self.kernels64(addr, end) {
            return Err(VmError::InvalidAddress);
        }
        self.drop_frames64(addr, end);
        Ok(())
    }

    /// DosFreeMem of an object in the 64-bit arena.
    pub fn free64(&mut self, base: u64) -> Result<(), VmError> {
        if self.high64.get(&base).is_none_or(|r| r.kind != Kind64::Private) {
            return Err(VmError::InvalidAddress);
        }
        self.release64(base)
    }

    /// Free an object, whoever made it (the kernel, or the process ends).
    pub fn release64(&mut self, base: u64) -> Result<(), VmError> {
        let r = self.high64.remove(&base).ok_or(VmError::InvalidAddress)?;
        if matches!(r.kind, Kind64::Foreign | Kind64::Shared) {
            for i in 0..r.size / PAGE64 {
                paging::unmap(self.root, r.base + i * PAGE64);
            }
            self.shootdown();
            return Ok(());
        }
        if r.file_shared() {
            let mut gone = Vec::new();
            for at in (0..r.size).step_by(PAGE as usize) {
                if paging::unmap(self.root, r.base + at).is_some() {
                    gone.push(at);
                }
            }
            self.shootdown();
            r.let_go(&gone);
            return Ok(());
        }
        let mut frames = Freed::new(self);
        for i in 0..r.size / PAGE64 {
            if r.pages[i as usize].state() == PageState::Reserved {
                // Never mapped while reserved (set_mem64 unmaps on decommit).
                continue;
            }
            if let Some(old) = paging::unmap(self.root, r.base + i * PAGE64) {
                frames.push(old);
            }
        }
        drop(frames);
        Ok(())
    }

    /// DosSetMem in the 64-bit arena.
    pub fn set_mem64(&mut self, addr: u64, size: u64, flags: u32) -> Result<(), VmError> {
        if size == 0 {
            return Err(VmError::InvalidParameter);
        }
        let root = self.root;
        let mut frames = Freed::new(self);
        let r = self.region64_mut(addr).filter(|r| matches!(r.kind, Kind64::Private | Kind64::File) || r.kind == Kind64::Shared && flags & pag::DECOMMIT == 0).filter(|r| flags & pag::DECOMMIT == 0 || !r.file_shared()).ok_or(VmError::InvalidAddress)?;
        let first = (addr - r.base) / PAGE64;
        let last = (addr + size - 1 - r.base) / PAGE64;
        if last >= r.size / PAGE64 {
            return Err(VmError::InvalidAddress);
        }
        let mut changed = false;
        for i in first..=last {
            let va = r.base + i * PAGE64;
            if let Some(s) = r.shows.as_ref().filter(|_| flags & pag::COMMIT != 0) {
                s.of.pages.lock()[s.first + i as usize] = PageState::Committed;
            }
            let p = &mut r.pages[i as usize];
            if flags & pag::DECOMMIT != 0 {
                p.set_state(PageState::Reserved);
                if let Some(old) = paging::unmap(root, va) {
                    changed = true;
                    frames.push(old);
                }
                continue;
            }
            if flags & pag::COMMIT != 0 {
                p.set_state(if flags & pag::GUARD != 0 { PageState::Guard } else { PageState::Committed });
            } else if flags & pag::GUARD != 0 && p.state() == PageState::Committed {
                p.set_state(PageState::Guard);
            }
            if flags & (pag::READ | pag::WRITE | pag::EXECUTE) != 0 {
                p.set_prot(flags);
            }
            changed |= apply(root, va, *p);
        }
        if changed {
            self.shootdown();
        }
        drop(frames);
        Ok(())
    }

    /// DosQueryMem in the 64-bit arena: the run of pages from `addr` (up
    /// to `max` bytes) with the same attributes, and those attributes.
    /// None outside the arena.
    pub fn query64(&self, addr: u64, max: u64) -> Option<(u64, u32)> {
        let addr = addr & !(PAGE64 - 1);
        if !in_arena(addr) {
            return None;
        }
        let Some(r) = self.region64(addr) else {
            let next = self.high64.range(addr..).next().map_or(ARENA64_TOP, |(&b, _)| b);
            return Some(((next - addr).min(max.max(PAGE64)), pag::FREE));
        };
        let first = ((addr - r.base) / PAGE64) as usize;
        let page = r.pages[first];
        let total = r.pages.len();
        let mut n = 1;
        while first + n < total && r.pages[first + n] == page && (n as u64 + 1) * PAGE64 <= max {
            n += 1;
        }
        let mut flags = page.prot();
        match page.state() {
            PageState::Committed => flags |= pag::COMMIT,
            PageState::Guard => flags |= pag::COMMIT | pag::GUARD,
            PageState::NoAccess => flags = pag::COMMIT,
            PageState::Reserved => {}
        }
        if addr == r.base {
            flags |= pag::BASE;
        }
        Some((n as u64 * PAGE64, flags))
    }

    /// A page fault (or kernel access) at `addr`, any user address: below
    /// 4 GB as `fault_in`, in the 64-bit arena its objects' pages.
    pub fn fault_in64(&mut self, addr: u64, write: bool) -> Fault {
        if addr <= u32::MAX as u64 {
            return self.fault_in(addr as u32, write);
        }
        let va = addr & !(PAGE64 - 1);
        loop {
            match self.fault_once64(addr, write) {
                Fault::Swapped => {
                    let e = paging::entry(self.root, va).unwrap_or(0);
                    let r = if crate::swap::is_swapped(e) { self.bring_in(va, e) } else { self.load_file(va) };
                    if let Err(f) = r {
                        return f;
                    }
                }
                Fault::NoMemory if self.wait_for_memory(va) => {}
                f => return f,
            }
        }
    }

    /// `page_bits` in the 64-bit arena.
    pub(crate) fn page_bits64(&self, va: u64) -> u64 {
        self.region64(va).map_or(0, |r| r.pages[((va - r.base) / PAGE64) as usize].bits())
    }

    fn fault_once64(&mut self, addr: u64, write: bool) -> Fault {
        let root = self.root;
        let Some(r) = self.region64_mut(addr) else { return Fault::Invalid };
        let i = ((addr - r.base) / PAGE64) as usize;
        let va = r.base + i as u64 * PAGE64;
        let page = r.pages[i];
        let kind = r.kind;
        if kind == Kind64::Foreign {
            // Always mapped: a fault there is an access it does not have.
            return Fault::Protection;
        }
        match page.state() {
            PageState::Reserved => return Fault::Invalid,
            PageState::Guard => {
                r.pages[i].set_state(PageState::Committed);
                apply(root, va, r.pages[i]);
                return Fault::Guard;
            }
            PageState::NoAccess => return Fault::Protection,
            PageState::Committed => {}
        }
        if (write && page.prot() & pag::WRITE == 0) || page.prot() == 0 {
            return Fault::Protection;
        }
        if let Some(e) = paging::entry(root, va) {
            if e & PRESENT != 0 {
                return if write && e & WRITABLE == 0 { Fault::Protection } else { Fault::Resolved };
            }
            if crate::swap::is_swapped(e) {
                return Fault::Swapped;
            }
        }
        if crate::vmfile::loads(kind, page.state()) {
            // (From its file.)
            return if self.is_file64(va) { Fault::Swapped } else { Fault::Invalid };
        }
        if kind == Kind64::Fixed {
            return Fault::Protection;
        }
        let shown = r.shows.as_ref().map(|s| (s.of.pages.lock()[s.first + i], s.of.frame(s.first + i)));
        let frame = match shown {
            None => phys::alloc_user(),
            Some((PageState::Committed, f)) => f,
            Some(_) => return Fault::Invalid,
        };
        let Some(frame) = frame else { return Fault::NoMemory };
        if !paging::map(root, va, frame, page.bits()) {
            if shown.is_none() {
                phys::free(frame);
            }
            return Fault::NoMemory;
        }
        Fault::Resolved
    }

    /// The guard page at `page` was committed: the page below becomes the
    /// guard page (as `guard_below`), any user address.
    pub fn guard_below64(&mut self, page: u64) {
        if page <= u32::MAX as u64 {
            return self.guard_below(page as u32);
        }
        let below = page - PAGE64;
        let Some(r) = self.region64_mut(below) else { return };
        let i = ((below - r.base) / PAGE64) as usize;
        if r.pages[i].state() == PageState::Reserved {
            // (With the access of the page before it: a stack may have been
            // reserved with none, as Cygwin's are.)
            let prot = r.pages.get(i + 1).map_or(0, |p| p.prot());
            r.pages[i].set_state(PageState::Guard);
            if prot != 0 {
                r.pages[i].set_prot(prot);
            }
        }
        let (base, end) = (r.base, r.end());
        // (Only for the running process's memory.)
        let Some(t) = crate::task::sched::current_opt() else { return };
        if let Some(p) = t.process().filter(|p| p.cr3 == self.root) {
            crate::api::win64::stack_grew64(self, &p, &t, page, base..end);
        }
    }

    /// `check` for any user address: `[addr, addr+len)` accessible (and
    /// faulted in), entirely below 4 GB or entirely in the 64-bit arena.
    pub fn check64(&mut self, addr: u64, len: u64, write: bool) -> bool {
        if len == 0 {
            return true;
        }
        let Some(end) = addr.checked_add(len) else { return false };
        if end <= 1 << 32 {
            return len <= u32::MAX as u64 && self.check(addr as u32, len as u32, write);
        }
        if !in_arena(addr) || end > ARENA64_TOP {
            return false;
        }
        let mut p = addr & !(PAGE64 - 1);
        while p < end {
            match self.fault_in64(p, write) {
                Fault::Resolved => {}
                Fault::Guard => {
                    self.guard_below64(p);
                    if self.fault_in64(p, write) != Fault::Resolved {
                        return false;
                    }
                }
                _ => return false,
            }
            p += PAGE64;
        }
        true
    }

    /// Copy bytes out of user memory at any user address.
    pub fn read_bytes64(&mut self, addr: u64, out: &mut [u8]) -> bool {
        if addr.saturating_add(out.len() as u64) <= 1 << 32 {
            return self.read_bytes(addr as u32, out);
        }
        if !self.check64(addr, out.len() as u64, false) {
            return false;
        }
        self.copy64(addr, out.len(), |pa, done, n| unsafe {
            core::ptr::copy_nonoverlapping(phys::phys_to_virt(pa), out[done..].as_mut_ptr(), n)
        })
    }

    /// Copy bytes into user memory at any user address.
    pub fn write_bytes64(&mut self, addr: u64, data: &[u8]) -> bool {
        if addr.saturating_add(data.len() as u64) <= 1 << 32 {
            return self.write_bytes(addr as u32, data);
        }
        if !self.check64(addr, data.len() as u64, true) {
            return false;
        }
        if self.is_file64(addr) {
            // Not through the page table: it is to be written to the file.
            let mut va = addr & !(PAGE64 - 1);
            while va < addr + data.len() as u64 {
                if let Some(e) = self.resident(va).and_then(|_| paging::entry(self.root, va)) {
                    paging::set_entry(self.root, va, e | paging::DIRTY);
                }
                va += PAGE64;
            }
        }
        self.copy64(addr, data.len(), |pa, done, n| unsafe {
            core::ptr::copy_nonoverlapping(data[done..].as_ptr(), phys::phys_to_virt(pa), n)
        })
    }

    /// Walk the present pages of `[addr, addr+len)`, page by page.
    fn copy64(&mut self, addr: u64, len: usize, mut f: impl FnMut(u64, usize, usize)) -> bool {
        let mut done = 0usize;
        while done < len {
            let va = addr + done as u64;
            let Some(pa) = self.resident(va) else { return false };
            let n = (PAGE as usize - (va as usize & 0xfff)).min(len - done);
            f(pa, done, n);
            done += n;
        }
        true
    }

    /// Release everything in the 64-bit arena (the process ends).
    pub(crate) fn free_all64(&mut self) {
        let bases: Vec<u64> = self.high64.keys().copied().collect();
        for b in bases {
            let _ = self.release64(b);
        }
    }

    /// Bytes committed in the 64-bit arena (for the log and tests).
    pub fn committed64(&self) -> u64 {
        self.high64.values().map(|r| r.pages.iter().filter(|p| p.state() != PageState::Reserved && p.prot() != 0).count() as u64 * PAGE64).sum()
    }
}
