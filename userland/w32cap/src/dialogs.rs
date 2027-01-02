//! The capture window's dialogs: the video format and the video source.
//! Their templates are made in memory.

use alloc::format;
use alloc::vec::Vec;

use camera::device::{self, Control};

use crate::cam::Driver;
use crate::live::{Form, Live};
use crate::pix;
use crate::sys::*;

const OK: u16 = 1;
const CANCEL: u16 = 2;
const LIST: u16 = 100;
const DEFAULTS: u16 = 101;
/// A control's scroll bar, its value, its "Auto" box: with its number.
const BAR: u16 = 200;
const VALUE: u16 = 240;
const AUTO: u16 = 280;

const DWLP_USER: i32 = 2 * size_of::<usize>() as i32;
const WM_INITDIALOG: u32 = 0x110;
const WM_COMMAND: u32 = 0x111;
const WM_HSCROLL: u32 = 0x114;
const LB_ADDSTRING: u32 = 0x180;
const LB_SETCURSEL: u32 = 0x186;
const LB_GETCURSEL: u32 = 0x188;
const BM_GETCHECK: u32 = 0xf0;
const BM_SETCHECK: u32 = 0xf1;
/// A scroll bar that is a control.
const SB_CTL: i32 = 2;

// Classes of controls.
const BUTTON: u16 = 0x80;
const STATIC: u16 = 0x82;
const LISTBOX: u16 = 0x83;
const SCROLLBAR: u16 = 0x84;

struct Template(Vec<u16>);

impl Template {
    fn new(title: &str, cx: u16, cy: u16) -> Template {
        // WS_POPUP | WS_CAPTION | WS_SYSMENU | DS_MODALFRAME | DS_SETFONT |
        // DS_CENTER
        let st: u32 = 0x80c8_08c0;
        let mut v = alloc::vec![st as u16, (st >> 16) as u16, 0, 0, 0, 0, 0, cx, cy, 0, 0];
        v.extend(wz(title));
        v.push(8);
        v.extend(wz("MS Shell Dlg"));
        Template(v)
    }

    fn item(&mut self, class: u16, style: u32, id: u16, r: [u16; 4], text: &str) {
        if self.0.len() % 2 != 0 {
            self.0.push(0);
        }
        let st = style | 0x5000_0000; // WS_CHILD | WS_VISIBLE
        self.0.extend_from_slice(&[st as u16, (st >> 16) as u16, 0, 0, r[0], r[1], r[2], r[3], id, 0xffff, class]);
        self.0.extend(wz(text));
        self.0.push(0);
        self.0[4] += 1;
    }

    fn button(&mut self, id: u16, x: u16, y: u16, text: &str) {
        // WS_TABSTOP; BS_DEFPUSHBUTTON for OK.
        self.item(BUTTON, 0x1_0000 | (id == OK) as u32, id, [x, y, 50, 14], text);
    }

    fn run(self, owner: u32, d: &mut Dialog) -> isize {
        // (Templates are DWORD aligned.)
        let v: Vec<u32> = self.0.chunks(2).map(|c| c[0] as u32 | (*c.get(1).unwrap_or(&0) as u32) << 16).collect();
        unsafe { DialogBoxIndirectParamW(crate::hmod(), v.as_ptr() as *const u8, owner, __w32t_Rs2CapDlgProc as *const () as usize, d as *mut Dialog as usize) }
    }
}

enum Dialog {
    Format { names: Vec<Vec<u16>>, at: usize },
    Source { driver: Driver, camera: u32, rows: Vec<Row> },
}

struct Row {
    id: u32,
    c: Control,
    /// The control that makes it automatic, and its values: off, on.
    auto: Option<(u32, i32, i32, bool)>,
    /// To go back to.
    was: (i32, bool),
}

/// Ask for a format.
pub fn format(owner: u32, l: &Live) -> Option<Form> {
    let mut sizes: Vec<(u32, u32)> = l.modes.iter().map(|m| (m.width, m.height)).collect();
    sizes.sort_by_key(|s| (s.0 * s.1, s.0));
    sizes.dedup();
    let mut forms: Vec<Form> = sizes.iter().map(|&(w, h)| (pix::RGB24, w, h)).collect();
    let mut own: Vec<Form> = l.modes.iter().map(|m| (m.format, m.width, m.height)).collect();
    own.sort_by_key(|f| (f.0, f.1 * f.2, f.1));
    own.dedup();
    forms.extend(own);
    let now = l.form();
    if !forms.contains(&now) {
        forms.push(now);
    }
    let name = |f: &Form| {
        let kind = match f.0 {
            b @ (pix::RGB24 | pix::RGB32 | pix::RGB565 | pix::RGB555) => format!("RGB, {} bits", pix::bits(b)),
            f => pix::windows_fourcc(f).to_le_bytes().iter().map(|&c| c as char).collect(),
        };
        wz(&format!("{} x {}, {kind}", f.1, f.2))
    };
    let mut d = Dialog::Format { names: forms.iter().map(name).collect(), at: forms.iter().position(|f| *f == now).unwrap_or(0) };
    let mut t = Template::new("Video Format", 180, 130);
    t.item(STATIC, 0, 0xffff, [7, 7, 160, 8], "Picture size and format:");
    // WS_BORDER | WS_VSCROLL | WS_TABSTOP | LBS_NOTIFY | NOINTEGRALHEIGHT
    t.item(LISTBOX, 0x00a1_0101, LIST, [7, 18, 166, 86], "");
    t.button(OK, 67, 110, "OK");
    t.button(CANCEL, 123, 110, "Cancel");
    if t.run(owner, &mut d) != 1 {
        return None;
    }
    match d {
        Dialog::Format { at, .. } => forms.get(at).copied(),
        _ => None,
    }
}

const NAMES: [(u32, &str, u32, i32, i32); 13] = {
    use device::*;
    [
        (CONTROL_BRIGHTNESS, "Brightness", 0, 0, 0),
        (CONTROL_CONTRAST, "Contrast", 0, 0, 0),
        (CONTROL_HUE, "Hue", 0, 0, 0),
        (CONTROL_SATURATION, "Saturation", 0, 0, 0),
        (CONTROL_SHARPNESS, "Sharpness", 0, 0, 0),
        (CONTROL_GAMMA, "Gamma", 0, 0, 0),
        (CONTROL_WHITE_BALANCE, "White balance", CONTROL_AUTO_WHITE_BALANCE, 0, 1),
        (CONTROL_BACKLIGHT, "Backlight", 0, 0, 0),
        (CONTROL_GAIN, "Gain", 0, 0, 0),
        (CONTROL_EXPOSURE, "Exposure", CONTROL_EXPOSURE_MODE, 1, 8),
        (CONTROL_FOCUS, "Focus", CONTROL_AUTO_FOCUS, 0, 1),
        (CONTROL_ZOOM, "Zoom", 0, 0, 0),
        (CONTROL_POWER_LINE, "Mains", 0, 0, 0),
    ]
};

/// Show the camera's settings; they change as the scroll bars do.
pub fn source(owner: u32, camera: u32) -> bool {
    let Ok(driver) = Driver::open() else { return false };
    let (mut rows, mut t) = (Vec::new(), Template::new("Video Source", 240, 0));
    for (id, name, auto, off, on) in NAMES {
        let Ok(c) = driver.control(camera, id) else { continue };
        let auto = (auto != 0).then(|| driver.control(camera, auto).ok()).flatten().map(|a| (auto, off, on, !matches!((auto, a.value), (_, 0) | (device::CONTROL_EXPOSURE_MODE, 1 | 4))));
        let (i, y) = (rows.len() as u16, 8 + rows.len() as u16 * 15);
        t.item(STATIC, 0, 0xffff, [7, y + 1, 55, 8], name);
        // WS_TABSTOP; SBS_HORZ.
        t.item(SCROLLBAR, 0x1_0000, BAR + i, [64, y, 105, 10], "");
        t.item(STATIC, 0, VALUE + i, [174, y + 1, 26, 8], "");
        if auto.is_some() {
            // WS_TABSTOP, BS_AUTOCHECKBOX.
            t.item(BUTTON, 0x1_0003, AUTO + i, [203, y, 32, 10], "Auto");
        }
        rows.push(Row { id, was: (c.value, auto.is_some_and(|a| a.3)), c, auto });
    }
    if rows.is_empty() {
        t.item(STATIC, 0, 0xffff, [7, 9, 220, 8], "This camera has no settings.");
    }
    let y = 16 + rows.len().max(1) as u16 * 15;
    t.0[8] = y + 21;
    t.button(DEFAULTS, 7, y, "Defaults");
    t.button(OK, 127, y, "OK");
    t.button(CANCEL, 183, y, "Cancel");
    t.run(owner, &mut Dialog::Source { driver, camera, rows }) == 1
}

fn item(h: u32, id: u16) -> u32 {
    unsafe { GetDlgItem(h, id as i32) as u32 }
}

impl Row {
    fn is_auto(&self) -> bool {
        self.auto.is_some_and(|a| a.3)
    }

    fn show(&self, h: u32, i: u16) {
        unsafe {
            SetScrollPos(item(h, BAR + i), SB_CTL, self.c.value - self.c.min, 1);
            SetWindowTextW(item(h, VALUE + i), wz(&format!("{}", self.c.value)).as_ptr());
            EnableWindow(item(h, BAR + i), !self.is_auto() as i32);
            if self.auto.is_some() {
                SendMessageW(item(h, AUTO + i), BM_SETCHECK, self.is_auto() as usize, 0);
            }
        }
    }

    fn set(&mut self, d: &Driver, camera: u32, value: i32, auto: bool) {
        if let Some(a) = &mut self.auto {
            let v = if auto { a.2 } else { a.1 };
            // (Exposure: 2 is all automatic, for a camera without 8.)
            if d.set_control(camera, a.0, v).is_ok() || (auto && d.set_control(camera, a.0, 2).is_ok()) {
                a.3 = auto;
            }
        }
        if !self.is_auto() && d.set_control(camera, self.id, value).is_ok() {
            self.c.value = value;
        }
    }
}

unsafe extern "C" {
    #[cfg_attr(target_arch = "x86_64", link_name = "Rs2CapDlgProc")]
    fn __w32t_Rs2CapDlgProc();
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn Rs2CapDlgProc(h: u32, m: u32, wp: usize, lp: usize) -> isize {
    if m == WM_INITDIALOG {
        unsafe { SetWindowLongPtrW(h, DWLP_USER, lp) };
    }
    let p = unsafe { GetWindowLongPtrW(h, DWLP_USER) } as *mut Dialog;
    if p.is_null() {
        return 0;
    }
    let d = unsafe { &mut *p };
    match (m, d) {
        (WM_INITDIALOG, Dialog::Format { names, at }) => {
            let l = item(h, LIST);
            unsafe {
                for n in names.iter() {
                    SendMessageW(l, LB_ADDSTRING, 0, n.as_ptr() as usize);
                }
                SendMessageW(l, LB_SETCURSEL, *at, 0);
            }
            1
        }
        (WM_INITDIALOG, Dialog::Source { rows, .. }) => {
            for (i, r) in rows.iter().enumerate() {
                unsafe { SetScrollRange(item(h, BAR + i as u16), SB_CTL, 0, r.c.max - r.c.min, 0) };
                r.show(h, i as u16);
            }
            1
        }
        (WM_HSCROLL, Dialog::Source { driver, camera, rows }) => {
            let Some(i) = (0..rows.len()).find(|&i| item(h, BAR + i as u16) == lp as u32) else { return 0 };
            let r = &mut rows[i];
            let (step, page) = (r.c.step.max(1), ((r.c.max - r.c.min) / 10).max(r.c.step.max(1)));
            let to = match wp & 0xffff {
                0 => r.c.value - step,
                1 => r.c.value + step,
                2 => r.c.value - page,
                3 => r.c.value + page,
                // The thumb: 16 bits are enough for a camera's ranges.
                4 | 5 => r.c.min + (wp >> 16 & 0xffff) as i32,
                6 => r.c.min,
                7 => r.c.max,
                _ => return 1,
            };
            let to = (r.c.min + (to - r.c.min) / step * step).clamp(r.c.min, r.c.max);
            if to != r.c.value {
                r.set(driver, *camera, to, false);
                r.show(h, i as u16);
            }
            1
        }
        (WM_COMMAND, d) => {
            let id = wp as u16;
            // A double click in the list is OK.
            let id = if id == LIST && wp >> 16 == 2 { OK } else { id };
            match d {
                Dialog::Format { at, .. } if id == OK => *at = unsafe { SendMessageW(item(h, LIST), LB_GETCURSEL, 0, 0) },
                Dialog::Source { driver, camera, rows } => {
                    for (i, r) in rows.iter_mut().enumerate() {
                        if id == CANCEL {
                            let (v, a) = r.was;
                            r.set(driver, *camera, v, a);
                        } else if id == DEFAULTS {
                            let (v, a) = (r.c.default, r.auto.is_some());
                            r.set(driver, *camera, v, a);
                            r.show(h, i as u16);
                        } else if id == AUTO + i as u16 {
                            let on = unsafe { SendMessageW(lp as u32, BM_GETCHECK, 0, 0) } != 0;
                            let v = r.c.value;
                            r.set(driver, *camera, v, on);
                            if let Ok(c) = driver.control(*camera, r.id) {
                                r.c.value = c.value;
                            }
                            r.show(h, i as u16);
                        }
                    }
                }
                _ => {}
            }
            if id == OK || id == CANCEL {
                unsafe { EndDialog(h, (id == OK) as isize) };
            }
            1
        }
        _ => 0,
    }
}
