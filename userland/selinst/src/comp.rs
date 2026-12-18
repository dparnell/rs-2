//! The optional components (`\OS2\INSTALL\RS2COMP.LST`, made by xtask from
//! dist/components.txt), what of them is on the boot drive, and the work:
//! copying a part's files from the install media and making its objects,
//! or deleting its files and destroying its objects.

use alloc::string::String;
use alloc::vec::Vec;

use crate::media::Source;

pub struct Part {
    pub title: String,
    /// (path on the boot drive without the drive, size).
    pub files: Vec<(String, u32)>,
    /// (title;class;location, setup).
    pub objects: Vec<(String, String)>,
    /// Bytes of its files on the boot drive now.
    pub present: u32,
    /// All its files are there.
    pub installed: bool,
    pub selected: bool,
}

impl Part {
    pub fn size(&self) -> u32 {
        self.files.iter().map(|f| f.1).sum()
    }

    pub fn any_present(&self) -> bool {
        self.present > 0 || self.files.iter().any(|(p, _)| file_size(&boot_path(p)).is_some())
    }
}

pub struct Feature {
    pub title: String,
    pub parts: Vec<Part>,
}

pub fn boot_drive() -> u8 {
    pmkit::boot_drive()
}

/// `X:\path` on the boot drive.
pub fn boot_path(p: &str) -> String {
    alloc::format!("{}:\\{}", boot_drive() as char, p)
}

fn z(s: &str) -> Vec<u8> {
    let mut v = s.as_bytes().to_vec();
    v.push(0);
    v
}

/// A file's size (FILESTATUS3 cbFile), None when it is not there (or is
/// a directory).
pub fn file_size(path: &str) -> Option<u32> {
    let mut fs = [0u8; 24];
    let p = z(path);
    if unsafe { os2::DosQueryPathInfo(p.as_ptr(), 1, fs.as_mut_ptr(), 24) } != 0 {
        return None;
    }
    let attr = u32::from_le_bytes([fs[20], fs[21], fs[22], fs[23]]);
    (attr & 0x10 == 0).then(|| u32::from_le_bytes([fs[12], fs[13], fs[14], fs[15]]))
}

/// The list, with what is installed.
pub fn load() -> Result<Vec<Feature>, String> {
    let path = boot_path("OS2\\INSTALL\\RS2COMP.LST");
    let text = read_file(&path).ok_or_else(|| alloc::format!("The list of components, {path}, could not be read."))?;
    let text = String::from_utf8_lossy(&text);
    let mut v: Vec<Feature> = Vec::new();
    for line in text.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#')) {
        let (kw, rest) = line.split_once(' ').unwrap_or((line, ""));
        match kw {
            "FEATURE" => v.push(Feature { title: rest.into(), parts: Vec::new() }),
            "ITEM" => {
                if let Some(f) = v.last_mut() {
                    f.parts.push(Part { title: rest.into(), files: Vec::new(), objects: Vec::new(), present: 0, installed: false, selected: false });
                }
            }
            "FILE" => {
                if let Some(p) = v.last_mut().and_then(|f| f.parts.last_mut()) {
                    let (name, size) = rest.rsplit_once(' ').unwrap_or((rest, "0"));
                    p.files.push((name.into(), size.parse().unwrap_or(0)));
                }
            }
            "OBJECT" => {
                if let Some(p) = v.last_mut().and_then(|f| f.parts.last_mut()) {
                    let (k, s) = rest.split_once('|').unwrap_or((rest, ""));
                    p.objects.push((k.into(), s.into()));
                }
            }
            _ => {}
        }
    }
    refresh(&mut v);
    Ok(v)
}

/// What is on the boot drive now.
pub fn refresh(v: &mut [Feature]) {
    for p in v.iter_mut().flat_map(|f| f.parts.iter_mut()) {
        let sizes: Vec<Option<u32>> = p.files.iter().map(|(f, _)| file_size(&boot_path(f))).collect();
        p.present = sizes.iter().flatten().sum();
        p.installed = !sizes.is_empty() && sizes.iter().all(Option::is_some);
    }
}

pub fn read_file(path: &str) -> Option<Vec<u8>> {
    let (mut h, mut act) = (0u32, 0u32);
    let p = z(path);
    // OPEN_ACTION_OPEN_IF_EXISTS; read-only, deny none.
    if unsafe { os2::DosOpen(p.as_ptr(), &mut h, &mut act, 0, 0, 1, 0x40, core::ptr::null_mut()) } != 0 {
        return None;
    }
    let mut out = Vec::new();
    let mut buf = alloc::vec![0u8; 32768];
    loop {
        let mut n = 0u32;
        if unsafe { os2::DosRead(h, buf.as_mut_ptr(), buf.len() as u32, &mut n) } != 0 {
            unsafe { os2::DosClose(h) };
            return None;
        }
        if n == 0 {
            break;
        }
        out.extend_from_slice(&buf[..n as usize]);
    }
    unsafe { os2::DosClose(h) };
    Some(out)
}

/// Write `data` to `path`, making the directories on the way.
pub fn write_file(path: &str, data: &[u8]) -> u32 {
    make_dirs(path);
    let (mut h, mut act) = (0u32, 0u32);
    let p = z(path);
    // Replace or create; write-only, deny write.
    let rc = unsafe { os2::DosOpen(p.as_ptr(), &mut h, &mut act, data.len() as u32, 0, 0x12, 0x21, core::ptr::null_mut()) };
    if rc != 0 {
        return rc;
    }
    let mut done = 0usize;
    let mut rc = 0;
    while done < data.len() {
        let mut n = 0u32;
        let chunk = (data.len() - done).min(65536);
        rc = unsafe { os2::DosWrite(h, data[done..].as_ptr(), chunk as u32, &mut n) };
        if rc != 0 || n == 0 {
            if rc == 0 {
                // Disk full.
                rc = 112;
            }
            break;
        }
        done += n as usize;
    }
    unsafe { os2::DosClose(h) };
    rc
}

fn make_dirs(path: &str) {
    let mut at = 3;
    while let Some(i) = path[at..].find('\\') {
        let d = z(&path[..at + i]);
        unsafe { os2::DosCreateDir(d.as_ptr(), core::ptr::null_mut()) };
        at += i + 1;
    }
}

unsafe extern "C" {
    #[link_name = "PMWP.281"]
    fn WinCreateObject(class: *const u8, title: *const u8, setup: *const u8, location: *const u8, fl: u32) -> u32;
    #[link_name = "PMWP.252"]
    fn WinQueryObject(id: *const u8) -> u32;
    #[link_name = "PMWP.251"]
    fn WinDestroyObject(h: u32) -> u32;
}

fn with_drive(s: &str) -> String {
    s.replace("?:", &alloc::format!("{}:", boot_drive() as char))
}

fn object_id(setup: &str) -> Option<&str> {
    setup.split(';').find_map(|kv| kv.strip_prefix("OBJECTID="))
}

/// Make a part's objects (those not there yet).
fn make_objects(p: &Part) -> Vec<String> {
    let mut failed = Vec::new();
    for (key, setup) in &p.objects {
        if let Some(id) = object_id(setup) {
            if unsafe { WinQueryObject(z(id).as_ptr()) } != 0 {
                continue;
            }
        }
        let mut k = key.split(';');
        let (title, class, loc) = (k.next().unwrap_or(""), k.next().unwrap_or(""), k.next().unwrap_or(""));
        let setup = with_drive(setup);
        // CO_FAILIFEXISTS
        if unsafe { WinCreateObject(z(class).as_ptr(), z(title).as_ptr(), z(&setup).as_ptr(), z(loc).as_ptr(), 0) } == 0 {
            failed.push(String::from(title));
        }
    }
    failed
}

/// Destroy a part's objects, the last made first.
fn destroy_objects(p: &Part) {
    for (_, setup) in p.objects.iter().rev() {
        if let Some(id) = object_id(setup) {
            let h = unsafe { WinQueryObject(z(id).as_ptr()) };
            if h != 0 {
                unsafe { WinDestroyObject(h) };
            }
        }
    }
}

/// Install a part from `src`; `progress` is told each file. Returns the
/// problems (none: it is installed).
pub fn install(p: &Part, src: &mut Source, progress: &mut dyn FnMut(&str)) -> Vec<String> {
    let mut problems = Vec::new();
    for (f, _) in &p.files {
        progress(f);
        match src.read(f) {
            Some(data) => {
                let rc = write_file(&boot_path(f), &data);
                if rc != 0 {
                    problems.push(alloc::format!("{f} could not be written (error {rc})."));
                }
            }
            None => problems.push(alloc::format!("{f} is not on the install media.")),
        }
    }
    if problems.is_empty() {
        for t in make_objects(p) {
            problems.push(alloc::format!("The object {t} could not be made."));
        }
    }
    problems
}

/// Remove a part: its objects, then its files.
pub fn uninstall(p: &Part, progress: &mut dyn FnMut(&str)) -> Vec<String> {
    destroy_objects(p);
    let mut problems = Vec::new();
    for (f, _) in &p.files {
        progress(f);
        let path = boot_path(f);
        if file_size(&path).is_none() {
            continue;
        }
        let rc = unsafe { os2::DosDelete(z(&path).as_ptr()) };
        if rc != 0 {
            let why = if rc == 32 { " (it is in use: close it and try again)" } else { "" };
            problems.push(alloc::format!("{f} could not be deleted{why}."));
        }
    }
    problems
}

/// Free bytes on the boot drive (FSALLOCATE).
pub fn free_bytes() -> u64 {
    let mut fa = [0u8; 18];
    if unsafe { os2::DosQueryFSInfo((boot_drive() - b'@') as u32, 1, fa.as_mut_ptr(), 18) } != 0 {
        return 0;
    }
    let l = |o: usize| u32::from_le_bytes([fa[o], fa[o + 1], fa[o + 2], fa[o + 3]]) as u64;
    let bps = u16::from_le_bytes([fa[16], fa[17]]) as u64;
    l(4) * l(12) * bps
}
