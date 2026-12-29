//! The dialogs: picking a data source (SQLDriverConnect without one),
//! picking a driver (SQLCreateDataSource), and managing the data sources
//! (SQLManageDataSources, what ODBCAD32.EXE shows). The templates are
//! made in memory; each is a list box and a row of buttons.

use alloc::vec::Vec;

use crate::util::*;
use crate::*;

unsafe extern "stdcall" {
    #[link_name = "W32USER.DialogBoxIndirectParamW"]
    fn DialogBoxIndirectParamW(hi: usize, t: *const u16, owner: u32, p: usize, lp: usize) -> isize;
    #[link_name = "W32USER.EndDialog"]
    fn EndDialog(h: u32, r: isize) -> i32;
    #[link_name = "W32USER.SendDlgItemMessageW"]
    fn SendDlgItemMessageW(h: u32, id: i32, m: u32, wp: usize, lp: usize) -> usize;
    #[link_name = "W32USER.GetDlgItem"]
    fn GetDlgItem(h: u32, id: i32) -> usize;
    #[link_name = "W32USER.EnableWindow"]
    fn EnableWindow(h: u32, on: i32) -> i32;
    #[link_name = "W32USER.SetFocus"]
    fn SetFocus(h: u32) -> usize;
    #[cfg(target_arch = "x86")]
    #[link_name = "W32USER.SetWindowLongW"]
    fn SetWindowLongPtrW(h: u32, i: i32, v: usize) -> usize;
    #[cfg(target_arch = "x86")]
    #[link_name = "W32USER.GetWindowLongW"]
    fn GetWindowLongPtrW(h: u32, i: i32) -> usize;
    #[cfg(target_arch = "x86_64")]
    #[link_name = "W32USER.SetWindowLongPtrW"]
    fn SetWindowLongPtrW(h: u32, i: i32, v: usize) -> usize;
    #[cfg(target_arch = "x86_64")]
    #[link_name = "W32USER.GetWindowLongPtrW"]
    fn GetWindowLongPtrW(h: u32, i: i32) -> usize;
    #[link_name = "W32USER.MessageBoxW"]
    fn MessageBoxW(h: u32, t: *const u16, c: *const u16, ty: u32) -> i32;
    #[link_name = "W32KERN.GetModuleHandleW"]
    fn GetModuleHandleW(name: *const u16) -> usize;
}

unsafe extern "C" {
    /// [`Rs2OdbcDlgProc`]'s thunk.
    #[cfg_attr(target_arch = "x86_64", link_name = "Rs2OdbcDlgProc")]
    fn __w32t_Rs2OdbcDlgProc();
}

const LIST: u16 = 100;
const OK: u16 = 1;
const CANCEL: u16 = 2;
const ADD_USER: u16 = 101;
const ADD_SYSTEM: u16 = 102;
const REMOVE: u16 = 103;
const CONFIGURE: u16 = 104;

const DWL_USER: i32 = 2 * size_of::<usize>() as i32;
const WM_INITDIALOG: u32 = 0x110;
const WM_COMMAND: u32 = 0x111;
const LB_ADDSTRING: u32 = 0x180;
const LB_RESETCONTENT: u32 = 0x184;
const LB_SETCURSEL: u32 = 0x186;
const LB_GETCURSEL: u32 = 0x188;

/// A dialog's contents; the list box's items are in the order of `items`.
struct Dlg {
    manage: bool,
    items: Vec<W>,
    /// Manage: each item's data source, driver and whether the computer's.
    dsns: Vec<(W, W, bool)>,
    picked: Option<usize>,
}

struct Template(Vec<u16>);

impl Template {
    fn new(title: &str, n: u16, cx: u16, cy: u16) -> Template {
        // WS_POPUP | WS_CAPTION | WS_SYSMENU | DS_MODALFRAME | DS_SETFONT |
        // DS_CENTER
        let st: u32 = 0x8000_0000 | 0x00C0_0000 | 0x0008_0000 | 0x80 | 0x40 | 0x800;
        let mut v = alloc::vec![st as u16, (st >> 16) as u16, 0, 0, n, 0, 0, cx, cy, 0, 0];
        v.extend(z(&w(title)));
        v.push(8);
        v.extend(z(&w("MS Shell Dlg")));
        Template(v)
    }

    /// A control of class `atom` (0x80 a button, 0x82 text, 0x83 a list
    /// box).
    fn item(mut self, atom: u16, style: u32, id: u16, r: [u16; 4], text: &str) -> Template {
        if self.0.len() % 2 != 0 {
            self.0.push(0);
        }
        let st = style | 0x5000_0000; // WS_CHILD | WS_VISIBLE
        self.0.extend_from_slice(&[st as u16, (st >> 16) as u16, 0, 0, r[0], r[1], r[2], r[3], id, 0xFFFF, atom]);
        self.0.extend(z(&w(text)));
        self.0.push(0);
        self
    }

    fn button(self, id: u16, x: u16, y: u16, text: &str) -> Template {
        // WS_TABSTOP, BS_DEFPUSHBUTTON for OK
        self.item(0x80, 0x1_0000 | (id == OK) as u32, id, [x, y, 60, 14], text)
    }

    fn list(self, cx: u16, cy: u16) -> Template {
        // WS_BORDER | WS_VSCROLL | WS_TABSTOP | LBS_NOTIFY | LBS_NOINTEGRALHEIGHT
        self.item(0x83, 0x00A1_0101, LIST, [7, 20, cx, cy], "")
    }
}

fn run(hwnd: u32, t: Template, d: &mut Dlg) -> isize {
    // Templates are DWORD aligned.
    let v: Vec<u32> = t.0.chunks(2).map(|c| c[0] as u32 | (*c.get(1).unwrap_or(&0) as u32) << 16).collect();
    unsafe { DialogBoxIndirectParamW(GetModuleHandleW(core::ptr::null()), v.as_ptr() as *const u16, hwnd, __w32t_Rs2OdbcDlgProc as *const () as usize, d as *mut Dlg as usize) }
}

fn fill(h: u32, d: &mut Dlg) {
    if d.manage {
        d.dsns.clear();
        for (scope, sys) in [(USER, false), (SYSTEM, true)] {
            d.dsns.extend(data_sources(scope).into_iter().map(|(n, v)| (n, v, sys)));
        }
        d.items = d.dsns.iter().map(|(n, v, sys)| w(&alloc::format!("{} ({}){}", show(n), show(v), if *sys { ", system" } else { "" }))).collect();
    }
    let send = |m, wp, lp| unsafe { SendDlgItemMessageW(h, LIST as i32, m, wp, lp) };
    send(LB_RESETCONTENT, 0, 0);
    for i in &d.items {
        send(LB_ADDSTRING, 0, z(i).as_ptr() as usize);
    }
    if !d.items.is_empty() {
        send(LB_SETCURSEL, 0, 0);
    }
    for id in [OK, REMOVE, CONFIGURE] {
        let b = unsafe { GetDlgItem(h, id as i32) } as u32;
        if b != 0 && !(d.manage && id == OK) {
            unsafe { EnableWindow(b, !d.items.is_empty() as i32) };
        }
    }
}

/// The dialogs' procedure (an export only for its thunk, which the
/// dialog manager calls).
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn Rs2OdbcDlgProc(h: u32, m: u32, wp: usize, lp: usize) -> isize {
    if m == WM_INITDIALOG {
        unsafe { SetWindowLongPtrW(h, DWL_USER, lp) };
        fill(h, unsafe { &mut *(lp as *mut Dlg) });
        unsafe { SetFocus(GetDlgItem(h, LIST as i32) as u32) };
        return 0;
    }
    if m != WM_COMMAND {
        return 0;
    }
    let d = unsafe { GetWindowLongPtrW(h, DWL_USER) } as *mut Dlg;
    if d.is_null() {
        return 0;
    }
    let d = unsafe { &mut *d };
    let sel = unsafe { SendDlgItemMessageW(h, LIST as i32, LB_GETCURSEL, 0, 0) };
    let sel = (sel < d.items.len()).then_some(sel);
    // LBN_DBLCLK: the default action.
    let id = match (wp as u16, wp as u32 >> 16) {
        (LIST, 2) => if d.manage { CONFIGURE } else { OK },
        (LIST, _) => return 0,
        (id, _) => id,
    };
    match id {
        OK if !d.manage && sel.is_none() => {}
        OK => {
            d.picked = sel;
            unsafe { EndDialog(h, 1) };
        }
        CANCEL => {
            unsafe { EndDialog(h, 0) };
        }
        ADD_USER | ADD_SYSTEM => {
            if let Some(drv) = pick_driver(h) {
                report(h, crate::install::config_dsn(owner(h), if id == ADD_USER { 1 } else { 4 }, Some(drv), Vec::new()));
                fill(h, d);
            }
        }
        REMOVE | CONFIGURE => {
            if let Some((name, drv, sys)) = sel.and_then(|i| d.dsns.get(i)).cloned() {
                if id == REMOVE {
                    let t = w(&alloc::format!("Remove the data source {}?", show(&name)));
                    // MB_YESNO | MB_ICONQUESTION; IDYES
                    if unsafe { MessageBoxW(h, z(&t).as_ptr(), z(&w("ODBC Data Sources")).as_ptr(), 0x24) } != 6 {
                        return 1;
                    }
                }
                let mut a = w("DSN=");
                a.extend_from_slice(&name);
                let req = if id == CONFIGURE { 2 } else { 3 } + if sys { 3 } else { 0 };
                ERRORS.with(|e| e.clear());
                let r = crate::install::config_dsn(owner(h), req, Some(drv), alloc::vec![a]);
                if r == 0 && id == REMOVE {
                    // Its driver is gone or says no: take it out here.
                    let was = mode();
                    set_mode(if sys { SYSTEM } else { USER });
                    crate::profile::drop_dsn(&name);
                    set_mode(was);
                } else {
                    report(h, r);
                }
                fill(h, d);
            }
        }
        _ => return 0,
    }
    1
}

/// The window as a setup DLL gets it: sign-extended in Win64.
fn owner(h: u32) -> usize {
    h as i32 as isize as usize
}

/// Show why a setup DLL's call failed (not when the user cancelled it).
fn report(h: u32, r: i32) {
    if r != 0 {
        return;
    }
    let e = ERRORS.with(|e| e.first().cloned());
    if let Some((code, t)) = e.filter(|e| e.0 != USER_CANCELED && e.0 != REQUEST_FAILED) {
        let t = w(&alloc::format!("{} (error {code}).", show(&t)));
        unsafe { MessageBoxW(h, z(&t).as_ptr(), z(&w("ODBC Data Sources")).as_ptr(), 0x30) };
    }
}

fn pick(hwnd: u32, title: &str, label: &str, items: Vec<W>) -> Option<usize> {
    let mut d = Dlg { manage: false, items, dsns: Vec::new(), picked: None };
    let t = Template::new(title, 4, 220, 140)
        .item(0x82, 0, 0xFFFF, [7, 7, 200, 10], label)
        .list(206, 92)
        .button(OK, 87, 119, "OK")
        .button(CANCEL, 153, 119, "Cancel");
    (run(hwnd, t, &mut d) == 1).then_some(d.picked).flatten()
}

fn pick_driver(hwnd: u32) -> Option<W> {
    let l = drivers();
    pick(hwnd, "Create New Data Source", "Driver for the new data source:", l.clone()).map(|i| l[i].clone())
}

/// W32ODBC's: the user picks a data source. Its name goes to `buf` (33
/// characters); 0 when cancelled.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn Rs2OdbcPickDsn(hwnd: u32, buf: *mut u16) -> i32 {
    let l: Vec<W> = data_sources(BOTH).into_iter().map(|(n, _)| n).collect();
    match pick(hwnd, "Select Data Source", "Data source:", l.clone()) {
        Some(i) => {
            put_w(&l[i], buf, 33);
            1
        }
        None => 0,
    }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SQLManageDataSources(hwnd: u32) -> i32 {
    begin("SQLManageDataSources");
    let mut d = Dlg { manage: true, items: Vec::new(), dsns: Vec::new(), picked: None };
    let t = Template::new("ODBC Data Sources", 7, 290, 150)
        .item(0x82, 0, 0xFFFF, [7, 7, 200, 10], "Data sources:")
        .list(206, 122)
        .button(ADD_USER, 223, 20, "Add &User...")
        .button(ADD_SYSTEM, 223, 38, "Add &System...")
        .button(REMOVE, 223, 56, "&Remove")
        .button(CONFIGURE, 223, 74, "&Configure...")
        .button(OK, 223, 128, "Close");
    (run(hwnd, t, &mut d) >= 0) as i32
}

fn create(hwnd: u32, dsn: Option<W>) -> i32 {
    let Some(drv) = pick_driver(hwnd) else { return fail(USER_CANCELED) };
    let attrs = dsn.filter(|d| !d.is_empty()).map_or(Vec::new(), |d| {
        let mut a = w("DSN=");
        a.extend(d);
        alloc::vec![a]
    });
    crate::install::config_dsn(owner(hwnd), if mode() == SYSTEM { 4 } else { 1 }, Some(drv), attrs)
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SQLCreateDataSource(hwnd: u32, dsn: *const u8) -> i32 {
    begin("SQLCreateDataSource");
    create(hwnd, from_a(dsn))
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SQLCreateDataSourceW(hwnd: u32, dsn: *const u16) -> i32 {
    begin("SQLCreateDataSourceW");
    create(hwnd, from_w(dsn))
}
