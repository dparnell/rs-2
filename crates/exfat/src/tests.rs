//! Tests on an image Linux made (testdata/linux.img.gz, see
//! testdata/mklinux.sh) and on volumes FORMAT made.

use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use core::cell::RefCell;
use std::format;

use crate::*;

pub struct Mem {
    pub data: RefCell<Vec<u8>>,
    pub ss: usize,
}

impl Mem {
    pub fn new(bytes: usize) -> Self {
        Mem { data: RefCell::new(vec![0; bytes]), ss: 512 }
    }
}

impl BlockDevice for Mem {
    fn sector_size(&self) -> usize {
        self.ss
    }
    fn sector_count(&self) -> u64 {
        (self.data.borrow().len() / self.ss) as u64
    }
    fn read(&self, lba: u64, buf: &mut [u8]) -> Result<()> {
        let o = lba as usize * self.ss;
        let d = self.data.borrow();
        if o + buf.len() > d.len() {
            return Err(Error::Io);
        }
        buf.copy_from_slice(&d[o..o + buf.len()]);
        Ok(())
    }
    fn write(&self, lba: u64, buf: &[u8]) -> Result<()> {
        let o = lba as usize * self.ss;
        let mut d = self.data.borrow_mut();
        if o + buf.len() > d.len() {
            return Err(Error::Io);
        }
        d[o..o + buf.len()].copy_from_slice(buf);
        Ok(())
    }
}

/// gunzip (one member, no extra fields).
pub fn gunzip(gz: &[u8]) -> Vec<u8> {
    assert_eq!(&gz[..3], &[0x1f, 0x8b, 8]);
    let flags = gz[3];
    let mut p = 10;
    if flags & 8 != 0 {
        while gz[p] != 0 {
            p += 1;
        }
        p += 1;
    }
    let mut out = Vec::new();
    inflate::inflate::<()>(&gz[p..], &mut |d| {
        out.extend_from_slice(d);
        Ok(())
    })
    .unwrap();
    out
}

fn linux() -> Volume<Mem> {
    let img = gunzip(include_bytes!("../testdata/linux.img.gz"));
    Volume::mount(Mem { data: RefCell::new(img), ss: 512 }).unwrap()
}

/// The numbered lines the image's files hold: `%015d\n` from `a` to `b`.
fn lines(a: u32, b: u32) -> Vec<u8> {
    (a..=b).flat_map(|i| format!("{i:015}\n").into_bytes()).collect()
}

fn read_all<D: BlockDevice>(v: &mut Volume<D>, path: &str) -> Vec<u8> {
    let e = v.lookup(path).unwrap();
    let mut b = vec![0u8; e.size as usize + 10];
    let n = v.read(&e, 0, &mut b).unwrap();
    b.truncate(n);
    b
}

#[test]
fn reads_linux_volume() {
    let mut v = linux();
    assert_eq!(v.label, "RS2EXFAT");
    let root = v.root_entry().unwrap();
    let mut names: Vec<String> = v.read_dir(&root).unwrap().into_iter().map(|e| e.name).collect();
    names.sort();
    assert_eq!(names, ["Long Directory Name With Spaces", "MiXeD.TxT", "big.bin", "empty.dat", "frag.bin", "hello.txt"]);
    assert_eq!(read_all(&mut v, "hello.txt"), b"Hello from Linux exFAT\n");
    assert_eq!(read_all(&mut v, "BIG.BIN"), lines(1, 12500));
    let f = v.lookup("frag.bin").unwrap();
    assert!(!f.data.contiguous, "frag.bin should be a FAT chain");
    assert_eq!(read_all(&mut v, "frag.bin"), lines(1, 40 * 256));
    assert_eq!(read_all(&mut v, "\\mixed.txt"), b"MixedCase");
    assert_eq!(v.lookup("empty.dat").unwrap().size, 0);
    let d = v.lookup("long directory name with spaces").unwrap();
    assert!(d.is_dir());
    assert_eq!(v.read_dir(&d).unwrap().len(), 121);
    assert_eq!(read_all(&mut v, "Long Directory Name With Spaces/file number 77 with a long name.txt"), b"file 77\n");
    // Unicode: up-cased through the volume's table.
    assert_eq!(read_all(&mut v, "Long Directory Name With Spaces\\SUB\\ÜNÏCÖDÉ NÄME €.TXT"), b"nested\n");
    assert_eq!(v.lookup("nothing.txt").unwrap_err(), Error::NotFound);
    assert_eq!(v.lookup("nothing\\x.txt").unwrap_err(), Error::PathNotFound);
    let r = v.check().unwrap();
    assert!(r.ok(), "{:?}", r.problems);
    assert_eq!(r.files, 126);
}

#[test]
fn writes_on_linux_volume() {
    let mut v = linux();
    let now = 0x5a21_6000;
    // Grow a contiguous file in pieces, past what follows it.
    let mut e = v.create_file("new file with a rather long name.dat", 0, now).unwrap();
    let data: Vec<u8> = (0..300_000u32).map(|i| (i * 7 + i / 4096) as u8).collect();
    for c in data.chunks(10_000) {
        let off = e.size;
        v.write(&mut e, off, c, now).unwrap();
    }
    assert_eq!(read_all(&mut v, "NEW FILE WITH A RATHER LONG NAME.DAT"), data);
    // Write in the middle of the fragmented one and append.
    let mut f = v.lookup("frag.bin").unwrap();
    v.write(&mut f, 5000, b"PATCHED", now).unwrap();
    let mut want = lines(1, 40 * 256);
    want[5000..5007].copy_from_slice(b"PATCHED");
    let size = f.size;
    v.write(&mut f, size, b"tail", now).unwrap();
    want.extend_from_slice(b"tail");
    assert_eq!(read_all(&mut v, "frag.bin"), want);
    // Many files in a new directory (it grows past a cluster).
    v.mkdir("Neue Ordner", now).unwrap();
    for i in 0..200 {
        let mut e = v.create_file(&format!("Neue Ordner\\Datei {i} mit langem Namen.txt"), 0, now).unwrap();
        v.write(&mut e, 0, format!("{i}").as_bytes(), now).unwrap();
    }
    assert_eq!(read_all(&mut v, "neue ordner\\DATEI 123 MIT LANGEM NAMEN.TXT"), b"123");
    // Rename across directories, delete, truncate, sparse extension.
    v.rename("hello.txt", "Neue Ordner\\Hallo.txt").unwrap();
    assert_eq!(read_all(&mut v, "neue ordner\\hallo.txt"), b"Hello from Linux exFAT\n");
    assert_eq!(v.lookup("hello.txt").unwrap_err(), Error::NotFound);
    v.rename("MiXeD.TxT", "mixed.txt").unwrap();
    assert_eq!(v.lookup("MIXED.TXT").unwrap().name, "mixed.txt");
    v.delete("big.bin").unwrap();
    let mut b = v.lookup("Neue Ordner\\Datei 5 mit langem Namen.txt").unwrap();
    v.set_size(&mut b, 100_000, now).unwrap();
    let r = read_all(&mut v, "Neue Ordner\\Datei 5 mit langem Namen.txt");
    assert_eq!(&r[..1], b"5");
    assert!(r[1..].iter().all(|&x| x == 0));
    v.write(&mut b, 50_000, b"x", now).unwrap();
    v.set_size(&mut b, 2, now).unwrap();
    assert_eq!(read_all(&mut v, "Neue Ordner\\Datei 5 mit langem Namen.txt"), b"5\0");
    assert_eq!(v.rmdir("Neue Ordner").unwrap_err(), Error::DirectoryNotEmpty);
    v.mkdir("Leer", now).unwrap();
    v.rmdir("leer").unwrap();
    v.set_label("Mein Stick").unwrap();
    let r = v.check().unwrap();
    assert!(r.ok(), "{:?}", r.problems);
    // Mounted again from the disk alone.
    let dev = v.unmount().unwrap();
    if let Ok(out) = std::env::var("EXFAT_OUT2") {
        std::fs::write(out, dev.data.borrow().as_slice()).unwrap();
    }
    let mut v = Volume::mount(dev).unwrap();
    assert!(!v.was_dirty());
    assert_eq!(v.label, "Mein Stick");
    assert_eq!(read_all(&mut v, "new file with a rather long name.dat"), data);
    assert_eq!(read_all(&mut v, "neue ordner\\DATEI 199 MIT LANGEM NAMEN.TXT"), b"199");
    let r = v.check().unwrap();
    assert!(r.ok(), "{:?}", r.problems);
}

#[test]
fn format_and_fill() {
    let dev = Mem::new(64 << 20);
    let g = format(&dev, &FormatParams { label: String::from("RS2"), serial: 0x1234_5678, ..Default::default() }).unwrap();
    assert_eq!(g.cluster_size, 4096);
    let mut v = Volume::mount(&dev).unwrap();
    assert_eq!(v.label, "RS2");
    assert_eq!(v.serial, 0x1234_5678);
    let r = v.check().unwrap();
    assert!(r.ok(), "{:?}", r.problems);
    let free0 = v.info().free_clusters;
    // Fill the root past one cluster (root grows by FAT chain).
    for i in 0..150 {
        let mut e = v.create_file(&format!("file{i:03}.txt"), 0, 0).unwrap();
        v.write(&mut e, 0, &vec![i as u8; 5000], 0).unwrap();
    }
    let root = v.root_entry().unwrap();
    assert_eq!(v.read_dir(&root).unwrap().len(), 150);
    for i in (0..150).step_by(2) {
        v.delete(&format!("FILE{i:03}.TXT")).unwrap();
    }
    // Free space is now in pieces: a big file needs a FAT chain.
    let mut e = v.create_file("big", 0, 0).unwrap();
    let big: Vec<u8> = (0..(free0 as usize - 300) * 4096).map(|i| (i / 4096) as u8 ^ i as u8).collect();
    v.write(&mut e, 0, &big, 0).unwrap();
    assert!(!e.data.contiguous);
    assert_eq!(read_all(&mut v, "big"), big);
    let mut x = v.create_file("toolarge", 0, 0).unwrap();
    assert_eq!(v.write(&mut x, 0, &vec![1u8; 2 << 20], 0).unwrap_err(), Error::DiskFull);
    let r = v.check().unwrap();
    assert!(r.ok(), "{:?}", r.problems);
    v.delete("big").unwrap();
    v.delete("toolarge").unwrap();
    for i in (1..150).step_by(2) {
        v.delete(&format!("file{i:03}.txt")).unwrap();
    }
    let rc = v.root_chain();
    let root_len = v.chain_clusters(rc).unwrap().len() as u32;
    assert_eq!(v.info().free_clusters, free0 + 1 - root_len);
    v.mark_clean().unwrap();
}

#[test]
fn repair_fixes_bitmap_and_checksums() {
    let mut v = linux();
    // A cluster marked used that nothing owns, one owned marked free, a
    // set with a bad checksum.
    let e = v.lookup("big.bin").unwrap();
    let c = v.clusters + FIRST - 1;
    v.check_writable().unwrap();
    v.mark(c, true);
    v.mark(e.data.cluster + 2, false);
    let h = v.lookup("hello.txt").unwrap();
    let s = h.slot.unwrap();
    v.dir_write(&s.dir, s.pos + 4, &[0x27]).unwrap(); // attributes, checksum not updated
    v.flush().unwrap();
    let r = v.check().unwrap();
    assert_eq!(r.problems.len(), 3, "{:?}", r.problems);
    let r = v.repair().unwrap();
    assert!(r.fixed >= 2);
    let r = v.check().unwrap();
    assert!(r.ok(), "{:?}", r.problems);
    assert_eq!(v.lookup("hello.txt").unwrap().attr, 0x27);
    assert!(!v.is_free(e.data.cluster + 2));
    assert!(v.is_free(c));
}

#[test]
fn names() {
    let mut v = linux();
    for bad in ["a*b", "a?b", "a:b", "a|b", "..", "a\"b"] {
        assert_eq!(v.create_file(bad, 0, 0).unwrap_err(), Error::InvalidName, "{bad}");
    }
    let long: String = core::iter::repeat_n('x', 255).collect();
    v.create_file(&long, 0, 0).unwrap();
    assert_eq!(v.lookup(&long.to_uppercase()).unwrap().name.len(), 255);
    let too: String = core::iter::repeat_n('x', 256).collect();
    assert_eq!(v.create_file(&too, 0, 0).unwrap_err(), Error::InvalidName);
    assert_eq!(v.create_file("HELLO.TXT", 0, 0).unwrap_err(), Error::Exists);
    // The up-case table FORMAT writes agrees with Linux's on Latin-1.
    let t = crate::upcase::Upcase::parse(&crate::upcase::generate());
    for c in 0x20u16..0x180 {
        assert_eq!(t.up(c), v.up.up(c), "{c:#x}");
    }
    let diff: Vec<u16> = (0..=0xffffu16).filter(|&c| t.up(c) != v.up.up(c)).collect();
    std::eprintln!("{} differences from Linux's table, first {:x?}", diff.len(), &diff[..diff.len().min(40)]);
}

/// For checking with Linux: `EXFAT_OUT=path cargo test -p exfat write_image`
/// leaves an image the crate formatted and filled.
#[test]
fn write_image() {
    let Ok(out) = std::env::var("EXFAT_OUT") else { return };
    let dev = Mem::new(32 << 20);
    format(&dev, &FormatParams { label: String::from("RS2MADE"), serial: 0xfeed, ..Default::default() }).unwrap();
    let mut v = Volume::mount(&dev).unwrap();
    v.mkdir("Verzeichnis mit langem Namen", 0x5a21_6000).unwrap();
    for i in 0..100 {
        let mut e = v.create_file(&format!("Verzeichnis mit langem Namen\\Datei {i}.txt"), 0, 0x5a21_6000).unwrap();
        v.write(&mut e, 0, format!("file {i}\n").as_bytes(), 0x5a21_6000).unwrap();
    }
    let mut e = v.create_file("contig.bin", 0, 0x5a21_6000).unwrap();
    v.write(&mut e, 0, &lines(1, 20000), 0x5a21_6000).unwrap();
    // Two files grown in turn: both end up as FAT chains.
    let mut a = v.create_file("a.bin", 0, 0x5a21_6000).unwrap();
    let mut b = v.create_file("b.bin", 0, 0x5a21_6000).unwrap();
    for i in 0..20 {
        let off = a.size;
        v.write(&mut a, off, &lines(i * 256 + 1, i * 256 + 256), 0x5a21_6000).unwrap();
        let off = b.size;
        v.write(&mut b, off, &lines(i * 256 + 1, i * 256 + 256), 0x5a21_6000).unwrap();
    }
    v.create_file("Grüße €.txt", 0, 0x5a21_6000).unwrap();
    v.rename("contig.bin", "Verzeichnis mit langem Namen\\moved.bin").unwrap();
    v.delete("Verzeichnis mit langem Namen\\Datei 50.txt").unwrap();
    v.unmount().unwrap();
    std::fs::write(out, dev.data.borrow().as_slice()).unwrap();
}

/// Lookups are kept until the next write (`Volume::names`): sizes,
/// new names, renames and deletes must be seen at once.
#[test]
fn kept_names_follow_changes() {
    let mut v = linux();
    let now = 0x5a21_6000;
    assert_eq!(v.lookup("kept.dat").unwrap_err(), Error::NotFound);
    let mut e = v.create_file("kept.dat", 0, now).unwrap();
    assert_eq!(v.lookup("KEPT.DAT").unwrap().size, 0);
    v.write(&mut e, 0, &[1u8; 5000], now).unwrap();
    assert_eq!(v.lookup("kept.dat").unwrap().size, 5000);
    v.set_size(&mut e, 10, now).unwrap();
    assert_eq!(v.lookup("kept.dat").unwrap().size, 10);
    v.rename("kept.dat", "moved.dat").unwrap();
    assert_eq!(v.lookup("kept.dat").unwrap_err(), Error::NotFound);
    assert_eq!(v.lookup("moved.dat").unwrap().size, 10);
    v.delete("moved.dat").unwrap();
    assert_eq!(v.lookup("moved.dat").unwrap_err(), Error::NotFound);
    v.mkdir("sub", now).unwrap();
    v.create_file("sub\\x.txt", 0, now).unwrap();
    assert!(v.lookup("SUB\\X.TXT").is_ok());
    assert!(v.check().unwrap().problems.is_empty());
}
