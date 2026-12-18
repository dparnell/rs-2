//! Host tests of the engine (`cargo test -p webcore --target
//! aarch64-apple-darwin` from userland-std): styles, layout with a fake
//! font of fixed-width characters.

use crate::css::{self, Media, Origin, Rules};
use crate::dom;
use crate::layout::{self, FontKey, Fonts, Item};
use crate::style;
use url::Url;

/// Every character is half the font size wide; ascender 0.8, descender 0.2.
struct Fixed;

impl Fonts for Fixed {
    fn width(&mut self, f: FontKey, text: &str) -> f32 {
        text.chars().count() as f32 * f.size as f32 / 2.0
    }
    fn metrics(&mut self, f: FontKey) -> (f32, f32) {
        (f.size as f32 * 0.8, f.size as f32 * 0.2)
    }
}

fn styled(html: &str, width: f32) -> (dom::Dom, style::Styles) {
    let d = dom::parse(html);
    let media = Media { width, height: 600.0 };
    let mut rules = Rules::default();
    rules.add_sheet(style::UA_CSS, Origin::UserAgent, media);
    for n in d.descendants(dom::Dom::DOCUMENT) {
        if d.element(n).is_some_and(|e| e.is("style")) {
            rules.add_sheet(&d.text_content(n), Origin::Author, media);
        }
    }
    let s = style::compute(&d, &rules, (width, 600.0));
    (d, s)
}

fn style_of<'a>(d: &dom::Dom, s: &'a style::Styles, id: &str) -> &'a style::Style {
    let n = d.descendants(dom::Dom::DOCUMENT).find(|&n| d.element(n).and_then(|e| e.attr("id")) == Some(id)).expect("element");
    s.of[n].as_ref().unwrap()
}

fn lay(html: &str, width: f32) -> layout::Laid {
    let (d, s) = styled(html, width);
    let base = Url::parse("http://test/").unwrap();
    layout::layout(&d, &s, &base, width, &mut Fixed, &layout::ImageSizes::new())
}

fn texts(l: &layout::Laid) -> Vec<(f32, f32, String)> {
    l.items
        .iter()
        .filter_map(|i| if let Item::Text { x, y, text, .. } = i { Some((*x, *y, text.clone())) } else { None })
        .collect()
}

#[test]
fn colours() {
    assert_eq!(css::parse_color(&css::tokens("#fff"), 0), Some(0xffff_ffff));
    assert_eq!(css::parse_color(&css::tokens("#123456"), 0), Some(0xff12_3456));
    assert_eq!(css::parse_color(&css::tokens("rgb(255, 0, 0)"), 0), Some(0xffff_0000));
    assert_eq!(css::parse_color(&css::tokens("rgba(0 0 255 / 50%)"), 0), Some(0x8000_00ff));
    assert_eq!(css::parse_color(&css::tokens("hsl(120, 100%, 50%)"), 0), Some(0xff00_ff00));
    assert_eq!(css::parse_color(&css::tokens("rebeccapurple"), 0), Some(0xff66_3399));
    assert_eq!(css::parse_color(&css::tokens("light-dark(#eee, #222)"), 0), Some(0xffee_eeee));
}

#[test]
fn cascade() {
    let (d, s) = styled(
        "<style>p { color: red } .x { color: blue } #y { color: green } p.z { color: navy !important } :root { --c: #0f0 } .v { color: var(--c, red) }</style>\
         <p id=a>a</p><p id=b class=x>b</p><p id=y class=x>c</p><p id=c class='x z' style='color: black'>d</p><p id=d class=v>e</p>\
         <p id=e style='color: purple'>f</p>",
        800.0,
    );
    assert_eq!(style_of(&d, &s, "a").color, 0xffff_0000);
    assert_eq!(style_of(&d, &s, "b").color, 0xff00_00ff);
    assert_eq!(style_of(&d, &s, "y").color, 0xff00_8000);
    assert_eq!(style_of(&d, &s, "c").color, 0xff00_0080);
    assert_eq!(style_of(&d, &s, "d").color, 0xff00_ff00);
    assert_eq!(style_of(&d, &s, "e").color, 0xff80_0080);
}

#[test]
fn inheritance_and_units() {
    let (d, s) = styled(
        "<style>body { font-size: 20px } div { font-size: 1.5em; padding: 1em 2rem; width: calc(100% - 10px) }</style><div id=a><span id=b>x</span></div>",
        800.0,
    );
    let a = style_of(&d, &s, "a");
    assert_eq!(a.font_size, 30.0);
    assert_eq!(a.padding[style::TOP], style::Len::Px(30.0));
    assert_eq!(a.padding[style::LEFT], style::Len::Px(32.0));
    assert_eq!(style_of(&d, &s, "b").font_size, 30.0);
}

#[test]
fn media_queries() {
    let html = "<style>@media (max-width: 600px) { #a { color: red } } @media print { #a { color: blue } }</style><p id=a>x</p>";
    let (d, s) = styled(html, 500.0);
    assert_eq!(style_of(&d, &s, "a").color, 0xffff_0000);
    let (d, s) = styled(html, 900.0);
    assert_eq!(style_of(&d, &s, "a").color, 0xff00_0000);
}

#[test]
fn line_breaking() {
    // 10 pels per character at 20px: "aaa bbb ccc" is 110 pels.
    let l = lay("<body style='margin:0; font-size:20px'><p style='margin:0'>aaa bbb ccc</p>", 75.0);
    let t = texts(&l);
    assert_eq!(t.len(), 2, "{t:?}");
    assert_eq!(t[0].2, "aaa bbb");
    assert_eq!(t[1].2, "ccc");
    assert!(t[1].1 > t[0].1);
    // Centred.
    let l = lay("<body style='margin:0; font-size:20px'><p style='margin:0; text-align:center'>ab</p>", 100.0);
    assert_eq!(texts(&l)[0].0, 40.0);
}

#[test]
fn flex_row() {
    let l = lay(
        "<body style='margin:0; font-size:20px'><div style='display:flex'><div style='flex:1'>a</div><div style='flex:1'>b</div></div>",
        200.0,
    );
    let t = texts(&l);
    assert_eq!(t.iter().map(|x| x.0).collect::<Vec<_>>(), vec![0.0, 100.0]);
}

#[test]
fn table_columns_line_up() {
    let l = lay(
        "<body style='margin:0; font-size:20px'><table style='border-spacing:0'><tr><td>a</td><td>b</td></tr><tr><td>cccc</td><td>d</td></tr></table>",
        400.0,
    );
    let t = texts(&l);
    let x_of = |s: &str| t.iter().find(|x| x.2 == s).unwrap().0;
    assert_eq!(x_of("b"), x_of("d"));
    assert!(x_of("b") >= 40.0);
}

#[test]
fn float_shortens_lines() {
    let l = lay(
        "<body style='margin:0; font-size:20px'><div style='float:right; width:60px; height:100px'></div><p style='margin:0'>aaa bbb ccc</p>",
        120.0,
    );
    let t = texts(&l);
    // 60 pels beside the float: a word per line.
    assert_eq!(t.len(), 3, "{t:?}");
}

#[test]
fn links_and_lists() {
    let l = lay("<body style='font-size:20px'><ul><li><a href='/x'>one</a></li><li>two</li></ul><ol start=3><li>c</li></ol>", 400.0);
    assert_eq!(l.links.len(), 1);
    assert_eq!(l.links[0].as_str(), "http://test/x");
    assert_eq!(l.items.iter().filter(|i| matches!(i, Item::Marker { .. })).count(), 2);
    assert!(texts(&l).iter().any(|t| t.2 == "3."));
}

#[test]
fn hidden_things() {
    let l = lay("<body><p style='display:none'>a</p><p style='opacity:0'>b</p><p>c</p><script>d</script>", 400.0);
    let t: Vec<String> = texts(&l).into_iter().map(|x| x.2).collect();
    assert_eq!(t, vec!["c".to_string()]);
}

fn media(q: &str, width: f32) -> bool {
    css::media_applies(q, Media { width, height: 600.0 })
}

#[test]
fn range_media_queries() {
    assert!(media("(width>=48rem)", 800.0));
    assert!(!media("(width>=48rem)", 700.0));
    assert!(media("screen and (width<=calc(48rem - .02px))", 700.0));
    assert!(!media("screen and (width<=calc(48rem - .02px))", 768.0));
    assert!(media("(400px <= width < 800px)", 400.0));
    assert!(!media("(400px <= width < 800px)", 800.0));
    assert!(!media("not all and (min-width: 100px)", 800.0));
    assert!(media("(max-width: 100px), (min-width: 500px)", 800.0));
    assert!(!media("print", 800.0));
    assert!(!media("(forced-colors:active)", 800.0));
    assert!(!media("(prefers-color-scheme:dark)", 800.0));
}

#[test]
fn supports_conditions() {
    assert!(css::supports_applies("(display:grid)"));
    assert!(css::supports_applies("(height:100dvh)"));
    assert!(!css::supports_applies("(anchor-name:--value)"));
    assert!(css::supports_applies("not (anchor-name:--value)"));
    assert!(!css::supports_applies("(grid-template-columns:subgrid)"));
    assert!(!css::supports_applies("(-webkit-touch-callout:none)"));
    assert!(css::supports_applies("selector(:popover-open)"));
    assert!(!css::supports_applies("selector(:nonsense)"));
}

#[test]
fn custom_properties() {
    // Names keep their case, and may refer to ones declared after them.
    let (d, s) = styled(
        "<style>:root{--Border-Color:var(--Base);--Base:#123456;--x:;}
         #a{color:var(--Border-Color)} #b{color:var(--border-color,#00ff00)} #c{--Base:#ff0000;color:var(--Base)}
         #d{color:var(--Border-Color)}</style><div id=a></div><div id=b></div><div id=c><p id=d></p></div>",
        400.0,
    );
    assert_eq!(style_of(&d, &s, "a").color, 0xff12_3456);
    assert_eq!(style_of(&d, &s, "b").color, 0xff00_ff00);
    assert_eq!(style_of(&d, &s, "c").color, 0xffff_0000);
    // Resolved where it was declared.
    assert_eq!(style_of(&d, &s, "d").color, 0xff12_3456);
}

#[test]
fn cascade_layers() {
    let (d, s) = styled(
        "<style>@layer base, theme;
         @layer theme { #a { color: #00ff00 } .i { color: #00ff00 !important } }
         @layer base { div#a.a { color: #ff0000 } .i { color: #ff0000 !important } }
         #u { color: #00ff00 } @layer base { #u.u { color: #ff0000 } }
         </style><div id=a class=a></div><div id=u class=u></div><div id=i class=i></div>",
        400.0,
    );
    // A later layer beats specificity, and no layer beats any layer;
    // !important turns the order round.
    assert_eq!(style_of(&d, &s, "a").color, 0xff00_ff00);
    assert_eq!(style_of(&d, &s, "u").color, 0xff00_ff00);
    assert_eq!(style_of(&d, &s, "i").color, 0xffff_0000);
}

#[test]
fn colour_mixing() {
    assert_eq!(css::parse_color(&css::tokens("color-mix(in srgb, #ff0000, #0000ff)"), 0), Some(0xff80_0080));
    assert_eq!(css::parse_color(&css::tokens("color-mix(in srgb, #ffffff 25%, #000000)"), 0), Some(0xff40_4040));
    assert_eq!(css::parse_color(&css::tokens("color-mix(in srgb, #000000 50%, transparent)"), 0), Some(0x8000_0000));
}

#[test]
fn background_shorthand_resets() {
    let (d, s) = styled("<style>#a{background-color:red;background:0 0}</style><button id=a></button>", 400.0);
    assert_eq!(style_of(&d, &s, "a").background, 0);
}

#[test]
fn flex_children_are_items() {
    let l = lay("<body style='margin:0;font-size:20px'><div style='display:flex;justify-content:space-between'><span>a</span><span>b</span></div>", 400.0);
    let t = texts(&l);
    assert_eq!(t[0].0, 0.0);
    assert_eq!(t[1].0, 390.0);
}

#[test]
fn grid_spans() {
    let (d, s) = styled("<div style='display:grid;grid-template-columns:repeat(12,minmax(0,1fr))'><p id=a style='grid-column:auto/span 12'></p><p id=b style='grid-column:2 / -1'></p></div>", 400.0);
    let (a, b) = (style_of(&d, &s, "a"), style_of(&d, &s, "b"));
    assert_eq!(a.grid_column_span, 12);
    assert_eq!(b.grid_col_lines, (2, -1));
    let l = lay("<body style='margin:0;font-size:20px'><div style='display:grid;grid-template-columns:repeat(4,minmax(0,1fr))'><p style='margin:0;grid-column:auto/span 4'>aaaa bbbb</p></div>", 400.0);
    assert_eq!(texts(&l).len(), 1, "one line across all columns");
}

#[test]
fn buttons_hold_content() {
    let l = lay("<body style='margin:0;font-size:20px'><button style='padding:0;border:0;font-size:20px'><b>go</b> on</button>", 400.0);
    assert!(texts(&l).iter().any(|t| t.2.contains("go")));
    assert!(l.items.iter().any(|i| matches!(i, Item::Control { kind: layout::ControlKind::ButtonBox, .. })));
}

#[test]
fn generated_content() {
    let l = lay("<style>p{margin:0} p::before{content:'x' attr(data-y)} p:after{content:none} i::after{content:'!'}</style><body><p data-y=z>a<i>b</i></p>", 400.0);
    let all: String = texts(&l).into_iter().map(|t| t.2).collect();
    assert_eq!(all.replace(' ', ""), "xzab!");
    // An empty one is a box, as tab underlines are.
    let l = lay("<style>body{margin:0}div{position:relative;height:20px}div::after{content:'';position:absolute;bottom:0;left:0;width:30px;height:2px;background:#ff0000}</style><body><div></div>", 400.0);
    assert!(l.items.iter().any(|i| matches!(i, Item::Fill { r, color: 0xffff_0000 } if r.w == 30.0 && r.y == 18.0)));
}

#[test]
fn hidden_by_default() {
    let l = lay("<body><dialog>a</dialog><div popover>b</div><details><summary>c</summary><p>d</p></details><details open><p>e</p></details>", 400.0);
    let t: Vec<String> = texts(&l).into_iter().map(|x| x.2).collect();
    assert_eq!(t, vec!["c".to_string(), "e".to_string()]);
}

#[test]
fn revealed_by_what_does_not_run() {
    // Animations end visible; a script clearing the opacity may not run.
    let l = lay("<style>.a{opacity:0;animation:in 1s forwards}</style><body><p class=a>a</p>", 400.0);
    assert_eq!(texts(&l).len(), 1);
    let l = lay("<body><p style='opacity:0'>a</p><script type=module src=x.js></script>", 400.0);
    assert_eq!(texts(&l).len(), 1);
}

#[test]
fn inline_block_baseline() {
    // The padded box's text sits on the line's baseline.
    let l = lay("<body style='margin:0;font-size:20px'>a<span style='display:inline-block;padding:10px 0'>b</span>", 400.0);
    let t = texts(&l);
    assert_eq!(t[0].1, t[1].1);
}

#[test]
fn table_by_display_and_spacing() {
    let l = lay("<body style='margin:0;font-size:20px'><div style='display:table'><div style='display:table-cell'>a</div><div style='display:table-cell'>b</div></div>", 400.0);
    assert_eq!(texts(&l).len(), 2);
    let l = lay("<body style='margin:0;font-size:20px'><table style='width:100%;border-collapse:collapse'><tr><td style='padding:0'>a</td><td style='padding:0'>b</td></tr></table>", 400.0);
    let t = texts(&l);
    assert!(t[1].0 > 100.0, "the table fills its width: {t:?}");
}

#[test]
fn percent_images_follow_their_line() {
    let (d, s) = styled("<body style='margin:0'><div style='width:100px'><img id=i src=x style='width:100%'></div>", 400.0);
    let n = d.descendants(dom::Dom::DOCUMENT).find(|&n| d.element(n).is_some_and(|e| e.is("img"))).unwrap();
    let mut sizes = layout::ImageSizes::new();
    sizes.insert(n, (400, 200));
    let l = layout::layout(&d, &s, &Url::parse("http://test/").unwrap(), 400.0, &mut Fixed, &sizes);
    let r = l.items.iter().find_map(|i| if let Item::Image { r, .. } = i { Some(*r) } else { None }).unwrap();
    assert_eq!((r.w, r.h), (100.0, 50.0));
}

#[test]
fn svg_shapes() {
    let (d, s) = styled(
        "<svg id=s width=16 height=16 viewBox='0 0 8 8' fill=currentColor style='color:#ff0000'>
         <path d='M0 0h4v4H0Z'/><circle cx=6 cy=6 r=2 fill='#0000ff'/>
         <path fill-rule=evenodd d='M4 0h4v4H4ZM5 1h2v2H5Z' fill='#00ff00'/></svg>",
        400.0,
    );
    let n = d.descendants(dom::Dom::DOCUMENT).find(|&n| d.element(n).is_some_and(|e| e.is("svg"))).unwrap();
    assert_eq!(crate::svg::natural_size(&d, n), (16.0, 16.0));
    let img = crate::svg::render(&d, &s, n, 16, 16);
    let px = |x: usize, y: usize| { let i = (y * 16 + x) * 4; [img.rgba[i], img.rgba[i + 1], img.rgba[i + 2], img.rgba[i + 3]] };
    assert_eq!(px(3, 3), [255, 0, 0, 255]);
    assert_eq!(px(12, 12), [0, 0, 255, 255]);
    assert_eq!(px(9, 1), [0, 255, 0, 255]);
    // The hole of the even-odd ring, and outside everything.
    assert_eq!(px(12, 4)[3], 0);
    assert_eq!(px(1, 14)[3], 0);
}

#[test]
fn rounded_boxes() {
    let r = layout::Rect { x: 0.0, y: 0.0, w: 20.0, h: 20.0 };
    let mut area = 0.0;
    layout::round_spans(r, [10.0; 4], 0.0, |_, _, w, h| area += w * h);
    // Close to a circle's 314.
    assert!((300.0..330.0).contains(&area), "{area}");
    let mut ring = 0.0;
    layout::round_spans(r, [0.0; 4], 1.0, |_, _, w, h| ring += w * h);
    assert_eq!(ring, 76.0);
}

/// A one-thread HTTP/1.1 server for the tests: keeps connections open and
/// answers `/fresh` (max-age), `/etag` (ETag, 304 when it matches),
/// `/nostore`, `/chunked` and `/close` (Connection: close). Returns its port
/// and a log of (connection number, request line, If-None-Match).
fn test_server() -> (u16, std::sync::Arc<std::sync::Mutex<Vec<(usize, String, String)>>>) {
    use std::io::{BufRead, BufReader, Write};
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    let log = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let log2 = log.clone();
    std::thread::spawn(move || {
        for (cn, s) in l.incoming().enumerate() {
            let Ok(s) = s else { continue };
            let log = log2.clone();
            std::thread::spawn(move || {
                let mut w = s.try_clone().unwrap();
                let mut r = BufReader::new(s);
                loop {
                    let mut line = String::new();
                    if r.read_line(&mut line).unwrap_or(0) == 0 {
                        return;
                    }
                    let mut inm = String::new();
                    loop {
                        let mut h = String::new();
                        r.read_line(&mut h).unwrap();
                        if h.trim().is_empty() {
                            break;
                        }
                        if let Some(v) = h.strip_prefix("If-None-Match: ") {
                            inm = v.trim().to_string();
                        }
                    }
                    let path = line.split(' ').nth(1).unwrap_or("").to_string();
                    log.lock().unwrap().push((cn, line.trim().to_string(), inm.clone()));
                    let resp = match path.as_str() {
                        "/fresh" => "HTTP/1.1 200 OK\r\nCache-Control: max-age=600\r\nContent-Length: 5\r\n\r\nfresh".to_string(),
                        "/etag" if inm == "\"v1\"" => "HTTP/1.1 304 Not Modified\r\nETag: \"v1\"\r\n\r\n".to_string(),
                        "/etag" => "HTTP/1.1 200 OK\r\nETag: \"v1\"\r\nCache-Control: no-cache\r\nContent-Length: 4\r\n\r\netag".to_string(),
                        "/nostore" => "HTTP/1.1 200 OK\r\nCache-Control: no-store\r\nContent-Length: 2\r\n\r\nns".to_string(),
                        "/chunked" => "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n3\r\nabc\r\n2\r\nde\r\n0\r\n\r\n".to_string(),
                        _ => "HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Length: 5\r\n\r\nclose".to_string(),
                    };
                    w.write_all(resp.as_bytes()).unwrap();
                    if path == "/close" {
                        return;
                    }
                }
            });
        }
    });
    (port, log)
}

#[test]
fn keep_alive_and_cache() {
    use crate::http;
    let (port, log) = test_server();
    let u = |p: &str| Url::parse(&format!("http://127.0.0.1:{port}{p}")).unwrap();
    // Kept connection: three requests, one connection.
    assert_eq!(http::get(&u("/chunked")).unwrap().body, b"abcde");
    assert_eq!(http::get(&u("/nostore")).unwrap().body, b"ns");
    assert_eq!(http::get(&u("/nostore")).unwrap().body, b"ns");
    // Fresh: the second comes from the cache.
    assert_eq!(http::get(&u("/fresh")).unwrap().body, b"fresh");
    let r = http::get(&u("/fresh")).unwrap();
    assert_eq!(r.body, b"fresh");
    assert_eq!(r.header("x-rs2-cache"), Some("hit"));
    // no-cache with an ETag: asked again, 304, the body from the cache.
    assert_eq!(http::get(&u("/etag")).unwrap().body, b"etag");
    let r = http::get(&u("/etag")).unwrap();
    assert_eq!((r.status, &r.body[..]), (200, &b"etag"[..]));
    // Reload revalidates even a fresh response.
    let r = http::fetch_mode(&u("/fresh"), None, http::CacheMode::Revalidate).unwrap();
    assert_eq!(r.body, b"fresh");
    // A closed connection is not reused; the next request opens another.
    assert_eq!(http::get(&u("/close")).unwrap().body, b"close");
    assert_eq!(http::get(&u("/chunked")).unwrap().body, b"abcde");
    let log = log.lock().unwrap().clone();
    let lines: Vec<&str> = log.iter().map(|(_, l, _)| l.as_str()).collect();
    assert_eq!(lines.iter().filter(|l| l.contains("/fresh")).count(), 2, "{log:?}");
    assert_eq!(lines.iter().filter(|l| l.contains("/nostore")).count(), 2, "{log:?}");
    let etag: Vec<&(usize, String, String)> = log.iter().filter(|(_, l, _)| l.contains("/etag")).collect();
    assert_eq!(etag.len(), 2);
    assert_eq!(etag[1].2, "\"v1\"");
    // All on connection 0 up to /close; the last on a new one.
    let close = log.iter().position(|(_, l, _)| l.contains("/close")).unwrap();
    assert!(log[..=close].iter().all(|(c, _, _)| *c == log[0].0), "{log:?}");
    assert_ne!(log.last().unwrap().0, log[0].0);
}

#[test]
fn http_dates() {
    use crate::cache::{format_date, parse_date};
    assert_eq!(parse_date("Sun, 06 Nov 1994 08:49:37 GMT"), Some(784111777));
    assert_eq!(parse_date("Sunday, 06-Nov-94 08:49:37 GMT"), Some(784111777));
    assert_eq!(parse_date("Sun Nov  6 08:49:37 1994"), Some(784111777));
    assert_eq!(format_date(784111777), "Sun, 06 Nov 1994 08:49:37 GMT");
}

#[test]
fn background_images_and_fixed() {
    let html = "<style>body{margin:0} #a{width:100px;height:50px;background:#eee url(img/dot.png) no-repeat right 10px top / 20px auto}\
                #b{background-image:url('x.png');background-repeat:repeat-x;background-position:center}\
                #f{position:fixed;top:0;left:0;width:100%;height:30px;background:red}</style>\
                <div id=a>x</div><div id=b>y</div><div id=f><a href=/top>top</a></div><p id=p>words <span id=s>here</span></p>";
    let (d, s) = styled(html, 400.0);
    let a = style_of(&d, &s, "a");
    assert_eq!(a.background_image.as_deref(), Some("img/dot.png"));
    assert_eq!(a.bg_repeat, (false, false));
    assert_eq!(a.bg_pos, [style::Len::Pct(100.0), style::Len::Pct(0.0)]);
    assert_eq!(a.bg_size, style::BgSize::Size(style::Len::Px(20.0), style::Len::Auto));
    let b = style_of(&d, &s, "b");
    assert_eq!(b.bg_repeat, (true, false));
    assert_eq!(b.bg_pos, [style::Len::Pct(50.0), style::Len::Pct(50.0)]);
    let base = Url::parse("http://h/dir/page.html").unwrap();
    let laid = layout::layout_viewport(&d, &s, &base, (400.0, 300.0), &mut Fixed, &Default::default());
    let bgs: Vec<_> = laid.items.iter().filter_map(|i| if let Item::BgImage { url, area, .. } = i { Some((url.to_string(), *area)) } else { None }).collect();
    assert_eq!(bgs[0].0, "http://h/dir/img/dot.png");
    assert_eq!(bgs[0].1.w, 100.0);
    // The fixed box is in the viewport's list, at the top, not in the page's.
    assert!(laid.fixed_items.iter().any(|i| matches!(i, Item::Fill { r, color } if *color == 0xffff0000 && r.y == 0.0 && r.w == 400.0)));
    assert!(!laid.items.iter().any(|i| matches!(i, Item::Fill { color, .. } if *color == 0xffff0000)));
    assert_eq!(laid.link_at(5.0, 1000.0, 10.0).map(|i| laid.links[i].as_str()), Some("http://h/top"));
    // Hit testing finds the span's text.
    let sp = d.descendants(dom::Dom::DOCUMENT).find(|&n| d.element(n).and_then(|e| e.attr("id")) == Some("s")).unwrap();
    let (r, _) = laid.boxes.iter().find(|(_, n)| *n == sp).unwrap_or_else(|| panic!("span box {sp} {:?}", laid.boxes));
    assert_eq!(laid.element_at(r.x + 1.0, r.y + 1.0, 200.0), Some(sp));
    // Tiles: repeat-x across a 400-wide box of a 30x10 image.
    let t = layout::bg_tiles(layout::Rect { x: 0.0, y: 0.0, w: 400.0, h: 20.0 }, layout::Rect { x: 0.0, y: 0.0, w: 400.0, h: 20.0 }, (30.0, 10.0), (true, false), [style::Len::Pct(50.0), style::Len::Pct(50.0)], style::BgSize::Auto, 0.0, 1000.0);
    assert_eq!(t.len(), 15);
    assert!(t.iter().all(|r| r.y == 5.0));
    let sheet = css::absolutize_urls("a{background:url(i.png)} b{background:url(\"/j.png\")} c{x:url(data:image/png;base64,AA)}", &Url::parse("http://h/css/s.css").unwrap());
    assert!(sheet.contains("url(\"http://h/css/i.png\")") && sheet.contains("url(\"http://h/j.png\")") && sheet.contains("url(data:"), "{sheet}");
}
