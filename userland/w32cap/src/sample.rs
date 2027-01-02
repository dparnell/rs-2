//! Memory for samples: IMemAllocator, IMediaSample.

use alloc::vec::Vec;
use core::sync::atomic::{AtomicU32, Ordering::*};

use crate::com::*;
use crate::sys::*;
use crate::types::Mt;

const IID_ALLOCATOR: Guid = am(0x9c);
const IID_SAMPLE: Guid = am(0x9a);

/// The interfaces numbered 56A868xx-0AD4-11CE-B03A-0020AF0BA770.
pub const fn am(n: u32) -> Guid {
    guid(0x56a8_6800 + n, 0x0ad4, 0x11ce, [0xb0, 0x3a, 0, 0x20, 0xaf, 0x0b, 0xa7, 0x70])
}

const NOT_COMMITTED: u32 = 0x8004_0211;
const ALREADY_COMMITTED: u32 = 0x8004_020f;
const BADALIGN: u32 = 0x8004_020e;
const SIZENOTSET: u32 = 0x8004_0212;
const TIMEOUT: u32 = 0x8004_022e;
const BUFFER_OVERFLOW: u32 = 0x8004_020d;
const SAMPLE_TIME_NOT_SET: u32 = 0x8004_0249;
const MEDIA_TIME_NOT_SET: u32 = 0x8004_0251;

/// ALLOCATOR_PROPERTIES.
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct Props {
    pub count: i32,
    pub size: i32,
    pub align: i32,
    pub prefix: i32,
}

struct Pool {
    props: Props,
    committed: bool,
    /// Counts the commits: a sample of an earlier one is not used again.
    round: u32,
    free: Vec<usize>,
}

pub struct Allocator {
    pool: Lock<Pool>,
    back: Event,
}

impl Drop for Allocator {
    fn drop(&mut self) {
        self.pool.with(drop_free);
    }
}

fn drop_free(p: &mut Pool) {
    for s in p.free.drain(..) {
        unsafe { free::<Sample>(s as *const Head) };
    }
}

pub fn new_allocator() -> Ref {
    let none = Props { align: 1, ..Props::default() };
    make("MemoryAllocator", ALLOCATOR, Allocator { pool: Lock::new(Pool { props: none, committed: false, round: 0, free: Vec::new() }), back: Event::new() }).take()
}

unsafe extern "C" fn set_properties(p: usize, want: *const Props, got: *mut Props) -> u32 {
    if want.is_null() || got.is_null() {
        return E_POINTER;
    }
    let mut w = unsafe { want.read_unaligned() };
    if w.align <= 0 || w.align & (w.align - 1) != 0 || w.prefix < 0 || w.size < 0 {
        return BADALIGN;
    }
    w.count = w.count.max(1);
    this::<Allocator>(p).pool.with(|s| {
        if s.committed {
            return ALREADY_COMMITTED;
        }
        s.props = w;
        put(got, w);
        S_OK
    })
}

unsafe extern "C" fn get_properties(p: usize, got: *mut Props) -> u32 {
    put(got, this::<Allocator>(p).pool.with(|s| s.props));
    S_OK
}

unsafe extern "C" fn commit(p: usize) -> u32 {
    let a = this::<Allocator>(p);
    a.pool.with(|s| {
        if s.committed {
            return S_OK;
        }
        if s.props.size == 0 || s.props.count == 0 {
            return SIZENOTSET;
        }
        drop_free(s);
        s.round += 1;
        for _ in 0..s.props.count {
            match new_sample(p, s.round, &s.props) {
                Some(m) => s.free.push(m),
                None => {
                    drop_free(s);
                    return E_OUTOFMEMORY;
                }
            }
        }
        s.committed = true;
        S_OK
    })
}

unsafe extern "C" fn decommit(p: usize) -> u32 {
    let a = this::<Allocator>(p);
    a.pool.with(|s| {
        s.committed = false;
        drop_free(s);
    });
    a.back.post();
    S_OK
}

unsafe extern "C" fn get_buffer(p: usize, o: *mut usize, _start: usize, _end: usize, flags: u32) -> u32 {
    if o.is_null() {
        return E_POINTER;
    }
    put(o, 0);
    let a = this::<Allocator>(p);
    loop {
        let got = a.pool.with(|s| if s.committed { Ok(s.free.pop()) } else { Err(NOT_COMMITTED) });
        match got {
            Err(e) => return e,
            Ok(Some(s)) => {
                let s = unsafe { &*(s as *const Com<Sample>) };
                s.st.with(|t| *t = State::default());
                // It holds the allocator while it is out.
                core::mem::forget(a.me());
                revive(&s.head);
                put(o, s.face(0));
                return S_OK;
            }
            // AM_GBF_NOWAIT.
            Ok(None) if flags & 4 != 0 => return TIMEOUT,
            // (Another may take the one the post was for: look again soon.)
            Ok(None) => _ = a.back.wait(50),
        }
    }
}

unsafe extern "C" fn release_buffer(_p: usize, _s: usize) -> u32 {
    S_OK
}

// ---- Samples ----

#[derive(Default)]
struct State {
    used: Option<i32>,
    time: Option<(i64, i64)>,
    media: Option<(i64, i64)>,
    mt: Option<Mt>,
    /// Sync point, preroll, discontinuity.
    flags: [bool; 3],
}

pub struct Sample {
    owner: usize,
    round: u32,
    _mem: Vec<u8>,
    at: usize,
    size: i32,
    st: Lock<State>,
}

fn new_sample(owner: usize, round: u32, p: &Props) -> Option<usize> {
    let (align, prefix) = ((p.align as usize).max(16), p.prefix as usize);
    let mut mem = Vec::new();
    let n = (p.size as usize).checked_add(prefix + align)?;
    mem.try_reserve_exact(n).ok()?;
    mem.resize(n, 0u8);
    let at = (mem.as_ptr() as usize + prefix).next_multiple_of(align);
    let s = make_with("MediaSample", SAMPLE, core::ptr::null(), sample_back, Sample { owner, round, _mem: mem, at, size: p.size, st: Lock::new(State::default()) });
    Some(s as *const Com<Sample> as usize)
}

/// The last reference is gone: the sample goes back to its allocator.
unsafe fn sample_back(h: *const Head) {
    let s = unsafe { &*(h as *const Com<Sample>) };
    let owner = Ref::take(s.owner);
    let a = this::<Allocator>(s.owner);
    let kept = a.pool.with(|p| {
        let again = p.committed && p.round == s.round;
        if again {
            p.free.push(h as usize);
        }
        again
    });
    if !kept {
        unsafe { free::<Sample>(h) };
    }
    a.back.post();
    drop(owner);
}

unsafe extern "C" fn get_pointer(p: usize, o: *mut usize) -> u32 {
    put(o, this::<Sample>(p).at);
    S_OK
}

unsafe extern "C" fn get_size(p: usize) -> u32 {
    this::<Sample>(p).size as u32
}

fn times(got: Option<(i64, i64)>, a: *mut i64, b: *mut i64, unset: u32) -> u32 {
    let Some(t) = got else { return unset };
    put(a, t.0);
    put(b, t.1);
    S_OK
}

fn times_at(a: *const i64, b: *const i64) -> Option<(i64, i64)> {
    (!a.is_null()).then(|| unsafe {
        let s = a.read_unaligned();
        (s, if b.is_null() { s + 1 } else { b.read_unaligned() })
    })
}

unsafe extern "C" fn get_time(p: usize, a: *mut i64, b: *mut i64) -> u32 {
    times(this::<Sample>(p).st.with(|s| s.time), a, b, SAMPLE_TIME_NOT_SET)
}

unsafe extern "C" fn set_time(p: usize, a: *const i64, b: *const i64) -> u32 {
    this::<Sample>(p).st.with(|s| s.time = times_at(a, b));
    S_OK
}

unsafe extern "C" fn get_media_time(p: usize, a: *mut i64, b: *mut i64) -> u32 {
    times(this::<Sample>(p).st.with(|s| s.media), a, b, MEDIA_TIME_NOT_SET)
}

unsafe extern "C" fn set_media_time(p: usize, a: *const i64, b: *const i64) -> u32 {
    this::<Sample>(p).st.with(|s| s.media = times_at(a, b));
    S_OK
}

unsafe extern "C" fn flag<const I: usize>(p: usize) -> u32 {
    if this::<Sample>(p).st.with(|s| s.flags[I]) { S_OK } else { S_FALSE }
}

unsafe extern "C" fn set_flag<const I: usize>(p: usize, on: i32) -> u32 {
    this::<Sample>(p).st.with(|s| s.flags[I] = on != 0);
    S_OK
}

unsafe extern "C" fn get_used(p: usize) -> u32 {
    let s = this::<Sample>(p);
    s.st.with(|t| t.used).unwrap_or(s.size) as u32
}

unsafe extern "C" fn set_used(p: usize, n: i32) -> u32 {
    let s = this::<Sample>(p);
    if n < 0 || n > s.size {
        return BUFFER_OVERFLOW;
    }
    s.st.with(|t| t.used = Some(n));
    S_OK
}

unsafe extern "C" fn get_type(p: usize, o: *mut usize) -> u32 {
    let mt = this::<Sample>(p).st.with(|s| s.mt.clone());
    put(o, mt.as_ref().map_or(0, |m| m.give()));
    if mt.is_some() { S_OK } else { S_FALSE }
}

unsafe extern "C" fn set_type(p: usize, mt: usize) -> u32 {
    let mt = Mt::read(mt);
    let old = this::<Sample>(p).st.with(|s| core::mem::replace(&mut s.mt, mt));
    drop(old);
    S_OK
}

com_thunks! {
    __cap_al_set => set_properties, 12;
    __cap_al_get => get_properties, 8;
    __cap_al_commit => commit, 4;
    __cap_al_decommit => decommit, 4;
    __cap_al_buffer => get_buffer, 20;
    __cap_al_back => release_buffer, 8;
    __cap_sm_pointer => get_pointer, 8;
    __cap_sm_size => get_size, 4;
    __cap_sm_time => get_time, 12;
    __cap_sm_set_time => set_time, 12;
    __cap_sm_sync => flag::<0>, 4;
    __cap_sm_set_sync => set_flag::<0>, 8;
    __cap_sm_preroll => flag::<1>, 4;
    __cap_sm_set_preroll => set_flag::<1>, 8;
    __cap_sm_used => get_used, 4;
    __cap_sm_set_used => set_used, 8;
    __cap_sm_type => get_type, 8;
    __cap_sm_set_type => set_type, 8;
    __cap_sm_gap => flag::<2>, 4;
    __cap_sm_set_gap => set_flag::<2>, 8;
    __cap_sm_media => get_media_time, 12;
    __cap_sm_set_media => set_media_time, 12;
}

static ALLOCATOR: &[Def] = &[Def {
    iids: &[IID_ALLOCATOR],
    vtbl: &[__cap_query, __cap_addref, __cap_release, __cap_al_set, __cap_al_get, __cap_al_commit, __cap_al_decommit, __cap_al_buffer, __cap_al_back],
}];

static SAMPLE: &[Def] = &[Def {
    iids: &[IID_SAMPLE],
    vtbl: &[
        __cap_query,
        __cap_addref,
        __cap_release,
        __cap_sm_pointer,
        __cap_sm_size,
        __cap_sm_time,
        __cap_sm_set_time,
        __cap_sm_sync,
        __cap_sm_set_sync,
        __cap_sm_preroll,
        __cap_sm_set_preroll,
        __cap_sm_used,
        __cap_sm_set_used,
        __cap_sm_type,
        __cap_sm_set_type,
        __cap_sm_gap,
        __cap_sm_set_gap,
        __cap_sm_media,
        __cap_sm_set_media,
    ],
}];

// ---- Samples of whoever's ----

/// A buffer of an allocator.
pub fn buffer(allocator: &Ref) -> Result<Ref, u32> {
    let mut s = 0;
    let r = call(allocator.get(), 7, &[addr(&mut s), 0, 0, 0]);
    if failed(r) { Err(r) } else { Ref::take(s).ok_or(E_FAIL) }
}

/// A sample's bytes.
pub fn data<'a>(s: usize) -> &'a [u8] {
    let mut p = 0usize;
    call(s, 3, &[addr(&mut p)]);
    bytes(p, call(s, 11, &[]) as usize)
}

/// Put bytes into a sample; false if they do not fit.
pub fn fill(s: usize, d: &[u8]) -> bool {
    let mut p = 0usize;
    call(s, 3, &[addr(&mut p)]);
    if p == 0 || (call(s, 4, &[]) as usize) < d.len() {
        return false;
    }
    put_bytes(p, d);
    call(s, 12, &[d.len()]);
    true
}

pub fn time_of(s: usize) -> Option<(i64, i64)> {
    let mut t = (0i64, 0i64);
    (!failed(call(s, 5, &[addr(&mut t.0), addr(&mut t.1)]))).then_some(t)
}

pub fn stamp(s: usize, t: Option<(i64, i64)>) {
    match t {
        Some(mut t) => call(s, 6, &[addr(&mut t.0), addr(&mut t.1)]),
        None => call(s, 6, &[0, 0]),
    };
    call(s, 8, &[1]);
}

/// Counts what was let go, for a trace.
pub static DROPPED: AtomicU32 = AtomicU32::new(0);

pub fn dropped() {
    let n = DROPPED.fetch_add(1, Relaxed);
    crate::log!("picture {n} dropped");
}
