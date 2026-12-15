//! Time zones as the `TZ` variable gives them.
//!
//! A value is a name and how far local time is behind UTC (`EST5`), with a
//! daylight saving name and the rules for it after that, in either form:
//!
//! - OS/2's (IBM's and Open Watcom's C libraries):
//!   `EST5EDT,3,2,0,7200,11,1,0,7200,3600`: for the start and then the
//!   end the month, the week (1-4; -1 the last, -2 the one before; 0: the
//!   next number is the day of the month), the weekday (0 Sunday) and the
//!   time in seconds; then the shift in seconds;
//! - POSIX's: `EST5EDT,M3.2.0,M11.1.0/2` (week 5 is the last).
//!
//! Times of change are local times as clocks show just before the change.
//! A daylight name without rules gets those of the USA. Offsets in this
//! crate are seconds *west* of UTC (UTC = local + offset), as in `TZ` and
//! OS/2's DATETIME.

#![no_std]

#[cfg(test)]
extern crate std;

mod zones;
pub use zones::{find, ZoneInfo, ZONES};

/// The longest `TZ` value kept.
pub const MAX_TZ: usize = 127;

/// A zone's short name ("AEST").
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Name {
    len: u8,
    b: [u8; 15],
}

impl Name {
    pub fn as_str(&self) -> &str {
        core::str::from_utf8(&self.b[..self.len as usize]).unwrap_or("")
    }
}

/// When daylight saving time starts or ends.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rule {
    pub month: u8,
    /// 1-5 from the start of the month (5: the last), -1.. from its end,
    /// 0: `day` is the day of the month.
    pub week: i8,
    /// The weekday (0 Sunday), or the day of the month if `week` is 0.
    pub day: u8,
    /// Local time, seconds after midnight; may be negative or past 24 hours.
    pub secs: i32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Dst {
    pub name: Name,
    pub west: i32,
    pub start: Rule,
    pub end: Rule,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Zone {
    pub name: Name,
    /// Seconds west of UTC in standard time.
    pub west: i32,
    pub dst: Option<Dst>,
}

/// Days since 1970-01-01 of a date.
pub fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// The date (year, month, day) of a day counted since 1970-01-01.
pub fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    // The algorithm's years start in March.
    let mp = (5 * doy + 2) / 153;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (yoe + era * 400 + (m <= 2) as i64, m, doy - (153 * mp + 2) / 5 + 1)
}

fn year_of(days: i64) -> i64 {
    civil_from_days(days).0
}

fn days_in_month(y: i64, m: i64) -> i64 {
    let (ny, nm) = if m == 12 { (y + 1, 1) } else { (y, m + 1) };
    days_from_civil(ny, nm, 1) - days_from_civil(y, m, 1)
}

impl Rule {
    /// The day of the month it falls on in `year`.
    pub fn month_day(&self, year: i64) -> i64 {
        let m = self.month as i64;
        let n = days_in_month(year, m);
        if self.week == 0 {
            return (self.day as i64).min(n);
        }
        // 1970-01-01 was a Thursday.
        let first = (days_from_civil(year, m, 1) + 4).rem_euclid(7);
        let mut d = 1 + (self.day as i64 - first).rem_euclid(7);
        if self.week > 0 {
            d += (self.week as i64 - 1) * 7;
            while d > n {
                d -= 7;
            }
        } else {
            while d + 7 <= n {
                d += 7;
            }
            d = (d + (self.week as i64 + 1) * 7).max(1);
        }
        d
    }

    /// When it comes in `year`: local seconds since 1970.
    fn at(&self, year: i64) -> i64 {
        days_from_civil(year, self.month as i64, self.month_day(year)) * 86_400 + self.secs as i64
    }

    fn valid(&self) -> bool {
        (1..=12).contains(&self.month)
            && (-5..=5).contains(&self.week)
            && if self.week == 0 { (1..=31).contains(&self.day) } else { self.day <= 6 }
            && self.secs.abs() < 168 * 3600
    }
}

struct Parser<'a> {
    b: &'a [u8],
}

impl Parser<'_> {
    fn peek(&self) -> u8 {
        self.b.first().copied().unwrap_or(0)
    }

    fn eat(&mut self, c: u8) -> bool {
        let y = self.peek() == c && !self.b.is_empty();
        if y {
            self.b = &self.b[1..];
        }
        y
    }

    /// Three letters or more, or anything in angle brackets.
    fn name(&mut self) -> Option<Name> {
        let quoted = self.eat(b'<');
        let mut n = Name::default();
        loop {
            let c = self.peek();
            let ok = c.is_ascii_alphabetic() || quoted && (c.is_ascii_digit() || c == b'+' || c == b'-');
            if !ok {
                break;
            }
            self.b = &self.b[1..];
            *n.b.get_mut(n.len as usize)? = c;
            n.len += 1;
        }
        ((!quoted || self.eat(b'>')) && n.len >= 3).then_some(n)
    }

    fn digits(&mut self) -> Option<i32> {
        let mut v = 0i32;
        let mut any = false;
        while self.peek().is_ascii_digit() {
            v = v.checked_mul(10)?.checked_add((self.peek() - b'0') as i32)?;
            self.b = &self.b[1..];
            any = true;
        }
        any.then_some(v)
    }

    fn number(&mut self) -> Option<i32> {
        let neg = self.eat(b'-') || { self.eat(b'+'); false };
        let v = self.digits()?;
        Some(if neg { -v } else { v })
    }

    /// `[+-]hh[:mm[:ss]]` in seconds.
    fn time(&mut self, max_hours: i32) -> Option<i32> {
        let neg = self.eat(b'-') || { self.eat(b'+'); false };
        let h = self.digits()?;
        let mut s = 0;
        let mut m = 0;
        if self.eat(b':') {
            m = self.digits()?;
            if self.eat(b':') {
                s = self.digits()?;
            }
        }
        if h > max_hours || m > 59 || s > 59 {
            return None;
        }
        let v = h * 3600 + m * 60 + s;
        Some(if neg { -v } else { v })
    }

    fn posix_rule(&mut self) -> Option<Rule> {
        if !self.eat(b'M') {
            return None;
        }
        let month = self.digits()?;
        let week = self.eat(b'.').then(|| self.digits())??;
        let day = self.eat(b'.').then(|| self.digits())??;
        let secs = if self.eat(b'/') { self.time(167)? } else { 7200 };
        let r = Rule { month: month.try_into().ok()?, week: week.try_into().ok()?, day: day.try_into().ok()?, secs };
        (r.week >= 1 && r.valid()).then_some(r)
    }

    fn os2_rule(&mut self) -> Option<Rule> {
        let mut v = [0i32; 4];
        for x in &mut v {
            *x = self.number()?;
            self.eat(b',');
        }
        let r = Rule { month: v[0].try_into().ok()?, week: v[1].try_into().ok()?, day: v[2].try_into().ok()?, secs: v[3] };
        r.valid().then_some(r)
    }
}

const US_START: Rule = Rule { month: 3, week: 2, day: 0, secs: 7200 };
const US_END: Rule = Rule { month: 11, week: 1, day: 0, secs: 7200 };

impl Zone {
    /// Parse a `TZ` value; None if it is not one.
    pub fn parse(tz: &str) -> Option<Zone> {
        let mut p = Parser { b: tz.trim().as_bytes() };
        if p.b.len() > MAX_TZ {
            return None;
        }
        p.eat(b':');
        let name = p.name()?;
        // "UTC" alone is taken too.
        let west = if p.b.is_empty() && matches!(name.as_str(), "UTC" | "GMT") { 0 } else { p.time(24)? };
        let mut z = Zone { name, west, dst: None };
        if p.b.is_empty() {
            return Some(z);
        }
        let dname = p.name()?;
        let mut d = Dst { name: dname, west: west - 3600, start: US_START, end: US_END };
        if !p.b.is_empty() && p.peek() != b',' {
            d.west = p.time(24)?;
        }
        if p.eat(b',') {
            if p.peek() == b'M' {
                d.start = p.posix_rule()?;
                if !p.eat(b',') {
                    return None;
                }
                d.end = p.posix_rule()?;
            } else {
                d.start = p.os2_rule()?;
                d.end = p.os2_rule()?;
                if !p.b.is_empty() {
                    let shift = p.number()?;
                    if shift.abs() > 86_400 {
                        return None;
                    }
                    d.west = west - shift;
                }
            }
        }
        if !p.b.is_empty() {
            return None;
        }
        z.dst = Some(d);
        Some(z)
    }

    /// A zone that is `west` seconds from UTC all year, with no name.
    pub const fn fixed(west: i32) -> Zone {
        Zone { name: Name { len: 0, b: [0; 15] }, west, dst: None }
    }

    /// Daylight saving time's start and end in `year` (the standard time's
    /// year), as UTC seconds since 1970.
    pub fn changes(&self, year: i64) -> Option<(i64, i64)> {
        let d = self.dst?;
        Some((d.start.at(year) + self.west as i64, d.end.at(year) + d.west as i64))
    }

    /// Seconds west of UTC at `utc` (seconds since 1970), and whether that
    /// is daylight saving time.
    pub fn offset(&self, utc: i64) -> (i32, bool) {
        let Some(d) = &self.dst else { return (self.west, false) };
        let year = year_of((utc - self.west as i64).div_euclid(86_400));
        let (start, end) = self.changes(year).unwrap();
        let on = if start < end { utc >= start && utc < end } else { utc >= start || utc < end };
        if on { (d.west, true) } else { (self.west, false) }
    }

    pub fn to_local(&self, utc: i64) -> i64 {
        utc - self.offset(utc).0 as i64
    }

    /// UTC for a local time. Of the hour that comes twice in autumn the
    /// second (standard time) is taken; the hour left out in spring is
    /// counted on from before the change.
    pub fn to_utc(&self, local: i64) -> i64 {
        let std = local + self.west as i64;
        if let Some(d) = &self.dst {
            let day = local + d.west as i64;
            if !self.is_standard(std) && self.offset(day).1 {
                return day;
            }
        }
        std
    }

    fn is_standard(&self, utc: i64) -> bool {
        !self.offset(utc).1
    }

    /// The short name in use ("EST" or "EDT").
    pub fn abbreviation(&self, dst: bool) -> &str {
        match &self.dst {
            Some(d) if dst => d.name.as_str(),
            _ => self.name.as_str(),
        }
    }

    /// The value for `TZ` in OS/2's form, which every OS/2 C library
    /// reads.
    pub fn write_os2(&self, f: &mut dyn core::fmt::Write) -> core::fmt::Result {
        let name = |f: &mut dyn core::fmt::Write, n: &Name| {
            if n.as_str().bytes().all(|c| c.is_ascii_alphabetic()) { f.write_str(n.as_str()) } else { write!(f, "<{}>", n.as_str()) }
        };
        name(f, &self.name)?;
        let a = self.west.abs();
        write!(f, "{}{}", if self.west < 0 { "-" } else { "" }, a / 3600)?;
        if a % 3600 != 0 {
            write!(f, ":{:02}", a / 60 % 60)?;
        }
        let Some(d) = &self.dst else { return Ok(()) };
        name(f, &d.name)?;
        for r in [&d.start, &d.end] {
            write!(f, ",{},{},{},{}", r.month, if r.week == 5 { -1 } else { r.week }, r.day, r.secs)?;
        }
        write!(f, ",{}", self.west - d.west)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::string::String;

    fn z(s: &str) -> Zone {
        Zone::parse(s).unwrap_or_else(|| panic!("{s}"))
    }

    fn at(y: i64, m: i64, d: i64, h: i64, mi: i64) -> i64 {
        days_from_civil(y, m, d) * 86_400 + h * 3600 + mi * 60
    }

    #[test]
    fn plain() {
        assert_eq!(z("UTC0").offset(0), (0, false));
        assert_eq!(z("UTC").west, 0);
        assert_eq!(z("IST-5:30").west, -19_800);
        assert_eq!(z("<-03>3").west, 10_800);
        assert_eq!(z("AEST-10").to_local(0), 36_000);
        for bad in ["", "E5", "EST", "EST5EDT,", "EST5EDT,M3.2.0", "EST5EDT,M13.2.0,M11.1.0", "EST5EDT,3,2,0", "EST25", "5", "EST5EDT,3,2,9,0,11,1,0,0,3600", "EST5 x"] {
            assert_eq!(Zone::parse(bad), None, "{bad}");
        }
    }

    #[test]
    fn new_york() {
        for s in ["EST5EDT", "EST5EDT,M3.2.0,M11.1.0", "EST5EDT4,M3.2.0/2,M11.1.0/2:00", "EST5EDT,3,2,0,7200,11,1,0,7200,3600"] {
            let n = z(s);
            // 2026: 8 March and 1 November.
            let (on, off) = (at(2026, 3, 8, 7, 0), at(2026, 11, 1, 6, 0));
            assert_eq!(n.changes(2026), Some((on, off)), "{s}");
            assert_eq!(n.offset(on - 1), (18_000, false));
            assert_eq!(n.offset(on), (14_400, true));
            assert_eq!(n.offset(off - 1), (14_400, true));
            assert_eq!(n.offset(off), (18_000, false));
            assert_eq!(n.to_utc(at(2026, 7, 1, 12, 0)), at(2026, 7, 1, 16, 0));
            assert_eq!(n.to_utc(at(2026, 1, 1, 12, 0)), at(2026, 1, 1, 17, 0));
            // 2:30 does not exist in March: 3:30; 1:30 in November is EST.
            assert_eq!(n.to_local(n.to_utc(at(2026, 3, 8, 2, 30))), at(2026, 3, 8, 3, 30));
            assert_eq!(n.to_utc(at(2026, 11, 1, 1, 30)), at(2026, 11, 1, 6, 30));
        }
    }

    #[test]
    fn south() {
        let s = z("AEST-10AEDT,M10.1.0,M4.1.0/3");
        // 2026: 5 April 3:00 AEDT and 4 October 2:00 AEST.
        assert_eq!(s.changes(2026), Some((at(2026, 10, 3, 16, 0), at(2026, 4, 4, 16, 0))));
        assert!(s.offset(at(2026, 1, 1, 0, 0)).1);
        assert!(s.offset(at(2025, 12, 31, 13, 30)).1);
        assert!(!s.offset(at(2026, 7, 1, 0, 0)).1);
        assert!(s.offset(at(2026, 12, 31, 23, 0)).1);
        assert_eq!(s.to_local(s.to_utc(at(2026, 10, 4, 2, 30))), at(2026, 10, 4, 3, 30));
    }

    #[test]
    fn weeks() {
        let r = |week, day| Rule { month: 3, week, day, secs: 0 }.month_day(2026);
        // March 2026 starts on a Sunday and has five.
        assert_eq!((r(1, 0), r(2, 0), r(4, 0), r(5, 0)), (1, 8, 22, 29));
        assert_eq!((r(-1, 0), r(-2, 0), r(-1, 6), r(0, 17)), (29, 22, 28, 17));
        let g = z("GMT0BST,3,-1,0,3600,10,-1,0,7200,3600");
        assert_eq!(g.changes(2026), Some((at(2026, 3, 29, 1, 0), at(2026, 10, 25, 1, 0))));
        // Negative times of day (Greenland changes with Europe).
        let n = z("<-02>2<-01>,M3.5.0/-1,M10.5.0/0");
        assert_eq!(n.changes(2026), Some((at(2026, 3, 29, 1, 0), at(2026, 10, 25, 1, 0))));
    }

    #[test]
    fn years() {
        for y in 1970..2110 {
            for (m, d) in [(1, 1), (2, 28), (3, 1), (7, 31), (12, 31)] {
                assert_eq!(civil_from_days(days_from_civil(y, m, d)), (y, m, d));
            }
            assert_eq!(year_of(days_from_civil(y, 1, 1)), y);
            assert_eq!(year_of(days_from_civil(y, 2, 28)), y);
            assert_eq!(year_of(days_from_civil(y, 12, 31)), y);
        }
    }

    /// Every half hour of 2026 and 2027 goes to local time and back in
    /// every zone, except the repeated hour's first pass.
    #[test]
    fn list() {
        for i in ZONES {
            let a = z(i.tz);
            let mut s = String::new();
            a.write_os2(&mut s).unwrap();
            assert!(s.len() <= MAX_TZ);
            let b = z(&s);
            assert_eq!(find(i.id).unwrap().id, i.id);
            let mut twice = 0;
            for k in 0..2 * 365 * 48 {
                let t = at(2026, 1, 1, 0, 0) + k * 1800;
                assert_eq!(a.offset(t), b.offset(t), "{} {s}", i.id);
                if a.to_utc(a.to_local(t)) != t {
                    twice += 1;
                }
            }
            assert!(twice <= 4, "{}: {twice}", i.id);
            assert!(twice > 0 || a.dst.is_none());
        }
    }
}
