//! Times and clocks. OS/2 keeps local time and the offset to UTC
//! (DosGetDateTime's timezone, minutes west of UTC, -1 if unknown: then
//! local time is taken as UTC), and the time zone's rules (os2::zone). File
//! times go to local time and back with the offset of their own day, not
//! today's as on Windows, so that a file's time is the one DIR shows.
//! FILETIMEs are 100 ns units since 1601.

use os2::zone::Zone;

use crate::{err, fail, FALSE, TRUE};

/// SYSTEMTIME.
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct SystemTime {
    pub year: u16,
    pub month: u16,
    pub weekday: u16,
    pub day: u16,
    pub hour: u16,
    pub minute: u16,
    pub second: u16,
    pub ms: u16,
}

/// Days since 1601-01-01 of a date.
pub(crate) fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    // Days since 1970-01-01, then from 1601.
    era * 146097 + doe - 719468 + 134774
}

fn civil_from_days(days1601: i64) -> (i64, i64, i64) {
    let z = days1601 - 134774 + 719468;
    let era = if z >= 0 { z } else { z - 146096 } / 146097;
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (if m <= 2 { y + 1 } else { y }, m, d)
}

pub fn st_to_ft(st: &SystemTime) -> Option<u64> {
    if st.month == 0 || st.month > 12 || st.day == 0 || st.day > 31 || st.hour > 23 || st.minute > 59 || st.second > 59 || st.ms > 999 || st.year < 1601 {
        return None;
    }
    let days = days_from_civil(st.year as i64, st.month as i64, st.day as i64);
    let secs = days * 86400 + st.hour as i64 * 3600 + st.minute as i64 * 60 + st.second as i64;
    Some(secs as u64 * 10_000_000 + st.ms as u64 * 10_000)
}

pub fn ft_to_st(ft: u64) -> SystemTime {
    let ms_total = ft / 10_000;
    let secs = (ms_total / 1000) as i64;
    let days = secs / 86400;
    let rem = secs % 86400;
    let (y, m, d) = civil_from_days(days);
    SystemTime {
        year: y as u16,
        month: m as u16,
        // 1601-01-01 was a Monday.
        weekday: ((days + 1) % 7) as u16,
        day: d as u16,
        hour: (rem / 3600) as u16,
        minute: (rem % 3600 / 60) as u16,
        second: (rem % 60) as u16,
        ms: (ms_total % 1000) as u16,
    }
}

/// Minutes to add to local time for UTC (OS/2's timezone), 0 if unknown.
pub fn bias() -> i64 {
    let mut dt: os2::DateTime = unsafe { core::mem::zeroed() };
    unsafe { os2::DosGetDateTime(&mut dt) };
    if dt.timezone == -1 { 0 } else { dt.timezone as i64 }
}

/// The time zone's rules.
fn zone() -> Zone {
    os2::zone::query().zone()
}

/// 1970 in FILETIME's units.
const FT_1970: i64 = 116_444_736_000_000_000;

fn ft_to_local(z: &Zone, ft: u64) -> u64 {
    let utc = (ft as i64 - FT_1970).div_euclid(10_000_000);
    (ft as i64 - z.offset(utc).0 as i64 * 10_000_000).max(0) as u64
}

fn ft_to_utc(z: &Zone, local: u64) -> u64 {
    let secs = (local as i64 - FT_1970).div_euclid(10_000_000);
    (local as i64 + (z.to_utc(secs) - secs) * 10_000_000).max(0) as u64
}

pub(crate) fn local_now() -> SystemTime {
    let mut dt: os2::DateTime = unsafe { core::mem::zeroed() };
    unsafe { os2::DosGetDateTime(&mut dt) };
    SystemTime {
        year: dt.year,
        month: dt.month as u16,
        weekday: dt.weekday as u16,
        day: dt.day as u16,
        hour: dt.hours as u16,
        minute: dt.minutes as u16,
        second: dt.seconds as u16,
        ms: dt.hundredths as u16 * 10,
    }
}

pub fn now_ft() -> u64 {
    let l = st_to_ft(&local_now()).unwrap_or(0);
    (l as i64 + bias() * 60 * 10_000_000) as u64
}

pub unsafe fn put_ft(p: *mut u32, ft: u64) {
    if !p.is_null() {
        unsafe {
            *p = ft as u32;
            *p.add(1) = (ft >> 32) as u32;
        }
    }
}

pub unsafe fn get_ft(p: *const u32) -> u64 {
    unsafe { *p as u64 | (*p.add(1) as u64) << 32 }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetSystemTimeAsFileTime(ft: *mut u32) {
    unsafe { put_ft(ft, now_ft()) };
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetSystemTime(st: *mut SystemTime) {
    unsafe { *st = ft_to_st(now_ft()) };
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetLocalTime(st: *mut SystemTime) {
    unsafe { *st = local_now() };
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SetLocalTime(_st: *const SystemTime) -> i32 {
    fail(err::ACCESS_DENIED, FALSE)
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SystemTimeToFileTime(st: *const SystemTime, ft: *mut u32) -> i32 {
    match st_to_ft(unsafe { &*st }) {
        Some(v) => {
            unsafe { put_ft(ft, v) };
            TRUE
        }
        None => fail(err::INVALID_PARAMETER, FALSE),
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn FileTimeToSystemTime(ft: *const u32, st: *mut SystemTime) -> i32 {
    let v = unsafe { get_ft(ft) };
    if v >> 63 != 0 {
        return fail(err::INVALID_PARAMETER, FALSE);
    }
    unsafe { *st = ft_to_st(v) };
    TRUE
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn FileTimeToLocalFileTime(ft: *const u32, local: *mut u32) -> i32 {
    let v = ft_to_local(&zone(), unsafe { get_ft(ft) });
    unsafe { put_ft(local, v) };
    TRUE
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn LocalFileTimeToFileTime(local: *const u32, ft: *mut u32) -> i32 {
    let v = ft_to_utc(&zone(), unsafe { get_ft(local) });
    unsafe { put_ft(ft, v) };
    TRUE
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CompareFileTime(a: *const u32, b: *const u32) -> i32 {
    let (a, b) = unsafe { (get_ft(a), get_ft(b)) };
    (a > b) as i32 - (a < b) as i32
}

/// A FILETIME (UTC) from OS/2's FDATE and FTIME (local).
pub fn ft_from_os2(date: u16, time: u16) -> u64 {
    if date == 0 {
        return 0;
    }
    let st = SystemTime {
        year: 1980 + (date >> 9),
        month: (date >> 5) & 15,
        day: date & 31,
        hour: time >> 11,
        minute: (time >> 5) & 63,
        second: (time & 31) * 2,
        ..Default::default()
    };
    st_to_ft(&st).map_or(0, |l| ft_to_utc(&zone(), l))
}

/// OS/2's FDATE and FTIME (local) of a FILETIME (UTC).
pub fn os2_from_ft(ft: u64) -> (u16, u16) {
    let st = ft_to_st(ft_to_local(&zone(), ft));
    let y = st.year.clamp(1980, 2107) - 1980;
    (y << 9 | st.month << 5 | st.day, st.hour << 11 | st.minute << 5 | st.second / 2)
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn FileTimeToDosDateTime(ft: *const u32, date: *mut u16, time: *mut u16) -> i32 {
    let st = ft_to_st(unsafe { get_ft(ft) });
    let y = st.year.clamp(1980, 2107) - 1980;
    unsafe {
        *date = y << 9 | st.month << 5 | st.day;
        *time = st.hour << 11 | st.minute << 5 | st.second / 2;
    }
    TRUE
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn DosDateTimeToFileTime(date: u16, time: u16, ft: *mut u32) -> i32 {
    let st = SystemTime {
        year: 1980 + (date >> 9),
        month: (date >> 5) & 15,
        day: date & 31,
        hour: time >> 11,
        minute: (time >> 5) & 63,
        second: (time & 31) * 2,
        ..Default::default()
    };
    match st_to_ft(&st) {
        Some(v) => {
            unsafe { put_ft(ft, v) };
            TRUE
        }
        None => fail(err::INVALID_PARAMETER, FALSE),
    }
}

/// TIME_ZONE_INFORMATION.
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct Tzi {
    /// Minutes west of UTC; the season's bias is added to it.
    bias: i32,
    std_name: [u16; 32],
    std_date: SystemTime,
    std_bias: i32,
    dst_name: [u16; 32],
    dst_date: SystemTime,
    dst_bias: i32,
}

/// A rule as Windows has it: the month, the weekday, the week (5: the last)
/// in `day` and the time; what that cannot say is this year's date.
fn rule_date(r: &timezone::Rule, year: i64) -> SystemTime {
    let week = match r.week {
        w @ 1..=5 => w as u16,
        -1 => 5,
        _ => 0,
    };
    if week != 0 && (0..86_400).contains(&r.secs) {
        let s = r.secs as u16 / 60;
        return SystemTime { month: r.month as u16, weekday: r.day as u16, day: week, hour: s / 60, minute: s % 60, ..Default::default() };
    }
    let t = timezone::days_from_civil(year, r.month as i64, r.month_day(year)) * 86_400 + r.secs as i64;
    ft_to_st((t * 10_000_000 + FT_1970) as u64)
}

impl Tzi {
    fn of(z: &Zone, year: i64) -> Tzi {
        let name = |n: &str| {
            let mut w = [0u16; 32];
            for (d, c) in w.iter_mut().zip(n.bytes()) {
                *d = c as u16;
            }
            w
        };
        let mut t = Tzi { bias: z.west / 60, std_name: name(z.name.as_str()), dst_name: name(z.name.as_str()), ..Default::default() };
        if let Some(d) = &z.dst {
            t.dst_name = name(d.name.as_str());
            t.dst_bias = (d.west - z.west) / 60;
            t.dst_date = rule_date(&d.start, year);
            t.std_date = rule_date(&d.end, year);
        }
        t
    }

    /// Its rules.
    fn zone(&self) -> Zone {
        let rule = |d: &SystemTime| timezone::Rule {
            month: d.month as u8,
            week: if d.year == 0 { d.day.min(5) as i8 } else { 0 },
            day: if d.year == 0 { d.weekday as u8 } else { d.day as u8 },
            secs: d.hour as i32 * 3600 + d.minute as i32 * 60 + d.second as i32,
        };
        let mut z = Zone::fixed((self.bias + self.std_bias) * 60);
        if (1..=12).contains(&self.std_date.month) && (1..=12).contains(&self.dst_date.month) {
            z.dst = Some(timezone::Dst {
                name: Default::default(),
                west: (self.bias + self.dst_bias) * 60,
                start: rule(&self.dst_date),
                end: rule(&self.std_date),
            });
        } else {
            // Without daylight saving time the season's bias does not count.
            z.west = self.bias * 60;
        }
        z
    }
}

/// TIME_ZONE_ID_UNKNOWN (no daylight saving time), _STANDARD or _DAYLIGHT.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetTimeZoneInformation(tz: *mut Tzi) -> u32 {
    let s = os2::zone::query();
    let z = s.zone();
    unsafe { tz.write_unaligned(Tzi::of(&z, local_now().year as i64)) };
    if z.dst.is_none() { 0 } else { 1 + s.dst as u32 }
}

/// The rules of `year`, which are this year's: rs2's time zone is one TZ
/// value. (`dynamic`: a DYNAMIC_TIME_ZONE_INFORMATION, which starts as a
/// TIME_ZONE_INFORMATION; null: the current zone.)
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetTimeZoneInformationForYear(year: u32, dynamic: *const Tzi, tz: *mut Tzi) -> i32 {
    let year = year as u16 as i64;
    if tz.is_null() || !(1601..=30827).contains(&year) {
        return fail(err::INVALID_PARAMETER, FALSE);
    }
    unsafe {
        let t = if dynamic.is_null() { Tzi::of(&zone(), year) } else { dynamic.read_unaligned() };
        tz.write_unaligned(t);
    }
    TRUE
}

unsafe fn zone_or_ours(tz: *const Tzi) -> Zone {
    if tz.is_null() { zone() } else { unsafe { tz.read_unaligned() }.zone() }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SystemTimeToTzSpecificLocalTime(tz: *const Tzi, utc: *const SystemTime, local: *mut SystemTime) -> i32 {
    let Some(ft) = st_to_ft(unsafe { &*utc }) else { return fail(err::INVALID_PARAMETER, FALSE) };
    unsafe { *local = ft_to_st(ft_to_local(&zone_or_ours(tz), ft)) };
    TRUE
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn TzSpecificLocalTimeToSystemTime(tz: *const Tzi, local: *const SystemTime, utc: *mut SystemTime) -> i32 {
    let Some(ft) = st_to_ft(unsafe { &*local }) else { return fail(err::INVALID_PARAMETER, FALSE) };
    unsafe { *utc = ft_to_st(ft_to_utc(&zone_or_ours(tz), ft)) };
    TRUE
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetTickCount() -> u32 {
    let mut ms = 0u32;
    unsafe { os2::DosQuerySysInfo(14, 14, &mut ms, 4) };
    ms
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn QueryPerformanceCounter(c: *mut u64) -> i32 {
    let mut t = 0u64;
    unsafe {
        os2::DosTmrQueryTime(&mut t);
        c.write_unaligned(t);
    }
    TRUE
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn QueryPerformanceFrequency(f: *mut u64) -> i32 {
    let mut hz = 0u32;
    unsafe {
        os2::DosTmrQueryFreq(&mut hz);
        f.write_unaligned(hz as u64);
    }
    TRUE
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetTickCount64() -> u64 {
    // Milliseconds since boot from the performance counter, which does
    // not wrap after 49 days.
    let (mut t, mut hz) = (0u64, 0u32);
    unsafe {
        os2::DosTmrQueryTime(&mut t);
        os2::DosTmrQueryFreq(&mut hz);
    }
    if hz == 0 { GetTickCount() as u64 } else { t / (hz as u64 / 1000).max(1) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetSystemTimePreciseAsFileTime(ft: *mut u32) {
    unsafe { put_ft(ft, now_ft()) };
}
