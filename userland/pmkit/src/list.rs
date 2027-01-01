//! A list with columns: a header (a click sorts, dragging an edge sizes),
//! rows with one selected, scrolled by the window's scroll bars. The rows'
//! text is made anew at each refresh; the selection keeps to its key.
//! (The Task Manager's and the Containers window's.)

use alloc::vec::Vec;

use crate::gpi;
use crate::*;

pub struct Column {
    pub title: &'static [u8],
    pub width: i32,
    /// Numbers: at the right, and sorted from the largest at first.
    pub right: bool,
}

pub const fn col(title: &'static [u8], width: i32, right: bool) -> Column {
    Column { title, width, right }
}

#[derive(Clone, PartialEq)]
pub enum Cell {
    Text(Vec<u8>),
    /// A number and how it is written.
    Num(u64, Vec<u8>),
}

impl Cell {
    pub fn text(&self) -> &[u8] {
        match self {
            Cell::Text(t) | Cell::Num(_, t) => t,
        }
    }
    fn cmp(&self, o: &Cell) -> core::cmp::Ordering {
        match (self, o) {
            (Cell::Num(a, _), Cell::Num(b, _)) => a.cmp(b),
            (a, b) => a.text().to_ascii_uppercase().cmp(&b.text().to_ascii_uppercase()),
        }
    }
}

pub struct Row {
    /// What the row is about (a process ID, a window list handle).
    pub key: u32,
    pub cells: Vec<Cell>,
}

pub struct List {
    pub cols: Vec<Column>,
    pub rows: Vec<Row>,
    pub sort: usize,
    pub down: bool,
    pub selected: Option<u32>,
    /// First row shown, and pels scrolled to the right.
    pub top: usize,
    pub left: i32,
}

const PAD: i32 = 6;
/// Pels at a column's edge that size it.
const GRIP: i32 = 4;

pub enum Hit {
    Nothing,
    Header(usize),
    Edge(usize),
    Row(usize),
}

impl List {
    pub const fn new(sort: usize, down: bool) -> List {
        List { cols: Vec::new(), rows: Vec::new(), sort, down, selected: None, top: 0, left: 0 }
    }

    pub fn width(&self) -> i32 {
        self.cols.iter().map(|c| c.width).sum()
    }

    /// Put new rows in.
    pub fn set(&mut self, rows: Vec<Row>) {
        self.rows = rows;
        self.order();
        if self.index().is_none() {
            self.selected = None;
        }
    }

    fn order(&mut self) {
        let (s, down) = (self.sort, self.down);
        self.rows.sort_by(|a, b| {
            let o = a.cells[s].cmp(&b.cells[s]);
            (if down { o.reverse() } else { o }).then(a.key.cmp(&b.key))
        });
    }

    pub fn sort_by(&mut self, c: usize) {
        self.down = if c == self.sort { !self.down } else { self.cols[c].right };
        self.sort = c;
        self.order();
    }

    /// The selected row.
    pub fn index(&self) -> Option<usize> {
        self.selected.and_then(|k| self.rows.iter().position(|r| r.key == k))
    }

    pub fn select(&mut self, i: usize) {
        self.selected = self.rows.get(i).map(|r| r.key);
    }

    /// Rows a rectangle has room for under the header.
    pub fn page(r: &RectL, line: i32) -> usize {
        ((r.height() - line - 2) / line).max(1) as usize
    }

    /// Keep the scroll position within the list.
    pub fn clamp(&mut self, r: &RectL, line: i32) {
        self.top = self.top.min(self.rows.len().saturating_sub(Self::page(r, line)));
        self.left = self.left.clamp(0, (self.width() - r.width()).max(0));
    }

    /// Scroll the selected row into view.
    pub fn reveal(&mut self, r: &RectL, line: i32) {
        let n = Self::page(r, line);
        if let Some(i) = self.index() {
            self.top = self.top.clamp((i + 1).saturating_sub(n), i);
        }
        self.clamp(r, line);
    }

    /// A cursor key; true if it was one.
    pub fn key(&mut self, vk: u16, r: &RectL, line: i32) -> bool {
        let last = self.rows.len().saturating_sub(1);
        let page = Self::page(r, line);
        let at = self.index();
        let i = match vk {
            VK_UP => at.map_or(0, |i| i.saturating_sub(1)),
            VK_DOWN => at.map_or(0, |i| i + 1),
            VK_PAGEUP => at.map_or(0, |i| i.saturating_sub(page)),
            VK_PAGEDOWN => at.map_or(0, |i| i + page),
            VK_HOME => 0,
            VK_END => last,
            VK_LEFT | VK_RIGHT => {
                self.left += if vk == VK_LEFT { -24 } else { 24 };
                self.clamp(r, line);
                return true;
            }
            _ => return false,
        };
        self.select(i.min(last));
        self.reveal(r, line);
        true
    }

    /// Select the next row whose first column starts with a letter.
    pub fn letter(&mut self, c: u8) -> bool {
        let n = self.rows.len();
        let from = self.index().map_or(0, |i| i + 1);
        let hit = (0..n).map(|k| (from + k) % n).find(|&i| self.rows[i].cells[0].text().first().is_some_and(|x| x.eq_ignore_ascii_case(&c)));
        if let Some(i) = hit {
            self.select(i);
        }
        hit.is_some()
    }

    pub fn hit(&self, r: &RectL, line: i32, x: i32, y: i32) -> Hit {
        if !r.contains(x, y) {
            return Hit::Nothing;
        }
        if y >= r.t - line - 2 {
            let mut edge = r.l - self.left;
            let mut inside = None;
            for (i, c) in self.cols.iter().enumerate() {
                if inside.is_none() && x < edge + c.width {
                    inside = Some(i);
                }
                edge += c.width;
                if (x - edge).abs() <= GRIP {
                    return Hit::Edge(i);
                }
            }
            return inside.map_or(Hit::Nothing, Hit::Header);
        }
        let i = self.top + ((r.t - line - 2 - 1 - y) / line) as usize;
        if i < self.rows.len() { Hit::Row(i) } else { Hit::Nothing }
    }

    /// Draw into `r`; `font` is its height and descender.
    pub fn draw(&self, hps: u32, r: &RectL, line: i32, desc: i32, colors: &Colors) {
        gpi::fill(hps, *r, colors.window);
        let head = RectL::new(r.l, r.t - line - 2, r.r, r.t);
        let rows = self.rows.iter().skip(self.top).take((head.b - r.b) as usize / line as usize + 1).enumerate();
        for (k, row) in rows {
            let t = head.b - k as i32 * line;
            let chosen = self.selected == Some(row.key);
            if chosen {
                gpi::fill(hps, RectL::new(r.l, (t - line).max(r.b), r.r, t), colors.hilite);
            }
            let ink = if chosen { colors.hilite_text } else { colors.text };
            self.cells(hps, r, |i| row.cells[i].text(), t - line + 1 + desc, ink);
        }
        gpi::fill(hps, head, colors.face);
        let mut x = r.l - self.left;
        for c in &self.cols {
            let b = RectL::new(x, head.b, x + c.width, head.t);
            gpi::bevel(hps, b, colors.light, colors.dark, 1);
            x += c.width;
        }
        self.cells(hps, r, |i| self.cols[i].title, head.b + 2 + desc, colors.text);
        // The sorted column's arrow.
        let x1 = r.l - self.left + self.cols[..self.sort].iter().map(|c| c.width).sum::<i32>();
        let c = &self.cols[self.sort];
        let ax = if c.right { x1 + 8 } else { x1 + c.width - 9 };
        let ay = (head.b + head.t) / 2;
        let d = if self.down { -1 } else { 1 };
        gpi::color(hps, colors.text);
        for k in 0..4 {
            gpi::line(hps, ax - k, ay + d * (2 - k), ax + k, ay + d * (2 - k));
        }
    }

    /// A line of text, each cell cut to its column.
    fn cells<'a>(&self, hps: u32, r: &RectL, text: impl Fn(usize) -> &'a [u8], y: i32, ink: i32) {
        let mut x = r.l - self.left;
        for (i, c) in self.cols.iter().enumerate() {
            let (l, right) = (x, x + c.width);
            x = right;
            if right <= r.l || l >= r.r {
                continue;
            }
            let t = text(i);
            let room = c.width - 2 * PAD;
            let (t, w) = fit(hps, t, room);
            let at = if c.right { right - PAD - w } else { l + PAD };
            gpi::text_at(hps, at, y, &t, ink);
        }
    }
}

/// A list's two scroll bars, children of the window it is drawn in.
#[derive(Clone, Copy)]
pub struct Bars(pub [u32; 2]);

impl Bars {
    pub const fn none() -> Bars {
        Bars([0; 2])
    }

    pub fn create(client: u32, vertical: u32, horizontal: u32) -> Bars {
        Bars([(vertical, SBS_VERT), (horizontal, SBS_HORZ)].map(|(id, style)| unsafe {
            WinCreateWindow(client, 0xffff_0000 | WC_SCROLLBAR as u32, b"\0".as_ptr(), style, 0, 0, 10, 10, client, HWND_TOP, id, core::ptr::null(), core::ptr::null())
        }))
    }

    pub fn hide(&self) {
        for b in self.0 {
            unsafe { WinShowWindow(b, 0) };
        }
    }

    /// The list's area within `full`, without the scroll bars it needs.
    pub fn rect(l: &List, full: &RectL, line: i32) -> RectL {
        let (cx, cy) = unsafe { (WinQuerySysValue(HWND_DESKTOP, SV_CXVSCROLL), WinQuerySysValue(HWND_DESKTOP, SV_CYHSCROLL)) };
        let mut r = *full;
        let fits = |r: &RectL| l.rows.len() <= List::page(r, line);
        let mut v = !fits(&r);
        let h = l.width() > r.width() - if v { cx } else { 0 };
        if h {
            r.b += cy;
            v = v || !fits(&r);
        }
        if v {
            r.r -= cx;
        }
        r
    }

    /// Put the scroll bars where they belong and set them.
    pub fn arrange(&self, l: &mut List, full: &RectL, line: i32) {
        let r = Self::rect(l, full, line);
        l.clamp(&r, line);
        let page = List::page(&r, line) as i32;
        let place = |b: u32, on: bool, r: RectL, pos: i32, seen: i32, all: i32| unsafe {
            if on {
                let s = window_pos(b);
                if (s.x, s.y, s.cx, s.cy) != (r.l, r.b, r.width(), r.height()) {
                    WinSetWindowPos(b, 0, r.l, r.b, r.width(), r.height(), SWP_SIZE | SWP_MOVE);
                }
                send(b, SBM_SETSCROLLBAR, pos as u32, mp(0, (all - seen).max(0) as u32));
                send(b, SBM_SETTHUMBSIZE, mp(seen as u32, all as u32), 0);
            }
            if (WinIsWindowVisible(b) != 0) != on {
                WinShowWindow(b, on as u32);
            }
        };
        place(self.0[0], r.r < full.r, RectL::new(r.r, r.b, full.r, r.t), l.top as i32, page, l.rows.len() as i32);
        place(self.0[1], r.b > full.b, RectL::new(r.l, full.b, r.r, r.b), l.left, r.width(), l.width());
    }

    /// A scroll bar's message (`cmd` and `pos` of its mp2); arrange after it.
    pub fn scroll(l: &mut List, full: &RectL, line: i32, vertical: bool, cmd: u32, pos: i32) {
        let r = Self::rect(l, full, line);
        let page = if vertical { List::page(&r, line) as i32 } else { r.width() };
        let step = if vertical { 1 } else { 24 };
        let at = if vertical { l.top as i32 } else { l.left };
        let to = match cmd {
            SB_LINEUP => at - step,
            SB_LINEDOWN => at + step,
            3 => at - page,
            4 => at + page,
            // SB_SLIDERTRACK, SB_SLIDERPOSITION.
            5 | 6 => pos,
            _ => return,
        }
        .max(0);
        if vertical {
            l.top = to as usize;
        } else {
            l.left = to;
        }
    }
}

/// Text cut (with an ellipsis) to a width, and its width.
fn fit(hps: u32, t: &[u8], room: i32) -> (Vec<u8>, i32) {
    let w = gpi::text_width(hps, t);
    if w <= room || t.is_empty() {
        return (t.to_vec(), w);
    }
    // The longest beginning that fits, by halving.
    let (mut lo, mut hi) = (0, t.len());
    while lo + 1 < hi {
        let mid = (lo + hi) / 2;
        if gpi::text_width(hps, &[&t[..mid], b"..."].concat()) <= room {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    if lo == 0 {
        return (Vec::new(), 0);
    }
    let s = [&t[..lo], b"..."].concat();
    let w = gpi::text_width(hps, &s);
    (s, w)
}

/// The system's colours (RGB).
pub struct Colors {
    pub window: i32,
    pub text: i32,
    pub face: i32,
    pub light: i32,
    pub dark: i32,
    pub hilite: i32,
    pub hilite_text: i32,
}

impl Colors {
    pub fn system() -> Colors {
        let c = |i| unsafe { WinQuerySysColor(HWND_DESKTOP, i, 0) };
        Colors {
            window: c(SYSCLR_WINDOW),
            text: c(SYSCLR_WINDOWTEXT),
            face: c(SYSCLR_DIALOGBACKGROUND),
            light: c(SYSCLR_BUTTONLIGHT),
            dark: c(SYSCLR_BUTTONDARK),
            hilite: c(SYSCLR_HILITEBACKGROUND),
            hilite_text: c(SYSCLR_HILITEFOREGROUND),
        }
    }
}
