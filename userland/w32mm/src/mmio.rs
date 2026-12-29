//! mmio*: buffered files and RIFF chunks. A file is an I/O procedure's:
//! the file system's, memory's, or one of the program's (32-bit, or a
//! 16-bit program's through WIN16: mmio16.rs).

use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;

use crate::sys::*;
use crate::{handle, waveout::new_handle};

pub const FILENOTFOUND: u32 = 257;
const OUTOFMEMORY: u32 = 258;
const CANNOTOPEN: u32 = 259;
const CANNOTCLOSE: u32 = 260;
const CANNOTREAD: u32 = 261;
const CANNOTWRITE: u32 = 262;
const CANNOTSEEK: u32 = 263;
const CANNOTEXPAND: u32 = 264;
const CHUNKNOTFOUND: u32 = 265;
const UNBUFFERED: u32 = 266;

/// An MMIOINFO, a word for each field.
pub type Info = [usize; 18];

// Its places.
pub const FLAGS: usize = 0;
pub const FCC: usize = 1;
pub const PROC: usize = 2;
pub const ERR: usize = 3;
pub const TASK: usize = 4;
pub const CCH: usize = 5;
pub const BUF: usize = 6;
pub const NEXT: usize = 7;
pub const END_READ: usize = 8;
pub const END_WRITE: usize = 9;
pub const BUF_AT: usize = 10;
pub const DISK_AT: usize = 11;
pub const ADW: usize = 12;
pub const HMMIO: usize = 17;

/// Where each is in the program's MMIOINFO, and whether it is 8 bytes in
/// Win64 (pointers, handles; the structure is packed).
const LAYOUT: [(usize, bool); 18] = {
    let mut p = [(0, false); 18];
    let (mut i, mut at) = (0, 0);
    while i < 18 {
        let wide = matches!(i, PROC | TASK | BUF | NEXT | END_READ | END_WRITE | HMMIO);
        p[i] = (at, wide);
        at += if wide { crate::PTR } else { 4 };
        i += 1;
    }
    p
};
const SIZE: usize = LAYOUT[HMMIO].0 + crate::PTR;
const _: () = assert!(SIZE == crate::at(72, 100));

fn load(p: usize) -> Info {
    core::array::from_fn(|i| {
        let (at, wide) = LAYOUT[i];
        if wide { rdp(p, at) } else { rd(p, at) as usize }
    })
}

fn put_field(p: usize, i: usize, v: usize) {
    let (at, wide) = LAYOUT[i];
    if wide { wrp(p, at, v) } else { wr(p, at, v as u32) }
}

fn store(p: usize, info: &Info) {
    info.iter().enumerate().for_each(|(i, &v)| put_field(p, i, v));
}

const CREATE: u32 = 0x1000;
const PARSE: u32 = 0x100;
const DELETE: u32 = 0x200;
const EXIST: u32 = 0x4000;
const ALLOCBUF: u32 = 0x1_0000;
const GETTEMP: u32 = 0x2_0000;
const DIRTY: u32 = 0x1000_0000;
const FHOPEN: u32 = 0x10;
const EMPTYBUF: u32 = 0x10;

pub const MMIOM_READ: u32 = 0;
pub const MMIOM_WRITE: u32 = 1;
pub const MMIOM_SEEK: u32 = 2;
pub const MMIOM_OPEN: u32 = 3;
pub const MMIOM_CLOSE: u32 = 4;
pub const MMIOM_WRITEFLUSH: u32 = 5;
pub const MMIOM_RENAME: u32 = 6;

const FOURCC_DOS: u32 = u32::from_le_bytes(*b"DOS ");
const FOURCC_MEM: u32 = u32::from_le_bytes(*b"MEM ");
const FOURCC_RIFF: u32 = u32::from_le_bytes(*b"RIFF");
const FOURCC_LIST: u32 = u32::from_le_bytes(*b"LIST");

const SEEK_SET: u32 = 0;
const SEEK_CUR: u32 = 1;
const SEEK_END: u32 = 2;

/// Who does a file's reading and writing.
#[derive(Clone, Copy, PartialEq)]
pub enum Proc {
    /// A file: a Win32 handle in adwInfo[0].
    File,
    /// A file by an OS/2 handle (a 16-bit program's own).
    Dos,
    Memory,
    /// The program's function, of W characters or not.
    Near(usize, bool),
    /// A 16-bit program's.
    Far(u32),
}

pub struct File {
    pub info: Info,
    proc_: Proc,
    /// The buffer, when it is the DLL's.
    own: Option<Buf>,
}

/// Memory a 16-bit program can reach.
struct Buf(*mut u8);

impl Buf {
    fn new(n: u32) -> Option<Buf> {
        let mut p = core::ptr::null_mut();
        // PAG_READ | PAG_WRITE | PAG_COMMIT | OBJ_TILE.
        (unsafe { DosAllocMem(&mut p, n.max(1), 0x13 | OBJ_TILE) } == 0).then_some(Buf(p))
    }
}

impl Drop for Buf {
    fn drop(&mut self) {
        unsafe { DosFreeMem(self.0) };
    }
}

static FILES: Global<Vec<Box<File>>> = Global::new(Vec::new());
static PROCS: Global<Vec<(u32, Proc)>> = Global::new(Vec::new());

/// The file of a handle. Its calls are the program's to keep apart, as on
/// Windows; no lock is held while its procedure runs.
pub fn file<'a>(h: u32) -> Option<&'a mut File> {
    FILES.with(|v| v.iter_mut().find(|f| f.info[HMMIO] == handle(h)).map(|f| &mut **f as *mut File)).map(|p| unsafe { &mut *p })
}

impl File {
    fn call(&mut self, m: u32, a: usize, b: u32) -> u32 {
        // (A seek's place is a LONG.)
        self.send(m, if m == MMIOM_SEEK { handle(a as u32) } else { a }, b as usize) as u32
    }

    fn send(&mut self, m: u32, a: usize, b: usize) -> usize {
        let i = &mut self.info;
        let mut n = 0u32;
        match self.proc_ {
            Proc::Near(f, _) => {
                let f: extern "stdcall" fn(*mut u8, u32, usize, usize) -> usize = unsafe { core::mem::transmute(f) };
                #[cfg(target_arch = "x86")]
                return f(i.as_mut_ptr() as *mut u8, m, a, b);
                #[cfg(target_arch = "x86_64")]
                {
                    let mut s = [0u8; SIZE];
                    store(s.as_mut_ptr() as usize, i);
                    let r = f(s.as_mut_ptr(), m, a, b);
                    *i = load(s.as_ptr() as usize);
                    r
                }
            }
            #[cfg(target_arch = "x86")]
            Proc::Far(f) => crate::mmio16::call(f, i, m, a as u32, b as u32) as usize,
            #[cfg(target_arch = "x86_64")]
            Proc::Far(_) => usize::MAX,
            Proc::Memory => match m {
                MMIOM_OPEN | MMIOM_CLOSE | MMIOM_WRITEFLUSH => 0,
                _ => usize::MAX,
            },
            Proc::File | Proc::Dos => {
                let dos = self.proc_ == Proc::Dos;
                let h = i[ADW] as u32;
                let len = b as u32;
                let ok = unsafe {
                    match (m, dos) {
                        (MMIOM_READ, false) => ReadFile(h, a, len, &mut n, 0) != 0,
                        (MMIOM_READ, true) => DosRead(h, a as *mut u8, len, &mut n) == 0,
                        (MMIOM_WRITE | MMIOM_WRITEFLUSH, false) => WriteFile(h, a, len, &mut n, 0) != 0,
                        (MMIOM_WRITE | MMIOM_WRITEFLUSH, true) => DosWrite(h, a as *const u8, len, &mut n) == 0,
                        (MMIOM_SEEK, false) => {
                            n = SetFilePointer(h, a as u32, 0, len);
                            n != u32::MAX
                        }
                        (MMIOM_SEEK, true) => DosSetFilePtr(h, a as i32, len, &mut n) == 0,
                        (MMIOM_CLOSE, false) => return if a as u32 & FHOPEN != 0 || CloseHandle(h) != 0 { 0 } else { CANNOTCLOSE as usize },
                        (MMIOM_CLOSE, true) => return if a as u32 & FHOPEN != 0 || DosClose(h) == 0 { 0 } else { CANNOTCLOSE as usize },
                        _ => return 0,
                    }
                };
                if !ok {
                    return usize::MAX;
                }
                i[DISK_AT] = if m == MMIOM_SEEK { n } else { (i[DISK_AT] as u32).wrapping_add(n) } as usize;
                n as usize
            }
        }
    }

    fn buffered(&self) -> bool {
        self.info[BUF] != 0
    }

    /// Where the next byte is in the file.
    fn position(&self) -> u32 {
        (if self.buffered() { self.info[BUF_AT] + (self.info[NEXT] - self.info[BUF]) } else { self.info[DISK_AT] }) as u32
    }

    fn disk_seek(&mut self, at: u32) -> bool {
        self.info[DISK_AT] as u32 == at && self.proc_ != Proc::Memory || self.call(MMIOM_SEEK, at as usize, SEEK_SET) == at
    }

    /// Write out what the buffer has that the file has not.
    fn flush(&mut self) -> u32 {
        if self.info[FLAGS] as u32 & DIRTY == 0 || !self.buffered() || self.proc_ == Proc::Memory {
            return 0;
        }
        let n = (self.info[NEXT].max(self.info[END_READ]) - self.info[BUF]) as u32;
        if !self.disk_seek(self.info[BUF_AT] as u32) {
            return CANNOTSEEK;
        }
        if self.call(MMIOM_WRITE, self.info[BUF], n) != n {
            return CANNOTWRITE;
        }
        self.info[FLAGS] &= !DIRTY as usize;
        0
    }

    /// Move the buffer to the next byte: filled (to read) or empty.
    fn advance(&mut self, write: bool) -> u32 {
        if !self.buffered() {
            return UNBUFFERED;
        }
        let i = &mut self.info;
        if self.proc_ == Proc::Memory {
            if !write {
                return 0;
            }
            // A memory file grows if the DLL has its memory.
            let (by, old, used) = (i[ADW], i[CCH], i[NEXT] - i[BUF]);
            if used < old {
                return 0;
            }
            if by == 0 || self.own.is_none() {
                return CANNOTEXPAND;
            }
            let Some(b) = Buf::new((old + by) as u32) else { return OUTOFMEMORY };
            let p = b.0 as usize;
            put(p, old as u32, bytes(i[BUF], old as u32));
            let read = i[END_READ] - i[BUF];
            (i[BUF], i[NEXT], i[END_READ], i[END_WRITE], i[CCH]) = (p, p + used, p + read, p + old + by, old + by);
            self.own = Some(b);
            return 0;
        }
        let e = self.flush();
        if e != 0 {
            return e;
        }
        let at = self.position();
        let i = &mut self.info;
        i[BUF_AT] = at as usize;
        i[NEXT] = i[BUF];
        i[END_READ] = i[BUF];
        i[END_WRITE] = i[BUF] + i[CCH];
        if write {
            return 0;
        }
        if !self.disk_seek(at) {
            return CANNOTSEEK;
        }
        let n = self.call(MMIOM_READ, self.info[BUF], self.info[CCH] as u32);
        if n == u32::MAX {
            return CANNOTREAD;
        }
        self.info[END_READ] = self.info[BUF] + (n as usize).min(self.info[CCH]);
        0
    }

    /// Bytes read; `u32::MAX` for an error.
    fn read(&mut self, p: usize, n: u32) -> u32 {
        if !self.buffered() {
            return self.call(MMIOM_READ, p, n);
        }
        let mut done = 0;
        while done < n {
            let i = &mut self.info;
            let m = i[END_READ].saturating_sub(i[NEXT]).min((n - done) as usize) as u32;
            put(p + done as usize, m, bytes(i[NEXT], m));
            i[NEXT] += m as usize;
            done += m;
            if done < n {
                if self.advance(false) != 0 {
                    return u32::MAX;
                }
                if self.info[END_READ] <= self.info[NEXT] {
                    break;
                }
            }
        }
        done
    }

    fn write(&mut self, p: usize, n: u32) -> u32 {
        if !self.buffered() {
            return self.call(MMIOM_WRITE, p, n);
        }
        let mut done = 0;
        while done < n {
            let i = &mut self.info;
            let m = i[END_WRITE].saturating_sub(i[NEXT]).min((n - done) as usize) as u32;
            put(i[NEXT], m, bytes(p + done as usize, m));
            i[NEXT] += m as usize;
            i[END_READ] = i[END_READ].max(i[NEXT]);
            i[FLAGS] |= DIRTY as usize;
            done += m;
            if done < n && self.advance(true) != 0 {
                return u32::MAX;
            }
        }
        done
    }

    fn seek(&mut self, off: u32, how: u32) -> u32 {
        if !self.buffered() {
            return self.call(MMIOM_SEEK, off as usize, how);
        }
        let i = &self.info;
        let mem = self.proc_ == Proc::Memory;
        let at = match how {
            SEEK_SET => off,
            SEEK_CUR => self.position().wrapping_add(off),
            SEEK_END if mem => ((i[END_READ] - i[BUF]) as u32).wrapping_add(off),
            SEEK_END => {
                if self.flush() != 0 {
                    return u32::MAX;
                }
                let n = self.call(MMIOM_SEEK, off as usize, SEEK_END);
                if n == u32::MAX {
                    return n;
                }
                n
            }
            _ => return u32::MAX,
        };
        if at as i32 <= -1 {
            return u32::MAX;
        }
        let i = &mut self.info;
        let have = i[END_READ].max(i[NEXT]) - i[BUF];
        let start = i[BUF_AT] as u32;
        if at >= start && (at - start) as usize <= have {
            // (What was written before `NEXT` counts as read.)
            i[END_READ] = i[BUF] + have;
            i[NEXT] = i[BUF] + (at - start) as usize;
            return at;
        }
        if mem || self.flush() != 0 {
            return u32::MAX;
        }
        let i = &mut self.info;
        i[BUF_AT] = at as usize;
        i[NEXT] = i[BUF];
        i[END_READ] = i[BUF];
        i[END_WRITE] = i[BUF] + i[CCH];
        if !self.disk_seek(at) {
            return u32::MAX;
        }
        at
    }

    /// Give the file a buffer: `p`, or `cch` bytes of the DLL's; none for
    /// 0 bytes.
    fn set_buffer(&mut self, p: usize, cch: u32) -> u32 {
        let e = self.flush();
        if e != 0 {
            return e;
        }
        let at = self.position();
        if !self.disk_seek(at) {
            return CANNOTSEEK;
        }
        self.own = None;
        let mut b = p;
        if p == 0 && cch != 0 {
            let Some(o) = Buf::new(cch) else { return OUTOFMEMORY };
            b = o.0 as usize;
            self.own = Some(o);
        }
        if cch == 0 {
            b = 0;
        }
        let i = &mut self.info;
        (i[BUF], i[CCH], i[NEXT], i[END_READ], i[END_WRITE], i[BUF_AT]) = (b, cch as usize, b, b, b + if b == 0 { 0 } else { cch as usize }, at as usize);
        0
    }

    fn put32(&mut self, v: u32) -> bool {
        self.write(&v as *const u32 as usize, 4) == 4
    }

    fn get32(&mut self) -> Option<u32> {
        let mut v = 0u32;
        (self.read(&mut v as *mut u32 as usize, 4) == 4).then_some(v)
    }
}

fn proc_of(fcc: u32) -> Option<Proc> {
    match PROCS.with(|v| v.iter().rev().find(|p| p.0 == fcc).map(|p| p.1)) {
        Some(p) => Some(p),
        None if fcc == FOURCC_DOS => Some(Proc::File),
        None if fcc == FOURCC_MEM => Some(Proc::Memory),
        None => None,
    }
}

/// mmioStringToFOURCC.
fn fourcc(s: &str, fl: u32) -> u32 {
    let mut b = [b' '; 4];
    for (d, c) in b.iter_mut().zip(s.chars()) {
        *d = c as u32 as u8;
        if fl & 0x10 != 0 {
            d.make_ascii_uppercase();
        }
    }
    u32::from_le_bytes(b)
}

/// The procedure a name asks for: "FILE.EXT+ELEMENT" the one for EXT.
fn proc_of_name(n: &str) -> Option<(u32, Proc)> {
    let (f, _) = n.split_once('+')?;
    let e = f.rsplit_once('.')?.1;
    let c = fourcc(e, 0x10);
    proc_of(c).map(|p| (c, p))
}

/// What mmioOpen returns, and the name to put in the program's buffer.
pub fn open(name: Option<&str>, info: Option<&mut Info>, fl: u32, proc_: Option<Proc>) -> (u32, Option<String>) {
    let fail = |info: Option<&mut Info>, e: u32| {
        if let Some(i) = info {
            i[ERR] = e as usize;
        }
        (0, None)
    };
    let full = |n: &str| {
        let (mut b, mut part) = ([0u8; 260], 0);
        unsafe { GetFullPathNameA(z(n).as_ptr(), 260, b.as_mut_ptr(), &mut part) };
        text_a(b.as_ptr() as usize)
    };
    if let Some(n) = name {
        if fl & PARSE != 0 {
            return (1, Some(full(n)));
        }
        if fl & GETTEMP != 0 {
            let mut b = [0u8; 260];
            unsafe { GetTempFileNameA(c".".as_ptr() as _, c"mmi".as_ptr() as _, 0, b.as_mut_ptr()) };
            return (1, Some(full(&text_a(b.as_ptr() as usize))));
        }
        if fl & EXIST != 0 {
            let a = unsafe { GetFileAttributesA(z(n).as_ptr()) };
            return if a != u32::MAX && a & 0x10 == 0 { (1, Some(full(n))) } else { fail(info, FILENOTFOUND) };
        }
        if fl & DELETE != 0 {
            return if unsafe { DeleteFileA(z(n).as_ptr()) } != 0 { (1, None) } else { fail(info, FILENOTFOUND) };
        }
    }
    let mut f = Box::new(File { info: [0; 18], proc_: Proc::File, own: None });
    let given = info.as_deref().copied().unwrap_or_default();
    f.info[FLAGS] = (fl & !(ALLOCBUF | DIRTY)) as usize;
    f.info[ADW..ADW + 3].copy_from_slice(&given[ADW..ADW + 3]);
    f.info[TASK] = given[TASK];
    let named = name.and_then(proc_of_name);
    let (fcc, by) = match (proc_, given[FCC] as u32, named) {
        (Some(p), c, _) => (c, p),
        (None, 0, Some(n)) => n,
        (None, 0, None) => (FOURCC_DOS, Proc::File),
        (None, c, _) => match proc_of(c) {
            Some(p) => (c, p),
            None => return fail(info, CANNOTOPEN),
        },
    };
    (f.info[FCC], f.proc_) = (fcc as usize, by);
    f.info[PROC] = match f.proc_ {
        Proc::Near(p, _) => p,
        Proc::Far(p) => p as usize,
        _ => 0,
    };
    let h = new_handle();
    f.info[HMMIO] = handle(h);
    match f.proc_ {
        Proc::File => match name {
            Some(n) => {
                let access = [0x8000_0000, 0x4000_0000, 0xc000_0000, 0x8000_0000][(fl & 3) as usize];
                let share = match fl & 0x70 {
                    0x10 => 0,
                    0x20 => 1,
                    0x30 => 2,
                    _ => 3,
                };
                // CREATE_ALWAYS, OPEN_EXISTING.
                let access = if fl & CREATE != 0 { access | 0x4000_0000 } else { access };
                let x = unsafe { CreateFileA(z(n).as_ptr(), access, share, 0, if fl & CREATE != 0 { 2 } else { 3 }, 0x80, 0) };
                if x == u32::MAX {
                    return fail(info, FILENOTFOUND);
                }
                f.info[ADW] = x as usize;
            }
            // A handle of the program's.
            None if given[ADW] == 0 => return fail(info, CANNOTOPEN),
            None => {
                f.info[DISK_AT] = f.call(MMIOM_SEEK, 0, SEEK_CUR) as usize;
            }
        },
        Proc::Dos => {
            f.info[DISK_AT] = f.call(MMIOM_SEEK, 0, SEEK_CUR) as usize;
        }
        Proc::Memory => {
            let (p, n) = (given[BUF], given[CCH]);
            let mut b = p;
            if p == 0 {
                let Some(o) = Buf::new(n.max(1) as u32) else { return fail(info, OUTOFMEMORY) };
                b = o.0 as usize;
                f.own = Some(o);
            }
            let have = if p != 0 && fl & CREATE == 0 { n } else { 0 };
            let i = &mut f.info;
            (i[BUF], i[CCH], i[NEXT], i[END_READ], i[END_WRITE]) = (b, n, b, b + have, b + n);
        }
        Proc::Near(..) | Proc::Far(_) => {
            let n = name.map(z);
            let p = n.as_ref().map_or(0, |n| n.as_ptr() as usize);
            let wide: Vec<u16>;
            let p = if matches!(f.proc_, Proc::Near(_, true)) && p != 0 {
                let n = n.as_ref().unwrap();
                let mut w = alloc::vec![0u16; n.len()];
                give(w.as_mut_ptr() as usize, n.len() as u32, name.unwrap(), true);
                wide = w;
                wide.as_ptr() as usize
            } else {
                p
            };
            let e = f.call(MMIOM_OPEN, p, 0);
            if e != 0 {
                return fail(info, if e == u32::MAX { CANNOTOPEN } else { e });
            }
        }
    }
    if f.proc_ != Proc::Memory && (fl & ALLOCBUF != 0 || given[CCH] != 0 || given[BUF] != 0) {
        let n = if given[CCH] == 0 { 8192 } else { given[CCH] as u32 };
        let e = f.set_buffer(given[BUF], n);
        if e != 0 {
            f.call(MMIOM_CLOSE, 0, 0);
            return fail(info, e);
        }
    }
    if let Some(i) = info {
        i[ERR] = 0;
        i[HMMIO] = handle(h);
    }
    FILES.with(|v| v.push(f));
    crate::trace!("mmioOpen {name:?} {fl:x} -> {h:x}");
    (h, None)
}

fn open_aw(name: usize, info: usize, fl: u32, wide: bool) -> u32 {
    let n = (name != 0).then(|| text(name, wide));
    let mut i = (info != 0).then(|| load(info));
    let p = i.as_ref().map(|i| i[PROC]).filter(|&p| p != 0).map(|p| Proc::Near(p, wide));
    let (h, full) = open(n.as_deref(), i.as_mut(), fl, p);
    if let Some(i) = i {
        put_field(info, ERR, i[ERR]);
        put_field(info, HMMIO, i[HMMIO]);
    }
    if let Some(f) = full {
        give(name, 128, &f, wide);
    }
    h
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn mmioOpenA(name: usize, info: usize, fl: u32) -> usize {
    handle(open_aw(name, info, fl, false))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn mmioOpenW(name: usize, info: usize, fl: u32) -> usize {
    handle(open_aw(name, info, fl, true))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn mmioClose(h: u32, fl: u32) -> u32 {
    let Some(f) = file(h) else { return crate::err::INVALHANDLE };
    let e = f.flush();
    let r = f.call(MMIOM_CLOSE, fl as usize, 0);
    FILES.with(|v| v.retain(|f| f.info[HMMIO] != handle(h)));
    if e != 0 { e } else { r }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn mmioRead(h: u32, p: usize, n: u32) -> u32 {
    file(h).map_or(u32::MAX, |f| f.read(p, n))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn mmioWrite(h: u32, p: usize, n: u32) -> u32 {
    file(h).map_or(u32::MAX, |f| f.write(p, n))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn mmioSeek(h: u32, off: u32, how: u32) -> u32 {
    file(h).map_or(u32::MAX, |f| f.seek(off, how))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn mmioFlush(h: u32, fl: u32) -> u32 {
    let Some(f) = file(h) else { return crate::err::INVALHANDLE };
    let e = f.flush();
    if e == 0 && fl & EMPTYBUF != 0 && f.buffered() && f.proc_ != Proc::Memory {
        return f.advance(true);
    }
    e
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn mmioGetInfo(h: u32, p: usize, _fl: u32) -> u32 {
    let Some(f) = file(h) else { return crate::err::INVALHANDLE };
    if p == 0 {
        return crate::err::INVALPARAM;
    }
    store(p, &f.info);
    0
}

/// What the program did with the buffer itself since mmioGetInfo.
pub fn take_info(f: &mut File, i: &Info) -> u32 {
    if f.buffered() {
        let (lo, hi) = (f.info[BUF], f.info[BUF] + f.info[CCH]);
        if !(lo..=hi).contains(&i[NEXT]) || !(lo..=hi).contains(&i[END_READ]) {
            return crate::err::INVALPARAM;
        }
        f.info[NEXT] = i[NEXT];
        f.info[END_READ] = i[END_READ];
        f.info[FLAGS] = f.info[FLAGS] & !DIRTY as usize | i[FLAGS] & DIRTY as usize;
    }
    f.info[ADW..ADW + 3].copy_from_slice(&i[ADW..ADW + 3]);
    0
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn mmioSetInfo(h: u32, p: usize, _fl: u32) -> u32 {
    let Some(f) = file(h) else { return crate::err::INVALHANDLE };
    if p == 0 {
        return crate::err::INVALPARAM;
    }
    take_info(f, &load(p))
}

pub fn advance(f: &mut File, i: Option<&mut Info>, fl: u32) -> u32 {
    let mut i = i;
    if let Some(i) = &i {
        let e = take_info(f, i);
        if e != 0 {
            return e;
        }
    }
    let e = f.advance(fl & 1 != 0);
    if let (0, Some(i)) = (e, &mut i) {
        **i = f.info;
    }
    e
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn mmioAdvance(h: u32, p: usize, fl: u32) -> u32 {
    let Some(f) = file(h) else { return crate::err::INVALHANDLE };
    let mut i = (p != 0).then(|| load(p));
    let e = advance(f, i.as_mut(), fl);
    if let (0, Some(i)) = (e, i) {
        store(p, &i);
    }
    e
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn mmioSetBuffer(h: u32, p: usize, n: u32, _fl: u32) -> u32 {
    let Some(f) = file(h) else { return crate::err::INVALHANDLE };
    f.set_buffer(p, n)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn mmioSendMessage(h: u32, m: u32, a: usize, b: usize) -> usize {
    file(h).map_or(0, |f| f.send(m, a, b))
}

// ---- Chunks ----

// MMCKINFO: id 0, size 4, type 8, where its data is 12, flags 16.

/// mmioDescend(file, chunk, parent, MMIO_FINDCHUNK, _FINDRIFF or
/// _FINDLIST): into the next chunk, or the next such one.
#[unsafe(no_mangle)]
pub extern "stdcall" fn mmioDescend(h: u32, ck: usize, parent: usize, fl: u32) -> u32 {
    let Some(f) = file(h) else { return crate::err::INVALHANDLE };
    if ck == 0 {
        return crate::err::INVALPARAM;
    }
    let old = f.seek(0, SEEK_CUR);
    let end = if parent == 0 { u32::MAX } else { rd(parent, 12).saturating_add(rd(parent, 4)) };
    let (want, typ) = match fl & 0x70 {
        0 => (None, None),
        0x10 => (Some(rd(ck, 0)), None),
        0x20 => (Some(FOURCC_RIFF), Some(rd(ck, 8))),
        0x40 => (Some(FOURCC_LIST), Some(rd(ck, 8))),
        _ => return crate::err::INVALFLAG,
    };
    let mut at = old;
    loop {
        let head = if at < end { f.get32().zip(f.get32()) } else { None };
        let Some((id, size)) = head else {
            f.seek(old, SEEK_SET);
            return CHUNKNOTFOUND;
        };
        let form = if id == FOURCC_RIFF || id == FOURCC_LIST { f.get32() } else { None };
        if want.is_none_or(|w| w == id) && typ.is_none_or(|t| form == Some(t)) {
            wr(ck, 0, id);
            wr(ck, 4, size);
            wr(ck, 8, form.unwrap_or(0));
            wr(ck, 12, at + 8);
            wr(ck, 16, 0);
            return 0;
        }
        let next = (at + 8).saturating_add(size).saturating_add(size & 1);
        if next == u32::MAX || f.seek(next, SEEK_SET) != next {
            f.seek(old, SEEK_SET);
            return CHUNKNOTFOUND;
        }
        at = next;
    }
}

/// mmioAscend: to the chunk's end; the size of one mmioCreateChunk began
/// is put right.
#[unsafe(no_mangle)]
pub extern "stdcall" fn mmioAscend(h: u32, ck: usize, _fl: u32) -> u32 {
    let Some(f) = file(h) else { return crate::err::INVALHANDLE };
    if ck == 0 {
        return crate::err::INVALPARAM;
    }
    let data = rd(ck, 12);
    if rd(ck, 16) & DIRTY != 0 {
        let size = f.seek(0, SEEK_CUR).wrapping_sub(data);
        if size & 1 != 0 && f.write(&0u8 as *const u8 as usize, 1) != 1 {
            return CANNOTWRITE;
        }
        if size != rd(ck, 4) {
            if f.seek(data - 4, SEEK_SET) == u32::MAX {
                return CANNOTSEEK;
            }
            if !f.put32(size) {
                return CANNOTWRITE;
            }
            wr(ck, 4, size);
        }
        wr(ck, 16, 0);
    }
    let size = rd(ck, 4);
    let end = data.saturating_add(size).saturating_add(size & 1);
    // The last chunk's padding may be missing.
    if f.seek(end, SEEK_SET) == u32::MAX && f.seek(data.saturating_add(size), SEEK_SET) == u32::MAX { CANNOTSEEK } else { 0 }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn mmioCreateChunk(h: u32, ck: usize, fl: u32) -> u32 {
    let Some(f) = file(h) else { return crate::err::INVALHANDLE };
    if ck == 0 {
        return crate::err::INVALPARAM;
    }
    let form = fl & 0x60 != 0;
    if form {
        wr(ck, 0, if fl & 0x20 != 0 { FOURCC_RIFF } else { FOURCC_LIST });
    }
    let at = f.seek(0, SEEK_CUR);
    if at == u32::MAX {
        return CANNOTSEEK;
    }
    if !f.put32(rd(ck, 0)) || !f.put32(rd(ck, 4)) || form && !f.put32(rd(ck, 8)) {
        return CANNOTWRITE;
    }
    wr(ck, 12, at + 8);
    wr(ck, 16, DIRTY);
    0
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn mmioStringToFOURCCA(s: usize, fl: u32) -> u32 {
    fourcc(&text_a(s), fl)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn mmioStringToFOURCCW(s: usize, fl: u32) -> u32 {
    fourcc(&text_w(s), fl)
}

/// Install (MMIO_INSTALLPROC), remove or find a procedure: the one it was
/// about, or none.
pub fn install(fcc: u32, p: Proc, fl: u32) -> Option<Proc> {
    PROCS.with(|v| {
        if fl & 0x1_0000 != 0 {
            v.push((fcc, p));
            return Some(p);
        }
        let i = v.iter().rposition(|x| x.0 == fcc)?;
        if fl & 0x2_0000 != 0 {
            return Some(v.remove(i).1);
        }
        (fl & 0x4_0000 != 0).then(|| v[i].1)
    })
}

fn install_aw(fcc: u32, p: usize, fl: u32, wide: bool) -> usize {
    match install(fcc, Proc::Near(p, wide), fl) {
        Some(Proc::Near(p, _)) => p,
        _ => 0,
    }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn mmioInstallIOProcA(fcc: u32, p: usize, fl: u32) -> usize {
    install_aw(fcc, p, fl, false)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn mmioInstallIOProcW(fcc: u32, p: usize, fl: u32) -> usize {
    install_aw(fcc, p, fl, true)
}

pub fn rename(from: &str, to: &str) -> u32 {
    if unsafe { MoveFileA(z(from).as_ptr(), z(to).as_ptr()) } != 0 { 0 } else { FILENOTFOUND }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn mmioRenameA(from: usize, to: usize, _info: usize, _fl: u32) -> u32 {
    rename(&text_a(from), &text_a(to))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn mmioRenameW(from: usize, to: usize, _info: usize, _fl: u32) -> u32 {
    rename(&text_w(from), &text_w(to))
}
