//! Property sheets and wizards (PropertySheet, CreatePropertySheetPage):
//! a dialog of pages, each a child dialog made from the page's template,
//! with a tab control and OK, Cancel, Apply (and Help) below, or for a
//! wizard (PSH_WIZARD, PSH_WIZARD97) Back, Next or Finish, Cancel (and
//! Help) under a line.
//!
//! As Windows' own does:
//!
//! - a page is created when it is first shown; its procedure gets
//!   WM_INITDIALOG with a pointer to the sheet's copy of its
//!   PROPSHEETPAGE, and the PSN_ notifications (WM_NOTIFY with a
//!   PSHNOTIFY from the sheet), answering in DWL_MSGRESULT;
//! - the sheet's size is the largest page's (its template's dialog units
//!   in the sheet's font) with room for the tabs or the wizard's header
//!   and buttons;
//! - a modal sheet runs its own message loop with its owner disabled and
//!   returns 1 for OK or Finish (ID_PSRESTARTWINDOWS or ID_PSREBOOTSYSTEM
//!   when a page asked), 0 for Cancel; a modeless one (PSH_MODELESS)
//!   returns its window, and PSM_GETCURRENTPAGEHWND is 0 once it ends;
//! - the PSM_ messages (PSM_SETWIZBUTTONS, PSM_PRESSBUTTON, PSM_SETCURSEL,
//!   PSM_CHANGED...) are the sheet window's.

use alloc::boxed::Box;
use alloc::vec::Vec;

use crate::ctl::*;
use crate::win::*;

unsafe extern "stdcall" {
    #[link_name = "W32USER.CreateDialogIndirectParamA"]
    fn CreateDialogIndirectParamA(hi: usize, t: *const u8, owner: u32, p: usize, lp: usize) -> u32;
    #[link_name = "W32USER.CreateDialogIndirectParamW"]
    fn CreateDialogIndirectParamW(hi: usize, t: *const u8, owner: u32, p: usize, lp: usize) -> u32;
    #[link_name = "W32USER.IsDialogMessageW"]
    fn IsDialogMessageW(h: u32, msg: *mut Msg) -> i32;
    #[link_name = "W32USER.GetMessageW"]
    fn GetMessageW(msg: *mut Msg, h: u32, a: u32, b: u32) -> i32;
    #[link_name = "W32USER.TranslateMessage"]
    fn TranslateMessage(msg: *const Msg) -> i32;
    #[link_name = "W32USER.DispatchMessageW"]
    fn DispatchMessageW(msg: *const Msg) -> usize;
    #[link_name = "W32USER.PostQuitMessage"]
    fn PostQuitMessage(code: i32);
    #[link_name = "W32USER.MapDialogRect"]
    fn MapDialogRect(h: u32, r: *mut Rect) -> i32;
    #[link_name = "W32USER.GetDlgItem"]
    fn GetDlgItem(h: u32, id: i32) -> u32;
    #[link_name = "W32USER.SetForegroundWindow"]
    fn SetForegroundWindow(h: u32) -> i32;
    #[link_name = "W32KERN.FindResourceW"]
    fn FindResourceW(hm: usize, name: usize, ty: *const u16) -> usize;
    #[link_name = "W32KERN.LoadResource"]
    fn LoadResource(hm: usize, r: usize) -> usize;
    #[link_name = "W32KERN.LockResource"]
    fn LockResource(h: usize) -> *const u8;
    #[link_name = "W32KERN.SizeofResource"]
    fn SizeofResource(hm: usize, r: usize) -> u32;
}

unsafe extern "C" {
    #[cfg_attr(target_arch = "x86_64", link_name = "Rs2CctlSheetProc")]
    fn __w32t_Rs2CctlSheetProc();
}

/// A MSG.
type Msg = [usize; at(7, 6)];

// PROPSHEETHEADER's flags.
const PSH_PROPTITLE: u32 = 0x1;
const PSH_PROPSHEETPAGE: u32 = 0x8;
const PSH_WIZARD: u32 = 0x20;
const PSH_USEPSTARTPAGE: u32 = 0x40;
const PSH_NOAPPLYNOW: u32 = 0x80;
const PSH_USECALLBACK: u32 = 0x100;
const PSH_HASHELP: u32 = 0x200;
const PSH_MODELESS: u32 = 0x400;
const PSH_WIZARD97_NEW: u32 = 0x2000;
const PSH_HEADER: u32 = 0x80000;
const PSH_WIZARD97_OLD: u32 = 0x0100_0000;
const PSH_WIZARD_LITE: u32 = 0x0040_0000;

// PROPSHEETPAGE's flags.
const PSP_DLGINDIRECT: u32 = 0x1;
const PSP_USETITLE: u32 = 0x8;
const PSP_HASHELP: u32 = 0x20;
const PSP_USECALLBACK: u32 = 0x80;
const PSP_HIDEHEADER: u32 = 0x800;
const PSP_USEHEADERTITLE: u32 = 0x1000;
const PSP_USEHEADERSUBTITLE: u32 = 0x2000;

const PSCB_INITIALIZED: u32 = 1;
const PSCB_PRECREATE: u32 = 2;
const PSPCB_RELEASE: u32 = 1;
const PSPCB_CREATE: u32 = 2;

const PSN_SETACTIVE: i32 = -200;
const PSN_KILLACTIVE: i32 = -201;
const PSN_APPLY: i32 = -202;
const PSN_RESET: i32 = -203;
const PSN_HELP: i32 = -205;
const PSN_WIZBACK: i32 = -206;
const PSN_WIZNEXT: i32 = -207;
const PSN_WIZFINISH: i32 = -208;
const PSN_QUERYCANCEL: i32 = -209;
const PSNRET_NOERROR: u32 = 0;

const PSM_SETCURSEL: u32 = WM_USER + 101;
const PSM_REMOVEPAGE: u32 = WM_USER + 102;
const PSM_ADDPAGE: u32 = WM_USER + 103;
const PSM_CHANGED: u32 = WM_USER + 104;
const PSM_RESTARTWINDOWS: u32 = WM_USER + 105;
const PSM_REBOOTSYSTEM: u32 = WM_USER + 106;
const PSM_CANCELTOCLOSE: u32 = WM_USER + 107;
const PSM_QUERYSIBLINGS: u32 = WM_USER + 108;
const PSM_UNCHANGED: u32 = WM_USER + 109;
const PSM_APPLY: u32 = WM_USER + 110;
const PSM_SETTITLEA: u32 = WM_USER + 111;
const PSM_SETWIZBUTTONS: u32 = WM_USER + 112;
const PSM_PRESSBUTTON: u32 = WM_USER + 113;
const PSM_SETCURSELID: u32 = WM_USER + 114;
const PSM_SETFINISHTEXTA: u32 = WM_USER + 115;
const PSM_GETTABCONTROL: u32 = WM_USER + 116;
const PSM_ISDIALOGMESSAGE: u32 = WM_USER + 117;
const PSM_GETCURRENTPAGEHWND: u32 = WM_USER + 118;
const PSM_INSERTPAGE: u32 = WM_USER + 119;
const PSM_SETTITLEW: u32 = WM_USER + 120;
const PSM_SETFINISHTEXTW: u32 = WM_USER + 121;
const PSM_SETHEADERTITLEA: u32 = WM_USER + 125;
const PSM_SETHEADERTITLEW: u32 = WM_USER + 126;
const PSM_SETHEADERSUBTITLEA: u32 = WM_USER + 127;
const PSM_SETHEADERSUBTITLEW: u32 = WM_USER + 128;
const PSM_HWNDTOINDEX: u32 = WM_USER + 129;
const PSM_INDEXTOHWND: u32 = WM_USER + 130;
const PSM_PAGETOINDEX: u32 = WM_USER + 131;
const PSM_INDEXTOPAGE: u32 = WM_USER + 132;
const PSM_IDTOINDEX: u32 = WM_USER + 133;
const PSM_INDEXTOID: u32 = WM_USER + 134;
const PSM_GETRESULT: u32 = WM_USER + 135;
const PSM_RECALCPAGESIZES: u32 = WM_USER + 136;

const PSWIZB_BACK: u32 = 1;
const PSWIZB_NEXT: u32 = 2;
const PSWIZB_FINISH: u32 = 4;
const PSWIZB_DISABLEDFINISH: u32 = 8;

const PSBTN_BACK: u32 = 0;
const PSBTN_NEXT: u32 = 1;
const PSBTN_FINISH: u32 = 2;
const PSBTN_OK: u32 = 3;
const PSBTN_APPLYNOW: u32 = 4;
const PSBTN_CANCEL: u32 = 5;
const PSBTN_HELP: u32 = 6;

const ID_PSRESTARTWINDOWS: i32 = 2;

// The sheet's controls (Windows' IDs).
const IDOK: u32 = 1;
const IDCANCEL: u32 = 2;
const IDHELP: u32 = 9;
const IDD_APPLY: u32 = 0x3021;
const IDD_BACK: u32 = 0x3023;
const IDD_NEXT: u32 = 0x3024;
const IDD_FINISH: u32 = 0x3025;
const IDD_TAB: u32 = 0x3020;
const IDD_LINE: u32 = 0x3026;
const IDD_HEADERLINE: u32 = 0x3027;

const WM_INITDIALOG: u32 = 0x110;
const WM_CLOSE: u32 = 0x10;
const WM_CTLCOLORSTATIC: u32 = 0x138;
const WM_HELP: u32 = 0x53;
const BM_SETSTYLE: u32 = 0xf4;
const DM_SETDEFID: u32 = WM_USER + 1;

const WS_CHILD: u32 = 0x4000_0000;
const WS_VISIBLE: u32 = 0x1000_0000;
const WS_POPUP: u32 = 0x8000_0000;
const WS_CAPTION: u32 = 0x00c0_0000;
const WS_SYSMENU: u32 = 0x0008_0000;
const WS_THICKFRAME: u32 = 0x0004_0000;
const WS_DISABLED: u32 = 0x0800_0000;
const WS_TABSTOP: u32 = 0x0001_0000;
const WS_GROUP: u32 = 0x0002_0000;
const WS_CLIPSIBLINGS: u32 = 0x0400_0000;
const WS_EX_CONTROLPARENT: u32 = 0x10000;
const WS_EX_DLGMODALFRAME: u32 = 0x1;
const DS_MODALFRAME: u32 = 0x80;
const DS_SETFONT: u32 = 0x40;
const DS_3DLOOK: u32 = 0x4;
const DS_CONTROL: u32 = 0x400;
const DS_CONTEXTHELP: u32 = 0x2000;
const BS_PUSHBUTTON: u32 = 0;
const BS_DEFPUSHBUTTON: u32 = 1;
const SS_ETCHEDHORZ: u32 = 0x10;

const SW_HIDE: i32 = 0;
const SW_SHOW: i32 = 5;
const SWP_NOZORDER: u32 = 0x4;
const SWP_NOACTIVATE: u32 = 0x10;

const TCIF_TEXT: u32 = 1;
const TCM_INSERTITEMW: u32 = 0x133e;
const TCM_DELETEITEM: u32 = 0x1308;
const TCM_GETCURSEL: u32 = 0x130b;
const TCM_SETCURSEL: u32 = 0x130c;
const TCM_ADJUSTRECT: u32 = 0x1328;
const TCN_SELCHANGE: i32 = -551;
const TCN_SELCHANGING: i32 = -552;

/// An HPROPSHEETPAGE: the sheet's copy of a PROPSHEETPAGE (all its
/// dwSize bytes, which an application may extend with its own data).
pub struct Page {
    data: Vec<u32>,
    wide: bool,
}

impl Page {
    fn ptr(&self) -> usize {
        self.data.as_ptr() as usize
    }
    fn get(&self, o: usize) -> u32 {
        self.data.get(o / 4).copied().unwrap_or(0)
    }
    /// A pointer-sized field.
    fn getw(&self, o: usize) -> usize {
        if o + W <= self.data.len() * 4 { rdw(self.ptr(), o) } else { 0 }
    }
    fn flags(&self) -> u32 {
        self.get(4)
    }
    fn hinst(&self) -> usize {
        self.getw(8)
    }
    fn template(&self) -> usize {
        self.getw(at(12, 16))
    }
    /// The template's resource ID (0 for a named or in-memory one), as
    /// PSN_WIZNEXT's answer names a page.
    fn id(&self) -> u32 {
        let t = self.template();
        if self.flags() & PSP_DLGINDIRECT == 0 && t < 0x10000 { t as u32 } else { 0 }
    }
}

/// The least a PROPSHEETPAGE can be: up to lParam.
const PAGE_MIN: usize = at(32, 56);

/// A new HPROPSHEETPAGE from a PROPSHEETPAGE; PSPCB_ADDREF is not sent
/// (Windows 2000 sends it to version 5 pages only).
fn new_page(p: usize, wide: bool) -> usize {
    if p == 0 {
        return 0;
    }
    let size = (rd32(p, 0) as usize).clamp(PAGE_MIN, 4096);
    let mut data = alloc::vec![0u32; size.div_ceil(8).max(at(6, 11)) * 2];
    unsafe { core::ptr::copy_nonoverlapping(p as *const u8, data.as_mut_ptr() as *mut u8, size) };
    Box::into_raw(Box::new(Page { data, wide })) as usize
}

fn page_ref(hp: usize) -> Option<&'static mut Page> {
    (hp != 0).then(|| unsafe { &mut *(hp as *mut Page) })
}

fn page_callback(hp: usize, msg: u32) -> u32 {
    let Some(p) = page_ref(hp) else { return 0 };
    if p.flags() & PSP_USECALLBACK == 0 || p.getw(at(32, 56)) == 0 {
        return 1;
    }
    let f: extern "stdcall" fn(usize, u32, usize) -> u32 = unsafe { core::mem::transmute(p.getw(at(32, 56))) };
    f(0, msg, p.ptr())
}

fn free_page(hp: usize) {
    if hp == 0 {
        return;
    }
    page_callback(hp, PSPCB_RELEASE);
    drop(unsafe { Box::from_raw(hp as *mut Page) });
}

/// CreatePropertySheetPageA(LPCPROPSHEETPAGEA).
#[unsafe(no_mangle)]
pub extern "stdcall" fn CreatePropertySheetPageA(p: usize) -> usize {
    new_page(p, false)
}

/// CreatePropertySheetPageW(LPCPROPSHEETPAGEW).
#[unsafe(no_mangle)]
pub extern "stdcall" fn CreatePropertySheetPageW(p: usize) -> usize {
    new_page(p, true)
}

/// DestroyPropertySheetPage(HPROPSHEETPAGE): for a page not given to a
/// sheet (a sheet frees its own).
#[unsafe(no_mangle)]
pub extern "stdcall" fn DestroyPropertySheetPage(hp: usize) -> i32 {
    free_page(hp);
    1
}

/// A page of a sheet: its HPROPSHEETPAGE and its window (0 until shown).
struct Slot {
    hp: usize,
    hwnd: u32,
}

struct Sheet {
    hwnd: u32,
    flags: u32,
    hinst: usize,
    parent: u32,
    caption: Vec<u16>,
    pages: Vec<Slot>,
    cur: Option<usize>,
    tab: u32,
    /// Where pages go (sheet client coordinates), and the header's height
    /// for a Wizard 97 interior page.
    area: Rect,
    header: i32,
    ended: bool,
    result: i32,
    restart: i32,
    font: u32,
    wiz_buttons: u32,
    header_title: Vec<u16>,
    header_sub: Vec<u16>,
    /// The caller's PROPSHEETHEADER, read until the sheet is made.
    psh: usize,
    wide: bool,
    start: usize,
}

fn sheet(h: u32) -> Option<&'static mut Sheet> {
    let p = unsafe { GetPropW(h, PROP.as_ptr()) } as *mut Sheet;
    (!p.is_null()).then(|| unsafe { &mut *p })
}

/// "Rs2Sheet": the window property holding a sheet's state.
const PROP: [u16; 9] = [82, 115, 50, 83, 104, 101, 101, 116, 0];

impl Sheet {
    fn wizard(&self) -> bool {
        self.flags & (PSH_WIZARD | PSH_WIZARD97_NEW | PSH_WIZARD97_OLD | PSH_WIZARD_LITE) != 0
    }
    fn wizard97(&self) -> bool {
        self.flags & (PSH_WIZARD97_NEW | PSH_WIZARD97_OLD) != 0
    }
    fn item(&self, id: u32) -> u32 {
        unsafe { GetDlgItem(self.hwnd, id as i32) }
    }
    fn page(&self, i: usize) -> Option<&'static mut Page> {
        page_ref(self.pages.get(i)?.hp)
    }
    fn cur_hwnd(&self) -> u32 {
        self.cur.and_then(|i| self.pages.get(i)).map_or(0, |s| s.hwnd)
    }
    /// A PSN_ notification to a page (its window made if need be is not
    /// done here: pages not yet shown are not told).
    fn notify(&self, i: usize, code: i32, lp: usize) -> usize {
        let Some(s) = self.pages.get(i) else { return 0 };
        if s.hwnd == 0 {
            return 0;
        }
        let n = Fields::new().w(crate::handle(self.hwnd)).w(0).d(code as u32).w(lp);
        unsafe { SendMessageW(s.hwnd, WM_NOTIFY, 0, n.ptr()) }
    }
    fn index_of_id(&self, id: usize) -> Option<usize> {
        (0..self.pages.len()).find(|&i| self.page(i).is_some_and(|p| p.id() == id as u32 || (p.template() == id as usize && id != 0)))
    }
}

/// A string argument that may be a resource ID of `hinst`.
fn res_text(hinst: usize, p: usize, wide: bool) -> Vec<u16> {
    if p == 0 {
        return Vec::new();
    }
    if p < 0x10000 {
        let mut b = [0u16; 256];
        let n = unsafe { LoadStringW(hinst, p as u32, b.as_mut_ptr(), 256) };
        return b[..n.max(0) as usize].to_vec();
    }
    text_arg(p, wide).unwrap_or_default()
}

/// The page's dialog template (a copy), or None.
fn template_of(p: &Page) -> Option<Vec<u8>> {
    let t = p.template();
    let (ptr, len) = if p.flags() & PSP_DLGINDIRECT != 0 {
        (t as *const u8, 0x10000usize)
    } else {
        let name: Vec<u16>;
        let np = if t < 0x10000 {
            t as *const u16
        } else {
            name = text_arg(t, p.wide)?.into_iter().chain(core::iter::once(0)).collect();
            name.as_ptr()
        };
        let r = unsafe { FindResourceW(p.hinst(), (np as u32) as usize, 5 as *const u16) };
        if r == 0 {
            return None;
        }
        let len = unsafe { SizeofResource(p.hinst(), r) } as usize;
        let ptr = unsafe { LockResource(LoadResource(p.hinst(), r)) };
        if ptr.is_null() {
            return None;
        }
        (ptr, len)
    };
    if ptr.is_null() {
        return None;
    }
    // An in-memory template's length is unknown: take what its parse
    // needs (the header, and the items as the dialog manager reads them,
    // all within the caller's memory).
    let len = if p.flags() & PSP_DLGINDIRECT != 0 { template_len(ptr) } else { len };
    Some(unsafe { core::slice::from_raw_parts(ptr, len) }.to_vec())
}

/// How many bytes an in-memory dialog template takes.
fn template_len(p: *const u8) -> usize {
    let w = |o: usize| unsafe { (p.add(o) as *const u16).read_unaligned() };
    let ex = w(2) == 0xffff;
    let n = if ex { w(16) } else { w(8) } as usize;
    let mut o = if ex { 26 } else { 18 };
    let sz = |o: &mut usize| {
        // A name: 0, 0xFFFF + ordinal, or a string.
        if w(*o) == 0xffff {
            *o += 4;
        } else {
            while w(*o) != 0 {
                *o += 2;
            }
            *o += 2;
        }
    };
    sz(&mut o); // menu
    sz(&mut o); // class
    while w(o) != 0 {
        o += 2;
    }
    o += 2; // title
    let style = unsafe { (p.add(if ex { 12 } else { 0 }) as *const u32).read_unaligned() };
    if style & DS_SETFONT != 0 {
        o += if ex { 6 } else { 2 };
        while w(o) != 0 {
            o += 2;
        }
        o += 2;
    }
    for _ in 0..n {
        o = (o + 3) & !3;
        o += if ex { 24 } else { 18 };
        sz(&mut o);
        sz(&mut o);
        let extra = w(o) as usize;
        o += 2 + extra;
    }
    o
}

/// A template's style offset, size (dialog units) and caption.
fn template_info(t: &[u8]) -> Option<(usize, (i32, i32), Vec<u16>)> {
    if t.len() < 18 {
        return None;
    }
    let w = |o: usize| t.get(o..o + 2).map_or(0, |b| u16::from_le_bytes([b[0], b[1]]));
    let ex = w(2) == 0xffff;
    let style_at = if ex { 12 } else { 0 };
    let (cx, cy) = if ex { (w(22) as i16, w(24) as i16) } else { (w(14) as i16, w(16) as i16) };
    let mut o = if ex { 26 } else { 18 };
    for _ in 0..2 {
        if w(o) == 0xffff {
            o += 4;
        } else {
            while o < t.len() && w(o) != 0 {
                o += 2;
            }
            o += 2;
        }
    }
    let mut cap = Vec::new();
    while o + 1 < t.len() && w(o) != 0 {
        cap.push(w(o));
        o += 2;
    }
    Some((style_at, (cx as i32, cy as i32), cap))
}

/// The page's tab text: PSP_USETITLE's, else its template's caption.
fn page_title(p: &Page) -> Vec<u16> {
    if p.flags() & PSP_USETITLE != 0 {
        return res_text(p.hinst(), p.getw(at(20, 32)), p.wide);
    }
    template_of(p).and_then(|t| template_info(&t)).map(|i| i.2).unwrap_or_default()
}

/// A page's size in pixels: its template's dialog units in the page's
/// own font (a page in a bigger font than the sheet's is as big as its
/// dialog will be, not clipped).
fn page_size(sh: &Sheet, p: &Page) -> (i32, i32) {
    let t = template_of(p);
    let (cx, cy) = t.as_deref().and_then(template_info).map_or((212, 188), |i| i.1);
    if let Some((pt, face)) = t.as_deref().and_then(template_font) {
        let h = measure_dialog(sh, pt, &face);
        if h != 0 {
            let r = dlu(h, cx, cy);
            unsafe { DestroyWindow(h) };
            return r;
        }
    }
    dlu(sh.hwnd, cx, cy)
}

/// A template's font (DS_SETFONT): its point size and face.
fn template_font(t: &[u8]) -> Option<(u16, Vec<u16>)> {
    let w = |o: usize| t.get(o..o + 2).map_or(0, |b| u16::from_le_bytes([b[0], b[1]]));
    let ex = w(2) == 0xffff;
    let style = u32::from(w(if ex { 12 } else { 0 })) | (u32::from(w(if ex { 14 } else { 2 })) << 16);
    if style & DS_SETFONT == 0 {
        return None;
    }
    let mut o = if ex { 26 } else { 18 };
    for _ in 0..2 {
        if w(o) == 0xffff {
            o += 4;
        } else {
            while o < t.len() && w(o) != 0 {
                o += 2;
            }
            o += 2;
        }
    }
    while o + 1 < t.len() && w(o) != 0 {
        o += 2;
    }
    o += 2;
    let pt = w(o);
    o += if ex { 6 } else { 2 };
    let mut face = Vec::new();
    while o + 1 < t.len() && w(o) != 0 {
        face.push(w(o));
        o += 2;
    }
    Some((pt, face))
}

/// A hidden dialog in a font, to measure dialog units with.
fn measure_dialog(sh: &Sheet, pt: u16, face: &[u16]) -> u32 {
    let mut b: Vec<u16> = Vec::new();
    let style = WS_POPUP | DS_SETFONT;
    b.extend_from_slice(&[style as u16, (style >> 16) as u16, 0, 0]);
    b.extend_from_slice(&[0, 0, 0, 10, 10, 0, 0, 0, pt]);
    b.extend_from_slice(face);
    b.push(0);
    let mut al = alloc::vec![0u32; b.len().div_ceil(2) + 1];
    unsafe { core::ptr::copy_nonoverlapping(b.as_ptr(), al.as_mut_ptr() as *mut u16, b.len()) };
    unsafe { CreateDialogIndirectParamW(sh.hinst, al.as_ptr() as *const u8, sh.hwnd, 0, 0) }
}

fn dlu(h: u32, x: i32, y: i32) -> (i32, i32) {
    let mut r = Rect::new(0, 0, x, y);
    unsafe { MapDialogRect(h, &mut r) };
    (r.r, r.b)
}

/// Make page `i`'s window (once).
fn create_page(sh: &mut Sheet, i: usize) -> u32 {
    if let Some(s) = sh.pages.get(i)
        && s.hwnd != 0
    {
        return s.hwnd;
    }
    let Some(p) = sh.page(i) else { return 0 };
    if page_callback(sh.pages[i].hp, PSPCB_CREATE) == 0 {
        return 0;
    }
    let Some(mut t) = template_of(p) else { return 0 };
    let Some((at, _, _)) = template_info(&t) else { return 0 };
    let rd = |t: &[u8], o: usize| u32::from_le_bytes([t[o], t[o + 1], t[o + 2], t[o + 3]]);
    let mut style = rd(&t, at);
    style &= !(WS_POPUP | WS_CAPTION | WS_SYSMENU | WS_THICKFRAME | DS_MODALFRAME | WS_VISIBLE | WS_DISABLED | DS_CONTEXTHELP);
    style |= WS_CHILD | DS_CONTROL | DS_3DLOOK;
    t[at..at + 4].copy_from_slice(&style.to_le_bytes());
    let ex_at = if at == 12 { 8 } else { 4 };
    let ex = rd(&t, ex_at) | WS_EX_CONTROLPARENT;
    t[ex_at..ex_at + 4].copy_from_slice(&ex.to_le_bytes());
    // The template must be DWORD aligned.
    let mut al = alloc::vec![0u32; t.len().div_ceil(4)];
    unsafe { core::ptr::copy_nonoverlapping(t.as_ptr(), al.as_mut_ptr() as *mut u8, t.len()) };
    let tp = al.as_ptr() as *const u8;
    let proc_ = p.getw(crate::at(24, 40));
    let h = unsafe {
        if p.wide {
            CreateDialogIndirectParamW(p.hinst(), tp, sh.hwnd, proc_, p.ptr())
        } else {
            CreateDialogIndirectParamA(p.hinst(), tp, sh.hwnd, proc_, p.ptr())
        }
    };
    if h == 0 {
        return 0;
    }
    // The sheet may have ended in the page's WM_INITDIALOG.
    if let Some(s) = sh.pages.get_mut(i) {
        s.hwnd = h;
    }
    h
}

/// Put page `i` in its place (a Wizard 97 page with a header below it),
/// above the tab control and as large as that is now: a program that
/// resizes it activates each page to have the pages follow (Oracle's
/// ODBC setup, whose sheet is a part of its dialog).
fn place_page(sh: &Sheet, i: usize) {
    let Some(s) = sh.pages.get(i) else { return };
    let mut r = sh.area;
    if sh.tab != 0 {
        unsafe {
            GetWindowRect(sh.tab, &mut r);
            MapWindowPoints(0, sh.hwnd, &mut r as *mut Rect as *mut _, 2);
            SendMessageW(sh.tab, TCM_ADJUSTRECT, 0, &mut r as *mut Rect as usize);
        }
    }
    if sh.wizard97() && sh.flags & PSH_HEADER != 0 && sh.page(i).is_some_and(|p| p.flags() & PSP_HIDEHEADER == 0) {
        r.t += sh.header;
    }
    if sh.wizard97() && sh.page(i).is_some_and(|p| p.flags() & PSP_HIDEHEADER != 0) {
        r = Rect::new(0, 0, sh.area.r + sh.area.l, sh.area.b);
    }
    unsafe { SetWindowPos(s.hwnd, 0, r.l, r.t, r.w(), r.h(), SWP_NOACTIVATE) };
}

/// Show page `i` (PSN_SETACTIVE first; a wizard page that answers -1 is
/// skipped in direction `dir`, one that answers an ID sends us there).
fn activate(sh: &mut Sheet, mut i: usize, dir: i32) -> bool {
    let mut tries = sh.pages.len() + 1;
    loop {
        if i >= sh.pages.len() || tries == 0 {
            return false;
        }
        tries -= 1;
        let h = create_page(sh, i);
        if h == 0 || sh.ended {
            return false;
        }
        if sh.wizard() {
            // Windows enables Back and Next before PSN_SETACTIVE, which
            // the page then sets as it wants.
            set_wiz_buttons(sh, (PSWIZB_BACK | PSWIZB_NEXT) as usize);
        }
        let r = sh.notify(i, PSN_SETACTIVE, 0);
        if r == 0 {
            break;
        }
        if !sh.wizard() {
            return false;
        }
        if r == u32::MAX as usize {
            let n = i as i32 + if dir < 0 { -1 } else { 1 };
            if n < 0 {
                return false;
            }
            i = n as usize;
            continue;
        }
        match sh.index_of_id(r) {
            Some(j) if j != i => i = j,
            _ => break,
        }
    }
    let old = sh.cur_hwnd();
    sh.cur = Some(i);
    let h = sh.pages[i].hwnd;
    place_page(sh, i);
    unsafe {
        ShowWindow(h, SW_SHOW);
        if old != 0 && old != h {
            ShowWindow(old, SW_HIDE);
        }
    }
    if sh.tab != 0 {
        unsafe { SendMessageW(sh.tab, TCM_SETCURSEL, (i as u32) as usize, 0) };
    }
    if sh.wizard97() {
        let p = sh.page(i);
        sh.header_title = p.filter(|p| p.flags() & PSP_USEHEADERTITLE != 0).map(|p| res_text(p.hinst(), p.getw(at(40, 72)), p.wide)).unwrap_or_default();
        sh.header_sub = sh.page(i).filter(|p| p.flags() & PSP_USEHEADERSUBTITLE != 0).map(|p| res_text(p.hinst(), p.getw(at(44, 80)), p.wide)).unwrap_or_default();
        unsafe { InvalidateRect(sh.hwnd, core::ptr::null(), 1) };
    }
    let help = sh.page(i).is_some_and(|p| p.flags() & PSP_HASHELP != 0);
    let hb = sh.item(IDHELP);
    if hb != 0 {
        unsafe { EnableWindow(hb, help as i32) };
    }
    // The first control of the page takes the focus, as in a dialog.
    let first = unsafe { GetWindow(h, 5) }; // GW_CHILD
    if first != 0 && unsafe { GetFocus() } == 0 {
        unsafe { SetFocus(first) };
    }
    true
}

fn set_wiz_buttons(sh: &mut Sheet, f: usize) {
    sh.wiz_buttons = f as u32;
    let back = sh.item(IDD_BACK);
    let next = sh.item(IDD_NEXT);
    let fin = sh.item(IDD_FINISH);
    let finish_kind = f & ((PSWIZB_FINISH | PSWIZB_DISABLEDFINISH)) as usize != 0;
    let has_finish = sh.flags & 0x10 != 0; // PSH_WIZARDHASFINISH
    unsafe {
        EnableWindow(back, (f & PSWIZB_BACK as usize != 0) as i32);
        if finish_kind && !has_finish {
            ShowWindow(next, SW_HIDE);
            ShowWindow(fin, SW_SHOW);
        } else {
            ShowWindow(next, SW_SHOW);
            EnableWindow(next, (f & PSWIZB_NEXT as usize != 0) as i32);
            ShowWindow(fin, if has_finish { SW_SHOW } else { SW_HIDE });
        }
        EnableWindow(fin, (f & PSWIZB_FINISH as usize != 0 || (has_finish && f & PSWIZB_DISABLEDFINISH as usize == 0)) as i32);
    }
    let def = if finish_kind && !has_finish { IDD_FINISH } else if f & PSWIZB_NEXT as usize != 0 { IDD_NEXT } else { IDD_FINISH };
    set_default(sh, def);
}

fn set_default(sh: &Sheet, id: u32) {
    for b in [IDOK, IDD_NEXT, IDD_FINISH, IDD_BACK, IDCANCEL] {
        let h = sh.item(b);
        if h != 0 {
            unsafe { SendMessageW(h, BM_SETSTYLE, if b == id { BS_DEFPUSHBUTTON as usize } else { BS_PUSHBUTTON as usize }, 1) };
        }
    }
    unsafe { SendMessageW(sh.hwnd, DM_SETDEFID, id as usize, 0) };
}

fn end(sh: &mut Sheet, result: i32) {
    sh.ended = true;
    sh.result = result;
    if let Some(i) = sh.cur {
        let h = sh.pages[i].hwnd;
        if h != 0 {
            unsafe { ShowWindow(h, SW_HIDE) };
        }
    }
    sh.cur = None;
}

/// A button of the sheet was pressed (or PSM_PRESSBUTTON).
fn press(sh: &mut Sheet, id: usize) {
    let Some(i) = sh.cur else { return };
    match id as u32 {
        IDD_BACK | IDD_NEXT => {
            // Not refused when the button is disabled: a wizard's "please
            // wait" page greys Back and Next and goes on with
            // PSM_PRESSBUTTON when its work is done (Internet Explorer
            // 5's setup). A click cannot reach a disabled button.
            let back = id == IDD_BACK as usize;
            let r = sh.notify(i, if back { PSN_WIZBACK } else { PSN_WIZNEXT }, 0);
            if r == u32::MAX as usize {
                return;
            }
            let target = if r != 0 {
                sh.index_of_id(r)
            } else if back {
                i.checked_sub(1)
            } else {
                Some(i + 1).filter(|&n| n < sh.pages.len())
            };
            if let Some(t) = target {
                activate(sh, t, if back { -1 } else { 1 });
            }
        }
        IDD_FINISH => {
            if sh.notify(i, PSN_WIZFINISH, 0) != 0 {
                return;
            }
            let r = if sh.restart != 0 { sh.restart } else { 1 };
            end(sh, r);
        }
        IDOK | IDD_APPLY => {
            if sh.notify(i, PSN_KILLACTIVE, 0) != 0 {
                return;
            }
            for j in 0..sh.pages.len() {
                let r = sh.notify(j, PSN_APPLY, ((id == IDOK as usize) as u32) as usize);
                if r != PSNRET_NOERROR as usize {
                    if r == 1 {
                        // PSNRET_INVALID: that page comes forward.
                        activate(sh, j, 1);
                    }
                    return;
                }
            }
            let ab = sh.item(IDD_APPLY);
            if ab != 0 {
                unsafe { EnableWindow(ab, 0) };
            }
            if id == IDOK as usize {
                let r = if sh.restart != 0 { sh.restart } else { 1 };
                end(sh, r);
            }
        }
        IDCANCEL => {
            if sh.notify(i, PSN_QUERYCANCEL, 0) != 0 {
                return;
            }
            for j in 0..sh.pages.len() {
                sh.notify(j, PSN_RESET, 0);
            }
            end(sh, 0);
        }
        IDHELP => {
            sh.notify(i, PSN_HELP, 0);
        }
        _ => {}
    }
}

fn add_tab(sh: &Sheet, i: usize, hp: usize) {
    if sh.tab == 0 {
        return;
    }
    let title: Vec<u16> = page_ref(hp).map(|p| page_title(p)).unwrap_or_default().into_iter().chain(core::iter::once(0)).collect();
    let item = Fields::new().d(TCIF_TEXT).d(0).d(0).w(title.as_ptr() as usize).d(0).d(u32::MAX).w(0);
    unsafe { SendMessageW(sh.tab, TCM_INSERTITEMW, (i as u32) as usize, item.ptr()) };
}

fn remove(sh: &mut Sheet, i: usize) {
    if i >= sh.pages.len() {
        return;
    }
    let was_cur = sh.cur == Some(i);
    let s = sh.pages.remove(i);
    if s.hwnd != 0 {
        unsafe { DestroyWindow(s.hwnd) };
    }
    free_page(s.hp);
    if sh.tab != 0 {
        unsafe { SendMessageW(sh.tab, TCM_DELETEITEM, (i as u32) as usize, 0) };
    }
    if let Some(c) = sh.cur {
        if was_cur {
            sh.cur = None;
            if !sh.pages.is_empty() {
                activate(sh, i.min(sh.pages.len() - 1), 1);
            }
        } else if c > i {
            sh.cur = Some(c - 1);
        }
    }
}

fn page_index(sh: &Sheet, idx: usize, hp: usize) -> Option<usize> {
    if hp != 0 {
        sh.pages.iter().position(|s| s.hp == hp)
    } else {
        Some(idx as usize).filter(|&i| i < sh.pages.len())
    }
}

fn button(sh: &Sheet, id: u32, text: &str, x: i32, y: i32, w: i32, h: i32, visible: bool) -> u32 {
    // A tabbed sheet's are in its template.
    let b = unsafe { GetDlgItem(sh.hwnd, id as i32) };
    if b != 0 {
        unsafe { SetWindowPos(b, 0, x, y, w, h, SWP_NOZORDER | SWP_NOACTIVATE) };
        return b;
    }
    let class = wz("Button");
    let t = wz(text);
    let style = WS_CHILD | WS_TABSTOP | if visible { WS_VISIBLE } else { 0 } | if id == IDD_BACK || id == IDOK { WS_GROUP } else { 0 };
    let b = unsafe { CreateWindowExW(0, class.as_ptr(), t.as_ptr(), style, x, y, w, h, sh.hwnd, id, sh.hinst, 0) };
    unsafe { SendMessageW(b, WM_SETFONT, sh.font as usize, 0) };
    b
}

/// A button of the template that this sheet does without.
fn take_away(sh: &Sheet, id: u32) {
    let b = unsafe { GetDlgItem(sh.hwnd, id as i32) };
    unsafe {
        ShowWindow(b, 0);
        EnableWindow(b, 0);
    }
}

/// Lay the sheet out around its largest page and make its controls.
fn layout(sh: &mut Sheet) {
    let (mut pw, mut ph) = (0, 0);
    for i in 0..sh.pages.len() {
        if let Some(p) = sh.page(i) {
            let (w, h) = page_size(sh, p);
            pw = pw.max(w);
            ph = ph.max(h);
        }
    }
    if pw == 0 {
        (pw, ph) = dlu(sh.hwnd, 212, 188);
    }
    let (m, _) = dlu(sh.hwnd, 7, 7);
    let my = dlu(sh.hwnd, 7, 7).1;
    let (bw, bh) = dlu(sh.hwnd, 50, 14);
    let gap = dlu(sh.hwnd, 4, 4).0;
    let (cw, ch);
    if sh.wizard() {
        let header = if sh.wizard97() && sh.flags & PSH_HEADER != 0 { dlu(sh.hwnd, 0, 37).1 } else { 0 };
        sh.header = header;
        let top = if sh.wizard97() { 0 } else { my };
        let left = if sh.wizard97() { 0 } else { m };
        // The pages' area, the header's included: a page under the header
        // starts below it (place_page), one without covers it.
        sh.area = Rect::new(left, top, left + pw, top + header + ph);
        cw = pw + 2 * left;
        let line_y = top + header + ph + my;
        ch = line_y + 2 + my + bh + my;
        // The line above the buttons.
        let st = wz("Static");
        let e = wz("");
        let line = unsafe { CreateWindowExW(0, st.as_ptr(), e.as_ptr(), WS_CHILD | WS_VISIBLE | SS_ETCHEDHORZ, if sh.wizard97() { 0 } else { m }, line_y, if sh.wizard97() { cw } else { cw - 2 * m }, 2, sh.hwnd, IDD_LINE, sh.hinst, 0) };
        let _ = line;
        if header != 0 {
            unsafe { CreateWindowExW(0, st.as_ptr(), e.as_ptr(), WS_CHILD | WS_VISIBLE | SS_ETCHEDHORZ, 0, header - 2, cw, 2, sh.hwnd, IDD_HEADERLINE, sh.hinst, 0) };
        }
        let by = line_y + 2 + my;
        let help = sh.flags & PSH_HASHELP != 0;
        let mut x = cw - m - bw;
        if help {
            button(sh, IDHELP, "&Help", x, by, bw, bh, true);
            x -= bw + gap;
        }
        button(sh, IDCANCEL, "Cancel", x, by, bw, bh, true);
        x -= bw + m;
        let has_finish = sh.flags & 0x10 != 0;
        if has_finish {
            button(sh, IDD_FINISH, "Finish", x, by, bw, bh, true);
            x -= bw + gap;
            button(sh, IDD_NEXT, "&Next >", x, by, bw, bh, true);
        } else {
            button(sh, IDD_NEXT, "&Next >", x, by, bw, bh, true);
            button(sh, IDD_FINISH, "Finish", x, by, bw, bh, false);
        }
        x -= bw;
        button(sh, IDD_BACK, "< &Back", x, by, bw, bh, true);
    } else {
        // Windows' property sheets have narrower margins than its wizards.
        let (m, my) = dlu(sh.hwnd, 4, 4);
        // (The template's, and perhaps made smaller by MFC, which does so
        // before it lets this run.)
        sh.tab = unsafe { GetDlgItem(sh.hwnd, IDD_TAB as i32) };
        unsafe { SetWindowPos(sh.tab, 0, m, my, pw + 8, ph + 30, SWP_NOZORDER | SWP_NOACTIVATE) };
        for i in 0..sh.pages.len() {
            add_tab(sh, i, sh.pages[i].hp);
        }
        // The tab control's size for a page area of pw x ph.
        let mut r = Rect::new(0, 0, pw, ph);
        unsafe { SendMessageW(sh.tab, TCM_ADJUSTRECT, 1, &mut r as *mut Rect as usize) };
        let (tw, th) = (r.w(), r.h());
        unsafe { SetWindowPos(sh.tab, 0, m, my, tw, th, SWP_NOZORDER | SWP_NOACTIVATE) };
        let mut a = Rect::new(m, my, m + tw, my + th);
        unsafe { SendMessageW(sh.tab, TCM_ADJUSTRECT, 0, &mut a as *mut Rect as usize) };
        sh.area = a;
        cw = tw + 2 * m;
        let by = my + th + my;
        ch = by + bh + my;
        let mut x = cw - m - bw;
        if sh.flags & PSH_HASHELP != 0 {
            button(sh, IDHELP, "&Help", x, by, bw, bh, true);
            x -= bw + gap;
        } else {
            take_away(sh, IDHELP);
        }
        if sh.flags & PSH_NOAPPLYNOW == 0 {
            let a = button(sh, IDD_APPLY, "&Apply", x, by, bw, bh, true);
            unsafe { EnableWindow(a, 0) };
            x -= bw + gap;
        } else {
            take_away(sh, IDD_APPLY);
        }
        button(sh, IDCANCEL, "Cancel", x, by, bw, bh, true);
        x -= bw + gap;
        button(sh, IDOK, "OK", x, by, bw, bh, true);
        set_default(sh, IDOK);
    }
    // The window's size for that client area.
    let mut wr = Rect::default();
    let cr = client(sh.hwnd);
    unsafe { GetWindowRect(sh.hwnd, &mut wr) };
    let (fw, fh) = (wr.w() - cr.w() + cw, wr.h() - cr.h() + ch);
    // Centred on the owner (or the screen).
    let mut pr = Rect::default();
    if sh.parent == 0 || unsafe { GetWindowRect(sh.parent, &mut pr) } == 0 {
        pr = Rect::new(0, 0, unsafe { GetSystemMetrics(0) }, unsafe { GetSystemMetrics(1) });
    }
    let x = (pr.l + (pr.w() - fw) / 2).max(0);
    let y = (pr.t + (pr.h() - fh) / 2).max(0);
    unsafe { SetWindowPos(sh.hwnd, 0, x, y, fw, fh, SWP_NOZORDER | SWP_NOACTIVATE) };
}

fn set_title(sh: &Sheet, flags: usize, p: usize, wide: bool) {
    let mut t = res_text(sh.hinst, p, wide);
    // A wizard's caption is as given (Outlook 2000's startup wizard sets
    // PSH_PROPTITLE); only a property sheet's is "Properties for ...".
    if flags & PSH_PROPTITLE as usize != 0 && !sh.wizard() {
        let mut v = wz("Properties for ");
        v.pop();
        v.extend_from_slice(&t);
        t = v;
    }
    t.push(0);
    unsafe { SetWindowTextW(sh.hwnd, t.as_ptr()) };
}

fn result(h: u32, v: usize) -> u32 {
    unsafe { SetWindowLongPtrW(h, 0, v) }; // DWL_MSGRESULT
    1
}

/// Paint a Wizard 97 page's header: its title and subtitle on white.
fn paint_header(sh: &Sheet) {
    let mut ps: PaintStruct = Default::default();
    let hdc = unsafe { BeginPaint(sh.hwnd, &mut ps) };
    let interior = sh.cur.and_then(|i| sh.page(i)).is_some_and(|p| p.flags() & PSP_HIDEHEADER == 0);
    if interior && sh.header > 0 {
        let c = client(sh.hwnd);
        let r = Rect::new(0, 0, c.r, sh.header - 2);
        fill_rgb(hdc, &r, 0xffffff);
        let (m, my) = dlu(sh.hwnd, 22, 8);
        let old = unsafe { SelectObject(hdc, sh.font) };
        unsafe { SetBkMode(hdc, TRANSPARENT) };
        let tr = Rect::new(m - dlu(sh.hwnd, 7, 0).0, my - dlu(sh.hwnd, 0, 3).1, c.r - m, my + dlu(sh.hwnd, 0, 8).1);
        draw_text(hdc, &sh.header_title, &tr, DT_LEFT | DT_SINGLELINE, 0);
        let sr = Rect::new(m, tr.b, c.r - m, sh.header - 4);
        draw_text(hdc, &sh.header_sub, &sr, DT_LEFT, 0);
        unsafe { SelectObject(hdc, old) };
    }
    unsafe { EndPaint(sh.hwnd, &ps) };
}

/// The sheet's dialog procedure.
#[unsafe(no_mangle)]
pub extern "stdcall" fn Rs2CctlSheetProc(h: u32, m: u32, w: usize, l: usize) -> usize {
    if m == WM_INITDIALOG {
        unsafe { SetPropW(h, PROP.as_ptr(), l) };
        if let Some(sh) = sheet(h) {
            init_sheet(sh, h);
        }
        return 0;
    }
    let Some(sh) = sheet(h) else { return 0 };
    match m {
        WM_COMMAND => {
            let id = w & 0xffff;
            match id as u32 {
                IDOK | IDCANCEL | IDD_APPLY | IDD_BACK | IDD_NEXT | IDD_FINISH | IDHELP => {
                    press(sh, id);
                    1
                }
                _ => 0,
            }
        }
        WM_CLOSE => {
            press(sh, crate::handle(IDCANCEL));
            1
        }
        WM_HELP => 1,
        WM_PAINT if sh.wizard97() && sh.header > 0 => {
            paint_header(sh);
            1
        }
        WM_NOTIFY => {
            let code = rd32(l, 2 * W) as i32;
            if rd32(l, 0) == sh.tab && sh.tab != 0 {
                match code {
                    TCN_SELCHANGING => {
                        let stop = sh.cur.is_some_and(|i| sh.notify(i, PSN_KILLACTIVE, 0) != 0);
                        return crate::handle(result(h, crate::handle(stop as u32)));
                    }
                    TCN_SELCHANGE => {
                        let i = unsafe { SendMessageW(sh.tab, TCM_GETCURSEL, 0, 0) } as usize;
                        if !activate(sh, i, 1)
                            && let Some(c) = sh.cur
                        {
                            unsafe { SendMessageW(sh.tab, TCM_SETCURSEL, crate::handle(c as u32), 0) };
                        }
                        return 1;
                    }
                    _ => {}
                }
            }
            0
        }
        PSM_SETCURSEL => {
            let Some(i) = page_index(sh, w, l) else { return crate::handle(result(h, 0)) };
            let ok = sh.cur.is_none_or(|c| sh.notify(c, PSN_KILLACTIVE, 0) == 0) && activate(sh, i, 1);
            crate::handle(result(h, crate::handle(ok as u32)))
        }
        PSM_SETCURSELID => {
            let Some(i) = sh.index_of_id(l) else { return crate::handle(result(h, 0)) };
            let ok = activate(sh, i, 1);
            crate::handle(result(h, crate::handle(ok as u32)))
        }
        PSM_REMOVEPAGE => {
            if let Some(i) = page_index(sh, w, l) {
                remove(sh, i);
            }
            crate::handle(result(h, 0))
        }
        PSM_ADDPAGE | PSM_INSERTPAGE => {
            if l == 0 {
                return crate::handle(result(h, 0));
            }
            let at = if m == PSM_ADDPAGE {
                sh.pages.len()
            } else if w < 0x10000 {
                (w as usize).min(sh.pages.len())
            } else {
                // After the page given.
                sh.pages.iter().position(|s| s.hp == w).map_or(sh.pages.len(), |i| i + 1)
            };
            sh.pages.insert(at, Slot { hp: l, hwnd: 0 });
            add_tab(sh, at, l);
            if let Some(c) = sh.cur
                && c >= at
            {
                sh.cur = Some(c + 1);
            }
            crate::handle(result(h, 1))
        }
        PSM_CHANGED => {
            let a = sh.item(IDD_APPLY);
            if a != 0 {
                unsafe { EnableWindow(a, 1) };
            }
            crate::handle(result(h, 0))
        }
        PSM_UNCHANGED => {
            let a = sh.item(IDD_APPLY);
            if a != 0 {
                unsafe { EnableWindow(a, 0) };
            }
            crate::handle(result(h, 0))
        }
        PSM_RESTARTWINDOWS => {
            sh.restart = sh.restart.max(ID_PSRESTARTWINDOWS);
            crate::handle(result(h, 0))
        }
        PSM_REBOOTSYSTEM => {
            sh.restart = 3; // ID_PSREBOOTSYSTEM
            crate::handle(result(h, 0))
        }
        PSM_CANCELTOCLOSE => {
            let ok = sh.item(IDOK);
            if ok != 0 {
                let t = wz("Close");
                unsafe { SetWindowTextW(ok, t.as_ptr()) };
            }
            let c = sh.item(IDCANCEL);
            if c != 0 {
                unsafe { EnableWindow(c, 0) };
            }
            crate::handle(result(h, 0))
        }
        PSM_QUERYSIBLINGS => {
            for s in sh.pages.iter() {
                if s.hwnd != 0 {
                    let r = unsafe { SendMessageW(s.hwnd, PSM_QUERYSIBLINGS, w, l) };
                    if r != 0 {
                        return crate::handle(result(h, r));
                    }
                }
            }
            crate::handle(result(h, 0))
        }
        PSM_APPLY => {
            press(sh, crate::handle(IDD_APPLY));
            crate::handle(result(h, 1))
        }
        PSM_SETTITLEA | PSM_SETTITLEW => {
            set_title(sh, w, l, m == PSM_SETTITLEW);
            crate::handle(result(h, 0))
        }
        PSM_SETWIZBUTTONS => {
            set_wiz_buttons(sh, l);
            crate::handle(result(h, 0))
        }
        PSM_PRESSBUTTON => {
            let id = match w as u32 {
                PSBTN_BACK => IDD_BACK,
                PSBTN_NEXT => IDD_NEXT,
                PSBTN_FINISH => IDD_FINISH,
                PSBTN_OK => IDOK,
                PSBTN_APPLYNOW => IDD_APPLY,
                PSBTN_CANCEL => IDCANCEL,
                PSBTN_HELP => IDHELP,
                _ => 0,
            };
            press(sh, crate::handle(id));
            crate::handle(result(h, 0))
        }
        PSM_SETFINISHTEXTA | PSM_SETFINISHTEXTW => {
            let mut t = text_arg(l, m == PSM_SETFINISHTEXTW).unwrap_or_default();
            t.push(0);
            let f = sh.item(IDD_FINISH);
            unsafe {
                SetWindowTextW(f, t.as_ptr());
                ShowWindow(sh.item(IDD_NEXT), SW_HIDE);
                ShowWindow(sh.item(IDD_BACK), SW_HIDE);
                ShowWindow(f, SW_SHOW);
                EnableWindow(f, 1);
            }
            set_default(sh, IDD_FINISH);
            crate::handle(result(h, 0))
        }
        PSM_SETHEADERTITLEA | PSM_SETHEADERTITLEW | PSM_SETHEADERSUBTITLEA | PSM_SETHEADERSUBTITLEW => {
            let wide = m == PSM_SETHEADERTITLEW || m == PSM_SETHEADERSUBTITLEW;
            let t = text_arg(l, wide).unwrap_or_default();
            if m == PSM_SETHEADERTITLEA || m == PSM_SETHEADERTITLEW {
                sh.header_title = t;
            } else {
                sh.header_sub = t;
            }
            unsafe { InvalidateRect(h, core::ptr::null(), 1) };
            crate::handle(result(h, 0))
        }
        PSM_GETTABCONTROL => crate::handle(result(h, crate::handle(sh.tab))),
        PSM_ISDIALOGMESSAGE => {
            if l == 0 {
                return crate::handle(result(h, 0));
            }
            let r = unsafe { IsDialogMessageW(h, l as *mut Msg) };
            crate::handle(result(h, crate::handle(r as u32)))
        }
        PSM_GETCURRENTPAGEHWND => crate::handle(result(h, if sh.ended { 0 } else { crate::handle(sh.cur_hwnd()) })),
        PSM_HWNDTOINDEX => crate::handle(result(h, sh.pages.iter().position(|s| s.hwnd == w as u32 && w != 0).map_or(crate::handle(u32::MAX), |i| crate::handle(i as u32)))),
        PSM_INDEXTOHWND => crate::handle(result(h, sh.pages.get(w as usize).map_or(0, |s| crate::handle(s.hwnd)))),
        PSM_PAGETOINDEX => crate::handle(result(h, sh.pages.iter().position(|s| s.hp == l).map_or(crate::handle(u32::MAX), |i| crate::handle(i as u32)))),
        PSM_INDEXTOPAGE => crate::handle(result(h, sh.pages.get(w as usize).map_or(0, |s| s.hp))),
        PSM_IDTOINDEX => crate::handle(result(h, sh.index_of_id(l).map_or(crate::handle(u32::MAX), |i| crate::handle(i as u32)))),
        PSM_INDEXTOID => crate::handle(result(h, sh.page(w as usize).map_or(0, |p| crate::handle(p.id())))),
        PSM_GETRESULT => crate::handle(result(h, if sh.ended { crate::handle(sh.result as u32) } else { crate::handle(u32::MAX) })),
        PSM_RECALCPAGESIZES => crate::handle(result(h, 1)),
        WM_CTLCOLORSTATIC => 0,
        _ => 0,
    }
}

/// The sheet's frame: a dialog template in the dialog font (MS Sans
/// Serif 8). A tabbed sheet's has its controls, as Windows': MFC makes the
/// tab control lower, the buttons and the sheet with it, before COMCTL32
/// gets the WM_INITDIALOG (FrontPage's New dialog). A wizard's are made
/// when it is laid out.
fn frame_template(wizard: bool) -> Vec<u32> {
    let mut b: Vec<u16> = Vec::new();
    let style = WS_POPUP | WS_CAPTION | WS_SYSMENU | DS_MODALFRAME | DS_3DLOOK | DS_SETFONT | if wizard { 0 } else { DS_CONTEXTHELP };
    let ex = WS_EX_DLGMODALFRAME | WS_EX_CONTROLPARENT;
    b.extend_from_slice(&[style as u16, (style >> 16) as u16, ex as u16, (ex >> 16) as u16]);
    // Items, x, y, cx, cy
    b.extend_from_slice(&if wizard { [0, 0, 0, 212, 188] } else { [5, 0, 0, 227, 215] });
    b.extend_from_slice(&[0, 0, 0]); // menu, class, title
    b.push(8);
    b.extend("MS Sans Serif".bytes().map(u16::from));
    b.push(0);
    if !wizard {
        let first = WS_TABSTOP | WS_GROUP;
        let mut item = |style: u32, r: [u16; 4], id: u32, class: &str, text: &str| {
            b.resize(b.len().next_multiple_of(2), 0);
            let style = style | WS_CHILD | WS_VISIBLE;
            b.extend_from_slice(&[style as u16, (style >> 16) as u16, 0, 0]);
            b.extend_from_slice(&r);
            b.push(id as u16);
            b.extend(class.bytes().map(u16::from));
            b.push(0);
            b.extend(text.bytes().map(u16::from));
            b.extend_from_slice(&[0, 0]); // the text's end, no data
        };
        item(first | WS_CLIPSIBLINGS, [4, 4, 219, 188], IDD_TAB, "SysTabControl32", "");
        // BS_DEFPUSHBUTTON
        item(first | 1, [7, 197, 50, 14], IDOK, "Button", "OK");
        item(WS_TABSTOP, [61, 197, 50, 14], IDCANCEL, "Button", "Cancel");
        item(WS_TABSTOP, [115, 197, 50, 14], IDD_APPLY, "Button", "&Apply");
        item(WS_TABSTOP, [169, 197, 50, 14], IDHELP, "Button", "&Help");
    }
    let mut out = alloc::vec![0u32; b.len().div_ceil(2) + 1];
    unsafe { core::ptr::copy_nonoverlapping(b.as_ptr(), out.as_mut_ptr() as *mut u16, b.len()) };
    out
}

/// The sheet's and the wizard's frames as COMCTL32's dialogs (Windows'
/// IDs): MFC reads their font for the pages of its property sheets, and
/// makes pages of no sensible size without them.
const IDD_PROPSHEET: u32 = 1006;
const IDD_WIZARD: u32 = 1020;

/// The DLL's resources for its module image (W32KERN's facade.rs): type,
/// ID, data and length of each, then zeros.
#[unsafe(no_mangle)]
pub extern "stdcall" fn Rs2W32Resources() -> *const [usize; 4] {
    const DIALOG: usize = 5;
    let mut list = Vec::new();
    for (id, wizard) in [(IDD_PROPSHEET, false), (IDD_WIZARD, true)] {
        let t = frame_template(wizard).leak();
        list.push([DIALOG, id as usize, t.as_ptr() as usize, size_of_val(t)]);
    }
    list.push([0; 4]);
    list.leak().as_ptr()
}

/// The sheet's PSCB_ callback, if it has one.
fn sheet_callback(sh: &Sheet, h: u32, msg: u32, lp: usize) {
    let cb = if sh.flags & PSH_USECALLBACK != 0 { rdw(sh.psh, at(36, 64)) } else { 0 };
    if cb != 0 {
        let f: extern "stdcall" fn(usize, u32, usize) -> i32 = unsafe { core::mem::transmute(cb) };
        f(crate::handle(h), msg, lp);
    }
}

/// The sheet's WM_INITDIALOG: its controls and its first page. All of it
/// here, as on Windows: MFC's property sheets take the buttons off a
/// sheet that is a child window once this message is answered, and make
/// it as much smaller.
fn init_sheet(sh: &mut Sheet, h: u32) {
    sh.hwnd = h;
    sh.font = unsafe { SendMessageW(h, WM_GETFONT, 0, 0) as u32 };
    let cap = rdw(sh.psh, at(20, 32));
    sh.caption = res_text(sh.hinst, cap, sh.wide);
    if !sh.wizard() || !sh.caption.is_empty() {
        set_title(sh, sh.flags as usize, cap, sh.wide);
    }
    layout(sh);
    sheet_callback(sh, h, PSCB_INITIALIZED, 0);
    let first = sh.start.min(sh.pages.len().saturating_sub(1));
    if !activate(sh, first, 1) && !sh.pages.is_empty() && !sh.ended {
        activate(sh, 0, 1);
    }
}

fn property_sheet(psh: usize, wide: bool) -> i32 {
    if psh == 0 {
        return -1;
    }
    let flags = rd32(psh, 4);
    let parent = rd32(psh, 8);
    let hinst = rdw(psh, at(12, 16));
    let n = rd32(psh, at(24, 40)) as usize;
    let mut sh = Box::new(Sheet {
        hwnd: 0,
        flags,
        hinst,
        parent,
        caption: Vec::new(),
        pages: Vec::new(),
        cur: None,
        tab: 0,
        area: Rect::default(),
        header: 0,
        ended: false,
        result: 0,
        restart: 0,
        font: 0,
        wiz_buttons: 0,
        header_title: Vec::new(),
        header_sub: Vec::new(),
        psh,
        wide,
        start: 0,
    });
    let mut pp = rdw(psh, at(32, 56));
    for _ in 0..n.min(100) {
        let hp = if flags & PSH_PROPSHEETPAGE != 0 {
            let hp = new_page(pp, wide);
            pp += (rd32(pp, 0) as usize).max(PAGE_MIN);
            hp
        } else {
            let hp = rdw(pp, 0);
            pp += W;
            hp
        };
        if hp != 0 {
            sh.pages.push(Slot { hp, hwnd: 0 });
        }
    }
    sh.start = if flags & PSH_USEPSTARTPAGE != 0 {
        let name = rdw(psh, at(28, 48));
        let t = res_text(hinst, name, wide);
        sh.pages.iter().position(|s| page_ref(s.hp).is_some_and(|p| page_title(p) == t)).unwrap_or(0)
    } else {
        rd32(psh, at(28, 48)) as usize
    };
    let mut tmpl = frame_template(sh.wizard());
    sheet_callback(&sh, 0, PSCB_PRECREATE, tmpl.as_mut_ptr() as usize);
    let proc_ = __w32t_Rs2CctlSheetProc as usize;
    let shp = &mut *sh as *mut Sheet as usize;
    let h = unsafe { CreateDialogIndirectParamW(hinst, tmpl.as_ptr() as *const u8, parent, proc_, shp) };
    if h == 0 {
        for s in sh.pages.drain(..) {
            free_page(s.hp);
        }
        return -1;
    }
    unsafe { ShowWindow(h, SW_SHOW) };
    unsafe { SetForegroundWindow(h) };
    if flags & PSH_MODELESS != 0 {
        // The window owns the state from here (freed with it: left, as
        // Windows' callers destroy the sheet themselves).
        Box::leak(sh);
        return h as i32;
    }
    let owner_was = parent != 0 && unsafe { IsWindowEnabled(parent) } != 0;
    if owner_was {
        unsafe { EnableWindow(parent, 0) };
    }
    let mut msg: Msg = Default::default();
    let mut quit = None;
    while !sh.ended {
        let r = unsafe { GetMessageW(&mut msg, 0, 0, 0) };
        if r <= 0 {
            if r == 0 {
                quit = Some(msg[2] as i32);
            }
            break;
        }
        if unsafe { IsDialogMessageW(h, &mut msg) } != 0 {
            continue;
        }
        unsafe {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        if unsafe { IsWindow(h) } == 0 {
            break;
        }
    }
    if owner_was {
        unsafe { EnableWindow(parent, 1) };
    }
    let result = sh.result;
    for s in sh.pages.drain(..) {
        if s.hwnd != 0 {
            unsafe { DestroyWindow(s.hwnd) };
        }
        free_page(s.hp);
    }
    if unsafe { IsWindow(h) } != 0 {
        unsafe {
            RemovePropW(h, PROP.as_ptr());
            DestroyWindow(h);
        }
    }
    if let Some(c) = quit {
        unsafe { PostQuitMessage(c) };
    }
    result
}

/// PropertySheetA(LPCPROPSHEETHEADERA).
#[unsafe(no_mangle)]
pub extern "stdcall" fn PropertySheetA(psh: usize) -> isize {
    property_sheet(psh, false) as isize
}

/// PropertySheetW(LPCPROPSHEETHEADERW).
#[unsafe(no_mangle)]
pub extern "stdcall" fn PropertySheetW(psh: usize) -> isize {
    property_sheet(psh, true) as isize
}
