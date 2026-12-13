//! HELPMGR.DLL: the Information Presentation Facility's help manager.
//!
//! A help instance (WinCreateHelpInstance) is an object window holding
//! the help libraries (`.HLP`, found along HELP), the application's help
//! table and its settings; applications send it HM_ messages, and
//! WinAssociateHelpInstance ties it to their frames (WM_SETHELPINFO). F1
//! reaches it through the help hook (HK_HELP), which PMWIN calls when
//! WM_HELP gets to a frame: the hook finds the help instance of the active
//! window and looks up the panel in the help table, as IBM's HelpProcessor
//! does. Panels show in a help window (window.rs) laid out by `crates/ipf`.
//!
//! VIEW.EXE uses the same window for books (`Rs2ViewBook`).

#![no_std]
#![no_main]
#![allow(non_snake_case)]

extern crate alloc;
extern crate os2;

mod ddf;
mod exports;
mod help16;
mod library;
mod paths;
mod pm;
mod print;
mod render;
mod services;
mod stack;
mod viewapi;
mod window;

use alloc::boxed::Box;
use alloc::vec::Vec;
use library::Library;
use pm::*;

pub const HMERR_NO_FRAME_WND_IN_CHAIN: u32 = 0x1001;
pub const HMERR_INVALID_ASSOC_APP_WND: u32 = 0x1002;
pub const HMERR_INVALID_ASSOC_HELP_INST: u32 = 0x1003;
pub const HMERR_INVALID_DESTROY_HELP_INST: u32 = 0x1004;
pub const HMERR_NO_HELP_INST_IN_CHAIN: u32 = 0x1005;
pub const HMERR_INVALID_HELP_INSTANCE_HDL: u32 = 0x1006;
pub const HMERR_INVALID_QUERY_APP_WND: u32 = 0x1007;
pub const HMERR_HELP_INST_CALLED_INVALID: u32 = 0x1008;
pub const HMERR_HELPTABLE_UNDEFINE: u32 = 0x1009;
pub const HMERR_HELP_INSTANCE_UNDEFINE: u32 = 0x100a;
pub const HMERR_HELPITEM_NOT_FOUND: u32 = 0x100b;
pub const HMERR_INVALID_HELPSUBITEM_SIZE: u32 = 0x100c;
pub const HMERR_HELPSUBITEM_NOT_FOUND: u32 = 0x100d;
pub const HMERR_INDEX_NOT_FOUND: u32 = 0x2001;
pub const HMERR_CONTENT_NOT_FOUND: u32 = 0x2002;
pub const HMERR_OPEN_LIB_FILE: u32 = 0x2003;
pub const HMERR_READ_LIB_FILE: u32 = 0x2004;
pub const HMERR_LOAD_DLL_BAD_FORMAT: u32 = 0x2005;
pub const HMERR_PANEL_NOT_FOUND: u32 = 0x2010;
pub const HMERR_DATABASE_NOT_OPEN: u32 = 0x2011;
pub const HMERR_LOAD_DLL: u32 = 0x2013;
/// HM_ERROR when HM_QUERY_DDF_DATA did not return a DDF (IBM's
/// PnlGethDDF; not in the Toolkit).
pub const HMERR_DDF_INVALID: u32 = 0x2014;

pub const HM_DISMISS_WINDOW: u32 = 0x221;
pub const HM_DISPLAY_HELP: u32 = 0x222;
pub const HM_EXT_HELP: u32 = 0x223;
pub const HM_SET_ACTIVE_WINDOW: u32 = 0x224;
pub const HM_LOAD_HELP_TABLE: u32 = 0x225;
pub const HM_CREATE_HELP_TABLE: u32 = 0x226;
pub const HM_SET_HELP_WINDOW_TITLE: u32 = 0x227;
pub const HM_SET_SHOW_PANEL_ID: u32 = 0x228;
pub const HM_REPLACE_HELP_FOR_HELP: u32 = 0x229;
pub const HM_HELP_INDEX: u32 = 0x22a;
pub const HM_HELP_CONTENTS: u32 = 0x22b;
pub const HM_KEYS_HELP: u32 = 0x22c;
pub const HM_SET_HELP_LIBRARY_NAME: u32 = 0x22d;
pub const HM_ERROR: u32 = 0x22e;
pub const HM_HELPSUBITEM_NOT_FOUND: u32 = 0x22f;
pub const HM_QUERY_KEYS_HELP: u32 = 0x230;
pub const HM_EXT_HELP_UNDEFINED: u32 = 0x232;
pub const HM_SET_OBJCOM_WINDOW: u32 = 0x238;
pub const HM_QUERY_DDF_DATA: u32 = 0x23a;
pub const HM_INVALIDATE_DDF_DATA: u32 = 0x23b;
pub const HM_QUERY: u32 = 0x23c;
/// IBM's private messages to an instance (VIEWDOC).
const HM_SHOW_TOC: u32 = 0x235;
const HM_RAISE: u32 = 0x236;
const HM_SET_OWNER: u32 = 0x1000;
pub const HM_BOOK_CLOSED: u32 = 0x1003;
pub const HM_INFORM: u32 = 0x234;
pub const HM_NOTIFY: u32 = 0x242;
pub const HM_RESOURCEID: u32 = 0;
pub const HM_PANELNAME: u32 = 1;

pub const OPEN_PAGE: u32 = 2;
pub const OPEN_TOC: u32 = 4;
pub const OPEN_INDEX: u32 = 5;
pub const HELP_REQUESTED: u32 = 9;

const WM_QUERYHELPINFO: u32 = 0x005b;
const WM_SETHELPINFO: u32 = 0x005c;
const WM_QUERYFRAMEINFO: u32 = 0x0050;
const HK_HELP: i32 = 5;
const HMQ_CURRENT: u32 = 1;
const HLPM_MENU: u16 = 0xfffd;
const FID_SYSMENU: u16 = 0x8007;
const FID_CLIENT: u16 = 0x8008;
const RT_HELPTABLE: u32 = 18;
const RT_HELPSUBTABLE: u32 = 19;

const CLASS: &[u8] = b"HMHelpInstance\0";

/// The help table an application gave: in memory or a resource.
#[derive(Clone, Copy)]
pub enum HelpTable {
    None,
    Memory(u32),
    Resource { hmod: u32, id: u16 },
}

/// A panel: library number and TOC index in it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct PanelRef {
    pub lib: usize,
    pub toc: u16,
}

pub struct Instance {
    pub hwnd: u32,
    pub hab: u32,
    pub libs: Vec<Library>,
    /// The library names as given (for messages).
    pub names: Vec<u8>,
    pub table: HelpTable,
    pub title: Vec<u8>,
    pub show_ids: bool,
    pub help_for_help: u16,
    /// HM_SET_ACTIVE_WINDOW, or the window the last request came from.
    pub active: u32,
    /// HM_SET_OBJCOM_WINDOW: where HM_QUERY_DDF_DATA goes (0: the active
    /// window).
    pub objcom: u32,
    /// The frame last associated with the instance.
    pub assoc: u32,
    /// The help window's frame (0: not shown).
    pub frame: u32,
    /// The footnote window's frame (0: none).
    pub footnote: u32,
    /// The library of rs2's help for using help (HMHELP.HLP) once loaded.
    pub hmhelp: Option<usize>,
    /// The viewports' frames (panels in windows of their own).
    pub viewports: Vec<u32>,
    /// A book shown by VIEW: no application, the program ends with it.
    pub book: bool,
    /// The window told 0x1003 (with the instance) when the book's window
    /// closes (IBM's VIEWDOC sends it with message 0x1000).
    pub owner: u32,
    /// What window word 0 points at, as in IBM's instance structure:
    /// the help window's frame at +0x26.
    pub compat: Box<[u8; 0x40]>,
    /// A book's bookmarks (the library each is in).
    pub marks: Vec<(usize, services::Mark)>,
}

struct Registry(core::cell::UnsafeCell<Vec<*mut Instance>>);
unsafe impl Sync for Registry {}
static INSTANCES: Registry = Registry(core::cell::UnsafeCell::new(Vec::new()));

fn instances() -> &'static mut Vec<*mut Instance> {
    unsafe { &mut *INSTANCES.0.get() }
}

/// The instance of help instance window `h`, if it is one of this
/// process's.
pub fn instance(h: u32) -> Option<&'static mut Instance> {
    if h == 0 {
        return None;
    }
    instances().iter().copied().find(|&p| unsafe { (*p).hwnd } == h).map(|p| unsafe { &mut *p })
}

#[unsafe(no_mangle)]
#[unsafe(link_section = ".text.start")]
pub extern "C" fn _start(_hmod: u32, _flag: u32) -> u32 {
    1
}

/// A line on the serial port (RS2API.4), for debugging.
#[allow(dead_code)]
pub fn trace(args: core::fmt::Arguments) {
    unsafe extern "C" {
        #[link_name = "RS2API.4"]
        fn Rs2DebugTrace(psz: *const u8) -> u32;
    }
    let mut s = alloc::format!("{}", args).into_bytes();
    s.push(0);
    unsafe { Rs2DebugTrace(s.as_ptr()) };
}

pub fn set_error(e: u32) {
    let _ = e;
}

fn post_error(inst: &Instance, e: u32) {
    let to = inst.app_window();
    if to != 0 {
        post(to, HM_ERROR, e, 0);
    }
}

fn register(hab: u32) {
    unsafe {
        WinRegisterClass(hab, CLASS.as_ptr(), instance_proc, 0, 4);
    }
    window::register(hab);
}

/// Open the libraries of name list `names`, with the external databases
/// they name.
fn open_libraries(names: &[u8], book: bool) -> Result<Vec<Library>, u32> {
    let mut libs: Vec<Library> = Vec::new();
    for n in library::names(names) {
        libs.push(library::open(&n, book)?);
    }
    if libs.is_empty() {
        return Err(HMERR_OPEN_LIB_FILE);
    }
    // External databases (`:link database=`), when they can be found.
    let mut i = 0;
    while i < libs.len() {
        for db in libs[i].doc().databases() {
            let base = db.rsplit(|&c| c == b'\\' || c == b':').next().unwrap_or(&db).to_vec();
            let known = libs.iter().any(|l| l.path.rsplit(|&c| c == b'\\').next().is_some_and(|p| p.eq_ignore_ascii_case(&base)));
            if !known && libs.len() < 32 {
                if let Ok(l) = library::open(&db, book).or_else(|_| library::open(&base, book)) {
                    libs.push(l);
                }
            }
        }
        i += 1;
    }
    let mut base = 0u32;
    for l in libs.iter_mut() {
        l.base = base;
        base += l.doc().header.toc_count as u32;
    }
    Ok(libs)
}

/// Create a help instance (also for VIEW's books).
pub fn create(hab: u32, names: &[u8], title: &[u8], table: HelpTable, show_ids: bool, book: bool) -> Result<u32, u32> {
    register(hab);
    // A help instance may start without libraries (IBM's HMSetHelpVariables
    // leaves the library out when HELPINIT has none; the Open Class
    // library names them later with HM_SET_HELP_LIBRARY_NAME).
    let libs = if names.iter().all(|&c| c == b' ') && !book { Vec::new() } else { open_libraries(names, book)? };
    let h = unsafe {
        WinCreateWindow(HWND_OBJECT, CLASS.as_ptr(), b"\0".as_ptr(), 0, 0, 0, 0, 0, 0, HWND_TOP, 0, core::ptr::null(), core::ptr::null())
    };
    if h == 0 {
        return Err(HMERR_HELP_INSTANCE_UNDEFINE);
    }
    let inst = Box::into_raw(Box::new(Instance {
        hwnd: h,
        hab,
        libs,
        names: names.to_vec(),
        table,
        title: title.to_vec(),
        show_ids,
        help_for_help: 0,
        active: 0,
        objcom: 0,
        assoc: 0,
        frame: 0,
        footnote: 0,
        viewports: Vec::new(),
        hmhelp: None,
        book,
        owner: 0,
        compat: Box::new([0; 0x40]),
        marks: Vec::new(),
    }));
    if book {
        let inst = unsafe { &mut *inst };
        for (i, l) in inst.libs.iter().enumerate() {
            inst.marks.extend(services::load_marks(&l.path).into_iter().map(|m| (i, m)));
        }
    }
    unsafe { WinSetWindowULong(h, QWL_USER, (*inst).compat.as_ptr() as u32) };
    let first = instances().is_empty();
    instances().push(inst);
    if first && !book {
        unsafe { WinSetHook(hab, HMQ_CURRENT, HK_HELP, HelpProcessor as *const () as u32, 0) };
    }
    // As IBM's HMWindowProc: MscCleanUp releases the hook when the
    // process ends (EXLST_ADD, once).
    static EXIT_LIST: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);
    if !EXIT_LIST.swap(true, core::sync::atomic::Ordering::Relaxed) {
        unsafe { os2::dos::DosExitList(1, paths::exit_routine()) };
    }
    Ok(h)
}

/// The help hook goes (MscCleanUp; IBM's RemoveInstanceFromList calls
/// HOOKProc(0) for each help instance that is not a book's).
pub fn release_hooks() {
    for &p in instances().iter() {
        let inst = unsafe { &*p };
        if !inst.book {
            unsafe { WinReleaseHook(inst.hab, HMQ_CURRENT, HK_HELP, HelpProcessor as *const () as u32, 0) };
        }
    }
}

/// WinCreateHelpInstance(hab, phinit): HELPINIT is cb, ulReturnCode,
/// pszTutorialName, phtHelpTable, hmodHelpTableModule,
/// hmodAccelActionBarModule, idAccelTable, idActionBar,
/// pszHelpWindowTitle, fShowPanelId, pszHelpLibraryName.
#[unsafe(no_mangle)]
pub extern "C" fn WinCreateHelpInstance(hab: u32, init: *mut u32) -> u32 {
    crate::stack::deep(|| WinCreateHelpInstance_(hab, init))
}

fn WinCreateHelpInstance_(hab: u32, init: *mut u32) -> u32 {
    if init.is_null() {
        return 0;
    }
    let f = |i: usize| unsafe { init.add(i).read_unaligned() };
    let cb = f(0);
    let field = |i: usize| if (cb as usize) >= (i + 1) * 4 { f(i) } else { 0 };
    let pht = field(3);
    let table = if pht == 0 {
        HelpTable::None
    } else if pht & 0xffff_0000 == 0xffff_0000 {
        HelpTable::Resource { hmod: field(4), id: pht as u16 }
    } else {
        HelpTable::Memory(pht)
    };
    let title = unsafe { cstr(field(8) as *const u8) }.to_vec();
    let names = unsafe { cstr(field(10) as *const u8) }.to_vec();
    let show_ids = field(9) & 1 != 0;
    match create(hab, &names, &title, table, show_ids, false) {
        Ok(h) => {
            unsafe { init.add(1).write_unaligned(0) };
            h
        }
        Err(e) => {
            unsafe { init.add(1).write_unaligned(e) };
            set_error(e);
            0
        }
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn WinDestroyHelpInstance(h: u32) -> u32 {
    if instance(h).is_none() {
        set_error(HMERR_INVALID_DESTROY_HELP_INST);
        return 0;
    }
    unsafe { WinDestroyWindow(h) }
}

/// The frame `h` is in (itself or a parent).
fn frame_of(mut h: u32) -> u32 {
    for _ in 0..64 {
        if h == 0 || h == HWND_DESKTOP {
            return 0;
        }
        if send(h, WM_QUERYFRAMEINFO, 0, 0) & 1 != 0 {
            return h;
        }
        h = unsafe { WinQueryWindow(h, QW_PARENT) };
    }
    0
}

/// The help instance for window `h`: the first frame up its parents (at
/// the desktop: owners) associated with one (HAPIFindWndWithHelp).
fn find_instance(h: u32) -> u32 {
    let mut w = h;
    for _ in 0..64 {
        let f = frame_of(w);
        if f == 0 {
            return 0;
        }
        let inst = send(f, WM_QUERYHELPINFO, 0, 0);
        if inst != 0 {
            return inst;
        }
        let p = unsafe { WinQueryWindow(f, QW_PARENT) };
        w = if p == 0 || p == HWND_DESKTOP { unsafe { WinQueryWindow(f, QW_OWNER) } } else { p };
    }
    0
}

#[unsafe(no_mangle)]
pub extern "C" fn WinQueryHelpInstance(h: u32) -> u32 {
    if unsafe { WinIsWindow(0, h) } == 0 {
        set_error(HMERR_INVALID_QUERY_APP_WND);
        return 0;
    }
    let inst = find_instance(h);
    if inst == 0 || unsafe { WinIsWindow(0, inst) } == 0 {
        set_error(HMERR_NO_HELP_INST_IN_CHAIN);
        return 0;
    }
    inst
}

#[unsafe(no_mangle)]
pub extern "C" fn WinAssociateHelpInstance(help: u32, app: u32) -> u32 {
    if unsafe { WinIsWindow(0, app) } == 0 {
        set_error(HMERR_INVALID_ASSOC_APP_WND);
        return 0;
    }
    if help != 0 && unsafe { WinIsWindow(0, help) } == 0 {
        set_error(HMERR_INVALID_ASSOC_HELP_INST);
        return 0;
    }
    let f = frame_of(app);
    if f == 0 {
        set_error(HMERR_NO_FRAME_WND_IN_CHAIN);
        return 0;
    }
    send(f, WM_SETHELPINFO, help, 0);
    if let Some(i) = instance(help) {
        i.assoc = f;
    }
    1
}

#[unsafe(no_mangle)]
pub extern "C" fn WinLoadHelpTable(help: u32, id: u32, hmod: u32) -> u32 {
    (send(help, HM_LOAD_HELP_TABLE, (id & 0xffff) | 0xffff_0000, hmod) == 0) as u32
}

#[unsafe(no_mangle)]
pub extern "C" fn WinCreateHelpTable(help: u32, table: u32) -> u32 {
    (send(help, HM_CREATE_HELP_TABLE, table, 0) == 0) as u32
}

/// rs2: show book(s) `names` ("A.INF+B.INF") as VIEW does, at the panel
/// whose title or index entry matches `topic` (or the contents); returns
/// the help instance (its window posts WM_QUIT when closed) or 0, with
/// the error in `*rc`.
#[unsafe(no_mangle)]
pub extern "C" fn Rs2ViewBook(hab: u32, names: *const u8, topic: *const u8, rc: *mut u32) -> u32 {
    crate::stack::deep(|| Rs2ViewBook_(hab, names, topic, rc))
}

fn Rs2ViewBook_(hab: u32, names: *const u8, topic: *const u8, rc: *mut u32) -> u32 {
    let names = unsafe { cstr(names) }.to_vec();
    let topic = unsafe { cstr(topic) }.to_vec();
    match create(hab, &names, b"", HelpTable::None, false, true) {
        Ok(h) => {
            let inst = instance(h).unwrap();
            let title = inst.libs.first().map(|l| l.doc().title().to_vec()).unwrap_or_default();
            inst.title = title;
            let found = if topic.is_empty() { None } else { window::find_topic(inst, &topic) };
            match found {
                Some(p) => window::show_panel(inst, p, true),
                None => window::show_contents(inst),
            }
            if !rc.is_null() {
                unsafe { *rc = 0 };
            }
            h
        }
        Err(e) => {
            if !rc.is_null() {
                unsafe { *rc = e };
            }
            0
        }
    }
}

/// rs2: carry out a Windows program's WinHelp request for WINHELP.EXE:
/// `file` (a Windows help file, converted as it is opened) in help
/// instance `inst` (0: a new one, a book's: closing its window posts
/// WM_QUIT), command `cmd` (HELP_CONTEXT...) with its number `num` or
/// string `text` (`ntext` bytes: a keyword or a macro). Returns the help
/// instance, or 0 with the error in `*rc`.
#[unsafe(no_mangle)]
pub extern "C" fn Rs2WinHelp(hab: u32, inst: u32, file: *const u8, cmd: u32, num: u32, text: *const u8, ntext: u32, owner: u32, rc: *mut u32) -> u32 {
    crate::stack::deep(|| {
        let file = unsafe { cstr(file) }.to_vec();
        let text = if text.is_null() { Vec::new() } else { unsafe { core::slice::from_raw_parts(text, ntext as usize) }.to_vec() };
        let r = win_help(hab, inst, &file, cmd, num, &text, owner);
        trace(format_args!("HELPMGR Rs2WinHelp {} cmd {cmd:#x} {num:#x}: {r:?}", alloc::string::String::from_utf8_lossy(&file)));
        if !rc.is_null() {
            unsafe { *rc = r.err().unwrap_or(0) };
        }
        r.unwrap_or(0)
    })
}

const HELP_CONTEXT: u32 = 0x0001;
const HELP_CONTENTS: u32 = 0x0003;
const HELP_HELPONHELP: u32 = 0x0004;
const HELP_SETCONTENTS: u32 = 0x0005;
const HELP_CONTEXTPOPUP: u32 = 0x0008;
const HELP_KEY: u32 = 0x0101;
const HELP_COMMAND: u32 = 0x0102;
const HELP_PARTIALKEY: u32 = 0x0105;
const HELP_MULTIKEY: u32 = 0x0201;
/// rs2's own (WINHELP.EXE's ALink): an A keyword's topic.
const RS2_HELP_AKEY: u32 = 0x7001;
/// rs2's own (HtmlHelp's HH_DISPLAY_TOPIC): an HTML Help file's topic by
/// its path in the file ("html/a.htm", "/html/a.htm#anchor").
const RS2_HELP_PATH: u32 = 0x7002;
/// rs2's own (HtmlHelp's window type): where the help window goes, four
/// i32s in the text: x, y from the top, width, height (screen pixels).
const RS2_HELP_PLACE: u32 = 0x7003;

/// The place RS2_HELP_PLACE gave, for the help window when it shows.
static PLACE: core::sync::atomic::AtomicPtr<[i32; 4]> = core::sync::atomic::AtomicPtr::new(core::ptr::null_mut());

fn win_help(hab: u32, h: u32, file: &[u8], cmd: u32, num: u32, text: &[u8], owner: u32) -> Result<u32, u32> {
    let new = h == 0 || instance(h).is_none();
    let h = if new {
        // One file, which may have spaces in its path.
        let quoted = [&b"\""[..], file, b"\""].concat();
        let h = create(hab, &quoted, b"", HelpTable::None, false, true)?;
        let inst = instance(h).unwrap();
        let title = inst.libs.first().map(|l| match &l.winhelp {
            Some(w) if !w.title.is_empty() => w.title.clone(),
            _ => l.doc().title().to_vec(),
        });
        inst.title = title.unwrap_or_default();
        h
    } else {
        h
    };
    // (`owner`, the program's frame, is not the instance's owner: that
    // one is told 0x1003 when the window closes, as VIEWDOC is.)
    let _ = owner;
    let inst = instance(h).unwrap();
    let Some(wh) = inst.libs.first().and_then(|l| l.winhelp.as_deref()) else {
        // An OS/2 help file named to WinHelp: its contents.
        window::show_contents(inst);
        return Ok(h);
    };
    let contents = wh.contents_res;
    if cmd == RS2_HELP_PLACE {
        if text.len() >= 16 {
            let v = |i: usize| i32::from_le_bytes(text[i * 4..i * 4 + 4].try_into().unwrap());
            let old = PLACE.swap(Box::into_raw(Box::new([v(0), v(1), v(2), v(3)])), core::sync::atomic::Ordering::Relaxed);
            if !old.is_null() {
                drop(unsafe { Box::from_raw(old) });
            }
        }
        return Ok(h);
    }
    let act = match cmd {
        HELP_CONTEXT | HELP_CONTEXTPOPUP => Act::Show(wh.map_number(num).unwrap_or(contents)),
        HELP_SETCONTENTS => match wh.map_number(num) {
            Some(r) => Act::SetContents(r),
            None => Act::Nothing,
        },
        HELP_HELPONHELP => Act::HelpOnHelp,
        // A keyword with one topic shows it; else the index (Windows'
        // Search dialog).
        HELP_KEY | HELP_MULTIKEY => match wh.keyword(text) {
            Some([one]) => Act::Show(*one),
            _ => Act::Index,
        },
        RS2_HELP_AKEY => match wh.akeyword(text) {
            Some(r) if !r.is_empty() => Act::Show(r[0]),
            _ => Act::Index,
        },
        HELP_PARTIALKEY => match if text.is_empty() { &[][..] } else { wh.keywords_with_prefix(text) } {
            [(_, t)] if t.len() == 1 => Act::Show(t[0]),
            _ => Act::Index,
        },
        HELP_COMMAND => macro_action(wh, text),
        RS2_HELP_PATH => {
            let path = alloc::string::String::from_utf8_lossy(text);
            let k = chm::norm(&path);
            let paths = inst.libs.first().and_then(|l| l.chm_paths.as_deref()).unwrap_or(&[]);
            match paths.binary_search_by(|e| e.0.as_str().cmp(&k)) {
                Ok(i) => Act::Show(paths[i].1),
                Err(_) => Act::Show(contents),
            }
        }
        HELP_CONTENTS => Act::Show(contents),
        // HELP_FORCEFILE and the rest: the file is shown.
        _ => Act::Nothing,
    };
    let act = match act {
        Act::SetContents(r) => {
            if let Some(w) = inst.libs[0].winhelp.as_deref_mut() {
                w.contents_res = r;
            }
            Act::Nothing
        }
        a => a,
    };
    match act {
        Act::Show(res) => match inst.panel_by_res(res) {
            Some(p) => window::show_panel(inst, p, true),
            None => window::show_contents(inst),
        },
        Act::Index => window::show_index(inst),
        Act::HelpOnHelp => {
            inst.help_for_help();
        }
        _ if new => {
            if let Some(p) = inst.panel_by_res(contents) {
                window::show_panel(inst, p, true);
            } else {
                window::show_contents(inst);
            }
        }
        _ => {}
    }
    // The window type's place, once the window is there.
    let p = PLACE.load(core::sync::atomic::Ordering::Relaxed);
    if !p.is_null() && inst.frame != 0 {
        let p = unsafe { Box::from_raw(PLACE.swap(core::ptr::null_mut(), core::sync::atomic::Ordering::Relaxed)) };
        let [x, y, cx, cy] = *p;
        if cx > 0 && cy > 0 {
            window::hide_nav(inst);
            let sy = unsafe { WinQuerySysValue(HWND_DESKTOP, SV_CYSCREEN) };
            unsafe { WinSetWindowPos(inst.frame, HWND_TOP, x, sy - y - cy, cx, cy, SWP_MOVE | SWP_SIZE | SWP_ZORDER) };
        }
    }
    Ok(h)
}

/// What a WinHelp command does.
enum Act {
    Show(u16),
    Index,
    HelpOnHelp,
    SetContents(u16),
    Nothing,
}

/// What a WinHelp macro (HELP_COMMAND) does: JumpId/JI, JumpContext/JC
/// (and their popups) and JumpContents/Contents show a topic, Search()
/// the index; the others nothing.
fn macro_action(wh: &winhlp::Converted, m: &[u8]) -> Act {
    let m = m.trim_ascii();
    let Some(open) = m.iter().position(|&c| c == b'(') else { return Act::Nothing };
    let name = m[..open].trim_ascii().to_ascii_uppercase();
    let inner = &m[open + 1..m.iter().rposition(|&c| c == b')').unwrap_or(m.len())];
    let unquote = |a: &[u8]| -> Vec<u8> { a.trim_ascii().iter().copied().filter(|&c| c != b'"' && c != b'`' && c != b'\'').collect() };
    let last = inner.split(|&c| c == b',').last().map(unquote).unwrap_or_default();
    let topic = match &name[..] {
        b"JUMPID" | b"JI" | b"POPUPID" | b"PI" => wh.context(&last),
        b"JUMPCONTEXT" | b"JC" | b"POPUPCONTEXT" | b"PC" => core::str::from_utf8(&last).ok().and_then(|n| n.parse::<u32>().ok()).and_then(|n| wh.map_number(n)),
        b"JUMPCONTENTS" | b"CONTENTS" => Some(wh.contents_res),
        b"SEARCH" => return Act::Index,
        _ => None,
    };
    topic.map_or(Act::Nothing, Act::Show)
}

// ---- Panel lookup ----

impl Instance {
    /// Where messages to the application go (IBM's MscAppInterface): the
    /// active window (HM_SET_ACTIVE_WINDOW, or where the last request
    /// came from), else the frame associated last.
    pub fn app_window(&self) -> u32 {
        if self.active != 0 { self.active } else { self.assoc }
    }

    /// The panel with resource id `res` in any library.
    /// "Using help" (HM_DISPLAY_HELP 0, 0): the application's
    /// replacement (HM_REPLACE_HELP_FOR_HELP), else rs2's HMHELP.HLP
    /// (found along HELP; IBM's help manager shows its own HMHELP.HLP),
    /// else the contents.
    pub fn help_for_help(&mut self) -> u32 {
        if self.help_for_help != 0 {
            return self.display(self.help_for_help as u32, HM_RESOURCEID);
        }
        if self.hmhelp.is_none() {
            if let Ok(mut l) = library::open(b"HMHELP.HLP", false) {
                l.base = self.libs.iter().map(|l| l.doc().header.toc_count as u32).sum();
                self.libs.push(l);
                self.hmhelp = Some(self.libs.len() - 1);
            }
        }
        match self.hmhelp {
            Some(lib) => window::show_panel(self, PanelRef { lib, toc: 0 }, true),
            None => window::show_contents(self),
        }
        0
    }

    pub fn panel_by_res(&self, res: u16) -> Option<PanelRef> {
        self.libs.iter().enumerate().find_map(|(lib, l)| l.doc().panel_by_res(res).map(|toc| PanelRef { lib, toc }))
    }

    pub fn panel_by_name(&self, name: &[u8]) -> Option<PanelRef> {
        self.libs.iter().enumerate().filter(|(i, _)| Some(*i) != self.hmhelp).find_map(|(lib, l)| l.doc().panel_by_name(name).map(|toc| PanelRef { lib, toc }))
    }

    /// Display panel `id` (a resource id or name) as HM_DISPLAY_HELP
    /// does; returns 0 or an error code.
    pub fn display(&mut self, id: u32, kind: u32) -> u32 {
        let p = if kind == HM_PANELNAME {
            self.panel_by_name(unsafe { cstr(id as *const u8) })
        } else {
            self.panel_by_res(id as u16)
        };
        match p {
            Some(p) => {
                window::show_panel(self, p, true);
                0
            }
            None => {
                post_error(self, HMERR_PANEL_NOT_FOUND);
                HMERR_PANEL_NOT_FOUND
            }
        }
    }
}

// ---- The help table ----

/// A help table entry: the window, its subtable (a flat pointer, or a
/// resource id in the low word with 0xFFFF above) and its extended help
/// panel.
struct Entry {
    sub: u32,
    ext: u16,
}

fn read16(p: u32, off: usize) -> u16 {
    unsafe { ((p as usize + off) as *const u16).read_unaligned() }
}

fn read32(p: u32, off: usize) -> u32 {
    unsafe { ((p as usize + off) as *const u32).read_unaligned() }
}

/// The entry for window id `id`.
fn table_entry(inst: &Instance, id: u16) -> Option<Entry> {
    let (base, _res) = match inst.table {
        HelpTable::None => return None,
        HelpTable::Memory(p) => (p, None),
        HelpTable::Resource { hmod, id: rid } => {
            let mut p: *const u8 = core::ptr::null();
            if unsafe { DosGetResource(hmod, RT_HELPTABLE, rid as u32, &mut p) } != 0 {
                return None;
            }
            (p as u32, Some(hmod))
        }
    };
    let mut o = 0;
    for _ in 0..4096 {
        let w = read16(base, o);
        if w == 0 {
            return None;
        }
        if w == id {
            return Some(Entry { sub: read32(base, o + 2), ext: read16(base, o + 6) });
        }
        o += 8;
    }
    None
}

/// Look up `key` in a subtable (first word: words per entry; entries:
/// window id, panel, ...; ended by 0).
fn subtable_lookup(inst: &Instance, sub: u32, key: u16) -> Option<u16> {
    let base = if sub & 0xffff_0000 == 0xffff_0000 {
        let HelpTable::Resource { hmod, .. } = inst.table else { return None };
        let mut p: *const u8 = core::ptr::null();
        if unsafe { DosGetResource(hmod, RT_HELPSUBTABLE, sub & 0xffff, &mut p) } != 0 {
            return None;
        }
        p as u32
    } else {
        sub
    };
    if base == 0 {
        return None;
    }
    let size = read16(base, 0) as usize;
    if size < 2 {
        return None;
    }
    let mut o = 2;
    for _ in 0..4096 {
        let w = read16(base, o);
        if w == 0 {
            return None;
        }
        if w == key {
            return Some(read16(base, o + 2));
        }
        o += size * 2;
    }
    None
}

/// The panel for a help request (IBM's HOOKSearchHelpTable): `mode`
/// (HLPM_*), `topic`, `sub`; `active` is the active window. Returns 0
/// when there is nothing to show (the application was told).
fn search_table(inst: &Instance, mode: u16, topic: u16, sub: u16, active: u32) -> u16 {
    let key = match mode {
        HLPM_MENU => {
            if sub != 0xffff {
                sub
            } else {
                topic
            }
        }
        0xfffe | 0xffff => {
            if sub == FID_CLIENT {
                0xffff
            } else {
                sub
            }
        }
        _ => topic,
    };
    if mode == HLPM_MENU && topic == FID_SYSMENU {
        // The system menu's own help is the help for help.
    }
    let Some(e) = table_entry(inst, id(active) as u16) else {
        post(active, HM_ERROR, HMERR_HELPITEM_NOT_FOUND, 0);
        return 0;
    };
    if key == 0xffff {
        if e.ext == 0 {
            send(active, HM_EXT_HELP_UNDEFINED, 0, 0);
        }
        return e.ext;
    }
    match subtable_lookup(inst, e.sub, key) {
        Some(p) => p,
        None => {
            if send(active, HM_HELPSUBITEM_NOT_FOUND, mode as u32, (sub as u32) << 16 | topic as u32) != 0 {
                0
            } else {
                e.ext
            }
        }
    }
}

/// The help hook (HK_HELP), called by PMWIN when WM_HELP gets to a frame
/// of this thread (IBM's HelpProcessor).
pub extern "C" fn HelpProcessor(hab: u32, mode: u32, topic: u32, sub: u32, rect: *const RectL) -> u32 {
    crate::stack::deep(|| HelpProcessor_(hab, mode, topic, sub, rect))
}

fn HelpProcessor_(_hab: u32, mode: u32, topic: u32, sub: u32, _rect: *const RectL) -> u32 {
    let active = unsafe { WinQueryActiveWindow(HWND_DESKTOP) };
    if active == 0 {
        return 0;
    }
    let (mut pid, mut tid) = (0, 0);
    unsafe { WinQueryWindowProcess(active, &mut pid, &mut tid) };
    if pid != pm::pid() {
        return 0;
    }
    // Help in a help window: the help for using help.
    if let Some(inst) = window::help_window_instance(active) {
        inst.help_for_help();
        return 1;
    }
    let ih = find_instance(active);
    let Some(inst) = instance(ih) else {
        post(active, HM_ERROR, HMERR_HELP_INSTANCE_UNDEFINE, 0);
        return 0;
    };
    inst.active = active;
    if let HelpTable::None = inst.table {
        post(active, HM_ERROR, HMERR_HELPTABLE_UNDEFINE, 0);
        return 1;
    }
    let panel = search_table(inst, mode as u16, topic as u16, sub as u16, active);
    if panel != 0 {
        inst.display(panel as u32, HM_RESOURCEID);
    }
    1
}

// ---- The help instance window ----

extern "C" fn instance_proc(h: u32, msg: u32, mp1: u32, mp2: u32) -> u32 {
    crate::stack::deep(|| instance_proc_(h, msg, mp1, mp2))
}

fn instance_proc_(h: u32, msg: u32, mp1: u32, mp2: u32) -> u32 {
    let Some(inst) = instance(h) else { return unsafe { WinDefWindowProc(h, msg, mp1, mp2) } };
    match msg {
        HM_DISPLAY_HELP => {
            if mp1 == 0 && mp2 == 0 {
                return inst.help_for_help();
            }
            inst.display(mp1, mp2)
        }
        HM_EXT_HELP => {
            let active = if inst.active != 0 { inst.active } else { unsafe { WinQueryActiveWindow(HWND_DESKTOP) } };
            match table_entry(inst, id(active) as u16) {
                Some(e) if e.ext != 0 => inst.display(e.ext as u32, HM_RESOURCEID),
                _ => {
                    send(active, HM_EXT_HELP_UNDEFINED, 0, 0);
                    0
                }
            }
        }
        HM_SET_ACTIVE_WINDOW => {
            inst.active = mp1;
            0
        }
        HM_LOAD_HELP_TABLE => {
            inst.table = HelpTable::Resource { hmod: mp2, id: mp1 as u16 };
            0
        }
        HM_CREATE_HELP_TABLE => {
            inst.table = if mp1 == 0 { HelpTable::None } else { HelpTable::Memory(mp1) };
            0
        }
        HM_SET_HELP_WINDOW_TITLE => {
            inst.title = unsafe { cstr(mp1 as *const u8) }.to_vec();
            window::set_title(inst);
            0
        }
        HM_SET_SHOW_PANEL_ID => {
            inst.show_ids = match mp1 & 0xffff {
                0 => false,
                1 => true,
                _ => !inst.show_ids,
            };
            window::set_title(inst);
            0
        }
        HM_REPLACE_HELP_FOR_HELP => {
            inst.help_for_help = mp1 as u16;
            0
        }
        HM_HELP_INDEX => {
            if inst.libs.iter().all(|l| l.doc().header.index_count == 0) {
                return HMERR_INDEX_NOT_FOUND;
            }
            window::show_index(inst);
            0
        }
        HM_HELP_CONTENTS => {
            window::show_contents(inst);
            0
        }
        HM_KEYS_HELP => {
            let active = if inst.active != 0 { inst.active } else { unsafe { WinQueryActiveWindow(HWND_DESKTOP) } };
            let p = send(active, HM_QUERY_KEYS_HELP, 0, 0);
            if p != 0 { inst.display(p, HM_RESOURCEID) } else { 0 }
        }
        HM_SET_HELP_LIBRARY_NAME => {
            let names = unsafe { cstr(mp1 as *const u8) }.to_vec();
            match open_libraries(&names, inst.book) {
                Ok(libs) => {
                    window::close(inst);
                    inst.libs = libs;
                    inst.hmhelp = None;
                    inst.names = names;
                    0
                }
                Err(e) => e,
            }
        }
        HM_DISMISS_WINDOW => {
            window::close(inst);
            0
        }
        HM_SET_OBJCOM_WINDOW => core::mem::replace(&mut inst.objcom, mp1),
        // IBM's private messages (VIEWDOC): show TOC entry mp1 of the
        // instance's numbering; bring the window up; the window to tell
        // when the book closes.
        HM_SHOW_TOC => {
            let n = mp1 & 0xffff;
            let p = inst.libs.iter().enumerate().rev().find(|(_, l)| l.base <= n).map(|(lib, l)| PanelRef { lib, toc: (n - l.base) as u16 });
            match p {
                Some(p) if inst.libs[p.lib].doc().toc(p.toc).is_ok() => {
                    window::show_panel(inst, p, true);
                    0
                }
                _ => HMERR_PANEL_NOT_FOUND,
            }
        }
        HM_RAISE => {
            if inst.frame != 0 {
                unsafe { WinSetWindowPos(inst.frame, HWND_TOP, 0, 0, 0, 0, SWP_SHOW | SWP_ZORDER | SWP_ACTIVATE | SWP_RESTORE) };
            }
            0
        }
        HM_SET_OWNER => {
            inst.owner = mp1;
            0
        }
        // mp1: HMQW_* in the high word.
        HM_QUERY => window::query(inst, (mp1 >> 16) as u16, mp1 as u16, mp2),
        // mp1: how many ids (0: all), mp2: the ids (u16 each).
        HM_INVALIDATE_DDF_DATA => {
            let ids: Vec<u16> = if mp1 == 0 || mp2 == 0 { Vec::new() } else { (0..mp1.min(4096) as usize).map(|i| read16(mp2, i * 2)).collect() };
            window::invalidate_ddf(inst, &ids);
            0
        }
        WM_DESTROY => {
            window::close(inst);
            let p = inst as *mut Instance;
            let v = instances();
            v.retain(|&q| q != p);
            let book = inst.book;
            if v.iter().all(|&q| unsafe { (*q).book }) && !book {
                unsafe { WinReleaseHook(inst.hab, HMQ_CURRENT, HK_HELP, HelpProcessor as *const () as u32, 0) };
            }
            unsafe { drop(Box::from_raw(p)) };
            0
        }
        _ => unsafe { WinDefWindowProc(h, msg, mp1, mp2) },
    }
}
