//! Tests on small volumes made with macOS's `hdiutil makehybrid -udf`.

extern crate std;
use crate::*;
use std::format;
use std::string::ToString;

struct Mem(Vec<u8>);

impl BlockDevice for Mem {
    fn sector_count(&self) -> u64 {
        (self.0.len() / BLOCK) as u64
    }
    fn read(&self, lba: u64, buf: &mut [u8]) -> Result<()> {
        let o = lba as usize * BLOCK;
        buf.copy_from_slice(self.0.get(o..o + buf.len()).ok_or(Error::Io)?);
        Ok(())
    }
}

/// A gzip'd image (gzip -n: a 10-byte header) from tests/images.
fn image(name: &str) -> Vec<u8> {
    let gz = std::fs::read(format!("{}/tests/images/{name}.img.gz", env!("CARGO_MANIFEST_DIR"))).unwrap();
    assert_eq!(gz[3], 0, "gzip -n: no file name");
    let mut out = Vec::new();
    inflate::inflate::<()>(&gz[10..gz.len() - 8], &mut |d| {
        out.extend_from_slice(d);
        Ok(())
    })
    .unwrap();
    out
}

fn all(v: &Volume<Mem>, path: &str, piece: usize) -> Vec<u8> {
    let e = v.lookup(path).unwrap();
    let (mut out, mut b) = (Vec::new(), vec![0u8; piece]);
    loop {
        let n = v.read(&e, out.len() as u64, &mut b).unwrap();
        if n == 0 {
            assert_eq!(out.len() as u64, e.size);
            return out;
        }
        out.extend_from_slice(&b[..n]);
    }
}

#[test]
fn reads_files_and_directories() {
    for name in ["udf1.02", "udf1.50"] {
        let v = Volume::mount(Mem(image(name))).unwrap();
        assert_eq!(v.label, "Test Disc");
        assert_eq!(all(&v, "\\README.TXT", 100), b"hello udf\n");
        let count: Vec<u8> = (0..30000u32).flat_map(|i| i.to_le_bytes()).collect();
        for piece in [777, 2048, 5000, 1 << 20] {
            assert_eq!(all(&v, "\\sub folder\\COUNT.BIN", piece), count);
        }
        assert_eq!(v.read_dir(&v.lookup("\\Sub Folder").unwrap()).unwrap().len(), 122);
        for i in 0..120 {
            assert_eq!(all(&v, &format!("Sub Folder/A long file name number {i:03}.txt"), 9), i.to_string().as_bytes());
        }
        assert!(v.lookup("\\SUB FOLDER\\DÉJÀ").is_ok_and(|e| e.dir) || v.lookup("\\Sub Folder\\De\u{301}ja\u{300}").is_ok());
        assert_eq!(v.lookup("\\nothing").unwrap_err(), Error::NotFound);
        assert_eq!(v.lookup("\\nothing\\x").unwrap_err(), Error::PathNotFound);
        assert_eq!(v.lookup("\\readme.txt\\x").unwrap_err(), Error::PathNotFound);
    }
}

#[test]
fn damaged_volumes_do_not_panic() {
    assert!(matches!(Volume::mount(Mem(vec![0; 600 * BLOCK])), Err(Error::NotUdf)));
    let good = image("udf1.02");
    for i in 0..600usize {
        let mut d = good.clone();
        let o = 256 * BLOCK + i * 977 % (d.len() - 256 * BLOCK);
        d[o] ^= 0x55;
        if let Ok(v) = Volume::mount(Mem(d)) {
            if let Ok(e) = v.lookup("\\Sub Folder") {
                let _ = v.read_dir(&e);
            }
        }
    }
}
