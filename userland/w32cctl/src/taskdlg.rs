//! Task dialogs (TaskDialogIndirect, TaskDialog): a message box with an
//! instruction, buttons with texts of the program's own (as plain buttons
//! or, for command links, one below the other), radio buttons and a check
//! box. Sublime Text asks its questions with it.
//!
//! Left out: the parts that unfold (the expanded information is shown),
//! progress bars, pages changed while it is open, and links that can be
//! clicked (their text is shown).

use alloc::vec::Vec;

use crate::win::*;

unsafe extern "stdcall" {
    #[link_name = "W32USER.DialogBoxIndirectParamW"]
    fn DialogBoxIndirectParamW(hi: usize, t: *const u8, owner: u32, p: usize, lp: usize) -> isize;
    #[link_name = "W32USER.EndDialog"]
    fn EndDialog(h: u32, r: isize) -> i32;
    #[link_name = "W32USER.LoadIconW"]
    fn LoadIconW(hinst: usize, n: usize) -> u32;
    #[link_name = "W32USER.CreateFontIndirectW"]
    fn CreateFontIndirectW(lf: *const u8) -> u32;
    #[link_name = "W32USER.GetDlgItem"]
    fn GetDlgItem(h: u32, id: i32) -> u32;
}

unsafe extern "C" {
    #[cfg_attr(target_arch = "x86_64", link_name = "Rs2CctlTaskProc")]
    fn __w32t_Rs2CctlTaskProc();
}

/// TASKDIALOGCONFIG and TASKDIALOG_BUTTON, packed as the headers have it.
#[repr(C, packed)]
pub struct Config {
    size: u32,
    owner: usize,
    hinst: usize,
    flags: u32,
    common: u32,
    title: usize,
    icon: usize,
    instruction: usize,
    content: usize,
    n_buttons: u32,
    buttons: *const Button,
    default_button: i32,
    n_radios: u32,
    radios: *const Button,
    default_radio: i32,
    verification: usize,
    expanded: usize,
    expanded_control: usize,
    collapsed_control: usize,
    footer_icon: usize,
    footer: usize,
    callback: usize,
    callback_data: usize,
    width: u32,
}

#[repr(C, packed)]
pub struct Button {
    id: i32,
    text: usize,
}

const TDF_ENABLE_HYPERLINKS: u32 = 0x1;
const TDF_USE_HICON_MAIN: u32 = 0x2;
const TDF_ALLOW_CANCEL: u32 = 0x8;
const TDF_COMMAND_LINKS: u32 = 0x10 | 0x20;
const TDF_VERIFICATION_CHECKED: u32 = 0x100;
const TDF_CALLBACK_TIMER: u32 = 0x800;
const TDF_NO_DEFAULT_RADIO: u32 = 0x4000;

const TDN_CREATED: u32 = 0;
const TDN_BUTTON_CLICKED: u32 = 2;
const TDN_TIMER: u32 = 4;
const TDN_DESTROYED: u32 = 5;
const TDN_RADIO_CLICKED: u32 = 6;
const TDN_CONSTRUCTED: u32 = 7;
const TDN_VERIFICATION_CLICKED: u32 = 8;
const TDM_CLICK_BUTTON: u32 = 0x400 + 102;

const WM_SETFONT: u32 = 0x30;
const WM_CLOSE: u32 = 0x10;
const WM_DESTROY: u32 = 2;
const WM_INITDIALOG: u32 = 0x110;
const WM_COMMAND: u32 = 0x111;
const WM_TIMER: u32 = 0x113;
const BM_GETCHECK: u32 = 0xf0;
const BM_SETCHECK: u32 = 0xf1;
const IDCANCEL: i32 = 2;
/// The controls' IDs the program does not choose: radio buttons from
/// RADIO on, by number.
const VERIFY: i32 = 0x7001;
const RADIO: i32 = 0x7100;

const E_INVALIDARG: u32 = 0x8007_0057;
const E_FAIL: u32 = 0x8000_4005;

struct Dlg<'a> {
    c: &'a Config,
    buttons: Vec<(i32, Vec<u16>)>,
    radio: i32,
    verified: bool,
    font: u32,
    result: i32,
}

/// A text argument: a string, or a string resource's number.
fn text(c: &Config, p: usize) -> Vec<u16> {
    let mut v = if p == 0 {
        return Vec::new();
    } else if p < 0x1_0000 {
        let mut b = alloc::vec![0u16; 1024];
        let n = unsafe { LoadStringW(c.hinst, p as u32, b.as_mut_ptr(), 1024) };
        b.truncate(n.max(0) as usize);
        b
    } else {
        let s = p as *const u16;
        (0..).map(|i| unsafe { s.add(i).read_unaligned() }).take_while(|&c| c != 0).collect()
    };
    if c.flags & TDF_ENABLE_HYPERLINKS != 0 {
        // <a href="...">text</a>: the text.
        let mut out = Vec::new();
        let mut i = 0;
        while i < v.len() {
            let tag = |s: &str| v[i..].len() >= s.len() && s.bytes().zip(&v[i..]).all(|(a, &b)| a as u16 == b | if b < 0x80 && (b as u8).is_ascii_uppercase() { 32 } else { 0 });
            if tag("<a ") || tag("</a>") {
                i += v[i..].iter().position(|&c| c == b'>' as u16).map_or(v.len() - i, |n| n + 1);
            } else {
                out.push(v[i]);
                i += 1;
            }
        }
        v = out;
    }
    v
}

fn dlg<'a>(h: u32) -> Option<&'a mut Dlg<'a>> {
    let p = unsafe { GetPropW(h, wz("Rs2TaskDialog").as_ptr()) };
    (p != 0).then(|| unsafe { &mut *(p as *mut Dlg) })
}

fn tell(d: &Dlg, h: u32, m: u32, w: usize, l: usize) -> usize {
    let (f, data) = (d.c.callback, d.c.callback_data);
    if f == 0 {
        return 0;
    }
    unsafe {
        let f: extern "stdcall" fn(usize, u32, usize, usize, usize) -> usize = core::mem::transmute(f);
        f(crate::handle(h), m, w, l, data) & 0xffff_ffff
    }
}

/// How large a text is, at most `w` wide.
fn measure(h: u32, font: u32, t: &[u16], w: i32) -> (i32, i32) {
    let mut r = Rect { l: 0, t: 0, r: w, b: 0 };
    unsafe {
        let dc = GetDC(h);
        let old = SelectObject(dc, font);
        // DT_WORDBREAK, DT_CALCRECT, DT_NOPREFIX
        DrawTextW(dc, t.as_ptr(), t.len() as i32, &mut r, 0x10 | 0x400 | 0x800);
        SelectObject(dc, old);
        ReleaseDC(h, dc);
    }
    (r.r - r.l, r.b - r.t)
}

fn control(h: u32, class: &str, t: &[u16], style: u32, r: [i32; 4], id: i32, font: u32) -> u32 {
    let z: Vec<u16> = t.iter().copied().chain([0]).collect();
    // WS_CHILD, WS_VISIBLE
    let c = unsafe { CreateWindowExW(0, wz(class).as_ptr(), z.as_ptr(), 0x5000_0000 | style, r[0], r[1], r[2], r[3], h, id as u32, 0, 0) };
    unsafe { SendMessageW(c, WM_SETFONT, crate::handle(font), 1) };
    c
}

/// Lay the dialog out and size it.
fn build(d: &mut Dlg, h: u32) {
    let c = d.c;
    let font = unsafe { GetStockObject(17) };
    // The instruction's font: larger.
    let mut lf = [0u8; 92];
    unsafe { GetObjectW(font, 92, lf.as_mut_ptr()) };
    let height = i32::from_le_bytes(lf[0..4].try_into().unwrap());
    lf[0..4].copy_from_slice(&(height * 5 / 4).to_le_bytes());
    lf[16..20].copy_from_slice(&600i32.to_le_bytes());
    d.font = unsafe { CreateFontIndirectW(lf.as_ptr()) };
    let line = measure(h, font, &wz("Xg")[..2], 1000).1.max(8);
    let gap = line * 3 / 4;
    let links = c.flags & TDF_COMMAND_LINKS != 0 && c.n_buttons != 0;

    let button_h = line * 7 / 4;
    let widths: Vec<i32> = d.buttons.iter().map(|b| (measure(h, font, &b.1, 1000).0 + 2 * line).max(5 * line)).collect();
    let row: i32 = widths.iter().map(|w| w + gap / 2).sum();
    let (screen_w, screen_h) = unsafe { (GetSystemMetrics(0), GetSystemMetrics(1)) };

    let icon = match (c.flags & TDF_USE_HICON_MAIN != 0, c.icon) {
        (_, 0) => 0,
        (true, i) => i as u32,
        (false, i) => match i & 0xffff {
            // TD_WARNING_ICON, TD_ERROR_ICON, TD_INFORMATION_ICON
            0xffff => unsafe { LoadIconW(0, 32515) },
            0xfffe => unsafe { LoadIconW(0, 32513) },
            0xfffd | 0xfffc => unsafe { LoadIconW(0, 32516) },
            _ => unsafe { LoadIconW(c.hinst, i) },
        },
    };
    let indent = if icon != 0 { 32 + gap } else { 0 };

    let parts = [(text(c, c.instruction), d.font), (text(c, c.content), font), (text(c, c.expanded), font)];
    let footer = text(c, c.footer);
    let verify = text(c, c.verification);
    let radios: Vec<(i32, Vec<u16>)> = (0..c.n_radios as usize).map(|i| unsafe { c.radios.add(i).read_unaligned() }).map(|b| (b.id, text(c, b.text))).collect();
    // As wide as the text asks for, within reason.
    let most = (screen_w * 3 / 5).min(line * 36);
    let wide = |v: i32| v.min(most);
    let mut inner = (line * 20).max(if links { 0 } else { row });
    for (t, f) in &parts {
        inner = inner.max(wide(measure(h, *f, t, most).0) + indent);
    }
    for (_, t) in &radios {
        inner = inner.max(wide(measure(h, font, t, most).0 + 2 * line) + indent);
    }
    inner = inner.max(wide(measure(h, font, &footer, most).0)).max(wide(measure(h, font, &verify, most).0 + 2 * line));
    if links {
        inner = inner.max(wide(widths.iter().copied().max().unwrap_or(0)));
    }
    inner = inner.min(screen_w - 4 * gap);

    let left = gap;
    let mut y = gap;
    if icon != 0 {
        let s = control(h, "STATIC", &[], 3, [left, y, 32, 32], -1, font); // SS_ICON
        unsafe { SendMessageW(s, 0x170, crate::handle(icon), 0) }; // STM_SETICON
    }
    for (t, f) in &parts {
        if !t.is_empty() {
            let th = measure(h, *f, t, inner - indent).1;
            control(h, "STATIC", t, 0x80, [left + indent, y, inner - indent, th + 1], -1, *f); // SS_NOPREFIX
            y += th + gap;
        }
    }
    if icon != 0 {
        y = y.max(gap + 32 + gap);
    }
    d.radio = 0;
    for (i, (id, t)) in radios.iter().enumerate() {
        // BS_AUTORADIOBUTTON; the first begins the group.
        let style = 9 | 0x1_0000 | if i == 0 { 0x2_0000 } else { 0 };
        let b = control(h, "BUTTON", t, style, [left + indent, y, inner - indent, line * 5 / 4], RADIO + i as i32, font);
        let default = if c.default_radio == 0 { i == 0 } else { *id == c.default_radio };
        if default && c.flags & TDF_NO_DEFAULT_RADIO == 0 {
            unsafe { SendMessageW(b, BM_SETCHECK, 1, 0) };
            d.radio = *id;
        }
        y += line * 3 / 2;
    }
    if !radios.is_empty() {
        y += gap / 2;
    }
    let first = d.buttons.first().map_or(0, |b| b.0);
    let default = if d.buttons.iter().any(|b| b.0 == c.default_button) { c.default_button } else { first };
    let n_links = if links { c.n_buttons as usize } else { 0 };
    let style = |i: usize, id: i32| 0x1_0000 | (id == default) as u32 | if i == 0 { 0x2_0000 } else { 0 };
    for (i, (id, t)) in d.buttons.iter().take(n_links).enumerate() {
        let th = measure(h, font, t, inner - line).1;
        // BS_LEFT, BS_MULTILINE
        control(h, "BUTTON", t, style(i, *id) | 0x100 | 0x2000, [left, y, inner, th + line], *id, font);
        y += th + line + gap / 2;
    }
    if !verify.is_empty() {
        let b = control(h, "BUTTON", &verify, 3 | 0x1_0000 | 0x2_0000, [left, y, inner, line * 5 / 4], VERIFY, font); // BS_AUTOCHECKBOX
        d.verified = c.flags & TDF_VERIFICATION_CHECKED != 0;
        unsafe { SendMessageW(b, BM_SETCHECK, d.verified as usize, 0) };
        y += line * 5 / 4 + gap;
    }
    // The buttons, at the right.
    let row: i32 = widths[n_links..].iter().map(|w| w + gap / 2).sum::<i32>() - gap / 2;
    let mut x = left + inner - row;
    for (i, (id, t)) in d.buttons.iter().enumerate().skip(n_links) {
        control(h, "BUTTON", t, style(i - n_links, *id), [x, y, widths[i], button_h], *id, font);
        x += widths[i] + gap / 2;
    }
    if d.buttons.len() > n_links {
        y += button_h + gap;
    }
    if !footer.is_empty() {
        let th = measure(h, font, &footer, inner).1;
        control(h, "STATIC", &footer, 0x80, [left, y, inner, th + 1], -1, font);
        y += th + gap;
    }

    // The window around that, in the middle of its owner (or the screen).
    let (mut w, mut k) = (Rect { l: 0, t: 0, r: 0, b: 0 }, Rect { l: 0, t: 0, r: 0, b: 0 });
    unsafe {
        GetWindowRect(h, &mut w);
        GetClientRect(h, &mut k);
    }
    let ww = inner + 2 * gap + (w.r - w.l) - k.r;
    let wh = y + (w.b - w.t) - k.b;
    let mut o = Rect { l: 0, t: 0, r: screen_w, b: screen_h };
    let owner = c.owner as u32;
    if owner != 0 && unsafe { IsWindowVisible(owner) } != 0 {
        unsafe { GetWindowRect(owner, &mut o) };
    }
    let px = ((o.l + o.r - ww) / 2).clamp(0, (screen_w - ww).max(0));
    let py = ((o.t + o.b - wh) / 2).clamp(0, (screen_h - wh).max(0));
    unsafe {
        SetWindowPos(h, 0, px, py, ww, wh, 4); // SWP_NOZORDER
        SetFocus(GetDlgItem(h, default));
    }
}

/// A button is pressed: the dialog ends, unless the program wants it kept
/// (the callback's S_FALSE).
fn press(d: &mut Dlg, h: u32, id: i32) {
    if tell(d, h, TDN_BUTTON_CLICKED, id as usize, 0) != 1 {
        d.result = id;
        unsafe { EndDialog(h, 1) };
    }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn Rs2CctlTaskProc(h: u32, m: u32, w: usize, l: usize) -> usize {
    if m == WM_INITDIALOG {
        unsafe { SetPropW(h, wz("Rs2TaskDialog").as_ptr(), l) };
        let Some(d) = dlg(h) else { return 1 };
        build(d, h);
        tell(d, h, TDN_CONSTRUCTED, 0, 0);
        tell(d, h, TDN_CREATED, 0, 0);
        if d.c.flags & TDF_CALLBACK_TIMER != 0 {
            unsafe { SetTimer(h, 1, 200, 0) };
        }
        return 0; // The focus is set.
    }
    let Some(d) = dlg(h) else { return 0 };
    match m {
        WM_COMMAND => {
            // (Buttons' BN_CLICKED, and Esc's IDCANCEL.)
            let id = (w & 0xffff) as i32;
            if w >> 16 != 0 {
                return 0;
            }
            if id == VERIFY {
                d.verified = unsafe { SendMessageW(GetDlgItem(h, VERIFY), BM_GETCHECK, 0, 0) } != 0;
                tell(d, h, TDN_VERIFICATION_CLICKED, d.verified as usize, 0);
            } else if id >= RADIO && id < RADIO + d.c.n_radios as i32 {
                d.radio = unsafe { d.c.radios.add((id - RADIO) as usize).read_unaligned() }.id;
                tell(d, h, TDN_RADIO_CLICKED, d.radio as usize, 0);
            } else if d.buttons.iter().any(|b| b.0 & 0xffff == id) || (id == IDCANCEL && d.c.flags & TDF_ALLOW_CANCEL != 0) {
                let id = d.buttons.iter().find(|b| b.0 & 0xffff == id).map_or(id, |b| b.0);
                press(d, h, id);
            }
            1
        }
        WM_CLOSE => {
            if d.buttons.iter().any(|b| b.0 == IDCANCEL) || d.c.flags & TDF_ALLOW_CANCEL != 0 {
                press(d, h, IDCANCEL);
            }
            1
        }
        WM_TIMER if w == 1 => {
            tell(d, h, TDN_TIMER, 0, 0);
            1
        }
        WM_DESTROY => {
            tell(d, h, TDN_DESTROYED, 0, 0);
            unsafe {
                RemovePropW(h, wz("Rs2TaskDialog").as_ptr());
                DeleteObject(d.font);
            }
            0
        }
        TDM_CLICK_BUTTON => {
            press(d, h, w as i32);
            1
        }
        _ => 0,
    }
}

/// TaskDialogIndirect(config, pressed, radio, verified): an HRESULT.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn TaskDialogIndirect(c: *const Config, pressed: *mut i32, radio: *mut i32, verified: *mut i32) -> u32 {
    if c.is_null() || unsafe { (*c).size } as usize != size_of::<Config>() {
        return E_INVALIDARG;
    }
    let c = unsafe { &*c };
    let mut buttons: Vec<(i32, Vec<u16>)> = (0..c.n_buttons as usize).map(|i| unsafe { c.buttons.add(i).read_unaligned() }).map(|b| (b.id, text(c, b.text))).collect();
    for (bit, id, t) in [(1, 1, "OK"), (2, 6, "&Yes"), (4, 7, "&No"), (16, 4, "&Retry"), (8, 2, "Cancel"), (32, 8, "&Close")] {
        if c.common & bit != 0 {
            buttons.push((id, t.encode_utf16().collect()));
        }
    }
    if buttons.is_empty() {
        buttons.push((1, "OK".encode_utf16().collect()));
    }
    let mut d = Dlg { c, buttons, radio: 0, verified: false, font: 0, result: 0 };
    // A template with only the title: WS_POPUP, WS_CAPTION, WS_SYSMENU,
    // DS_MODALFRAME; no menu, the dialog class.
    let style = 0x8000_0000u32 | 0x00c0_0000 | 0x0008_0000 | 0x80;
    let mut t: Vec<u16> = alloc::vec![style as u16, (style >> 16) as u16, 0, 0, 0, 0, 0, 100, 50, 0, 0];
    let title = text(c, c.title);
    t.extend_from_slice(&title);
    t.extend([0, 0]);
    // (Aligned to a DWORD.)
    let mut tmpl = alloc::vec![0u32; t.len() / 2 + 1];
    unsafe { core::ptr::copy_nonoverlapping(t.as_ptr(), tmpl.as_mut_ptr() as *mut u16, t.len()) };
    let r = unsafe { DialogBoxIndirectParamW(c.hinst, tmpl.as_ptr() as *const u8, c.owner as u32, __w32t_Rs2CctlTaskProc as *const () as usize, &raw mut d as usize) };
    if r <= 0 {
        return E_FAIL;
    }
    unsafe {
        if !pressed.is_null() {
            *pressed = d.result;
        }
        if !radio.is_null() {
            *radio = d.radio;
        }
        if !verified.is_null() {
            *verified = d.verified as i32;
        }
    }
    0
}

/// TaskDialog(owner, module, title, instruction, content, buttons, icon,
/// pressed).
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn TaskDialog(owner: usize, hinst: usize, title: usize, instruction: usize, content: usize, common: u32, icon: usize, pressed: *mut i32) -> u32 {
    let mut c: Config = unsafe { core::mem::zeroed() };
    c.size = size_of::<Config>() as u32;
    (c.owner, c.hinst, c.title, c.instruction, c.content, c.common, c.icon) = (owner, hinst, title, instruction, content, common, icon);
    unsafe { TaskDialogIndirect(&c, pressed, core::ptr::null_mut(), core::ptr::null_mut()) }
}
