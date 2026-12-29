//! CTL3D32: the 3D look for dialogs of Windows 3.1 programs, a DLL that
//! Windows NT keeps in its system directory (Office 97's ACCWIZ.DLL
//! imports it). Windows 95 and NT 4 draw dialogs in 3D themselves, as rs2
//! does, so CTL3D32 there does next to nothing: registering succeeds,
//! subclassing is accepted, and its window procedures are the default
//! ones.

use crate::dialog::DefDlgProcA;
use crate::user32::DefWindowProcA;

const TRUE: i32 = 1;

#[unsafe(no_mangle)]
pub extern "stdcall" fn Ctl3dRegister(_inst: u32) -> i32 {
    TRUE
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn Ctl3dUnregister(_inst: u32) -> i32 {
    TRUE
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn Ctl3dAutoSubclass(_inst: u32) -> i32 {
    TRUE
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn Ctl3dAutoSubclassEx(_inst: u32, _flags: u32) -> i32 {
    TRUE
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn Ctl3dUnAutoSubclass() -> i32 {
    TRUE
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn Ctl3dIsAutoSubclass() -> i32 {
    TRUE
}

/// Whether 3D controls are on: the system draws them itself.
#[unsafe(no_mangle)]
pub extern "stdcall" fn Ctl3dEnabled() -> i32 {
    TRUE
}

/// CTL3D 2.31's version.
#[unsafe(no_mangle)]
pub extern "stdcall" fn Ctl3dGetVer() -> u32 {
    0x0231
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn Ctl3dSubclassDlg(_dlg: u32, _flags: u32) -> i32 {
    TRUE
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn Ctl3dSubclassDlgEx(_dlg: u32, _flags: u32) -> i32 {
    TRUE
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn Ctl3dSubclassCtl(_ctl: u32) -> i32 {
    TRUE
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn Ctl3dSubclassCtlEx(_ctl: u32, _kind: i32) -> i32 {
    TRUE
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn Ctl3dUnsubclassCtl(_ctl: u32) -> i32 {
    TRUE
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn Ctl3dSetStyle(_ctl: u32, _mask: i32, _style: i32) -> i32 {
    0
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn Ctl3dColorChange() -> i32 {
    TRUE
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn Ctl3dWinIniChange() {}

/// WM_CTLCOLOR*: no brush of CTL3D's (the window procedure's default).
#[unsafe(no_mangle)]
pub extern "stdcall" fn Ctl3dCtlColor(_dc: u32, _lp: usize) -> u32 {
    0
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn Ctl3dCtlColorEx(_m: u32, _wp: usize, _lp: usize) -> usize {
    0
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn Ctl3dDlgFramePaint(h: u32, m: u32, wp: usize, lp: usize) -> usize {
    DefWindowProcA(h, m, wp, lp)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn Ctl3dDlgProc(h: u32, m: u32, wp: usize, lp: usize) -> usize {
    DefDlgProcA(h, m, wp, lp)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn DlgWndProc3d(h: u32, m: u32, wp: usize, lp: usize) -> usize {
    DefDlgProcA(h, m, wp, lp)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn BtnWndProc3d(h: u32, m: u32, wp: usize, lp: usize) -> usize {
    DefWindowProcA(h, m, wp, lp)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn EditWndProc3d(h: u32, m: u32, wp: usize, lp: usize) -> usize {
    DefWindowProcA(h, m, wp, lp)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn ListWndProc3d(h: u32, m: u32, wp: usize, lp: usize) -> usize {
    DefWindowProcA(h, m, wp, lp)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn ComboWndProc3d(h: u32, m: u32, wp: usize, lp: usize) -> usize {
    DefWindowProcA(h, m, wp, lp)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn StaticWndProc3d(h: u32, m: u32, wp: usize, lp: usize) -> usize {
    DefWindowProcA(h, m, wp, lp)
}
