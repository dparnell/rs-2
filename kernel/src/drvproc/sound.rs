//! A sound device driven by a module in a process
//! (docs/DRIVER-PROCESSES.md, "Sound").
//!
//! The mixer (`audio.rs`) works in the timer interrupt with its lock held,
//! so it never waits for the driver. It writes and reads the rings itself:
//! they are the driver's DMA memory. What the device is to do is written
//! down here ([`SoundWanted`]) for a thread of the driver's, which does it
//! and reports every few milliseconds how far the hardware is ([`wait`]).

use super::*;

use rs2_ddk::process::{SoundInfo, SoundReport, SoundWanted};

use crate::audio::{AudioIn, AudioOut, RING_FRAMES};

/// A report older than this many ms is late: the output is taken to have
/// played on since, for [`GUESS_MS`] at most. (After that it stands still,
/// and the mixer finds it stuck.)
const LATE_MS: u64 = 3 * proto::SOUND_MS as u64;
const GUESS_MS: u64 = 250;

/// Reports as late as this are worth a line in the log: the mixer is 100 ms
/// ahead.
const TELL_MS: u64 = 80;

const RING_BYTES: u64 = RING_FRAMES as u64 * 4;

struct State {
    open: bool,
    wanted: SoundWanted,
    report: SoundReport,
    /// When it came (ticks).
    at: u64,
    /// The output's position as the mixer was told it last.
    told: usize,
    /// While the output played: the oldest report the mixer went by, in ms,
    /// how often it looked and how often the report was late.
    oldest: u64,
    looks: u64,
    late: u64,
}

pub struct Sound {
    file: String,
    info: SoundInfo,
    /// The DMA memory (its address in the process) with the rings: not to be
    /// freed while the mixer has them.
    blocks: Vec<u64>,
    state: SpinLock<State>,
    wait: WaitQueue,
    /// `rs2soundlog` on the command line: tell every time.
    verbose: bool,
}

impl Sound {
    /// Whether the mixer may use the DMA memory at `at`.
    pub fn uses(&self, at: u64) -> bool {
        self.blocks.contains(&at) && self.state.lock().open
    }

    fn want(&self, f: impl FnOnce(&mut SoundWanted)) {
        f(&mut self.state.lock().wanted);
        self.wait.wake_all();
    }

    fn diag(&self) -> String {
        let s = self.state.lock();
        alloc::format!("{} in a process, last heard of {} ms ago", self.file, crate::irq::ticks().saturating_sub(s.at) * 1000 / crate::irq::HZ)
    }
}

/// The number that says "run", other than `n`.
fn started(n: u32) -> u32 {
    n.wrapping_add(1) | 1
}

fn stopped(n: u32) -> u32 {
    n.wrapping_add(n & 1)
}

struct Output {
    s: Arc<Sound>,
    /// The ring in the kernel's map of all memory.
    ring: usize,
    owner: u32,
}

impl AudioOut for Output {
    fn ring(&mut self) -> &mut [i16] {
        unsafe { core::slice::from_raw_parts_mut(self.ring as *mut i16, RING_FRAMES * 2) }
    }

    fn position(&self) -> usize {
        let now = crate::irq::ticks();
        let mut s = self.s.state.lock();
        if s.report.does.out != s.wanted.out {
            // Not started yet.
            return s.told;
        }
        let age = now.saturating_sub(s.at) * 1000 / crate::irq::HZ;
        s.looks += 1;
        s.oldest = s.oldest.max(age);
        let mut p = s.report.out_position as usize;
        if age > LATE_MS {
            s.late += 1;
            p += ((age - LATE_MS).min(GUESS_MS) * self.s.info.out_rate as u64 / 1000) as usize;
        }
        // Never back, which would be far ahead.
        if (p + RING_FRAMES - s.told) % RING_FRAMES < RING_FRAMES / 2 {
            s.told = p % RING_FRAMES;
        }
        s.told
    }

    fn running(&self) -> bool {
        self.s.state.lock().wanted.out & 1 != 0
    }

    fn rate(&self) -> u32 {
        self.s.info.out_rate
    }

    fn start(&mut self) {
        {
            let mut s = self.s.state.lock();
            (s.told, s.oldest, s.looks, s.late) = (0, 0, 0, 0);
        }
        self.s.want(|w| w.out = started(w.out));
    }

    fn stop(&mut self) {
        self.s.want(|w| w.out = stopped(w.out));
        let s = self.s.state.lock();
        let (oldest, late, looks) = (s.oldest, s.late, s.looks);
        drop(s);
        if self.s.verbose || oldest >= TELL_MS {
            crate::println!("drvproc: {}: played; its position was {oldest} ms old at most, and older than {LATE_MS} ms {late} of {looks} times", self.s.file);
        }
    }

    fn diag(&self) -> String {
        self.s.diag()
    }

    fn owner(&self) -> u32 {
        self.owner
    }
}

impl Drop for Output {
    /// The mixer has let go of the device. (Its input goes first.)
    fn drop(&mut self) {
        self.s.state.lock().open = false;
        self.s.wait.wake_all();
    }
}

struct Input {
    s: Arc<Sound>,
    ring: usize,
}

impl AudioIn for Input {
    fn ring(&self) -> &[i16] {
        unsafe { core::slice::from_raw_parts(self.ring as *const i16, RING_FRAMES * 2) }
    }

    /// (Nothing is guessed here: what lies beyond is not recorded yet.)
    fn position(&self) -> usize {
        let s = self.s.state.lock();
        if s.report.does.inp == s.wanted.inp { s.report.in_position as usize } else { 0 }
    }

    fn running(&self) -> bool {
        self.s.state.lock().wanted.inp & 1 != 0
    }

    fn rate(&self) -> u32 {
        self.s.info.in_rate
    }

    fn start(&mut self) {
        self.s.want(|w| w.inp = started(w.inp));
    }

    fn stop(&mut self) {
        self.s.want(|w| w.inp = stopped(w.inp));
    }

    fn sources(&self) -> u32 {
        self.s.info.sources
    }

    /// The source it will be: with two of them, the other one is the
    /// closest to one it does not have.
    fn set_source(&mut self, source: u32) -> u32 {
        let has = self.s.info.sources;
        let mut now = 0;
        self.s.want(|w| {
            if source != 0 {
                w.source = if has & source == source { source } else { has & has.wrapping_neg() };
            }
            w.source_turn = w.source_turn.wrapping_add(1);
            now = w.source;
        });
        now
    }

    fn diag(&self) -> String {
        self.s.diag()
    }
}

pub(super) fn register(c: &mut Ctx) -> u32 {
    let d = driver!(c);
    let mut info = SoundInfo::default();
    if !c.uread(c.uptr(0), bytes_of_mut(&mut info)) {
        return err::INVALID_ADDRESS;
    }
    let rate = 4000..=192_000;
    if !rate.contains(&info.out_rate) || (info.in_ring != 0 && !rate.contains(&info.in_rate)) {
        return err::INVALID_PARAMETER;
    }
    let (s, out, inp) = {
        // (Held: no ring is freed meanwhile.)
        let dma = d.dma.lock();
        let mut blocks = Vec::new();
        // Where the kernel has the ring at `at`, all of it in one piece.
        let mut ring = |at: u64| {
            let &(phys, _, base) = dma.iter().find(|x| at >= x.2 && at - x.2 < x.1 && x.1 - (at - x.2) >= RING_BYTES)?;
            blocks.push(base);
            (at % 4 == 0).then(|| phys::phys_to_virt(phys + (at - base)) as usize)
        };
        let out = ring(info.out_ring);
        let inp = if info.in_ring != 0 { ring(info.in_ring) } else { None };
        let (Some(out), true) = (out, inp.is_some() == (info.in_ring != 0)) else {
            drop(dma);
            crate::println!("drvproc: {}: a sound ring is not in its DMA memory; refused", d.file);
            return err::ACCESS_DENIED;
        };
        let mut l = d.sound.lock();
        if l.as_ref().is_some_and(|s| s.state.lock().open) || !d.gate.is_open() {
            return err::ACCESS_DENIED;
        }
        let state = State {
            open: true,
            wanted: SoundWanted { source: info.source, ..SoundWanted::default() },
            report: SoundReport::default(),
            at: crate::irq::ticks(),
            told: 0,
            oldest: 0,
            looks: 0,
            late: 0,
        };
        let verbose = crate::boot_info().cmdline().split_whitespace().any(|w| w == "rs2soundlog");
        let s = Arc::new(Sound { file: d.file.clone(), info, blocks, state: SpinLock::new(state), wait: WaitQueue::new(), verbose });
        *l = Some(s.clone());
        (s, out, inp)
    };
    let i = inp.map(|ring| alloc::boxed::Box::new(Input { s: s.clone(), ring }) as crate::audio::Input);
    let o = alloc::boxed::Box::new(Output { s, ring: out, owner: d.gate.id });
    if !crate::audio::attach(o, i) {
        return err::ACCESS_DENIED;
    }
    // Unloaded or ended meanwhile: that looked for it before it was there.
    if !d.gate.is_open() {
        crate::audio::detach_owner(d.gate.id);
        return err::ACCESS_DENIED;
    }
    0
}

pub(super) fn wait(c: &mut Ctx) -> u32 {
    let d = driver!(c);
    let (report, out, ms) = (c.uptr(0), c.uptr(1), c.arg(2));
    let mut r = SoundReport::default();
    if !c.uread(report, bytes_of_mut(&mut r)) {
        return err::INVALID_ADDRESS;
    }
    r.out_position %= RING_FRAMES as u32;
    r.in_position %= RING_FRAMES as u32;
    let Some(s) = d.sound.lock().clone() else { return err::INVALID_PARAMETER };
    let now = crate::irq::ticks();
    {
        let mut st = s.state.lock();
        st.report = r;
        st.at = now;
    }
    let deadline = (ms != u32::MAX).then(|| now + ms as u64 * crate::irq::HZ / 1000);
    let (mut open, mut wanted) = (true, SoundWanted::default());
    s.wait.wait_until(deadline, || {
        let st = s.state.lock();
        (open, wanted) = (st.open, st.wanted);
        !open || wanted != r.does
    });
    if !open {
        return err::INVALID_PARAMETER;
    }
    if c.uwrite(out, bytes_of(&wanted)) { 0 } else { err::INVALID_ADDRESS }
}
