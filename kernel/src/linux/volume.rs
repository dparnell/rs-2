//! Where the files of images, containers and volumes are: on OS/2 drives.
//! Memory has only what is known of the files (names, owners, where their
//! pages are) and the pages in use (crates/linux/src/disk.rs).
//!
//! One file system is a row of files: `NAME.001`, `NAME.002`... with its
//! pages (1 GB each, as not every OS/2 file system has larger files), and
//! `NAME.VOL` with a log of everything else (crates/linux/src/log.rs).
//! That one starts with 512 bytes that say what it is: [`TITLE`], at 32 a
//! number of its own, at 40 the length of the name, at 42 the name, at 300
//! a 1 once it has what it starts with (an image's layers, or what a new
//! volume gets from the image); one without that is made again; at 304 its
//! mark, a number that stays the same until it is made again. Then come frames.
//!
//! fsync writes what has changed, pages to free blocks and a frame, and
//! waits for the disk; a thread does so every second for what nobody waits
//! for. A log that has grown well beyond what it says is written anew (as
//! `.NEW`, which then takes its place).
//!
//! A container's own layer is such a file system too, on top of its image:
//! it starts with a list of what the image has. The layers and unnamed
//! volumes of containers that are not to stay (`--rm`) have no log: their
//! files (in `SCRATCH`) go with them.

use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::sync::{Arc, Weak};
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, AtomicU64, Ordering};

use linux_support::disk::{page_sum, Batch, AWAY, BASE, BLOCKS};
use linux_support::errno::*;
use linux_support::fs::{Fs, Page};
use linux_support::log::{self, FRAME_HEAD};

use super::frame::Frame;
use super::vfs::FileSys;
use super::{buffer, mono_ns, real_ns, sched, Res};
use crate::fs::path::{self, FullPath};
use crate::fs::{FileSystem, FsFile};
use crate::mm::phys;
use crate::sync::{Mutex, SpinLock};

const TITLE: &[u8; 20] = b"rs2 Linux volume 2\r\n";
const HEAD: usize = 512;
const COMPLETE: usize = 300;
const MARK: usize = 304;
const PAGE: usize = 4096;
/// Blocks in each of the files.
const PART: u32 = 1 << 18;
/// More changed pages than this are written without being asked.
const WAITING: u64 = 8192;
/// Logs smaller than this are left as they are.
const SMALL: u64 = 4 << 20;
/// Pages read or written at a time.
const RUN: usize = 64;

/// Whoever opens or closes a volume or an image has this: the same files
/// must never be open twice.
pub static OPENING: Mutex<()> = Mutex::new(());
/// Volumes by name.
pub static VOLUMES: SpinLock<BTreeMap<String, Arc<FileSys>>> = SpinLock::new(BTreeMap::new());
/// Every file system with a store.
static ALL: SpinLock<Vec<Weak<FileSys>>> = SpinLock::new(Vec::new());
/// Files to close, and (if so) to delete: the last user of a store may go
/// where no disk can be waited for.
static TRASH: SpinLock<Vec<(FullPath, bool, Vec<Arc<dyn FsFile>>)>> = SpinLock::new(Vec::new());

pub fn errno(e: u32) -> Errno {
    match e {
        2 | 3 => ENOENT,
        5 | 19 => EROFS,
        8 => ENOMEM,
        32 | 33 => EBUSY,
        112 => ENOSPC,
        _ => EIO,
    }
}

pub fn write_at(f: &Arc<dyn FsFile>, mut at: u64, mut d: &[u8]) -> Res<()> {
    while !d.is_empty() {
        let n = f.write(at, &d[..d.len().min(1 << 20)]).map_err(errno)?;
        if n == 0 {
            return Err(ENOSPC);
        }
        at += n as u64;
        d = &d[n..];
    }
    Ok(())
}

pub fn read_at(f: &Arc<dyn FsFile>, at: u64, d: &mut [u8]) -> Res<usize> {
    let mut n = 0;
    while n < d.len() {
        match f.read(at + n as u64, &mut d[n..]).map_err(errno)? {
            0 => break,
            k => n += k,
        }
    }
    Ok(n)
}

/// `p` with another extension.
fn with_end(p: &FullPath, end: &str) -> String {
    let r = p.rel();
    let stem = r.rfind('.').filter(|&d| !r[d..].contains('\\')).map_or(&r[..], |d| &r[..d]);
    stem.to_string() + "." + end
}

/// The files with the pages.
struct Blocks {
    drive: Arc<dyn FileSystem>,
    path: FullPath,
    files: Mutex<BTreeMap<u32, Arc<dyn FsFile>>>,
}

impl Blocks {
    fn new(path: &FullPath) -> Res<Blocks> {
        Ok(Blocks { drive: crate::fs::fs_of(path).map_err(errno)?, path: path.clone(), files: Mutex::new(BTreeMap::new()) })
    }

    fn name(&self, part: u32) -> String {
        with_end(&self.path, &format!("{:03}", part + 1))
    }

    fn part(&self, n: u32, make: bool) -> Res<Arc<dyn FsFile>> {
        let mut g = self.files.lock();
        if let Some(f) = g.get(&n) {
            return Ok(f.clone());
        }
        if n > 998 {
            return Err(ENOSPC);
        }
        let name = self.name(n);
        let f = match self.drive.open_mode(&name, 0x12) {
            Err(2) if make => self.drive.create(&name, 0),
            r => r,
        };
        let f = f.map_err(errno)?;
        g.insert(n, f.clone());
        Ok(f)
    }

    /// Blocks there are.
    fn count(&self) -> Res<u32> {
        let mut n = 0;
        while n < 999 && self.drive.stat(&self.name(n)).is_ok() {
            n += 1;
        }
        let last = if n == 0 { 0 } else { (self.part(n - 1, false)?.size() / PAGE as u64) as u32 };
        Ok(n.saturating_sub(1) * PART + last.min(PART))
    }

    /// `d` (whole pages) to blocks from `at` on.
    fn write(&self, mut at: u32, mut d: &[u8]) -> Res<()> {
        while !d.is_empty() {
            let n = (d.len() / PAGE).min((PART - at % PART) as usize);
            write_at(&self.part(at / PART, true)?, (at % PART) as u64 * PAGE as u64, &d[..n * PAGE])?;
            (at, d) = (at + n as u32, &d[n * PAGE..]);
        }
        Ok(())
    }

    fn read(&self, mut at: u32, mut d: &mut [u8]) -> Res<()> {
        while !d.is_empty() {
            let n = (d.len() / PAGE).min((PART - at % PART) as usize);
            let (now, rest) = d.split_at_mut(n * PAGE);
            if read_at(&self.part(at / PART, false)?, (at % PART) as u64 * PAGE as u64, now)? < now.len() {
                return Err(EIO);
            }
            (at, d) = (at + n as u32, rest);
        }
        Ok(())
    }

    fn commit(&self) -> Res<()> {
        let l: Vec<Arc<dyn FsFile>> = self.files.lock().values().cloned().collect();
        l.iter().try_for_each(|f| f.commit()).map_err(errno)
    }

    /// Give back what is behind `end`.
    fn cut(&self, end: u32) -> Res<()> {
        let keep = end.div_ceil(PART);
        for n in keep.. {
            self.files.lock().remove(&n);
            if self.drive.delete(&self.name(n)).is_err() {
                break;
            }
        }
        if end % PART != 0 {
            let f = self.part(keep - 1, false)?;
            let size = (end % PART) as u64 * PAGE as u64;
            if f.size() > size {
                f.set_size(size).map_err(errno)?;
            }
        }
        Ok(())
    }
}

pub struct Store {
    name: String,
    path: FullPath,
    blocks: Blocks,
    /// To be found again: it has a log.
    lasting: bool,
    /// Its files go when nobody has it any more.
    pub doomed: AtomicBool,
    /// Which one it is, of those that had its name one after the other.
    pub mark: u64,
    st: Mutex<Out>,
    /// (Said once, not every second.)
    failed: AtomicBool,
    /// The last batch could not be written: why, and when that was.
    wrong: AtomicI32,
    wrong_at: AtomicU64,
    guests: AtomicU32,
    /// Pages read for those that are made from this one; whether lately.
    shared: SpinLock<BTreeMap<u32, (Frame, bool)>>,
    /// What this one was made from.
    base: Option<Arc<FileSys>>,
}

#[derive(Default)]
struct Out {
    file: Option<Arc<dyn FsFile>>,
    id: u64,
    end: u64,
    /// Blocks the files have (at most).
    high: u32,
    /// The size at which to write the log anew. (0: there is none yet that
    /// says what it was made from.)
    limit: u64,
}

impl Store {
    fn new(name: &str, path: FullPath, blocks: Blocks, out: Out, base: Option<Arc<FileSys>>) -> Store {
        Store {
            name: name.into(),
            path,
            blocks,
            lasting: false,
            doomed: AtomicBool::new(false),
            mark: 0,
            st: Mutex::new(out),
            failed: AtomicBool::new(false),
            wrong: AtomicI32::new(0),
            wrong_at: AtomicU64::new(0),
            guests: AtomicU32::new(0),
            shared: SpinLock::new(BTreeMap::new()),
            base,
        }
    }

    /// The file with its log.
    pub fn file(&self) -> String {
        self.path.display()
    }

    /// It is to be there after a restart.
    fn stays(&self) -> bool {
        self.lasting && !self.doomed.load(Ordering::Relaxed)
    }
}

impl Drop for Store {
    fn drop(&mut self) {
        let files = self.blocks.files.try_lock().map(|mut g| core::mem::take(&mut *g)).unwrap_or_default();
        let log = self.st.try_lock().and_then(|mut o| o.file.take());
        let gone = !self.lasting || self.doomed.load(Ordering::Relaxed);
        TRASH.lock().push((self.path.clone(), gone, files.into_values().chain(log).collect()));
    }
}

fn new_number() -> u64 {
    let mut b = [0; 8];
    crate::chardev::random_fill(&mut b);
    u64::from_le_bytes(b)
}

fn head(id: u64, mark: u64, name: &str) -> [u8; HEAD] {
    let mut h = [0; HEAD];
    h[..20].copy_from_slice(TITLE);
    h[32..40].copy_from_slice(&id.to_le_bytes());
    h[40..42].copy_from_slice(&(name.len() as u16).to_le_bytes());
    h[42..42 + name.len()].copy_from_slice(name.as_bytes());
    h[MARK..MARK + 8].copy_from_slice(&mark.to_le_bytes());
    h
}

pub fn full_path(at: &str) -> Res<FullPath> {
    let empty: [String; 26] = Default::default();
    path::canonical(at, 2, &empty).map_err(errno)
}

fn started(fs: Fs<Frame>, kind: &'static str, store: Store) -> Arc<FileSys> {
    let f = FileSys::stored(fs, kind, store);
    let mut g = ALL.lock();
    g.retain(|w| w.strong_count() > 0);
    g.push(Arc::downgrade(&f));
    drop(g);
    static THREAD: AtomicBool = AtomicBool::new(false);
    if !THREAD.swap(true, Ordering::AcqRel) {
        sched::start(crate::task::kthread::spawn("linuxvol", keeper));
    }
    f
}

/// The volume or image `name`, kept in the file `at` and those beside it.
/// None: it is not there, or was never finished. `base`: what it was made
/// on top of.
pub fn open(name: &str, at: &str, image: bool, base: Option<Arc<FileSys>>) -> Res<Option<Arc<FileSys>>> {
    let path = full_path(at)?;
    let blocks = Blocks::new(&path)?;
    let (rel, new) = (path.rel(), with_end(&path, "NEW"));
    let file = match blocks.drive.open_mode(&rel, 0x12) {
        Ok(f) => {
            // Left over from writing it anew.
            let _ = blocks.drive.delete(&new);
            f
        }
        // It stopped between taking the old one away and naming the new.
        Err(2) if blocks.drive.stat(&new).is_ok() => {
            blocks.drive.rename(&new, &rel).map_err(errno)?;
            blocks.drive.open_mode(&rel, 0x12).map_err(errno)?
        }
        Err(2 | 3) => return Ok(None),
        Err(e) => return Err(errno(e)),
    };
    let mut h = [0; HEAD];
    if read_at(&file, 0, &mut h)? < HEAD {
        // (It was just being made.)
        return Ok(None);
    }
    if h[..20] != TITLE[..] {
        crate::println!("linux: {} is not a volume of this version", path.display());
        return Err(EINVAL);
    }
    let long = u16::from_le_bytes([h[40], h[41]]) as usize;
    let same = h.get(42..42 + long) == Some(name.as_bytes());
    if h[COMPLETE] != 1 || image && !same {
        return Ok(None);
    }
    if !same {
        crate::println!("linux: {} is the file of another volume", path.display());
        return Err(EEXIST);
    }
    let id = u64::from_le_bytes(h[32..40].try_into().unwrap());
    let mut fs = Fs::<Frame>::new();
    let end = replay(&mut fs, &file, id, name, &blocks)?;
    fs.settled();
    fs.keep_on_disk(true)?;
    // (Earlier records may tell of blocks that were given back since.)
    let count = blocks.count()?;
    if fs.disk_end() > count {
        crate::println!("linux: volume {name}: {} pages are missing", fs.disk_end() - count);
        return Err(EIO);
    }
    let below = base.as_ref().map_or(0, |b| b.fs.lock().disk_end());
    if fs.base_end() > below {
        crate::println!("linux: volume {name}: is not on top of this image");
        return Err(EIO);
    }
    let kind = if image || base.is_some() { "overlay" } else { "volume" };
    let mark = u64::from_le_bytes(h[MARK..MARK + 8].try_into().unwrap());
    let out = Out { file: Some(file), id, end, high: count, limit: SMALL };
    let mut store = Store::new(name, path, blocks, out, base);
    (store.lasting, store.mark) = (true, mark);
    Ok(Some(started(fs, kind, store)))
}

/// A new one in the place of whatever is there: empty, or on top of `base`.
pub fn create(name: &str, at: &str, image: bool, base: Option<Arc<FileSys>>) -> Res<Arc<FileSys>> {
    if name.len() > 200 {
        return Err(ENAMETOOLONG);
    }
    let path = full_path(at)?;
    let blocks = Blocks::new(&path)?;
    match blocks.drive.delete(&path.rel()) {
        Ok(()) | Err(2) => {}
        Err(e) => return Err(errno(e)),
    }
    blocks.cut(0)?;
    let file = blocks.drive.create(&path.rel(), 0).map_err(errno)?;
    let (id, mark) = (new_number(), new_number());
    write_at(&file, 0, &head(id, mark, name))?;
    let mut fs = match &base {
        Some(b) => b.fs.lock().snapshot(),
        None => Fs::new(),
    };
    fs.keep_on_disk(true)?;
    let kind = if image || base.is_some() { "overlay" } else { "volume" };
    let out = Out { file: Some(file), id, end: HEAD as u64, high: 0, limit: if base.is_some() { 0 } else { SMALL } };
    let mut store = Store::new(name, path, blocks, out, base);
    (store.lasting, store.mark) = (true, mark);
    let f = started(fs, kind, store);
    f.commit(f.store.as_ref().unwrap())?;
    Ok(f)
}

/// One that goes when nobody has it any more: empty, or on top of `base`.
/// Its files are in the directory `dir`.
pub fn scratch(dir: &str, base: Option<Arc<FileSys>>) -> Res<Arc<FileSys>> {
    if dir.is_empty() {
        return Err(EINVAL);
    }
    // What the last start of the machine left there.
    static CLEAN: Mutex<Vec<String>> = Mutex::new(Vec::new());
    let top = full_path(dir)?;
    {
        let mut g = CLEAN.lock();
        if !g.contains(&top.display()) {
            let drive = crate::fs::fs_of(&top).map_err(errno)?;
            for f in drive.list(&top.rel()).map_err(errno)? {
                let _ = drive.delete(&format!("{}\\{}", top.rel(), f.name));
            }
            g.push(top.display());
        }
    }
    let path = full_path(&format!("{dir}\\{:08x}.VOL", new_number() as u32))?;
    let mut fs = match &base {
        Some(b) => b.fs.lock().snapshot(),
        None => Fs::new(),
    };
    fs.keep_on_disk(false)?;
    let kind = if base.is_some() { "overlay" } else { "volume" };
    let blocks = Blocks::new(&path)?;
    let store = Store::new("", path, blocks, Out::default(), base);
    Ok(started(fs, kind, store))
}

/// Read the frames; where the good ones end.
fn replay(fs: &mut Fs<Frame>, f: &Arc<dyn FsFile>, id: u64, name: &str, blocks: &Blocks) -> Res<u64> {
    let (size, count) = (f.size(), blocks.count()?);
    let mut at = HEAD as u64;
    let next = |at: u64| -> Res<Option<Vec<u8>>> {
        let mut h = [0; FRAME_HEAD];
        if read_at(f, at, &mut h)? < FRAME_HEAD {
            return Ok(None);
        }
        let Some(n) = log::frame_len(&h).filter(|&n| at + (FRAME_HEAD + n) as u64 <= size) else { return Ok(None) };
        let mut d = buffer(n)?;
        Ok((read_at(f, at + FRAME_HEAD as u64, &mut d)? == n && log::frame_whole(id, at, &h, &d)).then_some(d))
    };
    let say = |e: &Errno, at: u64| crate::println!("linux: volume {name}: error {e} at {at}");
    let mut now = next(at)?;
    while let Some(d) = now {
        let end = at + (FRAME_HEAD + d.len()) as u64;
        now = next(end)?;
        if now.is_none() {
            // Of the last one the pages may not have been finished.
            let mut b = [0; PAGE];
            let w = log::written(&d).inspect_err(|e| say(e, at))?;
            if w.iter().any(|&(k, s)| k >= count || blocks.read(k, &mut b).is_err() || page_sum(&b) != s) {
                break;
            }
        }
        fs.replay(&d, BLOCKS).inspect_err(|e| say(e, at))?;
        at = end;
    }
    if at < size {
        crate::println!("linux: volume {name}: the last {} bytes were not finished", size - at);
        f.set_size(at).map_err(errno)?;
    }
    Ok(at)
}

/// Why something cannot be done now.
pub enum Need {
    Error(Errno),
    /// These pages first ([`FileSys::load`]).
    Pages(Vec<(u64, u32)>),
}

impl From<Errno> for Need {
    fn from(e: Errno) -> Need {
        Need::Error(e)
    }
}

impl FileSys {
    fn commit(&self, s: &Store) -> Res<()> {
        let o = s.st.lock();
        s.commit(o.file.as_ref())
    }

    /// Read pages that [`Fs::absent`] or [`Fs::edges`] told of.
    pub fn load(&self, ino: u64, want: &[(u64, u32)]) -> Res<()> {
        let s = self.store.as_ref().ok_or(EIO)?;
        if crate::sync::held_spin_locks() != 0 {
            // (A mistake in this code, not the program's.)
            crate::println!("linux: a page of file {ino} was needed where the disk cannot be waited for");
            return Err(EIO);
        }
        make_room(want.len() as u64);
        let (turn, mut want) = {
            let mut g = self.fs.lock();
            let t = g.reading();
            // (What has not changed since is safe from now on.)
            let w: Vec<(u64, u32)> = want.iter().filter(|w| g.absent(ino, w.0, 1).first() == Some(w)).copied().collect();
            (t, w)
        };
        want.sort_unstable_by_key(|w| w.1);
        let mut r = Ok(());
        let mut i = 0;
        while i < want.len() && r.is_ok() {
            let mut n = 1;
            while n < RUN && want.get(i + n).is_some_and(|w| w.1 == want[i].1 + n as u32) {
                n += 1;
            }
            match s.fetch(want[i].1, n) {
                Ok(pages) => {
                    let mut g = self.fs.lock();
                    want[i..i + n].iter().zip(pages).for_each(|(w, p)| g.install(ino, w.0, w.1, p));
                }
                Err(e) => r = Err(e),
            }
            i += n;
        }
        self.fs.lock().done_reading(turn);
        r
    }

    /// What a program's memory shows of the file at page `index`, and a few
    /// pages after it.
    pub fn bring(&self, ino: u64, index: u64) -> Res<()> {
        let w = self.fs.lock().absent(ino, index, 16);
        self.load(ino, &w)
    }

    /// Read once: fewer bytes than there are, or what has to be read first.
    pub fn try_read(&self, ino: u64, off: u64, out: &mut [u8]) -> Result<usize, Need> {
        let mut g = self.fs.lock();
        match g.read(ino, off, out) {
            Err(AWAY) => {
                let first = off / 4096;
                let mut n = (off % 4096 + out.len() as u64).div_ceil(4096).min(256);
                // From one end to the other, it seems.
                if first == 0 || g.absent(ino, first - 1, 1).is_empty() {
                    n = n.max(32);
                }
                Err(Need::Pages(g.absent(ino, first, n)))
            }
            r => Ok(r?),
        }
    }

    pub fn read(&self, ino: u64, off: u64, out: &mut [u8]) -> Res<usize> {
        let mut done = 0;
        while done < out.len() {
            match self.try_read(ino, off + done as u64, &mut out[done..]) {
                Ok(0) => break,
                Ok(n) => done += n,
                Err(Need::Pages(w)) => self.load(ino, &w)?,
                Err(Need::Error(e)) => return Err(e),
            }
        }
        Ok(done)
    }

    /// Change a file; `at`: the bytes where the change begins and ends.
    pub fn change<R>(&self, ino: u64, at: &[u64], mut f: impl FnMut(&mut Fs<Frame>) -> Res<R>) -> Res<R> {
        loop {
            let w = {
                let mut g = self.fs.lock();
                match f(&mut g) {
                    Err(AWAY) => g.edges(ino, at),
                    r => return r,
                }
            };
            self.load(ino, &w)?;
        }
    }

    pub fn write(&self, ino: u64, off: u64, data: &[u8], now: i64) -> Res<usize> {
        self.ease()?;
        self.change(ino, &[off, off.saturating_add(data.len() as u64)], |g| g.write(ino, off, data, now))
    }

    pub fn truncate(&self, ino: u64, size: u64) -> Res<()> {
        self.change(ino, &[size], |g| g.truncate(ino, size, real_ns()))
    }

    pub fn punch(&self, ino: u64, off: u64, len: u64) -> Res<()> {
        self.change(ino, &[off, off.saturating_add(len)], |g| g.punch(ino, off, len, real_ns()))
    }

    /// Have what was changed on the disk (`only`: of the contents, this
    /// file's). Nothing to do for one in memory, or one that goes anyway.
    pub fn sync(&self, only: Option<u64>) -> Res<()> {
        match &self.store {
            Some(s) if s.stays() => self.put_out(s, only),
            _ => Ok(()),
        }
    }

    fn put_out(&self, s: &Store, only: Option<u64>) -> Res<()> {
        // (Who waits here finds that another has done it.)
        let mut o = s.st.lock();
        let anew = s.lasting && o.end > o.limit;
        let (b, all) = {
            let mut g = self.fs.lock();
            let b = g.collect(if anew { None } else { only }, real_ns())?;
            let all = anew.then(|| g.dump(1 << 20));
            (b, all)
        };
        if let Some(all) = all {
            let first = o.limit == 0;
            o.limit = (all.iter().map(|d| d.len() as u64).sum::<u64>() * 3).max(SMALL);
            return match self.renew(s, &mut o, &b, all) {
                Ok(()) => {
                    self.fs.lock().landed(b);
                    self.shrink(s, &mut o, 0)
                }
                Err(e) if first => {
                    o.limit = 0;
                    self.fs.lock().failed(b);
                    let _ = self.shrink(s, &mut o, 0);
                    Err(e)
                }
                Err(e) => {
                    crate::println!("linux: volume {}: the log cannot be written anew (error {e})", s.name);
                    o.limit = o.end + o.end / 2;
                    self.put(s, &mut o, b)
                }
            };
        }
        if b.is_empty() {
            return Ok(());
        }
        self.put(s, &mut o, b)
    }

    /// A batch to the disk.
    fn put(&self, s: &Store, o: &mut Out, b: Batch<Frame>) -> Res<()> {
        o.high = o.high.max(b.pages.iter().map(|p| p.2 + 1).max().unwrap_or(0));
        let r = (|| {
            let sums = s.pages(&b)?;
            if !s.lasting {
                return Ok(o.end);
            }
            let mut d = Vec::new();
            log::frame(o.id, o.end, &b.records(&sums), &mut d);
            let f = o.file.as_ref().ok_or(EIO)?;
            write_at(f, o.end, &d)?;
            s.commit(Some(f))?;
            Ok(o.end + d.len() as u64)
        })();
        match r {
            Ok(end) => {
                o.end = end;
                self.fs.lock().landed(b);
                s.wrong.store(0, Ordering::Relaxed);
                self.shrink(s, o, WAITING as u32)
            }
            Err(e) => {
                self.fs.lock().failed(b);
                // (The log needs some room too.)
                let _ = self.shrink(s, o, 0);
                s.wrong_at.store(mono_ns(), Ordering::Relaxed);
                s.wrong.store(e, Ordering::Relaxed);
                Err(e)
            }
        }
    }

    /// Give back blocks behind the last one in use, if it is more than
    /// `least`.
    fn shrink(&self, s: &Store, o: &mut Out, least: u32) -> Res<()> {
        let end = self.fs.lock().disk_end();
        if o.high > end.saturating_add(least) {
            s.blocks.cut(end)?;
            o.high = end;
        }
        Ok(())
    }

    /// The log written anew from a dump that takes `b` for written.
    fn renew(&self, s: &Store, o: &mut Out, b: &Batch<Frame>, all: Vec<Vec<u8>>) -> Res<()> {
        o.high = o.high.max(b.pages.iter().map(|p| p.2 + 1).max().unwrap_or(0));
        s.pages(b)?;
        let drive = &s.blocks.drive;
        let (rel, new) = (s.path.rel(), with_end(&s.path, "NEW"));
        let _ = drive.delete(&new);
        let id = new_number();
        let mut end = HEAD as u64;
        let r = (|| {
            let f = drive.create(&new, 0).map_err(errno)?;
            let mut h = head(id, s.mark, &s.name);
            read_at(o.file.as_ref().ok_or(EIO)?, COMPLETE as u64, &mut h[COMPLETE..COMPLETE + 1])?;
            write_at(&f, 0, &h)?;
            for d in all {
                let mut b = Vec::with_capacity(d.len() + FRAME_HEAD);
                log::frame(id, end, &d, &mut b);
                write_at(&f, end, &b)?;
                end += b.len() as u64;
            }
            s.commit(Some(&f))
        })();
        if r.is_err() {
            let _ = drive.delete(&new);
            return r;
        }
        // From here to the end the new file is the log, by its own name or
        // by the other's.
        o.file = None;
        let moved = drive.delete(&rel).and_then(|_| drive.rename(&new, &rel));
        let _ = crate::fs::sync_volume(&s.path);
        o.file = Some(drive.open_mode(if moved.is_ok() { &rel } else { &new }, 0x12).map_err(errno)?);
        (o.id, o.end) = (id, end);
        Ok(())
    }

    /// [`FileSys::put_out`], but if that did not work, not again at once.
    fn try_out(&self, s: &Store) -> Res<()> {
        let e = s.wrong.load(Ordering::Relaxed);
        if e != 0 && mono_ns() - s.wrong_at.load(Ordering::Relaxed) < 1_000_000_000 {
            return Err(e);
        }
        self.put_out(s, None)
    }

    /// Write out what has changed, if it is much. An error if it is far
    /// too much, because that does not work.
    pub fn ease(&self) -> Res<()> {
        let Some(s) = &self.store else { return Ok(()) };
        let dirty = self.fs.lock().in_memory().1;
        if dirty > WAITING {
            if let Err(e) = self.try_out(s) {
                if dirty > 2 * WAITING {
                    return Err(e);
                }
            }
        }
        make_room(0);
        Ok(())
    }

    /// It has what it starts with.
    pub fn complete(&self) -> Res<()> {
        let s = self.store.as_ref().ok_or(EINVAL)?;
        self.sync(None)?;
        let o = s.st.lock();
        let f = o.file.as_ref().ok_or(EIO)?;
        write_at(f, COMPLETE as u64, &[1])?;
        s.commit(Some(f))
    }

    /// Its drive's size and free room, in pages.
    pub fn room(&self) -> Option<(u64, u64)> {
        let v = self.store.as_ref()?.blocks.drive.volume().ok()?;
        let unit = v.sectors_per_unit as u64 * v.bytes_per_sector as u64;
        let g = self.fs.lock();
        let free = v.free_units as u64 * unit / PAGE as u64 + g.disk_free();
        Some((v.units as u64 * unit / PAGE as u64, free.saturating_sub(g.in_memory().1)))
    }
}

impl Store {
    /// The pages in `n` blocks in a row.
    fn fetch(&self, at: u32, n: usize) -> Res<Vec<Frame>> {
        if at & BASE != 0 {
            let below = self.base.as_ref().and_then(|b| b.store.as_ref()).ok_or(EIO)?;
            return below.fetch_shared(at & !BASE, n);
        }
        let mut b = buffer(n * PAGE)?;
        self.blocks.read(at, &mut b)?;
        b.chunks_exact(PAGE).map(new_frame).collect()
    }

    /// The same for who has this one below: all get the same frames.
    fn fetch_shared(&self, at: u32, n: usize) -> Res<Vec<Frame>> {
        let have: Vec<Option<Frame>> = {
            let mut g = self.shared.lock();
            (at..at + n as u32)
                .map(|b| {
                    g.get_mut(&b).map(|e| {
                        e.1 = true;
                        e.0.clone()
                    })
                })
                .collect()
        };
        if have.iter().all(|f| f.is_some()) {
            return Ok(have.into_iter().flatten().collect());
        }
        let new = self.fetch(at, n)?;
        let mut g = self.shared.lock();
        Ok(new.into_iter().zip(at..).map(|(f, b)| g.entry(b).or_insert((f, true)).0.clone()).collect())
    }

    /// Write a batch's pages: the sums of what was written.
    fn pages(&self, b: &Batch<Frame>) -> Res<Vec<u64>> {
        let mut sums = alloc::vec![0; b.pages.len()];
        let mut order: Vec<usize> = (0..b.pages.len()).collect();
        order.sort_unstable_by_key(|&i| b.pages[i].2);
        let mut buf = buffer(RUN * PAGE)?;
        let mut i = 0;
        while i < order.len() {
            let at = b.pages[order[i]].2;
            let mut n = 0;
            while n < RUN && order.get(i + n).is_some_and(|&k| b.pages[k].2 == at + n as u32) {
                // (Programs may write to it meanwhile: what is copied counts.)
                let d = &mut buf[n * PAGE..(n + 1) * PAGE];
                b.pages[order[i + n]].3.read(0, d);
                sums[order[i + n]] = page_sum(d);
                n += 1;
            }
            self.blocks.write(at, &buf[..n * PAGE])?;
            i += n;
        }
        Ok(sums)
    }

    /// Until everything is on the disk.
    fn commit(&self, f: Option<&Arc<dyn FsFile>>) -> Res<()> {
        self.blocks.commit()?;
        settle(&self.path, f)
    }
}

/// Until a file is on the disk, and all else on its drive.
pub fn settle(path: &FullPath, f: Option<&Arc<dyn FsFile>>) -> Res<()> {
    if let Some(f) = f {
        f.commit().map_err(errno)?;
    }
    crate::fs::sync_volume(path).map_err(errno)?;
    crate::drivers::flush_disks();
    Ok(())
}

fn new_frame(d: &[u8]) -> Res<Frame> {
    let f = Frame::zeroed().ok_or(ENOMEM)?;
    f.write(0, d);
    Ok(f)
}

/// A file system that is only looked after: this is not one of its users.
struct Guest(Arc<FileSys>);

impl Guest {
    fn new(w: &Weak<FileSys>) -> Option<Guest> {
        let f = w.upgrade()?;
        f.store.as_ref()?.guests.fetch_add(1, Ordering::AcqRel);
        Some(Guest(f))
    }
}

impl Drop for Guest {
    fn drop(&mut self) {
        self.0.store.as_ref().unwrap().guests.fetch_sub(1, Ordering::AcqRel);
    }
}

impl core::ops::Deref for Guest {
    type Target = Arc<FileSys>;
    fn deref(&self) -> &Arc<FileSys> {
        &self.0
    }
}

fn all() -> Vec<Guest> {
    ALL.lock().iter().filter_map(Guest::new).collect()
}

/// Whether anybody but who asks has it.
pub fn in_use(f: &Arc<FileSys>) -> bool {
    // (A guest comes and goes in two steps, so one look can be wrong.)
    (0..3).all(|i| {
        if i > 0 {
            sched::sleep_ms(1);
        }
        Arc::strong_count(f) as u32 > 1 + f.store.as_ref().map_or(0, |s| s.guests.load(Ordering::Acquire))
    })
}

/// The last user is done: when this returns its files are closed.
pub fn close(mut f: Arc<FileSys>) {
    while let Err(g) = Arc::try_unwrap(f) {
        sched::sleep_ms(2);
        f = g;
    }
    empty_trash();
}

/// Take up to `n` pages that are on the disk too out of memory: how many.
/// For anybody, with whatever locks held.
pub fn reclaim(n: u64) -> u64 {
    let Some(l) = ALL.try_lock().map(|g| g.iter().filter_map(Guest::new).collect::<Vec<_>>()) else { return 0 };
    let mut got = 0;
    for f in l {
        if got >= n {
            break;
        }
        if let Some(mut g) = f.fs.try_lock() {
            got += g.evict(n - got, 50_000);
        }
        let Some(mut g) = f.store.as_ref().and_then(|s| s.shared.try_lock()) else { continue };
        g.retain(|_, (p, used)| {
            let keep = got >= n || p.users() > 1 || core::mem::take(used);
            got += !keep as u64;
            keep
        });
    }
    got
}

/// Pages in memory that are (or can soon be) on the disk only: /proc's
/// "Cached".
pub fn cached() -> u64 {
    all().iter().map(|f| f.fs.lock().in_memory().0 + f.store.as_ref().map_or(0, |s| s.shared.lock().len() as u64)).sum()
}

/// Before `n` pages come into memory: leave the rest of the system some.
/// May write to the disk.
fn make_room(n: u64) {
    let low = phys::low_water();
    let short = || (low * 3 + n).saturating_sub(phys::free_count());
    if short() == 0 {
        return;
    }
    // (The first pass finds much that was used lately.)
    for _ in 0..3 {
        reclaim(short() + low / 2);
        if short() == 0 {
            return;
        }
    }
    if phys::free_count() < low * 2 {
        for f in all() {
            if f.fs.lock().in_memory().1 > 64 {
                let _ = f.try_out(f.store.as_ref().unwrap());
            }
        }
        reclaim(short());
    }
}

/// sync(), a container's end, and the system's.
pub fn sync_all() {
    for v in all() {
        let Some(s) = v.store.as_ref().filter(|s| s.stays()) else { continue };
        let r = v.sync(None);
        if s.failed.swap(r.is_err(), Ordering::Relaxed) != r.is_err() {
            match r {
                Err(e) => crate::println!("linux: volume {}: cannot be written (error {e})", s.name),
                Ok(()) => crate::println!("linux: volume {}: written again", s.name),
            }
        }
    }
}

/// Volumes nobody uses leave the memory; their files stay.
pub fn trim() {
    let _g = OPENING.lock();
    let l: Vec<(String, Arc<FileSys>)> = VOLUMES.lock().iter().map(|(n, v)| (n.clone(), v.clone())).collect();
    for (n, v) in l {
        VOLUMES.lock().remove(&n);
        // (While OPENING is held nobody new comes.)
        if in_use(&v) || v.sync(None).is_err() {
            VOLUMES.lock().insert(n, v);
        } else {
            close(v);
        }
    }
    empty_trash();
}

pub fn empty_trash() {
    let l = core::mem::take(&mut *TRASH.lock());
    for (p, gone, files) in l {
        drop(files);
        if let (true, Ok(b)) = (gone, Blocks::new(&p)) {
            let _ = b.drive.delete(&p.rel());
            let _ = b.drive.delete(&with_end(&p, "NEW"));
            let _ = b.cut(0);
        }
    }
}

fn keeper() {
    loop {
        sched::sleep_ms(1000);
        for f in all() {
            let s = f.store.as_ref().unwrap();
            if !s.lasting {
                f.fs.lock().tidy();
                let _ = f.shrink(s, &mut s.st.lock(), WAITING as u32);
            }
        }
        sync_all();
        super::saved::save_all();
        make_room(0);
        empty_trash();
    }
}
