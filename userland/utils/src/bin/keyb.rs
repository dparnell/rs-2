//! KEYB: show or change the keyboard layout. KEYB [layout [codepage]]
//!
//! The layout is switched with DosDevIOCtl on KBD$, category 4, rs2
//! function 0x5F (parameters: char id[8], USHORT code page); 0x7C
//! queries it. Layouts: US UK GR FR BE NL IT SP LA PO SG SF SV SU DK NO
//! IS CF TR PL, and the two-group (Latin and national) layouts RU RU443
//! UA BY BG MK SR GK GK459 HE, also by IBM's numbered names (RU441,
//! UA465, BY463, BG442, MK449, SR450, GK319, EL459, HE212). Right Ctrl
//! selects the national group, Left Ctrl the Latin one.
#![no_std]
#![no_main]
extern crate alloc;
use alloc::string::String;
use os2::*;
use utils::*;
os2::entry!(main);

const LAYOUTS: &[(&str, &str)] = &[
    ("US", "United States"),
    ("UK", "United Kingdom"),
    ("GR", "Germany"),
    ("FR", "France"),
    ("BE", "Belgium"),
    ("NL", "Netherlands"),
    ("IT", "Italy"),
    ("SP", "Spain"),
    ("LA", "Latin America"),
    ("PO", "Portugal"),
    ("SG", "Swiss German"),
    ("SF", "Swiss French"),
    ("SV", "Sweden"),
    ("SU", "Finland"),
    ("DK", "Denmark"),
    ("NO", "Norway"),
    ("IS", "Iceland"),
    ("CF", "Canadian French"),
    ("TR", "Turkey"),
    ("PL", "Poland"),
    ("RU", "Russia (441)"),
    ("RU443", "Russia (443)"),
    ("UA", "Ukraine (465)"),
    ("BY", "Belarus (463)"),
    ("BG", "Bulgaria (442)"),
    ("MK", "FYR Macedonia (449)"),
    ("SR", "Serbia and Montenegro (450)"),
    ("GK", "Greece (319)"),
    ("GK459", "Greece 101 (459)"),
    ("HE", "Israel (212)"),
];

/// IBM's numbered names of the layouts above.
const ALIASES: &[(&str, &str)] = &[
    ("RU441", "RU"),
    ("UA465", "UA"),
    ("BY463", "BY"),
    ("BG442", "BG"),
    ("MK449", "MK"),
    ("SR450", "SR"),
    ("GK319", "GK"),
    ("EL459", "GK459"),
    ("HE212", "HE"),
];

fn kbd_handle() -> (u32, bool) {
    let mut hf = 0;
    let mut action = 0;
    let rc = unsafe { DosOpen(b"KBD$\0".as_ptr(), &mut hf, &mut action, 0, 0, 1, 0x40, core::ptr::null_mut()) };
    if rc == 0 { (hf, true) } else { (0, false) }
}

fn main(s: &Startup) -> u32 {
    let a = args(s);
    let (hf, opened) = kbd_handle();
    let rc = if a.is_empty() {
        query(hf)
    } else if a[0] == "/?" || a[0].eq_ignore_ascii_case("/L") {
        outln("KEYB [layout [codepage]]   Layouts:");
        for (id, name) in LAYOUTS {
            outln(&alloc::format!("  {id:<6} {name}"));
        }
        outln("On RU RU443 UA BY BG MK SR GK GK459 HE, Right Ctrl selects the national");
        outln("characters and Left Ctrl the Latin ones.");
        0
    } else {
        set(hf, &a[0], a.get(1).map(String::as_str))
    };
    if opened {
        unsafe { DosClose(hf) };
    }
    rc
}

fn query(hf: u32) -> u32 {
    let mut data = [0u8; 12];
    let (mut pl, mut dl) = (0, 12);
    let rc = unsafe { DosDevIOCtl(hf, 4, 0x7c, core::ptr::null_mut(), 0, &mut pl, data.as_mut_ptr(), 12, &mut dl) };
    if rc != 0 {
        error(rc);
        return rc;
    }
    let id: String = data[..8].iter().take_while(|&&b| b != 0).map(|&b| b as char).collect();
    let cp = u16::from_le_bytes([data[8], data[9]]);
    let name = LAYOUTS.iter().find(|l| l.0 == id).map_or("", |l| l.1);
    let group = if data[10] != 0 { ", national characters" } else { "" };
    outln(&alloc::format!("Current keyboard layout: {id} ({name}), code page {cp}{group}"));
    0
}

fn set(hf: u32, id: &str, cp: Option<&str>) -> u32 {
    let id = id.to_ascii_uppercase();
    let id = ALIASES.iter().find(|a| a.0 == id).map_or(id.as_str(), |a| a.1);
    if id.len() > 8 || !LAYOUTS.iter().any(|l| l.0 == id) {
        eprint(&alloc::format!("KEYB: unknown keyboard layout {id}; KEYB /L lists them.\r\n"));
        return 87;
    }
    let cp: u16 = match cp.map(|c| c.parse()) {
        None => 0,
        Some(Ok(v)) => v,
        Some(Err(_)) => {
            eprint("KEYB: the code page must be a number.\r\n");
            return 87;
        }
    };
    let mut params = [0u8; 10];
    params[..id.len()].copy_from_slice(id.as_bytes());
    params[8..].copy_from_slice(&cp.to_le_bytes());
    let (mut pl, mut dl) = (10, 0);
    let rc = unsafe { DosDevIOCtl(hf, 4, 0x5f, params.as_mut_ptr(), 10, &mut pl, core::ptr::null_mut(), 0, &mut dl) };
    if rc != 0 {
        error(rc);
        return rc;
    }
    query(hf)
}
