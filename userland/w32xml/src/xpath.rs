//! selectNodes and selectSingleNode: XPath 1.0 (location paths with the
//! usual axes, predicates, the core functions, unions, comparisons and
//! arithmetic). A name test with a prefix that SelectionNamespaces
//! declares matches by namespace URI and local name; otherwise names are
//! compared as written, as MSXML's XSL patterns do.

use alloc::boxed::Box;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use crate::dom::*;

#[derive(Clone, Debug, PartialEq)]
enum Tok {
    Slash,
    Slash2,
    Dot,
    Dot2,
    At,
    Star,
    LParen,
    RParen,
    LBrack,
    RBrack,
    Comma,
    Bar,
    Op(&'static str),
    Name(String),
    Axis(String),
    Lit(String),
    Num(f64),
    Var(String),
}

fn lex(s: &str) -> Result<Vec<Tok>, ()> {
    let c: Vec<char> = s.chars().collect();
    let mut i = 0;
    let mut out = Vec::new();
    while i < c.len() {
        let ch = c[i];
        if is_space(ch) {
            i += 1;
            continue;
        }
        let next = c.get(i + 1).copied();
        let t = match ch {
            '/' if next == Some('/') => {
                i += 1;
                Tok::Slash2
            }
            '/' => Tok::Slash,
            '.' if next == Some('.') => {
                i += 1;
                Tok::Dot2
            }
            '.' if !next.is_some_and(|n| n.is_ascii_digit()) => Tok::Dot,
            '$' => {
                let st = i + 1;
                let mut k = st;
                while k < c.len() && (c[k].is_alphanumeric() || matches!(c[k], '_' | '-' | '.' | ':')) {
                    k += 1;
                }
                if k == st {
                    return Err(());
                }
                i = k;
                out.push(Tok::Var(c[st..k].iter().collect()));
                continue;
            }
            '@' => Tok::At,
            '(' => Tok::LParen,
            ')' => Tok::RParen,
            '[' => Tok::LBrack,
            ']' => Tok::RBrack,
            ',' => Tok::Comma,
            '|' => Tok::Bar,
            '=' => Tok::Op("="),
            '!' if next == Some('=') => {
                i += 1;
                Tok::Op("!=")
            }
            '<' if next == Some('=') => {
                i += 1;
                Tok::Op("<=")
            }
            '>' if next == Some('=') => {
                i += 1;
                Tok::Op(">=")
            }
            '<' => Tok::Op("<"),
            '>' => Tok::Op(">"),
            '+' => Tok::Op("+"),
            '-' => Tok::Op("-"),
            '*' => {
                // A multiplication after an operand, else a name test.
                let operand = matches!(out.last(), Some(Tok::Name(_) | Tok::Lit(_) | Tok::Num(_) | Tok::Var(_) | Tok::RParen | Tok::RBrack | Tok::Dot | Tok::Dot2 | Tok::Star));
                if operand { Tok::Op("*") } else { Tok::Star }
            }
            '"' | '\'' => {
                let st = i + 1;
                let mut k = st;
                while k < c.len() && c[k] != ch {
                    k += 1;
                }
                if k >= c.len() {
                    return Err(());
                }
                i = k;
                Tok::Lit(c[st..k].iter().collect())
            }
            d if d.is_ascii_digit() || d == '.' => {
                let st = i;
                while i < c.len() && (c[i].is_ascii_digit() || c[i] == '.') {
                    i += 1;
                }
                let n: String = c[st..i].iter().collect();
                out.push(Tok::Num(n.parse().map_err(|_| ())?));
                continue;
            }
            a if a.is_alphabetic() || a == '_' => {
                let st = i;
                while i < c.len() && (c[i].is_alphanumeric() || matches!(c[i], '_' | '-' | '.')) {
                    i += 1;
                }
                // prefix:name or prefix:*
                if i + 1 < c.len() && c[i] == ':' && c[i + 1] != ':' {
                    i += 1;
                    if c[i] == '*' {
                        i += 1;
                    } else {
                        while i < c.len() && (c[i].is_alphanumeric() || matches!(c[i], '_' | '-' | '.')) {
                            i += 1;
                        }
                    }
                }
                let name: String = c[st..i].iter().collect();
                // An axis?
                let mut k = i;
                while k < c.len() && is_space(c[k]) {
                    k += 1;
                }
                if k + 1 < c.len() && c[k] == ':' && c[k + 1] == ':' {
                    i = k + 2;
                    out.push(Tok::Axis(name));
                    continue;
                }
                // and, or, div, mod after an operand are operators.
                let operand = matches!(out.last(), Some(Tok::Name(_) | Tok::Lit(_) | Tok::Num(_) | Tok::Var(_) | Tok::RParen | Tok::RBrack | Tok::Dot | Tok::Dot2 | Tok::Star));
                if operand && matches!(name.as_str(), "and" | "or" | "div" | "mod") {
                    out.push(Tok::Op(match name.as_str() {
                        "and" => "and",
                        "or" => "or",
                        "div" => "div",
                        _ => "mod",
                    }));
                } else {
                    out.push(Tok::Name(name));
                }
                continue;
            }
            _ => return Err(()),
        };
        out.push(t);
        i += 1;
    }
    Ok(out)
}

#[derive(Clone, Debug)]
pub enum Test {
    Name(String),
    Any,
    PrefixAny(String),
    Node,
    Text,
    Comment,
    Pi(Option<String>),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Axis {
    Child,
    Desc,
    DescSelf,
    SelfAx,
    Parent,
    Anc,
    AncSelf,
    Attr,
    FollSib,
    PrecSib,
    Foll,
    Prec,
}

#[derive(Clone, Debug)]
pub struct Step {
    axis: Axis,
    test: Test,
    preds: Vec<Expr>,
}

#[derive(Clone, Debug)]
pub enum Expr {
    Root,
    Path(Box<Expr>, Vec<Step>),
    Filter(Box<Expr>, Vec<Expr>),
    Bin(&'static str, Box<Expr>, Box<Expr>),
    Neg(Box<Expr>),
    Union(Box<Expr>, Box<Expr>),
    Lit(String),
    Num(f64),
    Call(String, Vec<Expr>),
    Ctx,
    Var(String),
}

struct Parser {
    t: Vec<Tok>,
    i: usize,
}

type PR<T> = Result<T, ()>;

impl Parser {
    fn peek(&self) -> Option<&Tok> {
        self.t.get(self.i)
    }
    fn next(&mut self) -> Option<Tok> {
        let t = self.t.get(self.i).cloned();
        self.i += 1;
        t
    }
    fn eat(&mut self, t: &Tok) -> bool {
        if self.peek() == Some(t) {
            self.i += 1;
            true
        } else {
            false
        }
    }
    fn op(&self) -> Option<&'static str> {
        match self.peek() {
            Some(Tok::Op(o)) => Some(o),
            _ => None,
        }
    }

    fn expr(&mut self) -> PR<Expr> {
        self.binary(0)
    }

    fn binary(&mut self, level: usize) -> PR<Expr> {
        const LEVELS: [&[&str]; 6] = [&["or"], &["and"], &["=", "!="], &["<", "<=", ">", ">="], &["+", "-"], &["*", "div", "mod"]];
        if level == LEVELS.len() {
            return self.unary();
        }
        let mut l = self.binary(level + 1)?;
        while let Some(o) = self.op() {
            if !LEVELS[level].contains(&o) {
                break;
            }
            self.i += 1;
            let r = self.binary(level + 1)?;
            l = Expr::Bin(o, Box::new(l), Box::new(r));
        }
        Ok(l)
    }

    fn unary(&mut self) -> PR<Expr> {
        if self.op() == Some("-") {
            self.i += 1;
            return Ok(Expr::Neg(Box::new(self.unary()?)));
        }
        let mut l = self.path()?;
        while self.eat(&Tok::Bar) {
            let r = self.path()?;
            l = Expr::Union(Box::new(l), Box::new(r));
        }
        Ok(l)
    }

    fn path(&mut self) -> PR<Expr> {
        match self.peek() {
            Some(Tok::Slash) => {
                self.i += 1;
                if self.starts_step() {
                    let steps = self.steps()?;
                    Ok(Expr::Path(Box::new(Expr::Root), steps))
                } else {
                    Ok(Expr::Root)
                }
            }
            Some(Tok::Slash2) => {
                self.i += 1;
                let mut steps = alloc::vec![Step { axis: Axis::DescSelf, test: Test::Node, preds: Vec::new() }];
                steps.extend(self.steps()?);
                Ok(Expr::Path(Box::new(Expr::Root), steps))
            }
            Some(Tok::Lit(_)) | Some(Tok::Num(_)) | Some(Tok::LParen) | Some(Tok::Var(_)) => self.filter(),
            Some(Tok::Name(n)) if self.t.get(self.i + 1) == Some(&Tok::LParen) && !matches!(n.as_str(), "node" | "text" | "comment" | "processing-instruction") => self.filter(),
            _ => {
                let steps = self.steps()?;
                Ok(Expr::Path(Box::new(Expr::Ctx), steps))
            }
        }
    }

    fn filter(&mut self) -> PR<Expr> {
        let prim = match self.next() {
            Some(Tok::Lit(s)) => Expr::Lit(s),
            Some(Tok::Var(v)) => Expr::Var(v),
            Some(Tok::Num(n)) => Expr::Num(n),
            Some(Tok::LParen) => {
                let e = self.expr()?;
                if !self.eat(&Tok::RParen) {
                    return Err(());
                }
                e
            }
            Some(Tok::Name(f)) => {
                self.i += 1; // (
                let mut args = Vec::new();
                if !self.eat(&Tok::RParen) {
                    loop {
                        args.push(self.expr()?);
                        if self.eat(&Tok::RParen) {
                            break;
                        }
                        if !self.eat(&Tok::Comma) {
                            return Err(());
                        }
                    }
                }
                Expr::Call(f, args)
            }
            _ => return Err(()),
        };
        let mut preds = Vec::new();
        while self.eat(&Tok::LBrack) {
            preds.push(self.expr()?);
            if !self.eat(&Tok::RBrack) {
                return Err(());
            }
        }
        let mut e = if preds.is_empty() { prim } else { Expr::Filter(Box::new(prim), preds) };
        match self.peek() {
            Some(Tok::Slash) => {
                self.i += 1;
                e = Expr::Path(Box::new(e), self.steps()?);
            }
            Some(Tok::Slash2) => {
                self.i += 1;
                let mut steps = alloc::vec![Step { axis: Axis::DescSelf, test: Test::Node, preds: Vec::new() }];
                steps.extend(self.steps()?);
                e = Expr::Path(Box::new(e), steps);
            }
            _ => {}
        }
        Ok(e)
    }

    fn starts_step(&self) -> bool {
        matches!(self.peek(), Some(Tok::Name(_) | Tok::Star | Tok::At | Tok::Dot | Tok::Dot2 | Tok::Axis(_)))
    }

    fn steps(&mut self) -> PR<Vec<Step>> {
        let mut v = alloc::vec![self.step()?];
        loop {
            match self.peek() {
                Some(Tok::Slash) => {
                    self.i += 1;
                    v.push(self.step()?);
                }
                Some(Tok::Slash2) => {
                    self.i += 1;
                    v.push(Step { axis: Axis::DescSelf, test: Test::Node, preds: Vec::new() });
                    v.push(self.step()?);
                }
                _ => return Ok(v),
            }
        }
    }

    fn step(&mut self) -> PR<Step> {
        if self.eat(&Tok::Dot) {
            return Ok(Step { axis: Axis::SelfAx, test: Test::Node, preds: Vec::new() });
        }
        if self.eat(&Tok::Dot2) {
            return Ok(Step { axis: Axis::Parent, test: Test::Node, preds: Vec::new() });
        }
        let mut axis = Axis::Child;
        if self.eat(&Tok::At) {
            axis = Axis::Attr;
        } else if let Some(Tok::Axis(a)) = self.peek().cloned() {
            self.i += 1;
            axis = match a.as_str() {
                "child" => Axis::Child,
                "descendant" => Axis::Desc,
                "descendant-or-self" => Axis::DescSelf,
                "self" => Axis::SelfAx,
                "parent" => Axis::Parent,
                "ancestor" => Axis::Anc,
                "ancestor-or-self" => Axis::AncSelf,
                "attribute" => Axis::Attr,
                "following-sibling" => Axis::FollSib,
                "preceding-sibling" => Axis::PrecSib,
                "following" => Axis::Foll,
                "preceding" => Axis::Prec,
                _ => return Err(()),
            };
        }
        let test = match self.next() {
            Some(Tok::Star) => Test::Any,
            Some(Tok::Name(n)) => {
                if self.peek() == Some(&Tok::LParen) && matches!(n.as_str(), "node" | "text" | "comment" | "processing-instruction") {
                    self.i += 1;
                    let mut lit = None;
                    if let Some(Tok::Lit(l)) = self.peek().cloned() {
                        self.i += 1;
                        lit = Some(l);
                    }
                    if !self.eat(&Tok::RParen) {
                        return Err(());
                    }
                    match n.as_str() {
                        "node" => Test::Node,
                        "text" => Test::Text,
                        "comment" => Test::Comment,
                        _ => Test::Pi(lit),
                    }
                } else if let Some(p) = n.strip_suffix(":*") {
                    Test::PrefixAny(p.into())
                } else {
                    Test::Name(n)
                }
            }
            _ => return Err(()),
        };
        let mut preds = Vec::new();
        while self.eat(&Tok::LBrack) {
            preds.push(self.expr()?);
            if !self.eat(&Tok::RBrack) {
                return Err(());
            }
        }
        Ok(Step { axis, test, preds })
    }
}

#[derive(Clone, Debug)]
pub enum Val {
    Nodes(Vec<usize>),
    Str(String),
    Num(f64),
    Bool(bool),
    /// A result tree fragment (XSLT): the environment's.
    Rtf(usize),
}

/// What XSLT adds: variables, its functions, result tree fragments.
pub trait Env {
    fn var(&self, name: &str) -> Option<Val>;
    /// None: not a function of the environment's.
    fn func(&self, name: &str, args: &[Val], ctx: usize) -> Option<Result<Val, ()>>;
    fn rtf_text(&self, id: usize) -> String;
}

struct Ev<'a> {
    d: &'a Doc,
    ns: &'a [(String, String)],
    root: usize,
    env: Option<&'a dyn Env>,
}

fn fmt_num(n: f64) -> String {
    if n.is_nan() {
        return "NaN".into();
    }
    if n == (n as i64) as f64 && n.abs() < 1e15 {
        return format!("{}", n as i64);
    }
    n.to_string()
}

fn floor(x: f64) -> f64 {
    if x.is_nan() || x.abs() >= 1e15 {
        return x;
    }
    let t = x as i64 as f64;
    if t > x { t - 1.0 } else { t }
}

fn str_num(s: &str) -> f64 {
    let t = s.trim();
    if t.is_empty() {
        return f64::NAN;
    }
    t.parse().unwrap_or(f64::NAN)
}

impl Ev<'_> {
    fn string_of(&self, n: usize) -> String {
        self.d.text(n)
    }

    fn to_str(&self, v: &Val) -> String {
        match v {
            Val::Nodes(ns) => ns.first().map(|&n| self.string_of(n)).unwrap_or_default(),
            Val::Str(s) => s.clone(),
            Val::Num(n) => fmt_num(*n),
            Val::Bool(b) => if *b { "true" } else { "false" }.into(),
            Val::Rtf(i) => self.env.map(|e| e.rtf_text(*i)).unwrap_or_default(),
        }
    }

    fn to_num(&self, v: &Val) -> f64 {
        match v {
            Val::Num(n) => *n,
            Val::Bool(b) => *b as i32 as f64,
            _ => str_num(&self.to_str(v)),
        }
    }

    fn to_bool(&self, v: &Val) -> bool {
        match v {
            Val::Nodes(n) => !n.is_empty(),
            Val::Str(s) => !s.is_empty(),
            Val::Num(n) => *n != 0.0 && !n.is_nan(),
            Val::Bool(b) => *b,
            Val::Rtf(_) => true,
        }
    }

    fn matches(&self, n: usize, test: &Test, axis: Axis) -> bool {
        let nd = &self.d.nodes[n];
        let principal = if axis == Axis::Attr { ATTRIBUTE } else { ELEMENT };
        match test {
            Test::Node => true,
            Test::Text => nd.kind == TEXT || nd.kind == CDATA,
            Test::Comment => nd.kind == COMMENT,
            Test::Pi(t) => nd.kind == PI && t.as_ref().is_none_or(|t| *t == nd.name),
            Test::Any => nd.kind == principal,
            Test::PrefixAny(p) => {
                nd.kind == principal
                    && match self.ns.iter().find(|(px, _)| px == p) {
                        Some((_, uri)) => nd.ns == *uri,
                        None => self.d.prefix(n) == p,
                    }
            }
            Test::Name(name) => {
                if nd.kind != principal {
                    return false;
                }
                if let Some(i) = name.find(':') {
                    if let Some((_, uri)) = self.ns.iter().find(|(px, _)| *px == name[..i]) {
                        return nd.ns == *uri && self.d.base_name(n) == name[i + 1..];
                    }
                }
                nd.name == *name
            }
        }
    }

    fn axis(&self, n: usize, axis: Axis, out: &mut Vec<usize>) {
        let d = self.d;
        match axis {
            Axis::Child => out.extend(d.nodes[n].children.iter().copied()),
            Axis::Attr => {
                if d.nodes[n].kind == ELEMENT {
                    out.extend(d.nodes[n].attrs.iter().copied().filter(|&a| d.nodes[a].name != "xmlns" && !d.nodes[a].name.starts_with("xmlns:")));
                }
            }
            Axis::SelfAx => out.push(n),
            Axis::Parent => {
                let p = d.nodes[n].parent;
                if p != NONE {
                    out.push(p);
                }
            }
            Axis::Anc | Axis::AncSelf => {
                let mut p = if axis == Axis::AncSelf { n } else { d.nodes[n].parent };
                while p != NONE {
                    out.push(p);
                    p = d.nodes[p].parent;
                }
            }
            Axis::Desc | Axis::DescSelf => {
                if axis == Axis::DescSelf {
                    out.push(n);
                }
                let mut stack: Vec<usize> = d.nodes[n].children.iter().rev().copied().collect();
                while let Some(x) = stack.pop() {
                    out.push(x);
                    stack.extend(d.nodes[x].children.iter().rev().copied());
                }
            }
            Axis::FollSib | Axis::PrecSib => {
                let p = d.nodes[n].parent;
                if p == NONE || d.nodes[n].kind == ATTRIBUTE {
                    return;
                }
                let kids = &d.nodes[p].children;
                let i = kids.iter().position(|&c| c == n).unwrap_or(0);
                if axis == Axis::FollSib {
                    out.extend(kids[i + 1..].iter().copied());
                } else {
                    out.extend(kids[..i].iter().rev().copied());
                }
            }
            Axis::Foll | Axis::Prec => {
                // Everything after (before) it in document order, less
                // its descendants (ancestors).
                let mut all = Vec::new();
                self.axis(self.root, Axis::DescSelf, &mut all);
                let key = d.order_key(n);
                for x in all {
                    let k = d.order_key(x);
                    if axis == Axis::Foll {
                        if k > key && !k.starts_with(&key) {
                            out.push(x);
                        }
                    } else if k < key && !key.starts_with(&k) {
                        out.push(x);
                    }
                }
                if axis == Axis::Prec {
                    out.reverse();
                }
            }
        }
    }

    fn step(&self, input: &[usize], st: &Step) -> PR<Vec<usize>> {
        let mut result = Vec::new();
        for &n in input {
            let mut cand = Vec::new();
            self.axis(n, st.axis, &mut cand);
            cand.retain(|&c| self.matches(c, &st.test, st.axis));
            for p in &st.preds {
                let size = cand.len();
                let mut kept = Vec::new();
                for (k, &c) in cand.iter().enumerate() {
                    let v = self.eval(p, c, k + 1, size)?;
                    let keep = match v {
                        Val::Num(x) => x == (k + 1) as f64,
                        other => self.to_bool(&other),
                    };
                    if keep {
                        kept.push(c);
                    }
                }
                cand = kept;
            }
            result.extend(cand);
        }
        if input.len() > 1 || matches!(st.axis, Axis::Parent | Axis::Anc | Axis::AncSelf | Axis::PrecSib | Axis::Prec) {
            self.d.sort_unique(&mut result);
        }
        Ok(result)
    }

    fn compare(&self, op: &str, a: &Val, b: &Val) -> bool {
        let cmp_ord = |x: f64, y: f64| match op {
            "<" => x < y,
            "<=" => x <= y,
            ">" => x > y,
            ">=" => x >= y,
            "=" => x == y,
            _ => x != y,
        };
        match (a, b) {
            (Val::Nodes(x), Val::Nodes(y)) => x.iter().any(|&p| y.iter().any(|&q| self.compare(op, &Val::Str(self.string_of(p)), &Val::Str(self.string_of(q))))),
            (Val::Rtf(_), _) => self.compare(op, &Val::Str(self.to_str(a)), b),
            (_, Val::Rtf(_)) => self.compare(op, a, &Val::Str(self.to_str(b))),
            (Val::Nodes(x), other) | (other, Val::Nodes(x)) => {
                let swapped = matches!(a, Val::Nodes(_)).then_some(false).unwrap_or(true);
                x.iter().any(|&p| {
                    let pv = match other {
                        Val::Num(_) => Val::Num(str_num(&self.string_of(p))),
                        Val::Bool(_) => Val::Bool(true),
                        _ => Val::Str(self.string_of(p)),
                    };
                    if swapped { self.compare(op, other, &pv) } else { self.compare(op, &pv, other) }
                })
            }
            _ => {
                if op == "=" || op == "!=" {
                    let eq = match (a, b) {
                        (Val::Bool(_), _) | (_, Val::Bool(_)) => self.to_bool(a) == self.to_bool(b),
                        (Val::Num(_), _) | (_, Val::Num(_)) => self.to_num(a) == self.to_num(b),
                        _ => self.to_str(a) == self.to_str(b),
                    };
                    if op == "=" { eq } else { !eq }
                } else {
                    cmp_ord(self.to_num(a), self.to_num(b))
                }
            }
        }
    }

    fn eval(&self, e: &Expr, ctx: usize, pos: usize, size: usize) -> PR<Val> {
        Ok(match e {
            Expr::Root => {
                let mut r = ctx;
                while self.d.nodes[r].parent != NONE {
                    r = self.d.nodes[r].parent;
                }
                Val::Nodes(alloc::vec![r])
            }
            Expr::Ctx => Val::Nodes(alloc::vec![ctx]),
            Expr::Var(name) => self.env.and_then(|e| e.var(name)).ok_or(())?,
            Expr::Path(base, steps) => {
                let Val::Nodes(mut set) = self.eval(base, ctx, pos, size)? else { return Err(()) };
                for st in steps {
                    set = self.step(&set, st)?;
                }
                Val::Nodes(set)
            }
            Expr::Filter(base, preds) => {
                let Val::Nodes(mut set) = self.eval(base, ctx, pos, size)? else { return Err(()) };
                for p in preds {
                    let sz = set.len();
                    let mut kept = Vec::new();
                    for (k, &c) in set.iter().enumerate() {
                        let keep = match self.eval(p, c, k + 1, sz)? {
                            Val::Num(x) => x == (k + 1) as f64,
                            v => self.to_bool(&v),
                        };
                        if keep {
                            kept.push(c);
                        }
                    }
                    set = kept;
                }
                Val::Nodes(set)
            }
            Expr::Union(a, b) => {
                let (Val::Nodes(mut x), Val::Nodes(y)) = (self.eval(a, ctx, pos, size)?, self.eval(b, ctx, pos, size)?) else { return Err(()) };
                x.extend(y);
                self.d.sort_unique(&mut x);
                Val::Nodes(x)
            }
            Expr::Neg(a) => Val::Num(-self.to_num(&self.eval(a, ctx, pos, size)?)),
            Expr::Lit(s) => Val::Str(s.clone()),
            Expr::Num(n) => Val::Num(*n),
            Expr::Bin(op, a, b) => {
                if *op == "or" {
                    return Ok(Val::Bool(self.to_bool(&self.eval(a, ctx, pos, size)?) || self.to_bool(&self.eval(b, ctx, pos, size)?)));
                }
                if *op == "and" {
                    return Ok(Val::Bool(self.to_bool(&self.eval(a, ctx, pos, size)?) && self.to_bool(&self.eval(b, ctx, pos, size)?)));
                }
                let x = self.eval(a, ctx, pos, size)?;
                let y = self.eval(b, ctx, pos, size)?;
                match *op {
                    "+" => Val::Num(self.to_num(&x) + self.to_num(&y)),
                    "-" => Val::Num(self.to_num(&x) - self.to_num(&y)),
                    "*" => Val::Num(self.to_num(&x) * self.to_num(&y)),
                    "div" => Val::Num(self.to_num(&x) / self.to_num(&y)),
                    "mod" => Val::Num(self.to_num(&x) % self.to_num(&y)),
                    o => Val::Bool(self.compare(o, &x, &y)),
                }
            }
            Expr::Call(f, args) => self.call(f, args, ctx, pos, size)?,
        })
    }

    fn call(&self, f: &str, args: &[Expr], ctx: usize, pos: usize, size: usize) -> PR<Val> {
        let mut v = Vec::new();
        for a in args {
            v.push(self.eval(a, ctx, pos, size)?);
        }
        if let Some(e) = self.env {
            if let Some(r) = e.func(f, &v, ctx) {
                return r;
            }
        }
        let s = |k: usize| -> String { v.get(k).map(|x| self.to_str(x)).unwrap_or_else(|| self.string_of(ctx)) };
        let first_node = |k: usize| -> Option<usize> {
            match v.get(k) {
                Some(Val::Nodes(n)) => n.first().copied(),
                Some(_) => None,
                None => Some(ctx),
            }
        };
        Ok(match f {
            "last" => Val::Num(size as f64),
            "position" => Val::Num(pos as f64),
            "count" => match v.first() {
                Some(Val::Nodes(n)) => Val::Num(n.len() as f64),
                _ => return Err(()),
            },
            "name" => Val::Str(first_node(0).map(|n| self.d.node_name(n)).unwrap_or_default()),
            "local-name" => Val::Str(first_node(0).map(|n| self.d.base_name(n)).unwrap_or_default()),
            "namespace-uri" => Val::Str(first_node(0).map(|n| self.d.nodes[n].ns.clone()).unwrap_or_default()),
            "string" => Val::Str(s(0)),
            "concat" => Val::Str((0..v.len()).map(s).collect()),
            "starts-with" => Val::Bool(s(0).starts_with(&s(1))),
            "ends-with" => Val::Bool(s(0).ends_with(&s(1))),
            "contains" => Val::Bool(s(0).contains(&s(1))),
            "substring-before" => {
                let (a, b) = (s(0), s(1));
                Val::Str(a.find(&b).map(|i| a[..i].into()).unwrap_or_default())
            }
            "substring-after" => {
                let (a, b) = (s(0), s(1));
                Val::Str(a.find(&b).map(|i| a[i + b.len()..].into()).unwrap_or_default())
            }
            "substring" => {
                let chars: Vec<char> = s(0).chars().collect();
                let round = |x: f64| floor(x + 0.5);
                let st = round(v.get(1).map(|x| self.to_num(x)).unwrap_or(1.0));
                let end = match v.get(2) {
                    Some(l) => st + round(self.to_num(l)),
                    None => f64::INFINITY,
                };
                Val::Str(chars.iter().enumerate().filter(|(k, _)| {
                    let p = (*k + 1) as f64;
                    p >= st && p < end
                }).map(|(_, c)| *c).collect())
            }
            "string-length" => Val::Num(s(0).chars().count() as f64),
            "normalize-space" => {
                let t = s(0);
                let mut out = String::new();
                for w in t.split(is_space).filter(|w| !w.is_empty()) {
                    if !out.is_empty() {
                        out.push(' ');
                    }
                    out.push_str(w);
                }
                Val::Str(out)
            }
            "translate" => {
                let (a, from, to): (String, Vec<char>, Vec<char>) = (s(0), s(1).chars().collect(), s(2).chars().collect());
                Val::Str(a.chars().filter_map(|c| match from.iter().position(|&f| f == c) {
                    Some(i) => to.get(i).copied(),
                    None => Some(c),
                }).collect())
            }
            "not" => Val::Bool(!self.to_bool(v.first().ok_or(())?)),
            "true" => Val::Bool(true),
            "false" => Val::Bool(false),
            "boolean" => Val::Bool(self.to_bool(v.first().ok_or(())?)),
            "number" => Val::Num(v.first().map(|x| self.to_num(x)).unwrap_or_else(|| str_num(&self.string_of(ctx)))),
            "sum" => match v.first() {
                Some(Val::Nodes(n)) => Val::Num(n.iter().map(|&x| str_num(&self.string_of(x))).sum()),
                _ => return Err(()),
            },
            "floor" => Val::Num(floor(self.to_num(v.first().ok_or(())?))),
            "ceiling" => Val::Num(-floor(-self.to_num(v.first().ok_or(())?))),
            "round" => Val::Num(floor(self.to_num(v.first().ok_or(())?) + 0.5)),
            "text" => Val::Nodes(self.d.nodes[ctx].children.iter().copied().filter(|&c| matches!(self.d.nodes[c].kind, TEXT | CDATA)).collect()),
            _ => return Err(()),
        })
    }
}

/// The nodes `expr` selects from `ctx`, in document order; Err for an
/// expression that is not understood or is not a node set.
pub fn select(d: &Doc, ctx: usize, expr: &str) -> Result<Vec<usize>, ()> {
    let toks = lex(expr)?;
    let mut p = Parser { t: toks, i: 0 };
    let e = p.expr()?;
    if p.i != p.t.len() {
        return Err(());
    }
    let mut root = ctx;
    while d.nodes[root].parent != NONE {
        root = d.nodes[root].parent;
    }
    let ev = Ev { d, ns: &d.sel_ns, root, env: None };
    match ev.eval(&e, ctx, 1, 1)? {
        Val::Nodes(n) => Ok(n),
        _ => Err(()),
    }
}

/// SelectionNamespaces' value: `xmlns:a='uri' xmlns:b="uri"`.
pub fn parse_ns_decls(s: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let mut rest = s.trim();
    while let Some(i) = rest.find("xmlns") {
        let after = &rest[i + 5..];
        let (prefix, after) = match after.strip_prefix(':') {
            Some(a) => {
                let e = a.find('=').unwrap_or(a.len());
                (String::from(a[..e].trim()), &a[e..])
            }
            None => (String::new(), after),
        };
        let after = after.trim_start().strip_prefix('=').unwrap_or(after).trim_start();
        let Some(q) = after.chars().next() else { break };
        if q != '"' && q != '\'' {
            break;
        }
        let Some(end) = after[1..].find(q) else { break };
        out.push((prefix, String::from(&after[1..1 + end])));
        rest = &after[1 + end + 1..];
    }
    out
}

/// An expression, parsed once (XSLT keeps them).
pub fn compile(expr: &str) -> Result<Expr, ()> {
    let toks = lex(expr)?;
    let mut p = Parser { t: toks, i: 0 };
    let e = p.expr()?;
    if p.i != p.t.len() {
        return Err(());
    }
    Ok(e)
}

/// Evaluates an expression at a node (with its position and size), its
/// prefixes from `ns`, for XSLT.
pub fn eval(d: &Doc, e: &Expr, ctx: usize, pos: usize, size: usize, ns: &[(String, String)], env: &dyn Env) -> Result<Val, ()> {
    let mut root = ctx;
    while d.nodes[root].parent != NONE {
        root = d.nodes[root].parent;
    }
    let ev = Ev { d, ns, root, env: Some(env) };
    ev.eval(e, ctx, pos, size)
}

pub fn to_string(d: &Doc, v: &Val, env: &dyn Env) -> String {
    Ev { d, ns: &[], root: 0, env: Some(env) }.to_str(v)
}

pub fn to_number(d: &Doc, v: &Val, env: &dyn Env) -> f64 {
    Ev { d, ns: &[], root: 0, env: Some(env) }.to_num(v)
}

pub fn to_boolean(d: &Doc, v: &Val, env: &dyn Env) -> bool {
    Ev { d, ns: &[], root: 0, env: Some(env) }.to_bool(v)
}

pub fn str_to_number(s: &str) -> f64 {
    str_num(s)
}

pub fn floor_of(x: f64) -> f64 {
    floor(x)
}
