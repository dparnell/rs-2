//! Containers that are there after a restart: what is known of them, on
//! the disk beside their files.
//!
//! In the directory that CONTAINER.EXE names, container 12 has
//!
//! - `C12.CFG`: [`TITLE`], a sum, when it was made, its image's mark, and
//!   its configuration as [`super::ctl`] got it. Written last when a
//!   container is made and deleted first when it goes: files without one
//!   are left over from something that was not finished.
//! - `C12.STA`: whether it has been started, how it ended, and whether
//!   somebody stopped it; when it is to start again (`container update`
//!   changes that).
//! - `C12.LOG`, and before that `C12.OLD`: what it wrote. Records of
//!   'L', the stream, the length (16 bits), a sum (32 bits), the bytes.
//! - `C12.VOL`, `C12.001`...: its own files, on top of its image; `C12V0.VOL`,
//!   `C12V0.001`...: its first volume without a name (volume.rs).
//!
//! After a restart a container is only a [`Saved`] until somebody wants
//! more of it than its line in the list.

use alloc::collections::{BTreeMap, BTreeSet};
use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::Ordering;

use linux_support::errno::*;
use linux_support::log::sum;

use super::restart::Policy;
use super::signal::{self, Info};
use super::volume::{errno, full_path, read_at, settle, write_at, Store};
use super::{ctl, restart, sched, Container, Res, CONTAINERS};
use crate::fs::path::FullPath;
use crate::fs::{fs_of, FsFile};
use crate::sync::{Mutex, SpinLock};

const TITLE: &[u8; 24] = b"rs2 Linux container 1\r\n\x1a";
const HEAD: usize = 48;
const STATE: usize = 32;
/// A log file larger than this becomes the old one.
const LOG_MAX: u64 = 4 << 20;

pub struct Saved {
    pub created: i64,
    /// The mark of the image it was made from.
    pub mark: u64,
    pub config: Vec<u8>,
    /// None: never started. Else its wait status.
    pub ended: Option<i32>,
    /// Somebody stopped it.
    pub by_hand: bool,
    pub policy: Policy,
    pub dir: String,
}

/// Containers nobody has asked for since the start.
pub static SAVED: SpinLock<BTreeMap<u32, Arc<Saved>>> = SpinLock::new(BTreeMap::new());

/// A container's files.
pub struct Keep {
    dir: String,
    id: u32,
    st: Mutex<Written>,
}

#[derive(Default)]
struct Written {
    state: Option<[u8; STATE]>,
    log: Option<Arc<dyn FsFile>>,
    log_end: u64,
    /// The next record of the log to be written.
    next: u64,
}

fn file(dir: &str, id: u32, end: &str) -> Res<FullPath> {
    full_path(&format!("{dir}\\C{id}.{end}"))
}

/// The files of a container's own layer, or of its volume without a name.
pub fn layer(dir: &str, id: u32, volume: Option<usize>) -> (String, String) {
    let n = volume.map_or(format!("C{id}"), |v| format!("C{id}V{v}"));
    let f = format!("{dir}\\{n}.VOL");
    (n, f)
}

/// 11 bytes or so: the container that a file belongs to.
fn owner(name: &str) -> Option<u32> {
    let n = name.strip_prefix(['C', 'c'])?;
    let k = n.find(|c: char| !c.is_ascii_digit())?;
    (matches!(n.as_bytes()[k], b'.' | b'V' | b'v')).then(|| n[..k].parse().ok())?
}

fn read_all(p: &FullPath) -> Res<Vec<u8>> {
    let f = fs_of(p).map_err(errno)?.open_mode(&p.rel(), 0x40).map_err(errno)?;
    let mut b = super::buffer(f.size().min(LOG_MAX * 2) as usize)?;
    let n = read_at(&f, 0, &mut b)?;
    b.truncate(n);
    Ok(b)
}

fn word(b: &[u8], o: usize) -> u64 {
    u64::from_le_bytes(b[o..o + 8].try_into().unwrap())
}

fn load(dir: &str, id: u32) -> Res<Saved> {
    let b = read_all(&file(dir, id, "CFG")?)?;
    if b.len() < HEAD || b[..24] != TITLE[..] || word(&b, 24) != sum(id as u64, &b[32..]) {
        return Err(EPROTO);
    }
    // (Without a state that can be read: it did run, and was cut off.)
    let cut = Some(255 << 8);
    let config = ctl::policy(&b[HEAD..]);
    let (ended, by_hand, policy) = match read_all(&file(dir, id, "STA")?) {
        Ok(s) if s.len() == STATE && word(&s, 24) == sum(id as u64, &s[..24]) => {
            let ended = match word(&s, 0) & 0xff {
                0 => None,
                2 => Some(word(&s, 8) as i32),
                _ => cut,
            };
            // (Without one: as it was made.)
            let policy = match (word(&s, 0) >> 16 & 0xff) as u32 {
                0 => config,
                k => Policy::new(k - 1, (word(&s, 8) >> 32) as u32).unwrap_or(config),
            };
            (ended, word(&s, 0) & 0x100 != 0, policy)
        }
        _ => (cut, false, config),
    };
    Ok(Saved { created: word(&b, 32) as i64, mark: word(&b, 40), config: b[HEAD..].to_vec(), ended, by_hand, policy, dir: dir.into() })
}

/// Learn of the containers in a directory, once.
pub fn restore(dir: &str) -> Res<()> {
    static DONE: Mutex<Vec<String>> = Mutex::new(Vec::new());
    let top = full_path(dir)?;
    let mut done = DONE.lock();
    if done.contains(&top.display()) {
        return Ok(());
    }
    let drive = fs_of(&top).map_err(errno)?;
    let files = match drive.list(&top.rel()) {
        Ok(l) => l,
        // (Not made yet.)
        Err(2 | 3) => return Ok(()),
        Err(e) => return Err(errno(e)),
    };
    let config = |n: &str| n.to_ascii_uppercase().ends_with(".CFG");
    let known: BTreeSet<u32> = files.iter().filter(|f| config(&f.name)).filter_map(|f| owner(&f.name)).collect();
    for f in &files {
        if owner(&f.name).is_some_and(|n| !known.contains(&n)) {
            let _ = drive.delete(&format!("{}\\{}", top.rel(), f.name));
        }
    }
    let mut start = Vec::new();
    for &id in &known {
        ctl::not_before(id + 1);
        match load(dir, id) {
            Ok(s) if ctl::valid(&s.config) => {
                if s.ended.is_some() && s.policy.at_start(s.by_hand) {
                    start.push(id);
                }
                drop(SAVED.lock().insert(id, Arc::new(s)));
            }
            r => crate::println!("linux: container {id} in {} cannot be read (error {})", top.display(), r.err().unwrap_or(EPROTO)),
        }
    }
    done.push(top.display());
    restart::at_start(start);
    Ok(())
}

/// A container's files go. (Those of its layers when nobody has them any
/// more; if that is nobody now, `all`.)
pub fn delete(dir: &str, id: u32, all: bool) -> Res<()> {
    let cfg = file(dir, id, "CFG")?;
    let drive = fs_of(&cfg).map_err(errno)?;
    drive.delete(&cfg.rel()).map_err(errno)?;
    settle(&cfg, None)?;
    let top = full_path(dir)?;
    for f in drive.list(&top.rel()).map_err(errno)? {
        let up = f.name.to_ascii_uppercase();
        let small = [".STA", ".LOG", ".OLD"].iter().any(|e| up.ends_with(e));
        if owner(&up) == Some(id) && (all || small) {
            let _ = drive.delete(&format!("{}\\{}", top.rel(), f.name));
        }
    }
    Ok(())
}

impl Keep {
    /// Of a new container (all its other files are there).
    pub fn new(dir: &str, id: u32, created: i64, mark: u64, config: &[u8]) -> Res<Keep> {
        let mut b = TITLE.to_vec();
        b.extend_from_slice(&[0; 8]);
        b.extend_from_slice(&created.to_le_bytes());
        b.extend_from_slice(&mark.to_le_bytes());
        b.extend_from_slice(config);
        let s = sum(id as u64, &b[32..]);
        b[24..32].copy_from_slice(&s.to_le_bytes());
        let k = Keep { dir: dir.into(), id, st: Mutex::new(Written::default()) };
        k.state(&mut k.st.lock(), None, true, false, ctl::policy(config), created)?;
        // (Under another name until it is whole.)
        let (new, cfg) = (file(dir, id, "CF1")?, file(dir, id, "CFG")?);
        let drive = fs_of(&cfg).map_err(errno)?;
        let _ = drive.delete(&new.rel());
        let f = drive.create(&new.rel(), 0).map_err(errno)?;
        write_at(&f, 0, &b)?;
        settle(&new, Some(&f))?;
        drop(f);
        drive.rename(&new.rel(), &cfg.rel()).map_err(errno)?;
        settle(&cfg, None)?;
        Ok(k)
    }

    /// Of one from before the start: with what it wrote.
    pub fn old(dir: &str, id: u32, log: &ctl::Log) -> Keep {
        let mut w = Written::default();
        for end in ["OLD", "LOG"] {
            let b = file(dir, id, end).and_then(|p| read_all(&p)).unwrap_or_default();
            let mut o = 0;
            while let Some(h) = b.get(o..o + 8).filter(|h| h[0] == b'L') {
                let n = u16::from_le_bytes([h[2], h[3]]) as usize;
                let Some(d) = b.get(o + 8..o + 8 + n).filter(|d| h[4..8] == (sum(h[1] as u64, d) as u32).to_le_bytes()) else { break };
                log.put(h[1], d);
                o += 8 + n;
            }
            w.log_end = o as u64;
        }
        w.next = log.end();
        Keep { dir: dir.into(), id, st: Mutex::new(w) }
    }

    /// Whether these are files of this container's own (not a volume with a
    /// name).
    pub fn owns(&self, s: &Store) -> bool {
        let f = s.file();
        full_path(&self.dir).is_ok_and(|d| f.strip_prefix(&d.display()).and_then(|f| f.strip_prefix('\\')).and_then(owner) == Some(self.id))
    }

    pub fn delete(&self) -> Res<()> {
        // (What is being written is written first.)
        let mut w = self.st.lock();
        w.log = None;
        w.next = u64::MAX;
        delete(&self.dir, self.id, false)
    }

    fn state(&self, w: &mut Written, ended: Option<i32>, fresh: bool, by_hand: bool, policy: Policy, at: i64) -> Res<()> {
        let mut b = [0; STATE];
        let (kind, status) = if fresh { (0u64, 0) } else { ended.map_or((1, 0), |e| (2, e as u32 as u64)) };
        let (way, most) = policy.numbers();
        b[..8].copy_from_slice(&(kind | (by_hand as u64) << 8 | (way as u64 + 1) << 16).to_le_bytes());
        b[8..16].copy_from_slice(&(status | (most as u64) << 32).to_le_bytes());
        b[16..24].copy_from_slice(&at.to_le_bytes());
        let s = sum(self.id as u64, &b[..24]);
        b[24..].copy_from_slice(&s.to_le_bytes());
        if w.state == Some(b) {
            return Ok(());
        }
        let p = file(&self.dir, self.id, "STA")?;
        let drive = fs_of(&p).map_err(errno)?;
        let f = match drive.open_mode(&p.rel(), 0x12) {
            Err(2) => drive.create(&p.rel(), 0),
            r => r,
        };
        let f = f.map_err(errno)?;
        write_at(&f, 0, &b)?;
        settle(&p, Some(&f))?;
        w.state = Some(b);
        Ok(())
    }

    /// What `c` has written since the last time.
    fn log(&self, w: &mut Written, c: &Container) -> Res<()> {
        loop {
            let (next, l) = c.io.log.from(w.next, 256 << 10);
            if l.is_empty() {
                return Ok(());
            }
            let mut b = Vec::new();
            for (stream, d) in &l {
                b.extend_from_slice(&[b'L', *stream]);
                b.extend_from_slice(&(d.len() as u16).to_le_bytes());
                b.extend_from_slice(&(sum(*stream as u64, d) as u32).to_le_bytes());
                b.extend_from_slice(d);
            }
            let p = file(&self.dir, self.id, "LOG")?;
            let drive = fs_of(&p).map_err(errno)?;
            if w.log_end > LOG_MAX {
                w.log = None;
                let old = file(&self.dir, self.id, "OLD")?.rel();
                let _ = drive.delete(&old);
                drive.rename(&p.rel(), &old).map_err(errno)?;
                w.log_end = 0;
            }
            if w.log.is_none() {
                let f = match drive.open_mode(&p.rel(), 0x42) {
                    Err(2) => drive.create(&p.rel(), 0),
                    r => r,
                };
                let f = f.map_err(errno)?;
                // (Behind the last whole record.)
                if f.size() > w.log_end {
                    f.set_size(w.log_end).map_err(errno)?;
                }
                w.log = Some(f);
            }
            write_at(w.log.as_ref().unwrap(), w.log_end, &b)?;
            w.log_end += b.len() as u64;
            w.next = next;
        }
    }
}

/// Have the state and the output of `c` on the disk as they are now.
pub fn save(c: &Container) -> Res<()> {
    let Some(k) = &c.keep else { return Ok(()) };
    let mut w = k.st.lock();
    if w.next == u64::MAX {
        return Ok(());
    }
    let ended = *c.ended.lock();
    let at = if ended.is_some() { c.stopped_at.load(Ordering::Relaxed) } else { c.started };
    let r = k.log(&mut w, c);
    let by_hand = c.again.lock().by_hand;
    // (Not in the call: the lock would be held while the disk is written.)
    let policy = *c.policy.lock();
    k.state(&mut w, ended, ctl::fresh(c.id), by_hand, policy, at)?;
    r
}

pub fn save_all() {
    let l: Vec<Arc<Container>> = CONTAINERS.lock().values().cloned().collect();
    for c in l {
        // (What cannot be written now is tried again.)
        let _ = save(&c);
    }
}

/// The system goes down: containers get the signal they want to be stopped
/// with, and some seconds.
pub fn stop_all() {
    restart::down();
    let l: Vec<Arc<Container>> = CONTAINERS.lock().values().filter(|c| c.running() && !ctl::fresh(c.id)).cloned().collect();
    for c in &l {
        if let Some(p) = c.proc(1) {
            signal::send(&p, Info::kernel(c.stop_signal), false);
        }
    }
    for t in 0..1000 {
        if l.iter().all(|c| !c.running()) {
            return;
        }
        if t == 800 {
            l.iter().filter_map(|c| c.proc(1)).for_each(|p| signal::send(&p, Info::kernel(signal::SIGKILL), true));
        }
        sched::sleep_ms(10);
    }
}
