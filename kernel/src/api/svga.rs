//! RS2API 713-715: 3D on VMware's SVGA II adapter (the DX path) for user
//! programs, shaped after Linux's vmwgfx DRM interface so that Mesa's svga
//! winsys can sit on it with little change (docs/GPU.md, "VMware SVGA3D").
//! The device side is the module `SVGA.KMD` (modules/svga) behind DDK
//! 1.7's SVGA3D class (ddk/svga3d.rs). A handle belongs to the module
//! instance it was opened under: once that is unloaded it is
//! ERROR_INVALID_HANDLE, and closing it frees only the program's memory.
//!
//! | Ord | Call |
//! |---|---|
//! | 713 | Rs2SvgaOpen(PULONG phsvga): a handle, like opening the DRM device |
//! | 714 | Rs2SvgaClose(ULONG hsvga): everything the handle has goes |
//! | 715 | Rs2SvgaIoctl(ULONG hsvga, ULONG request, PVOID arg) |
//!
//! Rs2SvgaIoctl's requests are DRM_VMW_*'s numbers with Linux's structures
//! (`vmwgfx_drm.h`; 64-bit pointers in u64 fields, anywhere in the
//! caller's memory), and one of rs2's own:
//!
//! | Request | Structure | Does |
//! |---|---|---|
//! | 0 GET_PARAM | drm_vmw_getparam_arg | 3D, HW_CAPS, HW_CAPS2, FIFO_HW_VERSION, MAX_MOB_MEMORY, MAX_MOB_SIZE, DX, SM4_1, SM5, GL43, 3D_CAPS_SIZE, DEVICE_ID, ... |
//! | 1 ALLOC_DMABUF | drm_vmw_alloc_dmabuf_arg | a buffer: guest pages and the MOB over them; `handle` is the MOB's id |
//! | 2 UNREF_DMABUF | drm_vmw_unref_dmabuf_arg | frees it (surfaces bound to it are unbound first) |
//! | 8 UNREF_CONTEXT | drm_vmw_context_arg | destroys a DX context |
//! | 10 UNREF_SURFACE | drm_vmw_surface_arg | destroys a surface (its buffer stays) |
//! | 12 EXECBUF | drm_vmw_execbuf_arg (version 2) | the commands as one command buffer, for the DX context if `context_handle` names one; fenced |
//! | 13 GET_3D_CAP | drm_vmw_get_3d_cap_arg | the device capabilities, one u32 each (guest-backed form) |
//! | 14 FENCE_WAIT | drm_vmw_fence_wait_arg | until the fence is done (ERROR_BUSY after `timeout_us`) |
//! | 15 FENCE_SIGNALED | drm_vmw_fence_signaled_arg | whether it is, and the last fence done |
//! | 16 FENCE_UNREF | drm_vmw_fence_arg | nothing to free: fences are command buffer numbers |
//! | 23 GB_SURFACE_CREATE | drm_vmw_gb_surface_create_arg | as 27 without the extended fields |
//! | 25 SYNCCPU | drm_vmw_synccpu_arg | grab: until the handle's work is done (DONTBLOCK: ERROR_BUSY if not yet) |
//! | 26 CREATE_EXTENDED_CONTEXT | drm_vmw_extended_context_arg | a DX context (legacy contexts: ERROR_NOT_SUPPORTED) |
//! | 27 GB_SURFACE_CREATE_EXT | drm_vmw_gb_surface_create_ext_arg | a guest-backed surface bound to `buffer_handle`, which the caller must give (size it with Mesa's vmw_surf_get_serialized_size_extended) |
//! | 0x80 MAP | { u64 address out, ULONG handle, pad } | maps the buffer into the caller (Linux mmaps `map_handle`) |
//! | 0x81 SCREEN_SURFACE | { ULONG format, stride, height, sid out } | a surface of `format` (32 bits a pixel) over PM's back buffer, `stride` bytes a row, `height` rows: a program copies a frame into its window's part of it and reads that part back (READBACK_GB_IMAGE_PARTIAL) holding PMWIN's lock (Rs2WinDirectBegin/End). One a handle, made again when the arguments change; ERROR_NOT_SUPPORTED when PM draws straight on the screen |
//!
//! The commands must be SVGA3D commands (ids 1040 and up) that fit the
//! buffer; their ids are the device's and are not checked yet against
//! the caller's objects. Fences: `handle` and `seqno` are the command
//! buffer's number. Errors are OS/2's: ERROR_INVALID_HANDLE,
//! ERROR_INVALID_PARAMETER, ERROR_NOT_ENOUGH_MEMORY, ERROR_NOT_SUPPORTED,
//! ERROR_BUSY (170).

use alloc::collections::BTreeMap;
use alloc::sync::Arc;
use alloc::vec::Vec;

use super::{err, Ctx};
use crate::ddk::svga3d::{self, DxContext, Mob, SurfaceDesc, INVALID_ID};
use crate::sync::SpinLock;
use crate::vm::{self, pag, PageState, SegKind, SharedMem};

const BUSY: u32 = 170;
const PAGE: u64 = 4096;
/// The largest buffer: what two levels of page tables describe.
const MAX_BO: u64 = 512 * 512 * PAGE;
/// How long freeing waits for the device.
const WAIT_MS: u64 = 10_000;

const GET_PARAM: u32 = 0;
const ALLOC_DMABUF: u32 = 1;
const UNREF_DMABUF: u32 = 2;
const CREATE_CONTEXT: u32 = 7;
const UNREF_CONTEXT: u32 = 8;
const UNREF_SURFACE: u32 = 10;
const EXECBUF: u32 = 12;
const GET_3D_CAP: u32 = 13;
const FENCE_WAIT: u32 = 14;
const FENCE_SIGNALED: u32 = 15;
const FENCE_UNREF: u32 = 16;
const GB_SURFACE_CREATE: u32 = 23;
const SYNCCPU: u32 = 25;
const CREATE_EXTENDED_CONTEXT: u32 = 26;
const GB_SURFACE_CREATE_EXT: u32 = 27;
const MAP: u32 = 0x80;
const SCREEN_SURFACE: u32 = 0x81;

const PARAM_3D: u32 = 2;
const PARAM_HW_CAPS: u32 = 3;
const PARAM_FIFO_CAPS: u32 = 4;
const PARAM_MAX_FB_SIZE: u32 = 5;
const PARAM_FIFO_HW_VERSION: u32 = 6;
const PARAM_MAX_SURF_MEMORY: u32 = 7;
const PARAM_3D_CAPS_SIZE: u32 = 8;
const PARAM_MAX_MOB_MEMORY: u32 = 9;
const PARAM_MAX_MOB_SIZE: u32 = 10;
const PARAM_SCREEN_TARGET: u32 = 11;
const PARAM_DX: u32 = 12;
const PARAM_HW_CAPS2: u32 = 13;
const PARAM_SM4_1: u32 = 14;
const PARAM_SM5: u32 = 15;
const PARAM_GL43: u32 = 16;
const PARAM_DEVICE_ID: u32 = 17;

/// SVGA3D_HWVERSION_WS8_B1, which vmwgfx reports for guest-backed devices.
const HWVERSION_WS8_B1: u64 = 0x2_0001;
/// drm_vmw_fence_rep's mask: the flags the fence cannot signal (Mesa's
/// vmw_fence_finish treats those as signalled already, so EXEC must not be
/// in it, or nothing waits).
const FENCE_MASK: u32 = 0;
const SYNCCPU_GRAB: u32 = 0;
const SYNCCPU_DONTBLOCK: u32 = 4;

struct Bo {
    mob: Mob,
    mem: Arc<SharedMem>,
    size: u32,
    mapped: bool,
}

/// A surface over PM's back buffer (SCREEN_SURFACE).
struct Screen {
    mob: Mob,
    sid: u32,
    key: (u32, u32, u32),
}

struct Client {
    pid: u32,
    /// The SVGA3D registration it was opened under.
    epoch: u32,
    screen: Option<Screen>,
    bos: BTreeMap<u32, Bo>,
    /// Surfaces and the buffer each is bound to.
    surfaces: BTreeMap<u32, u32>,
    contexts: BTreeMap<u32, DxContext>,
    /// The last fence of its command buffers.
    last_seqno: u32,
}

struct State {
    clients: BTreeMap<u32, Client>,
    next_handle: u32,
}

/// The first handle (`api::gpu3d` tells the interfaces' handles apart);
/// Intel's start at `gpu_i915::HANDLE_BASE`.
pub const HANDLE_BASE: u32 = 0x2000_0000;

static STATE: SpinLock<State> = SpinLock::new(State { clients: BTreeMap::new(), next_handle: HANDLE_BASE });

pub fn is_handle(h: u32) -> bool {
    (HANDLE_BASE..super::gpu_i915::HANDLE_BASE).contains(&h)
}

/// Whether `h` is a handle of process `pid`.
pub fn owns(h: u32, pid: u32) -> bool {
    STATE.lock().clients.get(&h).is_some_and(|cl| cl.pid == pid)
}

type R = Result<(), u32>;

/// Rs2SvgaOpen(PULONG phsvga).
pub fn open(c: &mut Ctx) -> u32 {
    if svga3d::info().is_none() {
        return err::NOT_SUPPORTED;
    }
    let h = {
        let mut s = STATE.lock();
        let h = s.next_handle;
        s.next_handle += 1;
        s.clients.insert(h, Client { pid: c.process.pid, epoch: svga3d::generation(), screen: None, bos: BTreeMap::new(), surfaces: BTreeMap::new(), contexts: BTreeMap::new(), last_seqno: 0 });
        h
    };
    if !c.uwrite_u32(c.uptr(0), h) {
        let cl = STATE.lock().clients.remove(&h);
        release(cl, None);
        return err::INVALID_PARAMETER;
    }
    0
}

/// Rs2SvgaClose(ULONG hsvga).
pub fn close(c: &mut Ctx) -> u32 {
    let h = c.arg(0);
    let cl = {
        let mut s = STATE.lock();
        match s.clients.get(&h) {
            Some(cl) if cl.pid == c.process.pid => s.clients.remove(&h),
            _ => return err::INVALID_HANDLE,
        }
    };
    release(cl, Some(c));
    0
}

/// Everything a client had: contexts, surfaces, buffers (unmapped from
/// the caller if it is the owner and still running).
fn release(cl: Option<Client>, c: Option<&mut Ctx>) {
    let Some(cl) = cl else { return };
    let g = cl.epoch;
    if g == svga3d::generation() {
        svga3d::wait(cl.last_seqno, WAIT_MS);
    }
    for (_, ctx) in cl.contexts {
        ctx.destroy();
    }
    if let Some(sc) = cl.screen {
        svga3d::surface_destroy(g, sc.sid);
        sc.mob.destroy();
    }
    for &sid in cl.surfaces.keys() {
        svga3d::surface_destroy(g, sid);
    }
    if let Some(c) = c {
        let mut sp = c.space();
        for bo in cl.bos.values().filter(|b| b.mapped) {
            let _ = sp.free(bo.mem.base);
        }
    }
    for (_, bo) in cl.bos {
        bo.mob.destroy();
    }
}

/// A process ended: its handles go.
pub fn process_ended(pid: u32) {
    loop {
        let cl = {
            let mut s = STATE.lock();
            let Some(&h) = s.clients.iter().find(|(_, c)| c.pid == pid).map(|(h, _)| h) else { return };
            s.clients.remove(&h)
        };
        release(cl, None);
    }
}

fn read_u32s<const N: usize>(c: &Ctx, at: u64) -> Option<[u32; N]> {
    let mut b = [0u8; 128];
    let b = &mut b[..N * 4];
    if !c.uread(at, b) {
        return None;
    }
    let mut v = [0u32; N];
    for (i, w) in v.iter_mut().enumerate() {
        *w = u32::from_le_bytes(b[i * 4..i * 4 + 4].try_into().unwrap());
    }
    Some(v)
}

fn write_u32s(c: &Ctx, at: u64, w: &[u32]) -> R {
    let b: Vec<u8> = w.iter().flat_map(|v| v.to_le_bytes()).collect();
    if c.uwrite(at, &b) { Ok(()) } else { Err(err::INVALID_PARAMETER) }
}

fn u64_at(w: &[u32], i: usize) -> u64 {
    w[i] as u64 | (w[i + 1] as u64) << 32
}

/// Rs2SvgaIoctl(ULONG hsvga, ULONG request, PVOID arg).
pub fn ioctl(c: &mut Ctx) -> u32 {
    let (h, req, arg) = (c.arg(0), c.arg(1), c.uptr(2));
    let g = match STATE.lock().clients.get(&h) {
        Some(cl) if cl.pid == c.process.pid => cl.epoch,
        _ => return err::INVALID_HANDLE,
    };
    if g != svga3d::generation() {
        return err::INVALID_HANDLE;
    }
    let r = match req {
        GET_PARAM => get_param(c, arg),
        GET_3D_CAP => get_3d_cap(c, arg),
        ALLOC_DMABUF => alloc_dmabuf(c, h, g, arg),
        UNREF_DMABUF => unref_dmabuf(c, h, g, arg),
        MAP => map(c, h, g, arg),
        SCREEN_SURFACE => screen_surface(c, h, g, arg),
        CREATE_CONTEXT => Err(err::NOT_SUPPORTED),
        CREATE_EXTENDED_CONTEXT => create_context(c, h, g, arg),
        UNREF_CONTEXT => unref_context(c, h, g, arg),
        GB_SURFACE_CREATE => surface_create(c, h, g, arg, false),
        GB_SURFACE_CREATE_EXT => surface_create(c, h, g, arg, true),
        UNREF_SURFACE => unref_surface(c, h, g, arg),
        EXECBUF => execbuf(c, h, g, arg),
        FENCE_WAIT => fence_wait(c, arg),
        FENCE_SIGNALED => fence_signaled(c, arg),
        FENCE_UNREF => Ok(()),
        SYNCCPU => synccpu(c, h, g, arg),
        _ => Err(err::NOT_SUPPORTED),
    };
    r.err().unwrap_or(0)
}

fn get_param(c: &mut Ctx, arg: u64) -> R {
    let w = read_u32s::<4>(c, arg).ok_or(err::INVALID_PARAMETER)?;
    let info = svga3d::info().ok_or(err::NOT_SUPPORTED)?;
    let v: u64 = match w[2] {
        PARAM_3D => 1,
        PARAM_HW_CAPS => info.caps as u64,
        PARAM_HW_CAPS2 => info.cap2 as u64,
        PARAM_FIFO_CAPS => 0,
        PARAM_MAX_FB_SIZE => 0,
        PARAM_FIFO_HW_VERSION => HWVERSION_WS8_B1,
        PARAM_MAX_SURF_MEMORY => info.gb_memory,
        PARAM_3D_CAPS_SIZE => svga3d::DEVCAP_MAX as u64 * 4,
        PARAM_MAX_MOB_MEMORY => info.gb_memory,
        PARAM_MAX_MOB_SIZE => (info.mob_max as u64).min(MAX_BO),
        PARAM_SCREEN_TARGET => 0,
        PARAM_DX => info.dx as u64,
        PARAM_SM4_1 => info.sm41 as u64,
        PARAM_SM5 => info.sm5 as u64,
        PARAM_GL43 => info.gl43 as u64,
        PARAM_DEVICE_ID => 0x0405,
        _ => return Err(err::INVALID_PARAMETER),
    };
    if c.uwrite(arg, &v.to_le_bytes()) { Ok(()) } else { Err(err::INVALID_PARAMETER) }
}

fn get_3d_cap(c: &mut Ctx, arg: u64) -> R {
    let w = read_u32s::<4>(c, arg).ok_or(err::INVALID_PARAMETER)?;
    let info = svga3d::info().ok_or(err::NOT_SUPPORTED)?;
    let n = (w[2] as usize / 4).min(info.devcaps.len());
    write_u32s(c, u64_at(&w, 0), &info.devcaps[..n])
}

/// Guest pages for a buffer, as a shared-memory object the caller can map.
fn new_pages(size: u64) -> Result<Arc<SharedMem>, u32> {
    let mut frames = Vec::new();
    for _ in 0..size / PAGE {
        match crate::mm::phys::alloc_user() {
            Some(f) => frames.push(f),
            None => {
                frames.into_iter().for_each(crate::mm::phys::free);
                return Err(err::NOT_ENOUGH_MEMORY);
            }
        }
    }
    let Some(base) = vm::reserve_shared(size as u32, None) else {
        frames.into_iter().for_each(crate::mm::phys::free);
        return Err(err::NOT_ENOUGH_MEMORY);
    };
    let n = frames.len();
    Ok(Arc::new(SharedMem {
        base,
        size: size as u32,
        name: None,
        flags: pag::READ | pag::WRITE,
        frames: SpinLock::new(frames),
        pages: SpinLock::new(alloc::vec![PageState::Committed; n]),
        device: false,
        arena: true,
    }))
}

fn alloc_dmabuf(c: &mut Ctx, h: u32, g: u32, arg: u64) -> R {
    let w = read_u32s::<2>(c, arg).ok_or(err::INVALID_PARAMETER)?;
    let size = (w[0] as u64).max(1);
    let pages = size.next_multiple_of(PAGE);
    if pages > MAX_BO || pages / PAGE * 2 > crate::mm::phys::free_count() {
        return Err(err::NOT_ENOUGH_MEMORY);
    }
    let mem = new_pages(pages)?;
    let frames = mem.frames.lock().clone();
    let mob = Mob::define(g, &frames, size as u32).ok_or(err::NOT_ENOUGH_MEMORY)?;
    let id = mob.id;
    {
        let mut s = STATE.lock();
        let Some(cl) = s.clients.get_mut(&h) else {
            drop(s);
            mob.destroy();
            return Err(err::INVALID_HANDLE);
        };
        cl.bos.insert(id, Bo { mob, mem, size: size as u32, mapped: false });
    }
    // drm_vmw_bo_rep: map_handle, handle, cur_gmr_id, cur_gmr_offset, pad.
    write_u32s(c, arg, &[id, 0, id, id, 0, 0])
}

fn unref_dmabuf(c: &mut Ctx, h: u32, g: u32, arg: u64) -> R {
    let w = read_u32s::<1>(c, arg).ok_or(err::INVALID_PARAMETER)?;
    let (bo, bound, last) = {
        let mut s = STATE.lock();
        let cl = s.clients.get_mut(&h).ok_or(err::INVALID_HANDLE)?;
        let bo = cl.bos.remove(&w[0]).ok_or(err::INVALID_HANDLE)?;
        let bound: Vec<u32> = cl.surfaces.iter().filter(|(_, m)| **m == w[0]).map(|(s, _)| *s).collect();
        for s in &bound {
            cl.surfaces.insert(*s, INVALID_ID);
        }
        (bo, bound, cl.last_seqno)
    };
    svga3d::wait(last, WAIT_MS);
    for sid in bound {
        svga3d::surface_unbind(g, sid);
    }
    if bo.mapped {
        let _ = c.space().free(bo.mem.base);
    }
    bo.mob.destroy();
    Ok(())
}

fn map(c: &mut Ctx, h: u32, _g: u32, arg: u64) -> R {
    let w = read_u32s::<4>(c, arg).ok_or(err::INVALID_PARAMETER)?;
    let (mem, was) = {
        let mut s = STATE.lock();
        let cl = s.clients.get_mut(&h).ok_or(err::INVALID_HANDLE)?;
        let bo = cl.bos.get_mut(&w[2]).ok_or(err::INVALID_HANDLE)?;
        let was = bo.mapped;
        bo.mapped = true;
        (bo.mem.clone(), was)
    };
    if !was {
        c.space().map_shared(mem.clone(), pag::READ | pag::WRITE, SegKind::None);
    }
    let base = mem.base as u64;
    if c.uwrite(arg, &base.to_le_bytes()) { Ok(()) } else { Err(err::INVALID_PARAMETER) }
}

fn create_context(c: &mut Ctx, h: u32, g: u32, arg: u64) -> R {
    let w = read_u32s::<2>(c, arg).ok_or(err::INVALID_PARAMETER)?;
    // drm_vmw_context_dx.
    if w[0] != 1 {
        return Err(err::NOT_SUPPORTED);
    }
    let ctx = DxContext::create(g).ok_or(err::NOT_ENOUGH_MEMORY)?;
    let id = ctx.id;
    {
        let mut s = STATE.lock();
        let Some(cl) = s.clients.get_mut(&h) else {
            drop(s);
            ctx.destroy();
            return Err(err::INVALID_HANDLE);
        };
        cl.contexts.insert(id, ctx);
    }
    write_u32s(c, arg, &[id, 0])
}

fn unref_context(c: &mut Ctx, h: u32, _g: u32, arg: u64) -> R {
    let w = read_u32s::<1>(c, arg).ok_or(err::INVALID_PARAMETER)?;
    let (ctx, last) = {
        let mut s = STATE.lock();
        let cl = s.clients.get_mut(&h).ok_or(err::INVALID_HANDLE)?;
        (cl.contexts.remove(&w[0]).ok_or(err::INVALID_HANDLE)?, cl.last_seqno)
    };
    svga3d::wait(last, WAIT_MS);
    ctx.destroy();
    Ok(())
}

/// GB_SURFACE_CREATE(_EXT): drm_vmw_gb_surface_create_req (12 words),
/// then for _EXT the version, the upper flags, the multisample pattern,
/// the quality level, the buffer stride and a word that must be 0.
fn surface_create(c: &mut Ctx, h: u32, g: u32, arg: u64, ext: bool) -> R {
    let w = read_u32s::<18>(c, arg).ok_or(err::INVALID_PARAMETER)?;
    let w = if ext { w } else { core::array::from_fn(|i| if i < 12 { w[i] } else { 0 }) };
    let buffer = w[6];
    let bo_size = {
        let s = STATE.lock();
        let cl = s.clients.get(&h).ok_or(err::INVALID_HANDLE)?;
        cl.bos.get(&buffer).ok_or(err::INVALID_PARAMETER)?.size
    };
    let desc = SurfaceDesc {
        flags: w[0] as u64 | (w[13] as u64) << 32,
        format: w[1],
        mip_levels: w[2],
        multisample_count: w[4],
        multisample_pattern: w[14],
        quality_level: w[15],
        autogen_filter: w[5],
        size: [w[8], w[9], w[10]],
        array_size: w[7],
        buffer_byte_stride: w[16],
        _reserved: 0,
    };
    let sid = svga3d::surface_create(g, &desc, buffer)?;
    {
        let mut s = STATE.lock();
        let Some(cl) = s.clients.get_mut(&h) else {
            drop(s);
            svga3d::surface_destroy(g, sid);
            return Err(err::INVALID_HANDLE);
        };
        cl.surfaces.insert(sid, buffer);
    }
    // drm_vmw_gb_surface_create_rep: handle, backup_size, buffer_handle,
    // buffer_size, buffer_map_handle.
    write_u32s(c, arg, &[sid, bo_size, buffer, bo_size, buffer, 0])
}

fn unref_surface(c: &mut Ctx, h: u32, g: u32, arg: u64) -> R {
    let w = read_u32s::<1>(c, arg).ok_or(err::INVALID_PARAMETER)?;
    let last = {
        let mut s = STATE.lock();
        let cl = s.clients.get_mut(&h).ok_or(err::INVALID_HANDLE)?;
        cl.surfaces.remove(&w[0]).ok_or(err::INVALID_HANDLE)?;
        cl.last_seqno
    };
    svga3d::wait(last, WAIT_MS);
    svga3d::surface_destroy(g, w[0]);
    Ok(())
}

/// Whether `cmds` is a run of whole SVGA3D commands.
fn commands_ok(cmds: &[u8]) -> bool {
    let word = |at: usize| u32::from_le_bytes(cmds[at..at + 4].try_into().unwrap());
    let mut at = 0;
    while at < cmds.len() {
        if at + 8 > cmds.len() {
            return false;
        }
        let (id, size) = (word(at), word(at + 4) as usize);
        if !(svga3d::CMD_BASE..svga3d::CMD_MAX).contains(&id) || size > cmds.len() - at - 8 {
            return false;
        }
        at += 8 + size;
    }
    true
}

fn execbuf(c: &mut Ctx, h: u32, g: u32, arg: u64) -> R {
    let w = read_u32s::<10>(c, arg).ok_or(err::INVALID_PARAMETER)?;
    let (commands, size, fence_rep, version, context) = (u64_at(&w, 0), w[2] as usize, u64_at(&w, 4), w[6], w[8]);
    if version < 2 {
        return Err(err::INVALID_PARAMETER);
    }
    let info = svga3d::info().ok_or(err::NOT_SUPPORTED)?;
    if size > info.cb_max || size % 4 != 0 {
        return Err(err::INVALID_PARAMETER);
    }
    let mut cmds = alloc::vec![0u8; size];
    if !c.uread(commands, &mut cmds) || !commands_ok(&cmds) {
        return Err(err::INVALID_PARAMETER);
    }
    let dx = if context == INVALID_ID {
        None
    } else {
        let s = STATE.lock();
        let cl = s.clients.get(&h).ok_or(err::INVALID_HANDLE)?;
        cl.contexts.get(&context).ok_or(err::INVALID_PARAMETER)?;
        Some(context)
    };
    let seqno = if cmds.is_empty() { svga3d::last_seqno() } else { svga3d::submit(g, &cmds, dx)? };
    if let Some(cl) = STATE.lock().clients.get_mut(&h) {
        cl.last_seqno = seqno;
    }
    if fence_rep != 0 {
        // drm_vmw_fence_rep: handle, mask, seqno, passed_seqno, fd, error.
        write_u32s(c, fence_rep, &[seqno, FENCE_MASK, seqno, svga3d::done_seqno(), u32::MAX, 0])?;
    }
    Ok(())
}

fn fence_wait(c: &mut Ctx, arg: u64) -> R {
    let w = read_u32s::<10>(c, arg).ok_or(err::INVALID_PARAMETER)?;
    let ms = (u64_at(&w, 4) / 1000).max(1);
    if svga3d::wait(w[0], ms) { Ok(()) } else { Err(BUSY) }
}

fn fence_signaled(c: &mut Ctx, arg: u64) -> R {
    let w = read_u32s::<6>(c, arg).ok_or(err::INVALID_PARAMETER)?;
    let done = svga3d::done(w[0]);
    write_u32s(c, arg + 8, &[done as u32, svga3d::done_seqno(), if done { w[1] } else { 0 }])
}

fn synccpu(c: &mut Ctx, h: u32, _g: u32, arg: u64) -> R {
    let w = read_u32s::<4>(c, arg).ok_or(err::INVALID_PARAMETER)?;
    let last = {
        let s = STATE.lock();
        let cl = s.clients.get(&h).ok_or(err::INVALID_HANDLE)?;
        cl.bos.get(&w[2]).ok_or(err::INVALID_HANDLE)?;
        cl.last_seqno
    };
    if w[0] != SYNCCPU_GRAB || svga3d::done(last) {
        return Ok(());
    }
    if w[1] & SYNCCPU_DONTBLOCK != 0 {
        return Err(BUSY);
    }
    if svga3d::wait(last, WAIT_MS) { Ok(()) } else { Err(BUSY) }
}

fn screen_surface(c: &mut Ctx, h: u32, g: u32, arg: u64) -> R {
    const B8G8R8A8_UNORM: u32 = 141;
    const B8G8R8X8_UNORM: u32 = 142;
    const R8G8B8A8_UNORM: u32 = 29;
    let w = read_u32s::<4>(c, arg).ok_or(err::INVALID_PARAMETER)?;
    let key = (w[0], w[1], w[2]);
    if !matches!(key.0, B8G8R8A8_UNORM | B8G8R8X8_UNORM | R8G8B8A8_UNORM) || key.1 == 0 || key.1 % 4 != 0 || key.2 == 0 {
        return Err(err::INVALID_PARAMETER);
    }
    let (phys, size, _mem) = crate::display::back_buffer().ok_or(err::NOT_SUPPORTED)?;
    let bytes = key.1 as u64 * key.2 as u64;
    if bytes > size || phys % PAGE != 0 {
        return Err(err::INVALID_PARAMETER);
    }
    let old = {
        let mut s = STATE.lock();
        let cl = s.clients.get_mut(&h).ok_or(err::INVALID_HANDLE)?;
        if let Some(sc) = cl.screen.as_ref().filter(|sc| sc.key == key) {
            let sid = sc.sid;
            drop(s);
            return write_u32s(c, arg + 12, &[sid]);
        }
        (cl.screen.take(), cl.last_seqno)
    };
    if let (Some(sc), last) = old {
        svga3d::wait(last, WAIT_MS);
        svga3d::surface_destroy(g, sc.sid);
        sc.mob.destroy();
    }
    let frames: Vec<u64> = (0..bytes.div_ceil(PAGE)).map(|i| phys + i * PAGE).collect();
    let mob = Mob::define(g, &frames, bytes as u32).ok_or(err::NOT_ENOUGH_MEMORY)?;
    const SURFACE_HINT_RENDERTARGET: u64 = 1 << 6;
    const SURFACE_BIND_RENDER_TARGET: u64 = 1 << 24;
    let desc = SurfaceDesc {
        flags: SURFACE_HINT_RENDERTARGET | SURFACE_BIND_RENDER_TARGET,
        format: key.0,
        mip_levels: 1,
        multisample_count: 0,
        multisample_pattern: 0,
        quality_level: 0,
        autogen_filter: 0,
        size: [key.1 / 4, key.2, 1],
        array_size: 1,
        buffer_byte_stride: 0,
        _reserved: 0,
    };
    let sid = match svga3d::surface_create(g, &desc, mob.id) {
        Ok(sid) => sid,
        Err(e) => {
            mob.destroy();
            return Err(e);
        }
    };
    {
        let mut s = STATE.lock();
        let Some(cl) = s.clients.get_mut(&h) else {
            drop(s);
            svga3d::surface_destroy(g, sid);
            mob.destroy();
            return Err(err::INVALID_HANDLE);
        };
        cl.screen = Some(Screen { mob, sid, key });
    }
    write_u32s(c, arg + 12, &[sid])
}
