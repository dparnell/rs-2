//! Host side of the update tests (run.py).
//!
//! ```text
//! updtool next A.ISO B.ISO TAG     B: A with (nearly) every file changed
//! updtool cmdline FILE WORDS       \RS2\CMDLINE of an ISO or a disk (whose root= stays)
//! updtool put DISK PATH TEXT       a file on the system volume
//! updtool get DISK PATH            and back
//! updtool kernels DISK             which kernels the boot partition has
//! updtool halfway DISK KERNEL.NEW  RS2\KERNEL under that name only
//! updtool compare DISK ISO [--files]  is what is installed what the ISO has, and
//!                                  (without --files) are the volumes in order?
//! ```
use livedisc::{Disc, Source, rules};
use std::fs::File;
use std::os::unix::fs::FileExt;
use std::rc::Rc;

#[derive(Clone)]
struct Dev {
    f: Rc<File>,
    at: u64,
    len: u64,
}

impl Source for Dev {
    fn read_at(&self, off: u64, b: &mut [u8]) -> bool {
        self.f.read_exact_at(b, self.at + off).is_ok()
    }
}

macro_rules! device {
    ($($fs:ident),*) => {$(
        impl $fs::BlockDevice for Dev {
            fn sector_size(&self) -> usize { 512 }
            fn sector_count(&self) -> u64 { self.len / 512 }
            fn read(&self, lba: u64, b: &mut [u8]) -> $fs::Result<()> {
                self.f.read_exact_at(b, self.at + lba * 512).map_err(|_| $fs::Error::Io)
            }
            fn write(&self, lba: u64, b: &[u8]) -> $fs::Result<()> {
                self.f.write_all_at(b, self.at + lba * 512).map_err(|_| $fs::Error::Io)
            }
        }
    )*};
}
device!(fat, hpfs, jfs);

enum Vol {
    Fat(fat::Volume<Dev>),
    Hpfs(hpfs::Volume<Dev>),
    Jfs(jfs::Volume<Dev>),
}

const NOW: fn() -> fat::Timestamp = || fat::Timestamp::new(2027, 1, 1, 12, 0, 0);

macro_rules! read {
    ($v:expr, $p:expr) => {{
        let e = $v.lookup($p).ok()?;
        let mut b = vec![0; e.size as usize];
        ($v.read(&e, 0, &mut b).ok()? == b.len()).then_some(b)
    }};
}
macro_rules! write {
    ($v:expr, $p:expr, $d:expr, $now:expr) => {{
        let _ = $v.delete($p);
        let mut e = $v.create_file($p, 0, $now).unwrap();
        $v.write(&mut e, 0, $d, $now).unwrap();
    }};
}

impl Vol {
    fn open(d: Dev) -> Vol {
        if let Ok(v) = fat::Volume::mount(d.clone()) {
            return Vol::Fat(v);
        }
        match hpfs::Volume::mount(d.clone()) {
            Ok(v) => Vol::Hpfs(v),
            Err(_) => Vol::Jfs(jfs::Volume::mount(d).expect("a FAT, HPFS or JFS volume")),
        }
    }
    fn get(&mut self, p: &str) -> Option<Vec<u8>> {
        match self {
            Vol::Fat(v) => read!(v, p),
            Vol::Hpfs(v) => read!(v, p),
            Vol::Jfs(v) => read!(v, p),
        }
    }
    fn put(mut self, p: &str, d: &[u8]) {
        match &mut self {
            Vol::Fat(v) => write!(v, p, d, NOW()),
            Vol::Hpfs(v) => write!(v, p, d, 1_800_000_000),
            Vol::Jfs(v) => write!(v, p, d, 1_800_000_000),
        }
        if let Vol::Jfs(v) = self {
            let _ = v.unmount().unwrap();
        }
    }
}

fn open(p: &str) -> Dev {
    let f = File::options().read(true).write(true).open(p).unwrap_or_else(|e| panic!("{p}: {e}"));
    let len = f.metadata().unwrap().len();
    Dev { f: Rc::new(f), at: 0, len }
}

fn part_of(d: &Dev, name: &str) -> Dev {
    let f = livedisc::root_files(d).expect("an ISO").into_iter().find(|f| f.name == name).unwrap();
    Dev { f: d.f.clone(), at: f.offset, len: f.len }
}

/// The boot partition and the system's (the same with the FAT32 layout).
fn parts(d: &Dev) -> (Dev, Dev) {
    let mut t = vec![0; 128 * 4];
    d.f.read_exact_at(&mut t, 1024).unwrap();
    let at = |o: usize| u64::from_le_bytes(t[o..o + 8].try_into().unwrap());
    let p = |i: usize| Dev { f: d.f.clone(), at: at(i * 128 + 32) * 512, len: (at(i * 128 + 40) + 1 - at(i * 128 + 32)) * 512 };
    (p(0), if at(128 + 32) != 0 { p(1) } else { p(0) })
}

fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let a: Vec<&str> = a.iter().map(|s| s.as_str()).collect();
    match a[..] {
        ["next", from, to, tag] => {
            std::fs::copy(from, to).unwrap();
            let iso = open(to);
            let disc = Disc::open(iso.clone()).expect("a live ISO");
            let mut v = fat::Volume::mount(part_of(&iso, "C.IMG")).unwrap();
            let mut n = 0;
            disc.walk::<fat::Error>(&mut |p, e| {
                let u = p.to_ascii_uppercase();
                // (Modules are signed.)
                if e.is_dir() || u.ends_with(".KMD") || u.ends_with(".INI") {
                    return Ok(true);
                }
                let mut e = v.lookup(p)?;
                if u == "RS2\\VERSION" {
                    let t = format!("rs2 {tag} 0123abcd built 2027-01-02\r\n");
                    v.set_size(&mut e, 0, NOW())?;
                    v.write(&mut e, 0, t.as_bytes(), NOW())?;
                    return Ok(true);
                }
                let more: &[u8] = if u == "CONFIG.SYS" { b"\r\nSET ADDED=BY-UPDATE\r\n" } else { b"\r\n:: next\r\n" };
                let at = e.size as u64;
                v.write(&mut e, at, more, NOW())?;
                n += 1;
                Ok(true)
            })
            .unwrap();
            // One of the disc's own files too.
            let t = part_of(&iso, "OMBRINE.TXT");
            t.f.write_all_at(b"#", t.at + t.len - 1).unwrap();
            println!("{n} files changed");
        }
        ["cmdline", file, words] => {
            let d = open(file);
            let boot = if livedisc::root_files(&d).is_some() { part_of(&d, "EFIBOOT.IMG") } else { parts(&d).0 };
            let old = Vol::open(boot.clone()).get("RS2\\CMDLINE").unwrap_or_default();
            let old = String::from_utf8(old).unwrap();
            let root = old.split_whitespace().find(|w| w.starts_with("root=")).unwrap_or("");
            Vol::open(boot).put("RS2\\CMDLINE", format!("{root} {words}\r\n").trim_start().as_bytes());
        }
        ["put", file, path, text] => Vol::open(parts(&open(file)).1).put(path, text.replace("\\n", "\r\n").as_bytes()),
        ["get", file, path] => match Vol::open(parts(&open(file)).1).get(path) {
            Some(d) => print!("{}", String::from_utf8_lossy(&d)),
            None => {
                eprintln!("no {path}");
                std::process::exit(1);
            }
        },
        ["kernels", file] => {
            let mut v = Vol::open(parts(&open(file)).0);
            for n in ["KERNEL", "KERNEL.NEW", "KERNEL.OLD"] {
                if let Some(d) = v.get(&format!("RS2\\{n}")) {
                    print!("{n} ({} bytes) ", d.len());
                }
            }
            println!();
        }
        // As an update leaves them when it is cut short: KERNEL is gone, one
        // of the others is there.
        ["halfway", file, name] => {
            let b = parts(&open(file)).0;
            let k = Vol::open(b.clone()).get("RS2\\KERNEL").unwrap();
            Vol::open(b.clone()).put(&format!("RS2\\{name}"), &k);
            fat::Volume::mount(b).unwrap().delete("RS2\\KERNEL").unwrap();
        }
        ["compare", file, iso] => std::process::exit(compare(file, iso, true)),
        ["compare", file, iso, "--files"] => std::process::exit(compare(file, iso, false)),
        _ => panic!("see main.rs"),
    }
}

fn compare(file: &str, iso: &str, volumes: bool) -> i32 {
    let (boot, sys) = parts(&open(file));
    let one = boot.at == sys.at;
    let disc = Disc::open(open(iso)).expect("a live ISO");
    let mut v = Vol::open(sys);
    let (mut n, mut bad) = (0, 0);
    let mut wrong = |s: String| {
        bad += 1;
        if bad <= 10 {
            println!("  {s}");
        }
    };
    let mut check = |v: &mut Vol, p: &str, want: &[u8]| {
        n += 1;
        match v.get(p) {
            Some(d) if d == want => {}
            Some(d) => wrong(format!("{p}: differs ({} bytes, not {})", d.len(), want.len())),
            None => wrong(format!("{p}: missing")),
        }
    };
    disc.walk::<fat::Error>(&mut |p, e| {
        if !e.is_dir() && !rules::kept(p) && !rules::live_only(p) && !rules::kept_dir(p.split('\\').next().unwrap()) {
            check(&mut v, p, &disc.get(p).unwrap());
        }
        Ok(true)
    })
    .unwrap();
    for (name, dest, ..) in rules::ON_DISC {
        let d = part_of(&open(iso), name);
        let mut b = vec![0; d.len as usize];
        assert!(d.read_at(0, &mut b));
        check(&mut v, dest, &b);
    }
    let mut b = Vol::open(boot.clone());
    check(&mut b, "RS2\\KERNEL", &disc.get("RS2\\BOOT\\KERNEL").unwrap());
    check(&mut b, "EFI\\BOOT\\BOOTX64.EFI", &disc.get("RS2\\BOOT\\BOOTX64.EFI").unwrap());
    let s = &disc.system;
    for e in s.read_dir(s.dir_of(&s.lookup("RS2\\BOOT\\MODULES").unwrap())).unwrap().iter().filter(|e| !e.is_dir()) {
        check(&mut b, &format!("RS2\\MODULES\\{}", e.name), &disc.get(&format!("RS2\\BOOT\\MODULES\\{}", e.name)).unwrap());
    }
    for p in ["RS2\\KERNEL.NEW", "RS2\\KERNEL.OLD", "EFI\\BOOT\\BOOTX64.NEW", "EFI\\BOOT\\BOOTX64.OLD"] {
        if b.get(p).is_some() {
            wrong(format!("{p}: left over"));
        }
    }
    for p in ["READY", "RS2LIVE.ISO", "CONFIG.BAK", "CHKDSK.EXE", "READY.TMP"] {
        if v.get(&format!("RS2\\UPDATE\\{p}")).is_some() {
            wrong(format!("\\RS2\\UPDATE\\{p}: left over"));
        }
    }
    // The volumes themselves.
    for d in if !volumes { vec![] } else if one { vec![boot] } else { vec![boot, parts(&open(file)).1] } {
        match Vol::open(d) {
            Vol::Fat(mut f) => {
                let mut c = fat::check::Checker::new(&mut f, false).unwrap();
                c.scan().unwrap();
                if !c.findings.is_empty() || c.totals.lost_chains != 0 {
                    wrong(format!("the FAT volume has {} errors, {} lost chains", c.findings.len(), c.totals.lost_chains));
                } else {
                    println!("  FAT: ok");
                }
            }
            Vol::Jfs(mut j) => {
                let r = j.check().unwrap();
                println!("  JFS: {}", if r.ok() { "ok" } else { "damaged" });
                for p in r.problems.iter().take(10) {
                    println!("    {p}");
                }
                if !r.ok() {
                    wrong("the JFS volume has errors".into());
                }
            }
            Vol::Hpfs(_) => println!("  HPFS: checked by CHKDSK only"),
        }
    }
    println!("{n} files compared, {bad} wrong");
    (bad != 0) as i32
}
