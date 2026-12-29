//! SHBrowseForFolder: a modal window with a tree of folders (My Computer,
//! its drives, their folders, filled in as they are opened), the caller's
//! title, a status line (BIF_STATUSTEXT) and OK and Cancel. The callback
//! gets BFFM_INITIALIZED and BFFM_SELCHANGED and may send
//! BFFM_SETSELECTION, BFFM_ENABLEOK and BFFM_SETSTATUSTEXT. OK returns
//! the chosen folder's ID list (CoTaskMem), Cancel NULL.

use alloc::boxed::Box;
use alloc::vec::Vec;

use crate::folder::{children, display_name};
use crate::pidl::*;
use crate::*;

/// MSG: the window, the message, wParam, lParam...
type Msg = [usize; at(7, 6)];

unsafe extern "stdcall" {
    #[link_name = "W32USER.RegisterClassA"]
    fn RegisterClassA(wc: *const u8) -> u16;
    #[link_name = "W32USER.CreateWindowExA"]
    fn CreateWindowExA(ex: u32, class: *const u8, title: *const u8, style: u32, x: i32, y: i32, w: i32, h: i32, parent: u32, menu: u32, inst: usize, param: usize) -> u32;
    #[link_name = "W32USER.DefWindowProcA"]
    fn DefWindowProcA(h: u32, m: u32, wp: usize, lp: usize) -> usize;
    #[link_name = "W32USER.SendMessageA"]
    fn SendMessageA(h: u32, m: u32, wp: usize, lp: usize) -> usize;
    #[link_name = "W32USER.GetMessageA"]
    fn GetMessageA(msg: *mut Msg, h: u32, a: u32, b: u32) -> i32;
    #[link_name = "W32USER.IsDialogMessageA"]
    fn IsDialogMessageA(h: u32, msg: *mut Msg) -> i32;
    #[link_name = "W32USER.TranslateMessage"]
    fn TranslateMessage(msg: *const Msg) -> i32;
    #[link_name = "W32USER.DispatchMessageA"]
    fn DispatchMessageA(msg: *const Msg) -> usize;
    #[link_name = "W32USER.PostQuitMessage"]
    fn PostQuitMessage(code: i32);
    #[link_name = "W32USER.EnableWindow"]
    fn EnableWindow(h: u32, on: i32) -> i32;
    #[link_name = "W32USER.IsWindowEnabled"]
    fn IsWindowEnabled(h: u32) -> i32;
    #[link_name = "W32USER.DestroyWindow"]
    fn DestroyWindow(h: u32) -> i32;
    #[link_name = "W32USER.SetFocus"]
    fn SetFocus(h: u32) -> u32;
    #[link_name = "W32USER.SetActiveWindow"]
    fn SetActiveWindow(h: u32) -> u32;
    #[link_name = "W32USER.ShowWindow"]
    fn ShowWindow(h: u32, cmd: i32) -> i32;
    #[link_name = "W32USER.GetWindowRect"]
    fn GetWindowRect(h: u32, r: *mut [i32; 4]) -> i32;
    #[link_name = "W32USER.GetSystemMetrics"]
    fn GetSystemMetrics(i: i32) -> i32;
    #[link_name = "W32USER.GetStockObject"]
    fn GetStockObject(i: i32) -> u32;
    #[link_name = "W32USER.SetWindowTextA"]
    fn SetWindowTextA(h: u32, s: *const u8) -> i32;
    #[link_name = "W32USER.GetDlgItem"]
    fn GetDlgItem(h: u32, id: i32) -> u32;
    #[link_name = "W32USER.LoadCursorA"]
    fn LoadCursorA(inst: usize, id: usize) -> u32;
    #[link_name = "W32CCTL.InitCommonControls"]
    fn InitCommonControls();
}

/// (SetWindowLongPtr is a macro for SetWindowLong in Win32.)
unsafe extern "stdcall" {
    #[cfg(target_arch = "x86")]
    #[link_name = "W32USER.SetWindowLongA"]
    fn SetWindowLongPtrA(h: u32, i: i32, v: usize) -> usize;
    #[cfg(target_arch = "x86")]
    #[link_name = "W32USER.GetWindowLongA"]
    fn GetWindowLongPtrA(h: u32, i: i32) -> usize;
    #[cfg(target_arch = "x86_64")]
    #[link_name = "W32USER.SetWindowLongPtrA"]
    fn SetWindowLongPtrA(h: u32, i: i32, v: usize) -> usize;
    #[cfg(target_arch = "x86_64")]
    #[link_name = "W32USER.GetWindowLongPtrA"]
    fn GetWindowLongPtrA(h: u32, i: i32) -> usize;
}

unsafe extern "C" {
    #[cfg_attr(target_arch = "x86_64", link_name = "Rs2BrowseProc")]
    fn __w32t_Rs2BrowseProc();
}

const WM_DESTROY: u32 = 0x02;
const WM_CLOSE: u32 = 0x10;
const WM_SETFONT: u32 = 0x30;
const WM_NOTIFY: u32 = 0x4e;
const WM_COMMAND: u32 = 0x111;
const WM_USER: u32 = 0x400;

const BFFM_INITIALIZED: u32 = 1;
const BFFM_SELCHANGED: u32 = 2;
const BFFM_SETSTATUSTEXTA: u32 = WM_USER + 100;
const BFFM_ENABLEOK: u32 = WM_USER + 101;
const BFFM_SETSELECTIONA: u32 = WM_USER + 102;
const BFFM_SETSTATUSTEXTW: u32 = WM_USER + 104;
const BFFM_SETSELECTIONW: u32 = WM_USER + 103;

const BIF_RETURNONLYFSDIRS: u32 = 0x1;
const BIF_STATUSTEXT: u32 = 0x4;
const BIF_BROWSEINCLUDEFILES: u32 = 0x4000;

const TVM_INSERTITEMA: u32 = 0x1100;
const TVM_EXPAND: u32 = 0x1102;
const TVM_SETIMAGELIST: u32 = 0x1109;
const TVM_GETNEXTITEM: u32 = 0x110a;
const TVM_SELECTITEM: u32 = 0x110b;
const TVM_GETITEMA: u32 = 0x110c;
const TVM_SETITEMA: u32 = 0x110d;
const TVM_ENSUREVISIBLE: u32 = 0x1114;
const TVGN_NEXT: usize = 1;
const TVGN_CHILD: usize = 4;
const TVGN_CARET: usize = 9;
const TVE_EXPAND: usize = 2;
const TVIF_TEXT: u32 = 1;
const TVIF_IMAGE: u32 = 2;
const TVIF_PARAM: u32 = 4;
const TVIF_SELECTEDIMAGE: u32 = 0x20;
const TVIF_CHILDREN: u32 = 0x40;
const TVI_LAST: usize = handle(0xffff_0002);
const TVN_SELCHANGEDA: i32 = -402;
const TVN_SELCHANGEDW: i32 = -451;
const TVN_ITEMEXPANDINGA: i32 = -405;
const TVN_ITEMEXPANDINGW: i32 = -454;

const ID_TREE: i32 = 100;
const ID_STATUS: i32 = 101;
const IDOK: u32 = 1;
const IDCANCEL: u32 = 2;

const WS_CHILD: u32 = 0x4000_0000;
const WS_VISIBLE: u32 = 0x1000_0000;
const WS_TABSTOP: u32 = 0x0001_0000;
const WS_BORDER: u32 = 0x0080_0000;
const WS_CAPTION: u32 = 0x00c0_0000;
const WS_SYSMENU: u32 = 0x0008_0000;
const WS_POPUP: u32 = 0x8000_0000;
const WS_DLGFRAME: u32 = 0x0040_0000;
const WS_EX_DLGMODALFRAME: u32 = 1;
const WS_EX_CLIENTEDGE: u32 = 0x200;
const BS_DEFPUSHBUTTON: u32 = 1;
const TVS_HASBUTTONS: u32 = 1;
const TVS_HASLINES: u32 = 2;
const TVS_LINESATROOT: u32 = 4;
const TVS_SHOWSELALWAYS: u32 = 0x20;
const SS_LEFT: u32 = 0;

/// The window's state (GWL_USERDATA).
struct State {
    flags: u32,
    callback: usize,
    data: usize,
    tree: u32,
    ok: u32,
    /// Each tree item's ID list (its lParam is the index) and whether
    /// its children are in.
    nodes: Vec<(Vec<Item>, bool)>,
    done: Option<bool>,
    chosen: Vec<Item>,
}

fn state(h: u32) -> Option<&'static mut State> {
    let p = unsafe { GetWindowLongPtrA(h, -21) } as *mut State;
    unsafe { p.as_mut() }
}

/// Insert a node under `parent` (0: the root).
fn insert(s: &mut State, parent: usize, items: Vec<Item>) -> usize {
    let name = z(&display_name(&items, 0));
    let icon = crate::info::icon_index(&items, false);
    let open = crate::info::icon_index(&items, true);
    let kids = items.last().is_none_or(|i| i.is_folder()) as u32;
    s.nodes.push((items, false));
    // TVINSERTSTRUCT: the parent, the item to come after, a TVITEM.
    let tvi = [0usize; at(12, 9)];
    let p = tvi.as_ptr() as usize;
    wrw(p, 0, parent);
    wrw(p, W, TVI_LAST);
    let it = p + 2 * W;
    wr32(it, 0, TVIF_TEXT | TVIF_IMAGE | TVIF_SELECTEDIMAGE | TVIF_PARAM | TVIF_CHILDREN);
    wrw(it, at(16, 24), name.as_ptr() as usize);
    wr32(it, at(24, 36), icon as u32);
    wr32(it, at(28, 40), open as u32);
    wr32(it, TVITEM_CHILDREN, kids);
    wrw(it, TVITEM_PARAM, s.nodes.len() - 1);
    unsafe { SendMessageA(s.tree, TVM_INSERTITEMA, 0, p) }
}

/// TVITEM: mask, hItem (at W), state..., cChildren, lParam.
type TvItem = [usize; at(10, 7)];
const TVITEM_CHILDREN: usize = at(32, 44);
const TVITEM_PARAM: usize = at(36, 48);

fn node_of(tree: u32, item: usize) -> Option<usize> {
    let tv: TvItem = [0; at(10, 7)];
    let p = tv.as_ptr() as usize;
    wr32(p, 0, TVIF_PARAM);
    wrw(p, W, item);
    (unsafe { SendMessageA(tree, TVM_GETITEMA, 0, p) } != 0).then(|| rdw(p, TVITEM_PARAM))
}

/// Put a node's children in (once).
fn fill(s: &mut State, item: usize) {
    let Some(i) = node_of(s.tree, item) else { return };
    if s.nodes[i].1 {
        return;
    }
    s.nodes[i].1 = true;
    let items = s.nodes[i].0.clone();
    // SHCONTF_FOLDERS, and SHCONTF_NONFOLDERS with BIF_BROWSEINCLUDEFILES.
    let flags = 0x20 | if s.flags & BIF_BROWSEINCLUDEFILES != 0 { 0x40 } else { 0 };
    let mut kids = children(&items, flags).unwrap_or_default();
    kids.sort_by_key(|k| k.key());
    if kids.is_empty() {
        let tv: TvItem = [0; at(10, 7)];
        let p = tv.as_ptr() as usize;
        wr32(p, 0, TVIF_CHILDREN);
        wrw(p, W, item);
        unsafe { SendMessageA(s.tree, TVM_SETITEMA, 0, p) };
    }
    for k in kids {
        let mut full = items.clone();
        full.push(k);
        insert(s, item, full);
    }
}

fn callback(h: u32, s: &State, msg: u32, lp: usize) {
    if s.callback != 0 {
        let f: unsafe extern "stdcall" fn(usize, u32, usize, usize) -> i32 = unsafe { core::mem::transmute(s.callback) };
        unsafe { f(handle(h), msg, lp, s.data) };
    }
}

fn selected(s: &State) -> Option<Vec<Item>> {
    let item = unsafe { SendMessageA(s.tree, TVM_GETNEXTITEM, TVGN_CARET, 0) };
    let i = node_of(s.tree, item)?;
    Some(s.nodes[i].0.clone())
}

/// Select the folder `items` (opening the way to it).
fn select_items(h: u32, s: &mut State, items: &[Item]) {
    let mut item = unsafe { SendMessageA(s.tree, TVM_GETNEXTITEM, TVGN_CHILD, 0) };
    let mut found = 0;
    while item != 0 {
        let Some(i) = node_of(s.tree, item) else { break };
        let node = &s.nodes[i].0;
        let n = node.len();
        if n <= items.len() && node.iter().zip(items).all(|(a, b)| a.key() == b.key()) {
            found = item;
            if n == items.len() {
                break;
            }
            fill(s, item);
            unsafe { SendMessageA(s.tree, TVM_EXPAND, TVE_EXPAND, item) };
            item = unsafe { SendMessageA(s.tree, TVM_GETNEXTITEM, TVGN_CHILD, item) };
            continue;
        }
        item = unsafe { SendMessageA(s.tree, TVM_GETNEXTITEM, TVGN_NEXT, item) };
    }
    if found != 0 {
        unsafe {
            SendMessageA(s.tree, TVM_SELECTITEM, TVGN_CARET, found);
            SendMessageA(s.tree, TVM_ENSUREVISIBLE, 0, found);
        }
    }
    let _ = h;
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn Rs2BrowseProc(h: u32, m: u32, wp: usize, lp: usize) -> usize {
    let Some(s) = state(h) else { return unsafe { DefWindowProcA(h, m, wp, lp) } };
    match m {
        WM_NOTIFY => {
            let code = rd32(lp, 2 * W) as i32;
            if code == TVN_ITEMEXPANDINGA || code == TVN_ITEMEXPANDINGW {
                // NMTREEVIEW: the hdr, action, itemOld, itemNew (hItem).
                fill(s, rdw(lp, at(12 + 4 + 40 + 4, 24 + 8 + 56 + 8)));
            } else if code == TVN_SELCHANGEDA || code == TVN_SELCHANGEDW {
                if let Some(items) = selected(s) {
                    let fs = items_path(&items).is_some();
                    unsafe { EnableWindow(s.ok, (fs || s.flags & BIF_RETURNONLYFSDIRS == 0) as i32) };
                    let p = encode(&items);
                    callback(h, s, BFFM_SELCHANGED, p.as_ptr() as usize);
                }
            }
            0
        }
        WM_COMMAND => {
            match wp as u32 & 0xffff {
                IDOK => {
                    if let Some(items) = selected(s) {
                        s.chosen = items;
                        s.done = Some(true);
                    }
                }
                IDCANCEL => s.done = Some(false),
                _ => {}
            }
            0
        }
        WM_CLOSE => {
            s.done = Some(false);
            0
        }
        BFFM_ENABLEOK => {
            unsafe { EnableWindow(s.ok, (lp != 0) as i32) };
            0
        }
        BFFM_SETSTATUSTEXTA | BFFM_SETSTATUSTEXTW => {
            let t = if m == BFFM_SETSTATUSTEXTW { narrow(&wstr(lp as *const u16)) } else { unsafe { cstr(lp as *const u8) }.to_vec() };
            unsafe { SetWindowTextA(GetDlgItem(h, ID_STATUS), z(&t).as_ptr()) };
            0
        }
        BFFM_SETSELECTIONA | BFFM_SETSELECTIONW => {
            // wParam TRUE: a path, else an ID list.
            let items = if wp != 0 {
                let p = if m == BFFM_SETSELECTIONW { narrow(&wstr(lp as *const u16)) } else { unsafe { cstr(lp as *const u8) }.to_vec() };
                path_items(&p)
            } else {
                Some(unsafe { decode(lp as *const u8) })
            };
            if let Some(items) = items {
                select_items(h, s, &items);
            }
            1
        }
        WM_DESTROY => {
            unsafe { SetWindowLongPtrA(h, -21, 0) };
            unsafe { drop(Box::from_raw(s as *mut State)) };
            0
        }
        _ => unsafe { DefWindowProcA(h, m, wp, lp) },
    }
}

/// The browse window for BROWSEINFOA `bi` with its strings in the code
/// page: the chosen items, or None.
unsafe fn browse(bi: usize, title: &[u8], wide: bool) -> Option<Vec<Item>> {
    let owner = rd32(bi, 0);
    let root = rdw(bi, W) as *const u8;
    let flags = rd32(bi, 4 * W);
    static REGISTERED: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);
    unsafe { InitCommonControls() };
    let class = b"Rs2BrowseForFolder\0";
    if !REGISTERED.swap(true, core::sync::atomic::Ordering::Relaxed) {
        // WNDCLASSA: style, proc, extra, extra, instance, icon, cursor,
        // background (COLOR_BTNFACE + 1), menu, name.
        let wc = [0usize; at(10, 9)];
        let p = wc.as_ptr() as usize;
        wrw(p, W, __w32t_Rs2BrowseProc as *const () as usize);
        let after = at(16, 24);
        wrw(p, after + 2 * W, handle(unsafe { LoadCursorA(0, 32512) }));
        wrw(p, after + 3 * W, 16);
        wrw(p, after + 5 * W, class.as_ptr() as usize);
        unsafe { RegisterClassA(p as *const u8) };
    }
    let (w, hgt) = (320, 360);
    let mut r = [0i32; 4];
    let (x, y) = if owner != 0 && unsafe { GetWindowRect(owner, &mut r) } != 0 {
        (r[0] + (r[2] - r[0] - w) / 2, r[1] + (r[3] - r[1] - hgt) / 2)
    } else {
        unsafe { ((GetSystemMetrics(0) - w) / 2, (GetSystemMetrics(1) - hgt) / 2) }
    };
    let (x, y) = (x.max(0), y.max(0));
    let h = unsafe {
        CreateWindowExA(WS_EX_DLGMODALFRAME, class.as_ptr(), b"Browse for Folder\0".as_ptr(), WS_POPUP | WS_CAPTION | WS_SYSMENU | WS_DLGFRAME, x, y, w, hgt, owner, 0, 0, 0)
    };
    if h == 0 {
        return None;
    }
    let font = unsafe { GetStockObject(17) };
    let child = |class: &[u8], text: &[u8], style: u32, ex: u32, r: [i32; 4], id: i32| -> u32 {
        let t = z(text);
        let c = unsafe { CreateWindowExA(ex, class.as_ptr(), t.as_ptr(), WS_CHILD | WS_VISIBLE | style, r[0], r[1], r[2], r[3], h, id as u32, 0, 0) };
        unsafe { SendMessageA(c, WM_SETFONT, handle(font), 0) };
        c
    };
    let cw = w - 8;
    let status = flags & BIF_STATUSTEXT != 0;
    child(b"STATIC\0", title, SS_LEFT, 0, [10, 8, cw - 20, 30], -1);
    if status {
        child(b"STATIC\0", b"", SS_LEFT, 0, [10, 40, cw - 20, 16], ID_STATUS);
    }
    let top = if status { 60 } else { 42 };
    let tree = child(b"SysTreeView32\0", b"", WS_TABSTOP | WS_BORDER | TVS_HASBUTTONS | TVS_HASLINES | TVS_LINESATROOT | TVS_SHOWSELALWAYS, WS_EX_CLIENTEDGE, [10, top, cw - 20, 360 - top - 90], ID_TREE);
    let ok = child(b"BUTTON\0", b"OK", WS_TABSTOP | BS_DEFPUSHBUTTON, 0, [cw - 180, 360 - 70, 75, 23], IDOK as i32);
    child(b"BUTTON\0", b"Cancel", WS_TABSTOP, 0, [cw - 95, 360 - 70, 75, 23], IDCANCEL as i32);
    let s = Box::new(State {
        flags,
        callback: rdw(bi, 5 * W),
        data: rdw(bi, 6 * W),
        tree,
        ok,
        nodes: Vec::new(),
        done: None,
        chosen: Vec::new(),
    });
    let sp = Box::into_raw(s);
    unsafe { SetWindowLongPtrA(h, -21, sp as usize) };
    let s = unsafe { &mut *sp };
    unsafe { SendMessageA(tree, TVM_SETIMAGELIST, 0, handle(crate::info::system_list(true))) };
    // The root: the caller's, else the desktop's My Computer.
    let root_items = if root.is_null() { Vec::new() } else { unsafe { decode(root) } };
    let first = if root_items.is_empty() { insert(s, 0, alloc::vec![Item::Computer]) } else { insert(s, 0, root_items) };
    fill(s, first);
    unsafe {
        SendMessageA(tree, TVM_EXPAND, TVE_EXPAND, first);
        SendMessageA(tree, TVM_SELECTITEM, TVGN_CARET, first);
    }
    let _ = wide;
    let owner_on = owner != 0 && unsafe { IsWindowEnabled(owner) } != 0;
    if owner_on {
        unsafe { EnableWindow(owner, 0) };
    }
    unsafe {
        ShowWindow(h, 5);
        SetFocus(tree);
    }
    callback(h, s, BFFM_INITIALIZED, 0);
    let mut msg: Msg = [0; at(7, 6)];
    let mut quit = None;
    while state(h).is_some_and(|s| s.done.is_none()) {
        let r = unsafe { GetMessageA(&mut msg, 0, 0, 0) };
        if r <= 0 {
            quit = Some(msg[2] as i32);
            break;
        }
        if unsafe { IsDialogMessageA(h, &mut msg) } == 0 {
            unsafe {
                TranslateMessage(&msg);
                DispatchMessageA(&msg);
            }
        }
    }
    let chosen = state(h).and_then(|s| (s.done == Some(true)).then(|| core::mem::take(&mut s.chosen)));
    if owner_on {
        unsafe { EnableWindow(owner, 1) };
    }
    unsafe {
        DestroyWindow(h);
        if owner != 0 {
            SetActiveWindow(owner);
        }
    }
    if let Some(code) = quit {
        unsafe { PostQuitMessage(code) };
    }
    chosen
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SHBrowseForFolderA(bi: usize) -> *mut u8 {
    if bi == 0 {
        return core::ptr::null_mut();
    }
    let t = rdw(bi, 3 * W) as *const u8;
    let title = unsafe { cstr(t) }.to_vec();
    let Some(items) = (unsafe { browse(bi, &title, false) }) else { return core::ptr::null_mut() };
    let name = rdw(bi, 2 * W) as *mut u8;
    if !name.is_null() {
        put_a(&display_name(&items, 0), name, 260);
    }
    wr32(bi, 7 * W, crate::info::icon_index(&items, false) as u32);
    alloc_list(&items)
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SHBrowseForFolderW(bi: usize) -> *mut u8 {
    if bi == 0 {
        return core::ptr::null_mut();
    }
    let title = narrow(&wstr(rdw(bi, 3 * W) as *const u16));
    let Some(items) = (unsafe { browse(bi, &title, true) }) else { return core::ptr::null_mut() };
    let name = rdw(bi, 2 * W) as *mut u16;
    if !name.is_null() {
        put_w(&display_name(&items, 0), name, 260);
    }
    wr32(bi, 7 * W, crate::info::icon_index(&items, false) as u32);
    alloc_list(&items)
}

unsafe extern "stdcall" {
    #[link_name = "W32USER.GetOpenFileNameW"]
    fn GetOpenFileNameW(st: *mut u32) -> i32;
}

/// #51: choose a file ("Browse..."). `filters` are pairs of strings; the
/// name there is, then the one chosen, is in `path` (`n` characters).
#[unsafe(no_mangle)]
pub extern "stdcall" fn GetFileNameFromBrowse(owner: u32, path: usize, n: u32, dir: usize, ext: usize, filters: usize, title: usize) -> i32 {
    // OPENFILENAMEW (76 bytes, 136 in Win64): hWnd, lpstrFilter,
    // nFilterIndex, lpstrFile, nMaxFile, lpstrInitialDir, lpstrTitle,
    // Flags (EXPLORER, PATHMUSTEXIST, FILEMUSTEXIST, HIDEREADONLY,
    // NOCHANGEDIR), lpstrDefExt.
    const SIZE: usize = at(76, 136);
    let mut o = [0usize; SIZE / W];
    let p = o.as_mut_ptr() as usize;
    wr32(p, 0, SIZE as u32);
    wrw(p, W, handle(owner));
    wrw(p, 3 * W, filters);
    wr32(p, at(24, 44), 1);
    wrw(p, at(28, 48), path);
    wr32(p, at(32, 56), n);
    wrw(p, at(44, 80), dir);
    wrw(p, at(48, 88), title);
    wr32(p, at(52, 96), 0x8_180c);
    wrw(p, at(60, 104), ext);
    unsafe { GetOpenFileNameW(p as *mut u32) }
}
