//! The status bar (msctls_statusbar32, STATUSCLASSNAME): parts with
//! text (a tab centres what follows it, a second right-aligns), sunken
//! borders unless SBT_NOBORDERS (SBT_POPOUT raised), owner-drawn parts
//! (WM_DRAWITEM), a simple mode with one text, and a size grip
//! (SBARS_SIZEGRIP). Unless CCS_NOPARENTALIGN or CCS_NORESIZE, WM_SIZE
//! puts it along the bottom of its parent, as Windows' does.

use alloc::vec::Vec;

use crate::ctl::*;
use crate::win::*;

const SB_SETTEXTA: u32 = 0x401;
const SB_GETTEXTA: u32 = 0x402;
const SB_GETTEXTLENGTHA: u32 = 0x403;
const SB_SETPARTS: u32 = 0x404;
const SB_GETPARTS: u32 = 0x406;
const SB_GETBORDERS: u32 = 0x407;
const SB_SETMINHEIGHT: u32 = 0x408;
const SB_SIMPLE: u32 = 0x409;
const SB_GETRECT: u32 = 0x40a;
const SB_SETTEXTW: u32 = 0x40b;
const SB_GETTEXTLENGTHW: u32 = 0x40c;
const SB_GETTEXTW: u32 = 0x40d;
const SB_ISSIMPLE: u32 = 0x40e;
const SB_SETICON: u32 = 0x40f;
const SB_SETTIPTEXTA: u32 = 0x410;
const SB_SETTIPTEXTW: u32 = 0x411;
const SB_GETTIPTEXTA: u32 = 0x412;
const SB_GETTIPTEXTW: u32 = 0x413;
const SB_GETICON: u32 = 0x414;
const SB_SETBKCOLOR: u32 = 0x2001;
const CCM_SETUNICODEFORMAT: u32 = 0x2005;
const CCM_GETUNICODEFORMAT: u32 = 0x2006;

const SBT_OWNERDRAW: u32 = 0x1000;
const SBT_NOBORDERS: u32 = 0x100;
const SBT_POPOUT: u32 = 0x200;
const SBARS_SIZEGRIP: u32 = 0x100;
const CCS_TOP: u32 = 0x1;
const CCS_NORESIZE: u32 = 0x4;
const CCS_NOPARENTALIGN: u32 = 0x8;

const WM_DRAWITEM: u32 = 0x2b;

#[derive(Clone, Default)]
struct Part {
    right: i32,
    text: Vec<u16>,
    flags: u32,
    data: usize,
    icon: u32,
}

struct Status {
    parts: Vec<Part>,
    simple: bool,
    simple_part: Part,
    font: u32,
    min_h: i32,
    bk: u32,
    unicode: bool,
    sizing: bool,
}

fn st(h: u32) -> Option<&'static mut Status> {
    state::<Status>(h)
}

fn height(h: u32, s: &Status) -> i32 {
    (font_height(h, s.font) + 6).max(s.min_h + 4).max(20)
}

/// The rectangles of the parts (the last -1 reaches the right edge, or
/// the grip).
fn part_rects(h: u32, s: &Status) -> Vec<Rect> {
    let c = client(h);
    let grip = if style(h) & SBARS_SIZEGRIP != 0 { 14 } else { 0 };
    let list: Vec<&Part> = if s.simple { alloc::vec![&s.simple_part] } else { s.parts.iter().collect() };
    let mut out = Vec::with_capacity(list.len());
    let mut x = 0;
    for (k, p) in list.iter().enumerate() {
        let r = if s.simple || p.right < 0 || (k + 1 == list.len() && p.right > c.r) { c.r - grip } else { p.right };
        out.push(Rect::new(x, c.t + 2, r.max(x), c.b));
        x = r + 2;
    }
    out
}

fn place(h: u32) {
    let s = style(h);
    let Some(t) = st(h) else { return };
    if s & (CCS_NORESIZE | CCS_NOPARENTALIGN) != 0 || t.sizing {
        return;
    }
    let parent = unsafe { GetParent(h) };
    if parent == 0 {
        return;
    }
    let pc = client(parent);
    let ht = height(h, t);
    let y = if s & CCS_TOP != 0 { 0 } else { pc.b - ht };
    t.sizing = true;
    unsafe { SetWindowPos(h, 0, 0, y, pc.r, ht, 0x14) }; // SWP_NOZORDER | SWP_NOACTIVATE
    if let Some(t) = st(h) {
        t.sizing = false;
    }
}

fn draw_part(hdc: u32, h: u32, p: &Part, r: &Rect, k: usize) {
    let mut br = *r;
    if p.flags & SBT_NOBORDERS == 0 {
        let edge = if p.flags & SBT_POPOUT != 0 { BDR_RAISEDINNER } else { BDR_SUNKENOUTER };
        unsafe { DrawEdge(hdc, &mut br, edge, BF_RECT | BF_ADJUST) };
    }
    if p.flags & SBT_OWNERDRAW != 0 {
        let parent = unsafe { GetParent(h) };
        let id = unsafe { GetWindowLongW(h, GWL_ID) };
        let dis = draw_item(0, id, k as u32, 0, h, hdc, &br, p.data);
        unsafe { SendMessageW(parent, WM_DRAWITEM, id as usize, dis.ptr()) };
        return;
    }
    let mut x = br.l + 2;
    if p.icon != 0 {
        unsafe { DrawIconEx(hdc, x, br.t + (br.h() - 16) / 2, p.icon, 16, 16, 0, 0, 3) };
        x += 18;
    }
    // Text: left, then centred after a tab, right after a second.
    let mut pieces = p.text.split(|&c| c == 9);
    let fmts = [DT_LEFT, DT_CENTER, DT_RIGHT];
    for f in fmts {
        let Some(s) = pieces.next() else { break };
        let tr = Rect::new(x, br.t, br.r - 2, br.b);
        draw_text(hdc, s, &tr, f | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX, sys(COLOR_BTNTEXT));
    }
}

fn on_paint(h: u32) {
    let c = client(h);
    let Some(t) = st(h) else { return };
    let grip = style(h) & SBARS_SIZEGRIP != 0;
    paint(h, t.font, |hdc| {
        if t.bk == u32::MAX {
            fill(hdc, &c, COLOR_BTNFACE);
        } else {
            fill_rgb(hdc, &c, t.bk);
        }
        let rects = part_rects(h, t);
        if t.simple {
            draw_part(hdc, h, &t.simple_part, &rects[0], 255);
        } else {
            for (k, (p, r)) in t.parts.iter().zip(&rects).enumerate() {
                draw_part(hdc, h, p, r, k);
            }
        }
        if grip {
            let mut gr = Rect::new(c.r - 14, c.b - 14, c.r, c.b);
            unsafe { DrawFrameControl(hdc, &mut gr, 3, 8) }; // DFC_SCROLL, DFCS_SCROLLSIZEGRIP
        }
    });
}

fn get_text(t: &Status, k: usize, buf: usize, wide: bool, copy: bool) -> usize {
    let p = if k & 0xff == 255 || t.simple && k == 0 { Some(&t.simple_part) } else { t.parts.get(k as usize & 0xff) };
    let Some(p) = p else { return 0 };
    if p.flags & SBT_OWNERDRAW != 0 {
        return p.data;
    }
    if copy && buf != 0 {
        put_text(&p.text, buf, i32::MAX, wide);
    }
    crate::handle((p.text.len() as u32 & 0xffff) | (p.flags & 0xffff) << 16)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn Rs2CctlStatusProc(h: u32, m: u32, w: usize, l: usize) -> usize {
    match m {
        WM_NCCREATE => {
            set_state(h, Status {
                parts: alloc::vec![Part { right: -1, ..Part::default() }],
                simple: false,
                simple_part: Part { right: -1, ..Part::default() },
                font: 0,
                min_h: 0,
                bk: u32::MAX,
                unicode: false,
                sizing: false,
            });
            return unsafe { DefWindowProcW(h, m, w, l) };
        }
        WM_NCDESTROY => {
            drop_state::<Status>(h);
            return unsafe { DefWindowProcW(h, m, w, l) };
        }
        WM_CREATE => {
            place(h);
            return 0;
        }
        _ => {}
    }
    let Some(t) = st(h) else { return unsafe { DefWindowProcW(h, m, w, l) } };
    match m {
        WM_PAINT | WM_PRINTCLIENT => {
            paint_message(m, w);
            on_paint(h);
            0
        }
        WM_ERASEBKGND => 1,
        WM_SIZE => {
            place(h);
            invalidate(h);
            0
        }
        WM_SETFONT => {
            t.font = w as u32;
            if l != 0 {
                invalidate(h);
            }
            0
        }
        WM_GETFONT => crate::handle(t.font),
        WM_SETTEXT => {
            if let Some(p) = t.parts.first_mut() {
                p.text = text_arg(l, true).unwrap_or_default();
            }
            invalidate(h);
            1
        }
        WM_GETTEXTLENGTH => t.parts.first().map_or(0, |p| crate::handle(p.text.len() as u32)),
        WM_GETTEXT => t.parts.first().map_or(0, |p| crate::handle(put_text(&p.text, l, w as i32, true))),
        WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_LBUTTONDBLCLK => {
            let (x, y) = (lo(l), hi(l));
            let k = part_rects(h, t).iter().position(|r| x >= r.l && x < r.r + 2).map_or(u32::MAX, |k| k as u32);
            // NMMOUSE: dwItemSpec, dwItemData, pt, dwHitInfo.
            let b = Fields::new().w(crate::handle(k)).w(0).d(x as u32).d(y as u32).w(0);
            let code = match m {
                WM_LBUTTONDOWN => NM_CLICK,
                WM_RBUTTONDOWN => NM_RCLICK,
                _ => NM_DBLCLK,
            };
            notify_with(h, code, &b);
            0
        }
        SB_SETTEXTA | SB_SETTEXTW => {
            let k = w & 0xff;
            let flags = w & 0xff00;
            let part = if k == 255 { Some(&mut t.simple_part) } else { t.parts.get_mut(k as usize) };
            let Some(p) = part else { return 0 };
            p.flags = flags as u32;
            if flags & crate::handle(SBT_OWNERDRAW) != 0 {
                p.data = l;
            } else {
                p.text = text_arg(l, m == SB_SETTEXTW).unwrap_or_default();
            }
            invalidate(h);
            1
        }
        SB_GETTEXTA | SB_GETTEXTW => get_text(t, w, l, m == SB_GETTEXTW, true),
        SB_GETTEXTLENGTHA | SB_GETTEXTLENGTHW => get_text(t, w, 0, false, false),
        SB_SETPARTS => {
            let n = (w as usize).clamp(1, 256);
            if l == 0 {
                return 0;
            }
            let mut parts = Vec::with_capacity(n);
            for k in 0..n {
                let right = rd32(l, crate::handle(4 * k as u32)) as i32;
                let mut p = t.parts.get(k).cloned().unwrap_or_default();
                p.right = right;
                parts.push(p);
            }
            t.parts = parts;
            invalidate(h);
            1
        }
        SB_GETPARTS => {
            if l != 0 {
                for (k, p) in t.parts.iter().take(w as usize).enumerate() {
                    wr32(l, crate::handle(4 * k as u32), p.right as u32);
                }
            }
            crate::handle(t.parts.len() as u32)
        }
        SB_GETBORDERS => {
            if l != 0 {
                wr32(l, 0, 0);
                wr32(l, 4, 2);
                wr32(l, 8, 2);
            }
            1
        }
        SB_SETMINHEIGHT => {
            t.min_h = w as i32;
            place(h);
            0
        }
        SB_SIMPLE => {
            t.simple = w != 0;
            invalidate(h);
            0
        }
        SB_ISSIMPLE => crate::handle(t.simple as u32),
        SB_GETRECT => {
            let rects = part_rects(h, t);
            let k = if t.simple { 0 } else { w as usize };
            match rects.get(k) {
                Some(r) => {
                    r.write(l);
                    1
                }
                None => 0,
            }
        }
        SB_SETICON => {
            let part = if w as i32 == -1 { Some(&mut t.simple_part) } else { t.parts.get_mut(w as usize) };
            let Some(p) = part else { return 0 };
            p.icon = l as u32;
            invalidate(h);
            1
        }
        SB_GETICON => {
            let part = if w as i32 == -1 { Some(&t.simple_part) } else { t.parts.get(w as usize) };
            part.map_or(0, |p| crate::handle(p.icon))
        }
        SB_SETTIPTEXTA | SB_SETTIPTEXTW | SB_GETTIPTEXTA | SB_GETTIPTEXTW => 0,
        SB_SETBKCOLOR => {
            invalidate(h);
            crate::handle(core::mem::replace(&mut t.bk, if l as u32 == 0xff00_0000 { u32::MAX } else { l as u32 }))
        }
        CCM_SETUNICODEFORMAT => crate::handle(core::mem::replace(&mut t.unicode, w != 0) as u32),
        CCM_GETUNICODEFORMAT => crate::handle(t.unicode as u32),
        _ => unsafe { DefWindowProcW(h, m, w, l) },
    }
}
