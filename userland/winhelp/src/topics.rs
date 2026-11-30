//! Help Topics: WinHelp 4's contents (HELP_FINDER, the Contents button),
//! from a help file's contents file (`.CNT`) and the files it includes
//! (`:Include`: more `.CNT`, `.TOC`, Borland's `.OHC`...).
//!
//! A contents file's lines: `:Base file.hlp>window` (the file the topics
//! without one are in), `:Title`, `:Include name`, `:Index` and `:Link`
//! (keyword search; skipped here), `;` comments, and the entries: `N
//! title` (a book at level N) or `N title=context[@file][>window]` (a
//! topic). The window is a list of them, books with `+` or `-`, a topic
//! indented under its book: Enter (or a double click) on a book opens or
//! closes it; on a topic, shows it (JumpId in its file).

use alloc::boxed::Box;
use alloc::vec::Vec;

use crate::{read_file, WinCreateWindow, WinDefWindowProc, WinDestroyWindow, WinRegisterClass};

unsafe extern "C" {
    #[link_name = "PMWIN.908"]
    fn WinCreateStdWindow(parent: u32, style: u32, fcf: *mut u32, class: *const u8, title: *const u8, cstyle: u32, hmod: u32, id: u32, client: *mut u32) -> u32;
    #[link_name = "PMWIN.920"]
    fn WinSendMsg(h: u32, m: u32, a: u32, b: u32) -> u32;
    #[link_name = "PMWIN.875"]
    fn WinSetWindowPos(h: u32, behind: u32, x: i32, y: i32, cx: i32, cy: i32, fl: u32) -> u32;
    #[link_name = "PMWIN.860"]
    fn WinSetFocus(desktop: u32, h: u32) -> u32;
    #[link_name = "PMWIN.834"]
    fn WinQueryWindow(h: u32, cmd: i32) -> u32;
}

const WM_CLOSE: u32 = 0x0029;
const WM_SIZE: u32 = 0x0007;
const WM_CONTROL: u32 = 0x0030;
const WM_DESTROY: u32 = 0x0002;
const WM_SETFOCUS: u32 = 0x000f;
const LM_INSERTITEM: u32 = 0x0161;
const LM_SETTOPINDEX: u32 = 0x0162;
const LM_SELECTITEM: u32 = 0x0164;
const LM_QUERYSELECTION: u32 = 0x0165;
const LM_DELETEALL: u32 = 0x016e;
const LN_ENTER: u32 = 5;
const WC_LISTBOX: u32 = 0xffff_0007;
const WS_VISIBLE: u32 = 0x8000_0000;
const LS_NOADJUSTPOS: u32 = 0x0004;
const LS_HORZSCROLL: u32 = 0x0008;
const LIT_END: u32 = 0xffff;
const LIT_NONE: u32 = 0xffff;
const SWP_SIZE: u32 = 0x0001;
const SWP_MOVE: u32 = 0x0002;
const SWP_ZORDER: u32 = 0x0004;
const SWP_SHOW: u32 = 0x0008;
const SWP_ACTIVATE: u32 = 0x0080;
const HWND_TOP: u32 = 3;
const QW_PARENT: i32 = 5;
const ID_LIST: u32 = 1;

/// A contents entry: its level (1...), its title, and for a topic its
/// file and context string.
struct Entry {
    level: u8,
    title: Vec<u8>,
    topic: Option<(Vec<u8>, Vec<u8>)>,
    open: bool,
}

struct Topics {
    frame: u32,
    list: u32,
    entries: Vec<Entry>,
    /// The entries shown, by list item.
    shown: Vec<usize>,
}

static mut TOPICS: Option<Box<Topics>> = None;

fn topics() -> Option<&'static mut Topics> {
    unsafe { (*core::ptr::addr_of_mut!(TOPICS)).as_deref_mut() }
}

fn dir_of(path: &[u8]) -> &[u8] {
    &path[..path.iter().rposition(|&c| c == b'\\').map_or(0, |i| i + 1)]
}

/// The contents of help file `hlp` (its `.CNT`): the entries and the
/// title, or None when there is no contents file.
fn read_contents(hlp: &[u8]) -> Option<(Vec<Entry>, Vec<u8>)> {
    let dot = hlp.iter().rposition(|&c| c == b'.')?;
    let cnt = [&hlp[..dot], b".CNT"].concat();
    let dir = dir_of(hlp).to_vec();
    let mut entries = Vec::new();
    let mut title = Vec::new();
    let mut seen: Vec<Vec<u8>> = Vec::new();
    read_file_into(&cnt, &dir, hlp, &mut entries, &mut title, &mut seen, 0)?;
    Some((entries, title))
}

fn read_file_into(path: &[u8], dir: &[u8], base: &[u8], entries: &mut Vec<Entry>, title: &mut Vec<u8>, seen: &mut Vec<Vec<u8>>, depth: u32) -> Option<()> {
    if depth > 8 || seen.iter().any(|s| s.eq_ignore_ascii_case(path)) {
        return None;
    }
    seen.push(path.to_vec());
    let d = read_file(path)?;
    let mut base = base.to_vec();
    for line in d.split(|&c| c == b'\n') {
        let line = line.trim_ascii();
        if line.is_empty() || line[0] == b';' {
            continue;
        }
        if line[0] == b':' {
            let (cmd, arg) = match line.iter().position(|&c| c == b' ') {
                Some(i) => (&line[1..i], line[i + 1..].trim_ascii()),
                None => (&line[1..], &b""[..]),
            };
            if cmd.eq_ignore_ascii_case(b"Base") {
                let f = &arg[..arg.iter().position(|&c| c == b'>').unwrap_or(arg.len())];
                base = [dir, f].concat();
            } else if cmd.eq_ignore_ascii_case(b"Title") && title.is_empty() {
                *title = arg.to_vec();
            } else if cmd.eq_ignore_ascii_case(b"Include") {
                let _ = read_file_into(&[dir, arg].concat(), dir, &base, entries, title, seen, depth + 1);
            }
            continue;
        }
        // N title[=context[@file][>window]]
        let Some(sp) = line.iter().position(|&c| c == b' ') else { continue };
        let Some(level) = core::str::from_utf8(&line[..sp]).ok().and_then(|n| n.parse::<u8>().ok()) else { continue };
        let rest = line[sp + 1..].trim_ascii();
        let (t, target) = match rest.iter().position(|&c| c == b'=') {
            Some(i) => (&rest[..i], Some(&rest[i + 1..])),
            None => (rest, None),
        };
        let topic = target.map(|tg| {
            let tg = &tg[..tg.iter().position(|&c| c == b'>').unwrap_or(tg.len())];
            match tg.iter().position(|&c| c == b'@') {
                Some(i) => ([dir, &tg[i + 1..]].concat(), tg[..i].to_vec()),
                None => (base.clone(), tg.to_vec()),
            }
        });
        entries.push(Entry { level: level.max(1), title: t.trim_ascii().to_vec(), topic, open: false });
    }
    Some(())
}

/// Show the Help Topics window for help file `hlp`: false when it has no
/// contents file.
pub fn show(hab: u32, hlp: &[u8]) -> bool {
    if let Some(t) = topics() {
        unsafe { WinSetWindowPos(t.frame, HWND_TOP, 0, 0, 0, 0, SWP_SHOW | SWP_ZORDER | SWP_ACTIVATE) };
        return true;
    }
    let Some((entries, title)) = read_contents(hlp) else { return false };
    if entries.is_empty() {
        return false;
    }
    unsafe { WinRegisterClass(hab, b"RS2HELPTOPICS\0".as_ptr(), proc_, 0, 0) };
    // FCF_TITLEBAR | FCF_SYSMENU | FCF_SIZEBORDER | FCF_MINMAX | FCF_TASKLIST
    let mut fcf = 0x0001 | 0x0002 | 0x0008 | 0x0030 | 0x0800;
    let mut client = 0u32;
    let caption = [&b"Help Topics: "[..], if title.is_empty() { b"Windows Help" } else { &title }, b"\0"].concat();
    let frame = unsafe { WinCreateStdWindow(1, 0, &mut fcf, b"RS2HELPTOPICS\0".as_ptr(), caption.as_ptr(), 0, 0, 0, &mut client) };
    if frame == 0 {
        return false;
    }
    let list = unsafe { WinCreateWindow(client, WC_LISTBOX as *const u8, b"\0".as_ptr(), WS_VISIBLE | LS_NOADJUSTPOS | LS_HORZSCROLL, 0, 0, 0, 0, client, HWND_TOP, ID_LIST, core::ptr::null(), core::ptr::null()) };
    unsafe { TOPICS = Some(Box::new(Topics { frame, list, entries, shown: Vec::new() })) };
    fill(0);
    unsafe { WinSetWindowPos(frame, HWND_TOP, 60, 80, 460, 520, SWP_SIZE | SWP_MOVE | SWP_SHOW | SWP_ZORDER | SWP_ACTIVATE) };
    unsafe { WinSetFocus(1, list) };
    true
}

/// The list again, with entry `sel` (an entry index) selected.
fn fill(sel: usize) {
    let Some(t) = topics() else { return };
    unsafe { WinSendMsg(t.list, LM_DELETEALL, 0, 0) };
    t.shown.clear();
    // An entry shows when every book above it is open.
    let mut open_to = 1u8;
    for (i, e) in t.entries.iter().enumerate() {
        if e.level > open_to {
            continue;
        }
        let book = e.topic.is_none();
        let mut s: Vec<u8> = alloc::vec![b' '; 3 * (e.level as usize - 1)];
        s.extend_from_slice(if book { if e.open { b"- " } else { b"+ " } } else { b"   " });
        s.extend_from_slice(&e.title);
        s.push(0);
        unsafe { WinSendMsg(t.list, LM_INSERTITEM, LIT_END, s.as_ptr() as u32) };
        t.shown.push(i);
        open_to = if book && e.open { e.level + 1 } else { e.level };
    }
    if let Some(item) = t.shown.iter().position(|&i| i == sel) {
        unsafe { WinSendMsg(t.list, LM_SELECTITEM, item as u32, 1) };
        if item > 10 {
            unsafe { WinSendMsg(t.list, LM_SETTOPINDEX, item as u32 - 10, 0) };
        }
    }
}

/// Enter on list item `item`: a book opens or closes, a topic shows.
fn enter(item: usize) {
    let Some(t) = topics() else { return };
    let Some(&i) = t.shown.get(item) else { return };
    match t.entries[i].topic.clone() {
        None => {
            t.entries[i].open = !t.entries[i].open;
            fill(i);
        }
        Some((file, ctx)) => {
            let m = [&b"JI(`"[..], &file, b"',`", &ctx, b"')"].concat();
            crate::show_topic(&file, &m);
        }
    }
}

extern "system" fn proc_(h: u32, m: u32, a: u32, b: u32) -> u32 {
    match m {
        WM_SIZE => {
            if let Some(t) = topics() {
                let (cx, cy) = (b & 0xffff, b >> 16);
                unsafe { WinSetWindowPos(t.list, 0, 0, 0, cx as i32, cy as i32, SWP_SIZE | SWP_MOVE) };
            }
            0
        }
        WM_SETFOCUS => {
            if b != 0 {
                if let Some(t) = topics() {
                    unsafe { WinSetFocus(1, t.list) };
                }
            }
            0
        }
        WM_CONTROL if a & 0xffff == ID_LIST && a >> 16 == LN_ENTER => {
            if let Some(t) = topics() {
                let item = unsafe { WinSendMsg(t.list, LM_QUERYSELECTION, LIT_NONE, 0) };
                if item != LIT_NONE {
                    enter(item as usize);
                }
            }
            0
        }
        WM_CLOSE => {
            let frame = unsafe { WinQueryWindow(h, QW_PARENT) };
            unsafe { TOPICS = None };
            unsafe { WinDestroyWindow(frame) };
            0
        }
        WM_DESTROY => 0,
        _ => unsafe { WinDefWindowProc(h, m, a, b) },
    }
}
