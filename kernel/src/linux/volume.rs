//! Volumes that outlast the machine's memory: a file on an OS/2 drive with
//! every change in the order it was made (crates/linux/src/log.rs).
//!
//! The file starts with 512 bytes that say what it is: [`TITLE`], at 32 a
//! number of its own, at 40 the length of the volume's name, at 42 the
//! name. Then come frames. fsync appends what has changed and waits for
//! the disk; a thread does so every second for what nobody waits for. When
//! the file has grown well beyond what the volume holds, it is written
//! anew (as `.NEW`, which then takes its place).

use alloc::collections::BTreeMap;
use alloc::string::{String, ToString};
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use linux_support::errno::*;
use linux_support::fs::Fs;
use linux_support::log::{self, FRAME_HEAD};

use super::frame::Frame;
use super::vfs::FileSys;
use super::{buffer, real_ns, sched, Res};
use crate::fs::path::{self, FullPath};
use crate::fs::FsFile;
use crate::sync::{Mutex, SpinLock};

const TITLE: &[u8; 20] = b"rs2 Linux volume 1\r\n";
const HEAD: usize = 512;
/// More than this waiting in memory is written without being asked.
const WAITING: usize = 4 << 20;
/// Files smaller than this are left as they are.
const SMALL: u64 = 64 << 20;

/// Volumes by name.
pub static VOLUMES: SpinLock<BTreeMap<String, Arc<FileSys>>> = SpinLock::new(BTreeMap::new());

pub struct Store {
    name: String,
    path: FullPath,
    st: Mutex<Out>,
    /// Of what has been logged, how much is on the disk.
    done: AtomicU64,
    failed: AtomicBool,
}

struct Out {
    file: Option<Arc<dyn FsFile>>,
    id: u64,
    end: u64,
    /// Frames for `end` on that could not be written yet.
    late: Vec<u8>,
    /// The size at which to write it anew.
    limit: u64,
}

fn errno(e: u32) -> Errno {
    match e {
        2 | 3 => ENOENT,
        5 | 19 => EROFS,
        8 => ENOMEM,
        32 | 33 => EBUSY,
        112 => ENOSPC,
        _ => EIO,
    }
}

fn write_at(f: &Arc<dyn FsFile>, mut at: u64, mut d: &[u8]) -> Res<()> {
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

fn read_at(f: &Arc<dyn FsFile>, at: u64, d: &mut [u8]) -> Res<usize> {
    let mut n = 0;
    while n < d.len() {
        match f.read(at + n as u64, &mut d[n..]).map_err(errno)? {
            0 => break,
            k => n += k,
        }
    }
    Ok(n)
}

/// Until it is on the disk.
fn commit(f: &Arc<dyn FsFile>, p: &FullPath) -> Res<()> {
    f.commit().and_then(|_| crate::fs::sync_volume(p)).map_err(errno)?;
    crate::drivers::flush_disks();
    Ok(())
}

fn new_number() -> u64 {
    let mut b = [0; 8];
    crate::chardev::random_fill(&mut b);
    u64::from_le_bytes(b)
}

fn head(id: u64, name: &str) -> [u8; HEAD] {
    let mut h = [0; HEAD];
    h[..20].copy_from_slice(TITLE);
    h[32..40].copy_from_slice(&id.to_le_bytes());
    h[40..42].copy_from_slice(&(name.len() as u16).to_le_bytes());
    h[42..42 + name.len()].copy_from_slice(name.as_bytes());
    h
}

fn beside(p: &FullPath) -> String {
    let r = p.rel();
    let stem = r.rfind('.').filter(|&d| !r[d..].contains('\\')).map_or(&r[..], |d| &r[..d]);
    stem.to_string() + ".NEW"
}

/// The volume `name`, kept in the file `at`; whether it is a new one.
pub fn open(name: &str, at: &str) -> Res<(Arc<FileSys>, bool)> {
    if name.len() > 200 {
        return Err(ENAMETOOLONG);
    }
    let empty: [String; 26] = Default::default();
    let path = path::canonical(at, 2, &empty).map_err(errno)?;
    let drive = crate::fs::fs_of(&path).map_err(errno)?;
    let (rel, new) = (path.rel(), beside(&path));
    let file = match drive.open_mode(&rel, 0x12) {
        Ok(f) => {
            // Left over from writing it anew.
            let _ = drive.delete(&new);
            Some(f)
        }
        // It stopped between taking the old one away and naming the new.
        Err(2) if drive.stat(&new).is_ok() => {
            drive.rename(&new, &rel).map_err(errno)?;
            Some(drive.open_mode(&rel, 0x12).map_err(errno)?)
        }
        Err(2) => None,
        Err(e) => return Err(errno(e)),
    };
    let mut fs = Fs::<Frame>::new();
    let (file, id, end, fresh) = match file {
        Some(f) if f.size() >= HEAD as u64 => {
            let mut h = [0; HEAD];
            read_at(&f, 0, &mut h)?;
            if h[..20] != TITLE[..] {
                return Err(EINVAL);
            }
            let id = u64::from_le_bytes(h[32..40].try_into().unwrap());
            let end = replay(&mut fs, &f, id, name)?;
            (f, id, end, end == HEAD as u64)
        }
        f => {
            let f = match f {
                Some(f) => f,
                None => drive.create(&rel, 0).map_err(errno)?,
            };
            let id = new_number();
            write_at(&f, 0, &head(id, name))?;
            commit(&f, &path)?;
            (f, id, HEAD as u64, true)
        }
    };
    fs.settled();
    fs.start_log();
    let out = Out { file: Some(file), id, end, late: Vec::new(), limit: SMALL };
    let store = Store { name: name.into(), path, st: Mutex::new(out), done: AtomicU64::new(0), failed: AtomicBool::new(false) };
    static THREAD: AtomicBool = AtomicBool::new(false);
    if !THREAD.swap(true, Ordering::AcqRel) {
        sched::start(crate::task::kthread::spawn("linuxvol", keeper));
    }
    Ok((FileSys::stored(fs, "volume", store), fresh))
}

/// Read the frames; where the good ones end.
fn replay(fs: &mut Fs<Frame>, f: &Arc<dyn FsFile>, id: u64, name: &str) -> Res<u64> {
    let size = f.size();
    let mut at = HEAD as u64;
    loop {
        let mut h = [0; FRAME_HEAD];
        if read_at(f, at, &mut h)? < FRAME_HEAD {
            break;
        }
        let Some(n) = log::frame_len(&h).filter(|&n| at + (FRAME_HEAD + n) as u64 <= size) else { break };
        let mut d = buffer(n)?;
        if read_at(f, at + FRAME_HEAD as u64, &mut d)? < n || !log::frame_whole(id, at, &h, &d) {
            break;
        }
        fs.replay(&d).inspect_err(|e| crate::println!("linux: volume {name}: error {e} at {at}"))?;
        at += (FRAME_HEAD + n) as u64;
    }
    if at < size {
        crate::println!("linux: volume {name}: the last {} bytes were not finished", size - at);
        f.set_size(at).map_err(errno)?;
    }
    Ok(at)
}

impl FileSys {
    /// Have what was changed on the disk (`only`: of its mappings, those of
    /// this file). Nothing to do for one in memory.
    pub fn sync(&self, only: Option<u64>) -> Res<()> {
        let Some(s) = &self.store else { return Ok(()) };
        let want = self.fs.lock().log_loose(only, real_ns());
        if s.done.load(Ordering::Acquire) >= want {
            return Ok(());
        }
        let mut o = s.st.lock();
        // (Another's turn may have taken this one's along.)
        if s.done.load(Ordering::Acquire) >= want {
            return Ok(());
        }
        let (d, total) = self.fs.lock().drain();
        let place = o.end + o.late.len() as u64;
        // (No frame too large for the reader: records do not span frames,
        // but a frame holds what `ease` lets gather, at most.)
        if !d.is_empty() {
            let id = o.id;
            log::frame(id, place, &d, &mut o.late);
        }
        drop(d);
        let file = o.file.clone().ok_or(EIO)?;
        write_at(&file, o.end, &o.late)?;
        commit(&file, &s.path)?;
        o.end += o.late.len() as u64;
        o.late = Vec::new();
        s.done.store(total, Ordering::Release);
        if o.end > o.limit {
            self.renew(s, &mut o);
        }
        Ok(())
    }

    /// Write out what has gathered in memory, if it is much.
    pub fn ease(&self) {
        if self.store.is_some() && self.fs.lock().log_waiting() > WAITING {
            let _ = self.sync(None);
        }
    }

    /// Write the file anew if it is much larger than what is in it.
    fn renew(&self, s: &Store, o: &mut Out) {
        let copy = {
            let mut g = self.fs.lock();
            let holds = g.usage().0 * 4096;
            o.limit = (holds * 3).max(SMALL);
            // (A copy would part a mapping from its file.)
            if o.end <= o.limit || g.has_loose() || g.log_waiting() > 0 {
                return;
            }
            g.whole()
        };
        if let Err(e) = self.write_anew(s, o, &copy) {
            crate::println!("linux: volume {}: cannot be written anew (error {e})", s.name);
            o.limit = o.end + o.end / 2;
        }
    }

    fn write_anew(&self, s: &Store, o: &mut Out, copy: &Fs<Frame>) -> Res<()> {
        let drive = crate::fs::fs_of(&s.path).map_err(errno)?;
        let (rel, new) = (s.path.rel(), beside(&s.path));
        let _ = drive.delete(&new);
        let id = new_number();
        let mut end = HEAD as u64;
        let r = (|| {
            let f = drive.create(&new, 0).map_err(errno)?;
            write_at(&f, 0, &head(id, &s.name))?;
            copy.dump(1 << 20, &mut |d| {
                let mut b = Vec::with_capacity(d.len() + FRAME_HEAD);
                log::frame(id, end, d, &mut b);
                write_at(&f, end, &b)?;
                end += b.len() as u64;
                Ok(())
            })?;
            commit(&f, &s.path)
        })();
        if r.is_err() {
            let _ = drive.delete(&new);
            return r;
        }
        // From here to the end the new file is the volume, by its own name
        // or by the other's.
        o.file = None;
        let moved = drive.delete(&rel).and_then(|_| drive.rename(&new, &rel));
        let _ = crate::fs::sync_volume(&s.path);
        let f = drive.open_mode(&rel, 0x12).map_err(errno)?;
        o.file = Some(f);
        moved.map_err(errno)?;
        (o.id, o.end) = (id, end);
        Ok(())
    }
}

fn all() -> Vec<Arc<FileSys>> {
    VOLUMES.lock().values().filter(|v| v.store.is_some()).cloned().collect()
}

/// sync(), a container's end, and the system's.
pub fn sync_all() {
    for v in all() {
        let r = v.sync(None);
        let Some(s) = &v.store else { continue };
        // (Said once, not every second.)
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
    sync_all();
    let gone: Vec<Arc<FileSys>> = {
        let mut g = VOLUMES.lock();
        let names: Vec<String> = g.iter().filter(|(_, v)| Arc::strong_count(v) == 1 && v.store.as_ref().is_some_and(|s| s.done.load(Ordering::Acquire) >= v.fs.lock().log_loose(None, 0))).map(|(n, _)| n.clone()).collect();
        names.iter().filter_map(|n| g.remove(n)).collect()
    };
    drop(gone);
}

fn keeper() {
    loop {
        sched::sleep_ms(1000);
        sync_all();
    }
}
