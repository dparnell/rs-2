//! Windows' command language, for a CMD.EXE that a Win32 program starts
//! (W32KERN's CreateProcess sets RS2_WINCMD in its environment). Windows
//! programs run batch files with `cmd /c call X.BAT`, and those are
//! CMD's own there, not DOS programs: Oracle's installer starts its
//! configuration assistants that way. Over OS/2's language: blocks in
//! parentheses over several lines and ELSE, IF DEFINED, /I and EQU..GEQ,
//! CALL :LABEL, GOTO :EOF, EXIT /B, %*, %~dp0, %VAR:a=b% and
//! %VAR:~n,m%, FOR /L and /D, SET "A=b", CD /D, PUSHD and POPD, and a
//! SETLOCAL that ends with its batch file, FOR /F (files, texts, commands'
//! output) and /R, SET /A and /P, delayed expansion (!VAR!). Also the
//! language of `CMD /WIN`.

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
    For { how: char, opts: String, var: char, set: String, body: Box<Node> },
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
        // FOR /F "options", FOR /R directory.
        let mut opts = String::new();
        if matches!(how, 'F' | 'R') && self.at(0) != Some('%') {
            opts = self.operand();
            self.blanks();
        }
        while self.at(0) == Some('%') {
            self.i += 1;
        }
        let var = self.at(0).unwrap_or(' ');
        self.i += 1;
        self.blanks();
        if !matches!(how, ' ' | 'L' | 'D' | 'F' | 'R') || !self.keyword("IN") {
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
        let mut quoted = false;
        while self.at(0).is_some_and(|c| c != ')' || quoted) {
            quoted ^= self.at(0) == Some('"');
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
        let body = Box::new(self.body(depth));
        Node::For { how, opts, var, set, body }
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
                if sh.exit.is_some() || sh.jumped || crate::brk::hit() {
                    return;
                }
            }
        }
        Node::Cmd(t) => {
            for (p, _) in crate::parse::parse(&replaced(sh, t, true)) {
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
                Cond::Defined(n) => dynamic(sh, &replaced(sh, n, false)).is_some(),
                Cond::ErrorLevel(n) => sh.rc as i32 as i64 >= *n,
                Cond::Exist(f) => {
                    let f = replaced(sh, f, false).replace('"', "").replace('/', "\\");
                    let d = f.trim_end_matches('\\');
                    if has_wildcards(&f) {
                        find(&f, 0x10).is_ok()
                    } else if d.len() != f.len() && !d.ends_with(':') {
                        is_dir(d)
                    } else {
                        exists(&f)
                    }
                }
                Cond::Compare { a, op, b, fold } => compare(&replaced(sh, a, false), op, &replaced(sh, b, false), *fold),
            };
            if yes != *not {
                exec(sh, then);
            } else if let Some(n) = other {
                exec(sh, n);
            }
        }
        Node::For { how, opts, var, set, body } => {
            let (opts, set) = (&replaced(sh, opts, false), replaced(sh, set, false));
            let all: Vec<Vec<(char, String)>> = match how {
                'F' => fields(sh, opts, *var, &set),
                'R' => below(opts, &set).into_iter().map(|i| alloc::vec![(*var, i)]).collect(),
                _ => items(*how, &set).into_iter().map(|i| alloc::vec![(*var, i)]).collect(),
            };
            // (The values are not read as commands: a & in one is only that.)
            let n = sh.vars.len();
            for item in all {
                sh.vars.extend(item);
                exec(sh, body);
                sh.vars.truncate(n);
                if sh.exit.is_some() || sh.jumped || crate::brk::hit() {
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

/// Text with values put in, the characters of which that mean something
/// to the parser escaped (a command's text: not in quotes).
struct Put {
    out: String,
    quoted: bool,
    escape: bool,
}

impl Put {
    fn own(&mut self, c: char) {
        self.quoted ^= c == '"';
        self.out.push(c);
    }
    fn value(&mut self, v: &str) {
        for c in v.chars() {
            if self.escape && !self.quoted && matches!(c, '&' | '|' | '<' | '>' | '^') {
                self.out.push('^');
            }
            self.own(c);
        }
    }
}

/// `%v` and `%~dpv` of the FORs a command is in, and !VAR!.
fn replaced(sh: &Shell, t: &str, escape: bool) -> String {
    if !(t.contains('%') && !sh.vars.is_empty()) && !(sh.delayed && t.contains('!')) {
        return t.to_string();
    }
    let s: Vec<char> = t.chars().collect();
    // (The innermost FOR's first.)
    let value = |c: char| sh.vars.iter().rev().find(|v| v.0 == c).map(|v| v.1.as_str());
    let mut p = Put { out: String::new(), quoted: false, escape };
    let mut i = 0;
    while i < s.len() {
        if s[i] == '%' {
            if let Some(v) = s.get(i + 1).and_then(|&c| value(c)) {
                p.value(v);
                i += 2;
                continue;
            }
            if s.get(i + 1) == Some(&'~') {
                let mods: Vec<char> = s[i + 2..].iter().copied().take_while(|c| c.is_ascii_alphabetic()).collect();
                // The variable is the last letter of the modifiers' run.
                if let Some(k) = (0..mods.len()).rev().find(|&k| value(mods[k]).is_some()) {
                    let m: String = mods[..k].iter().collect();
                    p.value(&modified(value(mods[k]).unwrap_or(""), &m));
                    i += 2 + k + 1;
                    continue;
                }
            }
        }
        if s[i] == '!' && sh.delayed {
            let Some(e) = s[i + 1..].iter().position(|&c| c == '!') else {
                i += 1;
                continue;
            };
            let name: String = s[i + 1..i + 1 + e].iter().collect();
            let (var, edit) = name.split_once(':').map_or((name.as_str(), None), |(v, e)| (v, Some(e)));
            if let Some(v) = dynamic(sh, var) {
                p.value(&edit.map_or(v.clone(), |e| edited(&v, e)));
            }
            i += e + 2;
            continue;
        }
        p.own(s[i]);
        i += 1;
    }
    p.out
}

/// FOR /R: the set's names in a directory and all below it.
fn below(dir: &str, set: &str) -> Vec<String> {
    let dir = dir.replace('"', "");
    let mut dirs = alloc::vec![if dir.is_empty() { current_dir(0) } else { full_path(&dir) }];
    let (words, mut v) = (raw_words(set), Vec::new());
    while let Some(d) = dirs.pop() {
        let d = d.trim_end_matches('\\');
        for w in &words {
            let w = w.replace('"', "");
            if !has_wildcards(&w) {
                v.push(alloc::format!("{d}\\{w}"));
                continue;
            }
            find(&alloc::format!("{d}\\{w}"), 0).unwrap_or_default().iter().for_each(|f| v.push(alloc::format!("{d}\\{}", f.name)));
        }
        let mut subs: Vec<String> = find(&alloc::format!("{d}\\*"), 0x1010).unwrap_or_default().into_iter().map(|f| f.name).filter(|n| n != "." && n != "..").collect();
        subs.reverse();
        dirs.extend(subs.iter().map(|n| alloc::format!("{d}\\{n}")));
    }
    v
}

/// What a command writes.
fn output(sh: &mut Shell, command: &str) -> String {
    // (A ^ outside quotes was for the FOR's own line.)
    let (mut c, mut quoted) = (String::new(), false);
    let mut it = command.chars();
    while let Some(x) = it.next() {
        quoted ^= x == '"';
        if x == '^' && !quoted {
            c.extend(it.next());
        } else {
            c.push(x);
        }
    }
    let mut t = 0u64;
    unsafe { os2::DosTmrQueryTime(&mut t) };
    let dir = ["TMP", "TEMP"].iter().find_map(|v| sh.get(v)).unwrap_or(".").trim_end_matches('\\').to_string();
    let path = alloc::format!("{dir}\\{:08x}.for", t as u32);
    // As in a CMD of its own: what it sets is not kept.
    let (env, was) = (sh.env.clone(), sh.jumped);
    let to = crate::parse::Redir { handle: 1, target: crate::parse::Target::File { path: path.clone(), append: false } };
    let node = Parser::new(&c).seq(0, false);
    crate::exec::redirected(sh, &[to], |sh| exec(sh, &node));
    (sh.env, sh.jumped) = (env, was);
    let text = crate::batch::read_text(&path).unwrap_or_default();
    unsafe { os2::DosDelete(os2::path::cstr(&path).as_ptr()) };
    text
}

/// FOR /F: the variables for each line.
fn fields(sh: &mut Shell, opts: &str, var: char, set: &str) -> Vec<Vec<(char, String)>> {
    let opts = opts.trim_matches('"');
    let (mut eol, mut skip, mut delims, mut back) = (Some(';'), 0usize, String::from(" \t"), false);
    // The numbers of tokens, and whether the rest follows the last.
    let (mut tokens, mut star) = (alloc::vec![1usize], false);
    let mut o = opts;
    while !o.trim_start().is_empty() {
        o = o.trim_start();
        let low = o.to_ascii_lowercase();
        // A blank is a delimiter when it is the options' last character.
        let word = |from: usize| o[from..].find(' ').map_or(o.len(), |i| from + i);
        if low.starts_with("usebackq") {
            back = true;
            o = &o[8..];
        } else if low.starts_with("eol=") {
            eol = o[4..].chars().next();
            o = o.get(4 + eol.map_or(0, char::len_utf8)..).unwrap_or("");
        } else if low.starts_with("skip=") {
            let e = word(5);
            skip = o[5..e].parse().unwrap_or(0);
            o = &o[e..];
        } else if low.starts_with("delims=") {
            let mut e = word(7);
            if o[e..].trim().is_empty() {
                e = o.len();
            }
            delims = o[7..e].to_string();
            o = &o[e..];
        } else if low.starts_with("tokens=") {
            let e = word(7);
            let mut t = &o[7..e];
            o = &o[e..];
            tokens.clear();
            if let Some(r) = t.strip_suffix('*') {
                (star, t) = (true, r);
            }
            for p in t.split(',').filter(|p| !p.is_empty()) {
                let (a, b) = p.split_once('-').unwrap_or((p, p));
                let (a, b) = (a.parse().unwrap_or(0), b.parse().unwrap_or(0));
                tokens.extend((a..=b).filter(|&n| n > 0).take(32));
            }
        } else {
            sys_msg_err(1003, &[], "Incorrect command syntax.");
            return Vec::new();
        }
    }
    let s = set.trim();
    let within = |q: char| s.len() >= 2 && s.starts_with(q) && s.ends_with(q);
    let inner = || s[1..s.len() - 1].to_string();
    let mut lines: Vec<String> = Vec::new();
    let split = |t: &str, lines: &mut Vec<String>| lines.extend(t.lines().skip(skip).map(|l| l.trim_end_matches('\r').to_string()));
    if within(if back { '`' } else { '\'' }) {
        split(&output(sh, &inner()), &mut lines);
    } else if within(if back { '\'' } else { '"' }) {
        lines.push(inner());
    } else {
        for f in raw_words(s) {
            let f = f.replace('"', "");
            match crate::batch::read_text(&f) {
                Some(t) => split(&t, &mut lines),
                None => sys_error(2),
            }
        }
    }
    let mut all = Vec::new();
    for l in lines {
        if l.is_empty() || eol.is_some_and(|e| l.starts_with(e)) {
            continue;
        }
        let mut words: Vec<&str> = Vec::new();
        // Where the text after word n (counted from 1) starts.
        let mut after = alloc::vec![0usize];
        let is = |c: char| delims.contains(c);
        let mut at = l.len() - l.trim_start_matches(is).len();
        after[0] = at;
        while at < l.len() {
            let e = l[at..].find(is).map_or(l.len(), |i| at + i);
            words.push(&l[at..e]);
            at = e + l[e..].len() - l[e..].trim_start_matches(is).len();
            after.push(at);
        }
        let Some(_) = words.first() else { continue };
        let most = tokens.iter().copied().max().unwrap_or(0);
        if tokens.iter().all(|&n| n > words.len()) && !(star && tokens.is_empty()) {
            continue;
        }
        let mut v = Vec::new();
        let mut c = var as u32;
        let mut give = |t: &str| {
            v.extend(char::from_u32(c).map(|c| (c, t.to_string())));
            c += 1;
        };
        tokens.iter().for_each(|&n| give(words.get(n - 1).copied().unwrap_or("")));
        if star {
            give(after.get(most).map_or("", |&a| &l[a..]));
        }
        all.push(v);
    }
    all
}

/// SET /A's sums.
struct Sum<'a> {
    s: Vec<char>,
    i: usize,
    sh: &'a mut Shell,
    bad: bool,
}

impl Sum<'_> {
    fn blanks(&mut self) {
        while self.s.get(self.i).is_some_and(|c| matches!(c, ' ' | '\t' | '"')) {
            self.i += 1;
        }
    }
    fn is(&mut self, op: &str) -> bool {
        self.blanks();
        let y = op.chars().enumerate().all(|(k, c)| self.s.get(self.i + k) == Some(&c));
        self.i += if y { op.len() } else { 0 };
        y
    }
    fn all(&mut self) -> i32 {
        loop {
            let v = self.assign();
            if !self.is(",") {
                return v;
            }
        }
    }
    fn assign(&mut self) -> i32 {
        self.blanks();
        let from = self.i;
        let n = self.s[from..].iter().take_while(|c| word_char(**c)).count();
        if n > 0 && !self.s[from].is_ascii_digit() {
            let name: String = self.s[from..from + n].iter().collect();
            self.i += n;
            let op = ["=", "+=", "-=", "*=", "/=", "%=", "&=", "|=", "^=", "<<=", ">>="].into_iter().find(|o| self.is(o));
            if let Some(op) = op {
                let v = self.assign();
                let was = self.var(&name);
                let v = if op == "=" { v } else { self.apply(&op[..op.len() - 1], was, v) };
                self.sh.set(&name, &v.to_string());
                return v;
            }
            self.i = from;
        }
        self.level(0)
    }
    fn var(&self, n: &str) -> i32 {
        self.sh.get(n).map_or(0, number)
    }
    fn apply(&mut self, op: &str, a: i32, b: i32) -> i32 {
        match op {
            "|" => a | b,
            "^" => a ^ b,
            "&" => a & b,
            "<<" => a.wrapping_shl(b as u32),
            ">>" => a.wrapping_shr(b as u32),
            "+" => a.wrapping_add(b),
            "-" => a.wrapping_sub(b),
            "*" => a.wrapping_mul(b),
            _ if b == 0 => {
                self.bad = true;
                0
            }
            "/" => a.wrapping_div(b),
            _ => a.wrapping_rem(b),
        }
    }
    fn level(&mut self, n: usize) -> i32 {
        const OPS: [&[&str]; 6] = [&["|"], &["^"], &["&"], &["<<", ">>"], &["+", "-"], &["*", "/", "%"]];
        let Some(ops) = OPS.get(n) else { return self.unary() };
        let mut a = self.level(n + 1);
        while let Some(op) = ops.iter().find(|o| self.is(o)) {
            let b = self.level(n + 1);
            a = self.apply(op, a, b);
        }
        a
    }
    fn unary(&mut self) -> i32 {
        if self.is("-") {
            return self.unary().wrapping_neg();
        }
        if self.is("+") {
            return self.unary();
        }
        if self.is("~") {
            return !self.unary();
        }
        if self.is("!") {
            return (self.unary() == 0) as i32;
        }
        if self.is("(") {
            let v = self.all();
            self.bad |= !self.is(")");
            return v;
        }
        self.blanks();
        let w: String = self.s[self.i..].iter().take_while(|c| word_char(**c)).collect();
        self.i += w.chars().count();
        match w.chars().next() {
            None => {
                self.bad = true;
                0
            }
            Some(c) if c.is_ascii_digit() => number(&w),
            _ => self.var(&w),
        }
    }
}

fn number(s: &str) -> i32 {
    let s = s.trim();
    let (neg, s) = s.strip_prefix('-').map_or((false, s), |s| (true, s));
    let v = match s.strip_prefix("0x").or(s.strip_prefix("0X")) {
        Some(h) => i64::from_str_radix(h, 16),
        None if s.len() > 1 && s.starts_with('0') => i64::from_str_radix(s, 8),
        None => s.parse(),
    };
    let v = v.unwrap_or(0) as i32;
    if neg { v.wrapping_neg() } else { v }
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
            if up.starts_with("/A") {
                let batch = !sh.batch.is_empty();
                let mut sum = Sum { s: a[2..].chars().collect(), i: 0, sh, bad: false };
                let v = sum.all();
                sum.blanks();
                if sum.bad || sum.i < sum.s.len() {
                    sys_msg_err(1003, &[], "Incorrect command syntax.");
                    return Some(1);
                }
                if !batch {
                    out(&v.to_string());
                }
                return Some(0);
            }
            if up.starts_with("/P") {
                let t = a[2..].trim_start();
                let t = t.strip_prefix('"').map_or(t, |r| r.rfind('"').map_or(r, |i| &r[..i]));
                let Some((k, prompt)) = t.split_once('=') else { return Some(1) };
                out(prompt.trim_matches('"'));
                return Some(match read_line() {
                    Some(v) if !v.is_empty() => {
                        sh.set(k.trim(), &v);
                        0
                    }
                    _ => 1,
                });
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
