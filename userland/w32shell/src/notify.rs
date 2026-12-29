//! SHELL32's change notification registrations, Shell_MergeMenus and the
//! shell view calls MSTask.dll (IE 5's Task Scheduler) imports by number.

use core::sync::atomic::{AtomicU32, Ordering};

unsafe extern "stdcall" {
    #[link_name = "W32USER.GetMenuItemCount"]
    fn GetMenuItemCount(menu: u32) -> i32;
    #[link_name = "W32USER.GetMenuItemInfoA"]
    fn GetMenuItemInfoA(menu: u32, item: u32, by_pos: i32, info: *mut MenuItemInfo) -> i32;
    #[link_name = "W32USER.InsertMenuItemA"]
    fn InsertMenuItemA(menu: u32, item: u32, by_pos: i32, info: *const MenuItemInfo) -> i32;
    #[link_name = "W32USER.CreatePopupMenu"]
    fn CreatePopupMenu() -> u32;
}

/// MENUITEMINFOA.
#[repr(C)]
#[derive(Default)]
struct MenuItemInfo {
    size: u32,
    mask: u32,
    ty: u32,
    state: u32,
    id: u32,
    sub: usize,
    checked: usize,
    unchecked: usize,
    data: usize,
    text: usize,
    cch: u32,
}

const MIIM_STATE: u32 = 0x1;
const MIIM_ID: u32 = 0x2;
const MIIM_SUBMENU: u32 = 0x4;
const MIIM_DATA: u32 = 0x20;
const MIIM_TYPE: u32 = 0x10;
const MFT_SEPARATOR: u32 = 0x800;
// MM_*
const MM_ADDSEPARATOR: u32 = 0x1;
const MM_SUBMENUSHAVEIDS: u32 = 0x2;

static NEXT_ID: AtomicU32 = AtomicU32::new(1);

/// SHChangeNotifyRegister (2): accepted; no notifications are sent (rs2's
/// shell does not watch the file system).
#[unsafe(no_mangle)]
pub extern "stdcall" fn SHChangeNotifyRegister(_hwnd: u32, _sources: i32, _events: i32, _msg: u32, _n: i32, _entries: usize) -> u32 {
    NEXT_ID.fetch_add(1, Ordering::Relaxed)
}

/// SHChangeNotifyDeregister (4).
#[unsafe(no_mangle)]
pub extern "stdcall" fn SHChangeNotifyDeregister(id: u32) -> i32 {
    (id != 0) as i32
}

/// ILGetDisplayName (15): the path of an ITEMIDLIST, wide as on NT.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn ILGetDisplayName(pidl: *const u8, path: *mut u16) -> i32 {
    unsafe { crate::pidl::SHGetPathFromIDListW(pidl, path) }
}

/// SHILCreateFromPath (28): an ITEMIDLIST for a (wide) path.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SHILCreateFromPath(path: *const u16, out: *mut *mut u8, attrs: *mut u32) -> u32 {
    if out.is_null() {
        return crate::E_POINTER;
    }
    let p = unsafe { crate::pidl::ILCreateFromPathW(path) };
    unsafe { *out = p };
    if !attrs.is_null() {
        unsafe { *attrs = 0 };
    }
    if p.is_null() { crate::E_FILE_NOT_FOUND } else { crate::S_OK }
}

/// Shell_MergeMenus (67): `src`'s items into `dst` at `insert`, their ids
/// moved up by `add` and dropped when they would reach `max`. Gives the
/// highest id merged plus one.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn Shell_MergeMenus(dst: u32, src: u32, insert: u32, add: u32, max: u32, flags: u32) -> u32 {
    let mut top = add;
    let n = unsafe { GetMenuItemCount(src) };
    if dst == 0 || src == 0 || n <= 0 {
        return top;
    }
    let mut at = if insert == u32::MAX { unsafe { GetMenuItemCount(dst).max(0) as u32 } } else { insert };
    if flags & MM_ADDSEPARATOR != 0 && at > 0 {
        let sep = MenuItemInfo { size: size_of::<MenuItemInfo>() as u32, mask: MIIM_TYPE, ty: MFT_SEPARATOR, ..Default::default() };
        unsafe { InsertMenuItemA(dst, at, 1, &sep) };
        at += 1;
    }
    for i in 0..n as u32 {
        let mut text = [0u8; 256];
        let mut mi = MenuItemInfo { size: size_of::<MenuItemInfo>() as u32, mask: MIIM_STATE | MIIM_ID | MIIM_SUBMENU | MIIM_DATA | MIIM_TYPE, text: text.as_mut_ptr() as usize, cch: 255, ..Default::default() };
        if unsafe { GetMenuItemInfoA(src, i, 1, &mut mi) } == 0 {
            continue;
        }
        if mi.ty & MFT_SEPARATOR == 0 && (mi.sub == 0 || flags & MM_SUBMENUSHAVEIDS != 0) {
            let id = mi.id.wrapping_add(add);
            if id >= max {
                continue;
            }
            mi.id = id;
            top = top.max(id + 1);
        }
        if mi.sub != 0 {
            // A copy of the submenu, so `src` can be destroyed.
            let copy = unsafe { CreatePopupMenu() };
            top = top.max(unsafe { Shell_MergeMenus(copy, mi.sub as u32, u32::MAX, add, max, flags & MM_SUBMENUSHAVEIDS) });
            mi.sub = crate::handle(copy);
        }
        mi.cch = 0;
        unsafe { InsertMenuItemA(dst, at, 1, &mi) };
        at += 1;
    }
    top
}

/// SHShellFolderView_Message (73): rs2 has no shell folder views.
#[unsafe(no_mangle)]
pub extern "stdcall" fn SHShellFolderView_Message(_hwnd: u32, _msg: u32, _lparam: usize) -> usize {
    0
}

/// SHCreateShellFolderViewEx (174).
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SHCreateShellFolderViewEx(_csfv: usize, out: *mut usize) -> u32 {
    if !out.is_null() {
        unsafe { *out = 0 };
    }
    crate::E_NOTIMPL
}

/// SHAlloc (196) and SHFree (195): the COM task allocator.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SHAlloc(n: usize) -> *mut u8 {
    unsafe { crate::CoTaskMemAlloc(n) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SHFree(p: *mut u8) {
    unsafe { crate::CoTaskMemFree(p) }
}
