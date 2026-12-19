//! JS64 --test: test.js and wasm.js, and what needs the embedder's side:
//! promise jobs, several runtimes and threads, stopping a script.

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

use mozjs::offthread::compile_to_stencil_offthread;
use mozjs::rust::wrappers2::{InstantiateGlobalStencil, JS_AddInterruptCallback, JS_ExecuteScript};

use super::*;

static RESULTS: Mutex<(u32, u32)> = Mutex::new((0, 0));

fn report(name: &str, why: &str) {
    let mut r = RESULTS.lock().unwrap();
    if why.is_empty() {
        r.0 += 1;
        println!("PASS {name}");
    } else {
        r.1 += 1;
        println!("FAIL {name}: {why}");
    }
}

fn expect(name: &str, got: &str, want: &str) {
    report(name, &if got == want { String::new() } else { format!("{got:?}, expected {want:?}") });
}

// result(name, why): why is empty when the check passed.
native!(result, cx, args, {
    let Some(words) = (unsafe { texts(cx, &args) }) else { return false };
    report(&words[0], &words[1]);
    true
});

/// The value of `source` as text, or the exception.
fn value(cx: &mut JSContext, global: HandleObject, source: &str) -> String {
    rooted!(&in(cx) let mut v = UndefinedValue());
    match run(cx, global, source, "test", v.handle_mut()) {
        Ok(()) => text(cx, v.handle()).unwrap_or_else(|| exception(cx)),
        Err(()) => exception(cx),
    }
}

static STOP: AtomicBool = AtomicBool::new(false);

unsafe extern "C" fn interrupted(_cx: *mut RawJSContext) -> bool {
    !STOP.swap(false, Ordering::SeqCst)
}

unsafe extern "C" fn panics(_cx: *mut RawJSContext, _argc: u32, _vp: *mut Value) -> bool {
    let mut ok = false;
    mozjs::panic::wrap_panic(&mut || {
        ok = true;
        panic!("from a native function");
    });
    !ok
}

pub fn all(engine: &JSEngine) -> bool {
    let started = Instant::now();
    let mut rt = Runtime::new(engine.handle());
    let parent = rt.prepare_for_new_child();
    let remote = rt.thread_safe_js_context();
    with_global(&mut rt, |cx, global| {
        unsafe { JS_DefineFunction(cx, global, c"result".as_ptr(), Some(result), 2, 0) };
        for (name, source) in [("test.js", include_str!("test.js")), ("wasm.js", include_str!("wasm.js"))] {
            if !script(cx, global, source, name, false) {
                report(name, "did not run to its end");
            }
        }
        expect("promises and async functions", &value(cx, global, "order.join()"), "a,b,c,d,e,rejected");
        expect("exceptions reach the program", &value(cx, global, "\n throw new RangeError('x')"), "test:2:8: RangeError: x");
        expect("Unicode both ways", &value(cx, global, "'\u{1f600}\u{e9}'.split('').length + '\u{1f600}\u{e9}'"), "3\u{1f600}\u{e9}");

        // A script that never ends, stopped by another thread.
        unsafe { JS_AddInterruptCallback(cx, Some(interrupted)) };
        let stopper = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(300));
            STOP.store(true, Ordering::SeqCst);
            remote.request_interrupt_callback();
        });
        expect("an endless script can be stopped", &value(cx, global, "for (;;);"), "stopped");
        stopper.join().unwrap();
        expect("and the next one runs", &value(cx, global, "6 * 7"), "42");

        // Parsed by a thread of its own, run here.
        let options = CompileOptionsWrapper::new(cx, c"offthread".to_owned(), 1);
        let source = std::sync::Arc::new(format!("var big = [{}]; big.length", "1,".repeat(100_000)));
        let token = compile_to_stencil_offthread(options.ptr as *const _, source, Some);
        let got = token.finish().and_then(|mut c| {
            let instantiate = (&c.compile_options).into();
            let stencil = c.stencil?;
            rooted!(&in(cx) let script = unsafe { InstantiateGlobalStencil(cx, &instantiate, *stencil, c.storage.as_mut_ptr()) });
            rooted!(&in(cx) let mut v = UndefinedValue());
            (unsafe { JS_ExecuteScript(cx, script.handle(), v.handle_mut()) }).then(|| text(cx, v.handle()).unwrap())
        });
        expect("a script compiled by another thread", got.as_deref().unwrap_or("nothing"), "100000");

        // A panic in a native function passes through the engine's frames.
        unsafe { JS_DefineFunction(cx, global, c"panics".as_ptr(), Some(panics), 0, 0) };
        let hook = std::panic::take_hook();
        std::panic::set_hook(Box::new(|_| ()));
        let caught = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| value(cx, global, "[1].map(() => panics())")));
        std::panic::set_hook(hook);
        let what = caught.err().and_then(|p| p.downcast_ref::<&str>().map(|s| s.to_string()));
        expect("a panic through the engine", what.as_deref().unwrap_or("none"), "from a native function");
    });

    // Workers: runtimes of their own in threads, at the same time.
    let mut workers = vec![];
    let mut parents = vec![parent];
    parents.extend((0..3).map(|_| rt.prepare_for_new_child()));
    for (n, parent) in parents.into_iter().enumerate() {
        workers.push(std::thread::Builder::new().stack_size(4 << 20).spawn(move || {
            let mut rt = unsafe { Runtime::create_with_parent(parent) };
            with_global(&mut rt, |cx, global| value(cx, global, &format!("let a = []; for (let i = 0; i < 200000; i++) a.push({{i}}); gc(); a.reduce((s, o) => s + o.i, {n})")))
        }));
    }
    for (n, w) in workers.into_iter().enumerate() {
        let got = w.unwrap().join().unwrap_or_else(|_| "panicked".to_string());
        expect(&format!("runtime in a thread, {}", n + 1), &got, &(19_999_900_000u64 + n as u64).to_string());
    }
    drop(rt);

    // Many runtimes one after another: their memory comes back.
    let ok = (0..10).all(|_| with_global(&mut Runtime::new(engine.handle()), |cx, global| value(cx, global, "new Array(100000).fill(1).length")) == "100000");
    report("ten runtimes in turn", if ok { "" } else { "a wrong value" });

    let (passed, failed) = *RESULTS.lock().unwrap();
    println!("js64: {passed} passed, {failed} failed in {} ms{}", started.elapsed().as_millis(), if cfg!(feature = "jit") { "" } else { " (no JIT)" });
    failed == 0
}
