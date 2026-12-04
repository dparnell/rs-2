//! Validation as MSXML 3 has it: DTDs (the document type's internal
//! subset and its external DTD, parameter entities, conditional sections)
//! and XDR schemas (urn:schemas-microsoft-com:xml-data), named by an
//! element's x-schema: namespace or held in an XMLSchemaCache (scoll.rs).
//! validateOnParse checks a document as it loads; validate and
//! validateNode check it as it is. XDR's datatypes are dt.rs's.
//!
//! A content model is a Glushkov automaton (positions, first and follow
//! sets): DTD and XDR models are deterministic and their occurrences are
//! only ?, * and +, so no counting is needed.

use alloc::boxed::Box;
use alloc::format;
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use crate::dom::*;

pub const XDR_NS: &str = "urn:schemas-microsoft-com:xml-data";
pub const DT_NS: &str = "urn:schemas-microsoft-com:datatypes";

pub const E_UNDECLARED: u32 = 0xC00C_E00D;
pub const E_IDREF: u32 = 0xC00C_E00E;
pub const E_NOT_COMPLETE: u32 = 0xC00C_E012;
pub const E_ROOT_NAME: u32 = 0xC00C_E013;
pub const E_INVALID_CONTENT: u32 = 0xC00C_E014;
pub const E_ATTR_UNDEFINED: u32 = 0xC00C_E015;
pub const E_ATTR_FIXED: u32 = 0xC00C_E016;
pub const E_ATTR_VALUE: u32 = 0xC00C_E017;
pub const E_ILLEGAL_TEXT: u32 = 0xC00C_E018;
pub const E_ELEM_UNDEFINED: u32 = 0xC00C_E01C;
pub const E_BAD_SCHEMA: u32 = 0xC00C_E01F;
pub const E_REQUIRED: u32 = 0xC00C_E020;
pub const E_ONE_ROOT: u32 = 0xC00C_E223;
pub const E_NO_SCHEMA: u32 = 0xC00C_E224;
pub const E_NOT_FOUND: u32 = 0x800C_0006;

// ---- Content models ----

pub enum Re {
    Sym(String),
    Seq(Vec<Re>),
    Alt(Vec<Re>),
    /// (what, at least once, any number of times)
    Rep(Box<Re>, bool, bool),
}

fn occurs(r: Re, once: bool, many: bool) -> Re {
    if once && !many { r } else { Re::Rep(Box::new(r), once, many) }
}

fn merge(a: &mut Vec<usize>, b: &[usize]) {
    for &x in b {
        if !a.contains(&x) {
            a.push(x);
        }
    }
}

pub struct Nfa {
    syms: Vec<String>,
    first: Vec<usize>,
    last: Vec<bool>,
    follow: Vec<Vec<usize>>,
    nullable: bool,
}

/// Where a content model's automaton is: at its start, or at positions.
#[derive(Clone)]
pub struct St {
    start: bool,
    set: Vec<usize>,
}

impl St {
    pub fn new() -> St {
        St { start: true, set: Vec::new() }
    }
}

impl Nfa {
    pub fn new(re: &Re) -> Nfa {
        let mut n = Nfa { syms: Vec::new(), first: Vec::new(), last: Vec::new(), follow: Vec::new(), nullable: false };
        let (f, l, z) = n.build(re);
        for p in l {
            n.last[p] = true;
        }
        n.first = f;
        n.nullable = z;
        n
    }

    fn build(&mut self, re: &Re) -> (Vec<usize>, Vec<usize>, bool) {
        match re {
            Re::Sym(s) => {
                let p = self.syms.len();
                self.syms.push(s.clone());
                self.last.push(false);
                self.follow.push(Vec::new());
                (vec![p], vec![p], false)
            }
            Re::Seq(v) => {
                let (mut f, mut l, mut z) = (Vec::new(), Vec::new(), true);
                for r in v {
                    let (f2, l2, z2) = self.build(r);
                    for &x in &l {
                        merge(&mut self.follow[x], &f2);
                    }
                    if z {
                        merge(&mut f, &f2);
                    }
                    if z2 {
                        merge(&mut l, &l2);
                    } else {
                        l = l2;
                    }
                    z = z && z2;
                }
                (f, l, z)
            }
            Re::Alt(v) => {
                let (mut f, mut l, mut z) = (Vec::new(), Vec::new(), v.is_empty());
                for r in v {
                    let (f2, l2, z2) = self.build(r);
                    merge(&mut f, &f2);
                    merge(&mut l, &l2);
                    z |= z2;
                }
                (f, l, z)
            }
            Re::Rep(r, once, many) => {
                let (f, l, z) = self.build(r);
                if *many {
                    for &x in &l {
                        merge(&mut self.follow[x], &f);
                    }
                }
                (f, l, z || !once)
            }
        }
    }

    fn cands(&self, st: &St) -> Vec<usize> {
        if st.start {
            return self.first.clone();
        }
        let mut c = Vec::new();
        for &p in &st.set {
            merge(&mut c, &self.follow[p]);
        }
        c
    }

    pub fn step(&self, st: &St, sym: &str) -> Option<St> {
        let set: Vec<usize> = self.cands(st).into_iter().filter(|&p| self.syms[p] == sym).collect();
        if set.is_empty() { None } else { Some(St { start: false, set }) }
    }

    pub fn accepts(&self, st: &St) -> bool {
        if st.start { self.nullable } else { st.set.iter().any(|&p| self.last[p]) }
    }

    pub fn expected(&self, st: &St) -> Vec<String> {
        let mut v: Vec<String> = Vec::new();
        for p in self.cands(st) {
            let s = String::from(show(&self.syms[p]));
            if !v.contains(&s) {
                v.push(s);
            }
        }
        v
    }
}

/// A key as a message shows it: an XDR key's local name.
fn show(k: &str) -> &str {
    if k.starts_with('{') { k.rsplit('}').next().unwrap_or(k) } else { k }
}

// ---- Declarations ----

pub enum Cm {
    Empty,
    Any,
    /// Text and these elements (XDR's mixed, DTD's (#PCDATA|a|b)*).
    Mixed(Vec<String>),
    /// XDR's textOnly.
    Text,
    Kids(Nfa),
}

#[derive(Clone)]
pub enum AType {
    Cdata,
    Id,
    Idref,
    Idrefs,
    Entity,
    Entities,
    Nmtoken,
    Nmtokens,
    Enum(Vec<String>),
    Notation(Vec<String>),
    /// An XDR datatype ("" is string) and its dt:values.
    Dt(String, Vec<String>),
}

impl AType {
    /// Its datatype's name, as dataType gives it ("" for plain text).
    pub fn name(&self) -> &str {
        match self {
            AType::Cdata => "",
            AType::Id => "id",
            AType::Idref => "idref",
            AType::Idrefs => "idrefs",
            AType::Entity => "entity",
            AType::Entities => "entities",
            AType::Nmtoken => "nmtoken",
            AType::Nmtokens => "nmtokens",
            AType::Enum(_) => "enumeration",
            AType::Notation(_) => "notation",
            AType::Dt(t, _) => t,
        }
    }
}

#[derive(Clone)]
pub enum Dflt {
    Required,
    Implied,
    Fixed(String),
    Value(String),
}

#[derive(Clone)]
pub struct AttDef {
    pub name: String,
    pub ty: AType,
    pub dflt: Dflt,
    /// Its AttributeType in the schema document (XDR).
    pub node: usize,
}

pub struct ElemDecl {
    /// DTD: the qualified name; XDR: "{namespace}local".
    pub key: String,
    /// None: only an ATTLIST named it.
    pub cm: Option<Cm>,
    pub attrs: Vec<AttDef>,
    /// XDR's model="open".
    pub open: bool,
    /// XDR: the datatype of its text.
    pub dt: String,
    /// Its ElementType in the schema document (XDR).
    pub node: usize,
}

pub struct Schema {
    pub xdr: bool,
    /// XDR: the namespace it is for.
    pub ns: String,
    /// DTD: the document type's name.
    pub root: String,
    pub elems: Vec<ElemDecl>,
    /// XDR: the AttributeTypes at the top (for prefixed attributes).
    pub gattrs: Vec<AttDef>,
    /// DTD: its external subset could not be read.
    pub missing: Option<String>,
    /// DTD: false when part of it was not read (resolveExternals off).
    pub complete: bool,
    /// XDR: the schema document.
    pub doc: *mut Doc,
    held: bool,
}

impl Drop for Schema {
    fn drop(&mut self) {
        if self.held {
            crate::com::doc_release(self.doc);
        }
    }
}

impl Schema {
    fn new(xdr: bool) -> Schema {
        Schema {
            xdr,
            ns: String::new(),
            root: String::new(),
            elems: Vec::new(),
            gattrs: Vec::new(),
            missing: None,
            complete: true,
            doc: core::ptr::null_mut(),
            held: false,
        }
    }

    pub fn key(&self, d: &Doc, e: usize) -> String {
        if self.xdr { format!("{{{}}}{}", d.nodes[e].ns, d.base_name(e)) } else { d.nodes[e].name.clone() }
    }

    pub fn decl(&self, key: &str) -> Option<usize> {
        self.elems.iter().position(|x| x.key == key && x.cm.is_some())
    }

    fn decl_mut(&mut self, name: &str) -> &mut ElemDecl {
        let i = match self.elems.iter().position(|x| x.key == name) {
            Some(i) => i,
            None => {
                self.elems.push(ElemDecl { key: name.into(), cm: None, attrs: Vec::new(), open: false, dt: String::new(), node: NONE });
                self.elems.len() - 1
            }
        };
        &mut self.elems[i]
    }

    /// The declaration of one of an element's attributes.
    pub fn att(&self, d: &Doc, i: usize, a: usize) -> Option<&AttDef> {
        let decl = &self.elems[i];
        let name = &d.nodes[a].name;
        if !self.xdr {
            return decl.attrs.iter().find(|x| x.name == *name);
        }
        let ns = &d.nodes[a].ns;
        let local = d.base_name(a);
        if ns.is_empty() {
            decl.attrs.iter().find(|x| x.name == local)
        } else if *ns == self.ns {
            self.gattrs.iter().find(|x| x.name == local)
        } else {
            None
        }
    }
}

// ---- DTDs ----

/// Text by URL.
pub type Loader<'a> = &'a dyn Fn(&str) -> Option<String>;

fn is_space(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\n' | '\r')
}

pub fn is_name(s: &str) -> bool {
    let mut it = s.chars();
    it.next().is_some_and(crate::parse::name_start) && it.all(crate::parse::name_char)
}

fn is_nmtoken(s: &str) -> bool {
    !s.is_empty() && s.chars().all(crate::parse::name_char)
}

/// Character references in a literal.
fn char_refs(raw: &str) -> String {
    let mut out = String::new();
    let mut rest = raw;
    while let Some(k) = rest.find("&#") {
        out.push_str(&rest[..k]);
        let tail = &rest[k + 2..];
        let Some(e) = tail.find(';') else {
            out.push_str("&#");
            rest = tail;
            continue;
        };
        let num = &tail[..e];
        let v = if let Some(h) = num.strip_prefix('x') { u32::from_str_radix(h, 16).ok() } else { num.parse().ok() };
        out.push(v.and_then(char::from_u32).unwrap_or('\u{fffd}'));
        rest = &tail[e + 1..];
    }
    out.push_str(rest);
    out
}

/// An external entity's text without its text declaration.
fn strip_decl(t: String) -> String {
    let t = t.strip_prefix('\u{feff}').map(String::from).unwrap_or(t);
    if t.starts_with("<?xml") {
        if let Some(e) = t.find("?>") {
            return t[e + 2..].into();
        }
    }
    t
}

/// A declaration's tokens.
struct L {
    c: Vec<char>,
    i: usize,
}

impl L {
    fn new(s: &str) -> L {
        L { c: s.chars().collect(), i: 0 }
    }
    fn ws(&mut self) {
        while self.c.get(self.i).is_some_and(|&c| is_space(c)) {
            self.i += 1;
        }
    }
    fn peek(&self) -> Option<char> {
        self.c.get(self.i).copied()
    }
    fn end(&self) -> bool {
        self.i >= self.c.len()
    }
    fn eat(&mut self, c: char) -> bool {
        if self.peek() == Some(c) {
            self.i += 1;
            true
        } else {
            false
        }
    }
    fn eat_str(&mut self, s: &str) -> bool {
        let n = s.chars().count();
        if self.c.len() >= self.i + n && self.c[self.i..self.i + n].iter().copied().eq(s.chars()) {
            self.i += n;
            true
        } else {
            false
        }
    }
    fn word(&mut self) -> String {
        let st = self.i;
        while self.peek().is_some_and(|c| crate::parse::name_char(c) || c == '#') {
            self.i += 1;
        }
        self.c[st..self.i].iter().collect()
    }
    fn name(&mut self) -> Result<String, String> {
        let w = self.word();
        if w.is_empty() { Err(bad()) } else { Ok(w) }
    }
    fn lit(&mut self) -> Result<String, String> {
        let q = match self.peek() {
            Some(q @ ('"' | '\'')) => q,
            _ => return Err(String::from("A string literal was expected, but no opening quote character was found.")),
        };
        self.i += 1;
        let st = self.i;
        while self.peek().is_some_and(|c| c != q) {
            self.i += 1;
        }
        if self.end() {
            return Err(String::from("A string literal was not closed."));
        }
        let s = self.c[st..self.i].iter().collect();
        self.i += 1;
        Ok(s)
    }
}

fn bad() -> String {
    String::from("Invalid syntax in the DOCTYPE declaration.")
}

fn find(t: &str, from: usize, pat: &str) -> Result<usize, String> {
    t.get(from..).and_then(|r| r.find(pat)).map(|k| from + k).ok_or_else(|| String::from("A declaration was not closed."))
}

/// The `>` that ends a declaration (quotes respected).
fn decl_end(t: &str, from: usize) -> Result<usize, String> {
    let mut q = 0u8;
    for (k, &b) in t.as_bytes()[from..].iter().enumerate() {
        if q != 0 {
            if b == q {
                q = 0;
            }
        } else if b == b'"' || b == b'\'' {
            q = b;
        } else if b == b'>' {
            return Ok(from + k);
        }
    }
    Err(String::from("A declaration was not closed."))
}

struct Dp<'a> {
    s: Schema,
    pes: Vec<(String, String)>,
    ents: &'a mut Vec<(String, String)>,
    ld: Loader<'a>,
    resolve: bool,
    depth: u32,
}

/// A document type's DTD: its internal subset, then the external one at
/// `ext` (read when `resolve`). Its general entities go to `ents` (the
/// first declaration of a name holds).
pub fn dtd(root: &str, internal: &str, ext: Option<&str>, resolve: bool, ld: Loader, ents: &mut Vec<(String, String)>) -> Result<Schema, String> {
    let mut p = Dp { s: Schema::new(false), pes: Vec::new(), ents, ld, resolve, depth: 0 };
    p.s.root = root.into();
    p.run(internal, "")?;
    if let Some(url) = ext {
        if !resolve {
            p.s.complete = false;
        } else {
            match (p.ld)(url) {
                Some(t) => p.run(&strip_decl(t), url)?,
                None => {
                    p.s.complete = false;
                    p.s.missing = Some(url.into());
                }
            }
        }
    }
    Ok(p.s)
}

impl Dp<'_> {
    fn pe(&self, name: &str) -> Option<String> {
        self.pes.iter().find(|(n, _)| n == name).map(|(_, v)| v.clone())
    }

    fn run(&mut self, t: &str, base: &str) -> Result<(), String> {
        self.depth += 1;
        if self.depth > 32 {
            return Err(String::from("Parameter entities are nested too deeply."));
        }
        let b = t.as_bytes();
        let mut i = 0;
        while i < b.len() {
            let c = b[i];
            if c.is_ascii_whitespace() {
                i += 1;
                continue;
            }
            let r = &t[i..];
            if r.starts_with("<!--") {
                i = find(t, i + 4, "-->")? + 3;
            } else if r.starts_with("<?") {
                i = find(t, i + 2, "?>")? + 2;
            } else if r.starts_with("<![") {
                let k = find(t, i + 3, "[")?;
                let kw = self.expand(&t[i + 3..k])?;
                let mut depth = 1;
                let mut j = k + 1;
                loop {
                    if j >= b.len() {
                        return Err(String::from("A conditional section was not closed."));
                    }
                    if t[j..].starts_with("<![") {
                        depth += 1;
                        j += 3;
                    } else if t[j..].starts_with("]]>") {
                        depth -= 1;
                        if depth == 0 {
                            break;
                        }
                        j += 3;
                    } else {
                        j += 1;
                    }
                }
                if kw.trim() == "INCLUDE" {
                    let inner = String::from(&t[k + 1..j]);
                    self.run(&inner, base)?;
                }
                i = j + 3;
            } else if r.starts_with("<!") {
                let j = decl_end(t, i + 2)?;
                let raw = String::from(&t[i + 2..j]);
                self.decl(&raw, base)?;
                i = j + 1;
            } else if c == b'%' {
                let j = find(t, i + 1, ";")?;
                let name = &t[i + 1..j];
                match self.pe(name) {
                    Some(v) => self.run(&v, base)?,
                    None => self.s.complete = false,
                }
                i = j + 1;
            } else {
                return Err(bad());
            }
        }
        self.depth -= 1;
        Ok(())
    }

    /// Parameter entity references (outside literals) replaced.
    fn expand(&mut self, s: &str) -> Result<String, String> {
        if !s.contains('%') {
            return Ok(s.into());
        }
        self.depth += 1;
        if self.depth > 32 {
            return Err(String::from("Parameter entities are nested too deeply."));
        }
        let c: Vec<char> = s.chars().collect();
        let mut out = String::new();
        let mut q: Option<char> = None;
        let mut i = 0;
        while i < c.len() {
            let ch = c[i];
            if let Some(qc) = q {
                if ch == qc {
                    q = None;
                }
                out.push(ch);
                i += 1;
                continue;
            }
            if ch == '"' || ch == '\'' {
                q = Some(ch);
            } else if ch == '%' && c.get(i + 1).is_some_and(|&n| crate::parse::name_start(n)) {
                let mut j = i + 1;
                while j < c.len() && c[j] != ';' {
                    j += 1;
                }
                let name: String = c[i + 1..j].iter().collect();
                let Some(v) = self.pe(&name) else { return Err(format!("Reference to undefined entity '{name}'.")) };
                let e = self.expand(&v)?;
                out.push(' ');
                out.push_str(&e);
                out.push(' ');
                i = j + 1;
                continue;
            }
            out.push(ch);
            i += 1;
        }
        self.depth -= 1;
        Ok(out)
    }

    fn decl(&mut self, raw: &str, base: &str) -> Result<(), String> {
        if let Some(rest) = raw.strip_prefix("ENTITY") {
            return self.entity(rest, base);
        }
        if let Some(rest) = raw.strip_prefix("ELEMENT") {
            let e = self.expand(rest)?;
            return self.element(&e);
        }
        if let Some(rest) = raw.strip_prefix("ATTLIST") {
            let e = self.expand(rest)?;
            return self.attlist(&e);
        }
        if raw.starts_with("NOTATION") {
            return Ok(());
        }
        Err(bad())
    }

    fn entity(&mut self, rest: &str, base: &str) -> Result<(), String> {
        let mut l = L::new(rest);
        l.ws();
        let pe = l.eat('%');
        l.ws();
        let name = l.name()?;
        l.ws();
        let value = if matches!(l.peek(), Some('"' | '\'')) {
            let v = l.lit()?;
            // Parameter entities in a literal (the external subset's).
            let mut v2 = String::new();
            let mut rest = v.as_str();
            while let Some(k) = rest.find('%') {
                v2.push_str(&rest[..k]);
                let tail = &rest[k + 1..];
                match tail.find(';') {
                    Some(e) if is_name(&tail[..e]) => {
                        v2.push_str(&self.pe(&tail[..e]).unwrap_or_default());
                        rest = &tail[e + 1..];
                    }
                    _ => {
                        v2.push('%');
                        rest = tail;
                    }
                }
            }
            v2.push_str(rest);
            Some(char_refs(&v2))
        } else {
            let sys = if l.eat_str("SYSTEM") {
                l.ws();
                l.lit()?
            } else if l.eat_str("PUBLIC") {
                l.ws();
                l.lit()?;
                l.ws();
                l.lit()?
            } else {
                return Err(bad());
            };
            l.ws();
            if l.eat_str("NDATA") {
                None
            } else if !self.resolve {
                if pe {
                    self.s.complete = false;
                }
                None
            } else {
                let url = crate::xslt::resolve(base, &sys);
                match (self.ld)(&url) {
                    Some(t) => Some(strip_decl(t)),
                    None => {
                        if pe {
                            self.s.complete = false;
                        }
                        None
                    }
                }
            }
        };
        let Some(v) = value else { return Ok(()) };
        let list = if pe { &mut self.pes } else { &mut *self.ents };
        if !list.iter().any(|(n, _)| *n == name) {
            list.push((name, v));
        }
        Ok(())
    }

    fn element(&mut self, text: &str) -> Result<(), String> {
        let mut l = L::new(text);
        l.ws();
        let name = l.name()?;
        l.ws();
        let cm = if l.eat_str("EMPTY") {
            Cm::Empty
        } else if l.eat_str("ANY") {
            Cm::Any
        } else if l.eat('(') {
            l.ws();
            if l.eat_str("#PCDATA") {
                let mut names = Vec::new();
                loop {
                    l.ws();
                    if l.eat(')') {
                        break;
                    }
                    if !l.eat('|') {
                        return Err(bad());
                    }
                    l.ws();
                    names.push(l.name()?);
                }
                l.eat('*');
                Cm::Mixed(names)
            } else {
                let re = group(&mut l)?;
                Cm::Kids(Nfa::new(&re))
            }
        } else {
            return Err(bad());
        };
        let d = self.s.decl_mut(&name);
        if d.cm.is_none() {
            d.cm = Some(cm);
        }
        Ok(())
    }

    fn attlist(&mut self, text: &str) -> Result<(), String> {
        let mut l = L::new(text);
        l.ws();
        let el = l.name()?;
        loop {
            l.ws();
            if l.end() {
                break;
            }
            let an = l.name()?;
            l.ws();
            let ty = if l.eat('(') {
                AType::Enum(list(&mut l)?)
            } else {
                match l.word().as_str() {
                    "CDATA" => AType::Cdata,
                    "ID" => AType::Id,
                    "IDREF" => AType::Idref,
                    "IDREFS" => AType::Idrefs,
                    "ENTITY" => AType::Entity,
                    "ENTITIES" => AType::Entities,
                    "NMTOKEN" => AType::Nmtoken,
                    "NMTOKENS" => AType::Nmtokens,
                    "NOTATION" => {
                        l.ws();
                        if !l.eat('(') {
                            return Err(bad());
                        }
                        AType::Notation(list(&mut l)?)
                    }
                    _ => return Err(bad()),
                }
            };
            l.ws();
            let dflt = if l.eat_str("#REQUIRED") {
                Dflt::Required
            } else if l.eat_str("#IMPLIED") {
                Dflt::Implied
            } else {
                let fixed = l.eat_str("#FIXED");
                l.ws();
                let v = self.attr_value(&l.lit()?, &ty);
                if fixed { Dflt::Fixed(v) } else { Dflt::Value(v) }
            };
            let d = self.s.decl_mut(&el);
            if !d.attrs.iter().any(|a| a.name == an) {
                d.attrs.push(AttDef { name: an, ty, dflt, node: NONE });
            }
        }
        Ok(())
    }

    /// A default value as the attribute would hold it.
    fn attr_value(&self, raw: &str, ty: &AType) -> String {
        let mut out = String::new();
        let mut rest = raw;
        while let Some(k) = rest.find('&') {
            out.push_str(&rest[..k]);
            let tail = &rest[k..];
            let Some(e) = tail.find(';') else {
                out.push_str(tail);
                rest = "";
                break;
            };
            let r = &tail[1..e];
            match r {
                "lt" => out.push('<'),
                "gt" => out.push('>'),
                "amp" => out.push('&'),
                "apos" => out.push('\''),
                "quot" => out.push('"'),
                _ if r.starts_with('#') => out.push_str(&char_refs(&tail[..e + 1])),
                _ => match self.ents.iter().find(|(n, _)| n == r) {
                    Some((_, v)) => out.push_str(v),
                    None => out.push_str(&tail[..e + 1]),
                },
            }
            rest = &tail[e + 1..];
        }
        out.push_str(rest);
        let out: String = out.chars().map(|c| if is_space(c) { ' ' } else { c }).collect();
        normalize(out, ty)
    }
}

/// A non-CDATA attribute's value: spaces collapsed.
pub fn normalize(v: String, ty: &AType) -> String {
    if matches!(ty, AType::Cdata | AType::Dt(..)) {
        return v;
    }
    v.split(' ').filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" ")
}

fn list(l: &mut L) -> Result<Vec<String>, String> {
    let mut v = Vec::new();
    loop {
        l.ws();
        v.push(l.name()?);
        l.ws();
        if l.eat(')') {
            return Ok(v);
        }
        if !l.eat('|') {
            return Err(bad());
        }
    }
}

/// A parenthesized content particle, its `(` read.
fn group(l: &mut L) -> Result<Re, String> {
    let mut items = vec![cp(l)?];
    let mut sep = None;
    loop {
        l.ws();
        if l.eat(')') {
            break;
        }
        let c = l.peek();
        if c == Some('|') || c == Some(',') {
            l.i += 1;
            if sep.is_some() && sep != c {
                return Err(bad());
            }
            sep = c;
            items.push(cp(l)?);
        } else {
            return Err(bad());
        }
    }
    let re = if sep == Some('|') { Re::Alt(items) } else { Re::Seq(items) };
    Ok(modifier(l, re))
}

fn cp(l: &mut L) -> Result<Re, String> {
    l.ws();
    if l.eat('(') {
        return group(l);
    }
    let n = l.name()?;
    Ok(modifier(l, Re::Sym(n)))
}

fn modifier(l: &mut L, r: Re) -> Re {
    if l.eat('?') {
        occurs(r, false, false)
    } else if l.eat('*') {
        occurs(r, false, true)
    } else if l.eat('+') {
        occurs(r, true, true)
    } else {
        r
    }
}

// ---- XDR schemas ----

type SR<T> = Result<T, (u32, String)>;

fn xkids(d: &Doc, n: usize) -> Vec<(usize, String)> {
    d.nodes[n].children.iter().copied().filter(|&c| d.kind(c) == ELEMENT && d.nodes[c].ns == XDR_NS).map(|c| (c, d.base_name(c))).collect()
}

fn xattr(d: &Doc, n: usize, name: &str) -> Option<String> {
    let a = d.attr(n, name);
    if a == NONE { None } else { Some(d.nodes[a].value.clone()) }
}

fn dt_attr(d: &Doc, n: usize, local: &str) -> Option<String> {
    let a = d.attr_ns(n, local, DT_NS);
    if a == NONE { None } else { Some(d.nodes[a].value.clone()) }
}

/// The XDR schema whose Schema element is `root` in `dp`, for `ns`.
/// `held`: it keeps the document.
pub fn xdr(dp: *mut Doc, root: usize, ns: &str, held: bool) -> SR<Schema> {
    let d = unsafe { &*dp };
    if root == NONE || d.kind(root) != ELEMENT || d.nodes[root].ns != XDR_NS || d.base_name(root) != "Schema" {
        return Err((E_BAD_SCHEMA, String::from("Incorrect definition for the root element in schema.")));
    }
    let mut s = Schema::new(true);
    s.ns = ns.into();
    let mut ets = Vec::new();
    for (c, l) in xkids(d, root) {
        match l.as_str() {
            "AttributeType" => s.gattrs.push(attr_type(d, c)?),
            "ElementType" => ets.push(c),
            _ => {}
        }
    }
    let names: Vec<String> = ets.iter().map(|&e| xattr(d, e, "name").unwrap_or_default()).collect();
    for &e in &ets {
        let decl = elem_type(d, e, ns, &names, &s.gattrs)?;
        s.elems.push(decl);
    }
    if held {
        crate::com::doc_hold(dp);
    }
    s.doc = dp;
    s.held = held;
    Ok(s)
}

fn attr_type(d: &Doc, n: usize) -> SR<AttDef> {
    let Some(name) = xattr(d, n, "name") else {
        return Err((E_BAD_SCHEMA, String::from("The AttributeType declaration must have a name attribute.")));
    };
    let ty = dt_attr(d, n, "type").unwrap_or_default();
    if !ty.is_empty() && !crate::dt::known(&ty) {
        return Err((E_BAD_SCHEMA, format!("Invalid data type '{ty}'.")));
    }
    let vals: Vec<String> = dt_attr(d, n, "values").unwrap_or_default().split_whitespace().map(String::from).collect();
    let req = xattr(d, n, "required").as_deref() == Some("yes");
    let dflt = match (req, xattr(d, n, "default")) {
        (true, _) => Dflt::Required,
        (false, Some(v)) => Dflt::Value(v),
        _ => Dflt::Implied,
    };
    Ok(AttDef { name, ty: AType::Dt(ty, vals), dflt, node: n })
}

fn elem_type(d: &Doc, e: usize, ns: &str, names: &[String], gattrs: &[AttDef]) -> SR<ElemDecl> {
    let Some(name) = xattr(d, e, "name") else {
        return Err((E_BAD_SCHEMA, String::from("The ElementType declaration must have a name attribute.")));
    };
    let kids = xkids(d, e);
    let mut dt = dt_attr(d, e, "type").unwrap_or_default();
    if dt.is_empty() {
        if let Some(&(c, _)) = kids.iter().find(|(_, l)| l == "datatype") {
            dt = dt_attr(d, c, "type").unwrap_or_default();
        }
    }
    if !dt.is_empty() && !crate::dt::known(&dt) {
        return Err((E_BAD_SCHEMA, format!("Invalid data type '{dt}'.")));
    }
    let mut content = xattr(d, e, "content").unwrap_or_else(|| String::from("mixed"));
    if !dt.is_empty() {
        content = String::from("textOnly");
    }
    let order = xattr(d, e, "order").unwrap_or_else(|| String::from(if content == "mixed" { "many" } else { "seq" }));
    let open = xattr(d, e, "model").as_deref() != Some("closed");
    let mut local = Vec::new();
    for (c, l) in &kids {
        if l == "AttributeType" {
            local.push(attr_type(d, *c)?);
        }
    }
    let mut attrs: Vec<AttDef> = Vec::new();
    let mut parts = Vec::new();
    for (c, l) in &kids {
        match l.as_str() {
            "attribute" => {
                let t = xattr(d, *c, "type").unwrap_or_default();
                let Some(def) = local.iter().chain(gattrs.iter()).find(|a| a.name == t) else {
                    return Err((E_BAD_SCHEMA, format!("Reference to undeclared attribute type '{t}'.")));
                };
                let mut def = def.clone();
                match xattr(d, *c, "required").as_deref() {
                    Some("yes") => def.dflt = Dflt::Required,
                    Some("no") if matches!(def.dflt, Dflt::Required) => def.dflt = Dflt::Implied,
                    _ => {}
                }
                if let Some(v) = xattr(d, *c, "default") {
                    if !matches!(def.dflt, Dflt::Required) {
                        def.dflt = Dflt::Value(v);
                    }
                }
                attrs.push(def);
            }
            "element" | "group" => parts.push(particle(d, *c, l, ns, names)?),
            _ => {}
        }
    }
    let key = format!("{{{ns}}}{name}");
    let cm = match content.as_str() {
        "empty" => Cm::Empty,
        "textOnly" => Cm::Text,
        "eltOnly" => Cm::Kids(Nfa::new(&model(&order, parts))),
        "mixed" => {
            let mut v = Vec::new();
            for p in &parts {
                syms(p, &mut v);
            }
            Cm::Mixed(v)
        }
        _ => return Err((E_BAD_SCHEMA, format!("Invalid value '{content}' for the content attribute."))),
    };
    Ok(ElemDecl { key, cm: Some(cm), attrs, open, dt, node: e })
}

fn syms(r: &Re, v: &mut Vec<String>) {
    match r {
        Re::Sym(s) => {
            if !v.contains(s) {
                v.push(s.clone());
            }
        }
        Re::Seq(x) | Re::Alt(x) => x.iter().for_each(|r| syms(r, v)),
        Re::Rep(r, _, _) => syms(r, v),
    }
}

fn model(order: &str, parts: Vec<Re>) -> Re {
    match order {
        "one" => Re::Alt(parts),
        "many" => Re::Rep(Box::new(Re::Alt(parts)), false, true),
        _ => Re::Seq(parts),
    }
}

fn particle(d: &Doc, c: usize, kind: &str, ns: &str, names: &[String]) -> SR<Re> {
    let once = xattr(d, c, "minOccurs").as_deref() != Some("0");
    let many = xattr(d, c, "maxOccurs").as_deref() == Some("*");
    if kind == "group" {
        let order = xattr(d, c, "order").unwrap_or_else(|| String::from("seq"));
        let mut parts = Vec::new();
        for (k, l) in xkids(d, c) {
            if l == "element" || l == "group" {
                parts.push(particle(d, k, &l, ns, names)?);
            }
        }
        return Ok(occurs(model(&order, parts), once, many));
    }
    let t = xattr(d, c, "type").unwrap_or_default();
    let key = match t.find(':') {
        Some(i) => {
            let Some(other) = d.lookup_ns(c, &t[..i]) else {
                return Err((E_BAD_SCHEMA, format!("Reference to undeclared namespace prefix: '{}'.", &t[..i])));
            };
            format!("{{{other}}}{}", &t[i + 1..])
        }
        None => {
            if !names.contains(&t) {
                return Err((E_ELEM_UNDEFINED, format!("Reference to undeclared element: '{t}'.")));
            }
            format!("{{{ns}}}{t}")
        }
    };
    Ok(occurs(Re::Sym(key), once, many))
}

// ---- Loading the x-schema: schemas ----

pub struct VErr {
    pub code: u32,
    pub reason: String,
    /// Where in the source text (on loading).
    pub at: Option<u32>,
}

type Pos<'a> = Option<&'a [(usize, u32, u32)]>;

fn at(pos: Pos, n: usize, end: bool) -> Option<u32> {
    let p = pos?;
    let i = p.binary_search_by(|x| x.0.cmp(&n)).ok()?;
    Some(if end { p[i].2 } else { p[i].1 })
}

/// The elements under `n`, in document order.
fn elements(d: &Doc, n: usize) -> Vec<usize> {
    let mut out = Vec::new();
    let mut stack: Vec<usize> = d.nodes[n].children.iter().rev().copied().collect();
    while let Some(x) = stack.pop() {
        if d.kind(x) == ELEMENT {
            out.push(x);
            stack.extend(d.nodes[x].children.iter().rev().copied());
        }
    }
    out
}

/// Loads the XDR schemas the document's x-schema: namespaces name.
pub fn load_xschemas(dp: *mut Doc, pos: Pos) -> Result<(), VErr> {
    let d = unsafe { &mut *dp };
    for e in elements(d, 0) {
        let ns = d.nodes[e].ns.clone();
        if !ns.starts_with("x-schema:") || d.xschemas.iter().any(|(n, _)| *n == ns) {
            continue;
        }
        let spec = &ns[9..];
        let fail = |code: u32, why: String| Err(VErr { code, reason: format!("Error while parsing \"{ns}\". {why}"), at: at(pos, e, false) });
        let lost = || String::from("The system cannot locate the object specified.");
        let s = if let Some(id) = spec.strip_prefix('#') {
            // A schema in the document itself.
            let Some(r) = elements(d, 0).into_iter().find(|&x| d.nodes[x].ns == XDR_NS && d.base_name(x) == "Schema" && xattr(d, x, "id").as_deref() == Some(id)) else {
                return fail(E_NOT_FOUND, lost());
            };
            xdr(dp, r, &ns, false)
        } else {
            let url = crate::xslt::resolve(&d.url, spec);
            let Some(text) = crate::docm::fetch_text(&url) else { return fail(E_NOT_FOUND, lost()) };
            let nd = crate::com::new_doc();
            crate::com::doc_hold(nd);
            let t = unsafe { &mut *nd };
            t.url = url.clone();
            let r = match crate::parse::parse(t, &text, &url) {
                Ok(()) => xdr(nd, t.document_element(), &ns, true),
                Err(pe) => Err((pe.code, String::from(pe.reason.trim_end()))),
            };
            crate::com::doc_release(nd);
            r
        };
        match s {
            Ok(s) => d.xschemas.push((ns.clone(), Rc::new(s))),
            Err((code, why)) => return fail(code, why),
        }
    }
    Ok(())
}

/// The XDR schemas that hold for the document: its x-schema: ones and
/// its schemas collection's.
fn xdrs(d: &Doc) -> Vec<(String, Rc<Schema>)> {
    let mut v = d.xschemas.clone();
    for (ns, s) in crate::scoll::items(d.schemas) {
        if !v.iter().any(|(n, _)| *n == ns) {
            v.push((ns, s));
        }
    }
    v
}

/// The schema and declaration of an element.
pub fn decl_of(d: &Doc, e: usize) -> Option<(Rc<Schema>, usize)> {
    if d.kind(e) != ELEMENT {
        return None;
    }
    let s = match &d.dtd {
        Some(s) => s.clone(),
        None => {
            let ns = &d.nodes[e].ns;
            xdrs(d).into_iter().find(|(n, _)| n == ns)?.1
        }
    };
    let i = s.decl(&s.key(d, e))?;
    Some((s, i))
}

/// The declaration of an attribute.
pub fn att_of(d: &Doc, a: usize) -> Option<(Rc<Schema>, AttDef)> {
    let e = d.nodes[a].parent;
    if d.kind(a) != ATTRIBUTE || e == NONE {
        return None;
    }
    let (s, i) = decl_of(d, e)?;
    let def = s.att(d, i, a)?.clone();
    Some((s, def))
}

/// nodeFromID: the element with this ID.
pub fn find_id(d: &Doc, id: &str) -> usize {
    for e in elements(d, 0) {
        for &a in &d.nodes[e].attrs {
            if d.nodes[a].value == id {
                if let Some((_, def)) = att_of(d, a) {
                    if def.ty.name() == "id" {
                        return e;
                    }
                }
            }
        }
    }
    NONE
}

// ---- Validating ----

struct V<'a> {
    d: &'a mut Doc,
    dtd: Option<Rc<Schema>>,
    xs: Vec<(String, Rc<Schema>)>,
    pos: Pos<'a>,
    ids: Vec<String>,
    refs: Vec<(String, String, usize)>,
    defaults: bool,
}

/// validateOnParse: checks the document just parsed (`pos`: where its
/// nodes were in the text); its schemas' defaults are added.
pub fn on_load(dp: *mut Doc, pos: &[(usize, u32, u32)]) -> Result<(), VErr> {
    load_xschemas(dp, Some(pos))?;
    let d = unsafe { &mut *dp };
    let dtd = d.dtd.clone().filter(|s| s.complete);
    let xs = xdrs(d);
    if dtd.is_none() && xs.is_empty() {
        return Ok(());
    }
    V { d, dtd, xs, pos: Some(pos), ids: Vec::new(), refs: Vec::new(), defaults: true }.run(0)
}

/// validate (`n` 0) and validateNode.
pub fn check(dp: *mut Doc, n: usize) -> Result<(), VErr> {
    let fail = |code, reason: &str| Err(VErr { code, reason: reason.into(), at: None });
    load_xschemas(dp, None)?;
    let d = unsafe { &mut *dp };
    let dtd = d.dtd.clone().filter(|s| s.complete);
    let xs = xdrs(d);
    if dtd.is_none() && xs.is_empty() {
        return fail(E_NO_SCHEMA, "Validate failed because a DTD/Schema was not specified in the document.");
    }
    if n == 0 && d.document_element() == NONE {
        return fail(E_ONE_ROOT, "Validate failed because the document does not contain exactly one root node.");
    }
    if n != 0 && d.kind(n) != ELEMENT {
        return fail(E_INVALID_CONTENT, "Validate failed because the node is not an element or a document.");
    }
    let mut v = V { d, dtd, xs, pos: None, ids: Vec::new(), refs: Vec::new(), defaults: false };
    if n != 0 {
        // The document's IDs, for its IDREFs.
        for e in elements(v.d, 0) {
            for &a in &v.d.nodes[e].attrs {
                if att_of(v.d, a).is_some_and(|(_, def)| def.ty.name() == "id") {
                    v.ids.push(v.d.nodes[a].value.clone());
                }
            }
        }
    }
    v.run(n)
}

impl V<'_> {
    fn fail<T>(&self, code: u32, reason: String, n: usize, end: bool) -> Result<T, VErr> {
        Err(VErr { code, reason, at: at(self.pos, n, end) })
    }

    fn schema_for(&self, e: usize) -> Option<Rc<Schema>> {
        if let Some(s) = &self.dtd {
            return Some(s.clone());
        }
        let ns = &self.d.nodes[e].ns;
        self.xs.iter().find(|(n, _)| n == ns).map(|x| x.1.clone())
    }

    fn run(&mut self, top: usize) -> Result<(), VErr> {
        let els: Vec<usize> = if top == 0 {
            self.d.nodes[0].children.iter().copied().filter(|&c| self.d.kind(c) == ELEMENT).collect()
        } else {
            vec![top]
        };
        if top == 0 {
            if let (Some(s), Some(&r)) = (&self.dtd, els.first()) {
                if self.d.nodes[r].name != s.root {
                    return self.fail(E_ROOT_NAME, String::from("The name of the top most element must match the name of the DOCTYPE declaration."), r, false);
                }
            }
        }
        for e in els {
            self.elem(e)?;
        }
        for (id, an, e) in core::mem::take(&mut self.refs) {
            if !self.ids.contains(&id) {
                return self.fail(E_IDREF, format!("The attribute '{an}' references the ID '{id}' which is not defined anywhere in the document."), e, false);
            }
        }
        Ok(())
    }

    fn elem(&mut self, e: usize) -> Result<(), VErr> {
        let sch = self.schema_for(e);
        let di = match &sch {
            None => None,
            Some(s) => match s.decl(&s.key(self.d, e)) {
                Some(i) => Some(i),
                None => {
                    let n = self.d.nodes[e].name.clone();
                    return self.fail(E_UNDECLARED, format!("The element '{n}' is used but not declared in the DTD/Schema."), e, false);
                }
            },
        };
        let decl = match (&sch, di) {
            (Some(s), Some(i)) => Some((s.clone(), i)),
            _ => None,
        };
        if let Some((s, i)) = &decl {
            self.attrs(e, s, *i)?;
        }
        let kids = self.d.nodes[e].children.clone();
        let mut st = St::new();
        for c in kids {
            match self.d.kind(c) {
                ELEMENT => {
                    if let Some((s, i)) = &decl {
                        self.child(s, *i, &mut st, c)?;
                    }
                    self.elem(c)?;
                }
                TEXT | CDATA => {
                    if let Some((s, i)) = &decl {
                        let empty = matches!(s.elems[*i].cm, Some(Cm::Empty) | Some(Cm::Kids(_)));
                        if empty && !self.d.nodes[c].value.chars().all(is_space) && !(s.xdr && s.elems[*i].open) {
                            let at = if at(self.pos, c, false).is_some() { c } else { e };
                            return self.fail(E_ILLEGAL_TEXT, String::from("Text is not allowed in this element according to the DTD/Schema."), at, false);
                        }
                    }
                }
                _ => {}
            }
        }
        if let Some((s, i)) = &decl {
            let d = &s.elems[*i];
            if let Some(Cm::Kids(n)) = &d.cm {
                if !n.accepts(&st) {
                    let exp = n.expected(&st).join(", ");
                    return self.fail(E_NOT_COMPLETE, format!("Element content is incomplete according to the DTD/Schema.\r\nExpecting: {exp}."), e, true);
                }
            }
            if !d.dt.is_empty() {
                let v = self.d.text(e);
                if !crate::dt::valid(&d.dt, &v) {
                    let n = self.d.nodes[e].name.clone();
                    let dt = d.dt.clone();
                    return self.fail(E_ATTR_VALUE, format!("The element '{n}' has an invalid value according to its data type '{dt}'."), e, true);
                }
                if dt_kind(&d.dt) {
                    let (dt, n) = (d.dt.clone(), self.d.nodes[e].name.clone());
                    self.idvalue(&dt, v.trim(), &n, e)?;
                }
            }
        }
        Ok(())
    }

    fn child(&mut self, s: &Schema, i: usize, st: &mut St, c: usize) -> Result<(), VErr> {
        let decl = &s.elems[i];
        let k = s.key(self.d, c);
        let lenient = s.xdr && decl.open && (self.d.nodes[c].ns != s.ns || s.decl(&k).is_some());
        let exp: Vec<String> = match decl.cm.as_ref() {
            None | Some(Cm::Any) => return Ok(()),
            Some(Cm::Mixed(names)) => {
                if names.contains(&k) || lenient {
                    return Ok(());
                }
                let mut v = vec![String::from("#PCDATA")];
                v.extend(names.iter().map(|n| String::from(show(n))));
                v
            }
            Some(Cm::Kids(n)) => match n.step(st, &k) {
                Some(next) => {
                    *st = next;
                    return Ok(());
                }
                None if lenient => return Ok(()),
                None => n.expected(st),
            },
            Some(Cm::Empty) | Some(Cm::Text) => {
                if lenient {
                    return Ok(());
                }
                Vec::new()
            }
        };
        let mut msg = String::from("Element content is invalid according to the DTD/Schema.");
        if !exp.is_empty() {
            msg.push_str(&format!("\r\nExpecting: {}.", exp.join(", ")));
        }
        self.fail(E_INVALID_CONTENT, msg, c, false)
    }

    fn attrs(&mut self, e: usize, s: &Schema, i: usize) -> Result<(), VErr> {
        let decl = &s.elems[i];
        for a in self.d.nodes[e].attrs.clone() {
            let name = self.d.nodes[a].name.clone();
            let ns = self.d.nodes[a].ns.clone();
            if ns == XMLNS_URI || name.starts_with("xml:") || (s.xdr && ns == DT_NS) {
                continue;
            }
            let Some(def) = s.att(self.d, i, a) else {
                if s.xdr && (decl.open || (!ns.is_empty() && ns != s.ns)) {
                    continue;
                }
                return self.fail(E_ATTR_UNDEFINED, format!("The attribute '{name}' on this element is not defined in the DTD/Schema."), e, false);
            };
            let v = self.d.nodes[a].value.clone();
            self.value(e, &name, def, &v)?;
        }
        for def in &decl.attrs {
            if self.d.attr(e, &def.name) != NONE {
                continue;
            }
            match &def.dflt {
                Dflt::Required => {
                    return self.fail(E_REQUIRED, format!("Required attribute '{}' is missing.", def.name), e, false);
                }
                Dflt::Value(v) | Dflt::Fixed(v) => {
                    if self.defaults {
                        let a = self.d.set_attr(e, &def.name, v);
                        self.d.defaulted.push(a);
                        if def.ty.name() == "id" {
                            self.ids.push(v.clone());
                        }
                    }
                }
                Dflt::Implied => {}
            }
        }
        Ok(())
    }

    fn value(&mut self, e: usize, name: &str, def: &AttDef, v: &str) -> Result<(), VErr> {
        if let Dflt::Fixed(f) = &def.dflt {
            if v != f {
                return self.fail(E_ATTR_FIXED, format!("The attribute '{name}' has a value which does not match the fixed value defined in the DTD/Schema."), e, false);
            }
        }
        let ok = match &def.ty {
            AType::Cdata => true,
            AType::Entity => is_name(v),
            AType::Entities => v.split_whitespace().all(is_name) && !v.trim().is_empty(),
            AType::Nmtoken => is_nmtoken(v),
            AType::Nmtokens => v.split_whitespace().all(is_nmtoken) && !v.trim().is_empty(),
            AType::Enum(l) | AType::Notation(l) => l.iter().any(|x| x == v),
            AType::Dt(t, l) if t == "enumeration" => l.iter().any(|x| x == v),
            AType::Dt(t, _) if !dt_kind(t) => crate::dt::valid(t, v),
            _ => true,
        };
        if !ok {
            return self.fail(E_ATTR_VALUE, format!("The attribute '{name}' has an invalid value according to the DTD/Schema."), e, false);
        }
        self.idvalue(def.ty.name(), v, name, e)
    }

    /// An ID, IDREF or IDREFS value: noted (and checked).
    fn idvalue(&mut self, ty: &str, v: &str, name: &str, e: usize) -> Result<(), VErr> {
        let bad = |me: &Self| me.fail(E_ATTR_VALUE, format!("The attribute '{name}' has an invalid value according to the DTD/Schema."), e, false);
        match ty {
            "id" => {
                if !is_name(v) {
                    return bad(self);
                }
                if self.ids.iter().any(|x| x == v) {
                    return self.fail(E_ATTR_VALUE, format!("The ID '{v}' is duplicated."), e, false);
                }
                self.ids.push(v.into());
            }
            "idref" => {
                if !is_name(v) {
                    return bad(self);
                }
                self.refs.push((v.into(), name.into(), e));
            }
            "idrefs" => {
                if v.trim().is_empty() {
                    return bad(self);
                }
                for r in v.split_whitespace() {
                    if !is_name(r) {
                        return bad(self);
                    }
                    self.refs.push((r.into(), name.into(), e));
                }
            }
            _ => {}
        }
        Ok(())
    }
}

fn dt_kind(t: &str) -> bool {
    matches!(t, "id" | "idref" | "idrefs")
}
