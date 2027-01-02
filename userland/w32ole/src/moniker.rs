//! The running object table, file, item and composite monikers, display
//! names (MkParseDisplayName) and bind contexts: what a program registers
//! its open documents with (Excel registers each workbook under a file
//! moniker when it starts) and finds them by.
//!
//! Monikers are matched by their display names, case ignored (any
//! program's moniker: its `GetDisplayName`). What a process registers,
//! others find too (rpc.rs's shared table has a hash of the name); only
//! EnumRunning lists just the process's own.

use alloc::{boxed::Box, vec::Vec};

use crate::com::{CoTaskMemAlloc, Guid, IID_IUNKNOWN};
use crate::typeinfo::Vtbl;
use crate::{at, call_method, thunk, Global, PTR, E_FAIL, E_INVALIDARG, E_NOINTERFACE, E_NOTIMPL, E_POINTER, S_FALSE, S_OK};

const IID_IRUNNINGOBJECTTABLE: Guid = Guid::ole(0x0000_0010);
const IID_IMONIKER: Guid = Guid::ole(0x0000_000f);
const IID_IPERSIST: Guid = Guid::ole(0x0000_010c);
const IID_IPERSISTSTREAM: Guid = Guid::ole(0x0000_0109);
const IID_IBINDCTX: Guid = Guid::ole(0x0000_000e);
const IID_IENUMMONIKER: Guid = Guid::ole(0x0000_0102);
const IID_IPERSISTFILE: Guid = Guid::ole(0x0000_010b);
const IID_IOLEITEMCONTAINER: Guid = Guid::ole(0x0000_011c);
const IID_IPARSEDISPLAYNAME: Guid = Guid::ole(0x0000_011a);
const CLSID_FILEMONIKER: Guid = Guid::ole(0x0000_0303);
const CLSID_ITEMMONIKER: Guid = Guid::ole(0x0000_0304);
const CLSID_COMPOSITEMONIKER: Guid = Guid::ole(0x0000_0309);

const MK_E_UNAVAILABLE: u32 = 0x8004_01e3;
const MK_E_NOOBJECT: u32 = 0x8004_01e5;
const MK_E_NOINVERSE: u32 = 0x8004_01ec;
const MK_E_NOPREFIX: u32 = 0x8004_01ee;
const MK_E_NEEDGENERIC: u32 = 0x8004_01e2;
const MK_S_REDUCED_TO_SELF: u32 = 0x0004_01e2;
/// IMoniker's slots (after IUnknown, IPersist and IPersistStream).
const SLOT_GETDISPLAYNAME: usize = 20;
const MKSYS_GENERICCOMPOSITE: u32 = 1;
const MKSYS_FILEMONIKER: u32 = 2;
const MKSYS_ITEMMONIKER: u32 = 4;
const MK_E_SYNTAX: u32 = 0x8004_01e4;
const MK_E_INTERMEDIATEINTERFACENOTSUPPORTED: u32 = 0x8004_01e7;

unsafe fn out(p: *mut usize, v: usize) -> u32 {
    if p.is_null() {
        return E_POINTER;
    }
    unsafe { *p = v };
    S_OK
}

fn lower(s: &[u16]) -> Vec<u16> {
    s.iter().map(|&c| if (b'A' as u16..=b'Z' as u16).contains(&c) { c + 32 } else { c }).collect()
}

unsafe fn wstr(p: *const u16) -> Vec<u16> {
    let mut v = Vec::new();
    if p.is_null() {
        return v;
    }
    let mut i = 0;
    loop {
        let c = unsafe { *p.add(i) };
        if c == 0 {
            break;
        }
        v.push(c);
        i += 1;
    }
    v
}

/// A moniker's display name, case folded (none if it gives none).
fn key_of(mk: usize) -> Option<Vec<u16>> {
    if mk == 0 {
        return None;
    }
    if unsafe { *(mk as *const *const usize) } == FILE_VTBL.ptr() {
        return Some(lower(&unsafe { &*(mk as *const FileMk) }.path));
    }
    let bc = new_bind_ctx();
    let mut name = 0usize;
    let r = unsafe { call_method(mk, SLOT_GETDISPLAYNAME, &[bc, 0, &mut name as *mut usize as usize]) };
    unsafe { call_method(bc, 2, &[]) };
    if r != S_OK || name == 0 {
        return None;
    }
    let s = unsafe { wstr(name as *const u16) };
    crate::com::CoTaskMemFree(name as *mut u8);
    Some(lower(&s))
}

fn add_ref(p: usize) {
    if p != 0 {
        unsafe { call_method(p, 1, &[]) };
    }
}

fn release(p: usize) {
    if p != 0 {
        unsafe { call_method(p, 2, &[]) };
    }
}

extern "stdcall" fn add_ref_n(this: *mut u32) -> u32 {
    unsafe {
        let refs = this.add(PTR / 4);
        *refs += 1;
        *refs
    }
}

// ---- The running object table ----

struct Entry {
    cookie: u32,
    unk: usize,
    mk: usize,
    key: Vec<u16>,
    /// FILETIME of the last change.
    time: u64,
    /// The entry other processes find (rpc.rs), if it could be made.
    shared: Option<u32>,
}

struct Table {
    next: u32,
    entries: Vec<Entry>,
}

static TABLE: Global<Table> = Global::new(Table { next: 1, entries: Vec::new() });

/// The table object: one, never freed.
#[repr(C)]
struct Rot {
    vtbl: *const usize,
    refs: u32,
}

static ROT: Global<usize> = Global::new(0);

fn rot() -> usize {
    ROT.with(|r| {
        if *r == 0 {
            *r = Box::into_raw(Box::new(Rot { vtbl: ROT_VTBL.ptr(), refs: 1 })) as usize;
        }
        *r
    })
}

fn now() -> u64 {
    let mut ft = 0u64;
    unsafe { GetSystemTimeAsFileTime(&mut ft) };
    ft
}

unsafe extern "stdcall" {
    #[link_name = "W32KERN.GetSystemTimeAsFileTime"]
    fn GetSystemTimeAsFileTime(ft: *mut u64);
    #[link_name = "W32KERN.GetFileAttributesExW"]
    fn GetFileAttributesExW(name: *const u16, level: u32, d: *mut u32) -> i32;
}

unsafe extern "stdcall" fn rot_query(this: usize, iid: *const Guid, o: *mut usize) -> u32 {
    if o.is_null() || iid.is_null() {
        return E_POINTER;
    }
    let g = unsafe { &*iid };
    if *g == IID_IUNKNOWN || *g == IID_IRUNNINGOBJECTTABLE {
        unsafe { out(o, this) }
    } else {
        unsafe { *o = 0 };
        E_NOINTERFACE
    }
}

extern "stdcall" fn rot_addref(_this: usize) -> u32 {
    2
}

extern "stdcall" fn rot_release(_this: usize) -> u32 {
    1
}

unsafe extern "stdcall" fn rot_register(_this: usize, _flags: u32, unk: usize, mk: usize, cookie: *mut u32) -> u32 {
    if unk == 0 || mk == 0 || cookie.is_null() {
        return E_INVALIDARG;
    }
    let Some(key) = key_of(mk) else { return E_INVALIDARG };
    add_ref(unk);
    add_ref(mk);
    let time = now();
    let id = hash(&key);
    let there = crate::rpc::shared_time(&id).is_some();
    let shared = crate::rpc::share_moniker(unk, &id, time);
    let (c, dup) = TABLE.with(|t| {
        let dup = there || t.entries.iter().any(|e| e.key == key);
        let c = t.next;
        t.next += 1;
        t.entries.push(Entry { cookie: c, unk, mk, key, time, shared });
        (c, dup)
    });
    if crate::tracing() {
        crate::trace(format_args!("ROT Register -> {c}{}", if dup { " (already running)" } else { "" }));
    }
    unsafe { *cookie = c };
    // MK_S_MONIKERALREADYREGISTERED
    if dup { 0x0004_01e7 } else { S_OK }
}

extern "stdcall" fn rot_revoke(_this: usize, cookie: u32) -> u32 {
    let e = TABLE.with(|t| t.entries.iter().position(|e| e.cookie == cookie).map(|i| t.entries.remove(i)));
    match e {
        Some(e) => {
            if let Some(s) = e.shared {
                crate::rpc::unshare_moniker(s);
            }
            release(e.unk);
            release(e.mk);
            S_OK
        }
        None => E_INVALIDARG,
    }
}

fn find<R>(mk: usize, f: impl FnOnce(&Entry) -> R) -> Option<R> {
    let key = key_of(mk)?;
    TABLE.with(|t| t.entries.iter().find(|e| e.key == key).map(f))
}

/// A name's key in the table all processes share.
fn hash(key: &[u16]) -> Guid {
    let mut h = [0xcbf2_9ce4_8422_2325u64, 0x6c62_272e_07bb_0142];
    for &c in key {
        for (k, x) in h.iter_mut().enumerate() {
            *x = (*x ^ (c as u64 + k as u64)).wrapping_mul(0x100_0000_01b3).rotate_left(5);
        }
    }
    let mut b = [0u8; 16];
    b[..8].copy_from_slice(&h[0].to_le_bytes());
    b[8..].copy_from_slice(&h[1].to_le_bytes());
    Guid::from_bytes(&b)
}

/// The object running under a moniker's name, here or in another
/// process (a new reference).
fn running(mk: usize) -> Option<usize> {
    if let Some(unk) = find(mk, |e| e.unk) {
        add_ref(unk);
        return Some(unk);
    }
    crate::rpc::shared_object(&hash(&key_of(mk)?))
}

fn is_running(mk: usize) -> bool {
    find(mk, |_| ()).is_some() || key_of(mk).is_some_and(|k| crate::rpc::shared_time(&hash(&k)).is_some())
}

extern "stdcall" fn rot_is_running(_this: usize, mk: usize) -> u32 {
    if is_running(mk) { S_OK } else { S_FALSE }
}

unsafe extern "stdcall" fn rot_get_object(_this: usize, mk: usize, o: *mut usize) -> u32 {
    if o.is_null() {
        return E_POINTER;
    }
    unsafe { *o = 0 };
    match running(mk) {
        Some(unk) => unsafe { out(o, unk) },
        None => MK_E_UNAVAILABLE,
    }
}

unsafe extern "stdcall" fn rot_note_change(_this: usize, cookie: u32, ft: *const u64) -> u32 {
    if ft.is_null() {
        return E_INVALIDARG;
    }
    let t = unsafe { ft.read_unaligned() };
    let shared = TABLE.with(|tb| {
        tb.entries.iter_mut().find(|e| e.cookie == cookie).map(|e| {
            e.time = t;
            e.shared
        })
    });
    if let Some(Some(s)) = shared {
        crate::rpc::note_moniker(s, t);
    }
    if shared.is_some() { S_OK } else { E_INVALIDARG }
}

unsafe extern "stdcall" fn rot_time(_this: usize, mk: usize, ft: *mut u64) -> u32 {
    if ft.is_null() {
        return E_POINTER;
    }
    match find(mk, |e| e.time).or_else(|| crate::rpc::shared_time(&hash(&key_of(mk)?))) {
        Some(t) => {
            unsafe { ft.write_unaligned(t) };
            S_OK
        }
        None => MK_E_UNAVAILABLE,
    }
}

unsafe extern "stdcall" fn rot_enum(_this: usize, o: *mut usize) -> u32 {
    let mks: Vec<usize> = TABLE.with(|t| t.entries.iter().map(|e| e.mk).collect());
    for &m in &mks {
        add_ref(m);
    }
    unsafe { out(o, new_enum(mks)) }
}

thunk!(__rot_query, rot_query, 3);
thunk!(__rot_addref, rot_addref, 1);
thunk!(__rot_release, rot_release, 1);
thunk!(__rot_register, rot_register, 5);
thunk!(__rot_revoke, rot_revoke, 2);
thunk!(__rot_is_running, rot_is_running, 2);
thunk!(__rot_get_object, rot_get_object, 3);
thunk!(__rot_note_change, rot_note_change, 3);
thunk!(__rot_time, rot_time, 3);
thunk!(__rot_enum, rot_enum, 2);

static ROT_VTBL: Vtbl<10> = Vtbl([
    __rot_query,
    __rot_addref,
    __rot_release,
    __rot_register,
    __rot_revoke,
    __rot_is_running,
    __rot_get_object,
    __rot_note_change,
    __rot_time,
    __rot_enum,
]);

/// GetRunningObjectTable: the process's table.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetRunningObjectTable(_reserved: u32, o: *mut usize) -> u32 {
    unsafe { out(o, rot()) }
}

// ---- IEnumMoniker over a list ----

#[repr(C)]
struct EnumMk {
    vtbl: *const usize,
    refs: u32,
    items: Vec<usize>,
    pos: usize,
}

fn new_enum(items: Vec<usize>) -> usize {
    Box::into_raw(Box::new(EnumMk { vtbl: ENUM_VTBL.ptr(), refs: 1, items, pos: 0 })) as usize
}

unsafe extern "stdcall" fn en_query(this: *mut EnumMk, iid: *const Guid, o: *mut usize) -> u32 {
    if o.is_null() || iid.is_null() {
        return E_POINTER;
    }
    let g = unsafe { &*iid };
    if *g == IID_IUNKNOWN || *g == IID_IENUMMONIKER {
        unsafe { (*this).refs += 1 };
        unsafe { out(o, this as usize) }
    } else {
        unsafe { *o = 0 };
        E_NOINTERFACE
    }
}

unsafe extern "stdcall" fn en_release(this: *mut EnumMk) -> u32 {
    unsafe {
        (*this).refs -= 1;
        let n = (*this).refs;
        if n == 0 {
            let b = Box::from_raw(this);
            for &m in &b.items {
                release(m);
            }
        }
        n
    }
}

unsafe extern "stdcall" fn en_next(this: &mut EnumMk, n: u32, o: *mut usize, got: *mut u32) -> u32 {
    if o.is_null() {
        return E_POINTER;
    }
    let mut k = 0;
    while k < n as usize && this.pos < this.items.len() {
        let m = this.items[this.pos];
        add_ref(m);
        unsafe { *o.add(k) = m };
        k += 1;
        this.pos += 1;
    }
    if !got.is_null() {
        unsafe { *got = k as u32 };
    }
    if k == n as usize { S_OK } else { S_FALSE }
}

extern "stdcall" fn en_skip(this: &mut EnumMk, n: u32) -> u32 {
    this.pos = (this.pos + n as usize).min(this.items.len());
    if this.pos < this.items.len() { S_OK } else { S_FALSE }
}

extern "stdcall" fn en_reset(this: &mut EnumMk) -> u32 {
    this.pos = 0;
    S_OK
}

unsafe extern "stdcall" fn en_clone(this: &mut EnumMk, o: *mut usize) -> u32 {
    for &m in &this.items {
        add_ref(m);
    }
    let c = new_enum(this.items.clone());
    unsafe { (*(c as *mut EnumMk)).pos = this.pos };
    unsafe { out(o, c) }
}

thunk!(__en_query, en_query, 3);
thunk!(__en_addref, add_ref_n, 1);
thunk!(__en_release, en_release, 1);
thunk!(__en_next, en_next, 4);
thunk!(__en_skip, en_skip, 2);
thunk!(__en_reset, en_reset, 1);
thunk!(__en_clone, en_clone, 2);

static ENUM_VTBL: Vtbl<7> = Vtbl([__en_query, __en_addref, __en_release, __en_next, __en_skip, __en_reset, __en_clone]);

// ---- File, item and composite monikers ----

enum Kind {
    File,
    /// An item of what is left of it: its delimiter's length in `path`.
    Item(usize),
    /// Monikers (references), left to right.
    Composite(Vec<usize>),
}

#[repr(C)]
struct FileMk {
    vtbl: *const usize,
    refs: u32,
    /// The display name: a file's path, an item's delimiter and name.
    path: Vec<u16>,
    kind: Kind,
}

fn new_kind(path: Vec<u16>, kind: Kind) -> usize {
    Box::into_raw(Box::new(FileMk { vtbl: FILE_VTBL.ptr(), refs: 1, path, kind })) as usize
}

fn new_file(path: Vec<u16>) -> usize {
    new_kind(path, Kind::File)
}

/// A moniker's display name as it gives it.
fn name_of(mk: usize) -> Vec<u16> {
    let bc = new_bind_ctx();
    let mut name = 0usize;
    let r = unsafe { call_method(mk, SLOT_GETDISPLAYNAME, &[bc, 0, &mut name as *mut usize as usize]) };
    release(bc);
    if r != S_OK || name == 0 {
        return Vec::new();
    }
    let s = unsafe { wstr(name as *const u16) };
    crate::com::CoTaskMemFree(name as *mut u8);
    s
}

/// `a` then `b` (a new moniker; the parts of ours taken apart).
fn compose(a: usize, b: usize) -> usize {
    let mut parts = Vec::new();
    for m in [a, b] {
        let mine = unsafe { *(m as *const *const usize) } == FILE_VTBL.ptr();
        match if mine { Some(&unsafe { &*(m as *const FileMk) }.kind) } else { None } {
            Some(Kind::Composite(v)) => parts.extend_from_slice(v),
            _ => parts.push(m),
        }
    }
    let mut path = Vec::new();
    for &m in &parts {
        add_ref(m);
        path.extend(name_of(m));
    }
    new_kind(path, Kind::Composite(parts))
}

unsafe extern "stdcall" fn fm_query(this: *mut FileMk, iid: *const Guid, o: *mut usize) -> u32 {
    if o.is_null() || iid.is_null() {
        return E_POINTER;
    }
    let g = unsafe { &*iid };
    if *g == IID_IUNKNOWN || *g == IID_IMONIKER || *g == IID_IPERSIST || *g == IID_IPERSISTSTREAM {
        unsafe { (*this).refs += 1 };
        unsafe { out(o, this as usize) }
    } else {
        unsafe { *o = 0 };
        E_NOINTERFACE
    }
}

unsafe extern "stdcall" fn fm_release(this: *mut FileMk) -> u32 {
    unsafe {
        (*this).refs -= 1;
        let n = (*this).refs;
        if n == 0 {
            let m = Box::from_raw(this);
            if let Kind::Composite(v) = &m.kind {
                for &p in v {
                    release(p);
                }
            }
        }
        n
    }
}

unsafe extern "stdcall" fn fm_class(this: &mut FileMk, o: *mut Guid) -> u32 {
    if o.is_null() {
        return E_POINTER;
    }
    unsafe {
        *o = match this.kind {
            Kind::File => CLSID_FILEMONIKER,
            Kind::Item(_) => CLSID_ITEMMONIKER,
            Kind::Composite(_) => CLSID_COMPOSITEMONIKER,
        }
    };
    S_OK
}

extern "stdcall" fn fm_dirty(_this: usize) -> u32 {
    S_FALSE
}

/// Load: what Save wrote (the class was read before).
unsafe extern "stdcall" fn fm_load(this: &mut FileMk, stm: usize) -> u32 {
    let mut clsid = IID_IUNKNOWN;
    unsafe { fm_class(this, &mut clsid) };
    let Some(mk) = read_body(&clsid, &mut stream_reader(stm)) else { return E_FAIL };
    let new = unsafe { &mut *(mk as *mut FileMk) };
    core::mem::swap(&mut this.path, &mut new.path);
    core::mem::swap(&mut this.kind, &mut new.kind);
    release(mk);
    S_OK
}

extern "stdcall" fn fm_save(this: usize, stm: usize, _clear: u32) -> u32 {
    let Some(b) = to_bytes(this) else { return E_FAIL };
    let mut done = 0u32;
    // (OleSaveToStream has written the class.)
    unsafe { call_method(stm, 4, &[b[16..].as_ptr() as usize, b.len() - 16, &mut done as *mut u32 as usize]) }
}

/// A moniker as Windows stores it (MS-OLEDS 2.3.3.1, MS-OSHARED
/// 2.3.7.5 to 2.3.7.8): its class, then its data. None for one that isn't
/// a file's, an item's or made of those.
pub fn to_bytes(mk: usize) -> Option<Vec<u8>> {
    if mk == 0 || unsafe { *(mk as *const *const usize) } != FILE_VTBL.ptr() {
        return None;
    }
    let m = unsafe { &*(mk as *const FileMk) };
    let mut clsid = IID_IUNKNOWN;
    unsafe { fm_class(&mut *(mk as *mut FileMk), &mut clsid) };
    let mut v = clsid.to_bytes().to_vec();
    let word = |v: &mut Vec<u8>, n: usize| v.extend_from_slice(&(n as u32).to_le_bytes());
    let wide = |s: &[u16]| s.iter().flat_map(|c| c.to_le_bytes()).collect::<Vec<u8>>();
    match &m.kind {
        Kind::File => {
            let a = crate::package::ansi(&m.path);
            v.extend_from_slice(&[0, 0]);
            word(&mut v, a.len() + 1);
            v.extend_from_slice(&a);
            v.extend_from_slice(&[0, 0xff, 0xff, 0xad, 0xde]);
            v.extend_from_slice(&[0; 20]);
            let w = wide(&m.path);
            word(&mut v, w.len() + 6);
            word(&mut v, w.len());
            v.extend_from_slice(&[3, 0]);
            v.extend_from_slice(&w);
        }
        Kind::Item(d) => {
            for part in [&m.path[..*d], &m.path[*d..]] {
                let a = crate::package::ansi(part);
                let w = if part.iter().any(|&c| c > 127) { wide(part) } else { Vec::new() };
                word(&mut v, a.len() + 1 + w.len());
                v.extend_from_slice(&a);
                v.push(0);
                v.extend_from_slice(&w);
            }
        }
        Kind::Composite(parts) => {
            word(&mut v, parts.len());
            for &p in parts {
                v.extend(to_bytes(p)?);
            }
        }
    }
    Some(v)
}

type Read<'a> = dyn FnMut(usize) -> Option<Vec<u8>> + 'a;

/// Reads of exactly so many bytes from a stream.
pub fn stream_reader(stm: usize) -> impl FnMut(usize) -> Option<Vec<u8>> {
    move |n| {
        let mut b = alloc::vec![0u8; n];
        let mut got = 0u32;
        if n > 0 {
            unsafe { call_method(stm, 3, &[b.as_mut_ptr() as usize, n as usize, &mut got as *mut u32 as usize]) };
        }
        (got as usize == n).then_some(b)
    }
}

/// A stored moniker (a new one), its class first.
pub fn read(get: &mut Read) -> Option<usize> {
    let c: [u8; 16] = get(16)?.try_into().ok()?;
    read_body(&Guid::from_bytes(&c), get)
}

/// Whether `read_body` knows a class.
pub fn is_ours(clsid: &Guid) -> bool {
    *clsid == CLSID_FILEMONIKER || *clsid == CLSID_ITEMMONIKER || *clsid == CLSID_COMPOSITEMONIKER
}

pub fn read_body(clsid: &Guid, get: &mut Read) -> Option<usize> {
    let word = |get: &mut Read| -> Option<usize> {
        let n = u32::from_le_bytes(get(4)?.try_into().ok()?) as usize;
        (n <= 0x1_0000).then_some(n)
    };
    let wide = |b: &[u8]| b.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect::<Vec<u16>>();
    if *clsid == CLSID_FILEMONIKER {
        let up = u16::from_le_bytes(get(2)?.try_into().ok()?);
        let n = word(get)?;
        let a = get(n)?;
        let a = &a[..a.iter().position(|&c| c == 0).unwrap_or(a.len())];
        get(24)?;
        let n = word(get)?;
        let mut path = Vec::new();
        if n > 0 {
            let len = word(get)?;
            get(2)?;
            path = wide(&get(len)?);
            get(n.checked_sub(len + 6)?)?;
        }
        if path.is_empty() {
            // "..\" that many times before a relative one.
            path = "..\\".repeat(up.min(64) as usize).encode_utf16().collect();
            path.extend(crate::package::unansi(a));
        }
        Some(new_file(path))
    } else if *clsid == CLSID_ITEMMONIKER {
        let mut part = || {
            let n = word(get)?;
            let b = get(n)?;
            let z = b.iter().position(|&c| c == 0)?;
            // (Unicode, if it's there, follows the ANSI text.)
            let w = wide(&b[z + 1..]);
            Some(if w.is_empty() { crate::package::unansi(&b[..z]) } else { w })
        };
        let mut path = part()?;
        let d = path.len();
        path.extend(part()?);
        Some(new_kind(path, Kind::Item(d)))
    } else if *clsid == CLSID_COMPOSITEMONIKER {
        let n = word(get)?;
        let mut all = 0usize;
        for _ in 0..n {
            // (One inside another would be no composite of OLE's.)
            let c: [u8; 16] = get(16)?.try_into().ok()?;
            let c = Guid::from_bytes(&c);
            let next = if c == CLSID_COMPOSITEMONIKER { None } else { read_body(&c, get) };
            let Some(next) = next else {
                release(all);
                return None;
            };
            let mk = if all == 0 { new_join(&[next]) } else { compose(all, next) };
            release(next);
            release(all);
            all = mk;
        }
        (all != 0).then_some(all)
    } else {
        None
    }
}

unsafe extern "stdcall" fn fm_size(this: &mut FileMk, o: *mut u64) -> u32 {
    if o.is_null() {
        return E_POINTER;
    }
    unsafe { o.write_unaligned(64 + this.path.len() as u64 * 3) };
    S_OK
}

/// BindToObject: the object registered as running under this name; else
/// a file's, loaded by its class (IPersistFile), an item's from what is
/// left of it (IOleItemContainer), a composite's from its parts.
unsafe extern "stdcall" fn fm_bind(this: usize, bc: usize, left: usize, iid: *const Guid, o: *mut usize) -> u32 {
    if o.is_null() || iid.is_null() {
        return E_POINTER;
    }
    unsafe { *o = 0 };
    if let Some(unk) = running(this) {
        let r = unsafe { call_method(unk, 0, &[iid as usize, o as usize]) };
        release(unk);
        return r;
    }
    let m = unsafe { &*(this as *const FileMk) };
    match &m.kind {
        Kind::File => {
            let mut z = m.path.clone();
            z.push(0);
            let mut clsid = IID_IUNKNOWN;
            let r = unsafe { crate::storage::GetClassFile(z.as_ptr(), &mut clsid as *mut Guid as *mut u8) };
            if r != S_OK {
                return r;
            }
            let mut pf = 0usize;
            // CLSCTX_SERVER
            let r = unsafe { crate::com::CoCreateInstance(&clsid, 0, 5, &IID_IPERSISTFILE, &mut pf) };
            if r != S_OK {
                return r;
            }
            // Load(name, STGM_READWRITE | STGM_SHARE_DENY_NONE)
            let mut r = unsafe { call_method(pf, 5, &[z.as_ptr() as usize, 0x42]) };
            if r & 0x8000_0000 == 0 {
                r = unsafe { call_method(pf, 0, &[iid as usize, o as usize]) };
            }
            release(pf);
            r
        }
        Kind::Item(d) => {
            if left == 0 {
                return E_INVALIDARG;
            }
            let mut c = 0usize;
            let r = unsafe { call_method(left, 8, &[bc, 0, &IID_IOLEITEMCONTAINER as *const Guid as usize, &mut c as *mut usize as usize]) };
            if r != S_OK {
                return if r == E_NOINTERFACE { MK_E_INTERMEDIATEINTERFACENOTSUPPORTED } else { r };
            }
            let mut z = m.path[*d..].to_vec();
            z.push(0);
            // GetObject(item, BINDSPEED_INDEFINITE, bc, iid, ppv)
            let r = unsafe { call_method(c, 6, &[z.as_ptr() as usize, 1, bc, iid as usize, o as usize]) };
            release(c);
            r
        }
        Kind::Composite(v) => {
            let Some((&last, rest)) = v.split_last() else { return MK_E_NOOBJECT };
            let to_left = join(rest);
            let r = unsafe { call_method(last, 8, &[bc, to_left, iid as usize, o as usize]) };
            release(to_left);
            r
        }
    }
}

/// The composite of monikers (one: itself; none: 0).
fn join(v: &[usize]) -> usize {
    let mut all = 0;
    for &p in v {
        let n = if all == 0 { new_join(&[p]) } else { compose(all, p) };
        release(all);
        all = n;
    }
    all
}

/// One moniker alone is itself.
fn new_join(v: &[usize]) -> usize {
    add_ref(v[0]);
    v[0]
}

unsafe extern "stdcall" fn fm_bind_storage(_this: usize, _bc: usize, _left: usize, _iid: *const Guid, o: *mut usize) -> u32 {
    if !o.is_null() {
        unsafe { *o = 0 };
    }
    E_NOTIMPL
}

unsafe extern "stdcall" fn fm_reduce(this: usize, _bc: usize, _how: u32, left: *mut usize, o: *mut usize) -> u32 {
    let _ = left;
    if o.is_null() {
        return E_POINTER;
    }
    add_ref(this);
    unsafe { *o = this };
    MK_S_REDUCED_TO_SELF
}

unsafe extern "stdcall" fn fm_compose(this: usize, right: usize, only: u32, o: *mut usize) -> u32 {
    if o.is_null() {
        return E_POINTER;
    }
    unsafe { *o = 0 };
    if only != 0 {
        return MK_E_NEEDGENERIC;
    }
    add_ref(this);
    let n = if right == 0 { this } else { compose(this, right) };
    if right != 0 {
        release(this);
    }
    unsafe { out(o, n) }
}

/// Enum: a composite's parts, left to right or back (none: no
/// enumerator).
unsafe extern "stdcall" fn fm_enum(this: &FileMk, fwd: u32, o: *mut usize) -> u32 {
    let e = match &this.kind {
        Kind::Composite(v) => {
            let mut v = v.clone();
            if fwd == 0 {
                v.reverse();
            }
            v.iter().for_each(|&m| add_ref(m));
            new_enum(v)
        }
        _ => 0,
    };
    unsafe { out(o, e) }
}

extern "stdcall" fn fm_is_equal(this: usize, other: usize) -> u32 {
    match (key_of(this), key_of(other)) {
        (Some(a), Some(b)) if a == b => S_OK,
        _ => S_FALSE,
    }
}

unsafe extern "stdcall" fn fm_hash(this: &mut FileMk, o: *mut u32) -> u32 {
    let h = lower(&this.path).iter().fold(0u32, |h, &c| h.rotate_left(3) ^ c as u32);
    if o.is_null() {
        return E_POINTER;
    }
    unsafe { *o = h };
    S_OK
}

/// IsRunning: registered; or an item its running container says runs.
extern "stdcall" fn fm_is_running(this: usize, bc: usize, left: usize, _newly: usize) -> u32 {
    if left == 0 && is_running(this) {
        return S_OK;
    }
    let m = unsafe { &*(this as *const FileMk) };
    match &m.kind {
        Kind::Composite(v) => {
            let Some((&last, rest)) = v.split_last() else { return S_FALSE };
            let to_left = join(rest);
            let r = unsafe { call_method(last, 15, &[bc, to_left, 0]) };
            release(to_left);
            r
        }
        Kind::Item(d) if left != 0 => {
            if unsafe { call_method(left, 15, &[bc, 0, 0]) } != S_OK {
                return S_FALSE;
            }
            let mut c = 0usize;
            if unsafe { BindMoniker(left, 0, &IID_IOLEITEMCONTAINER, &mut c) } != S_OK {
                return S_FALSE;
            }
            let z: Vec<u16> = m.path[*d..].iter().copied().chain([0]).collect();
            let r = unsafe { call_method(c, 8, &[z.as_ptr() as usize]) };
            release(c);
            if r == S_OK { S_OK } else { S_FALSE }
        }
        _ => S_FALSE,
    }
}

/// GetTimeOfLastChange: the running object's, else the file's (of a
/// composite, its first part's).
unsafe extern "stdcall" fn fm_time(this: usize, bc: usize, _left: usize, ft: *mut u64) -> u32 {
    let r = unsafe { rot_time(0, this, ft) };
    if r != MK_E_UNAVAILABLE {
        return r;
    }
    let m = unsafe { &*(this as *const FileMk) };
    match &m.kind {
        Kind::File => {
            let z: Vec<u16> = m.path.iter().copied().chain([0]).collect();
            // WIN32_FILE_ATTRIBUTE_DATA: the last write at 20.
            let mut d = [0u32; 9];
            if unsafe { GetFileAttributesExW(z.as_ptr(), 0, d.as_mut_ptr()) } == 0 {
                return MK_E_NOOBJECT;
            }
            unsafe { ft.write_unaligned(d[5] as u64 | (d[6] as u64) << 32) };
            S_OK
        }
        Kind::Composite(v) => unsafe { call_method(v[0], 16, &[bc, 0, ft as usize]) },
        Kind::Item(_) => r,
    }
}

unsafe extern "stdcall" fn fm_inverse(_this: usize, o: *mut usize) -> u32 {
    if !o.is_null() {
        unsafe { *o = 0 };
    }
    MK_E_NOINVERSE
}

unsafe extern "stdcall" fn fm_prefix(_this: usize, _other: usize, o: *mut usize) -> u32 {
    if !o.is_null() {
        unsafe { *o = 0 };
    }
    MK_E_NOPREFIX
}

unsafe extern "stdcall" fn fm_relative(_this: usize, _other: usize, o: *mut usize) -> u32 {
    if !o.is_null() {
        unsafe { *o = 0 };
    }
    E_NOTIMPL
}

unsafe extern "stdcall" fn fm_name(this: &mut FileMk, _bc: usize, _left: usize, o: *mut usize) -> u32 {
    if o.is_null() {
        return E_POINTER;
    }
    let n = (this.path.len() + 1) * 2;
    let p = CoTaskMemAlloc(n) as *mut u16;
    if p.is_null() {
        return crate::E_OUTOFMEMORY;
    }
    unsafe {
        core::ptr::copy_nonoverlapping(this.path.as_ptr(), p, this.path.len());
        *p.add(this.path.len()) = 0;
        out(o, p as usize)
    }
}

/// ParseDisplayName(bc, left, rest of a name, &eaten, &moniker): the object
/// named so far makes the moniker, as only it knows its items' names
/// (Excel's "!Quick Tour!R15C1:R19C6" is one item). A file's class may do
/// it without the file being loaded.
unsafe extern "stdcall" fn fm_parse(this: usize, bc: usize, left: usize, name: *const u16, eaten: *mut u32, o: *mut usize) -> u32 {
    if eaten.is_null() || o.is_null() || name.is_null() || bc == 0 {
        return E_INVALIDARG;
    }
    unsafe {
        *eaten = 0;
        *o = 0;
    }
    let iid = &IID_IPARSEDISPLAYNAME as *const Guid;
    let mut p = 0usize;
    let m = unsafe { &*(this as *const FileMk) };
    if let Kind::File = m.kind {
        if left != 0 {
            return MK_E_SYNTAX;
        }
        let mut z = m.path.clone();
        z.push(0);
        let mut clsid = IID_IUNKNOWN;
        // CLSCTX_INPROC_SERVER | CLSCTX_INPROC_HANDLER
        if unsafe { crate::storage::GetClassFile(z.as_ptr(), &mut clsid as *mut Guid as *mut u8) } != S_OK
            || unsafe { crate::com::CoGetClassObject(&clsid, 3, 0, iid, &mut p) } != S_OK
        {
            p = 0;
        }
    }
    if p == 0 {
        let r = unsafe { fm_bind(this, bc, left, iid, &mut p) };
        if r != S_OK {
            return r;
        }
    }
    let r = unsafe {
        // RegisterObjectBound: it stays open while the context lives.
        call_method(bc, 3, &[p]);
        call_method(p, 3, &[bc, name as usize, eaten as usize, o as usize])
    };
    release(p);
    r
}

unsafe extern "stdcall" fn fm_is_system(this: &mut FileMk, o: *mut u32) -> u32 {
    let k = match this.kind {
        Kind::File => MKSYS_FILEMONIKER,
        Kind::Item(_) => MKSYS_ITEMMONIKER,
        Kind::Composite(_) => MKSYS_GENERICCOMPOSITE,
    };
    if o.is_null() {
        return E_POINTER;
    }
    unsafe { *o = k };
    S_OK
}

thunk!(__fm_query, fm_query, 3);
thunk!(__fm_addref, add_ref_n, 1);
thunk!(__fm_release, fm_release, 1);
thunk!(__fm_class, fm_class, 2);
thunk!(__fm_dirty, fm_dirty, 1);
thunk!(__fm_load, fm_load, 2);
thunk!(__fm_save, fm_save, 3);
thunk!(__fm_size, fm_size, 2);
thunk!(__fm_bind, fm_bind, 5);
thunk!(__fm_bind_storage, fm_bind_storage, 5);
thunk!(__fm_reduce, fm_reduce, 5);
thunk!(__fm_compose, fm_compose, 4);
thunk!(__fm_enum, fm_enum, 3);
thunk!(__fm_is_equal, fm_is_equal, 2);
thunk!(__fm_hash, fm_hash, 2);
thunk!(__fm_is_running, fm_is_running, 4);
thunk!(__fm_time, fm_time, 4);
thunk!(__fm_inverse, fm_inverse, 2);
thunk!(__fm_prefix, fm_prefix, 3);
thunk!(__fm_relative, fm_relative, 3);
thunk!(__fm_name, fm_name, 4);
thunk!(__fm_parse, fm_parse, 6);
thunk!(__fm_is_system, fm_is_system, 2);

static FILE_VTBL: Vtbl<23> = Vtbl([
    __fm_query,
    __fm_addref,
    __fm_release,
    __fm_class,
    __fm_dirty,
    __fm_load,
    __fm_save,
    __fm_size,
    __fm_bind,
    __fm_bind_storage,
    __fm_reduce,
    __fm_compose,
    __fm_enum,
    __fm_is_equal,
    __fm_hash,
    __fm_is_running,
    __fm_time,
    __fm_inverse,
    __fm_prefix,
    __fm_relative,
    __fm_name,
    __fm_parse,
    __fm_is_system,
]);

/// CreateFileMoniker: a moniker for the file `path`.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CreateFileMoniker(path: *const u16, o: *mut usize) -> u32 {
    if o.is_null() {
        return E_POINTER;
    }
    unsafe { *o = 0 };
    if path.is_null() {
        return E_INVALIDARG;
    }
    let p = unsafe { wstr(path) };
    if crate::tracing() {
        crate::trace(format_args!("CreateFileMoniker {}", alloc::string::String::from_utf16_lossy(&p)));
    }
    unsafe { out(o, new_file(p)) }
}

/// CreateItemMoniker(delimiter, item, ppmk): its display name is both.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CreateItemMoniker(delim: *const u16, item: *const u16, o: *mut usize) -> u32 {
    if o.is_null() || item.is_null() {
        return E_INVALIDARG;
    }
    let mut p = unsafe { wstr(delim) };
    let d = p.len();
    p.extend(unsafe { wstr(item) });
    unsafe { out(o, new_kind(p, Kind::Item(d))) }
}

/// CreateGenericComposite(first, rest, ppmk)
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CreateGenericComposite(a: usize, b: usize, o: *mut usize) -> u32 {
    if o.is_null() {
        return E_POINTER;
    }
    let n = match (a, b) {
        (0, 0) => 0,
        (a, 0) => new_join(&[a]),
        (0, b) => new_join(&[b]),
        _ => compose(a, b),
    };
    unsafe { out(o, n) }
}

/// BindMoniker(moniker, options, iid, ppv)
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn BindMoniker(mk: usize, _opts: u32, iid: *const Guid, o: *mut usize) -> u32 {
    if mk == 0 || iid.is_null() || o.is_null() {
        return E_INVALIDARG;
    }
    let bc = new_bind_ctx();
    let r = unsafe { call_method(mk, 8, &[bc, 0, iid as usize, o as usize]) };
    release(bc);
    r
}

/// MkParseDisplayName(bc, name, &eaten, &moniker): "ProgID:..." is the
/// class's to parse (IParseDisplayName); a file's path is a file moniker,
/// and what follows it ("!item") is the object's in the file to parse.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn MkParseDisplayName(bc: usize, name: *const u16, eaten: *mut u32, o: *mut usize) -> u32 {
    if name.is_null() || eaten.is_null() || o.is_null() {
        return E_INVALIDARG;
    }
    unsafe {
        *eaten = 0;
        *o = 0;
    }
    let n = unsafe { wstr(name) };
    if let Some(c) = n.iter().position(|&c| c == b':' as u16).filter(|&c| c > 1) {
        // (A device's name, "@device:pnp:...", begins with an @.)
        let at = (n[0] == b'@' as u16) as usize;
        let mut id = n[at..c].to_vec();
        id.push(0);
        let mut clsid = IID_IUNKNOWN;
        if unsafe { crate::com::CLSIDFromProgID(id.as_ptr(), &mut clsid) } == S_OK {
            let mut p = 0usize;
            let mut r = unsafe { crate::com::CoGetClassObject(&clsid, 5, 0, &IID_IPARSEDISPLAYNAME, &mut p) };
            if r != S_OK {
                r = unsafe { crate::com::CoCreateInstance(&clsid, 0, 5, &IID_IPARSEDISPLAYNAME, &mut p) };
            }
            if r != S_OK {
                return r;
            }
            let r = unsafe { call_method(p, 3, &[bc, name as usize, eaten as usize, o as usize]) };
            release(p);
            return r;
        }
    }
    // The longest part that is a file, or is registered as running.
    let mut ends: Vec<usize> = (0..n.len()).filter(|&i| n[i] == b'!' as u16).collect();
    ends.push(n.len());
    for &e in ends.iter().rev() {
        if e == 0 {
            continue;
        }
        let f = new_file(n[..e].to_vec());
        let mut z = n[..e].to_vec();
        z.push(0);
        if !is_running(f) && !crate::storage::file_exists(&z) {
            release(f);
            continue;
        }
        // Each object named parses what follows its name.
        let (mut mk, mut at) = (f, e);
        unsafe { *eaten = at as u32 };
        while at < n.len() {
            let (mut ate, mut it) = (0u32, 0usize);
            let r = unsafe { call_method(mk, 21, &[bc, 0, name.add(at) as usize, &mut ate as *mut u32 as usize, &mut it as *mut usize as usize]) };
            if crate::tracing() {
                let rest = alloc::string::String::from_utf16_lossy(&n[at..]);
                crate::trace(format_args!("MkParseDisplayName: \"{rest}\": {r:#x}, {ate} read"));
            }
            if r != S_OK || ate == 0 {
                release(it);
                release(mk);
                return if r != S_OK { r } else { MK_E_SYNTAX };
            }
            at += ate as usize;
            unsafe { *eaten = at as u32 };
            if it != 0 {
                let c = compose(mk, it);
                release(mk);
                release(it);
                mk = c;
            }
        }
        return unsafe { out(o, mk) };
    }
    MK_E_SYNTAX
}

// ---- Bind contexts ----

#[repr(C)]
struct BindCtx {
    vtbl: *const usize,
    refs: u32,
    bound: Vec<usize>,
    /// BIND_OPTS2 (32 or 48 bytes): its cbStruct is set when it is given.
    opts: [u8; OPTS],
    /// RegisterObjectParam's objects by key (URLMON's bind status
    /// callback is "_BSCB_Holder_").
    params: Vec<(Vec<u16>, usize)>,
}

const OPTS: usize = at(32, 48);

fn new_bind_ctx() -> usize {
    let mut opts = [0u8; OPTS];
    opts[8] = 2; // grfMode: STGM_READWRITE
    Box::into_raw(Box::new(BindCtx { vtbl: BC_VTBL.ptr(), refs: 1, bound: Vec::new(), opts, params: Vec::new() })) as usize
}

unsafe extern "stdcall" fn bc_query(this: *mut BindCtx, iid: *const Guid, o: *mut usize) -> u32 {
    if o.is_null() || iid.is_null() {
        return E_POINTER;
    }
    let g = unsafe { &*iid };
    if *g == IID_IUNKNOWN || *g == IID_IBINDCTX {
        unsafe { (*this).refs += 1 };
        unsafe { out(o, this as usize) }
    } else {
        unsafe { *o = 0 };
        E_NOINTERFACE
    }
}

unsafe extern "stdcall" fn bc_release(this: *mut BindCtx) -> u32 {
    unsafe {
        (*this).refs -= 1;
        let n = (*this).refs;
        if n == 0 {
            let b = Box::from_raw(this);
            for &p in &b.bound {
                release(p);
            }
            for &(_, p) in &b.params {
                release(p);
            }
        }
        n
    }
}

extern "stdcall" fn bc_register_bound(this: &mut BindCtx, p: usize) -> u32 {
    add_ref(p);
    this.bound.push(p);
    S_OK
}

extern "stdcall" fn bc_revoke_bound(this: &mut BindCtx, p: usize) -> u32 {
    match this.bound.iter().position(|&b| b == p) {
        Some(i) => {
            this.bound.remove(i);
            release(p);
            S_OK
        }
        None => MK_E_NOOBJECT,
    }
}

extern "stdcall" fn bc_release_bound(this: &mut BindCtx) -> u32 {
    for p in core::mem::take(&mut this.bound) {
        release(p);
    }
    S_OK
}

unsafe extern "stdcall" fn bc_set_opts(this: &mut BindCtx, p: *const u32) -> u32 {
    if p.is_null() {
        return E_INVALIDARG;
    }
    let n = (unsafe { *p } as usize).min(OPTS);
    if n > 4 {
        unsafe { core::ptr::copy_nonoverlapping((p as *const u8).add(4), this.opts.as_mut_ptr().add(4), n - 4) };
    }
    S_OK
}

unsafe extern "stdcall" fn bc_get_opts(this: &mut BindCtx, p: *mut u32) -> u32 {
    if p.is_null() {
        return E_INVALIDARG;
    }
    let n = (unsafe { *p } as usize).min(OPTS);
    if n > 4 {
        unsafe { core::ptr::copy_nonoverlapping(this.opts.as_ptr().add(4), (p as *mut u8).add(4), n - 4) };
    }
    S_OK
}

unsafe extern "stdcall" fn bc_rot(_this: usize, o: *mut usize) -> u32 {
    unsafe { out(o, rot()) }
}

unsafe extern "stdcall" fn bc_register_param(this: &mut BindCtx, key: *const u16, p: usize) -> u32 {
    if key.is_null() {
        return E_INVALIDARG;
    }
    let k = unsafe { wstr(key) };
    add_ref(p);
    match this.params.iter_mut().find(|(n, _)| *n == k) {
        Some(e) => release(core::mem::replace(&mut e.1, p)),
        None => this.params.push((k, p)),
    }
    S_OK
}

unsafe extern "stdcall" fn bc_get_param(this: &mut BindCtx, key: *const u16, o: *mut usize) -> u32 {
    if o.is_null() {
        return E_POINTER;
    }
    unsafe { *o = 0 };
    if key.is_null() {
        return E_INVALIDARG;
    }
    let k = unsafe { wstr(key) };
    match this.params.iter().find(|(n, _)| *n == k) {
        Some(&(_, p)) => {
            add_ref(p);
            unsafe { *o = p };
            S_OK
        }
        None => E_FAIL,
    }
}

unsafe extern "stdcall" fn bc_enum_param(_this: usize, o: *mut usize) -> u32 {
    if !o.is_null() {
        unsafe { *o = 0 };
    }
    E_NOTIMPL
}

unsafe extern "stdcall" fn bc_revoke_param(this: &mut BindCtx, key: *const u16) -> u32 {
    if key.is_null() {
        return E_INVALIDARG;
    }
    let k = unsafe { wstr(key) };
    match this.params.iter().position(|(n, _)| *n == k) {
        Some(i) => {
            release(this.params.remove(i).1);
            S_OK
        }
        None => S_FALSE,
    }
}

thunk!(__bc_query, bc_query, 3);
thunk!(__bc_addref, add_ref_n, 1);
thunk!(__bc_release, bc_release, 1);
thunk!(__bc_register_bound, bc_register_bound, 2);
thunk!(__bc_revoke_bound, bc_revoke_bound, 2);
thunk!(__bc_release_bound, bc_release_bound, 1);
thunk!(__bc_set_opts, bc_set_opts, 2);
thunk!(__bc_get_opts, bc_get_opts, 2);
thunk!(__bc_rot, bc_rot, 2);
thunk!(__bc_register_param, bc_register_param, 3);
thunk!(__bc_get_param, bc_get_param, 3);
thunk!(__bc_enum_param, bc_enum_param, 2);
thunk!(__bc_revoke_param, bc_revoke_param, 2);

static BC_VTBL: Vtbl<13> = Vtbl([
    __bc_query,
    __bc_addref,
    __bc_release,
    __bc_register_bound,
    __bc_revoke_bound,
    __bc_release_bound,
    __bc_set_opts,
    __bc_get_opts,
    __bc_rot,
    __bc_register_param,
    __bc_get_param,
    __bc_enum_param,
    __bc_revoke_param,
]);

/// CreateBindCtx: a bind context (its options; the objects bound in it
/// released with it).
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CreateBindCtx(_reserved: u32, o: *mut usize) -> u32 {
    unsafe { out(o, new_bind_ctx()) }
}
