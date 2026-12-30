//! API names and conventions (from the generated table).

use super::names64_gen::ENTRIES64;
use super::names_gen::{ALIASES, DOS_ALIASES, ENTRIES};

fn find(module: u8, ordinal: u16) -> Option<&'static (u8, u16, bool, &'static str)> {
    ENTRIES.binary_search_by(|e| (e.0, e.1).cmp(&(module, ordinal))).ok().map(|i| &ENTRIES[i])
}

/// Map DOSCALLS ordinals that alias another module's API (implemented in
/// DOSCALL1 under extra ordinals) to that API.
pub fn canonical(module: u8, ordinal: u16) -> (u8, u16) {
    if module == 0 {
        if let Ok(i) = DOS_ALIASES.binary_search_by(|a| a.0.cmp(&ordinal)) {
            return (DOS_ALIASES[i].1, DOS_ALIASES[i].2);
        }
    }
    (module, ordinal)
}

/// Whether the entry uses the 16-bit far `_Pascal` convention. Unknown
/// ordinals follow the module's general convention.
pub fn is16(module: u8, ordinal: u16) -> bool {
    let (module, ordinal) = canonical(module, ordinal);
    // DOSCALLS.567 (Dos16OpenL) is a forwarder in DOSCALL1, absent from
    // the generated table.
    if module == 0 && (ordinal == 567 || KERNEL16.iter().any(|k| k.0 == ordinal)) {
        return true;
    }
    match find(module, ordinal) {
        Some(e) => e.2,
        // RS2API (8) is 32-bit.
        None => (module != 0 && module != 8) || (module == 0 && ordinal < 200),
    }
}

pub fn display(module: u8, ordinal: u16) -> &'static str {
    if module == 9 {
        return MONCALLS.iter().find(|m| m.1 == ordinal).map_or("?", |m| m.0);
    }
    if module == 0 {
        if let Some(k) = KERNEL16.iter().find(|k| k.0 == ordinal) {
            return k.1;
        }
    }
    find(module, ordinal).map_or("?", |e| e.3)
}

/// 16-bit DOSCALLS entries that IBM's kernel exports itself (call gates in
/// its DOSCALLS entry table) and that are neither in DOSCALL1 nor in the
/// Toolkit import libraries. Undocumented; found by reading the table.
/// 399-412 are OS/2 1.x's named pipe calls, which programs import from
/// NAMPIPES (a forwarder module, as on Warp).
const KERNEL16: [(u16, &str); 15] = [
    (399, "DOSMAKENMPIPE"),
    (400, "DOSQNMPIPEINFO"),
    (401, "DOSCONNECTNMPIPE"),
    (402, "DOSDISCONNECTNMPIPE"),
    (403, "DOSQNMPHANDSTATE"),
    (404, "DOSSETNMPHANDSTATE"),
    (405, "DOSPEEKNMPIPE"),
    (406, "DOSWAITNMPIPE"),
    (407, "DOSTRANSACTNMPIPE"),
    (408, "DOSCALLNMPIPE"),
    (409, "DOSRAWREADNMPIPE"),
    (410, "DOSRAWWRITENMPIPE"),
    (411, "DOSSETNMPIPESEM"),
    (412, "DOSQNMPIPESEMSTATE"),
    (443, "DOSQUERYABIOSSUPPORT"),
];

/// MONCALLS (not in the Toolkit 4.5 import libraries).
const MONCALLS: [(&str, u16); 5] = [("DosMonWrite", 1), ("DosMonRead", 2), ("DosMonClose", 3), ("DosMonOpen", 4), ("DosMonReg", 5)];

/// Ordinal of a 64-bit API function (exactly as the headers spell it).
/// The 32-bit names do not do for 64-bit code: several name a 16-bit entry
/// too, or alone (DosBeep, DosCreateQueue).
pub fn ordinal64(module: &str, name: &str) -> Option<u16> {
    let m = ENTRIES64.iter().find(|e| e.0.eq_ignore_ascii_case(module))?.0;
    ENTRIES64.binary_search_by(|e| (e.0, e.1).cmp(&(m, name))).ok().map(|i| ENTRIES64[i].2)
}

/// Ordinal for an import by name.
pub fn ordinal(module: &str, name: &str) -> Option<u16> {
    let up = name.to_ascii_uppercase();
    let m = module.to_ascii_uppercase();
    if m == "MONCALLS" {
        return MONCALLS.iter().find(|x| x.0.eq_ignore_ascii_case(&up)).map(|x| x.1);
    }
    ALIASES
        .binary_search_by(|a| (a.0, a.1).cmp(&(m.as_str(), up.as_str())))
        .ok()
        .map(|i| ALIASES[i].2)
}
