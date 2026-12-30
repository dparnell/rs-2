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

/// The object: three interfaces, each a vtable pointer (this - 0, W, 2 * W).
#[repr(C)]
struct Link {
    vtbl_a: *const usize,
    vtbl_w: *const usize,
    vtbl_pf: *const usize,
    refs: AtomicU32,
    d: Data,
}

type Fp = unsafe extern "C" fn();
#[repr(C)]
pub struct Vtbl<const N: usize>(pub [Fp; N]);
unsafe impl<const N: usize> Sync for Vtbl<N> {}

#[cfg(target_arch = "x86")]
macro_rules! thunks {
    ($($n:ident),* $(,)?) => { unsafe extern "C" { $(fn $n();)* } };
}
/// Win64 has no thunks: each name is a jump to the method itself.
#[cfg(target_arch = "x86_64")]
macro_rules! thunks {
    ($($n:ident = $f:ident),* $(,)?) => { $(
        core::arch::global_asm!(concat!(stringify!($n), ":"), "jmp {f}", f = sym $f);
        unsafe extern "C" { fn $n(); }
    )* };
}
#[cfg(target_arch = "x86")]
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
#[cfg(target_arch = "x86_64")]
thunks!(
    __w32t_Rs2LkQueryA = Rs2LkQueryA,
    __w32t_Rs2LkAddRefA = Rs2LkAddRefA,
    __w32t_Rs2LkReleaseA = Rs2LkReleaseA,
    __w32t_Rs2LkGetPathA = Rs2LkGetPathA,
    __w32t_Rs2LkGetIDList = Rs2LkGetIDList,
    __w32t_Rs2LkSetIDList = Rs2LkSetIDList,
    __w32t_Rs2LkGetDescriptionA = Rs2LkGetDescriptionA,
    __w32t_Rs2LkSetDescriptionA = Rs2LkSetDescriptionA,
    __w32t_Rs2LkGetWorkingDirectoryA = Rs2LkGetWorkingDirectoryA,
    __w32t_Rs2LkSetWorkingDirectoryA = Rs2LkSetWorkingDirectoryA,
    __w32t_Rs2LkGetArgumentsA = Rs2LkGetArgumentsA,
    __w32t_Rs2LkSetArgumentsA = Rs2LkSetArgumentsA,
    __w32t_Rs2LkGetHotkey = Rs2LkGetHotkey,
    __w32t_Rs2LkSetHotkey = Rs2LkSetHotkey,
    __w32t_Rs2LkGetShowCmd = Rs2LkGetShowCmd,
    __w32t_Rs2LkSetShowCmd = Rs2LkSetShowCmd,
    __w32t_Rs2LkGetIconLocationA = Rs2LkGetIconLocationA,
    __w32t_Rs2LkSetIconLocationA = Rs2LkSetIconLocationA,
    __w32t_Rs2LkSetRelativePathA = Rs2LkSetRelativePathA,
    __w32t_Rs2LkResolve = Rs2LkResolve,
    __w32t_Rs2LkSetPathA = Rs2LkSetPathA,
    __w32t_Rs2LkQueryW = Rs2LkQueryW,
    __w32t_Rs2LkAddRefW = Rs2LkAddRefW,
    __w32t_Rs2LkReleaseW = Rs2LkReleaseW,
    __w32t_Rs2LkGetPathW = Rs2LkGetPathW,
    __w32t_Rs2LkGetIDListW = Rs2LkGetIDListW,
    __w32t_Rs2LkSetIDListW = Rs2LkSetIDListW,
    __w32t_Rs2LkGetDescriptionW = Rs2LkGetDescriptionW,
    __w32t_Rs2LkSetDescriptionW = Rs2LkSetDescriptionW,
    __w32t_Rs2LkGetWorkingDirectoryW = Rs2LkGetWorkingDirectoryW,
    __w32t_Rs2LkSetWorkingDirectoryW = Rs2LkSetWorkingDirectoryW,
    __w32t_Rs2LkGetArgumentsW = Rs2LkGetArgumentsW,
    __w32t_Rs2LkSetArgumentsW = Rs2LkSetArgumentsW,
    __w32t_Rs2LkGetHotkeyW = Rs2LkGetHotkeyW,
    __w32t_Rs2LkSetHotkeyW = Rs2LkSetHotkeyW,
    __w32t_Rs2LkGetShowCmdW = Rs2LkGetShowCmdW,
    __w32t_Rs2LkSetShowCmdW = Rs2LkSetShowCmdW,
    __w32t_Rs2LkGetIconLocationW = Rs2LkGetIconLocationW,
    __w32t_Rs2LkSetIconLocationW = Rs2LkSetIconLocationW,
    __w32t_Rs2LkSetRelativePathW = Rs2LkSetRelativePathW,
    __w32t_Rs2LkResolveW = Rs2LkResolveW,
    __w32t_Rs2LkSetPathW = Rs2LkSetPathW,
    __w32t_Rs2LkQueryP = Rs2LkQueryP,
    __w32t_Rs2LkAddRefP = Rs2LkAddRefP,
    __w32t_Rs2LkReleaseP = Rs2LkReleaseP,
    __w32t_Rs2LkGetClassID = Rs2LkGetClassID,
    __w32t_Rs2LkIsDirty = Rs2LkIsDirty,
    __w32t_Rs2LkLoad = Rs2LkLoad,
    __w32t_Rs2LkSave = Rs2LkSave,
    __w32t_Rs2LkSaveCompleted = Rs2LkSaveCompleted,
    __w32t_Rs2LkGetCurFile = Rs2LkGetCurFile,
    __w32t_Rs2CfQuery = Rs2CfQuery,
    __w32t_Rs2CfAddRef = Rs2CfAddRef,
    __w32t_Rs2CfRelease = Rs2CfRelease,
    __w32t_Rs2CfCreateInstance = Rs2CfCreateInstance,
    __w32t_Rs2CfLockServer = Rs2CfLockServer,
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
    vtbl: *const usize,
}
unsafe impl Sync for Factory {}
static FACTORY: Factory = Factory { vtbl: VTBL_CF.0.as_ptr() as *const usize };
/// AutoComplete's.
static AC_FACTORY: Factory = Factory { vtbl: VTBL_CF.0.as_ptr() as *const usize };
/// The file dialogs' (Open, Save As).
static FD_FACTORY: [Factory; 2] = [Factory { vtbl: VTBL_CF.0.as_ptr() as *const usize }, Factory { vtbl: VTBL_CF.0.as_ptr() as *const usize }];

fn new_link() -> *mut Link {
    Box::into_raw(Box::new(Link {
        vtbl_a: VTBL_A.0.as_ptr() as *const usize,
        vtbl_w: VTBL_W.0.as_ptr() as *const usize,
        vtbl_pf: VTBL_PF.0.as_ptr() as *const usize,
        refs: AtomicU32::new(1),
        d: Data { show: 1, ..Data::default() },
    }))
}

fn link<'a>(base: usize) -> &'a mut Link {
    unsafe { &mut *(base as *mut Link) }
}

fn query(base: usize, riid: usize, out: *mut usize) -> u32 {
    if out.is_null() {
        return E_POINTER;
    }
    let g = guid(riid);
    let off = if g == IID_IUNKNOWN || g == IID_ISHELLLINKA {
        0
    } else if g == IID_ISHELLLINKW {
        W
    } else if g == IID_IPERSISTFILE || g == IID_IPERSIST {
        2 * W
    } else {
        unsafe { *out = 0 };
        return E_NOINTERFACE;
    };
    link(base).refs.fetch_add(1, Ordering::AcqRel);
    unsafe { *out = base + off };
    S_OK
}

fn add_ref(base: usize) -> u32 {
    link(base).refs.fetch_add(1, Ordering::AcqRel) + 1
}

fn release(base: usize) -> u32 {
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
fn out(s: &[u8], buf: usize, cch: u32, wide: bool) -> u32 {
    if wide {
        put_w(s, buf as *mut u16, cch as usize);
    } else {
        put_a(s, buf as *mut u8, cch as usize);
    }
    S_OK
}

fn text_in(p: usize, wide: bool) -> Vec<u8> {
    if wide { w_in(p as *const u16) } else { a_in(p as *const u8) }
}

// ---- IShellLinkA (this = base) and IShellLinkW (this = base + W) ----

fn get_path(base: usize, buf: usize, cch: u32, fd: usize, wide: bool) -> u32 {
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

fn get_id_list(base: usize, out: *mut *mut u8) -> u32 {
    if out.is_null() {
        return E_POINTER;
    }
    let p = path_items(&link(base).d.path).map(|i| alloc_list(&i)).unwrap_or(core::ptr::null_mut());
    unsafe { *out = p };
    if p.is_null() { S_FALSE } else { S_OK }
}

fn set_id_list(base: usize, pidl: *const u8) -> u32 {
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

fn set(base: usize, which: u8, v: Vec<u8>) -> u32 {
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
        pub extern "stdcall" fn $q(this: usize, riid: usize, out: *mut usize) -> u32 { query(this - $off, riid, out) }
        #[unsafe(no_mangle)]
        pub extern "stdcall" fn $ar(this: usize) -> u32 { add_ref(this - $off) }
        #[unsafe(no_mangle)]
        pub extern "stdcall" fn $rel(this: usize) -> u32 { release(this - $off) }
        #[unsafe(no_mangle)]
        pub extern "stdcall" fn $gp(this: usize, buf: usize, cch: u32, fd: usize, _flags: u32) -> u32 { get_path(this - $off, buf, cch, fd, $wide) }
        #[unsafe(no_mangle)]
        pub extern "stdcall" fn $gid(this: usize, out: *mut *mut u8) -> u32 { get_id_list(this - $off, out) }
        #[unsafe(no_mangle)]
        pub extern "stdcall" fn $sid(this: usize, pidl: *const u8) -> u32 { set_id_list(this - $off, pidl) }
        #[unsafe(no_mangle)]
        pub extern "stdcall" fn $gd(this: usize, buf: usize, cch: u32) -> u32 { out(&link(this - $off).d.desc, buf, cch, $wide) }
        #[unsafe(no_mangle)]
        pub extern "stdcall" fn $sd(this: usize, s: usize) -> u32 { set(this - $off, b'd', text_in(s, $wide)) }
        #[unsafe(no_mangle)]
        pub extern "stdcall" fn $gw(this: usize, buf: usize, cch: u32) -> u32 { out(&link(this - $off).d.dir, buf, cch, $wide) }
        #[unsafe(no_mangle)]
        pub extern "stdcall" fn $sw(this: usize, s: usize) -> u32 { set(this - $off, b'w', text_in(s, $wide)) }
        #[unsafe(no_mangle)]
        pub extern "stdcall" fn $ga(this: usize, buf: usize, cch: u32) -> u32 { out(&link(this - $off).d.args, buf, cch, $wide) }
        #[unsafe(no_mangle)]
        pub extern "stdcall" fn $sa(this: usize, s: usize) -> u32 { set(this - $off, b'a', text_in(s, $wide)) }
        #[unsafe(no_mangle)]
        pub extern "stdcall" fn $gh(this: usize, out: *mut u16) -> u32 {
            if !out.is_null() { unsafe { *out = link(this - $off).d.hotkey } }
            S_OK
        }
        #[unsafe(no_mangle)]
        pub extern "stdcall" fn $sh(this: usize, k: u32) -> u32 { link(this - $off).d.hotkey = k as u16; S_OK }
        #[unsafe(no_mangle)]
        pub extern "stdcall" fn $gs(this: usize, out: *mut i32) -> u32 {
            if !out.is_null() { unsafe { *out = link(this - $off).d.show } }
            S_OK
        }
        #[unsafe(no_mangle)]
        pub extern "stdcall" fn $ss(this: usize, s: i32) -> u32 { link(this - $off).d.show = s; S_OK }
        #[unsafe(no_mangle)]
        pub extern "stdcall" fn $gi(this: usize, buf: usize, cch: u32, index: *mut i32) -> u32 {
            let d = &link(this - $off).d;
            if !index.is_null() { unsafe { *index = d.icon_index } }
            out(&d.icon, buf, cch, $wide)
        }
        #[unsafe(no_mangle)]
        pub extern "stdcall" fn $si(this: usize, s: usize, index: i32) -> u32 {
            link(this - $off).d.icon_index = index;
            set(this - $off, b'i', text_in(s, $wide))
        }
        #[unsafe(no_mangle)]
        pub extern "stdcall" fn $sr(_this: usize, _s: usize, _res: u32) -> u32 { S_OK }
        #[unsafe(no_mangle)]
        pub extern "stdcall" fn $res(_this: usize, _hwnd: u32, _flags: u32) -> u32 { S_OK }
        #[unsafe(no_mangle)]
        pub extern "stdcall" fn $sp(this: usize, s: usize) -> u32 { set(this - $off, b'p', text_in(s, $wide)) }
    };
}

link_methods!(Rs2LkQueryA, Rs2LkAddRefA, Rs2LkReleaseA, Rs2LkGetPathA, Rs2LkGetIDList, Rs2LkSetIDList, Rs2LkGetDescriptionA, Rs2LkSetDescriptionA,
    Rs2LkGetWorkingDirectoryA, Rs2LkSetWorkingDirectoryA, Rs2LkGetArgumentsA, Rs2LkSetArgumentsA, Rs2LkGetHotkey, Rs2LkSetHotkey, Rs2LkGetShowCmd,
    Rs2LkSetShowCmd, Rs2LkGetIconLocationA, Rs2LkSetIconLocationA, Rs2LkSetRelativePathA, Rs2LkResolve, Rs2LkSetPathA, 0, false);
link_methods!(Rs2LkQueryW, Rs2LkAddRefW, Rs2LkReleaseW, Rs2LkGetPathW, Rs2LkGetIDListW, Rs2LkSetIDListW, Rs2LkGetDescriptionW, Rs2LkSetDescriptionW,
    Rs2LkGetWorkingDirectoryW, Rs2LkSetWorkingDirectoryW, Rs2LkGetArgumentsW, Rs2LkSetArgumentsW, Rs2LkGetHotkeyW, Rs2LkSetHotkeyW, Rs2LkGetShowCmdW,
    Rs2LkSetShowCmdW, Rs2LkGetIconLocationW, Rs2LkSetIconLocationW, Rs2LkSetRelativePathW, Rs2LkResolveW, Rs2LkSetPathW, W, true);

// ---- IPersistFile (this = base + 2 * W) ----

#[unsafe(no_mangle)]
pub extern "stdcall" fn Rs2LkQueryP(this: usize, riid: usize, out: *mut usize) -> u32 {
    query(this - 2 * W, riid, out)
}
#[unsafe(no_mangle)]
pub extern "stdcall" fn Rs2LkAddRefP(this: usize) -> u32 {
    add_ref(this - 2 * W)
}
#[unsafe(no_mangle)]
pub extern "stdcall" fn Rs2LkReleaseP(this: usize) -> u32 {
    release(this - 2 * W)
}
#[unsafe(no_mangle)]
pub extern "stdcall" fn Rs2LkGetClassID(_this: usize, out: *mut [u8; 16]) -> u32 {
    if out.is_null() {
        return E_POINTER;
    }
    unsafe { *out = CLSID_SHELLLINK };
    S_OK
}
#[unsafe(no_mangle)]
pub extern "stdcall" fn Rs2LkIsDirty(this: usize) -> u32 {
    if link(this - 2 * W).d.dirty { S_OK } else { S_FALSE }
}
#[unsafe(no_mangle)]
pub extern "stdcall" fn Rs2LkLoad(this: usize, name: *const u16, _mode: u32) -> u32 {
    let file = narrow(&wstr(name));
    let Some(bytes) = read_file(&file) else { return E_FILE_NOT_FOUND };
    match parse(&bytes) {
        Some(mut d) => {
            d.file = file;
            link(this - 2 * W).d = d;
            S_OK
        }
        None => E_FAIL,
    }
}
#[unsafe(no_mangle)]
pub extern "stdcall" fn Rs2LkSave(this: usize, name: *const u16, remember: i32) -> u32 {
    let l = link(this - 2 * W);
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
pub extern "stdcall" fn Rs2LkSaveCompleted(_this: usize, _name: *const u16) -> u32 {
    S_OK
}
#[unsafe(no_mangle)]
pub extern "stdcall" fn Rs2LkGetCurFile(this: usize, out: *mut *mut u8) -> u32 {
    if out.is_null() {
        return E_POINTER;
    }
    let f = &link(this - 2 * W).d.file;
    let mut w: Vec<u8> = to_wide(f).iter().flat_map(|c| c.to_le_bytes()).collect();
    w.extend_from_slice(&[0, 0]);
    unsafe { *out = task_alloc(&w) };
    if f.is_empty() { S_FALSE } else { S_OK }
}

// ---- The class factory and DllGetClassObject ----

#[unsafe(no_mangle)]
pub extern "stdcall" fn Rs2CfQuery(this: usize, riid: usize, out: *mut usize) -> u32 {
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
pub extern "stdcall" fn Rs2CfAddRef(_this: usize) -> u32 {
    2
}
#[unsafe(no_mangle)]
pub extern "stdcall" fn Rs2CfRelease(_this: usize) -> u32 {
    1
}
#[unsafe(no_mangle)]
pub extern "stdcall" fn Rs2CfCreateInstance(this: usize, outer: usize, riid: usize, out: *mut usize) -> u32 {
    if out.is_null() {
        return E_POINTER;
    }
    unsafe { *out = 0 };
    if outer != 0 {
        return CLASS_E_NOAGGREGATION;
    }
    if this == &AC_FACTORY as *const Factory as usize {
        return crate::autocomp::Rs2AcQuery(&crate::autocomp::OBJECT as *const _ as usize, riid, out);
    }
    if let Some(i) = FD_FACTORY.iter().position(|f| f as *const Factory as usize == this) {
        return crate::filedlg::create(i == 1, riid, out);
    }
    let l = new_link() as usize;
    let r = query(l, riid, out);
    release(l);
    r
}
#[unsafe(no_mangle)]
pub extern "stdcall" fn Rs2CfLockServer(_this: usize, _lock: i32) -> u32 {
    S_OK
}

/// DllGetClassObject: the factories of ShellLink, AutoComplete and the
/// file dialogs.
#[unsafe(no_mangle)]
pub extern "stdcall" fn DllGetClassObject(clsid: usize, riid: usize, out: *mut usize) -> u32 {
    if out.is_null() {
        return E_POINTER;
    }
    unsafe { *out = 0 };
    let f = match guid(clsid) {
        CLSID_SHELLLINK => &FACTORY,
        crate::autocomp::CLSID_AUTOCOMPLETE => &AC_FACTORY,
        crate::filedlg::CLSID_OPEN => &FD_FACTORY[0],
        crate::filedlg::CLSID_SAVE => &FD_FACTORY[1],
        _ => return CLASS_E_CLASSNOTAVAILABLE,
    };
    Rs2CfQuery(f as *const Factory as usize, riid, out)
}

/// DllCanUnloadNow: W32SHELL stays.
#[unsafe(no_mangle)]
pub extern "stdcall" fn DllCanUnloadNow() -> u32 {
    S_FALSE
}

// ---- The .lnk file (crates/shlink) ----

fn build(d: &Data) -> Vec<u8> {
    shlink::build(&shlink::Link {
        path: d.path.clone(),
        args: d.args.clone(),
        dir: d.dir.clone(),
        desc: d.desc.clone(),
        icon: d.icon.clone(),
        icon_index: d.icon_index,
        show: d.show,
        hotkey: d.hotkey,
    })
}

fn parse(b: &[u8]) -> Option<Data> {
    let l = shlink::parse(b)?;
    Some(Data { path: l.path, args: l.args, dir: l.dir, desc: l.desc, icon: l.icon, icon_index: l.icon_index, show: l.show, hotkey: l.hotkey, ..Data::default() })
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
