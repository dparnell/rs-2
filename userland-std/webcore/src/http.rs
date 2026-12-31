//! HTTP/1.1 client over TCP and TLS (rustls with the ring provider and
//! Mozilla's root certificates from webpki-roots).
//!
//! Connections are kept open between requests to the same server
//! (keep-alive, HTTP and HTTPS alike); a request on a kept connection the
//! server has meanwhile closed is sent again on a new one. Responses to GET
//! go through the cache (`cache`). Chunked and length-delimited bodies;
//! gzip and deflate content encodings; redirects; a cookie jar; any method
//! and request headers (for scripts); `file:` URLs read local files and
//! `data:` URLs decode their contents.

use std::collections::HashMap;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use url::Url;

pub const USER_AGENT: &str = "Mozilla/5.0 (OS/2; rs2) WebRS2/0.1";

#[derive(Debug)]
pub struct Response {
    /// The URL the content came from (after redirects).
    pub url: Url,
    pub status: u16,
    pub reason: String,
    /// Header names in lower case.
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl Response {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|(n, _)| n == name).map(|(_, v)| v.as_str())
    }

    /// The MIME type (lower case, without parameters).
    pub fn mime(&self) -> String {
        self.header("content-type").unwrap_or("").split(';').next().unwrap_or("").trim().to_ascii_lowercase()
    }

    /// The charset parameter of Content-Type, if any.
    pub fn charset(&self) -> Option<String> {
        let ct = self.header("content-type")?;
        ct.split(';').skip(1).find_map(|p| {
            let (k, v) = p.split_once('=')?;
            (k.trim().eq_ignore_ascii_case("charset")).then(|| v.trim().trim_matches('"').to_ascii_lowercase())
        })
    }
}

#[derive(Debug)]
pub enum Error {
    Url(String),
    Io(io::Error),
    Tls(String),
    Protocol(String),
    TooManyRedirects,
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        match self {
            Error::Url(s) => write!(f, "bad address: {s}"),
            Error::Io(e) => write!(f, "{e}"),
            Error::Tls(s) => write!(f, "secure connection failed: {s}"),
            Error::Protocol(s) => write!(f, "bad response: {s}"),
            Error::TooManyRedirects => write!(f, "too many redirections"),
        }
    }
}

impl From<io::Error> for Error {
    fn from(e: io::Error) -> Self {
        // rustls reports certificate problems as io::Error(InvalidData).
        if let Some(inner) = e.get_ref().and_then(|i| i.downcast_ref::<rustls::Error>()) {
            return Error::Tls(inner.to_string());
        }
        Error::Io(e)
    }
}

fn tls_config() -> Arc<rustls::ClientConfig> {
    static CONFIG: OnceLock<Arc<rustls::ClientConfig>> = OnceLock::new();
    CONFIG
        .get_or_init(|| {
            let roots = rustls::RootCertStore { roots: webpki_roots::TLS_SERVER_ROOTS.to_vec() };
            let provider = Arc::new(rustls::crypto::ring::default_provider());
            let mut c = rustls::ClientConfig::builder_with_provider(provider)
                .with_safe_default_protocol_versions()
                .expect("TLS versions")
                .with_root_certificates(roots)
                .with_no_client_auth();
            c.alpn_protocols = vec![b"http/1.1".to_vec()];
            Arc::new(c)
        })
        .clone()
}

/// A connection, plain or TLS.
pub enum Conn {
    Plain(TcpStream),
    Tls(Box<rustls::StreamOwned<rustls::ClientConnection, TcpStream>>),
}

impl Read for Conn {
    fn read(&mut self, b: &mut [u8]) -> io::Result<usize> {
        match self {
            Conn::Plain(s) => s.read(b),
            Conn::Tls(s) => match s.read(b) {
                // Servers that close without close_notify: end of data.
                Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => Ok(0),
                r => r,
            },
        }
    }
}

impl Write for Conn {
    fn write(&mut self, b: &[u8]) -> io::Result<usize> {
        match self {
            Conn::Plain(s) => s.write(b),
            Conn::Tls(s) => s.write(b),
        }
    }
    fn flush(&mut self) -> io::Result<()> {
        match self {
            Conn::Plain(s) => s.flush(),
            Conn::Tls(s) => s.flush(),
        }
    }
}

pub fn connect(url: &Url) -> Result<Conn, Error> {
    let host = url.host_str().ok_or_else(|| Error::Url(url.to_string()))?;
    let port = url.port_or_known_default().ok_or_else(|| Error::Url(url.to_string()))?;
    let tcp = TcpStream::connect((host, port))?;
    tcp.set_read_timeout(Some(Duration::from_secs(30)))?;
    let _ = tcp.set_nodelay(true);
    match url.scheme() {
        "http" => Ok(Conn::Plain(tcp)),
        "https" => {
            let name = rustls::pki_types::ServerName::try_from(host.to_string()).map_err(|e| Error::Url(e.to_string()))?;
            let conn = rustls::ClientConnection::new(tls_config(), name).map_err(|e| Error::Tls(e.to_string()))?;
            let mut s = rustls::StreamOwned::new(conn, tcp);
            // Handshake now, so that certificate errors show as such.
            while s.conn.is_handshaking() {
                s.conn.complete_io(&mut s.sock)?;
            }
            Ok(Conn::Tls(Box::new(s)))
        }
        s => Err(Error::Url(format!("unsupported scheme {s}"))),
    }
}

/// Cookies by host: name -> value.
static COOKIES: Mutex<Option<HashMap<String, Vec<(String, String)>>>> = Mutex::new(None);

/// The cookies sent to `url`, as a Cookie header has them.
pub fn cookie_header(url: &Url) -> Option<String> {
    let host = url.host_str()?.to_ascii_lowercase();
    let jar = COOKIES.lock().unwrap();
    let jar = jar.as_ref()?;
    let mut parts = Vec::new();
    for (domain, list) in jar.iter() {
        if host == *domain || host.ends_with(&format!(".{domain}")) {
            for (n, v) in list {
                parts.push(format!("{n}={v}"));
            }
        }
    }
    (!parts.is_empty()).then(|| parts.join("; "))
}

/// Keep a cookie as a Set-Cookie header (or `document.cookie`) gives it.
pub fn store_cookie(url: &Url, set: &str) {
    let Some(host) = url.host_str() else { return };
    let mut fields = set.split(';');
    let Some((name, value)) = fields.next().and_then(|nv| nv.split_once('=')) else { return };
    let mut domain = host.to_ascii_lowercase();
    for f in fields {
        if let Some((k, v)) = f.split_once('=') {
            if k.trim().eq_ignore_ascii_case("domain") {
                let d = v.trim().trim_start_matches('.').to_ascii_lowercase();
                if domain == d || domain.ends_with(&format!(".{d}")) {
                    domain = d;
                }
            }
        }
    }
    let mut jar = COOKIES.lock().unwrap();
    let list = jar.get_or_insert_with(HashMap::new).entry(domain).or_default();
    let name = name.trim().to_string();
    list.retain(|(n, _)| *n != name);
    list.push((name, value.trim().to_string()));
}

/// A request body and its type.
pub struct Body<'a> {
    pub content_type: &'a str,
    pub data: &'a [u8],
}

/// How a request uses the cache.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum CacheMode {
    /// Fresh responses from the cache; stale ones revalidated.
    Normal,
    /// Ask the server even if fresh (conditionally when we can): Reload.
    Revalidate,
    /// Neither read nor write the cache.
    NoStore,
}

/// Fetch `url`, following redirects.
pub fn get(url: &Url) -> Result<Response, Error> {
    fetch(url, None)
}

pub fn fetch(url: &Url, body: Option<Body>) -> Result<Response, Error> {
    fetch_mode(url, body, CacheMode::Normal)
}

pub fn fetch_mode(url: &Url, body: Option<Body>, mode: CacheMode) -> Result<Response, Error> {
    let method = if body.is_some() { "POST" } else { "GET" };
    request(method, url, &[], body, mode)
}

/// Any request (XMLHttpRequest and fetch()), following redirects: 303,
/// and 301/302 after POST, become GET without a body.
pub fn request(method: &str, url: &Url, headers: &[(String, String)], mut body: Option<Body>, mode: CacheMode) -> Result<Response, Error> {
    let mut url = url.clone();
    let mut method = method.to_ascii_uppercase();
    let mut headers = headers.to_vec();
    for _ in 0..10 {
        let r = send(&method, &url, &headers, body.as_ref(), mode)?;
        if matches!(r.status, 301 | 302 | 303 | 307 | 308) {
            if let Some(loc) = r.header("location") {
                let from = url.origin();
                url = url.join(loc).map_err(|e| Error::Url(e.to_string()))?;
                // A password or token is for the server it was given for.
                if url.origin() != from {
                    headers.retain(|(n, _)| !n.eq_ignore_ascii_case("authorization"));
                }
                if r.status == 303 || (matches!(r.status, 301 | 302) && method == "POST") {
                    body = None;
                    if method != "HEAD" {
                        method = "GET".into();
                    }
                }
                continue;
            }
        }
        return Ok(r);
    }
    Err(Error::TooManyRedirects)
}

/// One request, no redirects followed.
pub fn fetch_once(url: &Url, body: Option<&Body>) -> Result<Response, Error> {
    send(if body.is_some() { "POST" } else { "GET" }, url, &[], body, CacheMode::Normal)
}

/// A program's own source of documents, asked before any other: Some(...)
/// for an address it serves (the WebBrowser control's `res:` resources and
/// the HTML a program gives it), None for the rest.
pub type Handler = fn(&Url) -> Option<Result<Response, Error>>;

static HANDLER: std::sync::OnceLock<Handler> = std::sync::OnceLock::new();

pub fn set_handler(h: Handler) {
    let _ = HANDLER.set(h);
}

/// One request through the cache.
fn send(method: &str, url: &Url, headers: &[(String, String)], body: Option<&Body>, mode: CacheMode) -> Result<Response, Error> {
    if let Some(r) = HANDLER.get().and_then(|h| h(url)) {
        return r;
    }
    match url.scheme() {
        "file" => return file(url),
        "data" => return data(url),
        "about" => {
            return Ok(Response {
                url: url.clone(),
                status: 200,
                reason: "OK".into(),
                headers: vec![("content-type".into(), "text/html; charset=utf-8".into())],
                body: crate::about::page(url.path()).into_bytes(),
            });
        }
        _ => {}
    }
    let cacheable = method == "GET" && body.is_none() && mode != CacheMode::NoStore && !headers.iter().any(|(n, _)| n.eq_ignore_ascii_case("authorization"));
    let cached = if cacheable { crate::cache::lookup(url) } else { None };
    let mut extra: Vec<(String, String)> = headers.to_vec();
    if let Some(e) = &cached {
        if mode == CacheMode::Normal && e.fresh(crate::cache::now()) {
            crate::cache::note_hit();
            return Ok(e.response(url));
        }
        if let Some(t) = e.etag() {
            extra.push(("If-None-Match".into(), t.to_string()));
        }
        if let Some(t) = e.last_modified() {
            extra.push(("If-Modified-Since".into(), t.to_string()));
        }
    }
    let r = exchange(method, url, &extra, body)?;
    if r.status == 304 {
        if let Some(e) = cached {
            let e = crate::cache::revalidated(url, &e, &r.headers);
            return Ok(e.response(url));
        }
    }
    if cacheable {
        crate::cache::store(url, &r);
    }
    Ok(r)
}

// ---- Connections kept open (HTTP/1.1 keep-alive) ----

struct Idle {
    key: String,
    conn: Conn,
    since: std::time::Instant,
}

static POOL: Mutex<Vec<Idle>> = Mutex::new(Vec::new());
static OPENED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static REUSED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Seconds an idle connection is kept; servers close theirs after 5 to 60.
const IDLE_SECS: u64 = 30;
const POOL_MAX: usize = 16;

fn pool_key(url: &Url) -> String {
    format!("{}://{}:{}", url.scheme(), url.host_str().unwrap_or(""), url.port_or_known_default().unwrap_or(0))
}

fn take_idle(key: &str) -> Option<Conn> {
    let mut p = POOL.lock().unwrap_or_else(|e| e.into_inner());
    p.retain(|i| i.since.elapsed().as_secs() < IDLE_SECS);
    let i = p.iter().rposition(|i| i.key == key)?;
    Some(p.remove(i).conn)
}

fn put_idle(key: String, conn: Conn) {
    let mut p = POOL.lock().unwrap_or_else(|e| e.into_inner());
    p.push(Idle { key, conn, since: std::time::Instant::now() });
    if p.len() > POOL_MAX {
        p.remove(0);
    }
}

/// Connections opened and requests sent on a kept connection since the
/// program started.
pub fn connection_stats() -> (u64, u64) {
    use std::sync::atomic::Ordering::Relaxed;
    (OPENED.load(Relaxed), REUSED.load(Relaxed))
}

/// Close the idle connections.
pub fn close_idle() {
    POOL.lock().unwrap_or_else(|e| e.into_inner()).clear();
}

enum Failure {
    /// Nothing came back on a kept connection: the server had closed it.
    Stale(Error),
    Other(Error),
}

/// A request on a kept connection if there is one, else on a new one.
fn exchange(method: &str, url: &Url, headers: &[(String, String)], body: Option<&Body>) -> Result<Response, Error> {
    use std::sync::atomic::Ordering::Relaxed;
    let key = pool_key(url);
    while let Some(conn) = take_idle(&key) {
        REUSED.fetch_add(1, Relaxed);
        match exchange_on(conn, &key, method, url, headers, body) {
            Ok(r) => return Ok(r),
            Err(Failure::Other(e)) => return Err(e),
            Err(Failure::Stale(_)) => REUSED.fetch_sub(1, Relaxed),
        };
    }
    OPENED.fetch_add(1, Relaxed);
    let conn = connect(url)?;
    exchange_on(conn, &key, method, url, headers, body).map_err(|f| match f {
        Failure::Stale(e) | Failure::Other(e) => e,
    })
}

fn exchange_on(mut conn: Conn, key: &str, method: &str, url: &Url, headers: &[(String, String)], body: Option<&Body>) -> Result<Response, Failure> {
    let mut path = url.path().to_string();
    if let Some(q) = url.query() {
        path.push('?');
        path.push_str(q);
    }
    let host = match url.port() {
        Some(p) => format!("{}:{p}", url.host_str().unwrap_or("")),
        None => url.host_str().unwrap_or("").to_string(),
    };
    let has = |name: &str| headers.iter().any(|(n, _)| n.eq_ignore_ascii_case(name));
    let mut req = format!("{method} {path} HTTP/1.1\r\nHost: {host}\r\nUser-Agent: {USER_AGENT}\r\n");
    if !has("accept") {
        req.push_str("Accept: text/html,application/xhtml+xml,*/*;q=0.8\r\n");
    }
    req.push_str("Accept-Encoding: gzip, deflate\r\n");
    if !has("accept-language") {
        req.push_str("Accept-Language: en\r\n");
    }
    req.push_str("Connection: keep-alive\r\n");
    for (n, v) in headers {
        // What the browser sets itself.
        if matches!(n.to_ascii_lowercase().as_str(), "host" | "connection" | "content-length" | "accept-encoding" | "user-agent" | "cookie" | "transfer-encoding") {
            continue;
        }
        req.push_str(&format!("{n}: {v}\r\n"));
    }
    if let Some(c) = cookie_header(url) {
        req.push_str(&format!("Cookie: {c}\r\n"));
    }
    if let Some(b) = body {
        if !has("content-type") {
            req.push_str(&format!("Content-Type: {}\r\n", b.content_type));
        }
        req.push_str(&format!("Content-Length: {}\r\n", b.data.len()));
    } else if matches!(method, "POST" | "PUT" | "PATCH") {
        req.push_str("Content-Length: 0\r\n");
    }
    req.push_str("\r\n");
    let mut out = req.into_bytes();
    if let Some(b) = body {
        out.extend_from_slice(b.data);
    }
    if let Err(e) = conn.write_all(&out).and_then(|_| conn.flush()) {
        return Err(Failure::Stale(e.into()));
    }
    let mut r = BufReader::with_capacity(16384, conn);
    let mut line = String::new();
    // The status line, after any 100 Continue.
    let (proto, status, reason) = loop {
        line.clear();
        match r.read_line(&mut line) {
            Ok(0) => return Err(Failure::Stale(Error::Protocol("the server closed the connection".into()))),
            Ok(_) => {}
            Err(e) => return Err(Failure::Stale(e.into())),
        }
        let mut it = line.trim_end().splitn(3, ' ');
        let proto = it.next().unwrap_or("").to_string();
        if !proto.starts_with("HTTP/") {
            return Err(Failure::Other(Error::Protocol(format!("status line {:?}", line.trim_end()))));
        }
        let status: u16 = it.next().and_then(|s| s.parse().ok()).ok_or_else(|| Failure::Other(Error::Protocol(line.clone())))?;
        let reason = it.next().unwrap_or("").to_string();
        if (100..200).contains(&status) && status != 101 {
            // Skip its headers.
            loop {
                line.clear();
                if r.read_line(&mut line).map_err(|e| Failure::Other(e.into()))? == 0 || line.trim_end().is_empty() {
                    break;
                }
            }
            continue;
        }
        break (proto, status, reason);
    };
    let other = |e: io::Error| Failure::Other(e.into());
    let mut headers = Vec::new();
    loop {
        line.clear();
        if r.read_line(&mut line).map_err(other)? == 0 {
            break;
        }
        let l = line.trim_end();
        if l.is_empty() {
            break;
        }
        if let Some((n, v)) = l.split_once(':') {
            headers.push((n.trim().to_ascii_lowercase(), v.trim().to_string()));
        }
    }
    for (n, v) in &headers {
        if n == "set-cookie" {
            store_cookie(url, v);
        }
    }
    let hdr = |name: &str| headers.iter().find(|(n, _)| n == name).map(|(_, v)| v.clone());
    let mut raw = Vec::new();
    // Whether the connection can carry another request afterwards.
    let mut reusable = proto == "HTTP/1.1" && !hdr("connection").is_some_and(|c| c.to_ascii_lowercase().contains("close"));
    if !(method == "HEAD" || status == 204 || status == 304) {
        if hdr("transfer-encoding").is_some_and(|t| t.to_ascii_lowercase().contains("chunked")) {
            loop {
                line.clear();
                r.read_line(&mut line).map_err(other)?;
                let size = usize::from_str_radix(line.trim().split(';').next().unwrap_or("0").trim(), 16).unwrap_or(0);
                if size == 0 {
                    break;
                }
                let start = raw.len();
                raw.resize(start + size, 0);
                r.read_exact(&mut raw[start..]).map_err(other)?;
                line.clear();
                r.read_line(&mut line).map_err(other)?;
            }
            // Trailers, up to the empty line.
            loop {
                line.clear();
                if r.read_line(&mut line).map_err(other)? == 0 {
                    reusable = false;
                    break;
                }
                if line.trim_end().is_empty() {
                    break;
                }
            }
        } else if let Some(len) = hdr("content-length").and_then(|l| l.trim().parse::<usize>().ok()) {
            raw.resize(len, 0);
            let mut got = 0;
            while got < len {
                let n = r.read(&mut raw[got..]).map_err(other)?;
                if n == 0 {
                    reusable = false;
                    break;
                }
                got += n;
            }
            raw.truncate(got);
        } else {
            r.read_to_end(&mut raw).map_err(other)?;
            reusable = false;
        }
    }
    if reusable && r.buffer().is_empty() {
        put_idle(key.to_string(), r.into_inner());
    }
    let body = match hdr("content-encoding").map(|e| e.to_ascii_lowercase()) {
        Some(e) if e.contains("gzip") => {
            let mut v = Vec::new();
            flate2::read::GzDecoder::new(&raw[..]).read_to_end(&mut v).map(|_| v).unwrap_or(raw)
        }
        Some(e) if e.contains("deflate") => {
            let mut v = Vec::new();
            match flate2::read::ZlibDecoder::new(&raw[..]).read_to_end(&mut v) {
                Ok(_) => v,
                Err(_) => {
                    let mut v = Vec::new();
                    flate2::read::DeflateDecoder::new(&raw[..]).read_to_end(&mut v).map(|_| v).unwrap_or(raw)
                }
            }
        }
        _ => raw,
    };
    Ok(Response { url: url.clone(), status, reason, headers, body })
}

fn mime_for(path: &str) -> &'static str {
    let ext = path.rsplit('.').next().unwrap_or("").to_ascii_lowercase();
    match ext.as_str() {
        "htm" | "html" => "text/html",
        "css" => "text/css",
        "js" => "text/javascript",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "bmp" => "image/bmp",
        "txt" | "cmd" | "sys" | "ini" => "text/plain",
        _ => "application/octet-stream",
    }
}

/// A file: URL: file:///C:/dir/page.html.
fn file(url: &Url) -> Result<Response, Error> {
    let mut path = url.path().to_string();
    let decoded = percent_decode(&path);
    path = decoded.trim_start_matches('/').to_string();
    if path.len() < 2 || path.as_bytes()[1] != b':' {
        path = format!("/{path}");
    }
    let meta = std::fs::metadata(&path)?;
    if meta.is_dir() {
        let mut names: Vec<(bool, String)> = std::fs::read_dir(&path)?
            .filter_map(|e| e.ok())
            .map(|e| (e.file_type().map(|t| t.is_dir()).unwrap_or(false), e.file_name().to_string_lossy().into_owned()))
            .collect();
        names.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.to_ascii_lowercase().cmp(&b.1.to_ascii_lowercase())));
        let mut html = format!("<html><head><title>{}</title></head><body><h1>Index of {}</h1><ul>", escape(&path), escape(&path));
        let base = url.as_str().trim_end_matches('/');
        html.push_str(&format!("<li><a href=\"{base}/..\">..</a></li>"));
        for (dir, n) in names {
            html.push_str(&format!("<li><a href=\"{base}/{}\">{}{}</a></li>", escape(&n), escape(&n), if dir { "/" } else { "" }));
        }
        html.push_str("</ul></body></html>");
        return Ok(Response {
            url: url.clone(),
            status: 200,
            reason: "OK".into(),
            headers: vec![("content-type".into(), "text/html; charset=utf-8".into())],
            body: html.into_bytes(),
        });
    }
    let body = std::fs::read(&path)?;
    Ok(Response {
        url: url.clone(),
        status: 200,
        reason: "OK".into(),
        headers: vec![("content-type".into(), mime_for(&path).into())],
        body,
    })
}

fn data(url: &Url) -> Result<Response, Error> {
    let s = &url.as_str()[5..];
    let (meta, payload) = s.split_once(',').ok_or_else(|| Error::Url("data: without a comma".into()))?;
    let base64 = meta.ends_with(";base64");
    let mime = meta.trim_end_matches(";base64");
    let body = if base64 { base64_decode(payload) } else { percent_decode(payload).into_bytes() };
    Ok(Response {
        url: url.clone(),
        status: 200,
        reason: "OK".into(),
        headers: vec![("content-type".into(), if mime.is_empty() { "text/plain".into() } else { mime.to_string() })],
        body,
    })
}

pub fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            let hex = |c: u8| (c as char).to_digit(16);
            if let (Some(h), Some(l)) = (hex(b[i + 1]), hex(b[i + 2])) {
                out.push((h * 16 + l) as u8);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

pub fn base64_decode(s: &str) -> Vec<u8> {
    let mut out = Vec::new();
    let (mut acc, mut bits) = (0u32, 0);
    for c in s.bytes() {
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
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

pub fn escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

/// Text of a response body: the charset from the header, else a
/// `<meta charset>` in the first KB, else UTF-8 if it is valid, else
/// windows-1252.
pub fn decode_text(r: &Response) -> String {
    let label = r.charset().or_else(|| sniff_meta_charset(&r.body));
    let enc = label
        .and_then(|l| encoding_rs::Encoding::for_label(l.as_bytes()))
        .unwrap_or_else(|| if std::str::from_utf8(&r.body).is_ok() { encoding_rs::UTF_8 } else { encoding_rs::WINDOWS_1252 });
    enc.decode(&r.body).0.into_owned()
}

fn sniff_meta_charset(b: &[u8]) -> Option<String> {
    let head = String::from_utf8_lossy(&b[..b.len().min(2048)]).to_ascii_lowercase();
    let i = head.find("charset=")?;
    let rest = head[i + 8..].trim_start_matches(['"', '\'']);
    let end = rest.find(|c: char| !(c.is_ascii_alphanumeric() || c == '-' || c == '_')).unwrap_or(rest.len());
    (end > 0).then(|| rest[..end].to_string())
}
