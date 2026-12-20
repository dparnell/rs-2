//! The engine of the browser's developer tools (docs/SERVO.md, "Developer
//! tools"). Servo tells its parts' news to a "devtools server"; its own one
//! speaks Firefox's protocol to another machine. This crate has its place
//! ([patch.crates-io]) and hands the news to the browser's own panel, and the
//! panel's questions to Servo, all as JSON:
//!
//! - [`start_server`] is what Servo calls; a thread of ours then keeps, for
//!   each tab, its pages, the console's and the network's last entries.
//! - The browser calls [`open`] and [`close`], [`ask`] with a question and
//!   [`take`] for what there is to show, when the waker given to [`open`] has
//!   been called.
//!
//! While the panel is closed only the last messages and requests are kept,
//! as texts and without the bodies, and Servo's debugger does not run.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crossbeam_channel::{Sender, unbounded};
use devtools_traits::*;
use embedder_traits::EmbedderProxy;
use profile_traits::mem::{ProcessReports, ProfilerChan};
use serde_json::{Value, json};
use servo_base::generic_channel::{self, GenericSender};
pub use servo_base::id::PipelineId;
use servo_base::id::{BrowsingContextId, WebViewId};
use uuid::Uuid;

/// Entries kept for a tab.
const CONSOLE_MAX: usize = 1000;
const NETWORK_MAX: usize = 1000;
/// What all bodies of a tab may take.
const BODIES_MAX: usize = 32 << 20;
/// How long a page may take to answer.
const PATIENCE: Duration = Duration::from_secs(20);

struct Page {
    context: BrowsingContextId,
    sender: GenericSender<DevtoolScriptControlMsg>,
    url: String,
    title: String,
    html: Option<Arc<str>>,
}

impl Page {
    /// Say something to debugger.js and wait for no answer.
    fn tell_debugger(&self, p: PipelineId, q: &str) {
        if let Some((tx, rx)) = generic_channel::channel() {
            let _ = self.sender.send(DevtoolScriptControlMsg::Eval(q.into(), p, None, false, tx));
            // (Servo expects the receiver to be there.)
            std::mem::forget(rx);
        }
    }
}

struct Source {
    page: PipelineId,
    url: String,
    inline: bool,
    text: Option<Arc<str>>,
}

#[derive(Default)]
struct Request {
    number: u64,
    info: serde_json::Map<String, Value>,
    started: Option<SystemTime>,
    body: Option<Arc<[u8]>>,
}

/// A tab, by its top browsing context.
#[derive(Default)]
struct Tab {
    /// Its documents, the newest of the top one first.
    top: Option<PipelineId>,
    console: VecDeque<Value>,
    requests: VecDeque<Uuid>,
    sources: Vec<Source>,
    keep_log: bool,
}

#[derive(Default)]
struct State {
    pages: HashMap<PipelineId, Page>,
    tabs: HashMap<BrowsingContextId, Tab>,
    /// Which tab a browsing context (a frame's too) belongs to.
    contexts: HashMap<BrowsingContextId, BrowsingContextId>,
    /// The document each browsing context shows.
    shown: HashMap<BrowsingContextId, PipelineId>,
    /// The frames of pages that were left: Servo keeps pages to go back to.
    left: HashMap<PipelineId, Vec<(BrowsingContextId, PipelineId)>>,
    requests: HashMap<Uuid, Request>,
    next: u64,
    /// The tab the panel shows.
    open: Option<BrowsingContextId>,
    paused: Option<PipelineId>,
    news: Vec<Value>,
    wake: Option<Box<dyn Fn() + Send>>,
    questions: Option<Sender<Question>>,
    /// The panel's own web view: nothing of it is kept.
    panel: Option<BrowsingContextId>,
}

type Question = Box<dyn FnOnce() + Send>;

static STATE: Mutex<Option<State>> = Mutex::new(None);

struct Locked(MutexGuard<'static, Option<State>>);

impl std::ops::Deref for Locked {
    type Target = State;
    fn deref(&self) -> &State {
        self.0.as_ref().unwrap()
    }
}

impl std::ops::DerefMut for Locked {
    fn deref_mut(&mut self) -> &mut State {
        self.0.as_mut().unwrap()
    }
}

fn state() -> Locked {
    let mut s = STATE.lock().unwrap_or_else(|e| e.into_inner());
    s.get_or_insert_default();
    Locked(s)
}

/// A pipeline as the panel and debugger.js name it.
fn name(p: PipelineId) -> String {
    format!("{},{}", p.namespace_id.0, p.index.0)
}

fn millis(t: SystemTime) -> u64 {
    t.duration_since(UNIX_EPOCH).unwrap_or_default().as_millis() as u64
}

impl State {
    fn tell(&mut self, news: Value) {
        self.news.push(news);
        if let Some(w) = &self.wake {
            w();
        }
    }

    /// The tab of a page, if it is known.
    fn tab_of(&self, p: PipelineId) -> Option<BrowsingContextId> {
        self.contexts.get(&self.pages.get(&p)?.context).copied()
    }

    fn page(&self, n: &str) -> Option<PipelineId> {
        self.pages.keys().copied().find(|p| name(*p) == n)
    }

    fn is_open(&self, tab: BrowsingContextId) -> bool {
        self.open == Some(tab)
    }

    fn log(&mut self, tab: BrowsingContextId, entry: Value) {
        let t = self.tabs.entry(tab).or_default();
        if t.console.len() >= CONSOLE_MAX {
            t.console.pop_front();
        }
        t.console.push_back(entry.clone());
        if self.is_open(tab) {
            self.tell(json!({"k": "console", "entries": [entry]}));
        }
    }

    /// The frames of a tab: the top document first.
    fn frames(&self, tab: BrowsingContextId) -> Value {
        let mut all: Vec<(bool, &PipelineId, &Page)> =
            self.shown.iter().filter(|(c, _)| self.contexts.get(c) == Some(&tab)).filter_map(|(c, p)| Some((*c != tab, p, self.pages.get(p)?))).collect();
        all.sort_by_key(|(frame, p, _)| (*frame, p.index.0));
        all.iter().map(|(frame, p, page)| json!({"page": name(**p), "url": page.url, "title": page.title, "frame": frame})).collect()
    }

    fn sources(&self, tab: BrowsingContextId) -> Value {
        let Some(t) = self.tabs.get(&tab) else { return json!([]) };
        t.sources.iter().enumerate().filter(|(_, s)| self.shown.values().any(|p| *p == s.page)).map(|(i, s)| json!({"n": i, "url": s.url, "inline": s.inline, "page": name(s.page)})).collect()
    }

    /// The top document's page goes: what belongs to it, too.
    fn leaves(&mut self, tab: BrowsingContextId) {
        let Some(t) = self.tabs.get_mut(&tab) else { return };
        if !t.keep_log {
            t.console.clear();
            let gone = std::mem::take(&mut t.requests);
            for r in gone {
                self.requests.remove(&r);
            }
        }
        if self.is_open(tab) {
            self.tell(json!({"k": "leaves"}));
        }
    }

    /// Nothing of ours may keep a page that was left in memory.
    fn let_go(&mut self, p: PipelineId, tab: BrowsingContextId) {
        let open = self.is_open(tab);
        if let Some(page) = self.pages.get_mut(&p) {
            page.html = None;
            if open {
                let _ = page.sender.send(DevtoolScriptControlMsg::WantsLiveNotifications(p, false));
                page.tell_debugger(p, r#"{"op":"forget"}"#);
            }
        }
        if let Some(t) = self.tabs.get_mut(&tab) {
            t.sources.iter_mut().filter(|s| s.page == p).for_each(|s| s.text = None);
        }
    }

    /// Another document is shown in `context`.
    fn arrives(&mut self, context: BrowsingContextId, p: PipelineId) {
        let Some(&tab) = self.contexts.get(&context) else { return };
        let old = self.shown.insert(context, p).filter(|o| *o != p);
        if let Some(o) = old.filter(|_| context == tab) {
            // The page that goes takes its frames with it; one that comes
            // back brings them.
            let frames: Vec<_> = self.shown.extract_if(|c, _| *c != tab && self.contexts.get(c) == Some(&tab)).collect();
            frames.iter().for_each(|(_, f)| self.let_go(*f, tab));
            if !frames.is_empty() {
                self.left.insert(o, frames);
            }
            for (c, f) in self.left.remove(&p).unwrap_or_default() {
                self.shown.insert(c, f);
                if let Some(page) = self.pages.get(&f).filter(|_| self.is_open(tab)) {
                    let _ = page.sender.send(DevtoolScriptControlMsg::WantsLiveNotifications(f, true));
                }
            }
        }
        if context == tab {
            let t = self.tabs.entry(tab).or_default();
            t.top = Some(p);
            t.sources.retain(|s| s.page == p || self.pages.get(&s.page).is_some_and(|g| g.context != context));
        }
        let open = self.is_open(tab);
        if let Some(page) = self.pages.get(&p).filter(|_| open) {
            let _ = page.sender.send(DevtoolScriptControlMsg::WantsLiveNotifications(p, true));
        }
        if let Some(o) = old {
            self.let_go(o, tab);
        }
        if open {
            let news = json!({"k": "frames", "frames": self.frames(tab), "top": context == tab});
            self.tell(news);
        }
    }

    fn network(&mut self, id: Uuid, e: NetworkEvent) {
        let tab = match &e {
            NetworkEvent::HttpRequest(r) | NetworkEvent::HttpRequestUpdate(r) => r.browsing_context_id,
            NetworkEvent::HttpResponse(r) => r.browsing_context_id,
            NetworkEvent::SecurityInfo(r) => r.browsing_context_id,
        };
        if self.panel == Some(tab) {
            return;
        }
        let open = self.is_open(tab);
        if !self.requests.contains_key(&id) {
            if !matches!(e, NetworkEvent::HttpRequest(_) | NetworkEvent::HttpRequestUpdate(_)) {
                return;
            }
            self.next += 1;
            self.requests.insert(id, Request { number: self.next, ..Default::default() });
            let t = self.tabs.entry(tab).or_default();
            t.requests.push_back(id);
            if t.requests.len() > NETWORK_MAX {
                let old = t.requests.pop_front().unwrap();
                self.requests.remove(&old);
            }
        }
        let r = self.requests.get_mut(&id).unwrap();
        let since = |t: Option<SystemTime>| t.and_then(|t| t.elapsed().ok()).map_or(0.0, |d| d.as_secs_f64() * 1000.0);
        let headers = |h: &http::HeaderMap| -> Value { h.iter().map(|(n, v)| json!([n.as_str(), String::from_utf8_lossy(v.as_bytes())])).collect() };
        r.info.insert("n".into(), json!(r.number));
        match e {
            NetworkEvent::HttpRequest(q) | NetworkEvent::HttpRequestUpdate(q) => {
                let start = *r.started.get_or_insert(q.started_date_time);
                r.info.insert("url".into(), json!(q.url.as_str()));
                r.info.insert("method".into(), json!(q.method.as_str()));
                r.info.insert("sent".into(), headers(&q.headers));
                r.info.insert("start".into(), json!(millis(start)));
                let kind = if q.is_xhr { "xhr".into() } else { format!("{:?}", q.destination).to_lowercase() };
                r.info.insert("kind".into(), json!(kind));
                if let Some(b) = q.body.filter(|b| !b.is_empty() && open) {
                    r.info.insert("posted".into(), json!(String::from_utf8_lossy(&b[..b.len().min(100_000)])));
                }
            }
            NetworkEvent::HttpResponse(a) => {
                r.info.insert("status".into(), json!(a.status.raw_code()));
                r.info.insert("text".into(), json!(String::from_utf8_lossy(a.status.message())));
                if let Some(h) = &a.headers {
                    let kind = h.get("content-type").map(|t| String::from_utf8_lossy(t.as_bytes()).into_owned());
                    r.info.insert("got".into(), headers(h));
                    r.info.insert("type".into(), json!(kind));
                }
                r.info.insert("cached".into(), json!(a.from_cache));
                if r.info.get("wait").is_none() {
                    r.info.insert("wait".into(), json!(since(r.started)));
                }
                if let Some(b) = a.body {
                    r.info.insert("time".into(), json!(since(r.started)));
                    r.info.insert("size".into(), json!(b.content_size));
                    r.info.insert("cut".into(), json!(b.truncated));
                    r.body = (open && !b.data.is_empty()).then(|| b.data[..].into());
                }
            }
            NetworkEvent::SecurityInfo(s) => {
                if let Some(s) = s.security_info {
                    let show = |v: Option<String>| v.map(|v| v.trim_matches('"').to_string());
                    r.info.insert(
                        "security".into(),
                        json!({
                            "state": format!("{:?}", s.state),
                            "protocol": show(s.protocol_version.and_then(|v| serde_json::to_string(&v).ok())),
                            "cipher": show(s.cipher_suite.and_then(|v| serde_json::to_string(&v).ok())),
                            "alpn": s.alpn_protocol,
                            "hsts": s.hsts,
                            "certificates": s.certificate_chain_der.len(),
                        }),
                    );
                }
            }
        }
        if open {
            let news = json!({"k": "net", "requests": [r.info.clone()]});
            self.tell(news);
            // Not too many bodies: the oldest go.
            let t = &self.tabs[&tab];
            let mut sum: usize = t.requests.iter().filter_map(|r| self.requests.get(r)?.body.as_ref().map(|b| b.len())).sum();
            for id in t.requests.clone() {
                if sum <= BODIES_MAX {
                    break;
                }
                if let Some(b) = self.requests.get_mut(&id).and_then(|r| r.body.take()) {
                    sum -= b.len();
                }
            }
        }
    }

    fn script(&mut self, m: ScriptToDevtoolsControlMsg) {
        use ScriptToDevtoolsControlMsg as M;
        match m {
            M::NewGlobal((context, p, worker, view), sender, info) => {
                let tab = view.into();
                if self.panel == Some(tab) {
                    return;
                }
                self.contexts.insert(context, tab);
                if worker.is_some() {
                    return;
                }
                self.pages.insert(p, Page { context, sender, url: info.url.to_string(), title: info.title, html: None });
            }
            M::Navigate(context, NavigationState::Start(_)) => {
                if self.contexts.get(&context) == Some(&context) {
                    self.leaves(context);
                }
            }
            M::Navigate(context, NavigationState::Stop(p, _)) => self.arrives(context, p),
            M::ConsoleAPI(p, m, worker) => {
                let Some(tab) = self.tab_of(p) else { return };
                let args: Vec<Value> = m
                    .arguments
                    .into_iter()
                    .map(|a| match a {
                        DebuggerValue::StringValue(s) => match s.strip_prefix('\u{1}') {
                            Some(v) => serde_json::from_str(v).unwrap_or(json!({"t": "undefined", "v": "(not readable)"})),
                            None => json!(s),
                        },
                        o => json!(format!("{o:?}")),
                    })
                    .collect();
                let f = m.fields;
                let stack: Vec<Value> = m.stacktrace.unwrap_or_default().iter().map(|s| json!({"name": s.function_name, "url": s.filename, "line": s.line_number, "column": s.column_number})).collect();
                self.log(tab, json!({"level": format!("{:?}", f.level).to_lowercase(), "args": args, "url": f.filename, "line": f.line_number, "column": f.column_number, "time": f.time_stamp, "stack": stack, "page": name(p), "worker": worker.is_some()}));
            }
            M::ClearConsole(p, _) => {
                if let Some(tab) = self.tab_of(p) {
                    self.tabs.entry(tab).or_default().console.clear();
                    if self.is_open(tab) {
                        self.tell(json!({"k": "clear"}));
                    }
                }
            }
            M::ReportPageError(p, e) => {
                if let Some(tab) = self.tab_of(p) {
                    self.log(tab, json!({"level": "error", "uncaught": true, "args": [e.error_message], "url": e.source_name, "line": e.line_number, "column": e.column_number, "time": e.time_stamp, "page": name(p)}));
                }
            }
            M::ReportCSSError(p, e) => {
                if let Some(tab) = self.tab_of(p) {
                    self.log(tab, json!({"level": "warn", "css": true, "args": [e.msg], "url": e.filename, "line": e.line, "column": e.column, "time": get_time_stamp(), "page": name(p)}));
                }
            }
            M::TitleChanged(p, t) => {
                if let Some(page) = self.pages.get_mut(&p) {
                    page.title = t;
                }
            }
            M::UpdateSourceContent(p, html) => {
                if let Some(page) = self.pages.get_mut(&p) {
                    page.html = Some(html.into());
                }
            }
            M::CreateSourceActor(_, p, s) => {
                let Some(tab) = self.tab_of(p).or(self.open) else { return };
                let t = self.tabs.entry(tab).or_default();
                let url = s.url.to_string();
                if s.inline && t.sources.iter().any(|o| o.page == p && o.url == url) {
                    return;
                }
                t.sources.push(Source { page: p, url, inline: s.inline, text: s.content.map(Into::into) });
                if self.is_open(tab) {
                    let news = json!({"k": "sources", "sources": self.sources(tab)});
                    self.tell(news);
                }
            }
            // (How debugger.js sends its news: see `push` there.)
            M::CreateObjectActor(reply, DebuggerValue::ObjectValue { class, .. }) => {
                let _ = reply.send(String::new());
                let Ok(mut v) = serde_json::from_str::<Value>(&class) else { return };
                if let Some(p) = v.get("pipeline") {
                    let n = format!("{},{}", p["namespaceId"], p["index"]);
                    let id = self.page(&n);
                    match v["k"].as_str() {
                        Some("paused") => self.paused = id,
                        Some("resumed") => self.paused = None,
                        _ => {}
                    }
                    v["page"] = json!(n);
                }
                self.tell(v);
            }
            M::DebuggerPause(..) | M::DomMutation(..) | M::FramerateTick(..) => {}
            M::CreateObjectActor(reply, _) | M::CreateFrameActor(reply, ..) | M::CreateEnvironmentActor(reply, ..) => drop(reply.send(String::new())),
        }
    }
}

/// Servo starts, and tells its news to the sender given back.
pub fn start_server(_: EmbedderProxy, _: ProfilerChan) -> Sender<DevtoolsControlMsg> {
    let (sender, receiver) = unbounded();
    let (questions, asked) = unbounded::<Question>();
    state().questions = Some(questions);
    let thread = |name: &str, f: Box<dyn FnOnce() + Send>| {
        std::thread::Builder::new().name(name.into()).spawn(f).expect("a thread for the developer tools");
    };
    // (Until Servo has dropped every sender: script threads do not expect
    // that sending fails.)
    thread(
        "Devtools",
        Box::new(move || {
            for m in receiver {
                match m {
                    DevtoolsControlMsg::FromScript(m) => state().script(m),
                    DevtoolsControlMsg::FromChrome(ChromeToDevtoolsControlMsg::NetworkEvent(id, e)) => state().network(id, e),
                    DevtoolsControlMsg::FromChrome(ChromeToDevtoolsControlMsg::CollectMemoryReport(c)) => c.send(ProcessReports::new(vec![])),
                    _ => {}
                }
            }
        }),
    );
    // Pages answer one question after the other.
    thread("DevtoolsQuestions", Box::new(move || asked.iter().for_each(|q| q())));
    sender
}

/// Show this tab. `wake` is called, from any thread, when there is news.
pub fn open(view: WebViewId, wake: impl Fn() + Send + 'static) {
    let tab = view.into();
    let mut s = state();
    let s = &mut *s;
    s.wake = Some(Box::new(wake));
    if s.open == Some(tab) {
        return;
    }
    s.leave_tab();
    s.open = Some(tab);
    for (c, p) in &s.shown {
        if s.contexts.get(c) == Some(&tab)
            && let Some(page) = s.pages.get(p)
        {
            let _ = page.sender.send(DevtoolScriptControlMsg::WantsLiveNotifications(*p, true));
        }
    }
    let t = s.tabs.entry(tab).or_default();
    let console = t.console.clone();
    let net: Vec<Value> = t.requests.iter().filter_map(|r| Some(Value::Object(s.requests.get(r)?.info.clone()))).collect();
    let news = json!({"k": "open", "frames": s.frames(tab), "sources": s.sources(tab), "console": console, "requests": net});
    s.tell(news);
}

impl State {
    /// The panel goes from its tab: its pages run free again.
    fn leave_tab(&mut self) {
        let Some(tab) = self.open.take() else { return };
        self.news.clear();
        for (c, p) in &self.shown {
            if self.contexts.get(c) == Some(&tab)
                && let Some(page) = self.pages.get(p)
            {
                let _ = page.sender.send(DevtoolScriptControlMsg::HighlightDomNode(*p, None));
                let _ = page.sender.send(DevtoolScriptControlMsg::WantsLiveNotifications(*p, false));
                page.tell_debugger(*p, r#"{"op":"close"}"#);
            }
        }
        // (After the debugger has let go, so that nothing stops it again.)
        if let Some(p) = self.paused.take()
            && let Some(page) = self.pages.get(&p)
        {
            let _ = page.sender.send(DevtoolScriptControlMsg::Resume(None, None));
        }
        if let Some(t) = self.tabs.get_mut(&tab) {
            t.sources.clear();
            // Objects the debugger held are gone: their texts stay.
            for e in &mut t.console {
                if let Some(args) = e.get_mut("args").and_then(Value::as_array_mut) {
                    args.iter_mut().filter_map(Value::as_object_mut).for_each(|a| drop(a.remove("id")));
                }
            }
            for r in &t.requests {
                if let Some(r) = self.requests.get_mut(r) {
                    r.body = None;
                }
            }
        }
    }
}

/// The panel is closed.
pub fn close() {
    let mut s = state();
    s.leave_tab();
    s.wake = None;
}

/// The panel itself is shown by this web view.
pub fn panel(view: WebViewId) {
    state().panel = Some(view.into());
    forget(view);
}

/// A page that is stopped in the debugger goes on.
pub fn resume() {
    let s = state();
    if let Some(p) = s.paused
        && let Some(page) = s.pages.get(&p)
    {
        page.tell_debugger(p, r#"{"op":"free"}"#);
        let _ = page.sender.send(DevtoolScriptControlMsg::Resume(None, None));
    }
}

/// A tab is closed.
pub fn forget(view: WebViewId) {
    let tab: BrowsingContextId = view.into();
    let mut s = state();
    let s = &mut *s;
    if s.open == Some(tab) {
        s.leave_tab();
    }
    if let Some(t) = s.tabs.remove(&tab) {
        t.requests.iter().for_each(|r| drop(s.requests.remove(r)));
    }
    let contexts = &s.contexts;
    s.pages.retain(|_, p| contexts.get(&p.context) != Some(&tab));
    s.shown.retain(|c, _| contexts.get(c) != Some(&tab));
    let pages = &s.pages;
    s.left.retain(|p, _| pages.contains_key(p));
    s.contexts.retain(|_, t| *t != tab);
}

/// The news since the last call.
pub fn take() -> Vec<Value> {
    std::mem::take(&mut state().news)
}

/// The document a tab shows.
pub fn top_page(view: WebViewId) -> Option<String> {
    state().tabs.get(&view.into()).and_then(|t| t.top).map(name)
}

/// A pipeline's name for [`ask`].
pub fn page_name(p: PipelineId) -> String {
    name(p)
}

/// A question of the panel, `{n, c, page, ...}`; the answer comes as news,
/// `{n, r}` or `{n, e}`.
pub fn ask(q: Value) {
    // What the thread of the questions may be waiting for.
    if q["c"] == "resume" {
        let s = state();
        if let Some(page) = s.paused.and_then(|p| s.pages.get(&p)) {
            let how = q["how"].as_str().map(str::to_string);
            let _ = page.sender.send(DevtoolScriptControlMsg::Resume(how, None));
        }
        return;
    }
    let questions = state().questions.clone();
    let Some(questions) = questions else { return };
    let _ = questions.send(Box::new(move || {
        let n = q["n"].clone();
        let news = match answer(&q) {
            Ok(r) => json!({"n": n, "r": r}),
            Err(e) => json!({"n": n, "e": e}),
        };
        let mut s = state();
        if s.open.is_some() {
            s.tell(news);
        }
    }));
}

type Answer = Result<Value, String>;

/// Ask a page something and wait for the answer. (The lock is not held
/// meanwhile: the page sends us news.)
fn page_says<T>(p: PipelineId, m: impl FnOnce(GenericSender<T>) -> DevtoolScriptControlMsg) -> Result<T, String>
where
    T: for<'de> serde::Deserialize<'de> + serde::Serialize,
{
    let (tx, rx) = generic_channel::channel().ok_or("no channel")?;
    let sender = state().pages.get(&p).map(|p| p.sender.clone()).ok_or("this page is not there any more")?;
    sender.send(m(tx)).map_err(|_| "this page is not there any more")?;
    match rx.try_recv_timeout(PATIENCE) {
        Ok(r) => Ok(r),
        Err(_) => {
            // (Servo ends with a panic if a late answer has no receiver.)
            std::mem::forget(rx);
            Err("the page does not answer: its scripts are busy".into())
        }
    }
}

fn node_json(n: &NodeInfo) -> Value {
    json!({
        "id": n.unique_id, "type": n.node_type, "name": n.node_name, "value": n.node_value,
        "children": n.num_children, "attrs": n.attrs.iter().map(|a| json!([a.name, a.value])).collect::<Vec<_>>(),
        "hidden": !n.is_displayed, "display": n.display, "events": n.has_event_listeners,
        "doctype": n.doctype_name, "shadow": n.shadow_root_mode.as_ref().map(|m| m.to_string()),
    })
}

fn styles(l: &[NodeStyle]) -> Value {
    l.iter().map(|s| json!([s.name, s.value, s.priority])).collect()
}

fn answer(q: &Value) -> Answer {
    use DevtoolScriptControlMsg as M;
    let text = |k: &str| q[k].as_str().unwrap_or("").to_string();
    let tab = state().open.ok_or("closed")?;
    let c = text("c");
    // What is known here.
    match c.as_str() {
        "source" => {
            let s = state();
            let t = s.tabs.get(&tab).ok_or("no such source")?;
            let src = t.sources.get(q["source"].as_u64().unwrap_or(u64::MAX) as usize).ok_or("no such source")?;
            let t = src.text.clone().or_else(|| s.pages.get(&src.page)?.html.clone());
            return t.map(|t| json!(&*t)).ok_or("its text is not there: load the page again".into());
        }
        "body" => {
            let s = state();
            let n = q["request"].as_u64();
            let r = s.requests.values().find(|r| Some(r.number) == n).ok_or("this request is not kept any more")?;
            return Ok(match &r.body {
                None => Value::Null,
                Some(b) => match std::str::from_utf8(b) {
                    Ok(t) => json!({"text": t}),
                    Err(e) if e.valid_up_to() + 4 > b.len() => json!({"text": String::from_utf8_lossy(b)}),
                    Err(_) => json!({"base64": base64(b)}),
                },
            });
        }
        "keep" => {
            state().tabs.entry(tab).or_default().keep_log = q["on"] == true;
            return Ok(Value::Null);
        }
        "document" => {
            state().tell(json!({"k": "html"}));
            return Ok(Value::Null);
        }
        "clear" => {
            let mut s = state();
            let s = &mut *s;
            let t = s.tabs.entry(tab).or_default();
            if q["what"] == "net" {
                std::mem::take(&mut t.requests).iter().for_each(|r| drop(s.requests.remove(r)));
            } else {
                t.console.clear();
            }
            return Ok(Value::Null);
        }
        _ => {}
    }
    let p = state().page(&text("page")).ok_or("this page is not there any more")?;
    let node = text("node");
    let gone = "this node is not there any more";
    Ok(match c.as_str() {
        "html" => json!(state().pages.get(&p).and_then(|p| p.html.clone()).as_deref()),
        "root" => node_json(&page_says(p, |r| M::GetRootNode(p, r))?.ok_or(gone)?),
        "children" => page_says(p, |r| M::GetChildren(p, node, r))?.ok_or(gone)?.iter().map(node_json).collect(),
        // (An answer, and news of its own: the browser asks this.)
        "inspect" => {
            let path = page_says(p, |r| M::GetXPath(p, "rs2:context-menu".into(), r))?;
            state().tell(json!({"k": "inspect", "page": name(p), "path": path}));
            Value::Null
        }
        "at" => {
            let path = page_says(p, |r| M::GetXPath(p, format!("rs2:at:{},{}", q["x"], q["y"]), r))?;
            if q["chosen"] == true {
                let mut s = state();
                if let Some(page) = s.pages.get(&p) {
                    let _ = page.sender.send(M::HighlightDomNode(p, None));
                }
                s.tell(json!({"k": "inspect", "page": name(p), "path": path}));
            }
            Value::Null
        }
        "highlight" => {
            let s = state();
            let page = s.pages.get(&p).ok_or(gone)?;
            let _ = page.sender.send(M::HighlightDomNode(p, Some(node).filter(|n| !n.is_empty())));
            Value::Null
        }
        "attribute" => {
            let change = AttrModification { attribute_name: text("name"), new_value: q["value"].as_str().map(str::to_string) };
            let s = state();
            let page = s.pages.get(&p).ok_or(gone)?;
            let _ = page.sender.send(M::ModifyAttribute(p, node, vec![change]));
            Value::Null
        }
        "styles" => {
            let own = page_says(p, |r| M::GetAttributeStyle(p, node.clone(), r))?;
            let matched = page_says(p, |r| M::GetSelectors(p, node.clone(), r))?.unwrap_or_default();
            let sheets = page_says(p, |r| M::GetStyleSheets(p, r))?;
            let mut rules = Vec::new();
            let mut seen = HashSet::new();
            for m in matched {
                // (Servo lists a rule a second time for what is !important in it.)
                if !seen.insert(m.clone()) {
                    continue;
                }
                let body = page_says(p, |r| M::GetStylesheetStyle(p, node.clone(), m.clone(), r))?.unwrap_or_default();
                let sheet = sheets.get(m.stylesheet_index);
                let layers: Vec<String> = m.ancestor_data.iter().map(|AncestorData::Layer { value, .. }| value.clone().unwrap_or_default()).collect();
                rules.push(json!({"selector": m.selector, "sheet": m.stylesheet_index, "href": sheet.and_then(|s| s.href.clone()), "system": sheet.is_some_and(|s| s.system), "layers": layers, "body": styles(&body)}));
            }
            json!({"own": own.map(|o| styles(&o)), "rules": rules})
        }
        "computed" => page_says(p, |r| M::GetComputedStyle(p, node, r))?.map(|s| styles(&s)).ok_or(gone)?,
        "layout" => {
            let (l, auto) = page_says(p, |r| M::GetLayout(p, node, r))?.ok_or(gone)?;
            let mut v = serde_json::to_value(l).map_err(|e| e.to_string())?;
            v["auto"] = json!([auto.top, auto.right, auto.bottom, auto.left]);
            v
        }
        "listeners" => page_says(p, |r| M::GetEventListenerInfo(p, node, r))?.iter().map(|l| json!([l.event_type, l.capturing])).collect(),
        "setstyle" => {
            let change = RuleModification { type_: "set".into(), index: 0, name: text("name"), value: text("value"), priority: text("priority") };
            let s = state();
            let page = s.pages.get(&p).ok_or(gone)?;
            let _ = page.sender.send(M::ModifyRule(p, node, vec![change]));
            Value::Null
        }
        "sheets" => page_says(p, |r| M::GetStyleSheets(p, r))?.iter().map(|s| json!({"n": s.style_sheet_index, "url": s.href, "title": s.title, "rules": s.rule_count, "system": s.system})).collect(),
        "sheet" => json!(page_says(p, |r| M::GetStyleSheetText(p, q["sheet"].as_i64().unwrap_or(-1) as i32, r))?),
        "theme" => {
            let theme = match q["theme"].as_str() {
                Some("dark") => Some(embedder_traits::Theme::Dark),
                Some("light") => Some(embedder_traits::Theme::Light),
                _ => None,
            };
            let s = state();
            let page = s.pages.get(&p).ok_or(gone)?;
            let _ = page.sender.send(M::SimulateColorScheme(p, theme));
            Value::Null
        }
        // The rest is debugger.js's.
        _ => {
            let reply = page_says(p, |r| M::Eval(q["q"].to_string(), p, None, false, r))?;
            let DebuggerValue::StringValue(s) = reply.value else { return Err("no answer".into()) };
            let mut v: Value = serde_json::from_str(&s).map_err(|e| e.to_string())?;
            if let Some(e) = v["e"].as_str() {
                return Err(e.into());
            }
            v["r"].take()
        }
    })
}

fn base64(b: &[u8]) -> String {
    const A: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut s = String::with_capacity(b.len().div_ceil(3) * 4);
    for c in b.chunks(3) {
        let n = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
        for i in 0..4 {
            s.push(if i > c.len() { '=' } else { A[(n >> (18 - 6 * i)) as usize & 63] as char });
        }
    }
    s
}
