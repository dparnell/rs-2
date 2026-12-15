//! The time zone: DosGetDateTime's offset, the clock going forward and
//! back with daylight saving time (and the hardware clock with it, whose
//! time the clock is compared with four times a second), Rs2TimeZone.
//! Clock and zone are put back afterwards.

use os2::zone::{self, Zone};
use os2::*;

use crate::check;

fn now() -> DateTime {
    let mut dt = DateTime::default();
    unsafe { DosGetDateTime(&mut dt) };
    dt
}

fn secs(d: &DateTime) -> i64 {
    timezone::days_from_civil(d.year as i64, d.month as i64, d.day as i64) * 86_400 + d.hours as i64 * 3600 + d.minutes as i64 * 60 + d.seconds as i64
}

fn set(y: u16, m: u8, d: u8, (hours, minutes, seconds): (u8, u8, u8), timezone: i16) -> u32 {
    let dt = DateTime { hours, minutes, seconds, hundredths: 0, day: d, month: m, year: y, timezone, weekday: 0 };
    unsafe { DosSetDateTime(&dt) }
}

/// Local time `want` (the minute; near its start or end) and the offset.
fn is(name: &str, want: (u8, u8), west: i16) {
    let d = now();
    let ok = (d.hours, d.minutes) == want && d.timezone == west && !(8..58).contains(&d.seconds);
    if !ok {
        println!("    {}-{}-{} {}:{:02}:{:02}, zone {}", d.year, d.month, d.day, d.hours, d.minutes, d.seconds, d.timezone);
    }
    check(name, ok);
}

pub fn run() {
    let old = zone::query();
    let t0 = now();
    let mut ms0 = 0u32;
    unsafe { DosQuerySysInfo(14, 14, &mut ms0, 4) };
    let sleep = |ms| unsafe { DosSleep(ms) };

    check("Rs2TimeZone refuses nonsense", zone::set("NO ZONE", false) == 87 && zone::query().tz == old.tz);
    check("Rs2TimeZone: none", zone::set("", false) == 0 && now().timezone == -1);
    check("DosSetDateTime without a zone", set(2026, 1, 15, (12, 0, 0), -1) == 0);
    is("noon, no zone", (12, 0), -1);

    let ny = "EST5EDT,3,2,0,7200,11,1,0,7200,3600";
    check("Rs2TimeZone: New York", zone::set(ny, false) == 0 && zone::query().tz == ny);
    is("a first zone leaves local time", (12, 0), 300);
    check("DosSetDateTime in summer", set(2026, 7, 15, (12, 0, 0), -1) == 0);
    is("noon in summer", (12, 0), 240);

    set(2026, 3, 8, (1, 59, 58), -1);
    is("before the change in March", (1, 59), 300);
    sleep(3500);
    is("the clock goes forward", (3, 0), 240);
    // The hardware clock has followed, or the clock would be pulled back.
    sleep(1500);
    is("and stays there", (3, 0), 240);
    check("no zone again", zone::set("", false) == 0);
    sleep(1000);
    is("the hardware clock went forward", (3, 0), -1);

    zone::set(ny, false);
    set(2026, 11, 1, (1, 59, 58), 240);
    is("before the change in November", (1, 59), 240);
    sleep(3500);
    is("the clock goes back", (1, 0), 300);
    sleep(1500);
    is("and stays back", (1, 0), 300);
    set(2026, 11, 1, (1, 30, 0), 240);
    is("the hour's first pass", (1, 30), 240);
    set(2026, 11, 1, (1, 30, 0), -1);
    is("its second pass", (1, 30), 300);

    set(2026, 7, 15, (12, 0, 0), -1);
    zone::set("IST-5:30", false);
    is("another zone moves local time", (21, 30), -330);
    sleep(1500);
    is("and the hardware clock", (21, 30), -330);
    zone::set("IST-5:30", true);
    is("a hardware clock said to hold UTC", (3, 0), -330);
    set(2026, 7, 15, (9, 0, 0), -1);
    zone::set("", true);
    sleep(1000);
    is("is set to UTC", (3, 30), -1);

    // Back to the real time.
    zone::set(&old.tz, old.rtc_utc);
    let mut ms = 0u32;
    unsafe { DosQuerySysInfo(14, 14, &mut ms, 4) };
    let z = if old.west.is_some() { old.zone() } else { Zone::fixed(0) };
    let west = if t0.timezone == -1 { 0 } else { t0.timezone as i64 * 60 };
    let utc = secs(&t0) + west + (ms.wrapping_sub(ms0) as i64 + 500) / 1000;
    let local = z.to_local(utc);
    let (y, m, d) = timezone::civil_from_days(local.div_euclid(86_400));
    let s = local.rem_euclid(86_400);
    let hms = ((s / 3600) as u8, (s / 60 % 60) as u8, (s % 60) as u8);
    let back = old.west.map_or(-1, |_| (z.offset(utc).0 / 60) as i16);
    check("clock put back", set(y as u16, m as u8, d as u8, hms, back) == 0 && zone::query().tz == old.tz);
}
