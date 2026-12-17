//! The SQL of MsiDatabaseOpenView: SELECT [DISTINCT] cols FROM tables
//! [WHERE expr] [ORDER BY cols]; INSERT INTO t (cols) VALUES (vals)
//! [TEMPORARY]; UPDATE t SET c = v, ... [WHERE expr]; DELETE FROM t
//! [WHERE expr]; CREATE TABLE t (c type [NOT NULL] [TEMPORARY]
//! [LOCALIZABLE], ... PRIMARY KEY c, ...) [HOLD]; ALTER TABLE t (ADD c
//! type [HOLD] | HOLD | FREE); DROP TABLE t. Values: integers, 'strings',
//! `?` (the next field of the execute record), columns.

use alloc::boxed::Box;
use alloc::collections::{BTreeMap, BTreeSet};
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;

use crate::db::{Column, Database, Table, Value, T_KEY, T_LOCALIZABLE, T_NULLABLE, T_TEMPORARY};
use crate::record::Record;

/// MSI's error codes for views.
pub const ERROR_BAD_QUERY_SYNTAX: u32 = 1615;
pub const ERROR_INVALID_TABLE: u32 = 1628;
pub const ERROR_FUNCTION_FAILED: u32 = 1627;
pub const ERROR_INVALID_DATA: u32 = 13;
pub const ERROR_NO_MORE_ITEMS: u32 = 259;
pub const ERROR_INVALID_PARAMETER: u32 = 87;

#[derive(Debug, Clone, PartialEq)]
enum Tok {
    Id(String),
    Str(String),
    Int(i32),
    Param,
    Sym(&'static str),
}

fn lex(q: &str) -> Option<Vec<Tok>> {
    let c: Vec<char> = q.chars().collect();
    let mut i = 0;
    let mut out = Vec::new();
    while i < c.len() {
        let ch = c[i];
        if ch.is_whitespace() {
            i += 1;
        } else if ch == '`' {
            let s = i + 1;
            i = s;
            while i < c.len() && c[i] != '`' {
                i += 1;
            }
            if i >= c.len() {
                return None;
            }
            out.push(Tok::Id(c[s..i].iter().collect()));
            i += 1;
        } else if ch == '\'' {
            let s = i + 1;
            i = s;
            while i < c.len() && c[i] != '\'' {
                i += 1;
            }
            if i >= c.len() {
                return None;
            }
            out.push(Tok::Str(c[s..i].iter().collect()));
            i += 1;
        } else if ch.is_ascii_digit() {
            let s = i;
            while i < c.len() && c[i].is_ascii_digit() {
                i += 1;
            }
            let t: String = c[s..i].iter().collect();
            out.push(Tok::Int(t.parse::<i64>().ok()? as i32));
        } else if ch.is_alphanumeric() || ch == '_' {
            let s = i;
            while i < c.len() && (c[i].is_alphanumeric() || c[i] == '_') {
                i += 1;
            }
            out.push(Tok::Id(c[s..i].iter().collect()));
        } else {
            let two: String = c[i..(i + 2).min(c.len())].iter().collect();
            let sym = match two.as_str() {
                "<>" => Some("<>"),
                "<=" => Some("<="),
                ">=" => Some(">="),
                _ => None,
            };
            if let Some(s) = sym {
                out.push(Tok::Sym(s));
                i += 2;
                continue;
            }
            out.push(match ch {
                '?' => Tok::Param,
                '=' => Tok::Sym("="),
                '<' => Tok::Sym("<"),
                '>' => Tok::Sym(">"),
                '(' => Tok::Sym("("),
                ')' => Tok::Sym(")"),
                ',' => Tok::Sym(","),
                '.' => Tok::Sym("."),
                '*' => Tok::Sym("*"),
                '-' => Tok::Sym("-"),
                _ => return None,
            });
            i += 1;
        }
    }
    Some(out)
}

#[derive(Debug, Clone)]
pub struct ColRef {
    pub table: Option<String>,
    pub name: String,
}

#[derive(Debug, Clone)]
pub enum Operand {
    Col(ColRef),
    Int(i32),
    Str(String),
    Param,
}

#[derive(Debug, Clone)]
pub enum Expr {
    And(Box<Expr>, Box<Expr>),
    Or(Box<Expr>, Box<Expr>),
    Cmp(Operand, &'static str, Operand),
    IsNull(Operand, bool),
}

#[derive(Debug, Clone)]
pub enum Query {
    Select { distinct: bool, cols: Option<Vec<ColRef>>, tables: Vec<String>, cond: Option<Expr>, order: Vec<ColRef> },
    Insert { table: String, cols: Vec<String>, vals: Vec<Operand>, temporary: bool },
    Update { table: String, set: Vec<(String, Operand)>, cond: Option<Expr> },
    Delete { table: String, cond: Option<Expr> },
    Create { table: String, cols: Vec<Column>, hold: bool },
    AlterAdd { table: String, col: Column, hold: bool },
    AlterHold { table: String, hold: bool },
    Drop { table: String },
}

struct P {
    t: Vec<Tok>,
    i: usize,
}

impl P {
    fn peek(&self) -> Option<&Tok> {
        self.t.get(self.i)
    }
    fn kw(&mut self, k: &str) -> bool {
        if let Some(Tok::Id(s)) = self.peek() {
            if s.eq_ignore_ascii_case(k) {
                self.i += 1;
                return true;
            }
        }
        false
    }
    fn sym(&mut self, s: &str) -> bool {
        if self.peek() == Some(&Tok::Sym(match s {
            "=" => "=",
            "(" => "(",
            ")" => ")",
            "," => ",",
            "." => ".",
            "*" => "*",
            "-" => "-",
            _ => return false,
        })) {
            self.i += 1;
            return true;
        }
        false
    }
    fn ident(&mut self) -> Option<String> {
        match self.peek()? {
            Tok::Id(s) => {
                let s = s.clone();
                self.i += 1;
                Some(s)
            }
            _ => None,
        }
    }
    fn colref(&mut self) -> Option<ColRef> {
        let a = self.ident()?;
        if self.sym(".") {
            let b = self.ident()?;
            Some(ColRef { table: Some(a), name: b })
        } else {
            Some(ColRef { table: None, name: a })
        }
    }
    fn operand(&mut self) -> Option<Operand> {
        match self.peek()?.clone() {
            Tok::Int(n) => {
                self.i += 1;
                Some(Operand::Int(n))
            }
            Tok::Sym("-") => {
                self.i += 1;
                match self.peek()?.clone() {
                    Tok::Int(n) => {
                        self.i += 1;
                        Some(Operand::Int(-n))
                    }
                    _ => None,
                }
            }
            Tok::Str(s) => {
                self.i += 1;
                Some(Operand::Str(s))
            }
            Tok::Param => {
                self.i += 1;
                Some(Operand::Param)
            }
            Tok::Id(_) => Some(Operand::Col(self.colref()?)),
            _ => None,
        }
    }
    fn primary(&mut self) -> Option<Expr> {
        if self.sym("(") {
            let e = self.or()?;
            if !self.sym(")") {
                return None;
            }
            return Some(e);
        }
        let a = self.operand()?;
        if self.kw("IS") {
            let not = self.kw("NOT");
            if !self.kw("NULL") {
                return None;
            }
            return Some(Expr::IsNull(a, !not));
        }
        let op = match self.peek()? {
            Tok::Sym(s @ ("=" | "<>" | "<" | ">" | "<=" | ">=")) => *s,
            _ => return None,
        };
        self.i += 1;
        let b = self.operand()?;
        Some(Expr::Cmp(a, op, b))
    }
    fn and(&mut self) -> Option<Expr> {
        let mut e = self.primary()?;
        while self.kw("AND") {
            e = Expr::And(Box::new(e), Box::new(self.primary()?));
        }
        Some(e)
    }
    fn or(&mut self) -> Option<Expr> {
        let mut e = self.and()?;
        while self.kw("OR") {
            e = Expr::Or(Box::new(e), Box::new(self.and()?));
        }
        Some(e)
    }
    fn list<T>(&mut self, mut f: impl FnMut(&mut P) -> Option<T>) -> Option<Vec<T>> {
        let mut v = vec![f(self)?];
        while self.sym(",") {
            v.push(f(self)?);
        }
        Some(v)
    }
    fn coltype(&mut self) -> Option<u16> {
        let t = self.ident()?.to_ascii_uppercase();
        let mut ty = match t.as_str() {
            "CHAR" | "CHARACTER" => {
                let mut w = 0u16;
                if self.sym("(") {
                    w = match self.peek()? {
                        Tok::Int(n) => *n as u16,
                        _ => return None,
                    };
                    self.i += 1;
                    if !self.sym(")") {
                        return None;
                    }
                }
                0x0D00 | (w & 0xff)
            }
            "LONGCHAR" => 0x0D00,
            "SHORT" | "INT" | "INTEGER" => 0x0502,
            "LONG" => 0x0104,
            "OBJECT" => 0x0900,
            _ => return None,
        };
        let mut nullable = true;
        loop {
            if self.kw("NOT") {
                if !self.kw("NULL") {
                    return None;
                }
                nullable = false;
            } else if self.kw("TEMPORARY") {
                ty |= T_TEMPORARY;
            } else if self.kw("LOCALIZABLE") {
                ty |= T_LOCALIZABLE;
            } else {
                break;
            }
        }
        if nullable {
            ty |= T_NULLABLE;
        }
        Some(ty)
    }
}

pub fn parse(q: &str) -> Option<Query> {
    let mut p = P { t: lex(q)?, i: 0 };
    let r = if p.kw("SELECT") {
        let distinct = p.kw("DISTINCT");
        let cols = if p.sym("*") { None } else { Some(p.list(|p| p.colref())?) };
        if !p.kw("FROM") {
            return None;
        }
        let tables = p.list(|p| p.ident())?;
        let cond = if p.kw("WHERE") { Some(p.or()?) } else { None };
        let mut order = Vec::new();
        if p.kw("ORDER") {
            if !p.kw("BY") {
                return None;
            }
            order = p.list(|p| p.colref())?;
        }
        Query::Select { distinct, cols, tables, cond, order }
    } else if p.kw("INSERT") {
        if !p.kw("INTO") {
            return None;
        }
        let table = p.ident()?;
        if !p.sym("(") {
            return None;
        }
        let cols = p.list(|p| p.ident())?;
        if !p.sym(")") || !p.kw("VALUES") || !p.sym("(") {
            return None;
        }
        let vals = p.list(|p| p.operand())?;
        if !p.sym(")") {
            return None;
        }
        let temporary = p.kw("TEMPORARY");
        Query::Insert { table, cols, vals, temporary }
    } else if p.kw("UPDATE") {
        let table = p.ident()?;
        if !p.kw("SET") {
            return None;
        }
        let set = p.list(|p| {
            let c = p.colref()?.name;
            if !p.sym("=") {
                return None;
            }
            Some((c, p.operand()?))
        })?;
        let cond = if p.kw("WHERE") { Some(p.or()?) } else { None };
        Query::Update { table, set, cond }
    } else if p.kw("DELETE") {
        if !p.kw("FROM") {
            return None;
        }
        let table = p.ident()?;
        let cond = if p.kw("WHERE") { Some(p.or()?) } else { None };
        Query::Delete { table, cond }
    } else if p.kw("CREATE") {
        if !p.kw("TABLE") {
            return None;
        }
        let table = p.ident()?;
        if !p.sym("(") {
            return None;
        }
        let mut cols: Vec<Column> = Vec::new();
        loop {
            if p.kw("PRIMARY") {
                if !p.kw("KEY") {
                    return None;
                }
                for k in p.list(|p| p.ident())? {
                    let c = cols.iter_mut().find(|c| c.name == k)?;
                    c.ty |= T_KEY;
                }
                break;
            }
            let name = p.ident()?;
            let ty = p.coltype()?;
            cols.push(Column { name, ty });
            // PRIMARY KEY may follow with or without a comma.
            if !p.sym(",") && !matches!(p.peek(), Some(Tok::Id(k)) if k.eq_ignore_ascii_case("PRIMARY")) {
                break;
            }
        }
        if !p.sym(")") {
            return None;
        }
        let hold = p.kw("HOLD");
        Query::Create { table, cols, hold }
    } else if p.kw("ALTER") {
        if !p.kw("TABLE") {
            return None;
        }
        let table = p.ident()?;
        if p.kw("ADD") {
            let name = p.ident()?;
            let ty = p.coltype()?;
            let hold = p.kw("HOLD");
            Query::AlterAdd { table, col: Column { name, ty }, hold }
        } else if p.kw("HOLD") {
            Query::AlterHold { table, hold: true }
        } else if p.kw("FREE") {
            Query::AlterHold { table, hold: false }
        } else {
            return None;
        }
    } else if p.kw("DROP") {
        if !p.kw("TABLE") {
            return None;
        }
        Query::Drop { table: p.ident()? }
    } else {
        return None;
    };
    if p.i != p.t.len() {
        return None;
    }
    Some(r)
}

/// The pseudo tables `_Tables`, `_Columns`, `_Streams`, made from the
/// database when a query names them.
fn pseudo(db: &Database, name: &str) -> Option<Table> {
    let sc = |n: &str, ty: u16| Column { name: n.to_string(), ty };
    match name {
        "_Tables" => Some(Table {
            cols: vec![sc("Name", 0x0D40 | T_KEY)],
            rows: db.tables.keys().filter(|n| !n.starts_with('_')).map(|n| vec![Value::Str(n.clone())]).collect(),
            temporary: true,
            hold: 0,
        }),
        "_Columns" => {
            let mut rows = Vec::new();
            for (n, t) in &db.tables {
                if n.starts_with('_') {
                    continue;
                }
                for (i, c) in t.cols.iter().enumerate() {
                    rows.push(vec![Value::Str(n.clone()), Value::Int(i as i32 + 1), Value::Str(c.name.clone()), Value::Int(c.ty as i32)]);
                }
            }
            Some(Table { cols: vec![sc("Table", 0x0D40 | T_KEY), sc("Number", 0x0502 | T_KEY), sc("Name", 0x0D40), sc("Type", 0x0502)], rows, temporary: true, hold: 0 })
        }
        "_Streams" => Some(Table {
            cols: vec![sc("Name", 0x0D3E | T_KEY), sc("Data", 0x0900 | T_NULLABLE)],
            rows: db.streams.keys().map(|n| vec![Value::Str(n.clone()), Value::Stream(n.clone())]).collect(),
            temporary: true,
            hold: 0,
        }),
        _ => None,
    }
}

/// A view: an executed query.
pub struct View {
    pub query: Query,
    /// SELECT: the result's columns as (table number, column number).
    pub cols: Vec<(usize, usize)>,
    pub col_info: Vec<Column>,
    /// SELECT: the matching rows, a row number per table.
    pub rows: Vec<Vec<usize>>,
    pub pos: usize,
    pub executed: bool,
    /// Copies of pseudo tables a SELECT reads.
    pseudo: Vec<Option<Table>>,
}

fn table<'a>(db: &'a Database, pseudo: &'a [Option<Table>], names: &[String], i: usize) -> &'a Table {
    match &pseudo[i] {
        Some(t) => t,
        None => &db.tables[&names[i]],
    }
}

fn resolve(db: &Database, ps: &[Option<Table>], tables: &[String], c: &ColRef) -> Option<(usize, usize)> {
    for (ti, tn) in tables.iter().enumerate() {
        if let Some(t) = &c.table {
            if t != tn {
                continue;
            }
        }
        if let Some(ci) = table(db, ps, tables, ti).col(&c.name) {
            return Some((ti, ci));
        }
    }
    None
}

/// A condition ready to be evaluated: columns found, parameters filled
/// in.
enum Term<'a> {
    Val(Value),
    Col(usize, usize, &'a Table),
}

enum Test<'a> {
    And(Box<Test<'a>>, Box<Test<'a>>),
    Or(Box<Test<'a>>, Box<Test<'a>>),
    Cmp(Term<'a>, &'static str, Term<'a>),
    IsNull(Term<'a>, bool),
}

impl Term<'_> {
    fn get(&self, row: &[usize]) -> &Value {
        match self {
            Term::Val(v) => v,
            Term::Col(ti, ci, t) => &t.rows[row[*ti]][*ci],
        }
    }
    /// The last table it needs a row of, plus one.
    fn needs(&self) -> usize {
        match self {
            Term::Val(_) => 0,
            Term::Col(ti, ..) => ti + 1,
        }
    }
}

impl<'a> Test<'a> {
    /// None: a column is not there.
    fn new(db: &'a Database, ps: &'a [Option<Table>], tables: &[String], e: &Expr, params: &mut core::slice::Iter<Value>) -> Option<Test<'a>> {
        // Parameters are taken in the order they appear in the expression.
        let mut term = |o: &Operand| -> Option<Term<'a>> {
            Some(match o {
                Operand::Int(n) => Term::Val(Value::Int(*n)),
                Operand::Str(s) => Term::Val(Value::Str(s.clone())),
                Operand::Param => Term::Val(params.next().cloned().unwrap_or(Value::Null)),
                Operand::Col(c) => {
                    let (ti, ci) = resolve(db, ps, tables, c)?;
                    Term::Col(ti, ci, table(db, ps, tables, ti))
                }
            })
        };
        Some(match e {
            Expr::Cmp(a, op, b) => Test::Cmp(term(a)?, op, term(b)?),
            Expr::IsNull(a, is) => Test::IsNull(term(a)?, *is),
            Expr::And(a, b) => Test::And(Box::new(Test::new(db, ps, tables, a, params)?), Box::new(Test::new(db, ps, tables, b, params)?)),
            Expr::Or(a, b) => Test::Or(Box::new(Test::new(db, ps, tables, a, params)?), Box::new(Test::new(db, ps, tables, b, params)?)),
        })
    }

    fn needs(&self) -> usize {
        match self {
            Test::And(a, b) | Test::Or(a, b) => a.needs().max(b.needs()),
            Test::Cmp(a, _, b) => a.needs().max(b.needs()),
            Test::IsNull(a, _) => a.needs(),
        }
    }

    /// The conditions that must all hold.
    fn split(self, out: &mut Vec<Test<'a>>) {
        match self {
            Test::And(a, b) => {
                a.split(out);
                b.split(out);
            }
            t => out.push(t),
        }
    }

    /// Does it hold in a row (a row number per table)?
    fn holds(&self, row: &[usize]) -> bool {
        match self {
            Test::And(a, b) => a.holds(row) && b.holds(row),
            Test::Or(a, b) => a.holds(row) || b.holds(row),
            Test::IsNull(a, is) => {
                let v = a.get(row);
                let null = v.is_null() || matches!(v, Value::Str(s) if s.is_empty());
                null == *is
            }
            Test::Cmp(a, op, b) => {
                let by = |o: core::cmp::Ordering| match *op {
                    "=" => o.is_eq(),
                    "<>" => o.is_ne(),
                    "<" => o.is_lt(),
                    ">" => o.is_gt(),
                    "<=" => o.is_le(),
                    _ => o.is_ge(),
                };
                match (a.get(row), b.get(row)) {
                    (Value::Int(p), Value::Int(q)) => by(p.cmp(q)),
                    (Value::Str(p), Value::Str(q)) => by(p.cmp(q)),
                    // A string column against an integer parameter or the
                    // like: compare as text.
                    (Value::Str(p), Value::Int(q)) | (Value::Int(q), Value::Str(p)) => {
                        let same = *p == q.to_string();
                        match *op {
                            "=" => same,
                            "<>" => !same,
                            _ => false,
                        }
                    }
                    (Value::Null, Value::Null) => *op == "=",
                    (Value::Null, _) | (_, Value::Null) => *op == "<>",
                    _ => false,
                }
            }
        }
    }
}

/// What values that compare equal share.
fn key(v: &Value) -> Option<String> {
    match v {
        Value::Null => None,
        Value::Int(n) => Some(n.to_string()),
        Value::Str(s) | Value::Stream(s) => Some(s.clone()),
    }
}

/// One table of a join: the conditions to check once it has a row, and
/// where one makes a column of it equal to something known by then, the
/// rows by that column's value.
struct Level<'a> {
    count: usize,
    tests: Vec<Test<'a>>,
    index: Option<(usize, BTreeMap<Option<String>, Vec<usize>>)>,
}

/// The rows of `tables` joined where `cond` holds, the last table's
/// changing fastest.
fn select(db: &Database, ps: &[Option<Table>], tables: &[String], cond: Option<&Expr>, params: &[Value]) -> Vec<Vec<usize>> {
    let mut tests = Vec::new();
    if let Some(e) = cond {
        match Test::new(db, ps, tables, e, &mut params.iter()) {
            Some(t) => t.split(&mut tests),
            None => return Vec::new(),
        }
    }
    let mut levels: Vec<Level> = (0..tables.len()).map(|i| Level { count: table(db, ps, tables, i).rows.len(), tests: Vec::new(), index: None }).collect();
    for t in tests {
        let l = t.needs().max(1) - 1;
        levels[l].tests.push(t);
    }
    for (i, l) in levels.iter_mut().enumerate() {
        // (The first table is gone through once only.)
        l.index = (i > 0).then(|| l.tests.iter().enumerate().find_map(|(n, t)| match t {
            Test::Cmp(Term::Col(ti, ci, t), "=", o) | Test::Cmp(o, "=", Term::Col(ti, ci, t)) if *ti == i && o.needs() <= i => {
                let mut m: BTreeMap<Option<String>, Vec<usize>> = BTreeMap::new();
                for (r, row) in t.rows.iter().enumerate() {
                    m.entry(key(&row[*ci])).or_default().push(r);
                }
                Some((n, m))
            }
            _ => None,
        })).flatten();
    }
    fn go(levels: &[Level], i: usize, row: &mut Vec<usize>, out: &mut Vec<Vec<usize>>) {
        let Some(l) = levels.get(i) else {
            out.push(row.clone());
            return;
        };
        let mut one = |r: usize, row: &mut Vec<usize>| {
            row[i] = r;
            if l.tests.iter().all(|t| t.holds(row)) {
                go(levels, i + 1, row, out);
            }
        };
        match &l.index {
            Some((n, m)) => {
                let Test::Cmp(a, _, b) = &l.tests[*n] else { return };
                let other = if a.needs() == i + 1 { b } else { a };
                for &r in m.get(&key(other.get(row))).into_iter().flatten() {
                    one(r, row);
                }
            }
            None => (0..l.count).for_each(|r| one(r, row)),
        }
    }
    let mut out = Vec::new();
    go(&levels, 0, &mut vec![0; tables.len()], &mut out);
    out
}

fn coerce(c: &Column, v: Value) -> Value {
    match v {
        Value::Str(s) if !c.is_string() && !c.is_stream() => match s.parse::<i32>() {
            Ok(n) => Value::Int(n),
            Err(_) => Value::Null,
        },
        Value::Str(s) if s.is_empty() => Value::Null,
        Value::Int(n) if c.is_string() => Value::Str(n.to_string()),
        v => v,
    }
}

impl View {
    pub fn open(db: &Database, q: &str) -> Result<View, u32> {
        let query = parse(q).ok_or(ERROR_BAD_QUERY_SYNTAX)?;
        let mut v = View { query, cols: Vec::new(), col_info: Vec::new(), rows: Vec::new(), pos: 0, executed: false, pseudo: Vec::new() };
        match &v.query {
            Query::Select { cols, tables, .. } => {
                let ps: Vec<Option<Table>> = tables.iter().map(|t| if db.tables.contains_key(t) { None } else { pseudo(db, t) }).collect();
                for (i, t) in tables.iter().enumerate() {
                    if ps[i].is_none() && !db.tables.contains_key(t) {
                        return Err(ERROR_BAD_QUERY_SYNTAX);
                    }
                }
                match cols {
                    None => {
                        for ti in 0..tables.len() {
                            for ci in 0..table(db, &ps, tables, ti).cols.len() {
                                v.cols.push((ti, ci));
                            }
                        }
                    }
                    Some(cs) => {
                        for c in cs {
                            v.cols.push(resolve(db, &ps, tables, c).ok_or(ERROR_BAD_QUERY_SYNTAX)?);
                        }
                    }
                }
                v.col_info = v.cols.iter().map(|&(ti, ci)| table(db, &ps, tables, ti).cols[ci].clone()).collect();
                v.pseudo = ps;
            }
            Query::Insert { table, cols, .. } => {
                let t = db.tables.get(table).ok_or(ERROR_BAD_QUERY_SYNTAX)?;
                for c in cols {
                    t.col(c).ok_or(ERROR_BAD_QUERY_SYNTAX)?;
                }
            }
            Query::Update { table, set, .. } => {
                let t = db.tables.get(table).ok_or(ERROR_BAD_QUERY_SYNTAX)?;
                for (c, _) in set {
                    t.col(c).ok_or(ERROR_BAD_QUERY_SYNTAX)?;
                }
            }
            Query::Delete { table, .. } | Query::AlterAdd { table, .. } | Query::AlterHold { table, .. } | Query::Drop { table } => {
                if !db.tables.contains_key(table) {
                    return Err(ERROR_BAD_QUERY_SYNTAX);
                }
            }
            Query::Create { table, .. } => {
                if db.tables.contains_key(table) {
                    return Err(ERROR_BAD_QUERY_SYNTAX);
                }
            }
        }
        Ok(v)
    }

    /// Run the query with the execute record's fields as `?`s.
    pub fn execute(&mut self, db: &mut Database, params: &[Value]) -> Result<(), u32> {
        self.pos = 0;
        self.rows.clear();
        self.executed = true;
        let q = self.query.clone();
        match q {
            Query::Select { distinct, tables, cond, order, .. } => {
                // Refresh pseudo tables.
                for (i, t) in tables.iter().enumerate() {
                    if self.pseudo[i].is_some() {
                        self.pseudo[i] = pseudo(db, t);
                    }
                }
                let ps = &self.pseudo;
                self.rows = select(db, ps, &tables, cond.as_ref(), params);
                if !order.is_empty() {
                    let keys: Vec<(usize, usize)> = order.iter().filter_map(|c| resolve(db, ps, &tables, c)).collect();
                    self.rows.sort_by(|a, b| {
                        for &(ti, ci) in &keys {
                            let t = table(db, ps, &tables, ti);
                            let o = t.rows[a[ti]][ci].cmp(&t.rows[b[ti]][ci]);
                            if o != core::cmp::Ordering::Equal {
                                return o;
                            }
                        }
                        core::cmp::Ordering::Equal
                    });
                }
                if distinct {
                    let cols = self.cols.clone();
                    let mut seen: BTreeSet<Vec<Value>> = BTreeSet::new();
                    self.rows.retain(|r| {
                        let vals: Vec<Value> = cols.iter().map(|&(ti, ci)| table(db, ps, &tables, ti).rows[r[ti]][ci].clone()).collect();
                        seen.insert(vals)
                    });
                }
                Ok(())
            }
            Query::Insert { table: tn, cols, vals, temporary } => {
                let mut it = params.iter();
                let t = db.tables.get(&tn).ok_or(ERROR_INVALID_TABLE)?;
                let mut row = vec![Value::Null; t.cols.len()];
                for (c, o) in cols.iter().zip(&vals) {
                    let ci = t.col(c).ok_or(ERROR_BAD_QUERY_SYNTAX)?;
                    let v = match o {
                        Operand::Int(n) => Value::Int(*n),
                        Operand::Str(s) => Value::Str(s.clone()),
                        Operand::Param => it.next().cloned().unwrap_or(Value::Null),
                        Operand::Col(_) => return Err(ERROR_BAD_QUERY_SYNTAX),
                    };
                    row[ci] = coerce(&t.cols[ci], v);
                }
                let _ = temporary;
                insert(db, &tn, row)
            }
            Query::Update { table: tn, set, cond } => {
                db.tables.get(&tn).ok_or(ERROR_INVALID_TABLE)?;
                let names = vec![tn.clone()];
                let nset = set.iter().filter(|(_, o)| matches!(o, Operand::Param)).count();
                let (sp, wp) = params.split_at(nset.min(params.len()));
                let hits: Vec<usize> = select(db, &[None], &names, cond.as_ref(), wp).into_iter().map(|r| r[0]).collect();
                let t = db.tables.get_mut(&tn).unwrap();
                for r in hits {
                    let mut it = sp.iter();
                    for (c, o) in &set {
                        let ci = t.col(c).unwrap();
                        let v = match o {
                            Operand::Int(n) => Value::Int(*n),
                            Operand::Str(s) => Value::Str(s.clone()),
                            Operand::Param => it.next().cloned().unwrap_or(Value::Null),
                            Operand::Col(c2) => t.col(&c2.name).map(|k| t.rows[r][k].clone()).unwrap_or(Value::Null),
                        };
                        let v = coerce(&t.cols[ci], v);
                        t.rows[r][ci] = v;
                    }
                }
                Ok(())
            }
            Query::Delete { table: tn, cond } => {
                let t = db.tables.get(&tn).ok_or(ERROR_INVALID_TABLE)?;
                let mut keep = vec![true; t.rows.len()];
                for r in select(db, &[None], &[tn.clone()], cond.as_ref(), params) {
                    keep[r[0]] = false;
                }
                let t = db.tables.get_mut(&tn).unwrap();
                let mut i = 0;
                t.rows.retain(|_| {
                    i += 1;
                    keep[i - 1]
                });
                Ok(())
            }
            Query::Create { table: tn, cols, hold } => {
                let temporary = cols.iter().all(|c| c.ty & T_TEMPORARY != 0);
                db.tables.insert(tn, Table { cols, rows: Vec::new(), temporary, hold: hold as i32 });
                Ok(())
            }
            Query::AlterAdd { table: tn, col, hold } => {
                let t = db.tables.get_mut(&tn).ok_or(ERROR_INVALID_TABLE)?;
                if t.col(&col.name).is_some() {
                    return Err(ERROR_BAD_QUERY_SYNTAX);
                }
                t.cols.push(col);
                for r in &mut t.rows {
                    r.push(Value::Null);
                }
                if hold {
                    t.hold += 1;
                }
                Ok(())
            }
            Query::AlterHold { table: tn, hold } => {
                let t = db.tables.get_mut(&tn).ok_or(ERROR_INVALID_TABLE)?;
                t.hold += if hold { 1 } else { -1 };
                if t.hold <= 0 && t.temporary {
                    db.tables.remove(&tn);
                }
                Ok(())
            }
            Query::Drop { table: tn } => {
                db.tables.remove(&tn);
                Ok(())
            }
        }
    }

    /// The next row of a SELECT as a record.
    pub fn fetch(&mut self, db: &Database) -> Result<Record, u32> {
        let Query::Select { tables, .. } = &self.query else { return Err(ERROR_FUNCTION_FAILED) };
        if !self.executed {
            return Err(ERROR_FUNCTION_FAILED);
        }
        let Some(row) = self.rows.get(self.pos) else { return Err(ERROR_NO_MORE_ITEMS) };
        self.pos += 1;
        let mut r = Record::new(self.cols.len());
        for (i, &(ti, ci)) in self.cols.iter().enumerate() {
            let t = table(db, &self.pseudo, tables, ti);
            // A deleted row (MsiViewModify) leaves a stale index: give nulls.
            if let Some(tr) = t.rows.get(row[ti]) {
                r.fields[i + 1] = tr[ci].clone();
            }
        }
        Ok(r)
    }

    /// The table a SELECT's modifications go to (the first one).
    pub fn first_table(&self) -> Option<&str> {
        match &self.query {
            Query::Select { tables, .. } => tables.first().map(|s| s.as_str()),
            _ => None,
        }
    }

    /// MsiViewModify. `last` is the row of the record last fetched.
    pub fn modify(&mut self, db: &mut Database, mode: i32, rec: &mut Record) -> Result<(), u32> {
        let Query::Select { tables, .. } = &self.query else { return Err(ERROR_FUNCTION_FAILED) };
        let tn = tables[0].clone();
        if self.pseudo[0].is_some() {
            return Err(ERROR_FUNCTION_FAILED);
        }
        // The record's fields in the table's columns (columns of other
        // tables are left alone).
        let t = db.tables.get(&tn).ok_or(ERROR_INVALID_TABLE)?;
        let mut row = vec![Value::Null; t.cols.len()];
        let mut have = vec![false; t.cols.len()];
        for (i, &(ti, ci)) in self.cols.iter().enumerate() {
            if ti == 0 {
                row[ci] = coerce(&t.cols[ci], rec.get(i + 1).clone());
                have[ci] = true;
            }
        }
        let keys = t.keys();
        let key: Vec<Value> = keys.iter().map(|&k| row[k].clone()).collect();
        let found = t.find(&key);
        const SEEK: i32 = -1;
        const REFRESH: i32 = 0;
        const INSERT: i32 = 1;
        const UPDATE: i32 = 2;
        const ASSIGN: i32 = 3;
        const REPLACE: i32 = 4;
        const MERGE: i32 = 5;
        const DELETE: i32 = 6;
        const INSERT_TEMPORARY: i32 = 7;
        const VALIDATE: i32 = 8;
        const VALIDATE_NEW: i32 = 9;
        match mode {
            SEEK | REFRESH => {
                let r = if mode == SEEK { found } else { self.pos.checked_sub(1).and_then(|p| self.rows.get(p)).map(|r| r[0]) };
                let r = r.ok_or(ERROR_FUNCTION_FAILED)?;
                for (i, &(ti, ci)) in self.cols.iter().enumerate() {
                    if ti == 0 {
                        rec.fields[i + 1] = t.rows[r][ci].clone();
                    }
                }
                Ok(())
            }
            INSERT | INSERT_TEMPORARY => {
                if found.is_some() {
                    return Err(ERROR_FUNCTION_FAILED);
                }
                insert(db, &tn, row)
            }
            UPDATE => {
                // The row last fetched, which may have a new key.
                let r = self.pos.checked_sub(1).and_then(|p| self.rows.get(p)).map(|r| r[0]).or(found).ok_or(ERROR_FUNCTION_FAILED)?;
                let t = db.tables.get_mut(&tn).unwrap();
                for (ci, v) in row.into_iter().enumerate() {
                    if have[ci] {
                        t.rows[r][ci] = v;
                    }
                }
                Ok(())
            }
            ASSIGN | REPLACE | MERGE => {
                let t = db.tables.get_mut(&tn).unwrap();
                match found {
                    Some(r) => {
                        if mode == MERGE {
                            let same = (0..row.len()).all(|ci| !have[ci] || t.rows[r][ci] == row[ci]);
                            return if same { Ok(()) } else { Err(ERROR_FUNCTION_FAILED) };
                        }
                        for (ci, v) in row.into_iter().enumerate() {
                            if have[ci] {
                                t.rows[r][ci] = v;
                            }
                        }
                        Ok(())
                    }
                    None => insert(db, &tn, row),
                }
            }
            DELETE => {
                let r = found.ok_or(ERROR_FUNCTION_FAILED)?;
                db.tables.get_mut(&tn).unwrap().rows.remove(r);
                // Rows after it moved up.
                for vr in &mut self.rows {
                    if vr[0] > r {
                        vr[0] -= 1;
                    }
                }
                Ok(())
            }
            VALIDATE | VALIDATE_NEW => Ok(()),
            _ => Err(ERROR_INVALID_DATA),
        }
    }
}

/// Add a row, refusing a duplicate primary key or a null in a NOT NULL
/// column.
pub fn insert(db: &mut Database, tn: &str, row: Vec<Value>) -> Result<(), u32> {
    let t = db.tables.get_mut(tn).ok_or(ERROR_INVALID_TABLE)?;
    for (c, v) in t.cols.iter().zip(&row) {
        if v.is_null() && !c.nullable() && c.is_key() {
            return Err(ERROR_FUNCTION_FAILED);
        }
    }
    let key: Vec<Value> = t.keys().iter().map(|&k| row[k].clone()).collect();
    if t.find(&key).is_some() {
        return Err(ERROR_FUNCTION_FAILED);
    }
    // Stream cells named as the database names them.
    let scols: Vec<usize> = (0..t.cols.len()).filter(|&i| t.cols[i].is_stream()).collect();
    let mut row = row;
    for sc in scols {
        if !row[sc].is_null() {
            row[sc] = Value::Stream(t.stream_name(tn, &row));
        }
    }
    t.rows.push(row);
    Ok(())
}
