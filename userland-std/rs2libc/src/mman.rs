//! Memory mappings: mmap, munmap, mprotect, madvise.
//!
//! In 64-bit programs mappings are in the 64-bit arena above 4 GB, through
//! calls of rs2's own (RS2API 722-725, kernel/src/vm64.rs) that work on any
//! range of pages as Unix's do: a reservation (PROT_NONE) takes no memory,
//! parts of it can be given access, replaced (MAP_FIXED) and unmapped.
//! Memory comes zeroed, a page at a time as it is touched.
//!
//! One kind is below 4 GB: small PROT_NONE mappings without MAP_NORESERVE,
//! which become stacks (the stacker crate). The OS/2 API takes what is on
//! the stack only there.
//!
//! In 32-bit programs a mapping is a memory object (DosAllocMem), always
//! readable and writable, and munmap releases the whole of it.
//!
//! A file is read into its mapping, and writes to the mapping do not reach
//! the file, MAP_SHARED or not.

use core::ffi::{c_int, c_void};

use libc::size_t;

use crate::errno::{fail, fail_os2};
use crate::sys::*;

/// Read `len` bytes of `fd` from `off` to `p`, as far as the file goes.
unsafe fn read_in(p: *mut u8, len: usize, fd: c_int, off: i64) -> bool {
    let mut done = 0;
    while done < len {
        let n = unsafe { crate::file::pread64(fd, p.add(done) as *mut c_void, len - done, off + done as i64) };
        if n < 0 {
            return false;
        }
        if n == 0 {
            break;
        }
        done += n as usize;
    }
    true
}

#[cfg(target_arch = "x86")]
mod imp {
    use super::*;

    pub unsafe fn map(_addr: usize, len: usize, _prot: c_int, flags: c_int, fd: c_int, off: i64) -> *mut c_void {
        if flags & libc::MAP_FIXED != 0 {
            fail(libc::EINVAL);
            return libc::MAP_FAILED;
        }
        let mut p = core::ptr::null_mut();
        let rc = unsafe { alloc_any(&mut p, len as u32) };
        if rc != 0 {
            fail_os2(rc);
            return libc::MAP_FAILED;
        }
        if flags & libc::MAP_ANONYMOUS == 0 && !unsafe { read_in(p, len, fd, off) } {
            unsafe { DosFreeMem(p) };
            return libc::MAP_FAILED;
        }
        p as *mut c_void
    }

    pub unsafe fn unmap(addr: usize, _len: usize) -> c_int {
        // Only whole mappings can be released (DosFreeMem takes the base).
        unsafe { DosFreeMem(addr as *mut u8) };
        0
    }

    pub unsafe fn protect(_addr: usize, _len: usize, _prot: c_int) -> c_int {
        0
    }

    pub unsafe fn discard(_addr: usize, _len: usize) -> c_int {
        0
    }
}

#[cfg(target_arch = "x86_64")]
mod imp {
    use super::*;
    use alloc::vec::Vec;

    use crate::spin::SpinLock;

    const PAGE: usize = 4096;
    const HIGH: usize = 1 << 32;
    /// PROT_NONE mappings up to this size are taken for stacks.
    const STACK_MAX: usize = 256 << 20;

    /// A mapping below 4 GB: a memory object, and how much of it is mapped.
    struct Low {
        base: usize,
        len: usize,
        left: usize,
    }
    static LOW: SpinLock<Vec<Low>> = SpinLock::new(Vec::new());
    /// Mappings of files above 4 GB: their pages cannot be discarded, as
    /// nothing would read them in again.
    static FILES: SpinLock<Vec<(usize, usize)>> = SpinLock::new(Vec::new());

    fn pages(n: usize) -> Option<usize> {
        Some(n.checked_add(PAGE - 1)? & !(PAGE - 1))
    }

    fn access(prot: c_int) -> u32 {
        (if prot & libc::PROT_READ != 0 { PAG_READ } else { 0 })
            | if prot & libc::PROT_WRITE != 0 { PAG_READ | PAG_WRITE } else { 0 }
            | if prot & libc::PROT_EXEC != 0 { PAG_READ | PAG_EXECUTE } else { 0 }
    }

    fn fail_map(rc: u32) -> *mut c_void {
        if rc == 87 { fail(libc::EINVAL) } else { fail(libc::ENOMEM) };
        libc::MAP_FAILED
    }

    /// Whether `[addr, addr+len)` is in a mapping below 4 GB.
    fn in_low(addr: usize, len: usize) -> bool {
        LOW.lock().iter().any(|m| addr >= m.base && addr + len <= m.base + m.len)
    }

    /// Access to pages of a mapping below 4 GB. An OS/2 object has no
    /// committed pages without access: they become read-only.
    unsafe fn low_access(addr: usize, len: usize, prot: c_int) -> u32 {
        if prot == libc::PROT_NONE {
            // Fails on pages not committed: they have no access already.
            unsafe { DosSetMem(addr as *mut u8, len as u32, PAG_READ) };
            return 0;
        }
        unsafe { DosSetMem(addr as *mut u8, len as u32, access(prot) | PAG_COMMIT) }
    }

    unsafe fn map_low(len: usize, prot: c_int) -> *mut c_void {
        let mut p = core::ptr::null_mut();
        let commit = if prot == libc::PROT_NONE { 0 } else { PAG_COMMIT };
        let rc = unsafe { DosAllocMem(&mut p, len as u32, PAG_READ | PAG_WRITE | commit) };
        if rc != 0 {
            return fail_map(rc);
        }
        LOW.lock().push(Low { base: p as usize, len, left: len });
        p as *mut c_void
    }

    pub unsafe fn map(addr: usize, len: usize, prot: c_int, flags: c_int, fd: c_int, off: i64) -> *mut c_void {
        let Some(len) = pages(len) else { return fail_map(8) };
        let anon = flags & libc::MAP_ANONYMOUS != 0;
        let fixed = flags & libc::MAP_FIXED != 0;
        if fixed && addr % PAGE != 0 {
            return fail_map(87);
        }
        // A file is read in first, then gets its access.
        let first = if anon { prot } else { libc::PROT_READ | libc::PROT_WRITE };
        let p = if fixed && addr < HIGH {
            if !in_low(addr, len) {
                return fail_map(87);
            }
            let rc = unsafe {
                match DosSetMem(addr as *mut u8, len as u32, PAG_DECOMMIT) {
                    0 if first != libc::PROT_NONE => low_access(addr, len, first),
                    rc => rc,
                }
            };
            if rc != 0 {
                return fail_map(rc);
            }
            addr as *mut c_void
        } else if anon && !fixed && prot == libc::PROT_NONE && flags & libc::MAP_NORESERVE == 0 && len <= STACK_MAX {
            return unsafe { map_low(len, prot) };
        } else {
            let mut at = 0usize;
            let rc = unsafe { Rs2VmMap(&mut at, addr, len, access(first), fixed as u32) };
            if rc != 0 {
                return fail_map(rc);
            }
            forget_file(at, len);
            at as *mut c_void
        };
        if !anon {
            if !unsafe { read_in(p as *mut u8, len, fd, off) } {
                let e = unsafe { *crate::errno::__errno_location() };
                unsafe {
                    unmap(p as usize, len);
                    *crate::errno::__errno_location() = e;
                }
                return libc::MAP_FAILED;
            }
            if p as usize >= HIGH {
                FILES.lock().push((p as usize, p as usize + len));
            }
            if prot != first {
                unsafe { protect(p as usize, len, prot) };
            }
        }
        p
    }

    /// `[at, at+len)` no longer maps a file.
    fn forget_file(at: usize, len: usize) {
        let (a, b) = (at, at + len);
        let mut f = FILES.lock();
        let mut i = 0;
        while i < f.len() {
            let (s, e) = f[i];
            if e <= a || s >= b {
                i += 1;
                continue;
            }
            f.swap_remove(i);
            if s < a {
                f.push((s, a));
            }
            if e > b {
                f.push((b, e));
            }
        }
    }

    pub unsafe fn unmap(addr: usize, len: usize) -> c_int {
        let Some(len) = pages(len).filter(|&l| l != 0 && addr % PAGE == 0) else { return fail(libc::EINVAL) };
        if addr >= HIGH {
            let rc = unsafe { Rs2VmUnmap(addr, len) };
            if rc != 0 {
                return if rc == 87 { fail(libc::EINVAL) } else { fail(libc::ENOMEM) };
            }
            forget_file(addr, len);
            return 0;
        }
        let mut l = LOW.lock();
        let Some(i) = l.iter().position(|m| addr >= m.base && addr + len <= m.base + m.len) else {
            return fail(libc::EINVAL);
        };
        // The object goes when all of it is unmapped; until then its pages.
        l[i].left = l[i].left.saturating_sub(len);
        let rc = if l[i].left == 0 {
            let m = l.swap_remove(i);
            unsafe { DosFreeMem(m.base as *mut u8) }
        } else {
            unsafe { DosSetMem(addr as *mut u8, len as u32, PAG_DECOMMIT) }
        };
        if rc != 0 { fail_os2(rc) } else { 0 }
    }

    pub unsafe fn protect(addr: usize, len: usize, prot: c_int) -> c_int {
        let Some(len) = pages(len).filter(|_| addr % PAGE == 0) else { return fail(libc::EINVAL) };
        if len == 0 {
            return 0;
        }
        let rc = if addr >= HIGH {
            unsafe { Rs2VmProtect(addr, len, access(prot)) }
        } else if in_low(addr, len) {
            unsafe { low_access(addr, len, prot) }
        } else {
            // The heap or a stack below 4 GB: left as it is.
            0
        };
        if rc != 0 { fail(libc::ENOMEM) } else { 0 }
    }

    pub unsafe fn discard(addr: usize, len: usize) -> c_int {
        let Some(len) = pages(len).filter(|_| addr % PAGE == 0) else { return fail(libc::EINVAL) };
        if len == 0 || addr < HIGH || FILES.lock().iter().any(|&(s, e)| s < addr + len && e > addr) {
            return 0;
        }
        if unsafe { Rs2VmDiscard(addr, len) } != 0 { fail(libc::ENOMEM) } else { 0 }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn mmap64(addr: *mut c_void, len: size_t, prot: c_int, flags: c_int, fd: c_int, off: i64) -> *mut c_void {
    if len == 0 || off % 4096 != 0 {
        fail(libc::EINVAL);
        return libc::MAP_FAILED;
    }
    unsafe { imp::map(addr as usize, len, prot, flags, fd, off) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn mmap(addr: *mut c_void, len: size_t, prot: c_int, flags: c_int, fd: c_int, off: libc::off_t) -> *mut c_void {
    unsafe { mmap64(addr, len, prot, flags, fd, off as i64) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn munmap(addr: *mut c_void, len: size_t) -> c_int {
    unsafe { imp::unmap(addr as usize, len) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn mprotect(addr: *mut c_void, len: size_t, prot: c_int) -> c_int {
    unsafe { imp::protect(addr as usize, len, prot) }
}

/// MADV_DONTNEED and MADV_FREE give the memory back (the pages are zero
/// when touched again); other advice is not needed.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn madvise(addr: *mut c_void, len: size_t, advice: c_int) -> c_int {
    match advice {
        libc::MADV_DONTNEED | libc::MADV_FREE => unsafe { imp::discard(addr as usize, len) },
        _ => 0,
    }
}
