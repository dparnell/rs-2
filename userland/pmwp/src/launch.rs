//! Starting programs for program objects and data files (as RS2SHELL
//! starts them: a session through DosStartSession).

use alloc::vec::Vec;

use crate::util::*;

unsafe extern "C" {
    #[link_name = "PMWIN.789"]
    fn WinMessageBox(parent: u32, owner: u32, text: *const u8, title: *const u8, id: u32, style: u32) -> u32;
}

const HWND_DESKTOP: u32 = 1;

pub const PROG_DEFAULT: u32 = 0;
pub const PROG_FULLSCREEN: u32 = 1;
pub const PROG_WINDOWABLEVIO: u32 = 2;
pub const PROG_PM: u32 = 3;
pub const PROG_VDM: u32 = 4;
pub const PROG_WINDOWEDVDM: u32 = 7;

/// Start `exe` with `params` in `dir` (the command processor for "*" or
/// nothing; .CMD and .BAT files in one). Returns the error, 0 if it
/// started; a program that did not start is reported in a message box,
/// as the Workplace Shell does. A DOS session (PROG_VDM,
/// PROG_WINDOWEDVDM) runs its own COMMAND.COM for "*" and .BAT files.
pub fn start(exe: &[u8], params: &[u8], dir: &[u8], title: &[u8], progc: u32) -> u32 {
    start_env(exe, params, dir, title, progc, b"")
}

/// `start` with `env` (strings, each ending in a NUL, as a program
/// object's PROGDETAILS pszEnvironment without its final NUL) added to
/// the shell's environment, replacing a variable of the same name.
pub fn start_env(exe: &[u8], params: &[u8], dir: &[u8], title: &[u8], progc: u32, env: &[u8]) -> u32 {
    start_ctl(exe, params, dir, title, progc, env, 0)
}

/// `start_env` with STARTDATA PgmControl `control` (SSF_CONTROL_MAXIMIZE,
/// SSF_CONTROL_MINIMIZE): how the program's window comes up.
pub fn start_ctl(exe: &[u8], params: &[u8], dir: &[u8], title: &[u8], progc: u32, env: &[u8], control: u16) -> u32 {
    let rc = start_session(exe, params, dir, title, progc, env, control);
    if rc != 0 {
        report(exe, rc);
    }
    rc
}

/// "Cannot start the program": the program and OSO001.MSG's text for the
/// error (SYSnnnn without the file).
fn report(exe: &[u8], rc: u32) {
    let mut t = b"Cannot start the program ".to_vec();
    t.extend_from_slice(if exe.is_empty() || exe == b"*" { b"*" } else { exe });
    t.extend_from_slice(b".\n\n");
    let mut buf = [0u8; 512];
    let mut n = 0;
    let file = b"OSO001.MSG\0";
    if unsafe { os2::DosGetMessage(core::ptr::null(), 0, buf.as_mut_ptr(), buf.len() as u32, rc, file.as_ptr(), &mut n) } == 0 {
        t.extend_from_slice(buf[..n as usize].trim_ascii_end());
    } else {
        t.extend_from_slice(alloc::format!("SYS{rc:04}").as_bytes());
    }
    let t = z(&t);
    // MB_OK | MB_ERROR | MB_MOVEABLE
    unsafe { WinMessageBox(HWND_DESKTOP, HWND_DESKTOP, t.as_ptr(), b"Workplace Shell\0".as_ptr(), 0, 0x0000 | 0x0040 | 0x4000) };
}

/// The strings of an environment block at `p` (to its empty string),
/// each with its NUL.
///
/// # Safety
/// `p` is null or points at an environment block.
pub unsafe fn env_strings(p: *const u8) -> Vec<u8> {
    let mut b = Vec::new();
    let mut q = p;
    unsafe {
        while !q.is_null() && *q != 0 {
            while *q != 0 {
                b.push(*q);
                q = q.add(1);
            }
            b.push(0);
            q = q.add(1);
        }
    }
    b
}

/// The variable's name in an environment string ("NAME=value").
fn env_name(s: &[u8]) -> Vec<u8> {
    s.split(|&c| c == b'=').next().unwrap_or(b"").to_ascii_uppercase()
}

/// The environment of a new session: this process's, with `extra`'s
/// strings in place of those of the same names (None: nothing extra,
/// the session inherits it). The shell's own WORKPLACE_PROCESS=YES
/// (PMSHELL sets it for the shell's process) goes on as
/// WORKPLACE__PROCESS=NO, as IBM's BuildEnv passes it: a program that
/// loads a class DLL (MPPMNEW loads MMPARTS) must not take itself for
/// the shell.
fn env_block(extra: &[u8]) -> Option<Vec<u8>> {
    const WP: &[u8] = b"WORKPLACE_PROCESS=YES";
    let own = unsafe {
        let mut tib = core::ptr::null_mut();
        let mut pib: *mut os2::Pib = core::ptr::null_mut();
        os2::DosGetInfoBlocks(&mut tib, &mut pib);
        env_strings((*pib).pchenv)
    };
    let shell = own.split(|&c| c == 0).any(|s| s.eq_ignore_ascii_case(WP));
    if extra.is_empty() && !shell {
        return None;
    }
    let extra: Vec<&[u8]> = extra.split(|&c| c == 0).filter(|s| !s.is_empty()).collect();
    let names: Vec<Vec<u8>> = extra.iter().map(|s| env_name(s)).collect();
    let mut b = Vec::new();
    for s in own.split(|&c| c == 0).filter(|s| !s.is_empty() && !names.contains(&env_name(s))).chain(extra) {
        b.extend_from_slice(if s.eq_ignore_ascii_case(WP) { b"WORKPLACE__PROCESS=NO" } else { s });
        b.push(0);
    }
    b.push(0);
    Some(b)
}

/// STARTDATA PgmControl for PROGDETAILS swpInitial.fl: SWP_MINIMIZE
/// (0x400) is SSF_CONTROL_MINIMIZE (4), SWP_MAXIMIZE (0x800)
/// SSF_CONTROL_MAXIMIZE (2).
pub fn control_of_swp(fl: u32) -> u32 {
    if fl & 0x400 != 0 {
        4
    } else if fl & 0x800 != 0 {
        2
    } else {
        0
    }
}

pub fn swp_of_control(c: u32) -> u32 {
    if c & 4 != 0 {
        0x400
    } else if c & 2 != 0 {
        0x800
    } else {
        0
    }
}

/// STARTDATA up to the initial window position (length 50): with
/// PgmControl.
#[repr(C, packed)]
struct StartDataCtl {
    sd: os2::StartData,
    icon_file: *const u8,
    pgm_handle: u32,
    pgm_control: u16,
    init: [u16; 4],
}

/// `exe`, or, when it is a program in the boot drive's \OS2\APPS that is
/// not there, the one of its name in another drive's root: the live disc
/// has the big programs there, as C: is in memory then.
pub fn on_disc(exe: &[u8]) -> Vec<u8> {
    let up = exe.to_ascii_uppercase();
    let apps = [&[crate::desktop::boot_drive()][..], b":\\OS2\\APPS\\"].concat();
    match up.strip_prefix(&apps[..]) {
        Some(name) if !name.contains(&b'\\') && !file_exists(exe) => {
            (b'C'..=b'Z').map(|d| [&[d][..], b":\\", name].concat()).find(|p| file_exists(p)).unwrap_or(exe.to_vec())
        }
        _ => exe.to_vec(),
    }
}

pub fn start_session(exe: &[u8], params: &[u8], dir: &[u8], title: &[u8], progc: u32, env: &[u8], control: u16) -> u32 {
    let exe = &on_disc(exe)[..];
    let up = exe.to_ascii_uppercase();
    let dos = progc == PROG_VDM || progc == PROG_WINDOWEDVDM;
    let batch = !dos && (up.ends_with(b".CMD") || up.ends_with(b".BAT"));
    let shell = exe.is_empty() || exe == b"*";
    let (name, inputs): (Option<Vec<u8>>, Vec<u8>) = if batch {
        let mut i = b"/K ".to_vec();
        i.extend_from_slice(exe);
        if !params.is_empty() {
            i.push(b' ');
            i.extend_from_slice(params);
        }
        (None, i)
    } else if shell {
        (None, params.to_vec())
    } else {
        (Some(z(exe)), params.to_vec())
    };
    let session_type = match progc {
        PROG_FULLSCREEN => 1,
        PROG_WINDOWABLEVIO => 2,
        PROG_PM => 3,
        PROG_VDM => 4,
        PROG_WINDOWEDVDM => 7,
        // Win-OS/2: the kernel starts WINOS2.COM with the program.
        13..=20 => progc as u16,
        _ if batch => 2,
        _ => 0,
    };
    let wd = if !dir.is_empty() {
        dir.to_vec()
    } else if exe.contains(&b'\\') {
        split_path(exe).0
    } else {
        Vec::new()
    };
    if !wd.is_empty() {
        if wd.len() >= 2 && wd[1] == b':' && wd[0].is_ascii_alphabetic() {
            unsafe { os2::DosSetDefaultDisk((wd[0].to_ascii_uppercase() - b'A' + 1) as u32) };
        }
        let c = z(&wd);
        unsafe { os2::DosSetCurrentDir(c.as_ptr()) };
    }
    let title = if title.is_empty() { split_path(exe).1 } else { title.to_vec() };
    let (t, i) = (z(&title), z(&inputs));
    // Win-OS/2 sessions get the WIN-OS/2 Setup object's DOS settings.
    let env = crate::wincfg::session_env(progc, env);
    let env = env_block(&env);
    let sd = os2::StartData {
        length: core::mem::size_of::<StartDataCtl>() as u16,
        related: 0,
        fgbg: 0,
        trace: 0,
        title: t.as_ptr(),
        name: name.as_ref().map_or(core::ptr::null(), |n| n.as_ptr()),
        inputs: i.as_ptr(),
        termq: core::ptr::null(),
        env: env.as_ref().map_or(core::ptr::null(), |e| e.as_ptr()),
        inherit: 0,
        session_type,
    };
    let (mut sid, mut pid) = (0, 0);
    let sd = StartDataCtl { sd, icon_file: core::ptr::null(), pgm_handle: 0, pgm_control: control, init: [0; 4] };
    let rc = unsafe { os2::DosStartSession(&sd.sd, &mut sid, &mut pid) };
    // ERROR_SMG_START_IN_BACKGROUND is not an error.
    let rc = if rc == 457 { 0 } else { rc };
    unsafe { LAST_PID = if rc == 0 { pid } else { 0 } };
    rc
}

// ---- Programs that run ----

unsafe extern "C" {
    #[link_name = "DOSCALLS.460"]
    fn DosVerifyPidTid(pid: u32, tid: u32) -> u32;
    #[link_name = "PMWIN.9043"]
    fn Rs2SwitchToProcess(pid: u32) -> u32;
}

/// The process the last start made.
static mut LAST_PID: u32 = 0;
/// The objects whose programs run, with their processes.
static mut RUNNING: Vec<(usize, u32)> = Vec::new();

#[allow(static_mut_refs)]
fn list() -> &'static mut Vec<(usize, u32)> {
    unsafe { &mut RUNNING }
}

/// `start` (a call of start_ctl and the like) starts the program of
/// `obj`: the object is in use while it runs.
pub fn run_for(obj: usize, start: impl FnOnce() -> u32) -> u32 {
    unsafe { LAST_PID = 0 };
    let rc = start();
    let pid = unsafe { LAST_PID };
    if rc == 0 && pid != 0 {
        list().push((obj, pid));
        crate::view::update_use(obj);
    }
    rc
}

pub fn is_running(obj: usize) -> bool {
    list().iter().any(|r| r.0 == obj)
}

fn alive(pid: u32) -> bool {
    unsafe { DosVerifyPidTid(pid, 1) == 0 }
}

/// Programs that ended (the desktop's timer).
pub fn tick() {
    let gone: Vec<usize> = list().iter().filter(|r| !alive(r.1)).map(|r| r.0).collect();
    if gone.is_empty() {
        return;
    }
    list().retain(|r| alive(r.1));
    for o in gone {
        crate::view::update_use(o);
    }
}

/// An object went: its program is nobody's.
pub fn forget(obj: usize) {
    list().retain(|r| r.0 != obj);
}

/// Bring the program of `obj` to the front, if it runs and has a
/// window or a session.
pub fn switch_to(obj: usize) -> bool {
    list().iter().rev().filter(|r| r.0 == obj && alive(r.1)).any(|r| unsafe { Rs2SwitchToProcess(r.1) != 0 })
}
