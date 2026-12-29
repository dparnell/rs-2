extern crate std;
use alloc::rc::Rc;
use alloc::vec::Vec;
use core::cell::RefCell;

use crate::elf::*;
use crate::errno::*;
use crate::fs::*;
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

fn all(f: &F, i: Ino) -> Vec<u8> {
    let mut v = alloc::vec![0; f.stat(i).unwrap().size as usize];
    assert_eq!(f.read(i, 0, &mut v), Ok(v.len()));
    v
}

#[test]
fn sparse_and_truncate() {
    let mut f = F::new();
    let i = file(&mut f, b"a", b"hello");
    f.write(i, 10_000, b"end", 1).unwrap();
    let v = all(&f, i);
    assert_eq!((v.len(), &v[..5], v[5000], &v[10_000..]), (10_003, &b"hello"[..], 0, &b"end"[..]));
    assert_eq!(f.stat(i).unwrap().blocks, 16);
    assert_eq!((f.seek(i, 0, true), f.seek(i, 5, false), f.seek(i, 4096, false)), (Ok(4096), Ok(5), Ok(8192)));
    // Cut in a page and grown again: zeros.
    f.truncate(i, 2, 1).unwrap();
    f.truncate(i, 8, 1).unwrap();
    assert_eq!(all(&f, i), b"he\0\0\0\0\0\0");
    assert_eq!(f.usage().0, 1);
    f.punch(i, 0, 1, 1).unwrap();
    assert_eq!(all(&f, i)[..3], *b"\0e\0");
    assert_eq!(f.write(i, SIZE_MAX, b"x", 1), Err(EFBIG));
}

#[test]
fn snapshots_do_not_see_each_other() {
    let mut a = F::new();
    let i = file(&mut a, b"a", b"one");
    let mut b = a.snapshot();
    b.write(i, 0, b"two", 1).unwrap();
    assert_eq!((all(&a, i), all(&b, i)), (b"one".to_vec(), b"two".to_vec()));
    a.write(i, 0, b"six", 1).unwrap();
    assert_eq!((all(&a, i), all(&b, i)), (b"six".to_vec(), b"two".to_vec()));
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
    assert_eq!(all(&f, i), b"x");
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
        assert_eq!((all(&f, t), f.find(b"hard"), f.stat(t).unwrap().nlink, f.stat(t).unwrap().uid), (alloc::vec![9; 5000], Ok(t), 2, 1));
        assert!(f.find(b"usr/bin/more").is_ok());
        assert_eq!(all(&f, f.find(long.as_bytes()).unwrap()), b"L");
        // The next layer.
        let mut g = f.snapshot();
        unpack(&mut g, &[ent("usr/bin/.wh.tool", b'0', "", b""), ent("hard", b'0', "", b"new")], step).unwrap();
        assert_eq!((g.find(b"usr/bin/tool"), all(&g, g.find(b"hard").unwrap())), (Err(ENOENT), b"new".to_vec()));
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
