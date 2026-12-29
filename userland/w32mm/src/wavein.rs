//! waveIn: the kernel's capture stream, read by a thread into the
//! program's buffers.

use alloc::boxed::Box;
use alloc::collections::VecDeque;
use alloc::vec::Vec;

use crate::format::{self, Format};
use crate::host::*;
use crate::sys::*;
use crate::waveout::*;
use crate::{err, trace};

const WIM_OPEN: u32 = 0x3be;
const WIM_CLOSE: u32 = 0x3bf;
const WIM_DATA: u32 = 0x3c0;

struct Buffer {
    hdr: usize,
    token: usize,
    data: usize,
    len: u32,
    got: u32,
}

struct In {
    id: u32,
    fmt: Format,
    cb: Callback,
    stream: u32,
    wake: Event,
    started: bool,
    closed: bool,
    bufs: VecDeque<Buffer>,
    /// Bytes recorded since the start.
    total: u64,
}

static INS: Global<Vec<Box<In>>> = Global::new(Vec::new());

fn with<R>(h: u32, f: impl FnOnce(&mut In) -> R) -> Option<R> {
    INS.with(|v| v.iter_mut().find(|o| o.id == h && !o.closed).map(|o| f(o)))
}

fn finish(b: &Buffer) {
    wr(b.hdr, HDR_RECORDED, b.got);
    give_back(b.hdr);
}

extern "stdcall" fn run(h: usize) -> u32 {
    let h = h as u32;
    urgent();
    loop {
        let step = INS.with(|v| {
            let i = v.iter().position(|o| o.id == h)?;
            if v[i].closed {
                let o = v.remove(i);
                unsafe { Rs2AudioClose(o.stream) };
                o.wake.close();
                return None;
            }
            let o = &mut v[i];
            let mut done = None;
            if o.started {
                if let Some(b) = o.bufs.front_mut() {
                    let mut n = 0;
                    // What there is, without waiting.
                    unsafe { Rs2AudioRead(o.stream, (b.data + b.got as usize) as *mut u8, b.len - b.got, 0, &mut n) };
                    b.got += n;
                    o.total += n as u64;
                    if b.len - b.got < o.fmt.dev.block_align as u32 {
                        done = o.bufs.pop_front();
                    }
                }
            }
            Some((o.cb, o.wake, o.started && !o.bufs.is_empty(), done))
        });
        let Some((cb, wake, busy, done)) = step else { return 0 };
        match done {
            Some(b) => {
                finish(&b);
                cb.tell(h, WIM_DATA, b.token, 0);
            }
            None => {
                wake.wait(if busy { 10 } else { FOREVER });
            }
        }
    }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn waveInGetNumDevs() -> u32 {
    let mut t = 0;
    (unsafe { Rs2AudioSetInput(0, &mut t) } == 0) as u32
}

fn device(id: u32) -> bool {
    waveInGetNumDevs() != 0 && (id == 0 || id == WAVE_MAPPER) || with(id, |_| ()).is_some()
}

fn caps(id: u32, p: usize, cb: u32, wide: bool) -> u32 {
    if !device(id) {
        return err::BADDEVICEID;
    }
    if p == 0 {
        return err::INVALPARAM;
    }
    wave_caps(id, p, cb, wide, false)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn waveInGetDevCapsA(id: usize, p: usize, cb: u32) -> u32 {
    caps(id as u32, p, cb, false)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn waveInGetDevCapsW(id: usize, p: usize, cb: u32) -> u32 {
    caps(id as u32, p, cb, true)
}

pub fn open(ph: *mut usize, id: u32, fmt: usize, cb: Callback, flags: u32) -> u32 {
    if waveInGetNumDevs() == 0 || id != 0 && id != WAVE_MAPPER {
        return if waveInGetNumDevs() == 0 && id == WAVE_MAPPER { err::NODRIVER } else { err::BADDEVICEID };
    }
    let Some(f) = Format::read(fmt).filter(|f| f.direct()) else { return if fmt == 0 { err::INVALPARAM } else { err::BADFORMAT } };
    // WAVE_FORMAT_QUERY
    if flags & 1 != 0 {
        return 0;
    }
    if ph.is_null() || !cb.valid() {
        return err::INVALPARAM;
    }
    let mut stream = 0;
    match unsafe { Rs2AudioOpenInput(f.dev.rate, f.dev.channels as u32, f.dev.bits as u32, &mut stream) } {
        0 => {}
        // The hardware records for one program at a time.
        170 => return err::ALLOCATED,
        _ => return err::NODRIVER,
    }
    // Nothing is kept until waveInStart.
    unsafe { Rs2AudioPause(stream, 1) };
    let h = new_handle();
    let o = In { id: h, fmt: f, cb, stream, wake: Event::new(), started: false, closed: false, bufs: VecDeque::new(), total: 0 };
    INS.with(|v| v.push(Box::new(o)));
    if !spawn(run, h as usize) {
        INS.with(|v| v.retain(|o| o.id != h));
        unsafe { Rs2AudioClose(stream) };
        return err::NOMEM;
    }
    trace!("waveInOpen {:?} -> {h:x}", f.app);
    unsafe { ph.write_unaligned(crate::handle(h)) };
    cb.tell(h, WIM_OPEN, 0, 0);
    0
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn waveInOpen(ph: *mut usize, id: u32, fmt: usize, cb: usize, inst: usize, flags: u32) -> u32 {
    open(ph, id, fmt, Callback::new(cb, inst, flags & !CALL16), flags)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn waveInClose(h: u32) -> u32 {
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
            cb.tell(h, WIM_CLOSE, 0, 0);
            0
        }
    }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn waveInPrepareHeader(h: u32, p: usize, cb: u32) -> u32 {
    prepare(with(h, |_| ()).is_some(), p, cb)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn waveInUnprepareHeader(h: u32, p: usize, cb: u32) -> u32 {
    unprepare(with(h, |_| ()).is_some(), p, cb)
}

pub fn add(h: u32, p: usize, token: usize, data: usize) -> u32 {
    with(h, |o| {
        let f = rd(p, HDR_FLAGS);
        if f & WHDR_PREPARED == 0 {
            return err::UNPREPARED;
        }
        if f & WHDR_INQUEUE != 0 {
            return err::STILLPLAYING;
        }
        let len = rd(p, HDR_LEN);
        if data == 0 || len < o.fmt.dev.block_align as u32 {
            return err::INVALPARAM;
        }
        wr(p, HDR_FLAGS, f & !WHDR_DONE | WHDR_INQUEUE);
        wr(p, HDR_RECORDED, 0);
        o.bufs.push_back(Buffer { hdr: p, token, data, len, got: 0 });
        o.wake.post();
        0
    })
    .unwrap_or(err::INVALHANDLE)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn waveInAddBuffer(h: u32, p: usize, cb: u32) -> u32 {
    if p == 0 || cb < HDR_SIZE {
        return err::INVALPARAM;
    }
    add(h, p, p, rdp(p, HDR_DATA))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn waveInStart(h: u32) -> u32 {
    with(h, |o| {
        if !o.started {
            o.started = true;
            unsafe {
                Rs2AudioStop(o.stream);
                Rs2AudioPause(o.stream, 0);
            }
        }
        o.wake.post();
    })
    .map_or(err::INVALHANDLE, |_| 0)
}

/// Stop: the buffer being filled goes back as it is, or (`all`, a reset)
/// every one.
fn stop(h: u32, all: bool) -> u32 {
    let r = with(h, |o| {
        o.started = false;
        unsafe {
            Rs2AudioPause(o.stream, 1);
            Rs2AudioStop(o.stream);
        }
        if all {
            o.total = 0;
        }
        let n = if all { o.bufs.len() } else { o.bufs.front().is_some_and(|b| b.got != 0) as usize };
        (o.bufs.drain(..n).collect::<Vec<_>>(), o.cb)
    });
    let Some((v, cb)) = r else { return err::INVALHANDLE };
    for b in v {
        finish(&b);
        cb.tell(h, WIM_DATA, b.token, 0);
    }
    0
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn waveInStop(h: u32) -> u32 {
    stop(h, false)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn waveInReset(h: u32) -> u32 {
    stop(h, true)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn waveInGetPosition(h: u32, t: usize, cb: u32) -> u32 {
    if t == 0 || cb < 8 {
        return err::INVALPARAM;
    }
    with(h, |o| format::put_time(t, &o.fmt.app, o.total)).map_or(err::INVALHANDLE, |_| 0)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn waveInGetID(h: u32, p: *mut u32) -> u32 {
    if p.is_null() {
        return err::INVALPARAM;
    }
    with(h, |_| unsafe { p.write_unaligned(0) }).map_or(err::INVALHANDLE, |_| 0)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn waveInMessage(_h: u32, _m: u32, _a: usize, _b: usize) -> u32 {
    err::NOTSUPPORTED
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn waveInGetErrorTextA(e: u32, p: usize, cc: u32) -> u32 {
    put_error_text(e, p, cc, false)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn waveInGetErrorTextW(e: u32, p: usize, cc: u32) -> u32 {
    put_error_text(e, p, cc, true)
}
