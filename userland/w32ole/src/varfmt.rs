//! VarFormat and its family: a VARIANT as text by a Visual Basic format
//! ("#,##0.00;(#,##0.00)", "dd mmm yyyy", "@@@-@@@@", "Currency",
//! "Long Date"), and the plainer VarFormatNumber, VarFormatPercent,
//! VarFormatCurrency, VarFormatDateTime, VarWeekdayName and
//! VarMonthName.

use alloc::{string::String, vec, vec::Vec};

use crate::oledate::{self, date_form, locale, time_form, to_parts, SystemTime, DATE_LONGDATE, DATE_SHORTDATE};
use crate::variant::*;
use crate::{bstr, wstr, E_INVALIDARG, E_OUTOFMEMORY, S_OK};

const LOCALE_SCURRENCY: u32 = 0x14;
const LOCALE_SDAYNAME1: u32 = 0x2a;
const LOCALE_SABBREVDAYNAME1: u32 = 0x31;
const LOCALE_SMONTHNAME1: u32 = 0x38;
const LOCALE_SABBREVMONTHNAME1: u32 = 0x44;
const TYPE_E_BUFFERTOOSMALL: u32 = 0x8002_8016;

fn w(s: &str) -> Vec<u16> {
    s.encode_utf16().collect()
}

/// Put `s` out as a new BSTR.
unsafe fn give(r: Result<Vec<u16>, u32>, out: *mut *mut u16) -> u32 {
    if out.is_null() {
        return E_INVALIDARG;
    }
    unsafe { *out = core::ptr::null_mut() };
    match r {
        Ok(s) => {
            let b = bstr::from_slice(&s);
            unsafe { *out = b };
            if b.is_null() { E_OUTOFMEMORY } else { S_OK }
        }
        Err(e) => e,
    }
}

/// The value to format, its own (the caller drops nothing).
unsafe fn value(v: *const Variant) -> Result<Val, u32> {
    if v.is_null() {
        return Err(E_INVALIDARG);
    }
    let d = unsafe { deref(&*v)? };
    if d.vt == VT_DISPATCH {
        let mut x = unsafe { default_value(d.val as usize)? };
        let r = read(&x);
        unsafe { VariantClear(&mut x) };
        return r;
    }
    if d.vt == VT_R4 {
        // Its own digits, not its double's.
        let f = f32::from_bits(d.val as u32) as f64;
        return Ok(Val::Float(float_text(f, 7).parse().unwrap_or(f)));
    }
    read(&d)
}

// ---- Numbers as decimal digits.

/// 0.d1d2d3... x 10^exp.
#[derive(Clone)]
struct Digits {
    neg: bool,
    d: Vec<u8>,
    exp: i32,
}

impl Digits {
    fn from_text(t: &str, neg: bool) -> Digits {
        let (m, e) = t.split_once(['e', 'E']).unwrap_or((t, "0"));
        let (int, frac) = m.split_once('.').unwrap_or((m, ""));
        let d: Vec<u8> = int.bytes().chain(frac.bytes()).map(|c| c - b'0').collect();
        let mut r = Digits { neg, d, exp: int.len() as i32 + e.parse::<i32>().unwrap_or(0) };
        r.trim();
        r
    }

    fn of(v: &Val) -> Result<Digits, u32> {
        Ok(match v {
            Val::Float(f) | Val::Date(f) => {
                if !f.is_finite() {
                    return Err(DISP_E_OVERFLOW);
                }
                Digits::from_text(&alloc::format!("{:.14e}", f.abs()), *f < 0.0)
            }
            Val::Str(_) => return Digits::of(&to_number(v)?),
            _ => {
                let (m, s) = to_dec(v)?;
                let mut d = Digits::from_text(&alloc::format!("{}", m.unsigned_abs()), m < 0);
                if !d.d.is_empty() {
                    d.exp -= s as i32;
                }
                d
            }
        })
    }

    fn trim(&mut self) {
        let z = self.d.iter().take_while(|d| **d == 0).count();
        self.d.drain(..z);
        self.exp -= z as i32;
        while self.d.last() == Some(&0) {
            self.d.pop();
        }
        if self.d.is_empty() {
            self.exp = 0;
        }
    }

    fn zero(&self) -> bool {
        self.d.is_empty()
    }

    /// Keep `n` decimals, halves away from zero.
    fn round(&mut self, n: i32) {
        let keep = self.exp + n;
        if keep < 0 {
            self.d.clear();
        } else if (keep as usize) < self.d.len() {
            let up = self.d[keep as usize] >= 5;
            self.d.truncate(keep as usize);
            if up {
                let mut i = keep as usize;
                loop {
                    if i == 0 {
                        self.d.insert(0, 1);
                        self.exp += 1;
                        break;
                    }
                    i -= 1;
                    if self.d[i] == 9 {
                        self.d[i] = 0;
                    } else {
                        self.d[i] += 1;
                        break;
                    }
                }
            }
        }
        self.trim();
    }

    /// The digit for 10^p.
    fn at(&self, p: i32) -> u8 {
        let i = self.exp - 1 - p;
        if i < 0 { 0 } else { self.d.get(i as usize).copied().unwrap_or(0) }
    }
}

// ---- Formats as pieces.

#[derive(Clone, PartialEq, Debug)]
enum Tok {
    Lit(Vec<u16>),
    /// Any other character, lower case.
    Ch(u8),
}

/// A format's characters: quoted and escaped text apart, sections split.
fn sections(f: &[u16]) -> Vec<Vec<Tok>> {
    let mut out = vec![Vec::new()];
    let lit = |v: &mut Vec<Tok>, c: u16| match v.last_mut() {
        Some(Tok::Lit(s)) => s.push(c),
        _ => v.push(Tok::Lit(vec![c])),
    };
    let mut i = 0;
    while i < f.len() {
        let c = f[i];
        let cur = out.last_mut().unwrap();
        if c == b'"' as u16 {
            i += 1;
            // (An empty string still is one.)
            if f.get(i) == Some(&(b'"' as u16)) {
                cur.push(Tok::Lit(Vec::new()));
            }
            while i < f.len() && f[i] != b'"' as u16 {
                lit(cur, f[i]);
                i += 1;
            }
        } else if c == b'\\' as u16 {
            i += 1;
            if i < f.len() {
                lit(cur, f[i]);
            }
        } else if c == b';' as u16 {
            out.push(Vec::new());
        } else if c < 0x80 {
            cur.push(Tok::Ch(c as u8));
        } else {
            lit(cur, c);
        }
        i += 1;
    }
    out
}

#[derive(PartialEq, Clone, Copy)]
enum Kind {
    Number,
    Date,
    Text,
    None,
}

fn kind(t: &[Tok]) -> Kind {
    for (i, x) in t.iter().enumerate() {
        if let Tok::Ch(c) = x {
            match c.to_ascii_lowercase() {
                b'0' | b'#' | b'%' => return Kind::Number,
                b'.' if matches!(t.get(i + 1), Some(Tok::Ch(b'0' | b'#'))) => return Kind::Number,
                b'd' | b'm' | b'y' | b'h' | b'n' | b's' | b'q' | b'w' | b'c' | b't' => return Kind::Date,
                b'a' if ampm(&t[i..]).is_some() => return Kind::Date,
                b'@' | b'&' | b'<' | b'>' | b'!' => return Kind::Text,
                _ => {}
            }
        }
    }
    Kind::None
}

fn run(t: &[Tok], c: u8) -> usize {
    t.iter().take_while(|x| matches!(x, Tok::Ch(d) if d.eq_ignore_ascii_case(&c))).count()
}

/// AM/PM, A/P or AMPM at the start: its length and its two texts.
fn ampm(t: &[Tok]) -> Option<(usize, Vec<u16>, Vec<u16>)> {
    let s: String = t.iter().take(5).map(|x| if let Tok::Ch(c) = x { *c as char } else { '\0' }).collect();
    let has = |p: &str| s.len() >= p.len() && s.as_bytes()[..p.len()].eq_ignore_ascii_case(p.as_bytes());
    if has("am/pm") {
        Some((5, w(&s[..2]), w(&s[3..5])))
    } else if has("a/p") {
        Some((3, w(&s[..1]), w(&s[2..3])))
    } else if has("ampm") {
        Some((4, locale(0x28), locale(0x29)))
    } else {
        None
    }
}

// ---- Numbers.

fn number(v: &Val, sec: &[Vec<Tok>]) -> Result<Vec<u16>, u32> {
    let mut d = Digits::of(v)?;
    let full = |i: usize| sec.get(i).is_some_and(|s| !s.is_empty());
    let mut sign = d.neg;
    let mut t = &sec[0];
    if d.neg && full(1) {
        t = &sec[1];
        sign = false;
    } else if d.zero() && full(2) {
        t = &sec[2];
    }
    let place = |x: &Tok| matches!(x, Tok::Ch(b'0' | b'#'));
    let point = t.iter().position(|x| *x == Tok::Ch(b'.')).unwrap_or(t.len());
    let exp = t.iter().enumerate().position(|(i, x)| matches!(x, Tok::Ch(b'e' | b'E')) && matches!(t.get(i + 1), Some(Tok::Ch(b'+' | b'-')))).unwrap_or(t.len());
    let point = point.min(exp);
    let ints = t[..point].iter().filter(|x| place(x)).count() as i32;
    let decs = t[point..exp].iter().filter(|x| place(x)).count() as i32;
    let pct = t.iter().filter(|x| **x == Tok::Ch(b'%')).count() as i32;
    d.exp += if d.zero() { 0 } else { 2 * pct };
    // Commas: between whole-number places they group; after the last one
    // each divides by a thousand.
    let last = t[..point].iter().rposition(place);
    let first = t[..point].iter().position(place);
    let (mut group, mut thousands) = (false, 0);
    for (i, x) in t[..point].iter().enumerate() {
        if *x == Tok::Ch(b',') {
            match (first, last) {
                (Some(f), Some(l)) if i > f && i < l => group = true,
                (Some(_), Some(l)) if i > l => thousands += 1,
                _ => {}
            }
        }
    }
    if !d.zero() {
        d.exp -= 3 * thousands;
    }
    let mut e = 0;
    let sci = exp < t.len();
    if sci {
        if !d.zero() {
            e = d.exp - ints.max(1);
            d.exp = ints.max(1);
            d.round(decs);
            if d.exp > ints.max(1) {
                e += 1;
                d.exp -= 1;
            }
        }
    } else {
        d.round(decs);
    }
    if ints + decs == 0 && !t.iter().any(place) {
        // No places at all: only the text.
        let mut out = Vec::new();
        for x in t.iter() {
            literal(x, &mut out);
        }
        return Ok(out);
    }
    let mut out: Vec<u16> = Vec::new();
    if sign && !d.zero() {
        out.push(b'-' as u16);
    }
    // Whole digits: the first place takes those there are no places for.
    let have = d.exp.max(0);
    let mut left = ints;
    let mut started = false;
    let digit = |p: i32, out: &mut Vec<u16>| {
        out.push((b'0' + d.at(p)) as u16);
        if group && p > 0 && p % 3 == 0 {
            out.push(b',' as u16);
        }
    };
    if ints == 0 {
        for p in (0..have).rev() {
            digit(p, &mut out);
        }
    }
    for x in &t[..point] {
        match x {
            Tok::Ch(c @ (b'0' | b'#')) => {
                if left == ints {
                    for p in (ints..have).rev() {
                        digit(p, &mut out);
                        started = true;
                    }
                }
                left -= 1;
                if *c == b'0' || left < have {
                    started = true;
                }
                if started {
                    digit(left, &mut out);
                }
            }
            Tok::Ch(b',') if first.is_some() => {}
            x => literal(x, &mut out),
        }
    }
    let mut p = 0;
    let mut i = point;
    while i < t.len() {
        match &t[i] {
            Tok::Ch(b'.') if i == point => out.push(b'.' as u16),
            Tok::Ch(c @ (b'0' | b'#')) if i < exp => {
                p -= 1;
                // '#' shows no zeros at the end.
                if *c == b'0' || d.exp - d.d.len() as i32 <= p && !d.zero() || t[i..exp].contains(&Tok::Ch(b'0')) {
                    out.push((b'0' + d.at(p)) as u16);
                }
            }
            Tok::Ch(c @ (b'e' | b'E')) if i == exp => {
                out.push(*c as u16);
                if e < 0 {
                    out.push(b'-' as u16);
                } else if t[i + 1] == Tok::Ch(b'+') {
                    out.push(b'+' as u16);
                }
                let n = t[i + 2..].iter().take_while(|x| place(x)).count();
                out.extend(w(&alloc::format!("{:0n$}", e.abs(), n = n.max(1))));
                i += 1 + n;
            }
            x => literal(x, &mut out),
        }
        i += 1;
    }
    Ok(out)
}

fn literal(x: &Tok, out: &mut Vec<u16>) {
    match x {
        Tok::Lit(s) => out.extend_from_slice(s),
        Tok::Ch(c) => out.push(*c as u16),
    }
}

// ---- Dates.

/// The week of the year: `first` the first day of the week (0 Sunday),
/// `week` 1 the one with 1 January, 2 the first of four days, 3 the
/// first whole one.
fn week_of(st: &SystemTime, doy: i64, first: i64, week: i32) -> i64 {
    let dow = (st.day_of_week as i64 - first).rem_euclid(7);
    // The weekday of 1 January, from the first day of the week.
    let jan1 = (dow - (doy - 1)).rem_euclid(7);
    let skip = match week {
        2 => jan1 > 3,
        3 => jan1 > 0,
        _ => false,
    };
    let n = (doy - 1 + jan1) / 7 + if skip { 0 } else { 1 };
    if n == 0 {
        // The last week of the year before.
        let y = st.year as i64 - 1;
        let len = oledate::days_from_civil(y + 1, 1, 1) - oledate::days_from_civil(y, 1, 1);
        let prev = SystemTime { year: y as u16, month: 12, day: 31, day_of_week: ((st.day_of_week as i64 - doy).rem_euclid(7)) as u16, ..*st };
        return week_of(&prev, len, first, week);
    }
    if week == 2 && n == 53 {
        let len = oledate::days_from_civil(st.year as i64 + 1, 1, 1) - oledate::days_from_civil(st.year as i64, 1, 1);
        if (jan1 + len).rem_euclid(7) <= 3 && doy > len - (jan1 + len).rem_euclid(7) {
            return 1;
        }
    }
    n
}

fn date(v: &Val, t: &[Tok], first: i32, week: i32) -> Result<Vec<u16>, u32> {
    let f = match v {
        Val::Str(s) => oledate::parse_date(s, 0)?,
        _ => to_float(v)?,
    };
    let (st, doy) = to_parts(f).ok_or(E_INVALIDARG)?;
    // (VB's days: 1 Sunday.)
    let first = if (1..=7).contains(&first) { first as i64 - 1 } else { 0 };
    let twelve = (0..t.len()).any(|i| ampm(&t[i..]).is_some());
    let mut out = Vec::new();
    let num = |n: u16, wide: bool| w(&if wide { alloc::format!("{n:02}") } else { alloc::format!("{n}") });
    // Whether "m" here is minutes: after hours.
    let mut hours = false;
    let mut i = 0;
    while i < t.len() {
        let Tok::Ch(c) = &t[i] else {
            literal(&t[i], &mut out);
            i += 1;
            continue;
        };
        let n = run(&t[i..], *c);
        let mut used = n;
        match c.to_ascii_lowercase() {
            b'a' if ampm(&t[i..]).is_some() => {
                let (k, am, pm) = ampm(&t[i..]).unwrap();
                out.extend(if st.hour < 12 { am } else { pm });
                used = k;
            }
            b'c' => {
                out.extend(oledate::date_text(f, 0).unwrap_or_default());
                used = 1;
            }
            b'd' => {
                let sunday_last = (st.day_of_week as u32 + 6) % 7;
                match n {
                    1 | 2 => out.extend(num(st.day, n == 2)),
                    3 => out.extend(locale(LOCALE_SABBREVDAYNAME1 + sunday_last)),
                    4 => out.extend(locale(LOCALE_SDAYNAME1 + sunday_last)),
                    5 => out.extend(date_form(&st, DATE_SHORTDATE)),
                    _ => {
                        out.extend(date_form(&st, DATE_LONGDATE));
                        used = 6;
                    }
                }
                hours = false;
            }
            b'w' => {
                if n >= 2 {
                    out.extend(w(&alloc::format!("{}", week_of(&st, doy as i64, first, week))));
                    used = 2;
                } else {
                    out.extend(w(&alloc::format!("{}", (st.day_of_week as i64 - first).rem_euclid(7) + 1)));
                }
            }
            b'm' if hours && n <= 2 => {
                out.extend(num(st.minute, n == 2));
                hours = false;
            }
            b'm' => match n {
                1 | 2 => out.extend(num(st.month, n == 2)),
                3 => out.extend(locale(LOCALE_SABBREVMONTHNAME1 + st.month as u32 - 1)),
                _ => {
                    out.extend(locale(LOCALE_SMONTHNAME1 + st.month as u32 - 1));
                    used = 4;
                }
            },
            b'q' => {
                out.extend(num((st.month + 2) / 3, false));
                used = 1;
            }
            b'y' => match n {
                1 => out.extend(num(doy, false)),
                2 | 3 => {
                    out.extend(num(st.year % 100, true));
                    used = 2;
                }
                _ => {
                    out.extend(w(&alloc::format!("{:04}", st.year)));
                    used = 4;
                }
            },
            b'h' => {
                let h = if twelve { (st.hour + 11) % 12 + 1 } else { st.hour };
                out.extend(num(h, n >= 2));
                used = n.min(2);
                hours = true;
            }
            b'n' => {
                out.extend(num(st.minute, n >= 2));
                used = n.min(2);
                hours = false;
            }
            b's' => {
                out.extend(num(st.second, n >= 2));
                used = n.min(2);
                hours = false;
            }
            b't' if n >= 5 => {
                out.extend(time_form(&st));
                used = 5;
            }
            b'/' => {
                for _ in 0..n {
                    out.extend(locale(0x1d));
                }
            }
            b':' => {
                for _ in 0..n {
                    out.extend(locale(0x1e));
                }
            }
            _ => {
                literal(&t[i], &mut out);
                used = 1;
            }
        }
        i += used.max(1);
    }
    Ok(out)
}

// ---- Strings.

fn text(s: &[u16], t: &[Tok]) -> Vec<u16> {
    let has = |c: u8| t.contains(&Tok::Ch(c));
    let s: Vec<u16> = if has(b'<') || has(b'>') {
        let up = has(b'>');
        s.iter().map(|&c| if c < 0x80 { (if up { (c as u8).to_ascii_uppercase() } else { (c as u8).to_ascii_lowercase() }) as u16 } else { case(c, up) }).collect()
    } else {
        s.to_vec()
    };
    let places = t.iter().filter(|x| matches!(x, Tok::Ch(b'@' | b'&'))).count();
    let mut out = Vec::new();
    // Filled from the right, unless '!' says from the left.
    let left = has(b'!');
    let skip = if left { 0 } else { places.saturating_sub(s.len()) };
    let extra = s.len().saturating_sub(places);
    let (mut seen, mut next) = (0, 0);
    if places == 0 {
        out.extend_from_slice(&s);
    }
    for x in t {
        match x {
            Tok::Ch(c @ (b'@' | b'&')) => {
                if seen >= skip && next < s.len() {
                    // (What there are no places for goes with the first.)
                    let n = if !left && next == 0 { 1 + extra } else { 1 };
                    out.extend_from_slice(&s[next..next + n]);
                    next += n;
                } else if *c == b'@' {
                    out.push(b' ' as u16);
                }
                seen += 1;
            }
            Tok::Ch(b'<' | b'>' | b'!') => {}
            x => literal(x, &mut out),
        }
    }
    if left && places > 0 {
        out.extend_from_slice(&s[next..]);
    }
    out
}

fn case(c: u16, up: bool) -> u16 {
    let Some(ch) = char::from_u32(c as u32) else { return c };
    let mut b = [0u16; 2];
    let r = if up { ch.to_uppercase().next() } else { ch.to_lowercase().next() };
    r.filter(|r| r.len_utf16() == 1).map_or(c, |r| r.encode_utf16(&mut b)[0])
}

/// A named format's, or None.
fn named(v: &Val, f: &[u16]) -> Option<Result<Vec<u16>, u32>> {
    let name: String = String::from_utf16_lossy(f).trim().to_ascii_lowercase();
    let num = |f: &str| number(v, &sections(&w(f)));
    let day = |f: &str| date(v, &sections(&w(f))[0], 0, 0);
    let yes = |a: &str, b: &str| to_float(v).map(|x| w(if x != 0.0 { a } else { b }));
    Some(match name.as_str() {
        "general number" => to_number(v).and_then(|n| match v {
            Val::Cy(_) | Val::Dec(..) => to_string(v),
            _ => to_string(&n),
        }),
        "currency" => {
            let c = String::from_utf16_lossy(&locale(LOCALE_SCURRENCY));
            num(&alloc::format!("\"{c}\"#,##0.00;(\"{c}\"#,##0.00)"))
        }
        "fixed" => num("0.00"),
        "standard" => num("#,##0.00"),
        "percent" => num("0.00%"),
        "scientific" => num("0.00E+00"),
        "yes/no" => yes("Yes", "No"),
        "true/false" => yes("True", "False"),
        "on/off" => yes("On", "Off"),
        "general date" => day("c"),
        "long date" => day("dddddd"),
        "medium date" => day("dd-mmm-yy"),
        "short date" => day("ddddd"),
        "long time" => day("ttttt"),
        "medium time" => day("hh:nn AM/PM"),
        "short time" => day("hh:nn"),
        _ => return None,
    })
}

unsafe fn format(v: *const Variant, f: &[u16], first: i32, week: i32) -> Result<Vec<u16>, u32> {
    let v = unsafe { value(v)? };
    if f.is_empty() {
        return match v {
            Val::Null => Ok(Vec::new()),
            _ => to_string(&v),
        };
    }
    let is_null = matches!(v, Val::Null);
    if !is_null && !matches!(v, Val::Empty) {
        if let Some(r) = named(&v, f) {
            // A string that is no number stays as it is.
            return match (r, &v) {
                (Err(_), Val::Str(s)) => Ok(s.clone()),
                (r, _) => r,
            };
        }
    } else if named(&Val::Int(0), f).is_some() {
        return Ok(Vec::new());
    }
    let sec = sections(f);
    let k = sec.iter().map(|s| kind(s)).find(|k| *k != Kind::None).unwrap_or(Kind::None);
    if is_null {
        // The fourth section of a number's, the second of a string's.
        let s = match k {
            Kind::Text => sec.get(1),
            _ => sec.get(3),
        };
        return Ok(s.map_or(Vec::new(), |s| text(&[], s)));
    }
    let r = match k {
        Kind::Number => number(&if matches!(v, Val::Empty) { Val::Int(0) } else { read_again(&v) }, &sec),
        Kind::Date => date(&read_again(&v), &sec[0], first, week),
        Kind::Text => {
            let s = to_string(&v)?;
            let t = if s.is_empty() && sec.get(1).is_some_and(|s| !s.is_empty()) { &sec[1] } else { &sec[0] };
            return Ok(text(&s, t));
        }
        Kind::None => {
            // Only text: the section the value's sign picks.
            if matches!(v, Val::Str(_)) && Digits::of(&v).is_err() {
                return to_string(&v);
            }
            number(&read_again(&v), &sec)
        }
    };
    match (r, v) {
        (Err(_), Val::Str(s)) => Ok(s),
        (r, _) => r,
    }
}

/// A string as the number it is, for the formats that want one.
fn read_again(v: &Val) -> Val {
    match v {
        Val::Null | Val::Empty => Val::Int(0),
        Val::Int(i) => Val::Int(*i),
        Val::Float(f) => Val::Float(*f),
        Val::Date(f) => Val::Date(*f),
        Val::Cy(c) => Val::Cy(*c),
        Val::Dec(m, s) => Val::Dec(*m, *s),
        Val::Bool(b) => Val::Int(-(*b as i128)),
        Val::Str(s) => match to_number(v) {
            Ok(n) => n,
            Err(_) => oledate::parse_date(s, 0).map_or(Val::Str(s.clone()), Val::Date),
        },
        Val::Object(p) => Val::Object(*p),
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarFormat(v: *const Variant, f: *const u16, first: i32, week: i32, _flags: u32, out: *mut *mut u16) -> u32 {
    unsafe { give(format(v, wstr(f), first, week), out) }
}

/// VarTokenizeFormatString: here the tokens are the format itself after
/// its length, first day and first week.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarTokenizeFormatString(f: *const u16, tok: *mut u8, size: i32, first: i32, week: i32, _lcid: u32, used: *mut i32) -> u32 {
    let f = unsafe { wstr(f) };
    let n = 12 + f.len() * 2;
    if !used.is_null() {
        unsafe { *used = n as i32 };
    }
    if tok.is_null() || size < n as i32 {
        return TYPE_E_BUFFERTOOSMALL;
    }
    unsafe {
        (tok as *mut [i32; 3]).write_unaligned([f.len() as i32, first, week]);
        core::ptr::copy_nonoverlapping(f.as_ptr() as *const u8, tok.add(12), f.len() * 2);
    }
    S_OK
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarFormatFromTokens(v: *const Variant, f: *const u16, tok: *const u8, _flags: u32, out: *mut *mut u16, _lcid: u32) -> u32 {
    if tok.is_null() {
        return unsafe { give(format(v, wstr(f), 0, 0), out) };
    }
    let [n, first, week] = unsafe { (tok as *const [i32; 3]).read_unaligned() };
    let s: Vec<u16> = (0..n.max(0) as usize).map(|i| unsafe { (tok.add(12 + i * 2) as *const u16).read_unaligned() }).collect();
    unsafe { give(format(v, &s, first, week), out) }
}

/// The digits of VarFormatNumber and its like: `digits` decimals (-1:
/// the locale's), `lead` a 0 before the point, `group` the thousands
/// (-2: the locale's, yes); the text and whether it is negative.
fn plain(mut d: Digits, digits: i32, lead: i32, group: i32) -> (Vec<u16>, bool) {
    let n = if digits < 0 { 2 } else { digits };
    d.round(n);
    let mut out = Vec::new();
    let have = d.exp.max(0);
    if have == 0 && lead != 0 {
        out.push(b'0' as u16);
    }
    for p in (0..have).rev() {
        out.push((b'0' + d.at(p)) as u16);
        if group != 0 && p > 0 && p % 3 == 0 {
            out.push(b',' as u16);
        }
    }
    if n > 0 {
        out.push(b'.' as u16);
        for p in 1..=n {
            out.push((b'0' + d.at(-p)) as u16);
        }
    }
    (out, d.neg && !d.zero())
}

/// `before` and `after` the digits, the sign a minus or parentheses.
fn dress(t: (Vec<u16>, bool), paren: bool, before: &[u16], after: &str) -> Vec<u16> {
    let (s, neg) = t;
    let mut out = Vec::new();
    if neg {
        out.push(if paren { b'(' } else { b'-' } as u16);
    }
    out.extend_from_slice(before);
    out.extend(s);
    out.extend(w(after));
    if neg && paren {
        out.push(b')' as u16);
    }
    out
}

unsafe fn digits_of(v: *const Variant) -> Result<Option<Digits>, u32> {
    Ok(match unsafe { value(v)? } {
        Val::Null | Val::Empty => None,
        v => Some(Digits::of(&read_again(&v))?),
    })
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarFormatNumber(v: *const Variant, digits: i32, lead: i32, paren: i32, group: i32, _flags: u32, out: *mut *mut u16) -> u32 {
    let r = unsafe { digits_of(v) }.map(|d| d.map_or(Vec::new(), |d| dress(plain(d, digits, lead, group), paren == -1, &[], "")));
    unsafe { give(r, out) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarFormatPercent(v: *const Variant, digits: i32, lead: i32, paren: i32, group: i32, _flags: u32, out: *mut *mut u16) -> u32 {
    let r = unsafe { digits_of(v) }.map(|d| {
        d.map_or(Vec::new(), |mut d| {
            if !d.zero() {
                d.exp += 2;
            }
            dress(plain(d, digits, lead, group), paren == -1, &[], "%")
        })
    });
    unsafe { give(r, out) }
}

/// (A negative sum is in parentheses unless told otherwise.)
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarFormatCurrency(v: *const Variant, digits: i32, lead: i32, paren: i32, group: i32, _flags: u32, out: *mut *mut u16) -> u32 {
    let r = unsafe { digits_of(v) }.map(|d| d.map_or(Vec::new(), |d| dress(plain(d, digits, lead, group), paren != 0, &locale(LOCALE_SCURRENCY), "")));
    unsafe { give(r, out) }
}

/// VarFormatDateTime: 0 general, 1 long date, 2 short date, 3 long
/// time, 4 short time.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarFormatDateTime(v: *const Variant, form: i32, _flags: u32, out: *mut *mut u16) -> u32 {
    let f = match form {
        0 => "c",
        1 => "dddddd",
        2 => "ddddd",
        3 => "ttttt",
        4 => "hh:nn",
        _ => return E_INVALIDARG,
    };
    let r = unsafe { value(v) }.and_then(|v| match v {
        Val::Null | Val::Empty => Ok(Vec::new()),
        v => date(&read_again(&v), &sections(&w(f))[0], 0, 0),
    });
    unsafe { give(r, out) }
}

/// VarWeekdayName: day `day` of a week that starts on `first` (1 Sunday;
/// 0 the locale's first day, Sunday here).
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarWeekdayName(day: i32, abbrev: i32, first: i32, _flags: u32, out: *mut *mut u16) -> u32 {
    if !(1..=7).contains(&day) || !(0..=7).contains(&first) {
        return E_INVALIDARG;
    }
    let sunday0 = (day - 1 + first.max(1) - 1) % 7;
    let base = if abbrev != 0 { LOCALE_SABBREVDAYNAME1 } else { LOCALE_SDAYNAME1 };
    unsafe { give(Ok(locale(base + (sunday0 as u32 + 6) % 7)), out) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarMonthName(month: i32, abbrev: i32, _flags: u32, out: *mut *mut u16) -> u32 {
    if !(1..=12).contains(&month) {
        return E_INVALIDARG;
    }
    let base = if abbrev != 0 { LOCALE_SABBREVMONTHNAME1 } else { LOCALE_SMONTHNAME1 };
    unsafe { give(Ok(locale(base + month as u32 - 1)), out) }
}

/// GetAltMonthNames: a language's other month names (the genitive ones
/// of Polish and Russian, the Hijri calendar's): none here.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetAltMonthNames(_lcid: u32, names: *mut usize) -> u32 {
    if names.is_null() {
        return E_INVALIDARG;
    }
    unsafe { *names = 0 };
    S_OK
}
