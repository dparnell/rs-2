//! The render engine's clock and sleep.
//!
//! Forcewake is counted: a [`Awake`] holds it around register access, and
//! the engine holds a reference from a submission until its status buffer
//! says idle. Two ticks after the last one the GT is let go and told to
//! enter RC6 (i915's intel_rc6_park); while it is held the hardware's own
//! RC6 timers are on (gen11_rc6_enable). Registers that need no forcewake:
//! the interrupt banks (0x190000), the GTT and its flush, the status page's
//! memory, and RPNSWREQ (0xa008, shadowed).
//!
//! The clock: a governor in software, IGFX's. A 10-tick window in which the
//! engine was busy 40 % of the time goes to the highest clock, one under
//! 15 % a step down; a thread that waits asks for the highest at once; an
//! idle GT for the lowest.

use alloc::string::String;
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};

use rs2_ddk::sync::SpinLock;

use crate::{forcewake, os, regs, Mmio, BUSY};

struct Fw {
    count: u32,
    hw: bool,
    idle_at: u64,
}

static FW: SpinLock<Fw> = SpinLock::new(Fw { count: 0, hw: false, idle_at: 0 });
/// The engine's reference.
static ENGINE: AtomicBool = AtomicBool::new(false);
static RC6: AtomicBool = AtomicBool::new(false);
const IDLE_TICKS: u64 = 2;

const RC_CONTROL: u32 = 0xa090;
const RC_STATE: u32 = 0xa094;
const PG_ENABLE: u32 = 0xa210;
const GFX_RC6: u32 = 0x13_8108;
const RC6_ENABLE: u32 = 1 << 18;
const HW_TIMERS: u32 = 1 << 31 | 1 << 27;
const TARGET_RC6: u32 = 4 << 16;
/// Render, media, media sampler, and both video decoders' halves.
const PG_ALL: u32 = 7 | 3 << 3 | 3 << 7;

/// RC_CONTROL and PG_ENABLE as the firmware left them.
static BEFORE: [AtomicU32; 2] = [AtomicU32::new(0), AtomicU32::new(0)];

static WAKES: AtomicU64 = AtomicU64::new(0);
static PARKS: AtomicU64 = AtomicU64::new(0);

fn get(m: &Mmio) {
    let mut f = FW.lock();
    f.count += 1;
    if !f.hw {
        forcewake(m, true);
        f.hw = true;
        WAKES.fetch_add(1, Ordering::Relaxed);
        if RC6.load(Ordering::Relaxed) {
            m.w(RC_CONTROL, HW_TIMERS | RC6_ENABLE);
            crate::gen12::SAMPLER_MODE.apply(m);
        }
    }
}

fn put() {
    let mut f = FW.lock();
    f.count = f.count.saturating_sub(1);
    if f.count == 0 {
        f.idle_at = os::ticks();
    }
}

/// The GT's registers can be used while it lives.
pub struct Awake;

impl Awake {
    pub fn new(m: &Mmio) -> Awake {
        get(m);
        Awake
    }
}

impl Drop for Awake {
    fn drop(&mut self) {
        put();
    }
}

/// The engine is about to be given work.
pub fn engine_busy(m: &Mmio) {
    if !ENGINE.swap(true, Ordering::AcqRel) {
        get(m);
    }
}

/// The engine has nothing left.
pub fn engine_idle() {
    if ENGINE.swap(false, Ordering::AcqRel) {
        put();
    }
}

/// From the tick: sleep once nothing has needed the GT for a while.
fn park(m: &Mmio) {
    let mut f = FW.lock();
    if f.hw && f.count == 0 && os::ticks().saturating_sub(f.idle_at) >= IDLE_TICKS {
        if RC6.load(Ordering::Relaxed) {
            m.w(RC_CONTROL, RC6_ENABLE);
            m.w(RC_STATE, TARGET_RC6);
            PARKS.fetch_add(1, Ordering::Relaxed);
        }
        forcewake(m, false);
        f.hw = false;
        drop(f);
        request(m, MIN.load(Ordering::Relaxed));
    }
}

/// gen11_rc6_enable, for a GT whose GuC does not run.
pub fn start_rc6(m: &Mmio) {
    let _awake = Awake::new(m);
    BEFORE[0].store(m.r(RC_CONTROL), Ordering::Relaxed);
    BEFORE[1].store(m.r(PG_ENABLE), Ordering::Relaxed);
    m.w(RC_CONTROL, 0);
    m.w(RC_STATE, 0);
    m.w(0xa09c, 54 << 16 | 85); // wake rate limits
    m.w(0xa0a0, 150);
    m.w(0xa0a8, 125_000); // evaluation interval
    m.w(0xa0ac, 25); // idle hysteresis
    for engine in [0x2000, 0x2_2000] {
        m.w(engine + 0x54, 10); // RING_MAX_IDLE
    }
    m.w(0xc3e4, 10); // GUC_MAX_IDLE_COUNT
    m.w(0xa0b0, 0); // RC_SLEEP
    m.w(0xa0b8, 50_000); // RC6 threshold
    m.w(0xa0c4, 60); // power gating hysteresis, media and render
    m.w(0xa0c8, 60);
    m.w(PG_ENABLE, PG_ALL);
    m.w(RC_CONTROL, HW_TIMERS | RC6_ENABLE);
    RC6.store(true, Ordering::Release);
    crate::println!("xegfx: RC6 on (the firmware had {:#x}, power gating {:#x})", BEFORE[0].load(Ordering::Relaxed), BEFORE[1].load(Ordering::Relaxed));
}

/// Everything back; the GT stays as awake as its references keep it.
pub fn stop(m: &Mmio) {
    let _awake = Awake::new(m);
    if RC6.swap(false, Ordering::AcqRel) {
        m.w(PG_ENABLE, BEFORE[1].load(Ordering::Relaxed));
        m.w(RC_STATE, 0);
        m.w(RC_CONTROL, BEFORE[0].load(Ordering::Relaxed));
    }
    MAX.store(0, Ordering::Relaxed);
    CUR.store(0, Ordering::Relaxed);
}

/// Let go of the GT now: the driver goes.
pub fn sleep_now(m: &Mmio) {
    engine_idle();
    let mut f = FW.lock();
    if f.hw {
        forcewake(m, false);
        f.hw = false;
    }
}

/// Time spent in RC6 so far, in ms (the counter's 1.28 us units; it wraps
/// after 91 minutes).
pub fn rc6_ms(m: &Mmio) -> u64 {
    m.r(GFX_RC6) as u64 * 128 / 100_000
}

pub fn parks() -> u64 {
    PARKS.load(Ordering::Relaxed)
}

pub fn asleep() -> bool {
    !FW.lock().hw
}

// ---- The clock, in units of 50/3 MHz ----

static MIN: AtomicU32 = AtomicU32::new(0);
static MAX: AtomicU32 = AtomicU32::new(0);
static CUR: AtomicU32 = AtomicU32::new(0);
static PINNED: AtomicBool = AtomicBool::new(false);
static TICKS: AtomicU32 = AtomicU32::new(0);
static BUSY_TICKS: AtomicU32 = AtomicU32::new(0);
// Since the last stats().
static ALL_TICKS: AtomicU64 = AtomicU64::new(0);
static ALL_BUSY: AtomicU64 = AtomicU64::new(0);
static CLOCK_SUM: AtomicU64 = AtomicU64::new(0);
static BOOSTS: AtomicU64 = AtomicU64::new(0);
static RC6_LAST: AtomicU32 = AtomicU32::new(0);

const WINDOW: u32 = 10;
/// 50 MHz.
const STEP: u32 = 3;

pub fn start_clock(m: &Mmio) {
    let cap = {
        let _awake = Awake::new(m);
        m.r(crate::regs::RP_STATE_CAP)
    };
    let (hi, lo) = ((cap & 0xff) * 3, (cap >> 16 & 0xff) * 3);
    if hi == 0 || lo == 0 || lo > hi {
        return;
    }
    MIN.store(lo, Ordering::Relaxed);
    MAX.store(hi, Ordering::Relaxed);
    request(m, (cap >> 8 & 0xff) * 3);
}

fn request(m: &Mmio, f: u32) {
    let hi = MAX.load(Ordering::Relaxed);
    if hi == 0 {
        return;
    }
    let f = f.clamp(MIN.load(Ordering::Relaxed), hi);
    if CUR.swap(f, Ordering::Relaxed) != f {
        m.w(0xa008, f << 23);
    }
}

/// A thread is going to wait for the engine: the highest clock.
pub fn boost() {
    let hi = MAX.load(Ordering::Relaxed);
    if hi != 0 && CUR.load(Ordering::Relaxed) != hi {
        if let Some(m) = regs() {
            BOOSTS.fetch_add(1, Ordering::Relaxed);
            request(&m, hi);
            TICKS.store(0, Ordering::Relaxed);
            BUSY_TICKS.store(0, Ordering::Relaxed);
        }
    }
}

/// Hold the highest clock, or hand it back to the governor.
pub fn pin(on: bool) {
    PINNED.store(on, Ordering::Relaxed);
    if on {
        boost();
    }
}

/// Every timer tick, on one processor.
pub fn tick() {
    let hi = MAX.load(Ordering::Relaxed);
    let (Some(m), true) = (regs(), hi != 0) else { return };
    let cur = CUR.load(Ordering::Relaxed);
    let busy = BUSY.load(Ordering::Relaxed);
    ALL_TICKS.fetch_add(1, Ordering::Relaxed);
    ALL_BUSY.fetch_add(busy as u64, Ordering::Relaxed);
    CLOCK_SUM.fetch_add(cur as u64, Ordering::Relaxed);
    BUSY_TICKS.fetch_add(busy as u32, Ordering::Relaxed);
    if PINNED.load(Ordering::Relaxed) {
        return;
    }
    park(&m);
    if TICKS.fetch_add(1, Ordering::Relaxed) + 1 < WINDOW {
        return;
    }
    TICKS.store(0, Ordering::Relaxed);
    let busy = BUSY_TICKS.swap(0, Ordering::Relaxed) * 100 / WINDOW;
    if busy >= 40 {
        request(&m, hi);
    } else if busy < 15 {
        request(&m, cur.saturating_sub(STEP));
    }
}

/// What happened since the last call.
pub fn stats() -> String {
    let Some(m) = regs() else { return String::new() };
    let t = ALL_TICKS.swap(0, Ordering::Relaxed).max(1);
    let now = m.r(GFX_RC6);
    let rc6 = now.wrapping_sub(RC6_LAST.swap(now, Ordering::Relaxed)) as u64 * 128 / 100_000;
    alloc::format!(
        "busy {} of {t} ticks, {} MHz asked for on average, {} boosts; asleep (RC6) {rc6} ms, {} wakes, {} parks",
        ALL_BUSY.swap(0, Ordering::Relaxed),
        CLOCK_SUM.swap(0, Ordering::Relaxed) * 50 / 3 / t,
        BOOSTS.swap(0, Ordering::Relaxed),
        WAKES.load(Ordering::Relaxed),
        PARKS.load(Ordering::Relaxed)
    )
}
