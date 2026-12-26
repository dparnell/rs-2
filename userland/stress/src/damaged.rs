//! Calls with damaged or impossible data that once hurt the kernel or
//! other objects (most were found by `STRESS fuzz`): each must end in an
//! error, soon, and change nothing.

use alloc::string::String;
use core::ptr::null_mut;

use os2::*;

use crate::{check, ms};

unsafe extern "C" {
    #[link_name = "DOSCALLS.298"]
    fn DosAliasMem(pb: *mut u8, cb: u32, ppb: *mut *mut u8, fl: u32) -> u32;
}

const RW: u32 = PAG_READ | PAG_WRITE | PAG_COMMIT;

/// A DosSubSetMem heap whose free list the program has damaged.
fn sub_heap() {
    unsafe {
        let mut p = null_mut();
        DosAllocMem(&mut p, 0x1000, RW);
        let ok = DosSubSetMem(p, DOSSUB_INIT, 0x1000) == 0;
        let (mut a, mut b) = (null_mut(), null_mut());
        let ok = ok && DosSubAllocMem(p, &mut a, 64) == 0 && DosSubAllocMem(p, &mut b, 64) == 0 && DosSubFreeMem(p, a, 64) == 0;
        check("sub-allocation works", ok);
        // The first free block's link: to itself.
        let head = p.add(12) as *mut u32;
        let first = *head;
        (p.add(first as usize) as *mut u32).write_volatile(first);
        let mut c = null_mut();
        let (r1, r2) = (DosSubAllocMem(p, &mut c, 0x800), DosSubFreeMem(p, b, 64));
        check("a free list that is a ring is an error", r1 == 532 && r2 == 532);
        head.write_volatile(0xffff_fff0);
        check("a free list that leaves the heap is an error", DosSubAllocMem(p, &mut c, 64) == 532);
        DosFreeMem(p);
    }
}

/// Is `p` free address space?
unsafe fn free(p: *mut u8) -> bool {
    let (mut cb, mut fl) = (0x1000, 0);
    unsafe { DosQueryMem(p, &mut cb, &mut fl) == 0 && fl & 0x4000 != 0 }
}

/// An alias must not outlive the pages it shows.
fn aliases() {
    unsafe {
        let (mut p, mut a) = (null_mut(), null_mut());
        DosAllocMem(&mut p, 0x3000, RW);
        let rc = DosAliasMem(p, 0x3000, &mut a, 0);
        p.add(0x2000).write_volatile(7);
        check("an alias shows the object", rc == 0 && a.add(0x2000).read_volatile() == 7);
        DosFreeMem(p);
        check("an alias goes with its object", free(a));
        DosAllocMem(&mut p, 0x3000, RW);
        DosAliasMem(p, 0x3000, &mut a, 0);
        DosSetMem(p.add(0x1000), 0x1000, PAG_DECOMMIT);
        check("an alias goes with a page of it", free(a));
        DosFreeMem(p);
    }
}

/// Sizes that wrap around the address space.
fn sizes() {
    unsafe {
        let mut p = null_mut();
        let mut ok = true;
        for size in [0xffff_f001u32, 0xffff_0001, 0xffff_ffff, 0xfffe_f000] {
            ok &= DosAllocMem(&mut p, size, PAG_READ) != 0;
            ok &= DosAllocSharedMem(&mut p, null_mut(), size, PAG_READ | PAG_WRITE | OBJ_GETTABLE) != 0;
        }
        check("objects of nearly 4 GB are an error", ok);
        DosAllocMem(&mut p, 0x2000, RW);
        p.write_volatile(3);
        let ok = DosSetMem(p, 0u32.wrapping_sub(p as u32), PAG_DECOMMIT) != 0 && DosSetMem(p, 0xffff_ffff, PAG_READ) != 0;
        check("DosSetMem beyond the object is an error", ok && p.read_volatile() == 3);
        DosFreeMem(p);
    }
}

/// A wildcard with many stars against a name that nearly matches (as long
/// a one as every file system takes).
fn wildcards() {
    unsafe {
        let name = String::from("C:\\AAAAAAAA.AAA\0");
        let (mut h, mut act) = (0, 0);
        let rc = DosOpen(name.as_ptr(), &mut h, &mut act, 0, 0, 0x11, 0x12, null_mut());
        DosClose(h);
        let spec = String::from("C:\\") + &"*a".repeat(40) + "*b\0";
        let mut buf = [0u32; 128];
        let (mut dir, mut n) = (0xffff_ffff, 1);
        let t = ms();
        let r = DosFindFirst(spec.as_ptr(), &mut dir, 0, buf.as_mut_ptr() as *mut u8, 512, &mut n, 1);
        let t = ms().wrapping_sub(t);
        if r == 0 {
            DosFindClose(dir);
        }
        DosDelete(name.as_ptr());
        if rc != 0 || r == 0 || t >= 1000 {
            println!("  open rc {rc}, find rc {r}, {t} ms");
        }
        check("a wildcard with 40 stars takes no time", rc == 0 && r != 0 && t < 1000);
    }
}

pub fn run() {
    sub_heap();
    aliases();
    sizes();
    wildcards();
}
