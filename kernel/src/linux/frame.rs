//! Page frames with a count of who uses them: page table entries, files in
//! memory, and whoever holds a [`Frame`].

use alloc::vec::Vec;
use core::sync::atomic::{AtomicU32, Ordering};

use crate::mm::phys::{self, phys_to_virt};
use crate::sync::{Once, SpinLock};

/// A count for every frame of the machine, made when the first Linux
/// program starts.
static COUNTS: Once<Vec<AtomicU32>> = Once::new();

pub fn init() -> bool {
    static MAKING: SpinLock<()> = SpinLock::new(());
    if COUNTS.get().is_some() {
        return true;
    }
    let n = phys::total_frames() as usize;
    let mut v = Vec::new();
    if v.try_reserve_exact(n).is_err() {
        return false;
    }
    v.resize_with(n, || AtomicU32::new(0));
    let _g = MAKING.lock();
    if COUNTS.get().is_none() {
        COUNTS.set(v);
    }
    true
}

fn count(pa: u64) -> &'static AtomicU32 {
    &COUNTS.get().expect("linux::frame::init")[(pa >> 12) as usize]
}

/// Nothing is left: files' pages that are on the disk too make room.
fn short() -> bool {
    super::volume::reclaim(256) + super::volume::reclaim(256) > 0
}

/// One reference to a page frame; the last one frees it.
pub struct Frame(u64);

impl Frame {
    pub fn zeroed() -> Option<Frame> {
        let pa = phys::alloc_user().or_else(|| short().then(phys::alloc_user).flatten())?;
        count(pa).store(1, Ordering::Relaxed);
        Some(Frame(pa))
    }

    pub fn copied(&self) -> Option<Frame> {
        let pa = phys::alloc_user_unzeroed().or_else(|| short().then(phys::alloc_user_unzeroed).flatten())?;
        unsafe { core::ptr::copy_nonoverlapping(phys_to_virt(self.0), phys_to_virt(pa), 4096) };
        count(pa).store(1, Ordering::Relaxed);
        Some(Frame(pa))
    }

    pub fn pa(&self) -> u64 {
        self.0
    }

    /// The reference goes into a page table entry.
    pub fn into_raw(self) -> u64 {
        let pa = self.0;
        core::mem::forget(self);
        pa
    }

    /// The reference a page table entry held.
    pub unsafe fn from_raw(pa: u64) -> Frame {
        Frame(pa)
    }

    /// Another reference to the frame a page table entry holds.
    pub unsafe fn another(pa: u64) -> Frame {
        count(pa).fetch_add(1, Ordering::Relaxed);
        Frame(pa)
    }

    /// Whether the entry that holds `pa` is the only reference.
    pub fn sole(pa: u64) -> bool {
        count(pa).load(Ordering::Acquire) == 1
    }
}

impl Clone for Frame {
    fn clone(&self) -> Frame {
        unsafe { Frame::another(self.0) }
    }
}

impl Drop for Frame {
    fn drop(&mut self) {
        if count(self.0).fetch_sub(1, Ordering::AcqRel) == 1 {
            phys::free(self.0);
        }
    }
}

impl linux_support::fs::Page for Frame {
    fn zeroed() -> Option<Self> {
        Frame::zeroed()
    }
    fn copy(&self) -> Option<Self> {
        self.copied()
    }
    fn users(&self) -> u32 {
        count(self.0).load(Ordering::Acquire)
    }
    fn read(&self, off: usize, out: &mut [u8]) {
        assert!(off + out.len() <= 4096);
        unsafe { core::ptr::copy_nonoverlapping(phys_to_virt(self.0).add(off), out.as_mut_ptr(), out.len()) };
    }
    fn write(&self, off: usize, data: &[u8]) {
        assert!(off + data.len() <= 4096);
        unsafe { core::ptr::copy_nonoverlapping(data.as_ptr(), phys_to_virt(self.0).add(off), data.len()) };
    }
}
