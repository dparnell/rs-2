//! OLE dates (days since 30 December 1899, the time of day the fraction;
//! before 1899-12-30 the fraction still counts forwards from midnight) to
//! and from SYSTEMTIME, UDATE and MS-DOS dates: SystemTimeToVariantTime,
//! VariantTimeToSystemTime, VarDateFromUdate, VarUdateFromDate,
//! DosDateTimeToVariantTime, VariantTimeToDosDateTime. And
//! OleTranslateColor, and the picture and property frame calls rs2 has
//! no IPicture for yet.

use alloc::vec::Vec;

use crate::{E_INVALIDARG, S_OK};

const E_NOTIMPL: u32 = 0x8000_4001;

/// The first and last dates OLE has: 1 January 100 and 31 December 9999.
const DATE_MIN: f64 = -657_434.0;
const DATE_MAX: f64 = 2_958_466.0;
/// 1899-12-30 as days since 1970-01-01.
const EPOCH: i64 = -25_569;

/// SYSTEMTIME, and UDATE (a SYSTEMTIME and the day of the year).
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct SystemTime {
    pub year: u16,
    pub month: u16,
    pub day_of_week: u16,
    pub day: u16,
    pub hour: u16,
    pub minute: u16,
    pub second: u16,
    pub ms: u16,
}

#[repr(C)]
pub struct Udate {
    pub st: SystemTime,
    pub day_of_year: u16,
}

/// Days since 1970-01-01 of a (proleptic Gregorian) date.
pub fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

fn civil_from_days(z: i64) -> (i64, i64, i64) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (yoe + era * 400 + if m <= 2 { 1 } else { 0 }, m, d)
}

fn leap(y: i64) -> bool {
    y % 4 == 0 && (y % 100 != 0 || y % 400 == 0)
}

/// A date's parts, the day of the week (Sunday 0) and of the year (1 up).
pub fn to_parts(date: f64) -> Option<(SystemTime, u16)> {
    if !(DATE_MIN..DATE_MAX).contains(&date) {
        return None;
    }
    // (Casts truncate towards zero.)
    let mut days = date as i64;
    let frac = date - days as f64;
    let mut secs = ((if frac < 0.0 { -frac } else { frac }) * 86_400.0 + 0.5) as i64;
    if secs >= 86_400 {
        secs -= 86_400;
        days += 1;
    }
    // Calendar day: before day 0, -1.25 is 29 December 06:00.
    let (y, m, d) = civil_from_days(days + EPOCH);
    let dow = (days + EPOCH + 4).rem_euclid(7);
    let doy = days_from_civil(y, m, d) - days_from_civil(y, 1, 1) + 1;
    let st = SystemTime {
        year: y as u16,
        month: m as u16,
        day_of_week: dow as u16,
        day: d as u16,
        hour: (secs / 3600) as u16,
        minute: (secs / 60 % 60) as u16,
        second: (secs % 60) as u16,
        ms: 0,
    };
    Some((st, doy as u16))
}

/// A date from parts; a month or day past its end carries on into the next.
pub fn from_parts(y: i64, m: i64, d: i64, h: i64, mi: i64, s: i64) -> Option<f64> {
    let y = y + (m - 1).div_euclid(12);
    let m = (m - 1).rem_euclid(12) + 1;
    let days = days_from_civil(y, m, 1) + d - 1 - EPOCH;
    let time = (h * 3600 + mi * 60 + s) as f64 / 86_400.0;
    // The time is not negative here: whole days of it go to the date.
    let whole = time as i64;
    let days = days + whole;
    let time = time - whole as f64;
    let date = if days >= 0 { days as f64 + time } else { days as f64 - time };
    (DATE_MIN..DATE_MAX).contains(&date).then_some(date)
}

/// A two-digit year as OLE takes it: 0-29 the 2000s, 30-99 the 1900s.
pub fn full_year(y: u16) -> i64 {
    match y {
        0..=29 => 2000 + y as i64,
        30..=99 => 1900 + y as i64,
        _ => y as i64,
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SystemTimeToVariantTime(st: *const SystemTime, out: *mut f64) -> i32 {
    if st.is_null() || out.is_null() {
        return 0;
    }
    let s = unsafe { *st };
    if s.month < 1 || s.month > 12 || s.day < 1 || s.day > 31 || s.hour > 23 || s.minute > 59 || s.second > 59 || s.year > 9999 {
        return 0;
    }
    let y = full_year(s.year);
    let mdays = [31, if leap(y) { 29 } else { 28 }, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31];
    if s.day as i64 > mdays[s.month as usize - 1] {
        return 0;
    }
    match from_parts(y, s.month as i64, s.day as i64, s.hour as i64, s.minute as i64, s.second as i64) {
        Some(d) => {
            unsafe { *out = d };
            1
        }
        None => 0,
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VariantTimeToSystemTime(date: f64, st: *mut SystemTime) -> i32 {
    match to_parts(date) {
        Some((s, _)) if !st.is_null() => {
            unsafe { *st = s };
            1
        }
        _ => 0,
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarDateFromUdate(ud: *const Udate, _flags: u32, out: *mut f64) -> u32 {
    if ud.is_null() || out.is_null() {
        return E_INVALIDARG;
    }
    let s = unsafe { (*ud).st };
    let y = full_year(s.year);
    match from_parts(y, s.month as i64, s.day as i64, s.hour as i64, s.minute as i64, s.second as i64) {
        Some(d) => {
            unsafe { *out = d };
            S_OK
        }
        None => E_INVALIDARG,
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarUdateFromDate(date: f64, _flags: u32, ud: *mut Udate) -> u32 {
    match to_parts(date) {
        Some((st, doy)) if !ud.is_null() => {
            unsafe { *ud = Udate { st, day_of_year: doy } };
            S_OK
        }
        _ => E_INVALIDARG,
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn DosDateTimeToVariantTime(date: u16, time: u16, out: *mut f64) -> i32 {
    if out.is_null() {
        return 0;
    }
    let (y, m, d) = (1980 + (date >> 9) as i64, ((date >> 5) & 15) as i64, (date & 31) as i64);
    let (h, mi, s) = ((time >> 11) as i64, ((time >> 5) & 63) as i64, ((time & 31) * 2) as i64);
    if !(1..=12).contains(&m) || !(1..=31).contains(&d) || h > 23 || mi > 59 || s > 59 {
        return 0;
    }
    match from_parts(y, m, d, h, mi, s) {
        Some(v) => {
            unsafe { *out = v };
            1
        }
        None => 0,
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VariantTimeToDosDateTime(date: f64, dos_date: *mut u16, dos_time: *mut u16) -> i32 {
    let Some((s, _)) = to_parts(date) else { return 0 };
    if s.year < 1980 || s.year > 2107 || dos_date.is_null() || dos_time.is_null() {
        return 0;
    }
    unsafe {
        *dos_date = (s.year - 1980) << 9 | s.month << 5 | s.day;
        *dos_time = s.hour << 11 | s.minute << 5 | s.second / 2;
    }
    1
}

// ---- Dates as text.

pub const VAR_TIMEVALUEONLY: u32 = 1;
pub const VAR_DATEVALUEONLY: u32 = 2;
const DISP_E_TYPEMISMATCH: u32 = 0x8002_0005;

unsafe extern "stdcall" {
    #[link_name = "W32KERN.GetDateFormatW"]
    fn GetDateFormatW(lcid: u32, flags: u32, date: *const SystemTime, pic: *const u16, buf: *mut u16, size: i32) -> i32;
    #[link_name = "W32KERN.GetTimeFormatW"]
    fn GetTimeFormatW(lcid: u32, flags: u32, time: *const SystemTime, pic: *const u16, buf: *mut u16, size: i32) -> i32;
    #[link_name = "W32KERN.GetLocaleInfoW"]
    fn GetLocaleInfoW(lcid: u32, ty: u32, buf: *mut u16, size: i32) -> i32;
    #[link_name = "W32KERN.GetLocalTime"]
    fn GetLocalTime(st: *mut SystemTime);
}

pub fn in_range(date: f64) -> bool {
    (DATE_MIN..DATE_MAX).contains(&date)
}

/// A locale's text (LOCALE_*).
pub fn locale(ty: u32) -> Vec<u16> {
    let mut b = [0u16; 80];
    let n = unsafe { GetLocaleInfoW(0x400, ty, b.as_mut_ptr(), b.len() as i32) };
    b[..(n - 1).max(0) as usize].to_vec()
}

pub const DATE_SHORTDATE: u32 = 1;
pub const DATE_LONGDATE: u32 = 2;

/// A date in the locale's short or long form (`flags` DATE_*).
pub fn date_form(st: &SystemTime, flags: u32) -> Vec<u16> {
    let mut b = [0u16; 100];
    let n = unsafe { GetDateFormatW(0x400, flags, st, core::ptr::null(), b.as_mut_ptr(), b.len() as i32) };
    b[..(n - 1).max(0) as usize].to_vec()
}

/// The time of day in the locale's form.
pub fn time_form(st: &SystemTime) -> Vec<u16> {
    let mut b = [0u16; 60];
    let n = unsafe { GetTimeFormatW(0x400, 0, st, core::ptr::null(), b.as_mut_ptr(), b.len() as i32) };
    b[..(n - 1).max(0) as usize].to_vec()
}

/// A date as a string: the short date, then the time unless it is
/// midnight; only the time for day 0 (VAR_TIMEVALUEONLY,
/// VAR_DATEVALUEONLY: one of them).
pub fn date_text(date: f64, flags: u32) -> Option<Vec<u16>> {
    let (st, _) = to_parts(date)?;
    let midnight = st.hour == 0 && st.minute == 0 && st.second == 0;
    let day0 = st.year == 1899 && st.month == 12 && st.day == 30;
    let (day, time) = match flags & 3 {
        VAR_TIMEVALUEONLY => (false, true),
        VAR_DATEVALUEONLY => (true, false),
        _ => (!day0, !midnight || day0),
    };
    let mut out = Vec::new();
    if day {
        out = date_form(&st, DATE_SHORTDATE);
    }
    if time {
        if day {
            out.push(b' ' as u16);
        }
        out.extend(time_form(&st));
    }
    Some(out)
}

/// The month or the day a word starts (three letters or more, or the
/// whole name): months 1-12.
fn month_word(w: &[u8]) -> Option<i64> {
    const M: [&str; 12] = ["january", "february", "march", "april", "may", "june", "july", "august", "september", "october", "november", "december"];
    let i = M.iter().position(|m| w.len() >= 3 && m.as_bytes().starts_with(w))?;
    Some(i as i64 + 1)
}

fn day_word(w: &[u8]) -> bool {
    const D: [&str; 7] = ["sunday", "monday", "tuesday", "wednesday", "thursday", "friday", "saturday"];
    w.len() >= 3 && D.iter().any(|d| d.as_bytes().starts_with(w))
}

fn month_days(y: i64, m: i64) -> i64 {
    match m {
        2 => 28 + leap(y) as i64,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

/// A date from text: "1/15/2000", "15 Jan 2000", "January 15, 2000 3:45
/// PM", "2000-01-15", "12:30:05", "3 pm"; with no year, this year's. A
/// number that is no date is one as a count of days.
pub fn parse_date(s: &[u16], flags: u32) -> Result<f64, u32> {
    let bad = Err(DISP_E_TYPEMISMATCH);
    let t: Vec<u8> = s.iter().map(|&c| if c < 0x80 { (c as u8).to_ascii_lowercase() } else if c == 0xa0 { b' ' } else { 0 }).collect();
    let t = t.trim_ascii();
    // (Visual Basic's literals: #1/15/2000#.)
    let t = t.strip_prefix(b"#").and_then(|t| t.strip_suffix(b"#")).unwrap_or(t);
    if t.is_empty() {
        return bad;
    }
    let (mut nums, mut month): (Vec<(i64, usize)>, Option<(i64, usize)>) = (Vec::new(), None);
    let mut time: Vec<i64> = Vec::new();
    let mut pm: Option<bool> = None;
    let mut i = 0;
    while i < t.len() {
        let c = t[i];
        if c.is_ascii_digit() {
            let b = i;
            while i < t.len() && t[i].is_ascii_digit() {
                i += 1;
            }
            if i - b > 8 {
                return bad;
            }
            let n: i64 = t[b..i].iter().fold(0, |n, d| n * 10 + (d - b'0') as i64);
            let colon = t.get(i) == Some(&b':');
            let mut j = i;
            while t.get(j) == Some(&b' ') {
                j += 1;
            }
            let ampm = matches!(t.get(j), Some(b'a' | b'p')) && (t.get(j + 1) == Some(&b'm') || !t.get(j + 1).is_some_and(|c| c.is_ascii_alphabetic()));
            // (The time goes on after a colon only.)
            let after = b > 0 && t[b - 1] == b':';
            if colon || after || (ampm && time.is_empty()) {
                if time.len() >= 3 || (!after && !time.is_empty()) {
                    return bad;
                }
                time.push(n);
                if colon {
                    i += 1;
                }
                // Parts of a second: dropped.
                if time.len() == 3 && t.get(i) == Some(&b'.') {
                    i += 1;
                    while i < t.len() && t[i].is_ascii_digit() {
                        i += 1;
                    }
                }
            } else {
                nums.push((n, i - b));
            }
        } else if c.is_ascii_alphabetic() {
            let b = i;
            while i < t.len() && t[i].is_ascii_alphabetic() {
                i += 1;
            }
            let w = &t[b..i];
            match w {
                b"am" | b"a" if !time.is_empty() && pm.is_none() => pm = Some(false),
                b"pm" | b"p" if !time.is_empty() && pm.is_none() => pm = Some(true),
                // ISO 8601's.
                b"t" if nums.len() == 3 => {}
                _ => match month_word(w) {
                    Some(m) if month.is_none() => month = Some((m, nums.len())),
                    None if day_word(w) => {}
                    _ => return bad,
                },
            }
            if t.get(i) == Some(&b'.') {
                i += 1;
            }
        } else if matches!(c, b' ' | b'/' | b'-' | b',' | b'.') {
            i += 1;
        } else {
            return number_date(t);
        }
    }
    let time_of = |time: &[i64]| -> Result<(i64, i64, i64), u32> {
        let at = |i: usize| time.get(i).copied().unwrap_or(0);
        let (mut h, m, s) = (at(0), at(1), at(2));
        if let Some(p) = pm {
            if !(1..=12).contains(&h) && h != 0 {
                // (13:00 PM is 13:00.)
                if !(p && h < 24) {
                    return Err(DISP_E_TYPEMISMATCH);
                }
            } else {
                h = h % 12 + if p { 12 } else { 0 };
            }
        }
        if h > 23 || m > 59 || s > 59 { Err(DISP_E_TYPEMISMATCH) } else { Ok((h, m, s)) }
    };
    let (h, mi, sec) = time_of(&time)?;
    if nums.is_empty() && month.is_none() {
        if time.is_empty() {
            return bad;
        }
        return Ok(((h * 3600 + mi * 60 + sec) as f64) / 86_400.0);
    }
    let this_year = || {
        let mut st = SystemTime::default();
        unsafe { GetLocalTime(&mut st) };
        st.year as i64
    };
    let year = |(n, w): (i64, usize)| if w <= 2 { full_year(n as u16) } else { n };
    let ok = |y: i64, m: i64, d: i64| (100..=9999).contains(&y) && (1..=12).contains(&m) && (1..=month_days(y, m)).contains(&d);
    let pick = |c: &[(i64, i64, i64)]| c.iter().copied().find(|&(y, m, d)| ok(y, m, d));
    let got = match (month, nums.as_slice()) {
        (Some((m, _)), [a]) => {
            // A day of this year, else the year of the 1st.
            let y = this_year();
            if a.1 <= 2 && ok(y, m, a.0) { Some((y, m, a.0)) } else { pick(&[(year(*a), m, 1)]) }
        }
        (Some((m, at)), [a, b]) => {
            // "15 Jan 2000", "Jan 15 2000", "2000 Jan 15".
            let first = (year(*b), m, a.0);
            let second = (year(*a), m, b.0);
            if a.1 > 2 || (at == 0 && a.0 > 31) { pick(&[second, first]) } else { pick(&[first, second]) }
        }
        (None, [a, b]) => {
            // No year: this one ("1/15"); a month and a year ("1/2000").
            let y = this_year();
            if b.1 > 2 {
                pick(&[(b.0, a.0, 1)])
            } else if a.1 > 2 {
                pick(&[(a.0, b.0, 1)])
            } else {
                pick(&order2(y, a.0, b.0)).or_else(|| pick(&[(year(*b), a.0, 1)]))
            }
        }
        (None, [a, b, c]) => {
            if a.1 > 2 {
                pick(&[(a.0, b.0, c.0), (a.0, c.0, b.0)])
            } else {
                let y = year(*c);
                let mut v = order2(y, a.0, b.0).to_vec();
                if idate() == 2 {
                    v.insert(0, (year(*a), b.0, c.0));
                } else {
                    v.push((year(*a), b.0, c.0));
                }
                pick(&v)
            }
        }
        (None, [_]) if time.is_empty() => return number_date(t),
        _ => None,
    };
    let Some((y, m, d)) = got else { return bad };
    let date = from_parts(y, m, d, h, mi, sec).ok_or(DISP_E_TYPEMISMATCH)?;
    Ok(match flags & 3 {
        VAR_TIMEVALUEONLY => ((h * 3600 + mi * 60 + sec) as f64) / 86_400.0,
        VAR_DATEVALUEONLY => date as i64 as f64,
        _ => date,
    })
}

/// LOCALE_IDATE: 0 month-day-year, 1 day-month-year, 2 year-month-day.
fn idate() -> u16 {
    locale(0x21).first().map_or(0, |c| c.wrapping_sub(b'0' as u16))
}

/// Two numbers as month and day, the locale's way round first.
fn order2(y: i64, a: i64, b: i64) -> [(i64, i64, i64); 2] {
    if idate() == 1 { [(y, b, a), (y, a, b)] } else { [(y, a, b), (y, b, a)] }
}

/// "36540.5": a date by its number.
fn number_date(t: &[u8]) -> Result<f64, u32> {
    let s = core::str::from_utf8(t).map_err(|_| DISP_E_TYPEMISMATCH)?;
    if !s.bytes().all(|c| c.is_ascii_digit() || matches!(c, b'.' | b'-' | b'+')) {
        return Err(DISP_E_TYPEMISMATCH);
    }
    let f: f64 = s.parse().map_err(|_| DISP_E_TYPEMISMATCH)?;
    if in_range(f) { Ok(f) } else { Err(DISP_E_TYPEMISMATCH) }
}

unsafe extern "stdcall" {
    #[link_name = "W32USER.GetSysColor"]
    fn GetSysColor(i: i32) -> u32;
    #[link_name = "W32USER.CopyIcon"]
    fn CopyIcon(icon: u32) -> u32;
}

/// OleIconToCursor: an icon as a cursor (one is the other here).
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn OleIconToCursor(_inst: usize, icon: u32) -> usize {
    crate::handle(unsafe { CopyIcon(icon) })
}

/// OLE_COLOR to COLORREF: 0x80000000 | n is system colour n, the rest
/// (RGB, PALETTEINDEX, PALETTERGB) is a COLORREF already.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn OleTranslateColor(clr: u32, _hpal: u32, out: *mut u32) -> u32 {
    let c = match clr >> 24 {
        0x00 | 0x01 | 0x02 => clr,
        0x80 if clr & 0xffff <= 30 && clr & 0x00ff_0000 == 0 => unsafe { GetSysColor((clr & 0xffff) as i32) },
        _ => return E_INVALIDARG,
    };
    if !out.is_null() {
        unsafe { *out = c };
    }
    S_OK
}

// Pictures (IPicture) and property frames: not here yet.

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn OleLoadPicture(_stream: usize, _size: i32, _keep: i32, _iid: usize, out: *mut usize) -> u32 {
    if !out.is_null() {
        unsafe { *out = 0 };
    }
    E_NOTIMPL
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn OleCreatePictureIndirect(_desc: usize, _iid: usize, _own: i32, out: *mut usize) -> u32 {
    if !out.is_null() {
        unsafe { *out = 0 };
    }
    E_NOTIMPL
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn OleCreatePropertyFrameIndirect(_params: usize) -> u32 {
    E_NOTIMPL
}

#[unsafe(no_mangle)]
#[allow(clippy::too_many_arguments)]
pub extern "stdcall" fn OleCreatePropertyFrame(_owner: u32, _x: u32, _y: u32, _caption: usize, _n: u32, _objs: usize, _npages: u32, _pages: usize, _lcid: u32, _res: u32, _res2: usize) -> u32 {
    E_NOTIMPL
}
