//! Linked objects (OleCreateLink, OleCreateLinkToFile): OLE's link
//! object is the default handler (handler.rs) with a source in place of a
//! storage of its own: a moniker, which running the object binds (a file
//! is loaded by its class's server). The container's storage has the
//! class StdOleLink, the pictures, and the "\1Ole" stream with the
//! moniker, when to update and the time of the source it was last updated
//! from (MS-OLEDS 2.3.3).

use alloc::vec::Vec;

use crate::com::Guid;
use crate::dataobj::Format;
use crate::{call_method, E_INVALIDARG, S_OK};

pub const CLSID_STDOLELINK: Guid = Guid::ole(0x0000_0300);
pub const IID_IOLELINK: Guid = Guid::ole(0x0000_011d);
pub const OLEUPDATE_ALWAYS: u32 = 1;
pub const OLEUPDATE_ONCALL: u32 = 3;

unsafe extern "stdcall" {
    #[link_name = "W32KERN.GetFullPathNameW"]
    fn GetFullPathNameW(name: *const u16, n: u32, p: *mut u16, part: usize) -> u32;
}

/// What a link has beside the handler's: its source (a reference).
pub struct Link {
    pub mk: usize,
    pub options: u32,
    /// The source's time of last change when the pictures were taken.
    pub time: u64,
}

impl Drop for Link {
    fn drop(&mut self) {
        if self.mk != 0 {
            unsafe { crate::release(self.mk) };
        }
    }
}

/// The source's time of last change (0: not known).
pub fn source_time(mk: usize) -> u64 {
    let (mut bc, mut t) = (0usize, 0u64);
    unsafe {
        crate::moniker::CreateBindCtx(0, &mut bc);
        let r = call_method(mk, 16, &[bc, 0, &mut t as *mut u64 as usize]);
        crate::release(bc);
        if r == S_OK { t } else { 0 }
    }
}

/// The "\1Ole" stream.
pub fn bytes(l: &Link, class: &Guid) -> Vec<u8> {
    let mut v = Vec::new();
    let word = |v: &mut Vec<u8>, n: u32| v.extend_from_slice(&n.to_le_bytes());
    // The version, a linked object, when to update, reserved; no reserved
    // and no relative moniker.
    for n in [0x0200_0001, 1, l.options, 0, 0, 0] {
        word(&mut v, n);
    }
    let mk = crate::moniker::to_bytes(l.mk).unwrap_or_default();
    // (A moniker's size counts itself.)
    word(&mut v, if mk.is_empty() { 0 } else { mk.len() as u32 + 4 });
    v.extend(mk);
    word(&mut v, u32::MAX);
    v.extend_from_slice(&class.to_bytes());
    word(&mut v, 0);
    word(&mut v, 0);
    for t in [l.time, l.time, l.time] {
        v.extend_from_slice(&t.to_le_bytes());
    }
    v
}

/// A link and its source's class from the stream.
pub fn parse(b: &[u8]) -> Option<(Link, Option<Guid>)> {
    let word = |o: usize| b.get(o..o.checked_add(4)?).map(|w| u32::from_le_bytes([w[0], w[1], w[2], w[3]]));
    if word(4)? & 1 == 0 {
        return None;
    }
    let options = word(8)?;
    let mut o = 16;
    let mut mk = None;
    // The reserved, the relative and the absolute moniker: the last is
    // what counts. (The relative one would need the container's path.)
    for k in 0..3 {
        let n = word(o)? as usize;
        o += 4;
        if n == 0 {
            continue;
        }
        let end = o.checked_add(n.checked_sub(4)?)?;
        let mut rest = b.get(o..end)?;
        if k == 2 {
            mk = crate::moniker::read(&mut |n| {
                let (a, z) = (rest.get(..n)?, rest.get(n..)?);
                rest = z;
                Some(a.to_vec())
            });
        }
        o = end;
    }
    let mut l = Link { mk: mk?, options, time: 0 };
    let mut class = None;
    if word(o) == Some(u32::MAX) {
        if let Some(g) = b.get(o + 4..o + 20) {
            class = Some(Guid::from_bytes(g));
            let name = word(o + 20).unwrap_or(0) as usize;
            let at = (o + 28).saturating_add(name);
            if let (Some(lo), Some(hi)) = (word(at), word(at.saturating_add(4))) {
                l.time = lo as u64 | (hi as u64) << 32;
            }
        }
    }
    Some((l, class))
}

/// OleCreateLink(moniker, iid, renderopt, format, site, storage, ppv)
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn OleCreateLink(mk: usize, iid: *const Guid, render: u32, fmt: *const Format, site: usize, stg: usize, o: *mut usize) -> u32 {
    if mk == 0 || iid.is_null() || o.is_null() || stg == 0 {
        return E_INVALIDARG;
    }
    unsafe {
        *o = 0;
        crate::handler::create_link(mk, None, iid, render, fmt, site, stg, o)
    }
}

/// OleCreateLinkToFile(file, iid, renderopt, format, site, storage, ppv):
/// a package with the file's name for a file without a server.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn OleCreateLinkToFile(file: *const u16, iid: *const Guid, render: u32, fmt: *const Format, site: usize, stg: usize, o: *mut usize) -> u32 {
    if file.is_null() || iid.is_null() || o.is_null() || stg == 0 {
        return E_INVALIDARG;
    }
    unsafe {
        *o = 0;
        let mut full = alloc::vec![0u16; 300];
        let n = GetFullPathNameW(file, 300, full.as_mut_ptr(), 0) as usize;
        if n == 0 || n >= 300 {
            return 0x8004_01ea; // MK_E_CANTOPENFILE
        }
        let mut clsid = Guid::ole(0);
        let r = crate::storage::GetClassFile(full.as_ptr(), &mut clsid as *mut Guid as *mut u8);
        if crate::tracing() {
            crate::trace(format_args!("OleCreateLinkToFile {} render {render}: class {r:#x}", alloc::string::String::from_utf16_lossy(&full[..n])));
        }
        if r != S_OK {
            let r = crate::package::package(&full[..n], stg, true);
            return if r != S_OK { r } else { crate::dataobj::OleLoad(stg, iid, site, o) };
        }
        let mut mk = 0usize;
        crate::moniker::CreateFileMoniker(full.as_ptr(), &mut mk);
        let r = crate::handler::create_link(mk, None, iid, render, fmt, site, stg, o);
        crate::release(mk);
        r
    }
}

/// "Link Source" from a data object: the moniker, then its object's class
/// (which may be left out).
fn source(data: usize) -> Option<(usize, Option<Guid>)> {
    let b = crate::dataobj::stream_format(data, crate::dataobj::named(c"Link Source"))?;
    let mut rest = &b[..];
    let mk = crate::moniker::read(&mut |n| {
        let (a, z) = (rest.get(..n)?, rest.get(n..)?);
        rest = z;
        Some(a.to_vec())
    })?;
    Some((mk, rest.get(..16).map(Guid::from_bytes).filter(|g| *g != Guid::from_bytes(&[0; 16]))))
}

/// OleQueryLinkFromData: whether a link can be made from the data.
#[unsafe(no_mangle)]
pub extern "stdcall" fn OleQueryLinkFromData(data: usize) -> u32 {
    if data == 0 {
        E_INVALIDARG
    } else if crate::dataobj::has_stream(data, crate::dataobj::named(c"Link Source")) {
        S_OK
    } else {
        crate::S_FALSE
    }
}

/// OleCreateLinkFromData(data, iid, renderopt, format, site, storage,
/// ppv): a link to what was copied (Paste Link).
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn OleCreateLinkFromData(data: usize, iid: *const Guid, render: u32, fmt: *const Format, site: usize, stg: usize, o: *mut usize) -> u32 {
    if data == 0 || iid.is_null() || o.is_null() || stg == 0 {
        return E_INVALIDARG;
    }
    unsafe {
        *o = 0;
        let Some((mk, class)) = source(data) else {
            return 0x8004_000a; // OLE_E_CANT_BINDTOSOURCE
        };
        let r = crate::handler::create_link(mk, class, iid, render, fmt, site, stg, o);
        if crate::tracing() {
            crate::trace(format_args!("OleCreateLinkFromData render {render}: {r:#x}"));
        }
        crate::release(mk);
        r
    }
}
