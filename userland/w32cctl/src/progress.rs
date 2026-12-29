//! The progress bar (msctls_progress32, PROGRESS_CLASS): a range, a
//! position and a step, drawn as blocks (or a smooth bar, PBS_SMOOTH)
//! along a sunken box, left to right or bottom to top (PBS_VERTICAL).
//! PBS_MARQUEE shows a run of blocks going round instead
//! (PBM_SETMARQUEE).

use crate::ctl::*;
use crate::win::*;

const PBM_SETRANGE: u32 = 0x401;
const PBM_SETPOS: u32 = 0x402;
const PBM_DELTAPOS: u32 = 0x403;
const PBM_SETSTEP: u32 = 0x404;
const PBM_STEPIT: u32 = 0x405;
const PBM_SETRANGE32: u32 = 0x406;
const PBM_GETRANGE: u32 = 0x407;
const PBM_GETPOS: u32 = 0x408;
const PBM_SETBARCOLOR: u32 = 0x409;
const PBM_SETMARQUEE: u32 = 0x40a;
const PBM_GETSTEP: u32 = 0x40d;
const PBM_GETBKCOLOR: u32 = 0x40e;
const PBM_GETBARCOLOR: u32 = 0x40f;
const PBM_SETSTATE: u32 = 0x410;
const PBM_GETSTATE: u32 = 0x411;
const CCM_SETBKCOLOR: u32 = 0x2001;
const CCM_SETUNICODEFORMAT: u32 = 0x2005;
const CCM_GETUNICODEFORMAT: u32 = 0x2006;

const PBS_SMOOTH: u32 = 0x1;
const PBS_VERTICAL: u32 = 0x4;
const PBS_MARQUEE: u32 = 0x8;

const CLR_DEFAULT: u32 = 0xff00_0000;
const TIMER_ID: u32 = 0x5042;
/// The blocks a marquee shows.
const MARQUEE_BLOCKS: i32 = 5;

struct Progress {
    min: i32,
    max: i32,
    pos: i32,
    step: i32,
    bar: u32,
    bk: u32,
    state: u32,
    /// The marquee's place (in blocks), when it runs.
    marquee: Option<i32>,
}

fn st(h: u32) -> Option<&'static mut Progress> {
    state::<Progress>(h)
}

fn set_pos(h: u32, t: &mut Progress, v: i32) -> u32 {
    let old = t.pos;
    t.pos = v.clamp(t.min, t.max.max(t.min));
    if t.pos != old {
        invalidate(h);
    }
    old as u32
}

fn on_paint(h: u32) {
    let Some(t) = st(h) else { return };
    let c = client(h);
    let s = style(h);
    let vert = s & PBS_VERTICAL != 0;
    paint(h, 0, |hdc| {
        let mut o = c;
        unsafe { DrawEdge(hdc, &mut o, BDR_SUNKENOUTER, BF_RECT) };
        let inner = Rect::new(c.l + 1, c.t + 1, c.r - 1, c.b - 1);
        if t.bk == CLR_DEFAULT {
            fill(hdc, &inner, COLOR_BTNFACE);
        } else {
            fill_rgb(hdc, &inner, t.bk);
        }
        // The bar: one pel in from the border.
        let a = Rect::new(inner.l + 1, inner.t + 1, inner.r - 1, inner.b - 1);
        let len = if vert { a.h() } else { a.w() };
        let breadth = if vert { a.w() } else { a.h() };
        if len <= 0 || breadth <= 0 {
            return;
        }
        let color = if t.bar == CLR_DEFAULT { sys(COLOR_HIGHLIGHT) } else { t.bar };
        // The part [from, to) along the bar, from its start.
        let part = |hdc: u32, from: i32, to: i32| {
            let (from, to) = (from.clamp(0, len), to.clamp(0, len));
            if to <= from {
                return;
            }
            let r = if vert { Rect::new(a.l, a.b - to, a.r, a.b - from) } else { Rect::new(a.l + from, a.t, a.l + to, a.b) };
            fill_rgb(hdc, &r, color);
        };
        let smooth = s & PBS_SMOOTH != 0;
        let block = (breadth * 2 / 3).max(2);
        let gap = 2;
        if let Some(m) = t.marquee.filter(|_| s & PBS_MARQUEE != 0) {
            let unit = if smooth { block } else { block + gap };
            for k in 0..MARQUEE_BLOCKS {
                let from = (m - MARQUEE_BLOCKS + 1 + k) * unit;
                part(hdc, from, from + if smooth { unit } else { block });
            }
            return;
        }
        let range = (t.max - t.min).max(1) as i64;
        let fill_to = ((t.pos - t.min).max(0) as i64 * len as i64 / range) as i32;
        if smooth {
            part(hdc, 0, fill_to);
        } else {
            // Whole blocks up to the position (the last one shown once it
            // has begun).
            let mut x = 0;
            while x < fill_to {
                part(hdc, x, x + block);
                x += block + gap;
            }
        }
    });
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn Rs2CctlProgressProc(h: u32, m: u32, w: usize, l: usize) -> usize {
    match m {
        WM_NCCREATE => {
            set_state(h, Progress { min: 0, max: 100, pos: 0, step: 10, bar: CLR_DEFAULT, bk: CLR_DEFAULT, state: 1, marquee: None });
            return unsafe { DefWindowProcW(h, m, w, l) };
        }
        WM_NCDESTROY => {
            drop_state::<Progress>(h);
            return unsafe { DefWindowProcW(h, m, w, l) };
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
            invalidate(h);
            0
        }
        WM_TIMER if w == crate::handle(TIMER_ID) => {
            if let Some(mq) = t.marquee.as_mut() {
                let c = client(h);
                let vert = style(h) & PBS_VERTICAL != 0;
                let (len, breadth) = if vert { (c.h() - 4, c.w() - 4) } else { (c.w() - 4, c.h() - 4) };
                let unit = (breadth * 2 / 3).max(2) + 2;
                *mq += 1;
                if (*mq - MARQUEE_BLOCKS) * unit > len {
                    *mq = 0;
                }
                invalidate(h);
            }
            0
        }
        PBM_SETRANGE | PBM_SETRANGE32 => {
            let old = (t.min as u32 & 0xffff) | (t.max as u32) << 16;
            if m == PBM_SETRANGE {
                // PBM_SETRANGE's limits are unsigned 16-bit values.
                t.min = l as u16 as i32;
                t.max = (l >> 16) as u16 as i32;
            } else {
                t.min = w as i32;
                t.max = l as i32;
            }
            let p = t.pos;
            set_pos(h, t, p);
            invalidate(h);
            crate::handle(old)
        }
        PBM_GETRANGE => {
            if l != 0 {
                wr32(l, 0, t.min as u32);
                wr32(l, 4, t.max as u32);
            }
            if w != 0 { crate::handle(t.min as u32) } else { crate::handle(t.max as u32) }
        }
        PBM_SETPOS => crate::handle(set_pos(h, t, w as i32)),
        PBM_DELTAPOS => {
            let v = t.pos.saturating_add(w as i32);
            crate::handle(set_pos(h, t, v))
        }
        PBM_SETSTEP => crate::handle(core::mem::replace(&mut t.step, w as i32) as u32),
        PBM_GETSTEP => crate::handle(t.step as u32),
        PBM_STEPIT => {
            // Past the end it starts again from the beginning.
            let mut v = t.pos.saturating_add(t.step);
            if v > t.max {
                v = t.min + (v - t.max);
            } else if v < t.min {
                v = t.max - (t.min - v);
            }
            crate::handle(set_pos(h, t, v))
        }
        PBM_GETPOS => crate::handle(t.pos as u32),
        PBM_SETBARCOLOR => {
            invalidate(h);
            crate::handle(core::mem::replace(&mut t.bar, l as u32))
        }
        PBM_GETBARCOLOR => crate::handle(t.bar),
        CCM_SETBKCOLOR => {
            invalidate(h);
            crate::handle(core::mem::replace(&mut t.bk, l as u32))
        }
        PBM_GETBKCOLOR => crate::handle(t.bk),
        PBM_SETMARQUEE => {
            if w != 0 {
                t.marquee.get_or_insert(0);
                unsafe { SetTimer(h, crate::handle(TIMER_ID), if l == 0 { 30 } else { l as u32 }, 0) };
            } else {
                t.marquee = None;
                unsafe { KillTimer(h, crate::handle(TIMER_ID)) };
            }
            invalidate(h);
            1
        }
        PBM_SETSTATE => {
            invalidate(h);
            crate::handle(core::mem::replace(&mut t.state, w as u32))
        }
        PBM_GETSTATE => crate::handle(t.state),
        CCM_SETUNICODEFORMAT | CCM_GETUNICODEFORMAT => 1,
        _ => unsafe { DefWindowProcW(h, m, w, l) },
    }
}
