//! WinHelp(hwnd, file, command, data) for Win32 programs (WinHelpA and
//! WinHelpW).
//!
//! As WIN16's (`userland/win16/src/winhelp.rs`, docs/WIN16.md "Windows
//! Help"): help is rs2's WINHELP.EXE, which shows Windows `.HLP` files
//! (WinHelp 3 and 4) in the help manager's window. WinHelp finds its
//! window by class (`MS_WINHELP`), starting `\OS2\WINHELP.EXE` when there
//! is none, and hands it the request through the named shared memory
//! WINHELP.EXE made, as `userland/winhelp/src/main.rs`'s `Request`: the
//! file as a full path, the command, its number or string, and the PM
//! frame of the caller. Win32's commands and structures are WIN16's with
//! 32-bit pointers; HELP_FINDER (the contents) and HELP_CONTEXTMENU /
//! HELP_WM_HELP (a control's help, by its ID's context) are added.

use alloc::vec::Vec;

use crate::pm::WinSendMsg;
use crate::wnd::{hw, top_level, wnd};

const CLASS: &[u8] = b"MS_WINHELP";
const SHMEM: &[u8] = b"\\SHAREMEM\\RS2\\WINHELP\0";
const MUTEX: &[u8] = b"\\SEM32\\RS2\\WINHELP\0";
/// The message WINHELP.EXE takes a request with (WM_USER + 0x157).
const WM_RS2_WINHELP: u32 = 0x1157;
const MAGIC: u32 = u32::from_le_bytes(*b"RWH1");
const MAX: usize = 4096;

const HELP_CONTEXT: u32 = 0x0001;
const HELP_QUIT: u32 = 0x0002;
const HELP_CONTENTS: u32 = 0x0003;
const HELP_SETCONTENTS: u32 = 0x0005;
const HELP_CONTEXTPOPUP: u32 = 0x0008;
const HELP_CONTEXTMENU: u32 = 0x000a;
const HELP_FINDER: u32 = 0x000b;
const HELP_WM_HELP: u32 = 0x000c;
const HELP_SETPOPUP_POS: u32 = 0x000d;
const HELP_KEY: u32 = 0x0101;
const HELP_COMMAND: u32 = 0x0102;
const HELP_PARTIALKEY: u32 = 0x0105;
const HELP_MULTIKEY: u32 = 0x0201;
const HELP_SETWINPOS: u32 = 0x0203;

unsafe extern "C" {
    #[link_name = "PMWIN.702"]
    fn WinBeginEnumWindows(parent: u32) -> u32;
    #[link_name = "PMWIN.756"]
    fn WinGetNextWindow(henum: u32) -> u32;
    #[link_name = "PMWIN.737"]
    fn WinEndEnumWindows(henum: u32) -> u32;
    #[link_name = "PMWIN.805"]
    fn WinQueryClassName(h: u32, n: i32, buf: *mut u8) -> i32;
    #[link_name = "DOSCALLS.332"]
    fn DosOpenMutexSem(name: *const u8, phmtx: *mut u32) -> u32;
}

fn is_class(h: u32) -> bool {
    let mut b = [0u8; 32];
    let n = unsafe { WinQueryClassName(h, b.len() as i32, b.as_mut_ptr()) };
    n > 0 && b[..n as usize].eq_ignore_ascii_case(CLASS)
}

/// WINHELP.EXE's window: a top-level window (or a client of one) of
/// class MS_WINHELP.
fn find_window() -> u32 {
    let mut found = 0;
    let e = unsafe { WinBeginEnumWindows(1) };
    loop {
        let f = unsafe { WinGetNextWindow(e) };
        if f == 0 {
            break;
        }
        if is_class(f) {
            found = f;
            break;
        }
        let ce = unsafe { WinBeginEnumWindows(f) };
        loop {
            let c = unsafe { WinGetNextWindow(ce) };
            if c == 0 {
                break;
            }
            if is_class(c) {
                found = c;
                break;
            }
        }
        unsafe { WinEndEnumWindows(ce) };
        if found != 0 {
            break;
        }
    }
    unsafe { WinEndEnumWindows(e) };
    found
}

fn exists(p: &[u8]) -> bool {
    let z = crate::z(p);
    let mut buf = [0u8; 64];
    unsafe { os2::DosQueryPathInfo(z.as_ptr(), 1, buf.as_mut_ptr(), buf.len() as u32) == 0 }
}

/// `p` as a full path (FIL_QUERYFULLNAME).
pub(crate) fn full_path(p: &[u8]) -> Vec<u8> {
    let z = crate::z(p);
    let mut buf = [0u8; 260];
    if unsafe { os2::DosQueryPathInfo(z.as_ptr(), 5, buf.as_mut_ptr(), buf.len() as u32) } == 0 {
        return unsafe { crate::cstr(buf.as_ptr()) }.to_vec();
    }
    p.to_vec()
}

/// A program along the PATH (or as given).
fn on_path(name: &[u8]) -> Option<Vec<u8>> {
    if exists(name) {
        return Some(full_path(name));
    }
    let mut v: *const u8 = core::ptr::null();
    if unsafe { os2::DosScanEnv(b"PATH\0".as_ptr(), &mut v) } != 0 || v.is_null() {
        return None;
    }
    let path = unsafe { crate::cstr(v) };
    for dir in path.split(|&c| c == b';').filter(|d| !d.is_empty()) {
        let mut p = dir.to_vec();
        if !p.ends_with(b"\\") {
            p.push(b'\\');
        }
        p.extend_from_slice(name);
        if exists(&p) {
            return Some(full_path(&p));
        }
    }
    None
}

/// WINHELP.EXE: along the PATH, else rs2's in \OS2.
fn winhelp_exe() -> Option<Vec<u8>> {
    let mut d = 3u32;
    // QSV_BOOT_DRIVE
    unsafe { os2::DosQuerySysInfo(5, 5, &mut d, 4) };
    let boot = [b'A' + d as u8 - 1, b':'];
    let p = [&boot[..], b"\\OS2\\WINHELP.EXE"].concat();
    if exists(&p) {
        return Some(p);
    }
    on_path(b"WINHELP.EXE")
}

/// WINHELP.EXE's window, started if need be.
fn server(start: bool) -> u32 {
    let h = find_window();
    if h != 0 || !start {
        return h;
    }
    let Some(prog) = winhelp_exe() else { return 0 };
    let mut a = prog.clone();
    a.push(0);
    a.extend_from_slice(&[0, 0]);
    let z = crate::z(&prog);
    let mut fail = [0u8; 64];
    let mut res = os2::ResultCodes { code_terminate: 0, code_result: 0 };
    // EXEC_ASYNC: it runs on, and outlives the caller.
    if unsafe { os2::DosExecPgm(fail.as_mut_ptr(), fail.len() as u32, 1, a.as_ptr(), core::ptr::null(), &mut res, z.as_ptr()) } != 0 {
        return 0;
    }
    for _ in 0..100 {
        unsafe { os2::DosSleep(50) };
        let h = find_window();
        if h != 0 {
            return h;
        }
    }
    0
}

/// The help file as Windows finds it: as given, else along the PATH. A
/// `>window` suffix (a secondary window) is dropped.
fn help_file(name: &[u8]) -> Vec<u8> {
    let name = match name.iter().position(|&c| c == b'>') {
        Some(i) => &name[..i],
        None => name,
    };
    on_path(name).unwrap_or_else(|| full_path(name))
}

/// A string argument, A or W.
fn arg_str(p: u32, wide: bool) -> Vec<u8> {
    if p == 0 {
        return Vec::new();
    }
    if wide { crate::wide_str(p).unwrap_or_default() } else { crate::far_str(p).unwrap_or(b"").to_vec() }
}

/// WinHelp: TRUE when the request was given to WINHELP.EXE.
pub fn win_help(h: u32, file: u32, cmd: u32, data: u32, wide: bool) -> i32 {
    let file = arg_str(file, wide);
    // On the serial log always: what a program asked of Windows Help.
    {
        let t = if data >> 16 != 0 && cmd >= 0x100 { arg_str(data, wide) } else { Vec::new() };
        crate::pm::trace(format_args!("W32 WinHelp {} cmd {cmd:#x} data {data:#x} {}", alloc::string::String::from_utf8_lossy(&file), alloc::string::String::from_utf8_lossy(&t)));
    }
    // HELP_SETPOPUP_POS has nothing to show yet.
    if cmd == HELP_SETPOPUP_POS {
        return 1;
    }
    let srv = server(cmd != HELP_QUIT);
    if srv == 0 {
        return (cmd == HELP_QUIT) as i32;
    }
    let path = if file.is_empty() { Vec::new() } else { help_file(&file) };
    let (cmd, num, text): (u32, u32, Vec<u8>) = match cmd {
        // 1004h: Borland's MULTIHLP search, a keyword.
        HELP_KEY | HELP_PARTIALKEY | HELP_COMMAND | 0x1004 => (cmd, 0, arg_str(data, wide)),
        // MULTIKEYHELP: mkSize (DWORD), mkKeylist, szKeyphrase.
        HELP_MULTIKEY if data != 0 => {
            let list = unsafe { *(data as *const u8).add(4) } as u32;
            let phrase = if wide { arg_str(data + 6, true) } else { arg_str(data + 5, false) };
            (cmd, list, phrase)
        }
        // HELPWININFO: wStructSize, x, y, dx, dy, wMax as ints; WINHELP.EXE
        // takes them as 16-bit numbers.
        HELP_SETWINPOS if data != 0 => {
            let v: Vec<u8> = (1..6).flat_map(|i| (crate::rd32(data, 4 * i) as u16).to_le_bytes()).collect();
            (cmd, 0, v)
        }
        // Help Topics (WINHELP.EXE shows the contents file's tree).
        HELP_FINDER => (HELP_FINDER, 0, Vec::new()),
        // A control's help: its (ID, context) pair in the table, as a
        // popup.
        HELP_CONTEXTMENU | HELP_WM_HELP => {
            let ctl = hw(h);
            let id = wnd(ctl).map_or(0, |w| w.id);
            let mut ctx = 0;
            let mut i = 0;
            while data != 0 && i < 512 {
                let (cid, c) = (crate::rd32(data, 8 * i), crate::rd32(data, 8 * i + 4));
                if cid == 0 {
                    break;
                }
                if cid == id {
                    ctx = c;
                    break;
                }
                i += 1;
            }
            if ctx == 0 {
                return 0;
            }
            (HELP_CONTEXTPOPUP, ctx, Vec::new())
        }
        HELP_CONTEXT | HELP_CONTEXTPOPUP | HELP_SETCONTENTS => (cmd, data, Vec::new()),
        _ => (cmd, data, Vec::new()),
    };
    let owner = wnd(top_level(hw(h))).map_or(0, |w| w.frame);
    let mut req: Vec<u8> = Vec::with_capacity(64 + path.len() + text.len());
    req.extend_from_slice(&MAGIC.to_le_bytes());
    req.extend_from_slice(&(cmd as u16).to_le_bytes());
    req.extend_from_slice(&0u16.to_le_bytes());
    req.extend_from_slice(&num.to_le_bytes());
    req.extend_from_slice(&owner.to_le_bytes());
    req.extend_from_slice(&(path.len() as u16).to_le_bytes());
    req.extend_from_slice(&(text.len() as u16).to_le_bytes());
    req.extend_from_slice(&path);
    req.push(0);
    req.extend_from_slice(&text);
    req.push(0);
    if req.len() > MAX {
        return 0;
    }
    let mut block: *mut u8 = core::ptr::null_mut();
    // PAG_READ | PAG_WRITE
    if unsafe { os2::DosGetNamedSharedMem(&mut block, SHMEM.as_ptr(), 0x3) } != 0 {
        return 0;
    }
    let mut mtx = 0u32;
    let locked = unsafe { DosOpenMutexSem(MUTEX.as_ptr(), &mut mtx) } == 0 && unsafe { os2::DosRequestMutexSem(mtx, 5000) } == 0;
    unsafe { core::ptr::copy_nonoverlapping(req.as_ptr(), block, req.len()) };
    // WINHELP.EXE copies the request before it answers.
    let r = unsafe { WinSendMsg(srv, WM_RS2_WINHELP, 0, 0) };
    if locked {
        unsafe { os2::DosReleaseMutexSem(mtx) };
    }
    if mtx != 0 {
        unsafe { os2::DosCloseMutexSem(mtx) };
    }
    unsafe { os2::DosFreeMem(block) };
    r as i32
}
