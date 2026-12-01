//! WinHelp topics to IPF source, compiled a topic at a time with
//! `ipf::compile::Compiler`.
//!
//! - Panels: `:h1 res=N hide.` per topic (N = file order + 1); the
//!   contents topic `:h1.` first, the topics it jumps to `:h2.` and
//!   theirs `:h3.` (while the table of contents stays under
//!   `Options::max_contents`), not hidden. Untitled topics take their
//!   first words. K keywords: `:i1.` lines.
//! - Paragraphs: `:p.` when the space above and below adds up to 4
//!   units or more, else `.br`; left and first-line indents `:lm.`
//!   (12 units, about 1/12 inch, a margin character); tabs rs2's `:tab
//!   margin=.` at the paragraph's tab stops (a hanging indent is one;
//!   then every half inch), so a tab past its stop goes to a new line;
//!   line breaks `.br`; runs of spaces `&rbl.`.
//! - Tables: each column a margin (`:lm.` for the first, `:tab.` for the
//!   others), rows a line apart; a cell's text wraps at its column's
//!   margin, and a cell reaching past the next column's start puts that
//!   column's text on a new line.
//! - Fonts: Helv, Tms Rmn or Courier at the nearest size the help
//!   manager has (at most 15 such fonts; WinHelp's map onto them),
//!   bold/italic/underline as `:hpN.`, colours other than black and
//!   white as `:color fc=.` (nearest of IPF's 16); Symbol and Wingdings
//!   characters as the code page 437 ones nearest them.
//! - Hotspots: jumps `:link reftype=hd res=.`, popups `:link
//!   reftype=fn res=.` (the help manager's footnote window); macros
//!   JumpId/JI, PopupId/PI, JumpContext/JC, PopupContext/PC,
//!   JumpHash/JH, PopupHash/PH, JumpContents and Contents when they lead
//!   into this file; others (and jumps to other files) stay plain text.
//! - Pictures: `:artwork name='bmN'.` (embedded ones `E<n>`), decoded
//!   by the loader into .BMP files; in the text (bmc, small bml) as
//!   `runin`, else aligned; hotspots as `:artlink.` areas.

use crate::help::{hash, Font, Help};
use crate::hfs::Hfs;
use crate::pict::{self, Picture};
use crate::topic::{decode, Ev, Hot, Para, Pic, TL_DISPLAY, TL_DISPLAY30, TL_TABLE, TL_TOPICHDR};
use crate::{cp, Converted, Error, Options};
use alloc::collections::{BTreeMap, BTreeSet};
use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use core::cell::RefCell;

/// Paragraph units (1/144 inch, as WinHelp stores indents) per IPF
/// margin unit (an average character of the system font).
const UNITS_PER_CHAR: i32 = 12;

/// IPF fonts by face: the point sizes the help manager has.
const FACES: [(&[u8], &[u16]); 3] = [(b"Helv", &[8, 10, 12, 14, 18, 24]), (b"Tms Rmn", &[8, 10, 12, 14, 18, 24]), (b"Courier", &[8, 10, 12])];

/// How a WinHelp font shows: IPF face (index into FACES) and size,
/// IPF style (1 italic, 2 bold, 4 underline), colour index, and how its
/// characters map (0 text, 1 Symbol, 2 Wingdings).
#[derive(Clone, Copy, PartialEq, Eq, Default)]
struct FontMap {
    face: u8,
    size: u16,
    style: u8,
    colour: u8,
    charset: u8,
}

fn contains(hay: &[u8], needle: &[u8]) -> bool {
    hay.windows(needle.len()).any(|w| w.eq_ignore_ascii_case(needle))
}

fn map_font(f: &Font) -> FontMap {
    let face = &f.face;
    let charset = if contains(face, b"symbol") {
        1
    } else if contains(face, b"wingding") {
        2
    } else {
        0
    };
    let fi = if contains(face, b"courier") || contains(face, b"mono") || contains(face, b"fixed") || contains(face, b"terminal") || contains(face, b"console") {
        2
    } else if contains(face, b"sans") || contains(face, b"helv") || contains(face, b"arial") || contains(face, b"swiss") {
        0
    } else if contains(face, b"roman") || contains(face, b"times") || contains(face, b"tms") || contains(face, b"serif") || f.family == 2 {
        1
    } else if f.family == 1 {
        2
    } else {
        0
    };
    let pt = (f.half_points as u16 + 1) / 2;
    let sizes = FACES[fi].1;
    let size = *sizes.iter().min_by_key(|&&s| (s as i32 - pt as i32).abs()).unwrap_or(&10);
    let mut style = 0;
    if f.attr & 0x01 != 0 {
        style |= 2;
    }
    if f.attr & 0x02 != 0 {
        style |= 1;
    }
    if f.attr & 0x14 != 0 {
        style |= 4;
    }
    FontMap { face: fi as u8, size, style, colour: colour(f.fg), charset }
}

/// The IPF colour index nearest an RGB colour; 0 (the window's text
/// colour) for "automatic" (1, 1, 0), black and white.
fn colour((r, g, b): (u8, u8, u8)) -> u8 {
    if (r, g, b) == (1, 1, 0) || (r < 0x30 && g < 0x30 && b < 0x30) || (r > 0xe0 && g > 0xe0 && b > 0xe0) {
        return 0;
    }
    const RGB: [(u8, u32); 14] = [
        (1, 0x0000ff),
        (2, 0xff0000),
        (3, 0xff00ff),
        (4, 0x00ff00),
        (5, 0x00ffff),
        (6, 0xffff00),
        (7, 0x808000),
        (8, 0x808080),
        (9, 0x000080),
        (10, 0x800000),
        (11, 0x800080),
        (12, 0x008000),
        (13, 0x008080),
        (15, 0xcccccc),
    ];
    let d = |c: u32| {
        let (cr, cg, cb) = ((c >> 16) as i32, (c >> 8 & 0xff) as i32, (c & 0xff) as i32);
        (cr - r as i32).pow(2) + (cg - g as i32).pow(2) + (cb - b as i32).pow(2)
    };
    RGB.iter().min_by_key(|(_, c)| d(*c)).map(|x| x.0).unwrap_or(0)
}

const COLOUR_NAMES: [&str; 16] = [
    "default", "blue", "red", "pink", "green", "cyan", "yellow", "neutral", "darkgray", "darkblue", "darkred", "darkpink", "darkgreen", "darkcyan", "black", "palegray",
];

/// Where a hotspot leads in this file.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Target {
    Jump(usize),
    Popup(usize),
}

/// A macro call's name and arguments (strings without their quotes).
fn macro_calls(m: &[u8]) -> Vec<(Vec<u8>, Vec<Vec<u8>>)> {
    let mut v = Vec::new();
    let mut p = 0;
    while p < m.len() {
        while p < m.len() && (m[p] == b' ' || m[p] == b';' || m[p] == b':') {
            p += 1;
        }
        let s = p;
        while p < m.len() && (m[p].is_ascii_alphanumeric() || m[p] == b'_') {
            p += 1;
        }
        let name = m[s..p].to_ascii_lowercase();
        while p < m.len() && m[p] == b' ' {
            p += 1;
        }
        let mut args = Vec::new();
        if p < m.len() && m[p] == b'(' {
            p += 1;
            let mut cur = Vec::new();
            let mut depth = 0;
            while p < m.len() {
                let c = m[p];
                match c {
                    b'"' | b'`' => {
                        let close = if c == b'"' { b'"' } else { b'\'' };
                        p += 1;
                        while p < m.len() && m[p] != close {
                            cur.push(m[p]);
                            p += 1;
                        }
                    }
                    b'(' => {
                        depth += 1;
                        cur.push(c);
                    }
                    b')' if depth > 0 => {
                        depth -= 1;
                        cur.push(c);
                    }
                    b')' => {
                        p += 1;
                        break;
                    }
                    b',' if depth == 0 => args.push(core::mem::take(&mut cur).trim_ascii().to_vec()),
                    _ => cur.push(c),
                }
                p += 1;
            }
            args.push(cur.trim_ascii().to_vec());
        } else if name.is_empty() {
            p += 1;
            continue;
        }
        v.push((name, args));
    }
    v
}

fn parse_num(s: &[u8]) -> Option<u32> {
    let s = core::str::from_utf8(s).ok()?.trim();
    if let Some(h) = s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")) {
        u32::from_str_radix(h, 16).ok()
    } else {
        s.parse::<i64>().ok().map(|v| v as u32)
    }
}

/// What is worked out once for a help file: lookups to topics (their
/// index in `Help::list`), the fonts.
struct Tables {
    /// Context hashes to topics, sorted.
    contexts: Vec<(u32, usize)>,
    map: Vec<(u32, usize)>,
    contents: usize,
    fonts: Vec<FontMap>,
    /// The topics that are emitted (with their res = index + 1).
    count: usize,
}

impl Tables {
    fn new(h: &Help<'_>, warnings: &mut Vec<String>) -> Result<Self, Error> {
        let n = h.list.len();
        if n == 0 {
            return Err(Error::Invalid("no topics"));
        }
        // The compiler takes at most 32767 panels.
        let count = n.min(0x7fff);
        if count < n {
            warnings.push(format!("{} topics past the 32767th left out", n - count));
        }
        let mut contexts: Vec<(u32, usize)> = h.contexts().into_iter().filter_map(|(hv, o)| Some((hv, h.topic_at(o)?))).collect();
        contexts.sort_unstable();
        let mut map: Vec<(u32, usize)> = h.map().into_iter().filter_map(|(id, o)| Some((id, h.topic_at(o)?))).collect();
        map.sort_unstable();
        let contents = h.contents.and_then(|c| h.topic_at(c)).filter(|&c| c < count).unwrap_or(0);
        let fonts: Vec<FontMap> = h.fonts.iter().map(map_font).collect();
        Ok(Tables { contexts, map, contents, fonts, count })
    }
}

struct Ctx<'h, 'a> {
    h: &'h Help<'a>,
    opts: &'h Options<'h>,
    t: &'h Tables,
}

impl Ctx<'_, '_> {
    /// Whether a file named in a jump or macro is this one.
    fn own(&self, file: &[u8]) -> bool {
        let f = file.split(|&c| c == b'>').next().unwrap_or(b"");
        let f = f.trim_ascii();
        if f.is_empty() || f.eq_ignore_ascii_case(b"qchPath") {
            return true;
        }
        let base = f.rsplit(|&c| c == b'\\' || c == b'/' || c == b':').next().unwrap_or(f);
        self.opts.name.is_some_and(|n| {
            let nb = n.rsplit(|&c| c == b'\\' || c == b'/' || c == b':').next().unwrap_or(n);
            nb.eq_ignore_ascii_case(base)
        })
    }

    fn by_hash(&self, h: u32) -> Option<usize> {
        let i = self.t.contexts.binary_search_by_key(&h, |c| c.0).ok()?;
        Some(self.t.contexts[i].1)
    }

    fn by_map(&self, n: u32) -> Option<usize> {
        let i = self.t.map.binary_search_by_key(&n, |c| c.0).ok()?;
        Some(self.t.map[i].1)
    }

    fn target(&self, hot: &Hot<'_>) -> Option<Target> {
        let t = match *hot {
            Hot::Jump(v) => Target::Jump(self.h.jump_target(v)?),
            Hot::Popup(v) => Target::Popup(self.h.jump_target(v)?),
            Hot::JumpHash { hash, file, .. } => {
                if file.is_some_and(|f| !self.own(f)) {
                    return None;
                }
                Target::Jump(self.by_hash(hash)?)
            }
            Hot::PopupHash { hash, file } => {
                if file.is_some_and(|f| !self.own(f)) {
                    return None;
                }
                Target::Popup(self.by_hash(hash)?)
            }
            Hot::Macro(m) => return self.macro_target(m),
        };
        match t {
            Target::Jump(i) | Target::Popup(i) if i >= self.t.count => None,
            _ => Some(t),
        }
    }

    /// The first jump or popup of a macro string that leads into this
    /// file: JumpId, PopupId, JumpContext, PopupContext, JumpHash,
    /// PopupHash, JumpContents and Contents, and their short names.
    fn macro_target(&self, m: &[u8]) -> Option<Target> {
        for (name, args) in macro_calls(m) {
            let a = |i: usize| args.get(i).map(|v| v.as_slice()).unwrap_or(b"");
            let t = match name.as_slice() {
                b"jumpid" | b"ji" if self.own(a(0)) => self.by_hash(hash(a(1))).map(Target::Jump),
                b"popupid" | b"pi" if self.own(a(0)) => self.by_hash(hash(a(1))).map(Target::Popup),
                b"jumpcontext" | b"jc" if self.own(a(0)) => parse_num(a(1)).and_then(|n| self.by_map(n)).map(Target::Jump),
                b"popupcontext" | b"pc" if self.own(a(0)) => parse_num(a(1)).and_then(|n| self.by_map(n)).map(Target::Popup),
                b"jumphash" | b"jh" if self.own(a(0)) => parse_num(a(1)).and_then(|n| self.by_hash(n)).map(Target::Jump),
                b"popuphash" | b"ph" if self.own(a(0)) => parse_num(a(1)).and_then(|n| self.by_hash(n)).map(Target::Popup),
                b"jumpcontents" if self.own(a(0)) => Some(Target::Jump(self.t.contents)),
                b"contents" => Some(Target::Jump(self.t.contents)),
                _ => None,
            };
            if let Some(t) = t {
                if matches!(t, Target::Jump(i) | Target::Popup(i) if i < self.t.count) {
                    return Some(t);
                }
            }
        }
        None
    }

    /// Walk the records of topic `i` (after its header, up to the next).
    fn records(&self, i: usize, f: &mut dyn FnMut(u8, &[u8], &[u8])) {
        let t = &self.h.topics;
        let mut first = true;
        t.links_from(self.h.list[i].at, self.h.phrases.as_ref(), |l| {
            if l.kind == TL_TOPICHDR {
                if !first {
                    return false;
                }
                first = false;
                return true;
            }
            if matches!(l.kind, TL_DISPLAY | TL_TABLE | TL_DISPLAY30) {
                f(l.kind, &l.data1, &l.data2);
            }
            true
        });
    }

    /// The topics topic `i` jumps to (not popups), in order.
    fn jumps(&self, i: usize) -> Vec<usize> {
        let mut v = Vec::new();
        self.records(i, &mut |kind, d1, d2| {
            let _ = decode(kind, d1, d2, &mut |e| {
                if let Ev::HotStart(h, _) = e {
                    if let Some(Target::Jump(t)) = self.target(&h) {
                        if !v.contains(&t) {
                            v.push(t);
                        }
                    }
                }
            });
        });
        v
    }
}

/// Pending vertical space before the next text.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Gap {
    None,
    Break,
    Para,
}

/// A table being written: the margin of each column.
struct Table {
    margins: Vec<u8>,
    last: i16,
}

/// Writes one topic's IPF text.
struct Writer<'c, 'h, 'a> {
    c: &'c Ctx<'h, 'a>,
    out: Vec<u8>,
    /// The first words of the text, up to its first break (a title for
    /// untitled topics).
    plain: Vec<u8>,
    plain_done: bool,
    font: Option<FontMap>,
    /// The IPF font, style and colour in effect.
    ipf_font: Option<(u8, u16)>,
    style: u8,
    colour: u8,
    link: bool,
    para: Para,
    /// Left margin of the paragraph's first line and of the others.
    first_margin: u8,
    left_margin: u8,
    margin: u8,
    tabs: usize,
    gap: Gap,
    /// Anything written since the last paragraph.
    content: bool,
    table: Option<Table>,
    /// A table ended with the last record (the next may be its next row).
    table_ended: bool,
    pics: &'c RefCell<Pics>,
    centred_pic: bool,
    /// Letters and digits written since the last other character.
    run: usize,
    /// The text reached [`TOPIC_MAX`].
    truncated: bool,
}

/// Most IPF source a topic makes (a panel's cells must fit its TOC
/// entry: about a megabyte of text); the rest is left out.
const TOPIC_MAX: usize = 512 * 1024;

/// The pictures the topics use, by name: `bmN` files and embedded
/// ones (`E<n>`), decoded when the compiler loads them.
struct Pics {
    embedded: Vec<Vec<u8>>,
    /// Hotspots of the decoded pictures by name.
    decoded: BTreeMap<Vec<u8>, Option<(u32, u32, Vec<pict::Hotspot>)>>,
}

impl<'c, 'h, 'a> Writer<'c, 'h, 'a> {
    fn new(c: &'c Ctx<'h, 'a>, pics: &'c RefCell<Pics>) -> Self {
        Writer {
            c,
            out: Vec::new(),
            plain: Vec::new(),
            plain_done: false,
            font: None,
            ipf_font: None,
            style: 0,
            colour: 0,
            link: false,
            para: Para::default(),
            first_margin: 1,
            left_margin: 1,
            margin: 1,
            tabs: 0,
            gap: Gap::None,
            content: false,
            table: None,
            table_ended: false,
            pics,
            centred_pic: false,
            run: 0,
            truncated: false,
        }
    }

    fn put(&mut self, s: &[u8]) {
        self.out.extend_from_slice(s);
        self.run = 0;
    }

    fn line(&mut self) {
        if !self.out.is_empty() && self.out.last() != Some(&b'\n') {
            self.out.push(b'\n');
        }
    }

    fn set_margin(&mut self, m: u8) {
        if m != self.margin {
            self.margin = m;
            self.put(format!(":lm margin={m}.").as_bytes());
        }
    }

    /// Write the pending paragraph gap before text.
    fn flush_gap(&mut self) {
        if self.gap != Gap::None && !self.plain.trim_ascii().is_empty() {
            self.plain_done = true;
        }
        match self.gap {
            Gap::None => {}
            Gap::Break => {
                self.line();
                self.put(b".br\n");
            }
            Gap::Para => {
                self.line();
                self.put(b":p.");
            }
        }
        self.gap = Gap::None;
    }

    fn apply_font(&mut self) {
        let Some(f) = self.font else { return };
        let face = (f.face, f.size);
        if self.ipf_font != Some(face) {
            self.ipf_font = Some(face);
            self.put(format!(":font facename='{}' size={}x{}.", core::str::from_utf8(FACES[f.face as usize].0).unwrap_or("Helv"), f.size, f.size).as_bytes());
            // A font change ends the style.
            self.style = 0;
        }
        if self.style != f.style {
            if f.style == 0 {
                self.put(b":ehp1.");
            } else {
                let hp = match f.style {
                    1 => 1,
                    2 => 2,
                    3 => 3,
                    4 => 5,
                    5 => 6,
                    _ => 7,
                };
                self.put(format!(":hp{hp}.").as_bytes());
            }
            self.style = f.style;
        }
        if self.colour != f.colour {
            self.colour = f.colour;
            self.put(format!(":color fc={}.", COLOUR_NAMES[f.colour as usize]).as_bytes());
        }
    }

    /// Before text or a picture: the gap, the font.
    fn begin_content(&mut self) {
        self.flush_gap();
        self.apply_font();
        self.content = true;
    }

    fn text(&mut self, s: &[u8]) {
        self.begin_content();
        let charset = self.font.map_or(0, |f| f.charset);
        let mut i = 0;
        while i < s.len() {
            let c = s[i];
            if c == b' ' {
                let mut n = 1;
                while i + n < s.len() && s[i + n] == b' ' {
                    n += 1;
                }
                let at_start = self.out.last().is_none_or(|&l| l == b'\n' || l == b'.');
                if n == 1 && !at_start {
                    self.out.push(b' ');
                } else {
                    for _ in 0..n {
                        self.put(b"&rbl.");
                    }
                }
                if !self.plain_done && self.plain.len() < 80 && self.plain.last().is_some_and(|&l| l != b' ') {
                    self.plain.push(b' ');
                }
                i += n;
                continue;
            }
            i += 1;
            if c < 0x20 {
                continue;
            }
            if c == 0xa0 && charset == 0 {
                self.put(b"&rbl.");
                continue;
            }
            let mut buf = Vec::new();
            match charset {
                1 => buf.push(cp::symbol(c)),
                2 => buf.push(cp::wingdings(c)),
                _ => cp::push(&mut buf, c),
            }
            for &b in &buf {
                if !self.plain_done && self.plain.len() < 80 {
                    self.plain.push(b);
                }
                // Long words cut into pieces (glued again by the
                // compiler) when the dictionary would overflow.
                if b.is_ascii_alphanumeric() || b >= 0x80 {
                    if self.c.opts.split_words > 0 && self.run >= self.c.opts.split_words {
                        self.put(format!(":color fc={}.", COLOUR_NAMES[self.colour as usize]).as_bytes());
                    }
                    self.run += 1;
                } else {
                    self.run = 0;
                }
                match b {
                    b':' => self.put(b"&colon."),
                    b'&' => self.put(b"&amp."),
                    b'.' if self.out.last().is_none_or(|&l| l == b'\n') => self.put(b"&per."),
                    _ => self.out.push(b),
                }
            }
        }
    }

    fn end_link(&mut self) {
        if self.link {
            self.link = false;
            self.put(b":elink.");
        }
    }

    /// The margin of tab stop `n` of the paragraph (in characters).
    fn tab_margin(&self, n: usize) -> u8 {
        let p = &self.para;
        let first = (p.left as i32 + p.first as i32).max(0);
        let mut stops: Vec<i32> = p.tabs.iter().map(|t| t.0 as i32).filter(|&t| t > first).collect();
        // A hanging indent is a tab stop.
        if p.first < 0 && !stops.contains(&(p.left as i32)) {
            stops.push(p.left as i32);
        }
        stops.sort_unstable();
        let pos = match stops.get(n) {
            Some(&s) => s,
            None => {
                // Default stops every half inch past the last.
                let last = stops.last().copied().unwrap_or(first);
                let k = (n - stops.len()) as i32 + 1;
                (last / 72 + k) * 72
            }
        };
        chars(pos)
    }

    fn event(&mut self, e: Ev<'_>) {
        if self.truncated {
            return;
        }
        if self.out.len() > TOPIC_MAX {
            self.truncated = true;
            self.end_link();
            self.put(b"\n:p.(The rest of this topic is left out.)");
            return;
        }
        match e {
            Ev::Table(cols) => {
                self.end_link();
                // Rows are records of their own: a row after a row is a
                // line on.
                if self.table_ended {
                    self.gap = self.gap.max(Gap::Break);
                } else if self.content {
                    self.gap = self.gap.max(Gap::Para);
                }
                self.table_ended = false;
                let mut margins: Vec<u8> = cols.iter().map(|&x| chars(x)).collect();
                // Columns at least a few characters apart.
                for i in 1..margins.len() {
                    if margins[i] < margins[i - 1].saturating_add(4) {
                        margins[i] = margins[i - 1].saturating_add(4);
                    }
                }
                self.table = Some(Table { margins, last: i16::MAX - 1 });
            }
            Ev::Cell(col) => {
                self.end_link();
                let Some(t) = self.table.as_mut() else { return };
                // A column again: another paragraph of the cell.
                let same = col == t.last;
                let new_row = col < t.last;
                t.last = col;
                let m = t.margins.get(col.max(0) as usize).copied().unwrap_or(1);
                if same {
                    if self.content {
                        self.gap = self.gap.max(Gap::Break);
                    }
                } else if new_row {
                    if self.content {
                        self.gap = self.gap.max(Gap::Break);
                    }
                    // The margin before the break: the row starts at it.
                    self.set_margin(m);
                    self.flush_gap();
                    self.content = false;
                } else {
                    self.gap = Gap::None;
                    self.margin = m;
                    self.put(format!(":tab margin={m}.").as_bytes());
                    self.content = false;
                }
            }
            Ev::TableEnd => {
                self.end_link();
                self.table = None;
                self.table_ended = true;
                self.content = true;
            }
            Ev::Para(p) => {
                self.tabs = 0;
                self.centred_pic = p.align == 2;
                if self.table.is_some() {
                    self.para = p;
                    return;
                }
                if self.table_ended {
                    self.table_ended = false;
                    self.gap = self.gap.max(Gap::Para);
                }
                let first = chars(p.left as i32 + p.first as i32);
                let left = chars(p.left as i32);
                self.first_margin = first;
                self.left_margin = left;
                if self.content || self.gap != Gap::None {
                    let space = self.para.below.max(0) + p.above.max(0);
                    self.gap = self.gap.max(if space >= 4 { Gap::Para } else { Gap::Break });
                }
                self.para = p;
                // The margin goes before the pending break so that the
                // new line starts at it.
                self.set_margin(first);
            }
            Ev::Text(s) => self.text(s),
            Ev::Font(n) => {
                self.font = self.c.t.fonts.get(n as usize).copied().or(self.font);
            }
            Ev::Break => {
                self.end_link_if_table();
                if self.table.is_none() {
                    self.set_margin(self.left_margin);
                }
                self.gap = self.gap.max(Gap::Break);
                self.tabs = 0;
            }
            Ev::ParaEnd => {
                self.end_link();
                if self.table.is_some() {
                    // Several paragraphs in a cell: line breaks.
                    if self.content {
                        self.gap = Gap::Break;
                    }
                } else {
                    // The record's next paragraph has the same settings.
                    self.set_margin(self.first_margin);
                    let space = self.para.below.max(0) + self.para.above.max(0);
                    if self.content {
                        self.gap = self.gap.max(if space >= 4 { Gap::Para } else { Gap::Break });
                    }
                    self.content = false;
                }
                self.tabs = 0;
            }
            Ev::Tab => {
                if self.table.is_some() {
                    self.text(b"  ");
                    return;
                }
                let m = self.tab_margin(self.tabs);
                self.tabs += 1;
                self.flush_gap();
                self.margin = m;
                self.put(format!(":tab margin={m}.").as_bytes());
                self.content = true;
            }
            Ev::NbSpace => {
                self.begin_content();
                self.put(b"&rbl.");
            }
            Ev::NbHyphen => self.text(b"-"),
            Ev::Pict(align, pic) => self.picture(align, pic),
            Ev::HotStart(hot, _) => {
                self.end_link();
                if let Some(t) = self.c.target(&hot) {
                    self.begin_content();
                    match t {
                        Target::Jump(i) => self.put(format!(":link reftype=hd res={}.", i + 1).as_bytes()),
                        Target::Popup(i) => self.put(format!(":link reftype=fn res={}.", i + 1).as_bytes()),
                    }
                    self.link = true;
                }
            }
            Ev::HotEnd => self.end_link(),
        }
    }

    fn end_link_if_table(&mut self) {
        if self.table.is_some() {
            self.end_link();
        }
    }

    fn picture(&mut self, align: u8, pic: Pic<'_>) {
        let name: Vec<u8> = match pic {
            Pic::Num(n) => format!("bm{n}").into_bytes(),
            Pic::Data(d) => {
                let mut p = self.pics.borrow_mut();
                p.embedded.push(d.to_vec());
                format!("E{}", p.embedded.len() - 1).into_bytes()
            }
        };
        // Decode it now to know whether it is there and its hotspots.
        let info = {
            let mut p = self.pics.borrow_mut();
            if !p.decoded.contains_key(&name) {
                let d = load_pic(&self.c.h.hfs, &p, &name).map(|pic| (pic.cx, pic.cy, pic.hotspots));
                p.decoded.insert(name.clone(), d);
            }
            p.decoded[&name].clone()
        };
        let Some((cx, cy, hotspots)) = info else {
            // A metafile or a missing picture.
            return;
        };
        // In the text (bmc), except alone in a centred paragraph; small
        // pictures at the left (bml, text beside them) too.
        let inline = (align == 0 && !(self.centred_pic && !self.content)) || (align == 1 && cx <= 160);
        self.begin_content();
        let a = match align {
            _ if inline => "",
            1 => " align=left",
            2 => " align=right",
            _ if self.centred_pic => " align=center",
            _ => "",
        };
        let areas: Vec<(Target, &pict::Hotspot)> = hotspots
            .iter()
            .filter_map(|hs| {
                let hot = match hs.kind {
                    0xe2 | 0xe6 => Hot::PopupHash { hash: hs.hash, file: None },
                    0xe3 | 0xe7 => Hot::JumpHash { hash: hs.hash, file: None, window: None },
                    0xc8 | 0xcc => Hot::Macro(&hs.target),
                    _ => return None,
                };
                Some((self.c.target(&hot)?, hs))
            })
            .collect();
        // A link around a picture with areas would hide them; areas need
        // a picture on its own line.
        let in_link = self.link;
        let runin = if inline && (areas.is_empty() || in_link) { " runin" } else { "" };
        self.put(format!(":artwork name='{}'{a}{runin}.", core::str::from_utf8(&name).unwrap_or("")).as_bytes());
        if !areas.is_empty() && !in_link {
            self.line();
            self.put(b":artlink.\n");
            for (t, hs) in areas {
                let y = (cy as i32 - hs.y as i32 - hs.cy as i32).max(0);
                let (kind, i) = match t {
                    Target::Jump(i) => ("hd", i),
                    Target::Popup(i) => ("fn", i),
                };
                self.put(format!(":link reftype={kind} res={} x={} y={y} cx={} cy={}.\n", i + 1, hs.x, hs.cx, hs.cy).as_bytes());
            }
            self.put(b":eartlink.\n");
        }
    }
}

/// Paragraph units to an IPF margin (at least 1).
fn chars(units: i32) -> u8 {
    (1 + (units.max(0) + UNITS_PER_CHAR / 2) / UNITS_PER_CHAR).min(200) as u8
}

fn load_pic(hfs: &Hfs<'_>, p: &Pics, name: &[u8]) -> Option<Picture> {
    if let Some(n) = name.strip_prefix(b"E") {
        let i: usize = core::str::from_utf8(n).ok()?.parse().ok()?;
        pict::decode(p.embedded.get(i)?)
    } else {
        let mut pipe = b"|".to_vec();
        pipe.extend_from_slice(name);
        pict::decode(&hfs.file(name).or_else(|| hfs.file(&pipe))?)
    }
}

/// Text for a heading or index line: code page 437, no line ends.
fn line_text(s: &[u8], max: usize) -> Vec<u8> {
    let mut v = Vec::new();
    for &c in s {
        if c < 0x20 {
            v.push(b' ');
        } else {
            cp::push(&mut v, c);
        }
    }
    let t = v.trim_ascii();
    t[..t.len().min(max)].to_vec()
}

/// What goes in the table of contents and the index.
struct Plan {
    /// The panels in TOC order: topic and heading level (0: hidden).
    order: Vec<(usize, u8)>,
    /// K keywords and their panels (`res`), in file order.
    keywords: Vec<(Vec<u8>, Vec<u16>)>,
    /// Each topic's keywords (index into `keywords`).
    kw_topics: Vec<Vec<usize>>,
}

impl Plan {
    fn new(ctx: &Ctx<'_, '_>, warnings: &mut Vec<String>) -> Self {
        let (h, count, contents) = (ctx.h, ctx.t.count, ctx.t.contents);
        // Keywords: per topic for the index, and the lookup table.
        let mut kw_topics: Vec<Vec<usize>> = vec![Vec::new(); count];
        let mut keywords: Vec<(Vec<u8>, Vec<u16>)> = Vec::new();
        let mut index_entries = 0usize;
        for (k, offs) in h.keywords() {
            let res = panels(h, count, offs);
            if res.is_empty() {
                continue;
            }
            let ki = keywords.len();
            for &r in &res {
                if index_entries < 0xffff {
                    kw_topics[r as usize - 1].push(ki);
                    index_entries += 1;
                }
            }
            keywords.push((k, res));
        }
        if index_entries >= 0xffff {
            warnings.push(String::from("index entries past the 65535th left out"));
        }

        // The contents tree: the contents topic, the topics it jumps to
        // and theirs, while that stays small.
        let max = ctx.opts.max_contents;
        let mut tree: Vec<(usize, u8)> = vec![(contents, 1)];
        let mut placed: BTreeSet<usize> = BTreeSet::new();
        placed.insert(contents);
        let level2: Vec<usize> = ctx.jumps(contents).into_iter().filter(|t| placed.insert(*t)).collect();
        let mut level3: Vec<Vec<usize>> = Vec::new();
        let mut total = 1 + level2.len();
        for &t in &level2 {
            let kids: Vec<usize> = if total < max { ctx.jumps(t).into_iter().filter(|k| !placed.contains(k)).collect() } else { Vec::new() };
            let kids: Vec<usize> = if total + kids.len() <= max { kids } else { Vec::new() };
            for &k in &kids {
                placed.insert(k);
            }
            total += kids.len();
            level3.push(kids);
        }
        for (i, &t) in level2.iter().enumerate() {
            tree.push((t, 2));
            for &k in &level3[i] {
                tree.push((k, 3));
            }
        }
        let order = tree.iter().copied().chain((0..count).filter(|i| !placed.contains(i)).map(|i| (i, 0))).collect();
        Plan { order, keywords, kw_topics }
    }
}

/// The panels (`res`) of topic offsets, each once.
fn panels(h: &Help<'_>, count: usize, offs: Vec<u32>) -> Vec<u16> {
    let mut res: Vec<u16> = Vec::new();
    for o in offs {
        if let Some(t) = h.topic_at(o).filter(|&t| t < count) {
            if !res.contains(&(t as u16 + 1)) {
                res.push(t as u16 + 1);
            }
        }
    }
    res
}

/// Topic `i`'s IPF text.
fn write_topic<'c, 'h, 'a>(ctx: &'c Ctx<'h, 'a>, pics: &'c RefCell<Pics>, i: usize, warnings: &mut Vec<String>) -> Writer<'c, 'h, 'a> {
    let mut w = Writer::new(ctx, pics);
    ctx.records(i, &mut |kind, d1, d2| {
        let _ = decode(kind, d1, d2, &mut |e| w.event(e));
    });
    w.end_link();
    if w.truncated {
        warnings.push(format!("topic {} cut at {} KB of IPF source", i + 1, TOPIC_MAX / 1024));
    }
    w
}

/// Topic `i`'s heading line: its title, else its first words (`plain`),
/// else the file's.
fn heading(src: &mut Vec<u8>, h: &Help<'_>, i: usize, level: u8, plain: &[u8], title: &[u8]) {
    let mut t = line_text(&h.list[i].title, 120);
    if t.is_empty() {
        t = line_text(plain, 60);
    }
    if t.is_empty() {
        t = title.to_vec();
    }
    let hide = if level == 0 { " hide" } else { "" };
    src.extend_from_slice(format!(":h{} res={}{hide}.", level.max(1), i + 1).as_bytes());
    src.extend_from_slice(&t);
    src.push(b'\n');
}

fn new_pics() -> RefCell<Pics> {
    RefCell::new(Pics { embedded: Vec::new(), decoded: BTreeMap::new() })
}

/// Convert; when the IPF dictionary overflows (more than 65535
/// different words), again with long words cut into pieces.
pub fn convert(data: &[u8], opts: &Options<'_>) -> Result<Converted, Error> {
    let h = Help::parse(data)?;
    let mut warnings = Vec::new();
    let t = Tables::new(&h, &mut warnings)?;
    let ctx = Ctx { h: &h, opts, t: &t };
    let plan = Plan::new(&ctx, &mut warnings);
    let ipf = retry(opts, &mut warnings, |o, w| {
        let ctx = Ctx { h: &h, opts: o, t: &t };
        compile_all(&ctx, &plan, w, true)
    });
    finish(&h, &t, plan, ipf, warnings)
}

/// Compile with `f`; when the IPF dictionary overflows, again with words
/// cut after 8, 4, then 2 letters.
fn retry(opts: &Options<'_>, warnings: &mut Vec<String>, mut f: impl FnMut(&Options<'_>, &mut Vec<String>) -> Result<(Vec<u8>, Vec<u8>), Error>) -> Result<(Vec<u8>, Vec<u8>), Error> {
    let mut w = Vec::new();
    let mut r = f(opts, &mut w);
    for split in [8, 4, 2] {
        match &r {
            Err(Error::Compile { msg, .. }) if msg.starts_with("too many words") && (opts.split_words == 0 || opts.split_words > split) => {
                let o = Options { split_words: split, ..opts.clone() };
                w.clear();
                r = f(&o, &mut w);
                w.push(format!("more than 65535 different words: words cut after {split} letters"));
            }
            _ => break,
        }
    }
    warnings.extend(w);
    r
}

/// The IPF help library of every panel (`text`: with the topics' text;
/// else only their headings and index entries) and its source when
/// `Options::keep_source`.
fn compile_all(ctx: &Ctx<'_, '_>, plan: &Plan, warnings: &mut Vec<String>, text: bool) -> Result<(Vec<u8>, Vec<u8>), Error> {
    let h = ctx.h;
    let opts = ctx.opts;
    let pics = new_pics();
    let hfs = &h.hfs;
    let load = |name: &[u8]| -> Option<Vec<u8>> {
        let p = pics.borrow();
        load_pic(hfs, &p, name).map(|p| p.bmp)
    };
    let mut comp = ipf::compile::Compiler::new(true, &load);
    let mut kept: Vec<u8> = Vec::new();
    let mut src: Vec<u8> = Vec::new();
    let mut feed = |src: &mut Vec<u8>| -> Result<(), ipf::compile::CompileError> {
        if opts.keep_source {
            kept.extend_from_slice(src);
        }
        let r = comp.feed(src);
        src.clear();
        r
    };
    src.extend_from_slice(b":userdoc.\n:title.");
    let title = line_text(&h.title, 47);
    src.extend_from_slice(&title);
    src.push(b'\n');
    let mut result = Ok(());
    for &(i, level) in &plan.order {
        // Without the text, an untitled topic's still gives its heading.
        let w = (text || h.list[i].title.is_empty()).then(|| write_topic(ctx, &pics, i, warnings));
        heading(&mut src, h, i, level, w.as_ref().map_or(&[][..], |w| &w.plain), &title);
        for &k in &plan.kw_topics[i] {
            src.extend_from_slice(b":i1.");
            src.extend_from_slice(&line_text(&plan.keywords[k].0, 120));
            src.push(b'\n');
        }
        src.extend_from_slice(b":p.");
        if let Some(w) = w.filter(|_| text) {
            src.extend_from_slice(&w.out);
        }
        src.push(b'\n');
        result = feed(&mut src);
        if result.is_err() {
            break;
        }
    }
    if result.is_ok() {
        src.extend_from_slice(b":euserdoc.\n");
        result = feed(&mut src);
    }
    match result.and_then(|_| comp.finish()) {
        Ok(f) => Ok((f, kept)),
        Err(e) => Err(Error::Compile { line: e.line, msg: e.msg, source: kept }),
    }
}

/// The converted file's lookups.
fn finish(h: &Help<'_>, t: &Tables, plan: Plan, ipf: Result<(Vec<u8>, Vec<u8>), Error>, warnings: Vec<String>) -> Result<Converted, Error> {
    let (ipf, source) = ipf?;
    let count = t.count;
    let mut keywords = plan.keywords;
    keywords.sort_by(|a, b| a.0.to_ascii_uppercase().cmp(&b.0.to_ascii_uppercase()));
    // A keywords: only looked up (ALink), not in the index.
    let mut akeywords: Vec<(Vec<u8>, Vec<u16>)> = h
        .akeywords()
        .into_iter()
        .filter_map(|(k, offs)| {
            let res = panels(h, count, offs);
            (!res.is_empty()).then_some((k, res))
        })
        .collect();
    akeywords.sort_by(|a, b| a.0.to_ascii_uppercase().cmp(&b.0.to_ascii_uppercase()));
    let contexts = t.contexts.iter().filter(|c| c.1 < count).map(|&(hv, t)| (hv, t as u16 + 1)).collect();
    let map = t.map.iter().filter(|c| c.1 < count).map(|&(id, t)| (id, t as u16 + 1)).collect();
    Ok(Converted { ipf, title: h.title.clone(), contents_res: t.contents as u16 + 1, contexts, map, keywords, akeywords, warnings, source })
}

/// A help file converted a topic at a time: see [`crate::open`].
pub struct Lazy<'a> {
    h: Help<'a>,
    t: Tables,
    name: Option<Vec<u8>>,
    split_words: usize,
    /// The table of contents number of each topic's panel (res - 1) in
    /// the outline.
    toc: Vec<u16>,
    title: Vec<u8>,
}

/// The outline of a help file (every panel with its heading and index
/// entries, no text) and its lookups, and the help file to convert its
/// topics from.
pub fn open<'a>(src: crate::hfs::Src<'a>, opts: &Options<'_>) -> Result<(Converted, Lazy<'a>), Error> {
    let h = Help::open(src)?;
    let mut warnings = Vec::new();
    let t = Tables::new(&h, &mut warnings)?;
    let ctx = Ctx { h: &h, opts, t: &t };
    let plan = Plan::new(&ctx, &mut warnings);
    let mut split_words = opts.split_words;
    let ipf = retry(opts, &mut warnings, |o, w| {
        split_words = o.split_words;
        let ctx = Ctx { h: &h, opts: o, t: &t };
        compile_all(&ctx, &plan, w, false)
    });
    let mut toc = vec![0u16; t.count];
    for (n, &(i, _)) in plan.order.iter().enumerate() {
        toc[i] = n as u16;
    }
    let c = finish(&h, &t, plan, ipf, warnings)?;
    let title = line_text(&h.title, 47);
    Ok((c, Lazy { h, t, name: opts.name.map(|n| n.to_vec()), split_words, toc, title }))
}

impl Lazy<'_> {
    /// Panel `res`'s IPF help library: that panel alone, its links
    /// numbered as the outline's panels.
    pub fn topic(&self, res: u16) -> Result<Vec<u8>, Error> {
        let i = (res as usize).checked_sub(1).filter(|&i| i < self.t.count).ok_or(Error::Invalid("no such panel"))?;
        let opts = Options { name: self.name.as_deref(), split_words: self.split_words, ..Default::default() };
        let ctx = Ctx { h: &self.h, opts: &opts, t: &self.t };
        let pics = new_pics();
        let w = write_topic(&ctx, &pics, i, &mut Vec::new());
        let mut src = b":userdoc.\n:title.".to_vec();
        src.extend_from_slice(&self.title);
        src.push(b'\n');
        heading(&mut src, &self.h, i, 1, &w.plain, &self.title);
        src.extend_from_slice(b":p.");
        src.extend_from_slice(&w.out);
        src.extend_from_slice(b"\n:euserdoc.\n");
        drop(w);
        let hfs = &self.h.hfs;
        let load = |name: &[u8]| -> Option<Vec<u8>> {
            let p = pics.borrow();
            load_pic(hfs, &p, name).map(|p| p.bmp)
        };
        let toc = |r: u16| -> Option<u16> { self.toc.get((r as usize).checked_sub(1)?).copied() };
        let mut comp = ipf::compile::Compiler::new(true, &load);
        comp.number_links(&toc);
        comp.feed(&src).and_then(|_| comp.finish()).map_err(|e| Error::Compile { line: e.line, msg: e.msg, source: Vec::new() })
    }
}
