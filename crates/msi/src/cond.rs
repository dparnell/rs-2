//! Conditions (the Condition columns, MsiEvaluateCondition).

use alloc::string::String;
use alloc::vec::Vec;

/// What a condition can ask of the installer.
pub trait Env {
    fn property(&self, name: &str) -> Option<String>;
    fn environment(&self, name: &str) -> Option<String>;
    /// Install states (INSTALLSTATE_*): `&feature` (action), `!feature`
    /// (installed), `$component` (action), `?component` (installed).
    fn feature_action(&self, name: &str) -> Option<i32>;
    fn feature_installed(&self, name: &str) -> Option<i32>;
    fn component_action(&self, name: &str) -> Option<i32>;
    fn component_installed(&self, name: &str) -> Option<i32>;
}

/// MSICONDITION_*.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cond {
    False = 0,
    True = 1,
    None = 2,
    Error = 3,
}

#[derive(Debug, Clone, PartialEq)]
enum T {
    Str(String),
    Int(i32),
    Id(String),
    Op(String),
    LParen,
    RParen,
}

fn lex(s: &str) -> Option<Vec<T>> {
    let c: Vec<char> = s.chars().collect();
    let mut i = 0;
    let mut out = Vec::new();
    while i < c.len() {
        let ch = c[i];
        if ch.is_whitespace() {
            i += 1;
        } else if ch == '"' {
            let st = i + 1;
            i = st;
            while i < c.len() && c[i] != '"' {
                i += 1;
            }
            if i >= c.len() {
                return None;
            }
            out.push(T::Str(c[st..i].iter().collect()));
            i += 1;
        } else if ch == '(' {
            out.push(T::LParen);
            i += 1;
        } else if ch == ')' {
            out.push(T::RParen);
            i += 1;
        } else if ch.is_ascii_digit() || (ch == '-' && c.get(i + 1).is_some_and(|d| d.is_ascii_digit())) {
            let st = i;
            i += 1;
            while i < c.len() && c[i].is_ascii_digit() {
                i += 1;
            }
            let t: String = c[st..i].iter().collect();
            // An integer that runs into letters is an identifier (a
            // property may not start with a digit, but be lenient).
            out.push(T::Int(t.parse::<i64>().ok()?.clamp(i32::MIN as i64, i32::MAX as i64) as i32));
        } else if ch.is_alphanumeric() || ch == '_' || "%$?&!".contains(ch) && c.get(i + 1).is_some_and(|d| d.is_alphanumeric() || *d == '_') {
            let st = i;
            i += 1;
            while i < c.len() && (c[i].is_alphanumeric() || c[i] == '_' || c[i] == '.') {
                i += 1;
            }
            let w: String = c[st..i].iter().collect();
            let up = w.to_ascii_uppercase();
            if ["NOT", "AND", "OR", "XOR", "EQV", "IMP"].contains(&up.as_str()) {
                out.push(T::Op(up));
            } else {
                out.push(T::Id(w));
            }
        } else {
            let mut op = String::new();
            if ch == '~' {
                op.push('~');
                i += 1;
            }
            let rest: String = c[i..(i + 2).min(c.len())].iter().collect();
            let two = ["<>", ">=", "<=", "><", "<<", ">>"].iter().find(|o| rest.starts_with(**o));
            if let Some(t) = two {
                op.push_str(t);
                i += 2;
            } else if i < c.len() && "=<>".contains(c[i]) {
                op.push(c[i]);
                i += 1;
            } else {
                return None;
            }
            out.push(T::Op(op));
        }
    }
    Some(out)
}

#[derive(Debug, Clone)]
enum V {
    Str(String),
    Int(i32),
}

struct P<'a> {
    t: Vec<T>,
    i: usize,
    env: &'a dyn Env,
}

impl P<'_> {
    fn peek_op(&self, o: &str) -> bool {
        matches!(self.t.get(self.i), Some(T::Op(x)) if x == o)
    }
    fn value(&mut self) -> Option<V> {
        let t = self.t.get(self.i)?.clone();
        self.i += 1;
        Some(match t {
            T::Str(s) => V::Str(s),
            T::Int(n) => V::Int(n),
            T::Id(w) => {
                let (sig, name) = (w.chars().next().unwrap(), &w[1..]);
                let st = |v: Option<i32>| V::Int(v.unwrap_or(-1));
                match sig {
                    '%' => V::Str(self.env.environment(name).unwrap_or_default()),
                    '&' => st(self.env.feature_action(name)),
                    '!' => st(self.env.feature_installed(name)),
                    '$' => st(self.env.component_action(name)),
                    '?' => st(self.env.component_installed(name)),
                    _ => V::Str(self.env.property(&w).unwrap_or_default()),
                }
            }
            _ => return None,
        })
    }
    fn term(&mut self) -> Option<bool> {
        if self.peek_op("NOT") {
            self.i += 1;
            return Some(!self.term()?);
        }
        if self.t.get(self.i) == Some(&T::LParen) {
            self.i += 1;
            let v = self.expr()?;
            if self.t.get(self.i) != Some(&T::RParen) {
                return None;
            }
            self.i += 1;
            return Some(v);
        }
        let a = self.value()?;
        let op = match self.t.get(self.i) {
            Some(T::Op(o)) if !["AND", "OR", "XOR", "EQV", "IMP", "NOT"].contains(&o.as_str()) => o.clone(),
            _ => {
                // A value alone: true if it is not empty (or not 0).
                return Some(match a {
                    V::Str(s) => !s.is_empty(),
                    V::Int(n) => n != 0,
                });
            }
        };
        self.i += 1;
        let b = self.value()?;
        Some(compare(&a, &op, &b))
    }
    fn conj(&mut self) -> Option<bool> {
        let mut v = self.term()?;
        while self.peek_op("AND") {
            self.i += 1;
            let w = self.term()?;
            v = v && w;
        }
        Some(v)
    }
    fn disj(&mut self) -> Option<bool> {
        let mut v = self.conj()?;
        while self.peek_op("OR") {
            self.i += 1;
            let w = self.conj()?;
            v = v || w;
        }
        Some(v)
    }
    fn expr(&mut self) -> Option<bool> {
        let mut v = self.disj()?;
        loop {
            let op = match self.t.get(self.i) {
                Some(T::Op(o)) if ["XOR", "EQV", "IMP"].contains(&o.as_str()) => o.clone(),
                _ => return Some(v),
            };
            self.i += 1;
            let w = self.disj()?;
            v = match op.as_str() {
                "XOR" => v != w,
                "EQV" => v == w,
                _ => !v || w,
            };
        }
    }
}

fn as_int(s: &str) -> Option<i32> {
    let t = s.trim();
    if t.is_empty() {
        return None;
    }
    t.parse::<i32>().ok()
}

fn compare(a: &V, op: &str, b: &V) -> bool {
    let (ci, op) = match op.strip_prefix('~') {
        Some(o) => (true, o),
        None => (false, op),
    };
    // Two integers, or a string that is an integer against one.
    let ints = match (a, b) {
        (V::Int(x), V::Int(y)) => Some((*x, *y)),
        (V::Str(s), V::Int(y)) => as_int(s).map(|x| (x, *y)),
        (V::Int(x), V::Str(s)) => as_int(s).map(|y| (*x, y)),
        (V::Str(s), V::Str(t)) => match (as_int(s), as_int(t)) {
            (Some(x), Some(y)) if !matches!(op, "><" | "<<" | ">>") => Some((x, y)),
            _ => None,
        },
    };
    if let Some((x, y)) = ints {
        return match op {
            "=" => x == y,
            "<>" => x != y,
            "<" => x < y,
            ">" => x > y,
            "<=" => x <= y,
            ">=" => x >= y,
            "><" => x & y != 0,
            "<<" => (x >> 16) == y,
            ">>" => (x & 0xFFFF) == y,
            _ => false,
        };
    }
    let (x, y) = match (a, b) {
        (V::Str(s), V::Str(t)) => (s.clone(), t.clone()),
        // A string against an integer: only <> is true.
        _ => return op == "<>",
    };
    let (x, y) = if ci { (x.to_lowercase(), y.to_lowercase()) } else { (x, y) };
    match op {
        "=" => x == y,
        "<>" => x != y,
        "<" => x < y,
        ">" => x > y,
        "<=" => x <= y,
        ">=" => x >= y,
        "><" => x.contains(y.as_str()),
        "<<" => x.starts_with(y.as_str()),
        ">>" => x.ends_with(y.as_str()),
        _ => false,
    }
}

pub fn evaluate(env: &dyn Env, cond: &str) -> Cond {
    if cond.trim().is_empty() {
        return Cond::None;
    }
    let Some(t) = lex(cond) else { return Cond::Error };
    let mut p = P { t, i: 0, env };
    match p.expr() {
        Some(v) if p.i == p.t.len() => {
            if v {
                Cond::True
            } else {
                Cond::False
            }
        }
        _ => Cond::Error,
    }
}

/// True unless the condition is false (an empty condition is true; a bad
/// one is false, as the installer skips such rows).
pub fn holds(env: &dyn Env, cond: &str) -> bool {
    matches!(evaluate(env, cond), Cond::True | Cond::None)
}


/// No installer: only the environment and literals.
pub struct NoEnv;
impl Env for NoEnv {
    fn property(&self, _: &str) -> Option<String> {
        None
    }
    fn environment(&self, _: &str) -> Option<String> {
        None
    }
    fn feature_action(&self, _: &str) -> Option<i32> {
        None
    }
    fn feature_installed(&self, _: &str) -> Option<i32> {
        None
    }
    fn component_action(&self, _: &str) -> Option<i32> {
        None
    }
    fn component_installed(&self, _: &str) -> Option<i32> {
        None
    }
}
