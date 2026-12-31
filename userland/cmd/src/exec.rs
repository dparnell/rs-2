//! Running commands: redirection, pipes, internal commands and programs.

use alloc::string::{String, ToString};
use alloc::vec::Vec;

use os2::path::cstr;
use os2::*;

use crate::parse::{Pipeline, Redir, Simple, Target};
use crate::shell::Shell;
use crate::util::*;

/// Saved standard handles while a command runs with redirection.
struct Saved(Vec<(u32, u32)>);

impl Saved {
    fn restore(self) {
        for (h, copy) in self.0.into_iter().rev() {
            let mut target = h;
            unsafe {
                DosDupHandle(copy, &mut target);
                DosClose(copy);
            }
        }
    }
}

/// Point `h` at `new` (a handle), remembering the old one.
fn redirect_handle(saved: &mut Saved, h: u32, new: u32) {
    let mut copy = 0xffff_ffff;
    unsafe {
        DosDupHandle(h, &mut copy);
        DosSetFHState(copy, OPEN_FLAGS_NOINHERIT);
    }
    saved.0.push((h, copy));
    let mut target = h;
    unsafe { DosDupHandle(new, &mut target) };
}

fn apply(redirs: &[Redir]) -> Result<Saved, u32> {
    let mut saved = Saved(Vec::new());
    for r in redirs {
        match &r.target {
            Target::Handle(src) => redirect_handle(&mut saved, r.handle, *src),
            Target::File { path, append } => {
                let mut hf = 0;
                let mut act = 0;
                let c = cstr(path);
                let rc = if r.handle == 0 {
                    unsafe {
                        DosOpen(c.as_ptr(), &mut hf, &mut act, 0, 0, OPEN_ACTION_OPEN_IF_EXISTS, OPEN_ACCESS_READONLY | OPEN_SHARE_DENYNONE, core::ptr::null_mut())
                    }
                } else {
                    let flags = if *append {
                        OPEN_ACTION_OPEN_IF_EXISTS | OPEN_ACTION_CREATE_IF_NEW
                    } else {
                        OPEN_ACTION_REPLACE_IF_EXISTS | OPEN_ACTION_CREATE_IF_NEW
                    };
                    unsafe {
                        DosOpen(c.as_ptr(), &mut hf, &mut act, 0, 0, flags, OPEN_ACCESS_WRITEONLY | OPEN_SHARE_DENYWRITE, core::ptr::null_mut())
                    }
                };
                if rc != 0 {
                    saved.restore();
                    return Err(rc);
                }
                if *append {
                    let mut pos = 0;
                    unsafe { DosSetFilePtr(hf, 0, FILE_END, &mut pos) };
                }
                redirect_handle(&mut saved, r.handle, hf);
                unsafe { DosClose(hf) };
                let _ = OPEN_FLAGS_NOINHERIT;
            }
        }
    }
    Ok(saved)
}

/// Run `f` with the standard handles redirected (a block's).
pub fn redirected(sh: &mut Shell, redirs: &[Redir], f: impl FnOnce(&mut Shell)) {
    match apply(redirs) {
        Ok(saved) => {
            f(sh);
            saved.restore();
        }
        Err(rc) => {
            sys_error(rc);
            // (OS/2's CMD leaves ERRORLEVEL as it was)
            if sh.win {
                sh.rc = 1;
            }
        }
    }
}

/// Run a command of the Windows mode.
pub fn run_pipeline(sh: &mut Shell, p: &Pipeline) {
    if p.stages.len() == 1 {
        run_simple(sh, &p.stages[0], false);
        return;
    }
    // Connect the stages with pipes; programs run concurrently, internal
    // commands run in order after all programs started.
    let n = p.stages.len();
    let mut pipes: Vec<(u32, u32)> = Vec::new();
    for _ in 0..n - 1 {
        let (mut r, mut w) = (0, 0);
        unsafe {
            DosCreatePipe(&mut r, &mut w, 4096);
            // Only the redirected standard handles may reach the children.
            DosSetFHState(r, OPEN_FLAGS_NOINHERIT);
            DosSetFHState(w, OPEN_FLAGS_NOINHERIT);
        }
        pipes.push((r, w));
    }
    let mut children = Vec::new();
    let mut internal = Vec::new();
    for (i, st) in p.stages.iter().enumerate() {
        let mut st = st.clone();
        if i > 0 {
            st.redirs.insert(0, Redir { handle: 0, target: Target::Handle(pipes[i - 1].0) });
        }
        if i < n - 1 {
            st.redirs.insert(0, Redir { handle: 1, target: Target::Handle(pipes[i].1) });
        }
        if crate::builtin::is_builtin(sh, &st.name) {
            internal.push(st);
        } else if let Some(pid) = run_simple(sh, &st, true) {
            children.push(pid);
        }
    }
    for st in internal {
        run_simple(sh, &st, false);
    }
    for (r, w) in pipes {
        unsafe {
            DosClose(r);
            DosClose(w);
        }
    }
    // The last one first: Ctrl+C goes to it, and then the others (which
    // may wait for anything) end as well.
    let mut last = None;
    for pid in children.into_iter().rev() {
        let (how, code) = crate::brk::wait(pid);
        ended(how);
        last.get_or_insert(code);
    }
    if let Some(code) = last {
        sh.rc = code;
    }
}

/// A program ended as `how` (codeTerminate) says: one ended by Ctrl+C or
/// another process takes the rest of its command and the batch file with
/// it, as with IBM's CMD.
pub fn ended(how: u32) {
    match how {
        0 => {}
        crate::brk::TC_KILLPROCESS => {
            if !crate::brk::told() {
                sys_msg_err(1813, &[], "Ctrl+Break or another process cancelled the external process.");
            }
            crate::brk::cancel();
        }
        _ => {
            outln("");
            outln("The program ended abnormally.");
        }
    }
}

/// Run one command. With `async_` a program is started without waiting
/// and its PID returned.
pub fn run_simple(sh: &mut Shell, s: &Simple, async_: bool) -> Option<u32> {
    if s.name.is_empty() {
        return None;
    }
    let saved = match apply(&s.redirs) {
        Ok(v) => v,
        Err(rc) => {
            sys_error(rc);
            sh.rc = rc;
            return None;
        }
    };
    let mut pid = None;
    if let Some(rc) = crate::builtin::run(sh, s) {
        // ERRORLEVEL is the last program's code: commands that only show
        // or steer (ECHO, REM, GOTO, IF whose condition fails ...) leave
        // it as it was when they succeed, as IBM's CMD does
        // (`IF ERRORLEVEL 1 ECHO FAILED` then `IF NOT ERRORLEVEL 1 ECHO
        // OK` printed both).
        let keeps = ["ECHO", "REM", "GOTO", "IF", "SHIFT", "PAUSE", "SETLOCAL", "ENDLOCAL", "CLS"];
        if rc != 0 || !keeps.iter().any(|k| s.name.eq_ignore_ascii_case(k) || s.name.to_ascii_uppercase().starts_with(&alloc::format!("{k}."))) {
            sh.rc = rc;
        }
    } else {
        // C:\\BIN/PROG.EXE is a path; C:\\BIN\\PROG/Q a program and a switch.
        let (mut name, mut args) = (s.name.clone(), s.args.clone());
        if let Some(i) = name.find('/').filter(|_| find_program(sh, &name).is_none()) {
            args = if args.is_empty() { name[i..].to_string() } else { alloc::format!("{} {args}", &name[i..]) };
            name.truncate(i);
        }
        match run_program(sh, &name, &args, async_) {
            Ok(Some(p)) => pid = Some(p),
            Ok(None) => {}
            Err(rc) => {
                sh.rc = rc;
            }
        }
    }
    saved.restore();
    pid
}

/// Locate a program: an explicit path, else the current directory and
/// the PATH, trying .COM, .EXE, .CMD and .BAT.
pub fn find_program(sh: &Shell, name: &str) -> Option<String> {
    // (a dot in a directory's name is no extension: \11.2.0\BIN\JAVA)
    let file = name.rsplit(['\\', '/', ':']).next().unwrap_or(name);
    let exts: &[&str] = match file.contains('.') && !file.ends_with('.') {
        true if sh.win => &["", ".COM", ".EXE", ".BAT", ".CMD"],
        true => &[""],
        false => &[".COM", ".EXE", ".CMD", ".BAT"],
    };
    let try_dir = |dir: &str| -> Option<String> {
        for e in exts {
            let cand = if dir.is_empty() { alloc::format!("{name}{e}") } else { alloc::format!("{}\\{name}{e}", dir.trim_end_matches('\\')) };
            if let Some(f) = path_info(&cand) {
                if f.attr & FILE_DIRECTORY == 0 {
                    return Some(full_path(&cand));
                }
            }
        }
        None
    };
    if name.contains(['\\', ':', '/']) {
        return try_dir("");
    }
    if let Some(p) = try_dir("") {
        return Some(p);
    }
    let path = sh.get("PATH").unwrap_or("").to_string();
    for dir in path.split(';').filter(|d| !d.is_empty()) {
        if let Some(p) = try_dir(dir) {
            return Some(p);
        }
    }
    // A name that no 8.3 file can have: cut to eight letters, as DOS does.
    // (CONTAINER is CONTAINE.EXE.)
    let (stem, ext) = name.split_once('.').map_or((name, ""), |(s, e)| (s, e));
    if stem.len() > 8 && stem.is_ascii() && ext.len() <= 3 && !ext.contains('.') {
        let short = &stem[..8];
        return find_program(sh, &if name.contains('.') { alloc::format!("{short}.{ext}") } else { short.into() });
    }
    None
}

fn run_program(sh: &mut Shell, name: &str, args: &str, async_: bool) -> Result<Option<u32>, u32> {
    let Some(path) = find_program(sh, name) else {
        sys_msg_err(1041, &[name], &alloc::format!("{name} is not a command, program or batch file."));
        return Err(1041);
    };
    if crate::batch::is_batch(sh, &path) {
        if !crate::rexx::run(sh, &path, args) {
            crate::batch::start(sh, &path, args, &path, true);
        }
        return Ok(None);
    }
    match launch(sh, &path, name, args, EXEC_ASYNCRESULT)? {
        Some(pid) if !async_ => {
            let (how, code) = crate::brk::wait(pid);
            sh.rc = code;
            ended(how);
            Ok(None)
        }
        r => Ok(r),
    }
}

/// The program a word of OS/2's language means, and its arguments: a \ in
/// the word makes it a path, a / also starts its arguments (PROG/Q).
fn locate(sh: &Shell, name: &str, rest: &str) -> Result<(String, String, String), u32> {
    let plain = name.replace('"', "");
    if let Some(p) = find_program(sh, &plain) {
        return Ok((p, plain, rest.to_string()));
    }
    if let Some(i) = plain.find('/').filter(|&i| i > 0) {
        if let Some(p) = find_program(sh, &plain[..i]) {
            return Ok((p, plain[..i].to_string(), alloc::format!("{}{rest}", &plain[i..])));
        }
    }
    // Its directory is not there, or it is not.
    let (dir, _) = split_path(&plain);
    if dir.contains('\\') && !is_dir(&dir) {
        sys_error(3);
        return Err(3);
    }
    // (NAME/X is NAME with a switch)
    let name = name.split('/').next().filter(|n| !n.is_empty()).unwrap_or(name);
    sys_msg_err(1041, &[name], &alloc::format!("{name} is not a command, program or batch file."));
    Err(1041)
}

/// Run a program or a batch file of OS/2's language and wait for it.
pub fn program(sh: &mut Shell, name: &str, rest: &str, tail: bool) -> u32 {
    let (path, called, args) = match locate(sh, name, rest) {
        Ok(v) => v,
        Err(rc) => return rc,
    };
    if crate::batch::is_batch(sh, &path) {
        if crate::rexx::run(sh, &path, &args) {
            // (as with a batch file, its line is finished and the one
            // that started it ends)
            if !sh.called {
                if let Some(b) = sh.batch.last_mut() {
                    b.pc = b.lines.len();
                }
            }
            return sh.rc;
        }
        return crate::batch::start(sh, &path, &args, name, tail);
    }
    match launch(sh, &path, &called, &args, EXEC_ASYNCRESULT) {
        Ok(Some(pid)) => {
            let (how, code) = crate::brk::wait(pid);
            sh.rc = code;
            ended(how);
            code
        }
        Ok(None) => 0,
        Err(rc) => {
            sh.rc = rc;
            rc
        }
    }
}

/// Start a program without waiting for it.
pub fn start(sh: &mut Shell, name: &str, rest: &str, how: u32) -> Result<Option<u32>, u32> {
    let (path, called, args) = locate(sh, name, rest)?;
    launch(sh, &path, &called, &args, how)
}

/// Start another CMD with a command line.
pub fn start_self(sh: &mut Shell, args: &str, how: u32) -> Result<u32, u32> {
    let mut path = [0u8; 260];
    let rc = unsafe {
        let (mut tib, mut pib) = (core::ptr::null_mut(), core::ptr::null_mut());
        DosGetInfoBlocks(&mut tib, &mut pib);
        DosQueryModuleName((*pib).hmte, path.len() as u32, path.as_mut_ptr())
    };
    if rc != 0 {
        sys_error(rc);
        return Err(rc);
    }
    launch(sh, &os2::path::from_bytes(&path), "CMD", args, how).map(|p| p.unwrap_or(0))
}

/// Start the program at `path`: its process, or none for a DOS session.
fn launch(sh: &mut Shell, path: &str, name: &str, args: &str, how: u32) -> Result<Option<u32>, u32> {
    // DOS programs (and .BAT files) run in a DOS session of their own,
    // full screen or in a window as this session is.
    let upper = path.to_ascii_uppercase();
    let mut ty = 0u32;
    let cp = cstr(path);
    if upper.ends_with(".BAT") || (unsafe { DosQueryAppType(cp.as_ptr(), &mut ty) } == 0 && ty & 0x20 != 0) {
        let title = cstr(&name.rsplit(['\\', ':']).next().unwrap_or(name).to_ascii_uppercase());
        let cinputs = cstr(args.trim_start());
        let env = sh.env_block();
        let sd = StartData {
            length: core::mem::size_of::<StartData>() as u16,
            related: 0,
            fgbg: 0,
            trace: 0,
            title: title.as_ptr(),
            name: cp.as_ptr(),
            inputs: cinputs.as_ptr(),
            termq: core::ptr::null(),
            env: env.as_ptr(),
            inherit: 0,
            session_type: 0,
        };
        let (mut sid, mut pid) = (0, 0);
        let rc = unsafe { DosStartSession(&sd, &mut sid, &mut pid) };
        if rc != 0 && rc != 457 {
            sys_error(rc);
            return Err(rc);
        }
        return Ok(None);
    }
    // Arguments: "program\0 arguments\0\0". The arguments keep the blank
    // that separated them from the name, as with the OS/2 CMD.EXE; some
    // programs (IBM LABEL) skip the first word otherwise.
    let mut block = Vec::new();
    block.extend_from_slice(&os2::text_bytes(name));
    block.push(0);
    // IBM's CMD.EXE starts the argument string with the blank that
    // separated it from the program name; some IBM utilities (FIND, LABEL)
    // rely on that.
    if !args.is_empty() && !args.starts_with([' ', '\t']) {
        block.push(b' ');
    }
    block.extend_from_slice(&os2::text_bytes(args));
    block.push(0);
    block.push(0);
    let env = sh.env_block();
    let cpath = cstr(path);
    let mut fail = [0u8; 260];
    let mut res = ResultCodes { code_terminate: 0, code_result: 0 };
    // (Not EXEC_SYNC: when Ctrl+C interrupts that, nobody knows the
    // program to end.)
    let rc = unsafe {
        DosExecPgm(fail.as_mut_ptr(), fail.len() as u32, how, block.as_ptr(), env.as_ptr(), &mut res, cpath.as_ptr())
    };
    if rc != 0 {
        // %1: the module DosExecPgm names in its object buffer (a DLL that
        // failed to load), else the program, as IBM's CMD shows them.
        let n = fail.iter().position(|&b| b == 0).unwrap_or(0);
        let object: String = if n > 0 { fail[..n].iter().map(|&b| b as char).collect() } else { path.to_ascii_uppercase() };
        sys_error_ins(rc, &[&object]);
        return Err(rc);
    }
    Ok(Some(res.code_terminate))
}
