//! `nvcopy`: the card's work tried out before programs get it. Copies to
//! the card, within it and back, by a copy channel and by a graphics
//! channel; what the 3D and the compute engine report; and with `nvfault`
//! what becomes of a channel that uses a wrong address.

use alloc::format;
use alloc::string::String;
use core::sync::atomic::{fence, Ordering};

use nvhw::fw::PAGE;
use nvhw::push::Push;
use rs2_ddk::dma::Dma;
use rs2_ddk::gpu3d::{NvidiaBind, NvidiaPush};
use rs2_ddk::{log, time};

use crate::card::{r32, w32, Card};
use crate::gsp::{Result, LIMIT};

/// Where all is in the address space.
const COMMANDS: u64 = 0x1_0000_0000;
const FLAGS: u64 = COMMANDS + PAGE as u64;
const FROM: u64 = 0x1_1000_0000;
const BACK: u64 = 0x1_2000_0000;
const VIDEO: u64 = 0x1_3000_0000;
/// Nothing is here.
const NOWHERE: u64 = 0x1_4000_0000;

const SIZE: usize = 4 << 20;
/// Kept after the copy back: must stay as it was.
const GUARD: usize = PAGE;
/// More than a channel's list of work has room for, in all.
const EMPTY: u32 = 1200;

/// Every word of the pattern differs from its neighbours, and all of them
/// from the last round's and the last start's.
fn pattern(seed: u32, i: u32) -> u32 {
    (i ^ seed).wrapping_mul(0x9e37_79b1).rotate_left(13) ^ seed
}

struct Trial<'a> {
    card: &'a Card,
    space: u64,
    video: u64,
    own: Dma,
    from: Dma,
    back: Dma,
}

fn block(bytes: usize) -> Result<Dma> {
    Dma::below(bytes, LIMIT).ok_or_else(|| "no memory".into())
}

fn e(what: &str) -> impl Fn(i32) -> String + '_ {
    move |e| format!("{what}: error {e}")
}

impl Trial<'_> {
    fn bind(&self, va: u64, len: u64, memory: Option<&Dma>, video: u64) -> Result<()> {
        let pages: alloc::vec::Vec<u64> = memory.map_or(alloc::vec![], |d| (0..d.len() / PAGE).map(|i| d.addr(i * PAGE)).collect());
        let b = NvidiaBind { va, len, pages: core::ptr::null(), n: 0, video, offset: 0, kind: 6, sparse: 0 };
        self.card.bind(self.space, &b, &pages).map_err(e("bind"))
    }

    /// Run `p` on `channel`; the time it took, in microseconds.
    fn run(&self, channel: u64, what: &str, p: &Push) -> Result<u64> {
        assert!(p.0.len() * 4 <= PAGE);
        p.0.iter().enumerate().for_each(|(i, &v)| w32(&self.own, i * 4, v));
        let began = rs2_ddk::kernel::rdtsc();
        let f = self.card.submit(channel, &[NvidiaPush { va: COMMANDS, len: p.0.len() as u32 * 4, flags: 0 }]).map_err(e(what))?;
        let done = self.card.wait(f, 3000).map_err(e(what))?;
        let ticks = rs2_ddk::kernel::rdtsc() - began;
        fence(Ordering::SeqCst);
        if !done || self.card.dead(channel).map_err(e(what))? {
            return Err(format!("{what}: {}", if done { "the channel was stopped" } else { "not done after 3 s" }));
        }
        Ok(ticks * 1000 / rs2_ddk::kernel::tsc_per_ms().max(1))
    }

    fn copy(&self, channel: u64, what: &str, from: u64, to: u64) -> Result<u64> {
        let mut p = Push::default();
        p.copy(from, to, SIZE as u32, FLAGS, 1);
        self.run(channel, what, &p)
    }

    /// To the card, within it, back; all of it compared.
    fn round(&self, channel: u64, seed: u32, tell: bool) -> Result<()> {
        const WORDS: usize = SIZE / 4;
        for i in 0..WORDS {
            w32(&self.from, i * 4, pattern(seed, i as u32));
        }
        for i in 0..(SIZE + GUARD) / 4 {
            w32(&self.back, i * 4, !seed);
        }
        let there = self.copy(channel, "to the card", FROM, VIDEO)?;
        self.look("first area", 0, seed)?;
        let within = self.copy(channel, "within the card", VIDEO, VIDEO + SIZE as u64)?;
        self.look("second area", SIZE as u64, seed)?;
        let back = self.copy(channel, "from the card", VIDEO + SIZE as u64, BACK)?;
        let wrong = (0..WORDS).filter(|&i| r32(&self.back, i * 4) != pattern(seed, i as u32)).count();
        if wrong != 0 {
            return Err(format!("{wrong} of {WORDS} words came back wrong"));
        }
        if (WORDS..WORDS + GUARD / 4).any(|i| r32(&self.back, i * 4) != !seed) {
            return Err("the copy went past its end".into());
        }
        if tell {
            log!("nvgpu {}: {} MB to the card in {there} us, within it in {within} us, back in {back} us: all the same", self.card.name, SIZE >> 20);
        }
        Ok(())
    }

    /// Compare a word of each page in video memory, through the window, so
    /// that a copy engine that only seems to work is found out.
    fn look(&self, what: &str, offset: u64, seed: u32) -> Result<()> {
        let at = self.card.video(self.video).map_err(e("video memory"))?.at() + offset;
        for page in 0..SIZE / PAGE {
            let word = page * (PAGE / 4) + page % (PAGE / 4);
            let v = self.card.with_window(at + word as u64 * 4, |io, reg| io.r(reg));
            if v != pattern(seed, word as u32) {
                return Err(format!("{what}, page {page}: {v:08x} instead of {:08x}", pattern(seed, word as u32)));
            }
        }
        Ok(())
    }

    /// The 3D and the compute engine, by what they write when asked.
    fn engines(&self, channel: u64) -> Result<()> {
        for (i, compute) in [false, true].into_iter().enumerate() {
            let what = if compute { "the compute engine" } else { "the 3D engine" };
            let at = PAGE + 64 + i * 16;
            w32(&self.own, at, 0);
            let mut p = Push::default();
            p.report(compute, COMMANDS + at as u64, 0x3d00_5070 + i as u32);
            let us = self.run(channel, what, &p)?;
            let v = r32(&self.own, at);
            if v != 0x3d00_5070 + i as u32 {
                return Err(format!("{what} reports {v:#x}"));
            }
            log!("nvgpu {}: {what} answers in {us} us", self.card.name);
        }
        Ok(())
    }

    /// Copy to an address nothing is mapped at: the channel has to stop,
    /// and another one to go on.
    fn fault(&self, other: u64) -> Result<()> {
        let c = self.card.new_channel(self.space, true).map_err(e("a channel for a fault"))?;
        let r = self.copy(c, "to nowhere", FROM, NOWHERE);
        // It is told a moment after.
        let end = time::uptime_ms() + 3000;
        while !self.card.dead(c).map_err(e("fault"))? {
            if time::uptime_ms() >= end {
                return Err(format!("a wrong address went unnoticed: {r:?}"));
            }
            time::sleep_ms(1);
        }
        self.card.end_channel(c).map_err(e("the end of a stopped channel"))?;
        self.round(other, 0x0bad_add7, false).map_err(|e| format!("after a fault in another channel: {e}"))?;
        log!("nvgpu {}: a wrong address stops its channel, and no other", self.card.name);
        Ok(())
    }

    fn all(&self) -> Result<()> {
        self.bind(COMMANDS, self.own.len() as u64, Some(&self.own), 0)?;
        self.bind(FROM, SIZE as u64, Some(&self.from), 0)?;
        self.bind(BACK, self.back.len() as u64, Some(&self.back), 0)?;
        self.bind(VIDEO, 2 * SIZE as u64, None, self.video)?;
        let copy = self.card.new_channel(self.space, false).map_err(e("copy channel"))?;
        let graphics = self.card.new_channel(self.space, true).map_err(e("graphics channel"))?;
        let seed = rs2_ddk::kernel::rdtsc() as u32 | 1;
        for i in 0..3 {
            self.round(copy, seed.rotate_left(i * 7), i == 0).map_err(|e| format!("copy channel, round {i}: {e}"))?;
        }
        self.engines(graphics)?;
        for i in 0..3 {
            self.round(graphics, seed.rotate_left(i * 5 + 1), i == 0).map_err(|e| format!("graphics channel, round {i}: {e}"))?;
        }
        // Other memory at the same address: the GPU must not use what it
        // remembers.
        self.bind(VIDEO, SIZE as u64, Some(&self.back), 0)?;
        self.copy(graphics, "to other memory", FROM, VIDEO)?;
        if (0..SIZE / 4).any(|i| r32(&self.back, i * 4) != r32(&self.from, i * 4)) {
            return Err("a changed address still shows the old memory".into());
        }
        self.bind(VIDEO, 2 * SIZE as u64, None, self.video)?;
        // Much small work: the ring and the list go round.
        let began = time::uptime_ms();
        let mut last = 0;
        for _ in 0..EMPTY {
            last = self.card.submit(graphics, &[]).map_err(e("empty work"))?;
        }
        if !self.card.wait(last, 3000).map_err(e("empty work"))? {
            return Err("empty work is not done after 3 s".into());
        }
        log!("nvgpu {}: {EMPTY} pieces of empty work in {} ms", self.card.name, time::uptime_ms() - began);
        if rs2_ddk::kernel::cmdline_has("nvfault") {
            self.fault(graphics)?;
        }
        self.card.end_channel(graphics).map_err(e("graphics channel's end"))?;
        self.card.end_channel(copy).map_err(e("copy channel's end"))
    }
}

pub fn run(card: &Card) -> Result<()> {
    let left = card.left();
    let video = card.new_video(2 * SIZE as u64).map_err(e("video memory"))?;
    let space = card.new_space().map_err(e("address space"))?;
    let t = Trial { card, space, video, own: block(2 * PAGE)?, from: block(SIZE)?, back: block(SIZE + GUARD)? };
    if let Err(e) = t.all() {
        // The card may still write to the memory.
        core::mem::forget(t);
        return Err(e);
    }
    card.end_space(space).map_err(e("address space's end"))?;
    card.end_video(video).map_err(e("video memory's end"))?;
    if card.left() != left {
        return Err(format!("{} bytes of video memory are lost", left - card.left()));
    }
    if let Some(s) = card.screen() {
        s.trial(card)?;
    }
    log!("nvgpu {}: THE TRIAL IS PASSED; its channels and address space are gone again", card.name);
    Ok(())
}
