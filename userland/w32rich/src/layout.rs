//! Fonts, lines and drawing. A device (the screen, or EM_FORMATRANGE's
//! printer DC) has its own fonts: each character format's font made for
//! the device's resolution, with its characters' widths kept here, so
//! laying text out is arithmetic. Lines break at spaces (word wrap) or
//! at paragraph marks; indents, alignment, tabs, bullets and the
//! paragraphs' spacing are applied here.

use alloc::collections::BTreeMap;
use alloc::vec::Vec;

use crate::doc::*;
use crate::win::*;

pub struct Font {
    pub hfont: u32,
    w: [i32; 128],
    more: BTreeMap<u16, i32>,
    pub ascent: i32,
    pub descent: i32,
    /// Pels the baseline is raised (superscript) or lowered.
    pub rise: i32,
}

/// A device's fonts, by character format.
pub struct Fonts {
    pub dpix: i32,
    pub dpiy: i32,
    list: Vec<Option<Font>>,
}

pub fn twips(t: i32, dpi: i32) -> i32 {
    ((t as i64 * dpi as i64 + if t >= 0 { 720 } else { -720 }) / 1440) as i32
}

impl Fonts {
    pub fn new(dpix: i32, dpiy: i32) -> Fonts {
        Fonts { dpix, dpiy, list: Vec::new() }
    }

    pub fn clear(&mut self) {
        for f in self.list.drain(..).flatten() {
            unsafe { DeleteObject(f.hfont) };
        }
    }

    pub fn get(&mut self, hdc: u32, doc: &Doc, id: u16) -> &mut Font {
        let i = id as usize;
        if self.list.len() <= i {
            self.list.resize_with(i + 1, || None);
        }
        if self.list[i].is_none() {
            let f = make_font(hdc, &doc.cfs[i], self.dpiy);
            self.list[i] = Some(f);
        }
        self.list[i].as_mut().unwrap()
    }

    /// A character's width in a format's font.
    pub fn width(&mut self, hdc: u32, doc: &Doc, id: u16, c: u16) -> i32 {
        if doc.cfs[id as usize].effects & CFE_HIDDEN != 0 {
            return 0;
        }
        let f = self.get(hdc, doc, id);
        if c < 128 {
            return f.w[c as usize];
        }
        if let Some(&w) = f.more.get(&c) {
            return w;
        }
        let old = unsafe { SelectObject(hdc, f.hfont) };
        let mut sz = [0i32; 2];
        unsafe {
            GetTextExtentPoint32W(hdc, &c, 1, &mut sz);
            SelectObject(hdc, old);
        }
        f.more.insert(c, sz[0]);
        sz[0]
    }
}

impl Drop for Fonts {
    fn drop(&mut self) {
        self.clear();
    }
}

fn make_font(hdc: u32, f: &CharFmt, dpi: i32) -> Font {
    let mut lf = [0u8; 92];
    let mut h = f.height.max(20);
    let mut rise = twips(f.offset, dpi);
    if f.effects & (CFE_SUPERSCRIPT | CFE_SUBSCRIPT) != 0 {
        rise += if f.effects & CFE_SUPERSCRIPT != 0 { twips(h / 3, dpi) } else { -twips(h / 5, dpi) };
        h = h * 2 / 3;
    }
    let px = twips(h, dpi).max(1);
    lf[0..4].copy_from_slice(&(-px).to_le_bytes());
    let weight: i32 = if f.bold() { (f.weight as i32).max(700) } else { (f.weight as i32).clamp(100, 599) };
    lf[16..20].copy_from_slice(&weight.to_le_bytes());
    lf[20] = (f.effects & CFE_ITALIC != 0) as u8;
    lf[21] = (f.effects & (CFE_UNDERLINE | CFE_LINK) != 0) as u8;
    lf[22] = (f.effects & CFE_STRIKEOUT != 0) as u8;
    lf[23] = f.charset;
    lf[27] = f.pitch;
    for (i, &c) in f.face.iter().take(31).enumerate() {
        lf[28 + 2 * i..30 + 2 * i].copy_from_slice(&c.to_le_bytes());
    }
    let hfont = unsafe { CreateFontIndirectW(lf.as_ptr()) };
    let old = unsafe { SelectObject(hdc, hfont) };
    let mut w = [0i32; 128];
    let mut tm = [0u8; 60];
    unsafe {
        GetCharWidth32W(hdc, 0, 127, w.as_mut_ptr());
        GetTextMetricsW(hdc, &mut tm);
        SelectObject(hdc, old);
    }
    let rd = |o: usize| i32::from_le_bytes(tm[o..o + 4].try_into().unwrap());
    let (mut ascent, mut descent) = (rd(4), rd(8));
    if ascent + descent <= 0 {
        ascent = px * 4 / 5;
        descent = px - ascent;
    }
    Font { hfont, w, more: BTreeMap::new(), ascent, descent, rise }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Line {
    /// The first character and the one after the last (a mark ending the
    /// line is in it).
    pub start: usize,
    pub end: usize,
    /// The characters drawn end here (before the mark or line break).
    pub text_end: usize,
    /// Top, from the document's top, and height.
    pub y: i32,
    pub h: i32,
    pub ascent: i32,
    /// The x of the line's first character, from the format rectangle's
    /// left.
    pub x: i32,
    pub w: i32,
    /// The first line of its paragraph.
    pub first: bool,
    /// A bulleted paragraph's first line: the bullet is drawn at `bx`.
    pub bullet: bool,
    pub bx: i32,
}

impl Line {
    /// Whether the line ends in a paragraph mark or a line break.
    pub fn hard_end(&self) -> bool {
        self.text_end < self.end
    }
}

/// How lines are laid out.
pub struct Frame {
    /// The width text wraps at (pels), if it wraps.
    pub wrap: Option<i32>,
}

/// The x of the next tab stop after x (pels, from the frame's left).
fn next_tab(pf: &ParaFmt, x: i32, dpi: i32) -> i32 {
    for &t in &pf.tabs {
        let t = twips(t & 0x00ff_ffff, dpi);
        if t > x {
            return t;
        }
    }
    let step = twips(720, dpi).max(1);
    (x / step + 1) * step
}

/// The indents of a paragraph's first and other lines (pels).
fn indents(pf: &ParaFmt, f: &Fonts) -> (i32, i32) {
    let first = twips(pf.start, f.dpix).max(0);
    let mut rest = twips(pf.start + pf.offset, f.dpix).max(0);
    if pf.numbering == PFN_BULLET {
        // The bullet at the first line's indent, text from the offset
        // (at least a quarter inch along).
        rest = rest.max(first + twips(360, f.dpix));
        return (rest, rest);
    }
    (first, rest)
}

/// Lay out lines from position `from` until the end, or until a line
/// would end below `max_y` (pels; EM_FORMATRANGE's page).
pub fn layout(doc: &Doc, fonts: &mut Fonts, hdc: u32, from: usize, frame: &Frame, max_y: Option<i32>) -> Vec<Line> {
    let mut lines = Vec::new();
    let mut y = 0;
    let n = doc.len();
    let mut i = from.min(n);
    loop {
        let ps = doc.para_start(i);
        let pe = doc.para_end(i);
        let pf = &doc.pfs[doc.pf_at(i) as usize];
        let (ind_first, ind_rest) = indents(pf, fonts);
        let right = twips(pf.right, fonts.dpix).max(0);
        let mut first = i == ps;
        if first {
            y += twips(pf.before, fonts.dpiy).max(0);
        }
        loop {
            let indent = if first { ind_first } else { ind_rest };
            let avail = frame.wrap.map(|w| (w - right).max(indent + 1));
            // Find the line's end.
            let mut x = indent;
            let mut j = i;
            let mut brk: Option<usize> = None;
            let text_end;
            let end;
            loop {
                if j >= pe {
                    text_end = j;
                    end = if pe < n { pe + 1 } else { pe };
                    break;
                }
                let c = doc.text[j];
                if c == VT {
                    text_end = j;
                    end = j + 1;
                    break;
                }
                let w = if c == 9 { next_tab(pf, x, fonts.dpix) - x } else { fonts.width(hdc, doc, doc.cf[j], c) };
                if let Some(a) = avail
                    && x + w > a
                    && j > i
                    && c != b' ' as u16
                {
                    // Break after the last space; spaces hang past the edge.
                    if let Some(b) = brk {
                        j = b;
                    }
                    text_end = j;
                    end = j;
                    break;
                }
                x += w;
                j += 1;
                if c == b' ' as u16 || c == 9 || c == b'-' as u16 {
                    brk = Some(j);
                }
            }
            // A line taking the whole rest of the paragraph but for spaces
            // hanging: fine. Measure it and its height.
            let mut asc = 0;
            let mut desc = 0;
            let mut w = indent;
            let mut wlast = indent;
            for k in i..text_end {
                let c = doc.text[k];
                let id = doc.cf[k];
                let cw = if c == 9 { next_tab(pf, w, fonts.dpix) - w } else { fonts.width(hdc, doc, id, c) };
                w += cw;
                if c != b' ' as u16 {
                    wlast = w;
                }
                let f = fonts.get(hdc, doc, id);
                asc = asc.max(f.ascent + f.rise.max(0));
                desc = desc.max(f.descent - f.rise.min(0));
            }
            if asc + desc == 0 {
                // An empty line: its mark's font.
                let id = if text_end < n { doc.cf[text_end] } else if n > 0 && text_end > 0 { doc.cf[text_end - 1] } else { doc.end_cf };
                let f = fonts.get(hdc, doc, id);
                asc = f.ascent;
                desc = f.descent;
            }
            let mut h = asc + desc;
            match pf.rule {
                1 => h = h * 3 / 2,
                2 => h *= 2,
                3 => h = h.max(twips(pf.line_spacing, fonts.dpiy)),
                4 => h = twips(pf.line_spacing.abs(), fonts.dpiy).max(1),
                5 => h = h * pf.line_spacing.max(1) / 20,
                _ => {}
            }
            let content = wlast - indent;
            let shift = match (pf.align, avail) {
                (PFA_RIGHT, Some(a)) => (a - indent - content).max(0),
                (PFA_CENTER, Some(a)) => ((a - indent - content) / 2).max(0),
                _ => 0,
            };
            let last_of_para = end > pe || text_end >= pe;
            lines.push(Line {
                start: i,
                end,
                text_end,
                y,
                h,
                ascent: asc + (h - asc - desc).max(0),
                x: indent + shift,
                w: content,
                first,
                bullet: first && pf.numbering == PFN_BULLET,
                bx: twips(pf.start, fonts.dpix).max(0),
            });
            y += h;
            if last_of_para {
                y += twips(pf.after, fonts.dpiy).max(0);
            }
            if let Some(m) = max_y
                && y > m
                && lines.len() > 1
            {
                lines.pop();
                return lines;
            }
            i = end;
            first = false;
            if end > pe || (end >= n && text_end >= pe) {
                break;
            }
        }
        if i >= n {
            // The document ends in a mark: one more, empty, line.
            if n > 0 && doc.text[n - 1] == CR && lines.last().is_some_and(|l| l.end == n && l.text_end < n) {
                let pf = &doc.pfs[doc.end_pf as usize];
                let (ind, _) = indents(pf, fonts);
                let f = fonts.get(hdc, doc, doc.cf[n - 1]);
                let (a, d) = (f.ascent, f.descent);
                y += twips(pf.before, fonts.dpiy).max(0);
                let x = match pf.align {
                    PFA_RIGHT => frame.wrap.map_or(ind, |w| (w - twips(pf.right, fonts.dpix)).max(ind)),
                    PFA_CENTER => frame.wrap.map_or(ind, |w| (ind + w - twips(pf.right, fonts.dpix)) / 2),
                    _ => ind,
                };
                if max_y.is_none_or(|m| y + a + d <= m) {
                    lines.push(Line { start: n, end: n, text_end: n, y, h: a + d, ascent: a, x, w: 0, first: true, bullet: pf.numbering == PFN_BULLET, bx: twips(pf.start, fonts.dpix).max(0) });
                }
            }
            break;
        }
    }
    if lines.is_empty() {
        let pf = &doc.pfs[doc.end_pf as usize];
        let (ind, _) = indents(pf, fonts);
        let f = fonts.get(hdc, doc, doc.end_cf);
        lines.push(Line { start: 0, end: 0, text_end: 0, y: 0, h: f.ascent + f.descent, ascent: f.ascent, x: ind, w: 0, first: true, bullet: pf.numbering == PFN_BULLET, bx: twips(pf.start, fonts.dpix).max(0) });
    }
    lines
}

/// The x of each character boundary of a line: xs[k] is where character
/// line.start + k begins (k up to text_end - start).
pub fn line_xs(doc: &Doc, fonts: &mut Fonts, hdc: u32, l: &Line) -> Vec<i32> {
    let pf = &doc.pfs[doc.pf_at(l.start) as usize];
    let (ind_first, ind_rest) = indents(pf, fonts);
    let indent = if l.first { ind_first } else { ind_rest };
    let shift = l.x - indent;
    let mut xs = Vec::with_capacity(l.text_end - l.start + 1);
    let mut x = indent;
    xs.push(x + shift);
    for k in l.start..l.text_end {
        let c = doc.text[k];
        x += if c == 9 { next_tab(pf, x, fonts.dpix) - x } else { fonts.width(hdc, doc, doc.cf[k], c) };
        xs.push(x + shift);
    }
    xs
}

/// How to draw: the selection and colours.
pub struct Look {
    pub sel: (usize, usize),
    pub show_sel: bool,
    pub text: u32,
    pub hilite: u32,
    pub hilite_text: u32,
}

/// Draw lines on a DC, the frame's left at `ox` and the document's top
/// at `oy`, only those crossing [clip_t, clip_b).
#[allow(clippy::too_many_arguments)]
pub fn draw(doc: &Doc, fonts: &mut Fonts, hdc: u32, lines: &[Line], ox: i32, oy: i32, clip_t: i32, clip_b: i32, look: &Look) {
    unsafe { SetBkMode(hdc, 1) }; // TRANSPARENT
    let (s0, s1) = look.sel;
    let sel = |k: usize| look.show_sel && s0 < s1 && k >= s0 && k < s1;
    for l in lines {
        let top = oy + l.y;
        if top + l.h <= clip_t || top >= clip_b {
            continue;
        }
        let base = top + l.ascent;
        let xs = line_xs(doc, fonts, hdc, l);
        if l.bullet {
            let id = if l.start < doc.len() { doc.cf[l.start] } else { doc.end_cf };
            let f = fonts.get(hdc, doc, id);
            let d = ((f.ascent + f.descent) / 4).max(3);
            let cx = ox + l.bx + d;
            let cy = base - f.ascent / 3;
            let col = color_of(&doc.cfs[id as usize], look.text);
            fill(hdc, &Rect::new(cx - d / 2, cy - d / 2, cx - d / 2 + d, cy - d / 2 + d), col);
        }
        let mut k = l.start;
        while k < l.text_end {
            let id = doc.cf[k];
            let s = sel(k);
            let tab = doc.text[k] == 9;
            let mut e = k + 1;
            while e < l.text_end && doc.cf[e] == id && sel(e) == s && !tab && doc.text[e] != 9 {
                e += 1;
            }
            let x0 = ox + xs[k - l.start];
            let x1 = ox + xs[e - l.start];
            let cf = &doc.cfs[id as usize];
            if s {
                fill(hdc, &Rect::new(x0, top, x1, top + l.h), look.hilite);
            } else if cf.effects & CFE_AUTOBACKCOLOR == 0 {
                fill(hdc, &Rect::new(x0, top, x1, top + l.h), cf.back);
            }
            if !tab && cf.effects & CFE_HIDDEN == 0 {
                let col = if s { look.hilite_text } else { color_of(cf, look.text) };
                let f = fonts.get(hdc, doc, id);
                let (hf, fa, rise) = (f.hfont, f.ascent, f.rise);
                let old = unsafe { SelectObject(hdc, hf) };
                unsafe {
                    SetTextColor(hdc, col);
                    TextOutW(hdc, x0, base - fa - rise, doc.text[k..e].as_ptr(), (e - k) as i32);
                    SelectObject(hdc, old);
                }
                if cf.effects & CFE_STRIKEOUT != 0 {
                    // (rs2's GDI fonts have no strike-out: a line through.)
                    let t = (fa / 14).max(1);
                    let y = base - rise - fa * 3 / 10;
                    fill(hdc, &Rect::new(x0, y, x1, y + t), col);
                }
            }
            k = e;
        }
        // A selected mark shows as a space's width.
        if l.hard_end() && sel(l.text_end) {
            let x0 = ox + xs[xs.len() - 1];
            let w = fonts.width(hdc, doc, doc.cf[l.text_end], b' ' as u16).max(2);
            fill(hdc, &Rect::new(x0, top, x0 + w, top + l.h), look.hilite);
        }
    }
}

fn color_of(cf: &CharFmt, auto: u32) -> u32 {
    if cf.effects & CFE_LINK != 0 && cf.effects & CFE_AUTOCOLOR != 0 {
        return 0x00ff_0000; // blue
    }
    if cf.effects & CFE_AUTOCOLOR != 0 { auto } else { cf.color }
}

pub fn fill(hdc: u32, r: &Rect, c: u32) {
    let b = unsafe { CreateSolidBrush(c) };
    unsafe {
        FillRect(hdc, r, b);
        DeleteObject(b);
    }
}
