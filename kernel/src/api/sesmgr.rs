//! Session manager APIs: DosStartSession, DosSelectSession, DosSetSession,
//! DosStopSession (sessions themselves are in crate::session).

use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::sync::atomic::Ordering;

use super::{err, Ctx};
use crate::session;
use crate::task::process;

const ERROR_SMG_INVALID_SESSION_ID: u32 = 369;
const ERROR_SMG_SESSION_NOT_FOUND: u32 = 371;
const ERROR_SMG_SESSION_NOT_PARENT: u32 = 452;
const ERROR_SMG_INVALID_RELATED_OPT: u32 = 454;
const ERROR_SMG_INVALID_SELECT_OPT: u32 = 456;
const ERROR_SMG_START_IN_BACKGROUND: u32 = 457;
const ERROR_SMG_INVALID_STOP_OPTION: u32 = 458;
const ERROR_SMG_INVALID_DATA_LENGTH: u32 = 461;
const ERROR_SMG_INVALID_PROGRAM_TYPE: u32 = 491;

const SSF_TYPE_DEFAULT: u16 = 0;
const SSF_TYPE_FULLSCREEN: u16 = 1;
const SSF_TYPE_WINDOWABLEVIO: u16 = 2;
const SSF_TYPE_PM: u16 = 3;
const SSF_TYPE_VDM: u16 = 4;
const SSF_TYPE_WINDOWEDVDM: u16 = 7;
/// Win-OS/2 (PROG_30_STDSEAMLESSVDM 13 .. PROG_31_STD 20): seamless,
/// seamless in the common session (14, 16, 18), full screen (19, 20).
const PROG_30_STDSEAMLESSVDM: u16 = 13;
const PROG_31_STD: u16 = 20;

/// Win-OS/2's loader.
const WINOS2_PATH: &str = "C:\\OS2\\MDOS\\WINOS2\\WINOS2.COM";

/// The fields of STARTDATA rs2 uses.
/// STARTDATA PgmControl
const SSF_CONTROL_MAXIMIZE: u32 = 0x0002;
const SSF_CONTROL_MINIMIZE: u32 = 0x0004;

struct StartData {
    related: bool,
    background: bool,
    title: Option<String>,
    name: Option<String>,
    inputs: String,
    termq: Option<String>,
    env: Option<Vec<String>>,
    /// SessionType (SSF_TYPE_*).
    session_type: u16,
    /// TraceOpt: the program starts under DosDebug control.
    trace: bool,
    /// InheritOpt SSF_INHERTOPT_PARENT: the program gets the caller's
    /// open handles (Borland C++'s IDE starts its output filters so, on
    /// a pipe) instead of the session's console.
    inherit: bool,
    /// PgmControl's SSF_CONTROL_MAXIMIZE and SSF_CONTROL_MINIMIZE: how
    /// the program's window comes up (a VIO window as PMVIOWIN makes it;
    /// a PM program's first main window, Rs2TakeStartControl).
    control: u32,
}

/// Read STARTDATA (pointers are 16:16 for the 16-bit API).
fn read_start_data(c: &Ctx, at: u32) -> Result<StartData, u32> {
    let len = c.read_u16(at).ok_or(err::INVALID_ADDRESS)? as u32;
    if len < 24 {
        return Err(ERROR_SMG_INVALID_DATA_LENGTH);
    }
    let u16_at = |o: u32| if o + 2 <= len { c.read_u16(at + o).unwrap_or(0) } else { 0 };
    let ptr_at = |o: u32| {
        if o + 4 > len {
            return 0;
        }
        let v = c.read_u32(at + o).unwrap_or(0);
        if c.is16 { c.far16_to_flat(v) } else { v }
    };
    let str_at = |o: u32| match ptr_at(o) {
        0 => None,
        p => c.read_str(p, 1024),
    };
    let related = match u16_at(2) {
        0 => false,
        1 => true,
        _ => return Err(ERROR_SMG_INVALID_RELATED_OPT),
    };
    let ty = u16_at(30);
    if (ty > SSF_TYPE_WINDOWEDVDM && !(PROG_30_STDSEAMLESSVDM..=PROG_31_STD).contains(&ty)) || ty == 5 || ty == 6 {
        return Err(ERROR_SMG_INVALID_PROGRAM_TYPE);
    }
    let env = match ptr_at(24) {
        0 => None,
        p => Some(super::proc::read_block(c, p, 4096).unwrap_or_default()),
    };
    Ok(StartData {
        related,
        background: u16_at(4) & 1 != 0,
        title: str_at(8).filter(|s| !s.is_empty()),
        name: str_at(12).filter(|s| !s.is_empty()),
        inputs: str_at(16).unwrap_or_default(),
        termq: if related { str_at(20).filter(|s| !s.is_empty()) } else { None },
        env,
        session_type: ty,
        trace: u16_at(6) != 0,
        inherit: u16_at(28) == 1,
        control: u16_at(40) as u32 & (SSF_CONTROL_MAXIMIZE | SSF_CONTROL_MINIMIZE),
    })
}

/// Whether a session started by a process of `caller` with `ty` for a
/// program of FAPPTYP `app` runs in a PM window. As on OS/2: type 2
/// (windowable VIO) does, unless the program is not window compatible;
/// type 0 (default) does for a window-compatible program started from
/// PM or from a windowed session; full-screen (1) and PM (3) programs
/// never do.
fn wants_window(ty: u16, app: u32, caller: u32) -> bool {
    let app = app & 7;
    let from_pm = (caller != 0 && caller == session::pm_session()) || session::is_windowed(caller);
    match ty {
        SSF_TYPE_WINDOWABLEVIO => app != 1 && app != 3,
        SSF_TYPE_DEFAULT => app == 2 && from_pm,
        SSF_TYPE_FULLSCREEN | SSF_TYPE_PM => false,
        _ => false,
    }
}

/// The caller's session counts as the foreground one: it is, or it is a
/// windowed session (or PM) while PM is in front.
fn caller_in_front(caller: u32) -> bool {
    // A detached process (TCPSERV started by DETACH) is never in front: its
    // DosStartSession starts the session in the background (457), as on
    // OS/2. rs2's PM server (a PM program started in the background) is
    // the window list's owner and counts as PM's.
    if let Some(p) = crate::task::sched::current().process() {
        if p.background.load(Ordering::Relaxed) && p.exe.app_type & 7 != 3 {
            return false;
        }
    }
    let fg = session::foreground();
    fg == caller || (fg != 0 && fg == session::pm_session() && (caller == fg || session::is_windowed(caller)))
}

fn env_value(env: &[String], key: &str) -> Option<String> {
    env.iter().find_map(|e| {
        let (k, v) = e.split_once('=')?;
        k.eq_ignore_ascii_case(key).then(|| v.to_string())
    })
}

/// Find a program: as given, with .EXE (or .COM) added, then along PATH.
pub(super) fn find_program(c: &Ctx, name: &str, env: &[String]) -> Option<String> {
    let exists = |p: &str| super::file::resolve(c, p).ok().filter(|f| crate::fs::stat(f).is_ok()).map(|f| f.display());
    let has_ext = name.rsplit(['\\', '/']).next().is_some_and(|b| b.contains('.'));
    let candidates = |base: &str| {
        let mut v = alloc::vec![base.to_string()];
        if !has_ext {
            v.push(alloc::format!("{base}.EXE"));
            v.push(alloc::format!("{base}.COM"));
        }
        v
    };
    for cand in candidates(name) {
        if let Some(p) = exists(&cand) {
            return Some(p);
        }
    }
    if name.contains(['\\', '/', ':']) {
        return None;
    }
    let path = env_value(env, "PATH").unwrap_or_default();
    for dir in path.split(';').filter(|d| !d.is_empty()) {
        for cand in candidates(&alloc::format!("{}\\{}", dir.trim_end_matches('\\'), name)) {
            if let Some(p) = exists(&cand) {
                return Some(p);
            }
        }
    }
    None
}

/// Whether the program at `path` (its contents `data`) is a DOS program.
pub fn is_dos_program(path: &str, data: &[u8]) -> bool {
    let up = path.to_ascii_uppercase();
    up.ends_with(".COM") || up.ends_with(".BAT") || (data.len() >= 2 && super::module::app_type(data) == Ok(0x20))
}

/// Whether the file at `path` is a DOS program, from its headers only: a
/// .COM or .BAT, or an MZ executable with no NE/LE/LX/PE header behind it.
pub fn is_dos_file(path: &str) -> bool {
    let up = path.to_ascii_uppercase();
    if up.ends_with(".COM") || up.ends_with(".BAT") {
        return crate::fs::read_range(path, 0, 2).is_some_and(|h| h.len() < 2 || &h[..2] != b"MZ" || is_mz_only(path));
    }
    up.ends_with(".EXE") && is_mz_only(path)
}

fn is_mz_only(path: &str) -> bool {
    let Some(h) = crate::fs::read_range(path, 0, 0x40) else { return false };
    if h.len() < 0x40 || &h[..2] != b"MZ" && &h[..2] != b"ZM" {
        return false;
    }
    // As IBM's _ldrOpenNewExe: the new header is wherever 3Ch points,
    // whatever the relocation table offset says (bitwiseworks' wrapped
    // REXX programs, such as RPM's wps-object.exe, have 0 there).
    let lfanew = u32::from_le_bytes([h[0x3c], h[0x3d], h[0x3e], h[0x3f]]);
    if lfanew != 0 {
        if let Some(sig) = crate::fs::read_range(path, lfanew as u64, 2) {
            if matches!(&sig[..], b"NE" | b"LE" | b"LX" | b"PE") {
                return false;
            }
        }
    }
    true
}

/// Start a DOS session for DosExecPgm of a DOS program: unrelated, in
/// the foreground, windowed as the caller is.
pub fn start_dos_session(c: &Ctx, path: &str, inputs: &str, env: Vec<String>) -> Result<(u32, u32, u32), u32> {
    let sd = StartData { related: false, background: false, title: None, name: None, inputs: String::new(), termq: None, env: None, session_type: SSF_TYPE_DEFAULT, trace: false, inherit: false, control: 0 };
    start_dos(c, &sd, Some(path.to_string()), inputs, env)
}

/// Start a DOS session: VDM.EXE leads it, running `path` (a .COM, .EXE
/// or .BAT; none: COMMAND.COM) with `inputs`.
fn start_dos(c: &Ctx, sd: &StartData, path: Option<String>, inputs: &str, env: Vec<String>) -> Result<(u32, u32, u32), u32> {
    if crate::fs::read_file(crate::vdm::VDM_PATH).is_none() {
        return Err(ERROR_SMG_INVALID_PROGRAM_TYPE);
    }
    let prog = path.unwrap_or_else(|| String::from(crate::vdm::COMMAND_PATH));
    let base = prog.rsplit('\\').next().unwrap_or(&prog).to_string();
    let title = sd.title.clone().unwrap_or_else(|| base.clone());
    let caller_session = c.process.session.load(Ordering::Relaxed);
    let from_pm = (caller_session != 0 && caller_session == session::pm_session()) || session::is_windowed(caller_session);
    let mut windowed = match sd.session_type {
        SSF_TYPE_WINDOWEDVDM | SSF_TYPE_WINDOWABLEVIO => true,
        SSF_TYPE_VDM | SSF_TYPE_FULLSCREEN => false,
        _ => from_pm,
    };
    if windowed && !crate::viowin::ensure_host(env.clone()) {
        windowed = false;
    }
    let parent_pid = sd.related.then_some(c.process.pid);
    let sid = session::create(title, caller_session, parent_pid, sd.termq.clone());
    session::expect_leader(sid);
    session::set_start_control(sid, sd.control);
    session::make_windowable(sid, windowed);
    crate::vdm::register(sid);
    let args = if inputs.is_empty() { prog.clone() } else { alloc::format!("{prog} {inputs}") };
    let r = process::exec(process::ExecParams {
        path: crate::vdm::VDM_PATH,
        program: "VDM.EXE",
        args: &args,
        env,
        parent: Some(c.process.clone()),
        handles: super::file::console_handles(),
        detached: true,
        session: sid,
        traced: false,
    });
    let child = match r {
        Ok(p) => p,
        Err(e) => {
            session::discard(sid);
            crate::vdm::drop_session(sid);
            return Err(e);
        }
    };
    session::set_leader(sid, child.pid);
    let mut rc = 0;
    if windowed {
        crate::viowin::changed();
    }
    if !sd.background {
        if caller_in_front(caller_session) {
            session::select(sid);
            if windowed {
                crate::display::post_started(child.pid);
            }
        } else {
            rc = ERROR_SMG_START_IN_BACKGROUND;
        }
    }
    Ok((sid, child.pid, rc))
}

/// A Win-OS/2 session (docs/WINOS2.md): a DOS session running
/// WINOS2.COM with the program; seamless ones (with WINOS2_SEAMLESS=1)
/// in a PM window host that shows their windows, and the "common" ones
/// in one shared session, which gets later programs as requests.
fn start_winos2(c: &Ctx, sd: &StartData, mut env: Vec<String>) -> Result<(u32, u32, u32), u32> {
    let ty = sd.session_type;
    let seamless = ty < 19;
    let common = seamless && ty % 2 == 0;
    let mut cmd = sd.name.clone().unwrap_or_default();
    if !sd.inputs.is_empty() {
        if !cmd.is_empty() {
            cmd.push(' ');
        }
        cmd.push_str(sd.inputs.trim());
    }
    if common {
        if let Some(sid) = crate::vdm::seamless_common() {
            if crate::vdm::run_in(sid, if cmd.is_empty() { "PROGMAN.EXE" } else { &cmd }) {
                return Ok((sid, session::leader(sid).unwrap_or(0), 0));
            }
        }
    }
    if seamless {
        env.retain(|e| !e.to_ascii_uppercase().starts_with("WINOS2_SEAMLESS="));
        env.push(String::from("WINOS2_SEAMLESS=1"));
    }
    let mut sd2 = StartData { related: sd.related, background: sd.background, title: sd.title.clone(), name: None, inputs: String::new(), termq: sd.termq.clone(), env: None, session_type: if seamless { SSF_TYPE_WINDOWEDVDM } else { SSF_TYPE_VDM }, trace: false, inherit: false, control: sd.control };
    if sd2.title.is_none() {
        sd2.title = Some(String::from(if seamless { "WIN-OS/2" } else { "WIN-OS/2 Full Screen" }));
    }
    let r = start_dos(c, &sd2, Some(String::from(WINOS2_PATH)), &cmd, env)?;
    if common {
        crate::vdm::set_seamless_common(r.0);
    }
    Ok(r)
}

/// Start a session; returns (session id, pid, return code).
fn start(c: &Ctx, sd: StartData) -> Result<(u32, u32, u32), u32> {
    let env = sd.env.clone().unwrap_or_else(|| super::proc::parent_env(c));
    if (PROG_30_STDSEAMLESSVDM..=PROG_31_STD).contains(&sd.session_type) {
        return start_winos2(c, &sd, env);
    }
    let comspec = env_value(&env, "COMSPEC").unwrap_or_else(|| String::from("C:\\OS2\\CMD.EXE"));
    let dos_type = sd.session_type == SSF_TYPE_VDM || sd.session_type == SSF_TYPE_WINDOWEDVDM;
    if dos_type {
        let path = match &sd.name {
            None => None,
            Some(n) => Some(find_program(c, n, &env).ok_or(err::FILE_NOT_FOUND)?),
        };
        return start_dos(c, &sd, path, &sd.inputs, env);
    }
    // No program: a command processor. Batch files run under one too
    // (.BAT ones under COMMAND.COM in a DOS session).
    let (name, inputs) = match &sd.name {
        None => (comspec.clone(), sd.inputs.clone()),
        Some(n) => {
            let upper = n.to_ascii_uppercase();
            if upper.ends_with(".BAT") {
                let path = find_program(c, n, &env).ok_or(err::FILE_NOT_FOUND)?;
                return start_dos(c, &sd, Some(path), &sd.inputs, env);
            }
            if upper.ends_with(".CMD") {
                (comspec.clone(), alloc::format!("/C {} {}", n, sd.inputs))
            } else {
                (n.clone(), sd.inputs.clone())
            }
        }
    };
    let path = find_program(c, &name, &env).ok_or(err::FILE_NOT_FOUND)?;
    if is_dos_file(&path) {
        return start_dos(c, &sd, Some(path), &inputs, env);
    }
    let data = crate::fs::read_file(&path).unwrap_or_default();
    let program = path.rsplit('\\').next().unwrap_or(&path).to_string();
    let title = sd.title.clone().unwrap_or_else(|| program.clone());
    let caller_session = c.process.session.load(Ordering::Relaxed);
    let parent_pid = sd.related.then_some(c.process.pid);
    let app = super::module::app_type(&data).unwrap_or(0);
    let mut windowed = wants_window(sd.session_type, app, caller_session);
    // The window needs the PM host; without it the session runs full
    // screen.
    if windowed && !crate::viowin::ensure_host(env.clone()) {
        windowed = false;
    }
    let sid = session::create(title, caller_session, parent_pid, sd.termq.clone());
    session::expect_leader(sid);
    session::set_start_control(sid, sd.control);
    if windowed {
        session::make_windowed(sid);
    }
    let handles = if sd.inherit { super::proc::inherited_handles(&c.process) } else { super::file::console_handles() };
    let r = process::exec(process::ExecParams {
        path: &path,
        program: &path,
        args: &inputs,
        env,
        parent: Some(c.process.clone()),
        handles,
        detached: true,
        session: sid,
        traced: sd.trace,
    });
    let child = match r {
        Ok(p) => p,
        Err(e) => {
            session::discard(sid);
            return Err(e);
        }
    };
    child.start_control.store(sd.control, Ordering::Relaxed);
    session::set_leader(sid, child.pid);
    let mut rc = 0;
    if windowed {
        crate::viowin::changed();
    }
    if !sd.background {
        if !caller_in_front(caller_session) {
            rc = ERROR_SMG_START_IN_BACKGROUND;
        } else if app & 7 == 3 {
            crate::display::post_started(child.pid);
            // A PM program joins the PM session when it maps the display
            // (Rs2MapDisplay brings PM to the front then): its own session
            // never has a picture, and showing it put a blank screen up
            // until then.
            let pm = session::pm_session();
            if pm != 0 && session::foreground() != pm {
                session::select(pm);
            }
        } else {
            session::select(sid);
            if windowed {
                crate::display::post_started(child.pid);
            }
        }
    }
    Ok((sid, child.pid, rc))
}

/// DosStartSession(pStartData, pulSessID, ppid)
pub fn dos_start_session(c: &mut Ctx) -> u32 {
    let (psd, psid, ppid) = if c.is16 { (c.ptr(0), c.ptr(1), c.ptr(2)) } else { (c.arg(0), c.arg(1), c.arg(2)) };
    let sd = match read_start_data(c, psd) {
        Ok(s) => s,
        Err(e) => return e,
    };
    let related = sd.related;
    match start(c, sd) {
        Ok((sid, pid, rc)) => {
            // The session ID is only meaningful for related sessions.
            let sid = if related { sid } else { 0 };
            if c.is16 {
                if psid != 0 {
                    c.write_u16(psid, sid as u16);
                }
                if ppid != 0 {
                    c.write_u16(ppid, pid as u16);
                }
            } else {
                if psid != 0 {
                    c.write_u32(psid, sid);
                }
                if ppid != 0 {
                    c.write_u32(ppid, pid);
                }
            }
            rc
        }
        Err(e) => e,
    }
}

/// A child session of the caller, by ID.
fn own_child(c: &Ctx, sid: u32) -> Result<u32, u32> {
    if sid == 0 {
        return Err(ERROR_SMG_INVALID_SESSION_ID);
    }
    if !session::exists(sid) {
        return Err(ERROR_SMG_SESSION_NOT_FOUND);
    }
    if session::parent_pid(sid) != Some(c.process.pid) {
        return Err(ERROR_SMG_SESSION_NOT_PARENT);
    }
    Ok(sid)
}

/// DosSelectSession(idSession): 0 = the caller's own session.
pub fn dos_select_session(c: &mut Ctx) -> u32 {
    let sid = c.arg(0) & if c.is16 { 0xffff } else { u32::MAX };
    let target = if sid == 0 {
        c.process.session.load(Ordering::Relaxed)
    } else {
        match own_child(c, sid) {
            Ok(s) => s,
            Err(e) => return e,
        }
    };
    // Only the foreground session may move the focus.
    let mine = c.process.session.load(Ordering::Relaxed);
    let fg = session::foreground();
    if fg != mine && fg != target && session::parent_pid(fg) != Some(c.process.pid) {
        return ERROR_SMG_INVALID_SELECT_OPT;
    }
    session::select(target);
    0
}

/// DosSetSession(idSession, pStatusData): selectability and bonding are
/// accepted but have no effect yet.
pub fn dos_set_session(c: &mut Ctx) -> u32 {
    let sid = c.arg(0) & if c.is16 { 0xffff } else { u32::MAX };
    match own_child(c, sid) {
        Ok(_) => 0,
        Err(e) => e,
    }
}

/// DosStopSession(scope, idSession)
pub fn dos_stop_session(c: &mut Ctx) -> u32 {
    let (scope, sid) = (c.arg(0) & 0xffff, c.arg(1) & if c.is16 { 0xffff } else { u32::MAX });
    let targets = match scope {
        0 => match own_child(c, sid) {
            Ok(s) => alloc::vec![s],
            Err(e) => return e,
        },
        1 => session::children_of(c.process.pid),
        _ => return ERROR_SMG_INVALID_STOP_OPTION,
    };
    for sid in targets {
        for p in process::all() {
            if p.session.load(Ordering::Relaxed) == sid && p.exit_info().is_none() {
                p.exit(3, 0); // TC_KILLPROCESS
            }
        }
    }
    0
}
