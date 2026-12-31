extern crate std;

use super::*;
use core::cell::RefCell;
use std::collections::BTreeSet;
use std::format;
use std::string::ToString;
use std::vec::Vec;

struct Mem(RefCell<Vec<u8>>);

impl BlockDevice for Mem {
    fn sector_size(&self) -> usize {
        512
    }
    fn sector_count(&self) -> u64 {
        self.0.borrow().len() as u64 / 512
    }
    fn read(&self, lba: u64, buf: &mut [u8]) -> Result<()> {
        let o = lba as usize * 512;
        let d = self.0.borrow();
        if o + buf.len() > d.len() {
            return Err(Error::Io);
        }
        buf.copy_from_slice(&d[o..o + buf.len()]);
        Ok(())
    }
    fn write(&self, lba: u64, buf: &[u8]) -> Result<()> {
        let o = lba as usize * 512;
        let mut d = self.0.borrow_mut();
        if o + buf.len() > d.len() {
            return Err(Error::Io);
        }
        d[o..o + buf.len()].copy_from_slice(buf);
        Ok(())
    }
}

const NOW: u32 = 1_760_000_000;

fn fresh(mb: usize) -> Volume<Mem> {
    let dev = Mem(RefCell::new(std::vec![0u8; mb << 20]));
    format(&dev, &FormatParams { label: "TEST", serial: 0x1234_5678, hidden_sectors: 0, code_page: 850, now: NOW })
        .unwrap();
    Volume::mount(dev).unwrap()
}

fn remount(v: Volume<Mem>) -> Volume<Mem> {
    Volume::mount(v.dev).unwrap()
}

/// Deterministic pseudo-random numbers.
struct Lcg(u64);

impl Lcg {
    fn next(&mut self) -> u32 {
        self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        (self.0 >> 33) as u32
    }
}

/// A consistency checker: walks every directory and file, verifies the
/// B-tree invariants and that every sector in use is marked so, exactly
/// once.
#[derive(Default)]
struct Check {
    seen: BTreeSet<u32>,
    /// Sectors charged to the main bitmap (beyond what format used).
    main: u32,
    /// DNODEs in use in the directory band.
    band: u32,
    files: u32,
    dirs: u32,
    /// Deepest leaf level seen (0 = the top DNODE is a leaf).
    depth: u32,
}

impl Check {
    fn claim(&mut self, v: &Volume<Mem>, s: u32, n: u32) {
        for x in s..s + n {
            assert!(self.seen.insert(x), "sector {x} used twice");
            assert!(!v.is_free(x), "sector {x} in use but free in bitmap");
        }
        self.main += n;
    }

    fn claim_dnode(&mut self, v: &Volume<Mem>, s: u32) {
        let b = &v.band;
        if s >= b.start && s < b.start + b.count * 4 {
            let k = ((s - b.start) / 4) as usize;
            assert_eq!(s % 4, b.start % 4);
            assert!(b.bits[k / 8] & (1 << (k % 8)) == 0, "dnode {s} free in band bitmap");
            assert!(self.seen.insert(s), "dnode {s} used twice");
            self.band += 1;
        } else {
            self.claim(v, s, 4);
        }
    }

    fn dnode(
        &mut self,
        v: &Volume<Mem>,
        sec: u32,
        up: u32,
        lo: Option<&[u8]>,
        hi: Option<&[u8]>,
        depth: u32,
        leaf_depth: &mut Option<u32>,
    ) {
        let d = v.read_dnode(sec).unwrap();
        assert_eq!(d.up, up, "dnode {sec} up");
        assert_eq!(d.is_root(), depth == 0, "dnode {sec} root flag");
        if depth > 0 {
            assert!(d.keys() >= 1, "non-top dnode {sec} without entries");
        }
        self.claim_dnode(v, sec);
        let mut prev: Option<&[u8]> = lo;
        for e in &d.entries {
            let name: Option<&[u8]> = if e.is_end() { hi } else { Some(&e.name) };
            if let Some(c) = e.down {
                self.dnode(v, c, sec, prev, name, depth + 1, leaf_depth);
            }
            if !e.is_end() {
                if let Some(p) = prev {
                    assert_eq!(v.case.cmp(p, &e.name), core::cmp::Ordering::Less, "order in dnode {sec}");
                }
                if let Some(h) = hi {
                    assert_eq!(v.case.cmp(&e.name, h), core::cmp::Ordering::Less, "upper bound in {sec}");
                }
                prev = Some(&e.name);
            }
        }
        if d.leaf() {
            self.depth = self.depth.max(depth);
            match leaf_depth {
                Some(l) => assert_eq!(*l, depth, "unbalanced directory tree"),
                None => *leaf_depth = Some(depth),
            }
        }
    }

    fn dir(&mut self, v: &mut Volume<Mem>, fno: u32, root: bool) {
        self.dirs += 1;
        if !root {
            self.claim(v, fno, 1);
        }
        let top = v.dir_root(fno).unwrap();
        let mut ld = None;
        self.dnode(v, top, fno, None, None, 0, &mut ld);
        let mut all = Vec::new();
        v.walk_dir(top, &mut all, 0).unwrap();
        assert_eq!(all.iter().filter(|d| d.flags & layout::de::SPECIAL != 0).count(), 1, "one .. entry");
        for d in all.iter().filter(|d| d.flags & layout::de::SPECIAL == 0) {
            let f = v.read_fnode(d.fnode).unwrap();
            assert_eq!(rd32(&f, layout::fnode::UP), fno, "fnode up of {:?}", d.name);
            assert_eq!(f[layout::fnode::NAME_LEN] as usize, d.name.len());
            self.eas(v, &f, d);
            if d.attr & attr::DIRECTORY != 0 {
                self.dir(v, d.fnode, false);
            } else {
                self.file(v, d.fnode, d.size);
            }
        }
    }

    /// The EA storage of F-node `f` is claimed once, and the DIRENT's EA
    /// size and flags match it.
    fn eas(&mut self, v: &mut Volume<Mem>, f: &[u8], d: &dir::Dirent) {
        use layout::{de, fnode};
        let int = rd16(f, fnode::EA_INT_SIZE) as u32;
        let ext = rd32(f, fnode::EA_EXT_SIZE);
        let off = rd16(f, fnode::EA_OFFSET) as usize;
        assert!(off >= fnode::EA_AREA && off + int as usize + rd16(f, fnode::ACL_INT_SIZE) as usize <= 512);
        assert_eq!(d.ea_size, int + ext, "EA size of {:?}", d.name);
        assert_eq!(d.flags & de::HAS_EA != 0, int + ext > 0, "EA flag of {:?}", d.name);
        if ext > 0 {
            let sec = rd32(f, fnode::EA_SECTOR);
            if f[fnode::EA_IN_ANODE] & 1 != 0 {
                let a = v.read_sector(sec).unwrap();
                assert_eq!(rd32(&a, 0), layout::ALSEC_MAGIC);
                self.claim(v, sec, 1);
                let (runs, alsecs) = v.tree_of(&a, layout::alsec::BTREE).unwrap();
                for s in alsecs {
                    self.claim(v, s, 1);
                }
                let mut next = 0;
                for x in runs {
                    assert_eq!(x.file, next, "EA runs not contiguous");
                    next += x.len;
                    self.claim(v, x.disk, x.len);
                }
                assert_eq!(next, ext.div_ceil(512));
            } else {
                self.claim(v, sec, ext.div_ceil(512));
            }
        }
        let e = Entry {
            name: String::new(),
            attr: 0,
            size: 0,
            fnode: d.fnode,
            parent: 0,
            created: 0,
            accessed: 0,
            modified: 0,
            ea_size: d.ea_size,
        };
        let eas = v.read_eas(&e).unwrap();
        let need = eas.iter().filter(|x| x.flags & 0x80 != 0).count() as u32;
        assert_eq!(rd32(f, fnode::NEED_EAS), need);
        assert_eq!(d.flags & de::NEED_EA != 0, need > 0);
    }

    fn file(&mut self, v: &mut Volume<Mem>, fno: u32, size: u32) {
        self.files += 1;
        self.claim(v, fno, 1);
        let f = v.read_fnode(fno).unwrap();
        assert_eq!(rd32(&f, layout::fnode::FILE_SIZE), size);
        let (ext, alsecs) = v.tree_of(&f, layout::fnode::BTREE).unwrap();
        for a in alsecs {
            self.claim(v, a, 1);
        }
        let mut next = 0;
        for x in &ext {
            assert_eq!(x.file, next, "extents not contiguous");
            next += x.len;
            self.claim(v, x.disk, x.len);
        }
        assert_eq!(next, size.div_ceil(512), "allocation does not match size");
    }
}

/// Check the whole volume against the free counts right after format.
fn check(v: &mut Volume<Mem>, free0: u32) -> Check {
    let mut c = Check::default();
    let root = v.root;
    c.dir(v, root, true);
    assert_eq!(v.band.count - v.free_dir_band_dnodes(), c.band, "band dnodes in use");
    assert_eq!(free0 - v.info().free_sectors, c.main, "sectors in use");
    // The cached free count matches the bitmaps.
    let counted = (0..v.total).filter(|&s| v.is_free(s)).count() as u32;
    assert_eq!(counted, v.info().free_sectors);
    c
}

fn pattern(n: usize, seed: u32) -> Vec<u8> {
    (0..n as u32).map(|i| (i.wrapping_mul(2654435761).wrapping_add(seed) >> 13) as u8).collect()
}

fn ls(v: &mut Volume<Mem>, path: &str) -> Vec<Entry> {
    let d = v.lookup(path).unwrap();
    v.read_dir(&d).unwrap()
}

fn read_all(v: &mut Volume<Mem>, path: &str) -> Vec<u8> {
    let e = v.lookup(path).unwrap();
    let mut b = std::vec![0u8; e.size as usize];
    assert_eq!(v.read(&e, 0, &mut b).unwrap(), e.size as usize);
    b
}

#[test]
fn format_and_mount() {
    let mut v = fresh(32);
    let i = v.info();
    assert_eq!(i.total_sectors, 65536);
    assert!(i.free_sectors > 60000);
    assert_eq!(v.serial, 0x1234_5678);
    assert_eq!(&v.label, b"TEST       ");
    assert_eq!(v.case.code_page, 850);
    assert_eq!(v.case.upper(0x82), 0x90);
    let root = v.lookup("").unwrap();
    assert!(root.is_dir());
    assert_eq!(root.modified, NOW);
    assert!(v.read_dir(&root).unwrap().is_empty());
    let free0 = v.info().free_sectors;
    check(&mut v, free0);
}

#[test]
fn names_and_nesting() {
    let mut v = fresh(16);
    let free0 = v.info().free_sectors;
    v.mkdir("Program Files", NOW).unwrap();
    v.mkdir("program files\\Long Directory Name.With.Dots", NOW).unwrap();
    let mut e = v.create_file("PROGRAM FILES\\long directory name.with.dots\\ReadMe First.Text", 0, NOW).unwrap();
    assert!(e.attr & attr::LONG_NAME != 0);
    v.write(&mut e, 0, b"hello, HPFS", NOW + 5).unwrap();
    let short = v.create_file("CONFIG.SYS", attr::HIDDEN, NOW).unwrap();
    assert_eq!(short.attr & attr::LONG_NAME, 0);
    assert_eq!(short.attr & (attr::HIDDEN | attr::ARCHIVE), attr::HIDDEN | attr::ARCHIVE);
    assert_eq!(v.create_file("config.sys", 0, NOW).unwrap_err(), Error::Exists);
    assert_eq!(v.create_file("bad|name", 0, NOW).unwrap_err(), Error::InvalidName);
    let long: std::string::String = "x".repeat(254);
    v.create_file(&long, 0, NOW).unwrap();
    assert_eq!(v.create_file(&"y".repeat(255), 0, NOW).unwrap_err(), Error::InvalidName);
    // Code page characters: é (0x82) matches É (0x90).
    v.create_file("caf\u{82}.txt", 0, NOW).unwrap();
    assert_eq!(v.lookup("CAF\u{90}.TXT").unwrap().name, "caf\u{82}.txt");

    let f = v.lookup("program files\\LONG DIRECTORY NAME.WITH.DOTS\\readme first.text").unwrap();
    assert_eq!(f.name, "ReadMe First.Text");
    assert_eq!(f.size, 11);
    assert_eq!(f.modified, NOW + 5);
    assert_eq!(read_all(&mut v, "Program Files\\Long Directory Name.With.Dots\\README FIRST.TEXT"), b"hello, HPFS");
    assert_eq!(v.lookup("Program Files\\nope\\x").unwrap_err(), Error::PathNotFound);
    assert_eq!(v.lookup("Program Files\\nope").unwrap_err(), Error::NotFound);
    assert_eq!(v.lookup("CONFIG.SYS\\x").unwrap_err(), Error::PathNotFound);
    assert_eq!(v.lookup("Program Files\\..\\config.sys").unwrap().name, "CONFIG.SYS");

    let names: Vec<_> = ls(&mut v, "").into_iter().map(|e| e.name).collect();
    assert_eq!(names, ["caf\u{82}.txt", "CONFIG.SYS", "Program Files", long.as_str()]);

    let mut v = remount(v);
    assert_eq!(read_all(&mut v, "program files\\long directory name.with.dots\\readme first.text"), b"hello, HPFS");
    let c = check(&mut v, free0);
    assert_eq!((c.files, c.dirs), (4, 3));
    assert_eq!(v.rmdir("Program Files").unwrap_err(), Error::DirectoryNotEmpty);
    assert_eq!(v.delete("Program Files").unwrap_err(), Error::IsADirectory);
    assert_eq!(v.rmdir("CONFIG.SYS").unwrap_err(), Error::NotADirectory);
}

#[test]
fn large_and_fragmented_files() {
    let mut v = fresh(48);
    let free0 = v.info().free_sectors;
    // One big contiguous file.
    let big = pattern(3 << 20, 1);
    let mut e = v.create_file("big.bin", 0, NOW).unwrap();
    v.write(&mut e, 0, &big, NOW).unwrap();
    assert_eq!(read_all(&mut v, "BIG.BIN"), big);
    // Three files grown in turns, one sector at a time: each ends up with
    // hundreds of extents (ALSEC trees two levels deep).
    let names = ["frag a", "frag b", "frag c"];
    let mut ents: Vec<Entry> = names.iter().map(|n| v.create_file(n, 0, NOW).unwrap()).collect();
    let chunks = 700;
    let data: Vec<Vec<u8>> = (0..3).map(|i| pattern(chunks * 512, 10 + i)).collect();
    for k in 0..chunks {
        for i in 0..3 {
            v.write(&mut ents[i], (k * 512) as u64, &data[i][k * 512..(k + 1) * 512], NOW).unwrap();
        }
    }
    for i in 0..3 {
        let ext = v.extents(ents[i].fnode).unwrap();
        assert!(ext.len() > 480, "only {} extents", ext.len());
        let f = v.read_fnode(ents[i].fnode).unwrap();
        assert!(f[layout::fnode::BTREE] & layout::bt::INTERNAL != 0);
    }
    check(&mut v, free0);
    let mut v = remount(v);
    for i in 0..3 {
        assert_eq!(read_all(&mut v, names[i]), data[i]);
    }
    // Unaligned reads across extent boundaries.
    let e = v.lookup("frag b").unwrap();
    let mut b = std::vec![0u8; 3000];
    v.read(&e, 1001, &mut b).unwrap();
    assert_eq!(b, data[1][1001..4001]);
    // Truncate one into the middle, re-grow it with zeros.
    let mut e = v.lookup("frag a").unwrap();
    v.set_size(&mut e, 100_000, NOW).unwrap();
    check(&mut v, free0);
    v.set_size(&mut e, 150_000, NOW).unwrap();
    let back = read_all(&mut v, "frag a");
    assert_eq!(back[..100_000], data[0][..100_000]);
    assert!(back[100_000..].iter().all(|&b| b == 0));
    check(&mut v, free0);
    // Delete everything: all space comes back.
    for n in ["big.bin", "frag a", "frag b", "frag c"] {
        v.delete(n).unwrap();
    }
    check(&mut v, free0);
    assert_eq!(v.info().free_sectors, free0);
}

#[test]
fn writes_with_gaps_and_overwrites() {
    let mut v = fresh(8);
    let free0 = v.info().free_sectors;
    let mut e = v.create_file("sparse", 0, NOW).unwrap();
    v.write(&mut e, 10_000, b"tail", NOW).unwrap();
    assert_eq!(e.size, 10_004);
    let b = read_all(&mut v, "sparse");
    assert!(b[..10_000].iter().all(|&x| x == 0));
    assert_eq!(&b[10_000..], b"tail");
    v.write(&mut e, 511, b"XY", NOW).unwrap();
    let b = read_all(&mut v, "sparse");
    assert_eq!(&b[510..514], &[0, b'X', b'Y', 0]);
    assert_eq!(b.len(), 10_004);
    v.set_size(&mut e, 0, NOW).unwrap();
    assert_eq!(v.lookup("sparse").unwrap().size, 0);
    check(&mut v, free0);
    let mut e = v.lookup("sparse").unwrap();
    e.attr |= attr::READONLY;
    e.created = 1000;
    e.accessed = 2000;
    v.update_entry(&e).unwrap();
    let e = v.lookup("SPARSE").unwrap();
    assert_eq!((e.attr & attr::READONLY, e.created, e.accessed), (attr::READONLY, 1000, 2000));
    assert_eq!(v.delete("sparse").unwrap_err(), Error::AccessDenied);
}

#[test]
fn directory_btree_splits() {
    let mut v = fresh(32);
    let free0 = v.info().free_sectors;
    let band_free0 = v.free_dir_band_dnodes();
    v.mkdir("many", NOW).unwrap();
    let mut rng = Lcg(42);
    let mut names: Vec<std::string::String> = (0..600)
        .map(|i| {
            let pad = "abcdefghij".repeat(20);
            format!("Entry {:04} {}", (i * 7919) % 600, &pad[..(rng.next() as usize % 180) + 1])
        })
        .collect();
    for (i, n) in names.iter().enumerate() {
        let p = format!("many\\{n}");
        if i % 3 == 0 {
            v.mkdir(&p, NOW).unwrap();
        } else {
            let mut e = v.create_file(&p, 0, NOW).unwrap();
            v.write(&mut e, 0, n.as_bytes(), NOW).unwrap();
        }
        if i % 97 == 0 {
            check(&mut v, free0);
        }
    }
    let c = check(&mut v, free0);
    assert_eq!(c.files + c.dirs, 600 + 1 + 1);
    assert!(c.depth >= 2, "tree only {} levels deep", c.depth + 1);
    let many = v.lookup("many").unwrap().fnode;
    let top = v.dir_root(many).unwrap();
    assert!(!v.read_dnode(top).unwrap().leaf(), "directory did not split");
    let mut v = remount(v);
    let listed: Vec<_> = ls(&mut v, "MANY").into_iter().map(|e| e.name).collect();
    let mut sorted = names.clone();
    sorted.sort_by(|a, b| v.case.cmp(a.as_bytes(), b.as_bytes()));
    assert_eq!(listed, sorted);
    for n in names.iter().step_by(37) {
        let e = v.lookup(&format!("MANY\\{}", n.to_uppercase())).unwrap();
        assert_eq!(&e.name, n);
    }
    // Delete in random order, checking the tree as it shrinks.
    for i in (1..names.len()).rev() {
        let j = rng.next() as usize % (i + 1);
        names.swap(i, j);
    }
    for (i, n) in names.iter().enumerate() {
        let p = format!("many\\{n}");
        if v.lookup(&p).unwrap().is_dir() {
            v.rmdir(&p).unwrap();
        } else {
            v.delete(&p).unwrap();
        }
        if i % 53 == 0 {
            check(&mut v, free0);
        }
    }
    assert!(ls(&mut v, "many").is_empty());
    check(&mut v, free0);
    v.rmdir("many").unwrap();
    check(&mut v, free0);
    assert_eq!(v.info().free_sectors, free0);
    assert_eq!(v.free_dir_band_dnodes(), band_free0);
}

#[test]
fn root_directory_splits_and_collapses() {
    let mut v = fresh(16);
    let free0 = v.info().free_sectors;
    for i in 0..300 {
        v.create_file(&format!("{:03} {}", i, "n".repeat(200)), 0, NOW).unwrap();
    }
    check(&mut v, free0);
    for i in 0..300 {
        v.delete(&format!("{:03} {}", i, "n".repeat(200))).unwrap();
    }
    check(&mut v, free0);
    assert_eq!(v.info().free_sectors, free0);
    let top = v.dir_root(v.root).unwrap();
    assert!(v.read_dnode(top).unwrap().leaf());
}

#[test]
fn rename_and_move() {
    let mut v = fresh(16);
    let free0 = v.info().free_sectors;
    v.mkdir("a", NOW).unwrap();
    v.mkdir("a\\b", NOW).unwrap();
    v.mkdir("c", NOW).unwrap();
    let mut e = v.create_file("a\\b\\file.txt", 0, NOW).unwrap();
    v.write(&mut e, 0, b"data", NOW).unwrap();
    // Case-only rename.
    v.rename("a\\b\\file.txt", "a\\b\\File.TXT").unwrap();
    assert_eq!(v.lookup("a\\b\\file.txt").unwrap().name, "File.TXT");
    // Rename within the directory.
    v.rename("a\\b\\file.txt", "a\\b\\A much longer name.txt").unwrap();
    assert_eq!(v.lookup("a\\b\\file.txt").unwrap_err(), Error::NotFound);
    // Move to another directory.
    v.rename("a\\b\\a much longer name.txt", "c\\moved.txt").unwrap();
    assert_eq!(read_all(&mut v, "c\\MOVED.TXT"), b"data");
    // Moving a directory, and not into itself.
    v.rename("a\\b", "c\\b2").unwrap();
    assert_eq!(v.rename("c", "c\\b2\\c").unwrap_err(), Error::AccessDenied);
    v.create_file("c\\b2\\inner", 0, NOW).unwrap();
    assert!(v.lookup("c\\b2\\inner").is_ok());
    assert_eq!(v.rename("c\\moved.txt", "c\\b2\\inner").unwrap_err(), Error::Exists);
    // An entry renamed while "open" can still be updated.
    let mut stale = v.lookup("c\\moved.txt").unwrap();
    v.rename("c\\moved.txt", "a\\renamed.txt").unwrap();
    v.write(&mut stale, 4, b"++", NOW).unwrap();
    assert_eq!(read_all(&mut v, "a\\renamed.txt"), b"data++");
    let mut v = remount(v);
    let c = check(&mut v, free0);
    assert_eq!((c.files, c.dirs), (2, 4));
    assert_eq!(ls(&mut v, "a").len(), 1);
}

#[test]
fn disk_full_and_recovery() {
    let mut v = fresh(1);
    let free0 = v.info().free_sectors;
    let mut e = v.create_file("fill", 0, NOW).unwrap();
    let chunk = std::vec![0x5au8; 64 * 1024];
    let mut off = 0u64;
    loop {
        match v.write(&mut e, off, &chunk, NOW) {
            Ok(_) => off += chunk.len() as u64,
            Err(Error::DiskFull) => break,
            Err(x) => panic!("{x:?}"),
        }
    }
    assert!(off > 0);
    assert_eq!(v.lookup("fill").unwrap().size as u64, off);
    check(&mut v, free0);
    v.delete("fill").unwrap();
    assert_eq!(v.info().free_sectors, free0);
    check(&mut v, free0);
}

#[test]
fn extended_attributes() {
    let mut v = fresh(4);
    let e = v.create_file("withea", 0, NOW).unwrap();
    // Build an FEA list by hand: one in the F-node, one outside.
    let fea = |name: &[u8], value: &[u8]| {
        let mut b = std::vec![0u8, name.len() as u8];
        b.extend_from_slice(&(value.len() as u16).to_le_bytes());
        b.extend_from_slice(name);
        b.push(0);
        b.extend_from_slice(value);
        b
    };
    let inner = fea(b".TYPE", b"\xfd\xff\x04\x00Text");
    let outer = fea(b".LONGNAME", &[7u8; 700]);
    let sec = v.alloc_run(100, 2).unwrap().0;
    let mut buf = std::vec![0u8; 1024];
    buf[..outer.len()].copy_from_slice(&outer);
    v.write_secs(sec, &buf).unwrap();
    let mut f = v.read_fnode(e.fnode).unwrap();
    let o = layout::fnode::EA_AREA;
    f[o..o + inner.len()].copy_from_slice(&inner);
    wr16(&mut f, layout::fnode::EA_INT_SIZE, inner.len() as u16);
    wr32(&mut f, layout::fnode::EA_EXT_SIZE, outer.len() as u32);
    wr32(&mut f, layout::fnode::EA_SECTOR, sec);
    v.write_secs(e.fnode, &f).unwrap();
    let eas = v.read_eas(&e).unwrap();
    assert_eq!(eas.len(), 2);
    assert_eq!(eas[0].name, b".TYPE");
    assert_eq!(eas[1].value, std::vec![7u8; 700]);
    assert_eq!(fea2_size(&eas), 4 + 24 + (8 + 10 + 700));
    let free = v.info().free_sectors;
    v.delete("withea").unwrap();
    assert_eq!(v.info().free_sectors, free + 1 + 2);
}

fn eas_of(v: &mut Volume<Mem>, path: &str) -> Vec<Ea> {
    let e = v.lookup(path).unwrap();
    v.read_eas(&e).unwrap()
}

fn ea(name: &str, len: usize, seed: u32) -> Ea {
    Ea { flags: 0, name: name.as_bytes().to_vec(), value: pattern(len, seed) }
}

#[test]
fn write_extended_attributes() {
    let mut v = fresh(8);
    let free0 = v.info().free_sectors;
    v.mkdir("dir", NOW).unwrap();
    let mut e = v.create_file("dir\\file.txt", 0, NOW).unwrap();
    v.write(&mut e, 0, &pattern(3000, 1), NOW).unwrap();
    let e = v.lookup("dir\\file.txt").unwrap();
    // Small: inside the F-node.
    let small = std::vec![ea(".TYPE", 20, 1), Ea { flags: 0x80, name: b"CRIT".to_vec(), value: b"x".to_vec() }];
    v.write_eas(&e, &small).unwrap();
    assert_eq!(v.read_eas(&e).unwrap(), small);
    let f = v.read_fnode(e.fnode).unwrap();
    assert_eq!(rd32(&f, layout::fnode::EA_EXT_SIZE), 0);
    check(&mut v, free0);
    // Large: one run outside.
    let large = std::vec![ea(".LONGNAME", 2000, 2), ea(".ICON", 4000, 3)];
    v.write_eas(&e, &large).unwrap();
    assert_eq!(eas_of(&mut v, "dir\\file.txt"), large);
    assert_eq!(v.lookup("dir\\file.txt").unwrap().ea_size, 2 * 4 + 10 + 6 + 6000);
    check(&mut v, free0);
    // Fragmented free space forces an ALSEC tree: fill the volume, then
    // free every other small file so only small holes remain.
    for i in 0..200 {
        let mut h = v.create_file(&format!("h{i}"), 0, NOW).unwrap();
        v.write(&mut h, 0, &[1u8; 512], NOW).unwrap();
    }
    let mut fill = v.create_file("fill", 0, NOW).unwrap();
    let mut off = 0u64;
    while v.write(&mut fill, off, &[0u8; 4096], NOW).is_ok() {
        off += 4096;
    }
    while v.write(&mut fill, off, &[0u8; 512], NOW).is_ok() {
        off += 512;
    }
    for i in (0..200).step_by(2) {
        v.delete(&format!("h{i}")).unwrap();
    }
    let big = std::vec![ea("BIG", 60_000, 4)];
    let d = v.lookup("dir").unwrap();
    v.write_eas(&d, &big).unwrap();
    let f = v.read_fnode(d.fnode).unwrap();
    assert_eq!(f[layout::fnode::EA_IN_ANODE], 1);
    let a = v.read_sector(rd32(&f, layout::fnode::EA_SECTOR)).unwrap();
    std::println!("EA ALSEC flags {:#x}, {} used", a[layout::alsec::BTREE], a[layout::alsec::BTREE + 5]);
    assert_eq!(eas_of(&mut v, "dir"), big);
    check(&mut v, free0);
    v.delete("fill").unwrap();
    for i in (1..200).step_by(2) {
        v.delete(&format!("h{i}")).unwrap();
    }
    // The root directory has EAs too.
    let root = v.lookup("").unwrap();
    v.write_eas(&root, &[ea("ROOT", 10, 9)]).unwrap();
    assert_eq!(eas_of(&mut v, ""), std::vec![ea("ROOT", 10, 9)]);
    check(&mut v, free0);
    // Too large.
    assert_eq!(v.write_eas(&e, &[ea("X", 65_530, 0)]).unwrap_err(), Error::EaTooLong);
    // Survives a remount; removing and deleting frees everything.
    let mut v = remount(v);
    assert_eq!(eas_of(&mut v, "dir\\file.txt"), large);
    let e = v.lookup("dir\\file.txt").unwrap();
    v.write_eas(&e, &[]).unwrap();
    assert!(v.read_eas(&e).unwrap().is_empty());
    assert_eq!(v.lookup("dir\\file.txt").unwrap().ea_size, 0);
    check(&mut v, free0);
    v.write_eas(&e, &large).unwrap();
    v.delete("dir\\file.txt").unwrap();
    let d = v.lookup("dir").unwrap();
    v.write_eas(&d, &[ea("D", 3000, 5)]).unwrap();
    v.rmdir("dir").unwrap();
    let root = v.lookup("").unwrap();
    v.write_eas(&root, &[]).unwrap();
    check(&mut v, free0);
    assert_eq!(v.info().free_sectors, free0);
}

#[test]
fn readonly_mount() {
    let mut v = fresh(4);
    v.set_readonly(true);
    assert_eq!(v.mkdir("x", NOW).unwrap_err(), Error::ReadOnly);
    assert_eq!(v.set_label("NEW").unwrap_err(), Error::ReadOnly);
    v.set_readonly(false);
    v.set_label("New Label").unwrap();
    let v = remount(v);
    assert_eq!(&v.label, b"NEW LABEL  ");
    assert_eq!(v.info().serial.to_string(), 0x1234_5678u32.to_string());
}

/// A disk built by `cargo xtask disk --hpfs` (and possibly written to by
/// the kernel in QEMU): check its consistency if present.
#[test]
fn xtask_disk_image() {
    for name in ["hpfs.img", "h.img"] {
        let path = format!("{}/../../work/{name}", env!("CARGO_MANIFEST_DIR"));
        let Ok(img) = std::fs::read(&path) else { continue };
        let part = img[2048 * 512..].to_vec();
        let mut v = Volume::mount(Mem(RefCell::new(part))).unwrap();
        let mut c = Check::default();
        let root = v.root;
        c.dir(&mut v, root, true);
        assert_eq!(v.band.count - v.free_dir_band_dnodes(), c.band);
        let mut with_eas = Vec::new();
        let mut stack = std::vec![v.lookup("").unwrap()];
        while let Some(d) = stack.pop() {
            for e in v.read_dir(&d).unwrap() {
                if !v.read_eas(&e).unwrap().is_empty() {
                    with_eas.push(e.name.clone());
                }
                if e.is_dir() {
                    stack.push(e);
                }
            }
        }
        std::println!("{path}: {} files, {} directories, EAs on {with_eas:?}", c.files, c.dirs);
    }
}

#[test]
fn rejects_other_file_systems() {
    let dev = Mem(RefCell::new(std::vec![0u8; 1 << 20]));
    assert_eq!(Volume::mount(dev).err(), Some(Error::NotHpfs));
}

#[test]
fn chkdsk_finds_and_repairs_bitmap_damage() {
    let mut v = fresh(16);
    v.mkdir("DIR", NOW).unwrap();
    for k in 0..40 {
        let mut e = v.create_file(&std::format!("DIR\\F{k:02}.DAT"), 0, NOW).unwrap();
        v.write(&mut e, 0, &pattern(1000 + k * 700, k as u32), NOW).unwrap();
    }
    let e = v.lookup("DIR\\F03.DAT").unwrap();
    v.write_eas(&e, &[Ea { flags: 0, name: b".TYPE".to_vec(), value: pattern(900, 9) }]).unwrap();
    let r = v.check(false).unwrap();
    assert!(r.ok(), "{:?}", r.problems);
    assert_eq!((r.dirs, r.files), (2, 40));
    // A file's data sector marked free, a free sector marked used, a
    // DNODE of the band marked free, the volume dirty.
    let f10 = v.lookup("DIR\\F10.DAT").unwrap().fnode;
    let data = v.extents(f10).unwrap()[0].disk;
    v.free_run(data, 1).unwrap();
    assert!(v.is_free(data), "data {data}");
    let spare = (0..v.total).rev().find(|&s| v.is_free(s)).unwrap();
    v.extend_at(spare, 1).unwrap();
    let k = (0..v.band.count as usize).find(|&k| v.band.bits[k / 8] & (1 << (k % 8)) == 0).unwrap();
    v.band.bits[k / 8] |= 1 << (k % 8);
    let mut sp = v.read_sector(SPARE_LBA).unwrap();
    sp[sp::FLAGS] |= 1;
    v.write_secs(SPARE_LBA, &sp).unwrap();
    let r = v.check(false).unwrap();
    assert_eq!(r.problems.len(), 3, "{:?}", r.problems);
    assert!(r.was_dirty);
    let r = v.check(true).unwrap();
    assert_eq!((r.marked_used, r.freed, r.dnodes), (1, 1, 1));
    let mut v = remount(v);
    let r = v.check(false).unwrap();
    assert!(r.ok() && !r.was_dirty, "{:?}", r.problems);
    assert_eq!(read_all(&mut v, "DIR\\F39.DAT"), pattern(1000 + 39 * 700, 39));
}

#[test]
fn dirty_flag_follows_the_mount() {
    let flag = |v: &Volume<Mem>| {
        let mut b = [0u8; 512];
        v.dev.read(SPARE_LBA as u64, &mut b).unwrap();
        b[sp::FLAGS] & 1
    };
    let mut v = fresh(8);
    v.track_dirty();
    assert_eq!(flag(&v), 0);
    v.create_file("A.TXT", 0, NOW).unwrap();
    assert_eq!(flag(&v), 1);
    v.mark_clean().unwrap();
    assert_eq!(flag(&v), 0);
    // A write after shutdown sets it again.
    v.create_file("B.TXT", 0, NOW).unwrap();
    assert_eq!(flag(&v), 1);
    // Dirty at mount: only CHKDSK clears it.
    let mut w = Volume::mount(v.dev).unwrap();
    w.track_dirty();
    w.create_file("C.TXT", 0, NOW).unwrap();
    w.mark_clean().unwrap();
    assert_eq!(flag(&w), 1);
}

/// Every change, and what the cache answers against the disk.
#[test]
fn name_cache_stays_true() {
    let mut v = fresh(8);
    let mut seed = 12345u32;
    let mut rnd = move |n: u32| {
        seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
        (seed >> 8) % n
    };
    v.mkdir("D0", NOW).unwrap();
    v.mkdir("D1", NOW).unwrap();
    v.mkdir("D1\\SUB", NOW).unwrap();
    let dirs = ["", "D0\\", "D1\\", "D1\\SUB\\", "D2\\", "D2\\SUB\\"];
    let name = |d: u32, n: u32| format!("{}FILE-WITH-A-LONG-NAME-{n}.TXT", dirs[d as usize]);
    let same = |a: &Result<Entry>, b: &Result<Entry>| match (a, b) {
        (Ok(x), Ok(y)) => (x.name.as_str(), x.size, x.fnode, x.parent, x.attr, x.modified) == (y.name.as_str(), y.size, y.fnode, y.parent, y.attr, y.modified),
        (Err(x), Err(y)) => x == y,
        _ => false,
    };
    for step in 0..6000 {
        let (d, n) = (rnd(6), rnd(300));
        let p = name(d, n);
        match rnd(8) {
            0..=2 => {
                let _ = v.create_file(&p, 0, NOW + step);
            }
            3 => {
                let _ = v.delete(&p);
            }
            4 => {
                let _ = v.rename(&p, &name(rnd(6), rnd(300)));
            }
            5 => {
                if let Ok(mut e) = v.lookup(&p) {
                    let _ = v.write(&mut e, 0, &pattern(700, step), NOW + step);
                    e.modified = NOW + step;
                    let _ = v.update_entry(&e);
                }
            }
            6 => {
                // A whole directory goes elsewhere and comes back.
                let _ = if v.lookup("D1").is_ok() { v.rename("D1", "D2") } else { v.rename("D2", "D1") };
            }
            _ => {
                let _ = v.mkdir("D0\\TMP", NOW);
                let _ = v.create_file("D0\\TMP\\A", 0, NOW);
                let _ = v.lookup("D0\\TMP\\B");
                let _ = v.delete("D0\\TMP\\A");
                let _ = v.rmdir("D0\\TMP");
                assert!(v.lookup("D0\\TMP\\A").is_err());
            }
        }
        // Asked twice, so the cache has an answer to give.
        let probes: Vec<_> = (0..6).map(|_| name(rnd(6), rnd(300))).chain([p.clone(), p.to_ascii_lowercase()]).collect();
        let cached: Vec<_> = probes.iter().map(|q| { let _ = v.lookup(q); v.lookup(q) }).collect();
        v.names.borrow_mut().clear();
        for (q, c) in probes.iter().zip(&cached) {
            assert!(same(c, &v.lookup(q)), "step {step}: {q}");
        }
    }
    assert!(v.check(false).unwrap().ok());
}

/// Directories as IBM's HPFS.IFS writes them: no count in the F-node's
/// b-tree header, leftovers in the END entry (Warp 4.52's setup).
#[test]
fn ibm_directory_leftovers() {
    let mut v = fresh(8);
    v.mkdir("OS2", NOW).unwrap();
    v.create_file("OS2\\A.TXT", 0x20, NOW).unwrap();
    let d = v.lookup("OS2").unwrap();
    let mut f = v.read_fnode(d.fnode).unwrap();
    f[layout::fnode::BTREE + layout::bt::USED] = 0;
    v.write_secs(d.fnode, &f).unwrap();
    let top = v.dir_root(d.fnode).unwrap();
    let mut b = std::vec![0u8; 2048];
    v.read_secs(top, &mut b).unwrap();
    let end = rd32(&b, 4) as usize - 32;
    b[end + 3..end + 32].fill(0x6c);
    v.write_secs(top, &b).unwrap();
    let mut v = remount(v);
    assert_eq!(ls(&mut v, "OS2").len(), 1);
    v.create_file("OS2\\B.TXT", 0x20, NOW).unwrap();
    let mut v = remount(v);
    assert_eq!(ls(&mut v, "OS2").len(), 2);
}

/// `disk_runs`, as the swap file uses it: the file grown in steps beside
/// another, then written to where they say, reads back so.
#[test]
fn runs_are_where_the_data_is() {
    let mut v = fresh(32);
    let mut a = v.create_file("SWAPPER.DAT", 0, NOW).unwrap();
    let mut b = v.create_file("OTHER.DAT", 0, NOW).unwrap();
    const STEP: usize = 512 << 10;
    for k in 1..=8usize {
        v.grow_raw(&mut a, (k * STEP) as _, NOW).unwrap();
        v.write(&mut b, ((k - 1) * 5000) as _, &[0xee; 5000], NOW).unwrap();
    }
    let runs = v.disk_runs(&a).unwrap();
    assert!(runs.len() > 1);
    let mut at = 0;
    for &(off, len, disk) in &runs {
        assert_eq!((off, (len | disk) % 512), (at, 0));
        at += len;
        let n = len.min((8 * STEP) as u64 - off) as usize;
        let data: Vec<u8> = (0..n).map(|i| ((off as usize + i) / 7 + i) as u8).collect();
        v.dev.write(disk / 512, &data).unwrap();
    }
    assert!(at >= (8 * STEP) as u64);
    let mut back = std::vec![0u8; 8 * STEP];
    assert_eq!(v.read(&a, 0, &mut back).unwrap(), 8 * STEP);
    for &(off, len, _) in &runs {
        let n = len.min((8 * STEP) as u64 - off) as usize;
        assert!((0..n).all(|i| back[off as usize + i] == ((off as usize + i) / 7 + i) as u8));
    }
    let mut other = std::vec![0u8; 40000];
    assert_eq!(v.read(&b, 0, &mut other).unwrap(), 40000);
    assert!(other.iter().all(|&x| x == 0xee));
    // Smaller and larger again: the same sizes, and zeros in the new part.
    v.set_size(&mut a, STEP as _, NOW).unwrap();
    v.set_size(&mut a, (3 * STEP) as _, NOW).unwrap();
    assert_eq!(v.read(&a, 0, &mut back).unwrap(), 3 * STEP);
    assert!(back[STEP..3 * STEP].iter().all(|&x| x == 0));
}

/// The power failed after the directory was written and before the F-node
/// (seen with a database's volume): the size is beyond the sectors.
#[test]
fn size_beyond_the_sectors() {
    let make = || {
        let mut v = fresh(8);
        let mut e = v.create_file("log", 0, 1).unwrap();
        v.write(&mut e, 0, &pattern(5000, 1), 1).unwrap();
        e.size = 9000;
        v.update_entry(&e).unwrap();
        (remount(v), pattern(5120, 1))
    };
    // What there is can be read; writing goes on, at any place.
    for (at, n) in [(4000u64, 100usize), (5200, 50), (4900, 3000), (9000, 100), (12_000, 10), (0, 20_000)] {
        let (mut v, _) = make();
        let mut e = v.lookup("log").unwrap();
        let mut b = vec![0xffu8; 9000];
        assert_eq!(v.read(&e, 0, &mut b), Ok(5120));
        assert_eq!(b[..5000], pattern(5000, 1)[..]);
        assert_eq!(v.read(&e, 6000, &mut b), Ok(0));
        let mut want = b[..5120].to_vec();
        want.resize(9000.max(at as usize + n), 0);
        let data = pattern(n, 9);
        want[at as usize..at as usize + n].copy_from_slice(&data);
        assert_eq!(v.write(&mut e, at, &data, 2), Ok(n));
        let mut v = remount(v);
        assert!(read_all(&mut v, "log") == want, "{n} bytes at {at}");
        assert_eq!(v.check(false).unwrap().problems, Vec::<String>::new());
    }
    let (mut v, _) = make();
    let mut e = v.lookup("log").unwrap();
    v.set_size(&mut e, 7000, 2).unwrap();
    assert_eq!(read_all(&mut v, "log").len(), 7000);
    // CHKDSK sees it, and /F puts it right.
    let (mut v, _) = make();
    assert_eq!(v.check(true).unwrap().problems.len(), 1);
    assert_eq!(v.check(false).unwrap().problems, Vec::<String>::new());
    assert_eq!(v.lookup("log").unwrap().size, 5120);
}
