//! W32RICH.DLL: RICHED32 and RICHED20 of rs2's Win32 layer (docs/WIN32.md,
//! "Rich edit"). The kernel maps both DLL names here. Written as
//! Windows' is, as a client of USER32 and GDI32 (W32USER):
//!
//! - doc.rs: the text with its character and paragraph formats;
//! - layout.rs: fonts, lines (word wrap, indents, alignment, bullets)
//!   and drawing, for the screen and for EM_FORMATRANGE's printer DC;
//! - rtf.rs: the RTF reader and writer (EM_STREAMIN, EM_STREAMOUT);
//! - edit.rs: the window procedure, its messages, keys, mouse, the
//!   clipboard and undo;
//! - tom.rs: IRichEditOle and the Text Object Model.
//!
//! The classes: RICHEDIT (RichEdit 1.0, ANSI: a paragraph break is
//! CR LF, two character positions, as Delphi's TRichEdit expects),
//! RichEdit20A and RichEdit20W (2.0: a paragraph break is CR alone).

#![no_std]
#![no_main]
#![allow(non_snake_case)]
#![allow(clippy::missing_safety_doc)]

extern crate alloc;
extern crate os2;

mod doc;
mod edit;
mod layout;
mod rtf;
mod thunks;
mod win;

use core::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use win::*;

pub static HMOD: AtomicU32 = AtomicU32::new(0);
static DONE: AtomicBool = AtomicBool::new(false);

const CS_DBLCLKS: u32 = 0x8;
const CS_GLOBALCLASS: u32 = 0x4000;

unsafe extern "C" {
    fn __w32t_Rs2RichProc10();
    fn __w32t_Rs2RichProcA();
    fn __w32t_Rs2RichProcW();
    fn __w32t_Rs2RichListProc();
}

fn register() {
    if DONE.swap(true, Ordering::Relaxed) {
        return;
    }
    let hinst = HMOD.load(Ordering::Relaxed);
    let cursor = unsafe { LoadCursorW(0, 32513) }; // IDC_IBEAM
    let procs = [__w32t_Rs2RichProc10 as *const () as usize as u32, __w32t_Rs2RichProcA as *const () as usize as u32, __w32t_Rs2RichProcW as *const () as usize as u32];
    // MSFTEDIT (4.1) is RichEdit20W by its own name.
    let procs = procs.into_iter().chain([procs[2]]);
    for ((name, wide), proc_) in [("RICHEDIT", false), ("RichEdit20A", false), ("RichEdit20W", true), ("RICHEDIT50W", true)].into_iter().zip(procs) {
        let mut wc = WndClass {
            style: CS_GLOBALCLASS | CS_DBLCLKS,
            proc_,
            cls_extra: 0,
            wnd_extra: 4,
            hinst,
            icon: 0,
            cursor,
            background: 0,
            menu: 0,
            name: 0,
        };
        if wide {
            let n: alloc::vec::Vec<u16> = name.encode_utf16().chain(core::iter::once(0)).collect();
            wc.name = n.as_ptr() as u32;
            unsafe { RegisterClassW(&wc) };
        } else {
            let n: alloc::vec::Vec<u8> = name.bytes().chain(core::iter::once(0)).collect();
            wc.name = n.as_ptr() as u32;
            unsafe { RegisterClassA(&wc) };
        }
    }
}

#[unsafe(no_mangle)]
#[unsafe(link_section = ".text.start")]
pub extern "C" fn _start(hmod: u32, flag: u32) -> u32 {
    // Windows' RICHED32/RICHED20 register their classes when they load.
    if flag == 0 {
        HMOD.store(hmod, Ordering::Relaxed);
        register();
    }
    1
}

/// CreateTextServices: windowless rich edit is not here.
#[unsafe(no_mangle)]
pub extern "stdcall" fn CreateTextServices(_outer: u32, _host: u32, pp: *mut u32) -> u32 {
    if !pp.is_null() {
        unsafe { *pp = 0 };
    }
    0x8000_4001 // E_NOTIMPL
}

/// What USER32's list box is (REListBox20W passes messages on to it).
static LIST_PROC: AtomicU32 = AtomicU32::new(0);

/// REListBox20W: a list box whose tab stops are also set as rich edit's
/// are, by EM_SETPARAFORMAT (PARAFORMAT: dwMask at 4, cTabCount at 26,
/// rgxTabs in twips from 28).
#[unsafe(no_mangle)]
pub extern "stdcall" fn Rs2RichListProc(h: u32, m: u32, w: u32, l: u32) -> u32 {
    const EM_SETPARAFORMAT: u32 = 0x447;
    const PFM_TABSTOPS: u32 = 0x10;
    const LB_SETTABSTOPS: u32 = 0x192;
    let list = LIST_PROC.load(Ordering::Relaxed);
    if m != EM_SETPARAFORMAT {
        return unsafe { CallWindowProcW(list, h, m, w, l) };
    }
    if l == 0 {
        return 0;
    }
    let rd = |o: u32| unsafe { ((l + o) as *const u32).read_unaligned() };
    if rd(4) & PFM_TABSTOPS != 0 {
        let n = (rd(24) >> 16).min(32);
        let base = unsafe { GetDialogBaseUnits() & 0xffff }.max(1) as i32;
        // Twips to pixels (96 to the inch) to dialog units.
        let tabs: alloc::vec::Vec<i32> = (0..n).map(|k| ((rd(28 + 4 * k) & 0xff_ffff) as i32 / 15 * 4 + base - 1) / base).collect();
        unsafe {
            CallWindowProcW(list, h, LB_SETTABSTOPS, n, tabs.as_ptr() as u32);
            InvalidateRect(h, core::ptr::null(), 1);
        }
    }
    1
}

/// REExtendedRegisterClass: rich edit's list box and combo box
/// (PowerPoint's dialogs), which take the standard ones' messages. Here
/// they are USER32's list box and combo box under these names.
#[unsafe(no_mangle)]
pub extern "stdcall" fn REExtendedRegisterClass() -> i32 {
    register();
    static LISTS: AtomicBool = AtomicBool::new(false);
    if LISTS.swap(true, Ordering::Relaxed) {
        return 1;
    }
    let wide = |s: &str| -> alloc::vec::Vec<u16> { s.encode_utf16().chain(core::iter::once(0)).collect() };
    for (base, name) in [("ListBox", "REListBox20W"), ("ComboBox", "REComboBox20W")] {
        let (base, name) = (wide(base), wide(name));
        let mut wc = WndClass { style: 0, proc_: 0, cls_extra: 0, wnd_extra: 0, hinst: 0, icon: 0, cursor: 0, background: 0, menu: 0, name: 0 };
        if unsafe { GetClassInfoW(0, base.as_ptr(), &mut wc) } == 0 {
            return 0;
        }
        wc.style |= CS_GLOBALCLASS;
        wc.hinst = HMOD.load(Ordering::Relaxed);
        wc.name = name.as_ptr() as u32;
        if LIST_PROC.load(Ordering::Relaxed) == 0 {
            LIST_PROC.store(wc.proc_, Ordering::Relaxed); // (the first: the list box)
            wc.proc_ = __w32t_Rs2RichListProc as *const () as usize as u32;
        }
        if unsafe { RegisterClassW(&wc) } == 0 {
            return 0;
        }
    }
    1
}
