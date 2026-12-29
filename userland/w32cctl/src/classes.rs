//! The common controls' window classes. Each is registered once a
//! process (CS_GLOBALCLASS, as Windows' are); a class whose control is
//! not written yet gets `Rs2CctlPlainProc`: it paints its background and
//! answers every control message with 0.

use core::sync::atomic::{AtomicBool, Ordering};

use crate::W;
use crate::win::*;

const CS_DBLCLKS: u32 = 0x8;
const CS_HREDRAW: u32 = 0x2;
const CS_VREDRAW: u32 = 0x1;
const CS_GLOBALCLASS: u32 = 0x4000;
const COLOR_WINDOW: u32 = 5;
const COLOR_BTNFACE: u32 = 15;

unsafe extern "C" {
    #[cfg_attr(target_arch = "x86_64", link_name = "Rs2CctlPlainProc")]
    fn __w32t_Rs2CctlPlainProc();
    #[cfg_attr(target_arch = "x86_64", link_name = "Rs2CctlTabProc")]
    fn __w32t_Rs2CctlTabProc();
    #[cfg_attr(target_arch = "x86_64", link_name = "Rs2CctlTreeProc")]
    fn __w32t_Rs2CctlTreeProc();
    #[cfg_attr(target_arch = "x86_64", link_name = "Rs2CctlStatusProc")]
    fn __w32t_Rs2CctlStatusProc();
    #[cfg_attr(target_arch = "x86_64", link_name = "Rs2CctlToolbarProc")]
    fn __w32t_Rs2CctlToolbarProc();
    #[cfg_attr(target_arch = "x86_64", link_name = "Rs2CctlPagerProc")]
    fn __w32t_Rs2CctlPagerProc();
    #[cfg_attr(target_arch = "x86_64", link_name = "Rs2CctlHeaderProc")]
    fn __w32t_Rs2CctlHeaderProc();
    #[cfg_attr(target_arch = "x86_64", link_name = "Rs2CctlListViewProc")]
    fn __w32t_Rs2CctlListViewProc();
    #[cfg_attr(target_arch = "x86_64", link_name = "Rs2CctlRebarProc")]
    fn __w32t_Rs2CctlRebarProc();
    #[cfg_attr(target_arch = "x86_64", link_name = "Rs2CctlUpDownProc")]
    fn __w32t_Rs2CctlUpDownProc();
    #[cfg_attr(target_arch = "x86_64", link_name = "Rs2CctlProgressProc")]
    fn __w32t_Rs2CctlProgressProc();
    #[cfg_attr(target_arch = "x86_64", link_name = "Rs2CctlTrackbarProc")]
    fn __w32t_Rs2CctlTrackbarProc();
    #[cfg_attr(target_arch = "x86_64", link_name = "Rs2CctlTooltipProc")]
    fn __w32t_Rs2CctlTooltipProc();
    #[cfg_attr(target_arch = "x86_64", link_name = "Rs2CctlHotKeyProc")]
    fn __w32t_Rs2CctlHotKeyProc();
    #[cfg_attr(target_arch = "x86_64", link_name = "Rs2CctlMonthCalProc")]
    fn __w32t_Rs2CctlMonthCalProc();
    #[cfg_attr(target_arch = "x86_64", link_name = "Rs2CctlDateTimeProc")]
    fn __w32t_Rs2CctlDateTimeProc();
    #[cfg_attr(target_arch = "x86_64", link_name = "Rs2CctlComboExProc")]
    fn __w32t_Rs2CctlComboExProc();
    #[cfg_attr(target_arch = "x86_64", link_name = "Rs2CctlAnimateProc")]
    fn __w32t_Rs2CctlAnimateProc();
}

/// (class, background colour + 1, window bytes, procedure).
fn classes() -> [(&'static str, u32, i32, usize); 19] {
    let plain = __w32t_Rs2CctlPlainProc as usize;
    let tab = __w32t_Rs2CctlTabProc as usize;
    let tree = __w32t_Rs2CctlTreeProc as usize;
    let status = __w32t_Rs2CctlStatusProc as usize;
    let toolbar = __w32t_Rs2CctlToolbarProc as usize;
    let pager = __w32t_Rs2CctlPagerProc as usize;
    let header = __w32t_Rs2CctlHeaderProc as usize;
    let listview = __w32t_Rs2CctlListViewProc as usize;
    let rebar = __w32t_Rs2CctlRebarProc as usize;
    let updown = __w32t_Rs2CctlUpDownProc as usize;
    let progress = __w32t_Rs2CctlProgressProc as usize;
    let trackbar = __w32t_Rs2CctlTrackbarProc as usize;
    let tooltip = __w32t_Rs2CctlTooltipProc as usize;
    let hotkey = __w32t_Rs2CctlHotKeyProc as usize;
    let monthcal = __w32t_Rs2CctlMonthCalProc as usize;
    let datetime = __w32t_Rs2CctlDateTimeProc as usize;
    let comboex = __w32t_Rs2CctlComboExProc as usize;
    let animate = __w32t_Rs2CctlAnimateProc as usize;
    [
        ("SysTreeView32", COLOR_WINDOW + 1, W as i32, tree),
        ("SysListView32", COLOR_WINDOW + 1, W as i32, listview),
        ("SysHeader32", COLOR_BTNFACE + 1, W as i32, header),
        ("msctls_statusbar32", COLOR_BTNFACE + 1, W as i32, status),
        ("ToolbarWindow32", COLOR_BTNFACE + 1, W as i32, toolbar),
        ("ReBarWindow32", COLOR_BTNFACE + 1, W as i32, rebar),
        ("SysTabControl32", COLOR_BTNFACE + 1, W as i32, tab),
        ("tooltips_class32", COLOR_WINDOW + 1, W as i32, tooltip),
        ("msctls_progress32", COLOR_BTNFACE + 1, W as i32, progress),
        ("msctls_trackbar32", COLOR_BTNFACE + 1, W as i32, trackbar),
        ("msctls_updown32", COLOR_BTNFACE + 1, W as i32, updown),
        ("msctls_hotkey32", COLOR_WINDOW + 1, W as i32, hotkey),
        ("SysAnimate32", COLOR_BTNFACE + 1, W as i32, animate),
        ("SysDateTimePick32", COLOR_WINDOW + 1, W as i32, datetime),
        ("SysMonthCal32", COLOR_WINDOW + 1, W as i32, monthcal),
        ("ComboBoxEx32", COLOR_WINDOW + 1, W as i32, comboex),
        ("SysPager", COLOR_BTNFACE + 1, W as i32, pager),
        ("SysIPAddress32", COLOR_WINDOW + 1, W as i32, plain),
        ("NativeFontCtl", COLOR_BTNFACE + 1, W as i32, plain),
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
            hinst: HMOD.load(Ordering::Relaxed) as usize,
            icon: 0,
            cursor: 0,
            background: bg as usize,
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
pub extern "stdcall" fn Rs2CctlPlainProc(h: u32, m: u32, w: usize, l: usize) -> usize {
    match m {
        WM_PAINT => {
            let mut ps: PaintStruct = Default::default();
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
