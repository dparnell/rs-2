//! `ODTEST M4`: OpenDoc's undo history, nested drafts, links and
//! rendering exchange, with a part class of its own (RS2M4Part) that
//! keeps a number, records changes to it as undoable actions, is a link
//! source (CreateLink) and destination (LinkUpdated), and fulfils
//! promises.

use alloc::boxed::Box;
use alloc::vec::Vec;

use somsup::ClassSpec;

use crate::*;

unsafe extern "C" {
    #[link_name = "OPENDOC.498"]
    static ODUndoClassData: [usize; 12];
    #[link_name = "OPENDOC.237"]
    static ODBaseLinkClassData: [usize; 13];
    #[link_name = "OPENDOC.240"]
    static ODBaseLinkSourceClassData: [usize; 15];
    #[link_name = "OPENDOC.372"]
    static ODLinkSpecClassData: [usize; 8];
}

unsafe extern "C" {
    #[link_name = "OPENDOC.231"]
    static ODBaseDragAndDropClassData: [usize; 9];
    #[link_name = "OPENDOC.222"]
    static ODBaseCanvasClassData: [usize; 17];
    #[link_name = "OPENDOC.426"]
    static ODPlatformCanvasClassData: [usize; 5];
    #[link_name = "PMGPI.356"]
    fn GpiBox(hps: u32, ctl: i32, pt: *const [i32; 2], h: i32, v: i32) -> i32;
    #[link_name = "PMGPI.404"]
    fn GpiMove(hps: u32, pt: *const [i32; 2]) -> u32;
    #[link_name = "PMGPI.517"]
    fn GpiSetColor(hps: u32, color: i32) -> u32;
    #[link_name = "PMGPI.592"]
    fn GpiCreateLogColorTable(hps: u32, opts: u32, fmt: i32, start: i32, n: i32, table: *const i32) -> u32;
    #[link_name = "PMWIN.919"]
    fn WinPostMsg(hwnd: u32, msg: u32, mp1: usize, mp2: usize) -> u32;
    #[link_name = "PMWIN.867"]
    fn WinSetPointerPos(desk: u32, x: i32, y: i32) -> u32;
    #[link_name = "PMWIN.875"]
    fn WinSetWindowPos(h: u32, behind: u32, x: i32, y: i32, cx: i32, cy: i32, fl: u32) -> u32;
    #[link_name = "PMWIN.908"]
    fn WinCreateStdWindow(parent: u32, style: u32, fcf: *mut u32, class: *const u8, title: *const u8, cstyle: u32, hmod: u32, id: u32, client: *mut u32) -> u32;
    #[link_name = "PMWIN.911"]
    fn WinDefWindowProc(h: u32, m: u32, a: usize, b: usize) -> usize;
    #[link_name = "PMWIN.926"]
    fn WinRegisterClass(hab: u32, name: *const u8, proc_: usize, style: u32, words: u32) -> u32;
    #[link_name = "PMWIN.915"]
    fn WinGetMsg(hab: u32, qmsg: *mut [u32; 8], hwnd: u32, first: u32, last: u32) -> u32;
    #[link_name = "PMDRAG.32"]
    fn DrgAccessDraginfo(p: usize) -> u32;
    #[link_name = "PMDRAG.39"]
    fn DrgFreeDraginfo(p: usize) -> u32;
    #[link_name = "PMDRAG.46"]
    fn DrgQueryDragitemPtr(p: usize, i: u32) -> usize;
    #[link_name = "PMDRAG.49"]
    fn DrgQueryStrName(h: u32, cb: u32, buf: *mut u8) -> u32;
    #[link_name = "PMDRAG.35"]
    fn DrgAllocDragtransfer(n: u32) -> usize;
    #[link_name = "PMDRAG.40"]
    fn DrgFreeDragtransfer(p: usize) -> u32;
    #[link_name = "PMDRAG.54"]
    fn DrgSendTransferMsg(h: u32, msg: u32, mp1: usize, mp2: usize) -> usize;
    #[link_name = "DOSCALLS.325"]
    fn DosOpenEventSem(name: *const u8, phev: *mut u32) -> u32;
    #[link_name = "PMWIN.918"]
    fn WinPeekMsg(hab: u32, q: *mut [u32; 8], h: u32, a: u32, b: u32, fl: u32) -> u32;
    #[link_name = "PMWIN.912"]
    fn WinDispatchMsg(hab: u32, q: *const [u32; 8]) -> u32;
}

/// Run PM's messages for `ms` milliseconds, or until `done`.
fn pump(hab: u32, ms: u32, done: &dyn Fn() -> bool) -> bool {
    let mut q = [0u32; 8];
    let mut t = 0;
    while t < ms {
        if done() {
            return true;
        }
        while unsafe { WinPeekMsg(hab, &mut q, 0, 0, 0, 1) } != 0 {
            unsafe { WinDispatchMsg(hab, &q) };
        }
        unsafe { os2::DosSleep(50) };
        t += 50;
    }
    done()
}

// ODBaseLinkSource / ODBaseLink / ODLinkSpec (release order, link.rs)
const LS_LOCK: usize = 0;
const LS_UNLOCK: usize = 1;
const LS_GET_CONTENT: usize = 2;
const LS_CONTENT_UPDATED: usize = 3;
const LS_GET_UPDATE_ID: usize = 5;
const LS_SET_AUTO_EXPORT: usize = 7;
const LS_EXPORT: usize = 9;
const LS_GET_SOURCE_PART: usize = 12;
const L_LOCK: usize = 0;
const L_UNLOCK: usize = 1;
const L_GET_CONTENT: usize = 2;
const L_REGISTER: usize = 3;
const L_UNREGISTER: usize = 4;
const L_GET_UPDATE_ID: usize = 5;
const L_GET_CHANGE_TIME: usize = 6;
const SPEC_WRITE: usize = 0;
const SPEC_READ: usize = 1;
const SPEC_GET_PART: usize = 3;
const SPEC_GET_PART_DATA: usize = 4;
const SPEC_FROM_THIS_DRAFT: usize = 5;
const DR_CREATE_LINK_SPEC: usize = 26;
const DR_ACQUIRE_LINK: usize = 29;
const FR_CHANGE_LINK_STATUS: usize = 47;

const UNDO_ADD: usize = 0;
const UNDO_UNDO: usize = 1;
const UNDO_REDO: usize = 2;
const UNDO_MARK: usize = 3;
const UNDO_CLEAR: usize = 4;
const UNDO_PEEK_UNDO: usize = 6;
const UNDO_PEEK_REDO: usize = 7;
const UNDO_ABORT: usize = 8;
const BS_GET_UNDO: usize = 18;

const SINGLE: usize = 0;
const BEGIN: usize = 1;
const END: usize = 2;

// ---- RS2M4Part ----

#[unsafe(no_mangle)]
pub static mut RS2M4PartClassData: [usize; 4] = [0; 4];
#[unsafe(no_mangle)]
pub static mut RS2M4PartCClassData: [usize; 8] = [0; 8];

#[derive(Default)]
pub struct M4Part {
    pub value: i32,
    pub undos: u32,
    pub redos: u32,
    pub disposed: Vec<(i32, usize)>,
    pub link_updates: u32,
    pub link_status: u32,
    pub promises: u32,
    pub link_source: usize,
    /// The value its link last brought.
    pub linked: i32,
    pub link_data: Vec<u8>,
    /// Its colour (Draw fills its frame with it).
    pub color: i32,
}

fn ccd() -> *const usize {
    unsafe { (&raw const RS2M4PartCClassData) as *const usize }
}

pub fn mp(this: usize) -> &'static mut M4Part {
    let slot: &mut usize = somsup::data(ccd(), this);
    if *slot == 0 {
        *slot = Box::into_raw(Box::new(M4Part::default())) as usize;
    }
    unsafe { &mut *(*slot as *mut M4Part) }
}

fn bytes(ba: usize) -> Vec<u8> {
    if ba == 0 {
        return Vec::new();
    }
    let b = unsafe { &*(ba as *const ByteArray) };
    if b.buffer.is_null() {
        return Vec::new();
    }
    unsafe { core::slice::from_raw_parts(b.buffer, b.length as usize) }.to_vec()
}

/// Action data: the value before and after (two i32s).
fn action(ba: usize) -> (i32, i32) {
    let d = bytes(ba);
    if d.len() < 8 {
        return (0, 0);
    }
    (i32::from_le_bytes([d[0], d[1], d[2], d[3]]), i32::from_le_bytes([d[4], d[5], d[6], d[7]]))
}

extern "C" fn p_undo(this: usize, ev: usize, data: usize) -> usize {
    mp(this).value = action(data).0;
    mp(this).undos += 1;
    0
}

extern "C" fn p_redo(this: usize, ev: usize, data: usize) -> usize {
    mp(this).value = action(data).1;
    mp(this).redos += 1;
    0
}

extern "C" fn p_dispose(this: usize, ev: usize, data: usize, done: usize) -> usize {
    mp(this).disposed.push((action(data).1, done & 0xff));
    0
}

const PROP_VALUE: &[u8] = b"rs2:M4:Value\0";
const TYPE_VALUE: &[u8] = b"rs2:Type:Long\0";

const PROP_M4_TEXT: &[u8] = b"rs2:M4:Text\0";
const TYPE_TEXT: &[u8] = b"rs2:Type:Text\0";

extern "C" fn p_externalize(this: usize, ev: usize) -> usize {
    let su = m(cd!(ODPersistentObjectClassData), PO_GET_STORAGE_UNIT, &[this, ev]);
    if su != 0 {
        su_set(su, PROP_VALUE, TYPE_VALUE, &mp(this).value.to_le_bytes());
        su_set(su, PROP_M4_TEXT, TYPE_TEXT, alloc::format!("value {}", mp(this).value).as_bytes());
    }
    0
}

/// Draw: the frame filled with the part's colour.
extern "C" fn p_draw(this: usize, ev: usize, facet: usize, _shape: usize) -> usize {
    let canvas = m(cd!(ODFacetClassData), 22, &[facet, ev]);
    let pc = if canvas != 0 { m(cd!(ODBaseCanvasClassData), 1, &[canvas, ev, 3]) } else { 0 };
    let hps = if pc != 0 { m(cd!(ODPlatformCanvasClassData), 1, &[pc, ev, facet]) as u32 } else { 0 };
    if hps == 0 {
        return 0;
    }
    let frame = m(cd!(ODFacetClassData), 0, &[facet, ev]);
    let fs = m(cd!(ODFrameClassData), 32, &[frame, ev, 0]);
    let mut r = [0i32; 4];
    m(cd!(ODBaseShapeClassData), 2, &[fs, ev, r.as_mut_ptr() as usize]);
    release(fs);
    let xf = m(cd!(ODFacetClassData), 18, &[facet, ev, 0]);
    let mut a = [r[0], r[3]];
    let mut b = [r[2], r[1]];
    m(cd!(ODBaseTransformClassData), 18, &[xf, ev, a.as_mut_ptr() as usize]);
    m(cd!(ODBaseTransformClassData), 18, &[xf, ev, b.as_mut_ptr() as usize]);
    release(xf);
    unsafe {
        GpiCreateLogColorTable(hps, 0, 3, 0, 0, core::ptr::null());
        GpiSetColor(hps, mp(this).color);
        GpiMove(hps, &[a[0] >> 16, a[1] >> 16]);
        GpiBox(hps, 1, &[(b[0] >> 16) - 1, (b[1] >> 16) - 1], 0, 0);
    }
    0
}

/// FulfillPromise(view): the promised rendering written to the file named
/// in the unit's Contents/OS2:Type:FileType, as IBM's MMBasePart does.
extern "C" fn p_fulfill(this: usize, ev: usize, view: usize) -> usize {
    let su = m(cd!(ODStorageUnitViewClassData), 1, &[view, ev]); // GetStorageUnit
    let name = su_text(su, PROP_CONTENTS_Z, TYPE_FILETYPE_Z).unwrap_or_default();
    let name: Vec<u8> = name.into_iter().take_while(|&c| c != 0).collect();
    if !name.is_empty() {
        let mut n = name.clone();
        n.push(0);
        write_file(&n, alloc::format!("promised {}", mp(this).value).as_bytes());
    }
    mp(this).promises += 1;
    0
}

const PROP_CONTENTS_Z: &[u8] = b"+//ISO 9070/ANSI::113722::US::CI LABS::OpenDoc:Property:Contents\0";
const TYPE_FILETYPE_Z: &[u8] = b"+//ISO 9070/ANSI::113722::US::CI LABS::OS2:Type:FileType\0";

extern "C" fn p_init_storage(this: usize, ev: usize, su: usize, w: usize) -> usize {
    somsup::call_parent(ccd(), cd!(ODPartClassData), PART_INIT_PART_FROM_STORAGE, &[this, ev, su, w]);
    if let Some(v) = su_text(su, PROP_VALUE, TYPE_VALUE) {
        if v.len() == 4 {
            mp(this).value = i32::from_le_bytes([v[0], v[1], v[2], v[3]]);
        }
    }
    0
}

fn draft_of(part: usize, ev: usize) -> usize {
    let su = m(cd!(ODPersistentObjectClassData), PO_GET_STORAGE_UNIT, &[part, ev]);
    if su == 0 { 0 } else { m(cd!(ODStorageUnitClassData), 1, &[su, ev]) }
}

/// The part's value into its link source's content.
fn publish(this: usize, ev: usize) {
    let ls = mp(this).link_source;
    if ls == 0 {
        return;
    }
    let mut key = 0u32;
    if m(cd!(ODBaseLinkSourceClassData), LS_LOCK, &[ls, ev, 0, &mut key as *mut u32 as usize]) & 0xff == 0 {
        return;
    }
    let su = m(cd!(ODBaseLinkSourceClassData), LS_GET_CONTENT, &[ls, ev, key as usize]);
    su_set(su, PROP_VALUE, TYPE_VALUE, &mp(this).value.to_le_bytes());
    m(cd!(ODBaseLinkSourceClassData), LS_CONTENT_UPDATED, &[ls, ev, 0, key as usize]);
    m(cd!(ODBaseLinkSourceClassData), LS_UNLOCK, &[ls, ev, key as usize]);
}

/// Set a part's value; a link source gets it too.
pub fn set_linked_value(part: usize, v: i32) {
    mp(part).value = v;
    publish(part, ev());
}

extern "C" fn p_create_link(this: usize, ev: usize, data: usize) -> usize {
    mp(this).link_data = bytes(data);
    if mp(this).link_source == 0 {
        let dr = draft_of(this, ev);
        mp(this).link_source = m(cd!(ODDraftClassData), 27, &[dr, ev, this]); // CreateLinkSource
        publish(this, ev);
    }
    let ls = mp(this).link_source;
    if ls != 0 {
        m(cd!(ODRefCntObjectClassData), 1, &[ls, ev]); // Acquire: the caller's
    }
    ls
}

extern "C" fn p_link_updated(this: usize, ev: usize, link: usize, id: usize) -> usize {
    let mut key = 0u32;
    if m(cd!(ODBaseLinkClassData), L_LOCK, &[link, ev, 0, &mut key as *mut u32 as usize]) & 0xff != 0 {
        let su = m(cd!(ODBaseLinkClassData), L_GET_CONTENT, &[link, ev, key as usize]);
        if let Some(v) = su_text(su, PROP_VALUE, TYPE_VALUE).filter(|v| v.len() == 4) {
            mp(this).linked = i32::from_le_bytes([v[0], v[1], v[2], v[3]]);
        }
        m(cd!(ODBaseLinkClassData), L_UNLOCK, &[link, ev, key as usize]);
    }
    mp(this).link_updates += 1;
    0
}

extern "C" fn p_link_status(this: usize, ev: usize, frame: usize) -> usize {
    mp(this).link_status += 1;
    0
}

extern "C" fn p_uninit(this: usize) -> usize {
    let slot: &mut usize = somsup::data(ccd(), this);
    if *slot != 0 {
        drop(unsafe { Box::from_raw(*slot as *mut M4Part) });
        *slot = 0;
    }
    somsup::call_parent(ccd(), somsup::so(), somsup::om::SOM_UNINIT, &[this]);
    0
}

somsup::methods! {
    t_undo => p_undo, 3;
    t_redo => p_redo, 3;
    t_dispose => p_dispose, 4;
    t_uninit => p_uninit, 1;
    t_externalize => p_externalize, 2;
    t_init_storage => p_init_storage, 4;
    t_create_link => p_create_link, 3;
    t_link_updated => p_link_updated, 4;
    t_link_status => p_link_status, 3;
    t_draw => p_draw, 4;
    t_fulfill => p_fulfill, 3;
}

fn part_class() -> usize {
    unsafe {
        if RS2M4PartClassData[0] != 0 {
            return RS2M4PartClassData[0];
        }
        ODPartNewClass(1, 0)
    };
    somsup::build_class(&ClassSpec {
        name: "RS2M4Part",
        parents: &["ODPart"],
        meta: None,
        major: 1,
        minor: 0,
        data: 4,
        align: 4,
        methods: &[],
        overrides: &[
            ("ODPart::UndoAction", t_undo as usize),
            ("ODPart::RedoAction", t_redo as usize),
            ("ODPart::DisposeActionState", t_dispose as usize),
            ("SOMObject::somUninit", t_uninit as usize),
            ("ODPersistentObject::Externalize", t_externalize as usize),
            ("ODPart::InitPartFromStorage", t_init_storage as usize),
            ("ODPart::CreateLink", t_create_link as usize),
            ("ODPart::LinkUpdated", t_link_updated as usize),
            ("ODPart::LinkStatusChanged", t_link_status as usize),
            ("ODPart::Draw", t_draw as usize),
            ("ODPart::FulfillPromise", t_fulfill as usize),
        ],
        cd: unsafe { (&raw mut RS2M4PartClassData) as *mut usize },
        ccd: unsafe { (&raw mut RS2M4PartCClassData) as *mut usize },
    })
}

/// An ODIText: format, then script and language codes before the text.
#[repr(C)]
struct IText {
    format: u32,
    text: ByteArray,
}

fn itext(d: &mut Vec<u8>, s: &[u8]) -> IText {
    d.clear();
    d.extend_from_slice(&[0, 0, 0, 0]);
    d.extend_from_slice(s);
    IText { format: 0, text: ByteArray { maximum: d.len() as u32, length: d.len() as u32, buffer: d.as_mut_ptr() } }
}

fn itext_str(t: &IText) -> Vec<u8> {
    let b = bytes(&t.text as *const ByteArray as usize);
    b.get(4..).unwrap_or(&[]).to_vec()
}

/// Set a part's value and put the change in the history.
fn change(undo: usize, part: usize, to: i32, ty: usize, label: &[u8]) {
    let from = mp(part).value;
    mp(part).value = to;
    let mut d = Vec::new();
    d.extend_from_slice(&from.to_le_bytes());
    d.extend_from_slice(&to.to_le_bytes());
    let b = ba(&d);
    let (mut l1, mut l2) = (Vec::new(), Vec::new());
    let (u, r) = (itext(&mut l1, label), itext(&mut l2, label));
    m(cd!(ODUndoClassData), UNDO_ADD, &[undo, ev(), part, &b as *const ByteArray as usize, ty,
        &u as *const IText as usize, &r as *const IText as usize]);
}

fn peek(undo: usize, i: usize) -> Option<(usize, Vec<u8>)> {
    let mut part = 0usize;
    let mut data = ByteArray { maximum: 0, length: 0, buffer: core::ptr::null_mut() };
    let mut ty = 0u32;
    let mut label = IText { format: 0, text: ByteArray { maximum: 0, length: 0, buffer: core::ptr::null_mut() } };
    let ok = m(cd!(ODUndoClassData), i, &[undo, ev(), &mut part as *mut usize as usize, &mut data as *mut ByteArray as usize,
        &mut ty as *mut u32 as usize, &mut label as *mut IText as usize]) & 0xff != 0;
    if ok { Some((part, itext_str(&label))) } else { None }
}

pub fn undo_test(session: usize, draft: usize) {
    let e = ev();
    let undo = m(cd!(ODBaseSessionClassData), BS_GET_UNDO, &[session, e]);
    check("the session has an ODUndo", undo != 0);
    if undo == 0 {
        return;
    }
    part_class();
    let a = m(cd!(ODDraftClassData), DR_CREATE_PART, &[draft, e, 0, b"RS2M4Part\0".as_ptr() as usize]);
    let b = m(cd!(ODDraftClassData), DR_CREATE_PART, &[draft, e, 0, b"RS2M4Part\0".as_ptr() as usize]);
    ok_ev("CreatePart RS2M4Part");
    check("RS2M4Parts made", a != 0 && b != 0);
    if a == 0 || b == 0 {
        return;
    }
    change(undo, a, 1, SINGLE, b"Set 1");
    change(undo, a, 2, SINGLE, b"Set 2");
    check("PeekUndoHistory gives the newest action's part and label", peek(undo, UNDO_PEEK_UNDO) == Some((a, b"Set 2".to_vec())));
    m(cd!(ODUndoClassData), UNDO_UNDO, &[undo, e]);
    check("Undo calls the part's UndoAction with its data", mp(a).value == 1 && mp(a).undos == 1);
    check("the undone action can be redone", peek(undo, UNDO_PEEK_REDO) == Some((a, b"Set 2".to_vec())));
    m(cd!(ODUndoClassData), UNDO_REDO, &[undo, e]);
    check("Redo calls RedoAction", mp(a).value == 2 && mp(a).redos == 1);
    m(cd!(ODUndoClassData), UNDO_UNDO, &[undo, e]);
    m(cd!(ODUndoClassData), UNDO_UNDO, &[undo, e]);
    check("two Undos go back two actions", mp(a).value == 0);
    // A new action clears the redo history: its actions are disposed of
    // as undone (kODUndone 1).
    change(undo, a, 5, SINGLE, b"Set 5");
    let undone: Vec<i32> = mp(a).disposed.iter().filter(|d| d.1 == 1).map(|d| d.0).collect();
    check("a new action disposes of the redo history (kODUndone)", undone.len() == 2 && undone.contains(&1) && undone.contains(&2));
    check("and nothing is left to redo", peek(undo, UNDO_PEEK_REDO).is_none());
    // A transaction across two parts: begin, single, end undo as one.
    change(undo, a, 6, BEGIN, b"Move");
    change(undo, b, 7, SINGLE, b"");
    change(undo, a, 8, END, b"");
    check("a transaction shows its begin action's label", peek(undo, UNDO_PEEK_UNDO).map(|p| p.1) == Some(b"Move".to_vec()));
    m(cd!(ODUndoClassData), UNDO_UNDO, &[undo, e]);
    check("Undo undoes the whole transaction, newest first", mp(a).value == 5 && mp(b).value == 0);
    m(cd!(ODUndoClassData), UNDO_REDO, &[undo, e]);
    check("Redo redoes it, oldest first", mp(a).value == 8 && mp(b).value == 7);
    // Marks fence the history.
    m(cd!(ODUndoClassData), UNDO_MARK, &[undo, e]);
    change(undo, b, 9, SINGLE, b"Set 9");
    m(cd!(ODUndoClassData), UNDO_UNDO, &[undo, e]);
    m(cd!(ODUndoClassData), UNDO_UNDO, &[undo, e]);
    check("Undo stops at a mark", mp(b).value == 7 && mp(a).value == 8);
    m(cd!(ODUndoClassData), UNDO_REDO, &[undo, e]);
    let n0 = mp(b).disposed.len();
    m(cd!(ODUndoClassData), UNDO_CLEAR, &[undo, e, 1]);
    check("ClearActionHistory(kODRespectMarks) disposes back to the mark (kODDone)", mp(b).disposed.len() == n0 + 1 && mp(b).disposed[n0] == (9, 0));
    m(cd!(ODUndoClassData), UNDO_UNDO, &[undo, e]);
    check("and the mark is gone: Undo reaches the transaction again", mp(a).value == 5 && mp(b).value == 0);
    // An open transaction can be aborted.
    change(undo, a, 20, BEGIN, b"Half");
    change(undo, a, 21, SINGLE, b"");
    let n1 = mp(a).disposed.len();
    m(cd!(ODUndoClassData), UNDO_ABORT, &[undo, e]);
    check("AbortCurrentTransaction disposes of the open transaction", mp(a).disposed.len() == n1 + 2);
    m(cd!(ODUndoClassData), UNDO_CLEAR, &[undo, e, 0]);
    check("ClearActionHistory(kODDontRespectMarks) empties both histories", peek(undo, UNDO_PEEK_UNDO).is_none() && peek(undo, UNDO_PEEK_REDO).is_none());
    ok_ev("undo");
    release(a);
    release(b);
}

// ---- Nested drafts ----

const DOC_ACQUIRE_DRAFT: usize = 5;
const DOC_EXISTS: usize = 6;
const DOC_CREATE_DRAFT: usize = 8;
const DOC_COLLAPSE_DRAFTS: usize = 4;
const DR_GET_ID: usize = 1;
const DR_GET_PERMISSIONS: usize = 3;
const DR_REMOVE_CHANGES: usize = 17;
const DR_IS_NEW_DRAFT: usize = 18;
const POS_SAME: usize = 1;
const POS_FIRST_BELOW: usize = 7;
const POS_LAST_ABOVE: usize = 10;
const DP_READ_ONLY: usize = 2;
const DP_EXCLUSIVE_WRITE: usize = 4;

/// The exception code in the environment, cleared.
fn take_error() -> i32 {
    let e = unsafe { &mut EV };
    if e.major == 0 {
        return 0;
    }
    let code = if e.params.is_null() { -1 } else { unsafe { *(e.params as *const i32) } };
    unsafe { somsup::somExceptionFree(e) };
    e.major = 0;
    code
}

fn value_in(draft: usize, id: usize) -> Option<i32> {
    let p = m(cd!(ODDraftClassData), DR_ACQUIRE_PART, &[draft, ev(), id]);
    if p == 0 {
        take_error();
        return None;
    }
    let v = mp(p).value;
    release(p);
    Some(v)
}

fn open_doc(session: usize, file: &[u8], create: bool) -> (usize, usize) {
    let e = ev();
    let sys = m(cd!(ODBaseSessionClassData), BS_GET_STORAGE_SYSTEM, &[session, e]);
    let id = ba(file);
    let i = if create { SYS_CREATE_CONTAINER } else { SYS_ACQUIRE_CONTAINER };
    let cont = m(cd!(ODStorageSystemClassData), i, &[sys, e, b"rs2:Container\0".as_ptr() as usize, &id as *const ByteArray as usize]);
    let doc = if cont != 0 { m(cd!(ODContainerClassData), CONT_ACQUIRE_DOCUMENT, &[cont, e, 1]) } else { 0 };
    (cont, doc)
}

pub fn drafts_test(session: usize) {
    let e = ev();
    let file = b"C:\\ODDRAFTS.OD\0";
    let (cont, doc) = open_doc(session, file, true);
    let base = m(cd!(ODDocumentClassData), DOC_ACQUIRE_BASE_DRAFT, &[doc, e, DP_EXCLUSIVE_WRITE]);
    ok_ev("drafts: document");
    check("a new document's base draft is new (IsNewDraft)", base != 0 && m(cd!(ODDraftClassData), DR_IS_NEW_DRAFT, &[base, e]) & 0xff != 0);
    let a = m(cd!(ODDraftClassData), DR_CREATE_PART, &[base, e, 0, b"RS2M4Part\0".as_ptr() as usize]);
    let pid = m(cd!(ODPersistentObjectClassData), PO_GET_ID, &[a, e]);
    mp(a).value = 1;
    m(cd!(ODDraftClassData), DR_EXTERNALIZE, &[base, e]);
    ok_ev("drafts: save base");
    check("saved: no longer new", m(cd!(ODDraftClassData), DR_IS_NEW_DRAFT, &[base, e]) & 0xff == 0);
    // A draft on top of the base: it takes over the open part.
    let d2 = m(cd!(ODDocumentClassData), DOC_CREATE_DRAFT, &[doc, e, base, 0]);
    ok_ev("CreateDraft");
    check("CreateDraft makes draft 2 above the base", d2 != 0 && d2 != base && m(cd!(ODDraftClassData), DR_GET_ID, &[d2, e]) == 2);
    check("the draft below is read-only now", m(cd!(ODDraftClassData), DR_GET_PERMISSIONS, &[base, e]) == DP_READ_ONLY);
    let su = m(cd!(ODDraftClassData), DR_CREATE_STORAGE_UNIT, &[base, e]);
    let code = take_error();
    check("changing it raises kODErrInvalidPermissions", su == 0 && code == -29660);
    mp(a).value = 2;
    m(cd!(ODDraftClassData), DR_EXTERNALIZE, &[d2, e]);
    ok_ev("drafts: save draft 2");
    let below = m(cd!(ODDocumentClassData), DOC_ACQUIRE_DRAFT, &[doc, e, DP_READ_ONLY, 0, d2, POS_FIRST_BELOW, 0]);
    check("AcquireDraft(kODPosFirstBelow) from draft 2 is the base", below == base);
    check("the base draft still has the part as it was", value_in(base, pid) == Some(1));
    check("draft 2 has it as changed", value_in(d2, pid) == Some(2));
    release(below);
    release(a);
    release(d2);
    release(base);
    release(doc);
    release(cont);
    ok_ev("drafts: close");
    // Reopened: both drafts are in the file.
    let (cont, doc) = open_doc(session, file, false);
    ok_ev("drafts: reopen");
    check("the reopened document has two drafts", doc != 0 && m(cd!(ODDocumentClassData), DOC_EXISTS, &[doc, e, 2, 0, POS_SAME]) & 0xff != 0
        && m(cd!(ODDocumentClassData), DOC_EXISTS, &[doc, e, 3, 0, POS_SAME]) & 0xff == 0);
    let top = m(cd!(ODDocumentClassData), DOC_ACQUIRE_DRAFT, &[doc, e, DP_EXCLUSIVE_WRITE, 0, 0, POS_LAST_ABOVE, 0]);
    ok_ev("drafts: top");
    check("AcquireDraft(kODPosLastAbove) is draft 2, with its change", top != 0 && m(cd!(ODDraftClassData), DR_GET_ID, &[top, e]) == 2 && value_in(top, pid) == Some(2));
    let b2 = m(cd!(ODDocumentClassData), DOC_ACQUIRE_DRAFT, &[doc, e, DP_EXCLUSIVE_WRITE, 1, 0, POS_SAME, 0]);
    check("a lower draft cannot be opened for writing", b2 == 0 && take_error() == -29660);
    let b1 = m(cd!(ODDocumentClassData), DOC_ACQUIRE_DRAFT, &[doc, e, DP_READ_ONLY, 1, 0, POS_SAME, 0]);
    ok_ev("drafts: base read-only");
    check("but read-only, with its own content", b1 != 0 && value_in(b1, pid) == Some(1));
    // RemoveChanges: draft 2 goes back to the base's content.
    m(cd!(ODDraftClassData), DR_REMOVE_CHANGES, &[top, e]);
    ok_ev("RemoveChanges");
    check("RemoveChanges gives the draft the content of the one below", value_in(top, pid) == Some(1));
    // CollapseDrafts: the base goes, draft 2 stays.
    m(cd!(ODDocumentClassData), DOC_COLLAPSE_DRAFTS, &[doc, e, b1, top]);
    ok_ev("CollapseDrafts");
    check("CollapseDrafts leaves one draft", m(cd!(ODDocumentClassData), DOC_EXISTS, &[doc, e, 1, 0, POS_SAME]) & 0xff == 0
        && m(cd!(ODDocumentClassData), DOC_EXISTS, &[doc, e, 2, 0, POS_SAME]) & 0xff != 0);
    m(cd!(ODDraftClassData), DR_EXTERNALIZE, &[top, e]);
    ok_ev("drafts: save collapsed");
    release(b1);
    release(top);
    release(doc);
    release(cont);
}

// ---- Links ----

fn new_part(draft: usize) -> usize {
    m(cd!(ODDraftClassData), DR_CREATE_PART, &[draft, ev(), 0, b"RS2M4Part\0".as_ptr() as usize])
}

fn part_id(p: usize) -> usize {
    m(cd!(ODPersistentObjectClassData), PO_GET_ID, &[p, ev()])
}

/// The link spec a part would put on the clipboard, read back from a
/// unit as the destination would.
fn spec_via_unit(draft: usize, src: usize) -> usize {
    let e = ev();
    let data = ba(b"whole");
    let sp = m(cd!(ODDraftClassData), DR_CREATE_LINK_SPEC, &[draft, e, src, &data as *const ByteArray as usize]);
    let su = m(cd!(ODDraftClassData), DR_CREATE_STORAGE_UNIT, &[draft, e]);
    m(cd!(ODLinkSpecClassData), SPEC_WRITE, &[sp, e, su]);
    let sp2 = m(cd!(ODDraftClassData), DR_CREATE_LINK_SPEC, &[draft, e, 0, 0]);
    m(cd!(ODLinkSpecClassData), SPEC_READ, &[sp2, e, su]);
    release(su);
    somsup::free_object(sp);
    sp2
}

pub fn links_test(session: usize) {
    let e = ev();
    part_class();
    let file = b"C:\\ODLINK.OD\0";
    let (cont, doc) = open_doc(session, file, true);
    let draft = m(cd!(ODDocumentClassData), DOC_ACQUIRE_BASE_DRAFT, &[doc, e, DP_EXCLUSIVE_WRITE]);
    let a = new_part(draft);
    let b = new_part(draft);
    ok_ev("links: document and parts");
    set_linked_value(a, 10);
    // The spec
    let data = ba(b"whole");
    let sp = m(cd!(ODDraftClassData), DR_CREATE_LINK_SPEC, &[draft, e, a, &data as *const ByteArray as usize]);
    let mut pd = ByteArray { maximum: 0, length: 0, buffer: core::ptr::null_mut() };
    m(cd!(ODLinkSpecClassData), SPEC_GET_PART_DATA, &[sp, e, &mut pd as *mut ByteArray as usize]);
    check("CreateLinkSpec: GetPart, GetPartData, FromThisDraft", sp != 0
        && m(cd!(ODLinkSpecClassData), SPEC_GET_PART, &[sp, e]) == a
        && bytes(&pd as *const ByteArray as usize) == b"whole"
        && m(cd!(ODLinkSpecClassData), SPEC_FROM_THIS_DRAFT, &[sp, e]) & 0xff != 0);
    somsup::free_object(sp);
    let sp2 = spec_via_unit(draft, a);
    ok_ev("links: WriteLinkSpec/ReadLinkSpec");
    // Paste Link
    let link = m(cd!(ODDraftClassData), DR_ACQUIRE_LINK, &[draft, e, 0, sp2]);
    ok_ev("AcquireLink(spec)");
    let ls = mp(a).link_source;
    check("AcquireLink asks the source part for a link source (CreateLink, with the spec's part data)",
        link != 0 && ls != 0 && mp(a).link_data == b"whole" && m(cd!(ODBaseLinkSourceClassData), LS_GET_SOURCE_PART, &[ls, e]) == a);
    check("the link has the source's update ID", link != 0 && m(cd!(ODBaseLinkClassData), L_GET_UPDATE_ID, &[link, e]) == m(cd!(ODBaseLinkSourceClassData), LS_GET_UPDATE_ID, &[ls, e])
        && m(cd!(ODBaseLinkClassData), L_GET_UPDATE_ID, &[link, e]) != 0);
    check("and a change time", m(cd!(ODBaseLinkClassData), L_GET_CHANGE_TIME, &[link, e]) > 1_000_000_000);
    let again = m(cd!(ODDraftClassData), DR_ACQUIRE_LINK, &[draft, e, 0, sp2]);
    check("a second Paste Link of the same source gives the same link", again == link);
    release(again);
    somsup::free_object(sp2);
    m(cd!(ODBaseLinkClassData), L_REGISTER, &[link, e, b, 0]);
    check("RegisterDependent with another update ID: LinkUpdated at once, with the content", mp(b).link_updates == 1 && mp(b).linked == 10);
    let id = m(cd!(ODBaseLinkClassData), L_GET_UPDATE_ID, &[link, e]);
    let c = new_part(draft);
    m(cd!(ODBaseLinkClassData), L_REGISTER, &[link, e, c, id]);
    check("RegisterDependent with the link's own update ID: no call", mp(c).link_updates == 0);
    set_linked_value(a, 20);
    check("ContentUpdated (auto-export): the dependents get LinkUpdated with the new content",
        mp(b).linked == 20 && mp(c).linked == 20 && mp(b).link_updates == 2 && m(cd!(ODBaseLinkClassData), L_GET_UPDATE_ID, &[link, e]) != id);
    let mut k1 = 0u32;
    let mut k2 = 0u32;
    let l1 = m(cd!(ODBaseLinkClassData), L_LOCK, &[link, e, 0, &mut k1 as *mut u32 as usize]) & 0xff != 0;
    let l2 = m(cd!(ODBaseLinkClassData), L_LOCK, &[link, e, 0, &mut k2 as *mut u32 as usize]) & 0xff != 0;
    m(cd!(ODBaseLinkClassData), L_UNLOCK, &[link, e, k1 as usize]);
    let l3 = m(cd!(ODBaseLinkClassData), L_LOCK, &[link, e, 0, &mut k2 as *mut u32 as usize]) & 0xff != 0;
    m(cd!(ODBaseLinkClassData), L_UNLOCK, &[link, e, k2 as usize]);
    check("Lock: one holder at a time; Unlock frees it", l1 && !l2 && l3);
    m(cd!(ODBaseLinkSourceClassData), LS_SET_AUTO_EXPORT, &[ls, e, 0]);
    set_linked_value(a, 30);
    let held = mp(b).linked == 20;
    m(cd!(ODBaseLinkSourceClassData), LS_EXPORT, &[ls, e]);
    check("auto-export off: the content waits for Export", held && mp(b).linked == 30);
    m(cd!(ODBaseLinkSourceClassData), LS_SET_AUTO_EXPORT, &[ls, e, 1]);
    m(cd!(ODBaseLinkClassData), L_UNREGISTER, &[link, e, c]);
    set_linked_value(a, 40);
    check("UnregisterDependent: no more calls", mp(b).linked == 40 && mp(c).linked == 30);
    // LinkStatusChanged through the frame
    let sc = unsafe { ODShapeNewClass(1, 0) };
    let shp = somsup::new_object(sc);
    let r = rect(0, 0, 50, 40);
    m(cd!(ODBaseShapeClassData), SH_SET_RECTANGLE, &[shp, e, &r as *const Rect as usize]);
    let (view, pres) = (tok(session, VIEW_FRAME), tok(session, PRES_NORMAL));
    let f = m(cd!(ODDraftClassData), DR_CREATE_FRAME, &[draft, e, FRAME_TYPE.as_ptr() as usize, 0, shp, 0, b, view, pres, 0, 0]);
    let before = mp(b).link_status;
    m(cd!(ODFrameClassData), FR_CHANGE_LINK_STATUS, &[f, e, 2]); // ChangeLinkStatus(kODInLinkDestination)
    m(cd!(ODFrameClassData), FR_CHANGE_LINK_STATUS, &[f, e, 2]);
    check("ODFrame::ChangeLinkStatus tells the part (LinkStatusChanged), once per change", mp(b).link_status == before + 1);
    release(shp);
    // Another document in this process
    let (cont2, doc2) = open_doc(session, b"C:\\ODLINK2.OD\0", true);
    let draft2 = m(cd!(ODDocumentClassData), DOC_ACQUIRE_BASE_DRAFT, &[doc2, e, DP_EXCLUSIVE_WRITE]);
    let d = new_part(draft2);
    let sp3 = spec_via_unit(draft, a);
    let link2 = m(cd!(ODDraftClassData), DR_ACQUIRE_LINK, &[draft2, e, 0, sp3]);
    ok_ev("links: another document");
    somsup::free_object(sp3);
    m(cd!(ODBaseLinkClassData), L_REGISTER, &[link2, e, d, 0]);
    set_linked_value(a, 50);
    check("a link in another document gets the updates too", link2 != 0 && link2 != link && mp(d).linked == 50 && mp(b).linked == 50);
    let (lid, aid, bid) = (part_id(link), part_id(a), part_id(b));
    m(cd!(ODDraftClassData), DR_EXTERNALIZE, &[draft, e]);
    m(cd!(ODDraftClassData), DR_EXTERNALIZE, &[draft2, e]);
    ok_ev("links: save");
    release(f);
    release(link);
    release(link2);
    for p in [a, b, c, d] {
        release(p);
    }
    release(draft2);
    release(doc2);
    release(cont2);
    release(draft);
    release(doc);
    release(cont);
    ok_ev("links: close");
    // Read back
    let (cont, doc) = open_doc(session, file, false);
    let draft = m(cd!(ODDocumentClassData), DOC_ACQUIRE_DRAFT, &[doc, e, DP_EXCLUSIVE_WRITE, 0, 0, POS_LAST_ABOVE, 0]);
    let link = m(cd!(ODDraftClassData), DR_ACQUIRE_LINK, &[draft, e, lid, 0]);
    ok_ev("links: reopen");
    let b = m(cd!(ODDraftClassData), DR_ACQUIRE_PART, &[draft, e, bid]);
    m(cd!(ODBaseLinkClassData), L_REGISTER, &[link, e, b, 0]);
    check("a saved link is read back (AcquireLink by ID) with its content", link != 0 && mp(b).linked == 50);
    let a = m(cd!(ODDraftClassData), DR_ACQUIRE_PART, &[draft, e, aid]);
    check("and with its link source", link != 0 && mp(a).value == 50);
    ok_ev("links: reread");
    release(link);
    release(a);
    release(b);
    release(draft);
    release(doc);
    release(cont);
}

// ---- Links between processes ----

const SPEC_FILE: &[u8] = b"C:\\ODLSPEC.BIN\0";
const PROP_LINK_SPEC: &[u8] = b"+//ISO 9070/ANSI::113722::US::CI LABS::OpenDoc:Property:LinkSpec\0";
const TYPE_LINK_SPEC: &[u8] = b"+//ISO 9070/ANSI::113722::US::CI LABS::OpenDoc:Type:LinkSpec\0";

fn read_all(name: &[u8]) -> Option<Vec<u8>> {
    let (mut hf, mut action) = (0u32, 0u32);
    if unsafe { os2::DosOpen(name.as_ptr(), &mut hf, &mut action, 0, 0, 0x01, 0x40, core::ptr::null_mut()) } != 0 {
        return None;
    }
    let mut b = alloc::vec![0u8; 4096];
    let mut n = 0u32;
    unsafe { os2::DosRead(hf, b.as_mut_ptr(), b.len() as u32, &mut n) };
    unsafe { os2::DosClose(hf) };
    b.truncate(n as usize);
    Some(b)
}

/// `ODTEST LINKSRC`: a document of another process with a part whose
/// value is linked to: its link spec goes to C:\ODLSPEC.BIN; once a link
/// is made to it, the value changes from 100 to 200.
pub fn link_source_child() {
    let e = ev();
    let hab = unsafe { WinInitialize(0) };
    unsafe { WinCreateMsgQueue(hab, 0) };
    let session = new_session();
    m(session_cd(), 2, &[session, e, hab as usize]); // SetHAB
    part_class();
    let (cont, doc) = open_doc(session, b"C:\\ODLSRC.OD\0", true);
    let draft = m(cd!(ODDocumentClassData), DOC_ACQUIRE_BASE_DRAFT, &[doc, e, DP_EXCLUSIVE_WRITE]);
    let a = new_part(draft);
    set_linked_value(a, 100);
    let data = ba(b"remote");
    let sp = m(cd!(ODDraftClassData), DR_CREATE_LINK_SPEC, &[draft, e, a, &data as *const ByteArray as usize]);
    let su = m(cd!(ODDraftClassData), DR_CREATE_STORAGE_UNIT, &[draft, e]);
    m(cd!(ODLinkSpecClassData), SPEC_WRITE, &[sp, e, su]);
    let raw = su_text(su, PROP_LINK_SPEC, TYPE_LINK_SPEC).unwrap_or_default();
    write_file(SPEC_FILE, &raw);
    println!("linksrc: spec written ({} bytes)", raw.len());
    let linked = pump(hab, 20000, &|| mp(a).link_source != 0);
    println!("linksrc: linked {}", linked);
    pump(hab, 1000, &|| false);
    set_linked_value(a, 200);
    println!("linksrc: value 200");
    pump(hab, 2000, &|| false);
    let _ = (cont, sp);
}

pub fn cross_process_links(session: usize) {
    let e = ev();
    let hab = unsafe { WinInitialize(0) };
    unsafe { WinCreateMsgQueue(hab, 0) };
    m(session_cd(), 2, &[session, e, hab as usize]); // SetHAB: receive rs2l/updt
    let mut res = os2::ResultCodes { code_terminate: 0, code_result: 0 };
    let mut fail = [0u8; 64];
    let args = b"ODTEST.EXE\0LINKSRC\0\0";
    let r = unsafe { os2::DosExecPgm(fail.as_mut_ptr(), fail.len() as u32, 2, args.as_ptr(), core::ptr::null(), &mut res, b"C:\\RS2\\ODTEST.EXE\0".as_ptr()) };
    let mut raw = None;
    for _ in 0..100 {
        raw = read_all(SPEC_FILE).filter(|b| b.len() >= 16);
        if raw.is_some() {
            break;
        }
        unsafe { os2::DosSleep(100) };
    }
    check("ODTEST LINKSRC (another process) wrote its link spec", r == 0 && raw.is_some());
    let Some(raw) = raw else { return };
    let (cont, doc) = open_doc(session, b"C:\\ODLDST.OD\0", true);
    let draft = m(cd!(ODDocumentClassData), DOC_ACQUIRE_BASE_DRAFT, &[doc, e, DP_EXCLUSIVE_WRITE]);
    let b = new_part(draft);
    let su = m(cd!(ODDraftClassData), DR_CREATE_STORAGE_UNIT, &[draft, e]);
    su_set(su, PROP_LINK_SPEC, TYPE_LINK_SPEC, &raw);
    let sp = m(cd!(ODDraftClassData), DR_CREATE_LINK_SPEC, &[draft, e, 0, 0]);
    m(cd!(ODLinkSpecClassData), SPEC_READ, &[sp, e, su]);
    check("its spec is not from this draft", m(cd!(ODLinkSpecClassData), SPEC_FROM_THIS_DRAFT, &[sp, e]) & 0xff == 0);
    let link = m(cd!(ODDraftClassData), DR_ACQUIRE_LINK, &[draft, e, 0, sp]);
    ok_ev("AcquireLink to another process's part");
    if link != 0 {
        m(cd!(ODBaseLinkClassData), L_REGISTER, &[link, e, b, 0]);
    }
    check("Paste Link across processes: the other process's part made the link source; the content came (rs2l/crea, link file)", link != 0 && mp(b).linked == 100);
    let got = pump(hab, 15000, &|| mp(b).linked == 200);
    check("its update arrives (rs2l/updt): LinkUpdated with the new content", got);
    let lid = if link != 0 { part_id(link) } else { 0 };
    let bid = part_id(b);
    m(cd!(ODDraftClassData), DR_EXTERNALIZE, &[draft, e]);
    release(link);
    release(b);
    release(draft);
    release(doc);
    release(cont);
    let (cont, doc) = open_doc(session, b"C:\\ODLDST.OD\0", false);
    let draft = m(cd!(ODDocumentClassData), DOC_ACQUIRE_DRAFT, &[doc, e, DP_EXCLUSIVE_WRITE, 0, 0, POS_LAST_ABOVE, 0]);
    let link = m(cd!(ODDraftClassData), DR_ACQUIRE_LINK, &[draft, e, lid, 0]);
    let b = m(cd!(ODDraftClassData), DR_ACQUIRE_PART, &[draft, e, bid]);
    if link != 0 && b != 0 {
        mp(b).linked = 0;
        m(cd!(ODBaseLinkClassData), L_REGISTER, &[link, e, b, 0]);
    }
    check("the link to the other document is read back, with the content of its link file", link != 0 && mp(b).linked == 200);
    ok_ev("cross-process links: reopen");
    release(link);
    release(b);
    release(draft);
    release(doc);
    release(cont);
}

// ---- Rendering for a program that is not OpenDoc's ----

const DROP_WANT: &[u8] = b"C:\\DROPWANT.TXT\0";
const DROP_LOG: &[u8] = b"C:\\DROPTGT.LOG\0";
const DROP_READY: &[u8] = b"\\SEM32\\ODTEST\\DROPREADY\0";
const DM_DRAGOVER: u32 = 0x032e;
const DM_DROP: u32 = 0x032f;
const DM_RENDER: u32 = 0x0329;
const DM_RENDERCOMPLETE: u32 = 0x0328;
const DM_ENDCONVERSATION: u32 = 0x032b;
const WM_RENDER_ITEM: u32 = 0x1000 + 5;

fn str_of(h: u32) -> Vec<u8> {
    let mut b = [0u8; 260];
    let n = unsafe { DrgQueryStrName(h, b.len() as u32, b.as_mut_ptr()) } as usize;
    b[..n.min(b.len())].iter().copied().take_while(|&x| x != 0).collect()
}

fn rd(p: usize, off: usize) -> u32 {
    unsafe { ((p + off) as *const u32).read_unaligned() }
}

/// What the target asks for: (RMF, file to render to), from C:\DROPWANT.TXT.
fn want() -> (Vec<u8>, Vec<u8>) {
    let w = read_all(DROP_WANT).unwrap_or_default();
    let mut l = w.split(|&c| c == b'\n');
    (l.next().unwrap_or(&[]).to_vec(), l.next().unwrap_or(&[]).to_vec())
}

fn log(line: &[u8]) {
    let mut d = read_all(DROP_LOG).unwrap_or_default();
    d.extend_from_slice(line);
    d.push(b'\n');
    write_file(DROP_LOG, &d);
}

static mut DROP_PD: usize = 0;

/// The target's window: it knows nothing of OpenDoc. An item whose RMF
/// has the one it wants is dropped; it asks the source to render it.
extern "C" fn target_proc(h: u32, msg: u32, a: usize, b: usize) -> usize {
    match msg {
        DM_DRAGOVER => {
            if unsafe { DrgAccessDraginfo(a) } == 0 {
                return 0;
            }
            let it = unsafe { DrgQueryDragitemPtr(a, 0) };
            let (rmf, _) = want();
            let ok = it != 0 && str_of(rd(it, 12)).windows(rmf.len().max(1)).any(|w| w == &rmf[..]);
            unsafe { DrgFreeDraginfo(a) };
            if ok { 1 | (0x10 << 16) } else { 0 } // DOR_DROP, DO_COPY
        }
        DM_DROP => {
            unsafe {
                DrgAccessDraginfo(a);
                DROP_PD = a;
                WinPostMsg(h, WM_RENDER_ITEM, a, 0);
            }
            0
        }
        WM_RENDER_ITEM => {
            let it = unsafe { DrgQueryDragitemPtr(a, 0) };
            let (rmf, dest) = want();
            let x = unsafe { DrgAllocDragtransfer(1) };
            let mut z1 = rmf.clone();
            z1.push(0);
            let mut z2 = dest.clone();
            z2.push(0);
            unsafe {
                let w = |off: usize, v: u32| ((x + off) as *mut u32).write_unaligned(v);
                w(0, 28);
                w(4, h);
                w(8, it as u32);
                w(12, DrgAddStrHandle(z1.as_ptr()));
                w(16, DrgAddStrHandle(z2.as_ptr()));
                w(20, 0);
                w(24, 0x10); // DO_COPY
                if DrgSendTransferMsg(rd(it, 0), DM_RENDER, x, 0) == 0 {
                    log(b"render refused");
                }
            }
            0
        }
        DM_RENDERCOMPLETE => {
            let it = rd(a, 8) as usize;
            let line = alloc::format!("{} {}", if b & 0x10 != 0 { "ok" } else { "fail" }, file_size(&{
                let mut d = want().1;
                d.push(0);
                d
            }));
            log(line.as_bytes());
            unsafe {
                WinPostMsg(rd(it, 0), DM_ENDCONVERSATION, rd(it, 4) as usize, 1);
                DrgFreeDragtransfer(a);
                if DROP_PD != 0 {
                    DrgFreeDraginfo(DROP_PD);
                    DROP_PD = 0;
                }
            }
            0
        }
        _ => unsafe { WinDefWindowProc(h, msg, a, b) },
    }
}

/// `ODTEST DROPTGT`: the target, a window at 500,300 (300 x 200).
pub fn drop_target() {
    let hab = unsafe { WinInitialize(0) };
    unsafe { WinCreateMsgQueue(hab, 0) };
    unsafe { WinRegisterClass(hab, b"RS2DropTarget\0".as_ptr(), target_proc as usize, 0, 0) };
    let mut fcf = 1u32; // FCF_TITLEBAR
    let mut client = 0u32;
    let frame = unsafe { WinCreateStdWindow(1, 0, &mut fcf, b"RS2DropTarget\0".as_ptr(), b"Drop target (not OpenDoc)\0".as_ptr(), 0, 0, 1, &mut client) };
    unsafe { WinSetWindowPos(frame, 3, 500, 300, 300, 200, 0x1 | 0x2 | 0x8 | 0x4) }; // SIZE MOVE SHOW ZORDER (HWND_TOP)
    let mut sem = 0u32;
    if unsafe { DosOpenEventSem(DROP_READY.as_ptr(), &mut sem) } == 0 {
        unsafe { os2::DosPostEventSem(sem) };
    }
    let mut q = [0u32; 8];
    while unsafe { WinGetMsg(hab, &mut q, 0, 0, 0) } != 0 {
        unsafe { WinDispatchMsg(hab, &q) };
    }
}

fn file_bytes(name: &[u8]) -> Vec<u8> {
    let mut n = name.to_vec();
    n.push(0);
    read_all(&n).unwrap_or_default()
}

pub fn render_test(session: usize) {
    let e = ev();
    let hab = unsafe { WinInitialize(0) };
    // The target, in another process.
    let mut sem = 0u32;
    unsafe { os2::DosCreateEventSem(DROP_READY.as_ptr(), &mut sem, 0, 0) };
    let mut res = os2::ResultCodes { code_terminate: 0, code_result: 0 };
    let mut fail = [0u8; 64];
    let args = b"ODTEST.EXE\0DROPTGT\0\0";
    let r = unsafe { os2::DosExecPgm(fail.as_mut_ptr(), fail.len() as u32, 2, args.as_ptr(), core::ptr::null(), &mut res, b"C:\\RS2\\ODTEST.EXE\0".as_ptr()) };
    let up = r == 0 && unsafe { os2::DosWaitEventSem(sem, 15000) } == 0;
    check("ODTEST DROPTGT (a PM program that is not OpenDoc's) is up", up);
    if !up {
        return;
    }
    // A document window with a part.
    let (cont, doc) = open_doc(session, b"C:\\ODDRAG.OD\0", true);
    let draft = m(cd!(ODDocumentClassData), DOC_ACQUIRE_BASE_DRAFT, &[doc, e, DP_EXCLUSIVE_WRITE]);
    let part = new_part(draft);
    mp(part).value = 77;
    mp(part).color = 0xff0000;
    let sc = unsafe { ODShapeNewClass(1, 0) };
    let shp = somsup::new_object(sc);
    let rc = rect(0, 0, 120, 80);
    m(cd!(ODBaseShapeClassData), SH_SET_RECTANGLE, &[shp, e, &rc as *const Rect as usize]);
    let (view, pres) = (tok(session, VIEW_FRAME), tok(session, PRES_NORMAL));
    let rf = m(cd!(ODDraftClassData), DR_CREATE_FRAME, &[draft, e, FRAME_TYPE.as_ptr() as usize, 0, shp, 0, part, view, pres, 0, 0]);
    release(shp);
    let ws = m(cd!(ODBaseSessionClassData), BS_GET_WINDOW_STATE, &[session, e]);
    let hwnd = m(cd!(ODSessionClassData), 3, &[session, e, 0]);
    let w = m(cd!(ODWindowStateClassData), 1, &[ws, e, hwnd, rf, 1, 1, 0, 1, 1, 0]);
    m(cd!(ODWindowClassData), 6, &[w, e]); // Open
    let client = unsafe { WinWindowFromID(hwnd as u32, 0x8008) };
    unsafe { WinSetWindowPos(hwnd as u32, 3, 20, 20, 240, 160, 0x1 | 0x2 | 0x8 | 0x4) };
    ok_ev("render: a document window");
    let dnd = m(cd!(ODBaseSessionClassData), 4, &[session, e]); // GetDragAndDrop
    let drag = |rmf: &[u8], dest: &[u8]| -> Vec<u8> {
        let mut wnt = rmf.to_vec();
        wnt.push(b'\n');
        wnt.extend_from_slice(dest);
        write_file(DROP_WANT, &wnt);
        write_file(DROP_LOG, b"");
        unsafe {
            WinSetPointerPos(1, 650, 380);
            WinPostMsg(client, 0x70, 130 | (60 << 16), 0); // WM_MOUSEMOVE
            WinPostMsg(client, 0x75, 130 | (60 << 16), 0); // WM_BUTTON2UP
        }
        let mut result = 0usize;
        let img = [0u8; 24];
        let attrs = ba(b"");
        m(cd!(ODBaseDragAndDropClassData), 2, &[dnd, e, rf, 0, img.as_ptr() as usize, &mut result as *mut usize as usize, &attrs as *const ByteArray as usize]);
        pump(hab, 8000, &|| !read_all(DROP_LOG).unwrap_or_default().is_empty());
        read_all(DROP_LOG).unwrap_or_default()
    };
    // Renderings OPENDOC.DLL makes for any part.
    m(cd!(ODBaseDragAndDropClassData), 0, &[dnd, e]); // Clear
    let got = drag(b"<DRM_OS2FILE,DRF_TEXT>", b"C:\\DROPPED.TXT");
    check("a part dropped on another program: DRF_TEXT rendered (DM_RENDER, DM_RENDERCOMPLETE)", got.starts_with(b"ok") && file_bytes(b"C:\\DROPPED.TXT") == b"value 77");
    let got = drag(b"<DRM_OS2FILE,DRF_BITMAP>", b"C:\\DROPPED.BMP");
    let bmp = file_bytes(b"C:\\DROPPED.BMP");
    let px = |x: usize, y: usize| -> Option<u32> {
        let (cx, off) = (u16::from_le_bytes([*bmp.get(18)?, *bmp.get(19)?]) as usize, 26usize);
        let stride = (cx * 3 + 3) & !3;
        let p = off + y * stride + x * 3;
        Some(u32::from_le_bytes([*bmp.get(p)?, *bmp.get(p + 1)?, *bmp.get(p + 2)?, 0]))
    };
    // The root frame fills the window's client: a bitmap that size, red as
    // the part fills it (the reader here sees the first 4 KB).
    let dims = if bmp.len() > 26 { (u16::from_le_bytes([bmp[18], bmp[19]]) as u32, u16::from_le_bytes([bmp[20], bmp[21]]) as u32) } else { (0, 0) };
    let whole = 26 + ((dims.0 * 3 + 3) & !3) * dims.1;
    check("DRF_BITMAP: an OS/2 .BMP of the frame, as the part drew it", got.starts_with(b"ok") && bmp.starts_with(b"BM")
        && dims.0 > 100 && dims.1 > 60 && file_size(b"C:\\DROPPED.BMP\0") == whole && px(2, 2) == Some(0xff0000));
    let got = drag(b"<DRM_OS2FILE,DRF_METAFILE>", b"C:\\DROPPED.MET");
    let met = file_bytes(b"C:\\DROPPED.MET");
    check("DRF_METAFILE: a metafile of its drawing", got.starts_with(b"ok") && met.len() > 16 && met[2..5] == [0xd3, 0xa8, 0xa8]);
    // A part's own offer: a DRAGITEM and a promise, as IBM's MMBasePart
    // sets them up before StartDrag.
    m(cd!(ODBaseDragAndDropClassData), 0, &[dnd, e]); // Clear
    let su = m(cd!(ODBaseDragAndDropClassData), 1, &[dnd, e]); // GetContentStorageUnit
    let di: [u32; 9] = unsafe { [0, 0, DrgAddStrHandle(b"Plain Text\0".as_ptr()), DrgAddStrHandle(b"<DRM_OS2FILE,DRF_UNKNOWN>\0".as_ptr()), 0, 0, 0, 0, 0x0003_0000] };
    let dib: Vec<u8> = di.iter().flat_map(|v| v.to_le_bytes()).collect();
    su_set(su, PROP_CONTENTS_Z, b"+//ISO 9070/ANSI::113722::US::CI LABS::OS2:Type:Dragitem\0", &dib);
    let empty = ba(b"");
    m(cd!(ODStorageUnitClassData), 15, &[su, e, b"<DRM_OS2FILE,DRF_OEMTEXT>\0".as_ptr() as usize]); // AddValue
    m(cd!(ODStorageUnitClassData), 43, &[su, e, b"<DRM_OS2FILE,DRF_OEMTEXT>\0".as_ptr() as usize, 0, &empty as *const ByteArray as usize, part]);
    check("SetPromiseValue: IsPromiseValue", m(cd!(ODStorageUnitClassData), 41, &[su, e]) & 0xff != 0);
    let before = mp(part).promises;
    let got = drag(b"<DRM_OS2FILE,DRF_OEMTEXT>", b"C:\\DROPPED.PRM");
    check("a promised rendering: DM_RENDER puts the name in Contents/FileType and the part's FulfillPromise writes it",
        got.starts_with(b"ok") && mp(part).promises == before + 1 && file_bytes(b"C:\\DROPPED.PRM") == b"promised 77");
    // A promise read through the unit is fulfilled first.
    m(cd!(ODStorageUnitClassData), 43, &[su, e, b"rs2:Type:Later\0".as_ptr() as usize, 0, &empty as *const ByteArray as usize, part]);
    let mut who = 0usize;
    let mut out = ByteArray { maximum: 0, length: 0, buffer: core::ptr::null_mut() };
    m(cd!(ODStorageUnitClassData), 44, &[su, e, b"rs2:Type:Later\0".as_ptr() as usize, 0, 16, &mut out as *mut ByteArray as usize, &mut who as *mut usize as usize]);
    check("GetPromiseValue gives the promising part", who == part);
    let n = mp(part).promises;
    m(cd!(ODStorageUnitClassData), 45, &[su, e]); // ResolveAllPromises
    check("ResolveAllPromises calls FulfillPromise", mp(part).promises == n + 1 && m(cd!(ODStorageUnitClassData), 41, &[su, e]) & 0xff == 0);
    ok_ev("rendering for other programs");
    let _ = (cont, w);
}

pub fn run() {
    let e = ev();
    let session = new_session();
    check("session", session != 0);
    let sys = m(cd!(ODBaseSessionClassData), BS_GET_STORAGE_SYSTEM, &[session, e]);
    let id = ba(b"C:\\ODM4.OD\0");
    let cont = m(cd!(ODStorageSystemClassData), SYS_CREATE_CONTAINER, &[sys, e, b"rs2:Container\0".as_ptr() as usize, &id as *const ByteArray as usize]);
    let doc = m(cd!(ODContainerClassData), CONT_ACQUIRE_DOCUMENT, &[cont, e, 1]);
    let draft = m(cd!(ODDocumentClassData), DOC_ACQUIRE_BASE_DRAFT, &[doc, e, 4]);
    ok_ev("M4 document");
    check("M4 document and draft", draft != 0);
    if draft == 0 {
        return;
    }
    undo_test(session, draft);
    drafts_test(session);
    links_test(session);
    cross_process_links(session);
    render_test(session);
}
