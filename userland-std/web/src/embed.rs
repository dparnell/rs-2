//! WebRS2 inside another program's window: the page view of rs2's
//! WebBrowser control (W32IE.DLL, docs/WIN32.md "The WebBrowser control").
//!
//! ```text
//! WEB -embed PARENT PIPE
//! ```
//!
//! PARENT is the PM window (a number) the page goes into, as its child;
//! PIPE the duplex named pipe the control made. No tool bar and no status
//! line: what they would show goes to the control as lines of UTF-8 text,
//! fields separated by tabs; in a field `\\`, `\t`, `\n` and `\r` stand for
//! a backslash, a tab, a line feed and a carriage return.
//!
//! | To the control | |
//! | --- | --- |
//! | `ready HWND` | the page's PM window |
//! | `begin URL` | a page starts loading |
//! | `ask URL` | a link or a script wants to go there: the control fires BeforeNavigate2 and answers `go URL` unless it was cancelled |
//! | `status TEXT`, `title TEXT` | the status line's text, the page's title |
//! | `done URL TITLE` | the page is shown |
//! | `cmds BACK FORWARD` | whether Back and Forward can go anywhere (0 or 1) |
//! | `q ID WHAT...` | a question; the control answers `a ID ok VALUE...` or `a ID err MESSAGE` |
//!
//! The questions (WebRS2 waits for the answer on the thread that asks):
//!
//! | Question | Answer |
//! | --- | --- |
//! | `get URL` | `ok TYPE DATA`: a `res:` resource, its content type and its bytes in base64 |
//! | `alert TEXT` | `ok` |
//! | `confirm TEXT` | `ok b1` (OK) or `ok b0` |
//! | `prompt TEXT DEFAULT` | `ok sANSWER`, or `ok n` (Cancel) |
//! | `ext KIND ID NAME ARG...` | `ok VALUE`: KIND 0 calls the method NAME of the program's object ID (0: `window.external`; NAME "" the object itself), 1 reads its property, 2 sets it |
//!
//! A VALUE is `u` (undefined), `n` (null), `b0`/`b1`, `d` and a number, `s`
//! and a string, `oN:KIND` a page object the program may hold (N: 0 the
//! document, 1 the window; KIND as `document`, `window`, `element:INPUT`,
//! `collection`, `style`, `text`, `function`, `object`), or `hN` an object of
//! the program's.
//!
//! The control asks the page's objects too: `d ID KIND N NAME ARG...`
//! (KIND 0 calls the member NAME of object N, 1 reads it, 2 sets it, 3
//! reads it or calls it with no arguments); WebRS2 answers `r ID ok
//! VALUE` or `r ID err MESSAGE`. The page's script thread answers, also
//! while it waits for an answer of the control's.
//!
//! | From the control | |
//! | --- | --- |
//! | `nav URL`, `go URL` | go there |
//! | `html URL TYPE DATA` | show DATA (base64) of TYPE as the document at URL, not recorded in the history |
//! | `back`, `forward`, `reload`, `stop` | |
//! | `size W H` | the page's window is W by H pixels |
//! | `focus` | take the keyboard focus |
//! | `quit` | end |
//!
//! The program ends when the pipe closes or its window is destroyed.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Condvar, Mutex, OnceLock};

use webcore::Url;
use webjs::{ExtKind, HostCall, HostValue};

static PIPE: OnceLock<Mutex<std::fs::File>> = OnceLock::new();

/// The parent window and the pipe's name from `-embed PARENT PIPE`.
pub fn args(args: &[String]) -> Option<(u32, String)> {
    let i = args.iter().position(|a| a.eq_ignore_ascii_case("-embed"))?;
    let parent = args.get(i + 1)?.parse().ok()?;
    Some((parent, args.get(i + 2)?.clone()))
}

/// Open the pipe and start reading it: each line is posted to `client` as
/// `msg` with its fields (a boxed `Vec<String>`) in mp1; at its end, `msg`
/// with 0. Answers to questions go to the thread waiting for them.
pub fn connect(name: &str, client: u32, msg: u32) -> bool {
    // The control's thread may not be listening yet (ERROR_PIPE_BUSY).
    let mut tries = 0;
    let f = loop {
        match std::fs::OpenOptions::new().read(true).write(true).open(name) {
            Ok(f) => break f,
            Err(_) if tries < 50 => {
                tries += 1;
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
            Err(_) => return false,
        }
    };
    let Ok(r) = f.try_clone() else { return false };
    if PIPE.set(Mutex::new(f)).is_err() {
        return false;
    }
    std::thread::spawn(move || {
        let mut r = BufReader::new(r);
        let mut line = String::new();
        loop {
            line.clear();
            match r.read_line(&mut line) {
                Ok(0) | Err(_) => break,
                Ok(_) => {
                    let f: Vec<String> = line.trim_end_matches(['\r', '\n']).split('\t').map(unescape).collect();
                    if f[0] == "d" && f.len() >= 5 {
                        if let Ok(mut q) = DOMQ.lock() {
                            q.push_back(f);
                        }
                        answers().1.notify_all();
                        crate::pm::post(client, msg, Box::into_raw(Box::new(vec![String::from("dom")])) as u32, 0);
                        continue;
                    }
                    if f[0] == "a" && f.len() >= 3 {
                        let id = f[1].parse().unwrap_or(0);
                        let (m, cv) = answers();
                        if let Ok(mut m) = m.lock() {
                            m.insert(id, Some(f[2..].to_vec()));
                        }
                        cv.notify_all();
                        continue;
                    }
                    crate::pm::post(client, msg, Box::into_raw(Box::new(f)) as u32, 0);
                }
            }
        }
        // No answers will come.
        CLOSED.store(1, Ordering::SeqCst);
        answers().1.notify_all();
        // The control has gone (its window, and so this one, may have
        // gone first: then nothing is left to do).
        if crate::pm::post(client, msg, 0, 0) == 0 {
            std::process::exit(0);
        }
    });
    true
}

fn escape(s: &str) -> String {
    let mut o = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '\\' => o.push_str("\\\\"),
            '\t' => o.push_str("\\t"),
            '\n' => o.push_str("\\n"),
            '\r' => o.push_str("\\r"),
            c => o.push(c),
        }
    }
    o
}

fn unescape(s: &str) -> String {
    let mut o = String::with_capacity(s.len());
    let mut it = s.chars();
    while let Some(c) = it.next() {
        if c != '\\' {
            o.push(c);
            continue;
        }
        match it.next() {
            Some('t') => o.push('\t'),
            Some('n') => o.push('\n'),
            Some('r') => o.push('\r'),
            Some(c) => o.push(c),
            None => {}
        }
    }
    o
}

/// Tell the control something: `fields` joined by tabs.
pub fn tell(fields: &[&str]) {
    let Some(p) = PIPE.get() else { return };
    let mut line = fields.iter().map(|f| escape(f)).collect::<Vec<_>>().join("\t");
    line.push('\n');
    if let Ok(mut f) = p.lock() {
        let _ = f.write_all(line.as_bytes());
    }
}

static CLOSED: AtomicU32 = AtomicU32::new(0);

type Answers = (Mutex<HashMap<u32, Option<Vec<String>>>>, Condvar);

fn answers() -> &'static Answers {
    static A: OnceLock<Answers> = OnceLock::new();
    A.get_or_init(|| (Mutex::new(HashMap::new()), Condvar::new()))
}

/// The control's requests for the page's objects, waiting for the
/// script thread.
static DOMQ: Mutex<std::collections::VecDeque<Vec<String>>> = Mutex::new(std::collections::VecDeque::new());

/// Answer the control's waiting requests with `serve` (the page's
/// runtime).
pub fn serve(serve: webjs::Serve) {
    loop {
        let Some(f) = DOMQ.lock().ok().and_then(|mut q| q.pop_front()) else { return };
        let inv = webjs::Invoke { kind: f[2].parse().unwrap_or(0), handle: f[3].parse().unwrap_or(u32::MAX), name: f[4].clone(), args: f[5..].iter().map(|v| parse_value(v)).collect() };
        match serve(&inv) {
            Ok(v) => tell(&["r", &f[1], "ok", &value(&v)]),
            Err(e) => tell(&["r", &f[1], "err", &e]),
        }
    }
}

/// No page to answer them.
pub fn refuse() {
    serve(&mut |_| Err("there is no page".into()));
}

/// Ask the control and wait for its answer: Ok(fields after `ok`) or
/// Err(message), answering its requests for the page's objects meanwhile.
/// Not from the window's thread (the control may be sending it a message
/// meanwhile).
pub fn ask_serving(what: &[&str], srv: Option<webjs::Serve>) -> Result<Vec<String>, String> {
    let mut srv = srv;
    static NEXT: AtomicU32 = AtomicU32::new(1);
    let id = NEXT.fetch_add(1, Ordering::SeqCst);
    let (m, cv) = answers();
    m.lock().map_err(|_| String::new())?.insert(id, None);
    let ids = id.to_string();
    let mut fields = vec!["q", &ids];
    fields.extend_from_slice(what);
    tell(&fields);
    let mut g = m.lock().map_err(|_| String::new())?;
    loop {
        if let Some(Some(_)) = g.get(&id) {
            let a = g.remove(&id).flatten().unwrap_or_default();
            return match a.first().map(String::as_str) {
                Some("ok") => Ok(a[1..].to_vec()),
                _ => Err(a.get(1).cloned().unwrap_or_default()),
            };
        }
        if CLOSED.load(Ordering::SeqCst) != 0 {
            g.remove(&id);
            return Err("the program has gone".into());
        }
        if let Some(s) = srv.as_mut() {
            if DOMQ.lock().is_ok_and(|q| !q.is_empty()) {
                drop(g);
                serve(*s);
                g = m.lock().map_err(|_| String::new())?;
                continue;
            }
        }
        g = cv.wait(g).map_err(|_| String::new())?;
    }
}

pub fn ask(what: &[&str]) -> Result<Vec<String>, String> {
    ask_serving(what, None)
}

fn value(v: &HostValue) -> String {
    match v {
        HostValue::Undefined => "u".into(),
        HostValue::Null => "n".into(),
        HostValue::Bool(b) => format!("b{}", *b as u8),
        HostValue::Num(n) => format!("d{n}"),
        HostValue::Str(s) => format!("s{s}"),
        HostValue::Obj(n, k) => format!("o{n}:{k}"),
        HostValue::Host(n) => format!("h{n}"),
    }
}

fn parse_value(s: &str) -> HostValue {
    let (k, rest) = s.split_at(s.len().min(1));
    match k {
        "n" => HostValue::Null,
        "b" => HostValue::Bool(rest == "1"),
        "d" => HostValue::Num(rest.parse().unwrap_or(f64::NAN)),
        "s" => HostValue::Str(rest.to_string()),
        "o" => {
            let (n, k) = rest.split_once(':').unwrap_or((rest, ""));
            HostValue::Obj(n.parse().unwrap_or(u32::MAX), k.to_string())
        }
        "h" => HostValue::Host(rest.parse().unwrap_or(u32::MAX)),
        _ => HostValue::Undefined,
    }
}

/// Scripts' dialogs and `window.external` go to the control.
fn host(c: HostCall, srv: webjs::Serve) -> Result<HostValue, String> {
    let srv = Some(srv);
    let a = match &c {
        HostCall::Alert(t) => ask_serving(&["alert", t], srv),
        HostCall::Confirm(t) => ask_serving(&["confirm", t], srv),
        HostCall::Prompt(t, d) => ask_serving(&["prompt", t, d], srv),
        HostCall::External(kind, id, name, args) => {
            let k = match kind {
                ExtKind::Call => "0",
                ExtKind::Get => "1",
                ExtKind::Put => "2",
            };
            let vals: Vec<String> = args.iter().map(value).collect();
            let ids = id.to_string();
            let mut f = vec!["ext", k, ids.as_str(), name.as_str()];
            f.extend(vals.iter().map(String::as_str));
            ask_serving(&f, srv)
        }
    }?;
    Ok(a.first().map_or(HostValue::Undefined, |v| parse_value(v)))
}

/// Documents the program gave (`html`): served once, for their address.
static GIVEN: Mutex<Vec<(Url, String, Vec<u8>)>> = Mutex::new(Vec::new());

pub fn give(url: Url, ctype: String, data: Vec<u8>) {
    if let Ok(mut g) = GIVEN.lock() {
        g.retain(|(u, ..)| *u != url);
        g.push((url, ctype, data));
    }
}

fn response(url: &Url, ctype: String, body: Vec<u8>) -> webcore::http::Response {
    webcore::http::Response { url: url.clone(), status: 200, reason: "OK".into(), headers: vec![("content-type".into(), ctype)], body }
}

/// webcore's source of documents when embedded: what the program gave,
/// `res:` from the program's resources, `about:` with HTML after it.
fn source(url: &Url) -> Option<Result<webcore::http::Response, webcore::http::Error>> {
    if let Ok(mut g) = GIVEN.lock() {
        if let Some(i) = g.iter().position(|(u, ..)| u == url) {
            let (_, t, d) = g.remove(i);
            return Some(Ok(response(url, t, d)));
        }
    }
    match url.scheme() {
        "res" => Some(match ask(&["get", url.as_str()]) {
            Ok(a) if a.len() >= 2 => Ok(response(url, a[0].clone(), base64(&a[1]))),
            Ok(_) => Err(webcore::http::Error::Protocol("no answer".into())),
            Err(e) => Err(webcore::http::Error::Protocol(e)),
        }),
        // Internet Explorer shows what follows "about:" as HTML.
        "about" if !matches!(url.path(), "blank" | "home" | "") => {
            let rest = url.as_str().trim_start_matches("about:");
            let text = percent_decode(rest).unwrap_or_else(|| rest.to_string());
            Some(Ok(response(url, "text/html; charset=utf-8".into(), text.into_bytes())))
        }
        _ => None,
    }
}

fn percent_decode(s: &str) -> Option<String> {
    let b = s.as_bytes();
    let mut o = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            let h = std::str::from_utf8(&b[i + 1..i + 3]).ok()?;
            o.push(u8::from_str_radix(h, 16).ok()?);
            i += 3;
        } else {
            o.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8(o).ok()
}

/// Bytes from base64 (what is not base64 is skipped).
pub fn base64(s: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(s.len() * 3 / 4);
    let (mut acc, mut bits) = (0u32, 0);
    for c in s.bytes() {
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => continue,
        } as u32;
        acc = acc << 6 | v;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
        }
    }
    out
}

/// Make the page's scripts and fetches go to the control.
pub fn install() {
    webcore::http::set_handler(source);
    webjs::set_host(std::sync::Arc::new(host));
    webjs::always_run();
}
