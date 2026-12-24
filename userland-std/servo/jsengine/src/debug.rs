//! The debugger's native half (js/debugger.js is the other): a global object
//! of its own for it, and what it says and asks passed to C code.

use std::ffi::{CStr, CString};
use std::ptr;

use mozjs::jsapi::{self, JSAutoRealm, Value};
use mozjs::jsval::{NullValue, ObjectValue, StringValue, UndefinedValue};
use mozjs::rooted;
use mozjs::rust::{RealmOptions, SIMPLE_GLOBAL_CLASS};
use os2::api::jsengine::*;
use os2::{HJS, PVOID, ULONG};

use crate::engine::*;
use crate::host::arg;
use crate::native;

/// Who the debugger talks to.
#[derive(Clone, Copy)]
pub struct Host {
    f: unsafe extern "C" fn(HJS, ULONG, os2::PCSZ, PVOID) -> os2::PCSZ,
    user: PVOID,
}

fn tell(what: u32, text: &str) -> Option<String> {
    let e = Engine::current()?;
    let host = e.debug_host.get()?;
    let text = CString::new(text.replace('\0', " ")).unwrap();
    let r = unsafe { (host.f)(e as *const Engine as HJS, what, text.as_ptr().cast(), host.user) };
    (!r.is_null()).then(|| unsafe { CStr::from_ptr(r.cast()) }.to_string_lossy().into_owned())
}

native!(say, cx, args, {
    tell(JSD_TEXT, &arg(cx, &args, 0)?);
    Ok(UndefinedValue())
});

native!(ask, cx, args, {
    Ok(match tell(JSD_ASK, &arg(cx, &args, 0)?) {
        Some(line) => unsafe { StringValue(&*string(cx, &line)) },
        None => NullValue(),
    })
});

native!(stop, _cx, _args, {
    if let Some(e) = Engine::current() {
        e.stop_now();
    }
    Ok(UndefinedValue())
});

/// Debug the engine's scripts from now on.
pub fn start(e: &Engine, cx: Cx, f: PFNJSDEBUG, user: PVOID) -> Res<()> {
    let Some(f) = f else { return Err(JSERR_TYPE) };
    if e.debug_host.get().is_some() {
        return Err(JSERR_BUSY);
    }
    let options = RealmOptions::default();
    rooted!(in(cx) let global = unsafe {
        jsapi::JS_NewGlobalObject(cx, &SIMPLE_GLOBAL_CLASS, ptr::null_mut(), jsapi::OnNewGlobalHookOption::FireOnNewGlobalHook, &*options)
    });
    if global.get().is_null() {
        return Err(JSERR_MEMORY);
    }
    e.debug_host.set(Some(Host { f, user }));
    rooted!(in(cx) let mut interrupt = UndefinedValue());
    let r = (|| {
        let _realm = JSAutoRealm::new(cx, global.get());
        rooted!(in(cx) let mut target = e.global());
        rooted!(in(cx) let native = unsafe { jsapi::JS_NewPlainObject(cx) });
        done(!native.get().is_null() && unsafe { jsapi::JS_DefineDebuggerObject(cx, global.handle().into()) && jsapi::JS_WrapObject(cx, target.handle_mut().into()) })?;
        done(functions(cx, native.handle().into(), &[(c"say", Some(say)), (c"ask", Some(ask)), (c"stop", Some(stop))]))?;
        rooted!(in(cx) let mut f = UndefinedValue());
        e.eval(cx, include_str!("../js/debugger.js"), "debugger.js", f.handle_mut())?;
        rooted!(in(cx) let args: Vec<Value> = vec![ObjectValue(native.get()), ObjectValue(target.get())]);
        call(cx, ptr::null_mut(), f.handle(), &args, interrupt.handle_mut())
    })();
    match r {
        Ok(()) => e.debug.set(interrupt.get()),
        Err(_) => e.debug_host.set(None),
    }
    r
}

/// JsBreak was called: stop where the script is. False: it ends.
pub fn interrupt(e: &Engine, cx: Cx) -> bool {
    if !e.debug.get().is_object() {
        return true;
    }
    rooted!(in(cx) let f = e.debug.get());
    let _realm = JSAutoRealm::new(cx, f.get().to_object());
    rooted!(in(cx) let mut v = UndefinedValue());
    if call(cx, ptr::null_mut(), f.handle(), &[], v.handle_mut()).is_err() {
        unsafe { jsapi::JS_ClearPendingException(cx) };
        return !e.stopping();
    }
    !(v.get().is_boolean() && !v.get().to_boolean())
}
