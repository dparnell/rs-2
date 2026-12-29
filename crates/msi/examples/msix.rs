//! msix PACKAGE OUTDIR: a package's files in their directories, from the
//! cabinets inside it (as an administrative installation unpacks them).
//! The target directory's own files are at the top of OUTDIR.
use msi::db::Database;
use std::collections::HashMap;
use std::path::{Path, PathBuf};

struct Mem<'a>(&'a [u8]);
impl cab::Source for Mem<'_> {
    fn read_at(&mut self, off: u64, buf: &mut [u8]) -> bool {
        let from = off as usize;
        match self.0.get(from..from + buf.len()) {
            Some(d) => {
                buf.copy_from_slice(d);
                true
            }
            None => false,
        }
    }
}

/// "short|long": the long name; of a directory's "target:source" the first.
fn long(s: &str) -> &str {
    let s = s.split(':').next().unwrap_or(s);
    s.rsplit('|').next().unwrap_or(s)
}

/// A directory below OUTDIR (the package's root and `INSTALL...` are it).
fn dir(dirs: &HashMap<String, (String, String)>, key: &str) -> PathBuf {
    match dirs.get(key) {
        Some((parent, name)) if !parent.is_empty() && parent != key && !key.starts_with("INSTALL") => {
            let d = dir(dirs, parent);
            if name == "." { d } else { d.join(name) }
        }
        _ => PathBuf::new(),
    }
}

fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let db = Database::open(&std::fs::read(&a[0]).expect("package")).expect("an MSI database");
    let dirs: HashMap<_, _> =
        db.rows("Directory").map(|r| (r.s("Directory").to_string(), (r.s("Directory_Parent").to_string(), long(r.s("DefaultDir")).to_string()))).collect();
    let comps: HashMap<_, _> = db.rows("Component").map(|r| (r.s("Component").to_string(), r.s("Directory_").to_string())).collect();
    let files: HashMap<_, _> =
        db.rows("File").map(|r| (r.s("File").to_string(), dir(&dirs, &comps[r.s("Component_")]).join(long(r.s("FileName"))))).collect();
    let mut n = 0;
    for m in db.rows("Media") {
        let Some(name) = m.s("Cabinet").strip_prefix('#') else { continue };
        let data = db.streams.get(name).expect("the cabinet");
        let c = cab::Cabinet::open::<()>(&mut Mem(data)).expect("a cabinet");
        let mut all: Vec<Vec<u8>> = vec![Vec::new(); c.files.len()];
        c.extract::<()>(&mut Mem(data), &mut |i, d| {
            all[i].extend_from_slice(d);
            Ok(())
        })
        .expect("the cabinet's data");
        for (f, d) in c.files.iter().zip(&all) {
            let to = Path::new(&a[1]).join(&files[&f.name()]);
            std::fs::create_dir_all(to.parent().unwrap()).unwrap();
            std::fs::write(&to, d).unwrap();
            n += 1;
        }
    }
    assert_eq!(n, files.len(), "files in the cabinets");
}
