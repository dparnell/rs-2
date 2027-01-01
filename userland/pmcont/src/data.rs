//! What there is: containers from the kernel (Rs2Linux, RS2API 740,
//! kernel/src/linux/ctl.rs), images and volumes from `CONTAINE list`.

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use pmkit::*;

unsafe extern "C" {
    #[link_name = "RS2API.740"]
    fn Rs2Linux(op: u32, pin: *const u8, cin: u32, pout: *mut u8, cout: u32, actual: *mut u32) -> u32;
}

/// `words`, then `rest`, to operation `op`; what it answers.
pub fn call(op: u32, words: &[u32], rest: &[u8], room: usize) -> Result<Vec<u8>, u32> {
    let mut b: Vec<u8> = words.iter().flat_map(|w| w.to_le_bytes()).collect();
    b.extend_from_slice(rest);
    let mut out = alloc::vec![0u8; room];
    let mut n = 0;
    match unsafe { Rs2Linux(op, b.as_ptr(), b.len() as u32, out.as_mut_ptr(), room as u32, &mut n) } {
        0 => {
            out.truncate(n as usize);
            Ok(out)
        }
        e => Err(e),
    }
}

fn text(op: u32, words: &[u32]) -> Option<String> {
    let b = call(op, words, &[], 256 << 10).ok()?;
    Some(String::from_utf8_lossy(&b).into_owned())
}

#[derive(Clone, Default, PartialEq)]
pub struct Container {
    pub id: u32,
    pub name: String,
    pub image: String,
    /// "running", "restarting", "created" or "exited 0".
    pub state: String,
    /// Seconds since 1970.
    pub created: i64,
    pub programs: u32,
    pub ports: String,
    pub command: String,
    /// The restart policy: kind and, for 1, how many times (0: always).
    pub policy: (u32, u32),
    /// Name (empty: the container's own), path, read-only.
    pub volumes: Vec<(String, String, bool)>,
}

impl Container {
    pub fn running(&self) -> bool {
        self.state == "running"
    }
    /// It runs or will again by itself: `stop` is for it.
    pub fn active(&self) -> bool {
        self.running() || self.state == "restarting"
    }
    pub fn volume_list(&self) -> String {
        self.volumes.iter().filter(|v| !v.0.is_empty()).map(|v| v.0.as_str()).collect::<Vec<_>>().join(", ")
    }
}

#[derive(Clone, Default, PartialEq)]
pub struct Image {
    pub name: String,
    pub id: String,
    pub size: u64,
    /// The ports and directories for volumes it names.
    pub ports: String,
    pub volumes: String,
}

#[derive(Clone, Default, PartialEq)]
pub struct Volume {
    pub name: String,
    pub size: u64,
}

/// The kernel's two lists of containers (operations 9 and 25) as one.
pub fn parse_containers(list: &str, settings: &str) -> Vec<Container> {
    let mut v: Vec<Container> = list
        .lines()
        .filter_map(|l| {
            let f: Vec<&str> = l.splitn(8, '\t').collect();
            let [id, name, image, state, created, programs, ports, command] = f[..] else { return None };
            Some(Container {
                id: id.parse().ok()?,
                name: name.into(),
                image: image.into(),
                state: state.into(),
                created: created.parse().unwrap_or(0),
                programs: programs.parse().unwrap_or(0),
                ports: ports.replace(',', ", "),
                command: command.into(),
                ..Default::default()
            })
        })
        .collect();
    for l in settings.lines() {
        let mut f = l.split('\t');
        let mut n = || f.next().and_then(|n| n.parse::<u32>().ok());
        let (Some(id), Some(kind), Some(most)) = (n(), n(), n()) else { continue };
        let Some(c) = v.iter_mut().find(|c| c.id == id) else { continue };
        c.policy = (kind, most);
        c.volumes = f
            .filter_map(|s| {
                let (name, path) = s.split_once(':')?;
                let (path, ro) = path.strip_suffix(":ro").map_or((path, false), |p| (p, true));
                Some((name.into(), path.into(), ro))
            })
            .collect();
    }
    v
}

pub fn containers() -> Option<Vec<Container>> {
    Some(parse_containers(&text(9, &[])?, &text(25, &[]).unwrap_or_default()))
}

/// The output of `CONTAINE list`, if it is all there.
pub fn parse_list(t: &str) -> Option<(Vec<Image>, Vec<Volume>)> {
    let (mut images, mut volumes) = (Vec::new(), Vec::new());
    for l in t.lines() {
        match l.trim_end_matches('\r').split('\t').collect::<Vec<_>>()[..] {
            ["image", name, id, size, ports, dirs] => images.push(Image { name: name.into(), id: id.into(), size: size.parse().unwrap_or(0), ports: ports.into(), volumes: dirs.into() }),
            ["volume", name, size] => volumes.push(Volume { name: name.into(), size: size.parse().unwrap_or(0) }),
            ["end"] => return Some((images, volumes)),
            _ => {}
        }
    }
    None
}

/// A container's processes, as lines of text.
pub fn processes(id: u32) -> Vec<Vec<u8>> {
    let t = text(20, &[id]).unwrap_or_default();
    let mut v = alloc::vec![b"  PID  Parent   User    CPU time     Memory  Command".to_vec()];
    for l in t.lines() {
        if let [pid, ppid, user, ms, kb, cmd] = l.splitn(6, '\t').collect::<Vec<_>>()[..] {
            let ms: u64 = ms.parse().unwrap_or(0);
            v.push(ansi(&format!("{pid:>5}  {ppid:>6}  {user:>5}  {:>6}.{:02} s  {kb:>7} K  {cmd}", ms / 1000, ms % 1000 / 10)));
        }
    }
    v
}

/// Whether a file is in the container.
pub fn has_file(id: u32, path: &str) -> bool {
    call(17, &[id, 0, 0], path.as_bytes(), 16).is_ok()
}

/// What a container writes, from record `from` on: the next number and the
/// text. None: there is no such container.
pub fn log(id: u32, from: u64) -> Option<(u64, Vec<u8>)> {
    let b = call(10, &[id, 0, from as u32, (from >> 32) as u32, 0], &[], 300 << 10).ok()?;
    let next = rd32(&b, 0) as u64 | (rd32(&b, 4) as u64) << 32;
    let mut out = Vec::new();
    let mut o = 16;
    while o + 5 <= b.len() {
        let n = rd32(&b, o + 1) as usize;
        out.extend_from_slice(b.get(o + 5..o + 5 + n).unwrap_or(&[]));
        o += 5 + n;
    }
    Some((next, out))
}

/// An image's name without what `container` adds by itself.
pub fn short(image: &str) -> &str {
    let s = image.strip_prefix("docker.io/").unwrap_or(image);
    s.strip_prefix("library/").unwrap_or(s)
}

/// Text for the screen (code page 850, of which only what every code page
/// has, and quotation marks, is used).
pub fn ansi(s: &str) -> Vec<u8> {
    s.chars()
        .map(|c| match c {
            ' '..='~' => c as u8,
            '\u{2018}' | '\u{2019}' => b'\'',
            '\u{201c}' | '\u{201d}' => b'"',
            '\u{2013}' | '\u{2014}' => b'-',
            '\t' => b' ',
            _ => b'?',
        })
        .collect()
}

/// A program's output as lines for a window: no escape sequences, CR LF.
pub fn plain(out: &[u8]) -> Vec<u8> {
    let t = String::from_utf8_lossy(out);
    let mut v = Vec::new();
    let mut it = t.chars().peekable();
    while let Some(c) = it.next() {
        match c {
            '\u{1b}' => match it.next() {
                Some('[') => while it.next().is_some_and(|c| !('@'..='~').contains(&c)) {},
                // (Ends with BEL or ESC \.)
                Some(']') => {
                    while let Some(c) = it.next() {
                        if c == '\u{1b}' {
                            it.next();
                        }
                        if c == '\u{7}' || c == '\u{1b}' {
                            break;
                        }
                    }
                }
                _ => {}
            },
            '\n' => v.extend_from_slice(b"\r\n"),
            '\t' => v.extend_from_slice(b"    "),
            c if c < ' ' => {}
            c => v.extend_from_slice(&ansi(c.encode_utf8(&mut [0; 4]))),
        }
    }
    v
}

pub fn size(n: u64) -> Vec<u8> {
    let kb = n.div_ceil(1024);
    if kb < 10240 { format!("{kb} KB") } else { format!("{} MB", kb.div_ceil(1024)) }.into_bytes()
}

/// Seconds since 1970 (UTC) as the local date and time.
pub fn when(secs: i64) -> Vec<u8> {
    let mut d = os2::DateTime { hours: 0, minutes: 0, seconds: 0, hundredths: 0, day: 0, month: 0, year: 0, timezone: -1, weekday: 0 };
    unsafe { os2::DosGetDateTime(&mut d) };
    let zone = d.timezone;
    date(secs - if zone == -1 { 0 } else { zone as i64 * 60 })
}

pub fn date(secs: i64) -> Vec<u8> {
    let (days, s) = (secs.div_euclid(86400), secs.rem_euclid(86400));
    // (Years from March, 400 of which have 146097 days.)
    let z = days + 719_468;
    let (era, e) = (z.div_euclid(146_097), z.rem_euclid(146_097));
    let y = (e - e / 1460 + e / 36524 - e / 146_096) / 365;
    let n = e - (365 * y + y / 4 - y / 100);
    let m = (5 * n + 2) / 153;
    let (day, month) = (n - (153 * m + 2) / 5 + 1, if m < 10 { m + 3 } else { m - 9 });
    let year = y + era * 400 + (month <= 2) as i64;
    format!("{year}-{month:02}-{day:02} {:02}:{:02}", s / 3600, s / 60 % 60).into_bytes()
}

pub fn policy_name(p: (u32, u32)) -> String {
    match p {
        (1, 0) => "if it failed".into(),
        (1, n) => format!("if it failed, {n} times at most"),
        (2, _) => "always".into(),
        (3, _) => "unless stopped".into(),
        _ => "no".to_string(),
    }
}
