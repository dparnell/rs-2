//! Convert a WinHelp file into an IPF help library:
//! `hlp2ipf IN.HLP [OUT.HLP [OUT.IPF]]` (the IPF source too when a third
//! name is given). With HLP_LAZY=KEYWORD in the environment, the file is
//! opened as the help manager does (`winhlp::open`, read as needed) and
//! the keyword's first topic converted: the memory that takes.

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

/// Counts heap bytes in use and their peak (the conversion's memory).
struct Counting;
static NOW: AtomicUsize = AtomicUsize::new(0);
static PEAK: AtomicUsize = AtomicUsize::new(0);
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        let n = NOW.fetch_add(l.size(), Relaxed) + l.size();
        PEAK.fetch_max(n, Relaxed);
        unsafe { System.alloc(l) }
    }
    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        NOW.fetch_sub(l.size(), Relaxed);
        unsafe { System.dealloc(p, l) }
    }
}
#[global_allocator]
static A: Counting = Counting;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some(input) = args.first() else {
        eprintln!("usage: hlp2ipf IN.HLP [OUT.HLP [OUT.IPF]]");
        std::process::exit(2);
    };
    if let Some(kw) = std::env::var_os("HLP_LAZY") {
        let name = std::path::Path::new(input).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        lazy(input, &name, kw.to_string_lossy().as_bytes());
        return;
    }
    let data = std::fs::read(input).expect("read");
    let name = std::path::Path::new(input).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let opts = winhlp::Options { name: Some(name.as_bytes()), keep_source: args.len() > 2, ..Default::default() };
    let t = std::time::Instant::now();
    let base = NOW.load(Relaxed);
    PEAK.store(base, Relaxed);
    let r = winhlp::convert_with(&data, &opts);
    println!("heap: {} KB before, peak {} KB during the conversion", base / 1024, PEAK.load(Relaxed) / 1024);
    match r {
        Ok(c) => {
            println!(
                "{input}: {:?} {} bytes of IPF, {} contexts, {} map numbers, {} keywords, {} A keywords, contents res {}, in {:?}",
                String::from_utf8_lossy(&c.title),
                c.ipf.len(),
                c.contexts.len(),
                c.map.len(),
                c.keywords.len(),
                c.akeywords.len(),
                c.contents_res,
                t.elapsed()
            );
            for w in &c.warnings {
                println!("  warning: {w}");
            }
            if let Some(o) = args.get(1) {
                std::fs::write(o, &c.ipf).expect("write");
            }
            if let Some(o) = args.get(2) {
                std::fs::write(o, &c.source).expect("write");
            }
        }
        Err(winhlp::Error::Compile { line, msg, source }) => {
            println!("{input}: IPF line {line}: {msg}");
            let l = String::from_utf8_lossy(&source).lines().nth(line.saturating_sub(1)).unwrap_or("").chars().take(300).collect::<String>();
            println!("  {l}");
            if let Some(o) = args.get(2) {
                std::fs::write(o, &source).expect("write");
            }
        }
        Err(e) => println!("{input}: {e:?}"),
    }
}

/// A help file read as needed.
struct FileAt(std::fs::File, usize);

impl winhlp::ReadAt for FileAt {
    fn size(&self) -> usize {
        self.1
    }
    fn read_at(&self, off: usize, buf: &mut [u8]) -> bool {
        std::os::unix::fs::FileExt::read_exact_at(&self.0, buf, off as u64).is_ok()
    }
}

fn lazy(input: &str, name: &str, kw: &[u8]) {
    let f = std::fs::File::open(input).expect("open");
    let size = f.metadata().expect("size").len() as usize;
    let f = FileAt(f, size);
    let base = NOW.load(Relaxed);
    PEAK.store(base, Relaxed);
    let t = std::time::Instant::now();
    let opts = winhlp::Options { name: Some(name.as_bytes()), ..Default::default() };
    let (c, l) = match winhlp::open(winhlp::Src::File(&f), &opts) {
        Ok(r) => r,
        Err(e) => return println!("{input}: {e:?}"),
    };
    let open = t.elapsed();
    let held = NOW.load(Relaxed) - base;
    println!("{input}: outline {} KB, holds {} KB, peak {} KB, in {open:?}", c.ipf.len() / 1024, held / 1024, (PEAK.load(Relaxed) - base) / 1024);
    let res = c.keyword(kw).or_else(|| c.akeyword(kw)).and_then(|r| r.first().copied()).unwrap_or(c.contents_res);
    PEAK.store(NOW.load(Relaxed), Relaxed);
    let t = std::time::Instant::now();
    match l.topic(res) {
        Ok(d) => println!("panel {res}: {} bytes, peak {} KB more, in {:?}", d.len(), (PEAK.load(Relaxed) - base - held) / 1024, t.elapsed()),
        Err(e) => println!("panel {res}: {e:?}"),
    }
}
