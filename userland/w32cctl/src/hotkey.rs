//! The hot key control (msctls_hotkey32, HOTKEY_CLASS): an edit-like
//! box that shows the key combination typed into it ("Ctrl + Alt + A").
//! A key with modifiers held becomes the hot key; the modifiers alone
//! show as they are held; Backspace, Delete or Space without modifiers
//! clear it. HKM_SETRULES names combinations that are not allowed, and
//! the modifiers to use instead. A change is EN_CHANGE to the parent.

use alloc::vec::Vec;

use crate::ctl::*;
use crate::win::*;

const HKM_SETHOTKEY: u32 = 0x401;
const HKM_GETHOTKEY: u32 = 0x402;
const HKM_SETRULES: u32 = 0x403;

const HOTKEYF_SHIFT: u8 = 0x1;
const HOTKEYF_CONTROL: u8 = 0x2;
const HOTKEYF_ALT: u8 = 0x4;
const HOTKEYF_EXT: u8 = 0x8;

const HKCOMB_NONE: u32 = 0x1;
const HKCOMB_S: u32 = 0x2;
const HKCOMB_C: u32 = 0x4;
const HKCOMB_A: u32 = 0x8;
const HKCOMB_SC: u32 = 0x10;
const HKCOMB_SA: u32 = 0x20;
const HKCOMB_CA: u32 = 0x40;
const HKCOMB_SCA: u32 = 0x80;

const WM_KEYUP: u32 = 0x101;
const WM_SYSKEYDOWN: u32 = 0x104;
const WM_SYSKEYUP: u32 = 0x105;
const WM_SYSCHAR: u32 = 0x106;
const EN_CHANGE: u32 = 0x300;

const VK_BACK: u32 = 0x08;
const VK_SHIFT: u32 = 0x10;
const VK_CONTROL: u32 = 0x11;
const VK_MENU: u32 = 0x12;
const VK_SPACE: u32 = 0x20;
const VK_DELETE: u32 = 0x2e;

struct HotKey {
    vk: u8,
    mods: u8,
    /// HKM_SETRULES: the combinations not allowed, and the modifiers
    /// used instead.
    invalid: u32,
    default_mods: u8,
    /// Modifiers held now (while no key is chosen).
    held: u8,
    font: u32,
}

fn st(h: u32) -> Option<&'static mut HotKey> {
    state::<HotKey>(h)
}

fn held_mods() -> u8 {
    let down = |vk: i32| unsafe { GetKeyState(vk) } < 0;
    (if down(VK_SHIFT as i32) { HOTKEYF_SHIFT } else { 0 }) | (if down(VK_CONTROL as i32) { HOTKEYF_CONTROL } else { 0 }) | (if down(VK_MENU as i32) { HOTKEYF_ALT } else { 0 })
}

/// The rule bit of a modifier combination.
fn combo_bit(m: u8) -> u32 {
    match m & (HOTKEYF_SHIFT | HOTKEYF_CONTROL | HOTKEYF_ALT) {
        0 => HKCOMB_NONE,
        HOTKEYF_SHIFT => HKCOMB_S,
        HOTKEYF_CONTROL => HKCOMB_C,
        HOTKEYF_ALT => HKCOMB_A,
        0x3 => HKCOMB_SC,
        0x5 => HKCOMB_SA,
        0x6 => HKCOMB_CA,
        _ => HKCOMB_SCA,
    }
}

/// Keys whose scan codes are "extended" (HOTKEYF_EXT).
fn extended(vk: u8) -> bool {
    matches!(vk, 0x21..=0x28 | 0x2d | 0x2e | 0x6f | 0x90)
}

/// A key's name, as GetKeyNameText says it.
fn key_name(vk: u8, ext: bool) -> Vec<u16> {
    let scan = unsafe { MapVirtualKeyW(vk as u32, 0) };
    let lp = (scan & 0xff) << 16 | if ext { 1 << 24 } else { 0 };
    let mut b = [0u16; 64];
    let n = unsafe { GetKeyNameTextW(lp, b.as_mut_ptr(), 64) }.max(0) as usize;
    if n > 0 {
        return b[..n].to_vec();
    }
    match vk {
        0x30..=0x39 | 0x41..=0x5a => alloc::vec![vk as u16],
        0x70..=0x87 => wz_noz(&alloc::format!("F{}", vk - 0x6f)),
        _ => wz_noz(&alloc::format!("#{vk}")),
    }
}

fn wz_noz(s: &str) -> Vec<u16> {
    s.bytes().map(u16::from).collect()
}

/// What the control shows.
fn text(t: &HotKey) -> Vec<u16> {
    let mods = if t.vk != 0 { t.mods } else { t.held };
    let mut v = Vec::new();
    for (bit, name) in [(HOTKEYF_CONTROL, "Ctrl"), (HOTKEYF_SHIFT, "Shift"), (HOTKEYF_ALT, "Alt")] {
        if mods & bit != 0 {
            v.extend(wz_noz(name));
            v.extend(wz_noz(" + "));
        }
    }
    if t.vk != 0 {
        v.extend(key_name(t.vk, t.mods & HOTKEYF_EXT != 0));
    } else if mods == 0 {
        v.extend(wz_noz("None"));
    }
    v
}

fn changed(h: u32) {
    invalidate(h);
    place_caret(h);
    let parent = unsafe { GetParent(h) };
    if parent != 0 {
        let id = unsafe { GetWindowLongW(h, GWL_ID) } & 0xffff;
        unsafe { SendMessageW(parent, WM_COMMAND, (EN_CHANGE << 16 | id) as usize, h as usize) };
    }
}

fn place_caret(h: u32) {
    let Some(t) = st(h) else { return };
    if unsafe { GetFocus() } != h {
        return;
    }
    let d = FontDc::new(h, t.font);
    let (w, _) = text_size(d.hdc, &text(t));
    unsafe { SetCaretPos(2 + w, 2) };
}

fn on_paint(h: u32) {
    let Some(t) = st(h) else { return };
    let c = client(h);
    let enabled = unsafe { IsWindowEnabled(h) } != 0;
    let s = text(t);
    paint(h, t.font, |hdc| {
        fill(hdc, &c, if enabled { COLOR_WINDOW } else { COLOR_BTNFACE });
        let r = Rect::new(c.l + 2, c.t + 2, c.r, c.b);
        draw_text(hdc, &s, &r, DT_LEFT | DT_SINGLELINE | DT_NOPREFIX, sys(if enabled { COLOR_WINDOWTEXT } else { COLOR_GRAYTEXT }));
    });
}

fn key_down(h: u32, vk: usize) {
    let Some(t) = st(h) else { return };
    let mods = held_mods();
    match vk as u32 {
        VK_SHIFT | VK_CONTROL | VK_MENU => {
            // Modifiers alone: shown while held (a key chosen goes).
            t.vk = 0;
            t.mods = 0;
            t.held = mods;
            changed(h);
        }
        VK_BACK | VK_DELETE | VK_SPACE if mods == 0 => {
            t.vk = 0;
            t.mods = 0;
            t.held = 0;
            changed(h);
        }
        _ => {
            let mut m = mods;
            if t.invalid & combo_bit(m) != 0 {
                m = t.default_mods;
            }
            if extended(vk as u8) {
                m |= HOTKEYF_EXT;
            }
            t.vk = vk as u8;
            t.mods = m;
            t.held = 0;
            changed(h);
        }
    }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn Rs2CctlHotKeyProc(h: u32, m: u32, w: usize, l: usize) -> usize {
    match m {
        WM_NCCREATE => {
            set_state(h, HotKey { vk: 0, mods: 0, invalid: 0, default_mods: 0, held: 0, font: 0 });
            return unsafe { DefWindowProcW(h, m, w, l) };
        }
        WM_NCDESTROY => {
            drop_state::<HotKey>(h);
            return unsafe { DefWindowProcW(h, m, w, l) };
        }
        _ => {}
    }
    let Some(t) = st(h) else { return unsafe { DefWindowProcW(h, m, w, l) } };
    match m {
        WM_PAINT | WM_PRINTCLIENT => {
            paint_message(m, w);
            on_paint(h);
            0
        }
        WM_ERASEBKGND => 1,
        WM_SETFONT => {
            t.font = w as u32;
            if l != 0 {
                invalidate(h);
            }
            0
        }
        WM_GETFONT => crate::handle(t.font),
        WM_SETFOCUS => {
            let fh = font_height(h, t.font);
            unsafe {
                CreateCaret(h, 0, 1, fh);
                ShowCaret(h);
            }
            place_caret(h);
            0
        }
        WM_KILLFOCUS => {
            // Modifiers let go of with no key: back to the hot key.
            t.held = 0;
            invalidate(h);
            unsafe { DestroyCaret() };
            0
        }
        WM_LBUTTONDOWN => {
            unsafe { SetFocus(h) };
            0
        }
        WM_ENABLE => {
            invalidate(h);
            0
        }
        WM_GETDLGCODE => 0x81, // DLGC_WANTCHARS | DLGC_WANTARROWS
        WM_KEYDOWN | WM_SYSKEYDOWN => {
            key_down(h, w);
            0
        }
        WM_KEYUP | WM_SYSKEYUP => {
            // Letting go of modifiers with no key chosen shows what is
            // still held.
            if t.vk == 0 {
                let held = held_mods();
                if held != t.held {
                    t.held = held;
                    changed(h);
                }
            }
            0
        }
        WM_CHAR | WM_SYSCHAR => 0,
        HKM_SETHOTKEY => {
            t.vk = w as u8;
            t.mods = (w >> 8) as u8;
            t.held = 0;
            invalidate(h);
            place_caret(h);
            0
        }
        HKM_GETHOTKEY => crate::handle(t.vk as u32 | (t.mods as u32) << 8),
        HKM_SETRULES => {
            t.invalid = w as u32;
            t.default_mods = l as u8;
            0
        }
        _ => unsafe { DefWindowProcW(h, m, w, l) },
    }
}
