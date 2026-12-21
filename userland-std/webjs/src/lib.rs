//! webjs: JavaScript for WebRS2: Boa runs a page's scripts against a DOM
//! over webcore's document, while the page loads and afterwards.
//!
//! The DOM the scripts see is written in JavaScript (`prelude.js`) over
//! native functions on node ids (`__dom_*` here). A [`Runtime`] belongs to
//! one page and one thread (Boa's context cannot move between threads):
//! [`Runtime::start`] runs the scripts in document order (inline and
//! `src`, not modules), and scripts they insert, then DOMContentLoaded and
//! load. After that the host drives it: events ([`Runtime::dispatch`]:
//! click, input, change, submit, keys, focus...), timers
//! ([`Runtime::next_timer`], [`Runtime::run_timers`]) and the answers to
//! XMLHttpRequest and fetch(), which other threads fetch over webcore's
//! HTTP and hand back through the host ([`Runtime::xhr_done`]). What the
//! scripts change is the runtime's document; the host takes copies of it
//! ([`Runtime::snapshot`]) when [`Runtime::take_dirty`] says it changed.
//!
//! [`run`] is the one-shot form (WEBTEXT, tests): scripts, load events,
//! then timers in the order they would fire and requests as they finish,
//! until nothing is left (or limits are reached).
//!
//! Limits keep a script from hanging the page: a loop iteration and a
//! recursion limit, and 2 MB of script per page.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, Instant};

use boa_engine::object::builtins::JsArray;
use boa_engine::property::Attribute;
use boa_engine::{js_string, Context, JsArgs, JsResult, JsValue, NativeFunction, Source};
use html5ever::{ns, LocalName, QualName};
use webcore::dom::{Dom, Element, NodeData, NodeId};
use webcore::Url;

pub struct Outcome {
    /// console.log output and errors.
    pub log: Vec<String>,
    pub scripts: usize,
    pub errors: usize,
}

/// A value passed between a page's scripts and the program the page is in.
#[derive(Debug, Clone, PartialEq)]
pub enum HostValue {
    Undefined,
    Null,
    Bool(bool),
    Num(f64),
    Str(String),
    /// A page object the host holds (`__ie_invoke`'s numbers) and its kind
    /// ("document", "window", "element:INPUT", "collection"...).
    Obj(u32, String),
    /// An object of the host's (0: window.external).
    Host(u32),
}

/// The host asks something of the page's objects: a member of object
/// `handle` (0 the document, 1 the window); kind 0 calls it, 1 reads it, 2
/// sets it, 3 reads it or calls it with no arguments.
#[derive(Debug, Clone)]
pub struct Invoke {
    pub handle: u32,
    pub kind: u8,
    pub name: String,
    pub args: Vec<HostValue>,
}

/// Answers the host's requests while a script waits for the host.
pub type Serve<'s> = &'s mut dyn FnMut(&Invoke) -> Result<HostValue, String>;

/// How a script uses a member of `window.external`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ExtKind {
    Call,
    Get,
    Put,
}

/// What a script asks of the program its browser is in, waiting for the
/// answer (WebRS2 as the page of a Win32 WebBrowser control).
#[derive(Debug, Clone, PartialEq)]
pub enum HostCall {
    Alert(String),
    Confirm(String),
    /// The question and the answer offered.
    Prompt(String, String),
    /// A member of a host object (0 is `window.external`): kind, object,
    /// name ("" for the object itself), arguments.
    External(ExtKind, u32, String, Vec<HostValue>),
}

/// The host's answer, or the message of the error the script gets. While
/// it waits, the host may ask things of the page (the second argument
/// answers them).
pub type Host = Arc<dyn Fn(HostCall, Serve) -> Result<HostValue, String> + Send + Sync>;

static ALWAYS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Every page gets a runtime, scripts or not (its host reaches the DOM
/// through it).
pub fn always_run() {
    ALWAYS.store(true, std::sync::atomic::Ordering::Relaxed);
}

static HOST: std::sync::OnceLock<Host> = std::sync::OnceLock::new();

/// Make dialogs and `window.external` go to the host (for every page from
/// now on).
pub fn set_host(h: Host) {
    let _ = HOST.set(h);
}

fn host_call(c: HostCall, ctx: &mut Context) -> Option<Result<HostValue, String>> {
    let h = HOST.get()?;
    Some(h(c, &mut |i: &Invoke| invoke_js(ctx, i)))
}

/// Run a host's request: `__ie_invoke` in the prelude.
fn invoke_js(ctx: &mut Context, i: &Invoke) -> Result<HostValue, String> {
    let f = ctx.global_object().get(js_string!("__ie_invoke"), ctx).map_err(|e| e.to_string())?;
    let f = f.as_callable().ok_or_else(|| String::from("no page objects"))?.clone();
    let args: Vec<JsValue> = i.args.iter().cloned().map(|v| from_host(v, ctx)).collect();
    let list = JsArray::from_iter(args, ctx);
    let r = f.call(&JsValue::undefined(), &[JsValue::from(i.handle), JsValue::from(i.kind as i32), js_string!(i.name.as_str()).into(), list.into()], ctx);
    match r {
        Ok(v) => Ok(to_host(&v, ctx)),
        Err(e) => Err(e.to_string()),
    }
}

fn to_host(v: &JsValue, ctx: &mut Context) -> HostValue {
    if let Some(o) = v.as_object() {
        if let Ok(n) = o.get(js_string!("__obj"), ctx) {
            if let Some(n) = n.as_number() {
                let kind = o.get(js_string!("kind"), ctx).ok().map(|k| k.to_string(ctx).map(|s| s.to_std_string_escaped()).unwrap_or_default()).unwrap_or_default();
                return HostValue::Obj(n as u32, kind);
            }
        }
        if let Ok(n) = o.get(js_string!("__host"), ctx) {
            if let Some(n) = n.as_number() {
                return HostValue::Host(n as u32);
            }
        }
    }
    if v.is_undefined() {
        HostValue::Undefined
    } else if v.is_null() {
        HostValue::Null
    } else if let Some(b) = v.as_boolean() {
        HostValue::Bool(b)
    } else if let Some(n) = v.as_number() {
        HostValue::Num(n)
    } else if v.is_object() && v.as_callable().is_some() {
        HostValue::Undefined
    } else {
        HostValue::Str(v.to_string(ctx).map(|s| s.to_std_string_escaped()).unwrap_or_default())
    }
}

/// A host value for the prelude (whose `ieIn` turns the markers of
/// objects into the objects).
fn from_host(v: HostValue, ctx: &mut Context) -> JsValue {
    let marker = |k: &str, n: u32, ctx: &mut Context| -> JsValue {
        let o = boa_engine::JsObject::with_object_proto(ctx.intrinsics());
        let _ = o.set(js_string!(k), JsValue::from(n), false, ctx);
        o.into()
    };
    match v {
        HostValue::Undefined => JsValue::undefined(),
        HostValue::Null => JsValue::null(),
        HostValue::Bool(b) => JsValue::from(b),
        HostValue::Num(n) => JsValue::from(n),
        HostValue::Str(s) => js_string!(s).into(),
        HostValue::Obj(n, _) => marker("__obj", n, ctx),
        HostValue::Host(n) => marker("__host", n, ctx),
    }
}

/// What a script asks of the browser.
#[derive(Debug, Clone, PartialEq)]
pub enum Action {
    /// location.href = ..., location.assign/replace, window.open.
    Navigate(Url),
    Reload,
    /// history.back() (-1) and forward() (1).
    History(i32),
    /// form.submit(): send the form (a node) as the browser would.
    Submit(NodeId),
    /// alert().
    Alert(String),
}

/// An XMLHttpRequest's or fetch()'s answer.
pub struct XhrDone {
    pub id: u32,
    pub result: Result<webcore::http::Response, String>,
}

/// Called (on another thread) when a request has finished.
pub type Notify = Arc<dyn Fn(XhrDone) + Send + Sync>;

/// An event from the browser.
#[derive(Debug, Clone, Default)]
pub struct Event {
    /// "click", "input", "change", "submit", "keydown", "focus"...
    pub kind: String,
    pub target: NodeId,
    /// Viewport coordinates of a mouse event.
    pub x: f32,
    pub y: f32,
    pub button: i32,
    /// A key event's key ("a", "Enter", "ArrowLeft"...) and keyCode.
    pub key: String,
    pub key_code: u32,
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
}

struct Timer {
    id: u32,
    due: Instant,
    every: Option<Duration>,
}

struct State {
    dom: Dom,
    url: Url,
    log: Vec<String>,
    /// The document changed since the host last asked.
    dirty: bool,
    /// Form controls' current values and checkedness, where they differ
    /// from their attributes.
    values: HashMap<NodeId, String>,
    checked: HashMap<NodeId, bool>,
    /// Controls the scripts set (the host shows the new values).
    changed_controls: Vec<NodeId>,
    timers: Vec<Timer>,
    next_timer: u32,
    /// Virtual time for [`run`] (timers fire in order, at once).
    virtual_time: bool,
    actions: Vec<Action>,
    /// Requests sent and not yet answered.
    xhr_pending: usize,
    notify: Option<Notify>,
    /// Scripts inserted into the document, to run.
    new_scripts: Vec<NodeId>,
    ran_scripts: HashSet<NodeId>,
    size: (f32, f32),
    ready: &'static str,
    focused: Option<NodeId>,
    started: Instant,
    /// The time of the timer firing, with virtual time.
    vnow: Instant,
}

thread_local! {
    static ST: RefCell<Option<State>> = const { RefCell::new(None) };
}

fn with<R>(f: impl FnOnce(&mut State) -> R) -> R {
    ST.with(|s| f(s.borrow_mut().as_mut().expect("webjs state")))
}

/// A change to the document.
fn mutate<R>(f: impl FnOnce(&mut State) -> R) -> R {
    with(|s| {
        s.dirty = true;
        f(s)
    })
}

/// `n` or scripts below it were inserted: they run next (once each).
fn queue_scripts(s: &mut State, n: NodeId) {
    let mut all = vec![n];
    all.extend(s.dom.descendants(n));
    for k in all {
        if s.dom.element(k).is_some_and(|e| e.is("script")) && !s.ran_scripts.contains(&k) {
            s.new_scripts.push(k);
        }
    }
}

const PRELUDE: &str = include_str!("prelude.js");
const MAX_SOURCE: usize = 2 << 20;

/// What a page's runtime needs from its host.
pub struct Options<'a> {
    pub url: Url,
    /// The viewport's size (innerWidth, innerHeight, media).
    pub size: (f32, f32),
    /// Gets an external script's text.
    pub fetch_script: Box<dyn Fn(&Url) -> Option<String> + 'a>,
    /// Told (on another thread) when a request has been answered.
    pub notify: Notify,
    /// Timers fire in order as fast as the host asks ([`run`]), not in
    /// real time.
    pub virtual_time: bool,
}

/// A page's scripts, kept running.
pub struct Runtime<'a> {
    ctx: Context,
    fetch_script: Box<dyn Fn(&Url) -> Option<String> + 'a>,
    total_source: usize,
    pub scripts: usize,
    pub errors: usize,
}

fn is_js(e: &Element) -> bool {
    let ty = e.attr("type").unwrap_or("").trim().to_ascii_lowercase();
    ty.is_empty() || ty.contains("javascript") || ty.contains("ecmascript")
}

/// Does the document have anything for scripts to do: a script, or an
/// event handler attribute?
pub fn has_scripts(dom: &Dom) -> bool {
    ALWAYS.load(std::sync::atomic::Ordering::Relaxed) || dom.descendants(Dom::DOCUMENT).any(|n| dom.element(n).is_some_and(|e| (e.is("script") && is_js(e)) || e.attrs.iter().any(|(k, _)| k.starts_with("on"))))
}

impl<'a> Runtime<'a> {
    /// Run the scripts of `dom` and fire DOMContentLoaded and load. None
    /// when the document has no scripts nor handlers (nothing to run).
    pub fn start(dom: Dom, opts: Options<'a>) -> Option<Runtime<'a>> {
        if !has_scripts(&dom) {
            return None;
        }
        let scripts: Vec<NodeId> = dom.descendants(Dom::DOCUMENT).filter(|&n| dom.element(n).is_some_and(|e| e.is("script") && is_js(e))).collect();
        ST.with(|s| {
            *s.borrow_mut() = Some(State {
                dom,
                url: opts.url.clone(),
                log: Vec::new(),
                dirty: false,
                values: HashMap::new(),
                checked: HashMap::new(),
                changed_controls: Vec::new(),
                timers: Vec::new(),
                next_timer: 1,
                virtual_time: opts.virtual_time,
                actions: Vec::new(),
                xhr_pending: 0,
                notify: Some(opts.notify.clone()),
                new_scripts: scripts,
                ran_scripts: HashSet::new(),
                size: opts.size,
                ready: "loading",
                focused: None,
                started: Instant::now(),
                vnow: Instant::now(),
            })
        });
        let mut ctx = Context::default();
        ctx.runtime_limits_mut().set_loop_iteration_limit(1_000_000);
        ctx.runtime_limits_mut().set_recursion_limit(400);
        ctx.runtime_limits_mut().set_stack_size_limit(10_000);
        register(&mut ctx);
        let mut rt = Runtime { ctx, fetch_script: opts.fetch_script, total_source: 0, scripts: 0, errors: 0 };
        if let Err(e) = rt.ctx.eval(Source::from_bytes(PRELUDE)) {
            with(|s| s.log.push(format!("prelude: {e}")));
        }
        rt.run_new_scripts();
        with(|s| s.ready = "interactive");
        rt.call("__host_event", &[js_string!("DOMContentLoaded").into(), JsValue::from(0), js_string!("{}").into()]);
        with(|s| s.ready = "complete");
        rt.call("__host_event", &[js_string!("load").into(), JsValue::from(-2), js_string!("{}").into()]);
        Some(rt)
    }

    /// Run the scripts waiting (those of the page, then inserted ones).
    fn run_new_scripts(&mut self) {
        for _ in 0..10_000 {
            let Some(n) = with(|s| {
                if s.new_scripts.is_empty() {
                    return None;
                }
                let n = s.new_scripts.remove(0);
                s.ran_scripts.insert(n);
                Some(n)
            }) else {
                break;
            };
            let src = with(|s| {
                let e = s.dom.element(n)?;
                if !is_js(e) {
                    return None;
                }
                Some(match e.attr("src") {
                    Some(src) => Err(s.url.join(src.trim()).ok()?),
                    None => Ok(s.dom.text_content(n)),
                })
            });
            let code = match src {
                None => continue,
                Some(Ok(c)) => c,
                Some(Err(u)) => match (self.fetch_script)(&u) {
                    Some(c) => c,
                    None => {
                        with(|s| s.log.push(format!("cannot fetch {u}")));
                        continue;
                    }
                },
            };
            self.total_source += code.len();
            if self.total_source > MAX_SOURCE {
                with(|s| {
                    s.log.push("too much script: the rest is skipped".into());
                    s.new_scripts.clear();
                });
                break;
            }
            self.scripts += 1;
            self.set_current_script(n as i32);
            if let Err(e) = self.ctx.eval(Source::from_bytes(code.as_bytes())) {
                self.errors += 1;
                with(|s| s.log.push(format!("error: {e}")));
            }
            self.set_current_script(-1);
            self.ctx.run_jobs().ok();
        }
    }

    fn set_current_script(&mut self, n: i32) {
        let _ = self.ctx.global_object().set(js_string!("__current_script"), JsValue::from(n), false, &mut self.ctx);
    }

    /// Call a global function of the prelude; errors go to the log.
    fn call(&mut self, name: &str, args: &[JsValue]) -> JsValue {
        let g = self.ctx.global_object();
        let r = match g.get(js_string!(name), &mut self.ctx) {
            Ok(f) => match f.as_callable() {
                Some(f) => f.call(&JsValue::undefined(), args, &mut self.ctx),
                None => Ok(JsValue::undefined()),
            },
            Err(e) => Err(e),
        };
        let r = match r {
            Ok(v) => v,
            Err(e) => {
                self.errors += 1;
                with(|s| s.log.push(format!("error: {e}")));
                JsValue::undefined()
            }
        };
        self.ctx.run_jobs().ok();
        self.run_new_scripts();
        r
    }

    /// Fire an event at its target (bubbling and all); true if a handler
    /// prevented the default action.
    pub fn dispatch(&mut self, ev: &Event) -> bool {
        let init = format!(
            "{{\"clientX\":{},\"clientY\":{},\"button\":{},\"key\":{},\"keyCode\":{},\"ctrlKey\":{},\"altKey\":{},\"shiftKey\":{}}}",
            ev.x, ev.y, ev.button, json_str(&ev.key), ev.key_code, ev.ctrl, ev.alt, ev.shift
        );
        let target = if ev.target == usize::MAX { -1 } else { ev.target as i32 };
        if ev.kind == "focus" {
            with(|s| s.focused = Some(ev.target));
        } else if ev.kind == "blur" {
            with(|s| s.focused = None);
        }
        let r = self.call("__host_event", &[js_string!(ev.kind.as_str()).into(), JsValue::from(target), js_string!(init).into()]);
        r.to_boolean()
    }

    /// The browser's form control state, as the user left it: a value
    /// (a select's option value) or checkedness.
    pub fn set_control(&mut self, node: NodeId, value: Option<String>, checked: Option<bool>) {
        with(|s| {
            if let Some(v) = value {
                s.values.insert(node, v);
            }
            if let Some(c) = checked {
                // Radio buttons of a group: one on.
                if c {
                    let group = radio_group(&s.dom, node);
                    for r in group {
                        s.checked.insert(r, false);
                    }
                }
                s.checked.insert(node, c);
            }
        });
    }

    /// Controls the scripts changed since the last call: node, value,
    /// checked.
    pub fn take_controls(&mut self) -> Vec<(NodeId, String, bool)> {
        with(|s| {
            let nodes = std::mem::take(&mut s.changed_controls);
            let mut out: Vec<(NodeId, String, bool)> = Vec::new();
            for n in nodes {
                if out.iter().any(|o| o.0 == n) {
                    continue;
                }
                out.push((n, control_value(s, n), control_checked(s, n)));
            }
            out
        })
    }

    /// When the next timer is due.
    pub fn next_timer(&self) -> Option<Instant> {
        with(|s| s.timers.iter().map(|t| t.due).min())
    }

    /// Run the timers due by `now` (each once; intervals are rescheduled).
    pub fn run_timers(&mut self, now: Instant) {
        let due: Vec<u32> = with(|s| {
            let mut d: Vec<(Instant, u32)> = s.timers.iter().filter(|t| t.due <= now).map(|t| (t.due, t.id)).collect();
            d.sort();
            d.into_iter().map(|x| x.1).collect()
        });
        for id in due {
            self.fire_timer(id, now);
        }
    }

    fn fire_timer(&mut self, id: u32, now: Instant) {
        let last = with(|s| {
            if s.virtual_time {
                s.vnow = now;
            }
            let Some(i) = s.timers.iter().position(|t| t.id == id) else { return None };
            match s.timers[i].every {
                Some(every) => {
                    let t = &mut s.timers[i];
                    t.due = (t.due + every).max(now);
                    Some(false)
                }
                None => {
                    s.timers.remove(i);
                    Some(true)
                }
            }
        });
        if let Some(last) = last {
            self.call("__fire_timer", &[JsValue::from(id), JsValue::from(last)]);
        }
    }

    /// A request of the host's for the page's objects.
    pub fn invoke(&mut self, i: &Invoke) -> Result<HostValue, String> {
        let r = invoke_js(&mut self.ctx, i);
        self.ctx.run_jobs().ok();
        self.run_new_scripts();
        r
    }

    /// An answer to a request.
    pub fn xhr_done(&mut self, d: XhrDone) {
        with(|s| s.xhr_pending = s.xhr_pending.saturating_sub(1));
        let json = response_json(&d.result);
        self.call("__xhr_done", &[JsValue::from(d.id), js_string!(json).into()]);
    }

    pub fn pending_requests(&self) -> usize {
        with(|s| s.xhr_pending)
    }

    /// Has the document changed since the last call?
    pub fn take_dirty(&mut self) -> bool {
        with(|s| std::mem::take(&mut s.dirty))
    }

    /// A copy of the document as the scripts have left it (without what
    /// is for browsers without scripts).
    pub fn snapshot(&self) -> Dom {
        let mut dom = with(|s| s.dom.clone());
        let noscript: Vec<NodeId> = dom.descendants(Dom::DOCUMENT).filter(|&n| dom.element(n).is_some_and(|e| e.is("noscript"))).collect();
        for n in noscript {
            detach(&mut dom, n);
        }
        dom
    }

    pub fn take_actions(&mut self) -> Vec<Action> {
        with(|s| std::mem::take(&mut s.actions))
    }

    pub fn take_log(&mut self) -> Vec<String> {
        with(|s| std::mem::take(&mut s.log))
    }

    /// The viewport's new size; fires resize.
    pub fn resize(&mut self, size: (f32, f32)) {
        with(|s| s.size = size);
        self.call("__host_event", &[js_string!("resize").into(), JsValue::from(-2), js_string!("{}").into()]);
    }

    /// The page's title as the scripts have it now.
    pub fn title(&self) -> Option<String> {
        with(|s| s.dom.title())
    }

    /// End: the document, without what is for browsers without scripts.
    pub fn finish(self) -> Dom {
        drop(self.ctx);
        let st = ST.with(|s| s.borrow_mut().take()).unwrap();
        let mut dom = st.dom;
        let noscript: Vec<NodeId> = dom.descendants(Dom::DOCUMENT).filter(|&n| dom.element(n).is_some_and(|e| e.is("noscript"))).collect();
        for n in noscript {
            detach(&mut dom, n);
        }
        dom
    }
}

/// Run the scripts of `dom` (the document at `url`); `fetch` gets external
/// scripts' text. Timers fire in the order they would, at once, and
/// requests are waited for (10 s at most).
pub fn run(dom: Dom, url: &Url, fetch: &dyn Fn(&Url) -> Option<String>) -> (Dom, Outcome) {
    let (tx, rx) = std::sync::mpsc::channel::<XhrDone>();
    let tx = std::sync::Mutex::new(tx);
    let notify: Notify = Arc::new(move |d| {
        let _ = tx.lock().unwrap().send(d);
    });
    let mut out = Outcome { log: Vec::new(), scripts: 0, errors: 0 };
    if !has_scripts(&dom) {
        return (dom, out);
    }
    let opts = Options { url: url.clone(), size: (1024.0, 768.0), fetch_script: Box::new(fetch), notify, virtual_time: true };
    let mut rt = Runtime::start(dom, opts).expect("scripts");
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut fired = 0;
    loop {
        if rt.pending_requests() > 0 {
            match rx.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
                Ok(d) => rt.xhr_done(d),
                Err(_) => break,
            }
            continue;
        }
        // The next timer, whenever it is due.
        let next = with(|s| s.timers.iter().min_by_key(|t| (t.due, t.id)).map(|t| (t.id, t.due)));
        let Some((id, due)) = next else { break };
        if fired >= 200 {
            break;
        }
        fired += 1;
        rt.fire_timer(id, due);
    }
    out.scripts = rt.scripts;
    out.errors = rt.errors;
    out.log = rt.take_log();
    let dom = rt.finish();
    (dom, out)
}

fn radio_group(dom: &Dom, node: NodeId) -> Vec<NodeId> {
    let Some(e) = dom.element(node) else { return Vec::new() };
    if !e.attr("type").is_some_and(|t| t.eq_ignore_ascii_case("radio")) {
        return Vec::new();
    }
    let Some(name) = e.attr("name") else { return Vec::new() };
    dom.descendants(Dom::DOCUMENT)
        .filter(|&n| n != node && dom.element(n).is_some_and(|o| o.is("input") && o.attr("name") == Some(name) && o.attr("type").is_some_and(|t| t.eq_ignore_ascii_case("radio"))))
        .collect()
}

/// A control's value: what was typed or set, else from the document.
fn control_value(s: &State, n: NodeId) -> String {
    if let Some(v) = s.values.get(&n) {
        return v.clone();
    }
    let Some(e) = s.dom.element(n) else { return String::new() };
    match &*e.name.local {
        "textarea" => s.dom.text_content(n),
        "select" => {
            let opts: Vec<NodeId> = s.dom.descendants(n).filter(|&o| s.dom.element(o).is_some_and(|e| e.is("option"))).collect();
            let sel = opts.iter().copied().find(|&o| s.dom.element(o).unwrap().attr("selected").is_some()).or(opts.first().copied());
            sel.map(|o| option_value(&s.dom, o)).unwrap_or_default()
        }
        "input" if e.attr("type").is_some_and(|t| matches!(t.to_ascii_lowercase().as_str(), "checkbox" | "radio")) => e.attr("value").unwrap_or("on").to_string(),
        _ => e.attr("value").unwrap_or("").to_string(),
    }
}

fn option_value(dom: &Dom, o: NodeId) -> String {
    dom.element(o).and_then(|e| e.attr("value").map(String::from)).unwrap_or_else(|| dom.text_content(o).trim().to_string())
}

fn control_checked(s: &State, n: NodeId) -> bool {
    s.checked.get(&n).copied().unwrap_or_else(|| s.dom.element(n).is_some_and(|e| e.attr("checked").is_some()))
}

pub fn json_str(s: &str) -> String {
    let mut o = String::with_capacity(s.len() + 2);
    o.push('"');
    for c in s.chars() {
        match c {
            '"' => o.push_str("\\\""),
            '\\' => o.push_str("\\\\"),
            '\n' => o.push_str("\\n"),
            '\r' => o.push_str("\\r"),
            '\t' => o.push_str("\\t"),
            c if (c as u32) < 0x20 || c == '\u{2028}' || c == '\u{2029}' => o.push_str(&format!("\\u{:04x}", c as u32)),
            c => o.push(c),
        }
    }
    o.push('"');
    o
}

fn response_json(r: &Result<webcore::http::Response, String>) -> String {
    match r {
        Ok(r) => {
            let headers: String = r.headers.iter().filter(|(n, _)| n != "x-rs2-cache").map(|(n, v)| format!("{n}: {v}\r\n")).collect();
            format!(
                "{{\"status\":{},\"statusText\":{},\"headers\":{},\"body\":{},\"url\":{}}}",
                r.status,
                json_str(&r.reason),
                json_str(&headers),
                json_str(&webcore::http::decode_text(r)),
                json_str(r.url.as_str())
            )
        }
        Err(e) => format!("{{\"error\":{}}}", json_str(e)),
    }
}

/// Send a request for a script: synchronously (the answer's JSON) or on
/// another thread (answered through the host).
fn xhr_send(id: u32, method: String, url: String, headers: Vec<(String, String)>, body: Option<String>, sync: bool) -> Option<String> {
    let target = with(|s| s.url.join(&url).map_err(|e| e.to_string()));
    let run = move |u: Result<Url, String>| -> Result<webcore::http::Response, String> {
        let u = u?;
        let b = body.as_ref().map(|b| webcore::http::Body { content_type: "text/plain;charset=UTF-8", data: b.as_bytes() });
        webcore::http::request(&method, &u, &headers, b, webcore::http::CacheMode::Normal).map_err(|e| e.to_string())
    };
    if sync {
        return Some(response_json(&run(target)));
    }
    let notify = with(|s| {
        s.xhr_pending += 1;
        s.notify.clone()
    });
    std::thread::spawn(move || {
        let result = run(target);
        if let Some(n) = notify {
            n(XhrDone { id, result });
        }
    });
    None
}

macro_rules! natives {
    ($ctx:ident, $($name:literal => $f:expr, $n:literal;)*) => {
        $( $ctx.register_global_callable(js_string!($name), $n, NativeFunction::from_fn_ptr($f)).expect($name); )*
    };
}

fn num(args: &[JsValue], i: usize, ctx: &mut Context) -> JsResult<i64> {
    Ok(args.get_or_undefined(i).to_number(ctx)? as i64)
}

fn string(args: &[JsValue], i: usize, ctx: &mut Context) -> JsResult<String> {
    Ok(args.get_or_undefined(i).to_string(ctx)?.to_std_string_escaped())
}

fn node(args: &[JsValue], i: usize, ctx: &mut Context) -> JsResult<Option<NodeId>> {
    let n = num(args, i, ctx)?;
    Ok(with(|s| (n >= 0 && (n as usize) < s.dom.nodes.len()).then_some(n as usize)))
}

fn ids(v: Vec<NodeId>, ctx: &mut Context) -> JsValue {
    JsArray::from_iter(v.into_iter().map(|i| JsValue::from(i as i32)), ctx).into()
}

fn id_value(n: Option<NodeId>) -> JsValue {
    JsValue::from(n.map_or(-1, |n| n as i32))
}

fn detach(dom: &mut Dom, n: NodeId) {
    if let Some(p) = dom.nodes[n].parent.take() {
        dom.nodes[p].children.retain(|&c| c != n);
    }
}

fn is_ancestor(dom: &Dom, a: NodeId, mut n: NodeId) -> bool {
    loop {
        if n == a {
            return true;
        }
        match dom.nodes[n].parent {
            Some(p) => n = p,
            None => return false,
        }
    }
}

/// Copy `src`'s subtree from another document; the copy is unattached.
fn import(dst: &mut Dom, from: &Dom, src: NodeId) -> NodeId {
    let data = match &from.nodes[src].data {
        NodeData::Element(e) => NodeData::Element(Element { name: e.name.clone(), attrs: e.attrs.clone(), template: None }),
        NodeData::Text(t) => NodeData::Text(t.clone()),
        NodeData::Comment => NodeData::Comment,
        NodeData::Doctype => NodeData::Comment,
        NodeData::Document => NodeData::Comment,
    };
    let n = dst.new_node(data);
    for &c in &from.nodes[src].children {
        let k = import(dst, from, c);
        dst.append_child(n, k);
    }
    n
}

/// Parse HTML as the contents of a body; the new nodes, unattached.
fn fragment(dom: &mut Dom, html: &str) -> Vec<NodeId> {
    let f = webcore::dom::parse(&format!("<!DOCTYPE html><html><body>{html}</body></html>"));
    let Some(body) = f.find("body") else { return Vec::new() };
    f.nodes[body].children.clone().into_iter().map(|c| import(dom, &f, c)).collect()
}

const VOID: &[&str] = &["area", "base", "br", "col", "embed", "hr", "img", "input", "link", "meta", "source", "track", "wbr"];

fn escape(s: &str, attr: bool) -> String {
    let mut o = s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;");
    if attr {
        o = o.replace('"', "&quot;");
    }
    o
}

fn serialize(dom: &Dom, n: NodeId, out: &mut String) {
    match &dom.nodes[n].data {
        NodeData::Text(t) => out.push_str(&escape(t, false)),
        NodeData::Element(e) => {
            out.push('<');
            out.push_str(&e.name.local);
            for (k, v) in &e.attrs {
                out.push_str(&format!(" {}=\"{}\"", &**k, escape(v, true)));
            }
            out.push('>');
            if VOID.contains(&&*e.name.local) {
                return;
            }
            for &c in &dom.nodes[n].children {
                serialize(dom, c, out);
            }
            out.push_str(&format!("</{}>", &*e.name.local));
        }
        _ => {
            for &c in &dom.nodes[n].children {
                serialize(dom, c, out);
            }
        }
    }
}

fn query(dom: &Dom, root: NodeId, sel: &str, all: bool) -> Vec<NodeId> {
    let mut p = cssparser::Parser::new(sel);
    let Ok(list) = selectors::parser::SelectorList::parse(&webcore::select::Parser, &mut p, selectors::parser::ParseRelative::No) else {
        return Vec::new();
    };
    let mut caches = selectors::matching::SelectorCaches::default();
    let mut ctx = selectors::matching::MatchingContext::new(
        selectors::matching::MatchingMode::Normal,
        None,
        &mut caches,
        selectors::context::QuirksMode::NoQuirks,
        selectors::matching::NeedsSelectorFlags::No,
        selectors::matching::MatchingForInvalidation::No,
    );
    let mut out = Vec::new();
    for n in dom.descendants(root) {
        if dom.element(n).is_some() && selectors::matching::matches_selector_list(&list, webcore::select::El { dom, id: n }, &mut ctx) {
            out.push(n);
            if !all {
                break;
            }
        }
    }
    out
}

fn register(ctx: &mut Context) {
    natives! { ctx,
        "__dom_type" => |_, a, c| {
            let n = node(a, 0, c)?;
            Ok(JsValue::from(with(|s| match n.map(|n| &s.dom.nodes[n].data) {
                Some(NodeData::Element(_)) => 1,
                Some(NodeData::Text(_)) => 3,
                Some(NodeData::Document) => 9,
                _ => 8,
            })))
        }, 1;
        "__dom_parent" => |_, a, c| {
            let n = node(a, 0, c)?;
            Ok(id_value(n.and_then(|n| with(|s| s.dom.nodes[n].parent))))
        }, 1;
        "__dom_children" => |_, a, c| {
            let n = node(a, 0, c)?;
            let elements = a.get_or_undefined(1).to_boolean();
            let v = n.map(|n| with(|s| s.dom.nodes[n].children.iter().copied().filter(|&k| !elements || s.dom.element(k).is_some()).collect())).unwrap_or_default();
            Ok(ids(v, c))
        }, 2;
        "__dom_sibling" => |_, a, c| {
            let n = node(a, 0, c)?;
            let dir = num(a, 1, c)?;
            let elements = a.get_or_undefined(2).to_boolean();
            Ok(id_value(n.and_then(|n| with(|s| {
                let p = s.dom.nodes[n].parent?;
                let kids = &s.dom.nodes[p].children;
                let mut i = kids.iter().position(|&k| k == n)? as i64;
                loop {
                    i += dir;
                    if i < 0 || i as usize >= kids.len() {
                        return None;
                    }
                    let k = kids[i as usize];
                    if !elements || s.dom.element(k).is_some() {
                        return Some(k);
                    }
                }
            }))))
        }, 3;
        "__dom_text" => |_, a, c| {
            let n = node(a, 0, c)?;
            Ok(js_string!(n.map(|n| with(|s| s.dom.text_content(n))).unwrap_or_default()).into())
        }, 1;
        "__dom_set_text" => |_, a, c| {
            let n = node(a, 0, c)?;
            let t = string(a, 1, c)?;
            if let Some(n) = n {
                mutate(|s| {
                    if let NodeData::Text(old) = &mut s.dom.nodes[n].data {
                        *old = t;
                        return;
                    }
                    for k in std::mem::take(&mut s.dom.nodes[n].children) {
                        s.dom.nodes[k].parent = None;
                    }
                    if !t.is_empty() {
                        let k = s.dom.new_node(NodeData::Text(t));
                        s.dom.append_child(n, k);
                    }
                });
            }
            Ok(JsValue::undefined())
        }, 2;
        "__dom_insert" => |_, a, c| {
            let (p, k) = (node(a, 0, c)?, node(a, 1, c)?);
            let r = node(a, 2, c)?;
            if let (Some(p), Some(k)) = (p, k) {
                mutate(|s| {
                    if is_ancestor(&s.dom, k, p) {
                        return;
                    }
                    detach(&mut s.dom, k);
                    let pos = r.and_then(|r| s.dom.nodes[p].children.iter().position(|&x| x == r)).unwrap_or(s.dom.nodes[p].children.len());
                    s.dom.nodes[k].parent = Some(p);
                    s.dom.nodes[p].children.insert(pos, k);
                    queue_scripts(s, k);
                });
            }
            Ok(JsValue::undefined())
        }, 3;
        "__dom_remove" => |_, a, c| {
            if let Some(n) = node(a, 0, c)? {
                mutate(|s| detach(&mut s.dom, n));
            }
            Ok(JsValue::undefined())
        }, 1;
        "__dom_clone" => |_, a, c| {
            let n = node(a, 0, c)?;
            Ok(id_value(n.map(|n| with(|s| {
                // A copy through the subtree's HTML.
                let mut html = String::new();
                serialize(&s.dom, n, &mut html);
                fragment(&mut s.dom, &html).first().copied().unwrap_or(n)
            }))))
        }, 1;
        "__dom_attr" => |_, a, c| {
            let n = node(a, 0, c)?;
            let name = string(a, 1, c)?.to_ascii_lowercase();
            let v = n.and_then(|n| with(|s| s.dom.element(n).and_then(|e| e.attr(&name)).map(String::from)));
            Ok(v.map_or(JsValue::null(), |v| js_string!(v).into()))
        }, 2;
        "__dom_set_attr" => |_, a, c| {
            let n = node(a, 0, c)?;
            let name = string(a, 1, c)?.to_ascii_lowercase();
            let v = string(a, 2, c)?;
            if let Some(n) = n {
                mutate(|s| {
                    if let NodeData::Element(e) = &mut s.dom.nodes[n].data {
                        match e.attrs.iter_mut().find(|(k, _)| **k == *name) {
                            Some(x) => x.1 = v,
                            None => e.attrs.push((LocalName::from(name.as_str()), v)),
                        }
                    }
                });
            }
            Ok(JsValue::undefined())
        }, 3;
        "__dom_remove_attr" => |_, a, c| {
            let n = node(a, 0, c)?;
            let name = string(a, 1, c)?.to_ascii_lowercase();
            if let Some(n) = n {
                mutate(|s| {
                    if let NodeData::Element(e) = &mut s.dom.nodes[n].data {
                        e.attrs.retain(|(k, _)| **k != *name);
                    }
                });
            }
            Ok(JsValue::undefined())
        }, 2;
        "__dom_query" => |_, a, c| {
            let n = node(a, 0, c)?;
            let sel = string(a, 1, c)?;
            let all = a.get_or_undefined(2).to_boolean();
            let v = n.map(|n| with(|s| query(&s.dom, n, &sel, all))).unwrap_or_default();
            Ok(ids(v, c))
        }, 3;
        "__dom_matches" => |_, a, c| {
            let n = node(a, 0, c)?;
            let sel = string(a, 1, c)?;
            Ok(JsValue::from(n.is_some_and(|n| with(|s| {
                let root = s.dom.nodes[n].parent.unwrap_or(Dom::DOCUMENT);
                query(&s.dom, root, &sel, true).contains(&n)
            }))))
        }, 2;
        "__dom_by_id" => |_, a, c| {
            let id = string(a, 0, c)?;
            Ok(id_value(with(|s| s.dom.descendants(Dom::DOCUMENT).find(|&n| s.dom.element(n).and_then(|e| e.attr("id")) == Some(id.as_str())))))
        }, 1;
        "__dom_tag" => |_, a, c| {
            let n = node(a, 0, c)?;
            Ok(js_string!(n.and_then(|n| with(|s| s.dom.element(n).map(|e| e.name.local.to_string()))).unwrap_or_default()).into())
        }, 1;
        "__dom_create" => |_, a, c| {
            let tag = string(a, 0, c)?;
            Ok(id_value(Some(with(|s| {
                s.dom.new_node(NodeData::Element(Element { name: Box::new(QualName::new(None, ns!(html), LocalName::from(tag.as_str()))), attrs: Vec::new(), template: None }))
            }))))
        }, 1;
        "__dom_create_text" => |_, a, c| {
            let t = string(a, 0, c)?;
            Ok(id_value(Some(with(|s| s.dom.new_node(NodeData::Text(t))))))
        }, 1;
        "__dom_html" => |_, a, c| {
            let n = node(a, 0, c)?;
            let outer = a.get_or_undefined(1).to_boolean();
            let mut out = String::new();
            if let Some(n) = n {
                with(|s| {
                    if outer {
                        serialize(&s.dom, n, &mut out);
                    } else {
                        for &k in &s.dom.nodes[n].children {
                            serialize(&s.dom, k, &mut out);
                        }
                    }
                });
            }
            Ok(js_string!(out).into())
        }, 2;
        "__dom_set_html" => |_, a, c| {
            let n = node(a, 0, c)?;
            let html = string(a, 1, c)?;
            if let Some(n) = n {
                mutate(|s| {
                    for k in std::mem::take(&mut s.dom.nodes[n].children) {
                        s.dom.nodes[k].parent = None;
                    }
                    for k in fragment(&mut s.dom, &html) {
                        s.dom.append_child(n, k);
                    }
                });
            }
            Ok(JsValue::undefined())
        }, 2;
        "__dom_insert_html" => |_, a, c| {
            let n = node(a, 0, c)?;
            let pos = string(a, 1, c)?;
            let html = string(a, 2, c)?;
            if let Some(n) = n {
                mutate(|s| {
                    let new = fragment(&mut s.dom, &html);
                    let (parent, mut at) = match pos.as_str() {
                        "beforebegin" | "afterend" => {
                            let Some(p) = s.dom.nodes[n].parent else { return };
                            let i = s.dom.nodes[p].children.iter().position(|&x| x == n).unwrap_or(0);
                            (p, if pos == "afterend" { i + 1 } else { i })
                        }
                        "afterbegin" => (n, 0),
                        _ => (n, s.dom.nodes[n].children.len()),
                    };
                    for k in new {
                        s.dom.nodes[k].parent = Some(parent);
                        s.dom.nodes[parent].children.insert(at, k);
                        at += 1;
                    }
                });
            }
            Ok(JsValue::undefined())
        }, 3;
        "__dom_write" => |_, a, c| {
            let html = string(a, 0, c)?;
            mutate(|s| {
                let body = s.dom.find("body").unwrap_or(Dom::DOCUMENT);
                for k in fragment(&mut s.dom, &html) {
                    s.dom.append_child(body, k);
                }
            });
            Ok(JsValue::undefined())
        }, 1;
        "__location" => |_, _, _| Ok(js_string!(with(|s| s.url.to_string())).into()), 0;
        "__user_agent" => |_, _, _| Ok(js_string!(webcore::http::USER_AGENT).into()), 0;
        "__resolve" => |_, a, c| {
            let h = string(a, 0, c)?;
            Ok(js_string!(with(|s| s.url.join(&h).map(|u| u.to_string()).unwrap_or(h))).into())
        }, 1;
        "__log" => |_, a, c| {
            let t = string(a, 0, c)?;
            with(|s| {
                if s.log.len() < 200 {
                    s.log.push(t);
                }
            });
            Ok(JsValue::undefined())
        }, 1;
    }
    register_host(ctx);
    let _ = ctx.register_global_property(js_string!("__webjs"), JsValue::from(1), Attribute::all());
}


/// The host's own natives: controls, timers, requests, navigation.
fn register_host(ctx: &mut Context) {
    natives! { ctx,
        "__dom_value" => |_, a, c| {
            let n = node(a, 0, c)?;
            Ok(js_string!(n.map(|n| with(|s| control_value(s, n))).unwrap_or_default()).into())
        }, 1;
        "__dom_set_value" => |_, a, c| {
            let n = node(a, 0, c)?;
            let v = string(a, 1, c)?;
            if let Some(n) = n {
                with(|s| {
                    s.values.insert(n, v);
                    s.changed_controls.push(n);
                });
            }
            Ok(JsValue::undefined())
        }, 2;
        "__dom_checked" => |_, a, c| {
            let n = node(a, 0, c)?;
            Ok(JsValue::from(n.is_some_and(|n| with(|s| control_checked(s, n)))))
        }, 1;
        "__dom_set_checked" => |_, a, c| {
            let n = node(a, 0, c)?;
            let v = a.get_or_undefined(1).to_boolean();
            if let Some(n) = n {
                with(|s| {
                    if v {
                        for r in radio_group(&s.dom, n) {
                            s.checked.insert(r, false);
                            s.changed_controls.push(r);
                        }
                    }
                    s.checked.insert(n, v);
                    s.changed_controls.push(n);
                });
            }
            Ok(JsValue::undefined())
        }, 2;
        "__timer_set" => |_, a, c| {
            let ms = a.get_or_undefined(0).to_number(c)?;
            let repeat = a.get_or_undefined(1).to_boolean();
            let ms = if ms.is_finite() && ms > 0.0 { ms.min(1e9) } else { 0.0 };
            Ok(JsValue::from(with(|s| {
                let id = s.next_timer;
                s.next_timer += 1;
                let every = repeat.then(|| Duration::from_millis((ms as u64).max(10)));
                let base = if s.virtual_time { s.vnow } else { Instant::now() };
                s.timers.push(Timer { id, due: base + Duration::from_millis(ms as u64), every });
                id
            })))
        }, 2;
        "__timer_clear" => |_, a, c| {
            let id = num(a, 0, c)? as u32;
            with(|s| s.timers.retain(|t| t.id != id));
            Ok(JsValue::undefined())
        }, 1;
        "__now_ms" => |_, _, _| Ok(JsValue::from(with(|s| s.started.elapsed().as_secs_f64() * 1000.0))), 0;
        "__xhr_send" => |_, a, c| {
            let id = num(a, 0, c)? as u32;
            let method = string(a, 1, c)?;
            let url = string(a, 2, c)?;
            let hjson = string(a, 3, c)?;
            let body = a.get_or_undefined(4);
            let body = if body.is_null_or_undefined() { None } else { Some(body.to_string(c)?.to_std_string_escaped()) };
            let sync = !a.get_or_undefined(5).to_boolean();
            // Headers come as "name\nvalue\n" pairs.
            let parts: Vec<&str> = hjson.split('\n').collect();
            let headers: Vec<(String, String)> = parts.chunks(2).filter(|p| p.len() == 2 && !p[0].is_empty()).map(|p| (p[0].to_string(), p[1].to_string())).collect();
            Ok(match xhr_send(id, method, url, headers, body, sync) {
                Some(json) => js_string!(json).into(),
                None => JsValue::undefined(),
            })
        }, 6;
        "__navigate" => |_, a, c| {
            let h = string(a, 0, c)?;
            with(|s| {
                if let Ok(u) = s.url.join(&h) {
                    s.actions.push(Action::Navigate(u));
                }
            });
            Ok(JsValue::undefined())
        }, 1;
        "__reload" => |_, _, _| {
            with(|s| s.actions.push(Action::Reload));
            Ok(JsValue::undefined())
        }, 0;
        "__history" => |_, a, c| {
            let d = num(a, 0, c)? as i32;
            with(|s| s.actions.push(Action::History(d)));
            Ok(JsValue::undefined())
        }, 1;
        "__submit" => |_, a, c| {
            if let Some(n) = node(a, 0, c)? {
                with(|s| s.actions.push(Action::Submit(n)));
            }
            Ok(JsValue::undefined())
        }, 1;
        "__alert" => |_, a, c| {
            let t = string(a, 0, c)?;
            if host_call(HostCall::Alert(t.clone()), c).is_some() {
                return Ok(JsValue::undefined());
            }
            with(|s| {
                s.log.push(format!("alert: {t}"));
                s.actions.push(Action::Alert(t));
            });
            Ok(JsValue::undefined())
        }, 1;
        "__confirm" => |_, a, c| {
            let t = string(a, 0, c)?;
            Ok(JsValue::from(matches!(host_call(HostCall::Confirm(t), c), Some(Ok(HostValue::Bool(true))))))
        }, 1;
        "__prompt" => |_, a, c| {
            let t = string(a, 0, c)?;
            let d = string(a, 1, c)?;
            Ok(match host_call(HostCall::Prompt(t, d), c) {
                Some(Ok(HostValue::Str(s))) => js_string!(s).into(),
                _ => JsValue::null(),
            })
        }, 2;
        "__has_host" => |_, _, _| Ok(JsValue::from(HOST.get().is_some())), 0;
        "__external" => |_, a, c| {
            let kind = match num(a, 0, c)? {
                1 => ExtKind::Get,
                2 => ExtKind::Put,
                _ => ExtKind::Call,
            };
            let id = num(a, 1, c)? as u32;
            let name = string(a, 2, c)?;
            let list = a.get_or_undefined(3).clone();
            let mut args = Vec::new();
            if let Some(o) = list.as_object() {
                let n = o.get(js_string!("length"), c)?.to_u32(c)?;
                for i in 0..n {
                    let v = o.get(i, c)?;
                    args.push(to_host(&v, c));
                }
            }
            match host_call(HostCall::External(kind, id, name, args), c) {
                Some(Ok(v)) => Ok(from_host(v, c)),
                Some(Err(m)) => Err(boa_engine::JsNativeError::typ().with_message(m).into()),
                None => Err(boa_engine::JsNativeError::typ().with_message("window.external is not there").into()),
            }
        }, 4;
        "__cookie" => |_, _, _| Ok(js_string!(with(|s| webcore::http::cookie_header(&s.url)).unwrap_or_default()).into()), 0;
        "__set_cookie" => |_, a, c| {
            let v = string(a, 0, c)?;
            with(|s| webcore::http::store_cookie(&s.url, &v));
            Ok(JsValue::undefined())
        }, 1;
        "__ready_state" => |_, _, _| Ok(js_string!(with(|s| s.ready)).into()), 0;
        "__viewport" => |_, _, c| {
            let (w, h) = with(|s| s.size);
            Ok(JsArray::from_iter([JsValue::from(w as f64), JsValue::from(h as f64)], c).into())
        }, 0;
        "__focused" => |_, _, _| Ok(id_value(with(|s| s.focused))), 0;
        "__set_focus" => |_, a, c| {
            let n = node(a, 0, c)?;
            with(|s| s.focused = n);
            Ok(JsValue::undefined())
        }, 1;
        "__url_parse" => |_, a, c| {
            let u = string(a, 0, c)?;
            let base = a.get_or_undefined(1);
            let base = if base.is_null_or_undefined() { None } else { Some(base.to_string(c)?.to_std_string_escaped()) };
            let parsed = match base {
                Some(b) => Url::parse(&b).and_then(|b| b.join(&u)),
                None => Url::parse(&u),
            };
            Ok(match parsed {
                Ok(p) => {
                    let port = p.port().map(|x| x.to_string()).unwrap_or_default();
                    let host = match p.port() { Some(x) => format!("{}:{x}", p.host_str().unwrap_or("")), None => p.host_str().unwrap_or("").to_string() };
                    let json = format!(
                        "{{\"href\":{},\"protocol\":{},\"host\":{},\"hostname\":{},\"port\":{},\"pathname\":{},\"search\":{},\"hash\":{},\"origin\":{}}}",
                        json_str(p.as_str()), json_str(&format!("{}:", p.scheme())), json_str(&host), json_str(p.host_str().unwrap_or("")), json_str(&port),
                        json_str(p.path()), json_str(&p.query().map(|q| format!("?{q}")).unwrap_or_default()), json_str(&p.fragment().map(|q| format!("#{q}")).unwrap_or_default()),
                        json_str(&p.origin().ascii_serialization())
                    );
                    js_string!(json).into()
                }
                Err(_) => JsValue::null(),
            })
        }, 2;
    }
}

/// Run a snippet against a document and return the document (tests).
pub fn run_inline(html: &str, url: &str) -> (Dom, Outcome) {
    let dom = webcore::dom::parse(html);
    run(dom, &Url::parse(url).unwrap(), &|_| None)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text_of(d: &Dom, id: &str) -> String {
        let n = d.descendants(Dom::DOCUMENT).find(|&n| d.element(n).and_then(|e| e.attr("id")) == Some(id)).unwrap();
        d.text_content(n)
    }

    #[test]
    fn dom_basics() {
        let (d, o) = run_inline(
            "<p id=a>old</p><ul id=l></ul><div id=h></div><noscript>no</noscript>\
             <script>\
               document.getElementById('a').textContent = 'new ' + (1 + 2);\
               var l = document.getElementById('l');\
               ['x','y'].forEach(function (t) { var li = document.createElement('li'); li.textContent = t; l.appendChild(li); });\
               document.querySelector('#h').innerHTML = '<b>bold</b> and ' + document.querySelectorAll('li').length;\
               document.title = 'set by script';\
               console.log('hello', 42);\
               document.addEventListener('DOMContentLoaded', function () { document.getElementById('h').classList.add('ready'); });\
               setTimeout(function () { document.getElementById('a').style.display = 'none'; }, 10);\
             </script>",
            "http://test/",
        );
        assert_eq!(o.errors, 0, "{:?}", o.log);
        assert_eq!(text_of(&d, "a"), "new 3");
        assert_eq!(text_of(&d, "l"), "xy");
        assert_eq!(text_of(&d, "h"), "bold and 2");
        assert_eq!(d.title().as_deref(), Some("set by script"));
        assert!(o.log.iter().any(|l| l == "hello 42"), "{:?}", o.log);
        let h = d.descendants(Dom::DOCUMENT).find(|&n| d.element(n).and_then(|e| e.attr("id")) == Some("h")).unwrap();
        assert_eq!(d.element(h).unwrap().attr("class"), Some("ready"));
        let a = d.descendants(Dom::DOCUMENT).find(|&n| d.element(n).and_then(|e| e.attr("id")) == Some("a")).unwrap();
        assert_eq!(d.element(a).unwrap().attr("style"), Some("display: none"));
        assert!(d.find("noscript").is_none());
    }

    #[test]
    fn errors_and_limits() {
        let (_, o) = run_inline("<script>throw new Error('boom')</script><script>while (true) {}</script><script>var ok = 1;</script>", "http://test/");
        assert_eq!(o.scripts, 3);
        assert_eq!(o.errors, 2, "{:?}", o.log);
    }

    fn find(d: &Dom, id: &str) -> NodeId {
        d.descendants(Dom::DOCUMENT).find(|&n| d.element(n).and_then(|e| e.attr("id")) == Some(id)).unwrap()
    }

    fn live(html: &str) -> (Runtime<'static>, std::sync::mpsc::Receiver<XhrDone>) {
        let (tx, rx) = std::sync::mpsc::channel();
        let tx = std::sync::Mutex::new(tx);
        let notify: Notify = Arc::new(move |d| {
            let _ = tx.lock().unwrap().send(d);
        });
        let opts = Options { url: Url::parse("http://test/").unwrap(), size: (800.0, 600.0), fetch_script: Box::new(|_| None), notify, virtual_time: false };
        (Runtime::start(webcore::dom::parse(html), opts).expect("runtime"), rx)
    }

    #[test]
    fn events_after_loading() {
        let (mut rt, _) = live(
            "<div id=outer onclick=\"this.dataset.n = (+this.dataset.n || 0) + 1\"><a id=link href=/x>go</a><button id=b>b</button></div>\
             <form id=f><input id=t name=q value=old><input id=c type=checkbox></form><p id=out></p>\
             <script>\
               var log = [];\
               document.getElementById('outer').addEventListener('click', function (e) { log.push('capture ' + e.target.id); }, true);\
               document.getElementById('link').addEventListener('click', function (e) { log.push('link'); e.preventDefault(); });\
               document.addEventListener('click', function (e) { log.push('doc ' + e.eventPhase); });\
               document.getElementById('t').addEventListener('input', function (e) { document.getElementById('out').textContent = 'typed ' + this.value; });\
               document.getElementById('f').onsubmit = function (e) { e.preventDefault(); document.getElementById('out').textContent = 'submit ' + this.elements[0].value; };\
               document.addEventListener('keydown', function (e) { if (e.key === 'ArrowLeft') { e.preventDefault(); document.title = 'left ' + e.keyCode; } });\
               document.getElementById('b').addEventListener('click', function () { document.getElementById('c').checked = true; document.getElementById('t').value = 'set'; });\
               window.onload = function () { log.push('load ' + document.readyState); };\
             </script>",
        );
        rt.take_dirty();
        let d = rt.snapshot();
        let (link, outer, t, f, b, c) = (find(&d, "link"), find(&d, "outer"), find(&d, "t"), find(&d, "f"), find(&d, "b"), find(&d, "c"));
        assert!(rt.dispatch(&Event { kind: "click".into(), target: link, ..Default::default() }), "link click prevented");
        assert!(!rt.dispatch(&Event { kind: "click".into(), target: outer, ..Default::default() }));
        rt.set_control(t, Some("new".into()), None);
        assert!(!rt.dispatch(&Event { kind: "input".into(), target: t, ..Default::default() }));
        assert!(rt.take_dirty());
        assert_eq!(text_of(&rt.snapshot(), "out"), "typed new");
        assert!(rt.dispatch(&Event { kind: "submit".into(), target: f, ..Default::default() }));
        assert_eq!(text_of(&rt.snapshot(), "out"), "submit new");
        assert!(rt.dispatch(&Event { kind: "keydown".into(), target: usize::MAX, key: "ArrowLeft".into(), key_code: 37, ..Default::default() }));
        assert_eq!(rt.title().as_deref(), Some("left 37"));
        rt.dispatch(&Event { kind: "click".into(), target: b, ..Default::default() });
        let mut ctl = rt.take_controls();
        ctl.sort();
        assert_eq!(ctl, vec![(t, "set".to_string(), false), (c, "on".to_string(), true)]);
        let v = rt.ctx.eval(Source::from_bytes("log.join(',') + ' ' + document.getElementById('outer').dataset.n")).unwrap();
        assert_eq!(v.to_string(&mut rt.ctx).unwrap().to_std_string_escaped(), "load complete,capture link,link,doc 3,capture outer,doc 3,capture b,doc 3 3");
        let errors = rt.errors;
        assert_eq!(errors, 0, "{:?}", rt.take_log());
    }

    #[test]
    fn timers_in_real_time() {
        let (mut rt, _) = live(
            "<p id=a>0</p><script>var n = 0; var iv = setInterval(function () { n++; document.getElementById('a').textContent = n; if (n == 3) clearInterval(iv); }, 20);\
             setTimeout(function () { document.title = 'later'; }, 50);</script>",
        );
        let t0 = Instant::now();
        while let Some(due) = rt.next_timer() {
            std::thread::sleep(due.saturating_duration_since(Instant::now()));
            rt.run_timers(Instant::now());
            assert!(t0.elapsed() < Duration::from_secs(2));
        }
        let d = rt.snapshot();
        assert_eq!(text_of(&d, "a"), "3");
        assert_eq!(d.title().as_deref(), Some("later"));
        assert!(t0.elapsed() >= Duration::from_millis(55));
    }

    #[test]
    fn inserted_scripts_and_actions() {
        let (d, o) = run_inline(
            "<p id=a></p><script>var s = document.createElement('script'); s.textContent = \"document.getElementById('a').textContent = 'ran ' + (document.currentScript === s)\"; document.body.appendChild(s);\
             document.getElementById('a').insertAdjacentHTML('afterend', '<p id=b>b</p>');\
             var u = new URL('../x?y=1#z', 'http://h/a/b/c'); document.title = u.href + ' ' + new URLSearchParams(u.search).get('y');</script>",
            "http://test/",
        );
        assert_eq!(o.errors, 0, "{:?}", o.log);
        assert_eq!(text_of(&d, "a"), "ran true");
        assert_eq!(d.title().as_deref(), Some("http://h/a/x?y=1#z 1"));
    }

    /// A server answering /data with JSON and /echo with the request's body.
    fn server() -> u16 {
        use std::io::{BufRead, BufReader, Read, Write};
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        std::thread::spawn(move || {
            for s in l.incoming().flatten() {
                std::thread::spawn(move || {
                    let mut w = s.try_clone().unwrap();
                    let mut r = BufReader::new(s);
                    loop {
                        let mut line = String::new();
                        if r.read_line(&mut line).unwrap_or(0) == 0 {
                            return;
                        }
                        let mut len = 0;
                        let mut extra = String::new();
                        loop {
                            let mut h = String::new();
                            r.read_line(&mut h).unwrap();
                            if h.trim().is_empty() {
                                break;
                            }
                            let lh = h.to_ascii_lowercase();
                            if let Some(v) = lh.strip_prefix("content-length:") {
                                len = v.trim().parse().unwrap();
                            }
                            if let Some(v) = lh.strip_prefix("x-test:") {
                                extra = v.trim().to_string();
                            }
                        }
                        let mut body = vec![0; len];
                        r.read_exact(&mut body).unwrap();
                        let out = if line.contains("/data") {
                            "{\"items\":[1,2,3],\"name\":\"rs2\"}".to_string()
                        } else {
                            format!("{} {} {}", line.split(' ').next().unwrap(), String::from_utf8_lossy(&body), extra)
                        };
                        let _ = write!(w, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nX-Reply: yes\r\nContent-Length: {}\r\n\r\n{}", out.len(), out);
                    }
                });
            }
        });
        port
    }

    #[test]
    fn xhr_and_fetch() {
        let port = server();
        let html = format!(
            "<ul id=l></ul><p id=s></p><p id=e></p><p id=f></p><script>\
               var base = 'http://127.0.0.1:{port}';\
               var x = new XMLHttpRequest(); x.open('GET', base + '/data', false); x.send();\
               document.getElementById('s').textContent = x.status + ' ' + JSON.parse(x.responseText).name + ' ' + x.getResponseHeader('X-Reply');\
               var y = new XMLHttpRequest(); y.open('POST', base + '/echo'); y.setRequestHeader('X-Test', 'hdr');\
               y.onreadystatechange = function () {{ if (y.readyState === 4) document.getElementById('e').textContent = y.responseText; }};\
               y.send('payload');\
               fetch(base + '/data').then(function (r) {{ return r.json(); }}).then(function (j) {{\
                 j.items.forEach(function (i) {{ var li = document.createElement('li'); li.textContent = 'item ' + i; document.getElementById('l').appendChild(li); }});\
               }});\
               fetch(base + '/echo', {{ method: 'PUT', body: new URLSearchParams({{a: 'b c'}}) }}).then(function (r) {{ return r.text(); }}).then(function (t) {{ document.getElementById('f').textContent = t; }});\
             </script>"
        );
        let (d, o) = run_inline(&html, "http://test/");
        assert_eq!(o.errors, 0, "{:?}", o.log);
        assert_eq!(text_of(&d, "s"), "200 rs2 yes");
        assert_eq!(text_of(&d, "e"), "POST payload hdr");
        assert_eq!(text_of(&d, "l"), "item 1item 2item 3");
        assert_eq!(text_of(&d, "f"), "PUT a=b+c ");
    }
}
