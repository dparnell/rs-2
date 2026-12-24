//! JS64: runs JavaScript in a text window (docs/JAVASCRIPT.md).
//!
//!     JS64 file.js [args]    run a program, a module (its arguments: `args`)
//!     JS64                   read and run JavaScript line by line
//!     JS64 -e code           run the code and print its value
//!     JS64 --debug file.js [args]        run it in the debugger
//!     JS64 --debug --pm file.js [args]   the same with PMJS64, for programs
//!                                        with windows
//!     JS64 --test            test JSENGINE.DLL: PASS/FAIL lines, a summary
//!                            (--test PART: engine, interface, debugger, many)
//!     JS64 --bench           time a few loops
//!
//! Its scripts can call DLLs: import "os2" or "ffi". After -e and in typed
//! lines both are there as `os2` and `ffi`.

use js64::{Engine, Js, PRELOAD, debug};
use os2::*;
use rs2libc as _;
// (os2 has a println of its own.)
use std::println;

mod tests;

const ALL: u32 = JSF_HOST | JSF_DLLS;

fn show(e: &Engine, source: &str, name: &std::ffi::CStr) -> Result<(), String> {
    let v = e.eval(source, name, 0)?;
    let r = if unsafe { (e.js.JsTypeOf)(e.h, v) } == JST_UNDEFINED { Ok(()) } else { print(e, v) };
    unsafe { (e.js.JsFree)(e.h, v) };
    r
}

/// Print a value as console.log does.
fn print(e: &Engine, v: JSVAL) -> Result<(), String> {
    let log = e.eval("console.log", c"JS64", 0)?;
    let mut r = std::ptr::null_mut();
    let rc = unsafe { (e.js.JsCall)(e.h, log, std::ptr::null_mut(), 1, &v, &mut r) };
    unsafe { (e.js.JsFree)(e.h, log) };
    if rc == 0 { Ok(()) } else { Err(e.error()) }
}

fn prompt(e: &Engine) -> Result<(), String> {
    println!("SpiderMonkey on rs2. The modules os2 and ffi are here. quit() or Ctrl-Z ends it.");
    loop {
        let line = e.eval("readLine('js> ')", c"JS64", 0)?;
        if unsafe { (e.js.JsTypeOf)(e.h, line) } == JST_NULL {
            return Ok(());
        }
        let text = e.text(line)?;
        unsafe { (e.js.JsFree)(e.h, line) };
        if let Err(why) = show(e, &text, c"typed").and_then(|()| e.run_loop()) {
            complain(e, &why);
        }
    }
}

/// Print an error, as scripts' own text (in the screen's code page).
fn complain(e: &Engine, why: &str) {
    if e.eval(&format!("console.error({why:?})"), c"JS64", 0).is_err() {
        eprintln!("{why}");
    }
}

fn run(js: &Js, args: &[String]) -> Result<bool, String> {
    match args.first().map(String::as_str) {
        Some("--test") => return Ok(tests::all(js, args.get(1).map(String::as_str))),
        Some("-?" | "/?" | "--help") => {
            println!("JS64 file.js [arguments]\nJS64 --debug [--pm] file.js [arguments]\nJS64 -e code\nJS64\n\nPrograms can import \"os2\" (OS/2's functions) and \"ffi\" (any DLL's).");
            return Ok(true);
        }
        Some("--debug") if args.get(1).is_some_and(|a| a == "--pm") => return debug::window_program(),
        _ => {}
    }
    let e = Engine::new(js, ALL)?;
    let r = match args.first().map(String::as_str) {
        Some("--bench") => e.eval(include_str!("bench.js"), c"bench.js", 0).map(|_| ()),
        Some("-e") => {
            e.set_args(&[]);
            e.eval(PRELOAD, c"JS64", JSE_MODULE)?;
            show(&e, &args[1..].join(" "), c"-e").and_then(|()| e.run_loop())
        }
        Some("--debug") => {
            let file = args.get(1).ok_or("JS64 --debug file.js [arguments]")?;
            e.set_args(&args[2..]);
            let r = debug::console(&e).and_then(|()| e.run_file(file));
            if r.is_ok() {
                debug::say("The program has ended.\n");
            }
            r
        }
        Some(file) => {
            e.set_args(&args[1..]);
            e.run_file(file)
        }
        None => {
            e.eval(PRELOAD, c"JS64", JSE_MODULE)?;
            prompt(&e)
        }
    };
    if let Err(why) = &r {
        complain(&e, why);
    }
    Ok(r.is_ok())
}

fn main() {
    let ok = js64::load().and_then(|js| run(&js, &js64::args())).unwrap_or_else(|why| {
        eprintln!("JS64: {why}");
        false
    });
    std::process::exit(!ok as i32);
}
