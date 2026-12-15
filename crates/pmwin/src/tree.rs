//! The window tree.

use alloc::collections::{BTreeMap, BTreeSet};
use alloc::vec::Vec;

use gpi::{Point, Rect};

use crate::region::Region;
use crate::ws;

pub type Hwnd = u32;


pub const HWND_DESKTOP: Hwnd = 1;
pub const HWND_OBJECT: Hwnd = 2;

pub struct Window {
    pub hwnd: Hwnd,
    /// 0 for the desktop and the object window.
    pub parent: Hwnd,
    pub owner: Hwnd,
    pub class: u32,
    pub style: u32,
    pub id: u32,
    /// Position relative to the parent's origin, and size.
    pub x: i32,
    pub y: i32,
    pub cx: i32,
    pub cy: i32,
    pub text: Vec<u8>,
    /// Children, bottom of the z-order first.
    pub children: Vec<Hwnd>,
    /// Area that needs painting, in window coordinates.
    pub update: Region,
    /// Message queue that owns the window.
    pub queue: u32,
    /// Window procedure.
    pub proc_: u32,
    /// Window words (QWL_USER and the class's extra bytes, as u32s).
    pub words: Vec<u32>,
    /// Part of the update region the PM server has already painted with
    /// a placeholder while the window's thread does not respond.
    pub ghost: Region,
    /// Bumped whenever the window's own thread validates (WinBeginPaint,
    /// WinValidateRect/Region): WinDispatchMsg can tell a window that
    /// ignored WM_PAINT from one that painted while more was invalidated.
    pub validated: u32,
    /// WinSetClipRegion's region (window coordinates): the window draws
    /// only there (as IBM's, it clips the window's own drawing: siblings,
    /// children and hit testing still see its rectangle).
    pub shape: Option<Region>,
    /// The shape is a Windows window region (Rs2WinSetWindowRgn, for
    /// SetWindowRgn): its parent, its siblings and hit testing see only
    /// the shape, and it clips the window's children too.
    pub win_region: bool,
    /// Kept above its siblings that are not (Rs2WinSetTopmost, for
    /// W32USER's WS_EX_TOPMOST and HWND_TOPMOST).
    pub topmost: bool,
}

impl Window {
    pub fn rect(&self) -> Rect {
        Rect::new(0, 0, self.cx, self.cy)
    }

    /// The window's area in its own coordinates (its clip region, else
    /// its rectangle).
    pub fn area(&self) -> Region {
        let mut g = Region::from_rect(self.rect());
        if let Some(s) = &self.shape {
            g = clip_to(&g, &s.rects);
        }
        g
    }

    pub fn visible_style(&self) -> bool {
        self.style & ws::VISIBLE != 0
    }
}

/// The parts of `g` inside any of `rects`.
fn clip_to(g: &Region, rects: &[Rect]) -> Region {
    let mut out = Region::new();
    for r in rects {
        let mut t = g.clone();
        t.intersect(r);
        for x in t.rects {
            out.add(x);
        }
    }
    out
}

impl Desktop {
    /// A window's area on the screen (its clip region, else its
    /// rectangle).
    fn screen_area(&self, h: Hwnd) -> Region {
        let Some(w) = self.get(h) else { return Region::new() };
        let mut g = w.area();
        let o = self.origin(h);
        g.offset(o.x, o.y);
        g
    }

    /// What a window hides of what is below it and takes for hit
    /// testing, on the screen: its rectangle, or its shape when that is a
    /// Windows window region.
    pub fn cover(&self, h: Hwnd) -> Region {
        match self.get(h) {
            Some(w) if w.win_region && w.shape.is_some() => self.screen_area(h),
            _ => Region::from_rect(self.screen_rect(h)),
        }
    }

    /// Whether a device point is on a window (`cover`).
    pub fn covers(&self, h: Hwnd, p: Point) -> bool {
        self.screen_rect(h).contains(p) && self.get(h).is_some_and(|w| !w.win_region || w.shape.as_ref().is_none_or(|_| self.screen_area(h).rects.iter().any(|r| r.contains(p))))
    }

    /// WinSetClipRegion: the window draws only in `shape`
    /// (window coordinates; None: all of it); `win_region`: a Windows
    /// window region (`Window::win_region`).
    pub fn set_shape(&mut self, h: Hwnd, shape: Option<Region>, win_region: bool) {
        let r = self.screen_rect(h);
        let showing = self.is_showing(h);
        let above = self.above_painted(h);
        if let Some(w) = self.windows.get_mut(&h) {
            w.shape = shape;
            w.win_region = win_region;
        }
        self.generation = self.generation.wrapping_add(1);
        if showing {
            self.invalidate_screen_below(r, &above);
        }
    }
}

pub struct Desktop {
    windows: BTreeMap<Hwnd, Window>,
    next: Hwnd,
    /// Queues with windows that got something to paint since the set was
    /// last taken (their threads must be woken).
    wake: BTreeSet<u32>,
    /// Bumped whenever window positions, sizes, z-order or visibility
    /// change (visible regions computed before are stale).
    pub generation: u32,
    /// A top-level window kept below all others (a desktop shell's
    /// desktop; 0: none): it never comes to the top, and windows sent to
    /// the bottom go just above it.
    pub pinned: Hwnd,
    /// Windows that may have an update region (every window that has one
    /// is here; some here have none any more): what `painting` looks at,
    /// instead of every window (Delphi's IDE has thousands).
    to_paint: BTreeSet<Hwnd>,
    /// While set, changes of windows invalidate nothing (SWP_NOREDRAW).
    pub quiet: bool,
}

impl Desktop {
    /// A desktop of `w` x `h` pixels with the desktop and object windows.
    pub fn new(w: i32, h: i32) -> Desktop {
        let mut d = Desktop { windows: BTreeMap::new(), next: 3, wake: BTreeSet::new(), generation: 0, pinned: 0, to_paint: BTreeSet::new(), quiet: false };
        d.to_paint.insert(HWND_DESKTOP);
        for (hwnd, style, cx, cy) in [(HWND_DESKTOP, ws::VISIBLE | ws::CLIPCHILDREN, w, h), (HWND_OBJECT, 0, 0, 0)] {
            d.windows.insert(hwnd, Window {
                hwnd,
                parent: 0,
                owner: 0,
                class: 0,
                style,
                id: 0,
                x: 0,
                y: 0,
                cx,
                cy,
                text: Vec::new(),
                children: Vec::new(),
                update: Region::from_rect(Rect::new(0, 0, cx, cy)),
                queue: 0,
                proc_: 0,
                words: Vec::new(),
                ghost: Region::new(),
                validated: 0,
                shape: None,
                win_region: false,
                topmost: false,
            });
        }
        d
    }

    pub fn wake_pending(&self) -> bool {
        !self.wake.is_empty()
    }

    /// Take the set of queues to wake (see `wake`).
    pub fn take_wake(&mut self) -> BTreeSet<u32> {
        core::mem::take(&mut self.wake)
    }

    /// Note that a window got something to paint.
    fn dirty(&mut self, h: Hwnd) {
        if let Some(w) = self.windows.get(&h) {
            if !w.update.is_empty() {
                self.wake.insert(w.queue);
                self.to_paint.insert(h);
            }
        }
    }

    /// Note that a window's update region was set from outside (it may
    /// have become non-empty).
    pub fn note_update(&mut self, h: Hwnd) {
        if self.windows.get(&h).is_some_and(|w| !w.update.is_empty()) {
            self.to_paint.insert(h);
        }
    }

    /// The windows with an update region (dropping the ones noted that
    /// have none any more or are gone).
    pub fn with_update(&mut self) -> impl Iterator<Item = &Window> {
        let windows = &self.windows;
        self.to_paint.retain(|h| windows.get(h).is_some_and(|w| !w.update.is_empty()));
        self.to_paint.iter().filter_map(|h| self.windows.get(h))
    }

    pub fn all_mut(&mut self) -> impl Iterator<Item = &mut Window> {
        self.windows.values_mut()
    }

    pub fn get(&self, h: Hwnd) -> Option<&Window> {
        self.windows.get(&h)
    }

    pub fn get_mut(&mut self, h: Hwnd) -> Option<&mut Window> {
        self.windows.get_mut(&h)
    }

    pub fn exists(&self, h: Hwnd) -> bool {
        self.windows.contains_key(&h)
    }

    pub fn all(&self) -> impl Iterator<Item = &Window> {
        self.windows.values()
    }

    /// Create a window on top of its siblings.
    #[allow(clippy::too_many_arguments)]
    pub fn create(&mut self, parent: Hwnd, owner: Hwnd, class: u32, style: u32, pos: Rect, id: u32, queue: u32, proc_: u32, words: usize) -> Option<Hwnd> {
        if !self.exists(parent) {
            return None;
        }
        let hwnd = self.next;
        self.next += 1;
        self.windows.insert(hwnd, Window {
            hwnd,
            parent,
            owner,
            class,
            style,
            id,
            x: pos.left,
            y: pos.bottom,
            cx: pos.width().max(0),
            cy: pos.height().max(0),
            text: Vec::new(),
            children: Vec::new(),
            update: Region::from_rect(Rect::new(0, 0, pos.width().max(0), pos.height().max(0))),
            queue,
            proc_,
            words: alloc::vec![0; words],
            ghost: Region::new(),
            validated: 0,
            shape: None,
            win_region: false,
            topmost: false,
        });
        self.windows.get_mut(&parent)?.children.push(hwnd);
        self.keep_topmost(parent);
        // Only a window that shows needs painting (Desktop::invalidate):
        // one created hidden, or inside a hidden window, paints when shown.
        if !self.is_showing(hwnd) {
            self.windows.get_mut(&hwnd)?.update = Region::new();
        }
        self.generation = self.generation.wrapping_add(1);
        self.wake.insert(queue);
        self.note_update(hwnd);
        Some(hwnd)
    }

    /// Remove a window and its descendants; returns them, children first.
    pub fn destroy(&mut self, h: Hwnd) -> Vec<Hwnd> {
        let mut out = Vec::new();
        self.collect(h, &mut out);
        if let Some(p) = self.get(h).map(|w| w.parent) {
            if let Some(pw) = self.windows.get_mut(&p) {
                pw.children.retain(|&c| c != h);
            }
        }
        for c in &out {
            self.windows.remove(c);
        }
        if out.contains(&self.pinned) {
            self.pinned = 0;
        }
        self.generation = self.generation.wrapping_add(1);
        out
    }

    fn collect(&self, h: Hwnd, out: &mut Vec<Hwnd>) {
        if let Some(w) = self.get(h) {
            for &c in &w.children {
                self.collect(c, out);
            }
            out.push(h);
        }
    }

    /// Device position of the window's origin (bottom-left).
    pub fn origin(&self, h: Hwnd) -> Point {
        let mut p = Point::new(0, 0);
        let mut cur = h;
        while let Some(w) = self.get(cur) {
            p.x += w.x;
            p.y += w.y;
            cur = w.parent;
        }
        p
    }

    pub fn screen_rect(&self, h: Hwnd) -> Rect {
        let o = self.origin(h);
        self.get(h).map_or(Rect::default(), |w| Rect::new(o.x, o.y, o.x + w.cx, o.y + w.cy))
    }

    /// Visible itself and through all its ancestors up to the desktop.
    pub fn is_showing(&self, h: Hwnd) -> bool {
        let mut cur = h;
        loop {
            let Some(w) = self.get(cur) else { return false };
            if !w.visible_style() {
                return false;
            }
            if cur == HWND_DESKTOP {
                return true;
            }
            if w.parent == 0 {
                return false;
            }
            cur = w.parent;
        }
    }

    /// The part of the window that can be seen, in device coordinates:
    /// clipped to its ancestors, minus siblings above it at every level
    /// (below the desktop only for windows with WS_CLIPSIBLINGS: as in
    /// PM, the others draw over their siblings), and minus its own
    /// visible children if `clip_children`.
    pub fn visible_region(&self, h: Hwnd, clip_children: bool) -> Region {
        if !self.is_showing(h) {
            return Region::new();
        }
        let mut g = self.screen_area(h);
        let mut cur = h;
        while let Some(w) = self.get(cur) {
            let Some(p) = self.get(w.parent) else { break };
            g.intersect(&self.screen_rect(w.parent));
            if p.win_region && p.shape.is_some() {
                g = clip_to(&g, &self.screen_area(w.parent).rects);
            }
            if w.parent != HWND_DESKTOP && w.style & crate::ws::CLIPSIBLINGS == 0 {
                cur = w.parent;
                continue;
            }
            let above = p.children.iter().skip_while(|&&c| c != cur).skip(1);
            for &s in above {
                if self.get(s).is_some_and(|x| x.visible_style() && x.style & crate::ws::TRANSPARENT == 0) {
                    for r in self.cover(s).rects {
                        g.subtract(&r);
                    }
                }
            }
            cur = w.parent;
        }
        if clip_children {
            for &c in &self.get(h).map_or(Vec::new(), |w| w.children.clone()) {
                if self.get(c).is_some_and(|x| x.visible_style() && x.style & crate::ws::TRANSPARENT == 0) {
                    for r in self.cover(c).rects {
                        g.subtract(&r);
                    }
                }
            }
        }
        g
    }

    /// Take the window's update region (WinBeginPaint): it becomes valid.
    pub fn take_update(&mut self, h: Hwnd) -> Region {
        let Some(w) = self.windows.get_mut(&h) else { return Region::new() };
        w.validated = w.validated.wrapping_add(1);
        core::mem::take(&mut w.update)
    }

    /// Validate a window rectangle (window coordinates; None = all).
    pub fn validate(&mut self, h: Hwnd, r: Option<Rect>) {
        let Some(w) = self.windows.get_mut(&h) else { return };
        w.validated = w.validated.wrapping_add(1);
        match r {
            Some(r) => w.update.subtract(&r),
            None => w.update = Region::new(),
        }
    }

    /// After a WM_PAINT was dispatched: a window that did not validate
    /// anything since `before` (its `validated` then) ignored it, and its
    /// update region goes so it does not get WM_PAINT forever. A window
    /// that painted keeps what was invalidated meanwhile (by another
    /// thread moving a window off it, say): that gets a WM_PAINT of its
    /// own.
    pub fn end_dispatch_paint(&mut self, h: Hwnd, before: u32) {
        let Some(w) = self.windows.get_mut(&h) else { return };
        if w.validated == before {
            w.update = Region::new();
            w.ghost = Region::new();
        }
    }

    /// Mark a window rectangle (window coordinates; None = all) for
    /// repainting. A window that does not show (hidden, or in a hidden
    /// window) gets nothing, as in IBM's CalcUpdate (IntersectWithParents
    /// fails on a parent without WS_VISIBLE): showing it repaints it all
    /// anyway. So WinUpdateWindow on it sends no WM_PAINT: HyperACCESS
    /// Lite updates its terminal window in its WM_CREATE, inside a frame
    /// not shown yet, before it has stored its instance data.
    pub fn invalidate(&mut self, h: Hwnd, r: Option<Rect>, children: bool) {
        if self.quiet || !self.is_showing(h) {
            return;
        }
        let Some(w) = self.windows.get_mut(&h) else { return };
        let r = r.unwrap_or(w.rect()).intersect(&w.rect());
        w.update.add(r);
        // Drawn over since: a placeholder there is gone too.
        w.ghost.subtract(&r);
        self.dirty(h);
        let Some(w) = self.windows.get(&h) else { return };
        // Children are included when asked, and also otherwise unless the
        // window clips them (PM's WinInvalidateRect): a parent without
        // WS_CLIPCHILDREN paints over them, so they must paint again, as
        // must transparent children, which the parent never clips.
        // What such a parent paints over is its children's descendants
        // too, also inside a child that clips its own (Borland's IDE: an
        // MDI client without WS_CLIPCHILDREN around a document frame that
        // has it), so below it the whole subtree paints again.
        let clips = !children && w.style & crate::ws::CLIPCHILDREN != 0;
        let all = children || w.style & crate::ws::CLIPCHILDREN == 0;
        let kids = w.children.clone();
        for c in kids {
            let Some(cw) = self.get(c) else { continue };
            if clips && cw.style & crate::ws::TRANSPARENT == 0 {
                continue;
            }
            let local = r.offset(-cw.x, -cw.y);
            if !local.intersect(&cw.rect()).is_empty() {
                self.invalidate(c, Some(local), all);
            }
        }
    }

    /// Mark a device rectangle for repainting in every showing window
    /// that can be seen there (a window shown, hidden, moved or destroyed
    /// there: what it uncovers, and itself where it now shows), as IBM's
    /// PM does: each window only in its visible region (clipped by its
    /// ancestors and by the siblings above it, as it paints), so a window
    /// above the area (a tool palette over its own window) is not
    /// repainted.
    pub fn invalidate_screen(&mut self, r: Rect) {
        self.invalidate_screen_below(r, &BTreeSet::new());
    }

    /// The windows above `h` in the z-order (and their descendants): the
    /// siblings above it and above each of its ancestors. What happens to
    /// `h` (moved, shown, hidden, destroyed) never uncovers them.
    pub fn above(&self, h: Hwnd) -> BTreeSet<Hwnd> {
        let mut out = BTreeSet::new();
        let mut cur = h;
        while let Some(w) = self.get(cur) {
            let Some(p) = self.get(w.parent) else { break };
            for &s in p.children.iter().skip_while(|&&c| c != cur).skip(1) {
                let mut sub = Vec::new();
                self.collect(s, &mut sub);
                out.extend(sub);
            }
            cur = w.parent;
        }
        out
    }

    /// The windows above `h` that are not painted over where `h` now
    /// shows: Desktop::above, less its own siblings when it does not clip
    /// them (WS_CLIPSIBLINGS: as in PM, it then paints over them, and
    /// they paint again).
    pub fn above_painted(&self, h: Hwnd) -> BTreeSet<Hwnd> {
        let mut out = self.above(h);
        let Some(w) = self.get(h) else { return out };
        if w.parent != HWND_DESKTOP && w.style & ws::CLIPSIBLINGS == 0 {
            if let Some(p) = self.get(w.parent) {
                for &s in p.children.iter().skip_while(|&&c| c != h).skip(1) {
                    let mut sub = Vec::new();
                    self.collect(s, &mut sub);
                    for x in sub {
                        out.remove(&x);
                    }
                }
            }
        }
        out
    }

    /// invalidate_screen for a change of a window below the windows in
    /// `above` (Desktop::above of it): those are left alone.
    pub fn invalidate_screen_below(&mut self, r: Rect, above: &BTreeSet<Hwnd>) {
        if self.quiet {
            return;
        }
        let hs: Vec<Hwnd> = self.windows.keys().copied().collect();
        for h in hs {
            if above.contains(&h) || !self.is_showing(h) {
                continue;
            }
            let sr = self.screen_rect(h);
            if r.intersect(&sr).is_empty() {
                continue;
            }
            let mut vis = self.visible_region(h, false);
            vis.intersect(&r);
            if vis.is_empty() {
                continue;
            }
            if let Some(w) = self.windows.get_mut(&h) {
                for i in &vis.rects {
                    let local = i.offset(-sr.left, -sr.bottom);
                    w.update.add(local);
                    w.ghost.subtract(&local);
                }
            }
            self.dirty(h);
        }
    }

    /// The topmost showing window at a device point.
    pub fn window_at(&self, p: Point) -> Hwnd {
        let mut cur = HWND_DESKTOP;
        'down: loop {
            let Some(w) = self.get(cur) else { return HWND_DESKTOP };
            for &c in w.children.iter().rev() {
                if self.get(c).is_some_and(|x| x.visible_style()) && self.covers(c, p) {
                    cur = c;
                    continue 'down;
                }
            }
            return cur;
        }
    }

    /// Move/size a window; the old and new screen areas are invalidated.
    pub fn set_pos(&mut self, h: Hwnd, x: i32, y: i32, cx: i32, cy: i32) {
        let old = self.screen_rect(h);
        let showing = self.is_showing(h);
        let (above, painted) = if showing { (self.above(h), self.above_painted(h)) } else { (BTreeSet::new(), BTreeSet::new()) };
        if let Some(w) = self.windows.get_mut(&h) {
            w.x = x;
            w.y = y;
            w.cx = cx.max(0);
            w.cy = cy.max(0);
            // What was to paint outside its new size is gone.
            w.update.intersect(&Rect::new(0, 0, w.cx, w.cy));
        }
        self.generation = self.generation.wrapping_add(1);
        if showing {
            self.invalidate_screen_below(old, &above);
            let new = self.screen_rect(h);
            self.invalidate_screen_below(new, &painted);
        }
    }

    /// What of the window (and its children) is on the screen: its
    /// visible region less every showing sibling above it at each level,
    /// whatever their styles (a sibling that does not clip, or a
    /// transparent one, has drawn over it there).
    fn shown_region(&self, h: Hwnd) -> Region {
        let mut g = self.visible_region(h, false);
        let mut cur = h;
        while let Some(w) = self.get(cur) {
            let Some(p) = self.get(w.parent) else { break };
            for &s in p.children.iter().skip_while(|&&c| c != cur).skip(1) {
                if self.get(s).is_some_and(|x| x.visible_style()) {
                    for r in self.cover(s).rects {
                        g.subtract(&r);
                    }
                }
            }
            cur = w.parent;
        }
        g
    }

    /// Move a window to (`x`, `y`) without changing its size, keeping
    /// what is on the screen of it: the device region returned (the
    /// destination) is to get the pixels `dx`, `dy` away from it, the
    /// window's old position. The rest of its new area and what it
    /// uncovered are invalidated. Its update regions (window
    /// coordinates) move with it, so what was still to paint still is.
    pub fn move_keeping(&mut self, h: Hwnd, x: i32, y: i32) -> (Region, i32, i32) {
        let Some(w) = self.get(h) else { return (Region::new(), 0, 0) };
        let (dx, dy, cx, cy) = (x - w.x, y - w.y, w.cx, w.cy);
        if !self.is_showing(h) {
            self.set_pos(h, x, y, cx, cy);
            return (Region::new(), 0, 0);
        }
        let old = self.screen_rect(h);
        let above = self.above(h);
        let painted = self.above_painted(h);
        let mut keep = self.shown_region(h);
        if let Some(w) = self.windows.get_mut(&h) {
            w.x = x;
            w.y = y;
        }
        self.generation = self.generation.wrapping_add(1);
        let new = self.screen_rect(h);
        keep.offset(dx, dy);
        let copy = clip_to(&keep, &self.shown_region(h).rects);
        // Only what can be seen at the new place paints (a part off the
        // screen or under another window is invalidated when it shows).
        let mut fresh = self.visible_region(h, false);
        let mut uncovered = Region::from_rect(old);
        for r in &copy.rects {
            fresh.subtract(r);
        }
        uncovered.subtract(&new);
        // What was not copied paints: the window and its children (and
        // siblings above it there when it does not clip them, since it
        // paints over them).
        let own = self.get(h).is_some_and(|w| w.parent == HWND_DESKTOP || w.style & crate::ws::CLIPSIBLINGS != 0);
        for r in &fresh.rects {
            if own {
                self.invalidate(h, Some(r.offset(-new.left, -new.bottom)), true);
            } else {
                self.invalidate_screen_below(*r, &painted);
            }
        }
        for r in &uncovered.rects {
            self.invalidate_screen_below(*r, &above);
        }
        (copy, dx, dy)
    }

    /// Move a window (keeping its position relative to the new parent)
    /// to the top of a new parent's children.
    pub fn set_parent(&mut self, h: Hwnd, parent: Hwnd) -> bool {
        if !self.exists(parent) || self.is_ancestor(h, parent) {
            return false;
        }
        let Some(old) = self.get(h).map(|w| w.parent) else { return false };
        let r = self.screen_rect(h);
        if let Some(pw) = self.windows.get_mut(&old) {
            pw.children.retain(|&c| c != h);
        }
        if let Some(pw) = self.windows.get_mut(&parent) {
            pw.children.push(h);
        }
        if let Some(w) = self.windows.get_mut(&h) {
            w.parent = parent;
        }
        self.keep_topmost(parent);
        self.generation = self.generation.wrapping_add(1);
        self.invalidate_screen(r);
        self.invalidate(h, None, true);
        true
    }

    /// Bring a window to the top of its siblings (not the pinned one).
    pub fn to_top(&mut self, h: Hwnd) {
        if h == self.pinned && h != 0 {
            return;
        }
        let Some(p) = self.get(h).map(|w| w.parent) else { return };
        // What the siblings above it covered comes to light (only that:
        // clicking the active window repaints nothing).
        let mut covered = Vec::new();
        if let Some(pw) = self.windows.get(&p) {
            let Some(at) = pw.children.iter().position(|&c| c == h) else { return };
            if at + 1 == pw.children.len() {
                return;
            }
            let me = self.get(h).map_or(Rect::new(0, 0, 0, 0), |w| Rect::new(w.x, w.y, w.x + w.cx, w.y + w.cy));
            for &c in &pw.children[at + 1..] {
                let Some(cw) = self.get(c).filter(|cw| cw.visible_style()) else { continue };
                let r = Rect::new(cw.x, cw.y, cw.x + cw.cx, cw.y + cw.cy).intersect(&me);
                if !r.is_empty() {
                    covered.push(r.offset(-me.left, -me.bottom));
                }
            }
        }
        if let Some(pw) = self.windows.get_mut(&p) {
            pw.children.retain(|&c| c != h);
            pw.children.push(h);
        }
        self.keep_topmost(p);
        self.generation = self.generation.wrapping_add(1);
        for r in covered {
            self.invalidate(h, Some(r), true);
        }
    }

    /// The siblings a window owns, directly or through other siblings it
    /// owns, come just above it, in the order they had (IBM's frame does
    /// this when it changes z-order: FrameAdjustFramePos,
    /// FrameAddSelfAndOwnees). Qt's popup menus are owned by their frame,
    /// which a click on the menu bar activates after the menu opened.
    pub fn lift_ownees(&mut self, h: Hwnd) {
        let affected = self.ownees(h);
        let before: Vec<Region> = affected.iter().map(|&w| self.visible_region(w, false)).collect();
        self.reorder_ownees(h);
        self.repaint_gained(&affected, before);
    }

    /// Bring a window to the top of its siblings with the windows it owns
    /// just above it, as one change (IBM's FrameAdjustFramePos): only what
    /// each of them did not show before paints. Clicking a frame with a
    /// tool palette above it repainted the whole palette (raised over it,
    /// then lifted again).
    pub fn raise(&mut self, h: Hwnd) {
        if h == self.pinned && h != 0 {
            return;
        }
        let mut affected = alloc::vec![h];
        affected.extend(self.ownees(h));
        let before: Vec<Region> = affected.iter().map(|&w| self.visible_region(w, false)).collect();
        let Some(p) = self.get(h).map(|w| w.parent) else { return };
        if let Some(pw) = self.windows.get_mut(&p) {
            pw.children.retain(|&c| c != h);
            pw.children.push(h);
        }
        self.reorder_ownees(h);
        self.keep_topmost(p);
        self.generation = self.generation.wrapping_add(1);
        self.repaint_gained(&affected, before);
    }

    /// Topmost windows above their other siblings, each group in the order
    /// it had.
    fn keep_topmost(&mut self, p: Hwnd) {
        let Some(kids) = self.windows.get(&p).map(|pw| pw.children.clone()) else { return };
        let top = |c: &Hwnd| self.windows.get(c).is_some_and(|w| w.topmost);
        if !kids.iter().any(top) {
            return;
        }
        let mut order: Vec<Hwnd> = kids.iter().copied().filter(|c| !top(c)).collect();
        order.extend(kids.iter().copied().filter(|c| top(c)));
        if order != kids {
            if let Some(pw) = self.windows.get_mut(&p) {
                pw.children = order;
            }
            self.generation = self.generation.wrapping_add(1);
        }
    }

    /// Make a window topmost (above its siblings that are not, raised to
    /// the top) or not.
    pub fn set_topmost(&mut self, h: Hwnd, on: bool) {
        let Some(w) = self.windows.get_mut(&h) else { return };
        w.topmost = on;
        if on {
            self.raise(h);
        }
    }

    /// What each of `windows` shows now and did not show in `before`
    /// (their visible regions then) paints.
    fn repaint_gained(&mut self, windows: &[Hwnd], before: Vec<Region>) {
        for (&w, b) in windows.iter().zip(before) {
            let mut gained = self.visible_region(w, false);
            for r in &b.rects {
                gained.subtract(r);
            }
            let o = self.origin(w);
            for r in gained.rects {
                self.invalidate(w, Some(r.offset(-o.x, -o.y)), true);
            }
        }
    }

    /// The siblings `h` owns, directly or through other siblings it owns.
    /// Whether sibling `w` (a child of `p`, as `h`) is owned by `h`,
    /// directly or through other siblings it owns. An owner inside a
    /// sibling (a frame's client) counts as that sibling: Borland's OWL
    /// gives its floating palettes the client of the window they serve
    /// as owner (Resource Workshop's dialog editor tools), and they fell
    /// behind the frame when it was activated.
    fn owned_by(&self, w: Hwnd, h: Hwnd, p: Hwnd, kids: &[Hwnd]) -> bool {
        let level = |mut o: Hwnd| {
            for _ in 0..64 {
                let Some(x) = self.get(o) else { return 0 };
                if x.parent == p {
                    return o;
                }
                if x.parent == 0 || x.parent == o {
                    return 0;
                }
                o = x.parent;
            }
            0
        };
        let mut o = level(self.get(w).map_or(0, |x| x.owner));
        for _ in 0..kids.len() {
            if o == h {
                return true;
            }
            if o == 0 || o == w || !kids.contains(&o) {
                return false;
            }
            o = level(self.get(o).map_or(0, |x| x.owner));
        }
        false
    }

    fn ownees(&self, h: Hwnd) -> Vec<Hwnd> {
        let Some(p) = self.get(h).map(|w| w.parent) else { return Vec::new() };
        let Some(kids) = self.windows.get(&p).map(|pw| pw.children.clone()) else { return Vec::new() };
        let owned = |w: Hwnd| self.owned_by(w, h, p, &kids);
        kids.iter().copied().filter(|&c| c != h && owned(c)).collect()
    }

    /// lift_ownees' new z-order, without repainting.
    fn reorder_ownees(&mut self, h: Hwnd) {
        let Some(p) = self.get(h).map(|w| w.parent) else { return };
        let Some(kids) = self.windows.get(&p).map(|pw| pw.children.clone()) else { return };
        let owned = |w: Hwnd| self.owned_by(w, h, p, &kids);
        let Some(at) = kids.iter().position(|&c| c == h) else { return };
        let ownees: Vec<Hwnd> = kids.iter().copied().filter(|&c| c != h && owned(c)).collect();
        // Already right above it, in order?
        if ownees.is_empty() || kids.get(at + 1..at + 1 + ownees.len()) == Some(&ownees[..]) {
            return;
        }
        let mut rest: Vec<Hwnd> = kids.iter().copied().filter(|c| !ownees.contains(c)).collect();
        let at = rest.iter().position(|&c| c == h).unwrap_or(0);
        for (i, &o) in ownees.iter().enumerate() {
            rest.insert(at + 1 + i, o);
        }
        if let Some(pw) = self.windows.get_mut(&p) {
            pw.children = rest;
        }
        self.generation = self.generation.wrapping_add(1);
    }

    /// Put a window just below a sibling (WinCreateWindow's and
    /// WinSetWindowPos' hwndInsertBehind when it names a window).
    pub fn place_behind(&mut self, h: Hwnd, behind: Hwnd) {
        let Some(p) = self.get(h).map(|w| w.parent) else { return };
        if h == behind || self.get(behind).map(|w| w.parent) != Some(p) {
            return;
        }
        if let Some(pw) = self.windows.get_mut(&p) {
            pw.children.retain(|&c| c != h);
            let at = pw.children.iter().position(|&c| c == behind).unwrap_or(0);
            pw.children.insert(at, h);
        }
        self.keep_topmost(p);
        self.generation = self.generation.wrapping_add(1);
        let r = self.screen_rect(h);
        self.invalidate_screen(r);
    }

    /// Move a window to the bottom of its siblings; what it uncovers is
    /// repainted.
    pub fn to_bottom(&mut self, h: Hwnd) {
        let Some(p) = self.get(h).map(|w| w.parent) else { return };
        let pinned = self.pinned;
        if let Some(pw) = self.windows.get_mut(&p) {
            // Above the pinned window, if it is a sibling.
            let at = usize::from(pinned != h && pw.children.first() == Some(&pinned) && pinned != 0);
            if pw.children.get(at) == Some(&h) {
                return;
            }
            pw.children.retain(|&c| c != h);
            pw.children.insert(at, h);
        }
        self.keep_topmost(p);
        self.generation = self.generation.wrapping_add(1);
        let r = self.screen_rect(h);
        self.invalidate_screen(r);
    }

    /// Keep a child of the desktop below all others (0: none any more).
    /// Returns the previous one.
    pub fn pin_bottom(&mut self, h: Hwnd) -> Hwnd {
        let old = core::mem::replace(&mut self.pinned, 0);
        if h != 0 && self.get(h).is_some_and(|w| w.parent == HWND_DESKTOP) {
            self.to_bottom(h);
            self.pinned = h;
        }
        old
    }

    /// The windows of a message queue.
    pub fn windows_of(&self, queue: u32) -> Vec<Hwnd> {
        self.windows.values().filter(|w| w.queue == queue).map(|w| w.hwnd).collect()
    }

    /// Only the WS_VISIBLE bit (WinEnableWindowUpdate FALSE): what the
    /// window shows stays on the screen, nothing below is repainted.
    pub fn set_visible_bit(&mut self, h: Hwnd, on: bool) {
        if let Some(w) = self.windows.get_mut(&h) {
            if on {
                w.style |= ws::VISIBLE;
            } else {
                w.style &= !ws::VISIBLE;
            }
        }
        self.generation = self.generation.wrapping_add(1);
    }

    pub fn set_visible(&mut self, h: Hwnd, on: bool) {
        let r = self.screen_rect(h);
        let above = if on { self.above_painted(h) } else { self.above(h) };
        if let Some(w) = self.windows.get_mut(&h) {
            if on {
                w.style |= ws::VISIBLE;
            } else {
                w.style &= !ws::VISIBLE;
            }
        }
        self.generation = self.generation.wrapping_add(1);
        self.invalidate_screen_below(r, &above);
    }

    /// The next window of `queue` that needs painting (parents first).
    pub fn paint_pending(&self, queue: u32) -> Option<Hwnd> {
        // Most of the time none of the queue's windows has anything to
        // paint: no walk of the tree then.
        if !self.to_paint.iter().any(|h| self.windows.get(h).is_some_and(|w| w.queue == queue && !w.update.is_empty())) {
            return None;
        }
        let mut stack = alloc::vec![HWND_DESKTOP];
        while let Some(h) = stack.pop() {
            let Some(w) = self.get(h) else { continue };
            if !w.visible_style() {
                continue;
            }
            if w.queue == queue && !w.update.is_empty() {
                return Some(h);
            }
            stack.extend(w.children.iter().rev().copied());
        }
        None
    }

    /// Ancestors chain check: is `a` an ancestor of (or equal to) `h`?
    pub fn is_ancestor(&self, a: Hwnd, h: Hwnd) -> bool {
        let mut cur = h;
        while cur != 0 {
            if cur == a {
                return true;
            }
            cur = self.get(cur).map_or(0, |w| w.parent);
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn desk() -> Desktop {
        let mut d = Desktop::new(640, 480);
        d.get_mut(HWND_DESKTOP).unwrap().update = Region::new();
        d
    }

    #[test]
    fn overlapping_windows_clip() {
        let mut d = desk();
        let a = d.create(HWND_DESKTOP, 0, 1, ws::VISIBLE, Rect::new(10, 10, 110, 110), 1, 1, 0, 0).unwrap();
        let b = d.create(HWND_DESKTOP, 0, 1, ws::VISIBLE, Rect::new(60, 60, 160, 160), 2, 1, 0, 0).unwrap();
        assert_eq!(d.visible_region(b, false).area(), 100 * 100);
        assert_eq!(d.visible_region(a, false).area(), 100 * 100 - 50 * 50);
        assert_eq!(d.window_at(Point::new(70, 70)), b);
        assert_eq!(d.window_at(Point::new(20, 20)), a);
        assert_eq!(d.window_at(Point::new(300, 300)), HWND_DESKTOP);
        d.to_top(a);
        assert_eq!(d.window_at(Point::new(70, 70)), a);
    }

    #[test]
    fn topmost_windows_stay_above() {
        let mut d = desk();
        let a = d.create(HWND_DESKTOP, 0, 1, ws::VISIBLE, Rect::new(10, 10, 110, 110), 1, 1, 0, 0).unwrap();
        let t = d.create(HWND_DESKTOP, 0, 1, ws::VISIBLE, Rect::new(60, 60, 160, 160), 2, 1, 0, 0).unwrap();
        d.set_topmost(t, true);
        // Raising, activating or creating another window leaves it below.
        d.to_top(a);
        assert_eq!(d.window_at(Point::new(70, 70)), t);
        d.raise(a);
        assert_eq!(d.window_at(Point::new(70, 70)), t);
        let b = d.create(HWND_DESKTOP, 0, 1, ws::VISIBLE, Rect::new(50, 50, 150, 150), 3, 1, 0, 0).unwrap();
        assert_eq!(d.window_at(Point::new(70, 70)), t);
        assert_eq!(d.window_at(Point::new(55, 55)), b);
        d.set_topmost(t, false);
        d.to_top(a);
        assert_eq!(d.window_at(Point::new(70, 70)), a);
    }

    #[test]
    fn child_origin_and_clip_children() {
        let mut d = desk();
        let f = d.create(HWND_DESKTOP, 0, 1, ws::VISIBLE, Rect::new(100, 100, 300, 300), 1, 1, 0, 0).unwrap();
        let c = d.create(f, f, 2, ws::VISIBLE, Rect::new(10, 10, 190, 170), 0x8008, 1, 0, 0).unwrap();
        assert_eq!(d.origin(c), Point::new(110, 110));
        assert_eq!(d.visible_region(f, true).area(), 200 * 200 - 180 * 160);
        let destroyed = d.destroy(f);
        assert_eq!(destroyed, alloc::vec![c, f]);
        assert!(!d.exists(c));
    }

    #[test]
    fn a_window_region_shows_what_is_below_outside_it() {
        let mut d = desk();
        let f = d.create(HWND_DESKTOP, 0, 1, ws::VISIBLE, Rect::new(100, 100, 300, 300), 1, 1, 0, 0).unwrap();
        let c = d.create(f, f, 2, ws::VISIBLE, Rect::new(10, 10, 110, 110), 0x8008, 1, 0, 0).unwrap();
        let g = d.create(c, c, 2, ws::VISIBLE, Rect::new(0, 0, 100, 100), 0x8008, 1, 0, 0).unwrap();
        // IBM's WinSetClipRegion clips only the window's own drawing.
        d.set_shape(c, Some(Region::from_rect(Rect::new(0, 0, 10, 10))), false);
        assert_eq!(d.visible_region(f, true).area(), 200 * 200 - 100 * 100);
        assert_eq!(d.window_at(Point::new(150, 150)), g);
        // A Windows window region: the parent draws and takes the mouse
        // outside it, and the window's children are clipped to it.
        d.set_shape(c, Some(Region::from_rect(Rect::new(0, 0, 10, 10))), true);
        assert_eq!(d.visible_region(f, true).area(), 200 * 200 - 10 * 10);
        assert_eq!(d.window_at(Point::new(150, 150)), f);
        assert_eq!(d.window_at(Point::new(115, 115)), g);
        assert_eq!(d.visible_region(g, false).area(), 10 * 10);
    }

    #[test]
    fn a_smaller_window_has_nothing_to_paint_outside() {
        let mut d = desk();
        let w = d.create(HWND_DESKTOP, 0, 1, ws::VISIBLE, Rect::new(10, 10, 110, 85), 1, 1, 0, 0).unwrap();
        d.invalidate(w, None, true);
        d.set_pos(w, 10, 26, 100, 59);
        assert_eq!(d.get(w).unwrap().update.bounds(), Rect::new(0, 0, 100, 59));
    }

    #[test]
    fn hidden_windows_get_no_update_region() {
        let mut d = desk();
        // A frame not shown yet with a visible child (HyperACCESS Lite's
        // terminal window during its WM_CREATE).
        let f = d.create(HWND_DESKTOP, 0, 1, 0, Rect::new(0, 0, 200, 200), 1, 1, 0, 0).unwrap();
        let c = d.create(f, f, 2, ws::VISIBLE, Rect::new(10, 10, 100, 100), 2, 1, 0, 0).unwrap();
        assert!(d.get(c).unwrap().update.is_empty());
        d.invalidate(c, None, true);
        d.invalidate(f, None, true);
        assert!(d.get(c).unwrap().update.is_empty());
        assert!(d.get(f).unwrap().update.is_empty());
        // Shown, it paints.
        d.set_visible(f, true);
        assert!(!d.get(c).unwrap().update.is_empty());
    }

    #[test]
    fn invalidating_a_parent_includes_children_it_does_not_clip() {
        let mut d = desk();
        // A client without WS_CLIPCHILDREN and a card window in it (as
        // OS/2's Solitaire has): repainting the client covers the card.
        let p = d.create(HWND_DESKTOP, 0, 1, ws::VISIBLE, Rect::new(0, 0, 200, 200), 1, 1, 0, 0).unwrap();
        let c = d.create(p, p, 2, ws::VISIBLE, Rect::new(50, 50, 100, 100), 2, 1, 0, 0).unwrap();
        let far = d.create(p, p, 2, ws::VISIBLE, Rect::new(150, 150, 190, 190), 3, 1, 0, 0).unwrap();
        for h in [p, c, far] {
            d.get_mut(h).unwrap().update = Region::new();
        }
        d.invalidate(p, Some(Rect::new(60, 60, 80, 80)), false);
        assert_eq!(d.get(c).unwrap().update.bounds(), Rect::new(10, 10, 30, 30));
        assert!(d.get(far).unwrap().update.is_empty());
        // With WS_CLIPCHILDREN only fIncludeChildren includes them.
        d.get_mut(c).unwrap().update = Region::new();
        d.get_mut(p).unwrap().style |= ws::CLIPCHILDREN;
        d.invalidate(p, Some(Rect::new(60, 60, 80, 80)), false);
        assert!(d.get(c).unwrap().update.is_empty());
        d.invalidate(p, Some(Rect::new(60, 60, 80, 80)), true);
        assert!(!d.get(c).unwrap().update.is_empty());
    }

    #[test]
    fn to_top_repaints_only_what_was_covered() {
        let mut d = desk();
        let a = d.create(HWND_DESKTOP, 0, 1, ws::VISIBLE, Rect::new(0, 0, 100, 100), 1, 1, 0, 0).unwrap();
        let b = d.create(HWND_DESKTOP, 0, 1, ws::VISIBLE, Rect::new(80, 80, 180, 180), 2, 1, 0, 0).unwrap();
        let hidden = d.create(HWND_DESKTOP, 0, 1, 0, Rect::new(0, 0, 50, 50), 3, 1, 0, 0).unwrap();
        for h in [a, b, hidden] {
            d.get_mut(h).unwrap().update = Region::new();
        }
        d.to_top(a);
        assert_eq!(d.get(a).unwrap().update.bounds(), Rect::new(80, 80, 100, 100));
        // On top already (the active window clicked): nothing.
        d.get_mut(a).unwrap().update = Region::new();
        d.to_top(a);
        assert!(d.get(a).unwrap().update.is_empty());
        // Only a hidden window above: nothing either.
        d.to_top(hidden);
        d.to_top(a);
        assert!(d.get(a).unwrap().update.is_empty());
    }

    #[test]
    fn a_parent_that_does_not_clip_repaints_the_whole_subtree() {
        let mut d = desk();
        // Borland's IDE: an MDI client without WS_CLIPCHILDREN, a document
        // frame in it that clips its children, the editor in the frame.
        let mdi = d.create(HWND_DESKTOP, 0, 1, ws::VISIBLE, Rect::new(0, 0, 200, 200), 1, 1, 0, 0).unwrap();
        let doc = d.create(mdi, 0, 2, ws::VISIBLE | ws::CLIPCHILDREN, Rect::new(10, 10, 190, 190), 2, 1, 0, 0).unwrap();
        let ed = d.create(doc, doc, 2, ws::VISIBLE, Rect::new(4, 4, 176, 176), 0x8008, 1, 0, 0).unwrap();
        for h in [mdi, doc, ed] {
            d.get_mut(h).unwrap().update = Region::new();
        }
        d.invalidate(mdi, None, false);
        assert!(!d.get(doc).unwrap().update.is_empty());
        assert!(!d.get(ed).unwrap().update.is_empty());
        // The frame alone still keeps its children out.
        d.get_mut(ed).unwrap().update = Region::new();
        d.invalidate(doc, None, false);
        assert!(d.get(ed).unwrap().update.is_empty());
    }

    #[test]
    fn invalidation_wakes_the_owning_queue() {
        let mut d = desk();
        let a = d.create(HWND_DESKTOP, 0, 1, ws::VISIBLE, Rect::new(0, 0, 50, 50), 1, 7, 0, 0).unwrap();
        let b = d.create(HWND_DESKTOP, 0, 1, ws::VISIBLE, Rect::new(100, 0, 150, 50), 2, 8, 0, 0).unwrap();
        d.take_wake();
        for h in [a, b] {
            d.get_mut(h).unwrap().update = Region::new();
        }
        let g = d.generation;
        // Moving b over a: b repaints (its queue is woken); a, now under
        // it, has nothing new to show.
        d.set_pos(b, 25, 0, 50, 50);
        assert_ne!(d.generation, g);
        let w = d.take_wake();
        assert!(w.contains(&8) && !w.contains(&7));
        assert!(d.take_wake().is_empty());
        d.invalidate(a, None, false);
        assert_eq!(d.take_wake().into_iter().collect::<Vec<_>>(), alloc::vec![7]);
        assert_eq!(d.windows_of(8), alloc::vec![b]);
        d.to_bottom(b);
        assert_eq!(d.window_at(Point::new(30, 10)), a);
    }

    #[test]
    fn a_window_above_a_moved_or_destroyed_one_is_not_repainted() {
        let mut d = desk();
        let low = d.create(HWND_DESKTOP, 0, 1, ws::VISIBLE, Rect::new(0, 0, 200, 200), 1, 7, 0, 0).unwrap();
        let mid = d.create(HWND_DESKTOP, 0, 1, ws::VISIBLE, Rect::new(20, 20, 60, 60), 2, 8, 0, 0).unwrap();
        let top = d.create(HWND_DESKTOP, 0, 1, ws::VISIBLE, Rect::new(30, 30, 100, 100), 3, 9, 0, 0).unwrap();
        for h in [low, mid, top, HWND_DESKTOP] {
            d.get_mut(h).unwrap().update = Region::new();
        }
        // mid moves from under top: top keeps its pixels; low gets only
        // what mid uncovered (less what top still covers).
        d.set_pos(mid, 120, 120, 40, 40);
        assert!(d.get(top).unwrap().update.is_empty());
        let mut expect = Region::from_rect(Rect::new(20, 20, 60, 60));
        expect.subtract(&Rect::new(30, 30, 100, 100));
        let mut got = d.get(low).unwrap().update.clone();
        got.subtract(&Rect::new(120, 120, 160, 160));
        let mut diff = got.clone();
        for r in &expect.rects {
            diff.subtract(r);
        }
        assert!(diff.is_empty());
        for h in [low, mid, top] {
            d.get_mut(h).unwrap().update = Region::new();
        }
        // A window under top destroyed: top is not repainted either.
        d.destroy(mid);
        d.invalidate_screen(Rect::new(120, 120, 160, 160));
        assert!(d.get(top).unwrap().update.is_empty());
        assert!(!d.get(low).unwrap().update.is_empty());
    }

    #[test]
    fn raising_a_frame_keeps_its_palette_painted() {
        let mut d = desk();
        let other = d.create(HWND_DESKTOP, 0, 1, ws::VISIBLE, Rect::new(0, 0, 300, 300), 1, 7, 0, 0).unwrap();
        let main = d.create(HWND_DESKTOP, 0, 1, ws::VISIBLE, Rect::new(10, 10, 200, 200), 2, 8, 0, 0).unwrap();
        let pal = d.create(HWND_DESKTOP, main, 1, ws::VISIBLE, Rect::new(150, 150, 250, 250), 3, 9, 0, 0).unwrap();
        // The other window comes above both, then the main window is
        // raised again: its palette comes with it, and only what each did
        // not show paints.
        d.raise(other);
        for h in [other, main, pal, HWND_DESKTOP] {
            d.get_mut(h).unwrap().update = Region::new();
        }
        d.raise(main);
        assert_eq!(d.get(HWND_DESKTOP).unwrap().children.iter().rev().take(2).copied().collect::<Vec<_>>(), alloc::vec![pal, main]);
        assert!(!d.get(main).unwrap().update.is_empty());
        // Clicking main again (already at the top with its palette):
        // nothing paints, the palette above it neither.
        for h in [other, main, pal] {
            d.get_mut(h).unwrap().update = Region::new();
        }
        d.raise(main);
        assert!(d.get(pal).unwrap().update.is_empty() && d.get(main).unwrap().update.is_empty());
    }

    #[test]
    fn a_palette_owned_by_a_frames_client_comes_up_with_the_frame() {
        let mut d = desk();
        let main = d.create(HWND_DESKTOP, 0, 1, ws::VISIBLE, Rect::new(10, 10, 200, 200), 1, 7, 0, 0).unwrap();
        let client = d.create(main, main, 1, ws::VISIBLE, Rect::new(5, 5, 180, 180), 2, 8, 0, 0).unwrap();
        let pal = d.create(HWND_DESKTOP, client, 1, ws::VISIBLE, Rect::new(150, 150, 250, 250), 3, 9, 0, 0).unwrap();
        let other = d.create(HWND_DESKTOP, 0, 1, ws::VISIBLE, Rect::new(0, 0, 300, 300), 4, 7, 0, 0).unwrap();
        d.raise(other);
        d.raise(main);
        assert_eq!(d.get(HWND_DESKTOP).unwrap().children.iter().rev().take(2).copied().collect::<Vec<_>>(), alloc::vec![pal, main]);
    }

    #[test]
    fn pinned_window_stays_at_the_bottom() {
        let mut d = desk();
        let a = d.create(HWND_DESKTOP, 0, 1, ws::VISIBLE, Rect::new(0, 0, 50, 50), 1, 7, 0, 0).unwrap();
        let desktop = d.create(HWND_DESKTOP, 0, 1, ws::VISIBLE, Rect::new(0, 0, 640, 480), 2, 7, 0, 0).unwrap();
        let b = d.create(HWND_DESKTOP, 0, 1, ws::VISIBLE, Rect::new(0, 0, 50, 50), 3, 7, 0, 0).unwrap();
        assert_eq!(d.pin_bottom(desktop), 0);
        assert_eq!(d.get(HWND_DESKTOP).unwrap().children, alloc::vec![desktop, a, b]);
        d.to_top(desktop);
        assert_eq!(d.get(HWND_DESKTOP).unwrap().children[0], desktop);
        d.to_bottom(b);
        assert_eq!(d.get(HWND_DESKTOP).unwrap().children, alloc::vec![desktop, b, a]);
        assert_eq!(d.window_at(Point::new(10, 10)), a);
        assert_eq!(d.window_at(Point::new(300, 300)), desktop);
        assert_eq!(d.pin_bottom(0), desktop);
        d.to_top(desktop);
        assert_eq!(d.window_at(Point::new(10, 10)), desktop);
    }

    #[test]
    fn invalidation_while_painting_survives_the_dispatch() {
        let mut d = desk();
        // Pulse under a window that the PM server's input thread drags
        // off it while Pulse's thread paints.
        let p = d.create(HWND_DESKTOP, 0, 1, ws::VISIBLE, Rect::new(100, 100, 300, 300), 1, 7, 0, 0).unwrap();
        let top = d.create(HWND_DESKTOP, 0, 1, ws::VISIBLE, Rect::new(100, 100, 300, 300), 2, 8, 0, 0).unwrap();
        d.get_mut(top).unwrap().update = Region::new();
        assert!(d.visible_region(p, false).is_empty());
        // WM_PAINT dispatched: WinBeginPaint takes the update region...
        let before = d.get(p).unwrap().validated;
        assert_eq!(d.take_update(p).area(), 200 * 200);
        // ...the other window moves off half of it meanwhile...
        d.set_pos(top, 200, 100, 200, 200);
        // ...and after the window procedure returns, the uncovered half
        // is still to paint.
        d.end_dispatch_paint(p, before);
        let u = d.get(p).unwrap().update.clone();
        assert!(u.bounds().contains(Point::new(10, 10)));
        assert_eq!(d.paint_pending(7), Some(p));
        let mut vis = d.visible_region(p, false);
        vis.offset(-100, -100);
        for r in &vis.rects {
            let mut left = Region::from_rect(*r);
            for x in &u.rects {
                left.subtract(x);
            }
            assert!(left.is_empty(), "uncovered {r:?} not in the update region {u:?}");
        }
        // A window that ignores WM_PAINT does not get it forever.
        let before = d.get(top).unwrap().validated;
        d.end_dispatch_paint(top, before);
        assert!(d.get(top).unwrap().update.is_empty());
        d.validate(p, None);
        assert_eq!(d.paint_pending(7), None);
    }

    #[test]
    fn quiet_changes_invalidate_nothing() {
        let mut d = desk();
        let w = d.create(HWND_DESKTOP, 0, 0, ws::VISIBLE, Rect::new(10, 10, 30, 30), 0, 1, 0, 0).unwrap();
        for h in [HWND_DESKTOP, w] {
            d.get_mut(h).unwrap().update = Region::new();
        }
        d.quiet = true;
        d.set_visible(w, false);
        d.set_visible(w, true);
        d.set_pos(w, 40, 40, 20, 20);
        d.quiet = false;
        assert!(d.get(HWND_DESKTOP).unwrap().update.is_empty());
        assert!(d.get(w).unwrap().update.is_empty());
    }

    #[test]
    fn move_invalidates_uncovered_desktop() {
        let mut d = desk();
        let a = d.create(HWND_DESKTOP, 0, 1, ws::VISIBLE, Rect::new(0, 0, 50, 50), 1, 7, 0, 0).unwrap();
        d.get_mut(a).unwrap().update = Region::new();
        d.set_pos(a, 100, 100, 50, 50);
        assert!(!d.get(HWND_DESKTOP).unwrap().update.is_empty());
        assert_eq!(d.paint_pending(7), Some(a));
    }

    #[test]
    fn move_keeps_what_was_shown() {
        let mut d = desk();
        let a = d.create(HWND_DESKTOP, 0, 1, ws::VISIBLE, Rect::new(0, 0, 100, 100), 1, 7, 0, 0).unwrap();
        // b covers a's top right corner.
        let b = d.create(HWND_DESKTOP, 0, 1, ws::VISIBLE, Rect::new(80, 80, 200, 200), 2, 8, 0, 0).unwrap();
        for w in [HWND_DESKTOP, a, b] {
            d.get_mut(w).unwrap().update = Region::new();
        }
        let (copy, dx, dy) = d.move_keeping(a, 10, 0);
        assert_eq!((dx, dy), (10, 0));
        // a's old shown area (100x100 less b's 20x20) moved right by 10,
        // less what b covers at the new place (30x20).
        assert_eq!(copy.area(), 100 * 100 - 30 * 20);
        assert!(copy.rects.iter().all(|r| r.intersect(&Rect::new(80, 80, 200, 200)).is_empty()));
        // Nothing of a that shows was left out (under b it does not
        // show); the desktop repaints the strip a uncovered; b is not
        // touched.
        assert!(d.get(a).unwrap().update.is_empty());
        assert_eq!(d.get(HWND_DESKTOP).unwrap().update.area(), 10 * 100);
        assert!(d.get(b).unwrap().update.is_empty());
        assert_eq!(d.screen_rect(a), Rect::new(10, 0, 110, 100));
        // b moves off: a paints what b covered of it.
        d.move_keeping(b, 300, 300);
        assert_eq!(d.get(a).unwrap().update.area(), 30 * 20);
    }

    #[test]
    fn move_of_a_window_with_a_child() {
        let mut d = desk();
        let a = d.create(HWND_DESKTOP, 0, 1, ws::VISIBLE, Rect::new(0, 0, 100, 100), 1, 7, 0, 0).unwrap();
        let c = d.create(a, 0, 1, ws::VISIBLE, Rect::new(10, 10, 50, 50), 1, 7, 0, 0).unwrap();
        for w in [HWND_DESKTOP, a, c] {
            d.get_mut(w).unwrap().update = Region::new();
        }
        let (copy, _, _) = d.move_keeping(a, 0, 20);
        assert_eq!(copy.area(), 100 * 100);
        assert!(d.get(c).unwrap().update.is_empty());
        assert!(d.get(a).unwrap().update.is_empty());
        assert_eq!(d.get(HWND_DESKTOP).unwrap().update.area(), 100 * 20);
        // Partly off the screen's top: only what stays on it is copied,
        // and nothing new shows.
        let (copy, _, _) = d.move_keeping(a, 0, 420);
        assert_eq!(copy.area(), 100 * 60);
        assert!(d.get(a).unwrap().update.is_empty());
        // Back down: what was off the screen paints.
        d.move_keeping(a, 0, 300);
        assert_eq!(d.get(a).unwrap().update.area(), 100 * 40);
    }
}
