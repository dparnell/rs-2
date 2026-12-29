//! USP10 (Uniscribe), hosted in W32USER beside the GDI it draws with:
//! one glyph per character, left to right. rs2's GDI shapes nothing (no
//! Arabic forms, no reordering, no combining marks), so ScriptItemize
//! only divides a string into letters, digits and control characters,
//! and the rest measures and draws by glyph index or by character.

use alloc::boxed::Box;
use alloc::vec;
use alloc::vec::Vec;

use crate::gdi32::{ExtTextOutW, GetTextExtentExPointW, GetTextMetricsW, SetBkColor, SetBkMode, SetTextColor};
use crate::glyph::{GetCharABCWidthsI, GetGlyphIndicesW, GetTextExtentExPointI};
use crate::user32::GetSysColor;
use crate::{rd32, wr32};

const E_INVALIDARG: u32 = 0x8007_0057;
const E_OUTOFMEMORY: u32 = 0x8007_000e;
const E_PENDING: u32 = 0x8000_000a;

const ETO_OPAQUE: u32 = 2;
const ETO_CLIPPED: u32 = 4;
const ETO_GLYPH_INDEX: u32 = 0x10;
const ETO_PDY: u32 = 0x2000;

// SCRIPT_ANALYSIS's eScript numbers (indexes of ScriptGetProperties).
const TEXT: u16 = 1;
const DIGITS: u16 = 2;
const CONTROL: u16 = 3;
const NO_GLYPH_INDEX: u16 = 0x8000;

fn rd16(p: usize, i: u32) -> u16 {
    unsafe { ((p + (i * 2) as usize) as *const u16).read_unaligned() }
}

fn wr16(p: usize, i: u32, v: u16) {
    unsafe { ((p + (i * 2) as usize) as *mut u16).write_unaligned(v) }
}

fn kind(c: u16) -> u16 {
    match c {
        0..=0x1f | 0x7f..=0x9f | 0x200b..=0x200f | 0x2028..=0x202e => CONTROL,
        0x30..=0x39 => DIGITS,
        _ => TEXT,
    }
}

fn space(c: u16) -> bool {
    matches!(c, 9..=13 | 0x20 | 0x1680 | 0x2000..=0x200a | 0x2028 | 0x2029 | 0x205f | 0x3000)
}

/// Han, kana and the like: a line may be broken beside each.
fn ideograph(c: u16) -> bool {
    matches!(c, 0x2e80..=0x9fff | 0xac00..=0xd7a3 | 0xf900..=0xfaff | 0xff00..=0xffef)
}

fn trailing_surrogate(c: u16) -> bool {
    (0xdc00..0xe000).contains(&c)
}

fn word(c: u16) -> bool {
    c == 0x5f || char::from_u32(c as u32).is_none_or(|c| c.is_alphanumeric())
}

/// A string's SCRIPT_LOGATTRs: soft break 1, white space 2, a caret may
/// stop here 4, a word starts here 8.
fn attrs(s: &[u16]) -> Vec<u8> {
    let mut v = Vec::with_capacity(s.len());
    for (i, &c) in s.iter().enumerate() {
        let before = if i == 0 { 0x20 } else { s[i - 1] };
        let mut a = 0;
        if space(c) {
            a |= 2;
        }
        if !trailing_surrogate(c) {
            a |= 4;
            if i > 0 && !space(c) && (space(before) || ideograph(c) || ideograph(before) || before == 0x2d) {
                a |= 1;
            }
            if !space(c) && (space(before) || word(c) != word(before) || ideograph(c)) {
                a |= 8;
            }
        }
        v.push(a);
    }
    v
}

/// The runs of one kind, as (first, kind).
fn itemize(s: &[u16]) -> Vec<(usize, u16)> {
    let mut v: Vec<(usize, u16)> = Vec::new();
    for (i, &c) in s.iter().enumerate() {
        let k = kind(c);
        if v.last().is_none_or(|l| l.1 != k) {
            v.push((i, k));
        }
    }
    v
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn ScriptItemize(s: usize, n: i32, max: i32, _control: usize, _state: usize, items: usize, count: usize) -> u32 {
    if s == 0 || n <= 0 || max < 2 || items == 0 {
        return E_INVALIDARG;
    }
    let v = itemize(unsafe { core::slice::from_raw_parts(s as *const u16, n as usize) });
    if v.len() + 1 > max as usize {
        return E_OUTOFMEMORY;
    }
    for (i, &(at, k)) in v.iter().chain(core::iter::once(&(n as usize, 0))).enumerate() {
        wr32(items, (i as u32 * 8) as usize, at as u32);
        wr32(items, (i as u32 * 8 + 4) as usize, k as u32);
    }
    if count != 0 {
        wr32(count, 0, v.len() as u32);
    }
    0
}

/// ScriptLayout: the order of runs from their embedding levels (the
/// Unicode bidirectional algorithm's rule L2).
#[unsafe(no_mangle)]
pub extern "stdcall" fn ScriptLayout(n: i32, levels: usize, v2l: usize, l2v: usize) -> u32 {
    if n <= 0 || levels == 0 || (v2l == 0 && l2v == 0) {
        return E_INVALIDARG;
    }
    let lv = unsafe { core::slice::from_raw_parts(levels as *const u8, n as usize) };
    let mut order: Vec<usize> = (0..n as usize).collect();
    for level in (1..=lv.iter().copied().max().unwrap_or(0)).rev() {
        let mut i = 0;
        while i < order.len() {
            let end = i + order[i..].iter().take_while(|&&k| lv[k] >= level).count();
            order[i..end].reverse();
            i = end + 1;
        }
    }
    for (v, &l) in order.iter().enumerate() {
        if v2l != 0 {
            wr32(v2l, (v as u32 * 4) as usize, l as u32);
        }
        if l2v != 0 {
            wr32(l2v, (l as u32 * 4) as usize, v as u32);
        }
    }
    0
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn ScriptShape(hdc: u32, _cache: usize, s: usize, n: i32, max: i32, sa: usize, glyphs: usize, clusters: usize, vis: usize, count: usize) -> u32 {
    if s == 0 || n <= 0 || glyphs == 0 || vis == 0 || count == 0 {
        return E_INVALIDARG;
    }
    if n > max {
        return E_OUTOFMEMORY;
    }
    let raw = sa != 0 && rd16(sa, 0) & NO_GLYPH_INDEX != 0;
    if !raw {
        if hdc == 0 {
            return E_PENDING;
        }
        if GetGlyphIndicesW(hdc, s, n, glyphs, 0) == u32::MAX {
            return E_PENDING;
        }
    }
    for i in 0..n as u32 {
        let c = rd16(s, i);
        if raw {
            wr16(glyphs, i, c);
        }
        if clusters != 0 {
            wr16(clusters, i, i as u16);
        }
        // SCRIPT_VISATTR: uJustification (a blank, a character),
        // fClusterStart, fZeroWidth.
        let just = if c == 0x20 { 4 } else { 2 };
        wr16(vis, i, just | 0x10 | if kind(c) == CONTROL { 0x40 } else { 0 });
    }
    wr32(count, 0, n as u32);
    0
}

/// The widths of `n` characters, or glyphs.
fn widths(hdc: u32, p: usize, n: u32, glyphs: bool) -> Vec<i32> {
    if n == 0 {
        return Vec::new();
    }
    let (mut dx, mut size) = (vec![0i32; n as usize], [0u32; 2]);
    let (d, z) = (dx.as_mut_ptr() as usize, size.as_mut_ptr() as usize);
    if glyphs {
        GetTextExtentExPointI(hdc, p, n as i32, 0, 0, d, z);
    } else {
        GetTextExtentExPointW(hdc, p, n as i32, 0, 0, d, z);
    }
    for i in (1..dx.len()).rev() {
        dx[i] -= dx[i - 1];
    }
    dx
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn ScriptPlace(hdc: u32, _cache: usize, glyphs: usize, n: i32, vis: usize, sa: usize, advance: usize, offsets: usize, abc: usize) -> u32 {
    if glyphs == 0 || n < 0 || advance == 0 {
        return E_INVALIDARG;
    }
    if hdc == 0 {
        return E_PENDING;
    }
    let raw = sa != 0 && rd16(sa, 0) & NO_GLYPH_INDEX != 0;
    let mut sum = 0;
    for (i, w) in widths(hdc, glyphs, n as u32, !raw).into_iter().enumerate() {
        let w = if vis != 0 && rd16(vis, i as u32) & 0x40 != 0 { 0 } else { w };
        wr32(advance, (i as u32 * 4) as usize, w as u32);
        if offsets != 0 {
            wr32(offsets, (i as u32 * 8) as usize, 0);
            wr32(offsets, (i as u32 * 8 + 4) as usize, 0);
        }
        sum += w;
    }
    if abc != 0 {
        wr32(abc, 0, 0);
        wr32(abc, 4, sum as u32);
        wr32(abc, 8, 0);
    }
    0
}

#[unsafe(no_mangle)]
#[allow(clippy::too_many_arguments)]
pub extern "stdcall" fn ScriptTextOut(hdc: u32, _cache: usize, x: i32, y: i32, opts: u32, rect: usize, sa: usize, _res: usize, _nres: i32, glyphs: usize, n: i32, advance: usize, justify: usize, offsets: usize) -> u32 {
    if hdc == 0 || glyphs == 0 || n < 0 {
        return E_INVALIDARG;
    }
    let raw = sa != 0 && rd16(sa, 0) & NO_GLYPH_INDEX != 0;
    let dx = if justify != 0 { justify } else { advance };
    let mut opts = opts & (ETO_OPAQUE | ETO_CLIPPED) | if raw { 0 } else { ETO_GLYPH_INDEX };
    let moved = offsets != 0 && (0..n as u32 * 2).any(|i| rd32(offsets, (i * 4) as usize) != 0);
    if moved && dx != 0 {
        // Each glyph where its GOFFSET puts it.
        let mut at = x;
        for i in 0..n as u32 {
            let (du, dv) = (rd32(offsets, (i * 8) as usize) as i32, rd32(offsets, (i * 8 + 4) as usize) as i32);
            ExtTextOutW(hdc, at + du, y - dv, opts, rect, glyphs + (i * 2) as usize, 1, 0);
            opts &= !ETO_OPAQUE;
            at += rd32(dx, (i * 4) as usize) as i32;
        }
        return 0;
    }
    if ExtTextOutW(hdc, x, y, opts & !ETO_PDY, rect, glyphs, n as u32, dx) == 0 { 0x8000_4005 } else { 0 }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn ScriptJustify(vis: usize, advance: usize, n: i32, extra: i32, _kashida: i32, out: usize) -> u32 {
    if vis == 0 || advance == 0 || out == 0 || n <= 0 {
        return E_INVALIDARG;
    }
    // Between words if there are any, else between characters.
    let blank = |i: u32| rd16(vis, i) & 15 == 4;
    let blanks = (0..n as u32 - 1).filter(|&i| blank(i)).count() as i32;
    let places = if blanks > 0 { blanks } else { n - 1 };
    let (mut left, mut k) = (extra, places);
    for i in 0..n as u32 {
        let mut w = rd32(advance, (i * 4) as usize) as i32;
        if k > 0 && (blanks == 0 || blank(i)) {
            let d = left / k;
            (w, left, k) = ((w + d).max(0), left - d, k - 1);
        }
        wr32(out, (i * 4) as usize, w as u32);
    }
    0
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn ScriptBreak(s: usize, n: i32, _sa: usize, out: usize) -> u32 {
    if s == 0 || out == 0 || n <= 0 {
        return E_INVALIDARG;
    }
    let a = attrs(unsafe { core::slice::from_raw_parts(s as *const u16, n as usize) });
    unsafe { core::ptr::copy_nonoverlapping(a.as_ptr(), out as *mut u8, a.len()) };
    0
}

/// The x of a character's edge: glyph i is character i.
fn cp_to_x(cp: i32, trailing: bool, n: i32, w: impl Fn(u32) -> i32) -> i32 {
    let end = (cp + trailing as i32).clamp(0, n);
    (0..end as u32).map(w).sum()
}

/// The character at an x and the number of characters from its leading
/// edge to the nearer one.
fn x_to_cp(x: i32, n: i32, w: impl Fn(u32) -> i32) -> (i32, i32) {
    if x < 0 {
        return (-1, 1);
    }
    let mut at = 0;
    for i in 0..n {
        let k = w(i as u32);
        if x < at + k {
            return (i, (x - at >= (k + 1) / 2) as i32);
        }
        at += k;
    }
    (n, 0)
}

#[unsafe(no_mangle)]
#[allow(clippy::too_many_arguments)]
pub extern "stdcall" fn ScriptCPtoX(cp: i32, trailing: i32, n: i32, _ng: i32, _clust: usize, _vis: usize, advance: usize, _sa: usize, x: usize) -> u32 {
    if advance == 0 || x == 0 {
        return E_INVALIDARG;
    }
    wr32(x, 0, cp_to_x(cp, trailing != 0, n, |i| rd32(advance, (i * 4) as usize) as i32) as u32);
    0
}

#[unsafe(no_mangle)]
#[allow(clippy::too_many_arguments)]
pub extern "stdcall" fn ScriptXtoCP(x: i32, n: i32, _ng: i32, _clust: usize, _vis: usize, advance: usize, _sa: usize, cp: usize, trailing: usize) -> u32 {
    if advance == 0 || cp == 0 || trailing == 0 {
        return E_INVALIDARG;
    }
    let (c, t) = x_to_cp(x, n, |i| rd32(advance, (i * 4) as usize) as i32);
    wr32(cp, 0, c as u32);
    wr32(trailing, 0, t as u32);
    0
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn ScriptGetLogicalWidths(_sa: usize, n: i32, _ng: i32, advance: usize, _clust: usize, _vis: usize, out: usize) -> u32 {
    if advance == 0 || out == 0 {
        return E_INVALIDARG;
    }
    for i in 0..n.max(0) as u32 {
        wr32(out, (i * 4) as usize, rd32(advance, (i * 4) as usize));
    }
    0
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn ScriptFreeCache(cache: usize) -> u32 {
    if cache == 0 {
        return E_INVALIDARG;
    }
    crate::wrw(cache, 0, 0);
    0
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn ScriptCacheGetHeight(hdc: u32, _cache: usize, h: usize) -> u32 {
    if h == 0 {
        return E_INVALIDARG;
    }
    if hdc == 0 {
        return E_PENDING;
    }
    let mut tm = [0u32; 15];
    GetTextMetricsW(hdc, tm.as_mut_ptr() as usize);
    wr32(h, 0, tm[0]);
    0
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn ScriptGetGlyphABCWidth(hdc: u32, _cache: usize, glyph: u32, abc: usize) -> u32 {
    if hdc == 0 {
        return E_PENDING;
    }
    if GetCharABCWidthsI(hdc, glyph & 0xffff, 1, 0, abc) == 0 { 0x8000_4005 } else { 0 }
}

/// The characters' glyphs, S_FALSE if the font lacks one (its glyph 0).
#[unsafe(no_mangle)]
pub extern "stdcall" fn ScriptGetCMap(hdc: u32, _cache: usize, s: usize, n: i32, _flags: u32, out: usize) -> u32 {
    if s == 0 || out == 0 || n <= 0 {
        return E_INVALIDARG;
    }
    if hdc == 0 || GetGlyphIndicesW(hdc, s, n, out, 1) == u32::MAX {
        return E_PENDING;
    }
    let mut r = 0;
    for i in 0..n as u32 {
        if rd16(out, i) == 0xffff {
            wr16(out, i, 0);
            r = 1;
        }
    }
    r
}

/// SCRIPT_FONTPROPERTIES: the blank, default and invalid glyphs, no
/// kashida.
#[unsafe(no_mangle)]
pub extern "stdcall" fn ScriptGetFontProperties(hdc: u32, _cache: usize, p: usize) -> u32 {
    if p == 0 || rd32(p, 0) != 16 {
        return E_INVALIDARG;
    }
    if hdc == 0 {
        return E_PENDING;
    }
    let (c, mut g) = ([0x20u16], [0u16]);
    GetGlyphIndicesW(hdc, c.as_ptr() as usize, 1, g.as_mut_ptr() as usize, 0);
    wr16(p, 2, g[0]);
    wr16(p, 3, 0);
    wr16(p, 4, 0);
    wr16(p, 5, 0xffff);
    wr32(p, 12, 0);
    0
}

/// SCRIPT_PROPERTIES of eScript 0 to 3: langid, fNumeric (bit 16),
/// bCharSet (from bit 20), fControl (28).
static PROPS: [[u32; 2]; 4] = [[0, 0], [9, 0], [9 | 1 << 16, 0], [1 << 28, 0]];
struct Ptrs([*const [u32; 2]; 4]);
unsafe impl Sync for Ptrs {}
static PROP_PTRS: Ptrs = Ptrs([&PROPS[0], &PROPS[1], &PROPS[2], &PROPS[3]]);

#[unsafe(no_mangle)]
pub extern "stdcall" fn ScriptGetProperties(p: usize, n: usize) -> u32 {
    if p != 0 {
        crate::wrw(p, 0, PROP_PTRS.0.as_ptr() as usize);
    }
    if n != 0 {
        wr32(n, 0, 4);
    }
    0
}

/// S_OK if the text needs Uniscribe (right to left or shaped letters),
/// else S_FALSE.
#[unsafe(no_mangle)]
pub extern "stdcall" fn ScriptIsComplex(s: usize, n: i32, flags: u32) -> u32 {
    if s == 0 {
        return E_INVALIDARG;
    }
    let complex = (0..n.max(0) as u32).any(|i| {
        let c = rd16(s, i);
        flags & 1 != 0 && matches!(c, 0x300..=0x36f | 0x590..=0x10ff | 0x1780..=0x18af | 0x200c..=0x200f | 0x202a..=0x202e | 0xfb1d..=0xfdff | 0xfe70..=0xfefe)
            || flags & 2 != 0 && (0x30..0x3a).contains(&c)
    });
    !complex as u32
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn ScriptRecordDigitSubstitution(_lcid: u32, p: usize) -> u32 {
    if p == 0 {
        return E_INVALIDARG;
    }
    // Latin digits (SCRIPT_DIGITSUBSTITUTE_NONE).
    wr32(p, 0, 9 << 16 | 9);
    wr32(p, 4, 1);
    wr32(p, 8, 0);
    0
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn ScriptApplyDigitSubstitution(_p: usize, control: usize, state: usize) -> u32 {
    if control != 0 {
        wr32(control, 0, 9);
    }
    if state != 0 {
        wr16(state, 0, 0);
    }
    0
}

// ---- ScriptString: a whole line ----

struct Line {
    hdc: u32,
    text: Vec<u16>,
    attrs: Vec<u8>,
    dx: Vec<i32>,
    /// How many fit (SSA_CLIP, SSA_FIT).
    fit: i32,
    size: [i32; 2],
}

/// A SCRIPT_STRING_ANALYSIS: given by value, but to ScriptStringFree.
fn line<'a>(p: usize) -> Option<&'a Line> {
    unsafe { (p as *const Line).as_ref() }
}

#[unsafe(no_mangle)]
#[allow(clippy::too_many_arguments)]
pub extern "stdcall" fn ScriptStringAnalyse(hdc: u32, s: usize, n: i32, _glyphs: i32, charset: i32, flags: u32, want: i32, _control: usize, _state: usize, dx: usize, tabs: usize, _class: usize, out: usize) -> u32 {
    const SSA_PASSWORD: u32 = 1;
    const SSA_TAB: u32 = 2;
    const SSA_CLIP: u32 = 4;
    const SSA_FIT: u32 = 8;
    if s == 0 || n <= 0 || out == 0 {
        return E_INVALIDARG;
    }
    if hdc == 0 {
        return E_PENDING;
    }
    let mut text: Vec<u16> = if charset == -1 {
        unsafe { core::slice::from_raw_parts(s as *const u16, n as usize) }.to_vec()
    } else {
        unsafe { core::slice::from_raw_parts(s as *const u8, n as usize) }.iter().map(|&c| crate::glyph::to_char(c as u32, false) as u32 as u16).collect()
    };
    if flags & SSA_PASSWORD != 0 {
        text.fill(b'*' as u16);
    }
    let mut w = widths(hdc, text.as_ptr() as usize, text.len() as u32, false);
    let mut tm = [0u32; 15];
    GetTextMetricsW(hdc, tm.as_mut_ptr() as usize);
    if dx != 0 {
        for (i, w) in w.iter_mut().enumerate() {
            *w = rd32(dx, (i as u32 * 4) as usize) as i32;
        }
    }
    if flags & SSA_TAB != 0 {
        // SCRIPT_TABDEF: cTabStops, iScale, pTabStops, iTabOrigin.
        let ave = (tm[5] as i32).max(1);
        let (stops, scale, list, origin) = if tabs == 0 { (0, 0, 0, 0) } else { (rd32(tabs, 0), rd32(tabs, 4) as i32, crate::rdw(tabs, 8), rd32(tabs, crate::at(12, 16)) as i32) };
        let stop = |i: u32| {
            let v = rd32(list, (i * 4) as usize) as i32;
            if scale == 0 { v } else { v * scale / 4 }
        };
        let mut at = -origin;
        for (i, &c) in text.iter().enumerate() {
            if c == 9 {
                let every = if stops == 1 && list != 0 { stop(0).max(1) } else { ave * 8 };
                let next = (0..if stops > 1 && list != 0 { stops } else { 0 }).map(stop).find(|&t| t > at);
                w[i] = next.unwrap_or((at.div_euclid(every) + 1) * every) - at;
            }
            at += w[i];
        }
    }
    let mut fit = n;
    let total: i32 = w.iter().sum();
    if flags & (SSA_CLIP | SSA_FIT) != 0 && total > want {
        let mut at = 0;
        fit = w.iter().take_while(|&&k| { at += k; at <= want }).count() as i32;
    }
    if flags & SSA_FIT != 0 && total > 0 && fit > 1 {
        // Justified to the width.
        let used: i32 = w[..fit as usize].iter().sum();
        if want > used {
            let (mut left, mut k) = (want - used, fit - 1);
            for w in &mut w[..fit as usize - 1] {
                let d = left / k;
                (*w, left, k) = (*w + d, left - d, k - 1);
            }
        }
    }
    let width = w[..fit as usize].iter().sum();
    let l = Line { hdc, attrs: attrs(&text), text, dx: w, fit, size: [width, tm[0] as i32] };
    crate::wrw(out, 0, Box::into_raw(Box::new(l)) as usize);
    0
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn ScriptStringFree(p: usize) -> u32 {
    if p == 0 || crate::rdw(p, 0) == 0 {
        return E_INVALIDARG;
    }
    drop(unsafe { Box::from_raw(crate::rdw(p, 0) as *mut Line) });
    crate::wrw(p, 0, 0);
    0
}

/// ScriptStringOut: characters `lo` to `hi` selected (the highlight's
/// colours).
#[unsafe(no_mangle)]
#[allow(clippy::too_many_arguments)]
pub extern "stdcall" fn ScriptStringOut(p: usize, x: i32, y: i32, opts: u32, rect: usize, lo: i32, hi: i32, disabled: i32) -> u32 {
    const COLOR_HIGHLIGHT: i32 = 13;
    const COLOR_HIGHLIGHTTEXT: i32 = 14;
    const COLOR_GRAYTEXT: i32 = 17;
    let Some(l) = line(p) else { return E_INVALIDARG };
    let (lo, hi) = (lo.clamp(0, l.fit), hi.clamp(0, l.fit));
    let mut opts = opts & (ETO_OPAQUE | ETO_CLIPPED);
    let part = |a: i32, b: i32, opts: u32, rect: usize| {
        // Control characters (tabs) leave their space only.
        let (a, b) = (a as usize, b as usize);
        let t: Vec<u16> = l.text[a..b].iter().map(|&c| if kind(c) == CONTROL { 0x20 } else { c }).collect();
        let at = x + l.dx[..a].iter().sum::<i32>();
        ExtTextOutW(l.hdc, at, y, opts, rect, t.as_ptr() as usize, t.len() as u32, l.dx[a..b].as_ptr() as usize);
    };
    let old = (disabled != 0).then(|| SetTextColor(l.hdc, GetSysColor(COLOR_GRAYTEXT)));
    part(0, l.fit, opts, rect);
    if let Some(c) = old {
        SetTextColor(l.hdc, c);
    }
    if lo < hi {
        let x0 = x + l.dx[..lo as usize].iter().sum::<i32>();
        let x1 = x0 + l.dx[lo as usize..hi as usize].iter().sum::<i32>();
        let mut r = [x0, y, x1, y + l.size[1]];
        if rect != 0 && opts & ETO_CLIPPED != 0 {
            let c: [i32; 4] = core::array::from_fn(|i| rd32(rect, (i as u32 * 4) as usize) as i32);
            r = [r[0].max(c[0]), r[1].max(c[1]), r[2].min(c[2]), r[3].min(c[3])];
        }
        opts = ETO_OPAQUE | ETO_CLIPPED;
        let (t, b, m) = (SetTextColor(l.hdc, GetSysColor(COLOR_HIGHLIGHTTEXT)), SetBkColor(l.hdc, GetSysColor(COLOR_HIGHLIGHT)), SetBkMode(l.hdc, 1));
        if r[0] < r[2] && r[1] < r[3] {
            part(lo, hi, opts, r.as_ptr() as usize);
        }
        SetTextColor(l.hdc, t);
        SetBkColor(l.hdc, b);
        SetBkMode(l.hdc, m);
    }
    0
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn ScriptStringCPtoX(p: usize, cp: i32, trailing: i32, x: usize) -> u32 {
    let Some(l) = line(p) else { return E_INVALIDARG };
    wr32(x, 0, cp_to_x(cp, trailing != 0, l.dx.len() as i32, |i| l.dx[i as usize]) as u32);
    0
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn ScriptStringXtoCP(p: usize, x: i32, cp: usize, trailing: usize) -> u32 {
    let Some(l) = line(p) else { return E_INVALIDARG };
    let (c, t) = x_to_cp(x, l.dx.len() as i32, |i| l.dx[i as usize]);
    wr32(cp, 0, c as u32);
    wr32(trailing, 0, t as u32);
    0
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn ScriptStringGetLogicalWidths(p: usize, dx: usize) -> u32 {
    let Some(l) = line(p) else { return E_INVALIDARG };
    for (i, &w) in l.dx.iter().enumerate() {
        wr32(dx, (i as u32 * 4) as usize, w as u32);
    }
    0
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn ScriptStringGetOrder(p: usize, order: usize) -> u32 {
    let Some(l) = line(p) else { return E_INVALIDARG };
    for i in 0..l.dx.len() as u32 {
        wr32(order, (i * 4) as usize, i);
    }
    0
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn ScriptStringValidate(p: usize) -> u32 {
    if line(p).is_some() { 0 } else { E_INVALIDARG }
}

#[unsafe(no_mangle)]
#[allow(non_snake_case)]
pub extern "stdcall" fn ScriptString_pSize(p: usize) -> usize {
    line(p).map_or(0, |l| l.size.as_ptr() as usize)
}

#[unsafe(no_mangle)]
#[allow(non_snake_case)]
pub extern "stdcall" fn ScriptString_pcOutChars(p: usize) -> usize {
    line(p).map_or(0, |l| &l.fit as *const i32 as usize)
}

#[unsafe(no_mangle)]
#[allow(non_snake_case)]
pub extern "stdcall" fn ScriptString_pLogAttr(p: usize) -> usize {
    line(p).map_or(0, |l| l.attrs.as_ptr() as usize)
}
