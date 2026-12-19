//! Downloads. Servo has none: a file it cannot show is fetched again here,
//! by a thread of its own, straight to the disk: HTTP/1.1 over TCP or TLS
//! (rustls, Mozilla's root certificates), with the page's cookies.

use std::fs::File;
use std::io::{BufRead, BufReader, Error, ErrorKind, Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use url::Url;

#[derive(Default)]
pub struct Download {
    pub url: String,
    pub file: PathBuf,
    pub done: AtomicU64,
    /// 0: not known.
    pub total: AtomicU64,
    pub cancelled: AtomicBool,
    /// How it ended.
    pub result: Mutex<Option<Result<(), String>>>,
}

impl Download {
    pub fn describe(&self) -> String {
        let name = self.file.file_name().unwrap_or_default().to_string_lossy().into_owned();
        let (done, total) = (self.done.load(Ordering::Relaxed), self.total.load(Ordering::Relaxed));
        match &*self.result.lock().unwrap() {
            Some(Ok(())) => format!("{name}: saved, {}", bytes(done)),
            Some(Err(e)) => format!("{name}: {e}"),
            None if total > 0 => format!("{name}: {}% of {}", done * 100 / total, bytes(total)),
            None => format!("{name}: {}", bytes(done)),
        }
    }
    pub fn running(&self) -> bool {
        self.result.lock().unwrap().is_none()
    }
}

fn bytes(n: u64) -> String {
    match n {
        0..10_000 => format!("{n} bytes"),
        10_000..10_000_000 => format!("{} KB", n / 1000),
        _ => format!("{:.1} MB", n as f64 / 1e6),
    }
}

/// `notify` is called now and then and at the end.
pub fn start(url: Url, file: PathBuf, cookies: String, agent: String, ca: Option<String>, notify: impl Fn() + Send + 'static) -> Arc<Download> {
    let d = Arc::new(Download { url: url.to_string(), file, ..Default::default() });
    let mine = d.clone();
    std::thread::spawn(move || {
        // A part of a file is not the file: it has another name till the end.
        let part = mine.file.with_extension("$$$");
        let r = fetch(&mine, url, &part, &cookies, &agent, ca.as_deref(), &notify).and_then(|()| {
            let _ = std::fs::remove_file(&mine.file);
            std::fs::rename(&part, &mine.file)
        });
        if r.is_err() {
            let _ = std::fs::remove_file(&part);
        }
        *mine.result.lock().unwrap() = Some(r.map_err(|e| e.to_string()));
        notify();
    });
    d
}

fn bad(s: impl Into<String>) -> Error {
    Error::new(ErrorKind::InvalidData, s.into())
}

trait Stream: Read + Write {}
impl<T: Read + Write> Stream for T {}

fn connect(url: &Url, ca: Option<&str>) -> Result<Box<dyn Stream>, Error> {
    let host = url.host_str().ok_or_else(|| bad("no host"))?;
    let port = url.port_or_known_default().ok_or_else(|| bad("no port"))?;
    let name = host.trim_start_matches('[').trim_end_matches(']');
    let mut last = bad("no address");
    for a in (name, port).to_socket_addrs()? {
        match TcpStream::connect_timeout(&a, Duration::from_secs(30)) {
            Ok(s) => {
                s.set_read_timeout(Some(Duration::from_secs(60)))?;
                s.set_write_timeout(Some(Duration::from_secs(60)))?;
                if url.scheme() == "http" {
                    return Ok(Box::new(s));
                }
                use rustls::pki_types::{CertificateDer, ServerName, pem::PemObject};
                let mut roots = rustls::RootCertStore::empty();
                match ca {
                    Some(f) => {
                        for c in CertificateDer::pem_file_iter(f).map_err(|e| bad(e.to_string()))? {
                            roots.add(c.map_err(|e| bad(e.to_string()))?).map_err(|e| bad(e.to_string()))?;
                        }
                    }
                    None => roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned()),
                }
                let config = rustls::ClientConfig::builder().with_root_certificates(roots).with_no_client_auth();
                let server = ServerName::try_from(name.to_string()).map_err(|e| bad(e.to_string()))?;
                let tls = rustls::ClientConnection::new(Arc::new(config), server).map_err(|e| bad(e.to_string()))?;
                return Ok(Box::new(rustls::StreamOwned::new(tls, s)));
            }
            Err(e) => last = e,
        }
    }
    Err(last)
}

fn line(r: &mut impl BufRead) -> Result<String, Error> {
    let mut v = Vec::new();
    r.take(64 << 10).read_until(b'\n', &mut v)?;
    if v.pop() != Some(b'\n') {
        return Err(bad("the answer was cut off"));
    }
    Ok(String::from_utf8_lossy(&v).trim_end().to_string())
}

fn fetch(d: &Download, mut url: Url, part: &PathBuf, cookies: &str, agent: &str, ca: Option<&str>, notify: &dyn Fn()) -> Result<(), Error> {
    let origin = url.origin();
    for _ in 0..10 {
        if !matches!(url.scheme(), "http" | "https") {
            return Err(bad(format!("cannot download from {}:", url.scheme())));
        }
        let mut s = connect(&url, ca)?;
        let mut q = format!("GET {}", &url[url::Position::BeforePath..url::Position::AfterQuery]);
        let host = &url[url::Position::BeforeHost..url::Position::AfterPort];
        q += &format!(" HTTP/1.1\r\nHost: {host}\r\nUser-Agent: {agent}\r\nAccept: */*\r\nAccept-Encoding: identity\r\nConnection: close\r\n");
        // Cookies go to the site they are of only.
        if !cookies.is_empty() && url.origin() == origin {
            q += &format!("Cookie: {cookies}\r\n");
        }
        s.write_all((q + "\r\n").as_bytes())?;
        s.flush()?;
        let mut r = BufReader::with_capacity(64 << 10, s);
        let status = line(&mut r)?;
        let code: u32 = status.split(' ').nth(1).and_then(|c| c.parse().ok()).ok_or_else(|| bad("not HTTP"))?;
        let (mut length, mut chunked, mut location) = (None, false, None);
        for _ in 0..200 {
            let l = line(&mut r)?;
            if l.is_empty() {
                break;
            }
            let (k, v) = l.split_once(':').unwrap_or((&l, ""));
            match k.to_ascii_lowercase().as_str() {
                "content-length" => length = Some(v.trim().parse::<u64>().map_err(|_| bad("bad length"))?),
                "transfer-encoding" => chunked = v.to_ascii_lowercase().contains("chunked"),
                "location" => location = Some(v.trim().to_string()),
                _ => {}
            }
        }
        match (code, location) {
            (301 | 302 | 303 | 307 | 308, Some(l)) => {
                let next = url.join(&l).map_err(|e| bad(e.to_string()))?;
                if url.scheme() == "https" && next.scheme() != "https" {
                    return Err(bad("sent on to an address without encryption"));
                }
                url = next;
                continue;
            }
            (200, _) => {}
            _ => return Err(bad(format!("the server answered {}", status.split_once(' ').map_or("", |s| s.1)))),
        }
        let mut f = File::create(part)?;
        d.total.store(length.filter(|_| !chunked).unwrap_or(0), Ordering::Relaxed);
        if chunked {
            loop {
                let size = line(&mut r)?;
                let n = u64::from_str_radix(size.split(';').next().unwrap_or("").trim(), 16).map_err(|_| bad("bad chunk"))?;
                if n == 0 {
                    break;
                }
                copy(d, &mut r, &mut f, Some(n), notify)?;
                line(&mut r)?;
            }
        } else {
            copy(d, &mut r, &mut f, length, notify)?;
        }
        return f.flush();
    }
    Err(bad("sent on too many times"))
}

fn copy(d: &Download, r: &mut impl Read, f: &mut File, mut left: Option<u64>, notify: &dyn Fn()) -> Result<(), Error> {
    let mut buf = vec![0; 64 << 10];
    let mut told = std::time::Instant::now();
    while left != Some(0) {
        if d.cancelled.load(Ordering::Relaxed) {
            return Err(bad("cancelled"));
        }
        let want = left.map_or(buf.len(), |l| l.min(buf.len() as u64) as usize);
        let n = match r.read(&mut buf[..want]) {
            // Servers may hang up without TLS's good-bye: with a length
            // that is all the same.
            Err(e) if e.kind() == ErrorKind::UnexpectedEof => return Err(bad("the connection was cut")),
            n => n?,
        };
        if n == 0 {
            return if left.is_none() { Ok(()) } else { Err(bad("the connection was cut")) };
        }
        f.write_all(&buf[..n])?;
        d.done.fetch_add(n as u64, Ordering::Relaxed);
        left = left.map(|l| l - n as u64);
        if told.elapsed() > Duration::from_millis(500) {
            told = std::time::Instant::now();
            notify();
        }
    }
    Ok(())
}

/// The name to save a URL's file under, safe on any drive.
pub fn file_name(url: &Url) -> String {
    let last = url.path_segments().and_then(|mut s| s.next_back().map(String::from)).unwrap_or_default();
    let last = percent_decode(&last);
    let name: String = last.chars().map(|c| if c < ' ' || "\\/:*?\"<>|".contains(c) { '_' } else { c }).take(100).collect();
    let name = name.trim_matches(['.', ' ']);
    let stem = name.split('.').next().unwrap_or("").to_ascii_uppercase();
    let device = matches!(stem.as_str(), "CON" | "NUL" | "PRN" | "AUX" | "CLOCK$" | "KBD$" | "SCREEN$" | "POINTER$" | "MOUSE$") || (stem.len() == 4 && (stem.starts_with("COM") || stem.starts_with("LPT")));
    if name.is_empty() || device { "download".into() } else { name.into() }
}

fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        let hex = |k: usize| b.get(i + k).and_then(|c| (*c as char).to_digit(16));
        if let (b'%', Some(h), Some(l)) = (b[i], hex(1), hex(2)) {
            out.push((h * 16 + l) as u8);
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Files nobody wants to look at in a browser, by their ending.
pub fn is_file(url: &Url) -> bool {
    const ENDINGS: &str = " zip exe com msi dll gz tgz bz2 xz zst 7z rar tar iso img wpi rpm deb dmg pkg jar cab arj lzh lha bin doc docx xls xlsx ppt pptx odt ods odp pdf inf hlp ";
    matches!(url.scheme(), "http" | "https")
        && url.path().rsplit('/').next().and_then(|n| n.rsplit_once('.')).is_some_and(|(_, e)| ENDINGS.contains(&format!(" {} ", e.to_ascii_lowercase())))
}
