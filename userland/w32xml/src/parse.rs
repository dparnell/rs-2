//! The XML parser: well-formed XML 1.0 with namespaces into a Doc, as
//! MSXML builds it (the xml declaration a PI named "xml", whitespace-only
//! text dropped unless preserveWhiteSpace or xml:space="preserve", the
//! document type's internal general entities expanded). Errors carry
//! MSXML's codes and messages.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use crate::dom::*;

pub const E_INVALID_CHAR: u32 = 0xC00C_E504;
pub const E_UNEXPECTED_END: u32 = 0xC00C_E558;
pub const E_TAG_MISMATCH: u32 = 0xC00C_E56D;
pub const E_UNDEF_ENTITY: u32 = 0xC00C_E002;
pub const E_UNDEF_PREFIX: u32 = 0xC00C_E01D;
pub const E_DUP_ATTR: u32 = 0xC00C_E50D;
pub const E_MULTI_ROOT: u32 = 0xC00C_E555;
pub const E_NO_ROOT: u32 = 0xC00C_E558;
pub const E_SYNTAX: u32 = 0xC00C_E513;
pub const E_MISSING_SEMI: u32 = 0xC00C_E506;
pub const E_BAD_DECL: u32 = 0xC00C_E50E;

struct P<'a> {
    s: &'a [char],
    i: usize,
    doc: &'a mut Doc,
    preserve: bool,
    /// (node, after its start tag, after its end tag), by node.
    pos: Vec<(usize, u32, u32)>,
}

/// A parsed document's text and where its elements and text were in it,
/// for validation's errors.
pub struct Src {
    s: Vec<char>,
    pub pos: Vec<(usize, u32, u32)>,
}

impl Src {
    /// An error at `at` in the text (nowhere: None).
    pub fn err(&self, code: u32, reason: &str, at: Option<u32>, url: &str) -> ParseErr {
        match at {
            Some(p) => locate(&self.s, p as usize, code, reason, url),
            None => ParseErr { code, reason: format!("{reason}\r\n"), url: url.into(), ..Default::default() },
        }
    }

    /// From `at`, at this line and column (from 1), to `to` after it.
    pub fn step(&self, at: usize, mut line: i32, mut col: i32, to: usize) -> (usize, i32, i32) {
        let to = to.min(self.s.len());
        if to <= at {
            return (at, line, col);
        }
        for &c in &self.s[at..to] {
            (line, col) = if c == '\n' { (line + 1, 1) } else { (line, col + 1) };
        }
        (to, line, col)
    }
}

fn locate(s: &[char], pos: usize, code: u32, reason: &str, url: &str) -> ParseErr {
    let pos = pos.min(s.len());
    let mut line = 1;
    let mut start = 0;
    for (k, &c) in s[..pos].iter().enumerate() {
        if c == '\n' {
            line += 1;
            start = k + 1;
        }
    }
    let end = s[start..].iter().position(|&c| c == '\n').map(|e| start + e).unwrap_or(s.len());
    ParseErr {
        code,
        reason: format!("{reason}\r\n"),
        line,
        linepos: (pos - start + 1) as i32,
        filepos: pos as i32,
        src: s[start..end].iter().collect(),
        url: url.into(),
    }
}

pub struct Fail {
    pub code: u32,
    pub reason: String,
    pub pos: usize,
}

type R<T> = Result<T, Fail>;

/// Parses `text` into the (cleared) document. On an error the document is
/// left empty and the error describes where.
pub fn parse(doc: &mut Doc, text: &str, url: &str) -> Result<(), ParseErr> {
    parse_src(doc, text, url).map(|_| ())
}

/// parse, keeping the text and where its nodes were.
pub fn parse_src(doc: &mut Doc, text: &str, url: &str) -> Result<Src, ParseErr> {
    doc.clear();
    // Line ends become LF.
    let mut s: Vec<char> = Vec::with_capacity(text.len());
    let mut it = text.chars().peekable();
    while let Some(c) = it.next() {
        if c == '\r' {
            if it.peek() == Some(&'\n') {
                it.next();
            }
            s.push('\n');
        } else {
            s.push(c);
        }
    }
    let preserve = doc.preserve_ws;
    let mut p = P { s: &s, i: 0, doc, preserve, pos: Vec::new() };
    if p.s.first() == Some(&'\u{feff}') {
        p.i = 1;
    }
    match p.document() {
        Ok(()) => {
            let mut pos = core::mem::take(&mut p.pos);
            pos.sort_by_key(|x| x.0);
            Ok(Src { s, pos })
        }
        Err(f) => {
            p.doc.clear();
            Err(locate(&s, f.pos, f.code, &f.reason, url))
        }
    }
}

pub fn name_start(c: char) -> bool {
    c.is_alphabetic() || c == '_' || c == ':' || (c as u32) >= 0xC0 && !matches!(c as u32, 0xD7 | 0xF7)
}

/// The system literal of an external ID (`SYSTEM "s"`, `PUBLIC "p" "s"`).
fn system_id(ext: &str) -> String {
    let mut lits = Vec::new();
    let mut rest = ext;
    while let Some(k) = rest.find(['"', '\'']) {
        let q = rest.as_bytes()[k] as char;
        let tail = &rest[k + 1..];
        let Some(e) = tail.find(q) else { break };
        lits.push(String::from(&tail[..e]));
        rest = &tail[e + 1..];
    }
    lits.pop().unwrap_or_default()
}

pub fn name_char(c: char) -> bool {
    name_start(c) || c.is_ascii_digit() || c == '-' || c == '.' || c == '\u{b7}' || c.is_numeric()
}

impl P<'_> {
    fn fail<T>(&self, code: u32, reason: impl Into<String>) -> R<T> {
        Err(Fail { code, reason: reason.into(), pos: self.i })
    }

    fn peek(&self) -> Option<char> {
        self.s.get(self.i).copied()
    }

    fn at(&self, lit: &str) -> bool {
        let mut k = self.i;
        for c in lit.chars() {
            if self.s.get(k) != Some(&c) {
                return false;
            }
            k += 1;
        }
        true
    }

    fn eat(&mut self, lit: &str) -> bool {
        if self.at(lit) {
            self.i += lit.chars().count();
            true
        } else {
            false
        }
    }

    fn skip_ws(&mut self) -> bool {
        let st = self.i;
        while self.peek().is_some_and(is_space) {
            self.i += 1;
        }
        self.i > st
    }

    fn name(&mut self) -> R<String> {
        match self.peek() {
            Some(c) if name_start(c) => {}
            Some(_) => return self.fail(E_INVALID_CHAR, "A name contained an invalid character."),
            None => return self.fail(E_UNEXPECTED_END, "Unexpected end of input."),
        }
        let st = self.i;
        while self.peek().is_some_and(name_char) {
            self.i += 1;
        }
        Ok(self.s[st..self.i].iter().collect())
    }

    /// Up to (not past) `end`; the text between.
    fn until(&mut self, end: &str, what: &str) -> R<String> {
        let st = self.i;
        while !self.at(end) {
            if self.i >= self.s.len() {
                self.i = st;
                return self.fail(E_UNEXPECTED_END, format!("The {what} was not closed."));
            }
            self.i += 1;
        }
        let t: String = self.s[st..self.i].iter().collect();
        self.i += end.chars().count();
        Ok(t)
    }

    fn document(&mut self) -> R<()> {
        let mut first = true;
        loop {
            if first && self.at("<?xml") && self.s.get(self.i + 5).is_some_and(|&c| is_space(c)) {
                self.i += 5;
                let data = self.until("?>", "declaration")?;
                let data = String::from(data.trim());
                if pseudo_attr(&data, "version").is_none() {
                    return self.fail(E_BAD_DECL, "Required attribute 'version' is missing.");
                }
                let pi = self.doc.add(PI, "xml", &data);
                self.doc.insert(0, pi, None);
                first = false;
                continue;
            }
            first = false;
            self.skip_ws();
            let Some(_) = self.peek() else { break };
            if self.at("<?") {
                let pi = self.pi()?;
                self.doc.insert(0, pi, None);
            } else if self.at("<!--") {
                let c = self.comment()?;
                self.doc.insert(0, c, None);
            } else if self.at("<!DOCTYPE") {
                self.doctype()?;
            } else if self.at("<") {
                if self.doc.document_element() != NONE {
                    return self.fail(E_MULTI_ROOT, "Only one top level element is allowed in an XML document.");
                }
                let e = self.element(0)?;
                let _ = e;
            } else {
                return self.fail(E_INVALID_CHAR, "Invalid at the top level of the document.");
            }
        }
        if self.doc.document_element() == NONE {
            return self.fail(E_NO_ROOT, "XML document must have a top level element.");
        }
        Ok(())
    }

    fn pi(&mut self) -> R<usize> {
        self.i += 2;
        let target = self.name()?;
        if target.eq_ignore_ascii_case("xml") {
            return self.fail(E_BAD_DECL, "Invalid xml declaration.");
        }
        self.skip_ws();
        let data = self.until("?>", "processing instruction")?;
        Ok(self.doc.add(PI, &target, &data))
    }

    fn comment(&mut self) -> R<usize> {
        self.i += 4;
        let t = self.until("-->", "comment")?;
        Ok(self.doc.add(COMMENT, "", &t))
    }

    fn doctype(&mut self) -> R<()> {
        self.i += 9;
        self.skip_ws();
        let name = self.name()?;
        let st = self.i;
        // External ID and the internal subset, kept as text.
        let mut subset = String::new();
        loop {
            match self.peek() {
                None => return self.fail(E_UNEXPECTED_END, "The DOCTYPE declaration was not closed."),
                Some('[') => {
                    self.i += 1;
                    let ss = self.i;
                    self.subset()?;
                    subset = self.s[ss..self.i - 1].iter().collect();
                }
                Some('"') | Some('\'') => {
                    let q = self.peek().unwrap();
                    self.i += 1;
                    let mut b = [0u8; 4];
                    self.until(q.encode_utf8(&mut b), "literal")?;
                }
                Some('>') => {
                    self.i += 1;
                    break;
                }
                Some(_) => self.i += 1,
            }
        }
        let ext: String = self.s[st..self.i - 1].iter().collect();
        let ext = ext.split('[').next().unwrap_or("").trim();
        let mut text = String::new();
        if !ext.is_empty() {
            text.push(' ');
            text.push_str(ext);
        }
        if !subset.is_empty() || self.s[st..self.i].contains(&'[') {
            text.push_str(" [");
            text.push_str(&subset);
            text.push(']');
        }
        let d = self.doc.add(DOCTYPE, &name, &text);
        self.doc.insert(0, d, None);
        // Its DTD: the internal subset and the external one.
        let sys = system_id(ext);
        let url = if sys.is_empty() { None } else { Some(crate::xslt::resolve(&self.doc.url, &sys)) };
        let load = |u: &str| crate::docm::fetch_text(u);
        let mut ents = core::mem::take(&mut self.doc.entities);
        let r = crate::schema::dtd(&name, &subset, url.as_deref(), self.doc.resolve_ext, &load, &mut ents);
        self.doc.entities = ents;
        match r {
            Ok(s) => {
                if let Some(m) = &s.missing {
                    if self.doc.validate {
                        return self.fail(crate::schema::E_NOT_FOUND, format!("The system cannot locate the object specified.\r\nError processing resource '{m}'."));
                    }
                }
                self.doc.dtd = Some(alloc::rc::Rc::new(s));
            }
            Err(m) => {
                if self.doc.validate {
                    return self.fail(E_SYNTAX, m);
                }
            }
        }
        Ok(())
    }

    /// The internal subset up to its `]`: entity declarations are kept.
    fn subset(&mut self) -> R<()> {
        loop {
            self.skip_ws();
            match self.peek() {
                None => return self.fail(E_UNEXPECTED_END, "The DOCTYPE declaration was not closed."),
                Some(']') => {
                    self.i += 1;
                    return Ok(());
                }
                _ => {}
            }
            if self.at("<!--") {
                self.i += 4;
                self.until("-->", "comment")?;
            } else if self.at("<?") {
                self.i += 2;
                self.until("?>", "processing instruction")?;
            } else if self.eat("<!ENTITY") {
                self.skip_ws();
                let pe = self.eat("%");
                self.skip_ws();
                let name = self.name()?;
                self.skip_ws();
                let mut value = None;
                if let Some(q @ ('"' | '\'')) = self.peek() {
                    self.i += 1;
                    let mut b = [0u8; 4];
                    let raw = self.until(q.encode_utf8(&mut b), "literal")?;
                    value = Some(self.expand_refs(&raw)?);
                }
                self.until(">", "entity declaration")?;
                if let (false, Some(v)) = (pe, value) {
                    if !self.doc.entities.iter().any(|(n, _)| *n == name) {
                        self.doc.entities.push((name, v));
                    }
                }
            } else if self.at("<!") {
                // ELEMENT, ATTLIST, NOTATION: skipped, quotes respected.
                self.i += 2;
                loop {
                    match self.peek() {
                        None => return self.fail(E_UNEXPECTED_END, "The declaration was not closed."),
                        Some('>') => {
                            self.i += 1;
                            break;
                        }
                        Some(q @ ('"' | '\'')) => {
                            self.i += 1;
                            let mut b = [0u8; 4];
                            self.until(q.encode_utf8(&mut b), "literal")?;
                        }
                        _ => self.i += 1,
                    }
                }
            } else if self.eat("%") {
                self.name()?;
                self.eat(";");
            } else {
                return self.fail(E_SYNTAX, "Invalid syntax in the DOCTYPE declaration.");
            }
        }
    }

    /// Character references in an entity's literal value.
    fn expand_refs(&self, raw: &str) -> R<String> {
        let mut out = String::new();
        let mut rest = raw;
        while let Some(k) = rest.find("&#") {
            out.push_str(&rest[..k]);
            let tail = &rest[k + 2..];
            let Some(e) = tail.find(';') else { break };
            let num = &tail[..e];
            let v = if let Some(h) = num.strip_prefix('x') { u32::from_str_radix(h, 16).ok() } else { num.parse().ok() };
            out.push(v.and_then(char::from_u32).unwrap_or('\u{fffd}'));
            rest = &tail[e + 1..];
        }
        out.push_str(rest);
        Ok(out)
    }

    /// A reference after its `&`: the text it stands for.
    fn reference(&mut self, out: &mut String) -> R<()> {
        if self.eat("#") {
            let hex = self.eat("x");
            let st = self.i;
            while self.peek().is_some_and(|c| c.is_ascii_hexdigit()) {
                self.i += 1;
            }
            let digits: String = self.s[st..self.i].iter().collect();
            if !self.eat(";") {
                return self.fail(E_MISSING_SEMI, "Missing semi-colon in character entity reference.");
            }
            let v = if hex { u32::from_str_radix(&digits, 16).ok() } else { digits.parse().ok() };
            match v.and_then(char::from_u32) {
                Some(c) if c != '\0' => out.push(c),
                _ => return self.fail(E_INVALID_CHAR, "Invalid character reference."),
            }
            return Ok(());
        }
        let name = self.name()?;
        if !self.eat(";") {
            return self.fail(E_MISSING_SEMI, "Missing semi-colon in entity reference.");
        }
        match name.as_str() {
            "lt" => out.push('<'),
            "gt" => out.push('>'),
            "amp" => out.push('&'),
            "apos" => out.push('\''),
            "quot" => out.push('"'),
            _ => match self.doc.entities.iter().find(|(n, _)| *n == name) {
                Some((_, v)) => {
                    // Its own references (one level).
                    let v = v.clone();
                    let mut k = 0;
                    let b = v.as_bytes();
                    while k < b.len() {
                        let rest = &v[k..];
                        let simple = [("&lt;", '<'), ("&gt;", '>'), ("&amp;", '&'), ("&apos;", '\''), ("&quot;", '"')];
                        if let Some((lit, c)) = simple.iter().find(|(l, _)| rest.starts_with(l)) {
                            out.push(*c);
                            k += lit.len();
                        } else {
                            let c = rest.chars().next().unwrap();
                            out.push(c);
                            k += c.len_utf8();
                        }
                    }
                }
                None => {
                    return self.fail(E_UNDEF_ENTITY, format!("Reference to undefined entity '{name}'."));
                }
            },
        }
        Ok(())
    }

    /// An element and its content, put under `parent`. Iterative: an
    /// explicit stack of open elements.
    fn element(&mut self, parent: usize) -> R<usize> {
        // (element, preserve whitespace)
        let mut stack: Vec<(usize, bool, usize)> = Vec::new();
        let mut root = NONE;
        let mut parent = parent;
        let mut text = String::new();
        let mut text_ws = true;
        loop {
            // A start tag.
            if self.peek() == Some('<') && self.s.get(self.i + 1).is_some_and(|&c| name_start(c)) {
                if let Some(&(cur, pres, _)) = stack.last() {
                    if !text.is_empty() {
                        if !text_ws || pres {
                            let t = self.doc.add(TEXT, "", &text);
                            self.pos.push((t, self.i as u32, self.i as u32));
                            self.doc.insert(cur, t, None);
                        }
                        text.clear();
                        text_ws = true;
                    }
                }
                self.i += 1;
                let name = self.name()?;
                let e = self.doc.add(ELEMENT, &name, "");
                loop {
                    let ws = self.skip_ws();
                    match self.peek() {
                        Some('>') | Some('/') => break,
                        None => return self.fail(E_UNEXPECTED_END, "Unexpected end of input."),
                        Some(_) if !ws => return self.fail(E_SYNTAX, "Missing white space between attributes."),
                        Some(_) => {}
                    }
                    let an = self.name()?;
                    self.skip_ws();
                    if !self.eat("=") {
                        return self.fail(E_SYNTAX, "Missing equals sign between attribute and attribute value.");
                    }
                    self.skip_ws();
                    let q = match self.peek() {
                        Some(q @ ('"' | '\'')) => q,
                        _ => return self.fail(E_SYNTAX, "A string literal was expected, but no opening quote character was found."),
                    };
                    self.i += 1;
                    let mut v = String::new();
                    loop {
                        match self.peek() {
                            None => return self.fail(E_UNEXPECTED_END, "Unexpected end of input."),
                            Some(c) if c == q => {
                                self.i += 1;
                                break;
                            }
                            Some('<') => return self.fail(E_INVALID_CHAR, "A '<' character cannot be used in attribute value."),
                            Some('&') => {
                                self.i += 1;
                                self.reference(&mut v)?;
                            }
                            Some('\t') | Some('\n') => {
                                v.push(' ');
                                self.i += 1;
                            }
                            Some(c) => {
                                v.push(c);
                                self.i += 1;
                            }
                        }
                    }
                    if self.doc.attr(e, &an) != NONE {
                        return self.fail(E_DUP_ATTR, format!("Duplicate attribute '{an}'."));
                    }
                    let a = self.doc.add(ATTRIBUTE, &an, &v);
                    self.doc.nodes[a].parent = e;
                    self.doc.nodes[e].attrs.push(a);
                }
                self.defaults(e);
                self.doc.insert(parent, e, None);
                // Namespaces, now that its xmlns attributes are there.
                self.resolve(e)?;
                let space = self.doc.attr(e, "xml:space");
                let pres = if space != NONE {
                    self.doc.nodes[space].value == "preserve"
                } else {
                    stack.last().map(|s| s.1).unwrap_or(self.preserve)
                };
                if root == NONE {
                    root = e;
                }
                if self.eat("/>") {
                    self.pos.push((e, self.i as u32, self.i as u32));
                    if stack.is_empty() {
                        return Ok(root);
                    }
                    continue;
                }
                if !self.eat(">") {
                    return self.fail(E_SYNTAX, "Expecting '>'.");
                }
                self.pos.push((e, self.i as u32, self.i as u32));
                stack.push((e, pres, self.pos.len() - 1));
                parent = e;
                text.clear();
                text_ws = true;
                continue;
            }
            // Content of the open element.
            let Some(&(cur, pres, pi)) = stack.last() else { return Ok(root) };
            match self.peek() {
                None => {
                    let n = self.doc.nodes[cur].name.clone();
                    return self.fail(E_UNEXPECTED_END, format!("The following tags were not closed: {n}."));
                }
                Some('<') => {
                    // Text so far.
                    if !text.is_empty() {
                        if !text_ws || pres {
                            let t = self.doc.add(TEXT, "", &text);
                            self.pos.push((t, self.i as u32, self.i as u32));
                            self.doc.insert(cur, t, None);
                        }
                        text.clear();
                        text_ws = true;
                    }
                    if self.eat("</") {
                        let name = self.name()?;
                        self.skip_ws();
                        if !self.eat(">") {
                            return self.fail(E_SYNTAX, "Expecting '>'.");
                        }
                        let open = &self.doc.nodes[cur].name;
                        if *open != name {
                            let open = open.clone();
                            return self.fail(E_TAG_MISMATCH, format!("End tag '{name}' does not match the start tag '{open}'."));
                        }
                        self.pos[pi].2 = self.i as u32;
                        stack.pop();
                        match stack.last() {
                            Some(&(p, _, _)) => parent = p,
                            None => return Ok(root),
                        }
                    } else if self.at("<!--") {
                        let c = self.comment()?;
                        self.doc.insert(cur, c, None);
                    } else if self.eat("<![CDATA[") {
                        let t = self.until("]]>", "CDATA section")?;
                        let c = self.doc.add(CDATA, "", &t);
                        self.doc.insert(cur, c, None);
                    } else if self.at("<?") {
                        let pi = self.pi()?;
                        self.doc.insert(cur, pi, None);
                    } else if self.s.get(self.i + 1).is_some_and(|&c| name_start(c)) {
                        continue;
                    } else {
                        self.i += 1;
                        return self.fail(E_INVALID_CHAR, "A name contained an invalid character.");
                    }
                }
                Some('&') => {
                    self.i += 1;
                    self.reference(&mut text)?;
                    text_ws = false;
                }
                Some(c) => {
                    if !is_space(c) {
                        text_ws = false;
                        if c == ']' && self.at("]]>") {
                            return self.fail(E_INVALID_CHAR, "The literal string ']]>' is not allowed in element content.");
                        }
                    }
                    text.push(c);
                    self.i += 1;
                }
            }
        }
    }

    /// The DTD's default attributes an element lacks, and its typed
    /// attributes' values normalized.
    fn defaults(&mut self, e: usize) {
        let Some(dtd) = self.doc.dtd.clone() else { return };
        let Some(decl) = dtd.elems.iter().find(|x| x.key == self.doc.nodes[e].name) else { return };
        for def in &decl.attrs {
            let a = self.doc.attr(e, &def.name);
            if a != NONE {
                let v = core::mem::take(&mut self.doc.nodes[a].value);
                self.doc.nodes[a].value = crate::schema::normalize(v, &def.ty);
                continue;
            }
            if let crate::schema::Dflt::Value(v) | crate::schema::Dflt::Fixed(v) = &def.dflt {
                let a = self.doc.add(ATTRIBUTE, &def.name, v);
                self.doc.nodes[a].parent = e;
                self.doc.nodes[e].attrs.push(a);
                self.doc.defaulted.push(a);
            }
        }
    }

    fn resolve(&mut self, e: usize) -> R<()> {
        let prefix = String::from(self.doc.prefix(e));
        match self.doc.lookup_ns(e, &prefix) {
            Some(ns) => self.doc.nodes[e].ns = ns,
            None => return self.fail(E_UNDEF_PREFIX, format!("Reference to undeclared namespace prefix: '{prefix}'.")),
        }
        let attrs = self.doc.nodes[e].attrs.clone();
        for a in attrs {
            let name = self.doc.nodes[a].name.clone();
            let ns = if name == "xmlns" || name.starts_with("xmlns:") {
                Some(String::from(XMLNS_URI))
            } else if let Some(i) = name.find(':') {
                self.doc.lookup_ns(e, &name[..i])
            } else {
                Some(String::new())
            };
            match ns {
                Some(ns) => self.doc.nodes[a].ns = ns,
                None => {
                    let p = &name[..name.find(':').unwrap_or(0)];
                    return self.fail(E_UNDEF_PREFIX, format!("Reference to undeclared namespace prefix: '{p}'."));
                }
            }
        }
        Ok(())
    }
}
