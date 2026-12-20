//! COPY, REN, MOVE, DEL, TYPE, MD and RD.

use alloc::string::{String, ToString};
use alloc::vec::Vec;

use os2::path::cstr;
use os2::*;

use crate::brk::ERROR_INTERRUPT;
use crate::parse::Simple;
use crate::shell::Shell;
use crate::util::*;

/// SYS1003; the code of a command that failed.
fn syntax() -> u32 {
    sys_error(1003);
    1
}

/// "No more files" is "file not found" in a message.
fn found(e: u32) -> u32 {
    if e == 18 { 2 } else { e }
}

/// The words and the switches (upper case, without the /); a switch may
/// be glued to a word. A Windows path may have / in it.
fn words(sh: &Shell, args: &str) -> (Vec<String>, Vec<String>) {
    let (mut words, mut switches) = (Vec::new(), Vec::new());
    for w in crate::wincmd::raw_words(args) {
        if sh.win {
            match w.strip_prefix('/') {
                Some(s) => switches.push(s.to_ascii_uppercase()),
                None => words.push(w.replace('"', "")),
            }
            continue;
        }
        let mut quoted = false;
        let mut part = String::new();
        let mut switch = false;
        let mut end = |part: &mut String, switch: bool| {
            let p = core::mem::take(part);
            if switch {
                switches.push(p.to_ascii_uppercase());
            } else if !p.is_empty() {
                words.push(p);
            }
        };
        for c in w.chars() {
            match c {
                '"' => quoted = !quoted,
                '/' if !quoted => {
                    end(&mut part, switch);
                    switch = true;
                }
                _ => part.push(c),
            }
        }
        end(&mut part, switch);
    }
    (words, switches)
}

/// The directory part of a file argument as written.
fn parent(p: &str) -> String {
    split_path(p).0
}

fn in_dir(dir: &str, name: &str) -> String {
    if dir.ends_with(['\\', '/']) { alloc::format!("{dir}{name}") } else { alloc::format!("{dir}\\{name}") }
}

/// The name a wildcard target gives a file (*.BAK).
fn edited(name: &str, pattern: &str) -> Option<String> {
    if !has_wildcards(pattern) {
        return Some(pattern.to_string());
    }
    let mut b = [0u8; 260];
    let rc = unsafe { DosEditName(1, cstr(name).as_ptr(), cstr(pattern).as_ptr(), b.as_mut_ptr(), b.len() as u32) };
    (rc == 0).then(|| os2::path::from_bytes(&b))
}

/// Is it a device, not a file?
fn is_device(p: &str) -> bool {
    let n = split_path(p).1.to_ascii_uppercase();
    let n = n.trim_end_matches(':').split('.').next().unwrap_or("");
    matches!(n, "CON" | "NUL" | "PRN" | "AUX" | "CLOCK$" | "KBD$" | "SCREEN$" | "POINTER$" | "MOUSE$")
        || n.len() == 4 && (n.starts_with("COM") || n.starts_with("LPT")) && n.as_bytes()[3].is_ascii_digit()
}

// ---- COPY ----

/// Append `from` to the open file `dst`; `text`: up to its end mark.
fn pour(from: &str, dst: u32, text: bool) -> Result<(), u32> {
    let (mut src, mut act) = (0, 0);
    let rc = unsafe {
        DosOpen(cstr(from).as_ptr(), &mut src, &mut act, 0, 0, OPEN_ACTION_OPEN_IF_EXISTS, OPEN_ACCESS_READONLY | OPEN_SHARE_DENYNONE, core::ptr::null_mut())
    };
    if rc != 0 {
        return Err(rc);
    }
    let mut buf = alloc::vec![0u8; 32768];
    let mut result = Ok(());
    loop {
        if crate::brk::hit() {
            result = Err(ERROR_INTERRUPT);
            break;
        }
        let mut n = 0;
        let rc = unsafe { DosRead(src, buf.as_mut_ptr(), buf.len() as u32, &mut n) };
        if rc != 0 {
            result = Err(rc);
            break;
        }
        let end = if text { buf[..n as usize].iter().position(|&b| b == 0x1a) } else { None };
        let len = end.map_or(n, |i| i as u32);
        if len > 0 {
            let mut w = 0;
            let rc = unsafe { DosWrite(dst, buf.as_ptr(), len, &mut w) };
            if rc != 0 || w != len {
                result = Err(if rc != 0 { rc } else { 112 });
                break;
            }
        }
        if n == 0 || end.is_some() {
            break;
        }
    }
    unsafe { DosClose(src) };
    result
}

/// What a text file copied or put together as one ends with.
fn end_mark(to: &str, dst: u32) -> Result<(), u32> {
    if is_device(to) {
        return Ok(());
    }
    let mut n = 0;
    match unsafe { DosWrite(dst, b"\x1a".as_ptr(), 1, &mut n) } {
        0 if n == 0 => Err(112),
        0 => Ok(()),
        e => Err(e),
    }
}

/// Copy `from` one after the other into `to`; `text`: each up to its end
/// mark (Ctrl+Z), with one at the end.
fn join_files(from: &[String], to: &str, text: bool) -> Result<(), u32> {
    let (mut dst, mut act) = (0, 0);
    let ct = cstr(to);
    let rc = unsafe {
        DosOpen(ct.as_ptr(), &mut dst, &mut act, 0, 0, OPEN_ACTION_REPLACE_IF_EXISTS | OPEN_ACTION_CREATE_IF_NEW, OPEN_ACCESS_WRITEONLY | OPEN_SHARE_DENYWRITE, core::ptr::null_mut())
    };
    if rc != 0 {
        return Err(rc);
    }
    let r = from.iter().try_for_each(|f| pour(f, dst, text)).and_then(|_| if text { end_mark(to, dst) } else { Ok(()) });
    unsafe { DosClose(dst) };
    // No half of a file that looks like a whole one.
    if r == Err(ERROR_INTERRUPT) && !is_device(to) {
        unsafe { DosDelete(ct.as_ptr()) };
    }
    r
}

/// Above this a copy is made piece by piece, so that Ctrl+C can stop it.
const LARGE: u32 = 8 << 20;

/// Copy one file with its time, attributes and extended attributes.
fn copy_file(from: &str, to: &str, text: bool) -> Result<(), u32> {
    let all = [from.to_string()];
    if text || is_device(from) || is_device(to) {
        return join_files(&all, to, text);
    }
    let info = find_eas(from, FILE_HIDDEN | FILE_SYSTEM).ok().and_then(|v| v.into_iter().next());
    if info.is_some_and(|f| f.size < LARGE || f.ea != 0) {
        return match unsafe { DosCopy(cstr(from).as_ptr(), cstr(to).as_ptr(), DCPY_EXISTING) } {
            0 => Ok(()),
            e => Err(e),
        };
    }
    join_files(&all, to, false)?;
    let mut fs = [0u8; 24];
    unsafe {
        if DosQueryPathInfo(cstr(from).as_ptr(), FIL_STANDARD, fs.as_mut_ptr(), 24) == 0 {
            DosSetPathInfo(cstr(to).as_ptr(), FIL_STANDARD, fs.as_ptr(), 24, 0);
        }
    }
    Ok(())
}

const DCPY_EXISTING: u32 = 1;

/// The files a COPY source means, as (name shown, its last part).
fn sources(spec: &str) -> Result<Vec<(String, String)>, u32> {
    if is_device(spec) {
        return Ok(alloc::vec![(spec.to_string(), split_path(spec).1)]);
    }
    let (dir, pat) = if !has_wildcards(spec) && is_dir(spec) {
        let d = if spec.ends_with(':') { spec.to_string() } else { in_dir(spec, "") };
        (d.clone(), alloc::format!("{d}*"))
    } else {
        (parent(spec), spec.to_string())
    };
    Ok(find(&pat, 0)?.into_iter().map(|f| (alloc::format!("{dir}{}", f.name), f.name)).collect())
}

/// COPY [/A|/B] source[+source...] [target] [/V].
pub fn copy(sh: &mut Shell, s: &Simple) -> u32 {
    // A + joins the sources, blanks around it or not.
    let mut args = String::new();
    let mut quoted = false;
    for c in s.args.chars() {
        quoted ^= c == '"';
        if c == '+' && !quoted { args.push_str(" + ") } else { args.push(c) }
    }
    // FILE+,, gives the file (or its copy) the present time.
    let now = args.contains("+ ,,");
    if now {
        args = args.replacen("+ ,,", " ", 1);
    }
    let (words, switches) = words(sh, &args);
    if !sh.win && switches.iter().any(|w| !matches!(w.as_str(), "A" | "B" | "V" | "F")) {
        return syntax();
    }
    let text = switches.iter().any(|w| w == "A");
    let binary = switches.iter().any(|w| w == "B");
    let mut specs: Vec<String> = Vec::new();
    let mut dest = None;
    let mut plus = false;
    let mut joined = now;
    for w in words {
        if w == "+" {
            plus = true;
            joined = true;
        } else if specs.is_empty() || plus && dest.is_none() {
            specs.push(w);
            plus = false;
        } else if dest.is_none() {
            dest = Some(w);
        } else {
            return syntax();
        }
    }
    if specs.is_empty() {
        return syntax();
    }
    let done = |n: u32, rc: u32| {
        outln(&alloc::format!("{n:>9} file(s) copied."));
        rc
    };
    let mut files: Vec<(String, String)> = Vec::new();
    for (i, spec) in specs.iter().enumerate() {
        match sources(spec) {
            Ok(f) => files.extend(f),
            // (Of several only the first must be there.)
            Err(_) if i > 0 => {}
            Err(e) => {
                outln(&alloc::format!("{spec} "));
                sys_error(found(e));
                return done(0, 1);
            }
        }
    }
    let many = joined || has_wildcards(&specs[0]) || !is_device(&specs[0]) && is_dir(&specs[0]);
    // Where they go: a directory, a pattern, or one file for all.
    let (dir, pattern) = match &dest {
        None if joined => (String::new(), Some(files[0].0.clone())),
        None => (String::new(), None),
        Some(d) if is_device(d) => (String::new(), Some(d.clone())),
        Some(d) if !has_wildcards(d) && is_dir(d) => (if d.ends_with(':') { d.clone() } else { in_dir(d, "") }, None),
        Some(d) => {
            let (dir, name) = split_path(d);
            (dir, Some(name).filter(|n| !n.is_empty()))
        }
    };
    let one = pattern.as_ref().is_some_and(|p| !has_wildcards(p));
    if joined || one && many {
        let to = match &pattern {
            Some(p) => alloc::format!("{dir}{}", edited(&files[0].1, p).unwrap_or_default()),
            None => alloc::format!("{dir}{}", files[0].1),
        };
        let same = |f: &str| full_path(f).eq_ignore_ascii_case(&full_path(&to));
        // Into the first of them: what follows is put behind it.
        let into_first = same(&files[0].0);
        // (FILE+,, names no other)
        if specs.len() > 1 || !now {
            for (f, _) in &files {
                outln(f);
            }
        }
        let names: Vec<String> = files.iter().skip(into_first as usize).map(|f| f.0.clone()).filter(|f| !same(f)).collect();
        let r = if into_first && now { touch(&to) } else if into_first { append(&names, &to, !binary) } else { join_files(&names, &to, !binary) };
        return match r {
            Ok(()) => done(1, 0),
            Err(_) if crate::brk::hit() => 1,
            Err(e) => {
                sys_error(e);
                done(0, 1)
            }
        };
    }
    let (mut n, mut rc) = (0, 0);
    for (path, name) in &files {
        let target = match &pattern {
            None => alloc::format!("{dir}{name}"),
            Some(p) => match edited(name, p) {
                Some(t) => alloc::format!("{dir}{t}"),
                None => return syntax(),
            },
        };
        if many {
            outln(path);
        }
        let r = if !is_device(path) && !is_device(&target) && full_path(path).eq_ignore_ascii_case(&full_path(&target)) {
            Err(1078)
        } else {
            copy_file(path, &target, text)
        };
        match r {
            Ok(()) => n += 1,
            Err(_) if crate::brk::hit() => return 1,
            Err(e) => {
                sys_error(e);
                rc = 1;
            }
        }
    }
    done(n, rc)
}

/// Make the present time the file's.
fn touch(to: &str) -> Result<(), u32> {
    let (mut dt, mut fs) = (DateTime::default(), [0u8; 24]);
    let rc = unsafe {
        DosGetDateTime(&mut dt);
        DosQueryPathInfo(cstr(to).as_ptr(), FIL_STANDARD, fs.as_mut_ptr(), 24)
    };
    if rc != 0 {
        return Err(rc);
    }
    let date = (dt.year - 1980) << 9 | (dt.month as u16) << 5 | dt.day as u16;
    let time = (dt.hours as u16) << 11 | (dt.minutes as u16) << 5 | dt.seconds as u16 / 2;
    fs[8..10].copy_from_slice(&date.to_le_bytes());
    fs[10..12].copy_from_slice(&time.to_le_bytes());
    match unsafe { DosSetPathInfo(cstr(to).as_ptr(), FIL_STANDARD, fs.as_ptr(), 24, 0) } {
        0 => Ok(()),
        e => Err(e),
    }
}

/// Put `names` behind what `to` has.
fn append(names: &[String], to: &str, text: bool) -> Result<(), u32> {
    let (mut dst, mut act, mut pos) = (0, 0, 0);
    unsafe {
        let rc = DosOpen(cstr(to).as_ptr(), &mut dst, &mut act, 0, 0, OPEN_ACTION_OPEN_IF_EXISTS, OPEN_ACCESS_READWRITE | OPEN_SHARE_DENYWRITE, core::ptr::null_mut());
        if rc != 0 {
            return Err(rc);
        }
        DosSetFilePtr(dst, 0, FILE_END, &mut pos);
        // (over its end mark)
        if text && pos > 0 {
            let (mut b, mut n) = ([0u8; 1], 0);
            DosSetFilePtr(dst, -1, FILE_END, &mut pos);
            DosRead(dst, b.as_mut_ptr(), 1, &mut n);
            DosSetFilePtr(dst, if b[0] == 0x1a { -1 } else { 0 }, FILE_END, &mut pos);
        }
    }
    let r = names.iter().try_for_each(|f| pour(f, dst, text)).and_then(|_| if text { end_mark(to, dst) } else { Ok(()) });
    unsafe { DosClose(dst) };
    r
}

// ---- REN, MOVE ----

/// DosMove's error as REN and MOVE show it: a name that is taken.
fn move_error(e: u32) -> u32 {
    if matches!(e, 5 | 80 | 183) { 1083 } else { found(e) }
}

pub fn rename(sh: &mut Shell, s: &Simple) -> u32 {
    let (words, switches) = words(sh, &s.args);
    let [from, to] = words.as_slice() else { return syntax() };
    // The new name has no path: it stays in its directory.
    if to.contains(['\\', ':']) || !sh.win && !switches.is_empty() {
        return syntax();
    }
    let dir = parent(from);
    // (a directory is renamed by its name only)
    let files = match find(from, if has_wildcards(from) { 0 } else { FILE_DIRECTORY | FILE_HIDDEN | FILE_SYSTEM }) {
        Ok(f) => f,
        Err(e) => {
            sys_error(found(e));
            return 1;
        }
    };
    let mut rc = 0;
    for f in files {
        if crate::brk::hit() {
            break;
        }
        let Some(name) = edited(&f.name, to) else { return syntax() };
        let r = unsafe { DosMove(cstr(&alloc::format!("{dir}{}", f.name)).as_ptr(), cstr(&alloc::format!("{dir}{name}")).as_ptr()) };
        if r != 0 {
            sys_error(move_error(r));
            rc = 1;
        }
    }
    rc
}

/// MOVE files target: to a directory or a new name on the same drive.
pub fn move_files(sh: &mut Shell, s: &Simple) -> u32 {
    let (words, switches) = words(sh, &s.args);
    if switches.iter().any(|w| w == "?") {
        show_msg(3166, &[], "MOVE [drive][path1] filename1 [path2] filename2");
        return 0;
    }
    let (from, to) = match words.as_slice() {
        [f] => (f.clone(), String::from(".")),
        [f, t] => (f.clone(), t.clone()),
        _ => return syntax(),
    };
    let dir = parent(&from);
    let files = match find(&from, if has_wildcards(&from) { 0 } else { FILE_DIRECTORY | FILE_HIDDEN | FILE_SYSTEM }) {
        Ok(f) => f,
        Err(e) => {
            sys_error(found(e));
            return 1;
        }
    };
    let into = !has_wildcards(&to) && is_dir(&to);
    let (tdir, pattern) = split_path(&to);
    let (mut n, mut rc) = (0, 0);
    for f in files {
        if crate::brk::hit() {
            break;
        }
        let target = if into {
            if to.ends_with(':') { alloc::format!("{to}{}", f.name) } else { in_dir(&to, &f.name) }
        } else {
            let Some(name) = edited(&f.name, &pattern) else { return syntax() };
            alloc::format!("{tdir}{name}")
        };
        let from = alloc::format!("{dir}{}", f.name);
        if has_wildcards(&words[0]) {
            outln(&from);
        }
        let mut r = unsafe { DosMove(cstr(&from).as_ptr(), cstr(&target).as_ptr()) };
        if matches!(r, 5 | 80) && sh.win && switches.iter().any(|w| w == "Y") && copy_file(&from, &target, false).is_ok() {
            r = unsafe { DosDelete(cstr(&from).as_ptr()) };
        }
        if r == 0 {
            n += 1;
        } else {
            rc = move_error(r);
            sys_error(rc);
        }
    }
    outln(&alloc::format!("{n:>9} file(s) moved."));
    rc
}

// ---- DEL ----

/// Ask about a file or directory: is the answer yes?
fn yes(question: &str) -> bool {
    out(question);
    match read_line() {
        Some(a) => {
            if !at_keyboard() {
                outln(&a);
            }
            a.trim().eq_ignore_ascii_case("y")
        }
        None => {
            if !crate::brk::hit() {
                outln("");
            }
            false
        }
    }
}

/// An error about one of several names.
fn about(e: u32, name: &str, several: bool) {
    sys_error(e);
    if several {
        err_msg(1249, &[name], &alloc::format!("An error occurred while processing {name}."));
    }
}

/// DEL/ERASE [/P] [/N] [/F]: /P asks about each file, /N does not ask
/// before removing every file of a directory, /F frees the files at once
/// (DosForceDelete) instead of keeping them for UNDELETE in DELDIR.
pub fn del(sh: &mut Shell, s: &Simple) -> u32 {
    let (words, switches) = words(sh, &s.args);
    if words.is_empty() || !sh.win && switches.iter().any(|w| !matches!(w.as_str(), "P" | "N" | "F")) {
        return syntax();
    }
    let sw = |c: &str| switches.iter().any(|w| w == c);
    let (ask_each, force) = (sw("P"), sw("F"));
    let no_ask = sw("N") || sh.win && sw("Q");
    let several = words.len() + switches.len() > 1;
    let mut rc = 0;
    let mut told = false;
    for w in &words {
        if crate::brk::hit() {
            break;
        }
        let spec = if !has_wildcards(w) && is_dir(w) { if w.ends_with(':') { alloc::format!("{w}*") } else { in_dir(w, "*") } } else { w.clone() };
        let (dir, name) = split_path(&spec);
        let mut error = |e: u32, path: Option<&str>| {
            if core::mem::replace(&mut told, true) {
                err_out("\r\n");
            }
            if let Some(p) = path {
                err_out(&alloc::format!("{p}\r\n"));
                sys_error(e);
            } else {
                about(e, w, several);
            }
            rc = 1;
        };
        let all = name == "*" || name == "*.*";
        if all && !no_ask && !ask_each && (dir.is_empty() || is_dir(&dir)) && !yes(&alloc::format!("{}, Are you sure (Y/N)? ", full_path(&spec).to_ascii_uppercase())) {
            continue;
        }
        let files = match find(&spec, 0) {
            Ok(f) => f,
            Err(_) if name == "*" && is_dir(w) => Vec::new(),
            Err(e) => {
                error(found(e), None);
                continue;
            }
        };
        for f in files {
            if crate::brk::hit() {
                return 1;
            }
            let path = alloc::format!("{dir}{}", f.name);
            if ask_each && !yes(&alloc::format!("{}, Delete (Y/N)? ", full_path(&path))) {
                continue;
            }
            let c = cstr(&path);
            let r = unsafe { if force { DosForceDelete(c.as_ptr()) } else { DosDelete(c.as_ptr()) } };
            if r != 0 {
                error(r, Some(&full_path(&path)));
            }
        }
    }
    rc
}

// ---- TYPE ----

pub fn type_cmd(sh: &mut Shell, s: &Simple) -> u32 {
    let (words, switches) = words(sh, &s.args);
    if words.is_empty() || !sh.win && !switches.is_empty() {
        return syntax();
    }
    let several = words.len() > 1 || has_wildcards(&words[0]);
    let mut rc = 0;
    for w in &words {
        let files: Vec<String> = if has_wildcards(w) {
            match find(w, 0) {
                Ok(v) => v.into_iter().map(|f| alloc::format!("{}{}", parent(w), f.name)).collect(),
                Err(e) => {
                    about(found(e), w, words.len() > 1);
                    rc = 1;
                    continue;
                }
            }
        } else if several && !is_device(w) {
            // The name as it is on the disk.
            match find(w, FILE_HIDDEN | FILE_SYSTEM | FILE_DIRECTORY) {
                Ok(v) => v.into_iter().take(1).map(|f| alloc::format!("{}{}", parent(w), f.name)).collect(),
                Err(e) => {
                    about(found(e), w, true);
                    rc = 1;
                    continue;
                }
            }
        } else {
            alloc::vec![w.clone()]
        };
        for f in files {
            if crate::brk::hit() {
                return 1;
            }
            // (not into a file the output goes to)
            if several {
                err_out(&alloc::format!("\r\n{f}\r\n\r\n"));
            }
            if let Err(e) = type_file(&f) {
                about(e, &f, several);
                rc = 1;
            }
        }
    }
    rc
}

fn type_file(path: &str) -> Result<(), u32> {
    let (mut hf, mut act) = (0, 0);
    let rc = unsafe {
        DosOpen(cstr(path).as_ptr(), &mut hf, &mut act, 0, 0, OPEN_ACTION_OPEN_IF_EXISTS, OPEN_ACCESS_READONLY | OPEN_SHARE_DENYNONE, core::ptr::null_mut())
    };
    if rc != 0 {
        return Err(rc);
    }
    let mut buf = [0u8; 4096];
    let mut r = Ok(());
    loop {
        let mut n = 0;
        let rc = unsafe { DosRead(hf, buf.as_mut_ptr(), buf.len() as u32, &mut n) };
        if rc != 0 {
            r = Err(rc);
            break;
        }
        if n == 0 || crate::brk::hit() {
            break;
        }
        // Stop at Ctrl+Z, like the system's TYPE.
        let end = buf[..n as usize].iter().position(|&b| b == 0x1a).unwrap_or(n as usize);
        os2::write(&buf[..end]);
        if end < n as usize {
            break;
        }
    }
    unsafe { DosClose(hf) };
    r
}

// ---- MD, RD ----

pub fn make_dir(sh: &mut Shell, s: &Simple) -> u32 {
    // (MD\DIR: what is behind the word is the path)
    let words: Vec<String> = crate::wincmd::raw_words(&s.args).into_iter().map(|w| w.replace('"', "")).collect();
    if words.is_empty() || !sh.win && words.iter().any(|w| w.contains('/')) {
        return syntax();
    }
    let mut rc = 0;
    for w in words {
        let w = if sh.win { w.replace('/', "\\") } else { w };
        let d = w.trim_end_matches('\\');
        let d = if d.is_empty() || d.ends_with(':') { w.as_str() } else { d };
        // Windows' MD makes the directories above it too.
        if sh.win {
            for (i, _) in d.match_indices('\\').filter(|&(i, _)| i > 0 && !d[..i].ends_with([':', '\\'])) {
                if !exists(&d[..i]) {
                    unsafe { DosCreateDir(cstr(&d[..i]).as_ptr(), core::ptr::null_mut()) };
                }
            }
        }
        let r = if exists(d) { 80 } else { unsafe { DosCreateDir(cstr(d).as_ptr(), core::ptr::null_mut()) } };
        if r == 0 {
            continue;
        }
        match r {
            80 | 183 | 5 if exists(d) || d.ends_with('\\') => {
                sys_msg_err(1248, &[&w], &alloc::format!("{w} already exists as a subdirectory or file."));
            }
            19 | 21 | 15 | 112 | 206 => sys_error(r),
            _ => sys_error(82),
        }
        rc = 1;
    }
    rc
}

/// RD dir... [/S [/Q]] (rs2): /S removes the directory with all its files
/// and subdirectories (after asking, unless /Q).
pub fn remove_dir(sh: &mut Shell, s: &Simple) -> u32 {
    let (dirs, switches) = words(sh, &s.args);
    let sw = |c: &str| switches.iter().any(|w| w == c);
    if dirs.is_empty() || switches.iter().any(|w| !matches!(w.as_str(), "S" | "Q")) {
        return syntax();
    }
    let mut rc = 0;
    for d in dirs {
        let d = d.trim_end_matches('\\');
        if sw("S") && is_dir(d) {
            if !sw("Q") && !yes(&alloc::format!("{d}, Are you sure (Y/N)? ")) {
                continue;
            }
            if let Err(e) = remove_tree(d) {
                if crate::brk::hit() {
                    return 1;
                }
                sys_error(e);
                rc = 1;
            }
            continue;
        }
        let r = unsafe { DosDeleteDir(cstr(d).as_ptr()) };
        if r != 0 {
            sys_error(if r == 5 { 16 } else { r });
            rc = 1;
        }
    }
    rc
}

/// Delete directory `d` and everything in it (read-only, hidden and
/// system files too).
fn remove_tree(d: &str) -> Result<(), u32> {
    // Hidden, system and directories.
    let all = FILE_HIDDEN | FILE_SYSTEM | FILE_DIRECTORY | FILE_READONLY | FILE_ARCHIVED;
    for f in find(&alloc::format!("{d}\\*"), all).unwrap_or_default() {
        if f.name == "." || f.name == ".." {
            continue;
        }
        if crate::brk::hit() {
            return Err(ERROR_INTERRUPT);
        }
        let p = alloc::format!("{d}\\{}", f.name);
        if f.attr & FILE_DIRECTORY != 0 {
            remove_tree(&p)?;
            continue;
        }
        let c = cstr(&p);
        let mut r = unsafe { DosDelete(c.as_ptr()) };
        if r == 5 && f.attr & (FILE_READONLY | FILE_HIDDEN | FILE_SYSTEM) != 0 {
            // FILESTATUS3 with the attributes cleared.
            let mut fs = [0u8; 24];
            if unsafe { DosQueryPathInfo(c.as_ptr(), 1, fs.as_mut_ptr(), 24) } == 0 {
                fs[20..24].copy_from_slice(&0u32.to_le_bytes());
                unsafe { DosSetPathInfo(c.as_ptr(), 1, fs.as_ptr(), 24, 0) };
            }
            r = unsafe { DosDelete(c.as_ptr()) };
        }
        if r != 0 {
            return Err(r);
        }
    }
    let c = cstr(d);
    match unsafe { DosDeleteDir(c.as_ptr()) } {
        0 => Ok(()),
        r => Err(r),
    }
}
