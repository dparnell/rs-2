//! Writing nodes out as MSXML does: no indenting, `<a/>` for an empty
//! element, a CR LF after each of the document's children; for the `xml`
//! property (a string) the declaration loses its encoding. Namespaces a
//! node uses that nothing in scope declares are declared on it.

use alloc::string::String;
use alloc::vec::Vec;

use crate::dom::*;

pub struct Ser<'a> {
    doc: &'a Doc,
    out: String,
    /// Declarations made in scope: (prefix, uri), with frame marks.
    scope: Vec<(String, String)>,
    for_save: bool,
}

/// The `xml` of a node.
pub fn xml(doc: &Doc, n: usize, for_save: bool) -> String {
    let mut s = Ser { doc, out: String::new(), scope: Vec::new(), for_save };
    // Declarations of the ancestors are in scope.
    if doc.nodes[n].kind != DOCUMENT {
        let mut chain = Vec::new();
        let mut p = doc.nodes[n].parent;
        if doc.nodes[n].kind == ATTRIBUTE {
            p = NONE;
        }
        while p != NONE {
            chain.push(p);
            p = doc.nodes[p].parent;
        }
        for &a in chain.iter().rev() {
            if doc.nodes[a].kind == ELEMENT {
                for &at in &doc.nodes[a].attrs {
                    if let Some(px) = xmlns_prefix(&doc.nodes[at].name) {
                        s.scope.push((px.into(), doc.nodes[at].value.clone()));
                    }
                }
                let px = doc.prefix(a);
                s.scope.push((px.into(), doc.nodes[a].ns.clone()));
            }
        }
    }
    s.node(n);
    s.out
}

fn xmlns_prefix(name: &str) -> Option<&str> {
    if name == "xmlns" {
        Some("")
    } else {
        name.strip_prefix("xmlns:")
    }
}

pub fn escape_text(s: &str, out: &mut String) {
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            _ => out.push(c),
        }
    }
}

pub fn escape_attr(s: &str, out: &mut String) {
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '"' => out.push_str("&quot;"),
            _ => out.push(c),
        }
    }
}

impl Ser<'_> {
    fn bound(&self, prefix: &str) -> Option<&str> {
        self.scope.iter().rev().find(|(p, _)| p == prefix).map(|(_, u)| u.as_str())
    }

    fn node(&mut self, n: usize) {
        let d = self.doc;
        let nd = &d.nodes[n];
        match nd.kind {
            DOCUMENT => {
                for &c in &nd.children {
                    self.node(c);
                    self.out.push_str("\r\n");
                }
            }
            FRAGMENT | ENTITY => {
                for &c in &nd.children {
                    self.node(c);
                }
            }
            // XSLT's disable-output-escaping text is named "raw".
            TEXT if nd.name == "raw" => self.out.push_str(&nd.value),
            TEXT => escape_text(&nd.value, &mut self.out),
            CDATA => {
                self.out.push_str("<![CDATA[");
                self.out.push_str(&nd.value);
                self.out.push_str("]]>");
            }
            COMMENT => {
                self.out.push_str("<!--");
                self.out.push_str(&nd.value);
                self.out.push_str("-->");
            }
            PI => {
                self.out.push_str("<?");
                self.out.push_str(&nd.name);
                let mut data = nd.value.clone();
                if nd.name == "xml" && !self.for_save {
                    data = strip_encoding(&data);
                }
                if !data.is_empty() {
                    self.out.push(' ');
                    self.out.push_str(&data);
                }
                self.out.push_str("?>");
            }
            ENTITY_REF => {
                self.out.push('&');
                self.out.push_str(&nd.name);
                self.out.push(';');
            }
            DOCTYPE => {
                self.out.push_str("<!DOCTYPE ");
                self.out.push_str(&nd.name);
                self.out.push_str(&nd.value);
                self.out.push('>');
            }
            NOTATION => {}
            ATTRIBUTE => {
                self.out.push_str(&nd.name);
                self.out.push_str("=\"");
                escape_attr(&nd.value, &mut self.out);
                self.out.push('"');
            }
            ELEMENT => {
                let mark = self.scope.len();
                self.out.push('<');
                self.out.push_str(&nd.name);
                for &a in &nd.attrs {
                    if let Some(px) = xmlns_prefix(&d.nodes[a].name) {
                        self.scope.push((px.into(), d.nodes[a].value.clone()));
                    }
                }
                // Namespaces used here and not declared.
                let mut extra: Vec<(String, String)> = Vec::new();
                let px = d.prefix(n);
                let want = &nd.ns;
                let have = self.bound(px).unwrap_or("");
                if have != want && px != "xml" {
                    extra.push((px.into(), want.clone()));
                }
                for &a in &nd.attrs {
                    let an = &d.nodes[a];
                    let apx = d.prefix(a);
                    if apx.is_empty() || apx == "xmlns" || apx == "xml" {
                        continue;
                    }
                    if self.bound(apx) != Some(an.ns.as_str()) && !extra.iter().any(|(p, _)| p == apx) && !an.ns.is_empty() {
                        extra.push((apx.into(), an.ns.clone()));
                    }
                }
                for &a in &nd.attrs {
                    self.out.push(' ');
                    self.node(a);
                }
                for (p, u) in extra {
                    self.out.push_str(if p.is_empty() { " xmlns" } else { " xmlns:" });
                    self.out.push_str(&p);
                    self.out.push_str("=\"");
                    escape_attr(&u, &mut self.out);
                    self.out.push('"');
                    self.scope.push((p, u));
                }
                if nd.children.is_empty() {
                    self.out.push_str("/>");
                } else {
                    self.out.push('>');
                    for &c in &nd.children {
                        self.node(c);
                    }
                    self.out.push_str("</");
                    self.out.push_str(&nd.name);
                    self.out.push('>');
                }
                self.scope.truncate(mark);
            }
            _ => {}
        }
    }
}

/// The declaration's data without its `encoding="..."`.
pub fn strip_encoding(data: &str) -> String {
    let Some(i) = data.find("encoding") else { return data.into() };
    let rest = &data[i + 8..];
    let Some(eq) = rest.find('=') else { return data.into() };
    let after = rest[eq + 1..].trim_start();
    let Some(q) = after.chars().next() else { return data.into() };
    let Some(end) = after[1..].find(q) else { return data.into() };
    let tail = &after[1 + end + 1..];
    let mut s = String::from(data[..i].trim_end());
    let tail = tail.trim_start();
    if !tail.is_empty() {
        s.push(' ');
        s.push_str(tail);
    }
    s
}
