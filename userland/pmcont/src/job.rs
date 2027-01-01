//! Work that takes a while: one or more runs of CONTAINE.EXE, one after the
//! other, with their output on a pipe. They are started on the window's
//! thread (handles 1 and 2 are the whole process's); a thread for each reads
//! and tells the window.

use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;

use pmkit::*;

/// mp1: the job's number, mp2: a `Box<Vec<u8>>` of output.
pub const WM_OUTPUT: u32 = WM_USER + 1;
/// mp1: the job's number, mp2: the run's exit code.
pub const WM_ENDED: u32 = WM_USER + 2;

pub struct Job {
    pub key: u32,
    /// What the status line says ("Stopping pg").
    pub what: String,
    /// The container it is about (0: none), and its state meanwhile.
    pub id: u32,
    pub state: &'static str,
    /// The runs still to come (their arguments).
    pub runs: Vec<Vec<String>>,
    pub pid: u32,
    pub out: Vec<u8>,
    /// `CONTAINE list`: nobody asked for it.
    pub list: bool,
    /// The New container dialog comes back if it fails.
    pub form: bool,
    /// It fetches an image: can be stopped without harm.
    pub fetch: bool,
    pub cancelled: bool,
}

impl Job {
    pub fn new(what: String, runs: Vec<Vec<String>>) -> Job {
        Job { key: 0, what, id: 0, state: "", runs, pid: 0, out: Vec::new(), list: false, form: false, fetch: false, cancelled: false }
    }

    /// Start the next run; None: there is none.
    pub fn next(&mut self, hwnd: u32) -> Option<Result<(), u32>> {
        if self.runs.is_empty() {
            return None;
        }
        let args = self.runs.remove(0);
        self.out.clear();
        Some(start(&command_line(&args), hwnd, self.key).map(|pid| self.pid = pid))
    }

    pub fn kill(&mut self) {
        self.cancelled = true;
        self.runs.clear();
        // DKP_PROCESSTREE.
        unsafe { os2::DosKillProcess(1, self.pid) };
    }

    /// The last line it has written.
    pub fn last_line(&self) -> Vec<u8> {
        let t = crate::data::plain(&self.out);
        t.split(|&c| c == b'\n').rev().map(|l| l.strip_suffix(b"\r").unwrap_or(l)).find(|l| !l.is_empty()).unwrap_or(&[]).to_vec()
    }
}

/// Arguments as the C runtimes (and rs2libc) take them apart again.
pub fn command_line(args: &[String]) -> Vec<u8> {
    let mut v = Vec::new();
    for a in args {
        if !v.is_empty() {
            v.push(b' ');
        }
        if !a.is_empty() && !a.contains([' ', '\t', '"']) {
            v.extend_from_slice(a.as_bytes());
            continue;
        }
        // (A backslash before the closing quote would take it away.)
        let body = a.trim_end_matches('\\');
        v.push(b'"');
        v.extend_from_slice(body.replace('"', "\\\"").as_bytes());
        v.push(b'"');
        v.extend_from_slice(&a.as_bytes()[body.len()..]);
    }
    v
}

unsafe extern "C" {
    #[link_name = "DOSCALLS.228"]
    fn DosSearchPath(flags: u32, path: *const u8, name: *const u8, buf: *mut u8, cb: u32) -> u32;
}

/// CONTAINE.EXE's full name: on the start drive or along PATH.
pub fn program() -> Option<Vec<u8>> {
    let dir = [&[boot_drive()][..], b":\\OS2\\APPS\0"].concat();
    let n = b"CONTAINE.EXE\0".as_ptr();
    let mut buf = [0u8; 260];
    let found = unsafe { DosSearchPath(0, dir.as_ptr(), n, buf.as_mut_ptr(), 260) == 0 || DosSearchPath(2, b"PATH\0".as_ptr(), n, buf.as_mut_ptr(), 260) == 0 };
    found.then(|| until_nul(&buf).to_vec())
}

fn start(args: &[u8], hwnd: u32, key: u32) -> Result<u32, u32> {
    let path = z(&program().ok_or(2u32)?);
    let (mut r, mut w) = (0, 0);
    let rc = unsafe { os2::DosCreatePipe(&mut r, &mut w, 4096) };
    if rc != 0 {
        return Err(rc);
    }
    // The child gets the pipe as its handles 1 and 2, nothing else of it
    // (OPEN_FLAGS_NOINHERIT); then ours are put back.
    let mut saved = [u32::MAX; 2];
    unsafe {
        os2::DosSetFHState(r, 0x80);
        os2::DosSetFHState(w, 0x80);
        for (i, s) in saved.iter_mut().enumerate() {
            let mut h = i as u32 + 1;
            if os2::DosDupHandle(h, s) != 0 {
                *s = u32::MAX;
            } else {
                os2::DosSetFHState(*s, 0x80);
            }
            os2::DosDupHandle(w, &mut h);
            os2::DosSetFHState(h, 0);
        }
    }
    let a = [&b"CONTAINE.EXE\0 "[..], args, b"\0\0"].concat();
    let mut res = os2::ResultCodes { code_terminate: 0, code_result: 0 };
    let mut fail = [0u8; 64];
    // EXEC_ASYNCRESULT: the result is kept for DosWaitChild.
    let rc = unsafe { os2::DosExecPgm(fail.as_mut_ptr(), 64, 2, a.as_ptr(), core::ptr::null(), &mut res, path.as_ptr()) };
    unsafe {
        for (i, s) in saved.into_iter().enumerate() {
            let mut h = i as u32 + 1;
            if s == u32::MAX {
                os2::DosClose(h);
            } else {
                os2::DosDupHandle(s, &mut h);
                os2::DosClose(s);
            }
        }
        os2::DosClose(w);
    }
    if rc != 0 {
        unsafe { os2::DosClose(r) };
        return Err(rc);
    }
    let pid = res.code_terminate;
    let p = Box::into_raw(Box::new(Reader { pipe: r, pid, hwnd, key }));
    let mut tid = 0;
    let rc = unsafe { os2::DosCreateThread(&mut tid, reader, p as u32, 0, 0x8000) };
    if rc != 0 {
        drop(unsafe { Box::from_raw(p) });
        unsafe {
            os2::DosClose(r);
            os2::DosKillProcess(1, pid);
        }
        return Err(rc);
    }
    Ok(pid)
}

struct Reader {
    pipe: u32,
    pid: u32,
    hwnd: u32,
    key: u32,
}

/// Post until there is room in the window's queue.
fn tell(r: &Reader, msg: u32, mp2: u32) {
    while post(r.hwnd, msg, r.key, mp2) == 0 {
        unsafe { os2::DosSleep(50) };
    }
}

unsafe extern "C" fn reader(p: u32) {
    let r = unsafe { Box::from_raw(p as *mut Reader) };
    let mut buf = [0u8; 2048];
    loop {
        let mut got = 0;
        if unsafe { os2::DosRead(r.pipe, buf.as_mut_ptr(), buf.len() as u32, &mut got) } != 0 || got == 0 {
            break;
        }
        tell(&r, WM_OUTPUT, Box::into_raw(Box::new(buf[..got as usize].to_vec())) as u32);
    }
    unsafe { os2::DosClose(r.pipe) };
    let mut res = os2::ResultCodes { code_terminate: 0, code_result: 0 };
    let mut pid = 0;
    // DCWA_PROCESS, DCWW_WAIT.
    let rc = unsafe { os2::DosWaitChild(0, 0, &mut res, &mut pid, r.pid) };
    let code = if rc != 0 || res.code_terminate != 0 { 0xffff } else { res.code_result };
    tell(&r, WM_ENDED, code);
}

/// Run it in a window of its own (a terminal).
pub fn session(title: &str, args: &[String]) -> u32 {
    let Some(path) = program() else { return 2 };
    let (title, path) = (z(&crate::data::ansi(title)), z(&path));
    let inputs = z(&command_line(args));
    let sd = os2::StartData {
        length: core::mem::size_of::<os2::StartData>() as u16,
        related: 0,
        fgbg: 0,
        trace: 0,
        title: title.as_ptr(),
        name: path.as_ptr(),
        inputs: inputs.as_ptr(),
        termq: core::ptr::null(),
        env: core::ptr::null(),
        inherit: 1,
        // SSF_TYPE_WINDOWABLEVIO.
        session_type: 2,
    };
    let (mut sid, mut pid) = (0, 0);
    match unsafe { os2::DosStartSession(&sd, &mut sid, &mut pid) } {
        // (Started in the background.)
        457 => 0,
        rc => rc,
    }
}
