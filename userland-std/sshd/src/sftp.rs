//! File transfer, version 3 (draft-ietf-secsh-filexfer-02), for sftp and scp.
//! Paths are as the client sends them, with either slash; `/C:/DIR` is
//! C:\DIR.

use std::collections::HashMap;
use std::fs::{self, File, Metadata, OpenOptions};
use std::io::{Error, ErrorKind, Read, Seek, SeekFrom, Write};
use std::sync::mpsc::Receiver;
use std::time::UNIX_EPOCH;

use crate::ssh::Pipe;
use crate::wire::{Rd, Wr};

const STATUS: u8 = 101;
const HANDLE: u8 = 102;
const DATA: u8 = 103;
const NAME: u8 = 104;
const ATTRS: u8 = 105;

const OK: u32 = 0;
const EOF: u32 = 1;
const NO_FILE: u32 = 2;
const DENIED: u32 = 3;
const FAILED: u32 = 4;
const UNSUPPORTED: u32 = 8;

enum Open {
    File(File),
    Dir(Vec<(String, Option<Metadata>)>),
}

fn local(p: &str) -> String {
    if !cfg!(target_os = "linux") {
        return if p.is_empty() { ".".into() } else { p.into() };
    }
    let p = p.replace('/', "\\");
    let b = p.as_bytes();
    let p = if b.len() > 2 && b[0] == b'\\' && b[2] == b':' { p[1..].to_string() } else { p };
    match p.len() {
        0 => ".".into(),
        2 if p.ends_with(':') => p + "\\",
        _ => p,
    }
}

fn attributes(w: Wr, m: Option<&Metadata>) -> Wr {
    let Some(m) = m else { return w.u32(0) };
    let time = m.modified().ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map_or(0, |d| d.as_secs() as u32);
    let mode = if m.is_dir() { 0o040755 } else if m.permissions().readonly() { 0o100444 } else { 0o100644 };
    // Size, permissions, times.
    w.u32(1 | 4 | 8).u64(m.len()).u32(mode).u32(time).u32(time)
}

fn status(id: u32, code: u32, text: &str) -> Wr {
    Wr::new(STATUS).u32(id).u32(code).text(text).text("")
}

fn result(id: u32, r: Result<(), Error>) -> Wr {
    match r {
        Ok(()) => status(id, OK, "done"),
        Err(e) => {
            let code = match e.kind() {
                ErrorKind::NotFound => NO_FILE,
                ErrorKind::PermissionDenied => DENIED,
                _ => FAILED,
            };
            status(id, code, &e.to_string())
        }
    }
}

pub fn serve(input: Receiver<Vec<u8>>, out: &Pipe) {
    let mut open: HashMap<u32, Open> = HashMap::new();
    let mut next = 0u32;
    let mut b: Vec<u8> = Vec::new();
    for d in input {
        b.extend(d);
        while b.len() >= 4 {
            let n = u32::from_be_bytes(b[..4].try_into().unwrap()) as usize;
            if n == 0 || n > 1 << 20 {
                return;
            }
            if b.len() < 4 + n {
                break;
            }
            let m: Vec<u8> = b.drain(..4 + n).skip(4).collect();
            let Some(answer) = request(&m, &mut open, &mut next) else { return };
            if out.write(&Wr::default().bytes(&answer.0).0).is_err() {
                return;
            }
        }
    }
}

fn request(m: &[u8], open: &mut HashMap<u32, Open>, next: &mut u32) -> Option<Wr> {
    let mut r = Rd(&m[1..]);
    if m[0] == 1 {
        return Some(Wr::new(2).u32(3));
    }
    let id = r.u32()?;
    let handle = |r: &mut Rd| r.bytes().and_then(|h| h.try_into().ok()).map(u32::from_be_bytes);
    let mut keep = |o: Open| {
        *next += 1;
        open.insert(*next, o);
        Wr::new(HANDLE).u32(id).bytes(&next.to_be_bytes())
    };
    Some(match m[0] {
        // open
        3 => {
            let (p, f) = (local(&r.text()?), r.u32()?);
            let (write, append, create, truncate, new) = (f & 2 != 0, f & 4 != 0, f & 8 != 0, f & 16 != 0, f & 32 != 0);
            let mut o = OpenOptions::new();
            o.read(f & 1 != 0).write(write).append(append).create(create && !new).create_new(new).truncate(truncate && !append);
            match o.open(p) {
                Ok(f) => keep(Open::File(f)),
                Err(e) => result(id, Err(e)),
            }
        }
        // close
        4 => match open.remove(&handle(&mut r)?) {
            Some(Open::File(mut f)) => result(id, f.flush()),
            Some(_) => result(id, Ok(())),
            None => status(id, FAILED, "no such handle"),
        },
        // read
        5 => {
            let (h, at, n) = (handle(&mut r)?, r.u64()?, r.u32()?);
            let Some(Open::File(f)) = open.get_mut(&h) else { return Some(status(id, FAILED, "no such handle")) };
            let mut b = vec![0u8; n.min(256 * 1024) as usize];
            match f.seek(SeekFrom::Start(at)).and_then(|_| f.read(&mut b)) {
                Ok(0) => status(id, EOF, "the end"),
                Ok(n) => Wr::new(DATA).u32(id).bytes(&b[..n]),
                Err(e) => result(id, Err(e)),
            }
        }
        // write
        6 => {
            let (h, at, d) = (handle(&mut r)?, r.u64()?, r.bytes()?);
            let Some(Open::File(f)) = open.get_mut(&h) else { return Some(status(id, FAILED, "no such handle")) };
            result(id, f.seek(SeekFrom::Start(at)).and_then(|_| f.write_all(d)))
        }
        // lstat, stat
        7 | 17 => match fs::metadata(local(&r.text()?)) {
            Ok(m) => attributes(Wr::new(ATTRS).u32(id), Some(&m)),
            Err(e) => result(id, Err(e)),
        },
        // fstat
        8 => match open.get(&handle(&mut r)?) {
            Some(Open::File(f)) => match f.metadata() {
                Ok(m) => attributes(Wr::new(ATTRS).u32(id), Some(&m)),
                Err(e) => result(id, Err(e)),
            },
            _ => status(id, FAILED, "no such handle"),
        },
        // setstat, fsetstat: the length (scp writes over a file and then
        // cuts it to size this way); owners, modes and times mean nothing
        // here.
        9 => {
            let (p, flags) = (local(&r.text()?), r.u32()?);
            if flags & 1 == 0 {
                return Some(status(id, OK, "done"));
            }
            let n = r.u64()?;
            result(id, OpenOptions::new().write(true).open(p).and_then(|f| f.set_len(n)))
        }
        10 => {
            let (h, flags) = (handle(&mut r)?, r.u32()?);
            if flags & 1 == 0 {
                return Some(status(id, OK, "done"));
            }
            let n = r.u64()?;
            match open.get(&h) {
                Some(Open::File(f)) => result(id, f.set_len(n)),
                _ => status(id, FAILED, "no such handle"),
            }
        }
        // opendir
        11 => match fs::read_dir(local(&r.text()?)) {
            Ok(d) => keep(Open::Dir(d.flatten().map(|e| (e.file_name().to_string_lossy().into_owned(), e.metadata().ok())).collect())),
            Err(e) => result(id, Err(e)),
        },
        // readdir
        12 => match open.get_mut(&handle(&mut r)?) {
            Some(Open::Dir(l)) if l.is_empty() => status(id, EOF, "the end"),
            Some(Open::Dir(l)) => {
                let some: Vec<_> = l.drain(..l.len().min(100)).collect();
                let mut w = Wr::new(NAME).u32(id).u32(some.len() as u32);
                for (name, m) in &some {
                    let kind = if m.as_ref().is_some_and(|m| m.is_dir()) { 'd' } else { '-' };
                    let long = format!("{kind}rw-rw-rw- 1 rs2 rs2 {:>12} {name}", m.as_ref().map_or(0, |m| m.len()));
                    w = attributes(w.text(name).text(&long), m.as_ref());
                }
                w
            }
            _ => status(id, FAILED, "no such handle"),
        },
        // remove, mkdir, rmdir
        13 => result(id, fs::remove_file(local(&r.text()?))),
        14 => result(id, fs::create_dir(local(&r.text()?))),
        15 => result(id, fs::remove_dir(local(&r.text()?))),
        // realpath
        16 => {
            let p = r.text()?;
            let p = match fs::canonicalize(local(&p)) {
                Ok(f) => {
                    let f = f.to_string_lossy().replace('\\', "/");
                    if f.starts_with('/') { f } else { format!("/{f}") }
                }
                Err(_) => p,
            };
            attributes(Wr::new(NAME).u32(id).u32(1).text(&p).text(&p), None)
        }
        // rename: version 3 does not replace a file.
        18 => {
            let (a, b) = (local(&r.text()?), local(&r.text()?));
            if fs::metadata(&b).is_ok() { status(id, FAILED, "the new name is taken") } else { result(id, fs::rename(a, b)) }
        }
        _ => status(id, UNSUPPORTED, "not supported"),
    })
}
