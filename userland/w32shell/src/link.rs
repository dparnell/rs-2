//! Shortcuts: the ShellLink class (CLSID_ShellLink, CoCreateInstance'd
//! through shell32.dll's DllGetClassObject) with IShellLinkA, IShellLinkW
//! and IPersistFile, which loads and saves Windows' .lnk files (MS-SHLLINK:
//! the header, LinkInfo with the target's local path, and the Unicode
//! strings). Installers make their Start Menu entries so (InterBase 6.5's
//! setup, from Delphi 7's CD, stops when the class is missing). Each
//! method is an exported function (W32's thunk), as in folder.rs.

use alloc::boxed::Box;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU32, Ordering};

use crate::folder::IID_IUNKNOWN;
use crate::pidl::{alloc_list, decode, items_path, path_items};
use crate::*;

pub const CLSID_SHELLLINK: [u8; 16] = mkguid(0x00021401, 0, 0, [0xc0, 0, 0, 0, 0, 0, 0, 0x46]);
const IID_ISHELLLINKA: [u8; 16] = mkguid(0x000214ee, 0, 0, [0xc0, 0, 0, 0, 0, 0, 0, 0x46]);
const IID_ISHELLLINKW: [u8; 16] = mkguid(0x000214f9, 0, 0, [0xc0, 0, 0, 0, 0, 0, 0, 0x46]);
const IID_IPERSIST: [u8; 16] = mkguid(0x0000010c, 0, 0, [0xc0, 0, 0, 0, 0, 0, 0, 0x46]);
const IID_IPERSISTFILE: [u8; 16] = mkguid(0x0000010b, 0, 0, [0xc0, 0, 0, 0, 0, 0, 0, 0x46]);
const IID_ICLASSFACTORY: [u8; 16] = mkguid(0x00000001, 0, 0, [0xc0, 0, 0, 0, 0, 0, 0, 0x46]);
const CLASS_E_CLASSNOTAVAILABLE: u32 = 0x8004_0111;
const CLASS_E_NOAGGREGATION: u32 = 0x8004_0110;

#[derive(Default, Clone)]
struct Data {
    path: Vec<u8>,
    args: Vec<u8>,
    dir: Vec<u8>,
    desc: Vec<u8>,
    icon: Vec<u8>,
    icon_index: i32,
    show: i32,
    hotkey: u16,
    file: Vec<u8>,
    dirty: bool,
}

/// The object: three interfaces, each a vtable pointer (this - 0, 4, 8).
#[repr(C)]
struct Link {
    vtbl_a: *const u32,
    vtbl_w: *const u32,
    vtbl_pf: *const u32,
    refs: AtomicU32,
    d: Data,
}

type Fp = unsafe extern "C" fn();
#[repr(C)]
struct Vtbl<const N: usize>([Fp; N]);
unsafe impl<const N: usize> Sync for Vtbl<N> {}

macro_rules! thunks {
    ($($n:ident),* $(,)?) => { unsafe extern "C" { $(fn $n();)* } };
}
thunks!(
    __w32t_Rs2LkQueryA, __w32t_Rs2LkAddRefA, __w32t_Rs2LkReleaseA,
    __w32t_Rs2LkGetPathA, __w32t_Rs2LkGetIDList, __w32t_Rs2LkSetIDList, __w32t_Rs2LkGetDescriptionA, __w32t_Rs2LkSetDescriptionA,
    __w32t_Rs2LkGetWorkingDirectoryA, __w32t_Rs2LkSetWorkingDirectoryA, __w32t_Rs2LkGetArgumentsA, __w32t_Rs2LkSetArgumentsA,
    __w32t_Rs2LkGetHotkey, __w32t_Rs2LkSetHotkey, __w32t_Rs2LkGetShowCmd, __w32t_Rs2LkSetShowCmd,
    __w32t_Rs2LkGetIconLocationA, __w32t_Rs2LkSetIconLocationA, __w32t_Rs2LkSetRelativePathA, __w32t_Rs2LkResolve, __w32t_Rs2LkSetPathA,
    __w32t_Rs2LkQueryW, __w32t_Rs2LkAddRefW, __w32t_Rs2LkReleaseW,
    __w32t_Rs2LkGetPathW, __w32t_Rs2LkGetIDListW, __w32t_Rs2LkSetIDListW, __w32t_Rs2LkGetDescriptionW, __w32t_Rs2LkSetDescriptionW,
    __w32t_Rs2LkGetWorkingDirectoryW, __w32t_Rs2LkSetWorkingDirectoryW, __w32t_Rs2LkGetArgumentsW, __w32t_Rs2LkSetArgumentsW,
    __w32t_Rs2LkGetHotkeyW, __w32t_Rs2LkSetHotkeyW, __w32t_Rs2LkGetShowCmdW, __w32t_Rs2LkSetShowCmdW,
    __w32t_Rs2LkGetIconLocationW, __w32t_Rs2LkSetIconLocationW, __w32t_Rs2LkSetRelativePathW, __w32t_Rs2LkResolveW, __w32t_Rs2LkSetPathW,
    __w32t_Rs2LkQueryP, __w32t_Rs2LkAddRefP, __w32t_Rs2LkReleaseP,
    __w32t_Rs2LkGetClassID, __w32t_Rs2LkIsDirty, __w32t_Rs2LkLoad, __w32t_Rs2LkSave, __w32t_Rs2LkSaveCompleted, __w32t_Rs2LkGetCurFile,
    __w32t_Rs2CfQuery, __w32t_Rs2CfAddRef, __w32t_Rs2CfRelease, __w32t_Rs2CfCreateInstance, __w32t_Rs2CfLockServer,
);

static VTBL_A: Vtbl<21> = Vtbl([
    __w32t_Rs2LkQueryA, __w32t_Rs2LkAddRefA, __w32t_Rs2LkReleaseA,
    __w32t_Rs2LkGetPathA, __w32t_Rs2LkGetIDList, __w32t_Rs2LkSetIDList, __w32t_Rs2LkGetDescriptionA, __w32t_Rs2LkSetDescriptionA,
    __w32t_Rs2LkGetWorkingDirectoryA, __w32t_Rs2LkSetWorkingDirectoryA, __w32t_Rs2LkGetArgumentsA, __w32t_Rs2LkSetArgumentsA,
    __w32t_Rs2LkGetHotkey, __w32t_Rs2LkSetHotkey, __w32t_Rs2LkGetShowCmd, __w32t_Rs2LkSetShowCmd,
    __w32t_Rs2LkGetIconLocationA, __w32t_Rs2LkSetIconLocationA, __w32t_Rs2LkSetRelativePathA, __w32t_Rs2LkResolve, __w32t_Rs2LkSetPathA,
]);
static VTBL_W: Vtbl<21> = Vtbl([
    __w32t_Rs2LkQueryW, __w32t_Rs2LkAddRefW, __w32t_Rs2LkReleaseW,
    __w32t_Rs2LkGetPathW, __w32t_Rs2LkGetIDListW, __w32t_Rs2LkSetIDListW, __w32t_Rs2LkGetDescriptionW, __w32t_Rs2LkSetDescriptionW,
    __w32t_Rs2LkGetWorkingDirectoryW, __w32t_Rs2LkSetWorkingDirectoryW, __w32t_Rs2LkGetArgumentsW, __w32t_Rs2LkSetArgumentsW,
    __w32t_Rs2LkGetHotkeyW, __w32t_Rs2LkSetHotkeyW, __w32t_Rs2LkGetShowCmdW, __w32t_Rs2LkSetShowCmdW,
    __w32t_Rs2LkGetIconLocationW, __w32t_Rs2LkSetIconLocationW, __w32t_Rs2LkSetRelativePathW, __w32t_Rs2LkResolveW, __w32t_Rs2LkSetPathW,
]);
static VTBL_PF: Vtbl<9> = Vtbl([
    __w32t_Rs2LkQueryP, __w32t_Rs2LkAddRefP, __w32t_Rs2LkReleaseP,
    __w32t_Rs2LkGetClassID, __w32t_Rs2LkIsDirty, __w32t_Rs2LkLoad, __w32t_Rs2LkSave, __w32t_Rs2LkSaveCompleted, __w32t_Rs2LkGetCurFile,
]);
static VTBL_CF: Vtbl<5> = Vtbl([__w32t_Rs2CfQuery, __w32t_Rs2CfAddRef, __w32t_Rs2CfRelease, __w32t_Rs2CfCreateInstance, __w32t_Rs2CfLockServer]);

/// The class factory: one static object.
#[repr(C)]
struct Factory {
    vtbl: *const u32,
}
unsafe impl Sync for Factory {}
static FACTORY: Factory = Factory { vtbl: VTBL_CF.0.as_ptr() as *const u32 };

fn new_link() -> *mut Link {
    Box::into_raw(Box::new(Link {
        vtbl_a: VTBL_A.0.as_ptr() as *const u32,
        vtbl_w: VTBL_W.0.as_ptr() as *const u32,
        vtbl_pf: VTBL_PF.0.as_ptr() as *const u32,
        refs: AtomicU32::new(1),
        d: Data { show: 1, ..Data::default() },
    }))
}

fn link<'a>(base: u32) -> &'a mut Link {
    unsafe { &mut *(base as *mut Link) }
}

fn query(base: u32, riid: u32, out: *mut u32) -> u32 {
    if out.is_null() {
        return E_POINTER;
    }
    let g = guid(riid);
    let at = if g == IID_IUNKNOWN || g == IID_ISHELLLINKA {
        0
    } else if g == IID_ISHELLLINKW {
        4
    } else if g == IID_IPERSISTFILE || g == IID_IPERSIST {
        8
    } else {
        unsafe { *out = 0 };
        return E_NOINTERFACE;
    };
    link(base).refs.fetch_add(1, Ordering::AcqRel);
    unsafe { *out = base + at };
    S_OK
}

fn add_ref(base: u32) -> u32 {
    link(base).refs.fetch_add(1, Ordering::AcqRel) + 1
}

fn release(base: u32) -> u32 {
    let n = link(base).refs.fetch_sub(1, Ordering::AcqRel) - 1;
    if n == 0 {
        drop(unsafe { Box::from_raw(base as *mut Link) });
    }
    n
}

fn a_in(p: *const u8) -> Vec<u8> {
    unsafe { cstr(p) }.to_vec()
}

fn w_in(p: *const u16) -> Vec<u8> {
    narrow(&wstr(p))
}

/// A string out: A or W, into `cch` characters.
fn out(s: &[u8], buf: u32, cch: u32, wide: bool) -> u32 {
    if wide {
        put_w(s, buf as *mut u16, cch as usize);
    } else {
        put_a(s, buf as *mut u8, cch as usize);
    }
    S_OK
}

fn text_in(p: u32, wide: bool) -> Vec<u8> {
    if wide { w_in(p as *const u16) } else { a_in(p as *const u8) }
}

// ---- IShellLinkA (this = base) and IShellLinkW (this = base + 4) ----

fn get_path(base: u32, buf: u32, cch: u32, fd: u32, wide: bool) -> u32 {
    let d = &link(base).d;
    out(&d.path, buf, cch, wide);
    if fd != 0 {
        // WIN32_FIND_DATA: zeroed, with the target's name.
        let size = if wide { 592 } else { 320 };
        unsafe { core::ptr::write_bytes(fd as *mut u8, 0, size) };
        let name = d.path.rsplit(|&c| c == b'\\').next().unwrap_or(&[]);
        out(name, fd + 44, 260, wide);
    }
    if d.path.is_empty() { S_FALSE } else { S_OK }
}

fn get_id_list(base: u32, out: *mut *mut u8) -> u32 {
    if out.is_null() {
        return E_POINTER;
    }
    let p = path_items(&link(base).d.path).map(|i| alloc_list(&i)).unwrap_or(core::ptr::null_mut());
    unsafe { *out = p };
    if p.is_null() { S_FALSE } else { S_OK }
}

fn set_id_list(base: u32, pidl: *const u8) -> u32 {
    match items_path(&unsafe { decode(pidl) }) {
        Some(p) => {
            let d = &mut link(base).d;
            d.path = p;
            d.dirty = true;
            S_OK
        }
        None => E_INVALIDARG,
    }
}

fn set(base: u32, which: u8, v: Vec<u8>) -> u32 {
    let d = &mut link(base).d;
    match which {
        b'p' => d.path = v,
        b'a' => d.args = v,
        b'w' => d.dir = v,
        b'd' => d.desc = v,
        _ => d.icon = v,
    }
    d.dirty = true;
    S_OK
}

macro_rules! link_methods {
    ($q:ident, $ar:ident, $rel:ident, $gp:ident, $gid:ident, $sid:ident, $gd:ident, $sd:ident, $gw:ident, $sw:ident, $ga:ident, $sa:ident,
     $gh:ident, $sh:ident, $gs:ident, $ss:ident, $gi:ident, $si:ident, $sr:ident, $res:ident, $sp:ident, $off:expr, $wide:expr) => {
        #[unsafe(no_mangle)]
        pub extern "stdcall" fn $q(this: u32, riid: u32, out: *mut u32) -> u32 { query(this - $off, riid, out) }
        #[unsafe(no_mangle)]
        pub extern "stdcall" fn $ar(this: u32) -> u32 { add_ref(this - $off) }
        #[unsafe(no_mangle)]
        pub extern "stdcall" fn $rel(this: u32) -> u32 { release(this - $off) }
        #[unsafe(no_mangle)]
        pub extern "stdcall" fn $gp(this: u32, buf: u32, cch: u32, fd: u32, _flags: u32) -> u32 { get_path(this - $off, buf, cch, fd, $wide) }
        #[unsafe(no_mangle)]
        pub extern "stdcall" fn $gid(this: u32, out: *mut *mut u8) -> u32 { get_id_list(this - $off, out) }
        #[unsafe(no_mangle)]
        pub extern "stdcall" fn $sid(this: u32, pidl: *const u8) -> u32 { set_id_list(this - $off, pidl) }
        #[unsafe(no_mangle)]
        pub extern "stdcall" fn $gd(this: u32, buf: u32, cch: u32) -> u32 { out(&link(this - $off).d.desc, buf, cch, $wide) }
        #[unsafe(no_mangle)]
        pub extern "stdcall" fn $sd(this: u32, s: u32) -> u32 { set(this - $off, b'd', text_in(s, $wide)) }
        #[unsafe(no_mangle)]
        pub extern "stdcall" fn $gw(this: u32, buf: u32, cch: u32) -> u32 { out(&link(this - $off).d.dir, buf, cch, $wide) }
        #[unsafe(no_mangle)]
        pub extern "stdcall" fn $sw(this: u32, s: u32) -> u32 { set(this - $off, b'w', text_in(s, $wide)) }
        #[unsafe(no_mangle)]
        pub extern "stdcall" fn $ga(this: u32, buf: u32, cch: u32) -> u32 { out(&link(this - $off).d.args, buf, cch, $wide) }
        #[unsafe(no_mangle)]
        pub extern "stdcall" fn $sa(this: u32, s: u32) -> u32 { set(this - $off, b'a', text_in(s, $wide)) }
        #[unsafe(no_mangle)]
        pub extern "stdcall" fn $gh(this: u32, out: *mut u16) -> u32 {
            if !out.is_null() { unsafe { *out = link(this - $off).d.hotkey } }
            S_OK
        }
        #[unsafe(no_mangle)]
        pub extern "stdcall" fn $sh(this: u32, k: u32) -> u32 { link(this - $off).d.hotkey = k as u16; S_OK }
        #[unsafe(no_mangle)]
        pub extern "stdcall" fn $gs(this: u32, out: *mut i32) -> u32 {
            if !out.is_null() { unsafe { *out = link(this - $off).d.show } }
            S_OK
        }
        #[unsafe(no_mangle)]
        pub extern "stdcall" fn $ss(this: u32, s: i32) -> u32 { link(this - $off).d.show = s; S_OK }
        #[unsafe(no_mangle)]
        pub extern "stdcall" fn $gi(this: u32, buf: u32, cch: u32, index: *mut i32) -> u32 {
            let d = &link(this - $off).d;
            if !index.is_null() { unsafe { *index = d.icon_index } }
            out(&d.icon, buf, cch, $wide)
        }
        #[unsafe(no_mangle)]
        pub extern "stdcall" fn $si(this: u32, s: u32, index: i32) -> u32 {
            link(this - $off).d.icon_index = index;
            set(this - $off, b'i', text_in(s, $wide))
        }
        #[unsafe(no_mangle)]
        pub extern "stdcall" fn $sr(_this: u32, _s: u32, _res: u32) -> u32 { S_OK }
        #[unsafe(no_mangle)]
        pub extern "stdcall" fn $res(_this: u32, _hwnd: u32, _flags: u32) -> u32 { S_OK }
        #[unsafe(no_mangle)]
        pub extern "stdcall" fn $sp(this: u32, s: u32) -> u32 { set(this - $off, b'p', text_in(s, $wide)) }
    };
}

link_methods!(Rs2LkQueryA, Rs2LkAddRefA, Rs2LkReleaseA, Rs2LkGetPathA, Rs2LkGetIDList, Rs2LkSetIDList, Rs2LkGetDescriptionA, Rs2LkSetDescriptionA,
    Rs2LkGetWorkingDirectoryA, Rs2LkSetWorkingDirectoryA, Rs2LkGetArgumentsA, Rs2LkSetArgumentsA, Rs2LkGetHotkey, Rs2LkSetHotkey, Rs2LkGetShowCmd,
    Rs2LkSetShowCmd, Rs2LkGetIconLocationA, Rs2LkSetIconLocationA, Rs2LkSetRelativePathA, Rs2LkResolve, Rs2LkSetPathA, 0, false);
link_methods!(Rs2LkQueryW, Rs2LkAddRefW, Rs2LkReleaseW, Rs2LkGetPathW, Rs2LkGetIDListW, Rs2LkSetIDListW, Rs2LkGetDescriptionW, Rs2LkSetDescriptionW,
    Rs2LkGetWorkingDirectoryW, Rs2LkSetWorkingDirectoryW, Rs2LkGetArgumentsW, Rs2LkSetArgumentsW, Rs2LkGetHotkeyW, Rs2LkSetHotkeyW, Rs2LkGetShowCmdW,
    Rs2LkSetShowCmdW, Rs2LkGetIconLocationW, Rs2LkSetIconLocationW, Rs2LkSetRelativePathW, Rs2LkResolveW, Rs2LkSetPathW, 4, true);

// ---- IPersistFile (this = base + 8) ----

#[unsafe(no_mangle)]
pub extern "stdcall" fn Rs2LkQueryP(this: u32, riid: u32, out: *mut u32) -> u32 {
    query(this - 8, riid, out)
}
#[unsafe(no_mangle)]
pub extern "stdcall" fn Rs2LkAddRefP(this: u32) -> u32 {
    add_ref(this - 8)
}
#[unsafe(no_mangle)]
pub extern "stdcall" fn Rs2LkReleaseP(this: u32) -> u32 {
    release(this - 8)
}
#[unsafe(no_mangle)]
pub extern "stdcall" fn Rs2LkGetClassID(_this: u32, out: *mut [u8; 16]) -> u32 {
    if out.is_null() {
        return E_POINTER;
    }
    unsafe { *out = CLSID_SHELLLINK };
    S_OK
}
#[unsafe(no_mangle)]
pub extern "stdcall" fn Rs2LkIsDirty(this: u32) -> u32 {
    if link(this - 8).d.dirty { S_OK } else { S_FALSE }
}
#[unsafe(no_mangle)]
pub extern "stdcall" fn Rs2LkLoad(this: u32, name: *const u16, _mode: u32) -> u32 {
    let file = narrow(&wstr(name));
    let Some(bytes) = read_file(&file) else { return E_FILE_NOT_FOUND };
    match parse(&bytes) {
        Some(mut d) => {
            d.file = file;
            link(this - 8).d = d;
            S_OK
        }
        None => E_FAIL,
    }
}
#[unsafe(no_mangle)]
pub extern "stdcall" fn Rs2LkSave(this: u32, name: *const u16, remember: i32) -> u32 {
    let l = link(this - 8);
    let file = if name.is_null() { l.d.file.clone() } else { narrow(&wstr(name)) };
    if file.is_empty() {
        return E_INVALIDARG;
    }
    if !write_file(&file, &build(&l.d)) {
        return 0x8007_0000 | (unsafe { GetLastError() } & 0xffff);
    }
    if name.is_null() || remember != 0 {
        l.d.file = file;
        l.d.dirty = false;
    }
    S_OK
}
#[unsafe(no_mangle)]
pub extern "stdcall" fn Rs2LkSaveCompleted(_this: u32, _name: *const u16) -> u32 {
    S_OK
}
#[unsafe(no_mangle)]
pub extern "stdcall" fn Rs2LkGetCurFile(this: u32, out: *mut *mut u8) -> u32 {
    if out.is_null() {
        return E_POINTER;
    }
    let f = &link(this - 8).d.file;
    let mut w: Vec<u8> = to_wide(f).iter().flat_map(|c| c.to_le_bytes()).collect();
    w.extend_from_slice(&[0, 0]);
    unsafe { *out = task_alloc(&w) };
    if f.is_empty() { S_FALSE } else { S_OK }
}

// ---- The class factory and DllGetClassObject ----

#[unsafe(no_mangle)]
pub extern "stdcall" fn Rs2CfQuery(this: u32, riid: u32, out: *mut u32) -> u32 {
    if out.is_null() {
        return E_POINTER;
    }
    let g = guid(riid);
    if g == IID_IUNKNOWN || g == IID_ICLASSFACTORY {
        unsafe { *out = this };
        return S_OK;
    }
    unsafe { *out = 0 };
    E_NOINTERFACE
}
#[unsafe(no_mangle)]
pub extern "stdcall" fn Rs2CfAddRef(_this: u32) -> u32 {
    2
}
#[unsafe(no_mangle)]
pub extern "stdcall" fn Rs2CfRelease(_this: u32) -> u32 {
    1
}
#[unsafe(no_mangle)]
pub extern "stdcall" fn Rs2CfCreateInstance(_this: u32, outer: u32, riid: u32, out: *mut u32) -> u32 {
    if out.is_null() {
        return E_POINTER;
    }
    unsafe { *out = 0 };
    if outer != 0 {
        return CLASS_E_NOAGGREGATION;
    }
    let l = new_link() as u32;
    let r = query(l, riid, out);
    release(l);
    r
}
#[unsafe(no_mangle)]
pub extern "stdcall" fn Rs2CfLockServer(_this: u32, _lock: i32) -> u32 {
    S_OK
}

/// DllGetClassObject: the ShellLink class's factory.
#[unsafe(no_mangle)]
pub extern "stdcall" fn DllGetClassObject(clsid: u32, riid: u32, out: *mut u32) -> u32 {
    if out.is_null() {
        return E_POINTER;
    }
    unsafe { *out = 0 };
    if guid(clsid) != CLSID_SHELLLINK {
        return CLASS_E_CLASSNOTAVAILABLE;
    }
    Rs2CfQuery(&FACTORY as *const Factory as u32, riid, out)
}

/// DllCanUnloadNow: W32SHELL stays.
#[unsafe(no_mangle)]
pub extern "stdcall" fn DllCanUnloadNow() -> u32 {
    S_FALSE
}

// ---- The .lnk file ----

const HAS_LINK_INFO: u32 = 0x2;
const HAS_NAME: u32 = 0x4;
const HAS_RELATIVE_PATH: u32 = 0x8;
const HAS_WORKING_DIR: u32 = 0x10;
const HAS_ARGUMENTS: u32 = 0x20;
const HAS_ICON_LOCATION: u32 = 0x40;
const IS_UNICODE: u32 = 0x80;
const HAS_ID_LIST: u32 = 0x1;

fn put16(v: &mut Vec<u8>, x: u16) {
    v.extend_from_slice(&x.to_le_bytes());
}
fn put32(v: &mut Vec<u8>, x: u32) {
    v.extend_from_slice(&x.to_le_bytes());
}

/// The shortcut as a .lnk file: header, LinkInfo (the target's local
/// path), then each string (description, working directory, arguments,
/// icon) as a count and UTF-16.
fn build(d: &Data) -> Vec<u8> {
    let mut flags = IS_UNICODE;
    let strings: [(u32, &[u8]); 4] = [(HAS_NAME, &d.desc), (HAS_WORKING_DIR, &d.dir), (HAS_ARGUMENTS, &d.args), (HAS_ICON_LOCATION, &d.icon)];
    if !d.path.is_empty() {
        flags |= HAS_LINK_INFO;
    }
    for (f, s) in strings {
        if !s.is_empty() {
            flags |= f;
        }
    }
    let mut v = Vec::new();
    put32(&mut v, 0x4c);
    v.extend_from_slice(&CLSID_SHELLLINK);
    put32(&mut v, flags);
    // FILE_ATTRIBUTE_ARCHIVE; no times or size.
    put32(&mut v, 0x20);
    v.extend_from_slice(&[0; 28]);
    put32(&mut v, d.icon_index as u32);
    put32(&mut v, d.show as u32);
    put16(&mut v, d.hotkey);
    v.extend_from_slice(&[0; 10]);
    if !d.path.is_empty() {
        // LinkInfo: header (0x1C), VolumeID (a fixed disk, no label), the
        // local base path, an empty common path suffix.
        let volume: [u8; 17] = [17, 0, 0, 0, 3, 0, 0, 0, 0, 0, 0, 0, 0x10, 0, 0, 0, 0];
        let vol_off = 0x1c;
        let base_off = vol_off + volume.len();
        let suffix_off = base_off + d.path.len() + 1;
        let size = suffix_off + 1;
        put32(&mut v, size as u32);
        put32(&mut v, 0x1c);
        put32(&mut v, 1); // VolumeIDAndLocalBasePath
        put32(&mut v, vol_off as u32);
        put32(&mut v, base_off as u32);
        put32(&mut v, 0);
        put32(&mut v, suffix_off as u32);
        v.extend_from_slice(&volume);
        v.extend_from_slice(&d.path);
        v.push(0);
        v.push(0);
    }
    for (f, s) in strings {
        if flags & f != 0 {
            let w = to_wide(s);
            put16(&mut v, w.len() as u16);
            for c in w {
                put16(&mut v, c);
            }
        }
    }
    // The terminal block.
    put32(&mut v, 0);
    v
}

fn parse(b: &[u8]) -> Option<Data> {
    let r16 = |o: usize| b.get(o..o + 2).map(|s| u16::from_le_bytes([s[0], s[1]]) as usize);
    let r32 = |o: usize| b.get(o..o + 4).map(|s| u32::from_le_bytes(s.try_into().unwrap()) as usize);
    if r32(0)? != 0x4c || b.get(4..20)? != CLSID_SHELLLINK {
        return None;
    }
    let flags = r32(20)? as u32;
    let mut d = Data { icon_index: r32(56)? as i32, show: r32(60)? as i32, hotkey: r16(64)? as u16, ..Data::default() };
    let mut at = 0x4c;
    if flags & HAS_ID_LIST != 0 {
        at += 2 + r16(at)?;
    }
    if flags & HAS_LINK_INFO != 0 {
        let size = r32(at)?;
        let info = b.get(at..at + size)?;
        let lflags = r32(at + 8)?;
        let cstr_at = |o: usize| info.get(o..).map(|s| s[..s.iter().position(|&c| c == 0).unwrap_or(s.len())].to_vec());
        if lflags & 1 != 0 {
            let mut p = cstr_at(r32(at + 16)?)?;
            let suffix = cstr_at(r32(at + 24)?).unwrap_or_default();
            if !suffix.is_empty() && !p.ends_with(b"\\") {
                p.push(b'\\');
            }
            p.extend_from_slice(&suffix);
            d.path = p;
        }
        at += size;
    }
    let unicode = flags & IS_UNICODE != 0;
    let next = |at: &mut usize| -> Option<Vec<u8>> {
        let n = r16(*at)?;
        *at += 2;
        let s = if unicode {
            let w: Vec<u16> = (0..n).map(|i| r16(*at + 2 * i).unwrap_or(0) as u16).collect();
            *at += 2 * n;
            narrow(&w)
        } else {
            let s = b.get(*at..*at + n)?.to_vec();
            *at += n;
            s
        };
        Some(s)
    };
    if flags & HAS_NAME != 0 {
        d.desc = next(&mut at)?;
    }
    if flags & HAS_RELATIVE_PATH != 0 {
        let rel = next(&mut at)?;
        if d.path.is_empty() {
            d.path = rel;
        }
    }
    if flags & HAS_WORKING_DIR != 0 {
        d.dir = next(&mut at)?;
    }
    if flags & HAS_ARGUMENTS != 0 {
        d.args = next(&mut at)?;
    }
    if flags & HAS_ICON_LOCATION != 0 {
        d.icon = next(&mut at)?;
    }
    Some(d)
}

fn read_file(path: &[u8]) -> Option<Vec<u8>> {
    let p = z(path);
    // GENERIC_READ, share read, OPEN_EXISTING.
    let h = unsafe { CreateFileA(p.as_ptr(), 0x8000_0000, 1, 0, 3, 0, 0) };
    if h == u32::MAX {
        return None;
    }
    let n = unsafe { GetFileSize(h, 0) };
    let mut v = alloc::vec![0u8; if n == u32::MAX { 0 } else { n as usize }];
    let mut got = 0u32;
    let ok = unsafe { ReadFile(h, v.as_mut_ptr(), v.len() as u32, &mut got, 0) } != 0;
    unsafe { CloseHandle(h) };
    v.truncate(got as usize);
    ok.then_some(v)
}

fn write_file(path: &[u8], data: &[u8]) -> bool {
    let p = z(path);
    // GENERIC_WRITE, CREATE_ALWAYS.
    let h = unsafe { CreateFileA(p.as_ptr(), 0x4000_0000, 0, 0, 2, 0x80, 0) };
    if h == u32::MAX {
        return false;
    }
    let mut put = 0u32;
    let ok = unsafe { WriteFile(h, data.as_ptr(), data.len() as u32, &mut put, 0) } != 0 && put as usize == data.len();
    unsafe { CloseHandle(h) };
    ok
}
