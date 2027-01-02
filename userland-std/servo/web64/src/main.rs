//! WEB64.EXE: rs2's web browser for 64-bit machines: Servo in a
//! Presentation Manager window (docs/SERVO.md).
//!
//!   WEB64 [URL-or-file] [options]
//!
//!   --profile DIR    keep cookies, storage and settings there
//!   --ca FILE        trust the certificates in this PEM file, not Mozilla's
//!   --log            write Servo's log to the standard output (RS2_LOG=debug,
//!                    info, warn)
//!
//! The window's thread runs Servo's embedding side too: Servo's threads wake
//! it with WMU_WAKE, and `App::spin` lets Servo work. What Servo asks for
//! meanwhile (dialogs, new tabs...) is only noted ([`Action`]) and done after
//! it has returned, since a dialog runs the message loop, and so Servo, again.
//!
//! Keys: Ctrl+T new tab, Ctrl+W close it, Ctrl+Tab the next one, Ctrl+L or F6
//! the address, Alt+Left and Alt+Right back and forward, F5 or Ctrl+R reload,
//! Ctrl with + - 0 the size of things, F11 the whole screen. F12 or
//! Ctrl+Shift+I the developer tools, Ctrl+Shift+J their console, Ctrl+Shift+C
//! pick an element for them, Ctrl+U the page's source. Ctrl+D bookmarks the
//! page, Ctrl+Shift+O shows all bookmarks, Ctrl+H the pages visited.

mod bookmarks;
mod buttons;
mod download;
mod history;
mod icons;
mod keys;
mod pm;
mod scrollers;
mod tools;

use std::cell::{Cell, OnceCell, RefCell};
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::ptr::null_mut;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use dpi::PhysicalSize;
use os2::*;
use ::jsengine as _;
use rs2libc as _;
use servo::*;
use std::println;
use url::Url;

use bookmarks::Bookmarks;
use buttons::Icon;
use download::Download;
use embed::gl;
use history::History;
use pm::{Item, Low, high16, low16, send, z};
use scrollers::{Bar, Part, Scrolled};
use tools::Tools;

os2::app_type!(PM);
os2::resources!();

const NAME: &str = "Web Browser";

const ID_BACK: u16 = 101;
const ID_FORWARD: u16 = 102;
const ID_RELOAD: u16 = 103;
const ID_HOME: u16 = 104;
const ID_MENU: u16 = 105;
const ID_URL: u16 = 106;
const ID_VIEW: u16 = 107;
const ID_TABS: u16 = 108;
const ID_LIST: u16 = 109;
const ID_TIP: u16 = 110;
const ID_TOOLS: u16 = 111;
const ID_BAR: u16 = 112;
const ID_VBAR: u16 = 113;
const ID_HBAR: u16 = 114;

const ID_STAR: u16 = 115;
const ID_MARKS: u16 = 116;

const ID_CAMERA: u16 = 117;
const ID_LAMP: u16 = 118;

const IDM_NEW_TAB: u16 = 201;
const IDM_CLOSE_TAB: u16 = 202;
const IDM_SET_HOME: u16 = 203;
const IDM_DOWNLOADS: u16 = 204;
const IDM_CANCEL_DOWNLOADS: u16 = 205;
const IDM_LARGER: u16 = 206;
const IDM_SMALLER: u16 = 207;
const IDM_NORMAL: u16 = 208;
const IDM_CLEAR: u16 = 209;
const IDM_ABOUT: u16 = 210;
const IDM_FULL: u16 = 211;
const IDM_SAVE_PAGE: u16 = 212;
const IDM_TOOLS: u16 = 213;
const IDM_CONSOLE: u16 = 214;
const IDM_PICK: u16 = 215;
const IDM_SOURCE: u16 = 216;
const IDM_MARK_EDIT: u16 = 217;
const IDM_MARK_REMOVE: u16 = 218;
const IDM_MARKS_ALL: u16 = 219;
const IDM_MARKS_IMPORT: u16 = 220;
const IDM_MARKS_EXPORT: u16 = 221;
const IDM_HISTORY: u16 = 222;
/// The items of a page's context menu.
const IDM_CONTEXT: u16 = 1000;
const IDM_SAVE_LINK: u16 = 1900;
const IDM_SAVE_IMAGE: u16 = 1901;
const IDM_INSPECT: u16 = 1902;

/// Switches the cameras of a tab off, in the order of `Shown::cameras`.
const IDM_CAMERA: u16 = 3000;
const MENU_CAMERAS: usize = 30;

/// The bookmarks in their menu, in the order of `App::listed`.
const IDM_MARK: u16 = 4000;
/// More of one folder's are on the page of all.
const MENU_MARKS: usize = 30;

/// The rows of the page of history, and how many "More" adds.
const HISTORY_ROWS: usize = 300;

const WMU_WAKE: ULONG = WM_USER + 1;
/// A drop-down list closes (mp1: its choice counts).
const WMU_LIST: ULONG = WM_USER + 2;
/// A download has news.
const WMU_DOWNLOAD: ULONG = WM_USER + 3;
/// Another start of the program left an address in the `Letterbox`.
const WMU_OPEN: ULONG = WM_USER + 4;

const WM_RS2_WHEEL: ULONG = 0x0ff9;
const WM_RS2_HWHEEL: ULONG = 0x0ffa;

/// rs2's own system pointer, for links.
const SPTR_RS2_HAND: ULONG = 43;

const TIMER_MENU: ULONG = 1;
/// The page is being searched for elements that scroll: measure again.
const TIMER_MEASURE: ULONG = 2;

const TABS_H: i32 = 26;
const TOOLBAR_H: i32 = 36;
/// The scroll bars' width.
const SCROLL_W: i32 = 16;
const STATUS_H: i32 = 20;

/// What Servo asked for while it ran.
enum Action {
    NewView(WebView, CreateNewWebViewRequest),
    Control(WebView, EmbedderControl),
    HideControl(EmbedderControlId),
    Permission(WebView, PermissionRequest),
    Login(AuthenticationRequest),
    Closed(WebView),
    Crashed(WebView, String),
    Fullscreen(bool),
    Loaded(WebView),
    Download(Url),
    /// The page is Servo's notice that it cannot show this.
    Unshowable(WebView, Url),
    /// The developer tools' panel says something.
    Tools(String),
    /// A link of the page of bookmarks: "edit/3".
    Bookmark(WebView, String),
    /// One of the page of history.
    History(WebView, String),
    /// The view shows another address.
    Visit(WebView, Url),
    /// The page's title is known, or another.
    Titled(WebView),
}

/// A window that a web view is shown in: the page's or the tools'.
struct Pane {
    hwnd: HWND,
    cursor: Cell<HPOINTER>,
    buttons_down: Cell<u32>,
    inside: Cell<bool>,
}

impl Pane {
    fn new(hwnd: HWND) -> Pane {
        Pane { hwnd, cursor: Cell::new(pointer(Cursor::Default)), buttons_down: Cell::new(0), inside: Cell::new(false) }
    }
}

struct App {
    hab: HAB,
    frame: HWND,
    client: HWND,
    page: Pane,
    tools: Tools,
    strip: HWND,
    address: HWND,
    buttons: [HWND; 8],
    tip: HWND,
    /// Says that a camera is on while there is no toolbar.
    lamp: HWND,
    /// The page's scroll bars, down and across.
    bars: [HWND; 2],
    scroll: Cell<Scrolled>,
    /// The page has been asked how far it is scrolled; ask again after.
    measuring: Cell<bool>,
    measure_again: Cell<bool>,
    scroll_news: Cell<bool>,
    /// A scroll bar's slider is being dragged.
    dragging: Cell<bool>,
    /// The bars of elements in the page, the one under the mouse, and the
    /// one whose thumb is dragged: where the mouse took it (along the bar)
    /// and how far its element was scrolled then and is now.
    inner: RefCell<Vec<Bar>>,
    hot: Cell<Option<usize>>,
    grab: RefCell<Option<Grab>>,
    servo: RefCell<Option<Servo>>,
    context: OnceCell<Rc<gl::Context>>,
    tabs: RefCell<Vec<WebView>>,
    current: Cell<usize>,
    actions: RefCell<VecDeque<Action>>,
    /// Inside Servo: PM messages must not call it again.
    spinning: Cell<bool>,
    /// A dialog is open: the next one waits.
    modal: Cell<bool>,
    /// There is a new frame.
    dirty: Cell<bool>,
    chrome: Cell<bool>,
    shown: RefCell<Shown>,
    menu: RefCell<Option<(ContextMenu, HWND)>>,
    /// With the window of its page.
    list: RefCell<Option<(SelectElement, HWND, Vec<Option<usize>>, HWND)>>,
    tooltip: Cell<Option<EmbedderControlId>>,
    downloads: RefCell<Vec<Arc<Download>>>,
    full: Cell<Option<SWP>>,
    /// The page itself asked for the whole screen.
    page_full: Cell<bool>,
    letters: Option<Letterbox>,
    settings: RefCell<Settings>,
    bookmarks: RefCell<Bookmarks>,
    /// Those in the menu that was opened last.
    listed: RefCell<Vec<u32>>,
    history: RefCell<History>,
    /// What the page of history shows: pages with these words, so many.
    found: RefCell<String>,
    rows: Cell<usize>,
    /// In the links of our pages of bookmarks and history, which no other page knows.
    secret: String,
    ca: Option<String>,
}

/// What the window says now (what is the same is not set again).
#[derive(Default, PartialEq, Clone)]
struct Shown {
    title: String,
    url: String,
    status: String,
    back: bool,
    forward: bool,
    loading: bool,
    /// The page is a bookmark.
    marked: bool,
    /// With "is loading" and "has a camera on".
    tabs: Vec<(String, bool, bool)>,
    /// The tabs (Servo's ids) with a camera on, and what to say of each.
    cameras: Vec<(String, String)>,
    current: usize,
}

/// What a scroll bar's numbers are in pixels (they are 16-bit).
fn scroll_unit(total: f64) -> f64 {
    (total / 30000.0).ceil().max(1.0)
}

struct Grab {
    index: usize,
    bar: Bar,
    from: i32,
    at: f64,
    to: f64,
}

#[derive(Default)]
struct Settings {
    file: Option<PathBuf>,
    home: Option<String>,
    search: Option<String>,
    /// What sites' names for the cameras are made with (`capture::key`).
    cameras: Option<String>,
}

impl Settings {
    fn load(profile: Option<&Path>) -> Settings {
        let file = profile.map(|p| p.join("settings.txt"));
        let text = file.as_ref().and_then(|f| std::fs::read_to_string(f).ok()).unwrap_or_default();
        let get = |k: &str| text.lines().find_map(|l| l.split_once('=').filter(|(n, _)| n.trim() == k).map(|(_, v)| v.trim().to_string())).filter(|v| !v.is_empty());
        Settings { home: get("home"), search: get("search"), cameras: get("cameras"), file }
    }

    /// Cameras have the names that sites know from the last time, or new ones.
    fn name_cameras(&mut self) {
        let old = self.cameras.as_ref().and_then(|c| Some((u64::from_str_radix(c.get(..16)?, 16).ok()?, u64::from_str_radix(c.get(16..)?, 16).ok()?)));
        let key = old.unwrap_or_else(|| {
            use std::hash::{BuildHasher, RandomState};
            (RandomState::new().hash_one(0), RandomState::new().hash_one(1))
        });
        capture::set_key(key);
        if old.is_none() {
            self.cameras = Some(format!("{:016x}{:016x}", key.0, key.1));
            if let Err(e) = self.save() {
                println!("settings: {e}");
            }
        }
    }

    fn save(&self) -> std::io::Result<()> {
        let Some(f) = &self.file else { return Ok(()) };
        let mut t = String::new();
        for (k, v) in [("home", &self.home), ("search", &self.search), ("cameras", &self.cameras)] {
            if let Some(v) = v {
                t += &format!("{k}={v}\n");
            }
        }
        std::fs::write(f, t)
    }
}

thread_local! {
    static APP: OnceCell<&'static App> = const { OnceCell::new() };
    static ADDRESS_PROC: Cell<PFNWP> = const { Cell::new(None) };
    static LIST_PROC: Cell<PFNWP> = const { Cell::new(None) };
}

fn app() -> Option<&'static App> {
    APP.with(|a| a.get().copied())
}

// ---- Waking the window's thread ----

static WINDOW: AtomicU32 = AtomicU32::new(0);
static WOKEN: AtomicBool = AtomicBool::new(false);
/// A camera went on or off.
static CAMERAS: AtomicBool = AtomicBool::new(false);

#[derive(Clone)]
struct Waker;

impl EventLoopWaker for Waker {
    fn clone_box(&self) -> Box<dyn EventLoopWaker> {
        Box::new(Waker)
    }
    fn wake(&self) {
        // One message at a time; if the queue is full a later wake tries
        // again.
        if !WOKEN.swap(true, Ordering::SeqCst) && unsafe { WinPostMsg(WINDOW.load(Ordering::Relaxed), WMU_WAKE, MPVOID, MPVOID) } == 0 {
            WOKEN.store(false, Ordering::SeqCst);
        }
    }
}

// ---- What Servo tells and asks ----

struct Delegate;

fn note(a: Action) {
    if let Some(app) = app() {
        app.actions.borrow_mut().push_back(a);
    }
}

fn chrome_changed() {
    if let Some(app) = app() {
        app.chrome.set(true);
    }
}

impl WebViewDelegate for Delegate {
    fn notify_new_frame_ready(&self, _: WebView) {
        if let Some(a) = app() {
            a.dirty.set(true);
        }
    }
    fn notify_url_changed(&self, v: WebView, url: Url) {
        chrome_changed();
        note(Action::Visit(v, url));
    }
    fn notify_page_title_changed(&self, v: WebView, _: Option<String>) {
        chrome_changed();
        // (Before that the view may still have the last page's address.)
        if matches!(v.load_status(), LoadStatus::Complete) {
            note(Action::Titled(v));
        }
    }
    fn notify_status_text_changed(&self, _: WebView, _: Option<String>) {
        chrome_changed();
    }
    fn notify_history_changed(&self, _: WebView, _: Vec<Url>, _: usize) {
        chrome_changed();
    }
    fn notify_load_status_changed(&self, v: WebView, status: LoadStatus) {
        chrome_changed();
        if matches!(status, LoadStatus::HeadParsed | LoadStatus::Complete) {
            note(Action::Titled(v.clone()));
        }
        if matches!(status, LoadStatus::Complete) {
            note(Action::Loaded(v));
        }
    }
    fn notify_cursor_changed(&self, v: WebView, c: Cursor) {
        if let Some(a) = app()
            && a.tab().is_some_and(|t| t == v)
        {
            a.cursor_changed(&a.page, c);
        }
    }
    fn notify_closed(&self, v: WebView) {
        note(Action::Closed(v));
    }
    fn notify_crashed(&self, v: WebView, reason: String, trace: Option<String>) {
        println!("a page crashed: {reason} {}", trace.unwrap_or_default());
        note(Action::Crashed(v, reason));
    }
    fn notify_fullscreen_state_changed(&self, _: WebView, on: bool) {
        note(Action::Fullscreen(on));
    }
    fn request_navigation(&self, v: WebView, r: NavigationRequest) {
        if let Some(what) = r.url.as_str().strip_prefix("web64:") {
            if let Some(what) = app().and_then(|a| what.strip_prefix(&a.secret)) {
                let what = what.trim_start_matches('/');
                note(match what.strip_prefix("history/") {
                    Some(what) => Action::History(v, what.to_string()),
                    None => Action::Bookmark(v, what.to_string()),
                });
            }
            r.deny();
        } else if download::is_file(&r.url) {
            note(Action::Download(r.url.clone()));
            r.deny();
        } else {
            r.allow();
        }
    }
    fn request_create_new(&self, parent: WebView, r: CreateNewWebViewRequest) {
        note(Action::NewView(parent, r));
    }
    fn request_permission(&self, v: WebView, r: PermissionRequest) {
        note(Action::Permission(v, r));
    }
    fn request_authentication(&self, _: WebView, r: AuthenticationRequest) {
        note(Action::Login(r));
    }
    fn show_embedder_control(&self, v: WebView, c: EmbedderControl) {
        note(Action::Control(v, c));
    }
    fn hide_embedder_control(&self, _: WebView, id: EmbedderControlId) {
        note(Action::HideControl(id));
    }
    fn show_console_message(&self, _: WebView, level: ConsoleLogLevel, message: String) {
        log::info!("console {level:?}: {message}");
    }
}

impl ClipboardDelegate for Delegate {
    fn clear(&self, _: WebView) {
        if let Some(a) = app() {
            pm::set_clipboard(a.hab, None);
        }
    }
    fn get_text(&self, _: WebView, r: StringRequest) {
        match app().and_then(|a| pm::clipboard_text(a.hab)) {
            Some(t) => r.success(t),
            None => r.failure("no text on the clipboard".into()),
        }
    }
    fn set_text(&self, _: WebView, t: String) {
        if let Some(a) = app() {
            pm::set_clipboard(a.hab, Some(&t));
        }
    }
}

fn pointer(c: Cursor) -> HPOINTER {
    let id = match c {
        Cursor::Text | Cursor::VerticalText => SPTR_TEXT,
        Cursor::Wait | Cursor::Progress => SPTR_WAIT,
        Cursor::Move | Cursor::AllScroll | Cursor::Grab | Cursor::Grabbing => SPTR_MOVE,
        Cursor::NotAllowed | Cursor::NoDrop => SPTR_ILLEGAL,
        Cursor::EResize | Cursor::WResize | Cursor::EwResize | Cursor::ColResize => SPTR_SIZEWE,
        Cursor::NResize | Cursor::SResize | Cursor::NsResize | Cursor::RowResize => SPTR_SIZENS,
        Cursor::NeResize | Cursor::SwResize | Cursor::NeswResize => SPTR_SIZENESW,
        Cursor::NwResize | Cursor::SeResize | Cursor::NwseResize => SPTR_SIZENWSE,
        Cursor::Pointer => SPTR_RS2_HAND,
        _ => SPTR_ARROW,
    };
    unsafe { WinQuerySysPointer(HWND_DESKTOP, id as LONG, 0) }
}

// ---- Addresses ----

const SEARCH: &str = "https://duckduckgo.com/?q=";

/// What was typed, as a URL: an address, a file or words to look for.
fn parse_address(t: &str, search: &str) -> Option<Url> {
    let t = t.trim();
    if t.is_empty() {
        return None;
    }
    let b = t.as_bytes();
    if b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':' || b[0] == b'\\' {
        let p = std::fs::canonicalize(t).map(|p| p.display().to_string()).unwrap_or(t.into());
        let mut u = Url::parse("file:///").unwrap();
        u.set_path(&p.replace('\\', "/"));
        return Some(u);
    }
    if let Ok(u) = Url::parse(t)
        && (matches!(u.scheme(), "about" | "data" | "file" | "blob") || t.contains("://"))
    {
        return Some(u);
    }
    let host = t.split(['/', '?', '#']).next().unwrap_or("");
    let name = host.rsplit_once(':').filter(|(_, p)| p.parse::<u16>().is_ok()).map_or(host, |(h, _)| h);
    let here = name == "localhost" || name.parse::<std::net::IpAddr>().is_ok() || host.starts_with('[');
    if !t.contains(char::is_whitespace) && (here || name.contains('.') && !name.ends_with('.')) {
        return Url::parse(&format!("{}://{t}", if here { "http" } else { "https" })).ok();
    }
    let words: String = url::form_urlencoded::byte_serialize(t.as_bytes()).collect();
    Url::parse(&format!("{search}{words}")).ok()
}

fn escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

fn data_url(html: &str) -> Url {
    let mut s = String::from("data:text/html;charset=utf-8,");
    for b in html.bytes() {
        match b {
            b'%' | b'#' | b'&' | b'"' | b'+' | b'\\' | 0..=0x20 | 0x7f.. => s += &format!("%{b:02X}"),
            _ => s.push(b as char),
        }
    }
    Url::parse(&s).unwrap()
}

/// A page of ours.
fn page(title: &str, body: &str) -> Url {
    let html = format!(
        "<!DOCTYPE html><meta charset=utf-8><title>{}</title><style>body{{font:16px sans-serif;max-width:44em;margin:3em auto;padding:0 1em;color:#222;background:#f4f7fb}}h1{{color:#0b5cad;font-size:1.7em}}\
         input{{font:inherit;width:70%;padding:.5em;border:1px solid #99a;border-radius:6px}}button{{font:inherit;padding:.5em 1em}}a{{color:#0b5cad}}li{{margin:.4em 0}}kbd{{background:#fff;border:1px solid #bbc;border-radius:3px;padding:0 .3em}}</style>{body}",
        escape(title)
    );
    data_url(&html)
}

const START: &str = "Start";

fn start_page(search: &str) -> Url {
    // The search address as a form, if it is one with a query.
    let form = Url::parse(search)
        .ok()
        .and_then(|u| {
            let (name, _) = u.query_pairs().last()?;
            let name = escape(&name);
            let mut action = u.clone();
            action.set_query(None);
            Some(format!("<form action=\"{}\"><input name=\"{name}\" autofocus aria-label=Search> <button>Search</button></form>", escape(action.as_str())))
        })
        .unwrap_or_default();
    page(
        START,
        &format!(
            "<h1>Welcome to the web on rs2</h1>{form}<p>Type an address, a file name or words to look for in the field above.\
             <ul><li><kbd>Ctrl+T</kbd> opens a tab, <kbd>Ctrl+W</kbd> closes it, <kbd>Ctrl+Tab</kbd> goes to the next<li><kbd>Ctrl+L</kbd> goes to the address, <kbd>F5</kbd> loads the page again\
             <li><kbd>Alt+Left</kbd> and <kbd>Alt+Right</kbd> go back and forward<li><kbd>Ctrl</kbd> with <kbd>+</kbd>, <kbd>-</kbd> or <kbd>0</kbd> changes the size\
             <li><kbd>Ctrl+D</kbd> or the star makes the page a bookmark, <kbd>Ctrl+Shift+O</kbd> shows them all\
             <li><kbd>F12</kbd> opens the developer tools</ul>\
             <p><small>Pages are shown by <a href=\"https://servo.org/\">Servo</a>.</small>"
        ),
    )
}

impl App {
    fn servo(&self) -> Servo {
        self.servo.borrow().clone().unwrap()
    }
    fn context(&self) -> Rc<gl::Context> {
        self.context.get().unwrap().clone()
    }

    fn tab(&self) -> Option<WebView> {
        self.tabs.borrow().get(self.current.get()).cloned()
    }

    /// The web view in this window.
    fn web(&self, h: HWND) -> Option<WebView> {
        if h == self.tools.pane.hwnd { self.tools.web() } else { self.tab() }
    }
    fn pane(&self, h: HWND) -> &Pane {
        if h == self.tools.pane.hwnd { &self.tools.pane } else { &self.page }
    }
    fn pane_of(&self, v: &WebView) -> &Pane {
        if self.tools.web().is_some_and(|t| t == *v) { &self.tools.pane } else { &self.page }
    }

    fn cursor_changed(&self, p: &Pane, c: Cursor) {
        p.cursor.set(pointer(c));
        let on_bar = p.hwnd == self.page.hwnd && (self.hot.get().is_some() || self.grab.borrow().is_some());
        if p.inside.get() && !on_bar && !(self.tools.picking.get() && p.hwnd == self.page.hwnd) {
            unsafe { WinSetPointer(HWND_DESKTOP, p.cursor.get()) };
        }
    }

    fn search(&self) -> String {
        self.settings.borrow().search.clone().unwrap_or(SEARCH.into())
    }

    fn home(&self) -> Url {
        let home = self.settings.borrow().home.clone();
        home.and_then(|h| Url::parse(&h).ok()).unwrap_or_else(|| start_page(&self.search()))
    }

    fn view_size(&self) -> PhysicalSize<u32> {
        let (w, h) = pm::size(self.page.hwnd);
        PhysicalSize { width: w.max(1) as u32, height: h.max(1) as u32 }
    }

    // ---- Servo's turn ----

    fn spin(&self) {
        if self.spinning.replace(true) {
            return;
        }
        self.servo().spin_event_loop();
        self.spinning.set(false);
        // Dialogs among these run the message loop and come here again.
        while !self.modal.get() {
            let Some(a) = self.actions.borrow_mut().pop_front() else { break };
            self.act(a);
        }
        self.tools_turn();
        if self.dirty.replace(false) {
            self.paint();
            self.measure_again.set(true);
        }
        if self.measure_again.get() && !self.measuring.get() {
            self.measure_again.set(false);
            self.measure();
        }
        if self.scroll_news.replace(false) {
            self.show_scroll();
        }
        if self.tools.dirty.replace(false) {
            self.spinning.set(true);
            self.tools.paint();
            self.spinning.set(false);
        }
        if self.chrome.replace(false) | CAMERAS.swap(false, Ordering::SeqCst) {
            self.show_chrome();
        }
    }

    fn paint(&self) {
        if let Some(t) = self.tab() {
            self.spinning.set(true);
            t.paint();
            self.spinning.set(false);
            self.context().present();
        }
    }

    // ---- Scroll bars ----

    /// Ask the page how far it is scrolled (the answer comes in a later
    /// turn of Servo's).
    fn measure(&self) {
        let Some(t) = self.tab() else { return };
        self.measuring.set(true);
        let id = t.id();
        t.evaluate_javascript(scrollers::MEASURE, move |r| {
            let Some(a) = app() else { return };
            a.measuring.set(false);
            if a.tab().is_none_or(|t| t.id() != id) {
                a.measure_again.set(true);
                return;
            }
            let m = match &r {
                Ok(JSValue::String(s)) => scrollers::parse(s),
                _ => scrollers::Measured::default(),
            };
            if m.page != a.scroll.get() {
                a.scroll.set(m.page);
                a.scroll_news.set(true);
            }
            let changed = {
                let old = a.inner.borrow();
                old.len() != m.bars.len() || old.iter().zip(&m.bars).any(|(x, y)| x.track != y.track || x.clip != y.clip || x.at != y.at || x.max != y.max || x.thumb_colour != y.thumb_colour || x.track_colour != y.track_colour)
            };
            if changed {
                *a.inner.borrow_mut() = m.bars;
                a.scroll_news.set(true);
            }
            if m.scanning {
                unsafe { WinStartTimer(a.hab, a.client, TIMER_MEASURE, 150) };
            }
            Waker.wake();
        });
    }

    /// Draw the bars of elements over the page as they are now.
    fn show_inner(&self) {
        let grab = self.grab.borrow().as_ref().map(|g| (g.index, g.to));
        let patches = scrollers::overlay(&self.inner.borrow(), self.hot.get(), grab);
        let ctx = self.context();
        ctx.set_overlay(patches);
        ctx.present();
    }

    /// The mouse in the page: true if a bar of an element takes it.
    fn inner_mouse(&self, m: ULONG, x: i32, y: i32) -> bool {
        // (The thumb follows the mouse also off the bar.)
        let dragging = self.grab.borrow().as_ref().map(|g| (g.bar.down, g.from, g.at, g.bar.per_pixel(), g.bar.max));
        if let Some((down, from, at, per, max)) = dragging {
            let along = if down { y } else { x };
            let to = (at + (along - from) as f64 * per).clamp(0.0, max);
            let up = m == WM_BUTTON1UP;
            if m == WM_MOUSEMOVE || up {
                let script = {
                    let mut g = self.grab.borrow_mut();
                    let g = g.as_mut().unwrap();
                    g.to = to;
                    scrollers::scroll_script(&g.bar, if up { SB_SLIDERPOSITION } else { SB_SLIDERTRACK }, to)
                };
                if up {
                    self.grab.replace(None);
                    unsafe { WinSetCapture(HWND_DESKTOP, 0) };
                    self.measure_again.set(true);
                }
                if let (Some(t), Some(sc)) = (self.tab(), script) {
                    t.evaluate_javascript(sc, |_| {});
                }
                self.show_inner();
                unsafe { WinSetPointer(HWND_DESKTOP, WinQuerySysPointer(HWND_DESKTOP, SPTR_ARROW as LONG, 0)) };
                Waker.wake();
            }
            return true;
        }
        let found = scrollers::at(&self.inner.borrow(), x, y);
        let hot = found.map(|f| f.0);
        if self.hot.replace(hot) != hot {
            self.show_inner();
        }
        let Some((i, part)) = found else {
            if m == WM_MOUSEMOVE {
                // (Off a bar: the page's own pointer again.)
                if hot.is_none() && self.page.inside.get() {
                    unsafe { WinSetPointer(HWND_DESKTOP, self.page.cursor.get()) };
                }
            }
            return false;
        };
        unsafe { WinSetPointer(HWND_DESKTOP, WinQuerySysPointer(HWND_DESKTOP, SPTR_ARROW as LONG, 0)) };
        match m {
            WM_BUTTON1DOWN | WM_BUTTON1DBLCLK => {
                let bar = self.inner.borrow()[i].clone();
                unsafe {
                    WinSetFocus(HWND_DESKTOP, self.page.hwnd);
                }
                match part {
                    Part::Thumb if bar.max > 0.0 => {
                        unsafe { WinSetCapture(HWND_DESKTOP, self.page.hwnd) };
                        let from = if bar.down { y } else { x };
                        *self.grab.borrow_mut() = Some(Grab { index: i, from, at: bar.at, to: bar.at, bar });
                        self.show_inner();
                    }
                    Part::Thumb => {}
                    Part::Before | Part::After => {
                        let what = if part == Part::Before { SB_PAGEUP } else { SB_PAGEDOWN };
                        if let (Some(t), Some(sc)) = (self.tab(), scrollers::scroll_script(&bar, what, 0.0)) {
                            t.evaluate_javascript(sc, |_| {});
                            self.measure_again.set(true);
                            Waker.wake();
                        }
                    }
                }
                true
            }
            // (Moves go to the page too, which may follow the mouse, and a
            // release, which may end a press in the page.)
            _ => false,
        }
    }

    /// Show the scroll bars that the page needs, and where it is.
    fn show_scroll(&self) {
        self.show_inner();
        let s = self.scroll.get();
        let shown = [pm::visible(self.bars[0]), pm::visible(self.bars[1])];
        if shown != [s.down(), s.across()] {
            self.layout();
        }
        for (bar, on, at, total, window) in [(self.bars[0], s.down(), s.y, s.h, s.vh), (self.bars[1], s.across(), s.x, s.w, s.vw)] {
            if !on {
                continue;
            }
            let k = scroll_unit(total);
            let last = ((total - window) / k).round().max(0.0) as u16;
            if !self.dragging.get() {
                send(bar, SBM_SETSCROLLBAR, mpfromshort((at / k).round() as u16), mpfrom2short(0, last));
            }
            send(bar, SBM_SETTHUMBSIZE, mpfrom2short((window / k).round() as u16, (total / k).round() as u16), MPVOID);
        }
    }

    /// A scroll bar was used.
    fn scrolled(&self, down: bool, what: u32, at: i32) {
        let Some(t) = self.tab() else { return };
        let s = self.scroll.get();
        let (window, k) = if down { (s.vh, scroll_unit(s.h)) } else { (s.vw, scroll_unit(s.w)) };
        let step = match what {
            SB_LINEUP => Some(-40.0),
            SB_LINEDOWN => Some(40.0),
            SB_PAGEUP => Some(-(window - 40.0).max(40.0)),
            SB_PAGEDOWN => Some((window - 40.0).max(40.0)),
            _ => None,
        };
        let script = match (what, step) {
            (_, Some(d)) => {
                if down { format!("window.scrollBy(0,{d})") } else { format!("window.scrollBy({d},0)") }
            }
            (SB_SLIDERTRACK | SB_SLIDERPOSITION, _) => {
                self.dragging.set(what == SB_SLIDERTRACK);
                let to = at as f64 * k;
                if down { format!("window.scrollTo(scrollX,{to})") } else { format!("window.scrollTo({to},scrollY)") }
            }
            _ => {
                // (A click on the bar takes the focus: back to the page.)
                // What was measured while the slider was dragged is shown
                // now, and asked again.
                self.dragging.set(false);
                self.scroll_news.set(true);
                self.measure_again.set(true);
                unsafe { WinSetFocus(HWND_DESKTOP, self.page.hwnd) };
                Waker.wake();
                return;
            }
        };
        t.evaluate_javascript(script, |_| {});
        self.measure_again.set(true);
        Waker.wake();
    }

    /// Run a dialog: others wait until it is done.
    /// A menu or dialog comes up, which gets the mouse buttons' release
    /// in the page's place: end the page's hold on the mouse.
    fn let_go(&self) {
        for pane in [&self.page, &self.tools.pane] {
            let held = pane.buttons_down.replace(0);
            if held == 0 {
                continue;
            }
            unsafe { WinSetCapture(HWND_DESKTOP, 0) };
            let p = pm::pointer_in(pane.hwnd);
            let at = DevicePoint::new(p.x as f32, (pm::size(pane.hwnd).1 - 1 - p.y) as f32);
            for (n, b) in [(1, MouseButton::Primary), (2, MouseButton::Secondary), (4, MouseButton::Auxiliary)] {
                if held & n != 0 {
                    self.input(pane, InputEvent::MouseButton(MouseButtonEvent::new(MouseButtonAction::Up, b, at.into())));
                }
            }
        }
    }

    fn modal<T>(&self, f: impl FnOnce() -> T) -> T {
        self.let_go();
        self.modal.set(true);
        let r = f();
        self.modal.set(false);
        Waker.wake();
        r
    }

    fn act(&self, a: Action) {
        match a {
            Action::NewView(parent, r) => {
                let ctx = self.context();
                let v = r.builder(ctx).delegate(Rc::new(Delegate)).clipboard_delegate(Rc::new(Delegate)).build();
                let at = self.tabs.borrow().iter().position(|t| *t == parent).map_or(0, |i| i + 1);
                self.tabs.borrow_mut().insert(at, v);
                if at <= self.current.get() {
                    self.current.set(self.current.get() + 1);
                }
                self.select(at);
            }
            Action::Control(v, c) => self.control(v, c),
            Action::HideControl(id) => {
                log::info!("hide control {id:?}");
                if self.list.borrow().as_ref().is_some_and(|l| l.0.id() == id) {
                    self.close_list(false);
                }
                if self.tooltip.get() == Some(id) {
                    self.tooltip.set(None);
                    pm::show(self.tip, false);
                }
                let gone = self.menu.borrow().as_ref().is_some_and(|m| m.0.id() == id);
                if gone {
                    self.drop_menu();
                }
            }
            // (Servo says which tab asks, `capture` which page: the tab may
            // show another one by now.)
            Action::Permission(v, r) if matches!(r.feature(), PermissionFeature::Camera) => {
                let Some(page) = capture::asked(&v.id().to_string()) else { return r.deny() };
                // (Answered already, if it asked twice.)
                let yes = capture::allowed(&page).unwrap_or_else(|| {
                    let text = format!("{} wants to use the camera.\n\nAllow it? A site that may use it can switch it on again until the browser ends or you switch it off. The toolbar shows when a camera is on.", camera_site(&page));
                    let yes = self.modal(|| pm::message(self.frame, NAME, &text, MB_YESNO | MB_DEFBUTTON2 | MB_ICONQUESTION));
                    capture::answer(&page, yes);
                    yes
                });
                if yes { r.allow() } else { r.deny() }
            }
            Action::Permission(v, r) => {
                let what = match r.feature() {
                    PermissionFeature::Geolocation => "know where you are",
                    PermissionFeature::Notifications | PermissionFeature::Push => "show you notifications",
                    PermissionFeature::Microphone => "use the microphone",
                    PermissionFeature::PersistentStorage => "keep data on this computer for good",
                    _ => return r.deny(),
                };
                let text = format!("{} wants to {what}.\n\nAllow it?", site(&v));
                if self.modal(|| pm::message(self.frame, NAME, &text, MB_YESNO | MB_DEFBUTTON2 | MB_ICONQUESTION)) { r.allow() } else { r.deny() }
            }
            Action::Login(r) => {
                let host = r.url().host_str().unwrap_or("").to_string();
                let who = if r.for_proxy() { "The proxy server" } else { "The site" };
                let clear = if r.url().scheme() == "http" { "\nThe password will be sent without encryption." } else { "" };
                let text = format!("{who} {host} asks for a user name and a password.{clear}");
                if let Some(v) = self.modal(|| pm::ask(self.hab, self.frame, "Log in", &text, &[("User name:", "", false), ("Password:", "", true)])) {
                    r.authenticate(v[0].clone(), v[1].clone());
                }
            }
            Action::Closed(v) => {
                let at = self.tabs.borrow().iter().position(|t| *t == v);
                if let Some(i) = at {
                    self.forget(i);
                }
            }
            Action::Crashed(v, reason) => v.load(page("The page has crashed", &format!("<h1>The page has crashed</h1><p>{}<p>Reload it or go to another one.", escape(&reason)))),
            Action::Fullscreen(on) => {
                self.page_full.set(on);
                self.fullscreen(on);
            }
            Action::Loaded(v) => {
                if self.is_history_page(&v) {
                    return self.show_history_in(&v);
                }
                if self.is_marks_page(&v) {
                    // (Loaded again, or gone back to: as they are now.)
                    return self.show_marks_in(&v);
                }
                // Servo shows a notice in place of what it cannot show.
                let Some(url) = v.url().filter(|u| matches!(u.scheme(), "http" | "https")) else { return };
                let view = v.clone();
                v.evaluate_javascript("document.body && document.body.children.length == 1 ? document.body.textContent : ''", move |r| {
                    if matches!(&r, Ok(JSValue::String(t)) if t.starts_with("Unknown content type (")) {
                        note(Action::Unshowable(view, url));
                        Waker.wake();
                    }
                });
            }
            Action::Unshowable(v, url) => {
                if v.can_go_back() {
                    v.go_back(1);
                }
                self.download(url, None);
            }
            Action::Download(url) => self.download(url, None),
            Action::Tools(m) => self.tools_say(&m),
            Action::Bookmark(v, what) => self.marks_page_says(&v, &what),
            Action::History(v, what) => self.history_page_says(&v, &what),
            Action::Visit(v, url) => {
                // (The developer tools have a view, too.)
                if self.tabs.borrow().contains(&v)
                    && let Some(url) = history::address(&url)
                {
                    self.history.borrow_mut().visit(&now(), &url);
                }
            }
            Action::Titled(v) => {
                if self.tabs.borrow().contains(&v)
                    && let (Some(url), Some(title)) = (v.url().and_then(|u| history::address(&u)), v.page_title())
                {
                    self.history.borrow_mut().title(&url, &title);
                }
            }
        }
    }

    fn control(&self, v: WebView, c: EmbedderControl) {
        log::info!("control {:?}", c.id());
        match c {
            EmbedderControl::SimpleDialog(d) => {
                let title = if self.pane_of(&v).hwnd == self.page.hwnd { format!("{} says", site(&v)) } else { "Developer tools".into() };
                let text = d.message().to_string();
                match d {
                    SimpleDialog::Alert(d) => {
                        self.modal(|| pm::message(self.frame, &title, &text, MB_OK));
                        d.confirm();
                    }
                    SimpleDialog::Confirm(d) => {
                        if self.modal(|| pm::message(self.frame, &title, &text, MB_OKCANCEL | MB_ICONQUESTION)) { d.confirm() } else { d.dismiss() }
                    }
                    SimpleDialog::Prompt(mut d) => {
                        let value = d.current_value().to_string();
                        match self.modal(|| pm::ask(self.hab, self.frame, &title, &text, &[("", &value, false)])) {
                            Some(v) => {
                                d.set_current_value(&v[0]);
                                d.confirm();
                            }
                            None => d.dismiss(),
                        }
                    }
                }
            }
            EmbedderControl::FilePicker(mut p) => {
                let name = match p.filter_patterns() {
                    [one] => format!("*.{}", one.0.trim_start_matches('.')),
                    _ => "*".into(),
                };
                match self.modal(|| pm::file_dialog(self.frame, "Choose a file", &name, false)) {
                    Some(f) => {
                        p.select(&[PathBuf::from(f.replace('\\', "/"))]);
                        p.submit();
                    }
                    None => p.dismiss(),
                }
            }
            EmbedderControl::ColorPicker(mut p) => {
                let old = p.current_color().map_or("#000000".into(), |c| format!("#{:02x}{:02x}{:02x}", c.red, c.green, c.blue));
                let new = self.modal(|| pm::ask(self.hab, self.frame, "Choose a colour", "Red, green and blue, two digits each (00 to ff).", &[("Colour:", &old, false)]));
                if let Some(n) = new.and_then(|v| u32::from_str_radix(v[0].trim().trim_start_matches('#'), 16).ok()).filter(|n| *n <= 0xff_ffff) {
                    p.select(Some(RgbColor { red: (n >> 16) as u8, green: (n >> 8) as u8, blue: n as u8 }));
                }
                p.submit();
            }
            EmbedderControl::SelectElement(s) => self.open_list(s, self.pane_of(&v).hwnd),
            EmbedderControl::ContextMenu(m) => self.open_menu(m, self.pane_of(&v).hwnd == self.page.hwnd),
            EmbedderControl::Tooltip(t) => {
                pm::set_text(self.tip, &t.text.replace('\n', " "));
                let p = pm::pointer_in(self.client);
                let (w, _) = pm::size(self.client);
                let wide = (t.text.chars().count() as i32 * 8 + 10).min(w);
                pm::place(self.tip, p.x.min(w - wide).max(0), (p.y - 40).max(STATUS_H), wide, 20);
                unsafe { WinSetWindowPos(self.tip, HWND_TOP, 0, 0, 0, 0, SWP_ZORDER | SWP_SHOW) };
                self.tooltip.set(Some(t.id));
            }
            EmbedderControl::InputMethod(_) => {}
        }
    }

    // ---- The drop-down list of a <select> ----

    fn open_list(&self, s: SelectElement, pane: HWND) {
        self.close_list(false);
        let multiple = s.allow_select_multiple();
        let style = if multiple { LS_MULTIPLESEL } else { 0 } | LS_NOADJUSTPOS;
        let list = pm::child(self.client, WC_LISTBOX, "", style, ID_LIST as ULONG);
        let mut rows = Vec::new();
        let add = |label: &str| drop(send(list, LM_INSERTITEM, mpfromshort(LIT_END as u16), z(label).ptr()));
        for o in s.options() {
            match o {
                SelectElementOptionOrOptgroup::Option(o) => {
                    add(&o.label);
                    rows.push((!o.is_disabled).then_some(o.id));
                }
                SelectElementOptionOrOptgroup::Optgroup { label, options, .. } => {
                    add(label);
                    rows.push(None);
                    for o in options {
                        add(&format!("   {}", o.label));
                        rows.push((!o.is_disabled).then_some(o.id));
                    }
                }
            }
        }
        let chosen = s.selected_options();
        for (i, r) in rows.iter().enumerate() {
            if r.is_some_and(|r| chosen.contains(&r)) {
                send(list, LM_SELECTITEM, mpfromshort(i as u16), mpfromshort(1));
                send(list, LM_SETTOPINDEX, mpfromshort(i as u16), MPVOID);
            }
        }
        // Below the field, or above it where there is more room.
        let r = s.position();
        let (cw, _) = pm::size(self.client);
        let vh = pm::size(pane).1;
        let mut base = POINTL { x: 0, y: 0 };
        unsafe { WinMapWindowPoints(pane, self.client, &mut base, 1) };
        let below = vh - r.max.y;
        let up = below < 100 && r.min.y > below;
        let h = (rows.len() as i32 * 18 + 6).clamp(60, 300).min(if up { r.min.y } else { below.max(60) });
        let y = if up { vh - r.min.y } else { vh - r.max.y - h };
        let w = r.width().max(120).min(cw);
        pm::place(list, r.min.x.min(cw - w).max(0), base.y + y, w, h);
        LIST_PROC.set(unsafe { WinSubclassWindow(list, Some(list_proc)) });
        unsafe { WinSetWindowPos(list, HWND_TOP, 0, 0, 0, 0, SWP_ZORDER | SWP_SHOW) };
        *self.list.borrow_mut() = Some((s, list, rows, pane));
        unsafe { WinSetFocus(HWND_DESKTOP, list) };
    }

    fn close_list(&self, choose: bool) {
        let Some((mut s, list, rows, pane)) = self.list.borrow_mut().take() else { return };
        log::info!("list closed, {choose}");
        if choose {
            let mut chosen = Vec::new();
            let mut at = LIT_FIRST as i32;
            loop {
                at = send(list, LM_QUERYSELECTION, mpfromshort(at as u16), MPVOID) as usize as u16 as i16 as i32;
                if at < 0 {
                    break;
                }
                chosen.extend(rows.get(at as usize).copied().flatten());
                if !s.allow_select_multiple() {
                    break;
                }
            }
            if !chosen.is_empty() || s.allow_select_multiple() {
                s.select(chosen);
            }
        }
        unsafe {
            if WinQueryFocus(HWND_DESKTOP) == list {
                WinSetFocus(HWND_DESKTOP, pane);
            }
            WinDestroyWindow(list);
        }
        s.submit();
    }

    // ---- Menus ----

    fn open_menu(&self, m: ContextMenu, page: bool) {
        self.drop_menu();
        let mut items: Vec<Item> = m
            .items()
            .iter()
            .enumerate()
            .map(|(i, it)| match it {
                ContextMenuItem::Item { label, enabled, .. } => Item::Text(IDM_CONTEXT + i as u16, label, *enabled),
                ContextMenuItem::Separator => Item::Separator,
            })
            .collect();
        let e = m.element_info();
        if e.link_url.is_some() || e.image_url.is_some() {
            items.push(Item::Separator);
        }
        if e.link_url.is_some() {
            items.push(Item::Text(IDM_SAVE_LINK, "Save link as...", true));
        }
        if e.image_url.is_some() {
            items.push(Item::Text(IDM_SAVE_IMAGE, "Save picture as...", true));
        }
        if page {
            items.push(Item::Separator);
            if e.link_url.is_none() && e.image_url.is_none() {
                items.push(Item::Text(IDM_SAVE_PAGE, "Save page as...", self.can_save()));
            }
            items.push(Item::Text(IDM_SOURCE, "View page source\tCtrl+U", true));
            items.push(Item::Text(IDM_INSPECT, "Inspect", true));
        }
        self.let_go();
        let menu = pm::popup(self.client, pm::pointer_in(self.client), &items);
        drop(items);
        *self.menu.borrow_mut() = Some((m, menu));
    }

    fn drop_menu(&self) {
        // (Not within the `if`: destroying the window sends WM_MENUEND, which
        // looks at `menu`.)
        let old = self.menu.borrow_mut().take();
        if let Some((m, w)) = old {
            m.dismiss();
            unsafe { WinDestroyWindow(w) };
        }
    }

    fn menu_chosen(&self, id: u16) {
        let Some((m, w)) = self.menu.borrow_mut().take() else { return };
        let frame = m.id().pipeline_id;
        let e = m.element_info().clone();
        match id {
            IDM_SAVE_LINK | IDM_SAVE_IMAGE => {
                m.dismiss();
                if let Some(u) = if id == IDM_SAVE_LINK { e.link_url } else { e.image_url } {
                    self.download(u, None);
                }
            }
            IDM_INSPECT => {
                m.dismiss();
                self.inspect(frame);
            }
            _ => match m.items().get((id - IDM_CONTEXT) as usize) {
                Some(ContextMenuItem::Item { action, .. }) => {
                    let a = *action;
                    m.select(a);
                }
                _ => m.dismiss(),
            },
        }
        unsafe { WinDestroyWindow(w) };
    }

    /// Whether the page is one from the web, which can be saved.
    fn can_save(&self) -> bool {
        self.tab().and_then(|t| t.url()).is_some_and(|u| matches!(u.scheme(), "http" | "https"))
    }

    fn main_menu(&self) {
        let running = self.downloads.borrow().iter().any(|d| d.running());
        let many = self.tabs.borrow().len() > 1;
        let items = [
            Item::Text(IDM_NEW_TAB, "New tab\tCtrl+T", true),
            Item::Text(IDM_CLOSE_TAB, "Close tab\tCtrl+W", many),
            Item::Separator,
            Item::Text(IDM_MARKS_ALL, "All bookmarks\tCtrl+Shift+O", true),
            Item::Text(IDM_HISTORY, "History\tCtrl+H", true),
            Item::Text(IDM_SAVE_PAGE, "Save page as...", self.can_save()),
            Item::Text(IDM_DOWNLOADS, "Downloads", !self.downloads.borrow().is_empty()),
            Item::Text(IDM_CANCEL_DOWNLOADS, "Cancel downloads", running),
            Item::Separator,
            Item::Text(IDM_LARGER, "Larger\tCtrl+Plus", true),
            Item::Text(IDM_SMALLER, "Smaller\tCtrl+Minus", true),
            Item::Text(IDM_NORMAL, "Normal size\tCtrl+0", true),
            Item::Text(IDM_FULL, "Whole screen\tF11", true),
            Item::Separator,
            Item::Text(IDM_TOOLS, "Developer tools\tF12", true),
            Item::Text(IDM_CONSOLE, "JavaScript console\tCtrl+Shift+J", true),
            Item::Text(IDM_SOURCE, "View page source\tCtrl+U", true),
            Item::Separator,
            Item::Text(IDM_SET_HOME, "Make this the home page", true),
            Item::Text(IDM_CLEAR, "Clear browsing data...", true),
            Item::Separator,
            Item::Text(IDM_ABOUT, "About", true),
        ];
        self.toolbar_menu(4, &items);
    }

    /// The cameras that are on, to switch them off.
    fn camera_menu(&self) {
        let cameras = self.shown.borrow().cameras.clone();
        let names: Vec<String> = cameras.iter().take(MENU_CAMERAS).map(|(_, what)| format!("Switch off: {what}")).collect();
        let items: Vec<Item> = names.iter().zip(IDM_CAMERA..).map(|(n, id)| Item::Text(id, n, true)).collect();
        if !items.is_empty() {
            self.toolbar_menu(7, &items);
        }
    }

    /// A menu below one of the toolbar's buttons.
    fn toolbar_menu(&self, button: usize, items: &[Item]) {
        thread_local!(static OLD: Cell<HWND> = const { Cell::new(0) });
        let mut at = RECTL::default();
        unsafe {
            WinQueryWindowRect(self.buttons[button], &mut at);
            WinMapWindowPoints(self.buttons[button], self.client, (&raw mut at).cast(), 2);
        }
        let menu = pm::popup(self.client, POINTL { x: at.xLeft, y: at.yBottom }, items);
        let old = OLD.replace(menu);
        if old != 0 {
            unsafe { WinDestroyWindow(old) };
        }
    }

    // ---- Bookmarks ----

    /// Write them down after a change, and show it.
    fn marks_changed(&self) {
        let r = self.bookmarks.borrow().save();
        if let Err(e) = r {
            self.modal(|| pm::message(self.frame, NAME, &format!("The bookmarks could not be saved:\n\n{e}"), MB_OK | MB_ICONEXCLAMATION));
        }
        self.show_chrome();
        let tabs = self.tabs.borrow().clone();
        tabs.iter().filter(|t| self.is_marks_page(t)).for_each(|t| self.show_marks_in(t));
    }

    /// The star: make the page a bookmark, or ask what to do with it.
    fn star(&self) {
        let url = self.shown.borrow().url.clone();
        let old = self.bookmarks.borrow().find(&url).map(|b| b.id);
        if old.is_some() {
            return self.toolbar_menu(5, &[Item::Text(IDM_MARK_EDIT, "Edit bookmark...", true), Item::Text(IDM_MARK_REMOVE, "Remove bookmark", true)]);
        }
        if !bookmarks::allowed(&url) {
            return;
        }
        let title = self.tab().and_then(|t| t.page_title()).unwrap_or_default();
        let folders = self.bookmarks.borrow().folders()[1..].join(", ");
        let mut text = String::from("A folder is optional.");
        if !folders.is_empty() {
            text += &format!(" There are: {}.", folders.chars().take(200).collect::<String>());
        }
        if !self.bookmarks.borrow().kept() {
            text += "\nNo drive here can keep bookmarks: they last until the browser ends.";
        }
        if let Some(v) = self.modal(|| pm::ask(self.hab, self.frame, "Add bookmark", &text, &[("Name:", &title, false), ("Folder:", "", false)])) {
            self.bookmarks.borrow_mut().put(None, &v[0], &url, &v[1]);
            self.marks_changed();
        }
    }

    fn edit_mark(&self, id: u32) {
        let Some(b) = self.bookmarks.borrow().get(id).cloned() else { return };
        let fields = [("Name:", b.title.as_str(), false), ("Address:", b.url.as_str(), false), ("Folder:", b.folder.as_str(), false)];
        let Some(v) = self.modal(|| pm::ask(self.hab, self.frame, "Edit bookmark", "A bookmark without a folder is in the menu itself.", &fields)) else { return };
        // (Unchanged as it is; else as an address that is typed, no words to
        // look for.)
        let url = if v[1] == b.url { Some(b.url) } else { parse_address(&v[1], "none:").map(|u| u.to_string()).filter(|u| bookmarks::allowed(u)) };
        let Some(url) = url else {
            self.modal(|| pm::message(self.frame, NAME, &format!("This is not the address of a page:\n\n{}", v[1]), MB_OK | MB_ICONEXCLAMATION));
            return;
        };
        // (The dialog shows only what the code page has: a name or folder
        // that was not touched stays as it was.)
        let kept = |old: &str, new: &str| if pm::decode(&pm::encode(old)) == new { old.to_string() } else { new.to_string() };
        self.bookmarks.borrow_mut().put(Some(id), &kept(&b.title, &v[0]), &url, &kept(&b.folder, &v[2]));
        self.marks_changed();
    }

    fn remove_mark(&self, id: u32) {
        self.bookmarks.borrow_mut().remove(id);
        self.marks_changed();
    }

    /// The page shown is this bookmark.
    fn this_mark(&self) -> Option<u32> {
        self.bookmarks.borrow().find(&self.shown.borrow().url).map(|b| b.id)
    }

    fn marks_menu(&self) {
        let marks = self.bookmarks.borrow();
        let mut listed = Vec::new();
        // The rows (id in the menu, label) of each folder, "" first.
        let folders: Vec<(String, Vec<(u16, String)>)> = marks
            .folders()
            .into_iter()
            .map(|f| {
                let mut rows: Vec<(u16, String)> = marks
                    .within(&f)
                    .take(MENU_MARKS)
                    .map(|b| {
                        listed.push(b.id);
                        let label: String = if b.title.chars().count() > 50 { b.title.chars().take(48).chain("..".chars()).collect() } else { b.title.clone() };
                        (IDM_MARK + listed.len() as u16 - 1, label)
                    })
                    .collect();
                if marks.within(&f).nth(MENU_MARKS).is_some() {
                    rows.push((IDM_MARKS_ALL, "More...".into()));
                }
                (f, rows)
            })
            .take(MENU_MARKS)
            .collect();
        let page = bookmarks::allowed(&self.shown.borrow().url);
        let mut items = vec![
            Item::Text(ID_STAR, if self.shown.borrow().marked { "Edit this bookmark\tCtrl+D" } else { "Bookmark this page\tCtrl+D" }, page),
            Item::Text(IDM_MARKS_ALL, "All bookmarks\tCtrl+Shift+O", true),
            Item::Text(IDM_MARKS_IMPORT, "Import...", true),
            Item::Text(IDM_MARKS_EXPORT, "Export...", !marks.list.is_empty()),
        ];
        if !marks.list.is_empty() {
            items.push(Item::Separator);
        }
        for (name, rows) in folders.iter().skip(1) {
            items.push(Item::Sub(name, rows.iter().map(|(i, t)| Item::Text(*i, t, true)).collect()));
        }
        items.extend(folders[0].1.iter().map(|(i, t)| Item::Text(*i, t, true)));
        *self.listed.borrow_mut() = listed;
        self.toolbar_menu(6, &items);
    }

    fn is_marks_page(&self, v: &WebView) -> bool {
        v.url().is_some_and(|u| u.scheme() == "data" && u.as_str().contains(&self.secret)) && !self.is_history_page(v)
    }

    /// The page of all bookmarks: its body.
    fn marks_body(&self) -> String {
        let marks = self.bookmarks.borrow();
        let link = |what: &str, text: &str| format!("<a class=act href=\"web64:{}/{what}\">{text}</a>", self.secret);
        let mut t = format!("<h1>Bookmarks</h1><p>{} {}", link("import", "Import..."), if marks.list.is_empty() { String::new() } else { link("export", "Export...") });
        if marks.list.is_empty() {
            t += "<p>There are none yet. The star beside the address, or <kbd>Ctrl+D</kbd>, makes one of the page that is shown.";
        }
        if !marks.kept() {
            t += "<p>No drive here can keep them: they last until the browser ends.";
        }
        for f in marks.folders() {
            if !f.is_empty() {
                t += &format!("<h2>{}</h2>", escape(&f));
            }
            t += "<ul>";
            for b in marks.within(&f) {
                // (A page like this one may not open files itself.)
                let href = if b.url.starts_with("http") { escape(&b.url) } else { format!("web64:{}/open/{}", self.secret, b.id) };
                t += &format!(
                    "<li><a href=\"{href}\">{}</a> {} {}<br><small>{}</small>",
                    escape(&b.title),
                    link(&format!("edit/{}", b.id), "Edit"),
                    link(&format!("remove/{}", b.id), "Remove"),
                    escape(&b.url.chars().take(100).collect::<String>())
                );
            }
            t += "</ul>";
        }
        t
    }

    fn marks_page(&self) -> Url {
        page("Bookmarks", &format!("<style>.act{{font-size:.8em;margin-left:.6em}}h2{{font-size:1.2em}}small{{color:#667}}</style><div id=all>{}</div>", self.marks_body()))
    }

    fn show_marks_in(&self, v: &WebView) {
        v.evaluate_javascript(format!("document.getElementById('all').innerHTML = {}", serde_json::Value::from(self.marks_body())), |_| {});
        Waker.wake();
    }

    fn marks_page_says(&self, v: &WebView, what: &str) {
        let (what, id) = what.split_once('/').unwrap_or((what, ""));
        let id = id.parse().unwrap_or(0);
        match what {
            "edit" => self.edit_mark(id),
            "remove" => self.remove_mark(id),
            "open" => {
                let url = self.bookmarks.borrow().get(id).and_then(|b| Url::parse(&b.url).ok());
                if let Some(u) = url {
                    v.load(u);
                }
            }
            "import" => self.import_marks(),
            "export" => self.export_marks(),
            _ => {}
        }
    }

    // ---- History ----

    fn is_history_page(&self, v: &WebView) -> bool {
        v.url().is_some_and(|u| u.scheme() == "data" && u.as_str().contains(&format!("{}/history/find", self.secret)))
    }

    /// The page of history, without the list, which comes when it is loaded.
    fn history_page(&self) -> Url {
        let s = &self.secret;
        page(
            "History",
            &format!(
                "<style>.act{{font-size:.8em;margin-left:.6em}}h2{{font-size:1.2em}}small{{color:#667}}time{{color:#667;margin-right:.6em}}li{{list-style:none}}ul{{padding:0}}</style>\
                 <h1>History</h1><form><input id=words aria-label=\"Words to look for\"> <button>Find</button></form>\
                 <script>document.forms[0].onsubmit=function(){{location.href='web64:{s}/history/find/'+encodeURIComponent(document.getElementById('words').value);return false}}</script><div id=all></div>"
            ),
        )
    }

    fn history_list(&self) -> String {
        let h = self.history.borrow();
        let found = self.found.borrow();
        let link = |what: &str, text: &str| format!("<a class=act href=\"web64:{}/history/{what}\">{text}</a>", self.secret);
        let mut t = String::new();
        if !h.kept() {
            t += "<p>No drive here can keep it: it lasts until the browser ends.";
        }
        if h.list.is_empty() {
            return t + "<p>No page has been visited yet.";
        }
        t += &format!("<p>{}", link("clear", "Clear history..."));
        if !found.trim().is_empty() {
            t += &format!(" {}<p>Pages with \"{}\":", link("find/", "Show all"), escape(&found));
        }
        let today = history::day(&now());
        let rows = self.rows.get();
        let mut last = "";
        let mut n = 0;
        for v in h.find(&found) {
            if n == rows {
                t += &format!("</ul><p>{}", link("more", "More..."));
                break;
            }
            n += 1;
            let (day, time) = (&v.time[..10], &v.time[11..16]);
            if day != last {
                let name = match today.zip(history::day(day)).map(|(t, d)| t - d) {
                    Some(0) => "Today, ",
                    Some(1) => "Yesterday, ",
                    _ => "",
                };
                t += &format!("{}<h2>{name}{day}</h2><ul>", if last.is_empty() { "" } else { "</ul>" });
                last = day;
            }
            let short: String = v.url.chars().take(100).collect();
            // (A page like this one may not open files itself.)
            let href = if v.url.starts_with("http") { escape(&v.url) } else { format!("web64:{}/history/open/{}", self.secret, v.id) };
            t += &format!(
                "<li><time>{time}</time><a href=\"{href}\">{}</a> {}<br><small>{}</small>",
                escape(if v.title.is_empty() { &short } else { &v.title }),
                link(&format!("remove/{}", v.id), "Remove"),
                escape(&short)
            );
        }
        if n == 0 {
            t += "<p>None.";
        }
        t
    }

    fn show_history_in(&self, v: &WebView) {
        v.evaluate_javascript(format!("document.getElementById('all').innerHTML = {}", serde_json::Value::from(self.history_list())), |_| {});
        Waker.wake();
    }

    fn history_changed(&self, r: std::io::Result<()>) {
        if let Err(e) = r {
            self.modal(|| pm::message(self.frame, NAME, &format!("The history could not be changed on the drive:\n\n{e}"), MB_OK | MB_ICONEXCLAMATION));
        }
        let tabs = self.tabs.borrow().clone();
        tabs.iter().filter(|t| self.is_history_page(t)).for_each(|t| self.show_history_in(t));
    }

    fn history_page_says(&self, v: &WebView, what: &str) {
        let (what, rest) = what.split_once('/').unwrap_or((what, ""));
        let id = rest.parse().unwrap_or(0);
        match what {
            "find" => {
                // (As a query's value, to have it decoded.)
                let words = url::form_urlencoded::parse(format!("q={rest}").as_bytes()).next().map(|(_, v)| v.into_owned());
                *self.found.borrow_mut() = words.unwrap_or_default();
                self.rows.set(HISTORY_ROWS);
                self.show_history_in(v);
            }
            "more" => {
                self.rows.set(self.rows.get() + HISTORY_ROWS);
                self.show_history_in(v);
            }
            "open" => {
                let url = self.history.borrow().get(id).and_then(|o| Url::parse(&o.url).ok());
                if let Some(u) = url {
                    v.load(u);
                }
            }
            "remove" => {
                let r = self.history.borrow_mut().remove(id);
                self.history_changed(r);
            }
            "clear" => {
                if self.modal(|| pm::message(self.frame, NAME, "Forget all pages that were visited?", MB_OKCANCEL | MB_ICONQUESTION)) {
                    let r = self.history.borrow_mut().clear();
                    self.history_changed(r);
                    capture::forget_all();
                    let mut s = self.settings.borrow_mut();
                    s.cameras = None;
                    s.name_cameras();
                }
            }
            _ => {}
        }
    }

    fn import_marks(&self) {
        let Some(f) = self.modal(|| pm::file_dialog(self.frame, "Import another browser's bookmarks (HTML)", "*.htm*", false)) else { return };
        let text = match std::fs::read(f.replace('\\', "/")) {
            Ok(t) => {
                let n = self.bookmarks.borrow_mut().merge(bookmarks::parse(&String::from_utf8_lossy(&t)));
                if n > 0 {
                    self.marks_changed();
                }
                match n {
                    0 => "There were no new bookmarks in this file.".into(),
                    1 => "One bookmark was added.".into(),
                    n => format!("{n} bookmarks were added."),
                }
            }
            Err(e) => format!("{f}: {e}"),
        };
        self.modal(|| pm::message(self.frame, "Import bookmarks", &text, MB_OK));
    }

    fn export_marks(&self) {
        let Some(f) = self.modal(|| pm::file_dialog(self.frame, "Export bookmarks", bookmarks::FILE, true)) else { return };
        let r = self.bookmarks.borrow().export(Path::new(&f.replace('\\', "/")));
        if let Err(e) = r {
            self.modal(|| pm::message(self.frame, "Export bookmarks", &format!("{f}: {e}"), MB_OK | MB_ICONEXCLAMATION));
        }
    }

    // ---- Tabs ----

    fn open_tab(&self, url: Url) {
        let v = WebViewBuilder::new(&self.servo(), self.context()).url(url).delegate(Rc::new(Delegate)).clipboard_delegate(Rc::new(Delegate)).build();
        let at = if self.tabs.borrow().is_empty() { 0 } else { self.current.get() + 1 };
        self.tabs.borrow_mut().insert(at, v);
        self.select(at);
    }

    fn select(&self, i: usize) {
        self.close_list(false);
        let tabs = self.tabs.borrow().clone();
        let Some(new) = tabs.get(i) else { return };
        for t in tabs.iter().filter(|t| *t != new) {
            t.set_focused(false);
            t.hide();
        }
        self.current.set(i);
        self.inner.borrow_mut().clear();
        self.hot.set(None);
        self.grab.replace(None);
        self.context().set_overlay(Vec::new());
        self.measure_again.set(true);
        new.show();
        new.resize(self.view_size());
        new.set_focused(true);
        self.page.cursor.set(pointer(new.cursor()));
        self.dirty.set(true);
        self.tools_follow();
        self.show_chrome();
        Waker.wake();
    }

    /// The tab's page is gone (or going).
    fn forget(&self, i: usize) {
        let v = self.tabs.borrow_mut().remove(i);
        devtools::forget(v.id());
        capture::view_gone(&v.id().to_string());
        drop(v);
        let left = self.tabs.borrow().len();
        if left == 0 {
            return self.open_tab(self.home());
        }
        let c = self.current.get();
        self.select(if i < c || c >= left { c - 1 } else { c });
    }

    fn go(&self, url: Url) {
        if download::is_file(&url) {
            return self.download(url, None);
        }
        devtools::resume();
        if let Some(t) = self.tab() {
            t.load(url);
        }
        unsafe { WinSetFocus(HWND_DESKTOP, self.page.hwnd) };
    }

    // ---- Downloads ----

    fn download(&self, url: Url, file: Option<PathBuf>) {
        if !matches!(url.scheme(), "http" | "https") {
            self.modal(|| pm::message(self.frame, NAME, &format!("Only files from the web can be saved, not from {}:", url.scheme()), MB_OK | MB_ICONEXCLAMATION));
            return;
        }
        let name = download::file_name(&url);
        let dir = self.downloads.borrow().last().and_then(|d| d.file.parent().map(|p| p.display().to_string()));
        let suggestion = dir.map_or(name.clone(), |d| format!("{}/{name}", d.trim_end_matches('/')));
        let host = url.host_str().unwrap_or("").to_string();
        let Some(file) = file.or_else(|| self.modal(|| pm::file_dialog(self.frame, &format!("Save from {host}"), &suggestion, true)).map(|f| PathBuf::from(f.replace('\\', "/")))) else { return };
        let cookies: Vec<String> = self.servo().site_data_manager().cookies_for_url(url.clone(), CookieSource::HTTP).iter().map(|c| format!("{}={}", c.name(), c.value())).collect();
        let agent = pref!(user_agent);
        let d = download::start(url, file, cookies.join("; "), agent, self.ca.clone(), || {
            unsafe { WinPostMsg(WINDOW.load(Ordering::Relaxed), WMU_DOWNLOAD, MPVOID, MPVOID) };
        });
        self.downloads.borrow_mut().push(d);
        self.show_chrome();
    }

    fn downloads_page(&self) -> Url {
        let rows: String = self.downloads.borrow().iter().rev().map(|d| format!("<li><b>{}</b><br>{}<br><small>from {}</small>", escape(&d.describe()), escape(&d.file.display().to_string().replace('/', "\\")), escape(&d.url))).collect();
        page("Downloads", &format!("<h1>Downloads</h1><ul>{rows}</ul>"))
    }

    // ---- The window around the page ----

    fn status_height(&self) -> i32 {
        if self.full.get().is_some() { 0 } else { STATUS_H }
    }

    /// The height that the page and the tools share.
    fn page_room(&self) -> i32 {
        let bars = if self.full.get().is_some() { 0 } else { TABS_H + TOOLBAR_H };
        pm::size(self.client).1 - bars - self.status_height()
    }

    fn layout(&self) {
        let (w, h) = pm::size(self.client);
        if w <= 0 || h <= 0 {
            return;
        }
        let full = self.full.get().is_some();
        let top = if full { h } else { h - TABS_H - TOOLBAR_H };
        if !full {
            pm::place(self.strip, 0, h - TABS_H, w, TABS_H);
            let (bw, bh) = (34, TOOLBAR_H - 6);
            let mut x = 6;
            for &b in &self.buttons[..4] {
                pm::place(b, x, top + 3, bw, bh);
                x += bw + 2;
            }
            // The menu's, the bookmarks' and the star, from the right.
            let mut right = w - 4;
            let camera = !self.shown.borrow().cameras.is_empty();
            for i in [4, 6, 5].into_iter().chain(camera.then_some(7)) {
                right -= bw + 2;
                pm::place(self.buttons[i], right, top + 3, bw, bh);
            }
            pm::place(self.address, x + 8, top + 9, right - x - 16, TOOLBAR_H - 18);
        }
        for &c in self.buttons[..7].iter().chain([&self.strip, &self.address]) {
            pm::show(c, !full);
        }
        self.show_lamp();
        self.close_list(false);
        let mut low = self.status_height();
        if let Some(t) = self.tools.web() {
            let high = self.tools.height(top - low);
            pm::place(self.tools.pane.hwnd, 0, low, w, high);
            t.resize(PhysicalSize { width: w.max(1) as u32, height: high.max(1) as u32 });
            low += high;
            pm::place(self.tools.bar, 0, low, w, tools::BAR);
            low += tools::BAR;
        }
        // The scroll bars, right and below the page.
        let s = self.scroll.get();
        let (down, across) = (s.down(), s.across());
        let right = if down { w - SCROLL_W } else { w };
        if across {
            pm::place(self.bars[1], 0, low, right, SCROLL_W);
            low += SCROLL_W;
        }
        if down {
            pm::place(self.bars[0], right, low, SCROLL_W, top - low);
        }
        pm::show(self.bars[0], down);
        pm::show(self.bars[1], across);
        pm::place(self.page.hwnd, 0, low, right, top - low);
        if let Some(t) = self.tab() {
            t.resize(self.view_size());
            Waker.wake();
        }
        pm::invalidate(self.client);
    }

    /// Where it is seen that a camera is on: the toolbar's button, or a sign
    /// on the page where there is no toolbar.
    fn show_lamp(&self) {
        let on = !self.shown.borrow().cameras.is_empty();
        let full = self.full.get().is_some();
        pm::show(self.buttons[7], on && !full);
        if on && full {
            let (w, h) = pm::size(self.client);
            pm::place(self.lamp, w - 110, h - 30, 100, 20);
            unsafe { WinSetWindowPos(self.lamp, HWND_TOP, 0, 0, 0, 0, SWP_ZORDER | SWP_SHOW) };
        } else {
            pm::show(self.lamp, false);
        }
    }

    fn fullscreen(&self, on: bool) {
        match self.full.get() {
            None if on => unsafe {
                let mut old: SWP = std::mem::zeroed();
                WinQueryWindowPos(self.frame, &mut old);
                self.full.set(Some(old));
                let (w, h) = pm::size(HWND_DESKTOP);
                let mut r = RECTL { xLeft: 0, yBottom: 0, xRight: w, yTop: h };
                WinCalcFrameRect(self.frame, &mut r, 0);
                WinSetWindowPos(self.frame, HWND_TOP, r.xLeft, r.yBottom, r.xRight - r.xLeft, r.yTop - r.yBottom, SWP_MOVE | SWP_SIZE | SWP_ZORDER | SWP_ACTIVATE);
            },
            Some(old) if !on => {
                self.full.set(None);
                unsafe { WinSetWindowPos(self.frame, HWND_TOP, old.x, old.y, old.cx, old.cy, SWP_MOVE | SWP_SIZE) };
                if self.page_full.take()
                    && let Some(t) = self.tab()
                {
                    t.exit_fullscreen();
                }
            }
            _ => return,
        }
        self.layout();
    }

    fn now(&self) -> Shown {
        let tabs = self.tabs.borrow().clone();
        let name = |t: &WebView| t.page_title().filter(|s| !s.trim().is_empty()).or_else(|| t.url().map(|u| if u.scheme() == "data" { String::new() } else { plain(&u) })).unwrap_or_default();
        let busy = |t: &WebView| !matches!(t.load_status(), LoadStatus::Complete | LoadStatus::Stopped);
        let mut cameras: Vec<(String, String)> = capture::in_use().iter().map(|(p, camera)| (p.view.clone(), format!("{} ({camera})", camera_site(p)))).collect();
        cameras.dedup_by(|b, a| a.0 == b.0);
        let on = |t: &WebView| cameras.iter().any(|c| c.0 == t.id().to_string());
        let mut s = Shown { tabs: tabs.iter().map(|t| (name(t), busy(t), on(t))).collect(), current: self.current.get(), ..Default::default() };
        if let Some(t) = tabs.get(s.current) {
            let title = name(t);
            s.title = if title.is_empty() { NAME.into() } else { format!("{title} - {NAME}") };
            s.url = t.url().map(|u| plain(&u)).unwrap_or_default();
            if s.url.starts_with("data:") {
                s.url.clear();
            }
            s.marked = self.bookmarks.borrow().find(&s.url).is_some();
            s.back = t.can_go_back();
            s.forward = t.can_go_forward();
            s.loading = busy(t);
            let running: Vec<String> = self.downloads.borrow().iter().filter(|d| d.running()).map(|d| d.describe()).collect();
            let last = || self.downloads.borrow().last().map(|d| d.describe());
            s.status = t.status_text().filter(|s| !s.is_empty()).unwrap_or_else(|| {
                if s.loading {
                    format!("Loading {}...", s.url.chars().take(100).collect::<String>())
                } else if !running.is_empty() {
                    running.join("   ")
                } else {
                    last().unwrap_or_default()
                }
            });
        }
        if !cameras.is_empty() {
            // (Seen in the window list, too.)
            s.title = format!("(Camera on) {}", s.title);
        }
        s.cameras = cameras;
        s
    }

    fn show_chrome(&self) {
        let new = self.now();
        let old = self.shown.replace(new.clone());
        if new.title != old.title {
            pm::set_text(self.frame, &new.title);
        }
        // (Not what is being typed.)
        let typing = unsafe { WinQueryFocus(HWND_DESKTOP) } == self.address && pm::text(self.address) != old.url;
        if new.current != old.current || new.url != old.url && !typing {
            pm::set_text(self.address, &new.url);
        }
        if new.status != old.status {
            let mut r = RECTL { xLeft: 0, yBottom: 0, xRight: pm::size(self.client).0, yTop: STATUS_H };
            unsafe { WinInvalidateRect(self.client, &mut r, 0) };
        }
        if new.loading != old.loading {
            pm::set_text(self.buttons[2], if new.loading { "Stop" } else { "Reload" });
            buttons::set_icon(self.buttons[2], if new.loading { Icon::Stop } else { Icon::Reload });
        }
        if new.marked != old.marked {
            buttons::set_icon(self.buttons[5], if new.marked { Icon::StarFull } else { Icon::Star });
        }
        pm::enable(self.buttons[5], bookmarks::allowed(&new.url));
        pm::enable(self.buttons[0], new.back);
        pm::enable(self.buttons[1], new.forward);
        if new.cameras.is_empty() != old.cameras.is_empty() {
            self.layout();
        }
        if new.tabs != old.tabs || new.current != old.current {
            pm::invalidate(self.strip);
        }
    }

    // ---- Commands ----

    fn zoom(&self, by: Option<f32>) {
        if let Some(t) = self.tab() {
            t.set_page_zoom(by.map_or(1.0, |b| (t.page_zoom() * b).clamp(0.3, 5.0)));
        }
    }

    fn command(&self, id: u16) {
        let tab = self.tab();
        if matches!(id, ID_BACK | ID_FORWARD | ID_RELOAD) {
            devtools::resume();
        }
        match (id, tab) {
            (ID_BACK, Some(t)) if t.can_go_back() => drop(t.go_back(1)),
            (ID_FORWARD, Some(t)) if t.can_go_forward() => drop(t.go_forward(1)),
            (ID_RELOAD, Some(t)) => {
                if self.shown.borrow().loading {
                    t.evaluate_javascript("window.stop()", |_| {});
                } else {
                    t.reload();
                }
            }
            (ID_HOME, _) => self.go(self.home()),
            (ID_URL, _) => match parse_address(&pm::text(self.address), &self.search()) {
                Some(u) => self.go(u),
                None => return,
            },
            (ID_MENU, _) => self.main_menu(),
            (IDM_NEW_TAB, _) => {
                self.open_tab(self.home());
                unsafe { WinSetFocus(HWND_DESKTOP, self.address) };
            }
            (IDM_CLOSE_TAB, _) => self.forget(self.current.get()),
            (IDM_SET_HOME, Some(t)) => {
                self.settings.borrow_mut().home = t.url().filter(|u| u.scheme() != "data").map(|u| plain(&u));
                if let Err(e) = self.settings.borrow().save() {
                    println!("settings: {e}");
                }
            }
            (IDM_SAVE_PAGE, Some(t)) => {
                if let Some(u) = t.url() {
                    self.download(u, None);
                }
            }
            (IDM_DOWNLOADS, _) => self.open_tab(self.downloads_page()),
            (IDM_CANCEL_DOWNLOADS, _) => self.downloads.borrow().iter().for_each(|d| d.cancelled.store(true, Ordering::Relaxed)),
            (IDM_LARGER, _) => self.zoom(Some(1.1)),
            (IDM_SMALLER, _) => self.zoom(Some(1.0 / 1.1)),
            (IDM_NORMAL, _) => self.zoom(None),
            (IDM_FULL, _) => self.fullscreen(self.full.get().is_none()),
            (IDM_CLEAR, _) => {
                if self.modal(|| pm::message(self.frame, NAME, "Clear all cookies, stored data of sites, the cache and the history of visited pages?", MB_OKCANCEL | MB_ICONQUESTION)) {
                    let servo = self.servo();
                    let sites = servo.site_data_manager();
                    let all = StorageType::all();
                    let names: Vec<String> = sites.site_data(all).iter().map(|s| s.name()).collect();
                    sites.clear_site_data(&names.iter().map(String::as_str).collect::<Vec<_>>(), all);
                    sites.clear_cookies(None);
                    self.servo().network_manager().clear_cache();
                    let r = self.history.borrow_mut().clear();
                    self.history_changed(r);
                }
            }
            (IDM_ABOUT, _) => {
                let text = format!("{NAME} for rs2, {}\n\nPages are shown by Servo 0.9.0 (servo.org), scripts run in SpiderMonkey.\n\n{}", env!("CARGO_PKG_VERSION"), self.context().describe());
                self.modal(|| pm::message(self.frame, &format!("About {NAME}"), &text, MB_OK));
            }
            (IDM_TOOLS, _) if self.tools.is_open() => self.close_tools(),
            (IDM_TOOLS, _) => self.open_tools(None),
            (IDM_CONSOLE, _) => self.open_tools(Some("console")),
            (IDM_SOURCE, _) => self.page_source(),
            (IDM_PICK, _) => {
                if !self.tools.is_open() {
                    self.open_tools(Some("elements"));
                }
                self.pick(!self.tools.picking.get());
            }
            (ID_STAR, _) => self.star(),
            (ID_MARKS, _) => self.marks_menu(),
            (ID_CAMERA, _) => self.camera_menu(),
            (IDM_CAMERA..IDM_MARK, _) => {
                let view = self.shown.borrow().cameras.get((id - IDM_CAMERA) as usize).map(|c| c.0.clone());
                if let Some(v) = view {
                    capture::switch_off(&v);
                }
            }
            (IDM_MARK_EDIT, _) => {
                if let Some(id) = self.this_mark() {
                    self.edit_mark(id);
                }
            }
            (IDM_MARK_REMOVE, _) => {
                if let Some(id) = self.this_mark() {
                    self.remove_mark(id);
                }
            }
            (IDM_MARKS_ALL, _) => self.open_tab(self.marks_page()),
            (IDM_HISTORY, _) => {
                self.found.borrow_mut().clear();
                self.rows.set(HISTORY_ROWS);
                self.open_tab(self.history_page());
            }
            (IDM_MARKS_IMPORT, _) => self.import_marks(),
            (IDM_MARKS_EXPORT, _) => self.export_marks(),
            (IDM_MARK.., _) => {
                let id = self.listed.borrow().get((id - IDM_MARK) as usize).copied();
                let url = id.and_then(|i| self.bookmarks.borrow().get(i).and_then(|b| Url::parse(&b.url).ok()));
                if let Some(u) = url {
                    self.go(u);
                }
            }
            (IDM_CONTEXT.., _) => self.menu_chosen(id),
            _ => return,
        }
        Waker.wake();
    }

    /// The browser's own keys. True: it was one.
    fn shortcut(&self, mp1: MPARAM, mp2: MPARAM) -> bool {
        let (fl, vk) = (low16(mp1), high16(mp2));
        // (Digits and signs with Ctrl have no character: by the key then,
        // of the US keyboard and the number pad.)
        let ch = match ((low16(mp2) as u8 as char).to_ascii_lowercase(), (mp1 as usize >> 24) as u8) {
            ('\0', 0x0d | 0x4e) => '+',
            ('\0', 0x0c | 0x4a) => '-',
            ('\0', 0x0b | 0x52) => '0',
            (c, _) => c,
        };
        let (ctrl, alt, shift) = (fl & KC_CTRL != 0, fl & KC_ALT != 0, fl & KC_SHIFT != 0);
        let key = if fl & KC_VIRTUALKEY != 0 { vk } else { 0 };
        let focus = unsafe { WinQueryFocus(HWND_DESKTOP) };
        let edit = |a| if let Some(t) = self.web(focus) { drop(t.notify_input_event(InputEvent::EditingAction(a))) };
        let in_tools = focus == self.tools.pane.hwnd;
        let in_page = focus == self.page.hwnd || in_tools;
        let n = self.tabs.borrow().len();
        let id = match (key, ch) {
            (VK_F5, _) => ID_RELOAD,
            // (Steps into a function while the tools have stopped a page.)
            (VK_F11, _) if !in_tools || shift || ctrl => IDM_FULL,
            (VK_F12, _) => IDM_TOOLS,
            (0, 'i') if ctrl && shift => IDM_TOOLS,
            (0, 'j') if ctrl && shift => IDM_CONSOLE,
            (0, 'c') if ctrl && shift => IDM_PICK,
            (0, 'u') if ctrl && !alt => IDM_SOURCE,
            (0, 'd') if ctrl && !alt && !shift => ID_STAR,
            (0, 'o') if ctrl && shift => IDM_MARKS_ALL,
            (0, 'h') if ctrl && !alt && !shift => IDM_HISTORY,
            (VK_ESC, _) if self.tools.picking.get() => IDM_PICK,
            (VK_ESC, _) if self.full.get().is_some() => IDM_FULL,
            (VK_ESC, _) if in_page && !in_tools && self.shown.borrow().loading => ID_RELOAD,
            (VK_F6, _) => 0,
            (VK_LEFT, _) if alt => ID_BACK,
            (VK_RIGHT, _) if alt => ID_FORWARD,
            (VK_HOME, _) if alt => ID_HOME,
            (VK_TAB | VK_BACKTAB, _) if ctrl => {
                if fl & KC_KEYUP == 0 {
                    self.select((self.current.get() + if shift { n - 1 } else { 1 }) % n);
                }
                return true;
            }
            (VK_INSERT, _) if in_page && (ctrl || shift) => {
                if fl & KC_KEYUP == 0 {
                    edit(if ctrl { ClipboardAction::Copy } else { ClipboardAction::Paste });
                    Waker.wake();
                }
                return true;
            }
            (VK_F4, _) if ctrl => IDM_CLOSE_TAB,
            (0, 'c' | 'x' | 'v') if in_page && ctrl && !alt => {
                if fl & KC_KEYUP == 0 {
                    edit(match ch {
                        'c' => ClipboardAction::Copy,
                        'x' => ClipboardAction::Cut,
                        _ => ClipboardAction::Paste,
                    });
                    Waker.wake();
                }
                return true;
            }
            (0, 't') if ctrl => IDM_NEW_TAB,
            (0, 'w') if ctrl => IDM_CLOSE_TAB,
            (0, 'r') if ctrl => ID_RELOAD,
            (0, 'l') if ctrl => 0,
            (0, '+' | '=') if ctrl => IDM_LARGER,
            (0, '-') if ctrl => IDM_SMALLER,
            (0, '0') if ctrl => IDM_NORMAL,
            _ => return false,
        };
        if fl & KC_KEYUP == 0 {
            if id == 0 {
                unsafe { WinSetFocus(HWND_DESKTOP, self.address) };
                send(self.address, EM_SETSEL, mpfrom2short(0, 2000), MPVOID);
            } else {
                // (Not at once: the window may go while its key is handled.)
                unsafe { WinPostMsg(self.client, WM_COMMAND, mpfromshort(id), MPVOID) };
            }
        }
        true
    }

    fn input(&self, pane: &Pane, e: InputEvent) {
        if let Some(t) = self.web(pane.hwnd) {
            t.notify_input_event(e);
            // Not through a message: the page should answer first.
            self.spin();
        }
    }

    fn leave(&self) {
        buttons::leave();
        for p in [&self.page, &self.tools.pane] {
            self.leave_pane(p);
        }
    }

    fn leave_pane(&self, p: &Pane) {
        if p.hwnd == self.page.hwnd {
            // (Servo may not say so when the mouse has gone.)
            pm::show(self.tip, false);
        }
        if p.hwnd == self.page.hwnd && self.grab.borrow().is_none() && self.hot.take().is_some() {
            self.show_inner();
        }
        if p.inside.replace(false) {
            self.input(p, InputEvent::MouseLeftViewport(MouseLeftViewportEvent::default()));
        }
    }
}

/// Whose page it is, for dialogs.
fn site(v: &WebView) -> String {
    match v.url() {
        Some(u) => match u.host_str() {
            Some(h) if !h.is_empty() => h.to_string(),
            _ => "The page".into(),
        },
        None => "The page".into(),
    }
}

/// Who uses a camera or wants to.
fn camera_site(p: &capture::Page) -> String {
    let Some(site) = &p.site else { return "A page on this computer".into() };
    let u = Url::parse(site).ok();
    let port = u.as_ref().and_then(|u| u.port()).map(|p| format!(":{p}")).unwrap_or_default();
    u.as_ref().and_then(|u| u.host_str()).map_or(site.clone(), |h| format!("{h}{port}"))
}

/// PM has posted messages before keys, the mouse, painting and timers. Servo
/// wakes us for each picture of a film or camera, so where drawing one takes
/// longer than that, the rest would wait for ever: a few of them come first.
fn others_first() {
    let mut q = QMSG::default();
    for (first, last) in [(WM_MOUSEMOVE, WM_CHAR), (WM_PAINT, WM_TIMER)] {
        for _ in 0..20 {
            if unsafe { WinPeekMsg(0, &mut q, 0, first, last, PM_REMOVE) } == 0 {
                break;
            }
            unsafe { WinDispatchMsg(0, &mut q) };
        }
    }
}

// ---- Window procedures ----

unsafe extern "C" fn client_proc(h: HWND, m: ULONG, a: MPARAM, b: MPARAM) -> MRESULT {
    let def = || unsafe { WinDefWindowProc(h, m, a, b) };
    let Some(app) = app() else { return def() };
    match m {
        WMU_WAKE => {
            WOKEN.store(false, Ordering::SeqCst);
            others_first();
            app.spin();
        }
        WMU_LIST => {
            app.close_list(low16(a) != 0);
            Waker.wake();
        }
        WMU_DOWNLOAD => app.show_chrome(),
        WMU_OPEN => {
            if let Some(u) = app.letters.as_ref().and_then(|l| l.take()) {
                unsafe {
                    let mut p: SWP = std::mem::zeroed();
                    WinQueryWindowPos(app.frame, &mut p);
                    let back = if p.fl & SWP_MINIMIZE != 0 { SWP_RESTORE } else { 0 };
                    WinSetWindowPos(app.frame, HWND_TOP, 0, 0, 0, 0, SWP_ACTIVATE | SWP_ZORDER | SWP_SHOW | back);
                }
                let u = parse_address(&u, &app.search()).unwrap_or_else(|| app.home());
                if download::is_file(&u) { note(Action::Download(u)) } else { app.open_tab(u) }
                Waker.wake();
            }
        }
        WM_SIZE => app.layout(),
        WM_SETFOCUS if low16(b) != 0 => unsafe {
            WinSetFocus(HWND_DESKTOP, app.page.hwnd);
        },
        WM_COMMAND => app.command(low16(a) as u16),
        WM_VSCROLL | WM_HSCROLL => app.scrolled(m == WM_VSCROLL, high16(b), low16(b) as i16 as i32),
        WM_MENUEND if app.menu.borrow().is_some() => {
            // Its WM_COMMAND, if something was chosen, is still to come.
            unsafe { WinStartTimer(app.hab, h, TIMER_MENU, 300) };
        }
        WM_TIMER if low16(a) == TIMER_MEASURE => {
            unsafe { WinStopTimer(app.hab, h, TIMER_MEASURE) };
            app.measure_again.set(true);
            Waker.wake();
        }
        WM_TIMER if low16(a) == TIMER_MENU => {
            unsafe { WinStopTimer(app.hab, h, TIMER_MENU) };
            app.drop_menu();
            Waker.wake();
        }
        WM_MOUSEMOVE => {
            app.leave();
            return def();
        }
        WM_CLOSE => {
            let running = app.downloads.borrow().iter().any(|d| d.running());
            if !running || app.modal(|| pm::message(app.frame, NAME, "Files are still being saved. Stop that and end the browser?", MB_YESNO | MB_ICONQUESTION)) {
                unsafe { WinPostMsg(h, WM_QUIT, MPVOID, MPVOID) };
            }
        }
        WM_ERASEBACKGROUND => {}
        WM_PAINT => unsafe {
            let hps = WinBeginPaint(h, 0, null_mut());
            let (w, hh) = pm::size(h);
            let mut r = RECTL { xLeft: 0, yBottom: 0, xRight: w, yTop: hh };
            WinFillRect(hps, &mut r, CLR_PALEGRAY);
            if app.full.get().is_none() {
                // The toolbar, as light as the tab in front, a line below.
                let top = hh - TABS_H;
                WinFillRect(hps, &mut RECTL { xLeft: 0, yBottom: top - TOOLBAR_H, xRight: w, yTop: top }, CLR_WHITE);
                WinFillRect(hps, &mut RECTL { xLeft: 0, yBottom: top - TOOLBAR_H, xRight: w, yTop: top - TOOLBAR_H + 1 }, CLR_PALEGRAY);
            }
            let t = pm::encode(&app.shown.borrow().status);
            let mut r = RECTL { xLeft: 6, yBottom: 0, xRight: w - 6, yTop: STATUS_H };
            WinDrawText(hps, t.len() as LONG, Low::new(&t).ptr(), &mut r, CLR_BLACK, CLR_PALEGRAY, (DT_LEFT | DT_VCENTER) as ULONG);
            WinEndPaint(hps);
        },
        _ => return def(),
    }
    MPVOID
}

unsafe extern "C" fn view_proc(h: HWND, m: ULONG, a: MPARAM, b: MPARAM) -> MRESULT {
    let def = || unsafe { WinDefWindowProc(h, m, a, b) };
    let Some(app) = app().filter(|a| a.servo.borrow().is_some()) else { return def() };
    let pane = app.pane(h);
    let point = || {
        let (x, y) = pm::position(h, a);
        WebViewPoint::from(DevicePoint::new(x as f32, y as f32))
    };
    let done = 1 as MRESULT;
    let button = |n: u32, b: MouseButton, down: bool| {
        let held = pane.buttons_down.get();
        if down {
            pane.buttons_down.set(held | n);
            unsafe {
                WinSetFocus(HWND_DESKTOP, h);
                WinSetCapture(HWND_DESKTOP, h);
            }
        } else if held & n == 0 {
            return done;
        } else {
            pane.buttons_down.set(held & !n);
            if held & !n == 0 {
                unsafe { WinSetCapture(HWND_DESKTOP, 0) };
            }
        }
        app.input(pane, InputEvent::MouseButton(MouseButtonEvent::new(if down { MouseButtonAction::Down } else { MouseButtonAction::Up }, b, point())));
        done
    };
    // While an element is picked the page itself sees nothing of the mouse.
    if h == app.page.hwnd && app.tools.picking.get() {
        match m {
            WM_MOUSEMOVE | WM_BUTTON1DOWN => {
                let (x, y) = pm::position(h, a);
                app.pick_at(x, y, m == WM_BUTTON1DOWN);
                unsafe { WinSetPointer(HWND_DESKTOP, WinQuerySysPointer(HWND_DESKTOP, SPTR_MOVE as LONG, 0)) };
                return done;
            }
            WM_BUTTON2DOWN => {
                app.pick(false);
                return done;
            }
            WM_BUTTON1UP | WM_BUTTON2UP | WM_BUTTON1DBLCLK | WM_BUTTON2DBLCLK => return done,
            _ => {}
        }
    }
    if h == app.page.hwnd && matches!(m, WM_MOUSEMOVE | WM_BUTTON1DOWN | WM_BUTTON1DBLCLK | WM_BUTTON1UP) {
        let (x, y) = pm::position(h, a);
        if app.inner_mouse(m, x, y) {
            return done;
        }
    }
    match m {
        WM_PAINT => unsafe {
            WinEndPaint(WinBeginPaint(h, 0, null_mut()));
            if h == app.page.hwnd { app.context().present() } else { app.tools.present() }
            MPVOID
        },
        WM_ERASEBACKGROUND => MPVOID,
        WM_MOUSEMOVE => {
            buttons::leave();
            app.leave_pane(if h == app.page.hwnd { &app.tools.pane } else { &app.page });
            pane.inside.set(true);
            unsafe { WinSetPointer(HWND_DESKTOP, pane.cursor.get()) };
            app.input(pane, InputEvent::MouseMove(MouseMoveEvent::new(point())));
            done
        }
        WM_BUTTON1DOWN | WM_BUTTON1DBLCLK => button(1, MouseButton::Primary, true),
        WM_BUTTON1UP => button(1, MouseButton::Primary, false),
        WM_BUTTON2DOWN | WM_BUTTON2DBLCLK => button(2, MouseButton::Secondary, true),
        WM_BUTTON2UP => button(2, MouseButton::Secondary, false),
        WM_BUTTON3DOWN | WM_BUTTON3DBLCLK => button(4, MouseButton::Auxiliary, true),
        WM_BUTTON3UP => button(4, MouseButton::Auxiliary, false),
        // (What PM makes of a click of button 2; Servo has made its own.)
        WM_CONTEXTMENU => done,
        WM_RS2_WHEEL | WM_RS2_HWHEEL => {
            pm::show(app.tip, false);
            let notches = low16(b) as i16 as f64 / 120.0;
            if high16(b) & KC_CTRL != 0 {
                app.zoom(Some(if notches > 0.0 { 1.1 } else { 1.0 / 1.1 }));
                Waker.wake();
                return done;
            }
            let p = pm::pointer_in(h);
            let at = DevicePoint::new(p.x as f32, (pm::size(h).1 - 1 - p.y) as f32);
            let (x, y) = if m == WM_RS2_WHEEL { (0.0, notches * 76.0) } else { (-notches * 76.0, 0.0) };
            let delta = WheelDelta { x, y, z: 0.0, mode: WheelMode::DeltaPixel };
            app.input(pane, InputEvent::Wheel(WheelEvent::new(delta, at.into(), keys::modifiers(high16(b)))));
            done
        }
        WM_CHAR => {
            if !app.shortcut(a, b)
                && let Some(e) = keys::event(a, b)
            {
                app.input(pane, InputEvent::Keyboard(e));
            }
            done
        }
        WM_SETFOCUS => {
            // (A page without the focus closes its drop-down list.)
            let list = app.list.borrow().as_ref().map(|l| l.1);
            let on = low16(b) != 0;
            if let Some(t) = app.web(h)
                && (on || list != Some(a as usize as HWND))
            {
                t.set_focused(on);
                Waker.wake();
            }
            MPVOID
        }
        _ => def(),
    }
}

/// One browser runs per profile: a later start leaves its address here, in
/// shared memory (the running window, the address's length, the address),
/// and ends.
struct Letterbox(*mut u32);

impl Letterbox {
    const NAME: &std::ffi::CStr = c"\\SHAREMEM\\WEB64.BOX";
    const SIZE: usize = 0x1000;

    fn open() -> Option<Letterbox> {
        let mut p: PVOID = null_mut();
        let name = Low::new(Self::NAME.to_bytes());
        unsafe {
            if DosAllocSharedMem(&mut p, name.ptr(), Self::SIZE as ULONG, PAG_COMMIT | PAG_READ | PAG_WRITE) != 0
                && DosGetNamedSharedMem(&mut p, name.ptr(), PAG_READ | PAG_WRITE) != 0
            {
                return None;
            }
        }
        Some(Letterbox(p.cast()))
    }

    fn word(&self, i: usize) -> &AtomicU32 {
        unsafe { AtomicU32::from_ptr(self.0.add(i)) }
    }

    fn text(&self) -> *mut u8 {
        unsafe { self.0.add(2).cast() }
    }

    /// This window takes the addresses from now on (0: none does).
    fn own(&self, client: HWND) {
        self.word(1).store(0, Ordering::SeqCst);
        self.word(0).store(client, Ordering::SeqCst);
    }

    /// The address left here.
    fn take(&self) -> Option<String> {
        let n = self.word(1).load(Ordering::SeqCst) as usize;
        let t = (1..=Self::SIZE - 8).contains(&n).then(|| unsafe { std::slice::from_raw_parts(self.text(), n) }.to_vec());
        self.word(1).store(0, Ordering::SeqCst);
        String::from_utf8(t?).ok()
    }

    /// Give the running browser an address. False: none runs, or it does
    /// not answer.
    fn send(&self, hab: HAB, u: &str) -> bool {
        let w = self.word(0).load(Ordering::SeqCst);
        if w == 0 || unsafe { WinIsWindow(hab, w) } == 0 || u.is_empty() || u.len() > Self::SIZE - 8 {
            return false;
        }
        unsafe { std::ptr::copy_nonoverlapping(u.as_ptr(), self.text(), u.len()) };
        self.word(1).store(u.len() as u32, Ordering::SeqCst);
        if unsafe { WinPostMsg(w, WMU_OPEN, MPVOID, MPVOID) } == 0 {
            return false;
        }
        for _ in 0..150 {
            if self.word(1).load(Ordering::SeqCst) == 0 {
                return true;
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        false
    }
}

/// Servo keeps the names and passwords of HTTP logins in a file, as plain
/// text: they are for one session only.
fn forget_logins(profile: &Option<PathBuf>) {
    if let Some(p) = profile {
        let _ = std::fs::remove_file(p.join("auth_cache.json"));
    }
}

/// An address to show: Servo puts the name and password of a login in it.
fn plain(u: &Url) -> String {
    let mut u = u.clone();
    let _ = u.set_username("");
    let _ = u.set_password(None);
    u.to_string()
}

unsafe extern "C" fn address_proc(h: HWND, m: ULONG, a: MPARAM, b: MPARAM) -> MRESULT {
    if m == WM_CHAR
        && let Some(app) = app()
    {
        let (fl, vk) = (low16(a), high16(b));
        if fl & KC_VIRTUALKEY != 0 && matches!(vk, VK_ENTER | VK_NEWLINE | VK_ESC) {
            if fl & KC_KEYUP == 0 {
                if vk == VK_ESC {
                    pm::set_text(h, &app.shown.borrow().url);
                    unsafe { WinSetFocus(HWND_DESKTOP, app.page.hwnd) };
                } else {
                    unsafe { WinPostMsg(app.client, WM_COMMAND, mpfromshort(ID_URL), MPVOID) };
                }
            }
            return 1 as MRESULT;
        }
        if app.shortcut(a, b) || pm::edit_key(h, a, b) {
            return 1 as MRESULT;
        }
    }
    unsafe { ADDRESS_PROC.get().unwrap()(h, m, a, b) }
}

unsafe extern "C" fn list_proc(h: HWND, m: ULONG, a: MPARAM, b: MPARAM) -> MRESULT {
    let Some(app) = app() else { return MPVOID };
    let close = |choose: bool| unsafe { drop(WinPostMsg(app.client, WMU_LIST, mpfromshort(choose as u16), MPVOID)) };
    let multiple = app.list.borrow().as_ref().is_some_and(|l| l.0.allow_select_multiple());
    if m == WM_CHAR && low16(a) & KC_VIRTUALKEY != 0 && matches!(high16(b), VK_ENTER | VK_NEWLINE | VK_ESC | VK_TAB) {
        if low16(a) & KC_KEYUP == 0 {
            close(high16(b) != VK_ESC);
        }
        return 1 as MRESULT;
    }
    let r = unsafe { LIST_PROC.get().unwrap()(h, m, a, b) };
    match m {
        // (Not after a click on its scroll bar, whose messages go there.)
        WM_BUTTON1UP if !multiple => close(true),
        WM_SETFOCUS if low16(b) == 0 && app.list.borrow().as_ref().is_some_and(|l| l.1 == h) => close(multiple),
        _ => {}
    }
    r
}

/// The tabs' places: x and width of each, and x of the [+].
fn tab_places(w: i32, n: usize) -> (i32, i32) {
    let each = ((w - 34) / n.max(1) as i32).clamp(24, 200);
    (each, each * n as i32)
}

unsafe extern "C" fn tabs_proc(h: HWND, m: ULONG, a: MPARAM, b: MPARAM) -> MRESULT {
    let def = || unsafe { WinDefWindowProc(h, m, a, b) };
    let Some(app) = app() else { return def() };
    let n = app.shown.borrow().tabs.len();
    let (w, hh) = pm::size(h);
    let (each, end) = tab_places(w, n);
    match m {
        WM_BUTTON1DOWN | WM_BUTTON1DBLCLK | WM_BUTTON3DOWN => {
            unsafe { WinSetActiveWindow(HWND_DESKTOP, app.frame) };
            let x = low16(a) as i16 as i32;
            let i = (x / each) as usize;
            if x >= end {
                if x < end + 30 {
                    app.command(IDM_NEW_TAB);
                }
            } else if i < app.tabs.borrow().len() {
                if m == WM_BUTTON3DOWN || n > 1 && each > 60 && x % each > each - 20 {
                    app.forget(i);
                } else {
                    app.select(i);
                }
            }
            1 as MRESULT
        }
        WM_MOUSEMOVE => {
            app.leave();
            def()
        }
        WM_ERASEBACKGROUND => MPVOID,
        WM_PAINT => unsafe {
            let hps = WinBeginPaint(h, 0, null_mut());
            let mut all = RECTL { xLeft: 0, yBottom: 0, xRight: w, yTop: hh };
            WinFillRect(hps, &mut all, CLR_DARKGRAY);
            let s = app.shown.borrow();
            let draw = |x: i32, cx: i32, t: &str, back: LONG, fl: ULONG| {
                let mut r = RECTL { xLeft: x + 1, yBottom: 0, xRight: x + cx - 1, yTop: hh - 3 };
                WinFillRect(hps, &mut r, back);
                r.xLeft += 6;
                r.xRight -= 4;
                let t = pm::encode(t);
                WinDrawText(hps, t.len() as LONG, Low::new(&t).ptr(), &mut r, CLR_BLACK, back, (fl | DT_VCENTER) as ULONG);
            };
            for (i, (title, busy, camera)) in s.tabs.iter().enumerate() {
                let x = i as i32 * each;
                let back = if i == s.current { CLR_WHITE } else { CLR_PALEGRAY };
                let close = n > 1 && each > 60;
                let dot = if *camera { 14 } else { 0 };
                let room = ((each - dot - if close { 34 } else { 14 }) / 8).max(1) as usize;
                let name = if *busy && title.is_empty() { "Loading..." } else { title };
                let name: String = if name.chars().count() > room { name.chars().take(room.saturating_sub(2)).chain("..".chars()).collect() } else { name.into() };
                draw(x, each, "", back, DT_LEFT);
                draw(x + dot, each - dot, &name, back, DT_LEFT);
                if *camera {
                    let y = (hh - 3) / 2;
                    let mut r = RECTL { xLeft: x + 6, yBottom: y - 4, xRight: x + 14, yTop: y + 4 };
                    WinFillRect(hps, &mut r, CLR_RED);
                }
                if close {
                    let mut r = RECTL { xLeft: x + each - 20, yBottom: 0, xRight: x + each - 4, yTop: hh - 3 };
                    WinDrawText(hps, 1, Low::new(b"x").ptr(), &mut r, CLR_DARKGRAY, back, (DT_CENTER | DT_VCENTER) as ULONG);
                }
            }
            draw(end, 30, "+", CLR_PALEGRAY, DT_CENTER);
            WinEndPaint(hps);
            MPVOID
        },
        _ => def(),
    }
}

// ---- Starting ----

struct Log;

impl log::Log for Log {
    fn enabled(&self, _: &log::Metadata) -> bool {
        true
    }
    fn log(&self, r: &log::Record) {
        println!("{:5} {}: {}", r.level(), r.target(), r.args());
    }
    fn flush(&self) {}
}

#[derive(Default)]
struct Options {
    page: Option<String>,
    profile: Option<PathBuf>,
    ca: Option<String>,
}

fn options() -> Result<Options, String> {
    let mut o = Options::default();
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        let mut value = || args.next().ok_or(format!("{a} needs a value"));
        match a.as_str() {
            "--profile" => o.profile = Some(value()?.replace('\\', "/").into()),
            "--ca" => o.ca = Some(value()?),
            "--log" => {
                let level = std::env::var("RS2_LOG").ok().and_then(|l| l.trim().parse().ok()).unwrap_or(log::LevelFilter::Warn);
                log::set_logger(&Log).unwrap();
                log::set_max_level(level);
            }
            _ if a.starts_with("--") => return Err(format!("{a}: no such option")),
            // A file's name, with its folder (of this start).
            _ => o.page = Some(std::fs::canonicalize(&a).map(|p| p.display().to_string()).unwrap_or(a)),
        }
    }
    Ok(o)
}

/// `\OS2\SYSTEM` on the boot drive.
fn system_folder() -> PathBuf {
    let mut drive: ULONG = 0;
    unsafe { DosQuerySysInfo(QSV_BOOT_DRIVE, QSV_BOOT_DRIVE, (&raw mut drive).cast(), 4) };
    format!("{}:/OS2/SYSTEM", (b'@' + drive as u8) as char).into()
}

/// Where cookies, storage and settings are kept: a folder that takes long
/// file names, beside the program.
fn profile() -> Option<PathBuf> {
    folder_for("long file name.test")
}

/// The folder for what is kept that takes a file of such a name: the one that
/// WEB64PROFILE names or the one beside the program.
fn folder_for(name: &str) -> Option<PathBuf> {
    let set = std::env::var_os("WEB64PROFILE").map(PathBuf::from);
    let beside = std::env::current_exe().ok().and_then(|e| e.parent().map(|d| d.join("WEB64")));
    set.into_iter().chain(beside).find(|d| {
        let test = d.join(name);
        let ok = std::fs::create_dir_all(d).is_ok() && std::fs::write(&test, "").is_ok();
        let _ = std::fs::remove_file(test);
        ok
    })
}

/// Where the bookmarks and the history are kept: with the rest, or, where there are no long
/// file names, in the same folder without the rest.
fn marks_folder(profile: Option<&PathBuf>) -> Option<PathBuf> {
    if let Some(p) = profile {
        return Some(p.clone());
    }
    folder_for("TEST.TMP")
}

/// The local time, as the history has it.
fn now() -> String {
    let d = Low::new(&[0u8; size_of::<DATETIME>()]);
    let d = unsafe {
        DosGetDateTime(d.ptr());
        d.ptr::<DATETIME>().read_unaligned()
    };
    format!("{:04}-{:02}-{:02} {:02}:{:02}:{:02}", { d.year }, d.month, d.day, d.hours, d.minutes, d.seconds)
}

/// A word that no page can guess.
fn secret() -> String {
    use std::hash::{BuildHasher, RandomState};
    (0..2u8).map(|i| format!("{:016x}", RandomState::new().hash_one(i))).collect()
}

fn run(hab: HAB) -> Result<(), String> {
    let o = options()?;
    let _ = rustls::crypto::ring::default_provider().install_default();
    let mut temporary = None;
    let profile = match o.profile.clone().or_else(profile) {
        Some(p) => {
            std::fs::create_dir_all(&p).map_err(|e| format!("{}: {e}", p.display()))?;
            Some(p)
        }
        None => {
            // Nothing is kept: no drive here takes the files' names.
            let exe = std::env::current_exe().unwrap_or_default();
            temporary = embed::temporary_folder(exe.parent()).ok();
            temporary.as_ref().map(|t| t.path().to_path_buf())
        }
    };
    // (A profile named for this start is its own browser.)
    let letters = if o.profile.is_none() { Letterbox::open() } else { None };
    if let Some(l) = &letters {
        // (A space: the home page.)
        if l.send(hab, o.page.as_deref().unwrap_or(" ")) {
            return Ok(());
        }
    }
    let kept = marks_folder(profile.as_ref().filter(|_| temporary.is_none()));
    let marks_file = kept.as_ref().map(|d| d.join(bookmarks::FILE));
    let logins = profile.clone();
    forget_logins(&logins);
    let pem = match (&o.ca, &profile) {
        (Some(ca), _) => ca.clone(),
        (None, p) => {
            // (On a live system no drive takes long names, so there is no
            // profile; the system's folder there is in memory.)
            let set = ["TEMP", "TMP"].iter().filter_map(std::env::var_os).map(PathBuf::from);
            let mut dirs = p.iter().cloned().chain(set).chain([std::env::temp_dir(), system_folder()]);
            dirs.find_map(|d| {
                let f = d.join("roots.pem");
                std::fs::write(&f, embed::roots::pem()).ok()?;
                Some(f.display().to_string())
            })
            .ok_or("no folder for the certificates: set TEMP to one")?
        }
    };

    let (marks, wrong) = Bookmarks::load(marks_file);
    let (past, wrong_too) = History::load(kept.map(|d| d.join(history::FILE)), &now());

    let classes: [(&std::ffi::CStr, PFNWP, ULONG); 4] =
        [(c"Web64", Some(client_proc), CS_SIZEREDRAW | CS_CLIPCHILDREN), (c"Web64.View", Some(view_proc), CS_CLIPSIBLINGS), (c"Web64.Tabs", Some(tabs_proc), CS_SIZEREDRAW), (c"Web64.Bar", Some(tools::bar_proc), CS_SIZEREDRAW)];
    let name = |i: usize| Low::new(classes[i].0.to_bytes());
    for (i, c) in classes.iter().enumerate() {
        unsafe { WinRegisterClass(hab, name(i).ptr(), c.1, c.2, 0) };
    }
    let mut fl = FCF_TITLEBAR | FCF_SYSMENU | FCF_SIZEBORDER | FCF_MINMAX | FCF_TASKLIST | FCF_NOBYTEALIGN;
    let mut client = 0;
    let frame = unsafe { WinCreateStdWindow(HWND_DESKTOP, 0, &mut fl, name(0).ptr(), z(NAME).ptr(), WS_CLIPCHILDREN, 0, 1, &mut client) };
    if frame == 0 {
        return Err("no window".into());
    }
    WINDOW.store(client, Ordering::Relaxed);
    let icon = unsafe { WinLoadPointer(HWND_DESKTOP, 0, 1) };
    if icon != 0 {
        send(frame, WM_SETICON, mpfromlong(icon), MPVOID);
    }
    buttons::register(hab);
    let button = |t: &str, id: u16, i: Icon| buttons::create(client, t, id, i);
    let bar = |style: ULONG, id: u16| pm::child(client, WC_SCROLLBAR, "", style | SBS_AUTOTRACK | SBS_THUMBSIZE, id as ULONG);
    let a: &'static App = Box::leak(Box::new(App {
        hab,
        frame,
        client,
        page: Pane::new(pm::child(client, name(1).ptr(), "", WS_VISIBLE | WS_CLIPSIBLINGS, ID_VIEW as ULONG)),
        tools: Tools::new(pm::child(client, name(1).ptr(), "", WS_CLIPSIBLINGS, ID_TOOLS as ULONG), pm::child(client, name(3).ptr(), "", 0, ID_BAR as ULONG)),
        strip: pm::child(client, name(2).ptr(), "", WS_VISIBLE, ID_TABS as ULONG),
        address: pm::child(client, WC_ENTRYFIELD, "", ES_MARGIN | ES_AUTOSCROLL | WS_VISIBLE, ID_URL as ULONG),
        buttons: [button("Back", ID_BACK, Icon::Back), button("Forward", ID_FORWARD, Icon::Forward), button("Reload", ID_RELOAD, Icon::Reload), button("Home", ID_HOME, Icon::Home), button("Menu", ID_MENU, Icon::Menu), button("Bookmark", ID_STAR, Icon::Star), button("Bookmarks", ID_MARKS, Icon::Bookmarks), button("A camera is on", ID_CAMERA, Icon::Camera)],
        bars: [bar(SBS_VERT, ID_VBAR), bar(SBS_HORZ, ID_HBAR)],
        scroll: Cell::default(),
        measuring: Cell::new(false),
        measure_again: Cell::new(false),
        scroll_news: Cell::new(false),
        dragging: Cell::new(false),
        inner: RefCell::default(),
        hot: Cell::new(None),
        grab: RefCell::new(None),
        tip: pm::child(client, WC_STATIC, "", SS_TEXT | (DT_CENTER | DT_VCENTER) as ULONG, ID_TIP as ULONG),
        lamp: pm::child(client, WC_STATIC, "Camera on", SS_TEXT | (DT_CENTER | DT_VCENTER) as ULONG, ID_LAMP as ULONG),
        servo: RefCell::default(),
        context: OnceCell::new(),
        tabs: RefCell::default(),
        current: Cell::new(0),
        actions: RefCell::default(),
        spinning: Cell::new(false),
        modal: Cell::new(false),
        dirty: Cell::new(false),
        chrome: Cell::new(false),
        shown: RefCell::default(),
        menu: RefCell::default(),
        list: RefCell::default(),
        tooltip: Cell::new(None),
        downloads: RefCell::default(),
        full: Cell::new(None),
        page_full: Cell::new(false),
        letters,
        settings: RefCell::new(Settings::load(profile.as_deref())),
        bookmarks: RefCell::new(marks),
        listed: RefCell::default(),
        history: RefCell::new(past),
        found: RefCell::default(),
        rows: Cell::new(HISTORY_ROWS),
        secret: secret(),
        ca: o.ca.clone(),
    }));
    send(a.address, EM_SETTEXTLIMIT, mpfromlong(2000), MPVOID);
    ADDRESS_PROC.set(unsafe { WinSubclassWindow(a.address, Some(address_proc)) });
    let mut colour = CLR_YELLOW;
    let c = Low::new(&colour.to_le_bytes());
    colour = 4;
    unsafe { WinSetPresParam(a.tip, PP_BACKGROUNDCOLORINDEX, colour as ULONG, c.ptr()) };
    for (what, c) in [(PP_BACKGROUNDCOLORINDEX, CLR_RED), (PP_FOREGROUNDCOLORINDEX, CLR_WHITE)] {
        unsafe { WinSetPresParam(a.lamp, what, 4, Low::new(&c.to_le_bytes()).ptr()) };
    }
    a.settings.borrow_mut().name_cameras();
    let _ = APP.with(|x| x.set(a));
    capture::on_use(|| {
        CAMERAS.store(true, Ordering::SeqCst);
        Waker.wake();
    });
    // Most of the screen.
    let (sw, sh) = pm::size(HWND_DESKTOP);
    let (w, h) = ((sw * 9 / 10).min(1280), (sh * 9 / 10).min(1000));
    unsafe { WinSetWindowPos(frame, HWND_TOP, (sw - w) / 2, (sh - h) / 2, w, h, SWP_MOVE | SWP_SIZE | SWP_SHOW | SWP_ACTIVATE | SWP_ZORDER) };
    a.layout();
    unsafe {
        WinUpdateWindow(frame);
        // The page's part is Servo's, which paints first some time later.
        let hps = WinGetPS(a.page.hwnd);
        let (w, h) = pm::size(a.page.hwnd);
        WinFillRect(hps, &mut RECTL { xLeft: 0, yBottom: 0, xRight: w, yTop: h }, CLR_WHITE);
        WinReleasePS(hps);
    }

    let context = gl::Context::new(a.view_size(), Some(a.page.hwnd))?;
    log::info!("{}", context.describe());
    let _ = a.context.set(Rc::new(context));
    let opts = Opts { certificate_path: Some(pem), config_dir: profile, ..Default::default() };
    let preferences = Preferences { session_history_max_length: pages_kept(), devtools_server_enabled: true, ..embed::preferences() };
    // (So that pages' scrollbar-width and scrollbar-color count.)
    stylo_static_prefs::set_pref!("layout.css.scrollbar-styling.enabled", true);
    let servo = ServoBuilder::default().opts(opts).preferences(preferences).event_loop_waker(Box::new(Waker)).build();
    *a.servo.borrow_mut() = Some(servo);
    // (On for a moment, so that Servo knows the tools are there.)
    a.debugging(false);
    let first = match &o.page {
        Some(p) => parse_address(p, &a.search()).unwrap_or_else(|| a.home()),
        None => a.home(),
    };
    a.open_tab(if download::is_file(&first) { a.home() } else { first.clone() });
    if download::is_file(&first) {
        note(Action::Download(first));
    }
    unsafe { WinSetFocus(HWND_DESKTOP, a.page.hwnd) };
    if let Some(l) = &a.letters {
        l.own(client);
    }
    if let Some(e) = wrong {
        a.modal(|| pm::message(frame, NAME, &format!("The bookmarks cannot be read, and new ones will not be kept:\n\n{e}"), MB_OK | MB_ICONEXCLAMATION));
    }
    if let Some(e) = wrong_too {
        a.modal(|| pm::message(frame, NAME, &format!("The history cannot be read, and will not be kept:\n\n{e}"), MB_OK | MB_ICONEXCLAMATION));
    }

    let mut q = QMSG::default();
    while unsafe { WinGetMsg(hab, &mut q, 0, 0, 0) } != 0 {
        unsafe { WinDispatchMsg(hab, &mut q) };
    }
    if let Some(l) = &a.letters {
        l.own(0);
    }
    a.close_tools();
    // Servo writes cookies and storage to the disk as it ends.
    unsafe { WinShowWindow(frame, 0) };
    a.downloads.borrow().iter().for_each(|d| d.cancelled.store(true, Ordering::Relaxed));
    capture::end_all();
    a.drop_menu();
    a.actions.borrow_mut().clear();
    a.spinning.set(true);
    a.tabs.borrow_mut().clear();
    // (Not inside the borrow: Servo calls our delegates until it has ended.)
    let servo = a.servo.take();
    drop(servo);
    forget_logins(&logins);
    drop(temporary);
    unsafe { WinDestroyWindow(frame) };
    Ok(())
}

/// How many pages before and after the one shown a tab keeps as they are, for
/// going back to them at once; others are loaded again. Each takes 50 to 200
/// MB, so it depends on the memory (Servo's own number is 20).
fn pages_kept() -> i64 {
    let mut total: ULONG = 0;
    unsafe { DosQuerySysInfo(QSV_TOTPHYSMEM, QSV_TOTPHYSMEM, (&raw mut total).cast(), 4) };
    match total >> 20 {
        0..1536 => 0,
        1536..3072 => 1,
        3072..4095 => 2,
        // (The call cannot say more than 4 GB.)
        _ => 5,
    }
}

fn main() {
    let (hab, hmq) = unsafe {
        let hab = WinInitialize(0);
        (hab, WinCreateMsgQueue(hab, 0))
    };
    if hmq == 0 {
        println!("WEB64 needs the Presentation Manager");
        std::process::exit(1);
    }
    let r = run(hab);
    if let Err(e) = &r {
        println!("WEB64: {e}");
        pm::message(HWND_DESKTOP, NAME, &format!("The browser cannot start:\n\n{e}"), MB_OK | MB_ICONHAND);
    }
    unsafe {
        WinDestroyMsgQueue(hmq);
        WinTerminate(hab);
    }
    std::process::exit(r.is_err() as i32);
}
