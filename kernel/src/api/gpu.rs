//! RS2API 710-712: 3D on virtio-gpu (virgl) for user programs, shaped
//! after Linux's virtio-gpu DRM interface so that Mesa's virgl winsys can
//! sit on it with little change (docs/GPU.md, "Phase 2").
//!
//! | Ord | Call |
//! |---|---|
//! | 710 | Rs2GpuOpen(PULONG phgpu): a handle, like opening the DRM device |
//! | 711 | Rs2GpuClose(ULONG hgpu): everything the handle has goes |
//! | 712 | Rs2GpuIoctl(ULONG hgpu, ULONG request, PVOID arg) |
//!
//! Each handle is one host context (made on first use, as Linux makes a
//! file's), with its buffer objects (BOs: a 3D resource and the guest
//! pages backing it) under handles of its own. Rs2GpuIoctl's requests are
//! DRM_VIRTGPU_*'s numbers with Linux's structures (`virtgpu_drm.h`; 64-bit
//! pointers in u64 fields, anywhere in the caller's memory), and three of
//! rs2's own:
//!
//! | Request | Structure | Does |
//! |---|---|---|
//! | 0x01 MAP | drm_virtgpu_map | maps the BO into the caller; `offset` = its address |
//! | 0x02 EXECBUFFER | drm_virtgpu_execbuffer | SUBMIT_3D of `command` (fenced); the BOs listed are busy until it is done |
//! | 0x03 GETPARAM | drm_virtgpu_getparam | `*(int *)value` = the parameter |
//! | 0x04 RESOURCE_CREATE | drm_virtgpu_resource_create | RESOURCE_CREATE_3D with `size` bytes of backing |
//! | 0x05 RESOURCE_INFO | drm_virtgpu_resource_info | its resource id and size |
//! | 0x06 TRANSFER_FROM_HOST | drm_virtgpu_3d_transfer_from_host | fenced |
//! | 0x07 TRANSFER_TO_HOST | drm_virtgpu_3d_transfer_to_host | fenced |
//! | 0x08 WAIT | drm_virtgpu_3d_wait | until the BO's last fence (NOWAIT: ERROR_BUSY if not yet) |
//! | 0x09 GET_CAPS | drm_virtgpu_get_caps | copies the capability set to `addr` |
//! | 0x0b CONTEXT_INIT | drm_virtgpu_context_init | the context's capability set (before first use) |
//! | 0x80 GEM_CLOSE | { ULONG handle, pad } | frees the BO (DRM_IOCTL_GEM_CLOSE) |
//! | 0x81 SCREEN_BO | { ULONG handle, size } out | a BO backed by PM's back buffer, for the host to copy frames into |
//! | 0x82 SCANOUT | { ULONG handle, width, height, pad } | shows the BO's resource on the display in place of the framebuffer (a full-screen frame) |
//!
//! Not yet: blob resources (CREATE_BLOB, host-visible memory), fence
//! file descriptors in EXECBUFFER (the flags are refused), rings, and
//! sharing BOs between processes. Errors are OS/2's: ERROR_INVALID_HANDLE,
//! ERROR_INVALID_PARAMETER, ERROR_NOT_ENOUGH_MEMORY, ERROR_NOT_SUPPORTED,
//! ERROR_BUSY (170), ERROR_TIMEOUT, ERROR_ALREADY_EXISTS (183).
//!
//! A BO's pages are mapped through a shared-memory object (the shared
//! arena), so they need an address there whether or not they are mapped.

use alloc::collections::BTreeMap;
use alloc::sync::Arc;
use alloc::vec::Vec;

use super::{err, Ctx};
use crate::drivers::virtio::gpu::{self, Create3d, Transfer3d};
use crate::sync::SpinLock;
use crate::vm::{self, pag, PageState, SegKind, SharedMem};

const BUSY: u32 = 170;
const ALREADY_EXISTS: u32 = 183;

const MAP: u32 = 0x01;
const EXECBUFFER: u32 = 0x02;
const GETPARAM: u32 = 0x03;
const RESOURCE_CREATE: u32 = 0x04;
const RESOURCE_INFO: u32 = 0x05;
const TRANSFER_FROM_HOST: u32 = 0x06;
const TRANSFER_TO_HOST: u32 = 0x07;
const WAIT: u32 = 0x08;
const GET_CAPS: u32 = 0x09;
const CONTEXT_INIT: u32 = 0x0b;
const GEM_CLOSE: u32 = 0x80;
const SCREEN_BO: u32 = 0x81;
const SCANOUT: u32 = 0x82;

const PARAM_3D_FEATURES: u64 = 1;
const PARAM_CAPSET_QUERY_FIX: u64 = 2;
const PARAM_CONTEXT_INIT: u64 = 6;
const PARAM_SUPPORTED_CAPSET_IDS: u64 = 7;
const CONTEXT_PARAM_CAPSET_ID: u64 = 1;
const CONTEXT_PARAM_NUM_RINGS: u64 = 2;
const CONTEXT_PARAM_POLL_RINGS_MASK: u64 = 3;
const CONTEXT_PARAM_DEBUG_NAME: u64 = 4;
const WAIT_NOWAIT: u32 = 1;

/// Largest BO and command stream accepted.
const MAX_BO: u64 = 512 << 20;
const MAX_CMDS: u32 = 4 << 20;
/// How long WAIT waits (Linux: 15 s).
const WAIT_MS: u64 = 15_000;
const PAGE: u64 = 4096;

struct Bo {
    res: u32,
    size: u32,
    mem: Arc<SharedMem>,
    mapped: bool,
    /// The last fence that uses it (0: none).
    fence: u64,
    /// PM's back buffer (SCREEN_BO): not mapped, its memory not ours.
    screen: bool,
}

struct Client {
    pid: u32,
    /// The host context (0 until made), its capability set, its name.
    ctx: u32,
    capset: u32,
    name: Vec<u8>,
    bos: BTreeMap<u32, Bo>,
    next_bo: u32,
}

struct State {
    clients: BTreeMap<u32, Client>,
    next_handle: u32,
    next_ctx: u32,
}

static STATE: SpinLock<State> = SpinLock::new(State { clients: BTreeMap::new(), next_handle: 1, next_ctx: 1 });

/// Rs2GpuOpen(PULONG phgpu).
pub fn open(c: &mut Ctx) -> u32 {
    if !gpu::virgl().0 {
        return err::NOT_SUPPORTED;
    }
    let name: Vec<u8> = c.process.exe.name.bytes().take(64).collect();
    let h = {
        let mut s = STATE.lock();
        let h = s.next_handle;
        s.next_handle += 1;
        s.clients.insert(h, Client { pid: c.process.pid, ctx: 0, capset: 0, name, bos: BTreeMap::new(), next_bo: 1 });
        h
    };
    if !c.uwrite_u32(c.uptr(0), h) {
        release(STATE.lock().clients.remove(&h));
        return err::INVALID_PARAMETER;
    }
    0
}

/// Rs2GpuClose(ULONG hgpu).
pub fn close(c: &mut Ctx) -> u32 {
    let h = c.arg(0);
    let cl = {
        let mut s = STATE.lock();
        match s.clients.get(&h) {
            Some(cl) if cl.pid == c.process.pid => s.clients.remove(&h),
            _ => return err::INVALID_HANDLE,
        }
    };
    if let Some(cl) = &cl {
        let mut sp = c.space();
        for bo in cl.bos.values().filter(|b| b.mapped) {
            let _ = sp.free(bo.mem.base);
        }
    }
    release(cl);
    0
}

/// The host side of a client that is gone: its resources, its context.
fn release(cl: Option<Client>) {
    let Some(cl) = cl else { return };
    let last = cl.bos.values().map(|b| b.fence).max().unwrap_or(0);
    gpu::wait_fence(last, WAIT_MS);
    for bo in cl.bos.values() {
        unscan(bo.res);
        gpu::resource_unref(bo.res);
    }
    if cl.ctx != 0 {
        gpu::ctx_destroy(cl.ctx);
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
        release(cl);
    }
}

fn read_u32s<const N: usize>(c: &Ctx, at: u64) -> Option<[u32; N]> {
    let mut b = [0u8; 64];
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

fn u64_at(w: &[u32], i: usize) -> u64 {
    w[i] as u64 | (w[i + 1] as u64) << 32
}

/// The context of client `h` (made now if it has none): its id.
fn ensure_ctx(h: u32) -> Result<u32, u32> {
    let (capset, name) = {
        let s = STATE.lock();
        let cl = s.clients.get(&h).ok_or(err::INVALID_HANDLE)?;
        if cl.ctx != 0 {
            return Ok(cl.ctx);
        }
        (cl.capset, cl.name.clone())
    };
    let id = {
        let mut s = STATE.lock();
        let id = s.next_ctx;
        s.next_ctx += 1;
        id
    };
    if !gpu::ctx_create(id, capset, &name) {
        return Err(err::NOT_SUPPORTED);
    }
    let mut s = STATE.lock();
    match s.clients.get_mut(&h) {
        Some(cl) if cl.ctx == 0 => {
            cl.ctx = id;
            Ok(id)
        }
        Some(cl) => {
            let had = cl.ctx;
            drop(s);
            gpu::ctx_destroy(id);
            Ok(had)
        }
        None => {
            drop(s);
            gpu::ctx_destroy(id);
            Err(err::INVALID_HANDLE)
        }
    }
}

/// Rs2GpuIoctl(ULONG hgpu, ULONG request, PVOID arg).
pub fn ioctl(c: &mut Ctx) -> u32 {
    let (h, req, arg) = (c.arg(0), c.arg(1), c.uptr(2));
    match STATE.lock().clients.get(&h) {
        Some(cl) if cl.pid == c.process.pid => {}
        _ => return err::INVALID_HANDLE,
    }
    let r = match req {
        GETPARAM => getparam(c, arg),
        GET_CAPS => get_caps(c, arg),
        CONTEXT_INIT => context_init(c, h, arg),
        RESOURCE_CREATE => resource_create(c, h, arg),
        RESOURCE_INFO => resource_info(c, h, arg),
        MAP => map(c, h, arg),
        EXECBUFFER => execbuffer(c, h, arg),
        TRANSFER_FROM_HOST => transfer(c, h, arg, false),
        TRANSFER_TO_HOST => transfer(c, h, arg, true),
        WAIT => wait(c, h, arg),
        GEM_CLOSE => gem_close(c, h, arg),
        SCREEN_BO => screen_bo(c, h, arg),
        SCANOUT => scanout(c, h, arg),
        _ => Err(err::INVALID_FUNCTION),
    };
    r.err().unwrap_or(0)
}

type R = Result<(), u32>;

fn getparam(c: &mut Ctx, arg: u64) -> R {
    let w = read_u32s::<4>(c, arg).ok_or(err::INVALID_PARAMETER)?;
    let (param, out) = (u64_at(&w, 0), u64_at(&w, 2));
    let (virgl, ctx_init) = gpu::virgl();
    let v: u32 = match param {
        PARAM_3D_FEATURES => virgl as u32,
        PARAM_CAPSET_QUERY_FIX => 1,
        PARAM_CONTEXT_INIT => ctx_init as u32,
        PARAM_SUPPORTED_CAPSET_IDS => gpu::capsets().iter().filter(|s| s.id < 32).fold(0, |m, s| m | 1 << s.id),
        // RESOURCE_BLOB, HOST_VISIBLE, CROSS_DEVICE, debug names: not yet.
        2..=8 => 0,
        _ => return Err(err::INVALID_PARAMETER),
    };
    if c.uwrite_u32(out, v) { Ok(()) } else { Err(err::INVALID_PARAMETER) }
}

fn get_caps(c: &mut Ctx, arg: u64) -> R {
    let w = read_u32s::<6>(c, arg).ok_or(err::INVALID_PARAMETER)?;
    let (id, ver, addr, size) = (w[0], w[1], u64_at(&w, 2), w[4]);
    let set = gpu::capsets().into_iter().find(|s| s.id == id).ok_or(err::INVALID_PARAMETER)?;
    if ver > set.max_version {
        return Err(err::INVALID_PARAMETER);
    }
    let data = gpu::get_capset(id, ver).ok_or(err::NOT_SUPPORTED)?;
    let n = (size as usize).min(data.len());
    if c.uwrite(addr, &data[..n]) { Ok(()) } else { Err(err::INVALID_PARAMETER) }
}

fn context_init(c: &mut Ctx, h: u32, arg: u64) -> R {
    let w = read_u32s::<4>(c, arg).ok_or(err::INVALID_PARAMETER)?;
    let (n, params) = (w[0], u64_at(&w, 2));
    if n > 16 {
        return Err(err::INVALID_PARAMETER);
    }
    let mut capset = None;
    let mut name = None;
    for i in 0..n as u64 {
        let p = read_u32s::<4>(c, params + i * 16).ok_or(err::INVALID_PARAMETER)?;
        let (param, value) = (u64_at(&p, 0), u64_at(&p, 2));
        match param {
            CONTEXT_PARAM_CAPSET_ID => {
                if !gpu::capsets().iter().any(|s| s.id as u64 == value) {
                    return Err(err::INVALID_PARAMETER);
                }
                capset = Some(value as u32);
            }
            CONTEXT_PARAM_NUM_RINGS | CONTEXT_PARAM_POLL_RINGS_MASK => {}
            CONTEXT_PARAM_DEBUG_NAME => {
                let mut v = Vec::new();
                let mut one = [0u8];
                while v.len() < 64 && c.uread(value + v.len() as u64, &mut one) && one[0] != 0 {
                    v.push(one[0]);
                }
                name = Some(v);
            }
            _ => return Err(err::INVALID_PARAMETER),
        }
    }
    {
        let mut s = STATE.lock();
        let cl = s.clients.get_mut(&h).ok_or(err::INVALID_HANDLE)?;
        if cl.ctx != 0 {
            return Err(ALREADY_EXISTS);
        }
        if let Some(cs) = capset {
            cl.capset = cs;
        }
        if let Some(nm) = name {
            cl.name = nm;
        }
    }
    ensure_ctx(h).map(|_| ())
}

fn resource_create(c: &mut Ctx, h: u32, arg: u64) -> R {
    let w = read_u32s::<14>(c, arg).ok_or(err::INVALID_PARAMETER)?;
    let cr = Create3d {
        target: w[0],
        format: w[1],
        bind: w[2],
        width: w[3],
        height: w[4],
        depth: w[5],
        array_size: w[6],
        last_level: w[7],
        nr_samples: w[8],
        flags: w[9],
    };
    let size = (w[12] as u64).max(PAGE).next_multiple_of(PAGE);
    if size > MAX_BO || size / PAGE * 2 > crate::mm::phys::free_count() {
        return Err(err::NOT_ENOUGH_MEMORY);
    }
    let ctx = ensure_ctx(h)?;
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
    // From here the object owns the frames and the reservation.
    let mem = Arc::new(SharedMem {
        base,
        size: size as u32,
        name: None,
        flags: pag::READ | pag::WRITE,
        frames: SpinLock::new(frames.clone()),
        pages: SpinLock::new(alloc::vec![PageState::Committed; n]),
        device: false,
    });
    let res = gpu::new_resource_id();
    if res == 0 || !gpu::resource_create_3d(res, &cr, &frames) {
        return Err(err::INVALID_PARAMETER);
    }
    if !gpu::ctx_resource(ctx, res, true) {
        gpu::resource_unref(res);
        return Err(err::INVALID_PARAMETER);
    }
    let fence0 = gpu::last_fence();
    let handle = {
        let mut s = STATE.lock();
        let Some(cl) = s.clients.get_mut(&h) else {
            drop(s);
            gpu::resource_unref(res);
            return Err(err::INVALID_HANDLE);
        };
        let hb = cl.next_bo;
        cl.next_bo += 1;
        // Busy until the work queued before it is done, as on Linux,
        // where the creation is fenced (Mesa's virgl fences are new BOs).
        cl.bos.insert(hb, Bo { res, size: size as u32, mem, mapped: false, fence: fence0, screen: false });
        hb
    };
    let ok = c.uwrite_u32(arg + 40, handle) && c.uwrite_u32(arg + 44, res);
    if ok { Ok(()) } else { Err(err::INVALID_PARAMETER) }
}

/// What a client's BO `handle` is: (resource, size, fence), with `f`
/// applied to it.
fn with_bo<T>(h: u32, handle: u32, f: impl FnOnce(&mut Client, u32) -> T) -> Result<T, u32> {
    let mut s = STATE.lock();
    let cl = s.clients.get_mut(&h).ok_or(err::INVALID_HANDLE)?;
    if !cl.bos.contains_key(&handle) {
        return Err(err::INVALID_HANDLE);
    }
    Ok(f(cl, handle))
}

fn resource_info(c: &mut Ctx, h: u32, arg: u64) -> R {
    let w = read_u32s::<1>(c, arg).ok_or(err::INVALID_PARAMETER)?;
    let (res, size) = with_bo(h, w[0], |cl, b| {
        let bo = &cl.bos[&b];
        (bo.res, bo.size)
    })?;
    let ok = c.uwrite_u32(arg + 4, res) && c.uwrite_u32(arg + 8, size) && c.uwrite_u32(arg + 12, 0);
    if ok { Ok(()) } else { Err(err::INVALID_PARAMETER) }
}

fn map(c: &mut Ctx, h: u32, arg: u64) -> R {
    let w = read_u32s::<4>(c, arg).ok_or(err::INVALID_PARAMETER)?;
    if with_bo(h, w[2], |cl, b| cl.bos[&b].screen)? {
        return Err(err::ACCESS_DENIED);
    }
    let (mem, mapped) = with_bo(h, w[2], |cl, b| {
        let bo = cl.bos.get_mut(&b).unwrap();
        let was = bo.mapped;
        bo.mapped = true;
        (bo.mem.clone(), was)
    })?;
    if !mapped {
        c.space().map_shared(mem.clone(), pag::READ | pag::WRITE, SegKind::None);
    }
    let base = mem.base as u64;
    if c.uwrite(arg, &base.to_le_bytes()) { Ok(()) } else { Err(err::INVALID_PARAMETER) }
}

fn execbuffer(c: &mut Ctx, h: u32, arg: u64) -> R {
    let w = read_u32s::<8>(c, arg).ok_or(err::INVALID_PARAMETER)?;
    let (flags, size, cmd, bos, nbos) = (w[0], w[1], u64_at(&w, 2), u64_at(&w, 4), w[6]);
    if flags != 0 {
        // Fence file descriptors and rings: not yet.
        return Err(err::NOT_SUPPORTED);
    }
    if size > MAX_CMDS || size % 4 != 0 || nbos > 1 << 16 {
        return Err(err::INVALID_PARAMETER);
    }
    let cmds = c.uread_vec(cmd, size).ok_or(err::INVALID_PARAMETER)?;
    let handles = if nbos > 0 { c.uread_vec(bos, nbos * 4).ok_or(err::INVALID_PARAMETER)? } else { Vec::new() };
    let handles: Vec<u32> = handles.chunks_exact(4).map(|b| u32::from_le_bytes(b.try_into().unwrap())).collect();
    {
        let s = STATE.lock();
        let cl = s.clients.get(&h).ok_or(err::INVALID_HANDLE)?;
        if handles.iter().any(|b| !cl.bos.contains_key(b)) {
            return Err(err::INVALID_HANDLE);
        }
    }
    let ctx = ensure_ctx(h)?;
    let fence = gpu::submit_3d(ctx, &cmds).ok_or(err::NOT_ENOUGH_MEMORY)?;
    let mut s = STATE.lock();
    if let Some(cl) = s.clients.get_mut(&h) {
        for b in &handles {
            if let Some(bo) = cl.bos.get_mut(b) {
                bo.fence = fence;
            }
        }
    }
    Ok(())
}

fn transfer(c: &mut Ctx, h: u32, arg: u64, to_host: bool) -> R {
    let w = read_u32s::<11>(c, arg).ok_or(err::INVALID_PARAMETER)?;
    let t = Transfer3d {
        boxx: [w[1], w[2], w[3], w[4], w[5], w[6]],
        level: w[7],
        offset: w[8] as u64,
        stride: w[9],
        layer_stride: w[10],
    };
    let ctx = ensure_ctx(h)?;
    let res = with_bo(h, w[0], |cl, b| cl.bos[&b].res)?;
    let fence = gpu::transfer_3d(ctx, res, to_host, &t).ok_or(err::NOT_ENOUGH_MEMORY)?;
    let _ = with_bo(h, w[0], |cl, b| cl.bos.get_mut(&b).unwrap().fence = fence);
    Ok(())
}

fn wait(c: &mut Ctx, h: u32, arg: u64) -> R {
    let w = read_u32s::<2>(c, arg).ok_or(err::INVALID_PARAMETER)?;
    let fence = with_bo(h, w[0], |cl, b| cl.bos[&b].fence)?;
    if w[1] & WAIT_NOWAIT != 0 {
        return if gpu::fence_done(fence) || gpu::wait_fence(fence, 0) { Ok(()) } else { Err(BUSY) };
    }
    if gpu::wait_fence(fence, WAIT_MS) { Ok(()) } else { Err(err::TIMEOUT) }
}

fn gem_close(c: &mut Ctx, h: u32, arg: u64) -> R {
    let w = read_u32s::<1>(c, arg).ok_or(err::INVALID_PARAMETER)?;
    let bo = {
        let mut s = STATE.lock();
        let cl = s.clients.get_mut(&h).ok_or(err::INVALID_HANDLE)?;
        cl.bos.remove(&w[0]).ok_or(err::INVALID_HANDLE)?
    };
    gpu::wait_fence(bo.fence, WAIT_MS);
    unscan(bo.res);
    gpu::resource_unref(bo.res);
    if bo.mapped {
        let _ = c.space().free(bo.mem.base);
    }
    Ok(())
}

/// rs2's SCREEN_BO (0x81, `{u32 bo_handle, u32 size}` out): a BO whose
/// backing is PM's back buffer, as a virgl buffer resource (PIPE_BUFFER,
/// R8_UNORM, VIRGL_BIND_STAGING) its size in bytes long. A program copies
/// a rendered frame into its window's part of the back buffer with a
/// VIRGL_CCMD_COPY_TRANSFER3D from the host (READ_FROM_HOST) to this BO,
/// holding PMWIN's lock (Rs2WinDirectBegin/End). It cannot be mapped;
/// GEM_CLOSE lets go of the host resource only. NOT_SUPPORTED when PM
/// draws straight on the screen (no back buffer).
fn screen_bo(c: &mut Ctx, h: u32, arg: u64) -> R {
    const PIPE_BUFFER: u32 = 0;
    const VIRGL_FORMAT_R8_UNORM: u32 = 64;
    const VIRGL_BIND_STAGING: u32 = 1 << 19;
    let (phys, size, mem) = crate::display::back_buffer().ok_or(err::NOT_SUPPORTED)?;
    if size > u32::MAX as u64 || phys % PAGE != 0 {
        return Err(err::NOT_SUPPORTED);
    }
    let ctx = ensure_ctx(h)?;
    let cr = Create3d {
        target: PIPE_BUFFER,
        format: VIRGL_FORMAT_R8_UNORM,
        bind: VIRGL_BIND_STAGING,
        width: size as u32,
        height: 1,
        depth: 1,
        array_size: 1,
        last_level: 0,
        nr_samples: 0,
        flags: 0,
    };
    let frames: Vec<u64> = (0..size / PAGE).map(|i| phys + i * PAGE).collect();
    let res = gpu::new_resource_id();
    if res == 0 || !gpu::resource_create_3d(res, &cr, &frames) {
        return Err(err::INVALID_PARAMETER);
    }
    if !gpu::ctx_resource(ctx, res, true) {
        gpu::resource_unref(res);
        return Err(err::INVALID_PARAMETER);
    }
    let fence0 = gpu::last_fence();
    let handle = {
        let mut s = STATE.lock();
        let Some(cl) = s.clients.get_mut(&h) else {
            drop(s);
            gpu::resource_unref(res);
            return Err(err::INVALID_HANDLE);
        };
        let hb = cl.next_bo;
        cl.next_bo += 1;
        cl.bos.insert(hb, Bo { res, size: size as u32, mem, mapped: false, fence: fence0, screen: true });
        hb
    };
    let ok = c.uwrite_u32(arg, handle) && c.uwrite_u32(arg + 4, size as u32);
    if ok { Ok(()) } else { Err(err::INVALID_PARAMETER) }
}

/// A resource is going: if it is on the display ([`scanout`]), the
/// framebuffer comes back and PM repaints.
fn unscan(res: u32) {
    if res != 0 && gpu::scanout_3d_resource() == res && gpu::end_scanout_3d() {
        crate::display::post_repaint();
    }
}

/// rs2's SCANOUT (0x82, `{u32 bo_handle, width, height, pad}`): show the
/// BO's resource (a rendered frame, the display mode's size) on the
/// display in place of the framebuffer, and flush it: a full-screen
/// program presents without copying. The program calls it again for each
/// frame. The framebuffer comes back by itself when anything else needs
/// the screen (PM draws on it, a text session, a mode switch, the BO
/// freed). NOT_SUPPORTED when it cannot be shown: not the mode's size, PM
/// not on the screen, no 3D.
fn scanout(c: &mut Ctx, h: u32, arg: u64) -> R {
    let w = read_u32s::<3>(c, arg).ok_or(err::INVALID_PARAMETER)?;
    let (res, screen) = with_bo(h, w[0], |cl, b| (cl.bos[&b].res, cl.bos[&b].screen))?;
    if screen || !crate::display::pm_shown() || crate::display::back_buffer().is_none() {
        return Err(err::NOT_SUPPORTED);
    }
    // The frame is finished first (as Linux's page flips wait for the
    // buffer's fences): everything submitted before.
    if !gpu::wait_fence(gpu::last_fence(), WAIT_MS) {
        return Err(err::TIMEOUT);
    }
    if gpu::scanout_3d(res, w[1], w[2]) { Ok(()) } else { Err(err::NOT_SUPPORTED) }
}
