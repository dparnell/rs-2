//! WAVEMIX: sounds from memory on eight channels at once, for WIN16's
//! WAVEMIX.DLL (Microsoft's, for games: docs/WIN16.md).
//!
//! Microsoft's mixes the channels itself into the one wave device a card
//! had, from a timer and WaveMixPump, and must mix again what it had
//! already queued when a sound starts. Here each channel is a stream of
//! the kernel's mixer: a sound starts at once, and nothing depends on
//! the program pumping.

use alloc::boxed::Box;
use alloc::collections::VecDeque;
use alloc::sync::Arc;
use alloc::vec::Vec;

use mmfmt::wav;

use crate::format::Format;
use crate::host::{host16, HOST_WINDOW};
use crate::sys::*;
use crate::waveout::new_handle;
use crate::{err, trace};

const CHANNELS: usize = 8;
const MM_WOM_DONE: u32 = 0x3bd;
const AHEAD_MS: u32 = 200;
const PIECE_MS: u32 = 40;
/// How far ahead of the hardware the kernel mixes: a stream begun this
/// long before another ends follows it without a gap.
const LEAD_MS: u32 = 100;

// WaveMixPlay's flags.
const CLEARQUEUE: u32 = 1;
const USELRUCHANNEL: u32 = 2;
const HIPRIORITY: u32 = 4;
const WAIT: u32 = 8;
// WaveMixFlushChannel's and CloseChannel's.
const ALL: u32 = 1;

struct Wave {
    rate: u32,
    channels: u32,
    bits: u32,
    data: Vec<u8>,
}

impl Wave {
    fn key(&self) -> (u32, u32, u32) {
        (self.rate, self.channels, self.bits)
    }

    fn bytes(&self, ms: u32) -> usize {
        ((self.rate * ms / 1000).max(1) * self.channels * self.bits / 8) as usize
    }
}

struct Play {
    wave: Arc<Wave>,
    /// The program's address of the wave.
    token: u32,
    /// Times left to play after this one (0xFFFF: for ever).
    loops: u32,
    hwnd: u32,
    at: usize,
    /// The channel's bytes written at its end.
    end: Option<u32>,
}

#[derive(Default)]
struct Channel {
    open: bool,
    stream: u32,
    format: (u32, u32, u32),
    written: u32,
    queue: VecDeque<Play>,
    /// The end of a sound whose successor, of another format, has a
    /// stream of its own already.
    tail: Option<(u32, Play)>,
    /// When it last began or ended a sound: the least recently used one
    /// is WMIX_USELRUCHANNEL's.
    used: u32,
}

struct Session {
    id: u32,
    active: bool,
    wake: Event,
    channels: [Channel; CHANNELS],
    waves: Vec<(u32, Arc<Wave>)>,
    /// Plays with WMIX_WAIT, for the next one without.
    waiting: Vec<(usize, u32, Play)>,
}

static SESSIONS: Global<Vec<Box<Session>>> = Global::new(Vec::new());

fn with<R>(h: u32, f: impl FnOnce(&mut Session) -> R) -> Option<R> {
    SESSIONS.with(|v| v.iter_mut().find(|s| s.id == h).map(|s| f(s)))
}

fn close(stream: u32) {
    if stream != 0 {
        unsafe {
            Rs2AudioStop(stream);
            Rs2AudioClose(stream);
        }
    }
}

fn played(stream: u32) -> u32 {
    let mut n = 0;
    if stream != 0 {
        unsafe { Rs2AudioQueryPos(stream, &mut n) };
    }
    n
}

impl Channel {
    fn silence(&mut self) {
        close(self.stream);
        close(self.tail.take().map_or(0, |t| t.0));
        (self.stream, self.written) = (0, 0);
    }

    /// Keep it fed; the plays that have ended go to `done`.
    fn step(&mut self, n: usize, done: &mut Vec<(u32, u32, u32)>) {
        if let Some((s, p)) = self.tail.take_if(|(s, p)| p.end.is_some_and(|e| played(*s).wrapping_sub(e) as i32 >= 0)) {
            close(s);
            done.push((p.hwnd, n as u32, p.token));
        }
        loop {
            let Some(key) = self.queue.front().map(|p| p.wave.key()) else { return };
            if self.stream == 0 || self.format != key {
                close(self.stream);
                self.written = 0;
                let (r, c, b) = key;
                let mut h = 0;
                if unsafe { Rs2AudioOpen(r, c, b, &mut h) } != 0 {
                    // No stream to be had: over at once.
                    let p = self.queue.pop_front().unwrap();
                    done.push((p.hwnd, n as u32, p.token));
                    continue;
                }
                (self.stream, self.format) = (h, (r, c, b));
            }
            let played = played(self.stream);
            // The sound under way and those of the same format behind it.
            let same: Vec<bool> = self.queue.iter().map(|p| p.wave.key() == self.format).collect();
            for (p, same) in self.queue.iter_mut().zip(same) {
                if !same {
                    break;
                }
                let ahead = p.wave.bytes(AHEAD_MS) as u32;
                while p.end.is_none() && self.written.wrapping_sub(played) < ahead {
                    let m = p.wave.bytes(PIECE_MS).min(p.wave.data.len() - p.at);
                    if m > 0 {
                        unsafe { Rs2AudioWrite(self.stream, p.wave.data[p.at..].as_ptr(), m as u32) };
                    }
                    self.written = self.written.wrapping_add(m as u32);
                    p.at += m;
                    if p.at == p.wave.data.len() {
                        if p.loops > 0 && p.at > 0 {
                            p.loops -= (p.loops != 0xffff) as u32;
                            p.at = 0;
                        } else {
                            p.end = Some(self.written);
                        }
                    }
                }
                if p.end.is_none() {
                    break;
                }
            }
            let over = self.queue.front().is_some_and(|p| p.end.is_some_and(|e| played.wrapping_sub(e) as i32 >= 0));
            if !over {
                let (Some(p), Some(next)) = (self.queue.front(), self.queue.get(1)) else { return };
                let near = p.end.is_some_and(|e| e.wrapping_sub(played) <= p.wave.bytes(LEAD_MS) as u32);
                if near && next.wave.key() != self.format && self.tail.is_none() {
                    self.tail = Some((core::mem::take(&mut self.stream), self.queue.pop_front().unwrap()));
                    continue;
                }
                return;
            }
            let p = self.queue.pop_front().unwrap();
            self.used = GetTickCount();
            done.push((p.hwnd, n as u32, p.token));
            if self.queue.front().is_none_or(|q| q.wave.key() != self.format) {
                // The next one opens a stream of its own.
                close(core::mem::take(&mut self.stream));
            }
        }
    }
}

extern "stdcall" fn run(h: usize) -> u32 {
    let h = h as u32;
    urgent();
    let mut done = Vec::new();
    loop {
        let step = with(h, |s| {
            if s.active {
                for (n, c) in s.channels.iter_mut().enumerate() {
                    c.step(n, &mut done);
                }
            }
            let busy = s.active && s.channels.iter().any(|c| !c.queue.is_empty() || c.tail.is_some());
            (s.wake, if busy { 5 } else { FOREVER })
        });
        // (The session's closing leaves the semaphore to this thread: it
        // may be waiting on it.)
        let Some((wake, ms)) = step else { return 0 };
        for (hwnd, n, token) in done.drain(..) {
            trace!("WAVEMIX: channel {n} done");
            if hwnd != 0 {
                host16(HOST_WINDOW, hwnd, MM_WOM_DONE, n, token, 0, 0);
            }
        }
        wake.wait(ms);
    }
}

/// WaveMixInit, WaveMixConfigureInit: a session (inactive), 0 without
/// sound.
#[unsafe(no_mangle)]
pub extern "C" fn Rs2MixInit() -> u32 {
    if !have_sound() {
        return 0;
    }
    let h = new_handle();
    let s = Session { id: h, active: false, wake: Event::new(), channels: Default::default(), waves: Vec::new(), waiting: Vec::new() };
    SESSIONS.with(|v| v.push(Box::new(s)));
    if !spawn(run, h as usize) {
        SESSIONS.with(|v| v.retain(|s| s.id != h));
        return 0;
    }
    trace!("WaveMixInit -> {h:x}");
    h
}

/// WaveMixActivate: an inactive session is silent and keeps its queues.
#[unsafe(no_mangle)]
pub extern "C" fn Rs2MixActivate(h: u32, on: u32) -> u32 {
    with(h, |s| {
        s.active = on != 0;
        if !s.active {
            for c in &mut s.channels {
                // From where each was heard to, or nearly.
                if let Some(p) = c.queue.front_mut() {
                    p.at = p.at.saturating_sub(c.written.wrapping_sub(played(c.stream)) as usize);
                }
                c.queue.iter_mut().for_each(|p| p.end = None);
                c.queue.iter_mut().skip(1).for_each(|p| p.at = 0);
                if let Some((s, mut p)) = c.tail.take() {
                    let left = p.end.take().map_or(0, |e| (e.wrapping_sub(played(s)) as i32).max(0));
                    p.at = p.wave.data.len().saturating_sub(left as usize);
                    close(s);
                    c.queue.push_front(p);
                }
                c.silence();
            }
        }
        s.wake.post();
    })
    .map_or(err::INVALHANDLE, |_| 0)
}

/// The wave of a WAVE file's bytes, for the program's `token`; false if
/// it is not one.
fn add(h: u32, token: u32, d: &[u8]) -> bool {
    let Some(w) = wav::parse(d).ok() else { return false };
    let Some(f) = Format::of(w.format) else { return false };
    let mut data = f.convert(w.data(d)).into_owned();
    // Whole frames: the rest would never be played.
    let frame = (f.dev.channels as usize * f.dev.bits as usize / 8).max(1);
    data.truncate(data.len() / frame * frame);
    let w = Arc::new(Wave { rate: f.dev.rate, channels: f.dev.channels as u32, bits: f.dev.bits as u32, data });
    with(h, |s| s.waves.push((token, w))).is_some()
}

/// WaveMixOpenWave of a file.
#[unsafe(no_mangle)]
pub extern "C" fn Rs2MixOpenFile(h: u32, token: u32, name: u32) -> u32 {
    let n = text_a(name as usize);
    let ok = read_file(&n).is_some_and(|d| add(h, token, &d));
    trace!("WaveMixOpenWave {n:?} -> {ok}");
    ok as u32
}

/// WaveMixOpenWave of a resource's or the program's memory.
#[unsafe(no_mangle)]
pub extern "C" fn Rs2MixOpenMemory(h: u32, token: u32, p: u32, n: u32) -> u32 {
    if p == 0 || n < 12 || bytes(p as usize, 4) != b"RIFF" {
        return 0;
    }
    add(h, token, bytes(p as usize, n.min(rd(p as usize, 4).saturating_add(8)))) as u32
}

/// WaveMixFreeWave: not while a channel plays it.
#[unsafe(no_mangle)]
pub extern "C" fn Rs2MixFreeWave(h: u32, token: u32) -> u32 {
    with(h, |s| {
        let Some(i) = s.waves.iter().position(|w| w.0 == token) else { return err::INVALPARAM };
        // (The sound's data stays with a play under way.)
        s.waves.remove(i);
        0
    })
    .unwrap_or(err::INVALHANDLE)
}

/// WaveMixOpenChannel(session, channel or number, WMIX_OPENSINGLE,
/// _OPENALL or _OPENCOUNT).
#[unsafe(no_mangle)]
pub extern "C" fn Rs2MixOpenChannel(h: u32, n: u32, fl: u32) -> u32 {
    with(h, |s| {
        let r = match fl {
            0 if (n as usize) < CHANNELS => n as usize..n as usize + 1,
            1 => 0..CHANNELS,
            2 if n > 0 && n as usize <= CHANNELS => 0..n as usize,
            0 | 2 => return err::INVALPARAM,
            _ => return err::INVALFLAG,
        };
        s.channels[r].iter_mut().for_each(|c| c.open = true);
        0
    })
    .unwrap_or(err::INVALHANDLE)
}

/// WaveMixFlushChannel; with `close`, WaveMixCloseChannel.
#[unsafe(no_mangle)]
pub extern "C" fn Rs2MixFlushChannel(h: u32, n: u32, fl: u32, close: u32) -> u32 {
    with(h, |s| {
        let r = if fl & ALL != 0 { 0..CHANNELS } else { n as usize..n as usize + 1 };
        if r.end > CHANNELS {
            return err::INVALPARAM;
        }
        s.waiting.retain(|w| !r.contains(&w.0));
        for c in &mut s.channels[r] {
            c.queue.clear();
            c.silence();
            if close != 0 {
                c.open = false;
            }
        }
        0
    })
    .unwrap_or(err::INVALHANDLE)
}

/// Queue a play. Those it puts out are not told of.
fn start(s: &mut Session, n: usize, fl: u32, p: Play) {
    let c = &mut s.channels[n];
    if fl & (CLEARQUEUE | HIPRIORITY) != 0 {
        if fl & CLEARQUEUE != 0 {
            c.queue.clear();
        } else {
            // Before the others: the one under way ends.
            c.queue.pop_front();
            for q in &mut c.queue {
                (q.at, q.end) = (0, None);
            }
        }
        c.silence();
        c.queue.push_front(p);
    } else {
        c.queue.push_back(p);
    }
    c.used = GetTickCount();
}

/// WaveMixPlay(session, channel, wave, window, flags, loops).
#[unsafe(no_mangle)]
pub extern "C" fn Rs2MixPlay(h: u32, n: u32, token: u32, hwnd: u32, fl: u32, loops: u32) -> u32 {
    let r = with(h, |s| {
        if !s.active {
            return err::ALLOCATED;
        }
        let Some(wave) = s.waves.iter().find(|w| w.0 == token).map(|w| w.1.clone()) else { return err::INVALPARAM };
        if fl & !0xf != 0 {
            return err::INVALFLAG;
        }
        let n = if fl & USELRUCHANNEL != 0 {
            // A free one, else the one used longest ago.
            let now = GetTickCount();
            let taken = |i: usize| s.waiting.iter().any(|w| w.0 == i);
            let best = (0..CHANNELS).filter(|&i| s.channels[i].open).min_by_key(|&i| {
                let c = &s.channels[i];
                (!c.queue.is_empty() || c.tail.is_some() || taken(i), u32::MAX - now.wrapping_sub(c.used))
            });
            match best {
                Some(i) => i,
                None => return err::INVALPARAM,
            }
        } else {
            n as usize
        };
        if n >= CHANNELS || !s.channels[n].open {
            return err::INVALPARAM;
        }
        let p = Play { wave, token, loops: loops & 0xffff, hwnd, at: 0, end: None };
        s.waiting.push((n, fl, p));
        if fl & WAIT == 0 {
            // All those that waited start together with it.
            for (n, fl, p) in core::mem::take(&mut s.waiting) {
                start(s, n, fl, p);
            }
            s.wake.post();
        }
        0
    })
    .unwrap_or(err::INVALHANDLE);
    trace!("WaveMixPlay({h:x}, {n}, {token:x}, {hwnd:x}, {fl:x}, {loops}) -> {r}");
    r
}

/// WaveMixCloseSession: with its waves and channels.
#[unsafe(no_mangle)]
pub extern "C" fn Rs2MixClose(h: u32) -> u32 {
    let s = SESSIONS.with(|v| v.iter().position(|s| s.id == h).map(|i| v.remove(i)));
    let Some(mut s) = s else { return err::INVALHANDLE };
    s.channels.iter_mut().for_each(|c| c.silence());
    s.wake.post();
    0
}
