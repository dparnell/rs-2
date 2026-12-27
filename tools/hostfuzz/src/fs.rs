//! File systems on damaged volumes: mount, walk, read, change, check.

use std::sync::{Arc, OnceLock};
use std::time::Instant;

use crate::disk::Disk;
use crate::{Rng, about};

const NOW: u32 = 1_700_000_000;

struct Image {
    name: &'static str,
    data: Arc<Vec<u8>>,
    ss: usize,
    /// Uses the volume; `None`: only reads and walks it.
    go: fn(&Disk, Option<&mut Rng>),
    /// The sectors a walk of the sound volume reads.
    seen: Vec<u64>,
}

/// The name of file `i` in \\DIR; the `fat` crate takes 8.3 names only.
fn file(long: bool, i: usize) -> String {
    if long { format!("\\DIR\\a file with number {i:03}.txt") } else { format!("\\DIR\\FILE{i:04}.TXT") }
}

/// The directory in \\DIR.
fn deeper(long: bool) -> &'static str {
    if long { "\\DIR\\Deeper directory" } else { "\\DIR\\DEEPER" }
}

fn gunzip(gz: &[u8]) -> Vec<u8> {
    let mut p = 10;
    if gz[3] & 8 != 0 {
        p += gz[p..].iter().position(|&b| b == 0).unwrap() + 1;
    }
    let mut out = Vec::new();
    inflate::inflate::<()>(&gz[p..], &mut |d| {
        out.extend_from_slice(d);
        Ok(())
    })
    .unwrap();
    out
}

/// Fills a fresh volume: directories, enough names to split them, files in
/// pieces, extended attributes where there are some.
macro_rules! fill {
    ($v:expr, $long:expr, $now:expr, $ea:expr) => {{
        let v = $v;
        v.mkdir("\\DIR", $now).unwrap();
        v.mkdir(deeper($long), $now).unwrap();
        for i in 0..120 {
            let p = file($long, i);
            let mut e = v.create_file(&p, 0x20 as _, $now).unwrap();
            v.write(&mut e, 0, &vec![i as u8; 100 + i * 37], $now).unwrap();
        }
        let mut a = v.create_file("\\BIG.BIN", 0, $now).unwrap();
        let mut b = v.create_file("\\OTHER.BIN", 0, $now).unwrap();
        for i in 0..40u32 {
            v.write(&mut a, i as u64 * 5000, &[i as u8; 5000], $now).unwrap();
            v.write(&mut b, i as u64 * 3000, &[i as u8; 3000], $now).unwrap();
        }
        for i in (0..120).step_by(3) {
            v.delete(&file($long, i)).unwrap();
        }
        let _: fn(_, _) = $ea;
        ($ea)(v, &a);
    }};
}

/// Everything the kernel does with a volume that is not `Volume::mount`.
macro_rules! walk {
    ($v:expr, $r:expr, $root:expr, |$v2:ident, $d:ident| $dir:expr) => {{
        let mut queue = vec![$root];
        let mut files = Vec::new();
        let mut buf = vec![0u8; 20_000];
        let mut n = 0;
        while let Some($d) = queue.pop() {
            let $v2 = &mut *$v;
            let Ok(l) = $dir else { continue };
            for e in l {
                n += 1;
                if n > 1500 {
                    break;
                }
                let _ = $v.read_eas(&e);
                if e.is_dir() {
                    if queue.len() < 40 {
                        queue.push(e);
                    }
                } else {
                    let _ = $v.read(&e, 0, &mut buf);
                    let _ = $v.read(&e, (e.size as u64).saturating_sub(700), &mut buf[..1000]);
                    if let Some(r) = $r.as_deref_mut() {
                        let _ = $v.read(&e, r.odd(), &mut buf[..600]);
                    }
                    files.push(e);
                }
            }
        }
        for p in ["\\DIR\\a file with number 007.txt", "\\DIR\\FILE0007.TXT", "\\big.bin", "\\DIR\\Deeper directory\\x", "\\nothing", "\\DIR"] {
            let _ = $v.lookup(p);
        }
        files
    }};
}

/// Random changes. `Ok` or not does not matter.
macro_rules! change {
    ($v:expr, $r:expr, $files:expr, $long:expr, $now:expr, $size:ty, |$w:ident, $e:ident, $f:ident| $ea:expr) => {{
        let r: &mut Rng = $r;
        let mut files = $files;
        let name = |r: &mut Rng| -> String {
            match r.below(6) {
                0 => "\\DIR".into(),
                1 => "\\BIG.BIN".into(),
                2 => deeper($long).into(),
                3 => format!("\\new{}", r.below(20)),
                4 if $long => format!("\\DIR\\Deeper directory\\some new file with a long name {}", r.below(40)),
                4 => format!("\\DIR\\DEEPER\\N{}", r.below(40)),
                _ => file($long, r.below(120)),
            }
        };
        for _ in 0..60 {
            let p = name(r);
            match r.below(12) {
                0 | 1 => drop($v.create_file(&p, 0x20 as _, $now)),
                2 => drop($v.mkdir(&p, $now)),
                3 => drop($v.delete(&p)),
                4 => drop($v.rmdir(&p)),
                5 => drop($v.rename(&p, &name(r))),
                6..=8 if !files.is_empty() => {
                    let i = r.below(files.len());
                    let off = if r.one_in(4) { r.odd() % (80 << 20) } else { r.below(300_000) as u64 };
                    let data = vec![7u8; [1, 511, 4096, 9000, 70_000][r.below(5)]];
                    let _ = $v.write(&mut files[i], off, &data, $now);
                }
                9 if !files.is_empty() => {
                    let i = r.below(files.len());
                    let n = if r.one_in(4) { r.odd() } else { r.below(400_000) as u64 };
                    let _ = $v.set_size(&mut files[i], n as $size, $now);
                }
                10 if !files.is_empty() => {
                    let i = r.below(files.len());
                    let ($w, $e, $f) = (&mut *$v, files[i].clone(), vec![b'x'; [1, 100, 3000, 60_000][r.below(4)]]);
                    let _ = $ea;
                }
                _ => {
                    if let Ok(mut e) = $v.lookup(&p) {
                        let mut b = [0u8; 700];
                        let _ = $v.read(&e, 0, &mut b);
                        let _ = $v.write(&mut e, 0, &b, $now);
                        let _ = $v.update_entry(&e);
                    }
                }
            }
        }
        let _ = $v.set_label("NEW");
        files
    }};
}

fn use_fat(d: &Disk, mut r: Option<&mut Rng>) {
    let now = fat::Timestamp { date: 0x5000, time: 0 };
    let Ok(mut v) = fat::Volume::mount(Ref(d)) else { return };
    v.track_dirty();
    let _ = (v.is_dirty(), v.info());
    let files = walk!(&mut v, r, v.root_entry(), |w, e| w.read_dir(w.dir_of(&e)));
    files.iter().for_each(|f| drop(v.disk_runs(f)));
    let Some(r) = r else { return };
    if r.one_in(3) {
        if let Ok(mut c) = fat::check::Checker::new(&mut v, r.one_in(2)) {
            let _ = c.scan();
            let _ = c.recover(true, now);
        }
    }
    change!(&mut v, r, files, false, now, u32, |v, e, f| v.write_eas(&e, &[fat::ea::Ea { flags: 0, name: b"FUZZ".to_vec(), value: f }], now));
    let _ = v.info();
    let _ = v.mark_clean();
}

fn use_hpfs(d: &Disk, mut r: Option<&mut Rng>) {
    let Ok(mut v) = hpfs::Volume::mount(Ref(d)) else { return };
    v.track_dirty();
    let _ = v.is_dirty();
    let Ok(root) = v.root_entry() else { return };
    let files = walk!(&mut v, r, root, |w, e| w.read_dir(&e));
    files.iter().for_each(|f| drop((v.disk_runs(f), v.allocated(f))));
    let Some(r) = r else { return };
    if r.one_in(3) {
        let _ = v.check(r.one_in(2));
    }
    change!(&mut v, r, files, true, NOW, u32, |v, e, f| v.write_eas(&e, &[hpfs::Ea { flags: 0, name: b"FUZZ".to_vec(), value: f }]));
    let _ = v.info();
    let _ = v.mark_clean();
}

fn use_jfs(d: &Disk, mut r: Option<&mut Rng>) {
    let Ok(mut v) = jfs::Volume::mount(Ref(d)) else { return };
    let Ok(root) = v.root_entry() else { return };
    let files = walk!(&mut v, r, root, |w, e| w.read_dir(&e));
    files.iter().for_each(|f| drop((v.disk_runs(f), v.allocated(f))));
    let Some(r) = r else { return };
    if r.one_in(3) {
        let _ = v.check();
        if r.one_in(2) {
            let _ = v.repair(NOW);
        }
    }
    change!(&mut v, r, files, true, NOW, u64, |v, e, f| v.write_eas(&e, &[jfs::Ea { flags: 0, name: b"FUZZ".to_vec(), value: f }]));
    let _ = v.info();
    let _ = v.flush();
    let _ = v.mark_clean();
}

fn use_exfat(d: &Disk, r: Option<&mut Rng>) {
    /// exFAT has no extended attributes.
    trait NoEas {
        fn read_eas(&mut self, _: &exfat::Entry) {}
    }
    impl<D: exfat::BlockDevice> NoEas for exfat::Volume<D> {}
    let mut r = r;
    let Ok(mut v) = exfat::Volume::mount(Ref(d)) else { return };
    let _ = v.was_dirty();
    let Ok(root) = v.root_entry() else { return };
    let files = walk!(&mut v, r, root, |w, e| w.read_dir(&e));
    files.iter().for_each(|f| { let _ = v.allocated(f); });
    let Some(r) = r else { return };
    if r.one_in(3) {
        let _ = if r.one_in(2) { v.check() } else { v.repair() };
    }
    change!(&mut v, r, files, true, NOW, u64, |_v, _e, _f| ());
    let _ = v.info();
    let _ = v.flush();
    let _ = v.mark_clean();
}

fn use_ntfs(d: &Disk, mut r: Option<&mut Rng>) {
    /// The same calls as the others' (NTFS stamps files by itself).
    struct V<'a>(ntfs::Volume<Ref<'a>>);
    impl V<'_> {
        fn read_dir(&mut self, e: &ntfs::Entry) -> ntfs::Result<Vec<ntfs::Entry>> {
            self.0.read_dir(e)
        }
        fn read_eas(&mut self, e: &ntfs::Entry) -> ntfs::Result<Vec<ntfs::Ea>> {
            self.0.read_eas(e)
        }
        fn read(&mut self, e: &ntfs::Entry, o: u64, b: &mut [u8]) -> ntfs::Result<usize> {
            self.0.read(e, o, b)
        }
        fn lookup(&mut self, p: &str) -> ntfs::Result<ntfs::Entry> {
            self.0.lookup(p)
        }
        fn create_file(&mut self, p: &str, a: u32, n: u64) -> ntfs::Result<ntfs::Entry> {
            self.0.create_file(p, a, n)
        }
        fn mkdir(&mut self, p: &str, n: u64) -> ntfs::Result<ntfs::Entry> {
            self.0.mkdir(p, n)
        }
        fn delete(&mut self, p: &str) -> ntfs::Result<()> {
            self.0.delete(p)
        }
        fn rmdir(&mut self, p: &str) -> ntfs::Result<()> {
            self.0.rmdir(p)
        }
        fn rename(&mut self, a: &str, b: &str) -> ntfs::Result<()> {
            self.0.rename(a, b)
        }
        fn write(&mut self, e: &mut ntfs::Entry, o: u64, b: &[u8], _: u64) -> ntfs::Result<usize> {
            self.0.write(e, o, b)
        }
        fn set_size(&mut self, e: &mut ntfs::Entry, n: u64, _: u64) -> ntfs::Result<()> {
            self.0.set_size(e, n)
        }
        fn update_entry(&mut self, e: &ntfs::Entry) -> ntfs::Result<()> {
            self.0.update_entry(e, 1)
        }
        fn set_label(&mut self, l: &str) -> ntfs::Result<()> {
            self.0.set_label(l)
        }
    }
    let Ok(v) = ntfs::Volume::mount(Ref(d)) else { return };
    let mut v = V(v);
    let _ = v.0.info();
    let Ok(root) = v.0.root_entry() else { return };
    let files = walk!(&mut v, r, root, |w, e| w.read_dir(&e));
    let Some(r) = r else { return };
    if v.0.enable_write().is_err() {
        return;
    }
    let now = 0x01da_0000_0000_0000u64;
    let mut files = files;
    // Files of the volume the changes below find by name.
    files.truncate(40);
    change!(&mut v, r, files, true, now, u64, |v, e, f| v.0.write_eas(&e, &[ntfs::Ea { flags: 0, name: "FUZZ".into(), value: f }]));
    let _ = v.0.info();
    let _ = v.0.mark_clean();
}

fn use_ext4(d: &Disk, mut r: Option<&mut Rng>) {
    let Ok(mut v) = ext4::Volume::mount(Ref(d)) else { return };
    let _ = v.info();
    let Ok(root) = v.root_entry() else { return };
    walk!(&mut v, r, root, |w, e| w.read_dir(&e));
}

fn use_udf(d: &Disk, _: Option<&mut Rng>) {
    let Ok(v) = udf::Volume::mount(Ref(d)) else { return };
    let mut buf = vec![0u8; 9000];
    let mut queue = vec![String::new()];
    let mut n = 0;
    while let Some(p) = queue.pop() {
        let Ok(e) = v.lookup(if p.is_empty() { "\\" } else { &p }) else { continue };
        let Ok(l) = v.read_dir(&e) else { continue };
        for e in l {
            n += 1;
            if n > 500 {
                return;
            }
            if e.dir {
                queue.push(format!("{p}\\{}", e.name));
            } else {
                let _ = v.read(&e, 0, &mut buf);
                let _ = v.read(&e, e.size.saturating_sub(100), &mut buf);
            }
        }
    }
}

/// A borrowed disk is a device, too.
struct Ref<'a>(&'a Disk);

macro_rules! by_ref {
    ($($c:ident)*) => {$(
        impl $c::BlockDevice for Ref<'_> {
            fn sector_size(&self) -> usize {
                self.0.ss()
            }
            fn sector_count(&self) -> u64 {
                self.0.sectors()
            }
            fn read(&self, lba: u64, buf: &mut [u8]) -> $c::Result<()> {
                $c::BlockDevice::read(self.0, lba, buf)
            }
            fn write(&self, lba: u64, buf: &[u8]) -> $c::Result<()> {
                $c::BlockDevice::write(self.0, lba, buf)
            }
        }
    )*};
}
by_ref!(fat hpfs jfs ntfs exfat);

impl ext4::BlockDevice for Ref<'_> {
    fn sector_size(&self) -> usize {
        self.0.ss()
    }
    fn sector_count(&self) -> u64 {
        self.0.sectors()
    }
    fn read(&self, lba: u64, buf: &mut [u8]) -> ext4::Result<()> {
        ext4::BlockDevice::read(self.0, lba, buf)
    }
}

impl udf::BlockDevice for Ref<'_> {
    fn sector_count(&self) -> u64 {
        self.0.sectors()
    }
    fn read(&self, lba: u64, buf: &mut [u8]) -> udf::Result<()> {
        udf::BlockDevice::read(self.0, lba, buf)
    }
}

/// The disk's contents after `make` on `mb` megabytes of zeroes.
fn made(mb: usize, make: fn(&Disk)) -> Vec<u8> {
    let d = Disk::new(Arc::new(vec![0; mb << 20]), 512);
    make(&d);
    let mut all = vec![0; mb << 20];
    assert!(d.get(0, &mut all));
    all
}

fn make_fat(d: &Disk, t: fat::FatType) {
    let now = fat::Timestamp { date: 0x5000, time: 0 };
    fat::format(d, &fat::FormatParams { label: "FUZZ", serial: 1, fat_type: Some(t), hidden_sectors: 0 }).unwrap();
    let mut v = fat::Volume::mount(Ref(d)).unwrap();
    fill!(&mut v, false, now, |v: &mut fat::Volume<Ref>, e: &fat::Entry| {
        v.write_eas(e, &[fat::ea::Ea { flags: 0, name: b"A".to_vec(), value: vec![3; 900] }], fat::Timestamp { date: 0x5000, time: 0 }).unwrap()
    });
    v.mark_clean().unwrap();
}

fn images() -> &'static [Image] {
    static I: OnceLock<Vec<Image>> = OnceLock::new();
    I.get_or_init(|| {
        let mut v: Vec<(&'static str, Vec<u8>, usize, fn(&Disk, Option<&mut Rng>))> = vec![
            ("fat12", made(4, |d| make_fat(d, fat::FatType::Fat12)), 512, use_fat),
            ("fat16", made(20, |d| make_fat(d, fat::FatType::Fat16)), 512, use_fat),
            ("fat32", made(40, |d| make_fat(d, fat::FatType::Fat32)), 512, use_fat),
            ("hpfs", made(12, |d| {
                hpfs::format(d, &hpfs::FormatParams { label: "FUZZ", serial: 1, hidden_sectors: 0, code_page: 850, now: NOW }).unwrap();
                let mut v = hpfs::Volume::mount(Ref(d)).unwrap();
                fill!(&mut v, true, NOW, |v: &mut hpfs::Volume<Ref>, e: &hpfs::Entry| {
                    v.write_eas(e, &[hpfs::Ea { flags: 0, name: b"A".to_vec(), value: vec![3; 900] }]).unwrap()
                });
                v.mark_clean().unwrap();
            }), 512, use_hpfs),
            ("jfs", made(32, |d| {
                jfs::format(d, &jfs::FormatParams { label: "FUZZ", serial: 1, now: NOW, ..Default::default() }).unwrap();
                let mut v = jfs::Volume::mount(Ref(d)).unwrap();
                fill!(&mut v, true, NOW, |v: &mut jfs::Volume<Ref>, e: &jfs::Entry| {
                    v.write_eas(e, &[jfs::Ea { flags: 0, name: b"A".to_vec(), value: vec![3; 900] }]).unwrap()
                });
                v.mark_clean().unwrap();
            }), 512, use_jfs),
            ("exfat", made(16, |d| {
                exfat::format(d, &exfat::FormatParams { label: "FUZZ".into(), serial: 1, ..Default::default() }).unwrap();
                let mut v = exfat::Volume::mount(Ref(d)).unwrap();
                fill!(&mut v, true, NOW, |_: &mut exfat::Volume<Ref>, _: &exfat::Entry| ());
                v.flush().unwrap();
                v.mark_clean().unwrap();
            }), 512, use_exfat),
        ];
        let c = concat!(env!("CARGO_MANIFEST_DIR"), "/../../crates/");
        let gz: [(&'static str, &str, usize, fn(&Disk, Option<&mut Rng>)); 10] = [
            ("exfat linux", "exfat/testdata/linux.img.gz", 512, use_exfat),
            ("ntfs linux", "ntfs/testdata/linux.img.gz", 512, use_ntfs),
            ("ext2", "ext4/tests/images/e2.img.gz", 512, use_ext4),
            ("ext3", "ext4/tests/images/e3.img.gz", 512, use_ext4),
            ("ext4", "ext4/tests/images/e4.img.gz", 512, use_ext4),
            ("ext4 crashed", "ext4/tests/images/e4c.img.gz", 512, use_ext4),
            ("ext4 inline", "ext4/tests/images/e4i.img.gz", 512, use_ext4),
            ("ext4 meta_bg", "ext4/tests/images/e4m.img.gz", 512, use_ext4),
            ("udf 1.02", "udf/tests/images/udf1.02.img.gz", 2048, use_udf),
            ("udf 1.50", "udf/tests/images/udf1.50.img.gz", 2048, use_udf),
        ];
        for (n, f, ss, go) in gz {
            v.push((n, gunzip(&std::fs::read(format!("{c}{f}")).unwrap()), ss, go));
        }
        v.into_iter()
            .map(|(name, mut data, ss, go)| {
                data.truncate(data.len() / ss * ss);
                let data = Arc::new(data);
                let d = Disk::recording(data.clone(), ss);
                go(&d, None);
                let seen = d.seen();
                assert!(seen.len() > 10, "{name}: only {} sectors read", seen.len());
                Image { name, data, ss, go, seen }
            })
            .collect()
    })
}

/// Makes the images, before any case is timed or its memory counted.
pub fn prepare() {
    images();
}

pub fn case(seed: u64, filter: &str) {
    let all: Vec<&Image> = images().iter().filter(|i| i.name.contains(filter)).collect();
    let mut r = Rng::new(seed);
    let i = all[r.below(all.len())];
    about(i.name);
    let d = Disk::new(i.data.clone(), i.ss);
    d.damage(&mut r, &i.seen);
    (i.go)(&d, Some(&mut r));
}

// ---- Time ----

macro_rules! timed {
    ($name:expr, $v:expr, $now:expr, $long:expr) => { timed!($name, $v, $now, $long, |v, e, o, b| v.write(e, o, b, $now)) };
    ($name:expr, $v:expr, $now:expr, $long:expr, |$w:ident, $e:ident, $o:ident, $b:ident| $write:expr) => {{
        let v = $v;
        let name = |i: u32| if $long { format!("D\\a long file name {i:04}.text") } else { format!("D\\FILE{i:04}.TXT") };
        let us = |t: Instant, n: u32| t.elapsed().as_secs_f64() * 1e6 / n as f64;
        v.mkdir("D", $now).unwrap();
        let mut out = Vec::new();
        for part in 0..5u32 {
            let t = Instant::now();
            for i in part * 500..part * 500 + 500 {
                v.create_file(&name(i), 0, $now).unwrap();
            }
            if part == 0 || part == 4 {
                out.push(us(t, 500));
            }
        }
        let t = Instant::now();
        (0..2500).for_each(|i| { let _ = v.lookup(&name(i * 7 % 2500)).unwrap(); });
        out.push(us(t, 2500));
        let t = Instant::now();
        (3000..3500).for_each(|i| assert!(v.lookup(&name(i)).is_err()));
        out.push(us(t, 500));
        let mut e = v.lookup(&name(0)).unwrap();
        let b = vec![7u8; 65536];
        let t = Instant::now();
        (0..64u64).for_each(|i| { let _ = { let ($w, $e, $o, $b) = (&mut *v, &mut e, i * 65536, &b[..]); $write.unwrap() }; });
        out.push(us(t, 64));
        let mut e = v.lookup(&name(1)).unwrap();
        let t = Instant::now();
        (0..4000u64).for_each(|i| { let _ = { let ($w, $e, $o, $b) = (&mut *v, &mut e, i * 100, &b[..100]); $write.unwrap() }; });
        out.push(us(t, 4000));
        let mut b = vec![0u8; 65536];
        let t = Instant::now();
        (0..64u64).for_each(|i| { let _ = v.read(&e, i * 4096, &mut b).unwrap(); });
        out.push(us(t, 64));
        let t = Instant::now();
        (0..500).for_each(|i| v.rename(&name(i), &name(i + 5000)).unwrap());
        out.push(us(t, 500));
        let t = Instant::now();
        (500..2500).for_each(|i| v.delete(&name(i)).unwrap());
        out.push(us(t, 2000));
        println!("{:6}{}", $name, out.iter().map(|x| format!("{x:9.2}")).collect::<String>());
    }};
}

/// How long operations take (microseconds, the disk being memory): what
/// grows with the size of a directory or file shows.
pub fn time() {
    println!("      create 1..500 2001.. lookup   missing  wr 64KB  append   rd 64KB  rename   delete");
    let disk = |mb: usize| Disk::plenty(Arc::new(vec![0; mb << 20]));
    let now = fat::Timestamp { date: 0x5000, time: 0 };
    for (n, mb, t) in [("fat16", 64, fat::FatType::Fat16), ("fat32", 64, fat::FatType::Fat32), ("32/4K", 600, fat::FatType::Fat32)] {
        let d = disk(mb);
        fat::format(&d, &fat::FormatParams { label: "T", serial: 1, fat_type: Some(t), hidden_sectors: 0 }).unwrap();
        timed!(n, &mut fat::Volume::mount(Ref(&d)).unwrap(), now, false);
    }
    let d = disk(64);
    hpfs::format(&d, &hpfs::FormatParams { label: "T", serial: 1, hidden_sectors: 0, code_page: 850, now: NOW }).unwrap();
    timed!("hpfs", &mut hpfs::Volume::mount(Ref(&d)).unwrap(), NOW, true);
    let d = disk(64);
    jfs::format(&d, &jfs::FormatParams { label: "T", serial: 1, now: NOW, ..Default::default() }).unwrap();
    timed!("jfs", &mut jfs::Volume::mount(Ref(&d)).unwrap(), NOW, true);
    let d = disk(64);
    exfat::format(&d, &exfat::FormatParams { label: "T".into(), serial: 1, ..Default::default() }).unwrap();
    timed!("exfat", &mut exfat::Volume::mount(Ref(&d)).unwrap(), NOW, true);
    let n = images().iter().find(|i| i.name == "ntfs linux").unwrap();
    let d = Disk::plenty(n.data.clone());
    let mut v = ntfs::Volume::mount(Ref(&d)).unwrap();
    v.enable_write().unwrap();
    timed!("ntfs", &mut v, 1 << 56, true, |v, e, o, b| v.write(e, o, b));
    // One long file: what a write costs far from its start, over what is
    // there, and to delete it.
    println!("\nlong file, per 64 KB: 1st MB  97th MB  over it   delete");
    for (n, mb, t) in [("fat16", 500, fat::FatType::Fat16), ("fat32", 600, fat::FatType::Fat32)] {
        let d = disk(mb);
        fat::format(&d, &fat::FormatParams { label: "T", serial: 1, fat_type: Some(t), hidden_sectors: 0 }).unwrap();
        let mut v = fat::Volume::mount(Ref(&d)).unwrap();
        let mut e = v.create_file("LONG", 0, now).unwrap();
        let b = vec![7u8; 65536];
        let mut out = Vec::new();
        for from in [0, 16, 1536, 1536] {
            if from == 16 {
                (16..1536u64).for_each(|i| assert_eq!(v.write(&mut e, i * 65536, &b, now), Ok(65536)));
                continue;
            }
            let t = Instant::now();
            (from..from + 16u64).for_each(|i| assert_eq!(v.write(&mut e, i * 65536, &b, now), Ok(65536)));
            out.push(t.elapsed().as_secs_f64() * 1e6 / 16.0);
        }
        let t = Instant::now();
        v.delete("LONG").unwrap();
        out.push(t.elapsed().as_secs_f64() * 1e6 / 1552.0);
        println!("{n:18}{}", out.iter().map(|x| format!("{x:9.2}")).collect::<String>());
    }
}
