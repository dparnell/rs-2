//! OLE dates (days since 30 December 1899, the time of day the fraction;
//! before 1899-12-30 the fraction still counts forwards from midnight) to
//! and from SYSTEMTIME, UDATE and MS-DOS dates: SystemTimeToVariantTime,
//! VariantTimeToSystemTime, VarDateFromUdate, VarUdateFromDate,
//! DosDateTimeToVariantTime, VariantTimeToDosDateTime. And
//! OleTranslateColor, and the picture and property frame calls rs2 has
//! no IPicture for yet.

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
    year: u16,
    month: u16,
    day_of_week: u16,
    day: u16,
    hour: u16,
    minute: u16,
    second: u16,
    ms: u16,
}

#[repr(C)]
pub struct Udate {
    st: SystemTime,
    day_of_year: u16,
}

/// Days since 1970-01-01 of a (proleptic Gregorian) date.
fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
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
fn to_parts(date: f64) -> Option<(SystemTime, u16)> {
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
fn from_parts(y: i64, m: i64, d: i64, h: i64, mi: i64, s: i64) -> Option<f64> {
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
fn full_year(y: u16) -> i64 {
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

unsafe extern "stdcall" {
    #[link_name = "W32USER.GetSysColor"]
    fn GetSysColor(i: i32) -> u32;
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
pub unsafe extern "stdcall" fn OleLoadPicture(_stream: u32, _size: i32, _keep: i32, _iid: u32, out: *mut u32) -> u32 {
    if !out.is_null() {
        unsafe { *out = 0 };
    }
    E_NOTIMPL
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn OleCreatePictureIndirect(_desc: u32, _iid: u32, _own: i32, out: *mut u32) -> u32 {
    if !out.is_null() {
        unsafe { *out = 0 };
    }
    E_NOTIMPL
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn OleCreatePropertyFrameIndirect(_params: u32) -> u32 {
    E_NOTIMPL
}

#[unsafe(no_mangle)]
#[allow(clippy::too_many_arguments)]
pub extern "stdcall" fn OleCreatePropertyFrame(_owner: u32, _x: u32, _y: u32, _caption: u32, _n: u32, _objs: u32, _npages: u32, _pages: u32, _lcid: u32, _res: u32, _res2: u32) -> u32 {
    E_NOTIMPL
}
