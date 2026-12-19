//! WM_CHAR as the web's keyboard events.

use std::cell::RefCell;
use std::collections::HashMap;

use os2::*;
use servo::{Code, Key, KeyState, KeyboardEvent, Location, Modifiers, NamedKey};

use crate::pm::{decode, high16, low16};

/// The keys by scan code (set 1, as PM has them), from 1.
const CODES: [Code; 0x58] = {
    use Code::*;
    [
        Escape, Digit1, Digit2, Digit3, Digit4, Digit5, Digit6, Digit7, Digit8, Digit9, Digit0, Minus, Equal, Backspace, Tab, //
        KeyQ, KeyW, KeyE, KeyR, KeyT, KeyY, KeyU, KeyI, KeyO, KeyP, BracketLeft, BracketRight, Enter, ControlLeft, //
        KeyA, KeyS, KeyD, KeyF, KeyG, KeyH, KeyJ, KeyK, KeyL, Semicolon, Quote, Backquote, ShiftLeft, Backslash, //
        KeyZ, KeyX, KeyC, KeyV, KeyB, KeyN, KeyM, Comma, Period, Slash, ShiftRight, NumpadMultiply, AltLeft, Space, CapsLock, //
        F1, F2, F3, F4, F5, F6, F7, F8, F9, F10, NumLock, ScrollLock, //
        Numpad7, Numpad8, Numpad9, NumpadSubtract, Numpad4, Numpad5, Numpad6, NumpadAdd, Numpad1, Numpad2, Numpad3, Numpad0, NumpadDecimal, //
        PrintScreen, Unidentified, IntlBackslash, F11, F12,
    ]
};

fn named(vk: ULONG) -> Option<(NamedKey, Code)> {
    Some(match vk {
        VK_BACKSPACE => (NamedKey::Backspace, Code::Backspace),
        VK_TAB | VK_BACKTAB => (NamedKey::Tab, Code::Tab),
        VK_NEWLINE => (NamedKey::Enter, Code::Enter),
        VK_ENTER => (NamedKey::Enter, Code::NumpadEnter),
        VK_SHIFT => (NamedKey::Shift, Code::ShiftLeft),
        VK_CTRL => (NamedKey::Control, Code::ControlLeft),
        VK_ALT => (NamedKey::Alt, Code::AltLeft),
        VK_ALTGRAF => (NamedKey::AltGraph, Code::AltRight),
        VK_PAUSE => (NamedKey::Pause, Code::Pause),
        VK_CAPSLOCK => (NamedKey::CapsLock, Code::CapsLock),
        VK_ESC => (NamedKey::Escape, Code::Escape),
        VK_PAGEUP => (NamedKey::PageUp, Code::PageUp),
        VK_PAGEDOWN => (NamedKey::PageDown, Code::PageDown),
        VK_END => (NamedKey::End, Code::End),
        VK_HOME => (NamedKey::Home, Code::Home),
        VK_LEFT => (NamedKey::ArrowLeft, Code::ArrowLeft),
        VK_UP => (NamedKey::ArrowUp, Code::ArrowUp),
        VK_RIGHT => (NamedKey::ArrowRight, Code::ArrowRight),
        VK_DOWN => (NamedKey::ArrowDown, Code::ArrowDown),
        VK_INSERT => (NamedKey::Insert, Code::Insert),
        VK_DELETE => (NamedKey::Delete, Code::Delete),
        VK_F1 => (NamedKey::F1, Code::F1),
        VK_F2 => (NamedKey::F2, Code::F2),
        VK_F3 => (NamedKey::F3, Code::F3),
        VK_F4 => (NamedKey::F4, Code::F4),
        VK_F5 => (NamedKey::F5, Code::F5),
        VK_F6 => (NamedKey::F6, Code::F6),
        VK_F7 => (NamedKey::F7, Code::F7),
        VK_F8 => (NamedKey::F8, Code::F8),
        VK_F9 => (NamedKey::F9, Code::F9),
        VK_F10 => (NamedKey::F10, Code::F10),
        VK_F11 => (NamedKey::F11, Code::F11),
        VK_F12 => (NamedKey::F12, Code::F12),
        _ => return None,
    })
}

pub fn modifiers(kc: u32) -> Modifiers {
    let mut m = Modifiers::empty();
    m.set(Modifiers::SHIFT, kc & KC_SHIFT != 0);
    m.set(Modifiers::CONTROL, kc & KC_CTRL != 0);
    m.set(Modifiers::ALT, kc & KC_ALT != 0);
    m
}

thread_local!(static DOWN: RefCell<HashMap<usize, Key>> = RefCell::default());

/// None: nothing a page can use (a dead key waiting for its letter).
pub fn event(mp1: MPARAM, mp2: MPARAM) -> Option<KeyboardEvent> {
    let (fl, ch, vk) = (low16(mp1), low16(mp2), high16(mp2));
    let repeat = high16(mp1) & 0xff;
    let scan = (high16(mp1) >> 8) as usize;
    if fl & KC_DEADKEY != 0 {
        return None;
    }
    let mut code = if fl & KC_SCANCODE != 0 { scan.checked_sub(1).and_then(|i| CODES.get(i)).copied() } else { None }.unwrap_or(Code::Unidentified);
    let key = match named(vk).filter(|_| fl & KC_VIRTUALKEY != 0) {
        Some((k, c)) => {
            // (The number pad's and the grey keys share scan codes.)
            if code != Code::ShiftRight {
                code = c;
            }
            Key::Named(k)
        }
        // PM does not say which character a key let go was for.
        None if fl & KC_KEYUP != 0 => DOWN.with_borrow_mut(|d| d.remove(&scan))?,
        None if ch & 0xff >= 0x20 => {
            let k = Key::Character(decode(&[ch as u8]));
            DOWN.with_borrow_mut(|d| d.insert(scan, k.clone()));
            k
        }
        None => return None,
    };
    let state = if fl & KC_KEYUP != 0 { KeyState::Up } else { KeyState::Down };
    Some(KeyboardEvent::new_without_event(state, key, code, Location::Standard, modifiers(fl), fl & KC_PREVDOWN != 0 || repeat > 1, false))
}
