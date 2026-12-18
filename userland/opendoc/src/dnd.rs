//! Drag and drop on PM's (rs2's PMDRAG):
//!
//! - **Dropping files.** A document window takes files dropped on it
//!   (`DRM_OS2FILE`, from a Workplace Shell folder or any other program)
//!   whose kind has a part handler. A file `NAME.EXT` is of the kind
//!   `<DRM_OS2FILE,DRF_EXT>`, the kind IBM's multimedia parts register
//!   (MMAudioPart: `<DRM_OS2FILE,DRF_WAVE>`); a few extensions name
//!   another (JPG, BMP and GIF are images, MID is MIDI). The file becomes
//!   a part as IBM's parts expect a dropped file: a new storage unit
//!   naming the handler, with the file name as OS/2 OpenDoc's file
//!   contents (`Contents`, `FileType`), read by the part's
//!   InitPartFromStorage. The part is embedded in the window's root frame
//!   where it was dropped.
//! - **Dragging parts.** A part is dragged with mouse button 2
//!   (WM_BEGINDRAG): an embedded part whose part does not take the event,
//!   or one that calls ODDragAndDrop's StartDrag (IBM's parts do). It goes
//!   as an item of rs2's mechanism `<DRM_OPENDOC,DRF_PART>`, which names
//!   its frame. Dropped in its own window it moves there; dropped in
//!   another document window of the process, a copy of it is embedded
//!   there.
//! - **Rendering for other programs.** The dragged item also offers
//!   renderings a program that knows nothing of OpenDoc can ask for
//!   (DM_RENDER with a file name to render to):
//!   - a part that starts the drag itself puts what it offers in the drag
//!     and drop object's content unit, as IBM's MMBasePart does: a
//!     DRAGITEM (`Contents`, `OS2:Type:Dragitem`: its type, RMF and file
//!     names) and, for each rendering, a promise (SetPromiseValue with the
//!     RMF as the value type). For DM_RENDER the name to render to goes in
//!     `Contents`/`OS2:Type:FileType` (260 bytes) and the operation in
//!     `OS2:Type:DragOperation` (2 bytes), as MMBasePart reads them, and
//!     the promising part's FulfillPromise writes the file;
//!   - any other part offers `<DRM_OS2FILE,DRF_TEXT>` (when its unit has
//!     a text value), `<DRM_OS2FILE,DRF_BITMAP>` (an OS/2 1.x 24-bit .BMP
//!     of its frame) and `<DRM_OS2FILE,DRF_METAFILE>` (a .MET of its
//!     drawing; in window coordinates), which OPENDOC.DLL renders by
//!     drawing the frame's facets into a memory or metafile presentation
//!     space.
//!   The source posts DM_RENDERCOMPLETE (DMFL_RENDEROK or
//!   DMFL_RENDERFAIL). The last drag's content is kept until the next
//!   one, so a target may render after the drop has returned.

use alloc::vec::Vec;

use crate::layout;
use crate::obj::release;
use crate::rt::*;
use crate::services::{self, win};
use crate::storage;
use crate::*;

unsafe extern "C" {
    #[link_name = "PMDRAG.34"]
    fn DrgAllocDraginfo(n: u32) -> usize;
    #[link_name = "PMDRAG.32"]
    fn DrgAccessDraginfo(p: usize) -> u32;
    #[link_name = "PMDRAG.39"]
    fn DrgFreeDraginfo(p: usize) -> u32;
    #[link_name = "PMDRAG.45"]
    fn DrgQueryDragitemCount(p: usize) -> u32;
    #[link_name = "PMDRAG.46"]
    fn DrgQueryDragitemPtr(p: usize, i: u32) -> usize;
    #[link_name = "PMDRAG.49"]
    fn DrgQueryStrName(h: u32, cb: u32, buf: *mut u8) -> u32;
    #[link_name = "PMDRAG.33"]
    fn DrgAddStrHandle(s: *const u8) -> u32;
    #[link_name = "PMDRAG.57"]
    fn DrgSetDragitem(p: usize, item: *const DragItem, cb: u32, i: u32) -> u32;
    #[link_name = "PMDRAG.38"]
    fn DrgDrag(src: u32, p: usize, img: *const DragImage, n: u32, vk: i32, rsvd: usize) -> u32;
    #[link_name = "PMDRAG.36"]
    fn DrgDeleteDraginfoStrHandles(p: usize) -> u32;
    #[link_name = "PMWIN.788"]
    fn WinMapWindowPoints(from: u32, to: u32, pts: *mut [i32; 2], n: i32) -> u32;
    #[link_name = "PMWIN.765"]
    fn WinInvalidateRect(hwnd: u32, rect: usize, children: u32) -> u32;
    #[link_name = "PMWIN.828"]
    fn WinQuerySysPointer(desktop: u32, id: i32, copy: u32) -> u32;
    #[link_name = "PMDRAG.42"]
    fn DrgPostTransferMsg(h: u32, msg: u32, pdxfer: usize, fl: u32, rsvd: u32, retry: u32) -> u32;
    #[link_name = "PMWIN.840"]
    fn WinQueryWindowRect(hwnd: u32, rect: *mut [i32; 4]) -> u32;
    #[link_name = "PMWIN.800"]
    fn WinQueryAnchorBlock(hwnd: u32) -> u32;
    #[link_name = "PMGPI.610"]
    fn DevOpenDC(hab: u32, ty: i32, tok: *const u8, n: i32, dop: *const u32, comp: u32) -> u32;
    #[link_name = "PMGPI.604"]
    fn DevCloseDC(hdc: u32) -> u32;
    #[link_name = "PMGPI.369"]
    fn GpiCreatePS(hab: u32, hdc: u32, size: *const [i32; 2], opts: u32) -> u32;
    #[link_name = "PMGPI.379"]
    fn GpiDestroyPS(hps: u32) -> u32;
    #[link_name = "PMGPI.351"]
    fn GpiAssociate(hps: u32, hdc: u32) -> u32;
    #[link_name = "PMGPI.598"]
    fn GpiCreateBitmap(hps: u32, hdr: *const u8, opts: u32, init: *const u8, bmi: *const u8) -> u32;
    #[link_name = "PMGPI.371"]
    fn GpiDeleteBitmap(h: u32) -> u32;
    #[link_name = "PMGPI.506"]
    fn GpiSetBitmap(hps: u32, h: u32) -> u32;
    #[link_name = "PMGPI.599"]
    fn GpiQueryBitmapBits(hps: u32, start: i32, n: i32, buf: *mut u8, bmi: *mut u8) -> i32;
    #[link_name = "PMGPI.355"]
    fn GpiBitBlt(dst: u32, src: u32, n: i32, p: *const [i32; 2], rop: i32, opts: u32) -> i32;
    #[link_name = "PMGPI.389"]
    fn GpiErase(hps: u32) -> u32;
    #[link_name = "PMGPI.500"]
    fn GpiSaveMetaFile(hmf: u32, name: *const u8) -> u32;
}

pub const DM_RENDERPREPARE: u32 = 0x0327;
pub const DM_RENDERCOMPLETE: u32 = 0x0328;
pub const DM_RENDER: u32 = 0x0329;
pub const DM_ENDCONVERSATION: u32 = 0x032b;
const DMFL_RENDEROK: u32 = 0x10;
const DMFL_RENDERFAIL: u32 = 0x20;
const RMF_TEXT: &[u8] = b"<DRM_OS2FILE,DRF_TEXT>";
const RMF_BITMAP: &[u8] = b"<DRM_OS2FILE,DRF_BITMAP>";
const RMF_METAFILE: &[u8] = b"<DRM_OS2FILE,DRF_METAFILE>";
const TYPE_DRAGITEM: &[u8] = b"+//ISO 9070/ANSI::113722::US::CI LABS::OS2:Type:Dragitem";
const TYPE_DRAGOP: &[u8] = b"+//ISO 9070/ANSI::113722::US::CI LABS::OS2:Type:DragOperation";

/// The last drag: its frame, source window and content unit (0: none).
static mut LAST: (usize, u32, usize) = (0, 0, 0);
/// The DRAGINFO of a drop whose conversation goes on.
static mut KEPT: usize = 0;

fn end_conversation() {
    unsafe {
        if KEPT != 0 {
            DrgFreeDraginfo(KEPT);
            KEPT = 0;
        }
    }
}

pub const DM_DRAGOVER: u32 = 0x032e;
pub const DM_DRAGLEAVE: u32 = 0x032d;
pub const DM_DROP: u32 = 0x032f;
const DOR_DROP: usize = 1;
const DOR_NODROP: usize = 0;
const DO_COPY: usize = 0x0010;
const DO_MOVE: usize = 0x0020;
const DO_DEFAULT: u16 = 0xbffe;

/// DRAGITEM.
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct DragItem {
    pub hwnd: u32,
    pub id: u32,
    pub ty: u32,
    pub rmf: u32,
    pub container: u32,
    pub source: u32,
    pub target: u32,
    pub cx: i16,
    pub cy: i16,
    pub control: u16,
    pub ops: u16,
}

/// DRAGIMAGE.
#[repr(C)]
pub struct DragImage {
    pub cb: u16,
    pub cptl: u16,
    pub image: u32,
    pub cx: i32,
    pub cy: i32,
    pub fl: u32,
    pub xoff: i16,
    pub yoff: i16,
}

const RMF_PART: &[u8] = b"<DRM_OPENDOC,DRF_PART>";

fn str_of(h: u32) -> Vec<u8> {
    let mut b = [0u8; 260];
    let n = unsafe { DrgQueryStrName(h, b.len() as u32, b.as_mut_ptr()) } as usize;
    b[..n.min(b.len())].iter().copied().take_while(|&x| x != 0).collect()
}

fn items(pd: usize) -> Vec<DragItem> {
    let n = unsafe { DrgQueryDragitemCount(pd) };
    (0..n).filter_map(|i| {
        let p = unsafe { DrgQueryDragitemPtr(pd, i) };
        if p == 0 { None } else { Some(read::<DragItem>(p)) }
    }).collect()
}

/// The part handler class for a dropped file (by its kind).
pub fn handler_for_file(name: &[u8]) -> Option<Vec<u8>> {
    let dot = name.iter().rposition(|&b| b == b'.')?;
    let ext: Vec<u8> = name[dot + 1..].iter().map(|b| b.to_ascii_uppercase()).collect();
    let mut kinds = Vec::new();
    let k = |e: &[u8]| {
        let mut v = b"<DRM_OS2FILE,DRF_".to_vec();
        v.extend_from_slice(e);
        v.push(b'>');
        v
    };
    kinds.push(k(&ext));
    let alias: &[&[u8]] = match &ext[..] {
        b"WAV" => &[b"WAVE"],
        b"JPG" | b"JPEG" | b"BMP" | b"GIF" | b"TIF" | b"PCX" => &[b"JPEG", b"BITMAP", b"OS2BMP"],
        b"MID" => &[b"MIDI"],
        b"AVI" => &[b"AVI", b"MOVIE"],
        _ => &[],
    };
    for a in alias {
        kinds.push(k(a));
    }
    kinds.iter().find_map(|k| crate::part::handler_for_kind(k)).or_else(|| match &ext[..] {
        // IBM's multimedia parts by their class names, when registered.
        b"WAV" if crate::part::handler_dll(b"MMAudioPart").is_some() => Some(b"MMAudioPart".to_vec()),
        b"JPG" | b"JPEG" | b"BMP" | b"GIF" if crate::part::handler_dll(b"MMImagePart").is_some() => Some(b"MMImagePart".to_vec()),
        b"MID" if crate::part::handler_dll(b"MMMIDIPart").is_some() => Some(b"MMMIDIPart".to_vec()),
        b"AVI" if crate::part::handler_dll(b"MMVideoPart").is_some() => Some(b"MMVideoPart".to_vec()),
        _ => None,
    })
}

fn path_of(it: &DragItem) -> Vec<u8> {
    let mut p = str_of(it.container);
    if !p.is_empty() && !p.ends_with(b"\\") {
        p.push(b'\\');
    }
    p.extend_from_slice(&str_of(it.source));
    p
}

fn acceptable(it: &DragItem) -> bool {
    let rmf = str_of(it.rmf);
    if rmf.windows(RMF_PART.len()).any(|w| w == RMF_PART) {
        return true;
    }
    rmf.windows(11).any(|w| w == b"DRM_OS2FILE") && handler_for_file(&str_of(it.source)).is_some()
}

const PROP_CONTENTS: &[u8] = b"+//ISO 9070/ANSI::113722::US::CI LABS::OpenDoc:Property:Contents";
const TYPE_FILETYPE: &[u8] = b"+//ISO 9070/ANSI::113722::US::CI LABS::OS2:Type:FileType";
const VIEW_FRAME: &[u8] = b"+//ISO 9070/ANSI::113722::US::CI LABS::OpenDoc:ViewType:Frame";
const PRES_NORMAL: &[u8] = b"rs2:Presentation:Normal";

/// A part made from a file in the root frame's draft: its storage unit
/// names the handler and holds the file name as file contents.
pub fn part_from_file(dr: usize, ev: usize, class: &[u8], path: &[u8]) -> usize {
    let su = storage::CreateStorageUnit(dr, ev);
    storage::set_value(su, storage::PROP_EDITOR, storage::TYPE_ISO_STR, class);
    storage::set_value(su, PROP_CONTENTS, TYPE_FILETYPE, path);
    let id = storage::su_id(su);
    release(su, ev);
    call(cd!(ODDraftClassData), storage::draft_ix::ACQUIRE_PART, &[dr, ev, id as usize])
}

/// Embed a part in a window's root frame with its frame's origin at `at`
/// (client coordinates): a new frame and a facet in the root facet.
pub fn embed(w: usize, ev: usize, part: usize, at: [i32; 2], size: [i32; 2]) -> usize {
    let rf = win(w).root_frame;
    let rfc = win(w).root_facet;
    if rf == 0 || rfc == 0 || part == 0 {
        return 0;
    }
    let dr = layout::frame(rf).draft;
    let shp = layout::new_shape(Rect { left: 0, bottom: 0, right: size[0] << 16, top: size[1] << 16 });
    let s = services::session();
    let view = services::tokenize(s, VIEW_FRAME);
    let pres = services::tokenize(s, PRES_NORMAL);
    let ft = storage::OBJ_FRAME.to_vec();
    let fz = z(&ft);
    let cf = call(cd!(ODDraftClassData), storage::draft_ix::CREATE_FRAME, &[dr, ev, fz.as_ptr() as usize, rf, shp, 0, part, view, pres, 0, 0]);
    release(shp, ev);
    if cf == 0 {
        return 0;
    }
    let t = layout::new_transform(layout::Xf { sx: ONE, sy: ONE, ox: at[0] << 16, oy: at[1] << 16 });
    layout::CreateEmbeddedFacet(rfc, ev, cf, 0, t, 0, 0, 0, 0);
    release(t, ev);
    if win(w).client != 0 {
        unsafe { WinInvalidateRect(win(w).client, 0, 1) };
    }
    cf
}

fn drop_point(pd: usize, client: u32) -> [i32; 2] {
    let x = read::<i16>(pd + 12) as i32;
    let y = read::<i16>(pd + 14) as i32;
    let mut p = [x, y];
    unsafe { WinMapWindowPoints(1, client, &mut p, 1) };
    p
}

/// A frame's (first) facet in a window, its offset moved so that the
/// frame's origin is at `at`.
fn move_frame(frame: usize, at: [i32; 2]) -> bool {
    let Some(&fc) = layout::frame(frame).facets.first() else { return false };
    let s = layout::facet(fc);
    let parent = s.containing;
    // The new offset in the containing frame's content coordinates.
    let p = if parent != 0 { layout::window_content_xf(parent).invert(Point { x: at[0] << 16, y: at[1] << 16 }) } else { Point { x: at[0] << 16, y: at[1] << 16 } };
    s.external.ox = p.x;
    s.external.oy = p.y;
    true
}

static mut DRAGGING: usize = 0;

/// The window a frame shows in: its own, else its containing frame's.
pub fn window_of_frame(mut f: usize) -> usize {
    while f != 0 {
        let s = layout::frame(f);
        if s.window != 0 {
            return s.window;
        }
        f = s.containing;
    }
    0
}

/// DM_DRAGOVER and DM_DROP on a document window's client.
pub fn client_message(hwnd: u32, msg: u32, mp1: usize, mp2: usize) -> Option<usize> {
    match msg {
        DM_RENDERPREPARE => return Some(1),
        DM_RENDER => return Some(render(mp1)),
        DM_ENDCONVERSATION => {
            end_conversation();
            return Some(0);
        }
        _ => {}
    }
    if msg != DM_DRAGOVER && msg != DM_DROP && msg != DM_DRAGLEAVE {
        return None;
    }
    if msg == DM_DRAGLEAVE {
        return Some(0);
    }
    let pd = mp1;
    if pd == 0 || unsafe { DrgAccessDraginfo(pd) } == 0 {
        return Some(DOR_NODROP);
    }
    let its = items(pd);
    let ok = !its.is_empty() && its.iter().all(acceptable);
    if msg == DM_DRAGOVER {
        let own = its.iter().any(|it| str_of(it.rmf).windows(RMF_PART.len()).any(|w| w == RMF_PART));
        unsafe { DrgFreeDraginfo(pd) };
        return Some(if ok { DOR_DROP | (if own { DO_MOVE } else { DO_COPY } << 16) } else { DOR_NODROP });
    }
    // DM_DROP
    let w = crate::events::window_for(hwnd);
    let mut ev = somsup::Environment { major: 0, exception_name: core::ptr::null(), params: core::ptr::null_mut(), anchor: 0 };
    let e = &raw mut ev as usize;
    let mut at = drop_point(pd, hwnd);
    if ok && w != 0 {
        for it in &its {
            let rmf = str_of(it.rmf);
            if rmf.windows(RMF_PART.len()).any(|x| x == RMF_PART) {
                let frame = it.id as usize;
                if frame != 0 && window_of_frame(frame) == w {
                    move_frame(frame, at);
                    if win(w).client != 0 {
                        unsafe { WinInvalidateRect(win(w).client, 0, 1) };
                    }
                } else if frame != 0 {
                    // Another window: a copy of the part.
                    let part = layout::FAcquirePart(frame, e);
                    let dr = layout::frame(win(w).root_frame).draft;
                    let su = storage::CreateStorageUnit(dr, e);
                    call(cd!(ODPersistentObjectClassData), crate::obj::ix::EXTERNALIZE, &[part, e]);
                    storage::clone_into(crate::obj::su_of(part), su, 0);
                    let id = storage::su_id(su);
                    release(su, e);
                    release(part, e);
                    let copy = call(cd!(ODDraftClassData), storage::draft_ix::ACQUIRE_PART, &[dr, e, id as usize]);
                    let r = layout::frame(frame).frame_shape;
                    embed(w, e, copy, at, [(r.right - r.left) >> 16, (r.top - r.bottom) >> 16]);
                    release(copy, e);
                }
            } else {
                let path = path_of(it);
                if let Some(class) = handler_for_file(&str_of(it.source)) {
                    let dr = layout::frame(win(w).root_frame).draft;
                    let part = part_from_file(dr, e, &class, &path);
                    if part != 0 {
                        embed(w, e, part, at, [160, 100]);
                        release(part, e);
                    }
                }
            }
            at = [at[0] + 16, at[1] - 16];
        }
    }
    if ev.major != 0 {
        unsafe { somsup::somExceptionFree(&raw mut ev) };
    }
    unsafe {
        DrgDeleteDraginfoStrHandles(pd);
        DrgFreeDraginfo(pd);
    }
    Some(0)
}

/// Drag a frame (mouse button 2): DrgDrag with one `<DRM_OPENDOC,DRF_PART>`
/// item naming the frame. The window it was dropped on (0: none).
pub fn drag_frame(frame: usize, client: u32) -> u32 {
    drag_frame_with(frame, client, 0)
}

/// The text of a part's unit (its first text value), for DRF_TEXT.
fn part_text(frame: usize, ev: usize) -> Option<Vec<u8>> {
    let part = layout::frame_part(frame, ev);
    if part == 0 {
        return None;
    }
    call(cd!(ODPersistentObjectClassData), crate::obj::ix::EXTERNALIZE, &[part, ev]);
    let su = crate::obj::su_of(part);
    if su == 0 {
        return None;
    }
    let s = storage::sus(su);
    s.props.iter().flat_map(|p| p.vals.iter()).find(|v| {
        v.ty.windows(4).any(|w| w == b"Text") && !v.ty.windows(5).any(|w| w == b"IText")
    }).map(|v| v.data.iter().copied().take_while(|&c| c != 0).collect())
}

/// What a drag offers: (types, RMFs, container, source name). A part's own
/// DRAGITEM and promises, else the renderings OPENDOC.DLL makes.
fn offers(frame: usize, su: usize, ev: usize) -> (Vec<u8>, Vec<u8>, Vec<u8>, Vec<u8>) {
    let mut types = b"OpenDoc part".to_vec();
    let mut rmfs = RMF_PART.to_vec();
    let add = |l: &mut Vec<u8>, x: &[u8]| {
        if !x.is_empty() && !l.split(|&c| c == b',').any(|y| y == x) {
            l.push(b',');
            l.extend_from_slice(x);
        }
    };
    let di = if su != 0 { storage::value_of(su, PROP_CONTENTS, TYPE_DRAGITEM) } else { None };
    if let Some(d) = di.filter(|d| d.len() >= 24) {
        let it = read::<DragItem>(d.as_ptr() as usize);
        for t in str_of(it.ty).split(|&c| c == b',') {
            add(&mut types, t);
        }
        add(&mut rmfs, &str_of(it.rmf));
        for (n, t, _) in storage::sus(su).promises.clone() {
            if n == PROP_CONTENTS && t.first() == Some(&b'<') {
                add(&mut rmfs, &t);
            }
        }
        return (types, rmfs, str_of(it.container), str_of(it.source));
    }
    if part_text(frame, ev).is_some() {
        add(&mut types, b"Plain Text");
        add(&mut rmfs, RMF_TEXT);
    }
    add(&mut types, b"Bitmap");
    add(&mut rmfs, RMF_BITMAP);
    add(&mut types, b"Metafile");
    add(&mut rmfs, RMF_METAFILE);
    (types, rmfs, Vec::new(), Vec::new())
}

/// Drag a frame, with the drag and drop object's content unit `su` (0:
/// none) saying what the part offers.
pub fn drag_frame_with(frame: usize, client: u32, su: usize) -> u32 {
    unsafe {
        if DRAGGING != 0 || frame == 0 || client == 0 {
            return 0;
        }
        DRAGGING = frame;
    }
    let pd = unsafe { DrgAllocDraginfo(1) };
    if pd == 0 {
        unsafe { DRAGGING = 0 };
        return 0;
    }
    let mut env = somsup::Environment { major: 0, exception_name: core::ptr::null(), params: core::ptr::null_mut(), anchor: 0 };
    let ev = &raw mut env as usize;
    end_conversation();
    let (types, rmfs, cont, src) = offers(frame, su, ev);
    if env.major != 0 {
        unsafe { somsup::somExceptionFree(&raw mut env) };
    }
    unsafe { LAST = (frame, client, su) };
    let (ty, rmf) = (z(&types), z(&rmfs));
    let hs = |s: &[u8]| if s.is_empty() { 0 } else { unsafe { DrgAddStrHandle(z(s).as_ptr()) } };
    let item = DragItem {
        hwnd: client,
        id: frame as u32,
        ty: unsafe { DrgAddStrHandle(ty.as_ptr()) },
        rmf: unsafe { DrgAddStrHandle(rmf.as_ptr()) },
        container: hs(&cont),
        // No source name: a program that wants a file asks for one (DM_RENDER).
        source: hs(&src),
        target: 0,
        cx: 0,
        cy: 0,
        control: 0,
        ops: (DO_MOVE | DO_COPY) as u16,
    };
    unsafe { DrgSetDragitem(pd, &item, core::mem::size_of::<DragItem>() as u32, 0) };
    let img = DragImage { cb: core::mem::size_of::<DragImage>() as u16, cptl: 0, image: unsafe { WinQuerySysPointer(1, 9, 0) }, cx: 0, cy: 0, fl: 0x0001, xoff: 0, yoff: 0 };
    let target = unsafe { DrgDrag(client, pd, &img, 1, 0x0002, 0) }; // VK_BUTTON2
    unsafe {
        // Dropped: the DRAGINFO is kept until the target ends the
        // conversation (its DRAGITEM is what DM_RENDER names).
        if target == 0 {
            DrgFreeDraginfo(pd);
        } else {
            KEPT = pd;
        }
        DRAGGING = 0;
    }
    let _ = DO_DEFAULT;
    target
}

// ---- Rendering for programs that are not OpenDoc's ----

/// DM_RENDER(DRAGTRANSFER: cb, hwndClient, pditem, hstrSelectedRMF,
/// hstrRenderToName, ulTargetInfo, usOperation, fsReply).
fn render(x: usize) -> usize {
    if x == 0 {
        return 0;
    }
    let to = read::<u32>(x + 4);
    let item = read::<usize>(x + 8);
    let rmf = str_of(read::<u32>(x + 12));
    let dest = str_of(read::<u32>(x + 16));
    let op = read::<u32>(x + 24) & 0xffff;
    let it: DragItem = if item != 0 { read(item) } else { DragItem::default() };
    let (frame, _client, su) = unsafe { LAST };
    let mut env = somsup::Environment { major: 0, exception_name: core::ptr::null(), params: core::ptr::null_mut(), anchor: 0 };
    let ev = &raw mut env as usize;
    let ok = !dest.is_empty() && frame != 0 && it.id as usize == frame && {
        if su != 0 && storage::promise_for(su, PROP_CONTENTS, &rmf).is_some() {
            // As IBM's MMBasePart reads them in FulfillPromise.
            let mut name = dest.clone();
            name.resize(260, 0);
            storage::put_value(su, PROP_CONTENTS, TYPE_FILETYPE, &name);
            storage::put_value(su, PROP_CONTENTS, TYPE_DRAGOP, &(op as u16).to_le_bytes());
            storage::fulfill_one(su, ev, PROP_CONTENTS, &rmf);
            storage::read_file(&z(&dest)).is_some()
        } else if rmf == RMF_TEXT {
            part_text(frame, ev).is_some_and(|t| storage::write_file(&z(&dest), &t))
        } else if rmf == RMF_BITMAP {
            render_bitmap(frame, ev, &dest)
        } else if rmf == RMF_METAFILE {
            render_metafile(frame, ev, &dest)
        } else {
            false
        }
    };
    if env.major != 0 {
        unsafe { somsup::somExceptionFree(&raw mut env) };
    }
    unsafe { DrgPostTransferMsg(to, DM_RENDERCOMPLETE, x, if ok { DMFL_RENDEROK } else { DMFL_RENDERFAIL }, 0, 0) };
    1
}

/// Draw a frame's first facet (and those inside it) into a presentation
/// space, as its window would show it.
fn draw_into(frame: usize, ev: usize, hps: u32) -> Option<usize> {
    let fc = *layout::frame(frame).facets.first()?;
    let c = layout::GetCanvas(fc, ev);
    let pc = if c != 0 { layout::canvas(c).platform } else { 0 };
    if pc == 0 {
        return None;
    }
    let old = layout::pcanvas(pc).hps;
    layout::pcanvas(pc).hps = hps;
    crate::events::draw_tree(fc, ev, hps);
    layout::pcanvas(pc).hps = old;
    Some(fc)
}

/// The frame's rectangle in its window (pels: left, bottom, right, top).
fn frame_rect(fc: usize) -> [i32; 4] {
    let r = layout::window_frame_xf(fc).rect(layout::shown_rect(fc));
    [r.left >> 16, r.bottom >> 16, r.right >> 16, r.top >> 16]
}

fn header2(cx: u32, cy: u32) -> [u8; 16] {
    let mut h = [0u8; 16];
    h[0..4].copy_from_slice(&16u32.to_le_bytes());
    h[4..8].copy_from_slice(&cx.to_le_bytes());
    h[8..12].copy_from_slice(&cy.to_le_bytes());
    h[12..14].copy_from_slice(&1u16.to_le_bytes());
    h[14..16].copy_from_slice(&24u16.to_le_bytes());
    h
}

/// A memory DC and PS with a 24-bit bitmap.
fn mem_ps(hab: u32, cx: u32, cy: u32) -> (u32, u32, u32) {
    unsafe {
        let hdc = DevOpenDC(hab, 8, b"*\0".as_ptr(), 0, core::ptr::null(), 0); // OD_MEMORY
        let hps = GpiCreatePS(hab, hdc, &[0, 0], 8 | 0x1000 | 0x4000); // PU_PELS, GPIT_MICRO, GPIA_ASSOC
        let hbm = GpiCreateBitmap(hps, header2(cx, cy).as_ptr(), 0, core::ptr::null(), core::ptr::null());
        GpiSetBitmap(hps, hbm);
        GpiErase(hps);
        (hdc, hps, hbm)
    }
}

fn free_mem((hdc, hps, hbm): (u32, u32, u32)) {
    unsafe {
        GpiSetBitmap(hps, 0);
        GpiDeleteBitmap(hbm);
        GpiDestroyPS(hps);
        DevCloseDC(hdc);
    }
}

/// DRF_BITMAP: the frame as its window shows it, an OS/2 1.x .BMP
/// (BITMAPFILEHEADER, 12-byte BITMAPINFOHEADER, 24 bits a pel).
fn render_bitmap(frame: usize, ev: usize, dest: &[u8]) -> bool {
    let w = window_of_frame(frame);
    let client = if w != 0 { win(w).client } else { 0 };
    if client == 0 {
        return false;
    }
    let hab = unsafe { WinQueryAnchorBlock(client) };
    let mut cr = [0i32; 4];
    unsafe { WinQueryWindowRect(client, &mut cr) };
    let (cw, ch) = (cr[2].max(1) as u32, cr[3].max(1) as u32);
    let whole = mem_ps(hab, cw, ch);
    let Some(fc) = draw_into(frame, ev, whole.1) else {
        free_mem(whole);
        return false;
    };
    let [l, b, r, t] = frame_rect(fc);
    let (l, b) = (l.max(0), b.max(0));
    let (cx, cy) = ((r.min(cw as i32) - l).max(1) as u32, (t.min(ch as i32) - b).max(1) as u32);
    let part = mem_ps(hab, cx, cy);
    let pts = [[0, 0], [cx as i32, cy as i32], [l, b]];
    unsafe { GpiBitBlt(part.1, whole.1, 3, pts.as_ptr(), 0xcc, 0) };
    let stride = ((cx * 3 + 3) & !3) as usize;
    let mut bits = alloc::vec![0u8; stride * cy as usize];
    let mut hdr = [0u8; 16 + 1024];
    hdr[..16].copy_from_slice(&header2(cx, cy));
    let n = unsafe { GpiQueryBitmapBits(part.1, 0, cy as i32, bits.as_mut_ptr(), hdr.as_mut_ptr()) };
    free_mem(part);
    free_mem(whole);
    if n <= 0 {
        return false;
    }
    let off = 14 + 12;
    let mut f = Vec::with_capacity(off + bits.len());
    f.extend_from_slice(b"BM");
    f.extend_from_slice(&((off + bits.len()) as u32).to_le_bytes());
    f.extend_from_slice(&[0, 0, 0, 0]);
    f.extend_from_slice(&(off as u32).to_le_bytes());
    f.extend_from_slice(&12u32.to_le_bytes());
    f.extend_from_slice(&(cx as u16).to_le_bytes());
    f.extend_from_slice(&(cy as u16).to_le_bytes());
    f.extend_from_slice(&1u16.to_le_bytes());
    f.extend_from_slice(&24u16.to_le_bytes());
    f.extend_from_slice(&bits);
    storage::write_file(&z(dest), &f)
}

/// DRF_METAFILE: the frame's drawing recorded in a metafile (.MET).
fn render_metafile(frame: usize, ev: usize, dest: &[u8]) -> bool {
    let w = window_of_frame(frame);
    let client = if w != 0 { win(w).client } else { 0 };
    let hab = unsafe { WinQueryAnchorBlock(client) };
    unsafe {
        let hdc = DevOpenDC(hab, 3, b"*\0".as_ptr(), 0, core::ptr::null(), 0); // OD_METAFILE
        let hps = GpiCreatePS(hab, hdc, &[0, 0], 8 | 0x4000);
        if hdc == 0 || hps == 0 {
            return false;
        }
        let drawn = draw_into(frame, ev, hps).is_some();
        GpiAssociate(hps, 0);
        GpiDestroyPS(hps);
        let hmf = DevCloseDC(hdc);
        drawn && hmf > 1 && GpiSaveMetaFile(hmf, z(dest).as_ptr()) != 0
    }
}
