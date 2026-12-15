//! Reading and changing the boot drive's CONFIG.SYS.

use alloc::vec::Vec;

/// The boot drive's CONFIG.SYS path ("C:\CONFIG.SYS"), NUL-terminated.
pub fn path() -> [u8; 14] {
    let mut d = 3u32;
    unsafe { crate::dos::DosQuerySysInfo(5, 5, &mut d, 4) };
    let mut p = *b"C:\\CONFIG.SYS\0";
    p[0] = b'A' + (d.clamp(1, 26) - 1) as u8;
    p
}

pub fn read() -> Option<Vec<u8>> {
    use crate::dos::*;
    let (mut hf, mut act) = (0u32, 0u32);
    if unsafe { DosOpen(path().as_ptr(), &mut hf, &mut act, 0, 0, 0x01, 0x40, core::ptr::null_mut()) } != 0 {
        return None;
    }
    let mut out = Vec::new();
    let mut buf = [0u8; 4096];
    loop {
        let mut got = 0;
        if unsafe { DosRead(hf, buf.as_mut_ptr(), buf.len() as u32, &mut got) } != 0 || got == 0 {
            break;
        }
        out.extend_from_slice(&buf[..got as usize]);
    }
    unsafe { DosClose(hf) };
    Some(out)
}

/// Replace the file; 0 or the error.
pub fn write(data: &[u8]) -> u32 {
    use crate::dos::*;
    let (mut hf, mut act) = (0u32, 0u32);
    let rc = unsafe { DosOpen(path().as_ptr(), &mut hf, &mut act, data.len() as u32, 0, 0x12, 0x21, core::ptr::null_mut()) };
    if rc != 0 {
        return rc;
    }
    let mut done = 0;
    let rc = unsafe { DosWrite(hf, data.as_ptr(), data.len() as u32, &mut done) };
    unsafe { DosClose(hf) };
    if rc != 0 {
        rc
    } else if done as usize != data.len() {
        112
    } else {
        0
    }
}

/// Whether `line` is the statement `key` ("POWERPLAN", "SET TZ": any case
/// and blanks); its value if so.
fn value_of<'a>(line: &'a [u8], key: &str) -> Option<&'a [u8]> {
    let eq = line.iter().position(|&b| b == b'=')?;
    let mut words = line[..eq].split(|b| b.is_ascii_whitespace()).filter(|w| !w.is_empty());
    let same = key.split(' ').all(|k| words.next().is_some_and(|w| w.eq_ignore_ascii_case(k.as_bytes())));
    (same && words.next().is_none()).then(|| line[eq + 1..].trim_ascii())
}

/// The value of the last statement `key` in CONFIG.SYS's text.
pub fn get(text: &[u8], key: &str) -> Option<Vec<u8>> {
    text.split(|&b| b == b'\n').rev().find_map(|l| value_of(l, key)).map(<[u8]>::to_vec)
}

/// CONFIG.SYS's text with the statement `key` set to `value`: any there are
/// replaced, the new one going where the first was, else at the end. None
/// takes them out.
pub fn with(text: &[u8], key: &str, value: Option<&[u8]>) -> Vec<u8> {
    let text = match text.iter().position(|&b| b == 0x1a) {
        Some(i) => &text[..i],
        None => text,
    };
    let mut stmt = value.map(|v| [key.as_bytes(), b"=", v, b"\r\n"].concat());
    let mut out = Vec::new();
    for line in text.split_inclusive(|&b| b == b'\n') {
        if value_of(line, key).is_some() {
            out.extend(stmt.take().unwrap_or_default());
        } else {
            out.extend_from_slice(line);
        }
    }
    if let Some(s) = stmt {
        if !out.is_empty() && !out.ends_with(b"\n") {
            out.extend_from_slice(b"\r\n");
        }
        out.extend(s);
    }
    out
}
