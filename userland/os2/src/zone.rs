//! The time zone (RS2API 29, `Rs2TimeZone`; the kernel's rtc.rs) and
//! CONFIG.SYS's `SET TZ=` and `RTC=`, for TIMEZONE, the System Clock and
//! the Win32 layer.

use alloc::string::String;
use alloc::vec::Vec;

pub use timezone::{find, Zone, ZoneInfo, ZONES};

use crate::configsys;

unsafe extern "C" {
    #[link_name = "RS2API.29"]
    fn Rs2TimeZone(func: u32, flags: u32, buf: *mut u8, cb: u32) -> u32;
}

const F_KNOWN: u32 = 1;
const F_DST: u32 = 2;
const F_RTC_UTC: u32 = 4;

/// The time zone in use.
#[derive(Clone, Default)]
pub struct State {
    /// Minutes west of UTC now; None: no time zone is set.
    pub west: Option<i32>,
    pub dst: bool,
    /// The hardware clock holds UTC, not local time.
    pub rtc_utc: bool,
    /// The `TZ` value; empty: none.
    pub tz: String,
}

pub fn query() -> State {
    let mut b = [0u8; 8 + timezone::MAX_TZ + 1];
    if unsafe { Rs2TimeZone(0, 0, b.as_mut_ptr(), b.len() as u32) } != 0 {
        return State::default();
    }
    let f = u32::from_le_bytes([b[0], b[1], b[2], b[3]]);
    let west = i32::from_le_bytes([b[4], b[5], b[6], b[7]]);
    State {
        west: (f & F_KNOWN != 0).then_some(west),
        dst: f & F_DST != 0,
        rtc_utc: f & F_RTC_UTC != 0,
        tz: b[8..].iter().take_while(|&&c| c != 0).map(|&c| c as char).collect(),
    }
}

impl State {
    /// Its rules: UTC all year when no zone is set.
    pub fn zone(&self) -> Zone {
        Zone::parse(&self.tz).unwrap_or(Zone::fixed(self.west.unwrap_or(0) * 60))
    }
}

/// Use the `TZ` value `tz` (empty: none) from now on, until the next boot.
pub fn set(tz: &str, rtc_utc: bool) -> u32 {
    let mut b: Vec<u8> = tz.bytes().collect();
    b.push(0);
    unsafe { Rs2TimeZone(1, if rtc_utc { F_RTC_UTC } else { 0 }, b.as_mut_ptr(), 0) }
}

/// What CONFIG.SYS says: the `TZ` value and whether the hardware clock
/// holds UTC.
pub fn saved() -> (String, bool) {
    let text = configsys::read().unwrap_or_default();
    let tz = configsys::get(&text, "SET TZ").unwrap_or_default();
    let rtc = configsys::get(&text, "RTC").is_some_and(|v| v.eq_ignore_ascii_case(b"UTC"));
    (tz.iter().map(|&b| b as char).collect(), rtc)
}

/// Write both into CONFIG.SYS; 0 or the error.
pub fn save(tz: &str, rtc_utc: bool) -> u32 {
    let Some(old) = configsys::read() else { return 2 };
    let t = configsys::with(&old, "SET TZ", (!tz.is_empty()).then_some(tz.as_bytes()));
    let t = configsys::with(&t, "RTC", rtc_utc.then_some(b"UTC"));
    if t == old { 0 } else { configsys::write(&t) }
}

/// A zone's `TZ` value in OS/2's form, as it goes into CONFIG.SYS.
pub fn os2_tz(z: &Zone) -> String {
    let mut s = String::new();
    let _ = z.write_os2(&mut s);
    s
}

/// "UTC+10:00" for minutes west of UTC.
pub fn offset_text(west: i32) -> String {
    let a = west.abs();
    alloc::format!("UTC{}{:02}:{:02}", if west > 0 { '-' } else { '+' }, a / 60, a % 60)
}
