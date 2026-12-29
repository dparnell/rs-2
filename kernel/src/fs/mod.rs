//! Virtual file system: drive letters, open files, devices.
//!
//! File systems implement [`FileSystem`] (the role of an OS/2 IFS); paths
//! handed to them are relative to the volume root with `\` separators.

pub mod block;
pub mod cache;
pub mod iostat;
pub mod namecache;
pub mod cdaudio;
pub mod cdrom;
pub mod ea;
pub mod exfatfs;
pub mod extfs;
pub mod fatfs;
pub mod hostfs;
pub mod hpfsfs;
pub mod image;
pub mod iso9660;
pub mod udffs;
pub mod jfsfs;
pub mod ntfsfs;
pub mod path;
pub mod redir;
pub mod redirproc;
mod redircache;
pub mod removable;
pub mod unicode;

use alloc::collections::BTreeMap;
use alloc::string::{String, ToString};
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU32, Ordering};

pub use ea::Ea;
pub use path::FullPath;

use crate::api::err;
use crate::sync::SpinLock;

/// File attributes (FILE_*).
pub mod attr {
    pub const NORMAL: u32 = 0x00;
    pub const READONLY: u32 = 0x01;
    pub const HIDDEN: u32 = 0x02;
    pub const SYSTEM: u32 = 0x04;
    pub const DIRECTORY: u32 = 0x10;
    pub const ARCHIVED: u32 = 0x20;
}

/// Packed FDATE/FTIME pair.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Stamp {
    pub date: u16,
    pub time: u16,
}

#[derive(Clone, Debug, Default)]
pub struct FileInfo {
    pub name: String,
    pub attr: u32,
    pub size: u64,
    pub alloc: u64,
    pub created: Stamp,
    pub accessed: Stamp,
    pub modified: Stamp,
    /// Non-zero if the file has extended attributes (their size as the
    /// file system stores them; the API computes list sizes itself).
    pub ea_size: u32,
}

impl FileInfo {
    pub fn is_dir(&self) -> bool {
        self.attr & attr::DIRECTORY != 0
    }
}

/// Fields to change with set_info; None leaves a field alone.
#[derive(Clone, Debug, Default)]
pub struct SetInfo {
    pub attr: Option<u32>,
    pub created: Option<Stamp>,
    pub accessed: Option<Stamp>,
    pub modified: Option<Stamp>,
}

#[derive(Clone, Debug, Default)]
pub struct VolumeInfo {
    pub serial: u32,
    pub label: String,
    pub sectors_per_unit: u32,
    pub units: u32,
    pub free_units: u32,
    pub bytes_per_sector: u32,
}

pub trait FileSystem: Send + Sync {
    /// File system name as reported by DosQueryFSAttach ("FAT", "HPFS").
    fn name(&self) -> &'static str;
    fn stat(&self, path: &str) -> Result<FileInfo, u32>;
    fn list(&self, dir: &str) -> Result<Vec<FileInfo>, u32>;
    fn open(&self, path: &str) -> Result<Arc<dyn FsFile>, u32>;
    /// Create a new, empty file; fails if it exists.
    fn create(&self, path: &str, attr: u32) -> Result<Arc<dyn FsFile>, u32>;
    /// [`FileSystem::open`] for an open mode's access and sharing mode
    /// (`mode::*`). Opens on this machine are checked against each other by
    /// [`OpenFile`]; a network file system passes the mode on, so that the
    /// server checks other machines'.
    fn open_mode(&self, path: &str, _omode: u32) -> Result<Arc<dyn FsFile>, u32> {
        self.open(path)
    }
    /// [`FileSystem::create`] with the open mode's sharing mode.
    fn create_mode(&self, path: &str, attr: u32, _omode: u32) -> Result<Arc<dyn FsFile>, u32> {
        self.create(path, attr)
    }
    fn delete(&self, path: &str) -> Result<(), u32>;
    fn mkdir(&self, path: &str) -> Result<(), u32>;
    fn rmdir(&self, path: &str) -> Result<(), u32>;
    fn rename(&self, from: &str, to: &str) -> Result<(), u32>;
    fn set_info(&self, path: &str, info: &SetInfo) -> Result<(), u32>;
    fn volume(&self) -> Result<VolumeInfo, u32>;
    fn set_label(&self, _label: &str) -> Result<(), u32> {
        Err(err::NOT_SUPPORTED)
    }
    /// Maximum length of a path component (8.3 file systems: 12).
    fn max_component(&self) -> usize {
        255
    }
    /// The volume was not shut down cleanly: CHKDSK has to look at it.
    fn needs_check(&self) -> bool {
        false
    }
    /// The system is shutting down: write everything out and mark the
    /// volume clean.
    fn shutdown(&self) {}
    /// The volume's block device, for DASD access and remounting.
    fn device(&self) -> Option<Arc<dyn block::BlockDev>> {
        None
    }
    /// All extended attributes of a file or directory.
    fn read_eas(&self, _path: &str) -> Result<Vec<Ea>, u32> {
        Ok(Vec::new())
    }
    /// Replace all extended attributes of a file or directory (names
    /// upper-cased, no empty values; an empty list removes them).
    fn write_eas(&self, _path: &str, _eas: &[Ea]) -> Result<(), u32> {
        Err(err::EAS_NOT_SUPPORTED)
    }
    /// A network drive's remote name (`\\SERVER\SHARE`): DosQueryFSAttach
    /// reports it as FSAT_REMOTEDRV with this as its data.
    fn remote_name(&self) -> Option<String> {
        None
    }
    /// Something outside this system may change its files unnoticed.
    fn shared_outside(&self) -> bool {
        false
    }
    /// A drive for removable media that mounts each medium itself
    /// (`removable::Removable`).
    fn removable(&self) -> bool {
        false
    }
    /// Such a drive: forget the volume mounted, the medium may differ.
    fn forget_medium(&self) {}
}

pub trait FsFile: Send + Sync {
    fn read(&self, off: u64, buf: &mut [u8]) -> Result<usize, u32>;
    fn write(&self, off: u64, data: &[u8]) -> Result<usize, u32>;
    fn size(&self) -> u64;
    fn set_size(&self, size: u64) -> Result<(), u32>;
    fn info(&self) -> FileInfo;
    /// `info().attr` alone (where `info` has more to find out).
    fn attr(&self) -> u32 {
        self.info().attr
    }
    fn set_info(&self, info: &SetInfo) -> Result<(), u32>;
    fn flush(&self) -> Result<(), u32> {
        Ok(())
    }
    /// DosResetBuffer: what was written is to be on the disk.
    fn commit(&self) -> Result<(), u32> {
        self.flush()
    }
    /// A byte-range lock this machine has granted: a network file system
    /// asks the server too (ERROR_LOCK_VIOLATION, without waiting, if
    /// another machine is in the way).
    fn lock(&self, _off: u64, _len: u64, _shared: bool) -> Result<(), u32> {
        Ok(())
    }
    fn unlock(&self, _off: u64, _len: u64) {}
    /// Where the data is on the volume's device: (offset in the file,
    /// length, offset on the device), in bytes, without gaps. For the swap
    /// file, on the file systems the system is installed on.
    fn disk_runs(&self) -> Result<Vec<(u64, u64, u64)>, u32> {
        Err(err::NOT_SUPPORTED)
    }
    /// `set_size` for the swap file: what a new part holds does not matter.
    fn grow_raw(&self, size: u64) -> Result<(), u32> {
        self.set_size(size)
    }
    fn read_eas(&self) -> Result<Vec<Ea>, u32> {
        Ok(Vec::new())
    }
    fn write_eas(&self, _eas: &[Ea]) -> Result<(), u32> {
        Err(err::EAS_NOT_SUPPORTED)
    }
}

static DRIVES: SpinLock<[Option<Arc<dyn FileSystem>>; 26]> = SpinLock::new([const { None }; 26]);

/// Drives (bit 0 = A:) whose volume was not shut down cleanly when it was
/// mounted, until CHKDSK /F has been over it (its remount). Looked at
/// when mounting, as the dirty flag on the disk also goes up as soon as
/// this boot writes to a clean volume.
static UNCHECKED: AtomicU32 = AtomicU32::new(0);

/// Record whether drive `d`'s newly mounted volume needs a check.
fn note_unchecked(d: u8, fs: &dyn FileSystem) {
    // A diskette drive's medium comes and goes (and reading it may pop
    // up a hard error): not checked at boot.
    if !fs.removable() && fs.needs_check() {
        UNCHECKED.fetch_or(1 << d, Ordering::SeqCst);
    } else {
        UNCHECKED.fetch_and(!(1 << d), Ordering::SeqCst);
    }
}

/// Drive `d` was not shut down cleanly and CHKDSK /F has not checked it
/// since: nothing should write to it that need not.
pub fn unchecked(d: u8) -> bool {
    d < 26 && UNCHECKED.load(Ordering::SeqCst) & 1 << d != 0
}

/// Mount whatever file system a volume holds: FAT, then HPFS, JFS, ext2/3/4
/// (read-only), exFAT, NTFS (read-only). `dev` is wrapped for
/// hard-error pop-ups here. The name of the file system found, or None.
pub fn probe_mount(dev: Arc<dyn block::BlockDev>) -> Option<(Arc<dyn FileSystem>, &'static str)> {
    let wrapped = crate::api::harderr::wrap(dev.clone());
    if let Ok(fs) = fatfs::FatFs::mount(wrapped.clone()) {
        return Some((fs, "FAT"));
    }
    if hpfsfs::probe(&dev) {
        if let Ok(fs) = hpfsfs::HpfsFs::mount(wrapped.clone()) {
            return Some((fs, "HPFS"));
        }
    }
    if jfsfs::probe(&dev) {
        if let Ok(fs) = jfsfs::JfsFs::mount(wrapped.clone()) {
            return Some((fs, "JFS"));
        }
    }
    if extfs::probe(&dev) {
        if let Ok(fs) = extfs::ExtFs::mount(wrapped.clone()) {
            let name = fs.name();
            return Some((fs, name));
        }
    }
    if exfatfs::probe(&dev) {
        if let Ok(fs) = exfatfs::ExfatFs::mount(wrapped.clone()) {
            return Some((fs, "exFAT"));
        }
    }
    if ntfsfs::probe(&dev) {
        if let Ok(fs) = ntfsfs::NtfsFs::mount(wrapped.clone()) {
            return Some((fs, "NTFS"));
        }
    }
    None
}

/// Held while drive letters change: mounting, unmounting, remounting, and
/// by whoever picks a free letter (drivers::next_letter) until it is
/// mounted (the hot-plug thread, NET USE). Recursive and sleeping: a
/// remount reads the disk under it. Taken outside the file systems'
/// locks.
pub static MOUNTING: crate::sync::RecursiveLock = crate::sync::RecursiveLock::new();

pub fn mount(drive: u8, fs: Arc<dyn FileSystem>) {
    let _m = MOUNTING.lock();
    crate::println!("drive {}: {} file system", (b'A' + drive) as char, fs.name());
    // Hard-error pop-ups name the drive; record it now, while no file
    // system lock is held.
    if let Some(dev) = fs.device() {
        crate::api::harderr::note_drive(Arc::as_ptr(&dev) as *const () as usize, drive);
    }
    note_unchecked(drive, &*fs);
    // The file system it replaces goes after the lock: dropping it may
    // write its cache out (a sleeping lock and disk I/O).
    let old = DRIVES.lock()[drive as usize].replace(namecache::wrap(fs));
    drop(old);
}

/// Remove drive `d` (its medium went away). Open files keep the file
/// system object; their I/O fails once the device is gone.
pub fn unmount(drive: u8) {
    let _m = MOUNTING.lock();
    let fs = DRIVES.lock()[drive as usize].take();
    if let Some(fs) = fs {
        if let Some(c) = fs.device().as_deref().and_then(|d| d.cache()) {
            c.detach();
        }
        crate::println!("drive {}: removed", (b'A' + drive) as char);
    }
}

pub fn drive(d: u8) -> Option<Arc<dyn FileSystem>> {
    if d >= redir::UNC_BASE {
        return redir::unc_fs(d);
    }
    if locked_by_other(d) {
        return None;
    }
    DRIVES.lock().get(d as usize).cloned().flatten()
}

/// Bit mask of valid drives (bit 0 = A:).
pub fn drive_map() -> u32 {
    DRIVES.lock().iter().enumerate().filter(|(_, d)| d.is_some()).fold(0, |m, (i, _)| m | 1 << i)
}

/// The file system for a path, or ERROR_INVALID_DRIVE.
pub fn fs_of(p: &FullPath) -> Result<Arc<dyn FileSystem>, u32> {
    if locked_by_other(p.drive) {
        return Err(err::DRIVE_LOCKED);
    }
    drive(p.drive).ok_or(err::INVALID_DRIVE)
}

// ---- Volume locking and remounting (DASD access) ----

/// Process holding DSK_LOCKDRIVE on each drive (0 = not locked).
static LOCKS: SpinLock<[u32; 26]> = SpinLock::new([0; 26]);

fn current_pid() -> u32 {
    crate::task::sched::current_opt().and_then(|t| t.process()).map_or(0, |p| p.pid)
}

/// True if another process has locked drive `d`.
pub fn locked_by_other(d: u8) -> bool {
    let owner = LOCKS.lock().get(d as usize).copied().unwrap_or(0);
    owner != 0 && owner != current_pid()
}

/// How many files are open on drive `d`.
pub fn open_count(d: u8) -> usize {
    let prefix = FullPath { drive: d, parts: Vec::new() }.display().to_ascii_uppercase();
    SHARES.lock().iter().filter(|(k, v)| k.starts_with(&prefix) && !v.is_empty()).count()
}

/// DSK_LOCKDRIVE: fails while files are open on the drive.
pub fn lock_drive(d: u8) -> Result<(), u32> {
    let prefix = alloc::format!("{}:", (b'A' + d) as char);
    // SHARES stays held while LOCKS is set: an open registers its share
    // under SHARES after checking LOCKS (OpenFile::new), so one or the
    // other fails.
    let shares = SHARES.lock();
    if shares.keys().any(|k| k.starts_with(&prefix)) {
        return Err(err::DRIVE_LOCKED);
    }
    let pid = current_pid();
    let mut l = LOCKS.lock();
    if l[d as usize] != 0 && l[d as usize] != pid {
        return Err(err::DRIVE_LOCKED);
    }
    l[d as usize] = pid;
    Ok(())
}

pub fn unlock_drive(d: u8) {
    LOCKS.lock()[d as usize] = 0;
}

/// Recognise the file system on `dev`: the boot sector names HPFS
/// volumes, otherwise FAT is tried first. A volume nothing recognises is
/// still mounted so that FORMAT can open it.
pub fn probe_volume(dev: Arc<dyn block::BlockDev>) -> Arc<dyn FileSystem> {
    // Hard errors of the volume's device go through the pop-up.
    let dev = crate::api::harderr::wrap(dev);
    let mut bs = alloc::vec![0u8; dev.sector_size().max(512)];
    let ok = dev.read(0, &mut bs).is_ok();
    let hpfs_boot = ok && (&bs[54..58] == b"HPFS" || &bs[54..57] == b"JFS");
    if !hpfs_boot {
        if let Ok(fs) = fatfs::FatFs::mount(dev.clone()) {
            return fs;
        }
    }
    if hpfsfs::probe(&dev) {
        if let Ok(fs) = hpfsfs::HpfsFs::mount(dev.clone()) {
            return fs;
        }
    }
    if jfsfs::probe(&dev) {
        if let Ok(fs) = jfsfs::JfsFs::mount(dev.clone()) {
            return fs;
        }
    }
    if extfs::probe(&dev) {
        if let Ok(fs) = extfs::ExtFs::mount(dev.clone()) {
            return fs;
        }
    }
    if exfatfs::probe(&dev) {
        if let Ok(fs) = exfatfs::ExfatFs::mount(dev.clone()) {
            return fs;
        }
    }
    if ntfsfs::probe(&dev) {
        if let Ok(fs) = ntfsfs::NtfsFs::mount(dev.clone()) {
            return fs;
        }
    }
    if hpfs_boot {
        if let Ok(fs) = fatfs::FatFs::mount(dev.clone()) {
            return fs;
        }
    }
    Arc::new(Unformatted(dev))
}

/// Write out what the block cache holds for the volume of `p`.
pub fn sync_volume(p: &FullPath) -> Result<(), u32> {
    match fs_of(p)?.device().as_deref().and_then(|d| d.cache()) {
        Some(c) => c.sync(),
        None => Ok(()),
    }
}

/// Mount drive `d` again after its volume was rewritten (FORMAT, CHKDSK /F).
pub fn remount(d: u8) -> Result<(), u32> {
    // No unmount, mount or other remount of the letter meanwhile.
    let _m = MOUNTING.lock();
    let cur = DRIVES.lock()[d as usize].clone().ok_or(err::INVALID_DRIVE)?;
    if cur.removable() {
        // A diskette drive mounts the medium itself when next used.
        cur.forget_medium();
        crate::trace!("drive {}: medium forgotten", (b'A' + d) as char);
        return Ok(());
    }
    if matches!(cur.name(), "CDFS" | "UDF") {
        // A disc (or its image) cannot have been rewritten; a CD drive
        // looks at the disc in it again when next used.
        cur.forget_medium();
        return Ok(());
    }
    let dev = cur.device().ok_or(err::INVALID_DRIVE)?;
    drop(cur);
    // A new medium, or a volume rewritten behind the file system's back.
    if let Some(c) = dev.cache() {
        let _ = c.sync_invalidate();
    }
    let fs = probe_volume(dev);
    note_unchecked(d, &*fs);
    crate::trace!("drive {}: remounted ({})", (b'A' + d) as char, fs.name());
    let old = DRIVES.lock()[d as usize].replace(namecache::wrap(fs));
    drop(old);
    Ok(())
}

/// A volume without a recognised file system.
struct Unformatted(Arc<dyn block::BlockDev>);

impl FileSystem for Unformatted {
    fn name(&self) -> &'static str {
        "UNKNOWN"
    }
    fn stat(&self, _: &str) -> Result<FileInfo, u32> {
        Err(err::NOT_READY)
    }
    fn list(&self, _: &str) -> Result<Vec<FileInfo>, u32> {
        Err(err::NOT_READY)
    }
    fn open(&self, _: &str) -> Result<Arc<dyn FsFile>, u32> {
        Err(err::NOT_READY)
    }
    fn create(&self, _: &str, _: u32) -> Result<Arc<dyn FsFile>, u32> {
        Err(err::NOT_READY)
    }
    fn delete(&self, _: &str) -> Result<(), u32> {
        Err(err::NOT_READY)
    }
    fn mkdir(&self, _: &str) -> Result<(), u32> {
        Err(err::NOT_READY)
    }
    fn rmdir(&self, _: &str) -> Result<(), u32> {
        Err(err::NOT_READY)
    }
    fn rename(&self, _: &str, _: &str) -> Result<(), u32> {
        Err(err::NOT_READY)
    }
    fn set_info(&self, _: &str, _: &SetInfo) -> Result<(), u32> {
        Err(err::NOT_READY)
    }
    fn volume(&self) -> Result<VolumeInfo, u32> {
        Err(err::NOT_READY)
    }
    fn device(&self) -> Option<Arc<dyn block::BlockDev>> {
        Some(self.0.clone())
    }
}

/// A drive opened with OPEN_FLAGS_DASD: the volume as a sequence of
/// sectors. Closing the last handle releases a lock taken through it and
/// remounts the volume if it was written.
pub struct Dasd {
    pub drive: u8,
    pub dev: Arc<dyn block::BlockDev>,
    pub pos: crate::sync::Mutex<u64>,
    pub locked: core::sync::atomic::AtomicBool,
    pub written: core::sync::atomic::AtomicBool,
}

impl Dasd {
    pub fn new(drive: u8, dev: Arc<dyn block::BlockDev>) -> Arc<Dasd> {
        Arc::new(Dasd {
            drive,
            dev,
            pos: crate::sync::Mutex::new(0),
            locked: core::sync::atomic::AtomicBool::new(false),
            written: core::sync::atomic::AtomicBool::new(false),
        })
    }

    /// Remount if the volume was written since the last remount.
    pub fn remount_if_written(&self) {
        if self.written.swap(false, Ordering::Relaxed) {
            let _ = remount(self.drive);
        }
    }
}

impl Drop for Dasd {
    fn drop(&mut self) {
        if self.locked.load(Ordering::Relaxed) {
            unlock_drive(self.drive);
        }
        self.remount_if_written();
    }
}

/// Current time as an FDATE/FTIME pair.
pub fn now() -> Stamp {
    let t = crate::rtc::now();
    let f = fat::Timestamp::new(t.year, t.month, t.day, t.hour, t.minute, t.second);
    Stamp { date: f.date, time: f.time }
}

/// UTC seconds since 1970, as NTFS, ext4, servers and the host keep file
/// times, as local date and time.
pub fn stamp_of_utc(secs: u64) -> Stamp {
    let local = crate::rtc::utc_to_local(secs.min(u32::MAX as u64) as i64);
    let (date, time) = hpfs::time::to_dos(local.clamp(0, u32::MAX as i64) as u32);
    Stamp { date, time }
}

/// A local date and time as UTC seconds since 1970 (0 for an empty one).
pub fn utc_of_stamp(s: Stamp) -> u64 {
    match hpfs::time::from_dos(s.date, s.time) {
        0 => 0,
        t => crate::rtc::local_to_utc(t as i64).max(0) as u64,
    }
}

// ---- Devices ----

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Device {
    Con,
    Nul,
    Kbd,
    Screen,
    Clock,
    DosDev,
    Char(CharDev),
}

/// Character devices other than the console ones (`crate::chardev`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CharDev {
    /// COM1-COM4 (0-based).
    Com(u8),
    /// LPT1-LPT3 (0-based).
    Lpt(u8),
    Mouse,
    Pointer,
    /// RANDOM$: the entropy source (virtio-rng, else RDRAND).
    Random,
    /// RESMGR$: the resource manager (crate::resmgr).
    ResMgr,
    /// TOUCH$: the touch screen's settings and calibration (crate::touch).
    Touch,
    /// A module's device (crate::ddk::chardev): its name's slot and the
    /// registration it was opened under.
    Module { slot: u8, epoch: u32 },
    /// OEMHLP$: machine information (crate::api::oemdev).
    OemHlp,
    /// TESTCFG$: bus, ROM and port queries for installers
    /// (crate::api::oemdev).
    TestCfg,
    /// APM$: power management (crate::api::oemdev).
    Apm,
}

impl CharDev {
    pub fn name(&self) -> String {
        match self {
            CharDev::Com(n) => alloc::format!("\\DEV\\COM{}", n + 1),
            CharDev::Lpt(n) => alloc::format!("\\DEV\\LPT{}", n + 1),
            CharDev::Mouse => String::from("\\DEV\\MOUSE$"),
            CharDev::Pointer => String::from("\\DEV\\POINTER$"),
            CharDev::Random => String::from("\\DEV\\RANDOM$"),
            CharDev::ResMgr => String::from("\\DEV\\RESMGR$"),
            CharDev::Touch => String::from("\\DEV\\TOUCH$"),
            CharDev::Module { slot, .. } => crate::ddk::chardev::name(*slot),
            CharDev::OemHlp => String::from("\\DEV\\OEMHLP$"),
            CharDev::TestCfg => String::from("\\DEV\\TESTCFG$"),
            CharDev::Apm => String::from("\\DEV\\APM$"),
        }
    }
}

/// Recognise device names (`CON`, `NUL`, `\DEV\KBD$`, `CON.TXT`, `COM2:`, ...).
pub fn device_name(path: &str) -> Option<Device> {
    let path = path.strip_suffix(':').unwrap_or(path);
    let base = path.rsplit(['\\', '/', ':']).next().unwrap_or(path);
    // Device names are blank-padded to eight characters ("RESMGR$ ", as
    // IBM's RMINFO.DLL opens it).
    let base = base.split('.').next().unwrap_or(base).trim_end_matches(' ').to_ascii_uppercase();
    let dev = match base.as_str() {
        "CON" => Device::Con,
        "NUL" => Device::Nul,
        "KBD$" => Device::Kbd,
        "SCREEN$" => Device::Screen,
        "CLOCK$" => Device::Clock,
        "DOS$" => Device::DosDev,
        "AUX" => Device::Char(CharDev::Com(0)),
        "PRN" => Device::Char(CharDev::Lpt(0)),
        "MOUSE$" => Device::Char(CharDev::Mouse),
        "POINTER$" => Device::Char(CharDev::Pointer),
        "RANDOM$" => Device::Char(CharDev::Random),
        "RESMGR$" => Device::Char(CharDev::ResMgr),
        "TOUCH$" => Device::Char(CharDev::Touch),
        "OEMHLP$" => Device::Char(CharDev::OemHlp),
        "TESTCFG$" => Device::Char(CharDev::TestCfg),
        "APM$" => Device::Char(CharDev::Apm),
        b => match (b.strip_prefix("COM"), b.strip_prefix("LPT")) {
            (Some(n), _) if matches!(n, "1" | "2" | "3" | "4") => Device::Char(CharDev::Com(n.as_bytes()[0] - b'1')),
            (_, Some(n)) if matches!(n, "1" | "2" | "3") => Device::Char(CharDev::Lpt(n.as_bytes()[0] - b'1')),
            _ => return crate::ddk::chardev::lookup(b).map(Device::Char),
        },
    };
    // `\DEV\X` or a bare name (any directory).
    Some(dev)
}

// ---- Open files ----

/// Open mode bits.
pub mod mode {
    pub const ACCESS_MASK: u32 = 0x0007;
    pub const READONLY: u32 = 0x0000;
    pub const WRITEONLY: u32 = 0x0001;
    pub const READWRITE: u32 = 0x0002;
    pub const SHARE_MASK: u32 = 0x0070;
    pub const DENYREADWRITE: u32 = 0x0010;
    pub const DENYWRITE: u32 = 0x0020;
    pub const DENYREAD: u32 = 0x0030;
    pub const DENYNONE: u32 = 0x0040;
    pub const NOINHERIT: u32 = 0x0080;
    pub const NO_LOCALITY: u32 = 0x0000;
    pub const FAILONERROR: u32 = 0x2000;
    pub const WRITE_THROUGH: u32 = 0x4000;
    pub const DASD: u32 = 0x8000;
}

pub struct OpenFile {
    pub path: FullPath,
    pub file: Arc<dyn FsFile>,
    pub pos: crate::sync::Mutex<u64>,
    /// Open mode (access, sharing, flags). Mutable by DosSetFHState.
    pub mode: AtomicU32,
    share_key: String,
    /// The file's byte-range locks, shared by every open of it.
    pub locks: Arc<crate::api::filelock::FileLocks>,
    /// The number of the watch on it (Rs2FileWatch), or 0.
    pub watch: core::sync::atomic::AtomicU64,
}

impl Drop for OpenFile {
    fn drop(&mut self) {
        let _ = self.file.flush();
        let mut s = SHARES.lock();
        if let Some(v) = s.get_mut(&self.share_key) {
            let m = self.mode.load(Ordering::Relaxed);
            if let Some(i) = v.iter().position(|&x| x == (m & mode::ACCESS_MASK, m & mode::SHARE_MASK)) {
                v.remove(i);
            }
            if v.is_empty() {
                s.remove(&self.share_key);
            }
        }
    }
}

/// Sharing state of open files: key = upper-case full path.
static SHARES: SpinLock<BTreeMap<String, Vec<(u32, u32)>>> = SpinLock::new(BTreeMap::new());

/// Whether a file is open (DosDelete refuses to delete it then, as OS/2
/// does: the open handle would otherwise go on using clusters a new file
/// gets).
pub fn is_open(path: &FullPath) -> bool {
    SHARES.lock().get(&path.display().to_ascii_uppercase()).is_some_and(|v| !v.is_empty())
}

fn allows(share: u32, access: u32) -> bool {
    let reads = access != mode::WRITEONLY;
    let writes = access != mode::READONLY;
    match share {
        mode::DENYREADWRITE => false,
        mode::DENYWRITE => !writes,
        mode::DENYREAD => !reads,
        _ => true,
    }
}

impl OpenFile {
    /// Register a new open, enforcing OS/2 sharing rules.
    pub fn new(path: FullPath, file: Arc<dyn FsFile>, open_mode: u32) -> Result<Arc<OpenFile>, u32> {
        let mut key = path.display();
        let access = open_mode & mode::ACCESS_MASK;
        let share = open_mode & mode::SHARE_MASK;
        if access != mode::READONLY && crate::loader::image_in_use(&key) {
            return Err(err::SHARING_VIOLATION);
        }
        key.make_ascii_uppercase();
        {
            let mut s = SHARES.lock();
            // Checked again with SHARES held (see lock_drive).
            if locked_by_other(path.drive) {
                return Err(err::DRIVE_LOCKED);
            }
            match s.get_mut(&key) {
                Some(v) => {
                    if v.iter().any(|&(oa, os)| !allows(os, access) || !allows(share, oa)) {
                        return Err(err::SHARING_VIOLATION);
                    }
                    v.push((access, share));
                }
                None => {
                    s.insert(key.clone(), alloc::vec![(access, share)]);
                }
            }
        }
        let locks = crate::api::filelock::for_file(&key);
        Ok(Arc::new(OpenFile { path, file, pos: crate::sync::Mutex::new(0), mode: AtomicU32::new(open_mode), share_key: key, locks, watch: core::sync::atomic::AtomicU64::new(0) }))
    }

    pub fn access(&self) -> u32 {
        self.mode.load(Ordering::Relaxed) & mode::ACCESS_MASK
    }
}

/// An entry in a process handle table.
#[derive(Clone)]
pub enum Handle {
    Con,
    Nul,
    Kbd,
    Screen,
    Clock,
    File(Arc<OpenFile>),
    Pipe(Arc<crate::pipe::PipeEnd>),
    /// One end of a named pipe instance.
    NPipe(Arc<crate::npipe::End>),
    /// DosPhysicalDisk IOCtl handle for disk n (0-based) and the disk
    /// itself (hot-plugging renumbers the list).
    PhysDisk(u32, Arc<dyn block::BlockDev>),
    /// The DOS$ device (reboot IOCtl).
    DosDev,
    /// A logical drive opened for DASD access.
    Drive(Arc<Dasd>),
    /// A serial or printer port, the mouse.
    Char(CharDev),
    /// A printer port whose output goes to the spooler (0-based LPT
    /// number and the connection to the spooler's port pipe:
    /// `crate::chardev::lpt_spool_open`).
    Spool(u8, Arc<crate::chardev::SpoolConn>),
}

impl Handle {
    pub fn device(d: Device) -> Handle {
        match d {
            Device::Con => Handle::Con,
            Device::Nul => Handle::Nul,
            Device::Kbd => Handle::Kbd,
            Device::Screen => Handle::Screen,
            Device::Clock => Handle::Clock,
            Device::DosDev => Handle::DosDev,
            Device::Char(d) => Handle::Char(d),
        }
    }

    /// Open a device: COM ports must exist.
    pub fn open_device(d: Device) -> Result<Handle, u32> {
        if let Device::Char(CharDev::Com(n)) = d {
            crate::chardev::com_open(n as usize)?;
        }
        if let Device::Char(CharDev::Mouse | CharDev::Pointer) = d {
            if !crate::mouse::present() {
                return Err(err::FILE_NOT_FOUND);
            }
        }
        let missing = match d {
            Device::Char(CharDev::Random) => !crate::chardev::random_present(),
            _ => false,
        };
        if missing {
            return Err(err::FILE_NOT_FOUND);
        }
        if let Device::Char(CharDev::Module { slot, epoch }) = d {
            crate::ddk::chardev::open(slot, epoch)?;
        }
        Ok(Handle::device(d))
    }
}

// ---- Helpers for the loader ----

/// Directories searched for DLLs (CONFIG.SYS LIBPATH).
static LIBPATH: SpinLock<Vec<String>> = SpinLock::new(Vec::new());

pub fn set_libpath(v: &str) {
    *LIBPATH.lock() = v.split(';').filter(|s| !s.is_empty()).map(|s| s.to_string()).collect();
}

pub fn libpath() -> Vec<String> {
    LIBPATH.lock().clone()
}

/// Read a whole file given a fully qualified path.
pub fn read_file(path: &str) -> Option<Arc<[u8]>> {
    load_file(path).ok()
}

/// Whether a file exists, given a fully qualified path (not read).
pub fn exists(path: &str) -> bool {
    let empty: [String; 26] = Default::default();
    path::canonical(path, 2, &empty).is_ok_and(|p| stat(&p).is_ok())
}

/// Whether `NAME.DLL` (or `name` with its extension) is along the LIBPATH
/// (not read).
pub fn on_libpath(name: &str) -> bool {
    let file = if name.contains('.') { name.to_string() } else { alloc::format!("{name}.DLL") };
    search_dirs().iter().any(|d| exists(&alloc::format!("{}\\{}", d.trim_end_matches('\\'), file)))
}

/// A program's or DLL's file: its image without a large PE file's
/// overlay (see `load_module_file`).
pub fn read_module_file(path: &str) -> Result<Arc<[u8]>, u32> {
    load_module_file(path)
}

/// The kernel reading a file for itself.
const READING: u32 = mode::READONLY | mode::DENYNONE;

/// Bytes of a file from `off` into `buf`: how many were read.
pub fn read_at(path: &str, off: u64, buf: &mut [u8]) -> Result<usize, u32> {
    let empty: [String; 26] = Default::default();
    let p = path::canonical(path, 2, &empty)?;
    fs_of(&p)?.open_mode(&p.rel(), READING)?.read(off, buf)
}

/// Zeroed memory for `n` bytes of a file, or ERROR_NOT_ENOUGH_MEMORY: a
/// program of 73 MB started when programs had used up the memory stopped
/// the system.
fn file_buffer(n: usize) -> Result<Arc<[u8]>, u32> {
    const ARC_HEADER: usize = 16;
    let size = n.checked_add(ARC_HEADER).ok_or(err::NOT_ENOUGH_MEMORY)?.next_multiple_of(8);
    if !crate::mm::heap::prepare(size) {
        cache::reclaim(size.div_ceil(4096) as u64);
        if !crate::mm::heap::prepare(size) {
            return Err(err::NOT_ENOUGH_MEMORY);
        }
    }
    Ok(unsafe { Arc::<[u8]>::new_zeroed_slice(n).assume_init() })
}

/// [`read_file`], saying why it failed.
fn load_file(path: &str) -> Result<Arc<[u8]>, u32> {
    let empty: [String; 26] = Default::default();
    let p = path::canonical(path, 2, &empty)?;
    let f = fs_of(&p)?.open_mode(&p.rel(), READING)?;
    // Read straight into the Arc (a module is tens of MB: no second copy).
    let mut a = file_buffer(f.size() as usize)?;
    let n = f.read(0, Arc::get_mut(&mut a).unwrap())?;
    if n < a.len() {
        return Ok(Arc::from(&a[..n]));
    }
    Ok(a)
}

/// A module's file, as [`load_file`] but, for a large PE file, without
/// its overlay (what follows the sections) and without the raw data of
/// its huge sections: installers carry their payload so (Oracle's JDK 8
/// setup is a 207 MB EXE, 197 MB of it in .rsrc), and the kernel's heap
/// would not hold it. A section left out keeps its place in memory with
/// no file data (raw size and offset 0) in the copy's header; the loader
/// reads it from the file into the process (peload's `stream_sections`).
fn load_module_file(path: &str) -> Result<Arc<[u8]>, u32> {
    let empty: [String; 26] = Default::default();
    let p = path::canonical(path, 2, &empty)?;
    let f = fs_of(&p)?.open_mode(&p.rel(), READING)?;
    let size = f.size();
    if size > LARGE_MODULE {
        // The file and the program made of it.
        crate::swap::make_room(2 * size);
        let mut h = alloc::vec![0u8; 64 << 10];
        let n = f.read(0, &mut h)?;
        h.truncate(n);
        if let Some(a) = compact_pe(&*f, &h) {
            return Ok(a);
        }
    }
    let mut a = file_buffer(size as usize)?;
    let n = f.read(0, Arc::get_mut(&mut a).unwrap())?;
    if n < a.len() {
        return Ok(Arc::from(&a[..n]));
    }
    Ok(a)
}

/// A module file larger than this is read without its overlay and huge
/// sections.
const LARGE_MODULE: u64 = 8 << 20;
/// A section whose raw data is larger than this is left in the file.
pub const HUGE_SECTION: u32 = 4 << 20;

/// The compacted copy of a large PE file (see `load_module_file`): its
/// headers, then the raw data of each section not huge, one after another
/// (the section table says where). None: not a PE file.
fn compact_pe(f: &dyn FsFile, h: &[u8]) -> Option<Arc<[u8]>> {
    let u16_at = |o: usize| h.get(o..o + 2).map(|b| u16::from_le_bytes([b[0], b[1]]));
    let u32_at = |o: usize| h.get(o..o + 4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]));
    if h.get(..2)? != b"MZ" {
        return None;
    }
    let pe = u32_at(0x3c)? as usize;
    if h.get(pe..pe + 4)? != b"PE\0\0" {
        return None;
    }
    // IMAGE_FILE_DLL
    let is_dll = u16_at(pe + 22)? & 0x2000 != 0;
    let nsec = u16_at(pe + 6)? as usize;
    let opt = pe + 24;
    let table = opt + u16_at(pe + 20)? as usize;
    let headers = (u32_at(opt + 60)? as usize).max(table + 40 * nsec);
    let mut out: Vec<u8> = h.get(..headers)?.to_vec();
    // The data directories' RVAs (not the certificates': a file offset).
    // A section holding one stays: the loader reads the tables from the
    // compacted copy (Word 2000's 7.5 MB .text has its exports and
    // imports at the end).
    let dirs_at = opt + if u16_at(opt)? == 0x20b { 112 } else { 96 };
    let ndirs = (u32_at(dirs_at - 4)? as usize).min(16);
    let dirs: Vec<u32> = (0..ndirs)
        .filter(|&d| d != 4)
        .filter_map(|d| Some((u32_at(dirs_at + 8 * d)?, u32_at(dirs_at + 8 * d + 4)?)))
        .filter(|&(rva, size)| rva != 0 && size != 0)
        .map(|(rva, _)| rva)
        .collect();
    for i in 0..nsec {
        let s = table + 40 * i;
        let (raw, at) = (u32_at(s + 16)?, u32_at(s + 20)?);
        let (va, vsize) = (u32_at(s + 12)?, u32_at(s + 8)?);
        // A DLL's stay too: only a program's are read when it is placed
        // (ORAGENERIC11.DLL's 9 MB of code was zeros).
        let holds_dir = is_dll || dirs.iter().any(|&d| d >= va && d - va < vsize.max(raw));
        let (new_raw, new_at) = if raw == 0 || at == 0 || (raw > HUGE_SECTION && !holds_dir) {
            (0u32, 0u32)
        } else {
            out.try_reserve(raw as usize + 512).ok()?;
            out.resize(out.len().next_multiple_of(512), 0);
            let start = out.len();
            out.resize(start + raw as usize, 0);
            let n = f.read(at as u64, &mut out[start..]).ok()?;
            out.truncate(start + n);
            (n as u32, start as u32)
        };
        out[s + 16..s + 20].copy_from_slice(&new_raw.to_le_bytes());
        out[s + 20..s + 24].copy_from_slice(&new_at.to_le_bytes());
    }
    let mut a = file_buffer(out.len()).ok()?;
    Arc::get_mut(&mut a)?.copy_from_slice(&out);
    Some(a)
}

/// Create or replace a whole file given a fully qualified path.
pub fn write_file(path: &str, data: &[u8]) -> Result<(), u32> {
    let empty: [String; 26] = Default::default();
    let p = path::canonical(path, 2, &empty)?;
    let fs = fs_of(&p)?;
    let f = match fs.open(&p.rel()) {
        Ok(f) => {
            f.set_size(0)?;
            f
        }
        Err(_) => fs.create(&p.rel(), 0)?,
    };
    let mut at = 0;
    while at < data.len() {
        match f.write(at as u64, &data[at..])? {
            0 => return Err(29), // ERROR_WRITE_FAULT
            n => at += n,
        }
    }
    crate::api::filelock::path_changed(&p.display().to_ascii_uppercase());
    Ok(())
}

/// Read up to `n` bytes at `off` of a file given a fully qualified path.
pub fn read_range(path: &str, off: u64, n: usize) -> Option<Vec<u8>> {
    let empty: [String; 26] = Default::default();
    let p = path::canonical(path, 2, &empty).ok()?;
    let fs = fs_of(&p).ok()?;
    let f = fs.open_mode(&p.rel(), READING).ok()?;
    let mut v = alloc::vec![0u8; n];
    let k = f.read(off, &mut v).ok()?;
    v.truncate(k);
    Some(v)
}

pub fn stat(path: &FullPath) -> Result<FileInfo, u32> {
    fs_of(path)?.stat(&path.rel())
}

/// Whether the LIBPATH search goes on to the next directory after error
/// `e`, as in OS/2's loader: the module is not there, or that place cannot
/// be used. Anything else (a drive that is not ready, once its pop-up has
/// been answered) ends the search with that error, even if a later
/// directory has the module.
fn not_here(e: u32) -> bool {
    matches!(e, 2 | 3 | 5 | 12 | 15 | 26 | 51 | 53..=60 | 64..=67 | 69 | 71 | 86 | 110 | 123 | 206 | 240)
}

/// The loading process's BeginLIBPATH, the LIBPATH and its EndLIBPATH, "."
/// being its current directory.
fn search_dirs() -> Vec<String> {
    let process = crate::task::sched::current_opt().and_then(|t| t.process());
    let (begin, end) = process
        .as_ref()
        .map(|p| {
            let x = p.ext_libpath.lock();
            (x.0.clone(), x.1.clone())
        })
        .unwrap_or_default();
    let mut dirs: Vec<String> = begin.split(';').filter(|s| !s.is_empty()).map(String::from).collect();
    dirs.extend(libpath());
    dirs.extend(end.split(';').filter(|s| !s.is_empty()).map(String::from));
    let cwd = process.map_or_else(
        || String::from("C:\\"),
        |p| {
            let c = p.cwd.lock();
            alloc::format!("{}:\\{}", (b'A' + c.0) as char, c.1[c.0 as usize])
        },
    );
    for d in dirs.iter_mut().filter(|d| *d == ".") {
        d.clone_from(&cwd);
    }
    dirs
}

/// Locate a DLL for the loader: a path, or `NAME.DLL` along the LIBPATH.
/// `Err(2)` means it is not there; other errors stopped the search.
pub fn find_module(name: &str) -> Result<(String, Arc<[u8]>), u32> {
    const NOT_FOUND: u32 = 2;
    let has_path = name.contains(['\\', '/', ':']);
    if has_path {
        return load_module_file(name).map(|d| (name.to_string(), d)).map_err(|e| if not_here(e) { NOT_FOUND } else { e });
    }
    let file = if name.contains('.') { name.to_string() } else { alloc::format!("{name}.DLL") };
    for dir in search_dirs() {
        let full = alloc::format!("{}\\{}", dir.trim_end_matches('\\'), file);
        match load_module_file(&full) {
            Ok(d) => return Ok((full.to_ascii_uppercase(), d)),
            Err(e) if !not_here(e) => return Err(e),
            Err(_) => {}
        }
    }
    Err(NOT_FOUND)
}

/// Find a 64-bit DLL (docs/API64.md): `\RS2\DLL64` of the boot drive
/// first, then the directories `find_module` searches; only ELF64 and
/// PE32+ files count (a 32-bit DLL of the same name is passed over).
pub fn find_module64(name: &str, beside: Option<&str>) -> Result<(String, Arc<[u8]>), u32> {
    const NOT_FOUND: u32 = 2;
    if name.contains(['\\', '/', ':']) {
        return find_module(name);
    }
    let file = if name.contains('.') { name.to_string() } else { alloc::format!("{name}.DLL") };
    // The system drive, as QSV_BOOT_DRIVE reports it.
    let boot = 'C';
    let mut dirs: Vec<String> = beside.map(String::from).into_iter().collect();
    dirs.push(alloc::format!("{boot}:\\RS2\\DLL64"));
    dirs.extend(search_dirs());
    for dir in dirs {
        let full = alloc::format!("{}\\{}", dir.trim_end_matches('\\'), file);
        match load_file(&full) {
            Ok(d) if crate::loader::is_elf64(&d) || crate::loader::is_pe64(&d) => return Ok((full.to_ascii_uppercase(), d)),
            Ok(_) => {}
            Err(e) if !not_here(e) => return Err(e),
            Err(_) => {}
        }
    }
    Err(NOT_FOUND)
}

/// Mount the boot volumes handed over by the loader: a module named
/// `X.IMG` becomes drive X:.
pub fn init(info: &bootinfo::BootInfo) {
    set_libpath("C:\\OS2\\DLL;C:\\OS2;C:\\;C:\\OS2\\APPS\\DLL;C:\\RS2");
    // A boot volume image (C.IMG) from the loader is C: (live media and
    // development); otherwise an installed system's boot partition becomes
    // C: when the storage drivers find it.
    for m in info.modules() {
        let name = m.name().to_ascii_uppercase();
        let Some(letter) = name.strip_suffix(".IMG") else { continue };
        if letter.len() != 1 {
            continue;
        }
        let d = letter.as_bytes()[0];
        if !d.is_ascii_uppercase() {
            continue;
        }
        let disk = block::RamDisk::from_module(m);
        match fatfs::FatFs::mount(disk) {
            Ok(fs) => mount(d - b'A', fs),
            Err(e) => crate::println!("{name}: cannot mount ({e})"),
        }
    }
}

/// True if the loader supplied a C: boot volume image.
pub fn has_boot_image(info: &bootinfo::BootInfo) -> bool {
    info.modules().iter().any(|m| m.name().eq_ignore_ascii_case("C.IMG"))
}
