//! midiOut and midiStream: rs2's synthesizer (crates/midi) for each open
//! device, played through a kernel stream by a thread. There is no MIDI
//! input.

use alloc::boxed::Box;
use alloc::collections::VecDeque;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU32, Ordering};

use midi::{smf::Message, Synth};

use crate::format;
use crate::host::*;
use crate::sys::*;
use crate::waveout::{new_handle, put_error_text, HDR_DATA, HDR_FLAGS, HDR_LEN, HDR_RECORDED};
use crate::{at, err, trace};

const MIDI_MAPPER: u32 = u32::MAX;
const UNPREPARED: u32 = 64;
const STILLPLAYING: u32 = 65;

const MOM_OPEN: u32 = 0x3c7;
const MOM_CLOSE: u32 = 0x3c8;
const MOM_DONE: u32 = 0x3c9;
const MOM_POSITIONCB: u32 = 0x3ca;

const MHDR_DONE: u32 = 1;
const MHDR_PREPARED: u32 = 2;
const MHDR_INQUEUE: u32 = 4;
/// MIDIHDR's dwOffset (not in 16-bit programs' shorter one, which have no
/// streams).
const HDR_OFFSET: usize = at(28, 44);

const RATE: u32 = 32000;
/// Frames made at a time (5 ms), and how much a stream gets ahead of what
/// the kernel has played (its mixer takes 100 ms of it at once).
const SLICE: usize = 160;
const AHEAD: u64 = RATE as u64 / 5;
/// Notes played as they come (midiOutShortMsg) are heard 130 ms after:
/// the mixer's 100 and these. All by the same, so the sound is made by
/// the clock from the moment the first note comes: the kernel's count
/// stands still for the first 100 ms.
const LIVE_MS: u32 = 30;

/// A stream buffer: MIDIEVENTs.
struct Buffer {
    hdr: usize,
    token: usize,
    data: usize,
    len: u32,
    off: u32,
    /// Frames written when its last event was done.
    end: Option<u64>,
}

struct Midi {
    id: u32,
    cb: Callback,
    stream: u32,
    wake: Event,
    closed: bool,
    synth: Synth,
    /// Frames written and played.
    written: u64,
    played: u64,
    last: u32,
    volume: u32,
    /// Since when and from which frame on sound is made by the clock.
    since: u32,
    base: u64,
    /// midiStreamOpen's: whether it runs, its buffers.
    is_stream: bool,
    running: bool,
    bufs: VecDeque<Buffer>,
    /// Microseconds and ticks a quarter note.
    tempo: u32,
    division: u32,
    /// Frames (16.16) the stream has run, when the next event is due, and
    /// the ticks up to it.
    clock: u64,
    due: Option<u64>,
    ticks: u64,
    last_due: u64,
}

static MIDIS: Global<Vec<Box<Midi>>> = Global::new(Vec::new());
static VOLUME: AtomicU32 = AtomicU32::new(u32::MAX);

fn with<R>(h: u32, f: impl FnOnce(&mut Midi) -> R) -> Option<R> {
    MIDIS.with(|v| v.iter_mut().find(|o| o.id == h && !o.closed).map(|o| f(o)))
}

impl Midi {
    fn update(&mut self) {
        let mut n = 0;
        if unsafe { Rs2AudioQueryPos(self.stream, &mut n) } == 0 {
            self.played += (n.wrapping_sub(self.last) / 4) as u64;
            self.last = n;
        }
    }

    fn set_volume(&mut self, v: u32) {
        self.volume = v;
        unsafe { Rs2AudioSetVolume(self.stream, format::kernel_volume(v)) };
    }

    fn short(&mut self, m: u32) {
        let b = m.to_le_bytes();
        match b[0] {
            0x80..=0xef => self.synth.message(Message { status: b[0], data1: b[1] & 0x7f, data2: b[2] & 0x7f }),
            0xff => self.synth.reset(),
            _ => {}
        }
    }

    /// A long message: the channel messages in it; a system exclusive one
    /// only if it resets the synthesizer (GM on, GS and XG reset).
    fn long(&mut self, d: &[u8]) {
        let mut i = 0;
        let mut status = 0;
        while i < d.len() {
            if d[i] == 0xf0 {
                let n = d[i..].iter().position(|&b| b == 0xf7).map_or(d.len() - i, |n| n + 1);
                let s = &d[i..i + n];
                let gm = s.len() == 6 && s[1] == 0x7e && s[3] == 9;
                let gs = s.len() == 11 && s[1] == 0x41 && s[5..8] == [0x40, 0, 0x7f];
                let xg = s.len() == 9 && s[1] == 0x43 && s[4..7] == [0, 0, 0x7e];
                if gm || gs || xg {
                    self.synth.reset();
                }
                i += n;
                continue;
            }
            if d[i] >= 0x80 {
                status = d[i];
                i += 1;
            }
            if !(0x80..0xf0).contains(&status) {
                i += (d.get(i).is_some_and(|b| *b < 0x80)) as usize;
                continue;
            }
            let n = if matches!(status & 0xf0, 0xc0 | 0xd0) { 1 } else { 2 };
            let Some(p) = d.get(i..i + n) else { break };
            self.short(status as u32 | (p[0] as u32) << 8 | (*p.get(1).unwrap_or(&0) as u32) << 16);
            i += n;
        }
    }

    /// Frames (16.16) of `t` ticks.
    fn span(&self, t: u32) -> u64 {
        ((t as u128 * self.tempo as u128 * RATE as u128) << 16).wrapping_div(self.division.max(1) as u128 * 1_000_000) as u64
    }

    /// The buffer and place of the next event, past buffers played out.
    fn next_event(&mut self) -> Option<usize> {
        for i in 0..self.bufs.len() {
            let written = self.written;
            let b = &mut self.bufs[i];
            if b.end.is_some() {
                continue;
            }
            if b.off + 12 <= b.len {
                return Some(i);
            }
            b.end = Some(written);
        }
        None
    }

    /// Do the stream's events now due; frames until the next.
    fn events(&mut self, tell: &mut Vec<(u32, usize, usize)>) -> usize {
        while let Some(i) = self.next_event() {
            let (hdr, token, p) = (self.bufs[i].hdr, self.bufs[i].token, self.bufs[i].data + self.bufs[i].off as usize);
            let due = match self.due {
                Some(d) => d,
                None => {
                    // After the last event, not after now: no drift. A
                    // buffer that came late starts now.
                    let d = self.last_due + self.span(rd(p, 0));
                    let d = if d < self.clock && self.bufs[i].off == 0 { self.clock.max(d) } else { d };
                    self.due = Some(d);
                    d
                }
            };
            if due > self.clock {
                return ((due - self.clock) >> 16) as usize + 1;
            }
            self.due = None;
            self.last_due = due;
            self.ticks += rd(p, 0) as u64;
            let e = rd(p, 8);
            let mut size = 12;
            match e >> 24 & 0x3f {
                // MEVT_SHORTMSG, MEVT_TEMPO; MEVT_LONGMSG is 0 with
                // MEVT_F_LONG.
                0 if e >> 31 == 0 => self.short(e & 0xff_ffff),
                1 => self.tempo = (e & 0xff_ffff).max(1),
                _ => {}
            }
            if e >> 31 != 0 {
                let n = (e & 0xff_ffff).min(self.bufs[i].len - self.bufs[i].off - 12);
                if e >> 24 & 0x3f == 0 {
                    self.long(bytes(p + 12, n));
                }
                size += n.next_multiple_of(4);
            }
            if e & 0x4000_0000 != 0 {
                wr(hdr, HDR_OFFSET, self.bufs[i].off);
                tell.push((MOM_POSITIONCB, 0, token));
            }
            self.bufs[i].off += size;
        }
        usize::MAX
    }

    /// Make and write a slice of sound.
    fn render(&mut self, tell: &mut Vec<(u32, usize, usize)>) {
        let mut out = [0i16; SLICE * 2];
        let mut at = 0;
        while at < SLICE {
            let mut n = SLICE - at;
            if self.is_stream && self.running {
                n = self.events(tell).clamp(1, n);
                self.clock += (n as u64) << 16;
            }
            self.synth.render(&mut out[2 * at..2 * (at + n)]);
            at += n;
        }
        unsafe { Rs2AudioWrite(self.stream, out.as_ptr() as *const u8, SLICE as u32 * 4) };
        self.written += SLICE as u64;
    }

    /// The frame to make sound up to.
    fn target(&mut self) -> u64 {
        if self.is_stream {
            return self.played + AHEAD;
        }
        let now = GetTickCount();
        let ms = |n: u32| (n * (RATE / 1000)) as u64;
        // The clock and the sound hardware's drift apart slowly.
        if self.played > self.base {
            let ahead = self.written - self.played;
            if ahead < ms(LIVE_MS + 75) {
                self.since = self.since.wrapping_sub(5);
            } else if ahead > ms(LIVE_MS + 140) {
                self.since = self.since.wrapping_add(5);
            }
        }
        self.base + now.wrapping_sub(self.since).wrapping_add(LIVE_MS).min(1 << 24) as u64 * ms(1)
    }

    /// Before a note: start the clock if there is no sound.
    fn wake_up(&mut self) {
        self.update();
        if !self.is_stream && self.synth.active() == 0 && self.written == self.played {
            self.since = GetTickCount();
            self.base = self.written;
            // The silence the notes that follow have before them too.
            let z = [0u8; LIVE_MS as usize * RATE as usize / 1000 * 4];
            unsafe { Rs2AudioWrite(self.stream, z.as_ptr(), z.len() as u32) };
            self.written += z.len() as u64 / 4;
        }
    }

    /// Whether there is sound to make.
    fn busy(&self) -> bool {
        self.synth.active() != 0 || self.running && self.bufs.iter().any(|b| b.end.is_none())
    }
}

extern "stdcall" fn run(h: usize) -> u32 {
    let h = h as u32;
    urgent();
    // (Message, header to give back, what the program is told.)
    let mut tell: Vec<(u32, usize, usize)> = Vec::new();
    loop {
        let step = MIDIS.with(|v| {
            let i = v.iter().position(|o| o.id == h)?;
            if v[i].closed {
                let o = v.remove(i);
                unsafe { Rs2AudioClose(o.stream) };
                o.wake.close();
                return None;
            }
            let o = &mut v[i];
            o.update();
            let target = o.target();
            while o.busy() && o.written < target {
                o.render(&mut tell);
            }
            while o.bufs.front().is_some_and(|b| b.end.is_some_and(|e| e <= o.played)) {
                let b = o.bufs.pop_front().unwrap();
                tell.push((MOM_DONE, b.hdr, b.token));
            }
            let ms = if o.busy() || o.running && !o.bufs.is_empty() { 5 } else { FOREVER };
            Some((o.cb, o.wake, ms))
        });
        let Some((cb, wake, ms)) = step else { return 0 };
        if tell.is_empty() {
            wake.wait(ms);
        }
        for (m, hdr, token) in tell.drain(..) {
            if hdr != 0 {
                give_back(hdr);
            }
            cb.tell(h, m, token, 0);
        }
    }
}

fn give_back(hdr: usize) {
    wr(hdr, HDR_FLAGS, rd(hdr, HDR_FLAGS) & !MHDR_INQUEUE | MHDR_DONE);
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn midiOutGetNumDevs() -> u32 {
    have_sound() as u32
}

fn device(id: u32) -> bool {
    midiOutGetNumDevs() != 0 && (id == 0 || id == MIDI_MAPPER) || with(id, |_| ()).is_some()
}

/// MIDIOUTCAPS (A: 52 bytes, W: 84).
fn caps(id: u32, p: usize, cb: u32, wide: bool) -> u32 {
    if !device(id) {
        return err::BADDEVICEID;
    }
    if p == 0 {
        return err::INVALPARAM;
    }
    let mut c = [0u8; 84];
    let b = c.as_mut_ptr() as usize;
    let n = if wide { 72 } else { 40 };
    wr16(b, 0, 1);
    wr16(b, 2, 0x66);
    wr(b, 4, 0x500);
    let mapper = id == MIDI_MAPPER;
    give(b + 8, 32, if mapper { "Microsoft MIDI Mapper" } else { "rs2 Synthesizer" }, wide);
    // MOD_SYNTH or MOD_MAPPER, voices, notes, channels.
    wr16(b, n, if mapper { 5 } else { 2 });
    wr16(b, n + 2, 64);
    wr16(b, n + 4, 64);
    wr16(b, n + 6, 0xffff);
    // MIDICAPS_VOLUME; MIDICAPS_STREAM is what midiStream can do alone.
    wr(b, n + 8, 1 | 8);
    put(p, cb.min(n as u32 + 12), &c);
    0
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn midiOutGetDevCapsA(id: usize, p: usize, cb: u32) -> u32 {
    caps(id as u32, p, cb, false)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn midiOutGetDevCapsW(id: usize, p: usize, cb: u32) -> u32 {
    caps(id as u32, p, cb, true)
}

pub fn open(ph: *mut usize, id: u32, cb: Callback, is_stream: bool) -> u32 {
    if midiOutGetNumDevs() == 0 || id != 0 && id != MIDI_MAPPER {
        // MIDIERR_NODEVICE from the mapper.
        return if midiOutGetNumDevs() == 0 && id == MIDI_MAPPER { 68 } else { err::BADDEVICEID };
    }
    if ph.is_null() || !cb.valid() {
        return err::INVALPARAM;
    }
    let mut stream = 0;
    if unsafe { Rs2AudioOpen(RATE, 2, 16, &mut stream) } != 0 {
        return err::ALLOCATED;
    }
    let h = new_handle();
    let mut m = Box::new(Midi {
        id: h,
        cb,
        stream,
        wake: Event::new(),
        closed: false,
        synth: Synth::new(RATE),
        written: 0,
        played: 0,
        last: 0,
        volume: 0,
        since: 0,
        base: 0,
        is_stream,
        running: false,
        bufs: VecDeque::new(),
        tempo: 500_000,
        division: 96,
        clock: 0,
        due: None,
        ticks: 0,
        last_due: 0,
    });
    m.set_volume(VOLUME.load(Ordering::Relaxed));
    MIDIS.with(|v| v.push(m));
    if !spawn(run, h as usize) {
        MIDIS.with(|v| v.retain(|o| o.id != h));
        unsafe { Rs2AudioClose(stream) };
        return err::NOMEM;
    }
    trace!("midiOutOpen -> {h:x}{}", if is_stream { " (stream)" } else { "" });
    unsafe { ph.write_unaligned(crate::handle(h)) };
    cb.tell(h, MOM_OPEN, 0, 0);
    0
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn midiOutOpen(ph: *mut usize, id: u32, cb: usize, inst: usize, flags: u32) -> u32 {
    open(ph, id, Callback::new(cb, inst, flags & !CALL16), false)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn midiOutClose(h: u32) -> u32 {
    let r = with(h, |o| {
        if !o.bufs.is_empty() {
            return Err(STILLPLAYING);
        }
        o.closed = true;
        o.wake.post();
        Ok(o.cb)
    });
    match r {
        None => err::INVALHANDLE,
        Some(Err(e)) => e,
        Some(Ok(cb)) => {
            cb.tell(h, MOM_CLOSE, 0, 0);
            0
        }
    }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn midiOutShortMsg(h: u32, m: u32) -> u32 {
    with(h, |o| {
        if m & 0xf0 == 0x90 {
            o.wake_up();
        }
        o.short(m);
        o.wake.post();
    })
    .map_or(err::INVALHANDLE, |_| 0)
}

fn prepare(h: u32, p: usize, on: bool) -> u32 {
    if with(h, |_| ()).is_none() {
        return err::INVALHANDLE;
    }
    if p == 0 {
        return err::INVALPARAM;
    }
    let f = rd(p, HDR_FLAGS);
    if f & MHDR_INQUEUE != 0 {
        return STILLPLAYING;
    }
    wr(p, HDR_FLAGS, if on { f & !MHDR_DONE | MHDR_PREPARED } else { f & !MHDR_PREPARED });
    0
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn midiOutPrepareHeader(h: u32, p: usize, _cb: u32) -> u32 {
    prepare(h, p, true)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn midiOutUnprepareHeader(h: u32, p: usize, _cb: u32) -> u32 {
    prepare(h, p, false)
}

pub fn long_msg(h: u32, p: usize, token: usize, data: usize) -> u32 {
    let r = with(h, |o| {
        if rd(p, HDR_FLAGS) & MHDR_PREPARED == 0 {
            return Err(UNPREPARED);
        }
        o.wake_up();
        o.long(bytes(data, rd(p, HDR_LEN)));
        o.wake.post();
        Ok(o.cb)
    });
    match r {
        None => err::INVALHANDLE,
        Some(Err(e)) => e,
        Some(Ok(cb)) => {
            give_back(p);
            cb.tell(h, MOM_DONE, token, 0);
            0
        }
    }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn midiOutLongMsg(h: u32, p: usize, _cb: u32) -> u32 {
    if p == 0 { err::INVALPARAM } else { long_msg(h, p, p, rdp(p, HDR_DATA)) }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn midiOutReset(h: u32) -> u32 {
    let r = with(h, |o| {
        o.synth.all_notes_off();
        o.synth.reset();
        unsafe { Rs2AudioStop(o.stream) };
        o.stop();
        o.wake.post();
        (o.bufs.drain(..).map(|b| (b.hdr, b.token)).collect::<Vec<_>>(), o.cb)
    });
    let Some((v, cb)) = r else { return err::INVALHANDLE };
    for (hdr, token) in v {
        give_back(hdr);
        cb.tell(h, MOM_DONE, token, 0);
    }
    0
}

impl Midi {
    fn stop(&mut self) {
        self.running = false;
        self.update();
        self.written = self.played;
        (self.clock, self.due, self.ticks, self.last_due) = (0, None, 0, 0);
    }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn midiOutGetVolume(h: u32, p: *mut u32) -> u32 {
    if p.is_null() {
        return err::INVALPARAM;
    }
    let v = match with(h, |o| o.volume) {
        Some(v) => v,
        None if device(h) => VOLUME.load(Ordering::Relaxed),
        None => return err::INVALHANDLE,
    };
    unsafe { p.write_unaligned(v) };
    0
}

pub fn set_device_volume(v: u32) {
    VOLUME.store(v, Ordering::Relaxed);
    MIDIS.with(|l| l.iter_mut().for_each(|o| o.set_volume(v)));
}

pub fn device_volume() -> u32 {
    VOLUME.load(Ordering::Relaxed)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn midiOutSetVolume(h: u32, v: u32) -> u32 {
    if with(h, |o| o.set_volume(v)).is_some() {
        return 0;
    }
    if !device(h) {
        return err::INVALHANDLE;
    }
    set_device_volume(v);
    0
}

/// Every instrument is there already.
#[unsafe(no_mangle)]
pub extern "stdcall" fn midiOutCachePatches(h: u32, _bank: u32, _p: usize, _fl: u32) -> u32 {
    with(h, |_| ()).map_or(err::INVALHANDLE, |_| 0)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn midiOutCacheDrumPatches(h: u32, _patch: u32, _p: usize, _fl: u32) -> u32 {
    with(h, |_| ()).map_or(err::INVALHANDLE, |_| 0)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn midiOutGetID(h: u32, p: *mut u32) -> u32 {
    if p.is_null() {
        return err::INVALPARAM;
    }
    with(h, |_| unsafe { p.write_unaligned(0) }).map_or(err::INVALHANDLE, |_| 0)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn midiOutMessage(_h: u32, _m: u32, _a: usize, _b: usize) -> u32 {
    err::NOTSUPPORTED
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn midiOutGetErrorTextA(e: u32, p: usize, cc: u32) -> u32 {
    put_error_text(e, p, cc, false)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn midiOutGetErrorTextW(e: u32, p: usize, cc: u32) -> u32 {
    put_error_text(e, p, cc, true)
}

// ---- Streams ----

/// midiStreamOpen(handle, device's number (written too), 1, callback,
/// instance, flags): paused until midiStreamRestart.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn midiStreamOpen(ph: *mut usize, pid: *mut u32, _n: u32, cb: usize, inst: usize, flags: u32) -> u32 {
    if pid.is_null() {
        return err::INVALPARAM;
    }
    open(ph, unsafe { *pid }, Callback::new(cb, inst, flags & !CALL16), true)
}

fn stream<R>(h: u32, f: impl FnOnce(&mut Midi) -> R) -> Result<R, u32> {
    with(h, |o| if o.is_stream { Ok(f(o)) } else { Err(err::INVALHANDLE) }).unwrap_or(Err(err::INVALHANDLE))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn midiStreamClose(h: u32) -> u32 {
    midiOutReset(h);
    midiOutClose(h)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn midiStreamOut(h: u32, p: usize, _cb: u32) -> u32 {
    if p == 0 {
        return err::INVALPARAM;
    }
    let r = stream(h, |o| {
        let f = rd(p, HDR_FLAGS);
        if f & MHDR_PREPARED == 0 {
            return UNPREPARED;
        }
        if f & MHDR_INQUEUE != 0 {
            return STILLPLAYING;
        }
        wr(p, HDR_FLAGS, f & !MHDR_DONE | MHDR_INQUEUE);
        let len = rd(p, HDR_RECORDED).min(rd(p, HDR_LEN));
        o.bufs.push_back(Buffer { hdr: p, token: p, data: rdp(p, HDR_DATA), len, off: 0, end: None });
        o.wake.post();
        0
    });
    r.unwrap_or_else(|e| e)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn midiStreamRestart(h: u32) -> u32 {
    stream(h, |o| {
        o.running = true;
        o.wake.post();
        0
    })
    .unwrap_or_else(|e| e)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn midiStreamPause(h: u32) -> u32 {
    stream(h, |o| {
        o.running = false;
        o.synth.all_notes_off();
        0
    })
    .unwrap_or_else(|e| e)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn midiStreamStop(h: u32) -> u32 {
    match stream(h, |_| ()) {
        Ok(()) => midiOutReset(h),
        Err(e) => e,
    }
}

/// midiStreamProperty: the time division (1) or the tempo (2); get is
/// 0x40000000, set 0x80000000.
#[unsafe(no_mangle)]
pub extern "stdcall" fn midiStreamProperty(h: u32, p: usize, what: u32) -> u32 {
    if p == 0 {
        return err::INVALPARAM;
    }
    let set = match what >> 30 {
        1 => false,
        2 => true,
        _ => return err::INVALPARAM,
    };
    stream(h, |o| {
        let v = match what & 0xffff {
            1 => &mut o.division,
            2 => &mut o.tempo,
            _ => return err::INVALPARAM,
        };
        if set {
            // A division in SMPTE frames is not here.
            let n = rd(p, 4);
            if n == 0 || what & 1 != 0 && n & 0x8000 != 0 {
                return err::INVALPARAM;
            }
            *v = n;
        } else {
            wr(p, 4, *v);
        }
        0
    })
    .unwrap_or_else(|e| e)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn midiStreamPosition(h: u32, t: usize, _cb: u32) -> u32 {
    if t == 0 {
        return err::INVALPARAM;
    }
    stream(h, |o| {
        o.update();
        // What is heard now, not what is made.
        let at = o.clock.saturating_sub((o.written - o.played) << 16);
        match rd16(t, 0) {
            1 => wr(t, 4, ((at >> 16) * 1000 / RATE as u64) as u32),
            // TIME_TICKS, TIME_MIDI (sixteenths).
            k @ (0x20 | 0x10) => {
                let tick = o.span(1).max(1);
                let v = if at >= o.last_due { o.ticks + (at - o.last_due) / tick } else { o.ticks.saturating_sub((o.last_due - at) / tick) };
                wr(t, 4, if k == 0x20 { v as u32 } else { (v * 4 / o.division.max(1) as u64) as u32 });
            }
            _ => {
                wr16(t, 0, 0x20);
                let tick = o.span(1).max(1);
                wr(t, 4, (at / tick) as u32);
            }
        }
        0
    })
    .unwrap_or_else(|e| e)
}

// ---- Input: none ----

#[unsafe(no_mangle)]
pub extern "stdcall" fn midiInGetNumDevs() -> u32 {
    0
}

macro_rules! no_input {
    ($($n:ident($($a:ident),*) = $e:expr;)*) => { $(
        #[unsafe(no_mangle)]
        pub extern "stdcall" fn $n($($a: u32),*) -> u32 { $(let _ = $a;)* $e }
    )* };
}

no_input! {
    midiInOpen(ph, id, cb, inst, flags) = err::BADDEVICEID;
    midiInGetDevCapsA(id, p, cb) = err::BADDEVICEID;
    midiInGetDevCapsW(id, p, cb) = err::BADDEVICEID;
    midiInClose(h) = err::INVALHANDLE;
    midiInStart(h) = err::INVALHANDLE;
    midiInStop(h) = err::INVALHANDLE;
    midiInReset(h) = err::INVALHANDLE;
    midiInGetID(h, p) = err::INVALHANDLE;
    midiInPrepareHeader(h, p, cb) = err::INVALHANDLE;
    midiInUnprepareHeader(h, p, cb) = err::INVALHANDLE;
    midiInAddBuffer(h, p, cb) = err::INVALHANDLE;
    midiInMessage(h, m, a, b) = err::INVALHANDLE;
    midiConnect(from, to, p) = err::INVALHANDLE;
    midiDisconnect(from, to, p) = err::INVALHANDLE;
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn midiInGetErrorTextA(e: u32, p: usize, cc: u32) -> u32 {
    put_error_text(e, p, cc, false)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn midiInGetErrorTextW(e: u32, p: usize, cc: u32) -> u32 {
    put_error_text(e, p, cc, true)
}
