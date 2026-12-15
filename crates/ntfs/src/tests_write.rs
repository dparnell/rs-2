//! Writing tests, on the ntfs-3g image of `tests.rs`. Each ends with
//! [`check`]: the cluster and MFT bitmaps against what the records use,
//! and every directory's B-tree (order, depth, the files it names).
//! With `NTFS_OUT=dir`, the images are kept there for checks on Linux.

use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use core::cell::RefCell;
use core::cmp::Ordering;
use std::format;

use crate::ixwrite::{coll_cmp, Coll};
use crate::tests::{image, lines, read_all, Mem};
use crate::*;

const T: u64 = 133_500_000_000_000_000;

fn mounted() -> Volume<Mem> {
    let mut v = Volume::mount(Mem { data: RefCell::new(image()) }).unwrap();
    v.enable_write().unwrap();
    v
}

fn remount(mut v: Volume<Mem>) -> Volume<Mem> {
    v.mark_clean().unwrap();
    let d = v.dev.data.into_inner();
    let mut v = Volume::mount(Mem { data: RefCell::new(d) }).unwrap();
    v.enable_write().unwrap();
    v
}

fn keep(v: &Volume<Mem>, name: &str) {
    if let Ok(dir) = std::env::var("NTFS_OUT") {
        std::fs::write(format!("{dir}/{name}.img"), &*v.dev.data.borrow()).unwrap();
    }
}

fn bit(b: &[u8], i: u64) -> bool {
    b.get((i / 8) as usize).is_some_and(|x| x >> (i % 8) & 1 != 0)
}

/// The volume is consistent.
fn check(v: &mut Volume<Mem>) {
    let rs = v.rec_size as u64;
    let nrec = v.stream(rec::MFT, atype::DATA, &[]).unwrap().init / rs;
    let ms = v.stream(rec::MFT, atype::BITMAP, &[]).unwrap();
    let mut mbm = vec![0u8; ms.size as usize];
    v.read_stream(&ms, 0, &mut mbm).unwrap();
    let mut used = vec![false; v.clusters as usize];
    let mut dirs = Vec::new();
    for n in 0..nrec {
        let Ok(r) = v.record(n) else { continue };
        assert!(bit(&mbm, n), "record {n} in use but free in the MFT bitmap");
        if rd64(&r, 32) != 0 {
            continue;
        }
        for a in v.all_attrs(n).unwrap() {
            for run in &a.runs {
                let Some(l) = run.lcn else { continue };
                for c in l..l + run.len {
                    assert!(!used[c as usize], "cluster {c} used twice (record {n})");
                    used[c as usize] = true;
                }
            }
        }
        if rd16(&r, 22) & 2 != 0 {
            dirs.push(n);
        }
    }
    let bs = v.stream(rec::BITMAP, atype::DATA, &[]).unwrap();
    let mut bm = vec![0u8; bs.size as usize];
    v.read_stream(&bs, 0, &mut bm).unwrap();
    for c in 0..v.clusters {
        assert_eq!(bit(&bm, c), used[c as usize], "cluster {c} in the bitmap");
    }
    let free = used.iter().filter(|u| !**u).count() as u64;
    v.free = None;
    assert_eq!(v.info().unwrap().free_clusters, free);
    let i30: Vec<u16> = "$I30".encode_utf16().collect();
    for d in dirs {
        let mut ix = v.ix_load(d, &i30, Coll::FileName).unwrap();
        let mut all = Vec::new();
        v.ix_collect(&mut ix, None, &mut all, 0).unwrap();
        for w in all.windows(2) {
            assert_eq!(coll_cmp(&v.up, Coll::FileName, w[0].key(), w[1].key()), Ordering::Less, "order in directory {d}");
        }
        for e in &all {
            let m = u64::from_le_bytes(e.head);
            let n = m & REF_MASK;
            let r = v.record(n).unwrap_or_else(|_| panic!("directory {d} names free record {n}"));
            assert_eq!(rd16(&r, 16) as u64, m >> 48, "sequence number of {n} in directory {d}");
            let names: Vec<Vec<u8>> =
                v.all_attrs(n).unwrap().into_iter().filter(|a| a.ty == atype::FILE_NAME).filter_map(|a| a.value).collect();
            assert!(
                names.iter().any(|x| rd64(x, 0) & REF_MASK == d && x[64..] == e.key()[64..]),
                "directory {d} entry without a file name in record {n}"
            );
        }
        depth_check(v, &mut ix);
    }
}

/// Every leaf of an index at the same depth.
fn depth_check(v: &mut Volume<Mem>, ix: &mut crate::ixwrite::Ix) {
    fn walk(v: &mut Volume<Mem>, ix: &mut crate::ixwrite::Ix, id: Option<u64>, d: usize, leaves: &mut Vec<usize>) {
        let node = v.ix_node_pub(ix, id).unwrap();
        if node.iter().all(|e| e.sub.is_none()) {
            leaves.push(d);
        }
        for e in node {
            if !e.last {
                assert!(e.klen > 0);
            }
            if let Some(s) = e.sub {
                walk(v, ix, Some(s), d + 1, leaves);
            }
        }
    }
    let mut leaves = Vec::new();
    walk(v, ix, None, 0, &mut leaves);
    assert!(leaves.windows(2).all(|w| w[0] == w[1]), "leaves at depths {leaves:?}");
}

#[test]
fn pristine_is_consistent() {
    let mut v = mounted();
    check(&mut v);
}

#[test]
fn create_write_truncate() {
    let mut v = mounted();
    let mut e = v.create_file("new file.txt", 0, T).unwrap();
    v.write(&mut e, 0, b"hello").unwrap();
    assert_eq!(read_all(&mut v, "NEW FILE.TXT"), b"hello");
    assert_eq!(v.create_file("NEW FILE.txt", 0, T).unwrap_err(), Error::Exists);
    // Out of the record into clusters, in odd pieces.
    let big = lines(1, 20000);
    let mut b = v.create_file("big2.bin", 0, T).unwrap();
    for (i, c) in big.chunks(7777).enumerate() {
        v.write(&mut b, (i * 7777) as u64, c).unwrap();
    }
    v.update_entry(&b, T).unwrap();
    assert_eq!(read_all(&mut v, "big2.bin"), big);
    // Past the end: the gap reads as zeros.
    let mut g = v.create_file("gap.bin", 0, T).unwrap();
    v.write(&mut g, 0, b"a").unwrap();
    v.write(&mut g, 100_000, b"z").unwrap();
    let mut want = vec![0u8; 100_001];
    want[0] = b'a';
    want[100_000] = b'z';
    assert_eq!(read_all(&mut v, "gap.bin"), want);
    // Over a file ntfs-3g wrote.
    let mut bb = v.lookup("big.bin").unwrap();
    v.write(&mut bb, 5000, b"XXXX").unwrap();
    let mut old = lines(1, 18750);
    old[5000..5004].copy_from_slice(b"XXXX");
    assert_eq!(read_all(&mut v, "big.bin"), old);
    // Cut and grown again.
    v.set_size(&mut b, 1000).unwrap();
    assert_eq!(read_all(&mut v, "big2.bin"), &big[..1000]);
    v.set_size(&mut b, 9000).unwrap();
    let mut w = big[..1000].to_vec();
    w.resize(9000, 0);
    assert_eq!(read_all(&mut v, "big2.bin"), w);
    v.update_entry(&b, T).unwrap();
    // Into the hole of a sparse file.
    let mut sp = v.lookup("sparse.bin").unwrap();
    v.write(&mut sp, 50 * 4096 + 10, b"in the hole").unwrap();
    let mut spw = vec![0u8; 2_000_000];
    spw[100 * 4096..102 * 4096].copy_from_slice(&lines(1, 512));
    spw[50 * 4096 + 10..50 * 4096 + 21].copy_from_slice(b"in the hole");
    assert_eq!(read_all(&mut v, "sparse.bin"), spw);
    check(&mut v);
    let mut v = remount(v);
    assert_eq!(read_all(&mut v, "new file.txt"), b"hello");
    assert_eq!(read_all(&mut v, "big2.bin"), w);
    assert_eq!(read_all(&mut v, "gap.bin"), want);
    assert_eq!(read_all(&mut v, "sparse.bin"), spw);
    assert_eq!(read_all(&mut v, "big.bin"), old);
    let root = v.root_entry().unwrap();
    let l = v.read_dir(&root).unwrap();
    assert_eq!(l.iter().find(|e| e.name == "big2.bin").unwrap().size, 9000);
    check(&mut v);
    v.mark_clean().unwrap();
    keep(&v, "write");
}

fn many(i: usize) -> String {
    format!("many\\file number {i} with a fairly long name to fill the index blocks.txt")
}

#[test]
fn many_files() {
    let mut v = mounted();
    v.mkdir("many", T).unwrap();
    for i in 0..600 {
        let mut e = v.create_file(&many(i), 0x20, T).unwrap();
        v.write(&mut e, 0, format!("file {i}\n").as_bytes()).unwrap();
    }
    for i in 0..100 {
        v.create_file(&format!("Long Directory Name With Spaces\\extra {i}.txt"), 0, T).unwrap();
    }
    check(&mut v);
    v.mark_clean().unwrap();
    keep(&v, "many600");
    let mut v = remount(v);
    let d = v.lookup("MANY").unwrap();
    assert_eq!(v.read_dir(&d).unwrap().len(), 600);
    for i in 0..600 {
        assert_eq!(read_all(&mut v, &many(i).to_uppercase()), format!("file {i}\n").as_bytes());
    }
    let d = v.lookup("long directory name with spaces").unwrap();
    assert_eq!(v.read_dir(&d).unwrap().len(), 251);
    for i in (0..600).step_by(2) {
        v.delete(&many(i)).unwrap();
    }
    check(&mut v);
    for i in 0..600 {
        assert_eq!(v.lookup(&many(i)).is_ok(), i % 2 == 1, "{i}");
    }
    assert_eq!(v.rmdir("many").unwrap_err(), Error::DirectoryNotEmpty);
    for i in (1..600).rev().step_by(2) {
        v.delete(&many(i)).unwrap();
    }
    check(&mut v);
    v.rmdir("many").unwrap();
    assert_eq!(v.lookup("many").unwrap_err(), Error::NotFound);
    check(&mut v);
    v.mark_clean().unwrap();
    keep(&v, "many");
}

#[test]
fn rename_attributes_eas_label() {
    let mut v = mounted();
    v.mkdir("a", T).unwrap();
    v.mkdir("a\\b", T).unwrap();
    let mut f = v.create_file("a\\b\\f.txt", 0, T).unwrap();
    v.write(&mut f, 0, b"moving").unwrap();
    v.rename("a\\b\\f.txt", "g.txt").unwrap();
    assert_eq!(read_all(&mut v, "g.txt"), b"moving");
    assert_eq!(v.lookup("a\\b\\f.txt").unwrap_err(), Error::NotFound);
    v.rename("a", "A2").unwrap();
    assert_eq!(v.rename("a2", "a2\\b\\x").unwrap_err(), Error::AccessDenied);
    assert_eq!(v.rename("g.txt", "hello.txt").unwrap_err(), Error::Exists);
    v.rename("g.txt", "G.TXT").unwrap();
    let root = v.root_entry().unwrap();
    let names: Vec<String> = v.read_dir(&root).unwrap().into_iter().map(|e| e.name).collect();
    assert!(names.contains(&String::from("G.TXT")) && names.contains(&String::from("A2")));
    assert!(!names.contains(&String::from("g.txt")));
    assert_eq!(v.rmdir("a2").unwrap_err(), Error::DirectoryNotEmpty);
    // A Win32 name with its DOS name: both go.
    v.delete("longfilename.text").unwrap();
    assert_eq!(v.lookup("LONGFI~1.TEX").unwrap_err(), Error::NotFound);
    // One of 21 names of a file whose names fill several records.
    match v.delete("links\\hard link number 3 with a name long enough to fill the record quickly.txt") {
        Ok(()) | Err(Error::Unsupported) => {}
        Err(e) => panic!("{e:?}"),
    }
    assert_eq!(read_all(&mut v, "links\\target.txt"), lines(1, 1000));
    // Attributes and times.
    let mut g = v.lookup("g.txt").unwrap();
    g.attr = attr::READONLY | attr::HIDDEN;
    g.modified = T + 10_000_000;
    v.update_entry(&g, T).unwrap();
    let l = v.read_dir(&root).unwrap();
    let ge = l.iter().find(|e| e.name == "G.TXT").unwrap();
    assert_eq!(ge.attr & 0x27, 3);
    assert_eq!(ge.modified, T + 10_000_000);
    assert_eq!(v.delete("g.txt").unwrap_err(), Error::AccessDenied);
    // Extended attributes: resident, then too big for the record.
    let h = v.lookup("hello.txt").unwrap();
    let eas = [
        Ea { flags: 0, name: String::from(".LONGNAME"), value: b"\xfd\xff\x04\x00test".to_vec() },
        Ea { flags: 0x80, name: String::from("RS2.NEED"), value: b"x".to_vec() },
    ];
    v.write_eas(&h, &eas).unwrap();
    assert_eq!(v.read_eas(&h).unwrap(), eas);
    assert!(v.lookup("hello.txt").unwrap().ea_size > 0);
    let big = [Ea { flags: 0, name: String::from("BIG"), value: vec![7u8; 5000] }];
    v.write_eas(&h, &big).unwrap();
    assert_eq!(v.read_eas(&h).unwrap(), big);
    v.write_eas(&h, &[]).unwrap();
    assert!(v.read_eas(&h).unwrap().is_empty());
    assert_eq!(v.lookup("hello.txt").unwrap().ea_size, 0);
    v.write_eas(&h, &eas).unwrap();
    v.set_label("RS2 LABEL").unwrap();
    check(&mut v);
    let mut v = remount(v);
    assert_eq!(v.label, "RS2 LABEL");
    assert_eq!(read_all(&mut v, "a2\\b\\..\\..\\G.TXT"), b"moving");
    let h = v.lookup("hello.txt").unwrap();
    assert_eq!(v.read_eas(&h).unwrap(), eas);
    check(&mut v);
    v.mark_clean().unwrap();
    keep(&v, "rename");
}

#[test]
fn dirty_until_clean() {
    let mut v = mounted();
    v.create_file("x", 0, T).unwrap();
    assert!(v.is_dirty());
    let d = v.dev.data.borrow().clone();
    let mut w = Volume::mount(Mem { data: RefCell::new(d) }).unwrap();
    assert_eq!(w.enable_write().unwrap_err(), Error::ReadOnly);
    assert!(w.read_only_reason().unwrap().contains("dirty"));
    assert_eq!(w.create_file("y", 0, T).unwrap_err(), Error::ReadOnly);
    let mut v = remount(v);
    assert!(v.lookup("x").is_ok());
}

#[test]
fn lznt1_round_trip() {
    let mut seed = 12345u32;
    let mut rnd = || {
        seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12345);
        (seed >> 16) as u8
    };
    let text: Vec<u8> = b"compressible text line for the LZNT1 compressor test\n".iter().copied().cycle().take(65536).collect();
    let noise: Vec<u8> = (0..65536).map(|_| rnd()).collect();
    let mut mixed = text.clone();
    mixed[20000..30000].copy_from_slice(&noise[..10000]);
    let runs: Vec<u8> = (0..65536u32).map(|i| (i / 300) as u8).collect();
    for (name, d) in [("text", &text), ("noise", &noise), ("mixed", &mixed), ("runs", &runs), ("zeros", &vec![0u8; 65536])] {
        let c = lznt1::compress(d);
        let mut out = vec![0xaau8; d.len()];
        lznt1::decompress(&c, &mut out).unwrap();
        assert!(out == *d, "{name}");
        if name != "noise" {
            assert!(c.len() < d.len() / 2, "{name}: {} bytes", c.len());
        }
    }
}

/// The compressed clusters of a file's data.
fn stored(v: &mut Volume<Mem>, path: &str) -> u64 {
    let e = v.lookup(path).unwrap();
    let s = v.data(&e).unwrap();
    assert!(s.is_compressed(), "{path} compressed");
    s.runs.iter().filter(|r| r.lcn.is_some()).map(|r| r.len).sum()
}

#[test]
fn compressed_writes() {
    let mut v = mounted();
    let mut model = read_all(&mut v, "comp\\text.txt");
    let mut e = v.lookup("comp\\text.txt").unwrap();
    // In the middle, across a unit boundary, and past the end with a gap.
    for (off, d) in [(1000u64, &b"CHANGED"[..]), (65530, &b"across the unit boundary"[..]), (300_000, &b"after a gap"[..])] {
        v.write(&mut e, off, d).unwrap();
        let end = off as usize + d.len();
        if model.len() < end {
            model.resize(end, 0);
        }
        model[off as usize..end].copy_from_slice(d);
        assert_eq!(read_all(&mut v, "comp\\text.txt"), model);
    }
    let before = stored(&mut v, "comp\\text.txt");
    assert!(before * 4096 < model.len() as u64 / 2, "{before} clusters");
    // Cut inside a unit, grow again: the cut part reads as zeros.
    v.set_size(&mut e, 70_000).unwrap();
    model.truncate(70_000);
    assert_eq!(read_all(&mut v, "comp\\text.txt"), model);
    v.set_size(&mut e, 200_000).unwrap();
    model.resize(200_000, 0);
    assert_eq!(read_all(&mut v, "comp\\text.txt"), model);
    v.write(&mut e, 150_000, b"z").unwrap();
    model[150_000] = b'z';
    assert_eq!(read_all(&mut v, "comp\\text.txt"), model);
    v.update_entry(&e, T).unwrap();
    // New files in the compressed directory are compressed; in odd
    // pieces, out of the record.
    let text: Vec<u8> = (0..20000u32).flat_map(|i| format!("line {i} of a new compressed file\n").into_bytes()).collect();
    let mut n = v.create_file("comp\\new.txt", 0, T).unwrap();
    assert!(v.lookup("comp\\new.txt").unwrap().attr & attr::COMPRESSED != 0);
    for (i, c) in text.chunks(5000).enumerate() {
        v.write(&mut n, (i * 5000) as u64, c).unwrap();
    }
    v.update_entry(&n, T).unwrap();
    assert_eq!(read_all(&mut v, "comp\\new.txt"), text);
    assert!(stored(&mut v, "comp\\new.txt") * 4096 < text.len() as u64 / 2);
    // Incompressible data is stored as it is, zeros not at all.
    let mut seed = 7u32;
    let noise: Vec<u8> = (0..100_000)
        .map(|_| {
            seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12345);
            (seed >> 16) as u8
        })
        .collect();
    let mut z = v.create_file("comp\\noise.bin", 0, T).unwrap();
    v.write(&mut z, 0, &noise).unwrap();
    v.write(&mut z, 500_000, &[0u8; 70_000]).unwrap();
    let mut nz = noise.clone();
    nz.resize(570_000, 0);
    assert_eq!(read_all(&mut v, "comp\\noise.bin"), nz);
    // The first unit is all noise (16 clusters as they are); the second
    // is noise then zeros (compressed); the one at 500000 is zeros.
    let st = stored(&mut v, "comp\\noise.bin");
    assert!(st > 16 && st < 32, "{st}");
    v.mkdir("comp\\sub", T).unwrap();
    assert!(v.lookup("comp\\sub").unwrap().attr & attr::COMPRESSED != 0);
    v.delete("comp\\noise.bin").unwrap();
    check(&mut v);
    let mut v = remount(v);
    assert_eq!(read_all(&mut v, "comp\\text.txt"), model);
    assert_eq!(read_all(&mut v, "comp\\new.txt"), text);
    check(&mut v);
    v.mark_clean().unwrap();
    keep(&v, "comp");
}
