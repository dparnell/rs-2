//! PMJS64: runs a JavaScript program that has windows (docs/JAVASCRIPT.md).
//!
//!     PMJS64 file.js [args]
//!
//! A Presentation Manager program: no text window opens for it, and errors
//! come in a message box. The script makes its own message queue and window.

use js64::Engine;
use os2::*;
use rs2libc as _;

os2::app_type!(PM);

fn run(file: &str, args: &[String]) -> Result<(), String> {
    let js = js64::load()?;
    let e = Engine::new(&js, JSF_HOST | JSF_DLLS)?;
    e.set_args(args);
    e.run_file(file)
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
    let r = match args.first() {
        Some(file) => run(file, &args[1..]),
        None => Err("PMJS64 file.js [arguments]\n\nruns a JavaScript program that has windows. JS64 runs those for a text window.".into()),
    };
    if let Err(why) = r {
        eprintln!("{why}");
        message(&why);
        std::process::exit(1);
    }
}
