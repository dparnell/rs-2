//! rs2's live ISO as a source of files, for updating an installed system
//! without booting it: the files of the disc's root (ISO 9660) and the
//! system itself, which lies in one of them, C.IMG, as a FAT volume. The
//! ISO is a file here, read through [`Source`]; nothing is mounted.
//!
//! `rules` has what the installer and the updater agree on: which files of
//! an installation are the user's, and how CONFIG.SYS is merged.

#![cfg_attr(not(test), no_std)]

extern crate alloc;

pub mod rules;

use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;

/// The bytes of the ISO.
pub trait Source {
    /// Fill `buf` from byte `off`; false when that cannot be done.
    fn read_at(&self, off: u64, buf: &mut [u8]) -> bool;
}

impl<S: Source + ?Sized> Source for &S {
    fn read_at(&self, off: u64, buf: &mut [u8]) -> bool {
        (**self).read_at(off, buf)
    }
}

const SECTOR: u64 = 2048;

/// A file in the disc's root: where its bytes are in the ISO.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiscFile {
    pub name: String,
    pub offset: u64,
    pub len: u64,
}

/// The files in the root of the ISO; None if it is no ISO 9660 disc.
pub fn root_files<S: Source>(s: &S) -> Option<Vec<DiscFile>> {
    let mut b = vec![0u8; SECTOR as usize];
    let at = |b: &[u8], o: usize| u32::from_le_bytes(b[o..o + 4].try_into().unwrap()) as u64;
    if !s.read_at(16 * SECTOR, &mut b) || b[..6] != *b"\x01CD001" {
        return None;
    }
    // The root directory's record, in the primary volume descriptor.
    let (lba, size) = (at(&b, 156 + 2), at(&b, 156 + 10));
    let mut v = Vec::new();
    for n in 0..size.div_ceil(SECTOR).min(64) {
        if !s.read_at((lba + n) * SECTOR, &mut b) {
            return None;
        }
        let mut o = 0;
        while o + 34 <= b.len() && b[o] != 0 {
            let r = &b[o..(o + b[o] as usize).min(b.len())];
            o += r.len();
            let Some(name) = r.get(33).and_then(|_| r.get(33..33 + r[32] as usize)) else { break };
            if r[25] & 2 != 0 {
                continue; // a directory (`.` and `..` among them)
            }
            let name: String = name.iter().map(|&c| c as char).collect();
            let name = name.split(';').next().unwrap_or("").trim_end_matches('.').to_string();
            v.push(DiscFile { name, offset: at(r, 2) * SECTOR, len: at(r, 10) });
        }
    }
    Some(v)
}

/// A file of the disc as the disk its FAT volume is on.
pub struct Slice<S> {
    src: S,
    offset: u64,
    len: u64,
}

impl<S: Source> fat::BlockDevice for Slice<S> {
    fn sector_size(&self) -> usize {
        512
    }
    fn sector_count(&self) -> u64 {
        self.len / 512
    }
    fn read(&self, lba: u64, buf: &mut [u8]) -> fat::Result<()> {
        let end = lba.checked_mul(512).and_then(|o| o.checked_add(buf.len() as u64));
        if end.is_none_or(|e| e > self.len) || !self.src.read_at(self.offset + lba * 512, buf) {
            return Err(fat::Error::Io);
        }
        Ok(())
    }
    fn write(&self, _: u64, _: &[u8]) -> fat::Result<()> {
        Err(fat::Error::Io)
    }
}

pub type System<S> = fat::Volume<Slice<S>>;

/// The live ISO: its root and the system volume in C.IMG.
pub struct Disc<S: Source> {
    pub files: Vec<DiscFile>,
    pub system: System<S>,
}

impl<S: Source> Disc<S> {
    /// None if `src` is not rs2's live ISO.
    pub fn open(src: S) -> Option<Disc<S>> {
        let files = root_files(&src)?;
        let c = files.iter().find(|f| f.name.eq_ignore_ascii_case("C.IMG"))?;
        let mut system = fat::Volume::mount(Slice { offset: c.offset, len: c.len, src }).ok()?;
        system.set_readonly(true);
        system.lookup("RS2\\BOOT\\KERNEL").ok()?;
        Some(Disc { files, system })
    }

    /// A small file of the system, whole.
    pub fn get(&self, path: &str) -> Option<Vec<u8>> {
        let e = self.system.lookup(path).ok()?;
        let mut b = vec![0u8; e.size as usize];
        (self.system.read(&e, 0, &mut b).ok()? == b.len()).then_some(b)
    }

    /// The version of the system (`\RS2\VERSION`).
    pub fn version(&self) -> String {
        let t = self.get("RS2\\VERSION").unwrap_or_default();
        t.iter().map(|&b| b as char).collect::<String>().trim().to_string()
    }

    /// Every directory and file of the system, a directory before what is in
    /// it, with its path (no leading `\`). `f` says for a directory whether
    /// to go into it; an error of its ends the walk.
    pub fn walk<E: From<fat::Error>>(&self, f: &mut dyn FnMut(&str, &fat::Entry) -> Result<bool, E>) -> Result<(), E> {
        self.walk_dir(self.system.root_dir(), "", f)
    }

    fn walk_dir<E: From<fat::Error>>(&self, dir: fat::Dir, at: &str, f: &mut dyn FnMut(&str, &fat::Entry) -> Result<bool, E>) -> Result<(), E> {
        for e in self.system.read_dir(dir)? {
            // (The files a FAT volume keeps extended attributes in are not
            // files of the system.)
            if e.name == "." || e.name == ".." || fat::ea::is_ea_companion(&e.name) || (at.is_empty() && rules::system_file(&e.name)) {
                continue;
            }
            let path = if at.is_empty() { e.name.clone() } else { alloc::format!("{at}\\{}", e.name) };
            if f(&path, &e)? && e.is_dir() {
                self.walk_dir(self.system.dir_of(&e), &path, f)?;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Mem(Vec<u8>);
    impl Source for Mem {
        fn read_at(&self, off: u64, buf: &mut [u8]) -> bool {
            match self.0.get(off as usize..off as usize + buf.len()) {
                Some(d) => {
                    buf.copy_from_slice(d);
                    true
                }
                None => false,
            }
        }
    }

    fn record(name: &[u8], lba: u32, len: u32, dir: bool) -> Vec<u8> {
        let mut r = vec![0u8; (33 + name.len()).next_multiple_of(2)];
        r[0] = r.len() as u8;
        r[2..6].copy_from_slice(&lba.to_le_bytes());
        r[10..14].copy_from_slice(&len.to_le_bytes());
        r[25] = if dir { 2 } else { 0 };
        r[32] = name.len() as u8;
        r[33..33 + name.len()].copy_from_slice(name);
        r
    }

    #[test]
    fn root() {
        let mut d = vec![0u8; 20 * 2048];
        d[16 * 2048..16 * 2048 + 6].copy_from_slice(b"\x01CD001");
        let root = record(b"\0", 18, 2048, true);
        d[16 * 2048 + 156..16 * 2048 + 156 + root.len()].copy_from_slice(&root);
        let mut o = 18 * 2048;
        for r in [root, record(b"\x01", 18, 2048, true), record(b"C.IMG;1", 19, 700, false)] {
            d[o..o + r.len()].copy_from_slice(&r);
            o += r.len();
        }
        let f = root_files(&Mem(d.clone())).unwrap();
        assert_eq!(f, [DiscFile { name: "C.IMG".into(), offset: 19 * 2048, len: 700 }]);
        // Not a system, cut short, no disc.
        assert!(Disc::open(Mem(d.clone())).is_none());
        d.truncate(17 * 2048);
        assert!(root_files(&Mem(d)).is_none());
        assert!(root_files(&Mem(vec![0; 40960])).is_none());
    }

    /// The ISO named by RS2_ISO, a real one: what is in it.
    #[test]
    fn real() {
        let Ok(p) = std::env::var("RS2_ISO") else { return };
        struct F(std::fs::File);
        impl Source for F {
            fn read_at(&self, off: u64, buf: &mut [u8]) -> bool {
                std::os::unix::fs::FileExt::read_exact_at(&self.0, buf, off).is_ok()
            }
        }
        let d = Disc::open(F(std::fs::File::open(p).unwrap())).unwrap();
        let (mut n, mut bytes) = (0, 0u64);
        d.walk::<fat::Error>(&mut |path, e| {
            assert!(path.is_ascii(), "{path}");
            n += 1;
            bytes += e.size as u64;
            Ok(true)
        })
        .unwrap();
        println!("{}: {n} entries, {bytes} bytes", d.version());
        assert!(n > 500 && d.version().starts_with("rs2 "));
    }
}

/// RS2UPD's choice of a release: that program is built for rs2 only.
#[cfg(test)]
#[path = "../../../userland-std/rs2upd/src/release.rs"]
mod release;

#[cfg(test)]
mod release_tests {
    use super::release::*;
    use alloc::format;
    use serde_json::json;

    fn entry(tag: &str, day: &str, assets: bool) -> serde_json::Value {
        let digest = format!("sha256:{}", "aB".repeat(32));
        let a = json!([{ "name": "rs2-dev.iso", "size": 1 }, { "name": "rs2-live.iso", "state": "uploaded", "size": 5, "digest": digest, "browser_download_url": format!("https://x/{tag}") }]);
        json!({ "tag_name": tag, "draft": false, "prerelease": false, "published_at": format!("{day}T01:02:03Z"), "assets": if assets { a } else { json!([]) } })
    }

    #[test]
    fn choice() {
        let mut early = entry("v0.2.0", "2027-02-01", true);
        early["prerelease"] = true.into();
        // One without its ISO yet, one that is not out, and v0.0.10 after v0.0.9.
        let l = json!([entry("v0.1.0", "2027-01-09", false), early, entry("v0.0.9", "2027-01-02", true), entry("v0.0.10", "2027-01-03", true)]);
        let r = latest(&l).unwrap();
        assert_eq!((r.tag.as_str(), r.date.as_str(), r.size), ("v0.0.10", "2027-01-03", 5));
        assert_eq!(r.sha256, "ab".repeat(32));
        assert!(latest(&json!({ "message": "rate limit" })).is_none());

        assert_eq!(compare("rs2 v0.0.9 abcdef12 built 2027-01-02", &r), Verdict::Newer);
        assert_eq!(compare("rs2 v0.0.10 abcdef12 built 2027-01-03", &r), Verdict::Same);
        assert_eq!(compare("rs2 v0.1.0 abcdef12 built 2027-01-01", &r), Verdict::Older);
        // Builds that are no release.
        assert_eq!(compare("rs2 abcdef12 built 2027-01-02", &r), Verdict::Newer);
        assert_eq!(compare("rs2 abcdef12+ built 2027-01-03", &r), Verdict::Older);
        assert_eq!(compare("an earlier rs2", &r), Verdict::Newer);
    }
}
