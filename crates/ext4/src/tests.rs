//! Tests on volumes Linux made (tests/images, built by mkimages.py in the
//! Alpine VM; populate.sh says what is on them).

use std::cell::RefCell;
use std::string::String;
use std::vec::Vec;
use std::{format, vec};

use crate::*;

struct Mem(RefCell<Vec<u8>>);

impl BlockDevice for Mem {
    fn sector_size(&self) -> usize {
        512
    }
    fn sector_count(&self) -> u64 {
        self.0.borrow().len() as u64 / 512
    }
    fn read(&self, lba: u64, buf: &mut [u8]) -> Result<()> {
        let d = self.0.borrow();
        let o = lba as usize * 512;
        buf.copy_from_slice(d.get(o..o + buf.len()).ok_or(Error::Io)?);
        Ok(())
    }
}

/// A gzip'd image (gzip -n: a 10-byte header) from tests/images.
fn image(name: &str) -> Vec<u8> {
    let p = format!("{}/tests/images/{name}.img.gz", env!("CARGO_MANIFEST_DIR"));
    let gz = std::fs::read(p).unwrap();
    assert_eq!(&gz[..3], &[0x1f, 0x8b, 8]);
    assert_eq!(gz[3], 0, "gzip -n: no file name");
    let mut out = Vec::new();
    inflate::inflate::<()>(&gz[10..gz.len() - 8], &mut |d| {
        out.extend_from_slice(d);
        Ok(())
    })
    .unwrap();
    out
}

fn mount(name: &str) -> Volume<Mem> {
    Volume::mount(Mem(RefCell::new(image(name)))).unwrap()
}

fn read_all(v: &mut Volume<Mem>, path: &str) -> Vec<u8> {
    let e = v.lookup(path).unwrap_or_else(|err| panic!("{path}: {err:?}"));
    let mut b = vec![0u8; e.size as usize];
    assert_eq!(v.read(&e, 0, &mut b).unwrap(), b.len());
    b
}

/// Read in odd-sized pieces, to cross block and extent boundaries.
fn read_pieces(v: &mut Volume<Mem>, path: &str, piece: usize) -> Vec<u8> {
    let e = v.lookup(path).unwrap();
    let mut out = Vec::new();
    let mut b = vec![0u8; piece];
    loop {
        let n = v.read(&e, out.len() as u64, &mut b).unwrap();
        if n == 0 {
            break;
        }
        out.extend_from_slice(&b[..n]);
    }
    out
}

fn seq(n: u32) -> Vec<u8> {
    (1..=n).map(|i| format!("{i}\n")).collect::<String>().into_bytes()
}

fn names(v: &mut Volume<Mem>, path: &str) -> Vec<String> {
    let d = v.lookup(path).unwrap();
    let mut n: Vec<String> = v.read_dir(&d).unwrap().into_iter().map(|e| e.name).collect();
    n.sort();
    n
}

/// What populate.sh's `common` put on every volume.
fn check_common(name: &str) -> Volume<Mem> {
    let mut v = mount(name);
    assert_eq!(v.label, name);
    let root = names(&mut v, "");
    let want = [
        "Gr\u{81}\u{e1}e.txt",
        "Mixed.Case.Name.txt",
        "README",
        "dir",
        "empty.txt",
        "hello.txt",
        "link-fast",
        "link-slow",
        "lost+found",
        "many",
        "readme",
        "seq.txt",
        "sparse.bin",
        "tiny.txt",
    ];
    for w in want {
        assert!(root.iter().any(|n| n == w), "{name}: {w} missing from {root:?}");
    }
    assert!(!root.iter().any(|n| n == "fifo"), "{name}: FIFOs are not listed");

    assert_eq!(read_all(&mut v, "hello.txt"), b"Hello from Linux\n");
    let h = v.lookup("hello.txt").unwrap();
    assert_eq!(h.modified, 1577934245, "{name}: 2020-01-02 03:04:05 UTC");
    assert_eq!(h.kind, Kind::File);
    let eas = v.read_eas(&h).unwrap();
    assert_eq!(eas, vec![Ea { flags: 0, name: b"COMMENT".to_vec(), value: b"a comment".to_vec() }], "{name}: only user.*");
    assert_eq!(h.ea_size, fea_list_size(&eas));

    // Exact names first, then any case.
    assert_eq!(read_all(&mut v, "README"), b"upper\n");
    assert_eq!(read_all(&mut v, "readme"), b"lower\n");
    assert!([&b"upper\n"[..], b"lower\n"].contains(&&read_all(&mut v, "ReadMe")[..]));
    assert_eq!(read_all(&mut v, "MIXED.CASE.NAME.TXT"), b"mixed\n");
    assert_eq!(read_all(&mut v, "mixed.case.name.txt"), b"mixed\n");
    assert_eq!(v.lookup("mixed.case.name.txt").unwrap().name, "Mixed.Case.Name.txt");
    // UTF-8 names in code page 850, case-insensitively (Ü is 0x9a).
    assert_eq!(read_all(&mut v, "Gr\u{81}\u{e1}e.txt"), b"utf8\n");
    assert_eq!(read_all(&mut v, "GR\u{9a}\u{e1}E.TXT"), b"utf8\n");

    assert_eq!(read_all(&mut v, "dir\\sub\\deep.txt"), b"deep\n");
    assert_eq!(read_all(&mut v, "/DIR/Sub/DEEP.TXT"), b"deep\n");
    assert!(v.lookup("dir\\sub").unwrap().is_dir());
    assert!(matches!(v.lookup("nothere"), Err(Error::NotFound)));
    assert!(matches!(v.lookup("nodir\\x"), Err(Error::PathNotFound)));
    assert!(matches!(v.lookup("hello.txt\\x"), Err(Error::PathNotFound)));

    let s = seq(60000);
    assert_eq!(read_all(&mut v, "seq.txt"), s, "{name}: seq.txt");
    assert_eq!(read_pieces(&mut v, "seq.txt", 777), s, "{name}: seq.txt in pieces");
    let e = v.lookup("seq.txt").unwrap();
    let big: Vec<u8> = (1..=700).map(|i| format!("{i}")).collect::<String>().into_bytes()[..600].to_vec();
    assert_eq!(v.read_eas(&e).unwrap(), vec![Ea { flags: 0, name: b"BIG".to_vec(), value: big }]);

    let sp = v.lookup("sparse.bin").unwrap();
    assert_eq!(sp.size, 40 << 20);
    let mut b = vec![0u8; 5];
    v.read(&sp, 0, &mut b).unwrap();
    assert_eq!(&b, b"START");
    let mut b = vec![0xffu8; 1 << 20];
    v.read(&sp, 7 << 20, &mut b).unwrap();
    assert!(b.iter().all(|&c| c == 0));
    let mut b = vec![0u8; 3];
    v.read(&sp, (40 << 20) - 3, &mut b).unwrap();
    assert_eq!(&b, b"END");
    assert_eq!(v.read(&sp, 40 << 20, &mut b).unwrap(), 0);

    let many = names(&mut v, "many");
    assert_eq!(many.len(), 600);
    assert_eq!(many[0], "f0000");
    assert_eq!(read_all(&mut v, "many\\f0599"), b"file 599\n");
    assert_eq!(read_all(&mut v, "MANY\\F0123"), b"file 123\n");

    // Symbolic links read as their target.
    assert_eq!(v.lookup("link-fast").unwrap().kind, Kind::Symlink);
    assert_eq!(read_all(&mut v, "link-fast"), b"hello.txt");
    let target = format!("dir/sub/../../{}", "x".repeat(100));
    assert_eq!(read_all(&mut v, "link-slow"), target.as_bytes());

    assert_eq!(read_all(&mut v, "empty.txt"), b"");
    assert_eq!(read_all(&mut v, "tiny.txt"), b"hi");
    let d = v.lookup("dir").unwrap();
    assert!(v.read(&d, 0, &mut [0u8; 4]).is_err());
    v
}

#[test]
fn ext2_block_maps() {
    let v = check_common("e2");
    assert_eq!(v.block_size(), 1024);
    assert!(v.sb.compat & feature::COMPAT_HAS_JOURNAL == 0);
    assert!(matches!(v.journal(), Journal::Clean));
}

#[test]
fn ext3_htree_32bit_descriptors() {
    let v = check_common("e3");
    assert_eq!(v.sb.desc_size, 32);
    assert!(v.sb.compat & feature::COMPAT_HAS_JOURNAL != 0);
}

#[test]
fn ext4_extents_64bit_ea_inode() {
    let mut v = check_common("e4");
    assert_eq!(v.sb.desc_size, 64);
    assert_eq!(v.block_size(), 4096);
    // Every other block punched out (the file has 174).
    let mut want = seq(120000);
    let len = want.len();
    for i in (0..180).step_by(2) {
        want[(i * 4096).min(len)..((i + 1) * 4096).min(len)].fill(0);
    }
    assert_eq!(read_all(&mut v, "holes.bin"), want);
    assert_eq!(read_pieces(&mut v, "holes.bin", 5000), want);
    // fallocate: an uninitialized extent reads as zeros.
    assert_eq!(read_all(&mut v, "prealloc.bin"), vec![0u8; 1 << 20]);
    // A 10000-byte value lives in an inode of its own.
    let e = v.lookup("tiny.txt").unwrap();
    let huge: Vec<u8> = (1..=3000).map(|i| format!("{i}")).collect::<String>().into_bytes()[..10000].to_vec();
    assert_eq!(v.read_eas(&e).unwrap(), vec![Ea { flags: 0, name: b"HUGE".to_vec(), value: huge }]);
}

#[test]
fn ext4_inline_data() {
    let mut v = check_common("e4i");
    assert_eq!(v.block_size(), 2048);
    assert!(v.sb.incompat & feature::INCOMPAT_INLINE_DATA != 0);
    assert_eq!(names(&mut v, "idir"), ["a", "b"]);
    assert_eq!(read_all(&mut v, "IDIR\\A"), b"a");
    assert_eq!(read_all(&mut v, "idir\\b"), b"b");
}

#[test]
fn ext4_meta_bg() {
    let v = check_common("e4m");
    assert!(v.sb.incompat & feature::INCOMPAT_META_BG != 0);
    assert!(v.sb.group_count() > 32);
}

#[test]
fn unknown_incompat_refused() {
    let mut img = image("e2");
    // INCOMPAT_COMPRESSION (and an unassigned bit).
    let o = 1024 + 0x60;
    let f = u32::from_le_bytes(img[o..o + 4].try_into().unwrap()) | 0x1 | 0x8000_0000;
    img[o..o + 4].copy_from_slice(&f.to_le_bytes());
    assert_eq!(Volume::mount(Mem(RefCell::new(img))).err(), Some(Error::Unsupported(0x8000_0001)));
    let mut img = image("e2");
    img[1024 + 0x38] = 0;
    assert_eq!(Volume::mount(Mem(RefCell::new(img))).err(), Some(Error::NotExt));
}

#[test]
fn journal_replayed_in_memory() {
    let img = image("e4c");
    let incompat = u32::from_le_bytes(img[1024 + 0x60..1024 + 0x64].try_into().unwrap());
    assert!(incompat & feature::INCOMPAT_RECOVER != 0, "the image needs recovery");
    let mut v = Volume::mount(Mem(RefCell::new(img.clone()))).unwrap();
    match v.journal() {
        Journal::Replayed { transactions, blocks, .. } => assert!(*transactions > 0 && *blocks > 0, "{:?}", v.journal()),
        j => panic!("{j:?}"),
    }
    assert_eq!(read_all(&mut v, "before.txt"), b"before\n");
    assert!(matches!(v.lookup("gone"), Err(Error::NotFound)));
    let mut c = names(&mut v, "crash");
    c.sort();
    assert_eq!(c.len(), 51);
    for i in 0..50 {
        assert_eq!(read_all(&mut v, &format!("crash\\c{i}")), format!("crash {i}\n").as_bytes());
    }
    assert_eq!(read_all(&mut v, "crash\\seq.txt"), seq(10000));
    // Its blocks were the removed directory's: the revoke records keep
    // the journal's copies of those from being read over it.
    assert_eq!(read_all(&mut v, "reuse.bin"), vec![b'R'; 256 << 10]);
    // Nothing was written.
    assert!(v.dev.0.borrow()[..] == img[..]);

    // Without the replay the disk does not have it all.
    let mut raw = Volume::mount_opts(Mem(RefCell::new(img)), false).unwrap();
    assert!(matches!(raw.journal(), Journal::NotReplayed(_)));
    let complete = raw.lookup("crash\\seq.txt").ok().map(|e| {
        let mut b = vec![0u8; e.size as usize];
        raw.read(&e, 0, &mut b).ok();
        b
    });
    assert!(complete != Some(seq(10000)), "the test image was checkpointed before the crash");
}

/// A log written by hand into e4's (clean) journal: it wraps, has an
/// escaped block, a revoke record and an uncommitted transaction at its
/// end.
#[test]
fn journal_revoke_escape_wrap() {
    let mut img = image("e4");
    let (bs, jmap, home, home2, home3, maxlen) = {
        let mut v = Volume::mount(Mem(RefCell::new(img.clone()))).unwrap();
        let j = v.inode(8).unwrap();
        let bs = v.bs as usize;
        let jsb = v.map(&j, 0).unwrap().0.unwrap();
        let maxlen = be(&img[jsb as usize * bs + 0x10..]);
        let jmap: Vec<u64> = (0..maxlen).map(|lb| v.map(&j, lb).unwrap().0.unwrap()).collect();
        let mut first_block = |p: &str| {
            let e = v.lookup(p).unwrap();
            let i = v.inode(e.ino).unwrap();
            v.map(&i, 0).unwrap().0.unwrap()
        };
        (bs, jmap, first_block("hello.txt"), first_block("seq.txt"), first_block("dir\\sub\\deep.txt"), maxlen)
    };
    fn be(b: &[u8]) -> u32 {
        u32::from_be_bytes(b[..4].try_into().unwrap())
    }
    let put = |img: &mut Vec<u8>, lb: u32, data: &[u8]| {
        let o = jmap[lb as usize] as usize * bs;
        img[o..o + bs].fill(0);
        img[o..o + data.len()].copy_from_slice(data);
    };
    let hdr = |t: u32, seq: u32| [journal::MAGIC.to_be_bytes(), t.to_be_bytes(), seq.to_be_bytes()].concat();
    // csum v3 tags: blocknr, flags, blocknr_high, checksum.
    let tag = |blk: u64, flags: u32| {
        [(blk as u32).to_be_bytes(), flags.to_be_bytes(), ((blk >> 32) as u32).to_be_bytes(), [0; 4]].concat()
    };
    let s = 100u32;
    let mut lb = maxlen - 3;
    let mut next = || {
        let r = lb;
        lb = if lb + 1 >= maxlen { 1 } else { lb + 1 };
        r
    };
    // Tx s: home <- 'A's.
    let (d, a, c) = (next(), next(), next());
    put(&mut img, d, &[hdr(1, s), tag(home, 2 | 8)].concat());
    put(&mut img, a, &vec![b'A'; bs]);
    put(&mut img, c, &hdr(2, s));
    // Tx s+1 (after the wrap): home <- escaped block, home2 <- 'X's.
    let (d, a, b, c) = (next(), next(), next(), next());
    assert_eq!(d, 1);
    put(&mut img, d, &[hdr(1, s + 1), tag(home, 1 | 2), tag(home2, 2 | 8)].concat());
    put(&mut img, a, &[vec![0u8; 4], vec![b'B'; bs - 4]].concat());
    put(&mut img, b, &vec![b'X'; bs]);
    put(&mut img, c, &hdr(2, s + 1));
    // Tx s+2: revokes home2.
    let (r, c) = (next(), next());
    put(&mut img, r, &[hdr(5, s + 2), 24u32.to_be_bytes().to_vec(), home2.to_be_bytes().to_vec()].concat());
    put(&mut img, c, &hdr(2, s + 2));
    // Tx s+3: home3 <- 'Z's, never committed.
    let (d, a) = (next(), next());
    put(&mut img, d, &[hdr(1, s + 3), tag(home3, 2 | 8)].concat());
    put(&mut img, a, &vec![b'Z'; bs]);
    // Journal superblock: sequence s from maxlen - 3; volume needs recovery.
    let o = jmap[0] as usize * bs;
    img[o + 0x18..o + 0x1c].copy_from_slice(&s.to_be_bytes());
    img[o + 0x1c..o + 0x20].copy_from_slice(&(maxlen - 3).to_be_bytes());
    let o = 1024 + 0x60;
    let f = u32::from_le_bytes(img[o..o + 4].try_into().unwrap()) | feature::INCOMPAT_RECOVER;
    img[o..o + 4].copy_from_slice(&f.to_le_bytes());

    let mut v = Volume::mount(Mem(RefCell::new(img))).unwrap();
    match v.journal() {
        Journal::Replayed { transactions, blocks, .. } => assert_eq!((*transactions, *blocks), (3, 1)),
        j => panic!("{j:?}"),
    }
    let mut want = journal::MAGIC.to_be_bytes().to_vec();
    want.extend_from_slice(&[b'B'; 13]);
    assert_eq!(read_all(&mut v, "hello.txt"), want, "newest copy, escape undone");
    assert_eq!(read_all(&mut v, "seq.txt"), seq(60000), "revoked");
    assert_eq!(read_all(&mut v, "dir\\sub\\deep.txt"), b"deep\n", "not committed");
}
