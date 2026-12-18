//! rs2's Boot Manager: the loader started from a Boot Manager partition's
//! boot sector (see `crates/lvm` bootmgr.rs for the layout IBM's LVM and
//! SETBOOT share with it).
//!
//! It lists the partitions of the BIOS hard disks whose OS/2 LVM drive
//! letter table entry puts them on the menu, by volume name (else
//! partition name), starts the default (the data sector's system index
//! slot) when the timeout runs out, and honours SETBOOT's one-time
//! choices (/IBD:d, a drive letter; /IBA:name, slot 4), which it clears.
//! A FAT partition holding `\RS2\KERNEL` is rs2: the loader goes on and
//! starts it from there. Anything else gets its boot sector started as
//! the MBR code would: at 0x7C00 with DL = its drive and DS:SI = a
//! partition table entry (for a logical partition, one made up), the BPB's
//! hidden sectors set to where the partition really starts.

use alloc::string::String;
use alloc::vec::Vec;
use core::fmt::Write;
use core::ptr;

use lvm::bootmgr::{self, BmData};
use lvm::{Kind, Layout, Partition, Scheme};

use crate::{int, Disk, Part, Regs, ZERO};

/// A BIOS disk as `lvm` reads it.
struct LDisk<'a>(&'a Disk, u64);

impl lvm::Disk for LDisk<'_> {
    fn sectors(&self) -> u64 {
        self.1
    }
    fn read(&self, lba: u64, buf: &mut [u8]) -> Result<(), u32> {
        if self.0.try_read(lba, buf) { Ok(()) } else { Err(1) }
    }
    fn write(&self, lba: u64, buf: &[u8]) -> Result<(), u32> {
        if self.0.write(lba, buf) { Ok(()) } else { Err(1) }
    }
}

struct Entry {
    drive: u8,
    part: Partition,
    name: String,
    /// MBR disk signature.
    sig: u32,
    disk_no: usize,
}

fn serial_line(s: &str) {
    for b in s.bytes() {
        if b == b'\n' {
            crate::serial(b'\r');
        }
        crate::serial(b);
    }
}

macro_rules! log {
    ($($arg:tt)*) => {{
        let mut s = String::new();
        let _ = writeln!(s, $($arg)*);
        serial_line(&s);
    }};
}

// ---- The text screen ----

const SCREEN: *mut u16 = 0xb8000 as *mut u16;
const NORMAL: u8 = 0x17;
const BAR: u8 = 0x70;
const TITLE: u8 = 0x1f;

fn put(row: usize, col: usize, s: &str, attr: u8) {
    for (i, c) in s.chars().enumerate() {
        if col + i >= 80 {
            break;
        }
        let b = match c {
            '\u{2191}' => 0x18,
            '\u{2193}' => 0x19,
            c if (c as u32) < 0x100 => c as u8,
            _ => b'?',
        };
        unsafe { SCREEN.add(row * 80 + col + i).write_volatile((attr as u16) << 8 | b as u16) };
    }
}

fn fill(row: usize, attr: u8) {
    for c in 0..80 {
        unsafe { SCREEN.add(row * 80 + c).write_volatile((attr as u16) << 8 | b' ' as u16) };
    }
}

fn centre(row: usize, s: &str, attr: u8) {
    put(row, 40usize.saturating_sub(s.chars().count() / 2), s, attr);
}

/// Text mode 3 again (clears the screen, shows the cursor).
fn text_mode() {
    int(0x10, Regs { eax: 0x0003, ..Default::default() });
}

fn hide_cursor() {
    int(0x10, Regs { eax: 0x0100, ecx: 0x2000, ..Default::default() });
}

fn ticks() -> u32 {
    unsafe { (0x46c as *const u32).read_volatile() }
}

fn key() -> Option<(u8, u8)> {
    let r = int(0x16, Regs { eax: 0x0100, ..Default::default() });
    if r.flags & ZERO != 0 {
        return None;
    }
    let k = int(0x16, Regs::default());
    Some(((k.eax & 0xff) as u8, ((k.eax >> 8) & 0xff) as u8))
}

fn type_text(p: &Partition) -> &'static str {
    p.type_name()
}

fn draw(entries: &[Entry], sel: usize, advanced: bool, status: &str) {
    for r in 0..25 {
        fill(r, NORMAL);
    }
    fill(0, TITLE);
    centre(0, "rs2 Boot Manager", TITLE);
    centre(2, "Select the system to start, then press Enter.", NORMAL);
    let top = 4;
    if advanced {
        put(top, 6, "Name                  Disk  Type            Size MB  Drive", NORMAL);
    }
    for (i, e) in entries.iter().enumerate().take(16) {
        let row = top + 1 + i + if advanced { 1 } else { 0 };
        let text = if advanced {
            let letter = e.part.volume().map_or(0, |v| v.letter);
            let l = if letter.is_ascii_alphabetic() { alloc::format!("{}:", letter as char) } else { String::from("--") };
            alloc::format!(" {:<20}  {:>4}  {:<14} {:>8}  {:<5}", e.name, e.disk_no, type_text(&e.part), e.part.count / 2048, l)
        } else {
            alloc::format!(" {:<20} ", e.name)
        };
        let col = if advanced { 5 } else { 29 };
        let w = if advanced { 70 } else { 22 };
        let mut t = text;
        while t.chars().count() < w {
            t.push(' ');
        }
        put(row, col, &t, if i == sel { BAR } else { NORMAL });
    }
    fill(23, NORMAL);
    centre(23, status, NORMAL);
    fill(24, BAR);
    put(24, 1, "\u{2191} \u{2193} choose   Enter start   1-9 start that one", BAR);
}

fn status_text(entries: &[Entry], default: Option<usize>, left: Option<u32>) -> String {
    match (default, left) {
        (Some(d), Some(s)) => alloc::format!("Starting {} in {} seconds; press a key to stop.", entries[d].name, s),
        _ => String::new(),
    }
}

/// The menu (or a one-time choice): what to start. Returns an rs2
/// partition for the loader; anything else it starts itself.
pub fn run(bm_drive: u8, bm_lba: u64) -> (u8, Part) {
    log!("rs2 Boot Manager (partition at sector {bm_lba} of drive {bm_drive:#x})");
    let ndisks = unsafe { (0x475 as *const u8).read_volatile() }.clamp(1, 8);
    let mut entries: Vec<Entry> = Vec::new();
    for k in 0..ndisks {
        let drive = 0x80 + k;
        let disk = Disk { drive, ss: 512 };
        let Some(sectors) = disk.sectors() else { continue };
        let ld = LDisk(&disk, sectors);
        let Ok(l) = Layout::read(&ld) else { continue };
        if l.scheme != Scheme::Mbr {
            continue;
        }
        for i in l.menu() {
            let p = l.parts[i].clone();
            let name = bootmgr::menu_name(&p);
            log!("  {}: disk {} sector {} type {:#04x}", name, k + 1, p.start, p.mbr_type);
            entries.push(Entry { drive, name, part: p, sig: l.signature, disk_no: k as usize + 1 });
        }
    }
    let bm = Disk { drive: bm_drive, ss: 512 };
    let mut sec = [0u8; 512];
    let mut data = if bm.try_read(bm_lba + 1, &mut sec) { BmData::parse(&sec) } else { BmData::new() };
    let find = |n: &str| entries.iter().position(|e| bootmgr::name_matches(n, &e.name));

    // SETBOOT's one-time choices.
    let mut once = None;
    if data.ibd() != 0 {
        let l = data.ibd();
        log!("  once: drive {}:", l as char);
        once = entries.iter().position(|e| e.part.volume().is_some_and(|v| v.letter.eq_ignore_ascii_case(&l)));
        data.set_ibd(0);
    } else if let Some(n) = data.name(bootmgr::IBA_SLOT) {
        log!("  once: {n}");
        once = find(&n);
        data.set_name(bootmgr::IBA_SLOT, None);
    }
    if data.0 != sec && !bm.write(bm_lba + 1, &data.0) {
        log!("  the data sector could not be written");
    }
    if let Some(i) = once {
        if let Some(r) = start(&entries[i]) {
            return r;
        }
    }
    if entries.is_empty() {
        text_mode();
        let m = "rs2 Boot Manager: no system is on the menu (LVM's \"bootable\" volumes and partitions).";
        log!("{m}");
        put(0, 0, m, 0x07);
        loop {
            unsafe { core::arch::asm!("cli; hlt") };
        }
    }

    let default = data.default_name().and_then(|n| find(&n));
    let mut sel = default.unwrap_or(0);
    let mut left = default.and(data.timeout());
    log!("  default {:?}, timeout {:?}, {} mode", default.map(|d| entries[d].name.as_str()), left, if data.advanced() { "advanced" } else { "normal" });
    unsafe { crate::VGA_ON = false };
    hide_cursor();
    let mut msg = String::new();
    loop {
        let st = if msg.is_empty() { status_text(&entries, default, left.map(u32::from)) } else { msg.clone() };
        draw(&entries, sel, data.advanced(), &st);
        // Wait a second (or for a key).
        let t0 = ticks();
        let mut k = None;
        while left != Some(0) && k.is_none() && ticks().wrapping_sub(t0) < 18 {
            k = key();
        }
        let pick = match k {
            None => {
                match left {
                    Some(0) => default,
                    Some(s) => {
                        left = Some(s - 1);
                        None
                    }
                    None => None,
                }
            }
            Some((ch, scan)) => {
                left = None;
                msg.clear();
                match (ch, scan) {
                    (0x0d, _) => Some(sel),
                    (_, 0x48) => {
                        sel = sel.checked_sub(1).unwrap_or(entries.len() - 1);
                        None
                    }
                    (_, 0x50) => {
                        sel = (sel + 1) % entries.len();
                        None
                    }
                    (_, 0x47) => {
                        sel = 0;
                        None
                    }
                    (_, 0x4f) => {
                        sel = entries.len() - 1;
                        None
                    }
                    (b'1'..=b'9', _) if ((ch - b'1') as usize) < entries.len() => Some((ch - b'1') as usize),
                    _ => None,
                }
            }
        };
        if let Some(i) = pick {
            log!("  start {}", entries[i].name);
            if let Some(r) = start(&entries[i]) {
                text_mode();
                unsafe {
                    crate::VGA_ON = true;
                    crate::ROW = 0;
                    crate::COL = 0;
                }
                return r;
            }
            msg = alloc::format!("{} cannot be started: it has no boot record.", entries[i].name);
            left = None;
        }
    }
}

fn is_fat(t: u8) -> bool {
    matches!(t, 0x01 | 0x04 | 0x06 | 0x0b | 0x0c | 0x0e)
}

/// rs2 (returned for the loader) or another system (started here; back
/// only if its boot sector is missing).
fn start(e: &Entry) -> Option<(u8, Part)> {
    let disk = Disk { drive: e.drive, ss: 512 };
    let p = &e.part;
    if is_fat(p.mbr_type) && crate::fat::Fat::open(&disk, p.start * 512).is_some_and(|f| f.find("RS2\\KERNEL").is_some()) {
        let mut sig = [0u8; 16];
        sig[..4].copy_from_slice(&e.sig.to_le_bytes());
        log!("  rs2 on disk {} sector {}", e.disk_no, p.start);
        return Some((e.drive, Part { start: p.start, count: p.count, index: 0, sig, sig_type: 1 }));
    }
    let mut vbr = [0u8; 512];
    if !disk.try_read(p.start, &mut vbr) || vbr[510..512] != [0x55, 0xaa] {
        return None;
    }
    // A BPB (a jump, 512 bytes a sector): where the partition really is.
    if matches!(vbr[0], 0xeb | 0xe9) && vbr[11..13] == [0, 2] {
        vbr[0x1c..0x20].copy_from_slice(&(p.start as u32).to_le_bytes());
    }
    let mut ent = [0u8; 16];
    ent[0] = 0x80;
    ent[1..4].copy_from_slice(&bootmgr::chs(p.start));
    ent[4] = p.mbr_type;
    ent[5..8].copy_from_slice(&bootmgr::chs(p.start + p.count - 1));
    ent[8..12].copy_from_slice(&(p.start as u32).to_le_bytes());
    ent[12..16].copy_from_slice(&(p.count as u32).to_le_bytes());
    log!("  chain to drive {:#x} sector {} ({})", e.drive, p.start, if p.kind == Kind::Logical { "logical" } else { "primary" });
    text_mode();
    unsafe {
        ptr::copy_nonoverlapping(ent.as_ptr(), 0x7be as *mut u8, 16);
        ptr::copy_nonoverlapping(vbr.as_ptr(), 0x7c00 as *mut u8, 512);
        crate::chain_boot(e.drive as u32)
    }
}
