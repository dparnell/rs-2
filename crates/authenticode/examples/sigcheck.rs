//! sigcheck FILE...: each file's Authenticode signature.
use std::os::unix::fs::FileExt;

struct Src(std::fs::File);
impl authenticode::file::Source for Src {
    fn size(&self) -> u64 {
        self.0.metadata().unwrap().len()
    }
    fn read_at(&mut self, off: u64, buf: &mut [u8]) -> bool {
        self.0.read_exact_at(buf, off).is_ok()
    }
}

fn main() {
    let roots: Vec<_> = authenticode::ROOTS.iter().map(|r| authenticode::Cert::parse(r).unwrap()).collect();
    // 1970 to now, as a FILETIME.
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs() * 10_000_000 + 116_444_736_000_000_000;
    for f in std::env::args().skip(1) {
        let mut s = Src(std::fs::File::open(&f).unwrap());
        match authenticode::file::verify(&mut s, &roots, now) {
            Ok((_, v)) => println!("{f}: good, {} certificates, time {:?}", v.chain.len(), v.time),
            Err(e) => println!("{f}: {e:?}"),
        }
    }
}
