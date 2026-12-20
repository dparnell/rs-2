//! The interpreter: environment, prompt, variable expansion and the main
//! loop.

use alloc::string::{String, ToString};
use alloc::vec::Vec;

use crate::batch::Batch;
use crate::util::*;

pub struct Shell {
    /// Environment variables (name upper case, value as given).
    pub env: Vec<(String, String)>,
    /// Return code of the last command (%ERRORLEVEL%).
    pub rc: u32,
    pub echo: bool,
    /// Batch files being run (innermost last).
    pub batch: Vec<Batch>,
    pub exit: Option<u32>,
    /// SETLOCAL saves: environment, drive, directory.
    pub locals: Vec<(Vec<(String, String)>, String, bool)>,
    /// Windows': !VAR! is looked up when a command runs (SETLOCAL
    /// ENABLEDELAYEDEXPANSION).
    pub delayed: bool,
    /// The variables of the FORs running (Windows').
    pub vars: Vec<(char, String)>,
    /// Started by a Win32 program: Windows' command language (wincmd.rs).
    pub win: bool,
    /// What the last command's success was for && and ||, and what CMD /C
    /// returns; ERRORLEVEL is `rc`.
    pub status: u32,
    /// CALL runs the batch file being started.
    pub called: bool,
    /// A syntax error has ended the batch files.
    pub failed: bool,
    /// The line typed had a syntax error.
    pub bad: bool,
    /// KEYS ON.
    pub keys: bool,
    /// The lines typed, for KEYS LIST.
    pub typed: Vec<String>,
    /// A GOTO (Windows: or EXIT /B) has left the line being run.
    pub jumped: bool,
    /// (Windows) PUSHD's directories.
    pub dirs: Vec<String>,
}

/// Set by W32KERN in the environment of a CMD.EXE a Win32 program starts.
const WINCMD: &str = "RS2_WINCMD";

/// BEGINLIBPATH, ENDLIBPATH, LIBPATHSTRICT: DosSetExtLIBPATH's flag.
pub fn ext_libpath(name: &str) -> Option<u32> {
    match name {
        "BEGINLIBPATH" => Some(1),
        "ENDLIBPATH" => Some(2),
        "LIBPATHSTRICT" => Some(3),
        _ => None,
    }
}

pub fn query_ext_libpath(flag: u32) -> String {
    let mut b = [0u8; 1024];
    if unsafe { os2::DosQueryExtLIBPATH(b.as_mut_ptr(), flag) } != 0 {
        return String::new();
    }
    let n = b.iter().position(|&c| c == 0).unwrap_or(b.len());
    b[..n].iter().map(|&c| c as char).collect()
}

impl Shell {
    pub fn get(&self, name: &str) -> Option<&str> {
        self.env.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v.as_str())
    }

    pub fn set(&mut self, name: &str, value: &str) {
        let name = name.to_ascii_uppercase();
        // The process's extended LIBPATH, not variables: the programs it
        // starts inherit them.
        if let Some(flag) = ext_libpath(&name) {
            let v = alloc::format!("{value}\0");
            unsafe { os2::DosSetExtLIBPATH(os2::text_bytes(&v).as_ptr(), flag) };
            return;
        }
        self.env.retain(|(k, _)| *k != name);
        if !value.is_empty() {
            self.env.push((name, value.to_string()));
        }
        crate::rexx::env_to_block(self);
    }

    /// The environment block for DosExecPgm.
    pub fn env_block(&self) -> Vec<u8> {
        let mut b = Vec::new();
        for (k, v) in &self.env {
            b.extend_from_slice(&os2::text_bytes(k));
            b.push(b'=');
            b.extend_from_slice(&os2::text_bytes(v));
            b.push(0);
        }
        // For a CMD.EXE the batch file starts.
        if self.win {
            b.extend_from_slice(WINCMD.as_bytes());
            b.extend_from_slice(b"=1\0");
        }
        b.push(0);
        b
    }

    /// Put in the values of %NAME%. In a batch file also the arguments
    /// %0 to %9, %% is %, and what has no value is left out; elsewhere it
    /// stays as it is.
    pub fn expand(&self, line: &str) -> String {
        let batch = self.batch.last();
        let mut out = String::new();
        let mut rest = line;
        while let Some(i) = rest.find('%') {
            out.push_str(&rest[..i]);
            rest = &rest[i + 1..];
            if let Some(b) = batch {
                let c = rest.as_bytes().first().copied().unwrap_or(0);
                if c == b'%' {
                    out.push('%');
                    rest = &rest[1..];
                    continue;
                }
                if c.is_ascii_digit() {
                    if let Some(a) = b.args.get((c - b'0') as usize + b.shift) {
                        out.push_str(a);
                    }
                    rest = &rest[1..];
                    continue;
                }
            }
            let value = rest.find('%').and_then(|end| {
                let name = &rest[..end];
                let v = match ext_libpath(&name.to_ascii_uppercase()) {
                    Some(flag) => Some(query_ext_libpath(flag)),
                    None => self.get(name).map(String::from),
                };
                v.or(batch.map(|_| String::new())).map(|v| (v, end))
            });
            match value {
                Some((v, end)) => {
                    out.push_str(&v);
                    rest = &rest[end + 1..];
                }
                // (a lone % in a batch file is left out)
                None if batch.is_some() => {}
                None => out.push('%'),
            }
        }
        out.push_str(rest);
        out
    }

    pub fn prompt(&self) {
        let p = self.get("PROMPT").unwrap_or("[$p]").to_string();
        let mut s = String::new();
        let mut chars = p.chars();
        while let Some(c) = chars.next() {
            if c != '$' {
                s.push(c);
                continue;
            }
            match chars.next().map(|c| c.to_ascii_uppercase()) {
                Some('P') => s.push_str(&current_dir(0)),
                Some('N') => s.push((b'A' + current_drive() as u8 - 1) as char),
                Some('G') => s.push('>'),
                Some('L') => s.push('<'),
                Some('B') => s.push('|'),
                Some('Q') => s.push('='),
                Some('$') => s.push('$'),
                Some('_') => s.push_str("\r\n"),
                Some('E') => s.push('\x1b'),
                Some('H') => s.push_str("\x08 \x08"),
                Some('S') => s.push(' '),
                Some('A') => s.push('&'),
                Some('C') => s.push('('),
                Some('F') => s.push(')'),
                Some('R') => s.push_str(&(self.rc as i16).to_string()),
                Some('V') => s.push_str("rs2 Version 4.52"),
                Some('D') => s.push_str(&crate::builtin::date_string()),
                Some('T') => s.push_str(&crate::builtin::time_string()),
                Some('I') => {
                    // The help line at the top of the screen: bright white
                    // on blue as IBM's, across the screen's width (a
                    // window's screen can be any width).
                    let cols = os2::vio::vio_get_mode().map_or(80, |m| m.col as usize).clamp(1, 132);
                    let mut line: String = "rs2      Ctrl+Esc = Window List        Type HELP = help".chars().take(cols).collect();
                    while line.len() < cols {
                        line.push(' ');
                    }
                    s.push_str("\x1b[s\x1b[1;1H\x1b[1;37;44m");
                    s.push_str(&line);
                    s.push_str("\x1b[0m\x1b[u");
                }
                _ => {}
            }
        }
        out(&s);
    }

    /// Run one line that is not read from OS/2's batch files: what &&
    /// makes of it.
    pub fn run_line(&mut self, line: &str) -> u32 {
        if self.win {
            crate::wincmd::run(self, line);
            return self.rc;
        }
        self.failed = false;
        self.status = crate::lang::run_typed(self, line, None);
        self.status
    }
}

/// The next line of a block that is being typed.
fn more() -> Option<String> {
    out("More? ");
    typed_line()
}

/// A line typed at the prompt. One read from a file is shown, as if it
/// had been typed.
fn typed_line() -> Option<String> {
    let line = read_line()?;
    if !at_keyboard() {
        outln(&line);
    }
    Some(line)
}

pub fn run(s: &os2::Startup) -> u32 {
    let mut sh = Shell { env: Vec::new(), rc: 0, echo: true, batch: Vec::new(), exit: None, locals: Vec::new(), delayed: false, vars: Vec::new(), win: false, jumped: false, dirs: Vec::new(), status: 0, called: false, failed: false, bad: false, keys: false, typed: Vec::new() };
    // Inherit the environment.
    unsafe {
        let mut p = s.env;
        loop {
            let e = os2::path::from_cstr(p);
            if e.is_empty() {
                break;
            }
            p = p.add(e.len() + 1);
            if let Some((k, v)) = e.split_once('=') {
                sh.env.push((k.to_ascii_uppercase(), v.to_string()));
            }
        }
    }
    let n = sh.env.len();
    sh.env.retain(|(k, _)| k != WINCMD);
    sh.win = sh.env.len() != n;
    sh.keys = sh.get("KEYS").is_some_and(|v| v.eq_ignore_ascii_case("ON"));
    let args: String = s.args().iter().map(|&b| b as char).collect();
    let args = args.trim_start();
    // CMD /WIN ...: Windows' command language, for its batch files.
    let args = match args.get(..4) {
        Some(w) if w.eq_ignore_ascii_case("/WIN") && !args[4..].starts_with(|c: char| c.is_ascii_alphanumeric()) => {
            sh.win = true;
            args[4..].trim_start()
        }
        _ => args,
    };
    let windows = if sh.win { crate::wincmd::command_line(args) } else { None };
    let given = windows.map(|(c, t)| alloc::format!("/{c}{t}").replacen("/R", "/C", 1));
    let args = given.as_deref().unwrap_or(args);
    // A command of a pipe, or DETACHed, that another CMD hands to this one.
    if let Some(t) = args.strip_prefix("/|").filter(|t| t.len() > 1 && !sh.win) {
        sh.echo = t.starts_with('1');
        let rc = crate::lang::run_text(&mut sh, &t[1..]);
        return sh.exit.unwrap_or(if sh.failed { 255 } else { rc });
    }
    let mut args = args.to_string();
    let mut command = None;
    // [path] [/Q] [/S] [/K command | /C command]: the path is where the
    // command processor is.
    loop {
        let t = args.trim_start();
        let up = t.to_ascii_uppercase();
        if let Some(k) = ["/C", "/K"].iter().position(|k| up.starts_with(k)) {
            command = Some((k == 0, t[2..].to_string()));
            break;
        }
        let (word, rest) = t.split_once([' ', '\t']).unwrap_or((t, ""));
        if word.is_empty() {
            break;
        }
        match word.strip_prefix('/') {
            Some(w) => sh.echo &= !w.eq_ignore_ascii_case("Q"),
            None => {
                let w = word.replace('"', "");
                let file = if is_dir(&w) { alloc::format!("{}\\CMD.EXE", w.trim_end_matches('\\')) } else { w };
                if path_info(&file).is_some_and(|f| f.attr & os2::FILE_DIRECTORY == 0) && file.to_ascii_uppercase().ends_with(".EXE") {
                    sh.set("COMSPEC", &full_path(&file));
                } else {
                    sys_error(1034);
                }
                // (What follows is not looked at, but for a switch.)
                args = rest.trim_start().to_string();
                if !args.starts_with('/') {
                    break;
                }
                continue;
            }
        }
        args = rest.to_string();
    }
    if let Some((true, text)) = &command {
        let mut text = text.trim_start().to_string();
        // "command" in quotes: without them.
        let end = text.trim_end().len();
        if !sh.win && end > 1 && text.matches('"').count() == 2 && text.starts_with('"') && text[..end].ends_with('"') {
            text.remove(end - 1);
            text.remove(0);
        }
        // (CMD /C alone does nothing.)
        let rc = if text.is_empty() && !sh.win { 0 } else { sh.run_line(&text) };
        // (Windows' batch file named there runs to its end.)
        crate::batch::run_from(&mut sh, 1);
        if crate::brk::hit() {
            outln("^C");
            // (A MAKE that started it is to stop.)
            return sh.rc.max(1);
        }
        return sh.exit.unwrap_or(if sh.win { sh.rc } else if sh.failed { 255 } else { rc });
    }
    match command {
        Some((_, text)) => {
            sh.run_line(text.trim_start());
            crate::batch::run_from(&mut sh, 1);
        }
        None => {
            outln("rs2 Command Interpreter version 4.52");
            outln(" ");
        }
    }
    let mut blank = true;
    while sh.exit.is_none() {
        if crate::brk::take() {
            crate::batch::abort(&mut sh);
            outln("^C");
        }
        // (With ECHO OFF there is no prompt. After an empty line there is no
        // blank one until a command has run.)
        if sh.echo {
            if blank {
                outln("");
            }
            sh.prompt();
        }
        let Some(line) = typed_line() else {
            if crate::brk::hit() {
                continue;
            }
            break;
        };
        if line.trim().is_empty() {
            blank = false;
            continue;
        }
        if sh.typed.last() != Some(&line) {
            sh.typed.push(line.clone());
        }
        if sh.win {
            sh.run_line(&line);
        } else {
            sh.failed = false;
            sh.bad = false;
            sh.status = crate::lang::run_typed(&mut sh, &line, Some(more));
        }
        blank |= !core::mem::take(&mut sh.bad);
        crate::batch::run_from(&mut sh, 1);
    }
    sh.exit.unwrap_or(sh.rc)
}
