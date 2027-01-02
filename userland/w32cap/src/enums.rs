//! Enumerators: pins, media types, filters, devices. They have the same
//! methods.

use alloc::vec::Vec;

use crate::com::*;
use crate::sample::am;
use crate::sys::*;
use crate::types::Mt;

pub enum Items {
    Objects(Vec<Ref>),
    Types(Vec<Mt>),
}

impl Items {
    fn len(&self) -> usize {
        match self {
            Items::Objects(v) => v.len(),
            Items::Types(v) => v.len(),
        }
    }

    fn give(&self, i: usize) -> usize {
        match self {
            Items::Objects(v) => v[i].clone().give(),
            Items::Types(v) => v[i].give(),
        }
    }
}

struct Enum {
    items: Items,
    at: Lock<usize>,
    defs: &'static [Def],
}

fn new(items: Items, at: usize, defs: &'static [Def]) -> Ref {
    make("Enum", defs, Enum { items, at: Lock::new(at), defs }).take()
}

pub fn pins(v: Vec<Ref>) -> Ref {
    new(Items::Objects(v), 0, PINS)
}

pub fn types(v: Vec<Mt>) -> Ref {
    new(Items::Types(v), 0, TYPES)
}

pub fn filters(v: Vec<Ref>) -> Ref {
    new(Items::Objects(v), 0, FILTERS)
}

pub fn monikers(v: Vec<Ref>) -> Ref {
    new(Items::Objects(v), 0, MONIKERS)
}

unsafe extern "C" fn next(p: usize, n: u32, o: *mut usize, got: *mut u32) -> u32 {
    let e = this::<Enum>(p);
    if o.is_null() || (got.is_null() && n > 1) {
        return E_POINTER;
    }
    let (from, m) = e.at.with(|at| {
        let from = *at;
        let m = (e.items.len() - from).min(n as usize);
        *at += m;
        (from, m)
    });
    for i in 0..m {
        put(unsafe { o.add(i) }, e.items.give(from + i));
    }
    put(got, m as u32);
    if m == n as usize { S_OK } else { S_FALSE }
}

unsafe extern "C" fn skip(p: usize, n: u32) -> u32 {
    let e = this::<Enum>(p);
    e.at.with(|at| {
        let ok = n as usize <= e.items.len() - *at;
        *at = (*at).saturating_add(n as usize).min(e.items.len());
        if ok { S_OK } else { S_FALSE }
    })
}

unsafe extern "C" fn reset(p: usize) -> u32 {
    this::<Enum>(p).at.with(|at| *at = 0);
    S_OK
}

unsafe extern "C" fn clone(p: usize, o: *mut usize) -> u32 {
    let e = this::<Enum>(p);
    let items = match &e.items {
        Items::Objects(v) => Items::Objects(v.clone()),
        Items::Types(v) => Items::Types(v.clone()),
    };
    out(o, Ok(new(items, e.at.with(|at| *at), e.defs)))
}

com_thunks! {
    __cap_en_next => next, 16;
    __cap_en_skip => skip, 8;
    __cap_en_reset => reset, 4;
    __cap_en_clone => clone, 8;
}

const IID_ENUMTYPES: Guid = guid(0x89c3_1040, 0x846b, 0x11ce, [0x97, 0xd3, 0, 0xaa, 0, 0x55, 0x59, 0x5a]);
const IID_ENUMMONIKER: Guid = guid(0x102, 0, 0, [0xC0, 0, 0, 0, 0, 0, 0, 0x46]);

const VTBL: &[Fp] = &[__cap_query, __cap_addref, __cap_release, __cap_en_next, __cap_en_skip, __cap_en_reset, __cap_en_clone];
static PINS: &[Def] = &[Def { iids: &[am(0x92)], vtbl: VTBL }];
static FILTERS: &[Def] = &[Def { iids: &[am(0x93)], vtbl: VTBL }];
static TYPES: &[Def] = &[Def { iids: &[IID_ENUMTYPES], vtbl: VTBL }];
static MONIKERS: &[Def] = &[Def { iids: &[IID_ENUMMONIKER], vtbl: VTBL }];

/// All an enumerator of objects has.
pub fn all(e: &Ref) -> Vec<Ref> {
    let mut v = Vec::new();
    loop {
        let (mut o, mut n) = (0usize, 0u32);
        if call(e.get(), 3, &[1, addr(&mut o), addr(&mut n)]) != S_OK {
            return v;
        }
        match Ref::take(o) {
            Some(r) => v.push(r),
            None => return v,
        }
    }
}

/// All an enumerator of media types has.
pub fn all_types(e: &Ref) -> Vec<Mt> {
    let mut v = Vec::new();
    loop {
        let (mut o, mut n) = (0usize, 0u32);
        if call(e.get(), 3, &[1, addr(&mut o), addr(&mut n)]) != S_OK || o == 0 {
            return v;
        }
        v.extend(Mt::read(o));
        crate::types::delete(o);
    }
}
