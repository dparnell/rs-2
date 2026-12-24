//! CMOS real-time clock and the system clock.
//!
//! The system clock is the CMOS clock read once, then the uptime counter
//! (milliseconds) added to it, so that the time is monotonic and has
//! milliseconds (the CMOS clock has only seconds). `BASE` is the clock's
//! time (milliseconds since 1970) at uptime 0. Until the first second edge
//! of the CMOS clock is seen (the timer interrupt watches for it in the
//! first second after boot: tick()), `BASE` is the start of the second read
//! at boot. After that, resync() (four times a second) compares with the
//! CMOS clock and moves the clock forward when it fell behind (lost timer
//! ticks) or holds it back when it ran ahead; `LAST` keeps the times handed
//! out from going backwards (only DosSetDateTime may move the clock back).
//!
//! The system clock is UTC; local time, which OS/2 programs are given, is
//! [`WEST`] seconds behind it. That follows the time zone (CONFIG.SYS's
//! `SET TZ=`, [`set_zone`]): the timer moves it when daylight saving time
//! starts or ends ([`zone_tick`]). The CMOS clock holds local time, as
//! OS/2 keeps it, and is put forward or back with it, or UTC with
//! `RTC=UTC`. Without a time zone local time is taken as UTC.

use core::sync::atomic::{AtomicBool, AtomicI32, AtomicU64, AtomicU8, Ordering};

use timezone::Zone;

use crate::arch::{inb, outb};
use crate::sync::{Mutex, SpinLock};

#[derive(Clone, Copy, Debug, Default)]
pub struct DateTime {
    pub year: u16,
    pub month: u8,
    pub day: u8,
    pub hour: u8,
    pub minute: u8,
    pub second: u8,
    /// 0 = Sunday.
    pub weekday: u8,
}

fn cmos(reg: u8) -> u8 {
    unsafe {
        outb(0x70, reg);
        inb(0x71)
    }
}

/// Read one CMOS register (thread context), with the port pair locked.
pub(crate) fn cmos_read(reg: u8) -> u8 {
    lock_cmos();
    let v = cmos(reg);
    unlock_cmos();
    v
}

fn read_raw() -> [u8; 7] {
    while cmos(0x0a) & 0x80 != 0 {}
    [cmos(0x00), cmos(0x02), cmos(0x04), cmos(0x07), cmos(0x08), cmos(0x09), cmos(0x32)]
}

/// Serialises the CMOS index/data port pair: the timer interrupt reads the
/// clock too (tick()), so it only tries the lock.
/// Held with interrupts off, as a spin lock: a holder that a CPU's timer
/// interrupt (or another thread) could stop would leave others spinning
/// with interrupts off. The interrupt flag to restore is kept with it.
static CMOS_LOCK: AtomicBool = AtomicBool::new(false);
static CMOS_IF: AtomicBool = AtomicBool::new(false);

fn lock_cmos() {
    let irq = crate::arch::interrupts_enabled();
    crate::arch::disable_interrupts();
    while CMOS_LOCK.compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed).is_err() {
        core::hint::spin_loop();
        crate::smp::service_tlb();
    }
    CMOS_IF.store(irq, Ordering::Relaxed);
}

/// The lock if free (the timer interrupt: it may have interrupted a holder
/// on this CPU... which cannot be, interrupts being off while held, but
/// another CPU may hold it).
fn try_lock_cmos() -> bool {
    let irq = crate::arch::interrupts_enabled();
    crate::arch::disable_interrupts();
    if CMOS_LOCK.compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed).is_ok() {
        CMOS_IF.store(irq, Ordering::Relaxed);
        return true;
    }
    if irq {
        crate::arch::enable_interrupts();
    }
    false
}

fn unlock_cmos() {
    let irq = CMOS_IF.load(Ordering::Relaxed);
    CMOS_LOCK.store(false, Ordering::Release);
    if irq {
        crate::arch::enable_interrupts();
    }
}

/// Read the CMOS clock (to the second): UTC, milliseconds since 1970.
fn read_cmos() -> u64 {
    lock_cmos();
    read_locked()
}

/// Read the CMOS clock if nobody else is reading it (the timer interrupt
/// may have interrupted a reader on this processor).
fn try_read_cmos() -> Option<u64> {
    try_lock_cmos().then(read_locked)
}

fn read_locked() -> u64 {
    // Read until two consecutive reads agree (avoid update tearing).
    let mut a = read_raw();
    loop {
        let b = read_raw();
        if a == b {
            break;
        }
        a = b;
    }
    let status_b = cmos(0x0b);
    let west = CMOS_WEST.load(Ordering::Relaxed);
    unlock_cmos();
    let bcd = status_b & 0x04 == 0;
    let conv = |v: u8| if bcd { (v & 0x0f) + (v >> 4) * 10 } else { v };
    let mut hour = a[2];
    let pm = hour & 0x80 != 0;
    hour = conv(hour & 0x7f);
    if status_b & 0x02 == 0 && pm {
        hour = (hour % 12) + 12;
    }
    let century = if a[6] != 0 { conv(a[6]) as u16 } else { 20 };
    let year = century * 100 + conv(a[5]) as u16;
    let month = conv(a[4]);
    let day = conv(a[3]);
    let t = DateTime {
        year,
        month,
        day,
        hour,
        minute: conv(a[1]),
        second: conv(a[0]),
        weekday: weekday(year, month, day),
    };
    (unix_time(&t) as i64 + west as i64).max(0) as u64 * 1000
}

static BASE: AtomicU64 = AtomicU64::new(0);
static LAST: AtomicU64 = AtomicU64::new(0);
/// 0 = not read yet, 1 = read, waiting for a second edge, 2 = in phase.
static STATE: AtomicU8 = AtomicU8::new(0);
/// The CMOS second register read at boot (tick() waits for it to change).
static BOOT_SECOND: AtomicU8 = AtomicU8::new(0xff);
static STARTING: AtomicBool = AtomicBool::new(false);

/// The time zone, if known, and the `TZ` value it came from (its length
/// first; empty for one a program gave with DosSetDateTime).
static ZONE: SpinLock<(Option<Zone>, usize, [u8; timezone::MAX_TZ])> = SpinLock::new((None, 0, [0; timezone::MAX_TZ]));
/// Seconds local time is behind UTC now.
static WEST: AtomicI32 = AtomicI32::new(0);
/// Daylight saving time is in force.
static DST: AtomicBool = AtomicBool::new(false);
static ZONE_KNOWN: AtomicBool = AtomicBool::new(false);
/// The CMOS clock holds UTC (`RTC=UTC`).
static RTC_UTC: AtomicBool = AtomicBool::new(false);
/// Seconds the CMOS clock's time is behind UTC. Changed with the CMOS
/// lock held, together with the clock.
static CMOS_WEST: AtomicI32 = AtomicI32::new(0);
/// One setting of the clock or the zone at a time.
static SET: Mutex<()> = Mutex::new(());
/// The clock or the zone is being set: the timer leaves the CMOS clock.
static SETTING: AtomicBool = AtomicBool::new(false);

/// Read the CMOS clock to start the system clock (at boot).
pub fn start() {
    if STATE.load(Ordering::Acquire) != 0 || STARTING.swap(true, Ordering::AcqRel) {
        // Another CPU may be reading the clock: wait for it.
        while STATE.load(Ordering::Acquire) == 0 {
            core::hint::spin_loop();
        }
        return;
    }
    let cm = read_cmos();
    lock_cmos();
    BOOT_SECOND.store(cmos(0x00), Ordering::Relaxed);
    unlock_cmos();
    let up = mono_ms();
    BASE.store(cm.saturating_sub(up), Ordering::Release);
    STATE.store(1, Ordering::Release);
}

/// Called by the timer interrupt every millisecond: until the clock is in
/// phase with the CMOS clock, look for its second changing.
pub fn tick() {
    if STATE.load(Ordering::Acquire) != 1 {
        return;
    }
    if !try_lock_cmos() {
        return;
    }
    let busy = cmos(0x0a) & 0x80 != 0;
    let s = cmos(0x00);
    unlock_cmos();
    if busy || s == BOOT_SECOND.load(Ordering::Relaxed) {
        return;
    }
    // A new second has just begun: the second read at boot plus one.
    let up = mono_ms();
    let base = BASE.load(Ordering::Relaxed);
    let now = (base + up) / 1000 * 1000 + 1000;
    // A DosSetDateTime on another CPU since the load wins.
    if BASE.compare_exchange(base, now.saturating_sub(up).max(base), Ordering::AcqRel, Ordering::Relaxed).is_ok() {
        let _ = STATE.compare_exchange(1, 2, Ordering::AcqRel, Ordering::Relaxed);
    }
}

/// Compare the clock with the CMOS clock (called four times a second).
pub fn resync() {
    if STATE.load(Ordering::Acquire) != 2 {
        return;
    }
    let Some(cm) = try_read_cmos() else { return };
    let up = mono_ms();
    let base = BASE.load(Ordering::Relaxed);
    let now = base + up;
    // (compare_exchange: a DosSetDateTime on another CPU since the load
    // wins.)
    if now < cm {
        // Behind (timer ticks lost): catch up.
        let _ = BASE.compare_exchange(base, cm - up, Ordering::AcqRel, Ordering::Relaxed);
    } else if now >= cm + 1250 {
        // Ahead by more than the polling explains: hold back gently.
        let _ = BASE.compare_exchange(base, base - ((now - cm - 1000) / 4).max(1), Ordering::AcqRel, Ordering::Relaxed);
    }
}

/// Called by the timer four times a second: put local time forward or back
/// when daylight saving time starts or ends, and the CMOS clock after it.
pub fn zone_tick() {
    if !ZONE_KNOWN.load(Ordering::Acquire) || STATE.load(Ordering::Acquire) != 2 || SETTING.load(Ordering::SeqCst) {
        return;
    }
    let utc = ((BASE.load(Ordering::Acquire) + mono_ms()) / 1000) as i64;
    adopt_offset(utc);
    let want = cmos_west_wanted();
    if CMOS_WEST.load(Ordering::Relaxed) == want || !try_lock_cmos() {
        return;
    }
    // Early in a second only: the CMOS clock counts on from here, and
    // would be late by the part of the second gone.
    let now = BASE.load(Ordering::Acquire) + mono_ms();
    if !SETTING.load(Ordering::SeqCst) && now % 1000 < 400 {
        CMOS_WEST.store(want, Ordering::Relaxed);
        write_locked(&from_unix(local_secs(now, want)));
    }
    unlock_cmos();
}

/// Set local time's offset to the one in force at `utc`.
fn adopt_offset(utc: i64) {
    let (west, dst) = ZONE.lock().0.map_or((0, false), |z| z.offset(utc));
    WEST.store(west, Ordering::Release);
    DST.store(dst, Ordering::Relaxed);
}

fn cmos_west_wanted() -> i32 {
    if RTC_UTC.load(Ordering::Relaxed) { 0 } else { WEST.load(Ordering::Relaxed) }
}

fn local_secs(utc_ms: u64, west: i32) -> u32 {
    (utc_ms as i64 / 1000 - west as i64).clamp(0, u32::MAX as i64) as u32
}

/// The time zone and what the CMOS clock holds, as Rs2TimeZone gives them.
pub struct ZoneState {
    /// Minutes west of UTC now; None: not known.
    pub west: Option<i32>,
    pub dst: bool,
    pub rtc_utc: bool,
    /// The `TZ` value (empty if there is none).
    pub tz: alloc::vec::Vec<u8>,
}

pub fn zone_state() -> ZoneState {
    let tz = {
        let z = ZONE.lock();
        (z.1, z.2)
    };
    ZoneState {
        west: timezone_minutes().map(i32::from),
        dst: DST.load(Ordering::Relaxed),
        rtc_utc: RTC_UTC.load(Ordering::Relaxed),
        tz: tz.1[..tz.0].to_vec(),
    }
}

/// DATETIME's time zone: minutes west of UTC, None if not known.
pub fn timezone_minutes() -> Option<i16> {
    ZONE_KNOWN.load(Ordering::Acquire).then(|| (WEST.load(Ordering::Relaxed) / 60) as i16)
}

/// Set the time zone to the `TZ` value `tz` (empty: none) and say what the
/// CMOS clock holds. False if it is not a time zone: nothing changes.
///
/// From one zone to another the clock stays right and local time moves.
/// When there was no zone, or the CMOS clock is now said to hold the other
/// kind of time, the CMOS clock is right and is read anew: the same as a
/// start of the system with these settings.
pub fn set_zone(tz: &str, rtc_utc: bool) -> bool {
    let tz = tz.trim();
    let zone = match Zone::parse(tz) {
        Some(z) => Some(z),
        None if tz.is_empty() => None,
        None => return false,
    };
    let _g = SET.lock();
    start();
    SETTING.store(true, Ordering::SeqCst);
    let keep = zone.is_some() && ZONE_KNOWN.load(Ordering::Relaxed) && rtc_utc == RTC_UTC.load(Ordering::Relaxed);
    {
        let mut z = ZONE.lock();
        z.0 = zone;
        z.1 = tz.len();
        z.2[..tz.len()].copy_from_slice(tz.as_bytes());
    }
    RTC_UTC.store(rtc_utc, Ordering::Relaxed);
    if keep {
        // The timer sets the CMOS clock.
        adopt_offset(((BASE.load(Ordering::Acquire) + mono_ms()) / 1000) as i64);
    } else {
        lock_cmos();
        let up = mono_ms();
        // What the CMOS clock shows, with milliseconds.
        let shown = (BASE.load(Ordering::Acquire) + up) as i64 - CMOS_WEST.load(Ordering::Relaxed) as i64 * 1000;
        let secs = shown.div_euclid(1000);
        let utc = zone.filter(|_| !rtc_utc).map_or(secs, |z| z.to_utc(secs));
        CMOS_WEST.store((utc - secs) as i32, Ordering::Relaxed);
        BASE.store((utc * 1000 + shown.rem_euclid(1000) - up as i64).max(0) as u64, Ordering::Release);
        unlock_cmos();
        adopt_offset(utc);
        LAST.store(0, Ordering::Release);
    }
    ZONE_KNOWN.store(zone.is_some(), Ordering::Release);
    SETTING.store(false, Ordering::SeqCst);
    true
}

/// Local time (seconds since 1970) at `utc`, with the offset of that day:
/// file times of file systems that keep UTC.
pub fn utc_to_local(utc: i64) -> i64 {
    let z = ZONE.lock().0;
    z.map_or(utc, |z| z.to_local(utc))
}

/// UTC for a local time (seconds since 1970).
pub fn local_to_utc(local: i64) -> i64 {
    let z = ZONE.lock().0;
    z.map_or(local, |z| z.to_utc(local))
}

/// The time in milliseconds since 1970-01-01 00:00:00, local time.
pub fn now_ms() -> u64 {
    (utc_ms() as i64 - WEST.load(Ordering::Acquire) as i64 * 1000).max(0) as u64
}

/// The time in milliseconds since 1970-01-01 00:00:00 UTC.
pub fn utc_ms() -> u64 {
    start();
    let t = BASE.load(Ordering::Acquire) + mono_ms();
    let last = LAST.fetch_max(t, Ordering::AcqRel);
    t.max(last)
}

/// The current date and time.
pub fn now() -> DateTime {
    from_unix((now_ms() / 1000) as u32)
}

/// The current date and time with hundredths of a second.
pub fn now_hundredths() -> (DateTime, u8) {
    let ms = now_ms();
    (from_unix((ms / 1000) as u32), ((ms % 1000) / 10) as u8)
}

/// The date and time of a count of seconds since 1970.
pub fn from_unix(secs: u32) -> DateTime {
    let days = (secs / 86400) as i64;
    let rem = secs % 86400;
    // Civil date from days since 1970-01-01 (Howard Hinnant's algorithm).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u8;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u8;
    let y = (yoe + era * 400 + if m <= 2 { 1 } else { 0 }) as u16;
    DateTime {
        year: y,
        month: m,
        day: d,
        hour: (rem / 3600) as u8,
        minute: (rem / 60 % 60) as u8,
        second: (rem % 60) as u8,
        weekday: weekday(y, m, d),
    }
}

fn cmos_write(reg: u8, v: u8) {
    unsafe {
        outb(0x70, reg);
        outb(0x71, v);
    }
}

/// Write the CMOS clock (its lock held).
fn write_locked(t: &DateTime) {
    let status_b = cmos(0x0b);
    let bcd = status_b & 0x04 == 0;
    let enc = |v: u8| if bcd { (v / 10) << 4 | (v % 10) } else { v };
    let mut hour = t.hour;
    if status_b & 0x02 == 0 {
        // 12-hour mode: 1-12 with bit 7 for PM.
        let pm = hour >= 12;
        hour %= 12;
        if hour == 0 {
            hour = 12;
        }
        hour = enc(hour) | if pm { 0x80 } else { 0 };
    } else {
        hour = enc(hour);
    }
    // Hold updates while writing.
    cmos_write(0x0b, status_b | 0x80);
    cmos_write(0x00, enc(t.second));
    cmos_write(0x02, enc(t.minute));
    cmos_write(0x04, hour);
    cmos_write(0x07, enc(t.day));
    cmos_write(0x08, enc(t.month));
    cmos_write(0x09, enc((t.year % 100) as u8));
    cmos_write(0x32, enc((t.year / 100) as u8));
    cmos_write(0x0b, status_b & !0x80);
}

/// Set the clock (DosSetDateTime, CLOCK$): the CMOS clock and the system
/// clock, which may go backwards here. `t` is local time; `west` is
/// DATETIME's time zone, minutes west of UTC, if the caller gave one. With
/// a `TZ` it only tells the two passes of autumn's repeated hour apart;
/// without one it becomes the time zone (IBM's clock driver keeps it).
pub fn set(t: &DateTime, hundredths: u8, west: Option<i16>) {
    // Two settings at once: the CMOS and the system clock end up with the
    // same one.
    let _g = SET.lock();
    start();
    SETTING.store(true, Ordering::SeqCst);
    let local = unix_time(t) as i64;
    let west = west.map(|w| w as i32 * 60).filter(|w| w.abs() <= 15 * 3600);
    let zone = {
        let mut z = ZONE.lock();
        if let (Some(w), 0) = (west, z.1) {
            z.0 = Some(Zone::fixed(w));
        }
        z.0
    };
    ZONE_KNOWN.store(zone.is_some(), Ordering::Release);
    let utc = match (zone, west) {
        (Some(z), Some(w)) if z.offset(local + w as i64).0 == w => local + w as i64,
        (Some(z), _) => z.to_utc(local),
        (None, _) => local,
    }
    .max(0);
    adopt_offset(utc);
    lock_cmos();
    let cw = cmos_west_wanted();
    CMOS_WEST.store(cw, Ordering::Relaxed);
    write_locked(&from_unix(local_secs(utc as u64 * 1000, cw)));
    unlock_cmos();
    let up = mono_ms();
    let ms = utc as u64 * 1000 + hundredths.min(99) as u64 * 10;
    STATE.store(2, Ordering::Release);
    BASE.store(ms.saturating_sub(up), Ordering::Release);
    LAST.store(0, Ordering::Release);
    SETTING.store(false, Ordering::SeqCst);
}

// The clock counts milliseconds with the processor's time-stamp counter
// once it has been measured (apic::init, against the PIT): timer ticks can
// be lost (late interrupts under emulation), the counter is not. Before
// that, and without a measurement, the uptime counter.
static TSC_PER_MS: AtomicU64 = AtomicU64::new(0);
static TSC0: AtomicU64 = AtomicU64::new(0);
static MONO0: AtomicU64 = AtomicU64::new(0);

/// The time-stamp counter's rate (counts per millisecond), measured.
pub fn set_tsc_rate(per_ms: u64) {
    if per_ms == 0 || TSC_PER_MS.load(Ordering::Acquire) != 0 {
        return;
    }
    MONO0.store(crate::irq::uptime_ms(), Ordering::Relaxed);
    TSC0.store(crate::arch::rdtsc(), Ordering::Relaxed);
    TSC_PER_MS.store(per_ms, Ordering::Release);
}

/// Time-stamp counts per millisecond (0 until measured).
pub fn tsc_per_ms() -> u64 {
    TSC_PER_MS.load(Ordering::Acquire)
}

/// Milliseconds since boot, from the time-stamp counter when measured.
pub fn mono_ms() -> u64 {
    let per = TSC_PER_MS.load(Ordering::Acquire);
    if per == 0 {
        return crate::irq::uptime_ms();
    }
    MONO0.load(Ordering::Relaxed) + crate::arch::rdtsc().saturating_sub(TSC0.load(Ordering::Relaxed)) / per
}

/// Time since boot in units of `freq` per second: `mono_ms` at the
/// time-stamp counter's resolution, or the uptime counter's until measured.
pub fn mono_scaled(freq: u64) -> u64 {
    let per = TSC_PER_MS.load(Ordering::Acquire);
    if per == 0 {
        return crate::irq::uptime_ms() * freq / 1000;
    }
    let d = crate::arch::rdtsc().saturating_sub(TSC0.load(Ordering::Relaxed));
    (MONO0.load(Ordering::Relaxed) + d / per) * freq / 1000 + d % per * freq / (per * 1000)
}

/// Time-stamp counts as microseconds (0 until the counter is measured).
pub fn cycles_us(n: u64) -> u64 {
    match tsc_per_ms() {
        0 => 0,
        per => n / per * 1000 + n % per * 1000 / per,
    }
}

/// Day of week, 0 = Sunday (Sakamoto's method).
pub fn weekday(y: u16, m: u8, d: u8) -> u8 {
    const T: [u16; 12] = [0, 3, 2, 5, 0, 3, 5, 1, 4, 6, 2, 4];
    let y = if m < 3 { y - 1 } else { y };
    ((y + y / 4 - y / 100 + y / 400 + T[(m as usize).clamp(1, 12) - 1] + d as u16) % 7) as u8
}

/// Seconds since 1970-01-01 00:00:00.
/// Years outside 1970-2105 (a torn CMOS read) are clamped to them.
pub fn unix_time(t: &DateTime) -> u32 {
    let days_before = |y: u32| -> u32 { 365 * (y - 1970) + (y - 1969) / 4 - (y - 1901) / 100 + (y - 1601) / 400 };
    const CUM: [u32; 12] = [0, 31, 59, 90, 120, 151, 181, 212, 243, 273, 304, 334];
    let y = (t.year as u32).clamp(1970, 2105);
    let leap = (y % 4 == 0 && y % 100 != 0) || y % 400 == 0;
    let mut days = days_before(y) + CUM[(t.month as usize).clamp(1, 12) - 1] + (t.day as u32).clamp(1, 31) - 1;
    if leap && t.month > 2 {
        days += 1;
    }
    days.saturating_mul(86400).saturating_add(t.hour.min(23) as u32 * 3600 + t.minute.min(59) as u32 * 60 + t.second.min(59) as u32)
}
