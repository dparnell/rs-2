//! Log replay against volumes "crashed" with a log written as JFS's log
//! manager writes it: a clean volume A is changed into B by the crate;
//! the crashed image keeps A's metadata (and its maps), has B's file
//! data, and carries B's metadata changes as committed after-images in
//! the log, among records replay must not apply. Mounting it must give
//! B's tree and a clean volume.

extern crate std;

use core::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::format;
use std::string::String;
use std::vec;
use std::vec::Vec;

use crate::layout::*;
use crate::logredo::writer::LogWriter;
use crate::tests::{ok, pattern, populate, Mem, NOW};
use crate::*;

#[derive(Clone, Copy, PartialEq, Debug)]
enum K {
    Inode,
    Dtree,
    Xtree,
    Ait,
    /// Maps and other copies replay leaves alone.
    Keep,
}

/// What each metadata block of a volume is.
fn classify(v: &mut Volume<Mem>) -> BTreeMap<u64, K> {
    let mut m = BTreeMap::new();
    let put = |m: &mut BTreeMap<u64, K>, a: u64, n: u64, k: K| {
        for b in a..a + n {
            m.insert(b, k);
        }
    };
    for x in v.bmap.file.clone() {
        put(&mut m, x.addr, x.len as u64, K::Keep);
    }
    let fsi = v.fsi.clone();
    let (ix, ip) = v.xt_load(&fsi).unwrap();
    for x in ix {
        put(&mut m, x.addr, x.len as u64, K::Keep);
    }
    for p in ip {
        put(&mut m, p.addr, p.len as u64, K::Keep);
    }
    let l2 = v.l2bsize;
    put(&mut m, 0, AGGR_RSVD_BYTES >> l2, K::Keep);
    put(&mut m, AITBL_OFF >> l2, (INODE_EXTENT_SIZE >> l2) as u64, K::Ait);
    put(&mut m, v.ait2, (INODE_EXTENT_SIZE >> l2) as u64, K::Keep);
    let aim2 = Pxd::read(&v.sb, sb::AIM2);
    put(&mut m, aim2.addr, aim2.len as u64, K::Keep);
    for n in 0..v.iag_count() {
        let p = v.iag_read(n).unwrap();
        for e in 0..EXTSPERIAG as usize {
            let x = Pxd::read(&p, iag::INOEXT + 8 * e);
            if x.addr != 0 {
                put(&mut m, x.addr, x.len as u64, K::Inode);
            }
        }
    }
    let mut stack = vec![ROOT_I];
    while let Some(ino) = stack.pop() {
        let i = v.read_inode(ino).unwrap();
        if i.is_dir() {
            for p in v.dt_pages(&i).unwrap() {
                put(&mut m, p.addr, p.len as u64, K::Dtree);
            }
            for (_, c) in v.dt_list(&i).unwrap() {
                stack.push(c);
            }
        } else {
            for p in v.xt_load(&i).unwrap().1 {
                put(&mut m, p.addr, p.len as u64, K::Xtree);
            }
        }
    }
    m
}

/// Runs of changed `line`-byte lines of `b` against `a` in `from..to`:
/// (offset in lines from `base`, bytes).
fn runs(a: &[u8], b: &[u8], line: usize, from: usize, to: usize, base: usize, skip: &BTreeSet<usize>) -> Vec<(u16, Vec<u8>)> {
    let mut out: Vec<(u16, Vec<u8>)> = Vec::new();
    let mut o = from;
    let mut open = false;
    while o < to {
        let changed = !skip.contains(&(o / line)) && a[o..o + line] != b[o..o + line];
        if changed {
            if open {
                out.last_mut().unwrap().1.extend_from_slice(&b[o..o + line]);
            } else {
                out.push((((o - base) / line) as u16, b[o..o + line].to_vec()));
                open = true;
            }
        } else {
            open = false;
        }
        o += line;
    }
    out
}

fn lrd(ty: u16, tid: u32, fileset: u32, ino: u32, pt: u16, l2: u16, pxd: Pxd) -> [u8; LOGRDSIZE] {
    let mut r = [0u8; LOGRDSIZE];
    wr32(&mut r, lrd::LOGTID, tid);
    wr16(&mut r, lrd::TYPE, ty);
    wr32(&mut r, lrd::FILESET, fileset);
    wr32(&mut r, lrd::INODE, ino);
    wr16(&mut r, lrd::PTYPE, pt);
    wr16(&mut r, lrd::L2LINESIZE, l2);
    pxd.write(&mut r, lrd::PXD);
    r
}

struct Crash {
    w: LogWriter,
    tid: u32,
    rnd: crate::tests::Lcg,
}

impl Crash {
    /// One committed transaction with these records (split into records
    /// of at most 4 KB of data, as JFS's records are).
    fn commit(&mut self, recs: &[([u8; LOGRDSIZE], Vec<(u16, Vec<u8>, u32)>)]) -> u32 {
        self.tid += 1;
        let mut first = None;
        for (r, vecs) in recs {
            let mut r = *r;
            wr32(&mut r, lrd::LOGTID, self.tid);
            let mut pieces: Vec<(u16, &[u8], u32)> = Vec::new();
            for (o, d, l2) in vecs {
                let line = 1usize << l2;
                for (k, c) in d.chunks((2048 / line).max(1) * line).enumerate() {
                    pieces.push((o + (k * 2048 / line) as u16, c, *l2));
                }
            }
            let mut start = 0;
            loop {
                let mut end = start;
                let mut len = 0;
                while end < pieces.len() && len + pieces[end].1.len() + 4 <= 4096 {
                    len += pieces[end].1.len() + 4;
                    end += 1;
                }
                let a = self.w.record(&r, &pieces[start..end]);
                first.get_or_insert(a);
                start = end;
                if start >= pieces.len() {
                    break;
                }
            }
        }
        let c = lrd(logrec::COMMIT, self.tid, 0, 0, 0, 0, Pxd::default());
        self.w.record(&c, &[]);
        first.unwrap_or(0)
    }

    fn junk(&mut self, vecs: &[(u16, Vec<u8>, u32)]) -> Vec<(u16, Vec<u8>, u32)> {
        vecs.iter().map(|(o, d, l2)| (*o, d.iter().map(|_| (self.rnd.next() | 1) as u8).collect(), *l2)).collect()
    }
}

/// Every directory page's free list holds exactly the slots no entry
/// uses.
fn free_lists_right(v: &mut Volume<Mem>) {
    let mut stack = vec![ROOT_I];
    while let Some(ino) = stack.pop() {
        let i = v.read_inode(ino).unwrap();
        if !i.is_dir() {
            continue;
        }
        let mut areas = vec![(i.b[di::ROOT..di::ROOT + 288].to_vec(), 9usize, 24usize, 0usize, 0usize)];
        for p in v.dt_pages(&i).unwrap() {
            let b = v.read_blocks(p.addr, p.len).unwrap();
            let (m, si) = (b[20] as usize, b[21] as usize);
            areas.push((b, m, si * 32, si, m.div_ceil(32)));
        }
        for (b, n, stbl, si, ns) in areas {
            let mut used = vec![false; n];
            used[0] = true;
            for s in si..si + ns {
                if si > 0 {
                    used[s] = true;
                }
            }
            let leaf = b[16] & bt::LEAF != 0;
            for k in 0..b[17] as usize {
                let mut s = b[stbl + k] as i8;
                let mut first = true;
                while s != -1 {
                    assert!(!used[s as usize], "dir {ino}: slot {s} twice");
                    used[s as usize] = true;
                    s = b[s as usize * 32 + if first { if leaf { 4 } else { 8 } } else { 0 }] as i8;
                    first = false;
                }
            }
            let mut free = Vec::new();
            let mut s = b[19] as i8;
            while s != -1 {
                free.push(s as usize);
                s = b[s as usize * 32] as i8;
                assert!(free.len() <= n);
            }
            free.sort();
            let want: Vec<usize> = (0..n).filter(|&s| !used[s]).collect();
            assert_eq!(free, want, "dir {ino}: free list");
            assert_eq!(b[18] as usize, want.len(), "dir {ino}: free count");
        }
        for (_, c) in v.dt_list(&i).unwrap() {
            stack.push(c);
        }
    }
}

/// The tree: paths, attributes, sizes, contents and EAs.
fn snapshot(v: &mut Volume<Mem>) -> Vec<String> {
    let mut out = Vec::new();
    let mut stack = vec![(String::new(), v.root_entry().unwrap())];
    while let Some((path, d)) = stack.pop() {
        for e in v.read_dir(&d).unwrap() {
            let p = format!("{path}\\{}", e.name);
            let mut b = vec![0u8; e.size as usize];
            if !e.is_dir() {
                v.read(&e, 0, &mut b).unwrap();
            }
            let sum = b.iter().fold(0u64, |h, &x| h.wrapping_mul(31).wrapping_add(x as u64));
            let eas = v.read_eas(&e).unwrap();
            out.push(format!("{p} {:#x} {} {sum:x} {:?}", e.attr, e.size, eas.iter().map(|x| (x.name.clone(), x.value.len())).collect::<Vec<_>>()));
            if e.is_dir() {
                stack.push((p, e));
            }
        }
    }
    out.sort();
    out
}

fn volume(log_size: u64) -> Vec<u8> {
    let dev = Mem(RefCell::new(vec![0u8; 64 << 20]));
    format(&dev, &FormatParams { label: "CRASH", serial: 1, now: NOW, log_size, ..Default::default() }).unwrap();
    let mut v = Volume::mount(dev).unwrap();
    populate(&mut v);
    // A fragmented file (xtree pages) the crashed session deletes.
    let mut a = v.create_file("OLD.FRAG", 0, NOW).unwrap();
    let mut b = v.create_file("OLD.KEEP", 0, NOW).unwrap();
    for k in 0..200u64 {
        v.write(&mut a, k * 4096, &pattern(4096, k + 7), NOW).unwrap();
        v.write(&mut b, k * 4096, &pattern(4096, k + 8), NOW).unwrap();
    }
    v.unmount().unwrap().0.into_inner()
}

/// Changes made in the "crashed" session.
fn change(v: &mut Volume<Mem>, many: bool) {
    v.mkdir("NEW", NOW).unwrap();
    v.mkdir("NEW\\Deeper Directory With A Long Name", NOW).unwrap();
    let mut e = v.create_file("NEW\\Deeper Directory With A Long Name\\notes.txt", 0, NOW).unwrap();
    v.write(&mut e, 0, &pattern(20_000, 4), NOW).unwrap();
    v.write_eas(&e, &[Ea { flags: 0, name: b".SUBJECT".to_vec(), value: b"crash".to_vec() }]).unwrap();
    v.delete("README.TXT").unwrap();
    v.delete("OLD.FRAG").unwrap();
    v.rename("OS2\\CONFIG.SYS", "NEW\\CONFIG.SYS").unwrap();
    let n = if many { 600 } else { 120 };
    for k in (0..2000).step_by(2000 / n) {
        v.delete(&format!("BIGDIR\\FILE{k:04}.TXT")).unwrap();
    }
    for k in 0..n {
        let mut e = v.create_file(&format!("BIGDIR\\Added file number {k}.dat"), 0, NOW).unwrap();
        if k % 10 == 0 {
            v.write(&mut e, 0, &pattern(5000 + k, k as u64), NOW).unwrap();
        }
    }
    // A fragmented file: xtree pages.
    let mut a = v.create_file("NEW\\FRAG.BIN", 0, NOW).unwrap();
    let mut filler = v.create_file("NEW\\FILLER.BIN", 0, NOW).unwrap();
    for k in 0..300u64 {
        v.write(&mut a, k * 4096, &pattern(4096, k), NOW).unwrap();
        v.write(&mut filler, k * 4096, &pattern(4096, k + 1000), NOW).unwrap();
    }
    v.delete("NEW\\FILLER.BIN").unwrap();
    // Its blocks (xtree pages among them) become another file's data.
    let mut r = v.create_file("NEW\\REUSE.BIN", 0, NOW).unwrap();
    v.write(&mut r, 0, &pattern(4 << 20, 9), NOW).unwrap();
}

/// The crashed image, the tree it should come back as, and inodes
/// deleted with the tree roots they should keep.
type Crashed = (Vec<u8>, Vec<String>, Vec<(u32, Vec<u8>)>);

fn crashed(log_size: u64, many: bool, wrap: bool) -> Crashed {
    let a0 = volume(log_size);
    let mut va = Volume::mount(Mem(RefCell::new(a0.clone()))).unwrap();
    assert_eq!(va.bsize, 4096);
    let ka = classify(&mut va);
    let mut vb = Volume::mount(Mem(RefCell::new(a0.clone()))).unwrap();
    change(&mut vb, many);
    vb.flush().unwrap();
    let kb = classify(&mut vb);
    let expect = snapshot(&mut vb);
    // Inodes free after the changes have no links (as JFS logs them).
    let mut free_inos = BTreeSet::new();
    for n in 0..vb.iag_count() {
        for ino in n * INOSPERIAG..(n + 1) * INOSPERIAG {
            if ino >= FIRST_FREE_I && !vb.inode_used(ino).unwrap() {
                free_inos.insert(ino);
            }
        }
    }
    let b = vb.unmount().unwrap().0.into_inner();

    let mut c = a0.clone();
    let lp = Pxd::read(&c[SUPER1_OFF as usize..], sb::LOGPXD);
    let lbase = (lp.addr * 4096) as usize;
    let lend = lbase + lp.len as usize * 4096;
    let mut cr = Crash { w: LogWriter::open(&c[lbase..lend]), tid: 100, rnd: crate::tests::Lcg(77) };
    let mut real: Vec<Vec<([u8; LOGRDSIZE], Vec<(u16, Vec<u8>, u32)>)>> = Vec::new();
    let mut late: Vec<([u8; LOGRDSIZE], Vec<(u16, Vec<u8>, u32)>)> = Vec::new();
    let mut deleted: Vec<(u32, Vec<u8>)> = Vec::new();
    let nblocks = (c.len() / 4096) as u64;
    for blk in 0..nblocks {
        let r = blk as usize * 4096..blk as usize * 4096 + 4096;
        if r.start >= lbase && r.start < lend {
            continue;
        }
        let (pa, pb) = (&a0[r.clone()], &b[r.clone()]);
        let kind = kb.get(&blk).copied();
        let pxd = Pxd::new(blk, 1);
        let none = BTreeSet::new();
        match kind {
            Some(K::Keep) => {}
            Some(K::Inode) | Some(K::Ait) => {
                let ait = kind == Some(K::Ait);
                let mut pb = pb.to_vec();
                for k in 0..8 {
                    let o = k * DISIZE;
                    let num = rd32(&pb, o + di::NUMBER);
                    if !ait && free_inos.contains(&num) {
                        wr32(&mut pb, o + di::NLINK, 0);
                    }
                    if pa[o..o + DISIZE] == pb[o..o + DISIZE] {
                        continue;
                    }
                    let (fs, imino) = if ait { (AGGREGATE_I, AGGREGATE_I) } else { (FILESYSTEM_I, FILESYSTEM_I) };
                    let inode: Vec<(u16, Vec<u8>, u32)> =
                        runs(pa, &pb, 128, o, o + DISIZE, 0, &none).into_iter().map(|(x, d)| (x, d, 7)).collect();
                    let mut recs = vec![(lrd(logrec::REDOPAGE, 0, fs, imino, logpt::INODE, 7, pxd), inode.clone())];
                    // The tree root again, as its own lines.
                    let dir = rd32(&pb, o + di::MODE) & mode::IFMT == mode::IFDIR;
                    let (pt, l2) = if dir { (logpt::BTROOT | logpt::DTREE, 5) } else { (logpt::BTROOT | logpt::XTREE, 4) };
                    let root: Vec<(u16, Vec<u8>, u32)> = runs(pa, &pb, 1 << l2, o + di::ROOT, o + DISIZE, o + di::ROOT, &none)
                        .into_iter()
                        .map(|(x, d)| (x, d, l2))
                        .collect();
                    if !root.is_empty() && !ait {
                        recs.push((lrd(logrec::REDOPAGE, 0, fs, num, pt, l2 as u16, pxd), root));
                    }
                    // An older image of the same lines, overtaken.
                    let j = cr.junk(&inode);
                    real.push(vec![(lrd(logrec::REDOPAGE, 0, fs, imino, logpt::INODE, 7, pxd), j)]);
                    // A file deleted: an older image of its tree root is
                    // passed over (the inode's newest image has no links).
                    if !ait && free_inos.contains(&num) && rd32(pa, o + di::NUMBER) == num && rd32(pa, o + di::NLINK) != 0 {
                        let j = cr.junk(&[(0, vec![0; DISIZE - di::ROOT], 4)]);
                        real.push(vec![(lrd(logrec::REDOPAGE, 0, fs, num, logpt::BTROOT | logpt::XTREE, 4, pxd), j)]);
                        deleted.push((num, pb[o + di::ROOT..o + DISIZE].to_vec()));
                    }
                    late.extend(recs);
                }
            }
            Some(K::Dtree) | Some(K::Xtree) => {
                let new = ka.get(&blk) != kind.as_ref();
                let (pt, l2) = if kind == Some(K::Dtree) { (logpt::DTREE, 5) } else { (logpt::XTREE, 4) };
                // A new directory page: only the slots in use are logged
                // (the free list is rebuilt), over whatever was there.
                let mut skip = BTreeSet::new();
                if new && pt == logpt::DTREE {
                    let mut s = pb[19] as i8;
                    while s != -1 {
                        skip.insert(s as usize);
                        s = pb[s as usize * 32] as i8;
                    }
                    let blk_junk = pattern(4096, blk);
                    c[r.clone()].copy_from_slice(&blk_junk);
                }
                let base = &c[r.clone()].to_vec();
                let v: Vec<(u16, Vec<u8>, u32)> =
                    runs(base, pb, 1 << l2, 0, 4096, 0, &skip).into_iter().map(|(x, d)| (x, d, l2)).collect();
                if v.is_empty() {
                    continue;
                }
                let pt = if new { pt | logpt::NEW } else { pt };
                real.push(vec![(lrd(logrec::REDOPAGE, 0, FILESYSTEM_I, 0, pt, l2 as u16, pxd), v)]);
            }
            None => {
                // File data (written before the commit), or a page freed.
                if let Some(&k) = ka.get(&blk) {
                    if matches!(k, K::Dtree | K::Xtree) {
                        let pt = if k == K::Dtree { logpt::DTREE } else { logpt::XTREE };
                        let j = cr.junk(&[(0, vec![0; 4096], 5)]);
                        real.insert(0, vec![(lrd(logrec::REDOPAGE, 0, FILESYSTEM_I, 0, pt, 5, pxd), j)]);
                        late.push((lrd(logrec::NOREDOPAGE, 0, FILESYSTEM_I, 0, pt, 0, pxd), Vec::new()));
                    }
                }
                c[r.clone()].copy_from_slice(pb);
            }
        }
    }
    // The log: wrapped round by records before the sync point, junk
    // that is before it, the changes (older images first), a sync point
    // naming the first change, an uncommitted transaction last.
    if wrap {
        let filler = pattern(3000, 5);
        while cr.w.page < cr.w.size - 40 {
            cr.commit(&[(lrd(logrec::REDOPAGE, 0, FILESYSTEM_I, 0, logpt::DATA, 4, Pxd::new(3, 1)), vec![(0, filler.clone(), 4)])]);
        }
    }
    let sp = lrd(logrec::SYNCPT, 0, 0, 0, 0, 0, Pxd::default());
    cr.w.record(&sp, &[]);
    // Committed but before the sync point: must not be applied.
    let root_page = Pxd::new(AITBL_OFF / 4096, 1);
    cr.commit(&[(lrd(logrec::REDOPAGE, 0, AGGREGATE_I, AGGREGATE_I, logpt::INODE, 7, root_page), vec![(0, vec![0x5a; 4096], 7)])]);
    let mut first = 0;
    for (k, t) in real.iter().enumerate() {
        let a = cr.commit(t);
        if k == 0 {
            first = a;
        }
    }
    let mut sp = lrd(logrec::SYNCPT, 0, 0, 0, 0, 0, Pxd::default());
    wr32(&mut sp, lrd::SYNC, first);
    cr.w.record(&sp, &[]);
    for chunk in late.chunks(3) {
        cr.commit(chunk);
    }
    // Not committed.
    cr.tid += 1;
    let mut r = lrd(logrec::REDOPAGE, cr.tid, FILESYSTEM_I, FILESYSTEM_I, logpt::INODE, 7, root_page);
    wr32(&mut r, lrd::LOGTID, cr.tid);
    cr.w.record(&r, &[(0, &[0xa5u8; 2048][..], 7)]);
    c[lbase..lend].copy_from_slice(&cr.w.bytes());
    // In use, the volume mounted.
    wr32(&mut c[lbase + 4096..], logsup::STATE, LOGMOUNT);
    for s in [SUPER1_OFF, SUPER2_OFF] {
        wr32(&mut c[s as usize..], sb::STATE, state::MOUNT);
    }

    (c, expect, deleted)
}

/// Build the crashed image, mount it, compare with the expected tree.
/// The primary and secondary aggregate inode tables of an image.
fn aits(img: &[u8]) -> (Vec<u8>, Vec<u8>) {
    let sb = &img[SUPER1_OFF as usize..SUPER1_OFF as usize + 4096];
    let (w0, w1) = (rd32(sb, sb::AIT2), rd32(sb, sb::AIT2 + 4));
    let at = ((((w0 >> 24) as u64) << 32 | w1 as u64) << rd16(sb, sb::L2BSIZE)) as usize;
    let p = AITBL_OFF as usize;
    (img[p..p + 32 * DISIZE].to_vec(), img[at..at + 32 * DISIZE].to_vec())
}

fn crash_and_replay(log_size: u64, many: bool, wrap: bool) {
    let (c, expect, deleted) = crashed(log_size, many, wrap);
    let (_, ait2) = aits(&c);
    let mut v = Volume::mount(Mem(RefCell::new(c))).unwrap();
    let rp = v.replayed().expect("replayed").clone();
    std::println!("{rp:?}");
    assert!(!v.is_readonly());
    assert!(rp.applied > 0);
    // Across the end of the ring: the sync point is above the end.
    assert_eq!(wrap, rp.sync > rp.end);
    ok(&mut v);
    free_lists_right(&mut v);
    assert_eq!(snapshot(&mut v), expect);
    assert!(!deleted.is_empty());
    for (ino, root) in &deleted {
        assert_eq!(&v.read_inode(*ino).unwrap().b[di::ROOT..], &root[..], "deleted inode {ino}");
    }
    // Writable, and clean after another mount.
    let mut e = v.create_file("AFTER.TXT", 0, NOW).unwrap();
    v.write(&mut e, 0, b"after", NOW).unwrap();
    // The secondary aggregate inode table: the same aggregate inodes,
    // the aggregate inode map's own copy kept.
    let m = v.unmount().unwrap();
    let (p, s) = aits(&m.0.borrow());
    let at = |t: &[u8], ino: usize| t[ino * DISIZE..(ino + 1) * DISIZE].to_vec();
    assert_eq!(at(&s, AGGREGATE_I as usize), at(&ait2, AGGREGATE_I as usize));
    for ino in [BMAP_I, LOG_I, BADBLOCK_I, FILESYSTEM_I] {
        let (mut a, mut b) = (at(&p, ino as usize), at(&s, ino as usize));
        a[di::IXPXD..di::IXPXD + 8].fill(0);
        b[di::IXPXD..di::IXPXD + 8].fill(0);
        assert!(a == b, "secondary aggregate inode {ino}");
    }
    let mut v = Volume::mount(m).unwrap();
    assert!(v.replayed().is_none() && !v.is_readonly());
    ok(&mut v);
}

#[test]
fn replay_restores_committed_changes() {
    crash_and_replay(4 << 20, false, false);
}

#[test]
fn replay_across_the_end_of_the_ring() {
    crash_and_replay(4 << 20, true, true);
}

/// A crashed volume for trying replay in rs2 itself:
/// JFS_IMAGE=path cargo test -p jfs make_crashed_image -- --ignored
#[test]
#[ignore]
fn make_crashed_image() {
    let (c, expect, _) = crashed(4 << 20, true, true);
    let path = std::env::var("JFS_IMAGE").unwrap();
    std::fs::write(&path, c).unwrap();
    std::fs::write(format!("{path}.txt"), expect.join("\n")).unwrap();
}

/// Replay a volume another system left with its log in use, check it and
/// copy its tree out:
/// JFS_IN=img JFS_OUT=dir cargo test -p jfs replay_foreign -- --ignored --nocapture
#[test]
#[ignore]
fn replay_foreign() {
    let data = std::fs::read(std::env::var("JFS_IN").unwrap()).unwrap();
    let mut v = Volume::mount(Mem(RefCell::new(data))).unwrap();
    std::println!("replayed {:?} readonly {}", v.replayed(), v.is_readonly());
    let r = v.check().unwrap();
    std::println!("check: {} files {} dirs, problems {:#?}", r.files, r.dirs, r.problems);
    let out = std::path::PathBuf::from(std::env::var("JFS_OUT").unwrap());
    let mut stack = vec![(out.clone(), v.root_entry().unwrap())];
    while let Some((dir, d)) = stack.pop() {
        std::fs::create_dir_all(&dir).unwrap();
        for e in v.read_dir(&d).unwrap() {
            let p = dir.join(&e.name);
            for ea in v.read_eas(&e).unwrap() {
                std::println!("EA {:?} {} = {} bytes", p.strip_prefix(&out).unwrap(), String::from_utf8_lossy(&ea.name), ea.value.len());
            }
            if e.is_dir() {
                stack.push((p, e));
            } else {
                let mut b = vec![0u8; e.size as usize];
                v.read(&e, 0, &mut b).unwrap();
                std::fs::write(&p, b).unwrap();
            }
        }
    }
    if let Ok(img) = std::env::var("JFS_IMG_OUT") {
        std::fs::write(img, v.unmount().unwrap().0.into_inner()).unwrap();
    }
}
