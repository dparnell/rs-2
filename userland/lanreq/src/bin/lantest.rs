//! LANTEST: checks of the LAN requester against an SMB server
//! (tools/scripts/smbhost.py; tools/scripts/lantest.sh runs it all).
//! `LANTEST [server [share [printshare [user password]]]]`, by default
//! SMBHOST DATA LPT rs2 secret. Prints PASS/FAIL lines and a summary.
//! `/PORT:n` is the server's SMB port; `/PEER:name` another name of the
//! same server, which makes this machine two clients of it: what one
//! caches, locks and denies is tested against the other. Prints how fast
//! the reads and writes were. Leaves FROMRS2.BIN (the pattern of `pattern()`) and a print job on the
//! server for the host side to compare.
#![no_std]
#![no_main]
extern crate alloc;
use alloc::string::String;
use alloc::vec::Vec;
use os2::path::cstr;
use os2::*;
use utils::files;
use core::sync::atomic::{AtomicU32, Ordering::Relaxed};
os2::entry!(main);

static mut FAILS: u32 = 0;
static mut PASSES: u32 = 0;

fn check(name: &str, ok: bool, detail: &str) {
    if ok {
        unsafe { PASSES += 1 };
        utils::outln(&alloc::format!("PASS {name}"));
    } else {
        unsafe { FAILS += 1 };
        utils::outln(&alloc::format!("FAIL {name} {detail}"));
    }
}

/// The test pattern: `n` bytes of a 32-bit LCG (the host side makes the same).
fn pattern(n: usize, seed: u32) -> Vec<u8> {
    let mut x = seed;
    (0..n)
        .map(|_| {
            x = x.wrapping_mul(1664525).wrapping_add(1013904223);
            (x >> 24) as u8
        })
        .collect()
}

fn rc_of(r: Result<(), u32>) -> u32 {
    r.err().unwrap_or(0)
}

fn fs_info(d: &str) -> (u16, String, String) {
    let name = cstr(d);
    let mut buf = [0u8; 256];
    let mut cb = buf.len() as u32;
    if unsafe { DosQueryFSAttach(name.as_ptr(), 0, 1, buf.as_mut_ptr(), &mut cb) } != 0 {
        return (0, String::new(), String::new());
    }
    let typ = u16::from_le_bytes([buf[0], buf[1]]);
    let cb_name = u16::from_le_bytes([buf[2], buf[3]]) as usize;
    let cb_fsd = u16::from_le_bytes([buf[4], buf[5]]) as usize;
    let cb_data = u16::from_le_bytes([buf[6], buf[7]]) as usize;
    let at = 8 + cb_name + 1;
    let fsd: String = buf[at..at + cb_fsd].iter().map(|&b| b as char).collect();
    let dat: String = buf[at + cb_fsd + 1..at + cb_fsd + 1 + cb_data].iter().take_while(|&&b| b != 0).map(|&b| b as char).collect();
    (typ, fsd, dat)
}

unsafe extern "C" {
    #[link_name = "NETAPI32.146"]
    fn Net32WkstaGetInfo(server: *const u8, level: u32, buf: *mut u8, cb: u32, ptotal: *mut u32) -> u32;
    #[link_name = "NETAPI32.128"]
    fn Net32UseEnum(server: *const u8, level: u32, buf: *mut u8, cb: u32, pread: *mut u32, ptotal: *mut u32) -> u32;
    #[link_name = "NETAPI32.129"]
    fn Net32UseGetInfo(server: *const u8, name: *const u8, level: u32, buf: *mut u8, cb: u32, ptotal: *mut u32) -> u32;
    #[link_name = "NETAPI32.122"]
    fn Net32ShareEnum(server: *const u8, level: u32, buf: *mut u8, cb: u32, pread: *mut u32, ptotal: *mut u32) -> u32;
    #[link_name = "NETAPI32.119"]
    fn Net32ShareAdd(server: *const u8, level: u32, buf: *const u8, cb: u32) -> u32;
    #[link_name = "NETAPI32.121"]
    fn Net32ShareDel(server: *const u8, name: *const u8, r: u32) -> u32;
    #[link_name = "NETAPI32.123"]
    fn Net32ShareGetInfo(server: *const u8, name: *const u8, level: u32, buf: *mut u8, cb: u32, ptotal: *mut u32) -> u32;
    #[link_name = "NETAPI32.102"]
    fn Net32ServerGetInfo(server: *const u8, level: u32, buf: *mut u8, cb: u32, ptotal: *mut u32) -> u32;
    #[link_name = "NETAPI32.107"]
    fn Net32ServiceEnum(server: *const u8, level: u32, buf: *mut u8, cb: u32, pread: *mut u32, ptotal: *mut u32) -> u32;
    #[link_name = "NETAPI32.101"]
    fn Net32ServerEnum2(server: *const u8, level: u32, buf: *mut u8, cb: u32, pread: *mut u32, ptotal: *mut u32, typ: u32, domain: *const u8) -> u32;
    #[link_name = "NETAPI32.39"]
    fn Net32ConfigGet2(server: *const u8, r: *const u8, comp: *const u8, param: *const u8, buf: *mut u8, cb: u32, plen: *mut u32) -> u32;
}

/// The C string a flat pointer in a NETAPI32 result points at.
fn ptr_str(b: &[u8], at: usize) -> String {
    let p = u32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]]) as *const u8;
    unsafe { lanreq::netapi::str_at(p) }.unwrap_or_default()
}

fn netapi32_checks(server: &str, share: &str, unc: &str) {
    let mut buf = alloc::vec![0u8; 4096];
    let (mut read, mut total) = (0u32, 0u32);
    let rc = unsafe { Net32WkstaGetInfo(core::ptr::null(), 10, buf.as_mut_ptr(), 4096, &mut total) };
    check("Net32WkstaGetInfo 10", rc == 0 && ptr_str(&buf, 0) == lanreq::status().computer && ptr_str(&buf, 8) == "WORKGROUP", &alloc::format!("{rc}"));
    let rc = unsafe { Net32UseEnum(core::ptr::null(), 1, buf.as_mut_ptr(), 4096, &mut read, &mut total) };
    let local: String = buf[..9].iter().take_while(|&&b| b != 0).map(|&b| b as char).collect();
    check("Net32UseEnum 1", rc == 0 && read >= 1 && local == "X:" && ptr_str(&buf, 10).eq_ignore_ascii_case(unc), &alloc::format!("{rc} {read} {local}"));
    let rc = unsafe { Net32UseEnum(core::ptr::null(), 1, buf.as_mut_ptr(), 20, &mut read, &mut total) };
    check("Net32UseEnum small buffer", rc == 234 && read == 0 && total >= 1, &alloc::format!("{rc} {read} {total}"));
    let rc = unsafe { Net32UseGetInfo(core::ptr::null(), cstr("X:").as_ptr(), 1, buf.as_mut_ptr(), 4096, &mut total) };
    check("Net32UseGetInfo", rc == 0 && u16::from_le_bytes([buf[20], buf[21]]) == 0, &alloc::format!("{rc}"));
    let rc = unsafe { Net32UseGetInfo(core::ptr::null(), cstr("Q:").as_ptr(), 1, buf.as_mut_ptr(), 4096, &mut total) };
    check("Net32UseGetInfo missing", rc == 2250, &alloc::format!("{rc}"));
    let srv = cstr(&alloc::format!("\\\\{server}"));
    let rc = unsafe { Net32ShareEnum(srv.as_ptr(), 1, buf.as_mut_ptr(), 4096, &mut read, &mut total) };
    let names: Vec<String> = (0..read as usize).map(|i| buf[i * 20..i * 20 + 13].iter().take_while(|&&b| b != 0).map(|&b| b as char).collect()).collect();
    check("Net32ShareEnum 1", rc == 0 && names.iter().any(|n| n.eq_ignore_ascii_case(share)), &alloc::format!("{rc} {names:?}"));
    let rc = unsafe { Net32ServerEnum2(core::ptr::null(), 1, buf.as_mut_ptr(), 4096, &mut read, &mut total, 0xFFFF_FFFF, core::ptr::null()) };
    let names: Vec<String> = (0..read as usize).map(|i| buf[i * 26..i * 26 + 16].iter().take_while(|&&b| b != 0).map(|&b| b as char).collect()).collect();
    check("Net32ServerEnum2 1", rc == 0 && names.iter().any(|n| n.eq_ignore_ascii_case(server)), &alloc::format!("{rc} {names:?}"));
    let rc = unsafe { Net32ServerEnum2(core::ptr::null(), 0, buf.as_mut_ptr(), 4096, &mut read, &mut total, 0x8000_0000, core::ptr::null()) };
    let ours = (0..read as usize).any(|i| buf[i * 16..].starts_with(b"WORKGROUP\0"));
    check("Net32ServerEnum2 domains", rc == 0 && ours, &alloc::format!("{rc} {read}"));
    let rc = unsafe { Net32ConfigGet2(core::ptr::null(), core::ptr::null(), cstr("requester").as_ptr(), cstr("computername").as_ptr(), buf.as_mut_ptr(), 4096, &mut total) };
    check("Net32ConfigGet2", rc == 0 && buf.starts_with(b"RS2TEST\0"), &alloc::format!("{rc}"));
}

/// `LANTEST /SAME X: E:\\DATA`: a drive of this computer's own server and
/// the shared directory itself. What a program here does to a file must
/// reach the clients that keep some of it.
fn same_checks(net: &str, disk: &str) -> u32 {
    two_clients(net, disk);
    let (n, d) = (alloc::format!("{net}\\SAME.DAT"), alloc::format!("{disk}\\SAME.DAT"));
    let from = alloc::format!("{disk}\\SAME2.DAT");
    let _ = files::write_file(&from, &pattern(120_000, 12));
    // Each changes the file on the disk; what it is then.
    let ways: [(&str, &dyn Fn() -> bool, u32, u32); 5] = [
        ("DosOpen replaces it", &|| files::write_file(&d, &pattern(90_000, 11)).is_ok(), 90_000, 11),
        ("DosCopy over it", &|| unsafe { DosCopy(cstr(&from).as_ptr(), cstr(&d).as_ptr(), 1) } == 0, 120_000, 12),
        ("DosSetFileSize", &|| open(&d, RDWR | DENY_NONE).is_ok_and(|h| unsafe { DosSetFileSize(h, 50_000) == 0 && DosClose(h) == 0 }), 50_000, 10),
        ("DosCopy over it through the network", &|| unsafe { DosCopy(cstr(&from).as_ptr(), cstr(&n).as_ptr(), 1) } == 0, 120_000, 12),
        ("written through the network", &|| files::write_file(&n, &pattern(70_000, 13)).is_ok(), 70_000, 13),
    ];
    for (what, change, len, seed) in ways {
        let _ = files::write_file(&d, &pattern(100_000, 10));
        // (`write_file` lets others neither read nor write.)
        let replaces = what.contains("replaces") || what.contains("through");
        let Ok(h) = open(&n, READ | DENY_NONE) else {
            check(what, false, "open");
            continue;
        };
        let old = pattern(100_000, 10);
        let kept = (0..100u32).all(|i| read_at(h, i * 1000, 1000).as_deref() == Ok(&old[i as usize * 1000..][..1000]));
        if replaces {
            // Refused while it is open; nothing may have changed then.
            unsafe { DosClose(h) };
        }
        let done = change();
        unsafe { DosSleep(100) };
        let new = pattern(len as usize, seed);
        let h = if replaces { open(&n, READ | DENY_NONE).unwrap_or(0) } else { h };
        let now = (0..len / 1000).all(|i| read_at(h, i * 1000, 1000).as_deref() == Ok(&new[i as usize * 1000..][..1000]));
        let mut end = 0;
        unsafe {
            DosSetFilePtr(h, 0, 2, &mut end);
            DosClose(h);
        }
        check(what, kept && done && now && end == len, &alloc::format!("{kept} {done} {now} {end}"));
    }
    for f in [&d, &from] {
        let rc = unsafe { DosDelete(cstr(f).as_ptr()) };
        check("delete it", rc == 0, &alloc::format!("{rc}"));
    }
    let (p, f) = unsafe { (PASSES, FAILS) };
    utils::outln(&alloc::format!("SAMETEST: {p} passed, {f} failed"));
    (f != 0) as u32
}

// ---- /HAMMER ----

const HANDS: usize = 8;
const HAMMER_FILES: u32 = 3;
/// 0: work, 1: stop and keep the files open, 2: compare, 3: end.
static PHASE: AtomicU32 = AtomicU32::new(0);
static ROUND: AtomicU32 = AtomicU32::new(0);
/// How many have done what the phase asks.
static ARRIVED: AtomicU32 = AtomicU32::new(0);
static STALE: AtomicU32 = AtomicU32::new(0);
static ODD: AtomicU32 = AtomicU32::new(0);
static WORK: AtomicU32 = AtomicU32::new(0);
static mut HAMMER: (String, String, u32) = (String::new(), String::new(), 0);

/// A file by 5000 bytes (small reads: they are cached).
fn whole(h: u32) -> Result<Vec<u8>, u32> {
    let mut v = Vec::new();
    loop {
        let d = read_at(h, v.len() as u32, 5000)?;
        let n = d.len();
        v.extend(d);
        if n < 5000 {
            return Ok(v);
        }
    }
}

unsafe extern "C" fn hand(me: u32) {
    let (net, disk, seed) = unsafe { &*core::ptr::addr_of!(HAMMER) };
    let mut x = seed.wrapping_mul(0x9e37_79b9) ^ (me + 1).wrapping_mul(0x85eb_ca6b) | 1;
    let mut rnd = |n: u32| {
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        x % n
    };
    let (mut held, mut seen): (Vec<(u32, u32, bool)>, u32) = (Vec::new(), 0);
    loop {
        let phase = PHASE.load(Relaxed);
        if phase == 0 {
            seen = 0;
            if held.len() < 3 {
                // Every fourth thread works on the disk only.
                let (f, on_disk) = (rnd(HAMMER_FILES), me % 4 == 3 || rnd(6) == 0);
                let name = alloc::format!("{}\\HAMMER{f}.DAT", if on_disk { disk } else { net });
                match open(&name, RDWR | DENY_NONE) {
                    Ok(h) => held.push((h, f, on_disk)),
                    Err(_) => _ = ODD.fetch_add(1, Relaxed),
                }
                continue;
            }
            let (h, ..) = held[rnd(3) as usize];
            let at = rnd(330_000);
            let rc = match rnd(20) {
                0 => {
                    let i = rnd(3) as usize;
                    unsafe { DosClose(held.swap_remove(i).0) }
                }
                1 => match unsafe { DosSetFileSize(h, 200_000 + rnd(150_000)) } {
                    33 => 0,
                    e => e,
                },
                2 => {
                    let r = [at, 100];
                    match locks(h, None, Some(r), 0, false) {
                        0 => {
                            write_at(h, at + 10, &[me as u8; 20]);
                            locks(h, Some(r), None, 0, false)
                        }
                        _ => 0,
                    }
                }
                3..7 => match write_at(h, at, &[rnd(256) as u8; 700][..1 + rnd(700) as usize]) {
                    // Another's lock.
                    33 => 0,
                    e => e,
                },
                7..10 => {
                    // From front to back for a while: read ahead.
                    for i in 0..12 {
                        let _ = read_at(h, at / 2 + i * 16384, 16384);
                    }
                    0
                }
                _ => {
                    let _ = read_at(h, at, 1 + rnd(3000));
                    0
                }
            };
            if rc != 0 {
                ODD.fetch_add(1, Relaxed);
            }
            WORK.fetch_add(1, Relaxed);
        } else if phase != seen {
            seen = phase;
            if phase == 2 {
                for &(h, f, on_disk) in &held {
                    let real = open(&alloc::format!("{disk}\\HAMMER{f}.DAT"), READ | DENY_NONE).and_then(|d| {
                        let r = whole(d);
                        unsafe { DosClose(d) };
                        r
                    });
                    let mine = whole(h);
                    if real.is_err() || mine != real {
                        STALE.fetch_add(1, Relaxed);
                        let (a, b) = (real.unwrap_or_default(), mine.as_ref().map_or(&[][..], |v| v));
                        let at = a.iter().zip(b).position(|(a, b)| a != b);
                        utils::outln(&alloc::format!("STALE round {} thread {me} file {f} disk {on_disk}: {} and {} bytes, {:?}, differ at {at:?}", ROUND.load(Relaxed), a.len(), b.len(), mine.as_ref().err()));
                    }
                }
            }
            if phase == 3 {
                for (h, ..) in held.drain(..) {
                    unsafe { DosClose(h) };
                }
            }
            ARRIVED.fetch_add(1, Relaxed);
            if phase == 3 {
                return;
            }
        } else {
            unsafe { DosSleep(1) };
        }
    }
}

/// `LANTEST /HAMMER X: E:\\DATA SECONDS SEED`: threads change and read a few
/// files, through the server and on its disk; now and then all stop, and
/// every open file must show what is on the disk.
fn hammer(net: &str, disk: &str, secs: u32, seed: u32) -> u32 {
    unsafe { *core::ptr::addr_of_mut!(HAMMER) = (net.into(), disk.into(), seed) };
    for f in 0..HAMMER_FILES {
        let r = files::write_file(&alloc::format!("{disk}\\HAMMER{f}.DAT"), &pattern(300_000, f + 1));
        check("hammer file", r.is_ok(), &alloc::format!("{r:?}"));
    }
    for i in 0..HANDS as u32 {
        let mut tid = 0;
        let rc = unsafe { DosCreateThread(&mut tid, hand, i, 0, 131072) };
        check("hammer thread", rc == 0, &alloc::format!("{rc}"));
    }
    let start = ms();
    let to = |phase: u32| {
        ARRIVED.store(0, Relaxed);
        PHASE.store(phase, Relaxed);
        let t = ms();
        while phase != 0 && ARRIVED.load(Relaxed) < HANDS as u32 {
            unsafe { DosSleep(2) };
            if ms().wrapping_sub(t) > 30_000 {
                return false;
            }
        }
        true
    };
    let mut all = true;
    while all && ms().wrapping_sub(start) < secs * 1000 {
        unsafe { DosSleep(300) };
        all = to(1);
        // The last breaks arrive.
        unsafe { DosSleep(100) };
        all = all && to(2);
        ROUND.fetch_add(1, Relaxed);
        all = all && (to(0) || true);
    }
    all = all && to(3);
    check("hammer: nobody hangs", all, &alloc::format!("{} of {HANDS}", ARRIVED.load(Relaxed)));
    let (n, odd) = (STALE.load(Relaxed), ODD.load(Relaxed));
    check("hammer: every open file is as on the disk", n == 0, &alloc::format!("{n}"));
    check("hammer: no errors", odd == 0, &alloc::format!("{odd}"));
    if all {
        for f in 0..HAMMER_FILES {
            unsafe { DosDelete(cstr(&alloc::format!("{disk}\\HAMMER{f}.DAT")).as_ptr()) };
        }
    }
    let (p, f) = unsafe { (PASSES, FAILS) };
    utils::outln(&alloc::format!("HAMMER: {p} passed, {f} failed; {} rounds, {} operations", ROUND.load(Relaxed), WORK.load(Relaxed)));
    (f != 0) as u32
}

/// `LANTEST /LOCAL`: the calls about this computer's own server, which
/// runs.
fn local_checks() -> u32 {
    let mut buf = alloc::vec![0u8; 4096];
    let (mut read, mut total) = (0u32, 0u32);
    let null = core::ptr::null();
    let (path, remark, name) = (cstr("c:\\os2\\dll\\"), cstr("By the API"), cstr("APISHARE"));
    let mut b = [0u8; 40];
    b[..9].copy_from_slice(&name);
    b[16..20].copy_from_slice(&(remark.as_ptr() as u32).to_le_bytes());
    b[22..24].copy_from_slice(&5u16.to_le_bytes());
    b[26..30].copy_from_slice(&(path.as_ptr() as u32).to_le_bytes());
    let rc = unsafe { Net32ShareAdd(null, 2, b.as_ptr(), 40) };
    check("Net32ShareAdd", rc == 0, &alloc::format!("{rc}"));
    let rc = unsafe { Net32ShareAdd(null, 2, b.as_ptr(), 40) };
    check("Net32ShareAdd twice", rc == 2118, &alloc::format!("{rc}"));
    let rc = unsafe { Net32ShareGetInfo(null, name.as_ptr(), 2, buf.as_mut_ptr(), 4096, &mut total) };
    let w = |b: &[u8], o: usize| u16::from_le_bytes([b[o], b[o + 1]]);
    check("Net32ShareGetInfo 2", rc == 0 && w(&buf, 14) == 0 && w(&buf, 22) == 5 && w(&buf, 24) == 0 && ptr_str(&buf, 16) == "By the API" && ptr_str(&buf, 26) == "C:\\OS2\\DLL", &alloc::format!("{rc} {}", ptr_str(&buf, 26)));
    let rc = unsafe { Net32ShareEnum(null, 2, buf.as_mut_ptr(), 4096, &mut read, &mut total) };
    let names: Vec<String> = (0..read as usize).map(|i| buf[i * 40..i * 40 + 13].iter().take_while(|&&b| b != 0).map(|&b| b as char).collect()).collect();
    check("Net32ShareEnum 2", rc == 0 && names.iter().any(|n| n == "APISHARE") && names.iter().any(|n| n == "IPC$"), &alloc::format!("{rc} {names:?}"));
    let rc = unsafe { Net32ShareDel(null, name.as_ptr(), 0) };
    let rc2 = unsafe { Net32ShareDel(null, name.as_ptr(), 0) };
    check("Net32ShareDel", (rc, rc2) == (0, 2310), &alloc::format!("{rc} {rc2}"));
    let rc = unsafe { Net32ServerGetInfo(null, 1, buf.as_mut_ptr(), 4096, &mut total) };
    let n: String = buf[..16].iter().take_while(|&&b| b != 0).map(|&b| b as char).collect();
    check("Net32ServerGetInfo", rc == 0 && n == lanreq::status().computer, &alloc::format!("{rc} {n}"));
    let rc = unsafe { Net32ServiceEnum(null, 0, buf.as_mut_ptr(), 4096, &mut read, &mut total) };
    check("Net32ServiceEnum", rc == 0 && read == 2 && buf.starts_with(b"REQUESTER\0") && buf[16..].starts_with(b"SERVER\0"), &alloc::format!("{rc} {read}"));
    0
}

fn ms() -> u32 {
    let mut t = 0;
    unsafe { DosQuerySysInfo(14, 14, &mut t, 4) };
    t
}

fn speed(what: &str, bytes: usize, since: u32) {
    let t = ms().wrapping_sub(since).max(1);
    utils::outln(&alloc::format!("SPEED {what}: {bytes} bytes in {t} ms ({} KB/s)", bytes as u64 * 1000 / 1024 / t as u64));
}

const READ: u32 = 0;
const RDWR: u32 = 2;
const DENY_ALL: u32 = 0x10;
const DENY_WRITE: u32 = 0x20;
const DENY_NONE: u32 = 0x40;

/// Open an existing file with an access and sharing mode.
fn open(path: &str, mode: u32) -> Result<u32, u32> {
    let (mut h, mut action) = (0, 0);
    let rc = unsafe { DosOpen(cstr(path).as_ptr(), &mut h, &mut action, 0, 0, 1, mode, core::ptr::null_mut()) };
    if rc == 0 { Ok(h) } else { Err(rc) }
}

fn read_at(h: u32, off: u32, n: u32) -> Result<Vec<u8>, u32> {
    let (mut at, mut got) = (0, 0);
    let mut b = alloc::vec![0u8; n as usize];
    let mut rc = unsafe { DosSetFilePtr(h, off as i32, 0, &mut at) };
    if rc == 0 {
        rc = unsafe { DosRead(h, b.as_mut_ptr(), n, &mut got) };
    }
    b.truncate(got as usize);
    if rc == 0 { Ok(b) } else { Err(rc) }
}

fn write_at(h: u32, off: u32, d: &[u8]) -> u32 {
    let (mut at, mut put) = (0, 0);
    let rc = unsafe { DosSetFilePtr(h, off as i32, 0, &mut at) };
    if rc != 0 { rc } else { unsafe { DosWrite(h, d.as_ptr(), d.len() as u32, &mut put) } }
}

fn locks(h: u32, unlock: Option<[u32; 2]>, lock: Option<[u32; 2]>, timeout: u32, shared: bool) -> u32 {
    let p = |r: &Option<[u32; 2]>| r.as_ref().map_or(core::ptr::null(), |r| r.as_ptr());
    unsafe { SetFileLocks(h, p(&unlock), p(&lock), timeout, shared as u32) }
}

unsafe extern "C" {
    #[link_name = "DOSCALLS.428"]
    fn SetFileLocks(h: u32, unlock: *const u32, lock: *const u32, timeout: u32, flags: u32) -> u32;
}

unsafe extern "C" fn reads_on(h: u32) {
    let mut at = 0;
    loop {
        match read_at(h, at, 16 << 10) {
            Ok(d) if d.len() == 16 << 10 => at += 16 << 10,
            _ => at = 0,
        }
    }
}

unsafe extern "C" {
    #[link_name = "DOSCALLS.111"]
    fn KillThread(tid: u32) -> u32;
}

/// What is read ahead of a program must not outlive what it was read from.
/// `real_locks`: the server has them (smbhost.py only says so).
fn read_ahead(drive: &str, real_locks: bool) {
    const PIECE: u32 = 16 << 10;
    let (name, other) = (alloc::format!("{drive}\\AHEAD.DAT"), alloc::format!("{drive}\\AHEAD2.DAT"));
    let mut want = pattern(2_000_001, 9);
    let rc = files::write_file(&name, &want);
    let (Ok(h), Ok(h2)) = (open(&name, RDWR | DENY_NONE), open(&name, RDWR | DENY_NONE)) else {
        return check("read-ahead file", false, &alloc::format!("{rc:?}"));
    };
    // Writes a little way ahead of the reader, by the same handle and by
    // another: seen at once.
    let mut wrong = Vec::new();
    for i in 0..want.len() as u32 / PIECE + 1 {
        if i % 5 == 3 {
            let at = i * PIECE + [100, 70_000, 200_000, 600_000][i as usize / 5 % 4];
            if (at as usize) + 8 < want.len() {
                let d = [i as u8; 8];
                want[at as usize..][..8].copy_from_slice(&d);
                if write_at(if i % 2 == 0 { h } else { h2 }, at, &d) != 0 {
                    wrong.push(i);
                }
            }
        }
        let at = (i * PIECE) as usize;
        if read_at(h, i * PIECE, PIECE).as_deref() != Ok(&want[at..want.len().min(at + PIECE as usize)]) {
            wrong.push(i);
        }
    }
    check("read-ahead sees our writes", wrong.is_empty(), &alloc::format!("{wrong:?}"));

    // Two that read the same file at different places, by turns.
    let ok = (0..40u32).all(|i| {
        let (a, b) = (i * PIECE, 1_000_000 + i * PIECE);
        read_at(h, a, PIECE).as_deref() == Ok(&want[a as usize..][..PIECE as usize]) && read_at(h2, b, PIECE).as_deref() == Ok(&want[b as usize..][..PIECE as usize])
    });
    check("two readers by turns", ok, "");

    if real_locks {
        // A lock of one handle holds against the other, whatever was read
        // around it, and only for its own bytes.
        let rc = locks(h2, None, Some([150_000, 10]), 0, false);
        let cold = read_at(h, 149_000, 500);
        check("first read beside a lock", cold.as_deref() == Ok(&want[149_000..149_500]), &alloc::format!("{:?}", cold.map(|d| d.len())));
        let owner = (0..20u32).all(|i| read_at(h2, i * PIECE, PIECE).as_deref() == Ok(&want[(i * PIECE) as usize..][..PIECE as usize]));
        unsafe { DosSleep(50) };
        let (inside, before) = (read_at(h, 150_000, 4), read_at(h, 149_000, 500));
        let past = (12..30u32).all(|i| read_at(h, i * PIECE, PIECE).as_deref() == Ok(&want[(i * PIECE) as usize..][..PIECE as usize]));
        let e = locks(h2, Some([150_000, 10]), None, 0, false);
        let after = read_at(h, 150_000, 4);
        check("a lock among what is read ahead", rc == 0 && owner && inside == Err(33) && e == 0, &alloc::format!("{rc} {owner} {:?} {e}", inside.map(|d| d.len())));
        check("reading beside a lock", before.as_deref() == Ok(&want[149_000..149_500]) && past, &alloc::format!("{:?} {past}", before.map(|d| d.len())));
        check("reading what was unlocked", after.as_deref() == Ok(&want[150_000..150_004]), "");
    }

    // Threads that end while they wait for what is read ahead.
    let mut bad = Vec::new();
    for i in 0..10u32 {
        let Ok(k) = open(&name, READ | DENY_NONE) else {
            bad.push(i);
            break;
        };
        let mut tid = 0;
        let rc = unsafe { DosCreateThread(&mut tid, reads_on, k, 0, 65536) };
        unsafe { DosSleep(3 + i * 7) };
        let t = ms();
        unsafe {
            KillThread(tid);
            DosWaitThread(&mut tid, 0);
        }
        let took = ms().wrapping_sub(t);
        let at = 500_000 + i * PIECE;
        let ok = read_at(k, at, PIECE).as_deref() == Ok(&want[at as usize..][..PIECE as usize]);
        unsafe { DosClose(k) };
        if rc != 0 || !ok || took > 3000 {
            bad.push(i);
        }
    }
    check("ended while reading ahead", bad.is_empty(), &alloc::format!("{bad:?}"));

    // The file shrinks just ahead of the reader.
    let ok = (0..20u32).all(|i| read_at(h, i * PIECE, PIECE).is_ok_and(|d| d.len() == PIECE as usize));
    let rc = unsafe { DosSetFileSize(h2, 400_000) };
    let end: usize = (20..60u32).map(|i| read_at(h, i * PIECE, PIECE).map_or(0, |d| d.len())).sum();
    check("read-ahead of a file that shrinks", ok && rc == 0 && end == 400_000 - 20 * PIECE as usize, &alloc::format!("{rc} {end}"));
    unsafe {
        DosClose(h);
        DosClose(h2);
    }

    // Closed while something is on its way: nothing holds the file then.
    let _ = files::write_file(&name, &want);
    let mut bad = Vec::new();
    for i in 0..12u32 {
        let (from, to) = if i % 2 == 0 { (&name, &other) } else { (&other, &name) };
        let Ok(h) = open(from, READ | DENY_WRITE) else {
            bad.push(i);
            break;
        };
        for k in 0..=i {
            let _ = read_at(h, k * PIECE, PIECE);
        }
        unsafe { DosClose(h) };
        // (Renaming wants it closed; so does writing.)
        let rc = unsafe { DosMove(cstr(from).as_ptr(), cstr(to).as_ptr()) };
        let w = open(to, RDWR | DENY_ALL);
        if let Ok(h) = w {
            let d = [i as u8; 8];
            if write_at(h, 90_000, &d) != 0 {
                bad.push(i);
            }
            unsafe { DosClose(h) };
        }
        let seen = open(to, READ | DENY_NONE).and_then(|h| {
            let r = read_at(h, 90_000, 8);
            unsafe { DosClose(h) };
            r
        });
        if rc != 0 || w.is_err() || seen.as_deref() != Ok(&[i as u8; 8]) {
            bad.push(i);
        }
    }
    check("closed while reading ahead", bad.is_empty(), &alloc::format!("{bad:?}"));
    let rc = unsafe { DosDelete(cstr(&name).as_ptr()) };
    check("deleted after reading ahead", rc == 0 && !files::exists(&name), &alloc::format!("{rc}"));
}

/// This machine as two clients: `a` and `b` are the same directory.
fn two_clients(a: &str, b: &str) {
    let (fa, fb) = (alloc::format!("{a}\\TWO.DAT"), alloc::format!("{b}\\TWO.DAT"));
    let old = pattern(300_000, 5);
    let _ = files::write_file(&fa, &old);
    let ha = open(&fa, RDWR | DENY_NONE);
    let hb = open(&fb, RDWR | DENY_NONE);
    check("two clients open", ha.is_ok() && hb.is_ok(), &alloc::format!("{ha:?} {hb:?}"));
    let (Ok(ha), Ok(hb)) = (ha, hb) else { return };

    // Cached data must go when the other writes.
    let warm = (0..50).all(|i| read_at(ha, i * 1000, 100).as_deref() == Ok(&old[i as usize * 1000..][..100]));
    check("small reads", warm, "");
    let mut late = 0;
    let mut wrong = 0;
    for i in 0..50u32 {
        let d = [i as u8; 16];
        if write_at(hb, 500, &d) != 0 {
            wrong += 1;
        }
        // The server's notice may be under way for a moment.
        let t = ms();
        while read_at(ha, 500, 16).as_deref() != Ok(&d) {
            late += 1;
            if ms().wrapping_sub(t) > 2000 {
                wrong += 1;
                break;
            }
            unsafe { DosSleep(1) };
        }
    }
    check("other client's writes are seen", wrong == 0, &alloc::format!("{wrong} wrong"));
    utils::outln(&alloc::format!("NOTE {late} of 50 reads needed another look"));
    // The other writes where we are about to read, while we read on.
    let (na, nb) = (alloc::format!("{a}\\TWO2.DAT"), alloc::format!("{b}\\TWO2.DAT"));
    let mut want = pattern(3_000_000, 6);
    let _ = files::write_file(&na, &want);
    if let (Ok(ra), Ok(wb)) = (open(&na, READ | DENY_NONE), open(&nb, RDWR | DENY_NONE)) {
        let mut stale = Vec::new();
        for i in 0..want.len() / 16384 {
            if i % 10 == 9 {
                let at = i * 16384 + [50, 70_000, 300_000][i / 10 % 3];
                if at + 8 < want.len() {
                    want[at..at + 8].fill(i as u8);
                    if write_at(wb, at as u32, &[i as u8; 8]) != 0 {
                        stale.push(i);
                    }
                    // (For the server's notice.)
                    unsafe { DosSleep(100) };
                }
            }
            if read_at(ra, i as u32 * 16384, 16384).as_deref() != Ok(&want[i * 16384..][..16384]) {
                stale.push(i);
            }
        }
        check("other client's writes just ahead", stale.is_empty(), &alloc::format!("{stale:?}"));
        unsafe {
            DosClose(ra);
            DosClose(wb);
        }
    }
    let _ = unsafe { DosDelete(cstr(&na).as_ptr()) };
    let rc = write_at(hb, 300_000, b"tail");
    let mut end = 0;
    let rs = unsafe { DosSetFilePtr(ha, 0, 2, &mut end) };
    check("other client's growth is seen", rc == 0 && rs == 0 && end == 300_004, &alloc::format!("{rc} {rs} {end}"));

    // Locks.
    let e = locks(ha, None, Some([1000, 10]), 0, false);
    check("lock", e == 0, &alloc::format!("{e}"));
    let e = locks(hb, None, Some([1005, 10]), 0, false);
    check("other client's lock refused", e == 33, &alloc::format!("{e}"));
    let t = ms();
    let e = locks(hb, None, Some([1005, 10]), 500, false);
    let t = ms().wrapping_sub(t);
    check("lock waits for its time", e == 33 && (400..3000).contains(&t), &alloc::format!("{e} after {t} ms"));
    let e = read_at(hb, 1000, 4);
    check("other client cannot read it", e == Err(33), &alloc::format!("{:?}", e.map(|v| v.len())));
    check("the owner can", read_at(ha, 1000, 4).as_deref() == Ok(&old[1000..1004]), "");
    let e = (locks(ha, Some([1000, 10]), None, 0, false), locks(hb, None, Some([1005, 10]), 0, true));
    check("unlock lets it in", e == (0, 0), &alloc::format!("{e:?}"));
    let e = (locks(ha, None, Some([1005, 10]), 0, true), locks(ha, None, Some([1006, 1]), 0, false));
    check("shared locks share", e == (0, 33), &alloc::format!("{e:?}"));
    unsafe { DosClose(hb) };
    let e = locks(ha, None, Some([1012, 1]), 0, true);
    check("closing unlocks", e == 0, &alloc::format!("{e}"));
    unsafe { DosClose(ha) };

    // Sharing modes.
    let ha = open(&fa, READ | DENY_WRITE);
    let e = open(&fb, RDWR | DENY_NONE);
    check("deny-write holds", ha.is_ok() && e == Err(32), &alloc::format!("{ha:?} {e:?}"));
    let hb = open(&fb, READ | DENY_NONE);
    check("readers may share", hb.is_ok(), &alloc::format!("{hb:?}"));
    for h in [ha, hb].into_iter().flatten() {
        unsafe { DosClose(h) };
    }
    let rc = unsafe { DosDelete(cstr(&fb).as_ptr()) };
    check("delete after closing", rc == 0 && !files::exists(&fa), &alloc::format!("{rc}"));
}

/// The client runs in a process (not `/PROCESS:no`), which ends in every way
/// it can (`rs2smbtest` on the kernel's command line makes these names do
/// it): the system goes on, and so do files open meanwhile.
fn crashes(drive: &str, big: &[u8]) {
    let file = |n: &str| alloc::format!("{drive}\\{n}");
    let fails = |n: &str| {
        let t = ms();
        let r = open(&file(n), READ | DENY_NONE);
        (r.err().unwrap_or(0), ms().wrapping_sub(t))
    };
    // The whole file, but for the piece `h` has a lock in: that is refused.
    let whole = |what: &str, locked: Option<usize>| {
        // (Not `read_file`: it denies others to write, as `h` does.)
        let h = open(&file("FROMRS2.BIN"), READ | DENY_NONE).unwrap_or(0);
        let bad = (0..big.len()).step_by(65536).find(|&at| {
            let want = if locked == Some(at / 65536) { Err(&33) } else { Ok(&big[at..big.len().min(at + 65536)]) };
            read_at(h, at as u32, 65536).as_deref() != want
        });
        unsafe { DosClose(h) };
        check(what, h != 0 && bad.is_none(), &alloc::format!("{h} {bad:?}"));
    };
    let Ok(h) = open(&file("FROMRS2.BIN"), RDWR | DENY_NONE) else { return check("open before", false, "") };
    let l = locks(h, None, Some([4_000_000, 100]), 0, false);
    check("lock before", l == 0, &alloc::format!("{l}"));
    check("read before", read_at(h, 100, 500).as_deref() == Ok(&big[100..600]), "");

    // It ends while files are copied.
    let e = fails("SMBSOON.TST").0;
    check("a file that is not there", e == 110 || e == 2, &alloc::format!("{e}"));
    whole("ends while a file is read", Some(4_000_000 / 65536));
    fails("SMBSOON.TST");
    let r = files::write_file(&file("ENDS.BIN"), big);
    check("ends while a file is written", r.is_ok(), &alloc::format!("{r:?}"));
    let d = files::read_file(&file("ENDS.BIN"));
    check("what was written then", d.as_deref() == Ok(big), "");
    let rc = unsafe { DosDelete(cstr(&file("ENDS.BIN")).as_ptr()) };
    check("delete it", rc == 0, &alloc::format!("{rc}"));

    // The open file, its lock with it, on what is the third session.
    check("read on after it", read_at(h, 3_000_000, 5000).as_deref() == Ok(&big[3_000_000..3_005_000]), "");
    let l = locks(h, Some([4_000_000, 100]), None, 0, false);
    check("unlock after it", l == 0, &alloc::format!("{l}"));

    // (Five ends within 5 s, or a minute without the test switch, and it is
    // not started again for as long.)
    unsafe { DosSleep(6_000) };
    let e = fails("SMBPANIC.TST");
    check("panic", e.0 == 59, &alloc::format!("{e:?}"));
    whole("read after a panic", None);
    let e = fails("SMBWILD.TST");
    check("write to the kernel", e.0 == 59, &alloc::format!("{e:?}"));
    whole("read after it", None);
    unsafe { DosSleep(100) };
    let e = fails("SMBPANIC.TST");
    check("one end too many", e.0 != 0, &alloc::format!("{e:?}"));
    let e = fails("FROMRS2.BIN");
    check("no more for a while", e.0 != 0 && e.1 < 5000, &alloc::format!("{e:?}"));
    unsafe { DosSleep(6_000) };
    whole("read after a while", None);
    let e = fails("SMBHANG.TST");
    check("hang", e.0 == 59 && e.1 > 9_000, &alloc::format!("{e:?}"));
    whole("read after a hang", None);
    check("the open file", read_at(h, 5_000_000, 5000).as_deref() == Ok(&big[5_000_000..5_005_000]), "");
    unsafe { DosClose(h) };
}

fn main(s: &os2::Startup) -> u32 {
    let (mut opts, mut peer, mut found, mut crash) = (Vec::new(), None, None, false);
    let mut a = utils::args(s);
    if a.first().is_some_and(|x| x.eq_ignore_ascii_case("/LOCAL")) {
        return local_checks();
    }
    if let [o, net, disk, ..] = &a[..] {
        if o.eq_ignore_ascii_case("/SAME") {
            return same_checks(net, disk);
        }
        if o.eq_ignore_ascii_case("/HAMMER") {
            let n = |i: usize, d| a.get(i).and_then(|x| x.parse().ok()).unwrap_or(d);
            return hammer(net, disk, n(3, 15), n(4, 1));
        }
    }
    a.retain(|x| match x.strip_prefix('/').and_then(|o| o.split_once(':')) {
        Some((k, v)) if k.eq_ignore_ascii_case("PORT") => {
            opts.push(alloc::format!("/SMBPORT:{v}"));
            false
        }
        Some((k, v)) if k.eq_ignore_ascii_case("PEER") => {
            peer = Some(String::from(v));
            false
        }
        // NAME/GROUP: a machine that WS-Discovery must find.
        Some((k, v)) if k.eq_ignore_ascii_case("FIND") => {
            found = Some(String::from(v));
            false
        }
        Some((k, v)) if k.eq_ignore_ascii_case("ENCRYPT") => {
            opts.push(alloc::format!("/ENCRYPT:{v}"));
            false
        }
        Some((k, v)) if k.eq_ignore_ascii_case("PROCESS") => {
            opts.push(alloc::format!("/PROCESS:{v}"));
            false
        }
        Some((k, _)) if k.eq_ignore_ascii_case("CRASH") => {
            crash = true;
            false
        }
        _ => true,
    });
    let arg = |i: usize, d: &str| a.get(i).cloned().unwrap_or_else(|| String::from(d));
    let (server, share, pshare, user, pw) = (arg(0, "SMBHOST"), arg(1, "DATA"), arg(2, "LPT"), arg(3, "rs2"), arg(4, "secret"));
    let unc = alloc::format!("\\\\{server}\\{share}");

    // The requester.
    let r = lanreq::ensure_started(&opts);
    check("requester starts", r.is_ok(), &alloc::format!("{r:?}"));
    let st = lanreq::status();
    check("requester status", st.started && !st.computer.is_empty(), &alloc::format!("{st:?}"));
    check("logon", rc_of(lanreq::logon(&user, &pw, "")) == 0, "");
    check("logged on user", lanreq::status().user == user, "");

    // Browsing.
    let servers = lanreq::servers(None).unwrap_or_default();
    check("server list", servers.iter().any(|x| x.name.eq_ignore_ascii_case(&server)), &alloc::format!("{servers:?}"));
    if let Some((name, group)) = found.as_deref().and_then(|f| f.split_once('/')) {
        check("machine found", servers.iter().any(|x| x.name == name && x.workgroup == group), &alloc::format!("{servers:?}"));
    }
    let shares = lanreq::shares(&server);
    let ok = shares.as_ref().is_ok_and(|v| v.iter().any(|x| x.name.eq_ignore_ascii_case(&share) && x.typ == 0) && v.iter().any(|x| x.name.eq_ignore_ascii_case(&pshare) && x.typ == 1));
    check("share list", ok, &alloc::format!("{shares:?}"));
    check("unknown server", lanreq::shares("NOSUCHSRV").is_err(), "");

    // NET USE X:.
    check("use add", rc_of(lanreq::use_add("X", &unc, None, None)) == 0, "");
    check("use add twice", rc_of(lanreq::use_add("X", &unc, None, None)) == 85, "");
    check("use bad share", rc_of(lanreq::use_add("Y", &alloc::format!("\\\\{server}\\NOSUCH"), None, None)) == 67, "");
    let uses = lanreq::uses().unwrap_or_default();
    check("use list", uses.iter().any(|u| u.local == "X:" && u.remote.eq_ignore_ascii_case(&unc)), &alloc::format!("{uses:?}"));
    netapi32_checks(&server, &share, &unc);
    let (typ, fsd, data) = fs_info("X:");
    check("fs attach", typ == 4 && fsd == "LAN" && data.eq_ignore_ascii_case(&unc), &alloc::format!("{typ} {fsd} {data}"));

    // Files the host put there.
    let hello = files::read_file("X:\\HELLO.TXT");
    check("read host file", hello.as_deref() == Ok(b"Hello from the host\r\n".as_slice()), &alloc::format!("{hello:?}"));
    let unc_hello = files::read_file(&alloc::format!("{unc}\\hello.txt"));
    check("read by UNC name", unc_hello == hello, "");
    // (All at once first: that leaves nothing in the cache for the pieces of
    // 16 KB that read_file asks for.)
    if let Ok(h) = open("X:\\HOSTDATA.BIN", READ | DENY_NONE) {
        let t = ms();
        let d = read_at(h, 0, 5 << 20).unwrap_or_default();
        speed("read at once", d.len(), t);
        let t = ms();
        let n: usize = (0..4).map(|_| read_at(h, 0, 5 << 20).map_or(0, |d| d.len())).sum();
        speed("read at once again", n, t);
        check("read 5 MB at once", d == pattern(5 << 20, 7), &alloc::format!("len {}", d.len()));
        unsafe { DosClose(h) };
    }
    let t = ms();
    let host = files::read_file("X:\\HOSTDATA.BIN").unwrap_or_default();
    speed("read", host.len(), t);
    check("read 5 MB host file", host == pattern(5 * 1024 * 1024, 7), &alloc::format!("len {}", host.len()));

    // A large file written and read back.
    let big = pattern(5 * 1024 * 1024 + 123, 42);
    let t = ms();
    check("write 5 MB", files::write_file("X:\\FROMRS2.BIN", &big).is_ok(), "");
    speed("write", big.len(), t);
    if let Ok(h) = open("X:\\FROMRS2.BIN", READ | DENY_NONE) {
        let t = ms();
        let mut ok = true;
        for i in 0..4096u32 {
            ok &= read_at(h, i * 512, 512).is_ok_and(|d| d == big[i as usize * 512..][..512]);
        }
        unsafe { DosClose(h) };
        speed("read by 512 bytes", 2 << 20, t);
        check("read by 512 bytes", ok, "");
    }
    let t = ms();
    let n: usize = (0..3).map(|_| files::read_file("X:\\HOSTDATA.BIN").map_or(0, |d| d.len())).sum();
    speed("read by 16 KB again", n, t);
    let t = ms();
    let rc = unsafe { DosCopy(cstr("X:\\HOSTDATA.BIN").as_ptr(), cstr("NUL").as_ptr(), 1) };
    if rc == 0 {
        speed("copied to NUL", 5 << 20, t);
    }
    if let Ok(h) = open("X:\\HOSTDATA.BIN", READ | DENY_NONE) {
        let t = ms();
        let n: usize = (0..80).map(|i| read_at(h, i << 16, 1 << 16).map_or(0, |d| d.len())).sum();
        speed("read by 64 KB", n, t);
        unsafe { DosClose(h) };
    }
    read_ahead("X:", peer.is_some());
    if let Some(p) = &peer {
        let _ = lanreq::use_add("", &alloc::format!("\\\\{p}\\{share}"), Some(&pw), Some(&user));
        two_clients("X:", &alloc::format!("\\\\{p}\\{share}"));
        let _ = lanreq::use_del(&alloc::format!("\\\\{p}\\{share}"), true);
    }
    if crash {
        crashes("X:", &big);
    }
    let st = files::status("X:\\FROMRS2.BIN");
    check("size", st.as_ref().is_some_and(|s| s.cb_file as usize == big.len()), "");
    check("read back", files::read_file("X:\\FROMRS2.BIN").is_ok_and(|d| d == big), "");

    // Directories and wildcards.
    let rc = unsafe { DosCreateDir(cstr("X:\\SUB1").as_ptr(), core::ptr::null_mut()) };
    check("mkdir", rc == 0, &alloc::format!("{rc}"));
    for n in ["A.TXT", "B.TXT", "C.DAT"] {
        let _ = files::write_file(&alloc::format!("X:\\SUB1\\{n}"), n.as_bytes());
    }
    let f = files::find_all("X:\\SUB1\\*.TXT", 0);
    check("find *.TXT", f.len() == 2, &alloc::format!("{}", f.len()));
    let f = files::find_all("X:\\SUB1\\?.*", 0);
    check("find ?.*", f.len() == 3, &alloc::format!("{}", f.len()));
    let f = files::find_all("\\\\.\\none\\*", 0);
    check("find bad UNC", f.is_empty(), "");
    let f = files::find_all(&alloc::format!("{unc}\\SUB1\\*"), 0x10);
    check("find by UNC", f.len() == 3, &alloc::format!("{}", f.len()));
    let f = files::find_all("X:\\*", 0x10);
    check("find directories", f.iter().any(|x| x.name.eq_ignore_ascii_case("SUB1") && x.attr & 0x10 != 0), "");

    // Rename, delete, rmdir.
    let rc = unsafe { DosMove(cstr("X:\\SUB1\\C.DAT").as_ptr(), cstr("X:\\SUB1\\D.DAT").as_ptr()) };
    check("rename", rc == 0 && files::exists("X:\\SUB1\\D.DAT") && !files::exists("X:\\SUB1\\C.DAT"), &alloc::format!("{rc}"));
    let rc = unsafe { DosDeleteDir(cstr("X:\\SUB1").as_ptr()) };
    check("rmdir non-empty fails", rc != 0, "");
    for n in ["A.TXT", "B.TXT", "D.DAT"] {
        let rc = unsafe { DosDelete(cstr(&alloc::format!("X:\\SUB1\\{n}")).as_ptr()) };
        check("delete", rc == 0, &alloc::format!("{n} {rc}"));
    }
    let rc = unsafe { DosDelete(cstr("X:\\SUB1\\A.TXT").as_ptr()) };
    check("delete missing", rc == 2, &alloc::format!("{rc}"));
    let rc = unsafe { DosDeleteDir(cstr("X:\\SUB1").as_ptr()) };
    check("rmdir", rc == 0 && !files::exists("X:\\SUB1"), &alloc::format!("{rc}"));

    // Attributes.
    let _ = files::write_file("X:\\ATTR.TXT", b"attributes");
    let rc = files::set_info("X:\\ATTR.TXT", 0x01 | 0x02, 0, 0);
    let st = files::status("X:\\ATTR.TXT");
    check("set read-only+hidden", rc == 0 && st.as_ref().is_some_and(|s| s.attr & 3 == 3), &alloc::format!("{rc}"));
    check("read-only refuses writes", files::write_file("X:\\ATTR.TXT", b"x").is_err(), "");
    let (d, t) = files::packed(&files::now());
    let rc = files::set_info("X:\\ATTR.TXT", 0x20, 0x5a21, 0x6000);
    let st = files::status("X:\\ATTR.TXT");
    check("clear attributes, set date", rc == 0 && st.as_ref().is_some_and(|s| s.attr & 3 == 0 && s.fdate_write == 0x5a21), &alloc::format!("{rc} {d:x} {t:x}"));

    // Extended attributes.
    let ea = files::Ea { flags: 0, name: b".SUBJECT".to_vec(), value: b"\xfd\xff\x04\x00test".to_vec() };
    let rc = files::write_eas("X:\\ATTR.TXT", core::slice::from_ref(&ea));
    let back = files::read_eas("X:\\ATTR.TXT").unwrap_or_default();
    check("extended attributes", rc == 0 && back.iter().any(|e| e.name == ea.name && e.value == ea.value), &alloc::format!("{rc} {}", back.len()));
    let _ = unsafe { DosDelete(cstr("X:\\ATTR.TXT").as_ptr()) };

    // DosCopy both ways.
    let rc = unsafe { DosCopy(cstr("X:\\FROMRS2.BIN").as_ptr(), cstr("C:\\LANCOPY.BIN").as_ptr(), 1) };
    check("copy from share", rc == 0 && files::read_file("C:\\LANCOPY.BIN").is_ok_and(|d| d == big), &alloc::format!("{rc}"));
    let rc = unsafe { DosCopy(cstr("C:\\LANCOPY.BIN").as_ptr(), cstr(&alloc::format!("{unc}\\COPY2.BIN")).as_ptr(), 1) };
    check("copy to share by UNC", rc == 0 && files::read_file("X:\\COPY2.BIN").is_ok_and(|d| d == big), &alloc::format!("{rc}"));
    let _ = unsafe { DosDelete(cstr("X:\\COPY2.BIN").as_ptr()) };
    let _ = unsafe { DosDelete(cstr("C:\\LANCOPY.BIN").as_ptr()) };

    // Free space.
    let mut fsa = FsAllocate::default();
    let rc = unsafe { DosQueryFSInfo(24, 1, &mut fsa as *mut _ as *mut u8, core::mem::size_of::<FsAllocate>() as u32) };
    check("free space", rc == 0 && fsa.units > 0, &alloc::format!("{rc}"));

    // Open files keep a NET USE /D from going through.
    let h = utils::open_read("X:\\FROMRS2.BIN");
    check("use del with open file", rc_of(lanreq::use_del("X", false)) == lanreq::NERR_OPEN_FILES, "");
    if let Ok(h) = h {
        unsafe { DosClose(h) };
    }

    // Printing through LPT2.
    let rc = rc_of(lanreq::use_add("LPT2", &alloc::format!("\\\\{server}\\{pshare}"), None, None));
    check("use LPT2", rc == 0, &alloc::format!("{rc}"));
    let job = b"%!PS-Adobe-3.0\n%%Title: rs2 LANTEST\n/Helvetica findfont 24 scalefont setfont 72 720 moveto (rs2 LAN printing) show showpage\n%%EOF\n";
    let r = files::write_file("LPT2", job);
    check("print to LPT2", r.is_ok(), &alloc::format!("{r:?}"));
    check("use del LPT2", rc_of(lanreq::use_del("LPT2", false)) == 0, "");

    check("use del", rc_of(lanreq::use_del("X:", false)) == 0, "");
    check("drive gone", !files::exists("X:\\FROMRS2.BIN"), "");
    check("use del again", rc_of(lanreq::use_del("X:", false)) == lanreq::NERR_USE_NOT_FOUND, "");
    // A deviceless connection.
    check("use UNC", rc_of(lanreq::use_add("", &unc, None, None)) == 0, "");
    check("use del UNC", rc_of(lanreq::use_del(&unc, false)) == 0, "");

    let (p, f) = unsafe { (PASSES, FAILS) };
    utils::outln(&alloc::format!("LANTEST: {p} passed, {f} failed"));
    if f == 0 { 0 } else { 1 }
}
