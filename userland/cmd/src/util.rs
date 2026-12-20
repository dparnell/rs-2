//! Helpers: output, paths, file information.

use alloc::string::String;
use alloc::vec::Vec;

use os2::path::cstr;
use os2::*;

pub fn out(s: &str) {
    os2::print(s);
}

pub fn outln(s: &str) {
    os2::print(s);
    os2::print("\r\n");
}

pub fn err_out(s: &str) {
    os2::write_text(2, s);
}

/// Message `n` of the system message file (OSO001.MSG) with its
/// insertions, as DosGetMessage gives it ("SYSnnnn: " before errors and
/// warnings), without the final line end; None without the file.
pub fn sys_msg(n: u32, ins: &[&str]) -> Option<String> {
    let owned: Vec<Vec<u8>> = ins.iter().map(|s| { let mut v: Vec<u8> = s.chars().map(|c| c as u8).collect(); v.push(0); v }).collect();
    let table: Vec<*const u8> = owned.iter().map(|v| v.as_ptr()).collect();
    let mut buf = [0u8; 1024];
    let mut cb = 0u32;
    let file = b"OSO001.MSG\0";
    let rc = unsafe { os2::msg::DosGetMessage(table.as_ptr(), table.len() as u32, buf.as_mut_ptr(), buf.len() as u32, n, file.as_ptr(), &mut cb) };
    if rc != 0 {
        return None;
    }
    let text: String = buf[..cb as usize].iter().map(|&b| b as char).collect();
    Some(String::from(text.trim_end_matches(['\r', '\n'])))
}

/// Print message `n` on standard error, from the message file or, without
/// it, `fallback` ("SYSnnnn: " is put before it).
pub fn sys_msg_err(n: u32, ins: &[&str], fallback: &str) {
    let text = sys_msg(n, ins).unwrap_or_else(|| alloc::format!("SYS{n:04}: {fallback}"));
    err_out(&text);
    err_out("\r\n");
}

/// The same for an error whose text is only in the message file.
pub fn err_msg(n: u32, ins: &[&str], fallback: &str) {
    err_out(&sys_msg(n, ins).unwrap_or_else(|| fallback.into()));
    err_out("\r\n");
}

/// Show message `n`, or `fallback` without the message file.
pub fn show_msg(n: u32, ins: &[&str], fallback: &str) {
    outln(&sys_msg(n, ins).unwrap_or_else(|| fallback.into()));
}

/// The country's way to write dates, times and numbers.
pub fn country() -> Option<os2::msg::CountryInfo> {
    let cc = os2::msg::CountryCode::default();
    let mut ci = os2::msg::CountryInfo::default();
    let mut n = 0;
    let rc = unsafe { os2::msg::DosQueryCtryInfo(core::mem::size_of_val(&ci) as u32, &cc, &mut ci, &mut n) };
    (rc == 0).then_some(ci)
}

/// Is standard input the keyboard?
pub fn at_keyboard() -> bool {
    let (mut t, mut a) = (0, 0);
    unsafe { DosQueryHType(0, &mut t, &mut a) == 0 && t & 0xff == 1 && a & 1 != 0 }
}

/// "Press any key", and wait for one.
pub fn wait_key() {
    out(&sys_msg(1032, &[]).map_or("Press any key to continue . . . ".into(), |t| alloc::format!("{} ", t.trim_end())));
    if at_keyboard() {
        while !crate::brk::hit() {
            let k = os2::vio::kbd_char_in();
            // (a key, not a signal's empty record)
            if k.0 & 0x40 != 0 {
                break;
            }
        }
    } else {
        // One character of the file.
        let (mut b, mut n) = ([0u8; 1], 0);
        unsafe { DosRead(0, b.as_mut_ptr(), 1, &mut n) };
    }
    // (^C goes behind the message)
    if !crate::brk::hit() {
        outln("");
    }
}

/// Print an error the way the system reports it: "SYSnnnn: text".
pub fn sys_error(rc: u32) {
    sys_error_ins(rc, &[]);
}

/// The same, with the message's insertions (%1: the program or module a
/// DosExecPgm error is about).
pub fn sys_error_ins(rc: u32, ins: &[&str]) {
    // A file that could not be opened is not there.
    let rc = if rc == 110 { 2 } else { rc };
    // Short texts for when OSO001.MSG is missing.
    let text = match rc {
        2 => "File not found.",
        3 => "Path not found.",
        4 => "The file could not be opened.",
        5 => "Access denied.",
        8 => "Not enough memory.",
        15 => "No such drive.",
        16 => "The directory cannot be removed.",
        17 => "Files cannot be moved to another drive.",
        18 => "No more files.",
        19 => "The disk is write-protected.",
        21 => "The drive is not ready.",
        32 => "The file is in use by another process.",
        80 => "The file exists already.",
        82 => "The file or directory could not be created.",
        87 => "Invalid parameter.",
        110 => "The device or file could not be opened.",
        112 => "The disk is full.",
        123 => "Invalid file name, directory name or volume label.",
        145 => "The directory is not empty.",
        191 => "This program does not run in OS/2 mode.",
        193 => "Not a valid OS/2 program.",
        206 => "The file name or extension is too long.",
        1001 => "Invalid parameter.",
        1003 => "The command's syntax is wrong.",
        1034 => "The command processor was not found.",
        1036 => "Invalid date.",
        1044 => "Invalid time.",
        1078 => "A file cannot be copied onto itself.",
        1079 => "Something in the command is not expected there.",
        1083 => "The name exists already, or the file is not there or in use.",
        _ => "Unexpected error.",
    };
    sys_msg_err(rc, ins, text);
}

pub fn current_drive() -> u32 {
    let (mut d, mut map) = (0, 0);
    unsafe { DosQueryCurrentDisk(&mut d, &mut map) };
    d
}

/// Current directory of a drive (1 = A:), as "X:\path".
pub fn current_dir(drive: u32) -> String {
    let d = if drive == 0 { current_drive() } else { drive };
    let mut buf = [0u8; 260];
    let mut cb = buf.len() as u32;
    let rc = unsafe { DosQueryCurrentDir(d, buf.as_mut_ptr(), &mut cb) };
    let mut s = String::new();
    s.push((b'A' + d as u8 - 1) as char);
    s.push_str(":\\");
    if rc == 0 {
        s.push_str(&os2::path::from_bytes(&buf));
    }
    s
}

/// Fully qualified form of a path (DosQueryPathInfo level 5).
pub fn full_path(p: &str) -> String {
    let mut buf = [0u8; 260];
    let c = cstr(p);
    let rc = unsafe { DosQueryPathInfo(c.as_ptr(), FIL_QUERYFULLNAME, buf.as_mut_ptr(), buf.len() as u32) };
    if rc == 0 { os2::path::from_bytes(&buf) } else { String::from(p) }
}

pub fn path_info(p: &str) -> Option<FileStatus3> {
    let mut fs = FileStatus3::default();
    let c = cstr(p);
    let rc = unsafe {
        DosQueryPathInfo(c.as_ptr(), FIL_STANDARD, &mut fs as *mut _ as *mut u8, core::mem::size_of::<FileStatus3>() as u32)
    };
    (rc == 0).then_some(fs)
}

pub fn is_dir(p: &str) -> bool {
    let t = p.trim_end_matches('\\');
    if t.len() == 2 && t.ends_with(':') || t.is_empty() {
        return true;
    }
    path_info(p).is_some_and(|f| f.attr & FILE_DIRECTORY != 0)
}

pub fn exists(p: &str) -> bool {
    path_info(p).is_some()
}

/// One directory search result.
pub struct Found {
    pub name: String,
    pub attr: u32,
    pub size: u32,
    pub date: u16,
    pub time: u16,
    /// Size of the EA list as DIR shows it (cbList, 0 when the file has
    /// none); only filled in by [`find_eas`].
    pub ea: u32,
}

/// All matches of a wildcard specification.
pub fn find(spec: &str, attr: u32) -> Result<Vec<Found>, u32> {
    find_level(spec, attr, FIL_STANDARD)
}

/// [`find`] with the EA list sizes (FIL_QUERYEASIZE), as IBM's DIR shows
/// them. A file system that refuses the level gets a plain search.
pub fn find_eas(spec: &str, attr: u32) -> Result<Vec<Found>, u32> {
    match find_level(spec, attr, FIL_QUERYEASIZE) {
        // 2 file not found, 3 path not found, 18 no more files.
        Err(rc) if !matches!(rc, 2 | 3 | 18) => find(spec, attr),
        r => r,
    }
}

fn find_level(spec: &str, attr: u32, level: u32) -> Result<Vec<Found>, u32> {
    let mut v = Vec::new();
    let c = cstr(spec);
    let mut hdir = HDIR_CREATE;
    let mut buf = alloc::vec![0u8; 8192];
    let mut count = 64;
    let mut rc = unsafe { DosFindFirst(c.as_ptr(), &mut hdir, attr, buf.as_mut_ptr(), buf.len() as u32, &mut count, level) };
    if rc != 0 {
        return Err(rc);
    }
    // FILEFINDBUF4 has cbList before the name.
    let name_at = if level == FIL_QUERYEASIZE { 32 } else { 28 };
    loop {
        let mut off = 0usize;
        for _ in 0..count {
            let e = &buf[off..];
            let next = u32::from_le_bytes([e[0], e[1], e[2], e[3]]) as usize;
            let date = u16::from_le_bytes([e[12], e[13]]);
            let time = u16::from_le_bytes([e[14], e[15]]);
            let size = u32::from_le_bytes([e[16], e[17], e[18], e[19]]);
            let attr = u32::from_le_bytes([e[24], e[25], e[26], e[27]]);
            let ea = if level == FIL_QUERYEASIZE { u32::from_le_bytes([e[28], e[29], e[30], e[31]]) } else { 0 };
            let n = e[name_at] as usize;
            let name: String = e[name_at + 1..name_at + 1 + n].iter().map(|&b| b as char).collect();
            // cbList is 4 (just itself) when there are no EAs.
            v.push(Found { name, attr, size, date, time, ea: if ea > 4 { ea } else { 0 } });
            if next == 0 {
                break;
            }
            off += next;
        }
        count = 64;
        rc = unsafe { DosFindNext(hdir, buf.as_mut_ptr(), buf.len() as u32, &mut count) };
        if rc != 0 || crate::brk::hit() {
            break;
        }
    }
    unsafe { DosFindClose(hdir) };
    Ok(v)
}

pub fn has_wildcards(s: &str) -> bool {
    s.contains(['*', '?'])
}

/// Directory part of a path (with trailing backslash) and the name part.
pub fn split_path(p: &str) -> (String, String) {
    match p.rfind(['\\', '/', ':']) {
        Some(i) => (String::from(&p[..=i]), String::from(&p[i + 1..])),
        None => (String::new(), String::from(p)),
    }
}

/// Format a FAT date as mm-dd-yy and time as h:mma.
pub fn fmt_date(d: u16) -> String {
    let (y, m, day) = (1980 + (d >> 9), (d >> 5) & 15, d & 31);
    alloc::format!("{:02}-{:02}-{:02}", m, day, y % 100)
}

pub fn fmt_time(t: u16) -> String {
    let (h, m) = (t >> 11, (t >> 5) & 63);
    let (h12, ap) = match h {
        0 => (12, 'a'),
        1..=11 => (h, 'a'),
        12 => (12, 'p'),
        _ => (h - 12, 'p'),
    };
    alloc::format!("{:>2}:{:02}{}", h12, m, ap)
}

/// Read a whole line from standard input (without the line end); None at
/// end of file and when Ctrl+C cancels the command ([`crate::brk`]).
pub fn read_line() -> Option<String> {
    let mut buf = Vec::new();
    if at_keyboard() {
        buf.resize(512, 0u8);
        let mut n = 0;
        let rc = unsafe { DosRead(0, buf.as_mut_ptr(), buf.len() as u32, &mut n) };
        if crate::brk::hit() || rc != 0 || n == 0 {
            return None;
        }
        buf.truncate(n as usize);
        // (Ctrl+Z ends what is typed)
        if let Some(i) = buf.iter().position(|&b| b == 0x1a) {
            buf.truncate(i);
        }
    } else {
        // A file or a pipe: no more than the line, what follows may be for
        // a program.
        loop {
            let (mut b, mut n) = ([0u8; 1], 0);
            let rc = unsafe { DosRead(0, b.as_mut_ptr(), 1, &mut n) };
            if crate::brk::hit() {
                return None;
            }
            if rc != 0 || n == 0 || b[0] == 0x1a {
                if buf.is_empty() {
                    return None;
                }
                break;
            }
            buf.push(b[0]);
            if b[0] == b'\n' {
                break;
            }
        }
    }
    let s: String = buf.iter().map(|&b| b as char).collect();
    Some(String::from(s.trim_end_matches(['\r', '\n'])))
}
