//! The panel of the developer tools (docs/SERVO.md, "Developer tools"): a
//! page of ours (tools/) in a web view of its own below the tab's page. It
//! asks by writing JSON to its console, which comes to [`ToolsDelegate`];
//! the engine's part is the crate `devtools`.

use super::*;
use serde_json::{Value, json};

const HEIGHT: i32 = 340;
/// The bar between the page and the panel.
pub const BAR: i32 = 6;

pub struct Tools {
    /// The panel's window, and the bar above it.
    pub pane: Pane,
    pub bar: HWND,
    height: Cell<i32>,
    web: RefCell<Option<WebView>>,
    context: OnceCell<Rc<gl::Context>>,
    pub dirty: Cell<bool>,
    /// Its page runs.
    ready: Cell<bool>,
    /// It is busy with what it was told last.
    telling: Rc<Cell<bool>>,
    news: RefCell<Vec<Value>>,
    /// Questions of ours for when the engine shows the tab.
    first: RefCell<Vec<Value>>,
    pub picking: Cell<bool>,
    view: RefCell<String>,
}

/// The engine has news.
static NEWS: AtomicBool = AtomicBool::new(false);

struct ToolsDelegate;

impl WebViewDelegate for ToolsDelegate {
    fn notify_new_frame_ready(&self, _: WebView) {
        if let Some(a) = app() {
            a.tools.dirty.set(true);
        }
    }
    fn notify_cursor_changed(&self, _: WebView, c: Cursor) {
        if let Some(a) = app() {
            a.cursor_changed(&a.tools.pane, c);
        }
    }
    fn notify_crashed(&self, _: WebView, reason: String, _: Option<String>) {
        println!("the developer tools crashed: {reason}");
        note(Action::Tools(r#"{"a":"close"}"#.into()));
    }
    fn request_navigation(&self, _: WebView, r: NavigationRequest) {
        if r.url.scheme() == "data" { r.allow() } else { r.deny() }
    }
    fn show_embedder_control(&self, v: WebView, c: EmbedderControl) {
        note(Action::Control(v, c));
    }
    fn hide_embedder_control(&self, _: WebView, id: EmbedderControlId) {
        note(Action::HideControl(id));
    }
    fn show_console_message(&self, _: WebView, level: ConsoleLogLevel, message: String) {
        if matches!(level, ConsoleLogLevel::Log) && message.starts_with('{') {
            note(Action::Tools(message));
        } else {
            println!("developer tools {level:?}: {message}");
        }
    }
}

impl Tools {
    pub fn new(pane: HWND, bar: HWND) -> Tools {
        Tools {
            pane: Pane::new(pane),
            bar,
            height: Cell::new(HEIGHT),
            web: RefCell::default(),
            context: OnceCell::new(),
            dirty: Cell::new(false),
            ready: Cell::new(false),
            telling: Rc::default(),
            news: RefCell::default(),
            first: RefCell::default(),
            picking: Cell::new(false),
            view: RefCell::new("elements".into()),
        }
    }

    pub fn web(&self) -> Option<WebView> {
        self.web.borrow().clone()
    }

    pub fn is_open(&self) -> bool {
        self.web.borrow().is_some()
    }

    pub fn paint(&self) {
        if let (Some(w), Some(c)) = (self.web(), self.context.get()) {
            w.paint();
            c.present();
        }
    }

    pub fn present(&self) {
        if let Some(c) = self.context.get().filter(|_| self.is_open()) {
            c.present();
        }
    }

    /// The panel's height in a window with this much room (0: closed).
    pub fn height(&self, room: i32) -> i32 {
        if self.is_open() { self.height.get().clamp(80, (room - 80).max(80)) } else { 0 }
    }
}

fn page() -> Url {
    let html = include_str!("../tools/tools.html").replace("/*CSS*/", include_str!("../tools/tools.css")).replace("/*JS*/", include_str!("../tools/tools.js"));
    data_url(&html)
}

fn size_of(h: HWND) -> PhysicalSize<u32> {
    let (w, h) = pm::size(h);
    PhysicalSize { width: w.max(1) as u32, height: h.max(1) as u32 }
}

impl App {
    /// Tell the panel, now or when it runs.
    pub fn tell_tools(&self, news: Value) {
        self.tools.news.borrow_mut().push(news);
        NEWS.store(true, Ordering::Relaxed);
        Waker.wake();
    }

    /// Ask the engine, now or when it shows the tab.
    fn ask_engine(&self, q: Value) {
        if self.tools.ready.get() { devtools::ask(q) } else { self.tools.first.borrow_mut().push(q) }
    }

    /// Open the panel, with this of its views if one is named.
    pub fn open_tools(&self, view: Option<&str>) {
        let t = &self.tools;
        if let Some(v) = view {
            *t.view.borrow_mut() = v.into();
        }
        if t.is_open() {
            self.tell_tools(json!({"k": "show", "view": *t.view.borrow()}));
        } else {
            // (A size first: the context is made for it.)
            let (w, h) = pm::size(self.client);
            pm::place(t.pane.hwnd, 0, self.status_height(), w, t.height.get().min(h));
            if t.context.get().is_none() {
                match gl::Context::new(size_of(t.pane.hwnd), Some(t.pane.hwnd)) {
                    Ok(c) => drop(t.context.set(Rc::new(c))),
                    Err(e) => {
                        self.modal(|| pm::message(self.frame, NAME, &format!("The developer tools cannot open:\n\n{e}"), MB_OK | MB_ICONHAND));
                        return;
                    }
                }
            }
            let web = WebViewBuilder::new(&self.servo(), t.context.get().unwrap().clone()).url(page()).delegate(Rc::new(ToolsDelegate)).clipboard_delegate(Rc::new(Delegate)).build();
            devtools::panel(web.id());
            web.show();
            *t.web.borrow_mut() = Some(web);
            t.telling.set(false);
            pm::show(t.bar, true);
            pm::show(t.pane.hwnd, true);
            self.layout();
        }
        unsafe { WinSetFocus(HWND_DESKTOP, t.pane.hwnd) };
    }

    pub fn close_tools(&self) {
        let t = &self.tools;
        let Some(web) = t.web.borrow_mut().take() else { return };
        t.ready.set(false);
        t.news.borrow_mut().clear();
        t.first.borrow_mut().clear();
        self.pick(false);
        devtools::close();
        self.debugging(false);
        drop(web);
        pm::show(t.bar, false);
        pm::show(t.pane.hwnd, false);
        self.layout();
        unsafe { WinSetFocus(HWND_DESKTOP, self.page.hwnd) };
    }

    /// Servo's own switches: what it does for the tools costs the pages
    /// speed and memory, so only while they are open.
    pub fn debugging(&self, on: bool) {
        let servo = self.servo();
        servo.set_preference("devtools_server_enabled", PrefValue::Bool(on));
        servo.set_preference("devtools_network_response_body_limit", PrefValue::Int(if on { 1 << 20 } else { 0 }));
    }

    /// The panel shows the current tab.
    pub fn tools_follow(&self) {
        if self.tools.ready.get()
            && let Some(t) = self.tab()
        {
            self.pick(false);
            devtools::open(t.id(), || {
                NEWS.store(true, Ordering::Relaxed);
                Waker.wake();
            });
        }
    }

    /// "Inspect" in a page's context menu.
    pub fn inspect(&self, page: devtools::PipelineId) {
        self.open_tools(Some("elements"));
        self.ask_engine(json!({"c": "inspect", "page": devtools::page_name(page)}));
    }

    pub fn page_source(&self) {
        self.open_tools(Some("sources"));
        self.ask_engine(json!({"c": "document"}));
    }

    /// Choose an element with the mouse, or not any more.
    pub fn pick(&self, on: bool) {
        if self.tools.picking.replace(on) != on {
            if !on {
                self.tell_tools(json!({"k": "unpick"}));
            }
            unsafe { WinSetPointer(HWND_DESKTOP, if on { WinQuerySysPointer(HWND_DESKTOP, SPTR_MOVE as LONG, 0) } else { self.page.cursor.get() }) };
        }
    }

    /// The mouse is over the page while an element is chosen.
    pub fn pick_at(&self, x: i32, y: i32, click: bool) {
        let Some(t) = self.tab() else { return };
        let Some(page) = devtools::top_page(t.id()) else { return self.pick(false) };
        let zoom = t.page_zoom();
        let (x, y) = (x as f32 / zoom, y as f32 / zoom);
        devtools::ask(json!({"c": "at", "page": page, "x": x, "y": y, "chosen": click}));
        if click {
            self.pick(false);
            unsafe { WinSetFocus(HWND_DESKTOP, self.tools.pane.hwnd) };
        }
    }

    pub fn drag_bar(&self, y: i32) {
        let room = self.page_room();
        self.tools.height.set((y - self.status_height()).clamp(80, (room - 80).max(80)));
        self.layout();
    }

    /// Give the panel its news.
    pub fn tools_turn(&self) {
        let t = &self.tools;
        if !t.ready.get() || t.telling.get() {
            return;
        }
        let Some(web) = t.web() else { return };
        if NEWS.swap(false, Ordering::Relaxed) {
            t.news.borrow_mut().extend(devtools::take());
        }
        if t.news.borrow().is_empty() {
            return;
        }
        let news = Value::Array(std::mem::take(&mut t.news.borrow_mut()));
        t.telling.set(true);
        let telling = t.telling.clone();
        web.evaluate_javascript(format!("R({news})"), move |r| {
            if let Err(e) = r {
                println!("developer tools: {e:?}");
            }
            telling.set(false);
            // (There may be more by now.)
            NEWS.store(true, Ordering::Relaxed);
            Waker.wake();
        });
    }

    /// What the panel asks for.
    pub fn tools_say(&self, message: &str) {
        let Ok(m) = serde_json::from_str::<Value>(message) else { return };
        if !self.tools.is_open() {
            return;
        }
        if m["c"].is_string() {
            return devtools::ask(m);
        }
        let text = |k: &str| m[k].as_str().unwrap_or("");
        match text("a") {
            "ready" => {
                self.debugging(true);
                self.tools.ready.set(true);
                self.tools_follow();
                self.tell_tools(json!({"k": "show", "view": *self.tools.view.borrow()}));
                self.tools.first.take().into_iter().for_each(devtools::ask);
            }
            "close" => self.close_tools(),
            "full" => self.fullscreen(self.full.get().is_none()),
            "view" => *self.tools.view.borrow_mut() = text("view").into(),
            "pick" => self.pick(m["on"] == true),
            "copy" => pm::set_clipboard(self.hab, Some(text("text"))),
            "tab" => {
                if let Some(u) = Url::parse(text("url")).ok().filter(|u| matches!(u.scheme(), "http" | "https" | "file" | "data")) {
                    self.open_tab(u);
                }
            }
            "cookies" => {
                let r = self.cookies(&m).map_or_else(|e| json!({"n": m["n"], "e": e}), |r| json!({"n": m["n"], "r": r}));
                self.tell_tools(r);
            }
            _ => {}
        }
    }

    fn cookies(&self, m: &Value) -> Result<Value, String> {
        let text = |k: &str| m[k].as_str().unwrap_or("");
        let url = Url::parse(text("url")).ok().filter(|u| matches!(u.scheme(), "http" | "https")).ok_or("This page can have no cookies.")?;
        let servo = self.servo();
        let sites = servo.site_data_manager();
        let list = sites.cookies_for_url(url.clone(), CookieSource::HTTP);
        let this = |c: &cookie::Cookie| c.name() == text("name") && (m["domain"].is_null() || c.domain().unwrap_or("") == text("domain") && c.path().unwrap_or("") == text("path"));
        let remove = |c: &cookie::Cookie<'static>| {
            let mut c = c.clone();
            c.set_max_age(cookie::time::Duration::ZERO);
            c.set_expires(cookie::time::OffsetDateTime::UNIX_EPOCH);
            sites.set_cookie_for_url(url.clone(), c, None);
        };
        match text("act") {
            "set" => {
                let mut c = list.iter().find(|c| this(c)).cloned().unwrap_or_else(|| cookie::Cookie::build((text("name").to_string(), "")).path("/").build());
                c.set_value(text("value").to_string());
                sites.set_cookie_for_url(url.clone(), c, None);
            }
            "remove" => list.iter().filter(|c| this(c)).for_each(remove),
            "clear" => list.iter().for_each(remove),
            _ => {}
        }
        Ok(sites
            .cookies_for_url(url.clone(), CookieSource::HTTP)
            .iter()
            .map(|c| {
                let ends = match c.expires_datetime() {
                    Some(t) => format!("{} {:02}:{:02}", t.date(), t.hour(), t.minute()),
                    None => "with the browser".into(),
                };
                let mut marks = Vec::new();
                if c.http_only() == Some(true) {
                    marks.push("HttpOnly".into());
                }
                if c.secure() == Some(true) {
                    marks.push("Secure".into());
                }
                if let Some(s) = c.same_site() {
                    marks.push(format!("SameSite={s}"));
                }
                json!([c.name(), c.value(), c.domain().unwrap_or(""), c.path().unwrap_or(""), ends, marks.join(" ")])
            })
            .collect())
    }
}

pub unsafe extern "C" fn bar_proc(h: HWND, m: ULONG, a: MPARAM, b: MPARAM) -> MRESULT {
    let def = || unsafe { WinDefWindowProc(h, m, a, b) };
    let Some(app) = app() else { return def() };
    let done = 1 as MRESULT;
    match m {
        WM_BUTTON1DOWN => {
            unsafe { WinSetCapture(HWND_DESKTOP, h) };
            done
        }
        WM_BUTTON1UP => {
            unsafe { WinSetCapture(HWND_DESKTOP, 0) };
            done
        }
        WM_MOUSEMOVE => {
            app.leave();
            unsafe {
                WinSetPointer(HWND_DESKTOP, WinQuerySysPointer(HWND_DESKTOP, SPTR_SIZENS as LONG, 0));
                if WinQueryCapture(HWND_DESKTOP) == h {
                    app.drag_bar(pm::pointer_in(app.client).y - BAR / 2);
                }
            }
            done
        }
        WM_ERASEBACKGROUND => MPVOID,
        WM_PAINT => unsafe {
            let hps = WinBeginPaint(h, 0, null_mut());
            let (w, hh) = pm::size(h);
            WinFillRect(hps, &mut RECTL { xLeft: 0, yBottom: 0, xRight: w, yTop: hh }, CLR_PALEGRAY);
            WinFillRect(hps, &mut RECTL { xLeft: 0, yBottom: hh - 1, xRight: w, yTop: hh }, CLR_DARKGRAY);
            WinEndPaint(hps);
            MPVOID
        },
        _ => def(),
    }
}
