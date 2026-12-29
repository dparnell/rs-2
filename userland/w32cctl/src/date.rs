//! Dates for the month calendar and the date/time picker: SYSTEMTIME
//! in and out, the calendar's arithmetic (proleptic Gregorian), today,
//! and the locale's names (English if the locale has none).

use alloc::vec::Vec;

use crate::win::*;

/// A date and time (SYSTEMTIME's fields, the day of the week worked out).
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug, Default)]
pub struct Dt {
    pub y: i32,
    pub mo: i32,
    pub d: i32,
    pub h: i32,
    pub mi: i32,
    pub s: i32,
}

impl Dt {
    pub fn date(y: i32, mo: i32, d: i32) -> Dt {
        Dt { y, mo, d, ..Default::default() }
    }

    /// The date part only (for comparisons of days).
    pub fn day(&self) -> Dt {
        Dt::date(self.y, self.mo, self.d)
    }

    /// Read a SYSTEMTIME (wYear, wMonth, wDayOfWeek, wDay, wHour,
    /// wMinute, wSecond, wMilliseconds).
    pub fn read(p: usize) -> Option<Dt> {
        if p == 0 {
            return None;
        }
        let w = |k: u32| unsafe { ((p + (2 * k) as usize) as *const u16).read_unaligned() } as i32;
        let t = Dt { y: w(0), mo: w(1), d: w(3), h: w(4), mi: w(5), s: w(6) };
        t.valid().then_some(t)
    }

    pub fn write(&self, p: usize) {
        if p == 0 {
            return;
        }
        let v = [self.y, self.mo, dow(self.y, self.mo, self.d), self.d, self.h, self.mi, self.s, 0];
        for (k, x) in v.iter().enumerate() {
            unsafe { ((p + (2 * k as u32) as usize) as *mut u16).write_unaligned(*x as u16) };
        }
    }

    pub fn bytes(&self) -> [u8; 16] {
        let mut b = [0u8; 16];
        let v = [self.y, self.mo, dow(self.y, self.mo, self.d), self.d, self.h, self.mi, self.s, 0];
        for (k, x) in v.iter().enumerate() {
            b[2 * k..2 * k + 2].copy_from_slice(&(*x as u16).to_le_bytes());
        }
        b
    }

    pub fn from_bytes(b: &[u8]) -> Dt {
        let w = |k: usize| u16::from_le_bytes([b[2 * k], b[2 * k + 1]]) as i32;
        Dt { y: w(0), mo: w(1), d: w(3), h: w(4), mi: w(5), s: w(6) }
    }

    pub fn valid(&self) -> bool {
        (1601..=30827).contains(&self.y)
            && (1..=12).contains(&self.mo)
            && self.d >= 1
            && self.d <= days_in(self.y, self.mo)
            && (0..24).contains(&self.h)
            && (0..60).contains(&self.mi)
            && (0..60).contains(&self.s)
    }

    /// The days since 1 January 1601.
    pub fn ordinal(&self) -> i64 {
        let y = self.y as i64 - 1601;
        let mut n = y * 365 + y / 4 - y / 100 + y / 400;
        for m in 1..self.mo {
            n += days_in(self.y, m) as i64;
        }
        n + self.d as i64 - 1
    }

    pub fn from_ordinal(n: i64, keep: &Dt) -> Dt {
        // 400 years are 146097 days.
        let mut y = 1601 + (n / 146097) as i32 * 400;
        let mut r = n % 146097;
        loop {
            let len = if leap(y) { 366 } else { 365 };
            if r < len {
                break;
            }
            r -= len;
            y += 1;
        }
        let mut mo = 1;
        loop {
            let len = days_in(y, mo) as i64;
            if r < len {
                break;
            }
            r -= len;
            mo += 1;
        }
        Dt { y, mo, d: r as i32 + 1, h: keep.h, mi: keep.mi, s: keep.s }
    }

    pub fn add_days(&self, n: i64) -> Dt {
        Dt::from_ordinal((self.ordinal() + n).max(0), self)
    }

    /// Months on, the day kept within the month.
    pub fn add_months(&self, n: i32) -> Dt {
        let k = self.y * 12 + (self.mo - 1) + n;
        let (y, mo) = (k.div_euclid(12), k.rem_euclid(12) + 1);
        let y = y.clamp(1601, 30827);
        Dt { y, mo, d: self.d.min(days_in(y, mo)), ..*self }
    }

    pub fn weekday(&self) -> i32 {
        dow(self.y, self.mo, self.d)
    }
}

pub fn leap(y: i32) -> bool {
    y % 4 == 0 && (y % 100 != 0 || y % 400 == 0)
}

pub fn days_in(y: i32, mo: i32) -> i32 {
    match mo {
        2 if leap(y) => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

/// The day of the week, 0 Sunday (SYSTEMTIME's wDayOfWeek).
pub fn dow(y: i32, mo: i32, d: i32) -> i32 {
    const T: [i32; 12] = [0, 3, 2, 5, 0, 3, 5, 1, 4, 6, 2, 4];
    let y = if mo < 3 { y - 1 } else { y };
    (y + y / 4 - y / 100 + y / 400 + T[((mo - 1).clamp(0, 11)) as usize] + d).rem_euclid(7)
}

/// The ISO 8601 week number of a date.
pub fn week_number(t: &Dt) -> i32 {
    // The Thursday of its week decides the year.
    let wd = (t.weekday() + 6) % 7; // 0 Monday
    let thu = t.add_days(3 - wd as i64);
    let jan1 = Dt::date(thu.y, 1, 1);
    ((thu.ordinal() - jan1.ordinal()) / 7 + 1) as i32
}

pub fn today() -> Dt {
    let mut st = [0u16; 8];
    unsafe { GetLocalTime(st.as_mut_ptr()) };
    Dt { y: st[0] as i32, mo: st[1] as i32, d: st[3] as i32, h: st[4] as i32, mi: st[5] as i32, s: st[6] as i32 }
}

fn locale(ty: u32) -> Option<Vec<u16>> {
    let mut b = [0u16; 80];
    let n = unsafe { GetLocaleInfoW(0x400, ty, b.as_mut_ptr(), 80) };
    (n > 1).then(|| b[..n as usize - 1].to_vec())
}

fn w(s: &str) -> Vec<u16> {
    s.bytes().map(u16::from).collect()
}

const MONTHS: [&str; 12] = ["January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December"];
const DAYS: [&str; 7] = ["Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday", "Sunday"];

/// A month's name (1-12), full or abbreviated.
pub fn month_name(mo: i32, short: bool) -> Vec<u16> {
    let i = (mo - 1).clamp(0, 11) as u32;
    locale(if short { 0x44 } else { 0x38 } + i).unwrap_or_else(|| {
        let n = MONTHS[i as usize];
        w(if short { &n[..3] } else { n })
    })
}

/// A day's name (0 Sunday, as wDayOfWeek), full or abbreviated.
pub fn day_name(d: i32, short: bool) -> Vec<u16> {
    // The locale's names start on Monday.
    let i = ((d + 6) % 7) as u32;
    locale(if short { 0x31 } else { 0x2a } + i).unwrap_or_else(|| {
        let n = DAYS[i as usize];
        w(if short { &n[..3] } else { n })
    })
}

/// The locale's first day of the week, 0 Monday (LOCALE_IFIRSTDAYOFWEEK).
pub fn first_day() -> i32 {
    locale(0x100c).and_then(|v| v.first().map(|&c| c as i32 - b'0' as i32)).filter(|d| (0..7).contains(d)).unwrap_or(6)
}

/// A locale format string (LOCALE_SSHORTDATE 0x1f, LOCALE_SLONGDATE
/// 0x20, LOCALE_STIMEFORMAT 0x1003).
pub fn format_of(ty: u32) -> Vec<u16> {
    locale(ty).unwrap_or_else(|| {
        w(match ty {
            0x20 => "dddd, MMMM dd, yyyy",
            0x1003 => "h:mm:ss tt",
            _ => "M/d/yyyy",
        })
    })
}

pub fn ampm(pm: bool) -> Vec<u16> {
    locale(if pm { 0x29 } else { 0x28 }).unwrap_or_else(|| w(if pm { "PM" } else { "AM" }))
}

/// A number with at least `n` digits.
pub fn num(v: i32, n: usize) -> Vec<u16> {
    let s = alloc::format!("{:0width$}", v, width = n);
    w(&s)
}

// ---- Format strings (DTM_SETFORMAT's, the locale's) ----

/// A piece of a format: text as it is, or a field.
#[derive(Clone, PartialEq, Debug)]
pub enum Piece {
    Text(Vec<u16>),
    /// The letter (d M y h H m s t) and how many.
    Field(u8, usize),
}

pub fn parse(f: &[u16]) -> Vec<Piece> {
    let mut v = Vec::new();
    let mut i = 0;
    let mut text = Vec::new();
    let flush = |text: &mut Vec<u16>, v: &mut Vec<Piece>| {
        if !text.is_empty() {
            v.push(Piece::Text(core::mem::take(text)));
        }
    };
    while i < f.len() {
        let c = f[i];
        if c == b'\'' as u16 {
            // 'quoted text' ('' is a quote).
            i += 1;
            while i < f.len() {
                if f[i] == b'\'' as u16 {
                    if i + 1 < f.len() && f[i + 1] == b'\'' as u16 {
                        text.push(c);
                        i += 2;
                        continue;
                    }
                    i += 1;
                    break;
                }
                text.push(f[i]);
                i += 1;
            }
            continue;
        }
        if c < 0x80 && b"dMyhHmst".contains(&(c as u8)) {
            let mut n = 1;
            while i + n < f.len() && f[i + n] == c {
                n += 1;
            }
            flush(&mut text, &mut v);
            v.push(Piece::Field(c as u8, n));
            i += n;
            continue;
        }
        text.push(c);
        i += 1;
    }
    flush(&mut text, &mut v);
    v
}

/// A field's text for a date.
pub fn field_text(t: &Dt, c: u8, n: usize) -> Vec<u16> {
    match c {
        b'd' => match n {
            1 | 2 => num(t.d, n),
            3 => day_name(t.weekday(), true),
            _ => day_name(t.weekday(), false),
        },
        b'M' => match n {
            1 | 2 => num(t.mo, n),
            3 => month_name(t.mo, true),
            _ => month_name(t.mo, false),
        },
        b'y' => match n {
            1 => num(t.y % 10, 1),
            2 => num(t.y % 100, 2),
            _ => num(t.y, 4),
        },
        b'h' => num(if t.h % 12 == 0 { 12 } else { t.h % 12 }, n.min(2)),
        b'H' => num(t.h, n.min(2)),
        b'm' => num(t.mi, n.min(2)),
        b's' => num(t.s, n.min(2)),
        b't' => {
            let s = ampm(t.h >= 12);
            if n == 1 { s.into_iter().take(1).collect() } else { s }
        }
        _ => Vec::new(),
    }
}

/// A whole format's text.
pub fn format(t: &Dt, f: &[u16]) -> Vec<u16> {
    let mut v = Vec::new();
    for p in parse(f) {
        match p {
            Piece::Text(s) => v.extend(s),
            Piece::Field(c, n) => v.extend(field_text(t, c, n)),
        }
    }
    v
}
