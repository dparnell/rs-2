//! Images on the disk: `\RS2\LINUX` on the start drive, or where
//! `SET CONTAINER_ROOT=` says. `BLOBS` has layers and configurations by digest
//! (its first 11 digits as an 8.3 name, which FAT needs; the whole digest
//! is checked whenever one is used), `IMAGES.TXT` a line
//! for each image: its name, the configuration's digest and the layers',
//! with tabs between them. `IMAGES` has the unpacked images, `VOLUMES` the
//! volumes, `CONTAIN` the containers and `SCRATCH` what those change that do
//! not stay (`--rm`), all as the kernel keeps them (kernel/src/linux/volume.rs
//! and saved.rs).

use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use ring::digest;
use serde_json::Value;

pub type Res<T> = Result<T, String>;

pub struct Image {
    pub name: String,
    pub config: String,
    pub layers: Vec<String>,
}

pub fn root() -> PathBuf {
    if let Ok(r) = std::env::var("CONTAINER_ROOT") {
        return r.into();
    }
    let drive = std::env::current_exe().ok().and_then(|p| p.to_str().map(|s| s.chars().take(2).collect::<String>())).filter(|d| d.ends_with(':'));
    PathBuf::from(format!("{}\\RS2\\LINUX", drive.unwrap_or("C:".into())))
}

pub fn blob(digest: &str) -> Res<PathBuf> {
    let h = digest.strip_prefix("sha256:").filter(|h| h.len() == 64 && h.bytes().all(|b| b.is_ascii_hexdigit())).ok_or_else(|| format!("unsupported digest {digest}"))?;
    Ok(root().join("BLOBS").join(format!("{}.{}", &h[..8], &h[8..11])))
}

/// A volume's file: its name if that can be one, else a sum of it.
pub fn volume(name: &str) -> PathBuf {
    let plain = name.len() <= 8 && name.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-');
    // (NUL, CON, COM1... are devices.)
    let device = matches!(name, "nul" | "con" | "prn" | "aux" | "clock" | "kbd$" | "screen$") || name.len() == 4 && (name.starts_with("com") || name.starts_with("lpt"));
    let stem = if plain && !device { name.to_ascii_uppercase() } else { format!("${}", &sha256(name.as_bytes())[7..14]) };
    root().join("VOLUMES").join(stem + ".VOL")
}

/// An unpacked image's file.
pub fn unpacked(config: &str) -> Res<PathBuf> {
    blob(config)?;
    Ok(root().join("IMAGES").join(format!("{}.VOL", &config[7..15])))
}

/// A path for the kernel; its directory is made.
pub fn for_kernel(p: &Path) -> Res<String> {
    let dir = p.parent().unwrap();
    fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    Ok(p.display().to_string().replace('/', "\\"))
}

/// The files with the contents that belong to `p`.
fn parts(p: &Path) -> impl Iterator<Item = PathBuf> + '_ {
    (1..1000).map(|n| p.with_extension(format!("{n:03}"))).take_while(|f| f.exists())
}

/// The bytes that `p` and its contents have on the disk.
pub fn size(p: &Path) -> u64 {
    parts(p).chain([p.to_path_buf()]).filter_map(|f| f.metadata().ok()).map(|m| m.len()).sum()
}

/// Delete a volume's or image's files.
pub fn delete(p: &Path) -> Res<()> {
    let _ = fs::remove_file(p.with_extension("NEW"));
    let l: Vec<PathBuf> = parts(p).collect();
    // (Without this one it is not there any more.)
    [p.to_path_buf()].iter().chain(l.iter().rev()).try_for_each(|f| fs::remove_file(f).map_err(|e| format!("{}: {e}", f.display())))
}

/// The volumes on the disk: name and bytes.
pub fn volumes() -> Vec<(String, u64)> {
    listed("VOLUMES").into_iter().map(|(n, p)| (n, size(&p))).collect()
}

/// The names (of images: configurations) and files in a directory.
pub fn listed(dir: &str) -> Vec<(String, PathBuf)> {
    let Ok(d) = fs::read_dir(root().join(dir)) else { return Vec::new() };
    d.filter_map(|e| {
        let p = e.ok()?.path();
        let mut h = [0u8; 512];
        fs::File::open(&p).ok()?.read_exact(&mut h).ok()?;
        let n = u16::from_le_bytes([h[40], h[41]]) as usize;
        (p.extension()?.eq_ignore_ascii_case("VOL") && h.starts_with(b"rs2 Linux volume")).then_some(())?;
        Some((String::from_utf8_lossy(h.get(42..42 + n)?).into_owned(), p))
    })
    .collect()
}

pub fn sha256(d: &[u8]) -> String {
    hex(digest::digest(&digest::SHA256, d).as_ref())
}

fn hex(d: &[u8]) -> String {
    "sha256:".to_string() + &d.iter().map(|b| format!("{b:02x}")).collect::<String>()
}

/// Whether the blob is there and whole.
pub fn have(digest: &str) -> bool {
    let Ok(mut f) = blob(digest).and_then(|p| fs::File::open(p).map_err(|e| e.to_string())) else { return false };
    let mut c = digest::Context::new(&digest::SHA256);
    let mut b = vec![0; 256 << 10];
    loop {
        match f.read(&mut b) {
            Ok(0) => return hex(c.finish().as_ref()) == digest,
            Ok(n) => c.update(&b[..n]),
            Err(_) => return false,
        }
    }
}

/// Keep `d`, which must have the digest.
pub fn put(digest: &str, d: &[u8]) -> Res<()> {
    if sha256(d) != digest {
        return Err(format!("{digest}: what arrived has another digest"));
    }
    let p = blob(digest)?;
    let dir = p.parent().unwrap();
    fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    // (Under another name until it is whole.)
    let part = p.with_extension("new");
    let write = || -> std::io::Result<()> {
        let mut f = fs::File::create(&part)?;
        for c in d.chunks(1 << 20) {
            f.write_all(c)?;
        }
        drop(f);
        let _ = fs::remove_file(&p);
        fs::rename(&part, &p)
    };
    write().map_err(|e| format!("{}: {e}", p.display()))
}

pub fn images() -> Vec<Image> {
    let s = fs::read_to_string(root().join("IMAGES.TXT")).unwrap_or_default();
    s.lines()
        .filter_map(|l| {
            let mut f = l.trim_end().split('\t').map(str::to_string);
            Some(Image { name: f.next()?, config: f.next()?, layers: f.collect() })
        })
        .collect()
}

pub fn save(l: &[Image]) -> Res<()> {
    let s: String = l.iter().map(|i| format!("{}\t{}\t{}\r\n", i.name, i.config, i.layers.join("\t"))).collect();
    let r = root();
    let (new, p) = (r.join("IMAGES.NEW"), r.join("IMAGES.TXT"));
    let write = || -> std::io::Result<()> {
        fs::create_dir_all(&r)?;
        fs::write(&new, s)?;
        let _ = fs::remove_file(&p);
        fs::rename(&new, &p)
    };
    write().map_err(|e| format!("{}: {e}", p.display()))
}

pub fn add(i: Image) -> Res<()> {
    let mut l = images();
    l.retain(|x| x.name != i.name);
    l.push(i);
    save(&l)
}

/// Forget an image, and the blobs no other one has.
pub fn remove(name: &str) -> Res<Image> {
    let mut l = images();
    let k = l.iter().position(|i| i.name == name).ok_or_else(|| format!("no such image: {name}"))?;
    let gone = l.remove(k);
    save(&l)?;
    for d in gone.layers.iter().chain([&gone.config]) {
        if !l.iter().any(|i| i.config == *d || i.layers.contains(d)) {
            if let Ok(p) = blob(d) {
                let _ = fs::remove_file(p);
            }
        }
    }
    Ok(gone)
}

pub fn config(i: &Image) -> Res<Value> {
    let p = blob(&i.config)?;
    let d = fs::read(&p).map_err(|e| format!("{}: {e}", p.display()))?;
    if sha256(&d) != i.config {
        return Err(format!("{}: damaged", p.display()));
    }
    serde_json::from_slice(&d).map_err(|e| format!("{}: {e}", p.display()))
}
