//! The document: UTF-16 text whose paragraphs end in CR (a "paragraph
//! mark"; the last paragraph has none), a character format for each
//! character and a paragraph format for each mark (the last paragraph's
//! is `end_pf`). Formats are kept once each in tables (indexes never
//! change, so undo snapshots stay valid).

use alloc::vec::Vec;

pub const CR: u16 = 13;
pub const VT: u16 = 11;

// CHARFORMAT effects (CFE_*) and mask bits (CFM_*).
pub const CFE_BOLD: u32 = 1;
pub const CFE_ITALIC: u32 = 2;
pub const CFE_UNDERLINE: u32 = 4;
pub const CFE_STRIKEOUT: u32 = 8;
pub const CFE_PROTECTED: u32 = 0x10;
pub const CFE_LINK: u32 = 0x20;
pub const CFE_HIDDEN: u32 = 0x100;
pub const CFE_SUBSCRIPT: u32 = 0x10000;
pub const CFE_SUPERSCRIPT: u32 = 0x20000;
pub const CFE_AUTOBACKCOLOR: u32 = 0x0400_0000;
pub const CFE_AUTOCOLOR: u32 = 0x4000_0000;

pub const CFM_SIZE: u32 = 0x8000_0000;
pub const CFM_COLOR: u32 = 0x4000_0000;
pub const CFM_FACE: u32 = 0x2000_0000;
pub const CFM_OFFSET: u32 = 0x1000_0000;
pub const CFM_CHARSET: u32 = 0x0800_0000;
pub const CFM_BACKCOLOR: u32 = 0x0400_0000;
pub const CFM_WEIGHT: u32 = 0x0040_0000;
pub const CFM_UNDERLINETYPE: u32 = 0x0080_0000;
pub const CFM_SUBSCRIPT: u32 = 0x0003_0000;
/// The effect bits (CFM_BOLD .. CFM_LINK, hidden, sub/superscript).
pub const CFM_EFFECTS: u32 = 0x3f | 0x100 | CFM_SUBSCRIPT;
pub const CFM_ALL2: u32 = CFM_EFFECTS | CFM_SIZE | CFM_COLOR | CFM_FACE | CFM_OFFSET | CFM_CHARSET | CFM_BACKCOLOR | CFM_WEIGHT | CFM_UNDERLINETYPE;

pub const PFM_STARTINDENT: u32 = 1;
pub const PFM_RIGHTINDENT: u32 = 2;
pub const PFM_OFFSET: u32 = 4;
pub const PFM_ALIGNMENT: u32 = 8;
pub const PFM_TABSTOPS: u32 = 0x10;
pub const PFM_NUMBERING: u32 = 0x20;
pub const PFM_SPACEBEFORE: u32 = 0x40;
pub const PFM_SPACEAFTER: u32 = 0x80;
pub const PFM_LINESPACING: u32 = 0x100;
pub const PFM_OFFSETINDENT: u32 = 0x8000_0000;
pub const PFM_ALL: u32 = 0x3f;
pub const PFM_ALL2: u32 = PFM_ALL | PFM_SPACEBEFORE | PFM_SPACEAFTER | PFM_LINESPACING;

pub const PFA_LEFT: u16 = 1;
pub const PFA_RIGHT: u16 = 2;
pub const PFA_CENTER: u16 = 3;
pub const PFA_JUSTIFY: u16 = 4;
pub const PFN_BULLET: u16 = 1;

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct CharFmt {
    /// CFE_* bits.
    pub effects: u32,
    /// Twips.
    pub height: i32,
    /// Twips up (superscript) or down (negative).
    pub offset: i32,
    pub color: u32,
    pub back: u32,
    pub charset: u8,
    pub pitch: u8,
    pub weight: u16,
    pub underline_type: u8,
    pub face: Vec<u16>,
}

impl Default for CharFmt {
    fn default() -> CharFmt {
        CharFmt {
            effects: CFE_AUTOCOLOR | CFE_AUTOBACKCOLOR,
            height: 200,
            offset: 0,
            color: 0,
            back: 0,
            charset: 0,
            pitch: 0,
            weight: 400,
            underline_type: 0,
            face: "Arial".encode_utf16().collect(),
        }
    }
}

impl CharFmt {
    pub fn bold(&self) -> bool {
        self.effects & CFE_BOLD != 0 || self.weight >= 600
    }

    /// The mask bits on which two formats agree.
    pub fn agree(&self, o: &CharFmt) -> u32 {
        let mut m = CFM_ALL2;
        let diff = self.effects ^ o.effects;
        m &= !(diff & CFM_EFFECTS);
        if diff & CFE_AUTOCOLOR != 0 || (self.effects & CFE_AUTOCOLOR == 0 && self.color != o.color) {
            m &= !CFM_COLOR;
        }
        if diff & CFE_AUTOBACKCOLOR != 0 || (self.effects & CFE_AUTOBACKCOLOR == 0 && self.back != o.back) {
            m &= !CFM_BACKCOLOR;
        }
        if self.height != o.height {
            m &= !CFM_SIZE;
        }
        if self.offset != o.offset {
            m &= !CFM_OFFSET;
        }
        if self.charset != o.charset {
            m &= !CFM_CHARSET;
        }
        if self.face != o.face {
            m &= !CFM_FACE;
        }
        if self.weight != o.weight {
            m &= !CFM_WEIGHT;
        }
        if self.underline_type != o.underline_type {
            m &= !CFM_UNDERLINETYPE;
        }
        m
    }

    /// Take the properties `mask` names from `o`.
    pub fn apply(&mut self, o: &CharFmt, mask: u32) {
        let eff = mask & CFM_EFFECTS;
        self.effects = (self.effects & !eff) | (o.effects & eff);
        if mask & 1 != 0 {
            // CFM_BOLD sets the weight too.
            self.weight = if o.effects & CFE_BOLD != 0 { 700 } else { 400 };
        }
        if mask & CFM_WEIGHT != 0 {
            self.weight = o.weight;
            if o.weight >= 600 {
                self.effects |= CFE_BOLD;
            } else {
                self.effects &= !CFE_BOLD;
            }
        }
        if mask & CFM_COLOR != 0 {
            self.effects = (self.effects & !CFE_AUTOCOLOR) | (o.effects & CFE_AUTOCOLOR);
            self.color = o.color & 0xff_ffff;
        }
        if mask & CFM_BACKCOLOR != 0 {
            self.effects = (self.effects & !CFE_AUTOBACKCOLOR) | (o.effects & CFE_AUTOBACKCOLOR);
            self.back = o.back & 0xff_ffff;
        }
        if mask & CFM_SIZE != 0 && o.height > 0 {
            self.height = o.height;
        }
        if mask & CFM_OFFSET != 0 {
            self.offset = o.offset;
        }
        if mask & CFM_CHARSET != 0 {
            self.charset = o.charset;
        }
        if mask & CFM_FACE != 0 && !o.face.is_empty() {
            self.face = o.face.clone();
            self.pitch = o.pitch;
        }
        if mask & CFM_UNDERLINETYPE != 0 {
            self.underline_type = o.underline_type;
            if o.underline_type != 0 {
                self.effects |= CFE_UNDERLINE;
            }
        }
    }
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct ParaFmt {
    pub numbering: u16,
    /// The first line's indent (twips).
    pub start: i32,
    pub right: i32,
    /// The other lines' indent, from the first line's.
    pub offset: i32,
    pub align: u16,
    pub tabs: Vec<i32>,
    pub before: i32,
    pub after: i32,
    pub line_spacing: i32,
    pub rule: u8,
}

impl Default for ParaFmt {
    fn default() -> ParaFmt {
        ParaFmt { numbering: 0, start: 0, right: 0, offset: 0, align: PFA_LEFT, tabs: Vec::new(), before: 0, after: 0, line_spacing: 0, rule: 0 }
    }
}

impl ParaFmt {
    pub fn agree(&self, o: &ParaFmt) -> u32 {
        let mut m = PFM_ALL2;
        for (a, b, bit) in [
            (self.start, o.start, PFM_STARTINDENT),
            (self.right, o.right, PFM_RIGHTINDENT),
            (self.offset, o.offset, PFM_OFFSET),
            (self.align as i32, o.align as i32, PFM_ALIGNMENT),
            (self.numbering as i32, o.numbering as i32, PFM_NUMBERING),
            (self.before, o.before, PFM_SPACEBEFORE),
            (self.after, o.after, PFM_SPACEAFTER),
            (self.line_spacing, o.line_spacing, PFM_LINESPACING),
        ] {
            if a != b {
                m &= !bit;
            }
        }
        if self.tabs != o.tabs {
            m &= !PFM_TABSTOPS;
        }
        m
    }

    pub fn apply(&mut self, o: &ParaFmt, mask: u32) {
        if mask & PFM_STARTINDENT != 0 {
            self.start = o.start;
        }
        if mask & PFM_OFFSETINDENT != 0 {
            self.start += o.start;
        }
        if mask & PFM_RIGHTINDENT != 0 {
            self.right = o.right;
        }
        if mask & PFM_OFFSET != 0 {
            self.offset = o.offset;
        }
        if mask & PFM_ALIGNMENT != 0 && (1..=4).contains(&o.align) {
            self.align = o.align;
        }
        if mask & PFM_TABSTOPS != 0 {
            self.tabs = o.tabs.clone();
        }
        if mask & PFM_NUMBERING != 0 {
            self.numbering = o.numbering;
        }
        if mask & PFM_SPACEBEFORE != 0 {
            self.before = o.before;
        }
        if mask & PFM_SPACEAFTER != 0 {
            self.after = o.after;
        }
        if mask & PFM_LINESPACING != 0 {
            self.line_spacing = o.line_spacing;
            self.rule = o.rule;
        }
    }
}

#[derive(Clone, Default)]
pub struct Doc {
    pub text: Vec<u16>,
    pub cf: Vec<u16>,
    /// The paragraph format of each mark (others: unused, kept 0).
    pub pf: Vec<u16>,
    pub end_pf: u16,
    /// The last paragraph's (invisible) mark's character format: what an
    /// empty document types with.
    pub end_cf: u16,
    pub cfs: Vec<CharFmt>,
    pub pfs: Vec<ParaFmt>,
}

impl Doc {
    pub fn new(cf: CharFmt, pf: ParaFmt) -> Doc {
        Doc { cfs: alloc::vec![cf], pfs: alloc::vec![pf], ..Doc::default() }
    }

    pub fn len(&self) -> usize {
        self.text.len()
    }

    pub fn cf_id(&mut self, f: &CharFmt) -> u16 {
        if let Some(i) = self.cfs.iter().position(|c| c == f) {
            return i as u16;
        }
        self.cfs.push(f.clone());
        (self.cfs.len() - 1) as u16
    }

    pub fn pf_id(&mut self, f: &ParaFmt) -> u16 {
        if let Some(i) = self.pfs.iter().position(|c| c == f) {
            return i as u16;
        }
        self.pfs.push(f.clone());
        (self.pfs.len() - 1) as u16
    }

    /// The start of the paragraph holding position i.
    pub fn para_start(&self, i: usize) -> usize {
        let i = i.min(self.len());
        self.text[..i].iter().rposition(|&c| c == CR).map_or(0, |p| p + 1)
    }

    /// The mark ending the paragraph holding position i (len() for the
    /// last paragraph).
    pub fn para_end(&self, i: usize) -> usize {
        let i = i.min(self.len());
        self.text[i..].iter().position(|&c| c == CR).map_or(self.len(), |p| i + p)
    }

    /// The paragraph format of the paragraph holding position i.
    pub fn pf_at(&self, i: usize) -> u16 {
        let e = self.para_end(i);
        if e < self.len() { self.pf[e] } else { self.end_pf }
    }

    pub fn set_pf_of_para(&mut self, i: usize, id: u16) {
        let e = self.para_end(i);
        if e < self.len() {
            self.pf[e] = id;
        } else {
            self.end_pf = id;
        }
    }

    /// The character format for text typed at i: the character before's,
    /// else the one after's (at a paragraph's start), else the end's.
    pub fn cf_for_insert(&self, i: usize) -> u16 {
        if i > 0 && i <= self.len() && self.text[i - 1] != CR {
            return self.cf[i - 1];
        }
        if i < self.len() {
            return self.cf[i];
        }
        if i > 0 && i <= self.len() {
            return self.cf[i - 1];
        }
        self.end_cf
    }

    /// Insert text at i, all in one character format; new marks take
    /// the paragraph format of the paragraph they split.
    pub fn insert(&mut self, i: usize, s: &[u16], cf: u16) {
        let pf = self.pf_at(i);
        let i = i.min(self.len());
        self.text.splice(i..i, s.iter().copied());
        self.cf.splice(i..i, core::iter::repeat_n(cf, s.len()));
        self.pf.splice(i..i, s.iter().map(|&c| if c == CR { pf } else { 0 }));
    }

    /// Insert another document's text and formats at i. The paragraph
    /// split keeps its format after the inserted text's last mark.
    pub fn insert_doc(&mut self, i: usize, o: &Doc) {
        let i = i.min(self.len());
        let cmap: Vec<u16> = o.cfs.iter().map(|f| self.cf_id(f)).collect();
        let pmap: Vec<u16> = o.pfs.iter().map(|f| self.pf_id(f)).collect();
        self.text.splice(i..i, o.text.iter().copied());
        self.cf.splice(i..i, o.cf.iter().map(|&c| cmap[c as usize]));
        self.pf.splice(i..i, o.text.iter().zip(&o.pf).map(|(&c, &p)| if c == CR { pmap[p as usize] } else { 0 }));
    }

    pub fn delete(&mut self, a: usize, b: usize) {
        let (a, b) = (a.min(self.len()), b.min(self.len()));
        if a >= b {
            return;
        }
        self.text.drain(a..b);
        self.cf.drain(a..b);
        self.pf.drain(a..b);
    }

    /// A copy of [a, b) as a document of its own (the formats copied as
    /// they are; the last paragraph's format is the one b is in).
    pub fn slice(&self, a: usize, b: usize) -> Doc {
        let (a, b) = (a.min(self.len()), b.min(self.len()));
        let mut d = Doc { cfs: self.cfs.clone(), pfs: self.pfs.clone(), end_pf: self.pf_at(b), end_cf: self.end_cf, ..Doc::default() };
        if a < b {
            d.text = self.text[a..b].to_vec();
            d.cf = self.cf[a..b].to_vec();
            d.pf = self.pf[a..b].to_vec();
            d.end_cf = self.cf[b - 1];
        }
        d
    }


    /// Change the character format of [a, b): `mask` from `f`.
    pub fn format_chars(&mut self, a: usize, b: usize, f: &CharFmt, mask: u32) {
        let mut cache: Vec<(u16, u16)> = Vec::new();
        for i in a..b.min(self.len()) {
            let old = self.cf[i];
            let new = match cache.iter().find(|c| c.0 == old) {
                Some(c) => c.1,
                None => {
                    let mut n = self.cfs[old as usize].clone();
                    n.apply(f, mask);
                    let id = self.cf_id(&n);
                    cache.push((old, id));
                    id
                }
            };
            self.cf[i] = new;
        }
    }

    /// Change the paragraph format of the paragraphs [a, b) touches.
    pub fn format_paras(&mut self, a: usize, b: usize, f: &ParaFmt, mask: u32) {
        let mut i = self.para_start(a);
        loop {
            let e = self.para_end(i);
            let mut n = self.pfs[self.pf_at(i) as usize].clone();
            n.apply(f, mask);
            let id = self.pf_id(&n);
            self.set_pf_of_para(i, id);
            if e >= self.len() || e + 1 >= b.max(a + 1) {
                break;
            }
            i = e + 1;
        }
    }
}
