//! The common controls' window classes. Each is registered once a
//! process (CS_GLOBALCLASS, as Windows' are); a class whose control is
//! not written yet gets `Rs2CctlPlainProc`: it paints its background and
//! answers every control message with 0.

use core::sync::atomic::{AtomicBool, Ordering};

use crate::win::*;

const CS_DBLCLKS: u32 = 0x8;
const CS_HREDRAW: u32 = 0x2;
const CS_VREDRAW: u32 = 0x1;
const CS_GLOBALCLASS: u32 = 0x4000;
const COLOR_WINDOW: u32 = 5;
const COLOR_BTNFACE: u32 = 15;

unsafe extern "C" {
    fn __w32t_Rs2CctlPlainProc();
    fn __w32t_Rs2CctlTabProc();
    fn __w32t_Rs2CctlTreeProc();
    fn __w32t_Rs2CctlStatusProc();
    fn __w32t_Rs2CctlToolbarProc();
    fn __w32t_Rs2CctlPagerProc();
    fn __w32t_Rs2CctlHeaderProc();
    fn __w32t_Rs2CctlListViewProc();
    fn __w32t_Rs2CctlRebarProc();
    fn __w32t_Rs2CctlUpDownProc();
    fn __w32t_Rs2CctlProgressProc();
    fn __w32t_Rs2CctlTrackbarProc();
    fn __w32t_Rs2CctlTooltipProc();
    fn __w32t_Rs2CctlHotKeyProc();
    fn __w32t_Rs2CctlMonthCalProc();
    fn __w32t_Rs2CctlDateTimeProc();
    fn __w32t_Rs2CctlComboExProc();
    fn __w32t_Rs2CctlAnimateProc();
}

/// (class, background colour + 1, window bytes, procedure).
fn classes() -> [(&'static str, u32, i32, u32); 19] {
    let plain = __w32t_Rs2CctlPlainProc as usize as u32;
    let tab = __w32t_Rs2CctlTabProc as usize as u32;
    let tree = __w32t_Rs2CctlTreeProc as usize as u32;
    let status = __w32t_Rs2CctlStatusProc as usize as u32;
    let toolbar = __w32t_Rs2CctlToolbarProc as usize as u32;
    let pager = __w32t_Rs2CctlPagerProc as usize as u32;
    let header = __w32t_Rs2CctlHeaderProc as usize as u32;
    let listview = __w32t_Rs2CctlListViewProc as usize as u32;
    let rebar = __w32t_Rs2CctlRebarProc as usize as u32;
    let updown = __w32t_Rs2CctlUpDownProc as usize as u32;
    let progress = __w32t_Rs2CctlProgressProc as usize as u32;
    let trackbar = __w32t_Rs2CctlTrackbarProc as usize as u32;
    let tooltip = __w32t_Rs2CctlTooltipProc as usize as u32;
    let hotkey = __w32t_Rs2CctlHotKeyProc as usize as u32;
    let monthcal = __w32t_Rs2CctlMonthCalProc as usize as u32;
    let datetime = __w32t_Rs2CctlDateTimeProc as usize as u32;
    let comboex = __w32t_Rs2CctlComboExProc as usize as u32;
    let animate = __w32t_Rs2CctlAnimateProc as usize as u32;
    [
        ("SysTreeView32", COLOR_WINDOW + 1, 4, tree),
        ("SysListView32", COLOR_WINDOW + 1, 4, listview),
        ("SysHeader32", COLOR_BTNFACE + 1, 4, header),
        ("msctls_statusbar32", COLOR_BTNFACE + 1, 4, status),
        ("ToolbarWindow32", COLOR_BTNFACE + 1, 4, toolbar),
        ("ReBarWindow32", COLOR_BTNFACE + 1, 4, rebar),
        ("SysTabControl32", COLOR_BTNFACE + 1, 4, tab),
        ("tooltips_class32", COLOR_WINDOW + 1, 4, tooltip),
        ("msctls_progress32", COLOR_BTNFACE + 1, 4, progress),
        ("msctls_trackbar32", COLOR_BTNFACE + 1, 4, trackbar),
        ("msctls_updown32", COLOR_BTNFACE + 1, 4, updown),
        ("msctls_hotkey32", COLOR_WINDOW + 1, 4, hotkey),
        ("SysAnimate32", COLOR_BTNFACE + 1, 4, animate),
        ("SysDateTimePick32", COLOR_WINDOW + 1, 4, datetime),
        ("SysMonthCal32", COLOR_WINDOW + 1, 4, monthcal),
        ("ComboBoxEx32", COLOR_WINDOW + 1, 4, comboex),
        ("SysPager", COLOR_BTNFACE + 1, 4, pager),
        ("SysIPAddress32", COLOR_WINDOW + 1, 4, plain),
        ("NativeFontCtl", COLOR_BTNFACE + 1, 4, plain),
    ]
}

static DONE: AtomicBool = AtomicBool::new(false);
pub static HMOD: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);

pub fn register() {
    if DONE.swap(true, Ordering::Relaxed) {
        return;
    }
    for (name, bg, extra, proc_) in classes() {
        let n = wz(name);
        let wc = WndClassW {
            style: CS_GLOBALCLASS | CS_DBLCLKS | CS_HREDRAW | CS_VREDRAW,
            proc_,
            cls_extra: 0,
            wnd_extra: extra,
            hinst: HMOD.load(Ordering::Relaxed),
            icon: 0,
            cursor: 0,
            background: bg,
            menu: core::ptr::null(),
            name: n.as_ptr(),
        };
        unsafe { RegisterClassW(&wc) };
    }
}

const WM_PAINT: u32 = 0x0f;
const WM_GETDLGCODE: u32 = 0x87;

/// The procedure of a control not written yet.
#[unsafe(no_mangle)]
pub extern "stdcall" fn Rs2CctlPlainProc(h: u32, m: u32, w: u32, l: u32) -> u32 {
    match m {
        WM_PAINT => {
            let mut ps = [0u32; 16];
            unsafe {
                BeginPaint(h, &mut ps);
                EndPaint(h, &ps);
            }
            0
        }
        WM_GETDLGCODE => 0,
        0..0x400 => unsafe { DefWindowProcW(h, m, w, l) },
        _ => 0,
    }
}
