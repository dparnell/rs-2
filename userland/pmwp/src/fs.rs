//! File system objects (files and directories; their state in the
//! .CLASSINFO extended attribute): WPFileSystem, WPDataFile (opened with
//! the program associated with its type), WPProgramFile (a program
//! file), WPFolder (a directory and the abstract objects in it), WPDrives
//! (the drives) and the desktop.

use alloc::vec::Vec;

use crate::classes_gen::m;
use crate::launch;
use crate::methods;
use crate::obj::{self, OPEN_DEFAULT, OPEN_RUNNING, setup_pairs};
use crate::som;
use crate::util::*;
use crate::wps::{self, Impl};

unsafe extern "C" {
    #[link_name = "PMWIN.9004"]
    pub fn Rs2LoadFileIcon(path: *const u8, private: u32) -> u32;
}

// ---- WPFileSystem ----

#[repr(C)]
pub struct FsData {
    /// The full path.
    pub real: Str,
    /// Set while the object renames its file itself.
    pub renaming: u32,
}

fn fd<'a>(obj: usize) -> &'a mut FsData {
    som::data(wps::ccd("WPFileSystem"), obj)
}

pub fn path(obj: usize) -> Vec<u8> {
    str_bytes(&fd(obj).real).to_vec()
}

/// The title a path gives an object ("Drive C" for a root, as IBM's
/// root folders are called).
fn title_for(path: &[u8]) -> Vec<u8> {
    if path.len() == 3 {
        return [&b"Drive "[..], &path[..1]].concat();
    }
    crate::lnk::shown_name(path, split_path(path).1)
}

/// Set the path (and the title from it: its .LONGNAME if it has one)
/// without touching the file.
pub fn set_real_name_raw(obj: usize, p: &[u8]) {
    let p = normalize(p);
    fd(obj).real = str_new(&p);
    let title = match ea_read(&p, b".LONGNAME") {
        Some((EAT_ASCII, t)) if !t.is_empty() => crate::lnk::shown_name(&p, t),
        _ => title_for(&p),
    };
    obj::d(obj).title = str_new(&title);
    wps::register(obj, 0, &p);
}

/// The path of an object of the network, which gets its title from the
/// caller: its server is not asked for a .LONGNAME.
pub fn set_network_name(obj: usize, p: &[u8]) {
    let p = normalize(p);
    fd(obj).real = str_new(&p);
    wps::register(obj, 0, &p);
}

/// An 8.3 name for a long one, not yet used in the directory.
pub fn short_name(dir: &[u8], name: &[u8]) -> Vec<u8> {
    let keep = |c: &u8| c.is_ascii_alphanumeric() || b"_-$#!@%&".contains(c);
    let (base, ext) = match name.iter().rposition(|&c| c == b'.') {
        Some(i) if i > 0 => (&name[..i], &name[i + 1..]),
        _ => (name, &b""[..]),
    };
    let base: Vec<u8> = base.iter().filter(|c| keep(c)).map(|c| c.to_ascii_uppercase()).collect();
    let ext: Vec<u8> = ext.iter().filter(|c| keep(c)).map(|c| c.to_ascii_uppercase()).take(3).collect();
    let base = if base.is_empty() { b"OBJECT".to_vec() } else { base };
    for n in 0..1000u32 {
        let mut b = base.clone();
        if n > 0 {
            let suffix = alloc::format!("{}", n).into_bytes();
            b.truncate(8 - suffix.len());
            b.extend_from_slice(&suffix);
        } else {
            b.truncate(8);
        }
        if !ext.is_empty() {
            b.push(b'.');
            b.extend_from_slice(&ext);
        }
        if !file_exists(&join(dir, &b)) {
            return b;
        }
    }
    base
}

/// Make the file or directory of a new object (wpclsNew) named after
/// its title in its folder.
pub fn create(obj: usize, folder: usize, title: &[u8]) -> bool {
    debug(&alloc::format!("create: {:x} in {:x} fs {} path {:?}", obj, folder, wps::is(folder, "WPFileSystem"), core::str::from_utf8(&path(folder))));
    if folder == 0 || !wps::is(folder, "WPFileSystem") {
        debug(&alloc::format!("create: folder {:x} is not a file system object", folder));
        return false;
    }
    let name: Vec<u8> = title
        .iter()
        .map(|&c| if c == b'\n' || c == b'\r' { b' ' } else if b"\\/:*?\"<>|".contains(&c) { b'_' } else { c })
        .collect();
    if name.is_empty() {
        return false;
    }
    let dir = path(folder);
    let is_folder = wps::is(obj, "WPFolder");
    let make = |p: &[u8]| if is_folder { is_dir(p) || create_dir(p) } else { file_exists(p) || create_file(p) };
    let mut p = join(&dir, &name);
    let mut ok = make(&p);
    let mut long = false;
    if !ok {
        // A file system that only takes short names (FAT): a short name,
        // and the title in the .LONGNAME extended attribute (as IBM's
        // shell does it).
        p = join(&dir, &short_name(&dir, &name));
        ok = make(&p);
        long = ok;
    }
    if ok && !long {
        // The name as the file system keeps it (FAT: upper case).
        let stored = list_dir(&dir).into_iter().map(|e| e.0).find(|n| eq_nocase(n, &name));
        long = stored.is_some_and(|n| n != name);
    }
    if ok {
        // The title itself when the file name had to differ from it
        // ("Open Watcom C/C++", the Open Watcom installer's folder).
        if long || name != title {
            ea_write(&p, b".LONGNAME", Some((EAT_ASCII, title)));
        }
        set_real_name_raw(obj, &p);
    }
    debug(&alloc::format!("create: {:?} {}", core::str::from_utf8(&p), ok));
    ok
}

extern "C" fn wpSetRealName(obj: usize, name: *const u8) -> u32 {
    let name = cstr(name);
    let old = path(obj);
    if old.is_empty() || old.len() == 3 {
        return 0;
    }
    let new = if name.contains(&b'\\') { normalize(name) } else { join(&split_path(&old).0, name) };
    if !eq_nocase(&new, &old) || new != old {
        if !rename_path(&old, &new) {
            return 0;
        }
    }
    ea_write(&new, b".LONGNAME", None);
    set_real_name_raw(obj, &new);
    if obj::d(obj).handle != 0 {
        wps::move_fs_handle(obj::d(obj).handle, &new);
    }
    subtree_moved(&old, &new);
    1
}

extern "C" fn wpQueryRealName(obj: usize, buf: *mut u8, cb: *mut u32, qualified: u32) -> u32 {
    let p = path(obj);
    let s = if qualified != 0 { p } else { split_path(&p).1 };
    if cb.is_null() {
        return 0;
    }
    unsafe {
        if buf.is_null() || (*cb as usize) < s.len() + 1 {
            *cb = (s.len() + 1) as u32;
            return 0;
        }
        core::ptr::copy_nonoverlapping(s.as_ptr(), buf, s.len());
        *buf.add(s.len()) = 0;
        *cb = (s.len() + 1) as u32;
    }
    1
}

/// Renaming the object renames its file.
extern "C" fn fs_set_title(obj: usize, title: *const u8) -> u32 {
    let t = cstr(title);
    let p = path(obj);
    if !obj::restoring(obj) && p.len() > 3 && t != str_bytes(&obj::d(obj).title) {
        let n = z(&crate::lnk::file_name(&p, t));
        if wpSetRealName(obj, n.as_ptr()) != 0 {
            return 1;
        }
        // A name the file system does not take: the title is kept in
        // .LONGNAME.
        if !ea_write(&p, b".LONGNAME", Some((EAT_ASCII, t))) {
            return 0;
        }
    }
    som::call_parent(wps::ccd("WPFileSystem"), wps::cd("WPObject"), m::WPObject::wpSetTitle, &[obj, title as usize]) as u32
}

extern "C" fn fs_query_handle(obj: usize) -> u32 {
    let od = obj::d(obj);
    // A number OS2.INI now gives another path is no longer this
    // object's (wps::object_from_handle).
    if od.handle != 0 && wps::path_of_handle(od.handle).is_some_and(|p| !eq_nocase(&p, &path(obj))) {
        od.handle = 0;
    }
    if od.handle == 0 {
        let p = path(obj);
        if !p.is_empty() {
            od.handle = wps::fs_handle(&p);
            wps::register(obj, od.handle, &p);
        }
    }
    obj::d(obj).handle
}

/// Whether an object's file has no .ICON. That there is none is kept: a
/// folder's icon is asked for each time it is shown somewhere, and its
/// file may be on a slow server.
pub fn no_own_icon(obj: usize) -> bool {
    let p = wps::path_of(obj).unwrap_or_default();
    match crate::reader::known_ea(&p, b".ICON") {
        Some(v) => obj::d(obj).no_icon = v.is_empty(),
        None if !obj::d(obj).no_icon => obj::d(obj).no_icon = ea_read(&p, b".ICON").is_none(),
        None => {}
    }
    obj::d(obj).no_icon
}

extern "C" fn fs_query_icon(obj: usize) -> u32 {
    let od = obj::d(obj);
    // A folder has its own icon only through its .ICON EA (or one set up
    // for it); otherwise the one for its object ID or its class's.
    if od.icon == 0 && wps::is(obj, "WPFolder") && no_own_icon(obj) {
        let i = crate::icons::of_object_id(&obj::object_id(obj));
        if i != 0 {
            return i;
        }
        return som::call_parent(wps::ccd("WPFileSystem"), wps::cd("WPObject"), m::WPObject::wpQueryIcon, &[obj]) as u32;
    }
    if od.icon == 0 {
        // A class's own icon (MMPARTS's sound and image classes) for a
        // file without its .ICON.
        let c = obj::class_icon_from_data(som::class_of(obj));
        if c != 0 && no_own_icon(obj) {
            return c;
        }
        od.icon = crate::reader::file_icon(&path(obj));
    }
    if obj::d(obj).icon != 0 {
        return obj::d(obj).icon;
    }
    som::call_parent(wps::ccd("WPFileSystem"), wps::cd("WPObject"), m::WPObject::wpQueryIcon, &[obj]) as u32
}

/// A file system object's wpCopyObject and wpMoveObject copy and move
/// its file.
extern "C" fn fs_move(obj: usize, folder: usize) -> u32 {
    if folder == 0 || !wps::is(folder, "WPFileSystem") {
        return 0;
    }
    let old = path(obj);
    let new = join(&path(folder), &split_path(&old).1);
    if !rename_path(&old, &new) {
        return 0;
    }
    moved(obj, folder, &new);
    1
}

/// An object whose file has moved to `new` (into `folder`): its path,
/// handle and folder follow, and so do the objects in it (a directory).
pub fn moved(obj: usize, folder: usize, new: &[u8]) {
    let old = path(obj);
    // An object that was at the target (replaced) is gone.
    if let Some(o) = wps::by_path(&normalize(new)) {
        if o != obj {
            let f = obj::d(o).folder;
            if f != 0 {
                wps::call("WPFolder", m::WPFolder::wpDeleteFromContent, &[f, o]);
            }
            wps::unregister(o);
        }
    }
    let from = obj::d(obj).folder;
    if from != 0 {
        wps::call("WPFolder", m::WPFolder::wpDeleteFromContent, &[from, obj]);
    }
    set_real_name_raw(obj, new);
    if obj::d(obj).handle != 0 {
        wps::move_fs_handle(obj::d(obj).handle, new);
    }
    subtree_moved(&old, new);
    obj::d(obj).folder = folder;
    if folder != 0 {
        wps::call("WPFolder", m::WPFolder::wpAddToContent, &[folder, obj]);
    }
}

/// The objects in a directory that moved: their paths and handles follow.
pub fn subtree_moved(old: &[u8], new: &[u8]) {
    let mut pre = normalize(old);
    pre.push(b'\\');
    let list: Vec<(usize, Vec<u8>)> =
        wps::awake().iter().filter(|e| e.path.len() > pre.len() && eq_nocase(&e.path[..pre.len()], &pre)).map(|e| (e.obj, e.path.clone())).collect();
    for (o, p) in list {
        let np = join(new, &p[pre.len()..]);
        set_real_name_raw(o, &np);
    }
    wps::fs_handles_moved(old, new);
}

extern "C" fn fs_copy(obj: usize, folder: usize, _lock: u32) -> usize {
    if folder == 0 || !wps::is(folder, "WPFileSystem") {
        return 0;
    }
    let old = path(obj);
    let new = join(&path(folder), &split_path(&old).1);
    let (f, t) = (z(&old), z(&new));
    if unsafe { os2::DosCopy(f.as_ptr(), t.as_ptr(), 0) } != 0 {
        return 0;
    }
    wps::drop_copied_id(&new);
    let o = wps::object_from_path(&new);
    if o != 0 {
        wps::call("WPFolder", m::WPFolder::wpAddToContent, &[folder, o]);
    }
    o
}

extern "C" fn fs_uninit(obj: usize) {
    fd(obj).real = None;
    crate::usermenu::forget(obj);
    som::call_parent(wps::ccd("WPFileSystem"), wps::cd("WPObject"), m::WPObject::wpUnInitData, &[obj]);
}

extern "C" fn wpclsQueryObjectFromPath(_cls: usize, p: *const u8) -> usize {
    wps::object_from_path(cstr(p))
}

// ---- WPDataFile ----

/// The program objects associated with a file: OS2.INI's
/// PMWP_ASSOC_FILTER (key: a pattern like "*.TXT"; value: handles in
/// decimal, NUL separated), as IBM's shell keeps them.
fn associations(name: &[u8]) -> Vec<u32> {
    let mut out = Vec::new();
    let up = name.to_ascii_uppercase();
    for k in prf_keys(HINI_USER, b"PMWP_ASSOC_FILTER") {
        let pat = k.to_ascii_uppercase();
        let ok = match pat.strip_prefix(b"*") {
            Some(suffix) => up.ends_with(suffix),
            None => pat == up,
        };
        if !ok {
            continue;
        }
        if let Some(v) = prf_read(HINI_USER, b"PMWP_ASSOC_FILTER", &k) {
            out.extend(v.split(|&c| c == 0).filter_map(parse_dec));
        }
    }
    out
}

/// The program objects that open a file, the default one first: those for
/// its types, then those for its name.
pub fn programs_for(obj: usize) -> Vec<usize> {
    let mut out: Vec<usize> = Vec::new();
    let by_type = crate::pages::types_of(obj).iter().flat_map(|t| crate::pages::programs_for_type(t)).collect::<Vec<u32>>();
    for h in by_type.into_iter().chain(associations(&split_path(&path(obj)).1)) {
        let prog = wps::object_from_handle(h);
        if prog != 0 && wps::is(prog, "WPProgram") && !out.contains(&prog) {
            out.push(prog);
        }
    }
    out
}

/// Open a file with a program object (its PROGDETAILS, the file's path
/// after its parameters).
pub fn open_with(obj: usize, prog: usize) -> bool {
    let p = path(obj);
    let mut buf = alloc::vec![0u8; 1024];
    let mut cb = buf.len() as u32;
    if wps::call("WPProgram", m::WPProgram::wpQueryProgDetails, &[prog, buf.as_mut_ptr() as usize, &mut cb as *mut u32 as usize]) == 0 {
        return false;
    }
    let w = buf.as_ptr() as *const u32;
    let s = |i: usize| unsafe { cstr(*w.add(i) as *const u8).to_vec() };
    let mut params = s(5);
    if !params.is_empty() {
        params.push(b' ');
    }
    params.extend_from_slice(&p);
    let env = unsafe { launch::env_strings(*w.add(8) as *const u8) };
    launch::run_for(obj, || launch::start_env(&s(4), &params, &s(6), &s(3), unsafe { *w.add(1) }, &env));
    true
}

/// Open a file with the System Editor.
pub fn open_in_editor(obj: usize) {
    launch::run_for(obj, || launch::start(b"E.EXE", &path(obj), b"", b"", launch::PROG_PM));
}

extern "C" fn df_open(obj: usize, cnr: u32, view: u32, param: u32) -> u32 {
    if view == OPEN_RUNNING || view == OPEN_DEFAULT {
        let p = path(obj);
        // A Windows shortcut runs (or opens) what it points at.
        if crate::lnk::is_shortcut(&p) {
            crate::lnk::open(obj, &p);
            return 0;
        }
        // An .ISO nothing is associated with: mounted as a drive.
        if crate::iso::is_iso(&p) && programs_for(obj).is_empty() {
            crate::iso::open(&p);
            return 0;
        }
        // No association: the System Editor.
        if !programs_for(obj).into_iter().any(|prog| open_with(obj, prog)) {
            open_in_editor(obj);
        }
        return 0;
    }
    som::call_parent(wps::ccd("WPDataFile"), wps::cd("WPObject"), m::WPObject::wpOpen, &[obj, cnr as usize, view as usize, param as usize])
        as u32
}

// ---- WPProgramFile ----

extern "C" fn pf_open(obj: usize, cnr: u32, view: u32, param: u32) -> u32 {
    if view == OPEN_RUNNING || view == OPEN_DEFAULT {
        let p = path(obj);
        launch::run_for(obj, || launch::start(&p, b"", &split_path(&p).0, b"", launch::PROG_DEFAULT));
        return 0;
    }
    som::call_parent(wps::ccd("WPProgramFile"), wps::cd("WPObject"), m::WPObject::wpOpen, &[obj, cnr as usize, view as usize, param as usize])
        as u32
}

extern "C" fn pf_query_prog_details(obj: usize, buf: *mut u8, cb: *mut u32) -> u32 {
    let p = path(obj);
    crate::abs::fill_prog_details(&obj::title(obj), &p, b"", &split_path(&p).0, launch::PROG_DEFAULT, buf, cb)
}

// ---- WPFolder ----

pub const QC_FIRST: u32 = 0;
pub const QC_LAST: u32 = 2;

#[repr(C)]
pub struct FolderData {
    pub content: Option<alloc::boxed::Box<Vec<usize>>>,
    pub populated: u32,
    pub flags: u32,
    /// The background colour (RGB), if the folder has its own.
    pub bg: u32,
    pub has_bg: u32,
    /// The sort attribute (sortinc.rs) and "always maintain sort order".
    pub sort_by: u32,
    pub always_sort: u32,
    /// The Include page's patterns (empty: everything).
    pub include: Option<alloc::boxed::Box<Vec<u8>>>,
    /// SHOWALLINTREEVIEW: its tree view shows every object, not only
    /// folders.
    pub show_all: u32,
    /// The View tab's settings (viewset.rs).
    pub view_flags: u32,
    /// The folder's own font (PP_FONTNAMESIZE, "10.Helv"; the Font
    /// Palette).
    pub font: Option<alloc::boxed::Box<Vec<u8>>>,
    /// Menu style, menu bar and self-close (usermenu.rs): 2 bits each,
    /// 0 for the system's.
    pub menu_flags: u32,
}

pub fn folder_menu_flags(o: usize) -> u32 {
    if wps::is(o, "WPFolder") { fo(o).menu_flags } else { 0 }
}

pub fn set_folder_menu_flags(o: usize, f: u32) {
    if wps::is(o, "WPFolder") && fo(o).menu_flags != f {
        fo(o).menu_flags = f;
        obj::call(m::WPObject::wpSaveDeferred, &[o]);
    }
}

pub fn view_flags(obj: usize) -> u32 {
    if obj == 0 || !wps::is(obj, "WPFolder") {
        return 0;
    }
    fo(obj).view_flags
}

pub fn set_view_flags(obj: usize, f: u32) {
    fo(obj).view_flags = f;
    obj::call(m::WPObject::wpSaveDeferred, &[obj]);
}

pub fn shows_all_in_tree(obj: usize) -> bool {
    obj != 0 && wps::is(obj, "WPFolder") && fo(obj).show_all != 0
}

/// (sort attribute, always maintain sort order).
pub fn sort_of(obj: usize) -> (u32, bool) {
    if obj == 0 || !wps::is(obj, "WPFolder") {
        return (0, false);
    }
    (fo(obj).sort_by, fo(obj).always_sort != 0)
}

pub fn set_sort(obj: usize, by: u32, always: bool) {
    fo(obj).sort_by = by;
    fo(obj).always_sort = always as u32;
    obj::call(m::WPObject::wpSaveDeferred, &[obj]);
}

pub fn include_of(obj: usize) -> Vec<u8> {
    if obj == 0 || !wps::is(obj, "WPFolder") {
        return Vec::new();
    }
    fo(obj).include.as_ref().map(|b| (**b).clone()).unwrap_or_default()
}

pub fn set_include(obj: usize, pats: &[u8]) {
    fo(obj).include = (!pats.is_empty()).then(|| alloc::boxed::Box::new(pats.to_vec()));
    obj::call(m::WPObject::wpSaveDeferred, &[obj]);
}

/// A folder's setup: ALWAYSSORT=YES|NO (as INI.RC uses it).
extern "C" fn folder_setup(obj: usize, setup: *const u8) -> u32 {
    som::call_parent(wps::ccd("WPFolder"), wps::cd("WPObject"), m::WPObject::wpSetup, &[obj, setup as usize]);
    for (k, v) in setup_pairs(cstr(setup)) {
        if k == b"SHOWALLINTREEVIEW" {
            fo(obj).show_all = v.eq_ignore_ascii_case(b"YES") as u32;
        }
        if k == b"ICONNFILE" || k == b"ICONNRESOURCE" {
            set_open_icon(obj, k == b"ICONNRESOURCE", &v);
        }
        if k == b"ALWAYSSORT" {
            let on = v.eq_ignore_ascii_case(b"YES");
            let f = fo(obj);
            f.always_sort = on as u32;
            if on && f.sort_by == 0 {
                f.sort_by = crate::sortinc::SORT_NAME;
            }
        }
    }
    1
}

pub fn folder_background(obj: usize) -> Option<u32> {
    if obj == 0 || !wps::is(obj, "WPFolder") {
        return None;
    }
    let f = fo(obj);
    (f.has_bg != 0).then_some(f.bg)
}

/// A folder's own font, if it has one.
pub fn folder_font(obj: usize) -> Option<Vec<u8>> {
    if obj == 0 || !wps::is(obj, "WPFolder") {
        return None;
    }
    fo(obj).font.as_ref().map(|b| (**b).clone())
}

/// Set (or with None drop) a folder's own font: its views show it.
pub fn set_folder_font(obj: usize, name: Option<&[u8]>) {
    fo(obj).font = name.filter(|n| !n.is_empty()).map(|n| alloc::boxed::Box::new(n.to_vec()));
    obj::call(m::WPObject::wpSaveDeferred, &[obj]);
    crate::view::background_changed(obj);
}

/// Set (or with None drop) a folder's own background colour.
pub fn set_folder_background(obj: usize, rgb: Option<u32>) {
    let f = fo(obj);
    f.has_bg = rgb.is_some() as u32;
    f.bg = rgb.unwrap_or(0);
    obj::call(m::WPObject::wpSaveDeferred, &[obj]);
    crate::view::background_changed(obj);
}

extern "C" fn folder_save_state(obj: usize) -> u32 {
    som::call_parent(wps::ccd("WPFolder"), wps::cd("WPObject"), m::WPObject::wpSaveState, &[obj]);
    if fo(obj).has_bg != 0 {
        obj::wpSaveLong(obj, b"WPFolder\0".as_ptr(), 1, fo(obj).bg);
    }
    let f = fo(obj);
    if f.sort_by != 0 || f.always_sort != 0 {
        obj::wpSaveLong(obj, b"WPFolder\0".as_ptr(), 2, f.sort_by | f.always_sort << 16);
    }
    if f.show_all != 0 {
        obj::wpSaveLong(obj, b"WPFolder\0".as_ptr(), 4, 1);
    }
    if f.view_flags != 0 {
        obj::wpSaveLong(obj, b"WPFolder\0".as_ptr(), 5, f.view_flags);
    }
    if let Some(p) = &f.include {
        let s = z(p);
        obj::wpSaveString(obj, b"WPFolder\0".as_ptr(), 3, s.as_ptr());
    }
    if let Some(n) = &f.font {
        let s = z(n);
        obj::wpSaveString(obj, b"WPFolder\0".as_ptr(), 6, s.as_ptr());
    }
    if f.menu_flags != 0 {
        obj::wpSaveLong(obj, b"WPFolder\0".as_ptr(), 7, f.menu_flags);
    }
    1
}

extern "C" fn folder_restore_state(obj: usize, r: u32) -> u32 {
    som::call_parent(wps::ccd("WPFolder"), wps::cd("WPObject"), m::WPObject::wpRestoreState, &[obj, r as usize]);
    if let Some(v) = obj::restored_long(obj, b"WPFolder", 1) {
        fo(obj).bg = v;
        fo(obj).has_bg = 1;
    }
    if let Some(v) = obj::restored_long(obj, b"WPFolder", 2) {
        fo(obj).sort_by = v & 0xffff;
        fo(obj).always_sort = v >> 16;
    }
    if let Some(v) = obj::restored_long(obj, b"WPFolder", 4) {
        fo(obj).show_all = v;
    }
    if let Some(v) = obj::restored_long(obj, b"WPFolder", 5) {
        fo(obj).view_flags = v;
    }
    if let Some(v) = obj::restored_long(obj, b"WPFolder", 7) {
        fo(obj).menu_flags = v;
    }
    if let Some(p) = obj::restored_string(obj, b"WPFolder", 3) {
        let p = p.strip_suffix(&[0]).unwrap_or(&p).to_vec();
        fo(obj).include = (!p.is_empty()).then(|| alloc::boxed::Box::new(p));
    }
    if let Some(n) = obj::restored_string(obj, b"WPFolder", 6) {
        let n = n.strip_suffix(&[0]).unwrap_or(&n).to_vec();
        fo(obj).font = (!n.is_empty()).then(|| alloc::boxed::Box::new(n));
    }
    1
}

fn fo<'a>(obj: usize) -> &'a mut FolderData {
    som::data(wps::ccd("WPFolder"), obj)
}

fn content<'a>(obj: usize) -> &'a mut Vec<usize> {
    fo(obj).content.get_or_insert_with(|| alloc::boxed::Box::new(Vec::new()))
}

/// The objects of the folder: its directory's files and directories,
/// and the abstract objects kept as its content.
extern "C" fn wpPopulate(obj: usize, _reserved: u32, _path: *const u8, folders_only: u32) -> u32 {
    // All of it, now.
    let was_reading = crate::reader::end(obj);
    let p = path(obj);
    let mut list: Vec<usize> = Vec::new();
    // `\\GROUP` and `\\SERVER` have no directory: a listing would look for
    // a share.
    if !p.is_empty() && network_depth(&p) != 1 {
        for (name, attr) in list_dir(&p) {
            if folders_only != 0 && attr & FILE_DIRECTORY == 0 {
                continue;
            }
            // Hidden files (FAT's EA DATA. SF among them) are not shown,
            // as in IBM's folders by default.
            if attr & 0x02 != 0 {
                continue;
            }
            let o = wps::object_from_path(&join(&p, &name));
            if o != 0 && !list.contains(&o) {
                list.push(o);
            }
        }
    }
    if folders_only == 0 {
        let h = obj::handle(obj);
        for ah in wps::abstract_content(h) {
            let o = wps::object_from_handle(ah);
            if o != 0 && !list.contains(&o) {
                list.push(o);
            }
        }
    }
    for &o in &list {
        obj::d(o).folder = obj;
    }
    *content(obj) = list;
    fo(obj).populated = if folders_only != 0 { 1 } else { 2 };
    if was_reading {
        crate::view::added_many(obj, &content(obj).clone());
        crate::view::read_done(obj, false, true);
        crate::view::show_reading(obj, false);
    }
    1
}

// ---- Files that other programs make or delete ----
//
// rs2 has no DosFindNotify, so the desktop's timer looks at the open
// folders' directories (the desktop's among them): a file that came
// joins the folder's content and views, one that went leaves them, as
// IBM's shell shows what a command line or a Windows installer did.
// The directories are read in the background (reader.rs).

pub const TID_SYNC: u32 = 0x5732;
pub const SYNC_MS: u32 = 2000;

pub fn sync_open_folders() {
    let mut folders: Vec<usize> = crate::view::wins().iter().filter(|w| w.found.is_none() && w.view != obj::OPEN_SETTINGS && w.obj != 0).map(|w| w.obj).collect();
    folders.sort_unstable();
    folders.dedup();
    folders.retain(|&f| wps::is(f, "WPFolder"));
    crate::reader::prune(&folders);
    for f in folders {
        if fo(f).populated == 2 {
            crate::reader::sync(f);
        }
    }
}

/// A folder's content as it is now, without reading it.
pub fn content_now<'a>(folder: usize) -> &'a [usize] {
    content(folder)
}

pub fn populated(folder: usize) -> bool {
    fo(folder).populated == 2
}

pub fn set_populated(folder: usize, on: bool) {
    fo(folder).populated = if on { 2 } else { 0 };
}

/// An object read from a folder's directory joins its content (reader.rs
/// tells the views). False if it was in it.
pub fn take_in(folder: usize, o: usize) -> bool {
    obj::d(o).folder = folder;
    let c = content(folder);
    if c.contains(&o) {
        return false;
    }
    c.push(o);
    true
}

/// The abstract objects kept as a folder's content.
pub fn abstract_objects(folder: usize) -> Vec<usize> {
    wps::abstract_content(obj::handle(folder)).into_iter().map(wps::object_from_handle).filter(|&o| o != 0).collect()
}

/// WPFolder's own wpPopulate.
pub fn populate_method() -> usize {
    __m_wpPopulate as usize
}

/// WPFolder's own wpOpen.
pub fn open_method() -> usize {
    __m_folder_open as usize
}

/// Put back into a folder's content an object that its populate does
/// not find (on disk or among its abstract objects), without telling the
/// views: they are filled again after a populate.
pub fn keep_in_content(folder: usize, o: usize) {
    let c = content(folder);
    if !c.contains(&o) {
        c.push(o);
    }
}

fn ensure_populated(obj: usize) {
    if fo(obj).populated < 2 {
        wps::call("WPFolder", m::WPFolder::wpPopulate, &[obj, 0, 0, 0]);
    }
}

extern "C" fn wpQueryContent(obj: usize, prev: usize, option: u32) -> usize {
    ensure_populated(obj);
    let c = content(obj);
    match option {
        QC_FIRST => c.first().copied().unwrap_or(0),
        QC_LAST => c.last().copied().unwrap_or(0),
        _ => c.iter().position(|&o| o == prev).and_then(|i| c.get(i + 1).copied()).unwrap_or(0),
    }
}

extern "C" fn wpAddToContent(obj: usize, o: usize) -> u32 {
    if fo(obj).populated != 0 || crate::reader::reading(obj) {
        let c = content(obj);
        if !c.contains(&o) {
            c.push(o);
        }
    }
    crate::view::added(obj, o);
    1
}

extern "C" fn wpDeleteFromContent(obj: usize, o: usize) -> u32 {
    content(obj).retain(|&x| x != o);
    crate::view::removed(obj, o);
    1
}

extern "C" fn wpSetFldrFlags(obj: usize, f: u32) -> u32 {
    fo(obj).flags = f;
    1
}

extern "C" fn wpQueryFldrFlags(obj: usize) -> u32 {
    fo(obj).flags
}

extern "C" fn folder_uninit(obj: usize) {
    fo(obj).content = None;
    fo(obj).include = None;
    fo(obj).font = None;
    som::call_parent(wps::ccd("WPFolder"), wps::cd("WPObject"), m::WPObject::wpUnInitData, &[obj]);
}

/// A folder without a default view of its own opens in the System
/// object's (its Folder page: `PM_Workplace` `DefFolderView`); the
/// desktop and the classes with their own default keep theirs.
extern "C" fn folder_query_default_view(obj: usize) -> u32 {
    let v = som::call_parent(wps::ccd("WPFolder"), wps::cd("WPObject"), m::WPObject::wpQueryDefaultView, &[obj]) as u32;
    if obj::d(obj).default_view == obj::OPEN_DEFAULT && v == obj::OPEN_CONTENTS && !wps::is(obj, "WPDesktop") {
        return crate::system::default_folder_view();
    }
    v
}

extern "C" fn folder_open(obj: usize, cnr: u32, view: u32, param: u32) -> u32 {
    if view == obj::OPEN_SETTINGS {
        return som::call_parent(wps::ccd("WPFolder"), wps::cd("WPObject"), m::WPObject::wpOpen, &[obj, cnr as usize, view as usize, param as usize])
            as u32;
    }
    crate::view::open_folder(obj, cnr, view, param)
}

// ---- WPDrives ----

/// Manage volumes...: rs2's LVM, where IBM's shell starts its volume
/// manager.
const MENUID_VOLUMES: u32 = 0x6438;

extern "C" fn drives_modify_menu(o: usize, menu: u32, cnr: u32, pos: u32) -> u32 {
    som::call_parent(wps::ccd("WPDrives"), wps::cd("WPObject"), m::WPObject::wpModifyPopupMenu, &[o, menu as usize, cnr as usize, pos as usize]);
    crate::abs::add_menu_item(menu, MENUID_VOLUMES, b"Manage ~volumes...\0");
    1
}

extern "C" fn drives_menu_selected(o: usize, frame: u32, id: u32) -> u32 {
    if id != MENUID_VOLUMES {
        return som::call_parent(wps::ccd("WPDrives"), wps::cd("WPObject"), m::WPObject::wpMenuItemSelected, &[o, frame as usize, id as usize]) as u32;
    }
    crate::abs::start_os2(b"LVM.EXE", b"", b"Manage Volumes", crate::launch::PROG_WINDOWABLEVIO);
    1
}

/// The drives: a WPDisk for each drive there is (made when missing).
extern "C" fn drives_populate(obj: usize, r: u32, p: *const u8, folders_only: u32) -> u32 {
    som::call_parent(wps::ccd("WPDrives"), wps::cd("WPFolder"), m::WPFolder::wpPopulate, &[obj, r as usize, p as usize, folders_only as usize]);
    let (mut cur, mut map) = (0u32, 0u32);
    unsafe { os2::DosQueryCurrentDisk(&mut cur, &mut map) };
    let have: Vec<u32> = content(obj)
        .iter()
        .filter(|&&o| wps::is(o, "WPDisk"))
        .map(|&o| wps::call("WPDisk", m::WPDisk::wpQueryLogicalDrive, &[o]) as u32)
        .collect();
    let cls = wps::class("WPDisk");
    for d in 1..=26u32 {
        if map & (1 << (d - 1)) == 0 || have.contains(&d) {
            continue;
        }
        let letter = b'A' + d as u8 - 1;
        let title = z(alloc::format!("Drive {}", letter as char).as_bytes());
        let setup = z(alloc::format!("DRIVE={};NOMOVE=YES;NOCOPY=YES;NODELETE=YES", letter as char).as_bytes());
        wps::call("M_WPObject", m::M_WPObject::wpclsNew, &[cls, title.as_ptr() as usize, setup.as_ptr() as usize, obj, 0]);
    }
    1
}

/// Drives came or went (a network drive assigned or unassigned): the
/// Drives folder, if it is awake and populated, gets a WPDisk for each new
/// drive and loses those of drives that are gone.
pub fn refresh_drives() {
    let Some(h) = wps::handle_of_id(b"<WP_DRIVES>") else { return };
    let Some(obj) = wps::by_handle(h) else { return };
    if fo(obj).populated == 0 {
        return;
    }
    drives_populate(obj, 0, core::ptr::null(), 0);
    let (mut cur, mut map) = (0u32, 0u32);
    unsafe { os2::DosQueryCurrentDisk(&mut cur, &mut map) };
    let gone: Vec<usize> = content(obj)
        .iter()
        .copied()
        .filter(|&o| wps::is(o, "WPDisk"))
        .filter(|&o| {
            let d = wps::call("WPDisk", m::WPDisk::wpQueryLogicalDrive, &[o]) as u32;
            d >= 3 && d <= 26 && map & (1 << (d - 1)) == 0
        })
        .collect();
    for o in gone {
        // A settings notebook of the drive's goes first.
        let frames: Vec<u32> = crate::view::wins().iter().filter(|w| w.obj == o).map(|w| w.frame).collect();
        for f in frames {
            crate::view::close_frame(f);
        }
        // The user may not delete a drive (NODELETE=YES), which wpFree
        // heeds too.
        obj::d(o).style &= !obj::OBJSTYLE_NODELETE;
        obj::call(m::WPObject::wpFree, &[o]);
    }
}

/// The drives there were when last looked (bit 0: A).
static mut DRIVES_SEEN: u32 = 0;

/// Drives that came or went without the shell's doing (MOUNT, a USB
/// stick, NET USE at a command line): the Drives folder follows, and the
/// windows of folders on drives that are gone close. What the shell knows
/// of such a drive's files is forgotten: the letter's next disc is
/// another.
pub fn watch_drives() {
    let (mut cur, mut map) = (0u32, 0u32);
    unsafe { os2::DosQueryCurrentDisk(&mut cur, &mut map) };
    let old = unsafe { core::mem::replace(&mut *(&raw mut DRIVES_SEEN), map) };
    if old == map || old == 0 {
        return;
    }
    let lost = old & !map;
    let on_lost = |p: &[u8]| p.len() >= 2 && p[1] == b':' && p[0].is_ascii_alphabetic() && lost & 1 << (p[0].to_ascii_uppercase() - b'A') != 0;
    if lost != 0 {
        crate::view::close_lost(&|o| wps::path_of(o).is_some_and(|p| on_lost(&p)));
        let objs: Vec<usize> = wps::awake().iter().filter(|e| on_lost(&e.path)).map(|e| e.obj).collect();
        for o in objs {
            wps::unregister(o);
        }
    }
    refresh_drives();
}

// ---- The desktop ----

/// The desktop folder: <WP_DESKTOP>, or the boot drive's DESKTOP
/// directory made a WPDesktop.
pub fn desktop() -> usize {
    if let Some(h) = wps::handle_of_id(b"<WP_DESKTOP>") {
        let o = wps::object_from_handle(h);
        if o != 0 {
            return o;
        }
    }
    let mut boot = 3u32;
    unsafe { os2::DosQuerySysInfo(5, 5, &mut boot, 4) };
    let p = alloc::vec![b'A' + boot as u8 - 1, b':', b'\\', b'D', b'E', b'S', b'K', b'T', b'O', b'P'];
    if !is_dir(&p) && !create_dir(&p) {
        return 0;
    }
    if ea_read(&p, b".CLASSINFO").is_none() {
        ea_write(&p, b".CLASSINFO", Some((EAT_BINARY, &wps::encode(b"WPDesktop", 0, &[]))));
        ea_write(&p, b".LONGNAME", Some((EAT_ASCII, b"Desktop")));
    }
    let o = wps::object_from_path(&p);
    if o != 0 {
        let id = z(b"<WP_DESKTOP>");
        obj::call(m::WPObject::wpSetObjectID, &[o, id.as_ptr() as usize]);
    }
    o
}

methods! {
    __m_wpSetRealName => wpSetRealName, 2;
    __m_wpQueryRealName => wpQueryRealName, 4;
    __m_fs_set_title => fs_set_title, 2;
    __m_fs_query_handle => fs_query_handle, 1;
    __m_fs_query_icon => fs_query_icon, 1;
    __m_fs_move => fs_move, 2;
    __m_fs_copy => fs_copy, 3;
    __m_fs_uninit => fs_uninit, 1;
    __m_wpclsQueryObjectFromPath => wpclsQueryObjectFromPath, 2;
    __m_df_open => df_open, 4;
    __m_pf_open => pf_open, 4;
    __m_pf_query_prog_details => pf_query_prog_details, 3;
    __m_wpPopulate => wpPopulate, 4;
    __m_wpQueryContent => wpQueryContent, 3;
    __m_wpAddToContent => wpAddToContent, 2;
    __m_wpDeleteFromContent => wpDeleteFromContent, 2;
    __m_wpSetFldrFlags => wpSetFldrFlags, 2;
    __m_wpQueryFldrFlags => wpQueryFldrFlags, 1;
    __m_folder_modify_menu => folder_modify_menu, 4;
    __m_folder_menu_selected => folder_menu_selected, 3;
    __m_folder_uninit => folder_uninit, 1;
    __m_folder_query_default_view => folder_query_default_view, 1;
    __m_folder_open => folder_open, 4;
    __m_drives_populate => drives_populate, 4;
    __m_drives_modify_menu => drives_modify_menu, 4;
    __m_drives_menu_selected => drives_menu_selected, 3;
    __m_folder_save_state => folder_save_state, 1;
    __m_folder_setup => folder_setup, 2;
    __m_folder_cls_icon_n => folder_cls_icon_n, 2;
    __m_folder_cls_icon_data_n => folder_cls_icon_data_n, 3;
    __m_folder_restore_state => folder_restore_state, 2;
}

pub fn impl_file_system() -> Impl {
    Impl {
        data: core::mem::size_of::<FsData>() as u32,
        methods: [("wpSetRealName", __m_wpSetRealName as usize), ("wpQueryRealName", __m_wpQueryRealName as usize)]
            .into_iter()
            .chain(crate::pages::file_system_methods())
            .chain(crate::usermenu::file_system_methods())
            .collect(),
        overrides: [
            ("wpSetTitle", __m_fs_set_title as usize),
            ("wpQueryHandle", __m_fs_query_handle as usize),
            ("wpQueryIcon", __m_fs_query_icon as usize),
            ("wpMoveObject", __m_fs_move as usize),
            ("wpCopyObject", __m_fs_copy as usize),
            ("wpUnInitData", __m_fs_uninit as usize),
        ]
        .into_iter()
        .chain(crate::pages::file_system_overrides())
        .chain(crate::usermenu::file_system_overrides())
        .collect(),
    }
}

// ---- The classes for files (IBM's AddInstanceTypeAndFilter) ----
//
// When a file system class is ready (M_WPFileSystem's wpclsInitData), its
// wpclsQueryInstanceType and wpclsQueryInstanceFilter (comma-separated
// lists) are noted unless its parent class says the same: a file whose
// .CLASSINFO names no class (or WPDataFile) becomes an object of the
// class of its first .TYPE that one names, else of the class whose
// filter matches its name (the class registered last first), as IBM's
// FsParseClassInfo does. MMPARTS's classes (MMAudio for "Digital Audio",
// MMWAV for *.WAV, ...) take their files so.

struct InstEntry {
    class: Vec<u8>,
    what: Vec<u8>,
    folder: bool,
}

static mut INST_TYPES: Vec<InstEntry> = Vec::new();
static mut INST_FILTERS: Vec<InstEntry> = Vec::new();

fn cls_string(cls: usize, i: usize) -> Vec<u8> {
    if cls == 0 {
        return Vec::new();
    }
    let p = wps::call("M_WPFileSystem", i, &[cls]) as *const u8;
    if p.is_null() { Vec::new() } else { cstr(p).to_vec() }
}

fn add_instance_type_and_filter(cls: usize) {
    let parent = som::sc_call(som::sc::SOM_GET_PARENT, &[cls]);
    let folder = som::sc_call(som::sc::SOM_DESCENDED_FROM, &[cls, wps::class("WPFolder")]) & 0xff != 0;
    let name = som::class_name(cls).to_vec();
    for (i, list) in [(m::M_WPFileSystem::wpclsQueryInstanceType, &raw mut INST_TYPES), (m::M_WPFileSystem::wpclsQueryInstanceFilter, &raw mut INST_FILTERS)] {
        let own = cls_string(cls, i);
        if own.is_empty() || eq_nocase(&own, &cls_string(parent, i)) {
            continue;
        }
        let list = unsafe { &mut *list };
        for w in own.split(|&c| c == b',').map(|w| w.trim_ascii()).filter(|w| !w.is_empty()) {
            list.retain(|e| !(eq_nocase(&e.class, &name) && eq_nocase(&e.what, w)));
            list.insert(0, InstEntry { class: name.clone(), what: w.to_vec(), folder });
        }
        debug(&alloc::format!("instance {} of {}: {:?}", if i == m::M_WPFileSystem::wpclsQueryInstanceType { "types" } else { "filters" }, s(&name), s(&own)));
    }
}

/// The class a file or directory without its own takes from the classes'
/// instance types and filters (None: the built-in choice).
pub fn class_from_type_and_filter(path: &[u8], dir: bool) -> Option<Vec<u8>> {
    let (types, filters) = unsafe { (&*(&raw const INST_TYPES), &*(&raw const INST_FILTERS)) };
    if !types.is_empty() {
        for t in crate::pages::ea_strings(path, b".TYPE") {
            if let Some(e) = types.iter().find(|e| e.folder == dir && eq_nocase(&e.what, &t)) {
                return Some(e.class.clone());
            }
        }
    }
    let name = crate::fileops::name_of(path);
    filters.iter().find(|e| e.folder == dir && crate::sortinc::wildcard(&e.what, name)).map(|e| e.class.clone())
}

fn s(b: &[u8]) -> &str {
    core::str::from_utf8(b).unwrap_or("?")
}

extern "C" fn fs_cls_init_data(cls: usize) {
    som::call_parent(wps::ccd("M_WPFileSystem"), wps::cd("M_WPObject"), m::M_WPObject::wpclsInitData, &[cls]);
    add_instance_type_and_filter(cls);
}

methods! {
    __m_fs_cls_init_data => fs_cls_init_data, 1;
}

pub fn impl_m_file_system() -> Impl {
    Impl {
        data: 0,
        methods: alloc::vec![("wpclsQueryObjectFromPath", __m_wpclsQueryObjectFromPath as usize)],
        overrides: alloc::vec![("wpclsInitData", __m_fs_cls_init_data as usize)],
    }
}

pub fn impl_data_file() -> Impl {
    Impl {
        data: 0,
        methods: crate::pages::data_file_methods().into_iter().chain(crate::clip::data_file_methods()).collect(),
        overrides: [("wpOpen", __m_df_open as usize)].into_iter().chain(crate::pages::data_file_overrides()).collect(),
    }
}

pub fn impl_program_file() -> Impl {
    Impl {
        data: 0,
        methods: [("wpQueryProgDetails", __m_pf_query_prog_details as usize)].into_iter().chain(crate::pages::program_methods(false)).collect(),
        overrides: [("wpOpen", __m_pf_open as usize)]
            .into_iter()
            .chain(crate::dnd::overrides("WPProgramFile"))
            .chain(crate::pages::program_file_overrides())
            .collect(),
    }
}

/// A directory of this computer that can be shared: not the desktop or
/// the folders of the shell's own classes.
fn sharable(o: usize) -> Option<alloc::string::String> {
    if !matches!(crate::som::class_name(crate::som::class_of(o)), b"WPFolder" | b"WPRootFolder") {
        return None;
    }
    crate::sharing::local_resource(&wps::path_of(o)?)
}

extern "C" fn folder_modify_menu(o: usize, menu: u32, cnr: u32, pos: u32) -> u32 {
    som::call_parent(wps::ccd("WPFolder"), wps::cd("WPObject"), m::WPObject::wpModifyPopupMenu, &[o, menu as usize, cnr as usize, pos as usize]);
    if let Some(r) = sharable(o) {
        crate::sharing::share_items(menu, &r, false);
    }
    1
}

extern "C" fn folder_menu_selected(o: usize, frame: u32, id: u32) -> u32 {
    if sharable(o).is_some_and(|r| crate::sharing::share_item_selected(&r, false, id)) {
        return 1;
    }
    som::call_parent(wps::ccd("WPFolder"), wps::cd("WPObject"), m::WPObject::wpMenuItemSelected, &[o, frame as usize, id as usize]) as u32
}

pub fn impl_folder() -> Impl {
    Impl {
        data: core::mem::size_of::<FolderData>() as u32,
        methods: alloc::vec![
            ("wpPopulate", __m_wpPopulate as usize),
            ("wpQueryContent", __m_wpQueryContent as usize),
            ("wpAddToContent", __m_wpAddToContent as usize),
            ("wpDeleteFromContent", __m_wpDeleteFromContent as usize),
            ("wpSetFldrFlags", __m_wpSetFldrFlags as usize),
            ("wpQueryFldrFlags", __m_wpQueryFldrFlags as usize),
            ("wpQueryDefaultView", __m_folder_query_default_view as usize),
        ]
        .into_iter()
        .chain(crate::book::folder_methods())
        .chain(crate::sortinc::folder_methods())
        .chain(crate::viewset::folder_methods())
        .chain(crate::delete::folder_methods())
        .chain(crate::usermenu::folder_methods())
        .collect(),
        overrides: [
            ("wpUnInitData", __m_folder_uninit as usize),
            ("wpOpen", __m_folder_open as usize),
            ("wpSaveState", __m_folder_save_state as usize),
            ("wpRestoreState", __m_folder_restore_state as usize),
            ("wpSetup", __m_folder_setup as usize),
            ("wpModifyPopupMenu", __m_folder_modify_menu as usize),
            ("wpMenuItemSelected", __m_folder_menu_selected as usize),
        ]
        .into_iter()
        .chain(crate::dnd::overrides("WPFolder"))
        .chain(crate::book::folder_overrides())
        .chain(crate::delete::folder_overrides())
        .collect(),
    }
}

// ---- Open folders' icons ----

const SPTR_FOLDER: i32 = 20;
/// rs2's own (pmwin::sysptr).
const SPTR_RS2_FOLDER_OPEN: i32 = 41;
const EAT_ICON: u16 = 0xfff9;

unsafe extern "C" {
    #[link_name = "PMWIN.828"]
    fn WinQuerySysPointer(hwnd: u32, id: i32, load: u32) -> u32;
    #[link_name = "PMWIN.964"]
    fn WinBuildPtrHandle(data: *const u8) -> u32;
    #[link_name = "DOSCALLS.352"]
    fn DosGetResource(hmod: u32, ty: u32, id: u32, pp: *mut *const u8) -> u32;
    #[link_name = "DOSCALLS.572"]
    fn DosQueryResourceSize(hmod: u32, ty: u32, id: u32, size: *mut u32) -> u32;
}

/// wpclsQueryIconN(ulIconIndex): 0 the class's icon, 1 its open folder's:
/// a class with an icon of its own shows that too.
extern "C" fn folder_cls_icon_n(cls: usize, n: u32) -> u32 {
    let own = wps::call("M_WPObject", m::M_WPObject::wpclsQueryIcon, &[cls]) as u32;
    if n == 1 && own == unsafe { WinQuerySysPointer(1, SPTR_FOLDER, 0) } {
        return unsafe { WinQuerySysPointer(1, SPTR_RS2_FOLDER_OPEN, 0) };
    }
    own
}

/// wpclsQueryIconDataN(pIconInfo, ulIconIndex): as wpclsQueryIconData for
/// the class's icon; none for its open folder's.
extern "C" fn folder_cls_icon_data_n(cls: usize, info: u32, n: u32) -> u32 {
    if n != 0 {
        return 0;
    }
    wps::call("M_WPObject", m::M_WPObject::wpclsQueryIconData, &[cls, info as usize]) as u32
}

pub fn impl_m_folder() -> Impl {
    Impl {
        data: 0,
        methods: alloc::vec![("wpclsQueryIconN", __m_folder_cls_icon_n as usize), ("wpclsQueryIconDataN", __m_folder_cls_icon_data_n as usize)],
        overrides: Vec::new(),
    }
}

/// Folders' open icons from their .ICON1 EAs: (the folder, pointer).
static mut OPEN_ICONS: Vec<(usize, u32)> = Vec::new();

fn forget_open_icon(f: usize) {
    unsafe { (*&raw mut OPEN_ICONS).retain(|e| e.0 != f) };
}

/// What a folder shows while a view of it is open, when that is another
/// icon than its own (0: the same): its .ICON1, what goes with the icon
/// INI.RC gives it, or its class's when it has no icon of its own.
pub fn open_icon(f: usize) -> u32 {
    if !wps::is(f, "WPFolder") {
        return 0;
    }
    if let Some(&(_, h)) = unsafe { (*&raw const OPEN_ICONS).iter().find(|e| e.0 == f) } {
        return h;
    }
    if let Some((_, v)) = ea_read(&path(f), b".ICON1").filter(|e| e.0 == EAT_ICON) {
        let h = unsafe { WinBuildPtrHandle(v.as_ptr()) };
        if h != 0 {
            unsafe { (*&raw mut OPEN_ICONS).push((f, h)) };
            return h;
        }
    }
    let shown = obj::call(m::WPObject::wpQueryIcon, &[f]) as u32;
    let id = obj::object_id(f);
    let of_id = crate::icons::of_object_id(&id);
    if of_id != 0 && shown == of_id {
        return crate::icons::open_of_object_id(&id);
    }
    let cls = som::class_of(f);
    if shown != wps::call("M_WPObject", m::M_WPObject::wpclsQueryIcon, &[cls]) as u32 {
        return 0;
    }
    let h = wps::call("M_WPFolder", m::M_WPFolder::wpclsQueryIconN, &[cls, 1]) as u32;
    if h == shown { 0 } else { h }
}

/// ICONNFILE=1,file or ICONNRESOURCE=1,id,module: the open folder's icon,
/// kept in its .ICON1.
fn set_open_icon(f: usize, resource: bool, v: &[u8]) {
    let mut it = v.splitn(2, |&c| c == b',' || c == b' ');
    let (Some(b"1"), Some(v)) = (it.next(), it.next()) else { return };
    let data: Option<Vec<u8>> = if resource {
        let mut it = v.split(|&c| c == b',' || c == b' ').filter(|s| !s.is_empty());
        let (Some(id), Some(module)) = (it.next().and_then(crate::util::parse_dec), it.next()) else { return };
        let (mut h, mut p, mut n) = (0u32, core::ptr::null(), 0u32);
        let mut fail = [0u8; 16];
        let name = z(module);
        unsafe {
            if os2::DosLoadModule(fail.as_mut_ptr(), 16, name.as_ptr(), &mut h) == 0 && DosQueryResourceSize(h, 1, id, &mut n) == 0 && DosGetResource(h, 1, id, &mut p) == 0 {
                Some(core::slice::from_raw_parts(p, n as usize).to_vec())
            } else {
                None
            }
        }
    } else {
        crate::wincfg::read_file(v)
    };
    if let Some(d) = data.filter(|d| d.len() < 0xf000) {
        ea_write(&path(f), b".ICON1", Some((EAT_ICON, &d)));
        forget_open_icon(f);
        crate::view::update_use(f);
    }
}

pub fn impl_drives() -> Impl {
    Impl { data: 0, methods: Vec::new(), overrides: alloc::vec![
        ("wpPopulate", __m_drives_populate as usize),
        ("wpModifyPopupMenu", __m_drives_modify_menu as usize),
        ("wpMenuItemSelected", __m_drives_menu_selected as usize),
    ] }
}

pub fn _setup_unused() -> usize {
    setup_pairs(b"").len()
}
