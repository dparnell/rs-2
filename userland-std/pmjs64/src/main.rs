//! PMJS64: runs a JavaScript program that has windows (docs/JAVASCRIPT.md).
//!
//!     PMJS64 file.js [args]
//!
//! A Presentation Manager program: no text window opens for it, and errors
//! come in a message box. The script makes its own message queue and window.
//! `JS64 --debug --pm file.js` runs it in the debugger: JS64 starts PMJS64
//! with `--debug-pipe` and the name of a pipe, through which they talk.

use std::sync::atomic::{AtomicU32, Ordering};

use js64::{Engine, debug};
use os2::*;
use rs2libc as _;

os2::app_type!(PM);

fn run(file: &str, args: &[String]) -> Result<(), String> {
    let js = js64::load()?;
    let e = Engine::new(&js, JSF_HOST | JSF_DLLS)?;
    e.set_args(args);
    e.run_file(file)
}

/// The debugger's window: the active one as this program starts.
static WINDOW: AtomicU32 = AtomicU32::new(0);

/// The program stops, and its windows with it: if one of them is the active
/// one, what is typed should go to the debugger instead.
fn give_focus() {
    let (mut pid, mut tid) = (0, 0);
    unsafe {
        let active = WinQueryActiveWindow(HWND_DESKTOP);
        if active != 0 && WinQueryWindowProcess(active, &mut pid, &mut tid) != 0 && pid == std::process::id() {
            WinSetActiveWindow(HWND_DESKTOP, WINDOW.load(Ordering::Relaxed));
        }
    }
}

/// The same for JS64's debugger at the other end of a pipe, which shows the
/// errors too.
fn run_debugged(pipe: &str, file: &str, args: &[String]) -> Result<(), String> {
    WINDOW.store(unsafe { WinQueryActiveWindow(HWND_DESKTOP) }, Ordering::Relaxed);
    let line = debug::Line::open(pipe, give_focus)?;
    let r = js64::load().and_then(|js| {
        let e = Engine::new(&js, JSF_HOST | JSF_DLLS)?;
        e.set_args(args);
        line.serve(&e)?;
        e.run_file(file)
    });
    if let Err(why) = &r {
        line.say(&format!("{why}\n"));
    }
    r
}

fn message(text: &str) {
    let text = std::ffi::CString::new(text.replace('\0', " ")).unwrap();
    unsafe {
        let hab = WinInitialize(0);
        // (The script may have left a queue: then this one is refused.)
        let hmq = WinCreateMsgQueue(hab, 0);
        WinMessageBox(HWND_DESKTOP, HWND_DESKTOP, text.as_ptr().cast(), c"JavaScript".as_ptr().cast(), 0, MB_OK | MB_ERROR | MB_MOVEABLE);
        if hmq != 0 {
            WinDestroyMsgQueue(hmq);
        }
    }
}

fn main() {
    let args = js64::args();
    if let [flag, pipe, file, rest @ ..] = &args[..]
        && flag == "--debug-pipe"
    {
        std::process::exit(run_debugged(pipe, file, rest).is_err() as i32);
    }
    let r = match args.first() {
        Some(a) if a == "--debug" => Err("The debugger needs a text window. Type there:\n\nJS64 --debug --pm file.js [arguments]".into()),
        Some(file) => run(file, &args[1..]),
        None => Err("PMJS64 file.js [arguments]\n\nruns a JavaScript program that has windows. JS64 runs those for a text window.".into()),
    };
    if let Err(why) = r {
        eprintln!("{why}");
        message(&why);
        std::process::exit(1);
    }
}
