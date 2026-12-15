//! Windows' command language, for a CMD.EXE that a Win32 program starts
//! (W32KERN's CreateProcess sets RS2_WINCMD in its environment). Windows
//! programs run batch files with `cmd /c call X.BAT`, and those are
//! CMD's own there, not DOS programs: Oracle's installer starts its
//! configuration assistants that way. Over OS/2's language: blocks in
//! parentheses over several lines and ELSE, IF DEFINED, /I and EQU..GEQ,
//! CALL :LABEL, GOTO :EOF, EXIT /B, %*, %~dp0, %VAR:a=b% and
//! %VAR:~n,m%, FOR /L and /D, SET "A=b", CD /D, PUSHD and POPD, and a
//! SETLOCAL that ends with its batch file. Not: FOR /F and /R, SET /A and
//! /P, delayed expansion (!VAR!).

use alloc::boxed::Box;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use crate::batch::Batch;
use crate::parse::Sep;
use crate::shell::Shell;
use crate::util::*;

enum Node {
    /// Commands, each with what joins it to the next.
    Seq(Vec<(Node, Sep)>),
    /// A command (with its pipes and redirections) as text.
    Cmd(String),
    /// ( commands ) and the redirections after it.
    Block(Box<Node>, String),
    If { not: bool, cond: Cond, then: Box<Node>, other: Option<Box<Node>> },
    /// FOR: the switch, the variable, the set and the command's text.
    For { how: char, var: char, set: String, body: String },
    /// Something this CMD does not know.
    Bad,
}

enum Cond {
    Defined(String),
    Exist(String),
    ErrorLevel(i64),
    Compare { a: String, op: String, b: String, fold: bool },
}

struct Parser {
    s: Vec<char>,
    i: usize,
    /// The text ended inside a block: there is more on the next line.
    open: bool,
}

fn word_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

impl Parser {
    fn new(text: &str) -> Parser {
        Parser { s: text.chars().collect(), i: 0, open: false }
    }

    fn at(&self, k: usize) -> Option<char> {
        self.s.get(self.i + k).copied()
    }

    fn blanks(&mut self) {
        while matches!(self.at(0), Some(' ' | '\t')) {
            self.i += 1;
        }
    }

    /// The word here, if it is `w` (and not the start of a longer one).
    fn keyword(&mut self, w: &str) -> bool {
        let n = w.len();
        if self.i + n > self.s.len() || !w.chars().zip(&self.s[self.i..]).all(|(a, b)| a.eq_ignore_ascii_case(b)) {
            return false;
        }
        if w.ends_with(word_char) && self.at(n).is_some_and(|c| word_char(c) || matches!(c, '.' | '\\' | ':')) {
            return false;
        }
        self.i += n;
        true
    }

    /// Commands up to the end of the text, of the block or (`line`) of
    /// the line.
    fn seq(&mut self, depth: u32, line: bool) -> Node {
        let mut v = Vec::new();
        loop {
            self.blanks();
            match self.at(0) {
                None => break,
                Some('\n') if line => break,
                Some('\n' | '&') => {
                    self.i += 1;
                    continue;
                }
                Some(')') if depth > 0 => break,
                _ => {}
            }
            let node = self.command(depth);
            self.blanks();
            let sep = match (self.at(0), self.at(1)) {
                (Some('&'), Some('&')) => {
                    self.i += 2;
                    Sep::And
                }
                (Some('|'), Some('|')) => {
                    self.i += 2;
                    Sep::Or
                }
                (Some('&'), _) => {
                    self.i += 1;
                    Sep::Always
                }
                _ => Sep::Always,
            };
            v.push((node, sep));
        }
        Node::Seq(v)
    }

    fn command(&mut self, depth: u32) -> Node {
        while matches!(self.at(0), Some(' ' | '\t' | '@')) {
            self.i += 1;
        }
        if self.at(0) == Some('(') {
            self.i += 1;
            let inner = self.seq(depth + 1, false);
            if self.at(0) == Some(')') {
                self.i += 1;
            } else {
                self.open = true;
            }
            // Redirections of the whole block.
            self.blanks();
            let mut redirs = String::new();
            if matches!(self.at(0), Some('>' | '<')) || (self.at(0).is_some_and(|c| c.is_ascii_digit()) && self.at(1) == Some('>')) {
                redirs = self.simple(depth);
            }
            return Node::Block(Box::new(inner), redirs);
        }
        let start = self.i;
        if self.keyword("REM") {
            while self.at(0).is_some_and(|c| c != '\n') {
                self.i += 1;
            }
            return Node::Seq(Vec::new());
        }
        if self.keyword("IF") {
            return self.if_command(depth);
        }
        if self.keyword("FOR") {
            return self.for_command(depth);
        }
        self.i = start;
        Node::Cmd(self.simple(depth))
    }

    /// One command's text: up to a separator (a single | stays).
    fn simple(&mut self, depth: u32) -> String {
        let mut t = String::new();
        let mut quoted = false;
        while let Some(c) = self.at(0) {
            if c == '\n' {
                break;
            }
            if c == '"' {
                quoted = !quoted;
            } else if !quoted {
                match c {
                    '^' => {
                        t.push(c);
                        self.i += 1;
                        if let Some(n) = self.at(0).filter(|n| *n != '\n') {
                            t.push(n);
                            self.i += 1;
                        }
                        continue;
                    }
                    '&' if !t.ends_with(['>', '<']) => break,
                    '|' if self.at(1) == Some('|') => break,
                    ')' if depth > 0 => break,
                    _ => {}
                }
            }
            t.push(c);
            self.i += 1;
        }
        t
    }

    /// An operand of IF: quotes kept, up to a blank (and "==").
    fn operand(&mut self) -> String {
        self.blanks();
        let mut t = String::new();
        let mut quoted = false;
        while let Some(c) = self.at(0) {
            if c == '\n' {
                break;
            }
            if c == '"' {
                quoted = !quoted;
            } else if !quoted && (matches!(c, ' ' | '\t') || (c == '=' && self.at(1) == Some('='))) {
                break;
            }
            t.push(c);
            self.i += 1;
        }
        t
    }

    /// The command of an IF, ELSE or FOR: a block, or the line's rest.
    fn body(&mut self, depth: u32) -> Node {
        self.blanks();
        if self.at(0) == Some('(') { self.command(depth) } else { self.seq(depth, true) }
    }

    fn if_command(&mut self, depth: u32) -> Node {
        let (mut not, mut fold) = (false, false);
        loop {
            self.blanks();
            if self.keyword("/I") {
                fold = true;
            } else if self.keyword("NOT") {
                not = !not;
            } else {
                break;
            }
        }
        let cond = if self.keyword("DEFINED") {
            Cond::Defined(self.operand())
        } else if self.keyword("EXIST") {
            Cond::Exist(self.operand())
        } else if self.keyword("ERRORLEVEL") {
            Cond::ErrorLevel(self.operand().parse().unwrap_or(0))
        } else {
            let a = self.operand();
            self.blanks();
            let op = if self.at(0) == Some('=') {
                self.i += 2;
                String::from("EQU")
            } else {
                self.operand().to_ascii_uppercase()
            };
            let b = self.operand();
            Cond::Compare { a, op, b, fold }
        };
        let then = Box::new(self.body(depth));
        let back = self.i;
        self.blanks();
        let other = if self.keyword("ELSE") {
            Some(Box::new(self.body(depth)))
        } else {
            self.i = back;
            None
        };
        Node::If { not, cond, then, other }
    }

    fn for_command(&mut self, depth: u32) -> Node {
        self.blanks();
        let mut how = ' ';
        if self.at(0) == Some('/') {
            how = self.at(1).unwrap_or(' ').to_ascii_uppercase();
            self.i += 2;
            self.blanks();
        }
        while self.at(0) == Some('%') {
            self.i += 1;
        }
        let var = self.at(0).unwrap_or(' ');
        self.i += 1;
        self.blanks();
        if !matches!(how, ' ' | 'L' | 'D') || !self.keyword("IN") {
            self.i = self.s.len();
            return Node::Bad;
        }
        self.blanks();
        if self.at(0) != Some('(') {
            self.i = self.s.len();
            return Node::Bad;
        }
        self.i += 1;
        let from = self.i;
        while self.at(0).is_some_and(|c| c != ')') {
            self.i += 1;
        }
        let set: String = self.s[from..self.i.min(self.s.len())].iter().map(|&c| if c == '\n' { ' ' } else { c }).collect();
        if self.at(0).is_none() {
            self.open = true;
            return Node::Bad;
        }
        self.i += 1;
        self.blanks();
        if !self.keyword("DO") {
            self.i = self.s.len();
            return Node::Bad;
        }
        let from = self.i;
        self.body(depth);
        Node::For { how, var, set, body: self.s[from..self.i].iter().collect() }
    }
}

/// More lines of the batch file belong to this one: a block is open, or
/// the line ends with ^.
pub fn unfinished(text: &str) -> bool {
    if text.ends_with('^') {
        return true;
    }
    let mut p = Parser::new(text);
    p.seq(0, false);
    p.open
}

/// Run a line (or the lines of a block).
pub fn run(sh: &mut Shell, text: &str) {
    let text = expand(sh, &text.replace("^\n", ""));
    let node = Parser::new(&text).seq(0, false);
    sh.jumped = false;
    exec(sh, &node);
    sh.jumped = false;
}

fn exec(sh: &mut Shell, node: &Node) {
    match node {
        Node::Seq(v) => {
            let mut last = Sep::Always;
            for (n, sep) in v {
                let skip = match last {
                    Sep::And => sh.rc != 0,
                    Sep::Or => sh.rc == 0,
                    Sep::Always => false,
                };
                // (a && b || c: b skipped, then c by the same code)
                if !skip {
                    exec(sh, n);
                }
                last = *sep;
                if sh.exit.is_some() || sh.jumped {
                    return;
                }
            }
        }
        Node::Cmd(t) => {
            for (p, _) in crate::parse::parse(t) {
                crate::exec::run_pipeline(sh, &p);
            }
        }
        Node::Block(n, redirs) => {
            let r = crate::parse::parse(redirs);
            let r = r.first().and_then(|(p, _)| p.stages.first()).map(|s| s.redirs.clone()).unwrap_or_default();
            crate::exec::redirected(sh, &r, |sh| exec(sh, n));
        }
        Node::If { not, cond, then, other } => {
            let yes = match cond {
                Cond::Defined(n) => dynamic(sh, n).is_some(),
                Cond::ErrorLevel(n) => sh.rc as i32 as i64 >= *n,
                Cond::Exist(f) => {
                    let f = f.replace('"', "").replace('/', "\\");
                    let d = f.trim_end_matches('\\');
                    if has_wildcards(&f) {
                        find(&f, 0x10).is_ok()
                    } else if d.len() != f.len() && !d.ends_with(':') {
                        is_dir(d)
                    } else {
                        exists(&f)
                    }
                }
                Cond::Compare { a, op, b, fold } => compare(a, op, b, *fold),
            };
            if yes != *not {
                exec(sh, then);
            } else if let Some(n) = other {
                exec(sh, n);
            }
        }
        Node::For { how, var, set, body } => {
            for item in items(*how, set) {
                let text = for_variable(body, *var, &item);
                let node = Parser::new(&text).seq(0, false);
                exec(sh, &node);
                if sh.exit.is_some() || sh.jumped {
                    return;
                }
            }
        }
        Node::Bad => {
            sys_msg_err(1003, &[], "Incorrect command syntax.");
            sh.rc = 1;
        }
    }
}

fn compare(a: &str, op: &str, b: &str, fold: bool) -> bool {
    use core::cmp::Ordering::*;
    let num = |s: &str| match s.strip_prefix("0x") {
        Some(h) => i64::from_str_radix(h, 16).ok(),
        None => s.parse::<i64>().ok(),
    };
    let o = match (num(a), num(b)) {
        (Some(x), Some(y)) if op != "EQU" || a != b => x.cmp(&y),
        _ if fold => a.to_ascii_lowercase().as_str().cmp(b.to_ascii_lowercase().as_str()),
        _ => a.cmp(b),
    };
    match op {
        "EQU" => o == Equal,
        "NEQ" => o != Equal,
        "LSS" => o == Less,
        "LEQ" => o != Greater,
        "GTR" => o == Greater,
        "GEQ" => o != Less,
        _ => false,
    }
}

/// What a FOR's set stands for.
fn items(how: char, set: &str) -> Vec<String> {
    let words = raw_words(set);
    if how == 'L' {
        let n: Vec<i64> = words.iter().map(|w| w.parse().unwrap_or(0)).collect();
        let [from, step, to] = n[..] else { return Vec::new() };
        let mut v = Vec::new();
        let mut i = from;
        while v.len() < 100_000 && step != 0 && if step > 0 { i <= to } else { i >= to } {
            v.push(i.to_string());
            i += step;
        }
        return v;
    }
    let mut v = Vec::new();
    for w in words {
        if !has_wildcards(&w) {
            v.push(w);
            continue;
        }
        let w = w.replace('"', "");
        let (dir, _) = split_path(&w);
        // FOR /D: the directories (0x1000: only those).
        for f in find(&w, if how == 'D' { 0x1010 } else { 0 }).unwrap_or_default() {
            if f.name != "." && f.name != ".." {
                v.push(alloc::format!("{dir}{}", f.name));
            }
        }
    }
    v
}

/// Words with their quotes kept, as a batch file's arguments are.
pub fn raw_words(s: &str) -> Vec<String> {
    let mut v = Vec::new();
    let mut cur = String::new();
    let mut quoted = false;
    for c in s.chars() {
        if c == '"' {
            quoted = !quoted;
        }
        if !quoted && matches!(c, ' ' | '\t' | ',' | ';' | '=') {
            if !cur.is_empty() {
                v.push(core::mem::take(&mut cur));
            }
        } else {
            cur.push(c);
        }
    }
    if !cur.is_empty() {
        v.push(cur);
    }
    v
}

/// `%v` and `%~dpv` in a FOR's command.
fn for_variable(body: &str, var: char, value: &str) -> String {
    let s: Vec<char> = body.chars().collect();
    let mut out = String::new();
    let mut i = 0;
    while i < s.len() {
        if s[i] == '%' {
            if s.get(i + 1) == Some(&var) {
                out.push_str(value);
                i += 2;
                continue;
            }
            if s.get(i + 1) == Some(&'~') {
                let mods: String = s[i + 2..].iter().take_while(|c| c.is_ascii_alphabetic()).collect();
                // The variable is the last letter of the modifiers' run.
                if let Some(k) = mods.rfind(var) {
                    out.push_str(&modified(value, &mods[..k]));
                    i += 2 + k + 1;
                    continue;
                }
            }
        }
        out.push(s[i]);
        i += 1;
    }
    out
}

/// %~MODSn: without quotes; f, d, p, n, x and s of the full path.
fn modified(value: &str, mods: &str) -> String {
    let v = value.replace('"', "");
    let m = mods.to_ascii_lowercase();
    if m.is_empty() || v.is_empty() {
        return v;
    }
    let full = full_path(&v.replace('/', "\\"));
    if m.contains('f') || m == "s" {
        return full;
    }
    let (dir, name) = split_path(&full);
    let (drive, path) = if dir.as_bytes().get(1) == Some(&b':') { dir.split_at(2) } else { ("", dir.as_str()) };
    let (stem, ext) = name.rfind('.').map_or((name.as_str(), ""), |i| name.split_at(i));
    let mut out = String::new();
    for (c, part) in [('d', drive), ('p', path), ('n', stem), ('x', ext)] {
        if m.contains(c) {
            out.push_str(part);
        }
    }
    out
}

/// A variable's value: the environment's, or one CMD makes.
fn dynamic(sh: &Shell, name: &str) -> Option<String> {
    if let Some(v) = sh.get(name) {
        return Some(v.to_string());
    }
    Some(match name.to_ascii_uppercase().as_str() {
        "CD" => current_dir(0),
        "ERRORLEVEL" => (sh.rc as i32).to_string(),
        "DATE" => crate::builtin::date_string(),
        "TIME" => crate::builtin::time_string(),
        "RANDOM" => {
            let mut t = 0u64;
            unsafe { os2::DosTmrQueryTime(&mut t) };
            ((t.wrapping_mul(1_103_515_245).wrapping_add(12345) >> 8) & 0x7fff).to_string()
        }
        _ => return None,
    })
}

/// %VAR:a=b%, %VAR:*a=b% and %VAR:~from,count%.
fn edited(v: &str, edit: &str) -> String {
    if let Some(r) = edit.strip_prefix('~') {
        let s: Vec<char> = v.chars().collect();
        let n = s.len() as i64;
        let (a, b) = r.split_once(',').map_or((r, None), |(a, b)| (a, Some(b)));
        let from = a.trim().parse::<i64>().unwrap_or(0);
        let from = if from < 0 { (n + from).max(0) } else { from.min(n) };
        let to = match b.and_then(|b| b.trim().parse::<i64>().ok()) {
            Some(c) if c < 0 => n + c,
            Some(c) => (from + c).min(n),
            None => n,
        };
        return s[from as usize..to.max(from) as usize].iter().collect();
    }
    let Some((a, b)) = edit.split_once('=') else { return v.to_string() };
    let (a, head) = a.strip_prefix('*').map_or((a, false), |a| (a, true));
    if a.is_empty() {
        return v.to_string();
    }
    // Without regard to case.
    let (low, key) = (v.to_ascii_lowercase(), a.to_ascii_lowercase());
    let mut out = String::new();
    let mut at = 0;
    while let Some(i) = low[at..].find(&key) {
        if !head {
            out.push_str(&v[at..at + i]);
        }
        out.push_str(b);
        at += i + key.len();
        if head {
            break;
        }
    }
    out.push_str(&v[at..]);
    out
}

/// The % forms of a line.
pub fn expand(sh: &Shell, line: &str) -> String {
    let s: Vec<char> = line.chars().collect();
    let batch = sh.batch.last();
    let mut out = String::new();
    let mut i = 0;
    while i < s.len() {
        if s[i] != '%' {
            out.push(s[i]);
            i += 1;
            continue;
        }
        let next = s.get(i + 1).copied();
        if next == Some('%') && batch.is_some() {
            out.push('%');
            i += 2;
            continue;
        }
        if let (Some(b), Some(c)) = (batch, next) {
            if c == '*' {
                out.push_str(&b.rest);
                i += 2;
                continue;
            }
            if let Some(d) = c.to_digit(10) {
                out.push_str(&b.arg(d as usize));
                i += 2;
                continue;
            }
            if c == '~' {
                let k = s[i + 2..].iter().take_while(|c| c.is_ascii_alphabetic()).count();
                if let Some(d) = s.get(i + 2 + k).and_then(|c| c.to_digit(10)) {
                    let mods: String = s[i + 2..i + 2 + k].iter().collect();
                    // %~dp0 is the file's own, whatever it was called by.
                    let v = if d == 0 { b.path.clone() } else { b.arg(d as usize) };
                    out.push_str(&modified(&v, &mods));
                    i += 3 + k;
                    continue;
                }
            }
        }
        if let Some(end) = s[i + 1..].iter().position(|&c| c == '%' || c == '\n').filter(|&e| s[i + 1 + e] == '%' && e > 0) {
            let name: String = s[i + 1..i + 1 + end].iter().collect();
            let (var, edit) = name.split_once(':').map_or((name.as_str(), None), |(v, e)| (v, Some(e)));
            match (dynamic(sh, var), edit) {
                (Some(v), Some(e)) => out.push_str(&edited(&v, e)),
                (Some(v), None) => out.push_str(&v),
                // Nothing in a batch file; as typed at the prompt.
                (None, e) if batch.is_some() => {
                    // (%UNSET:"=% is what follows the colon.)
                    if let Some(e) = e {
                        out.push_str(e);
                    }
                }
                _ => {
                    out.push('%');
                    i += 1;
                    continue;
                }
            }
            i += end + 2;
            continue;
        }
        // A lone % goes in a batch file.
        if batch.is_none() {
            out.push('%');
        }
        i += 1;
    }
    out
}

/// A batch file's end: its SETLOCALs end with it.
pub fn leave(sh: &mut Shell) {
    let Some(b) = sh.batch.pop() else { return };
    while sh.locals.len() > b.locals {
        crate::builtin::end_local(sh);
    }
    if sh.batch.is_empty() {
        sh.echo = b.saved_echo;
    }
}

/// CALL FILE args, CALL :LABEL args, CALL command.
fn call(sh: &mut Shell, args: &str) -> u32 {
    // CALL expands its line again.
    let line = expand(sh, args.trim());
    let Some(name) = raw_words(&line).into_iter().next() else { return 0 };
    let rest = line.strip_prefix(name.as_str()).unwrap_or("").trim().to_string();
    if let Some(label) = name.strip_prefix(':') {
        let Some(b) = sh.batch.last() else { return 1 };
        let (lines, path, saved_echo) = (b.lines.clone(), b.path.clone(), sh.echo);
        let mut a = alloc::vec![name.clone()];
        a.extend(raw_words(&rest));
        let locals = sh.locals.len();
        sh.batch.push(Batch { lines, pc: 0, args: a, shift: 0, saved_echo, rest, path, locals });
        let depth = sh.batch.len();
        crate::batch::goto(sh, label);
        crate::batch::run_from(sh, depth);
        sh.jumped = false;
        return sh.rc;
    }
    let prog = name.replace('"', "");
    match crate::exec::find_program(sh, &prog) {
        Some(p) if crate::batch::is_batch(sh, &p) => {
            if crate::rexx::run(sh, &p, &rest) {
                return sh.rc;
            }
            crate::batch::push(sh, &p, &rest, &name);
            let depth = sh.batch.len();
            crate::batch::run_from(sh, depth);
            sh.jumped = false;
            sh.rc
        }
        _ => {
            for (p, _) in crate::parse::parse(&line) {
                crate::exec::run_pipeline(sh, &p);
            }
            sh.rc
        }
    }
}

/// Windows' forms of the internal commands; None: CMD's own serves.
pub fn builtin(sh: &mut Shell, name: &str, args: &str) -> Option<u32> {
    let a = args.trim();
    let up = a.to_ascii_uppercase();
    Some(match name {
        "CALL" => call(sh, a),
        "GOTO" => {
            sh.jumped = true;
            if up.starts_with(":EOF") {
                leave(sh);
                return Some(sh.rc);
            }
            crate::batch::goto(sh, a)
        }
        "EXIT" => {
            let (b, n) = if up.starts_with("/B") { (true, a[2..].trim()) } else { (false, a) };
            let code = n.parse::<i64>().map_or(sh.rc, |n| n as u32);
            sh.rc = code;
            if b && !sh.batch.is_empty() {
                leave(sh);
                sh.jumped = true;
            } else {
                sh.batch.clear();
                sh.exit = Some(code);
            }
            code
        }
        "SET" => {
            // SET "NAME=value": what follows the last quote is not looked at.
            let a = match a.strip_prefix('"') {
                Some(r) => r.rfind('"').map_or(r, |i| &r[..i]),
                None => args.trim_start(),
            };
            if up.starts_with("/A") || up.starts_with("/P") {
                sys_msg_err(1003, &[], "Incorrect command syntax.");
                return Some(1);
            }
            let (k, v) = a.split_once('=')?;
            sh.set(k, v);
            0
        }
        "CD" | "CHDIR" => {
            let d = if up.starts_with("/D") { a[2..].trim() } else { a };
            let d = d.replace('"', "").replace('/', "\\");
            if d.len() < 2 || (d.len() == 2 && d.ends_with(':')) && d.len() == a.len() {
                return None;
            }
            change_dir(&d, up.starts_with("/D"))
        }
        "PUSHD" => {
            sh.dirs.push(current_dir(0));
            if a.is_empty() { 0 } else { change_dir(&a.replace('"', "").replace('/', "\\"), true) }
        }
        "POPD" => match sh.dirs.pop() {
            Some(d) => change_dir(&d, true),
            None => 0,
        },
        "TITLE" | "COLOR" => 0,
        _ => return None,
    })
}

fn change_dir(d: &str, drive: bool) -> u32 {
    let b = d.as_bytes();
    if drive && b.len() >= 2 && b[1] == b':' {
        unsafe { os2::DosSetDefaultDisk((b[0].to_ascii_uppercase().wrapping_sub(b'A') + 1) as u32) };
    }
    let t = d.trim_end_matches('\\');
    let t = if t.is_empty() || t.ends_with(':') { d } else { t };
    if t.len() == 2 && t.ends_with(':') {
        return 0;
    }
    let rc = unsafe { os2::DosSetCurrentDir(os2::path::cstr(t).as_ptr()) };
    if rc != 0 {
        sys_error(if rc == 2 { 3 } else { rc });
    }
    rc.min(1)
}

/// The command of `cmd [/Q /D /S /E:ON ...] /C command`: Windows takes
/// the first and last quotes away, unless the text is one quoted program
/// name with a blank in it (and its arguments).
pub fn command_line(args: &str) -> Option<(char, String)> {
    let mut rest = args.trim_start();
    let mut strip = false;
    while let Some(r) = rest.strip_prefix('/') {
        let c = r.chars().next()?.to_ascii_uppercase();
        if c == 'C' || c == 'K' || c == 'R' {
            let t = r[1..].trim();
            if let Some(inner) = t.strip_prefix('"') {
                let whole = !strip
                    && t.matches('"').count() == 2
                    && !t.contains(['&', '<', '>', '(', ')', '@', '^', '|'])
                    && inner.split('"').next().is_some_and(|p| p.contains(' ') && exists(p));
                if !whole {
                    if let Some(e) = inner.rfind('"') {
                        return Some((c, alloc::format!("{}{}", &inner[..e], &inner[e + 1..])));
                    }
                }
            }
            return Some((c, t.to_string()));
        }
        strip |= c == 'S';
        rest = r.split_once([' ', '\t']).map_or("", |x| x.1).trim_start();
    }
    None
}
