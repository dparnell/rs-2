//! ICaptureGraphBuilder2: what puts a camera's graph together for a
//! program.

use alloc::vec::Vec;

use crate::com::*;
use crate::filter::{IID_PIN, NOT_FOUND};
use crate::graph::{self, filter_of, free_pins, gives, is_output, peer_of, pins_of};
use crate::sample::am;
use crate::sys::*;

const IID_BUILDER2: Guid = guid(0x93e5_a4e0, 0x2d50, 0x11d2, [0xab, 0xfa, 0, 0xa0, 0xc9, 0xc6, 0xe3, 0x8d]);
const IID_GRAPHBUILDER: Guid = am(0xa9);
const IID_FILTER: Guid = am(0x95);
const IID_PROPERTYSET: Guid = guid(0x31ef_ac30, 0x515c, 0x11d0, [0xa9, 0xaa, 0, 0xaa, 0, 0x61, 0xbe, 0x93]);
const PROPSET_PIN: Guid = guid(0x9b00_f101, 0x1567, 0x11d1, [0xb3, 0xf1, 0, 0xaa, 0, 0x37, 0x61, 0xc5]);
/// LOOK_UPSTREAM_ONLY, LOOK_DOWNSTREAM_ONLY.
const UPSTREAM: Guid = guid(0xac79_8be0, 0x98e3, 0x11d1, [0xb3, 0xf1, 0, 0xaa, 0, 0x37, 0x61, 0xc5]);
const DOWNSTREAM: Guid = guid(0xac79_8be1, 0x98e3, 0x11d1, [0xb3, 0xf1, 0, 0xaa, 0, 0x37, 0x61, 0xc5]);

struct Builder(Lock<Option<Ref>>);

pub fn new() -> Ref {
    make("capture graph builder", BUILDER, Builder(Lock::new(None))).take()
}

/// The graph: the program's, or a new one.
fn graph_of(p: usize) -> Ref {
    let b = &this::<Builder>(p).0;
    if let Some(g) = b.with(|g| g.clone()) {
        return g;
    }
    let g = graph::new();
    b.with(|o| o.get_or_insert(g).clone())
}

unsafe extern "C" fn set_graph(p: usize, g: usize) -> u32 {
    let b = &this::<Builder>(p).0;
    if b.with(|g| g.is_some()) {
        return E_UNEXPECTED;
    }
    match query_of(g, &IID_GRAPHBUILDER) {
        Some(g) => {
            b.with(|o| *o = Some(g));
            S_OK
        }
        None => E_POINTER,
    }
}

unsafe extern "C" fn get_graph(p: usize, o: *mut usize) -> u32 {
    out(o, this::<Builder>(p).0.with(|g| g.clone()).ok_or(E_UNEXPECTED))
}

/// A pin's category, if it says one.
fn category(pin: &Ref) -> Option<Guid> {
    let set = pin.query(&IID_PROPERTYSET)?;
    let (mut g, mut n) = (GUID_NULL, 0u32);
    let f: extern "stdcall" fn(usize, usize, u32, usize, u32, usize, u32, usize) -> u32 = unsafe { core::mem::transmute(*(*(set.get() as *const *const usize)).add(4)) };
    (!failed(f(set.get(), PROPSET_PIN.as_ptr() as usize, 0, 0, 0, addr(&mut g), 16, addr(&mut n)))).then_some(g)
}

/// The pins meant by a source, which is a pin or a filter.
fn pins(source: usize, output: bool, cat: usize, major: usize) -> Vec<Ref> {
    let all = match query_of(source, &IID_FILTER) {
        Some(f) => pins_of(&f),
        None => query_of(source, &IID_PIN).into_iter().collect(),
    };
    let (cat, major) = ((cat != 0).then(|| guid_at(cat)), guid_at(major));
    all.into_iter().filter(|p| is_output(p) == output && cat.is_none_or(|c| category(p) == Some(c)) && gives(p, &major)).collect()
}

unsafe extern "C" fn find_pin(_p: usize, source: usize, dir: u32, cat: usize, major: usize, free: i32, n: i32, o: *mut usize) -> u32 {
    let v = pins(source, dir == crate::filter::OUTPUT, cat, major);
    let pin = v.into_iter().filter(|p| free == 0 || peer_of(p).is_none()).nth(n.max(0) as usize);
    out(o, pin.ok_or(NOT_FOUND))
}

unsafe extern "C" fn render(p: usize, cat: usize, major: usize, source: usize, mid: usize, sink: usize) -> u32 {
    if source == 0 {
        return E_POINTER;
    }
    let g = graph_of(p);
    let Some(pin) = pins(source, true, cat, major).into_iter().find(|p| peer_of(p).is_none()) else {
        crate::log!("RenderStream: no pin");
        return E_INVALIDARG;
    };
    let mut from = pin.clone();
    let mut r = S_OK;
    for f in [mid, sink] {
        let Some(f) = query_of(f, &IID_FILTER) else { continue };
        let Some(i) = free_pins(&f, false).into_iter().next() else { return E_INVALIDARG };
        r = call(g.get(), 11, &[from.get(), i.get()]);
        if failed(r) {
            break;
        }
        match free_pins(&f, true).into_iter().next() {
            Some(o) => from = o,
            // It ends here.
            None => return S_OK,
        }
    }
    if !failed(r) && sink == 0 {
        r = call(g.get(), 12, &[from.get()]);
    }
    if failed(r) {
        // Nothing stays half connected.
        for pin in [&from, &pin] {
            if let Some(o) = peer_of(pin) {
                call(o.get(), 5, &[]);
                call(pin.get(), 5, &[]);
            }
        }
    }
    crate::log!("RenderStream: {r:#x}");
    r
}

/// An interface of a filter, of its pins, or of the filters connected to
/// it.
unsafe extern "C" fn find_interface(_p: usize, cat: usize, major: usize, f: usize, iid: usize, o: *mut usize) -> u32 {
    if o.is_null() {
        return E_POINTER;
    }
    let iid = guid_at(iid);
    let Some(f) = query_of(f, &IID_FILTER) else { return out(o, Err(E_POINTER)) };
    let way = guid_at(cat);
    let only = way == UPSTREAM || way == DOWNSTREAM;
    let here = |f: &Ref, cat: usize| f.query(&iid).or_else(|| [true, false].iter().flat_map(|&d| pins(f.get(), d, cat, major)).find_map(|p| p.query(&iid)));
    let found = if only { None } else { here(&f, cat) };
    let walk = |down: bool| {
        let mut to = alloc::vec![f.clone()];
        let mut i = 0;
        while let Some(at) = to.get(i).cloned() {
            for n in pins_of(&at).iter().filter(|p| is_output(p) == down).filter_map(|p| filter_of(&peer_of(p)?)) {
                if to.len() < 64 && !to.contains(&n) {
                    if let Some(r) = here(&n, 0) {
                        return Some(r);
                    }
                    to.push(n);
                }
            }
            i += 1;
        }
        None
    };
    let found = found.or_else(|| if way == UPSTREAM { None } else { walk(true) }).or_else(|| if way == DOWNSTREAM { None } else { walk(false) });
    out(o, found.ok_or(E_NOINTERFACE))
}

com_thunks! {
    __cap_cb_set => set_graph, 8;
    __cap_cb_get => get_graph, 8;
    __cap_cb_find => find_interface, 24;
    __cap_cb_render => render, 24;
    __cap_cb_pin => find_pin, 32;
}

static BUILDER: &[Def] = &[Def {
    iids: &[IID_BUILDER2],
    vtbl: &[
        __cap_query,
        __cap_addref,
        __cap_release,
        __cap_cb_set,
        __cap_cb_get,
        // SetOutputFileName.
        __cap_none4,
        __cap_cb_find,
        __cap_cb_render,
        // ControlStream, AllocCapFile, CopyCaptureFile.
        __cap_none7,
        __cap_none2,
        __cap_none4,
        __cap_cb_pin,
    ],
}];
