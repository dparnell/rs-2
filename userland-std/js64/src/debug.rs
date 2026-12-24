//! The script debugger's text window (docs/JAVASCRIPT.md, "Debugging"). The
//! debugger itself is JSENGINE.DLL's; here is what it says and asks: on the
//! screen for a program JS64 runs, or through a named pipe for one with
//! windows, which PMJS64 runs.
//!
//! In the pipe go messages: a letter, the length (4 bytes) and text. From
//! PMJS64: T text to show, A a prompt that wants a line. To it: L a line, B
//! stop the program where it is.

use std::cell::RefCell;
use std::ffi::{CStr, CString};
use std::io::{BufRead, IsTerminal, Write};
use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, channel};

use super::*;

// ---- The screen and the keyboard ----

pub fn say(text: &str) {
    let mut out = std::io::stdout().lock();
    let b = if out.is_terminal() { codepage::encode(text, codepage::current()) } else { text.as_bytes().to_vec() };
    let _ = out.write_all(&b).and_then(|()| out.flush());
}

/// A line that is typed; at the end of the input "quit".
fn ask(prompt: &str) -> String {
    say(prompt);
    let input = std::io::stdin();
    let mut line = Vec::new();
    if input.lock().read_until(b'\n', &mut line).unwrap_or(0) == 0 {
        say("\n");
        return "quit".into();
    }
    while matches!(line.last(), Some(b'\n' | b'\r')) {
        line.pop();
    }
    if input.is_terminal() {
        return codepage::decode(&line, codepage::current());
    }
    // (Commands from a file: show them where they would have been typed.)
    let line = String::from_utf8_lossy(&line).into_owned();
    say(&format!("{line}\n"));
    line
}

/// Ctrl+C is `f`'s from now on.
fn on_ctrl_c(f: extern "C" fn(i32)) {
    unsafe extern "C" {
        fn signal(sig: i32, f: extern "C" fn(i32)) -> usize;
    }
    const SIGINT: i32 = 2;
    unsafe { signal(SIGINT, f) };
}

// ---- A program that JS64 runs ----

static BREAK: AtomicUsize = AtomicUsize::new(0);
static ENGINE: AtomicUsize = AtomicUsize::new(0);

extern "C" fn break_engine(_: i32) {
    let f = BREAK.load(Ordering::SeqCst);
    if f != 0 {
        unsafe { std::mem::transmute::<usize, unsafe extern "C" fn(HJS) -> APIRET>(f)(ENGINE.load(Ordering::SeqCst) as HJS) };
    }
}

unsafe extern "C" fn on_screen(_h: HJS, what: ULONG, text: PCSZ, _user: PVOID) -> PCSZ {
    thread_local!(static LINE: RefCell<CString> = RefCell::default());
    let text = unsafe { CStr::from_ptr(text.cast()) }.to_string_lossy();
    if what != JSD_ASK {
        say(&text);
        return std::ptr::null();
    }
    let line = CString::new(ask(&text).replace('\0', " ")).unwrap();
    LINE.with_borrow_mut(|l| {
        *l = line;
        l.as_ptr().cast()
    })
}

/// Debug the engine's scripts in this window.
pub fn console(e: &Engine) -> Result<(), String> {
    e.check(unsafe { (e.js.JsDebug)(e.h, Some(on_screen), null_mut()) })?;
    ENGINE.store(e.h as usize, Ordering::SeqCst);
    BREAK.store(e.js.JsBreak as usize, Ordering::SeqCst);
    on_ctrl_c(break_engine);
    say("The program stops at its first statement. \"help\" shows the commands.\n");
    Ok(())
}

// ---- The pipe ----

fn write_message(h: HPIPE, kind: u8, text: &str) -> bool {
    let mut b = vec![kind];
    b.extend((text.len() as u32).to_le_bytes());
    b.extend(text.as_bytes());
    let mut at = 0;
    while at < b.len() {
        let mut n = 0;
        match unsafe { DosWrite(h, b[at..].as_mut_ptr().cast(), (b.len() - at) as u32, &mut n) } {
            0 => at += n as usize,
            ERROR_INTERRUPT => {}
            _ => return false,
        }
    }
    true
}

/// (Not in os2.h's 64-bit description.)
const ERROR_INTERRUPT: u32 = 95;

fn read_all(h: HPIPE, b: &mut [u8]) -> bool {
    let mut at = 0;
    while at < b.len() {
        let mut n = 0;
        match unsafe { DosRead(h, b[at..].as_mut_ptr().cast(), (b.len() - at) as u32, &mut n) } {
            0 if n > 0 => at += n as usize,
            ERROR_INTERRUPT => {}
            _ => return false,
        }
    }
    true
}

fn read_message(h: HPIPE) -> Option<(u8, String)> {
    let mut head = [0u8; 5];
    if !read_all(h, &mut head) {
        return None;
    }
    let n = u32::from_le_bytes(head[1..].try_into().unwrap()) as usize;
    let mut b = vec![0; n.min(16 << 20)];
    read_all(h, &mut b).then(|| (head[0], String::from_utf8_lossy(&b).into_owned()))
}

fn open_pipe(name: &str) -> Result<HPIPE, u32> {
    let name = CString::new(name).map_err(|_| 123u32)?;
    let (mut h, mut action) = (0, 0);
    let rc = unsafe { DosOpen(name.as_ptr().cast(), &mut h, &mut action, 0, 0, OPEN_ACTION_OPEN_IF_EXISTS, OPEN_ACCESS_READWRITE | OPEN_SHARE_DENYNONE | OPEN_FLAGS_NOINHERIT, null_mut()) };
    if rc == 0 { Ok(h) } else { Err(rc) }
}

/// PMJS64's end.
pub struct Line {
    h: HPIPE,
    asking: fn(),
}

struct Remote {
    h: HPIPE,
    asking: fn(),
    lines: Receiver<CString>,
    line: CString,
}

unsafe extern "C" fn on_pipe(_h: HJS, what: ULONG, text: PCSZ, user: PVOID) -> PCSZ {
    let r = unsafe { &mut *(user as *mut Remote) };
    let text = unsafe { CStr::from_ptr(text.cast()) }.to_string_lossy();
    if what == JSD_ASK {
        (r.asking)();
    }
    if !write_message(r.h, if what == JSD_ASK { b'A' } else { b'T' }, &text) || what != JSD_ASK {
        return std::ptr::null();
    }
    match r.lines.recv() {
        Ok(l) => {
            r.line = l;
            r.line.as_ptr().cast()
        }
        Err(_) => std::ptr::null(),
    }
}

impl Line {
    /// `asking` is called before each question.
    pub fn open(name: &str, asking: fn()) -> Result<Line, String> {
        open_pipe(name).map(|h| Line { h, asking }).map_err(|rc| format!("{name}: error {rc}"))
    }

    pub fn say(&self, text: &str) {
        write_message(self.h, b'T', text);
    }

    /// Debug the engine's scripts from the other end.
    pub fn serve(&self, e: &Engine) -> Result<(), String> {
        let (send, lines) = channel();
        let (h, engine, stop) = (self.h, e.h as usize, e.js.JsBreak);
        // (It ends with the pipe.)
        std::thread::spawn(move || {
            while let Some((kind, text)) = read_message(h) {
                if kind == b'B' {
                    unsafe { stop(engine as HJS) };
                } else if send.send(CString::new(text.replace('\0', " ")).unwrap()).is_err() {
                    break;
                }
            }
        });
        let r = Box::leak(Box::new(Remote { h, asking: self.asking, lines, line: CString::default() }));
        e.check(unsafe { (e.js.JsDebug)(e.h, Some(on_pipe), r as *mut Remote as PVOID) })
    }
}

// ---- JS64's end ----

static PIPE: AtomicU32 = AtomicU32::new(0);

extern "C" fn break_remote(_: i32) {
    write_message(PIPE.load(Ordering::SeqCst), b'B', "");
}

/// `JS64 --debug --pm file.js ...`: PMJS64 runs the program, this window has
/// the debugger. Whether the program ended well.
pub fn window_program() -> Result<bool, String> {
    let name = format!("\\PIPE\\JSDEBUG\\{}", std::process::id());
    let c = CString::new(name.as_str()).unwrap();
    let mut h = 0;
    let rc = unsafe { DosCreateNPipe(c.as_ptr().cast(), &mut h, NP_ACCESS_DUPLEX | NP_NOINHERIT, NP_WAIT | NP_TYPE_BYTE | NP_READMODE_BYTE | 1, 8192, 8192, 0) };
    if rc != 0 {
        return Err(format!("{name}: error {rc}"));
    }
    // PMJS64 is where JS64 is. (Its arguments as they came, in the code page.)
    let program = std::env::current_exe().ok().and_then(|p| p.parent().map(|d| d.join("PMJS64.EXE"))).filter(|p| p.exists()).unwrap_or("PMJS64.EXE".into());
    let rest: Vec<_> = std::env::args_os().skip(3).collect();
    if rest.is_empty() {
        return Err("JS64 --debug --pm file.js [arguments]".into());
    }
    let mut child = std::process::Command::new(&program).arg("--debug-pipe").arg(&name).args(rest).spawn().map_err(|e| format!("{}: {e}", program.display()))?;
    let ended = std::thread::spawn(move || {
        let ok = child.wait().is_ok_and(|s| s.success());
        // (If it never came to the pipe, nobody else ends the wait there.)
        if let Ok(h) = open_pipe(&name) {
            unsafe { DosClose(h) };
        }
        ok
    });
    PIPE.store(h, Ordering::SeqCst);
    on_ctrl_c(break_remote);
    while unsafe { DosConnectNPipe(h) } == ERROR_INTERRUPT {}
    say("The program stops at its first statement. \"help\" shows the commands.\n");
    while let Some((kind, text)) = read_message(h) {
        if kind != b'A' {
            say(&text);
        } else if !write_message(h, b'L', &ask(&text)) {
            break;
        }
    }
    unsafe { DosClose(h) };
    let ok = ended.join().unwrap_or(false);
    say("The program has ended.\n");
    Ok(ok)
}
