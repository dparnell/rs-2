//! OLE 2's helpers for in-place objects (ActiveX controls and their
//! containers: Delphi's AxCtrls and OleCtrls use them): streams and
//! lock bytes on HGLOBALs, the OLE and data advise holders, a class's
//! verbs, user type and misc status from the registry, OleDraw, OleRun
//! and friends over IRunnableObject, menu descriptors, IsAccelerator,
//! ReleaseStgMedium, and passing an interface to another thread in a
//! stream (in-process, so the pointer itself).

use alloc::{boxed::Box, vec::Vec};

use crate::com::{guid_string, CoTaskMemAlloc, CoTaskMemFree, Guid, IID_IUNKNOWN};
use crate::typeinfo::Vtbl;
use crate::{at, call_method, handle, thunk, PTR, E_INVALIDARG, E_NOINTERFACE, E_NOTIMPL, E_OUTOFMEMORY, E_POINTER, S_FALSE, S_OK};

pub const IID_ISEQUENTIALSTREAM: Guid =
    Guid { d1: 0x0c73_3a30, d2: 0x2a1c, d3: 0x11ce, d4: [0xad, 0xe5, 0x00, 0xaa, 0x00, 0x44, 0x77, 0x3d] };
pub const IID_ISTREAM: Guid = Guid::ole(0x0000_000c);
pub const IID_ILOCKBYTES: Guid = Guid::ole(0x0000_000a);
pub const IID_IOLEADVISEHOLDER: Guid = Guid::ole(0x0000_0111);
pub const IID_IDATAADVISEHOLDER: Guid = Guid::ole(0x0000_0110);
pub const IID_IENUMOLEVERB: Guid = Guid::ole(0x0000_0104);
pub const IID_IVIEWOBJECT: Guid = Guid::ole(0x0000_010d);
pub const IID_IRUNNABLEOBJECT: Guid = Guid::ole(0x0000_0126);

const STG_E_INVALIDFUNCTION: u32 = 0x8003_0001;
const STG_E_INVALIDPOINTER: u32 = 0x8003_0009;
const STG_E_MEDIUMFULL: u32 = 0x8003_0070;
const OLE_E_NOCONNECTION: u32 = 0x8004_0004;
const OLEOBJ_E_NOVERBS: u32 = 0x8004_0180;
const REGDB_E_CLASSNOTREG: u32 = 0x8004_0154;
const REGDB_E_READREGDB: u32 = 0x8004_0150;

unsafe extern "stdcall" {
    #[link_name = "W32KERN.GlobalAlloc"]
    fn GlobalAlloc(flags: u32, n: usize) -> usize;
    #[link_name = "W32KERN.GlobalReAlloc"]
    fn GlobalReAlloc(h: usize, n: usize, flags: u32) -> usize;
    #[link_name = "W32KERN.GlobalLock"]
    fn GlobalLock(h: usize) -> usize;
    #[link_name = "W32KERN.GlobalUnlock"]
    fn GlobalUnlock(h: usize) -> i32;
    #[link_name = "W32KERN.GlobalSize"]
    fn GlobalSize(h: usize) -> usize;
    #[link_name = "W32KERN.GlobalFree"]
    fn GlobalFree(h: usize) -> usize;
    #[link_name = "W32KERN.LoadLibraryA"]
    fn LoadLibraryA(name: *const u8) -> usize;
    #[link_name = "W32KERN.GetProcAddress"]
    fn GetProcAddress(h: usize, name: *const u8) -> usize;
}

const GMEM_MOVEABLE_ZERO: u32 = 0x42;

extern "stdcall" fn add_ref_n(this: *mut u32) -> u32 {
    // Every object here keeps its count right after its vtable.
    unsafe {
        let refs = this.add(PTR / 4);
        *refs += 1;
        *refs
    }
}

unsafe fn out(p: *mut usize, v: usize) -> u32 {
    if p.is_null() {
        return E_POINTER;
    }
    unsafe { *p = v };
    S_OK
}

/// The object's `iid` interface (a reference), if it has one.
fn query(obj: usize, iid: &Guid) -> Option<usize> {
    let p = unsafe { crate::query(obj, iid) };
    (p != 0).then_some(p)
}

/// FORMATETC. (cfFormat is 16 bits: what programs leave in the two bytes
/// after it is masked off where one is read.)
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct Format {
    pub cf: u32,
    pub ptd: usize,
    pub aspect: u32,
    pub lindex: u32,
    pub tymed: u32,
}

impl Format {
    /// Of the whole object (lindex -1), for no device.
    pub const fn new(cf: u32, aspect: u32, tymed: u32) -> Format {
        Format { cf, ptd: 0, aspect, lindex: u32::MAX, tymed }
    }

    pub fn ptr(&self) -> usize {
        self as *const Format as usize
    }
}

/// STGMEDIUM.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct Medium {
    pub tymed: u32,
    /// The handle, name or interface.
    pub h: usize,
    pub unk: usize,
}

impl Medium {
    pub const NONE: Medium = Medium { tymed: 0, h: 0, unk: 0 };

    pub fn ptr(&mut self) -> usize {
        self as *mut Medium as usize
    }
}

// ---- A memory block on an HGLOBAL, shared by its streams ----

struct Mem {
    h: usize,
    size: u32,
    /// Free the HGLOBAL with the last reference.
    free: bool,
    refs: u32,
}

impl Mem {
    fn ensure(&mut self, n: u32) -> bool {
        if n as u64 <= unsafe { GlobalSize(self.h) } as u64 {
            return true;
        }
        // Exactly: callers read the stream's size from the HGLOBAL's
        // (GlobalSize), as Wine's keeps them equal.
        let nh = unsafe { GlobalReAlloc(self.h, n as usize, GMEM_MOVEABLE_ZERO) };
        if nh == 0 {
            return false;
        }
        self.h = nh;
        true
    }

    fn set_size(&mut self, n: u32) -> bool {
        if !self.ensure(n) {
            return false;
        }
        self.size = n;
        true
    }

    fn read(&self, at: u32, dst: *mut u8, n: u32) -> u32 {
        if at >= self.size {
            return 0;
        }
        let n = n.min(self.size - at);
        unsafe {
            let p = GlobalLock(self.h) as *const u8;
            core::ptr::copy_nonoverlapping(p.add(at as usize), dst, n as usize);
            GlobalUnlock(self.h);
        }
        n
    }

    fn write(&mut self, at: u32, src: *const u8, n: u32) -> bool {
        let Some(end) = at.checked_add(n) else { return false };
        if !self.ensure(end) {
            return false;
        }
        unsafe {
            let p = GlobalLock(self.h) as *mut u8;
            core::ptr::copy_nonoverlapping(src, p.add(at as usize), n as usize);
            GlobalUnlock(self.h);
        }
        self.size = self.size.max(end);
        true
    }
}

fn new_mem(h: usize, free: bool) -> Option<*mut Mem> {
    let (h, size) = if h == 0 {
        let h = unsafe { GlobalAlloc(GMEM_MOVEABLE_ZERO, 0) };
        (h, 0)
    } else {
        (h, unsafe { GlobalSize(h) } as u32)
    };
    (h != 0).then(|| Box::into_raw(Box::new(Mem { h, size, free, refs: 1 })))
}

fn drop_mem(m: *mut Mem) {
    unsafe {
        (*m).refs -= 1;
        if (*m).refs == 0 {
            if (*m).free {
                GlobalFree((*m).h);
            }
            drop(Box::from_raw(m));
        }
    }
}

/// STATSTG for a stream or lock bytes of `size` bytes.
unsafe fn stat(p: *mut u8, ty: u32, size: u32) -> u32 {
    if p.is_null() {
        return STG_E_INVALIDPOINTER;
    }
    unsafe {
        core::ptr::write_bytes(p, 0, at(72, 80));
        (p.add(PTR) as *mut u32).write_unaligned(ty);
        (p.add(2 * PTR) as *mut u32).write_unaligned(size);
    }
    S_OK
}

// ---- IStream on an HGLOBAL (CreateStreamOnHGlobal) ----

#[repr(C)]
struct HStream {
    vtbl: *const usize,
    refs: u32,
    mem: *mut Mem,
    pos: u32,
}

impl HStream {
    fn mem(&self) -> &mut Mem {
        unsafe { &mut *self.mem }
    }
}

fn new_stream(mem: *mut Mem, pos: u32) -> usize {
    Box::into_raw(Box::new(HStream { vtbl: STREAM_VTBL.ptr(), refs: 1, mem, pos })) as usize
}

unsafe extern "stdcall" fn st_query(this: *mut HStream, iid: *const Guid, o: *mut usize) -> u32 {
    if o.is_null() || iid.is_null() {
        return E_POINTER;
    }
    let g = unsafe { &*iid };
    if *g == IID_IUNKNOWN || *g == IID_ISTREAM || *g == IID_ISEQUENTIALSTREAM {
        unsafe { (*this).refs += 1 };
        unsafe { out(o, this as usize) }
    } else {
        unsafe { *o = 0 };
        E_NOINTERFACE
    }
}

unsafe extern "stdcall" fn st_release(this: *mut HStream) -> u32 {
    unsafe {
        (*this).refs -= 1;
        let n = (*this).refs;
        if n == 0 {
            drop_mem((*this).mem);
            drop(Box::from_raw(this));
        }
        n
    }
}

unsafe extern "stdcall" fn st_read(this: &mut HStream, buf: *mut u8, n: u32, got: *mut u32) -> u32 {
    if buf.is_null() && n != 0 {
        return STG_E_INVALIDPOINTER;
    }
    let k = this.mem().read(this.pos, buf, n);
    this.pos += k;
    if !got.is_null() {
        unsafe { *got = k };
    }
    S_OK
}

unsafe extern "stdcall" fn st_write(this: &mut HStream, buf: *const u8, n: u32, done: *mut u32) -> u32 {
    if buf.is_null() && n != 0 {
        return STG_E_INVALIDPOINTER;
    }
    let pos = this.pos;
    if crate::tracing() {
        crate::trace(format_args!("IStream(HGLOBAL)::Write {n} at {pos}"));
    }
    if !this.mem().write(pos, buf, n) {
        return STG_E_MEDIUMFULL;
    }
    this.pos += n;
    if !done.is_null() {
        unsafe { *done = n };
    }
    S_OK
}

/// IStream::Seek: a LARGE_INTEGER by value is two words of the 32-bit
/// stack and one register of Win64.
pub unsafe fn seek(stm: usize, to: i64, from: u32, new: usize) -> u32 {
    unsafe { crate::invoke::u64_call(stm, 5, to as u64, &[from as usize, new]) }
}

unsafe extern "stdcall" fn st_seek(this: &mut HStream, by: u64, origin: u32, newpos: *mut u64) -> u32 {
    let base = match origin {
        0 => 0i64,
        1 => this.pos as i64,
        2 => this.mem().size as i64,
        _ => return STG_E_INVALIDFUNCTION,
    };
    let p = base + by as i64;
    if !(0..=u32::MAX as i64).contains(&p) {
        return STG_E_INVALIDFUNCTION;
    }
    this.pos = p as u32;
    if !newpos.is_null() {
        unsafe { newpos.write_unaligned(p as u64) };
    }
    S_OK
}

unsafe extern "stdcall" fn st_set_size(this: &mut HStream, size: u64) -> u32 {
    if size > u32::MAX as u64 || !this.mem().set_size(size as u32) {
        return STG_E_MEDIUMFULL;
    }
    S_OK
}

unsafe extern "stdcall" fn st_copy_to(this: &mut HStream, dst: usize, want: u64, rd: *mut u64, wr: *mut u64) -> u32 {
    let n = (want.min(u32::MAX as u64) as u32).min(this.mem().size.saturating_sub(this.pos));
    let mut buf = alloc::vec![0u8; n as usize];
    let k = this.mem().read(this.pos, buf.as_mut_ptr(), n);
    this.pos += k;
    let mut done = 0u32;
    let r = unsafe { call_method(dst, 4, &[buf.as_ptr() as usize, k as usize, &mut done as *mut u32 as usize]) };
    unsafe {
        if !rd.is_null() {
            rd.write_unaligned(k as u64);
        }
        if !wr.is_null() {
            wr.write_unaligned(done as u64);
        }
    }
    r
}

extern "stdcall" fn st_commit(_this: usize, _f: u32) -> u32 {
    S_OK
}

extern "stdcall" fn st_revert(_this: usize) -> u32 {
    S_OK
}

extern "stdcall" fn st_lock(_this: usize, _at: u64, _n: u64, _t: u32) -> u32 {
    STG_E_INVALIDFUNCTION
}

unsafe extern "stdcall" fn st_stat(this: &mut HStream, p: *mut u8, _flag: u32) -> u32 {
    if crate::tracing() {
        crate::trace(format_args!("IStream(HGLOBAL)::Stat: {} bytes", this.mem().size));
    }
    unsafe { stat(p, 2, this.mem().size) }
}

unsafe extern "stdcall" fn st_clone(this: &mut HStream, o: *mut usize) -> u32 {
    this.mem().refs += 1;
    unsafe { out(o, new_stream(this.mem, this.pos)) }
}

thunk!(__st_query, st_query, 3);
thunk!(__st_addref, add_ref_n, 1);
thunk!(__st_release, st_release, 1);
thunk!(__st_read, st_read, 4);
thunk!(__st_write, st_write, 4);
thunk!(__st_seek, st_seek, 5);
thunk!(__st_set_size, st_set_size, 3);
thunk!(__st_copy_to, st_copy_to, 6);
thunk!(__st_commit, st_commit, 2);
thunk!(__st_revert, st_revert, 1);
thunk!(__st_lock, st_lock, 6);
thunk!(__st_stat, st_stat, 3);
thunk!(__st_clone, st_clone, 2);

static STREAM_VTBL: Vtbl<14> = Vtbl([
    __st_query,
    __st_addref,
    __st_release,
    __st_read,
    __st_write,
    __st_seek,
    __st_set_size,
    __st_copy_to,
    __st_commit,
    __st_revert,
    __st_lock,
    __st_lock,
    __st_stat,
    __st_clone,
]);

/// CreateStreamOnHGlobal: a stream on `h` (a new one when 0); the
/// HGLOBAL is freed with the stream's last reference if `delete`.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CreateStreamOnHGlobal(h: usize, delete: i32, o: *mut usize) -> u32 {
    if o.is_null() {
        return E_INVALIDARG;
    }
    if crate::tracing() {
        crate::trace(format_args!("CreateStreamOnHGlobal {h:#x} ({} bytes)", if h == 0 { 0 } else { unsafe { GlobalSize(h) } }));
    }
    match new_mem(h, delete != 0) {
        Some(m) => unsafe { out(o, new_stream(m, 0)) },
        None => E_OUTOFMEMORY,
    }
}

/// GetHGlobalFromStream: the HGLOBAL of CreateStreamOnHGlobal's stream.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetHGlobalFromStream(s: usize, o: *mut usize) -> u32 {
    if s == 0 || unsafe { *(s as *const *const usize) } != STREAM_VTBL.ptr() {
        return E_INVALIDARG;
    }
    let m = unsafe { &*(*(s as *const HStream)).mem };
    if crate::tracing() {
        crate::trace(format_args!("GetHGlobalFromStream: {} bytes, GlobalSize {}", m.size, unsafe { GlobalSize(m.h) }));
    }
    unsafe { out(o, m.h) }
}

// ---- ILockBytes on an HGLOBAL ----

#[repr(C)]
struct HBytes {
    vtbl: *const usize,
    refs: u32,
    mem: *mut Mem,
}

unsafe extern "stdcall" fn lb_query(this: *mut HBytes, iid: *const Guid, o: *mut usize) -> u32 {
    if o.is_null() || iid.is_null() {
        return E_POINTER;
    }
    let g = unsafe { &*iid };
    if *g == IID_IUNKNOWN || *g == IID_ILOCKBYTES {
        unsafe { (*this).refs += 1 };
        unsafe { out(o, this as usize) }
    } else {
        unsafe { *o = 0 };
        E_NOINTERFACE
    }
}

unsafe extern "stdcall" fn lb_release(this: *mut HBytes) -> u32 {
    unsafe {
        (*this).refs -= 1;
        let n = (*this).refs;
        if n == 0 {
            drop_mem((*this).mem);
            drop(Box::from_raw(this));
        }
        n
    }
}

unsafe extern "stdcall" fn lb_read_at(this: &mut HBytes, at: u64, buf: *mut u8, n: u32, got: *mut u32) -> u32 {
    let k = if at > u32::MAX as u64 { 0 } else { unsafe { (*this.mem).read(at as u32, buf, n) } };
    if !got.is_null() {
        unsafe { *got = k };
    }
    S_OK
}

unsafe extern "stdcall" fn lb_write_at(this: &mut HBytes, at: u64, buf: *const u8, n: u32, done: *mut u32) -> u32 {
    if at > u32::MAX as u64 || !unsafe { (*this.mem).write(at as u32, buf, n) } {
        return STG_E_MEDIUMFULL;
    }
    if !done.is_null() {
        unsafe { *done = n };
    }
    S_OK
}

extern "stdcall" fn lb_flush(_this: usize) -> u32 {
    S_OK
}

unsafe extern "stdcall" fn lb_set_size(this: &mut HBytes, size: u64) -> u32 {
    if size > u32::MAX as u64 || !unsafe { (*this.mem).set_size(size as u32) } {
        return STG_E_MEDIUMFULL;
    }
    S_OK
}

unsafe extern "stdcall" fn lb_stat(this: &mut HBytes, p: *mut u8, _flag: u32) -> u32 {
    unsafe { stat(p, 3, (*this.mem).size) }
}

thunk!(__lb_query, lb_query, 3);
thunk!(__lb_addref, add_ref_n, 1);
thunk!(__lb_release, lb_release, 1);
thunk!(__lb_read_at, lb_read_at, 6);
thunk!(__lb_write_at, lb_write_at, 6);
thunk!(__lb_flush, lb_flush, 1);
thunk!(__lb_set_size, lb_set_size, 3);
thunk!(__lb_lock, st_lock, 6);
thunk!(__lb_stat, lb_stat, 3);

static LOCKBYTES_VTBL: Vtbl<10> =
    Vtbl([__lb_query, __lb_addref, __lb_release, __lb_read_at, __lb_write_at, __lb_flush, __lb_set_size, __lb_lock, __lb_lock, __lb_stat]);

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CreateILockBytesOnHGlobal(h: usize, delete: i32, o: *mut usize) -> u32 {
    if o.is_null() {
        return E_INVALIDARG;
    }
    match new_mem(h, delete != 0) {
        Some(mem) => unsafe { out(o, Box::into_raw(Box::new(HBytes { vtbl: LOCKBYTES_VTBL.ptr(), refs: 1, mem })) as usize) },
        None => E_OUTOFMEMORY,
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetHGlobalFromILockBytes(b: usize, o: *mut usize) -> u32 {
    if b == 0 || unsafe { *(b as *const *const usize) } != LOCKBYTES_VTBL.ptr() {
        return E_INVALIDARG;
    }
    unsafe { out(o, (*(*(b as *const HBytes)).mem).h) }
}

// ---- Advise holders ----

#[repr(C)]
struct Holder {
    vtbl: *const usize,
    refs: u32,
    /// (connection, sink, the data object's FORMATETC and ADVF).
    sinks: Vec<(u32, usize, Format, u32)>,
    next: u32,
}

fn new_holder(vtbl: *const usize) -> usize {
    Box::into_raw(Box::new(Holder { vtbl, refs: 1, sinks: Vec::new(), next: 1 })) as usize
}

unsafe fn holder_query(this: *mut Holder, iid: *const Guid, o: *mut usize, own: &Guid) -> u32 {
    if o.is_null() || iid.is_null() {
        return E_POINTER;
    }
    let g = unsafe { &*iid };
    if *g == IID_IUNKNOWN || g == own {
        unsafe { (*this).refs += 1 };
        unsafe { out(o, this as usize) }
    } else {
        unsafe { *o = 0 };
        E_NOINTERFACE
    }
}

unsafe extern "stdcall" fn ah_query(this: *mut Holder, iid: *const Guid, o: *mut usize) -> u32 {
    unsafe { holder_query(this, iid, o, &IID_IOLEADVISEHOLDER) }
}

unsafe extern "stdcall" fn dh_query(this: *mut Holder, iid: *const Guid, o: *mut usize) -> u32 {
    unsafe { holder_query(this, iid, o, &IID_IDATAADVISEHOLDER) }
}

unsafe extern "stdcall" fn holder_release(this: *mut Holder) -> u32 {
    unsafe {
        (*this).refs -= 1;
        let n = (*this).refs;
        if n == 0 {
            for &(_, s, _, _) in &(*this).sinks {
                call_method(s, 2, &[]);
            }
            drop(Box::from_raw(this));
        }
        n
    }
}

fn add_sink(h: &mut Holder, sink: usize, fmt: Format, advf: u32, conn: *mut u32) -> u32 {
    if sink == 0 {
        return E_INVALIDARG;
    }
    unsafe { call_method(sink, 1, &[]) };
    let c = h.next;
    h.next += 1;
    h.sinks.push((c, sink, fmt, advf));
    if !conn.is_null() {
        unsafe { *conn = c };
    }
    S_OK
}

unsafe extern "stdcall" fn ah_advise(this: &mut Holder, sink: usize, conn: *mut u32) -> u32 {
    add_sink(this, sink, Format::default(), 0, conn)
}

unsafe extern "stdcall" fn holder_unadvise(this: &mut Holder, conn: u32) -> u32 {
    match this.sinks.iter().position(|s| s.0 == conn) {
        Some(i) => {
            let (_, s, _, _) = this.sinks.remove(i);
            unsafe { call_method(s, 2, &[]) };
            S_OK
        }
        None => OLE_E_NOCONNECTION,
    }
}

unsafe extern "stdcall" fn holder_enum(_this: usize, o: *mut usize) -> u32 {
    if !o.is_null() {
        unsafe { *o = 0 };
    }
    E_NOTIMPL
}

/// Call every sink's IAdviseSink method `slot` with `args`.
fn notify(h: &Holder, slot: usize, args: &[usize]) {
    let sinks: Vec<usize> = h.sinks.iter().map(|s| s.1).collect();
    for s in sinks {
        unsafe { call_method(s, slot, args) };
    }
}

unsafe extern "stdcall" fn ah_rename(this: &mut Holder, mk: usize) -> u32 {
    notify(this, 5, &[mk]);
    S_OK
}

unsafe extern "stdcall" fn ah_save(this: &mut Holder) -> u32 {
    notify(this, 6, &[]);
    S_OK
}

unsafe extern "stdcall" fn ah_close(this: &mut Holder) -> u32 {
    notify(this, 7, &[]);
    S_OK
}

const ADVF_NODATA: u32 = 1;
const ADVF_ONLYONCE: u32 = 4;
const ADVF_PRIMEFIRST: u32 = 2;

/// One data advise: the data (unless ADVF_NODATA) to the sink's
/// OnDataChange.
fn send_data(obj: usize, sink: usize, fmt: &Format, advf: u32) {
    let mut med = Medium::NONE;
    let got = advf & ADVF_NODATA == 0
        && obj != 0
        && unsafe { call_method(obj, 3, &[fmt.ptr(), med.ptr()]) } == S_OK;
    unsafe {
        call_method(sink, 3, &[fmt.ptr(), med.ptr()]);
        if got {
            ReleaseStgMedium(&mut med);
        }
    }
}

unsafe extern "stdcall" fn dh_advise(this: &mut Holder, obj: usize, fmt: *const Format, advf: u32, sink: usize, conn: *mut u32) -> u32 {
    if fmt.is_null() {
        return E_INVALIDARG;
    }
    let mut f = unsafe { *fmt };
    f.ptd = 0; // (no DVTARGETDEVICE kept)
    let r = add_sink(this, sink, f, advf, conn);
    if r == S_OK && advf & ADVF_PRIMEFIRST != 0 {
        send_data(obj, sink, &f, advf);
        if advf & ADVF_ONLYONCE != 0 {
            let c = this.next - 1;
            unsafe { holder_unadvise(this, c) };
        }
    }
    r
}

unsafe extern "stdcall" fn dh_send(this: &mut Holder, obj: usize, _res: u32, advf: u32) -> u32 {
    let list: Vec<(u32, usize, Format, u32)> = this.sinks.clone();
    for (c, sink, f, a) in list {
        send_data(obj, sink, &f, a | (advf & ADVF_NODATA));
        if a & ADVF_ONLYONCE != 0 {
            unsafe { holder_unadvise(this, c) };
        }
    }
    S_OK
}

thunk!(__ah_query, ah_query, 3);
thunk!(__dh_query, dh_query, 3);
thunk!(__h_addref, add_ref_n, 1);
thunk!(__h_release, holder_release, 1);
thunk!(__ah_advise, ah_advise, 3);
thunk!(__h_unadvise, holder_unadvise, 2);
thunk!(__h_enum, holder_enum, 2);
thunk!(__ah_rename, ah_rename, 2);
thunk!(__ah_save, ah_save, 1);
thunk!(__ah_close, ah_close, 1);
thunk!(__dh_advise, dh_advise, 6);
thunk!(__dh_send, dh_send, 4);

static OLE_HOLDER_VTBL: Vtbl<9> =
    Vtbl([__ah_query, __h_addref, __h_release, __ah_advise, __h_unadvise, __h_enum, __ah_rename, __ah_save, __ah_close]);
static DATA_HOLDER_VTBL: Vtbl<7> = Vtbl([__dh_query, __h_addref, __h_release, __dh_advise, __h_unadvise, __h_enum, __dh_send]);

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CreateOleAdviseHolder(o: *mut usize) -> u32 {
    unsafe { out(o, new_holder(OLE_HOLDER_VTBL.ptr())) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CreateDataAdviseHolder(o: *mut usize) -> u32 {
    unsafe { out(o, new_holder(DATA_HOLDER_VTBL.ptr())) }
}

// ---- STGMEDIUM ----

/// ReleaseStgMedium: what the medium holds is freed (or its
/// pUnkForRelease released instead).
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn ReleaseStgMedium(m: *mut Medium) {
    if m.is_null() {
        return;
    }
    unsafe {
        let Medium { tymed, h, unk } = *m;
        match tymed {
            // TYMED_ISTREAM, TYMED_ISTORAGE: the interface, always.
            4 | 8 if h != 0 => {
                call_method(h, 2, &[]);
            }
            // TYMED_HGLOBAL
            1 if unk == 0 && h != 0 => {
                GlobalFree(h);
            }
            // TYMED_FILE: the name.
            2 if unk == 0 && h != 0 => CoTaskMemFree(h as *mut u8),
            // TYMED_MFPICT: METAFILEPICT's metafile, then itself.
            32 if unk == 0 && h != 0 => {
                let p = GlobalLock(h) as *const u8;
                if !p.is_null() {
                    let f = gdi_free(32);
                    if f != 0 && GlobalSize(h) >= at(16, 24) {
                        crate::invoke::call_stdcall(f, &[*(p.add(at(12, 16)) as *const usize)]);
                    }
                    GlobalUnlock(h);
                }
                GlobalFree(h);
            }
            // TYMED_GDI, TYMED_ENHMF
            16 | 64 if unk == 0 && h != 0 => {
                let f = gdi_free(tymed);
                if f != 0 {
                    crate::invoke::call_stdcall(f, &[h]);
                }
            }
            _ => {}
        }
        if unk != 0 {
            call_method(unk, 2, &[]);
        }
        *m = Medium::NONE;
    }
}

/// GDI32's function that frees a TYMED_GDI, _MFPICT or _ENHMF handle.
fn gdi_free(tymed: u32) -> usize {
    let h = unsafe { LoadLibraryA(c"GDI32.DLL".as_ptr() as *const u8) };
    if h == 0 {
        return 0;
    }
    let name = match tymed {
        16 => c"DeleteObject",
        32 => c"DeleteMetaFile",
        _ => c"DeleteEnhMetaFile",
    };
    unsafe { GetProcAddress(h, name.as_ptr() as *const u8) }
}

// ---- A class's registry entries ----

fn clsid_key(g: &Guid) -> Vec<u16> {
    let mut k: Vec<u16> = "CLSID\\".encode_utf16().collect();
    k.extend_from_slice(&guid_string(g));
    k
}

fn sub(base: &[u16], s: &str) -> Vec<u16> {
    let mut k = base.to_vec();
    k.push(b'\\' as u16);
    k.extend(s.encode_utf16());
    k
}

fn co_string(s: &[u16]) -> usize {
    let p = CoTaskMemAlloc((s.len() + 1) * 2) as *mut u16;
    if !p.is_null() {
        unsafe {
            core::ptr::copy_nonoverlapping(s.as_ptr(), p, s.len());
            *p.add(s.len()) = 0;
        }
    }
    p as usize
}

fn registered(g: &Guid) -> bool {
    crate::typelib::reg_exists(&clsid_key(g))
}

/// OleRegGetUserType: AuxUserType\<form>, else the class's own name.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn OleRegGetUserType(g: *const Guid, form: u32, o: *mut usize) -> u32 {
    if g.is_null() || o.is_null() {
        return E_INVALIDARG;
    }
    unsafe { *o = 0 };
    let k = clsid_key(unsafe { &*g });
    if !registered(unsafe { &*g }) {
        return REGDB_E_CLASSNOTREG;
    }
    let aux = sub(&sub(&k, "AuxUserType"), &alloc::format!("{form}"));
    let name = crate::typelib::reg_get(&aux, "").filter(|s| !s.is_empty()).or_else(|| crate::typelib::reg_get(&k, ""));
    match name {
        Some(s) => unsafe { out(o, co_string(&s)) },
        None => REGDB_E_READREGDB,
    }
}

/// OleRegGetMiscStatus: MiscStatus\<aspect>, else MiscStatus (0 when
/// there is none).
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn OleRegGetMiscStatus(g: *const Guid, aspect: u32, o: *mut u32) -> u32 {
    if g.is_null() || o.is_null() {
        return E_INVALIDARG;
    }
    unsafe { *o = 0 };
    if !registered(unsafe { &*g }) {
        return REGDB_E_CLASSNOTREG;
    }
    let k = sub(&clsid_key(unsafe { &*g }), "MiscStatus");
    let v = crate::typelib::reg_get(&sub(&k, &alloc::format!("{aspect}")), "").or_else(|| crate::typelib::reg_get(&k, ""));
    let n = v.map_or(0, |s| s.iter().take_while(|&&c| (b'0' as u16..=b'9' as u16).contains(&c)).fold(0u32, |n, &c| n * 10 + (c - b'0' as u16) as u32));
    unsafe { *o = n };
    S_OK
}

// ---- IEnumOLEVERB (OleRegEnumVerbs) ----

#[derive(Clone)]
struct Verb {
    id: i32,
    name: Vec<u16>,
    flags: u32,
    attrs: u32,
}

#[repr(C)]
struct VerbEnum {
    vtbl: *const usize,
    refs: u32,
    verbs: Vec<Verb>,
    at: usize,
}

fn new_verbs(verbs: Vec<Verb>, at: usize) -> usize {
    Box::into_raw(Box::new(VerbEnum { vtbl: VERBS_VTBL.ptr(), refs: 1, verbs, at })) as usize
}

unsafe extern "stdcall" fn ve_query(this: *mut VerbEnum, iid: *const Guid, o: *mut usize) -> u32 {
    if o.is_null() || iid.is_null() {
        return E_POINTER;
    }
    let g = unsafe { &*iid };
    if *g == IID_IUNKNOWN || *g == IID_IENUMOLEVERB {
        unsafe { (*this).refs += 1 };
        unsafe { out(o, this as usize) }
    } else {
        unsafe { *o = 0 };
        E_NOINTERFACE
    }
}

unsafe extern "stdcall" fn ve_release(this: *mut VerbEnum) -> u32 {
    unsafe {
        (*this).refs -= 1;
        let n = (*this).refs;
        if n == 0 {
            drop(Box::from_raw(this));
        }
        n
    }
}

unsafe extern "stdcall" fn ve_next(this: &mut VerbEnum, n: u32, dst: *mut usize, got: *mut u32) -> u32 {
    if dst.is_null() {
        return E_INVALIDARG;
    }
    let mut k = 0;
    while k < n as usize && this.at < this.verbs.len() {
        let v = &this.verbs[this.at];
        unsafe {
            // OLEVERB: the verb, its name, flags and attributes.
            let p = (dst as *mut u8).add(at(16, 24) * k);
            *(p as *mut i32) = v.id;
            *(p.add(PTR) as *mut usize) = co_string(&v.name);
            *(p.add(2 * PTR) as *mut [u32; 2]) = [v.flags, v.attrs];
        }
        k += 1;
        this.at += 1;
    }
    if !got.is_null() {
        unsafe { *got = k as u32 };
    }
    if k == n as usize { S_OK } else { S_FALSE }
}

unsafe extern "stdcall" fn ve_skip(this: &mut VerbEnum, n: u32) -> u32 {
    this.at += n as usize;
    if this.at > this.verbs.len() {
        this.at = this.verbs.len();
        S_FALSE
    } else {
        S_OK
    }
}

unsafe extern "stdcall" fn ve_reset(this: &mut VerbEnum) -> u32 {
    this.at = 0;
    S_OK
}

unsafe extern "stdcall" fn ve_clone(this: &mut VerbEnum, o: *mut usize) -> u32 {
    unsafe { out(o, new_verbs(this.verbs.clone(), this.at)) }
}

thunk!(__ve_query, ve_query, 3);
thunk!(__ve_addref, add_ref_n, 1);
thunk!(__ve_release, ve_release, 1);
thunk!(__ve_next, ve_next, 4);
thunk!(__ve_skip, ve_skip, 2);
thunk!(__ve_reset, ve_reset, 1);
thunk!(__ve_clone, ve_clone, 2);

static VERBS_VTBL: Vtbl<7> = Vtbl([__ve_query, __ve_addref, __ve_release, __ve_next, __ve_skip, __ve_reset, __ve_clone]);

fn number(s: &[u16]) -> Option<i32> {
    let (neg, d) = match s.first() {
        Some(&c) if c == b'-' as u16 => (true, &s[1..]),
        _ => (false, s),
    };
    let d: Vec<u16> = d.iter().copied().filter(|&c| c != b' ' as u16).collect();
    if d.is_empty() || !d.iter().all(|&c| (b'0' as u16..=b'9' as u16).contains(&c)) {
        return None;
    }
    let n = d.iter().fold(0i64, |n, &c| n * 10 + (c - b'0' as u16) as i64) as i32;
    Some(if neg { -n } else { n })
}

/// OleRegEnumVerbs: the class's Verb subkeys ("name,flags,attributes"),
/// by number.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn OleRegEnumVerbs(g: *const Guid, o: *mut usize) -> u32 {
    if g.is_null() || o.is_null() {
        return E_INVALIDARG;
    }
    unsafe { *o = 0 };
    if !registered(unsafe { &*g }) {
        return REGDB_E_CLASSNOTREG;
    }
    let k = sub(&clsid_key(unsafe { &*g }), "Verb");
    let mut verbs = Vec::new();
    for name in crate::typelib::reg_subkeys(&k) {
        let Some(id) = number(&name) else { continue };
        let mut key = k.clone();
        key.push(b'\\' as u16);
        key.extend_from_slice(&name);
        let Some(v) = crate::typelib::reg_get(&key, "") else { continue };
        let parts: Vec<&[u16]> = v.split(|&c| c == b',' as u16).collect();
        verbs.push(Verb {
            id,
            name: parts[0].to_vec(),
            flags: parts.get(1).and_then(|p| number(p)).unwrap_or(0) as u32,
            attrs: parts.get(2).and_then(|p| number(p)).unwrap_or(0) as u32,
        });
    }
    if verbs.is_empty() {
        return OLEOBJ_E_NOVERBS;
    }
    verbs.sort_by_key(|v| v.id);
    unsafe { out(o, new_verbs(verbs, 0)) }
}

/// OleRegEnumFormatEtc(clsid, direction, ppenum): the formats of the
/// class's DataFormats\GetSet subkeys ("format,aspect,media,direction").
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn OleRegEnumFormatEtc(g: *const Guid, dir: u32, o: *mut usize) -> u32 {
    if g.is_null() || o.is_null() || !(1..=2).contains(&dir) {
        return E_INVALIDARG;
    }
    unsafe { *o = 0 };
    if !registered(unsafe { &*g }) {
        return REGDB_E_CLASSNOTREG;
    }
    let k = sub(&clsid_key(unsafe { &*g }), "DataFormats\\GetSet");
    let mut list = Vec::new();
    for name in crate::typelib::reg_subkeys(&k) {
        let Some(id) = number(&name) else { continue };
        let mut key = k.clone();
        key.push(b'\\' as u16);
        key.extend_from_slice(&name);
        let Some(v) = crate::typelib::reg_get(&key, "") else { continue };
        let parts: Vec<&[u16]> = v.split(|&c| c == b',' as u16).collect();
        let num = |i: usize, d: i32| parts.get(i).and_then(|p| number(p)).unwrap_or(d) as u32;
        if num(3, 3) & dir == 0 {
            continue;
        }
        let cf = number(parts[0]).map(|n| n as u32).unwrap_or_else(|| {
            let z: Vec<u8> = parts[0].iter().map(|&c| c as u8).filter(|&c| c != 0).chain([0]).collect();
            unsafe { crate::storage::RegisterClipboardFormatA(z.as_ptr()) }
        });
        // (-1: every aspect; the content is the one servers have.)
        let aspect = match num(1, 1) {
            u32::MAX => 1,
            a => a,
        };
        list.push((id, Format::new(cf & 0xffff, aspect, num(2, 1))));
    }
    list.sort_by_key(|e| e.0);
    unsafe { *o = crate::dataobj::new_enum(list.into_iter().map(|e| e.1).collect(), 0) };
    S_OK
}

// ---- Running, drawing, containing ----

/// Call IRunnableObject's method `slot` with `args`, if the object has
/// that interface (else None).
fn runnable(unk: usize, slot: usize, args: &[usize]) -> Option<u32> {
    let r = query(unk, &IID_IRUNNABLEOBJECT)?;
    let v = unsafe { call_method(r, slot, args) };
    unsafe { call_method(r, 2, &[]) };
    Some(v)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn OleRun(unk: usize) -> u32 {
    if unk == 0 {
        return E_INVALIDARG;
    }
    runnable(unk, 4, &[0]).unwrap_or(S_OK)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn OleIsRunning(unk: usize) -> i32 {
    if unk == 0 {
        return 0;
    }
    runnable(unk, 5, &[]).map_or(1, |r| r as i32)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn OleLockRunning(unk: usize, lock: i32, close: i32) -> u32 {
    if unk == 0 {
        return E_INVALIDARG;
    }
    runnable(unk, 6, &[lock as usize, close as usize]).unwrap_or(S_OK)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn OleSetContainedObject(unk: usize, contained: i32) -> u32 {
    if unk == 0 {
        return E_INVALIDARG;
    }
    runnable(unk, 7, &[contained as usize]).unwrap_or(S_OK)
}

/// OleDraw: IViewObject::Draw into `rc` (a RECT, as a RECTL).
#[unsafe(no_mangle)]
pub extern "stdcall" fn OleDraw(unk: usize, aspect: u32, hdc: u32, rc: usize) -> u32 {
    if unk == 0 || rc == 0 {
        return E_INVALIDARG;
    }
    let Some(v) = query(unk, &IID_IVIEWOBJECT) else { return 0x8004_0008 }; // OLE_E_BLANK
    let r = unsafe { call_method(v, 3, &[aspect as usize, u32::MAX as usize, 0, 0, 0, handle(hdc), rc, 0, 0, 0]) };
    unsafe { call_method(v, 2, &[]) };
    r
}

// ---- Menus and accelerators ----

/// OleCreateMenuDescriptor: a handle for OleSetMenuDescriptor (rs2
/// merges no menus: the container's stay).
#[unsafe(no_mangle)]
pub extern "stdcall" fn OleCreateMenuDescriptor(menu: u32, _widths: usize) -> usize {
    Box::into_raw(Box::new(menu)) as usize
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn OleDestroyMenuDescriptor(h: usize) -> u32 {
    if h != 0 {
        drop(unsafe { Box::from_raw(h as *mut u32) });
    }
    S_OK
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn OleSetMenuDescriptor(_h: usize, _frame: u32, _active: u32, _ipframe: usize, _ipobj: usize) -> u32 {
    S_OK
}

/// IsAccelerator: whether the message is one of the table's keys (and
/// its command).
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn IsAccelerator(table: u32, n: i32, msg: *const u32, cmd: *mut u16) -> i32 {
    if table == 0 || msg.is_null() || n <= 0 {
        return 0;
    }
    let u = unsafe { LoadLibraryA(c"USER32.DLL".as_ptr() as *const u8) };
    let copy = unsafe { GetProcAddress(u, c"CopyAcceleratorTableW".as_ptr() as *const u8) };
    let key_state = unsafe { GetProcAddress(u, c"GetKeyState".as_ptr() as *const u8) };
    if copy == 0 || key_state == 0 {
        return 0;
    }
    let mut buf = alloc::vec![0u16; 3 * n as usize];
    let got = unsafe { crate::invoke::call_stdcall(copy, &[handle(table), buf.as_mut_ptr() as usize, n as usize]).0 };
    let (m, wp) = unsafe { (*msg.add(PTR / 4), *msg.add(2 * PTR / 4)) };
    let down = |vk: u32| unsafe { crate::invoke::call_stdcall(key_state, &[vk as usize]).0 } & 0x8000 != 0;
    let mods = (down(0x10) as u8) << 2 | (down(0x11) as u8) << 3 | (down(0x12) as u8) << 4; // FSHIFT FCONTROL FALT
    for e in buf.chunks(3).take(got.min(n as usize)) {
        let (fvirt, key, id) = (e[0] as u8, e[1] as u32, e[2]);
        let hit = if fvirt & 1 != 0 {
            // FVIRTKEY: a key down with exactly these modifiers.
            matches!(m, 0x100 | 0x104) && wp == key && fvirt & 0x1c == mods
        } else {
            matches!(m, 0x102 | 0x106) && wp == key && (fvirt & 0x10 != 0) == (m == 0x106)
        };
        if hit {
            if !cmd.is_null() {
                unsafe { *cmd = id };
            }
            return 1;
        }
    }
    0
}

// ---- Marshaling an interface into a stream ----

/// Our marshaled interfaces: "RS2M", the length of what follows, then an
/// interface pointer as calls between processes carry one (wire.rs: an
/// object reference, or an object's own marshal data).
const MARSHAL_TAG: u32 = 0x4d32_5352;
/// What follows is for this process (CoMarshalInterface).
const HERE: u8 = 5;

/// The interface pointer marshaled data stands for; `last`: the data is
/// done with (CoReleaseMarshalData).
unsafe fn unmarshal(b: &[u8], last: bool) -> Result<usize, u32> {
    let mut r = crate::wire::Rd::new(b);
    if b.first() != Some(&HERE) {
        return unsafe { crate::wire::get_iface(&mut r) };
    }
    r.u8()?;
    let (q, table) = (r.u32()? as usize, r.u32()? != 0);
    unsafe {
        if table && !last {
            call_method(q, 1, &[]);
        }
        let p = crate::inproc::unwrap(q);
        if crate::tracing() {
            crate::trace(format_args!("{:x} unmarshals {q:#x}: {p:#x}", crate::context::here() as u32));
        }
        Ok(p)
    }
}
/// A standard reference's size: tag, length, kind, ObjRef.
const MARSHAL_STD: u32 = 4 + 4 + 1 + 12 + 16;

/// CoGetMarshalSizeMax: the bytes CoMarshalInterface writes at most.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CoGetMarshalSizeMax(size: *mut u32, iid: *const Guid, unk: usize, ctx: u32, pv: usize, flags: u32) -> u32 {
    if size.is_null() {
        return E_POINTER;
    }
    let mut n = MARSHAL_STD;
    // An object that marshals itself: its own size, with the classes.
    let m = if unk != 0 { query(unk, &IID_IMARSHAL) } else { None };
    if let (Some(m), false) = (m, iid.is_null()) {
        let mut own = 0u32;
        if unsafe { call_method(m, 4, &[iid as usize, unk, ctx as usize, pv, flags as usize, &mut own as *mut u32 as usize]) } == S_OK {
            n = n.max(4 + 4 + 1 + 16 + 16 + 4 + own);
        }
        unsafe { call_method(m, 2, &[]) };
    }
    unsafe { *size = n };
    S_OK
}

const IID_IMARSHAL: Guid = Guid { d1: 3, d2: 0, d3: 0, d4: [0xc0, 0, 0, 0, 0, 0, 0, 0x46] };

/// CoMarshalInterface: the interface (for this process or another one)
/// written to a stream.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CoMarshalInterface(s: usize, iid: *const Guid, unk: usize, ctx: u32, _pv: usize, flags: u32) -> u32 {
    if s == 0 || iid.is_null() || unk == 0 {
        return E_INVALIDARG;
    }
    let iid = unsafe { *iid };
    let Some(p) = query(unk, &iid) else { return E_NOINTERFACE };
    let mut body = crate::wire::W::default();
    // MSHCTX_INPROC (3), another thread here: an object that marshals
    // itself is asked so (Microsoft Agent's proxies make one for the
    // thread); for others it is the pointer inproc.rs makes for other
    // apartments, with its reference, and whether the data may be read
    // more than once (MSHLFLAGS_TABLESTRONG).
    let r = match unsafe { if ctx == 3 { crate::wire::custom_marshal(p, &iid, ctx).map(|c| c.is_none()) } else { Ok(false) } } {
        Ok(true) => {
            body.u8(HERE);
            body.u32(unsafe { crate::inproc::wrap(p, &iid) } as u32);
            body.u32(flags & 3);
            Ok(())
        }
        Ok(false) => unsafe { crate::wire::put_iface_ctx(&mut body, p, &iid, ctx) },
        Err(e) => Err(e),
    };
    unsafe { call_method(p, 2, &[]) };
    if let Err(e) = r {
        return e;
    }
    let mut w = crate::wire::W::default();
    w.u32(MARSHAL_TAG);
    w.u32(body.0.len() as u32);
    w.0.extend_from_slice(&body.0);
    let mut put = 0u32;
    let r = unsafe { call_method(s, 4, &[w.0.as_ptr() as usize, w.0.len(), &mut put as *mut u32 as usize]) };
    if crate::tracing() {
        crate::trace(format_args!("CoMarshalInterface {:#x} {} ctx {ctx}: {r:#x}", unk, alloc::string::String::from_utf16_lossy(&crate::com::guid_string(&iid))));
    }
    r
}

/// What CoMarshalInterface wrote (the interface pointer's bytes).
unsafe fn read_marshaled(s: usize) -> Result<Vec<u8>, u32> {
    let mut h = [0u32; 2];
    let mut got = 0u32;
    let r = unsafe { call_method(s, 3, &[h.as_mut_ptr() as usize, 8, &mut got as *mut u32 as usize]) };
    if (r != S_OK && r != S_FALSE) || got != 8 || h[0] != MARSHAL_TAG || h[1] > 1 << 20 {
        return Err(crate::wire::RPC_E_INVALID_DATA);
    }
    let mut b = alloc::vec![0u8; h[1] as usize];
    let r = unsafe { call_method(s, 3, &[b.as_mut_ptr() as usize, h[1] as usize, &mut got as *mut u32 as usize]) };
    if (r != S_OK && r != S_FALSE) || got != h[1] {
        return Err(crate::wire::RPC_E_INVALID_DATA);
    }
    Ok(b)
}

/// CoUnmarshalInterface: the interface a CoMarshalInterface stream holds
/// (the object itself in its own process, else a proxy or what the
/// object's unmarshal class makes).
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CoUnmarshalInterface(s: usize, iid: *const Guid, o: *mut usize) -> u32 {
    if s == 0 || o.is_null() {
        return E_INVALIDARG;
    }
    unsafe { *o = 0 };
    let b = match unsafe { read_marshaled(s) } {
        Ok(b) => b,
        Err(e) => return e,
    };
    let got = unsafe { unmarshal(&b, false) };
    if crate::tracing() {
        crate::trace(format_args!("CoUnmarshalInterface: {got:x?}"));
    }
    let p = match got {
        Ok(0) => return E_NOINTERFACE,
        Ok(p) => p,
        Err(e) => return e,
    };
    if iid.is_null() {
        unsafe { *o = p };
        return S_OK;
    }
    let q = query(p, unsafe { &*iid });
    unsafe { call_method(p, 2, &[]) };
    match q {
        Some(q) => {
            unsafe { *o = q };
            S_OK
        }
        None => E_NOINTERFACE,
    }
}

/// CoReleaseMarshalData: gives back what a marshaled interface holds,
/// without using it.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CoReleaseMarshalData(s: usize) -> u32 {
    if s == 0 {
        return E_INVALIDARG;
    }
    match unsafe { read_marshaled(s) } {
        Ok(b) => {
            if let Ok(p) = unsafe { unmarshal(&b, true) } {
                if p != 0 {
                    unsafe { call_method(p, 2, &[]) };
                }
            }
            S_OK
        }
        Err(e) => e,
    }
}

// ---- An interface for another thread ----

/// CoMarshalInterThreadInterfaceInStream: CoMarshalInterface into a new
/// stream (the same data: programs unmarshal it with either function).
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CoMarshalInterThreadInterfaceInStream(iid: *const Guid, unk: usize, o: *mut usize) -> u32 {
    if iid.is_null() || unk == 0 || o.is_null() {
        return E_INVALIDARG;
    }
    unsafe { *o = 0 };
    let mut s = 0;
    let r = unsafe { CreateStreamOnHGlobal(0, 1, &mut s) };
    if r != S_OK {
        return r;
    }
    let r = unsafe { CoMarshalInterface(s, iid, unk, 3, 0, 0) };
    if r != S_OK {
        unsafe { call_method(s, 2, &[]) };
        return r;
    }
    unsafe {
        seek(s, 0, 0, 0);
        *o = s;
    }
    S_OK
}

/// CoGetInterfaceAndReleaseStream: CoUnmarshalInterface, then the
/// stream released.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CoGetInterfaceAndReleaseStream(s: usize, iid: *const Guid, o: *mut usize) -> u32 {
    if s == 0 || iid.is_null() || o.is_null() {
        return E_INVALIDARG;
    }
    let r = unsafe { CoUnmarshalInterface(s, iid, o) };
    unsafe { call_method(s, 2, &[]) };
    r
}
