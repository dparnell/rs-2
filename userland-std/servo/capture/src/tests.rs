use std::sync::atomic::AtomicUsize;

use super::*;
use crate::driver::{GONE, ON};

fn page(n: &str) -> Page {
    Page { page: n.into(), view: "tab".into(), site: Some("https://example.com".into()) }
}

fn ideal(v: f64) -> Number {
    Number { ideal: Some(v), ..Default::default() }
}

fn exact(v: f64) -> Number {
    Number { exact: Some(v), ..Default::default() }
}

fn pick(w: &Wanted) -> Result<(u32, u32, u32, u32), Refused> {
    choose(&cameras(&page("p")), w).map(|s| (s.mode.format, s.width, s.height, s.rate.round() as u32))
}

#[test]
fn modes() {
    use camera::{MJPG, YUY2};
    let w = Wanted::default;
    assert_eq!(pick(&w()), Ok((YUY2, 640, 480, 30)));
    // The fast one of two with that size, unless a slow one is wanted.
    assert_eq!(pick(&Wanted { width: ideal(1280.0), height: ideal(720.0), ..w() }), Ok((MJPG, 1280, 720, 30)));
    assert_eq!(pick(&Wanted { width: ideal(1280.0), rate: ideal(10.0), ..w() }), Ok((YUY2, 1280, 720, 10)));
    assert_eq!(pick(&Wanted { width: ideal(5000.0), ..w() }), Ok((MJPG, 1920, 1080, 30)));
    assert_eq!(pick(&Wanted { width: Number { min: Some(1000.0), ..w().width }, ..w() }), Ok((MJPG, 1280, 720, 30)));
    // What no mode has is made from one that is larger or faster.
    assert_eq!(pick(&Wanted { width: exact(400.0), height: exact(300.0), ..w() }).map(|p| (p.1, p.2)), Ok((400, 300)));
    assert_eq!(pick(&Wanted { aspect: exact(1.0), ..w() }), Ok((YUY2, 480, 480, 30)));
    assert_eq!(pick(&Wanted { rate: Number { max: Some(5.0), ..w().rate }, ..w() }), Ok((YUY2, 640, 480, 5)));
    assert_eq!(pick(&Wanted { width: exact(4000.0), ..w() }), Err(Refused::Over("width")));
    assert_eq!(pick(&Wanted { rate: Number { min: Some(200.0), ..w().rate }, ..w() }), Err(Refused::Over("frameRate")));
    assert_eq!(pick(&Wanted { facing: Name { exact: vec!["environment".into()], ..w().facing }, ..w() }), Err(Refused::Over("facingMode")));
    assert_eq!(choose(&[], &w()), Err(Refused::None));
    // Advanced ones count only where they can be had.
    let advanced = vec![Wanted { width: exact(9999.0), ..w() }, Wanted { width: exact(1920.0), ..w() }];
    assert_eq!(pick(&Wanted { advanced, ..w() }).map(|p| p.1), Ok(1920));
}

#[test]
fn names() {
    let a = cameras(&page("p"));
    assert_eq!(a.len(), 2);
    assert_ne!(a[0].id, a[1].id);
    assert_eq!(a[0].id, cameras(&page("other page"))[0].id);
    let other = cameras(&Page { site: Some("https://example.org".into()), ..page("p") });
    assert_ne!(a[0].id, other[0].id);
    let w = Wanted { device: Name { exact: vec![a[1].id.clone()], ..Default::default() }, ..Default::default() };
    assert_eq!(choose(&a, &w).unwrap().camera.name, "Busy camera");
    assert_eq!(choose(&other, &w), Err(Refused::Over("deviceId")));
}

#[test]
fn rights() {
    let site = |p: &str, s: &str| Page { page: p.into(), view: format!("rights {p}"), site: Some(s.into()) };
    let (a, b) = (site("r1", "https://a"), site("r2", "https://a"));
    assert_eq!(allowed(&a), None);
    answer(&a, false);
    // Only that page: another, or the same loaded again, may ask.
    assert_eq!((allowed(&a), allowed(&b)), (Some(false), None));
    answer(&b, true);
    assert_eq!((allowed(&a), allowed(&b), allowed(&site("r3", "https://a"))), (Some(false), Some(true), Some(true)));
    assert_eq!(allowed(&site("r4", "https://b")), None);
    rights::revoke(&b);
    assert_eq!((allowed(&b), allowed(&site("r3", "https://a"))), (Some(false), None));
    // A file is allowed only as the page it is.
    let f = Page { site: None, ..site("f1", "") };
    answer(&f, true);
    assert_eq!((allowed(&f), allowed(&Page { site: None, ..site("f2", "") })), (Some(true), None));
    page_gone("f1");
    assert_eq!(allowed(&f), None);
    // Questions of two tabs.
    (ask(&a), ask(&b));
    assert_eq!((asked("rights r2"), asked("rights r2"), asked("rights r1")), (Some(b), None, Some(a)));
}

#[test]
fn scaled() {
    // 4 x 2, the bottom row first, rows of 12 bytes.
    let mut bgr = vec![10; 12];
    bgr.extend([200; 12]);
    assert_eq!(picture(&bgr, (4, 2), (4, 2))[..4], [200, 200, 200, 255]);
    let small = picture(&bgr, (4, 2), (2, 2));
    assert_eq!((small.len(), small[0], small[8], small[11]), (16, 200, 10, 255));
}

/// One test, since the made-up camera is one for all.
#[test]
fn on_and_off() {
    static NEWS: AtomicUsize = AtomicUsize::new(0);
    on_use(|| _ = NEWS.fetch_add(1, Ordering::SeqCst));
    let on = || ON.load(Ordering::SeqCst);
    let off = || {
        for _ in 0..400 {
            if on() == 0 && in_use().is_empty() {
                return true;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        false
    };
    let p = page("on");
    let small = || choose(&cameras(&p), &Wanted { width: exact(64.0), ..Default::default() }).unwrap();
    let wait = Duration::from_secs(5);

    let t = open(&p, small(), 1).unwrap_or_else(|e| panic!("{e:?}"));
    assert_eq!((on(), in_use()), (1, vec![(p.clone(), "Test camera".to_string())]));
    let mut v = track(1).unwrap().view();
    let Next::Frame(f) = v.next(wait) else { panic!("no picture") };
    assert_eq!((f.width, f.height, f.bgra.len()), (64, 48, 64 * 48 * 4));
    assert!(matches!(v.next(wait), Next::Frame(n) if n.number > f.number));
    t.enable(false);
    assert!((0..3).any(|_| matches!(v.next(wait), Next::Frame(n) if n.bgra[..4] == [0, 0, 0, 255])));
    // The camera is on as long as one of the tracks is.
    let two = t.another(2);
    t.stop();
    assert!(!t.live() && two.live() && on() == 1);
    assert!(matches!(v.next(wait), Next::Ended));
    two.stop();
    assert!(off() && track(2).is_some());
    drop((t, two, v));
    assert!(track(1).is_none() && track(2).is_none());

    // Forgotten without a stop.
    drop(open(&p, small(), 3));
    assert!(off());

    // By the user: the page hears of it, and has lost the right.
    let heard = Arc::new(AtomicUsize::new(0));
    let t = open(&p, small(), 4).unwrap_or_else(|e| panic!("{e:?}"));
    answer(&p, true);
    let h = heard.clone();
    t.on_end(move || _ = h.fetch_add(1, Ordering::SeqCst));
    switch_off("another tab");
    assert!(t.live());
    switch_off("tab");
    assert!(off() && !t.live() && heard.load(Ordering::SeqCst) == 1 && allowed(&p) == Some(false));
    // A clone of one that ended has ended.
    assert!(!t.another(5).live());

    // The page is left.
    let t = open(&p, small(), 6).unwrap_or_else(|e| panic!("{e:?}"));
    page_gone("on");
    assert!(off() && !t.live());

    let busy = Setting { camera: cameras(&p)[1].clone(), ..small() };
    assert_eq!(open(&p, busy, 7).err(), Some(Failed::Busy));

    // Another mode while it runs.
    let t = open(&p, small(), 8).unwrap_or_else(|e| panic!("{e:?}"));
    let mut v = t.view();
    assert!(matches!(v.next(wait), Next::Frame(_)));
    assert_eq!(t.apply(&Wanted { width: exact(9999.0), ..Default::default() }), Err(Refused::Over("width")));
    t.apply(&Wanted { width: exact(640.0), ..Default::default() }).unwrap();
    assert!((0..20).any(|_| matches!(v.next(wait), Next::Frame(f) if f.width == 640)));

    // Pulled out.
    let h = heard.clone();
    t.on_end(move || _ = h.fetch_add(1, Ordering::SeqCst));
    GONE.store(1, Ordering::SeqCst);
    assert!(off() && !t.live() && heard.load(Ordering::SeqCst) == 2);
    // On and off for each of the five that went on. (The last news may be on its way.)
    assert!(NEWS.load(Ordering::SeqCst) >= 9);
}
