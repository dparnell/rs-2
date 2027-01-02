//! The dialogs: which camera and size, the camera's settings, the folder.

use alloc::vec::Vec;

use camera::device::{self, Control, Mode};
use pmkit::*;

use crate::cam::Driver;
use crate::worker::shared;
use crate::{app, TITLE};

pub const DLG_CHOOSE: u16 = 501;
pub const DLG_SETTINGS: u16 = 502;
pub const DLG_FOLDER: u16 = 503;
const ID_CAMERAS: u32 = 510;
const ID_MODES: u32 = 511;
const ID_FOLDER: u32 = 520;
const ID_DEFAULTS: u32 = 530;
const ID_HELP: u32 = 0x3f5;
/// + the control's number: its scroll bar or check box, and its value.
const ID_CONTROL: u32 = 600;
const ID_VALUE: u32 = 700;

const LIT_NONE: u32 = 0xffff;

// ---- Camera and picture size ----

fn format_name(f: u32) -> alloc::string::String {
    match f {
        camera::MJPG => "Motion JPEG".into(),
        camera::GREY => "black and white".into(),
        // (A camera can have several.)
        _ => alloc::format!("uncompressed ({})", alloc::string::String::from_utf8_lossy(&f.to_le_bytes())),
    }
}

pub fn rate(r: u32) -> alloc::string::String {
    if r.is_multiple_of(10) { alloc::format!("{}", r / 10) } else { alloc::format!("{}.{}", r / 10, r % 10) }
}

static mut MODES: Vec<Mode> = Vec::new();

#[allow(static_mut_refs)]
fn modes() -> &'static mut Vec<Mode> {
    unsafe { &mut MODES }
}

fn chosen(h: u32, id: u32) -> Option<usize> {
    let i = dlg_msg(h, id, LM_QUERYSELECTION, LIT_FIRST, 0) & 0xffff;
    (i != LIT_NONE).then_some(i as usize)
}

fn fill_modes(h: u32) {
    let Some(i) = chosen(h, ID_CAMERAS) else { return };
    let (info, mode) = {
        let g = shared();
        (g.cameras.get(i).cloned(), g.mode.clone().unwrap_or_default())
    };
    let Some(info) = info else { return };
    dlg_msg(h, ID_MODES, LM_DELETEALL, 0, 0);
    *modes() = Driver::open().map(|d| d.modes(info.camera)).unwrap_or_default();
    // The largest first.
    modes().sort_by_key(|m| (core::cmp::Reverse(m.width * m.height), m.format));
    let usual = crate::cam::usual(modes()).cloned().unwrap_or_default();
    let same = |m: &Mode, o: &Mode| (m.format, m.width, m.height) == (o.format, o.width, o.height);
    let here = modes().iter().position(|m| same(m, &mode)).or_else(|| modes().iter().position(|m| same(m, &usual)));
    for m in modes().iter() {
        lb_add(h, ID_MODES, alloc::format!("{} x {}, {} a second, {}", m.width, m.height, rate(m.rate10()), format_name(m.format)).as_bytes());
    }
    dlg_msg(h, ID_MODES, LM_SELECTITEM, here.unwrap_or(0) as u32, 1);
}

extern "C" fn choose_proc(h: u32, m: u32, mp1: u32, mp2: u32) -> u32 {
    match m {
        WM_INITDLG => {
            let (names, own) = {
                let g = shared();
                let own = g.current.as_ref().and_then(|c| g.cameras.iter().position(|o| o.camera == c.camera));
                (g.cameras.iter().map(|c| c.name.clone()).collect::<Vec<_>>(), own)
            };
            for n in &names {
                lb_add(h, ID_CAMERAS, n.as_bytes());
            }
            dlg_msg(h, ID_CAMERAS, LM_SELECTITEM, own.unwrap_or(0) as u32, 1);
            fill_modes(h);
            0
        }
        WM_CONTROL => {
            match (lo(mp1), hi(mp1)) {
                (ID_CAMERAS, LN_SELECT) => fill_modes(h),
                (ID_CAMERAS | ID_MODES, LN_ENTER) => {
                    post(h, WM_COMMAND, DID_OK, 0);
                }
                _ => {}
            }
            0
        }
        WM_COMMAND => {
            let id = lo(mp1);
            if id == DID_OK
                && let (Some(c), Some(i)) = (chosen(h, ID_CAMERAS), chosen(h, ID_MODES))
            {
                let mut g = shared();
                if let (Some(name), Some(m)) = (g.cameras.get(c).map(|c| c.name.clone()), modes().get(i)) {
                    g.want.nth = g.cameras[..c].iter().filter(|o| o.name == name).count();
                    g.want.camera = name.into_bytes();
                    g.want.mode = (m.format, m.width, m.height);
                    g.again = true;
                }
            }
            if id == DID_OK || id == DID_CANCEL {
                unsafe { WinDismissDlg(h, id) };
            }
            0
        }
        _ => unsafe { WinDefDlgProc(h, m, mp1, mp2) },
    }
}

pub fn choose() {
    let tpl = template(
        dialog_frame(b"Camera and Picture Size", DLG_CHOOSE, 240, 156),
        alloc::vec![
            label(b"Camera:", (10, 142, 220, 9), DT_LEFT),
            list_box((10, 106, 220, 34), ID_CAMERAS, 0),
            label(b"Picture size:", (10, 94, 220, 9), DT_LEFT),
            list_box((10, 28, 220, 64), ID_MODES, 0),
            button(b"OK", (10, 7, 46), DID_OK, BS_DEFAULT),
            button(b"Cancel", (62, 7, 46), DID_CANCEL, 0),
            help_button((114, 7, 46), ID_HELP),
        ],
    );
    run_dialog(app().frame, choose_proc, &tpl, 0);
}

// ---- The camera's settings ----

const NAMES: [(u32, &[u8]); 15] = [
    (device::CONTROL_BRIGHTNESS, b"Brightness"),
    (device::CONTROL_CONTRAST, b"Contrast"),
    (device::CONTROL_SATURATION, b"Colour"),
    (device::CONTROL_HUE, b"Hue"),
    (device::CONTROL_SHARPNESS, b"Sharpness"),
    (device::CONTROL_GAMMA, b"Gamma"),
    (device::CONTROL_GAIN, b"Gain"),
    (device::CONTROL_BACKLIGHT, b"Backlight"),
    (device::CONTROL_WHITE_BALANCE, b"White balance"),
    (device::CONTROL_EXPOSURE, b"Exposure"),
    (device::CONTROL_FOCUS, b"Focus"),
    (device::CONTROL_ZOOM, b"Zoom"),
    (device::CONTROL_POWER_LINE, b"Against flicker"),
    (device::CONTROL_AUTO_WHITE_BALANCE, b"Automatic white balance"),
    (device::CONTROL_AUTO_FOCUS, b"Automatic focus"),
];

/// What a scroll bar's whole length is.
const LENGTH: i32 = 1000;

struct Settings {
    driver: Driver,
    camera: u32,
    /// Those it has: (number, as read).
    controls: Vec<(u32, Control)>,
}

static mut SETTINGS: Option<Settings> = None;

#[allow(static_mut_refs)]
fn settings() -> Option<&'static mut Settings> {
    unsafe { SETTINGS.as_mut() }
}

/// An automatic setting: a check box, and the control it takes over.
fn automatic(c: u32) -> Option<u32> {
    match c {
        device::CONTROL_AUTO_WHITE_BALANCE => Some(device::CONTROL_WHITE_BALANCE),
        device::CONTROL_AUTO_FOCUS => Some(device::CONTROL_FOCUS),
        device::CONTROL_EXPOSURE_MODE => Some(device::CONTROL_EXPOSURE),
        _ => None,
    }
}

/// Whether the automatic setting `c` is on with this value.
fn is_on(c: u32, value: i32) -> bool {
    if c == device::CONTROL_EXPOSURE_MODE { value != 1 } else { value != 0 }
}

impl Settings {
    fn get(&mut self, c: u32) -> Option<&mut Control> {
        self.controls.iter_mut().find(|e| e.0 == c).map(|e| &mut e.1)
    }

    /// Show control `c` in the dialog.
    fn show(&mut self, h: u32, c: u32) {
        let Some(v) = self.get(c).copied() else { return };
        if let Some(other) = automatic(c) {
            let on = is_on(c, v.value);
            set_check(h, ID_CONTROL + c, on);
            enable(h, ID_CONTROL + other, !on);
            return;
        }
        let text = match (c, v.value) {
            (device::CONTROL_POWER_LINE, 0) => b"off".to_vec(),
            (device::CONTROL_POWER_LINE, 1) => b"50 Hz".to_vec(),
            (device::CONTROL_POWER_LINE, 2) => b"60 Hz".to_vec(),
            (device::CONTROL_POWER_LINE, _) => b"auto".to_vec(),
            (_, n) => num(n as i64),
        };
        set_item_text(h, ID_VALUE + c, &text);
        let range = (v.max as i64 - v.min as i64).max(1);
        let at = (v.value as i64 - v.min as i64) * LENGTH as i64 / range;
        dlg_msg(h, ID_CONTROL + c, SBM_SETPOS, at as u32, 0);
    }

    fn set(&mut self, h: u32, c: u32, value: i32) {
        let (camera, old) = (self.camera, self.get(c).map(|v| v.value));
        if old == Some(value) {
            return;
        }
        if self.driver.set_control(camera, c, value).is_ok()
            && let Some(v) = self.get(c)
        {
            v.value = value;
        }
        self.show(h, c);
    }

    /// A move of a scroll bar.
    fn scroll(&mut self, h: u32, c: u32, cmd: u32, pos: i32) {
        let Some(v) = self.get(c).copied() else { return };
        let (min, max, step) = (v.min as i64, v.max as i64, v.step.max(1) as i64);
        let page = ((max - min) / 10 / step).max(1) * step;
        let new = match cmd {
            SB_LINELEFT => v.value as i64 - step,
            SB_LINERIGHT => v.value as i64 + step,
            SB_PAGELEFT => v.value as i64 - page,
            SB_PAGERIGHT => v.value as i64 + page,
            SB_SLIDERTRACK | SB_SLIDERPOSITION => min + ((max - min) * pos as i64 / LENGTH as i64 + step / 2) / step * step,
            _ => return,
        };
        self.set(h, c, new.clamp(min, max) as i32);
    }
}

extern "C" fn settings_proc(h: u32, m: u32, mp1: u32, mp2: u32) -> u32 {
    let Some(s) = settings() else { return unsafe { WinDefDlgProc(h, m, mp1, mp2) } };
    match m {
        WM_INITDLG => {
            for (c, _) in s.controls.clone() {
                if automatic(c).is_none() {
                    dlg_msg(h, ID_CONTROL + c, SBM_SETSCROLLBAR, 0, mp(0, LENGTH as u32));
                }
                s.show(h, c);
            }
            0
        }
        // The scroll bar with the focus, by keys: it passes them on.
        WM_CHAR if lo(mp1) & (KC_KEYUP | KC_VIRTUALKEY) == KC_VIRTUALKEY => {
            let cmd = match hi(mp2) as u16 {
                VK_LEFT => SB_LINELEFT,
                VK_RIGHT => SB_LINERIGHT,
                VK_PAGEUP => SB_PAGELEFT,
                VK_PAGEDOWN => SB_PAGERIGHT,
                _ => return unsafe { WinDefDlgProc(h, m, mp1, mp2) },
            };
            let focus = unsafe { WinQueryFocus(HWND_DESKTOP) };
            match s.controls.iter().map(|c| c.0).find(|c| automatic(*c).is_none() && pmkit::item(h, ID_CONTROL + c) == focus) {
                Some(c) => {
                    s.scroll(h, c, cmd, 0);
                    1
                }
                None => unsafe { WinDefDlgProc(h, m, mp1, mp2) },
            }
        }
        WM_HSCROLL => {
            s.scroll(h, lo(mp1) - ID_CONTROL, hi(mp2), lo(mp2) as i16 as i32);
            0
        }
        WM_CONTROL => {
            let c = lo(mp1).wrapping_sub(ID_CONTROL);
            if let (Some(other), Some(v)) = (automatic(c), s.get(c).copied()) {
                let on = checked(h, ID_CONTROL + c);
                if on != is_on(c, v.value) {
                    let value = match (c, on) {
                        (device::CONTROL_EXPOSURE_MODE, false) => 1,
                        // (Cameras have one automatic mode of the three:
                        // their default, usually.)
                        (device::CONTROL_EXPOSURE_MODE, true) => {
                            if v.default > 1 { v.default } else { 8 }
                        }
                        _ => on as i32,
                    };
                    s.set(h, c, value);
                    // What it has found out is where the user goes on.
                    if !on
                        && let Ok(now) = s.driver.control(s.camera, other)
                        && let Some(o) = s.get(other)
                    {
                        *o = now;
                        s.show(h, other);
                    }
                }
            }
            0
        }
        WM_COMMAND => {
            match lo(mp1) {
                ID_DEFAULTS => {
                    // The automatic ones last: they lock the others.
                    let mut all = s.controls.clone();
                    all.sort_by_key(|c| automatic(c.0).is_some());
                    for (c, v) in all {
                        s.set(h, c, v.default);
                    }
                }
                id @ (DID_OK | DID_CANCEL) => {
                    unsafe { WinDismissDlg(h, id) };
                }
                _ => {}
            }
            0
        }
        _ => unsafe { WinDefDlgProc(h, m, mp1, mp2) },
    }
}

pub fn camera_settings() {
    let a = app();
    let camera = shared().current.as_ref().map(|c| c.camera);
    let (Some(camera), Ok(driver)) = (camera, Driver::open()) else { return };
    let mut names = NAMES.to_vec();
    names.push((device::CONTROL_EXPOSURE_MODE, b"Automatic exposure"));
    let controls: Vec<(u32, Control)> = names.iter().filter_map(|n| driver.control(camera, n.0).ok().filter(|c| c.max > c.min).map(|c| (n.0, c))).collect();
    if controls.is_empty() {
        message(a.frame, b"This camera has no settings.", TITLE, MB_OK | MB_INFORMATION);
        return;
    }
    let cy = 32 + 14 * controls.len() as i16;
    let mut items = Vec::new();
    for (i, (c, _)) in controls.iter().enumerate() {
        let name = names.iter().find(|n| n.0 == *c).map_or(&b""[..], |n| n.1);
        let y = cy - 16 - 14 * i as i16;
        if automatic(*c).is_some() {
            items.push(check_box(name, (10, y, 180, 10), ID_CONTROL + c));
            continue;
        }
        items.push(label(name, (10, y, 74, 9), DT_LEFT));
        items.push(tpl::item(WC_SCROLLBAR, b"", WS_VISIBLE | WS_TABSTOP | SBS_HORZ, (86, y, 130, 10), (ID_CONTROL + c) as u16));
        items.push(text_id(b"", (222, y, 34, 9), ID_VALUE + c, DT_LEFT));
    }
    items.push(button(b"Close", (10, 7, 46), DID_OK, BS_DEFAULT));
    items.push(button(b"Defaults", (62, 7, 46), ID_DEFAULTS, 0));
    items.push(help_button((114, 7, 46), ID_HELP));
    unsafe { SETTINGS = Some(Settings { driver, camera, controls }) };
    let tpl = template(dialog_frame(b"Camera Settings", DLG_SETTINGS, 262, cy), items);
    run_dialog(a.frame, settings_proc, &tpl, 0);
    unsafe { SETTINGS = None };
}

// ---- The folder ----

extern "C" fn folder_proc(h: u32, m: u32, mp1: u32, mp2: u32) -> u32 {
    match m {
        WM_INITDLG => {
            dlg_msg(h, ID_FOLDER, EM_SETTEXTLIMIT, 240, 0);
            set_item_text(h, ID_FOLDER, &app().folder);
            unsafe { WinSetFocus(HWND_DESKTOP, pmkit::item(h, ID_FOLDER)) };
            1
        }
        WM_COMMAND => {
            let id = lo(mp1);
            if id == DID_OK {
                let t = item_text(h, ID_FOLDER).trim_ascii().to_vec();
                if t.len() < 3 || t[1] != b':' || t[2] != b'\\' {
                    message(h, b"Type the whole path of a folder, with its drive.", TITLE, MB_OK | MB_INFORMATION);
                    return 0;
                }
                app().folder = t;
            }
            if id == DID_OK || id == DID_CANCEL {
                unsafe { WinDismissDlg(h, id) };
            }
            0
        }
        _ => unsafe { WinDefDlgProc(h, m, mp1, mp2) },
    }
}

pub fn folder() {
    let tpl = template(
        dialog_frame(b"Folder for Pictures", DLG_FOLDER, 240, 62),
        alloc::vec![
            label(b"Save pictures in this folder (it is made if it is not there):", (10, 46, 226, 9), DT_LEFT),
            entry((12, 32, 214, 9), ID_FOLDER, 0),
            button(b"OK", (10, 7, 46), DID_OK, BS_DEFAULT),
            button(b"Cancel", (62, 7, 46), DID_CANCEL, 0),
            help_button((114, 7, 46), ID_HELP),
        ],
    );
    run_dialog(app().frame, folder_proc, &tpl, 0);
}
