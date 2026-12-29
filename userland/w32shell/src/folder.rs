//! The shell namespace: IShellFolder2 for the desktop, My Computer, the
//! drives and file system folders (one object type, its items an
//! absolute list), and IEnumIDList for what is in them. Each method is
//! an exported function, so that it has W32's thunk (Windows callers'
//! stacks are 4-aligned), and the vtables are the thunks.
//!
//! Names come back as STRRET_CSTR. Details (IShellFolder2's
//! GetDetailsOf) are Name, Size, Type and Date Modified, or for My
//! Computer Name, Type, Total Size and Free Space.

use alloc::boxed::Box;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU32, Ordering};

use crate::pidl::*;
use crate::*;

pub const IID_IUNKNOWN: [u8; 16] = mkguid(0, 0, 0, [0xc0, 0, 0, 0, 0, 0, 0, 0x46]);
pub const IID_ISHELLFOLDER: [u8; 16] = mkguid(0x000214e6, 0, 0, [0xc0, 0, 0, 0, 0, 0, 0, 0x46]);
pub const IID_ISHELLFOLDER2: [u8; 16] = mkguid(0x93f2f68c, 0x1d1b, 0x11d3, [0xa3, 0x0e, 0x00, 0xc0, 0x4f, 0x79, 0xab, 0xd1]);
pub const IID_IENUMIDLIST: [u8; 16] = mkguid(0x000214f2, 0, 0, [0xc0, 0, 0, 0, 0, 0, 0, 0x46]);

const SHCONTF_FOLDERS: u32 = 0x20;
const SHCONTF_NONFOLDERS: u32 = 0x40;
const SHCONTF_INCLUDEHIDDEN: u32 = 0x80;

const SHGDN_INFOLDER: u32 = 0x1;
const SHGDN_FORPARSING: u32 = 0x8000;

pub const SFGAO_CANCOPY: u32 = 0x1;
pub const SFGAO_CANMOVE: u32 = 0x2;
pub const SFGAO_CANLINK: u32 = 0x4;
pub const SFGAO_CANRENAME: u32 = 0x10;
pub const SFGAO_CANDELETE: u32 = 0x20;
pub const SFGAO_HASPROPSHEET: u32 = 0x40;
pub const SFGAO_DROPTARGET: u32 = 0x100;
pub const SFGAO_READONLY: u32 = 0x40000;
pub const SFGAO_GHOSTED: u32 = 0x80000;
pub const SFGAO_STREAM: u32 = 0x400000;
pub const SFGAO_REMOVABLE: u32 = 0x2000000;
pub const SFGAO_FILESYSANCESTOR: u32 = 0x1000_0000;
pub const SFGAO_FOLDER: u32 = 0x2000_0000;
pub const SFGAO_FILESYSTEM: u32 = 0x4000_0000;
pub const SFGAO_HASSUBFOLDER: u32 = 0x8000_0000;

const STRRET_CSTR: u32 = 2;
const NETWORK_GUID: &[u8] = b"::{208D2C60-3AEA-1069-A2D7-08002B30309D}";
const COMPUTER_GUID: &[u8] = b"::{20D04FE0-3AEA-1069-A2D8-08002B30309D}";

// ---- The objects ----

#[repr(C)]
struct Folder {
    vtbl: *const usize,
    refs: AtomicU32,
    /// The folder's absolute item list.
    items: Vec<Item>,
}

#[repr(C)]
struct Enum {
    vtbl: *const usize,
    refs: AtomicU32,
    /// The items (one level each) and the next one.
    list: Vec<Item>,
    at: usize,
}

unsafe extern "C" {
    #[cfg_attr(target_arch = "x86_64", link_name = "Rs2SfQuery")]
    fn __w32t_Rs2SfQuery();
    #[cfg_attr(target_arch = "x86_64", link_name = "Rs2SfAddRef")]
    fn __w32t_Rs2SfAddRef();
    #[cfg_attr(target_arch = "x86_64", link_name = "Rs2SfRelease")]
    fn __w32t_Rs2SfRelease();
    #[cfg_attr(target_arch = "x86_64", link_name = "Rs2SfParseDisplayName")]
    fn __w32t_Rs2SfParseDisplayName();
    #[cfg_attr(target_arch = "x86_64", link_name = "Rs2SfEnumObjects")]
    fn __w32t_Rs2SfEnumObjects();
    #[cfg_attr(target_arch = "x86_64", link_name = "Rs2SfBindToObject")]
    fn __w32t_Rs2SfBindToObject();
    #[cfg_attr(target_arch = "x86_64", link_name = "Rs2SfBindToStorage")]
    fn __w32t_Rs2SfBindToStorage();
    #[cfg_attr(target_arch = "x86_64", link_name = "Rs2SfCompareIDs")]
    fn __w32t_Rs2SfCompareIDs();
    #[cfg_attr(target_arch = "x86_64", link_name = "Rs2SfCreateViewObject")]
    fn __w32t_Rs2SfCreateViewObject();
    #[cfg_attr(target_arch = "x86_64", link_name = "Rs2SfGetAttributesOf")]
    fn __w32t_Rs2SfGetAttributesOf();
    #[cfg_attr(target_arch = "x86_64", link_name = "Rs2SfGetUIObjectOf")]
    fn __w32t_Rs2SfGetUIObjectOf();
    #[cfg_attr(target_arch = "x86_64", link_name = "Rs2SfGetDisplayNameOf")]
    fn __w32t_Rs2SfGetDisplayNameOf();
    #[cfg_attr(target_arch = "x86_64", link_name = "Rs2SfSetNameOf")]
    fn __w32t_Rs2SfSetNameOf();
    #[cfg_attr(target_arch = "x86_64", link_name = "Rs2SfGetDefaultSearchGUID")]
    fn __w32t_Rs2SfGetDefaultSearchGUID();
    #[cfg_attr(target_arch = "x86_64", link_name = "Rs2SfEnumSearches")]
    fn __w32t_Rs2SfEnumSearches();
    #[cfg_attr(target_arch = "x86_64", link_name = "Rs2SfGetDefaultColumn")]
    fn __w32t_Rs2SfGetDefaultColumn();
    #[cfg_attr(target_arch = "x86_64", link_name = "Rs2SfGetDefaultColumnState")]
    fn __w32t_Rs2SfGetDefaultColumnState();
    #[cfg_attr(target_arch = "x86_64", link_name = "Rs2SfGetDetailsEx")]
    fn __w32t_Rs2SfGetDetailsEx();
    #[cfg_attr(target_arch = "x86_64", link_name = "Rs2SfGetDetailsOf")]
    fn __w32t_Rs2SfGetDetailsOf();
    #[cfg_attr(target_arch = "x86_64", link_name = "Rs2SfMapColumnToSCID")]
    fn __w32t_Rs2SfMapColumnToSCID();
    #[cfg_attr(target_arch = "x86_64", link_name = "Rs2EnQuery")]
    fn __w32t_Rs2EnQuery();
    #[cfg_attr(target_arch = "x86_64", link_name = "Rs2EnAddRef")]
    fn __w32t_Rs2EnAddRef();
    #[cfg_attr(target_arch = "x86_64", link_name = "Rs2EnRelease")]
    fn __w32t_Rs2EnRelease();
    #[cfg_attr(target_arch = "x86_64", link_name = "Rs2EnNext")]
    fn __w32t_Rs2EnNext();
    #[cfg_attr(target_arch = "x86_64", link_name = "Rs2EnSkip")]
    fn __w32t_Rs2EnSkip();
    #[cfg_attr(target_arch = "x86_64", link_name = "Rs2EnReset")]
    fn __w32t_Rs2EnReset();
    #[cfg_attr(target_arch = "x86_64", link_name = "Rs2EnClone")]
    fn __w32t_Rs2EnClone();
}

type Fp = unsafe extern "C" fn();

#[repr(C)]
struct Vtbl<const N: usize>([Fp; N]);
unsafe impl<const N: usize> Sync for Vtbl<N> {}

static FOLDER_VTBL: Vtbl<20> = Vtbl([
    __w32t_Rs2SfQuery,
    __w32t_Rs2SfAddRef,
    __w32t_Rs2SfRelease,
    __w32t_Rs2SfParseDisplayName,
    __w32t_Rs2SfEnumObjects,
    __w32t_Rs2SfBindToObject,
    __w32t_Rs2SfBindToStorage,
    __w32t_Rs2SfCompareIDs,
    __w32t_Rs2SfCreateViewObject,
    __w32t_Rs2SfGetAttributesOf,
    __w32t_Rs2SfGetUIObjectOf,
    __w32t_Rs2SfGetDisplayNameOf,
    __w32t_Rs2SfSetNameOf,
    __w32t_Rs2SfGetDefaultSearchGUID,
    __w32t_Rs2SfEnumSearches,
    __w32t_Rs2SfGetDefaultColumn,
    __w32t_Rs2SfGetDefaultColumnState,
    __w32t_Rs2SfGetDetailsEx,
    __w32t_Rs2SfGetDetailsOf,
    __w32t_Rs2SfMapColumnToSCID,
]);

static ENUM_VTBL: Vtbl<7> = Vtbl([__w32t_Rs2EnQuery, __w32t_Rs2EnAddRef, __w32t_Rs2EnRelease, __w32t_Rs2EnNext, __w32t_Rs2EnSkip, __w32t_Rs2EnReset, __w32t_Rs2EnClone]);

pub fn new_folder(items: Vec<Item>) -> usize {
    Box::into_raw(Box::new(Folder { vtbl: FOLDER_VTBL.0.as_ptr() as *const usize, refs: AtomicU32::new(1), items })) as usize
}

fn new_enum(list: Vec<Item>) -> usize {
    Box::into_raw(Box::new(Enum { vtbl: ENUM_VTBL.0.as_ptr() as *const usize, refs: AtomicU32::new(1), list, at: 0 })) as usize
}

fn folder<'a>(this: usize) -> &'a Folder {
    unsafe { &*(this as *const Folder) }
}

/// SHGetDesktopFolder(IShellFolder **).
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SHGetDesktopFolder(out: *mut usize) -> u32 {
    if out.is_null() {
        return E_INVALIDARG;
    }
    unsafe { *out = new_folder(Vec::new()) };
    S_OK
}

// ---- What is in a folder ----

fn drive_type(d: u8) -> u32 {
    unsafe { GetDriveTypeA([d, b':', b'\\', 0].as_ptr()) }
}

/// The items in a folder (absolute `items`), one level each.
pub fn children(items: &[Item], flags: u32) -> Option<Vec<Item>> {
    let folders = flags & SHCONTF_FOLDERS != 0;
    let others = flags & SHCONTF_NONFOLDERS != 0;
    let hidden = flags & SHCONTF_INCLUDEHIDDEN != 0;
    let mut v = Vec::new();
    match items {
        [] => {
            if folders {
                v.push(Item::Computer);
            }
            // And what is in the desktop directory.
            if let Some(d) = special_path(0x10) {
                v.extend(list_dir(&d, folders, others, hidden));
            }
        }
        [Item::Computer] => {
            if folders {
                let mask = unsafe { GetLogicalDrives() };
                for i in 0..26 {
                    if mask & (1 << i) != 0 {
                        v.push(Item::Drive(b'A' + i as u8));
                    }
                }
            }
        }
        [Item::Network] => {}
        _ => {
            let path = items_path(items)?;
            v = list_dir(&path, folders, others, hidden);
        }
    }
    Some(v)
}

fn list_dir(path: &[u8], folders: bool, others: bool, hidden: bool) -> Vec<Item> {
    let mut v = Vec::new();
    let pat = join(path, b"*");
    let mut d = [0u8; 320];
    let h = unsafe { FindFirstFileA(z(&pat).as_ptr(), d.as_mut_ptr()) };
    if h == u32::MAX {
        return v;
    }
    loop {
        let name = find_name(&d);
        let (attrs, size, time) = find_data(&d);
        let dir = attrs & FILE_ATTRIBUTE_DIRECTORY != 0;
        let skip = name == b"." || name == b".." || (attrs & 0x2 != 0 && !hidden) || (dir && !folders) || (!dir && !others);
        if !skip {
            v.push(Item::Fs { dir, attrs, size, time, name });
        }
        if unsafe { FindNextFileA(h, d.as_mut_ptr()) } == 0 {
            break;
        }
    }
    unsafe { FindClose(h) };
    v
}

/// Whether a folder has folders in it.
fn has_subfolders(path: &[u8]) -> bool {
    let pat = join(path, b"*");
    let mut d = [0u8; 320];
    let h = unsafe { FindFirstFileA(z(&pat).as_ptr(), d.as_mut_ptr()) };
    if h == u32::MAX {
        return false;
    }
    let mut found = false;
    loop {
        let name = find_name(&d);
        if find_data(&d).0 & FILE_ATTRIBUTE_DIRECTORY != 0 && name != b"." && name != b".." {
            found = true;
            break;
        }
        if unsafe { FindNextFileA(h, d.as_mut_ptr()) } == 0 {
            break;
        }
    }
    unsafe { FindClose(h) };
    found
}

/// An item's attributes (SFGAO_*); `full` its absolute list.
pub fn attributes(full: &[Item], want: u32) -> u32 {
    let Some(last) = full.last() else { return SFGAO_FOLDER | SFGAO_HASSUBFOLDER | SFGAO_FILESYSANCESTOR };
    match last {
        Item::Computer => SFGAO_FOLDER | SFGAO_HASSUBFOLDER | SFGAO_FILESYSANCESTOR,
        Item::Network => SFGAO_FOLDER | SFGAO_FILESYSANCESTOR,
        Item::Drive(d) => {
            let t = drive_type(*d);
            let removable = t == 2 || t == 5;
            SFGAO_FOLDER | SFGAO_HASSUBFOLDER | SFGAO_FILESYSTEM | SFGAO_FILESYSANCESTOR | SFGAO_DROPTARGET | SFGAO_CANLINK | SFGAO_HASPROPSHEET | if removable { SFGAO_REMOVABLE } else { 0 }
        }
        Item::Fs { dir, attrs, .. } => {
            let mut a = SFGAO_FILESYSTEM | SFGAO_CANCOPY | SFGAO_CANMOVE | SFGAO_CANDELETE | SFGAO_CANRENAME | SFGAO_CANLINK | SFGAO_HASPROPSHEET;
            if *dir {
                a |= SFGAO_FOLDER | SFGAO_FILESYSANCESTOR | SFGAO_DROPTARGET;
                if want & SFGAO_HASSUBFOLDER != 0 && items_path(full).is_some_and(|p| has_subfolders(&p)) {
                    a |= SFGAO_HASSUBFOLDER;
                }
            } else {
                a |= SFGAO_STREAM;
            }
            if attrs & 0x1 != 0 {
                a |= SFGAO_READONLY;
            }
            if attrs & 0x2 != 0 {
                a |= SFGAO_GHOSTED;
            }
            a
        }
    }
}

// ---- Names ----

fn drive_name(d: u8) -> Vec<u8> {
    let kind: &[u8] = match drive_type(d) {
        2 => b"Removable Disk",
        4 => b"Network Drive",
        5 => b"CD Drive",
        6 => b"RAM Disk",
        _ => b"Local Disk",
    };
    let mut v = kind.to_vec();
    v.extend_from_slice(&[b' ', b'(', d, b':', b')']);
    v
}

/// An item's name: in its folder, or for parsing (a path).
pub fn display_name(full: &[Item], flags: u32) -> Vec<u8> {
    let parsing = flags & SHGDN_FORPARSING != 0;
    let infolder = flags & SHGDN_INFOLDER != 0;
    match full.last() {
        None => {
            if parsing {
                special_path(0x10).unwrap_or_default()
            } else {
                b"Desktop".to_vec()
            }
        }
        Some(Item::Computer) => {
            if parsing && !infolder {
                COMPUTER_GUID.to_vec()
            } else {
                b"My Computer".to_vec()
            }
        }
        Some(Item::Network) => {
            if parsing && !infolder {
                NETWORK_GUID.to_vec()
            } else {
                b"My Network Places".to_vec()
            }
        }
        Some(Item::Drive(d)) => {
            if parsing {
                alloc::vec![*d, b':', b'\\']
            } else {
                drive_name(*d)
            }
        }
        Some(Item::Fs { name, .. }) => {
            if parsing && !infolder {
                items_path(full).unwrap_or_else(|| name.clone())
            } else {
                name.clone()
            }
        }
    }
}

fn put_strret(p: usize, s: &[u8]) {
    if p == 0 {
        return;
    }
    wr32(p, 0, STRRET_CSTR);
    put_a(s, (p + W) as *mut u8, 260);
}

/// The type shown for an item.
pub fn type_name(it: &Item) -> Vec<u8> {
    match it {
        Item::Computer | Item::Network => b"System Folder".to_vec(),
        Item::Drive(d) => {
            let n = drive_name(*d);
            n[..n.iter().position(|&c| c == b'(').map_or(n.len(), |i| i.saturating_sub(1))].to_vec()
        }
        Item::Fs { dir: true, .. } => b"File Folder".to_vec(),
        Item::Fs { name, .. } => {
            let ext: Vec<u8> = match name.iter().rposition(|&c| c == b'.') {
                Some(i) => name[i + 1..].iter().map(|c| c.to_ascii_uppercase()).collect(),
                None => Vec::new(),
            };
            match &ext[..] {
                b"EXE" | b"COM" => b"Application".to_vec(),
                b"DLL" => b"Application Extension".to_vec(),
                b"BAT" | b"CMD" => b"Batch File".to_vec(),
                b"TXT" => b"Text Document".to_vec(),
                b"" => b"File".to_vec(),
                e => {
                    let mut v = e.to_vec();
                    v.extend_from_slice(b" File");
                    v
                }
            }
        }
    }
}

fn with_commas(n: u64) -> Vec<u8> {
    let s = alloc::format!("{n}").into_bytes();
    let mut v = Vec::new();
    for (i, c) in s.iter().enumerate() {
        if i > 0 && (s.len() - i) % 3 == 0 {
            v.push(b',');
        }
        v.push(*c);
    }
    v
}

/// A file's size as Explorer shows it ("12 KB").
fn size_text(n: u64) -> Vec<u8> {
    let mut v = with_commas(n.div_ceil(1024));
    v.extend_from_slice(b" KB");
    v
}

/// A disk's size ("1.95 GB").
fn big_size(n: u64) -> Vec<u8> {
    let (v, unit) = if n >= 1 << 30 { (n as f64 / (1u64 << 30) as f64, "GB") } else { (n as f64 / (1u64 << 20) as f64, "MB") };
    let hundredths = (v * 100.0 + 0.5) as u64;
    alloc::format!("{}.{:02} {}", hundredths / 100, hundredths % 100, unit).into_bytes()
}

/// A file time as "M/d/yyyy h:mm AM" (local time).
fn time_text(ft: u64) -> Vec<u8> {
    if ft == 0 {
        return Vec::new();
    }
    let mut local = 0u64;
    let mut st = [0u16; 8];
    unsafe {
        FileTimeToLocalFileTime(&ft, &mut local);
        FileTimeToSystemTime(&local, st.as_mut_ptr());
    }
    let h = st[4] % 12;
    alloc::format!("{}/{}/{} {}:{:02} {}", st[1], st[3], st[0], if h == 0 { 12 } else { h }, st[5], if st[4] >= 12 { "PM" } else { "AM" }).into_bytes()
}

/// The details columns of a folder: (title, right-aligned, width in
/// characters).
fn columns(items: &[Item]) -> &'static [(&'static [u8], bool, i32)] {
    if matches!(items, [Item::Computer]) {
        &[(b"Name", false, 25), (b"Type", false, 18), (b"Total Size", true, 12), (b"Free Space", true, 12)]
    } else {
        &[(b"Name", false, 25), (b"Size", true, 10), (b"Type", false, 18), (b"Date Modified", false, 20)]
    }
}

fn detail(folder: &[Item], it: &Item, col: u32) -> Vec<u8> {
    let mut full = folder.to_vec();
    full.push(it.clone());
    let computer = matches!(folder, [Item::Computer]);
    match (computer, col) {
        (_, 0) => display_name(&full, 0),
        (true, 1) | (false, 2) => type_name(it),
        (true, 2) | (true, 3) => {
            let Item::Drive(d) = it else { return Vec::new() };
            let (mut avail, mut total, mut free) = (0u64, 0u64, 0u64);
            if drive_type(*d) == 2 || unsafe { GetDiskFreeSpaceExA([*d, b':', b'\\', 0].as_ptr(), &mut avail, &mut total, &mut free) } == 0 {
                return Vec::new();
            }
            big_size(if col == 2 { total } else { free })
        }
        (false, 1) => match it {
            Item::Fs { dir: false, size, .. } => size_text(*size),
            _ => Vec::new(),
        },
        (false, 3) => match it {
            Item::Fs { time, .. } => time_text(*time),
            _ => Vec::new(),
        },
        _ => Vec::new(),
    }
}

// ---- IShellFolder2's methods ----

fn is_folder_iid(g: &[u8; 16]) -> bool {
    *g == IID_ISHELLFOLDER || *g == IID_ISHELLFOLDER2 || *g == IID_IUNKNOWN
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn Rs2SfQuery(this: usize, riid: usize, out: *mut usize) -> u32 {
    if out.is_null() {
        return E_POINTER;
    }
    if is_folder_iid(&guid(riid)) {
        folder(this).refs.fetch_add(1, Ordering::AcqRel);
        unsafe { *out = this };
        return S_OK;
    }
    unsafe { *out = 0 };
    E_NOINTERFACE
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn Rs2SfAddRef(this: usize) -> u32 {
    folder(this).refs.fetch_add(1, Ordering::AcqRel) + 1
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn Rs2SfRelease(this: usize) -> u32 {
    let n = folder(this).refs.fetch_sub(1, Ordering::AcqRel) - 1;
    if n == 0 {
        drop(unsafe { Box::from_raw(this as *mut Folder) });
    }
    n
}

/// ParseDisplayName(hwnd, bindctx, name, eaten, ppidl, attributes): a
/// path (absolute, or within this folder) or My Computer's GUID.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn Rs2SfParseDisplayName(this: usize, _hwnd: u32, _bc: usize, name: *const u16, eaten: *mut u32, out: *mut *mut u8, attrs: *mut u32) -> u32 {
    if out.is_null() {
        return E_INVALIDARG;
    }
    unsafe { *out = core::ptr::null_mut() };
    let f = folder(this);
    let w = wstr(name);
    let n = narrow(&w);
    let full: Option<Vec<Item>> = if n.eq_ignore_ascii_case(COMPUTER_GUID) {
        Some(alloc::vec![Item::Computer])
    } else if n.eq_ignore_ascii_case(NETWORK_GUID) {
        Some(alloc::vec![Item::Network])
    } else if n.len() >= 2 && n[1] == b':' {
        path_items(&n)
    } else {
        items_path(&f.items).and_then(|base| path_items(&join(&base, &n)))
    };
    let Some(full) = full else { return E_FILE_NOT_FOUND };
    // Relative to this folder.
    let base_keys: Vec<Vec<u8>> = f.items.iter().map(|i| i.key()).collect();
    let k: Vec<Vec<u8>> = full.iter().map(|i| i.key()).collect();
    let rel = if k.len() >= base_keys.len() && k[..base_keys.len()] == base_keys[..] { full[base_keys.len()..].to_vec() } else { full.clone() };
    if !eaten.is_null() {
        unsafe { *eaten = w.len() as u32 };
    }
    if !attrs.is_null() {
        unsafe { *attrs = attributes(&full, *attrs) };
    }
    unsafe { *out = alloc_list(&rel) };
    S_OK
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn Rs2SfEnumObjects(this: usize, _hwnd: u32, flags: u32, out: *mut usize) -> u32 {
    if out.is_null() {
        return E_INVALIDARG;
    }
    match children(&folder(this).items, flags) {
        Some(list) => {
            unsafe { *out = new_enum(list) };
            S_OK
        }
        None => {
            unsafe { *out = 0 };
            E_FAIL
        }
    }
}

fn full_of(this: usize, rel: *const u8) -> Vec<Item> {
    let mut v = folder(this).items.clone();
    v.extend(unsafe { decode(rel) });
    v
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn Rs2SfBindToObject(this: usize, rel: *const u8, _bc: usize, riid: usize, out: *mut usize) -> u32 {
    if out.is_null() {
        return E_INVALIDARG;
    }
    unsafe { *out = 0 };
    if !is_folder_iid(&guid(riid)) {
        return E_NOINTERFACE;
    }
    let full = full_of(this, rel);
    if !full.last().is_none_or(|i| i.is_folder()) {
        return E_INVALIDARG;
    }
    unsafe { *out = new_folder(full) };
    S_OK
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn Rs2SfBindToStorage(_this: usize, _rel: *const u8, _bc: usize, _riid: usize, out: *mut usize) -> u32 {
    if !out.is_null() {
        unsafe { *out = 0 };
    }
    E_NOTIMPL
}

/// CompareIDs(lParam (the column), pidl1, pidl2): folders first, then
/// the column's order; the result in the HRESULT's code (a short).
#[unsafe(no_mangle)]
pub extern "stdcall" fn Rs2SfCompareIDs(this: usize, lparam: usize, a: *const u8, b: *const u8) -> u32 {
    let (ia, ib) = (unsafe { decode(a) }, unsafe { decode(b) });
    let col = lparam as u32 & 0xffff;
    let base = &folder(this).items;
    for (x, y) in ia.iter().zip(ib.iter()) {
        let o = match (x, y) {
            (Item::Fs { dir: da, .. }, Item::Fs { dir: db, .. }) if da != db => db.cmp(da),
            (Item::Fs { size: sa, .. }, Item::Fs { size: sb, .. }) if col == 1 => sa.cmp(sb).then(x.key().cmp(&y.key())),
            (Item::Fs { time: ta, .. }, Item::Fs { time: tb, .. }) if col == 3 => ta.cmp(tb).then(x.key().cmp(&y.key())),
            _ if col == 2 => type_name(x).cmp(&type_name(y)).then(x.key().cmp(&y.key())),
            _ => {
                let _ = base;
                (kind_rank(x), x.key()).cmp(&(kind_rank(y), y.key()))
            }
        };
        if o != core::cmp::Ordering::Equal {
            return if o == core::cmp::Ordering::Less { 0xffff } else { 1 };
        }
    }
    match ia.len().cmp(&ib.len()) {
        core::cmp::Ordering::Less => 0xffff,
        core::cmp::Ordering::Greater => 1,
        core::cmp::Ordering::Equal => 0,
    }
}

fn kind_rank(i: &Item) -> u8 {
    match i {
        Item::Computer | Item::Network => 0,
        Item::Drive(_) => 1,
        Item::Fs { dir: true, .. } => 2,
        Item::Fs { .. } => 3,
    }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn Rs2SfCreateViewObject(_this: usize, _hwnd: u32, _riid: usize, out: *mut usize) -> u32 {
    if !out.is_null() {
        unsafe { *out = 0 };
    }
    E_NOINTERFACE
}

/// GetAttributesOf(count, pidls, in/out attributes): those all the items
/// have.
#[unsafe(no_mangle)]
pub extern "stdcall" fn Rs2SfGetAttributesOf(this: usize, n: u32, pidls: *const usize, inout: *mut u32) -> u32 {
    if inout.is_null() {
        return E_INVALIDARG;
    }
    let want = unsafe { *inout };
    let mut all = u32::MAX;
    for i in 0..n.min(4096) {
        let p = unsafe { *pidls.add(i as usize) } as *const u8;
        all &= attributes(&full_of(this, p), want);
    }
    if n == 0 {
        all = attributes(&folder(this).items, want);
    }
    unsafe { *inout = all };
    S_OK
}

/// GetUIObjectOf: a folder for IShellFolder; no menus, icons or data
/// objects (programs fall back to SHGetFileInfo).
#[unsafe(no_mangle)]
pub extern "stdcall" fn Rs2SfGetUIObjectOf(this: usize, _hwnd: u32, n: u32, pidls: *const usize, riid: usize, _r: usize, out: *mut usize) -> u32 {
    if out.is_null() {
        return E_INVALIDARG;
    }
    unsafe { *out = 0 };
    if n == 1 && is_folder_iid(&guid(riid)) {
        return Rs2SfBindToObject(this, unsafe { *pidls } as *const u8, 0, riid, out);
    }
    E_NOINTERFACE
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn Rs2SfGetDisplayNameOf(this: usize, rel: *const u8, flags: u32, out: usize) -> u32 {
    if out == 0 {
        return E_INVALIDARG;
    }
    put_strret(out, &display_name(&full_of(this, rel), flags));
    S_OK
}

/// SetNameOf(hwnd, pidl, name, flags, new pidl): a rename.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn Rs2SfSetNameOf(this: usize, _hwnd: u32, rel: *const u8, name: *const u16, _flags: u32, out: *mut *mut u8) -> u32 {
    let full = full_of(this, rel);
    let Some(old) = items_path(&full) else { return E_FAIL };
    let Some(dir) = items_path(&folder(this).items) else { return E_FAIL };
    let n = narrow(&wstr(name));
    let new = join(&dir, &n);
    if unsafe { MoveFileA(z(&old).as_ptr(), z(&new).as_ptr()) } == 0 {
        return E_FAIL;
    }
    if !out.is_null() {
        let item = path_items(&new).and_then(|v| v.last().cloned());
        unsafe { *out = item.map_or(core::ptr::null_mut(), |i| alloc_list(&[i])) };
    }
    S_OK
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn Rs2SfGetDefaultSearchGUID(_this: usize, _g: usize) -> u32 {
    E_NOTIMPL
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn Rs2SfEnumSearches(_this: usize, out: *mut usize) -> u32 {
    if !out.is_null() {
        unsafe { *out = 0 };
    }
    E_NOTIMPL
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn Rs2SfGetDefaultColumn(_this: usize, _r: usize, sort: *mut u32, display: *mut u32) -> u32 {
    unsafe {
        if !sort.is_null() {
            *sort = 0;
        }
        if !display.is_null() {
            *display = 0;
        }
    }
    S_OK
}

/// GetDefaultColumnState: shown by default; text, a number or a date.
#[unsafe(no_mangle)]
pub extern "stdcall" fn Rs2SfGetDefaultColumnState(this: usize, col: u32, out: *mut u32) -> u32 {
    let cols = columns(&folder(this).items);
    let Some(c) = cols.get(col as usize) else { return E_INVALIDARG };
    if !out.is_null() {
        let ty = if c.0 == b"Date Modified" { 3 } else if c.1 { 2 } else { 1 };
        unsafe { *out = 0x10 | ty };
    }
    S_OK
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn Rs2SfGetDetailsEx(_this: usize, _p: usize, _scid: usize, _v: usize) -> u32 {
    E_NOTIMPL
}

/// GetDetailsOf(pidl (NULL: the column's title), column, SHELLDETAILS
/// {fmt, cxChar, str}).
#[unsafe(no_mangle)]
pub extern "stdcall" fn Rs2SfGetDetailsOf(this: usize, rel: *const u8, col: u32, out: usize) -> u32 {
    let f = folder(this);
    let cols = columns(&f.items);
    let Some(c) = cols.get(col as usize) else { return E_FAIL };
    if out == 0 {
        return E_INVALIDARG;
    }
    wr32(out, 0, c.1 as u32); // LVCFMT_LEFT 0, LVCFMT_RIGHT 1
    wr32(out, 4, c.2 as u32);
    if rel.is_null() {
        put_strret(out + 8, c.0);
        return S_OK;
    }
    let items = unsafe { decode(rel) };
    let Some(it) = items.last() else { return E_INVALIDARG };
    let mut base = f.items.clone();
    base.extend_from_slice(&items[..items.len() - 1]);
    put_strret(out + 8, &detail(&base, it, col));
    S_OK
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn Rs2SfMapColumnToSCID(_this: usize, _c: u32, _scid: usize) -> u32 {
    E_NOTIMPL
}

// ---- IEnumIDList ----

fn en<'a>(this: usize) -> &'a mut Enum {
    unsafe { &mut *(this as *mut Enum) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn Rs2EnQuery(this: usize, riid: usize, out: *mut usize) -> u32 {
    if out.is_null() {
        return E_POINTER;
    }
    let g = guid(riid);
    if g == IID_IENUMIDLIST || g == IID_IUNKNOWN {
        en(this).refs.fetch_add(1, Ordering::AcqRel);
        unsafe { *out = this };
        return S_OK;
    }
    unsafe { *out = 0 };
    E_NOINTERFACE
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn Rs2EnAddRef(this: usize) -> u32 {
    en(this).refs.fetch_add(1, Ordering::AcqRel) + 1
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn Rs2EnRelease(this: usize) -> u32 {
    let n = en(this).refs.fetch_sub(1, Ordering::AcqRel) - 1;
    if n == 0 {
        drop(unsafe { Box::from_raw(this as *mut Enum) });
    }
    n
}

/// Next(count, pidls, fetched): each a list of its own (the caller frees
/// it with the task allocator).
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn Rs2EnNext(this: usize, n: u32, out: *mut *mut u8, fetched: *mut u32) -> u32 {
    let e = en(this);
    let mut k = 0;
    while k < n && e.at < e.list.len() {
        unsafe { *out.add(k as usize) = alloc_list(core::slice::from_ref(&e.list[e.at])) };
        e.at += 1;
        k += 1;
    }
    if !fetched.is_null() {
        unsafe { *fetched = k };
    }
    if k == n { S_OK } else { S_FALSE }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn Rs2EnSkip(this: usize, n: u32) -> u32 {
    let e = en(this);
    e.at = (e.at + n as usize).min(e.list.len());
    if e.at < e.list.len() { S_OK } else { S_FALSE }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn Rs2EnReset(this: usize) -> u32 {
    en(this).at = 0;
    S_OK
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn Rs2EnClone(this: usize, out: *mut usize) -> u32 {
    if out.is_null() {
        return E_POINTER;
    }
    let e = en(this);
    let c = new_enum(e.list.clone());
    en(c).at = e.at;
    unsafe { *out = c };
    S_OK
}
