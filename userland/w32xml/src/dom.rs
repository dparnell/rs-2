//! The document: its nodes in an arena (a node is its index), as MSXML's
//! DOM sees them. Nothing here knows of COM: com.rs keeps a node's COM
//! object in `Node::com` so that a node has one interface pointer.

use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;

use crate::schema::Schema;

pub const NONE: usize = usize::MAX;

pub const ELEMENT: u8 = 1;
pub const ATTRIBUTE: u8 = 2;
pub const TEXT: u8 = 3;
pub const CDATA: u8 = 4;
pub const ENTITY_REF: u8 = 5;
pub const ENTITY: u8 = 6;
pub const PI: u8 = 7;
pub const COMMENT: u8 = 8;
pub const DOCUMENT: u8 = 9;
pub const DOCTYPE: u8 = 10;
pub const FRAGMENT: u8 = 11;
pub const NOTATION: u8 = 12;

pub const XMLNS_URI: &str = "http://www.w3.org/2000/xmlns/";
pub const XML_URI: &str = "http://www.w3.org/XML/1998/namespace";

pub struct Node {
    pub kind: u8,
    /// The qualified name (elements, attributes, a PI's target, the
    /// document type's and an entity reference's name).
    pub name: String,
    /// Character data, an attribute's value, a PI's data, the document
    /// type's internal subset.
    pub value: String,
    /// The namespace URI.
    pub ns: String,
    /// The parent (an attribute's is its element: `owner`).
    pub parent: usize,
    pub children: Vec<usize>,
    pub attrs: Vec<usize>,
    /// Where it was last seen in its parent's children.
    pub hint: u32,
    /// Its COM object, when it has one.
    pub com: usize,
}

/// A parse error, as IXMLDOMParseError gives it.
#[derive(Clone, Default)]
pub struct ParseErr {
    pub code: u32,
    pub reason: String,
    pub line: i32,
    pub linepos: i32,
    pub filepos: i32,
    pub src: String,
    pub url: String,
}

pub struct Doc {
    pub nodes: Vec<Node>,
    /// The COM objects that hold the document (com.rs).
    pub refs: u32,
    pub preserve_ws: bool,
    pub async_: bool,
    pub validate: bool,
    pub resolve_ext: bool,
    pub err: ParseErr,
    pub url: String,
    pub ready: i32,
    /// IDispatch of onreadystatechange.
    pub onready: usize,
    /// SelectionNamespaces' prefixes and URIs.
    pub sel_ns: Vec<(String, String)>,
    pub sel_ns_text: String,
    pub sel_lang: String,
    /// The general entities the document type declares.
    pub entities: Vec<(String, String)>,
    /// Its DTD (schema.rs).
    pub dtd: Option<Rc<Schema>>,
    /// The XDR schemas of its x-schema: namespaces.
    pub xschemas: Vec<(String, Rc<Schema>)>,
    /// `schemas`: an XMLSchemaCache (referenced), or 0.
    pub schemas: usize,
    /// Attributes its DTD or schema added (not `specified`).
    pub defaulted: Vec<usize>,
}

impl Doc {
    pub fn new() -> Doc {
        let mut d = Doc {
            nodes: Vec::new(),
            refs: 0,
            preserve_ws: false,
            async_: true,
            validate: true,
            resolve_ext: true,
            err: ParseErr::default(),
            url: String::new(),
            ready: 4,
            onready: 0,
            sel_ns: Vec::new(),
            sel_ns_text: String::new(),
            sel_lang: String::from("XSLPattern"),
            entities: Vec::new(),
            dtd: None,
            xschemas: Vec::new(),
            schemas: 0,
            defaulted: Vec::new(),
        };
        d.add(DOCUMENT, "#document", "");
        d
    }

    pub fn add(&mut self, kind: u8, name: &str, value: &str) -> usize {
        self.nodes.push(Node {
            kind,
            name: String::from(name),
            value: String::from(value),
            ns: String::new(),
            parent: NONE,
            children: Vec::new(),
            attrs: Vec::new(),
            hint: 0,
            com: 0,
        });
        self.nodes.len() - 1
    }

    pub fn kind(&self, n: usize) -> u8 {
        self.nodes[n].kind
    }

    /// The document's children go; the document stays node 0. Nodes that
    /// COM objects still hold stay (detached), the rest are dropped.
    pub fn clear(&mut self) {
        let kids = core::mem::take(&mut self.nodes[0].children);
        for k in kids {
            self.nodes[k].parent = NONE;
        }
        self.entities.clear();
        self.dtd = None;
        self.xschemas.clear();
        self.defaulted.clear();
        // Drop the arena's tail when nothing refers to it.
        if self.nodes.iter().skip(1).all(|n| n.com == 0) {
            self.nodes.truncate(1);
        }
    }

    pub fn node_name(&self, n: usize) -> String {
        let nd = &self.nodes[n];
        match nd.kind {
            TEXT => "#text".into(),
            CDATA => "#cdata-section".into(),
            COMMENT => "#comment".into(),
            DOCUMENT => "#document".into(),
            FRAGMENT => "#document-fragment".into(),
            _ => nd.name.clone(),
        }
    }

    pub fn prefix(&self, n: usize) -> &str {
        let name = &self.nodes[n].name;
        match self.nodes[n].kind {
            ELEMENT | ATTRIBUTE => name.find(':').map(|i| &name[..i]).unwrap_or(""),
            _ => "",
        }
    }

    pub fn base_name(&self, n: usize) -> String {
        let nd = &self.nodes[n];
        match nd.kind {
            ELEMENT | ATTRIBUTE => nd.name.rsplit(':').next().unwrap_or("").into(),
            TEXT | CDATA | COMMENT | DOCUMENT | FRAGMENT => String::new(),
            _ => nd.name.clone(),
        }
    }

    /// Its position among its parent's children.
    pub fn index_in_parent(&mut self, n: usize) -> Option<usize> {
        let p = self.nodes[n].parent;
        if p == NONE || self.nodes[n].kind == ATTRIBUTE {
            return None;
        }
        let h = self.nodes[n].hint as usize;
        let kids = &self.nodes[p].children;
        let i = if kids.get(h) == Some(&n) { h } else { kids.iter().position(|&c| c == n)? };
        self.nodes[n].hint = i as u32;
        Some(i)
    }

    pub fn sibling(&mut self, n: usize, next: bool) -> usize {
        let Some(i) = self.index_in_parent(n) else { return NONE };
        let p = self.nodes[n].parent;
        let kids = &self.nodes[p].children;
        let j = if next { i + 1 } else { i.wrapping_sub(1) };
        match kids.get(j) {
            Some(&s) => {
                self.nodes[s].hint = j as u32;
                s
            }
            None => NONE,
        }
    }

    pub fn parent(&self, n: usize) -> usize {
        if self.nodes[n].kind == ATTRIBUTE { NONE } else { self.nodes[n].parent }
    }

    pub fn is_ancestor_or_self(&self, a: usize, mut n: usize) -> bool {
        while n != NONE {
            if n == a {
                return true;
            }
            n = self.nodes[n].parent;
        }
        false
    }

    pub fn document_element(&self) -> usize {
        self.nodes[0].children.iter().copied().find(|&c| self.nodes[c].kind == ELEMENT).unwrap_or(NONE)
    }

    /// Takes a node out of its parent (or its element, for an attribute).
    pub fn detach(&mut self, n: usize) {
        let p = self.nodes[n].parent;
        if p == NONE {
            return;
        }
        if self.nodes[n].kind == ATTRIBUTE {
            self.nodes[p].attrs.retain(|&a| a != n);
        } else if let Some(i) = self.index_in_parent(n) {
            self.nodes[p].children.remove(i);
        }
        self.nodes[n].parent = NONE;
    }

    /// May `child` go under `parent`? (HIERARCHY_REQUEST_ERR otherwise.)
    pub fn can_hold(&self, parent: usize, child: usize) -> bool {
        let pk = self.nodes[parent].kind;
        let ck = self.nodes[child].kind;
        if ck == ATTRIBUTE || ck == DOCUMENT || self.is_ancestor_or_self(child, parent) {
            return false;
        }
        match pk {
            ELEMENT | FRAGMENT | ENTITY_REF | ENTITY => ck != DOCTYPE,
            DOCUMENT => match ck {
                ELEMENT => self.document_element() == NONE || self.document_element() == child,
                PI | COMMENT | DOCTYPE | FRAGMENT => true,
                // MSXML refuses text at the top.
                _ => false,
            },
            ATTRIBUTE => ck == TEXT || ck == ENTITY_REF,
            _ => false,
        }
    }

    /// Puts `child` (of this document) at `at` among `parent`'s children:
    /// out of where it was first; a fragment's children go instead of it.
    pub fn insert(&mut self, parent: usize, child: usize, at: Option<usize>) {
        if self.nodes[child].kind == FRAGMENT {
            let kids = core::mem::take(&mut self.nodes[child].children);
            let mut pos = at;
            for k in kids {
                self.nodes[k].parent = NONE;
                self.insert(parent, k, pos);
                pos = pos.map(|p| p + 1);
            }
            return;
        }
        self.detach(child);
        // `at` was counted before the detach; the caller gives it after.
        let kids = &mut self.nodes[parent].children;
        let i = at.unwrap_or(kids.len()).min(kids.len());
        kids.insert(i, child);
        self.nodes[child].parent = parent;
        self.nodes[child].hint = i as u32;
    }

    /// A copy of a node (and its descendants when `deep`) of `src`, made in
    /// this document; detached. Attributes are always copied.
    pub fn copy_from(&mut self, src: &Doc, n: usize, deep: bool) -> usize {
        let s = &src.nodes[n];
        let kind = if s.kind == DOCUMENT { FRAGMENT } else { s.kind };
        let c = self.add(kind, &s.name, &s.value);
        self.nodes[c].ns = s.ns.clone();
        let attrs = s.attrs.clone();
        for a in attrs {
            let ca = self.copy_from(src, a, true);
            self.nodes[ca].parent = c;
            self.nodes[c].attrs.push(ca);
        }
        if deep || s.kind == ATTRIBUTE {
            let kids = src.nodes[n].children.clone();
            for k in kids {
                let ck = self.copy_from(src, k, true);
                self.nodes[ck].parent = c;
                self.nodes[c].children.push(ck);
            }
        }
        c
    }

    /// cloneNode within one document (a document's clone is com.rs's).
    pub fn clone_node(&mut self, n: usize, deep: bool) -> usize {
        let (kind, name, value, ns, attrs, kids) = {
            let s = &self.nodes[n];
            (s.kind, s.name.clone(), s.value.clone(), s.ns.clone(), s.attrs.clone(), s.children.clone())
        };
        let c = self.add(if kind == DOCUMENT { FRAGMENT } else { kind }, &name, &value);
        self.nodes[c].ns = ns;
        for a in attrs {
            let ca = self.clone_node(a, true);
            self.nodes[ca].parent = c;
            self.nodes[c].attrs.push(ca);
        }
        if deep || kind == ATTRIBUTE {
            for k in kids {
                let ck = self.clone_node(k, true);
                self.nodes[ck].parent = c;
                self.nodes[c].children.push(ck);
            }
        }
        c
    }

    /// The text of a node: its own for character data, else its
    /// descendants' text and CDATA joined.
    pub fn text(&self, n: usize) -> String {
        let nd = &self.nodes[n];
        match nd.kind {
            TEXT | CDATA | COMMENT | PI => nd.value.clone(),
            ATTRIBUTE => nd.value.clone(),
            _ => {
                let mut s = String::new();
                self.text_into(n, &mut s);
                s
            }
        }
    }

    fn text_into(&self, n: usize, s: &mut String) {
        for &c in &self.nodes[n].children {
            match self.nodes[c].kind {
                TEXT | CDATA => s.push_str(&self.nodes[c].value),
                ELEMENT | ENTITY_REF | FRAGMENT => self.text_into(c, s),
                _ => {}
            }
        }
    }

    /// An element's attribute by its qualified name.
    pub fn attr(&self, e: usize, name: &str) -> usize {
        self.nodes[e].attrs.iter().copied().find(|&a| self.nodes[a].name == name).unwrap_or(NONE)
    }

    pub fn attr_ns(&self, e: usize, local: &str, ns: &str) -> usize {
        self.nodes[e].attrs.iter().copied().find(|&a| self.base_name(a) == local && self.nodes[a].ns == ns).unwrap_or(NONE)
    }

    /// The namespace URI a prefix has at a node ("" for none), from the
    /// xmlns attributes of it and its ancestors.
    pub fn lookup_ns(&self, mut n: usize, prefix: &str) -> Option<String> {
        if prefix == "xml" {
            return Some(XML_URI.into());
        }
        if prefix == "xmlns" {
            return Some(XMLNS_URI.into());
        }
        while n != NONE {
            if self.nodes[n].kind == ELEMENT {
                for &a in &self.nodes[n].attrs {
                    let an = &self.nodes[a].name;
                    let hit = if prefix.is_empty() { an == "xmlns" } else { an.strip_prefix("xmlns:") == Some(prefix) };
                    if hit {
                        return Some(self.nodes[a].value.clone());
                    }
                }
            }
            n = self.nodes[n].parent;
        }
        if prefix.is_empty() { Some(String::new()) } else { None }
    }

    /// Sets an attribute (made when not there), its namespace from its
    /// prefix where the element is.
    pub fn set_attr(&mut self, e: usize, name: &str, value: &str) -> usize {
        let a = self.attr(e, name);
        if a != NONE {
            self.nodes[a].value = value.into();
            self.nodes[a].children.clear();
            return a;
        }
        let a = self.add(ATTRIBUTE, name, value);
        let prefix = name.find(':').map(|i| &name[..i]).unwrap_or("");
        self.nodes[a].ns = if name == "xmlns" || prefix == "xmlns" {
            XMLNS_URI.into()
        } else if prefix.is_empty() {
            String::new()
        } else {
            self.lookup_ns(e, prefix).unwrap_or_default()
        };
        self.nodes[a].parent = e;
        self.nodes[e].attrs.push(a);
        a
    }

    /// The elements under `n` named `name` ("*": all), in document order.
    pub fn elements_by_name(&self, n: usize, name: &str) -> Vec<usize> {
        let mut out = Vec::new();
        let mut stack: Vec<usize> = self.nodes[n].children.iter().rev().copied().collect();
        while let Some(x) = stack.pop() {
            if self.nodes[x].kind == ELEMENT {
                if name == "*" || self.nodes[x].name == name {
                    out.push(x);
                }
                stack.extend(self.nodes[x].children.iter().rev().copied());
            } else if matches!(self.nodes[x].kind, FRAGMENT | ENTITY_REF) {
                stack.extend(self.nodes[x].children.iter().rev().copied());
            }
        }
        out
    }

    /// The node's position from the root: for sorting in document order.
    pub fn order_key(&self, mut n: usize) -> Vec<u32> {
        let mut k = Vec::new();
        while n != NONE {
            let nd = &self.nodes[n];
            let p = nd.parent;
            if p == NONE {
                k.push(if n == 0 { 0 } else { n as u32 + 1_000_000 });
                break;
            }
            let i = if nd.kind == ATTRIBUTE {
                self.nodes[p].attrs.iter().position(|&a| a == n).unwrap_or(0) as u32
            } else {
                // Attributes come before children.
                self.nodes[p].children.iter().position(|&c| c == n).unwrap_or(0) as u32 + 100_000
            };
            k.push(i);
            n = p;
        }
        k.reverse();
        k
    }

    pub fn sort_unique(&self, v: &mut Vec<usize>) {
        if v.len() < 2 {
            return;
        }
        let mut keyed: Vec<(Vec<u32>, usize)> = v.iter().map(|&n| (self.order_key(n), n)).collect();
        keyed.sort();
        keyed.dedup_by(|a, b| a.1 == b.1);
        *v = keyed.into_iter().map(|(_, n)| n).collect();
    }

    /// The xml declaration's pseudo-attribute (`encoding`...), if any.
    pub fn decl(&self, name: &str) -> Option<String> {
        let first = *self.nodes[0].children.first()?;
        let nd = &self.nodes[first];
        if nd.kind != PI || nd.name != "xml" {
            return None;
        }
        pseudo_attr(&nd.value, name)
    }
}

impl Default for Doc {
    fn default() -> Self {
        Doc::new()
    }
}

/// `name="value"` out of a PI's data.
pub fn pseudo_attr(data: &str, name: &str) -> Option<String> {
    let mut rest = data;
    while let Some(i) = rest.find(name) {
        let before_ok = i == 0 || rest.as_bytes()[i - 1].is_ascii_whitespace();
        let after = rest[i + name.len()..].trim_start();
        if before_ok {
            if let Some(after) = after.strip_prefix('=') {
                let after = after.trim_start();
                let q = after.chars().next()?;
                if q == '"' || q == '\'' {
                    let end = after[1..].find(q)?;
                    return Some(after[1..1 + end].into());
                }
            }
        }
        rest = &rest[i + name.len()..];
    }
    None
}

pub fn is_space(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\n' | '\r')
}
