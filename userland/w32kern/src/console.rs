//! The console on the session's VIO and KBD: Windows' screen buffer calls
//! address the session's screen (one buffer), its colours are VIO's
//! attributes (the same bits), keys come from KbdCharIn.
//!
//! Text written while a colour other than the session's is set goes out
//! through VioWrtCharStrAtt, so that it has that colour; otherwise through
//! DosWrite like any text (and the session's ANSI support).

use alloc::vec::Vec;
use core::sync::atomic::{AtomicU32, Ordering};

use os2::vio::{call, ptr, Arg::W};

use crate::handles;
use crate::text::{from_wide, to_wide};
use crate::{err, fail, FALSE, TRUE};

unsafe extern "C" {
    #[link_name = "VIOCALLS.9"]
    fn VIOGETCURPOS();
    #[link_name = "VIOCALLS.15"]
    fn VIOSETCURPOS();
    #[link_name = "VIOCALLS.19"]
    fn VIOWRTTTY();
    #[link_name = "VIOCALLS.48"]
    fn VIOWRTCHARSTRATT();
    #[link_name = "VIOCALLS.13"]
    fn VIOWRTCHARSTR();
    #[link_name = "VIOCALLS.53"]
    fn VIOWRTNCHAR();
    #[link_name = "VIOCALLS.26"]
    fn VIOWRTNATTR();
    #[link_name = "VIOCALLS.24"]
    fn VIOREADCELLSTR();
    #[link_name = "VIOCALLS.10"]
    fn VIOWRTCELLSTR();
    #[link_name = "VIOCALLS.7"]
    fn VIOSCROLLUP();
    #[link_name = "VIOCALLS.47"]
    fn VIOSCROLLDN();
    #[link_name = "VIOCALLS.27"]
    fn VIOGETCURTYPE();
    #[link_name = "VIOCALLS.32"]
    fn VIOSETCURTYPE();
    #[link_name = "KBDCALLS.4"]
    fn KBDCHARIN();
    #[link_name = "KBDCALLS.22"]
    fn KBDPEEK();
    #[link_name = "KBDCALLS.13"]
    fn KBDFLUSHBUFFER();
}

fn entry(f: unsafe extern "C" fn()) -> usize {
    f as *const () as usize
}

/// A buffer for 16-bit calls that never crosses a 64 KB tile.
#[repr(C, align(256))]
struct Buf<const N: usize>([u8; N]);

const DEFAULT_ATTR: u32 = 0x07;
static ATTR: AtomicU32 = AtomicU32::new(DEFAULT_ATTR);
static MODE_IN: AtomicU32 = AtomicU32::new(0x7);
static MODE_OUT: AtomicU32 = AtomicU32::new(0x3);
/// Input records WriteConsoleInput queued: read before the keyboard's.
static INJECTED: crate::Global<alloc::collections::VecDeque<[u8; 20]>> = crate::Global::new(alloc::collections::VecDeque::new());

pub fn init() {}

/// Is OS/2 handle `hf` the console (a character device)?
pub fn is_console(hf: u32) -> bool {
    crate::file::handle_type(hf) == crate::file::FILE_TYPE_CHAR
}

/// The handles of the console's input besides standard input (CONIN$ and
/// duplicates): OS/2 has one console device for both directions.
static INPUTS: crate::Global<Vec<u32>> = crate::Global::new(Vec::new());

/// Is a console handle one for its input?
pub fn is_input(hf: u32) -> bool {
    hf == 0 || hf > 2 && INPUTS.with(|v| v.contains(&hf))
}

pub fn input(hf: u32) {
    INPUTS.with(|v| {
        if !v.contains(&hf) {
            v.push(hf);
        }
    });
}

/// The handle is closed.
pub fn input_closed(hf: u32) {
    INPUTS.with(|v| v.retain(|&x| x != hf));
}

fn size() -> (u16, u16) {
    match os2::vio::vio_get_mode() {
        Ok(m) => (m.col, m.row),
        Err(_) => (80, 25),
    }
}

fn cursor() -> (u16, u16) {
    let mut b = Buf([0u8; 8]);
    let row = ptr(b.0.as_mut_ptr());
    let col = ptr(unsafe { b.0.as_mut_ptr().add(2) });
    unsafe { call(entry(VIOGETCURPOS), &[row, col, W(0)]) };
    let b = unsafe { core::ptr::read_volatile(&b.0) };
    (u16::from_le_bytes([b[2], b[3]]), u16::from_le_bytes([b[0], b[1]]))
}

fn set_cursor(x: u16, y: u16) -> bool {
    unsafe { call(entry(VIOSETCURPOS), &[W(y), W(x), W(0)]) == 0 }
}

/// Write to an OS/2 handle: a console in a colour of its own through
/// VIO, everything else with DosWrite.
pub unsafe fn write(hf: u32, buf: *const u8, n: u32, done: &mut u32) -> u32 {
    let attr = ATTR.load(Ordering::Relaxed);
    if attr == DEFAULT_ATTR || !is_console(hf) {
        return unsafe { os2::DosWrite(hf, buf, n, done) };
    }
    let s = unsafe { core::slice::from_raw_parts(buf, n as usize) };
    write_attr(s, attr as u8);
    *done = n;
    0
}

/// Text at the cursor in attribute `attr`: runs of printable characters
/// with VioWrtCharStrAtt, control characters through VioWrtTTY.
fn write_attr(s: &[u8], attr: u8) {
    let mut i = 0;
    while i < s.len() {
        let j = s[i..].iter().position(|&c| c < 0x20).map_or(s.len(), |k| i + k);
        let mut rest = &s[i..j];
        while !rest.is_empty() {
            let (cols, rows) = size();
            let (x, y) = cursor();
            let room = (cols - x.min(cols - 1)) as usize;
            let k = rest.len().min(room);
            let mut b = Buf([0u8; 256]);
            let k = k.min(256);
            b.0[..k].copy_from_slice(&rest[..k]);
            let mut a = Buf([attr; 4]);
            let pb = ptr(b.0.as_ptr());
            let pa = ptr(a.0.as_mut_ptr());
            unsafe { call(entry(VIOWRTCHARSTRATT), &[pb, W(k as u16), W(y), W(x), pa, W(0)]) };
            let nx = x + k as u16;
            if nx >= cols {
                if y + 1 >= rows {
                    scroll_up(1);
                    set_cursor(0, rows - 1);
                } else {
                    set_cursor(0, y + 1);
                }
            } else {
                set_cursor(nx, y);
            }
            rest = &rest[k..];
        }
        if j < s.len() {
            let mut b = Buf([s[j]; 4]);
            let pb = ptr(b.0.as_mut_ptr());
            unsafe { call(entry(VIOWRTTTY), &[pb, W(1), W(0)]) };
        }
        i = j + 1;
    }
}

fn scroll_up(lines: u16) {
    let (cols, rows) = size();
    let mut cell = Buf([b' ', DEFAULT_ATTR as u8, 0, 0]);
    let pc = ptr(cell.0.as_mut_ptr());
    unsafe { call(entry(VIOSCROLLUP), &[W(0), W(0), W(rows - 1), W(cols - 1), W(lines), pc, W(0)]) };
}

const ENABLE_PROCESSED_INPUT: u32 = 1;
const ENABLE_LINE_INPUT: u32 = 2;
const ENABLE_ECHO_INPUT: u32 = 4;

/// What a read without echo or line input left for the next one.
static TYPED: crate::Global<alloc::collections::VecDeque<u8>> = crate::Global::new(alloc::collections::VecDeque::new());

/// The next character typed (WriteConsoleInput's first); None when the
/// keyboard cannot be read.
fn typed() -> Option<u8> {
    loop {
        if let Some(r) = INJECTED.with(|q| q.pop_front()) {
            // A KEY_EVENT, the key going down.
            if r[0] == 1 && r[4] != 0 && r[14] != 0 {
                return Some(r[14]);
            }
            continue;
        }
        let k = key_in(true)?;
        if k[0] != 0 && k[0] != 0xe0 {
            return Some(k[0]);
        }
    }
}

/// Input without ENABLE_ECHO_INPUT: a line that does not show (a
/// password), or without ENABLE_LINE_INPUT what is typed, from the first
/// key on.
fn read_silent(mode: u32) -> bool {
    let mut line: Vec<u8> = Vec::new();
    loop {
        let Some(c) = typed() else { return false };
        if mode & ENABLE_LINE_INPUT == 0 {
            line.push(c);
            break;
        }
        match c {
            b'\r' | b'\n' => {
                line.push(b'\r');
                if mode & ENABLE_PROCESSED_INPUT != 0 {
                    line.push(b'\n');
                }
                break;
            }
            8 if mode & ENABLE_PROCESSED_INPUT != 0 => {
                line.pop();
            }
            _ => line.push(c),
        }
    }
    TYPED.with(|q| q.extend(line.iter()));
    // It may be a password.
    line.fill(0);
    core::hint::black_box(&line);
    true
}

/// ReadFile and ReadConsole on the console's input: a line (DosRead's line
/// editing), or as SetConsoleMode has it without echo or line input.
pub unsafe fn read_line(buf: *mut u8, n: u32, read: *mut u32) -> i32 {
    let mode = MODE_IN.load(Ordering::Relaxed);
    let silent = mode & (ENABLE_LINE_INPUT | ENABLE_ECHO_INPUT) != ENABLE_LINE_INPUT | ENABLE_ECHO_INPUT;
    if n > 0 && (silent || TYPED.with(|q| !q.is_empty())) {
        if TYPED.with(|q| q.is_empty()) && !read_silent(mode) {
            return fail(err::INVALID_HANDLE, FALSE);
        }
        let mut got = 0;
        TYPED.with(|q| {
            while got < n {
                let Some(c) = q.front_mut() else { break };
                unsafe { buf.add(got as usize).write(*c) };
                *c = 0;
                q.pop_front();
                got += 1;
            }
        });
        if !read.is_null() {
            unsafe { *read = got };
        }
        return TRUE;
    }
    let mut got = 0u32;
    let rc = unsafe { os2::DosRead(0, buf, n, &mut got) };
    if !read.is_null() {
        unsafe { *read = got };
    }
    if rc != 0 { fail(crate::win_error(rc), FALSE) } else { TRUE }
}

fn console_handle(h: u32) -> Option<u32> {
    handles::file(h).filter(|&hf| is_console(hf))
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn WriteConsoleA(h: u32, buf: *const u8, n: u32, written: *mut u32, _r: usize) -> i32 {
    let Some(hf) = console_handle(h) else { return fail(err::INVALID_HANDLE, FALSE) };
    let mut done = 0;
    unsafe { write(hf, buf, n, &mut done) };
    if !written.is_null() {
        unsafe { *written = done };
    }
    TRUE
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn WriteConsoleW(h: u32, buf: *const u16, n: u32, written: *mut u32, _r: usize) -> i32 {
    let Some(hf) = console_handle(h) else { return fail(err::INVALID_HANDLE, FALSE) };
    let b = from_wide(unsafe { core::slice::from_raw_parts(buf, n as usize) });
    let mut done = 0;
    unsafe { write(hf, b.as_ptr(), b.len() as u32, &mut done) };
    if !written.is_null() {
        unsafe { *written = n };
    }
    TRUE
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn ReadConsoleA(h: u32, buf: *mut u8, n: u32, read: *mut u32, _c: usize) -> i32 {
    if console_handle(h).is_none() {
        return fail(err::INVALID_HANDLE, FALSE);
    }
    unsafe { read_line(buf, n, read) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn ReadConsoleW(h: u32, buf: *mut u16, n: u32, read: *mut u32, c: usize) -> i32 {
    let mut a: Vec<u8> = alloc::vec![0u8; n as usize];
    let mut got = 0u32;
    if unsafe { ReadConsoleA(h, a.as_mut_ptr(), n, &mut got, c) } == FALSE {
        return FALSE;
    }
    let w = to_wide(&a[..got as usize]);
    unsafe { core::ptr::copy_nonoverlapping(w.as_ptr(), buf, w.len()) };
    if !read.is_null() {
        unsafe { *read = w.len() as u32 };
    }
    TRUE
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetConsoleMode(h: u32, mode: *mut u32) -> i32 {
    let Some(hf) = console_handle(h) else { return fail(err::INVALID_HANDLE, FALSE) };
    unsafe { *mode = if is_input(hf) { MODE_IN.load(Ordering::Relaxed) } else { MODE_OUT.load(Ordering::Relaxed) } };
    TRUE
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SetConsoleMode(h: u32, mode: u32) -> i32 {
    let Some(hf) = console_handle(h) else { return fail(err::INVALID_HANDLE, FALSE) };
    if is_input(hf) { MODE_IN.store(mode, Ordering::Relaxed) } else { MODE_OUT.store(mode, Ordering::Relaxed) }
    TRUE
}

/// CONSOLE_SCREEN_BUFFER_INFO: dwSize, dwCursorPosition, wAttributes,
/// srWindow, dwMaximumWindowSize.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetConsoleScreenBufferInfo(h: u32, info: *mut u16) -> i32 {
    if console_handle(h).is_none() {
        return fail(err::INVALID_HANDLE, FALSE);
    }
    let (cols, rows) = size();
    let (x, y) = cursor();
    let v = [cols, rows, x, y, ATTR.load(Ordering::Relaxed) as u16, 0, 0, cols - 1, rows - 1, cols, rows];
    unsafe { core::ptr::copy_nonoverlapping(v.as_ptr(), info, v.len()) };
    TRUE
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetLargestConsoleWindowSize(_h: u32) -> u32 {
    let (c, r) = size();
    c as u32 | (r as u32) << 16
}

/// CONSOLE_FONT_INFO: the font's number, its cell. rs2's text windows
/// have one font as far as a program is concerned, 8 by 16.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetCurrentConsoleFont(h: u32, _largest: i32, info: *mut u32) -> i32 {
    if console_handle(h).is_none() {
        return fail(err::INVALID_HANDLE, FALSE);
    }
    unsafe {
        *info = 0;
        *info.add(1) = 8 | 16 << 16;
    }
    TRUE
}

/// CONSOLE_FONT_INFOEX (84 bytes): then the family (a TrueType one of
/// fixed width: Git writes UTF-8 only to such), the weight, the name.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetCurrentConsoleFontEx(h: u32, largest: i32, info: *mut u32) -> i32 {
    if info.is_null() || unsafe { *info } != 84 {
        return fail(err::INVALID_PARAMETER, FALSE);
    }
    if unsafe { GetCurrentConsoleFont(h, largest, info.add(1)) } == 0 {
        return FALSE;
    }
    unsafe {
        *info.add(3) = 0x36; // FF_MODERN | TMPF_TRUETYPE | TMPF_VECTOR
        *info.add(4) = 400;
        let face = info.add(5).cast::<u16>();
        core::ptr::write_bytes(face, 0, 32);
        for (i, c) in "Lucida Console".encode_utf16().enumerate() {
            *face.add(i) = c;
        }
    }
    TRUE
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SetConsoleTextAttribute(h: u32, attr: u16) -> i32 {
    if console_handle(h).is_none() {
        return fail(err::INVALID_HANDLE, FALSE);
    }
    ATTR.store(attr as u32 & 0xff, Ordering::Relaxed);
    TRUE
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SetConsoleCursorPosition(h: u32, pos: u32) -> i32 {
    if console_handle(h).is_none() {
        return fail(err::INVALID_HANDLE, FALSE);
    }
    let (cols, rows) = size();
    let (x, y) = (pos as u16, (pos >> 16) as u16);
    if x >= cols || y >= rows {
        return fail(err::INVALID_PARAMETER, FALSE);
    }
    set_cursor(x, y) as i32
}

/// CONSOLE_CURSOR_INFO: dwSize (percent), bVisible.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetConsoleCursorInfo(h: u32, info: *mut u32) -> i32 {
    if console_handle(h).is_none() {
        return fail(err::INVALID_HANDLE, FALSE);
    }
    let mut b = Buf([0u8; 8]);
    let p = ptr(b.0.as_mut_ptr());
    unsafe { call(entry(VIOGETCURTYPE), &[p, W(0)]) };
    let b = unsafe { core::ptr::read_volatile(&b.0) };
    let attr = u16::from_le_bytes([b[6], b[7]]);
    unsafe {
        *info = 25;
        *info.add(1) = (attr != 0xffff) as u32;
    }
    TRUE
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SetConsoleCursorInfo(h: u32, info: *const u32) -> i32 {
    if console_handle(h).is_none() {
        return fail(err::INVALID_HANDLE, FALSE);
    }
    let mut b = Buf([0u8; 8]);
    let p = ptr(b.0.as_mut_ptr());
    unsafe { call(entry(VIOGETCURTYPE), &[p, W(0)]) };
    let mut v = unsafe { core::ptr::read_volatile(&b.0) };
    let visible = unsafe { *info.add(1) } != 0;
    v[6..8].copy_from_slice(&(if visible { 0u16 } else { 0xffff }).to_le_bytes());
    unsafe { core::ptr::write_volatile(&mut b.0, v) };
    unsafe { call(entry(VIOSETCURTYPE), &[p, W(0)]) };
    TRUE
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn FillConsoleOutputCharacterA(h: u32, c: u8, n: u32, pos: u32, written: *mut u32) -> i32 {
    if console_handle(h).is_none() {
        return fail(err::INVALID_HANDLE, FALSE);
    }
    let (cols, rows) = size();
    let (x, y) = (pos as u16, (pos >> 16) as u16);
    let max = (cols as u32 * rows as u32).saturating_sub(y as u32 * cols as u32 + x as u32);
    let n = n.min(max);
    let mut b = Buf([c; 4]);
    let pb = ptr(b.0.as_mut_ptr());
    unsafe { call(entry(VIOWRTNCHAR), &[pb, W(n as u16), W(y), W(x), W(0)]) };
    if !written.is_null() {
        unsafe { *written = n };
    }
    TRUE
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn FillConsoleOutputCharacterW(h: u32, c: u16, n: u32, pos: u32, written: *mut u32) -> i32 {
    let b = crate::text::wide_to_byte(0, c).unwrap_or(b'?');
    unsafe { FillConsoleOutputCharacterA(h, b, n, pos, written) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn FillConsoleOutputAttribute(h: u32, attr: u16, n: u32, pos: u32, written: *mut u32) -> i32 {
    if console_handle(h).is_none() {
        return fail(err::INVALID_HANDLE, FALSE);
    }
    let (cols, rows) = size();
    let (x, y) = (pos as u16, (pos >> 16) as u16);
    let max = (cols as u32 * rows as u32).saturating_sub(y as u32 * cols as u32 + x as u32);
    let n = n.min(max);
    let mut b = Buf([attr as u8; 4]);
    let pb = ptr(b.0.as_mut_ptr());
    unsafe { call(entry(VIOWRTNATTR), &[pb, W(n as u16), W(y), W(x), W(0)]) };
    if !written.is_null() {
        unsafe { *written = n };
    }
    TRUE
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn WriteConsoleOutputCharacterA(h: u32, s: *const u8, n: u32, pos: u32, written: *mut u32) -> i32 {
    if console_handle(h).is_none() {
        return fail(err::INVALID_HANDLE, FALSE);
    }
    let (x, y) = (pos as u16, (pos >> 16) as u16);
    let src = unsafe { core::slice::from_raw_parts(s, n as usize) };
    let mut done = 0;
    for chunk in src.chunks(256) {
        let mut b = Buf([0u8; 256]);
        b.0[..chunk.len()].copy_from_slice(chunk);
        let pb = ptr(b.0.as_mut_ptr());
        let (cols, _) = size();
        let at = y as u32 * cols as u32 + x as u32 + done as u32;
        unsafe { call(entry(VIOWRTCHARSTR), &[pb, W(chunk.len() as u16), W((at / cols as u32) as u16), W((at % cols as u32) as u16), W(0)]) };
        done += chunk.len();
    }
    if !written.is_null() {
        unsafe { *written = n };
    }
    TRUE
}

/// CHAR_INFO is (char u16, attributes u16); a SMALL_RECT region of a
/// buffer of `bsize` at `bpos`.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn WriteConsoleOutputA(h: u32, buf: *const u16, bsize: u32, bpos: u32, region: *mut i16) -> i32 {
    if console_handle(h).is_none() {
        return fail(err::INVALID_HANDLE, FALSE);
    }
    let (bw, _bh) = (bsize as u16 as usize, (bsize >> 16) as u16 as usize);
    let (bx, by) = (bpos as u16 as usize, (bpos >> 16) as u16 as usize);
    let r = unsafe { core::slice::from_raw_parts_mut(region, 4) };
    let (cols, rows) = size();
    let right = (r[2] as i32).min(cols as i32 - 1);
    let bottom = (r[3] as i32).min(rows as i32 - 1);
    for (dy, y) in (r[1] as i32..=bottom).enumerate() {
        let mut cells = Buf([0u8; 512]);
        let mut n = 0;
        for (dx, _x) in (r[0] as i32..=right).enumerate() {
            let ci = unsafe { buf.add(((by + dy) * bw + bx + dx) * 2) };
            cells.0[n * 2] = unsafe { *ci } as u8;
            cells.0[n * 2 + 1] = unsafe { *ci.add(1) } as u8;
            n += 1;
            if n == 256 {
                break;
            }
        }
        let pc = ptr(cells.0.as_mut_ptr());
        unsafe { call(entry(VIOWRTCELLSTR), &[pc, W((n * 2) as u16), W(y as u16), W(r[0] as u16), W(0)]) };
    }
    r[2] = right as i16;
    r[3] = bottom as i16;
    TRUE
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn WriteConsoleOutputW(h: u32, buf: *const u16, bsize: u32, bpos: u32, region: *mut i16) -> i32 {
    // The characters are converted in a copy.
    let (bw, bh) = (bsize as u16 as usize, (bsize >> 16) as u16 as usize);
    let mut copy: Vec<u16> = unsafe { core::slice::from_raw_parts(buf, bw * bh * 2) }.to_vec();
    for i in 0..bw * bh {
        copy[i * 2] = crate::text::wide_to_byte(0, copy[i * 2]).unwrap_or(b'?') as u16;
    }
    unsafe { WriteConsoleOutputA(h, copy.as_ptr(), bsize, bpos, region) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn ReadConsoleOutputA(h: u32, buf: *mut u16, bsize: u32, bpos: u32, region: *mut i16) -> i32 {
    if console_handle(h).is_none() {
        return fail(err::INVALID_HANDLE, FALSE);
    }
    let bw = bsize as u16 as usize;
    let (bx, by) = (bpos as u16 as usize, (bpos >> 16) as u16 as usize);
    let r = unsafe { core::slice::from_raw_parts_mut(region, 4) };
    for (dy, y) in (r[1]..=r[3]).enumerate() {
        let n = ((r[2] - r[0] + 1) as usize).min(256);
        let mut cells = Buf([0u8; 512]);
        let mut cb = Buf([0u8; 4]);
        cb.0[..2].copy_from_slice(&((n * 2) as u16).to_le_bytes());
        let pc = ptr(cells.0.as_mut_ptr());
        let pn = ptr(cb.0.as_mut_ptr());
        unsafe { call(entry(VIOREADCELLSTR), &[pc, pn, W(y as u16), W(r[0] as u16), W(0)]) };
        let cells = unsafe { core::ptr::read_volatile(&cells.0) };
        for dx in 0..n {
            let ci = unsafe { buf.add(((by + dy) * bw + bx + dx) * 2) };
            unsafe {
                *ci = cells[dx * 2] as u16;
                *ci.add(1) = cells[dx * 2 + 1] as u16;
            }
        }
    }
    TRUE
}

/// ScrollConsoleScreenBuffer: the rectangle moves to `dest`; what it
/// leaves is filled with `fill` (CHAR_INFO). Moves up or down only.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn ScrollConsoleScreenBufferA(h: u32, rect: *const i16, _clip: *const i16, dest: u32, fill: *const u16) -> i32 {
    if console_handle(h).is_none() {
        return fail(err::INVALID_HANDLE, FALSE);
    }
    let r = unsafe { core::slice::from_raw_parts(rect, 4) };
    let dy = (dest >> 16) as i16 as i32 - r[1] as i32;
    let mut cell = Buf([unsafe { *fill } as u8, unsafe { *fill.add(1) } as u8, 0, 0]);
    let pc = ptr(cell.0.as_mut_ptr());
    let (top, left, bottom, right) = (r[1] as u16, r[0] as u16, r[3] as u16, r[2] as u16);
    if dy < 0 {
        unsafe { call(entry(VIOSCROLLUP), &[W(top.saturating_sub((-dy) as u16)), W(left), W(bottom), W(right), W((-dy) as u16), pc, W(0)]) };
    } else if dy > 0 {
        unsafe { call(entry(VIOSCROLLDN), &[W(top), W(left), W(bottom + dy as u16), W(right), W(dy as u16), pc, W(0)]) };
    }
    TRUE
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SetConsoleTitleA(_t: *const u8) -> i32 {
    TRUE
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SetConsoleTitleW(_t: *const u16) -> i32 {
    TRUE
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetConsoleTitleA(buf: *mut u8, size: u32) -> u32 {
    unsafe { crate::put_str(b"Win32", buf, size) }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SetConsoleCtrlHandler(_f: usize, _add: i32) -> i32 {
    TRUE
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn AllocConsole() -> i32 {
    CONSOLE.store(OWN, Ordering::Relaxed);
    TRUE
}

/// The session whose console the program has: OWN, NONE (FreeConsole) or
/// one it attached itself to.
static CONSOLE: AtomicU32 = AtomicU32::new(OWN);
const OWN: u32 = u32::MAX;
const NONE: u32 = u32::MAX - 1;
const ATTACH_PARENT_PROCESS: u32 = u32::MAX;

/// The session whose console the program has, if it has one.
pub fn session() -> Option<u32> {
    match CONSOLE.load(Ordering::Relaxed) {
        NONE => None,
        OWN if pm_program() => None,
        OWN => Some(crate::toolhelp::sessions().iter().find(|p| p.0 == crate::shared::pid()).map_or(0, |p| p.2)),
        other => Some(other),
    }
}

/// AttachConsole(process or -1, the parent): a console program has one (its
/// session's screen) until FreeConsole; a PM program's session has none to
/// give. Another session's console is only good for GetConsoleProcessList
/// (terminals ask so whether their shell runs something): what the program
/// writes stays on its own, so a parent's in another session is refused,
/// which programs then do without.
#[unsafe(no_mangle)]
pub extern "stdcall" fn AttachConsole(pid: u32) -> i32 {
    let has = CONSOLE.load(Ordering::Relaxed);
    if has != NONE && (has != OWN || !pm_program()) {
        return fail(err::ACCESS_DENIED, FALSE);
    }
    let all = crate::toolhelp::sessions();
    let find = |pid: u32| all.iter().find(|p| p.0 == pid);
    let Some(me) = find(crate::shared::pid()) else { return fail(err::INVALID_HANDLE, FALSE) };
    let parent = pid == ATTACH_PARENT_PROCESS;
    let Some(&(_, _, session, console)) = find(if parent { me.1 } else { pid }) else {
        return fail(if parent { err::INVALID_HANDLE } else { err::INVALID_PARAMETER }, FALSE);
    };
    if !console || parent && session != me.2 {
        return fail(err::INVALID_HANDLE, FALSE);
    }
    CONSOLE.store(if session == me.2 { OWN } else { session }, Ordering::Relaxed);
    TRUE
}

/// GetConsoleProcessList(list, count): the processes with this console, the
/// caller first. With more than `count` nothing is stored; the number says
/// how many there are.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetConsoleProcessList(list: *mut u32, count: u32) -> u32 {
    if list.is_null() || count == 0 {
        return fail(err::INVALID_PARAMETER, 0);
    }
    let Some(session) = session() else { return fail(err::INVALID_HANDLE, 0) };
    let all = crate::toolhelp::sessions();
    let me = crate::shared::pid();
    let mut pids = alloc::vec![me];
    pids.extend(all.iter().filter(|p| p.2 == session && p.3 && p.0 != me).map(|p| p.0));
    if pids.len() <= count as usize {
        unsafe { core::ptr::copy_nonoverlapping(pids.as_ptr(), list, pids.len()) };
    }
    pids.len() as u32
}

fn pm_program() -> bool {
    let (mut tib, mut pib) = (core::ptr::null_mut(), core::ptr::null_mut());
    unsafe {
        os2::DosGetInfoBlocks(&mut tib, &mut pib);
        (*pib).ultype == 3
    }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn FreeConsole() -> i32 {
    CONSOLE.store(NONE, Ordering::Relaxed);
    TRUE
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SetConsoleActiveScreenBuffer(_h: u32) -> i32 {
    TRUE
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SetConsoleScreenBufferSize(_h: u32, _size: u32) -> i32 {
    TRUE
}

// ---- Input ----

/// KBDKEYINFO: chChar, chScan, fbStatus, bNlsShift, fsState, time.
fn key_in(wait: bool) -> Option<[u8; 10]> {
    let mut b = Buf([0u8; 16]);
    let p = ptr(b.0.as_mut_ptr());
    let rc = if wait {
        unsafe { call(entry(KBDCHARIN), &[p, W(0), W(0)]) }
    } else {
        unsafe { call(entry(KBDPEEK), &[p, W(0)]) }
    };
    let b = unsafe { core::ptr::read_volatile(&b.0) };
    // fbStatus bit 6: a character is there.
    (rc == 0 && b[2] & 0x40 != 0).then(|| b[..10].try_into().unwrap())
}

/// Is there input to read (for a wait on the console's handle)?
pub fn input_waits() -> bool {
    INJECTED.with(|q| !q.is_empty()) || TYPED.with(|q| !q.is_empty()) || key_in(false).is_some()
}

/// The virtual key code of a key.
fn vk(ch: u8, scan: u8, ext: bool) -> u16 {
    if ch != 0 && !(ch == 0xe0 && ext) {
        return match ch {
            b'a'..=b'z' => (ch - 32) as u16,
            b'A'..=b'Z' | b'0'..=b'9' | b' ' => ch as u16,
            8 => 0x08,
            9 => 0x09,
            13 | 10 => 0x0d,
            27 => 0x1b,
            1..=26 => (ch + b'A' - 1) as u16,
            _ => 0,
        };
    }
    // (with Shift, Ctrl and Alt the keys have other scan codes)
    match scan {
        0x48 | 0x8d | 0x98 => 0x26,
        0x50 | 0x91 | 0xa0 => 0x28,
        0x4b | 0x73 | 0x9b => 0x25,
        0x4d | 0x74 | 0x9d => 0x27,
        0x47 | 0x77 | 0x97 => 0x24,
        0x4f | 0x75 | 0x9f => 0x23,
        0x49 | 0x84 | 0x99 => 0x21,
        0x51 | 0x76 | 0xa1 => 0x22,
        0x52 | 0x92 | 0xa2 => 0x2d,
        0x53 | 0x93 | 0xa3 => 0x2e,
        0x3b..=0x44 => 0x70 + (scan - 0x3b) as u16,
        0x54..=0x5d => 0x70 + (scan - 0x54) as u16,
        0x5e..=0x67 => 0x70 + (scan - 0x5e) as u16,
        0x68..=0x71 => 0x70 + (scan - 0x68) as u16,
        0x85..=0x8c => 0x7a + (scan - 0x85) as u16 % 2,
        0x78..=0x80 => b'1' as u16 + (scan - 0x78) as u16,
        0x81 => b'0' as u16,
        0x0f | 0x94 => 0x09,
        _ => 0,
    }
}

/// An INPUT_RECORD (KEY_EVENT) of a key.
unsafe fn key_record(k: &[u8; 10], rec: *mut u8) {
    let (ch, scan) = (k[0], k[1]);
    // fbStatus 0x02: 0xE0 marks a grey key, not the character 0xE0.
    let ext = ch == 0 || ch == 0xe0 && k[2] & 0x02 != 0;
    let state = u16::from_le_bytes([k[4], k[5]]);
    let mut ctrl = 0u32;
    if state & 3 != 0 {
        ctrl |= 0x10; // SHIFT_PRESSED
    }
    if state & 4 != 0 {
        ctrl |= 0x08; // LEFT_CTRL_PRESSED
    }
    if state & 8 != 0 {
        ctrl |= 0x02; // LEFT_ALT_PRESSED
    }
    if ext {
        ctrl |= 0x100; // ENHANCED_KEY
    }
    unsafe {
        core::ptr::write_bytes(rec, 0, 20);
        (rec as *mut u16).write(1); // KEY_EVENT
        (rec.add(4) as *mut u32).write(1); // bKeyDown
        (rec.add(8) as *mut u16).write(1); // wRepeatCount
        (rec.add(10) as *mut u16).write(vk(ch, scan, ext));
        (rec.add(12) as *mut u16).write(scan as u16);
        (rec.add(14) as *mut u16).write(if ext { 0 } else { ch as u16 });
        (rec.add(16) as *mut u32).write(ctrl);
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn ReadConsoleInputA(h: u32, rec: *mut u8, n: u32, read: *mut u32) -> i32 {
    if console_handle(h).is_none() {
        return fail(err::INVALID_HANDLE, FALSE);
    }
    if n == 0 {
        unsafe { *read = 0 };
        return TRUE;
    }
    if let Some(r) = INJECTED.with(|q| q.pop_front()) {
        unsafe {
            core::ptr::copy_nonoverlapping(r.as_ptr(), rec, 20);
            *read = 1;
        }
        return TRUE;
    }
    let Some(k) = key_in(true) else { return fail(err::INVALID_HANDLE, FALSE) };
    unsafe {
        key_record(&k, rec);
        *read = 1;
    }
    TRUE
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn ReadConsoleInputW(h: u32, rec: *mut u8, n: u32, read: *mut u32) -> i32 {
    let r = unsafe { ReadConsoleInputA(h, rec, n, read) };
    if r == TRUE && unsafe { *read } == 1 {
        let c = unsafe { *(rec.add(14) as *const u16) } as u8;
        unsafe { (rec.add(14) as *mut u16).write(crate::text::byte_to_wide(0, c)) };
    }
    r
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn PeekConsoleInputA(h: u32, rec: *mut u8, n: u32, read: *mut u32) -> i32 {
    if console_handle(h).is_none() {
        return fail(err::INVALID_HANDLE, FALSE);
    }
    if let Some(r) = INJECTED.with(|q| q.front().copied()).filter(|_| n > 0) {
        unsafe {
            core::ptr::copy_nonoverlapping(r.as_ptr(), rec, 20);
            *read = 1;
        }
        return TRUE;
    }
    match key_in(false) {
        Some(k) if n > 0 => unsafe {
            key_record(&k, rec);
            *read = 1;
        },
        _ => unsafe { *read = 0 },
    }
    TRUE
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn PeekConsoleInputW(h: u32, rec: *mut u8, n: u32, read: *mut u32) -> i32 {
    unsafe { PeekConsoleInputA(h, rec, n, read) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetNumberOfConsoleInputEvents(h: u32, n: *mut u32) -> i32 {
    // (Standard output and error have none: Python tells an input from an
    // output handle by that.)
    if !console_handle(h).is_some_and(is_input) {
        return fail(err::INVALID_HANDLE, FALSE);
    }
    unsafe { *n = INJECTED.with(|q| q.len() as u32) + key_in(false).is_some() as u32 };
    TRUE
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn FlushConsoleInputBuffer(h: u32) -> i32 {
    if console_handle(h).is_none() {
        return fail(err::INVALID_HANDLE, FALSE);
    }
    INJECTED.with(|q| q.clear());
    TYPED.with(|q| q.clear());
    unsafe { call(entry(KBDFLUSHBUFFER), &[W(0)]) };
    TRUE
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetNumberOfConsoleMouseButtons(n: *mut u32) -> i32 {
    unsafe { *n = 2 };
    TRUE
}

#[allow(dead_code)]
fn unused() {
}

/// WriteConsoleInput: records for ReadConsoleInput and PeekConsoleInput to
/// give before the keyboard's (in this process).
unsafe fn write_input(h: u32, rec: *const u8, n: u32, written: *mut u32, wide: bool) -> i32 {
    if console_handle(h).is_none() {
        return fail(err::INVALID_HANDLE, FALSE);
    }
    INJECTED.with(|q| {
        for i in 0..n as usize {
            let mut r = [0u8; 20];
            unsafe { core::ptr::copy_nonoverlapping(rec.add(i * 20), r.as_mut_ptr(), 20) };
            // A KEY_EVENT's character is kept as the A form reads it.
            if wide && u16::from_le_bytes([r[0], r[1]]) == 1 {
                let c = u16::from_le_bytes([r[14], r[15]]);
                let b = crate::text::wide_to_byte(0, c).unwrap_or(b'?') as u16;
                r[14..16].copy_from_slice(&b.to_le_bytes());
            }
            q.push_back(r);
        }
    });
    if !written.is_null() {
        unsafe { *written = n };
    }
    TRUE
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn WriteConsoleInputA(h: u32, rec: *const u8, n: u32, written: *mut u32) -> i32 {
    unsafe { write_input(h, rec, n, written, false) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn WriteConsoleInputW(h: u32, rec: *const u8, n: u32, written: *mut u32) -> i32 {
    unsafe { write_input(h, rec, n, written, true) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetConsoleTitleW(buf: *mut u16, size: u32) -> u32 {
    unsafe { crate::put_wstr(&to_wide(b"Win32"), buf, size) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn WriteConsoleOutputCharacterW(h: u32, s: *const u16, n: u32, pos: u32, written: *mut u32) -> i32 {
    let a: Vec<u8> = unsafe { core::slice::from_raw_parts(s, n as usize) }.iter().map(|&c| crate::text::wide_to_byte(0, c).unwrap_or(b'?')).collect();
    unsafe { WriteConsoleOutputCharacterA(h, a.as_ptr(), n, pos, written) }
}

/// ReadConsoleOutputW: CHAR_INFOs with the characters widened.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn ReadConsoleOutputW(h: u32, buf: *mut u16, bsize: u32, bpos: u32, region: *mut i16) -> i32 {
    let r = unsafe { ReadConsoleOutputA(h, buf, bsize, bpos, region) };
    if r == TRUE {
        let (bw, bh) = (bsize as u16 as usize, (bsize >> 16) as u16 as usize);
        for i in 0..bw * bh {
            unsafe {
                let c = buf.add(i * 2);
                *c = crate::text::byte_to_wide(0, *c as u8);
            }
        }
    }
    r
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn ScrollConsoleScreenBufferW(h: u32, rect: *const i16, clip: *const i16, dest: u32, fill: *const u16) -> i32 {
    let f = if fill.is_null() {
        [b' ' as u16, 7]
    } else {
        unsafe { [crate::text::wide_to_byte(0, *fill).unwrap_or(b' ') as u16, *fill.add(1)] }
    };
    unsafe { ScrollConsoleScreenBufferA(h, rect, clip, dest, f.as_ptr()) }
}
