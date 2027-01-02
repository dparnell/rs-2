//! Filters and their pins: what the camera (capture.rs), the converter,
//! the sample grabber, the null renderer and the video renderer
//! (render.rs) have in common, and the three small ones.

use alloc::sync::Arc;
use alloc::vec::Vec;
use core::cell::OnceCell;
use core::sync::atomic::{AtomicBool, Ordering::*};

use crate::capture::{self, Capture};
use crate::com::*;
use crate::enums;
use crate::pix;
use crate::render::{self, Win};
use crate::sample::{self, Props, am};
use crate::sys::*;
use crate::types::Mt;

const IID_FILTER: Guid = am(0x95);
const IID_MEDIAFILTER: Guid = am(0x99);
pub const IID_PIN: Guid = am(0x91);
const IID_MEMINPUT: Guid = am(0x9d);
pub const IID_SINK: Guid = am(0xa2);
const IID_GRABBER: Guid = guid(0x6b65_2fff, 0x11fe, 0x4fce, [0x92, 0xad, 0x02, 0x66, 0xb5, 0xd7, 0xc7, 0x8f]);

pub const INVALIDMEDIATYPE: u32 = 0x8004_0200;
const ALREADY_CONNECTED: u32 = 0x8004_0204;
const NO_ACCEPTABLE_TYPES: u32 = 0x8004_0207;
const INVALID_DIRECTION: u32 = 0x8004_0208;
pub const NOT_CONNECTED: u32 = 0x8004_0209;
const NO_ALLOCATOR: u32 = 0x8004_020a;
pub const NOT_FOUND: u32 = 0x8004_0216;
pub const NOT_STOPPED: u32 = 0x8004_0224;
const WRONG_STATE: u32 = 0x8004_0227;
const TYPE_NOT_ACCEPTED: u32 = 0x8004_022a;
const NO_TRANSPORT: u32 = 0x8004_0266;
pub const CANT_CUE: u32 = 0x0004_0268;

pub const STOPPED: u32 = 0;
pub const PAUSED: u32 = 1;
pub const RUNNING: u32 = 2;

const INPUT: u32 = 0;
pub const OUTPUT: u32 = 1;

pub const EC_COMPLETE: u32 = 1;
pub const EC_DEVICE_LOST: u32 = 0x1f;

pub enum Kind {
    Capture(Capture),
    Convert(Lock<(pix::Work, Vec<u8>)>),
    Grabber(Grabber),
    Null,
    Renderer(Arc<Win>),
}

pub struct Filter {
    pub kind: Kind,
    clsid: Guid,
    pins: OnceCell<Vec<&'static Com<Pin>>>,
    pub st: Lock<State>,
}

pub struct State {
    pub state: u32,
    /// Its graph (not a reference: the graph holds its filters).
    pub graph: usize,
    name: Vec<u16>,
    clock: Option<Ref>,
    /// The time (of the clock, or of none) the stream began.
    start: i64,
}

pub struct Pin {
    filter: *const Com<Filter>,
    pub dir: u32,
    pub name: &'static str,
    pub st: Lock<Link>,
}

/// What a pin is connected to.
#[derive(Default)]
pub struct Link {
    pub peer: Option<Ref>,
    pub mt: Option<Mt>,
    alloc: Option<Ref>,
    /// An output's: the peer's IMemInputPin.
    input: Option<Ref>,
    flushing: bool,
    /// A camera's output: the format set (IAMStreamConfig).
    pub wish: Option<Mt>,
}

pub type Obj = Com<Filter>;

pub fn new(kind: Kind, clsid: Guid) -> &'static Obj {
    let (what, defs, pins): (_, _, &[(u32, &'static str)]) = match kind {
        Kind::Capture(_) => ("camera", CAPTURE, &[(OUTPUT, "Capture"), (OUTPUT, "Preview")]),
        Kind::Convert(_) => ("converter", PLAIN, &[(INPUT, "Input"), (OUTPUT, "Output")]),
        Kind::Grabber(_) => ("grabber", GRABBER, &[(INPUT, "Input"), (OUTPUT, "Output")]),
        Kind::Null => ("null renderer", PLAIN, &[(INPUT, "In")]),
        Kind::Renderer(_) => ("renderer", RENDERER, &[(INPUT, "In")]),
    };
    let camera = matches!(kind, Kind::Capture(_));
    let f: &'static Obj = make(what, defs, Filter { kind, clsid, pins: OnceCell::new(), st: Lock::new(State { state: STOPPED, graph: 0, name: Vec::new(), clock: None, start: 0 }) });
    let pins = pins.iter().map(|&(dir, name)| {
        let defs = match dir {
            INPUT => PIN_IN,
            _ if camera => PIN_CAMERA,
            _ => PIN_OUT,
        };
        &*make_with("pin", defs, &f.head, no_end, Pin { filter: f, dir, name, st: Lock::new(Link::default()) })
    });
    _ = f.pins.set(pins.collect());
    f
}

/// (A pin's references are its filter's.)
unsafe fn no_end(_: *const Head) {}

impl Drop for Filter {
    fn drop(&mut self) {
        if let Kind::Renderer(w) = &self.kind {
            w.end();
        }
        for p in self.pins.take().into_iter().flatten() {
            unsafe { free::<Pin>(&p.head) };
        }
    }
}

/// A new filter of a class.
pub fn of_class(clsid: &Guid) -> Option<Ref> {
    use crate::classes::*;
    let kind = match *clsid {
        COLOUR | AVI_DECOMPRESSOR | MJPEG_DECOMPRESSOR => Kind::Convert(Lock::default()),
        SAMPLE_GRABBER => Kind::Grabber(Grabber::default()),
        NULL_RENDERER => Kind::Null,
        VIDEO_RENDERER | VIDEO_RENDERER_DEFAULT => Kind::Renderer(Win::new()?),
        _ => return None,
    };
    Some(new(kind, *clsid).take())
}

impl<T: Default> Default for Lock<T> {
    fn default() -> Self {
        Lock::new(T::default())
    }
}

/// A filter of this DLL's behind an IBaseFilter.
pub fn own(p: usize) -> Option<&'static Obj> {
    [PLAIN, CAPTURE, GRABBER, RENDERER].iter().find_map(|d| ours(p, d[0].vtbl))
}

impl Filter {
    pub fn pins(&self) -> &[&'static Com<Pin>] {
        self.pins.get().map_or(&[], |v| v)
    }

    fn input(&self) -> Option<&'static Com<Pin>> {
        self.pins().iter().copied().find(|p| p.dir == INPUT)
    }

    fn outputs(&self) -> impl Iterator<Item = &'static Com<Pin>> {
        self.pins().iter().copied().filter(|p| p.dir == OUTPUT)
    }

    pub fn state(&self) -> u32 {
        self.st.with(|s| s.state)
    }

    /// Tell the graph of something.
    pub fn notify(&self, code: u32, a: usize, b: usize) {
        let g = self.st.with(|s| s.graph);
        if let Some(sink) = query_of(g, &IID_SINK) {
            call(sink.get(), 3, &[code as usize, a, b]);
        }
    }

    /// The time in the stream.
    pub fn stream_time(&self) -> i64 {
        let (clock, start) = self.st.with(|s| (s.clock.clone(), s.start));
        time_of_clock(clock.as_ref()) - start
    }

    /// The stream reached its end at the input.
    fn ended(&self) {
        if self.state() == STOPPED {
            return;
        }
        match &self.kind {
            Kind::Null | Kind::Renderer(_) => self.notify(EC_COMPLETE, 0, 0),
            _ => self.outputs().for_each(|o| o.end()),
        }
    }

    fn go(&self, to: u32) -> u32 {
        let from = self.state();
        if from == STOPPED && to != STOPPED {
            for o in self.outputs() {
                let a = o.st.with(|l| l.alloc.clone());
                let r = a.map_or(S_OK, |a| call(a.get(), 5, &[]));
                if failed(r) {
                    return r;
                }
            }
            if let Kind::Grabber(g) = &self.kind {
                g.done.store(false, Relaxed);
            }
        }
        self.st.with(|s| s.state = to);
        let r = match &self.kind {
            Kind::Capture(_) if from == STOPPED && to != STOPPED => capture::start(self.obj()),
            Kind::Renderer(w) => {
                w.active(to != STOPPED);
                S_OK
            }
            _ => S_OK,
        };
        if to == STOPPED || failed(r) {
            self.st.with(|s| s.state = STOPPED);
            for o in self.outputs() {
                if let Some(a) = o.st.with(|l| l.alloc.clone()) {
                    call(a.get(), 6, &[]);
                }
            }
            if let Kind::Capture(c) = &self.kind {
                c.stop();
            }
        }
        r
    }

    fn obj(&self) -> &'static Obj {
        unsafe { &*self.pins()[0].filter }
    }

    /// A sample came to the input.
    fn receive(&self, s: usize) -> u32 {
        let Some(input) = self.input() else { return E_UNEXPECTED };
        if self.state() == STOPPED {
            return WRONG_STATE;
        }
        let (flushing, pic) = input.st.with(|l| (l.flushing, l.mt.as_ref().and_then(|m| m.pic())));
        if flushing {
            return S_FALSE;
        }
        match &self.kind {
            Kind::Null | Kind::Capture(_) => S_OK,
            Kind::Renderer(w) => {
                if let Some(p) = pic {
                    w.show(&p, sample::data(s));
                }
                S_OK
            }
            Kind::Grabber(g) => {
                if g.done.load(Relaxed) {
                    return S_FALSE;
                }
                g.take(s);
                let r = self.pins()[1].deliver(s);
                if g.st.with(|t| t.one_shot) {
                    g.done.store(true, Relaxed);
                    return S_FALSE;
                }
                r
            }
            Kind::Convert(work) => {
                let o = self.pins()[1];
                let (alloc, to) = o.st.with(|l| (l.alloc.clone(), l.mt.as_ref().and_then(|m| m.pic())));
                let (Some(alloc), Some(to), Some(from)) = (alloc, to, pic) else { return S_OK };
                let b = match sample::buffer(&alloc) {
                    Ok(b) => b,
                    Err(e) => return e,
                };
                let ok = work.with(|(w, out)| pix::convert(w, from.whole(), sample::data(s), to.whole(), out) && sample::fill(b.get(), out));
                if !ok {
                    // A damaged picture: the next one will do.
                    sample::dropped();
                    return S_OK;
                }
                sample::stamp(b.get(), sample::time_of(s));
                o.deliver(b.get())
            }
        }
    }
}

pub fn time_of_clock(c: Option<&Ref>) -> i64 {
    let mut t = 0i64;
    match c {
        Some(c) => _ = call(c.get(), 3, &[addr(&mut t)]),
        None => t = now(),
    }
    t
}

// ---- Pins ----

impl Pin {
    pub fn filter(&self) -> &'static Obj {
        unsafe { &*self.filter }
    }

    fn connected(&self) -> bool {
        self.st.with(|l| l.peer.is_some())
    }

    /// The type of the picture at the filter's input.
    fn input_type(&self) -> Option<Mt> {
        self.filter().input()?.st.with(|l| l.mt.clone())
    }

    /// What it offers, the best first.
    pub fn types(&self) -> Vec<Mt> {
        let f = self.filter();
        match &f.kind {
            Kind::Capture(c) => {
                // Both pins carry one stream.
                let other = f.outputs().filter(|o| !core::ptr::eq(&o.v, self)).find_map(|o| o.st.with(|l| l.mt.clone()));
                match other.or_else(|| f.outputs().find_map(|o| o.st.with(|l| l.wish.clone()))) {
                    Some(m) => alloc::vec![m],
                    None => c.types(),
                }
            }
            Kind::Convert(_) if self.dir == OUTPUT => match self.input_type().and_then(|m| m.pic()) {
                Some(p) => [pix::RGB24, pix::RGB32, pix::RGB565, pix::RGB555].iter().map(|&f| Mt::video(f, p.w, p.h, p.interval)).collect(),
                None => Vec::new(),
            },
            Kind::Grabber(g) => match self.dir {
                OUTPUT => self.input_type().into_iter().collect(),
                _ => g.st.with(|t| t.wish.clone()).filter(|m| m.whole()).into_iter().collect(),
            },
            _ => Vec::new(),
        }
    }

    fn accepts(&self, m: &Mt) -> bool {
        let f = self.filter();
        let pic = m.pic();
        match &f.kind {
            Kind::Capture(_) => pic.is_some_and(|p| self.types().iter().any(|t| t.pic().is_some_and(|t| t.whole() == p.whole()))),
            Kind::Convert(_) if self.dir == OUTPUT => {
                let from = self.input_type().and_then(|m| m.pic());
                pic.zip(from).is_some_and(|(p, q)| pix::is_rgb(p.format) && !p.top_down && (p.w, p.h) == (q.w, q.h))
            }
            Kind::Convert(_) => {
                // (Its output keeps the size once it is connected.)
                let to = f.outputs().find_map(|o| o.st.with(|l| l.mt.as_ref().and_then(|m| m.pic())));
                pic.is_some_and(|p| !p.top_down && to.is_none_or(|t| (t.w, t.h) == (p.w, p.h)))
            }
            Kind::Grabber(g) => match self.dir {
                OUTPUT => self.input_type().is_some_and(|t| t == *m),
                _ => g.st.with(|t| t.wish.as_ref().is_none_or(|w| m.suits(w))),
            },
            Kind::Null => true,
            Kind::Renderer(_) => pic.is_some_and(|p| matches!(p.format, pix::RGB24 | pix::RGB32) && !p.top_down),
        }
    }

    fn unlink(&self) -> bool {
        let old = self.st.with(|l| {
            let wish = l.wish.take();
            core::mem::replace(l, Link { wish, ..Link::default() })
        });
        old.peer.is_some()
    }

    /// Connect an output to `peer` with a type.
    fn join(&self, me: usize, peer: &Ref, m: &Mt) -> Result<(), u32> {
        if !self.accepts(m) {
            return Err(TYPE_NOT_ACCEPTED);
        }
        self.st.with(|l| {
            l.peer = Some(peer.clone());
            l.mt = Some(m.clone());
        });
        let r = m.pass(|p| call(peer.get(), 4, &[me, p]));
        if failed(r) {
            self.unlink();
            return Err(r);
        }
        if let Err(r) = self.agree_memory(peer, m) {
            call(peer.get(), 5, &[]);
            self.unlink();
            return Err(r);
        }
        Ok(())
    }

    /// Settle whose memory the samples are in.
    fn agree_memory(&self, peer: &Ref, m: &Mt) -> Result<(), u32> {
        let input = peer.query(&IID_MEMINPUT).ok_or(NO_TRANSPORT)?;
        let f = self.filter();
        let alloc = if let Kind::Grabber(_) = f.kind {
            // The samples go through it as they are.
            let a = f.input().and_then(|i| i.st.with(|l| l.alloc.clone())).ok_or(NO_ALLOCATOR)?;
            let r = call(input.get(), 4, &[a.get(), 0]);
            if failed(r) {
                return Err(r);
            }
            a
        } else {
            let mut need = Props::default();
            if failed(call(input.get(), 5, &[addr(&mut need)])) {
                need = Props::default();
            }
            let size = m.pic().map_or(0, |p| pix::size(p.format, p.w, p.h)) as i32;
            let want = Props { count: need.count.max(4), size: need.size.max(size), align: need.align.max(1), prefix: need.prefix.max(0) };
            let offered = input.get_from(3);
            let mut r = NO_ALLOCATOR;
            let mut took = None;
            for a in offered.into_iter().chain([sample::new_allocator()]) {
                let (mut w, mut got) = (want, Props::default());
                r = call(a.get(), 3, &[addr(&mut w), addr(&mut got)]);
                if !failed(r) && got.size >= size {
                    r = call(input.get(), 4, &[a.get(), 0]);
                    if !failed(r) {
                        took = Some(a);
                        break;
                    }
                }
            }
            took.ok_or(if failed(r) { r } else { NO_ALLOCATOR })?
        };
        self.st.with(|l| {
            l.alloc = Some(alloc);
            l.input = Some(input);
        });
        Ok(())
    }

    fn deliver(&self, s: usize) -> u32 {
        match self.st.with(|l| l.input.clone()) {
            Some(i) => call(i.get(), 6, &[s]),
            None => S_OK,
        }
    }

    /// Send bytes on in a sample of its own; S_FALSE or an error: no more.
    pub fn send(&self, d: &[u8], time: (i64, i64)) -> u32 {
        let Some(a) = self.st.with(|l| l.alloc.clone()) else { return S_OK };
        match sample::buffer(&a) {
            Err(e) => e,
            Ok(b) if sample::fill(b.get(), d) => {
                sample::stamp(b.get(), Some(time));
                self.deliver(b.get())
            }
            Ok(_) => {
                sample::dropped();
                S_OK
            }
        }
    }

    pub fn end(&self) {
        if let Some(p) = self.st.with(|l| l.peer.clone()) {
            call(p.get(), 14, &[]);
        }
    }

    /// What comes at an input goes on to the next filters.
    fn pass_on(&self, slot: usize) {
        for o in self.filter().outputs() {
            if let Some(p) = o.st.with(|l| l.peer.clone()) {
                call(p.get(), slot, &[]);
            }
        }
    }
}

unsafe extern "C" fn connect(p: usize, peer: usize, mt: usize) -> u32 {
    let pin = this::<Pin>(p);
    let Some(peer) = Ref::of(peer) else { return E_POINTER };
    if pin.dir != OUTPUT {
        return INVALID_DIRECTION;
    }
    if pin.connected() {
        return ALREADY_CONNECTED;
    }
    if pin.filter().state() != STOPPED {
        return NOT_STOPPED;
    }
    let mut dir = 2u32;
    call(peer.get(), 9, &[addr(&mut dir)]);
    if dir != INPUT {
        return INVALID_DIRECTION;
    }
    let wish = Mt::read(mt);
    if let Some(w) = wish.as_ref().filter(|w| w.whole()) {
        return match pin.join(p, &peer, w) {
            Ok(()) => S_OK,
            Err(e) => e,
        };
    }
    let theirs = peer.get_from(12).map(|e| enums::all_types(&e)).unwrap_or_default();
    let mut worst = NO_ACCEPTABLE_TYPES;
    for m in pin.types().iter().chain(&theirs) {
        if wish.as_ref().is_some_and(|w| !m.suits(w)) {
            continue;
        }
        match pin.join(p, &peer, m) {
            Ok(()) => return S_OK,
            Err(TYPE_NOT_ACCEPTED | NO_ACCEPTABLE_TYPES | INVALIDMEDIATYPE | E_FAIL | E_INVALIDARG | S_FALSE) => {}
            Err(e) => worst = e,
        }
    }
    worst
}

unsafe extern "C" fn receive_connection(p: usize, from: usize, mt: usize) -> u32 {
    let pin = this::<Pin>(p);
    let (Some(from), Some(m)) = (Ref::of(from), Mt::read(mt)) else { return E_POINTER };
    if pin.dir != INPUT {
        return INVALID_DIRECTION;
    }
    if pin.connected() {
        return ALREADY_CONNECTED;
    }
    if pin.filter().state() != STOPPED {
        return NOT_STOPPED;
    }
    if !pin.accepts(&m) {
        return TYPE_NOT_ACCEPTED;
    }
    if let (Kind::Renderer(w), Some(p)) = (&pin.filter().kind, m.pic()) {
        w.picture(&p);
    }
    pin.st.with(|l| {
        l.peer = Some(from);
        l.mt = Some(m);
    });
    S_OK
}

unsafe extern "C" fn disconnect(p: usize) -> u32 {
    let pin = this::<Pin>(p);
    if pin.filter().state() != STOPPED {
        return NOT_STOPPED;
    }
    if pin.unlink() { S_OK } else { S_FALSE }
}

unsafe extern "C" fn connected_to(p: usize, o: *mut usize) -> u32 {
    out(o, this::<Pin>(p).st.with(|l| l.peer.clone()).ok_or(NOT_CONNECTED))
}

unsafe extern "C" fn connection_type(p: usize, o: usize) -> u32 {
    give_type(this::<Pin>(p).st.with(|l| l.mt.clone()), o)
}

/// Write a type into the program's AM_MEDIA_TYPE.
fn give_type(m: Option<Mt>, o: usize) -> u32 {
    if o == 0 {
        return E_POINTER;
    }
    match m {
        Some(m) if m.write(o) => S_OK,
        Some(_) => E_OUTOFMEMORY,
        None => {
            put_bytes(o, &[0; crate::types::MT_SIZE]);
            NOT_CONNECTED
        }
    }
}

/// A name in a field of 128 characters.
fn put_name(p: usize, s: &[u16]) {
    for i in 0..128 {
        put((p + i * 2) as *mut u16, if i < 127 { s.get(i).copied().unwrap_or(0) } else { 0 });
    }
}

unsafe extern "C" fn pin_info(p: usize, o: usize) -> u32 {
    if o == 0 {
        return E_POINTER;
    }
    let pin = this::<Pin>(p);
    wrp(o, 0, pin.filter().me().give());
    wr(o, crate::PTR, pin.dir);
    put_name(o + crate::PTR + 4, &wz(pin.name));
    S_OK
}

unsafe extern "C" fn direction(p: usize, o: *mut u32) -> u32 {
    put(o, this::<Pin>(p).dir);
    S_OK
}

unsafe extern "C" fn pin_id(p: usize, o: *mut usize) -> u32 {
    let w = wz(this::<Pin>(p).name);
    put(o, task_text(&w[..w.len() - 1]));
    S_OK
}

unsafe extern "C" fn query_accept(p: usize, mt: usize) -> u32 {
    match Mt::read(mt) {
        None => E_POINTER,
        Some(m) if this::<Pin>(p).accepts(&m) => S_OK,
        Some(_) => S_FALSE,
    }
}

unsafe extern "C" fn enum_types(p: usize, o: *mut usize) -> u32 {
    out(o, Ok(enums::types(this::<Pin>(p).types())))
}

unsafe extern "C" fn end_of_stream(p: usize) -> u32 {
    this::<Pin>(p).filter().ended();
    S_OK
}

unsafe extern "C" fn flush<const ON: bool>(p: usize) -> u32 {
    let pin = this::<Pin>(p);
    pin.st.with(|l| l.flushing = ON);
    pin.pass_on(if ON { 15 } else { 16 });
    S_OK
}

unsafe extern "C" fn new_segment(p: usize, a: i64, b: i64, rate: f64) -> u32 {
    for o in this::<Pin>(p).filter().outputs() {
        if let Some(p) = o.st.with(|l| l.peer.clone()) {
            let f: extern "stdcall" fn(usize, i64, i64, f64) -> u32 = unsafe { core::mem::transmute(*(*(p.get() as *const *const usize)).add(17)) };
            f(p.get(), a, b, rate);
        }
    }
    S_OK
}

// IMemInputPin.

unsafe extern "C" fn get_allocator(_p: usize, o: *mut usize) -> u32 {
    out(o, Ok(sample::new_allocator()))
}

unsafe extern "C" fn notify_allocator(p: usize, a: usize, _read_only: i32) -> u32 {
    let a = Ref::of(a);
    let old = this::<Pin>(p).st.with(|l| core::mem::replace(&mut l.alloc, a));
    drop(old);
    S_OK
}

unsafe extern "C" fn receive(p: usize, s: usize) -> u32 {
    this::<Pin>(p).filter().receive(s)
}

unsafe extern "C" fn receive_many(p: usize, v: *const usize, n: i32, done: *mut i32) -> u32 {
    for i in 0..n {
        let r = this::<Pin>(p).filter().receive(unsafe { *v.add(i as usize) });
        if r != S_OK {
            put(done, i);
            return r;
        }
    }
    put(done, n);
    S_OK
}

unsafe extern "C" fn can_block(_p: usize) -> u32 {
    S_OK
}

// ---- IBaseFilter ----

unsafe extern "C" fn class_id(p: usize, o: *mut Guid) -> u32 {
    put(o, this::<Filter>(p).clsid);
    S_OK
}

unsafe extern "C" fn stop(p: usize) -> u32 {
    this::<Filter>(p).go(STOPPED)
}

unsafe extern "C" fn pause(p: usize) -> u32 {
    this::<Filter>(p).go(PAUSED)
}

unsafe extern "C" fn run(p: usize, start: i64) -> u32 {
    let f = this::<Filter>(p);
    f.st.with(|s| s.start = start);
    f.go(RUNNING)
}

unsafe extern "C" fn get_state(p: usize, _ms: u32, o: *mut u32) -> u32 {
    let f = this::<Filter>(p);
    let s = f.state();
    put(o, s);
    if s == PAUSED && matches!(f.kind, Kind::Capture(_)) { CANT_CUE } else { S_OK }
}

unsafe extern "C" fn set_clock(p: usize, c: usize) -> u32 {
    let c = Ref::of(c);
    let old = this::<Filter>(p).st.with(|s| core::mem::replace(&mut s.clock, c));
    drop(old);
    S_OK
}

unsafe extern "C" fn get_clock(p: usize, o: *mut usize) -> u32 {
    let c = this::<Filter>(p).st.with(|s| s.clock.clone());
    put(o, c.map_or(0, Ref::give));
    S_OK
}

unsafe extern "C" fn enum_pins(p: usize, o: *mut usize) -> u32 {
    out(o, Ok(enums::pins(this::<Filter>(p).pins().iter().map(|p| p.me()).collect())))
}

unsafe extern "C" fn find_pin(p: usize, id: *const u16, o: *mut usize) -> u32 {
    let id = lossy(&wide_at(id));
    out(o, this::<Filter>(p).pins().iter().find(|p| p.name == id).map(|p| p.me()).ok_or(NOT_FOUND))
}

unsafe extern "C" fn filter_info(p: usize, o: usize) -> u32 {
    if o == 0 {
        return E_POINTER;
    }
    let (name, graph) = this::<Filter>(p).st.with(|s| (s.name.clone(), s.graph));
    put_name(o, &name);
    // (256 bytes of name: the pointer is aligned in both widths.)
    wrp(o, 256, Ref::of(graph).map_or(0, Ref::give));
    S_OK
}

unsafe extern "C" fn join_graph(p: usize, graph: usize, name: *const u16) -> u32 {
    let f = this::<Filter>(p);
    let name = wide_at(name);
    f.st.with(|s| {
        s.graph = graph;
        if graph != 0 {
            s.name = name;
        }
    });
    if let Kind::Renderer(w) = &f.kind {
        w.graph.store(graph, Release);
    }
    S_OK
}

// ---- The sample grabber ----

#[derive(Default)]
pub struct Grabber {
    st: Lock<Grab>,
    done: AtomicBool,
}

#[derive(Default)]
struct Grab {
    wish: Option<Mt>,
    callback: Option<(Ref, u32)>,
    one_shot: bool,
    keep: bool,
    last: Option<Vec<u8>>,
}

impl Grabber {
    fn take(&self, s: usize) {
        let (keep, cb) = self.st.with(|t| (t.keep, t.callback.clone()));
        let d = sample::data(s);
        if keep {
            self.st.with(|t| {
                let v = t.last.get_or_insert_default();
                v.clear();
                v.extend_from_slice(d);
            });
        }
        let Some((cb, which)) = cb else { return };
        let t = sample::time_of(s).map_or(0.0, |t| t.0 as f64 / 1e7);
        unsafe {
            let slot = |i: usize| *(*(cb.get() as *const *const usize)).add(i);
            if which == 0 {
                let f: extern "stdcall" fn(usize, f64, usize) -> u32 = core::mem::transmute(slot(3));
                f(cb.get(), t, s);
            } else {
                let f: extern "stdcall" fn(usize, f64, *const u8, i32) -> u32 = core::mem::transmute(slot(4));
                f(cb.get(), t, d.as_ptr(), d.len() as i32);
            }
        }
    }
}

fn grabber<'a>(p: usize) -> &'a Grabber {
    match &this::<Filter>(p).v.kind {
        Kind::Grabber(g) => g,
        _ => unreachable!(),
    }
}

unsafe extern "C" fn sg_one_shot(p: usize, on: i32) -> u32 {
    grabber(p).st.with(|t| t.one_shot = on != 0);
    S_OK
}

unsafe extern "C" fn sg_set_type(p: usize, mt: usize) -> u32 {
    let m = Mt::read(mt);
    grabber(p).st.with(|t| t.wish = m);
    S_OK
}

unsafe extern "C" fn sg_type(p: usize, o: usize) -> u32 {
    give_type(this::<Filter>(p).input().and_then(|i| i.st.with(|l| l.mt.clone())), o)
}

unsafe extern "C" fn sg_keep(p: usize, on: i32) -> u32 {
    grabber(p).st.with(|t| {
        t.keep = on != 0;
        t.last = None;
    });
    S_OK
}

unsafe extern "C" fn sg_buffer(p: usize, n: *mut i32, o: usize) -> u32 {
    if n.is_null() {
        return E_POINTER;
    }
    if !this::<Filter>(p).pins()[0].connected() {
        return NOT_CONNECTED;
    }
    grabber(p).st.with(|t| {
        if !t.keep {
            return E_INVALIDARG;
        }
        let Some(d) = &t.last else { return WRONG_STATE };
        let room = unsafe { n.read_unaligned() };
        put(n, d.len() as i32);
        if o != 0 {
            if (room.max(0) as usize) < d.len() {
                return E_OUTOFMEMORY;
            }
            put_bytes(o, d);
        }
        S_OK
    })
}

unsafe extern "C" fn sg_callback(p: usize, cb: usize, which: u32) -> u32 {
    if which > 1 {
        return E_INVALIDARG;
    }
    let cb = Ref::of(cb).map(|c| (c, which));
    let old = grabber(p).st.with(|t| core::mem::replace(&mut t.callback, cb));
    drop(old);
    S_OK
}

com_thunks! {
    __cap_pn_connect => connect, 12;
    __cap_pn_receive => receive_connection, 12;
    __cap_pn_disconnect => disconnect, 4;
    __cap_pn_peer => connected_to, 8;
    __cap_pn_type => connection_type, 8;
    __cap_pn_info => pin_info, 8;
    __cap_pn_dir => direction, 8;
    __cap_pn_id => pin_id, 8;
    __cap_pn_accept => query_accept, 8;
    __cap_pn_types => enum_types, 8;
    __cap_pn_eos => end_of_stream, 4;
    __cap_pn_flush => flush::<true>, 4;
    __cap_pn_flushed => flush::<false>, 4;
    __cap_pn_segment => new_segment, 28;
    __cap_mi_get => get_allocator, 8;
    __cap_mi_set => notify_allocator, 12;
    __cap_mi_receive => receive, 8;
    __cap_mi_many => receive_many, 16;
    __cap_mi_block => can_block, 4;
    __cap_bf_class => class_id, 8;
    __cap_bf_stop => stop, 4;
    __cap_bf_pause => pause, 4;
    __cap_bf_run => run, 12;
    __cap_bf_state => get_state, 12;
    __cap_bf_set_clock => set_clock, 8;
    __cap_bf_clock => get_clock, 8;
    __cap_bf_pins => enum_pins, 8;
    __cap_bf_find => find_pin, 12;
    __cap_bf_info => filter_info, 8;
    __cap_bf_join => join_graph, 12;
    __cap_sg_one => sg_one_shot, 8;
    __cap_sg_set_type => sg_set_type, 8;
    __cap_sg_type => sg_type, 8;
    __cap_sg_keep => sg_keep, 8;
    __cap_sg_buffer => sg_buffer, 12;
    __cap_sg_callback => sg_callback, 12;
}

const PIN: Def = Def {
    iids: &[IID_PIN],
    vtbl: &[
        __cap_query,
        __cap_addref,
        __cap_release,
        __cap_pn_connect,
        __cap_pn_receive,
        __cap_pn_disconnect,
        __cap_pn_peer,
        __cap_pn_type,
        __cap_pn_info,
        __cap_pn_dir,
        __cap_pn_id,
        __cap_pn_accept,
        __cap_pn_types,
        __cap_none2,
        __cap_pn_eos,
        __cap_pn_flush,
        __cap_pn_flushed,
        __cap_pn_segment,
    ],
};

static PIN_OUT: &[Def] = &[PIN];
static PIN_CAMERA: &[Def] = &[PIN, capture::STREAM_CONFIG, capture::PIN_PROPERTIES];
static PIN_IN: &[Def] = &[
    PIN,
    Def {
        iids: &[IID_MEMINPUT],
        vtbl: &[__cap_query, __cap_addref, __cap_release, __cap_mi_get, __cap_mi_set, __cap_none1, __cap_mi_receive, __cap_mi_many, __cap_mi_block],
    },
];

const FILTER: Def = Def {
    iids: &[IID_FILTER, IID_MEDIAFILTER, IID_IPERSIST],
    vtbl: &[
        __cap_query,
        __cap_addref,
        __cap_release,
        __cap_bf_class,
        __cap_bf_stop,
        __cap_bf_pause,
        __cap_bf_run,
        __cap_bf_state,
        __cap_bf_set_clock,
        __cap_bf_clock,
        __cap_bf_pins,
        __cap_bf_find,
        __cap_bf_info,
        __cap_bf_join,
        __cap_none1,
    ],
};

static PLAIN: &[Def] = &[FILTER];
static CAPTURE: &[Def] = &[FILTER, capture::PROC_AMP, capture::CAMERA_CONTROL];
static GRABBER: &[Def] = &[
    FILTER,
    Def {
        iids: &[IID_GRABBER],
        vtbl: &[
            __cap_query,
            __cap_addref,
            __cap_release,
            __cap_sg_one,
            __cap_sg_set_type,
            __cap_sg_type,
            __cap_sg_keep,
            __cap_sg_buffer,
            __cap_none1,
            __cap_sg_callback,
        ],
    },
];
static RENDERER: &[Def] = &[FILTER, render::VIDEO_WINDOW, render::BASIC_VIDEO];
