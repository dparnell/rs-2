//! Tests on an image Linux's ntfs-3g made (testdata/linux.img.gz, see
//! testdata/mklinux.sh).

use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use core::cell::RefCell;
use std::format;

use crate::*;

pub struct Mem {
    pub data: RefCell<Vec<u8>>,
}

impl BlockDevice for Mem {
    fn sector_size(&self) -> usize {
        512
    }
    fn sector_count(&self) -> u64 {
        (self.data.borrow().len() / 512) as u64
    }
    fn read(&self, lba: u64, buf: &mut [u8]) -> Result<()> {
        let o = lba as usize * 512;
        let d = self.data.borrow();
        if o + buf.len() > d.len() {
            return Err(Error::Io);
        }
        buf.copy_from_slice(&d[o..o + buf.len()]);
        Ok(())
    }
    fn write(&self, lba: u64, buf: &[u8]) -> Result<()> {
        let o = lba as usize * 512;
        let mut d = self.data.borrow_mut();
        if o + buf.len() > d.len() {
            return Err(Error::Io);
        }
        d[o..o + buf.len()].copy_from_slice(buf);
        Ok(())
    }
}

fn gunzip(gz: &[u8]) -> Vec<u8> {
    assert_eq!(&gz[..3], &[0x1f, 0x8b, 8]);
    let mut p = 10;
    if gz[3] & 8 != 0 {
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

pub fn image() -> Vec<u8> {
    gunzip(include_bytes!("../testdata/linux.img.gz"))
}

fn linux() -> Volume<Mem> {
    Volume::mount(Mem { data: RefCell::new(image()) }).unwrap()
}

pub fn lines(a: u32, b: u32) -> Vec<u8> {
    (a..=b).flat_map(|i| format!("{i:015}\n").into_bytes()).collect()
}

pub fn read_all(v: &mut Volume<Mem>, path: &str) -> Vec<u8> {
    let e = v.lookup(path).unwrap();
    let s = v.data(&e).unwrap();
    let mut b = vec![0u8; s.size as usize + 10];
    // In odd pieces, to cross runs and compression units.
    let mut off = 0;
    loop {
        let end = (off + 7777).min(b.len());
        let n = v.read_stream(&s, off as u64, &mut b[off..end]).unwrap();
        if n == 0 {
            break;
        }
        off += n;
    }
    b.truncate(off);
    b
}

#[test]
fn reads_linux_volume() {
    let mut v = linux();
    assert_eq!(v.label, "RS2NTFS");
    let root = v.root_entry().unwrap();
    let mut names: Vec<String> = v.read_dir(&root).unwrap().into_iter().map(|e| e.name).collect();
    names.sort();
    assert_eq!(
        names,
        [
            "Long Directory Name With Spaces", "MiXeD.TxT", "big.bin", "comp", "ea.txt", "empty.dat", "enc.txt", "frag.bin",
            "frag2.bin", "hello.txt", "hidden.txt", "links", "longfilename.text", "sparse.bin"
        ]
    );
    assert_eq!(read_all(&mut v, "hello.txt"), b"Hello from Linux NTFS\n");
    assert_eq!(read_all(&mut v, "BIG.BIN"), lines(1, 18750));
    assert_eq!(read_all(&mut v, "frag.bin"), lines(1, 30 * 256));
    let mut f2 = Vec::new();
    for i in 1..=300 {
        f2.extend(lines(i, i));
        f2.extend(b"y\n".repeat(2040));
    }
    assert_eq!(read_all(&mut v, "frag2.bin"), f2);
    let mut sp = vec![0u8; 2_000_000];
    sp[100 * 4096..102 * 4096].copy_from_slice(&lines(1, 512));
    assert_eq!(read_all(&mut v, "sparse.bin"), sp);
    let mut text: Vec<u8> = Vec::new();
    while text.len() < 200_000 {
        text.extend_from_slice(b"compressible text line for NTFS LZNT1 compression test\n");
    }
    text.truncate(200_000);
    text.extend(lines(1, 1250));
    let c = v.lookup("comp\\text.txt").unwrap();
    assert!(v.data(&c).unwrap().is_compressed());
    assert_eq!(read_all(&mut v, "COMP\\TEXT.TXT"), text);
    assert_eq!(read_all(&mut v, "mixed.txt"), b"MixedCase");
    assert_eq!(v.lookup("empty.dat").unwrap().size, 0);
    assert_eq!(read_all(&mut v, "empty.dat"), b"");
    assert_eq!(v.lookup("hidden.txt").unwrap().attr & 0x27, 0x22);
    // The DOS name opens the file, but is not listed.
    let l = v.lookup("LONGFI~1.TEX").unwrap();
    assert_eq!(l.name, "longfilename.text");
    assert_eq!(read_all(&mut v, "longfi~1.tex"), b"short\n");
    let d = v.lookup("long directory name with spaces").unwrap();
    assert!(d.is_dir());
    let list = v.read_dir(&d).unwrap();
    assert_eq!(list.len(), 151);
    // Every name in the big directory is found through the B-tree.
    for e in &list {
        let p = format!("Long Directory Name With Spaces\\{}", e.name.to_uppercase());
        assert_eq!(v.lookup(&p).unwrap().mft, e.mft, "{p}");
    }
    assert_eq!(read_all(&mut v, "Long Directory Name With Spaces/file number 77 with a long name.txt"), b"file 77\n");
    assert_eq!(read_all(&mut v, "Long Directory Name With Spaces\\sub\\ÜNÏCÖDÉ NÄME €.TXT"), b"nested\n");
    assert_eq!(v.lookup("nothing.txt").unwrap_err(), Error::NotFound);
    assert_eq!(v.lookup("nothing\\x.txt").unwrap_err(), Error::PathNotFound);
    assert_eq!(v.lookup("hello.txt\\x").unwrap_err(), Error::PathNotFound);
    // Metadata files are not listed but the root's are there.
    assert!(v.lookup("$MFT").is_ok());
    let i = v.info().unwrap();
    assert_eq!(i.cluster_size, 4096);
    assert!(i.free_clusters > 0 && i.free_clusters < i.clusters);
}

#[test]
fn extended_attributes() {
    let mut v = linux();
    let e = v.lookup("ea.txt").unwrap();
    assert!(e.ea_size > 0);
    let eas = v.read_eas(&e).unwrap();
    assert_eq!(
        eas,
        [
            Ea { flags: 0, name: String::from(".LONGNAME"), value: b"\xfd\xff\x05\x00hello".to_vec() },
            Ea { flags: 0, name: String::from("RS2.TEST"), value: b"xyz".to_vec() },
        ]
    );
    let h = v.lookup("hello.txt").unwrap();
    assert_eq!(h.ea_size, 0);
    assert!(v.read_eas(&h).unwrap().is_empty());
}

#[test]
fn refuses_encrypted() {
    // Mark enc.txt's data attribute encrypted, as EFS leaves it.
    let img = image();
    let mut v = Volume::mount(Mem { data: RefCell::new(img) }).unwrap();
    let e = v.lookup("enc.txt").unwrap();
    let rs = v.rec_size as usize;
    let mft = v.mft.clone();
    let mut raw = vec![0u8; rs];
    v.read_runs(&mft, e.mft * rs as u64, &mut raw).unwrap();
    let off = mft[0].lcn.unwrap() * 4096 + e.mft * rs as u64;
    let mut r = raw.clone();
    fixup(&mut r, b"FILE").unwrap();
    let mut p = rd16(&r, 20) as usize;
    while rd32(&r, p) != atype::DATA {
        p += rd32(&r, p + 4) as usize;
    }
    let mut d = v.dev.data.borrow().clone();
    let at = off as usize + p + 12;
    assert!(at % 512 < 510);
    d[at + 1] |= 0x40;
    let mut v = Volume::mount(Mem { data: RefCell::new(d) }).unwrap();
    let e = v.lookup("enc.txt").unwrap();
    assert_eq!(v.data(&e).unwrap_err(), Error::Encrypted);
    assert_eq!(read_all_err(&mut v, "hello.txt"), None);
}

fn read_all_err(v: &mut Volume<Mem>, p: &str) -> Option<Error> {
    let e = v.lookup(p).unwrap();
    let mut b = [0u8; 64];
    v.read(&e, 0, &mut b).err()
}

#[test]
fn lznt1_chunks() {
    // A literal run and a back-reference: "abc" then copy 6 from 3 back.
    let mut src = vec![];
    let chunk = [0b0000_1000u8, b'a', b'b', b'c', 0, 0];
    let mut c = chunk.to_vec();
    // pos 3: 12 length bits; offset 3 -> (3-1) << 12 | (6-3)
    let t: u16 = (2 << 12) | 3;
    c[4..6].copy_from_slice(&t.to_le_bytes());
    src.extend_from_slice(&((0x8000 | (c.len() as u16 - 1)) as u16 | 0x3000).to_le_bytes());
    src.extend_from_slice(&c);
    src.extend_from_slice(&[0, 0]);
    let mut out = vec![0u8; 4096];
    lznt1::decompress(&src, &mut out).unwrap();
    assert_eq!(&out[..10], b"abcabcabc\0");
}


#[test]
fn attribute_list() {
    // 21 long names of one file overflow its record: the attributes
    // continue in extension records listed by an attribute list.
    let mut v = linux();
    let e = v.lookup("links/target.txt").unwrap();
    let r = v.record(e.mft).unwrap();
    let base = parse_attrs(&r).unwrap();
    assert!(base.iter().any(|a| a.ty == atype::ATTRIBUTE_LIST));
    let all = v.all_attrs(e.mft).unwrap();
    assert_eq!(all.iter().filter(|a| a.ty == atype::FILE_NAME && a.value.as_ref().unwrap()[65] != ns::DOS).count(), 21);
    assert_eq!(read_all(&mut v, "links/target.txt"), lines(1, 1000));
    assert_eq!(read_all(&mut v, "links/HARD LINK NUMBER 17 WITH A NAME LONG ENOUGH TO FILL THE RECORD QUICKLY.TXT"), lines(1, 1000));
    let d = v.lookup("links").unwrap();
    assert_eq!(v.read_dir(&d).unwrap().len(), 21);
}
