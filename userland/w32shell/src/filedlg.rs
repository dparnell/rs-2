//! Windows Vista's file dialogs (the FileOpenDialog and FileSaveDialog
//! classes: IFileOpenDialog, IFileSaveDialog, IOleWindow), and the shell
//! items they give (IShellItem, IShellItemArray, IEnumShellItems, the
//! SHCreateItem functions). The dialog on the screen is COMDLG32's
//! (w32user's comdlg.rs, which has a private mode for this): its hook here
//! turns its notifications into the program's IFileDialogEvents.
//!
//! Not there: IFileDialogCustomize (a program's own controls), a multiple
//! selection (one file is given), the property store of a saved file.

use alloc::boxed::Box;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU32, Ordering};

use crate::folder::{attributes, display_name, IID_IUNKNOWN};
use crate::link::Vtbl;
use crate::pidl::*;
use crate::*;

pub const CLSID_OPEN: [u8; 16] = mkguid(0xdc1c5a9c, 0xe88a, 0x4dde, [0xa5, 0xa1, 0x60, 0xf8, 0x2a, 0x20, 0xae, 0xf7]);
pub const CLSID_SAVE: [u8; 16] = mkguid(0xc0b4e2f3, 0xba21, 0x4773, [0x8d, 0xba, 0x33, 0x5e, 0xc9, 0x46, 0xeb, 0x8b]);
const IID_IMODALWINDOW: [u8; 16] = mkguid(0xb4db1657, 0x70d7, 0x485e, [0x8e, 0x3e, 0x6f, 0xcb, 0x5a, 0x5c, 0x18, 0x02]);
const IID_IFILEDIALOG: [u8; 16] = mkguid(0x42f85136, 0xdb7e, 0x439c, [0x85, 0xf1, 0xe4, 0x07, 0x5d, 0x13, 0x5f, 0xc8]);
const IID_IFILEOPENDIALOG: [u8; 16] = mkguid(0xd57c7288, 0xd4ad, 0x4768, [0xbe, 0x02, 0x9d, 0x96, 0x95, 0x32, 0xd9, 0x60]);
const IID_IFILESAVEDIALOG: [u8; 16] = mkguid(0x84bccd23, 0x5fde, 0x4cdb, [0xae, 0xa4, 0xaf, 0x64, 0xb8, 0x3d, 0x78, 0xab]);
const IID_IFILEDIALOGEVENTS: [u8; 16] = mkguid(0x973510db, 0x7d7f, 0x452b, [0x89, 0x75, 0x74, 0xa8, 0x58, 0x28, 0xd3, 0x54]);
const IID_IOLEWINDOW: [u8; 16] = mkguid(0x00000114, 0, 0, [0xc0, 0, 0, 0, 0, 0, 0, 0x46]);
const IID_ISHELLITEM: [u8; 16] = mkguid(0x43826d1e, 0xe718, 0x42ee, [0xbc, 0x55, 0xa1, 0xe2, 0x61, 0xc3, 0x7b, 0xfe]);
const IID_ISHELLITEMARRAY: [u8; 16] = mkguid(0xb63ea76d, 0x1f85, 0x456f, [0xa1, 0x9c, 0x48, 0x15, 0x9e, 0xfa, 0x85, 0x8b]);
const IID_IENUMSHELLITEMS: [u8; 16] = mkguid(0x70629033, 0xe363, 0x4a28, [0xa5, 0x67, 0x0d, 0xb7, 0x80, 0x06, 0xe6, 0xd7]);
const FOLDERID_COMPUTER: [u8; 16] = mkguid(0x0ac0837c, 0xbbf8, 0x452a, [0x85, 0x0d, 0x79, 0xd0, 0x8e, 0x66, 0x7c, 0xa7]);
const FOLDERID_NETWORK: [u8; 16] = mkguid(0xd20beec4, 0x5ca8, 0x4905, [0xae, 0x3b, 0xbf, 0x25, 0x1e, 0xa0, 0x9b, 0x53]);
const BHID_SFOBJECT: [u8; 16] = mkguid(0x3981e224, 0xf559, 0x11d3, [0x8e, 0x3a, 0x00, 0xc0, 0x4f, 0x68, 0x37, 0xd5]);

/// HRESULT_FROM_WIN32(ERROR_CANCELLED).
const E_CANCELLED: u32 = 0x8007_04c7;
const E_UNEXPECTED: u32 = 0x8000_ffff;

const SIGDN_FILESYSPATH: u32 = 0x8005_8000;
const SIGDN_URL: u32 = 0x8006_8000;

unsafe extern "stdcall" {
    #[link_name = "W32USER.GetOpenFileNameW"]
    fn GetOpenFileNameW(st: *mut u32) -> i32;
    #[link_name = "W32USER.GetSaveFileNameW"]
    fn GetSaveFileNameW(st: *mut u32) -> i32;
    #[link_name = "W32USER.SendMessageW"]
    fn SendMessageW(h: u32, m: u32, wp: usize, lp: usize) -> usize;
    #[link_name = "W32USER.EndDialog"]
    fn EndDialog(h: u32, r: isize) -> i32;
    #[link_name = "W32USER.GetDlgItem"]
    fn GetDlgItem(h: u32, id: i32) -> u32;
    #[link_name = "W32USER.SetDlgItemTextW"]
    fn SetDlgItemTextW(h: u32, id: i32, s: *const u16) -> i32;
    #[link_name = "W32USER.GetDlgItemTextW"]
    fn GetDlgItemTextW(h: u32, id: i32, b: *mut u16, n: i32) -> u32;
    #[link_name = "W32USER.SetWindowTextW"]
    fn SetWindowTextW(h: u32, s: *const u16) -> i32;
    #[link_name = "W32USER.SetWindowLongA"]
    fn SetWindowLongA(h: u32, i: i32, v: i32) -> i32;
}

/// A string with its NUL.
fn zw(s: &[u8]) -> Vec<u16> {
    let mut v = to_wide(s);
    v.push(0);
    v
}

/// A string for the program (CoTaskMemFree frees it).
fn give(s: &[u8], out: *mut *mut u16) -> u32 {
    if out.is_null() {
        return E_POINTER;
    }
    let b: Vec<u8> = zw(s).iter().flat_map(|c| c.to_le_bytes()).collect();
    unsafe { *out = task_alloc(&b) as *mut u16 };
    S_OK
}

fn arg(p: *const u16) -> Vec<u8> {
    if p.is_null() { Vec::new() } else { narrow(&wstr(p)) }
}

/// Method `i` of a COM object of the program's.
fn method(obj: usize, i: usize) -> usize {
    rdw(rdw(obj, 0), i * W)
}
fn add_ref(obj: usize) {
    let f: extern "stdcall" fn(usize) -> u32 = unsafe { core::mem::transmute(method(obj, 1)) };
    f(obj);
}
fn release(obj: usize) {
    let f: extern "stdcall" fn(usize) -> u32 = unsafe { core::mem::transmute(method(obj, 2)) };
    f(obj);
}

// ---- Shell items ----

#[repr(C)]
struct ShellItem {
    vtbl: *const usize,
    refs: AtomicU32,
    items: Vec<Item>,
}

fn new_item(items: Vec<Item>) -> usize {
    Box::into_raw(Box::new(ShellItem { vtbl: VTBL_ITEM.0.as_ptr() as *const usize, refs: AtomicU32::new(1), items })) as usize
}

fn item<'a>(this: usize) -> &'a ShellItem {
    unsafe { &*(this as *const ShellItem) }
}

/// Is it one of ours?
fn own_item<'a>(p: usize) -> Option<&'a ShellItem> {
    (p != 0 && rdw(p, 0) == VTBL_ITEM.0.as_ptr() as usize).then(|| item(p))
}

/// Hand out a new object under the interface asked for.
fn hand(obj: usize, query: extern "stdcall" fn(usize, usize, *mut usize) -> u32, riid: usize, out: *mut usize) -> u32 {
    let r = query(obj, riid, out);
    release(obj);
    r
}

/// The items of a path, as the file system has the names; of a file yet
/// to be made, too.
fn items_of(path: &[u8]) -> Option<Vec<Item>> {
    if let Some(i) = path_items(path) {
        return Some(i);
    }
    let at = path.iter().rposition(|&c| c == b'\\')?;
    let mut v = path_items(&path[..at + 1])?;
    v.push(Item::Fs { dir: false, attrs: 0x20, size: 0, time: 0, name: path[at + 1..].to_vec() });
    Some(v)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn Rs2SiQueryInterface(this: usize, riid: usize, out: *mut usize) -> u32 {
    if out.is_null() {
        return E_POINTER;
    }
    let ok = [IID_IUNKNOWN, IID_ISHELLITEM].contains(&guid(riid));
    unsafe { *out = if ok { this } else { 0 } };
    if !ok {
        return E_NOINTERFACE;
    }
    Rs2SiAddRef(this);
    S_OK
}
#[unsafe(no_mangle)]
pub extern "stdcall" fn Rs2SiAddRef(this: usize) -> u32 {
    item(this).refs.fetch_add(1, Ordering::AcqRel) + 1
}
#[unsafe(no_mangle)]
pub extern "stdcall" fn Rs2SiRelease(this: usize) -> u32 {
    let n = item(this).refs.fetch_sub(1, Ordering::AcqRel) - 1;
    if n == 0 {
        unsafe { drop(Box::from_raw(this as *mut ShellItem)) };
    }
    n
}
#[unsafe(no_mangle)]
pub extern "stdcall" fn Rs2SiBindToHandler(this: usize, _bc: usize, bhid: usize, riid: usize, out: *mut usize) -> u32 {
    if out.is_null() {
        return E_POINTER;
    }
    unsafe { *out = 0 };
    if guid(bhid) != BHID_SFOBJECT {
        return E_NOTIMPL;
    }
    let f = crate::folder::new_folder(item(this).items.clone());
    let r = unsafe { crate::folder::Rs2SfQuery(f, riid, out) };
    crate::folder::Rs2SfRelease(f);
    r
}
#[unsafe(no_mangle)]
pub extern "stdcall" fn Rs2SiGetParent(this: usize, out: *mut usize) -> u32 {
    if out.is_null() {
        return E_POINTER;
    }
    let mut v = item(this).items.clone();
    if v.pop().is_none() {
        unsafe { *out = 0 };
        return E_FAIL;
    }
    unsafe { *out = new_item(v) };
    S_OK
}
#[unsafe(no_mangle)]
pub extern "stdcall" fn Rs2SiGetDisplayName(this: usize, kind: u32, out: *mut *mut u16) -> u32 {
    if out.is_null() {
        return E_POINTER;
    }
    unsafe { *out = core::ptr::null_mut() };
    let items = &item(this).items;
    let s = match kind {
        SIGDN_FILESYSPATH | SIGDN_URL => {
            let Some(p) = items_path(items) else { return E_INVALIDARG };
            if kind == SIGDN_URL {
                let mut u = b"file:///".to_vec();
                for c in p {
                    match c {
                        b'\\' => u.push(b'/'),
                        b' ' => u.extend_from_slice(b"%20"),
                        c => u.push(c),
                    }
                }
                u
            } else {
                p
            }
        }
        // The other names' low words are SHGDN_ flags.
        _ => display_name(items, kind & 0xffff),
    };
    give(&s, out)
}
#[unsafe(no_mangle)]
pub extern "stdcall" fn Rs2SiGetAttributes(this: usize, mask: u32, out: *mut u32) -> u32 {
    let a = attributes(&item(this).items, mask) & mask;
    if !out.is_null() {
        unsafe { *out = a };
    }
    if a == mask { S_OK } else { S_FALSE }
}
#[unsafe(no_mangle)]
pub extern "stdcall" fn Rs2SiCompare(this: usize, other: usize, _hint: u32, order: *mut i32) -> u32 {
    let Some(o) = own_item(other) else { return E_INVALIDARG };
    let key = |v: &[Item]| v.iter().map(|i| i.key()).collect::<Vec<_>>();
    let c = key(&item(this).items).cmp(&key(&o.items)) as i32;
    if !order.is_null() {
        unsafe { *order = c };
    }
    if c == 0 { S_OK } else { S_FALSE }
}

// ---- Arrays of them, and their enumerators ----

/// An array, or an enumerator (`at`: where it is).
#[repr(C)]
struct List {
    vtbl: *const usize,
    refs: AtomicU32,
    items: Vec<Vec<Item>>,
    at: usize,
}

fn new_list(items: Vec<Vec<Item>>, enumerator: bool, at: usize) -> usize {
    let vtbl = if enumerator { VTBL_ENUM.0.as_ptr() } else { VTBL_ARRAY.0.as_ptr() } as *const usize;
    Box::into_raw(Box::new(List { vtbl, refs: AtomicU32::new(1), items, at })) as usize
}

fn list<'a>(this: usize) -> &'a mut List {
    unsafe { &mut *(this as *mut List) }
}

fn list_query(this: usize, riid: usize, out: *mut usize, own: [u8; 16]) -> u32 {
    if out.is_null() {
        return E_POINTER;
    }
    let g = guid(riid);
    let ok = g == IID_IUNKNOWN || g == own;
    unsafe { *out = if ok { this } else { 0 } };
    if !ok {
        return E_NOINTERFACE;
    }
    list(this).refs.fetch_add(1, Ordering::AcqRel);
    S_OK
}
fn list_release(this: usize) -> u32 {
    let n = list(this).refs.fetch_sub(1, Ordering::AcqRel) - 1;
    if n == 0 {
        unsafe { drop(Box::from_raw(this as *mut List)) };
    }
    n
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn Rs2SaQueryInterface(this: usize, riid: usize, out: *mut usize) -> u32 {
    list_query(this, riid, out, IID_ISHELLITEMARRAY)
}
#[unsafe(no_mangle)]
pub extern "stdcall" fn Rs2SaAddRef(this: usize) -> u32 {
    list(this).refs.fetch_add(1, Ordering::AcqRel) + 1
}
#[unsafe(no_mangle)]
pub extern "stdcall" fn Rs2SaRelease(this: usize) -> u32 {
    list_release(this)
}
#[unsafe(no_mangle)]
pub extern "stdcall" fn Rs2SaBindToHandler(_this: usize, _bc: usize, _bhid: usize, _riid: usize, out: *mut usize) -> u32 {
    if !out.is_null() {
        unsafe { *out = 0 };
    }
    E_NOTIMPL
}
#[unsafe(no_mangle)]
pub extern "stdcall" fn Rs2SaGetPropertyStore(_this: usize, _flags: u32, _riid: usize, out: *mut usize) -> u32 {
    if !out.is_null() {
        unsafe { *out = 0 };
    }
    E_NOTIMPL
}
#[unsafe(no_mangle)]
pub extern "stdcall" fn Rs2SaGetPropertyDescriptionList(_this: usize, _key: usize, _riid: usize, out: *mut usize) -> u32 {
    if !out.is_null() {
        unsafe { *out = 0 };
    }
    E_NOTIMPL
}
/// SIATTRIBFLAGS_AND 1, OR 2: of all of them, or of any.
#[unsafe(no_mangle)]
pub extern "stdcall" fn Rs2SaGetAttributes(this: usize, how: u32, mask: u32, out: *mut u32) -> u32 {
    let each = list(this).items.iter().map(|i| attributes(i, mask) & mask);
    let a = if how & 2 != 0 { each.fold(0, |a, b| a | b) } else { each.fold(mask, |a, b| a & b) };
    if !out.is_null() {
        unsafe { *out = a };
    }
    if a == mask { S_OK } else { S_FALSE }
}
#[unsafe(no_mangle)]
pub extern "stdcall" fn Rs2SaGetCount(this: usize, out: *mut u32) -> u32 {
    if out.is_null() {
        return E_POINTER;
    }
    unsafe { *out = list(this).items.len() as u32 };
    S_OK
}
#[unsafe(no_mangle)]
pub extern "stdcall" fn Rs2SaGetItemAt(this: usize, i: u32, out: *mut usize) -> u32 {
    if out.is_null() {
        return E_POINTER;
    }
    let it = list(this).items.get(i as usize).cloned();
    unsafe { *out = it.map_or(0, new_item) };
    if unsafe { *out } != 0 { S_OK } else { E_FAIL }
}
#[unsafe(no_mangle)]
pub extern "stdcall" fn Rs2SaEnumItems(this: usize, out: *mut usize) -> u32 {
    if out.is_null() {
        return E_POINTER;
    }
    unsafe { *out = new_list(list(this).items.clone(), true, 0) };
    S_OK
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn Rs2SeQueryInterface(this: usize, riid: usize, out: *mut usize) -> u32 {
    list_query(this, riid, out, IID_IENUMSHELLITEMS)
}
#[unsafe(no_mangle)]
pub extern "stdcall" fn Rs2SeAddRef(this: usize) -> u32 {
    list(this).refs.fetch_add(1, Ordering::AcqRel) + 1
}
#[unsafe(no_mangle)]
pub extern "stdcall" fn Rs2SeRelease(this: usize) -> u32 {
    list_release(this)
}
#[unsafe(no_mangle)]
pub extern "stdcall" fn Rs2SeNext(this: usize, n: u32, out: *mut usize, got: *mut u32) -> u32 {
    if out.is_null() {
        return E_POINTER;
    }
    let l = list(this);
    let mut k = 0;
    while k < n && l.at < l.items.len() {
        unsafe { *out.add(k as usize) = new_item(l.items[l.at].clone()) };
        l.at += 1;
        k += 1;
    }
    if !got.is_null() {
        unsafe { *got = k };
    }
    if k == n { S_OK } else { S_FALSE }
}
#[unsafe(no_mangle)]
pub extern "stdcall" fn Rs2SeSkip(this: usize, n: u32) -> u32 {
    let l = list(this);
    let ok = l.at + n as usize <= l.items.len();
    l.at = (l.at + n as usize).min(l.items.len());
    if ok { S_OK } else { S_FALSE }
}
#[unsafe(no_mangle)]
pub extern "stdcall" fn Rs2SeReset(this: usize) -> u32 {
    list(this).at = 0;
    S_OK
}
#[unsafe(no_mangle)]
pub extern "stdcall" fn Rs2SeClone(this: usize, out: *mut usize) -> u32 {
    if out.is_null() {
        return E_POINTER;
    }
    let l = list(this);
    unsafe { *out = new_list(l.items.clone(), true, l.at) };
    S_OK
}

// ---- The functions that make them ----

/// SHCreateItemFromIDList(pidl, riid, out).
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SHCreateItemFromIDList(p: *const u8, riid: usize, out: *mut usize) -> u32 {
    if p.is_null() {
        return E_INVALIDARG;
    }
    hand(new_item(unsafe { decode(p) }), Rs2SiQueryInterface, riid, out)
}

/// SHCreateItemFromParsingName(name, bind context, riid, out).
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SHCreateItemFromParsingName(name: *const u16, bc: usize, riid: usize, out: *mut usize) -> u32 {
    if out.is_null() {
        return E_POINTER;
    }
    unsafe { *out = 0 };
    if name.is_null() {
        return E_INVALIDARG;
    }
    let mut p = core::ptr::null_mut();
    let r = unsafe { SHParseDisplayName(name, bc, &mut p, 0, core::ptr::null_mut()) };
    if r != S_OK {
        return r;
    }
    let r = unsafe { SHCreateItemFromIDList(p, riid, out) };
    unsafe { CoTaskMemFree(p) };
    r
}

/// SHCreateItemFromRelativeName(parent item, name, bind context, riid, out).
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SHCreateItemFromRelativeName(parent: usize, name: *const u16, _bc: usize, riid: usize, out: *mut usize) -> u32 {
    if out.is_null() {
        return E_POINTER;
    }
    unsafe { *out = 0 };
    let Some(dir) = item_path(parent) else { return E_INVALIDARG };
    match path_items(&join(&dir, &arg(name))) {
        Some(i) => hand(new_item(i), Rs2SiQueryInterface, riid, out),
        None => E_FILE_NOT_FOUND,
    }
}

/// SHCreateItemInKnownFolder(folder id, KF_FLAG_*, name or NULL, riid, out).
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SHCreateItemInKnownFolder(id: *const u8, flags: u32, name: *const u16, riid: usize, out: *mut usize) -> u32 {
    if out.is_null() {
        return E_POINTER;
    }
    unsafe { *out = 0 };
    if id.is_null() {
        return E_INVALIDARG;
    }
    // Those that are no directories.
    let virt = match guid(id as usize) {
        FOLDERID_COMPUTER => Some(Item::Computer),
        FOLDERID_NETWORK => Some(Item::Network),
        _ => None,
    };
    if let Some(v) = virt.filter(|_| name.is_null()) {
        return hand(new_item(alloc::vec![v]), Rs2SiQueryInterface, riid, out);
    }
    let mut dir = core::ptr::null_mut();
    let r = unsafe { SHGetKnownFolderPath(id, flags, 0, &mut dir) };
    if r != S_OK {
        return r;
    }
    let mut p = arg(dir);
    unsafe { CoTaskMemFree(dir as *mut u8) };
    if !name.is_null() {
        p = join(&p, &arg(name));
    }
    match path_items(&p) {
        Some(i) => hand(new_item(i), Rs2SiQueryInterface, riid, out),
        None => E_FILE_NOT_FOUND,
    }
}

/// SHCreateItemWithParent(parent's pidl, or its folder object, the item
/// in it, riid, out). (The folder object alone is not enough here.)
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SHCreateItemWithParent(parent: *const u8, _folder: usize, p: *const u8, riid: usize, out: *mut usize) -> u32 {
    if out.is_null() {
        return E_POINTER;
    }
    unsafe { *out = 0 };
    if p.is_null() || parent.is_null() && _folder != 0 {
        return E_INVALIDARG;
    }
    let mut v = unsafe { decode(parent) };
    v.extend(unsafe { decode(p) });
    hand(new_item(v), Rs2SiQueryInterface, riid, out)
}

/// SHCreateShellItem (Windows XP's): as SHCreateItemWithParent.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SHCreateShellItem(parent: *const u8, folder: usize, p: *const u8, out: *mut usize) -> u32 {
    unsafe { SHCreateItemWithParent(parent, folder, p, &IID_ISHELLITEM as *const _ as usize, out) }
}

/// SHGetIDListFromObject(object, ppidl): of our own items.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SHGetIDListFromObject(obj: usize, out: *mut *mut u8) -> u32 {
    if out.is_null() {
        return E_POINTER;
    }
    unsafe { *out = core::ptr::null_mut() };
    let Some(i) = own_item(obj) else { return E_NOINTERFACE };
    unsafe { *out = alloc_list(&i.items) };
    S_OK
}

/// SHGetNameFromIDList(pidl, SIGDN_*, out).
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SHGetNameFromIDList(p: *const u8, kind: u32, out: *mut *mut u16) -> u32 {
    let i = new_item(unsafe { decode(p) });
    let r = Rs2SiGetDisplayName(i, kind, out);
    Rs2SiRelease(i);
    r
}

/// SHCreateShellItemArrayFromIDLists(n, pidls, out).
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SHCreateShellItemArrayFromIDLists(n: u32, list: *const *const u8, out: *mut usize) -> u32 {
    if out.is_null() {
        return E_POINTER;
    }
    unsafe { *out = 0 };
    if n == 0 || list.is_null() {
        return E_INVALIDARG;
    }
    let v = (0..n as usize).map(|i| unsafe { decode(*list.add(i)) }).collect();
    unsafe { *out = new_list(v, false, 0) };
    S_OK
}

/// SHCreateShellItemArrayFromShellItem(item, riid, out).
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SHCreateShellItemArrayFromShellItem(obj: usize, riid: usize, out: *mut usize) -> u32 {
    let Some(i) = own_item(obj) else { return E_INVALIDARG };
    hand(new_list(alloc::vec![i.items.clone()], false, 0), Rs2SaQueryInterface, riid, out)
}

/// The path of an IShellItem, ours or the program's.
fn item_path(obj: usize) -> Option<Vec<u8>> {
    if obj == 0 {
        return None;
    }
    if let Some(i) = own_item(obj) {
        return items_path(&i.items);
    }
    let f: extern "stdcall" fn(usize, u32, *mut *mut u16) -> u32 = unsafe { core::mem::transmute(method(obj, 5)) };
    let mut s = core::ptr::null_mut();
    if f(obj, SIGDN_FILESYSPATH, &mut s) != S_OK || s.is_null() {
        return None;
    }
    let p = arg(s);
    unsafe { CoTaskMemFree(s as *mut u8) };
    Some(p)
}

// ---- The dialog ----

// FOS_* (most are OPENFILENAME's flags).
const FOS_NOCHANGEDIR: u32 = 0x8;
const FOS_PICKFOLDERS: u32 = 0x20;
/// Those COMDLG32 has: OVERWRITEPROMPT, NOCHANGEDIR, PATHMUSTEXIST,
/// FILEMUSTEXIST, CREATEPROMPT, NOREADONLYRETURN.
const FOS_SHARED: u32 = 0xb80a;
const OFN_HIDEREADONLY: u32 = 0x4;
const OFN_ENABLEHOOK: u32 = 0x20;
const OFN_EXPLORER: u32 = 0x8_0000;

// OPENFILENAMEW (88 bytes, 152 in Win64).
const OFN_SIZE: usize = at(88, 152);
const OFN_CUSTDATA: usize = at(64, 112);
const FILE_CHARS: usize = 1024;

// The dialog's controls: the name, its label, the types, OK.
const EDT1: i32 = 0x480;
const STC3: i32 = 0x442;
const CMB1: i32 = 0x470;
const IDOK: i32 = 1;
const CB_GETCURSEL: u32 = 0x147;
const CB_SETCURSEL: u32 = 0x14e;
const CDM_GETFOLDERPATH: u32 = 0x466;
const CDM_RS2_SETFOLDER: u32 = 0x46f;

const WM_NOTIFY: u32 = 0x4e;
const CDN_INITDONE: u32 = (-601i32) as u32;
const CDN_SELCHANGE: u32 = (-602i32) as u32;
const CDN_FOLDERCHANGE: u32 = (-603i32) as u32;
const CDN_FILEOK: u32 = (-606i32) as u32;
const CDN_TYPECHANGE: u32 = (-607i32) as u32;

// IFileDialogEvents.
const ON_FILE_OK: usize = 3;
const ON_FOLDER_CHANGE: usize = 5;
const ON_SELECTION_CHANGE: usize = 6;
const ON_TYPE_CHANGE: usize = 8;

/// The object: IFileOpenDialog or IFileSaveDialog, then IOleWindow
/// (this - W).
#[repr(C)]
struct Dialog {
    vtbl: *const usize,
    vtbl_w: *const usize,
    refs: AtomicU32,
    save: bool,
    options: u32,
    /// Names and patterns.
    types: Vec<(Vec<u8>, Vec<u8>)>,
    type_index: u32,
    folder: Option<Vec<u8>>,
    default_folder: Option<Vec<u8>>,
    name: Vec<u8>,
    title: Vec<u8>,
    ok_label: Vec<u8>,
    name_label: Vec<u8>,
    ext: Vec<u8>,
    /// IFileDialogEvents, with their cookies.
    events: Vec<(u32, usize)>,
    next_cookie: u32,
    /// The window, while it is shown.
    hwnd: u32,
    result: Option<Vec<Item>>,
    /// Close's.
    closed: Option<u32>,
}

pub fn new_dialog(save: bool) -> usize {
    let vtbl = if save { VTBL_SAVE.0.as_ptr() as *const usize } else { VTBL_OPEN.0.as_ptr() as *const usize };
    Box::into_raw(Box::new(Dialog {
        vtbl,
        vtbl_w: VTBL_WINDOW.0.as_ptr() as *const usize,
        refs: AtomicU32::new(1),
        save,
        options: if save { 0x880a } else { 0x1808 },
        types: Vec::new(),
        type_index: 1,
        folder: None,
        default_folder: None,
        name: Vec::new(),
        title: Vec::new(),
        ok_label: Vec::new(),
        name_label: Vec::new(),
        ext: Vec::new(),
        events: Vec::new(),
        next_cookie: 1,
        hwnd: 0,
        result: None,
        closed: None,
    })) as usize
}

/// The object. (The program's events call back into it: nothing of it is
/// kept borrowed over a call.)
fn dlg<'a>(this: usize) -> &'a mut Dialog {
    unsafe { &mut *(this as *mut Dialog) }
}

/// Tell the program's event sinks: the first answer that is not S_OK.
fn fire(this: usize, what: usize) -> u32 {
    let sinks: Vec<usize> = dlg(this).events.iter().map(|e| e.1).collect();
    let mut r = S_OK;
    for s in sinks {
        add_ref(s);
        let f: extern "stdcall" fn(usize, usize) -> u32 = unsafe { core::mem::transmute(method(s, what)) };
        let x = f(s, this);
        release(s);
        if r == S_OK && x != E_NOTIMPL {
            r = x;
        }
    }
    r
}

/// The name in the dialog (none for a pattern).
fn typed(d: &Dialog) -> Vec<u8> {
    let mut b = [0u16; FILE_CHARS];
    unsafe { GetDlgItemTextW(d.hwnd, EDT1, b.as_mut_ptr(), b.len() as i32) };
    let s = arg(b.as_ptr()).trim_ascii().to_vec();
    if s.iter().any(|c| b"*?".contains(c)) { Vec::new() } else { s }
}

/// The folder shown, or the one that will be.
fn folder(d: &Dialog) -> Option<Vec<u8>> {
    if d.hwnd == 0 {
        return d.folder.clone().or_else(|| d.default_folder.clone());
    }
    let mut b = [0u16; FILE_CHARS];
    unsafe { SendMessageW(d.hwnd, CDM_GETFOLDERPATH, b.len(), b.as_mut_ptr() as usize) };
    Some(arg(b.as_ptr())).filter(|p| !p.is_empty())
}

/// What is chosen in the dialog now.
fn selected(d: &Dialog) -> Option<Vec<Item>> {
    if d.hwnd == 0 {
        return None;
    }
    let name = typed(d);
    let dir = folder(d)?;
    if name.is_empty() {
        return if d.options & FOS_PICKFOLDERS != 0 { path_items(&dir) } else { None };
    }
    let path = if name.len() > 1 && name[1] == b':' {
        name
    } else if name.starts_with(b"\\") {
        let mut p = dir[..2].to_vec();
        p.extend_from_slice(&name);
        p
    } else {
        join(&dir, &name)
    };
    if d.save { items_of(&path) } else { path_items(&path) }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn Rs2FdQueryInterface(this: usize, riid: usize, out: *mut usize) -> u32 {
    if out.is_null() {
        return E_POINTER;
    }
    let own = if dlg(this).save { IID_IFILESAVEDIALOG } else { IID_IFILEOPENDIALOG };
    let g = guid(riid);
    let p = if [IID_IUNKNOWN, IID_IMODALWINDOW, IID_IFILEDIALOG, own].contains(&g) {
        this
    } else if g == IID_IOLEWINDOW {
        this + W
    } else {
        0
    };
    unsafe { *out = p };
    if p == 0 {
        return E_NOINTERFACE;
    }
    Rs2FdAddRef(this);
    S_OK
}
#[unsafe(no_mangle)]
pub extern "stdcall" fn Rs2FdAddRef(this: usize) -> u32 {
    dlg(this).refs.fetch_add(1, Ordering::AcqRel) + 1
}
#[unsafe(no_mangle)]
pub extern "stdcall" fn Rs2FdRelease(this: usize) -> u32 {
    let n = dlg(this).refs.fetch_sub(1, Ordering::AcqRel) - 1;
    if n == 0 {
        for (_, e) in core::mem::take(&mut dlg(this).events) {
            release(e);
        }
        unsafe { drop(Box::from_raw(this as *mut Dialog)) };
    }
    n
}

/// The dialog's hook (an Explorer-style one's child dialog): lCustData is
/// the object.
#[unsafe(no_mangle)]
pub extern "stdcall" fn Rs2FdHook(h: u32, m: u32, _wp: usize, lp: usize) -> usize {
    if m != WM_NOTIFY || lp == 0 {
        return 0;
    }
    // OFNOTIFY: the NMHDR (hwndFrom, idFrom, code), lpOFN.
    let (from, code, ofn) = (rdw(lp, 0) as u32, rd32(lp, 2 * W), rdw(lp, at(12, 24)));
    let this = rdw(ofn, OFN_CUSTDATA);
    match code {
        CDN_INITDONE => {
            let d = dlg(this);
            d.hwnd = from;
            let (ok, name) = (d.ok_label.clone(), d.name_label.clone());
            for (id, s) in [(IDOK, ok), (STC3, name)] {
                if !s.is_empty() {
                    unsafe { SetDlgItemTextW(from, id, zw(&s).as_ptr()) };
                }
            }
            fire(this, ON_FOLDER_CHANGE);
            fire(this, ON_SELECTION_CHANGE);
        }
        CDN_FOLDERCHANGE => {
            fire(this, ON_FOLDER_CHANGE);
        }
        CDN_SELCHANGE => {
            fire(this, ON_SELECTION_CHANGE);
        }
        CDN_TYPECHANGE => {
            fire(this, ON_TYPE_CHANGE);
        }
        CDN_FILEOK => {
            let path = arg(rdw(ofn, at(28, 48)) as *const u16);
            dlg(this).result = items_of(&path);
            if fire(this, ON_FILE_OK) != S_OK {
                dlg(this).result = None;
                // DWL_MSGRESULT: the dialog stays.
                unsafe { SetWindowLongA(h, 0, 1) };
                return 1;
            }
        }
        _ => {}
    }
    0
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn Rs2FdShow(this: usize, owner: u32) -> u32 {
    if dlg(this).hwnd != 0 {
        return E_UNEXPECTED;
    }
    Rs2FdAddRef(this);
    let d = dlg(this);
    (d.result, d.closed) = (None, None);
    let mut filter = Vec::new();
    for (n, p) in &d.types {
        filter.extend(zw(n));
        filter.extend(zw(p));
    }
    filter.push(0);
    let mut file = [0u16; FILE_CHARS];
    put_w(&d.name, file.as_mut_ptr(), FILE_CHARS);
    let (dir, title, ext) = (folder(d).map(|p| zw(&p)), zw(&d.title), zw(&d.ext));
    let ptr = |v: &[u16]| if v.len() > 1 { v.as_ptr() as usize } else { 0 };
    let mut o = [0usize; OFN_SIZE / W];
    let p = o.as_mut_ptr() as usize;
    wr32(p, 0, OFN_SIZE as u32);
    wrw(p, W, handle(owner));
    wrw(p, 3 * W, if d.types.is_empty() { 0 } else { filter.as_ptr() as usize });
    wr32(p, at(24, 44), d.type_index.max(1));
    wrw(p, at(28, 48), file.as_mut_ptr() as usize);
    wr32(p, at(32, 56), FILE_CHARS as u32);
    wrw(p, at(44, 80), dir.as_deref().map_or(0, ptr));
    wrw(p, at(48, 88), ptr(&title));
    wr32(p, at(52, 96), OFN_EXPLORER | OFN_ENABLEHOOK | OFN_HIDEREADONLY | FOS_NOCHANGEDIR | d.options & FOS_SHARED);
    wrw(p, at(60, 104), ptr(&ext));
    wrw(p, OFN_CUSTDATA, this);
    wrw(p, at(68, 120), __w32t_Rs2FdHook as *const () as usize);
    // COMDLG32's private mode: dwReserved, FlagsEx (comdlg.rs, MODERN_*).
    wr32(p, at(80, 144), 0x7273_3246);
    wr32(p, at(84, 148), if d.options & FOS_PICKFOLDERS != 0 { 3 } else { 1 });
    let save = d.save;
    let ok = unsafe { if save { GetSaveFileNameW(p as *mut u32) } else { GetOpenFileNameW(p as *mut u32) } } != 0;
    let d = dlg(this);
    d.hwnd = 0;
    d.type_index = rd32(p, at(24, 44)).max(1);
    let r = match d.closed {
        Some(r) => r,
        None if ok => S_OK,
        None => {
            d.result = None;
            E_CANCELLED
        }
    };
    if let Some(p) = d.result.as_ref().and_then(|i| items_path(&i[..i.len() - 1])) {
        d.folder = Some(p);
    }
    Rs2FdRelease(this);
    r
}

/// SetFileTypes(n, COMDLG_FILTERSPEC: the name, the patterns).
#[unsafe(no_mangle)]
pub extern "stdcall" fn Rs2FdSetFileTypes(this: usize, n: u32, specs: usize) -> u32 {
    if n != 0 && specs == 0 {
        return E_INVALIDARG;
    }
    if !dlg(this).types.is_empty() {
        return E_UNEXPECTED;
    }
    dlg(this).types = (0..n as usize).map(|i| (arg(rdw(specs, 2 * i * W) as *const u16), arg(rdw(specs, (2 * i + 1) * W) as *const u16))).collect();
    S_OK
}
#[unsafe(no_mangle)]
pub extern "stdcall" fn Rs2FdSetFileTypeIndex(this: usize, i: u32) -> u32 {
    let d = dlg(this);
    d.type_index = i;
    if d.hwnd != 0 {
        unsafe { SendMessageW(GetDlgItem(d.hwnd, CMB1), CB_SETCURSEL, i.max(1) as usize - 1, 0) };
    }
    S_OK
}
#[unsafe(no_mangle)]
pub extern "stdcall" fn Rs2FdGetFileTypeIndex(this: usize, out: *mut u32) -> u32 {
    if out.is_null() {
        return E_POINTER;
    }
    let d = dlg(this);
    let shown = if d.hwnd != 0 { unsafe { SendMessageW(GetDlgItem(d.hwnd, CMB1), CB_GETCURSEL, 0, 0) as i32 } } else { -1 };
    unsafe { *out = if shown >= 0 { shown as u32 + 1 } else { d.type_index } };
    S_OK
}
#[unsafe(no_mangle)]
pub extern "stdcall" fn Rs2FdAdvise(this: usize, sink: usize, cookie: *mut u32) -> u32 {
    if sink == 0 || cookie.is_null() {
        return E_POINTER;
    }
    // (The interface itself: a sink may be asked for others.)
    let query: extern "stdcall" fn(usize, usize, *mut usize) -> u32 = unsafe { core::mem::transmute(method(sink, 0)) };
    let mut e = 0usize;
    if query(sink, &IID_IFILEDIALOGEVENTS as *const _ as usize, &mut e) != S_OK || e == 0 {
        return E_NOINTERFACE;
    }
    let d = dlg(this);
    d.events.push((d.next_cookie, e));
    unsafe { *cookie = d.next_cookie };
    d.next_cookie += 1;
    S_OK
}
#[unsafe(no_mangle)]
pub extern "stdcall" fn Rs2FdUnadvise(this: usize, cookie: u32) -> u32 {
    let d = dlg(this);
    let Some(i) = d.events.iter().position(|e| e.0 == cookie) else { return E_INVALIDARG };
    let (_, e) = d.events.remove(i);
    release(e);
    S_OK
}
#[unsafe(no_mangle)]
pub extern "stdcall" fn Rs2FdSetOptions(this: usize, o: u32) -> u32 {
    dlg(this).options = o;
    S_OK
}
#[unsafe(no_mangle)]
pub extern "stdcall" fn Rs2FdGetOptions(this: usize, out: *mut u32) -> u32 {
    if out.is_null() {
        return E_POINTER;
    }
    unsafe { *out = dlg(this).options };
    S_OK
}
#[unsafe(no_mangle)]
pub extern "stdcall" fn Rs2FdSetDefaultFolder(this: usize, item: usize) -> u32 {
    if item == 0 {
        return E_INVALIDARG;
    }
    dlg(this).default_folder = item_path(item);
    S_OK
}
#[unsafe(no_mangle)]
pub extern "stdcall" fn Rs2FdSetFolder(this: usize, item: usize) -> u32 {
    if item == 0 {
        return E_INVALIDARG;
    }
    // (One that is no directory, the computer: the dialog starts where it
    // does without.)
    let Some(p) = item_path(item) else { return S_OK };
    let h = dlg(this).hwnd;
    if h != 0 {
        let z = zw(&p);
        return if unsafe { SendMessageW(h, CDM_RS2_SETFOLDER, 0, z.as_ptr() as usize) } != 0 { S_OK } else { E_FILE_NOT_FOUND };
    }
    dlg(this).folder = Some(p);
    S_OK
}

/// An item for the program, or a failure.
fn give_item(i: Option<Vec<Item>>, out: *mut usize) -> u32 {
    if out.is_null() {
        return E_POINTER;
    }
    unsafe { *out = i.map_or(0, new_item) };
    if unsafe { *out } != 0 { S_OK } else { E_FAIL }
}
#[unsafe(no_mangle)]
pub extern "stdcall" fn Rs2FdGetFolder(this: usize, out: *mut usize) -> u32 {
    give_item(folder(dlg(this)).and_then(|p| path_items(&p)), out)
}
#[unsafe(no_mangle)]
pub extern "stdcall" fn Rs2FdGetCurrentSelection(this: usize, out: *mut usize) -> u32 {
    give_item(selected(dlg(this)), out)
}
#[unsafe(no_mangle)]
pub extern "stdcall" fn Rs2FdSetFileName(this: usize, s: *const u16) -> u32 {
    let n = arg(s);
    let d = dlg(this);
    if d.hwnd != 0 {
        unsafe { SetDlgItemTextW(d.hwnd, EDT1, zw(&n).as_ptr()) };
    }
    d.name = n;
    S_OK
}
#[unsafe(no_mangle)]
pub extern "stdcall" fn Rs2FdGetFileName(this: usize, out: *mut *mut u16) -> u32 {
    let d = dlg(this);
    let s = if d.hwnd != 0 {
        typed(d)
    } else if let Some(r) = &d.result {
        items_path(r).unwrap_or_default()
    } else {
        d.name.clone()
    };
    // (A folder's whole path is in the field: its name.)
    let s = s.strip_suffix(b"\\").unwrap_or(&s);
    give(&s[s.iter().rposition(|&c| c == b'\\').map_or(0, |i| i + 1)..], out)
}
#[unsafe(no_mangle)]
pub extern "stdcall" fn Rs2FdSetTitle(this: usize, s: *const u16) -> u32 {
    let d = dlg(this);
    d.title = arg(s);
    if d.hwnd != 0 {
        unsafe { SetWindowTextW(d.hwnd, zw(&d.title).as_ptr()) };
    }
    S_OK
}
fn set_label(this: usize, id: i32, s: &[u8]) {
    let h = dlg(this).hwnd;
    if h != 0 {
        unsafe { SetDlgItemTextW(h, id, zw(s).as_ptr()) };
    }
}
/// (No label: the usual one again.)
#[unsafe(no_mangle)]
pub extern "stdcall" fn Rs2FdSetOkButtonLabel(this: usize, s: *const u16) -> u32 {
    let l = arg(s);
    set_label(this, IDOK, if l.is_empty() { b"OK" } else { &l });
    dlg(this).ok_label = l;
    S_OK
}
#[unsafe(no_mangle)]
pub extern "stdcall" fn Rs2FdSetFileNameLabel(this: usize, s: *const u16) -> u32 {
    let l = arg(s);
    set_label(this, STC3, if l.is_empty() { b"File &Name:" } else { &l });
    dlg(this).name_label = l;
    S_OK
}
#[unsafe(no_mangle)]
pub extern "stdcall" fn Rs2FdGetResult(this: usize, out: *mut usize) -> u32 {
    give_item(dlg(this).result.clone(), out)
}
#[unsafe(no_mangle)]
pub extern "stdcall" fn Rs2FdAddPlace(_this: usize, _item: usize, _where: u32) -> u32 {
    S_OK
}
#[unsafe(no_mangle)]
pub extern "stdcall" fn Rs2FdSetDefaultExtension(this: usize, s: *const u16) -> u32 {
    dlg(this).ext = arg(s);
    S_OK
}
#[unsafe(no_mangle)]
pub extern "stdcall" fn Rs2FdClose(this: usize, r: u32) -> u32 {
    let d = dlg(this);
    if d.hwnd == 0 {
        return E_FAIL;
    }
    d.closed = Some(r);
    unsafe { EndDialog(d.hwnd, 2) };
    S_OK
}
#[unsafe(no_mangle)]
pub extern "stdcall" fn Rs2FdSetClientGuid(_this: usize, _id: usize) -> u32 {
    S_OK
}
#[unsafe(no_mangle)]
pub extern "stdcall" fn Rs2FdClearClientData(_this: usize) -> u32 {
    S_OK
}
#[unsafe(no_mangle)]
pub extern "stdcall" fn Rs2FdSetFilter(_this: usize, _f: usize) -> u32 {
    S_OK
}

// IFileOpenDialog's.
fn give_list(i: Option<Vec<Item>>, out: *mut usize) -> u32 {
    if out.is_null() {
        return E_POINTER;
    }
    unsafe { *out = i.map_or(0, |i| new_list(alloc::vec![i], false, 0)) };
    if unsafe { *out } != 0 { S_OK } else { E_FAIL }
}
#[unsafe(no_mangle)]
pub extern "stdcall" fn Rs2FdGetResults(this: usize, out: *mut usize) -> u32 {
    give_list(dlg(this).result.clone(), out)
}
#[unsafe(no_mangle)]
pub extern "stdcall" fn Rs2FdGetSelectedItems(this: usize, out: *mut usize) -> u32 {
    give_list(selected(dlg(this)), out)
}

// IFileSaveDialog's.
#[unsafe(no_mangle)]
pub extern "stdcall" fn Rs2FdSetSaveAsItem(this: usize, item: usize) -> u32 {
    let Some(p) = item_path(item) else { return E_INVALIDARG };
    let i = p.iter().rposition(|&c| c == b'\\').map_or(0, |i| i + 1);
    let d = dlg(this);
    d.folder = Some(p[..i].to_vec());
    d.name = p[i..].to_vec();
    S_OK
}
#[unsafe(no_mangle)]
pub extern "stdcall" fn Rs2FdSetProperties(_this: usize, _store: usize) -> u32 {
    S_OK
}
#[unsafe(no_mangle)]
pub extern "stdcall" fn Rs2FdSetCollectedProperties(_this: usize, _list: usize, _default: i32) -> u32 {
    S_OK
}
#[unsafe(no_mangle)]
pub extern "stdcall" fn Rs2FdGetProperties(_this: usize, out: *mut usize) -> u32 {
    if !out.is_null() {
        unsafe { *out = 0 };
    }
    E_NOTIMPL
}
#[unsafe(no_mangle)]
pub extern "stdcall" fn Rs2FdApplyProperties(_this: usize, _item: usize, _store: usize, _h: u32, _sink: usize) -> u32 {
    S_OK
}

// IOleWindow (this is W into the object).
#[unsafe(no_mangle)]
pub extern "stdcall" fn Rs2FwQueryInterface(this: usize, riid: usize, out: *mut usize) -> u32 {
    Rs2FdQueryInterface(this - W, riid, out)
}
#[unsafe(no_mangle)]
pub extern "stdcall" fn Rs2FwAddRef(this: usize) -> u32 {
    Rs2FdAddRef(this - W)
}
#[unsafe(no_mangle)]
pub extern "stdcall" fn Rs2FwRelease(this: usize) -> u32 {
    Rs2FdRelease(this - W)
}
#[unsafe(no_mangle)]
pub extern "stdcall" fn Rs2FwGetWindow(this: usize, out: *mut usize) -> u32 {
    if out.is_null() {
        return E_POINTER;
    }
    let h = dlg(this - W).hwnd;
    unsafe { *out = handle(h) };
    if h != 0 { S_OK } else { E_FAIL }
}
#[unsafe(no_mangle)]
pub extern "stdcall" fn Rs2FwContextSensitiveHelp(_this: usize, _on: i32) -> u32 {
    E_NOTIMPL
}

/// The class factories' CreateInstance.
pub fn create(save: bool, riid: usize, out: *mut usize) -> u32 {
    hand(new_dialog(save), Rs2FdQueryInterface, riid, out)
}

// ---- The vtables: each method is an exported function (W32's thunk) ----

unsafe extern "C" {
    #[cfg_attr(target_arch = "x86_64", link_name = "Rs2SiQueryInterface")]
    fn __w32t_Rs2SiQueryInterface();
    #[cfg_attr(target_arch = "x86_64", link_name = "Rs2SiAddRef")]
    fn __w32t_Rs2SiAddRef();
    #[cfg_attr(target_arch = "x86_64", link_name = "Rs2SiRelease")]
    fn __w32t_Rs2SiRelease();
    #[cfg_attr(target_arch = "x86_64", link_name = "Rs2SiBindToHandler")]
    fn __w32t_Rs2SiBindToHandler();
    #[cfg_attr(target_arch = "x86_64", link_name = "Rs2SiGetParent")]
    fn __w32t_Rs2SiGetParent();
    #[cfg_attr(target_arch = "x86_64", link_name = "Rs2SiGetDisplayName")]
    fn __w32t_Rs2SiGetDisplayName();
    #[cfg_attr(target_arch = "x86_64", link_name = "Rs2SiGetAttributes")]
    fn __w32t_Rs2SiGetAttributes();
    #[cfg_attr(target_arch = "x86_64", link_name = "Rs2SiCompare")]
    fn __w32t_Rs2SiCompare();
    #[cfg_attr(target_arch = "x86_64", link_name = "Rs2SaQueryInterface")]
    fn __w32t_Rs2SaQueryInterface();
    #[cfg_attr(target_arch = "x86_64", link_name = "Rs2SaAddRef")]
    fn __w32t_Rs2SaAddRef();
    #[cfg_attr(target_arch = "x86_64", link_name = "Rs2SaRelease")]
    fn __w32t_Rs2SaRelease();
    #[cfg_attr(target_arch = "x86_64", link_name = "Rs2SaBindToHandler")]
    fn __w32t_Rs2SaBindToHandler();
    #[cfg_attr(target_arch = "x86_64", link_name = "Rs2SaGetPropertyStore")]
    fn __w32t_Rs2SaGetPropertyStore();
    #[cfg_attr(target_arch = "x86_64", link_name = "Rs2SaGetPropertyDescriptionList")]
    fn __w32t_Rs2SaGetPropertyDescriptionList();
    #[cfg_attr(target_arch = "x86_64", link_name = "Rs2SaGetAttributes")]
    fn __w32t_Rs2SaGetAttributes();
    #[cfg_attr(target_arch = "x86_64", link_name = "Rs2SaGetCount")]
    fn __w32t_Rs2SaGetCount();
    #[cfg_attr(target_arch = "x86_64", link_name = "Rs2SaGetItemAt")]
    fn __w32t_Rs2SaGetItemAt();
    #[cfg_attr(target_arch = "x86_64", link_name = "Rs2SaEnumItems")]
    fn __w32t_Rs2SaEnumItems();
    #[cfg_attr(target_arch = "x86_64", link_name = "Rs2SeQueryInterface")]
    fn __w32t_Rs2SeQueryInterface();
    #[cfg_attr(target_arch = "x86_64", link_name = "Rs2SeAddRef")]
    fn __w32t_Rs2SeAddRef();
    #[cfg_attr(target_arch = "x86_64", link_name = "Rs2SeRelease")]
    fn __w32t_Rs2SeRelease();
    #[cfg_attr(target_arch = "x86_64", link_name = "Rs2SeNext")]
    fn __w32t_Rs2SeNext();
    #[cfg_attr(target_arch = "x86_64", link_name = "Rs2SeSkip")]
    fn __w32t_Rs2SeSkip();
    #[cfg_attr(target_arch = "x86_64", link_name = "Rs2SeReset")]
    fn __w32t_Rs2SeReset();
    #[cfg_attr(target_arch = "x86_64", link_name = "Rs2SeClone")]
    fn __w32t_Rs2SeClone();
    #[cfg_attr(target_arch = "x86_64", link_name = "Rs2FwQueryInterface")]
    fn __w32t_Rs2FwQueryInterface();
    #[cfg_attr(target_arch = "x86_64", link_name = "Rs2FwAddRef")]
    fn __w32t_Rs2FwAddRef();
    #[cfg_attr(target_arch = "x86_64", link_name = "Rs2FwRelease")]
    fn __w32t_Rs2FwRelease();
    #[cfg_attr(target_arch = "x86_64", link_name = "Rs2FwGetWindow")]
    fn __w32t_Rs2FwGetWindow();
    #[cfg_attr(target_arch = "x86_64", link_name = "Rs2FwContextSensitiveHelp")]
    fn __w32t_Rs2FwContextSensitiveHelp();
    #[cfg_attr(target_arch = "x86_64", link_name = "Rs2FdQueryInterface")]
    fn __w32t_Rs2FdQueryInterface();
    #[cfg_attr(target_arch = "x86_64", link_name = "Rs2FdAddRef")]
    fn __w32t_Rs2FdAddRef();
    #[cfg_attr(target_arch = "x86_64", link_name = "Rs2FdRelease")]
    fn __w32t_Rs2FdRelease();
    #[cfg_attr(target_arch = "x86_64", link_name = "Rs2FdShow")]
    fn __w32t_Rs2FdShow();
    #[cfg_attr(target_arch = "x86_64", link_name = "Rs2FdSetFileTypes")]
    fn __w32t_Rs2FdSetFileTypes();
    #[cfg_attr(target_arch = "x86_64", link_name = "Rs2FdSetFileTypeIndex")]
    fn __w32t_Rs2FdSetFileTypeIndex();
    #[cfg_attr(target_arch = "x86_64", link_name = "Rs2FdGetFileTypeIndex")]
    fn __w32t_Rs2FdGetFileTypeIndex();
    #[cfg_attr(target_arch = "x86_64", link_name = "Rs2FdAdvise")]
    fn __w32t_Rs2FdAdvise();
    #[cfg_attr(target_arch = "x86_64", link_name = "Rs2FdUnadvise")]
    fn __w32t_Rs2FdUnadvise();
    #[cfg_attr(target_arch = "x86_64", link_name = "Rs2FdSetOptions")]
    fn __w32t_Rs2FdSetOptions();
    #[cfg_attr(target_arch = "x86_64", link_name = "Rs2FdGetOptions")]
    fn __w32t_Rs2FdGetOptions();
    #[cfg_attr(target_arch = "x86_64", link_name = "Rs2FdSetDefaultFolder")]
    fn __w32t_Rs2FdSetDefaultFolder();
    #[cfg_attr(target_arch = "x86_64", link_name = "Rs2FdSetFolder")]
    fn __w32t_Rs2FdSetFolder();
    #[cfg_attr(target_arch = "x86_64", link_name = "Rs2FdGetFolder")]
    fn __w32t_Rs2FdGetFolder();
    #[cfg_attr(target_arch = "x86_64", link_name = "Rs2FdGetCurrentSelection")]
    fn __w32t_Rs2FdGetCurrentSelection();
    #[cfg_attr(target_arch = "x86_64", link_name = "Rs2FdSetFileName")]
    fn __w32t_Rs2FdSetFileName();
    #[cfg_attr(target_arch = "x86_64", link_name = "Rs2FdGetFileName")]
    fn __w32t_Rs2FdGetFileName();
    #[cfg_attr(target_arch = "x86_64", link_name = "Rs2FdSetTitle")]
    fn __w32t_Rs2FdSetTitle();
    #[cfg_attr(target_arch = "x86_64", link_name = "Rs2FdSetOkButtonLabel")]
    fn __w32t_Rs2FdSetOkButtonLabel();
    #[cfg_attr(target_arch = "x86_64", link_name = "Rs2FdSetFileNameLabel")]
    fn __w32t_Rs2FdSetFileNameLabel();
    #[cfg_attr(target_arch = "x86_64", link_name = "Rs2FdGetResult")]
    fn __w32t_Rs2FdGetResult();
    #[cfg_attr(target_arch = "x86_64", link_name = "Rs2FdAddPlace")]
    fn __w32t_Rs2FdAddPlace();
    #[cfg_attr(target_arch = "x86_64", link_name = "Rs2FdSetDefaultExtension")]
    fn __w32t_Rs2FdSetDefaultExtension();
    #[cfg_attr(target_arch = "x86_64", link_name = "Rs2FdClose")]
    fn __w32t_Rs2FdClose();
    #[cfg_attr(target_arch = "x86_64", link_name = "Rs2FdSetClientGuid")]
    fn __w32t_Rs2FdSetClientGuid();
    #[cfg_attr(target_arch = "x86_64", link_name = "Rs2FdClearClientData")]
    fn __w32t_Rs2FdClearClientData();
    #[cfg_attr(target_arch = "x86_64", link_name = "Rs2FdSetFilter")]
    fn __w32t_Rs2FdSetFilter();
    #[cfg_attr(target_arch = "x86_64", link_name = "Rs2FdGetResults")]
    fn __w32t_Rs2FdGetResults();
    #[cfg_attr(target_arch = "x86_64", link_name = "Rs2FdGetSelectedItems")]
    fn __w32t_Rs2FdGetSelectedItems();
    #[cfg_attr(target_arch = "x86_64", link_name = "Rs2FdSetSaveAsItem")]
    fn __w32t_Rs2FdSetSaveAsItem();
    #[cfg_attr(target_arch = "x86_64", link_name = "Rs2FdSetProperties")]
    fn __w32t_Rs2FdSetProperties();
    #[cfg_attr(target_arch = "x86_64", link_name = "Rs2FdSetCollectedProperties")]
    fn __w32t_Rs2FdSetCollectedProperties();
    #[cfg_attr(target_arch = "x86_64", link_name = "Rs2FdGetProperties")]
    fn __w32t_Rs2FdGetProperties();
    #[cfg_attr(target_arch = "x86_64", link_name = "Rs2FdApplyProperties")]
    fn __w32t_Rs2FdApplyProperties();
    #[cfg_attr(target_arch = "x86_64", link_name = "Rs2FdHook")]
    fn __w32t_Rs2FdHook();
}
static VTBL_ITEM: Vtbl<8> = Vtbl([
    __w32t_Rs2SiQueryInterface,
    __w32t_Rs2SiAddRef,
    __w32t_Rs2SiRelease,
    __w32t_Rs2SiBindToHandler,
    __w32t_Rs2SiGetParent,
    __w32t_Rs2SiGetDisplayName,
    __w32t_Rs2SiGetAttributes,
    __w32t_Rs2SiCompare,
]);
static VTBL_ARRAY: Vtbl<10> = Vtbl([
    __w32t_Rs2SaQueryInterface,
    __w32t_Rs2SaAddRef,
    __w32t_Rs2SaRelease,
    __w32t_Rs2SaBindToHandler,
    __w32t_Rs2SaGetPropertyStore,
    __w32t_Rs2SaGetPropertyDescriptionList,
    __w32t_Rs2SaGetAttributes,
    __w32t_Rs2SaGetCount,
    __w32t_Rs2SaGetItemAt,
    __w32t_Rs2SaEnumItems,
]);
static VTBL_ENUM: Vtbl<7> = Vtbl([
    __w32t_Rs2SeQueryInterface,
    __w32t_Rs2SeAddRef,
    __w32t_Rs2SeRelease,
    __w32t_Rs2SeNext,
    __w32t_Rs2SeSkip,
    __w32t_Rs2SeReset,
    __w32t_Rs2SeClone,
]);
static VTBL_WINDOW: Vtbl<5> = Vtbl([
    __w32t_Rs2FwQueryInterface,
    __w32t_Rs2FwAddRef,
    __w32t_Rs2FwRelease,
    __w32t_Rs2FwGetWindow,
    __w32t_Rs2FwContextSensitiveHelp,
]);
static VTBL_OPEN: Vtbl<29> = Vtbl([
    __w32t_Rs2FdQueryInterface,
    __w32t_Rs2FdAddRef,
    __w32t_Rs2FdRelease,
    __w32t_Rs2FdShow,
    __w32t_Rs2FdSetFileTypes,
    __w32t_Rs2FdSetFileTypeIndex,
    __w32t_Rs2FdGetFileTypeIndex,
    __w32t_Rs2FdAdvise,
    __w32t_Rs2FdUnadvise,
    __w32t_Rs2FdSetOptions,
    __w32t_Rs2FdGetOptions,
    __w32t_Rs2FdSetDefaultFolder,
    __w32t_Rs2FdSetFolder,
    __w32t_Rs2FdGetFolder,
    __w32t_Rs2FdGetCurrentSelection,
    __w32t_Rs2FdSetFileName,
    __w32t_Rs2FdGetFileName,
    __w32t_Rs2FdSetTitle,
    __w32t_Rs2FdSetOkButtonLabel,
    __w32t_Rs2FdSetFileNameLabel,
    __w32t_Rs2FdGetResult,
    __w32t_Rs2FdAddPlace,
    __w32t_Rs2FdSetDefaultExtension,
    __w32t_Rs2FdClose,
    __w32t_Rs2FdSetClientGuid,
    __w32t_Rs2FdClearClientData,
    __w32t_Rs2FdSetFilter,
    __w32t_Rs2FdGetResults,
    __w32t_Rs2FdGetSelectedItems,
]);
static VTBL_SAVE: Vtbl<32> = Vtbl([
    __w32t_Rs2FdQueryInterface,
    __w32t_Rs2FdAddRef,
    __w32t_Rs2FdRelease,
    __w32t_Rs2FdShow,
    __w32t_Rs2FdSetFileTypes,
    __w32t_Rs2FdSetFileTypeIndex,
    __w32t_Rs2FdGetFileTypeIndex,
    __w32t_Rs2FdAdvise,
    __w32t_Rs2FdUnadvise,
    __w32t_Rs2FdSetOptions,
    __w32t_Rs2FdGetOptions,
    __w32t_Rs2FdSetDefaultFolder,
    __w32t_Rs2FdSetFolder,
    __w32t_Rs2FdGetFolder,
    __w32t_Rs2FdGetCurrentSelection,
    __w32t_Rs2FdSetFileName,
    __w32t_Rs2FdGetFileName,
    __w32t_Rs2FdSetTitle,
    __w32t_Rs2FdSetOkButtonLabel,
    __w32t_Rs2FdSetFileNameLabel,
    __w32t_Rs2FdGetResult,
    __w32t_Rs2FdAddPlace,
    __w32t_Rs2FdSetDefaultExtension,
    __w32t_Rs2FdClose,
    __w32t_Rs2FdSetClientGuid,
    __w32t_Rs2FdClearClientData,
    __w32t_Rs2FdSetFilter,
    __w32t_Rs2FdSetSaveAsItem,
    __w32t_Rs2FdSetProperties,
    __w32t_Rs2FdSetCollectedProperties,
    __w32t_Rs2FdGetProperties,
    __w32t_Rs2FdApplyProperties,
]);
