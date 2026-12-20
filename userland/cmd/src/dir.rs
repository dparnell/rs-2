//! DIR.

use alloc::string::{String, ToString};
use alloc::vec::Vec;

use os2::*;

use crate::parse::Simple;
use crate::shell::Shell;
use crate::util::*;

struct Opts {
    wide: bool,
    /// Names only.
    bare: bool,
    /// Names with their paths only.
    full: bool,
    sub: bool,
    pause: bool,
    /// The form of a drive with long names on FAT, too.
    new: bool,
    lower: bool,
    /// With attributes and separated thousands.
    verbose: bool,
    /// Attributes to search for, those a file must have, those it must
    /// not.
    attr: u32,
    must: u32,
    not: u32,
    /// Sort keys, with whether downwards.
    order: Vec<(char, bool)>,
}

/// What has been listed so far.
#[derive(Default)]
struct State {
    /// The directory whose heading was shown last.
    heading: String,
    lines: usize,
    files: u64,
    bytes: u64,
    /// The thousands separator.
    sep: char,
}

/// Take DIR's switches; false: one is wrong.
fn options(args: &str, o: &mut Opts, specs: &mut Vec<String>, win: bool) -> bool {
    for w in crate::wincmd::raw_words(args) {
        // A name may have switches behind it (*.TXT/B).
        let w = if win && !w.starts_with('/') { w.replace('/', "\\") } else { w };
        let mut parts = w.split('/');
        let name = parts.next().unwrap_or("").replace('"', "");
        if !name.is_empty() {
            specs.push(name);
        }
        for p in parts {
            let p = p.to_ascii_uppercase();
            let Some(c) = p.chars().next() else { return false };
            let more = p[1..].trim_start_matches(':');
            match c {
                'A' => {
                    o.attr = FILE_DIRECTORY | FILE_HIDDEN | FILE_SYSTEM;
                    let mut no = false;
                    for c in more.chars() {
                        let bit = match c {
                            '-' => {
                                no = true;
                                continue;
                            }
                            'D' => FILE_DIRECTORY,
                            'H' => FILE_HIDDEN,
                            'S' => FILE_SYSTEM,
                            'R' => FILE_READONLY,
                            'A' => FILE_ARCHIVED,
                            _ => return false,
                        };
                        if no { o.not |= bit } else { o.must |= bit }
                        no = false;
                    }
                }
                'O' => {
                    let mut down = false;
                    o.order.clear();
                    for c in more.chars() {
                        match c {
                            '-' => down = true,
                            'N' | 'E' | 'D' | 'S' | 'G' => {
                                o.order.push((c, down));
                                down = false;
                            }
                            _ => return false,
                        }
                    }
                    if more.is_empty() {
                        o.order.extend([('G', false), ('N', false)]);
                    }
                }
                // (Windows' programs give some that say nothing here)
                _ if !more.is_empty() && !win => return false,
                'W' => o.wide = true,
                'B' => o.bare = true,
                'F' => o.full = true,
                'S' => o.sub = true,
                'P' => o.pause = true,
                'N' => o.new = true,
                'L' => o.lower = true,
                'V' => o.verbose = true,
                _ if win => {}
                _ => return false,
            }
        }
    }
    !(o.wide && (o.bare || o.full))
}

pub fn dir(sh: &mut Shell, s: &Simple) -> u32 {
    let mut o = Opts {
        wide: false,
        bare: false,
        full: false,
        sub: false,
        pause: false,
        new: sh.win,
        lower: false,
        verbose: false,
        attr: FILE_DIRECTORY,
        must: 0,
        not: 0,
        order: Vec::new(),
    };
    let mut specs = Vec::new();
    // DIRCMD: switches (and files) to begin with.
    let preset = sh.get("DIRCMD").unwrap_or("").to_string();
    let mut none = Vec::new();
    let preset_ok = options(&preset, &mut o, &mut none, sh.win);
    if !preset_ok || !options(&s.args, &mut o, &mut specs, sh.win) {
        sys_error(1003);
        return 1;
    }
    if specs.is_empty() {
        specs = none;
    }
    if specs.is_empty() {
        specs.push(String::new());
    }
    let mut st = State { sep: separator(), ..State::default() };
    let mut rc = 0;
    let mut shown = false;
    let several = specs.len() > 1;
    let mut drive = 0;
    for (i, spec) in specs.iter().enumerate() {
        if crate::brk::hit() {
            return 1;
        }
        let full = full_path(&pattern(spec));
        let d = full.bytes().next().unwrap_or(b'C').to_ascii_uppercase().wrapping_sub(b'A') as u32 + 1;
        if !o.bare && !o.full {
            if d != drive {
                if drive != 0 && shown {
                    free_space(drive, &o, st.sep);
                }
                drive = d;
                st.heading.clear();
                outln("");
                if let Err(e) = volume(d) {
                    sys_error(e);
                    return 1;
                }
                st.lines += 3;
            }
        } else if !spec.is_empty() && find(&alloc::format!("{}:\\*", &full[..1]), 0x37).is_err_and(|e| e == 15) {
            sys_error(15);
            return 1;
        }
        let (dir, name) = split_path(&full);
        if o.sub {
            let before = st.files;
            walk(&dir, &name, &o, &mut st);
            if crate::brk::hit() {
                return 1;
            }
            rc = 0;
            if st.files == before {
                if !o.bare && !o.full {
                    outln("");
                }
                sys_error(2);
            } else {
                shown = true;
            }
            continue;
        }
        match list(&dir, &name, &o, &mut st) {
            Ok(any) => {
                shown |= any;
                rc = 0;
            }
            // (with others listed a pattern without files is passed over)
            Err(18) if several && i > 0 && shown && has_wildcards(spec) && !o.bare && !o.full => {}
            Err(e) => {
                if crate::brk::hit() {
                    return 1;
                }
                if !o.bare && !o.full {
                    heading(&dir, &mut st, &o, e != 18);
                }
                sys_error(if e == 18 || e == 3 { 2 } else { e });
                rc = if e == 3 { 2 } else { e };
            }
        }
    }
    if !o.bare && !o.full && shown {
        if o.sub {
            outln("Total files listed:");
            outln(&alloc::format!("{:>9} file(s) {:>13} bytes used", st.files, number(st.bytes, o.verbose, st.sep)));
        }
        free_space(drive, &o, st.sep);
    }
    rc
}

/// Turn a DIR argument into a search pattern.
fn pattern(spec: &str) -> String {
    if spec.is_empty() {
        return String::from("*");
    }
    if spec.ends_with(':') && spec.len() == 2 {
        return alloc::format!("{spec}*");
    }
    if !has_wildcards(spec) && is_dir(spec) {
        return alloc::format!("{}\\*", spec.trim_end_matches('\\'));
    }
    // .TXT is *.TXT where a name cannot begin with a dot.
    if spec.starts_with('.') && !spec.contains(['\\', ':']) && is_fat(&full_path(".")) {
        return alloc::format!("*{spec}");
    }
    String::from(spec)
}

/// "Directory of ...", once for what follows in the same one.
fn heading(dir: &str, st: &mut State, o: &Opts, missing: bool) {
    if st.heading.eq_ignore_ascii_case(dir) {
        return;
    }
    if !st.heading.is_empty() || o.sub {
        outln("");
        st.lines += 1;
    }
    st.heading = dir.into();
    if !missing {
        let d = if dir.len() > 3 { dir.trim_end_matches('\\') } else { dir };
        outln(&alloc::format!("Directory of {d}"));
    }
    outln("");
    st.lines += 2;
}

/// The files of `dir` that `name` means, as the switches choose and order
/// them.
fn search(dir: &str, name: &str, o: &Opts) -> Result<Vec<Found>, u32> {
    let full = alloc::format!("{dir}{name}");
    // The names alone need no EAs.
    let mut v = if o.bare || o.full || o.wide { find(&full, o.attr) } else { find_eas(&full, o.attr) }?;
    v.retain(|f| f.attr & o.must == o.must && f.attr & o.not == 0);
    // (none left is no error)
    if !o.order.is_empty() {
        let key = |f: &Found| f.name.to_ascii_uppercase();
        let ext = |f: &Found| key(f).rsplit_once('.').filter(|(a, _)| !a.is_empty()).map_or(String::new(), |(_, e)| e.to_string());
        let is_dir = |f: &Found| f.attr & FILE_DIRECTORY != 0;
        v.sort_by(|a, b| {
            let mut r = core::cmp::Ordering::Equal;
            for &(k, down) in &o.order {
                r = match k {
                    'N' => key(a).cmp(&key(b)),
                    'E' => ext(a).cmp(&ext(b)),
                    'D' => (a.date, a.time).cmp(&(b.date, b.time)),
                    'S' => a.size.cmp(&b.size),
                    _ => is_dir(b).cmp(&is_dir(a)),
                };
                if down {
                    r = r.reverse();
                }
                if r.is_ne() {
                    return r;
                }
            }
            r
        });
    }
    Ok(v)
}

fn walk(dir: &str, name: &str, o: &Opts, st: &mut State) {
    if crate::brk::hit() {
        return;
    }
    let _ = list(dir, name, o, st);
    for d in find(&alloc::format!("{dir}*"), FILE_DIRECTORY | o.attr).unwrap_or_default() {
        if d.attr & FILE_DIRECTORY != 0 && d.name != "." && d.name != ".." {
            walk(&alloc::format!("{dir}{}\\", d.name), name, o, st);
        }
    }
}

/// A page is full: wait for a key.
fn line(text: &str, o: &Opts, st: &mut State) {
    outln(text);
    st.lines += 1;
    if o.pause && at_keyboard() {
        let rows = os2::vio::vio_get_mode().map_or(25, |m| m.row as usize);
        if st.lines % rows.saturating_sub(2).max(1) == 0 {
            wait_key();
        }
    }
}

/// List one directory's files; false: there are none that the switches
/// choose.
fn list(dir: &str, name: &str, o: &Opts, st: &mut State) -> Result<bool, u32> {
    let files = search(dir, name, o)?;
    let names_only = o.bare || o.full;
    if files.is_empty() && o.sub {
        return Err(18);
    }
    if !names_only {
        heading(dir, st, o, false);
    }
    // FAT's names are shown in two parts.
    let fat = !o.new && !o.wide && is_fat(dir);
    let case = |n: &str| if o.lower { n.to_ascii_lowercase() } else { n.to_string() };
    let cell = |f: &Found| if f.attr & FILE_DIRECTORY != 0 { alloc::format!("[{}]", case(&f.name)) } else { case(&f.name) };
    let (width, columns) = if !o.wide {
        (0, 1)
    } else if is_fat(dir) {
        (16, 5)
    } else {
        let w = files.iter().map(|f| cell(f).chars().count()).max().unwrap_or(0) + 4;
        (w, (80 / w).max(1))
    };
    let mut bytes = 0u64;
    let mut count = 0u64;
    let mut row = String::new();
    let mut col = 0;
    let mut printed = false;
    for f in &files {
        if crate::brk::hit() {
            return Err(95);
        }
        let is_dir = f.attr & FILE_DIRECTORY != 0;
        let dots = f.name == "." || f.name == "..";
        if names_only {
            if !dots {
                let n = case(&f.name);
                // (with /F or /S the whole path)
                line(&if o.full && !o.bare || o.sub { alloc::format!("{}{n}", case(dir)) } else { n }, o, st);
                printed = true;
                count += 1;
            }
            continue;
        }
        count += 1;
        bytes += f.size as u64;
        if o.wide {
            let n = cell(f);
            col += 1;
            // (two blanks between them, none behind the last)
            let w = if col == columns { width - 2 } else { width };
            row.push_str(&alloc::format!("{n:<w$}"));
            if col == columns {
                line(&core::mem::take(&mut row), o, st);
                col = 0;
            }
            continue;
        }
        let (d, t, n) = (fmt_date(f.date), fmt_time(f.time), case(&f.name));
        let size = if is_dir { String::from("<DIR>") } else { number(f.size as u64, o.verbose, st.sep) };
        let text = if fat {
            let (a, b) = if dots { (n.as_str(), "") } else { n.rsplit_once('.').unwrap_or((&n, "")) };
            match (o.verbose, is_dir) {
                (true, true) => alloc::format!("{a:<8} {b:<3} <DIR>         {d} {t}"),
                (true, false) => alloc::format!("{a:<8} {b:<3}{size:>14} {d} {t}"),
                (_, true) => alloc::format!("{a:<8} {b:<3} <DIR>     {d}  {t}"),
                _ => alloc::format!("{a:<8} {b:<3}{size:>9}  {d}  {t}"),
            }
        } else if o.verbose {
            let bit = |b: u32, c: char| if f.attr & b != 0 { c } else { '-' };
            let a = [bit(FILE_ARCHIVED, 'a'), bit(FILE_SYSTEM, 's'), bit(FILE_HIDDEN, 'h'), bit(FILE_READONLY, 'r')];
            alloc::format!("{d} {t}{size:>14}{:>7} {}  {n}", f.ea, a.iter().collect::<String>())
        } else {
            alloc::format!("{d}  {t}{size:>10}{:>12}  {n}", f.ea)
        };
        line(&text, o, st);
    }
    if (names_only && !printed && st.files == 0 || files.is_empty()) && !o.sub {
        // (an empty directory)
        outln("");
        sys_error(2);
    }
    if files.is_empty() {
        return Ok(false);
    }
    if !row.is_empty() {
        line(&row, o, st);
    }
    if !names_only {
        let w = if o.verbose { 11 } else { 10 };
        line(&alloc::format!("{count:>9} file(s) {:>w$} bytes used", number(bytes, o.verbose, st.sep)), o, st);
    }
    st.files += count;
    st.bytes += bytes;
    Ok(true)
}

/// The volume's label and serial number, as DIR and VOL show them.
pub fn volume(drive: u32) -> Result<(), u32> {
    let mut fi = FsInfo { serial: 0, cch_label: 0, label: [0; 12] };
    let rc = unsafe { DosQueryFSInfo(drive, FSIL_VOLSER, &mut fi as *mut _ as *mut u8, core::mem::size_of::<FsInfo>() as u32) };
    if rc != 0 {
        return Err(rc);
    }
    let letter = (b'A' + drive as u8 - 1) as char;
    let label = os2::path::from_bytes(&fi.label[..(fi.cch_label as usize).min(fi.label.len())]);
    if label.is_empty() {
        outln(&alloc::format!("The volume in drive {letter} has no label."));
    } else {
        outln(&alloc::format!("The volume label in drive {letter} is {label}."));
    }
    outln(&alloc::format!("The Volume Serial Number is {:04X}:{:04X}.", fi.serial >> 16, fi.serial & 0xffff));
    Ok(())
}

/// Has the drive of this path names of 8 and 3 characters only?
fn is_fat(path: &str) -> bool {
    let Some(dev) = path.get(..2).map(os2::path::cstr) else { return false };
    let mut b = [0u8; 256];
    let mut n = b.len() as u32;
    // FSQBUFFER2: type, three lengths, then the device and FSD names.
    if unsafe { DosQueryFSAttach(dev.as_ptr(), 0, 1, b.as_mut_ptr(), &mut n) } != 0 {
        return false;
    }
    let at = 8 + u16::from_le_bytes([b[2], b[3]]) as usize + 1;
    b.get(at..at + 4).is_some_and(|s| s == b"FAT\0")
}

fn free_space(drive: u32, o: &Opts, sep: char) {
    let mut a = FsAllocate::default();
    let rc = unsafe { DosQueryFSInfo(drive, FSIL_ALLOC, &mut a as *mut _ as *mut u8, core::mem::size_of::<FsAllocate>() as u32) };
    let free = if rc != 0 { 0 } else { a.units_avail as u64 * a.sectors_per_unit as u64 * a.bytes_per_sector as u64 };
    // (Large ones in K, as IBM's since Warp 4.)
    let (n, unit) = if free >= 1 << 30 { (free >> 10, " K") } else { (free, "") };
    let w = if unit.is_empty() { 28 } else { 26 } + o.verbose as usize * 3;
    outln(&alloc::format!("{:>w$}{unit} bytes free", number(n, o.verbose, sep)));
}

fn separator() -> char {
    country().map_or(',', |c| c.thousands[0] as char)
}

/// A number, its thousands separated.
fn number(n: u64, separated: bool, sep: char) -> String {
    let s = n.to_string();
    if !separated {
        return s;
    }
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i) % 3 == 0 {
            out.push(sep);
        }
        out.push(c);
    }
    out
}
