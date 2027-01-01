//! What installing and updating agree on.

use alloc::string::{String, ToString};
use alloc::vec::Vec;

/// Files of an installation that are the user's: kept when updating.
/// (`WP ROOT. SF` holds the root folder's Workplace Shell data.)
pub fn kept(dest: &str) -> bool {
    let u = dest.to_ascii_uppercase();
    u == "CONFIG.SYS" || u.ends_with(".INI") || u.starts_with("MPTN\\ETC\\") || u == "RS2\\CMDLINE" || u == "WP ROOT. SF"
}

/// Directories of an installation that are the user's: an update leaves
/// them as they are. The desktop goes with OS2.INI, which keeps its
/// objects' handles and IDs: the live system's own desktop, copied over
/// it, gave it a second Assistance Center (and the rest) under other
/// names, which OS2.INI knew nothing of.
pub fn kept_dir(dest: &str) -> bool {
    dest.eq_ignore_ascii_case("DESKTOP")
}

/// CONFIG.SYS with what `new` adds to `old`: SET variables `old` does not
/// set, the entries of its path lists that `old`'s lines lack, RUN=
/// programs `old` does not start, and SWAPPATH= (unless it says MEMMAN=).
/// Returns the text and what was added.
pub fn merge_config(old: &[u8], new: &[u8]) -> (Vec<u8>, Vec<String>) {
    let text = |b: &[u8]| -> Vec<String> { b.split(|&c| c == b'\n').map(|l| l.iter().map(|&c| c as char).collect::<String>().trim_end_matches('\r').to_string()).collect() };
    let key = |l: &str| -> Option<String> {
        let u = l.trim().to_ascii_uppercase();
        if u.starts_with("REM") {
            return None;
        }
        let k = u.split('=').next()?.trim().to_string();
        (u.contains('=') && (k.starts_with("SET ") || k == "LIBPATH")).then_some(k)
    };
    const LISTS: [&str; 5] = ["SET PATH", "SET DPATH", "LIBPATH", "SET HELP", "SET BOOKSHELF"];
    let mut lines = text(old);
    while lines.last().is_some_and(|l| l.is_empty()) {
        lines.pop();
    }
    let mut notes = Vec::new();
    // RUN= programs (the rescue screen's RESCUE.EXE) the old file lacks.
    let run = |l: &str| -> Option<String> {
        let u = l.trim().to_ascii_uppercase();
        let v = u.strip_prefix("RUN")?.trim_start().strip_prefix('=')?;
        Some(v.split_whitespace().next()?.to_string())
    };
    for nl in text(new) {
        if let Some(prog) = run(&nl) {
            if !lines.iter().any(|l| run(l).as_deref() == Some(prog.as_str())) {
                notes.push(alloc::format!("added {}", nl.trim()));
                lines.push(nl.trim().to_string());
            }
            continue;
        }
        let is = |l: &str, k: &str| l.split_once('=').is_some_and(|(a, _)| a.trim().eq_ignore_ascii_case(k));
        if is(&nl, "SWAPPATH") && !lines.iter().any(|l| is(l, "SWAPPATH") || is(l, "MEMMAN")) {
            notes.push(alloc::format!("added {}", nl.trim()));
            lines.push(nl.trim().to_string());
        }
        let Some(k) = key(&nl) else { continue };
        let value = nl.split_once('=').map_or("", |x| x.1).trim().to_string();
        match lines.iter().position(|l| key(l).as_deref() == Some(k.as_str())) {
            None => {
                notes.push(alloc::format!("added {}", nl.trim()));
                lines.push(nl.trim().to_string());
            }
            Some(i) if LISTS.contains(&k.as_str()) => {
                let mut l = lines[i].trim_end().to_string();
                let have: Vec<String> = l.split_once('=').map_or("", |x| x.1).split(';').map(|e| e.trim().to_ascii_uppercase()).collect();
                for entry in value.split(';').map(str::trim).filter(|e| !e.is_empty()) {
                    if !have.contains(&entry.to_ascii_uppercase()) {
                        if !l.ends_with(';') {
                            l.push(';');
                        }
                        l.push_str(entry);
                        notes.push(alloc::format!("{k}: added {entry}"));
                    }
                }
                lines[i] = l;
            }
            _ => {}
        }
    }
    let mut out = Vec::new();
    for l in &lines {
        out.extend(l.bytes());
        out.extend_from_slice(b"\r\n");
    }
    (out, notes)
}

/// The installer itself belongs to the live media: an installed system
/// gets no copy (an update removes an earlier one), and so no
/// "Install rs2" object (the shells drop it where its program is not).
pub const LIVE_ONLY: [&str; 2] = ["OS2\\PMINSTAL.EXE", "OS2\\INSTALL.EXE"];

pub fn live_only(dest: &str) -> bool {
    LIVE_ONLY.iter().any(|f| dest.eq_ignore_ascii_case(f))
}

/// The file that holds a FAT volume's own data (its extended
/// attributes): it is not copied as a file. (`WP ROOT. SF`, where the
/// Workplace Shell keeps the root folder's EAs, is copied with them.)
pub fn system_file(name: &str) -> bool {
    name.eq_ignore_ascii_case("EA DATA. SF")
}

/// The JavaScript engine, the 64-bit web browser, which uses it, and Ombrine lie on
/// the live disc itself, not in the system copied from C: (which a live
/// system holds in memory). With the memory each needs, as does reading it
/// here: the file, where it goes, megabytes, what is said without them.
pub const ON_DISC: [(&str, &str, u32, &str); 7] = [
    ("JSENGINE.DLL", "RS2\\DLL64\\JSENGINE.DLL", 230, "JavaScript programs need 256 MB of memory: their engine was left out."),
    ("WEB64.EXE", "OS2\\APPS\\WEB64.EXE", 600, "The 64-bit web browser needs 1 GB of memory: it was left out (WebRS2 is there)."),
    // Its film and sound, and the licence.
    ("MEDIA64.DLL", "RS2\\DLL64\\MEDIA64.DLL", 600, "The 64-bit web browser's film and sound were left out with it."),
    ("MEDIA64.TXT", "RS2\\DLL64\\MEDIA64.TXT", 0, ""),
    // The other browser, its root certificates and licences.
    ("OMBRINE.EXE", "OS2\\APPS\\OMBRINE.EXE", 600, "The web browser Ombrine needs 1 GB of memory: it was left out."),
    ("CACERT.PEM", "OS2\\APPS\\CACERT.PEM", 600, ""),
    ("OMBRINE.TXT", "OS2\\APPS\\OMBRINE.TXT", 600, ""),
];
