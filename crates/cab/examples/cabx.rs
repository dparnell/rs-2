//! cabx CABINET [OUTDIR]: list a cabinet's files, or extract them all.
use std::fs::File;
use std::io::Write;
use std::os::unix::fs::FileExt;

struct Src(File);
impl cab::Source for Src {
    fn read_at(&mut self, off: u64, buf: &mut [u8]) -> bool {
        self.0.read_exact_at(buf, off).is_ok()
    }
}

fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let mut src = Src(File::open(&a[0]).unwrap());
    let c = cab::Cabinet::open::<()>(&mut src).unwrap();
    let names: Vec<String> = c.files.iter().map(|f| f.name().replace('\\', "/")).collect();
    let Some(dir) = a.get(1) else {
        for (f, n) in c.files.iter().zip(&names) {
            println!("{:>10} {n}", f.size);
        }
        return;
    };
    let mut open: Option<(usize, File)> = None;
    c.extract::<()>(&mut src, &mut |i, d| {
        if open.as_ref().is_none_or(|o| o.0 != i) {
            let p = std::path::Path::new(dir).join(&names[i]);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            open = Some((i, File::create(p).unwrap()));
        }
        open.as_mut().unwrap().1.write_all(d).unwrap();
        Ok(())
    })
    .unwrap();
}
