//! XDR's datatypes (urn:schemas-microsoft-com:datatypes): which values
//! each takes, a node's dataType (its dt:dt attribute or its schema's
//! declaration) and nodeTypedValue as a VARIANT of that type.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use crate::com::*;
use crate::dom::*;
use crate::schema::{self, DT_NS};

const TYPES: [&str; 35] = [
    "string", "number", "int", "float", "fixed.14.4", "boolean", "dateTime", "dateTime.tz", "date", "time", "time.tz", "i1", "i2", "i4", "i8", "ui1", "ui2",
    "ui4", "ui8", "r4", "r8", "uuid", "uri", "bin.hex", "bin.base64", "char", "id", "idref", "idrefs", "entity", "entities", "nmtoken", "nmtokens",
    "notation", "enumeration",
];

pub fn known(t: &str) -> bool {
    TYPES.contains(&t)
}

fn int(v: &str) -> Option<i128> {
    let s = v.strip_prefix('+').unwrap_or(v);
    let digits = s.strip_prefix('-').unwrap_or(s);
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) || digits.len() > 30 {
        return None;
    }
    s.parse().ok()
}

fn float(v: &str) -> Option<f64> {
    if v.is_empty() || !v.bytes().all(|b| b.is_ascii_digit() || matches!(b, b'+' | b'-' | b'.' | b'e' | b'E')) || !v.bytes().any(|b| b.is_ascii_digit()) {
        return None;
    }
    v.parse().ok()
}

fn digits(s: &str, n: usize) -> Option<u32> {
    if s.len() == n && s.bytes().all(|b| b.is_ascii_digit()) { s.parse().ok() } else { None }
}

/// (year, month, day) of YYYY-MM-DD.
fn date(s: &str) -> Option<(i64, u32, u32)> {
    let neg = s.starts_with('-');
    let s = s.strip_prefix('-').unwrap_or(s);
    let mut it = s.splitn(3, '-');
    let (y, m, d) = (it.next()?, it.next()?, it.next()?);
    if y.len() < 4 || !y.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let y: i64 = y.parse().ok()?;
    let (m, d) = (digits(m, 2)?, digits(d, 2)?);
    let leap = y % 4 == 0 && (y % 100 != 0 || y % 400 == 0);
    let days = [31, if leap { 29 } else { 28 }, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31];
    if !(1..=12).contains(&m) || d == 0 || d > days[m as usize - 1] {
        return None;
    }
    Some((if neg { -y } else { y }, m, d))
}

/// Seconds into the day of hh:mm[:ss[.fff]], a time zone allowed after.
fn time(s: &str) -> Option<f64> {
    let s = s.strip_suffix('Z').unwrap_or(s);
    let s = match s.rfind(['+', '-']) {
        Some(i) if i >= 5 => {
            let z = &s[i + 1..];
            let (h, m) = z.split_once(':')?;
            digits(h, 2).filter(|&h| h <= 14)?;
            digits(m, 2).filter(|&m| m < 60)?;
            &s[..i]
        }
        _ => s,
    };
    let mut it = s.splitn(3, ':');
    let h = digits(it.next()?, 2)?;
    let m = digits(it.next()?, 2)?;
    let mut sec = 0.0;
    if let Some(x) = it.next() {
        let (whole, frac) = x.split_once('.').unwrap_or((x, ""));
        sec = digits(whole, 2)? as f64;
        if !frac.is_empty() {
            if !frac.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            sec += format!("0.{frac}").parse::<f64>().ok()?;
        }
    }
    if h > 24 || m > 59 || sec >= 61.0 {
        return None;
    }
    Some(h as f64 * 3600.0 + m as f64 * 60.0 + sec)
}

/// Days from 1970-01-01.
fn days(y: i64, m: u32, d: u32) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (m as i64 + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d as i64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

fn civil(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (yoe + era * 400 + if m <= 2 { 1 } else { 0 }, m, d)
}

/// An OLE date (days from 1899-12-30) of a date, time or both.
fn ole_date(t: &str, v: &str) -> Option<f64> {
    let base = days(1899, 12, 30);
    match t {
        "date" => {
            let (y, m, d) = date(v)?;
            Some((days(y, m, d) - base) as f64)
        }
        "time" | "time.tz" => Some(time(v)? / 86400.0),
        _ => {
            let (dp, tp) = v.split_once('T').unwrap_or((v, ""));
            let (y, m, d) = date(dp)?;
            let secs = if tp.is_empty() { 0.0 } else { time(tp)? };
            Some((days(y, m, d) - base) as f64 + secs / 86400.0)
        }
    }
}

fn hexval(b: u8) -> Option<u8> {
    (b as char).to_digit(16).map(|v| v as u8)
}

fn unhex(v: &str) -> Option<Vec<u8>> {
    let b = v.as_bytes();
    if b.len() % 2 != 0 {
        return None;
    }
    b.chunks(2).map(|p| Some(hexval(p[0])? << 4 | hexval(p[1])?)).collect()
}

const B64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

fn unbase64(v: &str) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    let mut acc = 0u32;
    let mut bits = 0;
    let mut pad = false;
    for c in v.bytes() {
        if c.is_ascii_whitespace() {
            continue;
        }
        if c == b'=' {
            pad = true;
            continue;
        }
        if pad {
            return None;
        }
        let x = B64.iter().position(|&b| b == c)? as u32;
        acc = acc << 6 | x;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
        }
    }
    Some(out)
}

fn base64(b: &[u8]) -> String {
    let mut s = String::new();
    for ch in b.chunks(3) {
        let n = (ch[0] as u32) << 16 | (*ch.get(1).unwrap_or(&0) as u32) << 8 | *ch.get(2).unwrap_or(&0) as u32;
        for k in 0..4 {
            if k <= ch.len() {
                s.push(B64[(n >> (18 - 6 * k) & 63) as usize] as char);
            } else {
                s.push('=');
            }
        }
    }
    s
}

fn fixed(v: &str) -> Option<i64> {
    let s = v.strip_prefix('+').unwrap_or(v);
    let (neg, s) = match s.strip_prefix('-') {
        Some(r) => (true, r),
        None => (false, s),
    };
    let (w, f) = s.split_once('.').unwrap_or((s, ""));
    if w.is_empty() && f.is_empty() || w.len() > 14 || f.len() > 4 || !w.bytes().chain(f.bytes()).all(|b| b.is_ascii_digit()) {
        return None;
    }
    let mut n: i64 = if w.is_empty() { 0 } else { w.parse().ok()? };
    let mut fr = String::from(f);
    while fr.len() < 4 {
        fr.push('0');
    }
    n = n * 10000 + fr.parse::<i64>().ok()?;
    Some(if neg { -n } else { n })
}

fn uuid(v: &str) -> bool {
    let p: Vec<&str> = v.split('-').collect();
    p.len() == 5 && p.iter().zip([8, 4, 4, 4, 12]).all(|(s, n)| s.len() == n && s.bytes().all(|b| b.is_ascii_hexdigit()))
}

/// Does `v` hold a value of type `t`?
pub fn valid(t: &str, v: &str) -> bool {
    let w = v.trim();
    let r = |lo: i128, hi: i128| int(w).is_some_and(|n| (lo..=hi).contains(&n));
    match t {
        "int" | "i4" => r(i32::MIN as i128, i32::MAX as i128),
        "i1" => r(-128, 127),
        "i2" => r(-32768, 32767),
        "i8" => r(i64::MIN as i128, i64::MAX as i128),
        "ui1" => r(0, 255),
        "ui2" => r(0, 65535),
        "ui4" => r(0, u32::MAX as i128),
        "ui8" => r(0, u64::MAX as i128),
        "number" | "float" | "r8" => float(w).is_some(),
        "r4" => float(w).is_some_and(|f| f.abs() <= f32::MAX as f64),
        "fixed.14.4" => fixed(w).is_some(),
        "boolean" => matches!(w, "0" | "1" | "true" | "false"),
        "date" => date(w).is_some(),
        "time" | "time.tz" => time(w).is_some(),
        "dateTime" | "dateTime.tz" => ole_date(t, w).is_some(),
        "uuid" => uuid(w),
        "char" => v.chars().count() == 1,
        "bin.hex" => unhex(w).is_some(),
        "bin.base64" => unbase64(w).is_some(),
        "id" | "idref" | "entity" | "notation" => schema::is_name(w),
        "idrefs" | "entities" | "nmtokens" => !w.is_empty(),
        "nmtoken" => !w.is_empty() && !w.contains(' '),
        _ => true,
    }
}

/// A node's datatype: its dt:dt attribute's, else its declaration's.
pub fn data_type(d: &Doc, n: usize) -> Option<String> {
    match d.kind(n) {
        ELEMENT => {
            let a = d.attr_ns(n, "dt", DT_NS);
            if a != NONE {
                return Some(d.nodes[a].value.clone());
            }
            let (s, i) = schema::decl_of(d, n)?;
            let t = &s.elems[i].dt;
            if t.is_empty() { None } else { Some(t.clone()) }
        }
        ATTRIBUTE => {
            let (_, def) = schema::att_of(d, n)?;
            let t = def.ty.name();
            if t.is_empty() { None } else { Some(t.into()) }
        }
        _ => None,
    }
}

/// An XDR declaration's node (definition): (its schema document, node).
pub fn definition(d: &Doc, n: usize) -> Option<(*mut Doc, usize)> {
    match d.kind(n) {
        ELEMENT => {
            let (s, i) = schema::decl_of(d, n)?;
            if s.xdr { Some((s.doc, s.elems[i].node)) } else { None }
        }
        ATTRIBUTE => {
            let (s, def) = schema::att_of(d, n)?;
            if s.xdr && def.node != NONE { Some((s.doc, def.node)) } else { None }
        }
        _ => None,
    }
}

fn bad(t: &str, v: &str) -> String {
    format!("Error parsing '{v}' as {t} datatype.")
}

fn bytes_var(b: &[u8]) -> Variant {
    let sa = unsafe { SafeArrayCreateVector(VT_UI1, 0, b.len() as u32) };
    if sa != 0 && !b.is_empty() {
        let data = unsafe { *(sa as *const u32).add(3) } as *mut u8;
        unsafe { core::ptr::copy_nonoverlapping(b.as_ptr(), data, b.len()) };
    }
    Variant { vt: VT_ARRAY | VT_UI1, lo: sa, ..Default::default() }
}

fn f64_var(vt: u16, f: f64) -> Variant {
    let b = f.to_bits();
    Variant { vt, lo: b as u32, hi: (b >> 32) as u32, ..Default::default() }
}

/// nodeTypedValue: `v` as a VARIANT of type `t`.
pub fn typed(t: &str, v: &str) -> Result<Variant, String> {
    if !valid(t, v) {
        return Err(bad(t, v));
    }
    let w = v.trim();
    let n = || int(w).unwrap_or(0);
    let var = |vt: u16, lo: u32, hi: u32| Variant { vt, lo, hi, ..Default::default() };
    Ok(match t {
        "int" | "i4" => var(VT_I4, n() as i32 as u32, 0),
        "i1" => var(16, n() as i8 as u8 as u32, 0),
        "i2" => var(2, n() as i16 as u16 as u32, 0),
        "i8" | "ui8" => {
            let x = n() as i64 as u64;
            var(if t == "i8" { 20 } else { 21 }, x as u32, (x >> 32) as u32)
        }
        "ui1" => var(VT_UI1, n() as u32, 0),
        "ui2" => var(18, n() as u32, 0),
        "ui4" => var(19, n() as u32, 0),
        "float" | "r8" => f64_var(5, float(w).unwrap_or(0.0)),
        "r4" => var(4, (float(w).unwrap_or(0.0) as f32).to_bits(), 0),
        "fixed.14.4" => {
            let x = fixed(w).unwrap_or(0) as u64;
            var(6, x as u32, (x >> 32) as u32)
        }
        "boolean" => var(VT_BOOL, if matches!(w, "1" | "true") { 0xFFFF } else { 0 }, 0),
        "date" | "time" | "time.tz" | "dateTime" | "dateTime.tz" => f64_var(7, ole_date(t, w).unwrap_or(0.0)),
        "char" => var(18, v.chars().next().map(|c| c as u32).unwrap_or(0), 0),
        "bin.hex" => bytes_var(&unhex(w).unwrap_or_default()),
        "bin.base64" => bytes_var(&unbase64(w).unwrap_or_default()),
        _ => Variant::str(v),
    })
}

fn two(n: u32) -> String {
    format!("{n:02}")
}

/// An OLE date as type `t` writes it.
fn date_text(t: &str, f: f64) -> String {
    let base = days(1899, 12, 30);
    let di = f as i64;
    let day = (if (di as f64) > f { di - 1 } else { di }) as f64;
    let mut secs = ((f - day) * 86400.0 + 0.5) as i64;
    let mut dn = base + day as i64;
    if secs >= 86400 {
        secs -= 86400;
        dn += 1;
    }
    let (y, m, d) = civil(dn);
    let date = format!("{y:04}-{}-{}", two(m), two(d));
    let time = format!("{}:{}:{}", two((secs / 3600) as u32), two((secs / 60 % 60) as u32), two((secs % 60) as u32));
    match t {
        "date" => date,
        "time" | "time.tz" => time,
        _ => format!("{date}T{time}"),
    }
}

/// put_nodeTypedValue: the text a VARIANT stands for as type `t`.
pub fn text_of(t: &str, v: &Variant) -> Result<String, String> {
    let v = v.deref();
    let s = match t {
        "boolean" => String::from(if v.to_bool().ok_or_else(|| bad(t, "?"))? { "1" } else { "0" }),
        "date" | "time" | "time.tz" | "dateTime" | "dateTime.tz" if v.vt == 7 => date_text(t, f64::from_bits(v.lo as u64 | (v.hi as u64) << 32)),
        "bin.hex" | "bin.base64" if v.vt == VT_ARRAY | VT_UI1 && v.lo != 0 => {
            let sa = v.lo as *const u32;
            let (data, count) = unsafe { (*sa.add(3), *sa.add(4)) };
            let b = unsafe { core::slice::from_raw_parts(data as *const u8, count as usize) };
            if t == "bin.hex" { b.iter().map(|x| format!("{x:02x}")).collect() } else { base64(b) }
        }
        _ => v.to_string().ok_or_else(|| bad(t, "?"))?,
    };
    if !valid(t, &s) {
        return Err(bad(t, &s));
    }
    Ok(s)
}

/// put_dataType on an element: its dt:dt attribute (and xmlns:dt).
pub fn set_type(d: &mut Doc, e: usize, t: &str) -> Result<(), String> {
    if !known(t) {
        return Err(format!("Type '{t}' is not supported."));
    }
    if d.kind(e) != ELEMENT {
        return Ok(());
    }
    let v = d.text(e);
    if !valid(t, &v) {
        return Err(bad(t, &v));
    }
    if d.lookup_ns(e, "dt").as_deref() != Some(DT_NS) {
        d.set_attr(e, "xmlns:dt", DT_NS);
    }
    let a = d.set_attr(e, "dt:dt", t);
    d.nodes[a].ns = DT_NS.into();
    Ok(())
}
