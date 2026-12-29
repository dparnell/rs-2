//! The animation control (SysAnimate32, ANIMATE_CLASS): plays a silent
//! AVI clip, from an "AVI" resource (ACM_OPEN with a module and an ID or
//! name) or a file, frame by frame on a timer. The clips it can show are
//! those COMCTL32's can: uncompressed (BI_RGB, 8, 16, 24 or 32 bits a pel)
//! and RLE8 (BI_RLE8, each frame over the last). ACS_CENTER keeps the
//! control's size and centres the frame (else the control takes the
//! frame's size), ACS_TRANSPARENT shows the background where the clip has
//! its first pel's colour, ACS_AUTOPLAY plays it as it opens, over and
//! over. ACN_START and ACN_STOP go to the parent in WM_COMMAND.

use alloc::vec::Vec;

use crate::ctl::*;
use crate::win::*;

const ACM_OPENA: u32 = 0x464;
const ACM_PLAY: u32 = 0x465;
const ACM_STOP: u32 = 0x466;
const ACM_OPENW: u32 = 0x467;
const ACM_ISPLAYING: u32 = 0x468;

const ACS_CENTER: u32 = 1;
const ACS_TRANSPARENT: u32 = 2;
const ACS_AUTOPLAY: u32 = 4;

const ACN_START: u32 = 1;
const ACN_STOP: u32 = 2;

const TIMER_ID: u32 = 0x414e;
const WM_COMMAND: u32 = 0x111;

unsafe extern "stdcall" {
    #[link_name = "W32KERN.FindResourceA"]
    fn FindResourceA(m: usize, name: usize, ty: *const u8) -> usize;
    #[link_name = "W32KERN.FindResourceW"]
    fn FindResourceW(m: usize, name: usize, ty: *const u16) -> usize;
    #[link_name = "W32KERN.LoadResource"]
    fn LoadResource(m: usize, r: usize) -> usize;
    #[link_name = "W32KERN.LockResource"]
    fn LockResource(g: usize) -> *const u8;
    #[link_name = "W32KERN.SizeofResource"]
    fn SizeofResource(m: usize, r: usize) -> u32;
    #[link_name = "W32KERN.CreateFileW"]
    fn CreateFileW(name: *const u16, access: u32, share: u32, sa: usize, disp: u32, flags: u32, t: u32) -> u32;
    #[link_name = "W32KERN.ReadFile"]
    fn ReadFile(h: u32, buf: *mut u8, n: u32, got: *mut u32, ov: usize) -> i32;
    #[link_name = "W32KERN.GetFileSize"]
    fn GetFileSize(h: u32, hi: *mut u32) -> u32;
    #[link_name = "W32KERN.CloseHandle"]
    fn CloseHandle(h: u32) -> i32;
}

/// A clip: its frames decoded as they are shown.
struct Clip {
    w: i32,
    h: i32,
    /// Microseconds a frame.
    us: u32,
    bits: u16,
    rle: bool,
    palette: Vec<u32>,
    frames: Vec<Vec<u8>>,
    /// The frame now decoded (8 bits a pel for RLE8: the palette index;
    /// else 0x00RRGGBB) and its number.
    shown: Vec<u32>,
    index8: Vec<u8>,
    at: Option<usize>,
}

struct Anim {
    clip: Option<Clip>,
    /// Playing: the next frame, the range's first and last, and the
    /// repeats left (-1: for ever).
    play: Option<(usize, usize, usize, i32)>,
}

fn st(h: u32) -> Option<&'static mut Anim> {
    state::<Anim>(h)
}

fn le32(b: &[u8], o: usize) -> u32 {
    b.get(o..o + 4).map_or(0, |x| u32::from_le_bytes(x.try_into().unwrap()))
}

/// Parse a RIFF AVI: its header, video format and frames.
fn parse(data: &[u8]) -> Option<Clip> {
    if data.len() < 12 || &data[0..4] != b"RIFF" || &data[8..12] != b"AVI " {
        return None;
    }
    let mut c = Clip { w: 0, h: 0, us: 100_000, bits: 0, rle: false, palette: Vec::new(), frames: Vec::new(), shown: Vec::new(), index8: Vec::new(), at: None };
    let mut have_fmt = false;
    // Walk the chunks, into LISTs (hdrl, strl, movi, rec).
    fn walk(c: &mut Clip, have_fmt: &mut bool, b: &[u8]) {
        let mut o = 0;
        while o + 8 <= b.len() {
            let id = &b[o..o + 4];
            let n = le32(b, o + 4) as usize;
            let body = &b[o + 8..(o + 8 + n).min(b.len())];
            match id {
                b"LIST" if body.len() >= 4 => walk(c, have_fmt, &body[4..]),
                b"avih" => {
                    c.us = le32(body, 0).max(1000);
                    c.w = le32(body, 32) as i32;
                    c.h = le32(body, 36) as i32;
                }
                b"strf" if !*have_fmt && body.len() >= 40 => {
                    *have_fmt = true;
                    c.w = le32(body, 4) as i32;
                    c.h = (le32(body, 8) as i32).abs();
                    c.bits = u16::from_le_bytes([body[14], body[15]]);
                    c.rle = le32(body, 16) == 1;
                    let hs = le32(body, 0) as usize;
                    let used = le32(body, 32) as usize;
                    let n = if used != 0 { used } else if c.bits <= 8 { 1 << c.bits } else { 0 };
                    for i in 0..n.min(256) {
                        let p = hs + i * 4;
                        if p + 4 <= body.len() {
                            c.palette.push(u32::from_le_bytes([body[p], body[p + 1], body[p + 2], 0]));
                        }
                    }
                }
                _ if id.len() == 4 && (id[2..] == *b"db" || id[2..] == *b"dc") && &id[..2] == b"00" => c.frames.push(body.to_vec()),
                _ => {}
            }
            o += 8 + n + (n & 1);
        }
    }
    walk(&mut c, &mut have_fmt, &data[12..]);
    if !have_fmt || c.w <= 0 || c.h <= 0 || c.frames.is_empty() || !(c.bits == 8 || c.bits == 16 || c.bits == 24 || c.bits == 32 || (c.rle && c.bits == 8)) {
        return None;
    }
    let n = (c.w * c.h) as usize;
    c.shown = alloc::vec![0; n];
    c.index8 = alloc::vec![0; n];
    Some(c)
}

/// Decode an RLE8 frame over the last (bottom-up rows).
fn rle8(c: &mut Clip, d: &[u8]) {
    let (w, h) = (c.w as usize, c.h as usize);
    let (mut x, mut y) = (0usize, 0usize);
    let mut i = 0;
    let put = |x: usize, y: usize, v: u8, buf: &mut Vec<u8>| {
        if x < w && y < h {
            buf[(h - 1 - y) * w + x] = v;
        }
    };
    while i + 1 < d.len() {
        let (a, b) = (d[i], d[i + 1]);
        i += 2;
        if a > 0 {
            for k in 0..a as usize {
                put(x + k, y, b, &mut c.index8);
            }
            x += a as usize;
        } else {
            match b {
                0 => {
                    x = 0;
                    y += 1;
                }
                1 => break,
                2 => {
                    if i + 1 < d.len() {
                        x += d[i] as usize;
                        y += d[i + 1] as usize;
                    }
                    i += 2;
                }
                n => {
                    for k in 0..n as usize {
                        if let Some(&v) = d.get(i + k) {
                            put(x + k, y, v, &mut c.index8);
                        }
                    }
                    x += n as usize;
                    i += n as usize + (n as usize & 1);
                }
            }
        }
    }
}

/// Decode frame `f` into `shown`.
fn decode(c: &mut Clip, f: usize) {
    if c.at == Some(f) {
        return;
    }
    let (w, h) = (c.w as usize, c.h as usize);
    if c.rle {
        // RLE8 frames build on each other: from the first after a jump
        // back.
        let start = match c.at {
            Some(a) if a < f => a + 1,
            _ => 0,
        };
        for k in start..=f {
            let d = core::mem::take(&mut c.frames[k]);
            rle8(c, &d);
            c.frames[k] = d;
        }
        for (o, &v) in c.shown.iter_mut().zip(c.index8.iter()) {
            *o = c.palette.get(v as usize).copied().unwrap_or(0);
        }
    } else {
        let d = &c.frames[f];
        let bpp = c.bits as usize;
        let stride = (w * bpp / 8 + 3) & !3;
        for y in 0..h {
            let row = &d[((h - 1 - y) * stride).min(d.len())..];
            for x in 0..w {
                let v = match bpp {
                    8 => row.get(x).and_then(|&i| c.palette.get(i as usize).copied()).unwrap_or(0),
                    16 => {
                        let p = row.get(x * 2..x * 2 + 2).map_or(0, |b| u16::from_le_bytes([b[0], b[1]])) as u32;
                        let (r, g, b) = ((p >> 10) & 31, (p >> 5) & 31, p & 31);
                        (r << 19) | (g << 11) | (b << 3)
                    }
                    _ => {
                        let n = bpp / 8;
                        row.get(x * n..x * n + 3).map_or(0, |b| u32::from_le_bytes([b[0], b[1], b[2], 0]))
                    }
                };
                c.shown[y * w + x] = v;
            }
        }
    }
    c.at = Some(f);
}

fn notify_parent(h: u32, code: u32) {
    let parent = unsafe { GetParent(h) };
    if parent != 0 {
        let id = unsafe { GetWindowLongW(h, GWL_ID) } & 0xffff;
        unsafe { SendMessageW(parent, WM_COMMAND, (id | code << 16) as usize, h as usize) };
    }
}

fn stop(h: u32, a: &mut Anim) -> bool {
    if a.play.take().is_some() {
        unsafe { KillTimer(h, TIMER_ID as usize) };
        notify_parent(h, ACN_STOP);
        return true;
    }
    false
}

fn open(h: u32, a: &mut Anim, inst: usize, name: usize, wide: bool) -> u32 {
    stop(h, a);
    a.clip = None;
    invalidate(h);
    if name == 0 {
        return 1;
    }
    let res = if name < 0x10000 || inst != 0 { resource(inst, name, wide) } else { None };
    let data: Option<Vec<u8>> = if res.is_some() || name < 0x10000 {
        res
    } else {
        // A file.
        let path = text_arg(name, wide).unwrap_or_default();
        let mut z: Vec<u16> = path.clone();
        z.push(0);
        let f = unsafe { CreateFileW(z.as_ptr(), 0x8000_0000, 1, 0, 3, 0, 0) };
        if f == 0xffff_ffff {
            None
        } else {
            let n = unsafe { GetFileSize(f, core::ptr::null_mut()) };
            let mut b = alloc::vec![0u8; n as usize];
            let mut got = 0;
            unsafe {
                ReadFile(f, b.as_mut_ptr(), n, &mut got, 0);
                CloseHandle(f);
            }
            b.truncate(got as usize);
            Some(b)
        }
    };
    let Some(clip) = data.as_deref().and_then(parse) else { return 0 };
    if style(h) & ACS_CENTER == 0 {
        // SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE
        unsafe { SetWindowPos(h, 0, 0, 0, clip.w, clip.h, 0x2 | 0x4 | 0x10) };
    }
    a.clip = Some(clip);
    if style(h) & ACS_AUTOPLAY != 0 {
        play(h, a, -1, 0, 0xffff);
    }
    invalidate(h);
    1
}

/// An "AVI" resource's bytes.
fn resource(inst: usize, name: usize, wide: bool) -> Option<Vec<u8>> {
    let r = if wide {
        let t: Vec<u16> = "AVI\0".encode_utf16().collect();
        unsafe { FindResourceW(inst, name, t.as_ptr()) }
    } else {
        unsafe { FindResourceA(inst, name, b"AVI\0".as_ptr()) }
    };
    if r == 0 {
        return None;
    }
    let n = unsafe { SizeofResource(inst, r) } as usize;
    let p = unsafe { LockResource(LoadResource(inst, r)) };
    (!p.is_null()).then(|| unsafe { core::slice::from_raw_parts(p, n) }.to_vec())
}

fn play(h: u32, a: &mut Anim, repeat: i32, from: usize, to: usize) -> u32 {
    let Some(c) = a.clip.as_mut() else { return 0 };
    let last = c.frames.len() - 1;
    let from = (from as usize).min(last);
    let to = if to == 0xffff { last } else { (to as usize).min(last) };
    if from > to {
        return 0;
    }
    let had = a.play.is_some();
    unsafe { KillTimer(h, TIMER_ID as usize) };
    if repeat == 0 {
        // Show the first frame, play nothing.
        decode(c, from);
        invalidate(h);
        return 1;
    }
    decode(c, from);
    let ms = (c.us / 1000).max(10);
    a.play = Some((from + 1, from, to, repeat));
    unsafe { SetTimer(h, TIMER_ID as usize, ms, 0) };
    if !had {
        notify_parent(h, ACN_START);
    }
    invalidate(h);
    1
}

fn tick(h: u32, a: &mut Anim) {
    let Some((mut next, from, to, mut rep)) = a.play else { return };
    if next > to {
        // One time round done.
        if rep > 0 {
            rep -= 1;
        }
        if rep == 0 {
            stop(h, a);
            return;
        }
        next = from;
    }
    let Some(c) = a.clip.as_mut() else { return };
    decode(c, next);
    a.play = Some((next + 1, from, to, rep));
    invalidate(h);
}

fn on_paint(h: u32) {
    let Some(a) = st(h) else { return };
    let c_rect = client(h);
    let s = style(h);
    paint(h, 0, |hdc| {
        // The background: the parent's colour for a static (or the face).
        let parent = unsafe { GetParent(h) };
        let brush = if parent != 0 { unsafe { SendMessageW(parent, 0x138, hdc as usize, h as usize) } } else { 0 };
        if brush != 0 {
            unsafe { FillRect(hdc, &c_rect, brush as u32) };
        } else {
            fill(hdc, &c_rect, COLOR_BTNFACE);
        }
        let Some(c) = a.clip.as_mut() else { return };
        if c.at.is_none() {
            decode(c, 0);
        }
        let (w, hh) = (c.w, c.h);
        let (x, y) = if s & ACS_CENTER != 0 { ((c_rect.w() - w) / 2, (c_rect.h() - hh) / 2) } else { (0, 0) };
        if s & ACS_TRANSPARENT != 0 {
            // The first pel's colour shows the background: those pels are
            // not drawn (SRCAND/SRCPAINT would need masks; drawing row runs
            // is enough at these sizes).
            let key = c.shown[0];
            let w_us = w as usize;
            for row in 0..hh as usize {
                let mut col = 0;
                while col < w_us {
                    if c.shown[row * w_us + col] == key {
                        col += 1;
                        continue;
                    }
                    let start = col;
                    while col < w_us && c.shown[row * w_us + col] != key {
                        col += 1;
                    }
                    let run = &c.shown[row * w_us + start..row * w_us + col];
                    draw_pels(hdc, x + start as i32, y + row as i32, run.len() as i32, 1, run.len() as i32, 1, run, 0x00cc_0020);
                }
            }
        } else {
            draw_pels(hdc, x, y, w, hh, w, hh, &c.shown, 0x00cc_0020);
        }
    });
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn Rs2CctlAnimateProc(h: u32, m: u32, w: usize, l: usize) -> usize {
    match m {
        WM_NCCREATE => {
            set_state(h, Anim { clip: None, play: None });
            return unsafe { DefWindowProcW(h, m, w, l) };
        }
        WM_NCDESTROY => {
            unsafe { KillTimer(h, crate::handle(TIMER_ID)) };
            drop_state::<Anim>(h);
            return unsafe { DefWindowProcW(h, m, w, l) };
        }
        _ => {}
    }
    let Some(a) = st(h) else { return unsafe { DefWindowProcW(h, m, w, l) } };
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
            tick(h, a);
            0
        }
        ACM_OPENA | ACM_OPENW => crate::handle(open(h, a, w, l, m == ACM_OPENW)),
        ACM_PLAY => crate::handle(play(h, a, w as i32, l & 0xffff, l >> 16)),
        ACM_STOP => {
            stop(h, a);
            1
        }
        ACM_ISPLAYING => crate::handle(a.play.is_some() as u32),
        _ => unsafe { DefWindowProcW(h, m, w, l) },
    }
}
