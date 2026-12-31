//! RS2API 710-712 on an NVIDIA GPU with a GSP (docs/NVIDIA.md, stage 5):
//! the three calls with Linux's nouveau requests, so that Mesa's NVK sits
//! on them as on `drmIoctl`. `NVGPU.KMD` does the work, behind the 3D
//! class (`ddk::gpu3d`).
//!
//! A handle is an open DRM file: one address space, whose addresses the
//! program chooses (`VM_BIND`), its buffer objects, channels and sync
//! objects. The structures are Linux's (`nouveau_drm.h`, `nvif/ioctl.h`):
//!
//! | Request | Structure | Does |
//! |---|---|---|
//! | 0x00 GETPARAM | drm_nouveau_getparam | |
//! | 0x02 CHANNEL_ALLOC, 0x03 CHANNEL_FREE | drm_nouveau_channel_alloc, _free | the graphics engine's, or a copy engine's alone |
//! | 0x07 NVIF | nvif_ioctl_v0 | what the card is; the classes of a channel. A channel has all its objects from the start, so making one only checks |
//! | 0x10 VM_INIT | drm_nouveau_vm_init | checks that the kernel's part is where it is here |
//! | 0x11 VM_BIND | drm_nouveau_vm_bind | done when the call returns, after what it has to wait for |
//! | 0x12 EXEC | drm_nouveau_exec | waits here for other channels' work |
//! | 0x40 GEM_NEW, 0x44 GEM_INFO | drm_nouveau_gem_new, _info | |
//! | 0x41 GEM_PUSHBUF | drm_nouveau_gem_pushbuf | without pushes only: was the channel stopped? |
//! | 0x42 GEM_CPU_PREP, 0x43 GEM_CPU_FINI | | nothing: work is waited for with sync objects |
//! | 0x80 GEM_CLOSE | drm_gem_close | |
//! | 0x81 SCREEN_BO, 0x82 GEM_OPEN | | an object over PM's back buffer, as gpu_i915.rs's |
//! | 0x84 SCANOUT | ULONG handle, width, height, stride | page flip, as gpu_i915.rs's; the frame must be done |
//! | 0x85 GEM_MAP | { u64 map_handle in, u64 address out } | rs2's: the object in the caller's memory |
//! | 0x86 PCI_INFO | ULONG[4] out | rs2's: device << 16 \| vendor, subsystem << 16 \| its vendor, revision, bus << 16 \| device << 8 \| function |
//! | 0x90-0x95 | | sync objects, as gpu_i915.rs's |
//!
//! Memory a program maps is always system memory, which the card reads and
//! writes over the bus: there is no window on video memory for programs.
//! Not here: relocations, sharing memory between processes, video engines,
//! zcull's description (GET_ZCULL_INFO fails, which NVK knows). Errors are
//! OS/2's.

use alloc::collections::BTreeMap;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, Ordering};

use nvhw::spans::Spans;
use rs2_ddk::{NvidiaBind, NvidiaContext, NvidiaInfo, NvidiaPush, GPU3D_NVIDIA as NVIDIA};

use super::gpu_i915::{put_u32, put_u64, read_handles_points, read_u32s, u64_at, R};
use super::{err, Ctx};
use crate::ddk::gpu3d;
use crate::sync::{Mutex, SpinLock};
use crate::vm::{self, pag, PageState, SegKind, SharedMem};

/// NVIDIA's handles start here, after Intel's.
pub const HANDLE_BASE: u32 = 0x6000_0000;

const GETPARAM: u32 = 0x00;
const CHANNEL_ALLOC: u32 = 0x02;
const CHANNEL_FREE: u32 = 0x03;
const NVIF: u32 = 0x07;
const VM_INIT: u32 = 0x10;
const VM_BIND: u32 = 0x11;
const EXEC: u32 = 0x12;
const GEM_NEW: u32 = 0x40;
const GEM_PUSHBUF: u32 = 0x41;
const GEM_CPU_PREP: u32 = 0x42;
const GEM_CPU_FINI: u32 = 0x43;
const GEM_INFO: u32 = 0x44;
const GEM_CLOSE: u32 = 0x80;
const SCREEN_BO: u32 = 0x81;
const GEM_OPEN: u32 = 0x82;
const SCANOUT: u32 = 0x84;
const GEM_MAP: u32 = 0x85;
const PCI_INFO: u32 = 0x86;
const SYNCOBJ_CREATE: u32 = 0x90;
const SYNCOBJ_DESTROY: u32 = 0x91;
const SYNCOBJ_SIGNAL: u32 = 0x92;
const SYNCOBJ_WAIT: u32 = 0x93;
const SYNCOBJ_QUERY: u32 = 0x94;
const SYNCOBJ_RESET: u32 = 0x95;

const DOMAIN_VRAM: u32 = 1 << 1;
const DOMAIN_GART: u32 = 1 << 2;
const DOMAIN_MAPPABLE: u32 = 1 << 3;
const BIND_SPARSE: u32 = 1 << 8;
const SYNC_TYPE: u32 = 15;
const SYNC_TIMELINE: u32 = 1;

const PAGE: u64 = 4096;
/// System memory in one object, and all objects of a handle.
const MOST_SYSTEM: u64 = 512 << 20;
const MOST_OBJECTS: usize = 1 << 16;
const MOST_BINDS: u32 = 4096;
const MOST_SYNCS: u32 = 1024;
/// What NVK is told of the window on video memory: how much memory it
/// offers as "the card's, and the program's to see". It is system memory.
const WINDOW: u64 = 256 << 20;
/// How long work may wait for other work before it starts.
const WAIT_MS: u64 = 60_000;
/// ERROR_DEV_NOT_EXIST, Linux's ENODEV: the channel was stopped, or the
/// card is gone.
const GONE: u32 = 55;

enum Memory {
    /// The driver's object, of the driver's generation.
    Video(u64, u32),
    /// Its pages, and the object that owns them.
    System(Vec<u64>, Arc<SharedMem>),
    /// PM's back buffer, which programs have no address for.
    Screen(Vec<u64>, #[allow(dead_code)] Arc<SharedMem>),
}

struct Bo {
    memory: Memory,
    size: u64,
    tile_mode: u32,
    tile_flags: u32,
    /// It was on the display ([`scanout`]).
    scanned: AtomicBool,
}

impl Drop for Bo {
    fn drop(&mut self) {
        if let Memory::Video(id, epoch) = self.memory {
            if *self.scanned.get_mut() && gpu3d::generation() == epoch {
                gpu3d::release(id, self.size);
            }
            let _ = gpu3d::destroy(NVIDIA, epoch, rs2_ddk::GPU3D_O_VIDEO, id);
        }
    }
}

/// The address space. What is mapped stays allocated, also when the
/// program has closed its handle.
struct Space {
    id: u64,
    epoch: u32,
    spans: Mutex<Map>,
}

#[derive(Default)]
struct Map {
    memory: Spans<Arc<Bo>>,
    /// Where nothing is mapped, nothing is an error.
    sparse: Spans<()>,
}

impl Drop for Space {
    fn drop(&mut self) {
        if gpu3d::destroy(NVIDIA, self.epoch, rs2_ddk::GPU3D_O_VM, self.id).is_err() && gpu3d::generation() == self.epoch {
            // The card may still see the memory.
            core::mem::forget(core::mem::take(&mut self.spans.lock().memory));
        }
    }
}

struct Channel {
    /// The driver's.
    id: u64,
    copy: bool,
}

#[derive(Default)]
struct Syncobj {
    value: u64,
    /// (fence, point): the point is reached when the fence is done.
    pending: Vec<(u64, u64)>,
}

impl Syncobj {
    fn value(&mut self) -> u64 {
        let v = &mut self.value;
        self.pending.retain(|&(fence, point)| {
            let done = gpu3d::fence_done(fence);
            if done {
                *v = (*v).max(point);
            }
            !done
        });
        self.value
    }
}

struct Client {
    pid: u32,
    epoch: u32,
    space: Arc<Space>,
    bos: BTreeMap<u32, (Arc<Bo>, bool)>,
    channels: BTreeMap<u32, Channel>,
    syncobjs: BTreeMap<u32, Syncobj>,
    /// SCREEN_BO's: bytes a row, rows; its name; the object.
    screen: Option<((u32, u32), u32, Arc<Bo>)>,
    next: u32,
    /// Frames of its shown by [`scanout`].
    flips: u32,
}

impl Client {
    /// A new name for an object of any kind.
    fn name(&mut self) -> u32 {
        self.next += 1;
        self.next
    }
}

struct State {
    clients: BTreeMap<u32, Client>,
    next_handle: u32,
}

static STATE: SpinLock<State> = SpinLock::new(State { clients: BTreeMap::new(), next_handle: HANDLE_BASE });

fn error(e: i32) -> u32 {
    match e {
        rs2_ddk::GPU_E_NO_MEMORY => err::NOT_ENOUGH_MEMORY,
        rs2_ddk::GPU_E_BAD_ADDRESS | rs2_ddk::GPU_E_TOO_BIG => err::INVALID_PARAMETER,
        rs2_ddk::GPU_E_NO_CONTEXT => err::INVALID_HANDLE,
        rs2_ddk::GPU_E_NOT_SUPPORTED => err::NOT_SUPPORTED,
        rs2_ddk::GPU_E_NO_GPU | rs2_ddk::GPU_E_BANNED | rs2_ddk::GPU_E_HANG | rs2_ddk::GPU_E_STUCK => GONE,
        _ => err::INVALID_ACCESS,
    }
}

fn info() -> Result<NvidiaInfo, u32> {
    let b = gpu3d::query(NVIDIA, rs2_ddk::GPU3D_Q_NVIDIA_INFO, 0).ok_or(GONE)?;
    if b.len() < core::mem::size_of::<NvidiaInfo>() {
        return Err(err::NOT_SUPPORTED);
    }
    // SAFETY: plain numbers, as many bytes as it has.
    Ok(unsafe { core::ptr::read_unaligned(b.as_ptr().cast()) })
}

pub fn is_handle(h: u32) -> bool {
    h >= HANDLE_BASE
}

/// Whether `h` is a handle of process `pid`.
pub fn owns(h: u32, pid: u32) -> bool {
    STATE.lock().clients.get(&h).is_some_and(|cl| cl.pid == pid)
}

/// Rs2GpuOpen(PULONG phgpu).
pub fn open(c: &mut Ctx) -> u32 {
    let epoch = gpu3d::generation();
    let id = match gpu3d::create(NVIDIA, epoch, rs2_ddk::GPU3D_O_VM, &[], &[]) {
        Ok(id) => id,
        Err(e) => return error(e),
    };
    let space = Arc::new(Space { id, epoch, spans: Mutex::new(Map::default()) });
    let h = {
        let mut s = STATE.lock();
        let h = s.next_handle;
        s.next_handle += 1;
        let client = Client { pid: c.process.pid, epoch, space, bos: BTreeMap::new(), channels: BTreeMap::new(), syncobjs: BTreeMap::new(), screen: None, next: 0, flips: 0 };
        s.clients.insert(h, client);
        h
    };
    if c.uwrite_u32(c.uptr(0), h) {
        return 0;
    }
    let cl = STATE.lock().clients.remove(&h);
    release(cl);
    err::INVALID_PARAMETER
}

/// Rs2GpuClose(ULONG hgpu).
pub fn close(c: &mut Ctx) -> u32 {
    let cl = {
        let mut s = STATE.lock();
        match s.clients.get(&c.arg(0)) {
            Some(cl) if cl.pid == c.process.pid => s.clients.remove(&c.arg(0)),
            _ => return err::INVALID_HANDLE,
        }
    };
    for (bo, mapped) in cl.iter().flat_map(|cl| cl.bos.values()) {
        if let (true, Memory::System(_, mem)) = (*mapped, &bo.memory) {
            let _ = c.space().free(mem.base);
        }
    }
    release(cl);
    0
}

/// Everything a client had: its channels first, then the address space,
/// then the memory.
fn release(cl: Option<Client>) {
    let Some(cl) = cl else { return };
    if cl.flips != 0 {
        crate::println!("nouveau: pid {}: {} page flips", cl.pid, cl.flips);
    }
    for ch in cl.channels.values() {
        let _ = gpu3d::destroy(NVIDIA, cl.epoch, rs2_ddk::GPU3D_O_CONTEXT, ch.id);
    }
    let Client { space, bos, screen, .. } = cl;
    drop(space);
    drop((bos, screen));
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

fn with<T>(h: u32, f: impl FnOnce(&mut Client) -> Result<T, u32>) -> Result<T, u32> {
    let mut s = STATE.lock();
    f(s.clients.get_mut(&h).ok_or(err::INVALID_HANDLE)?)
}

/// Rs2GpuIoctl(ULONG hgpu, ULONG request, PVOID arg).
pub fn ioctl(c: &mut Ctx) -> u32 {
    let (h, req, arg) = (c.arg(0), c.arg(1), c.uptr(2));
    let epoch = match STATE.lock().clients.get(&h) {
        Some(cl) if cl.pid == c.process.pid => cl.epoch,
        _ => return err::INVALID_HANDLE,
    };
    // What a client of an earlier driver has means nothing to this one;
    // it can still give it back.
    if epoch != gpu3d::generation() && !matches!(req, CHANNEL_FREE | GEM_CLOSE | SYNCOBJ_DESTROY | SYNCOBJ_WAIT | SYNCOBJ_QUERY) {
        return GONE;
    }
    let r = match req {
        GETPARAM => getparam(c, arg),
        CHANNEL_ALLOC => channel_alloc(c, h, arg),
        CHANNEL_FREE => channel_free(c, h, arg),
        NVIF => nvif(c, h, arg),
        VM_INIT => vm_init(c, arg),
        VM_BIND => vm_bind(c, h, arg),
        EXEC => exec(c, h, arg),
        GEM_NEW => gem_new(c, h, arg),
        GEM_PUSHBUF => pushbuf(c, h, arg),
        GEM_CPU_PREP | GEM_CPU_FINI => gem_known(c, h, arg),
        GEM_INFO => gem_info(c, h, arg),
        GEM_CLOSE => gem_close(c, h, arg),
        SCREEN_BO => screen_bo(c, h, arg),
        GEM_OPEN => gem_open(c, h, arg),
        SCANOUT => scanout(c, h, arg),
        GEM_MAP => gem_map(c, h, arg),
        PCI_INFO => pci_info(c, arg),
        SYNCOBJ_CREATE => syncobj_create(c, h, arg),
        SYNCOBJ_DESTROY => syncobj_destroy(c, h, arg),
        SYNCOBJ_SIGNAL => syncobj_signal(c, h, arg),
        SYNCOBJ_WAIT => syncobj_wait(c, h, arg),
        SYNCOBJ_QUERY => syncobj_query(c, h, arg),
        SYNCOBJ_RESET => syncobj_reset(c, h, arg),
        _ => Err(err::INVALID_FUNCTION),
    };
    r.err().unwrap_or(0)
}

fn getparam(c: &mut Ctx, arg: u64) -> R {
    let w = read_u32s::<4>(c, arg).ok_or(err::INVALID_PARAMETER)?;
    let i = info()?;
    let number = |what| gpu3d::query_as::<u64>(NVIDIA, what, 0).ok_or(GONE);
    let v = match u64_at(&w, 0) {
        3 => i.vendor.into(),
        4 => i.device.into(),
        5 => 3, // PCI Express
        6 | 8 => i.usable,
        11 => i.chipset.into(),
        13 => u64::from(i.gpcs | i.tpcs << 8),
        14 => number(rs2_ddk::GPU3D_Q_TIMESTAMP)?,
        17 => i.most_pushes.into(),
        18 => WINDOW,
        19 => number(rs2_ddk::GPU3D_Q_NVIDIA_USED)?,
        20 => 1, // the kind is the mapping's, not the object's
        _ => return Err(err::INVALID_PARAMETER),
    };
    put_u64(c, arg + 8, v)
}

fn pci_info(c: &mut Ctx, arg: u64) -> R {
    let i = info()?;
    let v = [
        u32::from(i.device) << 16 | u32::from(i.vendor),
        u32::from(i.subsystem) << 16 | u32::from(i.subvendor),
        i.revision,
        (i.bdf >> 8) << 16 | (i.bdf >> 3 & 31) << 8 | i.bdf & 7,
    ];
    v.iter().enumerate().try_for_each(|(n, &v)| put_u32(c, arg + n as u64 * 4, v))
}

// ---- Channels ----

fn channel_alloc(c: &mut Ctx, h: u32, arg: u64) -> R {
    const GRAPHICS: u32 = 1;
    const COPY: u32 = 0x30;
    let w = read_u32s::<2>(c, arg).ok_or(err::INVALID_PARAMETER)?;
    let engine = match w[1] {
        GRAPHICS => rs2_ddk::NVIDIA_CONTEXT_GRAPHICS,
        COPY => rs2_ddk::NVIDIA_CONTEXT_COPY,
        _ => return Err(err::NOT_SUPPORTED),
    };
    let space = with(h, |cl| Ok(cl.space.clone()))?;
    let d = NvidiaContext { vm: space.id, engine, _reserved: 0 };
    let id = gpu3d::create(NVIDIA, space.epoch, rs2_ddk::GPU3D_O_CONTEXT, gpu3d::bytes_of(&d), &[]).map_err(|e| match e {
        // All channels are taken: Linux's ENOSPC.
        rs2_ddk::GPU_E_BUSY => err::DISK_FULL,
        e => error(e),
    })?;
    let name = with(h, |cl| {
        let n = cl.name();
        cl.channels.insert(n, Channel { id, copy: engine == rs2_ddk::NVIDIA_CONTEXT_COPY });
        Ok(n)
    })
    .inspect_err(|_| {
        let _ = gpu3d::destroy(NVIDIA, space.epoch, rs2_ddk::GPU3D_O_CONTEXT, id);
    })?;
    put_u32(c, arg + 8, name)?;
    put_u32(c, arg + 12, DOMAIN_GART)
}

fn channel_free(c: &mut Ctx, h: u32, arg: u64) -> R {
    let w = read_u32s::<1>(c, arg).ok_or(err::INVALID_PARAMETER)?;
    let (id, epoch) = with(h, |cl| Ok((cl.channels.remove(&w[0]).ok_or(err::INVALID_HANDLE)?.id, cl.epoch)))?;
    // An error here is in the driver's log; the program's channel is gone.
    let _ = gpu3d::destroy(NVIDIA, epoch, rs2_ddk::GPU3D_O_CONTEXT, id);
    Ok(())
}

fn alive(epoch: u32, id: u64) -> R {
    let mut stopped = [0; 4];
    gpu3d::control(NVIDIA, epoch, rs2_ddk::GPU3D_C_CONTEXT_BANNED, id, &mut stopped).map_err(error)?;
    if stopped == [0; 4] { Ok(()) } else { Err(GONE) }
}

/// GEM_PUSHBUF as NVK uses it: did the channel's work go wrong?
fn pushbuf(c: &mut Ctx, h: u32, arg: u64) -> R {
    let w = read_u32s::<10>(c, arg).ok_or(err::INVALID_PARAMETER)?;
    if w[5] != 0 {
        return Err(err::NOT_SUPPORTED);
    }
    let (id, epoch) = with(h, |cl| Ok((cl.channels.get(&w[0]).ok_or(err::INVALID_HANDLE)?.id, cl.epoch)))?;
    alive(epoch, id)
}

/// NVIF, nouveau's tree of objects: the device's description, and which
/// classes a channel has.
fn nvif(c: &mut Ctx, h: u32, arg: u64) -> R {
    const SCLASS: u32 = 1;
    const NEW: u32 = 2;
    const DEL: u32 = 3;
    const MTHD: u32 = 4;
    const CHANNEL: u32 = 0xff;
    let w = read_u32s::<8>(c, arg).ok_or(err::INVALID_PARAMETER)?;
    // Version, type; owner, route; then the token: the channel's name.
    let (version, kind, route, token) = (w[0] & 0xff, w[0] >> 8 & 0xff, w[1] >> 24, w[2]);
    if version != 0 {
        return Err(err::NOT_SUPPORTED);
    }
    let data = arg + 24;
    let classes = |i: &NvidiaInfo| {
        let copy = with(h, |cl| Ok(cl.channels.get(&token).ok_or(err::INVALID_HANDLE)?.copy))?;
        let all = if copy { &i.copy[..] } else { &i.graphics[..] };
        Ok::<Vec<u32>, u32>(all.iter().copied().filter(|&c| c != 0).collect())
    };
    match (kind, route) {
        (SCLASS, CHANNEL) => {
            let all = classes(&info()?)?;
            let room = (w[6] >> 8 & 0xff) as usize;
            for (n, &class) in all.iter().take(room).enumerate() {
                put_u32(c, data + 8 + n as u64 * 8, class)?;
                put_u32(c, data + 12 + n as u64 * 8, 0)?;
            }
            put_u32(c, data, w[6] & !0xff00 | (all.len() as u32) << 8)
        }
        (NEW, CHANNEL) => {
            let n = read_u32s::<8>(c, data).ok_or(err::INVALID_PARAMETER)?;
            if classes(&info()?)?.contains(&n[7]) { Ok(()) } else { Err(err::NOT_SUPPORTED) }
        }
        (NEW, _) | (DEL, _) => Ok(()),
        // NV_DEVICE_V0_INFO.
        (MTHD, 0) if w[6] >> 8 & 0xff == 0 => {
            const PCI_EXPRESS: u8 = 3;
            let i = info()?;
            let mut d = [0u8; 104];
            d[1] = PCI_EXPRESS;
            d[2..4].copy_from_slice(&(i.chipset as u16).to_le_bytes());
            d[4] = i.revision as u8;
            d[8..16].copy_from_slice(&i.memory.to_le_bytes());
            d[16..24].copy_from_slice(&i.usable.to_le_bytes());
            d[24..40].copy_from_slice(&i.chip);
            d[40..104].copy_from_slice(&i.name);
            if c.uwrite(data + 8, &d) { Ok(()) } else { Err(err::INVALID_PARAMETER) }
        }
        _ => Err(err::NOT_SUPPORTED),
    }
}

// ---- Memory ----

fn gem_new(c: &mut Ctx, h: u32, arg: u64) -> R {
    let w = read_u32s::<12>(c, arg).ok_or(err::INVALID_PARAMETER)?;
    let (domain, tile_mode, tile_flags) = (w[1], w[8], w[9]);
    if domain & (DOMAIN_VRAM | DOMAIN_GART) == 0 {
        return Err(err::INVALID_PARAMETER);
    }
    let size = u64_at(&w, 2).max(1).checked_next_multiple_of(PAGE).ok_or(err::INVALID_PARAMETER)?;
    let (epoch, count) = with(h, |cl| Ok((cl.epoch, cl.bos.len())))?;
    if count >= MOST_OBJECTS {
        return Err(err::NOT_ENOUGH_MEMORY);
    }
    let video = if domain & DOMAIN_VRAM != 0 && domain & DOMAIN_MAPPABLE == 0 {
        match gpu3d::create(NVIDIA, epoch, rs2_ddk::GPU3D_O_VIDEO, &size.to_le_bytes(), &[]) {
            Ok(id) => Some(Memory::Video(id, epoch)),
            // It may be system memory too.
            Err(rs2_ddk::GPU_E_NO_MEMORY) if domain & DOMAIN_GART != 0 => None,
            Err(e) => return Err(error(e)),
        }
    } else {
        None
    };
    let memory = match video {
        Some(v) => v,
        None => system(size)?,
    };
    let bo = Arc::new(Bo { memory, size, tile_mode, tile_flags, scanned: AtomicBool::new(false) });
    let name = with(h, |cl| {
        let n = cl.name();
        cl.bos.insert(n, (bo.clone(), false));
        Ok(n)
    })?;
    tell(c, arg, name, &bo)
}

/// Fill in drm_nouveau_gem_info.
fn tell(c: &mut Ctx, arg: u64, name: u32, bo: &Bo) -> R {
    put_u32(c, arg, name)?;
    put_u32(c, arg + 4, if matches!(bo.memory, Memory::Video(..)) { DOMAIN_VRAM } else { DOMAIN_GART | DOMAIN_MAPPABLE })?;
    put_u64(c, arg + 8, bo.size)?;
    put_u64(c, arg + 16, 0)?;
    put_u64(c, arg + 24, name.into())?;
    put_u32(c, arg + 32, bo.tile_mode)?;
    put_u32(c, arg + 36, bo.tile_flags)
}

/// Pages of system memory, which a program can see.
fn system(size: u64) -> Result<Memory, u32> {
    if size > MOST_SYSTEM || size / PAGE * 2 > crate::mm::phys::free_count() {
        return Err(err::NOT_ENOUGH_MEMORY);
    }
    let mut frames = Vec::with_capacity((size / PAGE) as usize);
    let give_back = |f: Vec<u64>| f.into_iter().for_each(crate::mm::phys::free);
    for _ in 0..size / PAGE {
        match crate::mm::phys::alloc_user() {
            Some(f) => frames.push(f),
            None => {
                give_back(frames);
                return Err(err::NOT_ENOUGH_MEMORY);
            }
        }
    }
    let Some(base) = vm::reserve_shared_high(size as u32).or_else(|| vm::reserve_shared(size as u32, None)) else {
        give_back(frames);
        return Err(err::NOT_ENOUGH_MEMORY);
    };
    // From here the object owns the frames and the reservation.
    let mem = Arc::new(SharedMem {
        base,
        size: size as u32,
        name: None,
        flags: pag::READ | pag::WRITE,
        frames: SpinLock::new(frames.clone()),
        pages: SpinLock::new(alloc::vec![PageState::Committed; frames.len()]),
        device: false,
        arena: true,
    });
    Ok(Memory::System(frames, mem))
}

fn bo(h: u32, name: u32) -> Result<Arc<Bo>, u32> {
    with(h, |cl| cl.bos.get(&name).map(|b| b.0.clone()).ok_or(err::INVALID_HANDLE))
}

fn gem_known(c: &mut Ctx, h: u32, arg: u64) -> R {
    let w = read_u32s::<1>(c, arg).ok_or(err::INVALID_PARAMETER)?;
    bo(h, w[0]).map(|_| ())
}

fn gem_info(c: &mut Ctx, h: u32, arg: u64) -> R {
    let w = read_u32s::<1>(c, arg).ok_or(err::INVALID_PARAMETER)?;
    let b = bo(h, w[0])?;
    tell(c, arg, w[0], &b)
}

fn gem_map(c: &mut Ctx, h: u32, arg: u64) -> R {
    let w = read_u32s::<2>(c, arg).ok_or(err::INVALID_PARAMETER)?;
    let (mem, was) = with(h, |cl| {
        let (bo, mapped) = cl.bos.get_mut(&w[0]).ok_or(err::INVALID_HANDLE)?;
        let Memory::System(_, mem) = &bo.memory else { return Err(err::ACCESS_DENIED) };
        Ok((mem.clone(), core::mem::replace(mapped, true)))
    })?;
    let base = mem.base;
    if !was {
        c.space().map_shared(mem, pag::READ | pag::WRITE, SegKind::None);
    }
    put_u64(c, arg + 8, base.into())
}

fn gem_close(c: &mut Ctx, h: u32, arg: u64) -> R {
    let w = read_u32s::<1>(c, arg).ok_or(err::INVALID_PARAMETER)?;
    let (bo, mapped) = with(h, |cl| cl.bos.remove(&w[0]).ok_or(err::INVALID_HANDLE))?;
    if let (true, Memory::System(_, mem)) = (mapped, &bo.memory) {
        let _ = c.space().free(mem.base);
    }
    Ok(())
}

/// SCREEN_BO: an object over PM's back buffer, `stride` bytes a row,
/// `rows` rows. Whoever writes to it holds PMWIN's lock
/// (Rs2WinDirectBegin).
fn screen_bo(c: &mut Ctx, h: u32, arg: u64) -> R {
    let w = read_u32s::<4>(c, arg).ok_or(err::INVALID_PARAMETER)?;
    let key = (w[0], w[1]);
    let bytes = u64::from(key.0) * u64::from(key.1);
    let (phys, size, obj) = crate::display::back_buffer().ok_or(err::NOT_SUPPORTED)?;
    if bytes == 0 || key.0 % 4 != 0 || bytes > size || phys % PAGE != 0 {
        return Err(err::INVALID_PARAMETER);
    }
    let (name, len, _old) = with(h, |cl| {
        if let Some((k, name, bo)) = &cl.screen {
            if *k == key {
                return Ok((*name, bo.size, None));
            }
        }
        let pages: Vec<u64> = (phys..phys + bytes).step_by(PAGE as usize).collect();
        let size = pages.len() as u64 * PAGE;
        let bo = Arc::new(Bo { memory: Memory::Screen(pages, obj), size, tile_mode: 0, tile_flags: 0, scanned: AtomicBool::new(false) });
        let name = cl.name();
        Ok((name, size, cl.screen.replace((key, name, bo))))
    })?;
    put_u32(c, arg + 8, name)?;
    put_u64(c, arg + 16, len)
}

/// GEM_OPEN (drm_gem_open: name, handle out, size out): a handle for
/// SCREEN_BO's object.
fn gem_open(c: &mut Ctx, h: u32, arg: u64) -> R {
    let w = read_u32s::<1>(c, arg).ok_or(err::INVALID_PARAMETER)?;
    let (handle, size) = with(h, |cl| {
        let bo = match &cl.screen {
            Some((_, name, bo)) if *name == w[0] => bo.clone(),
            _ => return Err(err::INVALID_HANDLE),
        };
        let (n, size) = (cl.name(), bo.size);
        cl.bos.insert(n, (bo, false));
        Ok((n, size))
    })?;
    put_u32(c, arg + 4, handle)?;
    put_u64(c, arg + 8, size)
}

/// SCANOUT: the object's frame (linear XRGB, `width` x `height` the
/// display mode's) in place of PM's framebuffer, from the next refresh
/// on, once the frame before it is on the screen. For a full-screen
/// window, with PMWIN's lock held (Rs2WinDirectBegin). What drew the frame
/// must be done. NOT_SUPPORTED when it cannot be shown now;
/// INVALID_PARAMETER for a size of 0 says that the card runs the display.
fn scanout(c: &mut Ctx, h: u32, arg: u64) -> R {
    let [name, width, height, stride] = read_u32s::<4>(c, arg).ok_or(err::INVALID_PARAMETER)?;
    if gpu3d::kind() != Some(NVIDIA) || gpu3d::flags() & rs2_ddk::GPU3D_F_FLIP == 0 {
        return Err(err::NOT_SUPPORTED);
    }
    let b = bo(h, name)?;
    let row = width.checked_mul(4).ok_or(err::INVALID_PARAMETER)?;
    if width == 0 || height == 0 || stride % 64 != 0 || stride < row || u64::from(stride) * u64::from(height) > b.size {
        return Err(err::INVALID_PARAMETER);
    }
    let Memory::Video(id, epoch) = b.memory else { return Err(err::NOT_SUPPORTED) };
    if epoch != gpu3d::generation() || !crate::display::pm_shown() || crate::display::back_buffer().is_none() {
        return Err(err::NOT_SUPPORTED);
    }
    b.scanned.store(true, Ordering::Relaxed);
    if !gpu3d::flip(id, stride, width, height) {
        return Err(err::NOT_SUPPORTED);
    }
    with(h, |cl| {
        cl.flips += 1;
        Ok(())
    })
}

fn vm_init(c: &mut Ctx, arg: u64) -> R {
    let w = read_u32s::<4>(c, arg).ok_or(err::INVALID_PARAMETER)?;
    if u64_at(&w, 0) == rs2_ddk::NVIDIA_USER_END { Ok(()) } else { Err(err::NOT_SUPPORTED) }
}

struct Op {
    map: bool,
    sparse: bool,
    kind: u32,
    bo: Option<Arc<Bo>>,
    va: u64,
    offset: u64,
    len: u64,
}

fn vm_bind(c: &mut Ctx, h: u32, arg: u64) -> R {
    let w = read_u32s::<10>(c, arg).ok_or(err::INVALID_PARAMETER)?;
    let (count, waits, signals) = (w[0], w[2], w[3]);
    let waits = read_syncs(c, u64_at(&w, 4), waits)?;
    let signals = read_syncs(c, u64_at(&w, 6), signals)?;
    if count > MOST_BINDS {
        return Err(err::INVALID_PARAMETER);
    }
    let mut ops = Vec::with_capacity(count as usize);
    for n in 0..count {
        let o = read_u32s::<10>(c, u64_at(&w, 8) + u64::from(n) * 40).ok_or(err::INVALID_PARAMETER)?;
        let op = Op {
            map: match o[0] {
                0 => true,
                1 => false,
                _ => return Err(err::INVALID_PARAMETER),
            },
            sparse: o[1] & BIND_SPARSE != 0,
            kind: o[1] & 0xff,
            bo: if o[0] == 0 && o[2] != 0 { Some(bo(h, o[2])?) } else { None },
            va: u64_at(&o, 4),
            offset: u64_at(&o, 6),
            len: u64_at(&o, 8),
        };
        // Within the program's part, and within the object.
        let good = |at: u64, end: u64| (at | op.len) % PAGE == 0 && at.checked_add(op.len).is_some_and(|e| e <= end);
        if op.len == 0 || !good(op.va, rs2_ddk::NVIDIA_USER_END) || op.bo.as_ref().is_some_and(|b| !good(op.offset, b.size)) {
            return Err(err::INVALID_PARAMETER);
        }
        ops.push(op);
    }
    check_syncs(h, waits.iter().chain(&signals))?;
    wait_all(h, &waits, None)?;
    let space = with(h, |cl| Ok(cl.space.clone()))?;
    ops.iter().try_for_each(|op| bind(&space, op))?;
    signal(h, &signals, None)
}

fn bind(space: &Space, op: &Op) -> R {
    let mut m = space.spans.lock();
    let mut b = NvidiaBind { va: op.va, len: op.len, pages: core::ptr::null(), n: 0, video: 0, offset: op.offset, kind: op.kind, sparse: 0 };
    let ask = |b: &mut NvidiaBind| gpu3d::control(NVIDIA, space.epoch, rs2_ddk::GPU3D_C_NVIDIA_BIND, space.id, gpu3d::bytes_of_mut(b)).map_err(error);
    // Dropped at the end: when the card does not see it any more.
    let _old = match &op.bo {
        Some(bo) => {
            match &bo.memory {
                Memory::Video(id, _) => b.video = *id,
                Memory::System(pages, _) | Memory::Screen(pages, _) => {
                    let part = &pages[(op.offset / PAGE) as usize..((op.offset + op.len) / PAGE) as usize];
                    (b.pages, b.n, b.offset) = (part.as_ptr(), part.len(), 0);
                }
            }
            ask(&mut b)?;
            m.memory.put(op.va, op.len, bo.clone())
        }
        None => {
            if op.sparse && op.map {
                m.sparse.put(op.va, op.len, ());
            } else if op.sparse {
                m.sparse.cut(op.va, op.len);
            }
            // Where addresses without memory are allowed they stay so.
            for (va, len, sparse) in m.sparse.parts(op.va, op.len) {
                ask(&mut NvidiaBind { va, len, sparse: sparse.into(), ..b })?;
            }
            m.memory.cut(op.va, op.len)
        }
    };
    Ok(())
}

// ---- Work ----

fn exec(c: &mut Ctx, h: u32, arg: u64) -> R {
    let w = read_u32s::<10>(c, arg).ok_or(err::INVALID_PARAMETER)?;
    let (channel, pushes) = (w[0], w[1]);
    let waits = read_syncs(c, u64_at(&w, 4), w[2])?;
    let signals = read_syncs(c, u64_at(&w, 6), w[3])?;
    let (id, epoch) = with(h, |cl| Ok((cl.channels.get(&channel).ok_or(err::INVALID_HANDLE)?.id, cl.epoch)))?;
    alive(epoch, id)?;
    let mut list = Vec::new();
    if pushes != 0 {
        if pushes > info()?.most_pushes {
            return Err(err::INVALID_PARAMETER);
        }
        let b = c.uread_vec(u64_at(&w, 8), pushes * 16).ok_or(err::INVALID_PARAMETER)?;
        for p in b.chunks_exact(16) {
            let d = |at: usize| u32::from_le_bytes(p[at..at + 4].try_into().unwrap());
            let push = NvidiaPush { va: u64::from(d(0)) | u64::from(d(4)) << 32, len: d(8), flags: d(12) & rs2_ddk::NVIDIA_PUSH_NO_PREFETCH };
            if push.va % 4 != 0 || push.len % 4 != 0 || push.va.checked_add(push.len.into()).is_none_or(|e| e > rs2_ddk::NVIDIA_USER_END) {
                return Err(err::INVALID_PARAMETER);
            }
            list.push(push);
        }
    }
    check_syncs(h, waits.iter().chain(&signals))?;
    wait_all(h, &waits, Some(id))?;
    if list.is_empty() && signals.is_empty() {
        return Ok(());
    }
    // SAFETY: plain numbers without gaps.
    let bytes = unsafe { core::slice::from_raw_parts(list.as_ptr().cast::<u8>(), list.len() * 16) };
    let fence = gpu3d::submit(NVIDIA, epoch, Some(id), None, bytes).map_err(error)?;
    signal(h, &signals, Some(fence))
}

// ---- Sync objects: as gpu_i915.rs's, with the driver's fences ----

/// A sync object and its point; None: it has just one, "signalled".
type Sync = (u32, Option<u64>);

/// The drm_nouveau_syncs of a request.
fn read_syncs(c: &Ctx, at: u64, count: u32) -> Result<Vec<Sync>, u32> {
    if count > MOST_SYNCS {
        return Err(err::INVALID_PARAMETER);
    }
    (0..u64::from(count))
        .map(|n| {
            let s = read_u32s::<4>(c, at + n * 16).ok_or(err::INVALID_PARAMETER)?;
            match s[0] & SYNC_TYPE {
                0 => Ok((s[1], None)),
                SYNC_TIMELINE => Ok((s[1], Some(u64_at(&s, 2)))),
                _ => Err(err::INVALID_PARAMETER),
            }
        })
        .collect()
}

fn check_syncs<'a>(h: u32, mut all: impl Iterator<Item = &'a Sync>) -> R {
    with(h, |cl| if all.all(|s| cl.syncobjs.contains_key(&s.0)) { Ok(()) } else { Err(err::INVALID_HANDLE) })
}

/// Before work starts: wait for `list`, but not for what `channel` does
/// before it anyway.
fn wait_all(h: u32, list: &[Sync], channel: Option<u64>) -> R {
    let list: Vec<(u32, u64)> = list.iter().map(|s| (s.0, s.1.unwrap_or(1))).collect();
    if list.is_empty() || wait_syncobjs(h, &list, true, WAIT_MS, channel)? { Ok(()) } else { Err(err::TIMEOUT) }
}

/// `list` is reached when `fence` is done; None: now.
fn signal(h: u32, list: &[Sync], fence: Option<u64>) -> R {
    with(h, |cl| {
        for &(name, point) in list {
            let Some(so) = cl.syncobjs.get_mut(&name) else { continue };
            if point.is_none() {
                // What it was before does not count any more.
                *so = Syncobj::default();
            }
            let point = point.unwrap_or(1);
            match fence {
                Some(f) => so.pending.push((f, point)),
                None => so.value = so.value.max(point),
            }
        }
        Ok(())
    })?;
    gpu3d::wake_waiters();
    Ok(())
}

/// The channel a fence is of, as `NVGPU.KMD` numbers them.
fn channel_of(fence: u64) -> u64 {
    fence >> 40
}

/// Wait up to `ms` (u64::MAX: forever) until the sync objects reach their
/// points (all, or any). Work of `channel` counts as done.
fn wait_syncobjs(h: u32, list: &[(u32, u64)], all: bool, ms: u64, channel: Option<u64>) -> Result<bool, u32> {
    let start = crate::irq::uptime_ms();
    loop {
        let (done, pending) = with(h, |cl| {
            let mut reached = 0;
            let mut pending = None;
            for &(name, point) in list {
                let so = cl.syncobjs.get_mut(&name).ok_or(err::INVALID_HANDLE)?;
                if so.value() >= point {
                    reached += 1;
                } else if let Some(&(fence, _)) = so.pending.iter().find(|e| e.1 >= point) {
                    if channel == Some(channel_of(fence)) {
                        reached += 1;
                    } else {
                        pending = Some(fence);
                    }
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
            Some(fence) => {
                gpu3d::fence_wait(fence, slice).map_err(error)?;
            }
            None => crate::task::sched::sleep_ms(slice),
        }
    }
}

fn syncobj_create(c: &mut Ctx, h: u32, arg: u64) -> R {
    let w = read_u32s::<2>(c, arg).ok_or(err::INVALID_PARAMETER)?;
    let name = with(h, |cl| {
        if cl.syncobjs.len() >= MOST_OBJECTS {
            return Err(err::NOT_ENOUGH_MEMORY);
        }
        let n = cl.name();
        cl.syncobjs.insert(n, Syncobj { value: u64::from(w[1] & 1), pending: Vec::new() });
        Ok(n)
    })?;
    put_u32(c, arg, name)
}

fn syncobj_destroy(c: &mut Ctx, h: u32, arg: u64) -> R {
    let w = read_u32s::<1>(c, arg).ok_or(err::INVALID_PARAMETER)?;
    with(h, |cl| cl.syncobjs.remove(&w[0]).map(|_| ()).ok_or(err::INVALID_HANDLE))
}

fn syncobj_signal(c: &mut Ctx, h: u32, arg: u64) -> R {
    let w = read_u32s::<6>(c, arg).ok_or(err::INVALID_PARAMETER)?;
    let list: Vec<Sync> = read_handles_points(c, u64_at(&w, 0), u64_at(&w, 2), w[4])?.into_iter().map(|(n, p)| (n, Some(p))).collect();
    check_syncs(h, list.iter())?;
    signal(h, &list, None)
}

fn syncobj_wait(c: &mut Ctx, h: u32, arg: u64) -> R {
    let w = read_u32s::<8>(c, arg).ok_or(err::INVALID_PARAMETER)?;
    let list = read_handles_points(c, u64_at(&w, 0), u64_at(&w, 2), w[4])?;
    let ms = if w[6] == u32::MAX { u64::MAX } else { w[6].into() };
    if !wait_syncobjs(h, &list, w[5] & 1 != 0, ms, None)? {
        return Err(err::TIMEOUT);
    }
    let first = with(h, |cl| Ok(list.iter().position(|(n, p)| cl.syncobjs.get_mut(n).is_some_and(|so| so.value() >= *p)).unwrap_or(0)))?;
    put_u32(c, arg + 28, first as u32)
}

fn syncobj_query(c: &mut Ctx, h: u32, arg: u64) -> R {
    let w = read_u32s::<6>(c, arg).ok_or(err::INVALID_PARAMETER)?;
    let list = read_handles_points(c, u64_at(&w, 0), 0, w[4])?;
    let values = with(h, |cl| {
        let mut v = Vec::with_capacity(list.len() * 8);
        for (n, _) in &list {
            v.extend(cl.syncobjs.get_mut(n).ok_or(err::INVALID_HANDLE)?.value().to_le_bytes());
        }
        Ok(v)
    })?;
    if c.uwrite(u64_at(&w, 2), &values) { Ok(()) } else { Err(err::INVALID_PARAMETER) }
}

fn syncobj_reset(c: &mut Ctx, h: u32, arg: u64) -> R {
    let w = read_u32s::<6>(c, arg).ok_or(err::INVALID_PARAMETER)?;
    let list = read_handles_points(c, u64_at(&w, 0), 0, w[4])?;
    with(h, |cl| {
        list.iter().try_for_each(|(n, _)| cl.syncobjs.get_mut(n).map(|so| *so = Syncobj::default()).ok_or(err::INVALID_HANDLE))
    })
}
