//! Structured storage: OLE compound files (StgCreateDocfile,
//! StgOpenStorage and their ILockBytes forms) with IStorage, IStream,
//! IEnumSTATSTG and IRootStorage, and the helpers over them (class IDs,
//! the CompObj stream's format and user type, OleSave, OleLoadFromStream).
//!
//! A document is read whole into a tree in memory (crates/cfb) when it
//! is opened, and written back whole: on the root storage's Commit, and
//! (not transacted) when its last object goes with changes not yet
//! written. Nodes are boxed and never freed before the document, so
//! open streams and storages keep pointing at them whatever is renamed
//! or destroyed.

use alloc::{boxed::Box, string::String, vec, vec::Vec};

use crate::com::{class_value, parse_guid, CoTaskMemAlloc, Guid, IID_IUNKNOWN};
use crate::ole2::{IID_ISEQUENTIALSTREAM, IID_ISTREAM};
use crate::typeinfo::Vtbl;
use crate::{at, call_method, thunk, PTR, E_INVALIDARG, E_NOINTERFACE, E_OUTOFMEMORY, E_POINTER, S_FALSE, S_OK};

pub const IID_ISTORAGE: Guid = Guid::ole(0x0000_000b);
const IID_IENUMSTATSTG: Guid = Guid::ole(0x0000_000d);
const IID_IROOTSTORAGE: Guid = Guid::ole(0x0000_0012);
const IID_IPERSISTSTREAM: Guid = Guid::ole(0x0000_0109);

const STG_E_INVALIDFUNCTION: u32 = 0x8003_0001;
const STG_E_FILENOTFOUND: u32 = 0x8003_0002;
const STG_E_PATHNOTFOUND: u32 = 0x8003_0003;
const STG_E_ACCESSDENIED: u32 = 0x8003_0005;
const STG_E_INVALIDPOINTER: u32 = 0x8003_0009;
const STG_E_WRITEFAULT: u32 = 0x8003_001d;
const STG_E_READFAULT: u32 = 0x8003_001e;
const STG_E_SHAREVIOLATION: u32 = 0x8003_0020;
const STG_E_FILEALREADYEXISTS: u32 = 0x8003_0050;
const STG_E_INVALIDPARAMETER: u32 = 0x8003_0057;
const STG_E_INVALIDNAME: u32 = 0x8003_00fc;
const STG_E_INVALIDFLAG: u32 = 0x8003_00ff;
const STG_E_DOCFILECORRUPT: u32 = 0x8003_0109;
const MK_E_CANTOPENFILE: u32 = 0x8004_01ea;
const MK_E_INVALIDEXTENSION: u32 = 0x8004_01e6;
const REGDB_E_CLASSNOTREG: u32 = 0x8004_0154;

const STGM_READWRITE: u32 = 2;
const STGM_SHARE_EXCLUSIVE: u32 = 0x10;
const STGM_CREATE: u32 = 0x1000;
const STGM_TRANSACTED: u32 = 0x1_0000;
const STGM_CONVERT: u32 = 0x2_0000;
const STGM_DELETEONRELEASE: u32 = 0x0400_0000;

const STGTY_STORAGE: u32 = 1;
const STGTY_STREAM: u32 = 2;
const STATFLAG_NONAME: u32 = 1;

const GENERIC_READ: u32 = 0x8000_0000;
const GENERIC_WRITE: u32 = 0x4000_0000;
const OPEN_EXISTING: u32 = 3;
const CREATE_ALWAYS: u32 = 2;
const INVALID_HANDLE: u32 = u32::MAX;

unsafe extern "stdcall" {
    #[link_name = "W32KERN.CreateFileW"]
    fn CreateFileW(name: *const u16, access: u32, share: u32, sa: usize, disp: u32, flags: u32, tmpl: u32) -> u32;
    #[link_name = "W32KERN.ReadFile"]
    fn ReadFile(h: u32, buf: *mut u8, n: u32, done: *mut u32, ov: usize) -> i32;
    #[link_name = "W32KERN.WriteFile"]
    fn WriteFile(h: u32, buf: *const u8, n: u32, done: *mut u32, ov: usize) -> i32;
    #[link_name = "W32KERN.GetFileSize"]
    fn GetFileSize(h: u32, hi: *mut u32) -> u32;
    #[link_name = "W32KERN.CloseHandle"]
    fn CloseHandle(h: u32) -> i32;
    #[link_name = "W32KERN.GetFileAttributesW"]
    fn GetFileAttributesW(name: *const u16) -> u32;
    #[link_name = "W32KERN.DeleteFileW"]
    fn DeleteFileW(name: *const u16) -> i32;
    #[link_name = "W32KERN.GetTempPathW"]
    fn GetTempPathW(n: u32, buf: *mut u16) -> u32;
    #[link_name = "W32KERN.GetTempFileNameW"]
    fn GetTempFileNameW(dir: *const u16, prefix: *const u16, unique: u32, out: *mut u16) -> u32;
    #[link_name = "W32KERN.GetLastError"]
    fn GetLastError() -> u32;
    #[link_name = "W32KERN.GetSystemTimeAsFileTime"]
    fn GetSystemTimeAsFileTime(ft: *mut u64);
    #[link_name = "W32USER.GetClipboardFormatNameA"]
    fn GetClipboardFormatNameA(cf: u32, buf: *mut u8, n: i32) -> i32;
    #[link_name = "W32USER.RegisterClipboardFormatA"]
    pub fn RegisterClipboardFormatA(name: *const u8) -> u32;
}

fn now() -> u64 {
    let mut t = 0u64;
    unsafe { GetSystemTimeAsFileTime(&mut t) };
    t
}

fn tracing() -> bool {
    crate::tracing()
}

/// A NUL-terminated wide string (without its NUL).
unsafe fn wstr(p: *const u16) -> Vec<u16> {
    let mut v = Vec::new();
    if !p.is_null() {
        let mut i = 0;
        while unsafe { *p.add(i) } != 0 {
            v.push(unsafe { *p.add(i) });
            i += 1;
        }
    }
    v
}

fn zero(s: &[u16]) -> Vec<u16> {
    let mut v = s.to_vec();
    v.push(0);
    v
}

fn show(s: &[u16]) -> String {
    String::from_utf16_lossy(s)
}

/// Names compare as the format sorts them: case blind.
fn upper(c: u16) -> u16 {
    if (b'a' as u16..=b'z' as u16).contains(&c) || (0xe0..=0xfe).contains(&c) && c != 0xf7 { c - 32 } else { c }
}

fn same_name(a: &[u16], b: &[u16]) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(&x, &y)| upper(x) == upper(y))
}

/// An element's name as the format allows: 1 to 31 characters, none of
/// `\ / : !`.
fn name_ok(n: &[u16]) -> bool {
    !n.is_empty() && n.len() <= 31 && !n.iter().any(|&c| matches!(c, 0x5c | 0x2f | 0x3a | 0x21))
}

// ---- The document ----

#[derive(Clone)]
struct Node {
    name: Vec<u16>,
    storage: bool,
    clsid: [u8; 16],
    bits: u32,
    /// Creation, access and modification times (FILETIMEs).
    times: [u64; 3],
    kids: Vec<Box<Node>>,
    data: Vec<u8>,
}

impl Node {
    fn new(name: &[u16], storage: bool) -> Box<Node> {
        let t = now();
        Box::new(Node { name: name.to_vec(), storage, clsid: [0; 16], bits: 0, times: [t, t, t], kids: Vec::new(), data: Vec::new() })
    }

    fn find(&self, name: &[u16]) -> Option<usize> {
        self.kids.iter().position(|k| same_name(&k.name, name))
    }
}

fn from_cfb(name: &[u16], st: &cfb::Storage) -> Box<Node> {
    let mut n = Node::new(name, true);
    n.clsid = st.clsid;
    n.times = [0; 3];
    for (k, d) in &st.streams {
        let mut s = Node::new(&k.encode_utf16().collect::<Vec<_>>(), false);
        s.data = d.clone();
        s.times = [0; 3];
        n.kids.push(s);
    }
    for (k, s) in &st.storages {
        n.kids.push(from_cfb(&k.encode_utf16().collect::<Vec<_>>(), s));
    }
    n
}

fn to_cfb(n: &Node) -> cfb::Storage {
    let mut st = cfb::Storage { clsid: n.clsid, ..Default::default() };
    for k in &n.kids {
        let name = show(&k.name);
        if k.storage {
            st.storages.insert(name, to_cfb(k));
        } else {
            st.streams.insert(name, k.data.clone());
        }
    }
    st
}

enum Backing {
    /// A temporary document nobody named (StgCreateDocfile(NULL)): its
    /// name is a temporary file's, written only if committed.
    File(Vec<u16>),
    /// An ILockBytes (held).
    Bytes(usize),
}

struct Doc {
    root: Box<Node>,
    backing: Backing,
    /// Objects (storages, streams) that point into the document.
    refs: u32,
    dirty: bool,
    writable: bool,
    transacted: bool,
    delete: bool,
    mode: u32,
    /// What a transacted document's Revert goes back to.
    snapshot: Option<Box<Node>>,
    /// Destroyed and replaced nodes, which open objects may point at.
    dead: Vec<Box<Node>>,
}

fn new_doc(root: Box<Node>, backing: Backing, mode: u32) -> *mut Doc {
    let writable = mode & 3 != 0;
    let transacted = mode & STGM_TRANSACTED != 0;
    let snapshot = (writable && transacted).then(|| root.clone());
    Box::into_raw(Box::new(Doc {
        root,
        backing,
        refs: 0,
        dirty: false,
        writable,
        transacted,
        delete: mode & STGM_DELETEONRELEASE != 0,
        mode,
        snapshot,
        dead: Vec::new(),
    }))
}

/// The document's bytes written where it came from.
fn flush(d: &mut Doc) -> u32 {
    if !d.writable {
        return S_OK;
    }
    let bytes = cfb::write(&to_cfb(&d.root));
    let r = match &d.backing {
        Backing::File(path) => write_file(path, &bytes),
        Backing::Bytes(lb) => unsafe {
            let mut done = 0u32;
            crate::invoke::u64_call(*lb, 6, bytes.len() as u64, &[]);
            let r = crate::invoke::u64_call(*lb, 4, 0, &[bytes.as_ptr() as usize, bytes.len(), &mut done as *mut u32 as usize]);
            call_method(*lb, 5, &[]);
            r
        },
    };
    if tracing() {
        let name = match &d.backing {
            Backing::File(p) => show(p),
            Backing::Bytes(_) => String::from("(ILockBytes)"),
        };
        crate::trace(format_args!("storage: wrote {} bytes to {name}: {r:#x}", bytes.len()));
    }
    if r == S_OK {
        d.dirty = false;
        if d.transacted {
            d.snapshot = Some(d.root.clone());
        }
    }
    r
}

fn doc_add(d: *mut Doc) {
    unsafe { (*d).refs += 1 };
}

fn doc_release(d: *mut Doc) {
    unsafe {
        (*d).refs -= 1;
        if (*d).refs != 0 {
            return;
        }
        let doc = Box::from_raw(d);
        let mut doc = doc;
        if doc.dirty && !doc.transacted && !doc.delete {
            flush(&mut doc);
        }
        match &doc.backing {
            Backing::File(p) if doc.delete => {
                DeleteFileW(zero(p).as_ptr());
            }
            Backing::Bytes(lb) => {
                call_method(*lb, 2, &[]);
            }
            _ => {}
        }
    }
}

fn write_file(path: &[u16], bytes: &[u8]) -> u32 {
    let h = unsafe { CreateFileW(zero(path).as_ptr(), GENERIC_WRITE, 0, 0, CREATE_ALWAYS, 0x80, 0) };
    if h == INVALID_HANDLE {
        return win_error(unsafe { GetLastError() });
    }
    let mut done = 0;
    let ok = unsafe { WriteFile(h, bytes.as_ptr(), bytes.len() as u32, &mut done, 0) } != 0 && done as usize == bytes.len();
    unsafe { CloseHandle(h) };
    if ok { S_OK } else { STG_E_WRITEFAULT }
}

/// A file's bytes, or the error opening it.
pub fn read_file(path: &[u16]) -> Result<Vec<u8>, u32> {
    let h = unsafe { CreateFileW(zero(path).as_ptr(), GENERIC_READ, 3, 0, OPEN_EXISTING, 0x80, 0) };
    if h == INVALID_HANDLE {
        return Err(win_error(unsafe { GetLastError() }));
    }
    let size = unsafe { GetFileSize(h, core::ptr::null_mut()) };
    let mut v = vec![0u8; size as usize];
    let mut got = 0;
    let ok = unsafe { ReadFile(h, v.as_mut_ptr(), size, &mut got, 0) } != 0;
    unsafe { CloseHandle(h) };
    if !ok {
        return Err(STG_E_READFAULT);
    }
    v.truncate(got as usize);
    Ok(v)
}

fn win_error(e: u32) -> u32 {
    match e {
        2 => STG_E_FILENOTFOUND,
        3 => STG_E_PATHNOTFOUND,
        5 => STG_E_ACCESSDENIED,
        32 | 33 => STG_E_SHAREVIOLATION,
        80 | 183 => STG_E_FILEALREADYEXISTS,
        _ => 0x8007_0000 | (e & 0xffff),
    }
}

/// A compound file's tree from its bytes.
fn parse(d: &[u8]) -> Result<Box<Node>, u32> {
    if d.len() < 8 || d[..8] != [0xD0, 0xCF, 0x11, 0xE0, 0xA1, 0xB1, 0x1A, 0xE1] {
        // Not a compound file (what Windows answers).
        return Err(STG_E_FILEALREADYEXISTS);
    }
    let st = cfb::read(d).ok_or(STG_E_DOCFILECORRUPT)?;
    Ok(from_cfb(&"Root Entry".encode_utf16().collect::<Vec<_>>(), &st))
}

fn lockbytes_bytes(lb: usize) -> Result<Vec<u8>, u32> {
    let mut stat = [0u64; STAT / 8];
    let r = unsafe { call_method(lb, 9, &[stat.as_mut_ptr() as usize, STATFLAG_NONAME as usize]) };
    if r != S_OK {
        return Err(r);
    }
    let size = stat[at(8, 16) / 8] as u32;
    let mut v = vec![0u8; size as usize];
    let mut got = 0u32;
    let r = unsafe { crate::invoke::u64_call(lb, 3, 0, &[v.as_mut_ptr() as usize, size as usize, &mut got as *mut u32 as usize]) };
    if r != S_OK {
        return Err(r);
    }
    v.truncate(got as usize);
    Ok(v)
}

// ---- STATSTG ----

/// STATSTG's size: the name's and the type's fields are a pointer long.
const STAT: usize = at(72, 80);

/// STATSTG: the name (CoTaskMemAlloc'd unless NONAME), type,
/// size, times, mode, class and state bits.
unsafe fn put_stat(p: *mut u8, name: Option<&[u16]>, ty: u32, size: u64, times: [u64; 3], mode: u32, clsid: [u8; 16], bits: u32) -> u32 {
    if p.is_null() {
        return STG_E_INVALIDPOINTER;
    }
    let mut name_ptr = 0usize;
    if let Some(n) = name {
        let q = CoTaskMemAlloc((n.len() + 1) * 2) as *mut u16;
        if q.is_null() {
            return E_OUTOFMEMORY;
        }
        unsafe {
            core::ptr::copy_nonoverlapping(n.as_ptr(), q, n.len());
            *q.add(n.len()) = 0;
        }
        name_ptr = q as usize;
    }
    unsafe {
        core::ptr::write_bytes(p, 0, STAT);
        (p as *mut usize).write_unaligned(name_ptr);
        (p.add(PTR) as *mut u32).write_unaligned(ty);
        let p = p.add(2 * PTR - 8);
        (p.add(8) as *mut u64).write_unaligned(size);
        (p.add(16) as *mut u64).write_unaligned(times[2]);
        (p.add(24) as *mut u64).write_unaligned(times[0]);
        (p.add(32) as *mut u64).write_unaligned(times[1]);
        (p.add(40) as *mut u32).write_unaligned(mode);
        core::ptr::copy_nonoverlapping(clsid.as_ptr(), p.add(48), 16);
        (p.add(64) as *mut u32).write_unaligned(bits);
    }
    S_OK
}

unsafe fn out(p: *mut usize, v: usize) -> u32 {
    if p.is_null() {
        return E_POINTER;
    }
    unsafe { *p = v };
    S_OK
}

extern "stdcall" fn add_ref_n(this: *mut u32) -> u32 {
    unsafe {
        let refs = this.add(PTR / 4);
        *refs += 1;
        *refs
    }
}

// ---- IStorage ----

#[repr(C)]
struct Stg {
    vtbl: *const usize,
    refs: u32,
    /// IRootStorage (the root storage's).
    root_vtbl: *const usize,
    doc: *mut Doc,
    node: *mut Node,
    writable: bool,
    is_root: bool,
}

impl Stg {
    fn doc(&self) -> &mut Doc {
        unsafe { &mut *self.doc }
    }
    fn node(&self) -> &mut Node {
        unsafe { &mut *self.node }
    }
}

fn new_stg(doc: *mut Doc, node: *mut Node, writable: bool, is_root: bool) -> usize {
    doc_add(doc);
    Box::into_raw(Box::new(Stg { vtbl: STG_VTBL.ptr(), refs: 1, root_vtbl: ROOT_VTBL.ptr(), doc, node, writable, is_root })) as usize
}

unsafe extern "stdcall" fn stg_query(this: *mut Stg, iid: *const Guid, o: *mut usize) -> u32 {
    if o.is_null() || iid.is_null() {
        return E_POINTER;
    }
    let g = unsafe { &*iid };
    let p = if *g == IID_IUNKNOWN || *g == IID_ISTORAGE {
        this as usize
    } else if *g == IID_IROOTSTORAGE && unsafe { (*this).is_root } {
        unsafe { &(*this).root_vtbl as *const *const usize as usize }
    } else {
        unsafe { *o = 0 };
        return E_NOINTERFACE;
    };
    unsafe { (*this).refs += 1 };
    unsafe { out(o, p) }
}

unsafe extern "stdcall" fn stg_release(this: *mut Stg) -> u32 {
    unsafe {
        (*this).refs -= 1;
        let n = (*this).refs;
        if n == 0 {
            let doc = (*this).doc;
            drop(Box::from_raw(this));
            doc_release(doc);
        }
        n
    }
}

/// A child's mode: writable only in a writable storage.
fn child_writable(s: &Stg, mode: u32) -> Result<bool, u32> {
    let w = mode & 3 != 0;
    if w && !s.writable {
        return Err(STG_E_ACCESSDENIED);
    }
    Ok(w)
}

/// Make the child `name` (a stream or storage) for CreateStream or
/// CreateStorage: an existing one replaced (STGM_CREATE) or an error.
fn create_child(s: &Stg, name: *const u16, mode: u32, storage: bool) -> Result<*mut Node, u32> {
    if !s.writable {
        return Err(STG_E_ACCESSDENIED);
    }
    let n = unsafe { wstr(name) };
    if !name_ok(&n) {
        return Err(STG_E_INVALIDNAME);
    }
    let doc = s.doc();
    let node = s.node();
    if let Some(i) = node.find(&n) {
        if mode & STGM_CREATE == 0 {
            return Err(STG_E_FILEALREADYEXISTS);
        }
        if node.kids[i].storage == storage && !storage {
            // A stream emptied where it is (others may have it open).
            let k = &mut node.kids[i];
            k.data.clear();
            k.times[2] = now();
            doc.dirty = true;
            return Ok(&mut **k as *mut Node);
        }
        let old = node.kids.remove(i);
        doc.dead.push(old);
    }
    node.kids.push(Node::new(&n, storage));
    node.times[2] = now();
    doc.dirty = true;
    Ok(&mut **node.kids.last_mut().unwrap() as *mut Node)
}

unsafe extern "stdcall" fn stg_create_stream(this: &mut Stg, name: *const u16, mode: u32, _r1: u32, _r2: u32, o: *mut usize) -> u32 {
    if o.is_null() {
        return STG_E_INVALIDPOINTER;
    }
    unsafe { *o = 0 };
    let r = create_child(this, name, mode, false);
    if tracing() {
        crate::trace(format_args!("IStorage::CreateStream {} {mode:#x}: {}", show(&unsafe { wstr(name) }), r.is_ok()));
    }
    match r {
        Ok(n) => unsafe { out(o, new_stm(this.doc, n, true)) },
        Err(e) => e,
    }
}

unsafe extern "stdcall" fn stg_open_stream(this: &mut Stg, name: *const u16, _r1: usize, mode: u32, _r2: u32, o: *mut usize) -> u32 {
    if o.is_null() {
        return STG_E_INVALIDPOINTER;
    }
    unsafe { *o = 0 };
    let n = unsafe { wstr(name) };
    let found = this.node().find(&n).filter(|&i| !this.node().kids[i].storage);
    if tracing() {
        crate::trace(format_args!("IStorage::OpenStream {} {mode:#x}: {}", show(&n), found.is_some()));
    }
    let Some(i) = found else { return STG_E_FILENOTFOUND };
    let w = match child_writable(this, mode) {
        Ok(w) => w,
        Err(e) => return e,
    };
    let node = &mut *this.node().kids[i] as *mut Node;
    unsafe { out(o, new_stm(this.doc, node, w)) }
}

unsafe extern "stdcall" fn stg_create_storage(this: &mut Stg, name: *const u16, mode: u32, _r1: u32, _r2: u32, o: *mut usize) -> u32 {
    if o.is_null() {
        return STG_E_INVALIDPOINTER;
    }
    unsafe { *o = 0 };
    let r = create_child(this, name, mode, true);
    if tracing() {
        crate::trace(format_args!("IStorage::CreateStorage {} {mode:#x}: {}", show(&unsafe { wstr(name) }), r.is_ok()));
    }
    match r {
        Ok(n) => unsafe { out(o, new_stg(this.doc, n, true, false)) },
        Err(e) => e,
    }
}

unsafe extern "stdcall" fn stg_open_storage(this: &mut Stg, name: *const u16, _prio: usize, mode: u32, _snb: usize, _r: u32, o: *mut usize) -> u32 {
    if o.is_null() {
        return STG_E_INVALIDPOINTER;
    }
    unsafe { *o = 0 };
    let n = unsafe { wstr(name) };
    let found = this.node().find(&n).filter(|&i| this.node().kids[i].storage);
    if tracing() {
        crate::trace(format_args!("IStorage::OpenStorage {} {mode:#x}: {}", show(&n), found.is_some()));
    }
    let Some(i) = found else { return STG_E_FILENOTFOUND };
    let w = match child_writable(this, mode) {
        Ok(w) => w,
        Err(e) => return e,
    };
    let node = &mut *this.node().kids[i] as *mut Node;
    unsafe { out(o, new_stg(this.doc, node, w, false)) }
}

/// Copy `n`'s elements into the storage `dest` (any IStorage) through its
/// methods, but those named in `skip` and, by `no_streams` and
/// `no_storages`, those kinds.
unsafe fn copy_into(n: &Node, dest: usize, skip: &[Vec<u16>], no_streams: bool, no_storages: bool) -> u32 {
    let mode = STGM_CREATE | STGM_READWRITE | STGM_SHARE_EXCLUSIVE;
    for k in &n.kids {
        if skip.iter().any(|s| same_name(s, &k.name)) {
            continue;
        }
        let name = zero(&k.name);
        let mut o = 0usize;
        if k.storage {
            if no_storages {
                continue;
            }
            let r = unsafe { call_method(dest, 5, &[name.as_ptr() as usize, mode as usize, 0, 0, &mut o as *mut usize as usize]) };
            if r != S_OK {
                return r;
            }
            let r = unsafe { set_up_storage(k, o) };
            unsafe { call_method(o, 2, &[]) };
            if r != S_OK {
                return r;
            }
        } else {
            if no_streams {
                continue;
            }
            let r = unsafe { call_method(dest, 3, &[name.as_ptr() as usize, mode as usize, 0, 0, &mut o as *mut usize as usize]) };
            if r != S_OK {
                return r;
            }
            let mut done = 0u32;
            let r = unsafe { call_method(o, 4, &[k.data.as_ptr() as usize, k.data.len() as usize, &mut done as *mut u32 as usize]) };
            unsafe { call_method(o, 2, &[]) };
            if r != S_OK {
                return r;
            }
        }
    }
    S_OK
}

/// A storage `dest` made like `n`: its class, state bits and elements.
unsafe fn set_up_storage(n: &Node, dest: usize) -> u32 {
    unsafe {
        call_method(dest, 15, &[n.clsid.as_ptr() as usize]);
        call_method(dest, 16, &[n.bits as usize, u32::MAX as usize]);
        copy_into(n, dest, &[], false, false)
    }
}

/// An SNB's names (a NULL-terminated array of strings).
unsafe fn snb_names(snb: usize) -> Vec<Vec<u16>> {
    let mut v = Vec::new();
    if snb != 0 {
        let mut p = snb as *const usize;
        while unsafe { *p } != 0 {
            v.push(unsafe { wstr(*p as *const u16) });
            p = unsafe { p.add(1) };
        }
    }
    v
}

unsafe extern "stdcall" fn stg_copy_to(this: &mut Stg, n_iid: u32, iids: *const Guid, snb: usize, dest: usize) -> u32 {
    if dest == 0 {
        return STG_E_INVALIDPOINTER;
    }
    let (mut no_streams, mut no_storages) = (false, false);
    for i in 0..n_iid as usize {
        let g = unsafe { &*iids.add(i) };
        no_streams |= *g == IID_ISTREAM;
        no_storages |= *g == IID_ISTORAGE;
    }
    let skip = unsafe { snb_names(snb) };
    // A copy first: `dest` may be in this document.
    let src = this.node().clone();
    if tracing() {
        crate::trace(format_args!("IStorage::CopyTo {} elements", src.kids.len()));
    }
    unsafe {
        call_method(dest, 15, &[src.clsid.as_ptr() as usize]);
        copy_into(&src, dest, &skip, no_streams, no_storages)
    }
}

unsafe extern "stdcall" fn stg_move_element_to(this: &mut Stg, name: *const u16, dest: usize, new_name: *const u16, flags: u32) -> u32 {
    if dest == 0 {
        return STG_E_INVALIDPOINTER;
    }
    let n = unsafe { wstr(name) };
    let Some(i) = this.node().find(&n) else { return STG_E_FILENOTFOUND };
    if flags == 0 && !this.writable {
        return STG_E_ACCESSDENIED;
    }
    let mut k = this.node().kids[i].clone();
    k.name = unsafe { wstr(new_name) };
    let mut holder = Node::new(&[], true);
    holder.kids.push(k);
    let r = unsafe { copy_into(&holder, dest, &[], false, false) };
    if r == S_OK && flags == 0 {
        // STGMOVE_MOVE: gone from here.
        if let Some(i) = this.node().find(&n) {
            let old = this.node().kids.remove(i);
            this.doc().dead.push(old);
            this.doc().dirty = true;
        }
    }
    r
}

unsafe extern "stdcall" fn stg_commit(this: &mut Stg, _flags: u32) -> u32 {
    if !this.is_root || !this.writable {
        return S_OK;
    }
    let doc = this.doc();
    if !doc.dirty && !doc.transacted {
        return S_OK;
    }
    flush(doc)
}

unsafe extern "stdcall" fn stg_revert(this: &mut Stg) -> u32 {
    if !this.is_root {
        return S_OK;
    }
    let doc = this.doc();
    if let Some(snap) = &doc.snapshot {
        // Open objects keep the nodes they had (now not in the tree).
        let kids = core::mem::take(&mut doc.root.kids);
        let mut holder = Node::new(&[], true);
        holder.kids = kids;
        doc.dead.push(holder);
        doc.root.kids = snap.kids.clone();
        doc.root.clsid = snap.clsid;
        doc.root.bits = snap.bits;
        doc.dirty = false;
    }
    S_OK
}

unsafe extern "stdcall" fn stg_enum_elements(this: &mut Stg, _r1: u32, _r2: usize, _r3: u32, o: *mut usize) -> u32 {
    if o.is_null() {
        return STG_E_INVALIDPOINTER;
    }
    let items: Vec<Item> = this
        .node()
        .kids
        .iter()
        .map(|k| Item {
            name: k.name.clone(),
            ty: if k.storage { STGTY_STORAGE } else { STGTY_STREAM },
            size: k.data.len() as u64,
            times: k.times,
            clsid: k.clsid,
            bits: k.bits,
        })
        .collect();
    if tracing() {
        crate::trace(format_args!("IStorage::EnumElements: {}", items.len()));
    }
    unsafe { out(o, new_enum(items, 0)) }
}

unsafe extern "stdcall" fn stg_destroy_element(this: &mut Stg, name: *const u16) -> u32 {
    if !this.writable {
        return STG_E_ACCESSDENIED;
    }
    let n = unsafe { wstr(name) };
    let Some(i) = this.node().find(&n) else { return STG_E_FILENOTFOUND };
    let old = this.node().kids.remove(i);
    this.doc().dead.push(old);
    this.doc().dirty = true;
    S_OK
}

unsafe extern "stdcall" fn stg_rename_element(this: &mut Stg, old: *const u16, new: *const u16) -> u32 {
    if !this.writable {
        return STG_E_ACCESSDENIED;
    }
    let (o, n) = unsafe { (wstr(old), wstr(new)) };
    if !name_ok(&n) {
        return STG_E_INVALIDNAME;
    }
    let Some(i) = this.node().find(&o) else { return STG_E_FILENOTFOUND };
    if this.node().find(&n).is_some_and(|j| j != i) {
        return STG_E_FILEALREADYEXISTS;
    }
    this.node().kids[i].name = n;
    this.doc().dirty = true;
    S_OK
}

unsafe extern "stdcall" fn stg_set_element_times(this: &mut Stg, name: *const u16, c: *const u64, a: *const u64, m: *const u64) -> u32 {
    let n = unsafe { wstr(name) };
    let node = if n.is_empty() {
        this.node()
    } else {
        let Some(i) = this.node().find(&n) else { return STG_E_FILENOTFOUND };
        &mut *this.node().kids[i]
    };
    for (slot, p) in [c, a, m].into_iter().enumerate() {
        if !p.is_null() {
            node.times[slot] = unsafe { p.read_unaligned() };
        }
    }
    S_OK
}

unsafe extern "stdcall" fn stg_set_class(this: &mut Stg, clsid: *const u8) -> u32 {
    if !this.writable {
        return STG_E_ACCESSDENIED;
    }
    let mut g = [0u8; 16];
    if !clsid.is_null() {
        unsafe { core::ptr::copy_nonoverlapping(clsid, g.as_mut_ptr(), 16) };
    }
    if this.node().clsid != g {
        this.node().clsid = g;
        this.doc().dirty = true;
    }
    S_OK
}

unsafe extern "stdcall" fn stg_set_state_bits(this: &mut Stg, bits: u32, mask: u32) -> u32 {
    let n = this.node();
    n.bits = (n.bits & !mask) | (bits & mask);
    S_OK
}

unsafe extern "stdcall" fn stg_stat(this: &mut Stg, p: *mut u8, flag: u32) -> u32 {
    let n = this.node();
    let name = if flag & STATFLAG_NONAME != 0 {
        None
    } else if this.is_root {
        match &this.doc().backing {
            Backing::File(path) => Some(path.clone()),
            Backing::Bytes(_) => Some(Vec::new()),
        }
    } else {
        Some(n.name.clone())
    };
    let mode = if this.is_root { this.doc().mode } else if this.writable { STGM_READWRITE | STGM_SHARE_EXCLUSIVE } else { STGM_SHARE_EXCLUSIVE };
    unsafe { put_stat(p, name.as_deref(), STGTY_STORAGE, 0, n.times, mode, n.clsid, n.bits) }
}

thunk!(__sto_stg_query, stg_query, 3);
thunk!(__sto_stg_addref, add_ref_n, 1);
thunk!(__sto_stg_release, stg_release, 1);
thunk!(__sto_stg_create_stream, stg_create_stream, 6);
thunk!(__sto_stg_open_stream, stg_open_stream, 6);
thunk!(__sto_stg_create_storage, stg_create_storage, 6);
thunk!(__sto_stg_open_storage, stg_open_storage, 7);
thunk!(__sto_stg_copy_to, stg_copy_to, 5);
thunk!(__sto_stg_move_element_to, stg_move_element_to, 5);
thunk!(__sto_stg_commit, stg_commit, 2);
thunk!(__sto_stg_revert, stg_revert, 1);
thunk!(__sto_stg_enum_elements, stg_enum_elements, 5);
thunk!(__sto_stg_destroy_element, stg_destroy_element, 2);
thunk!(__sto_stg_rename_element, stg_rename_element, 3);
thunk!(__sto_stg_set_element_times, stg_set_element_times, 5);
thunk!(__sto_stg_set_class, stg_set_class, 2);
thunk!(__sto_stg_set_state_bits, stg_set_state_bits, 3);
thunk!(__sto_stg_stat, stg_stat, 3);

static STG_VTBL: Vtbl<18> = Vtbl([
    __sto_stg_query,
    __sto_stg_addref,
    __sto_stg_release,
    __sto_stg_create_stream,
    __sto_stg_open_stream,
    __sto_stg_create_storage,
    __sto_stg_open_storage,
    __sto_stg_copy_to,
    __sto_stg_move_element_to,
    __sto_stg_commit,
    __sto_stg_revert,
    __sto_stg_enum_elements,
    __sto_stg_destroy_element,
    __sto_stg_rename_element,
    __sto_stg_set_element_times,
    __sto_stg_set_class,
    __sto_stg_set_state_bits,
    __sto_stg_stat,
]);

// ---- IRootStorage (the root storage's second interface) ----

/// The storage an IRootStorage pointer belongs to.
fn root_owner(this: *mut u32) -> *mut Stg {
    unsafe { (this as *mut u8).sub(core::mem::offset_of!(Stg, root_vtbl)) as *mut Stg }
}

unsafe extern "stdcall" fn rs_query(this: *mut u32, iid: *const Guid, o: *mut usize) -> u32 {
    unsafe { stg_query(root_owner(this), iid, o) }
}

unsafe extern "stdcall" fn rs_addref(this: *mut u32) -> u32 {
    add_ref_n(root_owner(this) as *mut u32)
}

unsafe extern "stdcall" fn rs_release(this: *mut u32) -> u32 {
    unsafe { stg_release(root_owner(this)) }
}

/// SwitchToFile(name): the document from now on in `name`, written there
/// at once.
unsafe extern "stdcall" fn rs_switch_to_file(this: *mut u32, name: *const u16) -> u32 {
    let s = unsafe { &mut *root_owner(this) };
    let n = unsafe { wstr(name) };
    if tracing() {
        crate::trace(format_args!("IRootStorage::SwitchToFile {}", show(&n)));
    }
    if n.is_empty() {
        return STG_E_INVALIDNAME;
    }
    let doc = s.doc();
    let bytes = cfb::write(&to_cfb(&doc.root));
    let r = write_file(&n, &bytes);
    if r == S_OK {
        if let Backing::Bytes(lb) = doc.backing {
            unsafe { call_method(lb, 2, &[]) };
        }
        doc.backing = Backing::File(n);
        doc.delete = false;
        doc.writable = true;
        doc.dirty = false;
    }
    r
}

thunk!(__sto_rs_query, rs_query, 3);
thunk!(__sto_rs_addref, rs_addref, 1);
thunk!(__sto_rs_release, rs_release, 1);
thunk!(__sto_rs_switch_to_file, rs_switch_to_file, 2);

static ROOT_VTBL: Vtbl<4> = Vtbl([__sto_rs_query, __sto_rs_addref, __sto_rs_release, __sto_rs_switch_to_file]);

// ---- IStream on a stream element ----

#[repr(C)]
struct Stm {
    vtbl: *const usize,
    refs: u32,
    doc: *mut Doc,
    node: *mut Node,
    pos: u64,
    writable: bool,
}

impl Stm {
    fn node(&self) -> &mut Node {
        unsafe { &mut *self.node }
    }
}

fn new_stm(doc: *mut Doc, node: *mut Node, writable: bool) -> usize {
    doc_add(doc);
    Box::into_raw(Box::new(Stm { vtbl: STM_VTBL.ptr(), refs: 1, doc, node, pos: 0, writable })) as usize
}

unsafe extern "stdcall" fn stm_query(this: *mut Stm, iid: *const Guid, o: *mut usize) -> u32 {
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

unsafe extern "stdcall" fn stm_release(this: *mut Stm) -> u32 {
    unsafe {
        (*this).refs -= 1;
        let n = (*this).refs;
        if n == 0 {
            let doc = (*this).doc;
            drop(Box::from_raw(this));
            doc_release(doc);
        }
        n
    }
}

unsafe extern "stdcall" fn stm_read(this: &mut Stm, buf: *mut u8, n: u32, got: *mut u32) -> u32 {
    if buf.is_null() && n != 0 {
        return STG_E_INVALIDPOINTER;
    }
    let data = &this.node().data;
    let at = (this.pos as usize).min(data.len());
    let k = (n as usize).min(data.len() - at);
    unsafe { core::ptr::copy_nonoverlapping(data.as_ptr().add(at), buf, k) };
    this.pos += k as u64;
    if !got.is_null() {
        unsafe { *got = k as u32 };
    }
    S_OK
}

unsafe extern "stdcall" fn stm_write(this: &mut Stm, buf: *const u8, n: u32, done: *mut u32) -> u32 {
    if buf.is_null() && n != 0 {
        return STG_E_INVALIDPOINTER;
    }
    if !this.writable {
        return STG_E_ACCESSDENIED;
    }
    let at = this.pos as usize;
    let end = at + n as usize;
    let node = this.node();
    if node.data.len() < end {
        node.data.resize(end, 0);
    }
    unsafe { core::ptr::copy_nonoverlapping(buf, node.data.as_mut_ptr().add(at), n as usize) };
    node.times[2] = now();
    this.pos = end as u64;
    unsafe { (*this.doc).dirty = true };
    if !done.is_null() {
        unsafe { *done = n };
    }
    S_OK
}

unsafe extern "stdcall" fn stm_seek(this: &mut Stm, by: u64, origin: u32, newpos: *mut u64) -> u32 {
    let base = match origin {
        0 => 0i64,
        1 => this.pos as i64,
        2 => this.node().data.len() as i64,
        _ => return STG_E_INVALIDFUNCTION,
    };
    let p = base + by as i64;
    if !(0..=u32::MAX as i64).contains(&p) {
        return STG_E_INVALIDFUNCTION;
    }
    this.pos = p as u64;
    if !newpos.is_null() {
        unsafe { newpos.write_unaligned(p as u64) };
    }
    S_OK
}

unsafe extern "stdcall" fn stm_set_size(this: &mut Stm, size: u64) -> u32 {
    if !this.writable {
        return STG_E_ACCESSDENIED;
    }
    if size > u32::MAX as u64 {
        return 0x8003_0070; // STG_E_MEDIUMFULL
    }
    this.node().data.resize(size as usize, 0);
    unsafe { (*this.doc).dirty = true };
    S_OK
}

unsafe extern "stdcall" fn stm_copy_to(this: &mut Stm, dst: usize, n: u64, rd: *mut u64, wr: *mut u64) -> u32 {
    let want = n.min(u32::MAX as u64) as usize;
    let data = &this.node().data;
    let at = (this.pos as usize).min(data.len());
    let k = want.min(data.len() - at);
    let chunk = data[at..at + k].to_vec();
    this.pos += k as u64;
    let mut done = 0u32;
    let r = unsafe { call_method(dst, 4, &[chunk.as_ptr() as usize, k, &mut done as *mut u32 as usize]) };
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

extern "stdcall" fn stm_commit(_this: usize, _f: u32) -> u32 {
    S_OK
}

extern "stdcall" fn stm_revert(_this: usize) -> u32 {
    S_OK
}

extern "stdcall" fn stm_lock(_this: usize, _at: u64, _n: u64, _t: u32) -> u32 {
    STG_E_INVALIDFUNCTION
}

unsafe extern "stdcall" fn stm_stat(this: &mut Stm, p: *mut u8, flag: u32) -> u32 {
    let n = this.node();
    let name = (flag & STATFLAG_NONAME == 0).then(|| n.name.clone());
    let mode = if this.writable { STGM_READWRITE | STGM_SHARE_EXCLUSIVE } else { STGM_SHARE_EXCLUSIVE };
    unsafe { put_stat(p, name.as_deref(), STGTY_STREAM, n.data.len() as u64, n.times, mode, [0; 16], 0) }
}

unsafe extern "stdcall" fn stm_clone(this: &mut Stm, o: *mut usize) -> u32 {
    let c = new_stm(this.doc, this.node, this.writable);
    unsafe { (*(c as *mut Stm)).pos = this.pos };
    unsafe { out(o, c) }
}

thunk!(__sto_stm_query, stm_query, 3);
thunk!(__sto_stm_addref, add_ref_n, 1);
thunk!(__sto_stm_release, stm_release, 1);
thunk!(__sto_stm_read, stm_read, 4);
thunk!(__sto_stm_write, stm_write, 4);
thunk!(__sto_stm_seek, stm_seek, 5);
thunk!(__sto_stm_set_size, stm_set_size, 3);
thunk!(__sto_stm_copy_to, stm_copy_to, 6);
thunk!(__sto_stm_commit, stm_commit, 2);
thunk!(__sto_stm_revert, stm_revert, 1);
thunk!(__sto_stm_lock, stm_lock, 6);
thunk!(__sto_stm_stat, stm_stat, 3);
thunk!(__sto_stm_clone, stm_clone, 2);

static STM_VTBL: Vtbl<14> = Vtbl([
    __sto_stm_query,
    __sto_stm_addref,
    __sto_stm_release,
    __sto_stm_read,
    __sto_stm_write,
    __sto_stm_seek,
    __sto_stm_set_size,
    __sto_stm_copy_to,
    __sto_stm_commit,
    __sto_stm_revert,
    __sto_stm_lock,
    __sto_stm_lock,
    __sto_stm_stat,
    __sto_stm_clone,
]);

// ---- IEnumSTATSTG ----

#[derive(Clone)]
struct Item {
    name: Vec<u16>,
    ty: u32,
    size: u64,
    times: [u64; 3],
    clsid: [u8; 16],
    bits: u32,
}

#[repr(C)]
struct Enum {
    vtbl: *const usize,
    refs: u32,
    items: Vec<Item>,
    at: usize,
}

fn new_enum(items: Vec<Item>, at: usize) -> usize {
    Box::into_raw(Box::new(Enum { vtbl: ENUM_VTBL.ptr(), refs: 1, items, at })) as usize
}

unsafe extern "stdcall" fn en_query(this: *mut Enum, iid: *const Guid, o: *mut usize) -> u32 {
    if o.is_null() || iid.is_null() {
        return E_POINTER;
    }
    let g = unsafe { &*iid };
    if *g == IID_IUNKNOWN || *g == IID_IENUMSTATSTG {
        unsafe { (*this).refs += 1 };
        unsafe { out(o, this as usize) }
    } else {
        unsafe { *o = 0 };
        E_NOINTERFACE
    }
}

unsafe extern "stdcall" fn en_release(this: *mut Enum) -> u32 {
    unsafe {
        (*this).refs -= 1;
        let n = (*this).refs;
        if n == 0 {
            drop(Box::from_raw(this));
        }
        n
    }
}

unsafe extern "stdcall" fn en_next(this: &mut Enum, n: u32, out_p: *mut u8, fetched: *mut u32) -> u32 {
    if out_p.is_null() {
        return E_POINTER;
    }
    let mut k = 0u32;
    while k < n && this.at < this.items.len() {
        let it = this.items[this.at].clone();
        let r = unsafe { put_stat(out_p.add(k as usize * STAT), Some(&it.name), it.ty, it.size, it.times, 0, it.clsid, it.bits) };
        if r != S_OK {
            return r;
        }
        this.at += 1;
        k += 1;
    }
    if !fetched.is_null() {
        unsafe { *fetched = k };
    }
    if k == n { S_OK } else { S_FALSE }
}

unsafe extern "stdcall" fn en_skip(this: &mut Enum, n: u32) -> u32 {
    let left = this.items.len() - this.at;
    this.at += (n as usize).min(left);
    if n as usize <= left { S_OK } else { S_FALSE }
}

unsafe extern "stdcall" fn en_reset(this: &mut Enum) -> u32 {
    this.at = 0;
    S_OK
}

unsafe extern "stdcall" fn en_clone(this: &mut Enum, o: *mut usize) -> u32 {
    unsafe { out(o, new_enum(this.items.clone(), this.at)) }
}

thunk!(__sto_en_query, en_query, 3);
thunk!(__sto_en_addref, add_ref_n, 1);
thunk!(__sto_en_release, en_release, 1);
thunk!(__sto_en_next, en_next, 4);
thunk!(__sto_en_skip, en_skip, 2);
thunk!(__sto_en_reset, en_reset, 1);
thunk!(__sto_en_clone, en_clone, 2);

static ENUM_VTBL: Vtbl<7> = Vtbl([__sto_en_query, __sto_en_addref, __sto_en_release, __sto_en_next, __sto_en_skip, __sto_en_reset, __sto_en_clone]);

// ---- The API ----

/// A temporary file's name (for StgCreateDocfile(NULL)).
fn temp_name() -> Vec<u16> {
    let mut dir = [0u16; 260];
    let n = unsafe { GetTempPathW(260, dir.as_mut_ptr()) };
    if n == 0 {
        dir[..3].copy_from_slice(&[b'C' as u16, b':' as u16, b'\\' as u16]);
    }
    let mut out = [0u16; 260];
    let prefix = [b'~' as u16, b'D' as u16, b'F' as u16, 0];
    unsafe { GetTempFileNameW(dir.as_ptr(), prefix.as_ptr(), 0, out.as_mut_ptr()) };
    let len = out.iter().position(|&c| c == 0).unwrap_or(0);
    out[..len].to_vec()
}

fn root_object(doc: *mut Doc) -> usize {
    let node = unsafe { &mut *(*doc).root as *mut Node };
    let w = unsafe { (*doc).writable };
    new_stg(doc, node, w, true)
}

/// StgCreateDocfile(name, mode, reserved, ppstg): a new compound file
/// (a temporary one, deleted on release, for a NULL name).
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn StgCreateDocfile(name: *const u16, mode: u32, _r: u32, o: *mut usize) -> u32 {
    if o.is_null() {
        return STG_E_INVALIDPOINTER;
    }
    unsafe { *o = 0 };
    let mut mode = mode;
    let path = if name.is_null() {
        mode |= STGM_DELETEONRELEASE | STGM_CREATE;
        temp_name()
    } else {
        unsafe { wstr(name) }
    };
    if tracing() {
        crate::trace(format_args!("StgCreateDocfile {} {mode:#x}", show(&path)));
    }
    if mode & 3 == 0 {
        return STG_E_INVALIDFLAG;
    }
    let mut root = Node::new(&"Root Entry".encode_utf16().collect::<Vec<_>>(), true);
    if mode & STGM_CREATE == 0 {
        if read_file(&path).is_ok() {
            if mode & STGM_CONVERT == 0 {
                return STG_E_FILEALREADYEXISTS;
            }
            // STGM_CONVERT: the old file's bytes as a stream "CONTENTS".
            let old = read_file(&path).unwrap_or_default();
            let mut s = Node::new(&"CONTENTS".encode_utf16().collect::<Vec<_>>(), false);
            s.data = old;
            root.kids.push(s);
        }
    }
    // The file exists from now on (Windows makes it at once).
    let r = write_file(&path, &cfb::write(&to_cfb(&root)));
    if r != S_OK {
        return r;
    }
    let doc = new_doc(root, Backing::File(path), mode);
    unsafe { out(o, root_object(doc)) }
}

/// StgOpenStorage(name, priority, mode, snbExclude, reserved, ppstg).
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn StgOpenStorage(name: *const u16, _prio: usize, mode: u32, _snb: usize, _r: u32, o: *mut usize) -> u32 {
    if o.is_null() {
        return STG_E_INVALIDPOINTER;
    }
    unsafe { *o = 0 };
    if name.is_null() {
        return STG_E_INVALIDNAME;
    }
    let path = unsafe { wstr(name) };
    let r = read_file(&path).and_then(|d| parse(&d));
    if tracing() {
        crate::trace(format_args!("StgOpenStorage {} {mode:#x}: {:#x}", show(&path), r.as_ref().err().copied().unwrap_or(0)));
    }
    match r {
        Ok(root) => {
            let doc = new_doc(root, Backing::File(path), mode);
            unsafe { out(o, root_object(doc)) }
        }
        Err(e) => e,
    }
}

/// StgCreateDocfileOnILockBytes(plkbyt, mode, reserved, ppstg).
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn StgCreateDocfileOnILockBytes(lb: usize, mode: u32, _r: u32, o: *mut usize) -> u32 {
    if o.is_null() || lb == 0 {
        return STG_E_INVALIDPOINTER;
    }
    unsafe { *o = 0 };
    if tracing() {
        crate::trace(format_args!("StgCreateDocfileOnILockBytes {mode:#x}"));
    }
    unsafe { call_method(lb, 1, &[]) };
    let root = Node::new(&"Root Entry".encode_utf16().collect::<Vec<_>>(), true);
    let doc = new_doc(root, Backing::Bytes(lb), mode | STGM_READWRITE);
    unsafe { (*doc).dirty = true };
    // The bytes hold a compound file from the start.
    unsafe { flush(&mut *doc) };
    unsafe { out(o, root_object(doc)) }
}

/// StgOpenStorageOnILockBytes(plkbyt, priority, mode, snbExclude,
/// reserved, ppstg).
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn StgOpenStorageOnILockBytes(lb: usize, _prio: usize, mode: u32, _snb: usize, _r: u32, o: *mut usize) -> u32 {
    if o.is_null() || lb == 0 {
        return STG_E_INVALIDPOINTER;
    }
    unsafe { *o = 0 };
    let r = lockbytes_bytes(lb).and_then(|d| parse(&d));
    if tracing() {
        crate::trace(format_args!("StgOpenStorageOnILockBytes {mode:#x}: {:#x}", r.as_ref().err().copied().unwrap_or(0)));
    }
    match r {
        Ok(root) => {
            unsafe { call_method(lb, 1, &[]) };
            let doc = new_doc(root, Backing::Bytes(lb), mode);
            unsafe { out(o, root_object(doc)) }
        }
        Err(e) => e,
    }
}

fn is_compound(d: &[u8]) -> bool {
    d.len() >= 512 && d[..8] == [0xD0, 0xCF, 0x11, 0xE0, 0xA1, 0xB1, 0x1A, 0xE1]
}

/// StgIsStorageFile(name): S_OK for a compound file, S_FALSE for another.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn StgIsStorageFile(name: *const u16) -> u32 {
    if name.is_null() {
        return STG_E_INVALIDNAME;
    }
    match read_file(&unsafe { wstr(name) }) {
        Ok(d) if is_compound(&d) => S_OK,
        Ok(_) => S_FALSE,
        Err(e) => e,
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn StgIsStorageILockBytes(lb: usize) -> u32 {
    if lb == 0 {
        return STG_E_INVALIDPOINTER;
    }
    let mut head = [0u8; 512];
    let mut got = 0u32;
    let r = unsafe { crate::invoke::u64_call(lb, 3, 0, &[head.as_mut_ptr() as usize, 512, &mut got as *mut u32 as usize]) };
    if r != S_OK {
        return r;
    }
    if got == 512 && is_compound(&head) { S_OK } else { S_FALSE }
}

/// The interface `iid` of a new root storage `stg` (released).
unsafe fn query_root(stg: usize, iid: *const Guid, o: *mut usize) -> u32 {
    let r = unsafe { call_method(stg, 0, &[iid as usize, o as usize]) };
    unsafe { call_method(stg, 2, &[]) };
    r
}

/// StgCreateStorageEx(name, mode, format, attrs, options, reserved,
/// riid, ppv): compound files only (STGFMT_STORAGE, DOCFILE, ANY).
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn StgCreateStorageEx(name: *const u16, mode: u32, fmt: u32, _attrs: u32, _opts: usize, _r: usize, iid: *const Guid, o: *mut usize) -> u32 {
    if o.is_null() {
        return STG_E_INVALIDPOINTER;
    }
    if !matches!(fmt, 0 | 4 | 5) {
        return STG_E_INVALIDPARAMETER;
    }
    let mut stg = 0;
    let r = unsafe { StgCreateDocfile(name, mode, 0, &mut stg) };
    if r != S_OK {
        return r;
    }
    unsafe { query_root(stg, iid, o) }
}

/// StgOpenStorageEx(name, mode, format, attrs, options, reserved, riid,
/// ppv).
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn StgOpenStorageEx(name: *const u16, mode: u32, fmt: u32, _attrs: u32, _opts: usize, _r: usize, iid: *const Guid, o: *mut usize) -> u32 {
    if o.is_null() {
        return STG_E_INVALIDPOINTER;
    }
    if !matches!(fmt, 0 | 4 | 5) {
        return STG_E_INVALIDPARAMETER;
    }
    let mut stg = 0;
    let r = unsafe { StgOpenStorage(name, 0, mode, 0, 0, &mut stg) };
    if r != S_OK {
        return r;
    }
    unsafe { query_root(stg, iid, o) }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn StgSetTimes(_name: *const u16, _c: *const u64, _a: *const u64, _m: *const u64) -> u32 {
    S_OK
}

/// The class a storage's Stat reports.
unsafe fn storage_class(stg: usize) -> Result<[u8; 16], u32> {
    let mut st = [0u8; STAT];
    let r = unsafe { call_method(stg, 17, &[st.as_mut_ptr() as usize, STATFLAG_NONAME as usize]) };
    if r != S_OK {
        return Err(r);
    }
    let mut g = [0u8; 16];
    g.copy_from_slice(&st[at(48, 56)..at(64, 72)]);
    Ok(g)
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn ReadClassStg(stg: usize, o: *mut u8) -> u32 {
    if stg == 0 || o.is_null() {
        return E_INVALIDARG;
    }
    match unsafe { storage_class(stg) } {
        Ok(g) => {
            unsafe { core::ptr::copy_nonoverlapping(g.as_ptr(), o, 16) };
            S_OK
        }
        Err(e) => e,
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn WriteClassStg(stg: usize, clsid: *const u8) -> u32 {
    if stg == 0 || clsid.is_null() {
        return E_INVALIDARG;
    }
    unsafe { call_method(stg, 15, &[clsid as usize]) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn ReadClassStm(stm: usize, o: *mut u8) -> u32 {
    if stm == 0 || o.is_null() {
        return E_INVALIDARG;
    }
    let mut got = 0u32;
    let r = unsafe { call_method(stm, 3, &[o as usize, 16, &mut got as *mut u32 as usize]) };
    if r != S_OK {
        return r;
    }
    if got != 16 { STG_E_READFAULT } else { S_OK }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn WriteClassStm(stm: usize, clsid: *const u8) -> u32 {
    if stm == 0 || clsid.is_null() {
        return E_INVALIDARG;
    }
    let mut done = 0u32;
    unsafe { call_method(stm, 4, &[clsid as usize, 16, &mut done as *mut u32 as usize]) }
}

/// Is `name` (with its NUL) a file?
pub fn file_exists(name: &[u16]) -> bool {
    let a = unsafe { GetFileAttributesW(name.as_ptr()) };
    a != u32::MAX && a & 0x10 == 0
}

/// GetClassFile(name, pclsid): a compound file's class, else the class
/// its extension is registered for (HKCR\.ext -> ProgID -> CLSID).
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetClassFile(name: *const u16, o: *mut u8) -> u32 {
    if name.is_null() || o.is_null() {
        return E_INVALIDARG;
    }
    let path = unsafe { wstr(name) };
    let d = match read_file(&path) {
        Ok(d) => d,
        Err(_) => return MK_E_CANTOPENFILE,
    };
    if is_compound(&d) {
        if let Some(st) = cfb::read(&d) {
            if st.clsid != [0; 16] {
                unsafe { core::ptr::copy_nonoverlapping(st.clsid.as_ptr(), o, 16) };
                return S_OK;
            }
        }
    }
    let Some(dot) = path.iter().rposition(|&c| c == b'.' as u16) else { return MK_E_INVALIDEXTENSION };
    if path[dot..].iter().any(|&c| c == b'\\' as u16) {
        return MK_E_INVALIDEXTENSION;
    }
    let Some(mut progid) = class_value(&path[dot..]) else { return MK_E_INVALIDEXTENSION };
    progid.pop();
    progid.extend("\\CLSID".encode_utf16());
    let Some(mut s) = class_value(&progid) else { return REGDB_E_CLASSNOTREG };
    s.pop();
    match parse_guid(&s) {
        Some(g) => {
            unsafe { core::ptr::copy_nonoverlapping(g.to_bytes().as_ptr(), o, 16) };
            S_OK
        }
        None => REGDB_E_CLASSNOTREG,
    }
}

// ---- The CompObj stream ("\1CompObj"): class, user type, format ----

fn comp_obj_name() -> Vec<u16> {
    let mut v = vec![1u16];
    v.extend("CompObj".encode_utf16());
    v.push(0);
    v
}

/// A length-prefixed ANSI string (with its NUL; 0 for none).
fn put_ansi(v: &mut Vec<u8>, s: &[u8]) {
    if s.is_empty() {
        v.extend_from_slice(&0u32.to_le_bytes());
    } else {
        v.extend_from_slice(&(s.len() as u32 + 1).to_le_bytes());
        v.extend_from_slice(s);
        v.push(0);
    }
}

/// WriteFmtUserTypeStg(pstg, cf, lpszUserType): the CompObj stream.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn WriteFmtUserTypeStg(stg: usize, cf: u32, user: *const u16) -> u32 {
    if stg == 0 {
        return E_INVALIDARG;
    }
    let clsid = unsafe { storage_class(stg) }.unwrap_or([0; 16]);
    let mut v = Vec::new();
    v.extend_from_slice(&1u16.to_le_bytes());
    v.extend_from_slice(&0xfffeu16.to_le_bytes());
    v.extend_from_slice(&0x0000_0a03u32.to_le_bytes());
    v.extend_from_slice(&u32::MAX.to_le_bytes());
    v.extend_from_slice(&clsid);
    let user_a: Vec<u8> = unsafe { wstr(user) }.iter().map(|&c| if c < 256 { c as u8 } else { b'?' }).collect();
    put_ansi(&mut v, &user_a);
    // The clipboard format: a standard one by number, a registered one by
    // name.
    if cf == 0 {
        v.extend_from_slice(&0u32.to_le_bytes());
    } else if cf < 0xc000 {
        v.extend_from_slice(&u32::MAX.to_le_bytes());
        v.extend_from_slice(&cf.to_le_bytes());
    } else {
        let mut b = [0u8; 256];
        let n = unsafe { GetClipboardFormatNameA(cf, b.as_mut_ptr(), 256) }.max(0) as usize;
        put_ansi(&mut v, &b[..n]);
    }
    // No ProgID string; the Unicode marker and strings left out (readers
    // stop where the stream does).
    v.extend_from_slice(&0u32.to_le_bytes());
    let name = comp_obj_name();
    let mut s = 0usize;
    let r = unsafe { call_method(stg, 3, &[name.as_ptr() as usize, (STGM_CREATE | STGM_READWRITE | STGM_SHARE_EXCLUSIVE) as usize, 0, 0, &mut s as *mut usize as usize]) };
    if r != S_OK {
        return r;
    }
    let mut done = 0u32;
    let r = unsafe { call_method(s, 4, &[v.as_ptr() as usize, v.len(), &mut done as *mut u32 as usize]) };
    unsafe { call_method(s, 2, &[]) };
    r
}

/// ReadFmtUserTypeStg(pstg, pcf, lplpszUserType).
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn ReadFmtUserTypeStg(stg: usize, pcf: *mut u32, user: *mut usize) -> u32 {
    if stg == 0 {
        return E_INVALIDARG;
    }
    let name = comp_obj_name();
    let mut s = 0usize;
    let r = unsafe { call_method(stg, 4, &[name.as_ptr() as usize, 0, STGM_SHARE_EXCLUSIVE as usize, 0, &mut s as *mut usize as usize]) };
    if r != S_OK {
        return r;
    }
    let mut data = vec![0u8; 4096];
    let mut got = 0u32;
    unsafe { call_method(s, 3, &[data.as_mut_ptr() as usize, 4096, &mut got as *mut u32 as usize]) };
    unsafe { call_method(s, 2, &[]) };
    data.truncate(got as usize);
    let u32_at = |o: usize| data.get(o..o + 4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]));
    let mut at = 28;
    let Some(n) = u32_at(at) else { return STG_E_READFAULT };
    at += 4;
    let user_type = data.get(at..at + n as usize).unwrap_or(&[]).to_vec();
    at += n as usize;
    let mut cf = 0u32;
    if let Some(m) = u32_at(at) {
        at += 4;
        if m == u32::MAX || m == 0xffff_fffe {
            cf = u32_at(at).unwrap_or(0);
        } else if m > 0 {
            let mut nm = data.get(at..at + m as usize).unwrap_or(&[]).to_vec();
            if nm.last() != Some(&0) {
                nm.push(0);
            }
            cf = unsafe { RegisterClipboardFormatA(nm.as_ptr()) };
        }
    }
    if !pcf.is_null() {
        unsafe { *pcf = cf };
    }
    if !user.is_null() {
        let text: Vec<u16> = user_type.iter().take_while(|&&c| c != 0).map(|&c| c as u16).collect();
        let p = CoTaskMemAlloc((text.len() + 1) * 2) as *mut u16;
        if p.is_null() {
            return E_OUTOFMEMORY;
        }
        unsafe {
            core::ptr::copy_nonoverlapping(text.as_ptr(), p, text.len());
            *p.add(text.len()) = 0;
            *user = p as usize;
        }
    }
    S_OK
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetConvertStg(_stg: usize) -> u32 {
    S_FALSE
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SetConvertStg(_stg: usize, _convert: i32) -> u32 {
    S_OK
}

// ---- Saving and loading objects ----

/// The object's class (IPersist::GetClassID, slot 3 of any IPersist*).
unsafe fn class_of(persist: usize) -> Result<[u8; 16], u32> {
    let mut g = [0u8; 16];
    let r = unsafe { call_method(persist, 3, &[g.as_mut_ptr() as usize]) };
    if r != S_OK { Err(r) } else { Ok(g) }
}

/// OleSave(pPS, pStg, fSameAsLoad): the class, then IPersistStorage::Save.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn OleSave(ps: usize, stg: usize, same: i32) -> u32 {
    if ps == 0 || stg == 0 {
        return E_INVALIDARG;
    }
    let g = match unsafe { class_of(ps) } {
        Ok(g) => g,
        Err(e) => return e,
    };
    let r = unsafe { WriteClassStg(stg, g.as_ptr()) };
    if r != S_OK {
        return r;
    }
    let r = unsafe { call_method(ps, 7, &[stg, same as usize]) };
    if r == S_OK {
        unsafe { call_method(stg, 9, &[0]) };
    }
    r
}

/// OleSaveToStream(pPStm, pStm): the class, then IPersistStream::Save.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn OleSaveToStream(ps: usize, stm: usize) -> u32 {
    if stm == 0 {
        return E_INVALIDARG;
    }
    if ps == 0 {
        let none = [0u8; 16];
        return unsafe { WriteClassStm(stm, none.as_ptr()) };
    }
    let g = match unsafe { class_of(ps) } {
        Ok(g) => g,
        Err(e) => return e,
    };
    let r = unsafe { WriteClassStm(stm, g.as_ptr()) };
    if r != S_OK {
        return r;
    }
    unsafe { call_method(ps, 6, &[stm, 1]) }
}

/// OleLoadFromStream(pStm, iid, ppv): an object of the stream's class,
/// loaded with IPersistStream::Load.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn OleLoadFromStream(stm: usize, iid: *const Guid, o: *mut usize) -> u32 {
    if o.is_null() {
        return E_POINTER;
    }
    unsafe { *o = 0 };
    let mut g = [0u8; 16];
    let r = unsafe { ReadClassStm(stm, g.as_mut_ptr()) };
    if r != S_OK {
        return r;
    }
    let clsid = Guid::from_bytes(&g);
    let mut obj = 0usize;
    if crate::moniker::is_ours(&clsid) {
        let Some(mk) = crate::moniker::read_body(&clsid, &mut crate::moniker::stream_reader(stm)) else { return 0x8000_4005 };
        let r = unsafe { call_method(mk, 0, &[iid as usize, o as usize]) };
        unsafe { call_method(mk, 2, &[]) };
        return r;
    }
    let r = unsafe { crate::com::CoCreateInstance(&clsid, 0, 0x17, iid, &mut obj) };
    if r != S_OK {
        return r;
    }
    let mut ps = 0usize;
    let r = unsafe { call_method(obj, 0, &[&IID_IPERSISTSTREAM as *const Guid as usize, &mut ps as *mut usize as usize]) };
    if r != S_OK {
        unsafe { call_method(obj, 2, &[]) };
        return r;
    }
    let r = unsafe { call_method(ps, 5, &[stm]) };
    unsafe { call_method(ps, 2, &[]) };
    if r != S_OK {
        unsafe { call_method(obj, 2, &[]) };
        return r;
    }
    unsafe { *o = obj };
    S_OK
}
