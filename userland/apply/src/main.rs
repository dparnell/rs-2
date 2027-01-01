//! APPLY.EXE: updates the running installation from the live ISO, a file on
//! one of its drives (docs/UPDATE.md). RS2UPD takes the new version's APPLY
//! out of the ISO, so each version says itself how it is installed, and
//! leaves `\RS2\UPDATE\READY`; at the next start the kernel runs
//!
//! ```text
//! APPLY /BOOT            before any other program
//! APPLY /CHECK iso       (RS2UPD) can this ISO be applied here?
//! ```
//!
//! What to do is never written down anywhere but in the ISO: an update that
//! was cut short is done again from its first file (files that are right
//! already are left alone), and READY goes only when everything is on the
//! disk. The kernel, the one file nothing works without, is replaced by
//! renaming; the boot loader finds it under any of the names it has
//! meanwhile.

#![no_std]
#![no_main]

extern crate alloc;

#[allow(dead_code)]
#[path = "../../install/src/engine/mod.rs"]
mod engine;

use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;

use engine::disk::{ESP_TYPE, read_gpt};
use livedisc::{Disc, DiscFile, Source, rules};
use os2::path::cstr;
use os2::*;
use utils::files::{create, exists, make_dirs, read_file, set_info, status, write_all, write_eas, write_file};
use utils::{out, outln};

os2::entry!(main);

unsafe extern "C" {
    #[link_name = "DOSCALLS.415"]
    fn DosShutdown(reserved: u32) -> APIRET;
}

const DIR: &str = "C:\\RS2\\UPDATE";
const READY: &str = "C:\\RS2\\UPDATE\\READY";
const LOG: &str = "C:\\RS2\\UPDATE\\UPDATE.LOG";
/// CONFIG.SYS as it was: what the merge starts from, however often it runs.
const CONFIG_BAK: &str = "C:\\RS2\\UPDATE\\CONFIG.BAK";
/// Bytes read and written at a time.
const CHUNK: usize = 256 << 10;
/// Free space left over on a drive.
const SPARE: u64 = 16 << 20;

type Res<T> = Result<T, String>;

/// The ISO, open.
struct Iso(u32);

impl Source for Iso {
    fn read_at(&self, off: u64, buf: &mut [u8]) -> bool {
        let mut at = 0i64;
        if unsafe { DosSetFilePtrL(self.0, off as i64, FILE_BEGIN, &mut at) } != 0 {
            return false;
        }
        let mut done = 0;
        while done < buf.len() {
            let mut n = 0;
            if unsafe { DosRead(self.0, buf[done..].as_mut_ptr(), (buf.len() - done) as u32, &mut n) } != 0 || n == 0 {
                return false;
            }
            done += n as usize;
        }
        true
    }
}

fn open_iso(path: &str) -> Res<(u32, Disc<Iso>)> {
    let h = utils::open_read(path).map_err(|e| alloc::format!("{path} cannot be opened (error {e})."))?;
    let d = Disc::open(Iso(h)).ok_or_else(|| alloc::format!("{path} is not an rs2 live ISO, or it is damaged."))?;
    Ok((h, d))
}

/// Everything written so far is on the disks.
fn sync() {
    unsafe { DosResetBuffer(0xffff_ffff) };
}

fn move_file(from: &str, to: &str) -> u32 {
    let (a, b) = (cstr(from), cstr(to));
    unsafe { DosMove(a.as_ptr(), b.as_ptr()) }
}

fn delete(path: &str) -> u32 {
    let c = cstr(path);
    unsafe { DosDelete(c.as_ptr()) }
}

/// A file in the ISO: one of the system's or one of the disc's root.
enum From<'a> {
    System(&'a fat::Entry),
    Root(&'a DiscFile),
}

struct Updater {
    iso: Iso,
    disc: Disc<Iso>,
    buf: Vec<u8>,
    old: Vec<u8>,
    log: String,
    /// Bytes looked at and to look at, the percentage shown.
    done: u64,
    total: u64,
    shown: u64,
    /// Files written, and moved out of the way because they were in use.
    written: u32,
    moved: u32,
}

impl Updater {
    fn note(&mut self, s: &str) {
        self.log.push_str(s);
        self.log.push_str("\r\n");
    }

    fn read(&mut self, from: &From, off: u64, n: usize, at: &mut Option<(u32, u32, u32)>) -> bool {
        match from {
            From::System(e) => self.disc.system.read_from(e, off, &mut self.buf[..n], at).is_ok_and(|r| r == n),
            From::Root(f) => self.iso.read_at(f.offset + off, &mut self.buf[..n]),
        }
    }

    /// Whether `dest` holds what `from` does already.
    fn same(&mut self, from: &From, size: u64, dest: &str) -> bool {
        if status(dest).is_none_or(|s| s.cb_file as u64 != size) {
            return false;
        }
        let Ok(h) = utils::open_read(dest) else { return false };
        let (mut off, mut at, mut same) = (0, None, true);
        while same && off < size {
            let n = CHUNK.min((size - off) as usize);
            let mut got = 0;
            same = self.read(from, off, n, &mut at)
                && unsafe { DosRead(h, self.old.as_mut_ptr(), n as u32, &mut got) } == 0
                && got as usize == n
                && self.buf[..n] == self.old[..n];
            off += n as u64;
        }
        unsafe { DosClose(h) };
        same
    }

    /// Make `dest` what `from` is, unless it is that already.
    fn put(&mut self, from: &From, dest: &str) -> Res<()> {
        let size = match from {
            From::System(e) => e.size as u64,
            From::Root(f) => f.len,
        };
        if !self.same(from, size, dest) {
            let fail = |e: u32| alloc::format!("{dest} cannot be written (error {e}).");
            let mut h = create(dest, 0);
            if h == Err(5) {
                // Marked read-only.
                set_info(dest, 0, 0, 0);
                h = create(dest, 0);
            }
            if h == Err(32) {
                // The file of a program that is running (a driver's
                // process): it keeps its file, under another name.
                let aside = (0..1000).map(|n| alloc::format!("{DIR}\\OLD{n}")).find(|p| !exists(p)).ok_or_else(|| fail(32))?;
                match move_file(dest, &aside) {
                    0 => self.moved += 1,
                    e => return Err(fail(e)),
                }
                h = create(dest, 0);
            }
            let h = h.map_err(fail)?;
            let (mut off, mut at, mut r) = (0, None, Ok(()));
            while r.is_ok() && off < size {
                let n = CHUNK.min((size - off) as usize);
                r = if self.read(from, off, n, &mut at) { write_all(h, &self.buf[..n]).map_err(fail) } else { Err(alloc::format!("{dest}: the ISO cannot be read.")) };
                off += n as u64;
            }
            let rc = unsafe { DosClose(h) };
            r?;
            if rc != 0 {
                return Err(fail(rc));
            }
            self.written += 1;
        }
        if let From::System(e) = from {
            self.eas(e, dest)?;
        }
        self.done += size;
        let p = (self.done * 100).checked_div(self.total).unwrap_or(100).min(100);
        if p > self.shown {
            self.shown = p;
            out(&alloc::format!("\r{p:3}% "));
        }
        Ok(())
    }

    /// The extended attributes (the Workplace Shell's .CLASSINFO and others).
    fn eas(&self, e: &fat::Entry, dest: &str) -> Res<()> {
        let l = self.disc.system.read_eas(e).unwrap_or_default();
        let l: Vec<_> = l.into_iter().map(|x| os2_backup::Ea { flags: x.flags, name: x.name, value: x.value }).collect();
        match write_eas(dest, &l) {
            0 => Ok(()),
            // ERROR_EAS_NOT_SUPPORTED
            282 => Ok(()),
            e => Err(alloc::format!("{dest}: its extended attributes cannot be written (error {e}).")),
        }
    }

    /// The files of C.IMG.
    fn system(&mut self) -> Res<()> {
        // (The walk borrows the disc: what it finds first, then the work.)
        for (path, e) in entries(&self.disc)? {
            let dest = alloc::format!("C:\\{path}");
            if e.is_dir() {
                if !exists(&dest) {
                    make_dirs(&dest);
                    if !exists(&dest) {
                        return Err(alloc::format!("The directory {dest} cannot be made."));
                    }
                }
                self.eas(&e, &dest)?;
            } else {
                self.put(&From::System(&e), &dest)?;
            }
        }
        for (f, dest) in extras(&self.disc) {
            self.put(&From::Root(&f), &dest)?;
        }
        Ok(())
    }

    /// CONFIG.SYS: the user's, with what the new version adds.
    fn config(&mut self) -> Res<()> {
        const CONFIG: &str = "C:\\CONFIG.SYS";
        let Some(new) = self.disc.get("CONFIG.SYS") else { return Ok(()) };
        let fail = |e| alloc::format!("CONFIG.SYS cannot be updated (error {e}).");
        if !exists(CONFIG_BAK) {
            let Ok(now) = read_file(CONFIG) else { return Ok(()) };
            // (Named when whole: what is there under that name counts.)
            let tmp = alloc::format!("{DIR}\\CONFIG.TMP");
            write_file(&tmp, &now).map_err(fail)?;
            sync();
            match move_file(&tmp, CONFIG_BAK) {
                0 => sync(),
                e => return Err(fail(e)),
            }
        }
        let old = read_file(CONFIG_BAK).map_err(fail)?;
        let (merged, notes) = rules::merge_config(&old, &new);
        let want = if notes.is_empty() { &old } else { &merged };
        if read_file(CONFIG).ok().as_ref() != Some(want) {
            write_file(CONFIG, want).map_err(fail)?;
        }
        for n in notes {
            self.note(&alloc::format!("CONFIG.SYS: {n}"));
        }
        Ok(())
    }

    /// The boot loaders, the kernel and its modules, on drive `boot`.
    fn boot_files(&mut self, boot: char) -> Res<()> {
        let modules: Vec<_> = {
            let s = &self.disc.system;
            let d = s.lookup("RS2\\BOOT\\MODULES").map_err(|_| "The ISO has no kernel modules.")?;
            s.read_dir(s.dir_of(&d)).map_err(|_| "The ISO cannot be read.")?.into_iter().filter(|e| !e.is_dir() && !fat::ea::is_ea_companion(&e.name)).collect()
        };
        make_dirs(&alloc::format!("{boot}:\\RS2\\MODULES"));
        for e in &modules {
            self.put(&From::System(e), &alloc::format!("{boot}:\\RS2\\MODULES\\{}", e.name))?;
        }
        self.swap("RS2\\BOOT\\KERNEL", &alloc::format!("{boot}:\\RS2\\KERNEL"))?;
        // (After the kernel: a loader before this one's does not know its
        // other names.)
        self.swap("RS2\\BOOT\\BOOTX64.EFI", &alloc::format!("{boot}:\\EFI\\BOOT\\BOOTX64.EFI"))?;
        let version = self.disc.get("RS2\\VERSION").unwrap_or_default();
        if boot != 'C' {
            let _ = write_file(&alloc::format!("{boot}:\\RS2\\VERSION"), &version);
        }
        // The BIOS loader, outside the partitions.
        if let Some(d) = disk_of(boot) {
            engine::bios_boot(&d)?;
        }
        Ok(())
    }

    /// Replace `dest` by renaming: one of `dest`, NAME.NEW (whole) and
    /// NAME.OLD is there at any time.
    fn swap(&mut self, src: &str, dest: &str) -> Res<()> {
        let e = self.disc.system.lookup(src).map_err(|_| alloc::format!("The ISO lacks {src}."))?;
        let stem = dest.rsplit_once('\\').map_or(dest, |x| x.1).split('.').next().unwrap_or("");
        let dir = &dest[..dest.rfind('\\').unwrap_or(0)];
        let (new, old) = (alloc::format!("{dir}\\{stem}.NEW"), alloc::format!("{dir}\\{stem}.OLD"));
        if !self.same(&From::System(&e), e.size as u64, dest) {
            make_dirs(dir);
            self.put(&From::System(&e), &new)?;
            sync();
            let step = |from: &str, to: &str| match move_file(from, to) {
                0 => {
                    sync();
                    Ok(())
                }
                e => Err(alloc::format!("{from} cannot be renamed (error {e}).")),
            };
            if exists(dest) {
                delete(&old);
                sync();
                step(dest, &old)?;
            }
            step(&new, dest)?;
        }
        // Left by an update that was cut short, too.
        delete(&new);
        delete(&old);
        Ok(())
    }
}

/// What of C.IMG goes onto an installation: the user's files that are there
/// already are not in it, nor what is there of the desktop.
fn entries(disc: &Disc<Iso>) -> Res<Vec<(String, fat::Entry)>> {
    struct Stop;
    impl core::convert::From<fat::Error> for Stop {
        fn from(_: fat::Error) -> Stop {
            Stop
        }
    }
    let mut v = Vec::new();
    let r = disc.walk::<Stop>(&mut |path, e| {
        let there = || exists(&alloc::format!("C:\\{path}"));
        if e.is_dir() {
            if rules::kept_dir(path) && there() {
                return Ok(false);
            }
        } else if rules::live_only(path) || (rules::kept(path) && there()) {
            return Ok(true);
        }
        v.push((path.to_string(), e.clone()));
        Ok(true)
    });
    r.map(|_| v).map_err(|_| "The system in the ISO cannot be read: it is damaged.".into())
}

/// What of the disc's root goes with it: what is installed already, and the
/// rest if the computer has the memory for it, as the installer decides.
fn extras(disc: &Disc<Iso>) -> Vec<(DiscFile, String)> {
    let mut memory = 0u32; // QSV_TOTPHYSMEM
    unsafe { DosQuerySysInfo(17, 17, &mut memory, 4) };
    let of = |name: &str| disc.files.iter().find(|f| f.name.eq_ignore_ascii_case(name)).cloned();
    rules::ON_DISC
        .iter()
        .filter_map(|&(name, dest, needs, _)| {
            let dest = alloc::format!("C:\\{dest}");
            (exists(&dest) || memory >= needs << 20).then_some(())?;
            Some((of(name)?, dest))
        })
        .collect()
}

/// Bytes free on drive `d` and in one of its allocation units.
fn free(d: char) -> Res<(u64, u64)> {
    let mut a = [0u32; 5]; // FSALLOCATE
    match unsafe { DosQueryFSInfo(d as u32 - 'A' as u32 + 1, FSIL_ALLOC, a.as_mut_ptr() as *mut u8, 18) } {
        0 => {
            let unit = a[1] as u64 * (a[4] & 0xffff) as u64;
            Ok((a[3] as u64 * unit, unit))
        }
        e => Err(alloc::format!("Drive {d}: cannot be read (error {e}).")),
    }
}

/// The drive with the boot loader and the kernel (the kernel's RS2BOOT=):
/// C: itself, or the EFI system partition.
fn boot_drive() -> Res<char> {
    let mut p = core::ptr::null();
    let d = if unsafe { DosScanEnv(b"RS2BOOT\0".as_ptr(), &mut p) } == 0 && !p.is_null() { unsafe { *p as char } } else { '?' };
    if d.is_ascii_uppercase() && exists(&alloc::format!("{d}:\\RS2")) {
        return Ok(d);
    }
    Err("The drive this system starts from is not known: update from the ISO instead (start the computer from it).".into())
}

/// The disk drive `d` (a FAT EFI system partition) is on.
fn disk_of(d: char) -> Option<engine::disk::Disk> {
    let serial = utils::volume_label(d as u8 - b'A').ok()?.1;
    engine::disks().into_iter().map(|i| i.disk).find(|disk| {
        read_gpt(disk).iter().any(|p| {
            let at = |b: &[u8], o: usize| u32::from_le_bytes(b[o..o + 4].try_into().unwrap());
            p.0 == ESP_TYPE
                && disk.read_at(p.2, 512).is_ok_and(|b| {
                    // FAT32's serial number, or FAT12's and FAT16's.
                    at(&b, if b[22] == 0 && b[23] == 0 { 67 } else { 39 }) == serial
                })
        })
    })
}

/// Whether the ISO can be applied: it is whole, and there is room.
fn check(path: &str) -> Res<()> {
    let (_, disc) = open_iso(path)?;
    let boot = boot_drive()?;
    let (room, unit) = free('C')?;
    let mut need = SPARE;
    let mut add = |dest: &str, size: u64, unit: u64| {
        let was = status(dest).map_or(0, |s| s.cb_file as u64);
        // (What shrinks does not count: it may be written last.)
        need += size.next_multiple_of(unit).saturating_sub(was);
    };
    for (path, e) in entries(&disc)? {
        add(&alloc::format!("C:\\{path}"), e.size as u64, unit);
    }
    for (f, dest) in extras(&disc) {
        add(&dest, f.len, unit);
    }
    // The boot files: what is replaced by renaming is there twice.
    let mut boot_need = 1 << 20;
    for (path, e) in entries(&disc)?.iter().filter(|(p, e)| p.to_ascii_uppercase().starts_with("RS2\\BOOT\\") && !e.is_dir()) {
        let name = &path[9..];
        let was = name.to_ascii_uppercase().starts_with("MODULES\\").then(|| status(&alloc::format!("{boot}:\\RS2\\{name}")).map_or(0, |s| s.cb_file as u64)).unwrap_or(0);
        boot_need += (e.size as u64 + 65536).saturating_sub(was);
    }
    let short = |d: char, need: u64, room: u64| Err(alloc::format!("Drive {d}: has too little space: {} MB more must be free.", (need - room).div_ceil(1 << 20)));
    if boot == 'C' {
        need += boot_need;
    } else {
        let room = free(boot)?.0;
        if boot_need > room {
            return short(boot, boot_need, room);
        }
    }
    if need > room {
        return short('C', need, room);
    }
    Ok(())
}

/// What READY says: the path of the ISO, then a line DELETE if it goes with
/// the update, and DONE when only what is left over remains to be deleted.
struct Ready {
    path: String,
    remove: bool,
    done: bool,
}

fn ready() -> Option<Ready> {
    let t = read_file(READY).ok()?;
    let l = utils::lines(&t);
    let path = l.first()?.trim().to_string();
    let says = |w: &str| l.iter().skip(1).any(|x| x.trim() == w);
    (!path.is_empty()).then(|| Ready { remove: says("DELETE"), done: says("DONE"), path })
}

/// Delete what the update needed, READY last.
fn clean(r: &Ready) -> Res<()> {
    delete(CONFIG_BAK);
    delete(&alloc::format!("{DIR}\\CHKDSK.EXE"));
    if r.remove {
        let e = delete(&r.path);
        if e != 0 && e != 2 {
            outln(&alloc::format!("\r{} cannot be deleted (error {e}).", r.path));
        }
    }
    sync();
    match delete(READY) {
        0 => sync(),
        e => return Err(alloc::format!("{READY} cannot be deleted (error {e}).")),
    }
    Ok(())
}

/// Update; true when the computer is to restart then.
fn boot() -> Res<bool> {
    let r = ready().ok_or("\\RS2\\UPDATE\\READY says nothing.")?;
    if r.done {
        return clean(&r).map(|_| false);
    }
    let path = &r.path;
    let (h, disc) = match open_iso(path) {
        Ok(d) => d,
        Err(e) => {
            // It will not be there the next time either.
            delete(READY);
            return Err(alloc::format!("{e} The update is cancelled."));
        }
    };
    let boot = boot_drive()?;
    let version = disc.version();
    outln("");
    outln(&alloc::format!("Updating to {version}"));
    outln("Do not turn off the computer. (If it is, the update goes on at the next start.)");
    out("  0% ");
    let mut total = 0;
    for (_, e) in entries(&disc)? {
        total += e.size as u64;
    }
    for (f, _) in extras(&disc) {
        total += f.len;
    }
    let mut u = Updater { iso: Iso(h), disc, buf: vec![0; CHUNK], old: vec![0; CHUNK], log: String::new(), done: 0, total, shown: 0, written: 0, moved: 0 };
    u.note(&alloc::format!("Update to {version}"));
    u.system()?;
    u.config()?;
    sync();
    u.boot_files(boot)?;
    sync();
    u.note(&alloc::format!("{} files written, {} of them for files in use.", u.written, u.moved));
    let _ = write_file(LOG, u.log.as_bytes());
    sync();
    // From here on it is done; what is left over takes only space.
    unsafe { DosClose(h) };
    let tmp = alloc::format!("{DIR}\\READY.TMP");
    let text = alloc::format!("{path}\r\n{}DONE\r\n", if r.remove { "DELETE\r\n" } else { "" });
    if write_file(&tmp, text.as_bytes()).is_ok() {
        sync();
        delete(READY);
        move_file(&tmp, READY);
        sync();
    }
    clean(&r)?;
    outln("\r100% ");
    outln("The update is complete. The computer restarts.");
    Ok(true)
}

fn main(s: &Startup) -> u32 {
    unsafe { DosError(0) };
    let args: String = s.args().iter().map(|&b| b as char).collect();
    let args = args.trim();
    let (word, rest) = args.split_once(' ').unwrap_or((args, ""));
    match word.to_ascii_uppercase().as_str() {
        "/CHECK" => match check(rest.trim().trim_matches('"')) {
            Ok(()) => 0,
            Err(e) => {
                outln(&e);
                1
            }
        },
        "/BOOT" => match boot() {
            Ok(again) => {
                if again {
                    restart();
                }
                0
            }
            Err(e) => {
                outln("");
                outln(&alloc::format!("The update did not succeed: {e}"));
                if exists(READY) {
                    outln("It is tried again at the next start; RS2UPD /CANCEL gives it up.");
                }
                let _ = write_file(LOG, alloc::format!("The update did not succeed: {e}\r\n").as_bytes());
                unsafe { DosSleep(10_000) };
                1
            }
        },
        _ => {
            outln("APPLY is run by RS2UPD, which updates rs2.");
            1
        }
    }
}

/// Close the volumes and restart.
fn restart() {
    let c = cstr("DOS$");
    let (mut h, mut act, mut pl, mut dl) = (0, 0, 0, 0);
    unsafe {
        let mode = OPEN_ACCESS_READWRITE | OPEN_SHARE_DENYNONE;
        if DosOpen(c.as_ptr(), &mut h, &mut act, 0, 0, OPEN_ACTION_OPEN_IF_EXISTS, mode, core::ptr::null_mut()) == 0 {
            DosShutdown(0);
            DosDevIOCtl(h, 0xd5, 0xab, core::ptr::null_mut(), 0, &mut pl, core::ptr::null_mut(), 0, &mut dl);
        }
    }
}
