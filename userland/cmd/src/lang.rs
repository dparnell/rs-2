//! OS/2's command language, as CMD.EXE of Warp 4 reads it: a line is
//! parsed as a whole, shown (ECHO ON) the way it was understood, and run.
//! IF and FOR take the rest of the line with them, redirections and pipes
//! of a FOR's command included; parentheses may go over several lines;
//! a syntax error ends the batch file and those that called it.
//!
//! (Windows' language is in wincmd.rs. tests/cmd has the scripts this was
//! compared with the original by.)

use alloc::boxed::Box;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use crate::parse::{Redir, Simple, Target};
use crate::shell::Shell;
use crate::util::*;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Op {
    Always,
    And,
    Or,
    Pipe,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum To {
    Read,
    Write,
    Append,
    /// Another handle.
    Dup(u32),
}

/// A redirection; the file's name as written, with its quotes.
#[derive(Clone)]
pub struct Io {
    handle: u32,
    to: To,
    name: String,
}

#[derive(Clone)]
pub enum Node {
    /// Nothing (a label in front of a command).
    Empty,
    /// The command's word and the text after it, the blank included.
    Cmd { name: String, rest: String, io: Vec<Io> },
    /// @command: not shown.
    Quiet(Box<Node>),
    /// ( commands ).
    Block(Box<Node>, Vec<Io>),
    Join(Box<Node>, Op, Box<Node>),
    /// The words IF, NOT and ELSE as written.
    If { word: String, not: Option<String>, cond: Cond, then: Box<Node>, other: Option<(String, Box<Node>)> },
    For { words: [String; 3], var: char, set: Vec<String>, body: Box<Node> },
    Detach(String, Box<Node>),
}

#[derive(Clone)]
pub enum Cond {
    /// The word as written, then the file or the number.
    Exist(String, String),
    ErrorLevel(String, String),
    Same(String, String),
}

pub enum Bad {
    /// SYS1003.
    Syntax,
    /// SYS1079: this is not expected there.
    Unexpected(String),
    /// The text ends in a block, or with ^: there is more to come.
    More,
}

type Res<T> = Result<T, Bad>;

fn blank(c: char) -> bool {
    matches!(c, ' ' | '\t' | ',' | ';' | '=')
}

struct Parser {
    s: Vec<char>,
    i: usize,
    /// Open parentheses.
    depth: usize,
    /// No more text to come.
    last: bool,
}

/// Parse a line (or the lines of a block, with \n between them). `last`:
/// there is no line after it.
pub fn parse(text: &str, last: bool) -> Res<Node> {
    let mut p = Parser { s: text.chars().collect(), i: 0, depth: 0, last };
    let n = p.commands()?;
    p.blanks();
    if p.i < p.s.len() {
        return Err(Bad::Unexpected(p.token()));
    }
    Ok(n)
}

impl Parser {
    fn peek(&self, k: usize) -> Option<char> {
        self.s.get(self.i + k).copied()
    }

    fn blanks(&mut self) {
        while self.peek(0).is_some_and(blank) {
            self.i += 1;
        }
    }

    /// Does a word or an argument end here?
    fn ends(&self) -> bool {
        match self.peek(0) {
            None | Some('&' | '|' | '<' | '>' | '\n') => true,
            Some(')') => self.depth > 0,
            _ => false,
        }
    }

    /// What an error message names.
    fn token(&self) -> String {
        let mut t = String::new();
        let mut k = 0;
        while let Some(c) = self.peek(k) {
            if matches!(c, '&' | '|' | '<' | '>' | '(' | ')' | '\n') {
                if t.is_empty() {
                    t.push(c);
                    if matches!(c, '&' | '|' | '>') && self.peek(k + 1) == Some(c) {
                        t.push(c);
                    }
                }
                break;
            }
            if matches!(c, ' ' | '\t' | ',' | ';') {
                break;
            }
            t.push(c);
            k += 1;
        }
        t
    }

    fn bad<T>(&self) -> Res<T> {
        match self.peek(0) {
            None if self.depth > 0 && !self.last => Err(Bad::More),
            None | Some('\n') => Err(Bad::Syntax),
            _ => Err(Bad::Unexpected(self.token())),
        }
    }

    /// The next character of a word, ^ and quotes looked at.
    fn take(&mut self, out: &mut String, quoted: &mut bool) -> Res<()> {
        let c = self.s[self.i];
        self.i += 1;
        if c == '"' {
            *quoted = !*quoted;
        }
        if c != '^' || *quoted {
            out.push(c);
            return Ok(());
        }
        match self.peek(0) {
            Some('\n') => out.push_str("\r\n"),
            Some(c) => out.push(c),
            None if self.last => return Ok(()),
            None => return Err(Bad::More),
        }
        self.i += 1;
        Ok(())
    }

    /// A word: to a blank, an operator or the block's end.
    fn word(&mut self) -> Res<String> {
        let mut w = String::new();
        let mut quoted = false;
        while self.i < self.s.len() && self.peek(0) != Some('\n') && (quoted || !(self.ends() || self.peek(0).is_some_and(blank))) {
            self.take(&mut w, &mut quoted)?;
        }
        Ok(w)
    }

    /// The next word without taking it (letters only, upper case).
    fn keyword(&self) -> String {
        let mut k = 0;
        while self.peek(k).is_some_and(|c| c.is_ascii_alphabetic()) {
            k += 1;
        }
        let ends = match self.peek(k) {
            None | Some('(' | ')' | '\n' | '&' | '|' | '<' | '>') => true,
            Some(c) => blank(c),
        };
        if !ends {
            return String::new();
        }
        self.s[self.i..self.i + k].iter().map(|c| c.to_ascii_uppercase()).collect()
    }

    /// Blank lines in a block.
    fn lines(&mut self) {
        if self.depth == 0 {
            return;
        }
        loop {
            self.blanks();
            if self.peek(0) != Some('\n') {
                return;
            }
            self.i += 1;
            self.blanks();
            // A label in a block is passed over.
            if self.peek(0) == Some(':') {
                while self.peek(0).is_some_and(|c| c != '\n') {
                    self.i += 1;
                }
            }
        }
    }

    /// a & b; in a block also lines.
    fn commands(&mut self) -> Res<Node> {
        let left = self.either()?;
        self.blanks();
        match self.peek(0) {
            Some('&') => self.i += 1,
            Some('\n') if self.depth > 0 => {}
            _ => return Ok(left),
        }
        self.lines();
        // (nothing needs to follow)
        if self.peek(0).is_none() && (self.depth == 0 || self.last) || self.peek(0) == Some(')') && self.depth > 0 {
            return Ok(left);
        }
        self.blanks();
        Ok(Node::Join(Box::new(left), Op::Always, Box::new(self.commands()?)))
    }

    /// a || b.
    fn either(&mut self) -> Res<Node> {
        let left = self.both()?;
        self.blanks();
        if self.peek(0) != Some('|') || self.peek(1) != Some('|') {
            return Ok(left);
        }
        self.i += 2;
        Ok(Node::Join(Box::new(left), Op::Or, Box::new(self.either()?)))
    }

    /// a && b.
    fn both(&mut self) -> Res<Node> {
        let left = self.pipe()?;
        self.blanks();
        if self.peek(0) != Some('&') || self.peek(1) != Some('&') {
            return Ok(left);
        }
        self.i += 2;
        Ok(Node::Join(Box::new(left), Op::And, Box::new(self.both()?)))
    }

    /// a | b.
    fn pipe(&mut self) -> Res<Node> {
        let left = self.command()?;
        self.blanks();
        if self.peek(0) != Some('|') || self.peek(1) == Some('|') {
            return Ok(left);
        }
        self.i += 1;
        Ok(Node::Join(Box::new(left), Op::Pipe, Box::new(self.pipe()?)))
    }

    /// A redirection, if one is here; `digit`: the handle written before
    /// it (already taken).
    fn io(&mut self, digit: Option<u32>, io: &mut Vec<Io>) -> Res<bool> {
        let Some(c @ ('<' | '>')) = self.peek(0) else { return Ok(false) };
        self.i += 1;
        let handle = digit.unwrap_or((c == '>') as u32);
        let mut to = if c == '<' { To::Read } else { To::Write };
        if c == '>' && self.peek(0) == Some('>') {
            self.i += 1;
            to = To::Append;
        }
        let mut name = String::new();
        if self.peek(0) == Some('&') {
            self.i += 1;
            let Some(d) = self.peek(0).and_then(|d| d.to_digit(10)) else { return self.bad() };
            self.i += 1;
            to = To::Dup(d);
        } else {
            self.blanks();
            name = self.word()?;
            if name.is_empty() {
                return self.bad();
            }
        }
        // The last one for a handle counts; the others' files are not made.
        io.retain(|r| r.handle != handle);
        io.push(Io { handle, to, name });
        Ok(true)
    }

    /// Redirections in front of a command or after a block.
    fn ios(&mut self, io: &mut Vec<Io>) -> Res<()> {
        loop {
            self.blanks();
            let digit = match (self.peek(0), self.peek(1)) {
                (Some(d), Some('<' | '>')) if d.is_ascii_digit() => d.to_digit(10),
                _ => None,
            };
            if digit.is_some() {
                self.i += 1;
            }
            if !self.io(digit, io)? {
                return Ok(());
            }
        }
    }

    /// The text up to the command's end, its redirections taken out.
    fn rest(&mut self, out: &mut String, io: &mut Vec<Io>) -> Res<()> {
        let mut quoted = false;
        // Where a single digit that may be a handle stands.
        let mut digit = None;
        let mut before = out.chars().last().map(blank);
        while self.i < self.s.len() && self.peek(0) != Some('\n') {
            if !quoted && matches!(self.peek(0), Some('<' | '>')) {
                let d = digit.take().and_then(|_| out.pop()).and_then(|d: char| d.to_digit(10));
                self.io(d, io)?;
                before = None;
                // Blanks between two of them are no text.
                let at = self.i;
                self.blanks();
                let next = (self.peek(0), self.peek(1));
                if !(matches!(next, (Some('<' | '>'), _)) || matches!(next, (Some(d), Some('<' | '>')) if d.is_ascii_digit())) {
                    self.i = at;
                }
                continue;
            }
            if !quoted && self.ends() {
                break;
            }
            let c = self.s[self.i];
            digit = (c.is_ascii_digit() && !quoted && before.unwrap_or(true)).then_some(());
            self.take(out, &mut quoted)?;
            before = Some(!quoted && blank(c));
        }
        Ok(())
    }

    fn command(&mut self) -> Res<Node> {
        self.lines();
        self.blanks();
        if self.peek(0) == Some('@') {
            self.i += 1;
            return Ok(Node::Quiet(Box::new(self.command()?)));
        }
        let mut io = Vec::new();
        self.ios(&mut io)?;
        if self.peek(0) == Some('(') {
            self.i += 1;
            self.depth += 1;
            self.lines();
            self.blanks();
            if self.peek(0) == Some(')') {
                return self.bad();
            }
            let inner = self.commands()?;
            self.lines();
            self.blanks();
            if self.peek(0) != Some(')') {
                return self.bad();
            }
            self.i += 1;
            self.depth -= 1;
            self.ios(&mut io)?;
            let open = self.depth > 0;
            return match self.peek(0) {
                None | Some('&' | '|' | '\n') => Ok(Node::Block(Box::new(inner), io)),
                Some(')') if open => Ok(Node::Block(Box::new(inner), io)),
                _ if self.keyword() == "ELSE" => Ok(Node::Block(Box::new(inner), io)),
                _ => self.bad(),
            };
        }
        if self.ends() {
            return self.bad();
        }
        let name = self.word()?;
        match name.to_ascii_uppercase().as_str() {
            "IF" => return self.if_(name),
            "FOR" => return self.for_(name),
            "DETACH" => {
                self.blanks();
                return Ok(Node::Detach(name, Box::new(self.command()?)));
            }
            // All of the line is the remark.
            up if up == "REM" || up.len() > 3 && up.starts_with("REM") && glue(up.as_bytes()[3] as char) => {
                let mut rest = String::new();
                while let Some(c) = self.peek(0).filter(|&c| c != '\n') {
                    rest.push(c);
                    self.i += 1;
                }
                return Ok(Node::Cmd { name, rest, io: Vec::new() });
            }
            _ => {}
        }
        let mut rest = String::new();
        self.rest(&mut rest, &mut io)?;
        Ok(Node::Cmd { name, rest, io })
    }

    fn if_(&mut self, word: String) -> Res<Node> {
        self.blanks();
        let mut not = None;
        if self.keyword() == "NOT" {
            not = Some(self.word()?);
            self.blanks();
            if self.keyword() == "NOT" {
                return self.bad();
            }
        }
        let k = self.keyword();
        let cond = if k == "EXIST" || k == "ERRORLEVEL" {
            let kind = self.word()?;
            self.blanks();
            let what = self.word()?;
            if what.is_empty() {
                return self.bad();
            }
            if k == "EXIST" { Cond::Exist(kind, what) } else { Cond::ErrorLevel(kind, what) }
        } else {
            let a = self.word()?;
            while matches!(self.peek(0), Some(' ' | '\t' | ',' | ';')) {
                self.i += 1;
            }
            if a.is_empty() || self.peek(0) != Some('=') || self.peek(1) != Some('=') {
                return self.bad();
            }
            self.blanks();
            let b = self.word()?;
            if b.is_empty() {
                return self.bad();
            }
            Cond::Same(a, b)
        };
        self.blanks();
        let then = Box::new(self.commands()?);
        self.blanks();
        let other = if self.keyword() == "ELSE" {
            let word = self.word_to_paren();
            Some((word, Box::new(self.commands()?)))
        } else {
            None
        };
        Ok(Node::If { word, not, cond, then, other })
    }

    fn for_(&mut self, word: String) -> Res<Node> {
        self.blanks();
        if self.peek(0) != Some('%') || self.peek(1).is_none_or(|c| blank(c) || c == '%') || !self.peek(2).is_some_and(blank) {
            return self.bad();
        }
        let var = self.s[self.i + 1];
        self.i += 2;
        self.blanks();
        if self.keyword() != "IN" {
            return self.bad();
        }
        let in_ = self.word_to_paren();
        self.blanks();
        if self.peek(0) != Some('(') {
            return self.bad();
        }
        self.i += 1;
        self.depth += 1;
        let mut set = Vec::new();
        loop {
            while self.peek(0).is_some_and(|c| blank(c) || c == '\n') {
                self.i += 1;
            }
            match self.peek(0) {
                Some(')') => break,
                None | Some('&' | '|' | '<' | '>') => return self.bad(),
                _ => set.push(self.word()?),
            }
        }
        self.i += 1;
        self.depth -= 1;
        self.blanks();
        if self.keyword() != "DO" {
            return self.bad();
        }
        let do_ = self.word_to_paren();
        self.blanks();
        let body = Box::new(self.commands()?);
        Ok(Node::For { words: [word, in_, do_], var, set, body })
    }

    /// IN, DO and ELSE may have a ( right behind them.
    fn word_to_paren(&mut self) -> String {
        let mut w = String::new();
        while let Some(c) = self.peek(0).filter(|c| c.is_ascii_alphabetic()) {
            w.push(c);
            self.i += 1;
        }
        w
    }
}

// ---- Showing a command ----

/// How a command is put on the screen; `code`: as text that is parsed
/// again, for a CMD of its own in a pipe.
pub fn show(n: &Node, code: bool) -> String {
    let mut s = String::new();
    write(n, code, &mut s);
    s
}

fn put(t: &str, code: bool, out: &mut String) {
    if !code {
        return out.push_str(t);
    }
    let mut quoted = false;
    for c in t.replace("\r\n", "\n").chars() {
        if c == '"' {
            quoted = !quoted;
        } else if !quoted && matches!(c, '^' | '&' | '|' | '<' | '>' | '(' | ')' | '\n') {
            out.push('^');
        }
        out.push(c);
    }
}

fn write_io(io: &[Io], code: bool, out: &mut String) {
    for r in io {
        out.push((b'0' + r.handle as u8) as char);
        match r.to {
            To::Read => out.push('<'),
            To::Write => out.push('>'),
            To::Append => out.push_str(">>"),
            To::Dup(h) => out.push_str(&alloc::format!(">&{h}")),
        }
        put(&r.name, code, out);
        out.push(' ');
    }
}

fn write(n: &Node, code: bool, out: &mut String) {
    match n {
        Node::Empty => {}
        Node::Cmd { name, rest, io } => {
            if name.eq_ignore_ascii_case("EXTPROC") {
                return;
            }
            if code {
                // (The redirections in front: the text is not changed.)
                write_io(io, code, out);
                put(name, code, out);
                return put(rest, !name.to_ascii_uppercase().starts_with("REM"), out);
            }
            put(name, code, out);
            put(rest, code, out);
            if !rest.is_empty() {
                out.push(' ');
            }
            write_io(io, code, out);
        }
        Node::Quiet(n) => {
            out.push('@');
            write(n, code, out);
        }
        Node::Block(n, io) => {
            out.push('(');
            write(n, code, out);
            if code && !out.ends_with(blank) {
                out.push(' ');
            }
            out.push_str(") ");
            write_io(io, code, out);
        }
        Node::Join(a, op, b) => {
            write(a, code, out);
            out.push_str(match op {
                Op::Always if code => "&",
                Op::And if code => "&&",
                Op::Or if code => "||",
                Op::Pipe if code => "|",
                Op::Always => " & ",
                Op::And => " && ",
                Op::Or => " || ",
                Op::Pipe => " | ",
            });
            write(b, code, out);
        }
        Node::If { word, not, cond, then, other } => {
            out.push_str(word);
            out.push(' ');
            if let Some(n) = not {
                out.push_str(n);
                out.push(' ');
            }
            match cond {
                Cond::Exist(k, w) | Cond::ErrorLevel(k, w) => {
                    out.push_str(k);
                    out.push(' ');
                    put(w, code, out);
                }
                Cond::Same(a, b) => {
                    put(a, code, out);
                    out.push_str(" == ");
                    put(b, code, out);
                }
            }
            out.push(' ');
            write(then, code, out);
            if let Some((word, n)) = other {
                out.push_str(&alloc::format!(" {word} "));
                write(n, code, out);
            }
        }
        Node::For { words, var, set, body } => {
            out.push_str(&alloc::format!("{} %{var} {} (", words[0], words[1]));
            put(&set.join(" "), code, out);
            out.push_str(&alloc::format!(") {} ", words[2]));
            write(body, code, out);
        }
        Node::Detach(word, n) => {
            out.push_str(word);
            out.push(' ');
            write(n, code, out);
        }
    }
}

/// Does it start with @?
fn quiet(n: &Node) -> bool {
    match n {
        Node::Quiet(_) => true,
        Node::Join(a, ..) => quiet(a),
        _ => false,
    }
}

/// ECHO ON: the prompt and the command.
fn echo(sh: &Shell, n: &Node) {
    if sh.echo && !quiet(n) {
        outln("");
        sh.prompt();
        outln(&show(n, false));
    }
}

// ---- Running ----

/// The value of a FOR variable put in.
fn with_value(n: &Node, var: char, v: &str) -> Node {
    let t = |s: &String| {
        let mut out = String::new();
        let mut it = s.chars().peekable();
        while let Some(c) = it.next() {
            if c == '%' && it.peek() == Some(&var) {
                it.next();
                out.push_str(v);
            } else {
                out.push(c);
            }
        }
        out
    };
    let ios = |io: &Vec<Io>| io.iter().map(|r| Io { name: t(&r.name), ..r.clone() }).collect();
    let sub = |n: &Node| Box::new(with_value(n, var, v));
    match n {
        Node::Empty => Node::Empty,
        Node::Cmd { name, rest, io } => Node::Cmd { name: t(name), rest: t(rest), io: ios(io) },
        Node::Quiet(n) => Node::Quiet(sub(n)),
        Node::Block(n, io) => Node::Block(sub(n), ios(io)),
        Node::Join(a, op, b) => Node::Join(sub(a), *op, sub(b)),
        Node::If { word, not, cond, then, other } => {
            let cond = match cond {
                Cond::Exist(k, w) => Cond::Exist(k.clone(), t(w)),
                Cond::ErrorLevel(k, w) => Cond::ErrorLevel(k.clone(), t(w)),
                Cond::Same(a, b) => Cond::Same(t(a), t(b)),
            };
            Node::If { word: word.clone(), not: not.clone(), cond, then: sub(then), other: other.as_ref().map(|(w, n)| (w.clone(), sub(n))) }
        }
        Node::For { words, var: v2, set, body } => {
            // (a FOR inside with the same variable has its own)
            let body = if *v2 == var { body.clone() } else { sub(body) };
            Node::For { words: words.clone(), var: *v2, set: set.iter().map(t).collect(), body }
        }
        Node::Detach(w, n) => Node::Detach(w.clone(), sub(n)),
    }
}

fn redirs(io: &[Io]) -> Vec<Redir> {
    io.iter()
        .map(|r| Redir {
            handle: r.handle,
            target: match r.to {
                To::Dup(h) => Target::Handle(h),
                _ => Target::File { path: r.name.replace('"', ""), append: r.to == To::Append },
            },
        })
        .collect()
}

/// Is the rest of what is being run to be left?
fn left(sh: &Shell) -> bool {
    sh.exit.is_some() || sh.jumped || crate::brk::hit()
}

/// Characters an internal command's name may have directly behind it.
pub fn glue(c: char) -> bool {
    matches!(c, '.' | '/' | '\\' | ':' | '[' | ']' | '+' | '(')
}

/// The internal command a word is, and where its text begins in the word
/// (CD\DIR, DIR/W, ECHO.TEXT; not VER.CMD when there is such a file).
fn internal<'a>(sh: &Shell, name: &'a str) -> Option<(&'a str, &'a str)> {
    if crate::builtin::is_builtin(sh, name) {
        return Some((name, ""));
    }
    let i = name.char_indices().find(|&(_, c)| glue(c))?.0;
    let (cmd, text) = name.split_at(i);
    if !crate::builtin::is_builtin(sh, cmd) || text.starts_with('.') && crate::exec::find_program(sh, name).is_some() {
        return None;
    }
    Some((cmd, text))
}

/// Run a parsed command. The result is whether it succeeded (0) for &&
/// and ||, and what CMD /C returns: not always what ERRORLEVEL becomes,
/// which many commands leave alone. `tail`: nothing of the line or of a
/// redirection is left to do after it.
pub fn exec(sh: &mut Shell, n: &Node, tail: bool) -> u32 {
    match n {
        Node::Empty => 0,
        Node::Quiet(n) => exec(sh, n, tail),
        Node::Block(n, io) if io.is_empty() => exec(sh, n, tail),
        Node::Block(n, io) => {
            let mut rc = 1;
            crate::exec::redirected(sh, &redirs(io), |sh| rc = exec(sh, n, false));
            rc
        }
        Node::Join(_, Op::Pipe, _) => {
            let mut stages = Vec::new();
            let mut n = n;
            while let Node::Join(a, Op::Pipe, b) = n {
                stages.push(a.as_ref());
                n = b;
            }
            stages.push(n);
            pipe(sh, &stages)
        }
        Node::Join(a, op, b) => {
            let rc = exec(sh, a, false);
            if left(sh) || *op == Op::And && rc != 0 || *op == Op::Or && rc == 0 {
                return rc;
            }
            exec(sh, b, tail)
        }
        Node::If { not, cond, then, other, .. } => {
            let yes = match cond {
                Cond::Same(a, b) => a == b,
                Cond::Exist(_, f) => {
                    let f = f.replace('"', "");
                    if has_wildcards(&f) { find(&f, 0).is_ok() } else { exists(&f) }
                }
                Cond::ErrorLevel(_, n) => {
                    let Ok(n) = n.parse::<u16>() else {
                        sys_error_ins(1079, &[n]);
                        return 1;
                    };
                    // (a code is a signed 16-bit number)
                    sh.rc as i16 as i32 >= n as i32
                }
            };
            if yes != not.is_some() {
                exec(sh, then, tail)
            } else if let Some((_, n)) = other {
                exec(sh, n, tail)
            } else {
                0
            }
        }
        Node::For { var, set, body, .. } => {
            let mut rc = 0;
            for w in set {
                let found;
                let items = if has_wildcards(w) {
                    let (q, w) = (w.contains('"'), w.replace('"', ""));
                    let (dir, _) = split_path(&w);
                    found = find(&w, 0).unwrap_or_default().into_iter().map(|f| if q { alloc::format!("\"{dir}{}\"", f.name) } else { alloc::format!("{dir}{}", f.name) }).collect();
                    found
                } else {
                    alloc::vec![w.clone()]
                };
                for item in items {
                    let body = with_value(body, *var, &item);
                    echo(sh, &body);
                    rc = exec(sh, &body, false);
                    if left(sh) {
                        return rc;
                    }
                }
            }
            rc
        }
        Node::Detach(_, n) => detach(sh, n),
        Node::Cmd { name, rest, io } => {
            let io = redirs(io);
            let tail = tail && io.is_empty();
            let mut rc = 1;
            crate::exec::redirected(sh, &io, |sh| rc = simple(sh, name, rest, tail));
            rc
        }
    }
}

/// Run a command without redirections.
pub fn simple(sh: &mut Shell, name: &str, rest: &str, tail: bool) -> u32 {
    let Some((cmd, text)) = internal(sh, name) else {
        return crate::exec::program(sh, name, rest, tail);
    };
    let glued = !text.is_empty();
    let args = if glued { alloc::format!("{text}{rest}") } else { rest.strip_prefix(blank).unwrap_or(rest).to_string() };
    let s = Simple { name: cmd.to_string(), args, redirs: Vec::new(), glued };
    let rc = crate::builtin::run(sh, &s).unwrap_or(1);
    // ERRORLEVEL is the last program's code, or an internal command's that
    // sets it: those that only show or steer leave it as it was.
    let up = cmd.to_ascii_uppercase();
    let keeps = match up.as_str() {
        "ECHO" | "REM" | "SHIFT" | "PAUSE" | "SETLOCAL" | "ENDLOCAL" | "KEYS" | "EXTPROC" | "CALL" | "EXIT" => true,
        "GOTO" | "VER" => (rc != 0) == (up == "VER"),
        _ => up.ends_with(':'),
    };
    if !keeps {
        sh.rc = rc;
    }
    rc
}

/// CALL file args | command args.
pub fn call(sh: &mut Shell, args: &str) -> u32 {
    // The line's values are put in again.
    let line = if sh.batch.is_empty() { args.to_string() } else { sh.expand(args) };
    let line = line.trim_start_matches(blank);
    let mut quoted = false;
    let end = line.find(|c| {
        quoted ^= c == '"';
        !quoted && blank(c)
    });
    let (name, rest) = line.split_at(end.unwrap_or(line.len()));
    // (OS/2's CMD has no subroutines in a batch file.)
    if name.is_empty() || name.starts_with(':') {
        sh.rc = 0;
        return 0;
    }
    if matches!(name.to_ascii_uppercase().as_str(), "IF" | "FOR" | "DETACH") {
        return match parse(line, true) {
            Ok(n) => exec(sh, &n, false),
            Err(b) => {
                complain(&b);
                1
            }
        };
    }
    let batch = internal(sh, name).is_none() && crate::exec::find_program(sh, &name.replace('"', "")).is_some_and(|p| crate::batch::is_batch(sh, &p));
    let before = sh.called;
    sh.called = true;
    let rc = simple(sh, name, rest, false);
    sh.called = before;
    // A batch file's commands have set ERRORLEVEL, or not.
    if batch {
        return sh.rc;
    }
    sh.rc = rc;
    rc
}

/// Start one command of a pipe with its standard handles: a program as it
/// is, anything else in a CMD of its own. Its process; Err: its code.
fn stage(sh: &mut Shell, n: &Node) -> Result<Option<u32>, u32> {
    let mut n = n;
    while let Node::Quiet(x) = n {
        n = x;
    }
    if let Node::Cmd { name, rest, io } = n {
        let is_program = internal(sh, name).is_none() && !crate::exec::find_program(sh, &name.replace('"', "")).is_some_and(|p| crate::batch::is_batch(sh, &p));
        if is_program {
            let mut r = Err(1);
            crate::exec::redirected(sh, &redirs(io), |sh| r = crate::exec::start(sh, name, rest, os2::EXEC_ASYNCRESULT));
            return r;
        }
    }
    let text = alloc::format!("/|{}{}", sh.echo as u8, show(n, true));
    crate::exec::start_self(sh, &text, os2::EXEC_ASYNCRESULT).map(Some)
}

fn pipe(sh: &mut Shell, stages: &[&Node]) -> u32 {
    let mut pids = Vec::new();
    let mut codes = alloc::vec![0u32; stages.len()];
    let mut failed = 0;
    let mut input: Option<u32> = None;
    for (i, n) in stages.iter().enumerate() {
        let mut io = Vec::new();
        let mut out = None;
        if let Some(h) = input {
            io.push(Redir { handle: 0, target: Target::Handle(h) });
        }
        if i + 1 < stages.len() {
            let (mut r, mut w) = (0, 0);
            unsafe {
                os2::DosCreatePipe(&mut r, &mut w, 4096);
                // Only the redirected standard handles may reach the programs.
                os2::DosSetFHState(r, os2::OPEN_FLAGS_NOINHERIT);
                os2::DosSetFHState(w, os2::OPEN_FLAGS_NOINHERIT);
            }
            io.push(Redir { handle: 1, target: Target::Handle(w) });
            out = Some((r, w));
        }
        crate::exec::redirected(sh, &io, |sh| match stage(sh, n) {
            Ok(Some(pid)) => pids.push((i, pid)),
            Ok(None) => {}
            Err(rc) => failed = rc,
        });
        if let Some(h) = input.take() {
            unsafe { os2::DosClose(h) };
        }
        if let Some((r, w)) = out {
            unsafe { os2::DosClose(w) };
            input = Some(r);
        }
    }
    // The last one first: Ctrl+C goes to it, and then the others (which
    // may wait for anything) end as well.
    for (i, pid) in pids.into_iter().rev() {
        let (how, code) = crate::brk::wait(pid);
        crate::exec::ended(how);
        codes[i] = code;
    }
    // (One that could not be started counts, wherever it is.)
    sh.rc = if failed != 0 { failed } else { *codes.last().unwrap_or(&0) };
    sh.rc
}

fn detach(sh: &mut Shell, n: &Node) -> u32 {
    let start = |sh: &mut Shell| -> Result<Option<u32>, u32> {
        if let Node::Cmd { name, rest, io } = n {
            let batch = crate::exec::find_program(sh, &name.replace('"', "")).is_some_and(|p| crate::batch::is_batch(sh, &p));
            if internal(sh, name).is_none() && !batch {
                let mut r = Err(1);
                crate::exec::redirected(sh, &redirs(io), |sh| r = crate::exec::start(sh, name, rest, os2::EXEC_BACKGROUND));
                return r;
            }
        }
        let text = alloc::format!("/|{}{}", sh.echo as u8, show(n, true));
        crate::exec::start_self(sh, &text, os2::EXEC_BACKGROUND).map(Some)
    };
    sh.rc = match start(sh) {
        Ok(Some(pid)) => {
            show_msg(1082, &[&pid.to_string()], &alloc::format!("The process ID (PID) is {pid}."));
            0
        }
        Ok(None) => 0,
        Err(rc) => rc,
    };
    sh.rc
}

fn complain(b: &Bad) {
    match b {
        Bad::Unexpected(t) => sys_error_ins(1079, &[t]),
        _ => sys_error(1003),
    };
}

/// Run a line that is not a batch file's: typed, CMD /C's or a REXX
/// program's. `ask` gets more text when a block is open.
pub fn run_typed(sh: &mut Shell, line: &str, ask: Option<fn() -> Option<String>>) -> u32 {
    let mut text = sh.expand(line);
    sh.jumped = false;
    loop {
        match parse(&text, ask.is_none()) {
            Ok(n) => {
                let rc = exec(sh, &n, true);
                sh.jumped = false;
                return rc;
            }
            Err(Bad::More) => {
                let Some(more) = ask.and_then(|f| f()) else { return 1 };
                text.push('\n');
                text.push_str(&sh.expand(&more));
            }
            Err(b) => {
                complain(&b);
                sh.bad = true;
                return 1;
            }
        }
    }
}

/// Run a command another CMD gave a CMD of its own, as it is.
pub fn run_text(sh: &mut Shell, text: &str) -> u32 {
    match parse(text, true) {
        Ok(n) => exec(sh, &n, false),
        Err(b) => {
            complain(&b);
            1
        }
    }
}

/// Run the next command of the innermost batch file, over as many lines
/// as it takes.
pub fn run_batch_line(sh: &mut Shell) -> u32 {
    let mut text = String::new();
    let mut first = true;
    sh.jumped = false;
    loop {
        let Some(b) = sh.batch.last_mut() else { return 0 };
        let Some(line) = b.lines.get(b.pc).cloned() else { return 0 };
        b.pc += 1;
        let last = b.pc >= b.lines.len();
        let mut line = line.as_str();
        if first {
            let t = line.trim_start_matches(blank);
            if t.is_empty() {
                return sh.status;
            }
            if t.starts_with(':') {
                // A label; what follows after & is run.
                match t.find('&').filter(|&i| !t.starts_with("::") && !t[..i].contains(['|', '<', '>', '"', '^'])) {
                    Some(i) => line = &t[i..],
                    None => return sh.status,
                }
                let label = sh.expand(line);
                let rest = label.trim_start_matches('&');
                let Ok(n) = parse(rest, true) else { return sh.status };
                let n = Node::Join(Box::new(Node::Empty), Op::Always, Box::new(n));
                echo(sh, &n);
                return exec(sh, &n, true);
            }
        } else {
            text.push('\n');
        }
        first = false;
        text.push_str(&sh.expand(line));
        match parse(&text, last) {
            Ok(n) => {
                echo(sh, &n);
                return exec(sh, &n, true);
            }
            Err(Bad::More) => {}
            Err(b) => {
                if sh.echo && !text.trim_start().starts_with('@') {
                    outln("");
                    sh.prompt();
                    outln(&text.replace('\n', "\r\n"));
                    outln("");
                }
                complain(&b);
                // The batch file ends, and those that called it.
                sh.failed = true;
                crate::batch::abort(sh);
                sh.jumped = true;
                return 255;
            }
        }
    }
}
