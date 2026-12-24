//! Reading folders in the background, so that a directory that is slow
//! to read (a share over a wireless network, a diskette) does not hold
//! up the shell's windows.
//!
//! A worker thread does all the file calls a folder's objects need: the
//! listing, for each file its .CLASSINFO, .TYPE, .LONGNAME and .ICON
//! extended attributes (one request a file, and none for a file without
//! any), then the icons that are in the files themselves. It touches
//! neither objects nor windows. The shell's thread takes what there is
//! from it at a timer (TID_READ, 50 ms, only while a folder is read; as
//! timer messages come after all others, input goes first), wakes the
//! objects a few at a time and adds them to the folder's views. While it
//! does, what the worker read stands in for the file calls (`known_ea`,
//! `known_attr`, `file_icon`), so the classes' code asks the server for
//! nothing.
//!
//! Who opens a folder waits for up to QUICK_MS: a folder read by then
//! comes up complete, as it always did.
//!
//! What the Network folder and those in it show (groups, servers, shares:
//! connections.rs) is asked for in the same way, all at once.
//!
//! There are two kinds of reading: `ensure` and `refresh` read all of a
//! folder; `sync` looks what other programs made or deleted in the open
//! folders (fs::sync_open_folders). A program that asks for a folder's
//! content (wpPopulate, wpQueryContent) gets all of it, read there and
//! then, and ends the reading here.

use alloc::collections::{BTreeMap, BTreeSet, VecDeque};
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, Ordering};

use crate::classes_gen::m;
use crate::connections::{self, Found, What};
use crate::pm::{QMsg, WinDispatchMsg, WinPeekMsg, WinDestroyPointer, WinQuerySysPointer, WinStartTimer, WinStopTimer};
use crate::util::*;
use crate::{fs, obj, view, wps};

pub const TID_READ: u32 = 0x5734;
const TICK_MS: u32 = 50;
/// How long opening a folder waits for its reading to be done.
const QUICK_MS: u32 = 250;
/// How long the shell's thread works on what was read at a time.
const SLICE_MS: u32 = 60;

/// The longest a folder that is slow to list goes unlooked at.
const SYNC_MAX_MS: u32 = 30_000;

/// What is read of each file.
const EAS: [&[u8]; 4] = [b".CLASSINFO", b".TYPE", b".LONGNAME", b".ICON"];
const ICON: usize = 3;

unsafe extern "C" {
    #[link_name = "PMWIN.800"]
    fn WinQueryAnchorBlock(h: u32) -> u32;
    #[link_name = "SOM.61"]
    fn somResolveByName(obj: usize, name: *const u8) -> usize;
}

/// A small lock for what both threads touch.
struct Lock<T> {
    busy: AtomicBool,
    v: core::cell::UnsafeCell<T>,
}

unsafe impl<T> Sync for Lock<T> {}
unsafe impl<T> Send for Lock<T> {}

impl<T> Lock<T> {
    const fn new(v: T) -> Self {
        Lock { busy: AtomicBool::new(false), v: core::cell::UnsafeCell::new(v) }
    }

    fn with<R>(&self, f: impl FnOnce(&mut T) -> R) -> R {
        while self.busy.compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed).is_err() {
            unsafe { os2::DosSleep(0) };
        }
        let r = f(unsafe { &mut *self.v.get() });
        self.busy.store(false, Ordering::Release);
        r
    }
}

/// FILESTATUS3 as its bytes.
type Stat = [u8; 24];

fn attr_of(s: &Stat) -> u32 {
    u32::from_le_bytes([s[20], s[21], s[22], s[23]])
}

struct Entry {
    name: Vec<u8>,
    stat: Stat,
    /// The values of EAS (empty: the file has none); None: not known.
    eas: Option<Vec<Vec<u8>>>,
}

impl Entry {
    fn hidden(&self) -> bool {
        attr_of(&self.stat) & 0x02 != 0
    }

    /// Whether the icon is in the file or its .ICON (else it is the one
    /// of its kind).
    fn has_icon(&self) -> bool {
        self.eas.as_ref().is_none_or(|e| !e[ICON].is_empty())
            || attr_of(&self.stat) & FILE_DIRECTORY == 0 && matches!(extension(&self.name).as_slice(), b"EXE" | b"DLL" | b"ICO" | b"PTR" | b"LNK")
    }
}

/// What the worker has for the shell's thread.
#[derive(Default)]
struct Got {
    entries: Vec<Entry>,
    icons: Vec<(Vec<u8>, u32)>,
    /// The folder's .ICONPOS (a whole reading).
    iconpos: Option<Vec<u8>>,
    failed: bool,
    done: bool,
}

struct Job {
    dir: Vec<u8>,
    /// Only what other programs changed: `known` names are not read.
    sync: bool,
    /// Names (in capitals) with an object that needs nothing (sync) or no
    /// icon (a whole reading).
    known: BTreeSet<Vec<u8>>,
    stop: AtomicBool,
    got: Lock<Got>,
}

// ---- The worker ----

/// The values of EAS in an FEA2LIST.
fn list_eas(fea: &[u8]) -> Option<Vec<Vec<u8>>> {
    let d = |o: usize| fea.get(o..o + 4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]) as usize);
    let total = d(0)?.min(fea.len());
    let mut out = alloc::vec![Vec::new(); EAS.len()];
    let mut at = 4;
    while at + 8 <= total {
        let next = d(at)?;
        let (cn, cv) = (fea[at + 5] as usize, u16::from_le_bytes([fea[at + 6], fea[at + 7]]) as usize);
        let name = fea.get(at + 8..at + 8 + cn)?;
        let v = fea.get(at + 9 + cn..at + 9 + cn + cv)?;
        if let Some(i) = EAS.iter().position(|n| n.eq_ignore_ascii_case(name)) {
            // That there is an icon is enough: a pointer is made of it.
            out[i] = if i == ICON { v[..v.len().min(2)].iter().copied().chain([0, 0]).collect() } else { v.to_vec() };
            if cv == 0 {
                out[i].clear();
            }
        }
        if next == 0 {
            break;
        }
        at += next;
    }
    Some(out)
}

/// A GEA2LIST naming EAS.
fn gea_list() -> Vec<u8> {
    let mut b = alloc::vec![0u8; 4];
    for (i, n) in EAS.iter().enumerate() {
        let len = (4 + 1 + n.len() + 1 + 3) & !3;
        let start = b.len();
        b.extend_from_slice(&(if i + 1 < EAS.len() { len as u32 } else { 0 }).to_le_bytes());
        b.push(n.len() as u8);
        b.extend_from_slice(n);
        b.resize(start + len, 0);
    }
    let cb = b.len() as u32;
    b[..4].copy_from_slice(&cb.to_le_bytes());
    b
}

/// EAS of one file.
fn eas_of(path: &[u8], gea: &[u8]) -> Option<Vec<Vec<u8>>> {
    let cb = 0x11000usize;
    let mut fea = alloc::vec![0u8; cb];
    fea[..4].copy_from_slice(&(cb as u32).to_le_bytes());
    let eaop: [u32; 3] = [gea.as_ptr() as u32, fea.as_mut_ptr() as u32, 0];
    let p = z(path);
    if unsafe { os2::DosQueryPathInfo(p.as_ptr(), 3, eaop.as_ptr() as *mut u8, 12) } != 0 {
        return None;
    }
    list_eas(&fea)
}

/// List `dir`, with the EAs or without, until `f` says no. False when it
/// could not be read (as opposed to: there is nothing in it).
fn each(dir: &[u8], gea: Option<&[u8]>, f: &mut dyn FnMut(Entry) -> bool) -> bool {
    const NO_MORE_FILES: u32 = 18;
    const EAS_DIDNT_FIT: u32 = 275;
    let spec = z(&join(dir, b"*"));
    // An EAOP2 is before the entries (FIL_QUERYEASFROMLIST); room for the
    // most EAs a file can have.
    let (level, base, cb) = if gea.is_some() { (3, 12, 0x20000) } else { (1, 0, 0x4000) };
    let mut buf = alloc::vec![0u8; cb];
    if let Some(g) = gea {
        buf[..4].copy_from_slice(&(g.as_ptr() as u32).to_le_bytes());
    }
    let mut h = 0xffff_ffffu32;
    let mut count = 8u32;
    // Directories, hidden, system, read-only and archived files too.
    let mut rc = unsafe { os2::DosFindFirst(spec.as_ptr(), &mut h, 0x37, buf.as_mut_ptr(), cb as u32, &mut count, level) };
    if rc != 0 && rc != EAS_DIDNT_FIT {
        return rc == NO_MORE_FILES || rc == 2;
    }
    let mut ok = true;
    'all: loop {
        let mut off = base;
        for _ in 0..count {
            let e = &buf[off..];
            let next = u32::from_le_bytes([e[0], e[1], e[2], e[3]]) as usize;
            let mut stat = [0u8; 24];
            stat.copy_from_slice(&e[4..28]);
            let mut at = 28;
            let mut eas = None;
            if gea.is_some() {
                let n = u32::from_le_bytes([e[28], e[29], e[30], e[31]]) as usize;
                if rc == EAS_DIDNT_FIT {
                    at += 4;
                } else {
                    eas = list_eas(&e[28..28 + n]);
                    at += n;
                }
            }
            let name = e[at + 1..at + 1 + e[at] as usize].to_vec();
            if name != b"." && name != b".." && !f(Entry { name, stat, eas }) {
                break 'all;
            }
            if next == 0 {
                break;
            }
            off += next;
        }
        count = 8;
        rc = unsafe { os2::DosFindNext(h, buf.as_mut_ptr(), cb as u32, &mut count) };
        if rc != 0 && rc != EAS_DIDNT_FIT {
            ok = rc == NO_MORE_FILES;
            break;
        }
    }
    unsafe { os2::DosFindClose(h) };
    ok
}

unsafe extern "C" fn worker(param: u32) {
    let job = unsafe { Arc::from_raw(param as *const Job) };
    let gea = gea_list();
    let going = || !job.stop.load(Ordering::Relaxed);
    let mut want: Vec<Vec<u8>> = Vec::new();
    let ok;
    if job.sync {
        ok = (job.dir.len() == 3 || attributes_now(&job.dir).is_some_and(|a| a & FILE_DIRECTORY != 0)) && {
            let mut list = Vec::new();
            let ok = each(&job.dir, None, &mut |e| {
                list.push(e);
                going()
            });
            for e in &mut list {
                if !e.hidden() && !job.known.contains(&e.name.to_ascii_uppercase()) && going() {
                    e.eas = eas_of(&join(&job.dir, &e.name), &gea);
                    if e.has_icon() {
                        want.push(e.name.clone());
                    }
                }
            }
            job.got.with(|g| g.entries = list);
            ok
        };
    } else {
        let pos = ea_read_now(&job.dir, b".ICONPOS").unwrap_or_default();
        job.got.with(|g| g.iconpos = Some(pos));
        ok = each(&job.dir, Some(&gea), &mut |e| {
            if !e.hidden() && e.has_icon() && !job.known.contains(&e.name.to_ascii_uppercase()) {
                want.push(e.name.clone());
            }
            job.got.with(|g| g.entries.push(e));
            going()
        });
    }
    for name in want {
        if !going() {
            break;
        }
        let p = z(&join(&job.dir, &name));
        let h = unsafe { fs::Rs2LoadFileIcon(p.as_ptr(), 0) };
        job.got.with(|g| g.icons.push((name.to_ascii_uppercase(), h)));
    }
    job.got.with(|g| {
        g.failed = !ok;
        g.done = true;
    });
}

// ---- What was read, in place of the file calls ----

struct Ahead {
    stat: Stat,
    eas: Option<Vec<Vec<u8>>>,
    has_icon: bool,
    /// The icon from the file (0: not read yet, or taken).
    icon: u32,
}

/// The files (by path, in capitals) whose objects are woken just now.
static KNOWN: Lock<BTreeMap<Vec<u8>, Ahead>> = Lock::new(BTreeMap::new());

/// Icons shown for their kind until the files' own are read: (path in
/// capitals, pointer).
static mut STANDINS: Vec<(Vec<u8>, u32)> = Vec::new();

fn standins() -> &'static mut Vec<(Vec<u8>, u32)> {
    unsafe { &mut *(&raw mut STANDINS) }
}

/// A file's attributes, if they were just read.
pub fn known_attr(path: &[u8]) -> Option<u32> {
    KNOWN.with(|k| if k.is_empty() { None } else { k.get(&path.to_ascii_uppercase()).map(|a| attr_of(&a.stat)) })
}

/// An EA (from its type word on), if the file's were just read; empty:
/// it has none.
pub fn known_ea(path: &[u8], name: &[u8]) -> Option<Vec<u8>> {
    KNOWN.with(|k| {
        if k.is_empty() {
            return None;
        }
        let i = EAS.iter().position(|n| n.eq_ignore_ascii_case(name))?;
        Some(k.get(&path.to_ascii_uppercase())?.eas.as_ref()?[i].clone())
    })
}

/// A file's icon (WinLoadFileIcon): what was read of it, or a stand-in
/// until it is.
pub fn file_icon(path: &[u8]) -> u32 {
    let up = path.to_ascii_uppercase();
    let known = KNOWN.with(|k| k.get_mut(&up).map(|a| (core::mem::take(&mut a.icon), a.has_icon, attr_of(&a.stat) & FILE_DIRECTORY != 0)));
    let Some((icon, has_icon, dir)) = known else {
        let p = z(path);
        return unsafe { fs::Rs2LoadFileIcon(p.as_ptr(), 0) };
    };
    if icon != 0 {
        return icon;
    }
    let kind = if dir {
        pmwin::sysptr::SPTR_FOLDER
    } else if matches!(extension(path).as_slice(), b"EXE" | b"COM" | b"CMD" | b"BAT") {
        pmwin::sysptr::SPTR_PROGRAM
    } else {
        pmwin::sysptr::SPTR_FILE
    };
    let h = unsafe { WinQuerySysPointer(1, kind as i32, 1) };
    if has_icon && h != 0 {
        standins().push((up, h));
    }
    h
}

/// What is known of an open folder's files, for its Details view, its
/// sort order and its icons' places.
struct Cache {
    dir: Vec<u8>,
    stats: BTreeMap<Vec<u8>, Stat>,
    iconpos: Option<Vec<u8>>,
    /// When it was looked at last (`sync`) and how long that took (ms).
    read: u32,
    took: u32,
    /// A view shows the folder. Once none does, what is known of a
    /// share's folder may be old: it is shown, and read again (`ensure`).
    open: bool,
}

static mut CACHES: Vec<Cache> = Vec::new();

fn caches() -> &'static mut Vec<Cache> {
    unsafe { &mut *(&raw mut CACHES) }
}

fn cache_find(dir: &[u8]) -> Option<&'static mut Cache> {
    caches().iter_mut().find(|c| eq_nocase(&c.dir, dir))
}

fn cache(dir: &[u8]) -> &'static mut Cache {
    if cache_find(dir).is_none() {
        caches().push(Cache { dir: dir.to_vec(), stats: BTreeMap::new(), iconpos: None, read: 0, took: 0, open: true });
    }
    cache_find(dir).unwrap()
}

/// A file's sizes, dates and attributes: as its open folder was read
/// last, else asked for now.
pub fn stat(path: &[u8]) -> Option<os2::FileStatus3> {
    let (dir, name) = split_path(path);
    // A server or share has none (and would have to be asked).
    if matches!(network_depth(path), 1 | 2) {
        return None;
    }
    let mut st = os2::FileStatus3::default();
    if let Some(s) = cache_find(&dir).and_then(|c| c.stats.get(&name.to_ascii_uppercase())) {
        unsafe { core::ptr::copy_nonoverlapping(s.as_ptr(), &mut st as *mut _ as *mut u8, s.len()) };
        return Some(st);
    }
    // It comes with the rest of its folder.
    if reads().iter().any(|r| !r.job.sync && eq_nocase(&r.job.dir, &dir)) {
        return None;
    }
    let c = z(path);
    (unsafe { os2::DosQueryPathInfo(c.as_ptr(), 1, &mut st as *mut _ as *mut u8, core::mem::size_of::<os2::FileStatus3>() as u32) } == 0).then_some(st)
}

/// An open folder's .ICONPOS as read last or written (None: not known).
pub fn iconpos(dir: &[u8]) -> Option<Vec<u8>> {
    cache_find(dir)?.iconpos.clone()
}

pub fn iconpos_written(dir: &[u8], v: &[u8]) {
    if let Some(p) = cache_find(dir).and_then(|c| c.iconpos.as_mut()) {
        *p = [&EAT_BINARY.to_le_bytes()[..], &(v.len() as u16).to_le_bytes(), v].concat();
    }
}

// ---- The shell's side ----

struct Read {
    id: u32,
    folder: usize,
    job: Arc<Job>,
    entries: VecDeque<Entry>,
    icons: BTreeMap<Vec<u8>, u32>,
    failed: bool,
    done: bool,
    /// The names there are, in capitals.
    names: BTreeSet<Vec<u8>>,
    /// The folder's content when the reading began.
    before: Vec<usize>,
    /// Paths of objects renamed or gone since: what was read of them
    /// may be older than that.
    touched: Vec<Vec<u8>>,
    /// The views were shown before it was done, and are filled again when
    /// it is (a refresh); icons were given places (kept at the end).
    late: bool,
    refill: bool,
    placed: bool,
    began: u32,
}

static mut READS: Vec<Read> = Vec::new();

fn reads() -> &'static mut Vec<Read> {
    unsafe { &mut *(&raw mut READS) }
}

fn ms() -> u32 {
    let mut v = 0u32;
    // QSV_MS_COUNT
    unsafe { os2::DosQuerySysInfo(14, 14, &mut v as *mut u32 as _, 4) };
    v
}

/// Whether a folder is read by this module: a directory whose class
/// populates as WPFolder does; the desktop is read at once, at the
/// shell's start. Without the shell's desktop there is no timer.
fn plain(folder: usize) -> bool {
    view::desktop_client() != 0
        && wps::is(folder, "WPFolder")
        && !wps::is(folder, "WPDesktop")
        && !fs::path(folder).is_empty()
        && unsafe { somResolveByName(folder, b"wpPopulate\0".as_ptr()) } == fs::populate_method()
}

/// Whether all of `folder` is being read (some of its objects are not
/// there yet).
pub fn reading(folder: usize) -> bool {
    reads().iter().any(|r| r.folder == folder && !r.job.sync) || nets().iter().any(|n| n.folder == folder)
}

/// Icons got places in a view of a folder that is being read: they are
/// kept when it is done.
pub fn placed(folder: usize) {
    if let Some(r) = reads().iter_mut().find(|r| r.folder == folder && !r.job.sync) {
        r.placed = true;
    }
}

/// An object leaves its path (renamed, or gone).
pub fn touched(path: &[u8]) {
    for r in reads() {
        r.touched.push(path.to_ascii_uppercase());
    }
}

fn begin(folder: usize, sync: bool) -> bool {
    let dir = fs::path(folder);
    let mut known = BTreeSet::new();
    if sync {
        for &o in fs::content_now(folder) {
            if let Some((d, n)) = wps::path_of(o).map(|p| split_path(&p)) {
                if eq_nocase(&d, &dir) {
                    known.insert(n.to_ascii_uppercase());
                }
            }
        }
    } else {
        for e in wps::awake().iter().filter(|e| !e.path.is_empty() && obj::d(e.obj).icon != 0) {
            let (d, n) = split_path(&e.path);
            if eq_nocase(&d, &dir) {
                known.insert(n.to_ascii_uppercase());
            }
        }
    }
    if !sync {
        cache(&dir).open = true;
    }
    let job = Arc::new(Job { dir, sync, known, stop: AtomicBool::new(false), got: Lock::new(Got::default()) });
    let param = Arc::into_raw(job.clone()) as u32;
    let mut tid = 0;
    if unsafe { os2::DosCreateThread(&mut tid, worker, param, 0, 64 * 1024) } != 0 {
        drop(unsafe { Arc::from_raw(param as *const Job) });
        return false;
    }
    static mut NEXT: u32 = 0;
    let id = unsafe {
        NEXT = NEXT.wrapping_add(1);
        NEXT
    };
    reads().push(Read {
        id,
        folder,
        job,
        entries: VecDeque::new(),
        icons: BTreeMap::new(),
        failed: false,
        done: false,
        names: BTreeSet::new(),
        before: fs::content_now(folder).to_vec(),
        touched: Vec::new(),
        late: false,
        refill: false,
        placed: false,
        began: ms(),
    });
    true
}

fn start_timer() {
    let c = view::desktop_client();
    unsafe { WinStartTimer(WinQueryAnchorBlock(c), c, TID_READ, TICK_MS) };
}

/// Wait a moment for a reading just begun, and wake what there is. True
/// if it goes on.
fn quick(folder: usize) -> bool {
    let began = ms();
    let Some(job) = reads().iter().find(|r| r.folder == folder && !r.job.sync).map(|r| r.job.clone()) else { return false };
    while !job.got.with(|g| g.done) && ms().wrapping_sub(began) < QUICK_MS {
        unsafe { os2::DosSleep(4) };
    }
    step(folder, false, QUICK_MS);
    let Some(r) = reads().iter_mut().find(|r| r.folder == folder && !r.job.sync) else { return false };
    r.late = true;
    start_timer();
    view::show_reading(folder, true);
    true
}

/// A folder's view needs its content: read it, if it is not. True while
/// that goes on, and the content is what there is so far.
pub fn ensure(folder: usize) -> bool {
    if reading(folder) {
        return true;
    }
    if !wps::is(folder, "WPFolder") {
        return false;
    }
    if fs::populated(folder) {
        // The files of a share that has not been shown for a while: their
        // sizes and dates are not asked for one by one.
        let dir = fs::path(folder);
        return on_server(&dir) && plain(folder) && cache_find(&dir).is_none_or(|c| !c.open) && refresh(folder) == Some(true);
    }
    if let Some(w) = network(folder) {
        ask(folder, w, false);
        return quick_net(folder);
    }
    if !plain(folder) {
        return false;
    }
    begin(folder, false) && quick(folder)
}

fn on_server(path: &[u8]) -> bool {
    match path {
        [d, b':', ..] => crate::icons::is_remote((d.to_ascii_uppercase().wrapping_sub(b'A') as u32).wrapping_add(1)),
        _ => network_depth(path) > 1,
    }
}

/// Read a folder again. None: this module does not do it; else whether
/// it goes on.
pub fn refresh(folder: usize) -> Option<bool> {
    if reading(folder) {
        return Some(true);
    }
    if let Some(w) = network(folder) {
        ask(folder, w, false);
        let on = quick_net(folder);
        if let Some(n) = nets().iter_mut().find(|n| n.folder == folder) {
            n.refill = true;
        }
        return Some(on);
    }
    if !plain(folder) {
        return None;
    }
    end(folder);
    if !begin(folder, false) {
        return None;
    }
    let on = quick(folder);
    if on {
        if let Some(r) = reads().iter_mut().find(|r| r.folder == folder) {
            r.refill = true;
        }
    }
    Some(on)
}

/// Look for what other programs did in a folder's directory. One that
/// takes long to read is looked at less often.
pub fn sync(folder: usize) {
    if reads().iter().any(|r| r.folder == folder) || fs::path(folder).is_empty() || network_depth(&fs::path(folder)) == 1 {
        return;
    }
    if cache_find(&fs::path(folder)).is_some_and(|c| c.took > 100 && ms().wrapping_sub(c.read) < c.took.saturating_mul(8).min(SYNC_MAX_MS)) {
        return;
    }
    if begin(folder, true) {
        start_timer();
    }
}

// ---- Network folders ----
//
// The Network folder's groups, a group's servers and a server's shares
// (connections.rs): one question each, whose answer comes all at once.

struct NetJob {
    what: What,
    found: Lock<Option<Found>>,
}

struct Net {
    folder: usize,
    job: Arc<NetJob>,
    refill: bool,
    /// The user has been asked to log on.
    asked: bool,
}

static mut NETS: Vec<Net> = Vec::new();

fn nets() -> &'static mut Vec<Net> {
    unsafe { &mut *(&raw mut NETS) }
}

unsafe extern "C" fn net_worker(param: u32) {
    let job = unsafe { Arc::from_raw(param as *const NetJob) };
    let found = connections::fetch(&job.what);
    job.found.with(|f| *f = Some(found));
}

/// Run `f`, a call that may take long (a server's answer to a logon), on
/// a thread of its own while this one goes on with its messages, as it
/// does for a dialog. `f` touches neither objects nor windows.
pub fn meanwhile<R: 'static>(f: impl FnOnce() -> R + 'static) -> R {
    type Work = alloc::boxed::Box<dyn FnOnce()>;
    unsafe extern "C" fn run(param: u32) {
        (unsafe { alloc::boxed::Box::from_raw(param as *mut Work) })()
    }
    const PM_REMOVE: u32 = 1;
    const WM_QUIT: u32 = 0x002a;
    let out = Arc::new(Lock::new(None));
    let put = out.clone();
    let work: Work = alloc::boxed::Box::new(move || {
        let r = f();
        put.with(|o| *o = Some(r));
    });
    let param = alloc::boxed::Box::into_raw(alloc::boxed::Box::new(work)) as u32;
    let mut tid = 0;
    if unsafe { os2::DosCreateThread(&mut tid, run, param, 0, 64 * 1024) } != 0 {
        unsafe { run(param) };
    }
    let hab = unsafe { WinQueryAnchorBlock(1) };
    let mut quit = false;
    let r = loop {
        if let Some(r) = out.with(|o| o.take()) {
            break r;
        }
        let mut q = QMsg::default();
        if !quit && unsafe { WinPeekMsg(hab, &mut q, 0, 0, 0, PM_REMOVE) } != 0 {
            if q.msg == WM_QUIT {
                quit = true;
            } else {
                unsafe { WinDispatchMsg(hab, &q) };
            }
        } else {
            unsafe { os2::DosSleep(10) };
        }
    };
    if quit {
        unsafe { crate::pm::WinPostMsg(0, WM_QUIT, 0, 0) };
    }
    r
}

/// The root folder of a drive that is a server's share (0: none). What
/// waking it needs is read by a worker, as `meanwhile`.
pub fn remote_root(path: &[u8]) -> usize {
    if let Some(o) = wps::by_path(path) {
        return o;
    }
    let p = path.to_vec();
    let eas = meanwhile(move || eas_of(&ea_holder(&p), &gea_list())).unwrap_or_else(|| alloc::vec![Vec::new(); EAS.len()]);
    let mut stat = [0u8; 24];
    stat[20] = FILE_DIRECTORY as u8;
    let mut map = BTreeMap::new();
    map.insert(path.to_ascii_uppercase(), Ahead { stat, has_icon: !eas[ICON].is_empty(), eas: Some(eas), icon: 0 });
    let old = KNOWN.with(|k| core::mem::replace(k, map));
    let o = wps::object_from_path(path);
    if o != 0 {
        obj::call(m::WPObject::wpQueryIcon, &[o]);
    }
    KNOWN.with(|k| *k = old);
    o
}

fn network(folder: usize) -> Option<What> {
    if view::desktop_client() == 0 {
        return None;
    }
    connections::what(folder, unsafe { somResolveByName(folder, b"wpPopulate\0".as_ptr()) })
}

/// Ask the network for a folder's objects.
fn ask(folder: usize, what: What, asked: bool) {
    if !fs::populated(folder) {
        if matches!(what, What::Groups) {
            connections::own_content(folder);
            // Not all of it yet.
            fs::set_populated(folder, false);
        } else {
            for o in fs::abstract_objects(folder) {
                fs::take_in(folder, o);
            }
        }
    }
    let job = Arc::new(NetJob { what, found: Lock::new(None) });
    let param = Arc::into_raw(job.clone()) as u32;
    let mut tid = 0;
    if unsafe { os2::DosCreateThread(&mut tid, net_worker, param, 0, 64 * 1024) } != 0 {
        unsafe { net_worker(param) };
    }
    nets().push(Net { folder, job, refill: false, asked });
}

fn quick_net(folder: usize) -> bool {
    let began = ms();
    let Some(job) = nets().iter().find(|n| n.folder == folder).map(|n| n.job.clone()) else { return false };
    while job.found.with(|f| f.is_none()) && ms().wrapping_sub(began) < QUICK_MS {
        unsafe { os2::DosSleep(4) };
    }
    step_net(folder, false);
    if !nets().iter().any(|n| n.folder == folder) {
        return false;
    }
    start_timer();
    view::show_reading(folder, true);
    true
}

/// The answer for a network folder, if it is there. Without `show` (its
/// window is about to come up) one that asks the user something waits.
fn step_net(folder: usize, show: bool) {
    let Some(i) = nets().iter().position(|n| n.folder == folder) else { return };
    if !view::shows(folder) || !wps::awake().iter().any(|e| e.obj == folder) {
        nets().remove(i);
        return;
    }
    let Some(found) = nets()[i].job.found.with(|f| if !show && f.as_ref().is_some_and(|f| f.asks()) { None } else { f.take() }) else { return };
    // Off the list first: a dialog lets the timer go on.
    let n = nets().remove(i);
    fs::set_populated(folder, true);
    if !connections::apply(folder, found, n.asked) {
        if view::shows(folder) && !reading(folder) {
            ask(folder, n.job.what.clone(), true);
            nets().last_mut().unwrap().refill = n.refill;
            start_timer();
            view::show_reading(folder, true);
        }
        return;
    }
    if show {
        if !reading(folder) {
            view::show_reading(folder, false);
        }
        view::read_done(folder, n.refill, false);
    }
}

/// Forget the caches of folders without a view (`open`: the others),
/// but for those of servers.
pub fn prune(open: &[usize]) {
    let dirs: Vec<Vec<u8>> = open.iter().map(|&f| fs::path(f)).collect();
    caches().retain_mut(|c| {
        let open = dirs.iter().any(|d| eq_nocase(d, &c.dir)) || reads().iter().any(|r| eq_nocase(&r.job.dir, &c.dir));
        c.open &= open;
        open || on_server(&c.dir)
    });
}

/// End a folder's reading as it is. True if all of it was being read.
pub fn end(folder: usize) -> bool {
    let asking = nets().len();
    nets().retain(|n| n.folder != folder);
    let mut whole = nets().len() != asking;
    while let Some(i) = reads().iter().position(|r| r.folder == folder) {
        let r = reads().remove(i);
        whole |= !r.job.sync;
        finish(r);
    }
    whole
}

/// A reading is over: pointers nobody took go. An icon that was not read
/// is loaded when it is asked for next.
fn finish(r: Read) {
    r.job.stop.store(true, Ordering::Relaxed);
    let rest = r.job.got.with(|g| core::mem::take(&mut g.icons));
    for h in r.icons.into_values().chain(rest.into_iter().map(|x| x.1)).filter(|&h| h != 0) {
        unsafe { WinDestroyPointer(h) };
    }
    standins().retain(|(p, h)| {
        if !eq_nocase(&split_path(p).0, &r.job.dir) {
            return true;
        }
        if let Some(o) = wps::by_path(p).filter(|&o| obj::d(o).icon == *h) {
            obj::d(o).icon = 0;
        }
        false
    });
}

/// The timer: what was read since.
pub fn tick() {
    let folders: Vec<usize> = reads().iter().map(|r| r.folder).collect();
    for f in folders {
        step(f, true, SLICE_MS);
    }
    let folders: Vec<usize> = nets().iter().map(|n| n.folder).collect();
    for f in folders {
        step_net(f, true);
    }
    if reads().is_empty() && nets().is_empty() {
        let c = view::desktop_client();
        unsafe { WinStopTimer(WinQueryAnchorBlock(c), c, TID_READ) };
    }
}

fn read_of(folder: usize) -> Option<&'static mut Read> {
    reads().iter_mut().find(|r| r.folder == folder)
}

/// Take what the worker has and wake the objects for it, for about
/// `slice` ms. `show`: the folder's views get them (else they are filled
/// after this).
fn step(folder: usize, show: bool, slice: u32) {
    let began = ms();
    // Its last view was closed, or its drive went.
    if !view::shows(folder) || !wps::awake().iter().any(|e| e.obj == folder) {
        end(folder);
        return;
    }
    let Some(r) = read_of(folder) else { return };
    let dir = r.job.dir.clone();
    // The folder has moved.
    if !eq_nocase(&fs::path(folder), &dir) {
        end(folder);
        return;
    }
    let got = r.job.got.with(|g| Got { done: g.done, failed: g.failed, ..core::mem::replace(g, Got { done: g.done, failed: g.failed, ..Got::default() }) });
    r.done = got.done;
    r.failed = got.failed;
    r.icons.extend(got.icons);
    if got.iconpos.is_some() {
        cache(&dir).iconpos = got.iconpos;
    }
    if r.job.sync {
        if r.done {
            let r = reads().remove(reads().iter().position(|x| x.folder == folder).unwrap());
            changes(folder, r, got.entries);
        }
        return;
    }
    let c = cache(&dir);
    for e in &got.entries {
        c.stats.insert(e.name.to_ascii_uppercase(), e.stat);
    }
    r.entries.extend(got.entries);
    // Waking objects runs their classes' code, which may end this reading
    // (by asking for the content): it is looked up again each time.
    let id = r.id;
    loop {
        let Some(r) = reads().iter_mut().find(|r| r.id == id) else { return };
        if r.entries.is_empty() {
            break;
        }
        let n = r.entries.len().min(32);
        let some: Vec<Entry> = r.entries.drain(..n).filter(|e| !e.hidden()).collect();
        r.names.extend(some.iter().map(|e| e.name.to_ascii_uppercase()));
        let some = untouched(some, r);
        let new = with_known(&dir, some, &mut r.icons, |paths| {
            let mut new = Vec::new();
            for p in paths {
                let o = wps::object_from_path(p);
                if o != 0 && fs::take_in(folder, o) {
                    new.push(o);
                } else if o != 0 && obj::d(o).no_icon {
                    // (It may have got an icon since.)
                    fs::no_own_icon(o);
                }
            }
            for &o in &new {
                // Its icon, from what is known now.
                obj::call(m::WPObject::wpQueryIcon, &[o]);
            }
            new
        });
        if show {
            view::added_many(folder, &new);
        }
        if ms().wrapping_sub(began) >= slice {
            return;
        }
    }
    while let Some((name, h)) = reads().iter_mut().find(|r| r.id == id).and_then(|r| r.icons.pop_first()) {
        icon_read(&join(&dir, &name), h);
        if ms().wrapping_sub(began) >= slice {
            return;
        }
    }
    if let Some(i) = reads().iter().position(|r| r.id == id && r.done) {
        let r = reads().remove(i);
        complete(folder, r, show);
    }
}

/// Without what has been renamed or deleted since the reading began.
fn untouched(v: Vec<Entry>, r: &Read) -> Vec<Entry> {
    if r.touched.is_empty() {
        return v;
    }
    v.into_iter().filter(|e| !r.touched.contains(&join(&r.job.dir, &e.name).to_ascii_uppercase())).collect()
}

/// Run `f` for the paths of `entries` while what was read of them stands
/// in for file calls.
fn with_known<R>(dir: &[u8], entries: Vec<Entry>, icons: &mut BTreeMap<Vec<u8>, u32>, f: impl FnOnce(&[Vec<u8>]) -> R) -> R {
    let paths: Vec<Vec<u8>> = entries.iter().map(|e| join(dir, &e.name)).collect();
    let map = entries
        .into_iter()
        .zip(&paths)
        .map(|(e, p)| {
            let icon = icons.remove(&e.name.to_ascii_uppercase()).unwrap_or(0);
            (p.to_ascii_uppercase(), Ahead { has_icon: e.has_icon(), stat: e.stat, eas: e.eas, icon })
        })
        .collect();
    let old = KNOWN.with(|k| core::mem::replace(k, map));
    let r = f(&paths);
    let map = KNOWN.with(|k| core::mem::replace(k, old));
    for a in map.into_values().filter(|a| a.icon != 0) {
        unsafe { WinDestroyPointer(a.icon) };
    }
    r
}

/// A file's own icon has been read: its object shows it in place of the
/// stand-in.
fn icon_read(path: &[u8], h: u32) {
    let up = path.to_ascii_uppercase();
    let stand = standins().iter().position(|s| s.0 == up).map(|i| standins().swap_remove(i).1);
    if h == 0 {
        return;
    }
    match (stand, wps::by_path(path)) {
        (Some(s), Some(o)) if obj::d(o).icon == s => {
            obj::d(o).icon = h;
            view::changed(o);
            unsafe { WinDestroyPointer(s) };
        }
        _ => {
            unsafe { WinDestroyPointer(h) };
        }
    }
}

/// Objects of `folder` whose files are not in `names`: they go. Only of
/// `before`, the content when the reading began, and not of what was
/// renamed since.
fn drop_gone(folder: usize, r: &Read, names: &BTreeSet<Vec<u8>>) {
    let gone: Vec<usize> = fs::content_now(folder)
        .iter()
        .copied()
        .filter(|o| r.before.contains(o))
        .filter(|&o| {
            wps::path_of(o).is_some_and(|q| {
                let (d, n) = split_path(&q);
                eq_nocase(&d, &r.job.dir) && !names.contains(&n.to_ascii_uppercase()) && (!r.job.sync || r.job.known.contains(&n.to_ascii_uppercase()))
            })
        })
        .collect();
    for o in gone {
        wps::call("WPFolder", m::WPFolder::wpDeleteFromContent, &[folder, o]);
        wps::unregister(o);
    }
}

/// All of a folder has been read: what is no longer there goes, the
/// abstract objects kept in it come.
fn complete(folder: usize, r: Read, show: bool) {
    if !r.failed {
        drop_gone(folder, &r, &r.names);
    }
    let kept = fs::abstract_objects(folder);
    let old: Vec<usize> = fs::content_now(folder).iter().copied().filter(|&o| r.before.contains(&o) && wps::path_of(o).is_none() && !kept.contains(&o)).collect();
    for o in old {
        wps::call("WPFolder", m::WPFolder::wpDeleteFromContent, &[folder, o]);
    }
    let new: Vec<usize> = kept.into_iter().filter(|&o| fs::take_in(folder, o)).collect();
    fs::set_populated(folder, true);
    let (late, refill, placed) = (r.late, r.refill, r.placed);
    finish(r);
    if show {
        view::added_many(folder, &new);
        view::read_done(folder, refill, placed);
    }
    if late {
        view::show_reading(folder, false);
    }
}

/// What other programs made or deleted in a folder's directory.
fn changes(folder: usize, mut r: Read, entries: Vec<Entry>) {
    let c = cache(&r.job.dir);
    c.read = ms();
    c.took = c.read.wrapping_sub(r.began);
    if r.failed {
        finish(r);
        return;
    }
    let names: BTreeSet<Vec<u8>> = entries.iter().filter(|e| !e.hidden()).map(|e| e.name.to_ascii_uppercase()).collect();
    cache(&r.job.dir).stats = entries.iter().map(|e| (e.name.to_ascii_uppercase(), e.stat)).collect();
    drop_gone(folder, &r, &names);
    let come: Vec<Entry> = entries.into_iter().filter(|e| !e.hidden() && !r.job.known.contains(&e.name.to_ascii_uppercase())).collect();
    let come = untouched(come, &r);
    if !come.is_empty() {
        let dir = r.job.dir.clone();
        with_known(&dir, come, &mut r.icons, |paths| {
            for p in paths {
                if wps::by_path(p).is_some_and(|o| fs::content_now(folder).contains(&o)) {
                    continue;
                }
                let o = wps::object_from_path(p);
                if o != 0 && !fs::content_now(folder).contains(&o) {
                    wps::call("WPFolder", m::WPFolder::wpAddToContent, &[folder, o]);
                }
            }
        });
    }
    finish(r);
}
