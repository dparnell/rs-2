//! SETBOOT: show and change how the system starts, and restart it.
//! SETBOOT [/Q] [/T:x | /T:NO] [/M:m] [/X:x] [/n:name] [/B] [/IBD:d] [/IBA:name]
//!
//! With Boot Manager installed (a type 0x0A partition on disk 1 or 2 whose
//! boot sector says "APJ&WN": rs2's own or IBM's, see crates/lvm
//! bootmgr.rs) SETBOOT works on its data sector as IBM's does: /T is the
//! menu timeout (ticks of 1/18 s on disk), /M normal or advanced menu, /n
//! (0..4) the names of the systems it may start by itself, /X which of
//! them is the default, /IBA:name and /IBD:d one-time choices for the next
//! start, after which the computer restarts. Systems 0..3 are slots 0..3
//! of the data sector and system 4 is slot 5 (slot 4 holds /IBA's name),
//! as IBM's SETBOOT shows them.
//!
//! Without Boot Manager rs2 starts from its own UEFI loader. Its settings
//! are the words of `\RS2\CMDLINE` on the EFI system partition (the drive
//! holding `\RS2\KERNEL`): `bootwait=MS` is how long the loader waits for
//! T (a text-mode start), which SETBOOT shows and sets as the timeout (/T:x
//! seconds; /T:NO for no wait). /B and /IBD:d (d being the system's drive)
//! restart the computer. The other Boot Manager settings are answered as
//! IBM's SETBOOT does without Boot Manager.
#![no_std]
#![no_main]
extern crate alloc;
use alloc::string::String;
use alloc::vec::Vec;
use os2::*;
use utils::files::*;
use utils::msgs::{err, say};
use utils::phys::{self, PhysDisk};
use utils::*;
use lvm::bootmgr::{self, BmData};
use lvm::Layout;
os2::entry!(main);

/// Boot Manager: its disk, layout, partition index and data sector.
fn boot_manager() -> Option<(PhysDisk, Layout, usize, BmData)> {
    (1..=phys::count().min(2)).find_map(|n| {
        let d = PhysDisk::open(n).ok()?;
        let l = Layout::read(&d).ok()?;
        let i = l.boot_manager()?;
        let data = bootmgr::read_data(&d, &l.parts[i]).ok()?;
        Some((d, l, i, data))
    })
}

/// System number /n (0..4) to data-sector slot.
fn slot(n: usize) -> usize {
    if n == 4 { 5 } else { n }
}

/// The drive (letter) whose root holds \RS2\KERNEL and \RS2\CMDLINE.
fn loader_drive() -> Option<char> {
    let (mut cur, mut map) = (0u32, 0u32);
    unsafe { DosQueryCurrentDisk(&mut cur, &mut map) };
    (2..26u8).filter(|d| map & (1 << d) != 0).map(|d| (b'A' + d) as char).find(|l| exists(&alloc::format!("{l}:\\RS2\\KERNEL")))
}

fn restart() -> u32 {
    let c = os2::path::cstr("DOS$");
    let (mut h, mut act) = (0, 0);
    let rc = unsafe { DosOpen(c.as_ptr(), &mut h, &mut act, 0, 0, OPEN_ACTION_OPEN_IF_EXISTS, OPEN_ACCESS_READWRITE | OPEN_SHARE_DENYNONE, core::ptr::null_mut()) };
    if rc == 0 {
        let (mut pl, mut dl) = (0, 0);
        unsafe { DosDevIOCtl(h, 0xd5, 0xab, core::ptr::null_mut(), 0, &mut pl, core::ptr::null_mut(), 0, &mut dl) };
    }
    err(1731, &[], "The system could not be restarted.\r\n");
    1731
}

fn usage() {
    say(
        867,
        &[],
        "SETBOOT sets up how the system starts.\r\nSyntax:\r\n  SETBOOT [/Q]\r\n  SETBOOT [/T:x or /T:NO][/M:m][/X:x][/n:name][/B][/IBD:d][/IBA:name]\r\nwhere:\r\n  Q        Shows the current start-up settings.\r\n  T:x      Waits x seconds (at most 999) at the Boot Manager menu, or\r\n           without Boot Manager for a text-mode choice.\r\n  T:NO     No timeout: the Boot Manager menu waits for a choice;\r\n           without Boot Manager there is no wait.\r\n  M:m      Boot Manager menu: N (normal) or A (advanced).\r\n  X:x      Starts system x (0 to 3) when the time is up.\r\n  n:name   Names system n (0 to 4); with no name the system is cleared.\r\n  B        Shuts down and restarts the system.\r\n  IBD:d    Shuts down and restarts the system from drive d.\r\n  IBA:name Shuts down and restarts the system from the volume or\r\n           partition called name.\r\n",
    );
}

fn main(s: &os2::Startup) -> u32 {
    let a = args(s);
    if a.is_empty() {
        usage();
        return 0;
    }
    let mut query = false;
    let mut timeout: Option<Option<u32>> = None;
    let mut reboot = false;
    let mut mode: Option<bool> = None;
    let mut index: Option<usize> = None;
    let mut names: Vec<(usize, String)> = Vec::new();
    let mut ibd: Option<u8> = None;
    let mut iba: Option<String> = None;
    for arg in &a {
        let u = arg.to_ascii_uppercase();
        let Some(p) = u.strip_prefix('/').or_else(|| u.strip_prefix('-')) else {
            say(872, &[arg], "%1 is not a correct parameter.\r\n");
            usage();
            return 1;
        };
        let (key, val) = match p.split_once(':') {
            Some((k, v)) => (k, Some(v)),
            None => (p, None),
        };
        // /n:name keeps its case and may be empty (clearing system n).
        if let (Ok(n @ 0..=4), Some(_)) = (key.parse::<usize>(), val) {
            let v = arg.split_once(':').map_or("", |x| x.1);
            if v.chars().count() > 20 {
                say(873, &[v, &alloc::format!("/{key}")], "%1 is not a correct value for %2.\r\n");
                return 1;
            }
            names.push((n, String::from(v.trim_end())));
            continue;
        }
        match (key, val) {
            ("Q", None) => query = true,
            ("B", None) => reboot = true,
            ("Q" | "B", Some(_)) => {
                say(870, &[&alloc::format!("/{key}")], "/%1 does not take a value.\r\n");
                return 1;
            }
            ("T" | "M" | "X" | "N" | "IBD" | "IBA", None) => {
                say(871, &[&alloc::format!("/{key}")], "%1 needs a value.\r\n");
                return 1;
            }
            ("T", Some("NO")) => timeout = Some(None),
            ("T", Some(v)) => match v.parse::<u32>() {
                Ok(n) if n <= 999 => timeout = Some(Some(n)),
                _ => {
                    say(873, &[v, "/T"], "%1 is not a correct value for %2.\r\n");
                    return 1;
                }
            },
            ("IBD", Some(d)) => {
                let want = d.trim_end_matches(':').as_bytes();
                if want.len() != 1 || !(b'C'..=b'Z').contains(&want[0]) {
                    say(873, &[d, "/IBD"], "%1 is not a correct value for %2.\r\n");
                    return 1;
                }
                ibd = Some(want[0]);
                reboot = true;
            }
            ("M", Some("N" | "A")) => mode = Some(val == Some("A")),
            ("X", Some(v)) => match v.parse::<usize>() {
                Ok(n @ 0..=3) => index = Some(n),
                _ => {
                    say(873, &[v, "/X"], "%1 is not a correct value for %2.\r\n");
                    return 1;
                }
            },
            ("IBA", Some(_)) => {
                let v = arg.split_once(':').map_or("", |x| x.1).trim_end();
                if v.is_empty() || v.chars().count() > 20 {
                    say(873, &[v, "/IBA"], "%1 is not a correct value for %2.\r\n");
                    return 1;
                }
                iba = Some(String::from(v));
                reboot = true;
            }
            _ => {
                say(872, &[arg], "%1 is not a correct parameter.\r\n");
                usage();
                return 1;
            }
        }
    }
    if let Some((d, l, i, mut data)) = boot_manager() {
        return with_boot_manager(&d, &l, i, &mut data, query, timeout, mode, index, &names, ibd, iba.as_deref(), reboot);
    }
    if mode.is_some() || index.is_some() || !names.is_empty() || iba.is_some() {
        say(874, &[], "Boot Manager is not installed.\r\n");
        return 1;
    }
    if let Some(want) = ibd {
        // Only the drive rs2 runs from can be started.
        if want as char != boot_drive() {
            say(869, &[], "The system is not set up for starting from that drive.\r\n");
            return 1;
        }
    }
    let Some(l) = loader_drive() else {
        say(874, &[], "Boot Manager is not installed.\r\n");
        return 1;
    };
    let path = alloc::format!("{l}:\\RS2\\CMDLINE");
    let text: String = read_file(&path).map(|d| d.iter().map(|&b| b as char).collect()).unwrap_or_default();
    let mut words: Vec<String> = text.split_whitespace().map(String::from).collect();
    if let Some(t) = timeout {
        words.retain(|w| !w.starts_with("bootwait="));
        words.push(alloc::format!("bootwait={}", t.map_or(0, |s| s * 1000)));
        let line = words.join(" ") + "\r\n";
        let bytes: Vec<u8> = line.chars().map(|c| c as u32 as u8).collect();
        if let Err(rc) = write_file(&path, &bytes) {
            say(868, &[], "The start-up settings could not be written.\r\n");
            return rc;
        }
    }
    if query {
        let ms = words.iter().find_map(|w| w.strip_prefix("bootwait=")).and_then(|v| v.parse::<u32>().ok()).unwrap_or(1000);
        if ms == 0 {
            say(860, &[], "Timeout         No\r\n");
        } else {
            say(861, &[&alloc::format!("{}", ms.div_ceil(1000))], "Timeout         %1\r\n");
        }
        say(864, &[], "Mode            Normal\r\n");
        let sys = alloc::format!("rs2 ({}:)", boot_drive());
        say(865, &["0", &sys], "System %1       %2\r\n");
    }
    if reboot {
        return restart();
    }
    0
}

/// The drive the system runs from (QSV_BOOT_DRIVE).
fn boot_drive() -> char {
    let mut d = 3u32;
    unsafe { DosQuerySysInfo(5, 5, &mut d, 4) };
    (b'A' + d as u8 - 1) as char
}

/// SETBOOT against Boot Manager's data sector.
#[allow(clippy::too_many_arguments)]
fn with_boot_manager(
    d: &PhysDisk,
    l: &Layout,
    i: usize,
    data: &mut BmData,
    query: bool,
    timeout: Option<Option<u32>>,
    mode: Option<bool>,
    index: Option<usize>,
    names: &[(usize, String)],
    ibd: Option<u8>,
    iba: Option<&str>,
    reboot: bool,
) -> u32 {
    let before = data.0;
    if let Some(t) = timeout {
        data.set_timeout(t.map(|s| s as u16));
    }
    if let Some(m) = mode {
        data.set_advanced(m);
    }
    for (n, name) in names {
        data.set_name(slot(*n), (!name.is_empty()).then_some(name.as_str()));
    }
    if let Some(x) = index {
        // Each system up to the one chosen must have a name.
        if let Some(n) = (0..=x).find(|&n| data.name(slot(n)).is_none()) {
            say(875, &[&alloc::format!("{n}")], "System %1 is not yet specified.\r\n");
            return 1;
        }
        data.set_index(x);
    }
    if let Some(letter) = ibd {
        data.set_ibd(letter);
    }
    if let Some(name) = iba {
        data.set_name(bootmgr::IBA_SLOT, Some(name));
    }
    if data.0 != before {
        if bootmgr::write_data(d, &l.parts[i], data).is_err() {
            say(868, &[], "The Boot Manager settings could not be read or written.\r\n");
            return 1;
        }
    }
    if query {
        match data.timeout() {
            None => say(860, &[], "Timeout         No\r\n"),
            Some(s) => say(861, &[&alloc::format!("{s}")], "Timeout         %1\r\n"),
        }
        say(862, &[&alloc::format!("{}", data.index())], "System index    %1\r\n");
        if data.advanced() {
            say(863, &[], "Mode            Advanced\r\n");
        } else {
            say(864, &[], "Mode            Normal\r\n");
        }
        for n in 0..5 {
            let k = alloc::format!("{n}");
            match data.name(slot(n)) {
                Some(name) => say(865, &[&k, &name], "System %1       %2\r\n"),
                None => say(866, &[&k], "System %1       None\r\n"),
            }
        }
    }
    if reboot {
        return restart();
    }
    0
}
