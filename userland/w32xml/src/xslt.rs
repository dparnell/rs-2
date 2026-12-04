//! transformNode and transformNodeToObject: XSLT 1.0
//! (`http://www.w3.org/1999/XSL/Transform`) and IE 5's XSL
//! (`http://www.w3.org/TR/WD-xsl`, which MSXML 3 also runs: no built-in
//! templates, the last matching template wins, `value-of` and
//! `apply-templates` without a select). The result is built as a tree
//! (`out`, a Doc), then written as XML, HTML or text (xsl:output).
//!
//! Done: templates (match, name, mode, priority), apply-templates and
//! call-template with parameters, for-each, sort, if, choose, variables
//! and parameters (global and local, result tree fragments), value-of,
//! text, literal result elements with attribute value templates,
//! element, attribute, attribute sets, comment, processing-instruction,
//! copy, copy-of, number (level single), message, keys, and the
//! functions current, key, generate-id, format-number, system-property,
//! element-available and function-available; import and include (with
//! import precedence and apply-imports), document() and msxsl:node-set
//! (trees added to the source's arena while it runs). Not done:
//! msxsl:script, xsl:eval.

use alloc::collections::BTreeMap;
use alloc::format;
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;
use core::cell::{Cell, RefCell};

use crate::dom::*;
use crate::xpath::{self, Env, Expr, Val};

const XSL: &str = "http://www.w3.org/1999/XSL/Transform";
const WD: &str = "http://www.w3.org/TR/WD-xsl";

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Method {
    Xml,
    Html,
    Text,
}

/// The result tree written out, and how xsl:output wants it.
pub struct Output {
    pub body: String,
    pub method: Method,
    pub decl: bool,
    pub encoding: String,
    pub standalone: Option<String>,
}

impl Output {
    /// The declaration for a result written in `encoding`.
    pub fn declaration(&self, encoding: &str) -> String {
        if self.method != Method::Xml || !self.decl {
            return String::new();
        }
        let mut s = format!("<?xml version=\"1.0\" encoding=\"{encoding}\"");
        if let Some(sa) = &self.standalone {
            s.push_str(&format!(" standalone=\"{sa}\""));
        }
        s.push_str("?>");
        s
    }

    /// transformNode's string: a declaration saying UTF-16, as MSXML's.
    pub fn string(&self) -> String {
        let mut s = self.declaration("UTF-16");
        s.push_str(&self.body);
        s
    }

    /// transformNodeToObject's bytes for a stream: in the output encoding.
    pub fn bytes(&self) -> Vec<u8> {
        let mut s = self.declaration(&self.encoding);
        s.push_str(&self.body);
        crate::enc::encode(&s, &self.encoding)
    }
}

struct Pat {
    expr: Rc<Expr>,
    /// The last step's name test, when it is a plain one: a quick check.
    last: Last,
}

enum Last {
    Elem(String),
    Attr(String),
    Text,
    Root,
    Any,
}

struct Tpl {
    node: usize,
    pats: Vec<(Pat, f64)>,
    name: Option<String>,
    mode: String,
    order: usize,
    /// Import precedence: an imported module's templates lose to its
    /// importer's.
    prec: u32,
    /// A literal result element as the stylesheet: it is the body.
    literal: bool,
}

struct Key {
    name: String,
    pats: Vec<Pat>,
    use_: Rc<Expr>,
    ns: Vec<(String, String)>,
}

struct X<'a> {
    /// The source document. Documents document() loads and the trees
    /// msxsl:node-set makes are added to its arena (detached, each under
    /// a document node of its own) and dropped after the run.
    src: RefCell<&'a mut Doc>,
    load: &'a dyn Fn(&str) -> Option<String>,
    /// The stylesheet's URL: document()'s base.
    base: String,
    /// What has been added: "u:<url>", "r:<fragment>", "t:<text>" or
    /// "s:" (the stylesheet) -> its document node (NONE: not loaded).
    loaded: RefCell<BTreeMap<String, usize>>,
    /// Asked for while an expression was being evaluated: added after it,
    /// and the expression evaluated again.
    pending: RefCell<Vec<String>>,
    /// The URLs of the documents added.
    urls: RefCell<Vec<(usize, String)>>,
    sty: &'a Doc,
    xsl: &'static str,
    wd: bool,
    tpls: Vec<Tpl>,
    keys: Vec<Key>,
    sets: Vec<(String, usize)>,
    key_index: RefCell<Option<BTreeMap<String, Vec<(String, usize)>>>>,
    out: RefCell<Doc>,
    globals: RefCell<Vec<(String, Val)>>,
    locals: RefCell<Vec<(String, Val)>>,
    current: Cell<usize>,
    cache: RefCell<BTreeMap<String, Rc<Expr>>>,
    excluded: Vec<String>,
    depth: Cell<u32>,
    /// The template being instantiated (for xsl:apply-imports).
    cur: Cell<Option<usize>>,
    method: Option<Method>,
    indent: Option<bool>,
    omit_decl: bool,
    encoding: Option<String>,
    standalone: Option<String>,
}

type R<T> = Result<T, String>;

/// Splits a pattern at its top-level `|`s.
fn alternatives(p: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut depth = 0i32;
    let mut quote = None;
    let mut cur = String::new();
    for c in p.chars() {
        match quote {
            Some(q) if c == q => quote = None,
            Some(_) => {}
            None => match c {
                '\'' | '"' => quote = Some(c),
                '[' | '(' => depth += 1,
                ']' | ')' => depth -= 1,
                '|' if depth == 0 => {
                    out.push(core::mem::take(&mut cur));
                    continue;
                }
                _ => {}
            },
        }
        cur.push(c);
    }
    out.push(cur);
    out.into_iter().map(|s| String::from(s.trim())).collect()
}

/// A pattern's default priority (XSLT 5.5).
fn default_priority(p: &str) -> f64 {
    let p = p.trim();
    let simple = |s: &str| !s.contains('/') && !s.contains('[') && !s.contains("::") || s.starts_with("child::") && !s[7..].contains('/') && !s.contains('[');
    let body = p.strip_prefix('@').or_else(|| p.strip_prefix("attribute::")).or_else(|| p.strip_prefix("child::")).unwrap_or(p);
    if !simple(p) {
        return 0.5;
    }
    if body == "*" || body == "node()" || body == "text()" || body == "comment()" || body.starts_with("processing-instruction(") && body.len() <= 24 {
        return -0.5;
    }
    if body.ends_with(":*") {
        return -0.25;
    }
    0.0
}

/// The quick check for a pattern: its last step's test.
fn last_of(p: &str) -> Last {
    let p = p.trim();
    if p == "/" {
        return Last::Root;
    }
    let step = alternatives(p).pop().unwrap_or_default();
    let step = step.rsplit('/').next().unwrap_or("");
    if step.contains('[') || step.contains("::") && !step.starts_with("attribute::") && !step.starts_with("child::") {
        return Last::Any;
    }
    let step = step.strip_prefix("child::").unwrap_or(step);
    let plain = |s: &str| !s.is_empty() && s.chars().all(|c| c.is_alphanumeric() || matches!(c, '_' | '-' | '.' | ':')) && !s.ends_with(':');
    if let Some(a) = step.strip_prefix('@').or_else(|| step.strip_prefix("attribute::")) {
        return if plain(a) && !a.contains(':') { Last::Attr(a.into()) } else { Last::Any };
    }
    if step == "text()" {
        return Last::Text;
    }
    if plain(step) && !step.contains(':') {
        return Last::Elem(step.into());
    }
    Last::Any
}

fn roman(mut n: i64, upper: bool) -> String {
    const T: [(i64, &str); 13] = [(1000, "m"), (900, "cm"), (500, "d"), (400, "cd"), (100, "c"), (90, "xc"), (50, "l"), (40, "xl"), (10, "x"), (9, "ix"), (5, "v"), (4, "iv"), (1, "i")];
    let mut s = String::new();
    for (v, r) in T {
        while n >= v {
            s.push_str(r);
            n -= v;
        }
    }
    if upper { s.to_uppercase() } else { s }
}

fn format_int(n: i64, fmt: &str) -> String {
    let token: String = fmt.chars().filter(|c| c.is_alphanumeric()).collect();
    let (pre, post) = match fmt.find(|c: char| c.is_alphanumeric()) {
        Some(i) => {
            let end = fmt.rfind(|c: char| c.is_alphanumeric()).map(|e| e + 1).unwrap_or(fmt.len());
            (&fmt[..i], &fmt[end..])
        }
        None => ("", ""),
    };
    let body = match token.as_str() {
        "a" | "A" => {
            let mut v = Vec::new();
            let mut k = n;
            while k > 0 {
                k -= 1;
                v.push((b'a' + (k % 26) as u8) as char);
                k /= 26;
            }
            let s: String = v.into_iter().rev().collect();
            if token == "A" { s.to_uppercase() } else { s }
        }
        "i" => roman(n, false),
        "I" => roman(n, true),
        t if t.starts_with('0') && t.len() > 1 => format!("{:0width$}", n, width = t.len()),
        _ => format!("{n}"),
    };
    format!("{pre}{body}{post}")
}

/// format-number with the default decimal format.
fn format_number(x: f64, pat: &str) -> String {
    if x.is_nan() {
        return "NaN".into();
    }
    let pat = pat.split(';').next().unwrap_or("");
    let percent = pat.contains('%');
    let x = if percent { x * 100.0 } else { x };
    let (ip, fp) = match pat.find('.') {
        Some(i) => (&pat[..i], &pat[i + 1..]),
        None => (pat, ""),
    };
    let min_frac = fp.chars().filter(|&c| c == '0').count();
    let max_frac = fp.chars().filter(|&c| c == '0' || c == '#').count();
    let min_int = ip.chars().filter(|&c| c == '0').count();
    let group = ip.rfind(',').map(|g| ip[g + 1..].chars().filter(|&c| c == '0' || c == '#').count());
    let prefix: String = ip.chars().take_while(|c| !matches!(c, '#' | '0' | ',')).collect();
    let neg = x < 0.0;
    let ax = if neg { -x } else { x };
    // Round to max_frac places.
    let mut scale = 1.0;
    for _ in 0..max_frac {
        scale *= 10.0;
    }
    let r = xpath::floor_of(ax * scale + 0.5);
    let int = xpath::floor_of(r / scale);
    let frac = (r - int * scale) as i64;
    let mut fs = if max_frac > 0 { format!("{:0width$}", frac, width = max_frac) } else { String::new() };
    while fs.len() > min_frac && fs.ends_with('0') {
        fs.pop();
    }
    let mut is = format!("{}", int as i64);
    if is == "0" && min_int == 0 && !fs.is_empty() {
        is.clear();
    }
    while is.len() < min_int {
        is.insert(0, '0');
    }
    if let Some(g) = group.filter(|&g| g > 0) {
        let digits: Vec<char> = is.chars().collect();
        let mut s = String::new();
        for (k, c) in digits.iter().enumerate() {
            if k > 0 && (digits.len() - k) % g == 0 {
                s.push(',');
            }
            s.push(*c);
        }
        is = s;
    }
    let mut s = String::new();
    if neg {
        s.push('-');
    }
    s.push_str(&prefix);
    s.push_str(&is);
    if !fs.is_empty() {
        s.push('.');
        s.push_str(&fs);
    }
    if percent {
        s.push('%');
    }
    s
}

impl Env for X<'_> {
    fn var(&self, name: &str) -> Option<Val> {
        if let Some((_, v)) = self.locals.borrow().iter().rev().find(|(n, _)| n == name) {
            return Some(v.clone());
        }
        self.globals.borrow().iter().rev().find(|(n, _)| n == name).map(|(_, v)| v.clone())
    }

    fn func(&self, name: &str, args: &[Val], ctx: usize) -> Option<Result<Val, ()>> {
        let local = name.rsplit(':').next().unwrap_or(name);
        let s = |k: usize| args.get(k).map(|v| xpath::to_string(&self.d(), v, self)).unwrap_or_default();
        Some(Ok(match local {
            "current" if args.is_empty() => Val::Nodes(alloc::vec![self.current.get()]),
            "key" if args.len() == 2 => {
                let name = s(0);
                let wanted: Vec<String> = match &args[1] {
                    Val::Nodes(ns) => ns.iter().map(|&n| self.d().text(n)).collect(),
                    v => alloc::vec![xpath::to_string(&self.d(), v, self)],
                };
                self.index_keys();
                let idx = self.key_index.borrow();
                let d = self.d();
                let root = |mut n: usize| {
                    while d.nodes[n].parent != NONE {
                        n = d.nodes[n].parent;
                    }
                    n
                };
                let mine = root(ctx);
                let mut out: Vec<usize> = idx.as_ref().and_then(|m| m.get(&name)).map(|v| v.iter().filter(|(k, n)| wanted.contains(k) && root(*n) == mine).map(|(_, n)| *n).collect()).unwrap_or_default();
                d.sort_unique(&mut out);
                Val::Nodes(out)
            }
            "generate-id" => {
                let n = match args.first() {
                    Some(Val::Nodes(v)) => v.first().copied(),
                    Some(_) => return Some(Err(())),
                    None => Some(ctx),
                };
                Val::Str(n.map(|n| format!("IDA{n}")).unwrap_or_default())
            }
            "format-number" if args.len() >= 2 => Val::Str(format_number(xpath::to_number(&self.d(), &args[0], self), &s(1))),
            "system-property" => Val::Str(match s(0).rsplit(':').next().unwrap_or("") {
                "version" => "1".into(),
                "vendor" => "Microsoft".into(),
                "vendor-url" => "http://www.microsoft.com".into(),
                _ => String::new(),
            }),
            "element-available" => Val::Bool(matches!(s(0).rsplit(':').next().unwrap_or(""), "apply-templates" | "call-template" | "choose" | "for-each" | "if" | "value-of" | "variable" | "element" | "attribute" | "copy" | "copy-of" | "text" | "number" | "comment" | "processing-instruction" | "message")),
            "node-set" if args.len() == 1 => match &args[0] {
                Val::Nodes(v) => Val::Nodes(v.clone()),
                Val::Rtf(f) => return Some(self.extra(format!("r:{f}"))),
                v => {
                    let t = xpath::to_string(&self.d(), v, self);
                    return Some(self.extra(format!("t:{t}")));
                }
            },
            "document" if !args.is_empty() => {
                // The base: the second argument's first node's document,
                // else each node's own, else the stylesheet's.
                let explicit = match args.get(1) {
                    Some(Val::Nodes(v)) => Some(v.first().map(|&n| self.url_of(n)).unwrap_or_default()),
                    Some(_) => return Some(Err(())),
                    None => None,
                };
                let wanted: Vec<(String, String)> = match &args[0] {
                    Val::Nodes(v) => v.iter().map(|&n| (self.d().text(n), explicit.clone().unwrap_or_else(|| self.url_of(n)))).collect(),
                    v => alloc::vec![(xpath::to_string(&self.d(), v, self), explicit.unwrap_or_else(|| self.base.clone()))],
                };
                let mut out = Vec::new();
                let mut missing = false;
                for (href, base) in wanted {
                    let href = href.split('#').next().unwrap_or("").trim();
                    let key = if href.is_empty() { String::from("s:") } else { format!("u:{}", resolve(&base, href)) };
                    match self.extra(key) {
                        Ok(Val::Nodes(v)) => out.extend(v),
                        _ => missing = true,
                    }
                }
                if missing {
                    return Some(Err(()));
                }
                self.d().sort_unique(&mut out);
                Val::Nodes(out)
            }
            "function-available" => Val::Bool(matches!(s(0).rsplit(':').next().unwrap_or(""), "node-set" | "document" | "current" | "key" | "generate-id" | "format-number" | "system-property" | "count" | "sum" | "concat" | "contains" | "substring" | "translate" | "normalize-space" | "string-length" | "starts-with")),
            _ => return None,
        }))
    }

    fn rtf_text(&self, id: usize) -> String {
        self.out.borrow().text(id)
    }
}

impl<'a> X<'a> {
    fn d(&self) -> core::cell::Ref<'_, Doc> {
        core::cell::Ref::map(self.src.borrow(), |d| &**d)
    }

    /// A document added to the source's arena, or asks for it.
    fn extra(&self, key: String) -> Result<Val, ()> {
        if let Some(&r) = self.loaded.borrow().get(&key) {
            return Ok(Val::Nodes(if r == NONE { Vec::new() } else { alloc::vec![r] }));
        }
        self.pending.borrow_mut().push(key);
        Err(())
    }

    /// The URL of the document a node is in.
    fn url_of(&self, n: usize) -> String {
        let d = self.d();
        let mut r = n;
        while d.nodes[r].parent != NONE {
            r = d.nodes[r].parent;
        }
        if r == 0 {
            return d.url.clone();
        }
        self.urls.borrow().iter().find(|(k, _)| *k == r).map(|(_, u)| u.clone()).unwrap_or_default()
    }

    /// Adds what evaluating asked for. False when the source is in use.
    fn materialize(&self, keys: Vec<String>) -> bool {
        let Ok(mut d) = self.src.try_borrow_mut() else { return false };
        for key in keys {
            if self.loaded.borrow().contains_key(&key) {
                continue;
            }
            let (kind, arg) = key.split_at(2);
            let mut url = String::new();
            let tree: Option<Doc> = match kind {
                "r:" => {
                    let Ok(out) = self.out.try_borrow() else { return false };
                    let f: usize = arg.parse().unwrap_or(0);
                    let mut t = Doc::new();
                    for c in out.nodes[f].children.clone() {
                        let k = t.copy_from(&out, c, true);
                        t.insert(0, k, None);
                    }
                    Some(t)
                }
                "t:" => {
                    let mut t = Doc::new();
                    let k = t.add(TEXT, "", arg);
                    t.insert(0, k, None);
                    Some(t)
                }
                "s:" => {
                    url = self.base.clone();
                    let mut t = Doc::new();
                    let k = t.copy_from(self.sty, 0, true);
                    t.insert(0, k, None);
                    Some(t)
                }
                _ => {
                    url = arg.into();
                    (self.load)(arg).and_then(|text| {
                        let mut t = Doc::new();
                        crate::parse::parse(&mut t, &text, arg).ok().map(|_| t)
                    })
                }
            };
            let root = match tree {
                Some(t) => {
                    let r = d.add(DOCUMENT, "#document", "");
                    let k = d.copy_from(&t, 0, true);
                    d.insert(r, k, None);
                    self.urls.borrow_mut().push((r, url));
                    r
                }
                None => {
                    crate::xslt_log(&format!("w32xml: XSLT: document({arg:?}) could not be loaded"));
                    NONE
                }
            };
            self.loaded.borrow_mut().insert(key, root);
        }
        // Keys index the documents added too.
        *self.key_index.borrow_mut() = None;
        true
    }

    /// Evaluates; what it asks to have loaded is loaded and it goes again.
    fn xeval(&self, e: &Expr, ctx: usize, pos: usize, size: usize, ns: &[(String, String)]) -> Result<Val, ()> {
        loop {
            let r = xpath::eval(&self.d(), e, ctx, pos, size, ns, self);
            let p = core::mem::take(&mut *self.pending.borrow_mut());
            if p.is_empty() || !self.materialize(p) {
                return r;
            }
        }
    }

    fn is_xsl(&self, n: usize) -> bool {
        self.sty.kind(n) == ELEMENT && self.sty.nodes[n].ns == self.xsl
    }

    fn local(&self, n: usize) -> String {
        self.sty.base_name(n)
    }

    fn attr(&self, n: usize, name: &str) -> Option<String> {
        let a = self.sty.attr(n, name);
        if a == NONE { None } else { Some(self.sty.nodes[a].value.clone()) }
    }

    fn compile(&self, s: &str) -> R<Rc<Expr>> {
        if let Some(e) = self.cache.borrow().get(s) {
            return Ok(e.clone());
        }
        let e = Rc::new(xpath::compile(s).map_err(|_| format!("cannot parse the expression {s:?}"))?);
        self.cache.borrow_mut().insert(s.into(), e.clone());
        Ok(e)
    }

    /// The namespace declarations in scope at a stylesheet node (nearest
    /// first).
    fn ns_at(&self, mut n: usize) -> Vec<(String, String)> {
        let mut v = Vec::new();
        while n != NONE {
            if self.sty.kind(n) == ELEMENT {
                for &a in &self.sty.nodes[n].attrs {
                    let name = &self.sty.nodes[a].name;
                    if let Some(p) = name.strip_prefix("xmlns:") {
                        v.push((String::from(p), self.sty.nodes[a].value.clone()));
                    }
                }
            }
            n = self.sty.nodes[n].parent;
        }
        v
    }

    fn eval_expr(&self, sn: usize, e: &Expr, ctx: usize, pos: usize, size: usize) -> R<Val> {
        self.current.set(ctx);
        let ns = self.ns_at(sn);
        self.xeval(e, ctx, pos, size, &ns).map_err(|_| String::from("an expression could not be evaluated"))
    }

    fn eval(&self, sn: usize, s: &str, ctx: usize, pos: usize, size: usize) -> R<Val> {
        let e = self.compile(s)?;
        self.eval_expr(sn, &e, ctx, pos, size).map_err(|_| format!("cannot evaluate {s:?}"))
    }

    fn string(&self, v: &Val) -> String {
        xpath::to_string(&self.d(), v, self)
    }

    fn boolean(&self, v: &Val) -> bool {
        xpath::to_boolean(&self.d(), v, self)
    }

    /// An attribute value template: `{expr}` parts evaluated.
    fn avt(&self, sn: usize, t: &str, ctx: usize, pos: usize, size: usize) -> R<String> {
        let mut out = String::new();
        let mut rest = t;
        while let Some(i) = rest.find(['{', '}']) {
            out.push_str(&rest[..i]);
            let c = rest.as_bytes()[i];
            if rest[i + 1..].starts_with(c as char) {
                out.push(c as char);
                rest = &rest[i + 2..];
                continue;
            }
            if c == b'}' {
                out.push('}');
                rest = &rest[i + 1..];
                continue;
            }
            let Some(end) = rest[i + 1..].find('}') else { return Err(format!("unclosed {{ in {t:?}")) };
            let v = self.eval(sn, &rest[i + 1..i + 1 + end], ctx, pos, size)?;
            out.push_str(&self.string(&v));
            rest = &rest[i + 1 + end + 1..];
        }
        out.push_str(rest);
        Ok(out)
    }

    fn pattern(&self, p: &str) -> R<Vec<(Pat, f64)>> {
        let mut v = Vec::new();
        for alt in alternatives(p) {
            if alt.is_empty() {
                continue;
            }
            v.push((Pat { expr: self.compile(&alt)?, last: last_of(&alt) }, default_priority(&alt)));
        }
        Ok(v)
    }

    fn matches(&self, n: usize, p: &Pat, ns: &[(String, String)]) -> bool {
        {
            let src = self.d();
            let nd = &src.nodes[n];
            match &p.last {
                Last::Root => return nd.kind == DOCUMENT,
                Last::Elem(name) if nd.kind != ELEMENT || nd.name != *name => return false,
                Last::Attr(name) if nd.kind != ATTRIBUTE || nd.name != *name => return false,
                Last::Text if nd.kind != TEXT && nd.kind != CDATA => return false,
                _ => {}
            }
        }
        let mut c = n;
        while c != NONE {
            self.current.set(c);
            if let Ok(Val::Nodes(v)) = self.xeval(&p.expr, c, 1, 1, ns) {
                if v.contains(&n) {
                    return true;
                }
            }
            c = self.d().nodes[c].parent;
        }
        false
    }

    /// The template for a node in a mode: the highest import precedence
    /// (below `below`, for xsl:apply-imports), then priority, then the last.
    fn find_template(&self, n: usize, mode: &str, below: Option<u32>) -> Option<usize> {
        let mut best: Option<(u32, f64, usize, usize)> = None;
        for (k, t) in self.tpls.iter().enumerate() {
            if t.mode != mode || t.pats.is_empty() || below.is_some_and(|b| t.prec >= b) {
                continue;
            }
            let ns = self.ns_at(t.node);
            for (p, prio) in &t.pats {
                let prio = if self.wd { 0.0 } else { self.attr(t.node, "priority").and_then(|s| s.trim().parse().ok()).unwrap_or(*prio) };
                if best.is_some_and(|(bpr, bp, bo, _)| (bpr, bp, bo) > (t.prec, prio, t.order)) {
                    continue;
                }
                if self.matches(n, p, &ns) {
                    best = Some((t.prec, prio, t.order, k));
                }
            }
        }
        best.map(|b| b.3)
    }

    fn index_keys(&self) {
        if self.key_index.borrow().is_some() {
            return;
        }
        let mut m: BTreeMap<String, Vec<(String, usize)>> = BTreeMap::new();
        let mut all = Vec::new();
        let mut stack = alloc::vec![0usize];
        stack.extend(self.urls.borrow().iter().map(|(r, _)| *r));
        while let Some(x) = stack.pop() {
            all.push(x);
            stack.extend(self.d().nodes[x].attrs.iter().copied());
            stack.extend(self.d().nodes[x].children.iter().rev().copied());
        }
        for k in &self.keys {
            for &n in &all {
                if k.pats.iter().any(|p| self.matches(n, p, &k.ns)) {
                    self.current.set(n);
                    match self.xeval(&k.use_, n, 1, 1, &k.ns) {
                        Ok(Val::Nodes(v)) => {
                            for u in v {
                                m.entry(k.name.clone()).or_default().push((self.d().text(u), n));
                            }
                        }
                        Ok(v) => m.entry(k.name.clone()).or_default().push((self.string(&v), n)),
                        Err(()) => {}
                    }
                }
            }
        }
        *self.key_index.borrow_mut() = Some(m);
    }

    // ---- The result tree ----

    fn put(&self, parent: usize, kind: u8, name: &str, value: &str) -> usize {
        let mut out = self.out.borrow_mut();
        // Text next to text joins it.
        if kind == TEXT && name.is_empty() {
            if let Some(&last) = out.nodes[parent].children.last() {
                if out.nodes[last].kind == TEXT && out.nodes[last].name.is_empty() {
                    out.nodes[last].value.push_str(value);
                    return last;
                }
            }
        }
        let n = out.add(kind, name, value);
        out.insert(parent, n, None);
        n
    }

    fn put_attr(&self, parent: usize, name: &str, ns: &str, value: &str) {
        let mut out = self.out.borrow_mut();
        if out.kind(parent) != ELEMENT {
            return;
        }
        let a = out.attr(parent, name);
        let a = if a != NONE {
            out.nodes[a].value = value.into();
            a
        } else {
            let a = out.add(ATTRIBUTE, name, value);
            out.nodes[a].parent = parent;
            out.nodes[parent].attrs.push(a);
            a
        };
        out.nodes[a].ns = if name == "xmlns" || name.starts_with("xmlns:") { XMLNS_URI.into() } else { ns.into() };
    }

    fn fragment(&self) -> usize {
        self.out.borrow_mut().add(FRAGMENT, "", "")
    }

    /// The text a template body makes (xsl:attribute, comment...).
    fn body_text(&self, sn: usize, ctx: usize, pos: usize, size: usize) -> R<String> {
        let f = self.fragment();
        self.seq(sn, ctx, pos, size, f)?;
        Ok(self.out.borrow().text(f))
    }

    fn copy_node(&self, n: usize, parent: usize) {
        let src = self.d();
        match src.kind(n) {
            DOCUMENT => {
                for &c in &src.nodes[n].children {
                    self.copy_node(c, parent);
                }
            }
            ATTRIBUTE => self.put_attr(parent, &src.nodes[n].name, &src.nodes[n].ns, &src.nodes[n].value),
            TEXT | CDATA => {
                self.put(parent, TEXT, "", &src.nodes[n].value);
            }
            DOCTYPE => {}
            _ => {
                let mut out = self.out.borrow_mut();
                let c = out.copy_from(&src, n, true);
                out.insert(parent, c, None);
            }
        }
    }

    // ---- Instantiating ----

    /// A template body: the children of `sn` (its variables live until
    /// its end).
    fn seq(&self, sn: usize, ctx: usize, pos: usize, size: usize, outp: usize) -> R<()> {
        let mark = self.locals.borrow().len();
        let kids = self.sty.nodes[sn].children.clone();
        let preserve = self.is_xsl(sn) && self.local(sn) == "text";
        for c in kids {
            self.instr(c, ctx, pos, size, outp, preserve)?;
        }
        self.locals.borrow_mut().truncate(mark);
        Ok(())
    }

    fn value_of(&self, sn: usize, ctx: usize, pos: usize, size: usize) -> R<Val> {
        if let Some(sel) = self.attr(sn, "select") {
            return self.eval(sn, &sel, ctx, pos, size);
        }
        if self.sty.nodes[sn].children.is_empty() {
            return Ok(Val::Str(String::new()));
        }
        let f = self.fragment();
        self.seq(sn, ctx, pos, size, f)?;
        Ok(Val::Rtf(f))
    }

    fn params(&self, sn: usize, ctx: usize, pos: usize, size: usize) -> R<Vec<(String, Val)>> {
        let mut v = Vec::new();
        for &c in &self.sty.nodes[sn].children {
            if self.is_xsl(c) && self.local(c) == "with-param" {
                let name = self.attr(c, "name").unwrap_or_default();
                let val = self.value_of(c, ctx, pos, size)?;
                v.push((name, val));
            }
        }
        Ok(v)
    }

    /// The nodes in the order the xsl:sort children of `sn` give.
    fn sorted(&self, sn: usize, mut nodes: Vec<usize>) -> R<Vec<usize>> {
        let sorts: Vec<usize> = self.sty.nodes[sn].children.iter().copied().filter(|&c| self.is_xsl(c) && self.local(c) == "sort").collect();
        if sorts.is_empty() {
            return Ok(nodes);
        }
        let size = nodes.len();
        let mut keyed: Vec<(Vec<(bool, String, f64)>, usize)> = Vec::new();
        for (k, &n) in nodes.iter().enumerate() {
            let mut keys = Vec::new();
            for &s in &sorts {
                let sel = self.attr(s, "select").unwrap_or_else(|| ".".into());
                let v = self.eval(s, &sel, n, k + 1, size)?;
                let text = self.string(&v);
                let numeric = self.attr(s, "data-type").as_deref() == Some("number");
                keys.push((numeric, text.clone(), xpath::str_to_number(&text)));
            }
            keyed.push((keys, n));
        }
        let desc: Vec<bool> = sorts.iter().map(|&s| self.attr(s, "order").as_deref() == Some("descending")).collect();
        keyed.sort_by(|a, b| {
            for (i, (x, y)) in a.0.iter().zip(b.0.iter()).enumerate() {
                let o = if x.0 {
                    match (x.2.is_nan(), y.2.is_nan()) {
                        (true, true) => core::cmp::Ordering::Equal,
                        (true, false) => core::cmp::Ordering::Less,
                        (false, true) => core::cmp::Ordering::Greater,
                        _ => x.2.partial_cmp(&y.2).unwrap_or(core::cmp::Ordering::Equal),
                    }
                } else {
                    x.1.to_lowercase().cmp(&y.1.to_lowercase()).then_with(|| y.1.cmp(&x.1))
                };
                let o = if desc[i] { o.reverse() } else { o };
                if o != core::cmp::Ordering::Equal {
                    return o;
                }
            }
            core::cmp::Ordering::Equal
        });
        nodes = keyed.into_iter().map(|(_, n)| n).collect();
        Ok(nodes)
    }

    fn apply(&self, nodes: &[usize], mode: &str, params: &[(String, Val)], outp: usize) -> R<()> {
        let size = nodes.len();
        for (k, &n) in nodes.iter().enumerate() {
            self.apply_one(n, k + 1, size, mode, params, outp, None)?;
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn apply_one(&self, n: usize, pos: usize, size: usize, mode: &str, params: &[(String, Val)], outp: usize, below: Option<u32>) -> R<()> {
        match self.find_template(n, mode, below) {
            Some(t) => self.call(t, n, pos, size, params, outp)?,
            None if self.wd => {}
            None => match self.d().kind(n) {
                DOCUMENT | ELEMENT | FRAGMENT | ENTITY_REF => {
                    let kids = self.d().nodes[n].children.clone();
                    self.apply(&kids, mode, &[], outp)?;
                }
                TEXT | CDATA | ATTRIBUTE => {
                    self.put(outp, TEXT, "", &self.d().nodes[n].value);
                }
                _ => {}
            },
        }
        Ok(())
    }

    fn call(&self, t: usize, ctx: usize, pos: usize, size: usize, params: &[(String, Val)], outp: usize) -> R<()> {
        let d = self.depth.get();
        if d > 2000 {
            return Err("templates nested too deeply".into());
        }
        self.depth.set(d + 1);
        let saved = core::mem::replace(&mut *self.locals.borrow_mut(), params.to_vec());
        let saved_cur = self.cur.replace(Some(t));
        let tpl = &self.tpls[t];
        let r = if tpl.literal { self.instr(tpl.node, ctx, pos, size, outp, false) } else { self.seq(tpl.node, ctx, pos, size, outp) };
        self.cur.set(saved_cur);
        *self.locals.borrow_mut() = saved;
        self.depth.set(d);
        r
    }

    fn use_sets(&self, names: &str, ctx: usize, pos: usize, size: usize, outp: usize) -> R<()> {
        for name in names.split_whitespace() {
            let sets: Vec<usize> = self.sets.iter().filter(|(n, _)| n == name).map(|(_, s)| *s).collect();
            for s in sets {
                if let Some(more) = self.attr(s, "use-attribute-sets") {
                    self.use_sets(&more, ctx, pos, size, outp)?;
                }
                self.seq(s, ctx, pos, size, outp)?;
            }
        }
        Ok(())
    }

    fn instr(&self, sn: usize, ctx: usize, pos: usize, size: usize, outp: usize, preserve: bool) -> R<()> {
        let sty = self.sty;
        let nd = &sty.nodes[sn];
        match nd.kind {
            TEXT | CDATA => {
                if preserve || nd.kind == CDATA || !nd.value.chars().all(is_space) {
                    self.put(outp, TEXT, "", &nd.value);
                }
                return Ok(());
            }
            ELEMENT => {}
            _ => return Ok(()),
        }
        if !self.is_xsl(sn) {
            return self.literal(sn, ctx, pos, size, outp);
        }
        match self.local(sn).as_str() {
            "apply-templates" => {
                let nodes = match self.attr(sn, "select") {
                    Some(sel) => match self.eval(sn, &sel, ctx, pos, size)? {
                        Val::Nodes(v) => v,
                        _ => return Err(format!("apply-templates select={sel:?} is not a node set")),
                    },
                    None => self.d().nodes[ctx].children.clone(),
                };
                let nodes = self.sorted(sn, nodes)?;
                let params = self.params(sn, ctx, pos, size)?;
                let mode = self.attr(sn, "mode").unwrap_or_default();
                self.apply(&nodes, &mode, &params, outp)?;
            }
            "apply-imports" => {
                let Some(t) = self.cur.get() else { return Err("xsl:apply-imports outside a template".into()) };
                let (mode, prec) = (self.tpls[t].mode.clone(), self.tpls[t].prec);
                self.apply_one(ctx, pos, size, &mode, &[], outp, Some(prec))?;
            }
            "call-template" => {
                let name = self.attr(sn, "name").unwrap_or_default();
                let Some(t) = self.tpls.iter().rposition(|t| t.name.as_deref() == Some(name.as_str())) else {
                    return Err(format!("no template named {name:?}"));
                };
                let params = self.params(sn, ctx, pos, size)?;
                self.call(t, ctx, pos, size, &params, outp)?;
            }
            "for-each" => {
                let sel = self.attr(sn, "select").unwrap_or_else(|| ".".into());
                let nodes = match self.eval(sn, &sel, ctx, pos, size)? {
                    Val::Nodes(v) => v,
                    _ => return Err(format!("for-each select={sel:?} is not a node set")),
                };
                let nodes = self.sorted(sn, nodes)?;
                let n = nodes.len();
                for (k, &c) in nodes.iter().enumerate() {
                    self.seq(sn, c, k + 1, n, outp)?;
                }
            }
            "if" => {
                let test = self.attr(sn, "test").unwrap_or_default();
                let v = self.eval(sn, &test, ctx, pos, size)?;
                if self.boolean(&v) {
                    self.seq(sn, ctx, pos, size, outp)?;
                }
            }
            "choose" => {
                for &c in &sty.nodes[sn].children {
                    if !self.is_xsl(c) {
                        continue;
                    }
                    match self.local(c).as_str() {
                        "when" => {
                            let test = self.attr(c, "test").unwrap_or_default();
                            let v = self.eval(c, &test, ctx, pos, size)?;
                            if self.boolean(&v) {
                                return self.seq(c, ctx, pos, size, outp);
                            }
                        }
                        "otherwise" => return self.seq(c, ctx, pos, size, outp),
                        _ => {}
                    }
                }
            }
            "value-of" => {
                let sel = self.attr(sn, "select").unwrap_or_else(|| ".".into());
                let v = self.eval(sn, &sel, ctx, pos, size)?;
                let s = self.string(&v);
                let raw = self.attr(sn, "disable-output-escaping").as_deref() == Some("yes");
                self.put(outp, TEXT, if raw { "raw" } else { "" }, &s);
            }
            "text" => {
                let s: String = sty.nodes[sn].children.iter().filter(|&&c| matches!(sty.kind(c), TEXT | CDATA)).map(|&c| sty.nodes[c].value.as_str()).collect();
                let raw = self.attr(sn, "disable-output-escaping").as_deref() == Some("yes");
                self.put(outp, TEXT, if raw { "raw" } else { "" }, &s);
            }
            "variable" | "param" => {
                let name = self.attr(sn, "name").unwrap_or_default();
                // A parameter given by the caller stays.
                if self.local(sn) == "param" && self.locals.borrow().iter().any(|(n, _)| *n == name) {
                    return Ok(());
                }
                let v = self.value_of(sn, ctx, pos, size)?;
                self.locals.borrow_mut().push((name, v));
            }
            "element" => {
                let name = self.avt(sn, &self.attr(sn, "name").unwrap_or_default(), ctx, pos, size)?;
                let ns = match self.attr(sn, "namespace") {
                    Some(n) => self.avt(sn, &n, ctx, pos, size)?,
                    None => {
                        let p = name.split_once(':').map(|(p, _)| p).unwrap_or("");
                        if p.is_empty() { String::new() } else { self.ns_at(sn).into_iter().find(|(x, _)| x == p).map(|(_, u)| u).unwrap_or_default() }
                    }
                };
                let e = self.put(outp, ELEMENT, &name, "");
                self.out.borrow_mut().nodes[e].ns = ns;
                if let Some(sets) = self.attr(sn, "use-attribute-sets") {
                    self.use_sets(&sets, ctx, pos, size, e)?;
                }
                self.seq(sn, ctx, pos, size, e)?;
            }
            "attribute" => {
                let name = self.avt(sn, &self.attr(sn, "name").unwrap_or_default(), ctx, pos, size)?;
                let ns = match self.attr(sn, "namespace") {
                    Some(n) => self.avt(sn, &n, ctx, pos, size)?,
                    None => {
                        let p = name.split_once(':').map(|(p, _)| p).unwrap_or("");
                        if p.is_empty() { String::new() } else { self.ns_at(sn).into_iter().find(|(x, _)| x == p).map(|(_, u)| u).unwrap_or_default() }
                    }
                };
                let v = match self.attr(sn, "value") {
                    // WD-xsl's xsl:attribute has no value attribute; harmless.
                    Some(v) if self.wd => v,
                    _ => self.body_text(sn, ctx, pos, size)?,
                };
                self.put_attr(outp, &name, &ns, &v);
            }
            "comment" => {
                let s = self.body_text(sn, ctx, pos, size)?;
                self.put(outp, COMMENT, "", &s);
            }
            "processing-instruction" | "pi" => {
                let name = self.avt(sn, &self.attr(sn, "name").unwrap_or_default(), ctx, pos, size)?;
                let s = self.body_text(sn, ctx, pos, size)?;
                self.put(outp, PI, &name, &s);
            }
            "cdata" => {
                let s = self.body_text(sn, ctx, pos, size)?;
                self.put(outp, CDATA, "", &s);
            }
            "entity-ref" => {
                let name = self.attr(sn, "name").unwrap_or_default();
                self.put(outp, ENTITY_REF, &name, "");
            }
            "copy" => {
                let kind = self.d().kind(ctx);
                match kind {
                    ELEMENT => {
                        let e = {
                            let src = self.d();
                            let e = self.put(outp, ELEMENT, &src.nodes[ctx].name, "");
                            self.out.borrow_mut().nodes[e].ns = src.nodes[ctx].ns.clone();
                            // Its namespace declarations go with it.
                            for &a in &src.nodes[ctx].attrs {
                                let an = &src.nodes[a].name;
                                if an == "xmlns" || an.starts_with("xmlns:") {
                                    self.put_attr(e, an, XMLNS_URI, &src.nodes[a].value);
                                }
                            }
                            e
                        };
                        if let Some(sets) = self.attr(sn, "use-attribute-sets") {
                            self.use_sets(&sets, ctx, pos, size, e)?;
                        }
                        self.seq(sn, ctx, pos, size, e)?;
                    }
                    DOCUMENT | FRAGMENT => self.seq(sn, ctx, pos, size, outp)?,
                    _ => self.copy_node(ctx, outp),
                }
            }
            "copy-of" => {
                let sel = self.attr(sn, "select").unwrap_or_else(|| ".".into());
                match self.eval(sn, &sel, ctx, pos, size)? {
                    Val::Nodes(v) => {
                        for n in v {
                            self.copy_node(n, outp);
                        }
                    }
                    Val::Rtf(f) => {
                        let mut out = self.out.borrow_mut();
                        for c in out.nodes[f].children.clone() {
                            let k = out.clone_node(c, true);
                            out.insert(outp, k, None);
                        }
                    }
                    v => {
                        let s = self.string(&v);
                        self.put(outp, TEXT, "", &s);
                    }
                }
            }
            "number" => {
                let n = match self.attr(sn, "value") {
                    Some(v) => {
                        let v = self.eval(sn, &v, ctx, pos, size)?;
                        xpath::floor_of(xpath::to_number(&self.d(), &v, self) + 0.5) as i64
                    }
                    None => {
                        let src = self.d();
                        let count = self.attr(sn, "count");
                        let same = |c: usize| match &count {
                            Some(p) => src.kind(c) == ELEMENT && src.nodes[c].name == *p,
                            None => src.kind(c) == src.kind(ctx) && src.nodes[c].name == src.nodes[ctx].name,
                        };
                        // The nearest ancestor-or-self counted.
                        let mut t = ctx;
                        while t != NONE && !same(t) {
                            t = src.nodes[t].parent;
                        }
                        if t == NONE {
                            0
                        } else {
                            let p = src.nodes[t].parent;
                            if p == NONE { 1 } else { src.nodes[p].children.iter().take_while(|&&c| c != t).filter(|&&c| same(c)).count() as i64 + 1 }
                        }
                    }
                };
                let fmt = self.attr(sn, "format").unwrap_or_else(|| "1".into());
                let fmt = self.avt(sn, &fmt, ctx, pos, size)?;
                self.put(outp, TEXT, "", &format_int(n, &fmt));
            }
            "message" => {
                let s = self.body_text(sn, ctx, pos, size)?;
                crate::xslt_log(&format!("w32xml: xsl:message: {s}"));
                if self.attr(sn, "terminate").as_deref() == Some("yes") {
                    return Err(format!("xsl:message terminated the transformation: {s}"));
                }
            }
            "sort" | "with-param" | "fallback" | "otherwise" | "when" => {}
            "eval" | "script" => crate::xslt_log("w32xml: xsl:eval and xsl:script are not supported"),
            other => return Err(format!("xsl:{other} is not supported here")),
        }
        Ok(())
    }

    /// A literal result element: copied, its attributes' templates
    /// evaluated, its namespaces (not XSL's or the excluded) declared.
    fn literal(&self, sn: usize, ctx: usize, pos: usize, size: usize, outp: usize) -> R<()> {
        let sty = self.sty;
        let nd = &sty.nodes[sn];
        let e = self.put(outp, ELEMENT, &nd.name, "");
        self.out.borrow_mut().nodes[e].ns = nd.ns.clone();
        let mut excluded = self.excluded.clone();
        if let Some(x) = self.attr(sn, "xsl:exclude-result-prefixes") {
            let ns = self.ns_at(sn);
            for p in x.split_whitespace() {
                if let Some((_, u)) = ns.iter().find(|(q, _)| q == p) {
                    excluded.push(u.clone());
                }
            }
        }
        let mut seen: Vec<String> = Vec::new();
        for (p, u) in self.ns_at(sn) {
            if seen.contains(&p) {
                continue;
            }
            seen.push(p.clone());
            if u == XSL || u == WD || excluded.contains(&u) {
                continue;
            }
            let already = self.out.borrow().lookup_ns(outp, &p).is_some_and(|x| x == u);
            if !already {
                self.put_attr(e, &format!("xmlns:{p}"), XMLNS_URI, &u);
            }
        }
        for &a in &nd.attrs {
            let an = &sty.nodes[a];
            if an.name.starts_with("xmlns") || an.ns == self.xsl {
                continue;
            }
            let v = self.avt(sn, &an.value, ctx, pos, size)?;
            self.put_attr(e, &an.name, &an.ns, &v);
        }
        let default_ns = nd.attrs.iter().find(|&&a| sty.nodes[a].name == "xmlns").map(|&a| sty.nodes[a].value.clone());
        if let Some(u) = default_ns {
            self.put_attr(e, "xmlns", XMLNS_URI, &u);
        }
        if let Some(sets) = self.attr(sn, "xsl:use-attribute-sets") {
            self.use_sets(&sets, ctx, pos, size, e)?;
        }
        self.seq(sn, ctx, pos, size, e)
    }
}

fn indent(out: &mut Doc, n: usize, depth: usize, html: bool) {
    let kids = out.nodes[n].children.clone();
    let mixed = kids.iter().any(|&c| out.kind(c) == TEXT || out.kind(c) == CDATA);
    if !mixed && !kids.is_empty() && (out.kind(n) == ELEMENT || out.kind(n) == FRAGMENT) {
        let mut new = Vec::new();
        for &c in &kids {
            let mut ws = String::from("\r\n");
            for _ in 0..depth {
                ws.push('\t');
            }
            let t = out.add(TEXT, "", &ws);
            out.nodes[t].parent = n;
            new.push(t);
            new.push(c);
        }
        let mut ws = String::from("\r\n");
        for _ in 0..depth.saturating_sub(1) {
            ws.push('\t');
        }
        let t = out.add(TEXT, "", &ws);
        out.nodes[t].parent = n;
        new.push(t);
        out.nodes[n].children = new;
    }
    for c in kids {
        if out.kind(c) == ELEMENT {
            let pre = html && matches!(out.nodes[c].name.to_ascii_lowercase().as_str(), "pre" | "script" | "style" | "textarea");
            if !pre {
                indent(out, c, depth + 1, html);
            }
        }
    }
}

const VOID: [&str; 13] = ["area", "base", "basefont", "br", "col", "frame", "hr", "img", "input", "isindex", "link", "meta", "param"];

fn html(out: &Doc, n: usize, s: &mut String, raw_parent: bool) {
    let nd = &out.nodes[n];
    match nd.kind {
        TEXT | CDATA => {
            if raw_parent || nd.name == "raw" {
                s.push_str(&nd.value);
            } else {
                crate::ser::escape_text(&nd.value, s);
            }
        }
        COMMENT => {
            s.push_str("<!--");
            s.push_str(&nd.value);
            s.push_str("-->");
        }
        PI => {
            s.push_str("<?");
            s.push_str(&nd.name);
            if !nd.value.is_empty() {
                s.push(' ');
                s.push_str(&nd.value);
            }
            s.push('>');
        }
        ENTITY_REF => {
            s.push('&');
            s.push_str(&nd.name);
            s.push(';');
        }
        ELEMENT => {
            let lname = nd.name.to_ascii_lowercase();
            s.push('<');
            s.push_str(&nd.name);
            for &a in &nd.attrs {
                s.push(' ');
                s.push_str(&out.nodes[a].name);
                s.push_str("=\"");
                for c in out.nodes[a].value.chars() {
                    match c {
                        '&' => s.push_str("&amp;"),
                        '"' => s.push_str("&quot;"),
                        _ => s.push(c),
                    }
                }
                s.push('"');
            }
            s.push('>');
            if VOID.contains(&lname.as_str()) && nd.ns.is_empty() {
                return;
            }
            let raw = lname == "script" || lname == "style";
            for &c in &nd.children {
                html(out, c, s, raw);
            }
            s.push_str("</");
            s.push_str(&nd.name);
            s.push('>');
        }
        FRAGMENT | DOCUMENT => {
            for &c in &nd.children {
                html(out, c, s, raw_parent);
            }
        }
        _ => {}
    }
}

/// Runs the stylesheet (`si` in `sty`: its document or its element) on
/// `n` in `src`.
/// Where a module's href leads, from the URL of the module naming it.
pub fn resolve(base: &str, href: &str) -> String {
    let b = href.as_bytes();
    let absolute = href.contains("://") || href.starts_with('/') || href.starts_with('\\') || (b.len() > 1 && b[1] == b':');
    if absolute || base.is_empty() {
        return href.into();
    }
    match base.rfind(['/', '\\']) {
        Some(i) => format!("{}{}", &base[..i + 1], href),
        None => href.into(),
    }
}

/// Loads a module (xsl:import, xsl:include): its text from `load`.
fn load_module(url: &str, load: &dyn Fn(&str) -> Option<String>, stack: &[String]) -> R<Doc> {
    if stack.iter().any(|s| s.eq_ignore_ascii_case(url)) || stack.len() > 32 {
        return Err(format!("{url} includes or imports itself"));
    }
    let text = load(url).ok_or_else(|| format!("cannot load the stylesheet {url}"))?;
    let mut d = Doc::new();
    crate::parse::parse(&mut d, &text, url).map_err(|e| format!("{url}: {} (line {})", e.reason.trim_end(), e.line))?;
    d.url = url.into();
    let r = d.document_element();
    if r == NONE || d.nodes[r].ns != XSL || !matches!(d.base_name(r).as_str(), "stylesheet" | "transform") {
        return Err(format!("{url} is not an XSLT stylesheet"));
    }
    Ok(d)
}

/// The stylesheet with its modules: their top-level elements copied
/// under one root in `sheet` (with the namespace declarations of the
/// module's root), each with its import precedence. A module's imports
/// (its includes' too) come first, at lower precedences.
struct Gather<'l> {
    load: &'l dyn Fn(&str) -> Option<String>,
    prec: u32,
    tops: Vec<(usize, u32)>,
    excluded: Vec<String>,
}

impl Gather<'_> {
    fn is(d: &Doc, c: usize, name: &str) -> bool {
        d.kind(c) == ELEMENT && d.nodes[c].ns == XSL && d.base_name(c) == name
    }

    fn href(d: &Doc, c: usize) -> String {
        let a = d.attr(c, "href");
        if a == NONE { String::new() } else { d.nodes[a].value.clone() }
    }

    fn module(&mut self, sheet: &mut Doc, sroot: usize, from: &Doc, froot: usize, url: &str, stack: &mut Vec<String>) -> R<()> {
        stack.push(url.into());
        self.imports(sheet, sroot, from, froot, url, stack)?;
        self.prec += 1;
        let my = self.prec;
        self.emit(sheet, sroot, from, froot, url, my, stack)?;
        stack.pop();
        Ok(())
    }

    fn imports(&mut self, sheet: &mut Doc, sroot: usize, from: &Doc, froot: usize, url: &str, stack: &mut Vec<String>) -> R<()> {
        for &c in &from.nodes[froot].children {
            if Self::is(from, c, "import") {
                let u = resolve(url, &Self::href(from, c));
                let d = load_module(&u, self.load, stack)?;
                let r = d.document_element();
                self.module(sheet, sroot, &d, r, &u, stack)?;
            } else if Self::is(from, c, "include") {
                let u = resolve(url, &Self::href(from, c));
                let d = load_module(&u, self.load, stack)?;
                let r = d.document_element();
                stack.push(u.clone());
                self.imports(sheet, sroot, &d, r, &u, stack)?;
                stack.pop();
            }
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn emit(&mut self, sheet: &mut Doc, sroot: usize, from: &Doc, froot: usize, url: &str, my: u32, stack: &mut Vec<String>) -> R<()> {
        // exclude-result-prefixes of this module's root.
        for name in ["exclude-result-prefixes", "extension-element-prefixes"] {
            let a = from.attr(froot, name);
            if a != NONE {
                for p in from.nodes[a].value.split_whitespace() {
                    if let Some(u) = from.lookup_ns(froot, if p == "#default" { "" } else { p }) {
                        self.excluded.push(u);
                    }
                }
            }
        }
        let decls: Vec<usize> = from.nodes[froot].attrs.iter().copied().filter(|&a| from.nodes[a].name.starts_with("xmlns")).collect();
        for &c in &from.nodes[froot].children {
            if Self::is(from, c, "import") {
                continue;
            }
            if Self::is(from, c, "include") {
                let u = resolve(url, &Self::href(from, c));
                let d = load_module(&u, self.load, stack)?;
                let r = d.document_element();
                stack.push(u.clone());
                self.emit(sheet, sroot, &d, r, &u, my, stack)?;
                stack.pop();
                continue;
            }
            if from.kind(c) != ELEMENT {
                continue;
            }
            let k = sheet.copy_from(from, c, true);
            for &a in &decls {
                let name = &from.nodes[a].name;
                if sheet.attr(k, name) == NONE {
                    let na = sheet.add(ATTRIBUTE, name, &from.nodes[a].value);
                    sheet.nodes[na].ns = XMLNS_URI.into();
                    sheet.nodes[na].parent = k;
                    sheet.nodes[k].attrs.push(na);
                }
            }
            sheet.insert(sroot, k, None);
            self.tops.push((k, my));
        }
        Ok(())
    }
}

/// Runs the stylesheet (`si` in `sty`: its document or its element) on
/// `n` in `src`; `load` gives the text of a module xsl:import or
/// xsl:include names (a file name or URL, resolved against the
/// stylesheet's URL).
/// `sty` None: the stylesheet is in `src` too.
pub fn run(src: &mut Doc, n: usize, sty: Option<&Doc>, si: usize, load: &dyn Fn(&str) -> Option<String>) -> Result<Output, String> {
    let len = src.nodes.len();
    let r = match sty {
        Some(sty) => run_in(src, n, sty, si, load),
        None => {
            // A copy of it, as the source grows while it runs.
            let mut own = Doc::new();
            own.url = src.url.clone();
            let top = if src.kind(si) == DOCUMENT { src.document_element() } else { si };
            if top != NONE {
                let k = own.copy_from(src, top, true);
                own.insert(0, k, None);
            }
            run_in(src, n, &own, 0, load)
        }
    };
    // What document() and msxsl:node-set added goes.
    src.nodes.truncate(len);
    r
}

fn run_in<'a>(src: &'a mut Doc, n: usize, sty: &'a Doc, si: usize, load: &'a dyn Fn(&str) -> Option<String>) -> Result<Output, String> {
    let base = sty.url.clone();
    let root = if sty.kind(si) == DOCUMENT { sty.document_element() } else { si };
    if root == NONE {
        return Err("the stylesheet is empty".into());
    }
    let rns = sty.nodes[root].ns.clone();
    let (xsl, wd) = if rns == XSL {
        (XSL, false)
    } else if rns == WD {
        (WD, true)
    } else {
        // A literal result element as the stylesheet: its xsl:version
        // attribute's namespace says which.
        let v = sty.nodes[root].attrs.iter().copied().find(|&a| sty.base_name(a) == "version" && (sty.nodes[a].ns == XSL || sty.nodes[a].ns == WD));
        match v {
            Some(a) if sty.nodes[a].ns == WD => (WD, true),
            Some(_) => (XSL, false),
            None => {
                // IE 5 stylesheets are often literal result elements with
                // xsl: inside only.
                let uses = |u: &str| sty.nodes[root].attrs.iter().any(|&a| sty.nodes[a].value == u);
                if uses(WD) {
                    (WD, true)
                } else if uses(XSL) {
                    (XSL, false)
                } else {
                    return Err("not a stylesheet".into());
                }
            }
        }
    };
    let is_sheet = sty.nodes[root].ns == xsl && matches!(sty.base_name(root).as_str(), "stylesheet" | "transform");
    let mut sheet = Doc::new();
    let mut g = Gather { load, prec: 0, tops: Vec::new(), excluded: Vec::new() };
    let (sty, root) = if is_sheet && !wd {
        let sroot = sheet.copy_from(sty, root, false);
        sheet.insert(0, sroot, None);
        let mut stack = Vec::new();
        g.module(&mut sheet, sroot, sty, root, &sty.url.clone(), &mut stack)?;
        (&sheet, sroot)
    } else {
        if is_sheet {
            g.tops = sty.nodes[root].children.iter().map(|&c| (c, 1)).collect();
        }
        (sty, root)
    };
    let top = {
        let mut r = n;
        while src.nodes[r].parent != NONE {
            r = src.nodes[r].parent;
        }
        r
    };
    let mut x = X {
        src: RefCell::new(src),
        load,
        base,
        loaded: RefCell::new(BTreeMap::new()),
        pending: RefCell::new(Vec::new()),
        urls: RefCell::new(Vec::new()),
        sty,
        xsl,
        wd,
        tpls: Vec::new(),
        keys: Vec::new(),
        sets: Vec::new(),
        key_index: RefCell::new(None),
        out: RefCell::new(Doc::new()),
        globals: RefCell::new(Vec::new()),
        locals: RefCell::new(Vec::new()),
        current: Cell::new(n),
        cache: RefCell::new(BTreeMap::new()),
        excluded: Vec::new(),
        depth: Cell::new(0),
        cur: Cell::new(None),
        method: None,
        indent: None,
        omit_decl: false,
        encoding: None,
        standalone: None,
    };
    let mut globals = Vec::new();
    if is_sheet {
        x.excluded = g.excluded;
        for (order, (c, prec)) in g.tops.into_iter().enumerate() {
            if !x.is_xsl(c) {
                continue;
            }
            match x.local(c).as_str() {
                "template" => {
                    let pats = match x.attr(c, "match") {
                        Some(m) => x.pattern(&m)?,
                        None => Vec::new(),
                    };
                    let name = x.attr(c, "name");
                    let mode = x.attr(c, "mode").unwrap_or_default();
                    x.tpls.push(Tpl { node: c, pats, name, mode, order, prec, literal: false });
                }
                "variable" | "param" => globals.push(c),
                "key" => {
                    let name = x.attr(c, "name").unwrap_or_default();
                    let pats = x.pattern(&x.attr(c, "match").unwrap_or_default())?.into_iter().map(|(p, _)| p).collect();
                    let use_ = x.compile(&x.attr(c, "use").unwrap_or_else(|| ".".into()))?;
                    let ns = x.ns_at(c);
                    x.keys.push(Key { name, pats, use_, ns });
                }
                "attribute-set" => {
                    let name = x.attr(c, "name").unwrap_or_default();
                    x.sets.push((name, c));
                }
                "output" => {
                    if let Some(m) = x.attr(c, "method") {
                        x.method = Some(match m.as_str() {
                            "html" => Method::Html,
                            "text" => Method::Text,
                            _ => Method::Xml,
                        });
                    }
                    if let Some(i) = x.attr(c, "indent") {
                        x.indent = Some(i == "yes");
                    }
                    x.omit_decl |= x.attr(c, "omit-xml-declaration").as_deref() == Some("yes");
                    if let Some(e) = x.attr(c, "encoding") {
                        x.encoding = Some(e);
                    }
                    if let Some(s) = x.attr(c, "standalone") {
                        x.standalone = Some(s);
                    }
                }
                _ => {}
            }
        }
    } else {
        x.tpls.push(Tpl { node: root, pats: x.pattern("/")?, name: None, mode: String::new(), order: 0, prec: 1, literal: true });
    }
    // The global variables, at the root.
    for g in globals {
        let name = x.attr(g, "name").unwrap_or_default();
        let v = x.value_of(g, top, 1, 1)?;
        x.globals.borrow_mut().push((name, v));
    }
    x.apply(&[n], "", &[], 0)?;
    // How to write it.
    let mut out = x.out.into_inner();
    let first_elem = out.nodes[0].children.iter().copied().find(|&c| out.kind(c) == ELEMENT);
    let text_first = out.nodes[0].children.iter().take_while(|&&c| out.kind(c) != ELEMENT).any(|&c| out.kind(c) == TEXT && !out.nodes[c].value.chars().all(is_space));
    let method = x.method.unwrap_or_else(|| match first_elem {
        Some(e) if !text_first && out.nodes[e].name.eq_ignore_ascii_case("html") && out.nodes[e].ns.is_empty() => Method::Html,
        _ => Method::Xml,
    });
    let ind = x.indent.unwrap_or(method == Method::Html);
    if ind && method != Method::Text {
        for c in out.nodes[0].children.clone() {
            if out.kind(c) == ELEMENT {
                indent(&mut out, c, 1, method == Method::Html);
            }
        }
    }
    let mut body = String::new();
    match method {
        Method::Text => body = out.text(0),
        Method::Html => html(&out, 0, &mut body, false),
        Method::Xml => {
            for (k, &c) in out.nodes[0].children.iter().enumerate() {
                if k > 0 && ind {
                    body.push_str("\r\n");
                }
                body.push_str(&crate::ser::xml(&out, c, true));
            }
        }
    }
    Ok(Output {
        body,
        method,
        decl: !x.omit_decl && !wd,
        encoding: x.encoding.unwrap_or_else(|| if method == Method::Html { "UTF-8".into() } else { "UTF-8".into() }),
        standalone: x.standalone,
    })
}
