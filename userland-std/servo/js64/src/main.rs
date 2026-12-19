//! JS64: SpiderMonkey in a console program (docs/SERVO.md, stage 3).
//!
//!     JS64                   read and run JavaScript line by line
//!     JS64 file.js [args]    run a script (its arguments are in `args`)
//!     JS64 -e code           run the code and print its value
//!     JS64 --test            test the engine: PASS/FAIL lines, a summary
//!     JS64 --bench           time a few loops
//!
//! Besides the language's own, scripts have print(...), console.log(...),
//! load(file), readFile(file), gc(), now() in milliseconds and quit(code).

use std::ffi::CString;
use std::io::{BufRead, Write};
use std::ptr::{self, NonNull};
use std::sync::OnceLock;
use std::time::Instant;

use mozjs::context::{JSContext, RawJSContext};
use mozjs::conversions::jsstr_to_string;
use mozjs::jsapi::JS::ToMaybeWrappedJSMicroTask;
use mozjs::jsapi::{MutableHandleObject, CallArgs, GCReason, JS_ReportErrorUTF8, JSNative, OnNewGlobalHookOption, Value};
use mozjs::jsval::{DoubleValue, UndefinedValue};
use mozjs::realm::AutoRealm;
use mozjs::rooted;
use mozjs::rust::wrappers2::{JS_DefineFunction, DequeueNextRegularMicroTask, HasRegularMicroTasks, JS_GC, JS_IsExceptionPending, JS_NewGlobalObject, RunJSMicroTask, SetJobQueue};
use mozjs::rust::{
    CompileOptionsWrapper, Handle, HandleObject, HandleValue, JSEngine, MutableHandleValue, RealmOptions, Runtime, SIMPLE_GLOBAL_CLASS,
    ToString, error_info_from_exception_stack, evaluate_script,
};
use rs2libc as _;

/// A value as JavaScript's String() gives it; None if that threw.
fn text(cx: &mut JSContext, v: HandleValue) -> Option<String> {
    if v.get().is_symbol() {
        return Some("Symbol()".to_string());
    }
    let s = NonNull::new(unsafe { ToString(cx, v) })?;
    Some(unsafe { jsstr_to_string(cx, s) })
}

/// The arguments of a native function as text; None if one threw.
unsafe fn texts(cx: &mut JSContext, args: &CallArgs) -> Option<Vec<String>> {
    (0..args.argc_).map(|i| text(cx, unsafe { Handle::from_raw(args.get(i)) })).collect()
}

fn throw(cx: &mut JSContext, message: &str) -> bool {
    let message = CString::new(message.replace('\0', " ")).unwrap();
    unsafe { JS_ReportErrorUTF8(cx.raw_cx(), c"%s".as_ptr(), message.as_ptr()) };
    false
}

/// A native function: `fn(cx, args) -> bool`, false when it threw.
macro_rules! native {
    ($name:ident, $cx:ident, $args:ident, $body:block) => {
        unsafe extern "C" fn $name(cx: *mut RawJSContext, argc: u32, vp: *mut Value) -> bool {
            let mut cx = unsafe { JSContext::from_ptr(NonNull::new(cx).unwrap()) };
            let $cx = &mut cx;
            let $args = unsafe { CallArgs::from_vp(vp, argc) };
            $args.rval().set(UndefinedValue());
            $body
        }
    };
}

mod tests;

native!(print, cx, args, {
    let Some(words) = (unsafe { texts(cx, &args) }) else { return false };
    println!("{}", words.join(" "));
    true
});

native!(gc, cx, _args, {
    unsafe { JS_GC(cx, GCReason::API) };
    true
});

native!(now, _cx, args, {
    static START: OnceLock<Instant> = OnceLock::new();
    args.rval().set(DoubleValue(START.get_or_init(Instant::now).elapsed().as_secs_f64() * 1000.0));
    true
});

native!(quit, cx, args, {
    let Some(words) = (unsafe { texts(cx, &args) }) else { return false };
    std::process::exit(words.first().and_then(|w| w.parse().ok()).unwrap_or(0))
});

native!(read_file, cx, args, {
    let Some(words) = (unsafe { texts(cx, &args) }) else { return false };
    let Some(file) = words.first() else { return throw(cx, "readFile needs a file name") };
    match std::fs::read(file) {
        Ok(bytes) => {
            use mozjs::conversions::ToJSValConvertible;
            let s = String::from_utf8_lossy(&bytes).into_owned();
            unsafe { s.to_jsval(cx, mozjs::rust::MutableHandle::from_raw(args.rval())) };
            true
        }
        Err(e) => throw(cx, &format!("{file}: {e}")),
    }
});

native!(load, cx, args, {
    let Some(words) = (unsafe { texts(cx, &args) }) else { return false };
    rooted!(&in(cx) let global = unsafe { mozjs::jsapi::CurrentGlobalOrNull(cx.raw_cx()) });
    for file in words {
        let source = match std::fs::read(&file) {
            Ok(bytes) => String::from_utf8_lossy(&bytes).into_owned(),
            Err(e) => return throw(cx, &format!("{file}: {e}")),
        };
        rooted!(&in(cx) let mut value = UndefinedValue());
        if run(cx, global.handle(), &source, &file, value.handle_mut()).is_err() {
            return false;
        }
    }
    true
});

/// Evaluate a script. On an error the exception is left pending.
fn run(cx: &mut JSContext, global: HandleObject, source: &str, name: &str, value: MutableHandleValue) -> Result<(), ()> {
    // SpiderMonkey does not skip a byte order mark or a #! line here.
    let source = source.strip_prefix('\u{feff}').unwrap_or(source);
    let options = CompileOptionsWrapper::new(cx, CString::new(name).unwrap_or_default(), 1);
    evaluate_script(cx, global, source, value, options)
}

/// Take the pending exception: "file:line:column: RangeError: message".
fn exception(cx: &mut JSContext) -> String {
    if !unsafe { JS_IsExceptionPending(cx) } {
        return "stopped".to_string();
    }
    rooted!(&in(cx) let mut value = UndefinedValue());
    let Some(e) = error_info_from_exception_stack(cx, value.handle_mut()) else { return "an error without a description".to_string() };
    let what = if value.get().is_object() { text(cx, value.handle()) } else { None };
    format!("{}:{}:{}: {}", e.filename, e.line, e.col, what.unwrap_or(e.message))
}

/// The promises' jobs are in a queue of the engine's, which the embedder
/// empties when it likes: here, after each script.
static JOBS: mozjs::glue::JobQueueTraps = mozjs::glue::JobQueueTraps {
    getHostDefinedData: Some(host_data),
    getHostDefinedGlobal: Some(host_global),
    runJobs: Some(run_jobs),
    traceNonGCThingMicroTask: Some(no_jobs_of_ours),
};

unsafe extern "C" fn host_data(_cx: *mut RawJSContext, global: MutableHandleObject, data: MutableHandleObject) -> bool {
    global.set(ptr::null_mut());
    data.set(ptr::null_mut());
    true
}

unsafe extern "C" fn host_global(_cx: *mut RawJSContext, data: MutableHandleObject) -> bool {
    data.set(ptr::null_mut());
    true
}

unsafe extern "C" fn no_jobs_of_ours(_trc: *mut mozjs::jsapi::JSTracer, _value: *mut Value) {}

unsafe extern "C" fn run_jobs(cx: *mut RawJSContext) {
    let mut cx = unsafe { JSContext::from_ptr(NonNull::new(cx).unwrap()) };
    let cx = &mut cx;
    while unsafe { HasRegularMicroTasks(cx) } {
        rooted!(&in(cx) let job = unsafe { DequeueNextRegularMicroTask(cx) });
        rooted!(&in(cx) let job = unsafe { ToMaybeWrappedJSMicroTask(&job.get()) });
        if !unsafe { RunJSMicroTask(cx, job.handle()) } {
            eprintln!("{}", exception(cx));
        }
    }
}

/// What a runtime runs scripts in: a global object with our functions.
fn with_global<R>(rt: &mut Runtime, f: impl FnOnce(&mut JSContext, HandleObject) -> R) -> R {
    let cx = rt.cx();
    // Made for the runtime's whole life, and never freed: it is some bytes.
    unsafe { SetJobQueue(cx, mozjs::glue::CreateJobQueue(&JOBS).cast()) };
    let options = RealmOptions::default();
    rooted!(&in(cx) let global = unsafe {
        JS_NewGlobalObject(cx, &SIMPLE_GLOBAL_CLASS, ptr::null_mut(), OnNewGlobalHookOption::FireOnNewGlobalHook, &*options)
    });
    assert!(!global.is_null(), "no global object");
    let mut realm = AutoRealm::new_from_handle(cx, global.handle());
    let cx: &mut JSContext = &mut realm;
    let functions: [(&std::ffi::CStr, JSNative); 6] =
        [(c"print", Some(print)), (c"gc", Some(gc)), (c"now", Some(now)), (c"quit", Some(quit)), (c"readFile", Some(read_file)), (c"load", Some(load))];
    for (name, function) in functions {
        assert!(!unsafe { JS_DefineFunction(cx, global.handle(), name.as_ptr(), function, 0, 0) }.is_null());
    }
    rooted!(&in(cx) let mut value = UndefinedValue());
    let console = "var console = { log: print, info: print, warn: print, error: print };";
    run(cx, global.handle(), console, "JS64", value.handle_mut()).expect("console");
    f(cx, global.handle())
}

/// Run a script, then the jobs of its promises; print what it threw.
fn script(cx: &mut JSContext, global: HandleObject, source: &str, name: &str, show: bool) -> bool {
    rooted!(&in(cx) let mut value = UndefinedValue());
    let ok = run(cx, global, source, name, value.handle_mut()).is_ok();
    if !ok {
        eprintln!("{}", exception(cx));
    }
    unsafe { run_jobs(cx.raw_cx()) };
    if ok && show && !value.get().is_undefined() {
        match text(cx, value.handle()) {
            Some(s) => println!("{s}"),
            None => eprintln!("{}", exception(cx)),
        }
    }
    ok
}

fn prompt(cx: &mut JSContext, global: HandleObject) {
    println!("SpiderMonkey on rs2{}. quit() or Ctrl-Z ends it.", if cfg!(feature = "jit") { "" } else { " (no JIT)" });
    let mut lines = std::io::stdin().lock().lines();
    loop {
        print!("js> ");
        let _ = std::io::stdout().flush();
        let Some(Ok(line)) = lines.next() else { break };
        script(cx, global, &line, "typed", true);
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let engine = JSEngine::init().expect("JS_Init failed");
    let ok = match args.first().map(String::as_str) {
        Some("--test") => tests::all(&engine),
        Some("--bench") => with_global(&mut Runtime::new(engine.handle()), |cx, global| script(cx, global, include_str!("bench.js"), "bench.js", false)),
        Some("-e") => with_global(&mut Runtime::new(engine.handle()), |cx, global| script(cx, global, &args[1..].join(" "), "-e", true)),
        Some(file) => match std::fs::read(file) {
            Ok(source) => with_global(&mut Runtime::new(engine.handle()), |cx, global| {
                let list: Vec<String> = args[1..].iter().map(|a| format!("{a:?}")).collect();
                script(cx, global, &format!("var args = [{}];", list.join(",")), "JS64", false);
                script(cx, global, &String::from_utf8_lossy(&source), file, false)
            }),
            Err(e) => {
                eprintln!("{file}: {e}");
                false
            }
        },
        None => {
            with_global(&mut Runtime::new(engine.handle()), prompt);
            true
        }
    };
    drop(engine);
    std::process::exit(!ok as i32);
}
