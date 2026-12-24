//! Dragging and dropping objects (PMDRAG's protocol, as RS2SHELL speaks
//! it):
//!
//! - From a view (CN_INITDRAG): a DRAGITEM per selected object with the
//!   view's client window and the object as its id; files and folders
//!   are `<DRM_OS2FILE,DRF_UNKNOWN>` too (their directory and name), so
//!   other programs take them; each object can change its item
//!   (wpFormatDragItem).
//! - Onto a view (CN_DRAGOVER, CN_DROP): the object under the pointer,
//!   else the view's folder, decides (wpDragOver) and takes each item
//!   (wpDrop). Folders move, copy or make shadows of the objects (Ctrl
//!   copies, Shift moves, Ctrl+Shift links; by default objects move, and
//!   files are copied to another drive; on the desktop they make what its
//!   "Default drop operation" says; program files make a program object);
//!   program objects and program files start with the dropped files;
//!   shadows and drives pass drops on to their objects. What comes to the
//!   background of an icon view lands at the pointer. Icons dragged
//!   within their own icon view move (not those locked in place).
//!
//! The images are the first three objects' icons, each a step up and to
//! the right of the one before, and one that stands for the rest; the
//! first is where it was grabbed (PMWP's CnrOwner_InitDrag).

use alloc::vec::Vec;

use crate::classes_gen::m;
use crate::methods;
use crate::obj::{self, OBJSTYLE_LOCKEDINPLACE, OBJSTYLE_NOCOPY, OBJSTYLE_NODRAG, OBJSTYLE_NOLINK, OBJSTYLE_NOMOVE};
use crate::pm::*;
use crate::util;
use crate::view::{self, wins};
use crate::{abs, som, wps};

struct Source {
    client: u32,
    objs: Vec<usize>,
}

static mut SOURCE: Option<Source> = None;

#[allow(static_mut_refs)]
fn source() -> Option<&'static Source> {
    unsafe { SOURCE.as_ref() }
}

const DC_CONTAINER: u16 = 0x0002;
const DRG_MINIBITMAP: u32 = 0x40;
/// Templates dragged: a drop makes new objects.
const DO_CREATE: u32 = 0x40;
/// Program files dropped on a folder: program objects for them.
const DO_CREATEPROGRAMOBJECT: u32 = 0x80;
const CV_MINI: u32 = 0x0020;

// ---- The source ----

/// A DRAGINFO for objects of a view (DrgDrag's, or a lazy drag's): a
/// DRAGITEM per object with the view's client window and the object as
/// its id, which each object may change (wpFormatDragItem).
pub fn make_draginfo(w: usize, list: &[usize]) -> u32 {
    let pdinfo = unsafe { DrgAllocDraginfo(list.len() as u32) };
    if pdinfo == 0 {
        return 0;
    }
    let client = wins()[w].client;
    for (k, &o) in list.iter().enumerate() {
        let mut d = [0u8; DRAGITEM_SIZE as usize];
        let w32 = |d: &mut [u8], off: usize, x: u32| d[off..off + 4].copy_from_slice(&x.to_le_bytes());
        w32(&mut d, DI_HWND, client);
        w32(&mut d, DI_ID, o as u32);
        let style = obj::call(m::WPObject::wpQueryStyle, &[o]) as u32;
        let mut ops = 0u16;
        if style & OBJSTYLE_NOCOPY == 0 {
            ops |= DO_COPYABLE as u16;
        }
        if style & OBJSTYLE_NOMOVE == 0 {
            ops |= DO_MOVEABLE as u16;
        }
        if style & OBJSTYLE_NOLINK == 0 {
            ops |= DO_LINKABLE as u16;
        }
        let (rmf, cont, name): (&[u8], Vec<u8>, Vec<u8>) = match wps::path_of(o) {
            Some(p) if wps::is(o, "WPFileSystem") => {
                let (dir, n) = util::split_path(&p);
                (b"<DRM_OS2FILE,DRF_UNKNOWN>,<DRM_OBJECT,DRF_OBJECT>", dir, n)
            }
            _ => (b"<DRM_OBJECT,DRF_OBJECT>", Vec::new(), alloc::format!("{}", obj::handle(o)).into_bytes()),
        };
        w32(&mut d, DI_TYPE, add_str(b"Unknown"));
        w32(&mut d, DI_RMF, add_str(rmf));
        w32(&mut d, DI_CONTAINER, add_str(&cont));
        w32(&mut d, DI_SOURCE, add_str(&name));
        w32(&mut d, DI_TARGET, add_str(&name));
        let ctl = if wps::is(o, "WPFolder") { DC_CONTAINER } else { 0 };
        d[DI_CONTROL..DI_CONTROL + 2].copy_from_slice(&ctl.to_le_bytes());
        d[DI_OPS..DI_OPS + 2].copy_from_slice(&ops.to_le_bytes());
        obj::call(m::WPObject::wpFormatDragItem, &[o, d.as_mut_ptr() as usize]);
        unsafe { DrgSetDragitem(pdinfo, d.as_ptr(), DRAGITEM_SIZE, k as u32) };
    }
    pdinfo
}

/// The DRAGIMAGEs for objects of a view, the first one's icon at (x, y)
/// from the pointer.
pub fn images(w: usize, list: &[usize], x: i32, y: i32) -> Vec<u8> {
    const STEP: i32 = 10;
    let win = &wins()[w];
    let mini = crate::viewset::attr(win.obj, win.view, win.desktop) & CV_MINI != 0;
    let fl = DRG_ICON | if mini { DRG_MINIBITMAP } else { 0 };
    let mut out = Vec::new();
    for (k, &o) in list.iter().take(4).enumerate() {
        let icon = if k == 3 { unsafe { WinQuerySysPointer(HWND_DESKTOP, SPTR_MULTFILE, 0) } } else { crate::templates::view_icon(o) };
        // DRAGIMAGE: cb, cptl, hImage, sizlStretch, fl, cxOffset, cyOffset.
        let mut img = [0u8; 24];
        img[0..2].copy_from_slice(&24u16.to_le_bytes());
        img[4..8].copy_from_slice(&icon.to_le_bytes());
        img[16..20].copy_from_slice(&fl.to_le_bytes());
        img[20..22].copy_from_slice(&((x + k as i32 * STEP) as i16).to_le_bytes());
        img[22..24].copy_from_slice(&((y + k as i32 * STEP) as i16).to_le_bytes());
        out.extend_from_slice(&img);
    }
    out
}

/// A template, or a shadow of one.
fn makes_new(o: usize) -> bool {
    crate::templates::is_template(o) || wps::is(o, "WPShadow") && crate::templates::is_template(abs::linked(o))
}

pub fn begin(w: usize, cdi: u32) -> u32 {
    let o = view::obj_of_rec(w, rd(cdi, 4));
    if o == 0 {
        return 0;
    }
    let mut list = view::selected(w, o);
    // The one under the pointer first: its icon is the one grabbed.
    list.retain(|&x| x != o);
    list.insert(0, o);
    if list.iter().any(|&o| obj::call(m::WPObject::wpQueryStyle, &[o]) as u32 & OBJSTYLE_NODRAG != 0) {
        return 1;
    }
    let pdinfo = make_draginfo(w, &list);
    if pdinfo == 0 {
        return 0;
    }
    if list.iter().all(|&o| makes_new(o)) {
        unsafe { core::ptr::write_unaligned((pdinfo + 6) as *mut u16, DO_CREATE as u16) };
    }
    let (client, cnr) = (wins()[w].client, wins()[w].child);
    for &o in &list {
        send(cnr, CM_SETRECORDEMPHASIS, view::record_of(w, o), mp(1, CRA_SOURCE));
    }
    let img = images(w, &list, rd(cdi, 16) as i32, rd(cdi, 20) as i32);
    unsafe { SOURCE = Some(Source { client, objs: list.clone() }) };
    let target = unsafe { DrgDrag(client, pdinfo, img.as_ptr(), (img.len() / 24) as u32, VK_ENDDRAG, 0) };
    unsafe { SOURCE = None };
    if target == 0 {
        unsafe { DrgDeleteDraginfoStrHandles(pdinfo) };
    }
    unsafe { DrgFreeDraginfo(pdinfo) };
    if let Some(w) = view::find_client(client) {
        for &o in &list {
            let r = view::record_of(w, o);
            if r != 0 {
                send(wins()[w].child, CM_SETRECORDEMPHASIS, r, mp(0, CRA_SOURCE));
            }
        }
    }
    1
}

// ---- Items ----

/// The object a dragged item stands for: one of ours (by its view and
/// id), or another program's file (woken from its path).
pub fn item_object(it: u32) -> usize {
    let (hwnd, id) = (rd(it, DI_HWND), rd(it, DI_ID) as usize);
    if view::find_client(hwnd).is_some() && wins().iter().any(|w| w.recs.iter().any(|r| r.obj == id)) {
        return id;
    }
    if unsafe { DrgVerifyRMF(it, b"DRM_OS2FILE\0".as_ptr(), core::ptr::null()) } != 0 {
        let (c, s) = (str_handle(rd(it, DI_CONTAINER)), str_handle(rd(it, DI_SOURCE)));
        if !c.is_empty() && !s.is_empty() {
            return wps::object_from_path(&util::join(&c, &s));
        }
    }
    0
}

pub fn items(pdinfo: u32) -> Vec<u32> {
    let n = unsafe { DrgQueryDragitemCount(pdinfo) };
    (0..n).map(|i| unsafe { DrgQueryDragitemPtr(pdinfo, i) }).filter(|&p| p != 0).collect()
}

fn user_op(pdinfo: u32) -> u32 {
    rd(pdinfo, 4) >> 16
}

/// The pointer is between two rows of a details view (CN_DRAGAFTER): the
/// record a drop notification gives is the one above.
static mut AFTER: bool = false;

fn after() -> bool {
    unsafe { AFTER }
}

/// The object a drop goes to: the record under the pointer (unless it
/// is the one being dragged), else the view's folder.
fn target(w: usize, rec: u32) -> usize {
    if after() {
        return wins()[w].obj;
    }
    let o = view::obj_of_rec(w, rec);
    // Beside an Explorer's tree is no folder.
    if o == 0 && wins()[w].host != 0 && wins()[w].view == obj::OPEN_TREE {
        return 0;
    }
    let dragged = source().is_some_and(|s| s.client == wins()[w].client && s.objs == [o]);
    if o != 0 && !dragged { o } else { wins()[w].obj }
}

/// Icons moved within their own icon view, or rows to another place in
/// their own details view.
fn repositioning(w: usize, pdinfo: u32, to: usize) -> bool {
    to == wins()[w].obj
        && (wins()[w].view == obj::OPEN_CONTENTS || wins()[w].view == obj::OPEN_DETAILS && after())
        && source().is_some_and(|s| s.client == wins()[w].client)
        && matches!(user_op(pdinfo), DO_DEFAULT | DO_MOVE)
}

pub fn drag_over(w: usize, cdi: u32, between: bool) -> u32 {
    unsafe { AFTER = between };
    let (pdinfo, rec) = (rd(cdi, 0), rd(cdi, 4));
    if pdinfo == 0 || unsafe { DrgAccessDraginfo(pdinfo) } == 0 {
        return DOR_NEVERDROP;
    }
    let to = target(w, rec);
    let r = if repositioning(w, pdinfo, to) {
        let locked = source().is_some_and(|s| s.objs.iter().any(|&o| locked(o)));
        mp(if locked { DOR_NODROP } else { DOR_DROP }, DO_MOVE)
    } else if to == 0 && wins()[w].host != 0 {
        // Beside an Explorer's tree: not here ("never" would be for all of
        // the tree).
        mp(DOR_NODROP, 0)
    } else if to == 0 {
        // Find Results' background takes nothing.
        mp(DOR_NEVERDROP, 0)
    } else {
        obj::call(m::WPObject::wpDragOver, &[to, wins()[w].child as usize, pdinfo as usize]) as u32
    };
    unsafe { DrgFreeDraginfo(pdinfo) };
    r
}

pub fn drop(w: usize, cdi: u32) {
    let (pdinfo, rec) = (rd(cdi, 0), rd(cdi, 4));
    if pdinfo == 0 || unsafe { DrgAccessDraginfo(pdinfo) } == 0 {
        return;
    }
    let to = target(w, rec);
    if after() {
        let n = items(pdinfo).len();
        if repositioning(w, pdinfo, to) {
            let recs: Vec<u32> = source().unwrap().objs.iter().map(|&o| view::record_of(w, o)).filter(|&r| r != 0).collect();
            view::reorder(w, &recs, rec);
            unsafe { AFTER = false };
            finish_drop(pdinfo, &items(pdinfo), true);
            return;
        }
        view::land_after(w, rec, n);
        unsafe { AFTER = false };
    }
    // What comes to the background of the view lands at the pointer.
    if to == wins()[w].obj {
        view::land_at(w, drop_place(w, pdinfo), items(pdinfo).len());
    }
    drop_to(w, to, pdinfo);
}

fn locked(o: usize) -> bool {
    obj::call(m::WPObject::wpQueryStyle, &[o]) as u32 & OBJSTYLE_LOCKEDINPLACE != 0
}

/// Where the first dropped item's icon goes: where its image was, from
/// the container's corner.
fn drop_place(w: usize, pdinfo: u32) -> PointL {
    let pos = rd(pdinfo, 12);
    let mut p = [PointL { x: pos as u16 as i16 as i32, y: (pos >> 16) as i16 as i32 }];
    if let Some(&it) = items(pdinfo).first() {
        let off = rd(it, 28);
        p[0].x += off as u16 as i16 as i32;
        p[0].y += (off >> 16) as i16 as i32;
    }
    unsafe { WinMapWindowPoints(HWND_DESKTOP, wins()[w].child, p.as_mut_ptr(), 1) };
    let [p] = p;
    p
}

/// A drop on an object (or the view's folder) of a view: the DRAGINFO
/// is accessed; it is let go of at the end.
pub fn drop_to(w: usize, to: usize, pdinfo: u32) {
    let list = items(pdinfo);
    let mut ok = true;
    if repositioning(w, pdinfo, to) {
        let s = source().unwrap();
        // The first icon where its image was, the others in a row beside
        // it.
        let recs: Vec<u32> = s.objs.iter().map(|&o| view::record_of(w, o)).filter(|&r| r != 0).collect();
        view::land_at(w, drop_place(w, pdinfo), recs.len());
        view::land(w, &recs);
        send(wins()[w].child, CM_INVALIDATERECORD, 0, mp(0, CMA_REPOSITION));
        // A folder always kept sorted puts them back in order.
        if crate::fs::sort_of(wins()[w].obj).1 {
            view::arrange(w);
        }
        view::save_positions(w);
    } else {
        let over = obj::call(m::WPObject::wpDragOver, &[to, wins()[w].child as usize, pdinfo as usize]) as u32;
        ok = over & 0xffff == DOR_DROP;
        if ok {
            // Folders' copies and moves of file system objects gather
            // into one job (progress, name collisions).
            unsafe { BATCH = Some(Vec::new()) };
            for &it in &list {
                // RC_DROP_DROPCOMPLETE: the object took the whole drop.
                if obj::call(m::WPObject::wpDrop, &[to, wins()[w].child as usize, pdinfo as usize, it as usize]) as u32 == crate::delete::RC_DROP_DROPCOMPLETE {
                    break;
                }
            }
            let batch = unsafe { (*&raw mut BATCH).take() }.unwrap_or_default();
            run_batch(batch);
        }
    }
    finish_drop(pdinfo, &list, ok);
}

/// A drop is over: the sources hear how it went, the draginfo goes.
pub fn finish_drop(pdinfo: u32, list: &[u32], ok: bool) {
    for &it in list {
        post(rd(it, DI_HWND), DM_ENDCONVERSATION, rd(it, DI_ID), if ok { DMFL_TARGETSUCCESSFUL } else { DMFL_TARGETFAIL });
    }
    unsafe {
        DrgDeleteDraginfoStrHandles(pdinfo);
        DrgFreeDraginfo(pdinfo);
    }
}

// ---- The methods ----

extern "C" fn wpFormatDragItem(_o: usize, _item: u32) -> u32 {
    1
}

extern "C" fn wpDragOver(_o: usize, _cnr: u32, _pdinfo: u32) -> u32 {
    mp(DOR_NODROP, 0)
}

extern "C" fn wpDrop(_o: usize, _cnr: u32, _pdinfo: u32, _item: u32) -> u32 {
    0
}

/// Whether `inner` is `outer` or within it (folders by path, the others
/// by their folders).
pub fn within(inner: usize, outer: usize) -> bool {
    let mut o = inner;
    for _ in 0..64 {
        if o == 0 {
            return false;
        }
        if o == outer {
            return true;
        }
        o = obj::folder_of(o);
    }
    false
}

fn drive_of(o: usize) -> u8 {
    wps::path_of(o).and_then(|p| p.first().copied()).unwrap_or(0).to_ascii_uppercase()
}

/// The operation for an item dropped into a folder by default.
fn default_op(pdinfo: u32, src: usize, folder: usize) -> u32 {
    if wps::is(src, "WPFileSystem") && drive_of(src) != drive_of(folder) {
        return DO_COPY;
    }
    // An object locked in place stays there: elsewhere it gets a shadow.
    if locked(src) && obj::folder_of(src) != folder && obj::d(src).style & OBJSTYLE_NOLINK == 0 {
        return DO_LINK;
    }
    // Objects that cannot move but can be copied (a server's network
    // printers) are copied.
    let style = obj::d(src).style;
    if style & OBJSTYLE_NOMOVE != 0 {
        return if style & OBJSTYLE_NOCOPY == 0 { DO_COPY } else { DO_MOVE };
    }
    if obj::folder_of(src) == folder {
        return DO_MOVE;
    }
    // Program files alone: program objects for them.
    if items(pdinfo).iter().all(|&it| program_file(item_object(it))) {
        return DO_CREATEPROGRAMOBJECT;
    }
    // The desktop's "Default drop operation".
    if style & OBJSTYLE_NOLINK == 0 && wps::is(folder, "WPDesktop") && wps::call("WPDesktop", m::WPDesktop::wpQueryDefaultDropOp, &[folder]) as u32 == DO_LINK {
        return DO_LINK;
    }
    DO_MOVE
}

fn program_file(o: usize) -> bool {
    o != 0 && wps::is(o, "WPProgramFile")
}

/// A program object for a program file.
fn create_program(src: usize, folder: usize) {
    let Some(path) = wps::path_of(src) else { return };
    let cls = som::find_class(b"WPProgram");
    if cls == 0 {
        return;
    }
    let (title, setup) = (crate::util::z(&obj::title(src)), crate::util::z(&[&b"EXENAME="[..], &path].concat()));
    wps::call("M_WPObject", m::M_WPObject::wpclsNew, &[cls, title.as_ptr() as usize, setup.as_ptr() as usize, folder, 0]);
}

fn allowed(it: u32, op: u32) -> bool {
    let ops = (rd(it, DI_CONTROL) >> 16) & 0xffff;
    match op {
        DO_COPY => ops & DO_COPYABLE as u32 != 0,
        DO_MOVE => ops & DO_MOVEABLE as u32 != 0,
        DO_LINK => ops & DO_LINKABLE as u32 != 0,
        DO_CREATE | DO_CREATEPROGRAMOBJECT => true,
        _ => false,
    }
}

extern "C" fn folder_drag_over(f: usize, _cnr: u32, pdinfo: u32) -> u32 {
    let list = items(pdinfo);
    if list.is_empty() {
        return mp(DOR_NEVERDROP, 0);
    }
    let user = user_op(pdinfo);
    let mut op = 0;
    for &it in &list {
        let src = item_object(it);
        if src == 0 {
            return mp(DOR_NEVERDROP, 0);
        }
        if within(f, src) {
            return mp(DOR_NODROP, 0);
        }
        let o = if user == DO_DEFAULT { default_op(pdinfo, src, f) } else { user };
        // A template dropped makes a new object (a copy).
        let o = if crate::templates::is_template(src) && !matches!(o, DO_LINK | DO_CREATE) { DO_COPY } else { o };
        if o == DO_CREATEPROGRAMOBJECT && !program_file(src) {
            return mp(DOR_NODROPOP, 0);
        }
        if o == DO_MOVE && locked(src) {
            return mp(DOR_NODROP, 0);
        }
        // Moving an object to where it is does nothing.
        if o == DO_MOVE && obj::folder_of(src) == f {
            return mp(DOR_NODROP, 0);
        }
        if !allowed(it, o) {
            return mp(DOR_NODROPOP, 0);
        }
        if op == 0 {
            op = o;
        }
    }
    mp(DOR_DROP, op)
}

/// Drops gathered while a drop is handled: (operation, object, folder).
static mut BATCH: Option<Vec<(u32, usize, usize)>> = None;

fn run_batch(batch: Vec<(u32, usize, usize)>) {
    let mut groups: Vec<(u32, usize, Vec<usize>)> = Vec::new();
    for (op, o, f) in batch {
        match groups.iter_mut().find(|g| g.0 == op && g.1 == f) {
            Some(g) => g.2.push(o),
            None => groups.push((op, f, alloc::vec![o])),
        }
    }
    for (op, f, objs) in groups {
        let op = if op == DO_COPY { crate::filejob::Op::Copy } else { crate::filejob::Op::Move };
        crate::filejob::transfer(op, &objs, f, None);
    }
}

extern "C" fn folder_drop(f: usize, _cnr: u32, pdinfo: u32, it: u32) -> u32 {
    let src = item_object(it);
    if src == 0 {
        return 0;
    }
    let user = user_op(pdinfo);
    let op = if user == DO_DEFAULT { default_op(pdinfo, src, f) } else { user };
    let src = if op == DO_CREATE && wps::is(src, "WPShadow") { abs::linked(src) } else { src };
    if crate::templates::is_template(src) && op != DO_LINK {
        crate::templates::create_from(src, f, None);
        return 1;
    }
    if (op == DO_MOVE || op == DO_COPY) && !crate::delete::confirm_action(op == DO_COPY, src, f) {
        return 1;
    }
    #[allow(static_mut_refs)]
    if let (Some(b), DO_MOVE | DO_COPY) = (unsafe { BATCH.as_mut() }, op) {
        if wps::is(src, "WPFileSystem") && wps::is(f, "WPFileSystem") {
            b.push((op, src, f));
            return 1;
        }
    }
    // An object with that title is there already.
    let mut renamed = None;
    if op == DO_LINK || op == DO_COPY || op == DO_MOVE && obj::folder_of(src) != f {
        match ask_clash(src, f, &obj::title(src), op != DO_LINK) {
            Some(t) => renamed = t,
            None => return 1,
        }
    }
    let made = match op {
        DO_MOVE => if obj::call(m::WPObject::wpMoveObject, &[src, f]) != 0 { src } else { 0 },
        DO_COPY => obj::call(m::WPObject::wpCopyObject, &[src, f, 0]),
        DO_LINK => obj::call(m::WPObject::wpCreateShadowObject, &[src, f, 0]),
        DO_CREATEPROGRAMOBJECT => {
            create_program(src, f);
            0
        }
        _ => 0,
    };
    if let (Some(t), true) = (renamed.filter(|t| !t.is_empty()), made != 0) {
        let t = util::z(&t);
        if op == DO_LINK {
            wps::call("WPShadow", m::WPShadow::wpSetShadowTitle, &[made, t.as_ptr() as usize]);
        } else {
            obj::call(m::WPObject::wpSetTitle, &[made, t.as_ptr() as usize]);
        }
        obj::call(m::WPObject::wpSaveDeferred, &[made]);
    }
    1
}

/// An object comes to folder `f` as `title`: the title it gets instead, if
/// one is there already (the one there goes if the user says so); none if
/// the user cancels.
pub fn ask_clash(src: usize, f: usize, title: &[u8], may_replace: bool) -> Option<Option<Vec<u8>>> {
    let Some(there) = titled(f, title) else { return Some(None) };
    let replace = may_replace && there != src && som::class_of(there) == som::class_of(src) && !wps::is(there, "WPFileSystem");
    match crate::filejob::title_clash(title, &obj::title(f), replace, |t| titled(f, t).is_some()) {
        crate::filejob::Clash::Rename(t) => Some(Some(t)),
        crate::filejob::Clash::Replace => {
            obj::call(m::WPObject::wpFree, &[there]);
            Some(None)
        }
        crate::filejob::Clash::Cancel => None,
    }
}

/// The object titled `title` (upper and lower case alike) in a folder.
fn titled(f: usize, title: &[u8]) -> Option<usize> {
    let mut o = wps::call("WPFolder", m::WPFolder::wpQueryContent, &[f, 0, 0]);
    while o != 0 {
        if obj::title(o).eq_ignore_ascii_case(title) {
            return Some(o);
        }
        o = wps::call("WPFolder", m::WPFolder::wpQueryContent, &[f, o, 1]);
    }
    None
}

/// The files dropped (paths).
pub fn dropped_files(pdinfo: u32) -> Option<Vec<Vec<u8>>> {
    let mut v = Vec::new();
    for it in items(pdinfo) {
        let o = item_object(it);
        let p = if o != 0 { wps::path_of(o) } else { None }?;
        v.push(p);
    }
    Some(v)
}

extern "C" fn program_drag_over(_o: usize, _cnr: u32, pdinfo: u32) -> u32 {
    match dropped_files(pdinfo) {
        Some(v) if !v.is_empty() => mp(DOR_DROP, DO_UNKNOWN),
        _ => mp(DOR_NODROPOP, 0),
    }
}

/// A file dropped on a program: the program starts with the file.
extern "C" fn program_drop(o: usize, _cnr: u32, _pdinfo: u32, it: u32) -> u32 {
    let f = item_object(it);
    let Some(path) = (if f != 0 { wps::path_of(f) } else { None }) else { return 0 };
    start_program_with(o, &path)
}

/// Start a program object (or program file) with a file as its last
/// parameter.
pub fn start_program_with(o: usize, path: &[u8]) -> u32 {
    let mut buf = alloc::vec![0u8; 2048];
    let mut cb = buf.len() as u32;
    let det = if wps::is(o, "WPProgram") {
        wps::call("WPProgram", m::WPProgram::wpQueryProgDetails, &[o, buf.as_mut_ptr() as usize, &mut cb as *mut u32 as usize])
    } else {
        wps::call("WPProgramFile", m::WPProgramFile::wpQueryProgDetails, &[o, buf.as_mut_ptr() as usize, &mut cb as *mut u32 as usize])
    };
    if det == 0 {
        return 0;
    }
    let w = buf.as_ptr() as u32;
    let s = |i: usize| cstr(rd(w, i * 4) as *const u8);
    let mut params = s(5);
    if !params.is_empty() {
        params.push(b' ');
    }
    if path.contains(&b' ') {
        params.push(b'"');
        params.extend_from_slice(path);
        params.push(b'"');
    } else {
        params.extend_from_slice(path);
    }
    let env = unsafe { crate::launch::env_strings(rd(w, 32) as *const u8) };
    let control = crate::launch::control_of_swp(rd(w, 36)) as u16;
    crate::launch::start_ctl(&s(4), &params, &s(6), &s(3), rd(w, 4), &env, control);
    1
}

extern "C" fn shadow_drag_over(o: usize, cnr: u32, pdinfo: u32) -> u32 {
    let l = abs::linked(o);
    if l == 0 { mp(DOR_NODROP, 0) } else { obj::call(m::WPObject::wpDragOver, &[l, cnr as usize, pdinfo as usize]) as u32 }
}

extern "C" fn shadow_drop(o: usize, cnr: u32, pdinfo: u32, it: u32) -> u32 {
    let l = abs::linked(o);
    if l == 0 { 0 } else { obj::call(m::WPObject::wpDrop, &[l, cnr as usize, pdinfo as usize, it as usize]) as u32 }
}

extern "C" fn disk_drag_over(o: usize, cnr: u32, pdinfo: u32) -> u32 {
    let r = abs::root_of(o);
    if r == 0 { mp(DOR_NODROP, 0) } else { obj::call(m::WPObject::wpDragOver, &[r, cnr as usize, pdinfo as usize]) as u32 }
}

extern "C" fn disk_drop(o: usize, cnr: u32, pdinfo: u32, it: u32) -> u32 {
    let r = abs::root_of(o);
    if r == 0 { 0 } else { obj::call(m::WPObject::wpDrop, &[r, cnr as usize, pdinfo as usize, it as usize]) as u32 }
}

methods! {
    __m_wpFormatDragItem => wpFormatDragItem, 2;
    __m_wpDragOver => wpDragOver, 3;
    __m_wpDrop => wpDrop, 4;
    __m_folder_drag_over => folder_drag_over, 3;
    __m_folder_drop => folder_drop, 4;
    __m_program_drag_over => program_drag_over, 3;
    __m_program_drop => program_drop, 4;
    __m_shadow_drag_over => shadow_drag_over, 3;
    __m_shadow_drop => shadow_drop, 4;
    __m_disk_drag_over => disk_drag_over, 3;
    __m_disk_drop => disk_drop, 4;
}

pub fn object_methods() -> Vec<(&'static str, usize)> {
    alloc::vec![
        ("wpFormatDragItem", __m_wpFormatDragItem as usize),
        ("wpDragOver", __m_wpDragOver as usize),
        ("wpDrop", __m_wpDrop as usize),
    ]
}

/// Overrides for a class (folders, programs, shadows, disks).
pub fn overrides(class: &str) -> Vec<(&'static str, usize)> {
    let (o, d) = match class {
        "WPFolder" => (__m_folder_drag_over as usize, __m_folder_drop as usize),
        "WPProgram" | "WPProgramFile" => (__m_program_drag_over as usize, __m_program_drop as usize),
        "WPShadow" => (__m_shadow_drag_over as usize, __m_shadow_drop as usize),
        "WPDisk" => (__m_disk_drag_over as usize, __m_disk_drop as usize),
        _ => return Vec::new(),
    };
    alloc::vec![("wpDragOver", o), ("wpDrop", d)]
}

pub fn _unused() -> usize {
    som::ret0 as usize
}
