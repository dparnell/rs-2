//! PAGE64: load a page in Servo, without a window, and save a picture of it.
//!
//!   PAGE64 URL-or-file OUT.PNG [options]
//!
//!   --size WxH       the window's size (1024x768)
//!   --wait SECONDS   the longest to wait for the page (60)
//!   --before FILE    a script that each page runs before its own
//!   --until TITLE    wait (as long as --wait says) until the page is called so
//!   --ca FILE        trust the certificates in this PEM file, not Mozilla's
//!   --eval SCRIPT    run this in the loaded page and print its value
//!   --profile DIR    keep cookies, local storage and the like there
//!   --camera YES|NO  let pages use the cameras, or not (not)
//!   --log            print Servo's log (RS2_LOG=debug, info, warn)

extern crate rs2libc as _;

use jsengine as _;
use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use servo::*;


/// Set when Servo wants spin_event_loop called.
#[derive(Clone, Default)]
struct Waker(Arc<(Mutex<bool>, Condvar)>);

impl EventLoopWaker for Waker {
    fn clone_box(&self) -> Box<dyn EventLoopWaker> {
        Box::new(self.clone())
    }
    fn wake(&self) {
        *self.0.0.lock().unwrap() = true;
        self.0.1.notify_one();
    }
}

impl Waker {
    fn wait(&self, at_most: Duration) {
        let mut woken = self.0.0.lock().unwrap();
        if !*woken {
            woken = self.0.1.wait_timeout(woken, at_most).unwrap().0;
        }
        *woken = false;
    }
}

#[derive(Default)]
struct Page {
    complete: Cell<bool>,
    title: RefCell<Option<String>>,
    crashed: RefCell<Option<String>>,
    camera: bool,
}

impl WebViewDelegate for Page {
    fn notify_new_frame_ready(&self, view: WebView) {
        let start = Instant::now();
        view.paint();
        log::info!("painted in {} ms", start.elapsed().as_millis());
    }
    fn notify_load_status_changed(&self, _view: WebView, status: LoadStatus) {
        self.complete.set(matches!(status, LoadStatus::Complete));
    }
    fn notify_page_title_changed(&self, _view: WebView, title: Option<String>) {
        *self.title.borrow_mut() = title;
    }
    fn notify_crashed(&self, _view: WebView, reason: String, backtrace: Option<String>) {
        *self.crashed.borrow_mut() = Some(format!("{reason} {}", backtrace.unwrap_or_default()));
    }
    fn request_permission(&self, view: WebView, r: PermissionRequest) {
        let page = capture::asked(&view.id().to_string());
        println!("permission {:?}: {:?}", r.feature(), page.as_ref().map(|p| &p.site));
        if self.camera && matches!(r.feature(), PermissionFeature::Camera) { r.allow() } else { r.deny() }
    }
    fn show_console_message(&self, _view: WebView, level: ConsoleLogLevel, message: String) {
        println!("console {level:?}: {message}");
    }
}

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

struct Options {
    url: url::Url,
    out: String,
    size: (u32, u32),
    wait: u64,
    ca: Option<String>,
    script: Option<String>,
    until: Option<String>,
    before: Option<String>,
    profile: Option<PathBuf>,
    camera: bool,
}

fn options() -> Result<Options, String> {
    let mut o = Options { url: url::Url::parse("about:blank").unwrap(), out: String::new(), size: (1024, 768), wait: 60, ca: None, script: None, until: None, before: None, profile: None, camera: false };
    let mut plain = Vec::new();
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        let mut value = || args.next().ok_or(format!("{a} needs a value"));
        match a.as_str() {
            "--size" => {
                let v = value()?;
                o.size = v.split_once('x').and_then(|(w, h)| Some((w.parse().ok()?, h.parse().ok()?))).ok_or(format!("--size {v}: not WxH"))?;
            }
            "--wait" => o.wait = value()?.parse().map_err(|_| "--wait needs a number")?,
            "--ca" => o.ca = Some(value()?),
            "--until" => o.until = Some(value()?),
            "--before" => o.before = Some(value()?),
            "--eval" => o.script = Some(value()?),
            "--camera" => o.camera = value()?.eq_ignore_ascii_case("yes"),
            "--profile" => o.profile = Some(value()?.into()),
            "--log" => {
                let level = std::env::var("RS2_LOG").ok().and_then(|l| l.parse().ok()).unwrap_or(log::LevelFilter::Warn);
                log::set_logger(&Log).unwrap();
                log::set_max_level(level);
            }
            _ if a.starts_with("--") => return Err(format!("{a}: no such option")),
            _ => plain.push(a),
        }
    }
    let [page, out] = <[String; 2]>::try_from(plain).map_err(|_| "usage: PAGE64 URL-or-file OUT.PNG [--size WxH] [--wait SECONDS] [--ca FILE] [--before FILE] [--eval SCRIPT] [--profile DIR] [--camera YES|NO] [--log]")?;
    o.out = out;
    // "C:\X.HTM" parses as a URL with the scheme c.
    o.url = match url::Url::parse(&page) {
        Ok(u) if u.scheme().len() > 1 => u,
        _ => {
            let path = std::fs::canonicalize(&page).map_err(|e| format!("{page}: {e}"))?;
            url::Url::parse(&format!("file:///{}", path.display().to_string().replace('\\', "/").trim_start_matches('/'))).map_err(|e| format!("{page}: {e}"))?
        }
    };
    Ok(o)
}

fn run(o: Options) -> Result<(), String> {
    let start = Instant::now();
    let took = |what: &str| println!("{what}: {} ms", start.elapsed().as_millis());
    // (Deprecated for having no post-quantum key exchange.)
    #[allow(deprecated)]
    rustls::crypto::ring::default_provider().install_default().map_err(|_| "no TLS provider")?;
    let size = dpi::PhysicalSize { width: o.size.0, height: o.size.1 };
    let context = Rc::new(embed::gl::Context::new(size, None)?);
    took(&context.describe());
    let waker = Waker::default();
    let temporary = if o.profile.is_none() { Some(embed::temporary_folder(Path::new(&o.out.replace('\\', "/")).parent())?) } else { None };
    let profile = o.profile.or(temporary.as_ref().map(|t| t.path().into()));
    let ca = match (o.ca, &profile) {
        (None, Some(p)) => {
            let file = p.join("roots.pem");
            std::fs::write(&file, embed::roots::pem()).map_err(|e| format!("{}: {e}", file.display()))?;
            file.to_str().map(String::from)
        }
        (ca, _) => ca,
    };
    let opts = Opts { certificate_path: ca, config_dir: profile, ..Default::default() };
    let servo = ServoBuilder::default().opts(opts).preferences(embed::preferences()).event_loop_waker(Box::new(waker.clone())).build();
    took("Servo started");
    let page = Rc::new(Page { camera: o.camera, ..Default::default() });
    let mut view = WebViewBuilder::new(&servo, context.clone()).url(o.url).delegate(page.clone());
    if let Some(file) = &o.before {
        let script = std::fs::read_to_string(file).map_err(|e| format!("{file}: {e}"))?;
        let all = Rc::new(servo::UserContentManager::new(&servo));
        all.add_script(Rc::new(servo::UserScript::new(script, None)));
        view = view.user_content_manager(all);
    }
    let view = view.build();
    let until = Cell::new(start + Duration::from_secs(o.wait));
    let spin = |done: &dyn Fn() -> bool| {
        while !done() && page.crashed.borrow().is_none() && Instant::now() < until.get() {
            servo.spin_event_loop();
            waker.wait(Duration::from_millis(50));
        }
        done()
    };
    let loaded = spin(&|| page.complete.get());
    if let Some(reason) = &*page.crashed.borrow() {
        return Err(format!("the page crashed: {reason}"));
    }
    took(if loaded { "loaded" } else { "not loaded in time" });
    if let Some(title) = o.until {
        let there = spin(&|| page.title.borrow().as_ref() == Some(&title));
        took(if there { "title" } else { "no such title in time" });
    }
    // (These have time of their own.)
    until.set(until.get().max(Instant::now() + Duration::from_secs(20)));
    if let Some(script) = o.script {
        let value = Rc::new(RefCell::new(None));
        let v = value.clone();
        view.evaluate_javascript(script, move |r| *v.borrow_mut() = Some(r));
        spin(&|| value.borrow().is_some());
        println!("value: {:?}", value.borrow());
    }
    // The picture is taken when fonts, images and the frame are ready.
    let image = Rc::new(RefCell::new(None));
    let i = image.clone();
    view.take_screenshot(None, move |r| *i.borrow_mut() = Some(r));
    if !spin(&|| image.borrow().is_some()) {
        return Err("no picture in time".into());
    }
    let image = image.take().unwrap().map_err(|e| format!("no picture: {e:?}"))?;
    image.save(&o.out).map_err(|e| format!("{}: {e}", o.out))?;
    took("picture");
    println!("title: {}", page.title.borrow().as_deref().unwrap_or("none"));
    println!("{}: {}x{}", o.out, image.width(), image.height());
    if loaded { Ok(()) } else { Err("the page did not finish loading".into()) }
}

fn main() {
    let result = options().and_then(run);
    if let Err(e) = &result {
        eprintln!("PAGE64: {e}");
    }
    // (Not Servo's own shutdown: run() has dropped it.)
    std::process::exit(result.is_err() as i32);
}
