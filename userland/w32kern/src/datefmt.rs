//! Dates and times as text in the locale's formats (US English, the only
//! locale here: text.rs's locale_info): GetDateFormat, GetTimeFormat, and
//! the Gregorian calendar's information (GetCalendarInfo,
//! EnumCalendarInfo). Delphi's SysUtils imports them all; DateTimePicker
//! style controls and C runtimes format with them. Numbers and amounts
//! of money are formatted here too (GetNumberFormat, GetCurrencyFormat).
//!
//! Pictures as Windows takes them: `d dd ddd dddd`, `M MM MMM MMMM`,
//! `y yy yyyy`, `g gg` (the era), `h hh H HH m mm s ss t tt`, text in
//! single quotes (`''` for a quote), anything else as it is.

use alloc::vec::Vec;

use crate::text::{from_wide, locale_info, to_wide, DAYS, MONTHS};
use crate::time::{days_from_civil, local_now, SystemTime};
use crate::{err, fail, FALSE, TRUE};

const DATE_SHORTDATE: u32 = 1;
const DATE_LONGDATE: u32 = 2;
const DATE_YEARMONTH: u32 = 8;
const TIME_NOMINUTESORSECONDS: u32 = 1;
const TIME_NOSECONDS: u32 = 2;
const TIME_NOTIMEMARKER: u32 = 4;
const TIME_FORCE24HOURFORMAT: u32 = 8;
const LOCALE_NOUSEROVERRIDE: u32 = 0x8000_0000;
const LOCALE_USE_CP_ACP: u32 = 0x4000_0000;

const ERA: &[u8] = b"A.D.";

/// A piece of a picture: a run of one letter, or text.
enum Part {
    Field(u8, usize),
    Text(Vec<u8>),
}

fn parse(pic: &[u8], letters: &[u8]) -> Vec<Part> {
    let mut out: Vec<Part> = Vec::new();
    let text = |out: &mut Vec<Part>, c: u8| match out.last_mut() {
        Some(Part::Text(t)) => t.push(c),
        _ => out.push(Part::Text(alloc::vec![c])),
    };
    let mut i = 0;
    while i < pic.len() {
        let c = pic[i];
        if c == b'\'' {
            i += 1;
            while i < pic.len() {
                if pic[i] == b'\'' {
                    if pic.get(i + 1) == Some(&b'\'') {
                        text(&mut out, b'\'');
                        i += 2;
                        continue;
                    }
                    break;
                }
                text(&mut out, pic[i]);
                i += 1;
            }
            i += 1;
        } else if letters.contains(&c) {
            let n = pic[i..].iter().take_while(|&&x| x == c).count();
            out.push(Part::Field(c, n));
            i += n;
        } else {
            text(&mut out, c);
            i += 1;
        }
    }
    out
}

fn num(out: &mut Vec<u8>, v: u32, width: usize) {
    let s = alloc::format!("{v:0width$}");
    out.extend_from_slice(s.as_bytes());
}

/// Sunday 0 (SYSTEMTIME's wDayOfWeek) of a date.
fn weekday(st: &SystemTime) -> usize {
    // 1601-01-01 was a Monday.
    ((days_from_civil(st.year as i64, st.month as i64, st.day as i64) + 1).rem_euclid(7)) as usize
}

fn day_name(st: &SystemTime) -> &'static str {
    // DAYS is Monday first.
    DAYS[(weekday(st) + 6) % 7]
}

fn valid_date(st: &SystemTime) -> bool {
    let leap = st.year % 4 == 0 && (st.year % 100 != 0 || st.year % 400 == 0);
    let days = [31, if leap { 29 } else { 28 }, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31];
    (1601..=30827).contains(&st.year) && (1..=12).contains(&st.month) && st.day >= 1 && st.day <= days[st.month as usize - 1]
}

fn format_date(st: &SystemTime, pic: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    for p in parse(pic, b"dMyg") {
        match p {
            Part::Text(t) => out.extend_from_slice(&t),
            Part::Field(b'd', 1) => num(&mut out, st.day as u32, 1),
            Part::Field(b'd', 2) => num(&mut out, st.day as u32, 2),
            Part::Field(b'd', 3) => out.extend_from_slice(&day_name(st).as_bytes()[..3]),
            Part::Field(b'd', _) => out.extend_from_slice(day_name(st).as_bytes()),
            Part::Field(b'M', 1) => num(&mut out, st.month as u32, 1),
            Part::Field(b'M', 2) => num(&mut out, st.month as u32, 2),
            Part::Field(b'M', 3) => out.extend_from_slice(&MONTHS[st.month as usize - 1].as_bytes()[..3]),
            Part::Field(b'M', _) => out.extend_from_slice(MONTHS[st.month as usize - 1].as_bytes()),
            Part::Field(b'y', 1) => num(&mut out, st.year as u32 % 10, 1),
            Part::Field(b'y', 2) => num(&mut out, st.year as u32 % 100, 2),
            Part::Field(b'y', _) => num(&mut out, st.year as u32, 1),
            Part::Field(_, _) => out.extend_from_slice(ERA),
        }
    }
    out
}

fn format_time(st: &SystemTime, pic: &[u8], flags: u32) -> Vec<u8> {
    let mut parts = parse(pic, b"hHmst");
    // A field left out takes the text before it along (its separator).
    let drop = |c: u8| match c {
        b'm' => flags & TIME_NOMINUTESORSECONDS != 0,
        b's' => flags & (TIME_NOMINUTESORSECONDS | TIME_NOSECONDS) != 0,
        b't' => flags & TIME_NOTIMEMARKER != 0,
        _ => false,
    };
    let mut i = 0;
    while i < parts.len() {
        if let Part::Field(c, _) = parts[i] {
            if drop(c) {
                parts.remove(i);
                if i > 0 && matches!(parts[i - 1], Part::Text(_)) {
                    parts.remove(i - 1);
                    i -= 1;
                }
                continue;
            }
        }
        i += 1;
    }
    // A picture that starts with a dropped field leaves its text after.
    if matches!(parts.first(), Some(Part::Text(_))) && pic.first().is_some_and(|&c| drop(c)) {
        parts.remove(0);
    }
    let marker = locale_info(if st.hour < 12 { 0x28 } else { 0x29 }).unwrap_or_default();
    let h12 = if st.hour % 12 == 0 { 12 } else { st.hour as u32 % 12 };
    let mut out = Vec::new();
    for p in parts {
        match p {
            Part::Text(t) => out.extend_from_slice(&t),
            Part::Field(b'h', n) if flags & TIME_FORCE24HOURFORMAT == 0 => num(&mut out, h12, n.min(2)),
            Part::Field(b'h' | b'H', n) => num(&mut out, st.hour as u32, n.min(2)),
            Part::Field(b'm', n) => num(&mut out, st.minute as u32, n.min(2)),
            Part::Field(b's', n) => num(&mut out, st.second as u32, n.min(2)),
            Part::Field(_, 1) => out.extend_from_slice(&marker[..marker.len().min(1)]),
            Part::Field(_, _) => out.extend_from_slice(&marker),
        }
    }
    out
}

/// The text of a date, or the Windows error.
unsafe fn date_text(flags: u32, date: *const SystemTime, pic: Option<Vec<u8>>) -> Result<Vec<u8>, u32> {
    let st = if date.is_null() { local_now() } else { unsafe { *date } };
    if !valid_date(&st) {
        return Err(err::INVALID_PARAMETER);
    }
    let flags = flags & !(LOCALE_NOUSEROVERRIDE | LOCALE_USE_CP_ACP);
    let pic = match pic {
        Some(_) if flags & (DATE_SHORTDATE | DATE_LONGDATE | DATE_YEARMONTH) != 0 => return Err(err::INVALID_FLAGS),
        Some(p) => p,
        None if flags & DATE_LONGDATE != 0 => locale_info(0x20).unwrap_or_default(),
        None if flags & DATE_YEARMONTH != 0 => locale_info(0x1006).unwrap_or_default(),
        None => locale_info(0x1f).unwrap_or_default(),
    };
    Ok(format_date(&st, &pic))
}

unsafe fn time_text(flags: u32, time: *const SystemTime, pic: Option<Vec<u8>>) -> Result<Vec<u8>, u32> {
    let st = if time.is_null() { local_now() } else { unsafe { *time } };
    if st.hour > 23 || st.minute > 59 || st.second > 59 || st.ms > 999 {
        return Err(err::INVALID_PARAMETER);
    }
    let pic = pic.unwrap_or_else(|| locale_info(0x1003).unwrap_or_default());
    Ok(format_time(&st, &pic, flags))
}

/// Copy a result as GetDateFormat does: the characters written with the
/// NUL, the size needed when `size` is 0.
unsafe fn give_a(r: Result<Vec<u8>, u32>, buf: *mut u8, size: i32) -> i32 {
    let s = match r {
        Ok(s) => s,
        Err(e) => return fail(e, 0),
    };
    if size == 0 {
        return s.len() as i32 + 1;
    }
    if size < 0 || (size as usize) < s.len() + 1 || buf.is_null() {
        return fail(err::INSUFFICIENT_BUFFER, 0);
    }
    unsafe { crate::put_str(&s, buf, size as u32) as i32 + 1 }
}

unsafe fn give_w(r: Result<Vec<u8>, u32>, buf: *mut u16, size: i32) -> i32 {
    let s = match r {
        Ok(s) => to_wide(&s),
        Err(e) => return fail(e, 0),
    };
    if size == 0 {
        return s.len() as i32 + 1;
    }
    if size < 0 || (size as usize) < s.len() + 1 || buf.is_null() {
        return fail(err::INSUFFICIENT_BUFFER, 0);
    }
    unsafe { crate::put_wstr(&s, buf, size as u32) as i32 + 1 }
}

fn pic_a(p: *const u8) -> Option<Vec<u8>> {
    (!p.is_null()).then(|| unsafe { crate::cstr(p) }.to_vec())
}

fn pic_w(p: *const u16) -> Option<Vec<u8>> {
    (!p.is_null()).then(|| from_wide(unsafe { crate::wstr(p) }))
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetDateFormatA(_lcid: u32, flags: u32, date: *const SystemTime, pic: *const u8, buf: *mut u8, size: i32) -> i32 {
    let r = unsafe { date_text(flags, date, pic_a(pic)) };
    trace_fmt("GetDateFormat", flags, pic_a(pic), &r);
    unsafe { give_a(r, buf, size) }
}

/// W32FILE=1 logs each picture and its text.
fn trace_fmt(what: &str, flags: u32, pic: Option<Vec<u8>>, r: &Result<Vec<u8>, u32>) {
    if crate::file::file_trace() {
        let pic = pic.map(|p| alloc::string::String::from_utf8_lossy(&p).into_owned());
        let got = match r {
            Ok(s) => alloc::format!("\"{}\"", alloc::string::String::from_utf8_lossy(s)),
            Err(e) => alloc::format!("error {e}"),
        };
        crate::trace(alloc::format!("w32: {what} flags {flags:#x} {pic:?} -> {got}").as_bytes());
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetDateFormatW(_lcid: u32, flags: u32, date: *const SystemTime, pic: *const u16, buf: *mut u16, size: i32) -> i32 {
    unsafe { give_w(date_text(flags, date, pic_w(pic)), buf, size) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetTimeFormatA(_lcid: u32, flags: u32, time: *const SystemTime, pic: *const u8, buf: *mut u8, size: i32) -> i32 {
    let r = unsafe { time_text(flags, time, pic_a(pic)) };
    trace_fmt("GetTimeFormat", flags, pic_a(pic), &r);
    unsafe { give_a(r, buf, size) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetTimeFormatW(_lcid: u32, flags: u32, time: *const SystemTime, pic: *const u16, buf: *mut u16, size: i32) -> i32 {
    unsafe { give_w(time_text(flags, time, pic_w(pic)), buf, size) }
}

// ---- Numbers ----

/// NUMBERFMT, and what CURRENCYFMT has more.
struct NumFmt {
    digits: u32,
    leading_zero: bool,
    grouping: u32,
    decimal: Vec<u8>,
    thousand: Vec<u8>,
    negative: u32,
    positive: u32,
    symbol: Vec<u8>,
}

/// The locale's (US English), or the program's at `p`.
unsafe fn num_fmt(p: *const u32, currency: bool, wide: bool) -> NumFmt {
    if p.is_null() {
        return NumFmt {
            digits: 2,
            leading_zero: true,
            grouping: 3,
            decimal: b".".to_vec(),
            thousand: b",".to_vec(),
            negative: !currency as u32,
            positive: 0,
            symbol: b"$".to_vec(),
        };
    }
    let w = |i: usize| unsafe { p.add(i).read_unaligned() };
    // The strings are pointers: where they are depends on their width.
    let at = |off32: usize, off64: usize| if size_of::<usize>() == 8 { off64 } else { off32 };
    let s = |off: usize| {
        let v = unsafe { (p.byte_add(off) as *const usize).read_unaligned() };
        if wide { pic_w(v as *const u16) } else { pic_a(v as *const u8) }.unwrap_or_default()
    };
    NumFmt {
        digits: w(0),
        leading_zero: w(1) != 0,
        grouping: w(2),
        decimal: s(at(12, 16)),
        thousand: s(at(16, 24)),
        negative: w(at(20, 32) / 4),
        positive: if currency { w(at(24, 36) / 4) } else { 0 },
        symbol: if currency { s(at(28, 40)) } else { Vec::new() },
    }
}

/// A number's text ("-1234.567") with the format's digits (rounded) and
/// separators, without its sign; and whether it is below zero.
fn number(v: &[u8], f: &NumFmt) -> Option<(bool, Vec<u8>)> {
    let (neg, v) = match v.strip_prefix(b"-") {
        Some(r) => (true, r),
        None => (false, v),
    };
    let dot = v.iter().position(|&c| c == b'.').unwrap_or(v.len());
    let (int, frac) = (&v[..dot], v.get(dot + 1..).unwrap_or(b""));
    if int.is_empty() && frac.is_empty() || !int.iter().chain(frac).all(u8::is_ascii_digit) {
        return None;
    }
    let n = f.digits as usize;
    let mut d: Vec<u8> = int.iter().copied().skip_while(|&c| c == b'0').collect();
    let int_len = d.len();
    d.extend((0..n).map(|i| frac.get(i).copied().unwrap_or(b'0')));
    let mut int_len = int_len;
    if frac.get(n).is_some_and(|&c| c >= b'5') {
        let mut i = d.len();
        loop {
            if i == 0 {
                d.insert(0, b'1');
                int_len += 1;
                break;
            }
            i -= 1;
            if d[i] != b'9' {
                d[i] += 1;
                break;
            }
            d[i] = b'0';
        }
    }
    // Groups: 3 is 3;0 (repeated); 32 is 3;2;0; 30 is 3 once.
    let mut sizes: Vec<usize> = Vec::new();
    let mut g = f.grouping;
    while g != 0 {
        sizes.insert(0, (g % 10) as usize);
        g /= 10;
    }
    let repeat = sizes.last() != Some(&0);
    if !repeat {
        sizes.pop();
    }
    let mut cuts = Vec::new();
    let (mut at, mut k) = (int_len, 0);
    while let Some(&s) = sizes.get(k).or(if repeat { sizes.last() } else { None }) {
        if s == 0 || at <= s {
            break;
        }
        at -= s;
        cuts.push(at);
        k += 1;
    }
    let mut out = Vec::new();
    if int_len == 0 && (f.leading_zero || n == 0) {
        out.push(b'0');
    }
    for (i, &c) in d[..int_len].iter().enumerate() {
        if cuts.contains(&i) {
            out.extend_from_slice(&f.thousand);
        }
        out.push(c);
    }
    if n > 0 {
        out.extend_from_slice(&f.decimal);
        out.extend_from_slice(&d[int_len..]);
    }
    Some((neg && d.iter().any(|&c| c != b'0'), out))
}

/// `pattern`: n the number, $ the symbol, the rest as it is.
fn fill(pattern: &str, n: &[u8], symbol: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    for c in pattern.bytes() {
        match c {
            b'n' => out.extend_from_slice(n),
            b'$' => out.extend_from_slice(symbol),
            c => out.push(c),
        }
    }
    out
}

const NUMBER_NEGATIVE: [&str; 5] = ["(n)", "-n", "- n", "n-", "n -"];
const MONEY_POSITIVE: [&str; 4] = ["$n", "n$", "$ n", "n $"];
const MONEY_NEGATIVE: [&str; 16] = [
    "($n)", "-$n", "$-n", "$n-", "(n$)", "-n$", "n-$", "n$-", "-n $", "-$ n", "n $-", "$ n-", "$ -n", "n- $", "($ n)", "(n $)",
];

/// LOCALE_NOUSEROVERRIDE is the one flag; not with a format.
unsafe fn number_text(flags: u32, v: Option<Vec<u8>>, f: *const u32, currency: bool, wide: bool) -> Result<Vec<u8>, u32> {
    if !f.is_null() && flags != 0 {
        return Err(err::INVALID_FLAGS);
    }
    let f = unsafe { num_fmt(f, currency, wide) };
    if f.digits > 99 {
        return Err(err::INVALID_PARAMETER);
    }
    let (neg, n) = v.and_then(|v| number(&v, &f)).ok_or(err::INVALID_PARAMETER)?;
    let pat = match (currency, neg) {
        (false, false) => Some("n"),
        (false, true) => NUMBER_NEGATIVE.get(f.negative as usize).copied(),
        (true, false) => MONEY_POSITIVE.get(f.positive as usize).copied(),
        (true, true) => MONEY_NEGATIVE.get(f.negative as usize).copied(),
    };
    Ok(fill(pat.ok_or(err::INVALID_PARAMETER)?, &n, &f.symbol))
}

/// GetNumberFormat(lcid, flags, value, NUMBERFMT, buffer, size)
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetNumberFormatA(_lcid: u32, flags: u32, v: *const u8, f: *const u32, buf: *mut u8, size: i32) -> i32 {
    unsafe { give_a(number_text(flags, pic_a(v), f, false, false), buf, size) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetNumberFormatW(_lcid: u32, flags: u32, v: *const u16, f: *const u32, buf: *mut u16, size: i32) -> i32 {
    unsafe { give_w(number_text(flags, pic_w(v), f, false, true), buf, size) }
}

/// GetCurrencyFormat(lcid, flags, value, CURRENCYFMT, buffer, size)
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetCurrencyFormatA(_lcid: u32, flags: u32, v: *const u8, f: *const u32, buf: *mut u8, size: i32) -> i32 {
    unsafe { give_a(number_text(flags, pic_a(v), f, true, false), buf, size) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetCurrencyFormatW(_lcid: u32, flags: u32, v: *const u16, f: *const u32, buf: *mut u16, size: i32) -> i32 {
    unsafe { give_w(number_text(flags, pic_w(v), f, true, true), buf, size) }
}

// ---- The locale's pictures ----

/// The pictures Windows lists for US English.
const SHORT_DATES: [&[u8]; 7] = [b"M/d/yyyy", b"M/d/yy", b"MM/dd/yy", b"MM/dd/yyyy", b"yy/MM/dd", b"yyyy-MM-dd", b"dd-MMM-yy"];
const LONG_DATES: [&[u8]; 4] = [b"dddd, MMMM dd, yyyy", b"MMMM dd, yyyy", b"dddd, dd MMMM, yyyy", b"dd MMMM, yyyy"];
const YEAR_MONTHS: [&[u8]; 1] = [b"MMMM, yyyy"];
const TIMES: [&[u8]; 4] = [b"h:mm:ss tt", b"hh:mm:ss tt", b"H:mm:ss", b"HH:mm:ss"];

/// Call `f` with each picture until it answers FALSE.
fn each(f: usize, list: &[&[u8]], wide: bool) -> i32 {
    if f == 0 {
        return fail(err::INVALID_PARAMETER, FALSE);
    }
    for s in list {
        let mut z = s.to_vec();
        z.push(0);
        let w = to_wide(&z);
        let p = if wide { w.as_ptr() as usize } else { z.as_ptr() as usize };
        let f: unsafe extern "stdcall" fn(usize) -> i32 = unsafe { core::mem::transmute(f) };
        if unsafe { f(p) } == 0 {
            break;
        }
    }
    TRUE
}

fn dates(flags: u32) -> &'static [&'static [u8]] {
    match flags & (DATE_SHORTDATE | DATE_LONGDATE | DATE_YEARMONTH) {
        DATE_LONGDATE => &LONG_DATES,
        DATE_YEARMONTH => &YEAR_MONTHS,
        _ => &SHORT_DATES,
    }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn EnumDateFormatsA(f: usize, _lcid: u32, flags: u32) -> i32 {
    each(f, dates(flags), false)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn EnumDateFormatsW(f: usize, _lcid: u32, flags: u32) -> i32 {
    each(f, dates(flags), true)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn EnumTimeFormatsA(f: usize, _lcid: u32, _flags: u32) -> i32 {
    each(f, &TIMES, false)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn EnumTimeFormatsW(f: usize, _lcid: u32, _flags: u32) -> i32 {
    each(f, &TIMES, true)
}

/// SetThreadLocale: the one locale there is.
#[unsafe(no_mangle)]
pub extern "stdcall" fn SetThreadLocale(lcid: u32) -> i32 {
    let lang = lcid & 0x3ff;
    if lcid == 0x0409 || lcid == 0x0400 || lcid == 0x0800 || lcid == 0 || lang == 0x09 {
        TRUE
    } else {
        fail(err::INVALID_PARAMETER, FALSE)
    }
}

const CAL_GREGORIAN: u32 = 1;
const ENUM_ALL_CALENDARS: u32 = 0xffff_ffff;
const CAL_RETURN_NUMBER: u32 = 0x2000_0000;

/// A CAL_* item of the Gregorian calendar.
fn calendar_info(ty: u32) -> Option<Vec<u8>> {
    let ty = ty & 0xffff;
    let s: Vec<u8> = match ty {
        1 => b"1".to_vec(),                  // CAL_ICALINTVALUE
        2 => b"Gregorian Calendar".to_vec(), // CAL_SCALNAME
        3 => b"0".to_vec(),                  // CAL_IYEAROFFSETRANGE
        4 => ERA.to_vec(),                   // CAL_SERASTRING
        5 => locale_info(0x1f)?,             // CAL_SSHORTDATE
        6 => locale_info(0x20)?,             // CAL_SLONGDATE
        // CAL_SDAYNAME1..7, CAL_SABBREVDAYNAME1..7, CAL_SMONTHNAME1..12,
        // (13: empty), CAL_SABBREVMONTHNAME1..12 (and 13).
        7..=13 => locale_info(0x2a + ty - 7)?,
        14..=20 => locale_info(0x31 + ty - 14)?,
        21..=32 => locale_info(0x38 + ty - 21)?,
        33 | 46 => Vec::new(),
        34..=45 => locale_info(0x44 + ty - 34)?,
        0x2f => locale_info(0x1006)?,        // CAL_SYEARMONTH
        0x30 => b"2029".to_vec(),            // CAL_ITWODIGITYEARMAX
        _ => return None,
    };
    Some(s)
}

fn gregorian(cal: u32) -> bool {
    cal == CAL_GREGORIAN || cal == ENUM_ALL_CALENDARS
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetCalendarInfoA(_lcid: u32, cal: u32, ty: u32, buf: *mut u8, size: i32, value: *mut u32) -> i32 {
    let Some(s) = calendar_info(ty).filter(|_| cal == CAL_GREGORIAN) else { return fail(err::INVALID_PARAMETER, 0) };
    if ty & CAL_RETURN_NUMBER != 0 {
        let n = s.iter().take_while(|c| c.is_ascii_digit()).fold(0u32, |n, &c| n * 10 + (c - b'0') as u32);
        if !value.is_null() {
            unsafe { *value = n };
        }
        return 4;
    }
    unsafe { give_a(Ok(s), buf, size) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetCalendarInfoW(lcid: u32, cal: u32, ty: u32, buf: *mut u16, size: i32, value: *mut u32) -> i32 {
    let Some(s) = calendar_info(ty).filter(|_| cal == CAL_GREGORIAN) else { return fail(err::INVALID_PARAMETER, 0) };
    if ty & CAL_RETURN_NUMBER != 0 {
        return unsafe { GetCalendarInfoA(lcid, cal, ty, core::ptr::null_mut(), 0, value) };
    }
    unsafe { give_w(Ok(s), buf, size) }
}

type EnumA = unsafe extern "stdcall" fn(*const u8) -> i32;
type EnumW = unsafe extern "stdcall" fn(*const u16) -> i32;
type EnumExA = unsafe extern "stdcall" fn(*const u8, u32) -> i32;
type EnumExW = unsafe extern "stdcall" fn(*const u16, u32) -> i32;

/// EnumCalendarInfo's item for the one calendar, or the error.
fn enum_item(proc_: u32, cal: u32, ty: u32) -> Result<Vec<u8>, u32> {
    if proc_ == 0 {
        return Err(err::INVALID_PARAMETER);
    }
    if !gregorian(cal) {
        return Err(err::INVALID_PARAMETER);
    }
    calendar_info(ty).ok_or(err::INVALID_FLAGS)
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn EnumCalendarInfoA(proc_: usize, _lcid: u32, cal: u32, ty: u32) -> i32 {
    match enum_item(proc_ as u32, cal, ty) {
        Ok(s) => {
            let f: EnumA = unsafe { core::mem::transmute(proc_ as usize) };
            unsafe { f(crate::z(&s).as_ptr()) };
            TRUE
        }
        Err(e) => fail(e, FALSE),
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn EnumCalendarInfoW(proc_: usize, _lcid: u32, cal: u32, ty: u32) -> i32 {
    match enum_item(proc_ as u32, cal, ty) {
        Ok(s) => {
            let f: EnumW = unsafe { core::mem::transmute(proc_ as usize) };
            let mut w = to_wide(&s);
            w.push(0);
            unsafe { f(w.as_ptr()) };
            TRUE
        }
        Err(e) => fail(e, FALSE),
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn EnumCalendarInfoExA(proc_: usize, _lcid: u32, cal: u32, ty: u32) -> i32 {
    match enum_item(proc_ as u32, cal, ty) {
        Ok(s) => {
            let f: EnumExA = unsafe { core::mem::transmute(proc_ as usize) };
            unsafe { f(crate::z(&s).as_ptr(), CAL_GREGORIAN) };
            TRUE
        }
        Err(e) => fail(e, FALSE),
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn EnumCalendarInfoExW(proc_: usize, _lcid: u32, cal: u32, ty: u32) -> i32 {
    match enum_item(proc_ as u32, cal, ty) {
        Ok(s) => {
            let f: EnumExW = unsafe { core::mem::transmute(proc_ as usize) };
            let mut w = to_wide(&s);
            w.push(0);
            unsafe { f(w.as_ptr(), CAL_GREGORIAN) };
            TRUE
        }
        Err(e) => fail(e, FALSE),
    }
}
