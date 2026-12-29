//! The standard browse context: the navigation stack (the documents and
//! places visited, with a current one) and the documents open in it.

use alloc::boxed::Box;
use alloc::vec::Vec;

use crate::com::*;
use crate::com_thunks;
use crate::link;

// HLID_*: places on the stack by name.
const HLID_PREVIOUS: u32 = u32::MAX;
const HLID_NEXT: u32 = u32::MAX - 1;
const HLID_CURRENT: u32 = u32::MAX - 2;
const HLID_STACKBOTTOM: u32 = u32::MAX - 3;
const HLID_STACKTOP: u32 = u32::MAX - 4;

/// HLNF_*: going back, forward or to an item of the stack, or with no
/// history: the stack stays as it is.
const HLNF_KEEPS: u32 = 4 | 8 | 0x10 | 0x20;
/// HLQF_ISVALID, HLQF_ISCURRENT.
const HLQF_ISVALID: u32 = 1;

/// HLBWINFO's size.
const BWINFO: usize = 60;

#[derive(Clone)]
struct Item {
    id: u32,
    d: link::Data,
}

#[repr(C)]
struct Browse {
    vtbl: *const Fp,
    refs: u32,
    items: Vec<Item>,
    cur: usize,
    next_id: u32,
    /// Register's: cookie, object, moniker.
    open: Vec<(u32, Ref, Option<Ref>)>,
    info: [u8; BWINFO],
}

pub fn new() -> usize {
    let mut info = [0; BWINFO];
    info[0] = BWINFO as u8;
    Box::into_raw(Box::new(Browse { vtbl: BROWSE_VTBL.0.as_ptr(), refs: 1, items: Vec::new(), cur: 0, next_id: 1, open: Vec::new(), info })) as usize
}

/// HlinkOnRenameDocument: the stack's items of `old` are `new`'s now.
pub fn rename(b: usize, old: usize, new: usize) {
    if b == 0 || unsafe { *(b as *const *const Fp) } != BROWSE_VTBL.0.as_ptr() {
        return;
    }
    let b = unsafe { &mut *(b as *mut Browse) };
    for i in &mut b.items {
        if i.d.target.as_ref().is_some_and(|m| same(m.get(), old)) {
            i.d.target = Ref::of(new);
        }
    }
}

fn at(b: &Browse, id: u32) -> Option<usize> {
    let n = b.items.len();
    let i = match id {
        HLID_PREVIOUS => b.cur.checked_sub(1)?,
        HLID_NEXT => b.cur + 1,
        HLID_CURRENT => b.cur,
        HLID_STACKBOTTOM => 0,
        HLID_STACKTOP => n.checked_sub(1)?,
        _ => return b.items.iter().position(|i| i.id == id),
    };
    (i < n).then_some(i)
}

unsafe extern "C" fn qi(this: *mut Browse, iid: *const Guid, o: *mut usize) -> u32 {
    if o.is_null() || iid.is_null() {
        return E_POINTER;
    }
    let g = unsafe { iid.read_unaligned() };
    if g != IID_IUNKNOWN && g != IID_IHLINKBROWSECONTEXT {
        put(o, 0);
        return E_NOINTERFACE;
    }
    unsafe { (*this).refs += 1 };
    put(o, this as usize);
    S_OK
}

unsafe extern "C" fn addref(this: &mut Browse) -> u32 {
    this.refs += 1;
    this.refs
}

unsafe extern "C" fn unref(this: *mut Browse) -> u32 {
    unsafe {
        (*this).refs -= 1;
        let n = (*this).refs;
        if n == 0 {
            drop(Box::from_raw(this));
        }
        n
    }
}

unsafe extern "C" fn register(this: &mut Browse, _reserved: u32, unk: usize, mk: usize, cookie: *mut u32) -> u32 {
    let Some(o) = Ref::of(unk) else { return E_INVALIDARG };
    let id = this.next_id;
    this.next_id += 1;
    this.open.push((id, o, Ref::of(mk)));
    put(cookie, id);
    S_OK
}

unsafe extern "C" fn get_object(this: &mut Browse, mk: usize, _root: u32, o: *mut usize) -> u32 {
    if o.is_null() {
        return E_INVALIDARG;
    }
    let f = this.open.iter().find(|e| e.2.as_ref().map_or(mk == 0, |m| same(m.get(), mk))).map(|e| e.1.clone());
    put(o, give(&f));
    if f.is_some() { S_OK } else { MK_E_UNAVAILABLE }
}

unsafe extern "C" fn revoke(this: &mut Browse, cookie: u32) -> u32 {
    let Some(i) = this.open.iter().position(|e| e.0 == cookie) else { return E_INVALIDARG };
    // Released when the list is whole again: its Release may call back.
    let gone = this.open.remove(i);
    drop(gone);
    S_OK
}

unsafe extern "C" fn set_info(this: &mut Browse, p: *const u8) -> u32 {
    if p.is_null() {
        return E_INVALIDARG;
    }
    unsafe {
        let n = (p as *const u32).read_unaligned() as usize;
        core::ptr::copy_nonoverlapping(p, this.info.as_mut_ptr(), n.clamp(4, BWINFO));
    }
    S_OK
}

unsafe extern "C" fn get_info(this: &mut Browse, p: *mut u8) -> u32 {
    if p.is_null() {
        return E_INVALIDARG;
    }
    unsafe { core::ptr::copy_nonoverlapping(this.info.as_ptr(), p, BWINFO) };
    S_OK
}

fn item(mk: usize, loc: usize, name: usize) -> link::Data {
    link::Data { target: Ref::of(mk), location: wide_some(loc), friendly: wide_some(name), ..Default::default() }
}

fn push(b: &mut Browse, d: link::Data) -> u32 {
    let id = b.next_id;
    b.next_id += 1;
    b.items.push(Item { id, d });
    b.cur = b.items.len() - 1;
    id
}

unsafe extern "C" fn set_initial(this: &mut Browse, mk: usize, loc: usize, name: usize) -> u32 {
    if !this.items.is_empty() {
        return CO_E_ALREADYINITIALIZED;
    }
    push(this, item(mk, loc, name));
    S_OK
}

unsafe extern "C" fn on_navigate(this: &mut Browse, fl: u32, mk: usize, loc: usize, name: usize, id: *mut u32) -> u32 {
    let d = item(mk, loc, name);
    if tracing() {
        trace(format_args!("OnNavigateHlink {fl:#x} {} # {} {}", show(&name_of(mk)), show(&d.location), show(&d.friendly)));
    }
    let is = |i: &Item| i.d.location == d.location && same(i.d.target.as_ref().map_or(0, Ref::get), mk);
    let found = if fl & HLNF_KEEPS != 0 {
        // The nearest one in the direction it went.
        let n = this.items.len();
        let mut near: Vec<usize> = match fl {
            _ if fl & 4 != 0 => (0..this.cur.min(n)).rev().collect(),
            _ if fl & 8 != 0 => (this.cur + 1..n).collect(),
            _ => Vec::new(),
        };
        near.extend((0..n).rev());
        near.into_iter().find(|&i| is(&this.items[i]))
    } else {
        // Staying where it is.
        Some(this.cur).filter(|&i| this.items.get(i).is_some_and(is))
    };
    let v = match found {
        Some(i) => {
            this.cur = i;
            this.items[i].id
        }
        None if fl & 0x20 != 0 => 0,
        None => {
            // What could be gone forward to is forgotten.
            let gone = this.items.split_off((this.cur + 1).min(this.items.len()));
            let v = push(this, d);
            drop(gone);
            v
        }
    };
    put(id, v);
    S_OK
}

unsafe extern "C" fn update(this: &mut Browse, id: u32, mk: usize, loc: usize, name: usize) -> u32 {
    let Some(i) = at(this, id) else { return E_INVALIDARG };
    let old = core::mem::replace(&mut this.items[i].d, item(mk, loc, name));
    drop(old);
    S_OK
}

unsafe extern "C" fn enum_stack(this: &mut Browse, _reserved: u32, how: u32, o: *mut usize) -> u32 {
    if o.is_null() {
        return E_INVALIDARG;
    }
    let v = this.items.iter().map(|i| (i.id, name(&i.d, how))).collect();
    put(o, new_enum(v, 0));
    S_OK
}

fn name(d: &link::Data, how: u32) -> Option<Wide> {
    let l = link::new(d.clone(), 0, 0);
    let mut p = 0usize;
    call(l, 10, &[(how | 2) as usize, &mut p as *mut usize as usize]);
    let s = wide(p);
    task_free(p);
    release(l);
    s
}

unsafe extern "C" fn query_hlink(this: &mut Browse, what: u32, id: u32) -> u32 {
    let i = at(this, id);
    let yes = if what == HLQF_ISVALID { i.is_some() } else { i == Some(this.cur) && i.is_some() };
    if yes { S_OK } else { S_FALSE }
}

unsafe extern "C" fn get_hlink(this: &mut Browse, id: u32, o: *mut usize) -> u32 {
    if o.is_null() {
        return E_INVALIDARG;
    }
    let l = at(this, id).map_or(0, |i| link::new(this.items[i].d.clone(), 0, 0));
    put(o, l);
    if l != 0 { S_OK } else { E_FAIL }
}

unsafe extern "C" fn set_current(this: &mut Browse, id: u32) -> u32 {
    match at(this, id) {
        Some(i) => {
            this.cur = i;
            S_OK
        }
        None => E_FAIL,
    }
}

unsafe extern "C" fn clone(this: &mut Browse, outer: usize, iid: *const Guid, o: *mut usize) -> u32 {
    if o.is_null() {
        return E_POINTER;
    }
    put(o, 0);
    if outer != 0 {
        return CLASS_E_NOAGGREGATION;
    }
    let n = new() as *mut Browse;
    unsafe {
        (*n).items = this.items.clone();
        (*n).cur = this.cur;
        (*n).next_id = this.next_id;
        (*n).info = this.info;
        let r = qi(n, iid, o);
        unref(n);
        r
    }
}

unsafe extern "C" fn close(this: *mut Browse, _reserved: u32) -> u32 {
    let me = Ref::of(this as usize);
    let (open, items) = unsafe { (core::mem::take(&mut (*this).open), core::mem::take(&mut (*this).items)) };
    unsafe { (*this).cur = 0 };
    drop(open);
    drop(items);
    drop(me);
    S_OK
}

com_thunks! {
    __b_qi => qi, 12;
    __b_addref => addref, 4;
    __b_release => unref, 4;
    __b_register => register, 20;
    __b_get_object => get_object, 16;
    __b_revoke => revoke, 8;
    __b_set_info => set_info, 8;
    __b_get_info => get_info, 8;
    __b_set_initial => set_initial, 16;
    __b_on_navigate => on_navigate, 24;
    __b_update => update, 20;
    __b_enum => enum_stack, 16;
    __b_query => query_hlink, 12;
    __b_get_hlink => get_hlink, 12;
    __b_set_current => set_current, 8;
    __b_clone => clone, 16;
    __b_close => close, 8;
}

static BROWSE_VTBL: Vtbl<17> = Vtbl([
    __b_qi, __b_addref, __b_release, __b_register, __b_get_object, __b_revoke, __b_set_info, __b_get_info, __b_set_initial, __b_on_navigate, __b_update,
    __b_enum, __b_query, __b_get_hlink, __b_set_current, __b_clone, __b_close,
]);

// ---- IEnumHLITEM ----

type Entry = (u32, Option<Wide>);

#[repr(C)]
struct Enum {
    vtbl: *const Fp,
    refs: u32,
    v: Vec<Entry>,
    at: usize,
}

fn new_enum(v: Vec<Entry>, at: usize) -> usize {
    Box::into_raw(Box::new(Enum { vtbl: ENUM_VTBL.0.as_ptr(), refs: 1, v, at })) as usize
}

unsafe extern "C" fn e_qi(this: *mut Enum, iid: *const Guid, o: *mut usize) -> u32 {
    if o.is_null() || iid.is_null() {
        return E_POINTER;
    }
    let g = unsafe { iid.read_unaligned() };
    if g != IID_IUNKNOWN && g != IID_IENUMHLITEM {
        put(o, 0);
        return E_NOINTERFACE;
    }
    unsafe { (*this).refs += 1 };
    put(o, this as usize);
    S_OK
}

unsafe extern "C" fn e_addref(this: &mut Enum) -> u32 {
    this.refs += 1;
    this.refs
}

unsafe extern "C" fn e_release(this: *mut Enum) -> u32 {
    unsafe {
        (*this).refs -= 1;
        let n = (*this).refs;
        if n == 0 {
            drop(Box::from_raw(this));
        }
        n
    }
}

/// Next: HLITEMs (its HLID and its name, in the task allocator).
unsafe extern "C" fn e_next(this: &mut Enum, n: u32, p: *mut usize, got: *mut u32) -> u32 {
    if p.is_null() {
        return E_POINTER;
    }
    let mut k = 0;
    while k < n && this.at < this.v.len() {
        let (id, s) = &this.v[this.at];
        unsafe {
            put(p.add(2 * k as usize), *id as usize);
            put(p.add(2 * k as usize + 1), task_str(s.as_deref()));
        }
        this.at += 1;
        k += 1;
    }
    put(got, k);
    if k == n { S_OK } else { S_FALSE }
}

unsafe extern "C" fn e_skip(this: &mut Enum, n: u32) -> u32 {
    let to = this.at.saturating_add(n as usize);
    this.at = to.min(this.v.len());
    if to <= this.v.len() { S_OK } else { S_FALSE }
}

unsafe extern "C" fn e_reset(this: &mut Enum) -> u32 {
    this.at = 0;
    S_OK
}

unsafe extern "C" fn e_clone(this: &mut Enum, o: *mut usize) -> u32 {
    if o.is_null() {
        return E_POINTER;
    }
    put(o, new_enum(this.v.clone(), this.at));
    S_OK
}

com_thunks! {
    __e_qi => e_qi, 12;
    __e_addref => e_addref, 4;
    __e_release => e_release, 4;
    __e_next => e_next, 16;
    __e_skip => e_skip, 8;
    __e_reset => e_reset, 4;
    __e_clone => e_clone, 8;
}

static ENUM_VTBL: Vtbl<7> = Vtbl([__e_qi, __e_addref, __e_release, __e_next, __e_skip, __e_reset, __e_clone]);
