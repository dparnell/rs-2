//! Abstract objects (kept in OS2.INI): WPAbstract, WPProgram (a program
//! with its parameters), WPShadow (a link to another object) and WPDisk
//! (a drive).

use alloc::vec::Vec;

use crate::classes_gen::m;
use crate::launch;
use crate::methods;
use crate::obj::{self, OPEN_DEFAULT, OPEN_RUNNING, restored_long, restored_string, setup_pairs};
use crate::som;
use crate::util::*;
use crate::wps::{self, Impl};

pub fn impl_abstract() -> Impl {
    Impl::none()
}

// ---- WPProgram ----

#[repr(C)]
pub struct ProgData {
    pub exe: Str,
    pub params: Str,
    pub dir: Str,
    pub progc: u32,
    /// The PROGDETAILS last handed out by wpQueryProgDetails' strings.
    pub env: Str,
    /// The colours the program sees (the Compatibility page, RS2COLORS=):
    /// 0 the display's, 256 a 256-colour display.
    pub colors: u32,
    /// The rest of the program's environment (PROGDETAILS pszEnvironment,
    /// `SET NAME=value` setup strings): its DOS settings and variables,
    /// "NAME=value" strings each ending in a NUL.
    pub envs: Str,
    /// How the program's window comes up: STARTDATA PgmControl's
    /// SSF_CONTROL_MAXIMIZE (2) or SSF_CONTROL_MINIMIZE (4), 0 normal
    /// (MAXIMIZED=YES, MINIMIZED=YES; PROGDETAILS swpInitial.fl).
    pub control: u32,
}

/// A program object's Run state (STARTDATA PgmControl bits).
pub fn run_state(obj: usize) -> u32 {
    pd(obj).control
}

pub fn set_run_state(obj: usize, c: u32) {
    pd(obj).control = c;
    obj::call(m::WPObject::wpSaveDeferred, &[obj]);
}

/// The environment strings of a program object other than RS2COLORS.
pub fn env_list(obj: usize) -> Vec<Vec<u8>> {
    str_bytes(&pd(obj).envs).split(|&c| c == 0).filter(|e| !e.is_empty()).map(|e| e.to_vec()).collect()
}

fn store_envs(obj: usize, list: &[Vec<u8>]) {
    let mut v = Vec::new();
    for e in list {
        v.extend_from_slice(e);
        v.push(0);
    }
    pd(obj).envs = if v.is_empty() { None } else { Some(v.into_boxed_slice()) };
}

/// Set (or with an empty value, remove) one environment string.
fn set_env(obj: usize, name: &[u8], value: &[u8]) {
    let mut list: Vec<Vec<u8>> = env_list(obj).into_iter().filter(|e| !env_name_is(e, name)).collect();
    if !value.is_empty() {
        let mut e = name.to_ascii_uppercase();
        e.push(b'=');
        e.extend_from_slice(value);
        list.push(e);
    }
    store_envs(obj, &list);
}

fn env_name_is(entry: &[u8], name: &[u8]) -> bool {
    entry.len() > name.len() && entry[name.len()] == b'=' && entry[..name.len()].eq_ignore_ascii_case(name)
}

/// The program's DOS settings ("NAME=value", the ones that differ from
/// OS/2's defaults).
pub fn dos_settings(obj: usize) -> Vec<Vec<u8>> {
    env_list(obj).into_iter().filter(|e| crate::dosset::is_setting(e)).collect()
}

/// Replace the program's DOS settings, keeping its other variables.
pub fn set_dos_settings(obj: usize, settings: &[Vec<u8>]) {
    let mut list: Vec<Vec<u8>> = env_list(obj).into_iter().filter(|e| !crate::dosset::is_setting(e)).collect();
    list.extend(settings.iter().cloned());
    store_envs(obj, &list);
    obj::call(m::WPObject::wpSaveDeferred, &[obj]);
}

/// The environment separator in the saved state (the strings themselves
/// end in NULs in memory; the state holds a C string).
const SAVED_SEP: u8 = 0x1e;

/// The environment strings a program object gives its program
/// (PROGDETAILS pszEnvironment, without the final NUL): RS2COLORS=256
/// for a 256-colour display (see PMWIN's `gpiobj::wants256`).
pub fn prog_env(obj: usize) -> Vec<u8> {
    let mut v = if pd(obj).colors == 256 { b"RS2COLORS=256\0".to_vec() } else { Vec::new() };
    v.extend_from_slice(str_bytes(&pd(obj).envs));
    v
}

/// The colours the program sees: 0 (the display's) or 256.
pub fn colors(obj: usize) -> u32 {
    pd(obj).colors
}

pub fn set_colors(obj: usize, c: u32) {
    pd(obj).colors = if c == 256 { 256 } else { 0 };
    obj::call(m::WPObject::wpSaveDeferred, &[obj]);
}

/// RS2COLORS='s value: 256, or the display's colours (DEFAULT or
/// anything else).
fn colors_value(v: &[u8]) -> u32 {
    if v.trim_ascii() == b"256" { 256 } else { 0 }
}

fn pd<'a>(obj: usize) -> &'a mut ProgData {
    som::data(wps::ccd("WPProgram"), obj)
}

pub fn progtype(v: &[u8]) -> u32 {
    match v.to_ascii_uppercase().as_slice() {
        b"FULLSCREEN" => launch::PROG_FULLSCREEN,
        b"WINDOWABLEVIO" => launch::PROG_WINDOWABLEVIO,
        b"PM" => launch::PROG_PM,
        b"VDM" => launch::PROG_VDM,
        b"WINDOWEDVDM" => launch::PROG_WINDOWEDVDM,
        // Win-OS/2 (pmshl.h's PROG_30_* and PROG_31_*).
        b"PROG_SEAMLESSVDM" | b"PROG_30_STDSEAMLESSVDM" => 13,
        b"PROG_SEAMLESSCOMMON" | b"PROG_30_STDSEAMLESSCOMMON" => 14,
        b"PROG_31_STDSEAMLESSVDM" => 15,
        b"PROG_31_STDSEAMLESSCOMMON" => 16,
        b"PROG_31_ENHSEAMLESSVDM" => 17,
        b"PROG_31_ENHSEAMLESSCOMMON" => 18,
        b"PROG_31_ENH" | b"WIN" | b"PROG_WINDOW_REAL" | b"PROG_WINDOW_PROT" | b"PROG_WINDOW_AUTO" => 19,
        b"PROG_31_STD" => 20,
        _ => launch::PROG_DEFAULT,
    }
}

extern "C" fn prog_setup(obj: usize, setup: *const u8) -> u32 {
    som::call_parent(wps::ccd("WPProgram"), wps::cd("WPObject"), m::WPObject::wpSetup, &[obj, setup as usize]);
    let p = pd(obj);
    for (k, v) in setup_pairs(cstr(setup)) {
        match k.as_slice() {
            b"EXENAME" => p.exe = str_new(&v),
            b"PARAMETERS" => p.params = str_new(&v),
            b"STARTUPDIR" => p.dir = str_new(&v),
            b"PROGTYPE" => p.progc = progtype(&v),
            // As IBM's WPProgram: the window comes up minimized or
            // maximized.
            b"MINIMIZED" => p.control = if v.eq_ignore_ascii_case(b"YES") { 4 } else { p.control & !4 },
            b"MAXIMIZED" => p.control = if v.eq_ignore_ascii_case(b"YES") { 2 } else { p.control & !2 },
            // rs2's own: the Compatibility page's colours.
            b"RS2COLORS" => p.colors = colors_value(&v),
            // An environment variable or DOS setting: SET NAME=value.
            k if k.starts_with(b"SET ") => {
                let name = k[4..].trim_ascii().to_vec();
                if name.eq_ignore_ascii_case(b"RS2COLORS") {
                    p.colors = colors_value(&v);
                } else if !name.is_empty() {
                    set_env(obj, &name, &v);
                }
            }
            b"ASSOCTYPE" => crate::pages::associate_types(obj, &v),
            b"ASSOCFILTER" => {
                // PMWP_ASSOC_FILTER: a pattern's programs (handles in
                // decimal, NUL separated), as IBM's shell keeps them.
                let h = alloc::format!("{}", obj::handle(obj)).into_bytes();
                for pat in v.split(|&c| c == b',').map(|f| f.trim_ascii()).filter(|f| !f.is_empty()) {
                    let pat = pat.to_ascii_uppercase();
                    let old = prf_read(HINI_USER, b"PMWP_ASSOC_FILTER", &pat).unwrap_or_default();
                    let mut list: Vec<Vec<u8>> = old.split(|&c| c == 0).filter(|x| !x.is_empty()).map(|x| x.to_vec()).collect();
                    if !list.contains(&h) {
                        list.push(h.clone());
                    }
                    let mut val = Vec::new();
                    for x in list {
                        val.extend_from_slice(&x);
                        val.push(0);
                    }
                    prf_write(HINI_USER, b"PMWP_ASSOC_FILTER", &pat, Some(&val));
                }
            }
            _ => {}
        }
    }
    1
}

const PCLS: &[u8] = b"WPProgram\0";

extern "C" fn prog_save_state(obj: usize) -> u32 {
    som::call_parent(wps::ccd("WPProgram"), wps::cd("WPObject"), m::WPObject::wpSaveState, &[obj]);
    let p = pd(obj);
    let c = PCLS.as_ptr();
    obj::wpSaveString(obj, c, 1, str_ptr(&p.exe));
    obj::wpSaveString(obj, c, 2, str_ptr(&p.params));
    obj::wpSaveString(obj, c, 3, str_ptr(&p.dir));
    obj::wpSaveLong(obj, c, 4, p.progc);
    obj::wpSaveLong(obj, c, 5, p.colors);
    obj::wpSaveLong(obj, c, 7, p.control);
    let e: Vec<u8> = str_bytes(&p.envs).iter().map(|&b| if b == 0 { SAVED_SEP } else { b }).collect();
    if !e.is_empty() {
        let e = z(&e);
        obj::wpSaveString(obj, c, 6, e.as_ptr());
    }
    1
}

extern "C" fn prog_restore_state(obj: usize, r: u32) -> u32 {
    som::call_parent(wps::ccd("WPProgram"), wps::cd("WPObject"), m::WPObject::wpRestoreState, &[obj, r as usize]);
    let p = pd(obj);
    if let Some(v) = restored_string(obj, b"WPProgram", 1) {
        p.exe = str_new(&v);
    }
    if let Some(v) = restored_string(obj, b"WPProgram", 2) {
        p.params = str_new(&v);
    }
    if let Some(v) = restored_string(obj, b"WPProgram", 3) {
        p.dir = str_new(&v);
    }
    if let Some(v) = restored_long(obj, b"WPProgram", 4) {
        p.progc = v;
    }
    if let Some(v) = restored_long(obj, b"WPProgram", 5) {
        p.colors = v;
    }
    if let Some(v) = restored_long(obj, b"WPProgram", 7) {
        p.control = v & 6;
    }
    if let Some(v) = restored_string(obj, b"WPProgram", 6) {
        let list: Vec<Vec<u8>> = v.split(|&c| c == SAVED_SEP).filter(|e| !e.is_empty()).map(|e| e.to_vec()).collect();
        store_envs(obj, &list);
    }
    1
}

extern "C" fn prog_uninit(obj: usize) {
    let p = pd(obj);
    p.exe = None;
    p.params = None;
    p.dir = None;
    p.env = None;
    p.envs = None;
    som::call_parent(wps::ccd("WPProgram"), wps::cd("WPObject"), m::WPObject::wpUnInitData, &[obj]);
}

extern "C" fn prog_open(obj: usize, cnr: u32, view: u32, param: u32) -> u32 {
    if view == OPEN_RUNNING || view == OPEN_DEFAULT {
        let p = pd(obj);
        let (e, a, d) = (str_bytes(&p.exe).to_vec(), str_bytes(&p.params).to_vec(), str_bytes(&p.dir).to_vec());
        let t = obj::title(obj);
        launch::run_for(obj, || launch::start_ctl(&e, &a, &d, &t, p.progc, &prog_env(obj), p.control as u16));
        return 0;
    }
    som::call_parent(wps::ccd("WPProgram"), wps::cd("WPObject"), m::WPObject::wpOpen, &[obj, cnr as usize, view as usize, param as usize])
        as u32
}

/// PROGDETAILS: Length, progt (progc, fbVisible), pszTitle, pszExecutable,
/// pszParameters, pszStartupDir, pszIcon, pszEnvironment, swpInitial.
const PROGDETAILS_SIZE: usize = 72;

pub fn fill_prog_details(title: &[u8], exe: &[u8], params: &[u8], dir: &[u8], progc: u32, buf: *mut u8, cb: *mut u32) -> u32 {
    fill_prog_details_env(title, exe, params, dir, progc, b"", buf, cb)
}

/// With pszEnvironment: `env`'s strings (each ending in a NUL) and the
/// final NUL; null when there are none.
#[allow(clippy::too_many_arguments)]
pub fn fill_prog_details_env(title: &[u8], exe: &[u8], params: &[u8], dir: &[u8], progc: u32, env: &[u8], buf: *mut u8, cb: *mut u32) -> u32 {
    let strings: [&[u8]; 4] = [title, exe, params, dir];
    let need = PROGDETAILS_SIZE + strings.iter().map(|s| s.len() + 1).sum::<usize>() + if env.is_empty() { 0 } else { env.len() + 1 };
    if cb.is_null() {
        return 0;
    }
    unsafe {
        if buf.is_null() || (*cb as usize) < need {
            *cb = need as u32;
            return buf.is_null() as u32;
        }
        core::ptr::write_bytes(buf, 0, PROGDETAILS_SIZE);
        let w = buf as *mut u32;
        *w = PROGDETAILS_SIZE as u32;
        *w.add(1) = progc;
        let mut at = buf.add(PROGDETAILS_SIZE);
        for (i, s) in strings.iter().enumerate() {
            *w.add(3 + i) = at as u32;
            core::ptr::copy_nonoverlapping(s.as_ptr(), at, s.len());
            *at.add(s.len()) = 0;
            at = at.add(s.len() + 1);
        }
        if !env.is_empty() {
            *w.add(8) = at as u32;
            core::ptr::copy_nonoverlapping(env.as_ptr(), at, env.len());
            *at.add(env.len()) = 0;
        }
        *cb = need as u32;
    }
    1
}

extern "C" fn wpQueryProgDetails(obj: usize, buf: *mut u8, cb: *mut u32) -> u32 {
    let p = pd(obj);
    let t = obj::title(obj);
    let r = fill_prog_details_env(&t, str_bytes(&p.exe), str_bytes(&p.params), str_bytes(&p.dir), p.progc, &prog_env(obj), buf, cb);
    if r != 0 && !buf.is_null() {
        // swpInitial.fl
        unsafe { *(buf as *mut u32).add(9) = launch::swp_of_control(p.control) };
    }
    r
}

extern "C" fn wpSetProgDetails(obj: usize, det: *const u32) -> u32 {
    if det.is_null() {
        return 0;
    }
    let p = pd(obj);
    unsafe {
        p.progc = *det.add(1);
        if *det >= 72 {
            p.control = launch::control_of_swp(*det.add(9));
        }
        let s = |i: usize| cstr(*det.add(i) as *const u8).to_vec();
        if *det.add(4) != 0 {
            p.exe = str_new(&s(4));
        }
        if *det.add(5) != 0 {
            p.params = str_new(&s(5));
        }
        if *det.add(6) != 0 {
            p.dir = str_new(&s(6));
        }
        if *det.add(8) != 0 {
            let env = launch::env_strings(*det.add(8) as *const u8);
            p.colors = env
                .split(|&c| c == 0)
                .filter_map(|e| (e.len() >= 10 && e[..10].eq_ignore_ascii_case(b"RS2COLORS=")).then(|| colors_value(&e[10..])))
                .last()
                .unwrap_or(0);
            // The rest: DOS settings and variables, as given.
            let rest: Vec<Vec<u8>> = env
                .split(|&c| c == 0)
                .filter(|e| !e.is_empty() && !(e.len() >= 10 && e[..10].eq_ignore_ascii_case(b"RS2COLORS=")))
                .map(|e| e.to_vec())
                .collect();
            store_envs(obj, &rest);
        }
        if *det.add(3) != 0 {
            let t = z(&s(3));
            obj::call(m::WPObject::wpSetTitle, &[obj, t.as_ptr() as usize]);
        }
    }
    obj::call(m::WPObject::wpSaveDeferred, &[obj]);
    1
}

// ---- WPShadow ----

#[repr(C)]
pub struct ShadowData {
    pub link: u32,
    /// It has a title of its own (wpSetShadowTitle), not its object's.
    pub own_title: u32,
}

fn sd<'a>(obj: usize) -> &'a mut ShadowData {
    som::data(wps::ccd("WPShadow"), obj)
}

pub fn linked(obj: usize) -> usize {
    let h = sd(obj).link;
    if h == 0 { 0 } else { wps::object_from_handle(h) }
}

extern "C" fn wpSetLinkToObject(obj: usize, to: usize) -> u32 {
    if to == 0 {
        return 0;
    }
    sd(obj).link = obj::handle(to);
    obj::call(m::WPObject::wpSaveDeferred, &[obj]);
    1
}

extern "C" fn wpQueryShadowedObject(obj: usize, _lock: u32) -> usize {
    linked(obj)
}

extern "C" fn shadow_setup(obj: usize, setup: *const u8) -> u32 {
    som::call_parent(wps::ccd("WPShadow"), wps::cd("WPObject"), m::WPObject::wpSetup, &[obj, setup as usize]);
    for (k, v) in setup_pairs(cstr(setup)) {
        if k == b"SHADOWID" {
            let to = wps::object_from_location(&v);
            if to != 0 {
                sd(obj).link = obj::handle(to);
            }
        }
    }
    1
}

extern "C" fn shadow_save_state(obj: usize) -> u32 {
    som::call_parent(wps::ccd("WPShadow"), wps::cd("WPObject"), m::WPObject::wpSaveState, &[obj]);
    obj::wpSaveLong(obj, b"WPShadow\0".as_ptr(), 1, sd(obj).link);
    if sd(obj).own_title != 0 {
        obj::wpSaveLong(obj, b"WPShadow\0".as_ptr(), 2, 1);
    }
    1
}

extern "C" fn shadow_restore_state(obj: usize, r: u32) -> u32 {
    som::call_parent(wps::ccd("WPShadow"), wps::cd("WPObject"), m::WPObject::wpRestoreState, &[obj, r as usize]);
    if let Some(v) = restored_long(obj, b"WPShadow", 1) {
        sd(obj).link = v;
    }
    if let Some(v) = restored_long(obj, b"WPShadow", 2) {
        sd(obj).own_title = v;
    }
    1
}

/// Renaming a shadow renames its object, unless it has a title of its own
/// (PMWP's shd_wpSetTitle).
extern "C" fn shadow_set_title(obj: usize, title: *const u8) -> u32 {
    let l = linked(obj);
    if l != 0 && sd(obj).own_title == 0 && !obj::restoring(obj) {
        let r = obj::call(m::WPObject::wpSetTitle, &[l, title as usize]) as u32;
        obj::call(m::WPObject::wpSaveDeferred, &[l]);
        return r;
    }
    som::call_parent(wps::ccd("WPShadow"), wps::cd("WPObject"), m::WPObject::wpSetTitle, &[obj, title as usize]) as u32
}

/// wpSetShadowTitle(pszTitle): a title of the shadow's own.
extern "C" fn shadow_set_own_title(obj: usize, title: *const u8) -> u32 {
    sd(obj).own_title = 1;
    obj::call(m::WPObject::wpSetTitle, &[obj, title as usize]) as u32
}

/// A shadow shows its object's title and icon, and opens it.
extern "C" fn shadow_title(obj: usize) -> *const u8 {
    let l = if sd(obj).own_title != 0 { 0 } else { linked(obj) };
    if l != 0 {
        return obj::call(m::WPObject::wpQueryTitle, &[l]) as *const u8;
    }
    som::call_parent(wps::ccd("WPShadow"), wps::cd("WPObject"), m::WPObject::wpQueryTitle, &[obj]) as *const u8
}

extern "C" fn shadow_icon(obj: usize) -> u32 {
    let l = linked(obj);
    if l != 0 {
        return obj::call(m::WPObject::wpQueryIcon, &[l]) as u32;
    }
    som::call_parent(wps::ccd("WPShadow"), wps::cd("WPObject"), m::WPObject::wpQueryIcon, &[obj]) as u32
}

extern "C" fn shadow_open(obj: usize, cnr: u32, view: u32, param: u32) -> u32 {
    let l = linked(obj);
    if l == 0 {
        return 0;
    }
    obj::call(m::WPObject::wpViewObject, &[l, cnr as usize, view as usize, param as usize]) as u32
}

/// A shadow opens as its original does (the original's default view).
extern "C" fn shadow_default_view(obj: usize) -> u32 {
    let l = linked(obj);
    if l == 0 {
        return obj::OPEN_SETTINGS;
    }
    obj::call(m::WPObject::wpQueryDefaultView, &[l]) as u32
}

// ---- WPDisk ----

#[repr(C)]
pub struct DiskData {
    /// 1 = A:.
    pub drive: u32,
}

fn dd<'a>(obj: usize) -> &'a mut DiskData {
    som::data(wps::ccd("WPDisk"), obj)
}

extern "C" fn wpQueryLogicalDrive(obj: usize) -> u32 {
    dd(obj).drive
}

/// A drive object's letter.
pub fn drive_letter(obj: usize) -> Option<u8> {
    let d = dd(obj).drive;
    (1..=26).contains(&d).then(|| b'A' + d as u8 - 1)
}

pub fn root_of(obj: usize) -> usize {
    let d = dd(obj).drive;
    if !has_root(obj) {
        return 0;
    }
    let path = [b'A' + d as u8 - 1, b':', b'\\'];
    // A share's: its server is asked while the shell's windows go on.
    if crate::icons::is_remote(d) {
        return crate::reader::remote_root(&path);
    }
    wps::object_from_path(&path)
}

/// Whether there is one (it is not woken to find out).
pub fn has_root(obj: usize) -> bool {
    (1..=26).contains(&dd(obj).drive)
}

extern "C" fn wpQueryRootFolder(obj: usize) -> usize {
    root_of(obj)
}

extern "C" fn disk_setup(obj: usize, setup: *const u8) -> u32 {
    som::call_parent(wps::ccd("WPDisk"), wps::cd("WPObject"), m::WPObject::wpSetup, &[obj, setup as usize]);
    for (k, v) in setup_pairs(cstr(setup)) {
        if k == b"DRIVE" {
            if let Some(&c) = v.first() {
                if c.is_ascii_alphabetic() {
                    dd(obj).drive = (c.to_ascii_uppercase() - b'A' + 1) as u32;
                }
            }
        }
    }
    1
}

extern "C" fn disk_save_state(obj: usize) -> u32 {
    som::call_parent(wps::ccd("WPDisk"), wps::cd("WPObject"), m::WPObject::wpSaveState, &[obj]);
    obj::wpSaveLong(obj, b"WPDisk\0".as_ptr(), 1, dd(obj).drive);
    1
}

extern "C" fn disk_restore_state(obj: usize, r: u32) -> u32 {
    som::call_parent(wps::ccd("WPDisk"), wps::cd("WPObject"), m::WPObject::wpRestoreState, &[obj, r as usize]);
    if let Some(v) = restored_long(obj, b"WPDisk", 1) {
        dd(obj).drive = v;
    }
    1
}

/// Is there no disk in the drive (ERROR_NOT_READY)?
fn not_ready(drive: u32) -> bool {
    let mut a = [0u8; 18];
    (unsafe { os2::DosQueryFSInfo(drive, 1, a.as_mut_ptr(), 18) }) == 21
}

/// An empty drive: say so, rather than show an empty window. False if the
/// user gives up. `owner`: the window that waits for the answer (0: none).
pub fn ask_ready(obj: usize, owner: u32) -> bool {
    const MB_RETRYCANCEL: u32 = 0x0002;
    const MB_ERROR: u32 = 0x0040;
    const MBID_RETRY: u32 = 4;
    let drive = dd(obj).drive;
    // (A share always is, and its server would have to be asked.)
    while drive != 0 && drive <= 26 && !crate::icons::is_remote(drive) && not_ready(drive) {
        let t = alloc::format!("The disk drive {}: is not ready. Put a disk in the drive, or choose Cancel.", (b'@' + drive as u8) as char);
        if crate::pm::message(owner, t.as_bytes(), &obj::title(obj), MB_RETRYCANCEL | MB_ERROR) != MBID_RETRY {
            return false;
        }
    }
    true
}

/// A drive's settings are its own; its other views are its root
/// folder's (icon, tree or details view).
extern "C" fn disk_open(obj: usize, cnr: u32, view: u32, param: u32) -> u32 {
    if view == obj::OPEN_SETTINGS {
        return som::call_parent(wps::ccd("WPDisk"), wps::cd("WPObject"), m::WPObject::wpOpen, &[obj, cnr as usize, view as usize, param as usize]) as u32;
    }
    if !ask_ready(obj, 0) {
        return 0;
    }
    let root = root_of(obj);
    if root == 0 {
        return 0;
    }
    obj::call(m::WPObject::wpViewObject, &[root, cnr as usize, view as usize, param as usize]) as u32
}

// A drive's own items: Check disk..., Format disk... (IBM's ids), which
// start rs2's PMCHKDSK and PMFORMAT for the drive as IBM's shell does,
// Copy disk... for diskettes, and Lock disk (or Unlock disk) and Eject
// disk for CD drives. The root folder's windows have them too.
const WPMENUID_FORMAT: u32 = 124;
const WPMENUID_CHKDSK: u32 = 128;
const MENUID_COPYDISK: u32 = 0x6439;
const MENUID_LOCKDISK: u32 = 0x643a;
const MENUID_EJECTDISK: u32 = 0x643b;

#[repr(C)]
struct DiskMenuItem {
    pos: i16,
    style: u16,
    attr: u16,
    id: u16,
    sub: u32,
    item: u32,
}

/// A text item at the end of a menu (`t` ends in a NUL).
pub fn add_menu_item(menu: u32, id: u32, t: &[u8]) {
    let mi = DiskMenuItem { pos: -1, style: 0x0001, attr: 0, id: id as u16, sub: 0, item: 0 };
    crate::pm::send(menu, 0x0180, &mi as *const DiskMenuItem as u32, t.as_ptr() as u32);
}

/// Start a program of the boot drive's \OS2.
pub fn start_os2(prog: &[u8], params: &[u8], title: &[u8], kind: u32) {
    let boot = crate::install::boot_drive();
    let exe = [&[boot][..], b":\\OS2\\", prog].concat();
    launch::start(&exe, params, &[boot, b':', b'\\'], title, kind);
}

/// The drives (bit 0: A) whose medium this shell locked in.
static mut LOCKED: u32 = 0;

#[derive(Clone, Copy, PartialEq)]
enum Medium {
    Unlock,
    Lock,
    Eject,
}

/// Lock, unlock or eject a CD drive's disc (the CD-ROM category's IOCtls).
fn medium(drive: u32, what: Medium) -> u32 {
    let name = [b'@' + drive as u8, b':', 0];
    let (mut hf, mut act) = (0, 0);
    // OPEN_FLAGS_DASD | OPEN_FLAGS_FAIL_ON_ERROR | OPEN_SHARE_DENYNONE
    let rc = unsafe { os2::DosOpen(name.as_ptr(), &mut hf, &mut act, 0, 0, 1, 0x8000 | 0x2000 | 0x0040, core::ptr::null_mut()) };
    if rc != 0 {
        return rc;
    }
    let (mut pl, mut dl) = (0u32, 0u32);
    let mut ioctl = |cat: u32, f: u32, p: &mut [u8]| unsafe { os2::DosDevIOCtl(hf, cat, f, p.as_mut_ptr(), p.len() as u32, &mut pl, core::ptr::null_mut(), 0, &mut dl) };
    let rc = match what {
        Medium::Eject => ioctl(0x80, 0x44, &mut *b"CD01".to_vec()),
        _ => ioctl(0x80, 0x46, &mut [b'C', b'D', b'0', b'1', (what == Medium::Lock) as u8]),
    };
    unsafe { os2::DosClose(hf) };
    rc
}

fn disk_items(menu: u32, drive: u32) {
    if drive == 0 || drive > 26 {
        return;
    }
    let cd = crate::icons::is_cd(drive);
    if !cd {
        add_menu_item(menu, WPMENUID_CHKDSK, b"Chec~k disk...\0");
        add_menu_item(menu, WPMENUID_FORMAT, b"F~ormat disk...\0");
    }
    if drive <= 2 {
        add_menu_item(menu, MENUID_COPYDISK, b"Cop~y disk...\0");
    } else if cd && os2::image::path_of(drive as u8 - 1).is_some() {
        // An image file has no door to lock.
        add_menu_item(menu, MENUID_EJECTDISK, b"E~ject disk\0");
    } else if cd {
        let on = unsafe { LOCKED } & 1 << (drive - 1) != 0;
        add_menu_item(menu, MENUID_LOCKDISK, if on { b"Unloc~k disk\0" } else { b"Loc~k disk\0" });
        add_menu_item(menu, MENUID_EJECTDISK, b"E~ject disk\0");
    }
}

fn disk_item_selected(drive: u32, id: u32) -> bool {
    if drive == 0 || drive > 26 {
        return false;
    }
    let d = [b'@' + drive as u8, b':'];
    match id {
        WPMENUID_CHKDSK => start_os2(b"PMCHKDSK.EXE", &d, b"", launch::PROG_PM),
        WPMENUID_FORMAT => start_os2(b"PMFORMAT.EXE", &d, b"", launch::PROG_PM),
        MENUID_COPYDISK => start_os2(b"DISKCOPY.EXE", &[&d[..], b" ", &d].concat(), b"Copy Disk", launch::PROG_WINDOWABLEVIO),
        MENUID_LOCKDISK | MENUID_EJECTDISK => {
            let bit = 1 << (drive - 1);
            let locked = unsafe { LOCKED } & bit != 0;
            let what = match id {
                MENUID_EJECTDISK => Medium::Eject,
                _ if locked => Medium::Unlock,
                _ => Medium::Lock,
            };
            let rc = medium(drive, what);
            if rc == 0 {
                unsafe { LOCKED = if what == Medium::Lock { LOCKED | bit } else { LOCKED & !bit } };
                // An image that was ejected is a drive no more.
                crate::fs::watch_drives();
            } else {
                let (verb, title): (&str, &[u8]) = match what {
                    Medium::Eject => ("ejected", b"Eject Disk"),
                    Medium::Lock => ("locked", b"Lock Disk"),
                    Medium::Unlock => ("unlocked", b"Unlock Disk"),
                };
                let letter = d[0] as char;
                // ERROR_DRIVE_LOCKED
                let t = if rc == 108 {
                    alloc::format!("The disk in drive {letter}: could not be {verb}: files on it are open, or a program from it is running.")
                } else {
                    alloc::format!("The disk in drive {letter}: could not be {verb} (error {rc}).")
                };
                // MB_OK | MB_ERROR | MB_MOVEABLE
                crate::pm::message(0, t.as_bytes(), title, 0x4040);
            }
        }
        _ => return false,
    }
    true
}

/// A root folder's drive (1: A).
fn root_drive(o: usize) -> u32 {
    wps::path_of(o).and_then(|p| p.first().map(|c| c.to_ascii_uppercase().wrapping_sub(b'@') as u32)).unwrap_or(0)
}

extern "C" fn disk_modify_menu(o: usize, menu: u32, cnr: u32, pos: u32) -> u32 {
    som::call_parent(wps::ccd("WPDisk"), wps::cd("WPObject"), m::WPObject::wpModifyPopupMenu, &[o, menu as usize, cnr as usize, pos as usize]);
    disk_items(menu, dd(o).drive);
    if let Some(r) = crate::sharing::local_resource(&[b'@' + dd(o).drive as u8, b':']) {
        crate::sharing::share_items(menu, &r, false);
    }
    1
}

extern "C" fn disk_menu_selected(o: usize, frame: u32, id: u32) -> u32 {
    let share = || crate::sharing::local_resource(&[b'@' + dd(o).drive as u8, b':']).is_some_and(|r| crate::sharing::share_item_selected(&r, false, id));
    if disk_item_selected(dd(o).drive, id) || share() {
        return 1;
    }
    som::call_parent(wps::ccd("WPDisk"), wps::cd("WPObject"), m::WPObject::wpMenuItemSelected, &[o, frame as usize, id as usize]) as u32
}

extern "C" fn root_modify_menu(o: usize, menu: u32, cnr: u32, pos: u32) -> u32 {
    som::call_parent(wps::ccd("WPRootFolder"), wps::cd("WPObject"), m::WPObject::wpModifyPopupMenu, &[o, menu as usize, cnr as usize, pos as usize]);
    disk_items(menu, root_drive(o));
    1
}

extern "C" fn root_menu_selected(o: usize, frame: u32, id: u32) -> u32 {
    if disk_item_selected(root_drive(o), id) {
        return 1;
    }
    som::call_parent(wps::ccd("WPRootFolder"), wps::cd("WPObject"), m::WPObject::wpMenuItemSelected, &[o, frame as usize, id as usize]) as u32
}

/// A CD drive shows a CD.
extern "C" fn disk_icon(obj: usize) -> u32 {
    if obj::d(obj).icon == 0 && crate::icons::is_cd(dd(obj).drive) {
        return crate::icons::shell(crate::icons::CD_ROM);
    }
    som::call_parent(wps::ccd("WPDisk"), wps::cd("WPObject"), m::WPObject::wpQueryIcon, &[obj]) as u32
}

/// A program's icon: one set up for it, a command prompt's (EXENAME=*),
/// or its program file's.
extern "C" fn prog_icon(obj: usize) -> u32 {
    if obj::d(obj).icon == 0 {
        let p = pd(obj);
        let exe = str_bytes(&p.exe).to_vec();
        let h = if exe.is_empty() || exe == b"*" {
            crate::icons::shell(if p.progc == launch::PROG_FULLSCREEN || p.progc == launch::PROG_VDM { crate::icons::PROMPT_FULL_SCREEN } else { crate::icons::PROMPT_WINDOW })
        } else if let Some(i) = crate::mm::program_icon(&exe) {
            i
        } else {
            let f = z(&exe);
            unsafe { crate::fs::Rs2LoadFileIcon(f.as_ptr(), 0) }
        };
        if h != 0 {
            obj::d(obj).icon = h;
        }
    }
    som::call_parent(wps::ccd("WPProgram"), wps::cd("WPObject"), m::WPObject::wpQueryIcon, &[obj]) as u32
}

methods! {
    __m_disk_icon => disk_icon, 1;
    __m_prog_icon => prog_icon, 1;
    __m_prog_setup => prog_setup, 2;
    __m_prog_save_state => prog_save_state, 1;
    __m_prog_restore_state => prog_restore_state, 2;
    __m_prog_uninit => prog_uninit, 1;
    __m_prog_open => prog_open, 4;
    __m_wpQueryProgDetails => wpQueryProgDetails, 3;
    __m_wpSetProgDetails => wpSetProgDetails, 2;
    __m_wpSetLinkToObject => wpSetLinkToObject, 2;
    __m_wpQueryShadowedObject => wpQueryShadowedObject, 2;
    __m_shadow_setup => shadow_setup, 2;
    __m_shadow_save_state => shadow_save_state, 1;
    __m_shadow_restore_state => shadow_restore_state, 2;
    __m_shadow_title => shadow_title, 1;
    __m_shadow_set_title => shadow_set_title, 2;
    __m_shadow_set_own_title => shadow_set_own_title, 2;
    __m_shadow_icon => shadow_icon, 1;
    __m_shadow_open => shadow_open, 4;
    __m_shadow_default_view => shadow_default_view, 1;
    __m_wpQueryLogicalDrive => wpQueryLogicalDrive, 1;
    __m_wpQueryRootFolder => wpQueryRootFolder, 1;
    __m_disk_setup => disk_setup, 2;
    __m_disk_save_state => disk_save_state, 1;
    __m_disk_restore_state => disk_restore_state, 2;
    __m_disk_open => disk_open, 4;
    __m_disk_modify_menu => disk_modify_menu, 4;
    __m_root_modify_menu => root_modify_menu, 4;
    __m_root_menu_selected => root_menu_selected, 3;
    __m_disk_menu_selected => disk_menu_selected, 3;
}

pub fn impl_program() -> Impl {
    Impl {
        data: core::mem::size_of::<ProgData>() as u32,
        methods: alloc::vec![
            ("wpQueryProgDetails", __m_wpQueryProgDetails as usize),
            ("wpSetProgDetails", __m_wpSetProgDetails as usize),
        ]
        .into_iter()
        .chain(crate::book::program_methods())
        .collect(),
        overrides: alloc::vec![
            ("wpSetup", __m_prog_setup as usize),
            ("wpSaveState", __m_prog_save_state as usize),
            ("wpRestoreState", __m_prog_restore_state as usize),
            ("wpUnInitData", __m_prog_uninit as usize),
            ("wpOpen", __m_prog_open as usize),
            ("wpQueryIcon", __m_prog_icon as usize),
        ]
        .into_iter()
        .chain(crate::book::program_overrides())
        .chain(crate::dnd::overrides("WPProgram"))
        .collect(),
    }
}

pub fn impl_shadow() -> Impl {
    Impl {
        data: core::mem::size_of::<ShadowData>() as u32,
        methods: alloc::vec![
            ("wpSetLinkToObject", __m_wpSetLinkToObject as usize),
            ("wpSetShadowTitle", __m_shadow_set_own_title as usize),
            ("wpQueryShadowedObject", __m_wpQueryShadowedObject as usize),
        ],
        overrides: alloc::vec![
            ("wpSetup", __m_shadow_setup as usize),
            ("wpSaveState", __m_shadow_save_state as usize),
            ("wpRestoreState", __m_shadow_restore_state as usize),
            ("wpQueryTitle", __m_shadow_title as usize),
            ("wpSetTitle", __m_shadow_set_title as usize),
            ("wpQueryIcon", __m_shadow_icon as usize),
            ("wpOpen", __m_shadow_open as usize),
            ("wpQueryDefaultView", __m_shadow_default_view as usize),
        ]
        .into_iter()
        .chain(crate::dnd::overrides("WPShadow"))
        .chain(crate::delete::shadow_overrides())
        .collect(),
    }
}

pub fn impl_root() -> Impl {
    Impl {
        data: 0,
        methods: Vec::new(),
        overrides: alloc::vec![("wpModifyPopupMenu", __m_root_modify_menu as usize), ("wpMenuItemSelected", __m_root_menu_selected as usize)],
    }
}

pub fn impl_disk() -> Impl {
    Impl {
        data: core::mem::size_of::<DiskData>() as u32,
        methods: alloc::vec![
            ("wpQueryLogicalDrive", __m_wpQueryLogicalDrive as usize),
            ("wpQueryRootFolder", __m_wpQueryRootFolder as usize),
        ]
        .into_iter()
        .chain(crate::pages::disk_methods())
        .collect(),
        overrides: alloc::vec![
            ("wpSetup", __m_disk_setup as usize),
            ("wpSaveState", __m_disk_save_state as usize),
            ("wpRestoreState", __m_disk_restore_state as usize),
            ("wpOpen", __m_disk_open as usize),
            ("wpQueryIcon", __m_disk_icon as usize),
            ("wpModifyPopupMenu", __m_disk_modify_menu as usize),
            ("wpMenuItemSelected", __m_disk_menu_selected as usize),
        ]
        .into_iter()
        .chain(crate::dnd::overrides("WPDisk"))
        .chain(crate::pages::disk_overrides())
        .collect(),
    }
}

pub fn _unused(_: Vec<u8>) {}
