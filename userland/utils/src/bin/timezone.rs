//! TIMEZONE: show and change the time zone (rs2's own).
//!
//!   TIMEZONE                            the zone, the time, the next change
//!   TIMEZONE /LIST                      the zones known by name
//!   TIMEZONE /SET:zone [/RTC:UTC|LOCAL] [/SAVE]
//!
//! A zone is a name of the list (Australia/Sydney, or just Sydney), a TZ
//! value (AEST-10AEDT,10,1,0,7200,4,1,0,10800,3600) or NONE. The zone at
//! boot is CONFIG.SYS's SET TZ=; the System Clock's settings change the
//! same.
#![no_std]
#![no_main]
extern crate alloc;
use alloc::format;
use alloc::string::String;
use os2::zone::{self, State, Zone};
use utils::*;
os2::entry!(main);

fn usage() {
    out(concat!(
        "TIMEZONE shows and changes the time zone.\r\n",
        "Syntax:\r\n",
        "  TIMEZONE [/SET:zone] [/RTC:UTC|LOCAL] [/SAVE] [/LIST]\r\n",
        "where:\r\n",
        "  SET:zone   Uses the zone now: a name that /LIST shows (or its last part),\r\n",
        "             a TZ value, or NONE.\r\n",
        "  RTC:UTC    Says that the computer's hardware clock holds UTC;\r\n",
        "  RTC:LOCAL  that it holds local time.\r\n",
        "  SAVE       Also uses them when the system starts (SET TZ= and RTC= in\r\n",
        "             CONFIG.SYS).\r\n",
        "  LIST       Lists the zones.\r\n",
    ));
}

fn now() -> os2::DateTime {
    let mut dt = os2::DateTime::default();
    unsafe { os2::DosGetDateTime(&mut dt) };
    dt
}

/// "2026-10-04 03:00" for seconds since 1970.
fn text(t: i64) -> String {
    let days = t.div_euclid(86_400);
    let s = t.rem_euclid(86_400);
    let (y, m, d) = timezone::civil_from_days(days);
    format!("{y}-{m:02}-{d:02} {:02}:{:02}", s / 3600, s / 60 % 60)
}

fn show(s: &State) {
    let dt = now();
    let z = s.zone();
    match s.west {
        None => outln("Time zone:       not set (local time is taken as UTC)"),
        Some(w) => {
            let mut names = String::new();
            for i in zone::ZONES.iter().filter(|i| Zone::parse(i.tz) == Some(z)) {
                if !names.is_empty() {
                    names += ", ";
                }
                names += i.name;
            }
            outln(&format!("Time zone:       {}", if s.tz.is_empty() { "set by a program" } else { &s.tz }));
            if !names.is_empty() {
                outln(&format!("                 ({names})"));
            }
            let dst = if s.dst { ", daylight saving time" } else { "" };
            outln(&format!("Now:             {} {}{dst}", zone::offset_text(w), z.abbreviation(s.dst)));
        }
    }
    outln(&format!("Local time:      {}-{:02}-{:02} {:02}:{:02}:{:02}", dt.year, dt.month, dt.day, dt.hours, dt.minutes, dt.seconds));
    let utc = timezone::days_from_civil(dt.year as i64, dt.month as i64, dt.day as i64) * 86_400
        + dt.hours as i64 * 3600
        + dt.minutes as i64 * 60
        + s.west.unwrap_or(0) as i64 * 60;
    if s.west.is_some() {
        outln(&format!("UTC:             {}", text(utc)));
    }
    let next = (0..2).filter_map(|k| z.changes(dt.year as i64 + k)).flat_map(|(a, b)| [a, b]).filter(|&t| t > utc).min();
    if let Some(t) = next {
        let dst = z.offset(t).1;
        outln(&format!("Next change:     {} to {}", text(t - z.offset(t - 1).0 as i64), z.abbreviation(dst)));
    }
    outln(&format!("Hardware clock:  {}", if s.rtc_utc { "UTC" } else { "local time" }));
    let (tz, rtc) = zone::saved();
    if tz != s.tz || rtc != s.rtc_utc {
        let tz = if tz.is_empty() { String::from("no SET TZ=") } else { format!("SET TZ={tz}") };
        outln(&format!("At start-up:     {tz}, hardware clock {} (CONFIG.SYS)", if rtc { "UTC" } else { "local time" }));
    }
}

fn list() {
    for i in zone::ZONES {
        let Some(z) = Zone::parse(i.tz) else { continue };
        outln(&format!("{}  {:<32}{}{}", zone::offset_text(z.west / 60), i.id, i.name, if z.dst.is_some() { " (DST)" } else { "" }));
    }
}

/// The TZ value for what was typed after /SET:.
fn lookup(s: &str) -> Option<String> {
    if s.eq_ignore_ascii_case("NONE") {
        return Some(String::new());
    }
    match zone::find(s) {
        Some(i) => Zone::parse(i.tz).map(|z| zone::os2_tz(&z)),
        None => Zone::parse(s).map(|_| String::from(s)),
    }
}

fn main(s: &os2::Startup) -> u32 {
    let mut set = None;
    let mut rtc = None;
    let mut save = false;
    for a in args(s) {
        let Some(o) = a.strip_prefix('/').or_else(|| a.strip_prefix('-')) else {
            usage();
            return 1;
        };
        let (key, val) = o.split_once(':').unwrap_or((o, ""));
        match key.to_ascii_uppercase().as_str() {
            "SET" => match lookup(val) {
                Some(tz) => set = Some(tz),
                None => {
                    eprint(&format!("TIMEZONE: {val} is not a time zone (TIMEZONE /LIST shows them)\r\n"));
                    return 87;
                }
            },
            "RTC" if val.eq_ignore_ascii_case("UTC") => rtc = Some(true),
            "RTC" if val.eq_ignore_ascii_case("LOCAL") => rtc = Some(false),
            "SAVE" => save = true,
            "LIST" => {
                list();
                return 0;
            }
            k => {
                usage();
                return if k == "?" { 0 } else { 1 };
            }
        }
    }
    let mut st = zone::query();
    if set.is_some() || rtc.is_some() {
        let rc = zone::set(&set.unwrap_or(st.tz), rtc.unwrap_or(st.rtc_utc));
        if rc != 0 {
            error(rc);
            return rc;
        }
        st = zone::query();
    }
    if save {
        let rc = zone::save(&st.tz, st.rtc_utc);
        if rc != 0 {
            eprint("TIMEZONE: CONFIG.SYS could not be changed\r\n");
            error(rc);
            return rc;
        }
    }
    show(&st);
    0
}
