//! Pseudo consoles (CreatePseudoConsole, ConPTY): a console whose screen
//! is a terminal at the other end of two pipes, for terminal programs.
//!
//! The console is a pseudo terminal session of the kernel's (Rs2PtyOpen,
//! kernel/src/api/pty.rs), as TELNETD's clients have one: CreateProcess
//! starts the programs in it whose attribute list names it. One thread
//! writes what changes on its screen to the output pipe as VT sequences
//! (crates/vt100), the lines that scroll off first; another turns what
//! comes from the input pipe into keys.

use alloc::boxed::Box;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use vt100::server::{Encoding, KeyDecoder, Renderer};

use crate::handles;
use crate::Global;

unsafe extern "C" {
    #[link_name = "RS2API.12"]
    fn Rs2VioReadScreen(sid: u32, state: *mut u32, cells: *mut u16, cb: u32) -> u32;
    #[link_name = "RS2API.14"]
    fn Rs2VioKey(sid: u32, ev: *const KeyEvent) -> u32;
    #[link_name = "RS2API.16"]
    fn Rs2VioControl(sid: u32, cmd: u32, arg: u32) -> u32;
    #[link_name = "RS2API.17"]
    fn Rs2VioReadHistory(sid: u32, end: u32, lines: u32, cols: u32, cells: *mut u16, cb: u32) -> u32;
    #[link_name = "RS2API.19"]
    fn Rs2PtyWait(sid: u32, changes: *mut u32, ms: u32) -> u32;
    #[link_name = "RS2API.736"]
    fn Rs2PtyOpen(size: u32, sid: *mut u32) -> u32;
}

/// Rs2ReadInput's INPUTEVENT, as Rs2VioKey takes it.
#[repr(C)]
struct KeyEvent {
    kind: u16,
    flags: u16,
    a: u32,
    b: u32,
    time: u32,
}

const CTL_STOP: u32 = 3;
const CTL_RESIZE: u32 = 6;
const ST_CURSOR: u32 = 0x01;
const ST_BLINK: u32 = 0x02;
const ST_STATUS: u32 = 0x100;
const E_INVALIDARG: u32 = 0x8007_0057;
const E_HANDLE: u32 = 0x8007_0006;
/// The largest screen of a session.
const MAX_CELLS: usize = 132 * 100;

/// A pseudo console; its handle (HPCON) is the session's number.
struct Pty {
    sid: u32,
    input: u32,
    /// (CLOSED once it is.)
    output: AtomicU32,
    /// The terminal has another size: it gets the whole screen again.
    resized: AtomicBool,
    /// The last lines that scrolled off did so for the new size (the
    /// terminal keeps those itself).
    skip: AtomicU32,
    /// The thread that writes the output.
    writer: AtomicU32,
}

const CLOSED: u32 = u32::MAX;

impl Pty {
    fn close_output(&self) {
        let hf = self.output.swap(CLOSED, Ordering::Relaxed);
        if hf != CLOSED {
            unsafe { os2::DosClose(hf) };
        }
    }
}

impl Drop for Pty {
    fn drop(&mut self) {
        self.close_output();
        unsafe { os2::DosClose(self.input) };
    }
}

static PTYS: Global<Vec<Arc<Pty>>> = Global::new(Vec::new());

fn find(h: usize) -> Option<Arc<Pty>> {
    PTYS.with(|v| v.iter().find(|p| p.sid as usize == h).cloned())
}

/// The session of pseudo console `h` (CreateProcess).
pub fn session(h: usize) -> Option<u32> {
    find(h).map(|p| p.sid)
}

/// A copy of file handle `h` that no child inherits.
fn copy(h: u32) -> Option<u32> {
    let hf = handles::file(h)?;
    let mut new = 0xffff_ffffu32;
    unsafe {
        if os2::DosDupHandle(hf, &mut new) != 0 {
            return None;
        }
        os2::DosSetFHState(new, 0x80); // OPEN_FLAGS_NOINHERIT
    }
    Some(new)
}

/// CreatePseudoConsole(size (COORD), input, output, flags, *HPCON).
/// PSEUDOCONSOLE_INHERIT_CURSOR (1) is not looked at.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CreatePseudoConsole(size: u32, input: u32, output: u32, _flags: u32, con: *mut usize) -> u32 {
    if con.is_null() || size & 0xffff == 0 || size >> 16 == 0 || size & 0x8000_8000 != 0 {
        return E_INVALIDARG;
    }
    let Some(input) = copy(input) else { return E_HANDLE };
    let Some(output) = copy(output) else {
        unsafe { os2::DosClose(input) };
        return E_HANDLE;
    };
    let mut sid = 0;
    let rc = unsafe { Rs2PtyOpen(size, &mut sid) };
    if rc != 0 {
        unsafe {
            os2::DosClose(input);
            os2::DosClose(output);
        }
        return 0x8007_0000 | crate::win_error(rc);
    }
    let p = Arc::new(Pty { sid, input, output: AtomicU32::new(output), resized: AtomicBool::new(false), skip: AtomicU32::new(0), writer: AtomicU32::new(0) });
    PTYS.with(|v| v.push(p.clone()));
    let w = start(write_screen, p.clone());
    p.writer.store(w, Ordering::Relaxed);
    let r = start(read_keys, p);
    if r != 0 {
        handles::CloseHandle(r);
    }
    unsafe { *con = sid as usize };
    if w == 0 || r == 0 {
        unsafe { ClosePseudoConsole(sid as usize) };
        return 0x8007_0008;
    }
    0
}

/// ResizePseudoConsole(HPCON, size): the session's screen takes the size
/// (20 x 4 to 132 x 100 cells).
#[unsafe(no_mangle)]
pub extern "stdcall" fn ResizePseudoConsole(con: usize, size: u32) -> u32 {
    if size & 0xffff == 0 || size >> 16 == 0 || size & 0x8000_8000 != 0 {
        return E_INVALIDARG;
    }
    let Some(p) = find(con) else { return E_HANDLE };
    let scrolled = || {
        let mut st = [0u32; 32];
        unsafe { Rs2VioReadScreen(p.sid, st.as_mut_ptr(), core::ptr::null_mut(), 0) };
        st[27]
    };
    let before = scrolled();
    p.resized.store(true, Ordering::Release);
    let rc = unsafe { Rs2VioControl(p.sid, CTL_RESIZE, size) };
    p.skip.fetch_add(scrolled().wrapping_sub(before), Ordering::Relaxed);
    if rc != 0 { 0x8007_0000 | crate::win_error(rc) } else { 0 }
}

/// ClosePseudoConsole(HPCON): its programs end. What a program that has
/// ended wrote last still goes out.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn ClosePseudoConsole(con: usize) {
    let p = PTYS.with(|v| v.iter().position(|p| p.sid as usize == con).map(|i| v.swap_remove(i)));
    let Some(p) = p else { return };
    let w = p.writer.load(Ordering::Relaxed);
    let mut now = 0;
    let mut st = [0u32; 32];
    unsafe {
        // (Its programs have ended: the writer comes to its end by itself.)
        if Rs2VioReadScreen(p.sid, st.as_mut_ptr(), core::ptr::null_mut(), 0) == 0 {
            now = st[0];
        }
        if w != 0 && Rs2PtyWait(p.sid, &mut now, 0) == 371 {
            crate::sync::WaitForSingleObject(w, 2000);
        }
        Rs2VioControl(p.sid, CTL_STOP, 0);
    }
    if w != 0 {
        // Whoever reads the output sees its end now, also while the input
        // thread still waits for its pipe.
        if crate::sync::WaitForSingleObject(w, 2000) == 0 {
            p.close_output();
        }
        handles::CloseHandle(w);
    }
}

// A thread's function as Windows' code calls it, whose stack need not be
// aligned for Rust's.
#[cfg(target_arch = "x86")]
core::arch::global_asm!(
    ".globl rs2_w32_pty_thread",
    "rs2_w32_pty_thread:",
    "push ebp",
    "mov ebp, esp",
    "and esp, -16",
    "sub esp, 12",
    "push dword ptr [ebp+8]",
    "call rs2_w32_pty_main",
    "mov esp, ebp",
    "pop ebp",
    "ret 4",
);

#[cfg(target_arch = "x86")]
unsafe extern "C" {
    fn rs2_w32_pty_thread(param: usize) -> u32;
}

#[cfg(target_arch = "x86_64")]
use rs2_w32_pty_main as rs2_w32_pty_thread;

/// What a thread does, and for which console.
struct Start {
    f: fn(&Pty),
    p: Arc<Pty>,
}

#[unsafe(no_mangle)]
unsafe extern "C" fn rs2_w32_pty_main(param: usize) -> u32 {
    let s = unsafe { Box::from_raw(param as *mut Start) };
    (s.f)(&s.p);
    0
}

fn start(f: fn(&Pty), p: Arc<Pty>) -> u32 {
    let param = Box::into_raw(Box::new(Start { f, p }));
    let h = crate::sync::CreateThread(0, 0x1_0000, rs2_w32_pty_thread as *const () as usize, param as usize, 0, core::ptr::null_mut()) as u32;
    if h == 0 {
        drop(unsafe { Box::from_raw(param) });
    }
    h
}

/// The Unicode characters of a code page.
fn table(cp: u32) -> [u16; 256] {
    core::array::from_fn(|i| crate::text::byte_to_wide(cp, i as u8))
}

fn write_screen(p: &Pty) {
    let mut r = Renderer::new();
    r.default_colours = true;
    r.with_history = true;
    let mut st = [0u32; 32];
    let mut cells: Vec<u16> = alloc::vec![0; MAX_CELLS];
    let mut enc: Option<(u32, Encoding)> = None;
    let mut out: Vec<u8> = Vec::new();
    // The changes shown and the lines that scrolled off and are sent.
    let (mut seen, mut sent) = (u32::MAX, 0u32);
    while unsafe { Rs2PtyWait(p.sid, &mut seen, u32::MAX) } == 0 {
        // Let a burst of output settle into one update.
        unsafe { os2::DosSleep(10) };
        if unsafe { Rs2VioReadScreen(p.sid, st.as_mut_ptr(), cells.as_mut_ptr(), (cells.len() * 2) as u32) } != 0 {
            break;
        }
        seen = st[0];
        let (cols, rows, flags, scrolled) = (st[1] as usize, st[2] as usize, st[9], st[27]);
        if enc.as_ref().is_none_or(|e| e.0 != st[8]) {
            enc = Some((st[8], Encoding::utf8(&table(st[8]))));
            r.invalidate();
        }
        let enc = &enc.as_ref().unwrap().1;
        if p.resized.swap(false, Ordering::Acquire) {
            r.invalidate();
        }
        r.blink = flags & ST_BLINK != 0;
        out.clear();
        let new = scrolled.wrapping_sub(sent).saturating_sub(p.skip.swap(0, Ordering::Relaxed));
        if new > 0 {
            let mut lines: Vec<u16> = alloc::vec![0x0720; new as usize * cols];
            let mut at = 0;
            for part in lines.chunks_mut(500 * cols) {
                let n = (part.len() / cols) as u32;
                at += n;
                unsafe { Rs2VioReadHistory(p.sid, sent.wrapping_add(at), n, cols as u32, part.as_mut_ptr(), (part.len() * 2) as u32) };
            }
            // (A status line in row 0 is not part of the text.)
            let top = if flags & ST_STATUS != 0 { cols } else { 0 };
            r.history(cols, rows, &lines, &cells[top..cols * rows], enc, &mut out);
        }
        sent = scrolled;
        let cursor = (flags & ST_CURSOR != 0).then_some((st[3] as usize, st[4] as usize));
        r.update(cols, rows, &cells, cursor, enc, &mut out);
        let mut rest = &out[..];
        while !rest.is_empty() {
            let mut n = 0;
            if unsafe { os2::DosWrite(p.output.load(Ordering::Relaxed), rest.as_ptr(), rest.len().min(0x8000) as u32, &mut n) } != 0 || n == 0 {
                // Nobody reads it any more.
                return;
            }
            rest = &rest[n as usize..];
        }
    }
}

fn read_keys(p: &Pty) {
    let mut dec = KeyDecoder::new();
    let mut st = [0u32; 32];
    let mut page = u32::MAX;
    let mut buf = [0u8; 1024];
    loop {
        let mut n = 0;
        if unsafe { os2::DosRead(p.input, buf.as_mut_ptr(), buf.len() as u32, &mut n) } != 0 || n == 0 {
            return;
        }
        if unsafe { Rs2VioReadScreen(p.sid, st.as_mut_ptr(), core::ptr::null_mut(), 0) } != 0 {
            return;
        }
        if st[8] != page {
            page = st[8];
            dec.table = Some(table(page));
        }
        for k in dec.feed(&buf[..n as usize]) {
            let status = 0x40u32 | if k.ext { 0x02 } else { 0 };
            let ev = KeyEvent { kind: 1, flags: k.shift, a: k.ch as u32 | (k.scan as u32) << 8 | status << 16, b: 0, time: 0 };
            if unsafe { Rs2VioKey(p.sid, &ev) } != 0 {
                return;
            }
        }
    }
}
