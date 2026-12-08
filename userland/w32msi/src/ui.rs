//! The internal UI: message boxes for errors, warnings and questions at
//! the basic level and above; the full UI's dialogs (dialog.rs) get the
//! progress messages.

use msi::host::*;
use msi::Record;

use crate::host::{message_text, Win32Host};
use crate::win::*;

/// The progress window of the basic UI (none yet).
#[derive(Default)]
pub struct Progress {}

impl Progress {
    pub fn close(&mut self) {}
}

pub fn internal(h: &mut Win32Host, kind: u32, rec: &Record) -> i32 {
    let level = h.ui_level & 0x0f;
    if level <= 2 {
        // INSTALLUILEVEL_NONE (or a level we do not know).
        return 0;
    }
    if level >= 4 {
        if let Some(r) = crate::dialog::message(kind, rec) {
            if r == 2 {
                h.cancelled = true;
            }
            return r;
        }
    }
    match kind & 0xff00_0000 {
        MSG_FATALEXIT | MSG_ERROR | MSG_WARNING | MSG_USER => {
            let text = message_text(kind, rec);
            if text.is_empty() {
                return 0;
            }
            let flags = kind & 0x00ff_ffff;
            let icon = if flags & 0xf0 != 0 {
                0
            } else if kind & 0xff00_0000 == MSG_WARNING {
                0x30
            } else if kind & 0xff00_0000 == MSG_USER {
                0x40
            } else {
                0x10
            };
            unsafe { MessageBoxW(0, wz(&text).as_ptr(), wz("Windows Installer").as_ptr(), flags | icon | 0x2000) }
        }
        _ => 0,
    }
}
