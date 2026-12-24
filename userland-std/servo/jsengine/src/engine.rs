//! One engine (an HJS): SpiderMonkey's runtime of a thread, a global object
//! for its scripts, what C code holds of it, modules and promises' jobs.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::ffi::{CString, c_void};
use std::ptr::{self, NonNull};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};

use mozjs::conversions::jsstr_to_string;
use mozjs::gc::{Handle, MutableHandle};
use mozjs::glue::{JS_GetModulePrivate, JS_GetPromiseResult, JS_GetScriptPrivate};
use mozjs::jsapi::{self, Heap, JSAutoRealm, JSObject, JSScript, JSTracer, HandleValue as RawHandleValue, Value};
use mozjs::jsval::{ObjectValue, StringValue, UndefinedValue};
use mozjs::rooted;
use mozjs::rust::{
    CompileOptionsWrapper, JSEngine, JSEngineHandle, RealmOptions, Runtime, SIMPLE_GLOBAL_CLASS, ToString,
    error_info_from_exception_stack, transform_str_to_source_text,
};
use os2::api::jsengine::*;
use rs2libc::signal::Registration;

pub type Cx = *mut mozjs::context::RawJSContext;
pub type Res<T> = Result<T, u32>;
type Raw<T> = jsapi::Handle<T>;

/// mozjs's own context type, where its functions want one.
pub fn cx2(cx: Cx) -> mozjs::context::JSContext {
    unsafe { mozjs::context::JSContext::from_ptr(NonNull::new(cx).unwrap()) }
}

pub struct Engine {
    rt: Cell<Option<Box<Runtime>>>,
    cx: Cx,
    global: Box<Heap<*mut JSObject>>,
    pub flags: u32,
    /// Calls of ours that run at the moment, one in another.
    depth: Cell<u32>,
    /// What C code has references to: JSVAL n is the n-1st.
    values: RefCell<Vec<Option<Box<Heap<Value>>>>>,
    free: RefCell<Vec<usize>>,
    error: RefCell<CString>,
    modules: RefCell<HashMap<String, Box<Heap<*mut JSObject>>>>,
    /// The main module, for import.meta.main.
    main: RefCell<String>,
    /// Promises that were rejected and have no one who looks at it.
    rejected: RefCell<Vec<Box<Heap<*mut JSObject>>>>,
    /// JsThrow was called in the function of C code that runs.
    pub thrown: Cell<bool>,
    /// What it threw.
    pub held: Box<Heap<Value>>,
    /// What a script's function threw that a DLL called: thrown when the
    /// DLL's function returns.
    pub late: Box<Heap<Value>>,
    pub has_late: Cell<bool>,
    /// host.js's function that runs the timers that are due.
    pub timers: Box<Heap<Value>>,
    stop: AtomicBool,
    /// JsDebug's function, and the debugger's own that stops a script.
    pub debug_host: Cell<Option<crate::debug::Host>>,
    pub debug: Box<Heap<Value>>,
    /// JsBreak was called.
    breaking: AtomicBool,
    pub callbacks: Cell<u32>,
}

thread_local! {
    static CURRENT: Cell<*const Engine> = const { Cell::new(ptr::null()) };
}

/// The engines there are, for JsInterrupt from other threads.
static ALL: Mutex<Vec<(usize, mozjs::rust::ThreadSafeJSContext)>> = Mutex::new(Vec::new());

/// SpiderMonkey is started once in a process, and stays.
fn spidermonkey() -> Option<JSEngineHandle> {
    static ENGINE: OnceLock<Option<JSEngineHandle>> = OnceLock::new();
    ENGINE
        .get_or_init(|| {
            let e = JSEngine::init().ok()?;
            let h = e.handle();
            std::mem::forget(e);
            Some(h)
        })
        .clone()
}

/// Bytes of stack the calling thread has, and the part of it still free.
fn stack() -> usize {
    unsafe {
        let (mut tib, mut pib) = (ptr::null_mut(), ptr::null_mut());
        os2::DosGetInfoBlocks(&mut tib, &mut pib);
        let t = &*tib;
        (t.tib_pstacklimit as usize).wrapping_sub(t.tib_pstack as usize)
    }
}

impl Engine {
    pub fn current() -> Option<&'static Engine> {
        unsafe { CURRENT.get().as_ref() }
    }

    pub fn create(flags: u32) -> Res<*const Engine> {
        if !CURRENT.get().is_null() {
            return Err(JSERR_BUSY);
        }
        let handle = spidermonkey().ok_or(JSERR_MEMORY)?;
        // (mozjs sets 1 MB; a thread of a C program may have less.)
        let room = stack().min(1 << 20).saturating_sub(64 << 10);
        if room < 128 << 10 {
            return Err(JSERR_MEMORY);
        }
        let mut reg = Registration::new();
        unsafe { reg.install() };
        let rt = Box::new(Runtime::new(handle));
        let cx = unsafe { rt.cx_no_gc().raw_cx_no_gc() };
        let safe = rt.thread_safe_js_context();
        let e = Box::leak(Box::new(Engine {
            rt: Cell::new(Some(rt)),
            cx,
            global: Box::default(),
            flags,
            depth: Cell::new(0),
            values: RefCell::default(),
            free: RefCell::default(),
            error: RefCell::default(),
            modules: RefCell::default(),
            main: RefCell::default(),
            rejected: RefCell::default(),
            thrown: Cell::new(false),
            held: Heap::boxed(UndefinedValue()),
            late: Heap::boxed(UndefinedValue()),
            has_late: Cell::new(false),
            timers: Heap::boxed(UndefinedValue()),
            stop: AtomicBool::new(false),
            debug_host: Cell::new(None),
            debug: Heap::boxed(UndefinedValue()),
            breaking: AtomicBool::new(false),
            callbacks: Cell::new(0),
        }));
        let data = e as *const Engine as *mut c_void;
        unsafe {
            jsapi::JS_SetNativeStackQuota(cx, room, room - (16 << 10), room - (32 << 10));
            jsapi::JS_AddExtraGCRootsTracer(cx, Some(trace), data);
            jsapi::JS_AddInterruptCallback(cx, Some(interrupted));
            jsapi::SetPromiseRejectionTrackerCallback(cx, Some(rejection), data);
            let jrt = jsapi::JS_GetRuntime(cx);
            jsapi::SetModuleLoadHook(jrt, Some(load_hook));
            jsapi::SetModuleMetadataHook(jrt, Some(meta_hook));
            mozjs::rust::wrappers2::SetJobQueue(&mut cx2(cx), mozjs::glue::CreateJobQueue(&JOBS).cast());
            let options = RealmOptions::default();
            let global =
                jsapi::JS_NewGlobalObject(cx, &SIMPLE_GLOBAL_CLASS, ptr::null_mut(), jsapi::OnNewGlobalHookOption::FireOnNewGlobalHook, &*options);
            e.global.set(global);
        }
        let e: &'static Engine = e;
        CURRENT.set(e);
        let mut rc = if e.global.get().is_null() { JSERR_MEMORY } else { 0 };
        if rc == 0 && flags & JSF_HOST != 0 {
            rc = e.run(|cx| crate::host::install(e, cx));
        }
        unsafe { reg.remove() };
        if rc != 0 {
            eprintln!("JSENGINE: {}", e.error.borrow().to_string_lossy());
            e.destroy();
            return Err(rc);
        }
        ALL.lock().unwrap().push((e as *const Engine as usize, safe));
        Ok(e)
    }

    pub fn destroy(&'static self) -> u32 {
        if self.depth.get() != 0 {
            return JSERR_BUSY;
        }
        let me = self as *const Engine;
        ALL.lock().unwrap().retain(|(e, _)| *e != me as usize);
        crate::ffi::forget(self);
        // What refers to objects goes before they do.
        self.values.borrow_mut().clear();
        self.modules.borrow_mut().clear();
        self.rejected.borrow_mut().clear();
        self.held.set(UndefinedValue());
        self.late.set(UndefinedValue());
        self.timers.set(UndefinedValue());
        self.debug.set(UndefinedValue());
        self.global.set(ptr::null_mut());
        let mut reg = Registration::new();
        unsafe { reg.install() };
        drop(self.rt.take());
        unsafe { reg.remove() };
        CURRENT.set(ptr::null());
        drop(unsafe { Box::from_raw(me as *mut Engine) });
        0
    }

    /// Ask the engine `h` to stop the script it runs, from any thread.
    pub fn interrupt(h: usize) -> u32 {
        let all = ALL.lock().unwrap();
        let Some((_, cx)) = all.iter().find(|(e, _)| *e == h) else { return JSERR_HANDLE };
        unsafe { &*(h as *const Engine) }.stop.store(true, Ordering::SeqCst);
        cx.request_interrupt_callback();
        0
    }

    /// Ask the engine `h` to stop in the debugger, from any thread.
    pub fn break_in(h: usize) -> u32 {
        let all = ALL.lock().unwrap();
        let Some((_, cx)) = all.iter().find(|(e, _)| *e == h) else { return JSERR_HANDLE };
        unsafe { &*(h as *const Engine) }.breaking.store(true, Ordering::SeqCst);
        cx.request_interrupt_callback();
        0
    }

    pub fn breaking(&self) -> bool {
        self.breaking.load(Ordering::SeqCst)
    }

    /// JsBreak was called since the last time: the debugger's turn. False:
    /// the script is to end.
    pub fn debugged(&self, cx: Cx) -> bool {
        !self.breaking.swap(false, Ordering::SeqCst) || crate::debug::interrupt(self, cx)
    }

    /// End everything that runs, from the script's own thread.
    pub fn stop_now(&self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some((_, cx)) = ALL.lock().unwrap().iter().find(|(e, _)| *e == self as *const Engine as usize) {
            cx.request_interrupt_callback();
        }
    }

    /// JsInterrupt was called: everything ends that runs.
    pub fn stopping(&self) -> bool {
        self.stop.load(Ordering::SeqCst)
    }

    /// Run `f` in the engine: its global object's realm, faults of
    /// WebAssembly code caught, what it throws kept for JsError.
    pub fn run(&self, f: impl FnOnce(Cx) -> Res<()>) -> u32 {
        if self.depth.get() == 0 {
            self.stop.store(false, Ordering::SeqCst);
        }
        self.depth.set(self.depth.get() + 1);
        let mut reg = Registration::new();
        unsafe { reg.install() };
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _realm = JSAutoRealm::new(self.cx, self.global.get());
            match f(self.cx) {
                Err(JSERR_EXCEPTION) => {
                    let (rc, text) = self.take_exception();
                    self.set_error(&text);
                    rc
                }
                Err(rc) => rc,
                Ok(()) => 0,
            }
        }));
        unsafe { reg.remove() };
        self.depth.set(self.depth.get() - 1);
        r.unwrap_or_else(|_| {
            self.set_error("JSENGINE failed");
            JSERR_MEMORY
        })
    }

    pub fn set_error(&self, text: &str) {
        *self.error.borrow_mut() = CString::new(text.replace('\0', " ")).unwrap();
    }

    pub fn error(&self) -> *const u8 {
        self.error.borrow().as_ptr().cast()
    }

    pub fn global(&self) -> *mut JSObject {
        self.global.get()
    }

    /// The pending exception as text: "file:line:column: RangeError: ...",
    /// and from where it was called.
    fn take_exception(&self) -> (u32, String) {
        let cx = self.cx;
        // (A module that is stopped ends with an exception, undefined.)
        if self.stopping() || !unsafe { jsapi::JS_IsExceptionPending(cx) } {
            unsafe { jsapi::JS_ClearPendingException(cx) };
            return (JSERR_STOPPED, "stopped".into());
        }
        rooted!(in(cx) let mut v = UndefinedValue());
        let mut c = cx2(cx);
        let Some(e) = error_info_from_exception_stack(&mut c, v.handle_mut()) else {
            unsafe { jsapi::JS_ClearPendingException(cx) };
            return (JSERR_EXCEPTION, "an error without a description".into());
        };
        let what = if v.get().is_object() { text(cx, v.handle()) } else { None };
        unsafe { jsapi::JS_ClearPendingException(cx) };
        let mut s = String::new();
        if !e.filename.is_empty() {
            s = format!("{}:{}:{}: ", e.filename, e.line, e.col);
        }
        s += &what.unwrap_or(e.message);
        if v.get().is_object() {
            rooted!(in(cx) let o = v.get().to_object());
            rooted!(in(cx) let mut stack = UndefinedValue());
            let ok = unsafe { jsapi::JS_GetProperty(cx, o.handle().into(), c"stack".as_ptr(), stack.handle_mut().into()) };
            if ok && stack.get().is_string() {
                let t = text(cx, stack.handle()).unwrap_or_default();
                // (A single frame says no more than the place above.)
                if t.lines().count() > 1 {
                    t.lines().take(20).for_each(|l| s += &format!("\n    {l}"));
                }
            }
            unsafe { jsapi::JS_ClearPendingException(cx) };
        }
        (JSERR_EXCEPTION, s)
    }

    // ---- Values ----

    pub fn keep(&self, v: Value) -> JSVAL {
        let h = Heap::boxed(v);
        let mut values = self.values.borrow_mut();
        let i = match self.free.borrow_mut().pop() {
            Some(i) => {
                values[i] = Some(h);
                i
            }
            None => {
                values.push(Some(h));
                values.len() - 1
            }
        };
        (i + 1) as JSVAL
    }

    pub fn value(&self, v: JSVAL) -> Res<Value> {
        if v.is_null() {
            return Ok(UndefinedValue());
        }
        self.values.borrow().get(v as usize - 1).and_then(|h| h.as_ref()).map(|h| h.get()).ok_or(JSERR_HANDLE)
    }

    pub fn release(&self, v: JSVAL) -> Res<()> {
        if v.is_null() {
            return Ok(());
        }
        let i = v as usize - 1;
        if self.values.borrow_mut().get_mut(i).and_then(|h| h.take()).is_none() {
            return Err(JSERR_HANDLE);
        }
        self.free.borrow_mut().push(i);
        Ok(())
    }

    // ---- Scripts and modules ----

    pub fn eval(&self, cx: Cx, source: &str, name: &str, value: MutableHandle<Value>) -> Res<()> {
        // SpiderMonkey does not skip a byte order mark here.
        let source = source.strip_prefix('\u{feff}').unwrap_or(source);
        let mut c = cx2(cx);
        let options = CompileOptionsWrapper::new(&c, CString::new(name).unwrap_or_default(), 1);
        let mut text = transform_str_to_source_text(source);
        done(unsafe { mozjs::rust::wrappers2::Evaluate2(&mut c, options.ptr, &mut text, value) })
    }

    /// Compile a module, or find it compiled: null with an exception.
    fn module(&self, cx: Cx, name: &str, source: Option<&str>, json: bool) -> *mut JSObject {
        let builtin = builtin(name);
        let key = if builtin.is_some() { name.to_string() } else { format!("{}{}", name.to_uppercase(), if json { "|json" } else { "" }) };
        if source.is_none()
            && let Some(m) = self.modules.borrow().get(&key)
        {
            return m.get();
        }
        let read;
        let source = match (source, builtin) {
            (Some(s), _) | (None, Some(s)) => s,
            _ => match std::fs::read(crate::codepage::path(name)) {
                Ok(b) => {
                    read = String::from_utf8_lossy(&b).into_owned();
                    &read
                }
                Err(e) => {
                    throw(cx, &format!("{name}: {e}"));
                    return ptr::null_mut();
                }
            },
        };
        let source = source.strip_prefix('\u{feff}').unwrap_or(source);
        let options = CompileOptionsWrapper::new(&cx2(cx), CString::new(name).unwrap_or_default(), 1);
        let mut text = transform_str_to_source_text(source);
        rooted!(in(cx) let m = unsafe {
            if json { jsapi::CompileJsonModule1(cx, options.ptr.cast(), &mut text) } else { jsapi::CompileModule1(cx, options.ptr.cast(), &mut text) }
        });
        if !m.is_null() {
            rooted!(in(cx) let s = string(cx, name));
            // (JSON is a module without a script, which has no place for it.)
            if !json {
                unsafe { jsapi::SetModulePrivate(m.get(), &StringValue(&*s.get())) };
            }
            self.modules.borrow_mut().insert(key, Heap::boxed(m.get()));
        }
        m.get()
    }

    /// Load what a module imports, and link it.
    fn link(&self, cx: Cx, module: Raw<*mut JSObject>) -> bool {
        rooted!(in(cx) let host = ObjectValue(module.get()));
        // (The hook finds every module at once, so this is finished when it
        // returns; a module that is missing is the pending exception.)
        unsafe { jsapi::LoadRequestedModules(cx, module, host.handle().into(), Some(loaded), Some(not_loaded)) && !jsapi::JS_IsExceptionPending(cx) }
    }

    /// Run a module; what it throws at once is the caller's.
    pub fn run_module(&self, cx: Cx, name: &str, source: Option<&str>, namespace: MutableHandle<Value>) -> Res<()> {
        let mut namespace = namespace;
        rooted!(in(cx) let m = self.module(cx, name, source, false));
        if m.is_null() || !self.link(cx, m.handle().into()) {
            return Err(JSERR_EXCEPTION);
        }
        rooted!(in(cx) let mut v = UndefinedValue());
        done(unsafe { jsapi::ModuleEvaluate(cx, m.handle().into(), v.handle_mut().into()) })?;
        self.jobs(cx)?;
        if v.get().is_object() {
            rooted!(in(cx) let p = v.get().to_object());
            if unsafe { jsapi::IsPromiseObject(p.handle().into()) && jsapi::GetPromiseState(p.handle().into()) == jsapi::PromiseState::Rejected } {
                self.rejected.borrow_mut().retain(|r| r.get() != p.get());
                return self.throw_rejection(cx, p.handle());
            }
        }
        let ns = unsafe { jsapi::GetModuleNamespace(cx, m.handle().into()) };
        if ns.is_null() {
            return Err(JSERR_EXCEPTION);
        }
        namespace.set(ObjectValue(ns));
        Ok(())
    }

    pub fn set_main(&self, name: &str) {
        *self.main.borrow_mut() = name.to_string();
    }

    fn throw_rejection(&self, cx: Cx, p: Handle<*mut JSObject>) -> Res<()> {
        rooted!(in(cx) let mut reason = UndefinedValue());
        unsafe {
            JS_GetPromiseResult(p.into(), reason.handle_mut().into());
            jsapi::JS_SetPendingException(cx, reason.handle().into(), jsapi::ExceptionStackBehavior::Capture);
        }
        Err(JSERR_EXCEPTION)
    }

    // ---- Promises ----

    /// Run the jobs of promises until there are none. Whether there were any.
    pub fn jobs(&self, cx: Cx) -> Res<bool> {
        use mozjs::rust::wrappers2::{DequeueNextRegularMicroTask, HasRegularMicroTasks, RunJSMicroTask};
        let mut c = cx2(cx);
        let mut any = false;
        while unsafe { HasRegularMicroTasks(&mut c) } {
            rooted!(in(cx) let job = unsafe { DequeueNextRegularMicroTask(&mut c) });
            rooted!(in(cx) let job = unsafe { jsapi::ToMaybeWrappedJSMicroTask(&job.get()) });
            any = true;
            done(unsafe { RunJSMicroTask(&mut c, job.handle()) })?;
        }
        Ok(any)
    }

    /// Throw what a promise was rejected with that nobody looks after.
    pub fn check_rejected(&self, cx: Cx) -> Res<()> {
        let list = std::mem::take(&mut *self.rejected.borrow_mut());
        rooted!(in(cx) let p = match list.first() {
            Some(p) => p.get(),
            None => return Ok(()),
        });
        drop(list);
        self.throw_rejection(cx, p.handle())
    }

    /// Jobs, then the timers that are due; milliseconds to the next one, or
    /// -1.
    pub fn turn(&self, cx: Cx) -> Res<i32> {
        self.jobs(cx)?;
        self.check_rejected(cx)?;
        if self.timers.get().is_undefined() {
            return Ok(-1);
        }
        rooted!(in(cx) let f = self.timers.get());
        rooted!(in(cx) let mut v = UndefinedValue());
        call(cx, ptr::null_mut(), f.handle(), &[], v.handle_mut())?;
        let any = self.jobs(cx)?;
        self.check_rejected(cx)?;
        if any {
            // (They may have set timers that `v` does not know.)
            return Ok(0);
        }
        let next = v.get();
        Ok(if next.is_number() { next.to_number() as i32 } else { -1 })
    }
}

unsafe extern "C" fn trace(trc: *mut JSTracer, data: *mut c_void) {
    unsafe {
        use mozjs::gc::Traceable;
        let e = &*(data as *const Engine);
        e.global.trace(trc);
        e.held.trace(trc);
        e.late.trace(trc);
        e.timers.trace(trc);
        e.debug.trace(trc);
        (*e.values.as_ptr()).iter().flatten().for_each(|v| v.trace(trc));
        (*e.modules.as_ptr()).values().for_each(|v| v.trace(trc));
        (*e.rejected.as_ptr()).iter().for_each(|v| v.trace(trc));
        crate::ffi::trace(e, trc);
    }
}

unsafe extern "C" fn interrupted(cx: Cx) -> bool {
    Engine::current().is_none_or(|e| !e.stopping() && e.debugged(cx) && !e.stopping())
}

unsafe extern "C" fn rejection(_cx: Cx, _muted: bool, p: Raw<*mut JSObject>, state: jsapi::PromiseRejectionHandlingState, data: *mut c_void) {
    let e = unsafe { &*(data as *const Engine) };
    if state == jsapi::PromiseRejectionHandlingState::Unhandled {
        e.rejected.borrow_mut().push(Heap::boxed(p.get()));
    } else {
        e.rejected.borrow_mut().retain(|r| r.get() != p.get());
    }
}

// ---- The module hooks ----

/// The modules that are in the DLL.
fn builtin(name: &str) -> Option<&'static str> {
    Some(match name {
        "ffi" => include_str!("../js/ffi.js"),
        "os2" => include_str!("../js/os2.js"),
        "os2-macros" => include_str!("../js/os2-macros.js"),
        _ => return None,
    })
}

/// The file a module means by `spec`: relative to the module itself.
fn resolve(e: &Engine, spec: &str, from: &str) -> Result<String, String> {
    if builtin(spec).is_some() {
        return if e.flags & JSF_DLLS != 0 { Ok(spec.into()) } else { Err(format!("import of \"{spec}\": this program does not let scripts call DLLs")) };
    }
    if e.flags & JSF_HOST == 0 {
        return Err(format!("import of \"{spec}\": this program does not let scripts read files"));
    }
    Ok(full_path(spec, from))
}

/// `spec` from the directory of the file `from`, without . and ..
pub fn full_path(spec: &str, from: &str) -> String {
    let spec = spec.strip_prefix("file:///").unwrap_or(spec).replace('/', "\\");
    let drive = |s: &str| s.as_bytes().get(1) == Some(&b':');
    let from = from.replace('/', "\\");
    let path = if drive(&spec) || spec.starts_with("\\\\") {
        spec
    } else if spec.starts_with('\\') {
        if drive(&from) { format!("{}{spec}", &from[..2]) } else { spec }
    } else {
        format!("{}{spec}", &from[..from.rfind('\\').map_or(0, |i| i + 1)])
    };
    let mut out: Vec<&str> = Vec::new();
    for part in path.split('\\') {
        match part {
            "." => {}
            ".." if out.len() > 1 => drop(out.pop()),
            _ => out.push(part),
        }
    }
    out.join("\\")
}

/// Find and compile the module that `request` in `referrer` names.
fn request(e: &Engine, cx: Cx, referrer: Raw<*mut JSScript>, request: Raw<*mut JSObject>) -> *mut JSObject {
    rooted!(in(cx) let mut from = UndefinedValue());
    if !referrer.get().is_null() {
        unsafe { JS_GetScriptPrivate(referrer.get(), from.handle_mut().into()) };
    }
    let from = if from.get().is_string() { text(cx, from.handle()).unwrap_or_default() } else { crate::host::cwd() };
    let spec = unsafe { jsapi::GetModuleRequestSpecifier(cx, request) };
    let spec = NonNull::new(spec).map(|s| unsafe { jsstr_to_string(&mut cx2(cx), s) }).unwrap_or_default();
    // (What the built-in modules import is theirs.)
    let path = if builtin(&from).is_some() && builtin(&spec).is_some() { Ok(spec) } else { resolve(e, &spec, &from) };
    match path {
        Ok(path) => {
            let json = unsafe { jsapi::GetModuleRequestType(cx, request) } == jsapi::ModuleType::JSON;
            e.module(cx, &path, None, json)
        }
        Err(text) => {
            throw(cx, &text);
            ptr::null_mut()
        }
    }
}

unsafe extern "C" fn load_hook(
    cx: Cx,
    referrer: Raw<*mut JSScript>,
    req: Raw<*mut JSObject>,
    _host: RawHandleValue,
    payload: RawHandleValue,
    _line: u32,
    _column: jsapi::ColumnNumberOneOrigin,
) -> bool {
    let Some(e) = Engine::current() else { return false };
    unsafe {
        rooted!(in(cx) let state = if payload.get().is_object() { payload.get().to_object() } else { ptr::null_mut() });
        let dynamic = !state.is_null() && jsapi::IsPromiseObject(state.handle().into());
        rooted!(in(cx) let m = request(e, cx, referrer, req));
        if !dynamic {
            return !m.is_null() && jsapi::FinishLoadingImportedModule(cx, referrer, req, payload, m.handle().into(), false);
        }
        // import(): what goes wrong rejects its promise.
        if m.is_null() || !e.link(cx, m.handle().into()) {
            return jsapi::FinishLoadingImportedModuleFailedWithPendingException(cx, payload);
        }
        rooted!(in(cx) let none = ptr::null_mut::<JSScript>());
        jsapi::FinishLoadingImportedModule(cx, none.handle().into(), req, payload, m.handle().into(), false)
    }
}

unsafe extern "C" fn loaded(cx: Cx, host: RawHandleValue) -> bool {
    rooted!(in(cx) let m = host.get().to_object());
    unsafe { jsapi::ModuleLink(cx, m.handle().into()) }
}

unsafe extern "C" fn not_loaded(cx: Cx, _host: RawHandleValue, error: RawHandleValue) -> bool {
    unsafe { jsapi::JS_SetPendingException(cx, error, jsapi::ExceptionStackBehavior::Capture) };
    true
}

/// import.meta: url, filename, dirname, main; for ffi.js, the functions it
/// is made of.
unsafe extern "C" fn meta_hook(cx: Cx, module: Raw<*mut JSObject>, meta: Raw<*mut JSObject>) -> bool {
    let Some(e) = Engine::current() else { return false };
    rooted!(in(cx) let mut v = UndefinedValue());
    unsafe { JS_GetModulePrivate(module.get(), v.handle_mut().into()) };
    let name = text(cx, v.handle()).unwrap_or_default();
    if name == "ffi" {
        rooted!(in(cx) let o = crate::ffi::natives(cx));
        v.set(if o.is_null() { return false } else { ObjectValue(o.get()) });
        return set(cx, meta, "native", v.handle());
    }
    let dir = &name[..name.rfind('\\').unwrap_or(0)];
    for (key, value) in [("url", format!("file:///{}", name.replace('\\', "/"))), ("filename", name.clone()), ("dirname", dir.to_string())] {
        v.set(unsafe { StringValue(&*string(cx, &value)) });
        if !set(cx, meta, key, v.handle()) {
            return false;
        }
    }
    v.set(mozjs::jsval::BooleanValue(*e.main.borrow() == name));
    set(cx, meta, "main", v.handle())
}

// ---- The job queue's hooks (jobs() above empties it) ----

static JOBS: mozjs::glue::JobQueueTraps = mozjs::glue::JobQueueTraps {
    getHostDefinedData: Some(host_data),
    getHostDefinedGlobal: Some(host_global),
    runJobs: Some(run_jobs),
    traceNonGCThingMicroTask: Some(no_jobs_of_ours),
};

unsafe extern "C" fn host_data(_cx: Cx, global: jsapi::MutableHandleObject, data: jsapi::MutableHandleObject) -> bool {
    global.set(ptr::null_mut());
    data.set(ptr::null_mut());
    true
}

unsafe extern "C" fn host_global(_cx: Cx, data: jsapi::MutableHandleObject) -> bool {
    data.set(ptr::null_mut());
    true
}

unsafe extern "C" fn no_jobs_of_ours(_trc: *mut JSTracer, _value: *mut Value) {}

unsafe extern "C" fn run_jobs(cx: Cx) {
    if let Some(e) = Engine::current() {
        let _ = e.jobs(cx);
    }
}

// ---- Helpers ----

/// false from SpiderMonkey: an exception is pending.
pub fn done(ok: bool) -> Res<()> {
    if ok { Ok(()) } else { Err(JSERR_EXCEPTION) }
}

/// A value as JavaScript's String() gives it; None if that threw.
pub fn text(cx: Cx, v: Handle<Value>) -> Option<String> {
    if v.get().is_symbol() {
        return Some("Symbol()".into());
    }
    let mut c = cx2(cx);
    let s = NonNull::new(unsafe { ToString(&mut c, v) })?;
    Some(unsafe { jsstr_to_string(&mut c, s) })
}

pub fn string(cx: Cx, s: &str) -> *mut mozjs::jsapi::JSString {
    let w: Vec<u16> = s.encode_utf16().collect();
    unsafe { jsapi::JS_NewUCStringCopyN(cx, w.as_ptr(), w.len()) }
}

pub fn throw(cx: Cx, message: &str) -> bool {
    let message = CString::new(message.replace('\0', " ")).unwrap();
    unsafe { jsapi::JS_ReportErrorUTF8(cx, c"%s".as_ptr(), message.as_ptr()) };
    false
}

pub fn set(cx: Cx, o: Raw<*mut JSObject>, name: &str, v: Handle<Value>) -> bool {
    let name = CString::new(name).unwrap_or_default();
    unsafe { jsapi::JS_SetProperty(cx, o, name.as_ptr(), v.into()) }
}

/// Call a function; `args` are rooted by the caller.
pub fn call(cx: Cx, this: *mut JSObject, f: Handle<Value>, args: &[Value], rval: MutableHandle<Value>) -> Res<()> {
    rooted!(in(cx) let this = this);
    let args = jsapi::HandleValueArray { length_: args.len(), elements_: args.as_ptr() };
    done(unsafe { jsapi::JS_CallFunctionValue(cx, this.handle().into(), f.into(), &args, rval.into()) })
}

/// Native functions for scripts: `name(cx, args) -> Result<Value, ...>`.
#[macro_export]
macro_rules! native {
    ($name:ident, $cx:ident, $args:ident, $body:block) => {
        pub unsafe extern "C" fn $name(cx: $crate::engine::Cx, argc: u32, vp: *mut mozjs::jsapi::Value) -> bool {
            let $cx = cx;
            let $args = unsafe { mozjs::jsapi::CallArgs::from_vp(vp, argc) };
            let f = || -> Result<mozjs::jsapi::Value, String> { $body };
            match f() {
                Ok(v) => {
                    $args.rval().set(v);
                    true
                }
                Err(text) => {
                    if !text.is_empty() {
                        $crate::engine::throw(cx, &text);
                    }
                    false
                }
            }
        }
    };
}

/// An object with native functions, or add them to one.
pub fn functions(cx: Cx, o: Raw<*mut JSObject>, list: &[(&std::ffi::CStr, jsapi::JSNative)]) -> bool {
    list.iter().all(|(name, f)| !unsafe { jsapi::JS_DefineFunction(cx, o, name.as_ptr(), *f, 0, 0) }.is_null())
}

