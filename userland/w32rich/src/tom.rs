//! The Text Object Model and IRichEditOle: what EM_GETOLEINTERFACE gives
//! for RichEdit 2.0 and later (FrontPage's HTML view keeps its text by
//! ITextDocument). One `Shared` per control holds both interfaces; ranges
//! and the fonts and paragraphs of ranges are objects of their own. A
//! range's ends are kept in the control (`Rich::ranges`), which moves them
//! with each edit; positions count the story's final paragraph mark, as
//! Windows' do (a range may end at `len() + 1`).
//!
//! All the interfaces share one table of stubs: each knows its slot only,
//! the object says which interface it is (`Head::kind`), and `NARGS` how
//! many arguments to take off the stack.
//!
//! Not here: IDispatch's calls (late binding), files (Open, Save), objects
//! in the text, tables, other stories than the main one.

use alloc::boxed::Box;
use alloc::vec::Vec;

use super::*;

const S_OK: u32 = 0;
const S_FALSE: u32 = 1;
const E_NOTIMPL: u32 = 0x8000_4001;
const E_NOINTERFACE: u32 = 0x8000_4002;
const E_FAIL: u32 = 0x8000_4005;
const E_INVALIDARG: u32 = 0x8007_0057;
const E_ACCESSDENIED: u32 = 0x8007_0005;
const CO_E_RELEASED: u32 = 0x8004_01ff;

const TOM_TRUE: i32 = -1;
const TOM_UNDEFINED: i32 = -9999999;
const TOM_TOGGLE: i32 = -9999998;
const TOM_AUTOCOLOR: i32 = -9999997;
const TOM_DEFAULT: i32 = -9999996;
const TOM_SUSPEND: i32 = -9999995;
const TOM_RESUME: i32 = -9999994;

const K_OLE: u32 = 0;
const K_DOC: u32 = 1;
const K_RANGE: u32 = 2;
const K_SEL: u32 = 3;
const K_FONT: u32 = 4;
const K_PARA: u32 = 5;

/// Arguments of each method, with `this` (IUnknown and IDispatch first).
static NARGS: [&[u8]; 6] = [
    // IRichEditOle
    &[3, 1, 1, 2, 1, 1, 4, 2, 4, 3, 3, 3, 3, 2, 3, 1, 2, 4, 4],
    // ITextDocument
    &[3, 1, 1, 2, 4, 6, 9, 2, 2, 2, 2, 2, 2, 2, 2, 1, 4, 4, 2, 2, 1, 1, 3, 3, 4, 4],
    // ITextRange
    &RANGE_ARGS,
    // ITextSelection
    &RANGE_ARGS,
    // ITextFont
    &[
        3, 1, 1, 2, 4, 6, 9, 2, 2, 2, 3, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2,
    ],
    // ITextPara
    &[
        3, 1, 1, 2, 4, 6, 9, 2, 2, 2, 3, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 4, 3, 2, 2, 2, 2, 2, 2, 2, 4, 1, 2, 5,
    ],
];
static RANGE_ARGS: [u8; 68] = [
    3, 1, 1, 2, 4, 6, 9, // IUnknown, IDispatch
    2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, // 7 GetText .. 23 GetStoryType
    2, 3, 3, 4, 3, 3, 3, 3, 1, 4, 4, // 24 Collapse .. 34 EndOf
    4, 4, 4, 4, 4, 4, 4, 4, 4, // 35 Move .. 43 MoveEndUntil
    5, 5, 5, 4, 2, 2, 3, 4, 2, 2, 4, 5, 2, 2, // 44 FindText .. 57 GetEmbeddedObject
    2, 2, 2, 5, 5, 5, 5, 4, 4, 2, // ITextSelection: 58 GetFlags .. 67 TypeText
];

/// The arguments that are floats (bit i: argument i). Win64 passes those
/// in XMM registers.
#[cfg(target_arch = "x86_64")]
fn floats(kind: u32, slot: u32) -> u32 {
    match (kind, slot) {
        // ITextDocument::SetDefaultTabStop
        (K_DOC, 14) => 2,
        // SetKerning, SetPosition, SetSize, SetSpacing
        (K_FONT, 33 | 41 | 47 | 51) => 2,
        // SetListTab, SetRightIndent, SetSpaceAfter, SetSpaceBefore,
        // AddTab, DeleteTab; SetIndents; SetLineSpacing
        (K_PARA, 33 | 41 | 45 | 47 | 51 | 53) => 2,
        (K_PARA, 42) => 0xe,
        (K_PARA, 43) => 4,
        _ => 0,
    }
}

const STUBS: usize = 68;
#[cfg(target_arch = "x86")]
core::arch::global_asm!(
    "__rs2_tom_stubs:",
    ".set rs2_tom_slot, 0",
    ".rept 68",
    ".byte 0x68", // push slot
    ".long rs2_tom_slot",
    ".byte 0xe9", // jmp common
    ".long __rs2_tom_common - . - 4",
    ".set rs2_tom_slot, rs2_tom_slot + 1",
    ".endr",
    "__rs2_tom_common:",
    "push ebp",
    "mov ebp, esp",
    "sub esp, 16",
    "and esp, -16",
    "mov eax, [ebp+4]",
    "mov [esp], eax",
    "lea eax, [ebp+12]",
    "mov [esp+4], eax",
    "call {f}",
    "mov esp, ebp",
    "pop ebp",
    "pop ecx",
    "pop ecx",
    "add esp, edx",
    "jmp ecx",
    f = sym tom_call,
);
// The arguments go to their home slots, before those on the stack; the
// floats among them to a table of their own.
#[cfg(target_arch = "x86_64")]
core::arch::global_asm!(
    "__rs2_tom_stubs:",
    ".set rs2_tom_slot, 0",
    ".rept 68",
    ".byte 0xb8", // mov eax, slot
    ".long rs2_tom_slot",
    ".byte 0xe9", // jmp common
    ".long __rs2_tom_common - . - 4",
    ".set rs2_tom_slot, rs2_tom_slot + 1",
    ".endr",
    ".def __rs2_tom_common; .scl 3; .type 32; .endef",
    ".seh_proc __rs2_tom_common",
    "__rs2_tom_common:",
    "sub rsp, 56",
    ".seh_stackalloc 56",
    ".seh_endprologue",
    "mov [rsp+64], rcx",
    "mov [rsp+72], rdx",
    "mov [rsp+80], r8",
    "mov [rsp+88], r9",
    "movss [rsp+36], xmm1",
    "movss [rsp+40], xmm2",
    "movss [rsp+44], xmm3",
    "mov ecx, eax",
    "lea rdx, [rsp+64]",
    "lea r8, [rsp+32]",
    "call {f}",
    "add rsp, 56",
    "ret",
    ".seh_endproc",
    f = sym tom_call64,
);
unsafe extern "C" {
    fn __rs2_tom_stubs();
}

/// A method's arguments: `a[i]` a number (a float's bits), `a.p[i]` an
/// address.
struct Args {
    n: [u32; 9],
    p: [usize; 9],
}

impl core::ops::Index<usize> for Args {
    type Output = u32;
    fn index(&self, i: usize) -> &u32 {
        &self.n[i]
    }
}

const NO_ARGS: Args = Args { n: [0; 9], p: [0; 9] };

#[repr(C)]
struct Head {
    vt: *const usize,
    kind: u32,
    shared: *mut Shared,
    /// (The document's two interfaces count in `Shared`.)
    refs: u32,
}

#[repr(C)]
pub struct Shared {
    ole: Head,
    doc: Head,
    refs: u32,
    /// The control; 0 once it is gone.
    h: u32,
    vtable: [usize; STUBS],
}

/// The place in `Rich::ranges` that means the selection, and none.
const SEL: usize = usize::MAX;
const NONE: usize = usize::MAX - 1;

#[repr(C)]
struct Range {
    head: Head,
    slot: usize,
}

/// A font or paragraph format: a range's, or (slot `NONE`) a copy.
#[repr(C)]
struct Format {
    head: Head,
    slot: usize,
    cf: CharFmt,
    pf: ParaFmt,
    /// What a copy defines (CFM_* or PFM_*).
    mask: u32,
}

/// EM_GETOLEINTERFACE: the control's IRichEditOle, with a reference.
pub fn interface(h: u32) -> usize {
    let Some(t) = st(h) else { return 0 };
    if t.tom.is_null() {
        let head = |kind| Head { vt: core::ptr::null(), kind, shared: core::ptr::null_mut(), refs: 0 };
        let mut s = Box::new(Shared { ole: head(K_OLE), doc: head(K_DOC), refs: 1, h, vtable: [0; STUBS] });
        for (i, v) in s.vtable.iter_mut().enumerate() {
            *v = __rs2_tom_stubs as *const () as usize + 10 * i;
        }
        let p = Box::into_raw(s);
        unsafe {
            let vt = (&raw const (*p).vtable) as *const usize;
            for f in [&mut (*p).ole, &mut (*p).doc] {
                f.vt = vt;
                f.shared = p;
            }
        }
        t.tom = p;
    }
    unsafe { (*t.tom).refs += 1 };
    t.tom as usize
}

/// The control goes: its objects stay for who has them.
pub fn gone(p: *mut Shared) {
    if !p.is_null() {
        unsafe { (*p).h = 0 };
        unref(p);
    }
}

fn unref(p: *mut Shared) -> u32 {
    let s = unsafe { &mut *p };
    s.refs -= 1;
    let r = s.refs;
    if r == 0 {
        drop(unsafe { Box::from_raw(p) });
    }
    r
}

/// A range's place: freed when the object goes.
fn new_slot(h: u32, r: (usize, usize)) -> usize {
    let Some(t) = st(h) else { return NONE };
    match t.ranges.iter().position(|x| x.is_none()) {
        Some(i) => {
            t.ranges[i] = Some(r);
            t.range_uses[i] = 1;
            i
        }
        None => {
            t.ranges.push(Some(r));
            t.range_uses.push(1);
            t.ranges.len() - 1
        }
    }
}

fn free_slot(h: u32, slot: usize) {
    if let Some(t) = st(h).filter(|t| slot < t.ranges.len()) {
        t.range_uses[slot] -= 1;
        if t.range_uses[slot] == 0 {
            t.ranges[slot] = None;
        }
    }
}

/// A range's font or paragraph format has the range's own place: it
/// follows where the range moves, and the place stays when the range
/// goes first (FrontPage colours all tags through one range's font).
fn share_slot(h: u32, slot: usize) -> usize {
    if let Some(n) = st(h).and_then(|t| t.range_uses.get_mut(slot)) {
        *n += 1;
    }
    slot
}

fn head(s: *mut Shared, kind: u32) -> Head {
    unsafe {
        (*s).refs += 1;
        Head { vt: (&raw const (*s).vtable) as *const usize, kind, shared: s, refs: 1 }
    }
}

fn new_range(s: *mut Shared, r: (usize, usize)) -> usize {
    let slot = new_slot(unsafe { (*s).h }, r);
    Box::into_raw(Box::new(Range { head: head(s, K_RANGE), slot })) as usize
}

fn new_format(s: *mut Shared, kind: u32, slot: usize, cf: CharFmt, pf: ParaFmt, mask: u32) -> usize {
    Box::into_raw(Box::new(Format { head: head(s, kind), slot, cf, pf, mask })) as usize
}

/// Where a range is.
fn get(h: u32, slot: usize) -> (usize, usize) {
    let Some(t) = st(h) else { return (0, 0) };
    if slot == SEL { t.sel() } else { t.ranges.get(slot).copied().flatten().unwrap_or((0, 0)) }
}

/// Move a range; the selection shows.
fn put(h: u32, slot: usize, a: usize, b: usize) {
    let Some(t) = st(h) else { return };
    let n = t.len();
    let (a, b) = (a.min(b), a.max(b));
    // (The mark that ends the story can't be passed, nor the caret put
    // after it.)
    let a = if a == b { a.min(n) } else { a };
    if slot == SEL {
        set_sel(h, a, b);
        scroll_caret(h);
        place_caret(h);
    } else if let Some(r) = t.ranges.get_mut(slot) {
        *r = Some((a, if a == b { a } else { b.min(n + 1) }));
    }
}

fn out(p: usize, v: i32) -> u32 {
    if p == 0 {
        return E_INVALIDARG;
    }
    wr32(p, 0, v as u32);
    S_OK
}

/// An optional result (pDelta).
fn opt(p: usize, v: i32) {
    if p != 0 {
        wr32(p, 0, v as u32);
    }
}

/// No object, for an interface result.
fn none(p: usize) {
    if p != 0 {
        wrp(p, 0, 0);
    }
}

fn outf(p: usize, v: f32) -> u32 {
    out(p, v.to_bits() as i32)
}

fn done(changed: bool) -> u32 {
    if changed { S_OK } else { S_FALSE }
}

/// OLEAUT32's SysAllocStringLen, found when first needed (most programs
/// with a rich edit never do).
fn bstr(s: &[u16]) -> usize {
    use core::sync::atomic::{AtomicUsize, Ordering};
    static F: AtomicUsize = AtomicUsize::new(0);
    let mut f = F.load(Ordering::Relaxed);
    if f == 0 {
        let m = unsafe { LoadLibraryA(c"OLEAUT32.DLL".as_ptr() as *const u8) };
        f = if m == 0 { 0 } else { unsafe { GetProcAddress(m, c"SysAllocStringLen".as_ptr() as *const u8) } };
        if f == 0 {
            return 0;
        }
        F.store(f, Ordering::Relaxed);
    }
    let f: unsafe extern "stdcall" fn(*const u16, u32) -> usize = unsafe { core::mem::transmute(f) };
    unsafe { f(s.as_ptr(), s.len() as u32) }
}

fn out_bstr(p: usize, s: &[u16]) -> u32 {
    if p == 0 {
        return E_INVALIDARG;
    }
    let b = if s.is_empty() { 0 } else { bstr(s) };
    wrp(p, 0, b);
    if b == 0 { S_FALSE } else { S_OK }
}

fn read_bstr(p: usize) -> Vec<u16> {
    if p == 0 {
        return Vec::new();
    }
    let n = rd32(p - 4, 0) as usize / 2;
    (0..n).map(|i| rd16(p, 2 * i)).collect()
}

// ---- Edits ----

/// Where a position goes when [a, b) becomes n characters.
fn moved(p: usize, a: usize, b: usize, n: usize) -> usize {
    if p <= a {
        p
    } else if p >= b {
        p - b + a + n
    } else {
        a
    }
}

impl Rich {
    /// [a, b) became n characters: the ranges follow.
    pub fn edited(&mut self, a: usize, b: usize, n: usize) {
        for r in self.ranges.iter_mut().flatten() {
            *r = (moved(r.0, a, b, n), moved(r.1, a, b, n));
        }
    }

    /// The text becomes `new` (undo): the part that differs is an edit.
    pub fn edited_to(&mut self, new: &[u16]) {
        if self.ranges.iter().all(|r| r.is_none()) {
            return;
        }
        let old = &self.doc.text;
        let a = old.iter().zip(new).take_while(|(x, y)| x == y).count();
        let most = old.len().min(new.len()) - a;
        let e = old.iter().rev().zip(new.iter().rev()).take(most).take_while(|(x, y)| x == y).count();
        let (b, n) = (old.len() - e, new.len() - e - a);
        self.edited(a, b, n);
    }
}

/// After a change made by a range: the caret and the scrolling stay.
fn changed(h: u32) {
    relayout(h);
    clamp_scroll(h);
    let Some(t) = st(h) else { return };
    t.changed = true;
    t.modified = true;
    invalidate(h);
    place_caret(h);
}

enum New<'a> {
    Text(&'a [u16]),
    Doc(&'a Doc),
}

/// Replace a range's text; the range is then what was put in.
fn replace(h: u32, slot: usize, new: New) -> u32 {
    let (a, b) = get(h, slot);
    let Some(t) = st(h) else { return CO_E_RELEASED };
    let b = b.min(t.len());
    if readonly(h) || !may_change(h, a, b, 0, 0, 0) {
        return E_ACCESSDENIED;
    }
    let Some(t) = st(h) else { return CO_E_RELEASED };
    let text;
    let n = match &new {
        New::Text(s) => {
            text = plain_in(s, style(h) & ES_MULTILINE != 0);
            text.len()
        }
        New::Doc(d) => {
            text = Vec::new();
            d.len()
        }
    };
    if a == b && n == 0 {
        return S_OK;
    }
    let cf = if slot == SEL { t.insert_cf(a, b) } else if a < b { t.doc.cf[a] } else { t.doc.cf_for_insert(a) };
    t.checkpoint(false);
    t.doc.delete(a, b);
    match new {
        New::Text(_) => t.doc.insert(a, &text, cf),
        New::Doc(d) => t.doc.insert_doc(a, d),
    }
    if t.len() == 0 {
        t.doc.end_cf = cf;
    }
    t.edited(a, b, n);
    t.anchor = moved(t.anchor, a, b, n);
    t.active = moved(t.active, a, b, n);
    t.ins_cf = None;
    if slot == SEL {
        (t.anchor, t.active) = (a, a + n);
    } else if let Some(r) = t.ranges.get_mut(slot) {
        *r = Some((a, a + n));
    }
    changed(h);
    S_OK
}

/// Do something to a range as if it were the selection (the clipboard's
/// calls), which is put back afterwards.
fn as_selection(h: u32, slot: usize, f: impl FnOnce()) {
    if slot == SEL {
        return f();
    }
    let (a, b) = get(h, slot);
    let Some(t) = st(h) else { return };
    let keep = new_slot(h, t.sel());
    let back = t.anchor > t.active;
    let n = t.len();
    (t.anchor, t.active) = (a.min(n), b.min(n));
    f();
    let (sa, sb) = get(h, keep);
    free_slot(h, keep);
    let Some(t) = st(h) else { return };
    let now = t.sel();
    (t.anchor, t.active) = if back { (sb, sa) } else { (sa, sb) };
    if let Some(r) = t.ranges.get_mut(slot) {
        *r = Some(now);
    }
    invalidate(h);
    place_caret(h);
}

// ---- Units ----

/// The end of the unit (tomCharacter, tomWord...) position i is in: the
/// next one's start. None: no such unit here.
fn next(t: &Rich, unit: u32, i: usize) -> Option<usize> {
    let n = t.len();
    let end = n + 1;
    let after = |j: usize| if j > i { j } else { end };
    let run = |v: &dyn Fn(usize) -> u16| (i + 1..n).find(|&j| v(j) != v(i)).unwrap_or(end);
    if i >= end {
        return Some(end);
    }
    Some(match unit {
        1 => i + 1,
        2 => if i >= n { end } else { word_right(t, i) },
        3 => {
            let stop = |c: u16| c == b'.' as u16 || c == b'!' as u16 || c == b'?' as u16;
            let mut j = i;
            while j < n && t.doc.text[j] != CR && !stop(t.doc.text[j]) {
                j += 1;
            }
            while j < n && stop(t.doc.text[j]) {
                j += 1;
            }
            while j < n && t.doc.text[j] == 0x20 {
                j += 1;
            }
            if j >= n { end } else if t.doc.text[j] == CR { j + 1 } else { j }
        }
        4 => t.doc.para_end(i) + 1,
        5 => t.lines.get(t.line_of(i) + 1).map_or(end, |l| after(l.start)),
        6 => end,
        13 => if i >= n { end } else { run(&|j| t.doc.cf[j]) },
        14 => {
            let f = t.doc.pf_at(i);
            let mut j = t.doc.para_end(i) + 1;
            while j < n && t.doc.pf_at(j) == f {
                j = t.doc.para_end(j) + 1;
            }
            if j >= n { end } else { j }
        }
        _ => return None,
    })
}

/// The start of the unit the character before i is in.
fn prev(t: &Rich, unit: u32, i: usize) -> Option<usize> {
    let n = t.len();
    if i == 0 {
        return Some(0);
    }
    let last = i > n;
    Some(match unit {
        1 => i - 1,
        2 => if last { n } else { word_left(t, i) },
        3 => {
            let mut s = t.doc.para_start(i - 1);
            while let Some(e) = next(t, 3, s).filter(|&e| e < i) {
                s = e;
            }
            s
        }
        4 => t.doc.para_start(i - 1),
        5 => t.lines.get(t.line_of(i - 1)).map_or(0, |l| l.start),
        6 => 0,
        13 => {
            if last {
                return Some(n);
            }
            let f = t.doc.cf[i - 1];
            t.doc.cf[..i - 1].iter().rposition(|&c| c != f).map_or(0, |p| p + 1)
        }
        14 => {
            let f = t.doc.pf_at(i - 1);
            let mut s = t.doc.para_start(i - 1);
            while s > 0 && t.doc.pf_at(s - 1) == f {
                s = t.doc.para_start(s - 1);
            }
            s
        }
        _ => return None,
    })
}

/// The start of the unit i is in.
fn start_of(t: &Rich, unit: u32, i: usize) -> Option<usize> {
    prev(t, unit, (i + 1).min(t.len() + 1))
}

/// The end of the last unit a range touches.
fn end_of(t: &Rich, unit: u32, a: usize, b: usize) -> Option<usize> {
    if a < b && (b > t.len() || start_of(t, unit, b)? == b) { Some(b) } else { next(t, unit, b) }
}

/// Step `count` units from i: the new place and the units done.
fn step(t: &Rich, unit: u32, i: usize, count: i32, most: usize) -> Option<(usize, i32)> {
    if unit == 1 {
        let p = (i as i64 + count as i64).clamp(0, most as i64) as usize;
        return Some((p, p as i32 - i as i32));
    }
    let (mut p, mut k) = (i, 0);
    while k != count {
        let q = if count > 0 { next(t, unit, p)?.min(most) } else { prev(t, unit, p)? };
        if q == p {
            break;
        }
        p = q;
        k += count.signum();
    }
    Some((p, k))
}

/// MoveWhile and MoveUntil's set of characters: a string, or the C1_ bits
/// of GetStringType.
fn in_set(var: usize) -> Option<impl Fn(u16) -> bool> {
    if var == 0 {
        return None;
    }
    let (mut vt, mut v) = (rd16(var, 0), rdp(var, 8));
    if vt & 0x4000 != 0 && v != 0 {
        vt &= !0x4000;
        v = if vt == 2 { rd16(v, 0) as usize } else if vt == 8 { rdp(v, 0) } else { rd32(v, 0) as usize };
    }
    let set = match vt {
        8 => Some(read_bstr(v)),
        2 | 3 => None,
        _ => return None,
    };
    Some(move |c: u16| match &set {
        Some(s) => s.contains(&c),
        None => {
            let a = c as u8;
            let up = a.is_ascii_uppercase() || (0xc0..=0xde).contains(&c) && c != 0xd7;
            let low = a.is_ascii_lowercase() || (0xdf..=0xff).contains(&c) && c != 0xf7;
            let space = (9..=13).contains(&c) || c == 0x20 || c == 0xa0;
            let wide = c > 0xff;
            let bits = [
                (1, up && !wide),
                (2, low && !wide),
                (4, a.is_ascii_digit() && !wide),
                (8, space),
                (0x10, a.is_ascii_punctuation() && !wide),
                (0x20, a.is_ascii_control() && !wide),
                (0x40, c == 9 || c == 0x20 || c == 0xa0),
                (0x80, a.is_ascii_hexdigit() && !wide),
                (0x100, up || low || wide),
            ];
            bits.iter().any(|&(b, is)| is && v as u32 & b != 0)
        }
    })
}

fn step_while(t: &Rich, i: usize, count: i32, set: &dyn Fn(u16) -> bool, until: bool) -> i32 {
    let at = |j: usize| -> u16 { t.doc.text.get(j).copied().unwrap_or(CR) };
    let mut k = 0i32;
    loop {
        if k == count || (count > 0 && i + k as usize > t.len()) || (count < 0 && i as i32 + k == 0) {
            // (Until: nothing found, nothing moved.)
            return if until { 0 } else { k };
        }
        let c = if count > 0 { at(i + k as usize) } else { at((i as i32 + k - 1) as usize) };
        if set(c) == until {
            return if until { k + count.signum() } else { k };
        }
        k += count.signum();
    }
}

// ---- Calls ----

/// A method: `args` are the stack's. The result's upper half is the bytes
/// to take off it.
#[cfg(target_arch = "x86")]
extern "C" fn tom_call(slot: u32, args: *const usize) -> u64 {
    call(slot, args, core::ptr::null())
}

/// `xmm`: arguments 0 to 3 as floats.
#[cfg(target_arch = "x86_64")]
extern "C" fn tom_call64(slot: u32, args: *const usize, xmm: *const u32) -> u32 {
    call(slot, args, xmm) as u32
}

#[cfg_attr(target_arch = "x86", allow(unused_variables))]
fn call(slot: u32, args: *const usize, xmm: *const u32) -> u64 {
    let this = unsafe { *args } as *mut Head;
    let (kind, shared) = unsafe { ((*this).kind, (*this).shared) };
    let n = NARGS[kind as usize].get(slot as usize).copied().unwrap_or(1) as usize;
    let mut a = NO_ARGS;
    for i in 1..n {
        a.p[i] = unsafe { *args.add(i) };
        a.n[i] = a.p[i] as u32;
        #[cfg(target_arch = "x86_64")]
        if floats(kind, slot) & 1 << i != 0 {
            a.n[i] = unsafe { *xmm.add(i) };
        }
    }
    let pop = (n as u64 * 4) << 32;
    if slot < 3 {
        return pop | unknown(this, slot, &a) as u64;
    }
    let h = unsafe { (*shared).h };
    let r = if kind != K_OLE && slot < 7 {
        if slot == 3 { out(a.p[1], 0) } else { E_NOTIMPL }
    } else if h == 0 || st(h).is_none() {
        CO_E_RELEASED
    } else {
        let r = match kind {
            K_OLE => ole(slot, &a),
            K_DOC => document(shared, h, slot, &a),
            K_RANGE | K_SEL => {
                let place = unsafe { (*(this as *mut Range)).slot };
                if slot >= 58 { selection(h, slot, &a) } else { range(this, shared, h, place, slot, &a) }
            }
            K_FONT => font(unsafe { &mut *(this as *mut Format) }, h, slot, &a),
            _ => para(unsafe { &mut *(this as *mut Format) }, h, slot, &a),
        };
        flush(h);
        r
    };
    pop | r as u64
}

fn unknown(this: *mut Head, slot: u32, a: &Args) -> u32 {
    let (kind, shared) = unsafe { ((*this).kind, (*this).shared) };
    let of_doc = kind <= K_DOC;
    match slot {
        0 => {
            if a.p[1] == 0 || a.p[2] == 0 {
                return E_INVALIDARG;
            }
            let iid = [0, 4, 8, 12].map(|o| rd32(a.p[1], o));
            let com = |x: u32| iid == [x, 0, 0xc0, 0x4600_0000];
            // The TOM's, 8CC497C0 to C5-A1DF-11CE-8098-00AA0047BE5D.
            let tom = |x: u32| iid == [0x8cc4_97c0 + x, 0x11ce_a1df, 0xaa00_9880, 0x5dbe_4700];
            let p = unsafe {
                if of_doc {
                    if com(0) || com(0x20d00) {
                        &raw mut (*shared).ole
                    } else if com(0x20400) || tom(0) {
                        &raw mut (*shared).doc
                    } else {
                        core::ptr::null_mut()
                    }
                } else if com(0)
                    || com(0x20400)
                    || match kind {
                        K_RANGE => tom(2),
                        K_SEL => tom(1) || tom(2),
                        K_FONT => tom(3),
                        _ => tom(4),
                    }
                {
                    this
                } else {
                    core::ptr::null_mut()
                }
            };
            wrp(a.p[2], 0, p as usize);
            if p.is_null() {
                return E_NOINTERFACE;
            }
            unknown(p, 1, a);
            S_OK
        }
        1 => unsafe {
            let r = if of_doc { &mut (*shared).refs } else { &mut (*this).refs };
            *r += 1;
            *r
        },
        _ => {
            if of_doc {
                return unref(shared);
            }
            let left = unsafe {
                (*this).refs -= 1;
                (*this).refs
            };
            if left == 0 {
                let h = unsafe { (*shared).h };
                unsafe {
                    if kind <= K_SEL {
                        let r = Box::from_raw(this as *mut Range);
                        free_slot(h, r.slot);
                    } else {
                        let f = Box::from_raw(this as *mut Format);
                        free_slot(h, f.slot);
                    }
                }
                unref(shared);
            }
            left
        }
    }
}

/// IRichEditOle: a text without objects.
fn ole(slot: u32, a: &Args) -> u32 {
    match slot {
        3 => {
            none(a.p[1]);
            E_NOTIMPL
        }
        // GetObjectCount, GetLinkCount
        4 | 5 => 0,
        // (Nothing at any index.)
        6 | 8 | 11 | 12 | 13 | 14 => E_INVALIDARG,
        9 | 10 | 15 | 16 => S_OK,
        17 => {
            none(a.p[3]);
            E_NOTIMPL
        }
        _ => E_NOTIMPL,
    }
}

fn document(s: *mut Shared, h: u32, slot: u32, a: &Args) -> u32 {
    let Some(t) = st(h) else { return E_FAIL };
    match slot {
        7 => out_bstr(a.p[1], &[]),
        8 => {
            let r = Box::new(Range { head: head(s, K_SEL), slot: SEL });
            out_object(a.p[1], Box::into_raw(r) as usize)
        }
        9 => out(a.p[1], 1),
        11 => out(a.p[1], if t.modified { 0 } else { TOM_TRUE }),
        12 => {
            t.modified = a[1] == 0;
            S_OK
        }
        // The default tab stop, in points.
        13 => outf(a.p[1], 36.0),
        14 => S_OK,
        15 => {
            let n = t.len();
            t.edited(0, n + 1, 0);
            let d = plain_doc(t, &[], true);
            set_all(h, d, false);
            if let Some(t) = st(h) {
                t.modified = false;
            }
            S_OK
        }
        18 => {
            t.freeze += 1;
            if t.freeze == 1 {
                t.redraw = false;
            }
            opt(a.p[1], t.freeze);
            S_OK
        }
        19 => {
            if t.freeze > 0 {
                t.freeze -= 1;
                if t.freeze == 0 {
                    t.redraw = true;
                    invalidate(h);
                }
            }
            opt(a.p[1], t.freeze);
            done(t.freeze == 0)
        }
        // Edits that are undone in one go.
        20 => {
            if t.undo_group == 0 {
                t.checkpoint(false);
            }
            t.undo_group += 1;
            S_OK
        }
        21 => {
            t.undo_group = t.undo_group.saturating_sub(1);
            S_OK
        }
        22 | 23 => {
            let n = a[1] as i32;
            match n {
                0 | TOM_SUSPEND | TOM_TRUE | TOM_RESUME if slot == 22 => {
                    t.undo_off = n == 0 || n == TOM_SUSPEND;
                    if n == 0 {
                        t.undo.clear();
                        t.redo.clear();
                    }
                    S_OK
                }
                _ => {
                    let mut k = 0;
                    while k < n && (if slot == 22 { undo(h) } else { redo(h) }) != 0 {
                        k += 1;
                    }
                    opt(a.p[2], k);
                    done(k == n)
                }
            }
        }
        24 => {
            let n = t.len() as i32 + 1;
            let (x, y) = ((a[1] as i32).clamp(0, n) as usize, (a[2] as i32).clamp(0, n) as usize);
            let (x, y) = (x.min(y), x.max(y));
            // (The caret can't be after the mark that ends the story.)
            let r = if x == y { (x.min(t.len()), x.min(t.len())) } else { (x, y) };
            out_object(a.p[3], new_range(s, r))
        }
        25 => {
            let mut p = [a[1] as i32, a[2] as i32];
            unsafe { ScreenToClient(h, &mut p) };
            let i = hit(h, p[0], p[1]);
            out_object(a.p[3], new_range(s, (i, i)))
        }
        // GetStoryRanges, Open, Save
        _ => {
            if slot == 10 {
                none(a.p[1]);
            }
            E_NOTIMPL
        }
    }
}

/// A new object to its caller, or let go again.
fn out_object(p: usize, o: usize) -> u32 {
    if p == 0 {
        unknown(o as *mut Head, 2, &NO_ARGS);
        return E_INVALIDARG;
    }
    wrp(p, 0, o);
    S_OK
}

/// Another TOM object of this module's (an argument), by its kind.
fn own(p: usize, kinds: &[u32]) -> Option<*mut Head> {
    let o = p as *mut Head;
    if p == 0 || unsafe { *(*o).vt } != __rs2_tom_stubs as *const () as usize {
        return None;
    }
    kinds.contains(&unsafe { (*o).kind }).then_some(o)
}

fn range(this: *mut Head, s: *mut Shared, h: u32, place: usize, slot: u32, a: &Args) -> u32 {
    let Some(t) = st(h) else { return E_FAIL };
    let n = t.len();
    let (x, y) = get(h, place);
    match slot {
        7 => {
            let mut v = t.text(x, y, false);
            if y > n {
                v.push(CR);
            }
            out_bstr(a.p[1], &v)
        }
        8 => replace(h, place, New::Text(&read_bstr(a.p[1]))),
        9 => out(a.p[1], t.doc.text.get(x).copied().unwrap_or(CR) as i32),
        10 => {
            let keep = new_slot(h, (x, (x + 1).min(n)));
            let r = replace(h, keep, New::Text(&[a[1] as u16]));
            free_slot(h, keep);
            r
        }
        // GetDuplicate, GetFormattedText
        11 | 12 => out_object(a.p[1], new_range(s, (x, y))),
        13 => {
            let Some(o) = own(a.p[1], &[K_RANGE, K_SEL]) else { return E_INVALIDARG };
            let from = unsafe { &*(o as *mut Range) };
            let fh = unsafe { (*from.head.shared).h };
            let (fa, fb) = get(fh, from.slot);
            let Some(ft) = st(fh) else { return CO_E_RELEASED };
            let d = ft.doc.slice(fa, fb);
            replace(h, place, New::Doc(&d))
        }
        14 => out(a.p[1], x as i32),
        16 => out(a.p[1], y as i32),
        15 | 17 => {
            let v = (a[1] as i32).clamp(0, n as i32 + 1) as usize;
            if slot == 15 { put(h, place, v, y.max(v)) } else { put(h, place, x.min(v), v) }
            done(get(h, place) != (x, y))
        }
        18 | 20 => {
            let of = share_slot(h, place);
            out_object(a.p[1], new_format(s, if slot == 18 { K_FONT } else { K_PARA }, of, CharFmt::default(), ParaFmt::default(), 0))
        }
        19 => match own(a.p[1], &[K_FONT]) {
            Some(o) => {
                let (f, m) = font_of(unsafe { &*(o as *mut Format) });
                set_font(h, place, &f, m)
            }
            None => E_INVALIDARG,
        },
        21 => match own(a.p[1], &[K_PARA]) {
            Some(o) => {
                let (f, m) = para_of(unsafe { &*(o as *mut Format) });
                set_para(h, place, &f, m)
            }
            None => E_INVALIDARG,
        },
        22 => out(a.p[1], n as i32 + 1),
        23 => out(a.p[1], 1), // tomMainTextStory
        24 => {
            let p = if a[1] == 0 { y } else { x };
            put(h, place, p, p);
            done(x != y)
        }
        // Expand
        25 => {
            let (Some(p), Some(q)) = (start_of(t, a[1], x), end_of(t, a[1], x, y)) else { return E_INVALIDARG };
            put(h, place, p, q);
            let (p, q) = get(h, place);
            let d = (q - p) as i32 - (y - x) as i32;
            opt(a.p[2], d);
            done(d != 0)
        }
        // GetIndex
        26 => {
            if a[1] == 1 {
                return out(a.p[2], x as i32 + 1);
            }
            let (mut p, mut k) = (0, 1);
            loop {
                let Some(q) = next(t, a[1], p) else { return E_INVALIDARG };
                if q > x || q == p {
                    return out(a.p[2], k);
                }
                p = q;
                k += 1;
            }
        }
        // SetIndex: the unit itself, or its start if not to be extended
        27 => {
            let k = a[2] as i32;
            if k == 0 {
                return E_INVALIDARG;
            }
            let Some((p, d)) = (if k > 0 { step(t, a[1], 0, k - 1, n) } else { step(t, a[1], n + 1, k, n + 1) }) else { return E_INVALIDARG };
            if d != if k > 0 { k - 1 } else { k } {
                return E_INVALIDARG;
            }
            let q = if a[3] != 0 { next(t, a[1], p).unwrap_or(p) } else { p };
            put(h, place, p, q);
            S_OK
        }
        28 => {
            let c = |v: u32| (v as i32).clamp(0, n as i32 + 1) as usize;
            let (p, q) = (c(a[1]), c(a[2]));
            if place == SEL {
                // (The active end is the first.)
                set_sel(h, q, p);
                scroll_caret(h);
            } else {
                put(h, place, p, q);
            }
            done(get(h, place) != (x, y))
        }
        // InRange, InStory, IsEqual
        29..=31 => {
            let Some(o) = own(a.p[1], &[K_RANGE, K_SEL]) else {
                opt(a.p[2], 0);
                return S_FALSE;
            };
            let o = unsafe { &*(o as *mut Range) };
            let same = core::ptr::eq(o.head.shared, s);
            let (p, q) = get(h, o.slot);
            let yes = same && (slot == 30 || (slot == 29 && p <= x && y <= q) || (slot == 31 && (p, q) == (x, y)));
            opt(a.p[2], if yes { TOM_TRUE } else { 0 });
            done(yes)
        }
        32 => {
            put(h, SEL, x, y);
            S_OK
        }
        // StartOf, EndOf
        33 | 34 => {
            let Some(p) = (if slot == 33 { start_of(t, a[1], x) } else { end_of(t, a[1], x, y) }) else { return E_INVALIDARG };
            let d = if slot == 33 {
                put(h, place, p, if a[2] != 0 { y } else { p });
                p as i32 - x as i32
            } else {
                put(h, place, if a[2] != 0 { x } else { p }, p);
                get(h, place).1 as i32 - y as i32
            };
            opt(a.p[3], d);
            done(d != 0)
        }
        // Move, MoveStart, MoveEnd
        35..=37 => {
            let mut k = a[2] as i32;
            let (mut from, mut first) = (if slot == 37 || (slot == 35 && k > 0) { y } else { x }, 0);
            if slot == 35 && x != y && k != 0 {
                // To an end of the range (of the unit it is in): that is
                // one.
                first = k.signum();
                k -= first;
                let Some(p) = (if first > 0 { end_of(t, a[1], x, y) } else { start_of(t, a[1], x) }) else { return E_INVALIDARG };
                from = p;
            }
            let Some((p, d)) = step(t, a[1], from, k, if slot == 37 { n + 1 } else { n }) else { return E_INVALIDARG };
            match slot {
                35 => put(h, place, p, p),
                36 => put(h, place, p, y.max(p)),
                _ => put(h, place, x.min(p), p),
            }
            opt(a.p[3], d + first);
            done(d + first != 0)
        }
        // MoveWhile, MoveStartWhile, MoveEndWhile and the Untils
        38..=43 => {
            let Some(set) = in_set(a.p[1]) else { return E_INVALIDARG };
            let (which, until) = ((slot - 38) % 3, slot >= 41);
            let k = a[2] as i32;
            let from = if which == 2 || (which == 0 && k > 0) { y } else { x };
            let d = step_while(t, from, k, &set, until);
            if d != 0 {
                let p = (from as i32 + d) as usize;
                match which {
                    0 => put(h, place, p, p),
                    1 => put(h, place, p, y.max(p)),
                    _ => put(h, place, x.min(p), p),
                }
            }
            opt(a.p[3], d);
            done(d != 0)
        }
        // FindText, FindTextStart, FindTextEnd
        44..=46 => {
            let pat = plain_in(&read_bstr(a.p[1]), true);
            opt(a.p[4], 0);
            if pat.is_empty() {
                return S_FALSE;
            }
            let k = a[2] as i32;
            let flags = a[3] & (FR_WHOLEWORD | FR_MATCHCASE);
            // A match found before is passed over.
            let here = y - x == pat.len() && find_in(t, &pat, x, y, flags, true).is_some();
            let found = if k == 0 {
                find_in(t, &pat, x, y.min(n), flags, true)
            } else if k > 0 {
                let from = if slot == 46 || here { y } else { x };
                find_in(t, &pat, from.min(n), (from as i64 + k as i64).min(n as i64) as usize, flags, true)
            } else {
                let to = if slot == 45 || here { x } else { y.min(n) };
                find_in(t, &pat, (to as i64 + k as i64).max(0) as usize, to, flags, false)
            };
            let Some(i) = found else { return S_FALSE };
            let e = i + pat.len();
            match slot {
                44 => put(h, place, i, e),
                45 => put(h, place, i, y.max(i)),
                _ => put(h, place, x.min(e), e),
            }
            opt(a.p[4], pat.len() as i32);
            S_OK
        }
        // Delete
        47 => {
            let k = a[2] as i32;
            if x != y {
                opt(a.p[3], 1);
                return replace(h, place, New::Text(&[]));
            }
            let Some((p, d)) = step(t, a[1], x, k, n) else { return E_INVALIDARG };
            opt(a.p[3], d);
            if d == 0 {
                return S_FALSE;
            }
            put(h, place, x.min(p), x.max(p));
            replace(h, place, New::Text(&[]))
        }
        // Cut, Copy (to the clipboard; as a data object not)
        48 | 49 => {
            if a.p[1] != 0 && rd16(a.p[1], 0) & 0x4000 != 0 {
                return E_NOTIMPL;
            }
            if x == y {
                return S_FALSE;
            }
            as_selection(h, place, || copy(h));
            if slot == 48 { replace(h, place, New::Text(&[])) } else { S_OK }
        }
        50 => {
            if a.p[1] != 0 && rd16(a.p[1], 0) & 0xff == 13 {
                return E_NOTIMPL;
            }
            if readonly(h) {
                return E_ACCESSDENIED;
            }
            as_selection(h, place, || paste(h));
            S_OK
        }
        51 | 52 => {
            let yes = !readonly(h) && (slot == 52 || unsafe { IsClipboardFormatAvailable(1) != 0 || IsClipboardFormatAvailable(13) != 0 });
            opt(a.p[if slot == 51 { 3 } else { 1 }], if yes { TOM_TRUE } else { 0 });
            done(yes)
        }
        // ChangeCase
        53 => {
            let low = |c: u16| if (0x41..=0x5a).contains(&c) || ((0xc0..=0xde).contains(&c) && c != 0xd7) { c + 32 } else { c };
            let up = |c: u16| if (0x61..=0x7a).contains(&c) || ((0xe0..=0xfe).contains(&c) && c != 0xf7) { c - 32 } else { c };
            if readonly(h) {
                return E_ACCESSDENIED;
            }
            let (mut word, mut sentence) = (true, true);
            let v: Vec<u16> = t
                .text(x, y, false)
                .iter()
                .map(|&c| {
                    let letter = low(c) != up(c);
                    let r = match a[1] {
                        0 => low(c),
                        1 => up(c),
                        2 => if word { up(c) } else { low(c) },
                        4 => if sentence { up(c) } else { c },
                        5 => if low(c) == c { up(c) } else { low(c) },
                        _ => c,
                    };
                    word = class(c) != 1;
                    sentence = (sentence && !letter) || [b'.', b'!', b'?'].contains(&(c as u8)) || c == CR;
                    r
                })
                .collect();
            if v == t.text(x, y, false) {
                return S_FALSE;
            }
            t.checkpoint(false);
            t.doc.text[x..x + v.len()].copy_from_slice(&v);
            changed(h);
            S_OK
        }
        // GetPoint: a corner of the first or last character, on the screen
        54 => {
            let i = if a[1] & 0x20 != 0 { x } else { y };
            let (px, py, ht) = pos_xy(h, i.min(n));
            let c = client(h);
            let mut p = [px, py + if a[1] & 24 == 8 { ht } else if a[1] & 24 == 24 { ht * 4 / 5 } else { 0 }];
            let seen = p[0] >= c.l && p[0] <= c.r && py + ht > c.t && py < c.b;
            unsafe { ClientToScreen(h, &mut p) };
            opt(a.p[2], p[0]);
            opt(a.p[3], p[1]);
            done(seen)
        }
        55 => {
            let mut p = [a[1] as i32, a[2] as i32];
            unsafe { ScreenToClient(h, &mut p) };
            let i = hit(h, p[0], p[1]);
            let at_start = a[3] & 0x20 != 0;
            match (a[4] != 0, at_start) {
                (false, _) => put(h, place, i, i),
                (true, true) => put(h, place, i, y.max(i)),
                (true, false) => put(h, place, x.min(i), i),
            }
            S_OK
        }
        56 => {
            scroll_to(h, if a[1] & 0x20 != 0 || a[1] as i32 == TOM_TRUE { x } else { y });
            place_caret(h);
            S_OK
        }
        57 => {
            none(a.p[1]);
            S_FALSE
        }
        _ => {
            let _ = this;
            E_NOTIMPL
        }
    }
}

/// ITextSelection's own methods.
fn selection(h: u32, slot: u32, a: &Args) -> u32 {
    let Some(t) = st(h) else { return E_FAIL };
    let n = t.len();
    let (x, y) = t.sel();
    match slot {
        // tomSelStartActive 1, tomSelActive 8, tomSelReplace 16
        58 => out(a.p[1], (t.active < t.anchor) as i32 | if t.focused { 8 } else { 0 } | 16),
        59 => {
            let (p, q) = if a[1] & 1 != 0 { (y, x) } else { (x, y) };
            set_sel(h, p, q);
            S_OK
        }
        60 => out(a.p[1], if x == y { 1 } else { 2 }),
        // MoveLeft, MoveRight
        61 | 62 => {
            let sign = if slot == 61 { -1 } else { 1 };
            let mut k = (a[2] as i32).saturating_mul(sign);
            let extend = a[3] != 0;
            let (mut from, mut first) = (t.active, 0);
            if !extend && x != y && k != 0 {
                from = if k < 0 { x } else { y };
                first = k.signum();
                k -= first;
            }
            let Some((p, d)) = step(t, a[1], from, k, n) else { return E_INVALIDARG };
            set_sel(h, if extend { t.anchor } else { p }, p);
            scroll_caret(h);
            place_caret(h);
            opt(a.p[4], (d + first) * sign);
            done(d + first != 0)
        }
        // MoveUp, MoveDown: by lines, or by paragraphs
        63 | 64 => {
            let k = (a[2] as i32).saturating_mul(if slot == 63 { -1 } else { 1 });
            let (p, d) = match a[1] {
                5 => {
                    let l = t.line_of(t.active) as i64;
                    let to = (l + k as i64).clamp(0, t.lines.len() as i64 - 1);
                    if to == l {
                        (t.active, 0)
                    } else {
                        let (px, _, _) = pos_xy(h, t.active);
                        let (_, py, _) = pos_xy(h, t.lines[to as usize].start);
                        (hit(h, px, py + 1), (to - l) as i32)
                    }
                }
                4 => step(t, 4, t.active, k, n).unwrap_or((t.active, 0)),
                _ => return E_INVALIDARG,
            };
            set_sel(h, if a[3] != 0 { t.anchor } else { p }, p);
            scroll_caret(h);
            place_caret(h);
            opt(a.p[4], d.abs());
            done(d != 0)
        }
        // HomeKey, EndKey: of the line, or the story
        65 | 66 => {
            let p = match (a[1], slot) {
                (5, 65) => t.lines.get(t.line_of(t.active)).map_or(0, |l| l.start),
                (5, _) => t.lines.get(t.line_of(t.active)).map_or(n, |l| l.text_end),
                (6, 65) => 0,
                (6, _) => n,
                _ => return E_INVALIDARG,
            };
            let d = p as i32 - t.active as i32;
            set_sel(h, if a[2] != 0 { t.anchor } else { p }, p);
            scroll_caret(h);
            place_caret(h);
            opt(a.p[3], d);
            done(d != 0)
        }
        _ => {
            if readonly(h) || !may_change(h, x, y, WM_CHAR, 0, 0) {
                return E_ACCESSDENIED;
            }
            replace_sel_text(h, &read_bstr(a.p[1]), true, true);
            S_OK
        }
    }
}

// ---- Fonts ----

/// A font's properties and which of them are the same all over its range.
fn font_of(o: &Format) -> (CharFmt, u32) {
    if o.slot == NONE {
        return (o.cf.clone(), o.mask);
    }
    let h = unsafe { (*o.head.shared).h };
    let Some(t) = st(h) else { return (o.cf.clone(), 0) };
    let (a, b) = get(h, o.slot);
    let b = b.min(t.len());
    if a >= b {
        let id = if o.slot == SEL { t.insert_cf(a, a) } else { t.doc.cf_for_insert(a) };
        return (t.doc.cfs[id as usize].clone(), CFM_ALL2);
    }
    char_format_of(t, a, b)
}

fn set_font(h: u32, slot: usize, f: &CharFmt, mask: u32) -> u32 {
    if readonly(h) {
        return E_ACCESSDENIED;
    }
    let (a, b) = get(h, slot);
    let Some(t) = st(h) else { return CO_E_RELEASED };
    let whole = b >= t.len();
    let b = b.min(t.len());
    if a >= b {
        if slot == SEL {
            let mut c = t.doc.cfs[t.insert_cf(a, a) as usize].clone();
            c.apply(f, mask);
            t.ins_cf = Some(t.doc.cf_id(&c));
        }
        return S_OK;
    }
    if !may_change(h, a, b, 0, 0, 0) {
        return E_ACCESSDENIED;
    }
    let Some(t) = st(h) else { return CO_E_RELEASED };
    let (now, same) = char_format_of(t, a, b);
    if same & now.agree(f) & mask == mask && !whole {
        return S_OK;
    }
    t.checkpoint(false);
    t.doc.format_chars(a, b, f, mask);
    if whole {
        let mut e = t.doc.cfs[t.doc.end_cf as usize].clone();
        e.apply(f, mask);
        t.doc.end_cf = t.doc.cf_id(&e);
    }
    changed(h);
    S_OK
}

/// The effect a Get or Set method (by the slot of the Get) is about; 0:
/// one that rich edit here does not have.
fn effect(slot: u32) -> Option<u32> {
    Some(match slot {
        20 => CFE_BOLD,
        26 => CFE_HIDDEN,
        30 => CFE_ITALIC,
        42 => CFE_PROTECTED,
        52 => CFE_STRIKEOUT,
        54 => CFE_SUBSCRIPT,
        56 => CFE_SUPERSCRIPT,
        14 | 22 | 28 | 38 | 44 | 48 => 0,
        _ => return None,
    })
}

fn font(o: &mut Format, h: u32, slot: u32, a: &Args) -> u32 {
    let (mut f, m) = font_of(o);
    // Getters are even from 12 on, each followed by its setter.
    let undef = |bit: u32, v: i32| if m & bit == bit { v } else { TOM_UNDEFINED };
    let undeff = |bit: u32, v: i32| if m & bit == bit { v as f32 / 20.0 } else { TOM_UNDEFINED as f32 };
    let mask = match slot {
        7 => return out_object(a.p[1], new_format(o.head.shared, K_FONT, NONE, f, ParaFmt::default(), m)),
        8 => {
            let Some(p) = own(a.p[1], &[K_FONT]) else { return E_INVALIDARG };
            let (nf, nm) = font_of(unsafe { &*(p as *mut Format) });
            f = nf;
            nm
        }
        9 => {
            let yes = !readonly(h);
            opt(a.p[1], if yes { TOM_TRUE } else { 0 });
            return done(yes);
        }
        10 => {
            let yes = own(a.p[1], &[K_FONT]).is_some_and(|p| {
                let (g, gm) = font_of(unsafe { &*(p as *mut Format) });
                m == gm && f.agree(&g) & m == m
            });
            opt(a.p[2], if yes { TOM_TRUE } else { 0 });
            return done(yes);
        }
        11 => {
            // Reset: tomDefault (the control's), tomUndefined (a copy's)
            if a[1] as i32 == TOM_UNDEFINED && o.slot == NONE {
                o.mask = 0;
                return S_OK;
            }
            if a[1] as i32 != TOM_DEFAULT {
                return E_INVALIDARG;
            }
            let Some(t) = st(h) else { return E_FAIL };
            f = t.doc.cfs[t.default_cf as usize].clone();
            CFM_ALL2
        }
        18 => return out(a.p[1], undef(CFM_BACKCOLOR, if f.effects & CFE_AUTOBACKCOLOR != 0 { TOM_AUTOCOLOR } else { f.back as i32 })),
        24 => return out(a.p[1], undef(CFM_COLOR, if f.effects & CFE_AUTOCOLOR != 0 { TOM_AUTOCOLOR } else { f.color as i32 })),
        // Style, animation, kerning, spacing
        12 | 16 => return out(a.p[1], 0),
        32 | 50 => return outf(a.p[1], 0.0),
        34 => return out(a.p[1], 0x409),
        36 => return out_bstr(a.p[1], if m & CFM_FACE != 0 { &f.face } else { &[] }),
        40 => return outf(a.p[1], undeff(CFM_OFFSET, f.offset)),
        46 => return outf(a.p[1], undeff(CFM_SIZE, f.height)),
        58 => return out(a.p[1], undef(CFE_UNDERLINE, if f.effects & CFE_UNDERLINE == 0 { 0 } else { f.underline_type.max(1) as i32 })),
        60 => return out(a.p[1], undef(CFM_WEIGHT, f.weight as i32)),
        s if s % 2 == 0 && effect(s).is_some() => {
            let e = effect(s).unwrap_or(0);
            return out(a.p[1], undef(e, if f.effects & e != 0 { TOM_TRUE } else { 0 }));
        }
        _ => {
            let v = a[1] as i32;
            let points = |v: u32| (f32::from_bits(v) * 20.0) as i32;
            if v == TOM_UNDEFINED {
                return S_OK;
            }
            match slot - 1 {
                18 => {
                    f.effects = (f.effects & !CFE_AUTOBACKCOLOR) | if v == TOM_AUTOCOLOR { CFE_AUTOBACKCOLOR } else { 0 };
                    f.back = v as u32 & 0xff_ffff;
                    CFM_BACKCOLOR
                }
                24 => {
                    f.effects = (f.effects & !CFE_AUTOCOLOR) | if v == TOM_AUTOCOLOR { CFE_AUTOCOLOR } else { 0 };
                    f.color = v as u32 & 0xff_ffff;
                    CFM_COLOR
                }
                36 => {
                    f.face = read_bstr(a.p[1]);
                    CFM_FACE
                }
                40 => {
                    f.offset = points(a[1]);
                    CFM_OFFSET
                }
                46 => {
                    f.height = points(a[1]);
                    if f.height <= 0 {
                        return E_INVALIDARG;
                    }
                    CFM_SIZE
                }
                58 => {
                    let on = if v == TOM_TOGGLE { f.effects & CFE_UNDERLINE == 0 } else { v != 0 };
                    f.effects = (f.effects & !CFE_UNDERLINE) | if on { CFE_UNDERLINE } else { 0 };
                    f.underline_type = if on { (v.clamp(1, 9)) as u8 } else { 0 };
                    CFE_UNDERLINE | CFM_UNDERLINETYPE
                }
                60 => {
                    f.weight = v.clamp(0, 1000) as u16;
                    CFM_WEIGHT
                }
                s => match effect(s) {
                    Some(e) if e != 0 => {
                        let on = if v == TOM_TOGGLE { m & e == 0 || f.effects & e == 0 } else { v != 0 };
                        f.effects = (f.effects & !e) | if on { e } else { 0 };
                        e
                    }
                    // (Not kept.)
                    _ => return S_OK,
                },
            }
        }
    };
    if o.slot == NONE {
        o.cf.apply(&f, mask);
        o.mask |= mask;
        return S_OK;
    }
    set_font(h, o.slot, &f, mask)
}

// ---- Paragraphs ----

fn para_of(o: &Format) -> (ParaFmt, u32) {
    if o.slot == NONE {
        return (o.pf.clone(), o.mask);
    }
    let h = unsafe { (*o.head.shared).h };
    let Some(t) = st(h) else { return (o.pf.clone(), 0) };
    let (a, b) = get(h, o.slot);
    para_format_of(t, a, b)
}

fn set_para(h: u32, slot: usize, f: &ParaFmt, mask: u32) -> u32 {
    if readonly(h) {
        return E_ACCESSDENIED;
    }
    let (a, b) = get(h, slot);
    let Some(t) = st(h) else { return CO_E_RELEASED };
    t.checkpoint(false);
    t.doc.format_paras(a, b, f, mask);
    changed(h);
    S_OK
}

fn para(o: &mut Format, h: u32, slot: u32, a: &Args) -> u32 {
    let (mut f, m) = para_of(o);
    let undef = |bit: u32, v: i32| if m & bit == bit { v } else { TOM_UNDEFINED };
    let undeff = |bit: u32, v: i32| if m & bit == bit { v as f32 / 20.0 } else { TOM_UNDEFINED as f32 };
    let points = |v: u32| (f32::from_bits(v) * 20.0) as i32;
    let mask = match slot {
        7 => return out_object(a.p[1], new_format(o.head.shared, K_PARA, NONE, CharFmt::default(), f, m)),
        8 => {
            let Some(p) = own(a.p[1], &[K_PARA]) else { return E_INVALIDARG };
            let (nf, nm) = para_of(unsafe { &*(p as *mut Format) });
            f = nf;
            nm
        }
        9 => {
            let yes = !readonly(h);
            opt(a.p[1], if yes { TOM_TRUE } else { 0 });
            return done(yes);
        }
        10 => {
            let yes = own(a.p[1], &[K_PARA]).is_some_and(|p| {
                let (g, gm) = para_of(unsafe { &*(p as *mut Format) });
                m == gm && f.agree(&g) & m == m
            });
            opt(a.p[2], if yes { TOM_TRUE } else { 0 });
            return done(yes);
        }
        11 => {
            if a[1] as i32 == TOM_UNDEFINED && o.slot == NONE {
                o.mask = 0;
                return S_OK;
            }
            f = ParaFmt::default();
            PFM_ALL2
        }
        // tomAlignLeft 0, Center 1, Right 2, Justify 3
        14 => return out(a.p[1], undef(PFM_ALIGNMENT, match f.align { PFA_CENTER => 1, PFA_RIGHT => 2, PFA_JUSTIFY => 3, _ => 0 })),
        15 => {
            f.align = match a[1] {
                0 => PFA_LEFT,
                1 => PFA_CENTER,
                2 => PFA_RIGHT,
                3 => PFA_JUSTIFY,
                _ => return E_INVALIDARG,
            };
            PFM_ALIGNMENT
        }
        // The first line's indent counts from the other lines'.
        18 => return outf(a.p[1], undeff(PFM_OFFSET, -f.offset)),
        23 => return outf(a.p[1], undeff(PFM_STARTINDENT | PFM_OFFSET, f.start + f.offset)),
        24 => return outf(a.p[1], undeff(PFM_LINESPACING, f.line_spacing)),
        25 => return out(a.p[1], undef(PFM_LINESPACING, f.rule as i32)),
        34 => return out(a.p[1], undef(PFM_NUMBERING, f.numbering as i32)),
        35 => {
            f.numbering = a[1] as u16;
            PFM_NUMBERING
        }
        40 => return outf(a.p[1], undeff(PFM_RIGHTINDENT, f.right)),
        41 => {
            f.right = points(a[1]);
            PFM_RIGHTINDENT
        }
        42 => {
            f.offset = -points(a[1]);
            f.start = points(a[2]) - f.offset;
            f.right = points(a[3]);
            PFM_STARTINDENT | PFM_OFFSET | PFM_RIGHTINDENT
        }
        43 => {
            f.rule = a[1] as u8;
            f.line_spacing = points(a[2]);
            PFM_LINESPACING
        }
        44 => return outf(a.p[1], undeff(PFM_SPACEAFTER, f.after)),
        45 => {
            f.after = points(a[1]);
            PFM_SPACEAFTER
        }
        46 => return outf(a.p[1], undeff(PFM_SPACEBEFORE, f.before)),
        47 => {
            f.before = points(a[1]);
            PFM_SPACEBEFORE
        }
        50 => return out(a.p[1], undef(PFM_TABSTOPS, f.tabs.len() as i32)),
        51 | 53 => {
            let p = points(a[1]);
            f.tabs.retain(|&x| x & 0xff_ffff != p);
            if slot == 51 {
                // (Alignment and leader in the top byte, as PARAFORMAT.)
                f.tabs.push(p & 0xff_ffff | (a[2] as i32 & 15) << 24 | (a[3] as i32 & 15) << 28);
                f.tabs.sort_by_key(|x| x & 0xff_ffff);
            }
            PFM_TABSTOPS
        }
        52 => {
            f.tabs.clear();
            PFM_TABSTOPS
        }
        54 => {
            let Some(&x) = f.tabs.get(a[1] as usize) else { return S_FALSE };
            if a.p[2] != 0 {
                outf(a.p[2], (x & 0xff_ffff) as f32 / 20.0);
            }
            opt(a.p[3], x >> 24 & 15);
            opt(a.p[4], x >> 28 & 15);
            return S_OK;
        }
        // Tabs of the lists, in points
        32 => return outf(a.p[1], 0.0),
        // Style, hyphenation, keep together, lists' details, page breaks:
        // none, and not kept
        12 | 16 | 19 | 21 | 26 | 28 | 30 | 36 | 38 | 48 => return out(a.p[1], 0),
        _ => return S_OK,
    };
    if o.slot == NONE {
        o.pf.apply(&f, mask);
        o.mask |= mask;
        return S_OK;
    }
    set_para(h, o.slot, &f, mask)
}
