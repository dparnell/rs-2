//! ODUndo: the session's action history (OpenDoc's Undo.idl).
//!
//! No program on the Warp 4.52 CDs imports ODUndo (IBM's multimedia parts
//! leave UndoAction/RedoAction empty), so its ordinals (497-499: between
//! ODTypeList and ODWindow in the alphabetical export order) and release
//! order (OpenDoc's published declaration order) are assumed:
//!
//! | Index | Method |
//! |---|---|
//! | 0 | AddActionToHistory(part, actionData*, actionType, undoLabel*, redoLabel*) |
//! | 1 | Undo() |
//! | 2 | Redo() |
//! | 3 | MarkActionHistory() |
//! | 4 | ClearActionHistory(respectMarks) |
//! | 5 | ClearRedoHistory() |
//! | 6 | PeekUndoHistory(*part, *actionData, *actionType, *label) |
//! | 7 | PeekRedoHistory(*part, *actionData, *actionType, *label) |
//! | 8 | AbortCurrentTransaction() |
//! | 9 | InitUndo() |
//!
//! Actions are what OpenDoc's are: a part, its own action data (a byte
//! array, copied), a type (kODSingleAction 0, kODBeginAction 1,
//! kODEndAction 2: a begin/end pair makes one transaction that undoes and
//! redoes as a whole) and two labels (ODName: ODIText `{format, text}`).
//! Undo calls the parts' UndoAction (newest first), Redo their RedoAction
//! (oldest first). A new action clears the redo history. Actions that
//! leave the history go to their part's DisposeActionState (kODDone 0 from
//! the undo side, kODUndone 1 from the redo side). Marks (MarkActionHistory)
//! fence the history: Undo stops at a mark, and ClearActionHistory with
//! kODRespectMarks clears back to the latest mark and removes it.

use alloc::vec::Vec;

use crate::rt::*;
use crate::*;

pub const SINGLE: usize = 0;
pub const BEGIN: usize = 1;
pub const END: usize = 2;
const DONE: usize = 0;
const UNDONE: usize = 1;
const REDONE: usize = 2;

mod pix {
    pub const UNDO_ACTION: usize = 35;
    pub const REDO_ACTION: usize = 36;
    pub const DISPOSE_ACTION_STATE: usize = 37;
}

#[derive(Clone)]
enum Item {
    Action { part: usize, data: Vec<u8>, ty: usize, undo: Vec<u8>, redo: Vec<u8> },
    Mark,
}

#[derive(Default)]
pub struct UndoState {
    undo: Vec<Item>,
    redo: Vec<Item>,
    /// Inside a begin/end transaction.
    open: bool,
    /// Undoing or redoing (parts' actions then do not add to the history).
    busy: bool,
}

fn st(this: usize) -> &'static mut UndoState {
    state(cd!(ODUndoCClassData), this)
}

/// An ODIText's characters (OpenDoc's ODTradITextData: a 2-byte script and
/// a 2-byte language code before the text).
fn itext(p: usize) -> Vec<u8> {
    if p == 0 {
        return Vec::new();
    }
    let b = unsafe { ba_bytes(p + 4) };
    b.get(4..).unwrap_or(&[]).iter().copied().take_while(|&c| c != 0).collect()
}

/// Fill an ODIText the caller owns (the text SOMMalloc'd).
fn put_itext(p: usize, s: &[u8]) {
    if p == 0 {
        return;
    }
    let mut d = alloc::vec![0u8; 4];
    d.extend_from_slice(s);
    write::<u32>(p, 0);
    ba_fill(p + 4, &d);
}

fn dispose(ev: usize, it: &Item, done: usize) {
    if let Item::Action { part, data, .. } = it {
        let ba = ByteArray { maximum: data.len() as u32, length: data.len() as u32, buffer: data.as_ptr() as *mut u8 };
        call(cd!(ODPartClassData), pix::DISPOSE_ACTION_STATE, &[*part, ev, &ba as *const ByteArray as usize, done]);
    }
}

/// The items of the newest transaction on a stack (a single action, or a
/// begin..end group; for the redo stack, end..begin).
fn take_transaction(stack: &mut Vec<Item>) -> Vec<Item> {
    let mut out = Vec::new();
    let Some(top) = stack.pop() else { return out };
    let closing = match &top {
        Item::Action { ty, .. } => *ty,
        Item::Mark => {
            stack.push(top);
            return out;
        }
    };
    out.push(top);
    // A group runs from its END (on top) down to its BEGIN, or the
    // reverse on the redo stack.
    let opener = match closing {
        END => BEGIN,
        BEGIN => END,
        _ => return out,
    };
    while let Some(it) = stack.pop() {
        let t = match &it {
            Item::Action { ty, .. } => *ty,
            Item::Mark => SINGLE,
        };
        out.push(it);
        if t == opener {
            break;
        }
    }
    out
}

fn run(ev: usize, it: &Item, index: usize) {
    if let Item::Action { part, data, ty, .. } = it {
        // Begin and end entries are the group's brackets: parts get them
        // too (their data marks where their own state starts and ends).
        let ba = ByteArray { maximum: data.len() as u32, length: data.len() as u32, buffer: data.as_ptr() as *mut u8 };
        let _ = ty;
        call(cd!(ODPartClassData), index, &[*part, ev, &ba as *const ByteArray as usize]);
    }
}

/// The label to show for the newest transaction on a stack: the begin
/// entry's (undo side), the top's otherwise.
fn peek(stack: &[Item], undo_side: bool) -> Option<(usize, Vec<u8>, usize, Vec<u8>)> {
    let top = stack.last()?;
    let Item::Action { part, data, ty, undo, redo } = top else { return None };
    let label_of = |it: &Item| match it {
        Item::Action { undo, redo, .. } => if undo_side { undo.clone() } else { redo.clone() },
        Item::Mark => Vec::new(),
    };
    let mut label = if undo_side { undo.clone() } else { redo.clone() };
    let want = if undo_side { BEGIN } else { BEGIN };
    if *ty == END {
        // Find the group's begin entry below.
        for it in stack.iter().rev() {
            if let Item::Action { ty: BEGIN, .. } = it {
                label = label_of(it);
                break;
            }
        }
    } else if *ty == want && !undo_side {
        label = label_of(top);
    }
    Some((*part, data.clone(), *ty, label))
}

methods! {
    fn AddActionToHistory(this: usize, ev: usize, part: usize, data: usize, ty: usize, undo_label: usize, redo_label: usize) -> usize {
        let s = st(this);
        if s.busy {
            return 0;
        }
        let item = Item::Action {
            part,
            data: unsafe { ba_bytes(data) }.to_vec(),
            ty: ty & 0xff,
            undo: itext(undo_label),
            redo: itext(redo_label),
        };
        // Anything new makes the redo history meaningless.
        let redo = core::mem::take(&mut s.redo);
        for it in redo.iter().rev() {
            dispose(ev, it, UNDONE);
        }
        match ty & 0xff {
            BEGIN => s.open = true,
            END => s.open = false,
            _ => {}
        }
        st(this).undo.push(item);
        0
    }
    fn Undo(this: usize, ev: usize) -> usize {
        let s = st(this);
        if s.open {
            AbortCurrentTransaction(this, ev);
        }
        let s = st(this);
        let t = take_transaction(&mut s.undo);
        s.busy = true;
        for it in &t {
            run(ev, it, pix::UNDO_ACTION);
        }
        let s = st(this);
        s.busy = false;
        // On the redo stack the group is reversed: its BEGIN on top.
        for it in t.into_iter() {
            s.redo.push(it);
        }
        0
    }
    fn Redo(this: usize, ev: usize) -> usize {
        let s = st(this);
        let t = take_transaction(&mut s.redo);
        s.busy = true;
        for it in &t {
            run(ev, it, pix::REDO_ACTION);
        }
        let s = st(this);
        s.busy = false;
        for it in t.into_iter() {
            s.undo.push(it);
        }
        0
    }
    fn MarkActionHistory(this: usize, ev: usize) -> usize {
        let s = st(this);
        s.undo.push(Item::Mark);
        s.redo.push(Item::Mark);
        0
    }
    fn ClearActionHistory(this: usize, ev: usize, respect: usize) -> usize {
        let s = st(this);
        let respect = respect & 0xff != 0;
        let mut undo = Vec::new();
        while let Some(it) = s.undo.pop() {
            if respect && matches!(it, Item::Mark) {
                break;
            }
            undo.push(it);
        }
        let mut redo = Vec::new();
        while let Some(it) = s.redo.pop() {
            if respect && matches!(it, Item::Mark) {
                break;
            }
            redo.push(it);
        }
        s.open = false;
        for it in &undo {
            dispose(ev, it, DONE);
        }
        for it in &redo {
            dispose(ev, it, UNDONE);
        }
        0
    }
    fn ClearRedoHistory(this: usize, ev: usize) -> usize {
        let s = st(this);
        let mut redo = Vec::new();
        while let Some(it) = s.redo.pop() {
            if matches!(it, Item::Mark) {
                s.redo.push(it);
                break;
            }
            redo.push(it);
        }
        for it in &redo {
            dispose(ev, it, UNDONE);
        }
        0
    }
    fn PeekUndoHistory(this: usize, ev: usize, part: usize, data: usize, ty: usize, label: usize) -> usize {
        match peek(&st(this).undo, true) {
            Some((p, d, t, l)) => {
                write::<usize>(part, p);
                ba_fill(data, &d);
                write::<u32>(ty, t as u32);
                put_itext(label, &l);
                1
            }
            None => 0,
        }
    }
    fn PeekRedoHistory(this: usize, ev: usize, part: usize, data: usize, ty: usize, label: usize) -> usize {
        match peek(&st(this).redo, false) {
            Some((p, d, t, l)) => {
                write::<usize>(part, p);
                ba_fill(data, &d);
                write::<u32>(ty, t as u32);
                put_itext(label, &l);
                1
            }
            None => 0,
        }
    }
    fn AbortCurrentTransaction(this: usize, ev: usize) -> usize {
        let s = st(this);
        if !s.open {
            return 0;
        }
        let mut gone = Vec::new();
        while let Some(it) = s.undo.pop() {
            let begin = matches!(it, Item::Action { ty: BEGIN, .. });
            gone.push(it);
            if begin {
                break;
            }
        }
        s.open = false;
        for it in &gone {
            dispose(ev, it, DONE);
        }
        0
    }
    fn InitUndo(this: usize, ev: usize) -> usize { 0 }
    fn UndoSomUninit(this: usize) -> usize {
        drop_state::<UndoState>(cd!(ODUndoCClassData), this);
        call_parent(cd!(ODUndoCClassData), somsup::so(), somsup::om::SOM_UNINIT, &[this]);
        0
    }
}

pub static UNDO_M: &[(&str, M)] = &[
    ("AddActionToHistory", AddActionToHistory::t),
    ("Undo", Undo::t),
    ("Redo", Redo::t),
    ("MarkActionHistory", MarkActionHistory::t),
    ("ClearActionHistory", ClearActionHistory::t),
    ("ClearRedoHistory", ClearRedoHistory::t),
    ("PeekUndoHistory", PeekUndoHistory::t),
    ("PeekRedoHistory", PeekRedoHistory::t),
    ("AbortCurrentTransaction", AbortCurrentTransaction::t),
    ("InitUndo", InitUndo::t),
];
pub static UNDO_O: &[(&str, M)] = &[("SOMObject::somUninit", UndoSomUninit::t)];

/// Whether the history has something to undo (for the Edit menu).
pub fn can_undo(this: usize) -> bool {
    peek(&st(this).undo, true).is_some()
}

pub fn can_redo(this: usize) -> bool {
    peek(&st(this).redo, false).is_some()
}

/// The label of what Undo (or Redo) would do now.
pub fn label(this: usize, undo_side: bool) -> Vec<u8> {
    let s = st(this);
    peek(if undo_side { &s.undo } else { &s.redo }, undo_side).map(|p| p.3).unwrap_or_default()
}

const _: usize = REDONE;
