//! Functions of PMWIN's 32-bit interface that programs hardly ever call.
//! They matter because import units name them all: a Free Pascal program
//! that uses the PMWIN unit does not start when one is missing.

use alloc::vec::Vec;

use crate::msg;
use crate::state::{QMsg, st};
use crate::win;

unsafe extern "C" {
    #[link_name = "DOSCALLS.340"]
    fn DosWaitMuxWaitSem(hmux: u32, ms: u32, user: *mut u32) -> u32;
}

/// WinWaitMuxWaitSem(hmux, ulTimeout, pulUser): waits without holding PMWIN.
#[unsafe(no_mangle)]
pub extern "C" fn WinWaitMuxWaitSem(hmux: u32, ms: u32, user: *mut u32) -> u32 {
    crate::lock::wait(|| unsafe { DosWaitMuxWaitSem(hmux, ms, user) })
}

/// WinInSendMsg(hab): whether the thread is processing a message another
/// thread sent.
#[unsafe(no_mangle)]
pub extern "C" fn WinInSendMsg(_hab: u32) -> u32 {
    st().my_queue_ref().is_some_and(|q| q.answering > 0) as u32
}

/// WinMultWindowFromIDs(hwndParent, prghwnd, idFirst, idLast): the children
/// with these ids, prghwnd[id - idFirst] (0 where there is none); how many
/// there are.
#[unsafe(no_mangle)]
pub extern "C" fn WinMultWindowFromIDs(parent: u32, out: *mut u32, first: u32, last: u32) -> i32 {
    if out.is_null() || last < first || !st().desk.exists(parent) {
        return 0;
    }
    let mut n = 0;
    for id in first..=last {
        let h = win::WinWindowFromID(parent, id);
        unsafe { out.add((id - first) as usize).write_unaligned(h) };
        n += (h != 0) as i32;
    }
    n
}

/// WinSubstituteStrings(hwnd, pszSrc, cchDstMax, pszDst): the text with each
/// %0 to %9 replaced by the string the window answers WM_SUBSTITUTESTRING
/// with; its length.
#[unsafe(no_mangle)]
pub extern "C" fn WinSubstituteStrings(h: u32, src: *const u8, max: i32, dst: *mut u8) -> i32 {
    const WM_SUBSTITUTESTRING: u32 = 0x003c;
    if src.is_null() || dst.is_null() || max <= 0 {
        return 0;
    }
    let text = |p: *const u8| -> Vec<u8> { (0..).map(|i| unsafe { *p.add(i) }).take_while(|&b| b != 0).collect() };
    let src = text(src);
    let mut out = Vec::new();
    let mut i = 0;
    while i < src.len() {
        match src.get(i + 1) {
            Some(d) if src[i] == b'%' && d.is_ascii_digit() => {
                let p = msg::send(h, WM_SUBSTITUTESTRING, (d - b'0') as u32, 0);
                if p != 0 {
                    out.extend(text(p as *const u8));
                }
                i += 2;
            }
            _ => {
                out.push(src[i]);
                i += 1;
            }
        }
    }
    crate::ctl::copy_out(&out, max as usize, dst) as i32
}

/// WinGetDlgMsg(hwndDlg, pqmsg): the next message for a program that runs a
/// dialog's loop itself; FALSE once the dialog is dismissed (or at WM_QUIT).
#[unsafe(no_mangle)]
pub extern "C" fn WinGetDlgMsg(h: u32, pq: *mut QMsg) -> u32 {
    if !crate::dlg::begin(h) {
        return 0;
    }
    if !st().desk.is_showing(h) {
        win::show(h, true);
        win::activate(h);
    }
    msg::WinGetMsg(1, pq, 0, 0, 0)
}

/// WinMakePoints, WinMakeRect: from a window procedure's 16-bit points to
/// GPI's, which are the same in 32-bit programs.
#[unsafe(no_mangle)]
pub extern "C" fn WinMakePoints(_hab: u32, p: *mut u32, _n: u32) -> u32 {
    !p.is_null() as u32
}

#[unsafe(no_mangle)]
pub extern "C" fn WinMakeRect(_hab: u32, p: *mut u32) -> u32 {
    !p.is_null() as u32
}

/// WinQueryWindowModel(hwnd): PM_MODEL_2X, a 32-bit window procedure.
#[unsafe(no_mangle)]
pub extern "C" fn WinQueryWindowModel(h: u32) -> i32 {
    if st().desk.exists(h) { 1 } else { -1 }
}

// ---- Accepted, without an effect in rs2 ----

/// Physical input is never locked: it was enabled, and it stays so.
#[unsafe(no_mangle)]
pub extern "C" fn WinEnablePhysInput(_desk: u32, _on: u32) -> u32 {
    1
}

#[unsafe(no_mangle)]
pub extern "C" fn WinIsPhysInputEnabled(_desk: u32) -> u32 {
    1
}

#[unsafe(no_mangle)]
pub extern "C" fn WinLockVisRegions(_desk: u32, _lock: u32) -> u32 {
    1
}

/// WinShowTrackRect(hwnd, fShow): the rectangle WinTrackRect draws.
#[unsafe(no_mangle)]
pub extern "C" fn WinShowTrackRect(h: u32, _show: u32) -> u32 {
    st().desk.exists(h) as u32
}

/// The message interest and message mode calls: hints which messages a
/// window or class wants, and when they are processed.
#[unsafe(no_mangle)]
pub extern "C" fn WinSetMsgInterest(h: u32, _class: u32, _control: i32) -> u32 {
    st().desk.exists(h) as u32
}

#[unsafe(no_mangle)]
pub extern "C" fn WinSetClassMsgInterest(_hab: u32, class: *const u8, _msg: u32, _control: i32) -> u32 {
    !class.is_null() as u32
}

#[unsafe(no_mangle)]
pub extern "C" fn WinSetMsgMode(_hab: u32, class: *const u8, _control: i32) -> u32 {
    !class.is_null() as u32
}

#[unsafe(no_mangle)]
pub extern "C" fn WinSetSynchroMode(_hab: u32, _mode: i32) -> u32 {
    1
}

// ---- Not supported ----

/// WinSaveWindowPos(hsvwp, pswp, cswp): FALSE.
#[unsafe(no_mangle)]
pub extern "C" fn WinSaveWindowPos(_hsvwp: u32, _pswp: *mut u32, _n: u32) -> u32 {
    0
}

/// The desktop's background is the Workplace Shell's: none is set here.
#[unsafe(no_mangle)]
pub extern "C" fn WinSetDesktopBkgnd(_desk: u32, _new: *const u32) -> u32 {
    0
}

#[unsafe(no_mangle)]
pub extern "C" fn WinQueryDesktopBkgnd(_desk: u32, _pdsk: *mut u32) -> u32 {
    0
}

/// Thunk procedures belong to 16-bit callers of a 32-bit window.
#[unsafe(no_mangle)]
pub extern "C" fn WinSetClassThunkProc(_class: *const u8, _p: u32) -> u32 {
    0
}

#[unsafe(no_mangle)]
pub extern "C" fn WinQueryClassThunkProc(_class: *const u8) -> u32 {
    0
}

#[unsafe(no_mangle)]
pub extern "C" fn WinSetWindowThunkProc(_h: u32, _p: u32) -> u32 {
    0
}

#[unsafe(no_mangle)]
pub extern "C" fn WinQueryWindowThunkProc(_h: u32) -> u32 {
    0
}
