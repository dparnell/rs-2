//! waveOut: a kernel stream for each open device, and a thread that
//! keeps it fed from the program's buffers and gives them back once they
//! have been heard (the stream's position has passed their end).

use alloc::boxed::Box;
use alloc::collections::VecDeque;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU32, Ordering};

use crate::format::{self, Format};
use crate::host::*;
use crate::sys::*;
use crate::{at, err, trace};

pub const WAVE_MAPPER: u32 = u32::MAX;
const WAVE_FORMAT_QUERY: u32 = 1;
const WAVE_MAPPED: u32 = 4;
const WAVE_FORMAT_DIRECT: u32 = 8;

pub const WOM_OPEN: u32 = 0x3bb;
pub const WOM_CLOSE: u32 = 0x3bc;
pub const WOM_DONE: u32 = 0x3bd;

// WAVEHDR (32 bytes, the same for 16-bit programs; 48 in Win64).
pub const HDR_DATA: usize = 0;
pub const HDR_LEN: usize = at(4, 8);
pub const HDR_RECORDED: usize = at(8, 12);
pub const HDR_FLAGS: usize = at(16, 24);
const HDR_LOOPS: usize = at(20, 28);
pub const HDR_SIZE: u32 = at(32, 48) as u32;
pub const WHDR_DONE: u32 = 1;
pub const WHDR_PREPARED: u32 = 2;
const WHDR_BEGINLOOP: u32 = 4;
const WHDR_ENDLOOP: u32 = 8;
pub const WHDR_INQUEUE: u32 = 0x10;

/// How much sound the kernel gets ahead of what it has played (its mixer
/// takes 100 ms of it at once).
const AHEAD_MS: u32 = 200;
/// Most device bytes made at a time.
const PIECE_MS: u32 = 40;

/// A buffer of the program's.
struct Buffer {
    /// Its header, and the address of it the program is told.
    hdr: usize,
    token: usize,
    data: usize,
    len: u32,
    flags: u32,
    loops: u32,
    /// Device bytes written when its last byte had been.
    end: Option<u64>,
}

struct Out {
    id: u32,
    fmt: Format,
    cb: Callback,
    stream: u32,
    wake: Event,
    paused: bool,
    closed: bool,
    /// Buffers not yet given back; `at` is the one being written, from
    /// byte `off` of it.
    bufs: VecDeque<Buffer>,
    at: usize,
    off: u32,
    /// Where the loop under way starts, and how often it is still to play.
    looping: Option<usize>,
    left: u32,
    /// `written` when this round of the loop began.
    round: u64,
    /// Device bytes written and played since the open; the kernel's last
    /// count of the latter; where waveOutGetPosition starts from.
    written: u64,
    played: u64,
    last: u32,
    zero: u64,
    volume: u32,
    /// The thread that is telling the program of a buffer now.
    telling: u32,
    rate: u32,
    pitch: u32,
}

static OUTS: Global<Vec<Box<Out>>> = Global::new(Vec::new());
/// The volume devices open with (waveOutSetVolume of the device's number).
static VOLUME: AtomicU32 = AtomicU32::new(u32::MAX);
static NEXT: AtomicU32 = AtomicU32::new(0);

/// A handle no device has a number like, for 16-bit programs too.
pub fn new_handle() -> u32 {
    0x2004 + (NEXT.fetch_add(1, Ordering::Relaxed) % 0x2000) * 4
}

fn with<R>(h: u32, f: impl FnOnce(&mut Out) -> R) -> Option<R> {
    OUTS.with(|v| v.iter_mut().find(|o| o.id == h && !o.closed).map(|o| f(o)))
}

impl Out {
    /// Bring `played` up to the kernel's count.
    fn update(&mut self) {
        let mut n = 0;
        if unsafe { Rs2AudioQueryPos(self.stream, &mut n) } == 0 {
            self.played += n.wrapping_sub(self.last) as u64;
            self.last = n;
        }
    }

    fn bytes_of(&self, ms: u32) -> u64 {
        let f = &self.fmt.dev;
        (f.rate * ms / 1000).max(1) as u64 * f.block_align as u64
    }

    fn set_volume(&mut self, v: u32) {
        self.volume = v;
        unsafe { Rs2AudioSetVolume(self.stream, format::kernel_volume(v)) };
    }

    /// Write a piece of the buffer at `at`; false when there is none.
    fn feed(&mut self) -> bool {
        let Some(b) = self.bufs.get(self.at) else { return false };
        if self.off == 0 && b.flags & WHDR_BEGINLOOP != 0 && self.looping.is_none() {
            self.looping = Some(self.at);
            self.left = b.loops;
            self.round = self.written;
        }
        let f = &self.fmt;
        let (block, piece) = if f.direct() {
            (f.app.block_align as u32, self.bytes_of(PIECE_MS) as u32)
        } else {
            let b = f.app.block_align.max(1) as u32;
            (b, (f.app.avg_bytes.max(f.app.rate / 2) * PIECE_MS / 1000).div_ceil(b).max(1) * b)
        };
        let mut n = (b.len - self.off).min(piece);
        // ADPCM's last block may be short; a PCM frame may not.
        if matches!(f.app.tag, 1 | 3 | 6 | 7) {
            n -= n % block;
        }
        if n != 0 {
            let mut d = f.convert(bytes(b.data + self.off as usize, n));
            let v = (self.volume & 0xffff, self.volume >> 16);
            if v.0 != v.1 {
                format::balance(&f.dev, v, d.to_mut());
            }
            unsafe { Rs2AudioWrite(self.stream, d.as_ptr(), d.len() as u32) };
            self.written += d.len() as u64;
            self.off += n;
            if self.off < b.len {
                return true;
            }
        }
        // The buffer is written.
        let last = b.flags & WHDR_ENDLOOP != 0;
        let end = self.written;
        self.bufs[self.at].end = Some(end);
        self.off = 0;
        match self.looping {
            // (A loop of nothing would never end.)
            Some(s) if last && self.left > 1 && end != self.round => {
                self.round = end;
                if self.left != u32::MAX {
                    self.left -= 1;
                }
                self.at = s;
            }
            _ => {
                if last {
                    self.looping = None;
                }
                self.at += 1;
            }
        }
        true
    }

    /// Take off the buffers that have been heard.
    fn heard(&mut self, done: &mut Vec<(usize, usize)>) {
        // Those of a loop under way play again.
        while self.at > 0 && self.looping != Some(0) && self.bufs[0].end.is_some_and(|e| e <= self.played) {
            let b = self.bufs.pop_front().unwrap();
            self.at -= 1;
            if let Some(s) = &mut self.looping {
                *s -= 1;
            }
            done.push((b.hdr, b.token));
        }
    }
}

/// Mark a header as the program's again.
pub fn give_back(hdr: usize) {
    wr(hdr, HDR_FLAGS, rd(hdr, HDR_FLAGS) & !WHDR_INQUEUE | WHDR_DONE);
}

extern "stdcall" fn run(h: usize) -> u32 {
    let h = h as u32;
    urgent();
    let me = unsafe { GetCurrentThreadId() };
    let mut done = Vec::new();
    loop {
        // (The callback, what to wait for and for how long.)
        let step = OUTS.with(|v| {
            let i = v.iter().position(|o| o.id == h)?;
            let o = &mut v[i];
            if o.closed {
                let o = v.remove(i);
                unsafe { Rs2AudioClose(o.stream) };
                o.wake.close();
                return None;
            }
            o.update();
            o.heard(&mut done);
            let ahead = o.bytes_of(AHEAD_MS);
            while !o.paused && o.written.saturating_sub(o.played) < ahead && o.feed() {}
            o.telling = if done.is_empty() { 0 } else { me };
            let ms = if o.bufs.is_empty() || o.paused { FOREVER } else { 5 };
            Some((o.cb, o.wake, ms))
        });
        let Some((cb, wake, ms)) = step else { return 0 };
        if done.is_empty() {
            wake.wait(ms);
            continue;
        }
        for (hdr, token) in done.drain(..) {
            give_back(hdr);
            trace!("waveOut {h:x}: buffer {token:x} done");
            cb.tell(h, WOM_DONE, token, 0);
        }
        OUTS.with(|v| v.iter_mut().filter(|o| o.id == h).for_each(|o| o.telling = 0));
    }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn waveOutGetNumDevs() -> u32 {
    have_sound() as u32
}

/// Whether `id` is the device's number (or the mapper's), or a handle.
fn device(id: u32) -> bool {
    waveOutGetNumDevs() != 0 && (id == 0 || id == WAVE_MAPPER) || with(id, |_| ()).is_some()
}

/// WAVEOUTCAPS (A: 52 bytes, W: 84) or WAVEINCAPS (48, 80).
pub fn wave_caps(id: u32, p: usize, cb: u32, wide: bool, out: bool) -> u32 {
    let name = match (id == WAVE_MAPPER, out) {
        (true, true) => "Microsoft Sound Mapper",
        (true, false) => "Microsoft Sound Mapper",
        (_, true) => "rs2 Audio Output",
        (_, false) => "rs2 Audio Input",
    };
    let mut c = [0u8; 84];
    let b = c.as_mut_ptr() as usize;
    let n = if wide { 72 } else { 40 };
    // MM_MICROSOFT, version 5.0.
    wr16(b, 0, 1);
    wr16(b, 2, if out { 0x64 } else { 0x65 });
    wr(b, 4, 0x500);
    give(b + 8, 32, name, wide);
    // 11, 22 and 44 kHz in all four ways.
    wr(b, n, 0xfff);
    wr16(b, n + 4, 2);
    // WAVECAPS_VOLUME, LRVOLUME, SAMPLEACCURATE.
    let size = if out {
        wr(b, n + 8, 0x2c);
        n + 12
    } else {
        n + 8
    };
    put(p, cb.min(size as u32), &c);
    0
}

fn caps(id: u32, p: usize, cb: u32, wide: bool) -> u32 {
    if !device(id) {
        return err::BADDEVICEID;
    }
    if p == 0 {
        return err::INVALPARAM;
    }
    wave_caps(id, p, cb, wide, true)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn waveOutGetDevCapsA(id: usize, p: usize, cb: u32) -> u32 {
    caps(id as u32, p, cb, false)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn waveOutGetDevCapsW(id: usize, p: usize, cb: u32) -> u32 {
    caps(id as u32, p, cb, true)
}

/// Open the device; `cb16` marks a 16-bit program's callback.
pub fn open(ph: *mut usize, id: u32, fmt: usize, cb: Callback, flags: u32) -> u32 {
    if waveOutGetNumDevs() == 0 || id != 0 && id != WAVE_MAPPER {
        return if waveOutGetNumDevs() == 0 && id == WAVE_MAPPER { err::NODRIVER } else { err::BADDEVICEID };
    }
    let Some(f) = Format::read(fmt) else { return if fmt == 0 { err::INVALPARAM } else { err::BADFORMAT } };
    // Only the mapper converts.
    if !f.direct() && (flags & WAVE_FORMAT_DIRECT != 0 || id != WAVE_MAPPER && flags & WAVE_MAPPED == 0) {
        return err::BADFORMAT;
    }
    if flags & WAVE_FORMAT_QUERY != 0 {
        return 0;
    }
    if ph.is_null() || !cb.valid() {
        return err::INVALPARAM;
    }
    let mut stream = 0;
    if unsafe { Rs2AudioOpen(f.dev.rate, f.dev.channels as u32, f.dev.bits as u32, &mut stream) } != 0 {
        return err::ALLOCATED;
    }
    let h = new_handle();
    let mut o = Box::new(Out {
        id: h,
        fmt: f,
        cb,
        stream,
        wake: Event::new(),
        paused: false,
        closed: false,
        bufs: VecDeque::new(),
        at: 0,
        off: 0,
        looping: None,
        left: 0,
        round: 0,
        written: 0,
        played: 0,
        last: 0,
        zero: 0,
        volume: 0,
        telling: 0,
        rate: 0x1_0000,
        pitch: 0x1_0000,
    });
    o.set_volume(VOLUME.load(Ordering::Relaxed));
    OUTS.with(|v| v.push(o));
    if !spawn(run, h as usize) {
        OUTS.with(|v| v.retain(|o| o.id != h));
        unsafe { Rs2AudioClose(stream) };
        return err::NOMEM;
    }
    trace!("waveOutOpen {:?} -> {h:x}", f.app);
    unsafe { ph.write_unaligned(crate::handle(h)) };
    cb.tell(h, WOM_OPEN, 0, 0);
    0
}

/// waveOutOpen(handle, device, format, callback, instance, flags).
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn waveOutOpen(ph: *mut usize, id: u32, fmt: usize, cb: usize, inst: usize, flags: u32) -> u32 {
    open(ph, id, fmt, Callback::new(cb, inst, flags & !CALL16), flags)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn waveOutClose(h: u32) -> u32 {
    let me = unsafe { GetCurrentThreadId() };
    // A function being told of the last buffer by the device's thread
    // still uses what the program frees after this.
    for _ in 0..200 {
        match with(h, |o| o.telling != 0 && o.telling != me && o.bufs.is_empty()) {
            Some(true) => unsafe { DosSleep(5) },
            _ => break,
        };
    }
    let r = with(h, |o| {
        if !o.bufs.is_empty() {
            return Err(err::STILLPLAYING);
        }
        o.closed = true;
        o.wake.post();
        Ok(o.cb)
    });
    match r {
        None => err::INVALHANDLE,
        Some(Err(e)) => e,
        Some(Ok(cb)) => {
            trace!("waveOutClose {h:x}");
            cb.tell(h, WOM_CLOSE, 0, 0);
            0
        }
    }
}

/// waveOut- and waveInPrepareHeader.
pub fn prepare(known: bool, p: usize, cb: u32) -> u32 {
    if !known {
        return err::INVALHANDLE;
    }
    if p == 0 || cb < HDR_SIZE {
        return err::INVALPARAM;
    }
    let f = rd(p, HDR_FLAGS);
    if f & WHDR_INQUEUE != 0 {
        return err::STILLPLAYING;
    }
    wr(p, HDR_FLAGS, f & !WHDR_DONE | WHDR_PREPARED);
    0
}

pub fn unprepare(known: bool, p: usize, cb: u32) -> u32 {
    if !known {
        return err::INVALHANDLE;
    }
    if p == 0 || cb < HDR_SIZE {
        return err::INVALPARAM;
    }
    let f = rd(p, HDR_FLAGS);
    if f & WHDR_INQUEUE != 0 {
        return err::STILLPLAYING;
    }
    wr(p, HDR_FLAGS, f & !WHDR_PREPARED | WHDR_DONE);
    0
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn waveOutPrepareHeader(h: u32, p: usize, cb: u32) -> u32 {
    prepare(with(h, |_| ()).is_some(), p, cb)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn waveOutUnprepareHeader(h: u32, p: usize, cb: u32) -> u32 {
    unprepare(with(h, |_| ()).is_some(), p, cb)
}

/// Queue a buffer: its header at `p`, which the program knows as `token`,
/// the data at `data`.
pub fn write(h: u32, p: usize, token: usize, data: usize) -> u32 {
    let r = with(h, |o| {
        let f = rd(p, HDR_FLAGS);
        if f & WHDR_PREPARED == 0 {
            return err::UNPREPARED;
        }
        if f & WHDR_INQUEUE != 0 {
            return err::STILLPLAYING;
        }
        wr(p, HDR_FLAGS, f & !WHDR_DONE | WHDR_INQUEUE);
        let len = if data == 0 { 0 } else { rd(p, HDR_LEN) };
        o.bufs.push_back(Buffer { hdr: p, token, data, len, flags: f, loops: rd(p, HDR_LOOPS), end: None });
        o.wake.post();
        0
    });
    r.unwrap_or(err::INVALHANDLE)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn waveOutWrite(h: u32, p: usize, cb: u32) -> u32 {
    if p == 0 || cb < HDR_SIZE {
        return err::INVALPARAM;
    }
    write(h, p, p, rdp(p, HDR_DATA))
}

fn pause(h: u32, on: bool) -> u32 {
    with(h, |o| {
        o.paused = on;
        unsafe { Rs2AudioPause(o.stream, on as u32) };
        o.wake.post();
    })
    .map_or(err::INVALHANDLE, |_| 0)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn waveOutPause(h: u32) -> u32 {
    pause(h, true)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn waveOutRestart(h: u32) -> u32 {
    pause(h, false)
}

/// Every buffer goes back at once; the position starts from 0.
#[unsafe(no_mangle)]
pub extern "stdcall" fn waveOutReset(h: u32) -> u32 {
    let r = with(h, |o| {
        unsafe {
            Rs2AudioStop(o.stream);
            Rs2AudioPause(o.stream, 0);
        }
        o.paused = false;
        o.update();
        o.written = o.played;
        o.zero = o.played;
        (o.at, o.off, o.looping) = (0, 0, None);
        o.wake.post();
        let v: Vec<_> = o.bufs.drain(..).map(|b| (b.hdr, b.token)).collect();
        (v, o.cb)
    });
    let Some((v, cb)) = r else { return err::INVALHANDLE };
    trace!("waveOutReset {h:x}: {} buffers", v.len());
    for (hdr, token) in v {
        give_back(hdr);
        cb.tell(h, WOM_DONE, token, 0);
    }
    0
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn waveOutBreakLoop(h: u32) -> u32 {
    with(h, |o| o.left = 1).map_or(err::INVALHANDLE, |_| 0)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn waveOutGetPosition(h: u32, t: usize, cb: u32) -> u32 {
    if t == 0 || cb < 8 {
        return err::INVALPARAM;
    }
    with(h, |o| {
        o.update();
        format::put_time(t, &o.fmt.app, o.fmt.app_bytes(o.played - o.zero));
    })
    .map_or(err::INVALHANDLE, |_| 0)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn waveOutGetVolume(h: u32, p: *mut u32) -> u32 {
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

/// Of the device: for every wave the program plays.
pub fn set_device_volume(v: u32) {
    VOLUME.store(v, Ordering::Relaxed);
    OUTS.with(|l| l.iter_mut().for_each(|o| o.set_volume(v)));
}

pub fn device_volume() -> u32 {
    VOLUME.load(Ordering::Relaxed)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn waveOutSetVolume(h: u32, v: u32) -> u32 {
    if with(h, |o| o.set_volume(v)).is_some() {
        return 0;
    }
    if !device(h) {
        return err::INVALHANDLE;
    }
    set_device_volume(v);
    0
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn waveOutGetPitch(h: u32, p: *mut u32) -> u32 {
    with(h, |o| unsafe { *p = o.pitch }).map_or(err::INVALHANDLE, |_| err::NOTSUPPORTED)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn waveOutSetPitch(h: u32, _v: u32) -> u32 {
    with(h, |_| ()).map_or(err::INVALHANDLE, |_| err::NOTSUPPORTED)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn waveOutGetPlaybackRate(h: u32, p: *mut u32) -> u32 {
    with(h, |o| unsafe { *p = o.rate }).map_or(err::INVALHANDLE, |_| err::NOTSUPPORTED)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn waveOutSetPlaybackRate(h: u32, _v: u32) -> u32 {
    with(h, |_| ()).map_or(err::INVALHANDLE, |_| err::NOTSUPPORTED)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn waveOutGetID(h: u32, p: *mut u32) -> u32 {
    if p.is_null() {
        return err::INVALPARAM;
    }
    with(h, |_| unsafe { p.write_unaligned(0) }).map_or(err::INVALHANDLE, |_| 0)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn waveOutMessage(_h: u32, _m: u32, _a: usize, _b: usize) -> u32 {
    err::NOTSUPPORTED
}

/// The text of a waveOut, waveIn, midiOut or midiIn error; null for none.
fn error_text(e: u32) -> Option<&'static str> {
    Some(match e {
        0 => "The specified command was carried out.",
        1 => "Undefined external error.",
        2 => "A device ID has been used that is out of range for your system.",
        3 => "The driver was not enabled.",
        4 => "The specified device is already in use.  Wait until it is free, and then try again.",
        5 => "The specified device handle is invalid.",
        6 => "There is no driver installed on your system.",
        7 => "There is not enough memory available for this task.  Quit one or more applications to increase available memory, and then try again.",
        8 => "This function is not supported.  Use the Capabilities function to determine which functions and messages the driver supports.",
        9 => "An error number was specified that is not defined in the system.",
        10 => "An invalid flag was passed to a system function.",
        11 => "An invalid parameter was passed to a system function.",
        12 => "The specified handle is being used simultaneously by another thread (eg callback).",
        32 => "The specified format is not supported or cannot be translated.  Use the Capabilities function to determine the supported formats.",
        33 => "Cannot perform this operation while media data is still playing.  Reset the device, or wait until the data is finished playing.",
        34 => "The wave header was not prepared.  Use the Prepare function to prepare the header, and then try again.",
        35 => "Cannot open the device without using the WAVE_ALLOWSYNC flag.  Use the flag, and then try again.",
        64 => "The MIDI header was not prepared.  Use the Prepare function to prepare the header, and then try again.",
        65 => "Cannot perform this operation while media data is still playing.  Reset the device, or wait until the data is finished playing.",
        66 => "A MIDI map was not found.  There may be a problem with the driver, or the MIDIMAP.CFG file may be corrupt or missing.",
        67 => "The port is transmitting data to the device.  Wait until the data has been transmitted, and then try again.",
        68 => "The current MIDI Mapper setup refers to a MIDI device that is not installed on the system.",
        69 => "The current MIDI setup is damaged.",
        70 => "Cannot use the song-pointer time format and the SMPTE time format together.",
        71 => "The specified MIDI device is not a stream's.",
        _ => return None,
    })
}

pub fn put_error_text(e: u32, p: usize, cc: u32, wide: bool) -> u32 {
    if p == 0 || cc == 0 {
        return err::INVALPARAM;
    }
    let Some(t) = error_text(e) else { return err::BADERRNUM };
    give(p, cc, t, wide);
    0
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn waveOutGetErrorTextA(e: u32, p: usize, cc: u32) -> u32 {
    put_error_text(e, p, cc, false)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn waveOutGetErrorTextW(e: u32, p: usize, cc: u32) -> u32 {
    put_error_text(e, p, cc, true)
}
