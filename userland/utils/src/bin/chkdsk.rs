//! CHKDSK: check a disk and report its use. CHKDSK [drive:] [/F] [/V] [/C] [/P]
//!
//! /AUTOCHECK: the system runs it during boot, on a volume not shut down
//! cleanly (`IFS=... /AUTOCHECK:drives`): as /F, and nobody is there to ask.
//!
//! FAT volumes are read through DASD track IOCtls and checked with
//! `fat::check`; /F repairs them (the drive is locked meanwhile, and the
//! system remounts it when CHKDSK unlocks it). HPFS volumes get the
//! allocation check of `hpfs::Volume::check` (band and directory band
//! bitmaps against what the tree owns; /F corrects them and clears the
//! dirty flag), JFS volumes `jfs::Volume::check` (trees, inode and block
//! maps, link counts) and with /F `jfs::Volume::repair` (maps, counts,
//! orphans into FOUND.nnn, the log marked redone). exFAT volumes get
//! `exfat::Volume::check` (entry sets, checksums, name hashes, chains,
//! the allocation bitmap) and with /F `exfat::Volume::repair`.
//!
//! /P reports to the Presentation Manager front end (IBM's PMCHKDSK, which
//! runs `CHKDSK.COM drive /P` with its stdin and stdout on pipes): results
//! and questions go out as `MSG_<number>,<param>,...` lines, the numbers
//! being the OSO001.MSG messages CHKDSK would display. PMCHKDSK reads the
//! lines, ignores every one without `MSG_`, fills its Results window and pie
//! chart from 1507 (file system), 1361-1368/1819 (bytes) or 568-571/632/633
//! (kilobytes), and answers prompts (1356) with a line starting Y or N.
#![no_std]
#![no_main]
extern crate alloc;
use alloc::string::String;
use alloc::vec::Vec;
use fat::check::{Checker, Finding};
use utils::disk::{fs_name, Disk};
use utils::*;
use core::sync::atomic::{AtomicBool, Ordering};
os2::entry!(main);

static PM: AtomicBool = AtomicBool::new(false);
static AUTO: AtomicBool = AtomicBool::new(false);

fn pm() -> bool {
    PM.load(Ordering::Relaxed)
}

/// /P: one message for PMCHKDSK.
fn pm_msg(n: u32, params: &[u64]) {
    let mut l = alloc::format!("MSG_{n}");
    for p in params {
        l.push_str(&alloc::format!(",{p}"));
    }
    outln(&l);
}

/// Text for the console, or the message number and parameters for /P.
fn report(n: u32, params: &[u64], text: &str) {
    if pm() {
        pm_msg(n, params);
    } else {
        outln(text);
    }
}

fn main(s: &os2::Startup) -> u32 {
    let (mut fix, mut verbose) = (false, false);
    let mut drive = None;
    for a in args(s) {
        let u = a.to_ascii_uppercase();
        match u.as_str() {
            "/F" => fix = true,
            "/V" => verbose = true,
            "/C" => {}
            "/P" => PM.store(true, Ordering::Relaxed),
            "/AUTOCHECK" => {
                fix = true;
                AUTO.store(true, Ordering::Relaxed);
            }
            _ if u.starts_with("/F:") => fix = true,
            _ if u.starts_with('/') => {
                eprint(&alloc::format!("SYS1330: The system cannot accept the {u} parameter.\r\n"));
                return 87;
            }
            _ => drive = Some(a),
        }
    }
    let Some(d) = drive_arg(drive.as_deref()) else {
        eprint("SYS1333: CHKDSK cannot access the specified drive.\r\n");
        return 15;
    };
    let Some(fs) = fs_name(d) else {
        error(15);
        return 15;
    };
    if pm() {
        outln(&alloc::format!("MSG_1507,{fs}"));
    } else {
        outln(&alloc::format!("The type of file system for the disk is {fs}.\r\n"));
    }
    match fs.as_str() {
        "FAT" => check_fat(d, fix, verbose),
        "HPFS" => check_hpfs(d, fix, verbose),
        "JFS" => check_jfs(d, fix, verbose),
        "EXFAT" => check_exfat(d, fix, verbose),
        _ => {
            outln(&alloc::format!("CHKDSK does not support the {fs} file system."));
            1
        }
    }
}

fn show_label(d: u8) {
    if pm() {
        return;
    }
    if let Ok((label, ser)) = volume_label(d) {
        if !label.is_empty() {
            outln(&alloc::format!("The volume label is {label}."));
        }
        outln(&alloc::format!("The Volume Serial Number is {}.", serial(ser)));
    }
}

fn check_fat(d: u8, fix: bool, verbose: bool) -> u32 {
    let disk = match Disk::open(d, fix) {
        Ok(x) => x,
        Err(rc) => {
            error(rc);
            return rc;
        }
    };
    if fix && disk.lock() != 0 {
        if pm() {
            // SYS0108: the disk is in use or locked by another process.
            pm_msg(108, &[]);
            return 108;
        }
        outln("CHKDSK cannot lock the drive because files on it are in use.\r\nThe /F parameter cannot be used on this drive now.");
        return 108;
    }
    show_label(d);
    let mut vol = match fat::Volume::mount(&disk) {
        Ok(v) => v,
        Err(_) => {
            eprint(&alloc::format!("SYS1374: The File Allocation Table (FAT) on drive {}: is bad.\r\n", (b'A' + d) as char));
            return 1;
        }
    };
    let letter = (b'A' + d) as char;
    if verbose {
        list(&vol, letter, &vol.root_entry(), &mut String::new());
    }
    let mut c = match Checker::new(&mut vol, fix) {
        Ok(c) => c,
        Err(_) => {
            eprint(&alloc::format!("SYS1336: Disk error reading the File Allocation Table of drive {letter}:.\r\n"));
            return 1;
        }
    };
    if c.scan().is_err() {
        eprint("SYS1313: An error occurred while reading or writing the disk.\r\n");
        return 1;
    }
    if !c.findings.is_empty() {
        outln("");
    }
    for f in &c.findings {
        let msg = match f {
            Finding::BadFirstCluster(p) => alloc::format!("The first cluster number of {letter}:{p} is incorrect.\r\nThe entry has been truncated."),
            Finding::BadChain(p) => alloc::format!("{letter}:{p} has an incorrect cluster chain; it has been truncated."),
            Finding::SizeAdjusted(p) => alloc::format!("{letter}:{p} allocation error, size adjusted."),
            Finding::CrossLinked { path, cluster } => alloc::format!("{letter}:{path} is cross-linked on cluster {cluster}."),
            Finding::BadSubdirectory(p) => alloc::format!("{letter}:{p} is an incorrect subdirectory."),
            Finding::UnreadableDirectory(p) => alloc::format!("CHKDSK cannot read the directory {letter}:{p}."),
            Finding::EaMissing(p) => alloc::format!("The extended attributes of {letter}:{p} are missing or damaged; the reference has been removed."),
            Finding::EaShared(p) => alloc::format!("{letter}:{p} shares its extended attributes with another file; the reference has been removed."),
            Finding::EaOrphaned(p) => alloc::format!("Extended attributes without an owner ({p}) have been freed."),
            Finding::EaFileCorrupt => alloc::format!("The extended attribute file on drive {letter}: is damaged."),
        };
        outln(&msg);
    }
    let lost = c.totals.lost_clusters;
    let mut errors = !c.findings.is_empty() || lost > 0;
    let cs = c.cluster_size() as u64;
    let mut convert = false;
    if lost > 0 {
        let chains = c.totals.lost_chains;
        if fix && pm() {
            pm_msg(1356, &[lost as u64, chains as u64]);
            convert = matches!(ask("").chars().next(), Some('Y' | 'y'));
        } else if fix {
            convert = AUTO.load(Ordering::Relaxed) || yes(&alloc::format!(
                "\r\n{lost} lost clusters found in {chains} chains.\r\nConvert the lost chains to files (Y/N)? "
            ));
        } else {
            if !pm() {
                outln(&alloc::format!("\r\n{lost} lost clusters found in {chains} chains."));
            }
            convert = true;
        }
    }
    let now = {
        let mut dt = os2::DateTime::default();
        unsafe { os2::DosGetDateTime(&mut dt) };
        fat::Timestamp::new(dt.year, dt.month, dt.day, dt.hours, dt.minutes, dt.seconds)
    };
    match c.recover(convert, now) {
        Ok(names) => {
            for n in names {
                outln(&alloc::format!("CHKDSK placed recovered data in file {letter}:\\{n}."));
            }
        }
        Err(_) => {
            outln("No recovered files can be added to the root directory.");
            errors = true;
        }
    }
    if fix && !convert && lost > 0 {
        outln(&alloc::format!("{} bytes disk space freed.", lost as u64 * cs));
    }
    if errors && !fix {
        outln("\r\nErrors were found.  The /F parameter was not specified, so the\r\ncorrections were not written to the disk.");
    }
    let t = c.totals.clone();
    if pm() {
        pm_fat_totals(&t, cs, c.total_clusters(), c.free_clusters());
        drop(c);
        if fix {
            let _ = vol.clear_dirty();
        }
        drop(vol);
        if fix {
            disk.unlock();
        }
        return if errors && !fix { 1 } else { 0 };
    }
    let b = |n: u32| num(n as u64 * cs, 12);
    outln(&alloc::format!("\r\n{} bytes total disk space.", b(c.total_clusters())));
    if t.bad_clusters > 0 {
        outln(&alloc::format!("{} bytes in bad sectors.", b(t.bad_clusters)));
    }
    if t.hidden > 0 {
        outln(&alloc::format!("{} bytes in {} hidden files.", b(t.hidden_clusters), t.hidden));
    }
    outln(&alloc::format!("{} bytes in {} directories.", b(t.dir_clusters), t.dirs));
    if t.ea_clusters > 0 {
        outln(&alloc::format!("{} bytes in extended attributes.", b(t.ea_clusters)));
    }
    outln(&alloc::format!("{} bytes in {} user files.", b(t.file_clusters), t.files));
    if t.recovered > 0 {
        let would = if fix { "" } else { "would be " };
        outln(&alloc::format!("{} bytes {would}in {} recovered files.", b(t.recovered_clusters), t.recovered));
    }
    outln(&alloc::format!("{} bytes available on disk.", b(c.free_clusters())));
    outln(&alloc::format!("\r\n{} bytes in each allocation unit.", num(cs, 12)));
    outln(&alloc::format!("{} total allocation units.", num(c.total_clusters() as u64, 12)));
    outln(&alloc::format!("{} available allocation units on disk.", num(c.free_clusters() as u64, 12)));
    drop(c);
    if fix {
        let _ = vol.clear_dirty();
    }
    drop(vol);
    if fix {
        disk.unlock();
    }
    if errors && !fix { 1 } else { 0 }
}

/// /P: the summary. PMCHKDSK keeps the values in 32-bit longs, so a volume
/// of 2 GB or more is reported in kilobytes, as IBM's HPFS CHKDSK does.
fn pm_fat_totals(t: &fat::check::Totals, cs: u64, total: u32, free: u32) {
    let total_b = total as u64 * cs;
    if total_b < 1 << 31 {
        let b = |n: u32| n as u64 * cs;
        pm_msg(1361, &[total_b]);
        if t.bad_clusters > 0 {
            pm_msg(1362, &[b(t.bad_clusters)]);
        }
        if t.hidden > 0 {
            pm_msg(1363, &[b(t.hidden_clusters), t.hidden as u64]);
        }
        pm_msg(1364, &[b(t.dir_clusters), t.dirs as u64]);
        if t.ea_clusters > 0 {
            pm_msg(1819, &[b(t.ea_clusters)]);
        }
        pm_msg(1365, &[b(t.file_clusters), t.files as u64]);
        // PMCHKDSK cuts this one's parameter at the next comma (and
        // faults without one): send the allocation unit size after it.
        pm_msg(1368, &[b(free), cs]);
    } else {
        let k = |n: u32| n as u64 * cs / 1024;
        pm_msg(568, &[total_b / 1024]);
        pm_msg(569, &[k(t.dir_clusters), t.dirs as u64]);
        pm_msg(570, &[k(t.file_clusters), t.files as u64]);
        if t.ea_clusters > 0 {
            pm_msg(633, &[k(t.ea_clusters)]);
        }
        let other = k(t.bad_clusters) + k(t.hidden_clusters);
        if other > 0 {
            pm_msg(632, &[other]);
        }
        pm_msg(571, &[k(free)]);
    }
}

/// /V: list every file.
fn list<D: fat::BlockDevice>(vol: &fat::Volume<D>, letter: char, dir: &fat::Entry, path: &mut String) {
    let Ok(entries) = vol.read_dir(if dir.cluster == 0 { vol.root_dir() } else { fat::Dir::Cluster(dir.cluster) }) else { return };
    outln(&alloc::format!("Directory {letter}:{}\\", path));
    let mut subdirs: Vec<fat::Entry> = Vec::new();
    for e in entries {
        if e.is_dir() {
            subdirs.push(e);
        } else {
            outln(&alloc::format!("{letter}:{path}\\{}", e.name));
        }
    }
    for e in subdirs {
        let len = path.len();
        path.push('\\');
        path.push_str(&e.name);
        list(vol, letter, &e, path);
        path.truncate(len);
    }
}

fn ms() -> u32 {
    let mut t = 0u32;
    unsafe { os2::DosQuerySysInfo(14, 14, &mut t, 4) };
    t
}

/// Progress lines while the HPFS check runs (not for /P): a check of a
/// large volume takes minutes and would otherwise say nothing, which at
/// boot (/AUTOCHECK) looks like a hang. A line when a stage starts, then
/// at most one every few seconds.
fn hpfs_progress() -> impl FnMut(hpfs::CheckProgress) {
    use hpfs::CheckProgress as P;
    let mut stage = 0u8;
    let mut last = ms();
    move |p: P| {
        if pm() {
            return;
        }
        let now = ms();
        let (st, due) = match p {
            P::Tree { .. } => (1, now.wrapping_sub(last) >= 3000),
            P::Bitmaps { done, total } => (2, now.wrapping_sub(last) >= 3000 || done == total),
            P::Repair { .. } => (3, false),
        };
        let first = st != stage;
        if !first && !due {
            return;
        }
        stage = st;
        last = now;
        match p {
            P::Tree { .. } if first => outln("CHKDSK is checking the directories and files..."),
            P::Tree { dirs, files } => outln(&alloc::format!("  {dirs} directories and {files} files so far")),
            P::Bitmaps { .. } if first => outln("CHKDSK is comparing the allocation bitmaps..."),
            P::Bitmaps { done, total } => outln(&alloc::format!("  {}% done", (done as u64 * 100 / total.max(1) as u64))),
            P::Repair { wrong } => outln(&alloc::format!("CHKDSK is correcting {wrong} allocation errors...")),
        }
    }
}

fn check_hpfs(d: u8, fix: bool, verbose: bool) -> u32 {
    let disk = match Disk::open(d, fix) {
        Ok(x) => x,
        Err(rc) => {
            error(rc);
            return rc;
        }
    };
    show_label(d);
    let mut vol = match hpfs::Volume::mount(&disk) {
        Ok(v) => v,
        Err(_) => {
            report(1373, &[], "CHKDSK cannot read the HPFS structures of this volume.");
            return 1;
        }
    };
    if fix && disk.lock() != 0 {
        if pm() {
            pm_msg(108, &[]);
            return 108;
        }
        outln("CHKDSK cannot lock the drive because files on it are in use.\r\nThe /F parameter cannot be used on this drive now.");
        return 108;
    }
    // The allocation check (and with /F the repair): bitmaps against what
    // the directory tree owns, the dirty flag.
    let checked = vol.check_with(fix, &mut hpfs_progress());
    let letter = (b'A' + d) as char;
    let problems;
    match &checked {
        Ok(r) => {
            problems = r.problems.len();
            if !pm() {
                for p in &r.problems {
                    outln(&alloc::format!("  {p}"));
                }
                if r.was_dirty && fix {
                    outln("CHKDSK cleared the volume's dirty flag.");
                }
                if r.marked_used + r.freed + r.dnodes > 0 {
                    outln(&alloc::format!("CHKDSK corrected the allocation of {} sectors and {} directory blocks.", r.marked_used + r.freed, r.dnodes));
                }
            }
        }
        Err(_) => {
            report(1373, &[], "CHKDSK cannot read the HPFS structures of this volume.");
            if fix {
                disk.unlock();
            }
            return 1;
        }
    }
    let (mut dirs, mut files, mut file_kb, mut bad) = (0u64, 0u64, 0u64, 0u32);
    let Ok(root) = vol.root_entry() else {
        outln("CHKDSK cannot read the root directory.");
        return 1;
    };
    let mut stack: Vec<(hpfs::Entry, String)> = alloc::vec![(root, String::new())];
    while let Some((dir, path)) = stack.pop() {
        if verbose {
            outln(&alloc::format!("Directory {letter}:{path}\\"));
        }
        let entries = match vol.read_dir(&dir) {
            Ok(e) => e,
            Err(_) => {
                outln(&alloc::format!("CHKDSK cannot read the directory {letter}:{path}\\."));
                bad += 1;
                continue;
            }
        };
        for e in entries {
            let p = alloc::format!("{path}\\{}", e.name);
            if e.is_dir() {
                dirs += 1;
                stack.push((e, p));
            } else {
                files += 1;
                file_kb += (e.size as u64).div_ceil(512) / 2;
                if verbose {
                    outln(&alloc::format!("{letter}:{p}"));
                }
            }
        }
    }
    let i = vol.info();
    if pm() {
        let k = |s: u32| s as u64 * i.sector_size as u64 / 1024;
        let (total, free) = (k(i.total_sectors), k(i.free_sectors));
        pm_msg(568, &[total]);
        pm_msg(569, &[dirs * 2, dirs]);
        pm_msg(570, &[file_kb, files]);
        let used = dirs * 2 + file_kb + free;
        if total > used {
            pm_msg(632, &[total - used]);
        }
        pm_msg(571, &[free]);
        if fix {
            drop(vol);
            disk.unlock();
        }
        return if bad > 0 || (problems > 0 && !fix) { 1 } else { 0 };
    }
    let kb = |s: u32| num(s as u64 * i.sector_size as u64 / 1024, 12);
    outln(&alloc::format!("\r\n{} kilobytes total disk space.", kb(i.total_sectors)));
    outln(&alloc::format!("{} kilobytes are in {dirs} directories.", num(dirs * 2, 12)));
    outln(&alloc::format!("{} kilobytes are in {files} user files.", num(file_kb, 12)));
    outln(&alloc::format!("{} kilobytes are available for use.", kb(i.free_sectors)));
    if problems == 0 {
        outln("\r\nThe allocation of the volume is consistent.");
    }
    if fix {
        // Unlocking remounts the volume the repair rewrote.
        drop(vol);
        disk.unlock();
    }
    if bad > 0 || (problems > 0 && !fix) { 1 } else { 0 }
}

fn check_jfs(d: u8, fix: bool, verbose: bool) -> u32 {
    let disk = match Disk::open(d, fix) {
        Ok(x) => x,
        Err(rc) => {
            error(rc);
            return rc;
        }
    };
    show_label(d);
    let mut vol = match jfs::Volume::mount(&disk) {
        Ok(v) => v,
        Err(_) => {
            report(1373, &[], "CHKDSK cannot read the JFS structures of this volume.");
            return 1;
        }
    };
    if fix && disk.lock() != 0 {
        if pm() {
            pm_msg(108, &[]);
            return 108;
        }
        outln("CHKDSK cannot lock the drive because files on it are in use.\r\nThe /F parameter cannot be used on this drive now.");
        return 108;
    }
    if let Some(r) = vol.replayed() {
        if !pm() {
            outln(&alloc::format!("CHKDSK replayed the file system log ({} records, {} pages).", r.records, r.pages));
        }
    }
    vol.set_readonly(!fix);
    let checked = if fix {
        // Repair: what the check finds is set right from the directory
        // tree; a log mount could not replay is reset and the volume
        // marked clean.
        let now = {
            let mut dt = os2::DateTime::default();
            unsafe { os2::DosGetDateTime(&mut dt) };
            let t = fat::Timestamp::new(dt.year, dt.month, dt.day, dt.hours, dt.minutes, dt.seconds);
            hpfs::time::from_dos(t.date, t.time)
        };
        match vol.repair(now) {
            Ok((before, done)) => {
                if !pm() {
                    for p in &before.problems {
                        outln(&alloc::format!("  {p}"));
                    }
                    if done.map_blocks > 0 {
                        outln(&alloc::format!("CHKDSK corrected {} blocks in the block map.", done.map_blocks));
                    }
                    if done.inodes > 0 {
                        outln(&alloc::format!("CHKDSK corrected {} inodes.", done.inodes));
                    }
                    for f in &done.recovered {
                        outln(&alloc::format!("CHKDSK placed recovered data in {}:\\{f}.", (b'A' + d) as char));
                    }
                    if done.log_reset {
                        outln("CHKDSK reset the file system log.");
                    }
                }
                vol.check()
            }
            Err(e) => Err(e),
        }
    } else {
        vol.check()
    };
    let r = match checked {
        Ok(r) => r,
        Err(_) => {
            report(1373, &[], "CHKDSK cannot read the JFS structures of this volume.");
            return 1;
        }
    };
    if verbose || !r.ok() {
        for p in &r.problems {
            outln(&alloc::format!("  {p}"));
        }
    }
    let i = vol.info();
    let kb = |b: u64| b * i.block_size as u64 / 1024;
    let total = kb(i.total_blocks);
    let (dirk, filek, eak, freek) = (kb(r.dir_blocks), kb(r.file_blocks), kb(r.ea_blocks), kb(r.free_blocks));
    let sys = total.saturating_sub(dirk + filek + eak + freek);
    if pm() {
        pm_msg(568, &[total]);
        pm_msg(569, &[dirk, r.dirs]);
        pm_msg(570, &[filek, r.files]);
        if eak > 0 {
            pm_msg(633, &[eak]);
        }
        pm_msg(632, &[sys]);
        pm_msg(571, &[freek]);
        if fix {
            drop(vol);
            disk.unlock();
        }
        return if r.ok() { 0 } else { 1 };
    }
    if r.ok() {
        outln("\r\nThe file system is consistent.");
    } else {
        outln(&alloc::format!("\r\nCHKDSK found {} problem(s) in the file system.", r.problems.len()));
    }
    outln(&alloc::format!("\r\n{} kilobytes total disk space.", num(total, 12)));
    outln(&alloc::format!("{} kilobytes are in {} directories.", num(dirk, 12), r.dirs));
    outln(&alloc::format!("{} kilobytes are in {} user files.", num(filek, 12), r.files));
    outln(&alloc::format!("{} kilobytes are in extended attributes.", num(eak, 12)));
    outln(&alloc::format!("{} kilobytes are reserved for system use.", num(sys, 12)));
    outln(&alloc::format!("{} kilobytes are available for use.", num(freek, 12)));
    if fix {
        // Unlocking remounts the volume the repair rewrote.
        drop(vol);
        disk.unlock();
    }
    if r.ok() { 0 } else { 1 }
}

fn check_exfat(d: u8, fix: bool, verbose: bool) -> u32 {
    let disk = match Disk::open(d, fix) {
        Ok(x) => x,
        Err(rc) => {
            error(rc);
            return rc;
        }
    };
    show_label(d);
    if fix && disk.lock() != 0 {
        if pm() {
            pm_msg(108, &[]);
            return 108;
        }
        outln("CHKDSK cannot lock the drive because files on it are in use.\r\nThe /F parameter cannot be used on this drive now.");
        return 108;
    }
    let mut vol = match exfat::Volume::mount(&disk) {
        Ok(v) => v,
        Err(_) => {
            report(1373, &[], "CHKDSK cannot read the exFAT structures of this volume.");
            if fix {
                disk.unlock();
            }
            return 1;
        }
    };
    vol.set_readonly(!fix);
    let checked = if fix {
        match vol.repair() {
            Ok(before) => {
                if !pm() {
                    for p in &before.problems {
                        outln(&alloc::format!("  {p}"));
                    }
                    if before.fixed > 0 {
                        outln(&alloc::format!("CHKDSK corrected {} problem(s).", before.fixed));
                    }
                }
                vol.check()
            }
            Err(e) => Err(e),
        }
    } else {
        vol.check()
    };
    let r = match checked {
        Ok(r) => r,
        Err(_) => {
            report(1373, &[], "CHKDSK cannot read the exFAT structures of this volume.");
            if fix {
                drop(vol);
                disk.unlock();
            }
            return 1;
        }
    };
    if verbose || !r.ok() {
        for p in &r.problems {
            outln(&alloc::format!("  {p}"));
        }
    }
    let i = vol.info();
    let kb = |c: u64| c * i.cluster_size as u64 / 1024;
    let total = kb(i.clusters as u64);
    let (dirk, filek, freek) = (kb(r.dir_clusters), kb(r.file_clusters), kb(r.free_clusters));
    let sys = total.saturating_sub(dirk + filek + freek);
    if pm() {
        pm_msg(568, &[total]);
        pm_msg(569, &[dirk, r.dirs]);
        pm_msg(570, &[filek, r.files]);
        pm_msg(632, &[sys]);
        pm_msg(571, &[freek]);
    } else {
        if r.ok() {
            outln("\r\nThe file system is consistent.");
        } else {
            outln(&alloc::format!("\r\nCHKDSK found {} problem(s) in the file system.", r.problems.len()));
        }
        outln(&alloc::format!("\r\n{} kilobytes total disk space.", num(total, 12)));
        outln(&alloc::format!("{} kilobytes are in {} directories.", num(dirk, 12), r.dirs));
        outln(&alloc::format!("{} kilobytes are in {} user files.", num(filek, 12), r.files));
        outln(&alloc::format!("{} kilobytes are reserved for system use.", num(sys, 12)));
        outln(&alloc::format!("{} kilobytes are available for use.", num(freek, 12)));
    }
    if fix {
        // Unlocking remounts the volume the repair rewrote.
        drop(vol);
        disk.unlock();
    }
    if r.ok() { 0 } else { 1 }
}
