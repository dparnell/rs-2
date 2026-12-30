extern crate std;
use alloc::rc::Rc;
use alloc::vec::Vec;
use core::cell::RefCell;

use crate::disk;
use crate::elf::*;
use crate::errno::*;
use crate::fs::*;
use crate::log;
use crate::tar::Unpacker;

#[derive(Clone)]
struct Pg(Rc<RefCell<[u8; 4096]>>);

impl Page for Pg {
    fn zeroed() -> Option<Self> {
        Some(Pg(Rc::new(RefCell::new([0; 4096]))))
    }
    fn copy(&self) -> Option<Self> {
        Some(Pg(Rc::new(RefCell::new(*self.0.borrow()))))
    }
    fn read(&self, off: usize, out: &mut [u8]) {
        out.copy_from_slice(&self.0.borrow()[off..off + out.len()]);
    }
    fn users(&self) -> u32 {
        Rc::strong_count(&self.0) as u32
    }
    fn write(&self, off: usize, data: &[u8]) {
        self.0.borrow_mut()[off..off + data.len()].copy_from_slice(data);
    }
}

type F = Fs<Pg>;
const W: Who = Who { uid: 5, gid: 6, now: 7 };

fn file(f: &mut F, name: &[u8], data: &[u8]) -> Ino {
    let i = f.create(ROOT, name, mode::REG | 0o644, 0, W).unwrap();
    f.write(i, 0, data, 1).unwrap();
    i
}

fn all(f: &mut F, i: Ino) -> Vec<u8> {
    let mut v = alloc::vec![0; f.stat(i).unwrap().size as usize];
    assert_eq!(f.read(i, 0, &mut v), Ok(v.len()));
    v
}

#[test]
fn sparse_and_truncate() {
    let mut f = F::new();
    let i = file(&mut f, b"a", b"hello");
    f.write(i, 10_000, b"end", 1).unwrap();
    let v = all(&mut f, i);
    assert_eq!((v.len(), &v[..5], v[5000], &v[10_000..]), (10_003, &b"hello"[..], 0, &b"end"[..]));
    assert_eq!(f.stat(i).unwrap().blocks, 16);
    assert_eq!((f.seek(i, 0, true), f.seek(i, 5, false), f.seek(i, 4096, false)), (Ok(4096), Ok(5), Ok(8192)));
    // Cut in a page and grown again: zeros.
    f.truncate(i, 2, 1).unwrap();
    f.truncate(i, 8, 1).unwrap();
    assert_eq!(all(&mut f, i), b"he\0\0\0\0\0\0");
    assert_eq!(f.usage().0, 1);
    f.punch(i, 0, 1, 1).unwrap();
    assert_eq!(all(&mut f, i)[..3], *b"\0e\0");
    assert_eq!(f.write(i, SIZE_MAX, b"x", 1), Err(EFBIG));
}

#[test]
fn snapshots_do_not_see_each_other() {
    let mut a = F::new();
    let i = file(&mut a, b"a", b"one");
    let mut b = a.snapshot();
    b.write(i, 0, b"two", 1).unwrap();
    assert_eq!((all(&mut a, i), all(&mut b, i)), (b"one".to_vec(), b"two".to_vec()));
    a.write(i, 0, b"six", 1).unwrap();
    assert_eq!((all(&mut a, i), all(&mut b, i)), (b"six".to_vec(), b"two".to_vec()));
    // A shared mapping is the page write() changes.
    let p = b.map(i, 0, true).unwrap().unwrap();
    b.write(i, 1, b"HI", 1).unwrap();
    let mut o = [0; 3];
    p.read(0, &mut o);
    assert_eq!(&o, b"tHI");
    assert!(b.map(i, 1, true).is_err());
}

#[test]
fn unlinked_files_live_while_held() {
    let mut f = F::new();
    let i = file(&mut f, b"a", b"x");
    f.hold(i);
    f.unlink(ROOT, b"a", 1).unwrap();
    assert_eq!(all(&mut f, i), b"x");
    f.release(i);
    assert_eq!(f.stat(i), Err(ENOENT));
    assert_eq!(f.usage(), (0, 1));
}

#[test]
fn rename_rules() {
    let mut f = F::new();
    let a = f.mkdir(ROOT, b"a", 0o755, W).unwrap();
    let b = f.mkdir(a, b"b", 0o755, W).unwrap();
    assert_eq!(f.rename(ROOT, b"a", b, b"c", false, 1), Err(EINVAL));
    let x = file(&mut f, b"x", b"1");
    let y = file(&mut f, b"y", b"2");
    assert_eq!(f.rename(ROOT, b"x", ROOT, b"y", true, 1), Err(EEXIST));
    f.rename(ROOT, b"x", ROOT, b"y", false, 1).unwrap();
    assert_eq!((f.lookup(ROOT, b"y"), f.stat(y)), (Ok(x), Err(ENOENT)));
    assert_eq!(f.rename(ROOT, b"y", ROOT, b"a", false, 1), Err(EISDIR));
    f.rename(a, b"b", ROOT, b"b", false, 1).unwrap();
    assert_eq!((f.lookup(b, b".."), f.stat(a).unwrap().nlink, f.stat(ROOT).unwrap().nlink), (Ok(ROOT), 2, 4));
    assert_eq!(f.dir_path(b), b"/b");
    assert_eq!(f.rmdir(ROOT, b"y", 1), Err(ENOTDIR));
}

/// A tar entry.
fn ent(name: &str, kind: u8, link: &str, data: &[u8]) -> Vec<u8> {
    let mut b = alloc::vec![0u8; 512];
    b[..name.len()].copy_from_slice(name.as_bytes());
    b[100..107].copy_from_slice(b"0000755");
    b[108..115].copy_from_slice(b"0000001");
    b[116..123].copy_from_slice(b"0000002");
    b[124..135].copy_from_slice(std::format!("{:011o}", data.len()).as_bytes());
    b[136..147].copy_from_slice(b"00000000001");
    b[156] = kind;
    b[157..157 + link.len()].copy_from_slice(link.as_bytes());
    b[257..263].copy_from_slice(b"ustar\0");
    b[148..156].fill(b' ');
    let s: u32 = b.iter().map(|&x| x as u32).sum();
    b[148..155].copy_from_slice(std::format!("{s:06o}\0").as_bytes());
    b.extend_from_slice(data);
    b.resize(b.len().next_multiple_of(512), 0);
    b
}

fn unpack(f: &mut F, parts: &[Vec<u8>], step: usize) -> Result<(), Errno> {
    let mut t = parts.concat();
    t.extend_from_slice(&[0; 1024]);
    let mut u = Unpacker::new();
    for c in t.chunks(step) {
        u.feed(f, c)?;
    }
    assert!(u.complete());
    Ok(())
}

#[test]
fn layers() {
    for step in [1, 100, 512, 100_000] {
        let mut f = F::new();
        let long = std::format!("{}/file", "d".repeat(150));
        let pax = std::format!("{} path={long}\n", long.len() + 10);
        let l1 = [
            ent("usr/", b'5', "", b""),
            ent("usr/bin/tool", b'0', "", &[9; 5000]),
            ent("bin", b'2', "usr/bin", b""),
            ent("bin/more", b'0', "", b"m"),
            ent("hard", b'1', "usr/bin/tool", b""),
            ent("p", b'x', "", pax.as_bytes()),
            ent("short", b'0', "", b"L"),
        ];
        assert_eq!(pax.len(), long.len() + 10);
        unpack(&mut f, &l1, step).unwrap();
        let t = f.find(b"/usr/bin/tool").unwrap();
        assert_eq!((all(&mut f, t), f.find(b"hard"), f.stat(t).unwrap().nlink, f.stat(t).unwrap().uid), (alloc::vec![9; 5000], Ok(t), 2, 1));
        assert!(f.find(b"usr/bin/more").is_ok());
        let i = f.find(long.as_bytes()).unwrap();
        assert_eq!(all(&mut f, i), b"L");
        // The next layer.
        let mut g = f.snapshot();
        unpack(&mut g, &[ent("usr/bin/.wh.tool", b'0', "", b""), ent("hard", b'0', "", b"new")], step).unwrap();
        let i = g.find(b"hard").unwrap();
        assert_eq!((g.find(b"usr/bin/tool"), all(&mut g, i)), (Err(ENOENT), b"new".to_vec()));
        unpack(&mut g, &[ent("usr/.wh..wh..opq", b'0', "", b"")], step).unwrap();
        assert_eq!(g.find(b"usr/bin"), Err(ENOENT));
        assert!(f.find(b"usr/bin/tool").is_ok());
    }
}

#[test]
fn layers_stay_inside() {
    let mut f = F::new();
    assert_eq!(unpack(&mut f, &[ent("../x", b'0', "", b"")], 512), Err(EINVAL));
    assert_eq!(unpack(&mut f, &[ent("up", b'2', "../../..", b""), ent("up/x", b'0', "", b"1")], 512), Ok(()));
    assert!(f.find(b"x").is_ok());
    assert_eq!(unpack(&mut f, &[ent("l", b'2', "l", b""), ent("l/x", b'0', "", b"1")], 512), Err(ELOOP));
    let mut bad = ent("x", b'0', "", b"");
    bad[0] = b'y';
    assert_eq!(unpack(&mut f, &[bad], 512), Err(EINVAL));
}

#[test]
fn elf() {
    assert_eq!(shebang(b"#! /bin/sh -e x \nrest"), Some((&b"/bin/sh"[..], Some(&b"-e x"[..]))));
    assert_eq!((shebang(b"#!/a\n"), shebang(b"#!\n"), shebang(b"x")), (Some((&b"/a"[..], None)), None, None));
    assert_eq!(Elf::table(b"\x7fELF"), Err(ENOEXEC));
    // Any bytes are an answer, not a panic.
    let mut s = 1u32;
    for _ in 0..20_000 {
        let mut h = [0u8; 64 + 56 * 3];
        for b in &mut h {
            s = s.wrapping_mul(1664525).wrapping_add(1013904223);
            *b = if s >> 28 < 9 { 0 } else { (s >> 20) as u8 };
        }
        h[..6].copy_from_slice(b"\x7fELF\x02\x01");
        h[16..20].copy_from_slice(&[3, 0, 62, 0]);
        h[54..58].copy_from_slice(&[56, 0, 3, 0]);
        for p in 0..3 {
            h[64 + p * 56..68 + p * 56].copy_from_slice(&[1, 0, 0, 0]);
        }
        if let Ok(e) = Elf::parse(&h[..64], &h[64..]) {
            e.span();
        }
    }
}

/// The real images, where they are (docs/LINUX.md, "Testing").
#[test]
fn real_image() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../work/linux/alpine");
    let Ok(t) = std::fs::read(dir.join("layer0.tar")) else { return };
    let mut f = F::new();
    let mut u = Unpacker::new();
    for c in t.chunks(65536) {
        u.feed(&mut f, c).unwrap();
    }
    let i = f.find(b"bin/busybox").unwrap();
    let mut h = [0; 64];
    f.read(i, 0, &mut h).unwrap();
    let (o, n) = Elf::table(&h).unwrap();
    let mut ph = alloc::vec![0; n];
    f.read(i, o, &mut ph).unwrap();
    let e = Elf::parse(&h, &ph).unwrap();
    assert!(e.dynamic && e.interp.is_some() && e.phdr.is_some());
}

/// Everything about a file system that its log keeps: paths with their
/// attributes, contents and which names are one file.
fn picture(f: &mut F) -> Vec<(Vec<u8>, u64, u32, u32, u32, u32, u32, i64, Vec<u8>)> {
    let mut v = Vec::new();
    let mut todo = alloc::vec![(ROOT, Vec::new())];
    while let Some((i, path)) = todo.pop() {
        let s = f.stat(i).unwrap();
        let data = if s.is_file() { all(f, i) } else if s.is_link() { f.readlink(i).unwrap() } else { Vec::new() };
        v.push((path.clone(), i, s.mode, s.nlink, s.uid, s.gid, s.rdev, if s.is_dir() { 0 } else { s.mtime }, data));
        if s.is_dir() {
            for (n, k, _) in f.list(i, None, usize::MAX).unwrap() {
                assert!(n != b".");
                if f.stat(k).unwrap().is_dir() {
                    assert_eq!(f.lookup(k, b".."), Ok(i));
                }
                todo.push((k, [&path[..], b"/", &n].concat()));
            }
        }
    }
    v.sort();
    v
}

struct Rng(u64);
impl Rng {
    fn n(&mut self, max: u64) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 11) % max
    }
}

/// Something at random; what fails, fails.
fn act(f: &mut F, r: &mut Rng, held: &mut Vec<Ino>, mapped: &mut Vec<Pg>, now: i64) {
    let dirs: Vec<Ino> = f.stats().filter(|s| s.is_dir() && s.nlink > 0).map(|s| s.ino).collect();
    let files: Vec<Ino> = f.stats().filter(|s| s.is_file()).map(|s| s.ino).collect();
    let d = dirs[r.n(dirs.len() as u64) as usize];
    let e = dirs[r.n(dirs.len() as u64) as usize];
    let name = [b'a' + r.n(6) as u8];
    let to = [b'a' + r.n(6) as u8];
    let who = Who { uid: r.n(3) as u32, gid: r.n(3) as u32, now };
    let i = if files.is_empty() { 0 } else { files[r.n(files.len() as u64) as usize] };
    let _ = match r.n(18) {
        0 | 1 => f.create(d, &name, mode::REG | 0o640, 0, who).map(|_| ()),
        2 => f.mkdir(d, &name, 0o2755, who).map(|_| ()),
        3 => f.symlink(d, &name, b"some/where", who).map(|_| ()),
        4 => f.create(d, &name, mode::CHR | 0o600, 0x103, who).map(|_| ()),
        5 => f.link(i, d, &name, now),
        6 => f.unlink(d, &name, now),
        7 => f.rmdir(d, &name, now),
        8 | 9 => f.rename(d, &name, e, &to, r.n(4) == 0, now),
        10 => f.exchange(d, &name, e, &to, now),
        11 => f.truncate(i, r.n(30_000), now),
        12 => f.punch(i, r.n(20_000), r.n(20_000), now),
        13 => f.chmod(i, r.n(0o10000) as u32, now),
        14 => f.chown(i, Some(r.n(5) as u32), None, now),
        15 => {
            // Open files, with or without a name.
            if r.n(2) == 0 && i != 0 {
                f.hold(i);
                held.push(i);
            } else if !held.is_empty() {
                let k = r.n(held.len() as u64) as usize;
                f.release(held.swap_remove(k));
            }
            Ok(())
        }
        16 => {
            // A program with a shared mapping.
            if let Ok(Some(p)) = f.map(i, r.n(4), true) {
                p.write(r.n(4000) as usize, &[r.n(256) as u8; 50]);
                mapped.push(p);
            }
            Ok(())
        }
        _ => {
            let data: Vec<u8> = (0..r.n(9000)).map(|k| (k as u64 * now as u64) as u8).collect();
            f.write(i, r.n(20_000), &data, now).map(|_| ())
        }
    };
}

/// A disk: blocks, and the log's frames.
#[derive(Clone, Default)]
struct Dsk {
    blocks: Vec<[u8; 4096]>,
    log: Vec<u8>,
}

impl Dsk {
    fn block(&mut self, b: u32) -> &mut [u8; 4096] {
        if self.blocks.len() <= b as usize {
            self.blocks.resize(b as usize + 1, [0xee; 4096]);
        }
        &mut self.blocks[b as usize]
    }

    /// Write a batch, of which each part arrives if `r` says so.
    fn put(&mut self, id: u64, b: &disk::Batch<Pg>, mut arrives: impl FnMut() -> bool) {
        let mut sums = Vec::new();
        for (_, _, at, p) in &b.pages {
            let mut d = [0; 4096];
            p.read(0, &mut d);
            sums.push(disk::page_sum(&d));
            if arrives() {
                *self.block(*at) = d;
            }
        }
        log::frame(id, self.log.len() as u64, &b.records(&sums), &mut self.log);
    }

    /// The file system on it.
    fn mount(&self, id: u64) -> (F, usize) {
        let (mut f, mut at) = (F::new(), 0);
        while let Some(h) = self.log.get(at..at + log::FRAME_HEAD) {
            let h = h.try_into().unwrap();
            let Some(d) = log::frame_len(h).and_then(|n| self.log.get(at + log::FRAME_HEAD..at + log::FRAME_HEAD + n)) else { break };
            if !log::frame_whole(id, at as u64, h, d) {
                break;
            }
            let next = at + log::FRAME_HEAD + d.len();
            // (Only of the last one the data may be missing.)
            if next == self.log.len() && log::written(d).unwrap().iter().any(|&(b, s)| self.blocks.get(b as usize).is_none_or(|x| disk::page_sum(x) != s)) {
                break;
            }
            f.replay(d, self.blocks.len() as u32).unwrap();
            at = next;
        }
        f.settled();
        f.keep_on_disk(true).unwrap();
        (f, at)
    }

    /// Read what is absent of all files (`base`: the disk below).
    fn load(&self, f: &mut F, base: Option<&Dsk>) {
        let files: Vec<Ino> = f.stats().filter(|s| s.is_file()).map(|s| s.ino).collect();
        for i in files {
            for (n, at) in f.absent(i, 0, u64::MAX) {
                let d = if at & disk::BASE != 0 { base.unwrap() } else { self };
                f.install(i, n, at, Pg(Rc::new(RefCell::new(d.blocks[(at & !disk::BASE) as usize]))));
            }
        }
    }
}

/// Random changes to a file system on a disk that is read and written all
/// the time, next to the same changes to one in memory; the machine stops
/// at any moment.
#[test]
fn on_disk() {
    for seed in 1..=300u64 {
        let mut r = Rng(seed * 0x1234_5677 + 1);
        let mut dsk = Dsk::default();
        let mut f = F::new();
        f.keep_on_disk(true).unwrap();
        let (mut held, mut mapped) = (Vec::new(), Vec::new());
        let mut before = picture(&mut f);
        let mut at_least = 0;
        for round in 0..15 {
            for k in 0..25 {
                // Nothing is lost by taking pages out at any time.
                f.evict(r.n(5), 1000);
                let mut lost = false;
                if r.n(3) > 0 {
                    dsk.load(&mut f, None);
                } else {
                    lost = true;
                }
                // (With pages missing: an error, and no change.)
                if lost {
                    let i = f.stats().filter(|s| s.is_file()).map(|s| s.ino).find(|&i| !f.absent(i, 0, 99).is_empty());
                    if let Some(i) = i {
                        let (n, _) = f.absent(i, 0, 99)[0];
                        let mut b = [0; 10];
                        let size = f.stat(i).unwrap().size;
                        if n * PAGE < size {
                            assert_eq!(f.read(i, n * PAGE, &mut b), Err(disk::AWAY));
                            assert_eq!(f.write(i, n * PAGE + 5, &b, 1), Err(disk::AWAY));
                            assert_eq!(f.map(i, n, r.n(2) == 0).err(), Some(disk::AWAY));
                        }
                    }
                    dsk.load(&mut f, None);
                }
                act(&mut f, &mut r, &mut held, &mut mapped, 1 + round * 100 + k);
                if r.n(6) == 0 {
                    // fsync of one file: what is written is only told of
                    // files of their own, so no picture is taken here.
                    let i = f.stats().filter(|s| s.is_file()).map(|s| s.ino).next();
                    let b = f.collect(i, round * 100 + 98).unwrap();
                    dsk.put(seed, &b, || true);
                    f.landed(b);
                    before.clear();
                }
                if r.n(20) == 0 {
                    mapped.clear();
                }
            }
            dsk.load(&mut f, None);
            // The disk is full, or does not work for now.
            while r.n(3) == 0 {
                let b = f.collect(None, round * 100 + 98).unwrap();
                let log = dsk.log.clone();
                dsk.put(seed, &b, || r.n(2) == 0);
                dsk.log = log;
                act(&mut f, &mut r, &mut held, &mut mapped, round * 100 + 98);
                f.failed(b);
                let (mut g, _) = dsk.mount(seed);
                dsk.load(&mut g, None);
                assert!(before.is_empty() || picture(&mut g) == before, "seed {seed} round {round}: failed");
                dsk.load(&mut f, None);
            }
            let b = f.collect(None, round * 100 + 99).unwrap();
            let after = picture(&mut f);
            // It stops here, in the middle of the writing.
            let mut torn = dsk.clone();
            let whole = r.n(4) == 0;
            let mut c = Rng(r.n(1 << 40) + 1);
            torn.put(seed, &b, || whole || c.n(8) > 0);
            if r.n(2) == 0 {
                let cut = dsk.log.len() + r.n((torn.log.len() - dsk.log.len()) as u64 + 1) as usize;
                torn.log.truncate(cut);
            }
            let (mut g, at) = torn.mount(seed);
            assert!(at >= at_least && at >= dsk.log.len(), "seed {seed}: a finished batch is missing");
            torn.load(&mut g, None);
            let got = picture(&mut g);
            if at == torn.log.len() && at > dsk.log.len() {
                assert!(got == after, "seed {seed} round {round}: after");
            } else if !before.is_empty() {
                assert!(got == before, "seed {seed} round {round}: before");
            }
            // It does not.
            dsk.put(seed, &b, || true);
            f.landed(b);
            at_least = dsk.log.len();
            before = after;
            // A new log now and then, with what is written at that time.
            if r.n(4) == 0 {
                act(&mut f, &mut r, &mut held, &mut mapped, round * 100 + 99);
                let b = f.collect(None, round * 100 + 99).unwrap();
                let all = f.dump(500);
                dsk.put(seed, &b, || true);
                dsk.log.clear();
                for d in all {
                    log::frame(seed, dsk.log.len() as u64, &d, &mut dsk.log);
                }
                f.landed(b);
                at_least = dsk.log.len();
                dsk.load(&mut f, None);
                before = picture(&mut f);
                let (mut g, _) = dsk.mount(seed);
                dsk.load(&mut g, None);
                assert!(picture(&mut g) == before, "seed {seed}: dump");
            }
            // The disk does not grow without end.
            let used = f.slots().count();
            assert!(dsk.blocks.len() < used * 2 + 400, "seed {seed}: {} blocks for {used}", dsk.blocks.len());
        }
        // A snapshot on a second disk.
        held.into_iter().for_each(|i| f.release(i));
        mapped.clear();
        let b = f.collect(None, 5000).unwrap();
        dsk.put(seed, &b, || true);
        f.landed(b);
        let (mut own, mut g) = (Dsk::default(), f.snapshot());
        g.keep_on_disk(false).unwrap();
        dsk.load(&mut f, None);
        let was = picture(&mut f);
        own.load(&mut g, Some(&dsk));
        assert!(picture(&mut g) == was, "seed {seed}: snapshot");
        for k in 0..60 {
            act(&mut g, &mut r, &mut Vec::new(), &mut Vec::new(), 6000 + k);
            if k % 10 == 9 {
                let b = g.collect(None, 6000).unwrap();
                own.put(1, &b, || true);
                g.failed(b);
                let b = g.collect(None, 6000).unwrap();
                let now = picture(&mut g);
                own.put(1, &b, || true);
                g.landed(b);
                g.evict(1000, 100_000);
                g.evict(1000, 100_000);
                assert_eq!(g.in_memory(), (0, 0));
                own.load(&mut g, Some(&dsk));
                assert!(picture(&mut g) == now, "seed {seed}: the snapshot's own");
            }
        }
        assert!(picture(&mut f) == was, "seed {seed}: the snapshot changed the original");
        // One that is found again after the machine has stopped.
        let (mut own, mut g) = (Dsk::default(), f.snapshot());
        g.keep_on_disk(true).unwrap();
        let b = g.collect(None, 7000).unwrap();
        for d in g.dump(500) {
            log::frame(seed, own.log.len() as u64, &d, &mut own.log);
        }
        g.landed(b);
        own.load(&mut g, Some(&dsk));
        for round in 0..6 {
            let mut held = Vec::new();
            (0..10).for_each(|k| {
                act(&mut g, &mut r, &mut held, &mut Vec::new(), 7001 + round * 10 + k);
                own.load(&mut g, Some(&dsk));
            });
            held.into_iter().for_each(|i| g.release(i));
            let before = own.clone();
            let b = g.collect(None, 7100).unwrap();
            own.put(seed, &b, || true);
            g.landed(b);
            let now = picture(&mut g);
            let (mut h, at) = own.mount(seed);
            assert!(at == own.log.len() && h.base_end() as usize <= dsk.blocks.len());
            h.evict(1000, 100_000);
            own.load(&mut h, Some(&dsk));
            assert!(picture(&mut h) == now, "seed {seed}: the snapshot again");
            // The last batch is lost: the one before is there.
            if own.log.len() > before.log.len() {
                own.log.truncate(own.log.len() - 1);
                let (_, at) = own.mount(seed);
                assert_eq!(at, before.log.len());
            }
            g = h;
            if own.log.len() != at {
                // (It goes on from what was found.)
                own.log = before.log;
                let (mut h, _) = own.mount(seed);
                own.load(&mut h, Some(&dsk));
                g = h;
            }
        }
    }
}

/// Damaged records give errors, never a panic.
#[test]
fn log_damaged() {
    let mut r = Rng(99);
    let mut f = F::new();
    f.keep_on_disk(true).unwrap();
    for k in 0..200 {
        act(&mut f, &mut r, &mut Vec::new(), &mut Vec::new(), k);
    }
    let b = f.collect(None, 1).unwrap();
    let d = b.records(&alloc::vec![0; b.pages.len()]);
    for _ in 0..3000 {
        let mut b = d.clone();
        for _ in 0..1 + r.n(4) {
            let i = r.n(b.len() as u64) as usize;
            b[i] = r.n(256) as u8;
        }
        let mut g = F::new();
        let _ = log::written(&b);
        let _ = g.replay(&b, 1000);
        g.settled();
        let _ = g.keep_on_disk(true);
    }
}
