//! JS64 --test: test.js and wasm.js (the language), dll.js (the modules ffi
//! and os2), and JSENGINE.DLL's C interface.

use std::ffi::CStr;
use std::ptr::{null, null_mut};
use std::sync::Mutex;
use std::time::{Duration, Instant};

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
unsafe extern "C" fn result(h: HJS, _this: JSVAL, argc: ULONG, argv: PCJSVAL, user: PVOID) -> JSVAL {
    // (The engine ends where it is made, not here.)
    let e = std::mem::ManuallyDrop::new(Engine { js: unsafe { &*(user as *const Js) }, h });
    let arg = |i| if i < argc { e.text(unsafe { *argv.add(i as usize) }).unwrap_or_default() } else { String::new() };
    report(&arg(0), &arg(1));
    null_mut()
}

unsafe extern "C" fn add(h: HJS, _this: JSVAL, argc: ULONG, argv: PCJSVAL, user: PVOID) -> JSVAL {
    let js = unsafe { &*(user as *const Js) };
    let mut sum = 0.0;
    for i in 0..argc as usize {
        let mut n = 0.0;
        unsafe {
            if (js.JsTypeOf)(h, *argv.add(i)) != JST_NUMBER {
                (js.JsThrow)(h, c"add: not a number".as_ptr().cast());
                return null_mut();
            }
            (js.JsToNumber)(h, *argv.add(i), &mut n);
        }
        sum += n;
    }
    unsafe { (js.JsNumber)(h, sum) }
}

fn define(e: &Engine, name: &CStr, f: PFNJS) {
    unsafe {
        let (global, v) = ((e.js.JsGlobal)(e.h), (e.js.JsFunction)(e.h, name.as_ptr().cast(), f, e.js as *const Js as PVOID));
        (e.js.JsSet)(e.h, global, name.as_ptr().cast(), v);
        (e.js.JsFree)(e.h, v);
        (e.js.JsFree)(e.h, global);
    }
}

fn engine(js: &Js) {
    let e = match Engine::new(js, ALL) {
        Ok(e) => e,
        Err(why) => return report("an engine", &why),
    };
    define(&e, c"result", Some(result));
    for (name, source, flags) in [
        (c"test.js", include_str!("test.js"), 0),
        (c"wasm.js", include_str!("wasm.js"), 0),
        (c"dll.js", include_str!("dll.js"), JSE_MODULE),
    ] {
        if let Err(why) = e.eval(source, name, flags).and_then(|_| e.run_loop()) {
            report(&name.to_string_lossy(), &why);
        }
    }
    expect("promises and async functions", &e.value("order.join()"), "a,b,c,d,e,rejected");
    expect("exceptions reach the program", &e.value("\n throw new RangeError('x')"), "test:2:8: RangeError: x");
    expect("Unicode both ways", &e.value("'\u{1f600}\u{e9}'.split('').length + '\u{1f600}\u{e9}'"), "3\u{1f600}\u{e9}");
    expect("a rejected promise nobody looks after", &{
        let _ = e.eval("Promise.reject(new Error('lost'))", c"test", 0);
        e.run_loop().err().unwrap_or_default()
    }, "test:1:16: Error: lost");

    // A script that never ends, stopped by another thread; also where it
    // waits, and in a function that a DLL calls.
    for (name, source) in [
        ("an endless script can be stopped", "for (;;);"),
        ("a timer can be stopped", "setTimeout(print, 60000)"),
        ("a callback can be stopped", "ffi.func(ffi.callback('void()', () => { for (;;); }), 'void', '')(); result('a callback can be stopped', 'went on')"),
    ] {
        let _ = e.eval(PRELOAD, c"test", JSE_MODULE);
        let (h, interrupt) = (e.h as usize, js.JsInterrupt);
        let stopper = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(300));
            unsafe { interrupt(h as HJS) };
        });
        let started = Instant::now();
        let r = e.eval(source, c"test", 0).and_then(|_| e.run_loop());
        stopper.join().unwrap();
        expect(name, &r.err().unwrap_or("ended".into()), "stopped");
        if started.elapsed() > Duration::from_secs(5) {
            report(name, "much too late");
        }
    }
    expect("and the next one runs", &e.value("6 * 7"), "42");
}

/// The C interface, one function after the other.
fn interface(js: &Js) {
    let Ok(e) = Engine::new(js, 0) else { return report("an engine after another", "none") };
    let h = e.h;
    unsafe {
        define(&e, c"add", Some(add));
        expect("C: a function of C's", &e.value("add(1, 2, 3.5)"), "6.5");
        expect("C: it throws", &e.value("try { add('x') } catch (e) { `caught ${e.message}` }"), "caught add: not a number");
        expect("C: it throws on", &e.value("add({})"), "test:1:4: Error: add: not a number");
        let o = (js.JsObject)(h);
        for (name, v) in [
            (c"n", (js.JsNumber)(h, 1.5)),
            (c"s", (js.JsString)(h, c"caf\u{e9}".as_ptr().cast(), ULONG_PTR::MAX)),
            (c"b", (js.JsBool)(h, 1)),
            (c"z", (js.JsNull)(h)),
            (c"a", (js.JsArray)(h)),
            (c"u", null_mut()),
            (c"d", (js.JsBuffer)(h, [1u8, 2, 250].as_ptr().cast(), 3)),
        ] {
            (js.JsSet)(h, o, name.as_ptr().cast(), v);
            (js.JsFree)(h, v);
        }
        let mut a = null_mut();
        (js.JsGet)(h, o, c"a".as_ptr().cast(), &mut a);
        (js.JsSetAt)(h, a, 2, o);
        (js.JsCollect)(h);
        let f = e.eval("(function (o, x) { return [this.length, o.n, o.s, o.b, o.z, o.u, o.a[2] === o, new Uint8Array(o.d)[2], x].join() })", c"f", 0).unwrap();
        let mut r = null_mut();
        let rc = (js.JsCall)(h, f, a, 2, [o, f].as_ptr(), &mut r);
        let text = e.text(r).unwrap_or_default();
        expect("C: objects, arrays, calls", &format!("{rc} {}", text.split("function").next().unwrap()), "0 3,1.5,caf\u{e9},true,,,true,250,");
        let mut at = null_mut();
        (js.JsGetAt)(h, a, 2, &mut at);
        let types: Vec<String> = [at, f, a, r, null_mut()].iter().map(|&v| (js.JsTypeOf)(h, v).to_string()).collect();
        expect("C: types", &types.join(","), "5,6,5,4,0");
        let (mut small, mut n) = ([0xffu8; 5], 0);
        (js.JsToString)(h, r, small.as_mut_ptr(), 5, &mut n);
        expect("C: text cut off", &format!("{small:?} {}", n as usize == text.len()), "[51, 44, 49, 46, 0] true");
        let mut d = null_mut();
        (js.JsGet)(h, o, c"d".as_ptr().cast(), &mut d);
        let mut b = [0u8; 4];
        let rc = (js.JsToBytes)(h, d, b.as_mut_ptr().cast(), 4, &mut n);
        expect("C: bytes", &format!("{rc} {n} {b:?}"), "0 3 [1, 2, 250, 0]");
        let mut x = 0.0;
        let codes = [(js.JsFree)(h, a), (js.JsFree)(h, a), (js.JsToNumber)(h, a, &mut x), (js.JsGet)(h, r, c"x".as_ptr().cast(), &mut at), (js.JsEval)(h, null(), 0, null(), 0, null_mut())];
        expect("C: wrong handles", &format!("{codes:?}"), "[0, 2, 2, 6, 0]");
        let mut second = null_mut();
        expect("C: one engine to a thread", &format!("{}", (js.JsCreate)(0, &mut second)), "4");
        let (create, destroy, hh) = (js.JsTypeOf, js.JsDestroy, h as usize);
        let other = std::thread::spawn(move || (create(hh as HJS, null_mut()), destroy(hh as HJS))).join().unwrap();
        expect("C: another thread's engine", &format!("{other:?}"), "(0, 3)");
    }
    // Without flags scripts have the language and nothing else.
    expect("no host functions without JSF_HOST", &e.value("[typeof print, typeof console, typeof readFile, typeof setTimeout].join()"), "undefined,undefined,undefined,undefined");
    for spec in ["ffi", "os2", "os2-macros", "C:\\CONFIG.SYS"] {
        let got = match e.eval(&format!("import x from {spec:?};"), c"m", JSE_MODULE) {
            Ok(_) => "imported".into(),
            Err(why) => why,
        };
        report(&format!("no import of {spec} without its flag"), if got.contains("this program does not let scripts") { "" } else { &got });
    }
    drop(e);
    if let Ok(e) = Engine::new(js, JSF_HOST) {
        let _ = e.eval("import('ffi').then(() => { globalThis.r = 'imported' }, e => { globalThis.r = e.message })", c"m", 0);
        let _ = e.run_loop();
        report("no import() of ffi with JSF_HOST alone", if e.value("r").contains("does not let scripts call DLLs") { "" } else { "imported" });
    }
}

pub fn all(js: &Js) -> bool {
    let started = Instant::now();
    engine(js);
    interface(js);

    // Engines of their own in threads, at the same time.
    std::thread::scope(|s| {
        let workers: Vec<_> = (0..4u64)
            .map(|n| {
                std::thread::Builder::new().stack_size(4 << 20).spawn_scoped(s, move || {
                    Engine::new(js, ALL).map(|e| e.value(&format!("let a = []; for (let i = 0; i < 200000; i++) a.push({{i}}); gc(); a.reduce((s, o) => s + o.i, {n})")))
                })
            })
            .collect();
        for (n, w) in workers.into_iter().enumerate() {
            let got = w.unwrap().join().unwrap_or(Err("panicked".into())).unwrap_or_else(|e| e);
            expect(&format!("an engine in a thread, {}", n + 1), &got, &(19_999_900_000u64 + n as u64).to_string());
        }
    });
    // Many one after another: their memory comes back.
    let ok = (0..10).all(|_| Engine::new(js, 0).is_ok_and(|e| e.value("new Array(100000).fill(1).length") == "100000"));
    report("ten engines in turn", if ok { "" } else { "a wrong value" });

    let (passed, failed) = *RESULTS.lock().unwrap();
    println!("js64: {passed} passed, {failed} failed in {} ms", started.elapsed().as_millis());
    failed == 0
}
