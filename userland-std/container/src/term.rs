//! `-t`: the container's terminal on this session's screen, with the
//! emulation TELNET has (crates/vt100), and the keys as they are pressed.

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

use vt100::{Key, Term};

use crate::kernel::{call, words};
use crate::store::Res;

#[repr(C, packed)]
#[derive(Clone, Copy)]
struct KeyInfo {
    ch: u8,
    scan: u8,
    status: u8,
    nls: u8,
    shift: u16,
    time: u32,
}

/// (cb, type, colours, columns, rows, and more)
type Mode = [u8; 40];

unsafe extern "C" {
    #[link_name = "KBDCALLS.4"]
    fn KbdCharIn(k: *mut KeyInfo, wait: u32, h: u32) -> u32;
    #[link_name = "VIOCALLS.21"]
    fn VioGetMode(m: *mut Mode, h: u32) -> u32;
    #[link_name = "VIOCALLS.10"]
    fn VioWrtCellStr(cells: *const u16, cb: u32, row: u32, col: u32, h: u32) -> u32;
    #[link_name = "VIOCALLS.15"]
    fn VioSetCurPos(row: u32, col: u32, h: u32) -> u32;
    #[link_name = "DOSCALLS.284"]
    fn DosDevIOCtl(h: u32, cat: u32, f: u32, parm: *mut u8, max: u32, cb: *mut u32, data: *mut u8, dmax: u32, dcb: *mut u32) -> u32;
}

// What these calls point to is below 4 GB: in the program itself.
static LINE: Mutex<[u16; 256]> = Mutex::new([0; 256]);
static MODE: Mutex<Mode> = Mutex::new([0; 40]);
static KEY: Mutex<KeyInfo> = Mutex::new(KeyInfo { ch: 0, scan: 0, status: 0, nls: 0, shift: 0, time: 0 });

static APP_CURSOR: AtomicBool = AtomicBool::new(false);
static LEAVE: AtomicBool = AtomicBool::new(false);

/// The screen's (columns, rows).
fn size() -> (usize, usize) {
    let mut m = MODE.lock().unwrap();
    m[0] = 14;
    let r = unsafe { VioGetMode(&mut *m, 0) };
    let w = |o: usize| u16::from_le_bytes([m[o], m[o + 1]]) as usize;
    let (c, l) = (w(4), w(6));
    if r == 0 && (20..=256).contains(&c) && l >= 5 { (c, l) } else { (80, 25) }
}

/// The keyboard gives Ctrl+C, Ctrl+S and Ctrl+P as characters while this lives.
struct Binary;

impl Binary {
    fn set(on: bool) {
        let (mut mode, mut cb, mut none) = (if on { 0x80u8 } else { 0 }, 1u32, 0u32);
        unsafe { DosDevIOCtl(0, 4, 0x51, &mut mode, 1, &mut cb, std::ptr::null_mut(), 0, &mut none) };
    }
}

impl Drop for Binary {
    fn drop(&mut self) {
        Binary::set(false);
    }
}

fn draw(t: &mut Term) {
    let mut l = LINE.lock().unwrap();
    for row in t.take_dirty() {
        let c = t.row_cells(row);
        let n = c.len().min(256);
        l[..n].copy_from_slice(&c[..n]);
        unsafe { VioWrtCellStr(l.as_ptr(), n as u32 * 2, row as u32, 0, 0) };
    }
    let (r, c) = t.cursor();
    unsafe { VioSetCurPos(r as u32, c.min(t.cols - 1) as u32, 0) };
}

fn bytes(k: KeyInfo) -> Vec<u8> {
    let app = APP_CURSOR.load(Ordering::Relaxed);
    if k.ch == 0 || k.ch == 0xe0 {
        let key = match k.scan {
            0x48 => Key::Up,
            0x50 => Key::Down,
            0x4d => Key::Right,
            0x4b => Key::Left,
            0x47 => Key::Home,
            0x4f => Key::End,
            0x52 => Key::Insert,
            0x53 => Key::Delete,
            0x49 => Key::PageUp,
            0x51 => Key::PageDown,
            0x3b..=0x44 => Key::F(k.scan - 0x3a),
            0x85 | 0x86 => Key::F(k.scan - 0x85 + 11),
            0x0f => return b"\x1b[Z".to_vec(),
            _ => return Vec::new(),
        };
        return vt100::key_bytes(key, app).to_vec();
    }
    match k.ch {
        8 if k.scan == 0x0e => vec![127],
        10 if k.scan == 0x1c => vec![13],
        c if c < 128 => vec![c],
        // (The container speaks UTF-8.)
        c => webcore::codepage::decode(&[c], webcore::codepage::current()).into_bytes(),
    }
}

fn keyboard(c: u32, x: u32) {
    let mut before = 0;
    loop {
        let k = {
            let mut k = KEY.lock().unwrap();
            let r = unsafe { KbdCharIn(&mut *k, 0, 0) };
            if r != 0 {
                return;
            }
            *k
        };
        if k.status & 0x40 == 0 {
            continue;
        }
        // Ctrl+P Ctrl+Q leaves it running.
        if before == 16 && k.ch == 17 {
            LEAVE.store(true, Ordering::Relaxed);
            return;
        }
        let held = before == 16;
        before = k.ch;
        if k.ch == 16 && !held {
            continue;
        }
        let mut b = if held && k.ch != 16 { vec![16] } else { Vec::new() };
        b.extend(bytes(k));
        if !b.is_empty() && call(11, &words(&[c, x, 0], &b), 4).is_err() {
            return;
        }
    }
}

/// Stay with a program that has a terminal; None: left with Ctrl+P Ctrl+Q.
pub fn attach(c: u32, x: u32, input: bool) -> Res<Option<i32>> {
    let (mut cols, mut rows) = size();
    let tell = |cols: usize, rows: usize| {
        let _ = call(15, &words(&[c, x, rows as u32, cols as u32], &[]), 0);
    };
    tell(cols, rows);
    let mut t = Term::new(cols, rows);
    let _binary = input.then(|| {
        Binary::set(true);
        Binary
    });
    if input {
        std::thread::spawn(move || keyboard(c, x));
    }
    let mut from = 0;
    let ended = loop {
        let p = crate::piece(c, x, from, 100)?;
        from = p.next;
        p.records.iter().for_each(|(_, d)| t.feed(d));
        let r = t.take_reply();
        if !r.is_empty() && input {
            let _ = call(11, &words(&[c, x, 0], &r), 4);
        }
        APP_CURSOR.store(t.app_cursor, Ordering::Relaxed);
        if !p.records.is_empty() {
            draw(&mut t);
        }
        if p.ended.is_some() || LEAVE.load(Ordering::Relaxed) {
            break p.ended;
        }
        let now = size();
        if now != (cols, rows) {
            (cols, rows) = now;
            t.resize(cols, rows);
            tell(cols, rows);
            draw(&mut t);
        }
    };
    t.feed(b"\x1b[0m\r\n");
    draw(&mut t);
    Ok(ended)
}
