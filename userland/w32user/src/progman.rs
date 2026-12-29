//! A stand-in for Program Manager's DDE, for Win32 programs (WIN16 has
//! its own, win16 `progman.rs`, whose behaviour this follows): setup
//! programs open a conversation with service and topic PROGMAN and send
//! it commands such as `[CreateGroup("Tools")]` and
//! `[AddItem("C:\TOOLS\TOOL.EXE", "Tool")]`. When nothing answers a
//! WM_DDE_INITIATE for PROGMAN (a Win32 program's broadcast, user32.rs),
//! a window of this process does: a group becomes a folder on the
//! Workplace Shell's desktop and an item a program object in it
//! (WinCreateObject; without a running shell, a program object on the
//! desktop). The groups are listed in WIN16's PROGMAN.INI (C:\WINDOWS),
//! with the same object IDs, so Windows 3.x and Win32 setup programs
//! share them; a request for "Groups" or a group answers with them.

use alloc::vec::Vec;

use crate::dde::{WM_DDE_ACK, WM_DDE_ADVISE, WM_DDE_DATA, WM_DDE_EXECUTE, WM_DDE_POKE, WM_DDE_REQUEST, WM_DDE_TERMINATE, WM_DDE_UNADVISE};
use crate::user2::{FreeDDElParam, PackDDElParam};
use crate::Global;

unsafe extern "C" {
    #[link_name = "PMWIN.830"]
    fn WinQuerySystemAtomTable() -> u32;
    #[link_name = "PMWIN.700"]
    fn WinAddAtom(t: u32, name: *const u8) -> u32;
    #[link_name = "PMWIN.802"]
    fn WinQueryAtomName(t: u32, a: u32, buf: *mut u8, cch: u32) -> u32;
}

/// The class of the stand-in's window.
pub const CLASS: &[u8] = b"RS2Progman";

const INI: &[u8] = b"C:\\WINDOWS\\PROGMAN.INI";
const WINDOWS_DIR: &[u8] = b"C:\\WINDOWS";
const DDE_FACK: u32 = 0x8000;
const CF_TEXT: u32 = 1;

/// The group commands go to (the last created or shown).
static CURRENT: Global<Vec<u8>> = Global::new(Vec::new());

fn atom_name(a: u16) -> Vec<u8> {
    let mut b = [0u8; 256];
    let n = unsafe { WinQueryAtomName(WinQuerySystemAtomTable(), a as u32, b.as_mut_ptr(), 256) } as usize;
    b[..n.min(255)].to_vec()
}

fn add_atom(name: &[u8]) -> u16 {
    let z = crate::z(name);
    unsafe { WinAddAtom(WinQuerySystemAtomTable(), z.as_ptr()) as u16 }
}

fn is_progman(a: u16) -> bool {
    atom_name(a).eq_ignore_ascii_case(b"PROGMAN")
}

/// WM_DDE_INITIATEs answered (wnd.rs counts the WM_DDE_ACKs delivered):
/// did anyone answer a broadcast?
static ACKS: Global<u32> = Global::new(0);

pub fn note_ack() {
    *ACKS.get() = ACKS.get().wrapping_add(1);
}

pub fn acks() -> u32 {
    *ACKS.get()
}

/// A WM_DDE_INITIATE nobody answered: answered for service PROGMAN
/// (topic PROGMAN or any), from a window of the stand-in.
pub fn initiate(client: u32, lp: usize) {
    let (app, topic) = (lp as u16, (lp >> 16) as u16);
    if client == 0 || !is_progman(app) || topic != 0 && !is_progman(topic) {
        return;
    }
    let c = crate::z(CLASS);
    let w = crate::user32::CreateWindowExA(0, c.as_ptr() as usize, crate::z(b"Program Manager").as_ptr() as usize, crate::wnd::WS_POPUP, 0, 0, 0, 0, 0, 0, 0, 0);
    if w == 0 {
        return;
    }
    // The ACK's atoms are ours (the client deletes them).
    let (a, t) = (add_atom(b"PROGMAN"), add_atom(b"PROGMAN"));
    crate::user32::SendMessageA(client, WM_DDE_ACK, w, (a as u32 | (t as u32) << 16) as usize);
}

fn block_bytes(g: usize) -> Vec<u8> {
    let p = crate::kern::global_lock(g);
    if p == 0 {
        return Vec::new();
    }
    let v = unsafe { core::slice::from_raw_parts(p as *const u8, crate::kern::global_size(g) as usize) }.to_vec();
    crate::kern::global_unlock(g);
    v
}

/// The stand-in window's procedure.
pub fn wnd_proc(h: u16, m: u16, wp: usize, lp: usize) -> usize {
    let post = |m: u32, lp: usize| crate::user32::PostMessageA(wp as u32, m, h as usize, lp) != 0;
    match m as u32 {
        WM_DDE_EXECUTE => {
            let b = block_bytes(lp);
            let text = &b[..b.iter().position(|&c| c == 0).unwrap_or(b.len())];
            let ok = execute(text);
            // The commands go back with the ACK.
            post(WM_DDE_ACK, PackDDElParam(WM_DDE_ACK, if ok { DDE_FACK as usize } else { 0 }, lp));
            0
        }
        WM_DDE_REQUEST => {
            let (fmt, item) = (lp & 0xffff, (lp >> 16) as u16);
            let reply = if fmt == CF_TEXT as usize { request(&atom_name(item)) } else { None };
            match reply {
                Some(text) => {
                    // DDEDATA: fResponse | fRelease, the format, the text.
                    let g = crate::kern::global_alloc(0x2042, (text.len() as u32 + 5) as usize);
                    let p = crate::kern::global_lock(g);
                    if p != 0 {
                        unsafe {
                            (p as *mut u16).write_unaligned(0x1000 | 0x2000);
                            (p as *mut u16).add(1).write_unaligned(CF_TEXT as u16);
                            core::ptr::copy_nonoverlapping(text.as_ptr(), (p as *mut u8).add(4), text.len());
                        }
                        crate::kern::global_unlock(g);
                    }
                    if g == 0 || !post(WM_DDE_DATA, PackDDElParam(WM_DDE_DATA, g, item as usize)) {
                        crate::kern::global_free(g);
                    }
                }
                None => {
                    post(WM_DDE_ACK, PackDDElParam(WM_DDE_ACK, 0, item as usize));
                }
            }
            0
        }
        WM_DDE_POKE | WM_DDE_ADVISE => {
            // Refused: the block stays the client's.
            let (_, item) = crate::user2::unpack_dde(m as u32, lp);
            FreeDDElParam(m as u32, lp);
            post(WM_DDE_ACK, PackDDElParam(WM_DDE_ACK, 0, item));
            0
        }
        WM_DDE_UNADVISE => {
            post(WM_DDE_ACK, PackDDElParam(WM_DDE_ACK, 0, lp >> 16));
            0
        }
        WM_DDE_TERMINATE => {
            post(WM_DDE_TERMINATE, 0);
            crate::user32::DestroyWindow(h as u32);
            0
        }
        _ => crate::wnd::def_window_proc(h, m, wp, lp),
    }
}

/// A request's answer: "Groups" lists the groups (one a line), a group
/// its line `"name",path,items`.
fn request(item: &[u8]) -> Option<Vec<u8>> {
    let groups = groups();
    if item.eq_ignore_ascii_case(b"Groups") || item.eq_ignore_ascii_case(b"PROGMAN") {
        let mut t = Vec::new();
        for g in &groups {
            t.extend_from_slice(g);
            t.extend_from_slice(b"\r\n");
        }
        return Some(t);
    }
    let g = groups.iter().find(|g| g.eq_ignore_ascii_case(item))?;
    Some([b"\"", &g[..], b"\",", &group_file(g)[..], b",0\r\n"].concat())
}

// ---- The command language ----

/// Parse `[Command(arg, "arg", ...)][...]` and run each command; false
/// when one fails.
pub fn execute(text: &[u8]) -> bool {
    let mut ok = true;
    let mut i = 0;
    while i < text.len() {
        if text[i] != b'[' {
            i += 1;
            continue;
        }
        i += 1;
        let start = i;
        while i < text.len() && (text[i].is_ascii_alphanumeric() || text[i] == b'_') {
            i += 1;
        }
        let name = text[start..i].to_vec();
        let mut args: Vec<Vec<u8>> = Vec::new();
        while i < text.len() && text[i] == b' ' {
            i += 1;
        }
        if i < text.len() && text[i] == b'(' {
            i += 1;
            let mut cur = Vec::new();
            let mut quoted = false;
            while i < text.len() {
                let c = text[i];
                i += 1;
                match c {
                    b'"' if quoted && text.get(i) == Some(&b'"') => {
                        cur.push(b'"');
                        i += 1;
                    }
                    b'"' => quoted = !quoted,
                    b',' if !quoted => args.push(core::mem::take(&mut cur)),
                    b')' if !quoted => break,
                    _ => cur.push(c),
                }
            }
            args.push(cur);
        }
        while i < text.len() && text[i] != b']' {
            i += 1;
        }
        i += 1;
        let args: Vec<Vec<u8>> = args.into_iter().map(|a| trim(&a).to_vec()).collect();
        ok &= command(&name, &args);
    }
    ok
}

fn trim(s: &[u8]) -> &[u8] {
    let a = s.iter().position(|&c| c != b' ').unwrap_or(s.len());
    let b = s.iter().rposition(|&c| c != b' ').map_or(a, |i| i + 1);
    &s[a..b]
}

fn command(name: &[u8], args: &[Vec<u8>]) -> bool {
    let arg = |i: usize| args.get(i).map_or(&b""[..], |a| &a[..]);
    let is = |n: &[u8]| name.eq_ignore_ascii_case(n);
    if is(b"CreateGroup") {
        let g = arg(0);
        if g.is_empty() {
            return false;
        }
        add_group(g);
        create_folder(g);
        *CURRENT.get() = g.to_vec();
        true
    } else if is(b"ShowGroup") {
        let g = arg(0);
        if groups().iter().any(|x| x.eq_ignore_ascii_case(g)) {
            *CURRENT.get() = g.to_vec();
        }
        true
    } else if is(b"AddItem") {
        let cmd = arg(0);
        if cmd.is_empty() {
            return false;
        }
        add_item(cmd, arg(1), arg(2), arg(6));
        true
    } else if is(b"DeleteGroup") {
        let g = arg(0).to_vec();
        destroy(&folder_id(&g));
        remove_group(&g);
        true
    } else if is(b"DeleteItem") || is(b"ReplaceItem") {
        let g = CURRENT.get().clone();
        destroy(&item_id(&g, arg(0)));
        true
    } else {
        // Reload, ExitProgman...: nothing to do.
        is(b"Reload") || is(b"ExitProgman")
    }
}

// ---- PROGMAN.INI (WIN16's) ----

/// GetPrivateProfileStringA (W32KERN's) of PROGMAN.INI: None if absent.
fn get(sec: &[u8], key: &[u8]) -> Option<Vec<u8>> {
    let mut b = [0u8; 260];
    let (s, k, f) = (crate::z(sec), crate::z(key), crate::z(INI));
    let n = crate::kern::private_profile_string(s.as_ptr(), k.as_ptr(), f.as_ptr(), &mut b)?;
    (n > 0).then(|| b[..n].to_vec())
}

fn write(sec: &[u8], key: &[u8], value: Option<&[u8]>) {
    // (WIN16 makes C:\WINDOWS when a Windows task starts: maybe none has.)
    let d = crate::z(WINDOWS_DIR);
    unsafe { os2::DosCreateDir(d.as_ptr(), core::ptr::null_mut()) };
    let (s, k, f) = (crate::z(sec), crate::z(key), crate::z(INI));
    let v = value.map(crate::z);
    crate::kern::write_private_profile_string(s.as_ptr(), k.as_ptr(), v.as_ref().map_or(core::ptr::null(), |v| v.as_ptr()), f.as_ptr());
}

fn groups() -> Vec<Vec<u8>> {
    let mut v = Vec::new();
    for n in 1..100 {
        if let Some(file) = get(b"Groups", alloc::format!("Group{n}").as_bytes())
            && let Some(name) = get(b"Group Names", &file)
        {
            v.push(name);
        }
    }
    v
}

/// The group's file, as Program Manager names it (C:\WINDOWS\NAME.GRP).
fn group_file(g: &[u8]) -> Vec<u8> {
    let stem: Vec<u8> = g.iter().filter(|c| c.is_ascii_alphanumeric()).take(8).map(|c| c.to_ascii_uppercase()).collect();
    [WINDOWS_DIR, b"\\", if stem.is_empty() { b"GROUP" } else { &stem[..] }, b".GRP"].concat()
}

fn add_group(g: &[u8]) {
    if groups().iter().any(|x| x.eq_ignore_ascii_case(g)) {
        return;
    }
    let file = group_file(g);
    let n = (1..100).find(|n| get(b"Groups", alloc::format!("Group{n}").as_bytes()).is_none()).unwrap_or(99);
    write(b"Groups", alloc::format!("Group{n}").as_bytes(), Some(&file));
    write(b"Group Names", &file, Some(g));
}

fn remove_group(g: &[u8]) {
    let file = group_file(g);
    for n in 1..100 {
        let key = alloc::format!("Group{n}");
        if get(b"Groups", key.as_bytes()).is_some_and(|f| f.eq_ignore_ascii_case(&file)) {
            write(b"Groups", key.as_bytes(), None);
        }
    }
    write(b"Group Names", &file, None);
}

// ---- The Workplace Shell ----

/// A PMWP entry point (PMWP is loaded when first needed).
fn wp(ord: u32) -> usize {
    static MODULE: Global<u32> = Global::new(0);
    let m = MODULE.get();
    if *m == 0 {
        let mut fail = [0u8; 32];
        if unsafe { os2::DosLoadModule(fail.as_mut_ptr(), 32, b"PMWP\0".as_ptr(), m) } != 0 {
            return 0;
        }
    }
    let mut f = 0usize;
    if unsafe { os2::DosQueryProcAddr(*m, ord, core::ptr::null(), &mut f) } != 0 {
        return 0;
    }
    f
}

const CO_REPLACEIFEXISTS: u32 = 1;
const CO_UPDATEIFEXISTS: u32 = 2;

/// WinCreateObject(class, title, setup, location, flags).
fn create_object(class: &[u8], title: &[u8], setup: &[u8], location: &[u8], flags: u32) -> u32 {
    let f = wp(281);
    if f == 0 {
        return 0;
    }
    let f: extern "C" fn(*const u8, *const u8, *const u8, *const u8, u32) -> u32 = unsafe { core::mem::transmute(f) };
    let (c, t, s, l) = (crate::z(class), crate::z(title), crate::z(setup), crate::z(location));
    f(c.as_ptr(), t.as_ptr(), s.as_ptr(), l.as_ptr(), flags)
}

/// WinDestroyObject(WinQueryObject(id)).
fn destroy(id: &[u8]) {
    let (q, d) = (wp(252), wp(251));
    if q == 0 || d == 0 {
        return;
    }
    let q: extern "C" fn(*const u8) -> u32 = unsafe { core::mem::transmute(q) };
    let d: extern "C" fn(u32) -> u32 = unsafe { core::mem::transmute(d) };
    let z = crate::z(id);
    let h = q(z.as_ptr());
    if h != 0 {
        d(h);
    }
}

/// Object IDs (WIN16's): <W16_GROUP_name>, <W16_ITEM_group_name>.
fn clean(s: &[u8]) -> Vec<u8> {
    s.iter().map(|&c| if c.is_ascii_alphanumeric() { c.to_ascii_uppercase() } else { b'_' }).collect()
}

fn folder_id(g: &[u8]) -> Vec<u8> {
    [b"<W16_GROUP_", &clean(g)[..], b">"].concat()
}

fn item_id(g: &[u8], name: &[u8]) -> Vec<u8> {
    [b"<W16_ITEM_", &clean(g)[..], b"_", &clean(name)[..], b">"].concat()
}

/// The group's folder on the desktop (none without a running shell).
fn create_folder(g: &[u8]) -> bool {
    let setup = [b"OBJECTID=", &folder_id(g)[..], b";"].concat();
    create_object(b"WPFolder", g, &setup, b"<WP_DESKTOP>", CO_UPDATEIFEXISTS) != 0
}

/// A program's base name, upper case, no extension.
fn base_name(path: &[u8]) -> Vec<u8> {
    let f = &path[path.iter().rposition(|&c| c == b'\\' || c == b'/' || c == b':').map_or(0, |i| i + 1)..];
    let f = &f[..f.iter().position(|&c| c == b'.').unwrap_or(f.len())];
    f.to_ascii_uppercase()
}

/// AddItem(command line, name, icon path, icon index, x, y, directory):
/// a program object in the current group's folder (or on the desktop).
fn add_item(cmd: &[u8], name: &[u8], icon: &[u8], dir: &[u8]) {
    // A quoted program ("C:\Program Files\X\X.EXE" args).
    let (exe, params) = if cmd.first() == Some(&b'"') {
        match cmd[1..].iter().position(|&c| c == b'"') {
            Some(i) => (&cmd[1..1 + i], trim(&cmd[2 + i..])),
            None => (&cmd[1..], &b""[..]),
        }
    } else {
        match cmd.iter().position(|&c| c == b' ') {
            Some(i) => (&cmd[..i], trim(&cmd[i + 1..])),
            None => (cmd, &b""[..]),
        }
    };
    // The program where Windows would find it (W32KERN's SearchPathA:
    // the Windows directories, the PATH).
    let found = crate::kern::search_path(exe);
    let exe = found.as_deref().unwrap_or(exe);
    let title = if name.is_empty() { base_name(exe) } else { name.to_vec() };
    // The program's own directory unless one is given.
    let dir = if dir.is_empty() { exe[..exe.iter().rposition(|&c| c == b'\\').unwrap_or(0)].to_vec() } else { dir.to_vec() };
    let g = CURRENT.get().clone();
    let mut setup = [b"EXENAME=", exe, b";STARTUPDIR=", &dir[..], b";"].concat();
    if !params.is_empty() {
        setup.extend_from_slice(&[b"PARAMETERS=", params, b";"].concat());
    }
    if !icon.is_empty() && !icon.eq_ignore_ascii_case(exe) {
        setup.extend_from_slice(&[b"ICONFILE=", icon, b";"].concat());
    }
    setup.extend_from_slice(&[b"OBJECTID=", &item_id(&g, &title)[..], b";"].concat());
    if !g.is_empty() && create_object(b"WPProgram", &title, &setup, &folder_id(&g), CO_REPLACEIFEXISTS) != 0 {
        return;
    }
    create_object(b"WPProgram", &title, &setup, b"<WP_DESKTOP>", CO_REPLACEIFEXISTS);
}
