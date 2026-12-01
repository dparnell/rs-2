//! RTF in and out. The reader takes what RichEdit and WordPad write and
//! what Word writes, keeping text, character formats (font, size, bold,
//! italic, underline, strike-out, colours, super- and subscript, hidden,
//! protected) and paragraph formats (alignment, indents, spacing, tabs,
//! bullets); pictures, objects, tables' structure, styles and the like
//! are skipped (a table's cells become tabs, its rows paragraphs). The
//! writer writes RichEdit 2.0's form.

use alloc::string::String;
use alloc::vec::Vec;
use core::fmt::Write;

use crate::doc::*;
use crate::win::{ansi_to_wide, wide_to_ansi_opt};

/// Whether bytes look like RTF.
pub fn is_rtf(b: &[u8]) -> bool {
    let t = b.iter().position(|c| !c.is_ascii_whitespace()).map_or(&b[0..0], |i| &b[i..]);
    t.starts_with(b"{\\rtf") || t.starts_with(b"{\\urtf")
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Dest {
    Text,
    Skip,
    FontTbl,
    ColorTbl,
    /// \pn: list numbering properties (only the list level matters).
    Pn,
}

#[derive(Clone)]
struct State {
    cf: CharFmt,
    pf: ParaFmt,
    dest: Dest,
    uc: u32,
    font_set: bool,
}

struct Reader<'a> {
    b: &'a [u8],
    i: usize,
    doc: Doc,
    st: State,
    stack: Vec<State>,
    base: CharFmt,
    fonts: Vec<(i32, Vec<u16>, u8)>,
    font_num: i32,
    font_name: Vec<u16>,
    font_charset: u8,
    colors: Vec<Option<u32>>,
    rgb: [u32; 3],
    deff: i32,
    skip_chars: u32,
    last_cf: Option<(CharFmt, u16)>,
    /// The next group is ignorable (\*) if its destination is unknown.
    star: bool,
}

/// Read RTF into a document of its own; text and formats start from
/// `base` and a default paragraph.
pub fn read(b: &[u8], base: &CharFmt) -> Doc {
    let mut r = Reader {
        b,
        i: 0,
        doc: Doc::new(base.clone(), ParaFmt::default()),
        st: State { cf: base.clone(), pf: ParaFmt::default(), dest: Dest::Text, uc: 1, font_set: false },
        stack: Vec::new(),
        base: base.clone(),
        fonts: Vec::new(),
        font_num: 0,
        font_name: Vec::new(),
        font_charset: 0,
        colors: Vec::new(),
        rgb: [0; 3],
        deff: -1,
        skip_chars: 0,
        last_cf: None,
        star: false,
    };
    r.run();
    let st = r.st.clone();
    let pf = r.doc.pf_id(&st.pf);
    r.doc.end_pf = pf;
    let cf = r.cf_id(&st.cf);
    r.doc.end_cf = cf;
    r.doc
}

impl Reader<'_> {
    fn cf_id(&mut self, f: &CharFmt) -> u16 {
        if let Some((c, id)) = &self.last_cf
            && c == f
        {
            return *id;
        }
        let id = self.doc.cf_id(f);
        self.last_cf = Some((f.clone(), id));
        id
    }

    fn put(&mut self, c: u16) {
        if self.skip_chars > 0 {
            self.skip_chars -= 1;
            return;
        }
        match self.st.dest {
            Dest::Text => {}
            Dest::FontTbl => {
                if c == b';' as u16 {
                    self.end_font();
                } else {
                    self.font_name.push(c);
                }
                return;
            }
            Dest::ColorTbl => {
                if c == b';' as u16 {
                    let [r, g, b] = self.rgb;
                    self.colors.push(if self.rgb == [u32::MAX; 3] { None } else { Some(r.min(255) | g.min(255) << 8 | b.min(255) << 16) });
                    self.rgb = [u32::MAX; 3];
                }
                return;
            }
            _ => return,
        }
        let cf = self.st.cf.clone();
        let id = self.cf_id(&cf);
        let pf = if c == CR { self.doc.pf_id(&self.st.pf.clone()) } else { 0 };
        self.doc.text.push(c);
        self.doc.cf.push(id);
        self.doc.pf.push(pf);
    }

    fn end_font(&mut self) {
        let mut name = core::mem::take(&mut self.font_name);
        while name.last() == Some(&(b' ' as u16)) {
            name.pop();
        }
        while name.first() == Some(&(b' ' as u16)) {
            name.remove(0);
        }
        if !name.is_empty() {
            self.fonts.retain(|f| f.0 != self.font_num);
            self.fonts.push((self.font_num, name, self.font_charset));
        }
    }

    fn font(&self, n: i32) -> Option<&(i32, Vec<u16>, u8)> {
        self.fonts.iter().find(|f| f.0 == n)
    }

    fn set_font(&mut self, n: i32) {
        if let Some((_, name, cs)) = self.font(n).cloned() {
            self.st.cf.face = name;
            self.st.cf.charset = cs;
            self.st.font_set = true;
        }
    }

    fn color(&self, n: i32) -> Option<u32> {
        self.colors.get(n.max(0) as usize).copied().flatten()
    }

    fn run(&mut self) {
        self.rgb = [u32::MAX; 3];
        while self.i < self.b.len() {
            let c = self.b[self.i];
            self.i += 1;
            match c {
                b'{' => {
                    self.stack.push(self.st.clone());
                    if self.st.dest == Dest::FontTbl {
                        self.font_name.clear();
                        self.font_charset = 0;
                    }
                }
                b'}' => {
                    // The document's own group ends the document, its
                    // last state the last paragraph's.
                    if self.stack.len() <= 1 {
                        if self.st.dest == Dest::Text {
                            return;
                        }
                    }
                    let Some(prev) = self.stack.pop() else { return };
                    if self.st.dest == Dest::FontTbl && !self.font_name.is_empty() {
                        self.end_font();
                    }
                    let was_fonttbl = self.st.dest == Dest::FontTbl && prev.dest != Dest::FontTbl;
                    // \pn's list level is the paragraph's, outside its group.
                    let pn = (self.st.dest == Dest::Pn && prev.dest != Dest::Pn).then_some(self.st.pf.numbering);
                    self.st = prev;
                    if let Some(b) = pn {
                        self.st.pf.numbering = b;
                    }
                    if was_fonttbl && let Some((_, name, cs)) = self.font(self.deff).cloned() {
                        // Text with no \f is in the default font.
                        self.base.face = name.clone();
                        self.base.charset = cs;
                        for s in self.stack.iter_mut().chain(core::iter::once(&mut self.st)) {
                            if !s.font_set {
                                s.cf.face = name.clone();
                                s.cf.charset = cs;
                            }
                        }
                    }
                    if self.stack.is_empty() {
                        return;
                    }
                }
                b'\\' => self.control(),
                b'\r' | b'\n' => {}
                _ => {
                    let ch = if self.st.cf.charset == 2 { c as u16 } else { ansi_to_wide(c) };
                    self.put(ch);
                }
            }
        }
    }

    fn control(&mut self) {
        let Some(&c) = self.b.get(self.i) else { return };
        if !c.is_ascii_alphabetic() {
            self.i += 1;
            match c {
                b'\'' => {
                    let h = core::str::from_utf8(self.b.get(self.i..self.i + 2).unwrap_or(b"")).ok().and_then(|s| u8::from_str_radix(s, 16).ok());
                    self.i += 2;
                    if let Some(v) = h {
                        let ch = if self.st.cf.charset == 2 { v as u16 } else { ansi_to_wide(v) };
                        self.put(ch);
                    }
                }
                b'~' => self.put(0xa0),
                b'_' => self.put(b'-' as u16),
                b'-' => {}
                b'*' => self.star = true,
                b'\r' | b'\n' => self.put(CR),
                b'\t' => self.put(9),
                _ => self.put(c as u16),
            }
            return;
        }
        let s = self.i;
        while self.i < self.b.len() && self.b[self.i].is_ascii_alphabetic() {
            self.i += 1;
        }
        let word = core::str::from_utf8(&self.b[s..self.i]).unwrap_or("");
        let mut neg = false;
        if self.b.get(self.i) == Some(&b'-') {
            neg = true;
            self.i += 1;
        }
        let ds = self.i;
        while self.i < self.b.len() && self.b[self.i].is_ascii_digit() {
            self.i += 1;
        }
        let param: Option<i32> = core::str::from_utf8(&self.b[ds..self.i]).ok().and_then(|t| t.parse::<i64>().ok()).map(|v| (if neg { -v } else { v }).clamp(i32::MIN as i64, i32::MAX as i64) as i32);
        if self.b.get(self.i) == Some(&b' ') {
            self.i += 1;
        }
        let star = core::mem::replace(&mut self.star, false);
        self.word(word, param, star);
    }

    fn word(&mut self, w: &str, p: Option<i32>, star: bool) {
        let n = p.unwrap_or(1);
        let on = p != Some(0);
        if self.st.dest == Dest::Skip {
            return;
        }
        // Destinations.
        match w {
            "fonttbl" => {
                self.st.dest = Dest::FontTbl;
                return;
            }
            "colortbl" => {
                self.st.dest = Dest::ColorTbl;
                self.rgb = [u32::MAX; 3];
                return;
            }
            "pn" => {
                self.st.dest = Dest::Pn;
                self.st.pf.numbering = PFN_BULLET;
                return;
            }
            "stylesheet" | "info" | "pict" | "object" | "header" | "footer" | "headerl" | "headerr" | "headerf" | "footerl" | "footerr" | "footerf" | "footnote" | "pntext" | "listtext" | "fldinst" | "xe" | "tc" | "listtable"
            | "listoverridetable" | "revtbl" | "rsidtbl" | "filetbl" | "themedata" | "colorschememapping" | "latentstyles" | "datastore" | "xmlnstbl" | "generator" | "bkmkstart" | "bkmkend" | "nonshppict"
            | "shppict" | "mmathPr" | "userprops" | "docvar" | "template" | "pgdsctbl" | "falt" | "panose" => {
                self.st.dest = Dest::Skip;
                return;
            }
            _ => {}
        }
        match self.st.dest {
            Dest::FontTbl => {
                match w {
                    "f" => {
                        if !self.font_name.is_empty() {
                            self.end_font();
                        }
                        self.font_num = n;
                    }
                    "fcharset" => self.font_charset = n as u8,
                    _ => {
                        if star {
                            // An unknown \* group in a font entry.
                            self.st.dest = Dest::Skip;
                        }
                    }
                }
                return;
            }
            Dest::ColorTbl => {
                let k = match w {
                    "red" => 0,
                    "green" => 1,
                    "blue" => 2,
                    _ => return,
                };
                if self.rgb == [u32::MAX; 3] {
                    self.rgb = [0; 3];
                }
                self.rgb[k] = n.max(0) as u32;
                return;
            }
            Dest::Pn => {
                match w {
                    "pnlvlblt" | "pnlvlbody" | "pnlvlcont" | "pndec" => self.st.pf.numbering = PFN_BULLET,
                    "pnindent" => {}
                    _ => {}
                }
                return;
            }
            _ => {}
        }
        let cf = &mut self.st.cf;
        let pf = &mut self.st.pf;
        match w {
            "deff" => self.deff = n,
            "uc" => self.st.uc = n.max(0) as u32,
            "u" => {
                let c = if n < 0 { (n + 65536) as u16 } else { n as u16 };
                self.put(c);
                self.skip_chars = self.st.uc;
            }
            "par" | "sect" | "page" | "row" => self.put(CR),
            "line" => self.put(VT),
            "tab" | "cell" => self.put(9),
            "emdash" => self.put(0x2014),
            "endash" => self.put(0x2013),
            "bullet" => self.put(0x2022),
            "lquote" => self.put(0x2018),
            "rquote" => self.put(0x2019),
            "ldblquote" => self.put(0x201c),
            "rdblquote" => self.put(0x201d),
            "emspace" | "enspace" | "qmspace" => self.put(b' ' as u16),
            "plain" => {
                let face = cf.face.clone();
                let cs = cf.charset;
                *cf = self.base.clone();
                if self.deff >= 0 {
                    if let Some((_, name, c)) = self.fonts.iter().find(|f| f.0 == self.deff).cloned() {
                        cf.face = name;
                        cf.charset = c;
                    }
                } else {
                    cf.face = face;
                    cf.charset = cs;
                }
            }
            "b" => {
                if on {
                    cf.effects |= CFE_BOLD;
                    cf.weight = 700;
                } else {
                    cf.effects &= !CFE_BOLD;
                    cf.weight = 400;
                }
            }
            "i" => set(&mut cf.effects, CFE_ITALIC, on),
            "ul" | "uld" | "uldb" | "ulw" | "uldash" | "ulth" | "ulwave" | "uldashd" | "uldashdd" | "ulhwave" | "ulldash" | "ulthd" => set(&mut cf.effects, CFE_UNDERLINE, on),
            "ulnone" => cf.effects &= !CFE_UNDERLINE,
            "strike" | "striked" => set(&mut cf.effects, CFE_STRIKEOUT, on),
            "protect" => set(&mut cf.effects, CFE_PROTECTED, on),
            "v" => set(&mut cf.effects, CFE_HIDDEN, on),
            "f" => self.set_font(n),
            "fs" => {
                if n > 0 {
                    self.st.cf.height = n * 10;
                }
            }
            "cf" => {
                let c = self.color(n);
                let cf = &mut self.st.cf;
                match c {
                    Some(v) if n > 0 => {
                        cf.effects &= !CFE_AUTOCOLOR;
                        cf.color = v;
                    }
                    _ => cf.effects |= CFE_AUTOCOLOR,
                }
            }
            "cb" | "highlight" | "chcbpat" => {
                let c = self.color(n);
                let cf = &mut self.st.cf;
                match c {
                    Some(v) if n > 0 => {
                        cf.effects &= !CFE_AUTOBACKCOLOR;
                        cf.back = v;
                    }
                    _ => cf.effects |= CFE_AUTOBACKCOLOR,
                }
            }
            "super" => {
                cf.effects = (cf.effects & !CFE_SUBSCRIPT) | CFE_SUPERSCRIPT;
            }
            "sub" => {
                cf.effects = (cf.effects & !CFE_SUPERSCRIPT) | CFE_SUBSCRIPT;
            }
            "nosupersub" => cf.effects &= !(CFE_SUBSCRIPT | CFE_SUPERSCRIPT),
            "up" => cf.offset = p.unwrap_or(6) * 10,
            "dn" => cf.offset = -p.unwrap_or(6) * 10,
            "pard" => *pf = ParaFmt::default(),
            "ql" => pf.align = PFA_LEFT,
            "qr" => pf.align = PFA_RIGHT,
            "qc" => pf.align = PFA_CENTER,
            "qj" => pf.align = PFA_JUSTIFY,
            "li" => {
                // RichEdit's start indent is the first line's: \li + \fi.
                let fi = -pf.offset;
                pf.start = n + fi;
                pf.offset = -fi;
            }
            "fi" => {
                let li = pf.start + pf.offset;
                pf.start = li + n;
                pf.offset = -n;
            }
            "ri" => pf.right = n,
            "sb" => pf.before = n,
            "sa" => pf.after = n,
            "sl" => {
                pf.line_spacing = n;
                pf.rule = if n == 0 { 0 } else if n < 0 { 4 } else { 3 };
            }
            "slmult" => {
                if n == 1 && pf.line_spacing > 0 {
                    pf.rule = 5;
                    pf.line_spacing = pf.line_spacing * 20 / 240;
                }
            }
            "tx" | "tb" => {
                if pf.tabs.len() < 32 {
                    pf.tabs.push(n);
                }
            }
            "ls" => {
                if n > 0 {
                    pf.numbering = PFN_BULLET;
                }
            }
            _ => {
                if star {
                    self.st.dest = Dest::Skip;
                }
            }
        }
    }
}

fn set(bits: &mut u32, b: u32, on: bool) {
    if on {
        *bits |= b;
    } else {
        *bits &= !b;
    }
}

/// Write a document (or a slice of one, made with Doc::slice) as RTF.
/// The last paragraph gets a \par as RichEdit writes it, unless `frag`
/// (a selection not ending in a paragraph mark).
pub fn write(d: &Doc, frag: bool) -> Vec<u8> {
    let mut out = String::new();
    // The fonts and colours used.
    let mut ids: Vec<u16> = d.cf.clone();
    ids.push(d.end_cf);
    ids.sort_unstable();
    ids.dedup();
    let mut faces: Vec<(Vec<u16>, u8)> = Vec::new();
    let mut colors: Vec<u32> = Vec::new();
    for &id in &ids {
        let f = &d.cfs[id as usize];
        if !faces.iter().any(|x| x.0 == f.face) {
            faces.push((f.face.clone(), f.charset));
        }
        if f.effects & CFE_AUTOCOLOR == 0 && !colors.contains(&f.color) {
            colors.push(f.color);
        }
        if f.effects & CFE_AUTOBACKCOLOR == 0 && !colors.contains(&f.back) {
            colors.push(f.back);
        }
    }
    let bullets = d.text.iter().zip(&d.pf).any(|(&c, &p)| c == CR && d.pfs[p as usize].numbering != 0) || d.pfs[d.end_pf as usize].numbering != 0;
    let sym = if bullets {
        let sym: Vec<u16> = "Symbol".encode_utf16().collect();
        match faces.iter().position(|f| f.0 == sym) {
            Some(i) => i,
            None => {
                faces.push((sym, 2));
                faces.len() - 1
            }
        }
    } else {
        0
    };
    out.push_str("{\\rtf1\\ansi\\ansicpg1252\\deff0\\deflang1033{\\fonttbl");
    for (i, (face, cs)) in faces.iter().enumerate() {
        let _ = write!(out, "{{\\f{i}\\fnil\\fcharset{cs} ");
        escape_into(&mut out, face, false);
        out.push_str(";}");
    }
    out.push_str("}\r\n");
    if !colors.is_empty() {
        out.push_str("{\\colortbl ;");
        for c in &colors {
            let _ = write!(out, "\\red{}\\green{}\\blue{};", c & 0xff, (c >> 8) & 0xff, (c >> 16) & 0xff);
        }
        out.push_str("}\r\n");
    }
    out.push_str("\\viewkind4\\uc1");
    let face_of = |f: &CharFmt| faces.iter().position(|x| x.0 == f.face).unwrap_or(0);
    let color_of = |c: u32| colors.iter().position(|&x| x == c).map_or(0, |i| i + 1);
    let mut cur: Option<CharFmt> = None;
    let mut cur_pf: Option<ParaFmt> = None;
    let mut at_para_start = true;
    let n = d.text.len();
    let mut i = 0;
    loop {
        if at_para_start {
            let pf = &d.pfs[d.pf_at(i) as usize];
            if cur_pf.as_ref() != Some(pf) {
                out.push_str("\\pard");
                para_words(&mut out, pf, sym);
                cur_pf = Some(pf.clone());
                out.push(' ');
            }
            if pf.numbering != 0 {
                let _ = write!(out, "{{\\pntext\\f{sym}\\'B7\\tab}}");
            }
            at_para_start = false;
        }
        if i >= n {
            break;
        }
        let f = &d.cfs[d.cf[i] as usize];
        if cur.as_ref() != Some(f) {
            let before = out.len();
            char_words(&mut out, cur.as_ref(), f, face_of(f), &color_of);
            if out.len() != before {
                out.push(' ');
            }
            cur = Some(f.clone());
        }
        let c = d.text[i];
        match c {
            CR => {
                out.push_str("\\par\r\n");
                at_para_start = true;
            }
            VT => out.push_str("\\line "),
            9 => out.push_str("\\tab "),
            _ => escape_into(&mut out, &[c], f.charset == 2),
        }
        i += 1;
    }
    if !frag {
        // The last paragraph's mark, as RichEdit writes it (a document
        // ending in a mark has an empty last paragraph: its mark too).
        if n == 0 || d.text[n - 1] != CR {
            let f = &d.cfs[d.end_cf as usize];
            if cur.as_ref() != Some(f) {
                let before = out.len();
                char_words(&mut out, cur.as_ref(), f, face_of(f), &color_of);
                if out.len() != before {
                    out.push(' ');
                }
            }
        }
        out.push_str("\\par\r\n");
    }
    out.push_str("}\r\n");
    out.into_bytes()
}

fn para_words(out: &mut String, pf: &ParaFmt, sym: usize) {
    if pf.numbering != 0 {
        let _ = write!(out, "{{\\*\\pn\\pnlvlblt\\pnf{sym}\\pnindent0{{\\pntxtb\\'B7}}}}");
    }
    match pf.align {
        PFA_RIGHT => out.push_str("\\qr"),
        PFA_CENTER => out.push_str("\\qc"),
        PFA_JUSTIFY => out.push_str("\\qj"),
        _ => {}
    }
    let li = pf.start + pf.offset;
    let fi = -pf.offset;
    if fi != 0 {
        let _ = write!(out, "\\fi{fi}");
    }
    if li != 0 {
        let _ = write!(out, "\\li{li}");
    }
    if pf.right != 0 {
        let _ = write!(out, "\\ri{}", pf.right);
    }
    if pf.before != 0 {
        let _ = write!(out, "\\sb{}", pf.before);
    }
    if pf.after != 0 {
        let _ = write!(out, "\\sa{}", pf.after);
    }
    match pf.rule {
        3 => {
            let _ = write!(out, "\\sl{}\\slmult0", pf.line_spacing);
        }
        4 => {
            let _ = write!(out, "\\sl-{}\\slmult0", pf.line_spacing.abs());
        }
        1 => out.push_str("\\sl360\\slmult1"),
        2 => out.push_str("\\sl480\\slmult1"),
        5 => {
            let _ = write!(out, "\\sl{}\\slmult1", pf.line_spacing * 240 / 20);
        }
        _ => {}
    }
    for t in &pf.tabs {
        let _ = write!(out, "\\tx{}", t & 0x00ff_ffff);
    }
}

fn char_words(out: &mut String, old: Option<&CharFmt>, f: &CharFmt, face: usize, color_of: &dyn Fn(u32) -> usize) {
    let dflt = CharFmt { effects: CFE_AUTOCOLOR | CFE_AUTOBACKCOLOR, face: Vec::from([0xffffu16]), height: -1, ..CharFmt::default() };
    let o = old.unwrap_or(&dflt);
    let flag = |out: &mut String, bit: u32, on: &str, off: &str| {
        if (o.effects ^ f.effects) & bit != 0 || (old.is_none() && f.effects & bit != 0) {
            out.push_str(if f.effects & bit != 0 { on } else { off });
        }
    };
    if o.face != f.face || old.is_none() {
        let _ = write!(out, "\\f{face}");
    }
    if o.height != f.height {
        let _ = write!(out, "\\fs{}", (f.height + 5) / 10);
    }
    let ob = old.is_some_and(|o| o.bold());
    if ob != f.bold() {
        out.push_str(if f.bold() { "\\b" } else { "\\b0" });
    }
    flag(out, CFE_ITALIC, "\\i", "\\i0");
    flag(out, CFE_UNDERLINE, "\\ul", "\\ulnone");
    flag(out, CFE_STRIKEOUT, "\\strike", "\\strike0");
    flag(out, CFE_PROTECTED, "\\protect", "\\protect0");
    flag(out, CFE_HIDDEN, "\\v", "\\v0");
    let ss = CFE_SUPERSCRIPT | CFE_SUBSCRIPT;
    if (o.effects ^ f.effects) & ss != 0 {
        out.push_str(if f.effects & CFE_SUPERSCRIPT != 0 {
            "\\super"
        } else if f.effects & CFE_SUBSCRIPT != 0 {
            "\\sub"
        } else {
            "\\nosupersub"
        });
    }
    if o.offset != f.offset && (old.is_some() || f.offset != 0) {
        if f.offset >= 0 {
            let _ = write!(out, "\\up{}", f.offset / 10);
        } else {
            let _ = write!(out, "\\dn{}", -f.offset / 10);
        }
    }
    let col = |e: u32, c: u32| if f.effects & e != 0 { 0 } else { color_of(c) };
    let ocol = |e: u32, c: u32| if o.effects & e != 0 { 0 } else { color_of(c) };
    let (nc, oc) = (col(CFE_AUTOCOLOR, f.color), ocol(CFE_AUTOCOLOR, o.color));
    if nc != oc {
        let _ = write!(out, "\\cf{nc}");
    }
    let (nb, ob) = (col(CFE_AUTOBACKCOLOR, f.back), ocol(CFE_AUTOBACKCOLOR, o.back));
    if nb != ob {
        let _ = write!(out, "\\highlight{nb}");
    }
}

fn escape_into(out: &mut String, s: &[u16], symbol: bool) {
    for &c in s {
        match c {
            0x5c => out.push_str("\\\\"),
            0x7b => out.push_str("\\{"),
            0x7d => out.push_str("\\}"),
            0x20..0x7f => out.push(c as u8 as char),
            _ => {
                let a = if symbol && c < 0x100 { Some(c as u8) } else { wide_to_ansi_opt(c) };
                match a {
                    Some(b) if b >= 0x80 || b < 0x20 => {
                        let _ = write!(out, "\\'{b:02x}");
                    }
                    Some(b) => out.push(b as char),
                    None => {
                        let _ = write!(out, "\\u{}?", c as i16);
                    }
                }
            }
        }
    }
}
