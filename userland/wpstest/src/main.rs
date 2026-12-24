//! Self-checks of the Workplace Shell classes in PMWP.DLL, run with the
//! shell's objects in this process (Rs2WpsStart). Each check prints PASS
//! or FAIL; the last line is "wpstest done: N failure(s)" and the exit
//! code N.
//!
//! `WPSTEST` makes objects (a folder on the desktop, a program, a data
//! file, a shadow), changes, moves and copies them, and checks what was
//! stored. `WPSTEST CHECK`, run as a new process afterwards, wakes them
//! from OS2.INI and their extended attributes, checks them and deletes
//! them. `WPSTEST CLASS dll class` registers a class DLL (one of the
//! Toolkit's samples, built for IBM's PMWP) and makes an object of it.
//! `WPSTEST STARTUP` puts the System Editor in a Startup folder (for
//! PMSHELL to start). `WPSTEST REMOTE`, with PMSHELL running, makes and changes objects
//! on its desktop from this process (a program, a folder and a shadow in
//! it), `WPSTEST SHELLREMOTE` starts PMSHELL first; `WPSTEST REGISTER dll class` registers
//! a class DLL in the running shell and puts an object of it on the desktop.
//! `WPSTEST OLDDESKTOP` marks the desktop as rs2's version 8 and `WPSTEST
//! DUPES`, after the shell has started again, checks that the upgrade made
//! nothing twice. `WPSTEST DOSPROPS` starts PMSHELL, makes a DOS program
//! object with DOS settings (`SET DOS_RMSIZE=512`...), starts it (DOSSET.COM
//! shows what the session got) and opens its settings.

#![no_std]
#![no_main]
#![allow(non_snake_case, static_mut_refs, function_casts_as_integer)]

extern crate alloc;

use alloc::vec::Vec;

use os2::*;

os2::entry!(main);

unsafe extern "C" {
    #[link_name = "PMWP.9100"]
    fn Rs2WpsStart() -> u32;
    #[link_name = "PMWP.281"]
    fn WinCreateObject(class: *const u8, title: *const u8, setup: *const u8, loc: *const u8, flags: u32) -> u32;
    #[link_name = "PMWP.252"]
    fn WinQueryObject(id: *const u8) -> u32;
    #[link_name = "PMWP.250"]
    fn WinSetObjectData(h: u32, setup: *const u8) -> u32;
    #[link_name = "PMWP.251"]
    fn WinDestroyObject(h: u32) -> u32;
    #[link_name = "PMWP.283"]
    fn WinLockupSystem(hab: u32) -> u32;
    #[link_name = "PMWP.282"]
    fn WinUnlockSystem(hab: u32, pw: *const u8) -> u32;
    #[link_name = "PMWIN.829"]
    fn WinQuerySysValue(desk: u32, i: i32) -> i32;
    #[link_name = "PMWIN.873"]
    fn WinSetSysValue(desk: u32, i: i32, v: i32) -> u32;
    #[link_name = "PMSPL.394"]
    fn SplHoldQueue(comp: *const u8, q: *const u8) -> u32;
    #[link_name = "PMSPL.301"]
    fn SplQmOpen(tok: *const u8, n: i32, dop: *const u32) -> u32;
    #[link_name = "PMSPL.302"]
    fn SplQmStartDoc(h: u32, name: *const u8) -> u32;
    #[link_name = "PMSPL.304"]
    fn SplQmWrite(h: u32, n: i32, d: *const u8) -> u32;
    #[link_name = "PMSPL.303"]
    fn SplQmEndDoc(h: u32) -> u32;
    #[link_name = "PMSPL.306"]
    fn SplQmClose(h: u32) -> u32;
    #[link_name = "PMWP.219"]
    fn WinReplaceObjectClass(old: *const u8, new: *const u8, replace: u32) -> u32;
    #[link_name = "PMWP.285"]
    fn WinSaveObject(h: u32, async_: u32) -> u32;
    #[link_name = "PMWP.286"]
    fn WinOpenObject(h: u32, view: u32, flag: u32) -> u32;
    #[link_name = "PMWIN.763"]
    fn WinInitialize(fl: u32) -> u32;
    #[link_name = "PMWIN.716"]
    fn WinCreateMsgQueue(hab: u32, cmsg: i32) -> u32;
    #[link_name = "PMWIN.726"]
    fn WinDestroyMsgQueue(hmq: u32) -> u32;
    #[link_name = "PMWIN.899"]
    fn WinWindowFromID(h: u32, id: u32) -> u32;
    #[link_name = "PMWIN.920"]
    fn WinSendMsg(h: u32, msg: u32, mp1: u32, mp2: u32) -> u32;
    #[link_name = "PMWIN.702"]
    fn WinBeginEnumWindows(h: u32) -> u32;
    #[link_name = "PMWIN.756"]
    fn WinGetNextWindow(e: u32) -> u32;
    #[link_name = "PMWIN.737"]
    fn WinEndEnumWindows(e: u32) -> u32;
    #[link_name = "PMWIN.841"]
    fn WinQueryWindowText(h: u32, cb: i32, buf: *mut u8) -> i32;
    #[link_name = "PMWIN.919"]
    fn WinPostMsg(h: u32, msg: u32, mp1: u32, mp2: u32) -> u32;
    #[link_name = "PMWP.287"]
    fn WinMoveObject(h: u32, dest: u32, flags: u32) -> u32;
    #[link_name = "PMWP.288"]
    fn WinCopyObject(h: u32, dest: u32, flags: u32) -> u32;
    #[link_name = "PMWP.289"]
    fn WinCreateShadow(h: u32, dest: u32, flags: u32) -> u32;
    #[link_name = "PMWP.263"]
    fn WinQueryObjectPath(h: u32, buf: *mut u8, cb: u32) -> u32;
    #[link_name = "PMWP.262"]
    fn WinQueryActiveDesktopPathname(buf: *mut u8, cb: u32) -> u32;
    #[link_name = "PMWP.200"]
    fn WinRegisterObjectClass(class: *const u8, module: *const u8) -> u32;
    #[link_name = "PMWP.201"]
    fn WinDeregisterObjectClass(class: *const u8) -> u32;
    #[link_name = "PMWP.205"]
    fn WinEnumObjectClasses(buf: *mut u8, size: *mut u32) -> u32;
    #[link_name = "PMWP.24"]
    fn WPObjectNewClass(major: i32, minor: i32) -> usize;
    #[link_name = "PMWP.23"]
    static WPObjectClassData: [usize; 2];
    #[link_name = "PMWP.323"]
    static M_WPObjectClassData: [usize; 2];
    #[link_name = "SOM.61"]
    fn somResolveByName(obj: usize, name: *const u8) -> usize;
    #[link_name = "SOM.82"]
    fn somGetClassFromMToken(token: usize) -> usize;
    #[link_name = "PMSHAPI.9000"]
    fn PrfCreateGroup(hini: u32, title: *const u8, vis: u32) -> u32;
    #[link_name = "PMSHAPI.109"]
    fn PrfAddProgram(hini: u32, details: *const u32, group: u32) -> u32;
    #[link_name = "PMSHAPI.106"]
    fn PrfDestroyGroup(hini: u32, group: u32) -> u32;
    #[link_name = "PMSHAPI.118"]
    fn PrfWriteProfileData(hini: u32, app: *const u8, key: *const u8, buf: *const u8, len: u32) -> u32;
    #[link_name = "PMSHAPI.117"]
    fn PrfQueryProfileData(hini: u32, app: *const u8, key: *const u8, buf: *mut u8, len: *mut u32) -> u32;
}

const HINI_USER: u32 = 0xffff_ffff;
const CO_REPLACEIFEXISTS: u32 = 1;

static mut FAILS: u32 = 0;

fn check(name: &str, ok: bool) {
    if ok {
        println!("PASS {}", name);
    } else {
        println!("FAIL {}", name);
        unsafe { FAILS += 1 };
    }
}

fn z(s: &[u8]) -> Vec<u8> {
    let mut v = s.to_vec();
    v.push(0);
    v
}

fn cstr(p: *const u8) -> Vec<u8> {
    if p.is_null() {
        return Vec::new();
    }
    let mut n = 0;
    while unsafe { *p.add(n) } != 0 {
        n += 1;
    }
    unsafe { core::slice::from_raw_parts(p, n) }.to_vec()
}

fn s(b: &[u8]) -> &str {
    core::str::from_utf8(b).unwrap_or("?")
}

fn create(class: &[u8], title: &[u8], setup: &[u8], loc: &[u8]) -> u32 {
    let (c, t, st, l) = (z(class), z(title), z(setup), z(loc));
    unsafe { WinCreateObject(c.as_ptr(), t.as_ptr(), st.as_ptr(), l.as_ptr(), CO_REPLACEIFEXISTS) }
}

fn query(id: &[u8]) -> u32 {
    let i = z(id);
    unsafe { WinQueryObject(i.as_ptr()) }
}

/// The object a handle stands for (M_WPObject::wpclsObjectFromHandle on
/// WPObject's class).
fn object(h: u32) -> usize {
    let cls = unsafe { WPObjectClassData[0] };
    let p = unsafe { somResolveByName(cls, b"wpclsObjectFromHandle\0".as_ptr()) };
    if p == 0 {
        return 0;
    }
    let f: extern "C" fn(usize, u32) -> usize = unsafe { core::mem::transmute(p) };
    f(cls, h)
}

/// Call a method by name.
fn call(obj: usize, name: &[u8], args: &[usize]) -> usize {
    let n = z(name);
    let p = unsafe { somResolveByName(obj, n.as_ptr()) };
    if p == 0 {
        println!("  (no method {})", s(name));
        return 0;
    }
    unsafe {
        match args.len() {
            0 => core::mem::transmute::<usize, extern "C" fn(usize) -> usize>(p)(obj),
            1 => core::mem::transmute::<usize, extern "C" fn(usize, usize) -> usize>(p)(obj, args[0]),
            2 => core::mem::transmute::<usize, extern "C" fn(usize, usize, usize) -> usize>(p)(obj, args[0], args[1]),
            _ => core::mem::transmute::<usize, extern "C" fn(usize, usize, usize, usize) -> usize>(p)(obj, args[0], args[1], args[2]),
        }
    }
}

fn title(obj: usize) -> Vec<u8> {
    cstr(call(obj, b"wpQueryTitle", &[]) as *const u8)
}

fn path(h: u32) -> Vec<u8> {
    let mut b = [0u8; 260];
    if unsafe { WinQueryObjectPath(h, b.as_mut_ptr(), b.len() as u32) } == 0 {
        return Vec::new();
    }
    cstr(b.as_ptr())
}

fn exists(p: &[u8]) -> bool {
    let z = z(p);
    let mut fs3 = [0u8; 24];
    unsafe { DosQueryPathInfo(z.as_ptr(), 1, fs3.as_mut_ptr(), 24) == 0 }
}

fn ini_has(app: &[u8], key: &[u8]) -> bool {
    let (a, k) = (z(app), z(key));
    let mut buf = [0u8; 512];
    let mut n = buf.len() as u32;
    unsafe { PrfQueryProfileData(HINI_USER, a.as_ptr(), k.as_ptr(), buf.as_mut_ptr(), &mut n) != 0 }
}

fn hex(v: u32) -> Vec<u8> {
    alloc::format!("{:X}", v).into_bytes()
}

/// The objects of a folder (wpQueryContent).
fn contents(folder: usize) -> Vec<usize> {
    let mut v = Vec::new();
    let mut o = call(folder, b"wpQueryContent", &[0, 0]);
    while o != 0 && v.len() < 1000 {
        v.push(o);
        o = call(folder, b"wpQueryContent", &[o, 1]);
    }
    v
}

fn show(what: &str, t: &[Vec<u8>]) {
    let mut line = alloc::string::String::new();
    for x in t {
        line.push_str(s(x));
        line.push_str(" | ");
    }
    println!("  {}: {}", what, line);
}

fn titles(objs: &[usize]) -> Vec<Vec<u8>> {
    objs.iter().map(|&o| title(o)).collect()
}

/// A program object's environment (PROGDETAILS pszEnvironment): its
/// strings, separated by spaces.
fn prog_env(po: usize) -> Vec<u8> {
    let mut buf = [0u8; 512];
    let mut cb = buf.len() as u32;
    if call(po, b"wpQueryProgDetails", &[buf.as_mut_ptr() as usize, &mut cb as *mut u32 as usize]) == 0 {
        return b"?".to_vec();
    }
    let mut q = unsafe { *(buf.as_ptr() as *const u32).add(8) } as *const u8;
    let mut v = Vec::new();
    while !q.is_null() && unsafe { *q } != 0 {
        if !v.is_empty() {
            v.push(b' ');
        }
        let s = cstr(q);
        v.extend_from_slice(&s);
        q = unsafe { q.add(s.len() + 1) };
    }
    v
}

/// File system handles stand for the path OS2.INI gives them: a number
/// the table gave to another path (as a process racing the shell once
/// did: SysOpenObject('C:\MMOS2\SOUNDS') opened the Multimedia Templates
/// folder) finds that path's object, and the object that held it gets a
/// new handle.
fn handle_collision() {
    let (a, b) = (b"C:\\OS2\\HELP", b"C:\\OS2\\DLL");
    let ha = query(a);
    let oa = object(ha);
    check("a folder's handle", ha >> 16 == 3 && oa != 0 && path(ha) == a);
    // Another process gave that number to another path.
    let (app, key, val) = (z(b"PM_Workplace:Handles"), z(&hex(ha & 0xffff)), z(b));
    unsafe { PrfWriteProfileData(HINI_USER, app.as_ptr(), key.as_ptr(), val.as_ptr(), val.len() as u32) };
    let ob = object(ha);
    check("the handle opens the path the table gives it", ob != 0 && ob != oa && title(ob) == b"DLL");
    let ha2 = query(a);
    check("the old holder gets a new handle", ha2 != 0 && ha2 != ha && object(ha2) == oa && path(ha2) == a);
}

fn make() {
    let desk = query(b"<WP_DESKTOP>");
    check("desktop handle", desk >> 16 == 3);
    check("desktop path", path(desk) == b"C:\\DESKTOP");
    let mut b = [0u8; 260];
    let ok = unsafe { WinQueryActiveDesktopPathname(b.as_mut_ptr(), b.len() as u32) } != 0;
    check("WinQueryActiveDesktopPathname", ok && cstr(b.as_ptr()) == b"C:\\DESKTOP");
    let f = create(b"WPFolder", b"Test Folder", b"OBJECTID=<RS2_TESTFLDR>", b"<WP_DESKTOP>");
    check("folder made", f >> 16 == 3);
    let fp = path(f);
    check("folder directory", !fp.is_empty() && exists(&fp));
    check("folder by ID", query(b"<RS2_TESTFLDR>") == f);
    let p = create(b"WPProgram", b"Editor", b"EXENAME=C:\\OS2\\E.EXE;PARAMETERS=README;OBJECTID=<RS2_TESTPGM>", b"<RS2_TESTFLDR>");
    check("program made (abstract handle)", p >> 16 == 2);
    check("program in OS2.INI", ini_has(b"PM_Abstract:Objects", &hex(p & 0xffff)));
    check("folder content in OS2.INI", ini_has(b"PM_Abstract:FldrContent", &hex(f)));
    check("program by ID", query(b"<RS2_TESTPGM>") == p);
    let po = object(p);
    check("program object", po != 0);
    check("program title", title(po) == b"Editor");
    // wpScanSetupString (IBM's ShlScanSetupString): case-insensitive key,
    // '^;' in a value, the size with the NUL, a NULL buffer asks for it,
    // too small a buffer fails. UltiMail's objects read MAILTYPE so.
    {
        let p = unsafe { somResolveByName(po, b"wpScanSetupString\0".as_ptr()) };
        let scan: Option<extern "C" fn(usize, *const u8, *const u8, *mut u8, *mut u32) -> u32> = if p == 0 { None } else { Some(unsafe { core::mem::transmute(p) }) };
        let setup = b"OBJECTID=<X>;mailtype=2;NOTE=a^;b;EMPTY=;\0";
        let mut v = [0u8; 16];
        let mut cb = 16u32;
        let ok = scan.is_some_and(|f| f(po, setup.as_ptr(), b"MAILTYPE\0".as_ptr(), v.as_mut_ptr(), &mut cb) != 0) && &v[..2] == b"2\0" && cb == 2;
        let mut cb2 = 16u32;
        let esc = scan.is_some_and(|f| f(po, setup.as_ptr(), b"NOTE\0".as_ptr(), v.as_mut_ptr(), &mut cb2) != 0) && &v[..4] == b"a;b\0" && cb2 == 4;
        let mut cb3 = 0u32;
        let size = scan.is_some_and(|f| f(po, setup.as_ptr(), b"NOTE\0".as_ptr(), core::ptr::null_mut(), &mut cb3) != 0) && cb3 == 4;
        let mut cb4 = 2u32;
        let small = scan.is_some_and(|f| f(po, setup.as_ptr(), b"NOTE\0".as_ptr(), v.as_mut_ptr(), &mut cb4) == 0);
        let mut cb5 = 16u32;
        let none = scan.is_some_and(|f| f(po, setup.as_ptr(), b"EMPTY\0".as_ptr(), v.as_mut_ptr(), &mut cb5) == 0 && f(po, setup.as_ptr(), b"MAIL\0".as_ptr(), v.as_mut_ptr(), &mut cb5) == 0);
        check("wpScanSetupString: a key's value, ^; in it, the size, too small a buffer, empty and partial keys", ok && esc && size && small && none);
    }
    let mut buf = [0u8; 512];
    let mut cb = buf.len() as u32;
    let ok = call(po, b"wpQueryProgDetails", &[buf.as_mut_ptr() as usize, &mut cb as *mut u32 as usize]) != 0;
    let w = buf.as_ptr() as *const u32;
    check("program details", ok && cstr(unsafe { *w.add(4) } as *const u8) == b"C:\\OS2\\E.EXE" && cstr(unsafe { *w.add(5) } as *const u8) == b"README");
    let t = z(b"TITLE=Edit 2;NODELETE=NO");
    check("WinSetObjectData", unsafe { WinSetObjectData(p, t.as_ptr()) } != 0 && title(po) == b"Edit 2");
    // rs2's Compatibility page: RS2COLORS=256 gives the program a
    // 256-colour display, through its environment.
    check("program sees the display's colours", prog_env(po).is_empty());
    let t = z(b"RS2COLORS=256");
    check("RS2COLORS=256 in the program's environment", unsafe { WinSetObjectData(p, t.as_ptr()) } != 0 && prog_env(po) == b"RS2COLORS=256");
    let t = z(b"RS2COLORS=DEFAULT");
    unsafe { WinSetObjectData(p, t.as_ptr()) };
    check("RS2COLORS=DEFAULT", prog_env(po).is_empty());
    let t = z(b"RS2COLORS=256");
    unsafe { WinSetObjectData(p, t.as_ptr()) };
    let d = create(b"WPDataFile", b"notes.txt", b"", b"<RS2_TESTFLDR>");
    check("data file made", d >> 16 == 3 && exists(&path(d)));
    // A Windows shortcut shows no .lnk, and keeps it when it is renamed or
    // made anew.
    let l = create(b"WPDataFile", b"My Program.lnk", b"", b"<RS2_TESTFLDR>");
    let lo = object(l);
    // (A volume with short names only keeps the long one in .LONGNAME.)
    let is_lnk = |p: &[u8]| p.to_ascii_uppercase().ends_with(b".LNK");
    check("a shortcut's title has no .lnk", l != 0 && title(lo) == b"My Program" && is_lnk(&path(l)));
    let t = z(b"TITLE=Other v1.2");
    let ok = unsafe { WinSetObjectData(l, t.as_ptr()) } != 0;
    let lp = path(l);
    check("a renamed shortcut keeps its .lnk", ok && title(lo) == b"Other v1.2" && is_lnk(&lp) && exists(&lp));
    let t = z(b"TITLE=Third.LNK");
    let ok = unsafe { WinSetObjectData(l, t.as_ptr()) } != 0;
    check("... and gets no second one", ok && title(lo) == b"Third" && is_lnk(&path(l)) && !path(l).to_ascii_uppercase().ends_with(b".LNK.LNK"));
    unsafe { WinDestroyObject(l) };
    let fo = object(f);
    let c = titles(&contents(fo));
    check("folder content", c.iter().any(|t| t == b"Edit 2") && c.iter().any(|t| t == b"notes.txt"));
    let sh = unsafe { WinCreateShadow(p, desk, 0) };
    check("shadow made", sh >> 16 == 2);
    check("shadow shows the program's title", title(object(sh)) == b"Edit 2");
    let m = unsafe { WinMoveObject(p, desk, 0) };
    check("program moved to the desktop", m == p && ini_has(b"PM_Abstract:FldrContent", &hex(desk)));
    let cp = unsafe { WinCopyObject(d, desk, 0) };
    if cp >> 16 != 3 || !exists(b"C:\\DESKTOP\\notes.txt") {
        println!("  copy: {:x}, desktop has notes.txt: {}", cp, exists(b"C:\\DESKTOP\\notes.txt"));
    }
    check("data file copied", cp >> 16 == 3 && exists(b"C:\\DESKTOP\\notes.txt"));
    let sub = create(b"WPFolder", b"Sub", b"", b"<RS2_TESTFLDR>");
    check("subfolder", sub != 0 && exists(&path(sub)));
    // A title that cannot be a file name keeps its characters (the Open
    // Watcom installer's "Open Watcom C/C++" folder).
    let ow = create(b"WPFolder", b"Tools C/C++", b"", b"<RS2_TESTFLDR>");
    let fp = path(ow);
    let cut = fp.iter().rposition(|&c| c == b'\\').unwrap_or(0);
    let (dir, name) = (&fp[..cut], fp.get(cut + 1..).unwrap_or_default());
    check("folder title with a slash", ow != 0 && title(object(ow)) == b"Tools C/C++" && long_name(dir, name) == b"Tools C/C++");
    let cls = unsafe { WPObjectNewClass(1, 2) };
    check("WPObjectNewClass", cls != 0 && cls == unsafe { WPObjectClassData[0] });
    let title_tok = unsafe { WPObjectClassData[1] };
    check("WPObjectClassData's first token is WPObject's", unsafe { somGetClassFromMToken(title_tok) } == cls);
    let mut size = 0u32;
    unsafe { WinEnumObjectClasses(core::ptr::null_mut(), &mut size) };
    let mut eb = alloc::vec![0u8; size as usize];
    check("WinEnumObjectClasses", unsafe { WinEnumObjectClasses(eb.as_mut_ptr(), &mut size) } != 0);
    let _ = unsafe { M_WPObjectClassData[0] };
    new_classes();
    start_error();
}

/// The text the shell's "cannot start" box showed (start_error's watcher).
static mut BOX_TEXT: Vec<u8> = Vec::new();

fn window_text(h: u32) -> Vec<u8> {
    let mut b = [0u8; 200];
    let n = unsafe { WinQueryWindowText(h, 200, b.as_mut_ptr()) };
    b[..n.max(0) as usize].to_vec()
}

/// Waits (10 s at most) for the shell's message box, keeps its texts and
/// presses OK (WM_COMMAND MBID_OK).
unsafe extern "C" fn box_watcher(_: u32) {
    unsafe { WinInitialize(0) };
    for _ in 0..1000 {
        let e = unsafe { WinBeginEnumWindows(1) };
        let mut found = 0;
        loop {
            let h = unsafe { WinGetNextWindow(e) };
            if h == 0 {
                break;
            }
            if window_text(h) == b"Workplace Shell" {
                found = h;
                break;
            }
        }
        unsafe { WinEndEnumWindows(e) };
        if found != 0 {
            let mut all = Vec::new();
            let c = unsafe { WinBeginEnumWindows(found) };
            loop {
                let k = unsafe { WinGetNextWindow(c) };
                if k == 0 {
                    break;
                }
                all.extend_from_slice(&window_text(k));
                all.push(b'|');
            }
            unsafe { WinEndEnumWindows(c) };
            unsafe { BOX_TEXT = all };
            unsafe { WinPostMsg(found, 0x20, 1, 1) };
            return;
        }
        unsafe { DosSleep(10) };
    }
}

/// Opening a program object whose program cannot start shows why (as
/// IBM's shell does) instead of nothing.
fn start_error() {
    let p = create(b"WPProgram", b"Missing", b"EXENAME=C:\\NOSUCH\\MISSING.EXE", b"<RS2_TESTFLDR>");
    check("program object for a missing program", p >> 16 == 2);
    // The message box needs a message queue on this thread, as the
    // shell's has.
    let hab = unsafe { WinInitialize(0) };
    let hmq = unsafe { WinCreateMsgQueue(hab, 0) };
    let mut tid = 0;
    unsafe { DosCreateThread(&mut tid, box_watcher, 0, 0, 65536) };
    unsafe { WinOpenObject(p, 0, 0) };
    unsafe { WinDestroyMsgQueue(hmq) };
    let t = unsafe { BOX_TEXT.clone() };
    check(
        "opening it shows \"Cannot start the program\" with the error",
        t.windows(47).any(|w| w == b"Cannot start the program C:\\NOSUCH\\MISSING.EXE.") && t.len() > 50,
    );
    unsafe { WinDestroyObject(p) };
}

fn class_title(o: usize) -> Vec<u8> {
    let cls = call(o, b"somGetClass", &[]);
    cstr(call(cls, b"wpclsQueryTitle", &[]) as *const u8)
}

/// The Shredder, System, System Clock, Network and Printer classes, the
/// confirmations, deleting folders with their contents, use lists, open
/// behavior, types and associations.
fn new_classes() {
    let c = call(object(query(b"<WP_DESKTOP>")), b"wpQueryConfirmations", &[]);
    check("wpQueryConfirmations: delete and folder delete on, copy/move off (IBM's defaults)", c & 0x13 == 0x03);

    // A folder with a file and a program in it goes as a whole
    // (wpDelete without confirmations: wpDeleteContents, then itself).
    let df = create(b"WPFolder", b"Delete Test", b"", b"<WP_DESKTOP>");
    let dfp = path(df);
    create(b"WPDataFile", b"inside.txt", b"", &dfp);
    let dp = create(b"WPProgram", b"Inside", b"EXENAME=C:\\OS2\\E.EXE", &dfp);
    check("folder with contents made", df != 0 && dp >> 16 == 2 && exists(&[&dfp[..], b"\\inside.txt"].concat()));
    check("wpDelete(folder) deletes it and its contents", call(object(df), b"wpDelete", &[0]) == 1);
    check("... its directory and its program are gone", !exists(&dfp) && !ini_has(b"PM_Abstract:Objects", &hex(dp & 0xffff)));

    let sh = create(b"WPShredder", b"Test Shredder", b"OBJECTID=<RS2_TESTSHRED>", b"<WP_DESKTOP>");
    let so = object(sh);
    check("WPShredder object", sh >> 16 == 2 && so != 0 && class_title(so) == b"Shredder");
    check("the Shredder opens its settings", call(so, b"wpQueryDefaultView", &[]) == 2);
    check("WPShredder deleted", unsafe { WinDestroyObject(sh) } != 0);

    for (class, t) in [(&b"WPClock"[..], &b"System Clock"[..]), (b"WPSystem", b"System")] {
        let h = create(class, b"Test", b"", b"<WP_DESKTOP>");
        let o = object(h);
        check(&alloc::format!("{} object ({})", s(class), s(t)), h != 0 && o != 0 && class_title(o) == t);
        if class == b"WPSystem" {
            // The settings go to PM (SV_ANIMATION...) as well.
            unsafe { WinInitialize(0) };
            system_settings(o);
        }
        unsafe { WinDestroyObject(h) };
    }
    desktop_settings();

    // WPPRINT's Spooler: its settings are its view, with IBM's methods.
    let sp = create(b"WPSpool", b"Test Spooler", b"", b"<WP_DESKTOP>");
    let so = object(sp);
    check("WPSpool object", sp >> 16 == 2 && so != 0 && somres(so, b"wpAddSetPathPage") != 0 && somres(so, b"wpAddSetPriorityPage") != 0);
    check("the Spooler opens its settings", call(so, b"wpQueryDefaultView", &[]) == 2);
    unsafe { WinDestroyObject(sp) };

    let n = create(b"WPNetwork", b"Test Network", b"", b"<RS2_TESTFLDR>");
    check("WPNetwork: a folder", n >> 16 == 3 && exists(&path(n)) && class_title(object(n)) == b"Network");
    unsafe { WinDestroyObject(n) };

    let pr = create(b"WPPrinter", b"Test Printer", b"QUEUENAME=TESTQ;OBJECTID=<RS2_TESTPRN>", b"<WP_DESKTOP>");
    let mut q = [0u8; 64];
    check("WPPrinter object with its queue name", pr >> 16 == 2 && call(object(pr), b"wpQueryPrinterName", &[q.as_mut_ptr() as usize]) != 0 && cstr(q.as_ptr()) == b"TESTQ");

    // Use lists: wpAllocMem's blocks are USAGE_MEMORY items.
    let po = object(query(b"<RS2_TESTPGM>"));
    let mem = call(po, b"wpAllocMem", &[100, 0]);
    check("wpAllocMem", mem != 0);
    check("wpFindUseItem finds its USAGE_MEMORY item", call(po, b"wpFindUseItem", &[1, 0]) == mem - 12);
    check("wpFreeMem", call(po, b"wpFreeMem", &[mem]) == 1 && call(po, b"wpFindUseItem", &[1, 0]) == 0);
    let mut item = [5u32, 0, 0x6500, 0x1234, 0, 0, 0];
    check("wpAddToObjUseList (an open view)", call(po, b"wpAddToObjUseList", &[item.as_mut_ptr() as usize]) == 1 && call(po, b"wpFindUseItem", &[5, 0]) == item.as_ptr() as usize);
    check("wpDeleteFromObjUseList", call(po, b"wpDeleteFromObjUseList", &[item.as_mut_ptr() as usize]) == 1 && call(po, b"wpFindUseItem", &[5, 0]) == 0);

    let cc = z(b"CCVIEW=YES");
    check("CCVIEW=YES: wpQueryConcurrentView is CCVIEW_ON", unsafe { WinSetObjectData(query(b"<RS2_TESTPGM>"), cc.as_ptr()) } != 0 && call(po, b"wpQueryConcurrentView", &[]) == 1);

    // Types (.TYPE) and associations (PMWP_ASSOC_TYPE, PMWP_ASSOC_FILTER).
    let f = query(b"<RS2_TESTFLDR>");
    let d = create(b"WPDataFile", b"typed.c", b"", &path(f));
    let dobj = object(d);
    let tz = z(b"Plain Text\nC Code");
    check("wpSetType", call(dobj, b"wpSetType", &[tz.as_ptr() as usize, 0]) != 0);
    check("wpQueryType", cstr(call(dobj, b"wpQueryType", &[]) as *const u8) == b"Plain Text\nC Code");
    let at = z(b"C Code");
    let af = z(b"*.XYZ");
    check("wpSetAssociationType/Filter", call(po, b"wpSetAssociationType", &[at.as_ptr() as usize]) != 0 && call(po, b"wpSetAssociationFilter", &[af.as_ptr() as usize]) != 0);
    check("wpQueryAssociationType", cstr(call(po, b"wpQueryAssociationType", &[]) as *const u8) == b"C Code");
    check("wpQueryAssociationFilter", cstr(call(po, b"wpQueryAssociationFilter", &[]) as *const u8) == b"*.XYZ");
    let none = z(b"");
    call(po, b"wpSetAssociationType", &[none.as_ptr() as usize]);
    call(po, b"wpSetAssociationFilter", &[none.as_ptr() as usize]);
    check("associations removed", call(po, b"wpQueryAssociationType", &[]) == 0 && !ini_has(b"PMWP_ASSOC_FILTER", b"*.XYZ"));
    unsafe { WinDestroyObject(d) };
}

/// M_WPSystem's wpclsQuerySetting/wpclsSetSetting: set, read back, as
/// WPCONFIG keeps them in OS2.INI's PM_ControlPanel, and the defaults
/// put back.
fn system_settings(o: usize) {
    let cls = call(o, b"somGetClass", &[]);
    let get = |name: &[u8]| -> Option<u32> {
        let (n, mut v) = (z(name), 0u32);
        (call(cls, b"wpclsQuerySetting", &[n.as_ptr() as usize, &mut v as *mut u32 as usize, 4]) == 4).then_some(v)
    };
    let set = |name: &[u8], v: u32| -> bool {
        let n = z(name);
        call(cls, b"wpclsSetSetting", &[n.as_ptr() as usize, &v as *const u32 as usize]) != 0
    };
    let ini = |key: &[u8]| -> Vec<u8> {
        let (a, k) = (z(b"PM_ControlPanel"), z(key));
        let mut buf = [0u8; 16];
        let mut n = 16u32;
        if unsafe { PrfQueryProfileData(HINI_USER, a.as_ptr(), k.as_ptr(), buf.as_mut_ptr(), &mut n) } == 0 {
            return Vec::new();
        }
        buf[..n as usize].iter().copied().take_while(|&c| c != 0).collect()
    };
    // NAMECLASH_RENAME, NAMECLASH_PROMPT (wpsystem.h).
    check("wpclsSetSetting NameClash rename", set(b"NameClash", 2) && get(b"NameClash") == Some(2) && ini(b"NameClash") == b"2");
    check("wpclsSetSetting NameClash prompt", set(b"NameClash", 0x10) && get(b"NameClash") == Some(0x10));
    check("wpclsSetSetting LogoDisplayTime", set(b"LogoDisplayTime", 3500) && get(b"LogoDisplayTime") == Some(3500) && ini(b"LogoDisplayTime") == b"3500");
    check("LogoDisplayTime indefinite (-1)", set(b"LogoDisplayTime", u32::MAX) && get(b"LogoDisplayTime") == Some(u32::MAX));
    check("LOGO_DEFAULT is 2000 ms", set(b"LogoDisplayTime", (-2i32) as u32) && get(b"LogoDisplayTime") == Some(2000));
    check("PrintScreen off and on (SV_PRINTSCREEN too)", set(b"PrintScreen", 0) && get(b"PrintScreen") == Some(0) && unsafe { WinQuerySysValue(1, 97) } == 0 && set(b"PrintScreen", 1) && unsafe { WinQuerySysValue(1, 97) } == 1);
    check("Animation off and on (SV_ANIMATION too)", set(b"Animation", 0) && unsafe { WinQuerySysValue(1, 93) } == 0 && set(b"Animation", 1) && get(b"Animation") == Some(1));
    check("MinButtonAppearance hide (MinButtonType 1)", set(b"MinButtonAppearance", 1) && get(b"MinButtonAppearance") == Some(1) && ini(b"MinButtonType") == b"1");
    check("MinButtonAppearance minimize", set(b"MinButtonAppearance", 2) && get(b"MinButtonAppearance") == Some(2));
    check("MinButtonBehavior hide, then viewer (HiddenMinWindows)", set(b"MinButtonBehavior", 1) && ini(b"HiddenMinWindows") == b"1" && set(b"MinButtonBehavior", 2) && get(b"MinButtonBehavior") == Some(2));
    check("an unknown setting", get(b"NoSuchSetting").is_none());

    // Folder menus and menu bars (WPCONFIG keeps them in PM_Workplace as
    // text).
    let pw = |key: &[u8]| -> Vec<u8> {
        let (a, k) = (z(b"PM_Workplace"), z(key));
        let mut buf = [0u8; 16];
        let mut n = 16u32;
        if unsafe { PrfQueryProfileData(HINI_USER, a.as_ptr(), k.as_ptr(), buf.as_mut_ptr(), &mut n) } == 0 {
            return Vec::new();
        }
        buf[..n as usize].iter().copied().take_while(|&c| c != 0).collect()
    };
    let f = object(query(b"C:\\OS2\\HELP"));
    let desk = object(query(b"<WP_DESKTOP>"));
    check("FolderMenuBar on by default; the desktop has none", get(b"FolderMenuBar") == Some(1) && call(f, b"wpQueryMenuBarVisibility", &[]) == 1 && call(desk, b"wpQueryMenuBarVisibility", &[]) == 0);
    check("FolderMenuBar off (PM_Workplace OFF): folders follow", set(b"FolderMenuBar", 0) && get(b"FolderMenuBar") == Some(0) && pw(b"FolderMenuBar") == b"OFF" && call(f, b"wpQueryMenuBarVisibility", &[]) == 0);
    check("a folder's own menu bar setting wins", call(f, b"wpSetMenuBarVisibility", &[1]) == 1 && call(f, b"wpQueryMenuBarVisibility", &[]) == 1);
    call(f, b"wpSetMenuBarVisibility", &[2]);
    check("FolderMenuBar on again", set(b"FolderMenuBar", 1) && pw(b"FolderMenuBar") == b"ON" && call(f, b"wpQueryMenuBarVisibility", &[]) == 1);
    check("FolderMenus short (PM_Workplace SHORT), then long", set(b"FolderMenus", 0) && pw(b"FolderMenus") == b"SHORT" && call(f, b"wpQueryMenuStyle", &[]) == 0 && set(b"FolderMenus", 1) && call(f, b"wpQueryMenuStyle", &[]) == 1);
    menu_bar_view(f);
}

/// A folder window's menu bar: there when the folder's window opens, its
/// Edit pull-down filled as it drops, gone and back with
/// wpSetMenuBarVisibility.
fn menu_bar_view(f: usize) {
    const FID_MENU: u32 = 0x8005;
    const FID_CLIENT: u32 = 0x8008;
    const MM_QUERYITEM: u32 = 0x0182;
    const MM_QUERYITEMCOUNT: u32 = 0x0184;
    const WM_INITMENU: u32 = 0x0033;
    let hab = unsafe { WinInitialize(0) };
    let hmq = unsafe { WinCreateMsgQueue(hab, 0) };
    // OPEN_CONTENTS
    let frame = call(f, b"wpOpen", &[0, 1, 0]) as u32;
    let bar = unsafe { WinWindowFromID(frame, FID_MENU) };
    check("a folder window has a menu bar", frame != 0 && bar != 0 && unsafe { WinSendMsg(bar, MM_QUERYITEMCOUNT, 0, 0) } == 5);
    // MENUITEM of the Edit pull-down (id 720): its submenu at +8.
    let mut mi = [0u32; 4];
    unsafe { WinSendMsg(bar, MM_QUERYITEM, 720 | 1 << 16, mi.as_mut_ptr() as u32) };
    let sub = mi[2];
    unsafe { WinSendMsg(WinWindowFromID(frame, FID_CLIENT), WM_INITMENU, 720, sub) };
    check("its Edit pull-down is filled as it drops", sub != 0 && unsafe { WinSendMsg(sub, MM_QUERYITEMCOUNT, 0, 0) } == 11);
    call(f, b"wpSetMenuBarVisibility", &[0]);
    let gone = unsafe { WinWindowFromID(frame, FID_MENU) } == 0;
    call(f, b"wpSetMenuBarVisibility", &[2]);
    check("wpSetMenuBarVisibility takes it away and gives it back", gone && unsafe { WinWindowFromID(frame, FID_MENU) } != 0);
    call(f, b"wpClose", &[]);
    unsafe { WinDestroyMsgQueue(hmq) };
}

/// The desktop's lockup and drop settings (WPDesktop's methods, IBM's
/// PM_Lockup record).
fn desktop_settings() {
    let d = object(query(b"<WP_DESKTOP>"));
    check("wpIsCurrentDesktop", d != 0 && call(d, b"wpIsCurrentDesktop", &[]) == 1);
    check("wpSetLockupTimeout 7", call(d, b"wpSetLockupTimeout", &[7]) == 1 && call(d, b"wpQueryLockupTimeout", &[]) == 7);
    check("wpSetLockupTimeout 0 refused", call(d, b"wpSetLockupTimeout", &[0]) == 0 && call(d, b"wpQueryLockupTimeout", &[]) == 7);
    call(d, b"wpSetLockupFullScreen", &[0]);
    call(d, b"wpSetLockupAutoDim", &[0]);
    check("wpSetLockupFullScreen/AutoDim", call(d, b"wpQueryLockupFullScreen", &[]) == 0 && call(d, b"wpQueryLockupAutoDim", &[]) == 0);
    let su = z(b"AUTOLOCKUP=YES;LOCKUPTIMEOUT=12;LOCKUPFULLSCREEN=YES;LOCKUPAUTODIM=YES;LOCKUPBACKGROUND=C:\\OS2\\BITMAP\\LOCK.BMP,T,1");
    check("lockup setup strings", unsafe { WinSetObjectData(query(b"<WP_DESKTOP>"), su.as_ptr()) } != 0
        && call(d, b"wpQueryAutoLockup", &[]) == 1 && call(d, b"wpQueryLockupTimeout", &[]) == 12
        && call(d, b"wpQueryLockupFullScreen", &[]) == 1 && call(d, b"wpQueryLockupAutoDim", &[]) == 1);
    let (a, k) = (z(b"PM_Lockup"), z(b"LockupOptions"));
    let mut rec = [0u8; 64];
    let mut n = 64u32;
    let ok = unsafe { PrfQueryProfileData(HINI_USER, a.as_ptr(), k.as_ptr(), rec.as_mut_ptr(), &mut n) } != 0;
    check("PM_Lockup LockupOptions: IBM's 46 bytes (timeout at +4)", ok && n == 46 && u16::from_le_bytes([rec[4], rec[5]]) == 12 && rec[2] == 1);
    let (mut name, mut mode, mut scale, mut ty, mut color) = (0usize, 0u32, 0u32, 0u32, 0i32);
    let q = somres(d, b"wpQueryLockupBackground");
    let f: extern "C" fn(usize, *mut usize, *mut u32, *mut u32, *mut u32, *mut i32) -> u32 = unsafe { core::mem::transmute(q) };
    f(d, &mut name, &mut mode, &mut scale, &mut ty, &mut color);
    check("wpQueryLockupBackground (tiled image)", q != 0 && cstr(name as *const u8) == b"C:\\OS2\\BITMAP\\LOCK.BMP" && mode == 1 && ty == 2);
    call(d, b"wpSetAutoLockup", &[0]);
    check("wpSetAutoLockup off", call(d, b"wpQueryAutoLockup", &[]) == 0);
    // DO_MOVE, then DO_LINK (create shadow, the default).
    check("wpSetDefaultDropOp move", call(d, b"wpSetDefaultDropOp", &[0x20]) == 1 && call(d, b"wpQueryDefaultDropOp", &[]) == 0x20);
    check("wpSetDefaultDropOp shadow", call(d, b"wpSetDefaultDropOp", &[0x18]) == 1 && call(d, b"wpQueryDefaultDropOp", &[]) == 0x18);
}

fn somres(o: usize, name: &[u8]) -> usize {
    let n = z(name);
    unsafe { somResolveByName(o, n.as_ptr()) }
}

/// A new process: the objects are woken from what was stored.
fn verify() {
    let pr = query(b"<RS2_TESTPRN>");
    let mut q = [0u8; 64];
    check("printer woken with its queue name", pr >> 16 == 2 && call(object(pr), b"wpQueryPrinterName", &[q.as_mut_ptr() as usize]) != 0 && cstr(q.as_ptr()) == b"TESTQ");
    check("printer deleted", unsafe { WinDestroyObject(pr) } != 0);
    let p = query(b"<RS2_TESTPGM>");
    check("program found by ID", p >> 16 == 2);
    let po = object(p);
    check("program woken from OS2.INI", po != 0 && title(po) == b"Edit 2");
    let mut buf = [0u8; 512];
    let mut cb = buf.len() as u32;
    call(po, b"wpQueryProgDetails", &[buf.as_mut_ptr() as usize, &mut cb as *mut u32 as usize]);
    let w = buf.as_ptr() as *const u32;
    check("program details restored", cstr(unsafe { *w.add(4) } as *const u8) == b"C:\\OS2\\E.EXE");
    check("program's colours restored (RS2COLORS=256)", prog_env(po) == b"RS2COLORS=256");
    let desk = query(b"<WP_DESKTOP>");
    let dobj = object(desk);
    let dc = titles(&contents(dobj));
    show("desktop", &dc);
    check("desktop has the program, its shadow and the copy", dc.iter().filter(|t| t.as_slice() == b"Edit 2").count() == 2 && dc.iter().any(|t| t == b"notes.txt"));
    let f = query(b"<RS2_TESTFLDR>");
    let fo = object(f);
    let fc = titles(&contents(fo));
    show("folder", &fc);
    let fp = path(f);
    check("folder has the data file and the subfolder", fc.iter().any(|t| t == b"notes.txt") && fc.iter().any(|t| t == b"Sub"));
    // Clean up: the copies, the shadow, the program, the folder.
    for o in contents(dobj) {
        let t = title(o);
        if t == b"Edit 2" || t == b"notes.txt" {
            call(o, b"wpFree", &[]);
        }
    }
    for o in contents(fo) {
        call(o, b"wpFree", &[]);
    }
    call(fo, b"wpFree", &[]);
    check("cleaned up", !exists(&fp) && query(b"<RS2_TESTPGM>") == 0 && !exists(b"C:\\DESKTOP\\NOTES.TXT"));
}

fn class_dll(args: &[u8]) {
    let mut it = args.split(|&c| c == b' ').filter(|w| !w.is_empty());
    let _ = it.next();
    let (Some(dll), Some(class)) = (it.next(), it.next()) else {
        println!("usage: WPSTEST CLASS dll class");
        return;
    };
    let (c, d) = (z(class), z(dll));
    check("WinRegisterObjectClass", unsafe { WinRegisterObjectClass(c.as_ptr(), d.as_ptr()) } != 0);
    let h = create(class, b"Sample Object", b"", b"<WP_DESKTOP>");
    check("object of the class made", h != 0);
    let o = object(h);
    if o != 0 {
        println!("  title {}", s(&title(o)));
        let cls = call(o, b"somGetClass", &[]);
        let ct = cstr(call(cls, b"wpclsQueryTitle", &[]) as *const u8);
        println!("  class title {}", s(&ct));
        println!("  metaclass {}", s(&cstr(call(cls, b"somGetClassName", &[]) as *const u8)));
        let want: &[u8] = match class {
            b"Car" => b"Car",
            // The compiled sample installs the override that returns its
            // parent's title (the one returning "Text Folder" is unused).
            b"TextFolder" => b"Folder",
            _ => b"Data File",
        };
        check("class title (the DLL's wpclsQueryTitle)", ct == want);
        if class == b"Car" {
            call(o, b"SetSpeed", &[42]);
            check("Car speed", call(o, b"QuerySpeed", &[]) == 42);
        }
        check("deleted", unsafe { WinDestroyObject(h) } != 0);
    }
    unsafe { WinDeregisterObjectClass(c.as_ptr()) };
}

/// `WPSTEST REGISTER dll class`, with PMSHELL running: the class is
/// registered in the shell and an object of it made on its desktop
/// (OBJECTID=<RS2_<CLASS>>), as the Toolkit samples' INSTALL.CMD does.
fn register_remote(args: &[u8]) {
    let mut it = args.split(|&c| c == b' ').filter(|w| !w.is_empty());
    let _ = it.next();
    let (Some(dll), Some(class)) = (it.next(), it.next()) else {
        println!("usage: WPSTEST REGISTER dll class");
        return;
    };
    let (c, d) = (z(class), z(dll));
    check("WinRegisterObjectClass in the shell", unsafe { WinRegisterObjectClass(c.as_ptr(), d.as_ptr()) } != 0);
    let mut id = b"OBJECTID=<RS2_".to_vec();
    id.extend(class.iter().map(|c| c.to_ascii_uppercase()));
    id.push(b'>');
    let h = create(class, class, &id, b"<WP_DESKTOP>");
    check("object of the class on the shell's desktop", h != 0);
}

/// The names in a directory (FILEFINDBUF3: name length at 28, name at 29).
fn dir_names(dir: &[u8]) -> Vec<Vec<u8>> {
    let spec = z(&[dir, b"\\*"].concat());
    let (mut hdir, mut n) = (0xffff_ffffu32, 1u32);
    let mut buf = [0u8; 300];
    let mut out = Vec::new();
    // Directories, hidden and system files too.
    let mut rc = unsafe { os2::DosFindFirst(spec.as_ptr(), &mut hdir, 0x17, buf.as_mut_ptr(), buf.len() as u32, &mut n, 1) };
    while rc == 0 && n == 1 {
        let len = buf[28] as usize;
        out.push(buf[29..29 + len].to_vec());
        rc = unsafe { os2::DosFindNext(hdir, buf.as_mut_ptr(), buf.len() as u32, &mut n) };
    }
    unsafe { os2::DosFindClose(hdir) };
    out
}

/// An extended attribute's value (with its type word), empty without one.
fn ea_value(path: &[u8], ea: &[u8]) -> Vec<u8> {
    let path = z(path);
    let mut gea = [0u8; 40];
    gea[0..4].copy_from_slice(&40u32.to_le_bytes());
    gea[8] = ea.len() as u8;
    gea[9..9 + ea.len()].copy_from_slice(ea);
    let mut fea = alloc::vec![0u8; 4096];
    fea[0..4].copy_from_slice(&4096u32.to_le_bytes());
    let eaop: [u32; 3] = [gea.as_ptr() as u32, fea.as_mut_ptr() as u32, 0];
    // FIL_QUERYEASFROMLIST
    if unsafe { DosQueryPathInfo(path.as_ptr(), 3, eaop.as_ptr() as *mut u8, 12) } != 0 {
        return Vec::new();
    }
    let (cb_name, cb_value) = (fea[9] as usize, u16::from_le_bytes([fea[10], fea[11]]) as usize);
    fea[13 + cb_name..13 + cb_name + cb_value].to_vec()
}

/// `MMPARTS` (a WPSTEST SHELL command, with the shell running): IBM's
/// multimedia classes (MMPARTS.DLL, an IBM file: only where it is
/// installed) registered in the shell, an MMAudio object made on the
/// desktop, a .WAV file woken as MMWAV (its instance filter) and saved
/// with that class; a class whose DLL is missing is refused and the
/// shell goes on.
fn mmparts() {
    let reg = |c: &[u8], d: &[u8]| {
        let (c, d) = (z(c), z(d));
        unsafe { WinRegisterObjectClass(c.as_ptr(), d.as_ptr()) }
    };
    check("a class from a missing DLL is not registered", reg(b"NoSuchClass", b"NOSUCHDL") == 0);
    check("the shell goes on after it", query(b"<WP_DESKTOP>") != 0);
    if reg(b"MMDataFile", b"MMPARTS") == 0 {
        println!("wpstest: MMPARTS.DLL not installed: its checks skipped");
        return;
    }
    check("MMAudio registered", reg(b"MMAudio", b"MMPARTS") != 0);
    check("MMWAV registered", reg(b"MMWAV", b"MMPARTS") != 0);
    let h = create(b"MMAudio", b"MMTest Sound", b"OBJECTID=<RS2_MMTEST>", b"<WP_DESKTOP>");
    check("an MMAudio object on the desktop", h != 0);
    let mut path = [0u8; 260];
    let ok = h != 0 && unsafe { WinQueryObjectPath(h, path.as_mut_ptr(), path.len() as u32) } != 0;
    let p = cstr(path.as_ptr());
    check("its file", ok && !p.is_empty());
    let has = |v: &[u8], n: &[u8]| v.windows(n.len()).any(|w| w == n);
    check("its .CLASSINFO names MMAudio", ok && has(&ea_value(&p, b".CLASSINFO"), b"MMAudio"));
    let wav = b"C:\\MMOS2\\SOUNDS\\DSK_STRT.WAV";
    let hw = query(wav);
    check("a .WAV file's object", hw != 0);
    check("saved", hw != 0 && unsafe { WinSaveObject(hw, 0) } != 0);
    check("as MMWAV (MMWAV's instance filter *.WAV)", has(&ea_value(wav, b".CLASSINFO"), b"MMWAV"));
    check("the MMAudio object deleted", h != 0 && unsafe { WinDestroyObject(h) } != 0);
    // WPBitmap replaced by MMBitmap, as MINSTALL does it: bitmap files
    // wake as MMBitmap.
    let (o, n) = (z(b"WPBitmap"), z(b"MMBitmap"));
    check("MMBitmap registered", reg(b"MMBitmap", b"MMPARTS") != 0);
    check("WinReplaceObjectClass WPBitmap with MMBitmap", unsafe { WinReplaceObjectClass(o.as_ptr(), n.as_ptr(), 1) } != 0);
    let bmp = b"C:\\IBM\\APPS\\DEFAULT.BMP";
    let hb = query(bmp);
    check("a bitmap file's object", hb != 0 && unsafe { WinSaveObject(hb, 0) } != 0);
    check("of the replacing class MMBitmap", has(&ea_value(bmp, b".CLASSINFO"), b"MMBitmap"));
    check("the replacement undone", unsafe { WinReplaceObjectClass(o.as_ptr(), n.as_ptr(), 0) } != 0);
}

/// A file's title: its .LONGNAME EA (EAT_ASCII), else its name.
fn long_name(dir: &[u8], name: &[u8]) -> Vec<u8> {
    let path = z(&[dir, b"\\", name].concat());
    let ea = b".LONGNAME";
    let mut gea = [0u8; 20];
    gea[0..4].copy_from_slice(&20u32.to_le_bytes());
    gea[8] = ea.len() as u8;
    gea[9..9 + ea.len()].copy_from_slice(ea);
    let mut fea = alloc::vec![0u8; 1024];
    fea[0..4].copy_from_slice(&1024u32.to_le_bytes());
    let eaop: [u32; 3] = [gea.as_ptr() as u32, fea.as_mut_ptr() as u32, 0];
    // FIL_QUERYEASFROMLIST
    if unsafe { DosQueryPathInfo(path.as_ptr(), 3, eaop.as_ptr() as *mut u8, 12) } == 0 {
        let (cb_name, cb_value) = (fea[9] as usize, u16::from_le_bytes([fea[10], fea[11]]) as usize);
        let v = &fea[13 + cb_name..13 + cb_name + cb_value];
        if v.len() > 4 && v[0..2] == [0xfd, 0xff] {
            let n = u16::from_le_bytes([v[2], v[3]]) as usize;
            return v[4..4 + n.min(v.len() - 4)].to_vec();
        }
    }
    name.to_vec()
}

/// `WPSTEST OLDDESKTOP`: OS2.INI says the desktop is rs2's version 8, so
/// the next start of the shell makes version 9's objects (the upgrade).
fn old_desktop() {
    let (a, k) = (z(b"PM_Workplace"), z(b"Rs2Desktop"));
    check("Rs2Desktop set to 8", unsafe { PrfWriteProfileData(HINI_USER, a.as_ptr(), k.as_ptr(), b"8\0".as_ptr(), 2) } != 0);
    // Version 8's System object, which version 9 replaces.
    let h = create(b"RS2System", b"System", b"NOCOPY=YES;NODELETE=YES;OBJECTID=<RS2_SYSTEM>", b"<WP_CONFIG>");
    check("an old RS2System object", h >> 16 == 2);
}

/// `WPSTEST DUPES`: after an upgrade, each of the desktop's folders is
/// there once (no "Connections:1" or second Assistance Center).
fn dupes() {
    let names: Vec<Vec<u8>> = dir_names(b"C:\\DESKTOP").iter().map(|n| long_name(b"C:\\DESKTOP", n)).collect();
    for f in [&b"Connections"[..], b"Assistance Center", b"System Setup", b"Templates", b"Programs", b"Command Prompts", b"Startup"] {
        let n = names.iter().filter(|x| x.len() >= f.len() && x[..f.len()].eq_ignore_ascii_case(f)).count();
        check(&alloc::format!("{} once on the desktop ({} found)", s(f), n), n == 1);
    }
    let shred = query(b"<WP_SHRED>");
    check("the Shredder made once (by its object ID)", shred >> 16 == 2);
    check("IBM's System object replaced RS2System", query(b"<WP_SYSTEM>") >> 16 == 2 && query(b"<RS2_SYSTEM>") == 0);
}

/// With the shell in another process (PMSHELL): the calls go there.
fn remote() {
    let h = create(b"WPProgram", b"Remote Test", b"EXENAME=C:\\OS2\\E.EXE;OBJECTID=<RS2_REMOTE>", b"<WP_DESKTOP>");
    check("WinCreateObject in the shell", h >> 16 == 2);
    check("WinQueryObject from the shell", query(b"<RS2_REMOTE>") == h);
    let t = z(b"TITLE=Made Remotely");
    check("WinSetObjectData in the shell", unsafe { WinSetObjectData(h, t.as_ptr()) } != 0);
    check("WinQueryObject <WP_DESKTOP>", query(b"<WP_DESKTOP>") >> 16 == 3);
    // Any class, in a folder named by its object ID: OS/2's Mahjongg puts
    // a shadow of a saved game in its folder (<MAH_FOLDER>) so.
    let f = create(b"WPFolder", b"Remote Folder", b"OBJECTID=<RS2_REMOTEF>", b"<WP_DESKTOP>");
    check("a folder made in the shell", f >> 16 == 3 && query(b"<RS2_REMOTEF>") == f);
    let sh = create(b"WPShadow", b"CONFIG.SYS", b"SHADOWID=C:\\CONFIG.SYS;OBJECTID=<RS2_REMOTES>", b"<RS2_REMOTEF>");
    check("a shadow made in that folder", sh >> 16 == 2 && query(b"<RS2_REMOTES>") == sh);
    let mut path = [0u8; 260];
    let ok = unsafe { WinQueryObjectPath(f, path.as_mut_ptr(), path.len() as u32) } != 0;
    check("the folder's path from the shell", ok && path[0] != 0);
    check("WinDestroyObject of the folder in the shell", unsafe { WinDestroyObject(f) } != 0);
    check("its shadow went with it", query(b"<RS2_REMOTES>") == 0);
    check("WinDestroyObject of the program in the shell", unsafe { WinDestroyObject(h) } != 0);
}

/// `WPSTEST DOSPROPS`: a DOS program object with DOS settings in the
/// running shell, started (its window shows DOSSET's line: RM=512
/// VER=5.0 BREAK=1) and its settings notebook opened.
fn dos_props() {
    let mut res = ResultCodes { code_terminate: 0, code_result: 0 };
    let rc = unsafe { DosExecPgm(core::ptr::null_mut(), 0, 1, b"PMSHELL\0\0".as_ptr(), core::ptr::null(), &mut res, b"C:\\OS2\\PMSHELL.EXE\0".as_ptr()) };
    check("PMSHELL started", rc == 0);
    let mut up = false;
    for _ in 0..120 {
        let mut p: *mut u8 = core::ptr::null_mut();
        if unsafe { DosGetNamedSharedMem(&mut p, b"\\SHAREMEM\\RS2WPS.MEM\0".as_ptr(), 1) } == 0 {
            let (magic, hwnd) = unsafe { ((p as *const u32).read_volatile(), (p.add(4) as *const u32).read_volatile()) };
            unsafe { DosFreeMem(p) };
            if magic == 0x5350_5752 && hwnd != 0 {
                up = true;
                break;
            }
        }
        unsafe { DosSleep(500) };
    }
    check("the shell answers", up);
    if !up {
        return;
    }
    let h = create(
        b"WPProgram",
        b"DOS Settings Test",
        b"EXENAME=C:\\OS2\\MDOS\\COMMAND.COM;PARAMETERS=/K C:\\DOS\\DOSSET.COM;PROGTYPE=WINDOWEDVDM;SET DOS_RMSIZE=512;SET DOS_VERSION=DOSSET.COM,5,0,255;SET DOS_BREAK=1;OBJECTID=<RS2_DOSSET>",
        b"<WP_DESKTOP>",
    );
    check("DOS program object with DOS settings", h != 0);
    let o = z(b"OPEN=DEFAULT");
    check("started", unsafe { WinSetObjectData(h, o.as_ptr()) } != 0);
    unsafe { DosSleep(8000) };
    let o = z(b"OPEN=SETTINGS");
    check("settings opened", unsafe { WinSetObjectData(h, o.as_ptr()) } != 0);
    // Time to change them by hand (or by typed keys), then once more with
    // what was saved.
    unsafe { DosSleep(60000) };
    let o = z(b"OPEN=DEFAULT");
    check("started again", unsafe { WinSetObjectData(h, o.as_ptr()) } != 0);
}

/// `WPSTEST SHELLREMOTE`: start PMSHELL, wait for its desktop, then the REMOTE
/// checks from this process.
fn shell_then_remote() {
    let mut res = ResultCodes { code_terminate: 0, code_result: 0 };
    let rc = unsafe { DosExecPgm(core::ptr::null_mut(), 0, 1, b"PMSHELL\0\0".as_ptr(), core::ptr::null(), &mut res, b"C:\\OS2\\PMSHELL.EXE\0".as_ptr()) };
    check("PMSHELL started", rc == 0);
    // Up when its object server is (\SHAREMEM\RS2WPS.MEM with the magic
    // "RWPS" and the server's window, see pmwp/src/ipc.rs).
    let mut up = false;
    for _ in 0..120 {
        let mut p: *mut u8 = core::ptr::null_mut();
        if unsafe { DosGetNamedSharedMem(&mut p, b"\\SHAREMEM\\RS2WPS.MEM\0".as_ptr(), 1) } == 0 {
            let (magic, hwnd) = unsafe { ((p as *const u32).read_volatile(), (p.add(4) as *const u32).read_volatile()) };
            unsafe { DosFreeMem(p) };
            if magic == 0x5350_5752 && hwnd != 0 {
                up = true;
                break;
            }
        }
        unsafe { DosSleep(500) };
    }
    check("the shell answers", up);
    if up {
        remote();
    }
}

/// The program list on the desktop: a group made with PrfCreateGroup in
/// the user profile is a folder (<PRF_GROUP_hhhhhhhh>) on the desktop, a
/// program added to it a program object in that folder; destroying the
/// group removes both (installers written for OS/2 1.x, as Borland
/// C++'s, make their groups so).
fn program_list() {
    const HINI_USERPROFILE: u32 = 0xffff_ffff;
    let g = unsafe { PrfCreateGroup(HINI_USERPROFILE, b"WPSTEST Group\0".as_ptr(), 0) };
    check("PrfCreateGroup", g != 0);
    let id = |kind: &[u8], h: u32| [b"<PRF_", kind, b"_", alloc::format!("{h:08X}").as_bytes(), b">"].concat();
    let folder = query(&id(b"GROUP", g));
    check("the group is a folder on the desktop", folder != 0 && title(object(folder)) == b"WPSTEST Group");
    let (t, e) = (b"Program from the list\0", b"C:\\OS2\\E.EXE\0");
    let mut d = [0u32; 18];
    d[0] = 72;
    d[1] = 3;
    d[3] = t.as_ptr() as u32;
    d[4] = e.as_ptr() as u32;
    let p = unsafe { PrfAddProgram(HINI_USERPROFILE, d.as_ptr(), g) };
    let prog = query(&id(b"PROG", p));
    check("PrfAddProgram: a program object in that folder", p != 0 && prog != 0 && contents(object(folder)).contains(&object(prog)));
    check("PrfDestroyGroup removes the folder and the program", unsafe { PrfDestroyGroup(HINI_USERPROFILE, g) } != 0 && query(&id(b"GROUP", g)) == 0 && query(&id(b"PROG", p)) == 0);
}

/// `WPSTEST SHELL cmd; cmd; ...` (as the boot's first program, for
/// tests that look at the desktop): starts PMSHELL, waits until its
/// desktop is there, then runs the commands against the running shell:
/// `OPEN id view` (WinOpenObject: 0 default, 2 settings, 1 contents),
/// `SET id setup` (WinSetObjectData), `LOCK` (WinLockupSystem), `UNLOCK
/// password` (WinUnlockSystem), `SLEEP n` (seconds), `SYSVAL i v`
/// (WinSetSysValue), `RUN program
/// args` (DosExecPgm, waiting for it). Then it waits for PMSHELL to end.
fn shell(args: &[u8]) -> u32 {
    let rest = args.trim_ascii_start();
    let rest = &rest[rest.iter().position(|&c| c == b' ').unwrap_or(rest.len())..];
    let prog = b"C:\\OS2\\PMSHELL.EXE\0";
    let mut res = ResultCodes { code_terminate: 0, code_result: 0 };
    let mut fail = [0u8; 64];
    // EXEC_ASYNCRESULT
    let rc = unsafe { DosExecPgm(fail.as_mut_ptr(), 64, 2, b"PMSHELL\0\0\0".as_ptr(), core::ptr::null(), &mut res, prog.as_ptr()) };
    if rc != 0 {
        println!("wpstest: PMSHELL not started: {}", rc);
        return 1;
    }
    let pid = res.code_terminate;
    let mut up = false;
    for _ in 0..120 {
        unsafe { DosSleep(500) };
        // The shell's server for other processes' calls (ipc.rs).
        let mut p: *mut u8 = core::ptr::null_mut();
        if unsafe { os2::DosGetNamedSharedMem(&mut p, b"\\SHAREMEM\\RS2WPS.MEM\0".as_ptr(), 0x03) } == 0 && query(b"<WP_DESKTOP>") != 0 {
            up = true;
            break;
        }
    }
    println!("wpstest: shell {}", if up { "up" } else { "not up" });
    // The desktop paints and the Startup folder's objects open.
    unsafe { DosSleep(3000) };
    for cmd in rest.split(|&c| c == b';') {
        let w: Vec<&[u8]> = cmd.split(|&c| c == b' ').filter(|w| !w.is_empty()).collect();
        let Some(&verb) = w.first() else { continue };
        let arg = |i: usize| w.get(i).copied().unwrap_or(b"");
        let num = |i: usize| s(arg(i)).parse::<u32>().unwrap_or(0);
        match verb.to_ascii_uppercase().as_slice() {
            b"OPEN" => {
                // The first start's objects may still be on their way.
                let mut ok = false;
                for _ in 0..40 {
                    let h = query(arg(1));
                    ok = h != 0 && unsafe { WinOpenObject(h, num(2), 1) } != 0;
                    if ok {
                        break;
                    }
                    unsafe { DosSleep(500) };
                }
                println!("wpstest: open {} view {}: {}", s(arg(1)), num(2), ok);
            }
            b"SET" => {
                let h = query(arg(1));
                let setup = z(&w[2..].join(&b' '));
                let ok = h != 0 && unsafe { WinSetObjectData(h, setup.as_ptr()) } != 0;
                println!("wpstest: set {}: {}", s(arg(1)), ok);
            }
            // REGISTER dll class: WinRegisterObjectClass in the shell.
            b"REGISTER" => {
                let (c, d) = (z(arg(2)), z(arg(1)));
                println!("wpstest: register {} from {}: {}", s(arg(2)), s(arg(1)), unsafe { WinRegisterObjectClass(c.as_ptr(), d.as_ptr()) });
            }
            // CREATE class title location setup: WinCreateObject (`|` in
            // the setup string for `;`, which ends the command).
            b"CREATE" => {
                let setup: Vec<u8> = w.get(4..).unwrap_or(&[]).join(&b' ').iter().map(|&c| if c == b'|' { b';' } else { c }).collect();
                let h = create(arg(1), arg(2), &setup, arg(3));
                println!("wpstest: create {} {}: {:#x}", s(arg(1)), s(arg(2)), h);
            }
            b"MMPARTS" => mmparts(),
            // ICONPOS folder-path name: the folder keeps the place it gave
            // the named file's icon (its .ICONPOS EA), as the Workplace
            // Shell does: a new desktop's icons, and an installer's
            // folders, came up in another order at the next start.
            b"ICONPOS" => {
                let v = ea_value(arg(1), b".ICONPOS");
                let name = arg(2);
                let found = v.windows(name.len().max(1)).any(|x| x.eq_ignore_ascii_case(name));
                check(&alloc::format!("{} keeps the place of {} ({} bytes of .ICONPOS)", s(arg(1)), s(name), v.len()), found);
                println!("wpstest done: {} failure(s)", unsafe { FAILS });
            }
            // RUN program arguments: runs a program and waits for it (a
            // REXX procedure that scripts the shell: CMD.EXE /C X.CMD).
            b"RUN" => {
                let prog = z(arg(1));
                let mut a: Vec<u8> = arg(1).to_vec();
                a.push(0);
                a.extend_from_slice(&w.get(2..).unwrap_or(&[]).join(&b' '));
                a.extend_from_slice(b"\0\0");
                let mut r = ResultCodes { code_terminate: 0, code_result: 0 };
                let rc = unsafe { DosExecPgm(core::ptr::null_mut(), 0, 0, a.as_ptr(), core::ptr::null(), &mut r, prog.as_ptr()) };
                println!("wpstest: run {}: rc {} result {}", s(arg(1)), rc, r.code_result);
            }
            b"LOCK" => println!("wpstest: WinLockupSystem: {}", unsafe { WinLockupSystem(0) }),
            b"UNLOCK" => {
                let p = z(arg(1));
                println!("wpstest: WinUnlockSystem: {}", unsafe { WinUnlockSystem(0, p.as_ptr()) });
            }
            // HOLDQ queue: the queue holds its jobs; JOB queue name: a
            // raw job (a few lines of PostScript) on it.
            b"HOLDQ" => {
                let q = z(arg(1));
                println!("wpstest: SplHoldQueue: {}", unsafe { SplHoldQueue(core::ptr::null(), q.as_ptr()) });
            }
            b"JOB" => {
                let q = z(arg(1));
                let dop = [q.as_ptr() as u32, 0, 0, b"PM_Q_RAW\0".as_ptr() as u32];
                let data = b"%!PS\n/Helvetica findfont 20 scalefont setfont 72 700 moveto (rs2) show showpage\n";
                let h = unsafe { SplQmOpen(b"*\0".as_ptr(), 4, dop.as_ptr()) };
                let name = z(arg(2));
                let ok = h != 0 && unsafe { SplQmStartDoc(h, name.as_ptr()) } != 0 && unsafe { SplQmWrite(h, data.len() as i32, data.as_ptr()) } != 0;
                let id = if h != 0 { unsafe { SplQmEndDoc(h) } } else { 0 };
                if h != 0 {
                    unsafe { SplQmClose(h) };
                }
                println!("wpstest: job {} on {}: {}", id, s(arg(1)), ok);
            }
            b"SLEEP" => unsafe {
                DosSleep(num(1) * 1000);
            },
            // SYSVAL index value: WinSetSysValue (type-ahead is 98).
            b"SYSVAL" => unsafe {
                WinInitialize(0);
                println!("wpstest: sysval {} = {}: {}", num(1), num(2), WinSetSysValue(1, num(1) as i32, num(2) as i32));
            },
            _ => println!("wpstest: what is {}?", s(verb)),
        }
    }
    let mut pid_out = 0u32;
    unsafe { DosWaitChild(0, 0, &mut res, &mut pid_out, pid) };
    0
}

fn main(st: &Startup) -> u32 {
    let args = st.args();
    let word = args.split(|&c| c == b' ').find(|w| !w.is_empty()).unwrap_or(b"");
    if word.eq_ignore_ascii_case(b"SHELL") {
        return shell(args);
    }
    if [&b"REMOTE"[..], b"REGISTER", b"SHELLREMOTE", b"OLDDESKTOP", b"DUPES", b"DOSPROPS"].iter().any(|w| word.eq_ignore_ascii_case(w)) {
        match word.to_ascii_uppercase().as_slice() {
            b"REMOTE" => remote(),
            b"SHELLREMOTE" => shell_then_remote(),
            b"REGISTER" => register_remote(args),
            b"OLDDESKTOP" => old_desktop(),
            b"DOSPROPS" => dos_props(),
            _ => dupes(),
        }
        let n = unsafe { FAILS };
        println!("wpstest done: {} failure(s)", n);
        return n;
    }
    check("Rs2WpsStart", unsafe { Rs2WpsStart() } != 0);
    if word.eq_ignore_ascii_case(b"STARTUP") {
        // A Startup folder with the System Editor in it (PMSHELL opens it).
        let f = create(b"WPStartup", b"Startup", b"OBJECTID=<WP_START>", b"<WP_DESKTOP>");
        check("Startup folder", f != 0);
        let p = create(b"WPProgram", b"Editor at Startup", b"EXENAME=C:\\OS2\\E.EXE;PROGTYPE=PM", b"<WP_START>");
        check("program in the Startup folder", p != 0);
    } else if word.eq_ignore_ascii_case(b"CHECK") {
        verify();
    } else if word.eq_ignore_ascii_case(b"CLASS") {
        class_dll(args);
    } else {
        make();
        program_list();
        handle_collision();
    }
    let n = unsafe { FAILS };
    println!("wpstest done: {} failure(s)", n);
    n
}

