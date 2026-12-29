//! The standard hyperlink object (StdHlink): IHlink and IPersistStream.

use alloc::boxed::Box;
use alloc::vec::Vec;

use crate::com::*;
use crate::{com_thunks, PTR};

const HLINKSETF_TARGET: u32 = 1;
const HLINKSETF_LOCATION: u32 = 2;
/// GetFriendlyName's "make one from the target" (TRYPRETTYTARGET,
/// TRYFULLTARGET).
const HLFNAMEF_TARGET: u32 = 2 | 4;
const IID_HLINKTARGET_SERVICE: Guid = IID_IHLINKTARGET;

#[derive(Clone, Default)]
pub struct Data {
    pub target: Option<Ref>,
    pub location: Option<Wide>,
    pub friendly: Option<Wide>,
    pub frame: Option<Wide>,
    pub params: Option<Wide>,
}

/// The object: IHlink's vtable first, IPersistStream's after it.
#[repr(C)]
pub struct Link {
    vtbl: *const Fp,
    persist: *const Fp,
    refs: u32,
    site: Option<Ref>,
    site_data: u32,
    pub d: Data,
}

pub fn new(d: Data, site: usize, site_data: u32) -> usize {
    Box::into_raw(Box::new(Link { vtbl: LINK_VTBL.0.as_ptr(), persist: PERSIST_VTBL.0.as_ptr(), refs: 1, site: Ref::of(site), site_data, d })) as usize
}

/// The data of any IHlink (rs2's or another's).
pub fn data_of(l: usize) -> Data {
    if unsafe { *(l as *const *const Fp) } == LINK_VTBL.0.as_ptr() {
        return unsafe { (*(l as *const Link)).d.clone() };
    }
    let (mut mk, mut loc, mut name, mut frame) = (0usize, 0usize, 0usize, 0usize);
    let a = |p: &mut usize| p as *mut usize as usize;
    call(l, 6, &[0, a(&mut mk), a(&mut loc)]);
    call(l, 10, &[0, a(&mut name)]);
    call(l, 12, &[a(&mut frame)]);
    let s = |p: usize| {
        let v = wide_some(p);
        task_free(p);
        v
    };
    Data { target: Ref::take(mk), location: s(loc), friendly: s(name), frame: s(frame), params: None }
}

// ---- IUnknown ----

unsafe extern "C" fn qi(this: *mut Link, iid: *const Guid, o: *mut usize) -> u32 {
    if o.is_null() || iid.is_null() {
        return E_POINTER;
    }
    let g = unsafe { iid.read_unaligned() };
    let v = if g == IID_IUNKNOWN || g == IID_IHLINK {
        this as usize
    } else if g == IID_IPERSISTSTREAM || g == IID_IPERSIST {
        this as usize + PTR
    } else {
        if tracing() {
            trace(format_args!("IHlink::QueryInterface {g:02x?}: none"));
        }
        put(o, 0);
        return E_NOINTERFACE;
    };
    unsafe { (*this).refs += 1 };
    put(o, v);
    S_OK
}

unsafe extern "C" fn addref(this: *mut Link) -> u32 {
    unsafe {
        (*this).refs += 1;
        (*this).refs
    }
}

unsafe extern "C" fn unref(this: *mut Link) -> u32 {
    unsafe {
        (*this).refs -= 1;
        let n = (*this).refs;
        if n == 0 {
            drop(Box::from_raw(this));
        }
        n
    }
}

// ---- IHlink ----

unsafe extern "C" fn set_site(this: &mut Link, site: usize, data: u32) -> u32 {
    this.site = Ref::of(site);
    this.site_data = data;
    S_OK
}

unsafe extern "C" fn get_site(this: &mut Link, site: *mut usize, data: *mut u32) -> u32 {
    put(site, give(&this.site));
    put(data, this.site_data);
    S_OK
}

unsafe extern "C" fn set_moniker(this: &mut Link, fl: u32, mk: usize, loc: usize) -> u32 {
    if fl & !(HLINKSETF_TARGET | HLINKSETF_LOCATION) != 0 {
        return E_INVALIDARG;
    }
    if fl & HLINKSETF_TARGET != 0 {
        this.d.target = Ref::of(mk);
    }
    if fl & HLINKSETF_LOCATION != 0 {
        this.d.location = wide_some(loc);
    }
    S_OK
}

unsafe extern "C" fn get_moniker(this: &mut Link, _which: u32, mk: *mut usize, loc: *mut usize) -> u32 {
    put(mk, give(&this.d.target));
    if !loc.is_null() {
        put(loc, task_str(this.d.location.as_deref()));
    }
    S_OK
}

unsafe extern "C" fn set_string(this: &mut Link, fl: u32, target: usize, loc: usize) -> u32 {
    if fl & !(HLINKSETF_TARGET | HLINKSETF_LOCATION) != 0 {
        return E_INVALIDARG;
    }
    if fl & HLINKSETF_TARGET != 0 {
        this.d.target = wide_some(target).and_then(|s| moniker_of(&s));
    }
    if fl & HLINKSETF_LOCATION != 0 {
        this.d.location = wide_some(loc);
    }
    S_OK
}

unsafe extern "C" fn get_string(this: &mut Link, which: u32, target: *mut usize, loc: *mut usize) -> u32 {
    // HLINKGETREF_DEFAULT, _ABSOLUTE, _RELATIVE.
    if which > 2 {
        put(target, 0);
        put(loc, 0);
        return E_INVALIDARG;
    }
    if !target.is_null() {
        put(target, task_str(this.d.target.as_ref().and_then(|m| name_of(m.get())).as_deref()));
    }
    if !loc.is_null() {
        put(loc, task_str(this.d.location.as_deref()));
    }
    S_OK
}

unsafe extern "C" fn set_name(this: &mut Link, s: usize) -> u32 {
    this.d.friendly = wide_some(s);
    S_OK
}

/// What a link with no friendly name is called: its target, its location.
fn made_name(d: &Data) -> Option<Wide> {
    let t = d.target.as_ref().and_then(|m| name_of(m.get()));
    match (t, &d.location) {
        (Some(mut t), Some(l)) => {
            t.extend(" - ".encode_utf16());
            t.extend_from_slice(l);
            Some(t)
        }
        (t, l) => t.or_else(|| l.clone()),
    }
}

unsafe extern "C" fn get_name(this: &mut Link, how: u32, o: *mut usize) -> u32 {
    if o.is_null() {
        return E_INVALIDARG;
    }
    let s = this.d.friendly.clone().or_else(|| if how & HLFNAMEF_TARGET != 0 { made_name(&this.d) } else { None });
    put(o, task_str(s.as_deref()));
    S_OK
}

unsafe extern "C" fn set_frame(this: &mut Link, s: usize) -> u32 {
    this.d.frame = wide_some(s);
    S_OK
}

/// A string out; S_FALSE and null when there is none.
fn put_str(o: *mut usize, s: &Option<Wide>) -> u32 {
    if o.is_null() {
        return E_INVALIDARG;
    }
    put(o, task_str(s.as_deref()));
    if s.is_some() { S_OK } else { S_FALSE }
}

unsafe extern "C" fn get_frame(this: &mut Link, o: *mut usize) -> u32 {
    put_str(o, &this.d.frame)
}

unsafe extern "C" fn misc_status(_this: usize, o: *mut u32) -> u32 {
    if o.is_null() {
        return E_INVALIDARG;
    }
    put(o, 0);
    S_OK
}

unsafe extern "C" fn set_params(this: &mut Link, s: usize) -> u32 {
    this.d.params = wide_some(s);
    S_OK
}

unsafe extern "C" fn get_params(this: &mut Link, o: *mut usize) -> u32 {
    put_str(o, &this.d.params)
}

unsafe extern "C" fn navigate(this: *mut Link, fl: u32, bc: usize, bscb: usize, hbc: usize) -> u32 {
    // The target may let go of the link meanwhile.
    let me = Ref::of(this as usize);
    let (d, site, data) = unsafe { ((*this).d.clone(), (*this).site.clone(), (*this).site_data) };
    if tracing() {
        trace(format_args!("IHlink::Navigate {fl:#x} {} # {}", show(&d.target.as_ref().and_then(|m| name_of(m.get()))), show(&d.location)));
    }
    if let Some(s) = &site {
        // IHlinkSite::ReadyToNavigate.
        let r = call(s.get(), 5, &[data as usize, 0]);
        if failed(r) && r != E_NOTIMPL {
            return r;
        }
    }
    let r = go(&d, &site, data, fl, bc, bscb, hbc);
    if let Some(s) = &site {
        // IHlinkSite::OnNavigationComplete.
        call(s.get(), 6, &[data as usize, 0, r as usize, 0]);
    }
    drop(me);
    r
}

/// Find the link's target and have it navigate to the location; a target
/// that is no IHlinkTarget is opened as the desktop opens it.
fn go(d: &Data, site: &Option<Ref>, data: u32, fl: u32, bc: usize, bscb: usize, hbc: usize) -> u32 {
    let loc = d.location.as_ref().map(|l| wz(l));
    let jump = |t: usize| {
        // IHlinkTarget: SetBrowseContext, Navigate.
        call(t, 3, &[hbc]);
        let r = call(t, 5, &[fl as usize, loc.as_ref().map_or(0, |l| l.as_ptr() as usize)]);
        release(t);
        r
    };
    let Some(mk) = &d.target else {
        // Within the container: the site knows its target.
        let mut t = 0usize;
        if let Some(s) = site {
            let g = &IID_HLINKTARGET_SERVICE as *const Guid as usize;
            call(s.get(), 3, &[data as usize, g, g, &mut t as *mut usize as usize]);
        }
        return if t != 0 { jump(t) } else { E_FAIL };
    };
    let mut unk = 0usize;
    if hbc != 0 {
        // IHlinkBrowseContext::GetObject: a target already open there.
        call(hbc, 4, &[mk.get(), 1, &mut unk as *mut usize as usize]);
    }
    if unk == 0 {
        let ctx = if bc != 0 { Ref::of(bc) } else { bind_ctx() };
        let ctx = ctx.as_ref().map_or(0, Ref::get);
        if bscb != 0 && ctx != 0 {
            unsafe { RegisterBindStatusCallback(ctx, bscb, core::ptr::null_mut(), 0) };
        }
        // IMoniker::BindToObject: a document that is running.
        if class_of(mk.get()) != CLSID_URLMONIKER {
            call(mk.get(), 8, &[ctx, 0, &IID_IUNKNOWN as *const Guid as usize, &mut unk as *mut usize as usize]);
        }
        if unk != 0 && hbc != 0 {
            let mut cookie = 0u32;
            call(hbc, 3, &[0, unk, mk.get(), &mut cookie as *mut u32 as usize]);
        }
    }
    if let Some(unk) = Ref::take(unk)
        && let Some(t) = query(unk.get(), &IID_IHLINKTARGET)
    {
        return jump(t);
    }
    let Some(mut name) = name_of(mk.get()) else { return E_FAIL };
    if class_of(mk.get()) == CLSID_URLMONIKER
        && let Some(l) = &d.location
    {
        name.push(b'#' as u16);
        name.extend_from_slice(l);
    }
    // SW_SHOWNORMAL; over 32 is well.
    let r = unsafe { ShellExecuteW(0, core::ptr::null(), wz(&name).as_ptr(), core::ptr::null(), core::ptr::null(), 1) };
    match r {
        33.. => S_OK,
        // SE_ERR_FNF, _PNF and ERROR_FILE_NOT_FOUND's kin as HRESULTs.
        0 => E_FAIL,
        e => 0x8007_0000 | e as u32,
    }
}

unsafe extern "stdcall" {
    #[link_name = "W32OLE.RegisterBindStatusCallback"]
    fn RegisterBindStatusCallback(bc: usize, cb: usize, prev: *mut usize, reserved: usize) -> u32;
    #[link_name = "W32SHELL.ShellExecuteW"]
    fn ShellExecuteW(h: usize, verb: *const u16, file: *const u16, params: *const u16, dir: *const u16, show: u32) -> usize;
}

// ---- IPersistStream: the "Hyperlink Object" of [MS-OSHARED] 2.3.7.1 ----

const HAS_MONIKER: u32 = 1;
const ABSOLUTE: u32 = 2;
const HAS_LOCATION: u32 = 8;
const HAS_NAME: u32 = 0x10;
const HAS_GUID: u32 = 0x20;
const HAS_TIME: u32 = 0x40;
const HAS_FRAME: u32 = 0x80;
const AS_STRING: u32 = 0x100;

fn link(p: usize) -> *mut Link {
    (p - PTR) as *mut Link
}

unsafe extern "C" fn p_qi(this: usize, iid: *const Guid, o: *mut usize) -> u32 {
    unsafe { qi(link(this), iid, o) }
}

unsafe extern "C" fn p_addref(this: usize) -> u32 {
    unsafe { addref(link(this)) }
}

unsafe extern "C" fn p_release(this: usize) -> u32 {
    unsafe { unref(link(this)) }
}

unsafe extern "C" fn p_class(_this: usize, o: *mut Guid) -> u32 {
    if o.is_null() {
        return E_POINTER;
    }
    unsafe { o.write_unaligned(CLSID_STDHLINK) };
    S_OK
}

unsafe extern "C" fn p_dirty(_this: usize) -> u32 {
    S_OK
}

/// A HyperlinkString: its length in characters with the NUL, and those.
fn push_str(v: &mut Vec<u8>, s: &[u16]) {
    v.extend_from_slice(&(s.len() as u32 + 1).to_le_bytes());
    for c in s.iter().chain(core::iter::once(&0)) {
        v.extend_from_slice(&c.to_le_bytes());
    }
}

fn image(d: &Data) -> Vec<u8> {
    let target = d.target.as_ref().and_then(|m| name_of(m.get()));
    let mut fl = 0;
    for (has, f) in [(target.is_some(), HAS_MONIKER | ABSOLUTE | AS_STRING), (d.location.is_some(), HAS_LOCATION), (d.friendly.is_some(), HAS_NAME), (d.frame.is_some(), HAS_FRAME)] {
        if has {
            fl |= f;
        }
    }
    let mut v = Vec::new();
    v.extend_from_slice(&2u32.to_le_bytes());
    v.extend_from_slice(&fl.to_le_bytes());
    for s in [&d.friendly, &d.frame, &target, &d.location].into_iter().flatten() {
        push_str(&mut v, s);
    }
    v
}

unsafe extern "C" fn p_save(this: usize, stm: usize, _clear: u32) -> u32 {
    if stm == 0 {
        return E_POINTER;
    }
    write(stm, &image(unsafe { &(*link(this)).d }))
}

unsafe extern "C" fn p_size(this: usize, o: *mut u64) -> u32 {
    if o.is_null() {
        return E_POINTER;
    }
    unsafe { o.write_unaligned(image(&(*link(this)).d).len() as u64) };
    S_OK
}

fn read_wide(stm: usize, n: u32) -> Option<Wide> {
    if n > 0x1_0000 {
        return None;
    }
    let b = read(stm, 2 * n as usize)?;
    let w: Wide = b.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
    let end = w.iter().position(|&c| c == 0).unwrap_or(w.len());
    Some(w[..end].to_vec())
}

fn read_str(stm: usize) -> Option<Wide> {
    let n = read32(stm)?;
    read_wide(stm, n)
}

/// A moniker saved as an object: a URL's or a file's.
fn read_moniker(stm: usize) -> Option<Ref> {
    let g = read(stm, 16)?;
    if g[..] == CLSID_URLMONIKER {
        // Its bytes: the URL and, in newer ones, a GUID, version and flags.
        let n = read32(stm)?;
        let s = read_wide(stm, n / 2)?;
        return moniker_of(&s);
    }
    if g[..] != CLSID_FILEMONIKER {
        return None;
    }
    let up = read(stm, 2)?;
    let n = read32(stm)?;
    if n > 0x1_0000 {
        return None;
    }
    let ansi = read(stm, n as usize)?;
    read(stm, 24)?; // the server's end, a version and 20 reserved bytes
    let mut s: Wide = Vec::new();
    for _ in 0..up[0] {
        s.extend("..\\".encode_utf16());
    }
    if read32(stm)? != 0 {
        let n = read32(stm)?;
        read(stm, 2)?;
        s.extend(read_wide(stm, n / 2)?);
    } else {
        s.extend(ansi.iter().take_while(|&&c| c != 0).map(|&c| c as u16));
    }
    moniker_of(&s)
}

fn load(stm: usize) -> Option<Data> {
    if read32(stm)? != 2 {
        return None;
    }
    let fl = read32(stm)?;
    let mut d = Data::default();
    let some = |s: Wide| Some(s).filter(|s| !s.is_empty());
    if fl & HAS_NAME != 0 {
        d.friendly = some(read_str(stm)?);
    }
    if fl & HAS_FRAME != 0 {
        d.frame = some(read_str(stm)?);
    }
    if fl & HAS_MONIKER != 0 {
        d.target = if fl & AS_STRING != 0 { moniker_of(&read_str(stm)?) } else { Some(read_moniker(stm)?) };
    }
    if fl & HAS_LOCATION != 0 {
        d.location = some(read_str(stm)?);
    }
    if fl & HAS_GUID != 0 {
        read(stm, 16)?;
    }
    if fl & HAS_TIME != 0 {
        read(stm, 8)?;
    }
    Some(d)
}

unsafe extern "C" fn p_load(this: usize, stm: usize) -> u32 {
    if stm == 0 {
        return E_POINTER;
    }
    match load(stm) {
        Some(d) => {
            unsafe { (*link(this)).d = d };
            S_OK
        }
        None => E_FAIL,
    }
}

com_thunks! {
    __l_qi => qi, 12;
    __l_addref => addref, 4;
    __l_release => unref, 4;
    __l_set_site => set_site, 12;
    __l_get_site => get_site, 12;
    __l_set_moniker => set_moniker, 16;
    __l_get_moniker => get_moniker, 16;
    __l_set_string => set_string, 16;
    __l_get_string => get_string, 16;
    __l_set_name => set_name, 8;
    __l_get_name => get_name, 12;
    __l_set_frame => set_frame, 8;
    __l_get_frame => get_frame, 8;
    __l_misc => misc_status, 8;
    __l_navigate => navigate, 20;
    __l_set_params => set_params, 8;
    __l_get_params => get_params, 8;
    __p_qi => p_qi, 12;
    __p_addref => p_addref, 4;
    __p_release => p_release, 4;
    __p_class => p_class, 8;
    __p_dirty => p_dirty, 4;
    __p_load => p_load, 8;
    __p_save => p_save, 12;
    __p_size => p_size, 8;
}

static LINK_VTBL: Vtbl<17> = Vtbl([
    __l_qi, __l_addref, __l_release, __l_set_site, __l_get_site, __l_set_moniker, __l_get_moniker, __l_set_string, __l_get_string, __l_set_name,
    __l_get_name, __l_set_frame, __l_get_frame, __l_misc, __l_navigate, __l_set_params, __l_get_params,
]);
static PERSIST_VTBL: Vtbl<8> = Vtbl([__p_qi, __p_addref, __p_release, __p_class, __p_dirty, __p_load, __p_save, __p_size]);
