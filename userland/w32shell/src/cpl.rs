//! Control Panel applets: Control_RunDLL, which `CONTROL.EXE FILE.CPL`
//! and `RUNDLL32 SHELL32.DLL,Control_RunDLL FILE.CPL` call (and
//! ShellExecute of a .cpl, through CONTROL.EXE). A .cpl is a DLL whose
//! CPlApplet answers the CPL_* messages: it is loaded, initialised, asked
//! how many applets it has and for their names, then the one wanted is
//! opened (CPL_DBLCLK, or CPL_STARTWPARMS with the extra text) and,
//! once that returns, everything is stopped and the DLL freed.
//!
//! The command line: `FILE.CPL[,@N | ,NAME][,EXTRA]`, the file name
//! quoted or not; applet 0 when none is named.

use alloc::vec::Vec;

use crate::*;

const CPL_INIT: u32 = 1;
const CPL_GETCOUNT: u32 = 2;
const CPL_INQUIRE: u32 = 3;
const CPL_DBLCLK: u32 = 5;
const CPL_STOP: u32 = 6;
const CPL_EXIT: u32 = 7;
const CPL_NEWINQUIRE: u32 = 8;
const CPL_STARTWPARMSA: u32 = 9;

type Applet = unsafe extern "stdcall" fn(hwnd: u32, msg: u32, l1: usize, l2: usize) -> i32;

unsafe extern "stdcall" {
    #[link_name = "W32KERN.LoadLibraryA"]
    fn LoadLibraryA(name: *const u8) -> usize;
    #[link_name = "W32KERN.GetProcAddress"]
    fn GetProcAddress(h: usize, name: *const u8) -> usize;
    #[link_name = "W32KERN.FreeLibrary"]
    fn FreeLibrary(h: usize) -> i32;
    #[link_name = "W32USER.LoadStringA"]
    fn LoadStringA(h: usize, id: u32, buf: *mut u8, n: i32) -> i32;
}

/// The parts of a command line: the file, the applet (`@N` or a name)
/// and the extra text.
pub fn parse(cmd: &[u8]) -> (Vec<u8>, Option<Vec<u8>>, Option<Vec<u8>>) {
    let cmd = trim(cmd);
    let (file, rest) = if cmd.first() == Some(&b'"') {
        let end = cmd[1..].iter().position(|&c| c == b'"').map_or(cmd.len(), |i| i + 1);
        (cmd[1..end].to_vec(), cmd.get(end + 1..).unwrap_or(&[]))
    } else {
        let end = cmd.iter().position(|&c| c == b',').unwrap_or(cmd.len());
        (trim(&cmd[..end]).to_vec(), &cmd[end..])
    };
    let rest = trim(rest);
    let rest = rest.strip_prefix(b",").unwrap_or(rest);
    if rest.is_empty() {
        return (file, None, None);
    }
    let end = rest.iter().position(|&c| c == b',').unwrap_or(rest.len());
    let applet = trim(&rest[..end]).to_vec();
    let extra = rest.get(end + 1..).map(|e| trim(e).to_vec()).filter(|e| !e.is_empty());
    (file, (!applet.is_empty()).then_some(applet), extra)
}

fn trim(s: &[u8]) -> &[u8] {
    let a = s.iter().position(|c| !c.is_ascii_whitespace()).unwrap_or(s.len());
    let b = s.iter().rposition(|c| !c.is_ascii_whitespace()).map_or(a, |i| i + 1);
    &s[a..b]
}

/// An applet's name: NEWCPLINFO's szName (at 24, or 32), else CPLINFO's idName
/// from the DLL's strings.
unsafe fn name_of(f: Applet, h: usize, hwnd: u32, i: usize) -> Vec<u8> {
    const SIZE: usize = at(244, 256);
    const NAME: usize = at(24, 32);
    let mut nci = [0u8; SIZE];
    nci[0..4].copy_from_slice(&(SIZE as u32).to_le_bytes());
    unsafe { f(hwnd, CPL_NEWINQUIRE, i, nci.as_mut_ptr() as usize) };
    let n = &nci[NAME..NAME + 32];
    let n = &n[..n.iter().position(|&c| c == 0).unwrap_or(n.len())];
    if !n.is_empty() {
        return n.to_vec();
    }
    let ci = [0usize; at(4, 3)];
    let ci = ci.as_ptr() as usize;
    unsafe { f(hwnd, CPL_INQUIRE, i, ci) };
    let mut buf = [0u8; 64];
    let k = unsafe { LoadStringA(h, rd32(ci, 4), buf.as_mut_ptr(), 64) };
    buf[..k.max(0) as usize].to_vec()
}

/// Open an applet as the command line says. False when the file is no
/// Control Panel DLL or has no such applet.
pub fn run(hwnd: u32, cmd: &[u8]) -> bool {
    let (file, applet, extra) = parse(cmd);
    if file.is_empty() {
        return false;
    }
    let h = unsafe { LoadLibraryA(z(&file).as_ptr()) };
    if h == 0 {
        return false;
    }
    let p = unsafe { GetProcAddress(h, b"CPlApplet\0".as_ptr()) };
    if p == 0 {
        unsafe { FreeLibrary(h) };
        return false;
    }
    let f: Applet = unsafe { core::mem::transmute(p) };
    if unsafe { f(hwnd, CPL_INIT, 0, 0) } == 0 {
        unsafe { FreeLibrary(h) };
        return false;
    }
    let count = unsafe { f(hwnd, CPL_GETCOUNT, 0, 0) }.max(0) as usize;
    let mut infos = Vec::new();
    for i in 0..count {
        let ci = [0usize; at(4, 3)];
        let ci = ci.as_ptr() as usize;
        unsafe { f(hwnd, CPL_INQUIRE, i, ci) };
        infos.push(rdw(ci, at(12, 16)));
    }
    let which = match &applet {
        None => (count > 0).then_some(0),
        Some(a) if a.first() == Some(&b'@') => {
            let n = a[1..].iter().take_while(|c| c.is_ascii_digit()).fold(0usize, |n, &c| n * 10 + (c - b'0') as usize);
            (n < count).then_some(n)
        }
        Some(a) => (0..count).find(|&i| unsafe { name_of(f, h, hwnd, i) }.eq_ignore_ascii_case(a)),
    };
    if let Some(i) = which {
        let data = infos[i];
        // An applet that does not take the extra text is opened as usual.
        let started = extra.as_ref().is_some_and(|e| unsafe { f(hwnd, CPL_STARTWPARMSA, i, z(e).as_ptr() as usize) } != 0);
        if !started {
            unsafe { f(hwnd, CPL_DBLCLK, i, data) };
        }
    }
    for i in 0..count {
        unsafe { f(hwnd, CPL_STOP, i, infos[i]) };
    }
    unsafe {
        f(hwnd, CPL_EXIT, 0, 0);
        FreeLibrary(h);
    }
    which.is_some()
}

/// Control_RunDLL(hwnd, hinst, command line, show): RUNDLL32's
/// signature.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn Control_RunDLL(hwnd: u32, _hinst: u32, cmd: *const u8, _show: u32) {
    run(hwnd, unsafe { cstr(cmd) });
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn Control_RunDLLA(hwnd: u32, hinst: u32, cmd: *const u8, show: u32) {
    unsafe { Control_RunDLL(hwnd, hinst, cmd, show) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn Control_RunDLLW(hwnd: u32, _hinst: u32, cmd: *const u16, _show: u32) {
    run(hwnd, &narrow(&wstr(cmd)));
}
