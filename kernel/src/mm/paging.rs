//! 4-level page tables.

use super::phys::{self, phys_to_virt};
use crate::arch;

pub const PRESENT: u64 = 1 << 0;
pub const WRITABLE: u64 = 1 << 1;
pub const USER: u64 = 1 << 2;
pub const WRITE_THROUGH: u64 = 1 << 3;
pub const NO_CACHE: u64 = 1 << 4;
pub const ACCESSED: u64 = 1 << 5;
pub const DIRTY: u64 = 1 << 6;
pub const HUGE: u64 = 1 << 7;
pub const GLOBAL: u64 = 1 << 8;
/// Software bits (ignored by the CPU).
/// A process's own copy of a page of a shared object (patched code).
pub const SW_COW: u64 = 1 << 9;
pub const SW_SHARED: u64 = 1 << 10;
pub const NO_EXEC: u64 = 1 << 63;

pub const ADDR_MASK: u64 = 0x000f_ffff_ffff_f000;

fn table(phys: u64) -> &'static mut [u64; 512] {
    unsafe { &mut *(phys_to_virt(phys) as *mut [u64; 512]) }
}

fn idx(va: u64, level: u32) -> usize {
    ((va >> (12 + 9 * level)) & 511) as usize
}

/// Walk to the level-1 entry for `va`, creating tables if `create`.
/// Intermediate entries get `inter` flags (USER for user mappings).
fn walk(root: u64, va: u64, create: bool, inter: u64) -> Option<&'static mut u64> {
    let mut t = root;
    for level in (1..4).rev() {
        let e = &mut table(t)[idx(va, level)];
        if *e & PRESENT == 0 {
            if !create {
                return None;
            }
            let p = phys::alloc()?;
            // The zeroed table before the entry that publishes it (other
            // CPUs walk the tables without the space lock).
            core::sync::atomic::compiler_fence(core::sync::atomic::Ordering::Release);
            unsafe { (e as *mut u64).write_volatile(p | PRESENT | WRITABLE | inter) };
        } else {
            if *e & HUGE != 0 {
                return None;
            }
            // Lookups (inter 0) do not write.
            if *e & inter != inter {
                *e |= inter;
            }
        }
        t = *e & ADDR_MASK;
    }
    Some(&mut table(t)[idx(va, 0)])
}

/// Map one 4 KB page. Returns false if out of memory.
pub fn map(root: u64, va: u64, pa: u64, flags: u64) -> bool {
    let inter = flags & USER;
    match walk(root, va, true, inter) {
        Some(e) => {
            crate::swap::release(*e);
            *e = (pa & ADDR_MASK) | flags | PRESENT;
            if root == current_root() {
                arch::invlpg(va);
            }
            true
        }
        None => false,
    }
}

/// Remove a mapping; returns the old entry if a page was there (one
/// swapped out gives its place in the swap file back).
pub fn unmap(root: u64, va: u64) -> Option<u64> {
    let e = walk(root, va, false, 0)?;
    let old = *e;
    *e = 0;
    crate::swap::release(old);
    if root == current_root() {
        arch::invlpg(va);
    }
    (old & PRESENT != 0).then_some(old)
}

/// The level-1 entry for `va`, if its tables exist.
pub fn entry(root: u64, va: u64) -> Option<u64> {
    walk(root, va, false, 0).map(|e| *e)
}

/// The pages from `lo` to `hi` that are in memory and those in the swap
/// file.
pub fn count(root: u64, lo: u64, hi: u64) -> (u64, u64) {
    let (mut present, mut swapped) = (0, 0);
    let mut va = lo;
    'next: while va < hi {
        let mut t = root;
        for level in (1..4).rev() {
            let e = table(t)[idx(va, level)];
            if e & PRESENT == 0 || e & HUGE != 0 {
                // No tables for all this entry spans.
                let span = 1u64 << (12 + 9 * level);
                let end = (va & !(span - 1)) + span;
                if e & PRESENT != 0 {
                    present += (end.min(hi) - va) >> 12;
                }
                va = end;
                continue 'next;
            }
            t = e & ADDR_MASK;
        }
        let end = ((va | 0x1f_ffff) + 1).min(hi);
        while va < end {
            let e = table(t)[idx(va, 0)];
            present += (e & PRESENT != 0) as u64;
            swapped += crate::swap::is_swapped(e) as u64;
            va += 4096;
        }
    }
    (present, swapped)
}

/// Call `f` with every level-1 entry in `[lo, hi)` that is not empty.
/// The caller flushes what it changes.
pub fn for_each(root: u64, lo: u64, hi: u64, f: &mut dyn FnMut(u64, &mut u64)) {
    let mut va = lo;
    'next: while va < hi {
        let mut t = root;
        for level in (1..4).rev() {
            let e = table(t)[idx(va, level)];
            if e & PRESENT == 0 || e & HUGE != 0 {
                let span = 1u64 << (12 + 9 * level);
                va = (va & !(span - 1)) + span;
                continue 'next;
            }
            t = e & ADDR_MASK;
        }
        let end = ((va | 0x1f_ffff) + 1).min(hi);
        while va < end {
            let e = &mut table(t)[idx(va, 0)];
            if *e != 0 {
                f(va, e);
            }
            va += 4096;
        }
    }
}

/// Update flags of an existing mapping.
pub fn set_entry(root: u64, va: u64, value: u64) -> bool {
    match walk(root, va, false, 0) {
        Some(e) => {
            *e = value;
            if root == current_root() {
                arch::invlpg(va);
            }
            true
        }
        None => false,
    }
}

pub fn translate(root: u64, va: u64) -> Option<u64> {
    let e = entry(root, va)?;
    (e & PRESENT != 0).then(|| (e & ADDR_MASK) | (va & 0xfff))
}

/// The address space this CPU runs: the process's own root even while CR3
/// holds this CPU's copies for thread-local memory (mm::tlm).
pub fn current_root() -> u64 {
    match crate::smp::this().space_root.load(core::sync::atomic::Ordering::Relaxed) {
        0 => arch::read_cr3() & ADDR_MASK,
        r => r,
    }
}

static mut KERNEL_ROOT: u64 = 0;

pub fn kernel_root() -> u64 {
    unsafe { KERNEL_ROOT }
}

/// Take over the loader's tables: drop the identity map and make sure every
/// kernel-half PML4 slot exists, so address spaces can share them.
pub fn init() {
    let root = arch::read_cr3() & ADDR_MASK;
    unsafe { KERNEL_ROOT = root };
    let t = table(root);
    for e in t[..256].iter_mut() {
        *e = 0;
    }
    for e in t[256..].iter_mut() {
        if *e & PRESENT == 0 {
            *e = phys::alloc().expect("page table") | PRESENT | WRITABLE;
        }
    }
    unsafe { arch::write_cr3(root) };
    // Enable NX (EFER.NXE) and global pages.
    unsafe {
        let efer = arch::rdmsr(0xc000_0080);
        arch::wrmsr(0xc000_0080, efer | 1 << 11);
    }
}

/// Create a new address space sharing the kernel half.
pub fn new_root() -> Option<u64> {
    let p = phys::alloc()?;
    let src = table(kernel_root());
    let dst = table(p);
    dst[256..].copy_from_slice(&src[256..]);
    Some(p)
}

/// Free the user half of an address space (page tables only; the caller
/// releases mapped frames).
pub fn free_user_tables(root: u64) {
    fn free_level(t: u64, level: u32) {
        if level > 0 {
            for &e in table(t).iter() {
                if e & PRESENT != 0 && e & HUGE == 0 {
                    free_level(e & ADDR_MASK, level - 1);
                }
            }
        }
        phys::free(t);
    }
    let t = table(root);
    for i in 0..256 {
        if t[i] & PRESENT != 0 {
            free_level(t[i] & ADDR_MASK, 2);
            t[i] = 0;
        }
    }
}

const MSR_PAT: u32 = 0x277;

/// What a page with [`WRITE_THROUGH`] alone is, once [`write_combine`] has
/// set it up: write-combining (the PAT's second entry; the others stay as
/// the processor starts with them).
const PAT: u64 = 0x0007_0406_0007_0106;

/// Make the physical map of `phys..phys + size` (the boot screen, a device's
/// memory) write-combining: many pixels per bus write, where firmware leaves
/// such memory uncached and each pixel is a write of its own. Boot processor,
/// before the others start: they take its PAT over (smp.rs).
pub fn write_combine(phys: u64, size: u64) {
    if arch::cpuid(1, 0).3 & 1 << 16 == 0 || size == 0 {
        return;
    }
    let (start, end) = (phys & !0xfff, (phys + size).next_multiple_of(4096));
    let root = kernel_root();
    let mut pa = start;
    while pa < end {
        let va = bootinfo::PHYS_MAP_BASE + pa;
        let mut t = root;
        let mut level = 3u32;
        loop {
            let e = &mut table(t)[idx(va, level)];
            if *e & PRESENT == 0 {
                return;
            }
            let span = 1u64 << (12 + 9 * level);
            let whole = pa & (span - 1) == 0 && pa + span <= end;
            if level == 0 || (level == 1 && *e & HUGE != 0 && whole) {
                *e = *e & !NO_CACHE | WRITE_THROUGH;
                pa += span;
                break;
            }
            if *e & HUGE != 0 {
                // In 512 parts.
                let Some(p) = phys::alloc() else { return };
                let (base, mut flags) = (*e & ADDR_MASK & !(span - 1), *e & !ADDR_MASK);
                if level == 1 {
                    flags &= !HUGE;
                }
                for (i, n) in table(p).iter_mut().enumerate() {
                    *n = (base + i as u64 * (span >> 9)) | flags;
                }
                *e = p | PRESENT | WRITABLE;
            }
            t = *e & ADDR_MASK;
            level -= 1;
        }
    }
    unsafe {
        core::arch::asm!("wbinvd");
        arch::wrmsr(MSR_PAT, PAT);
        flush_all();
        core::arch::asm!("wbinvd");
    }
}

/// Whether the physical map has all of `phys..phys + size`.
pub fn direct_mapped(phys: u64, size: u64) -> bool {
    let root = kernel_root();
    (phys >> 21..=(phys + size.max(1) - 1) >> 21).all(|m| {
        let va = bootinfo::PHYS_MAP_BASE + (m << 21);
        let mut t = root;
        for level in [3, 2, 1] {
            let e = table(t)[idx(va, level)];
            if e & PRESENT == 0 {
                return false;
            }
            if e & HUGE != 0 {
                return true;
            }
            t = e & ADDR_MASK;
        }
        true
    })
}

/// [`write_combine`] when the other processors run: they forget what they
/// remember of it too.
pub fn write_combine_more(phys: u64, size: u64) {
    write_combine(phys, size);
    crate::smp::tlb_shootdown(!0);
}

/// Every translation this processor remembers, the global ones too.
unsafe fn flush_all() {
    let cr4: u64;
    core::arch::asm!("mov {}, cr4", out(reg) cr4);
    core::arch::asm!("mov cr4, {}", in(reg) cr4 & !(1 << 7));
    arch::write_cr3(arch::read_cr3());
    core::arch::asm!("mov cr4, {}", in(reg) cr4);
}
