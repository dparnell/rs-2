//! Tests on Office 2000's help files (skipped when work/chm does not
//! have them).

use super::*;
use std::path::PathBuf;
use std::vec;
use std::vec::Vec;
use winhlp::Src;

/// A file under work/chm: this checkout's work/, else the main
/// checkout's (from a worktree), else $RS2_WORK's.
fn media(name: &str) -> Option<Vec<u8>> {
    let here = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut roots = vec![here.join("work"), here.join("../../../work")];
    if let Ok(w) = std::env::var("RS2_WORK") {
        roots.push(PathBuf::from(w));
    }
    roots.iter().find_map(|r| std::fs::read(r.join("chm").join(name)).ok())
}

#[test]
fn reads_word_help() {
    let Some(d) = media("WDMAIN9.CHM") else { return };
    let c = Chm::open(Src::Mem(&d)).unwrap();
    assert!(c.entries.len() > 100);
    for e in c.entries.iter().take(40) {
        std::println!("{} s{} {} {}", e.name, e.section, e.offset, e.length);
    }
    let sys = c.read("/#SYSTEM").unwrap();
    assert!(sys.len() > 8);
    // Every compressed file decodes.
    let mut n = 0;
    for e in &c.entries {
        if e.section == 1 && e.length > 0 {
            let b = c.read(&e.name).unwrap_or_else(|| panic!("{}", e.name));
            assert_eq!(b.len() as u64, e.length);
            n += 1;
        }
    }
    std::println!("{n} compressed files");
    let hhc = c.entries.iter().find(|e| e.name.to_ascii_lowercase().ends_with(".hhc")).unwrap();
    let t = c.read(&hhc.name).unwrap();
    std::println!("{}", std::string::String::from_utf8_lossy(&t[..t.len().min(1500)]));
}

/// CHM_DUMP=FILE.CHM CHM_OUT=dir: write every file out (for a look).
#[test]
fn dump() {
    let (Ok(f), Ok(out)) = (std::env::var("CHM_DUMP"), std::env::var("CHM_OUT")) else { return };
    let d = media(&f).unwrap();
    let c = Chm::open(Src::Mem(&d)).unwrap();
    for e in &c.entries {
        if e.name.ends_with('/') || e.length == 0 {
            continue;
        }
        let p = PathBuf::from(&out).join(e.name.trim_start_matches('/').replace(':', "_"));
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, c.read(&e.name).unwrap()).unwrap();
    }
}

#[test]
fn converts_word_help() {
    let Some(d) = media("WDMAIN9.CHM") else { return };
    let (o, lazy) = open(Src::Mem(&d)).unwrap();
    let doc = ipf::Doc::parse(&o.help.ipf).unwrap();
    std::println!("title {:?} panels {} contents {} map {} keywords {}", std::string::String::from_utf8_lossy(&o.help.title), o.paths.len(), o.help.contents_res, o.help.map.len(), o.help.keywords.len());
    let _ = doc;
    let r = o.path("html/wodecPrintDocument.htm").unwrap();
    std::println!("{}", std::string::String::from_utf8_lossy(&lazy.source(r).unwrap()));
    let lib = lazy.topic(r).unwrap();
    ipf::Doc::parse(&lib).unwrap();
    // Every topic compiles.
    let mut bad = 0;
    for &(ref p, r) in &o.paths {
        if let Err(e) = lazy.topic(r) {
            bad += 1;
            if bad < 5 {
                std::println!("{p}: {e:?}");
            }
        }
    }
    assert_eq!(bad, 0);
}
