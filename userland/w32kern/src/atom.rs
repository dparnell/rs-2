//! Atoms: local atoms (AddAtom...) are a PM atom table of the process,
//! global atoms (GlobalAddAtom...) PM's system atom table, shared with
//! every process (and with WIN16's global atoms) as Windows' are. Both
//! give 0xC000 and up for strings; "#123" and MAKEINTATOM(123) are
//! integer atoms.

use alloc::vec::Vec;

use crate::text::{from_wide, to_wide};
use crate::{cstr, fail, wstr, z};

unsafe extern "C" {
    #[link_name = "PMWIN.830"]
    fn WinQuerySystemAtomTable() -> u32;
    #[link_name = "PMWIN.714"]
    fn WinCreateAtomTable(initial: u32, buckets: u32) -> u32;
    #[link_name = "PMWIN.700"]
    fn WinAddAtom(table: u32, name: *const u8) -> u32;
    #[link_name = "PMWIN.744"]
    fn WinFindAtom(table: u32, name: *const u8) -> u32;
    #[link_name = "PMWIN.721"]
    fn WinDeleteAtom(table: u32, atom: u32) -> u32;
    #[link_name = "PMWIN.802"]
    fn WinQueryAtomName(table: u32, atom: u32, buf: *mut u8, cch: u32) -> u32;
}

static LOCAL: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);

fn table(global: bool) -> u32 {
    if global {
        return unsafe { WinQuerySystemAtomTable() };
    }
    let t = LOCAL.load(core::sync::atomic::Ordering::Relaxed);
    if t != 0 {
        return t;
    }
    let t = unsafe { WinCreateAtomTable(0, 0) };
    match LOCAL.compare_exchange(0, t, core::sync::atomic::Ordering::Relaxed, core::sync::atomic::Ordering::Relaxed) {
        Ok(_) => t,
        Err(other) => other,
    }
}

/// A name argument: a string, or MAKEINTATOM (below 0x10000).
enum Name {
    Int(u32),
    Str(Vec<u8>),
}

impl Name {
    unsafe fn a(p: *const u8) -> Name {
        if (p as usize) < 0x10000 { Name::Int(p as u32) } else { Name::Str(z(unsafe { cstr(p) })) }
    }

    unsafe fn w(p: *const u16) -> Name {
        if (p as usize) < 0x10000 { Name::Int(p as u32) } else { Name::Str(z(&from_wide(unsafe { wstr(p) }))) }
    }

    /// As PM wants it: an integer atom is 0xFFFF0000 + n.
    fn pm(&self) -> *const u8 {
        match self {
            Name::Int(n) => (0xffff_0000 | n) as *const u8,
            Name::Str(s) => s.as_ptr(),
        }
    }
}

const ERROR_INVALID_PARAMETER: u32 = 87;
const ERROR_FILE_NOT_FOUND: u32 = 2;

fn add(n: Name, global: bool) -> u16 {
    if let Name::Int(0) = n {
        return fail(ERROR_INVALID_PARAMETER, 0);
    }
    unsafe { WinAddAtom(table(global), n.pm()) as u16 }
}

fn find(n: Name, global: bool) -> u16 {
    let a = unsafe { WinFindAtom(table(global), n.pm()) as u16 };
    if a == 0 { fail(ERROR_FILE_NOT_FOUND, 0) } else { a }
}

fn delete(atom: u32, global: bool) -> u16 {
    if atom >= 0xc000 {
        unsafe { WinDeleteAtom(table(global), atom) };
    }
    0
}

/// The atom's name (without a NUL), or None.
fn name_of(atom: u32, global: bool) -> Option<Vec<u8>> {
    let atom = atom & 0xffff;
    if atom == 0 {
        return None;
    }
    if atom < 0xc000 {
        return Some(alloc::format!("#{atom}").into_bytes());
    }
    let mut b = alloc::vec![0u8; 256];
    let n = unsafe { WinQueryAtomName(table(global), atom, b.as_mut_ptr(), 256) } as usize;
    if n == 0 {
        return None;
    }
    b.truncate(n.min(255));
    Some(b)
}

unsafe fn name_a(atom: u32, buf: *mut u8, size: i32, global: bool) -> u32 {
    let Some(s) = name_of(atom, global) else { return fail(ERROR_INVALID_PARAMETER, 0) };
    if buf.is_null() || size <= 0 {
        return 0;
    }
    let n = s.len().min(size as usize - 1);
    unsafe {
        core::ptr::copy_nonoverlapping(s.as_ptr(), buf, n);
        *buf.add(n) = 0;
    }
    n as u32
}

unsafe fn name_w(atom: u32, buf: *mut u16, size: i32, global: bool) -> u32 {
    let Some(s) = name_of(atom, global) else { return fail(ERROR_INVALID_PARAMETER, 0) };
    if buf.is_null() || size <= 0 {
        return 0;
    }
    let w = to_wide(&s);
    let n = w.len().min(size as usize - 1);
    unsafe {
        core::ptr::copy_nonoverlapping(w.as_ptr(), buf, n);
        *buf.add(n) = 0;
    }
    n as u32
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn InitAtomTable(_size: u32) -> i32 {
    table(false);
    1
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn AddAtomA(s: *const u8) -> u16 {
    add(unsafe { Name::a(s) }, false)
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn AddAtomW(s: *const u16) -> u16 {
    add(unsafe { Name::w(s) }, false)
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GlobalAddAtomA(s: *const u8) -> u16 {
    add(unsafe { Name::a(s) }, true)
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GlobalAddAtomW(s: *const u16) -> u16 {
    add(unsafe { Name::w(s) }, true)
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn FindAtomA(s: *const u8) -> u16 {
    find(unsafe { Name::a(s) }, false)
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn FindAtomW(s: *const u16) -> u16 {
    find(unsafe { Name::w(s) }, false)
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GlobalFindAtomA(s: *const u8) -> u16 {
    find(unsafe { Name::a(s) }, true)
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GlobalFindAtomW(s: *const u16) -> u16 {
    find(unsafe { Name::w(s) }, true)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn DeleteAtom(atom: u32) -> u16 {
    delete(atom & 0xffff, false)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GlobalDeleteAtom(atom: u32) -> u16 {
    delete(atom & 0xffff, true)
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetAtomNameA(atom: u32, buf: *mut u8, size: i32) -> u32 {
    unsafe { name_a(atom, buf, size, false) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetAtomNameW(atom: u32, buf: *mut u16, size: i32) -> u32 {
    unsafe { name_w(atom, buf, size, false) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GlobalGetAtomNameA(atom: u32, buf: *mut u8, size: i32) -> u32 {
    unsafe { name_a(atom, buf, size, true) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GlobalGetAtomNameW(atom: u32, buf: *mut u16, size: i32) -> u32 {
    unsafe { name_w(atom, buf, size, true) }
}
