//! Named pipe APIs (DosCreateNPipe and friends); the pipes themselves are
//! in crate::npipe.

use alloc::sync::Arc;
use alloc::vec::Vec;

use super::file::{add, get};
use super::{err, Ctx};
use crate::fs::Handle;
use crate::npipe::{self, End};

fn end(c: &Ctx, h: u32) -> Result<Arc<End>, u32> {
    match get(c, h) {
        Some(Handle::NPipe(e)) => Ok(e),
        Some(_) => Err(npipe::ERROR_BAD_PIPE),
        None => Err(err::INVALID_HANDLE),
    }
}

fn name_arg(c: &Ctx, p: u32) -> Result<alloc::string::String, u32> {
    let s = c.read_str(p, 260).ok_or(err::INVALID_ADDRESS)?;
    npipe::pipe_name(&s).ok_or(err::PATH_NOT_FOUND)
}

fn status(r: Result<u32, u32>) -> u32 {
    r.unwrap_or_else(|e| e)
}

/// Store a count, handle or state through an output pointer: a USHORT for
/// the 16-bit calls (OS/2 1.x's DosMakeNmPipe and the rest, DOSCALLS
/// 399-412, which NAMPIPES.DLL forwards to), a ULONG for the 32-bit ones.
fn put(c: &Ctx, at: u32, v: u32) -> bool {
    if c.is16 { c.write_u16(at, v as u16) } else { c.write_u32(at, v) }
}

/// DosCreateNPipe(pszName, phpipe, openmode, pipemode, cbOut, cbIn, msec);
/// 16-bit DosMakeNmPipe has the same arguments.
pub fn dos_create_npipe(c: &mut Ctx) -> u32 {
    status((|| {
        let name = name_arg(c, c.ptr(0))?;
        let open_mode = c.arg(2);
        let e = npipe::create(name, open_mode, c.arg(3), c.arg(4), c.arg(5), c.arg(6))?;
        let h = add(c, Handle::NPipe(e))?;
        if open_mode & npipe::NP_NOINHERIT != 0 {
            c.process.noinherit.lock().insert(h);
        }
        put(c, c.ptr(1), h);
        Ok(0)
    })())
}

pub fn dos_connect_npipe(c: &mut Ctx) -> u32 {
    status(end(c, c.arg(0)).map(|e| e.connect()))
}

pub fn dos_disconnect_npipe(c: &mut Ctx) -> u32 {
    status(end(c, c.arg(0)).map(|e| e.disconnect()))
}

/// DosPeekNPipe(hpipe, pBuf, cbBuf, pcbActual, pAvail, pState)
pub fn dos_peek_npipe(c: &mut Ctx) -> u32 {
    status((|| {
        let e = end(c, c.arg(0))?;
        let (data, in_pipe, in_msg, state) = e.peek(c.arg(2) as usize);
        if !data.is_empty() && !c.write(c.ptr(1), &data) {
            return Err(err::INVALID_ADDRESS);
        }
        put(c, c.ptr(3), data.len() as u32);
        // AVAILDATA: cbpipe, cbmessage (USHORTs).
        let avail = c.ptr(4);
        c.write_u16(avail, in_pipe.min(0xffff) as u16);
        c.write_u16(avail.wrapping_add(2), in_msg.min(0xffff) as u16);
        put(c, c.ptr(5), state);
        Ok(0)
    })())
}

/// Rs2W32PeekPipe(hf, pBuf, cb, pcbRead, pcbAvail), RS2API 439:
/// PeekNamedPipe for both kinds of pipe (DosPeekNPipe, as OS/2's, refuses
/// anonymous ones).
pub fn peek_pipe(c: &mut Ctx) -> u32 {
    status((|| {
        let n = c.arg(2) as usize;
        let (data, avail) = match get(c, c.arg(0)) {
            Some(Handle::Pipe(p)) => p.peek(n)?,
            Some(Handle::NPipe(e)) => {
                let (data, in_pipe, _, state) = e.peek(n);
                // NP_STATE_CLOSING, all read
                if in_pipe == 0 && state == 4 {
                    return Err(err::BROKEN_PIPE);
                }
                (data, in_pipe as usize)
            }
            Some(_) => return Err(npipe::ERROR_BAD_PIPE),
            None => return Err(err::INVALID_HANDLE),
        };
        if !data.is_empty() && !c.write(c.ptr(1), &data) {
            return Err(err::INVALID_ADDRESS);
        }
        put(c, c.ptr(3), data.len() as u32);
        put(c, c.ptr(4), avail as u32);
        Ok(0)
    })())
}

/// Rs2W32PipeRoom(hf, pcb), RS2API 741: how many bytes a write to a pipe
/// would take now without waiting (NTDLL's FilePipeLocalInformation).
pub fn pipe_room(c: &mut Ctx) -> u32 {
    status((|| {
        let n = match get(c, c.arg(0)) {
            Some(Handle::Pipe(p)) => p.room(),
            Some(Handle::NPipe(e)) => e.room(),
            Some(_) => return Err(npipe::ERROR_BAD_PIPE),
            None => return Err(err::INVALID_HANDLE),
        };
        put(c, c.ptr(1), n as u32);
        Ok(0)
    })())
}

/// Rs2FileHandles(hf, pcHandles), RS2API 742: how many handles all processes
/// have for the file or pipe end `hf` is for, as NtQueryObject says
/// (Cygwin compares a pipe's two ends to see its readers gone). A process's
/// standard handles 0 to 2 are not counted beside another of its own: for
/// a Windows program they are that other one.
pub fn file_handles(c: &mut Ctx) -> u32 {
    use crate::fs::Handle::*;
    let Some(h) = get(c, c.arg(0)) else { return err::INVALID_HANDLE };
    let same = |x: &Handle| match (x, &h) {
        (File(a), File(b)) => alloc::sync::Arc::ptr_eq(a, b),
        (Pipe(a), Pipe(b)) => alloc::sync::Arc::ptr_eq(a, b),
        (NPipe(a), NPipe(b)) => alloc::sync::Arc::ptr_eq(a, b),
        _ => false,
    };
    let mut n = 0;
    for p in crate::task::process::all() {
        let t = p.handles.lock();
        let of = |v: &[Option<Handle>]| v.iter().flatten().filter(|x| same(x)).count();
        let (std, others) = t.split_at(t.len().min(3));
        n += of(others).max(of(std).min(1));
    }
    put(c, c.ptr(1), n.max(1) as u32);
    0
}

pub fn dos_query_nph_state(c: &mut Ctx) -> u32 {
    status(end(c, c.arg(0)).map(|e| {
        put(c, c.ptr(1), e.state_bits());
        0
    }))
}

pub fn dos_set_nph_state(c: &mut Ctx) -> u32 {
    status(end(c, c.arg(0)).and_then(|e| e.set_state(c.arg(1)).map(|_| 0)))
}

/// DosQueryNPipeInfo(hpipe, level, pBuf, cbBuf): level 1 is PIPEINFO.
pub fn dos_query_npipe_info(c: &mut Ctx) -> u32 {
    status((|| {
        let e = end(c, c.arg(0))?;
        if c.arg(1) != 1 {
            return Err(err::INVALID_LEVEL);
        }
        let i = &e.inst;
        let mut v = Vec::new();
        v.extend_from_slice(&(i.out_size.min(0xffff) as u16).to_le_bytes());
        v.extend_from_slice(&(i.in_size.min(0xffff) as u16).to_le_bytes());
        v.push(i.max_instances() as u8);
        v.push(i.current_instances().min(0xff) as u8);
        v.push(i.name.len() as u8);
        v.extend_from_slice(i.name.as_bytes());
        v.push(0);
        let cb = c.arg(3) as usize;
        let n = v.len().min(cb);
        if !c.write(c.ptr(2), &v[..n]) {
            return Err(err::INVALID_ADDRESS);
        }
        Ok(if n < v.len() { err::BUFFER_OVERFLOW } else { 0 })
    })())
}

/// DosSetNPipeSem(hpipe, hsem, key): an event semaphore; 16-bit
/// DosSetNmPipeSem takes a system semaphore (DosCreateSem), which the pipe
/// clears.
pub fn dos_set_npipe_sem(c: &mut Ctx) -> u32 {
    status((|| {
        let e = end(c, c.arg(0))?;
        let ok = if c.is16 { super::sem::is_sys16(c.arg(1)) } else { super::sem::is_event_handle(c, c.arg(1)) };
        if !ok {
            return Err(err::INVALID_HANDLE);
        }
        e.set_sem(c.process.pid, c.arg(1), c.arg(2) as u16);
        Ok(0)
    })())
}

/// DosQueryNPipeSemState(hsem, pPipeSemState, cbBuf): PIPESEMSTATE records
/// (status, flag, key, avail) for the calling process's pipes.
pub fn dos_query_npipe_sem_state(c: &mut Ctx) -> u32 {
    let ends: Vec<Arc<End>> = c
        .process
        .handles
        .lock()
        .iter()
        .filter_map(|h| match h {
            Some(Handle::NPipe(e)) => Some(e.clone()),
            _ => None,
        })
        .collect();
    let recs = npipe::sem_records(&ends, c.arg(0));
    let mut v = Vec::new();
    for (s, f, k, a) in recs {
        v.push(s);
        v.push(f);
        v.extend_from_slice(&k.to_le_bytes());
        v.extend_from_slice(&a.to_le_bytes());
    }
    let cb = (c.arg(2) as usize) / 6 * 6;
    if cb < 6 {
        return err::BUFFER_OVERFLOW;
    }
    let n = v.len().min(cb);
    if !c.write(c.ptr(1), &v[..n]) {
        return err::INVALID_ADDRESS;
    }
    if n < v.len() { err::BUFFER_OVERFLOW } else { 0 }
}

/// Write a message and read the reply.
fn transact(c: &Ctx, e: &End, out: u32, cb_out: u32, inb: u32, cb_in: u32) -> Result<(u32, u32), u32> {
    let data = c.read_vec(out, cb_out).ok_or(err::INVALID_ADDRESS)?;
    e.write(&data)?;
    let (reply, st) = e.read(cb_in as usize)?;
    if !reply.is_empty() && !c.write(inb, &reply) {
        return Err(err::INVALID_ADDRESS);
    }
    Ok((reply.len() as u32, st))
}

/// DosTransactNPipe(hpipe, pOutBuf, cbOut, pInBuf, cbIn, pcbRead)
pub fn dos_transact_npipe(c: &mut Ctx) -> u32 {
    status((|| {
        let e = end(c, c.arg(0))?;
        if e.state_bits() & npipe::NP_READMODE_MESSAGE == 0 {
            return Err(npipe::ERROR_BAD_PIPE);
        }
        let (n, st) = transact(c, &e, c.ptr(1), c.arg(2), c.ptr(3), c.arg(4))?;
        put(c, c.ptr(5), n);
        Ok(st)
    })())
}

pub fn dos_wait_npipe(c: &mut Ctx) -> u32 {
    status(name_arg(c, c.ptr(0)).map(|n| npipe::wait(&n, c.arg(1))))
}

/// DosCallNPipe(pszName, pInBuf, cbIn, pOutBuf, cbOut, pcbActual, msec):
/// open, transact, close.
pub fn dos_call_npipe(c: &mut Ctx) -> u32 {
    status((|| {
        let name = name_arg(c, c.ptr(0))?;
        let e = match npipe::open(&name) {
            Err(npipe::ERROR_PIPE_BUSY) => match npipe::wait(&name, c.arg(6)) {
                0 => npipe::open(&name)?,
                r => return Err(r),
            },
            r => r?,
        };
        if e.state_bits() & npipe::NP_TYPE_MESSAGE == 0 {
            return Err(npipe::ERROR_BAD_PIPE);
        }
        e.set_state(npipe::NP_READMODE_MESSAGE)?;
        let (n, st) = transact(c, &e, c.ptr(1), c.arg(2), c.ptr(3), c.arg(4))?;
        put(c, c.ptr(5), n);
        Ok(st)
    })())
}

/// DosRawReadNPipe(hpipe, pBuf, cbBuf, pcbRead) and 16-bit
/// DosRawReadNmPipe: a read of the pipe's bytes, whatever its read mode.
pub fn dos_raw_read_npipe(c: &mut Ctx) -> u32 {
    status((|| {
        let e = end(c, c.arg(0))?;
        let (data, st) = e.read(c.arg(2) as usize)?;
        if !data.is_empty() && !c.write(c.ptr(1), &data) {
            return Err(err::INVALID_ADDRESS);
        }
        put(c, c.ptr(3), data.len() as u32);
        Ok(st)
    })())
}

/// DosRawWriteNPipe(hpipe, pBuf, cbBuf, pcbWritten) and 16-bit
/// DosRawWriteNmPipe.
pub fn dos_raw_write_npipe(c: &mut Ctx) -> u32 {
    status((|| {
        let e = end(c, c.arg(0))?;
        let data = c.read_vec(c.ptr(1), c.arg(2)).ok_or(err::INVALID_ADDRESS)?;
        let n = e.write(&data)?;
        put(c, c.ptr(3), n as u32);
        Ok(0)
    })())
}
