//! Batch files (.CMD): starting and reading them, GOTO, SHIFT.

use alloc::string::{String, ToString};
use alloc::vec::Vec;

use os2::path::cstr;
use os2::*;

use crate::shell::Shell;
use crate::util::*;

pub struct Batch {
    pub lines: Vec<String>,
    pub pc: usize,
    /// %0 is the batch file name.
    pub args: Vec<String>,
    pub shift: usize,
    /// Echo state when the batch started (restored at the end).
    pub saved_echo: bool,
    /// %*: the arguments as given.
    pub rest: String,
    /// The batch file.
    pub path: String,
    /// The SETLOCALs open when it started.
    pub locals: usize,
}

impl Batch {
    pub fn arg(&self, n: usize) -> String {
        let i = if n == 0 { 0 } else { n + self.shift };
        self.args.get(i).cloned().unwrap_or_default()
    }
}

fn load(path: &str) -> Option<Vec<String>> {
    Some(read_text(path)?.lines().map(|l| l.trim_end_matches('\r').to_string()).collect())
}

/// A text file, up to its end mark.
pub fn read_text(path: &str) -> Option<String> {
    let c = cstr(path);
    let (mut hf, mut act) = (0, 0);
    let rc = unsafe {
        DosOpen(c.as_ptr(), &mut hf, &mut act, 0, 0, OPEN_ACTION_OPEN_IF_EXISTS, OPEN_ACCESS_READONLY | OPEN_SHARE_DENYWRITE, core::ptr::null_mut())
    };
    if rc != 0 {
        return None;
    }
    let mut data = Vec::new();
    let mut buf = [0u8; 4096];
    loop {
        let mut n = 0;
        unsafe { DosRead(hf, buf.as_mut_ptr(), buf.len() as u32, &mut n) };
        if n == 0 {
            break;
        }
        data.extend_from_slice(&buf[..n as usize]);
    }
    unsafe { DosClose(hf) };
    Some(data.iter().take_while(|&&b| b != 0x1a).map(|&b| b as char).collect())
}

/// Run a batch file started as `name`. One that a batch file starts
/// without CALL ends that one; what is left of its line is still run, and
/// `tail` says that there is nothing.
pub fn start(sh: &mut Shell, path: &str, args: &str, name: &str, tail: bool) -> u32 {
    let Some(lines) = load(path) else {
        sys_error(2);
        return 2;
    };
    if sh.win {
        crate::wincmd::leave(sh);
        sh.jumped = true;
        push_lines(sh, lines, path, args, path);
        return 0;
    }
    if !sh.called {
        if tail && !sh.batch.is_empty() {
            // In its place: a batch file may start itself again for ever.
            let saved = sh.batch[0].saved_echo;
            leave(sh, false);
            push_lines(sh, lines, path, args, name);
            if sh.batch.len() == 1 {
                sh.batch[0].saved_echo = saved;
            }
            sh.jumped = true;
            return sh.status;
        }
        if let Some(b) = sh.batch.last_mut() {
            b.pc = b.lines.len();
        }
    }
    push_lines(sh, lines, path, args, name);
    let called = core::mem::replace(&mut sh.called, false);
    let depth = sh.batch.len();
    run_from(sh, depth);
    sh.called = called;
    // (a syntax error ends all of them)
    sh.jumped = sh.failed;
    sh.status
}

/// The innermost batch file's end: its SETLOCALs end with it. ECHO is as
/// it was before the first one (`whole`: no other takes its place).
pub fn leave(sh: &mut Shell, whole: bool) {
    let Some(b) = sh.batch.pop() else { return };
    while sh.locals.len() > b.locals {
        crate::builtin::end_local(sh);
    }
    if whole && sh.batch.is_empty() {
        sh.echo = b.saved_echo;
    }
}

fn push_lines(sh: &mut Shell, lines: Vec<String>, path: &str, args: &str, name: &str) {
    let mut a = alloc::vec![name.to_string()];
    a.extend(crate::wincmd::raw_words(args));
    let (saved_echo, locals) = (sh.echo, sh.locals.len());
    // /Q: as with ECHO OFF in it.
    if !sh.win && a[1..].iter().any(|w| w.eq_ignore_ascii_case("/Q")) {
        a.retain(|w| !w.eq_ignore_ascii_case("/Q"));
        sh.echo = false;
    }
    sh.batch.push(Batch { lines, pc: 0, args: a, shift: 0, saved_echo, rest: args.trim().to_string(), path: path.to_string(), locals });
}

/// CALL's batch file, started as `name`.
pub fn push(sh: &mut Shell, path: &str, args: &str, name: &str) {
    match load(path) {
        Some(lines) => push_lines(sh, lines, path, args, name),
        None => sys_error(2),
    }
}

/// Run the batch files from the `depth`th one in to their end.
pub fn run_from(sh: &mut Shell, depth: usize) {
    while sh.exit.is_none() && !crate::brk::hit() && step(sh, depth) {}
}

/// Run the next command of the batch files from the `depth`th one in;
/// false when those have ended (a CALLed file's caller is not read).
pub fn step(sh: &mut Shell, depth: usize) -> bool {
    if sh.win {
        let Some(line) = next_line_from(sh, depth) else { return false };
        sh.run_line(&line);
        return true;
    }
    loop {
        if sh.batch.len() < depth {
            return false;
        }
        match sh.batch.last() {
            None => return false,
            Some(b) if b.pc < b.lines.len() => break,
            Some(_) => leave(sh, true),
        }
    }
    sh.status = crate::lang::run_batch_line(sh);
    true
}

/// A batch file of CMD's own: .CMD, and .BAT for a Win32 program (for
/// OS/2 that is a DOS one, run in a DOS session).
pub fn is_batch(sh: &Shell, path: &str) -> bool {
    let up = path.to_ascii_uppercase();
    up.ends_with(".CMD") || (sh.win && up.ends_with(".BAT"))
}

/// Ctrl+C: leave all batch files.
pub fn abort(sh: &mut Shell) {
    while !sh.batch.is_empty() {
        if sh.win {
            crate::wincmd::leave(sh);
        } else {
            leave(sh, true);
        }
    }
}

/// Next line of the batch files from the `depth`th one in: None when
/// those have ended (a CALLed file's caller is not read). Windows'.
fn next_line_from(sh: &mut Shell, depth: usize) -> Option<String> {
    loop {
        if sh.batch.len() < depth {
            return None;
        }
        let b = sh.batch.last_mut()?;
        if b.pc >= b.lines.len() {
            crate::wincmd::leave(sh);
            continue;
        }
        let mut line = b.lines[b.pc].clone();
        b.pc += 1;
        while b.pc < b.lines.len() && !line.trim_start().starts_with(':') && crate::wincmd::unfinished(&line) {
            // A label in a block is passed over.
            if !b.lines[b.pc].trim_start().starts_with(':') {
                line.push('\n');
                line.push_str(&b.lines[b.pc]);
            }
            b.pc += 1;
        }
        let t = line.trim();
        if t.is_empty() || t.starts_with(':') {
            continue;
        }
        let (quiet, cmd) = match t.strip_prefix('@') {
            Some(r) => (true, r.to_string()),
            None => (false, t.to_string()),
        };
        if sh.echo && !quiet {
            outln("");
            sh.prompt();
            outln(&cmd);
        }
        return Some(cmd);
    }
}

/// GOTO: to the next such label after this line, or else the first in the
/// file. OS/2's labels differ in their first 8 characters; one that is the
/// same all through is taken before that.
pub fn goto(sh: &mut Shell, label: &str) -> u32 {
    let label = label.trim_start_matches(':').to_ascii_uppercase();
    let win = sh.win;
    if win {
        let Some(b) = sh.batch.last_mut() else { return 0 };
        let found = b.lines.iter().position(|l| {
            let t = l.trim();
            t.starts_with(':') && t[1..].split_whitespace().next().is_some_and(|n| n.eq_ignore_ascii_case(&label))
        });
        match found {
            Some(i) => {
                b.pc = i + 1;
                return 0;
            }
            None => {
                sys_msg_err(1039, &[], &alloc::format!("Label {label} not found."));
                sh.batch.pop();
                return 1;
            }
        }
    }
    let ends = |c: char| matches!(c, ' ' | '\t' | ',' | ';' | '=' | '&' | ':');
    let label: String = label.split(ends).next().unwrap_or("").into();
    let Some(b) = sh.batch.last_mut() else { return 0 };
    let n = b.lines.len();
    let names: Vec<String> = b.lines.iter().map(|l| l.trim().strip_prefix(':').map_or(String::new(), |t| t.trim_start().split(ends).next().unwrap_or("").to_ascii_uppercase())).collect();
    let short = |s: &str| s.chars().take(8).collect::<String>();
    let order = || (0..n).map(|k| (b.pc + k) % n);
    let found = if label.is_empty() { None } else { order().find(|&i| names[i] == label).or_else(|| order().find(|&i| short(&names[i]) == short(&label))) };
    sh.jumped = true;
    match found {
        Some(i) => {
            b.pc = i + 1;
            // (the label's line itself may have a command behind &)
            if b.lines[i].contains('&') {
                b.pc = i;
            }
            0
        }
        None => {
            b.pc = n;
            sys_msg_err(1039, &[], &alloc::format!("Label {label} not found."));
            1
        }
    }
}

pub fn shift(sh: &mut Shell) -> u32 {
    if let Some(b) = sh.batch.last_mut() {
        b.shift += 1;
    }
    0
}
