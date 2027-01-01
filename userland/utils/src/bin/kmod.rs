//! KMOD: list, load and unload loadable kernel modules (`.KMD`,
//! docs/MODULES.md).
//!
//! ```text
//! KMOD                         the loaded modules
//! KMOD LOAD path [arguments]   load a module (arguments go to its init)
//! KMOD LOAD /P path [args]     load it into a process of its own
//!                              (docs/DRIVER-PROCESSES.md)
//! KMOD UNLOAD file             unload one ("KMOD UNLOAD PCNET.KMD")
//! KMOD LOG [lines]             the kernel's log (the last lines of it)
//! KMOD SET                     where each runs, and from the next start on
//! KMOD SET file PROCESS|KERNEL where it is to run from the next start on
//! ```
#![no_std]
#![no_main]
extern crate alloc;
use alloc::string::String;
use alloc::vec::Vec;
use utils::*;
os2::entry!(main);

unsafe extern "C" {
    #[link_name = "RS2API.800"]
    fn Rs2ModList(buf: *mut u8, cb: u32, needed: *mut u32) -> u32;
    #[link_name = "RS2API.801"]
    fn Rs2ModLoad(path: *const u8, args: *const u8, msg: *mut u8, cb: u32) -> u32;
    #[link_name = "RS2API.802"]
    fn Rs2ModUnload(file: *const u8, msg: *mut u8, cb: u32) -> u32;
    #[link_name = "RS2API.803"]
    fn Rs2ModLoadProcess(path: *const u8, args: *const u8, msg: *mut u8, cb: u32) -> u32;
    #[link_name = "RS2API.804"]
    fn Rs2ModQueryChoices(buf: *mut u8, cb: u32, needed: *mut u32) -> u32;
    #[link_name = "RS2API.805"]
    fn Rs2ModSetChoice(file: *const u8, process: u32, msg: *mut u8, cb: u32) -> u32;
    #[link_name = "RS2API.806"]
    fn Rs2QueryKernelLog(buf: *mut u8, cb: u32) -> u32;
}

fn sz(s: &str) -> Vec<u8> {
    let mut v: Vec<u8> = s.bytes().collect();
    v.push(0);
    v
}

fn text(b: &[u8]) -> String {
    b.iter().take_while(|&&c| c != 0).map(|&c| c as char).collect()
}

type Query = unsafe extern "C" fn(*mut u8, u32, *mut u32) -> u32;

fn query(f: Query) -> Result<String, u32> {
    let mut need = 0u32;
    let mut buf = alloc::vec![0u8; 4096];
    let mut rc = unsafe { f(buf.as_mut_ptr(), buf.len() as u32, &mut need) };
    if rc == 111 {
        buf = alloc::vec![0u8; need as usize];
        rc = unsafe { f(buf.as_mut_ptr(), buf.len() as u32, &mut need) };
    }
    if rc != 0 {
        error(rc);
        return Err(rc);
    }
    Ok(text(&buf))
}

/// KMOD SET without a file.
fn choices() -> u32 {
    let t = match query(Rs2ModQueryChoices) {
        Ok(t) => t,
        Err(rc) => return rc,
    };
    outln("File          Runs in      Next start   Name");
    for line in t.lines() {
        let f: Vec<&str> = line.split('\t').collect();
        match f[..] {
            ["*", why] if !why.is_empty() => outln(why),
            [file, name, now, next, fit, ..] => outln(&alloc::format!("{file:<12}  {now:<11}  {:<11}  {name}", if fit == "kernel" { "kernel only" } else { next })),
            _ => {}
        }
    }
    0
}

fn list() -> u32 {
    let t = match query(Rs2ModList) {
        Ok(t) => t,
        Err(rc) => return rc,
    };
    if t.is_empty() {
        outln("No loadable kernel modules are loaded.");
        return 0;
    }
    outln("File          Size  Base                Name");
    for line in t.lines() {
        let f: Vec<&str> = line.split('\t').collect();
        if f.len() < 5 {
            continue;
        }
        let flags = if f[4].is_empty() { String::new() } else { alloc::format!(" ({})", f[4]) };
        outln(&alloc::format!("{:<12} {:>4}K  {:<18}  {}{}", f[0], f[3], f[2], f[1], flags));
    }
    0
}

/// KMOD LOG: the end of the kernel's log, or all it still has.
fn log(lines: Option<usize>) -> u32 {
    let mut buf = alloc::vec![0u8; 256 * 1024];
    let n = unsafe { Rs2QueryKernelLog(buf.as_mut_ptr(), buf.len() as u32) } as usize;
    let b = &buf[..n.min(buf.len())];
    let mut from = 0;
    if let Some(lines) = lines {
        let ends = b.iter().enumerate().rev().filter(|(i, c)| **c == b'\n' && i + 1 < b.len());
        from = ends.map(|(i, _)| i + 1).nth(lines.saturating_sub(1)).unwrap_or(0);
    }
    for l in b[from..].split(|&c| c == b'\n').filter(|l| !l.is_empty()) {
        outln(&l.iter().filter(|&&c| c >= b' ').map(|&c| c as char).collect::<String>());
    }
    0
}

fn main(s: &os2::Startup) -> u32 {
    let mut a = args(s);
    let process = a.len() >= 3 && a[0].eq_ignore_ascii_case("LOAD") && a[1].eq_ignore_ascii_case("/P");
    if process {
        a.remove(1);
    }
    let mut msg = [0u8; 256];
    match a.first().map(|x| x.to_ascii_uppercase()).as_deref() {
        None => list(),
        Some("LOAD") if a.len() >= 2 => {
            let rest = a[2..].join(" ");
            let load = if process { Rs2ModLoadProcess } else { Rs2ModLoad };
            let rc = unsafe { load(sz(&a[1]).as_ptr(), sz(&rest).as_ptr(), msg.as_mut_ptr(), msg.len() as u32) };
            if rc == 0 {
                outln(&alloc::format!("Loaded {}.", text(&msg)));
            } else {
                eprint(&alloc::format!("KMOD: {}\r\n", text(&msg)));
            }
            rc
        }
        Some("UNLOAD") if a.len() == 2 => {
            let rc = unsafe { Rs2ModUnload(sz(&a[1]).as_ptr(), msg.as_mut_ptr(), msg.len() as u32) };
            if rc == 0 {
                outln(&alloc::format!("{} unloaded.", a[1].to_ascii_uppercase()));
            } else {
                eprint(&alloc::format!("KMOD: {}\r\n", text(&msg)));
            }
            rc
        }
        Some("LOG") if a.len() == 1 => log(None),
        Some("LOG") if a.len() == 2 && a[1].parse::<usize>().is_ok() => log(a[1].parse().ok()),
        Some("SET") if a.len() == 1 => choices(),
        Some("SET") if a.len() == 3 && matches!(a[2].to_ascii_uppercase().as_str(), "PROCESS" | "KERNEL") => {
            let process = a[2].eq_ignore_ascii_case("PROCESS");
            let rc = unsafe { Rs2ModSetChoice(sz(&a[1]).as_ptr(), process as u32, msg.as_mut_ptr(), msg.len() as u32) };
            if rc == 0 {
                outln(&alloc::format!("{} runs in {} from the next start on.", a[1].to_ascii_uppercase(), if process { "a process of its own" } else { "the kernel" }));
            } else {
                eprint(&alloc::format!("KMOD: {}\r\n", text(&msg)));
            }
            rc
        }
        _ => {
            eprint("Usage: KMOD [LOAD [/P] path [arguments] | UNLOAD file |\r\n             LOG [lines] | SET [file PROCESS | KERNEL]]\r\n");
            1
        }
    }
}
