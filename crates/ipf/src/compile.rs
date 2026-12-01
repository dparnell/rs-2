//! A compiler for IPF source text: help libraries (`.HLP`) and books
//! (`.INF`) for rs2's own programs, written in the layout [`Doc`] reads
//! and IBM's help manager expects (see the crate documentation).
//!
//! It takes the subset of the IPF tag language rs2's help files use:
//!
//! - `:userdoc.` / `:euserdoc.`, `:title.` (rest of the line), `.*`
//!   comment lines;
//! - `:h1.`-`:h6.` with `res=`, `id=`, `hide`: a panel (title: the rest of
//!   the line); `:i1.` (rest of the line): an index entry for the panel;
//! - `:p.`, `:note.`, `:ul.`/`:ol.`/`:sl.` with `:li.` and their ends,
//!   `:dl.` (`tsize=`) with `:dt.`/`:dd.` and `:edl.`;
//! - `:hp1.`-`:hp7.` / `:ehp1.`-`:ehp7.` (italic, bold, underlined and
//!   their mixes; `:hp4.` is bold);
//! - `:link reftype=hd res=N.` or `refid=ID.` ... `:elink.` (rs2:
//!   `reftype=fn` links to the panel as a footnote, shown in the
//!   footnote window), with a
//!   window of its own: `vpx=`/`vpy=` (left, center, right, top,
//!   bottom, or a number with `%`, `c` characters, `x` pixels or `p`
//!   points), `vpcx=`/`vpcy=`, `group=`, `auto`, `viewport`,
//!   `dependent`; headings take `x=`, `y=`, `width=`, `height=` and
//!   `group=` the same way; both take the window controls `titlebar=`
//!   (yes, sysmenu, minmax, both, none), `scroll=` (horizontal,
//!   vertical, both, none) and `rules=` (border, sizeborder, none);
//! - `:acviewport dll= objectname= objectid= objectinfo=.` with
//!   `vpx=` and so on;
//! - `:font facename=F size=HxW.` (`facename=default`: the document's
//!   font) and `:ddf res=N.` (the application's dynamic data);
//! - `:artwork name=F.` with `align=` (left, center, right), `fit` and
//!   `runin`: a bitmap (.BMP) or metafile (.MET) that `compile_with`'s
//!   loader reads, stored once per file as IBM's compiler stores images
//!   (`bM` and `mF` records, see the bitmap module); `:artlink.` after
//!   it, `:link reftype=hd res=N.` (or `refid=`) lines with `x=`, `y=`,
//!   `cx=`, `cy=` (pixels from the bitmap's bottom left; none: the
//!   whole bitmap) and the link's window attributes, and `:eartlink.`:
//!   its link areas;
//! - `.br` (a line break), `:lm margin=N.` / `:rm margin=N.` (left and
//!   right margins in characters), `:color fc=C bc=C.` (`default`,
//!   `blue`, `red`, `pink`, `green`, `cyan`, `yellow`, `neutral`,
//!   `darkgray`, `darkblue`, `darkred`, `darkpink`, `darkgreen`,
//!   `darkcyan`, `black`, `palegray`);
//! - rs2's own `:tab margin=N.`: the left margin to N characters, on
//!   the next line when the text is already past it (escape 0x12, as
//!   `:dd.` uses it): tab stops and hanging indents of converted text;
//! - symbols such as `&colon.`, `&amp.`, `&period.`, and `&rbl.` (a
//!   required blank: one space that is not collapsed).
//!
//! Text is in the file's code page (437); words are runs of letters and
//! digits, every other character is a word of its own, and words written
//! together in the source are joined with autospacing off, as IBM's
//! compiler does.
//!
//! [`Doc`]: crate::Doc

use alloc::boxed::Box;
use alloc::collections::{BTreeMap, BTreeSet};
use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

/// A compile error at a source line (1-based).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompileError {
    pub line: usize,
    pub msg: String,
}

impl core::fmt::Display for CompileError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "line {}: {}", self.line, self.msg)
    }
}

/// Local dictionary words a cell may have (header byte 0x52).
const LOCAL_WORDS: usize = 0xf5;

/// Text bytes after which a cell is ended (its size is a u16).
const CELL_TEXT: usize = 0xf000;

const PARA: u8 = 0xfa;
const SPACING: u8 = 0xfc;
const BREAK: u8 = 0xfd;

/// Where a link leads before panels are numbered.
#[derive(Debug, Clone)]
enum Ref {
    Res(u16),
    Id(Vec<u8>),
}

#[derive(Debug, Clone)]
enum Tok {
    /// A word (its number in `Parser::word_list`) and flags: GLUED never
    /// followed by a space (bullets, numbers), SPACED white space after
    /// it in the source.
    Word(u32, u8),
    /// A paragraph end or line break (autospacing back on).
    Block(u8),
    /// An escape (its offset in `Parser::escapes`); `brk`: it ends a
    /// run of words (margins).
    Esc(u32, bool),
    /// A link (target, source line, link data (empty: none), to a
    /// footnote (`reftype=fn`)).
    Link(Box<(Ref, usize, Vec<u8>, bool)>),
    /// A required blank (`&rbl.`): one space (0xFE) with autospacing
    /// off.
    Space,
    /// A link area of the last bitmap (`:artlink.`): its rectangle (x,
    /// y from the bitmap's bottom left, cx, cy; None: all of it) and
    /// link data; to a footnote if set.
    Area(Box<(Ref, usize, Option<[u16; 4]>, Vec<u8>, bool)>),
}

const GLUED: u8 = 1;
const SPACED: u8 = 2;

fn esc(ty: u8, data: &[u8]) -> Vec<u8> {
    let mut v = vec![0xff, data.len() as u8 + 2, ty];
    v.extend_from_slice(data);
    v
}

struct Panel {
    level: u8,
    hidden: bool,
    /// The TOC entry's extended block (flags, then its fields).
    ext: Option<(u16, Vec<u8>)>,
    res: Option<u16>,
    id: Option<Vec<u8>>,
    title: Vec<u8>,
    toks: Vec<Tok>,
    /// The last word with nothing but escapes after it.
    last_word: Option<usize>,
}

enum List {
    /// `:ul.`/`:ol.`/`:sl.`: kind, item number, bullet and text margins,
    /// the margin to return to.
    Items { kind: u8, n: u32, bullet: u8, text: u8, base: u8 },
    Defs { first: bool, tsize: u8, base: u8 },
}

struct Parser<'l> {
    /// Reads an `:artwork.` file by its name.
    load: &'l dyn Fn(&[u8]) -> Option<Vec<u8>>,
    /// The TOC numbers `res=` links go to, when they are another file's
    /// (see `Compiler::number_links`).
    res_toc: Option<&'l dyn Fn(u16) -> Option<u16>>,
    /// The image records (from the header's image offset) and the
    /// offset each artwork file's record has.
    images: Vec<u8>,
    art: Vec<(Vec<u8>, u32)>,
    line: usize,
    title: Vec<u8>,
    panels: Vec<Panel>,
    index: Vec<(Vec<u8>, usize)>,
    lists: Vec<List>,
    /// Margin of the text outside the current list item.
    margin: u8,
    /// The margin a `:note.` returns to.
    note: Option<u8>,
    /// The font table after entry 0: face, point height and width.
    fonts: Vec<(Vec<u8>, u16, u16)>,
    /// Inside `:artlink.`.
    artlink: bool,
    /// The `res=` of the headings so far.
    res_seen: BTreeSet<u16>,
    /// The words of the text (and panel names) and their numbers.
    words: BTreeMap<Vec<u8>, u32>,
    word_list: Vec<Vec<u8>>,
    /// The escapes of the text, back to back.
    escapes: Vec<u8>,
}

/// The escape at `at` of `escapes` (`FF len type data`).
fn escape_at(escapes: &[u8], at: u32) -> &[u8] {
    let at = at as usize;
    &escapes[at..at + 1 + escapes[at + 1] as usize]
}

/// `:color.` names in colour index order (index 0: the window's own).
const COLOURS: [&[u8]; 16] = [
    b"default", b"blue", b"red", b"pink", b"green", b"cyan", b"yellow", b"neutral", b"darkgray", b"darkblue", b"darkred", b"darkpink", b"darkgreen", b"darkcyan", b"black", b"palegray",
];

fn err<T>(line: usize, msg: impl Into<String>) -> Result<T, CompileError> {
    Err(CompileError { line, msg: msg.into() })
}

/// `&name.` symbols.
fn symbol(name: &[u8]) -> Option<u8> {
    Some(match name {
        b"amp" => b'&',
        b"colon" => b':',
        b"period" | b"per" => b'.',
        b"comma" => b',',
        b"semi" => b';',
        b"lpar" => b'(',
        b"rpar" => b')',
        b"lbrk" => b'[',
        b"rbrk" => b']',
        b"lbrc" => b'{',
        b"rbrc" => b'}',
        b"apos" => b'\'',
        b"cdq" | b"odq" | b"dq" => b'"',
        b"slash" => b'/',
        b"bsl" => b'\\',
        b"us" => b'_',
        b"minus" | b"dash" => b'-',
        b"plus" => b'+',
        b"eq" | b"equals" => b'=',
        b"lt" => b'<',
        b"gt" => b'>',
        b"vbar" => b'|',
        b"tilde" => b'~',
        b"caret" => b'^',
        b"asterisk" => b'*',
        b"percent" => b'%',
        b"darrow" => 0x19,
        b"uarrow" => 0x18,
        b"rarrow" => 0x1a,
        b"larrow" => 0x1b,
        b"bullet" => 0x07,
        _ => return None,
    })
}

fn is_word_char(c: u8) -> bool {
    c.is_ascii_alphanumeric() || c >= 0x80
}

/// Attributes of a tag: `name=value`, `name='value'` or `name`.
fn attrs(s: &[u8]) -> Vec<(Vec<u8>, Vec<u8>)> {
    let mut v = Vec::new();
    let mut p = 0;
    while p < s.len() {
        while p < s.len() && s[p] == b' ' {
            p += 1;
        }
        let start = p;
        while p < s.len() && s[p] != b'=' && s[p] != b' ' {
            p += 1;
        }
        let name = s[start..p].to_ascii_lowercase();
        let mut value = Vec::new();
        if p < s.len() && s[p] == b'=' {
            p += 1;
            if p < s.len() && (s[p] == b'\'' || s[p] == b'"') {
                let q = s[p];
                p += 1;
                let vs = p;
                while p < s.len() && s[p] != q {
                    p += 1;
                }
                value = s[vs..p].to_vec();
                p += 1;
            } else {
                let vs = p;
                while p < s.len() && s[p] != b' ' {
                    p += 1;
                }
                value = s[vs..p].to_vec();
            }
        }
        if !name.is_empty() {
            v.push((name, value));
        }
    }
    v
}

/// A window coordinate: (units, value) as the help manager reads them
/// (see `text::LinkData`).
fn coord(line: usize, v: &[u8]) -> Result<(u8, u16), CompileError> {
    let v = v.to_ascii_lowercase();
    let dynamic = match v.as_slice() {
        b"left" => Some(1),
        b"right" => Some(2),
        b"top" => Some(4),
        b"bottom" => Some(8),
        b"center" | b"centre" => Some(0x10),
        _ => None,
    };
    if let Some(d) = dynamic {
        return Ok((4, d));
    }
    let (num, units) = match v.last() {
        Some(b'%') => (&v[..v.len() - 1], 1),
        Some(b'c') => (&v[..v.len() - 1], 0),
        Some(b'x') => (&v[..v.len() - 1], 2),
        Some(b'p') => (&v[..v.len() - 1], 3),
        _ => (&v[..], 0),
    };
    Ok((units, number(line, num)?))
}

/// The window style word of `titlebar=`, `scroll=` and `rules=` (flag
/// 0x08 of window data), as IBM's compiler writes it: titlebar 0x100,
/// its system menu 0x200 and minimize and maximize buttons 0x400;
/// horizontal and vertical scroll bars 0x10 and 0x20; a border 0x04 or a
/// sizing border 0x08; and 0x4000, 0x2000 and 0x1000 for the attributes
/// given. A heading's word has the defaults of the others (title bar
/// with both, both scroll bars, sizing border: IBM's help manager merges
/// a link's given ones into it, PnlMergeViewportStyle); a link's only
/// those given.
fn window_style(line: usize, a: &[(Vec<u8>, Vec<u8>)], heading: bool) -> Result<Option<u16>, CompileError> {
    let get = |k: &[u8]| a.iter().find(|(n, _)| n == k).map(|(_, v)| v.to_ascii_lowercase());
    let groups: [(&[u8], u16, u16, &[(&[u8], u16)]); 3] = [
        (b"titlebar", 0x4000, 0x700, &[(b"yes", 0x100), (b"sysmenu", 0x300), (b"minmax", 0x500), (b"both", 0x700), (b"none", 0)]),
        (b"scroll", 0x2000, 0x30, &[(b"horizontal", 0x10), (b"vertical", 0x20), (b"both", 0x30), (b"none", 0)]),
        (b"rules", 0x1000, 0x08, &[(b"border", 0x04), (b"sizeborder", 0x08), (b"none", 0)]),
    ];
    let mut style = 0u16;
    let mut any = false;
    for (name, given, default, values) in groups {
        match get(name) {
            Some(v) => {
                let Some(&(_, bits)) = values.iter().find(|(n, _)| *n == v.as_slice()) else {
                    return err(line, format!("bad {}= value {:?}", core::str::from_utf8(name).unwrap_or(""), String::from_utf8_lossy(&v)));
                };
                style |= given | bits;
                any = true;
            }
            None if heading => style |= default,
            None => {}
        }
    }
    Ok(any.then_some(style))
}

/// The window fields of a link or heading, from attributes `names` (x,
/// y, cx, cy), the window controls and `group=`: the flags (0x01
/// origin, 0x02 size, 0x08 style, 0x400 group) and the bytes after them,
/// or None.
fn window_data(line: usize, a: &[(Vec<u8>, Vec<u8>)], names: [&[u8]; 4], heading: bool) -> Result<Option<(u16, Vec<u8>)>, CompileError> {
    let get = |k: &[u8]| a.iter().find(|(n, _)| n == k).map(|(_, v)| v.clone());
    let mut flags = 0u16;
    let mut d = Vec::new();
    for (bit, (kx, ky)) in [(1u16, (names[0], names[1])), (2, (names[2], names[3]))] {
        let (x, y) = (get(kx), get(ky));
        if x.is_none() && y.is_none() {
            continue;
        }
        let (ux, vx) = match x {
            Some(v) => coord(line, &v)?,
            None => (2, 0xffff),
        };
        let (uy, vy) = match y {
            Some(v) => coord(line, &v)?,
            None => (2, 0xffff),
        };
        flags |= bit;
        d.push(ux << 4 | uy);
        put16(&mut d, vx);
        put16(&mut d, vy);
    }
    if let Some(st) = window_style(line, a, heading)? {
        flags |= 0x08;
        put16(&mut d, st);
    }
    if let Some(g) = get(b"group") {
        flags |= 0x400;
        put16(&mut d, number(line, &g)?);
    }
    Ok((flags != 0).then_some((flags, d)))
}

fn number(line: usize, v: &[u8]) -> Result<u16, CompileError> {
    let s = core::str::from_utf8(v).unwrap_or("");
    let n = if let Some(h) = s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")) {
        u16::from_str_radix(h, 16)
    } else {
        s.parse()
    };
    n.or_else(|_| err(line, format!("bad number {s:?}")))
}

impl Parser<'_> {
    fn panel(&mut self) -> Result<&mut Panel, CompileError> {
        let line = self.line;
        match self.panels.last_mut() {
            Some(p) => Ok(p),
            None => err(line, "text before the first heading"),
        }
    }

    fn push(&mut self, t: Tok) -> Result<(), CompileError> {
        let p = self.panel()?;
        match t {
            Tok::Word(..) => p.last_word = Some(p.toks.len()),
            Tok::Space | Tok::Block(_) => p.last_word = None,
            _ => {}
        }
        p.toks.push(t);
        Ok(())
    }

    /// White space: marks the word before.
    fn ws(&mut self) -> Result<(), CompileError> {
        let p = self.panel()?;
        if let Some(i) = p.last_word.take() {
            if let Tok::Word(_, f) = &mut p.toks[i] {
                *f |= SPACED;
            }
        }
        Ok(())
    }

    fn push_esc(&mut self, e: Vec<u8>, brk: bool) -> Result<(), CompileError> {
        let at = self.escapes.len() as u32;
        self.escapes.extend_from_slice(&e);
        self.push(Tok::Esc(at, brk))
    }

    /// The number of word `w` (added to the words when new).
    fn intern(&mut self, w: &[u8]) -> u32 {
        if let Some(&n) = self.words.get(w) {
            return n;
        }
        let n = self.word_list.len() as u32;
        self.word_list.push(w.to_vec());
        self.words.insert(w.to_vec(), n);
        n
    }

    fn word(&mut self, w: &[u8], glued: bool) -> Result<(), CompileError> {
        let n = self.intern(w);
        self.push(Tok::Word(n, if glued { GLUED } else { 0 }))
    }

    fn margin_esc(&mut self, n: u8) -> Result<(), CompileError> {
        self.push_esc(esc(0x02, &[n]), true)
    }

    fn text(&mut self, s: &[u8]) -> Result<(), CompileError> {
        let mut p = 0;
        while p < s.len() {
            let c = s[p];
            if c == b' ' || c == b'\t' {
                self.ws()?;
                p += 1;
            } else if is_word_char(c) {
                let start = p;
                while p < s.len() && is_word_char(s[p]) {
                    p += 1;
                }
                self.word(&s[start..p].to_vec(), false)?;
            } else {
                self.word(&vec![c], false)?;
                p += 1;
            }
        }
        Ok(())
    }

    /// End a `:note.`'s hanging indent.
    fn end_note(&mut self) -> Result<(), CompileError> {
        if let Some(m) = self.note.take() {
            self.margin_esc(m)?;
        }
        Ok(())
    }

    fn para(&mut self) -> Result<(), CompileError> {
        self.end_note()?;
        self.push(Tok::Block(PARA))
    }

    fn tag(&mut self, name: &[u8], args: &[u8], rest: &[u8]) -> Result<bool, CompileError> {
        let line = self.line;
        let a = attrs(args);
        let get = |k: &[u8]| a.iter().find(|(n, _)| n == k).map(|(_, v)| v.clone());
        match name {
            b"userdoc" | b"euserdoc" | b"docprof" => {}
            b"title" => {
                self.title = rest.to_vec();
                return Ok(true);
            }
            b"h1" | b"h2" | b"h3" | b"h4" | b"h5" | b"h6" => {
                if !self.lists.is_empty() {
                    return err(line, "heading inside a list");
                }
                self.note = None;
                self.artlink = false;
                self.margin = 1;
                let res = get(b"res").map(|v| number(line, &v)).transpose()?;
                if let Some(r) = res {
                    if !self.res_seen.insert(r) {
                        return err(line, format!("res={r} used twice"));
                    }
                }
                let ext = window_data(line, &a, [b"x", b"y", b"width", b"height"], true)?;
                let id = get(b"id").map(|v| v.to_ascii_lowercase());
                if let Some(id) = &id {
                    self.intern(id);
                }
                self.panels.push(Panel {
                    level: name[1] - b'0',
                    hidden: a.iter().any(|(n, _)| n == b"hide"),
                    ext,
                    res,
                    id,
                    title: rest.to_vec(),
                    toks: Vec::new(),
                    last_word: None,
                });
                return Ok(true);
            }
            b"i1" => {
                let n = self.panels.len();
                if n == 0 {
                    return err(line, ":i1. before the first heading");
                }
                self.index.push((rest.to_vec(), n - 1));
                return Ok(true);
            }
            b"p" => self.para()?,
            b"note" => {
                self.para()?;
                self.push_esc(esc(0x04, &[2]), false)?;
                self.word(&b"Note".to_vec(), false)?;
                self.word(&b":".to_vec(), false)?;
                self.push_esc(esc(0x04, &[0]), false)?;
                self.ws()?;
                self.push_esc(esc(0x1c, &[]), false)?;
                self.note = Some(self.margin);
            }
            b"ul" | b"ol" | b"sl" => {
                self.end_note()?;
                let base = self.margin;
                let (bullet, text) = match name {
                    b"ul" => (base + 2, base + 5),
                    b"ol" => (base + 1, base + 5),
                    _ => (base + 2, base + 2),
                };
                self.lists.push(List::Items { kind: name[0], n: 0, bullet, text, base });
                self.margin_esc(bullet)?;
                self.push(Tok::Block(PARA))?;
            }
            b"li" => {
                let Some(List::Items { kind, n, bullet, text, .. }) = self.lists.last_mut() else {
                    return err(line, ":li. outside a list");
                };
                let (kind, bullet, text, first) = (*kind, *bullet, *text, *n == 0);
                *n += 1;
                let num = *n;
                self.end_note()?;
                if !first {
                    self.margin_esc(bullet)?;
                    self.push(Tok::Block(BREAK))?;
                }
                match kind {
                    b'u' => self.word(&vec![0x07], true)?,
                    b'o' => {
                        self.word(&format!("{num}").into_bytes(), true)?;
                        self.word(&b".".to_vec(), true)?;
                    }
                    _ => {}
                }
                self.margin_esc(text)?;
                self.margin = text;
            }
            b"eul" | b"eol" | b"esl" => {
                let Some(List::Items { kind, base, .. }) = self.lists.pop() else {
                    return err(line, "list end without a list");
                };
                if kind != name[1] {
                    return err(line, "list end does not match its list");
                }
                self.end_note()?;
                self.margin = base;
                self.margin_esc(base)?;
                self.push(Tok::Block(BREAK))?;
            }
            b"dl" => {
                self.end_note()?;
                let tsize = get(b"tsize").map(|v| number(line, &v)).transpose()?.unwrap_or(10) as u8;
                self.lists.push(List::Defs { first: true, tsize, base: self.margin });
                self.push(Tok::Block(PARA))?;
            }
            b"dt" => {
                let Some(List::Defs { first, base, .. }) = self.lists.last_mut() else {
                    return err(line, ":dt. outside :dl.");
                };
                let (was_first, base) = (*first, *base);
                *first = false;
                self.end_note()?;
                self.margin = base;
                self.margin_esc(base)?;
                if !was_first {
                    self.push(Tok::Block(BREAK))?;
                }
            }
            b"dd" => {
                let Some(&List::Defs { tsize, base, .. }) = self.lists.last() else {
                    return err(line, ":dd. outside :dl.");
                };
                self.margin = base + tsize;
                self.push_esc(esc(0x12, &[base + tsize]), true)?;
            }
            b"edl" => {
                let Some(List::Defs { base, .. }) = self.lists.pop() else {
                    return err(line, ":edl. without :dl.");
                };
                self.end_note()?;
                self.margin = base;
                self.margin_esc(base)?;
                self.push(Tok::Block(BREAK))?;
            }
            b"hp1" | b"hp2" | b"hp3" | b"hp4" | b"hp5" | b"hp6" | b"hp7" => {
                let style = [1, 2, 3, 2, 4, 5, 6][(name[2] - b'1') as usize];
                self.push_esc(esc(0x04, &[style]), false)?;
            }
            b"ehp1" | b"ehp2" | b"ehp3" | b"ehp4" | b"ehp5" | b"ehp6" | b"ehp7" => {
                self.push_esc(esc(0x04, &[0]), false)?;
            }
            b"link" => {
                let footnote = match get(b"reftype").map(|v| v.to_ascii_lowercase()).as_deref() {
                    Some(b"hd") => false,
                    Some(b"fn") => true,
                    _ => return err(line, ":link. needs reftype=hd or fn"),
                };
                let r = match (get(b"res"), get(b"refid")) {
                    (Some(r), _) => Ref::Res(number(line, &r)?),
                    (None, Some(id)) => Ref::Id(id.to_ascii_lowercase()),
                    _ => return err(line, ":link. needs res= or refid="),
                };
                let data = window_data(line, &a, [b"vpx", b"vpy", b"vpcx", b"vpcy"], false)?;
                let mut flags = data.as_ref().map_or(0, |d| d.0);
                let rect = if self.artlink {
                    match (get(b"x"), get(b"y"), get(b"cx"), get(b"cy")) {
                        (Some(x), Some(y), Some(cx), Some(cy)) => {
                            Some([number(line, &x)?, number(line, &y)?, number(line, &cx)?, number(line, &cy)?])
                        }
                        (None, None, None, None) => None,
                        _ => return err(line, "a link area needs x=, y=, cx= and cy="),
                    }
                } else {
                    None
                };
                for (k, f) in [(&b"auto"[..], 0x40u16), (b"viewport", 0x80), (b"dependent", 0x200)] {
                    if a.iter().any(|(n, _)| n == k) {
                        flags |= f;
                    }
                }
                let mut d = Vec::new();
                if flags != 0 {
                    put16(&mut d, flags);
                    d.extend_from_slice(&data.map(|d| d.1).unwrap_or_default());
                }
                if self.artlink {
                    self.push(Tok::Area(Box::new((r, line, rect, d, footnote))))?;
                } else {
                    self.push(Tok::Link(Box::new((r, line, d, footnote))))?;
                }
            }
            b"elink" => self.push_esc(esc(0x08, &[]), false)?,
            b"artlink" => {
                // The bitmap before becomes one with link areas: `FF len
                // 0F 00 flags offset`.
                let Some(&Tok::Esc(at, brk)) = self.panel()?.toks.last() else {
                    return err(line, ":artlink. not after :artwork.");
                };
                let e = escape_at(&self.escapes, at);
                if e.get(2) != Some(&0x0e) {
                    return err(line, ":artlink. not after :artwork.");
                }
                let mut d = vec![0x00];
                d.extend_from_slice(&e[3..]);
                self.panel()?.toks.pop();
                self.push_esc(esc(0x0f, &d), brk)?;
                self.artlink = true;
            }
            b"eartlink" => self.artlink = false,
            b"lm" | b"rm" | b"tab" => {
                let Some(m) = get(b"margin") else { return err(line, format!(":{}. needs margin=", crate::latin1(name))) };
                let m = number(line, &m)?.min(250) as u8;
                let ty = match name {
                    b"lm" => 0x02,
                    b"rm" => 0x03,
                    _ => 0x12,
                };
                if name != b"rm" {
                    self.margin = m;
                }
                self.push_esc(esc(ty, &[m]), true)?;
            }
            b"color" => {
                for (k, ty) in [(&b"fc"[..], 0x13u8), (b"bc", 0x14)] {
                    if let Some(c) = get(k) {
                        let c = c.to_ascii_lowercase();
                        let Some(i) = COLOURS.iter().position(|n| *n == c.as_slice()) else {
                            return err(line, format!("unknown colour {}", crate::latin1(&c)));
                        };
                        self.push_esc(esc(ty, &[i as u8]), false)?;
                    }
                }
            }
            b"acviewport" => {
                // `?? n u16 objid` (n: the bytes of the strings), the
                // object name, DLL and object info, the link data.
                let s = |k: &[u8]| get(k).unwrap_or_default();
                let (name, dll, info) = (s(b"objectname"), s(b"dll"), s(b"objectinfo"));
                if name.is_empty() {
                    return err(line, ":acviewport. needs objectname=");
                }
                let objid = get(b"objectid").map(|v| number(line, &v)).transpose()?.unwrap_or(0);
                let mut strs = Vec::new();
                for t in [&name, &dll, &info] {
                    let t = &t[..t.len().min(254)];
                    strs.push(t.len() as u8 + 1);
                    strs.extend_from_slice(t);
                }
                let mut d = vec![0, strs.len() as u8];
                put16(&mut d, objid);
                d.extend_from_slice(&strs);
                if let Some((flags, w)) = window_data(line, &a, [b"vpx", b"vpy", b"vpcx", b"vpcy"], false)? {
                    put16(&mut d, flags);
                    d.extend_from_slice(&w);
                }
                self.push_esc(esc(0x21, &d), true)?;
            }
            b"artwork" => {
                // `FF 07 0E flags offset`: the image record's offset from
                // the header's image offset (one record per file).
                let Some(name) = get(b"name") else { return err(line, ":artwork. needs name=") };
                let key = name.to_ascii_uppercase();
                let offset = match self.art.iter().find(|a| a.0 == key) {
                    Some(a) => a.1,
                    None => {
                        let Some(file) = (self.load)(&name) else {
                            return err(line, format!("artwork file {} not found", crate::latin1(&name)));
                        };
                        let rec = match crate::bitmap::art_record(&file) {
                            Ok(r) => r,
                            Err(e) => return err(line, format!("artwork file {}: {e:?}", crate::latin1(&name))),
                        };
                        let o = self.images.len() as u32;
                        self.images.extend_from_slice(&rec);
                        self.art.push((key, o));
                        o
                    }
                };
                // Flags (IBM's FormatCell): 0x02 right, 0x04 centre (with
                // 0x01), 0x08 fit, 0x10 runin; else left (0x01).
                let align = get(b"align").map(|v| v.to_ascii_lowercase()).unwrap_or_default();
                let mut flags: u8 = match align.as_slice() {
                    b"right" => 0x02,
                    b"center" | b"centre" => 0x05,
                    _ => 0x01,
                };
                if a.iter().any(|(n, _)| n == b"fit") {
                    flags = 0x08 | 0x01;
                }
                let runin = a.iter().any(|(n, _)| n == b"runin");
                if runin {
                    flags |= 0x10;
                }
                let mut d = vec![flags];
                d.extend_from_slice(&offset.to_le_bytes());
                self.push_esc(esc(0x0e, &d), !runin)?;
            }
            b"ddf" => {
                let Some(r) = get(b"res") else { return err(line, ":ddf. needs res=") };
                let r = number(line, &r)?;
                self.push_esc(esc(0x20, &r.to_le_bytes()), true)?;
            }
            b"font" => {
                let face = get(b"facename").unwrap_or_default();
                let n = if face.is_empty() || face.eq_ignore_ascii_case(b"default") {
                    0
                } else {
                    let size = get(b"size").unwrap_or_default();
                    let mut hw = size.splitn(2, |&c| c == b'x' || c == b'X');
                    let h = number(line, hw.next().unwrap_or(b"0"))?;
                    let w = number(line, hw.next().unwrap_or(b"0"))?;
                    let f = (face, h, w);
                    let i = match self.fonts.iter().position(|x| *x == f) {
                        Some(i) => i,
                        None => {
                            if self.fonts.len() == 15 {
                                return err(line, "more than 15 fonts");
                            }
                            self.fonts.push(f);
                            self.fonts.len() - 1
                        }
                    };
                    i as u8 + 1
                };
                self.push_esc(esc(0x19, &[n]), false)?;
            }
            _ => return err(line, format!("unknown tag :{}.", crate::latin1(name))),
        }
        Ok(false)
    }

    fn line(&mut self, l: &[u8]) -> Result<(), CompileError> {
        if l.starts_with(b".*") {
            return Ok(());
        }
        if l.trim_ascii_end().eq_ignore_ascii_case(b".br") {
            self.end_note()?;
            return self.push(Tok::Block(BREAK));
        }
        if l.starts_with(b".") {
            return err(self.line, "control words are not supported (but .br)");
        }
        let mut text = Vec::new();
        let mut p = 0;
        while p < l.len() {
            let c = l[p];
            if c == b':' && l.get(p + 1).is_some_and(|c| c.is_ascii_alphabetic()) {
                let ns = p + 1;
                let mut q = ns;
                while q < l.len() && l[q].is_ascii_alphanumeric() {
                    q += 1;
                }
                let name = l[ns..q].to_ascii_lowercase();
                // Attributes up to the '.' that ends the tag (not inside quotes).
                let mut e = q;
                let mut quote = None;
                while e < l.len() {
                    match (quote, l[e]) {
                        (None, b'.') => break,
                        (None, b'\'' | b'"') => quote = Some(l[e]),
                        (Some(qc), c) if c == qc => quote = None,
                        _ => {}
                    }
                    e += 1;
                }
                if e >= l.len() {
                    return err(self.line, "tag without its closing '.'");
                }
                self.text(&core::mem::take(&mut text))?;
                let rest = l[e + 1..].trim_ascii();
                if self.tag(&name, &l[q..e], rest)? {
                    return Ok(());
                }
                p = e + 1;
            } else if c == b'&' && l[p + 1..].starts_with(b"rbl.") {
                self.text(&core::mem::take(&mut text))?;
                self.push(Tok::Space)?;
                p += 5;
            } else if c == b'&' {
                let e = l[p + 1..].iter().position(|&c| c == b'.').map(|e| p + 1 + e);
                match e.and_then(|e| symbol(&l[p + 1..e]).map(|s| (e, s))) {
                    Some((e, s)) => {
                        text.push(s);
                        p = e + 1;
                    }
                    None => return err(self.line, "unknown symbol (write & as &amp.)"),
                }
            } else {
                text.push(c);
                p += 1;
            }
        }
        self.text(&text)?;
        if !self.panels.is_empty() {
            self.ws()?;
        }
        Ok(())
    }
}

/// A cell being filled.
#[derive(Default)]
struct CellBuf {
    text: Vec<u8>,
    local: Vec<u16>,
}

/// Case-insensitive dictionary order (then byte order, so equal words
/// that differ in case are kept apart).
fn dict_key(w: &[u8]) -> (Vec<u8>, Vec<u8>) {
    (w.to_ascii_uppercase(), w.to_vec())
}

fn put16(v: &mut Vec<u8>, x: u16) {
    v.extend_from_slice(&x.to_le_bytes());
}

fn put32(v: &mut Vec<u8>, x: u32) {
    v.extend_from_slice(&x.to_le_bytes());
}

fn set16(v: &mut [u8], o: usize, x: u16) {
    v[o..o + 2].copy_from_slice(&x.to_le_bytes());
}

fn set32(v: &mut [u8], o: usize, x: u32) {
    v[o..o + 4].copy_from_slice(&x.to_le_bytes());
}

/// Country information: the country and code page, then the characters
/// that make up words (letters and digits) and those that are graphics
/// (control characters and the upper half), as 256-bit sets.
fn nls(codepage: u16) -> Vec<u8> {
    let mut v = vec![0x0c, 0, 0, 0, 0, 1, 1, 0];
    put16(&mut v, codepage);
    put16(&mut v, 0);
    let set = |v: &mut Vec<u8>, ty: u16, f: &dyn Fn(u8) -> bool| {
        put16(v, 0x24);
        put16(v, ty);
        for byte in 0..32u8 {
            let mut b = 0u8;
            for bit in 0..8u8 {
                if f(byte * 8 + bit) {
                    b |= 0x80 >> bit;
                }
            }
            v.push(b);
        }
    };
    set(&mut v, 1, &|c| c.is_ascii_alphanumeric());
    set(&mut v, 2, &|c| (1..0x20).contains(&c) || c >= 0x80);
    v
}

/// Compile IPF source (code page 437 text) into a help library
/// (`help`) or a book.
pub fn compile(src: &[u8], help: bool) -> Result<Vec<u8>, CompileError> {
    compile_with(src, help, &|_| None)
}

/// As [`compile`], with `load` reading the files `:artwork.` names
/// (bitmaps and metafiles).
pub fn compile_with(src: &[u8], help: bool, load: &dyn Fn(&[u8]) -> Option<Vec<u8>>) -> Result<Vec<u8>, CompileError> {
    let mut c = Compiler::new(help, load);
    c.feed(src)?;
    c.finish()
}

/// A compiler fed its source a piece at a time (lines may be split
/// between pieces), so that a big generated source need not be held
/// whole: [`compile_with`] in steps.
pub struct Compiler<'l> {
    ps: Parser<'l>,
    help: bool,
    /// The start of a line whose end has not come yet.
    partial: Vec<u8>,
    /// The end of file character (0x1A) came.
    done: bool,
}

impl<'l> Compiler<'l> {
    /// A compiler for a help library (`help`) or a book; `load` reads
    /// the files `:artwork.` names.
    pub fn new(help: bool, load: &'l dyn Fn(&[u8]) -> Option<Vec<u8>>) -> Self {
        Compiler { ps: Parser::new(load), help, partial: Vec::new(), done: false }
    }

    fn one(&mut self, l: &[u8]) -> Result<(), CompileError> {
        if self.done {
            return Ok(());
        }
        self.ps.line += 1;
        let l = l.strip_suffix(b"\r").unwrap_or(l);
        if l.first() == Some(&0x1a) {
            self.done = true;
            return Ok(());
        }
        self.ps.line(l)
    }

    /// Compile the lines of `src`.
    pub fn feed(&mut self, src: &[u8]) -> Result<(), CompileError> {
        let mut rest = src;
        while let Some(n) = rest.iter().position(|&c| c == b'\n') {
            if self.partial.is_empty() {
                self.one(&rest[..n])?;
            } else {
                let mut l = core::mem::take(&mut self.partial);
                l.extend_from_slice(&rest[..n]);
                self.one(&l)?;
            }
            rest = &rest[n + 1..];
        }
        self.partial.extend_from_slice(rest);
        Ok(())
    }

    /// Number the `res=` links (and link areas) with `toc` (the panel's
    /// TOC number in another file whose panels these are, as WinHelp
    /// files converted a topic at a time are) instead of this file's own
    /// panels.
    pub fn number_links(&mut self, toc: &'l dyn Fn(u16) -> Option<u16>) {
        self.ps.res_toc = Some(toc);
    }

    /// The number of the last line fed (1-based).
    pub fn line(&self) -> usize {
        self.ps.line
    }

    /// The compiled file.
    pub fn finish(mut self) -> Result<Vec<u8>, CompileError> {
        if !self.partial.is_empty() {
            let l = core::mem::take(&mut self.partial);
            self.one(&l)?;
        }
        build(self.ps, self.help)
    }
}

impl<'l> Parser<'l> {
    fn new(load: &'l dyn Fn(&[u8]) -> Option<Vec<u8>>) -> Self {
        Parser {
            load,
            res_toc: None,
            images: Vec::new(),
            art: Vec::new(),
            line: 0,
            title: Vec::new(),
            panels: Vec::new(),
            index: Vec::new(),
            lists: Vec::new(),
            margin: 1,
            note: None,
            fonts: Vec::new(),
            artlink: false,
            res_seen: BTreeSet::new(),
            words: BTreeMap::new(),
            word_list: Vec::new(),
            escapes: Vec::new(),
        }
    }
}

/// The file from the parsed source.
fn build(mut ps: Parser<'_>, help: bool) -> Result<Vec<u8>, CompileError> {
    if !ps.lists.is_empty() {
        return err(ps.line, "a list is not ended");
    }
    let mut panels = ps.panels;
    let images = core::mem::take(&mut ps.images);
    if panels.is_empty() {
        return err(ps.line, "no panels");
    }

    // Link targets.
    let by_res: BTreeMap<u16, usize> = panels.iter().enumerate().filter_map(|(i, p)| p.res.map(|r| (r, i))).collect();
    let mut by_id: BTreeMap<Vec<u8>, usize> = BTreeMap::new();
    for (i, p) in panels.iter().enumerate() {
        if let Some(id) = &p.id {
            by_id.entry(id.clone()).or_insert(i);
        }
    }
    let res_toc = ps.res_toc;
    let find = |r: &Ref, line: usize| -> Result<u16, CompileError> {
        let i = match r {
            Ref::Res(n) => match res_toc {
                Some(f) => f(*n).map(usize::from),
                None => by_res.get(n).copied(),
            },
            Ref::Id(id) => by_id.get(id).copied(),
        };
        match i {
            Some(i) => Ok(i as u16),
            None => err(line, format!("link to a panel that is not there: {r:?}")),
        }
    };

    // The dictionary: every word of the text and the panel names, in
    // dictionary order; `word_no`: the dictionary number of each word.
    let word_list = core::mem::take(&mut ps.word_list);
    let escapes = core::mem::take(&mut ps.escapes);
    ps.words = BTreeMap::new();
    if let Some(w) = word_list.iter().find(|w| w.len() > 254) {
        return err(0, format!("word too long: {}", crate::latin1(&w[..40])));
    }
    let mut order: Vec<u32> = (0..word_list.len() as u32).collect();
    order.sort_by(|&a, &b| dict_key(&word_list[a as usize]).cmp(&dict_key(&word_list[b as usize])));
    if order.len() > 0xffff {
        return err(0, format!("too many words ({})", order.len()));
    }
    let mut word_no = vec![0u16; word_list.len()];
    for (i, &w) in order.iter().enumerate() {
        word_no[w as usize] = i as u16;
    }
    let dict: Vec<&[u8]> = order.iter().map(|&w| word_list[w as usize].as_slice()).collect();
    let id_no = |id: &[u8]| -> u16 { dict.binary_search_by(|w| dict_key(w).cmp(&dict_key(id))).map(|i| i as u16).unwrap_or(0) };

    // Cells: each panel's text, split when a cell's local dictionary
    // is full. `panel_cells[i]`: the cells of panel i.
    let mut cells: Vec<CellBuf> = Vec::new();
    let mut panel_cells: Vec<Vec<u16>> = Vec::new();
    let mut search: Vec<Vec<u16>> = vec![Vec::new(); dict.len()];
    // The local word numbers of the cell being filled.
    let mut map: BTreeMap<u16, u8> = BTreeMap::new();
    for (pi, p) in panels.iter_mut().enumerate() {
        // The tokens go as their cells are made.
        let toks = core::mem::take(&mut p.toks);
        let p = &*p;
        let mut mine = vec![cells.len() as u16];
        cells.push(CellBuf::default());
        map.clear();
        let mut spacing = true;
        for (ti, t) in toks.iter().enumerate() {
            match t {
                &Tok::Word(w, flags) => {
                    let n = word_no[w as usize];
                    let s = &mut search[n as usize];
                    if s.last() != Some(&(pi as u16)) {
                        s.push(pi as u16);
                    }
                    let cur = cells.last_mut().unwrap();
                    if (!map.contains_key(&n) && cur.local.len() == LOCAL_WORDS) || cur.text.len() > CELL_TEXT {
                        mine.push(cells.len() as u16);
                        cells.push(CellBuf::default());
                        map.clear();
                        spacing = true;
                    }
                    let cur = cells.last_mut().unwrap();
                    let local = match map.get(&n) {
                        Some(&l) => l,
                        None => {
                            let l = cur.local.len() as u8;
                            cur.local.push(n);
                            map.insert(n, l);
                            l
                        }
                    };
                    // A space follows unless the next word comes straight after.
                    let next = toks[ti + 1..].iter().find(|t| !matches!(t, Tok::Esc(_, false) | Tok::Link(..)));
                    let space = flags & GLUED == 0 && (flags & SPACED != 0 || !matches!(next, Some(Tok::Word(..) | Tok::Space)));
                    if space != spacing {
                        cur.text.push(SPACING);
                        spacing = space;
                    }
                    cur.text.push(local);
                }
                Tok::Block(b) => {
                    cells.last_mut().unwrap().text.push(*b);
                    spacing = true;
                }
                &Tok::Esc(at, _) => cells.last_mut().unwrap().text.extend_from_slice(escape_at(&escapes, at)),
                Tok::Link(l) => {
                    let (r, line, data, footnote) = &**l;
                    let toc = find(r, *line)?;
                    let e = if *footnote {
                        esc(0x07, &toc.to_le_bytes())
                    } else if data.is_empty() {
                        esc(0x06, &toc.to_le_bytes())
                    } else {
                        let mut d = toc.to_le_bytes().to_vec();
                        d.extend_from_slice(data);
                        esc(0x05, &d)
                    };
                    cells.last_mut().unwrap().text.extend_from_slice(&e);
                }
                Tok::Space => {
                    let cur = cells.last_mut().unwrap();
                    if spacing {
                        cur.text.push(SPACING);
                        spacing = false;
                    }
                    cur.text.push(0xfe);
                }
                Tok::Area(a) => {
                    let (r, line, rect, data, footnote) = &**a;
                    // `FF len 0F sub toc [rect] [data]`: 01 rect and data,
                    // 02 rect, 04 data, 05 neither; footnotes 03 with a
                    // rect, 06 without.
                    let toc = find(r, *line)?;
                    let sub = match (rect.is_some(), data.is_empty(), *footnote) {
                        (true, _, true) => 0x03,
                        (false, _, true) => 0x06,
                        (true, false, _) => 0x01,
                        (true, true, _) => 0x02,
                        (false, false, _) => 0x04,
                        (false, true, _) => 0x05,
                    };
                    let mut d = vec![sub];
                    d.extend_from_slice(&toc.to_le_bytes());
                    for v in rect.iter().flatten() {
                        d.extend_from_slice(&v.to_le_bytes());
                    }
                    if !*footnote {
                        d.extend_from_slice(data);
                    }
                    cells.last_mut().unwrap().text.extend_from_slice(&esc(0x0f, &d));
                }
            }
        }
        // A TOC entry is at most 255 bytes: its cells (two each) and
        // title share them.
        let ext = p.ext.as_ref().map_or(0, |e| 2 + e.1.len());
        if 3 + ext + mine.len() * 2 > 255 {
            return err(0, format!("panel {} too large ({} cells)", crate::latin1(&p.title), mine.len()));
        }
        panel_cells.push(mine);
    }
    if panels.len() > 0x7fff || cells.len() > 0xffff {
        return err(0, "too many panels");
    }

    // ---- The file ----
    // Room for all of it: the header and tables, the dictionary, the
    // cells and the images.
    let dict_bytes: usize = dict.iter().map(|w| w.len() + 1).sum();
    let cell_bytes: usize = cells.iter().map(|c| 8 + c.text.len() + 2 * c.local.len() + 4).sum();
    let mut f = Vec::with_capacity(0x1000 + panels.len() * 300 + ps.index.len() * 64 + dict_bytes * 3 + cell_bytes + images.len());
    f.resize(0x9b, 0);
    f[..3].copy_from_slice(b"HSP");
    f[3] = if help { crate::KIND_HELP } else { crate::KIND_BOOK };
    set16(&mut f, 0x04, 0x9b);
    f[6] = 2;
    f[7] = 2;
    f[0x52] = LOCAL_WORDS as u8;
    let title = &ps.title[..ps.title.len().min(47)];
    f[0x6b..0x6b + title.len()].copy_from_slice(title);

    // Resource ids, sorted, then their panels.
    let mut res: Vec<(u16, u16)> = panels.iter().enumerate().filter_map(|(i, p)| p.res.map(|r| (r, i as u16))).collect();
    res.sort();
    set16(&mut f, 0x16, res.len() as u16);
    let x = f.len() as u32;
    set32(&mut f, 0x18, x);
    for &(r, _) in &res {
        put16(&mut f, r);
    }
    for &(_, i) in &res {
        put16(&mut f, i);
    }

    // The table of contents.
    let toc_start = f.len();
    let mut toc_offsets = Vec::new();
    for (i, p) in panels.iter().enumerate() {
        toc_offsets.push(f.len() as u32);
        let kids = panels.get(i + 1).is_some_and(|n| n.level > p.level);
        let mut flags = p.level;
        if kids {
            flags |= 0x80;
        }
        if p.hidden {
            flags |= 0x40;
        }
        let cl = &panel_cells[i];
        let ext: Vec<u8> = match &p.ext {
            Some((bits, data)) => {
                flags |= 0x20;
                let mut v = bits.to_le_bytes().to_vec();
                v.extend_from_slice(data);
                v
            }
            None => Vec::new(),
        };
        let t = &p.title[..p.title.len().min(255 - 3 - ext.len() - cl.len() * 2)];
        f.push((3 + ext.len() + cl.len() * 2 + t.len()) as u8);
        f.push(flags);
        f.push(cl.len() as u8);
        f.extend_from_slice(&ext);
        for &c in cl {
            put16(&mut f, c);
        }
        f.extend_from_slice(t);
    }
    set16(&mut f, 0x08, panels.len() as u16);
    set32(&mut f, 0x0a, toc_start as u32);
    let x = (f.len() - toc_start) as u32;
    set32(&mut f, 0x0e, x);
    let x = f.len() as u32;
    set32(&mut f, 0x12, x);
    for o in toc_offsets {
        put32(&mut f, o);
    }

    // The index, sorted.
    let mut index = ps.index;
    index.sort_by(|a, b| dict_key(&a.0).cmp(&dict_key(&b.0)));
    let index_start = f.len();
    for (text, panel) in &index {
        let t = &text[..text.len().min(255)];
        f.push(t.len() as u8);
        f.push(0x01);
        f.push(0);
        put16(&mut f, *panel as u16);
        f.extend_from_slice(t);
    }
    set16(&mut f, 0x22, index.len() as u16);
    set32(&mut f, 0x24, index_start as u32);
    let x = (f.len() - index_start) as u32;
    set32(&mut f, 0x28, x);

    // Country information.
    let n = nls(437);
    let x = f.len() as u32;
    set32(&mut f, 0x53, x);
    set32(&mut f, 0x57, n.len() as u32);
    f.extend_from_slice(&n);

    // Extended header parts: no databases, the default font, empty
    // control data.
    let db_start = f.len();
    let font_start = f.len();
    let fonts: Vec<(Vec<u8>, u16, u16)> = core::iter::once((b"System Proportional".to_vec(), 0, 0)).chain(ps.fonts.iter().cloned()).collect();
    for (name, h, w) in &fonts {
        let mut face = [0u8; 33];
        let n = name.len().min(32);
        face[..n].copy_from_slice(&name[..n]);
        f.extend_from_slice(&face);
        put16(&mut f, *h);
        put16(&mut f, *w);
        put16(&mut f, 437);
    }
    let ctrl_start = f.len();
    f.extend_from_slice(&[0; 8]);

    // The dictionary.
    let dict_start = f.len();
    for w in &dict {
        f.push(w.len() as u8 + 1);
        f.extend_from_slice(w);
    }
    let x = (f.len() - dict_start) as u32;
    set32(&mut f, 0x44, x);
    set16(&mut f, 0x48, dict.len() as u16);
    set32(&mut f, 0x4a, dict_start as u32);

    // The cells.
    let mut cell_offsets = Vec::new();
    for c in &cells {
        let o = f.len();
        cell_offsets.push(o as u32);
        f.push(0);
        put32(&mut f, (o + 8 + c.text.len()) as u32);
        f.push(c.local.len() as u8);
        put16(&mut f, c.text.len() as u16);
        f.extend_from_slice(&c.text);
        for &w in &c.local {
            put16(&mut f, w);
        }
    }
    set16(&mut f, 0x3e, cells.len() as u16);
    let x = f.len() as u32;
    set32(&mut f, 0x40, x);
    for o in cell_offsets {
        put32(&mut f, o);
    }

    // Panel names: their word numbers, sorted, then their panels.
    let mut names: Vec<(u16, u16)> = panels.iter().enumerate().filter_map(|(i, p)| p.id.as_ref().map(|id| (id_no(id), i as u16))).collect();
    names.sort();
    set16(&mut f, 0x1c, names.len() as u16);
    let x = f.len() as u32;
    set32(&mut f, 0x1e, x);
    for &(w, _) in &names {
        put16(&mut f, w);
    }
    for &(_, i) in &names {
        put16(&mut f, i);
    }

    // Full-text search: for each word, the panels it is in.
    let records: Vec<Vec<u8>> = search
        .iter()
        .map(|s| {
            let mut r = Vec::new();
            if s.is_empty() {
                r.push(0);
            } else {
                r.push(3);
                for &t in s {
                    put16(&mut r, t);
                }
            }
            r
        })
        .collect();
    let wide = records.iter().any(|r| r.len() + 1 > 0xff);
    let search_start = f.len();
    for r in &records {
        if wide {
            put16(&mut f, r.len() as u16 + 2);
        } else {
            f.push(r.len() as u8 + 1);
        }
        f.extend_from_slice(r);
    }
    set32(&mut f, 0x36, search_start as u32 | if wide { 0x8000_0000 } else { 0 });
    let x = (f.len() - search_start) as u32;
    set32(&mut f, 0x3a, x);

    // The extended header.
    let ext = f.len();
    f.extend_from_slice(&[0; 0x40]);
    set16(&mut f, ext, fonts.len() as u16);
    set32(&mut f, ext + 2, font_start as u32);
    set32(&mut f, ext + 8, db_start as u32);
    set32(&mut f, ext + 0x28, ctrl_start as u32);
    set32(&mut f, ext + 0x2c, 8);
    set32(&mut f, 0x5b, ext as u32);

    // The artwork's image records, back to back (header 0x4E: where
    // they start).
    if !images.is_empty() {
        let x = f.len() as u32;
        set32(&mut f, 0x4e, x);
        f.extend_from_slice(&images);
    }
    Ok(f)
}
