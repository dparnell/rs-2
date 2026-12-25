//! Editing retained segments (elements and the element pointer),
//! correlation ("which primitives are under the pick aperture") and
//! dynamic segments. The segments themselves are gpiseg.rs's.
//!
//! An element is one order of a segment, or the orders between "begin
//! element" and "end element" (what GpiBeginElement, GpiElement and
//! GpiSetAttrs make), or an image's orders.
//!
//! Correlation plays the segments on a vector device ([`Picker`]) that
//! draws nothing and notes what touches the aperture, which is the clip;
//! text and markers count with their boxes.

#![allow(non_snake_case)]

use alloc::boxed::Box;
use alloc::vec;
use alloc::vec::Vec;

use gpi::goca::{self, Attr, Order};
use gpi::psdev::{GlyphRun, Paint, Sink};
use gpi::color::Rgb;
use gpi::Rect;

use crate::gpiapi::{self, entry, read, write, PointL, RectL, GPI_ERROR, GPI_OK};
use crate::gpiseg::{self, rec, rec_attr, seg_state, SegState, ATTR_CHAINED, ATTR_DETECTABLE, ATTR_DYNAMIC, ATTR_VISIBLE, DM_RETAIN, PMERR_SEG_NOT_FOUND};
use crate::state::st;

const GPI_ALTERROR: i32 = -1;
const SEGEM_INSERT: i32 = 1;
const SEGEM_REPLACE: i32 = 2;
const PICKSEL_ALL: i32 = 1;

const PMERR_ALREADY_IN_ELEMENT: u32 = 0x2002;
const PMERR_CANNOT_REPLACE_ELEMENT_0: u32 = 0x2011;
const PMERR_INV_CORRELATE_DEPTH: u32 = 0x205c;
const PMERR_INV_CORRELATE_TYPE: u32 = 0x205d;
const PMERR_INV_EDIT_MODE: u32 = 0x2069;
const PMERR_INV_ELEMENT_OFFSET: u32 = 0x206a;
const PMERR_INV_ELEMENT_POINTER: u32 = 0x206b;
const PMERR_INV_GRAPHICS_FIELD: u32 = 0x207a;
const PMERR_INV_IN_ELEMENT: u32 = 0x2089;
const PMERR_INV_MAX_HITS: u32 = 0x209c;
const PMERR_LABEL_NOT_FOUND: u32 = 0x20d6;
const PMERR_NOT_IN_ELEMENT: u32 = 0x20df;
const PMERR_NOT_IN_RETAIN_MODE: u32 = 0x20e2;
const PMERR_NO_CURRENT_ELEMENT: u32 = 0x20e5;
const PMERR_NO_CURRENT_SEG: u32 = 0x20e6;
const PMERR_SEG_AND_REFSEG_ARE_SAME: u32 = 0x20fa;

fn err(e: u32) {
    crate::misc::set_error(e);
}

/// The part of a PS's segment state that is about editing, correlation
/// and dynamic segments.
pub struct Edit {
    pub mode: i32,
    /// The current element's bytes in the open segment ((0, 0): before the
    /// first).
    cur: (usize, usize),
    /// Between GpiBeginElement and GpiEndElement.
    pub in_elem: bool,
    /// Draw controls DCTL_ERASE, DCTL_DYNAMIC and DCTL_CORRELATE.
    pub erase: bool,
    pub dynamic: bool,
    pub correlate: bool,
    /// Drawing dynamic segments: the mixes stay FM_XOR and
    /// BM_LEAVEALONE.
    xor: bool,
    /// GpiRemoveDynamics's range, for the next GpiDrawDynamics.
    range: Option<(i32, i32)>,
    limits: Option<RectL>,
    pick: Option<Pick>,
}

impl Default for Edit {
    fn default() -> Edit {
        Edit { mode: SEGEM_INSERT, cur: (0, 0), in_elem: false, erase: false, dynamic: false, correlate: false, xor: false, range: None, limits: None, pick: None }
    }
}

impl Edit {
    /// A segment was opened.
    pub fn open(&mut self) {
        self.cur = (0, 0);
        self.in_elem = false;
    }

    pub fn picking(&self) -> bool {
        self.pick.is_some()
    }

    pub fn picks_all(&self) -> bool {
        self.pick.as_ref().is_some_and(|p| p.all)
    }
}

// ---- Elements ----

const BEGIN_ELEMENT: u8 = 0xd2;
const END_ELEMENT: u8 = 0x49;

/// The elements of a segment as byte ranges.
fn elements(d: &[u8]) -> Vec<(usize, usize)> {
    let mut v = Vec::new();
    let mut at = 0;
    while let Some(n) = goca::order_len(&d[at..]) {
        let start = at;
        let until = match d[at] {
            BEGIN_ELEMENT => Some(END_ELEMENT),
            0x91 | 0xd1 => Some(0x93),
            _ => None,
        };
        at = (at + n).min(d.len());
        while let (Some(end), Some(n)) = (until, goca::order_len(&d[at..])) {
            let last = d[at] == end;
            at = (at + n).min(d.len());
            if last {
                break;
            }
        }
        v.push((start, at));
    }
    v
}

fn open_data(g: &mut SegState) -> Option<&mut Vec<u8>> {
    let (id, true) = g.open? else { return None };
    g.segs.iter_mut().rev().find(|s| s.id == id).map(|s| &mut s.data)
}

/// Put an order into the open segment at the element pointer.
pub fn store(g: &mut SegState, b: &[u8]) {
    let (mode, mut cur) = (g.ed.mode, g.ed.cur);
    // The rest of an element: an image's data, orders in a bracket.
    let more = matches!(b.first(), Some(0x92 | 0x93)) || bracket_open(g);
    let Some(d) = open_data(g) else { return };
    if more {
        d.splice(cur.1..cur.1, b.iter().copied());
        cur.1 += b.len();
    } else if mode == SEGEM_REPLACE {
        if cur.0 == cur.1 {
            err(PMERR_CANNOT_REPLACE_ELEMENT_0);
            return;
        }
        d.splice(cur.0..cur.1, b.iter().copied());
        cur.1 = cur.0 + b.len();
    } else {
        d.splice(cur.1..cur.1, b.iter().copied());
        cur = (cur.1, cur.1 + b.len());
    }
    g.ed.cur = cur;
}

/// The current element is a bracket without its end yet.
fn bracket_open(g: &mut SegState) -> bool {
    let (a, b) = g.ed.cur;
    let Some(d) = open_data(g) else { return false };
    if a == b || d[a] != BEGIN_ELEMENT {
        return false;
    }
    let mut at = a;
    while let Some(n) = goca::order_len(&d[at..b]) {
        if d[at] == END_ELEMENT {
            return false;
        }
        at = (at + n).min(b);
    }
    true
}

/// For the calls that edit: DM_RETAIN, a segment open, no element open.
fn editing(hps: u32) -> Option<&'static mut SegState> {
    let g = seg_state(hps)?;
    let e = if g.mode != DM_RETAIN {
        PMERR_NOT_IN_RETAIN_MODE
    } else if g.ed.in_elem {
        PMERR_INV_IN_ELEMENT
    } else if !matches!(g.open, Some((_, true))) {
        PMERR_NO_CURRENT_SEG
    } else {
        return Some(g);
    };
    err(e);
    None
}

/// The open segment's elements and the pointer (0: before the first).
fn pointer(g: &mut SegState) -> (Vec<(usize, usize)>, usize) {
    let cur = g.ed.cur;
    let v = open_data(g).map(|d| elements(d)).unwrap_or_default();
    let n = if cur.0 == cur.1 { 0 } else { v.iter().position(|e| e.0 == cur.0).map_or(0, |i| i + 1) };
    (v, n)
}

fn point_to(g: &mut SegState, v: &[(usize, usize)], n: usize) {
    g.ed.cur = if n == 0 { (0, 0) } else { v[n - 1] };
}

/// GpiSetEditMode(hps, lMode): SEGEM_INSERT 1 or SEGEM_REPLACE 2.
#[unsafe(no_mangle)]
pub extern "C" fn GpiSetEditMode(hps: u32, mode: i32) -> u32 {
    let Some(g) = seg_state(hps) else { return 0 };
    if g.ed.in_elem {
        err(PMERR_INV_IN_ELEMENT);
        return 0;
    }
    if mode != SEGEM_INSERT && mode != SEGEM_REPLACE {
        err(PMERR_INV_EDIT_MODE);
        return 0;
    }
    g.ed.mode = mode;
    1
}

#[unsafe(no_mangle)]
pub extern "C" fn GpiQueryEditMode(hps: u32) -> i32 {
    seg_state(hps).map_or(0, |g| g.ed.mode)
}

#[unsafe(no_mangle)]
pub extern "C" fn GpiSetElementPointer(hps: u32, n: i32) -> u32 {
    let Some(g) = editing(hps) else { return 0 };
    if n < 0 {
        err(PMERR_INV_ELEMENT_POINTER);
        return 0;
    }
    let (v, _) = pointer(g);
    point_to(g, &v, (n as usize).min(v.len()));
    1
}

#[unsafe(no_mangle)]
pub extern "C" fn GpiQueryElementPointer(hps: u32) -> i32 {
    editing(hps).map_or(GPI_ALTERROR, |g| pointer(g).1 as i32)
}

#[unsafe(no_mangle)]
pub extern "C" fn GpiOffsetElementPointer(hps: u32, off: i32) -> u32 {
    let Some(g) = editing(hps) else { return 0 };
    let (v, n) = pointer(g);
    point_to(g, &v, (n as i64 + off as i64).clamp(0, v.len() as i64) as usize);
    1
}

/// The first element from the pointer on that is label `l`.
fn find_label(g: &mut SegState, l: i32) -> Option<usize> {
    let (v, n) = pointer(g);
    let d = open_data(g)?;
    let r = (n.max(1)..=v.len()).find(|&i| matches!(goca::decode(&d[v[i - 1].0..v[i - 1].1], true).first(), Some(Order::Label(x)) if *x == l));
    if r.is_none() {
        err(PMERR_LABEL_NOT_FOUND);
    }
    r
}

#[unsafe(no_mangle)]
pub extern "C" fn GpiSetElementPointerAtLabel(hps: u32, l: i32) -> u32 {
    let Some(g) = editing(hps) else { return 0 };
    let Some(n) = find_label(g, l) else { return 0 };
    let (v, _) = pointer(g);
    point_to(g, &v, n);
    1
}

/// Delete elements `a` to `b` (from 1); the pointer goes before them.
fn delete(g: &mut SegState, a: usize, b: usize) {
    let (v, _) = pointer(g);
    if a > b || a == 0 || b > v.len() {
        return;
    }
    let (from, to) = (v[a - 1].0, v[b - 1].1);
    if let Some(d) = open_data(g) {
        d.drain(from..to);
    }
    point_to(g, &v, a - 1);
}

#[unsafe(no_mangle)]
pub extern "C" fn GpiDeleteElement(hps: u32) -> u32 {
    let Some(g) = editing(hps) else { return 0 };
    let n = pointer(g).1;
    delete(g, n, n);
    1
}

#[unsafe(no_mangle)]
pub extern "C" fn GpiDeleteElementRange(hps: u32, a: i32, b: i32) -> u32 {
    let Some(g) = editing(hps) else { return 0 };
    let n = pointer(g).0.len() as i32;
    if n > 0 {
        let (a, b) = (a.clamp(1, n), b.clamp(1, n));
        delete(g, a.min(b) as usize, a.max(b) as usize);
    }
    1
}

/// The labels themselves stay.
#[unsafe(no_mangle)]
pub extern "C" fn GpiDeleteElementsBetweenLabels(hps: u32, a: i32, b: i32) -> u32 {
    let Some(g) = editing(hps) else { return 0 };
    let (Some(a), Some(b)) = (find_label(g, a), find_label(g, b)) else { return 0 };
    let (a, b) = (a.min(b), a.max(b));
    if b > a + 1 {
        delete(g, a + 1, b - 1);
    } else {
        let (v, _) = pointer(g);
        point_to(g, &v, a);
    }
    1
}

/// The current element: its type, description and contents.
fn current(g: &mut SegState) -> Option<(i32, Vec<u8>, Vec<u8>)> {
    let (a, b) = g.ed.cur;
    if a == b {
        err(PMERR_NO_CURRENT_ELEMENT);
        return None;
    }
    let d = open_data(g)?[a..b].to_vec();
    if d[0] == BEGIN_ELEMENT {
        let n = goca::order_len(&d)?;
        if let Some(Order::BeginElement { ty, desc }) = goca::decode(&d[..n], true).into_iter().next() {
            let end = d.len() - if d.ends_with(&[END_ELEMENT, 0]) && d.len() >= n + 2 { 2 } else { 0 };
            return Some((ty, desc, d[n..end].to_vec()));
        }
    }
    Some((d[0] as i32, Vec::new(), d))
}

/// GpiQueryElementType(hps, plType, lLength, pszData): the type (an order
/// code, or what GpiBeginElement gave) and description; returns the
/// length of the contents.
#[unsafe(no_mangle)]
pub extern "C" fn GpiQueryElementType(hps: u32, pty: *mut i32, len: i32, desc: *mut u8) -> i32 {
    let Some(g) = editing(hps) else { return GPI_ALTERROR };
    let Some((ty, text, d)) = current(g) else { return GPI_ALTERROR };
    write(pty, ty);
    if len > 0 && !desc.is_null() {
        let n = text.iter().position(|&b| b == 0).unwrap_or(text.len()).min(len as usize - 1);
        unsafe {
            core::ptr::copy_nonoverlapping(text.as_ptr(), desc, n);
            *desc.add(n) = 0;
        }
    }
    d.len() as i32
}

#[unsafe(no_mangle)]
pub extern "C" fn GpiQueryElement(hps: u32, off: i32, max: i32, out: *mut u8) -> i32 {
    let Some(g) = editing(hps) else { return GPI_ALTERROR };
    let Some((_, _, d)) = current(g) else { return GPI_ALTERROR };
    if off < 0 || off as usize > d.len() || max < 0 || (max > 0 && out.is_null()) {
        err(PMERR_INV_ELEMENT_OFFSET);
        return GPI_ALTERROR;
    }
    let d = &d[off as usize..];
    let n = d.len().min(max as usize);
    unsafe { core::ptr::copy_nonoverlapping(d.as_ptr(), out, n) };
    n as i32
}

fn text(p: *const u8) -> Vec<u8> {
    if p.is_null() { Vec::new() } else { (0..251).map(|i| unsafe { *p.add(i) }).take_while(|&b| b != 0).collect() }
}

/// GpiBeginElement(hps, lType, pszDesc)
#[unsafe(no_mangle)]
pub extern "C" fn GpiBeginElement(hps: u32, ty: i32, desc: *const u8) -> u32 {
    let Some(g) = seg_state(hps) else { return 0 };
    if g.ed.in_elem {
        err(PMERR_ALREADY_IN_ELEMENT);
        return 0;
    }
    g.ed.in_elem = true;
    rec(hps, || Order::BeginElement { ty, desc: text(desc) });
    1
}

#[unsafe(no_mangle)]
pub extern "C" fn GpiEndElement(hps: u32) -> u32 {
    let Some(g) = seg_state(hps) else { return 0 };
    if !g.ed.in_elem {
        err(PMERR_NOT_IN_ELEMENT);
        return 0;
    }
    rec(hps, || Order::EndElement);
    g.ed.in_elem = false;
    1
}

/// GpiElement(hps, lType, pszDesc, lLength, pbData): an element of orders.
#[unsafe(no_mangle)]
pub extern "C" fn GpiElement(hps: u32, ty: i32, desc: *const u8, len: i32, data: *const u8) -> i32 {
    if len < 0 || (len > 0 && data.is_null()) {
        return GPI_ERROR;
    }
    let d = if len == 0 { &[][..] } else { unsafe { core::slice::from_raw_parts(data, len as usize) } };
    let d = &d[..goca::whole_orders(d, d.len(), false)];
    if GpiBeginElement(hps, ty, desc) == 0 {
        return GPI_ERROR;
    }
    let mut shows = true;
    let mut at = 0;
    while let Some(n) = goca::order_len(&d[at..]) {
        let one = d[at..at + n].to_vec();
        shows = rec(hps, || Order::Unknown(one));
        at += n;
    }
    if shows {
        gpiseg::quiet(hps, || gpiseg::play(hps, d, true, &mut gpiseg::Play::default()));
    }
    GpiEndElement(hps);
    GPI_OK
}

#[unsafe(no_mangle)]
pub extern "C" fn GpiLabel(hps: u32, l: i32) -> u32 {
    let Some(g) = seg_state(hps) else { return 0 };
    if g.ed.in_elem {
        err(PMERR_INV_IN_ELEMENT);
        return 0;
    }
    rec(hps, || Order::Label(l));
    1
}

/// GpiComment(hps, lLength, pbData): bytes of the application's.
#[unsafe(no_mangle)]
pub extern "C" fn GpiComment(hps: u32, len: i32, data: *const u8) -> u32 {
    if entry(st(), hps).is_none() || !(0..=255).contains(&len) || (len > 0 && data.is_null()) {
        return 0;
    }
    rec(hps, || Order::Comment((0..len as usize).map(|i| unsafe { *data.add(i) }).collect()));
    1
}

/// GpiErrorSegmentData(hps, plSegment, plContext): drawing segments does
/// not stop at errors here, so there is none to tell of: segment 0.
#[unsafe(no_mangle)]
pub extern "C" fn GpiErrorSegmentData(hps: u32, seg: *mut i32, ctx: *mut i32) -> i32 {
    if entry(st(), hps).is_none() {
        return GPI_ALTERROR;
    }
    write(seg, 0);
    write(ctx, 0);
    0
}

/// GpiCallSegmentMatrix(hps, lSegment, lCount, pmatlfArray, lOptions):
/// draw a segment with an instance transform.
#[unsafe(no_mangle)]
pub extern "C" fn GpiCallSegmentMatrix(hps: u32, id: i32, n: i32, m: *const i32, opt: i32) -> i32 {
    let Some(e) = entry(st(), hps) else { return GPI_ERROR };
    if id <= 0 || !(0..=9).contains(&n) || (n > 0 && m.is_null()) {
        return GPI_ERROR;
    }
    let given = if n == 0 { gpi::Matrix::IDENTITY } else { gpi::Matrix::from_lf(&(0..n as usize).map(|i| unsafe { m.add(i).read_unaligned() }).collect::<Vec<_>>()) };
    let model = e.ps.model;
    let Some(new) = gpi::Matrix::combine(&model, &given, opt) else { return GPI_ERROR };
    let own = !e.gpi.seg.ed.in_elem;
    if own {
        rec(hps, || Order::BeginElement { ty: 7, desc: Vec::new() });
    }
    rec(hps, || Order::Push(Attr::ModelTransform { flags: gpiseg::gstm_flags(opt), m: gpiseg::goca_matrix(&given) }));
    rec(hps, || Order::CallSegment(id as u32));
    let shows = rec(hps, || Order::Pop);
    if own {
        rec(hps, || Order::EndElement);
    }
    if !shows {
        return GPI_OK;
    }
    let Some(i) = e.gpi.seg.segs.iter().position(|s| s.id == id) else {
        err(PMERR_SEG_NOT_FOUND);
        return GPI_ERROR;
    };
    e.ps.set_model(new);
    gpiseg::quiet(hps, || gpiseg::call_seg(hps, i));
    if let Some(e) = entry(st(), hps) {
        e.ps.set_model(model);
    }
    GPI_OK
}

// ---- Order of the chain ----

/// GpiSetSegmentPriority(hps, lSegid, lRefSegid, lOrder): put a segment
/// before (LOWER_PRI -1) or after (HIGHER_PRI 1) another in the chain;
/// with no other, last or first.
#[unsafe(no_mangle)]
pub extern "C" fn GpiSetSegmentPriority(hps: u32, id: i32, other: i32, order: i32) -> u32 {
    let Some(g) = seg_state(hps) else { return 0 };
    if id == other {
        err(PMERR_SEG_AND_REFSEG_ARE_SAME);
        return 0;
    }
    let at = g.segs.iter().position(|s| s.id == id && id > 0);
    let (Some(at), true, true) = (at, order == 1 || order == -1, other == 0 || g.segs.iter().any(|s| s.id == other)) else {
        err(PMERR_SEG_NOT_FOUND);
        return 0;
    };
    let mut s = g.segs.remove(at);
    s.attrs |= 1 << ATTR_CHAINED;
    let to = match g.segs.iter().position(|s| s.id == other && other != 0) {
        Some(i) => i + (order == 1) as usize,
        None if order == -1 => g.segs.len(),
        None => 0,
    };
    g.segs.insert(to, s);
    1
}

/// GpiQuerySegmentPriority(hps, lRefSegid, lOrder): the segment before or
/// after another in the chain; the first or last for 0.
#[unsafe(no_mangle)]
pub extern "C" fn GpiQuerySegmentPriority(hps: u32, other: i32, order: i32) -> i32 {
    let Some(g) = seg_state(hps) else { return GPI_ALTERROR };
    let v: Vec<i32> = g.segs.iter().filter(|s| s.id != 0 && s.attrs & 1 << ATTR_CHAINED != 0).map(|s| s.id).collect();
    if other == 0 {
        return if order == -1 { v.first() } else { v.last() }.copied().unwrap_or(0);
    }
    let Some(i) = v.iter().position(|&s| s == other) else {
        err(PMERR_SEG_NOT_FOUND);
        return GPI_ALTERROR;
    };
    if order == -1 { i.checked_sub(1).map(|i| v[i]) } else { v.get(i + 1).copied() }.unwrap_or(0)
}

// ---- Tags, the graphics field, viewing limits ----

/// GpiSetTag(hps, lTag): what correlation reports for the primitives
/// that follow (0: nothing).
#[unsafe(no_mangle)]
pub extern "C" fn GpiSetTag(hps: u32, tag: i32) -> u32 {
    let Some(e) = entry(st(), hps) else { return 0 };
    e.ps.will_change_attrs();
    e.ps.attrs.tag = tag;
    rec_attr(hps, || Attr::PickId(tag));
    1
}

#[unsafe(no_mangle)]
pub extern "C" fn GpiQueryTag(hps: u32, out: *mut i32) -> u32 {
    entry(st(), hps).is_some_and(|e| write(out, e.ps.attrs.tag)) as u32
}

#[unsafe(no_mangle)]
pub extern "C" fn GpiSetDefTag(hps: u32, tag: i32) -> u32 {
    let Some(e) = entry(st(), hps) else { return 0 };
    e.ps.defaults.tag = tag;
    1
}

#[unsafe(no_mangle)]
pub extern "C" fn GpiQueryDefTag(hps: u32, out: *mut i32) -> u32 {
    entry(st(), hps).is_some_and(|e| write(out, e.ps.defaults.tag)) as u32
}

/// GpiSetGraphicsField(hps, prclField): clip to a rectangle of the page.
#[unsafe(no_mangle)]
pub extern "C" fn GpiSetGraphicsField(hps: u32, r: *const RectL) -> u32 {
    gpiapi::refresh(st(), hps);
    let (Some(e), Some(r)) = (entry(st(), hps), read(r)) else { return 0 };
    if r.left > r.right || r.bottom > r.top {
        err(PMERR_INV_GRAPHICS_FIELD);
        return 0;
    }
    e.ps.set_graphics_field(Some(Rect::new(r.left, r.bottom, r.right, r.top)));
    1
}

#[unsafe(no_mangle)]
pub extern "C" fn GpiQueryGraphicsField(hps: u32, out: *mut RectL) -> u32 {
    let Some(e) = entry(st(), hps) else { return 0 };
    let r = e.ps.graphics_field().unwrap_or(Rect::new(0, 0, e.ps.page_size.0, e.ps.page_size.1));
    write(out, RectL { left: r.left, bottom: r.bottom, right: r.right, top: r.top }) as u32
}

/// Limits this wide are none.
fn unlimited(r: &RectL) -> bool {
    r.left <= i32::MIN / 2 && r.bottom <= i32::MIN / 2 && r.right >= i32::MAX / 2 && r.top >= i32::MAX / 2
}

fn set_limits(hps: u32, r: RectL) {
    let Some(e) = entry(st(), hps) else { return };
    if e.gpi.seg.ed.limits.is_none() && unlimited(&r) {
        return;
    }
    let none = unlimited(&r);
    e.ps.set_viewing_limits((!none).then_some(Rect { left: r.left, bottom: r.bottom, right: r.right, top: r.top }));
    e.gpi.seg.ed.limits = (!none).then_some(r);
}

/// A segment starts with the default viewing limits.
pub fn default_limits(hps: u32) {
    if let Some(r) = seg_state(hps).map(|g| RectL { ..g.view_limits }) {
        set_limits(hps, r);
    }
}

/// GpiSetViewingLimits(hps, prclLimits): clip to a rectangle of model
/// space (inclusive corners).
#[unsafe(no_mangle)]
pub extern "C" fn GpiSetViewingLimits(hps: u32, r: *const RectL) -> u32 {
    gpiapi::refresh(st(), hps);
    let (true, Some(r)) = (entry(st(), hps).is_some(), read(r)) else { return 0 };
    if rec(hps, || Order::ViewWindow { push: false, replace: true, rect: [r.left, r.bottom, r.right, r.top] }) {
        set_limits(hps, r);
    }
    1
}

#[unsafe(no_mangle)]
pub extern "C" fn GpiQueryViewingLimits(hps: u32, out: *mut RectL) -> u32 {
    let Some(g) = seg_state(hps) else { return 0 };
    let r = g.ed.limits.as_ref().unwrap_or(&RectL { left: i32::MIN / 2, bottom: i32::MIN / 2, right: i32::MAX / 2, top: i32::MAX / 2 });
    write(out, RectL { ..*r }) as u32
}

// ---- Dynamic segments ----

/// DCTL_ERASE: GpiErase before the GpiDraw... calls.
pub fn erase_first(hps: u32) {
    if seg_state(hps).is_some_and(|g| g.ed.erase) {
        gpiapi::GpiErase(hps);
        if let Some(g) = seg_state(hps) {
            g.segs.iter_mut().for_each(|s| s.drawn = false);
        }
    }
}

/// DCTL_DYNAMIC: the dynamic segments after the GpiDraw... calls.
pub fn dynamics_after(hps: u32) {
    if seg_state(hps).is_some_and(|g| g.ed.dynamic) {
        dynamics(hps, None, true);
    }
}

/// Whether a mix is not to be set (dynamic segments are being drawn).
pub fn mix_fixed(hps: u32, a: &Attr) -> bool {
    matches!(a, Attr::Mix(_) | Attr::BackMix(_) | Attr::Individual { attr: 3 | 4, .. }) && seg_state(hps).is_some_and(|g| g.ed.xor)
}

/// Draw (`on`) or remove the dynamic segments of a part of the chain:
/// exclusive OR does both.
fn dynamics(hps: u32, range: Option<(i32, i32)>, on: bool) {
    let Some(e) = entry(st(), hps) else { return };
    let g = &mut e.gpi.seg;
    let (a, b) = match range {
        None => (0, g.segs.len()),
        Some((first, last)) => {
            let Some(a) = g.segs.iter().position(|s| s.id == first) else { return };
            (a, g.segs.iter().skip(a).position(|s| s.id == last).map_or(g.segs.len(), |i| a + i + 1))
        }
    };
    let todo: Vec<usize> = (a..b).filter(|&i| g.segs[i].attrs & (1 << ATTR_CHAINED | 1 << ATTR_DYNAMIC) == 1 << ATTR_CHAINED | 1 << ATTR_DYNAMIC && g.segs[i].drawn != on).collect();
    let defaults = e.ps.defaults.clone();
    for b in [&mut e.ps.defaults.line, &mut e.ps.defaults.chr, &mut e.ps.defaults.marker, &mut e.ps.defaults.area, &mut e.ps.defaults.image] {
        b.mix = 4; // FM_XOR
        b.back_mix = 5; // BM_LEAVEALONE
    }
    g.ed.xor = true;
    for i in todo {
        gpiseg::draw_seg(hps, i, true);
        if let Some(g) = seg_state(hps) {
            g.segs[i].drawn = on;
        }
    }
    if let Some(e) = entry(st(), hps) {
        e.gpi.seg.ed.xor = false;
        e.ps.defaults = defaults;
    }
}

/// GpiDrawDynamics(hps): draw the dynamic segments (those of the range
/// GpiRemoveDynamics gave, if it did) with FM_XOR.
#[unsafe(no_mangle)]
pub extern "C" fn GpiDrawDynamics(hps: u32) -> u32 {
    let Some(g) = seg_state(hps) else { return 0 };
    let range = g.ed.range.take();
    erase_first(hps);
    dynamics(hps, range, true);
    1
}

/// GpiRemoveDynamics(hps, lFirstSegid, lLastSegid): take the dynamic
/// segments of a part of the chain off the screen, to change them.
#[unsafe(no_mangle)]
pub extern "C" fn GpiRemoveDynamics(hps: u32, first: i32, last: i32) -> u32 {
    let Some(g) = seg_state(hps) else { return 0 };
    g.ed.range = Some((first, last));
    dynamics(hps, Some((first, last)), false);
    1
}

// ---- Correlation ----

/// A correlation being done.
struct Pick {
    /// PICKSEL_ALL: invisible and undetectable segments too.
    all: bool,
    /// The segments being drawn, the root first, each with the tag its
    /// caller had when it called it.
    path: Vec<(i32, i32)>,
    hits: Vec<Vec<(i32, i32)>>,
}

/// Notes whether anything touches the clip.
struct Picker {
    hit: bool,
}

type Pt = (f64, f64);

/// Whether the segment a-b touches a rectangle.
fn crosses(a: Pt, b: Pt, r: (f64, f64, f64, f64)) -> bool {
    let (mut t0, mut t1) = (0.0f64, 1.0f64);
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    for (p, q) in [(-dx, a.0 - r.0), (dx, r.2 - a.0), (-dy, a.1 - r.1), (dy, r.3 - a.1)] {
        if p == 0.0 {
            if q < 0.0 {
                return false;
            }
        } else if p < 0.0 {
            t0 = t0.max(q / p);
        } else {
            t1 = t1.min(q / p);
        }
    }
    t0 <= t1
}

fn line_hits(pts: &[Pt], closed: bool, clip: &[Rect], grow: f64) -> bool {
    let n = pts.len();
    clip.iter().any(|c| {
        let r = (c.left as f64 - grow, c.bottom as f64 - grow, (c.right - 1) as f64 + grow, (c.top - 1) as f64 + grow);
        (0..if closed || n == 1 { n } else { n.saturating_sub(1) }).any(|i| crosses(pts[i], pts[(i + 1) % n], r))
    })
}

/// Whether a point is inside figures.
fn inside(p: Pt, figs: &[Vec<Pt>], winding: bool) -> bool {
    let (mut wind, mut odd) = (0, false);
    for f in figs {
        for (i, &a) in f.iter().enumerate() {
            let b = f[(i + 1) % f.len()];
            if (a.1 > p.1) != (b.1 > p.1) && p.0 < (b.0 - a.0) * (p.1 - a.1) / (b.1 - a.1) + a.0 {
                odd = !odd;
                wind += if b.1 > a.1 { 1 } else { -1 };
            }
        }
    }
    if winding { wind != 0 } else { odd }
}

impl Sink for Picker {
    fn fill(&mut self, clip: &[Rect], figs: &[Vec<Pt>], winding: bool, _: &Paint) {
        self.hit |= figs.iter().any(|f| line_hits(f, true, clip, 0.0)) || clip.iter().any(|c| inside((c.left as f64 + 0.5, c.bottom as f64 + 0.5), figs, winding));
    }
    fn stroke(&mut self, clip: &[Rect], pts: &[Pt], closed: bool, width: f64, _: Rgb, _: &[f64]) {
        self.hit |= line_hits(pts, closed, clip, (width - 1.0).max(0.0) / 2.0 + 0.5);
    }
    fn rects(&mut self, clip: &[Rect], rects: &[Rect], _: &Paint) {
        self.hit |= rects.iter().any(|r| clip.iter().any(|c| !r.intersect(c).is_empty()));
    }
    fn image(&mut self, clip: &[Rect], dst: Rect, _: i32, _: i32, _: &[Option<Rgb>]) {
        self.hit |= clip.iter().any(|c| !dst.intersect(c).is_empty());
    }
    /// (Text counts with its box: [`after`].)
    fn glyphs(&mut self, _: &[Rect], _: &GlyphRun) {}
    fn as_any(&mut self) -> &mut dyn core::any::Any {
        self
    }
}

fn picker_hit(hps: u32) -> bool {
    let Some(e) = entry(st(), hps) else { return false };
    let mut k = e.ps.sink.borrow_mut();
    k.as_mut().and_then(|k| k.as_any().downcast_mut::<Picker>()).is_some_and(|p| core::mem::replace(&mut p.hit, false))
}

/// Before an order of a segment is played.
pub fn before(hps: u32, _: &Order) {
    if seg_state(hps).is_some_and(|g| g.ed.picking()) {
        picker_hit(hps);
        if let Some(e) = entry(st(), hps) {
            e.ps.bounds = None;
        }
    }
}

/// After it: a hit if it touched the aperture.
pub fn after(hps: u32, o: &Order) {
    if !seg_state(hps).is_some_and(|g| g.ed.picking()) || matches!(o, Order::CallSegment(_)) {
        return;
    }
    let mut hit = picker_hit(hps);
    let Some(e) = entry(st(), hps) else { return };
    if matches!(o, Order::CharString { .. } | Order::CharStringExt { .. } | Order::Marker { .. } | Order::SetPel(_)) {
        if let Some(b) = e.ps.bounds {
            let b = b.offset(e.ps.origin.x, e.ps.origin.y);
            hit |= e.ps.clip.iter().any(|c| !b.intersect(c).is_empty());
        }
    }
    let tag = e.ps.attrs.tag;
    let Some(p) = &mut e.gpi.seg.ed.pick else { return };
    if !hit || tag == 0 || p.path.iter().any(|s| s.0 == 0) {
        return;
    }
    // Innermost first: each segment with the tag in force in it.
    let mut v = Vec::new();
    let mut tag = tag;
    for &(id, caller) in p.path.iter().rev() {
        v.push((id, tag));
        tag = caller;
    }
    if !p.hits.contains(&v) {
        p.hits.push(v);
    }
}

/// A segment is called.
pub fn enter(hps: u32, id: i32) {
    let Some(e) = entry(st(), hps) else { return };
    let tag = e.ps.attrs.tag;
    if let Some(p) = &mut e.gpi.seg.ed.pick {
        p.path.push((id, tag));
    }
}

pub fn leave(hps: u32) {
    if let Some(p) = seg_state(hps).and_then(|g| g.ed.pick.as_mut()) {
        p.path.pop();
    }
}

/// Correlate the segments `todo`; the arguments are as for the calls.
fn correlate(hps: u32, todo: Vec<usize>, ty: i32, at: *const PointL, max: i32, depth: i32, out: *mut i32) -> i32 {
    let bad = if ty != 0 && ty != PICKSEL_ALL {
        PMERR_INV_CORRELATE_TYPE
    } else if max < 0 {
        PMERR_INV_MAX_HITS
    } else if depth < 0 {
        PMERR_INV_CORRELATE_DEPTH
    } else {
        0
    };
    if bad != 0 {
        err(bad);
        return GPI_ALTERROR;
    }
    gpiapi::refresh(st(), hps);
    let (Some(e), Some(at)) = (entry(st(), hps), read(at)) else { return GPI_ALTERROR };
    if e.gpi.seg.ed.picking() {
        return GPI_ALTERROR;
    }
    let cell = e.ps.defaults.char_box.1 >> 16;
    let ap = e.ps.aperture((at.x, at.y), e.gpi.pick_size, cell);
    let origin = e.ps.origin;
    let vis = e.ps.vis().to_vec();
    let (bounds, sink, colors) = (e.ps.bounds, e.ps.sink.borrow_mut().take(), (e.color_index, e.back_index));
    let saved = e.ps.save();
    e.ps.set_clip_region(None);
    e.ps.set_clip_path(0, 0);
    e.ps.set_vis(origin, vec![ap.offset(origin.x, origin.y)]);
    (e.ps.display, e.ps.collect_bounds) = (true, true);
    *e.ps.sink.borrow_mut() = Some(Box::new(Picker { hit: false }));
    let all = ty == PICKSEL_ALL;
    e.gpi.seg.ed.pick = Some(Pick { all, path: Vec::new(), hits: Vec::new() });
    gpiseg::quiet(hps, || {
        for i in todo {
            let Some(s) = seg_state(hps).and_then(|g| g.segs.get(i)) else { continue };
            let seen = s.attrs & (1 << ATTR_VISIBLE) != 0 && s.attrs & (1 << ATTR_DETECTABLE) != 0;
            if s.id != 0 && (all || seen) {
                enter(hps, s.id);
                gpiseg::draw_seg(hps, i, true);
                leave(hps);
            }
        }
    });
    let Some(e) = entry(st(), hps) else { return GPI_ALTERROR };
    let hits = e.gpi.seg.ed.pick.take().map(|p| p.hits).unwrap_or_default();
    *e.ps.sink.borrow_mut() = sink;
    e.ps.restore(saved);
    e.ps.set_vis(origin, vis);
    e.ps.bounds = bounds;
    (e.color_index, e.back_index) = colors;
    // The last hit first.
    let mut p = out;
    for h in hits.iter().rev().take(if out.is_null() { 0 } else { max as usize }) {
        for k in 0..depth as usize {
            let (s, t) = h.get(k).copied().unwrap_or((0, 0));
            unsafe {
                p.write_unaligned(s);
                p.add(1).write_unaligned(t);
                p = p.add(2);
            }
        }
    }
    hits.len() as i32
}

fn chain(g: &SegState, a: usize, b: usize) -> Vec<usize> {
    (a..b).filter(|&i| g.segs[i].attrs & 1 << ATTR_CHAINED != 0).collect()
}

/// GpiCorrelateChain(hps, lType, pptlPick, lMaxHits, lMaxDepth, alSegTag):
/// the tagged primitives of the chain that touch the pick aperture at a
/// point of the page, as pairs of segment and tag, each hit with the
/// segments that called its segment.
#[unsafe(no_mangle)]
pub extern "C" fn GpiCorrelateChain(hps: u32, ty: i32, at: *const PointL, max: i32, depth: i32, out: *mut i32) -> i32 {
    let Some(g) = seg_state(hps) else { return GPI_ALTERROR };
    correlate(hps, chain(g, 0, g.segs.len()), ty, at, max, depth, out)
}

#[unsafe(no_mangle)]
pub extern "C" fn GpiCorrelateFrom(hps: u32, first: i32, last: i32, ty: i32, at: *const PointL, max: i32, depth: i32, out: *mut i32) -> i32 {
    let Some(g) = seg_state(hps) else { return GPI_ALTERROR };
    let Some(a) = g.segs.iter().position(|s| s.id == first && first != 0) else {
        err(PMERR_SEG_NOT_FOUND);
        return GPI_ALTERROR;
    };
    let b = g.segs.iter().skip(a).position(|s| s.id == last).map_or(g.segs.len(), |i| a + i + 1);
    correlate(hps, chain(g, a, b), ty, at, max, depth, out)
}

#[unsafe(no_mangle)]
pub extern "C" fn GpiCorrelateSegment(hps: u32, id: i32, ty: i32, at: *const PointL, max: i32, depth: i32, out: *mut i32) -> i32 {
    let Some(g) = seg_state(hps) else { return GPI_ALTERROR };
    let Some(i) = g.segs.iter().position(|s| s.id == id && id != 0) else {
        err(PMERR_SEG_NOT_FOUND);
        return GPI_ALTERROR;
    };
    correlate(hps, vec![i], ty, at, max, depth, out)
}

/// GpiSuspendPlay / GpiResumePlay(hps): stop and go on playing a metafile
/// from another thread; here GpiPlayMetaFile ends before they can come.
#[unsafe(no_mangle)]
pub extern "C" fn GpiSuspendPlay(hps: u32) -> u32 {
    entry(st(), hps).is_some() as u32
}

#[unsafe(no_mangle)]
pub extern "C" fn GpiResumePlay(hps: u32) -> u32 {
    entry(st(), hps).is_some() as u32
}
