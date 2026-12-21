//! WEB.EXE: WebRS2, rs2's web browser for Presentation Manager.
//!
//! ```text
//! WEB [URL]
//! ```
//!
//! A frame with a tool bar (Back, Forward, Reload, Home, the address
//! field, Go), the page and its scroll bar, and a status line. Pages are
//! fetched, parsed and styled by webcore on a worker thread; layout and
//! painting happen on the window's thread, with GPI fonts (draw.rs).
//! Images (and CSS background images) arrive afterwards (another thread)
//! and the page is laid out again once they have settled. Links are
//! followed with mouse button 1 (the status line shows where a link goes);
//! forms take text in an entry field put over the input and are sent with
//! GET or POST.
//!
//! A page with scripts keeps a thread of its own (script.rs) after it has
//! loaded: clicks, typing, keys and form submissions go to it as DOM
//! events first, and their default actions (following a link, sending a
//! form) wait for its answer; what the scripts change comes back as the
//! page styled again, which is laid out and painted where it is scrolled.
//!
//! Keys: arrows, Page Up/Down, Space, Home/End scroll; Alt+Left or
//! Backspace go back, Alt+Right forward, F5 reloads, Ctrl+L goes to the
//! address field.

mod draw;
mod embed;
mod pm;
mod script;

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;

use rs2libc as _;
use webcore::dom::NodeId;
use webcore::css::Color;
use webcore::layout::{ControlKind, ImageSizes, Item, Laid};
use webcore::page::Page;
use webcore::Url;

use draw::{Bitmap, ControlState, GpiFonts, Painter};
use pm::*;
use script::{JsMsg, Update};

const ID_BACK: u32 = 101;
const ID_FORWARD: u32 = 102;
const ID_RELOAD: u32 = 103;
const ID_HOME: u32 = 104;
const ID_GO: u32 = 105;
const ID_URL: u32 = 106;
const ID_VIEW: u32 = 107;
const ID_SCROLL: u32 = 108;
const ID_EDIT: u32 = 109;

const WMU_LOADED: u32 = WM_USER + 1;
const WMU_STATUS: u32 = WM_USER + 2;
const WMU_IMAGE: u32 = WM_USER + 3;
const WMU_IMAGES_DONE: u32 = WM_USER + 4;
const WMU_JSUPDATE: u32 = WM_USER + 5;
const WMU_JSREPLY: u32 = WM_USER + 6;
const WMU_JSACTION: u32 = WM_USER + 7;
/// A line from the control that WebRS2 is embedded in (embed.rs).
const WMU_HOST: u32 = WM_USER + 8;

const TIMER_RELAYOUT: u32 = 1;

const TOOLBAR_H: i32 = 34;
const STATUS_H: i32 = 22;

/// The tool bar's and the status line's heights: none when embedded.
fn toolbar_h() -> i32 {
    if embedded() { 0 } else { TOOLBAR_H }
}

fn status_h() -> i32 {
    if embedded() { 0 } else { STATUS_H }
}

/// Whether WebRS2 is another program's page view (`-embed`, embed.rs).
static EMBEDDED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

fn embedded() -> bool {
    EMBEDDED.load(Ordering::Relaxed)
}

/// The control's window WebRS2 is in, when embedded.
static EMBED_PARENT: AtomicU32 = AtomicU32::new(0);

/// The message queue of the window's thread.
static HMQ: AtomicU32 = AtomicU32::new(0);

/// A key the page did not use: when embedded it goes to the control's
/// window, whose program turns it into its own key messages (its
/// accelerators, Alt+F4), as Internet Explorer's control passes them on.
fn other_key(hwnd: u32, msg: u32, mp1: u32, mp2: u32) -> u32 {
    let parent = EMBED_PARENT.load(Ordering::Relaxed);
    if parent != 0 {
        unsafe { WinPostMsg(parent, msg, mp1, mp2) };
        return 1;
    }
    unsafe { WinDefWindowProc(hwnd, msg, mp1, mp2) }
}
const HOME: &str = "about:home";

struct App {
    hab: u32,
    frame: u32,
    client: u32,
    view: u32,
    url_field: u32,
    scrollbar: u32,
    buttons: [u32; 5],
    hps: u32,
    fonts: Option<GpiFonts>,
    page: Option<Page>,
    laid: Option<Laid>,
    images: HashMap<NodeId, Bitmap>,
    image_sizes: ImageSizes,
    controls: HashMap<NodeId, ControlState>,
    /// The entry field over a text input being edited.
    editing: Option<(NodeId, u32)>,
    scroll: i32,
    view_w: i32,
    view_h: i32,
    history: Vec<Url>,
    hist_pos: usize,
    status: String,
    loading: bool,
    hover: Option<usize>,
    relayout_pending: bool,
    pending_fragment: Option<String>,
    /// The link Tab has moved to (a link number).
    focus_link: Option<usize>,
    started: Option<std::time::Instant>,
    layout_ms: u128,
    scroll_scale: i32,
    /// The page's script thread, if it has one.
    js: Option<std::sync::mpsc::Sender<JsMsg>>,
    /// Default actions waiting for the scripts' answer, by event number.
    pending: HashMap<u32, Then>,
    next_seq: u32,
    /// Images asked for, by element, and their URLs.
    img_src: HashMap<NodeId, Url>,
    /// Background images: decoded, and as bitmaps over a colour.
    bg_raw: HashMap<Url, Arc<webcore::image::Image>>,
    bg_bitmaps: HashMap<(Url, Color), Bitmap>,
    bg_requested: HashSet<Url>,
    /// The text field being edited: its value when editing began and the
    /// last value the scripts were told.
    edit_start: String,
    edit_last: String,
    reload: bool,
}

/// What an event does if the scripts let it.
enum Then {
    None,
    Navigate(Url),
    /// A submit control was clicked: a submit event at its form next.
    SubmitFrom(NodeId),
    /// Send the form (the control, or the form itself).
    Submit(NodeId),
}

/// An image to fetch: an element's, or a background.
#[derive(Clone, PartialEq, Eq, Hash)]
enum ImgKey {
    Node(NodeId),
    Bg(Url),
}

static GENERATION: AtomicU32 = AtomicU32::new(0);
static RETRY: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static NO_JS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static mut APP: Option<App> = None;

fn app() -> &'static mut App {
    #[allow(static_mut_refs)]
    unsafe {
        APP.as_mut().unwrap()
    }
}

/// What the worker thread hands back.
enum Loaded {
    Page(Box<Page>),
    Failed(Url, String),
}

fn main() {
    // Panics are reported in the status line, not on a console.
    std::panic::set_hook(Box::new(|info| {
        let msg = format!("{info}");
        let mut f = std::fs::OpenOptions::new().create(true).append(true).open("WEB.LOG");
        if let Ok(f) = f.as_mut() {
            use std::io::Write;
            let _ = writeln!(f, "{msg}");
        }
    }));
    // -retry: retry failed loads for a minute (the network may still be
    // coming up when WEB is the first program, as in tests).
    let args: Vec<String> = std::env::args().skip(1).collect();
    RETRY.store(args.iter().any(|a| a.eq_ignore_ascii_case("-retry")), Ordering::Relaxed);
    // -nojs: do not run pages' scripts.
    NO_JS.store(args.iter().any(|a| a.eq_ignore_ascii_case("-nojs")), Ordering::Relaxed);
    let embed = embed::args(&args);
    EMBEDDED.store(embed.is_some(), Ordering::Relaxed);
    let start = if embed.is_some() { None } else { Some(args.iter().find(|a| !a.starts_with('-')).and_then(|a| webcore::parse_user_url(a)).unwrap_or_else(|| Url::parse(HOME).unwrap())) };
    // The HTTP cache keeps what it can on disk, beside the program.
    if let Some(dir) = std::env::var_os("WEBCACHE").map(std::path::PathBuf::from).or_else(|| std::env::current_exe().ok().and_then(|e| e.parent().map(|d| d.join("WEBCACHE")))) {
        webcore::cache::set_dir(dir);
    }
    let hab = unsafe { WinInitialize(0) };
    let hmq = unsafe { WinCreateMsgQueue(hab, 0) };
    if hmq == 0 {
        std::process::exit(1);
    }
    HMQ.store(hmq, Ordering::Relaxed);
    unsafe {
        APP = Some(App {
            hab,
            frame: 0,
            client: 0,
            view: 0,
            url_field: 0,
            scrollbar: 0,
            buttons: [0; 5],
            hps: 0,
            fonts: None,
            page: None,
            laid: None,
            images: HashMap::new(),
            image_sizes: HashMap::new(),
            controls: HashMap::new(),
            editing: None,
            scroll: 0,
            view_w: 0,
            view_h: 0,
            history: Vec::new(),
            hist_pos: 0,
            status: String::new(),
            loading: false,
            hover: None,
            relayout_pending: false,
            pending_fragment: None,
            focus_link: None,
            started: None,
            layout_ms: 0,
            scroll_scale: 1,
            js: None,
            pending: HashMap::new(),
            next_seq: 1,
            img_src: HashMap::new(),
            bg_raw: HashMap::new(),
            bg_bitmaps: HashMap::new(),
            bg_requested: HashSet::new(),
            edit_start: String::new(),
            edit_last: String::new(),
            reload: false,
        });
    }
    let a = app();
    let class = b"WebRS2\0";
    let view_class = b"WebRS2.view\0";
    unsafe {
        WinRegisterClass(hab, class.as_ptr(), client_proc, CS_SIZEREDRAW, 0);
        WinRegisterClass(hab, view_class.as_ptr(), view_proc, 0, 0);
    }
    if let Some((parent, pipe)) = embed {
        // A child of the control's window, as big as it is.
        let r = rect(parent);
        let empty = z("");
        let client = unsafe { WinCreateWindow(parent, class.as_ptr() as u32, empty.as_ptr(), WS_VISIBLE | WS_CLIPCHILDREN, 0, 0, r.r - r.l, r.t - r.b, parent, HWND_TOP, 1, core::ptr::null(), core::ptr::null()) };
        if client == 0 || !embed::connect(&pipe, client, WMU_HOST) {
            std::process::exit(1);
        }
        a.frame = client;
        a.client = client;
        EMBED_PARENT.store(parent, Ordering::Relaxed);
        embed::install();
        // PM sends no WM_SIZE for the size a window is made with.
        layout_children();
        embed::tell(&["ready", &client.to_string()]);
        let mut msg = QMsg::default();
        while unsafe { WinGetMsg(hab, &mut msg, 0, 0, 0) } != 0 {
            unsafe { WinDispatchMsg(hab, &msg) };
        }
        unsafe {
            WinDestroyWindow(client);
            WinDestroyMsgQueue(hmq);
            WinTerminate(hab);
        }
        std::process::exit(0);
    }
    let start = start.unwrap();
    let mut fcf = FCF_TITLEBAR | FCF_SYSMENU | FCF_SIZEBORDER | FCF_MINMAX | FCF_TASKLIST | FCF_SHELLPOSITION | FCF_NOBYTEALIGN;
    let title = z("WebRS2");
    let mut client = 0;
    let frame = unsafe { WinCreateStdWindow(HWND_DESKTOP, 0, &mut fcf, class.as_ptr(), title.as_ptr(), WS_CLIPCHILDREN, 0, 1, &mut client) };
    if frame == 0 {
        std::process::exit(1);
    }
    a.frame = frame;
    a.client = client;
    let icon = unsafe { WinLoadPointer(HWND_DESKTOP, 0, 1) };
    if icon != 0 {
        send(frame, WM_SETICON, icon, 0);
    }
    // Most of the screen.
    let (sw, sh) = unsafe { (WinQuerySysValue(HWND_DESKTOP, SV_CXSCREEN), WinQuerySysValue(HWND_DESKTOP, SV_CYSCREEN)) };
    let (w, h) = ((sw * 9 / 10).min(1100), (sh * 9 / 10).min(900));
    unsafe { WinSetWindowPos(frame, HWND_TOP, (sw - w) / 2, (sh - h) / 2, w, h, SWP_MOVE | SWP_SIZE | SWP_SHOW | SWP_ACTIVATE | SWP_ZORDER) };
    navigate(start, true, None);
    let mut msg = QMsg::default();
    while unsafe { WinGetMsg(hab, &mut msg, 0, 0, 0) } != 0 {
        unsafe { WinDispatchMsg(hab, &msg) };
    }
    unsafe {
        WinDestroyWindow(frame);
        WinDestroyMsgQueue(hmq);
        WinTerminate(hab);
    }
    std::process::exit(0);
}

fn create_children(client: u32) {
    let a = app();
    let shown = if embedded() { 0 } else { WS_VISIBLE };
    let btn = |label: &str, id: u32| -> u32 {
        let t = z(label);
        unsafe { WinCreateWindow(client, WC | WC_BUTTON as u32, t.as_ptr(), shown | BS_PUSHBUTTON | BS_NOPOINTERFOCUS, 0, 0, 10, 10, client, HWND_TOP, id, core::ptr::null(), core::ptr::null()) }
    };
    a.buttons = [btn("<", ID_BACK), btn(">", ID_FORWARD), btn("Reload", ID_RELOAD), btn("Home", ID_HOME), btn("Go", ID_GO)];
    let empty = z("");
    a.url_field = unsafe {
        WinCreateWindow(client, WC | WC_ENTRYFIELD as u32, empty.as_ptr(), shown | ES_MARGIN | ES_AUTOSCROLL, 0, 0, 10, 10, client, HWND_TOP, ID_URL, core::ptr::null(), core::ptr::null())
    };
    send(a.url_field, EM_SETTEXTLIMIT, 2000, 0);
    URL_FIELD_PROC.store(unsafe { WinSubclassWindow(a.url_field, url_field_proc) }, Ordering::Relaxed);
    let vc = b"WebRS2.view\0";
    a.view = unsafe { WinCreateWindow(client, vc.as_ptr() as u32, empty.as_ptr(), WS_VISIBLE | WS_CLIPCHILDREN, 0, 0, 10, 10, client, HWND_TOP, ID_VIEW, core::ptr::null(), core::ptr::null()) };
    a.scrollbar = unsafe { WinCreateWindow(client, WC | WC_SCROLLBAR as u32, empty.as_ptr(), WS_VISIBLE | SBS_VERT, 0, 0, 10, 10, client, HWND_TOP, ID_SCROLL, core::ptr::null(), core::ptr::null()) };
    let hdc = unsafe { WinOpenWindowDC(a.view) };
    a.hps = unsafe { GpiCreatePS(a.hab, hdc, &SizeL { cx: 0, cy: 0 }, PU_PELS | GPIF_DEFAULT | GPIT_NORMAL | GPIA_ASSOC) };
    unsafe { GpiCreateLogColorTable(a.hps, 0, LCOLF_RGB, 0, 0, core::ptr::null()) };
    a.fonts = Some(GpiFonts::new(a.hps));
}

static URL_FIELD_PROC: AtomicU32 = AtomicU32::new(0);
static EDIT_PROC: AtomicU32 = AtomicU32::new(0);

fn call_old(old: u32, h: u32, m: u32, a: u32, b: u32) -> u32 {
    if old == 0 {
        return unsafe { WinDefWindowProc(h, m, a, b) };
    }
    let f: WndProc = unsafe { std::mem::transmute(old as usize) };
    f(h, m, a, b)
}

fn is_enter(m: u32, mp1: u32, mp2: u32) -> bool {
    m == WM_CHAR && lo(mp1) & KC_KEYUP == 0 && lo(mp1) & KC_VIRTUALKEY != 0 && matches!(hi(mp2) as u16, VK_ENTER | VK_NEWLINE)
}

extern "C" fn url_field_proc(h: u32, m: u32, mp1: u32, mp2: u32) -> u32 {
    if is_enter(m, mp1, mp2) {
        post(app().client, WM_COMMAND, ID_GO, 0);
        return 1;
    }
    call_old(URL_FIELD_PROC.load(Ordering::Relaxed), h, m, mp1, mp2)
}

extern "C" fn edit_proc(h: u32, m: u32, mp1: u32, mp2: u32) -> u32 {
    let node = app().editing.map(|e| e.0);
    if m == WM_CHAR {
        if let Some(n) = node {
            key_event(n, mp1, mp2);
        }
    }
    if is_enter(m, mp1, mp2) {
        if let Some(node) = node {
            let textarea = app().page.as_ref().and_then(|p| p.dom.element(node)).is_some_and(|e| e.is("textarea"));
            if !textarea {
                finish_edit();
                // Implicit submission: a submit event at the form first.
                run_default(Then::SubmitFrom(node));
                return 1;
            }
        }
    }
    if m == WM_CHAR && lo(mp1) & KC_KEYUP == 0 && lo(mp1) & KC_VIRTUALKEY != 0 && hi(mp2) as u16 == VK_ESC {
        finish_edit();
        return 1;
    }
    let r = call_old(EDIT_PROC.load(Ordering::Relaxed), h, m, mp1, mp2);
    if m == WM_CHAR && lo(mp1) & KC_KEYUP == 0 {
        // What was typed: an input event.
        let a = app();
        if let Some((node, hwnd)) = a.editing {
            let v = text(hwnd);
            if v != a.edit_last {
                a.edit_last = v.clone();
                fire_with("input", node, Then::None, Some(v), None, None);
            }
        }
    }
    r
}

/// Key events for the scripts (keydown/keypress, keyup), at `target`.
fn key_event(target: NodeId, mp1: u32, mp2: u32) {
    let a = app();
    if a.js.is_none() {
        return;
    }
    let fl = lo(mp1);
    let (key, code) = if fl & KC_VIRTUALKEY != 0 {
        let vk = hi(mp2) as u16;
        let named = match vk {
            VK_LEFT => ("ArrowLeft", 37),
            VK_UP => ("ArrowUp", 38),
            VK_RIGHT => ("ArrowRight", 39),
            VK_DOWN => ("ArrowDown", 40),
            VK_ENTER | VK_NEWLINE => ("Enter", 13),
            VK_ESC => ("Escape", 27),
            VK_SPACE => (" ", 32),
            VK_BACKSPACE => ("Backspace", 8),
            VK_TAB => ("Tab", 9),
            VK_PAGEUP => ("PageUp", 33),
            VK_PAGEDOWN => ("PageDown", 34),
            VK_END => ("End", 35),
            VK_HOME => ("Home", 36),
            VK_INSERT => ("Insert", 45),
            VK_DELETE => ("Delete", 46),
            v if (VK_F1..VK_F1 + 12).contains(&v) => {
                let f = format!("F{}", v - VK_F1 + 1);
                (Box::leak(f.into_boxed_str()) as &str, 112 + (v - VK_F1) as u32)
            }
            _ => ("", 0),
        };
        (named.0.to_string(), named.1)
    } else if fl & KC_CHAR != 0 {
        let c = decode_850(&[lo(mp2) as u8]);
        let code = c.chars().next().map_or(0, |ch| ch.to_ascii_uppercase() as u32);
        (c, code)
    } else {
        return;
    };
    if key.is_empty() {
        return;
    }
    let kind = if fl & KC_KEYUP != 0 { "keyup" } else { "keydown" };
    let ev = webjs::Event { kind: kind.into(), target, key: key.clone(), key_code: code, ctrl: fl & KC_CTRL != 0, alt: fl & KC_ALT != 0, shift: fl & KC_SHIFT != 0, ..Default::default() };
    js_send(JsMsg::Event { seq: 0, ev: ev.clone(), value: None, checked: None });
    if kind == "keydown" && fl & KC_CHAR != 0 {
        js_send(JsMsg::Event { seq: 0, ev: webjs::Event { kind: "keypress".into(), ..ev }, value: None, checked: None });
    }
}

fn js_send(m: JsMsg) -> bool {
    let a = app();
    match &a.js {
        Some(tx) => tx.send(m).is_ok(),
        None => false,
    }
}

/// Fire an event at `target` (usize::MAX: the document); `then` runs
/// unless a handler prevents it (at once without scripts).
fn fire(kind: &str, target: NodeId, then: Then) {
    fire_with(kind, target, then, None, None, None);
}

fn fire_with(kind: &str, target: NodeId, then: Then, value: Option<String>, checked: Option<bool>, at: Option<(f32, f32)>) {
    let a = app();
    if a.js.is_none() {
        run_default(then);
        return;
    }
    let seq = if matches!(then, Then::None) {
        0
    } else {
        a.next_seq = (a.next_seq + 1) & 0x7fff_ffff;
        a.next_seq
    };
    let (x, y) = at.unwrap_or((0.0, 0.0));
    let ev = webjs::Event { kind: kind.into(), target, x, y, ..Default::default() };
    if js_send(JsMsg::Event { seq, ev, value, checked }) {
        if seq != 0 {
            a.pending.insert(seq, then);
        }
    } else {
        a.js = None;
        run_default(then);
    }
}

fn run_default(d: Then) {
    match d {
        Then::None => {}
        Then::Navigate(u) => follow(u),
        Then::SubmitFrom(node) => {
            if let Some(form) = form_of(node) {
                fire("submit", form, Then::Submit(node));
            }
        }
        Then::Submit(node) => submit(node),
    }
}

/// The form a control is in (or the form itself).
fn form_of(node: NodeId) -> Option<NodeId> {
    let dom = &app().page.as_ref()?.dom;
    let mut f = Some(node);
    while let Some(n) = f {
        if dom.element(n).is_some_and(|e| e.is("form")) {
            return Some(n);
        }
        f = dom.nodes[n].parent;
    }
    None
}

fn layout_children() {
    let a = app();
    let r = rect(a.client);
    let (w, h) = (r.r, r.t);
    let top = h - toolbar_h();
    let bh = TOOLBAR_H - 8;
    let mut x = 4;
    for (i, &b) in a.buttons[..4].iter().enumerate() {
        let bw = if i < 2 { 30 } else { 64 };
        move_window(b, x, top + 4, bw, bh);
        x += bw + 4;
    }
    let go_w = 40;
    move_window(a.url_field, x + 4, top + 6, w - x - go_w - 16, bh - 4);
    move_window(a.buttons[4], w - go_w - 4, top + 4, go_w, bh);
    let sbw = unsafe { WinQuerySysValue(HWND_DESKTOP, SV_CXVSCROLL) };
    let vh = top - status_h();
    move_window(a.view, 0, status_h(), w - sbw, vh);
    move_window(a.scrollbar, w - sbw, status_h(), sbw, vh);
    let new_w = w - sbw;
    let resized = new_w != a.view_w;
    a.view_w = new_w;
    a.view_h = vh;
    if resized {
        js_send(JsMsg::Resize(new_w as f32, vh as f32));
    }
    if resized && a.page.is_some() {
        relayout(true);
    } else {
        update_scrollbar();
    }
}

fn set_status(s: &str) {
    let a = app();
    a.status = s.to_string();
    if embedded() {
        embed::tell(&["status", s]);
        return;
    }
    let r = RectL::new(0, 0, rect(a.client).r, STATUS_H);
    unsafe { WinInvalidateRect(a.client, &r, 0) };
}

/// Go to a URL (`record`: add it to the history), with a form body for POST.
fn navigate(url: Url, record: bool, body: Option<(String, Vec<u8>)>) {
    let a = app();
    finish_edit();
    // A fragment of the page shown: just scroll.
    if body.is_none() {
        if let (Some(p), Some(frag)) = (&a.page, url.fragment()) {
            let mut here = p.url.clone();
            here.set_fragment(None);
            let mut there = url.clone();
            there.set_fragment(None);
            if here == there {
                scroll_to_fragment(frag);
                if record {
                    push_history(url.clone());
                }
                set_text(a.url_field, url.as_str());
                return;
            }
        }
    }
    if record {
        push_history(url.clone());
    }
    // The old page's scripts stop.
    if let Some(tx) = a.js.take() {
        let _ = tx.send(JsMsg::Quit);
    }
    a.pending.clear();
    let mode = if std::mem::take(&mut a.reload) { webcore::http::CacheMode::Revalidate } else { webcore::http::CacheMode::Normal };
    set_text(a.url_field, url.as_str());
    if embedded() {
        embed::tell(&["begin", url.as_str()]);
        tell_commands();
    }
    a.loading = true;
    a.started = Some(std::time::Instant::now());
    a.pending_fragment = url.fragment().map(String::from);
    let generation = GENERATION.fetch_add(1, Ordering::SeqCst) + 1;
    set_status(&format!("Loading {url}..."));
    unsafe { WinSetPointer(HWND_DESKTOP, WinQuerySysPointer(HWND_DESKTOP, SPTR_WAIT, 0)) };
    let client = a.client;
    let size = (a.view_w.max(320) as f32, a.view_h.max(200) as f32);
    let (tx, rx) = std::sync::mpsc::channel::<JsMsg>();
    if !NO_JS.load(Ordering::Relaxed) {
        a.js = Some(tx.clone());
    }
    std::thread::spawn(move || {
        let progress = move |s: &str| {
            if GENERATION.load(Ordering::SeqCst) == generation {
                let b = Box::new(s.to_string());
                post(client, WMU_STATUS, Box::into_raw(b) as u32, generation);
            }
        };
        let t0 = std::time::Instant::now();
        let r = loop {
            // A bug in the engine must not take the browser with it.
            let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let b = body.as_ref().map(|(ctype, data)| webcore::http::Body { content_type: ctype, data });
                webcore::page::fetch_dom_mode(&url, b, mode, &progress)
            }))
            .unwrap_or_else(|_| Err(webcore::http::Error::Protocol("WebRS2 failed on this page (a panic)".into())));
            if r.is_err() && RETRY.load(Ordering::Relaxed) && t0.elapsed().as_secs() < 60 {
                std::thread::sleep(std::time::Duration::from_secs(2));
                continue;
            }
            break r;
        };
        let (u, dom, status) = match r {
            Ok(x) => x,
            Err(e) => {
                post(client, WMU_LOADED, Box::into_raw(Box::new(Loaded::Failed(url.clone(), e.to_string()))) as u32, generation);
                return;
            }
        };
        let panicked = || Loaded::Failed(url.clone(), "WebRS2 failed on this page (a panic)".into());
        if NO_JS.load(Ordering::Relaxed) || !webjs::has_scripts(&dom) {
            let l = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let mut page = webcore::page::from_dom(u, dom, size, &progress);
                page.status = status;
                Loaded::Page(Box::new(page))
            }))
            .unwrap_or_else(|_| panicked());
            post(client, WMU_LOADED, Box::into_raw(Box::new(l)) as u32, generation);
            return;
        }
        // Scripts: run them; the thread then stays with the page.
        progress("Running scripts...");
        let tx = std::sync::Mutex::new(tx);
        let notify: webjs::Notify = Arc::new(move |d| {
            let _ = tx.lock().unwrap().send(JsMsg::Xhr(d));
        });
        let fetch_script = Box::new(move |s: &Url| -> Option<String> {
            progress(&format!("Fetching script {s}..."));
            let r = webcore::http::get(s).ok()?;
            (r.status < 400).then(|| webcore::http::decode_text(&r))
        });
        let started = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let opts = webjs::Options { url: u.clone(), size, fetch_script, notify, virtual_time: false };
            let mut rt = webjs::Runtime::start(dom, opts)?;
            let mut cache = webcore::page::SheetCache::default();
            let mut page = webcore::page::from_dom_cached(u.clone(), rt.snapshot(), size, &progress, &mut cache);
            page.status = status;
            let log = rt.take_log();
            script::log(&log, &u, Some(format!("{} scripts, {} errors", rt.scripts, rt.errors)));
            rt.take_dirty();
            rt.take_controls();
            Some((rt, page, cache))
        }));
        let (rt, page, cache) = match started {
            Ok(Some(x)) => x,
            _ => {
                post(client, WMU_LOADED, Box::into_raw(Box::new(panicked())) as u32, generation);
                return;
            }
        };
        post(client, WMU_LOADED, Box::into_raw(Box::new(Loaded::Page(Box::new(page)))) as u32, generation);
        if std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| script::run(rt, rx, client, generation, u.clone(), size, cache, status))).is_err() {
            script::log(&[], &u, Some("the scripts stopped (a panic)".into()));
        }
    });
}

/// A link, a form or a script goes to `u`: when embedded, the control
/// says whether (BeforeNavigate2), and answers `go`.
fn follow(u: Url) {
    if embedded() {
        embed::tell(&["ask", u.as_str()]);
    } else {
        navigate(u, true, None);
    }
}

/// Whether Back and Forward go anywhere, for the control.
fn tell_commands() {
    let a = app();
    let back = a.hist_pos > 0;
    let fwd = a.hist_pos + 1 < a.history.len();
    embed::tell(&["cmds", if back { "1" } else { "0" }, if fwd { "1" } else { "0" }]);
}

/// A line from the control (embed.rs).
fn host(fields: Vec<String>) {
    let a = app();
    let mut f = fields.iter().map(String::as_str);
    let verb = f.next().unwrap_or("");
    let arg = f.next().unwrap_or("");
    match verb {
        "dom" => match &a.js {
            // (No thread when the page failed to load.)
            Some(tx) if tx.send(JsMsg::Dom).is_ok() => {}
            _ => embed::refuse(),
        },
        "html" => {
            let ctype = f.next().unwrap_or("text/html");
            let data = embed::base64(f.next().unwrap_or(""));
            let url = Url::parse(arg).unwrap_or_else(|_| Url::parse("about:blank").unwrap());
            embed::give(url.clone(), ctype.to_string(), data);
            navigate(url, false, None);
        }
        "nav" | "go" => match Url::parse(arg).ok().or_else(|| webcore::parse_user_url(arg)) {
            Some(u) => navigate(u, true, None),
            None => embed::tell(&["done", arg, ""]),
        },
        "back" => command(ID_BACK),
        "forward" => command(ID_FORWARD),
        "reload" => command(ID_RELOAD),
        "stop" => {
            if a.loading {
                // The page being fetched is forgotten.
                GENERATION.fetch_add(1, Ordering::SeqCst);
                a.loading = false;
                unsafe { WinSetPointer(HWND_DESKTOP, WinQuerySysPointer(HWND_DESKTOP, SPTR_ARROW, 0)) };
                let (u, t) = (a.page.as_ref().map(|p| p.url.to_string()).unwrap_or_default(), a.page.as_ref().map(|p| p.title.clone()).unwrap_or_default());
                embed::tell(&["done", &u, &t]);
            }
        }
        "size" => {
            let h: i32 = f.next().and_then(|v| v.parse().ok()).unwrap_or(0);
            let w: i32 = arg.parse().unwrap_or(0);
            move_window(a.client, 0, 0, w, h);
        }
        "focus" => unsafe {
            WinSetFocus(HWND_DESKTOP, a.view);
        },
        "quit" => unsafe {
            WinPostQueueMsg(HMQ.load(Ordering::Relaxed), WM_QUIT, 0, 0);
        },
        _ => {}
    }
}

fn push_history(u: Url) {
    let a = app();
    if a.history.get(a.hist_pos).is_some_and(|h| *h == u) {
        return;
    }
    if !a.history.is_empty() {
        a.history.truncate(a.hist_pos + 1);
    }
    a.history.push(u);
    a.hist_pos = a.history.len() - 1;
}

fn loaded(l: Loaded) {
    let a = app();
    a.loading = false;
    unsafe { WinSetPointer(HWND_DESKTOP, WinQuerySysPointer(HWND_DESKTOP, SPTR_ARROW, 0)) };
    let page = match l {
        Loaded::Page(p) => *p,
        Loaded::Failed(url, e) => {
            let html = format!(
                "<html><head><title>Cannot open the page</title></head><body><h1>Cannot open the page</h1><p>{}</p><p><b>{}</b></p><p><a href=\"{}\">Try again</a></p></body></html>",
                webcore::http::escape(url.as_str()),
                webcore::http::escape(&e),
                webcore::http::escape(url.as_str())
            );
            let dom = webcore::dom::parse(&html);
            webcore::page::from_dom(url, dom, (a.view_w as f32, a.view_h as f32), &|_| {})
        }
    };
    let title = format!("{} - WebRS2", page.title);
    if embedded() {
        embed::tell(&["title", &page.title]);
    } else {
        set_text(a.frame, &title);
    }
    if page.url.scheme() != "about" {
        set_text(a.url_field, page.url.as_str());
    }
    // The history keeps the address the page really came from.
    if let Some(h) = a.history.get_mut(a.hist_pos) {
        *h = page.url.clone();
    }
    a.images.clear();
    a.image_sizes.clear();
    a.controls.clear();
    a.img_src.clear();
    a.bg_raw.clear();
    a.bg_bitmaps.clear();
    a.bg_requested.clear();
    a.focus_link = None;
    init_controls(&page);
    a.page = Some(page);
    a.scroll = 0;
    relayout(false);
    if let Some(f) = a.pending_fragment.take() {
        scroll_to_fragment(&f);
    }
    invalidate(a.view);
    let took = a.started.map(|t| t.elapsed().as_secs_f32()).unwrap_or(0.0);
    let done = format!("Done ({took:.1} s; laid out in {} ms)", a.layout_ms);
    if embedded() {
        let (u, t) = (a.page.as_ref().map(|p| p.url.to_string()).unwrap_or_default(), a.page.as_ref().map(|p| p.title.clone()).unwrap_or_default());
        embed::tell(&["done", &u, &t]);
        tell_commands();
    }
    let n = fetch_new_images();
    if n == 0 {
        set_status(&done);
    } else {
        set_status(&format!("{done}; loading {n} images..."));
    }
}

/// Fetch the images (elements' and backgrounds) not yet asked for;
/// returns how many.
fn fetch_new_images() -> usize {
    let a = app();
    let Some(page) = &a.page else { return 0 };
    let mut list: Vec<(ImgKey, Url)> = Vec::new();
    for (node, url) in &page.images {
        if a.img_src.get(node) != Some(url) {
            a.img_src.insert(*node, url.clone());
            list.push((ImgKey::Node(*node), url.clone()));
        }
    }
    if let Some(l) = &a.laid {
        for u in l.background_urls() {
            if a.bg_requested.insert(u.clone()) {
                list.push((ImgKey::Bg(u.clone()), u));
            }
        }
    }
    if list.is_empty() {
        return 0;
    }
    let n = list.len();
    let generation = GENERATION.load(Ordering::SeqCst);
    let client = a.client;
    std::thread::spawn(move || {
        let mut seen: HashMap<Url, Option<Arc<webcore::image::Image>>> = HashMap::new();
        for (key, url) in list {
            if GENERATION.load(Ordering::SeqCst) != generation {
                return;
            }
            let img = seen
                .entry(url.clone())
                .or_insert_with(|| {
                    let r = webcore::http::get(&url).ok()?;
                    webcore::image::decode(&r.body).map(Arc::new)
                })
                .clone();
            if let Some(img) = img {
                post(client, WMU_IMAGE, Box::into_raw(Box::new((key, img))) as u32, generation);
            }
        }
        post(client, WMU_IMAGES_DONE, 0, generation);
    });
    n
}

/// Bitmaps of the background images that have arrived, over the colours
/// they are painted on.
fn prepare_backgrounds() {
    let a = app();
    let Some(l) = &a.laid else { return };
    for it in l.items.iter().chain(&l.fixed_items) {
        if let Item::BgImage { url, under, .. } = it {
            let key = (url.clone(), *under);
            if !a.bg_bitmaps.contains_key(&key) {
                if let Some(img) = a.bg_raw.get(url) {
                    a.bg_bitmaps.insert(key, Bitmap::from_image(img, *under));
                }
            }
        }
    }
}

/// The scripts changed the page (or its controls).
fn js_update(u: Update) {
    let a = app();
    if let Some(page) = u.page {
        let page = *page;
        if embedded() {
            if a.page.as_ref().is_none_or(|p| p.title != page.title) {
                embed::tell(&["title", &page.title]);
            }
        } else {
            set_text(a.frame, &format!("{} - WebRS2", page.title));
        }
        init_controls(&page);
        a.page = Some(page);
        let scroll = a.scroll;
        relayout(false);
        a.scroll = scroll;
        clamp_scroll();
        update_scrollbar();
        fetch_new_images();
    }
    if let Some(p) = &a.page {
        for (node, value, checked) in u.controls {
            let shown = if p.dom.element(node).is_some_and(|e| e.is("select")) {
                // A select shows its option's text.
                p.dom.descendants(node)
                    .find(|&o| p.dom.element(o).is_some_and(|e| e.is("option")) && p.dom.element(o).and_then(|e| e.attr("value")).map(String::from).unwrap_or_else(|| p.dom.text_content(o).trim().to_string()) == value)
                    .map(|o| p.dom.text_content(o).trim().to_string())
                    .unwrap_or(value)
            } else {
                value
            };
            let s = a.controls.entry(node).or_default();
            s.value = shown;
            s.checked = checked;
        }
    }
    invalidate(a.view);
    js_send(JsMsg::Ack);
}

/// What the scripts asked for.
fn js_action(act: webjs::Action) {
    match act {
        webjs::Action::Navigate(u) => follow(u),
        webjs::Action::Reload => command(ID_RELOAD),
        webjs::Action::History(d) if d < 0 => command(ID_BACK),
        webjs::Action::History(d) if d > 0 => command(ID_FORWARD),
        webjs::Action::History(_) => command(ID_RELOAD),
        webjs::Action::Submit(form) => submit(form),
        webjs::Action::Alert(t) if embedded() => message(app().client, &t, "Message from webpage"),
        webjs::Action::Alert(t) => set_status(&format!("Alert: {t}")),
    }
}

/// The controls' states from the document, for those not known yet.
fn init_controls(page: &Page) {
    let a = app();
    let dom = &page.dom;
    for n in dom.descendants(webcore::dom::Dom::DOCUMENT) {
        let Some(e) = dom.element(n) else { continue };
        if a.controls.contains_key(&n) {
            continue;
        }
        let st = match &*e.name.local {
            "input" => {
                let ty = e.attr("type").unwrap_or("text").to_ascii_lowercase();
                let value = e.attr("value").map(String::from).unwrap_or_else(|| match ty.as_str() {
                    "submit" => "Submit".into(),
                    "reset" => "Reset".into(),
                    _ => String::new(),
                });
                ControlState { value, checked: e.attr("checked").is_some() }
            }
            "textarea" => ControlState { value: dom.text_content(n), checked: false },
            "select" => {
                let opts: Vec<NodeId> = dom.descendants(n).filter(|&o| dom.element(o).is_some_and(|e| e.is("option"))).collect();
                let sel = opts.iter().copied().find(|&o| dom.element(o).unwrap().attr("selected").is_some()).or(opts.first().copied());
                ControlState { value: sel.map(|o| dom.text_content(o).trim().to_string()).unwrap_or_default(), checked: false }
            }
            _ => continue,
        };
        a.controls.insert(n, st);
    }
}

fn relayout(restyle: bool) {
    let a = app();
    let Some(page) = a.page.as_mut() else { return };
    let width = a.view_w.max(100) as f32;
    if restyle && (page.style_width - width).abs() >= 1.0 && !page.sheets.is_empty() {
        page.restyle((width, a.view_h as f32));
    }
    let fonts = a.fonts.as_mut().unwrap();
    fonts.forget_current();
    let t0 = std::time::Instant::now();
    let height = a.view_h.max(100) as f32;
    let laid = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| webcore::layout::layout_viewport(&page.dom, &page.styles, &page.url, (width, height), fonts, &a.image_sizes)));
    match laid {
        Ok(l) => {
            // Inline SVG is drawn at its laid out size, over what is behind it.
            for it in &l.items {
                if let Item::Svg { r, node, bg } = it {
                    let (w, h) = (r.w.round().max(1.0) as u32, r.h.round().max(1.0) as u32);
                    if a.images.get(node).is_none_or(|b| b.w != w || b.h != h) {
                        a.images.insert(*node, Bitmap::from_image(&webcore::svg::render(&page.dom, &page.styles, *node, w, h), *bg));
                    }
                }
            }
            a.laid = Some(l);
            a.layout_ms = t0.elapsed().as_millis();
            prepare_backgrounds();
        }
        Err(_) => {
            a.laid = None;
            set_status("WebRS2 failed to lay out this page (a panic)");
        }
    }
    clamp_scroll();
    update_scrollbar();
    invalidate(a.view);
}

fn max_scroll() -> i32 {
    let a = app();
    let h = a.laid.as_ref().map_or(0.0, |l| l.height) as i32;
    (h - a.view_h).max(0)
}

fn clamp_scroll() {
    let a = app();
    a.scroll = a.scroll.clamp(0, max_scroll());
}

fn update_scrollbar() {
    let a = app();
    let max = max_scroll();
    a.scroll_scale = (max / 30000 + 1).max(1);
    let s = a.scroll_scale;
    send(a.scrollbar, SBM_SETSCROLLBAR, (a.scroll / s) as u32, mp(0, (max / s) as u32));
    let total = a.laid.as_ref().map_or(1.0, |l| l.height) as i32;
    send(a.scrollbar, SBM_SETTHUMBSIZE, mp((a.view_h / s) as u32, (total.max(1) / s) as u32), 0);
}

fn scroll_to(y: i32) {
    let a = app();
    let old = a.scroll;
    a.scroll = y;
    clamp_scroll();
    if a.scroll != old {
        finish_edit();
        update_scrollbar();
        invalidate(a.view);
    }
}

fn scroll_to_fragment(frag: &str) {
    let a = app();
    let Some(l) = &a.laid else { return };
    let frag = webcore::http::percent_decode(frag);
    if let Some((_, y)) = l.anchors.iter().find(|(id, _)| *id == frag) {
        scroll_to(*y as i32);
    }
}

fn paint_view(hwnd: u32) {
    let a = app();
    let mut upd = RectL::default();
    let hps = unsafe { WinBeginPaint(hwnd, a.hps, &mut upd) };
    let bg = a.laid.as_ref().map_or(0xffffff, |l| l.background & 0xff_ffff) as i32;
    unsafe {
        GpiSetColor(hps, bg);
        GpiMove(hps, &pt(upd.l, upd.b));
        GpiBox(hps, DRO_FILL, &pt(upd.r - 1, upd.t - 1), 0, 0);
    }
    if let (Some(laid), Some(page)) = (&a.laid, &a.page) {
        let top = (a.scroll + (a.view_h - upd.t)) as f32;
        let bottom = (a.scroll + (a.view_h - upd.b)) as f32;
        let fonts = a.fonts.as_mut().unwrap();
        let mut p = Painter { hps, fonts, height: a.view_h, scroll: a.scroll, x_off: 0 };
        p.paint_items(&laid.items, laid.background, top, bottom, &a.images, &a.bg_bitmaps, &a.bg_raw, &a.controls, &page.dom);
        if let Some(f) = a.focus_link {
            for (r, i) in &laid.link_rects {
                if *i == f {
                    p.focus_rect(r.x - 1.0, r.y, r.w + 2.0, r.h);
                }
            }
        }
        // Fixed boxes, where the viewport is.
        if !laid.fixed_items.is_empty() {
            p.scroll = 0;
            let (vt, vb) = ((a.view_h - upd.t) as f32, (a.view_h - upd.b) as f32);
            p.paint_items(&laid.fixed_items, laid.background, vt, vb, &a.images, &a.bg_bitmaps, &a.bg_raw, &a.controls, &page.dom);
        }
    }
    unsafe { WinEndPaint(hps) };
}

fn paint_client(hwnd: u32) {
    let a = app();
    let mut upd = RectL::default();
    let hps = unsafe { WinBeginPaint(hwnd, 0, &mut upd) };
    let r = rect(hwnd);
    unsafe {
        WinFillRect(hps, &r, SYSCLR_DIALOGBACKGROUND);
        let mut sr = RectL::new(6, 0, r.r - 6, STATUS_H);
        let t = webcore::codepage::encode(&a.status, 850);
        WinDrawText(hps, t.len() as i32, t.as_ptr(), &mut sr, SYSCLR_WINDOWTEXT, SYSCLR_DIALOGBACKGROUND, DT_LEFT | DT_VCENTER);
        WinEndPaint(hps);
    }
}

/// Page coordinates of a view point, and the viewport's y.
fn page_xy(mp1: u32) -> (f32, f32, f32) {
    let a = app();
    let (x, y) = ((mp1 & 0xffff) as i16 as i32, (mp1 >> 16) as i16 as i32);
    (x as f32, (a.scroll + a.view_h - y) as f32, (a.view_h - y) as f32)
}

fn link_at(x: f32, y: f32, vy: f32) -> Option<usize> {
    app().laid.as_ref()?.link_at(x, y, vy)
}

/// The control at a point; `true` if it is in a fixed box (its rectangle
/// is then in viewport coordinates).
fn control_at(x: f32, y: f32, vy: f32) -> Option<(NodeId, ControlKind, webcore::layout::Rect, bool)> {
    let a = app();
    let l = a.laid.as_ref()?;
    let find = |items: &[Item], y: f32| {
        items.iter().rev().find_map(|it| match it {
            Item::Control { r, node, kind, .. } if r.contains(x, y) => Some((*node, *kind, *r)),
            _ => None,
        })
    };
    if let Some((n, k, r)) = find(&l.fixed_items, vy) {
        return Some((n, k, r, true));
    }
    if l.fixed_boxes.iter().any(|(r, _)| r.contains(x, vy)) {
        return None;
    }
    find(&l.items, y).map(|(n, k, r)| (n, k, r, false))
}

fn click(mp1: u32) {
    let a = app();
    let (x, y, vy) = page_xy(mp1);
    finish_edit();
    let at = Some((x, vy));
    let target = a.laid.as_ref().and_then(|l| l.element_at(x, y, vy)).unwrap_or(usize::MAX);
    // The press and release come before the click (one message each: the
    // window has no separate button-down handling for scripts).
    let pressed = control_at(x, y, vy).map(|c| c.0).unwrap_or(target);
    fire_with("mousedown", pressed, Then::None, None, None, at);
    fire_with("mouseup", pressed, Then::None, None, None, at);
    if let Some((node, kind, r, fixed)) = control_at(x, y, vy) {
        match kind {
            ControlKind::Text | ControlKind::Password | ControlKind::TextArea => {
                fire_with("click", node, Then::None, None, None, at);
                start_edit(node, r, fixed);
            }
            ControlKind::Checkbox => {
                let mut on = false;
                if let Some(s) = a.controls.get_mut(&node) {
                    s.checked = !s.checked;
                    on = s.checked;
                }
                invalidate(a.view);
                fire_with("click", node, Then::None, None, Some(on), at);
                fire("input", node, Then::None);
                fire("change", node, Then::None);
            }
            ControlKind::Radio => {
                let name = a.page.as_ref().and_then(|p| p.dom.element(node)).and_then(|e| e.attr("name")).map(String::from);
                if let (Some(name), Some(p)) = (name, a.page.as_ref()) {
                    for (n, s) in a.controls.iter_mut() {
                        if p.dom.element(*n).is_some_and(|e| e.attr("name") == Some(&name) && e.attr("type").is_some_and(|t| t.eq_ignore_ascii_case("radio"))) {
                            s.checked = *n == node;
                        }
                    }
                }
                if let Some(s) = a.controls.get_mut(&node) {
                    s.checked = true;
                }
                invalidate(a.view);
                fire_with("click", node, Then::None, None, Some(true), at);
                fire("input", node, Then::None);
                fire("change", node, Then::None);
            }
            ControlKind::Select => {
                // The next option.
                let mut value = None;
                if let Some(p) = &a.page {
                    let opts: Vec<NodeId> = p.dom.descendants(node).filter(|&o| p.dom.element(o).is_some_and(|e| e.is("option"))).collect();
                    let text = |o: NodeId| p.dom.text_content(o).trim().to_string();
                    if let Some(s) = a.controls.get_mut(&node) {
                        if !opts.is_empty() {
                            let i = opts.iter().position(|&o| text(o) == s.value).map_or(0, |i| (i + 1) % opts.len());
                            s.value = text(opts[i]);
                            value = Some(p.dom.element(opts[i]).and_then(|e| e.attr("value")).map(String::from).unwrap_or_else(|| text(opts[i])));
                        }
                    }
                }
                invalidate(a.view);
                fire_with("click", node, Then::None, None, None, at);
                fire_with("input", node, Then::None, value, None, None);
                fire("change", node, Then::None);
            }
            ControlKind::Submit | ControlKind::Image => fire_with("click", node, Then::SubmitFrom(node), None, None, at),
            ControlKind::Button | ControlKind::ButtonBox => {
                let is_submit = a.page.as_ref().and_then(|p| p.dom.element(node)).is_some_and(|e| e.is("button") && e.attr("type").is_none_or(|t| t.eq_ignore_ascii_case("submit")));
                let target = if kind == ControlKind::ButtonBox && target != usize::MAX { target } else { node };
                fire_with("click", target, if is_submit { Then::SubmitFrom(node) } else { Then::None }, None, None, at);
            }
        }
        return;
    }
    let then = match link_at(x, y, vy) {
        Some(i) => Then::Navigate(a.laid.as_ref().unwrap().links[i].clone()),
        None => Then::None,
    };
    fire_with("click", target, then, None, None, at);
}

fn start_edit(node: NodeId, r: webcore::layout::Rect, fixed: bool) {
    let a = app();
    let x = r.x as i32;
    let ytop = a.view_h - (r.y as i32 - if fixed { 0 } else { a.scroll });
    let h = r.h as i32;
    let value = a.controls.get(&node).map(|s| s.value.clone()).unwrap_or_default();
    let t = z(&value);
    let hwnd = unsafe {
        WinCreateWindow(a.view, WC | WC_ENTRYFIELD as u32, t.as_ptr(), WS_VISIBLE | ES_AUTOSCROLL, x + 2, ytop - h + 2, r.w as i32 - 4, h - 4, a.view, HWND_TOP, ID_EDIT, core::ptr::null(), core::ptr::null())
    };
    if hwnd == 0 {
        return;
    }
    send(hwnd, EM_SETTEXTLIMIT, 1000, 0);
    EDIT_PROC.store(unsafe { WinSubclassWindow(hwnd, edit_proc) }, Ordering::Relaxed);
    unsafe { WinSetFocus(HWND_DESKTOP, hwnd) };
    a.editing = Some((node, hwnd));
    a.edit_start = value.clone();
    a.edit_last = value;
    fire("focus", node, Then::None);
}

fn finish_edit() {
    let a = app();
    if let Some((node, hwnd)) = a.editing.take() {
        let v = text(hwnd);
        if let Some(s) = a.controls.get_mut(&node) {
            s.value = v.clone();
        }
        unsafe {
            WinSetFocus(HWND_DESKTOP, a.view);
            WinDestroyWindow(hwnd);
        }
        invalidate(a.view);
        if v != a.edit_last {
            a.edit_last = v.clone();
            fire_with("input", node, Then::None, Some(v.clone()), None, None);
        }
        if v != a.edit_start {
            fire_with("change", node, Then::None, Some(v), None, None);
        }
        fire("blur", node, Then::None);
    }
}

fn form_encode(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'*' => out.push(b as char),
            b' ' => out.push('+'),
            b => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// Send the form `from` (a submit control) belongs to.
fn submit(from: NodeId) {
    let a = app();
    let Some(page) = &a.page else { return };
    let dom = &page.dom;
    let mut f = Some(from);
    while let Some(n) = f {
        if dom.element(n).is_some_and(|e| e.is("form")) {
            break;
        }
        f = dom.nodes[n].parent;
    }
    let Some(form) = f else { return };
    let fe = dom.element(form).unwrap();
    let mut pairs: Vec<(String, String)> = Vec::new();
    for n in dom.descendants(form) {
        let Some(e) = dom.element(n) else { continue };
        let Some(name) = e.attr("name") else { continue };
        if e.attr("disabled").is_some() {
            continue;
        }
        let st = a.controls.get(&n);
        match &*e.name.local {
            "input" => {
                let ty = e.attr("type").unwrap_or("text").to_ascii_lowercase();
                match ty.as_str() {
                    "checkbox" | "radio" => {
                        if st.is_some_and(|s| s.checked) {
                            pairs.push((name.into(), e.attr("value").unwrap_or("on").into()));
                        }
                    }
                    "submit" | "image" | "button" | "reset" => {
                        if n == from && ty == "submit" {
                            pairs.push((name.into(), e.attr("value").unwrap_or("Submit").into()));
                        }
                    }
                    "hidden" => pairs.push((name.into(), e.attr("value").unwrap_or("").into())),
                    _ => pairs.push((name.into(), st.map(|s| s.value.clone()).unwrap_or_default())),
                }
            }
            "textarea" => pairs.push((name.into(), st.map(|s| s.value.clone()).unwrap_or_default())),
            "select" => {
                let shown = st.map(|s| s.value.clone()).unwrap_or_default();
                let opt = dom.descendants(n).find(|&o| dom.element(o).is_some_and(|e| e.is("option")) && dom.text_content(o).trim() == shown);
                let v = opt.and_then(|o| dom.element(o).unwrap().attr("value").map(String::from)).unwrap_or(shown);
                pairs.push((name.into(), v));
            }
            "button" => {
                if n == from {
                    pairs.push((name.into(), e.attr("value").unwrap_or("").into()));
                }
            }
            _ => {}
        }
    }
    let query = pairs.iter().map(|(k, v)| format!("{}={}", form_encode(k), form_encode(v))).collect::<Vec<_>>().join("&");
    let action = fe.attr("action").unwrap_or("");
    let Ok(mut url) = page.url.join(action) else { return };
    url.set_fragment(None);
    if fe.attr("method").is_some_and(|m| m.eq_ignore_ascii_case("post")) {
        navigate(url, true, Some(("application/x-www-form-urlencoded".into(), query.into_bytes())));
    } else {
        url.set_query(Some(&query));
        navigate(url, true, None);
    }
}

fn command(id: u32) {
    let a = app();
    match id {
        ID_BACK => {
            if a.hist_pos > 0 {
                a.hist_pos -= 1;
                navigate(a.history[a.hist_pos].clone(), false, None);
            }
        }
        ID_FORWARD => {
            if a.hist_pos + 1 < a.history.len() {
                a.hist_pos += 1;
                navigate(a.history[a.hist_pos].clone(), false, None);
            }
        }
        ID_RELOAD => {
            if let Some(u) = a.history.get(a.hist_pos).cloned() {
                a.reload = true;
                navigate(u, false, None);
            }
        }
        ID_HOME => navigate(Url::parse(HOME).unwrap(), true, None),
        ID_GO => {
            let t = text(a.url_field);
            match webcore::parse_user_url(&t) {
                Some(u) => {
                    navigate(u, true, None);
                    unsafe { WinSetFocus(HWND_DESKTOP, a.view) };
                }
                None => message(a.frame, &format!("\"{t}\" is not an address."), "WebRS2"),
            }
        }
        _ => {}
    }
}

/// Move the focus to the next (or previous) link in document order.
fn next_link(forward: bool) {
    let a = app();
    let Some(l) = &a.laid else { return };
    // Links in the order they appear.
    let mut order: Vec<usize> = Vec::new();
    for (_, i) in &l.link_rects {
        if !order.contains(i) {
            order.push(*i);
        }
    }
    if order.is_empty() {
        return;
    }
    let pos = a.focus_link.and_then(|f| order.iter().position(|&i| i == f));
    let next = match (pos, forward) {
        (None, true) => 0,
        (None, false) => order.len() - 1,
        (Some(p), true) => (p + 1) % order.len(),
        (Some(p), false) => (p + order.len() - 1) % order.len(),
    };
    let link = order[next];
    a.focus_link = Some(link);
    let url = l.links[link].to_string();
    if let Some((r, _)) = l.link_rects.iter().find(|(_, i)| *i == link) {
        let (top, bottom) = (r.y as i32, (r.y + r.h) as i32);
        if top < a.scroll || bottom > a.scroll + a.view_h {
            scroll_to(top - a.view_h / 3);
        }
    }
    set_status(&url);
    invalidate(a.view);
}

fn key(mp1: u32, mp2: u32) -> bool {
    let a = app();
    key_event(usize::MAX, mp1, mp2);
    let fl = lo(mp1);
    if fl & KC_KEYUP != 0 {
        return false;
    }
    let line = 40;
    let page = (a.view_h - 40).max(line);
    if fl & KC_VIRTUALKEY != 0 {
        let vk = hi(mp2) as u16;
        match vk {
            VK_DOWN => scroll_to(a.scroll + line),
            VK_UP => scroll_to(a.scroll - line),
            VK_PAGEDOWN | VK_SPACE => scroll_to(a.scroll + page),
            VK_PAGEUP => scroll_to(a.scroll - page),
            VK_HOME if fl & KC_CTRL != 0 || true => scroll_to(0),
            VK_END => scroll_to(i32::MAX / 2),
            VK_LEFT if fl & KC_ALT != 0 => command(ID_BACK),
            VK_RIGHT if fl & KC_ALT != 0 => command(ID_FORWARD),
            VK_BACKSPACE => command(ID_BACK),
            VK_F5 => command(ID_RELOAD),
            VK_TAB => next_link(fl & KC_SHIFT == 0),
            VK_ENTER | VK_NEWLINE => {
                let target = a.focus_link.and_then(|i| a.laid.as_ref().map(|l| l.links[i].clone()));
                match target {
                    Some(u) => {
                        // Enter on a link is a click on it.
                        let node = a.laid.as_ref().and_then(|l| l.link_rects.iter().find(|(_, i)| Some(*i) == a.focus_link).map(|(r, _)| (r.x + 1.0, r.y + 1.0)))
                            .and_then(|(x, y)| a.laid.as_ref().and_then(|l| l.boxes.iter().rev().find(|(r, _)| r.contains(x, y)).map(|(_, n)| *n)))
                            .unwrap_or(usize::MAX);
                        fire("click", node, Then::Navigate(u));
                    }
                    None => return false,
                }
            }
            0x07 /* VK_BACKTAB */ => next_link(false),
            _ => return false,
        }
        return true;
    }
    if fl & KC_CHAR != 0 && fl & KC_CTRL != 0 && matches!(lo(mp2), 0x0c | 0x6c | 0x4c) && !embedded() {
        unsafe { WinSetFocus(HWND_DESKTOP, a.url_field) };
        send(a.url_field, EM_SETSEL, mp(0, 2000), 0);
        return true;
    }
    false
}

extern "C" fn client_proc(hwnd: u32, msg: u32, mp1: u32, mp2: u32) -> u32 {
    match msg {
        WM_CREATE => {
            app().client = hwnd;
            create_children(hwnd);
            0
        }
        WM_SIZE => {
            layout_children();
            0
        }
        WM_PAINT => {
            paint_client(hwnd);
            0
        }
        WM_ERASEBACKGROUND => 0,
        WMU_HOST => {
            if mp1 == 0 {
                // The control has gone.
                unsafe { WinPostQueueMsg(HMQ.load(Ordering::Relaxed), WM_QUIT, 0, 0) };
            } else {
                host(*unsafe { Box::from_raw(mp1 as *mut Vec<String>) });
            }
            0
        }
        WM_DESTROY if embedded() => {
            // The control's window went (its program ended): a message to
            // this window would not arrive any more.
            unsafe { WinPostQueueMsg(HMQ.load(Ordering::Relaxed), WM_QUIT, 0, 0) };
            0
        }
        WM_COMMAND => {
            command(lo(mp1));
            0
        }
        WM_CONTROL if lo(mp1) == ID_EDIT && hi(mp1) == EN_KILLFOCUS => {
            finish_edit();
            0
        }
        WM_VSCROLL => {
            let a = app();
            let s = a.scroll_scale;
            let cmd = hi(mp2);
            let page = (a.view_h - 40).max(40);
            match cmd {
                SB_LINEUP => scroll_to(a.scroll - 40),
                SB_LINEDOWN => scroll_to(a.scroll + 40),
                SB_PAGEUP => scroll_to(a.scroll - page),
                SB_PAGEDOWN => scroll_to(a.scroll + page),
                SB_SLIDERTRACK | SB_SLIDERPOSITION => scroll_to(lo(mp2) as i16 as i32 * s),
                _ => {}
            }
            0
        }
        WM_CHAR => {
            if key(mp1, mp2) {
                1
            } else {
                other_key(hwnd, msg, mp1, mp2)
            }
        }
        WMU_STATUS => {
            let s = unsafe { Box::from_raw(mp1 as *mut String) };
            if mp2 == GENERATION.load(Ordering::SeqCst) {
                set_status(&s);
            }
            0
        }
        WMU_LOADED => {
            let l = unsafe { Box::from_raw(mp1 as *mut Loaded) };
            if mp2 == GENERATION.load(Ordering::SeqCst) {
                loaded(*l);
            }
            0
        }
        WMU_JSUPDATE => {
            let u = unsafe { Box::from_raw(mp1 as *mut Update) };
            if mp2 == GENERATION.load(Ordering::SeqCst) {
                js_update(*u);
            }
            0
        }
        WMU_JSREPLY => {
            if mp2 == GENERATION.load(Ordering::SeqCst) {
                let a = app();
                if let Some(d) = a.pending.remove(&(mp1 & 0x7fff_ffff)) {
                    if mp1 >> 31 == 0 {
                        run_default(d);
                    }
                }
            }
            0
        }
        WMU_JSACTION => {
            let act = unsafe { Box::from_raw(mp1 as *mut webjs::Action) };
            if mp2 == GENERATION.load(Ordering::SeqCst) {
                js_action(*act);
            }
            0
        }
        WMU_IMAGE => {
            let b = unsafe { Box::from_raw(mp1 as *mut (ImgKey, Arc<webcore::image::Image>)) };
            if mp2 == GENERATION.load(Ordering::SeqCst) {
                let a = app();
                let (key, img) = *b;
                let node = match key {
                    ImgKey::Node(n) => n,
                    ImgKey::Bg(u) => {
                        a.bg_raw.insert(u, img);
                        prepare_backgrounds();
                        invalidate(a.view);
                        return 0;
                    }
                };
                let bg = a.laid.as_ref().map_or(0xffffff, |l| l.background);
                a.images.insert(node, Bitmap::from_image(&img, bg));
                let had = a.image_sizes.insert(node, (img.w, img.h));
                if had.is_none() {
                    // New sizes: lay out again soon (once for many).
                    if !a.relayout_pending {
                        a.relayout_pending = true;
                        unsafe { WinStartTimer(a.hab, hwnd, TIMER_RELAYOUT, 400) };
                    }
                } else {
                    invalidate(a.view);
                }
            }
            0
        }
        WMU_IMAGES_DONE => {
            if mp2 == GENERATION.load(Ordering::SeqCst) {
                let a = app();
                let took = a.started.map(|t| t.elapsed().as_secs_f32()).unwrap_or(0.0);
                set_status(&format!("Done ({took:.1} s with images; laid out in {} ms)", a.layout_ms));
            }
            0
        }
        WM_TIMER if lo(mp1) == TIMER_RELAYOUT => {
            let a = app();
            unsafe { WinStopTimer(a.hab, hwnd, TIMER_RELAYOUT) };
            if a.relayout_pending {
                a.relayout_pending = false;
                relayout(false);
            }
            0
        }
        _ => unsafe { WinDefWindowProc(hwnd, msg, mp1, mp2) },
    }
}

extern "C" fn view_proc(hwnd: u32, msg: u32, mp1: u32, mp2: u32) -> u32 {
    match msg {
        WM_PAINT => {
            paint_view(hwnd);
            0
        }
        WM_ERASEBACKGROUND => 0,
        WM_BUTTON1DOWN => {
            unsafe { WinSetFocus(HWND_DESKTOP, hwnd) };
            1
        }
        WM_BUTTON1CLICK => {
            click(mp1);
            1
        }
        WM_MOUSEMOVE => {
            let a = app();
            let (x, y, vy) = page_xy(mp1);
            let l = link_at(x, y, vy);
            if l != a.hover {
                a.hover = l;
                match l {
                    Some(i) => {
                        let u = a.laid.as_ref().unwrap().links[i].to_string();
                        set_status(&u);
                    }
                    None => set_status(if a.loading { "Loading..." } else { "Done" }),
                }
            }
            unsafe { WinSetPointer(HWND_DESKTOP, WinQuerySysPointer(HWND_DESKTOP, if a.loading { SPTR_WAIT } else { SPTR_ARROW }, 0)) };
            1
        }
        WM_CHAR => {
            if key(mp1, mp2) {
                1
            } else {
                other_key(hwnd, msg, mp1, mp2)
            }
        }
        WM_VSCROLL => send(app().client, msg, mp1, mp2),
        WM_CONTROL if lo(mp1) == ID_EDIT && hi(mp1) == EN_KILLFOCUS => {
            finish_edit();
            0
        }
        _ => unsafe { WinDefWindowProc(hwnd, msg, mp1, mp2) },
    }
}
