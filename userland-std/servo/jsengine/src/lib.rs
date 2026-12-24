//! JSENGINE.DLL: SpiderMonkey as a system DLL (docs/JAVASCRIPT.md).
//!
//! It has two interfaces. Every 64-bit program can use the small one of C
//! functions here (userland64/api/jsengine.api, <jsengine.h>), which does not
//! change with SpiderMonkey's versions. Rust programs built together with the
//! DLL (the web browser) use SpiderMonkey itself through `mozjs`, and share
//! Rust's std and the C library with it.

#![allow(non_snake_case, clippy::missing_safety_doc, clippy::not_unsafe_ptr_arg_deref)]

pub use mozjs;
use rs2libc as _;

mod codepage;
mod debug;
mod engine;
mod ffi;
mod host;

use std::ptr;

use engine::*;
use mozjs::jsapi::{self, Value};
use mozjs::jsval::{BooleanValue, DoubleValue, NullValue, ObjectValue, PrivateValue, StringValue, UndefinedValue};
use mozjs::rooted;
use os2::*;

/// The engine `h`, if it is the calling thread's.
fn engine(h: HJS) -> Res<&'static Engine> {
    match Engine::current() {
        _ if h.is_null() => Err(JSERR_HANDLE),
        Some(e) if ptr::eq(e, h.cast()) => Ok(e),
        _ => Err(JSERR_THREAD),
    }
}

fn api(h: HJS, f: impl FnOnce(&'static Engine, Cx) -> Res<()>) -> u32 {
    match engine(h) {
        Ok(e) => e.run(|cx| f(e, cx)),
        Err(rc) => rc,
    }
}

/// The same for functions that give a value: 0 if it failed.
fn make(h: HJS, f: impl FnOnce(&'static Engine, Cx) -> Res<Value>) -> JSVAL {
    let mut r = ptr::null_mut();
    api(h, |e, cx| {
        r = e.keep(f(e, cx)?);
        Ok(())
    });
    r
}

unsafe fn bytes<'a>(p: *const u8, n: usize) -> &'a [u8] {
    if p.is_null() || n == 0 { &[] } else { unsafe { std::slice::from_raw_parts(p, n) } }
}

/// Text from a caller: `n` bytes, or with n = -1 up to its NUL.
unsafe fn utf8(p: *const u8, n: usize) -> String {
    let b = if n == usize::MAX && !p.is_null() { unsafe { std::ffi::CStr::from_ptr(p.cast()) }.to_bytes() } else { unsafe { bytes(p, n) } };
    String::from_utf8_lossy(b).into_owned()
}

unsafe fn put<T>(p: *mut T, v: T) {
    if !p.is_null() {
        unsafe { p.write(v) };
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn JsCreate(flags: ULONG, phjs: PHJS) -> APIRET {
    if phjs.is_null() {
        return JSERR_HANDLE;
    }
    match std::panic::catch_unwind(|| Engine::create(flags)) {
        Ok(Ok(e)) => {
            unsafe { *phjs = e as HJS };
            0
        }
        Ok(Err(rc)) => rc,
        Err(_) => JSERR_MEMORY,
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn JsDestroy(h: HJS) -> APIRET {
    match engine(h) {
        Ok(e) => e.destroy(),
        Err(rc) => rc,
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn JsError(h: HJS) -> PCSZ {
    engine(h).map_or(c"not this thread's engine".as_ptr().cast(), |e| e.error())
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn JsSetArgs(h: HJS, argc: ULONG, argv: PPCSZ) -> APIRET {
    let list: Vec<String> = (0..argc as usize).map(|i| unsafe { utf8(*argv.add(i), usize::MAX) }).collect();
    api(h, |e, cx| host::set_args(e, cx, &list))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn JsEval(h: HJS, source: PCSZ, cb: ULONG_PTR, name: PCSZ, flags: ULONG, result: PJSVAL) -> APIRET {
    unsafe { put(result, ptr::null_mut()) };
    api(h, |e, cx| {
        let source = unsafe { utf8(source, cb) };
        let name = if name.is_null() { "script".to_string() } else { unsafe { utf8(name, usize::MAX) } };
        rooted!(in(cx) let mut v = UndefinedValue());
        if flags & JSE_MODULE != 0 {
            // (In the current directory, for what it imports.)
            e.run_module(cx, &full_path(&name, &host::cwd()), Some(&source), v.handle_mut())?;
        } else {
            e.eval(cx, &source, &name, v.handle_mut())?;
        }
        if !result.is_null() {
            unsafe { *result = e.keep(v.get()) };
        }
        Ok(())
    })
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn JsRunFile(h: HJS, file: PCSZ) -> APIRET {
    api(h, |e, cx| {
        let name = full_path(&unsafe { utf8(file, usize::MAX) }, &host::cwd());
        if let Err(err) = std::fs::metadata(codepage::path(&name)) {
            e.set_error(&format!("{name}: {err}"));
            return Err(JSERR_FILE);
        }
        e.set_main(&name);
        rooted!(in(cx) let mut v = UndefinedValue());
        e.run_module(cx, &name, None, v.handle_mut())
    })
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn JsRunJobs(h: HJS, next: PLONG) -> APIRET {
    api(h, |e, cx| {
        let n = e.turn(cx)?;
        unsafe { put(next, n) };
        Ok(())
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn JsRunLoop(h: HJS) -> APIRET {
    api(h, |e, cx| {
        loop {
            let n = e.turn(cx)?;
            if n < 0 {
                return Ok(());
            }
            // (In pieces, for JsInterrupt.)
            let until = std::time::Instant::now() + std::time::Duration::from_millis(n as u64);
            while let Some(left) = until.checked_duration_since(std::time::Instant::now()).filter(|d| !d.is_zero()) {
                if e.stopping() {
                    return Err(JSERR_EXCEPTION);
                }
                if e.breaking() {
                    if !e.debugged(cx) {
                        return Err(JSERR_EXCEPTION);
                    }
                    // (Timers may be others now.)
                    break;
                }
                std::thread::sleep(left.min(std::time::Duration::from_millis(50)));
            }
        }
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn JsInterrupt(h: HJS) -> APIRET {
    Engine::interrupt(h as usize)
}

#[unsafe(no_mangle)]
pub extern "C" fn JsDebug(h: HJS, pfn: PFNJSDEBUG, user: PVOID) -> APIRET {
    api(h, |e, cx| debug::start(e, cx, pfn, user))
}

#[unsafe(no_mangle)]
pub extern "C" fn JsBreak(h: HJS) -> APIRET {
    Engine::break_in(h as usize)
}

#[unsafe(no_mangle)]
pub extern "C" fn JsCollect(h: HJS) -> APIRET {
    api(h, |_, cx| {
        unsafe { jsapi::JS_GC(cx, jsapi::GCReason::API) };
        Ok(())
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn JsGlobal(h: HJS) -> JSVAL {
    make(h, |e, _| Ok(ObjectValue(e.global())))
}

#[unsafe(no_mangle)]
pub extern "C" fn JsNull(h: HJS) -> JSVAL {
    make(h, |_, _| Ok(NullValue()))
}

#[unsafe(no_mangle)]
pub extern "C" fn JsBool(h: HJS, value: BOOL) -> JSVAL {
    make(h, |_, _| Ok(BooleanValue(value != 0)))
}

#[unsafe(no_mangle)]
pub extern "C" fn JsNumber(h: HJS, value: DOUBLE) -> JSVAL {
    // (Any NaN but this one would be taken for another kind of value.)
    make(h, |_, _| Ok(DoubleValue(if value.is_nan() { f64::NAN } else { value })))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn JsString(h: HJS, text: PCSZ, cb: ULONG_PTR) -> JSVAL {
    make(h, |_, cx| {
        let s = string(cx, &unsafe { utf8(text, cb) });
        if s.is_null() { Err(JSERR_EXCEPTION) } else { Ok(unsafe { StringValue(&*s) }) }
    })
}

fn object(o: *mut jsapi::JSObject) -> Res<Value> {
    if o.is_null() { Err(JSERR_EXCEPTION) } else { Ok(ObjectValue(o)) }
}

#[unsafe(no_mangle)]
pub extern "C" fn JsObject(h: HJS) -> JSVAL {
    make(h, |_, cx| object(unsafe { jsapi::JS_NewPlainObject(cx) }))
}

#[unsafe(no_mangle)]
pub extern "C" fn JsArray(h: HJS) -> JSVAL {
    make(h, |_, cx| object(unsafe { jsapi::NewArrayObject1(cx, 0) }))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn JsBuffer(h: HJS, data: PCVOID, cb: ULONG_PTR) -> JSVAL {
    make(h, |_, cx| object(ffi::new_buffer(cx, unsafe { bytes(data.cast(), cb) }).map_err(|_| JSERR_EXCEPTION)?))
}

/// A function of C code's: its address and `user` are in its reserved slots.
unsafe extern "C" fn c_function(cx: Cx, argc: u32, vp: *mut Value) -> bool {
    let args = unsafe { jsapi::CallArgs::from_vp(vp, argc) };
    let Some(e) = Engine::current() else { return false };
    let slot = |i| unsafe { (*jsapi::GetFunctionNativeReserved(args.callee(), i)).to_private() };
    let f: PFNJS = unsafe { std::mem::transmute(slot(0)) };
    let Some(f) = f else { return false };
    let mut list: Vec<JSVAL> = (0..argc).map(|i| e.keep(args.get(i).get())).collect();
    let this = e.keep(args.thisv().get());
    e.thrown.set(false);
    let r = unsafe { f(e as *const Engine as HJS, this, argc, list.as_ptr(), slot(1).cast_mut().cast()) };
    list.push(this);
    let v = e.value(r).unwrap_or(UndefinedValue());
    args.rval().set(v);
    // (It may give one of its arguments back.)
    if !list.contains(&r) {
        let _ = e.release(r);
    }
    for v in list {
        let _ = e.release(v);
    }
    if e.thrown.replace(false) {
        rooted!(in(cx) let held = e.held.get());
        e.held.set(UndefinedValue());
        unsafe { jsapi::JS_SetPendingException(cx, held.handle().into(), jsapi::ExceptionStackBehavior::Capture) };
        return false;
    }
    true
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn JsFunction(h: HJS, name: PCSZ, pfn: PFNJS, user: PVOID) -> JSVAL {
    make(h, |_, cx| {
        let Some(pfn) = pfn else { return Err(JSERR_TYPE) };
        let f = unsafe { jsapi::NewFunctionWithReserved(cx, Some(c_function), 0, 0, name.cast()) };
        if f.is_null() {
            return Err(JSERR_EXCEPTION);
        }
        let o = unsafe { jsapi::JS_GetFunctionObject(f) };
        unsafe {
            jsapi::SetFunctionNativeReserved(o, 0, &PrivateValue(pfn as *const std::ffi::c_void));
            jsapi::SetFunctionNativeReserved(o, 1, &PrivateValue(user as *const std::ffi::c_void));
        }
        Ok(ObjectValue(o))
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn JsFree(h: HJS, value: JSVAL) -> APIRET {
    engine(h).and_then(|e| e.release(value)).err().unwrap_or(0)
}

#[unsafe(no_mangle)]
pub extern "C" fn JsTypeOf(h: HJS, value: JSVAL) -> ULONG {
    let Ok(v) = engine(h).and_then(|e| e.value(value)) else { return JST_UNDEFINED };
    match v {
        _ if v.is_null() => JST_NULL,
        _ if v.is_boolean() => JST_BOOLEAN,
        _ if v.is_number() => JST_NUMBER,
        _ if v.is_string() => JST_STRING,
        _ if v.is_bigint() => JST_BIGINT,
        _ if v.is_symbol() => JST_SYMBOL,
        _ if v.is_object() && unsafe { jsapi::IsCallable(v.to_object()) } => JST_FUNCTION,
        _ if v.is_object() => JST_OBJECT,
        _ => JST_UNDEFINED,
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn JsToBool(h: HJS, value: JSVAL) -> BOOL {
    let mut r = 0;
    api(h, |e, cx| {
        rooted!(in(cx) let v = e.value(value)?);
        r = unsafe { mozjs::rust::ToBoolean(v.handle()) } as BOOL;
        Ok(())
    });
    r
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn JsToNumber(h: HJS, value: JSVAL, result: PDOUBLE) -> APIRET {
    api(h, |e, cx| {
        rooted!(in(cx) let v = e.value(value)?);
        let n = unsafe { mozjs::rust::ToNumber(&mut cx2(cx), v.handle()) }.map_err(|_| JSERR_EXCEPTION)?;
        unsafe { put(result, n) };
        Ok(())
    })
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn JsToString(h: HJS, value: JSVAL, to: PSZ, cb: ULONG_PTR, needed: PULONG_PTR) -> APIRET {
    api(h, |e, cx| {
        rooted!(in(cx) let v = e.value(value)?);
        let s = text(cx, v.handle()).ok_or(JSERR_EXCEPTION)?;
        unsafe { put(needed, s.len() as _) };
        if !to.is_null() && cb > 0 {
            let n = s.floor_char_boundary(s.len().min(cb - 1));
            unsafe {
                ptr::copy_nonoverlapping(s.as_ptr(), to, n);
                *to.add(n) = 0;
            }
        }
        Ok(())
    })
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn JsToBytes(h: HJS, value: JSVAL, data: PVOID, cb: ULONG_PTR, needed: PULONG_PTR) -> APIRET {
    api(h, |e, _| {
        let v = e.value(value)?;
        let (p, n) = if v.is_object() { ffi::bytes_of(v.to_object()) } else { None }.ok_or(JSERR_TYPE)?;
        unsafe {
            put(needed, n as _);
            if !data.is_null() {
                ptr::copy_nonoverlapping(p, data.cast(), n.min(cb));
            }
        }
        Ok(())
    })
}

/// The object a value is.
fn target(e: &Engine, v: JSVAL) -> Res<*mut jsapi::JSObject> {
    let v = e.value(v)?;
    if v.is_object() { Ok(v.to_object()) } else { Err(JSERR_TYPE) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn JsGet(h: HJS, object: JSVAL, name: PCSZ, result: PJSVAL) -> APIRET {
    api(h, |e, cx| {
        rooted!(in(cx) let o = target(e, object)?);
        rooted!(in(cx) let mut v = UndefinedValue());
        done(unsafe { jsapi::JS_GetProperty(cx, o.handle().into(), name.cast(), v.handle_mut().into()) })?;
        unsafe { put(result, e.keep(v.get())) };
        Ok(())
    })
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn JsSet(h: HJS, object: JSVAL, name: PCSZ, value: JSVAL) -> APIRET {
    api(h, |e, cx| {
        rooted!(in(cx) let o = target(e, object)?);
        rooted!(in(cx) let v = e.value(value)?);
        done(unsafe { jsapi::JS_SetProperty(cx, o.handle().into(), name.cast(), v.handle().into()) })
    })
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn JsGetAt(h: HJS, object: JSVAL, index: ULONG, result: PJSVAL) -> APIRET {
    api(h, |e, cx| {
        rooted!(in(cx) let o = target(e, object)?);
        rooted!(in(cx) let mut v = UndefinedValue());
        done(unsafe { jsapi::JS_GetElement(cx, o.handle().into(), index, v.handle_mut().into()) })?;
        unsafe { put(result, e.keep(v.get())) };
        Ok(())
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn JsSetAt(h: HJS, object: JSVAL, index: ULONG, value: JSVAL) -> APIRET {
    api(h, |e, cx| {
        rooted!(in(cx) let o = target(e, object)?);
        rooted!(in(cx) let v = e.value(value)?);
        done(unsafe { jsapi::JS_SetElement(cx, o.handle().into(), index, v.handle().into()) })
    })
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn JsCall(h: HJS, function: JSVAL, this: JSVAL, argc: ULONG, argv: PCJSVAL, result: PJSVAL) -> APIRET {
    unsafe { put(result, ptr::null_mut()) };
    api(h, |e, cx| {
        rooted!(in(cx) let f = e.value(function)?);
        let this = if this.is_null() { ptr::null_mut() } else { target(e, this)? };
        // (The values stay in the engine's table, but could move there.)
        let mut list = Vec::with_capacity(argc as usize);
        for i in 0..argc as usize {
            list.push(e.value(unsafe { *argv.add(i) })?);
        }
        rooted!(in(cx) let list = list);
        rooted!(in(cx) let mut v = UndefinedValue());
        call(cx, this, f.handle(), &list, v.handle_mut())?;
        if !result.is_null() {
            unsafe { *result = e.keep(v.get()) };
        }
        Ok(())
    })
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn JsThrow(h: HJS, message: PCSZ) -> APIRET {
    api(h, |e, cx| {
        throw(cx, &unsafe { utf8(message, usize::MAX) });
        rooted!(in(cx) let mut v = UndefinedValue());
        unsafe {
            jsapi::JS_GetPendingException(cx, v.handle_mut().into());
            jsapi::JS_ClearPendingException(cx);
        }
        e.held.set(v.get());
        e.thrown.set(true);
        Ok(())
    })
}

