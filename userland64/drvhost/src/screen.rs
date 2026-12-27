//! The module's display: a thread that waits until the kernel has something
//! to show ([`painter`]). In the kernel the timer interrupt calls `update` and
//! `move_cursor` itself.

use core::ffi::c_void;

use rs2_ddk::process::{self as proto, DisplayWork};

use crate::ddk::DisplayObject;
use crate::{rt, sys};

/// A driver that is busy lets a move of the pointer pass without saying so
/// (in the kernel the next tick has it again): each is told this often more,
/// every few milliseconds.
const REPEAT: u32 = 8;
const REPEAT_MS: u32 = 4;

unsafe extern "C" fn painter(p: usize) {
    let o = unsafe { &*(p as *const DisplayObject) };
    let ctx = o.ctx as *mut c_void;
    let mut left = DisplayWork::default();
    let mut work = DisplayWork::default();
    let mut again = 0;
    loop {
        let rc = unsafe { sys::display_wait(&left, &mut work, if again > 0 { REPEAT_MS } else { u32::MAX }) };
        left.count = 0;
        match rc {
            0 => {}
            crate::ERROR_INTERRUPT => continue,
            _ => return,
        }
        again = if work.cursor & proto::CURSOR_NEW != 0 { REPEAT } else { again.saturating_sub(1) };
        let done = rt::guarded(|| unsafe {
            if let Some(update) = o.ops.update {
                let n = (work.count as usize).min(work.rects.len());
                let shown = work.rects[..n].iter().position(|r| !update(ctx, r[0], r[1], r[2], r[3])).unwrap_or(n);
                // The rest next time.
                left.rects[..n - shown].copy_from_slice(&work.rects[shown..n]);
                left.count = (n - shown) as u32;
            }
            if let Some(f) = o.ops.move_cursor
                && work.cursor & proto::CURSOR_SET != 0
            {
                f(ctx, work.x, work.y, work.cursor & proto::CURSOR_VISIBLE != 0);
            }
        });
        if done.is_none() {
            return;
        }
    }
}

/// (The object stays for good.)
pub fn start(o: *const DisplayObject) {
    if !rt::start_thread(painter, o as usize) {
        let why = "no thread for the display";
        unsafe { sys::panic(why.as_ptr(), why.len()) };
    }
}
