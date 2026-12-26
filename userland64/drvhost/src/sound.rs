//! The module's sound device. The kernel's mixer fills and empties the
//! rings itself; one thread here ([`player`]) starts and stops the hardware
//! as the mixer wants it, and tells it every few milliseconds how far the
//! hardware is. Only that thread calls into the module.

use alloc::boxed::Box;
use core::ffi::c_void;
use core::sync::atomic::{AtomicBool, Ordering};

use rs2_ddk::process::{self as proto, SoundInfo, SoundReport, SoundWanted};
use rs2_ddk::{AudioInOps, AudioOutOps};

use crate::{rt, sys};

struct Device {
    out: AudioOutOps,
    out_ctx: usize,
    inp: Option<(AudioInOps, usize)>,
}

/// [`player`] runs.
static PLAYING: AtomicBool = AtomicBool::new(false);

/// How long a position may stand still before the log has the registers.
const STUCK_MS: u64 = 500;

/// Watches a position that should move.
#[derive(Default)]
struct Watch {
    last: u32,
    moved: u64,
    told: bool,
}

impl Watch {
    fn start(&mut self) {
        *self = Watch { last: 0, moved: rt::query()[0], told: false };
    }

    /// True, once: it has stood still for too long.
    fn stuck(&mut self, position: u32) -> bool {
        if position != self.last {
            self.last = position;
            self.moved = 0;
        } else if self.told {
        } else if self.moved == 0 {
            self.moved = rt::query()[0];
        } else if rt::query()[0] - self.moved > STUCK_MS {
            self.told = true;
            return true;
        }
        false
    }
}

fn tell(what: &str, diag: unsafe extern "C" fn(*mut c_void, *mut u8, usize) -> usize, ctx: *mut c_void) {
    let mut b = [0u8; 256];
    let n = unsafe { diag(ctx, b.as_mut_ptr(), b.len()) }.min(b.len());
    rt::log(&alloc::format!("drvhost: the {what}'s position does not move ({})\n", core::str::from_utf8(&b[..n]).unwrap_or("?")));
}

unsafe extern "C" fn player(p: usize) {
    // The mixer is 100 ms ahead, no more.
    rt::set_critical();
    let d = unsafe { Box::from_raw(p as *mut Device) };
    let mut r = SoundReport::default();
    let mut w = SoundWanted::default();
    let (mut out_watch, mut in_watch) = (Watch::default(), Watch::default());
    loop {
        let runs = (r.does.out | r.does.inp) & 1 != 0;
        let open = match unsafe { sys::sound_wait(&r, &mut w, if runs { proto::SOUND_MS } else { u32::MAX }) } {
            0 => true,
            crate::ERROR_INTERRUPT => continue,
            _ => false,
        };
        if !open {
            // The mixer let go of it: silence, before the module ends.
            w = SoundWanted { out: 0, inp: 0, ..r.does };
        }
        let done = rt::guarded(|| unsafe {
            let ctx = d.out_ctx as *mut c_void;
            if w.out != r.does.out {
                if r.does.out & 1 != 0 {
                    (d.out.stop)(ctx);
                }
                if w.out & 1 != 0 {
                    (d.out.start)(ctx);
                    out_watch.start();
                }
            }
            if w.out & 1 != 0 {
                // (Some drivers keep the hardware going with this.)
                r.out_position = (d.out.position)(ctx) as u32;
                if out_watch.stuck(r.out_position) {
                    tell("output", d.out.diag, ctx);
                }
            }
            if let Some((i, ctx)) = &d.inp {
                let ctx = *ctx as *mut c_void;
                if w.source_turn != r.does.source_turn {
                    (i.set_source)(ctx, w.source);
                }
                if w.inp != r.does.inp {
                    if r.does.inp & 1 != 0 {
                        (i.stop)(ctx);
                    }
                    if w.inp & 1 != 0 {
                        (i.start)(ctx);
                        in_watch.start();
                    }
                }
                if w.inp & 1 != 0 {
                    r.in_position = (i.position)(ctx) as u32;
                    if in_watch.stuck(r.in_position) {
                        tell("input", i.diag, ctx);
                    }
                }
            }
        });
        r.does = w;
        if !open || done.is_none() {
            break;
        }
    }
    PLAYING.store(false, Ordering::SeqCst);
}

/// Wait until the thread has silenced the device. (The kernel has let go of
/// it.)
pub fn finish() {
    for _ in 0..1000 {
        if !PLAYING.load(Ordering::SeqCst) {
            return;
        }
        unsafe { os2::DosSleep(1) };
    }
}

pub fn register(out: &AudioOutOps, out_ctx: *mut c_void, inp: Option<(AudioInOps, *mut c_void)>) -> bool {
    let info = unsafe {
        let mut i = SoundInfo { out_ring: (out.ring)(out_ctx) as u64, out_rate: (out.rate)(out_ctx), ..SoundInfo::default() };
        if let Some((o, ctx)) = &inp {
            i.in_ring = (o.ring)(*ctx) as u64;
            i.in_rate = (o.rate)(*ctx);
            i.sources = (o.sources)(*ctx);
            i.source = (o.set_source)(*ctx, 0);
        }
        i
    };
    let d = Box::into_raw(Box::new(Device { out: *out, out_ctx: out_ctx as usize, inp: inp.map(|(o, c)| (o, c as usize)) }));
    if unsafe { sys::sound_register(&info) } != 0 {
        drop(unsafe { Box::from_raw(d) });
        return false;
    }
    PLAYING.store(true, Ordering::SeqCst);
    if !rt::start_thread(player, d as usize) {
        // (The kernel has the device by now: only the end takes it back.)
        let why = "no thread for the sound device";
        unsafe { sys::panic(why.as_ptr(), why.len()) };
    }
    true
}
