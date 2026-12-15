//! Dates and times as text in the locale's formats (US English, the only
//! locale here: text.rs's locale_info): GetDateFormat, GetTimeFormat, and
//! the Gregorian calendar's information (GetCalendarInfo,
//! EnumCalendarInfo). Delphi's SysUtils imports them all; DateTimePicker
//! style controls and C runtimes format with them.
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
pub unsafe extern "stdcall" fn EnumCalendarInfoA(proc_: u32, _lcid: u32, cal: u32, ty: u32) -> i32 {
    match enum_item(proc_, cal, ty) {
        Ok(s) => {
            let f: EnumA = unsafe { core::mem::transmute(proc_ as usize) };
            unsafe { f(crate::z(&s).as_ptr()) };
            TRUE
        }
        Err(e) => fail(e, FALSE),
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn EnumCalendarInfoW(proc_: u32, _lcid: u32, cal: u32, ty: u32) -> i32 {
    match enum_item(proc_, cal, ty) {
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
pub unsafe extern "stdcall" fn EnumCalendarInfoExA(proc_: u32, _lcid: u32, cal: u32, ty: u32) -> i32 {
    match enum_item(proc_, cal, ty) {
        Ok(s) => {
            let f: EnumExA = unsafe { core::mem::transmute(proc_ as usize) };
            unsafe { f(crate::z(&s).as_ptr(), CAL_GREGORIAN) };
            TRUE
        }
        Err(e) => fail(e, FALSE),
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn EnumCalendarInfoExW(proc_: u32, _lcid: u32, cal: u32, ty: u32) -> i32 {
    match enum_item(proc_, cal, ty) {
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
