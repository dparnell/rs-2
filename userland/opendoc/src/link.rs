//! Links: ODLinkSpec, ODBaseLinkSource/ODLinkSource and ODBaseLink/ODLink
//! (OpenDoc's LinkSpec.idl, LinkSrcB.idl, LinkB.idl).
//!
//! No program on the Warp 4.52 CDs makes links (IBM's multimedia parts
//! leave CreateLink, LinkUpdated and LinkStatusChanged empty), so the
//! ordinals (ODBaseLink 236-238 and ODBaseLinkSource 239-241, between
//! ODBaseDragItemIterator and ODBaseSession; ODLink 356-358, ODLinkSource
//! 365-367 and ODLinkSpec 371-373 among the seven ODInfo/ODLink* classes
//! between ODHelp and ODMenuBar) and the release orders (OpenDoc's
//! published declaration order, private methods last) are assumed.
//!
//! The flow is OpenDoc's:
//!
//! - The source part, on Copy, writes a link spec (draft CreateLinkSpec,
//!   then WriteLinkSpec into the clipboard unit's `OpenDoc:Property:LinkSpec`).
//! - Paste Link: the destination reads it (CreateLinkSpec(0, 0),
//!   ReadLinkSpec) and asks its draft for the link (AcquireLink(0, spec)).
//!   The draft asks the source part to make a link source
//!   (ODPart::CreateLink with the spec's part data): the part makes one
//!   (CreateLinkSource), writes the content into its unit and calls
//!   ContentUpdated. The link gets a copy of the content.
//! - The destination registers (RegisterDependent) and gets
//!   ODPart::LinkUpdated(link, updateID) whenever the content changes: it
//!   locks the link, reads its content unit and unlocks it.
//! - The source part changes the content (Lock, Clear, write,
//!   ContentUpdated, Unlock); with auto-export on (the default) the new
//!   content goes to every link at once, else at Export.
//! - ODFrame::ChangeLinkStatus tells the frame's part (LinkStatusChanged)
//!   when a frame goes into or out of a link.
//!
//! Between documents: a spec names its process (PID), draft and part. When
//! the source is in another process, AcquireLink sends that process the
//! Apple event `rs2l`/`crea` (ipc.rs); it makes the link source as above
//! and exports its content to a link file beside its document (`X.OD` ->
//! `X.L<id>`, the units encoded as in the container file). After each
//! update it writes the file again and sends `rs2l`/`updt` to every
//! process that holds a link to it; there the links read the file and
//! tell their dependents.
//!
//! Persistence: link sources and links are persistent objects with units
//! of their own in the draft (`OpenDoc:Object:LinkSource`/`Link`), which
//! keep their part, content unit, update ID, auto-export flag and, for a
//! link, its source (a local link source's ID, or the source document's
//! file and link source ID). Dependents are not kept: parts register again
//! when they are read back, as in OpenDoc.

use alloc::collections::BTreeMap;
use alloc::vec::Vec;

use crate::ae::{self, code, Desc};
use crate::rt::*;
use crate::storage::{self, Prop, Value};
use crate::*;

/// ODPart's link methods (release order indices).
mod pix {
    pub const LINK_STATUS_CHANGED: usize = 11;
    pub const CREATE_LINK: usize = 46;
    pub const REVEAL_LINK: usize = 47;
    pub const LINK_UPDATED: usize = 48;
}

pub const PROP_LINK_SPEC: &[u8] = b"+//ISO 9070/ANSI::113722::US::CI LABS::OpenDoc:Property:LinkSpec";
pub const TYPE_LINK_SPEC: &[u8] = b"+//ISO 9070/ANSI::113722::US::CI LABS::OpenDoc:Type:LinkSpec";
const OBJ_LINK: &[u8] = b"+//ISO 9070/ANSI::113722::US::CI LABS::OpenDoc:Object:Link";
const OBJ_LINK_SOURCE: &[u8] = b"+//ISO 9070/ANSI::113722::US::CI LABS::OpenDoc:Object:LinkSource";
const TYPE_ULONG: &[u8] = b"+//ISO 9070/ANSI::113722::US::CI LABS::OpenDoc:Type:ULong";
const P_PART: &[u8] = b"rs2:Link:Part";
const P_CONTENT: &[u8] = b"rs2:Link:Content";
const P_UPDATE: &[u8] = b"rs2:Link:UpdateID";
const P_TIME: &[u8] = b"rs2:Link:ChangeTime";
const P_AUTO: &[u8] = b"rs2:Link:AutoExport";
const P_SOURCE: &[u8] = b"rs2:Link:Source";
const P_RDOC: &[u8] = b"rs2:Link:SourceDocument";
const P_RID: &[u8] = b"rs2:Link:SourceID";

/// kODUnknownUpdate.
pub const UNKNOWN_UPDATE: u32 = 0;

static mut NEXT_UPDATE: u32 = 0;

/// A new update ID (unique in this process: the PID in the high bits).
fn new_update_id() -> u32 {
    unsafe {
        NEXT_UPDATE += 1;
        (ae::own_pid() << 20) | (NEXT_UPDATE & 0xfffff)
    }
}

/// ODTime: seconds since 1970 (local time).
fn now() -> u32 {
    let mut dt = os2::DateTime::default();
    unsafe { os2::DosGetDateTime(&mut dt) };
    let (y, m, d) = (dt.year as i64, dt.month as i64, dt.day as i64);
    // days from civil (Howard Hinnant)
    let y2 = if m <= 2 { y - 1 } else { y };
    let era = y2.div_euclid(400);
    let yoe = y2 - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146097 + doe - 719468;
    (days * 86400 + dt.hours as i64 * 3600 + dt.minutes as i64 * 60 + dt.seconds as i64) as u32
}

// ---- raw property values ----

fn put_raw(su: usize, prop: &[u8], ty: &[u8], data: &[u8]) {
    let s = storage::sus(su);
    let v = Value { ty: ty.to_vec(), data: data.to_vec() };
    match s.props.iter_mut().find(|p| p.name == prop) {
        Some(p) => p.vals = alloc::vec![v],
        None => s.props.push(Prop { name: prop.to_vec(), vals: alloc::vec![v] }),
    }
}

fn get_raw(su: usize, prop: &[u8]) -> Option<Vec<u8>> {
    let s = storage::sus(su);
    s.props.iter().find(|p| p.name == prop)?.vals.first().map(|v| v.data.clone())
}

fn put_u32(su: usize, prop: &[u8], v: u32) {
    put_raw(su, prop, TYPE_ULONG, &v.to_le_bytes());
}

fn get_u32(su: usize, prop: &[u8]) -> u32 {
    get_raw(su, prop).filter(|b| b.len() >= 4).map_or(0, |b| bytes_u32(&b))
}

// ---- ODLinkSpec ----

#[derive(Default)]
pub struct SpecState {
    pub pid: u32,
    pub draft: usize,
    pub part: usize,
    pub part_id: u32,
    pub doc: Vec<u8>,
    pub data: Vec<u8>,
}

pub fn spec(this: usize) -> &'static mut SpecState {
    state(cd!(ODLinkSpecCClassData), this)
}

fn spec_bytes(s: &SpecState) -> Vec<u8> {
    let mut b = Vec::new();
    for v in [s.pid, s.draft as u32, s.part_id, s.doc.len() as u32] {
        b.extend_from_slice(&v.to_le_bytes());
    }
    b.extend_from_slice(&s.doc);
    b.extend_from_slice(&s.data);
    b
}

/// The document file of a draft (its container's name).
pub fn doc_file(dr: usize) -> Vec<u8> {
    let d = storage::draft(dr).document;
    if d == 0 {
        return Vec::new();
    }
    let c = storage::doc(d).container;
    if c == 0 { Vec::new() } else { storage::cont(c).file.clone() }
}

methods! {
    /// WriteLinkSpec(su): the spec as a value of its focused property.
    fn WriteLinkSpec(this: usize, ev: usize, su: usize) -> usize {
        if su == 0 {
            od_error(ev, err::ILLEGAL_NULL_INPUT);
            return 0;
        }
        put_raw(su, PROP_LINK_SPEC, TYPE_LINK_SPEC, &spec_bytes(spec(this)));
        0
    }
    fn ReadLinkSpec(this: usize, ev: usize, su: usize) -> usize {
        let Some(b) = (if su == 0 { None } else { get_raw(su, PROP_LINK_SPEC) }).filter(|b| b.len() >= 16) else {
            od_error(ev, err::VALUE_NOT_FOUND);
            return 0;
        };
        let n = bytes_u32(&b[12..]) as usize;
        let s = spec(this);
        s.pid = bytes_u32(&b);
        s.draft = bytes_u32(&b[4..]) as usize;
        s.part_id = bytes_u32(&b[8..]);
        s.doc = b.get(16..16 + n).unwrap_or(&[]).to_vec();
        s.data = b.get(16 + n..).unwrap_or(&[]).to_vec();
        s.part = 0;
        0
    }
    /// InitLinkSpec(part, partData*): made by the draft's CreateLinkSpec.
    fn InitLinkSpec(this: usize, ev: usize, part: usize, data: usize) -> usize {
        call(cd!(ODObjectClassData), crate::obj::ix::INIT_OBJECT, &[this, ev]);
        let s = spec(this);
        s.part = part;
        s.data = if data == 0 { Vec::new() } else { unsafe { ba_bytes(data) }.to_vec() };
        0
    }
    fn GetPart(this: usize, ev: usize) -> usize { spec(this).part }
    /// GetPartData(out ByteArray): a copy the caller frees.
    fn GetPartData(this: usize, ev: usize, out: usize) -> usize {
        ba_fill(out, &spec(this).data);
        0
    }
    /// FromThisDraft: the spec was made (or read) in this process for
    /// the draft that asks.
    fn FromThisDraft(this: usize, ev: usize) -> usize {
        let s = spec(this);
        (s.pid == ae::own_pid() && s.part != 0) as usize
    }
    fn SpecSomUninit(this: usize) -> usize {
        drop_state::<SpecState>(cd!(ODLinkSpecCClassData), this);
        call_parent(cd!(ODLinkSpecCClassData), somsup::so(), somsup::om::SOM_UNINIT, &[this]);
        0
    }
}

pub static SPEC_M: &[(&str, M)] = &[
    ("WriteLinkSpec", WriteLinkSpec::t),
    ("ReadLinkSpec", ReadLinkSpec::t),
    ("InitLinkSpec", InitLinkSpec::t),
    ("GetPart", GetPart::t),
    ("GetPartData", GetPartData::t),
    ("FromThisDraft", FromThisDraft::t),
];
pub static SPEC_O: &[(&str, M)] = &[("SOMObject::somUninit", SpecSomUninit::t)];

/// The draft's CreateLinkSpec(part, partData*).
pub fn create_spec(dr: usize, ev: usize, part: usize, data: usize) -> usize {
    let o = storage::new_of(cd!(ODLinkSpecClassData), "ODLinkSpec");
    if o == 0 {
        return 0;
    }
    InitLinkSpec(o, ev, part, data);
    let s = spec(o);
    s.pid = ae::own_pid();
    s.draft = dr;
    s.doc = doc_file(dr);
    if part != 0 {
        s.part_id = call(cd!(ODPersistentObjectClassData), crate::obj::ix::GET_ID, &[part, ev]) as u32;
        remember_draft(dr);
    }
    o
}

// ---- ODBaseLinkSource ----

#[derive(Default)]
pub struct SourceState {
    pub draft: usize,
    pub part: usize,
    pub content: usize,
    pub update: u32,
    pub time: u32,
    pub auto: bool,
    pub lock: u32,
    /// Links to it in this process.
    pub links: Vec<usize>,
    /// Processes holding links to it.
    pub remote: Vec<u32>,
}

pub fn src(this: usize) -> &'static mut SourceState {
    state(cd!(ODBaseLinkSourceCClassData), this)
}

static mut NEXT_KEY: u32 = 0;

fn new_key() -> u32 {
    unsafe {
        NEXT_KEY += 1;
        NEXT_KEY
    }
}

/// `X.OD` -> `X.L<id>`: the file a link source exports to.
fn link_file(doc: &[u8], id: u32) -> Vec<u8> {
    let dot = doc.iter().rposition(|&c| c == b'.').filter(|&d| !doc[d..].contains(&b'\\'));
    let mut f = doc[..dot.unwrap_or(doc.len())].to_vec();
    f.extend_from_slice(alloc::format!(".L{id}").as_bytes());
    f
}

fn copy_content(from: usize, to: usize) {
    if from == 0 || to == 0 || from == to {
        return;
    }
    storage::sus(to).props.clear();
    storage::copy_su(from, to);
}

/// Give the content to the links (and to other processes).
fn export(this: usize, ev: usize) {
    let s = src(this);
    let (content, update, time) = (s.content, s.update, s.time);
    for l in s.links.clone() {
        let ls = lnk(l);
        copy_content(content, ls.content);
        ls.update = update;
        ls.time = time;
        notify(l, ev);
    }
    if !s.remote.is_empty() {
        let id = call(cd!(ODPersistentObjectClassData), crate::obj::ix::GET_ID, &[this, ev]) as u32;
        let doc = doc_file(s.draft);
        let file = write_link_file(this, &doc, id);
        for pid in s.remote.clone() {
            let r = send(pid, b"updt", &[(code(b"file"), Arg::Text(file.clone())), (code(b"doc "), Arg::Text(doc.clone())),
                (code(b"lsid"), Arg::Long(id)), (code(b"updt"), Arg::Long(update)), (code(b"time"), Arg::Long(time))]);
            match r {
                Ok(mut d) => {
                    ae::AEDisposeDesc(&mut d as *mut Desc as usize);
                }
                Err(_) => src(this).remote.retain(|&p| p != pid),
            }
        }
    }
}

fn write_link_file(this: usize, doc: &[u8], id: u32) -> Vec<u8> {
    let s = src(this);
    let file = link_file(doc, id);
    let mut units = BTreeMap::new();
    units.insert(1u32, storage::sus(s.content).props.clone());
    let mut b = Vec::new();
    b.extend_from_slice(&s.update.to_le_bytes());
    b.extend_from_slice(&s.time.to_le_bytes());
    b.extend_from_slice(&storage::encode(&units));
    storage::write_file(&z(&file), &b);
    file
}

methods! {
    /// Lock(wait, out key): one holder at a time.
    fn LsLock(this: usize, ev: usize, wait: usize, key: usize) -> usize {
        let s = src(this);
        if s.lock != 0 {
            return 0;
        }
        s.lock = new_key();
        if key != 0 {
            write::<u32>(key, s.lock);
        }
        1
    }
    fn LsUnlock(this: usize, ev: usize, key: usize) -> usize {
        let s = src(this);
        if s.lock == key as u32 {
            s.lock = 0;
        }
        0
    }
    fn LsGetContentStorageUnit(this: usize, ev: usize, key: usize) -> usize { src(this).content }
    /// ContentUpdated(id, key): kODUnknownUpdate gets a new ID.
    fn LsContentUpdated(this: usize, ev: usize, id: usize, key: usize) -> usize {
        let s = src(this);
        s.update = if id as u32 == UNKNOWN_UPDATE { new_update_id() } else { id as u32 };
        s.time = now();
        storage::draft(s.draft).changed = true;
        if s.auto {
            export(this, ev);
        }
        0
    }
    /// Clear(id, key): the content unit emptied.
    fn LsClear(this: usize, ev: usize, id: usize, key: usize) -> usize {
        let s = src(this);
        if s.content != 0 {
            storage::sus(s.content).props.clear();
        }
        s.update = id as u32;
        0
    }
    fn LsGetUpdateID(this: usize, ev: usize) -> usize { src(this).update as usize }
    fn LsGetChangeTime(this: usize, ev: usize) -> usize { src(this).time as usize }
    fn SetAutoExport(this: usize, ev: usize, on: usize) -> usize {
        let s = src(this);
        let was = s.auto;
        s.auto = on & 0xff != 0;
        if s.auto && !was {
            export(this, ev);
        }
        0
    }
    fn IsAutoExport(this: usize, ev: usize) -> usize { src(this).auto as usize }
    fn Export(this: usize, ev: usize) -> usize {
        export(this, ev);
        0
    }
    fn ShowLinkSourceInfo(this: usize, ev: usize, facet: usize, id: usize, editable: usize, change: usize) -> usize { 0 }
    /// InitBaseLinkSource(su, sourcePart).
    fn InitBaseLinkSource(this: usize, ev: usize, su: usize, part: usize) -> usize {
        call(cd!(ODPersistentObjectClassData), crate::obj::ix::INIT_PERSISTENT_OBJECT, &[this, ev, su]);
        let s = src(this);
        s.part = part;
        s.auto = true;
        s.draft = storage::sus(su).draft;
        0
    }
    /// GetSourcePart (rs2): the part that made it.
    fn GetSourcePart(this: usize, ev: usize) -> usize { src(this).part }
    fn LsExternalize(this: usize, ev: usize) -> usize {
        let su = crate::obj::su_of(this);
        if su == 0 {
            return 0;
        }
        let s = src(this);
        let pid = if s.part != 0 { call(cd!(ODPersistentObjectClassData), crate::obj::ix::GET_ID, &[s.part, ev]) as u32 } else { 0 };
        storage::set_value(su, storage::PROP_OBJECT_TYPE, storage::TYPE_ISO_STR, OBJ_LINK_SOURCE);
        put_u32(su, P_PART, pid);
        put_u32(su, P_CONTENT, if s.content != 0 { storage::su_id(s.content) } else { 0 });
        put_u32(su, P_UPDATE, s.update);
        put_u32(su, P_TIME, s.time);
        put_u32(su, P_AUTO, s.auto as u32);
        0
    }
    fn LsSomUninit(this: usize) -> usize {
        drop_state::<SourceState>(cd!(ODBaseLinkSourceCClassData), this);
        call_parent(cd!(ODBaseLinkSourceCClassData), somsup::so(), somsup::om::SOM_UNINIT, &[this]);
        0
    }
}

pub static SOURCE_M: &[(&str, M)] = &[
    ("Lock", LsLock::t),
    ("Unlock", LsUnlock::t),
    ("GetContentStorageUnit", LsGetContentStorageUnit::t),
    ("ContentUpdated", LsContentUpdated::t),
    ("Clear", LsClear::t),
    ("GetUpdateID", LsGetUpdateID::t),
    ("GetChangeTime", LsGetChangeTime::t),
    ("SetAutoExport", SetAutoExport::t),
    ("IsAutoExport", IsAutoExport::t),
    ("Export", Export::t),
    ("ShowLinkSourceInfo", ShowLinkSourceInfo::t),
    ("InitBaseLinkSource", InitBaseLinkSource::t),
    ("GetSourcePart", GetSourcePart::t),
];
pub static SOURCE_O: &[(&str, M)] =
    &[("ODPersistentObject::Externalize", LsExternalize::t), ("SOMObject::somUninit", LsSomUninit::t)];

// ---- ODBaseLink ----

#[derive(Default)]
pub struct LinkState {
    pub draft: usize,
    /// Its link source in this process (0 for another process's).
    pub source: usize,
    pub source_id: u32,
    /// Another process's: its document's file, link source ID and PID.
    pub rdoc: Vec<u8>,
    pub rid: u32,
    pub rpid: u32,
    pub content: usize,
    pub update: u32,
    pub time: u32,
    pub lock: u32,
    pub deps: Vec<usize>,
}

pub fn lnk(this: usize) -> &'static mut LinkState {
    state(cd!(ODBaseLinkCClassData), this)
}

/// Every link object of this process (for `rs2l`/`updt`).
static mut ALL_LINKS: Vec<usize> = Vec::new();

#[allow(static_mut_refs)]
fn all_links() -> &'static mut Vec<usize> {
    unsafe { &mut ALL_LINKS }
}

/// Tell the link's dependents that its content changed.
fn notify(this: usize, ev: usize) {
    let l = lnk(this);
    let id = l.update as usize;
    for p in l.deps.clone() {
        call(cd!(ODPartClassData), pix::LINK_UPDATED, &[p, ev, this, id]);
    }
}

/// Read another process's link file into the link.
fn read_link_file(this: usize, file: &[u8]) -> bool {
    let Some(b) = storage::read_file(&z(file)) else { return false };
    if b.len() < 8 {
        return false;
    }
    let Some(units) = storage::decode(&b[8..]) else { return false };
    let l = lnk(this);
    l.update = bytes_u32(&b);
    l.time = bytes_u32(&b[4..]);
    if l.content != 0 {
        storage::sus(l.content).props = units.get(&1).cloned().unwrap_or_default();
    }
    true
}

methods! {
    fn LLock(this: usize, ev: usize, wait: usize, key: usize) -> usize {
        let l = lnk(this);
        if l.lock != 0 {
            return 0;
        }
        l.lock = new_key();
        if key != 0 {
            write::<u32>(key, l.lock);
        }
        1
    }
    fn LUnlock(this: usize, ev: usize, key: usize) -> usize {
        let l = lnk(this);
        if l.lock == key as u32 {
            l.lock = 0;
        }
        0
    }
    fn LGetContentStorageUnit(this: usize, ev: usize, key: usize) -> usize { lnk(this).content }
    /// RegisterDependent(part, id): a part whose content is older than
    /// the link's (another update ID) is told at once.
    fn RegisterDependent(this: usize, ev: usize, part: usize, id: usize) -> usize {
        let l = lnk(this);
        if !l.deps.contains(&part) {
            l.deps.push(part);
        }
        if id as u32 != l.update {
            call(cd!(ODPartClassData), pix::LINK_UPDATED, &[part, ev, this, l.update as usize]);
        }
        0
    }
    fn UnregisterDependent(this: usize, ev: usize, part: usize) -> usize {
        lnk(this).deps.retain(|&p| p != part);
        0
    }
    fn LGetUpdateID(this: usize, ev: usize) -> usize { lnk(this).update as usize }
    fn LGetChangeTime(this: usize, ev: usize) -> usize { lnk(this).time as usize }
    /// ShowSourceContent: the source part's RevealLink (in this process).
    fn ShowSourceContent(this: usize, ev: usize) -> usize {
        let s = lnk(this).source;
        if s != 0 && src(s).part != 0 {
            call(cd!(ODPartClassData), pix::REVEAL_LINK, &[src(s).part, ev, s]);
        }
        0
    }
    fn ShowLinkDestinationInfo(this: usize, ev: usize, facet: usize, info: usize, change: usize, out: usize) -> usize { 0 }
    /// InitBaseLink(su, linkSource).
    fn InitBaseLink(this: usize, ev: usize, su: usize, source: usize) -> usize {
        call(cd!(ODPersistentObjectClassData), crate::obj::ix::INIT_PERSISTENT_OBJECT, &[this, ev, su]);
        let l = lnk(this);
        l.draft = storage::sus(su).draft;
        l.source = source;
        all_links().push(this);
        0
    }
    /// GetLinkSource (rs2): the link source in this process, else 0.
    fn GetLinkSource(this: usize, ev: usize) -> usize { lnk(this).source }
    fn LExternalize(this: usize, ev: usize) -> usize {
        let su = crate::obj::su_of(this);
        if su == 0 {
            return 0;
        }
        let l = lnk(this);
        storage::set_value(su, storage::PROP_OBJECT_TYPE, storage::TYPE_ISO_STR, OBJ_LINK);
        let sid = if l.source != 0 { call(cd!(ODPersistentObjectClassData), crate::obj::ix::GET_ID, &[l.source, ev]) as u32 } else { l.source_id };
        put_u32(su, P_SOURCE, sid);
        put_raw(su, P_RDOC, storage::TYPE_ISO_STR, &l.rdoc);
        put_u32(su, P_RID, l.rid);
        put_u32(su, P_CONTENT, if l.content != 0 { storage::su_id(l.content) } else { 0 });
        put_u32(su, P_UPDATE, l.update);
        put_u32(su, P_TIME, l.time);
        0
    }
    fn LSomUninit(this: usize) -> usize {
        all_links().retain(|&l| l != this);
        drop_state::<LinkState>(cd!(ODBaseLinkCClassData), this);
        call_parent(cd!(ODBaseLinkCClassData), somsup::so(), somsup::om::SOM_UNINIT, &[this]);
        0
    }
}

pub static LINK_M: &[(&str, M)] = &[
    ("Lock", LLock::t),
    ("Unlock", LUnlock::t),
    ("GetContentStorageUnit", LGetContentStorageUnit::t),
    ("RegisterDependent", RegisterDependent::t),
    ("UnregisterDependent", UnregisterDependent::t),
    ("GetUpdateID", LGetUpdateID::t),
    ("GetChangeTime", LGetChangeTime::t),
    ("ShowSourceContent", ShowSourceContent::t),
    ("ShowLinkDestinationInfo", ShowLinkDestinationInfo::t),
    ("InitBaseLink", InitBaseLink::t),
    ("GetLinkSource", GetLinkSource::t),
];
pub static LINK_O: &[(&str, M)] =
    &[("ODPersistentObject::Externalize", LExternalize::t), ("SOMObject::somUninit", LSomUninit::t)];

// ---- the draft's side ----

/// CreateLinkSource(part): a link source with a content unit, in `dr`.
pub fn create_source(dr: usize, ev: usize, part: usize) -> usize {
    let su = storage::new_su_pub(dr, ev);
    let content = storage::new_su_pub(dr, ev);
    if su == 0 || content == 0 {
        return 0;
    }
    let o = storage::new_of(cd!(ODLinkSourceClassData), "ODLinkSource");
    if o == 0 {
        return 0;
    }
    InitBaseLinkSource(o, ev, su, part);
    src(o).content = content;
    storage::release_pub(su, ev);
    // The draft's own reference keeps it while the draft is open.
    crate::obj::acquire(o, ev);
    storage::draft(dr).sources.insert(storage::su_id(su), o);
    o
}

/// A link source read back from its unit.
pub fn load_source(dr: usize, ev: usize, id: u32) -> usize {
    if let Some(&o) = storage::draft(dr).sources.get(&id) {
        return crate::obj::acquire(o, ev);
    }
    let su = storage::draft_su(dr, ev, id);
    if su == 0 {
        return 0;
    }
    let o = storage::new_of(cd!(ODLinkSourceClassData), "ODLinkSource");
    if o == 0 {
        return 0;
    }
    call(cd!(ODPersistentObjectClassData), crate::obj::ix::INIT_PERSISTENT_OBJECT_FROM_STORAGE, &[o, ev, su]);
    let s = src(o);
    s.draft = dr;
    s.auto = get_u32(su, P_AUTO) != 0;
    s.update = get_u32(su, P_UPDATE);
    s.time = get_u32(su, P_TIME);
    let cid = get_u32(su, P_CONTENT);
    s.content = if cid != 0 { storage::draft_su(dr, ev, cid) } else { 0 };
    let pid = get_u32(su, P_PART);
    storage::release_pub(su, ev);
    crate::obj::acquire(o, ev);
    storage::draft(dr).sources.insert(id, o);
    if pid != 0 {
        s.part = call(cd!(ODDraftClassData), crate::storage::dix::ACQUIRE_PART, &[dr, ev, pid as usize]);
    }
    o
}

fn new_link(dr: usize, ev: usize, source: usize) -> usize {
    let su = storage::new_su_pub(dr, ev);
    let content = storage::new_su_pub(dr, ev);
    if su == 0 || content == 0 {
        return 0;
    }
    let o = storage::new_of(cd!(ODLinkClassData), "ODLink");
    if o == 0 {
        return 0;
    }
    InitBaseLink(o, ev, su, source);
    lnk(o).content = content;
    storage::release_pub(su, ev);
    crate::obj::acquire(o, ev);
    storage::draft(dr).links.insert(storage::su_id(su), o);
    o
}

/// A link read back from its unit.
pub fn load_link(dr: usize, ev: usize, id: u32) -> usize {
    if let Some(&o) = storage::draft(dr).links.get(&id) {
        return crate::obj::acquire(o, ev);
    }
    let su = storage::draft_su(dr, ev, id);
    if su == 0 {
        return 0;
    }
    let o = storage::new_of(cd!(ODLinkClassData), "ODLink");
    if o == 0 {
        return 0;
    }
    call(cd!(ODPersistentObjectClassData), crate::obj::ix::INIT_PERSISTENT_OBJECT_FROM_STORAGE, &[o, ev, su]);
    all_links().push(o);
    let l = lnk(o);
    l.draft = dr;
    l.update = get_u32(su, P_UPDATE);
    l.time = get_u32(su, P_TIME);
    l.rdoc = get_raw(su, P_RDOC).unwrap_or_default().into_iter().take_while(|&c| c != 0).collect();
    l.rid = get_u32(su, P_RID);
    l.source_id = get_u32(su, P_SOURCE);
    let cid = get_u32(su, P_CONTENT);
    l.content = if cid != 0 { storage::draft_su(dr, ev, cid) } else { 0 };
    storage::release_pub(su, ev);
    crate::obj::acquire(o, ev);
    storage::draft(dr).links.insert(id, o);
    if l.rdoc.is_empty() && l.source_id != 0 {
        // A link source of the same draft.
        let s = load_source(dr, ev, l.source_id);
        if s != 0 {
            l.source = s;
            src(s).links.push(o);
            let (c, u, t) = (src(s).content, src(s).update, src(s).time);
            if u != l.update {
                copy_content(c, l.content);
                l.update = u;
                l.time = t;
            }
        }
    } else if !l.rdoc.is_empty() {
        // Another document's: its link file, if newer.
        let f = link_file(&l.rdoc, l.rid);
        read_link_file(o, &f);
    }
    o
}

/// AcquireLink(0, spec): the link for a spec, made by the source part.
pub fn acquire_link(dr: usize, ev: usize, sp: usize) -> usize {
    let s = spec(sp);
    let own = s.pid == ae::own_pid() || s.pid == 0;
    if own {
        let part = if s.part != 0 {
            s.part
        } else if s.draft != 0 && known_draft(s.draft) {
            call(cd!(ODDraftClassData), crate::storage::dix::ACQUIRE_PART, &[s.draft, ev, s.part_id as usize])
        } else {
            0
        };
        if part == 0 {
            od_error(ev, err::INVALID_ID);
            return 0;
        }
        let data = ByteArrayOwned::new(&s.data);
        let ls = call(cd!(ODPartClassData), pix::CREATE_LINK, &[part, ev, data.ptr()]);
        if ls == 0 {
            if !failed(ev) {
                od_error(ev, err::CANNOT_CREATE_LINK);
            }
            return 0;
        }
        // CreateLink's reference is ours; its draft keeps one too.
        crate::obj::release(ls, ev);
        // One link per link source and draft.
        if let Some(&l) = src(ls).links.iter().find(|&&l| lnk(l).draft == dr) {
            return crate::obj::acquire(l, ev);
        }
        let l = new_link(dr, ev, ls);
        if l == 0 {
            return 0;
        }
        src(ls).links.push(l);
        let (c, u, t) = (src(ls).content, src(ls).update, src(ls).time);
        copy_content(c, lnk(l).content);
        lnk(l).update = u;
        lnk(l).time = t;
        return l;
    }
    // Another process's part: it makes the link source and exports it.
    let r = send(s.pid, b"crea", &[(code(b"drft"), Arg::Long(s.draft as u32)), (code(b"part"), Arg::Long(s.part_id)),
        (code(b"data"), Arg::Bytes(s.data.clone())), (code(b"from"), Arg::Long(ae::own_pid()))]);
    let Ok(mut reply) = r else {
        od_error(ev, err::CANNOT_CREATE_LINK);
        return 0;
    };
    let rp = &reply as *const Desc as usize;
    let lsid = reply_long(rp, code(b"lsid"));
    let file = reply_text(rp, code(b"file"));
    ae::AEDisposeDesc(&mut reply as *mut Desc as usize);
    if lsid == 0 || file.is_empty() {
        od_error(ev, err::CANNOT_CREATE_LINK);
        return 0;
    }
    if let Some(&l) = all_links().iter().find(|&&l| lnk(l).draft == dr && lnk(l).rid == lsid && lnk(l).rdoc == s.doc) {
        return crate::obj::acquire(l, ev);
    }
    let l = new_link(dr, ev, 0);
    if l == 0 {
        return 0;
    }
    let ls = lnk(l);
    ls.rdoc = s.doc.clone();
    ls.rid = lsid;
    ls.rpid = s.pid;
    read_link_file(l, &file);
    l
}

/// RemoveLink/RemoveLinkSource: out of the draft (their units stay
/// until the draft is saved without them).
pub fn remove_link(dr: usize, ev: usize, l: usize) {
    storage::draft(dr).links.retain(|_, &mut x| x != l);
    let s = lnk(l).source;
    if s != 0 {
        src(s).links.retain(|&x| x != l);
    }
    lnk(l).deps.clear();
}

pub fn remove_source(dr: usize, ev: usize, s: usize) {
    storage::draft(dr).sources.retain(|_, &mut x| x != s);
    for l in src(s).links.clone() {
        lnk(l).source = 0;
    }
    src(s).links.clear();
}

/// ODFrame::ChangeLinkStatus: the frame's part hears of a change.
pub fn link_status_changed(part: usize, ev: usize, frame: usize) {
    if part != 0 {
        call(cd!(ODPartClassData), pix::LINK_STATUS_CHANGED, &[part, ev, frame]);
    }
}

// ---- drafts that made specs (for `rs2l`/`crea` from other processes) ----

static mut SPEC_DRAFTS: Vec<usize> = Vec::new();

#[allow(static_mut_refs)]
fn remember_draft(dr: usize) {
    unsafe {
        if !SPEC_DRAFTS.contains(&dr) {
            SPEC_DRAFTS.push(dr);
        }
    }
}

#[allow(static_mut_refs)]
fn known_draft(dr: usize) -> bool {
    unsafe { SPEC_DRAFTS.contains(&dr) }
}

#[allow(static_mut_refs)]
pub fn forget_draft(dr: usize) {
    unsafe { SPEC_DRAFTS.retain(|&d| d != dr) };
}

// ---- Apple events between processes ----

/// A byte array that lives as long as it is needed.
struct ByteArrayOwned {
    ba: [usize; 3],
    _data: Vec<u8>,
}

impl ByteArrayOwned {
    fn new(b: &[u8]) -> alloc::boxed::Box<Self> {
        let mut o = alloc::boxed::Box::new(ByteArrayOwned { ba: [0; 3], _data: b.to_vec() });
        o.ba = [o._data.len(), o._data.len(), o._data.as_ptr() as usize];
        o
    }
    fn ptr(&self) -> usize {
        self.ba.as_ptr() as usize
    }
}

enum Arg {
    Long(u32),
    Text(Vec<u8>),
    Bytes(Vec<u8>),
}

const T_LONG: u32 = 0x6c6f_6e67;
const T_TEXT: u32 = code(b"TEXT");
const T_BYTES: u32 = code(b"rs2b");
const T_PID: u32 = code(b"PID ");

/// Send `rs2l`/`id` to a process and wait for its reply.
fn send(pid: u32, id: &[u8; 4], args: &[(u32, Arg)]) -> Result<Desc, i32> {
    let mut target = Desc::default();
    let mut event = Desc::default();
    let mut reply = Desc::default();
    ae::AECreateDesc(T_PID, &pid as *const u32 as usize, 4, &mut target as *mut Desc as usize);
    ae::AECreateAppleEvent(code(b"rs2l"), code(id), &target as *const Desc as usize, 0, 0, &mut event as *mut Desc as usize);
    for (k, a) in args {
        let (ty, b) = match a {
            Arg::Long(v) => (T_LONG, v.to_le_bytes().to_vec()),
            Arg::Text(t) => (T_TEXT, t.clone()),
            Arg::Bytes(t) => (T_BYTES, t.clone()),
        };
        ae::AEPutParamPtr(&event as *const Desc as usize, *k, ty, b.as_ptr() as usize, b.len());
    }
    let rc = ae::AESend(&event as *const Desc as usize, &mut reply as *mut Desc as usize, 3, 0, -1, 0, 0);
    ae::AEDisposeDesc(&mut target as *mut Desc as usize);
    ae::AEDisposeDesc(&mut event as *mut Desc as usize);
    if rc != 0 {
        ae::AEDisposeDesc(&mut reply as *mut Desc as usize);
        return Err(rc);
    }
    Ok(reply)
}

fn param_bytes(event: usize, key: u32, ty: u32) -> Option<Vec<u8>> {
    let mut size = 0usize;
    let mut t = 0u32;
    if ae::AESizeOfParam(event, key, &mut t as *mut u32 as usize, &mut size as *mut usize as usize) != 0 {
        return None;
    }
    let mut b = alloc::vec![0u8; size];
    let mut got = 0usize;
    if ae::AEGetParamPtr(event, key, ty, &mut t as *mut u32 as usize, b.as_mut_ptr() as usize, size, &mut got as *mut usize as usize) != 0 {
        return None;
    }
    b.truncate(got);
    Some(b)
}

fn reply_long(r: usize, key: u32) -> u32 {
    param_bytes(r, key, T_LONG).filter(|b| b.len() >= 4).map_or(0, |b| bytes_u32(&b))
}

fn reply_text(r: usize, key: u32) -> Vec<u8> {
    param_bytes(r, key, T_TEXT).unwrap_or_default().into_iter().take_while(|&c| c != 0).collect()
}

fn ev_long(e: usize, key: u32) -> u32 {
    reply_long(e, key)
}

fn ev_text(e: usize, key: u32) -> Vec<u8> {
    reply_text(e, key)
}

/// `rs2l`/`crea`: another process pastes a link to a part of ours.
fn new_env() -> somsup::Environment {
    somsup::Environment { major: 0, exception_name: core::ptr::null(), params: core::ptr::null_mut(), anchor: 0 }
}

fn clear_env(e: &mut somsup::Environment) {
    if e.major != 0 {
        unsafe { somsup::somExceptionFree(e) };
        e.major = 0;
    }
}

extern "C" fn on_create(event: usize, reply: usize, _refcon: usize) -> i32 {
    let mut env = new_env();
    let ev = &mut env as *mut somsup::Environment as usize;
    let r = create_for(event, reply, ev);
    clear_env(&mut env);
    r
}

fn create_for(event: usize, reply: usize, ev: usize) -> i32 {
    let dr = ev_long(event, code(b"drft")) as usize;
    let part_id = ev_long(event, code(b"part"));
    let from = ev_long(event, code(b"from"));
    let data = param_bytes(event, code(b"data"), T_BYTES).unwrap_or_default();
    if !known_draft(dr) {
        return ae::ERR_PARAM;
    }
    let part = call(cd!(ODDraftClassData), crate::storage::dix::ACQUIRE_PART, &[dr, ev, part_id as usize]);
    if part == 0 {
        return ae::ERR_PARAM;
    }
    let ba = ByteArrayOwned::new(&data);
    let ls = call(cd!(ODPartClassData), pix::CREATE_LINK, &[part, ev, ba.ptr()]);
    if ls == 0 {
        return ae::ERR_PARAM;
    }
    crate::obj::release(ls, ev);
    let s = src(ls);
    if !s.remote.contains(&from) {
        s.remote.push(from);
    }
    let id = call(cd!(ODPersistentObjectClassData), crate::obj::ix::GET_ID, &[ls, ev]) as u32;
    let doc = doc_file(s.draft);
    let file = write_link_file(ls, &doc, id);
    ae::AEPutParamPtr(reply, code(b"lsid"), T_LONG, &id as *const u32 as usize, 4);
    ae::AEPutParamPtr(reply, code(b"file"), T_TEXT, file.as_ptr() as usize, file.len());
    0
}

/// `rs2l`/`updt`: another process's link source has new content.
extern "C" fn on_update(event: usize, _reply: usize, _refcon: usize) -> i32 {
    let mut env = new_env();
    let ev = &mut env as *mut somsup::Environment as usize;
    let doc = ev_text(event, code(b"doc "));
    let id = ev_long(event, code(b"lsid"));
    let file = ev_text(event, code(b"file"));
    for l in all_links().clone() {
        let ls = lnk(l);
        if ls.rid == id && ls.rdoc.eq_ignore_ascii_case(&doc) && read_link_file(l, &file) {
            notify(l, ev);
        }
    }
    clear_env(&mut env);
    0
}

/// Installed when the session gets PM (SetHAB), so other processes can
/// make and update links to this one.
pub fn install_handlers() {
    ae::AEInstallEventHandler(code(b"rs2l"), code(b"crea"), on_create as usize, 0, 0);
    ae::AEInstallEventHandler(code(b"rs2l"), code(b"updt"), on_update as usize, 0, 0);
}
