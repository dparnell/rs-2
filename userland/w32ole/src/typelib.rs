//! Type libraries: the model both file formats are read into (msft.rs
//! for MSFT files, made by MIDL, widl and ICreateTypeLib2; sltg.rs for
//! the older SLTG files ICreateTypeLib makes, Delphi's among them),
//! loading them from .tlb files and TYPELIB resources (LoadTypeLib), and
//! their registration under HKCR\TypeLib and HKCR\Interface
//! (RegisterTypeLib, LoadRegTypeLib). stdole2.tlb's types that other
//! libraries refer to (IUnknown, IDispatch...) are built in, as rs2 has
//! no stdole2.tlb file.
//!
//! Libraries are loaded once per process and kept (as Wine does): the
//! ITypeLib and ITypeInfo objects over them (typeinfo.rs) are never
//! freed.
//!
//! References between types are HREFTYPEs of rs2's own form: a type of
//! the same library is its index times 4 (plus 2 for a dual interface's
//! TKIND_INTERFACE view); a type of another library is 0x40000000 + 4 *
//! its entry in `refs` + 1.

use alloc::{boxed::Box, vec::Vec};

use crate::com::{guid_string, parse_guid, Guid, LIBID_STDOLE};
use crate::{wstr, Global, E_INVALIDARG, E_OUTOFMEMORY, PTR, S_OK};

pub const TKIND_ENUM: u32 = 0;
pub const TKIND_RECORD: u32 = 1;
pub const TKIND_MODULE: u32 = 2;
pub const TKIND_INTERFACE: u32 = 3;
pub const TKIND_DISPATCH: u32 = 4;
pub const TKIND_COCLASS: u32 = 5;
pub const TKIND_ALIAS: u32 = 6;
pub const TKIND_UNION: u32 = 7;

pub const TYPEFLAG_FDUAL: u16 = 0x40;
pub const TYPEFLAG_FOLEAUTOMATION: u16 = 0x100;
pub const TYPEFLAG_FDISPATCHABLE: u16 = 0x1000;

pub const FUNC_PUREVIRTUAL: u32 = 1;
pub const FUNC_STATIC: u32 = 3;
pub const FUNC_DISPATCH: u32 = 4;

pub const INVOKE_FUNC: u32 = 1;
pub const INVOKE_PROPERTYGET: u32 = 2;
pub const INVOKE_PROPERTYPUT: u32 = 4;
pub const INVOKE_PROPERTYPUTREF: u32 = 8;

pub const PARAMFLAG_FIN: u16 = 0x1;
pub const PARAMFLAG_FOUT: u16 = 0x2;
pub const PARAMFLAG_FLCID: u16 = 0x4;
pub const PARAMFLAG_FRETVAL: u16 = 0x8;
pub const PARAMFLAG_FOPT: u16 = 0x10;
pub const PARAMFLAG_FHASDEFAULT: u16 = 0x20;

pub const VAR_PERINSTANCE: u32 = 0;
pub const VAR_CONST: u32 = 2;
pub const VAR_DISPATCH: u32 = 3;

pub const VT_VOID: u16 = 24;
pub const VT_HRESULT: u16 = 25;
pub const VT_PTR: u16 = 26;
pub const VT_SAFEARRAY: u16 = 27;
pub const VT_CARRAY: u16 = 28;
pub const VT_USERDEFINED: u16 = 29;
pub const VT_LPSTR: u16 = 30;
pub const VT_LPWSTR: u16 = 31;

pub const TYPE_E_ELEMENTNOTFOUND: u32 = 0x8002_802b;
pub const TYPE_E_LIBNOTREGISTERED: u32 = 0x8002_801d;
pub const TYPE_E_CANTLOADLIBRARY: u32 = 0x8002_9c4a;
pub const TYPE_E_INVDATAREAD: u32 = 0x8002_8018;
pub const TYPE_E_UNSUPFORMAT: u32 = 0x8002_8019;
pub const TYPE_E_REGISTRYACCESS: u32 = 0x8002_801c;

/// HREFTYPE: a dual interface's other view, from its TKIND_DISPATCH view
/// (-2), from its TKIND_INTERFACE view (-1).
pub const HREF_TWIN: u32 = 0xffff_fffe;
pub const HREF_DISPATCH_VIEW: u32 = 0xffff_ffff;
pub const HREF_EXTERNAL: u32 = 0x4000_0000;

/// A type description.
#[derive(Clone, PartialEq)]
pub enum TDesc {
    Vt(u16),
    Ptr(Box<TDesc>),
    SafeArray(Box<TDesc>),
    CArray(Box<TDesc>, Vec<(u32, i32)>),
    /// Another type (an HREFTYPE).
    User(u32),
}

/// A constant: an enum's value, a parameter's default.
#[derive(Clone)]
pub enum Value {
    Int(i32, u16),
    Real(f64, u16),
    Str(Vec<u16>),
}

#[derive(Clone)]
pub struct Param {
    pub name: Vec<u16>,
    pub ty: TDesc,
    pub flags: u16,
    pub default: Option<Value>,
}

#[derive(Clone)]
pub struct Func {
    pub name: Vec<u16>,
    pub memid: i32,
    pub funckind: u32,
    pub invkind: u32,
    pub callconv: u32,
    /// The vtable offset in bytes.
    pub ovft: u16,
    pub flags: u16,
    pub ret: TDesc,
    pub params: Vec<Param>,
    pub nopt: i16,
    pub doc: Vec<u16>,
    pub helpctx: u32,
    /// A module's function: its name or ordinal in the module's DLL.
    pub entry: Option<Entry>,
}

#[derive(Clone)]
pub enum Entry {
    Ordinal(u16),
    Name(Vec<u16>),
}

#[derive(Clone)]
pub struct Var {
    pub name: Vec<u16>,
    pub memid: i32,
    pub ty: TDesc,
    pub flags: u16,
    pub kind: u32,
    pub value: Option<Value>,
    pub oinst: u32,
    pub doc: Vec<u16>,
    pub helpctx: u32,
}

#[derive(Clone)]
pub struct Info {
    pub guid: Guid,
    /// TKIND_*: a dual interface is TKIND_DISPATCH (its TKIND_INTERFACE
    /// view is the "twin").
    pub kind: u32,
    pub flags: u16,
    pub name: Vec<u16>,
    pub doc: Vec<u16>,
    pub helpctx: u32,
    pub size: u32,
    pub align: u16,
    /// The vtable's size in bytes (with the inherited methods).
    pub vft: u16,
    pub major: u16,
    pub minor: u16,
    pub funcs: Vec<Func>,
    pub vars: Vec<Var>,
    /// Implemented (a coclass) or inherited (an interface) types:
    /// (HREFTYPE, IMPLTYPEFLAGS).
    pub impls: Vec<(u32, i32)>,
    pub alias: Option<TDesc>,
    pub dll: Vec<u16>,
    /// Deleted from a library being made (ICreateTypeLib2::DeleteTypeInfo):
    /// it stays in `infos`, as its objects go on working and the others'
    /// HREFTYPEs are indexes, but the library no longer shows it.
    pub dead: bool,
}

impl Info {
    pub fn new(kind: u32) -> Info {
        Info {
            guid: Guid::NULL,
            kind,
            flags: 0,
            name: Vec::new(),
            doc: Vec::new(),
            helpctx: 0,
            size: 0,
            align: PTR as u16,
            vft: 0,
            major: 0,
            minor: 0,
            funcs: Vec::new(),
            vars: Vec::new(),
            impls: Vec::new(),
            alias: None,
            dll: Vec::new(),
            dead: false,
        }
    }

    pub fn dual(&self) -> bool {
        self.kind == TKIND_DISPATCH && self.flags & TYPEFLAG_FDUAL != 0
    }
}

/// A type in another library: the library (an entry of `imports`) and
/// the type's index there, or its GUID.
#[derive(Clone)]
pub struct Ref {
    pub import: usize,
    pub index: u32,
    pub guid: Option<Guid>,
}

#[derive(Clone)]
#[allow(dead_code)]
pub struct Import {
    pub guid: Guid,
    pub major: u16,
    pub minor: u16,
    pub lcid: u32,
}

/// A loaded type library. Its first field is the ITypeLib vtable, so its
/// address is the ITypeLib pointer.
#[repr(C)]
pub struct TypeLib {
    pub vtbl: *const usize,
    pub guid: Guid,
    pub lcid: u32,
    pub syskind: u32,
    pub major: u16,
    pub minor: u16,
    pub flags: u16,
    pub name: Vec<u16>,
    pub doc: Vec<u16>,
    pub helpfile: Vec<u16>,
    pub helpctx: u32,
    pub infos: Vec<Info>,
    pub imports: Vec<Import>,
    pub refs: Vec<Ref>,
    /// The HREFTYPE of IDispatch (what a dispinterface inherits), or
    /// u32::MAX.
    pub dispatch: u32,
    /// Where it was loaded from.
    pub path: Vec<u16>,
    /// Its ITypeInfo objects (index * 2 + twin -> object), made on first
    /// use, and (0x80000000 + index) its ICreateTypeInfo objects.
    pub objs: Global<Vec<(u32, usize)>>,
    /// A library being made: its ICreateTypeLib2 object (create.rs).
    pub create: core::cell::Cell<usize>,
    /// The files of `imports` (for a library being made).
    pub import_paths: Vec<Vec<u16>>,
}

unsafe impl Sync for TypeLib {}

impl TypeLib {
    pub fn new() -> TypeLib {
        TypeLib {
            vtbl: core::ptr::null(),
            guid: Guid::NULL,
            lcid: 0,
            syskind: 1,
            major: 0,
            minor: 0,
            flags: 0,
            name: Vec::new(),
            doc: Vec::new(),
            helpfile: Vec::new(),
            helpctx: 0,
            infos: Vec::new(),
            imports: Vec::new(),
            refs: Vec::new(),
            dispatch: u32::MAX,
            path: Vec::new(),
            objs: Global::new(Vec::new()),
            create: core::cell::Cell::new(0),
            import_paths: Vec::new(),
        }
    }

    pub fn find_guid(&self, g: &Guid) -> Option<usize> {
        self.infos.iter().position(|i| !i.dead && i.guid == *g)
    }

    /// The types it shows: their indexes in `infos`.
    pub fn live(&self) -> impl Iterator<Item = usize> + '_ {
        (0..self.infos.len()).filter(|&i| !self.infos[i].dead)
    }

    /// The number programs know type `i` of `infos` by.
    pub fn number(&self, i: usize) -> u32 {
        self.infos.iter().take(i).filter(|x| !x.dead).count() as u32
    }

    /// The library without its deleted types, if it has any (to save).
    pub fn compact(&self) -> Option<TypeLib> {
        if !self.infos.iter().any(|i| i.dead) {
            return None;
        }
        let href = |h: u32| if h & 1 == 0 && ((h >> 2) as usize) < self.infos.len() { self.number((h >> 2) as usize) << 2 | h & 3 } else { h };
        fn tdesc(t: &mut TDesc, href: &dyn Fn(u32) -> u32) {
            match t {
                TDesc::Vt(_) => {}
                TDesc::Ptr(e) | TDesc::SafeArray(e) | TDesc::CArray(e, _) => tdesc(e, href),
                TDesc::User(h) => *h = href(*h),
            }
        }
        let mut l = TypeLib::new();
        l.guid = self.guid;
        l.lcid = self.lcid;
        l.syskind = self.syskind;
        l.major = self.major;
        l.minor = self.minor;
        l.flags = self.flags;
        l.name = self.name.clone();
        l.doc = self.doc.clone();
        l.helpfile = self.helpfile.clone();
        l.helpctx = self.helpctx;
        l.imports = self.imports.clone();
        l.refs = self.refs.clone();
        l.dispatch = href(self.dispatch);
        l.path = self.path.clone();
        l.import_paths = self.import_paths.clone();
        for k in self.live() {
            let mut i = self.infos[k].clone();
            for f in &mut i.funcs {
                tdesc(&mut f.ret, &href);
                for p in &mut f.params {
                    tdesc(&mut p.ty, &href);
                }
            }
            for v in &mut i.vars {
                tdesc(&mut v.ty, &href);
            }
            for (h, _) in &mut i.impls {
                *h = href(*h);
            }
            if let Some(a) = &mut i.alias {
                tdesc(a, &href);
            }
            l.infos.push(i);
        }
        Some(l)
    }

    /// The type an HREFTYPE of this library names: (library, index,
    /// twin view).
    pub fn resolve(&'static self, href: u32) -> Option<(&'static TypeLib, usize, bool)> {
        // (Bit 1 asks for a dual interface's TKIND_INTERFACE view.)
        if href & 1 == 1 && href & HREF_EXTERNAL != 0 && href != u32::MAX {
            let r = self.refs.get(((href & !HREF_EXTERNAL) >> 2) as usize)?;
            let imp = self.imports.get(r.import)?;
            let lib = load_reg(&imp.guid, imp.major, imp.minor).ok()?;
            let i = match r.guid {
                Some(g) => lib.find_guid(&g)?,
                None => r.index as usize,
            };
            return (i < lib.infos.len()).then_some((lib, i, href & 2 != 0));
        }
        let i = (href >> 2) as usize;
        (href & 1 == 0 && i < self.infos.len()).then_some((self, i, href & 2 != 0))
    }

    /// The methods of an interface's vtable, its inherited ones first:
    /// (slot, the type that has it, the function).
    pub fn vtable(&'static self, index: usize) -> Vec<(u16, &'static Func)> {
        let mut out = Vec::new();
        let mut seen = 0;
        let mut cur = Some((self, index));
        let mut chain = Vec::new();
        while let Some((lib, i)) = cur {
            chain.push((lib, i));
            seen += 1;
            if seen > 32 {
                break;
            }
            let info = &lib.infos[i];
            cur = info.impls.first().and_then(|&(h, _)| lib.resolve(h)).map(|(l, k, _)| (l, k));
        }
        for &(lib, i) in chain.iter().rev() {
            for f in &lib.infos[i].funcs {
                if f.funckind != FUNC_DISPATCH {
                    let slot = f.ovft / PTR as u16;
                    out.retain(|&(s, _)| s != slot);
                    out.push((slot, f));
                }
            }
        }
        out.sort_by_key(|&(s, _)| s);
        out
    }
}

/// Strip typedefs: the description an alias stands for (recursively).
pub fn unalias(lib: &'static TypeLib, t: &TDesc) -> (TDesc, Option<(&'static TypeLib, usize)>) {
    let mut cur = t.clone();
    let mut owner = None;
    let mut lib = lib;
    for _ in 0..16 {
        let TDesc::User(h) = cur else { break };
        let Some((l, i, _)) = lib.resolve(h) else { break };
        let info = &l.infos[i];
        if info.kind == TKIND_ALIAS {
            if let Some(a) = &info.alias {
                cur = a.clone();
                lib = l;
                continue;
            }
        }
        owner = Some((l, i));
        break;
    }
    (cur, owner)
}

// ---- Loading ----

/// Libraries loaded in this process.
static LIBS: Global<Vec<&'static TypeLib>> = Global::new(Vec::new());

fn upper(s: &[u16]) -> Vec<u16> {
    s.iter().map(|&c| if (b'a' as u16..=b'z' as u16).contains(&c) { c - 32 } else { c }).collect()
}

fn finish(mut lib: TypeLib, path: &[u16]) -> &'static TypeLib {
    lib.vtbl = crate::typeinfo::typelib_vtbl();
    lib.path = path.to_vec();
    let p = Box::leak(Box::new(lib)) as *mut TypeLib;
    let lib: &'static TypeLib = unsafe { &*p };
    LIBS.with(|l| l.push(lib));
    crate::create::to_native(p);
    lib
}

/// Forget a file's library (it has been written again): LoadTypeLib
/// reads it afresh.
pub fn forget(path: &[u16]) {
    let key = upper(path);
    LIBS.with(|l| l.retain(|x| upper(&x.path) != key));
}

/// Parse a library's bytes.
pub fn parse(data: &[u8]) -> Result<TypeLib, u32> {
    match data.get(0..4) {
        Some(b"MSFT") => crate::msft::parse(data),
        Some(b"SLTG") => crate::sltg::parse(data),
        _ => Err(TYPE_E_UNSUPFORMAT),
    }
}

unsafe extern "stdcall" {
    #[link_name = "W32KERN.CreateFileW"]
    fn CreateFileW(name: *const u16, access: u32, share: u32, sa: usize, disp: u32, flags: u32, tmpl: u32) -> u32;
    #[link_name = "W32KERN.ReadFile"]
    fn ReadFile(h: u32, buf: *mut u8, n: u32, got: *mut u32, ov: usize) -> i32;
    #[link_name = "W32KERN.GetFileSize"]
    fn GetFileSize(h: u32, hi: *mut u32) -> u32;
    #[link_name = "W32KERN.CloseHandle"]
    fn CloseHandle(h: u32) -> i32;
    #[link_name = "W32KERN.GetModuleHandleW"]
    fn GetModuleHandleW(name: *const u16) -> usize;
    #[link_name = "W32KERN.GetSystemDirectoryW"]
    fn GetSystemDirectoryW(buf: *mut u16, n: u32) -> u32;
    #[link_name = "W32KERN.LoadLibraryExW"]
    fn LoadLibraryExW(name: *const u16, f: usize, flags: u32) -> usize;
    #[link_name = "W32KERN.FreeLibrary"]
    fn FreeLibrary(h: usize) -> i32;
    #[link_name = "W32KERN.FindResourceW"]
    fn FindResourceW(h: usize, name: usize, ty: *const u16) -> usize;
    #[link_name = "W32KERN.LoadResource"]
    fn LoadResource(h: usize, r: usize) -> usize;
    #[link_name = "W32KERN.LockResource"]
    fn LockResource(g: usize) -> *const u8;
    #[link_name = "W32KERN.SizeofResource"]
    fn SizeofResource(h: usize, r: usize) -> u32;
}

fn z(s: &[u16]) -> Vec<u16> {
    let mut v = s.to_vec();
    v.push(0);
    v
}

fn read_file(path: &[u16]) -> Option<Vec<u8>> {
    let p = z(path);
    let h = unsafe { CreateFileW(p.as_ptr(), 0x8000_0000, 1, 0, 3, 0, 0) };
    if h == u32::MAX {
        return None;
    }
    let n = unsafe { GetFileSize(h, core::ptr::null_mut()) };
    let mut v = alloc::vec![0u8; n as usize];
    let mut got = 0;
    let ok = unsafe { ReadFile(h, v.as_mut_ptr(), n, &mut got, 0) } != 0;
    unsafe { CloseHandle(h) };
    (ok && got == n).then_some(v)
}

/// A TYPELIB resource of an EXE or DLL.
fn read_resource(path: &[u16], index: u32) -> Option<Vec<u8>> {
    let p = z(path);
    let mut h = unsafe { GetModuleHandleW(p.as_ptr()) };
    let loaded = h == 0;
    if loaded {
        h = unsafe { LoadLibraryExW(p.as_ptr(), 0, 2) }; // LOAD_LIBRARY_AS_DATAFILE
        if h == 0 {
            return None;
        }
    }
    let ty: Vec<u16> = "TYPELIB\0".encode_utf16().collect();
    let r = unsafe { FindResourceW(h, index as usize, ty.as_ptr()) };
    let out = (r != 0).then(|| unsafe {
        let g = LoadResource(h, r);
        let n = SizeofResource(h, r) as usize;
        let d = LockResource(g);
        if d.is_null() { Vec::new() } else { core::slice::from_raw_parts(d, n).to_vec() }
    });
    if loaded {
        unsafe { FreeLibrary(h) };
    }
    out.filter(|v| !v.is_empty())
}

fn is_name(path: &[u16], name: &str) -> bool {
    let base = path.rsplit(|&c| c == b'\\' as u16 || c == b'/' as u16 || c == b':' as u16).next().unwrap_or(path);
    upper(base) == upper(&name.encode_utf16().collect::<Vec<_>>())
}

/// LoadTypeLib's work: a library by its file name (a .tlb, or an EXE's or
/// DLL's TYPELIB resource 1, or "FILE\n" for resource n).
pub fn load(path: &[u16]) -> Result<&'static TypeLib, u32> {
    if path.is_empty() {
        return Err(E_INVALIDARG);
    }
    let key = upper(path);
    if let Some(l) = LIBS.with(|l| l.iter().find(|l| upper(&l.path) == key).copied()) {
        return Ok(l);
    }
    if is_name(path, "stdole2.tlb") || is_name(path, "stdole32.tlb") {
        return Ok(stdole());
    }
    // "FILE\n": resource n.
    let (file, index) = match path.iter().rposition(|&c| c == b'\\' as u16) {
        Some(i)
            if i + 1 < path.len()
                && path[i + 1..].iter().all(|&c| (b'0' as u16..=b'9' as u16).contains(&c))
                && read_file(&path[..i]).is_some() =>
        {
            let n = path[i + 1..].iter().fold(0u32, |n, &c| n * 10 + (c - b'0' as u16) as u32);
            (&path[..i], Some(n))
        }
        _ => (path, None),
    };
    let data = match index {
        Some(n) => read_resource(file, n),
        None => match read_file(file) {
            Some(d) if d.starts_with(b"MZ") => read_resource(file, 1),
            Some(d) => Some(d),
            None => {
                // A module the process has loaded (by its name alone).
                let p = z(file);
                if unsafe { GetModuleHandleW(p.as_ptr()) } != 0 { read_resource(file, 1) } else { None }
            }
        },
    };
    let Some(data) = data else {
        if crate::tracing() {
            crate::trace(format_args!("LoadTypeLib {}: not found", alloc::string::String::from_utf16_lossy(path)));
        }
        return Err(TYPE_E_CANTLOADLIBRARY);
    };
    let lib = parse(&data)?;
    Ok(finish(lib, path))
}

// ---- stdole2's types, built in ----

static STDOLE: Global<usize> = Global::new(0);

fn w(s: &str) -> Vec<u16> {
    s.encode_utf16().collect()
}

fn param(name: &str, ty: TDesc, flags: u16) -> Param {
    Param { name: w(name), ty, flags, default: None }
}

fn ptr(t: TDesc) -> TDesc {
    TDesc::Ptr(Box::new(t))
}

fn func(name: &str, memid: i32, ovft: u16, ret: u16, params: Vec<Param>) -> Func {
    Func {
        name: w(name),
        memid,
        funckind: FUNC_PUREVIRTUAL,
        invkind: INVOKE_FUNC,
        callconv: 4,
        ovft,
        flags: 1, // FUNCFLAG_FRESTRICTED
        ret: TDesc::Vt(ret),
        params,
        nopt: 0,
        doc: Vec::new(),
        helpctx: 0,
        entry: None,
    }
}

/// stdole2.tlb ({00020430-0000-0000-C000-000000000046} 2.0): its types
/// in its order (other libraries name them by index), but for the last,
/// the StdFunctions module.
pub fn stdole() -> &'static TypeLib {
    let p = STDOLE.with(|s| *s);
    if p != 0 {
        return unsafe { &*(p as *const TypeLib) };
    }
    use crate::variant::{VT_I4, VT_UI2, VT_UI4, VT_VARIANT};
    const VT_INT: u16 = 22;
    const VT_UINT: u16 = 23;
    const VT_I1: u16 = 16;
    let mut lib = TypeLib::new();
    lib.guid = LIBID_STDOLE;
    lib.major = 2;
    lib.name = w("stdole");
    lib.doc = w("OLE Automation");
    let rec = |name: &str, g: Guid, size: u32| {
        let mut i = Info::new(TKIND_RECORD);
        i.name = w(name);
        i.guid = g;
        i.size = size;
        i
    };
    // The records' fields (Microsoft's OLEAUT32 lays a record out from
    // them when it reads stdole from a file): (name, type, offset).
    let fields = |mut i: Info, list: Vec<(&str, TDesc, u32)>| {
        i.vars = list
            .into_iter()
            .enumerate()
            .map(|(k, (name, ty, oinst))| Var {
                name: w(name),
                memid: 0x4000_0000 + k as i32,
                ty,
                flags: 0,
                kind: 0, // VAR_PERINSTANCE
                value: None,
                oinst,
                doc: Vec::new(),
                helpctx: 0,
            })
            .collect();
        i
    };
    const VT_UI1: u16 = 17;
    const VT_BSTR: u16 = 8;
    const VT_ERROR: u16 = 10;
    let vt = TDesc::Vt;
    let guid_info = fields(rec("GUID", Guid::NULL, 16), alloc::vec![
        ("Data1", vt(VT_UI4), 0),
        ("Data2", vt(VT_UI2), 4),
        ("Data3", vt(VT_UI2), 6),
        ("Data4", TDesc::CArray(Box::new(vt(VT_UI1)), alloc::vec![(8, 0)]), 8),
    ]);
    let dp = fields(rec("DISPPARAMS", Guid::NULL, 16), alloc::vec![
        ("rgvarg", ptr(vt(VT_VARIANT)), 0),
        ("rgdispidNamedArgs", ptr(vt(VT_I4)), 4),
        ("cArgs", vt(VT_UINT), 8),
        ("cNamedArgs", vt(VT_UINT), 12),
    ]);
    let ei = fields(rec("EXCEPINFO", Guid::NULL, 32), alloc::vec![
        ("wCode", vt(VT_UI2), 0),
        ("wReserved", vt(VT_UI2), 2),
        ("bstrSource", vt(VT_BSTR), 4),
        ("bstrDescription", vt(VT_BSTR), 8),
        ("bstrHelpFile", vt(VT_BSTR), 12),
        ("dwHelpContext", vt(VT_UI4), 16),
        ("pvReserved", ptr(vt(VT_VOID)), 20),
        ("pfnDeferredFillIn", ptr(vt(VT_VOID)), 24),
        ("scode", vt(VT_ERROR), 28),
    ]);
    let mut unk = Info::new(TKIND_INTERFACE);
    unk.name = w("IUnknown");
    unk.guid = crate::com::IID_IUNKNOWN;
    unk.flags = 0x10 | 0x200; // FHIDDEN | FRESTRICTED
    unk.vft = 12;
    unk.funcs = alloc::vec![
        func("QueryInterface", 0x6000_0000, 0, VT_HRESULT, alloc::vec![
            param("riid", ptr(TDesc::User(0)), PARAMFLAG_FIN),
            param("ppvObj", ptr(ptr(TDesc::Vt(VT_VOID))), PARAMFLAG_FOUT),
        ]),
        func("AddRef", 0x6000_0001, 4, VT_UI4, Vec::new()),
        func("Release", 0x6000_0002, 8, VT_UI4, Vec::new()),
    ];
    let mut disp = Info::new(TKIND_INTERFACE);
    disp.name = w("IDispatch");
    disp.guid = crate::com::IID_IDISPATCH;
    disp.flags = 0x200;
    disp.vft = 28;
    disp.impls = alloc::vec![(3 << 2, 0)];
    disp.funcs = alloc::vec![
        func("GetTypeInfoCount", 0x6001_0000, 12, VT_HRESULT, alloc::vec![param("pctinfo", ptr(TDesc::Vt(VT_UINT)), PARAMFLAG_FOUT)]),
        func("GetTypeInfo", 0x6001_0001, 16, VT_HRESULT, alloc::vec![
            param("itinfo", TDesc::Vt(VT_UINT), PARAMFLAG_FIN),
            param("lcid", TDesc::Vt(VT_UI4), PARAMFLAG_FIN),
            param("pptinfo", ptr(ptr(TDesc::Vt(VT_VOID))), PARAMFLAG_FOUT),
        ]),
        func("GetIDsOfNames", 0x6001_0002, 20, VT_HRESULT, alloc::vec![
            param("riid", ptr(TDesc::User(0)), PARAMFLAG_FIN),
            param("rgszNames", ptr(ptr(TDesc::Vt(VT_I1))), PARAMFLAG_FIN),
            param("cNames", TDesc::Vt(VT_UINT), PARAMFLAG_FIN),
            param("lcid", TDesc::Vt(VT_UI4), PARAMFLAG_FIN),
            param("rgdispid", ptr(TDesc::Vt(VT_I4)), PARAMFLAG_FOUT),
        ]),
        func("Invoke", 0x6001_0003, 24, VT_HRESULT, alloc::vec![
            param("dispidMember", TDesc::Vt(VT_I4), PARAMFLAG_FIN),
            param("riid", ptr(TDesc::User(0)), PARAMFLAG_FIN),
            param("lcid", TDesc::Vt(VT_UI4), PARAMFLAG_FIN),
            param("wFlags", TDesc::Vt(VT_UI2), PARAMFLAG_FIN),
            param("pdispparams", ptr(TDesc::User(1 << 2)), PARAMFLAG_FIN),
            param("pvarResult", ptr(TDesc::Vt(VT_VARIANT)), PARAMFLAG_FOUT),
            param("pexcepinfo", ptr(TDesc::User(2 << 2)), PARAMFLAG_FOUT),
            param("puArgErr", ptr(TDesc::Vt(VT_UINT)), PARAMFLAG_FOUT),
        ]),
    ];
    let mut en = Info::new(TKIND_INTERFACE);
    en.name = w("IEnumVARIANT");
    en.guid = crate::com::IID_IENUMVARIANT;
    en.flags = 0x10;
    en.vft = 28;
    en.impls = alloc::vec![(3 << 2, 0)];
    en.funcs = alloc::vec![
        func("Next", 0x6001_0000, 12, VT_HRESULT, alloc::vec![
            param("celt", TDesc::Vt(VT_UI4), PARAMFLAG_FIN),
            param("rgvar", ptr(TDesc::Vt(VT_VARIANT)), PARAMFLAG_FIN),
            param("pceltFetched", ptr(TDesc::Vt(VT_UI4)), PARAMFLAG_FOUT),
        ]),
        func("Skip", 0x6001_0001, 16, VT_HRESULT, alloc::vec![param("celt", TDesc::Vt(VT_UI4), PARAMFLAG_FIN)]),
        func("Reset", 0x6001_0002, 20, VT_HRESULT, Vec::new()),
        func("Clone", 0x6001_0003, 24, VT_HRESULT, alloc::vec![param("ppenum", ptr(ptr(TDesc::User(5 << 2))), PARAMFLAG_FOUT)]),
    ];
    lib.infos = alloc::vec![guid_info, dp, ei, unk, disp, en];

    // 6-29: the OLE_ and FONT aliases and OLE_TRISTATE, in stdole2's order
    // and with its GUIDs.
    const VT_R4: u16 = 4;
    const VT_CY: u16 = 6;
    const VT_BOOL: u16 = 11;
    const VT_I2: u16 = 2;
    let ole = |d1: u32| Guid { d1, d2: 0xbe0f, d3: 0x101a, d4: [0x8b, 0xbb, 0x00, 0xaa, 0x00, 0x30, 0x0c, 0xab] };
    let ctl = |d1: u32| Guid { d1, d2: 0x9069, d3: 0x101b, d4: [0xae, 0x2d, 0x08, 0x00, 0x2b, 0x2e, 0xc7, 0x13] };
    let aliases: [(&str, Guid, u16); 17] = [
        ("OLE_COLOR", ole(0x6650_4301), VT_UI4),
        ("OLE_XPOS_PIXELS", ole(0x6650_4302), VT_I4),
        ("OLE_YPOS_PIXELS", ole(0x6650_4303), VT_I4),
        ("OLE_XSIZE_PIXELS", ole(0x6650_4304), VT_I4),
        ("OLE_YSIZE_PIXELS", ole(0x6650_4305), VT_I4),
        ("OLE_XPOS_HIMETRIC", ole(0x6650_4306), VT_I4),
        ("OLE_YPOS_HIMETRIC", ole(0x6650_4307), VT_I4),
        ("OLE_XSIZE_HIMETRIC", ole(0x6650_4308), VT_I4),
        ("OLE_YSIZE_HIMETRIC", ole(0x6650_4309), VT_I4),
        ("OLE_XPOS_CONTAINER", ctl(0xbf03_0640), VT_R4),
        ("OLE_YPOS_CONTAINER", ctl(0xbf03_0641), VT_R4),
        ("OLE_XSIZE_CONTAINER", ctl(0xbf03_0642), VT_R4),
        ("OLE_YSIZE_CONTAINER", ctl(0xbf03_0643), VT_R4),
        ("OLE_HANDLE", ole(0x6650_4313), VT_INT),
        ("OLE_OPTEXCLUSIVE", ole(0x6650_430b), VT_BOOL),
        ("OLE_CANCELBOOL", ctl(0xbf03_0644), VT_BOOL),
        ("OLE_ENABLEDEFAULTBOOL", ctl(0xbf03_0645), VT_BOOL),
    ];
    let alias = |name: &str, g: Guid, t: TDesc, size: u32| {
        let mut i = Info::new(TKIND_ALIAS);
        i.name = w(name);
        i.guid = g;
        i.alias = Some(t);
        i.size = size;
        i.align = size.min(4) as u16;
        i
    };
    let vsize = |v: u16| match v {
        VT_BOOL | VT_I2 => 2,
        VT_CY => 8,
        _ => 4,
    };
    for (name, g, v) in aliases {
        lib.infos.push(alias(name, g, vt(v), vsize(v)));
    }
    let mut tri = Info::new(TKIND_ENUM);
    tri.name = w("OLE_TRISTATE");
    tri.guid = ole(0x6650_430a);
    tri.size = 4;
    tri.vars = ["Unchecked", "Checked", "Gray"]
        .iter()
        .enumerate()
        .map(|(k, n)| Var {
            name: w(n),
            memid: 0x4000_0000 + k as i32,
            ty: vt(VT_INT),
            flags: 0,
            kind: VAR_CONST,
            value: Some(Value::Int(k as i32, VT_I4)),
            oinst: 0,
            doc: Vec::new(),
            helpctx: 0,
        })
        .collect();
    lib.infos.push(tri);
    for (name, d1, v) in [
        ("FONTNAME", 0x6650_430d, VT_BSTR),
        ("FONTSIZE", 0x6650_430e, VT_CY),
        ("FONTBOLD", 0x6650_430f, VT_BOOL),
        ("FONTITALIC", 0x6650_4310, VT_BOOL),
        ("FONTUNDERSCORE", 0x6650_4311, VT_BOOL),
        ("FONTSTRIKETHROUGH", 0x6650_4312, VT_BOOL),
    ] {
        lib.infos.push(alias(name, ole(d1), vt(v), vsize(v)));
    }

    // 30-37: IFont, Font, IFontDisp, StdFont, IPicture, Picture,
    // IPictureDisp, StdPicture.
    let user = |i: u32| TDesc::User(i << 2);
    const HANDLE: u32 = 19;
    let m = |name: &str, memid: i32, ovft: u16, inv: u32, params: Vec<Param>| {
        let mut f = func(name, memid, ovft, VT_HRESULT, params);
        f.flags = 0;
        f.invkind = inv;
        f
    };
    const OUTRET: u16 = 0xa; // PARAMFLAG_FOUT | PARAMFLAG_FRETVAL
    let get = |name: &str, memid: i32, ovft: u16, p: &str, t: TDesc| m(name, memid, ovft, INVOKE_PROPERTYGET, alloc::vec![param(p, ptr(t), OUTRET)]);
    let put = |name: &str, memid: i32, ovft: u16, t: TDesc| m(name, memid, ovft, INVOKE_PROPERTYPUT, alloc::vec![param("", t, PARAMFLAG_FIN)]);
    let mut ifont = Info::new(TKIND_INTERFACE);
    ifont.name = w("IFont");
    ifont.guid = crate::font::IID_IFONT;
    ifont.flags = 0x10; // FHIDDEN
    ifont.vft = 100;
    ifont.impls = alloc::vec![(3 << 2, 0)];
    let mut fs = Vec::new();
    for (k, (name, p, t)) in [
        ("Name", "pname", vt(VT_BSTR)),
        ("Size", "psize", vt(VT_CY)),
        ("Bold", "pbold", vt(VT_BOOL)),
        ("Italic", "pitalic", vt(VT_BOOL)),
        ("Underline", "punderline", vt(VT_BOOL)),
        ("Strikethrough", "pstrikethrough", vt(VT_BOOL)),
        ("Weight", "pweight", vt(VT_I2)),
        ("Charset", "pcharset", vt(VT_I2)),
    ]
    .into_iter()
    .enumerate()
    {
        let id = 0x6001_0000 + 2 * k as i32;
        let o = 12 + 8 * k as u16;
        fs.push(get(name, id, o, p, t.clone()));
        fs.push(put(name, id, o + 4, t));
    }
    fs.push(get("hFont", 0x6001_0010, 76, "phfont", user(HANDLE)));
    fs.push(m("Clone", 0x6001_0011, 80, INVOKE_FUNC, alloc::vec![param("ppfont", ptr(ptr(user(30))), PARAMFLAG_FOUT)]));
    fs.push(m("IsEqual", 0x6001_0012, 84, INVOKE_FUNC, alloc::vec![param("pfontOther", ptr(user(30)), PARAMFLAG_FIN)]));
    fs.push(m("SetRatio", 0x6001_0013, 88, INVOKE_FUNC, alloc::vec![
        param("cyLogical", vt(VT_I4), PARAMFLAG_FIN),
        param("cyHimetric", vt(VT_I4), PARAMFLAG_FIN),
    ]));
    fs.push(m("AddRefHfont", 0x6001_0014, 92, INVOKE_FUNC, alloc::vec![param("hFont", user(HANDLE), PARAMFLAG_FIN)]));
    fs.push(m("ReleaseHfont", 0x6001_0015, 96, INVOKE_FUNC, alloc::vec![param("hFont", user(HANDLE), PARAMFLAG_FIN)]));
    ifont.funcs = fs;
    lib.infos.push(ifont);

    let prop = |name: &str, memid: i32, ty: TDesc, flags: u16| Var {
        name: w(name),
        memid,
        ty,
        flags,
        kind: VAR_DISPATCH,
        value: None,
        oinst: 0,
        doc: Vec::new(),
        helpctx: 0,
    };
    let mut font = Info::new(TKIND_DISPATCH);
    font.name = w("Font");
    font.guid = crate::font::IID_IFONTDISP;
    font.vft = 28;
    font.impls = alloc::vec![(4 << 2, 0)];
    font.vars = alloc::vec![
        prop("Name", 0, vt(VT_BSTR), 0),
        prop("Size", 2, vt(VT_CY), 0),
        prop("Bold", 3, vt(VT_BOOL), 0),
        prop("Italic", 4, vt(VT_BOOL), 0),
        prop("Underline", 5, vt(VT_BOOL), 0),
        prop("Strikethrough", 6, vt(VT_BOOL), 0),
        prop("Weight", 7, vt(VT_I2), 0),
        prop("Charset", 8, vt(VT_I2), 0),
    ];
    lib.infos.push(font);
    lib.infos.push(alias("IFontDisp", Guid::NULL, user(31), 4));
    let coclass = |name: &str, d1: u32, default: u32, iface: u32| {
        let mut i = Info::new(TKIND_COCLASS);
        i.name = w(name);
        i.guid = Guid { d1, d2: 0x8f91, d3: 0x11ce, d4: [0x9d, 0xe3, 0x00, 0xaa, 0x00, 0x4b, 0xb8, 0x51] };
        i.size = 4;
        i.flags = 2; // FCANCREATE
        i.impls = alloc::vec![(default << 2, 1), (iface << 2, 0)]; // IMPLTYPEFLAG_FDEFAULT
        i
    };
    lib.infos.push(coclass("StdFont", 0x0be3_5203, 31, 30));

    let mut ipic = Info::new(TKIND_INTERFACE);
    ipic.name = w("IPicture");
    ipic.guid = Guid { d1: 0x7bf8_0980, d2: 0xbf32, d3: 0x101a, d4: [0x8b, 0xbb, 0x00, 0xaa, 0x00, 0x30, 0x0c, 0xab] };
    ipic.flags = 0x10;
    ipic.vft = 72;
    ipic.impls = alloc::vec![(3 << 2, 0)];
    let src = |n: &str, t: u32| param(n, user(t), PARAMFLAG_FIN);
    let render = || alloc::vec![
        param("hdc", vt(VT_INT), PARAMFLAG_FIN),
        param("x", vt(VT_I4), PARAMFLAG_FIN),
        param("y", vt(VT_I4), PARAMFLAG_FIN),
        param("cx", vt(VT_I4), PARAMFLAG_FIN),
        param("cy", vt(VT_I4), PARAMFLAG_FIN),
        src("xSrc", 11),
        src("ySrc", 12),
        src("cxSrc", 13),
        src("cySrc", 14),
        param("prcWBounds", ptr(vt(VT_VOID)), PARAMFLAG_FIN),
    ];
    ipic.funcs = alloc::vec![
        get("Handle", 0x6001_0000, 12, "phandle", user(HANDLE)),
        get("hPal", 0x6001_0001, 16, "phpal", user(HANDLE)),
        get("Type", 0x6001_0002, 20, "ptype", vt(VT_I2)),
        get("Width", 0x6001_0003, 24, "pwidth", user(13)),
        get("Height", 0x6001_0004, 28, "pheight", user(14)),
        m("Render", 0x6001_0005, 32, INVOKE_FUNC, render()),
        put("hPal", 0x6001_0001, 36, user(HANDLE)),
        get("CurDC", 0x6001_0007, 40, "phdcOut", vt(VT_INT)),
        m("SelectPicture", 0x6001_0008, 44, INVOKE_FUNC, alloc::vec![
            param("hdcIn", vt(VT_INT), PARAMFLAG_FIN),
            param("phdcOut", ptr(vt(VT_INT)), PARAMFLAG_FOUT),
            param("phbmpOut", ptr(user(HANDLE)), PARAMFLAG_FOUT),
        ]),
        get("KeepOriginalFormat", 0x6001_0009, 48, "pfkeep", vt(VT_BOOL)),
        put("KeepOriginalFormat", 0x6001_0009, 52, vt(VT_BOOL)),
        m("PictureChanged", 0x6001_000b, 56, INVOKE_FUNC, Vec::new()),
        m("SaveAsFile", 0x6001_000c, 60, INVOKE_FUNC, alloc::vec![
            param("pstm", ptr(vt(VT_VOID)), PARAMFLAG_FIN),
            param("fSaveMemCopy", vt(VT_BOOL), PARAMFLAG_FIN),
            param("pcbSize", ptr(vt(VT_I4)), PARAMFLAG_FOUT),
        ]),
        get("Attributes", 0x6001_000d, 64, "pdwAttr", vt(VT_I4)),
        m("SetHdc", 0x6001_000e, 68, INVOKE_FUNC, alloc::vec![param("hdc", user(HANDLE), PARAMFLAG_FIN)]),
    ];
    lib.infos.push(ipic);
    let mut pic = Info::new(TKIND_DISPATCH);
    pic.name = w("Picture");
    pic.guid = Guid { d1: 0x7bf8_0981, d2: 0xbf32, d3: 0x101a, d4: [0x8b, 0xbb, 0x00, 0xaa, 0x00, 0x30, 0x0c, 0xab] };
    pic.vft = 28;
    pic.impls = alloc::vec![(4 << 2, 0)];
    let mut r = func("Render", 6, 0, VT_VOID, render());
    r.flags = 0;
    r.funckind = FUNC_DISPATCH;
    pic.funcs = alloc::vec![r];
    const READONLY: u16 = 1; // VARFLAG_FREADONLY
    pic.vars = alloc::vec![
        prop("Handle", 0, user(HANDLE), READONLY),
        prop("hPal", 2, user(HANDLE), 0),
        prop("Type", 3, vt(VT_I2), READONLY),
        prop("Width", 4, user(13), READONLY),
        prop("Height", 5, user(14), READONLY),
    ];
    lib.infos.push(pic);
    lib.infos.push(alias("IPictureDisp", Guid::NULL, user(35), 4));
    lib.infos.push(coclass("StdPicture", 0x0be3_5204, 35, 34));
    lib.dispatch = 4 << 2;
    let path = w("stdole2.tlb");
    let l = finish(lib, &path);
    STDOLE.with(|s| *s = l as *const TypeLib as usize);
    l
}

// ---- The registry ----

const HKEY_CLASSES_ROOT: u32 = 0x8000_0000;
const KEY_READ: u32 = 0x2_0019;
const KEY_ALL: u32 = 0xf_003f;

unsafe extern "C" {
    #[link_name = "REGISTRY.RegOpenKeyExW"]
    fn RegOpenKeyExW(key: u32, sub: *const u16, opt: u32, sam: u32, out: *mut usize) -> u32;
    #[link_name = "REGISTRY.RegCreateKeyExW"]
    fn RegCreateKeyExW(key: u32, sub: *const u16, res: u32, class: *const u16, opt: u32, sam: u32, sa: usize, out: *mut usize, disp: *mut u32) -> u32;
    #[link_name = "REGISTRY.RegSetValueExW"]
    fn RegSetValueExW(key: u32, name: *const u16, res: u32, ty: u32, data: *const u8, n: u32) -> u32;
    #[link_name = "REGISTRY.RegQueryValueExW"]
    fn RegQueryValueExW(key: u32, name: *const u16, res: usize, ty: *mut u32, data: *mut u8, n: *mut u32) -> u32;
    #[link_name = "REGISTRY.RegEnumKeyExW"]
    fn RegEnumKeyExW(key: u32, i: u32, name: *mut u16, n: *mut u32, res: usize, class: *mut u16, cn: *mut u32, ft: usize) -> u32;
    #[link_name = "REGISTRY.RegDeleteKeyW"]
    fn RegDeleteKeyW(key: u32, sub: *const u16) -> u32;
    #[link_name = "REGISTRY.RegCloseKey"]
    fn RegCloseKey(key: u32) -> u32;
}

/// Set HKCR\`path`'s value `name` ("" the default) to the string `v`.
pub fn reg_set(path: &str, name: &str, v: &[u16]) -> bool {
    let p = z(&w(path));
    let mut key = 0;
    let mut disp = 0;
    if unsafe { RegCreateKeyExW(HKEY_CLASSES_ROOT, p.as_ptr(), 0, core::ptr::null(), 0, KEY_ALL, 0, &mut key, &mut disp) } != 0 {
        return false;
    }
    let n = z(&w(name));
    let d = z(v);
    let r = unsafe { RegSetValueExW(key as u32, n.as_ptr(), 0, 1, d.as_ptr() as *const u8, (d.len() * 2) as u32) };
    unsafe { RegCloseKey(key as u32) };
    r == 0
}

/// Open HKCR\`path` to read. What there is about a class or an interface
/// only for the other width's programs (their registry view: REGISTRY's
/// view.rs) serves too: their local servers, and what a container shows of
/// an object. (Not their DLLs: com.rs's class_value.)
fn open_class(path: &[u16], key: &mut usize) -> bool {
    const HKEY_LOCAL_MACHINE: u32 = 0x8000_0002;
    let mut open = |root: u32, p: &[u16]| unsafe { RegOpenKeyExW(root, p.as_ptr(), 0, KEY_READ, key) } == 0;
    if open(HKEY_CLASSES_ROOT, &z(path)) {
        return true;
    }
    let starts = |s: &str| path.len() > s.len() && s.bytes().zip(path).all(|(a, &b)| b < 128 && a.eq_ignore_ascii_case(&(b as u8)));
    if !starts("CLSID\\") && !starts("Interface\\") {
        return false;
    }
    let (root, at) = if PTR == 8 { (HKEY_CLASSES_ROOT, "Wow6432Node\\") } else { (HKEY_LOCAL_MACHINE, "SOFTWARE64\\Classes\\") };
    let mut p = w(at);
    p.extend_from_slice(path);
    open(root, &z(&p))
}

/// HKCR\`path`'s string value `name`.
pub fn reg_get(path: &[u16], name: &str) -> Option<Vec<u16>> {
    let mut key = 0;
    if !open_class(path, &mut key) {
        return None;
    }
    let mut buf = alloc::vec![0u16; 520];
    let mut n = (buf.len() * 2) as u32;
    let mut ty = 0;
    let nm = z(&w(name));
    let r = unsafe { RegQueryValueExW(key as u32, nm.as_ptr(), 0, &mut ty, buf.as_mut_ptr() as *mut u8, &mut n) };
    unsafe { RegCloseKey(key as u32) };
    if r != 0 || !(ty == 1 || ty == 2) {
        return None;
    }
    let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    buf.truncate(len);
    Some(buf)
}

/// Whether HKCR\`path` exists.
pub fn reg_exists(path: &[u16]) -> bool {
    let mut key = 0;
    if !open_class(path, &mut key) {
        return false;
    }
    unsafe { RegCloseKey(key as u32) };
    true
}

/// HKCR\`path`'s subkeys.
pub fn reg_subkeys(path: &[u16]) -> Vec<Vec<u16>> {
    let mut key = 0;
    let mut out = Vec::new();
    if !open_class(path, &mut key) {
        return out;
    }
    for i in 0.. {
        let mut buf = [0u16; 260];
        let mut n = 260;
        if unsafe { RegEnumKeyExW(key as u32, i, buf.as_mut_ptr(), &mut n, 0, core::ptr::null_mut(), core::ptr::null_mut(), 0) } != 0 {
            break;
        }
        out.push(buf[..n as usize].to_vec());
    }
    unsafe { RegCloseKey(key as u32) };
    out
}

/// Delete HKCR\`path` and its subkeys.
fn reg_delete_tree(path: &[u16]) {
    for k in reg_subkeys(path) {
        let mut sub = path.to_vec();
        sub.push(b'\\' as u16);
        sub.extend_from_slice(&k);
        reg_delete_tree(&sub);
    }
    let p = z(path);
    unsafe { RegDeleteKeyW(HKEY_CLASSES_ROOT, p.as_ptr()) };
}

fn gs(g: &Guid) -> alloc::string::String {
    alloc::string::String::from_utf16_lossy(&guid_string(g))
}

fn hexver(major: u16, minor: u16) -> alloc::string::String {
    alloc::format!("{major:x}.{minor:x}")
}

/// RegisterTypeLib's work: HKCR\TypeLib\{libid}\ver (its name, FLAGS,
/// HELPDIR, lcid\win32 = the path) and HKCR\Interface\{iid} for its
/// interfaces that the type library marshaler serves (dual,
/// oleautomation, dispinterfaces).
pub fn register(lib: &TypeLib, path: &[u16], helpdir: &[u16]) -> u32 {
    let base = alloc::format!("TypeLib\\{}\\{}", gs(&lib.guid), hexver(lib.major, lib.minor));
    let name = if lib.doc.is_empty() { &lib.name } else { &lib.doc };
    let mut ok = reg_set(&base, "", name);
    ok &= reg_set(&alloc::format!("{base}\\{:x}\\{}", lib.lcid, WIN[0]), "", path);
    ok &= reg_set(&alloc::format!("{base}\\FLAGS"), "", &w(&alloc::format!("{}", lib.flags & !8)));
    ok &= reg_set(&alloc::format!("{base}\\HELPDIR"), "", helpdir);
    if !ok {
        return TYPE_E_REGISTRYACCESS;
    }
    for info in lib.infos.iter().filter(|i| !i.dead) {
        let marshaled = match info.kind {
            TKIND_DISPATCH => true,
            TKIND_INTERFACE => info.flags & (TYPEFLAG_FOLEAUTOMATION | TYPEFLAG_FDUAL) != 0,
            _ => false,
        };
        if !marshaled {
            continue;
        }
        let ik = alloc::format!("Interface\\{}", gs(&info.guid));
        // A plain dispinterface goes through IDispatch's proxy.
        let ps = if info.kind == TKIND_DISPATCH && !info.dual() { crate::com::CLSID_PSDISPATCH } else { crate::com::CLSID_PSOAINTERFACE };
        reg_set(&ik, "", &info.name);
        reg_set(&alloc::format!("{ik}\\ProxyStubClsid"), "", &guid_string(&ps));
        reg_set(&alloc::format!("{ik}\\ProxyStubClsid32"), "", &guid_string(&ps));
        reg_set(&alloc::format!("{ik}\\TypeLib"), "", &guid_string(&lib.guid));
        reg_set(&alloc::format!("{ik}\\TypeLib"), "Version", &w(&hexver(lib.major, lib.minor)));
    }
    S_OK
}

fn parse_hex(s: &[u16]) -> Option<u32> {
    if s.is_empty() || s.len() > 8 {
        return None;
    }
    s.iter().try_fold(0u32, |n, &c| Some(n << 4 | char::from_u32(c as u32)?.to_digit(16)?))
}

/// QueryPathOfRegTypeLib's work: the registered file of a library (the
/// version asked for, else the newest with its major version).
pub fn reg_path(g: &Guid, major: u16, minor: u16, lcid: u32) -> Option<Vec<u16>> {
    let r = reg_path_of(g, major, minor, lcid);
    if r.is_none() && *g == LIBID_STDOLE {
        // stdole2.tlb (stdole32.tlb for 1.0), built in: in the system
        // directory, where LoadTypeLib finds it.
        let mut buf = [0u16; 260];
        let n = unsafe { GetSystemDirectoryW(buf.as_mut_ptr(), 260) } as usize;
        let mut p = buf[..n.min(260)].to_vec();
        p.extend(w(if major == 1 { "\\STDOLE32.TLB" } else { "\\STDOLE2.TLB" }));
        return Some(p);
    }
    if r.is_none() && crate::tracing() {
        crate::trace(format_args!("type library {} {major}.{minor} not registered", gs(g)));
    }
    r
}

/// The names of a library's files under its language: this width's,
/// then the other's (its types serve as well: see `to_native`).
const WIN: [&str; 2] = if PTR == 8 { ["win64", "win32"] } else { ["win32", "win64"] };

fn reg_path_of(g: &Guid, major: u16, minor: u16, lcid: u32) -> Option<Vec<u16>> {
    let lk = alloc::format!("TypeLib\\{}", gs(g));
    let mut best: Option<(u16, Vec<u16>)> = None;
    for v in reg_subkeys(&w(&lk)) {
        let Some(dot) = v.iter().position(|&c| c == b'.' as u16) else { continue };
        let (Some(ma), Some(mi)) = (parse_hex(&v[..dot]), parse_hex(&v[dot + 1..])) else { continue };
        if ma as u16 != major || (mi as u16) < minor {
            continue;
        }
        if best.as_ref().is_none_or(|b| (mi as u16) > b.0) {
            best = Some((mi as u16, v));
        }
    }
    let (_, ver) = best?;
    let mut vk = w(&lk);
    vk.push(b'\\' as u16);
    vk.extend_from_slice(&ver);
    for l in [alloc::format!("{lcid:x}"), alloc::format!("{:x}", lcid & 0x3ff), "0".into(), "9".into()] {
        for win in WIN {
            let mut k = vk.clone();
            k.extend(alloc::format!("\\{l}\\{win}").encode_utf16());
            if let Some(p) = reg_get(&k, "") {
                return Some(p);
            }
        }
    }
    // Any language's (a library registered for its own).
    for l in reg_subkeys(&vk) {
        if l.iter().all(|&c| char::from_u32(c as u32).is_some_and(|c| c.is_ascii_hexdigit())) {
            for win in WIN {
                let mut k = vk.clone();
                k.push(b'\\' as u16);
                k.extend_from_slice(&l);
                k.push(b'\\' as u16);
                k.extend(w(win));
                if let Some(p) = reg_get(&k, "") {
                    return Some(p);
                }
            }
        }
    }
    None
}

/// LoadRegTypeLib's work.
pub fn load_reg(g: &Guid, major: u16, minor: u16) -> Result<&'static TypeLib, u32> {
    if *g == LIBID_STDOLE {
        return Ok(stdole());
    }
    if let Some(l) = LIBS.with(|l| l.iter().find(|l| l.guid == *g && l.major == major && l.minor >= minor).copied()) {
        return Ok(l);
    }
    let Some(path) = reg_path(g, major, minor, 0) else {
        return Err(TYPE_E_LIBNOTREGISTERED);
    };
    load(&path)
}

/// The type library that describes an interface (HKCR\Interface\{iid}\
/// TypeLib), and the interface's index there.
pub fn interface_info(iid: &Guid) -> Option<(&'static TypeLib, usize)> {
    if let Some(r) = LIBS.with(|l| l.iter().find_map(|l| l.find_guid(iid).map(|i| (*l, i)))) {
        return Some(r);
    }
    let mut k = w("Interface\\");
    k.extend_from_slice(&guid_string(iid));
    k.extend(w("\\TypeLib"));
    let lg = parse_guid(&reg_get(&k, "")?)?;
    let ver = reg_get(&k, "Version").unwrap_or_else(|| w("1.0"));
    let dot = ver.iter().position(|&c| c == b'.' as u16).unwrap_or(ver.len());
    let major = parse_hex(&ver[..dot]).unwrap_or(1) as u16;
    let minor = ver.get(dot + 1..).and_then(parse_hex).unwrap_or(0) as u16;
    let lib = load_reg(&lg, major, 0).or_else(|_| load_reg(&lg, major, minor)).ok()?;
    Some((lib, lib.find_guid(iid)?))
}

// ---- Exports ----

/// A library pointer from ITypeLib (only W32OLE's own).
pub unsafe fn from_itypelib(p: usize) -> Option<&'static TypeLib> {
    if p == 0 {
        return None;
    }
    let lib = p as *const TypeLib;
    (unsafe { (*lib).vtbl } == crate::typeinfo::typelib_vtbl()).then(|| unsafe { &*lib })
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn LoadTypeLib(path: *const u16, out: *mut usize) -> u32 {
    unsafe { LoadTypeLibEx(path, 2, out) }
}

/// LoadTypeLibEx: REGKIND_DEFAULT (0) and REGKIND_REGISTER (1) register
/// the library, REGKIND_NONE (2) does not.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn LoadTypeLibEx(path: *const u16, kind: u32, out: *mut usize) -> u32 {
    if out.is_null() || path.is_null() {
        return E_INVALIDARG;
    }
    unsafe { *out = 0 };
    let p = unsafe { wstr(path) }.to_vec();
    match load(&p) {
        Ok(lib) => {
            if kind != 2 && lib.guid != LIBID_STDOLE {
                let dir_end = p.iter().rposition(|&c| c == b'\\' as u16).map_or(0, |i| i + 1);
                register(lib, &p, &p[..dir_end]);
            }
            unsafe { *out = lib as *const TypeLib as usize };
            S_OK
        }
        Err(e) => e,
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn LoadRegTypeLib(g: *const Guid, major: u32, minor: u32, _lcid: u32, out: *mut usize) -> u32 {
    if out.is_null() || g.is_null() {
        return E_INVALIDARG;
    }
    unsafe { *out = 0 };
    match load_reg(unsafe { &*g }, major as u16, minor as u16) {
        Ok(lib) => {
            unsafe { *out = lib as *const TypeLib as usize };
            S_OK
        }
        Err(e) => e,
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn QueryPathOfRegTypeLib(g: *const Guid, major: u32, minor: u32, lcid: u32, out: *mut *mut u16) -> u32 {
    if out.is_null() || g.is_null() {
        return E_INVALIDARG;
    }
    match reg_path(unsafe { &*g }, major as u16, minor as u16, lcid) {
        Some(p) => {
            let b = crate::bstr::from_slice(&p);
            unsafe { *out = b };
            if b.is_null() { E_OUTOFMEMORY } else { S_OK }
        }
        None => TYPE_E_LIBNOTREGISTERED,
    }
}

/// RegisterTypeLib: a server registering its type library (REGSVR32,
/// Delphi's "/regserver").
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn RegisterTypeLib(tl: usize, path: *const u16, help: *const u16) -> u32 {
    let Some(lib) = (unsafe { from_itypelib(tl) }) else {
        return S_OK;
    };
    if path.is_null() {
        return E_INVALIDARG;
    }
    register(lib, unsafe { wstr(path) }, unsafe { wstr(help) })
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn RegisterTypeLibForUser(tl: u32, path: *const u16, help: *const u16) -> u32 {
    unsafe { RegisterTypeLib(tl as usize, path, help) }
}

/// UnRegisterTypeLib: its version's key, and its interfaces' keys.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn UnRegisterTypeLib(g: *const Guid, major: u32, minor: u32, _lcid: u32, _kind: u32) -> u32 {
    if g.is_null() {
        return E_INVALIDARG;
    }
    let g = unsafe { &*g };
    if let Ok(lib) = load_reg(g, major as u16, minor as u16) {
        for info in lib.infos.iter().filter(|i| !i.dead) {
            if matches!(info.kind, TKIND_INTERFACE | TKIND_DISPATCH) {
                let mut k = w("Interface\\");
                k.extend_from_slice(&guid_string(&info.guid));
                let mut tk = k.clone();
                tk.extend(w("\\TypeLib"));
                if reg_get(&tk, "").and_then(|s| parse_guid(&s)) == Some(*g) {
                    reg_delete_tree(&k);
                }
            }
        }
    }
    let lk = alloc::format!("TypeLib\\{}", gs(g));
    reg_delete_tree(&w(&alloc::format!("{lk}\\{}", hexver(major as u16, minor as u16))));
    if reg_subkeys(&w(&lk)).is_empty() {
        reg_delete_tree(&w(&lk));
    }
    S_OK
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn UnRegisterTypeLibForUser(g: *const Guid, major: u32, minor: u32, lcid: u32, kind: u32) -> u32 {
    unsafe { UnRegisterTypeLib(g, major, minor, lcid, kind) }
}

/// LHashValOfNameSys: the hash ITypeLib::IsName and FindName take (they
/// do not use it here, but callers compute it).
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn LHashValOfNameSys(_sys: u32, lcid: u32, name: *const u16) -> u32 {
    let mut h: u32 = 0x0deb_7f3a;
    for &c in unsafe { wstr(name) } {
        let c = if (b'a' as u16..=b'z' as u16).contains(&c) { c - 32 } else { c };
        h = h.wrapping_mul(37).wrapping_add(c as u32);
    }
    (h % 65599) & 0xffff | (lcid & 0xff) << 16
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn LHashValOfNameSysA(sys: u32, lcid: u32, name: *const u8) -> u32 {
    let mut v = Vec::new();
    let mut p = name;
    if !p.is_null() {
        while unsafe { *p } != 0 {
            v.push(unsafe { *p } as u16);
            p = unsafe { p.add(1) };
        }
    }
    v.push(0);
    unsafe { LHashValOfNameSys(sys, lcid, v.as_ptr()) }
}
