//! RS2UPD: updates an installed rs2 from within (docs/UPDATE.md). It finds
//! the latest release on GitHub, downloads its live ISO and checks it, or
//! takes an ISO that is there, and has it applied at the next start: the
//! files of a running system cannot be replaced. That is APPLY.EXE's work,
//! which comes out of the ISO itself.

use std::fs::{self, File, OpenOptions};
use std::io::{self, BufRead, BufReader, IsTerminal, Read, Seek, SeekFrom, Write};
use std::path::Path;
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::time::Duration;

use livedisc::{Disc, Source};
use rs2libc as _;
use serde_json::Value;
use url::Url;
use webcore::http::{self, CacheMode};

mod release;

use release::{Release, Verdict};

const RELEASES: &str = "https://api.github.com/repos/dparnell/rs-2/releases?per_page=20";
const DIR: &str = "C:\\RS2\\UPDATE";
const READY: &str = "C:\\RS2\\UPDATE\\READY";
const ISO: &str = "C:\\RS2\\UPDATE\\RS2LIVE.ISO";
/// The download until it is whole, and what it is of.
const PART: &str = "C:\\RS2\\UPDATE\\RS2LIVE.PRT";
const PART_OF: &str = "C:\\RS2\\UPDATE\\RS2LIVE.TAG";
const APPLY: &str = "C:\\RS2\\UPDATE\\APPLY.EXE";
const CHKDSK: &str = "C:\\RS2\\UPDATE\\CHKDSK.EXE";

const HELP: &str = "\
Updates this rs2 to the latest release. Your settings, desktop, programs and
files are kept. The update is prepared while you work, and done when the
computer next starts.

RS2UPD              look for a newer release, download and prepare it
RS2UPD file.iso     prepare the update from a live ISO that is there
RS2UPD /CHECK       only say whether there is a newer release
RS2UPD /CANCEL      give up an update that is prepared, or its download

  /YES              do not ask
  /FORCE            also when the release is not newer
  /FROM:address     the list of releases (as GitHub's API has it)
";

type Res<T> = Result<T, String>;

/// /WINDOW: PMUPD.EXE started it and reads what `tell` writes.
static WINDOW: AtomicBool = AtomicBool::new(false);

/// A line for PMUPD: `@` and a word, then what goes with it. (A line of its
/// own: the one before may be unfinished.)
fn tell(what: &str) {
    if WINDOW.load(Relaxed) {
        println!("\n@{what}");
        let _ = io::stdout().flush();
    }
}

fn main() {
    let r = run();
    let _ = io::stdout().flush();
    match r {
        Ok(code) => std::process::exit(code),
        Err(e) => {
            tell(&format!("ERROR {e}"));
            eprintln!("RS2UPD: {e}");
            std::process::exit(1);
        }
    }
}

#[derive(Default)]
struct Opts {
    iso: Option<String>,
    check: bool,
    cancel: bool,
    yes: bool,
    force: bool,
    from: Option<String>,
}

fn run() -> Res<i32> {
    let mut o = Opts::default();
    for a in std::env::args().skip(1) {
        let u = a.to_ascii_uppercase();
        match u.strip_prefix(['/', '-']) {
            Some("CHECK") => o.check = true,
            Some("CANCEL") => o.cancel = true,
            Some("YES" | "Y") => o.yes = true,
            Some("FORCE") => o.force = true,
            Some("WINDOW") => WINDOW.store(true, Relaxed),
            Some(x) if x.starts_with("FROM:") => o.from = Some(a[6..].to_string()),
            Some("?" | "HELP") => {
                print!("{HELP}");
                return Ok(0);
            }
            Some(_) => return Err(format!("unknown option {a} (RS2UPD /? lists them)")),
            None if o.iso.is_none() => o.iso = Some(a),
            None => return Err("one ISO at a time".into()),
        }
    }
    if o.cancel {
        return cancel();
    }
    let here = version();
    tell(&format!("HERE {here}"));
    if WINDOW.load(Relaxed) && o.check && o.iso.is_none() && Path::new(READY).exists() {
        let iso = fs::read_to_string(READY).unwrap_or_default();
        let v = with_disc(iso.lines().next().unwrap_or("").trim(), |d| Ok(d.version()));
        tell(&format!("READY {}", v.unwrap_or_default()));
        return Ok(0);
    }
    if !o.check {
        // The live system has the installer, which an installed one lacks.
        if Path::new("C:\\OS2\\INSTALL.EXE").exists() {
            return Err("this is the live system; \"Install rs2\" on the desktop updates the rs2 on a disk".into());
        }
        if Path::new(READY).exists() && !ask(&o, "An update is prepared already. Prepare another in its place?") {
            println!("Restart the computer to finish the one there is.");
            return Ok(0);
        }
    }
    println!("This system: {here}");
    let (iso, ours) = match &o.iso {
        Some(p) => {
            let p = if o.check { (p.clone(), false) } else { given(p)? };
            if !o.check {
                fs::create_dir_all(DIR).map_err(|e| format!("{DIR}: {e}"))?;
            }
            p
        }
        None => {
            let r = latest(o.from.as_deref().unwrap_or(RELEASES))?;
            println!("Latest release: {} of {} ({} MB)", r.tag, r.date, r.size >> 20);
            let verdict = release::compare(&here, &r);
            let word = match verdict {
                Verdict::Newer => "newer",
                Verdict::Same => "same",
                Verdict::Older => "older",
            };
            tell(&format!("LATEST {word} {} {} {}", r.tag, r.date, r.size >> 20));
            match verdict {
                Verdict::Newer => {}
                Verdict::Same if !o.force => {
                    println!("This system is up to date.");
                    return Ok(0);
                }
                Verdict::Older if !o.force => {
                    println!("This system is newer than that (/FORCE goes back to it).");
                    return Ok(0);
                }
                _ => println!("It is not newer than this system."),
            }
            if o.check {
                println!("RS2UPD updates to it.");
                return Ok(0);
            }
            if !ask(&o, "Download it and update?") {
                return Ok(0);
            }
            fs::create_dir_all(DIR).map_err(|e| format!("{DIR}: {e}"))?;
            download(&r)?;
            (ISO.to_string(), true)
        }
    };
    let new = with_disc(&iso, |d| Ok(d.version()))?;
    tell(&format!("ISO {new}"));
    if o.check || o.iso.is_some() {
        println!("The ISO:     {new}");
    }
    if o.check {
        return Ok(0);
    }
    if o.iso.is_some() && !ask(&o, "Update to it?") {
        return Ok(0);
    }
    tell("STEP Preparing the update...");
    prepare(&iso, ours)?;
    tell(&format!("READY {new}"));
    println!();
    println!("The update is prepared. Shut down and restart the computer to finish it;");
    println!("that takes a few minutes. Until then everything works as before.");
    Ok(0)
}

fn ask(o: &Opts, what: &str) -> bool {
    if o.yes {
        return true;
    }
    if !io::stdin().is_terminal() {
        println!("{what} (/YES says yes)");
        return false;
    }
    print!("{what} (Y or N) ");
    let _ = io::stdout().flush();
    let mut l = String::new();
    io::stdin().read_line(&mut l).is_ok() && l.trim().eq_ignore_ascii_case("y")
}

fn version() -> String {
    fs::read("C:\\RS2\\VERSION").map(|t| String::from_utf8_lossy(&t).trim().to_string()).unwrap_or_else(|_| "an earlier rs2".into())
}

fn cancel() -> Res<i32> {
    let there = Path::new(READY).exists();
    // READY first: without it nothing happens at the next start.
    if there {
        fs::remove_file(READY).map_err(|e| format!("{READY}: {e}"))?;
    }
    let mut n = there as u32;
    for f in [ISO, PART, PART_OF, APPLY, CHKDSK] {
        n += fs::remove_file(f).is_ok() as u32;
    }
    println!("{}", if there { "The update is cancelled." } else if n != 0 { "The download is deleted." } else { "No update is prepared." });
    Ok(0)
}

/// The ISO the user names, in full, and whether it is a copy of ours: one
/// that is not on C: is copied there, as other drives may have other
/// letters, or be away, at the next start.
fn given(path: &str) -> Res<(String, bool)> {
    let p = fs::canonicalize(path).map_err(|e| format!("{path}: {e}"))?.to_string_lossy().replace('/', "\\");
    if p.to_ascii_uppercase().starts_with("C:\\") {
        return Ok((p, false));
    }
    with_disc(&p, |_| Ok(()))?;
    let size = fs::metadata(&p).map_err(|e| format!("{path}: {e}"))?.len();
    fs::create_dir_all(DIR).map_err(|e| format!("{DIR}: {e}"))?;
    room(size)?;
    println!("Copying {p} to drive C:...");
    tell("STEP Copying the ISO to drive C:...");
    let _ = fs::remove_file(ISO);
    // (Not fs::copy: a file on a CD is read-only, and so would its copy be.)
    let copied = File::open(&p).and_then(|mut from| {
        let mut to = File::create(ISO)?;
        io::copy(&mut from, &mut to)
    });
    if let Err(e) = copied {
        let _ = fs::remove_file(ISO);
        return Err(format!("{p} cannot be copied: {e}"));
    }
    Ok((ISO.into(), true))
}

/// Enough space on C: for `need` bytes?
fn room(need: u64) -> Res<()> {
    let free = free_space();
    if need + (32 << 20) > free {
        return Err(format!("drive C: has too little space: {} MB more must be free", (need + (32 << 20) - free).div_ceil(1 << 20)));
    }
    Ok(())
}

fn free_space() -> u64 {
    unsafe extern "C" {
        #[link_name = "DOSCALLS.278"]
        fn DosQueryFSInfo(disk: u32, level: u32, buf: *mut u32, cb: u32) -> u32;
    }
    let mut a = [0u32; 5];
    // (An unknown amount is no reason to stop: writing will tell.)
    if unsafe { DosQueryFSInfo(3, 1, a.as_mut_ptr(), 18) } != 0 {
        return u64::MAX;
    }
    a[3] as u64 * a[1] as u64 * (a[4] & 0xffff) as u64
}

// ---- The ISO ----

struct Iso(std::sync::Mutex<File>);

impl Source for Iso {
    fn read_at(&self, off: u64, buf: &mut [u8]) -> bool {
        let mut f = self.0.lock().unwrap();
        f.seek(SeekFrom::Start(off)).and_then(|_| f.read_exact(buf)).is_ok()
    }
}

fn with_disc<T>(path: &str, f: impl FnOnce(&Disc<Iso>) -> Res<T>) -> Res<T> {
    let file = File::open(path).map_err(|e| format!("{path}: {e}"))?;
    let d = Disc::open(Iso(std::sync::Mutex::new(file))).ok_or_else(|| format!("{path} is not an rs2 live ISO, or it is damaged"))?;
    f(&d)
}

/// Have `iso` applied at the next start.
fn prepare(iso: &str, ours: bool) -> Res<()> {
    let _ = fs::remove_file(READY);
    // Left by updates before.
    for e in fs::read_dir(DIR).into_iter().flatten().flatten() {
        let n = e.file_name().to_string_lossy().to_ascii_uppercase();
        if matches!(n.as_str(), "CONFIG.BAK" | "CONFIG.TMP" | "READY.TMP") || n.strip_prefix("OLD").is_some_and(|x| x.parse::<u32>().is_ok()) {
            let _ = fs::remove_file(e.path());
        }
    }
    with_disc(iso, |d| {
        let apply = d.get("RS2\\BOOT\\APPLY.EXE").ok_or("this version cannot be installed from within a running system: start the computer from the ISO and update there")?;
        write(APPLY, &apply)?;
        // The check of a drive that was not shut down cleanly comes before
        // the update, which may just have been replacing the program.
        write(CHKDSK, &d.get("OS2\\CHKDSK.EXE").ok_or("the ISO lacks CHKDSK.EXE")?)
    })?;
    let r = Command::new(APPLY).arg("/CHECK").arg(iso).output().map_err(|e| format!("{APPLY}: {e}"))?;
    if !r.status.success() {
        let why = String::from_utf8_lossy(&r.stdout).split_whitespace().collect::<Vec<_>>().join(" ");
        return Err(format!("the update cannot be done; nothing was changed. {why}"));
    }
    sync(iso)?;
    // Whole or not there: written under another name.
    let tmp = format!("{DIR}\\READY.TMP");
    write(&tmp, format!("{iso}\r\n{}", if ours { "DELETE\r\n" } else { "" }).as_bytes())?;
    fs::rename(&tmp, READY).map_err(|e| format!("{READY}: {e}"))?;
    Ok(())
}

fn write(path: &str, data: &[u8]) -> Res<()> {
    let mut f = File::create(path).map_err(|e| format!("{path}: {e}"))?;
    f.write_all(data).and_then(|_| f.sync_all()).map_err(|e| format!("{path}: {e}"))
}

/// `path` is on the disk.
fn sync(path: &str) -> Res<()> {
    OpenOptions::new().read(true).open(path).and_then(|f| f.sync_all()).map_err(|e| format!("{path}: {e}"))
}

// ---- The release ----

fn latest(from: &str) -> Res<Release> {
    let url = Url::parse(from).map_err(|e| format!("{from}: {e}"))?;
    let headers = [("Accept".to_string(), "application/vnd.github+json".to_string())];
    // (Just after the start the network may not be up yet.)
    let mut tries = 0;
    let r = loop {
        match http::request("GET", &url, &headers, None, CacheMode::NoStore) {
            Ok(r) => break r,
            Err(e) if tries == 4 => return Err(format!("the list of releases cannot be fetched: {e}")),
            Err(_) => std::thread::sleep(Duration::from_secs(2)),
        }
        tries += 1;
    };
    if r.status != 200 {
        return Err(format!("the list of releases cannot be fetched: the server says {} {}", r.status, r.reason));
    }
    let v: Value = serde_json::from_slice(&r.body).map_err(|e| format!("the list of releases cannot be read: {e}"))?;
    release::latest(&v).ok_or_else(|| "no release has a live ISO with a checksum".into())
}

/// `r`'s ISO as [`ISO`], checked. A download that was cut short goes on where
/// it stopped.
fn download(r: &Release) -> Res<()> {
    let id = format!("{} {}\r\n", r.tag, r.sha256);
    if fs::read_to_string(PART_OF).ok().as_ref() == Some(&id) && fs::metadata(ISO).is_ok_and(|m| m.len() == r.size) {
        println!("It is downloaded already.");
        if checksum(ISO)? == r.sha256 {
            return Ok(());
        }
    }
    let _ = fs::remove_file(ISO);
    if fs::read_to_string(PART_OF).ok().as_ref() != Some(&id) {
        let _ = fs::remove_file(PART);
        write(PART_OF, id.as_bytes())?;
    }
    let have = |p| fs::metadata(p).map_or(0, |m| m.len());
    room(r.size.saturating_sub(have(PART)))?;
    let mut failures = 0;
    while have(PART) < r.size {
        let before = have(PART);
        if let Err(e) = fetch(r, before) {
            failures = if have(PART) > before { 1 } else { failures + 1 };
            println!();
            if failures == 5 || e.fatal {
                return Err(format!("the download stopped: {} (the next try goes on from there)", e.text));
            }
            println!("{}; trying again...", e.text);
            tell(&format!("STEP Trying again ({})...", e.text));
            std::thread::sleep(Duration::from_secs(3 * failures));
        }
    }
    println!();
    println!("Checking it...");
    tell("STEP Checking the download...");
    if checksum(PART)? != r.sha256 {
        let _ = fs::remove_file(PART);
        return Err("the download is damaged: its checksum is not the release's. It is deleted; nothing was changed".into());
    }
    fs::rename(PART, ISO).map_err(|e| format!("{ISO}: {e}"))
}

struct Failure {
    text: String,
    fatal: bool,
}

/// The rest of the ISO from byte `from`, added to PART.
fn fetch(r: &Release, from: u64) -> Result<(), Failure> {
    let soft = |text: String| Failure { text, fatal: false };
    let hard = |text: String| Failure { text, fatal: true };
    let mut url = Url::parse(&r.url).map_err(|e| hard(e.to_string()))?;
    let secure = url.scheme() == "https";
    for _ in 0..10 {
        let conn = http::connect(&url).map_err(|e| soft(e.to_string()))?;
        let mut s = BufReader::with_capacity(64 << 10, conn);
        let host = url.host_str().unwrap_or("");
        let host = url.port().map_or(host.to_string(), |p| format!("{host}:{p}"));
        let query = url.query().map_or(String::new(), |q| format!("?{q}"));
        let range = if from > 0 { format!("Range: bytes={from}-\r\n") } else { String::new() };
        let req = format!("GET {}{query} HTTP/1.1\r\nHost: {host}\r\nUser-Agent: {}\r\nAccept: */*\r\n{range}Connection: close\r\n\r\n", url.path(), http::USER_AGENT);
        s.get_mut().write_all(req.as_bytes()).and_then(|_| s.get_mut().flush()).map_err(|e| soft(e.to_string()))?;
        let mut line = || -> Result<String, Failure> {
            let mut l = String::new();
            // (A server's header lines are short; one that is not ends here.)
            (&mut s).take(16384).read_line(&mut l).map_err(|e| soft(e.to_string()))?;
            Ok(l.trim_end().to_string())
        };
        let status = line()?;
        let code: u32 = status.split(' ').nth(1).and_then(|c| c.parse().ok()).ok_or_else(|| soft("the server does not answer as one".into()))?;
        let (mut location, mut length) = (None, None);
        loop {
            let l = line()?;
            if l.is_empty() {
                break;
            }
            match l.split_once(':') {
                Some((n, v)) if n.eq_ignore_ascii_case("location") => location = Some(v.trim().to_string()),
                Some((n, v)) if n.eq_ignore_ascii_case("content-length") => length = v.trim().parse::<u64>().ok(),
                _ => {}
            }
        }
        match (code, location) {
            (301 | 302 | 303 | 307 | 308, Some(l)) => {
                url = url.join(&l).map_err(|e| hard(e.to_string()))?;
                if secure && url.scheme() != "https" {
                    return Err(hard("the server sends the download over an insecure connection".into()));
                }
                continue;
            }
            (200 | 206, _) => {}
            (500.., _) => return Err(soft(format!("the server says {status}"))),
            _ => return Err(hard(format!("the server says {status}"))),
        }
        // 200: the whole file, whatever was asked for.
        let mut at = if code == 206 { from } else { 0 };
        if length.is_some_and(|n| at + n != r.size) {
            return Err(hard("the file on the server is not as long as the release says".into()));
        }
        let e = |e: io::Error| hard(format!("{PART}: {e}"));
        let mut f = OpenOptions::new().create(true).write(true).truncate(false).open(PART).map_err(e)?;
        f.set_len(at).map_err(e)?;
        f.seek(SeekFrom::Start(at)).map_err(e)?;
        let mut buf = vec![0u8; 256 << 10];
        let mut shown = u64::MAX;
        while at < r.size {
            let n = s.read(&mut buf).map_err(|e| soft(e.to_string()))?;
            if n == 0 {
                return Err(soft("the connection was closed".into()));
            }
            let n = n.min((r.size - at) as usize);
            f.write_all(&buf[..n]).map_err(e)?;
            at += n as u64;
            if at >> 20 != shown {
                shown = at >> 20;
                print!("\rDownloading: {shown} of {} MB ({}%) ", r.size >> 20, at * 100 / r.size);
                let _ = io::stdout().flush();
                tell(&format!("GET {shown} {}", r.size >> 20));
            }
        }
        return f.sync_all().map_err(e);
    }
    Err(hard("too many redirections".into()))
}

/// The SHA-256 of a file, in hexadecimal.
fn checksum(path: &str) -> Res<String> {
    let e = |e| format!("{path}: {e}");
    let mut f = File::open(path).map_err(e)?;
    let mut c = ring::digest::Context::new(&ring::digest::SHA256);
    let mut buf = vec![0u8; 256 << 10];
    loop {
        match f.read(&mut buf).map_err(e)? {
            0 => break,
            n => c.update(&buf[..n]),
        }
    }
    Ok(c.finish().as_ref().iter().map(|b| format!("{b:02x}")).collect())
}
