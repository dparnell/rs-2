//! Internal commands.

use alloc::string::{String, ToString};
use alloc::vec::Vec;

use os2::path::cstr;
use os2::*;

use crate::parse::Simple;
use crate::shell::Shell;
use crate::files;
use crate::util::*;

const NAMES: &[&str] = &[
    "CD", "CHDIR", "CLS", "COPY", "DATE", "DEL", "ERASE", "DIR", "ECHO", "EXIT", "MD", "MKDIR", "PATH",
    "DPATH", "PROMPT", "RD", "RMDIR", "REN", "RENAME", "SET", "TIME", "TYPE", "VER", "VOL", "REM", "PAUSE",
    "GOTO", "CALL", "IF", "FOR", "SHIFT", "START", "DETACH", "SETLOCAL", "ENDLOCAL", "VERIFY",
    "MOVE", "CHCP", "ANSI", "EXTPROC", "KEYS",
];

/// Windows' only (wincmd.rs).
const WIN_NAMES: &[&str] = &["PUSHD", "POPD", "TITLE", "COLOR"];

pub fn is_builtin(sh: &Shell, name: &str) -> bool {
    let up = name.to_ascii_uppercase();
    (sh.win && WIN_NAMES.contains(&up.as_str())) || NAMES.contains(&up.as_str()) || (up.len() == 2 && up.ends_with(':'))
}

/// Run an internal command; None if `s` is not one.
pub fn run(sh: &mut Shell, s: &Simple) -> Option<u32> {
    let up = s.name.to_ascii_uppercase();
    if up.len() == 2 && up.ends_with(':') {
        let d = up.as_bytes()[0];
        if !d.is_ascii_uppercase() {
            return Some(15);
        }
        let rc = unsafe { DosSetDefaultDisk((d - b'A' + 1) as u32) };
        if rc != 0 {
            sys_error(15);
        }
        return Some(rc);
    }
    if sh.win {
        if let Some(rc) = crate::wincmd::builtin(sh, &up, &s.args) {
            return Some(rc);
        }
    }
    let rc = match up.as_str() {
        "CD" | "CHDIR" => cd(sh, s),
        "CLS" => {
            out("\x1b[2J");
            0
        }
        "COPY" => files::copy(sh, s),
        "DATE" => clock(s, false),
        "TIME" => clock(s, true),
        "DEL" | "ERASE" => files::del(sh, s),
        "DIR" => crate::dir::dir(sh, s),
        "ECHO" => echo(sh, s),
        "EXIT" => {
            // (IBM's CMD ends with 255 whatever is given.)
            let code = s.words().first().and_then(|w| w.parse().ok()).unwrap_or(sh.rc);
            // EXIT in a batch file ends the batch and the interpreter.
            sh.batch.clear();
            sh.exit = Some(code);
            code
        }
        "MD" | "MKDIR" => files::make_dir(sh, s),
        "RD" | "RMDIR" => files::remove_dir(sh, s),
        "PATH" | "DPATH" => path_cmd(sh, &up, s),
        "PROMPT" => {
            sh.set("PROMPT", s.args.trim());
            0
        }
        "REN" | "RENAME" => files::rename(sh, s),
        "MOVE" => files::move_files(sh, s),
        "SET" => set(sh, s),
        "TYPE" => files::type_cmd(sh, s),
        "VER" => ver(s),
        "VOL" => vol(s),
        "REM" | "EXTPROC" => 0,
        "PAUSE" => {
            wait_key();
            0
        }
        "VERIFY" => verify(s),
        "GOTO" => crate::batch::goto(sh, s.args.trim_start_matches([' ', '\t'])),
        "CALL" => crate::lang::call(sh, &s.args),
        // (lang.rs and wincmd.rs read these themselves; from CALL)
        "IF" | "FOR" if sh.win => sh.run_line(&alloc::format!("{up} {}", s.args)),
        "IF" | "FOR" => {
            sys_error(1003);
            1
        }
        "DETACH" => crate::lang::run_text(sh, &alloc::format!("DETACH {}", s.args)),
        "SHIFT" => crate::batch::shift(sh),
        "START" => start_session(sh, s),
        "SETLOCAL" => {
            sh.locals.push((sh.env.clone(), current_dir(0), sh.delayed));
            let up = s.args.to_ascii_uppercase();
            if sh.win && up.contains("DELAYEDEXPANSION") {
                sh.delayed = up.contains("ENABLEDELAYEDEXPANSION");
            }
            0
        }
        "ENDLOCAL" => {
            end_local(sh);
            0
        }
        "CHCP" => chcp(s),
        "ANSI" => {
            outln("ANSI extended screen and keyboard control is on.");
            0
        }
        "KEYS" => keys(sh, s),
        _ => return None,
    };
    Some(rc)
}

/// ENDLOCAL.
pub fn end_local(sh: &mut Shell) {
    if let Some((env, dir, delayed)) = sh.locals.pop() {
        sh.env = env;
        crate::rexx::env_to_block(sh);
        sh.delayed = delayed;
        let c = cstr(&dir);
        unsafe {
            DosSetDefaultDisk((dir.as_bytes()[0] - b'A' + 1) as u32);
            DosSetCurrentDir(c.as_ptr());
        }
    }
}

fn cd(sh: &Shell, s: &Simple) -> u32 {
    let arg = s.args.trim().replace('"', "");
    let mut rc = 0;
    if arg.is_empty() {
        outln(&current_dir(0));
    } else if arg.contains('/') && !sh.win {
        rc = 1003;
    } else if !sh.win && s.words().len() > 1 {
        rc = 3;
    } else if arg.len() == 2 && arg.ends_with(':') {
        // "CD X:" shows that drive's directory.
        let d = (arg.as_bytes()[0].to_ascii_uppercase().wrapping_sub(b'A') + 1) as u32;
        let (mut b, mut n) = ([0u8; 260], 260);
        if unsafe { DosQueryCurrentDir(d, b.as_mut_ptr(), &mut n) } == 0 {
            outln(&current_dir(d));
        } else {
            rc = 15;
        }
    } else {
        rc = match unsafe { DosSetCurrentDir(cstr(&arg).as_ptr()) } {
            2 | 5 | 123 | 206 => 3,
            rc => rc,
        };
    }
    if rc != 0 {
        sys_error(rc);
        return 1;
    }
    0
}

/// CHCP [codepage]: show the code pages, or switch the process, screen
/// and keyboard to one of the prepared ones (DosSetCp).
fn chcp(s: &Simple) -> u32 {
    let mut failed = 0;
    if let Some(w) = s.words().first() {
        let Ok(cp) = w.parse::<u32>() else {
            sys_error_ins(1761, &[w]);
            return 1;
        };
        if unsafe { DosSetCp(cp) } == 0 {
            return 0;
        }
        sys_msg_err(1767, &[w], &alloc::format!("Code page {cp} is not prepared."));
        failed = 1;
    }
    let mut cps = [0u32; 3];
    let mut n = 0;
    unsafe { DosQueryCp(12, cps.as_mut_ptr(), &mut n) };
    outln(&alloc::format!("Active code page: {:>6}", cps[0]));
    let prepared: Vec<String> = cps[1..(n as usize / 4).max(1)].iter().map(|c| alloc::format!("{c:>6}")).collect();
    if !prepared.is_empty() {
        outln(&alloc::format!("Prepared system code pages: {}", prepared.join(",")));
    }
    failed
}

fn echo(sh: &mut Shell, s: &Simple) -> u32 {
    let a = s.args.as_str();
    // ECHO.TEXT: whatever it is, it is shown.
    if s.glued {
        outln(&a[1..]);
        return 0;
    }
    let t = a.trim();
    match t.to_ascii_uppercase().as_str() {
        "" if !a.starts_with('.') => outln(if sh.echo { "ECHO is on." } else { "ECHO is off." }),
        "ON" => sh.echo = true,
        "OFF" => sh.echo = false,
        _ if sh.win => outln(a.strip_prefix('.').unwrap_or(a)),
        _ => outln(a),
    }
    0
}

/// ON or OFF given to a command, or nothing.
enum Switch {
    Show,
    Set(bool),
    Other(String),
}

fn switch(s: &Simple) -> Switch {
    let t = s.args.trim().to_ascii_uppercase();
    match t.as_str() {
        "" => Switch::Show,
        "ON" => Switch::Set(true),
        "OFF" => Switch::Set(false),
        _ => Switch::Other(t),
    }
}

fn verify(s: &Simple) -> u32 {
    match switch(s) {
        Switch::Show => {
            let mut on = 0;
            unsafe { DosQueryVerify(&mut on) };
            show_msg(if on != 0 { 1077 } else { 1076 }, &[], if on != 0 { "VERIFY is on." } else { "VERIFY is off." });
            0
        }
        Switch::Set(on) => unsafe { DosSetVerify(on as u32) },
        Switch::Other(_) => {
            sys_error(1001);
            1
        }
    }
}

/// KEYS [ON|OFF|LIST]. (The lines can be recalled either way.)
fn keys(sh: &mut Shell, s: &Simple) -> u32 {
    match switch(s) {
        Switch::Show => show_msg(if sh.keys { 1673 } else { 1674 }, &[], if sh.keys { "KEYS is on." } else { "KEYS is off." }),
        Switch::Set(on) => sh.keys = on,
        Switch::Other(w) if w == "LIST" => {
            for (i, l) in sh.typed.iter().enumerate() {
                outln(&alloc::format!("{:>4}: {l}", i + 1));
            }
        }
        Switch::Other(_) => {
            sys_error(1001);
            return 1;
        }
    }
    0
}

/// VER [/R]: with the revision.
fn ver(s: &Simple) -> u32 {
    let t = s.args.trim();
    if !t.is_empty() && !t.eq_ignore_ascii_case("/R") {
        sys_error(1003);
        err_out("\r\n");
        return 1;
    }
    outln("");
    outln("The rs2 Version is 4.52 ");
    if !t.is_empty() {
        // (what the last Warp 4.52 kernels say, for scripts that compare it)
        outln("Revision 14.089 ");
    }
    0
}

fn path_cmd(sh: &mut Shell, var: &str, s: &Simple) -> u32 {
    let a = s.args.trim();
    if a.is_empty() {
        outln(&alloc::format!("{}={}", var, sh.get(var).unwrap_or("")));
    } else if a == ";" {
        sh.set(var, "");
    } else {
        sh.set(var, a);
    }
    0
}

fn set(sh: &mut Shell, s: &Simple) -> u32 {
    let a = s.args.trim_start_matches([' ', '\t']);
    if a.trim().is_empty() {
        for (k, v) in &sh.env {
            outln(&alloc::format!("{k}={v}"));
        }
        return 0;
    }
    match a.split_once('=') {
        Some(("", _)) => {
            sys_error(1003);
            return 1;
        }
        // (The value is taken with its blanks and quotes. IBM's CMD takes
        // no second = outside quotes.)
        Some((k, v)) => sh.set(if sh.win { k.trim() } else { k }, v),
        // "SET NAME" shows that variable; Windows', those whose names
        // start so.
        None if sh.win => {
            let up = a.trim().to_ascii_uppercase();
            for (k, v) in sh.env.iter().filter(|(k, _)| k.starts_with(&up)) {
                outln(&alloc::format!("{k}={v}"));
            }
        }
        None => {
            let up = a.trim_end().to_ascii_uppercase();
            let v = match crate::shell::ext_libpath(&up) {
                Some(flag) => Some(crate::shell::query_ext_libpath(flag)).filter(|v| !v.is_empty()),
                None => sh.get(&up).map(String::from),
            };
            outln(&alloc::format!("{up}={}", v.as_deref().unwrap_or("(null)")));
        }
    }
    0
}

fn vol(s: &Simple) -> u32 {
    let words = s.words();
    let drives: Vec<u32> = match words.is_empty() {
        true => alloc::vec![current_drive()],
        false => words.iter().map(|d| (d.as_bytes()[0].to_ascii_uppercase().wrapping_sub(b'A') as u32).wrapping_add(1)).collect(),
    };
    let mut rc = 0;
    for d in drives {
        outln("");
        if let Err(e) = crate::dir::volume(d) {
            sys_error(e);
            rc = 1;
        }
    }
    rc
}

/// START ["title"] [/K|/C|/N] [/F|/B] [/FS|/WIN|/PM|/DOS] [/I] [/MAX|/MIN]
/// [command [arguments]]: run a command in a new session.
fn start_session(sh: &mut Shell, s: &Simple) -> u32 {
    let mut rest = s.args.trim();
    let mut title = String::new();
    if let Some(r) = rest.strip_prefix('"') {
        let (t, after) = r.split_once('"').unwrap_or((r, ""));
        title = t.into();
        rest = after.trim_start();
    }
    let (mut keep, mut direct, mut background) = (false, false, false);
    // SSF_TYPE_DEFAULT; /FS full screen, /WIN windowable VIO, /PM.
    let mut session_type = 0u16;
    while let Some(r) = rest.strip_prefix('/') {
        let (sw, after) = r.split_once(' ').unwrap_or((r, ""));
        match sw.to_ascii_uppercase().as_str() {
            "K" => keep = true,
            "C" => keep = false,
            "N" => direct = true,
            "B" => background = true,
            "F" => background = false,
            "FS" => session_type = 1,
            "WIN" => session_type = 2,
            "PM" => session_type = 3,
            "DOS" | "I" | "MAX" | "MIN" | "PGM" => {}
            _ => {
                sys_error(1003);
                return 1;
            }
        }
        rest = after.trim_start();
    }
    let (prog, args) = rest.split_once(' ').map(|(p, a)| (p, a.trim())).unwrap_or((rest, ""));
    // A program started directly (/N, or an .EXE without /K); otherwise a
    // command processor runs the command.
    let path = if prog.is_empty() { None } else { crate::exec::find_program(sh, prog) };
    let is_exe = path.as_deref().is_some_and(|p| p.to_ascii_uppercase().ends_with(".EXE"));
    let (name, inputs) = if prog.is_empty() {
        (None, String::new())
    } else if direct || (is_exe && !keep) {
        let Some(p) = path else {
            sys_error(2);
            return 2;
        };
        (Some(p), String::from(args))
    } else {
        (None, alloc::format!("{} {}", if keep { "/K" } else { "/C" }, rest))
    };
    if title.is_empty() {
        title = if prog.is_empty() { String::from("OS/2 Window") } else { String::from(prog) };
    }
    let ctitle = cstr(&title);
    let cname = name.as_deref().map(cstr);
    let cinputs = cstr(&inputs);
    let env = sh.env_block();
    let sd = StartData {
        length: core::mem::size_of::<StartData>() as u16,
        related: 0,
        fgbg: background as u16,
        trace: 0,
        title: ctitle.as_ptr(),
        name: cname.as_ref().map_or(core::ptr::null(), |n| n.as_ptr()),
        inputs: cinputs.as_ptr(),
        termq: core::ptr::null(),
        env: env.as_ptr(),
        inherit: 0,
        session_type,
    };
    let (mut sid, mut pid) = (0, 0);
    let rc = unsafe { DosStartSession(&sd, &mut sid, &mut pid) };
    if rc != 0 && rc != 457 {
        sys_error(rc);
        return rc;
    }
    0
}

/// DATE and TIME: show, ask for and set the clock.
fn clock(s: &Simple, time: bool) -> u32 {
    let c = country();
    let order = c.map_or(0, |c| c.date_fmt);
    let sep = |b: [u8; 2], d: char| if b[0] == 0 { d } else { b[0] as char };
    let dsep = c.map_or('-', |c| sep(c.date_sep, '-')).to_string();
    let mut text = s.args.trim().to_string();
    if text.is_empty() {
        if time {
            out(&alloc::format!("{}{}", sys_msg(1051, &[]).map_or("Current time: ".into(), |t| alloc::format!("{} ", t.trim_end())), time_string().trim_start()));
        } else {
            let d = date_string();
            let (day, date) = d.split_once(' ').unwrap_or(("", &d));
            out(&sys_msg(1050, &[day, date]).unwrap_or_else(|| alloc::format!("Current date: {d}")));
        }
    }
    loop {
        if !text.is_empty() {
            if set_clock(&text, time, order) {
                return 0;
            }
            sys_error(if time { 1044 } else { 1036 });
        }
        let (n, what) = match (time, order) {
            (true, _) => (1070, ""),
            (_, 1) => (1209, "dd-mm-yy"),
            (_, 2) => (1208, "yy-mm-dd"),
            _ => (1068, "mm-dd-yy"),
        };
        out(&sys_msg(n, &[&dsep]).unwrap_or_else(|| if time { "\r\nType the new time: ".into() } else { alloc::format!("\r\nType the new date: ({what}) ") }));
        let Some(l) = read_line() else { return 0 };
        if !at_keyboard() {
            outln(&l);
        }
        text = l.trim().to_string();
        if text.is_empty() {
            return 0;
        }
    }
}

/// Set the date or time; false: it is none.
fn set_clock(text: &str, time: bool, order: u32) -> bool {
    let mut dt = DateTime::default();
    unsafe { DosGetDateTime(&mut dt) };
    let up = text.to_ascii_uppercase();
    let (digits, half) = match up.trim_end_matches('M').strip_suffix(['A', 'P']) {
        Some(t) if time => (t.trim().to_string(), up.trim_end_matches('M').chars().last()),
        _ => (up, None),
    };
    let parts: Option<Vec<u32>> = digits.split(|c: char| !c.is_ascii_digit()).map(|p| p.parse().ok()).collect();
    let Some(p) = parts else { return false };
    if time {
        let at = |i: usize| p.get(i).copied().unwrap_or(0);
        let mut h = at(0);
        if let Some(c) = half {
            if h == 0 || h > 12 {
                return false;
            }
            h = h % 12 + if c == 'P' { 12 } else { 0 };
        }
        if p.len() > 4 || h > 23 || at(1) > 59 || at(2) > 59 || at(3) > 99 {
            return false;
        }
        (dt.hours, dt.minutes, dt.seconds, dt.hundredths) = (h as u8, at(1) as u8, at(2) as u8, at(3) as u8);
    } else {
        let [a, b, c] = p.as_slice() else { return false };
        let (m, d, y) = match order {
            1 => (*b, *a, *c),
            2 => (*b, *c, *a),
            _ => (*a, *b, *c),
        };
        let y = match y {
            0..=79 => y + 2000,
            80..=99 => y + 1900,
            _ => y,
        };
        let leap = y % 4 == 0 && (y % 100 != 0 || y % 400 == 0);
        let days = match m {
            2 => 28 + leap as u32,
            4 | 6 | 9 | 11 => 30,
            _ => 31,
        };
        if !(1980..=2079).contains(&y) || !(1..=12).contains(&m) || !(1..=days).contains(&d) {
            return false;
        }
        (dt.month, dt.day, dt.year) = (m as u8, d as u8, y as u16);
    }
    unsafe { DosSetDateTime(&dt) == 0 }
}

pub fn date_string() -> String {
    let mut dt = DateTime::default();
    unsafe { DosGetDateTime(&mut dt) };
    const DAYS: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
    alloc::format!("{} {:02}-{:02}-{:04}", DAYS[(dt.weekday % 7) as usize], dt.month, dt.day, dt.year)
}

pub fn time_string() -> String {
    let mut dt = DateTime::default();
    unsafe { DosGetDateTime(&mut dt) };
    alloc::format!("{:2}:{:02}:{:02}.{:02}", dt.hours, dt.minutes, dt.seconds, dt.hundredths)
}
