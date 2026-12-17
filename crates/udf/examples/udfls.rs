//! udfls IMAGE [FILE OUT]: list a UDF image's files, or copy one out.
use std::os::unix::fs::FileExt;
use udf::*;

struct Img(std::fs::File);

impl BlockDevice for Img {
    fn sector_count(&self) -> u64 {
        self.0.metadata().unwrap().len() / BLOCK as u64
    }
    fn read(&self, lba: u64, buf: &mut [u8]) -> Result<()> {
        self.0.read_exact_at(buf, lba * BLOCK as u64).map_err(|_| Error::Io)
    }
}

fn walk(v: &Volume<Img>, dir: &Entry, path: &str) {
    for e in v.read_dir(dir).unwrap() {
        println!("{:>12} {}\\{}", if e.dir { "<DIR>".into() } else { e.size.to_string() }, path, e.name);
        if e.dir {
            walk(v, &e, &format!("{path}\\{}", e.name));
        }
    }
}

fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let v = Volume::mount(Img(std::fs::File::open(&a[0]).unwrap())).unwrap();
    if let [_, file, out] = &a[..] {
        let e = v.lookup(file).unwrap();
        let mut b = vec![0; e.size as usize];
        v.read(&e, 0, &mut b).unwrap();
        std::fs::write(out, b).unwrap();
    } else {
        println!("{}", v.label);
        walk(&v, &v.lookup("").unwrap(), "");
    }
}
