//! The command line, the environment, processes and modules.
//!
//! Module handles: a PE module's is its image base, as on Windows; an rs2
//! DLL's (W32KERN for KERNEL32...) is its OS/2 module handle, a small
//! number GetProcAddress also takes.

use alloc::sync::Arc;
use alloc::vec::Vec;

use crate::handles::{self, Obj, CURRENT_PROCESS};
use crate::sync::{Kind, Waitable, STILL_ACTIVE};
use crate::text::{from_wide, to_wide};
use crate::{cstr, err, fail, put_str, put_wstr, set_error, win_error, wstr, z, Global, FALSE, TRUE};

struct Proc {
    /// GetCommandLineA's string (NUL-terminated) and its UTF-16 copy.
    cmdline: Vec<u8>,
    cmdline_w: Vec<u16>,
    /// The program's name, for the process parameters.
    image_w: Vec<u16>,
    /// VAR=VALUE strings.
    env: Vec<Vec<u8>>,
    /// The ANSI and UTF-16 environment blocks handed out last.
    /// The system's TZ, taken out of `env`.
    tz: Option<Vec<u8>>,
    env_block: Vec<u8>,
    env_block_w: Vec<u16>,
    pid: u32,
    /// The show state the starter asked for (SW_*), 0 for none:
    /// STARTUPINFO's wShowWindow with STARTF_USESHOWWINDOW.
    show: u32,
    /// What the parent said of the handles inherited (handles::VAR).
    handles: Vec<u8>,
    /// The process's integrity level (S-1-16-n), and what the thread `.0`
    /// asked the next child to have.
    integrity: u32,
    next_integrity: Option<(u32, u32)>,
    /// STARTUPINFO's lpReserved2, as the parent gave it.
    reserved2: Vec<u8>,
}

/// The variable that carries STARTUPINFO's lpReserved2 to the child (which
/// does not see it), in hexadecimal: a C runtime's files, Cygwin's fork.
const RESERVED2_VAR: &[u8] = b"RS2_RESERVED2";

/// S-1-16-12288, high: the one user is an administrator, and nothing asks
/// before a program is one too.
pub const HIGH_INTEGRITY: u32 = 0x3000;

/// The variable that carries another integrity level to a child (which does
/// not see it).
const INTEGRITY_VAR: &[u8] = b"RS2_INTEGRITY";

/// Rs2W32Integrity(), for W32ADV's tokens: the process's integrity level.
#[unsafe(no_mangle)]
pub extern "stdcall" fn Rs2W32Integrity() -> u32 {
    P.with(|x| x.integrity)
}

/// Rs2W32NextIntegrity(level): of the process this thread makes next
/// (CreateProcessWithTokenW).
#[unsafe(no_mangle)]
pub extern "stdcall" fn Rs2W32NextIntegrity(level: u32) {
    let me = crate::sync::GetCurrentThreadId();
    P.with(|x| x.next_integrity = Some((me, level)));
}

pub fn given_handles() -> Vec<u8> {
    P.with(|x| core::mem::take(&mut x.handles))
}

static P: Global<Proc> = Global::new(Proc { cmdline: Vec::new(), cmdline_w: Vec::new(), image_w: Vec::new(), env: Vec::new(), tz: None, env_block: Vec::new(), env_block_w: Vec::new(), pid: 0, show: 0, handles: Vec::new(), integrity: HIGH_INTEGRITY, next_integrity: None, reserved2: Vec::new() });

/// Quote a program name for a command line if it needs it.
fn quoted(p: &[u8]) -> Vec<u8> {
    if p.contains(&b' ') && !p.starts_with(b"\"") {
        let mut v = alloc::vec![b'"'];
        v.extend_from_slice(p);
        v.push(b'"');
        v
    } else {
        p.to_vec()
    }
}

/// The environment variable that carries a show state (SW_*) to a
/// program started by CreateProcess: rs2's STARTUPINFO.wShowWindow.
const SHOW_VAR: &[u8] = b"RS2_SHOWWINDOW";

unsafe extern "C" {
    /// The STARTDATA PgmControl the program's session was started with
    /// (SSF_CONTROL_MAXIMIZE 2, SSF_CONTROL_MINIMIZE 4), once.
    #[link_name = "RS2API.28"]
    fn Rs2TakeStartControl() -> u32;
}

pub fn init() {
    let (mut tib, mut pib) = (core::ptr::null_mut(), core::ptr::null_mut());
    unsafe { os2::DosGetInfoBlocks(&mut tib, &mut pib) };
    let pib = unsafe { &*pib };
    // OS/2's command line: the program as started, NUL, the arguments.
    let prog = unsafe { cstr(pib.pchcmd) };
    let args = unsafe { cstr(pib.pchcmd.add(prog.len() + 1)) };
    let mut cl = quoted(prog);
    if !args.is_empty() {
        if !args.starts_with(b" ") && !args.starts_with(b"\t") {
            cl.push(b' ');
        }
        cl.extend_from_slice(args);
    }
    if let Some(more) = crate::misc::app_arguments(args) {
        cl.extend_from_slice(more);
    }
    let mut env = Vec::new();
    let mut p = pib.pchenv;
    loop {
        let s = unsafe { cstr(p) };
        if s.is_empty() {
            break;
        }
        env.push(s.to_vec());
        p = unsafe { p.add(s.len() + 1) };
    }
    // What every 64-bit program finds in Windows' environment.
    #[cfg(target_arch = "x86_64")]
    {
        let win = crate::misc::windows_path(env.iter().find(|e| key_of(e).eq_ignore_ascii_case(b"WINDIR") || key_of(e).eq_ignore_ascii_case(b"SystemRoot")).map(|e| e[key_of(e).len() + 1..].to_vec()));
        for (name, v) in [(&b"SystemRoot"[..], &win[..]), (b"windir", &win), (b"SystemDrive", &win[..2]), (b"PROCESSOR_ARCHITECTURE", b"AMD64"), (b"OS", b"Windows_NT")] {
            if !env.iter().any(|e| key_of(e).eq_ignore_ascii_case(name)) {
                env.push([name, b"=", v].concat());
            }
        }
    }
    // wgpu (the graphics library of Rust's programs) would try Direct3D 12
    // first, and some programs nothing after it: OpenGL is what is here.
    if !env.iter().any(|e| key_of(e).eq_ignore_ascii_case(b"WGPU_BACKEND")) {
        env.push(b"WGPU_BACKEND=gl".to_vec());
    }
    // The starter's STARTUPINFO show state travels as SHOW_VAR (a
    // shortcut's "Run" setting, CreateProcess's wShowWindow); the
    // program does not see it, and its own children do not inherit it.
    let var = env.iter().position(|e| key_of(e).eq_ignore_ascii_case(SHOW_VAR)).map(|i| {
        let e = env.remove(i);
        e[SHOW_VAR.len() + 1..].iter().take_while(|c| c.is_ascii_digit()).fold(0u32, |n, &c| n * 10 + (c - b'0') as u32)
    });
    let given = env.iter().position(|e| key_of(e) == handles::VAR).map(|i| env.remove(i));
    let integrity = env.iter().position(|e| key_of(e) == INTEGRITY_VAR).map(|i| env.remove(i)).and_then(|e| core::str::from_utf8(&e[INTEGRITY_VAR.len() + 1..]).ok()?.parse().ok());
    let reserved2 = env.iter().position(|e| key_of(e) == RESERVED2_VAR).map_or(Vec::new(), |i| {
        let e = env.remove(i);
        let d = |c: u8| (c as char).to_digit(16).unwrap_or(0) as u8;
        e[RESERVED2_VAR.len() + 1..].chunks_exact(2).map(|p| d(p[0]) << 4 | d(p[1])).collect()
    });
    // CONFIG.SYS's TZ is in OS/2's form, which Microsoft's C runtimes read
    // as nonsense ("AEST-10..." as UTC). Windows sets none: they ask
    // GetTimeZoneInformation then. OS/2 programs started from here get it.
    let sys = os2::zone::query().tz;
    let tz = env.iter().position(|e| key_of(e).eq_ignore_ascii_case(b"TZ") && !sys.is_empty() && e[3..].trim_ascii() == sys.as_bytes()).map(|i| env.remove(i));
    // Windows always sets these; programs look there without asking
    // SHGetFolderPath (SBCL's ASDF). Its folders, w32shell/src/pidl.rs.
    let of = |env: &[Vec<u8>], n: &[u8]| env.iter().find(|e| key_of(e).eq_ignore_ascii_case(n)).map(|e| e[key_of(e).len() + 1..].to_vec());
    // (Set to what it is without one, by this for a parent process, it is
    // as if there were none.)
    let own = crate::misc::windows_path(of(&env, b"WINDIR").or_else(|| of(&env, b"SystemRoot")));
    let user = of(&env, b"USERPROFILE").filter(|v| !v.is_empty() && !v.eq_ignore_ascii_case(&own));
    let all = user.as_ref().map(|p| {
        let n = p.iter().rposition(|&c| c == b'\\').filter(|&i| i > 2).unwrap_or(p.len().min(2));
        [&p[..n], b"\\All Users"].concat()
    });
    let user = user.unwrap_or(own);
    let all = all.unwrap_or_else(|| user.clone());
    for (n, base, sub) in [
        (&b"APPDATA"[..], &user, &b"\\Application Data"[..]),
        (b"LOCALAPPDATA", &user, b"\\Local Settings\\Application Data"),
        (b"ALLUSERSPROFILE", &all, b""),
    ] {
        if of(&env, n).is_none() {
            env.push([n, b"=", base, sub].concat());
        }
    }
    #[cfg(target_arch = "x86_64")]
    if of(&env, b"USERPROFILE").is_none() {
        env.push([b"USERPROFILE=", &user[..]].concat());
    }
    // A session started maximized or minimized (STARTDATA PgmControl:
    // the desktop starts shortcuts so) is SW_SHOWMAXIMIZED or
    // SW_SHOWMINNOACTIVE; taking it keeps PMWIN from applying it again.
    let ctl = unsafe { Rs2TakeStartControl() };
    let show = var.unwrap_or(if ctl & 4 != 0 {
        7
    } else if ctl & 2 != 0 {
        3
    } else {
        0
    });
    P.with(|x| {
        x.show = show;
        x.cmdline_w = to_wide(&cl);
        x.cmdline_w.push(0);
        x.image_w = to_wide(prog);
        x.image_w.push(0);
        cl.push(0);
        x.cmdline = cl;
        x.env = env;
        x.tz = tz;
        x.pid = pib.pid;
        x.integrity = integrity.unwrap_or(HIGH_INTEGRITY);
        x.reserved2 = reserved2;
        x.handles = given.map_or(Vec::new(), |e| e[handles::VAR.len() + 1..].to_vec());
    });
}

/// The current directory in the process parameters: its name, with `\\` at
/// the end.
pub fn current_directory() {
    static NAME: Global<[u16; 264]> = Global::new([0; 264]);
    let p = unsafe { ((crate::teb_ptr(crate::TEB_PEB) + 4 * size_of::<usize>()) as *const usize).read() };
    if p == 0 {
        return;
    }
    NAME.with(|n| unsafe {
        let mut len = crate::file::GetCurrentDirectoryW(262, n.as_mut_ptr()).min(262) as usize;
        if len > 0 && n[len - 1] != b'\\' as u16 {
            n[len] = b'\\' as u16;
            len += 1;
        }
        n[len] = 0;
        let s = p + 0x10 + 5 * size_of::<usize>();
        (s as *mut u32).write(528 << 16 | 2 * len as u32);
        ((s + size_of::<usize>()) as *mut usize).write(n.as_ptr() as usize);
    });
}

/// The PEB's ProcessParameters (RTL_USER_PROCESS_PARAMETERS), in the
/// PEB's own page: Microsoft's C runtime, linked into a program (Visual
/// Studio 2015 on), looks at their Flags when the program ends.
pub fn parameters() {
    const AT: usize = 0x800;
    const W: usize = size_of::<usize>();
    let peb = crate::teb_ptr(crate::TEB_PEB);
    let p = peb + AT;
    let put = |o: usize, v: usize| unsafe { ((p + o) as *mut usize).write(v) };
    let string = |o: usize, s: &[u16]| {
        // UNICODE_STRING: Length, MaximumLength (bytes), Buffer.
        let n = 2 * s.len() as u32;
        unsafe { ((p + o) as *mut u32).write(n << 16 | (n - 2) & 0xffff) };
        put(o + W, s.as_ptr() as usize);
    };
    let size = if W == 8 { 0x400 } else { 0x298 };
    // MaximumLength, Length, Flags (1: its pointers are addresses).
    unsafe { (p as *mut [u32; 3]).write([size, size, 1]) };
    let std = 0x10 + 2 * W;
    for i in 0..3 {
        put(std + i * W, crate::handles::GetStdHandle(-10i32 as u32 - i as u32));
    }
    P.with(|x| {
        // After CurrentDirectory (a string and a handle) and DllPath.
        let image = std + 8 * W;
        string(image, &x.image_w);
        string(image + 2 * W, &x.cmdline_w);
    });
    unsafe { ((peb + 4 * W) as *mut usize).write(p) };
    current_directory();
    // LoaderLock: a critical section nobody is in. (Crash reporters,
    // Sublime Text's, look there whether the thread that ends is loading
    // a DLL.)
    static LOADER_LOCK: crate::Global<[usize; 6]> = crate::Global::new([0; 6]);
    LOADER_LOCK.with(|l| unsafe {
        crate::sync::InitializeCriticalSection(l.as_mut_ptr().cast());
        ((peb + if W == 8 { 0x110 } else { 0xa0 }) as *mut usize).write(l.as_ptr() as usize);
    });
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetCommandLineA() -> *const u8 {
    P.with(|x| x.cmdline.as_ptr())
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetCommandLineW() -> *const u16 {
    P.with(|x| x.cmdline_w.as_ptr())
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetCurrentProcessId() -> u32 {
    P.with(|x| x.pid)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetCurrentProcess() -> usize {
    crate::handle(CURRENT_PROCESS)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetProcessId(h: u32) -> u32 {
    if h == CURRENT_PROCESS {
        return GetCurrentProcessId();
    }
    let pid = crate::handles::waitable(h).and_then(|o| {
        o.read(|k| match k {
            // (0: this process, current_process_object.)
            crate::sync::Kind::Process { pid: 0, .. } => Some(GetCurrentProcessId()),
            crate::sync::Kind::Process { pid, .. } => Some(*pid),
            _ => None,
        })
    });
    pid.unwrap_or_else(|| fail(err::INVALID_HANDLE, 0))
}

// ---- The environment ----

fn key_of(s: &[u8]) -> &[u8] {
    // "=C:=C:\DIR" variables keep their leading '='.
    let start = if s.starts_with(b"=") { 1 } else { 0 };
    match s[start..].iter().position(|&c| c == b'=') {
        Some(i) => &s[..start + i],
        None => s,
    }
}

pub fn env_get(name: &[u8]) -> Option<Vec<u8>> {
    P.with(|x| x.env.iter().find(|e| key_of(e).eq_ignore_ascii_case(name)).map(|e| e[key_of(e).len() + 1..].to_vec()))
}

pub fn env_set(name: &[u8], value: Option<&[u8]>) {
    P.with(|x| {
        x.env.retain(|e| !key_of(e).eq_ignore_ascii_case(name));
        if let Some(v) = value {
            let mut s = name.to_vec();
            s.push(b'=');
            s.extend_from_slice(v);
            x.env.push(s);
        }
    });
}

/// The environment as an OS/2 or Windows block: strings, then a NUL. A
/// child process (`child`) gets the system's TZ too.
pub fn env_block(child: bool) -> Vec<u8> {
    P.with(|x| {
        let mut b = Vec::new();
        if let Some(tz) = x.tz.as_ref().filter(|_| child && !x.env.iter().any(|e| key_of(e).eq_ignore_ascii_case(b"TZ"))) {
            b.extend_from_slice(tz);
            b.push(0);
        }
        for e in &x.env {
            b.extend_from_slice(e);
            b.push(0);
        }
        if b.is_empty() {
            b.push(0);
        }
        b.push(0);
        b
    })
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetEnvironmentVariableA(name: *const u8, buf: *mut u8, size: u32) -> u32 {
    match env_get(unsafe { cstr(name) }) {
        Some(v) => {
            set_error(0);
            unsafe { put_str(&v, buf, size) }
        }
        None => fail(err::ENVVAR_NOT_FOUND, 0),
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetEnvironmentVariableW(name: *const u16, buf: *mut u16, size: u32) -> u32 {
    match env_get(&from_wide(unsafe { wstr(name) })) {
        Some(v) => unsafe { put_wstr(&to_wide(&v), buf, size) },
        None => fail(err::ENVVAR_NOT_FOUND, 0),
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SetEnvironmentVariableA(name: *const u8, value: *const u8) -> i32 {
    let n = unsafe { cstr(name) };
    if n.is_empty() {
        return fail(err::INVALID_PARAMETER, FALSE);
    }
    env_set(n, if value.is_null() { None } else { Some(unsafe { cstr(value) }) });
    TRUE
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SetEnvironmentVariableW(name: *const u16, value: *const u16) -> i32 {
    let n = from_wide(unsafe { wstr(name) });
    let v = if value.is_null() { None } else { Some(from_wide(unsafe { wstr(value) })) };
    env_set(&n, v.as_deref());
    TRUE
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetEnvironmentStringsA() -> *const u8 {
    let b = env_block(false);
    P.with(|x| {
        x.env_block = b;
        x.env_block.as_ptr()
    })
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetEnvironmentStrings() -> *const u8 {
    GetEnvironmentStringsA()
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetEnvironmentStringsW() -> *const u16 {
    let b = to_wide(&env_block(false));
    P.with(|x| {
        x.env_block_w = b;
        x.env_block_w.as_ptr()
    })
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn FreeEnvironmentStringsA(_p: usize) -> i32 {
    TRUE
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn FreeEnvironmentStringsW(_p: usize) -> i32 {
    TRUE
}

fn expand(s: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < s.len() {
        if s[i] == b'%' {
            if let Some(j) = s[i + 1..].iter().position(|&c| c == b'%') {
                let name = &s[i + 1..i + 1 + j];
                if let Some(v) = (!name.is_empty()).then(|| env_get(name)).flatten() {
                    out.extend_from_slice(&v);
                    i += j + 2;
                    continue;
                }
            }
        }
        out.push(s[i]);
        i += 1;
    }
    out
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn ExpandEnvironmentStringsA(src: *const u8, dst: *mut u8, size: u32) -> u32 {
    let e = expand(unsafe { cstr(src) });
    if dst.is_null() || (size as usize) < e.len() + 1 {
        return e.len() as u32 + 1;
    }
    unsafe { put_str(&e, dst, size) + 1 }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn ExpandEnvironmentStringsW(src: *const u16, dst: *mut u16, size: u32) -> u32 {
    let e = to_wide(&expand(&from_wide(unsafe { wstr(src) })));
    if dst.is_null() || (size as usize) < e.len() + 1 {
        return e.len() as u32 + 1;
    }
    unsafe { put_wstr(&e, dst, size) + 1 }
}

// ---- Processes ----

static SELF: Global<Option<Arc<Waitable>>> = Global::new(None);

/// GetCurrentProcess()'s object (never signalled while we run).
pub fn current_process_object() -> Arc<Waitable> {
    SELF.with(|s| s.get_or_insert_with(|| Waitable::new(Kind::Process { pid: 0, done: false, code: STILL_ACTIVE })).clone())
}

/// The exit code of child `pid` if it has ended (collected once: the
/// object keeps it).
pub fn child_ended(pid: u32) -> Option<u32> {
    // (A debuggee's end is its exit event's, debug.rs.)
    if pid == 0 || crate::debug::debuggee(pid) {
        return None;
    }
    let mut res = os2::ResultCodes { code_terminate: 0, code_result: 0 };
    let mut got = 0u32;
    let rc = unsafe { os2::DosWaitChild(os2::DCWA_PROCESS, os2::DCWW_NOWAIT, &mut res, &mut got, pid) };
    match rc {
        0 => Some(if res.code_terminate == 0 { res.code_result } else { 0xC000_0005 }),
        // ERROR_CHILD_NOT_COMPLETE
        129 => None,
        // Not our child (OpenProcess on another program, as Firebird's
        // client watches its server so) or collected already: ended when
        // it no longer runs. It ended at once before, so the client saw its
        // server gone ("connection lost to database").
        _ if crate::shared::alive(pid) => None,
        _ => Some(0),
    }
}

/// Directories programs and DLLs are looked for in: the program's, the
/// current one, the system and Windows directories, the PATH, rs2's own.
pub fn search_dirs() -> Vec<Vec<u8>> {
    let mut v = Vec::new();
    let mut exe = [0u8; 260];
    let n = unsafe { GetModuleFileNameA(0, exe.as_mut_ptr(), 260) } as usize;
    if let Some(i) = exe[..n].iter().rposition(|&c| c == b'\\') {
        v.push(exe[..i].to_vec());
    }
    v.push(crate::file::current_dir(crate::file::current_drive()));
    v.push(crate::misc::system_dir());
    v.push(crate::misc::windows_dir());
    if let Some(p) = env_get(b"PATH") {
        for d in p.split(|&c| c == b';').filter(|d| !d.is_empty()) {
            v.push(d.to_vec());
        }
    }
    // Where rs2 keeps what Windows has in its system directory (CMD.EXE,
    // MSIEXEC.EXE, REGSVR32.EXE): found whatever the PATH (Oracle's
    // installer sets one of its own directory alone).
    let mut drive = 0u32;
    unsafe { os2::DosQuerySysInfo(5, 5, &mut drive, 4) };
    for d in [&b":\\OS2"[..], b":\\RS2"] {
        v.push([&[b'@' + drive as u8], d].concat());
    }
    v
}

fn exists(p: &[u8]) -> bool {
    (unsafe { crate::file::GetFileAttributesA(z(p).as_ptr()) }) != crate::file::INVALID_FILE_ATTRIBUTES
}

/// Find a program: with ".EXE" if it has no extension, in the search
/// directories unless it has a path.
fn find_program(name: &[u8]) -> Option<Vec<u8>> {
    let base = name.rsplit(|&c| c == b'\\' || c == b'/').next().unwrap_or(name);
    let mut cands = alloc::vec![name.to_vec()];
    if !base.contains(&b'.') {
        let mut n = name.to_vec();
        n.extend_from_slice(b".EXE");
        cands.insert(0, n);
    }
    if name.contains(&b'\\') || name.contains(&b'/') || name.contains(&b':') {
        if let Some(p) = cands.iter().find_map(|c| system_exe(c)) {
            return Some(p);
        }
        if let Some(c) = cands.iter().find(|c| exists(c)) {
            return Some(crate::file::full_path(c));
        }
        return system_program(name);
    }
    for d in search_dirs() {
        for c in &cands {
            let mut p = d.clone();
            if !p.ends_with(b"\\") {
                p.push(b'\\');
            }
            p.extend_from_slice(c);
            // (The system directory answers for rs2's own programs.)
            if let Some(f) = system_exe(&p) {
                return Some(f);
            }
            if exists(&p) {
                return Some(crate::file::full_path(&p));
            }
        }
    }
    None
}

/// Windows's own programs (msiexec.exe, regsvr32.exe, rundll32.exe) asked
/// for by a path in its system directory, which has no such file: rs2
/// keeps them on the PATH. The file found there.
pub(crate) fn system_program(name: &[u8]) -> Option<Vec<u8>> {
    let base = name.rsplit(|&c| c == b'\\' || c == b'/').next().unwrap_or(name);
    let dir = &name[..name.len() - base.len()];
    let dir = dir.strip_suffix(b"\\").or_else(|| dir.strip_suffix(b"/")).unwrap_or(dir);
    let win = crate::misc::windows_dir();
    if base.is_empty() || (!dir.eq_ignore_ascii_case(&win) && ![&b"\\SYSTEM32"[..], crate::misc::SYSTEM].iter().any(|s| dir.eq_ignore_ascii_case(&[&win[..], s].concat()))) {
        return None;
    }
    find_program(base)
}

/// A program of Windows' system directory (`C:\\WIN32\\System32\\cmd.exe`)
/// that is not there but in rs2's \\OS2 or \\RS2: its file. Programs look
/// whether there is one (IntelliJ, for the shells it offers). Only for
/// questions: what writes or deletes must not reach rs2's own.
pub(crate) fn system_exe(name: &[u8]) -> Option<Vec<u8>> {
    let base = name.rsplit(|&c| c == b'\\' || c == b'/').next().unwrap_or(name);
    let dir = name[..name.len() - base.len()].strip_suffix(b"\\").or_else(|| name[..name.len() - base.len()].strip_suffix(b"/"))?;
    let sub = dir.rsplit(|&c| c == b'\\' || c == b'/').next()?;
    if base.len() < 5 || !base[base.len() - 4..].eq_ignore_ascii_case(b".EXE") || ![&b"SYSTEM32"[..], b"SYSTEM64", b"SYSWOW64"].iter().any(|s| sub.eq_ignore_ascii_case(s)) {
        return None;
    }
    let parent = &dir[..dir.len() - sub.len()];
    if !parent[..parent.len().saturating_sub(1)].eq_ignore_ascii_case(&crate::misc::windows_dir()) {
        return None;
    }
    let there = |p: &[u8]| {
        let mut st = [0u8; 24];
        unsafe { os2::DosQueryPathInfo(z(p).as_ptr(), 1, st.as_mut_ptr(), 24) == 0 }
    };
    if there(name) {
        return None;
    }
    let drive = b'A' + crate::file::boot_drive() as u8 - 1;
    [&b":\\OS2\\"[..], b":\\RS2\\"].iter().map(|d| [&[drive], *d, base].concat()).find(|p| there(p))
}

/// The prompt of a CMD in a pseudo console: without $i, OS/2's line of
/// help over the top line of the screen, which there is the program's.
fn plain_prompt(env: &mut Vec<u8>) {
    let mut at = 0;
    while at < env.len() && env[at] != 0 {
        let end = at + env[at..].iter().position(|&c| c == 0).unwrap_or(env.len() - at);
        if env[at..end].len() > 7 && env[at..at + 7].eq_ignore_ascii_case(b"PROMPT=") {
            let mut v = Vec::new();
            let mut i = at + 7;
            while i < end {
                let n = if env[i] == b'$' && i + 1 < end { 2 } else { 1 };
                if n == 1 || !env[i + 1].eq_ignore_ascii_case(&b'i') {
                    v.extend_from_slice(&env[i..i + n]);
                }
                i += n;
            }
            env.splice(at + 7..end, v);
            return;
        }
        at = end + 1;
    }
}

/// A Windows system DLL asked for as a file of the system directory
/// (`C:\\WIN32\\System32\\kernel32.dll`), where there is none: the DLL of
/// rs2's that is it. (LoadLibrary goes by the name alone.)
pub(crate) fn system_dll(name: &[u8]) -> Option<Vec<u8>> {
    let base = name.rsplit(|&c| c == b'\\').next().unwrap_or(name);
    if base.len() < 5 || !base[base.len() - 4..].eq_ignore_ascii_case(b".DLL") || base.contains(&b'*') {
        return None;
    }
    let dir = name[..name.len() - base.len()].strip_suffix(b"\\")?;
    let sub = dir.rsplit(|&c| c == b'\\').next()?;
    if ![&b"SYSTEM32"[..], b"SYSTEM64", b"SYSWOW64"].iter().any(|s| sub.eq_ignore_ascii_case(s)) {
        return None;
    }
    let win = crate::misc::windows_dir();
    if !dir[..dir.len() - sub.len()].strip_suffix(b"\\")?.eq_ignore_ascii_case(&win) {
        return None;
    }
    // (One there are only stubs for is W32STUB. MAPI32 is a mail
    // client's.)
    if base.eq_ignore_ascii_case(b"MAPI32.DLL") {
        return None;
    }
    let m = win32_module(base).or_else(|| (stub_index(base) != 0).then_some(b"W32STUB"))?;
    let mut st = [0u8; 24];
    if unsafe { os2::DosQueryPathInfo(z(name).as_ptr(), 1, st.as_mut_ptr(), 24) } == 0 {
        return None;
    }
    let at: &[u8] = if cfg!(target_arch = "x86_64") { b":\\RS2\\DLL64\\" } else { b":\\OS2\\DLL\\" };
    Some([&[b'A' + crate::file::boot_drive() as u8 - 1], at, m, b".DLL"].concat())
}

/// Split a command line into its program and the rest.
fn split_cmdline(cl: &[u8]) -> (Vec<u8>, Vec<u8>) {
    let s = cl.iter().position(|&c| c != b' ' && c != b'\t').unwrap_or(cl.len());
    let cl = &cl[s..];
    if cl.starts_with(b"\"") {
        let end = cl[1..].iter().position(|&c| c == b'"').map_or(cl.len(), |i| i + 1);
        let prog = cl[1..end].to_vec();
        let rest = cl.get(end + 1..).unwrap_or(&[]).to_vec();
        (prog, rest)
    } else {
        let end = cl.iter().position(|&c| c == b' ' || c == b'\t').unwrap_or(cl.len());
        (cl[..end].to_vec(), cl[end..].to_vec())
    }
}

/// The program a command line names, as Windows finds it: the quoted
/// first word, or else the shortest run of words (a path with spaces left
/// unquoted, as Delphi starts "D:\Program Files\...\d7reg.exe") that is a
/// program. The program's file, the program as written and the rest.
fn program_of(cl: &[u8]) -> Option<(Vec<u8>, Vec<u8>, Vec<u8>)> {
    let (prog, rest) = split_cmdline(cl);
    if let Some(f) = find_program(&prog) {
        return Some((f, prog, rest));
    }
    let s = cl.iter().position(|&c| c != b' ' && c != b'\t').unwrap_or(cl.len());
    let cl = &cl[s..];
    if cl.starts_with(b"\"") {
        return None;
    }
    let spaces = cl.iter().enumerate().filter(|(_, c)| **c == b' ' || **c == b'\t').map(|(i, _)| i);
    for end in spaces.chain(core::iter::once(cl.len())).skip(1) {
        let p = &cl[..end];
        if let Some(f) = find_program(p) {
            return Some((f, p.to_vec(), cl[end..].to_vec()));
        }
    }
    None
}

/// STARTUPINFO: its size, and where dwFlags, wShowWindow and the three
/// standard handles are.
#[cfg(target_arch = "x86")]
mod si {
    pub const SIZE: usize = 68;
    pub const FLAGS: usize = 44;
    pub const SHOW: usize = 48;
    pub const STD: usize = 56;
    pub const RESERVED2: usize = 52;
}
#[cfg(target_arch = "x86_64")]
mod si {
    pub const SIZE: usize = 104;
    pub const FLAGS: usize = 60;
    pub const SHOW: usize = 64;
    pub const STD: usize = 80;
    pub const RESERVED2: usize = 72;
}

/// STARTUPINFO's dwFlags (0 without one).
unsafe fn si_flags(p: *const u32) -> u32 {
    if p.is_null() { 0 } else { unsafe { p.byte_add(si::FLAGS).read() } }
}

/// PROCESS_INFORMATION.
#[repr(C)]
pub struct ProcessInformation {
    pub process: usize,
    pub thread: usize,
    pub pid: u32,
    pub tid: u32,
}

/// WinExec(command line, nCmdShow): the program started as CreateProcess
/// starts it, shown as asked (STARTUPINFO's STARTF_USESHOWWINDOW); above
/// 31 if it started, else an error (ERROR_FILE_NOT_FOUND, ...).
/// (Windows' waits for the program's first GetMessage; rs2's returns at
/// once, as WaitForInputIdle does.)
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn WinExec(cmdline: *const u8, show: u32) -> u32 {
    if cmdline.is_null() {
        return 2;
    }
    let mut si = [0usize; si::SIZE / size_of::<usize>()];
    let info = si.as_mut_ptr() as *mut u32;
    unsafe {
        info.write(si::SIZE as u32);
        info.byte_add(si::FLAGS).write(1);
        info.byte_add(si::SHOW).write(show & 0xffff);
    }
    let mut pi = ProcessInformation { process: 0, thread: 0, pid: 0, tid: 0 };
    if unsafe { CreateProcessA(core::ptr::null(), cmdline, 0, 0, 0, 0, core::ptr::null(), core::ptr::null(), info, &mut pi) } == 0 {
        let e = crate::last_error();
        return if (1..32).contains(&e) { e } else { 2 };
    }
    crate::handles::CloseHandle(pi.process as u32);
    crate::handles::CloseHandle(pi.thread as u32);
    33
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CreateProcessA(app: *const u8, cmdline: *const u8, _psa: usize, _tsa: usize, inherit: i32, flags: u32, env: *const u8, cwd: *const u8, si: *const u32, pi: *mut ProcessInformation) -> i32 {
    let cl = unsafe { cstr(cmdline) }.to_vec();
    let (mut prog, rest) = split_cmdline(&cl);
    let (path, rest) = if !app.is_null() {
        let a = unsafe { cstr(app) }.to_vec();
        // With an application name, the whole command line is the
        // arguments after argv[0].
        (find_program(&a), if cmdline.is_null() { Vec::new() } else { rest })
    } else {
        program_of(&cl).map_or((None, rest), |(f, p, r)| {
            prog = p;
            (Some(f), r)
        })
    };
    let Some(mut path) = path else { return fail(err::FILE_NOT_FOUND, FALSE) };
    // A batch file is CMD's to run, as on Windows.
    let up = path.to_ascii_uppercase();
    let mut rest = rest;
    if up.ends_with(b".BAT") || up.ends_with(b".CMD") {
        let Some(cmd) = find_program(b"CMD.EXE") else { return fail(err::FILE_NOT_FOUND, FALSE) };
        rest = [b" /C \"\"", &path[..], b"\"", &rest[..], b"\""].concat();
        prog = b"cmd.exe".to_vec();
        path = cmd;
    }
    let is_cmd = path.to_ascii_uppercase().ends_with(b"\\CMD.EXE");
    // OS/2's arguments: the program as typed, NUL, the rest, NUL NUL.
    let shown = if app.is_null() || up.ends_with(b".BAT") || up.ends_with(b".CMD") { prog.clone() } else { unsafe { cstr(app) }.to_vec() };
    let mut args = quoted(&shown);
    args.push(0);
    args.extend_from_slice(&rest);
    args.push(0);
    args.push(0);
    let env_b = if env.is_null() {
        env_block(true)
    } else {
        // A Windows block is an OS/2 block.
        let mut n = 0;
        while unsafe { *env.add(n) } != 0 || unsafe { *env.add(n + 1) } != 0 {
            n += 1;
        }
        unsafe { core::slice::from_raw_parts(env, n + 2) }.to_vec()
    };
    // STARTF_USESHOWWINDOW: the child's show state (GetStartupInfoA).
    let mut env_b = env_b;
    // CMD.EXE takes Windows' command language from a Win32 program.
    if is_cmd {
        let at = if env_b.len() >= 2 && env_b[0] == 0 { 0 } else { env_b.len() - 1 };
        env_b.splice(at..at, *b"RS2_WINCMD=1\0");
    }
    let me = crate::sync::GetCurrentThreadId();
    let level = P.with(|x| x.next_integrity.take_if(|n| n.0 == me).map_or(x.integrity, |n| n.1));
    if level != HIGH_INTEGRITY {
        let at = if env_b.len() >= 2 && env_b[0] == 0 { 0 } else { env_b.len() - 1 };
        env_b.splice(at..at, [INTEGRITY_VAR, b"=", alloc::format!("{level}\0").as_bytes()].concat());
    }
    let extra = if si.is_null() { (0, 0) } else { unsafe { (si.byte_add(si::SHOW).cast::<u16>().add(1).read() as usize, si.byte_add(si::RESERVED2).cast::<usize>().read()) } };
    if extra.0 != 0 && extra.1 != 0 {
        let mut v = [RESERVED2_VAR, b"="].concat();
        for &b in unsafe { core::slice::from_raw_parts(extra.1 as *const u8, extra.0) } {
            v.extend([b >> 4, b & 15].map(|d| b"0123456789abcdef"[d as usize]));
        }
        v.push(0);
        let at = if env_b.len() >= 2 && env_b[0] == 0 { 0 } else { env_b.len() - 1 };
        env_b.splice(at..at, v);
    }
    if unsafe { si_flags(si) } & 1 != 0 {
        let mut v = SHOW_VAR.to_vec();
        v.push(b'=');
        v.extend_from_slice(alloc::format!("{}", unsafe { si.byte_add(si::SHOW).read() } & 0xffff).as_bytes());
        v.push(0);
        // Before the block's final NUL (an empty block is two NULs).
        let at = if env_b.len() >= 2 && env_b[0] == 0 { 0 } else { env_b.len() - 1 };
        env_b.splice(at..at, v);
    }
    // EXTENDED_STARTUPINFO_PRESENT with a pseudo console: the child's.
    let mut pty = None;
    if flags & 0x8_0000 != 0 && !si.is_null() {
        let list = unsafe { *(si.byte_add(si::SIZE) as *const *const u8) };
        if let Some(h) = unsafe { crate::vista::attribute(list, crate::vista::ATTRIBUTE_PSEUDOCONSOLE) } {
            pty = crate::pseudocon::session(h);
            if pty.is_none() {
                return fail(err::INVALID_HANDLE, FALSE);
            }
            if is_cmd {
                plain_prompt(&mut env_b);
            }
        }
    }
    let mut slots = Vec::new();
    if inherit != 0 {
        let (var, s) = handles::for_child();
        slots = s;
        if !var.is_empty() {
            let at = if env_b.len() >= 2 && env_b[0] == 0 { 0 } else { env_b.len() - 1 };
            env_b.splice(at..at, [handles::VAR, b"=", &var, b"\0"].concat());
        }
    }
    // STARTF_USESTDHANDLES: the child's standard handles, through the
    // parent's 0, 1 and 2 for the moment of the start.
    let mut saved: [Option<u32>; 3] = [None; 3];
    if unsafe { si_flags(si) } & 0x100 != 0 {
        for i in 0..3 {
            let h = unsafe { (si.byte_add(si::STD) as *const usize).add(i).read() as u32 };
            if let Some(hf) = handles::file(h) {
                if hf != i as u32 {
                    let mut keep = 0xffff_ffffu32;
                    unsafe { os2::DosDupHandle(i as u32, &mut keep) };
                    let mut target = i as u32;
                    unsafe { os2::DosDupHandle(hf, &mut target) };
                    saved[i] = Some(keep);
                }
            }
        }
    }
    // A child with a console of its own (or none: DETACHED_PROCESS,
    // CREATE_NEW_CONSOLE, CREATE_NO_WINDOW) does not get the parent's
    // standard handles. Where those are pipes, whoever reads them waits
    // for their end until the child is gone, which for MSPDBSRV.EXE
    // would be minutes after the compiler's: it gets NUL.
    let uses_std = unsafe { si_flags(si) } & 0x100 != 0;
    if flags & 0x0800_0018 != 0 && !uses_std && pty.is_none() {
        for (i, save) in saved.iter_mut().enumerate() {
            let (mut ty, mut attr) = (0, 0);
            if unsafe { os2::DosQueryHType(i as u32, &mut ty, &mut attr) } != 0 || ty & 0xff != 2 {
                continue;
            }
            let (mut nul, mut action, mut keep, mut target) = (0, 0, 0xffff_ffffu32, i as u32);
            unsafe {
                if os2::DosOpen(b"NUL\0".as_ptr(), &mut nul, &mut action, 0, 0, 1, 0xc2, core::ptr::null_mut()) != 0 {
                    continue;
                }
                os2::DosDupHandle(i as u32, &mut keep);
                os2::DosDupHandle(nul, &mut target);
                os2::DosClose(nul);
            }
            *save = Some(keep);
        }
    }
    // The child starts in the directory asked for (OS/2 children inherit
    // the parent's): the parent goes there for the moment.
    let old_dir = (!cwd.is_null()).then(|| crate::file::current_dir(crate::file::current_drive()));
    if !cwd.is_null() {
        unsafe { crate::file::SetCurrentDirectoryA(cwd) };
    }
    let p = z(&path);
    let mut fail_name = [0u8; 260];
    let mut res = os2::ResultCodes { code_terminate: 0, code_result: 0 };
    // DEBUG_PROCESS, DEBUG_ONLY_THIS_PROCESS: traced (EXEC_TRACE), for
    // DosDebug (debug.rs).
    let debug = flags & 3 != 0;
    // (0x100, rs2's: only handles 0 to 2 are inherited.)
    let mode = if debug { 3 } else { os2::EXEC_ASYNCRESULT } | if inherit == 0 { 0x100 } else { 0 };
    // (0x200, 0x400, rs2's too: in this session, with the standard handles
    // given or the session's console.)
    let mode = mode | pty.map_or(0, |sid| 0x200 | sid << 16 | if uses_std { 0x400 } else { 0 });
    let rc = unsafe { os2::DosExecPgm(fail_name.as_mut_ptr(), 260, mode, args.as_ptr(), env_b.as_ptr(), &mut res, p.as_ptr()) };
    if let Some(d) = old_dir {
        unsafe { crate::file::SetCurrentDirectoryA(z(&d).as_ptr()) };
    }
    for (i, s) in saved.iter().enumerate() {
        if let Some(keep) = *s {
            let mut target = i as u32;
            unsafe {
                os2::DosDupHandle(keep, &mut target);
                os2::DosClose(keep);
            }
        }
    }
    if rc != 0 {
        let why = &fail_name[..fail_name.iter().position(|&c| c == 0).unwrap_or(0)];
        let line = alloc::format!("w32: {} did not start: error {rc} {}\n\0", alloc::string::String::from_utf8_lossy(&path), alloc::string::String::from_utf8_lossy(why));
        unsafe { crate::misc::OutputDebugStringA(line.as_ptr()) };
        return fail(win_error(rc), FALSE);
    }
    let pid = res.code_terminate;
    for s in slots {
        crate::shared::hold(s, pid);
    }
    if debug && !crate::debug::supported(pid) {
        unsafe { Rs2W32KillProcess(pid, 1) };
        return fail(err::NOT_SUPPORTED, FALSE);
    }
    let obj = Waitable::new(Kind::Process { pid, done: false, code: STILL_ACTIVE });
    let thread = if debug { crate::debug::start(pid, obj.clone()) } else { 0 };
    if !pi.is_null() {
        unsafe {
            (*pi).process = crate::handle(handles::add(Obj::Wait(obj.clone())));
            (*pi).thread = crate::handle(if debug { thread } else { handles::add(Obj::Wait(obj)) });
            (*pi).pid = pid;
            (*pi).tid = 1;
        }
    }
    TRUE
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CreateProcessW(app: *const u16, cmdline: *const u16, psa: usize, tsa: usize, inherit: i32, flags: u32, env: *const u8, cwd: *const u16, si: *const u32, pi: *mut ProcessInformation) -> i32 {
    let a = (!app.is_null()).then(|| z(&from_wide(unsafe { wstr(app) })));
    let c = (!cmdline.is_null()).then(|| z(&from_wide(unsafe { wstr(cmdline) })));
    let d = (!cwd.is_null()).then(|| z(&from_wide(unsafe { wstr(cwd) })));
    // CREATE_UNICODE_ENVIRONMENT (0x400): convert the block.
    let e = (!env.is_null() && flags & 0x400 != 0).then(|| {
        let w = env as *const u16;
        let mut n = 0;
        while unsafe { *w.add(n) } != 0 || unsafe { *w.add(n + 1) } != 0 {
            n += 1;
        }
        from_wide(unsafe { core::slice::from_raw_parts(w, n + 2) })
    });
    let p = |o: &Option<Vec<u8>>| o.as_ref().map_or(core::ptr::null(), |v| v.as_ptr());
    let env_p = match &e {
        Some(v) => v.as_ptr(),
        None => env,
    };
    unsafe { CreateProcessA(p(&a), p(&c), psa, tsa, inherit, flags, env_p, p(&d), si, pi) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetExitCodeProcess(h: u32, code: *mut u32) -> i32 {
    if h == CURRENT_PROCESS {
        unsafe { *code = STILL_ACTIVE };
        return TRUE;
    }
    let Some(o) = handles::waitable(h) else { return fail(err::INVALID_HANDLE, FALSE) };
    let st = o.read(|k| match k {
        Kind::Process { pid, done, code } => Some((*pid, *done, *code)),
        _ => None,
    });
    let Some((pid, done, c)) = st else { return fail(err::INVALID_HANDLE, FALSE) };
    let c = if done {
        c
    } else if let Some(x) = child_ended(pid) {
        o.update(|k| {
            if let Kind::Process { done, code, .. } = k {
                *done = true;
                *code = x;
            }
        });
        x
    } else {
        STILL_ACTIVE
    };
    unsafe { *code = c };
    TRUE
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn ExitProcess(code: u32) -> ! {
    unsafe {
        crate::Rs2W32ProcessDetach();
        crate::file::delete_doomed();
        crate::mapping::write_all_back();
        os2::DosExit(1, code);
    }
    loop {}
}

unsafe extern "C" {
    #[link_name = "RS2API.445"]
    fn Rs2W32KillProcess(pid: u32, code: u32) -> u32;
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn TerminateProcess(h: u32, code: u32) -> i32 {
    if h == CURRENT_PROCESS {
        crate::file::delete_doomed();
        crate::mapping::write_all_back();
        unsafe { os2::DosExit(1, code) };
    }
    let Some(o) = handles::waitable(h) else { return fail(err::INVALID_HANDLE, FALSE) };
    let pid = o.read(|k| if let Kind::Process { pid, .. } = k { *pid } else { 0 });
    if pid == 0 {
        return fail(err::INVALID_HANDLE, FALSE);
    }
    // A debuggee ends through DosDebug.
    if crate::debug::terminate(pid, code) {
        return TRUE;
    }
    let mut rc = unsafe { Rs2W32KillProcess(pid, code) };
    if rc == 303 || rc != 0 && unsafe { os2::DosKillProcess(1, pid) } == 0 {
        // Already ended, or an OS/2 program's child.
        rc = 0;
    }
    if rc != 0 { fail(win_error(rc), FALSE) } else { TRUE }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn OpenProcess(_access: u32, inherit: i32, pid: u32) -> usize {
    // The idle process is not to be opened (Chromium takes the failure for
    // "this process").
    if pid == 0 {
        return fail(err::INVALID_PARAMETER, 0);
    }
    let h = open(pid);
    if inherit != 0 {
        handles::set_inherit(h as u32, true);
    }
    h
}

fn open(pid: u32) -> usize {
    if pid == GetCurrentProcessId() {
        return crate::handle(handles::add(Obj::Wait(current_process_object())));
    }
    crate::handle(handles::add(Obj::Wait(Waitable::new(Kind::Process { pid, done: false, code: STILL_ACTIVE }))))
}

/// STARTUPINFOA: the standard handles, and the show state the starter
/// asked for (STARTF_USESHOWWINDOW).
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetStartupInfoA(si: *mut u32) {
    unsafe {
        core::ptr::write_bytes(si as *mut u8, 0, si::SIZE);
        *si = si::SIZE as u32;
        let (show, extra) = P.with(|x| (x.show, (x.reserved2.len(), x.reserved2.as_ptr() as usize)));
        if extra.0 != 0 {
            si.byte_add(si::SHOW).cast::<u16>().add(1).write(extra.0 as u16);
            si.byte_add(si::RESERVED2).cast::<usize>().write(extra.1);
        }
        if show != 0 {
            si.byte_add(si::FLAGS).write(1);
            si.byte_add(si::SHOW).cast::<u16>().write(show as u16);
        }
        let std = si.byte_add(si::STD) as *mut usize;
        *std = handles::GetStdHandle(handles::STD_INPUT_HANDLE);
        *std.add(1) = handles::GetStdHandle(handles::STD_OUTPUT_HANDLE);
        *std.add(2) = handles::GetStdHandle(handles::STD_ERROR_HANDLE);
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetStartupInfoW(si: *mut u32) {
    unsafe { GetStartupInfoA(si) };
}

// ---- Modules ----

/// The image base of the program.
pub fn exe_base() -> u32 {
    let peb = crate::teb_ptr(crate::TEB_PEB);
    unsafe { *((peb + 2 * size_of::<usize>()) as *const usize) as u32 }
}

/// The OS/2 name ("X:\DIR\FILE.DLL") of a module handle.
fn module_path(hmte: u32) -> Option<Vec<u8>> {
    let mut b = [0u8; 260];
    (unsafe { os2::DosQueryModuleName(hmte, 260, b.as_mut_ptr()) } == 0).then(|| unsafe { cstr(b.as_ptr()) }.to_vec())
}

/// "FOO" of "C:\X\FOO.DLL" or "foo.dll", upper case.
pub(crate) fn base_name(p: &[u8]) -> Vec<u8> {
    let b = p.rsplit(|&c| c == b'\\' || c == b'/' || c == b':').next().unwrap_or(p);
    let b = b.split(|&c| c == b'.').next().unwrap_or(b).to_ascii_uppercase();
    // API sets that stand for one DLL (the kernel's loader: api_set_host).
    for (set, dll) in [(&b"API-MS-WIN-POWER-"[..], &b"POWRPROF"[..]), (b"API-MS-WIN-SHCORE-", b"SHCORE"), (b"API-MS-WIN-DOWNLEVEL-SHELL32-", b"SHELL32"), (b"API-MS-WIN-DOWNLEVEL-SHLWAPI-", b"SHLWAPI"), (b"API-MS-WIN-DOWNLEVEL-ADVAPI32-", b"ADVAPI32"), (b"API-MS-WIN-DOWNLEVEL-OLE32-", b"OLE32"), (b"API-MS-WIN-CORE-WINRT-", b"COMBASE"), (b"API-MS-WIN-CORE-COM-", b"COMBASE")] {
        if b.starts_with(set) {
            return dll.to_vec();
        }
    }
    b
}

/// The rs2 DLL a Windows system DLL is (as the kernel's PE loader maps
/// imports: keep this in step with kernel/src/loader WIN32_MODULES).
pub(crate) fn win32_module(name: &[u8]) -> Option<&'static [u8]> {
    let b = base_name(name);
    if b.starts_with(b"API-MS-WIN-CRT-") {
        return Some(b"W32CRT");
    }
    if b.starts_with(b"API-MS-WIN-CORE-") {
        return Some(b"W32KERN");
    }
    match &b[..] {
        b"KERNEL32" | b"KERNELBASE" | b"VERSION" | b"PSAPI" | b"LZ32" => Some(b"W32KERN"),
        b"WINMM" | b"MMDEVAPI" => Some(b"W32MM"),
        b"ADVAPI32" | b"CRYPT32" | b"WINTRUST" | b"BCRYPT" | b"BCRYPTPRIMITIVES" | b"SECUR32" | b"SSPICLI" | b"AUTHZ" => Some(b"W32ADV"),
        // 32AUTOLE: the copy of Microsoft's OLEAUT32 that ACME setups
        // (Office 95/97) carry and load by that name to register type
        // libraries; rs2's own does that (Microsoft's refuses its own
        // IDispatch while converting an SLTG library here).
        b"OLE32" | b"COMBASE" | b"OLEAUT32" | b"OLEPRO32" | b"32AUTOLE" | b"URLMON" | b"RPCRT4" => Some(b"W32OLE"),
        b"COMCTL32" => Some(b"W32CCTL"),
        b"WSOCK32" | b"WS2_32" | b"MSWSOCK" | b"IPHLPAPI" => Some(b"W32SOCK"),
        b"SHLWAPI" => Some(b"W32SHLW"),
        b"HLINK" => Some(b"W32HLINK"),
        b"GDIPLUS" => Some(b"W32GDIP"),
        b"WINDOWSCODECS" | b"WINDOWSCODECSEXT" => Some(b"W32WIC"),
        b"DWRITE" => Some(b"W32DWRT"),
        b"ODBC32" => Some(b"W32ODBC"),
        b"ODBCCP32" => Some(b"W32ODBCP"),
        b"MSI" => Some(b"W32MSI"),
        b"CABINET" | b"SETUPAPI" => Some(b"W32CAB"),
        b"SHELL32" | b"SHFOLDER" | b"USERENV" => Some(b"W32SHELL"),
        b"RICHED32" | b"RICHED20" | b"MSFTEDIT" => Some(b"W32RICH"),
        b"MSXML" | b"MSXML2" | b"MSXML3" | b"MSXML6" => Some(b"W32XML"),
        b"SHDOCVW" | b"IEFRAME" => Some(b"W32IE"),
        b"AVICAP32" | b"QUARTZ" | b"DEVENUM" | b"QCAP" | b"QEDIT" => Some(b"W32CAP"),
        b"OPENGL32" | b"GLU32" => Some(b"W32GL"),
        b"NTDLL" => Some(b"W32NTDLL"),
        b"USER32" | b"GDI32" | b"MSIMG32" | b"COMDLG32" | b"WINSPOOL" | b"CTL3D32" | b"HHCTRL" | b"USP10" | b"SHCORE" | b"MSCTF" | b"DWMAPI" => Some(b"W32USER"),
        b"MSVCRT" | b"MSVCP60" | b"MSVCR70" | b"MSVCR71" | b"MSVCR80" | b"MSVCR90" | b"MSVCR110" | b"MSVCR120" | b"UCRTBASE" | b"VCRUNTIME140" | b"VCRUNTIME140_1" => Some(b"W32CRT"),
        // Visual C++ 2010's own when a program has it (the loader's
        // prefer_installed).
        b"MSVCR100" if !has_msvcr100() => Some(b"W32CRT"),
        _ => None,
    }
}

/// Whether the process uses a real MSVCR100.DLL, or would find one.
fn has_msvcr100() -> bool {
    pe_modules().into_iter().any(|(b, h)| pe_base_name(b, h).is_some_and(|n| n == b"MSVCR100"))
        || search_dirs().into_iter().any(|mut d| {
            if !d.ends_with(b"\\") {
                d.push(b'\\');
            }
            d.extend_from_slice(b"MSVCR100.DLL");
            exists(&d)
        })
}

// ---- System DLLs rs2 has only W32STUB's stubs for ----
//
// A program that imports COMCTL32 finds it loaded on Windows, and
// GetModuleHandle and GetProcAddress of its functions work: here such a
// DLL gets a handle of its own (facade.rs) whose GetProcAddress gives the stub ("COMCTL32.Function"). The
// DLLs rs2 implements keep NULL for a function they lack, as programs
// probe for optional calls that way.

/// W32STUB's module handle (loaded on first use).
fn w32stub() -> u32 {
    static H: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);
    let h = H.load(core::sync::atomic::Ordering::Relaxed);
    if h != 0 {
        return h;
    }
    let mut h = 0;
    let mut f = [0u8; 64];
    if unsafe { os2::DosLoadModule(f.as_mut_ptr(), 64, b"W32STUB\0".as_ptr(), &mut h) } != 0 {
        return 0;
    }
    H.store(h, core::sync::atomic::Ordering::Relaxed);
    h
}

/// The pseudo handle of a system DLL rs2 has only stubs for.
pub(crate) fn stub_dll(name: &[u8]) -> Option<u32> {
    match stub_index(name) {
        0 => None,
        i => Some(crate::facade::handle(w32stub(), i, &base_name(name))),
    }
}

/// The number W32STUB knows a system DLL by; 0: no such DLL.
fn stub_index(name: &[u8]) -> u32 {
    let hm = w32stub();
    let mut pfn = 0usize;
    if hm == 0 || unsafe { os2::DosQueryProcAddr(hm, 0, b"Rs2W32StubDll\0".as_ptr(), &mut pfn) } != 0 {
        return 0;
    }
    let f: unsafe extern "C" fn(*const u8) -> u32 = unsafe { core::mem::transmute(pfn) };
    unsafe { f(z(&base_name(name)).as_ptr()) }
}

/// The stub of function `name` of the DLL of a pseudo handle.
fn stub_proc(h: u32, name: *const u8) -> u32 {
    match stub_dll_name(crate::facade::find(h).map_or(0, |x| x.stub)) {
        Some(dll) if name as usize >= 0x10000 => stub_named(dll, name),
        _ => fail(err::PROC_NOT_FOUND, 0),
    }
}

/// The name of the system DLL W32STUB knows by number `i` (from 1).
fn stub_dll_name(i: u32) -> Option<&'static [u8]> {
    let hm = w32stub();
    let mut pfn = 0usize;
    if hm == 0 || unsafe { os2::DosQueryProcAddr(hm, 0, b"Rs2W32StubDllName\0".as_ptr(), &mut pfn) } != 0 {
        return None;
    }
    let f: unsafe extern "C" fn(u32) -> *const u8 = unsafe { core::mem::transmute(pfn) };
    let dll = unsafe { f(i) };
    (!dll.is_null()).then(|| unsafe { cstr(dll) })
}

/// W32STUB's stub "DLL.name", or 0 (PROC_NOT_FOUND).
fn stub_named(dll: &[u8], name: *const u8) -> u32 {
    let hm = w32stub();
    if hm == 0 || (name as usize) < 0x10000 {
        return fail(err::PROC_NOT_FOUND, 0);
    }
    let mut full = dll.to_vec();
    full.push(b'.');
    full.extend_from_slice(unsafe { cstr(name) });
    full.push(0);
    let mut p = 0usize;
    if unsafe { os2::DosQueryProcAddr(hm, 0, full.as_ptr(), &mut p) } != 0 {
        return fail(err::PROC_NOT_FOUND, 0);
    }
    p as u32
}

/// A name that is in an image's table of delay-loaded functions: the
/// program calls the function as it would one it imports (Visual C++'s
/// __delayLoadHelper2 raises an exception without it), so it gets what
/// the kernel's loader binds a missing import to, the stub.
fn delayed_stub(name: *const u8) -> u32 {
    let at = name as usize as u32;
    if at < 0x10000 {
        return 0;
    }
    let rd = |a: u32| unsafe { (a as *const u32).read_unaligned() };
    for (base, _) in pe_modules() {
        let pe = base + rd(base + 0x3c);
        if at < base || at - base >= rd(pe + 0x50) {
            continue;
        }
        let long = rd(pe + 24) & 0xffff == 0x20b;
        // The delay import directory: attributes (1: by RVA), the DLL's
        // name, its handle, the IAT, the names.
        let dir = rd(pe + 24 + if long { 112 } else { 96 } + 13 * 8);
        if dir == 0 {
            return 0;
        }
        for d in (base + dir..).step_by(32) {
            if rd(d + 4) == 0 {
                return 0;
            }
            if rd(d) & 1 == 0 {
                continue;
            }
            let step = if long { 8 } else { 4 };
            let mut t = base + rd(d + 16);
            while rd(t) != 0 {
                if rd(t) == at - base - 2 && (!long || rd(t + 4) == 0) {
                    let dll = unsafe { cstr((base + rd(d + 4)) as *const u8) }.to_ascii_uppercase();
                    let dll = &base_name(&dll)[..];
                    let dll: &[u8] = if dll.starts_with(b"API-MS-WIN-CORE-") { b"KERNEL32" } else { dll };
                    return stub_named(dll, name);
                }
                t += step;
            }
        }
        return 0;
    }
    0
}

/// Whether `hmte` is the named module of rs2's.
fn is_module(hmte: u32, name: &[u8]) -> bool {
    let mut h = 0;
    (unsafe { os2::DosQueryModuleHandle(name.as_ptr(), &mut h) }) == 0 && h == hmte
}

fn is_stub_handle(h: u32) -> bool {
    crate::facade::find(h).is_some_and(|x| x.stub != 0)
}

/// The PE modules of the process: (image base, OS/2 module handle).
pub fn pe_modules() -> Vec<(u32, u32)> {
    // The Delphi IDE has well over a hundred: ask again when they do not fit.
    let mut max = 256usize;
    loop {
        let mut buf = alloc::vec![0u32; max * 2];
        let n = unsafe { crate::Rs2W32Modules(buf.as_mut_ptr(), max as u32) } as usize;
        if n <= max {
            return buf[..n * 2].chunks(2).map(|c| (c[0], c[1])).collect();
        }
        max = n + 16;
    }
}

/// Base names of PE modules by (image base, handle), so GetModuleHandle
/// asks the kernel for each module's name once: Delphi calls it thousands
/// of times while loading its packages. A module unloaded and another
/// loaded at the same base gets the same handle only by chance; both
/// must match.
static BASE_NAMES: Global<alloc::collections::BTreeMap<(u32, u32), Vec<u8>>> = Global::new(alloc::collections::BTreeMap::new());

fn pe_base_name(base: u32, hmte: u32) -> Option<Vec<u8>> {
    if let Some(n) = BASE_NAMES.with(|m| m.get(&(base, hmte)).cloned()) {
        return Some(n);
    }
    let n = base_name(&module_path(hmte)?);
    BASE_NAMES.with(|m| m.insert((base, hmte), n.clone()));
    Some(n)
}

fn hmte_of(h: u32) -> u32 {
    if h == 0 {
        unsafe { crate::Rs2W32HmteOfBase(exe_base()) }
    } else if h < 0x10000 {
        h
    } else if let Some(f) = crate::facade::find(h) {
        f.hmte
    } else {
        unsafe { crate::Rs2W32HmteOfBase(h) }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetModuleHandleA(name: *const u8) -> usize {
    if name.is_null() {
        return exe_base() as usize;
    }
    let n = unsafe { cstr(name) };
    if let Some(m) = win32_module(n) {
        let mut h = 0;
        let mz = z(m);
        if unsafe { os2::DosQueryModuleHandle(mz.as_ptr(), &mut h) } == 0 {
            return (crate::facade::handle(h, 0, &base_name(n))) as usize;
        }
        return fail(err::MOD_NOT_FOUND, 0);
    }
    if let Some(h) = stub_dll(n) {
        return h as usize;
    }
    let want = base_name(n);
    // With an extension the whole name counts: COLOADER80.TLB is not the
    // COLOADER80.DLL beside it, nor A.B.DLL a loaded A.C.DLL.
    let (file, full) = (file_name(n), extension(n).is_some());
    let mut other = false;
    for (base, hmte) in pe_modules() {
        if pe_base_name(base, hmte).is_some_and(|b| b == want) {
            if !full || module_path(hmte).is_none_or(|p| file_name(&p).eq_ignore_ascii_case(file)) {
                return base as usize;
            }
            other = true;
        }
    }
    if other {
        return fail(err::MOD_NOT_FOUND, 0);
    }
    // An OS/2 DLL this process uses, by its name. Not DosQueryModuleHandle:
    // it finds a module any process loaded and loads it here, and a PE
    // DLL loaded so runs no DllMain (the BDE's IDAPI32 asked for IDSQL32,
    // which an earlier BDE program had used, and called into it
    // uninitialised).
    let h = unsafe { crate::Rs2Win16Selector(11, 0, z(&want).as_ptr() as u32) };
    if h != 0 {
        return h as usize;
    }
    fail(err::MOD_NOT_FOUND, 0)
}

/// A path's last part.
fn file_name(path: &[u8]) -> &[u8] {
    path.rsplit(|&c| c == b'\\' || c == b'/' || c == b':').next().unwrap_or(path)
}

/// A file name's extension, without the dot (None: no dot, or an empty
/// one, which says that there is none).
fn extension(path: &[u8]) -> Option<&[u8]> {
    let file = file_name(path);
    let dot = file.iter().rposition(|&c| c == b'.')?;
    Some(&file[dot + 1..]).filter(|e| !e.is_empty())
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetModuleHandleW(name: *const u16) -> usize {
    if name.is_null() {
        return exe_base() as usize;
    }
    let n = z(&from_wide(unsafe { wstr(name) }));
    unsafe { GetModuleHandleA(n.as_ptr()) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetModuleFileNameA(h: usize, buf: *mut u8, size: u32) -> u32 {
    let Some(p) = module_path(hmte_of(h as u32)) else { return fail(err::MOD_NOT_FOUND, 0) };
    if size == 0 || buf.is_null() {
        return fail(err::INSUFFICIENT_BUFFER, 0);
    }
    // Truncated to fit, as Windows does.
    let n = p.len().min(size as usize - 1);
    unsafe {
        core::ptr::copy_nonoverlapping(p.as_ptr(), buf, n);
        *buf.add(n) = 0;
    }
    if n < p.len() {
        set_error(err::INSUFFICIENT_BUFFER);
    }
    n as u32
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetModuleFileNameW(h: usize, buf: *mut u16, size: u32) -> u32 {
    let Some(p) = module_path(hmte_of(h as u32)) else { return fail(err::MOD_NOT_FOUND, 0) };
    if size == 0 || buf.is_null() {
        return fail(err::INSUFFICIENT_BUFFER, 0);
    }
    let w = to_wide(&p);
    let n = w.len().min(size as usize - 1);
    unsafe {
        core::ptr::copy_nonoverlapping(w.as_ptr(), buf, n);
        *buf.add(n) = 0;
    }
    n as u32
}

/// Load a DLL: an rs2 DLL for the system DLLs, else the file found in
/// the search directories (with ".DLL" if the name has no extension).
pub fn load_library(name: &[u8]) -> u32 {
    if let Some(m) = win32_module(name) {
        // One there is no 64-bit build of: not the 32-bit one.
        #[cfg(target_arch = "x86_64")]
        if !exists(&[&[b'A' + crate::file::boot_drive() as u8 - 1], &b":\\RS2\\DLL64\\"[..], m, b".DLL"].concat()) {
            return fail(err::MOD_NOT_FOUND, 0);
        }
        let mut h = 0;
        let mz = z(m);
        let mut f = [0u8; 64];
        if unsafe { os2::DosLoadModule(f.as_mut_ptr(), 64, mz.as_ptr(), &mut h) } != 0 {
            return fail(err::MOD_NOT_FOUND, 0);
        }
        // The 64-bit ones are PE DLLs, whose DllMain W32NTDLL calls (it
        // registers the rich edit's classes, for one).
        #[cfg(target_arch = "x86_64")]
        if unsafe { crate::Rs2W32InitModules() } != 0 {
            return fail(1114, 0);
        }
        return crate::facade::handle(h, 0, &base_name(name));
    }
    // MAPI32 is the mail client's when one is installed (Office's).
    let installed = base_name(name).eq_ignore_ascii_case(b"MAPI32");
    if let Some(h) = stub_dll(name).filter(|_| !installed) {
        return h;
    }
    let base = name.rsplit(|&c| c == b'\\' || c == b'/').next().unwrap_or(name);
    let mut file = name.to_vec();
    if !base.contains(&b'.') {
        file.extend_from_slice(b".DLL");
    }
    // A trailing '.' means "no extension".
    if file.ends_with(b".") {
        file.pop();
    }
    let found = if file.contains(&b'\\') || file.contains(&b'/') || file.contains(&b':') {
        exists(&file).then(|| crate::file::full_path(&file))
    } else {
        search_dirs().into_iter().find_map(|d| {
            let mut p = d;
            if !p.ends_with(b"\\") {
                p.push(b'\\');
            }
            p.extend_from_slice(&file);
            exists(&p).then(|| crate::file::full_path(&p))
        })
    };
    if installed && found.is_none() {
        if let Some(h) = stub_dll(name) {
            return h;
        }
    }
    // Not found as a file: an OS/2 DLL along the LIBPATH by its name.
    let what = found.unwrap_or_else(|| base_name(&file));
    // A DLL for 32-bit programs: ERROR_BAD_EXE_FORMAT.
    #[cfg(target_arch = "x86_64")]
    if crate::file::binary_type(&what) == Ok(0) {
        return fail(193, 0);
    }
    let mut h = 0;
    let wz = z(&what);
    let mut f = [0u8; 260];
    let rc = unsafe { os2::DosLoadModule(f.as_mut_ptr(), 260, wz.as_ptr(), &mut h) };
    if rc != 0 {
        return fail(if rc == 2 || rc == 3 || rc == 126 { err::MOD_NOT_FOUND } else { win_error(rc) }, 0);
    }
    let pe = unsafe { crate::Rs2W32BaseOfHmte(h) };
    if pe == 0 {
        return h;
    }
    if unsafe { crate::Rs2W32InitModules() } != 0 {
        // A DllMain refused: ERROR_DLL_INIT_FAILED.
        return fail(1114, 0);
    }
    pe
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn LoadLibraryA(name: *const u8) -> usize {
    (load_library(unsafe { cstr(name) })) as usize
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn LoadLibraryW(name: *const u16) -> usize {
    (load_library(&from_wide(unsafe { wstr(name) }))) as usize
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn LoadLibraryExA(name: *const u8, _file: u32, flags: u32) -> usize {
    (load_library_ex(unsafe { cstr(name) }, flags)) as usize
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn LoadLibraryExW(name: *const u16, _file: u32, flags: u32) -> usize {
    (load_library_ex(&from_wide(unsafe { wstr(name) }), flags)) as usize
}

/// Modules loaded as data files: (image base, size).
static DATAFILES: Global<Vec<(u32, u32)>> = Global::new(Vec::new());

/// LOAD_LIBRARY_AS_DATAFILE (and _EXCLUSIVE, AS_IMAGE_RESOURCE), or
/// DONT_RESOLVE_DLL_REFERENCES for a program: the file laid out as its
/// image (headers and sections where they go), nothing run, its
/// resources there to find. A module loaded already is that module.
fn load_library_ex(name: &[u8], flags: u32) -> u32 {
    if flags & 0x63 == 0 {
        return load_library(name);
    }
    let loaded = unsafe { GetModuleHandleA(z(name).as_ptr()) };
    if loaded != 0 {
        return loaded as u32;
    }
    let path = if name.iter().any(|&c| c == b'\\' || c == b'/' || c == b':') {
        Some(name.to_vec())
    } else {
        find_program(name)
    };
    let Some(path) = path else { return fail(err::MOD_NOT_FOUND, 0) };
    let p = z(&path);
    // GENERIC_READ, share read and write, OPEN_EXISTING.
    let h = unsafe { crate::file::CreateFileA(p.as_ptr(), 0x8000_0000, 3, core::ptr::null(), 3, 0, 0) };
    if h as u32 == handles::INVALID_HANDLE_VALUE {
        return fail(err::MOD_NOT_FOUND, 0);
    }
    let image = handles::file(h as u32).map_or(Err(err::INVALID_HANDLE), |hf| lay_out(hf, |dll| flags & 0x62 == 0 && dll));
    crate::handles::CloseHandle(h as u32);
    let (base, image) = match image {
        Ok(Some(x)) => x,
        // DONT_RESOLVE_DLL_REFERENCES for a DLL: loaded as usual.
        Ok(None) => return load_library(name),
        Err(e) => return fail(e, 0),
    };
    DATAFILES.with(|d| d.push((base, image)));
    if crate::file::file_trace() {
        crate::trace(alloc::format!("w32: data file {} at {base:#x} + {image:#x}", alloc::string::String::from_utf8_lossy(&path)).as_bytes());
    }
    base
}

/// The PE file open as `hf` laid out as its image, its headers and
/// sections where they go, nothing else done: (base, size). None when
/// `skip` says so (told whether it is a DLL).
pub fn lay_out(hf: u32, skip: impl FnOnce(bool) -> bool) -> Result<Option<(u32, u32)>, u32> {
    const BAD_EXE_FORMAT: u32 = 193;
    let read = |at: u32, p: *mut u8, n: u32| {
        let (mut x, mut got) = (0u32, 0u32);
        unsafe {
            os2::DosSetFilePtr(hf, at as i32, 0, &mut x);
            os2::DosRead(hf, p, n, &mut got);
        }
        got
    };
    let mut head = alloc::vec![0u8; 0x1000];
    let got = read(0, head.as_mut_ptr(), 0x1000);
    head.truncate(got as usize);
    let rd16 = |o: usize| head.get(o..o + 2).map_or(0, |b| u16::from_le_bytes([b[0], b[1]]) as u32);
    let rd32 = |o: usize| head.get(o..o + 4).map_or(0, |b| u32::from_le_bytes(b.try_into().unwrap()));
    let pe = rd32(0x3c) as usize;
    if rd16(0) != 0x5a4d || rd32(pe) != 0x4550 {
        return Err(BAD_EXE_FORMAT);
    }
    if skip(rd16(pe + 22) & 0x2000 != 0) {
        return Ok(None);
    }
    let opt = pe + 24;
    let (image, headers) = (rd32(opt + 56), rd32(opt + 60));
    let mut base: *mut u8 = core::ptr::null_mut();
    if image == 0 || unsafe { os2::DosAllocMem(&mut base, image, os2::PAG_READ | os2::PAG_WRITE | os2::PAG_EXECUTE | os2::PAG_COMMIT) } != 0 {
        return Err(err::NOT_ENOUGH_MEMORY);
    }
    read(0, base, headers.min(image));
    let sections = opt + rd16(pe + 20) as usize;
    for i in 0..rd16(pe + 6) as usize {
        let s = sections + i * 40;
        let (vsize, va, raw, at) = (rd32(s + 8), rd32(s + 12), rd32(s + 16), rd32(s + 20));
        let n = raw.min(if vsize != 0 { vsize.next_multiple_of(0x1000) } else { raw }).min(image.saturating_sub(va));
        if n > 0 {
            read(at, unsafe { base.add(va as usize) }, n);
        }
    }
    Ok(Some((base as u32, image)))
}

/// FreeLibrary: modules stay loaded (their DLL_PROCESS_DETACH comes at
/// the process's end).
#[unsafe(no_mangle)]
pub extern "stdcall" fn FreeLibrary(h: usize) -> i32 {
    if is_stub_handle(h as u32) {
        return TRUE;
    }
    if DATAFILES.with(|d| d.iter().position(|x| x.0 == h as u32).map(|i| d.remove(i))).is_some() {
        if crate::file::file_trace() {
            crate::trace(alloc::format!("w32: data file {h:#x} freed").as_bytes());
        }
        unsafe { os2::DosFreeMem(h as *mut u8) };
        return TRUE;
    }
    if hmte_of(h as u32) == 0 {
        return fail(err::INVALID_HANDLE, FALSE);
    }
    TRUE
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn FreeLibraryAndExitThread(_h: usize, code: u32) -> ! {
    crate::sync::ExitThread(code)
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetProcAddress(h: usize, name: *const u8) -> usize {
    if is_stub_handle(h as u32) {
        return stub_proc(h as u32, name) as usize;
    }
    let hmte = hmte_of(h as u32);
    if hmte == 0 {
        return fail(err::INVALID_HANDLE, 0);
    }
    let mut pfn = 0usize;
    let rc = if (name as usize) < 0x10000 {
        unsafe { os2::DosQueryProcAddr(hmte, name as u32, core::ptr::null(), &mut pfn) }
    } else {
        unsafe { os2::DosQueryProcAddr(hmte, 0, name, &mut pfn) }
    };
    if rc != 0 || pfn == 0 {
        let p = delayed_stub(name);
        if p != 0 {
            return p as usize;
        }
        // W32CCTL (COMCTL32) and W32SOCK (WSOCK32, WS2_32) give their
        // missing functions' stubs, as the loader binds their imports to
        // them: Delphi's CommCtrl calls FlatSB_* found so without a check,
        // and Indy loads all of Winsock's functions it knows of.
        if is_module(hmte, b"W32CCTL\0") {
            return stub_named(b"COMCTL32", name) as usize;
        }
        if is_module(hmte, b"W32SHELL\0") {
            return stub_named(b"SHELL32", name) as usize;
        }
        // PSAPI is W32KERN too: its functions not there are stubs.
        if is_module(hmte, b"W32KERN\0") {
            return stub_named(b"PSAPI", name) as usize;
        }
        if is_module(hmte, b"W32MM\0") {
            return stub_named(b"WINMM", name) as usize;
        }
        if is_module(hmte, b"W32SOCK\0") {
            let p = stub_named(b"WS2_32", name);
            let p = if p != 0 { p } else { stub_named(b"WSOCK32", name) };
            return if p != 0 { p as usize } else { stub_named(b"IPHLPAPI", name) as usize };
        }
        // W32STUB by its own path (what Java makes of
        // <system>\winhttp.dll): the function of whichever DLL has it.
        if is_module(hmte, b"W32STUB\0") {
            return (1..).map_while(stub_dll_name).map(|d| stub_named(d, name) as usize).find(|&p| p != 0).unwrap_or(0);
        }
        return fail(err::PROC_NOT_FOUND, 0);
    }
    (pfn as u32) as usize
}

/// Rs2W32Stacks(pid), rs2's own: where a process's threads are, on the
/// serial log (RS2API.446; for debugging a program that stands still).
#[unsafe(no_mangle)]
pub extern "stdcall" fn Rs2W32Stacks(pid: u32) -> u32 {
    unsafe extern "C" {
        #[link_name = "RS2API.446"]
        fn Rs2Stacks(pid: u32) -> u32;
    }
    unsafe { Rs2Stacks(pid) }
}
