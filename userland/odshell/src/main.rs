//! ODSHELL.EXE: a simple OpenDoc document shell on rs2's OPENDOC.DLL.
//!
//! `ODSHELL FILE [KIND [DLL CLASS [DATAFILE]]]` opens the OpenDoc document FILE (rs2's
//! container format, docs/OPENDOC.md) in a PM window: the root part's
//! frame is the window's root frame, its facet the window's root facet,
//! and the parts draw into the window's presentation space. A FILE that
//! does not exist is made: its root part is ODSHELL's own RS2TextPart,
//! holding an embedded part of KIND (another RS2TextPart if none; DLL and
//! CLASS register a part handler first, as IBM's `RxInstallParts` does;
//! with DATAFILE the embedded part is made from that file, as a dropped
//! file is: `ODSHELL C:\\MM.OD - MMODPTS MMAudioPart C:\\MMOS2\\SOUNDS\\X.WAV`).
//! Closing the window saves the document.

#![no_std]
#![no_main]
#![allow(non_snake_case, non_upper_case_globals, static_mut_refs, function_casts_as_integer, unused_variables, dead_code, unused_unsafe)]

extern crate alloc;

use alloc::boxed::Box;
use alloc::vec::Vec;

use os2::*;
use somsup::{ClassSpec, Environment};

os2::entry!(main);

unsafe extern "C" {
    #[link_name = "OPENDOC.451"]
    fn ODSessionNewClass(major: i32, minor: i32) -> usize;
    #[link_name = "OPENDOC.412"]
    fn ODPartNewClass(major: i32, minor: i32) -> usize;
    #[link_name = "OPENDOC.457"]
    fn ODShapeNewClass(major: i32, minor: i32) -> usize;
    #[link_name = "OPENDOC.487"]
    fn ODTransformNewClass(major: i32, minor: i32) -> usize;
    #[link_name = "OPENDOC.810"]
    fn StorageUnitGetValue(su: usize, ev: usize, size: usize, buf: *mut u8) -> usize;
    #[link_name = "OPENDOC.906"]
    fn ODRegisterPartHandlerClass(class: *const u8, dll: *const u8, a: u32, b: u32) -> u32;

    #[link_name = "OPENDOC.444"]
    static ODRefCntObjectClassData: [usize; 5];
    #[link_name = "OPENDOC.423"]
    static ODPersistentObjectClassData: [usize; 8];
    #[link_name = "OPENDOC.411"]
    static ODPartClassData: [usize; 69];
    #[link_name = "OPENDOC.450"]
    static ODSessionClassData: [usize; 7];
    #[link_name = "OPENDOC.264"]
    static ODBaseSessionClassData: [usize; 34];
    #[link_name = "OPENDOC.465"]
    static ODStorageSystemClassData: [usize; 7];
    #[link_name = "OPENDOC.294"]
    static ODContainerClassData: [usize; 8];
    #[link_name = "OPENDOC.303"]
    static ODDocumentClassData: [usize; 14];
    #[link_name = "OPENDOC.312"]
    static ODDraftClassData: [usize; 40];
    #[link_name = "OPENDOC.468"]
    static ODStorageUnitClassData: [usize; 50];
    #[link_name = "OPENDOC.345"]
    static ODFrameClassData: [usize; 59];
    #[link_name = "OPENDOC.327"]
    static ODFacetClassData: [usize; 52];
    #[link_name = "OPENDOC.222"]
    static ODBaseCanvasClassData: [usize; 17];
    #[link_name = "OPENDOC.426"]
    static ODPlatformCanvasClassData: [usize; 5];
    #[link_name = "OPENDOC.267"]
    static ODBaseShapeClassData: [usize; 24];
    #[link_name = "OPENDOC.273"]
    static ODBaseTransformClassData: [usize; 24];
    #[link_name = "OPENDOC.510"]
    static ODWindowStateClassData: [usize; 31];
    #[link_name = "OPENDOC.504"]
    static ODWindowClassData: [usize; 26];

    #[link_name = "PMWIN.763"]
    fn WinInitialize(opts: u32) -> u32;
    #[link_name = "PMWIN.716"]
    fn WinCreateMsgQueue(hab: u32, cmsg: i32) -> u32;
    #[link_name = "PMWIN.915"]
    fn WinGetMsg(hab: u32, qmsg: *mut [u32; 8], hwnd: u32, first: u32, last: u32) -> u32;
    #[link_name = "PMWIN.912"]
    fn WinDispatchMsg(hab: u32, qmsg: *const [u32; 8]) -> usize;
    #[link_name = "OPENDOC.298"]
    fn ODDispatchModuleNewClass(major: i32, minor: i32) -> usize;
    #[link_name = "OPENDOC.300"]
    static ODDispatcherClassData: [usize; 11];
    #[link_name = "OPENDOC.375"]
    static ODMenuBarClassData: [usize; 24];
    #[link_name = "OPENDOC.454"]
    fn ODSettingsExtensionNewClass(major: i32, minor: i32) -> usize;
    #[link_name = "OPENDOC.453"]
    static ODSettingsExtensionClassData: [usize; 25];
    #[link_name = "OPENDOC.462"]
    static ODStatusLineExtensionClassData: [usize; 4];
    #[link_name = "OPENDOC.393"]
    static ODObjectClassData: [usize; 8];
    #[link_name = "OPENDOC.219"]
    static ODArbitratorClassData: [usize; 15];
    #[link_name = "OPENDOC.498"]
    static ODUndoClassData: [usize; 12];
    #[link_name = "OPENDOC.237"]
    static ODBaseLinkClassData: [usize; 13];
    #[link_name = "OPENDOC.240"]
    static ODBaseLinkSourceClassData: [usize; 15];
    #[link_name = "OPENDOC.372"]
    static ODLinkSpecClassData: [usize; 8];
    #[link_name = "OPENDOC.291"]
    static ODClipboardClassData: [usize; 13];
    #[link_name = "PMWIN.919"]
    fn WinPostMsg(hwnd: u32, msg: u32, mp1: usize, mp2: usize) -> u32;
    #[link_name = "PMWIN.765"]
    fn WinInvalidateRect(hwnd: u32, rect: usize, children: u32) -> u32;
    #[link_name = "PMWIN.877"]
    fn WinSetWindowText(hwnd: u32, text: *const u8) -> u32;
    #[link_name = "PMGPI.592"]
    fn GpiCreateLogColorTable(hps: u32, opts: u32, fmt: i32, start: i32, n: i32, table: *const i32) -> u32;
    #[link_name = "PMGPI.517"]
    fn GpiSetColor(hps: u32, color: i32) -> u32;
    #[link_name = "PMGPI.404"]
    fn GpiMove(hps: u32, pt: *const [i32; 2]) -> u32;
    #[link_name = "PMGPI.356"]
    fn GpiBox(hps: u32, ctl: i32, pt: *const [i32; 2], h: i32, v: i32) -> i32;
    #[link_name = "PMGPI.359"]
    fn GpiCharStringAt(hps: u32, pt: *const [i32; 2], n: i32, s: *const u8) -> i32;
}

macro_rules! cd {
    ($a:ident) => {
        unsafe { (&raw const $a) as *const usize }
    };
}

fn m(cd: *const usize, i: usize, args: &[usize]) -> usize {
    somsup::call(cd, i, args)
}

static mut EV: Environment = Environment { major: 0, exception_name: core::ptr::null(), params: core::ptr::null_mut(), anchor: 0 };

fn ev() -> usize {
    unsafe { &raw mut EV as usize }
}

fn release(o: usize) {
    if o != 0 {
        m(cd!(ODRefCntObjectClassData), 2, &[o, ev()]);
    }
}

const ONE: i32 = 0x10000;
const PROP_ROOT: &[u8] = b"+//ISO 9070/ANSI::113722::US::CI LABS::OpenDoc:Property:Draft:RootPart\0";
const PROP_TEXT: &[u8] = b"rs2:TextPart:Text\0";
const PROP_COLOR: &[u8] = b"rs2:TextPart:Color\0";
const TYPE_COLOR: &[u8] = b"rs2:Type:RGB\0";
const PROP_CHILD: &[u8] = b"rs2:TextPart:EmbeddedFrame\0";
const TYPE_TEXT: &[u8] = b"rs2:Type:Text\0";
const TYPE_REF: &[u8] = b"rs2:Type:StorageUnitRef\0";
const PROP_EDITOR: &[u8] = b"+//ISO 9070/ANSI::113722::US::CI LABS::OpenDoc:Property:PreferredEditor\0";
const PROP_CONTENTS: &[u8] = b"+//ISO 9070/ANSI::113722::US::CI LABS::OpenDoc:Property:Contents\0";
const TYPE_ISOSTR: &[u8] = b"+//ISO 9070/ANSI::113722::US::CI LABS::OpenDoc:Type:ISOStr\0";
const TYPE_FILETYPE: &[u8] = b"+//ISO 9070/ANSI::113722::US::CI LABS::OS2:Type:FileType\0";
const FRAME_TYPE: &[u8] = b"+//ISO 9070/ANSI::113722::US::CI LABS::OpenDoc:Object:Frame\0";
const VIEW_FRAME: &[u8] = b"+//ISO 9070/ANSI::113722::US::CI LABS::OpenDoc:ViewType:Frame\0";
const PRES_NORMAL: &[u8] = b"rs2:Presentation:Normal\0";

#[repr(C)]
struct ByteArray {
    maximum: u32,
    length: u32,
    buffer: *mut u8,
}

fn ba(d: &[u8]) -> ByteArray {
    ByteArray { maximum: d.len() as u32, length: d.len() as u32, buffer: d.as_ptr() as *mut u8 }
}

fn su_get(su: usize, prop: &[u8], ty: &[u8]) -> Option<Vec<u8>> {
    let e = ev();
    let c = cd!(ODStorageUnitClassData);
    if m(c, 3, &[su, e, prop.as_ptr() as usize, ty.as_ptr() as usize, 0]) & 0xff == 0 {
        return None;
    }
    m(c, 7, &[su, e, prop.as_ptr() as usize, 0, ty.as_ptr() as usize, 0, 0]);
    let n = m(c, 30, &[su, e]);
    let mut b = alloc::vec![0u8; n];
    let got = unsafe { StorageUnitGetValue(su, e, n, b.as_mut_ptr()) };
    b.truncate(got);
    Some(b)
}

fn su_set(su: usize, prop: &[u8], ty: &[u8], data: &[u8]) {
    let e = ev();
    let c = cd!(ODStorageUnitClassData);
    if m(c, 3, &[su, e, prop.as_ptr() as usize, 0, 0]) & 0xff != 0 {
        m(c, 7, &[su, e, prop.as_ptr() as usize, 0, 0, 0, 0]);
        m(c, 16, &[su, e]);
    }
    m(c, 14, &[su, e, prop.as_ptr() as usize]);
    m(c, 15, &[su, e, ty.as_ptr() as usize]);
    let b = ba(data);
    m(c, 27, &[su, e, &b as *const ByteArray as usize]);
}

// ---- RS2TextPart: a part that shows a line of text in a box ----

#[unsafe(no_mangle)]
pub static mut RS2TextPartClassData: [usize; 4] = [0; 4];
#[unsafe(no_mangle)]
pub static mut RS2TextPartCClassData: [usize; 8] = [0; 8];

#[derive(Default)]
struct TextPart {
    text: Vec<u8>,
    /// The embedded frame's ID (0: none).
    child: usize,
    color: i32,
    /// Its link source (made when another part pastes a link to it).
    source: usize,
    /// The link it shows (Edit/Paste link) and the text it brought.
    link: usize,
    linked: Vec<u8>,
}

const PROP_LINK: &[u8] = b"rs2:TextPart:Link\0";
const PROP_LINK_SOURCE: &[u8] = b"rs2:TextPart:LinkSource\0";
const TYPE_ID: &[u8] = b"rs2:Type:ID\0";
const CMD_PASTE_LINK: u32 = 0x5112;

fn part_draft(this: usize, ev: usize) -> usize {
    let su = m(cd!(ODPersistentObjectClassData), 4, &[this, ev]);
    if su == 0 { 0 } else { m(cd!(ODStorageUnitClassData), 1, &[su, ev]) }
}

/// The part's text into its link source (which passes it on to the links).
fn publish(this: usize, ev: usize) {
    let ls = tp(this).source;
    if ls == 0 {
        return;
    }
    let c = unsafe { cd!(ODBaseLinkSourceClassData) };
    let mut key = 0u32;
    if m(c, 0, &[ls, ev, 0, &mut key as *mut u32 as usize]) & 0xff == 0 {
        return;
    }
    let su = m(c, 2, &[ls, ev, key as usize]);
    let t = tp(this).text.clone();
    su_set(su, PROP_TEXT, TYPE_TEXT, &t);
    m(c, 3, &[ls, ev, 0, key as usize]); // ContentUpdated
    m(c, 1, &[ls, ev, key as usize]);
}

/// ODPart::CreateLink: the part's text is the link's content.
extern "C" fn part_create_link(this: usize, ev: usize, _data: usize) -> usize {
    if tp(this).source == 0 {
        let dr = part_draft(this, ev);
        tp(this).source = m(cd!(ODDraftClassData), 27, &[dr, ev, this]); // CreateLinkSource
        publish(this, ev);
    }
    let ls = tp(this).source;
    if ls != 0 {
        unsafe { m(cd!(ODRefCntObjectClassData), 1, &[ls, ev]) }; // the caller's reference
    }
    ls
}

/// ODPart::LinkUpdated: show the link's new text.
extern "C" fn part_link_updated(this: usize, ev: usize, link: usize, _id: usize) -> usize {
    let c = unsafe { cd!(ODBaseLinkClassData) };
    let mut key = 0u32;
    if m(c, 0, &[link, ev, 0, &mut key as *mut u32 as usize]) & 0xff != 0 {
        let su = m(c, 2, &[link, ev, key as usize]);
        tp(this).linked = su_get(su, PROP_TEXT, TYPE_TEXT).unwrap_or_default();
        m(c, 1, &[link, ev, key as usize]);
    }
    redraw();
    0
}

/// Edit/Paste link: the link spec on the clipboard becomes a link whose
/// text the part shows under its own.
fn paste_link(this: usize, ev: usize) -> bool {
    let dr = part_draft(this, ev);
    unsafe {
        let clip = m(cd!(ODBaseSessionClassData), 2, &[SESSION, ev]);
        let csu = m(cd!(ODClipboardClassData), 2, &[clip, ev]);
        let sp = m(cd!(ODDraftClassData), 26, &[dr, ev, 0, 0]); // CreateLinkSpec
        m(cd!(ODLinkSpecClassData), 1, &[sp, ev, csu]); // ReadLinkSpec
        let link = if EV.major == 0 { m(cd!(ODDraftClassData), 29, &[dr, ev, 0, sp]) } else { 0 }; // AcquireLink
        somsup::free_object(sp);
        if EV.major != 0 || link == 0 {
            somsup::somExceptionFree(&raw mut EV);
            EV.major = 0;
            println!("odshell: no link to paste");
            return false;
        }
        if tp(this).link != 0 && tp(this).link != link {
            m(cd!(ODBaseLinkClassData), 4, &[tp(this).link, ev, this]); // UnregisterDependent
            release(tp(this).link);
        }
        tp(this).link = link;
        m(cd!(ODBaseLinkClassData), 3, &[link, ev, this, 0]); // RegisterDependent
        println!("odshell: link pasted");
    }
    true
}

fn redraw() {
    unsafe {
        if WINDOW != 0 {
            m(cd!(ODWindowClassData), 23, &[WINDOW, ev()]);
        }
        if FRAME_HWND != 0 {
            WinInvalidateRect(FRAME_HWND, 0, 1);
        }
    }
}

fn ccd() -> *const usize {
    unsafe { (&raw const RS2TextPartCClassData) as *const usize }
}

fn tp(this: usize) -> &'static mut TextPart {
    let slot: &mut usize = somsup::data(ccd(), this);
    if *slot == 0 {
        *slot = Box::into_raw(Box::new(TextPart::default())) as usize;
    }
    unsafe { &mut *(*slot as *mut TextPart) }
}

extern "C" fn part_init(this: usize, ev: usize, su: usize, w: usize) -> usize {
    somsup::call_parent(ccd(), cd!(ODPartClassData), 0, &[this, ev, su, w]);
    tp(this).text = b"An rs2 OpenDoc text part".to_vec();
    tp(this).color = 0xd0d0d0;
    0
}

extern "C" fn part_init_storage(this: usize, ev: usize, su: usize, w: usize) -> usize {
    somsup::call_parent(ccd(), cd!(ODPartClassData), 1, &[this, ev, su, w]);
    tp(this).color = 0xd0d0d0;
    if let Some(c) = su_get(su, PROP_COLOR, TYPE_COLOR) {
        if c.len() == 4 {
            tp(this).color = i32::from_le_bytes([c[0], c[1], c[2], c[3]]);
        }
    }
    if let Some(t) = su_get(su, PROP_TEXT, TYPE_TEXT) {
        tp(this).text = t;
    }
    if let Some(r) = su_get(su, PROP_CHILD, TYPE_REF) {
        if r.len() == 4 {
            tp(this).child = m(cd!(ODStorageUnitClassData), 37, &[su, ev, r.as_ptr() as usize]);
        }
    }
    // Its links, as they were saved: the part registers again.
    let dr = part_draft(this, ev);
    if let Some(id) = su_get(su, PROP_LINK_SOURCE, TYPE_ID).filter(|v| v.len() == 4) {
        tp(this).source = m(cd!(ODDraftClassData), 28, &[dr, ev, u32::from_le_bytes([id[0], id[1], id[2], id[3]]) as usize]);
    }
    if let Some(id) = su_get(su, PROP_LINK, TYPE_ID).filter(|v| v.len() == 4) {
        let link = m(cd!(ODDraftClassData), 29, &[dr, ev, u32::from_le_bytes([id[0], id[1], id[2], id[3]]) as usize, 0]);
        if link != 0 {
            tp(this).link = link;
            unsafe { m(cd!(ODBaseLinkClassData), 3, &[link, ev, this, 0]) };
        }
    }
    unsafe {
        if EV.major != 0 {
            somsup::somExceptionFree(&raw mut EV);
            EV.major = 0;
        }
    }
    0
}

extern "C" fn part_externalize(this: usize, ev: usize) -> usize {
    let su = m(cd!(ODPersistentObjectClassData), 4, &[this, ev]);
    if su == 0 {
        return 0;
    }
    let t = tp(this).text.clone();
    su_set(su, PROP_TEXT, TYPE_TEXT, &t);
    su_set(su, PROP_COLOR, TYPE_COLOR, &tp(this).color.to_le_bytes());
    if tp(this).child != 0 {
        let mut r = [0u8; 4];
        m(cd!(ODStorageUnitClassData), 32, &[su, ev, tp(this).child, r.as_mut_ptr() as usize]);
        su_set(su, PROP_CHILD, TYPE_REF, &r);
    }
    for (prop, o) in [(PROP_LINK, tp(this).link), (PROP_LINK_SOURCE, tp(this).source)] {
        if o != 0 {
            let id = m(cd!(ODPersistentObjectClassData), 5, &[o, ev]) as u32;
            su_set(su, prop, TYPE_ID, &id.to_le_bytes());
        }
    }
    0
}

/// A facet of one of the part's frames was added: the embedded frame gets
/// a facet inside it, 40 units in from the bottom left.
extern "C" fn part_facet_added(this: usize, ev: usize, facet: usize) -> usize {
    let child = tp(this).child;
    let frame = m(cd!(ODFacetClassData), 0, &[facet, ev]);
    if child == 0 || frame == 0 {
        return 0;
    }
    let su = m(cd!(ODPersistentObjectClassData), 4, &[this, ev]);
    let draft = m(cd!(ODStorageUnitClassData), 1, &[su, ev]);
    let cf = m(cd!(ODDraftClassData), 21, &[draft, ev, child]);
    if cf == 0 {
        return 0;
    }
    let t = somsup::new_object(unsafe { ODTransformNewClass(1, 0) });
    let off = [40 * ONE, 40 * ONE];
    m(cd!(ODBaseTransformClassData), 11, &[t, ev, off.as_ptr() as usize]);
    m(cd!(ODFacetClassData), 1, &[facet, ev, cf, 0, t, 0, 0, 0, 0]);
    release(t);
    0
}

extern "C" fn part_draw(this: usize, ev: usize, facet: usize, shape: usize) -> usize {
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
    let (l, bt, rt, tp_) = (a[0] >> 16, a[1] >> 16, (b[0] >> 16) - 1, (b[1] >> 16) - 1);
    let color = tp(this).color;
    // RGB colours.
    unsafe {
        GpiCreateLogColorTable(hps, 0, 3, 0, 0, core::ptr::null()); // LCOLF_RGB
        GpiSetColor(hps, color);
        GpiMove(hps, &[l, bt]);
        GpiBox(hps, 1, &[rt, tp_], 0, 0); // DRO_FILL
        GpiSetColor(hps, 0);
        GpiMove(hps, &[l, bt]);
        GpiBox(hps, 2, &[rt, tp_], 0, 0); // DRO_OUTLINE
        let t = &tp(this).text;
        GpiCharStringAt(hps, &[l + 6, tp_ - 18], t.len() as i32, t.as_ptr());
        if tp(this).link != 0 {
            // The linked text, in blue under a line.
            let mut lt = b"Linked: ".to_vec();
            lt.extend_from_slice(&tp(this).linked);
            GpiSetColor(hps, 0x0000c0);
            GpiCharStringAt(hps, &[l + 6, tp_ - 40], lt.len() as i32, lt.as_ptr());
        }
    }
    0
}

const WM_COMMAND: u32 = 0x20;
const WM_CHAR: u32 = 0x7a;
const CMD_SAVE: u32 = 0x5100;
const CMD_CLOSE: u32 = 0x5101;
const CMD_RUN_SCRIPT: u32 = 0x5102;
const CMD_RECORD: u32 = 0x5103;
const CMD_PLAY_SOUND: u32 = 0x5104;
const CMD_CREATE_DRAFT: u32 = 0x5105;
// IBM's OpenDoc command IDs (MMODPTS's EventMenuCommand handles these).
const CMD_CUT: u32 = 0x5001;
const CMD_COPY: u32 = 0x5003;
const CMD_PASTE: u32 = 0x5006;
const CMD_DELETE: u32 = 0x500b;
const CMD_OPEN: u32 = 0x500e;
const CMD_SETTINGS: u32 = 0x501a;
const CMD_ABOUT: u32 = 0x5200;
const CMD_HELP_INDEX: u32 = 0x5022;
const CMD_HELP_GENERAL: u32 = 0x5023;
const WM_MENUSELECT: u32 = 0x34;

/// The status line hint for a docshell menu item.
fn menu_hint(id: u32) -> &'static [u8] {
    match id {
        CMD_SAVE => b"Saves the document",
        CMD_CLOSE => b"Closes the document window",
        CMD_RECORD => b"Starts or stops recording what you do as a REXX script (C:\\RECORDED.CMD)",
        CMD_CREATE_DRAFT => b"Saves the document and starts a new draft on top of it (the earlier draft is kept, read-only)",
        CMD_PLAY_SOUND => b"Plays the embedded sound (an Apple event to ODSHELL itself)",
        CMD_RUN_SCRIPT => b"Runs C:\\ODSCRIPT.CMD (Object REXX, through OpenDoc's scripting component)",
        CMD_CUT => b"Moves the selected part's text to the clipboard",
        CMD_COPY => b"Copies the selected part's text to the clipboard",
        CMD_PASTE => b"Inserts the clipboard's text",
        CMD_PASTE_LINK => b"Shows the copied part's text here, kept up to date (an OpenDoc link)",
        CMD_DELETE => b"Clears the part's text and colour (one undoable action)",
        0x5000 => b"Undoes the last action",
        0x5002 => b"Redoes the action last undone",
        CMD_COPY_PART => b"Copies the selected part to the clipboard",
        CMD_PASTE_PART => b"Embeds the part on the clipboard",
        CMD_OPEN => b"Opens the selected part in a window of its own",
        CMD_SETTINGS => b"Shows the selected part's settings",
        0x501f => b"Shows the part in a frame",
        0x501d => b"Shows the part as a large icon",
        0x501c => b"Shows the part as a small icon",
        0x501e => b"Shows the part as a thumbnail",
        CMD_HELP_INDEX => b"Shows the help index",
        CMD_HELP_GENERAL => b"Shows general help",
        CMD_ABOUT => b"Shows ODSHELL's version",
        _ => b"",
    }
}

/// Text on the status line of the frame's window (the session's
/// "OpenDoc:Extension:StatusLine").
fn status_hint(ev: usize, frame: usize, text: &[u8]) {
    let name = b"OpenDoc:Extension:StatusLine\0";
    unsafe {
        if m(cd!(ODObjectClassData), 1, &[SESSION, ev, name.as_ptr() as usize]) & 0xff == 0 {
            return;
        }
        let ext = m(cd!(ODObjectClassData), 2, &[SESSION, ev, name.as_ptr() as usize]);
        if ext != 0 {
            let t = z(text);
            m(cd!(ODStatusLineExtensionClassData), 0, &[ext, ev, t.as_ptr() as usize, frame]);
            release(ext);
        }
    }
}

/// RS2TextPart's events: typed characters edit its text (Backspace
/// deletes), Edit/Cut empties it, a click is taken (OPENDOC.DLL has made
/// the frame active).
extern "C" fn part_handle_event(this: usize, ev: usize, event: usize, frame: usize, facet: usize, info: usize) -> usize {
    let q = unsafe { *(event as *const [u32; 8]) };
    let (msg, mp1, mp2) = (q[1], q[2], q[3]);
    match msg {
        WM_CHAR => {
            // KC_CHAR, not KC_KEYUP.
            if mp1 & 0x40 != 0 || mp1 & 0x1 == 0 {
                return 1;
            }
            let c = (mp2 & 0xff) as u8;
            let before = tp(this).text.clone();
            let t = &mut tp(this).text;
            if c == 8 {
                t.pop();
            } else if c >= 0x20 {
                t.push(c);
            }
            let after = tp(this).text.clone();
            if after != before {
                record_text(this, ev, &before, &after, b"Typing", undo::SINGLE);
            }
        }
        WM_COMMAND if mp1 & 0xffff == CMD_DELETE => {
            // Clear: the text and the colour, one undoable transaction of
            // two actions (kODBeginAction, kODEndAction).
            let before = tp(this).text.clone();
            let c0 = tp(this).color;
            tp(this).text.clear();
            record_text(this, ev, &before, &[], b"Clear", undo::BEGIN);
            tp(this).color = 0xffffff;
            record_color(this, ev, c0, 0xffffff, b"Clear", undo::END);
        }
        WM_COMMAND if matches!(mp1 & 0xffff, CMD_CUT | CMD_COPY) => {
            // The text to PM's clipboard (through the OpenDoc clipboard).
            let t = tp(this).text.clone();
            unsafe {
                let clip = m(cd!(ODBaseSessionClassData), 2, &[SESSION, ev]);
                m(cd!(ODClipboardClassData), 1, &[clip, ev]);
                let su = m(cd!(ODClipboardClassData), 2, &[clip, ev]);
                su_set(su, PROP_CONTENTS, TYPE_CLIP_TEXT, &t);
                // A link spec, so the text can be pasted as a link.
                if mp1 & 0xffff == CMD_COPY {
                    let sp = m(cd!(ODDraftClassData), 26, &[part_draft(this, ev), ev, this, 0]);
                    if sp != 0 {
                        m(cd!(ODLinkSpecClassData), 0, &[sp, ev, su]); // WriteLinkSpec
                        somsup::free_object(sp);
                    }
                }
                m(cd!(ODClipboardClassData), 7, &[clip, ev]);
            }
            if mp1 & 0xffff == CMD_CUT {
                let before = tp(this).text.clone();
                tp(this).text.clear();
                record_text(this, ev, &before, &[], b"Cut", undo::SINGLE);
            }
        }
        WM_COMMAND if mp1 & 0xffff == CMD_PASTE_LINK => {
            if !paste_link(this, ev) {
                return 0;
            }
        }
        WM_COMMAND if mp1 & 0xffff == CMD_PASTE => {
            let got = unsafe {
                let clip = m(cd!(ODBaseSessionClassData), 2, &[SESSION, ev]);
                let su = m(cd!(ODClipboardClassData), 2, &[clip, ev]);
                su_get(su, PROP_CONTENTS, TYPE_CLIP_TEXT)
            };
            match got {
                Some(t) => {
                    let before = tp(this).text.clone();
                    tp(this).text.extend(t.iter().copied().take_while(|&b| b != 0));
                    let after = tp(this).text.clone();
                    record_text(this, ev, &before, &after, b"Paste", undo::SINGLE);
                }
                None => return 0,
            }
        }
        0x71 | 0x72 | 0x74 | 0x75 => return 1,
        WM_MENUSELECT => {
            // The item's hint on the status line (the session's status
            // line extension), as IBM's parts show theirs.
            status_hint(ev, frame, menu_hint(mp1 & 0xffff));
            return 0;
        }
        _ => return 0,
    }
    publish(this, ev);
    if frame != 0 {
        m(cd!(ODFrameClassData), 50, &[frame, ev, 0, 0]); // Invalidate
    }
    1
}

// ---- Undo: RS2TextPart's actions in the session's history ----

mod undo {
    pub const SINGLE: usize = 0;
    pub const BEGIN: usize = 1;
    pub const END: usize = 2;
}

/// An ODIText (format, then OpenDoc's ODTradITextData: script and
/// language codes before the characters).
#[repr(C)]
struct IText {
    format: u32,
    text: ByteArray,
    _data: Vec<u8>,
}

fn itext(s: &[u8]) -> Box<IText> {
    let mut d = alloc::vec![0u8; 4];
    d.extend_from_slice(s);
    let mut t = Box::new(IText { format: 0, text: ByteArray { maximum: 0, length: 0, buffer: core::ptr::null_mut() }, _data: d });
    t.text = ByteArray { maximum: t._data.len() as u32, length: t._data.len() as u32, buffer: t._data.as_mut_ptr() };
    t
}

fn session_undo(ev: usize) -> usize {
    unsafe { m(cd!(ODBaseSessionClassData), 18, &[SESSION, ev]) }
}

/// An action: kind 0 text (before, after), kind 1 colour.
fn record(this: usize, ev: usize, data: &[u8], label: &[u8], ty: usize) {
    let u = session_undo(ev);
    if u == 0 {
        return;
    }
    let mut ul = b"".to_vec();
    ul.extend_from_slice(label);
    let (un, re) = (itext(&ul), itext(&ul));
    let b = ba(data);
    m(cd!(ODUndoClassData), 0, &[u, ev, this, &b as *const ByteArray as usize, ty,
        &*un as *const IText as usize, &*re as *const IText as usize]);
}

fn record_text(this: usize, ev: usize, before: &[u8], after: &[u8], label: &[u8], ty: usize) {
    let mut d = alloc::vec![0u8];
    d.extend_from_slice(&(before.len() as u32).to_le_bytes());
    d.extend_from_slice(before);
    d.extend_from_slice(after);
    record(this, ev, &d, label, ty);
}

fn record_color(this: usize, ev: usize, before: i32, after: i32, label: &[u8], ty: usize) {
    let mut d = alloc::vec![1u8];
    d.extend_from_slice(&before.to_le_bytes());
    d.extend_from_slice(&after.to_le_bytes());
    record(this, ev, &d, label, ty);
}

/// UndoAction/RedoAction: put the state before (or after) back.
fn apply_action(this: usize, data: usize, redo: bool) {
    if data == 0 {
        return;
    }
    let b = unsafe { &*(data as *const ByteArray) };
    if b.buffer.is_null() || b.length < 1 {
        return;
    }
    let d = unsafe { core::slice::from_raw_parts(b.buffer, b.length as usize) };
    match d[0] {
        0 if d.len() >= 5 => {
            let n = u32::from_le_bytes([d[1], d[2], d[3], d[4]]) as usize;
            let (before, after) = (&d[5..5 + n.min(d.len() - 5)], d.get(5 + n..).unwrap_or(&[]));
            tp(this).text = if redo { after.to_vec() } else { before.to_vec() };
        }
        1 if d.len() >= 9 => {
            let before = i32::from_le_bytes([d[1], d[2], d[3], d[4]]);
            let after = i32::from_le_bytes([d[5], d[6], d[7], d[8]]);
            tp(this).color = if redo { after } else { before };
        }
        _ => {}
    }
    publish(this, ev());
    redraw();
}

extern "C" fn part_undo(this: usize, ev: usize, data: usize) -> usize {
    apply_action(this, data, false);
    0
}

extern "C" fn part_redo(this: usize, ev: usize, data: usize) -> usize {
    apply_action(this, data, true);
    0
}

static mut DRAFT: usize = 0;
static mut DOC: usize = 0;
static mut TITLE_FILE: Vec<u8> = Vec::new();
static mut SESSION: usize = 0;
static mut FRAME_HWND: u32 = 0;
static mut WINDOW: usize = 0;
const CMD_COPY_PART: u32 = 0x5110;
const CMD_PASTE_PART: u32 = 0x5111;
const TYPE_CLIP_TEXT: &[u8] = b"rs2:Type:Text\0";

fn menu_frame(ev: usize) -> usize {
    unsafe {
        let arb = m(cd!(ODBaseSessionClassData), 0, &[SESSION, ev]);
        let menu = m(cd!(ODBaseSessionClassData), 30, &[SESSION, ev, b"Menu\0".as_ptr() as usize]);
        m(cd!(ODArbitratorClassData), 6, &[arb, ev, menu])
    }
}

/// Edit/Copy part: the active part's unit (and what it refers to) cloned
/// into the clipboard, which goes onto PM's clipboard.
fn copy_part(ev: usize) {
    let frame = menu_frame(ev);
    if frame == 0 {
        return;
    }
    unsafe {
        let part = m(cd!(ODFrameClassData), 18, &[frame, ev]);
        m(cd!(ODPersistentObjectClassData), 3, &[part, ev]); // Externalize first
        let psu = m(cd!(ODPersistentObjectClassData), 4, &[part, ev]);
        let clip = m(cd!(ODBaseSessionClassData), 2, &[SESSION, ev]);
        m(cd!(ODClipboardClassData), 1, &[clip, ev]);
        let csu = m(cd!(ODClipboardClassData), 2, &[clip, ev]);
        m(cd!(ODStorageUnitClassData), 17, &[psu, ev, 0, csu, 0]); // CloneInto
        m(cd!(ODClipboardClassData), 7, &[clip, ev]);
        release(part);
    }
    release(frame);
}

static mut PASTED: i32 = 0;

/// Edit/Paste part: a part on the clipboard cloned into the document and
/// embedded in the root part's frame.
fn paste_part(ev: usize) {
    unsafe {
        let clip = m(cd!(ODBaseSessionClassData), 2, &[SESSION, ev]);
        let csu = m(cd!(ODClipboardClassData), 2, &[clip, ev]);
        if su_get(csu, PROP_EDITOR, TYPE_ISOSTR).is_none() {
            return;
        }
        let su = m(cd!(ODDraftClassData), 6, &[DRAFT, ev]);
        m(cd!(ODStorageUnitClassData), 17, &[csu, ev, 0, su, 0]); // CloneInto
        let id = m(cd!(ODStorageUnitClassData), 11, &[su, ev]);
        release(su);
        let part = m(cd!(ODDraftClassData), 24, &[DRAFT, ev, id]);
        if part == 0 {
            return;
        }
        let rf = m(cd!(ODWindowClassData), 1, &[WINDOW, ev]);
        let shp = somsup::new_object(ODShapeNewClass(1, 0));
        let r = [0, 100 * ONE, 160 * ONE, 0];
        m(cd!(ODBaseShapeClassData), 3, &[shp, ev, r.as_ptr() as usize]);
        let view = m(cd!(ODBaseSessionClassData), 30, &[SESSION, ev, VIEW_FRAME.as_ptr() as usize]);
        let pres = m(cd!(ODBaseSessionClassData), 30, &[SESSION, ev, PRES_NORMAL.as_ptr() as usize]);
        let cf = m(cd!(ODDraftClassData), 20, &[DRAFT, ev, FRAME_TYPE.as_ptr() as usize, rf, shp, 0, part, view, pres, 0, 0]);
        release(shp);
        let rfc = m(cd!(ODWindowClassData), 2, &[WINDOW, ev]);
        let t = somsup::new_object(ODTransformNewClass(1, 0));
        PASTED += 1;
        let off = [(300 + 12 * (PASTED - 1)) * ONE, (60 + 12 * (PASTED - 1)) * ONE];
        m(cd!(ODBaseTransformClassData), 11, &[t, ev, off.as_ptr() as usize]);
        m(cd!(ODFacetClassData), 1, &[rfc, ev, cf, 0, t, 0, 0, 0, 0]);
        release(t);
        release(cf);
        release(part);
        release(rf);
        m(cd!(ODWindowClassData), 23, &[WINDOW, ev]); // Update
    }
}

/// The window title: the file and, once there is more than one, the draft.
fn set_title() {
    let e = ev();
    let n = m(cd!(ODDraftClassData), 1, &[unsafe { DRAFT }, e]);
    let mut title = Vec::from(&b"OpenDoc - "[..]);
    title.extend_from_slice(unsafe { &(*(&raw const TITLE_FILE)) });
    if n > 1 {
        title.extend_from_slice(alloc::format!(" (draft {})", n).as_bytes());
    }
    title.push(0);
    unsafe { WinSetWindowText(FRAME_HWND, title.as_ptr()) };
}

/// Document/Create draft: the open draft is saved and kept as it is
/// (read-only from now on), and the parts go on in a new draft above it.
fn create_draft(ev: usize) {
    unsafe {
        m(cd!(ODDraftClassData), 4, &[DRAFT, ev]); // Externalize
        let d = m(cd!(ODDocumentClassData), 8, &[DOC, ev, DRAFT, 0]);
        if EV.major != 0 || d == 0 {
            somsup::somExceptionFree(&raw mut EV);
            EV.major = 0;
            println!("odshell: CreateDraft failed");
            return;
        }
        m(cd!(ODDraftClassData), 4, &[d, ev]);
        release(DRAFT);
        DRAFT = d;
        println!("odshell: draft {} created", m(cd!(ODDraftClassData), 1, &[d, ev]));
    }
    set_title();
}

/// The shell's dispatch module: the Document menu's commands that the
/// active part did not take.
extern "C" fn shell_dispatch(this: usize, ev: usize, event: usize, info: usize) -> usize {
    let q = unsafe { *(event as *const [u32; 8]) };
    if q[1] != WM_COMMAND {
        return 0;
    }
    match q[2] & 0xffff {
        CMD_SAVE => {
            m(cd!(ODDraftClassData), 4, &[unsafe { DRAFT }, ev]);
            println!("odshell: saved");
            1
        }
        CMD_CREATE_DRAFT => {
            create_draft(ev);
            1
        }
        CMD_CLOSE => {
            unsafe { WinPostMsg(FRAME_HWND, 0x29, 0, 0) }; // WM_CLOSE
            1
        }
        CMD_ABOUT => 1,
        CMD_RUN_SCRIPT => {
            script::run_script(menu_frame(ev));
            1
        }
        CMD_RECORD => {
            script::toggle_recording(menu_frame(ev));
            1
        }
        CMD_PLAY_SOUND => {
            script::play_sound();
            1
        }
        CMD_COPY_PART => {
            copy_part(ev);
            1
        }
        CMD_PASTE_PART => {
            paste_part(ev);
            1
        }
        CMD_SETTINGS => {
            show_settings(ev);
            1
        }
        _ => 0,
    }
}

#[unsafe(no_mangle)]
pub static mut RS2ShellModuleClassData: [usize; 4] = [0; 4];
#[unsafe(no_mangle)]
pub static mut RS2ShellModuleCClassData: [usize; 8] = [0; 8];

fn shell_module() -> usize {
    unsafe { ODDispatchModuleNewClass(1, 0) };
    let cls = somsup::build_class(&ClassSpec {
        name: "RS2ShellModule",
        parents: &["ODDispatchModule"],
        meta: None,
        major: 1,
        minor: 0,
        data: 0,
        align: 0,
        methods: &[],
        overrides: &[("ODDispatchModule::Dispatch", t_module as usize)],
        cd: unsafe { (&raw mut RS2ShellModuleClassData) as *mut usize },
        ccd: unsafe { (&raw mut RS2ShellModuleCClassData) as *mut usize },
    });
    somsup::new_object(cls)
}

/// The docshell's menus, the base menu bar every part's starts from:
/// Document (the shell's), Edit (0x0e) and Selected (0x11) with IBM's
/// OpenDoc menu and command IDs, which IBM's parts edit and handle, and
/// Help; and the base popup menu (button 2).
fn base_menu_bar(ws: usize) {
    let e = ev();
    let c = cd!(ODMenuBarClassData);
    let mb = m(cd!(ODWindowStateClassData), 18, &[ws, e, 0]);
    let item = |mb: usize, menu: usize, id: u32, text: &[u8], disabled: bool| {
        let style = if text.len() <= 1 { 4 } else { 1 };
        let mi = [0xffffu16, style, if disabled { 0x4000 } else { 0 }, id as u16, 0, 0, 0, 0];
        m(c, 14, &[mb, e, menu, id as usize, mi.as_ptr() as usize]);
        m(c, 7, &[mb, e, menu, id as usize, text.as_ptr() as usize]);
    };
    m(c, 2, &[mb, e, 0x0c, b"~Document\0".as_ptr() as usize, 0]);
    item(mb, 0x0c, CMD_SAVE, b"~Save\0", false);
    item(mb, 0x0c, CMD_CREATE_DRAFT, b"Create ~draft\0", false);
    item(mb, 0x0c, CMD_RUN_SCRIPT, b"~Run script\0", false);
    item(mb, 0x0c, CMD_RECORD, b"Rec~ord script\0", false);
    item(mb, 0x0c, CMD_PLAY_SOUND, b"~Play sound\0", false);
    item(mb, 0x0c, CMD_CLOSE, b"~Close\0", false);
    m(c, 2, &[mb, e, 0x0e, b"~Edit\0".as_ptr() as usize, 0]);
    item(mb, 0x0e, 0x5000, b"~Undo\0", true);
    item(mb, 0x0e, 0x5002, b"~Redo\0", true);
    item(mb, 0x0e, CMD_CUT, b"Cu~t\0", false);
    item(mb, 0x0e, CMD_COPY, b"~Copy\0", false);
    item(mb, 0x0e, CMD_PASTE, b"~Paste\0", false);
    item(mb, 0x0e, CMD_PASTE_LINK, b"Paste ~link\0", false);
    item(mb, 0x0e, CMD_DELETE, b"~Delete\0", false);
    item(mb, 0x0e, CMD_COPY_PART, b"Copy p~art\0", false);
    item(mb, 0x0e, CMD_PASTE_PART, b"Paste pa~rt\0", false);
    m(c, 2, &[mb, e, 0x11, b"~Selected\0".as_ptr() as usize, 0]);
    item(mb, 0x11, CMD_OPEN, b"~Open\0", false);
    item(mb, 0x11, CMD_SETTINGS, b"Se~ttings\0", false);
    item(mb, 0x11, 0x5021, b"\0", false);
    item(mb, 0x11, 0x501f, b"View as ~frame\0", false);
    item(mb, 0x11, 0x501d, b"View as ~large icon\0", false);
    item(mb, 0x11, 0x501c, b"View as ~small icon\0", false);
    item(mb, 0x11, 0x501e, b"View as t~humbnail\0", false);
    // Help (IBM's menu 0x12): the index and general help are the
    // active part's (IBM's parts enable them and show their library).
    m(c, 2, &[mb, e, 0x12, b"~Help\0".as_ptr() as usize, 0]);
    item(mb, 0x12, CMD_HELP_INDEX, b"Help ~index\0", true);
    item(mb, 0x12, CMD_HELP_GENERAL, b"~General help\0", true);
    item(mb, 0x12, 0x5201, b"\0", false);
    item(mb, 0x12, CMD_ABOUT, b"~About ODSHELL\0", false);
    m(cd!(ODWindowStateClassData), 15, &[ws, e, mb]);
    // The popup: items at its top level.
    let pop = m(cd!(ODWindowStateClassData), 18, &[ws, e, 0]);
    for (id, t) in [(CMD_OPEN, &b"~Open\0"[..]), (CMD_SETTINGS, b"Se~ttings\0"), (CMD_CUT, b"Cu~t\0"), (CMD_COPY, b"~Copy\0"), (CMD_PASTE, b"~Paste\0")] {
        item(pop, 0, id, t, false);
    }
    m(cd!(ODWindowStateClassData), 27, &[ws, e, pop]);
}

/// The settings notebook of the part with the menu focus: its own
/// settings extension, else a plain ODSettingsExtension.
fn show_settings(ev: usize) {
    unsafe {
        let arb = m(cd!(ODBaseSessionClassData), 0, &[SESSION, ev]);
        let menu = m(cd!(ODBaseSessionClassData), 30, &[SESSION, ev, b"Menu\0".as_ptr() as usize]);
        let frame = m(cd!(ODArbitratorClassData), 6, &[arb, ev, menu]);
        if frame == 0 {
            return;
        }
        let part = m(cd!(ODFrameClassData), 18, &[frame, ev]);
        let name = b"OpenDoc Extension Info Settings\0";
        let mut ext = if m(cd!(ODObjectClassData), 1, &[part, ev, name.as_ptr() as usize]) & 0xff != 0 {
            m(cd!(ODObjectClassData), 2, &[part, ev, name.as_ptr() as usize])
        } else {
            0
        };
        if ext == 0 {
            ext = somsup::new_object(ODSettingsExtensionNewClass(1, 0));
            m(cd!(ODSettingsExtensionClassData), 17, &[ext, ev, part]);
        }
        m(cd!(ODSettingsExtensionClassData), 23, &[ext, ev, frame]);
        release(ext);
        release(part);
        release(frame);
    }
}

extern "C" fn part_uninit(this: usize) -> usize {
    let slot: &mut usize = somsup::data(ccd(), this);
    if *slot != 0 {
        drop(unsafe { Box::from_raw(*slot as *mut TextPart) });
        *slot = 0;
    }
    somsup::call_parent(ccd(), somsup::so(), somsup::om::SOM_UNINIT, &[this]);
    0
}

somsup::methods! {
    t_init => part_init, 4;
    t_init_storage => part_init_storage, 4;
    t_externalize => part_externalize, 2;
    t_facet_added => part_facet_added, 3;
    t_draw => part_draw, 4;
    t_handle => part_handle_event, 6;
    t_module => shell_dispatch, 4;
    t_uninit => part_uninit, 1;
    t_undo => part_undo, 3;
    t_redo => part_redo, 3;
    t_create_link => part_create_link, 3;
    t_link_updated => part_link_updated, 4;
}

fn text_part_class() -> usize {
    unsafe { ODPartNewClass(1, 0) };
    somsup::build_class(&ClassSpec {
        name: "RS2TextPart",
        parents: &["ODPart"],
        meta: None,
        major: 1,
        minor: 0,
        data: 4,
        align: 4,
        methods: &[],
        overrides: &[
            ("ODPart::InitPart", t_init as usize),
            ("ODPart::InitPartFromStorage", t_init_storage as usize),
            ("ODPersistentObject::Externalize", t_externalize as usize),
            ("ODPart::FacetAdded", t_facet_added as usize),
            ("ODPart::Draw", t_draw as usize),
            ("ODPart::HandleEvent", t_handle as usize),
            ("ODPart::UndoAction", t_undo as usize),
            ("ODPart::RedoAction", t_redo as usize),
            ("ODPart::CreateLink", t_create_link as usize),
            ("ODPart::LinkUpdated", t_link_updated as usize),
            ("SOMObject::somUninit", t_uninit as usize),
        ],
        cd: unsafe { (&raw mut RS2TextPartClassData) as *mut usize },
        ccd: unsafe { (&raw mut RS2TextPartCClassData) as *mut usize },
    })
}

fn words(a: &[u8]) -> Vec<Vec<u8>> {
    a.split(|&b| b == b' ').filter(|w| !w.is_empty()).map(|w| w.to_vec()).collect()
}

fn z(s: &[u8]) -> Vec<u8> {
    let mut v = s.to_vec();
    v.push(0);
    v
}

fn main(st: &Startup) -> u32 {
    let args = words(st.args());
    let file = z(args.first().map_or(&b"C:\\ODSHELL.OD"[..], |v| &v[..]));
    let kind = args.get(1).map(|k| z(k));
    if let (Some(dll), Some(cls)) = (args.get(2), args.get(3)) {
        let (d, c) = (z(dll), z(cls));
        unsafe { ODRegisterPartHandlerClass(c.as_ptr(), d.as_ptr(), 1, 0) };
    }
    let hab = unsafe { WinInitialize(0) };
    let _hmq = unsafe { WinCreateMsgQueue(hab, 0) };
    let e = ev();
    let session = somsup::new_object(unsafe { ODSessionNewClass(1, 0) });
    m(cd!(ODSessionClassData), 0, &[session, e]);
    m(cd!(ODSessionClassData), 2, &[session, e, hab as usize]);
    // Apple events: from scripts and from other processes
    script::install();
    text_part_class();
    let ws = m(cd!(ODBaseSessionClassData), 13, &[session, e]);
    base_menu_bar(ws);
    let disp = m(cd!(ODBaseSessionClassData), 6, &[session, e]);
    m(cd!(ODDispatcherClassData), 1, &[disp, e, WM_COMMAND as usize, shell_module()]);

    let sys = m(cd!(ODBaseSessionClassData), 14, &[session, e]);
    let id = ba(&file);
    let ty = b"rs2:Container\0";
    let mut cont = m(cd!(ODStorageSystemClassData), 1, &[sys, e, ty.as_ptr() as usize, &id as *const ByteArray as usize]);
    let new = cont == 0;
    unsafe {
        if EV.major != 0 {
            somsup::somExceptionFree(&raw mut EV);
            EV.major = 0;
        }
    }
    if new {
        cont = m(cd!(ODStorageSystemClassData), 2, &[sys, e, ty.as_ptr() as usize, &id as *const ByteArray as usize]);
    }
    let doc = m(cd!(ODContainerClassData), 4, &[cont, e, 1]);
    // The newest draft, which is the one that can be changed.
    let draft = m(cd!(ODDocumentClassData), 5, &[doc, e, 4, 0, 0, 10, 0]);
    unsafe { DOC = doc };
    let view = m(cd!(ODBaseSessionClassData), 30, &[session, e, VIEW_FRAME.as_ptr() as usize]);
    let pres = m(cd!(ODBaseSessionClassData), 30, &[session, e, PRES_NORMAL.as_ptr() as usize]);
    unsafe { DRAFT = draft };
    unsafe { SESSION = session };
    let root;
    if new {
        root = m(cd!(ODDraftClassData), 23, &[draft, e, 0, b"RS2TextPart\0".as_ptr() as usize]);
        let props = m(cd!(ODDraftClassData), 2, &[draft, e]);
        let rid = m(cd!(ODPersistentObjectClassData), 5, &[root, e]);
        let mut r = [0u8; 4];
        m(cd!(ODStorageUnitClassData), 32, &[props, e, rid, r.as_mut_ptr() as usize]);
        su_set(props, PROP_ROOT, TYPE_REF, &r);
        release(props);
    } else {
        let props = m(cd!(ODDraftClassData), 2, &[draft, e]);
        let r = su_get(props, PROP_ROOT, TYPE_REF).unwrap_or_default();
        let rid = if r.len() == 4 { m(cd!(ODStorageUnitClassData), 37, &[props, e, r.as_ptr() as usize]) } else { 0 };
        release(props);
        root = m(cd!(ODDraftClassData), 24, &[draft, e, rid]);
    }
    if root == 0 {
        println!("odshell: no root part");
        return 1;
    }

    // The window: its root frame shows the root part.
    let hwnd = m(cd!(ODSessionClassData), 3, &[session, e, 0x783f]);
    // RegisterWindow takes 13 words (more than somsup::call passes).
    let reg: extern "C" fn(usize, usize, usize, usize, usize, usize, usize, usize, usize, usize, usize, usize, usize) -> usize =
        unsafe { core::mem::transmute(ODWindowStateClassData[1]) };
    let win = reg(ws, e, hwnd, FRAME_TYPE.as_ptr() as usize, 1, 1, 0, 1, 1, root, view, pres, 0);
    let rf = m(cd!(ODWindowClassData), 1, &[win, e]);
    unsafe { WINDOW = win };
    if new {
        // An embedded part in a frame of its own inside the root frame.
        let child = match (args.get(3), args.get(4)) {
            // A part made from a file: its storage unit names its editor
            // and holds the file name as OS/2 OpenDoc's file contents
            // (Contents, FileType), the way a dropped file becomes a part;
            // the part reads it in InitPartFromStorage.
            (Some(class), Some(file)) => {
                let su = m(cd!(ODDraftClassData), 6, &[draft, e]);
                su_set(su, PROP_EDITOR, TYPE_ISOSTR, &z(class));
                su_set(su, PROP_CONTENTS, TYPE_FILETYPE, &z(file));
                let id = m(cd!(ODStorageUnitClassData), 11, &[su, e]);
                release(su);
                m(cd!(ODDraftClassData), 24, &[draft, e, id])
            }
            _ => m(cd!(ODDraftClassData), 23, &[draft, e, kind.as_ref().map_or(0, |k| k.as_ptr() as usize),
                if kind.is_some() { 0 } else { b"RS2TextPart\0".as_ptr() as usize }]),
        };
        if child != 0 {
            if somsup::is_a(child, unsafe { RS2TextPartClassData[0] }) {
                tp(child).text = b"An embedded part".to_vec();
                tp(child).color = 0xffff90;
            }
            let shp = somsup::new_object(unsafe { ODShapeNewClass(1, 0) });
            let r = [0, 140 * ONE, 260 * ONE, 0];
            m(cd!(ODBaseShapeClassData), 3, &[shp, e, r.as_ptr() as usize]);
            let cf = m(cd!(ODDraftClassData), 20, &[draft, e, FRAME_TYPE.as_ptr() as usize, rf, shp, 0, child, view, pres, 0, 0]);
            tp(root).child = m(cd!(ODPersistentObjectClassData), 5, &[cf, e]);
            release(shp);
            release(cf);
            release(child);
        }
    }
    unsafe { TITLE_FILE = file[..file.len() - 1].to_vec() };
    unsafe { FRAME_HWND = hwnd as u32 };
    set_title();
    m(cd!(ODWindowClassData), 6, &[win, e]); // Open: the root facet
    m(cd!(ODWindowClassData), 9, &[win, e]); // Show
    m(cd!(ODWindowClassData), 22, &[win, e]); // Select
    m(cd!(ODWindowClassData), 23, &[win, e]); // Update: draw it all

    let mut q = [0u32; 8];
    while unsafe { WinGetMsg(hab, &mut q, 0, 0, 0) } != 0 {
        unsafe { WinDispatchMsg(hab, &q) };
    }
    m(cd!(ODDraftClassData), 4, &[unsafe { DRAFT }, e]); // save
    release(rf);
    release(root);
    0
}

// Scripting the document from REXX (OREXXSC): Document/Run script.
mod script;
