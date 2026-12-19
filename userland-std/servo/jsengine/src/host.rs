//! What scripts have besides the language with JSF_HOST: print, console,
//! files, timers, the program's arguments... (js/host.js is the other
//! half).

use std::io::{BufRead, IsTerminal, Write};
use std::ptr;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use mozjs::gc::Handle;
use mozjs::jsapi::{self, CallArgs, Value};
use mozjs::jsval::{DoubleValue, Int32Value, NullValue, ObjectValue, StringValue, UndefinedValue};
use mozjs::rooted;
use os2::api::jsengine::*;

use crate::codepage;
use crate::engine::*;
use crate::ffi::{bytes_of, new_buffer};
use crate::native;

/// The current directory, with a \ at the end.
pub fn cwd() -> String {
    let mut s = std::env::current_dir().map(|d| codepage::name(d.as_os_str()).replace('/', "\\")).unwrap_or_default();
    if !s.ends_with('\\') {
        s.push('\\');
    }
    s
}

pub fn arg(cx: Cx, args: &CallArgs, i: u32) -> Result<String, String> {
    text(cx, unsafe { Handle::from_raw(args.get(i)) }).ok_or_else(String::new)
}

/// Text for the screen is in the process's code page; files and pipes get
/// UTF-8.
fn write(mut out: impl Write + IsTerminal, s: &str) -> std::io::Result<()> {
    if out.is_terminal() {
        out.write_all(&codepage::encode(s, codepage::current()))?;
    } else {
        out.write_all(s.as_bytes())?;
    }
    out.flush()
}

native!(write_out, cx, args, {
    let s = arg(cx, &args, 0)?;
    let _ = write(std::io::stdout().lock(), &s);
    Ok(UndefinedValue())
});

native!(write_err, cx, args, {
    let s = arg(cx, &args, 0)?;
    let _ = write(std::io::stderr().lock(), &s);
    Ok(UndefinedValue())
});

native!(read_line, cx, _args, {
    let mut line = Vec::new();
    let input = std::io::stdin();
    let n = input.lock().read_until(b'\n', &mut line).map_err(|e| e.to_string())?;
    if n == 0 {
        return Ok(NullValue());
    }
    while matches!(line.last(), Some(b'\n' | b'\r')) {
        line.pop();
    }
    let s = if input.is_terminal() { codepage::decode(&line, codepage::current()) } else { String::from_utf8_lossy(&line).into_owned() };
    Ok(unsafe { StringValue(&*string(cx, &s)) })
});

native!(read_file, cx, args, {
    let name = arg(cx, &args, 0)?;
    let b = std::fs::read(codepage::path(&name)).map_err(|e| format!("{name}: {e}"))?;
    let s = String::from_utf8_lossy(&b);
    Ok(unsafe { StringValue(&*string(cx, s.strip_prefix('\u{feff}').unwrap_or(&s))) })
});

native!(read_bytes, cx, args, {
    let name = arg(cx, &args, 0)?;
    let b = std::fs::read(codepage::path(&name)).map_err(|e| format!("{name}: {e}"))?;
    Ok(ObjectValue(new_buffer(cx, &b)?))
});

// writeFile(name, text or bytes, append)
native!(write_file, cx, args, {
    let name = arg(cx, &args, 0)?;
    let v = args.get(1).get();
    let data = match if v.is_object() { bytes_of(v.to_object()) } else { None } {
        Some((p, n)) => unsafe { std::slice::from_raw_parts(p, n) }.to_vec(),
        None => arg(cx, &args, 1)?.into_bytes(),
    };
    let append = args.get(2).get().is_boolean() && args.get(2).get().to_boolean();
    let r = if append {
        std::fs::OpenOptions::new().append(true).create(true).open(codepage::path(&name)).and_then(|mut f| f.write_all(&data))
    } else {
        std::fs::write(codepage::path(&name), &data)
    };
    r.map_err(|e| format!("{name}: {e}"))?;
    Ok(UndefinedValue())
});

// load(file): run a script (not a module) in the global scope.
native!(load, cx, args, {
    let e = Engine::current().ok_or("no engine")?;
    let name = arg(cx, &args, 0)?;
    let b = std::fs::read(codepage::path(&name)).map_err(|e| format!("{name}: {e}"))?;
    rooted!(in(cx) let mut v = UndefinedValue());
    e.eval(cx, &String::from_utf8_lossy(&b), &name, v.handle_mut()).map_err(|_| String::new())?;
    Ok(v.get())
});

native!(env, cx, args, {
    let name = arg(cx, &args, 0)?;
    Ok(match std::env::var_os(codepage::path(&name)) {
        Some(v) => unsafe { StringValue(&*string(cx, &codepage::name(&v))) },
        None => UndefinedValue(),
    })
});

native!(now, _cx, _args, {
    static START: OnceLock<Instant> = OnceLock::new();
    Ok(DoubleValue(START.get_or_init(Instant::now).elapsed().as_secs_f64() * 1000.0))
});

native!(sleep, _cx, args, {
    let v = args.get(0).get();
    let ms = if v.is_number() { v.to_number() } else { 0.0 };
    std::thread::sleep(Duration::from_secs_f64(ms.clamp(0.0, 4e9) / 1000.0));
    Ok(UndefinedValue())
});

native!(gc, cx, _args, {
    unsafe { jsapi::JS_GC(cx, jsapi::GCReason::API) };
    Ok(UndefinedValue())
});

native!(quit, cx, args, {
    let code = if args.argc_ == 0 { 0 } else { arg(cx, &args, 0)?.parse().unwrap_or(1) };
    std::process::exit(code)
});

// Promises' jobs and due timers: milliseconds to the next timer, or -1.
native!(run_jobs, cx, _args, {
    let e = Engine::current().ok_or("no engine")?;
    Ok(Int32Value(e.turn(cx).map_err(|_| String::new())?))
});

pub fn install(e: &Engine, cx: Cx) -> Res<()> {
    rooted!(in(cx) let n = unsafe { jsapi::JS_NewObject(cx, ptr::null()) });
    let ok = !n.is_null()
        && functions(cx, n.handle().into(), &[
            (c"write", Some(write_out)),
            (c"writeError", Some(write_err)),
            (c"readLine", Some(read_line)),
            (c"readFile", Some(read_file)),
            (c"readBytes", Some(read_bytes)),
            (c"writeFile", Some(write_file)),
            (c"load", Some(load)),
            (c"env", Some(env)),
            (c"now", Some(now)),
            (c"sleep", Some(sleep)),
            (c"gc", Some(gc)),
            (c"quit", Some(quit)),
            (c"runJobs", Some(run_jobs)),
        ]);
    done(ok)?;
    rooted!(in(cx) let mut f = UndefinedValue());
    e.eval(cx, include_str!("../js/host.js"), "host.js", f.handle_mut())?;
    rooted!(in(cx) let args = vec![ObjectValue(n.get())]);
    rooted!(in(cx) let mut timers = UndefinedValue());
    call(cx, ptr::null_mut(), f.handle(), &args, timers.handle_mut())?;
    e.timers.set(timers.get());
    Ok(())
}

pub fn set_args(e: &Engine, cx: Cx, list: &[String]) -> Res<()> {
    rooted!(in(cx) let a = unsafe { jsapi::NewArrayObject1(cx, 0) });
    if a.is_null() {
        return Err(JSERR_MEMORY);
    }
    for (i, s) in list.iter().enumerate() {
        rooted!(in(cx) let v = unsafe { StringValue(&*string(cx, s)) });
        done(unsafe { jsapi::JS_SetElement(cx, a.handle().into(), i as u32, v.handle().into()) })?;
    }
    rooted!(in(cx) let g = e.global());
    rooted!(in(cx) let v: Value = ObjectValue(a.get()));
    done(set(cx, g.handle().into(), "args", v.handle()))
}
