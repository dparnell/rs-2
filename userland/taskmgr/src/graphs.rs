//! The Performance page: the processors' and the memory's load now and
//! over the last samples, and the system's numbers.

use alloc::vec::Vec;

use pmkit::gpi;
use pmkit::*;

use crate::data::{self, History, Sample, HISTORY};
use crate::list::Colors;

const BACK: i32 = 0x001800;
const GRID: i32 = 0x006020;
const CPU: i32 = 0x40f040;
const MEM: i32 = 0x50c0ff;

fn titled(hps: u32, r: RectL, fh: i32, desc: i32, title: &[u8], c: &Colors) -> RectL {
    gpi::text_at(hps, r.l + 2, r.t - fh + desc, title, c.text);
    let b = RectL::new(r.l, r.b, r.r, r.t - fh - 3);
    gpi::bevel(hps, b, c.dark, c.light, 1);
    RectL::new(b.l + 1, b.b + 1, b.r - 1, b.t - 1)
}

/// A column of light with its number under it.
fn gauge(hps: u32, r: RectL, fh: i32, desc: i32, v: u32, text: &[u8], color: i32) {
    gpi::fill(hps, r, BACK);
    let w = gpi::text_width(hps, text);
    gpi::text_at(hps, (r.l + r.r - w) / 2, r.b + 3 + desc, text, color);
    let bar = RectL::new((r.l + r.r) / 2 - 14, r.b + fh + 8, (r.l + r.r) / 2 + 14, r.t - 6);
    let steps = (bar.height() / 4).max(1);
    for i in 0..steps {
        let y = bar.b + i * 4;
        let on = (i * 1000 / steps) < v as i32;
        gpi::fill(hps, RectL::new(bar.l, y, bar.r, y + 3), if on { color } else { GRID });
    }
}

fn graph(hps: u32, r: RectL, hist: &[u32], moved: u32, color: i32) {
    gpi::fill(hps, r, BACK);
    if r.width() < 4 || r.height() < 4 {
        return;
    }
    gpi::color(hps, GRID);
    for k in 1..4 {
        let y = r.b + r.height() * k / 4;
        gpi::line(hps, r.l, y, r.r - 1, y);
    }
    // The grid moves with the samples, a line each ten.
    let x_of = |j: i32| r.r - 1 - (r.width() - 1) * j / (HISTORY as i32 - 1);
    let mut j = (moved % 10) as i32;
    while j < HISTORY as i32 {
        gpi::line(hps, x_of(j), r.b, x_of(j), r.t - 1);
        j += 10;
    }
    let pts: Vec<PointL> = hist.iter().rev().enumerate().map(|(j, &v)| pt(x_of(j as i32), r.b + 1 + (r.height() - 3) * v as i32 / 1000)).collect();
    if pts.len() > 1 {
        gpi::color(hps, color);
        unsafe {
            GpiMove(hps, &pts[0]);
            GpiPolyLine(hps, pts.len() as i32 - 1, pts[1..].as_ptr());
        }
    }
}

/// Lines of a name and a number.
fn table(hps: u32, r: RectL, fh: i32, desc: i32, title: &[u8], rows: &[(&[u8], Vec<u8>)], c: &Colors) {
    let line = fh + 2;
    gpi::text_at(hps, r.l + 2, r.t - fh + desc, title, c.text);
    gpi::color(hps, c.dark);
    gpi::line(hps, r.l, r.t - fh - 2, r.r - 1, r.t - fh - 2);
    for (i, (name, v)) in rows.iter().enumerate() {
        let y = r.t - fh - 4 - line * (i as i32 + 1) + desc;
        gpi::text_at(hps, r.l + 6, y, name, c.text);
        let w = gpi::text_width(hps, v);
        gpi::text_at(hps, r.r - 6 - w, y, v, c.text);
    }
}

#[allow(clippy::too_many_arguments)]
pub fn draw(hps: u32, r: &RectL, fh: i32, desc: i32, s: &Sample, h: &History, moved: u32, c: &Colors) {
    gpi::fill(hps, *r, c.face);
    let gap = 8;
    let line = fh + 2;
    let tables = fh + 6 + line * 4;
    let inner = RectL::new(r.l + gap, r.b + gap, r.r - gap, r.t - gap);
    let graphs = inner.height() - tables - 2 * gap;
    let half = (graphs / 2).max(fh * 4);
    let side = 84;
    let used = s.sys.used();
    // Processors: the average as a gauge, a graph each.
    let top = RectL::new(inner.l, inner.t - half, inner.r, inner.t);
    let g = titled(hps, RectL::new(top.l, top.b, top.l + side, top.t), fh, desc, b"CPU Usage", c);
    let now = h.now();
    gauge(hps, g, fh, desc, now, &[&num(((now + 5) / 10) as i64)[..], b"%"].concat(), CPU);
    let n = h.cpus.len().max(1);
    let title = if n > 1 { alloc::format!("CPU Usage History ({n} processors)").into_bytes() } else { b"CPU Usage History".to_vec() };
    let g = titled(hps, RectL::new(top.l + side + gap, top.b, top.r, top.t), fh, desc, &title, c);
    if h.cpus.is_empty() {
        graph(hps, g, &[], moved, CPU);
    }
    let rows = if n > 8 { 2 } else { 1 };
    let per = n.div_ceil(rows);
    for (i, one) in h.cpus.iter().enumerate() {
        let (x, y) = ((i % per) as i32, (i / per) as i32);
        let (w, ht) = (g.width() / per as i32, g.height() / rows as i32);
        let l = g.l + x * w;
        let t = g.t - y * ht;
        let right = if x as usize == per - 1 { g.r } else { l + w - 2 };
        let b = if y as usize == rows - 1 { g.b } else { t - ht + 2 };
        graph(hps, RectL::new(l, b, right, t), one, moved, CPU);
    }
    // Memory.
    let mid = RectL::new(inner.l, top.b - gap - half, inner.r, top.b - gap);
    let g = titled(hps, RectL::new(mid.l, mid.b, mid.l + side, mid.t), fh, desc, b"Memory", c);
    gauge(hps, g, fh, desc, s.sys.memory_load(), &data::mb(used), MEM);
    let g = titled(hps, RectL::new(mid.l + side + gap, mid.b, mid.r, mid.t), fh, desc, b"Memory Usage History", c);
    graph(hps, g, &h.memory, moved, MEM);
    // Numbers.
    let w = (inner.width() - 2 * gap) / 3;
    let at = |i: i32| RectL::new(inner.l + i * (w + gap), inner.b, inner.l + i * (w + gap) + w, mid.b - gap);
    let handles: u32 = s.procs.iter().map(|p| p.handles).sum();
    let count = s.procs.iter().filter(|p| p.pid != 0).count();
    table(
        hps,
        at(0),
        fh,
        desc,
        b"Totals",
        &[(b"Processes", num(count as i64)), (b"Threads", num(s.sys.threads as i64)), (b"Handles", num(handles as i64)), (b"Up time", data::time(s.sys.now))],
        c,
    );
    table(
        hps,
        at(1),
        fh,
        desc,
        b"Memory",
        &[(b"Installed", data::mb(s.sys.total)), (b"In use", data::mb(used)), (b"Free", data::mb(s.sys.free)), (b"Kernel", data::mb(s.sys.heap))],
        c,
    );
    let committed = s.procs.iter().filter(|p| p.pid != 0).fold(0u32, |a, p| a.saturating_add(p.committed));
    table(
        hps,
        at(2),
        fh,
        desc,
        b"Swapping",
        &[(b"Committed", data::mb(committed)), (b"Swap file", data::mb(s.sys.swap)), (b"Swapped out", data::mb(s.sys.swap_used)), (b"Processors", num(s.sys.busy.len() as i64))],
        c,
    );
}
