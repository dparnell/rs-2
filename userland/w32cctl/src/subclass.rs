//! Window subclassing as COMCTL32 6 does it (SetWindowSubclass and the
//! rest, ordinals 410 to 413): a window's chain of subclass procedures,
//! each with its id and reference data, kept in a window property. The
//! window procedure becomes Rs2CctlSubclassProc, which calls the newest
//! first; DefSubclassProc calls the next older one, and last the
//! window's own procedure.

use alloc::boxed::Box;
use alloc::vec::Vec;
use crate::win::*;

const GWL_WNDPROC: i32 = -4;
const WM_NCDESTROY: u32 = 0x82;
const PROP: &str = "Rs2Subclass";

type SubclassProc = unsafe extern "stdcall" fn(usize, u32, usize, usize, usize, usize) -> usize;

struct Chain {
    /// The window procedure before the first subclass.
    old: usize,
    /// (procedure, id, reference data), oldest first.
    subs: Vec<(usize, usize, usize)>,
    /// The subclass being called, innermost call last (DefSubclassProc
    /// goes on from it).
    at: Vec<usize>,
}

unsafe extern "C" {
    #[cfg_attr(target_arch = "x86_64", link_name = "Rs2CctlSubclassProc")]
    fn __w32t_Rs2CctlSubclassProc();
}

fn ours() -> usize {
    (__w32t_Rs2CctlSubclassProc as unsafe extern "C" fn()) as usize
}

fn chain(w: u32) -> Option<&'static mut Chain> {
    let p = unsafe { GetPropW(w, wz(PROP).as_ptr()) } as *mut Chain;
    (!p.is_null()).then(|| unsafe { &mut *p })
}

/// The chain is empty and no call is in it: the window gets its own
/// procedure back.
fn release(w: u32) {
    let Some(c) = chain(w) else { return };
    if !c.subs.is_empty() || !c.at.is_empty() {
        return;
    }
    unsafe {
        if GetWindowLongPtrW(w, GWL_WNDPROC) == ours() {
            SetWindowLongPtrW(w, GWL_WNDPROC, c.old);
        }
        let p = RemovePropW(w, wz(PROP).as_ptr()) as *mut Chain;
        drop(Box::from_raw(p));
    }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SetWindowSubclass(w: u32, proc_: usize, id: usize, data: usize) -> i32 {
    if proc_ == 0 || unsafe { IsWindow(w) } == 0 {
        return 0;
    }
    let c = match chain(w) {
        Some(c) => c,
        None => {
            let old = unsafe { SetWindowLongPtrW(w, GWL_WNDPROC, ours()) };
            let p = Box::into_raw(Box::new(Chain { old, subs: Vec::new(), at: Vec::new() }));
            unsafe { SetPropW(w, wz(PROP).as_ptr(), p as usize) };
            unsafe { &mut *p }
        }
    };
    // The same procedure and id again: new reference data.
    match c.subs.iter_mut().find(|s| s.0 == proc_ && s.1 == id) {
        Some(s) => s.2 = data,
        None => c.subs.push((proc_, id, data)),
    }
    1
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetWindowSubclass(w: u32, proc_: usize, id: usize, data: *mut usize) -> i32 {
    let found = chain(w).and_then(|c| c.subs.iter().find(|s| s.0 == proc_ && s.1 == id).map(|s| s.2));
    if !data.is_null() {
        unsafe { data.write(found.unwrap_or(0)) };
    }
    found.is_some() as i32
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn RemoveWindowSubclass(w: u32, proc_: usize, id: usize) -> i32 {
    let Some(c) = chain(w) else { return 0 };
    let Some(i) = c.subs.iter().position(|s| s.0 == proc_ && s.1 == id) else { return 0 };
    c.subs.remove(i);
    // Calls in progress past it move down one.
    for a in c.at.iter_mut() {
        if *a > i {
            *a -= 1;
        }
    }
    release(w);
    1
}

/// Call subclass `i` of the chain, or the window's own procedure when
/// there is none below.
fn call(w: u32, i: Option<usize>, m: u32, wp: usize, lp: usize) -> usize {
    let Some(c) = chain(w) else { return 0 };
    let sub = i.and_then(|i| c.subs.get(i).copied().map(|s| (i, s)));
    let Some((i, (p, id, data))) = sub else {
        return unsafe { CallWindowProcW(c.old, w, m, wp, lp) };
    };
    c.at.push(i);
    let f: SubclassProc = unsafe { core::mem::transmute(p) };
    let r = unsafe { f(crate::handle(w), m, wp, lp, id, data) };
    if let Some(c) = chain(w) {
        c.at.pop();
    }
    r
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn DefSubclassProc(w: u32, m: u32, wp: usize, lp: usize) -> usize {
    let Some(c) = chain(w) else { return unsafe { DefWindowProcW(w, m, wp, lp) } };
    let below = match c.at.last() {
        Some(&i) => i.checked_sub(1),
        None => c.subs.len().checked_sub(1),
    };
    call(w, below, m, wp, lp)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn Rs2CctlSubclassProc(w: u32, m: u32, wp: usize, lp: usize) -> usize {
    let Some(c) = chain(w) else { return unsafe { DefWindowProcW(w, m, wp, lp) } };
    let top = c.subs.len().checked_sub(1);
    let r = call(w, top, m, wp, lp);
    // The window is going: what is left of the chain goes with it.
    if m == WM_NCDESTROY {
        if let Some(c) = chain(w) {
            if c.at.is_empty() {
                c.subs.clear();
                release(w);
            }
        }
    }
    r
}
