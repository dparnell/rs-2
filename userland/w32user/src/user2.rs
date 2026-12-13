//! USER32's less common calls: window arrangement and information,
//! DPI awareness (rs2 draws at the system DPI and scales nothing: every
//! context reports that), raw input, pointer and touch input (there are
//! no pointer or touch devices), Unicode character helpers, message
//! broadcasting with callbacks, DDE lParam packing, window properties'
//! enumeration, desktops and window stations (the one of each), display
//! configuration (one display), cursors from files, and the rest that
//! programs probe for.

use alloc::collections::BTreeMap;
use alloc::vec::Vec;

use crate::user32 as u32_;
use crate::wnd::{self, hw};

fn fail<T>(e: u32, v: T) -> T {
    crate::fail(e, v)
}

fn wr(p: u32, o: u32, v: u32) {
    crate::wr32(p, o, v)
}

fn rd(p: u32, o: u32) -> u32 {
    crate::rd32(p, o)
}

fn str_arg(p: u32, wide: bool) -> Vec<u8> {
    match (p, wide) {
        (0, _) => Vec::new(),
        (_, true) => crate::narrow(unsafe { crate::wstr(p as *const u16) }),
        (_, false) => unsafe { crate::cstr(p as *const u8) }.to_vec(),
    }
}

/// Text out to an A or W buffer of `max` characters (with the NUL).
fn out_str(t: &[u8], buf: u32, max: u32, wide: bool) -> usize {
    if wide { crate::copy_out_w(&crate::to_wide(t), buf as *mut u16, max as i32) } else { crate::copy_out(t, buf as *mut u8, max as i32) }
}

/// Values kept by window, menu or the like, keyed by name.
static KEPT: crate::Global<BTreeMap<(&'static str, u32), u32>> = crate::Global::new(BTreeMap::new());

fn keep(what: &'static str, k: u32, v: u32) -> u32 {
    KEPT.get().insert((what, k), v).unwrap_or(0)
}

fn kept(what: &'static str, k: u32) -> Option<u32> {
    KEPT.get().get(&(what, k)).copied()
}

// ---- Windows ----

#[unsafe(no_mangle)]
pub extern "stdcall" fn AdjustWindowRectExForDpi(r: u32, style: u32, menu: i32, ex: u32, _dpi: u32) -> i32 {
    u32_::AdjustWindowRectEx(r, style, menu, ex)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn AllowSetForegroundWindow(_pid: u32) -> i32 {
    1
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn LockSetForegroundWindow(_code: u32) -> i32 {
    1
}

/// AnimateWindow(hwnd, ms, flags): shown or hidden at once (AW_HIDE
/// 0x10000; AW_ACTIVATE 0x20000 activates).
#[unsafe(no_mangle)]
pub extern "stdcall" fn AnimateWindow(h: u32, _ms: u32, fl: u32) -> i32 {
    if wnd::wnd(hw(h)).is_none() {
        return fail(1400, 0);
    }
    let cmd = if fl & 0x10000 != 0 { 0 } else if fl & 0x20000 != 0 { 5 } else { 8 };
    u32_::ShowWindow(h, cmd);
    1
}

/// CalculatePopupWindowPosition(anchor, size, flags, exclude, out): the
/// popup at the anchor as TrackPopupMenu aligns (TPM_CENTERALIGN 4,
/// TPM_RIGHTALIGN 8, TPM_VCENTERALIGN 0x10, TPM_BOTTOMALIGN 0x20), kept
/// on the screen.
#[unsafe(no_mangle)]
pub extern "stdcall" fn CalculatePopupWindowPosition(anchor: u32, size: u32, fl: u32, _ex: u32, out: u32) -> i32 {
    if anchor == 0 || size == 0 || out == 0 {
        return fail(87, 0);
    }
    let (ax, ay) = (rd(anchor, 0) as i32, rd(anchor, 4) as i32);
    let (w, h) = (rd(size, 0) as i32, rd(size, 4) as i32);
    let x = if fl & 4 != 0 { ax - w / 2 } else if fl & 8 != 0 { ax - w } else { ax };
    let y = if fl & 0x10 != 0 { ay - h / 2 } else if fl & 0x20 != 0 { ay - h } else { ay };
    let (sw, sh) = (u32_::GetSystemMetrics(0), u32_::GetSystemMetrics(1));
    let x = x.clamp(0, (sw - w).max(0));
    let y = y.clamp(0, (sh - h).max(0));
    crate::write_rect(out, [x, y, x + w, y + h]);
    1
}

/// The windows CascadeWindows and TileWindows arrange: those listed, or
/// the visible, not minimized children of `parent` (the top-level
/// windows for none).
fn arrange_list(parent: u32, n: u32, kids: u32) -> Vec<u32> {
    if kids != 0 && n > 0 {
        return (0..n).map(|i| rd(kids, 4 * i)).collect();
    }
    let p = hw(parent);
    wnd::all_windows()
        .into_iter()
        .map(|h| h as u32)
        .filter(|&h| u32_::IsWindowVisible(h) != 0 && u32_::IsIconic(h) == 0)
        .filter(|&h| {
            let par = u32_::GetParent(h);
            if p == 0 { par == 0 } else { par == parent }
        })
        .collect()
}

fn area(parent: u32, r: u32) -> [i32; 4] {
    if let Some(r) = crate::read_rect(r) {
        return r;
    }
    let mut a = [0i32; 4];
    if parent != 0 && u32_::GetClientRect(parent, a.as_mut_ptr() as u32) != 0 {
        return a;
    }
    [0, 0, u32_::GetSystemMetrics(0), u32_::GetSystemMetrics(1)]
}

/// CascadeWindows(parent, how, rect, n, kids): an MDI client cascades
/// its children (WM_MDICASCADE); others step down and right by the
/// caption's height. Returns how many were arranged.
#[unsafe(no_mangle)]
pub extern "stdcall" fn CascadeWindows(parent: u32, how: u32, r: u32, n: u32, kids: u32) -> u16 {
    if parent != 0 && kids == 0 && crate::mdi::is_client(hw(parent)) {
        u32_::SendMessageA(parent, 0x0227, how, 0);
        return arrange_list(parent, 0, 0).len() as u16;
    }
    let list = arrange_list(parent, n, kids);
    let a = area(parent, r);
    let step = u32_::GetSystemMetrics(4) + u32_::GetSystemMetrics(33);
    let (w, h) = ((a[2] - a[0]) * 3 / 4, (a[3] - a[1]) * 3 / 4);
    for (i, &k) in list.iter().enumerate() {
        let o = step * i as i32;
        u32_::SetWindowPos(k, 0, a[0] + o, a[1] + o, w, h, 0x0014);
    }
    list.len() as u16
}

/// TileWindows(parent, how, rect, n, kids): side by side
/// (MDITILE_HORIZONTAL 1: one above another), in a grid for more.
#[unsafe(no_mangle)]
pub extern "stdcall" fn TileWindows(parent: u32, how: u32, r: u32, n: u32, kids: u32) -> u16 {
    if parent != 0 && kids == 0 && crate::mdi::is_client(hw(parent)) {
        u32_::SendMessageA(parent, 0x0226, how, 0);
        return arrange_list(parent, 0, 0).len() as u16;
    }
    let list = arrange_list(parent, n, kids);
    if list.is_empty() {
        return 0;
    }
    let a = area(parent, r);
    let k = list.len() as i32;
    let cols = {
        let mut c = 1;
        while c * c < k {
            c += 1;
        }
        c
    };
    let rows = (k + cols - 1) / cols;
    let (cols, rows) = if how & 1 != 0 { (rows, cols) } else { (cols, rows) };
    let (w, h) = ((a[2] - a[0]) / cols.max(1), (a[3] - a[1]) / rows.max(1));
    for (i, &win) in list.iter().enumerate() {
        let (c, rr) = if how & 1 != 0 { (i as i32 / rows, i as i32 % rows) } else { (i as i32 % cols, i as i32 / cols) };
        u32_::SetWindowPos(win, 0, a[0] + c * w, a[1] + rr * h, w, h, 0x0014);
    }
    list.len() as u16
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn CascadeChildWindows(parent: u32, how: u32) -> u16 {
    CascadeWindows(parent, how, 0, 0, 0)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn TileChildWindows(parent: u32, how: u32) -> u16 {
    TileWindows(parent, how, 0, 0, 0)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn DrawAnimatedRects(_h: u32, _id: i32, _from: u32, _to: u32) -> i32 {
    1
}

/// DrawCaption(hwnd, hdc, rect, flags): the caption's colour (DC_ACTIVE
/// 1), the small icon (DC_ICON 4) and the window's text (DC_TEXT 8).
#[unsafe(no_mangle)]
pub extern "stdcall" fn DrawCaption(h: u32, hdc: u32, r: u32, fl: u32) -> i32 {
    let Some(mut rc) = crate::read_rect(r) else { return 0 };
    let active = fl & 1 != 0;
    let br = u32_::GetSysColorBrush(if active { 2 } else { 3 });
    u32_::FillRect(hdc, rc.as_ptr() as u32, br);
    if fl & 4 != 0 {
        let icon = u32_::SendMessageA(h, 0x007f, 2, 0);
        let icon = if icon != 0 { icon } else { u32_::SendMessageA(h, 0x007f, 0, 0) };
        let s = rc[3] - rc[1] - 2;
        if icon != 0 && s > 0 {
            u32_::DrawIconEx(hdc, rc[0] + 1, rc[1] + 1, icon, s, s, 0, 0, 3);
        }
        rc[0] += rc[3] - rc[1];
    }
    if fl & 8 != 0 {
        let mut t = [0u8; 256];
        let n = u32_::GetWindowTextA(h, t.as_mut_ptr() as u32, 256);
        let old_mode = crate::gdi32::SetBkMode(hdc, 1);
        let old = crate::gdi32::SetTextColor(hdc, u32_::GetSysColor(if active { 9 } else { 19 }));
        rc[0] += 2;
        u32_::DrawTextA(hdc, t.as_ptr() as u32, n, rc.as_mut_ptr() as u32, 0x8024);
        crate::gdi32::SetTextColor(hdc, old);
        crate::gdi32::SetBkMode(hdc, old_mode as u32);
    }
    1
}

/// GetTitleBarInfo(hwnd, TITLEBARINFO): the caption's rectangle and the
/// states of it and its buttons (invisible where the style has none).
#[unsafe(no_mangle)]
pub extern "stdcall" fn GetTitleBarInfo(h: u32, p: u32) -> i32 {
    if p == 0 || wnd::wnd(hw(h)).is_none() {
        return fail(1400, 0);
    }
    let mut wr_ = [0i32; 4];
    u32_::GetWindowRect(h, wr_.as_mut_ptr() as u32);
    let style = u32_::GetWindowLongA(h, -16);
    let ex = u32_::GetWindowLongA(h, -20);
    let has = style & 0x00c0_0000 == 0x00c0_0000;
    let f = if style & 0x0004_0000 != 0 { u32_::GetSystemMetrics(33) } else { u32_::GetSystemMetrics(8) };
    let top = wr_[1] + f;
    let cap = u32_::GetSystemMetrics(4);
    crate::write_rect(p + 4, [wr_[0] + f, top, wr_[2] - f, if has { top + cap } else { top }]);
    const INVISIBLE: u32 = 0x8000;
    const UNAVAILABLE: u32 = 1;
    let vis = |c: bool| if c { 0 } else { INVISIBLE };
    let states = [
        0x0010_0000 | vis(has),
        0,
        vis(has && style & 0x0002_0000 != 0) | if style & 0x0002_0000 == 0 && has { UNAVAILABLE } else { 0 },
        vis(has && style & 0x0001_0000 != 0),
        vis(has && ex & 0x400 != 0),
        vis(has && style & 0x0008_0000 != 0),
    ];
    for (i, s) in states.iter().enumerate() {
        wr(p, 20 + 4 * i as u32, *s);
    }
    1
}

/// GetMenuBarInfo(hwnd, OBJID_MENU -3 or OBJID_SYSMENU -1, item,
/// MENUBARINFO): the bar's (or an item's) rectangle and the menu.
#[unsafe(no_mangle)]
pub extern "stdcall" fn GetMenuBarInfo(h: u32, obj: i32, item: i32, p: u32) -> i32 {
    if p == 0 {
        return fail(87, 0);
    }
    let menu = match obj {
        -3 => u32_::GetMenu(h),
        -1 => u32_::GetSystemMenu(h, 0),
        _ => 0,
    };
    if menu == 0 {
        return 0;
    }
    let mut r = [0i32; 4];
    if item > 0 {
        if u32_::GetMenuItemRect(h, menu, item as u32 - 1, r.as_mut_ptr() as u32) == 0 {
            return 0;
        }
    } else {
        let mut wr_ = [0i32; 4];
        u32_::GetWindowRect(h, wr_.as_mut_ptr() as u32);
        let mut cr = [0i32; 4];
        u32_::GetClientRect(h, cr.as_mut_ptr() as u32);
        let mut pt = [0i32, 0];
        u32_::ClientToScreen(h, pt.as_mut_ptr() as u32);
        let mh = u32_::GetSystemMetrics(15);
        r = [wr_[0], pt[1] - mh, wr_[2], pt[1]];
    }
    crate::write_rect(p + 4, r);
    wr(p, 20, menu);
    wr(p, 24, 0);
    wr(p, 28, 0);
    1
}

/// GetComboBoxInfo(hwnd, COMBOBOXINFO): the combo box, its edit (its
/// first child) and its list.
#[unsafe(no_mangle)]
pub extern "stdcall" fn GetComboBoxInfo(h: u32, p: u32) -> i32 {
    if p == 0 || wnd::wnd(hw(h)).is_none() {
        return 0;
    }
    let mut r = [0i32; 4];
    u32_::GetClientRect(h, r.as_mut_ptr() as u32);
    let bw = u32_::GetSystemMetrics(2);
    crate::write_rect(p + 4, [r[0] + 2, r[1] + 2, r[2] - bw - 2, r[3] - 2]);
    crate::write_rect(p + 20, [r[2] - bw - 2, r[1] + 2, r[2] - 2, r[3] - 2]);
    wr(p, 36, 0);
    wr(p, 40, h);
    wr(p, 44, u32_::GetWindow(h, 5));
    let list = u32_::SendMessageA(h, 0x0164, 0, 0);
    wr(p, 48, list);
    1
}

/// GetListBoxInfo(hwnd): the items a column shows.
#[unsafe(no_mangle)]
pub extern "stdcall" fn GetListBoxInfo(h: u32) -> u32 {
    u32_::SendMessageA(h, 0x01b2, 0, 0)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetAltTabInfoA(_h: u32, _i: i32, _p: u32, _t: u32, _n: u32) -> i32 {
    fail(1400, 0)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetAltTabInfoW(h: u32, i: i32, p: u32, t: u32, n: u32) -> i32 {
    GetAltTabInfoA(h, i, p, t, n)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetAltTabInfo(h: u32, i: i32, p: u32, t: u32, n: u32) -> i32 {
    GetAltTabInfoA(h, i, p, t, n)
}

/// GetCursorInfo(CURSORINFO): shown, the cursor and where it is.
#[unsafe(no_mangle)]
pub extern "stdcall" fn GetCursorInfo(p: u32) -> i32 {
    if p == 0 {
        return 0;
    }
    wr(p, 4, 1);
    wr(p, 8, u32_::GetCursor());
    u32_::GetCursorPos(p + 12);
    1
}

/// GetLastInputInfo(LASTINPUTINFO): the tick count of the last input
/// (PM's idle time).
#[unsafe(no_mangle)]
pub extern "stdcall" fn GetLastInputInfo(p: u32) -> i32 {
    if p == 0 {
        return 0;
    }
    let idle = unsafe { crate::pm::Rs2QueryIdleTime() };
    wr(p, 4, crate::kern::tick_count().wrapping_sub(idle));
    1
}

/// The layered attributes SetLayeredWindowAttributes set (colour key,
/// alpha, flags), kept for GetLayeredWindowAttributes.
pub fn set_layered(h: u32, key: u32, alpha: u8, fl: u32) {
    keep("layered.key", h, key);
    keep("layered.alpha", h, alpha as u32);
    keep("layered.flags", h, fl);
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetLayeredWindowAttributes(h: u32, key: u32, alpha: *mut u8, fl: u32) -> i32 {
    if u32_::GetWindowLongA(h, -20) & 0x0008_0000 == 0 {
        return fail(87, 0);
    }
    let Some(f) = kept("layered.flags", h) else { return fail(87, 0) };
    if key != 0 {
        wr(key, 0, kept("layered.key", h).unwrap_or(0));
    }
    if !alpha.is_null() {
        unsafe { *alpha = kept("layered.alpha", h).unwrap_or(255) as u8 };
    }
    if fl != 0 {
        wr(fl, 0, f);
    }
    1
}

/// UpdateLayeredWindow(hwnd, hdcDst, pptDst, psize, hdcSrc, pptSrc,
/// crKey, pblend, dwFlags). PM has no layered windows, so the window
/// takes its position and size, a window region of the source's visible
/// pixels (ULW_COLORKEY: not the key; ULW_ALPHA with per-pixel alpha:
/// alpha not 0; otherwise all of it), and the source's pixels. Partial
/// transparency is drawn opaque. Microsoft Agent draws its characters
/// this way.
pub fn update_layered(h: u32, _dst: u32, ppt: u32, psize: u32, src: u32, psrc: u32, key: u32, blend: u32, fl: u32) -> i32 {
    let hh = hw(h);
    if wnd::wnd(hh).is_none() {
        return fail(1400, 0);
    }
    let r = wnd::window_rect(hh);
    let (mut cx, mut cy) = (r[2] - r[0], r[3] - r[1]);
    let mut swp = 0x14 | 0x0200; // SWP_NOZORDER | SWP_NOACTIVATE | SWP_NOOWNERZORDER
    let (mut x, mut y) = (0, 0);
    if ppt != 0 {
        (x, y) = (rd(ppt, 0) as i32, rd(ppt, 4) as i32);
    } else {
        swp |= 2; // SWP_NOMOVE
    }
    if psize != 0 {
        (cx, cy) = (rd(psize, 0) as i32, rd(psize, 4) as i32);
    } else {
        swp |= 1; // SWP_NOSIZE
    }
    // Only a change moves the window (Agent passes both every frame).
    if swp & 2 == 0 && (x, y) == (r[0], r[1]) {
        swp |= 2;
    }
    if swp & 1 == 0 && (cx, cy) == (r[2] - r[0], r[3] - r[1]) {
        swp |= 1;
    }
    if swp & 3 != 3 {
        u32_::SetWindowPos(h, 0, x, y, cx, cy, swp);
    }
    if src == 0 || cx <= 0 || cy <= 0 {
        return 1;
    }
    let (sx, sy) = if psrc != 0 { (rd(psrc, 0) as i32, rd(psrc, 4) as i32) } else { (0, 0) };
    // Which pixels show.
    let per_pixel_alpha = fl & 2 != 0 && blend != 0 && unsafe { *((blend + 3) as *const u8) } & 1 != 0;
    let shape = if fl & 1 != 0 || per_pixel_alpha { layered_mask(src, sx, sy, cx, cy, fl & 1 != 0, key) } else { None };
    let masked = shape.is_some();
    let rects = shape.unwrap_or_else(|| crate::region::rect(0, 0, cx, cy));
    // A new region only when the shape changes: setting one redraws.
    let mut sum = 0x811c_9dc5u32;
    for q in &rects {
        for v in q {
            sum = (sum ^ *v as u32).wrapping_mul(0x0100_0193);
        }
    }
    if crate::tracing() {
        crate::pm::trace(format_args!("W32 UpdateLayeredWindow {h:#x} {cx}x{cy} src {src:#x} key {key:#x} fl {fl:#x}: {} rects{}", rects.len(), if !masked && fl & 1 != 0 { " (no mask)" } else { "" }));
    }
    if kept("layered.shape", h) != Some(sum) {
        keep("layered.shape", h, sum);
        let rg = crate::region::new(rects);
        wnd::set_window_rgn(hh, rg, false);
    }
    let dc = u32_::GetWindowDC(h);
    crate::gdi32::BitBlt(dc, 0, 0, cx, cy, src, sx, sy, 0x00cc_0020);
    u32_::ReleaseDC(h, dc);
    1
}

/// The rows of a layered window's source that show, as rectangles of
/// runs (rows with the same runs merged).
fn layered_mask(src: u32, sx: i32, sy: i32, cx: i32, cy: i32, colorkey: bool, key: u32) -> Option<crate::region::Rects> {
    let hbm = crate::gdi32::GetCurrentObject(src, 7);
    let (_, bw, bh, _) = crate::bitmap::bitmap_of(hbm as u16)?;
    if bw <= 0 || bh <= 0 {
        return None;
    }
    let mut bmi = [0u8; 40];
    bmi[0..4].copy_from_slice(&40u32.to_le_bytes());
    bmi[4..8].copy_from_slice(&(bw as u32).to_le_bytes());
    bmi[8..12].copy_from_slice(&(bh as u32).to_le_bytes());
    bmi[12..14].copy_from_slice(&1u16.to_le_bytes());
    bmi[14..16].copy_from_slice(&32u16.to_le_bytes());
    let mut bits: Vec<u32> = Vec::new();
    bits.try_reserve_exact(bw as usize * bh as usize).ok()?;
    bits.resize(bw as usize * bh as usize, 0);
    if crate::gdi32::GetDIBits(src, hbm, 0, bh as u32, bits.as_mut_ptr() as *mut u8, bmi.as_mut_ptr(), 0) <= 0 {
        return None;
    }
    // The key as the 0x00RRGGBB a 32-bit DIB holds; PALETTEINDEX(n) is
    // entry n of the source's palette.
    let key = if colorkey {
        let k = if key >> 24 == 1 {
            let mut pe = [0u8; 4];
            let pal = crate::gdi32::GetCurrentObject(src, 5);
            if pal == 0 || crate::gdi32::GetPaletteEntries(pal, key & 0xffff, 1, pe.as_mut_ptr() as u32) == 0 {
                return None;
            }
            pe[0] as u32 | (pe[1] as u32) << 8 | (pe[2] as u32) << 16
        } else {
            key & 0xff_ffff
        };
        Some((k & 0xff) << 16 | (k & 0xff00) | (k >> 16) & 0xff)
    } else {
        None
    };
    let mut out: crate::region::Rects = Vec::new();
    let mut prev: Vec<(i32, i32)> = Vec::new();
    let mut first = 0usize;
    for y in 0..cy {
        let by = sy + y;
        let mut runs: Vec<(i32, i32)> = Vec::new();
        if (0..bh).contains(&by) {
            let row = &bits[(bh - 1 - by) as usize * bw as usize..][..bw as usize];
            let mut start = None;
            for x in 0..=cx {
                let bx = sx + x;
                let on = x < cx
                    && (0..bw).contains(&bx)
                    && match key {
                        Some(k) => row[bx as usize] & 0xff_ffff != k,
                        None => row[bx as usize] >> 24 != 0,
                    };
                match (on, start) {
                    (true, None) => start = Some(x),
                    (false, Some(s)) => {
                        runs.push((s, x));
                        start = None;
                    }
                    _ => {}
                }
            }
        }
        if runs == prev {
            for q in &mut out[first..] {
                q[3] = y + 1;
            }
        } else {
            first = out.len();
            out.extend(runs.iter().map(|&(a, b)| [a, y, b, y + 1]));
            prev = runs;
        }
    }
    Some(out)
}

/// UpdateLayeredWindowIndirect(hwnd, UPDATELAYEREDWINDOWINFO).
#[unsafe(no_mangle)]
pub extern "stdcall" fn UpdateLayeredWindowIndirect(h: u32, p: u32) -> i32 {
    if p == 0 {
        return 0;
    }
    u32_::UpdateLayeredWindow(h, rd(p, 4), rd(p, 8), rd(p, 12), rd(p, 16), rd(p, 20), rd(p, 24), rd(p, 28), rd(p, 32))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SetWindowDisplayAffinity(h: u32, a: u32) -> i32 {
    if wnd::wnd(hw(h)).is_none() {
        return fail(1400, 0);
    }
    keep("affinity", h, a);
    1
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetWindowDisplayAffinity(h: u32, p: u32) -> i32 {
    if wnd::wnd(hw(h)).is_none() || p == 0 {
        return fail(1400, 0);
    }
    wr(p, 0, kept("affinity", h).unwrap_or(0));
    1
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetWindowModuleFileName(h: u32, b: u32, n: u32) -> u32 {
    u32_::GetWindowModuleFileNameA(h, b, n)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetWindowModuleFileNameW(h: u32, b: u32, n: u32) -> u32 {
    let mut t = [0u8; 260];
    let k = u32_::GetWindowModuleFileNameA(h, t.as_mut_ptr() as u32, 260) as usize;
    out_str(&t[..k.min(260)], b, n, true) as u32
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn RealGetWindowClass(h: u32, b: u32, m: u32) -> u32 {
    u32_::RealGetWindowClassA(h, b, m)
}

/// GetWindowRgnBox(hwnd, rect): the window region's bounds.
#[unsafe(no_mangle)]
pub extern "stdcall" fn GetWindowRgnBox(h: u32, r: u32) -> i32 {
    let rgn = crate::gdi32::CreateRectRgn(0, 0, 0, 0);
    let k = u32_::GetWindowRgn(h, rgn);
    if k != 0 && r != 0 {
        crate::gdi32::GetRgnBox(rgn, r);
    }
    crate::gdi32::DeleteObject(rgn);
    k
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn IsHungAppWindow(_h: u32) -> i32 {
    0
}

/// PrintWindow(hwnd, hdc, flags): the window as it shows on the screen
/// (PW_CLIENTONLY 1: its client area).
#[unsafe(no_mangle)]
pub extern "stdcall" fn PrintWindow(h: u32, hdc: u32, fl: u32) -> i32 {
    if wnd::wnd(hw(h)).is_none() {
        return 0;
    }
    let (src, mut r) = if fl & 1 != 0 { (u32_::GetDC(h), [0i32; 4]) } else { (u32_::GetWindowDC(h), [0i32; 4]) };
    if fl & 1 != 0 {
        u32_::GetClientRect(h, r.as_mut_ptr() as u32);
    } else {
        u32_::GetWindowRect(h, r.as_mut_ptr() as u32);
    }
    let ok = crate::gdi32::BitBlt(hdc, 0, 0, r[2] - r[0], r[3] - r[1], src, 0, 0, 0x00cc_0020);
    u32_::ReleaseDC(h, src);
    ok
}

/// SwitchToThisWindow(hwnd, alt-tab): restored if minimized, to the front.
#[unsafe(no_mangle)]
pub extern "stdcall" fn SwitchToThisWindow(h: u32, _alt: i32) {
    if u32_::IsIconic(h) != 0 {
        u32_::ShowWindow(h, 9);
    }
    u32_::SetForegroundWindow(h);
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SoundSentry() -> i32 {
    1
}

/// EndTask(hwnd, shutdown, force): the window is asked to close (or
/// destroyed when forced).
#[unsafe(no_mangle)]
pub extern "stdcall" fn EndTask(h: u32, _shutdown: i32, force: i32) -> i32 {
    if wnd::wnd(hw(h)).is_none() {
        return 0;
    }
    if force != 0 {
        u32_::DestroyWindow(h);
    } else {
        u32_::PostMessageA(h, 0x0010, 0, 0);
    }
    1
}

/// GetGuiResources(process, GR_GDIOBJECTS 0 / GR_USEROBJECTS 1): this
/// process's counts.
#[unsafe(no_mangle)]
pub extern "stdcall" fn GetGuiResources(_p: u32, fl: u32) -> u32 {
    match fl {
        0 | 2 => crate::gdi::object_count() as u32,
        1 | 4 => wnd::window_count() as u32,
        _ => 0,
    }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SetProcessDefaultLayout(l: u32) -> i32 {
    keep("layout", 0, l);
    1
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetProcessDefaultLayout(p: u32) -> i32 {
    if p == 0 {
        return 0;
    }
    wr(p, 0, kept("layout", 0).unwrap_or(0));
    1
}

/// LockWorkStation: there is no lock screen.
#[unsafe(no_mangle)]
pub extern "stdcall" fn LockWorkStation() -> i32 {
    fail(50, 0)
}

/// Shutdown block reasons: kept by window.
static REASONS: crate::Global<BTreeMap<u32, Vec<u16>>> = crate::Global::new(BTreeMap::new());

#[unsafe(no_mangle)]
pub extern "stdcall" fn ShutdownBlockReasonCreate(h: u32, s: u32) -> i32 {
    if wnd::wnd(hw(h)).is_none() || s == 0 {
        return fail(87, 0);
    }
    REASONS.get().insert(h, unsafe { crate::wstr(s as *const u16) }.to_vec());
    1
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn ShutdownBlockReasonDestroy(h: u32) -> i32 {
    REASONS.get().remove(&h);
    1
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn ShutdownBlockReasonQuery(h: u32, buf: u32, n: u32) -> i32 {
    let Some(r) = REASONS.get().get(&h) else { return fail(1168, 0) };
    if n == 0 {
        return 0;
    }
    if buf == 0 {
        wr(n, 0, r.len() as u32 + 1);
        return 1;
    }
    crate::copy_out_w(r, buf as *mut u16, rd(n, 0) as i32);
    1
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn RegisterPowerSettingNotification(_h: u32, _g: u32, _f: u32) -> u32 {
    0x00ea_0101
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn UnregisterPowerSettingNotification(_h: u32) -> i32 {
    1
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn RegisterSuspendResumeNotification(_h: u32, _f: u32) -> u32 {
    0x00ea_0102
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn UnregisterSuspendResumeNotification(_h: u32) -> i32 {
    1
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SetMenuContextHelpId(m: u32, id: u32) -> i32 {
    keep("menuhelp", m, id);
    1
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetMenuContextHelpId(m: u32) -> u32 {
    kept("menuhelp", m).unwrap_or(0)
}

/// ChangeMenu(A/W)(menu, cmd, item, insert, flags): Windows 2's call:
/// MF_CHANGE 0x80, MF_APPEND 0x100, MF_DELETE 0x200, MF_REMOVE 0x1000,
/// else an insertion before `cmd`.
fn change_menu(m: u32, cmd: u32, item: u32, ins: u32, fl: u32, wide: bool) -> i32 {
    let f = fl & !(0x80 | 0x100 | 0x200 | 0x1000);
    match () {
        _ if fl & 0x100 != 0 => {
            if wide { crate::user32::AppendMenuW(m, f, ins, item) } else { crate::user32::AppendMenuA(m, f, ins, item) }
        }
        _ if fl & 0x200 != 0 => crate::user32::DeleteMenu(m, cmd, f),
        _ if fl & 0x1000 != 0 => crate::user32::RemoveMenu(m, cmd, f),
        _ if fl & 0x80 != 0 => {
            if wide { crate::user32::ModifyMenuW(m, cmd, f, ins, item) } else { crate::user32::ModifyMenuA(m, cmd, f, ins, item) }
        }
        _ => {
            if wide { crate::user32::InsertMenuW(m, cmd, f, ins, item) } else { crate::user32::InsertMenuA(m, cmd, f, ins, item) }
        }
    }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn ChangeMenuA(m: u32, cmd: u32, item: u32, ins: u32, fl: u32) -> i32 {
    change_menu(m, cmd, item, ins, fl, false)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn ChangeMenuW(m: u32, cmd: u32, item: u32, ins: u32, fl: u32) -> i32 {
    change_menu(m, cmd, item, ins, fl, true)
}

/// DragObject: Windows 3.x's File Manager drag; not done (0).
#[unsafe(no_mangle)]
pub extern "stdcall" fn DragObject(_p: u32, _f: u32, _fmt: u32, _d: u32, _c: u32) -> u32 {
    0
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SetMessageQueue(_n: i32) -> i32 {
    1
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SetLastErrorEx(e: u32, _t: u32) {
    crate::kern::set_last_error(e);
}

// ---- DPI ----

/// The DPI everything is drawn at (the display's).
fn system_dpi() -> u32 {
    let dc = u32_::GetDC(0);
    let d = crate::gdi32::GetDeviceCaps(dc, 88);
    u32_::ReleaseDC(0, dc);
    if d > 0 { d as u32 } else { 96 }
}

const UNAWARE: i32 = -1;
const SYSTEM_AWARE: i32 = -2;
const PER_MONITOR: i32 = -3;
const PER_MONITOR_V2: i32 = -4;
const GDI_SCALED: i32 = -5;

static CONTEXT: crate::Global<i32> = crate::Global::new(SYSTEM_AWARE);

fn valid_ctx(c: i32) -> bool {
    (GDI_SCALED..=UNAWARE).contains(&c)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetDpiForSystem() -> u32 {
    system_dpi()
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetDpiForWindow(h: u32) -> u32 {
    if wnd::wnd(hw(h)).is_none() { 0 } else { system_dpi() }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetSystemDpiForProcess(_p: u32) -> u32 {
    system_dpi()
}

/// GetSystemMetricsForDpi: the sizes scaled from the system DPI.
#[unsafe(no_mangle)]
pub extern "stdcall" fn GetSystemMetricsForDpi(i: i32, dpi: u32) -> i32 {
    let v = u32_::GetSystemMetrics(i);
    let sys = system_dpi() as i32;
    // Counts and flags are not sizes.
    let size = matches!(i, 2..=8 | 10 | 11 | 12 | 13 | 14 | 15 | 18 | 21 | 30 | 31 | 32 | 33 | 34 | 35 | 36 | 37 | 45 | 46 | 47 | 48 | 49 | 50 | 51 | 52 | 53 | 54 | 55 | 56 | 57 | 58 | 59 | 60 | 61 | 62 | 71 | 72 | 83 | 84);
    if size && dpi > 0 && sys > 0 { v * dpi as i32 / sys } else { v }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SystemParametersInfoForDpi(a: u32, p: u32, pv: u32, ini: u32, _dpi: u32) -> i32 {
    u32_::SystemParametersInfoW(a, p, pv, ini)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetThreadDpiAwarenessContext() -> i32 {
    *CONTEXT.get()
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SetThreadDpiAwarenessContext(c: i32) -> i32 {
    if !valid_ctx(c) {
        return fail(87, 0);
    }
    core::mem::replace(CONTEXT.get(), c)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SetProcessDpiAwarenessContext(c: i32) -> i32 {
    if !valid_ctx(c) {
        return fail(87, 0);
    }
    *CONTEXT.get() = c;
    1
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetWindowDpiAwarenessContext(h: u32) -> i32 {
    if wnd::wnd(hw(h)).is_none() { 0 } else { *CONTEXT.get() }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetDpiAwarenessContextForProcess(_p: u32) -> i32 {
    *CONTEXT.get()
}

/// The DPI_AWARENESS of a context: UNAWARE 0, SYSTEM_AWARE 1,
/// PER_MONITOR_AWARE 2; INVALID -1.
#[unsafe(no_mangle)]
pub extern "stdcall" fn GetAwarenessFromDpiAwarenessContext(c: i32) -> i32 {
    match c {
        UNAWARE | GDI_SCALED => 0,
        SYSTEM_AWARE => 1,
        PER_MONITOR | PER_MONITOR_V2 => 2,
        _ => -1,
    }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetDpiFromDpiAwarenessContext(c: i32) -> u32 {
    match c {
        UNAWARE | GDI_SCALED => 96,
        SYSTEM_AWARE => system_dpi(),
        _ => 0,
    }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn AreDpiAwarenessContextsEqual(a: i32, b: i32) -> i32 {
    (valid_ctx(a) && a == b) as i32
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn IsValidDpiAwarenessContext(c: i32) -> i32 {
    valid_ctx(c) as i32
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetThreadDpiHostingBehavior() -> i32 {
    kept("hosting", 0).unwrap_or(0) as i32
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SetThreadDpiHostingBehavior(b: i32) -> i32 {
    if !(0..=1).contains(&b) {
        return -1;
    }
    keep("hosting", 0, b as u32) as i32
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetWindowDpiHostingBehavior(_h: u32) -> i32 {
    0
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SetDialogControlDpiChangeBehavior(h: u32, mask: u32, v: u32) -> i32 {
    let old = kept("dlgctl", h).unwrap_or(0);
    keep("dlgctl", h, (old & !mask) | (v & mask));
    1
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetDialogControlDpiChangeBehavior(h: u32) -> u32 {
    kept("dlgctl", h).unwrap_or(0)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SetDialogDpiChangeBehavior(h: u32, mask: u32, v: u32) -> i32 {
    let old = kept("dlg", h).unwrap_or(0);
    keep("dlg", h, (old & !mask) | (v & mask));
    1
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetDialogDpiChangeBehavior(h: u32) -> u32 {
    kept("dlg", h).unwrap_or(0)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn EnableNonClientDpiScaling(_h: u32) -> i32 {
    1
}

/// Logical and physical points are the same (nothing is scaled).
#[unsafe(no_mangle)]
pub extern "stdcall" fn LogicalToPhysicalPoint(h: u32, _p: u32) -> i32 {
    (wnd::wnd(hw(h)).is_some()) as i32
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn PhysicalToLogicalPoint(h: u32, _p: u32) -> i32 {
    (wnd::wnd(hw(h)).is_some()) as i32
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn LogicalToPhysicalPointForPerMonitorDPI(h: u32, _p: u32) -> i32 {
    (wnd::wnd(hw(h)).is_some()) as i32
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn PhysicalToLogicalPointForPerMonitorDPI(h: u32, _p: u32) -> i32 {
    (wnd::wnd(hw(h)).is_some()) as i32
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn WindowFromPhysicalPoint(x: i32, y: i32) -> u32 {
    u32_::WindowFromPoint(x, y)
}

// ---- Raw input: a mouse and a keyboard, no WM_INPUT ----

const RAW_MOUSE: u32 = 0x00ea_0001;
const RAW_KEYBOARD: u32 = 0x00ea_0002;

/// RegisterRawInputDevices' registrations (RAWINPUTDEVICE: usage page,
/// usage, flags, target).
static RAW: crate::Global<Vec<[u32; 3]>> = crate::Global::new(Vec::new());

pub fn register_raw(p: u32, n: u32, size: u32) -> i32 {
    if p == 0 || size != 12 {
        return fail(87, 0);
    }
    for i in 0..n {
        let o = p + 12 * i;
        let (page_usage, fl, target) = (rd(o, 0), rd(o, 4), rd(o, 8));
        let raw = RAW.get();
        raw.retain(|r| r[0] != page_usage);
        // RIDEV_REMOVE 1.
        if fl & 1 == 0 {
            raw.push([page_usage, fl, target]);
        }
    }
    1
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetRegisteredRawInputDevices(p: u32, n: u32, size: u32) -> i32 {
    if n == 0 || size != 12 {
        return fail(87, -1);
    }
    let raw = RAW.get();
    if p == 0 || rd(n, 0) < raw.len() as u32 {
        wr(n, 0, raw.len() as u32);
        return if p == 0 { 0 } else { fail(122, -1) };
    }
    for (i, r) in raw.iter().enumerate() {
        let o = p + 12 * i as u32;
        wr(o, 0, r[0]);
        wr(o, 4, r[1]);
        wr(o, 8, r[2]);
    }
    raw.len() as i32
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetRawInputDeviceList(p: u32, n: u32, size: u32) -> i32 {
    if n == 0 || size != 8 {
        return fail(87, -1);
    }
    if p == 0 {
        wr(n, 0, 2);
        return 0;
    }
    if rd(n, 0) < 2 {
        wr(n, 0, 2);
        return fail(122, -1);
    }
    wr(p, 0, RAW_MOUSE);
    wr(p, 4, 0);
    wr(p, 8, RAW_KEYBOARD);
    wr(p, 12, 1);
    2
}

/// GetRawInputDeviceInfo(A/W)(device, RIDI_DEVICENAME or
/// RIDI_DEVICEINFO, data, &size).
fn raw_info(h: u32, cmd: u32, p: u32, n: u32, wide: bool) -> i32 {
    if (h != RAW_MOUSE && h != RAW_KEYBOARD) || n == 0 {
        return fail(6, -1);
    }
    let mouse = h == RAW_MOUSE;
    match cmd {
        0x2000_0007 => {
            let name: &[u8] = if mouse { b"\\\\?\\HID#RS2_MOUSE#0" } else { b"\\\\?\\HID#RS2_KEYBOARD#0" };
            let need = name.len() as u32 + 1;
            if p == 0 || rd(n, 0) < need {
                wr(n, 0, need);
                return if p == 0 { 0 } else { fail(122, -1) };
            }
            out_str(name, p, need, wide);
            need as i32
        }
        0x2000_000b => {
            if p == 0 || rd(n, 0) < 32 {
                wr(n, 0, 32);
                return if p == 0 { 0 } else { fail(122, -1) };
            }
            let v: [u32; 8] = if mouse { [32, 0, 1, 3, 60, 0, 0, 0] } else { [32, 1, 4, 0, 1, 12, 3, 101] };
            for (i, x) in v.iter().enumerate() {
                wr(p, 4 * i as u32, *x);
            }
            32
        }
        _ => {
            wr(n, 0, 0);
            0
        }
    }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetRawInputDeviceInfoA(h: u32, cmd: u32, p: u32, n: u32) -> i32 {
    raw_info(h, cmd, p, n, false)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetRawInputDeviceInfoW(h: u32, cmd: u32, p: u32, n: u32) -> i32 {
    raw_info(h, cmd, p, n, true)
}

/// No WM_INPUT is ever sent, so no raw input handle is valid.
#[unsafe(no_mangle)]
pub extern "stdcall" fn GetRawInputData(_h: u32, _c: u32, _p: u32, _n: u32, _hs: u32) -> i32 {
    fail(6, -1)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetRawInputBuffer(_p: u32, n: u32, _hs: u32) -> i32 {
    if n != 0 {
        wr(n, 0, 0);
    }
    0
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn DefRawInputProc(_p: u32, _n: i32, _hs: u32) -> u32 {
    0
}

/// GetMouseMovePointsEx(size, in, buf, n, resolution): the pointer's
/// position now (one point).
#[unsafe(no_mangle)]
pub extern "stdcall" fn GetMouseMovePointsEx(size: u32, _in: u32, buf: u32, n: i32, _res: u32) -> i32 {
    if size != 16 || buf == 0 || n < 1 {
        return fail(87, -1);
    }
    let mut pt = [0i32; 2];
    u32_::GetCursorPos(pt.as_mut_ptr() as u32);
    wr(buf, 0, pt[0] as u32);
    wr(buf, 4, pt[1] as u32);
    wr(buf, 8, crate::kern::tick_count());
    wr(buf, 12, 0);
    1
}

/// OemKeyScan(OEM character): its scan code and shift state (high word),
/// -1 if the keyboard has no key for it.
#[unsafe(no_mangle)]
pub extern "stdcall" fn OemKeyScan(c: u16) -> u32 {
    let mut a = [0u8; 2];
    let o = [c as u8, 0];
    unsafe { crate::text::OemToCharBuffA(o.as_ptr(), a.as_mut_ptr(), 1) };
    let vk = crate::user32::VkKeyScanA(a[0] as u32);
    if vk == -1 {
        return 0xffff_ffff;
    }
    let scan = crate::user32::MapVirtualKeyA((vk & 0xff) as u32, 0);
    scan | (((vk as u32) >> 8) & 0xff) << 16
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn UnloadKeyboardLayout(_h: u32) -> i32 {
    1
}

/// The input's source: unknown (IMDT_UNAVAILABLE, IMO_UNAVAILABLE).
#[unsafe(no_mangle)]
pub extern "stdcall" fn GetCurrentInputMessageSource(p: u32) -> i32 {
    if p == 0 {
        return 0;
    }
    wr(p, 0, 0);
    wr(p, 4, 0);
    1
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetCIMSSM(p: u32) -> i32 {
    GetCurrentInputMessageSource(p)
}

// ---- Pointer and touch input: no such devices ----

#[unsafe(no_mangle)]
pub extern "stdcall" fn EnableMouseInPointer(_on: i32) -> i32 {
    fail(5, 0)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn IsMouseInPointerEnabled() -> i32 {
    0
}

/// GetPointerDevices(&count, devices): none.
#[unsafe(no_mangle)]
pub extern "stdcall" fn GetPointerDevices(n: u32, _p: u32) -> i32 {
    if n == 0 {
        return fail(87, 0);
    }
    wr(n, 0, 0);
    1
}

/// The pointer queries: no pointer ID is valid (ERROR_INVALID_PARAMETER).
#[unsafe(no_mangle)]
pub extern "stdcall" fn GetPointerType(_id: u32, _t: u32) -> i32 {
    fail(87, 0)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetPointerCursorId(_id: u32, _c: u32) -> i32 {
    fail(87, 0)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetPointerInfo(_id: u32, _p: u32) -> i32 {
    fail(87, 0)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetPointerInfoHistory(_id: u32, _n: u32, _p: u32) -> i32 {
    fail(87, 0)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetPointerFrameInfo(_id: u32, _n: u32, _p: u32) -> i32 {
    fail(87, 0)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetPointerFrameInfoHistory(_id: u32, _e: u32, _n: u32, _p: u32) -> i32 {
    fail(87, 0)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetPointerPenInfo(_id: u32, _p: u32) -> i32 {
    fail(87, 0)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetPointerPenInfoHistory(_id: u32, _n: u32, _p: u32) -> i32 {
    fail(87, 0)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetPointerFramePenInfo(_id: u32, _n: u32, _p: u32) -> i32 {
    fail(87, 0)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetPointerFramePenInfoHistory(_id: u32, _e: u32, _n: u32, _p: u32) -> i32 {
    fail(87, 0)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetPointerTouchInfo(_id: u32, _p: u32) -> i32 {
    fail(87, 0)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetPointerTouchInfoHistory(_id: u32, _n: u32, _p: u32) -> i32 {
    fail(87, 0)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetPointerFrameTouchInfo(_id: u32, _n: u32, _p: u32) -> i32 {
    fail(87, 0)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetPointerFrameTouchInfoHistory(_id: u32, _e: u32, _n: u32, _p: u32) -> i32 {
    fail(87, 0)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetPointerInputTransform(_id: u32, _n: u32, _p: u32) -> i32 {
    fail(87, 0)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetPointerDevice(_d: u32, _p: u32) -> i32 {
    fail(87, 0)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetPointerDeviceProperties(_d: u32, _n: u32, _p: u32) -> i32 {
    fail(87, 0)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetPointerDeviceRects(_d: u32, _a: u32, _b: u32) -> i32 {
    fail(87, 0)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetPointerDeviceCursors(_d: u32, _n: u32, _p: u32) -> i32 {
    fail(87, 0)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetRawPointerDeviceData(_id: u32, _h: u32, _n: u32, _pr: u32, _v: u32) -> i32 {
    fail(87, 0)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SkipPointerFrameMessages(_id: u32) -> i32 {
    fail(87, 0)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn RegisterPointerInputTarget(_h: u32, _t: u32) -> i32 {
    fail(87, 0)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn UnregisterPointerInputTarget(_h: u32, _t: u32) -> i32 {
    fail(87, 0)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn RegisterPointerInputTargetEx(_h: u32, _t: u32, _o: u32) -> i32 {
    fail(87, 0)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn UnregisterPointerInputTargetEx(_h: u32, _t: u32) -> i32 {
    fail(87, 0)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn RegisterPointerDeviceNotifications(_h: u32, _r: u32) -> i32 {
    fail(87, 0)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn InitializeTouchInjection(_n: u32, _m: u32) -> i32 {
    fail(87, 0)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn InjectTouchInput(_n: u32, _p: u32) -> i32 {
    fail(87, 0)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn InjectSyntheticPointerInput(_d: u32, _p: u32, _n: u32) -> i32 {
    fail(87, 0)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetTouchInputInfo(_h: u32, _n: u32, _p: u32, _s: u32) -> i32 {
    fail(87, 0)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn CloseTouchInputHandle(_h: u32) -> i32 {
    fail(87, 0)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetGestureInfo(_h: u32, _p: u32) -> i32 {
    fail(87, 0)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn CloseGestureInfoHandle(_h: u32) -> i32 {
    fail(87, 0)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetGestureExtraArgs(_h: u32, _n: u32, _p: u32) -> i32 {
    fail(87, 0)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn EvaluateProximityToRect(_b: u32, _i: u32, _r: u32) -> i32 {
    fail(87, 0)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn EvaluateProximityToPolygon(_n: u32, _c: u32, _i: u32, _r: u32) -> i32 {
    fail(87, 0)
}


#[unsafe(no_mangle)]
pub extern "stdcall" fn CreateSyntheticPointerDevice(_t: u32, _n: u32, _m: u32) -> u32 {
    fail(50, 0)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn DestroySyntheticPointerDevice(_d: u32) {}

#[unsafe(no_mangle)]
pub extern "stdcall" fn PackTouchHitTestingProximityEvaluation(_i: u32, _r: u32) -> u32 {
    0
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn RegisterTouchHitTestingWindow(_h: u32, _v: u32) -> i32 {
    1
}

/// RegisterTouchWindow: kept (no WM_TOUCH ever comes).
#[unsafe(no_mangle)]
pub extern "stdcall" fn RegisterTouchWindow(h: u32, fl: u32) -> i32 {
    if wnd::wnd(hw(h)).is_none() {
        return fail(1400, 0);
    }
    keep("touch", h, fl | 0x8000_0000);
    1
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn UnregisterTouchWindow(h: u32) -> i32 {
    KEPT.get().remove(&("touch", h));
    1
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn IsTouchWindow(h: u32, fl: u32) -> i32 {
    match kept("touch", h) {
        Some(v) => {
            if fl != 0 {
                wr(fl, 0, v & 0x7fff_ffff);
            }
            1
        }
        None => 0,
    }
}

/// GetGestureConfig: the defaults (every gesture on); SetGestureConfig
/// takes them.
#[unsafe(no_mangle)]
pub extern "stdcall" fn GetGestureConfig(_h: u32, _r: u32, _f: u32, n: u32, p: u32, size: u32) -> i32 {
    if n == 0 || size != 12 {
        return fail(87, 0);
    }
    if p != 0 {
        for i in 0..rd(n, 0) {
            let o = p + 12 * i;
            wr(o, 4, 0xffff_ffff);
            wr(o, 8, 0);
        }
    }
    1
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SetGestureConfig(_h: u32, _r: u32, _n: u32, _p: u32, _s: u32) -> i32 {
    1
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetUnpredictedMessagePos() -> u32 {
    u32_::GetMessagePos()
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SetPhysicalCursorPos(x: i32, y: i32) -> i32 {
    u32_::SetCursorPos(x, y)
}

// ---- Characters ----

fn lower(c: u16) -> u16 {
    char::from_u32(c as u32).and_then(|ch| {
        let mut l = ch.to_lowercase();
        let first = l.next()?;
        (l.next().is_none() && (first as u32) < 0x10000).then_some(first as u16)
    }).unwrap_or(c)
}

fn upper(c: u16) -> u16 {
    char::from_u32(c as u32).and_then(|ch| {
        let mut u = ch.to_uppercase();
        let first = u.next()?;
        (u.next().is_none() && (first as u32) < 0x10000).then_some(first as u16)
    }).unwrap_or(c)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn CharLowerBuffW(s: *mut u16, n: u32) -> u32 {
    if s.is_null() {
        return 0;
    }
    for i in 0..n as usize {
        unsafe { *s.add(i) = lower(*s.add(i)) };
    }
    n
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn CharUpperBuffW(s: *mut u16, n: u32) -> u32 {
    if s.is_null() {
        return 0;
    }
    for i in 0..n as usize {
        unsafe { *s.add(i) = upper(*s.add(i)) };
    }
    n
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn IsCharLowerW(c: u16) -> i32 {
    char::from_u32(c as u32).is_some_and(|ch| ch.is_lowercase()) as i32
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn IsCharUpperW(c: u16) -> i32 {
    char::from_u32(c as u32).is_some_and(|ch| ch.is_uppercase()) as i32
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn CharNextExA(_cp: u16, s: *const u8, _f: u32) -> *const u8 {
    unsafe { crate::text::CharNextA(s) }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn CharPrevExA(_cp: u16, start: *const u8, s: *const u8, _f: u32) -> *const u8 {
    unsafe { crate::text::CharPrevA(start, s) }
}

/// CharToOemBuffW(wide, OEM bytes, n): through the ANSI code page.
#[unsafe(no_mangle)]
pub extern "stdcall" fn CharToOemBuffW(s: *const u16, d: *mut u8, n: u32) -> i32 {
    if s.is_null() || d.is_null() {
        return 0;
    }
    let w = unsafe { core::slice::from_raw_parts(s, n as usize) };
    let a = crate::narrow(w);
    unsafe { crate::text::CharToOemBuffA(a.as_ptr(), d, n) }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn CharToOemW(s: *const u16, d: *mut u8) -> i32 {
    if s.is_null() {
        return 0;
    }
    let n = unsafe { crate::wstr(s) }.len() as u32;
    let r = CharToOemBuffW(s, d, n);
    unsafe { *d.add(n as usize) = 0 };
    r
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn OemToCharBuffW(s: *const u8, d: *mut u16, n: u32) -> i32 {
    if s.is_null() || d.is_null() {
        return 0;
    }
    let mut a = alloc::vec![0u8; n as usize];
    unsafe { crate::text::OemToCharBuffA(s, a.as_mut_ptr(), n) };
    for (i, w) in crate::to_wide(&a).iter().enumerate() {
        unsafe { *d.add(i) = *w };
    }
    1
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn OemToCharW(s: *const u8, d: *mut u16) -> i32 {
    if s.is_null() {
        return 0;
    }
    let n = unsafe { crate::cstr(s) }.len() as u32;
    let r = OemToCharBuffW(s, d, n);
    unsafe { *d.add(n as usize) = 0 };
    r
}

/// GetKBCodePage: the OEM code page.
#[unsafe(no_mangle)]
pub extern "stdcall" fn GetKBCodePage() -> u32 {
    crate::kern::oem_cp()
}

// ---- Messages ----

#[unsafe(no_mangle)]
pub extern "stdcall" fn BroadcastSystemMessage(f: u32, r: u32, m: u32, wp: u32, lp: u32) -> i32 {
    u32_::BroadcastSystemMessageA(f, r, m, wp, lp)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn BroadcastSystemMessageExA(f: u32, r: u32, m: u32, wp: u32, lp: u32, _info: u32) -> i32 {
    u32_::BroadcastSystemMessageA(f, r, m, wp, lp)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn BroadcastSystemMessageExW(f: u32, r: u32, m: u32, wp: u32, lp: u32, _info: u32) -> i32 {
    u32_::BroadcastSystemMessageW(f, r, m, wp, lp)
}

/// SendMessageCallback(A/W)(hwnd, msg, wp, lp, proc, data): sent, then
/// proc(hwnd, msg, data, result) (for each top-level window with
/// HWND_BROADCAST).
fn send_callback(h: u32, m: u32, wp: u32, lp: u32, f: u32, data: u32, wide: bool) -> i32 {
    let targets: Vec<u32> = if h == 0xffff {
        wnd::all_windows().into_iter().map(|w| w as u32).filter(|&w| u32_::GetParent(w) == 0).collect()
    } else {
        if wnd::wnd(hw(h)).is_none() {
            return fail(1400, 0);
        }
        alloc::vec![h]
    };
    for t in targets {
        let r = if wide { u32_::SendMessageW(t, m, wp, lp) } else { u32_::SendMessageA(t, m, wp, lp) };
        if f != 0 {
            crate::call4(f, t, m, data, r);
        }
    }
    1
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SendMessageCallbackA(h: u32, m: u32, wp: u32, lp: u32, f: u32, d: u32) -> i32 {
    send_callback(h, m, wp, lp, f, d, false)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SendMessageCallbackW(h: u32, m: u32, wp: u32, lp: u32, f: u32, d: u32) -> i32 {
    send_callback(h, m, wp, lp, f, d, true)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn CallMsgFilter(p: u32, code: i32) -> i32 {
    u32_::CallMsgFilterA(p, code)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn IsDialogMessage(h: u32, p: u32) -> i32 {
    crate::dialog::IsDialogMessageA(h, p)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn TranslateAccelerator(h: u32, a: u32, p: u32) -> i32 {
    u32_::TranslateAcceleratorA(h, a, p)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SetWindowsHookW(id: i32, f: u32) -> u32 {
    u32_::SetWindowsHookA(id, f)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn ChangeWindowMessageFilter(_m: u32, _f: u32) -> i32 {
    1
}

/// ChangeWindowMessageFilterEx(hwnd, msg, action, CHANGEFILTERSTRUCT):
/// every message is let through (MSGFLTINFO_NONE).
#[unsafe(no_mangle)]
pub extern "stdcall" fn ChangeWindowMessageFilterEx(h: u32, _m: u32, _a: u32, p: u32) -> i32 {
    if wnd::wnd(hw(h)).is_none() {
        return fail(1400, 0);
    }
    if p != 0 {
        wr(p, 4, 0);
    }
    1
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn IsWinEventHookInstalled(_e: u32) -> i32 {
    0
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn RegisterShellHookWindow(h: u32) -> i32 {
    (wnd::wnd(hw(h)).is_some()) as i32
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn DeregisterShellHookWindow(h: u32) -> i32 {
    (wnd::wnd(hw(h)).is_some()) as i32
}

/// SetClipboardViewer's window (SetClipboardViewer keeps it).
pub static VIEWER: crate::Global<u32> = crate::Global::new(0);

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetClipboardViewer() -> u32 {
    *VIEWER.get()
}

/// GetUpdatedClipboardFormats(formats, n, &count): those on the
/// clipboard.
#[unsafe(no_mangle)]
pub extern "stdcall" fn GetUpdatedClipboardFormats(p: u32, n: u32, out: u32) -> i32 {
    if out == 0 {
        return fail(87, 0);
    }
    let opened = u32_::OpenClipboard(0) != 0;
    let mut v = Vec::new();
    let mut f = 0;
    loop {
        f = u32_::EnumClipboardFormats(f);
        if f == 0 {
            break;
        }
        v.push(f);
    }
    if opened {
        u32_::CloseClipboard();
    }
    wr(out, 0, v.len() as u32);
    if (v.len() as u32) > n || (p == 0 && !v.is_empty()) {
        return fail(122, 0);
    }
    for (i, f) in v.iter().enumerate() {
        wr(p, 4 * i as u32, *f);
    }
    1
}

/// Packed DDE lParams: (low, high) by handle.
static DDE: crate::Global<Vec<Option<(u32, u32)>>> = crate::Global::new(Vec::new());
const DDE_BASE: u32 = 0x00e9_0001;

/// The messages whose lParam is packed: WM_DDE_ACK (0x3e4), ADVISE
/// (0x3e2), DATA (0x3e5), POKE (0x3e7).
fn packed(m: u32) -> bool {
    matches!(m, 0x3e2 | 0x3e4 | 0x3e5 | 0x3e7)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn PackDDElParam(m: u32, lo: u32, hi: u32) -> u32 {
    if !packed(m) {
        return (lo & 0xffff) | (hi << 16);
    }
    let d = DDE.get();
    let i = match d.iter().position(|e| e.is_none()) {
        Some(i) => {
            d[i] = Some((lo, hi));
            i
        }
        None => {
            d.push(Some((lo, hi)));
            d.len() - 1
        }
    };
    DDE_BASE + i as u32
}

/// ImpersonateDdeClientWindow(client, server): rs2 has no security
/// contexts; the server already runs as anyone would.
#[unsafe(no_mangle)]
pub extern "stdcall" fn ImpersonateDdeClientWindow(client: u32, server: u32) -> i32 {
    (client != 0 && server != 0) as i32
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn UnpackDDElParam(m: u32, lp: u32, lo: u32, hi: u32) -> i32 {
    let (a, b) = if packed(m) {
        match lp.checked_sub(DDE_BASE).and_then(|i| DDE.get().get(i as usize).copied().flatten()) {
            Some(v) => v,
            None => {
                if lo != 0 {
                    wr(lo, 0, 0);
                }
                if hi != 0 {
                    wr(hi, 0, 0);
                }
                return 0;
            }
        }
    } else {
        (lp & 0xffff, lp >> 16)
    };
    if lo != 0 {
        wr(lo, 0, a);
    }
    if hi != 0 {
        wr(hi, 0, b);
    }
    1
}

/// A DDE message's lParam as (low, high): unpacked if packed.
pub fn unpack_dde(m: u32, lp: u32) -> (u32, u32) {
    if packed(m) {
        return lp.checked_sub(DDE_BASE).and_then(|i| DDE.get().get(i as usize).copied().flatten()).unwrap_or((lp & 0xffff, lp >> 16));
    }
    (lp & 0xffff, lp >> 16)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn FreeDDElParam(m: u32, lp: u32) -> i32 {
    if packed(m)
        && let Some(e) = lp.checked_sub(DDE_BASE).and_then(|i| DDE.get().get_mut(i as usize))
    {
        *e = None;
    }
    1
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn ReuseDDElParam(lp: u32, min: u32, mout: u32, lo: u32, hi: u32) -> u32 {
    FreeDDElParam(min, lp);
    PackDDElParam(mout, lo, hi)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn UserHandleGrantAccess(_h: u32, _j: u32, _g: i32) -> i32 {
    1
}

// ---- Properties ----

/// EnumProps(Ex)(A/W): proc(hwnd, name, data[, lParam]) for each
/// property (an atom's name is the atom) until it returns FALSE; the
/// last result, -1 for none.
fn enum_props(h: u32, f: u32, lp: u32, ex: bool, wide: bool) -> i32 {
    let Some(w) = wnd::wnd(hw(h)) else { return -1 };
    let props = w.props.clone();
    let mut r = -1;
    for (name, v) in props {
        let atom = name.strip_prefix(b"#").and_then(|d| core::str::from_utf8(d).ok()?.parse::<u16>().ok());
        let mut a = name.clone();
        a.push(0);
        let mut wn = crate::to_wide(&name);
        wn.push(0);
        let np = match atom {
            Some(at) => at as u32,
            None if wide => wn.as_ptr() as u32,
            None => a.as_ptr() as u32,
        };
        r = if ex { crate::call4(f, h, np, v, lp) } else { crate::call4_3(f, h, np, v) } as i32;
        if r == 0 {
            break;
        }
    }
    r
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn EnumPropsA(h: u32, f: u32) -> i32 {
    enum_props(h, f, 0, false, false)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn EnumPropsW(h: u32, f: u32) -> i32 {
    enum_props(h, f, 0, false, true)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn EnumPropsExA(h: u32, f: u32, lp: u32) -> i32 {
    enum_props(h, f, lp, true, false)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn EnumPropsExW(h: u32, f: u32, lp: u32) -> i32 {
    enum_props(h, f, lp, true, true)
}

// ---- Desktops and window stations: "WinSta0" and its "Default" ----

const WINSTA: u32 = 0x00ed_0001;
const DESKTOP: u32 = 0x00ed_0002;

fn desktop(name: Vec<u8>) -> u32 {
    if name.is_empty() || name.eq_ignore_ascii_case(b"Default") { DESKTOP } else { fail(5, 0) }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn CreateDesktopA(n: u32, _d: u32, _m: u32, _f: u32, _a: u32, _s: u32) -> u32 {
    desktop(str_arg(n, false))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn CreateDesktopW(n: u32, _d: u32, _m: u32, _f: u32, _a: u32, _s: u32) -> u32 {
    desktop(str_arg(n, true))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn CreateDesktopExA(n: u32, _d: u32, _m: u32, _f: u32, _a: u32, _s: u32, _h: u32, _p: u32) -> u32 {
    desktop(str_arg(n, false))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn CreateDesktopExW(n: u32, _d: u32, _m: u32, _f: u32, _a: u32, _s: u32, _h: u32, _p: u32) -> u32 {
    desktop(str_arg(n, true))
}

/// EnumDesktops(A/W)(winsta, proc, lParam): "Default".
fn enum_desktops(f: u32, lp: u32, wide: bool, name: &[u8]) -> i32 {
    if f == 0 {
        return 0;
    }
    let mut a = name.to_vec();
    a.push(0);
    let mut w = crate::to_wide(name);
    w.push(0);
    crate::call4_2(f, if wide { w.as_ptr() as u32 } else { a.as_ptr() as u32 }, lp) as i32
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn EnumDesktopsA(_ws: u32, f: u32, lp: u32) -> i32 {
    enum_desktops(f, lp, false, b"Default")
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn EnumDesktopsW(_ws: u32, f: u32, lp: u32) -> i32 {
    enum_desktops(f, lp, true, b"Default")
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn EnumWindowStationsA(f: u32, lp: u32) -> i32 {
    enum_desktops(f, lp, false, b"WinSta0")
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn EnumWindowStationsW(f: u32, lp: u32) -> i32 {
    enum_desktops(f, lp, true, b"WinSta0")
}

fn winsta(name: Vec<u8>) -> u32 {
    if name.is_empty() || name.eq_ignore_ascii_case(b"WinSta0") { WINSTA } else { fail(2, 0) }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn OpenWindowStationA(n: u32, _i: i32, _a: u32) -> u32 {
    winsta(str_arg(n, false))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn OpenWindowStationW(n: u32, _i: i32, _a: u32) -> u32 {
    winsta(str_arg(n, true))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn CreateWindowStationA(n: u32, _f: u32, _a: u32, _s: u32) -> u32 {
    if str_arg(n, false).is_empty() { WINSTA } else { winsta(str_arg(n, false)) }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn CreateWindowStationW(n: u32, _f: u32, _a: u32, _s: u32) -> u32 {
    if str_arg(n, true).is_empty() { WINSTA } else { winsta(str_arg(n, true)) }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SetProcessWindowStation(h: u32) -> i32 {
    (h == WINSTA) as i32
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SetUserObjectInformationA(h: u32, _i: u32, _p: u32, _n: u32) -> i32 {
    (h == WINSTA || h == DESKTOP) as i32
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SetUserObjectInformationW(h: u32, i: u32, p: u32, n: u32) -> i32 {
    SetUserObjectInformationA(h, i, p, n)
}

/// GetUserObjectSecurity: an empty self-relative security descriptor
/// (everyone may do everything).
#[unsafe(no_mangle)]
pub extern "stdcall" fn GetUserObjectSecurity(h: u32, _si: u32, p: u32, n: u32, need: u32) -> i32 {
    if h != WINSTA && h != DESKTOP {
        return fail(6, 0);
    }
    if need != 0 {
        wr(need, 0, 20);
    }
    if p == 0 || n < 20 {
        return fail(122, 0);
    }
    let sd: [u8; 20] = [1, 0, 0x00, 0x80, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
    unsafe { core::ptr::copy_nonoverlapping(sd.as_ptr(), p as *mut u8, 20) };
    1
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SetUserObjectSecurity(h: u32, _si: u32, _p: u32) -> i32 {
    (h == WINSTA || h == DESKTOP) as i32
}

// ---- Cursors and icons ----

#[unsafe(no_mangle)]
pub extern "stdcall" fn CreateCursor(_hi: u32, x: i32, y: i32, w: i32, h: i32, and: *const u8, xor: *const u8) -> u32 {
    if and.is_null() || xor.is_null() {
        return 0;
    }
    crate::icon::create_cursor(w, h, (x, y), and, xor) as u32
}

/// LoadCursorFromFile(A/W): a .cur (or .ico) file.
fn cursor_file(path: Vec<u8>) -> u32 {
    match crate::emf::read_path(&path) {
        Some(d) => crate::icon::from_file(&d) as u32,
        None => fail(2, 0),
    }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn LoadCursorFromFileA(n: u32) -> u32 {
    cursor_file(str_arg(n, false))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn LoadCursorFromFileW(n: u32) -> u32 {
    cursor_file(str_arg(n, true))
}

/// GetIconInfoEx(A/W)(icon, ICONINFOEX): GetIconInfo's, no resource.
fn icon_info_ex(h: u32, p: u32, wide: bool) -> i32 {
    if p == 0 {
        return 0;
    }
    let size = if wide { 4 + 20 + 4 + 520 + 520 } else { 4 + 20 + 4 + 260 + 260 };
    unsafe { core::ptr::write_bytes((p + 4) as *mut u8, 0, size - 4) };
    u32_::GetIconInfo(h, p + 4)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetIconInfoExA(h: u32, p: u32) -> i32 {
    icon_info_ex(h, p, false)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetIconInfoExW(h: u32, p: u32) -> i32 {
    icon_info_ex(h, p, true)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn LookupIconIdFromDirectory(p: u32, f: i32) -> i32 {
    u32_::LookupIconIdFromDirectoryEx(p, f, 0, 0, 0)
}

/// PrivateExtractIcons(A/W)(file, index, cx, cy, icons, ids, n, flags):
/// an .ico or .cur file's icon (index 0); with no buffer, how many.
fn extract_icons(file: Vec<u8>, index: i32, icons: u32, ids: u32, n: u32) -> u32 {
    let Some(d) = crate::emf::read_path(&file) else { return 0 };
    let is_ico = d.len() >= 6 && d[0] == 0 && d[1] == 0 && (d[2] == 1 || d[2] == 2);
    if !is_ico {
        return 0;
    }
    if icons == 0 {
        return 1;
    }
    if n == 0 || index > 0 {
        return 0;
    }
    let h = crate::icon::from_file(&d) as u32;
    wr(icons, 0, h);
    if ids != 0 {
        wr(ids, 0, 0);
    }
    (h != 0) as u32
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn PrivateExtractIconsA(f: u32, i: i32, _cx: i32, _cy: i32, icons: u32, ids: u32, n: u32, _fl: u32) -> u32 {
    extract_icons(str_arg(f, false), i, icons, ids, n)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn PrivateExtractIconsW(f: u32, i: i32, _cx: i32, _cy: i32, icons: u32, ids: u32, n: u32, _fl: u32) -> u32 {
    extract_icons(str_arg(f, true), i, icons, ids, n)
}

/// InternalGetWindowIcon(hwnd, ICON_BIG 1 or ICON_SMALL 0): the window's
/// icon, else its class's.
#[unsafe(no_mangle)]
pub extern "stdcall" fn InternalGetWindowIcon(h: u32, t: u32) -> u32 {
    let i = u32_::SendMessageA(h, 0x007f, t, 0);
    if i != 0 {
        return i;
    }
    u32_::GetClassLongA(h, if t == 0 { -34 } else { -14 })
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SetSystemCursor(_c: u32, _id: u32) -> i32 {
    1
}

// ---- Display configuration: one display ----

#[unsafe(no_mangle)]
pub extern "stdcall" fn ChangeDisplaySettingsExA(_d: u32, m: u32, _h: u32, f: u32, _p: u32) -> i32 {
    u32_::ChangeDisplaySettingsA(m, f)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn ChangeDisplaySettingsExW(_d: u32, m: u32, _h: u32, f: u32, _p: u32) -> i32 {
    u32_::ChangeDisplaySettingsW(m, f)
}

/// GetDisplayConfigBufferSizes: one path, a source and a target mode.
#[unsafe(no_mangle)]
pub extern "stdcall" fn GetDisplayConfigBufferSizes(_f: u32, paths: u32, modes: u32) -> i32 {
    if paths == 0 || modes == 0 {
        return 87;
    }
    wr(paths, 0, 1);
    wr(modes, 0, 2);
    0
}

/// QueryDisplayConfig(flags, &paths, PATH_INFO, &modes, MODE_INFO,
/// &topology): the display at the screen's size, 60 Hz.
#[unsafe(no_mangle)]
pub extern "stdcall" fn QueryDisplayConfig(_f: u32, np: u32, paths: u32, nm: u32, modes: u32, topo: u32) -> i32 {
    if np == 0 || nm == 0 || paths == 0 || modes == 0 {
        return 87;
    }
    if rd(np, 0) < 1 || rd(nm, 0) < 2 {
        return 122;
    }
    let (w, h) = (u32_::GetSystemMetrics(0) as u32, u32_::GetSystemMetrics(1) as u32);
    unsafe {
        core::ptr::write_bytes(paths as *mut u8, 0, 72);
        core::ptr::write_bytes(modes as *mut u8, 0, 128);
    }
    // DISPLAYCONFIG_PATH_INFO: source (adapter LUID, id, mode index,
    // flags), target (LUID, id, mode index, technology, rotation,
    // scaling, refresh rate, scanline ordering, available, flags), flags.
    wr(paths, 8, 0);
    wr(paths, 12, 0);
    wr(paths, 16, 1);
    wr(paths, 28, 0);
    wr(paths, 32, 1);
    wr(paths, 36, 0xffff_fffe);
    wr(paths, 40, 1);
    wr(paths, 44, 1);
    wr(paths, 48, 60);
    wr(paths, 52, 1);
    wr(paths, 56, 1);
    wr(paths, 60, 1);
    wr(paths, 64, 1);
    wr(paths, 68, 1);
    // A source mode (type 1): width, height, pixel format (32 bpp: 4),
    // position.
    wr(modes, 0, 1);
    wr(modes, 4, 0);
    wr(modes, 16, w);
    wr(modes, 20, h);
    wr(modes, 24, 4);
    // A target mode (type 2): its video signal (pixel rate, refresh
    // rates, the active and total sizes).
    let t = modes + 64;
    wr(t, 0, 2);
    wr(t, 4, 0);
    let rate = w * h * 60;
    wr(t, 16, rate);
    wr(t, 24, 60);
    wr(t, 28, 1);
    wr(t, 32, 60);
    wr(t, 36, 1);
    wr(t, 40, w);
    wr(t, 44, h);
    wr(t, 48, w);
    wr(t, 52, h);
    wr(np, 0, 1);
    wr(nm, 0, 2);
    if topo != 0 {
        wr(topo, 0, 1);
    }
    0
}

/// DisplayConfigGetDeviceInfo: the source's GDI name ("\\.\DISPLAY1")
/// and the target's ("rs2 display"); others ERROR_NOT_SUPPORTED.
#[unsafe(no_mangle)]
pub extern "stdcall" fn DisplayConfigGetDeviceInfo(p: u32) -> i32 {
    if p == 0 {
        return 87;
    }
    match rd(p, 0) {
        1 => {
            crate::copy_out_w(&crate::to_wide(b"\\\\.\\DISPLAY1"), (p + 20) as *mut u16, 32);
            0
        }
        2 => {
            unsafe { core::ptr::write_bytes((p + 20) as *mut u8, 0, 400) };
            crate::copy_out_w(&crate::to_wide(b"rs2 display"), (p + 36) as *mut u16, 64);
            0
        }
        _ => 50,
    }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn DisplayConfigSetDeviceInfo(_p: u32) -> i32 {
    50
}

/// SetDisplayConfig: validation passes (SDC_VALIDATE 0x40); changes are
/// not supported.
#[unsafe(no_mangle)]
pub extern "stdcall" fn SetDisplayConfig(_np: u32, _p: u32, _nm: u32, _m: u32, f: u32) -> i32 {
    if f & 0x40 != 0 { 0 } else { 50 }
}

/// GetAutoRotationState: no sensor (AR_NOSENSOR 0x10).
#[unsafe(no_mangle)]
pub extern "stdcall" fn GetAutoRotationState(p: u32) -> i32 {
    if p == 0 {
        return 0;
    }
    wr(p, 0, 0x10);
    1
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetDisplayAutoRotationPreferences(p: u32) -> i32 {
    if p == 0 {
        return 0;
    }
    wr(p, 0, kept("rotation", 0).unwrap_or(0));
    1
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SetDisplayAutoRotationPreferences(o: u32) -> i32 {
    keep("rotation", 0, o);
    1
}

// ---- The rest ----

#[unsafe(no_mangle)]
pub extern "stdcall" fn SetDebugErrorLevel(_l: u32) {}

#[unsafe(no_mangle)]
pub extern "stdcall" fn IsWow64Message() -> i32 {
    0
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn IsThreadDesktopComposited() -> i32 {
    0
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn DisableProcessWindowsGhosting() {}

#[unsafe(no_mangle)]
pub extern "stdcall" fn IsImmersiveProcess(_p: u32) -> i32 {
    0
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetWindowFeedbackSetting(_h: u32, _f: u32, _fl: u32, _n: u32, _c: u32) -> i32 {
    0
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SetWindowFeedbackSetting(h: u32, _f: u32, _fl: u32, _n: u32, _c: u32) -> i32 {
    (wnd::wnd(hw(h)).is_some()) as i32
}

/// The old IME calls (WINNLS, IMP): no IME.
#[unsafe(no_mangle)]
pub extern "stdcall" fn WINNLSEnableIME(_h: u32, _on: i32) -> i32 {
    0
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn WINNLSGetEnableStatus(_h: u32) -> i32 {
    0
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn WINNLSGetIMEHotkey(_h: u32) -> u32 {
    0
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SendIMEMessageExA(_h: u32, _l: u32) -> u32 {
    0
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SendIMEMessageExW(_h: u32, _l: u32) -> u32 {
    0
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn IMPGetIMEA(_h: u32, _p: u32) -> i32 {
    0
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn IMPGetIMEW(_h: u32, _p: u32) -> i32 {
    0
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn IMPQueryIMEA(_h: u32, _p: u32) -> i32 {
    0
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn IMPQueryIMEW(_h: u32, _p: u32) -> i32 {
    0
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn IMPSetIMEA(_h: u32, _p: u32) -> i32 {
    0
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn IMPSetIMEW(_h: u32, _p: u32) -> i32 {
    0
}


/// MB_GetString(i): the message box buttons' names (OK, Cancel, Abort,
/// Retry, Ignore, Yes, No, Close, Help, Try Again, Continue).
#[unsafe(no_mangle)]
pub extern "stdcall" fn MB_GetString(i: u32) -> u32 {
    static NAMES: [&[u16]; 11] = [
        &[b'O' as u16, b'K' as u16, 0],
        &[b'C' as u16, b'a' as u16, b'n' as u16, b'c' as u16, b'e' as u16, b'l' as u16, 0],
        &[b'&' as u16, b'A' as u16, b'b' as u16, b'o' as u16, b'r' as u16, b't' as u16, 0],
        &[b'&' as u16, b'R' as u16, b'e' as u16, b't' as u16, b'r' as u16, b'y' as u16, 0],
        &[b'&' as u16, b'I' as u16, b'g' as u16, b'n' as u16, b'o' as u16, b'r' as u16, b'e' as u16, 0],
        &[b'&' as u16, b'Y' as u16, b'e' as u16, b's' as u16, 0],
        &[b'&' as u16, b'N' as u16, b'o' as u16, 0],
        &[b'&' as u16, b'C' as u16, b'l' as u16, b'o' as u16, b's' as u16, b'e' as u16, 0],
        &[b'H' as u16, b'e' as u16, b'l' as u16, b'p' as u16, 0],
        &[b'&' as u16, b'T' as u16, b'r' as u16, b'y' as u16, b' ' as u16, b'A' as u16, b'g' as u16, b'a' as u16, b'i' as u16, b'n' as u16, 0],
        &[b'&' as u16, b'C' as u16, b'o' as u16, b'n' as u16, b't' as u16, b'i' as u16, b'n' as u16, b'u' as u16, b'e' as u16, 0],
    ];
    NAMES.get(i as usize).map_or(0, |s| s.as_ptr() as u32)
}
