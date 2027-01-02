//! The filter graph: IGraphBuilder, IMediaControl, IMediaEvent and the
//! rest. It connects filters (through a converter where their types do not
//! meet), starts and stops them together, and keeps their events.

use alloc::collections::VecDeque;
use alloc::vec::Vec;

use crate::clock;
use crate::com::*;
use crate::enums;
use crate::filter::{self, EC_COMPLETE, IID_SINK, NOT_FOUND, OUTPUT, PAUSED, RUNNING, STOPPED};
use crate::render;
use crate::sample::am;
use crate::sys::*;
use crate::types::{MEDIATYPE_VIDEO, Mt};

const IID_FILTER: Guid = am(0x95);
const IID_MEDIAFILTER: Guid = am(0x99);
const IID_FILTERGRAPH: Guid = am(0x9f);
const IID_GRAPHBUILDER: Guid = am(0xa9);
const IID_FILTERGRAPH2: Guid = guid(0x36b7_3882, 0xc2c8, 0x11cf, [0x8b, 0x46, 0, 0x80, 0x5f, 0x6c, 0xef, 0x60]);
const IID_MEDIASEEKING: Guid = guid(0x36b7_3880, 0xc2c8, 0x11cf, [0x8b, 0x46, 0, 0x80, 0x5f, 0x6c, 0xef, 0x60]);
const IID_MEDIACONTROL: Guid = am(0xb1);
const IID_MEDIAPOSITION: Guid = am(0xb2);
const IID_BASICAUDIO: Guid = am(0xb3);
const IID_MEDIAEVENT: Guid = am(0xb6);
const IID_MEDIAEVENTEX: Guid = am(0xc0);
/// TIME_FORMAT_MEDIA_TIME.
const MEDIA_TIME: Guid = guid(0x7b78_5574, 0x8c82, 0x11cf, [0xbc, 0x0c, 0, 0xaa, 0, 0xac, 0x74, 0xf6]);

pub const CANNOT_CONNECT: u32 = 0x8004_0217;
pub const CANNOT_RENDER: u32 = 0x8004_0218;
pub const DUPLICATE_NAME: u32 = 0x0004_022d;
const WRONG_STATE: u32 = 0x8004_0227;

const EC_USERABORT: u32 = 2;
const EC_ERRORABORT: u32 = 3;
const EC_DEVICE_LOST: u32 = filter::EC_DEVICE_LOST;

pub const WHAT: &str = "filter graph";

/// IBaseFilter's methods.
const STOP: usize = 4;
const PAUSE: usize = 5;
const RUN: usize = 6;
const GET_STATE: usize = 7;
const SET_CLOCK: usize = 8;
const ENUM_PINS: usize = 10;
const JOIN: usize = 13;

struct Member {
    f: Ref,
    name: Vec<u16>,
}

#[derive(Default)]
struct St {
    filters: Vec<Member>,
    state: u32,
    clock: Option<Ref>,
    /// The program said which, or that there is none.
    clock_set: bool,
    /// When the stream began, by the clock; how far it was when paused.
    start: i64,
    passed: i64,
    events: VecDeque<(u32, usize, usize)>,
    /// Renderers at their end since the last start.
    ends: usize,
    /// How the last run ended.
    over: Option<u32>,
    notify: (usize, u32, usize),
    quiet: bool,
}

struct Graph {
    st: Lock<St>,
    /// The program's event handle: set while there are events.
    event: u32,
    done: Event,
}

impl Drop for Graph {
    fn drop(&mut self) {
        unsafe { CloseHandle(self.event) };
    }
}

pub fn new() -> Ref {
    let event = unsafe { CreateEventW(0, 1, 0, 0) } as u32;
    make_with(WHAT, GRAPH, core::ptr::null(), end_graph, Graph { st: Lock::default(), event, done: Event::new() }).take()
}

/// The last reference is gone: all stops, and the filters are let go.
unsafe fn end_graph(h: *const Head) {
    // (They may still tell it something: it has a reference till the end.)
    revive(unsafe { &*h });
    let g = unsafe { &*(h as *const Com<Graph>) };
    g.stop();
    for f in g.filters() {
        g.let_go(&f);
    }
    unsafe { free::<Graph>(h) };
}

// ---- Others' filters and pins ----

pub fn pins_of(f: &Ref) -> Vec<Ref> {
    f.get_from(ENUM_PINS).map(|e| enums::all(&e)).unwrap_or_default()
}

pub fn is_output(pin: &Ref) -> bool {
    let mut d = 2u32;
    call(pin.get(), 9, &[addr(&mut d)]);
    d == OUTPUT
}

pub fn peer_of(pin: &Ref) -> Option<Ref> {
    pin.get_from(6)
}

pub fn filter_of(pin: &Ref) -> Option<Ref> {
    // PIN_INFO: the filter, the direction, the name.
    let mut b = [0u64; 34];
    let p = b.as_mut_ptr() as usize;
    if failed(call(pin.get(), 8, &[p])) { None } else { Ref::take(rdp(p, 0)) }
}

pub fn free_pins(f: &Ref, output: bool) -> Vec<Ref> {
    pins_of(f).into_iter().filter(|p| is_output(p) == output && peer_of(p).is_none()).collect()
}

fn connect_pins(from: &Ref, to: &Ref, mt: usize) -> u32 {
    call(from.get(), 3, &[to.get(), mt])
}

/// Whether a pin carries video, as far as it says.
fn is_video(pin: &Ref) -> bool {
    pin.get_from(12).map(|e| enums::all_types(&e)).unwrap_or_default().iter().any(|m| m.major == MEDIATYPE_VIDEO)
}

impl Com<Graph> {
    fn filters(&self) -> Vec<Ref> {
        self.st.with(|s| s.filters.iter().map(|m| m.f.clone()).collect())
    }

    /// The filters, each after those it gives samples to.
    fn back_to_front(&self) -> Vec<Ref> {
        let all = self.filters();
        let mut level = alloc::vec![0usize; all.len()];
        let links: Vec<(usize, usize)> = all
            .iter()
            .enumerate()
            .flat_map(|(i, f)| {
                let to = pins_of(f).into_iter().filter(is_output).filter_map(|p| filter_of(&peer_of(&p)?));
                to.filter_map(|t| all.iter().position(|f| f.same(t.get()))).map(move |t| (i, t)).collect::<Vec<_>>()
            })
            .collect();
        for _ in 0..all.len() {
            for &(from, to) in &links {
                level[from] = level[from].max(level[to] + 1);
            }
        }
        let mut v: Vec<(usize, Ref)> = level.into_iter().zip(all).collect();
        v.sort_by_key(|(l, _)| *l);
        v.into_iter().map(|(_, f)| f).collect()
    }

    fn add(&self, f: Ref, name: &[u16]) -> u32 {
        let (name, changed) = self.st.with(|s| {
            let taken = |n: &[u16]| s.filters.iter().any(|m| m.name == n);
            if !name.is_empty() && !taken(name) {
                return (name.to_vec(), false);
            }
            let other = (1..).map(|i| [name, &wz(&alloc::format!("{}{i:04}", if name.is_empty() { "" } else { " " }))[..]].concat());
            let mut n = other.map(|mut n| {
                n.pop();
                n
            });
            (n.find(|n| !taken(n)).unwrap_or_default(), !name.is_empty())
        });
        let z: Vec<u16> = name.iter().copied().chain([0]).collect();
        let r = call(f.get(), JOIN, &[self.face(0), z.as_ptr() as usize]);
        if failed(r) {
            return r;
        }
        if let Some(c) = self.st.with(|s| s.clock.clone()) {
            call(f.get(), SET_CLOCK, &[c.get()]);
        }
        self.st.with(|s| s.filters.insert(0, Member { f, name }));
        if changed { DUPLICATE_NAME } else { S_OK }
    }

    /// Disconnect a filter and tell it that it is in no graph.
    fn let_go(&self, f: &Ref) {
        call(f.get(), STOP, &[]);
        for p in pins_of(f) {
            if let Some(o) = peer_of(&p) {
                call(o.get(), 5, &[]);
                call(p.get(), 5, &[]);
            }
        }
        call(f.get(), SET_CLOCK, &[0]);
        call(f.get(), JOIN, &[0, 0]);
        let m = self.st.with(|s| s.filters.iter().position(|m| m.f == *f).map(|i| s.filters.remove(i)));
        drop(m);
    }

    /// Connect two pins, through a converter if they do not meet.
    fn connect(&self, from: &Ref, to: &Ref) -> u32 {
        let r = connect_pins(from, to, 0);
        if !failed(r) {
            return r;
        }
        // One the program has put in the graph, or one of our own.
        for f in self.filters() {
            if filter::own(f.get()).is_some_and(|f| matches!(f.v.kind, filter::Kind::Convert(_))) && self.through(from, &f, to) {
                return S_OK;
            }
        }
        let Some(c) = filter::of_class(&crate::classes::COLOUR) else { return E_OUTOFMEMORY };
        self.add(c.clone(), &name("Color Space Converter"));
        if self.through(from, &c, to) {
            return S_OK;
        }
        self.let_go(&c);
        crate::log!("no connection: {r:#x}");
        CANNOT_CONNECT
    }

    fn through(&self, from: &Ref, mid: &Ref, to: &Ref) -> bool {
        let (Some(i), Some(o)) = (free_pins(mid, false).into_iter().next(), free_pins(mid, true).into_iter().next()) else { return false };
        if failed(connect_pins(from, &i, 0)) {
            return false;
        }
        if failed(connect_pins(&o, to, 0)) {
            call(from.get(), 5, &[]);
            call(i.get(), 5, &[]);
            return false;
        }
        true
    }

    /// Find a way for what a pin gives: filters in the graph that wait for
    /// something, else a window.
    fn render(&self, pin: &Ref) -> u32 {
        let own = filter_of(pin);
        for f in self.filters() {
            if own.as_ref().is_some_and(|o| o.same(f.get())) {
                continue;
            }
            // (A converter alone is not where it is to go.)
            if filter::own(f.get()).is_some_and(|f| matches!(f.v.kind, filter::Kind::Convert(_))) {
                continue;
            }
            for i in free_pins(&f, false) {
                if !failed(self.connect(pin, &i)) {
                    let mut r = S_OK;
                    for o in free_pins(&f, true) {
                        r = r.max(self.render(&o));
                    }
                    return r;
                }
            }
        }
        if !is_video(pin) {
            return CANNOT_RENDER;
        }
        let Some(f) = filter::of_class(&crate::classes::VIDEO_RENDERER) else { return E_OUTOFMEMORY };
        self.add(f.clone(), &name("Video Renderer"));
        let r = pins_of(&f).first().map_or(E_FAIL, |i| self.connect(pin, i));
        if failed(r) {
            self.let_go(&f);
            return CANNOT_RENDER;
        }
        S_OK
    }

    // ---- Run, pause, stop ----

    fn stop(&self) -> u32 {
        // (Those that give first wait for a sample back: the ones that take
        // stop before them.)
        for f in self.back_to_front() {
            call(f.get(), STOP, &[]);
        }
        self.st.with(|s| {
            s.state = STOPPED;
            s.passed = 0;
        });
        S_OK
    }

    fn time(&self) -> i64 {
        filter::time_of_clock(self.st.with(|s| s.clock.clone()).as_ref())
    }

    fn use_clock(&self, c: Option<Ref>) {
        for f in self.filters() {
            call(f.get(), SET_CLOCK, &[c.as_ref().map_or(0, |c| c.get())]);
        }
        let old = self.st.with(|s| core::mem::replace(&mut s.clock, c));
        drop(old);
    }

    fn pause(&self) -> u32 {
        let from = self.st.with(|s| s.state);
        if from == PAUSED {
            return S_OK;
        }
        if from == STOPPED {
            if self.st.with(|s| s.clock.is_none() && !s.clock_set) {
                self.use_clock(Some(clock::new()));
            }
            self.st.with(|s| {
                s.ends = 0;
                s.over = None;
            });
        }
        let now = self.time();
        for f in self.back_to_front() {
            let r = call(f.get(), PAUSE, &[]);
            if failed(r) {
                crate::log!("a filter does not start: {r:#x}");
                self.stop();
                return r;
            }
        }
        self.st.with(|s| {
            if from == RUNNING {
                s.passed = (now - s.start).max(0);
            }
            s.state = PAUSED;
        });
        S_OK
    }

    fn run(&self) -> u32 {
        if self.st.with(|s| s.state) == RUNNING {
            return S_OK;
        }
        let r = self.pause();
        if failed(r) {
            return r;
        }
        // (10 ms for all of them to start.)
        let start = self.time() + 100_000 - self.st.with(|s| s.passed);
        for f in self.back_to_front() {
            let r = call_time(f.get(), RUN, start);
            if failed(r) {
                self.stop();
                return r;
            }
        }
        self.st.with(|s| {
            s.start = start;
            s.state = RUNNING;
        });
        S_OK
    }

    fn position(&self) -> i64 {
        let now = self.time();
        self.st.with(|s| match s.state {
            RUNNING => (now - s.start).max(0),
            _ => s.passed,
        })
    }

    // ---- Events ----

    /// The filters that only take samples.
    fn ends(&self) -> usize {
        self.filters().iter().filter(|f| {
            let p = pins_of(f);
            !p.is_empty() && p.iter().all(|p| !is_output(p)) && p.iter().any(|p| peer_of(p).is_some())
        }).count()
    }

    fn event(&self, code: u32, mut a: usize, b: usize) {
        if code == EC_COMPLETE {
            let all = self.ends();
            // All the renderers' ends are one.
            if !self.st.with(|s| {
                s.ends += 1;
                s.ends == all.max(1)
            }) {
                return;
            }
            a = S_OK as usize;
        }
        let over = matches!(code, EC_COMPLETE | EC_USERABORT | EC_ERRORABORT);
        let (h, m, inst) = self.st.with(|s| {
            if over {
                s.over = Some(code);
            }
            // (A program that never asks gets the newest.)
            if s.events.len() >= 256 {
                s.events.pop_front();
            }
            s.events.push_back((code, a, b));
            if s.quiet { (0, 0, 0) } else { s.notify }
        });
        crate::log!("event {code:#x}");
        unsafe {
            SetEvent(self.event);
            if h != 0 {
                PostMessageW(h as u32, m, 0, inst);
            }
        }
        if over {
            self.done.post();
        }
    }

    fn next_event(&self) -> Option<(u32, usize, usize)> {
        self.st.with(|s| {
            let e = s.events.pop_front();
            if s.events.is_empty() {
                unsafe { ResetEvent(self.event) };
            }
            e
        })
    }
}

fn name(s: &str) -> Vec<u16> {
    s.encode_utf16().collect()
}

fn graph<'a>(p: usize) -> &'a Com<Graph> {
    this::<Graph>(p)
}

/// The graph's video renderer.
pub fn renderer(p: usize) -> Option<Ref> {
    graph(p).filters().into_iter().find(render::is_renderer)
}

// ---- IFilterGraph, IGraphBuilder, IFilterGraph2 ----

unsafe extern "C" fn add_filter(p: usize, f: usize, n: *const u16) -> u32 {
    match query_of(f, &IID_FILTER) {
        Some(f) => graph(p).add(f, &wide_at(n)),
        None => E_POINTER,
    }
}

fn member(p: usize, f: usize) -> Option<Ref> {
    graph(p).filters().into_iter().find(|m| m.same(f))
}

unsafe extern "C" fn remove_filter(p: usize, f: usize) -> u32 {
    match member(p, f) {
        Some(f) => {
            graph(p).let_go(&f);
            S_OK
        }
        None => NOT_FOUND,
    }
}

unsafe extern "C" fn enum_filters(p: usize, o: *mut usize) -> u32 {
    out(o, Ok(enums::filters(graph(p).filters())))
}

unsafe extern "C" fn find_filter(p: usize, n: *const u16, o: *mut usize) -> u32 {
    let n = wide_at(n);
    out(o, graph(p).st.with(|s| s.filters.iter().find(|m| m.name == n).map(|m| m.f.clone())).ok_or(NOT_FOUND))
}

/// Two pins, the one that gives first.
fn two(a: usize, b: usize) -> Option<(Ref, Ref)> {
    let (a, b) = (Ref::of(a)?, Ref::of(b)?);
    Some(if is_output(&a) { (a, b) } else { (b, a) })
}

unsafe extern "C" fn connect_direct(_p: usize, a: usize, b: usize, mt: usize) -> u32 {
    two(a, b).map_or(E_POINTER, |(a, b)| connect_pins(&a, &b, mt))
}

unsafe extern "C" fn reconnect(p: usize, pin: usize) -> u32 {
    unsafe { reconnect_ex(p, pin, 0) }
}

unsafe extern "C" fn reconnect_ex(_p: usize, pin: usize, mt: usize) -> u32 {
    let Some(pin) = Ref::of(pin) else { return E_POINTER };
    let Some(other) = peer_of(&pin) else { return filter::NOT_CONNECTED };
    let (a, b) = if is_output(&pin) { (pin, other) } else { (other, pin) };
    let r = call(b.get(), 5, &[]);
    if failed(r) {
        return r;
    }
    call(a.get(), 5, &[]);
    connect_pins(&a, &b, mt)
}

unsafe extern "C" fn disconnect(_p: usize, pin: usize) -> u32 {
    if pin == 0 { E_POINTER } else { call(pin, 5, &[]) }
}

unsafe extern "C" fn default_clock(p: usize) -> u32 {
    let g = graph(p);
    g.use_clock(Some(clock::new()));
    g.st.with(|s| s.clock_set = true);
    S_OK
}

unsafe extern "C" fn connect(p: usize, a: usize, b: usize) -> u32 {
    two(a, b).map_or(E_POINTER, |(a, b)| graph(p).connect(&a, &b))
}

unsafe extern "C" fn render_pin(p: usize, pin: usize) -> u32 {
    Ref::of(pin).map_or(E_POINTER, |pin| graph(p).render(&pin))
}

unsafe extern "C" fn render_ex(p: usize, pin: usize, _flags: u32, _ctx: usize) -> u32 {
    unsafe { render_pin(p, pin) }
}

/// Files are not played.
unsafe extern "C" fn render_file(_p: usize, name: *const u16, _list: usize) -> u32 {
    crate::log!("RenderFile {}: not here", lossy(&wide_at(name)));
    CANNOT_RENDER
}

unsafe extern "C" fn render_file_1(p: usize, name: *const u16) -> u32 {
    unsafe { render_file(p, name, 0) }
}

unsafe extern "C" fn add_source(p: usize, file: *const u16, _name: usize, o: *mut usize) -> u32 {
    put(o, 0);
    unsafe { render_file(p, file, 0) }
}

unsafe extern "C" fn add_source_2(p: usize, file: *const u16, o: *mut usize) -> u32 {
    unsafe { add_source(p, file, 0, o) }
}

unsafe extern "C" fn add_source_moniker(p: usize, mk: usize, bc: usize, n: *const u16, o: *mut usize) -> u32 {
    put(o, 0);
    if mk == 0 {
        return E_POINTER;
    }
    let mut f = 0usize;
    let r = call(mk, 8, &[bc, 0, IID_FILTER.as_ptr() as usize, addr(&mut f)]);
    let Some(f) = Ref::take(f).filter(|_| !failed(r)) else { return r };
    let r = graph(p).add(f.clone(), &wide_at(n));
    if !failed(r) {
        put(o, f.give());
    }
    r
}

unsafe extern "C" fn nothing(_p: usize) -> u32 {
    S_OK
}

unsafe extern "C" fn nothing_1(_p: usize, _a: usize) -> u32 {
    S_OK
}

// ---- IMediaControl, IMediaFilter ----

unsafe extern "C" fn run(p: usize) -> u32 {
    graph(p).run()
}

unsafe extern "C" fn run_at(p: usize, _start: i64) -> u32 {
    graph(p).run()
}

unsafe extern "C" fn pause(p: usize) -> u32 {
    graph(p).pause()
}

unsafe extern "C" fn stop(p: usize) -> u32 {
    graph(p).stop()
}

unsafe extern "C" fn get_state(p: usize, ms: u32, o: *mut u32) -> u32 {
    let g = graph(p);
    let state = g.st.with(|s| s.state);
    put(o, state);
    let mut r = S_OK;
    for f in g.filters() {
        let mut s = 0u32;
        let n = call(f.get(), GET_STATE, &[ms as usize, addr(&mut s)]);
        if n != S_OK && r == S_OK {
            r = n;
        }
    }
    r
}

unsafe extern "C" fn class_id(_p: usize, o: *mut Guid) -> u32 {
    put(o, crate::classes::FILTER_GRAPH);
    S_OK
}

unsafe extern "C" fn set_clock(p: usize, c: usize) -> u32 {
    let g = graph(p);
    if g.st.with(|s| s.state) != STOPPED {
        return WRONG_STATE;
    }
    g.use_clock(Ref::of(c));
    g.st.with(|s| s.clock_set = true);
    S_OK
}

unsafe extern "C" fn get_clock(p: usize, o: *mut usize) -> u32 {
    put(o, graph(p).st.with(|s| s.clock.clone()).map_or(0, Ref::give));
    S_OK
}

// ---- IMediaEvent, IMediaEventEx, IMediaEventSink ----

unsafe extern "C" fn event_handle(p: usize, o: *mut usize) -> u32 {
    put(o, graph(p).event as usize);
    S_OK
}

unsafe extern "C" fn get_event(p: usize, code: *mut u32, a: *mut usize, b: *mut usize, ms: u32) -> u32 {
    let g = graph(p);
    let mut e = g.next_event();
    if e.is_none() && ms != 0 {
        unsafe { WaitForSingleObject(g.event, ms) };
        e = g.next_event();
    }
    let (c, x, y) = e.unwrap_or_default();
    put(code, c);
    put(a, x);
    put(b, y);
    if e.is_some() { S_OK } else { E_ABORT }
}

/// Wait for the end, and let the thread's messages through meanwhile.
unsafe extern "C" fn wait_end(p: usize, ms: u32, code: *mut u32) -> u32 {
    let g = graph(p);
    put(code, 0);
    if g.st.with(|s| s.state) != RUNNING {
        return WRONG_STATE;
    }
    let from = unsafe { GetTickCount() };
    loop {
        if let Some(c) = g.st.with(|s| s.over) {
            while g.next_event().is_some() {}
            put(code, c);
            return S_OK;
        }
        let gone = unsafe { GetTickCount() }.wrapping_sub(from);
        if ms != u32::MAX && gone >= ms {
            return E_ABORT;
        }
        let mut m = Msg::default();
        unsafe {
            while PeekMessageW(&mut m, 0, 0, 0, 1) != 0 {
                // WM_QUIT is the program's loop's.
                if m.msg == 0x12 {
                    PostQuitMessage(m.w as i32);
                    return E_ABORT;
                }
                TranslateMessage(&m);
                DispatchMessageW(&m);
            }
        }
        g.done.wait(20.min(ms.wrapping_sub(gone)));
    }
}

unsafe extern "C" fn free_event(_p: usize, _code: u32, _a: usize, _b: usize) -> u32 {
    S_OK
}

unsafe extern "C" fn set_notify_window(p: usize, h: usize, m: u32, inst: usize) -> u32 {
    graph(p).st.with(|s| s.notify = (h, m, inst));
    S_OK
}

unsafe extern "C" fn set_notify_flags(p: usize, f: u32) -> u32 {
    if f > 1 {
        return E_INVALIDARG;
    }
    graph(p).st.with(|s| s.quiet = f == 1);
    S_OK
}

unsafe extern "C" fn notify_flags(p: usize, o: *mut u32) -> u32 {
    put(o, graph(p).st.with(|s| s.quiet as u32));
    S_OK
}

unsafe extern "C" fn notify(p: usize, code: u32, a: usize, b: usize) -> u32 {
    graph(p).event(code, a, b);
    if code == EC_DEVICE_LOST {
        crate::log!("a camera is gone");
    }
    S_OK
}

// ---- IMediaSeeking, IMediaPosition: how long it runs ----

/// AM_SEEKING_CanGetCurrentPos.
const CAPS: u32 = 8;

unsafe extern "C" fn sk_caps(_p: usize, o: *mut u32) -> u32 {
    put(o, CAPS);
    S_OK
}

unsafe extern "C" fn sk_check(_p: usize, o: *mut u32) -> u32 {
    if o.is_null() {
        return E_POINTER;
    }
    let want = unsafe { o.read_unaligned() };
    put(o, want & CAPS);
    match want & CAPS {
        0 => E_FAIL,
        h if h == want => S_OK,
        _ => S_FALSE,
    }
}

unsafe extern "C" fn sk_is_format(_p: usize, g: usize) -> u32 {
    if guid_at(g) == MEDIA_TIME { S_OK } else { S_FALSE }
}

unsafe extern "C" fn sk_format(_p: usize, o: *mut Guid) -> u32 {
    put(o, MEDIA_TIME);
    S_OK
}

unsafe extern "C" fn sk_set_format(_p: usize, g: usize) -> u32 {
    if guid_at(g) == MEDIA_TIME { S_OK } else { E_NOTIMPL }
}

unsafe extern "C" fn sk_position(p: usize, o: *mut i64) -> u32 {
    put(o, graph(p).position());
    S_OK
}

unsafe extern "C" fn sk_positions(p: usize, at: *mut i64, end: *mut i64) -> u32 {
    put(at, graph(p).position());
    put(end, 0);
    S_OK
}

unsafe extern "C" fn sk_rate(_p: usize, o: *mut f64) -> u32 {
    put(o, 1.0);
    S_OK
}

unsafe extern "C" fn sk_set_rate(_p: usize, v: f64) -> u32 {
    if v == 1.0 { S_OK } else { E_NOTIMPL }
}

unsafe extern "C" fn mp_position(p: usize, o: *mut f64) -> u32 {
    put(o, graph(p).position() as f64 / 1e7);
    S_OK
}

unsafe extern "C" fn no_time(_p: usize, _v: f64) -> u32 {
    E_NOTIMPL
}

unsafe extern "C" fn mp_no(_p: usize, o: *mut i32) -> u32 {
    put(o, 0);
    S_OK
}

com_thunks! {
    __cap_fg_add => add_filter, 12;
    __cap_fg_remove => remove_filter, 8;
    __cap_fg_enum => enum_filters, 8;
    __cap_fg_find => find_filter, 12;
    __cap_fg_direct => connect_direct, 16;
    __cap_fg_again => reconnect, 8;
    __cap_fg_apart => disconnect, 8;
    __cap_fg_clock => default_clock, 4;
    __cap_fg_connect => connect, 12;
    __cap_fg_render => render_pin, 8;
    __cap_fg_file => render_file, 12;
    __cap_fg_source => add_source, 16;
    __cap_fg_log => nothing_1, 8;
    __cap_fg_abort => nothing, 4;
    __cap_fg_moniker => add_source_moniker, 20;
    __cap_fg_again_ex => reconnect_ex, 12;
    __cap_fg_render_ex => render_ex, 16;
    __cap_mc_run => run, 4;
    __cap_mc_pause => pause, 4;
    __cap_mc_stop => stop, 4;
    __cap_mc_state => get_state, 12;
    __cap_mc_file => render_file_1, 8;
    __cap_mc_source => add_source_2, 12;
    __cap_mf_class => class_id, 8;
    __cap_mf_run => run_at, 12;
    __cap_mf_set_clock => set_clock, 8;
    __cap_mf_clock => get_clock, 8;
    __cap_me_handle => event_handle, 8;
    __cap_me_get => get_event, 20;
    __cap_me_wait => wait_end, 12;
    __cap_me_free => free_event, 16;
    __cap_me_window => set_notify_window, 16;
    __cap_me_set_flags => set_notify_flags, 8;
    __cap_me_flags => notify_flags, 8;
    __cap_ms_notify => notify, 16;
    __cap_sk_caps => sk_caps, 8;
    __cap_sk_check => sk_check, 8;
    __cap_sk_is => sk_is_format, 8;
    __cap_sk_format => sk_format, 8;
    __cap_sk_set_format => sk_set_format, 8;
    __cap_sk_at => sk_position, 8;
    __cap_sk_both => sk_positions, 12;
    __cap_sk_rate => sk_rate, 8;
    __cap_sk_set_rate => sk_set_rate, 12;
    __cap_mp_at => mp_position, 8;
    __cap_mp_no_time => no_time, 12;
    __cap_mp_no => mp_no, 8;
}

static GRAPH: &[Def] = &[
    Def {
        iids: &[IID_FILTERGRAPH2, IID_GRAPHBUILDER, IID_FILTERGRAPH],
        vtbl: &[
            __cap_query,
            __cap_addref,
            __cap_release,
            __cap_fg_add,
            __cap_fg_remove,
            __cap_fg_enum,
            __cap_fg_find,
            __cap_fg_direct,
            __cap_fg_again,
            __cap_fg_apart,
            __cap_fg_clock,
            __cap_fg_connect,
            __cap_fg_render,
            __cap_fg_file,
            __cap_fg_source,
            __cap_fg_log,
            __cap_fg_abort,
            __cap_fg_abort,
            __cap_fg_moniker,
            __cap_fg_again_ex,
            __cap_fg_render_ex,
        ],
    },
    Def {
        iids: &[IID_MEDIACONTROL],
        vtbl: &[
            __cap_query,
            __cap_addref,
            __cap_release,
            __cap_types,
            __cap_none3,
            __cap_none5,
            __cap_none8,
            __cap_mc_run,
            __cap_mc_pause,
            __cap_mc_stop,
            __cap_mc_state,
            __cap_mc_file,
            __cap_mc_source,
            __cap_none1,
            __cap_none1,
            // StopWhenReady.
            __cap_mc_stop,
        ],
    },
    Def {
        iids: &[IID_MEDIAEVENT, IID_MEDIAEVENTEX],
        vtbl: &[
            __cap_query,
            __cap_addref,
            __cap_release,
            __cap_types,
            __cap_none3,
            __cap_none5,
            __cap_none8,
            __cap_me_handle,
            __cap_me_get,
            __cap_me_wait,
            __cap_fg_log,
            __cap_fg_log,
            __cap_me_free,
            __cap_me_window,
            __cap_me_set_flags,
            __cap_me_flags,
        ],
    },
    Def {
        iids: &[IID_MEDIAFILTER, IID_IPERSIST],
        vtbl: &[
            __cap_query,
            __cap_addref,
            __cap_release,
            __cap_mf_class,
            __cap_mc_stop,
            __cap_mc_pause,
            __cap_mf_run,
            __cap_mc_state,
            __cap_mf_set_clock,
            __cap_mf_clock,
        ],
    },
    Def { iids: &[IID_SINK], vtbl: &[__cap_query, __cap_addref, __cap_release, __cap_ms_notify] },
    render::VIDEO_WINDOW,
    render::BASIC_VIDEO,
    Def {
        iids: &[IID_MEDIASEEKING],
        vtbl: &[
            __cap_query,
            __cap_addref,
            __cap_release,
            __cap_sk_caps,
            __cap_sk_check,
            __cap_sk_is,
            __cap_sk_format,
            __cap_sk_format,
            __cap_sk_is,
            __cap_sk_set_format,
            // The duration, the stop position.
            __cap_none1,
            __cap_none1,
            __cap_sk_at,
            __cap_none5,
            __cap_none4,
            __cap_sk_both,
            __cap_none2,
            __cap_sk_set_rate,
            __cap_sk_rate,
            __cap_none1,
        ],
    },
    Def {
        iids: &[IID_MEDIAPOSITION],
        vtbl: &[
            __cap_query,
            __cap_addref,
            __cap_release,
            __cap_types,
            __cap_none3,
            __cap_none5,
            __cap_none8,
            __cap_none1,
            __cap_mp_no_time,
            __cap_mp_at,
            __cap_none1,
            __cap_mp_no_time,
            __cap_none1,
            __cap_mp_no_time,
            __cap_sk_set_rate,
            __cap_sk_rate,
            __cap_mp_no,
            __cap_mp_no,
        ],
    },
    // There is no sound.
    Def {
        iids: &[IID_BASICAUDIO],
        vtbl: &[
            __cap_query,
            __cap_addref,
            __cap_release,
            __cap_types,
            __cap_none3,
            __cap_none5,
            __cap_none8,
            __cap_none1,
            __cap_none1,
            __cap_none1,
            __cap_none1,
        ],
    },
];

/// Types a program can ask of a pin (for the graph builder).
pub fn gives(pin: &Ref, major: &Guid) -> bool {
    *major == GUID_NULL || pin.get_from(12).map(|e| enums::all_types(&e)).unwrap_or_default().iter().any(|m: &Mt| m.major == *major)
}
