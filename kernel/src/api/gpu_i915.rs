//! RS2API 710-712 on an Intel Gen9 GPU (docs/GPU.md, "Intel Gen9", stage
//! 4): the same three calls as virgl's (gpu.rs), with Linux's i915
//! requests, so that Mesa's iris and anv sit on them as on `drmIoctl`.
//!
//! Rs2GpuOpen gives an i915 handle when the machine has no virgl GPU and
//! the Intel driver runs. A handle is an open DRM file: its buffer objects,
//! its address spaces (a default one, and any made with VM_CREATE), its
//! contexts (context 0 on the default address space, made on first use)
//! and its sync objects.
//!
//! Requests are DRM_I915_*'s numbers with Linux's structures
//! (`i915_drm.h`), plus rs2's GEM_CLOSE (0x80), SCREEN_BO (0x81),
//! GEM_OPEN (0x82), RPS_PIN (0x83), SCANOUT (0x84) and sync objects (0x90-0x95, as gpu.rs's):
//!
//! | Request | Structure | Does |
//! |---|---|---|
//! | 0x06 GETPARAM | drm_i915_getparam | `*value` = the parameter |
//! | 0x17 GEM_BUSY | drm_i915_gem_busy | |
//! | 0x1b GEM_CREATE | drm_i915_gem_create | pages of system memory |
//! | 0x1f GEM_SET_DOMAIN, 0x20 GEM_SW_FINISH | | wait for the GPU (the LLC keeps the rest coherent) |
//! | 0x21 GEM_SET_TILING, 0x22 GEM_GET_TILING | | remembered, for sharing |
//! | 0x23 GEM_GET_APERTURE | drm_i915_gem_get_aperture | |
//! | 0x24 GEM_MMAP_OFFSET | drm_i915_gem_mmap_offset | maps the BO into the caller (write-back); `offset` = its address |
//! | 0x26 GEM_MADVISE | drm_i915_gem_madvise | `retained` = 1 |
//! | 0x29 GEM_EXECBUFFER2 | drm_i915_gem_execbuffer2 | softpinned or placed by the kernel; fence arrays and timeline fences on sync objects |
//! | 0x2c GEM_WAIT | drm_i915_gem_wait | |
//! | 0x2d CONTEXT_CREATE | drm_i915_gem_context_create_ext | SETPARAM extensions |
//! | 0x2e CONTEXT_DESTROY | drm_i915_gem_context_destroy | |
//! | 0x31 REG_READ | drm_i915_reg_read | the render timestamp only |
//! | 0x32 GET_RESET_STATS | drm_i915_reset_stats | |
//! | 0x34 CONTEXT_GETPARAM, 0x35 CONTEXT_SETPARAM | drm_i915_gem_context_param | |
//! | 0x39 QUERY | drm_i915_query | topology and engines |
//! | 0x3a VM_CREATE, 0x3b VM_DESTROY | drm_i915_gem_vm_control | |
//! | 0x3c GEM_CREATE_EXT | drm_i915_gem_create_ext | without extensions |
//! | 0x81 SCREEN_BO | { ULONG stride, height, name out, 0; u64 size out } | a BO over PM's back buffer, `stride` bytes a row, `height` rows, for copying a frame into a window's part of it while holding PMWIN's lock (Rs2WinDirectBegin/End); `name` is for GEM_OPEN. One a handle, made again when the arguments change; ERROR_NOT_SUPPORTED when PM draws straight on the screen. Not mappable |
//! | 0x82 GEM_OPEN | drm_gem_open | a new handle for SCREEN_BO's `name` |
//! | 0x83 RPS_PIN | { ULONG mode } | 1 holds the GPU clock at RP0 until 0 or until the handle goes; 0 gives it back to the frequency governor |
//! | 0x84 SCANOUT | { ULONG handle, width, height, stride } | page flip: the BO's linear frame on the display in place of PM's framebuffer (a full-screen window), at the next vertical blank |
//! | 0x2f GEM_SET_CACHING, 0x30 GEM_GET_CACHING | drm_i915_gem_caching | NONE binds the BO uncached (for scanout) |
//!
//! Not yet: relocations (Mesa softpins on Gen9), userptr, sync file
//! descriptors, engines other than render, sharing BOs between processes.
//! Requests run one at a time, and EXECBUFFER2 waits for its in-fences
//! before it returns. Errors are OS/2's, as gpu.rs's.

use alloc::collections::BTreeMap;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU32, AtomicU64, Ordering};

use super::{err, Ctx};
use crate::ddk::gpu::{self as igfx, Bo as GpuBo, Cache, Vm};
use crate::sync::SpinLock;
use crate::vm::{self, pag, PageState, SegKind, SharedMem};

/// i915 handles start here, so they never meet virgl's.
pub const HANDLE_BASE: u32 = 0x4000_0000;

const GETPARAM: u32 = 0x06;
const GEM_BUSY: u32 = 0x17;
const GEM_CREATE: u32 = 0x1b;
const GEM_SET_DOMAIN: u32 = 0x1f;
const GEM_SW_FINISH: u32 = 0x20;
const GEM_SET_TILING: u32 = 0x21;
const GEM_GET_TILING: u32 = 0x22;
const GEM_GET_APERTURE: u32 = 0x23;
const GEM_MMAP_OFFSET: u32 = 0x24;
const GEM_MADVISE: u32 = 0x26;
const GEM_SET_CACHING: u32 = 0x2f;
const GEM_GET_CACHING: u32 = 0x30;
const SCANOUT: u32 = 0x84;
const GEM_EXECBUFFER2: u32 = 0x29;
const GEM_WAIT: u32 = 0x2c;
const CONTEXT_CREATE: u32 = 0x2d;
const CONTEXT_DESTROY: u32 = 0x2e;
const REG_READ: u32 = 0x31;
const GET_RESET_STATS: u32 = 0x32;
const CONTEXT_GETPARAM: u32 = 0x34;
const CONTEXT_SETPARAM: u32 = 0x35;
const QUERY: u32 = 0x39;
const VM_CREATE: u32 = 0x3a;
const VM_DESTROY: u32 = 0x3b;
const SCREEN_BO: u32 = 0x81;
const RPS_PIN: u32 = 0x83;
const GEM_OPEN: u32 = 0x82;
const GEM_CREATE_EXT: u32 = 0x3c;
const GEM_CLOSE: u32 = 0x80;
const SYNCOBJ_CREATE: u32 = 0x90;
const SYNCOBJ_DESTROY: u32 = 0x91;
const SYNCOBJ_SIGNAL: u32 = 0x92;
const SYNCOBJ_WAIT: u32 = 0x93;
const SYNCOBJ_QUERY: u32 = 0x94;
const SYNCOBJ_RESET: u32 = 0x95;

const EXEC_RING_MASK: u64 = 0x3f;
const EXEC_RENDER: u64 = 1;
const EXEC_NO_RELOC: u64 = 1 << 11;
const EXEC_HANDLE_LUT: u64 = 1 << 12;
const EXEC_FENCE_IN: u64 = 1 << 16;
const EXEC_FENCE_OUT: u64 = 1 << 17;
const EXEC_BATCH_FIRST: u64 = 1 << 18;
const EXEC_FENCE_ARRAY: u64 = 1 << 19;
const EXEC_FENCE_SUBMIT: u64 = 1 << 20;
const EXEC_USE_EXTENSIONS: u64 = 1 << 21;
const EXEC_KNOWN: u64 = EXEC_RING_MASK | 3 << 6 | EXEC_NO_RELOC | EXEC_HANDLE_LUT | EXEC_BATCH_FIRST | EXEC_FENCE_ARRAY | EXEC_USE_EXTENSIONS;
const OBJ_PINNED: u64 = 1 << 4;
const OBJ_PAD_TO_SIZE: u64 = 1 << 5;
const FENCE_WAIT: u32 = 1;
const FENCE_SIGNAL: u32 = 2;
const EXT_TIMELINE_FENCES: u32 = 0;
const CTX_CREATE_USE_EXTENSIONS: u32 = 1;
const CTX_EXT_SETPARAM: u32 = 0;
const CTX_PARAM_BAN_PERIOD: u64 = 1;
const CTX_PARAM_GTT_SIZE: u64 = 3;
const CTX_PARAM_NO_ERROR_CAPTURE: u64 = 4;
const CTX_PARAM_BANNABLE: u64 = 5;
const CTX_PARAM_PRIORITY: u64 = 6;
const CTX_PARAM_SSEU: u64 = 7;
const CTX_PARAM_RECOVERABLE: u64 = 8;
const CTX_PARAM_VM: u64 = 9;
const CTX_PARAM_ENGINES: u64 = 0xa;
const CTX_PARAM_PERSISTENCE: u64 = 0xb;
const QUERY_TOPOLOGY_INFO: u64 = 1;
const QUERY_ENGINE_INFO: u64 = 2;
const SYNCOBJ_CREATE_SIGNALED: u32 = 1;
const SYNCOBJ_WAIT_ALL: u32 = 1;
const MAX_SYNCOBJS: u32 = 256;

const PAGE: u64 = 4096;
const MAX_BO: u64 = 512 << 20;
const MAX_OBJECTS: u32 = 1 << 16;
/// Where the kernel places objects that are not softpinned (from 4 GB up;
/// Mesa softpins its own below and above).
const PLACE_BASE: u64 = 1 << 32;
/// The render engine's TIMESTAMP register (RCS + 0x358), the one
/// REG_READ serves.
const RENDER_TIMESTAMP: u64 = 0x2358;
const VA_MASK: u64 = (1 << igfx::VA_BITS) - 1;
/// How long GEM_CLOSE and teardown wait for the GPU.
const WAIT_MS: u64 = 15_000;

/// Per request number: calls and time-stamp counts spent, logged when a
/// client goes (with the execbuffer breakdown and the engine's timing).
static ST_CALLS: [AtomicU64; 256] = [const { AtomicU64::new(0) }; 256];
static ST_TSC: [AtomicU64; 256] = [const { AtomicU64::new(0) }; 256];
static ST_MAX: [AtomicU64; 256] = [const { AtomicU64::new(0) }; 256];
static ST_PLACE: AtomicU64 = AtomicU64::new(0);
static ST_PLACE_WAITS: AtomicU64 = AtomicU64::new(0);
static ST_FENCES: AtomicU64 = AtomicU64::new(0);
static ST_SUBMIT: AtomicU64 = AtomicU64::new(0);
/// The handle that pinned the GPU clock at RP0 (RPS_PIN), or 0.
static PINNED_BY: AtomicU32 = AtomicU32::new(0);

/// RPS_PIN (u32 mode): 1 holds the GPU clock at RP0 until 0 or until this
/// handle goes; for comparing the frequency governor with the top clock.
fn rps_pin(c: &mut Ctx, h: u32, arg: u64) -> R {
    let w = read_u32s::<1>(c, arg).ok_or(err::INVALID_PARAMETER)?;
    if w[0] != 0 {
        PINNED_BY.store(h, Ordering::Relaxed);
        igfx::rps_pin(true);
    } else {
        unpin(h);
    }
    Ok(())
}

fn unpin(h: u32) {
    if PINNED_BY.compare_exchange(h, 0, Ordering::Relaxed, Ordering::Relaxed).is_ok() {
        igfx::rps_pin(false);
    }
}

fn tsc_us(t: u64) -> u64 {
    let per = crate::rtc::tsc_per_ms();
    if per == 0 { 0 } else { t * 1000 / per }
}

fn log_stats(pid: u32) {
    let mut rows: Vec<(u64, u64, u64, usize)> = (0..256)
        .map(|i| (ST_TSC[i].swap(0, Ordering::Relaxed), ST_CALLS[i].swap(0, Ordering::Relaxed), ST_MAX[i].swap(0, Ordering::Relaxed), i))
        .filter(|r| r.1 != 0)
        .collect();
    let place = ST_PLACE.swap(0, Ordering::Relaxed);
    let place_waits = ST_PLACE_WAITS.swap(0, Ordering::Relaxed);
    let fences = ST_FENCES.swap(0, Ordering::Relaxed);
    let submit = ST_SUBMIT.swap(0, Ordering::Relaxed);
    if rows.is_empty() {
        crate::println!("i915: process {pid}: no requests; engine: {}", igfx::take_stats());
        return;
    }
    rows.sort_by(|a, b| b.0.cmp(&a.0));
    crate::println!(
        "i915: process {pid}: execbuffer binding {} us ({place_waits} waited for the GPU), in-fences {} us, submitting {} us",
        tsc_us(place),
        tsc_us(fences),
        tsc_us(submit)
    );
    for r in rows.iter().take(10) {
        crate::println!("i915:   request {:#04x}: {} calls, {} us, max {} us", r.3, r.1, tsc_us(r.0), tsc_us(r.2));
    }
    crate::println!("i915:   engine: {}; {} page flips so far", igfx::take_stats(), igfx::flips());
}

struct Bo {
    gpu: Arc<GpuBo>,
    mem: Arc<SharedMem>,
    mapped: bool,
    /// Over PM's back buffer (SCREEN_BO): never mapped.
    screen: bool,
    /// The last request that used it.
    last: u32,
    tiling: (u32, u32),
    /// Bound uncached (GEM_SET_CACHING NONE): what the GPU writes goes
    /// to memory, where the display engine reads it.
    uncached: bool,
    /// Mapped in the global GTT for the display (SCANOUT): its address.
    scan: Option<u32>,
}

/// An address space: the GPU's tables, where each BO is bound, and the
/// next address for objects the kernel places.
struct Space {
    vm: Arc<Vm>,
    at: BTreeMap<u32, u64>,
    next: u64,
}

impl Space {
    fn new() -> Option<Space> {
        Some(Space { vm: Vm::new()?, at: BTreeMap::new(), next: PLACE_BASE })
    }
}

struct Context {
    /// The driver's context (engine map index 0, or the only one).
    hw: u32,
    /// Its address space (0: the default).
    vm: u32,
    /// Requests submitted, and the last.
    last: u32,
    /// Entries in the engine map (0: none). Like i915, each entry past
    /// the first has its own driver context on the same address space,
    /// made on first use: Mesa keeps a batch's state in its context.
    engines: u32,
    extra: Vec<u32>,
}

#[derive(Default)]
struct Syncobj {
    value: u64,
    /// (request, point): the point is reached when the request is done.
    pending: Vec<(u32, u64)>,
}

impl Syncobj {
    fn value(&mut self) -> u64 {
        let mut v = self.value;
        self.pending.retain(|&(seqno, point)| {
            if igfx::done(seqno) {
                v = v.max(point);
                false
            } else {
                true
            }
        });
        self.value = v;
        v
    }
}

struct Client {
    pid: u32,
    bos: BTreeMap<u32, Bo>,
    next_bo: u32,
    /// Address spaces; 0 is the default.
    spaces: BTreeMap<u32, Space>,
    next_vm: u32,
    /// Contexts by the program's ID; 0 is the default (made on first use).
    ctxs: BTreeMap<u32, Context>,
    next_ctx: u32,
    syncobjs: BTreeMap<u32, Syncobj>,
    next_syncobj: u32,
    /// SCREEN_BO's object: (stride, height), its name, the pages.
    screen: Option<((u32, u32), u32, Arc<GpuBo>, Arc<SharedMem>)>,
    next_name: u32,
}

struct State {
    clients: BTreeMap<u32, Client>,
    next_handle: u32,
}

static STATE: SpinLock<State> = SpinLock::new(State { clients: BTreeMap::new(), next_handle: HANDLE_BASE });

pub(super) type R = Result<(), u32>;

/// Whether this module serves Rs2GpuOpen.
pub fn present() -> bool {
    igfx::info().is_some()
}

pub fn is_handle(h: u32) -> bool {
    (HANDLE_BASE..super::gpu_nouveau::HANDLE_BASE).contains(&h)
}

/// Whether `h` is a handle of process `pid`.
pub fn owns(h: u32, pid: u32) -> bool {
    STATE.lock().clients.get(&h).is_some_and(|cl| cl.pid == pid)
}

/// Rs2GpuOpen(PULONG phgpu).
pub fn open(c: &mut Ctx) -> u32 {
    let Some(space) = Space::new() else { return err::NOT_ENOUGH_MEMORY };
    let h = {
        let mut s = STATE.lock();
        let h = s.next_handle;
        s.next_handle += 1;
        let mut spaces = BTreeMap::new();
        spaces.insert(0, space);
        s.clients.insert(
            h,
            Client {
                pid: c.process.pid,
                bos: BTreeMap::new(),
                next_bo: 1,
                spaces,
                next_vm: 1,
                ctxs: BTreeMap::new(),
                next_ctx: 1,
                syncobjs: BTreeMap::new(),
                next_syncobj: 1,
                screen: None,
                next_name: 1,
            },
        );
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
    unpin(h);
    release(cl);
    0
}

/// Everything a client had: its contexts first (once their requests are
/// done), then the address spaces and the pages.
fn release(cl: Option<Client>) {
    let Some(cl) = cl else { return };
    log_stats(cl.pid);
    for c in cl.ctxs.values() {
        let _ = igfx::wait_for(c.last, WAIT_MS);
        let _ = igfx::context_destroy(c.hw);
        for &x in &c.extra {
            let _ = igfx::context_destroy(x);
        }
    }
    if let Some(last) = cl.bos.values().map(|b| b.last).max_by(|a, b| (a.wrapping_sub(*b) as i32).cmp(&0)) {
        let _ = igfx::wait_for(last, WAIT_MS);
    }
    for b in cl.bos.values() {
        unscan(b);
    }
    drop(cl);
}

/// A process ended: its handles go.
pub fn process_ended(pid: u32) {
    loop {
        let cl = {
            let mut s = STATE.lock();
            let Some(&h) = s.clients.iter().find(|(_, c)| c.pid == pid).map(|(h, _)| h) else { return };
            unpin(h);
            s.clients.remove(&h)
        };
        release(cl);
    }
}

pub(super) fn read_u32s<const N: usize>(c: &Ctx, at: u64) -> Option<[u32; N]> {
    let b = c.uread_vec(at, (N * 4) as u32)?;
    let mut v = [0u32; N];
    for (i, w) in v.iter_mut().enumerate() {
        *w = u32::from_le_bytes(b[i * 4..i * 4 + 4].try_into().unwrap());
    }
    Some(v)
}

pub(super) fn u64_at(w: &[u32], i: usize) -> u64 {
    w[i] as u64 | (w[i + 1] as u64) << 32
}

pub(super) fn put_u64(c: &Ctx, at: u64, v: u64) -> R {
    if c.uwrite(at, &v.to_le_bytes()) { Ok(()) } else { Err(err::INVALID_PARAMETER) }
}

pub(super) fn put_u32(c: &Ctx, at: u64, v: u32) -> R {
    if c.uwrite_u32(at, v) { Ok(()) } else { Err(err::INVALID_PARAMETER) }
}

fn with<T>(h: u32, f: impl FnOnce(&mut Client) -> Result<T, u32>) -> Result<T, u32> {
    let mut s = STATE.lock();
    f(s.clients.get_mut(&h).ok_or(err::INVALID_HANDLE)?)
}

/// Rs2GpuIoctl(ULONG hgpu, ULONG request, PVOID arg).
pub fn ioctl(c: &mut Ctx) -> u32 {
    let (h, req, arg) = (c.arg(0), c.arg(1), c.uptr(2));
    match STATE.lock().clients.get(&h) {
        Some(cl) if cl.pid == c.process.pid => {}
        _ => return err::INVALID_HANDLE,
    }
    let t0 = crate::arch::rdtsc();
    let r = match req {
        GETPARAM => getparam(c, arg),
        GEM_CREATE => gem_create(c, h, arg, false),
        GEM_CREATE_EXT => gem_create(c, h, arg, true),
        GEM_MMAP_OFFSET => mmap_offset(c, h, arg),
        GEM_CLOSE => gem_close(c, h, arg),
        SCREEN_BO => screen_bo(c, h, arg),
        RPS_PIN => rps_pin(c, h, arg),
        SCANOUT => scanout(c, h, arg),
        GEM_SET_CACHING => set_caching(c, h, arg),
        GEM_GET_CACHING => get_caching(c, h, arg),
        GEM_OPEN => gem_open(c, h, arg),
        GEM_BUSY => gem_busy(c, h, arg),
        GEM_WAIT => gem_wait(c, h, arg),
        GEM_SET_DOMAIN | GEM_SW_FINISH => set_domain(c, h, arg),
        GEM_SET_TILING => set_tiling(c, h, arg),
        GEM_GET_TILING => get_tiling(c, h, arg),
        GEM_GET_APERTURE => get_aperture(c, arg),
        GEM_MADVISE => madvise(c, h, arg),
        GEM_EXECBUFFER2 => execbuffer2(c, h, arg),
        CONTEXT_CREATE => context_create(c, h, arg),
        CONTEXT_DESTROY => context_destroy(c, h, arg),
        CONTEXT_GETPARAM => context_getparam(c, h, arg),
        CONTEXT_SETPARAM => context_setparam(c, h, arg),
        GET_RESET_STATS => reset_stats(c, h, arg),
        REG_READ => reg_read(c, arg),
        QUERY => query(c, arg),
        VM_CREATE => vm_create(c, h, arg),
        VM_DESTROY => vm_destroy(c, h, arg),
        SYNCOBJ_CREATE => syncobj_create(c, h, arg),
        SYNCOBJ_DESTROY => syncobj_destroy(c, h, arg),
        SYNCOBJ_SIGNAL => syncobj_signal(c, h, arg),
        SYNCOBJ_WAIT => syncobj_wait(c, h, arg),
        SYNCOBJ_QUERY => syncobj_query(c, h, arg),
        SYNCOBJ_RESET => syncobj_reset(c, h, arg),
        _ => Err(err::INVALID_FUNCTION),
    };
    let took = crate::arch::rdtsc().wrapping_sub(t0);
    let i = (req & 0xff) as usize;
    ST_CALLS[i].fetch_add(1, Ordering::Relaxed);
    ST_TSC[i].fetch_add(took, Ordering::Relaxed);
    ST_MAX[i].fetch_max(took, Ordering::Relaxed);
    r.err().unwrap_or(0)
}

fn getparam(c: &mut Ctx, arg: u64) -> R {
    let w = read_u32s::<4>(c, arg).ok_or(err::INVALID_PARAMETER)?;
    let info = igfx::info().ok_or(err::NOT_SUPPORTED)?;
    let v: i32 = match w[0] {
        4 => info.device as i32,                       // CHIPSET_ID
        5 | 9 | 17 | 19 | 25 | 26 | 37 | 43 | 45 | 48 | 49 | 52 | 55 => 1,
        18 => 3,                                       // HAS_ALIASING_PPGTT: full 48-bit
        10 | 11 | 20 | 22 | 27 | 31 | 36 | 38 | 39 | 41 | 42 | 44 | 53 | 56 => 0,
        30 => 0,                                       // MMAP_VERSION
        32 => info.rev as i32,                         // REVISION
        33 => info.subslices as i32,                   // SUBSLICE_TOTAL
        34 => info.eus as i32,                         // EU_TOTAL
        35 => 2,                                       // HAS_GPU_RESET: engine resets
        40 => 4,                                       // MMAP_GTT_VERSION: MMAP_OFFSET
        46 => info.slice_mask as i32,                  // SLICE_MASK
        47 => info.subslice_mask as i32,               // SUBSLICE_MASK
        50 => 1,                                       // HAS_CONTEXT_ISOLATION: render
        51 => info.timestamp_hz as i32,         // CS_TIMESTAMP_FREQUENCY
        _ => return Err(err::INVALID_PARAMETER),
    };
    put_u32(c, u64_at(&w, 2), v as u32)
}

/// GEM_CREATE (drm_i915_gem_create: size in/out, handle out) and
/// GEM_CREATE_EXT (the same, then flags and extensions, which must be 0).
fn gem_create(c: &mut Ctx, h: u32, arg: u64, ext: bool) -> R {
    let w = read_u32s::<4>(c, arg).ok_or(err::INVALID_PARAMETER)?;
    if ext {
        let x = read_u32s::<6>(c, arg).ok_or(err::INVALID_PARAMETER)?;
        if x[3] != 0 || u64_at(&x, 4) != 0 {
            return Err(err::NOT_SUPPORTED);
        }
    }
    let size = u64_at(&w, 0).max(PAGE).next_multiple_of(PAGE);
    if size > MAX_BO || size / PAGE * 2 > crate::mm::phys::free_count() {
        return Err(err::NOT_ENOUGH_MEMORY);
    }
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
    // The high shared arena first: Mesa makes many small objects, and the
    // low one is the 32-bit programs' (each object takes 64 KB of it).
    let Some(base) = vm::reserve_shared_high(size as u32).or_else(|| vm::reserve_shared(size as u32, None)) else {
        frames.into_iter().for_each(crate::mm::phys::free);
        return Err(err::NOT_ENOUGH_MEMORY);
    };
    let n = frames.len();
    // From here the object owns the frames and the reservation.
    let shared = Arc::new(SharedMem {
        base,
        size: size as u32,
        name: None,
        flags: pag::READ | pag::WRITE,
        frames: SpinLock::new(frames.clone()),
        pages: SpinLock::new(alloc::vec![PageState::Committed; n]),
        device: false,
        arena: true,
    });
    let gpu = GpuBo::wrap(frames, shared.clone());
    let handle = with(h, |cl| {
        let hb = cl.next_bo;
        cl.next_bo += 1;
        cl.bos.insert(hb, Bo { gpu, mem: shared, mapped: false, screen: false, last: igfx::last_seqno(), tiling: (0, 0), uncached: false, scan: None });
        Ok(hb)
    })?;
    put_u64(c, arg, size)?;
    put_u32(c, arg + 8, handle)
}

/// GEM_MMAP_OFFSET: the BO is mapped into the caller (write-back: the LLC
/// keeps it coherent with the GPU whatever the flags ask for); `offset`
/// is its address.
fn mmap_offset(c: &mut Ctx, h: u32, arg: u64) -> R {
    let w = read_u32s::<8>(c, arg).ok_or(err::INVALID_PARAMETER)?;
    if u64_at(&w, 6) != 0 || u64_at(&w, 4) > 3 {
        return Err(err::NOT_SUPPORTED);
    }
    let (mem, was) = with(h, |cl| {
        let bo = cl.bos.get_mut(&w[0]).ok_or(err::INVALID_HANDLE)?;
        if bo.screen {
            return Err(err::ACCESS_DENIED);
        }
        let was = bo.mapped;
        bo.mapped = true;
        Ok((bo.mem.clone(), was))
    })?;
    if !was {
        c.space().map_shared(mem.clone(), pag::READ | pag::WRITE, SegKind::None);
    }
    put_u64(c, arg + 8, mem.base as u64)
}

fn gem_close(c: &mut Ctx, h: u32, arg: u64) -> R {
    let w = read_u32s::<1>(c, arg).ok_or(err::INVALID_PARAMETER)?;
    let bo = with(h, |cl| cl.bos.remove(&w[0]).ok_or(err::INVALID_HANDLE))?;
    let _ = igfx::wait_for(bo.last, WAIT_MS);
    unscan(&bo);
    // Out of every address space (the next request stops seeing it).
    with(h, |cl| {
        for sp in cl.spaces.values_mut() {
            if let Some(va) = sp.at.remove(&w[0]) {
                sp.vm.unbind(va);
            }
        }
        Ok(())
    })?;
    if bo.mapped {
        let _ = c.space().free(bo.mem.base);
    }
    Ok(())
}

/// SCREEN_BO: a BO over PM's back buffer (`stride` bytes a row, `height`
/// rows), named for GEM_OPEN; the same one while the arguments stay.
fn screen_bo(c: &mut Ctx, h: u32, arg: u64) -> R {
    let w = read_u32s::<4>(c, arg).ok_or(err::INVALID_PARAMETER)?;
    let key = (w[0], w[1]);
    if key.0 == 0 || key.0 % 4 != 0 || key.1 == 0 {
        return Err(err::INVALID_PARAMETER);
    }
    let (phys, size, obj) = crate::display::back_buffer().ok_or(err::NOT_SUPPORTED)?;
    let bytes = key.0 as u64 * key.1 as u64;
    if bytes > size || phys % PAGE != 0 {
        return Err(err::INVALID_PARAMETER);
    }
    let (name, len) = with(h, |cl| {
        if let Some((k, name, bo, _)) = cl.screen.as_ref() {
            if *k == key {
                return Ok((*name, bo.size()));
            }
        }
        let pages: Vec<u64> = (0..bytes.div_ceil(PAGE)).map(|i| phys + i * PAGE).collect();
        let bo = GpuBo::wrap(pages, Arc::new(()));
        let name = cl.next_name;
        cl.next_name += 1;
        let len = bo.size();
        cl.screen = Some((key, name, bo, obj));
        crate::println!("i915: screen BO {name}: stride {} rows {} ({len} bytes)", key.0, key.1);
        Ok((name, len))
    })?;
    put_u32(c, arg + 8, name)?;
    put_u64(c, arg + 16, len)
}

/// GEM_OPEN (drm_gem_open: name, handle out, size out): a new handle for
/// SCREEN_BO's object.
fn gem_open(c: &mut Ctx, h: u32, arg: u64) -> R {
    let w = read_u32s::<1>(c, arg).ok_or(err::INVALID_PARAMETER)?;
    let (handle, size) = with(h, |cl| {
        let (gpu, mem) = match cl.screen.as_ref() {
            Some((_, name, bo, obj)) if *name == w[0] => (bo.clone(), obj.clone()),
            _ => return Err(err::INVALID_HANDLE),
        };
        let hb = cl.next_bo;
        cl.next_bo += 1;
        let size = gpu.size();
        cl.bos.insert(hb, Bo { gpu, mem, mapped: false, screen: true, last: igfx::last_seqno(), tiling: (0, 0), uncached: false, scan: None });
        Ok((hb, size))
    })?;
    put_u32(c, arg + 4, handle)?;
    put_u64(c, arg + 8, size)
}

/// A BO the display may read is going: off the plane, out of the
/// global GTT.
fn unscan(bo: &Bo) {
    if let Some(gtt) = bo.scan {
        igfx::release(gtt, bo.gpu.size());
        igfx::unmap_scanout(gtt, bo.gpu.pages());
    }
}

/// GEM_SET_CACHING (handle, caching): NONE (0) binds the BO uncached from
/// now on (moving it in every address space it is in, once the GPU is
/// done with it), CACHED (1) cached; DISPLAY (2) is NONE here (no eLLC).
fn set_caching(c: &mut Ctx, h: u32, arg: u64) -> R {
    let w = read_u32s::<2>(c, arg).ok_or(err::INVALID_PARAMETER)?;
    let uncached = match w[1] {
        0 | 2 => true,
        1 => false,
        _ => return Err(err::INVALID_PARAMETER),
    };
    let (bo, last, bound) = with(h, |cl| {
        let b = cl.bos.get_mut(&w[0]).ok_or(err::INVALID_HANDLE)?;
        if b.screen {
            return Err(err::INVALID_PARAMETER);
        }
        if b.uncached == uncached {
            return Ok((b.gpu.clone(), b.last, Vec::new()));
        }
        b.uncached = uncached;
        let (bo, last) = (b.gpu.clone(), b.last);
        let bound: Vec<(Arc<Vm>, u64)> = cl.spaces.values().filter_map(|sp| sp.at.get(&w[0]).map(|&va| (sp.vm.clone(), va))).collect();
        Ok((bo, last, bound))
    })?;
    if !bound.is_empty() {
        let _ = igfx::wait_for(last, WAIT_MS);
        let cache = if uncached { Cache::Uncached } else { Cache::Cached };
        for (vm, va) in bound {
            vm.unbind(va);
            let _ = vm.bind(va, &bo, cache);
        }
    }
    if uncached {
        flush_bo(&bo);
    }
    Ok(())
}

/// GEM_GET_CACHING (handle, caching out).
fn get_caching(c: &mut Ctx, h: u32, arg: u64) -> R {
    let w = read_u32s::<1>(c, arg).ok_or(err::INVALID_PARAMETER)?;
    let uncached = with(h, |cl| cl.bos.get(&w[0]).map(|b| b.uncached).ok_or(err::INVALID_HANDLE))?;
    put_u32(c, arg + 4, if uncached { 0 } else { 1 })
}

/// Write the BO's lines in the CPU's caches back to memory.
fn flush_bo(bo: &GpuBo) {
    for i in 0..bo.pages() {
        let p = crate::mm::phys::phys_to_virt(bo.phys(i)) as *const u8;
        for o in (0..PAGE as usize).step_by(64) {
            unsafe { core::arch::x86_64::_mm_clflush(p.add(o)) };
        }
    }
    unsafe { core::arch::x86_64::_mm_mfence() };
}

/// rs2's SCANOUT (0x84, `{ULONG handle, width, height, stride}`): page
/// flip to the BO's frame (linear XRGB, `width` x `height` the display
/// mode's, `stride` bytes a row, a multiple of 64) in place of PM's
/// framebuffer, once the requests before it are done and the frame
/// before it is on the screen (one a refresh). For a full-screen window,
/// with PMWIN's lock held (Rs2WinDirectBegin); a BO made uncached first
/// (GEM_SET_CACHING NONE) needs no cache flush each frame. The
/// framebuffer comes back when PM draws, a text session or another mode
/// takes the screen, or the BO goes. NOT_SUPPORTED when it cannot be
/// shown (no modesetting, PM not on the screen, another size).
fn scanout(c: &mut Ctx, h: u32, arg: u64) -> R {
    let w = read_u32s::<4>(c, arg).ok_or(err::INVALID_PARAMETER)?;
    let (handle, width, height, stride) = (w[0], w[1], w[2], w[3]);
    if !igfx::can_flip() || !crate::display::pm_shown() || crate::display::back_buffer().is_none() {
        return Err(err::NOT_SUPPORTED);
    }
    let (bo, last, uncached, scan, tiling) = with(h, |cl| {
        let b = cl.bos.get(&handle).ok_or(err::INVALID_HANDLE)?;
        Ok((b.gpu.clone(), b.last, b.uncached, b.scan, b.tiling.0))
    })?;
    if tiling != 0 || stride % 64 != 0 || stride < width * 4 || stride as u64 * height as u64 > bo.size() {
        return Err(err::INVALID_PARAMETER);
    }
    if !igfx::wait_for(last, WAIT_MS).unwrap_or(false) {
        return Err(err::TIMEOUT);
    }
    if !uncached {
        flush_bo(&bo);
    }
    let gtt = match scan {
        Some(a) => a,
        None => {
            let pages: Vec<u64> = (0..bo.pages()).map(|i| bo.phys(i)).collect();
            let a = igfx::map_scanout(&pages).ok_or(err::NOT_ENOUGH_MEMORY)?;
            let kept = with(h, |cl| {
                cl.bos.get_mut(&handle).map(|b| b.scan = Some(a)).ok_or(err::INVALID_HANDLE)
            });
            if kept.is_err() {
                igfx::unmap_scanout(a, pages.len());
                return Err(err::INVALID_HANDLE);
            }
            a
        }
    };
    if igfx::flip(gtt, stride, width, height) { Ok(()) } else { Err(err::NOT_SUPPORTED) }
}

fn bo_last(h: u32, handle: u32) -> Result<u32, u32> {
    with(h, |cl| cl.bos.get(&handle).map(|b| b.last).ok_or(err::INVALID_HANDLE))
}

/// GEM_BUSY: `busy` is the render engine's read and write bits while a
/// request uses the BO.
fn gem_busy(c: &mut Ctx, h: u32, arg: u64) -> R {
    let w = read_u32s::<1>(c, arg).ok_or(err::INVALID_PARAMETER)?;
    let busy = !igfx::done(bo_last(h, w[0])?);
    put_u32(c, arg + 4, if busy { 1 << 16 | 1 } else { 0 })
}

/// GEM_WAIT: `timeout_ns` < 0 waits forever, 0 only checks; what is left
/// is written back. ERROR_TIMEOUT when the BO is still busy.
fn gem_wait(c: &mut Ctx, h: u32, arg: u64) -> R {
    let w = read_u32s::<4>(c, arg).ok_or(err::INVALID_PARAMETER)?;
    let last = bo_last(h, w[0])?;
    let ns = u64_at(&w, 2) as i64;
    let ms = if ns < 0 { u64::MAX } else { (ns as u64).div_ceil(1_000_000) };
    let t0 = crate::irq::uptime_ms();
    let done = if ms == 0 { igfx::done(last) } else { igfx::wait_for(last, ms).map_err(|_| err::NOT_SUPPORTED)? };
    if ns > 0 {
        let spent = (crate::irq::uptime_ms() - t0).saturating_mul(1_000_000) as i64;
        put_u64(c, arg + 8, (ns - spent).max(0) as u64)?;
    }
    if done { Ok(()) } else { Err(err::TIMEOUT) }
}

fn set_domain(c: &mut Ctx, h: u32, arg: u64) -> R {
    let w = read_u32s::<1>(c, arg).ok_or(err::INVALID_PARAMETER)?;
    let _ = igfx::wait_for(bo_last(h, w[0])?, WAIT_MS);
    Ok(())
}

/// GEM_SET_TILING (handle, tiling_mode, stride, swizzle out).
fn set_tiling(c: &mut Ctx, h: u32, arg: u64) -> R {
    let w = read_u32s::<3>(c, arg).ok_or(err::INVALID_PARAMETER)?;
    if w[1] > 2 {
        return Err(err::INVALID_PARAMETER);
    }
    with(h, |cl| {
        cl.bos.get_mut(&w[0]).ok_or(err::INVALID_HANDLE)?.tiling = (w[1], w[2]);
        Ok(())
    })?;
    put_u32(c, arg + 12, 0)
}

/// GEM_GET_TILING (handle, tiling_mode out, swizzle out, phys swizzle out).
fn get_tiling(c: &mut Ctx, h: u32, arg: u64) -> R {
    let w = read_u32s::<1>(c, arg).ok_or(err::INVALID_PARAMETER)?;
    let t = with(h, |cl| cl.bos.get(&w[0]).map(|b| b.tiling).ok_or(err::INVALID_HANDLE))?;
    put_u32(c, arg + 4, t.0)?;
    put_u32(c, arg + 8, 0)?;
    put_u32(c, arg + 12, 0)
}

fn get_aperture(c: &mut Ctx, arg: u64) -> R {
    let size = igfx::info().map_or(0, |i| i.ggtt_size);
    put_u64(c, arg, size)?;
    put_u64(c, arg + 8, size)
}

/// GEM_MADVISE (handle, madv, retained out): nothing is purged.
fn madvise(c: &mut Ctx, h: u32, arg: u64) -> R {
    let w = read_u32s::<1>(c, arg).ok_or(err::INVALID_PARAMETER)?;
    bo_last(h, w[0])?;
    put_u32(c, arg + 8, 1)
}

/// The context `id` of client `h` (context 0 made on first use): the
/// driver's context and its address space.
fn context(h: u32, id: u32) -> Result<(u32, u32), u32> {
    if let Some(r) = with(h, |cl| Ok(cl.ctxs.get(&id).map(|c| (c.hw, c.vm))))? {
        return Ok(r);
    }
    if id != 0 {
        return Err(err::INVALID_HANDLE);
    }
    let vm = with(h, |cl| Ok(cl.spaces[&0].vm.clone()))?;
    let hw = igfx::context_create(vm).map_err(|_| err::NOT_ENOUGH_MEMORY)?;
    with(h, |cl| {
        cl.ctxs.insert(0, Context { hw, vm: 0, last: igfx::last_seqno(), engines: 0, extra: Vec::new() });
        Ok((hw, 0))
    })
}

/// A context with address space `vm` of client `h`.
fn new_context(h: u32, vm: u32) -> Result<u32, u32> {
    let space = with(h, |cl| cl.spaces.get(&vm).map(|s| s.vm.clone()).ok_or(err::INVALID_HANDLE))?;
    let hw = igfx::context_create(space).map_err(|_| err::NOT_ENOUGH_MEMORY)?;
    with(h, |cl| {
        let id = cl.next_ctx;
        cl.next_ctx += 1;
        cl.ctxs.insert(id, Context { hw, vm, last: igfx::last_seqno(), engines: 0, extra: Vec::new() });
        Ok(id)
    })
}

/// A SETPARAM on context `id` (made on its address space by now, except
/// the VM parameter, which remakes it on the new one).
fn set_ctx_param(h: u32, id: u32, param: u64, value: u64) -> R {
    match param {
        CTX_PARAM_VM => {
            let vm = value as u32;
            let (old, last, space) = with(h, |cl| {
                let space = cl.spaces.get(&vm).map(|s| s.vm.clone()).ok_or(err::INVALID_HANDLE)?;
                let c = cl.ctxs.get(&id).ok_or(err::INVALID_HANDLE)?;
                Ok((c.hw, c.last, space))
            })?;
            let _ = igfx::wait_for(last, WAIT_MS);
            let hw = igfx::context_create(space).map_err(|_| err::NOT_ENOUGH_MEMORY)?;
            let extra = with(h, |cl| {
                let c = cl.ctxs.get_mut(&id).ok_or(err::INVALID_HANDLE)?;
                c.hw = hw;
                c.vm = vm;
                Ok(core::mem::take(&mut c.extra))
            })?;
            let _ = igfx::context_destroy(old);
            for x in extra {
                let _ = igfx::context_destroy(x);
            }
            Ok(())
        }
        CTX_PARAM_BAN_PERIOD | CTX_PARAM_NO_ERROR_CAPTURE | CTX_PARAM_BANNABLE | CTX_PARAM_PRIORITY | CTX_PARAM_RECOVERABLE
        | CTX_PARAM_PERSISTENCE => Ok(()),
        _ => Err(err::NOT_SUPPORTED),
    }
}

/// CONTEXT_SETPARAM's ENGINES: only a map of render engines (class 0,
/// instance 0) is taken; every index is the render engine. The number
/// of entries.
fn check_engines(c: &Ctx, size: u32, ptr: u64) -> Result<u32, u32> {
    if size == 0 {
        return Ok(0);
    }
    if size < 8 || (size - 8) % 4 != 0 || size > 8 + 64 * 4 {
        return Err(err::INVALID_PARAMETER);
    }
    let b = c.uread_vec(ptr, size).ok_or(err::INVALID_PARAMETER)?;
    if b[..8] != [0; 8] || b[8..].chunks(4).any(|e| e != [0, 0, 0, 0]) {
        return Err(err::NOT_SUPPORTED);
    }
    Ok((size - 8) / 4)
}

/// Set context `id`'s engine map to `n` entries, dropping the driver
/// contexts of the old one past the first.
fn set_engines(h: u32, id: u32, n: u32) -> R {
    let (extra, last) = with(h, |cl| {
        let c = cl.ctxs.get_mut(&id).ok_or(err::INVALID_HANDLE)?;
        c.engines = n;
        Ok((core::mem::take(&mut c.extra), c.last))
    })?;
    if !extra.is_empty() {
        let _ = igfx::wait_for(last, WAIT_MS);
    }
    for x in extra {
        let _ = igfx::context_destroy(x);
    }
    Ok(())
}

/// The driver context for engine map index `ring` of context `id`.
fn engine_context(h: u32, id: u32, ring: u32) -> Result<(u32, u32), u32> {
    let (hw, vm) = context(h, id)?;
    let (engines, have) = with(h, |cl| {
        let c = cl.ctxs.get(&id).ok_or(err::INVALID_HANDLE)?;
        Ok((c.engines, c.extra.get(ring.wrapping_sub(1) as usize).copied()))
    })?;
    if engines == 0 {
        return if ring as u64 <= EXEC_RENDER { Ok((hw, vm)) } else { Err(err::INVALID_PARAMETER) };
    }
    if ring >= engines {
        return Err(err::INVALID_PARAMETER);
    }
    if ring == 0 {
        return Ok((hw, vm));
    }
    if let Some(x) = have {
        return Ok((x, vm));
    }
    let space = with(h, |cl| cl.spaces.get(&vm).map(|s| s.vm.clone()).ok_or(err::INVALID_HANDLE))?;
    loop {
        let n = with(h, |cl| Ok(cl.ctxs.get(&id).ok_or(err::INVALID_HANDLE)?.extra.len() as u32))?;
        if n >= ring {
            break;
        }
        let x = igfx::context_create(space.clone()).map_err(|_| err::NOT_ENOUGH_MEMORY)?;
        let kept = with(h, |cl| {
            let c = cl.ctxs.get_mut(&id).ok_or(err::INVALID_HANDLE)?;
            if c.extra.len() as u32 == n {
                c.extra.push(x);
                Ok(true)
            } else {
                Ok(false)
            }
        })?;
        if !kept {
            let _ = igfx::context_destroy(x);
        }
    }
    let x = with(h, |cl| Ok(cl.ctxs.get(&id).ok_or(err::INVALID_HANDLE)?.extra[ring as usize - 1]))?;
    Ok((x, vm))
}

/// CONTEXT_CREATE (drm_i915_gem_context_create_ext): with
/// USE_EXTENSIONS, a chain of SETPARAM extensions applied to the new
/// context.
fn context_create(c: &mut Ctx, h: u32, arg: u64) -> R {
    let w = read_u32s::<4>(c, arg).ok_or(err::INVALID_PARAMETER)?;
    let flags = w[1];
    if flags & !3 != 0 {
        return Err(err::INVALID_PARAMETER);
    }
    let mut params = Vec::new();
    if flags & CTX_CREATE_USE_EXTENSIONS != 0 {
        let mut next = u64_at(&w, 2);
        while next != 0 {
            if params.len() > 64 {
                return Err(err::INVALID_PARAMETER);
            }
            // i915_user_extension (32 bytes: next, name, flags, rsvd[4]),
            // then drm_i915_gem_context_param (ctx_id, size, param, value).
            let e = read_u32s::<14>(c, next).ok_or(err::INVALID_PARAMETER)?;
            if e[2] != CTX_EXT_SETPARAM {
                return Err(err::NOT_SUPPORTED);
            }
            params.push((e[9], u64_at(&e, 10), u64_at(&e, 12)));
            next = u64_at(&e, 0);
        }
    }
    let vm = params.iter().find(|p| p.1 == CTX_PARAM_VM).map_or(0, |p| p.2 as u32);
    let mut engines = None;
    for &(size, param, value) in &params {
        if param == CTX_PARAM_ENGINES {
            engines = Some(check_engines(c, size, value)?);
        }
    }
    let id = new_context(h, vm)?;
    if let Some(n) = engines {
        set_engines(h, id, n)?;
    }
    for &(_, param, value) in &params {
        if param == CTX_PARAM_VM || param == CTX_PARAM_ENGINES {
            continue;
        }
        if let Err(e) = set_ctx_param(h, id, param, value) {
            let _ = destroy_context(h, id);
            return Err(e);
        }
    }
    put_u32(c, arg, id)
}

fn destroy_context(h: u32, id: u32) -> R {
    let ctx = with(h, |cl| cl.ctxs.remove(&id).ok_or(err::INVALID_HANDLE))?;
    let _ = igfx::wait_for(ctx.last, WAIT_MS);
    let _ = igfx::context_destroy(ctx.hw);
    for x in ctx.extra {
        let _ = igfx::context_destroy(x);
    }
    Ok(())
}

fn context_destroy(c: &mut Ctx, h: u32, arg: u64) -> R {
    let w = read_u32s::<1>(c, arg).ok_or(err::INVALID_PARAMETER)?;
    if w[0] == 0 {
        return Err(err::INVALID_HANDLE);
    }
    destroy_context(h, w[0])
}

fn context_getparam(c: &mut Ctx, h: u32, arg: u64) -> R {
    let w = read_u32s::<6>(c, arg).ok_or(err::INVALID_PARAMETER)?;
    let (_, vm) = context(h, w[0])?;
    let v = match u64_at(&w, 2) {
        CTX_PARAM_GTT_SIZE => 1 << igfx::VA_BITS,
        CTX_PARAM_VM => vm as u64,
        CTX_PARAM_BAN_PERIOD | CTX_PARAM_NO_ERROR_CAPTURE | CTX_PARAM_PRIORITY | CTX_PARAM_RECOVERABLE => 0,
        CTX_PARAM_BANNABLE | CTX_PARAM_PERSISTENCE => 1,
        CTX_PARAM_SSEU | CTX_PARAM_ENGINES => return Err(err::NOT_SUPPORTED),
        _ => return Err(err::INVALID_PARAMETER),
    };
    put_u32(c, arg + 4, 0)?;
    put_u64(c, arg + 16, v)
}

fn context_setparam(c: &mut Ctx, h: u32, arg: u64) -> R {
    let w = read_u32s::<6>(c, arg).ok_or(err::INVALID_PARAMETER)?;
    context(h, w[0])?;
    let (param, value) = (u64_at(&w, 2), u64_at(&w, 4));
    if param == CTX_PARAM_ENGINES {
        let n = check_engines(c, w[1], value)?;
        return set_engines(h, w[0], n);
    }
    set_ctx_param(h, w[0], param, value)
}

/// GET_RESET_STATS: resets since boot; `batch_active` is 1 for a context
/// that was banned for hanging the GPU.
fn reset_stats(c: &mut Ctx, h: u32, arg: u64) -> R {
    let w = read_u32s::<2>(c, arg).ok_or(err::INVALID_PARAMETER)?;
    let (hw, _) = context(h, w[0])?;
    let extra = with(h, |cl| Ok(cl.ctxs.get(&w[0]).map(|c| c.extra.clone()).unwrap_or_default()))?;
    let banned = core::iter::once(hw).chain(extra).any(|x| igfx::context_banned(x).unwrap_or(false));
    put_u32(c, arg + 8, igfx::resets())?;
    put_u32(c, arg + 12, banned as u32)?;
    put_u32(c, arg + 16, 0)
}

/// REG_READ: the render engine's timestamp (0x2358, with or without the
/// 8-byte flag) is the only register programs may read.
fn reg_read(c: &mut Ctx, arg: u64) -> R {
    let w = read_u32s::<2>(c, arg).ok_or(err::INVALID_PARAMETER)?;
    let reg = u64_at(&w, 0) & !1;
    if reg != RENDER_TIMESTAMP {
        return Err(err::ACCESS_DENIED);
    }
    put_u64(c, arg + 8, igfx::timestamp().ok_or(err::NOT_SUPPORTED)?)
}

/// drm_i915_query_topology_info for the GPU: slices, subslices per slice
/// and EUs per subslice, as masks.
fn topology_info() -> Vec<u8> {
    let Some(i) = igfx::info() else { return Vec::new() };
    const SLICES: u16 = 3;
    const SUBSLICES: u16 = 4;
    const EUS: u16 = 8;
    let ss_stride = SUBSLICES.div_ceil(8);
    let eu_stride = EUS.div_ceil(8);
    let ss_offset = SLICES.div_ceil(8);
    let eu_offset = ss_offset + SLICES * ss_stride;
    let mut v = Vec::new();
    for x in [0, SLICES, SUBSLICES, EUS, ss_offset, ss_stride, eu_offset, eu_stride] {
        v.extend_from_slice(&x.to_le_bytes());
    }
    v.push(i.slice_mask);
    for s in 0..SLICES {
        v.push(if i.slice_mask & 1 << s != 0 { i.subslice_mask } else { 0 });
    }
    for s in 0..SLICES as usize {
        for ss in 0..SUBSLICES as usize {
            v.push(i.eu_mask[s][ss]);
        }
    }
    v
}

/// drm_i915_query_engine_info: the render engine alone.
fn engine_info() -> Vec<u8> {
    let mut v = alloc::vec![0u8; 16 + 56];
    v[0] = 1;
    // engine {class 0, instance 0}, flags HAS_LOGICAL_INSTANCE, logical 0.
    v[16 + 8] = 1;
    v
}

/// QUERY: each item's `length` 0 asks for the size; too small a length or
/// an unknown query gets a negative `length` (Linux's -EINVAL).
fn query(c: &mut Ctx, arg: u64) -> R {
    let w = read_u32s::<4>(c, arg).ok_or(err::INVALID_PARAMETER)?;
    let (n, items) = (w[0], u64_at(&w, 2));
    if w[1] != 0 || n > 64 {
        return Err(err::INVALID_PARAMETER);
    }
    for k in 0..n as u64 {
        let at = items + k * 24;
        let it = read_u32s::<6>(c, at).ok_or(err::INVALID_PARAMETER)?;
        let (id, len, flags, data) = (u64_at(&it, 0), it[2] as i32, it[3], u64_at(&it, 4));
        let blob = match id {
            QUERY_TOPOLOGY_INFO if flags == 0 => Some(topology_info()),
            QUERY_ENGINE_INFO if flags == 0 => Some(engine_info()),
            _ => None,
        };
        let out: i32 = match blob {
            None => -22,
            Some(b) if len == 0 => b.len() as i32,
            Some(b) if (len as usize) < b.len() => -22,
            Some(b) => {
                if !c.uwrite(data, &b) {
                    return Err(err::INVALID_PARAMETER);
                }
                b.len() as i32
            }
        };
        put_u32(c, at + 8, out as u32)?;
    }
    Ok(())
}

fn vm_create(c: &mut Ctx, h: u32, arg: u64) -> R {
    let w = read_u32s::<4>(c, arg).ok_or(err::INVALID_PARAMETER)?;
    if u64_at(&w, 0) != 0 || w[2] != 0 {
        return Err(err::NOT_SUPPORTED);
    }
    let space = Space::new().ok_or(err::NOT_ENOUGH_MEMORY)?;
    let id = with(h, |cl| {
        let id = cl.next_vm;
        cl.next_vm += 1;
        cl.spaces.insert(id, space);
        Ok(id)
    })?;
    put_u32(c, arg + 12, id)
}

fn vm_destroy(c: &mut Ctx, h: u32, arg: u64) -> R {
    let w = read_u32s::<4>(c, arg).ok_or(err::INVALID_PARAMETER)?;
    let id = w[3];
    with(h, |cl| {
        if id == 0 || cl.ctxs.values().any(|c| c.vm == id) {
            return Err(err::INVALID_PARAMETER);
        }
        cl.spaces.remove(&id).map(|_| ()).ok_or(err::INVALID_HANDLE)
    })
}

fn canonical(va: u64) -> u64 {
    ((va << 16) as i64 >> 16) as u64
}

/// Bind `handle` at `va` in address space `vm`, first moving it from
/// where it was and putting out of the way anything bound over the range
/// (once the GPU is done with them).
fn place(h: u32, vm: u32, handle: u32, va: u64) -> R {
    let (space, bo, was, others, cache) = with(h, |cl| {
        let b = cl.bos.get(&handle).ok_or(err::INVALID_HANDLE)?;
        let (bo, cache) = (b.gpu.clone(), if b.uncached { Cache::Uncached } else { Cache::Cached });
        let sp = cl.spaces.get(&vm).ok_or(err::INVALID_HANDLE)?;
        let was = sp.at.get(&handle).copied();
        let others: Vec<u64> = sp.vm.overlapping(va, bo.size()).into_iter().filter(|&a| Some(a) != was).collect();
        Ok((sp.vm.clone(), bo, was, others, cache))
    })?;
    if was == Some(va) {
        return Ok(());
    }
    // Moving or evicting waits for the GPU (it may still be using them).
    if was.is_some() || !others.is_empty() {
        ST_PLACE_WAITS.fetch_add(1, Ordering::Relaxed);
        let _ = igfx::wait_for(igfx::last_seqno_submitted(), WAIT_MS);
    }
    if let Some(old) = was {
        space.unbind(old);
    }
    with(h, |cl| {
        let sp = cl.spaces.get_mut(&vm).ok_or(err::INVALID_HANDLE)?;
        sp.at.remove(&handle);
        for a in &others {
            sp.vm.unbind(*a);
            sp.at.retain(|_, v| v != a);
        }
        Ok(())
    })?;
    space.bind(va, &bo, cache).map_err(|e| match e {
        igfx::Error::NoMemory => err::NOT_ENOUGH_MEMORY,
        _ => err::INVALID_PARAMETER,
    })?;
    with(h, |cl| {
        if let Some(sp) = cl.spaces.get_mut(&vm) {
            sp.at.insert(handle, va);
        }
        Ok(())
    })
}

/// The fences an EXECBUFFER2 names: (syncobj, flags, point).
fn read_fences(c: &Ctx, flags: u64, cliprects: u64, num: u32) -> Result<Vec<(u32, u32, u64)>, u32> {
    let mut v = Vec::new();
    if flags & EXEC_FENCE_ARRAY != 0 {
        if num > MAX_SYNCOBJS {
            return Err(err::INVALID_PARAMETER);
        }
        let b = if num > 0 { c.uread_vec(cliprects, num * 8).ok_or(err::INVALID_PARAMETER)? } else { Vec::new() };
        for e in b.chunks_exact(8) {
            let u = |i: usize| u32::from_le_bytes(e[i..i + 4].try_into().unwrap());
            v.push((u(0), u(4), 0));
        }
    } else if flags & EXEC_USE_EXTENSIONS != 0 {
        let mut next = cliprects;
        let mut hops = 0;
        while next != 0 {
            hops += 1;
            if hops > 16 {
                return Err(err::INVALID_PARAMETER);
            }
            // i915_user_extension (32 bytes), then fence_count, handles_ptr,
            // values_ptr.
            let e = read_u32s::<14>(c, next).ok_or(err::INVALID_PARAMETER)?;
            if e[2] != EXT_TIMELINE_FENCES {
                return Err(err::NOT_SUPPORTED);
            }
            let (count, handles, values) = (u64_at(&e, 8), u64_at(&e, 10), u64_at(&e, 12));
            if count > MAX_SYNCOBJS as u64 {
                return Err(err::INVALID_PARAMETER);
            }
            let n = count as u32;
            if n > 0 {
                let hb = c.uread_vec(handles, n * 8).ok_or(err::INVALID_PARAMETER)?;
                let vb = if values != 0 { Some(c.uread_vec(values, n * 8).ok_or(err::INVALID_PARAMETER)?) } else { None };
                for i in 0..n as usize {
                    let hv = u32::from_le_bytes(hb[i * 8..i * 8 + 4].try_into().unwrap());
                    let fl = u32::from_le_bytes(hb[i * 8 + 4..i * 8 + 8].try_into().unwrap());
                    let p = vb.as_ref().map_or(0, |b| u64::from_le_bytes(b[i * 8..i * 8 + 8].try_into().unwrap()));
                    v.push((hv, fl, p));
                }
            }
            next = u64_at(&e, 0);
        }
    }
    if v.iter().any(|f| f.1 & !(FENCE_WAIT | FENCE_SIGNAL) != 0) {
        return Err(err::INVALID_PARAMETER);
    }
    Ok(v)
}

/// GEM_EXECBUFFER2 (drm_i915_gem_execbuffer2, drm_i915_gem_exec_object2):
/// each object is bound where it is softpinned, where it was, or at an
/// address the kernel picks (written back to `offset`); the batch (the
/// last object, or the first with BATCH_FIRST) runs from
/// `batch_start_offset` in context `rsvd1`. In-fences are waited for
/// first; out-fences are reached when the request is done.
fn execbuffer2(c: &mut Ctx, h: u32, arg: u64) -> R {
    let w = read_u32s::<16>(c, arg).ok_or(err::INVALID_PARAMETER)?;
    let (objs, count, start, num_fences, fences_ptr, flags, ctx_id) =
        (u64_at(&w, 0), w[2], w[3], w[7], u64_at(&w, 8), u64_at(&w, 10), u64_at(&w, 12) as u32);
    if flags & (EXEC_FENCE_IN | EXEC_FENCE_OUT | EXEC_FENCE_SUBMIT) != 0 {
        return Err(err::NOT_SUPPORTED);
    }
    if flags & !EXEC_KNOWN != 0 || count == 0 || count > MAX_OBJECTS {
        return Err(err::INVALID_PARAMETER);
    }
    let fences = read_fences(c, flags, fences_ptr, num_fences)?;
    let raw = c.uread_vec(objs, count * 56).ok_or(err::INVALID_PARAMETER)?;
    let (hw, vm) = engine_context(h, ctx_id, (flags & EXEC_RING_MASK) as u32)?;
    if igfx::context_banned(hw) == Some(true) {
        return Err(err::INVALID_ACCESS);
    }
    struct Obj {
        handle: u32,
        offset: u64,
        flags: u64,
        align: u64,
        pad: u64,
    }
    let mut list = Vec::with_capacity(count as usize);
    for e in raw.chunks_exact(56) {
        let u32_ = |i: usize| u32::from_le_bytes(e[i..i + 4].try_into().unwrap());
        let u64_ = |i: usize| u64::from_le_bytes(e[i..i + 8].try_into().unwrap());
        if u32_(4) != 0 {
            return Err(err::NOT_SUPPORTED); // relocations
        }
        list.push(Obj { handle: u32_(0), align: u64_(16).max(PAGE), offset: u64_(24), flags: u64_(32), pad: u64_(40) });
    }
    let t_place = crate::arch::rdtsc();
    // Where each goes.
    let mut addrs = Vec::with_capacity(list.len());
    for o in &list {
        let va = if o.flags & OBJ_PINNED != 0 {
            let va = o.offset & VA_MASK;
            if va % PAGE != 0 {
                return Err(err::INVALID_PARAMETER);
            }
            va
        } else {
            with(h, |cl| {
                let size = cl.bos.get(&o.handle).ok_or(err::INVALID_HANDLE)?.gpu.size();
                let size = if o.flags & OBJ_PAD_TO_SIZE != 0 { size.max(o.pad) } else { size };
                let sp = cl.spaces.get_mut(&vm).ok_or(err::INVALID_HANDLE)?;
                if let Some(&va) = sp.at.get(&o.handle) {
                    return Ok(va);
                }
                let va = sp.next.next_multiple_of(o.align.next_power_of_two());
                sp.next = va + size.next_multiple_of(PAGE);
                if sp.next > 1 << igfx::VA_BITS {
                    return Err(err::NOT_ENOUGH_MEMORY);
                }
                Ok(va)
            })?
        };
        place(h, vm, o.handle, va)?;
        addrs.push(va);
    }
    for (i, o) in list.iter().enumerate() {
        if o.flags & OBJ_PINNED == 0 && canonical(addrs[i]) != o.offset {
            put_u64(c, objs + i as u64 * 56 + 24, canonical(addrs[i]))?;
        }
    }
    let t_fences = crate::arch::rdtsc();
    ST_PLACE.fetch_add(t_fences.wrapping_sub(t_place), Ordering::Relaxed);
    // In-fences.
    let waits: Vec<(u32, u64)> = fences.iter().filter(|f| f.1 & FENCE_WAIT != 0).map(|f| (f.0, f.2.max(1))).collect();
    if !waits.is_empty() && !wait_syncobjs(h, &waits, true, WAIT_MS)? {
        return Err(err::TIMEOUT);
    }
    let batch = if flags & EXEC_BATCH_FIRST != 0 { 0 } else { list.len() - 1 };
    let va = addrs[batch] + start as u64;
    let t_submit = crate::arch::rdtsc();
    ST_FENCES.fetch_add(t_submit.wrapping_sub(t_fences), Ordering::Relaxed);
    let seqno = igfx::submit_to(hw, &igfx::bb_start(va)).map_err(|e| match e {
        igfx::Error::Banned => err::INVALID_ACCESS,
        igfx::Error::NoMemory => err::NOT_ENOUGH_MEMORY,
        _ => err::NOT_SUPPORTED,
    })?;
    ST_SUBMIT.fetch_add(crate::arch::rdtsc().wrapping_sub(t_submit), Ordering::Relaxed);
    with(h, |cl| {
        if let Some(cx) = cl.ctxs.get_mut(&ctx_id) {
            cx.last = seqno;
        }
        for o in &list {
            if let Some(b) = cl.bos.get_mut(&o.handle) {
                b.last = seqno;
            }
        }
        for f in fences.iter().filter(|f| f.1 & FENCE_SIGNAL != 0) {
            if let Some(so) = cl.syncobjs.get_mut(&f.0) {
                // A binary sync object (point 0) gets this request as its
                // new payload, as Linux replaces a syncobj's fence; a
                // timeline one gets another point.
                if f.2 == 0 {
                    *so = Syncobj { value: 0, pending: alloc::vec![(seqno, 1)] };
                } else {
                    so.pending.push((seqno, f.2));
                }
            }
        }
        Ok(())
    })
}

// ---- Sync objects: the same requests and structures as gpu.rs's ----

fn syncobj_create(c: &mut Ctx, h: u32, arg: u64) -> R {
    let w = read_u32s::<2>(c, arg).ok_or(err::INVALID_PARAMETER)?;
    let handle = with(h, |cl| {
        if cl.syncobjs.len() >= 1 << 16 {
            return Err(err::NOT_ENOUGH_MEMORY);
        }
        let n = cl.next_syncobj;
        cl.next_syncobj += 1;
        cl.syncobjs.insert(n, Syncobj { value: (w[1] & SYNCOBJ_CREATE_SIGNALED != 0) as u64, pending: Vec::new() });
        Ok(n)
    })?;
    put_u32(c, arg, handle)
}

fn syncobj_destroy(c: &mut Ctx, h: u32, arg: u64) -> R {
    let w = read_u32s::<1>(c, arg).ok_or(err::INVALID_PARAMETER)?;
    with(h, |cl| cl.syncobjs.remove(&w[0]).map(|_| ()).ok_or(err::INVALID_HANDLE))
}

pub(super) fn read_handles_points(c: &Ctx, handles: u64, points: u64, count: u32) -> Result<Vec<(u32, u64)>, u32> {
    if count == 0 || count > MAX_SYNCOBJS {
        return Err(err::INVALID_PARAMETER);
    }
    let hs = c.uread_vec(handles, count * 4).ok_or(err::INVALID_PARAMETER)?;
    let ps = if points != 0 { Some(c.uread_vec(points, count * 8).ok_or(err::INVALID_PARAMETER)?) } else { None };
    Ok((0..count as usize)
        .map(|i| {
            let h = u32::from_le_bytes(hs[i * 4..i * 4 + 4].try_into().unwrap());
            let p = ps.as_ref().map_or(1, |p| u64::from_le_bytes(p[i * 8..i * 8 + 8].try_into().unwrap()));
            (h, p)
        })
        .collect())
}

fn syncobj_signal(c: &mut Ctx, h: u32, arg: u64) -> R {
    let w = read_u32s::<6>(c, arg).ok_or(err::INVALID_PARAMETER)?;
    let list = read_handles_points(c, u64_at(&w, 0), u64_at(&w, 2), w[4])?;
    with(h, |cl| {
        if list.iter().any(|(sh, _)| !cl.syncobjs.contains_key(sh)) {
            return Err(err::INVALID_HANDLE);
        }
        for (sh, p) in &list {
            let so = cl.syncobjs.get_mut(sh).unwrap();
            so.value = so.value.max(*p);
        }
        Ok(())
    })
}

/// Wait up to `ms` (u64::MAX: forever) until the syncobjs reach their
/// points (all, or any). Points signalled from the CPU by another thread
/// are seen within a few milliseconds.
fn wait_syncobjs(h: u32, list: &[(u32, u64)], all: bool, ms: u64) -> Result<bool, u32> {
    let start = crate::irq::uptime_ms();
    loop {
        let (done, pending) = with(h, |cl| {
            let mut reached = 0;
            let mut pending = None;
            for &(sh, p) in list {
                let so = cl.syncobjs.get_mut(&sh).ok_or(err::INVALID_HANDLE)?;
                if so.value() >= p {
                    reached += 1;
                } else if let Some(&(seqno, _)) = so.pending.iter().find(|e| e.1 >= p) {
                    pending = Some(seqno);
                }
            }
            Ok((if all { reached == list.len() } else { reached > 0 }, pending))
        })?;
        if done {
            return Ok(true);
        }
        let spent = crate::irq::uptime_ms().saturating_sub(start);
        if spent >= ms {
            return Ok(false);
        }
        let slice = (ms - spent).min(5);
        match pending {
            Some(seqno) => {
                let _ = igfx::wait_for(seqno, slice);
            }
            None => crate::task::sched::sleep_ms(slice),
        }
    }
}

fn syncobj_wait(c: &mut Ctx, h: u32, arg: u64) -> R {
    let w = read_u32s::<8>(c, arg).ok_or(err::INVALID_PARAMETER)?;
    let list = read_handles_points(c, u64_at(&w, 0), u64_at(&w, 2), w[4])?;
    let all = w[5] & SYNCOBJ_WAIT_ALL != 0;
    let ms = if w[6] == u32::MAX { u64::MAX } else { w[6] as u64 };
    if !wait_syncobjs(h, &list, all, ms)? {
        return Err(err::TIMEOUT);
    }
    let first = with(h, |cl| {
        Ok(list.iter().position(|&(sh, p)| cl.syncobjs.get_mut(&sh).is_some_and(|so| so.value() >= p)).unwrap_or(0) as u32)
    })?;
    put_u32(c, arg + 28, first)
}

fn syncobj_query(c: &mut Ctx, h: u32, arg: u64) -> R {
    let w = read_u32s::<6>(c, arg).ok_or(err::INVALID_PARAMETER)?;
    let (handles, points, count) = (u64_at(&w, 0), u64_at(&w, 2), w[4]);
    if points == 0 {
        return Err(err::INVALID_PARAMETER);
    }
    let list = read_handles_points(c, handles, 0, count)?;
    let values = with(h, |cl| {
        let mut v = Vec::with_capacity(list.len() * 8);
        for (sh, _) in &list {
            let so = cl.syncobjs.get_mut(sh).ok_or(err::INVALID_HANDLE)?;
            v.extend_from_slice(&so.value().to_le_bytes());
        }
        Ok(v)
    })?;
    if c.uwrite(points, &values) { Ok(()) } else { Err(err::INVALID_PARAMETER) }
}

fn syncobj_reset(c: &mut Ctx, h: u32, arg: u64) -> R {
    let w = read_u32s::<6>(c, arg).ok_or(err::INVALID_PARAMETER)?;
    let list = read_handles_points(c, u64_at(&w, 0), 0, w[4])?;
    with(h, |cl| {
        for (sh, _) in &list {
            *cl.syncobjs.get_mut(sh).ok_or(err::INVALID_HANDLE)? = Syncobj::default();
        }
        Ok(())
    })
}
