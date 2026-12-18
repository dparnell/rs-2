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
}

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
}

fn part_class() -> usize {
    unsafe { ODPartNewClass(1, 0) };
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
}
