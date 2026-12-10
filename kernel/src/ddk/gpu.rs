//! Intel's render engine through the 3D class (`ddk::gpu3d`, DDK 2.0;
//! DDK 1.5's GPU class before): the kernel's view of `IGFX.KMD`
//! (`modules/igfx`) behind the i915 interface (`api::gpu_i915`), with the
//! names the built-in driver had. Buffer objects stay the kernel's: an
//! address space here remembers what is bound where (keeping the pages
//! alive) and hands the driver only the physical pages.

use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

use rs2_ddk::{GpuInfo, GPU3D_INTEL as INTEL};

use super::gpu3d;
use crate::sync::SpinLock;

/// Bits of GPU virtual address in an address space (a 4-level PPGTT).
pub const VA_BITS: u32 = 48;
const PAGE: u64 = 4096;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Error {
    NoGpu,
    /// The engine did not go idle to take the request.
    Stuck,
    /// The request did not finish in time; the engine was reset.
    Hang,
    /// The context hung the GPU before and takes no more requests.
    Banned,
    NoContext,
    NoMemory,
    /// More commands than one request takes.
    TooBig,
    /// Binding: not page aligned, or past the address space.
    BadAddress,
    /// Binding: overlaps something bound.
    Busy,
}

impl Error {
    fn from_code(e: i32) -> Error {
        match e {
            rs2_ddk::GPU_E_STUCK => Error::Stuck,
            rs2_ddk::GPU_E_HANG => Error::Hang,
            rs2_ddk::GPU_E_BANNED => Error::Banned,
            rs2_ddk::GPU_E_NO_CONTEXT => Error::NoContext,
            rs2_ddk::GPU_E_NO_MEMORY => Error::NoMemory,
            rs2_ddk::GPU_E_TOO_BIG => Error::TooBig,
            rs2_ddk::GPU_E_BAD_ADDRESS => Error::BadAddress,
            rs2_ddk::GPU_E_BUSY => Error::Busy,
            _ => Error::NoGpu,
        }
    }
}

fn result(e: i32) -> Result<(), Error> {
    if e == 0 { Ok(()) } else { Err(Error::from_code(e)) }
}

/// Whether the 3D GPU is Intel's.
pub fn present() -> bool {
    gpu3d::kind() == Some(INTEL)
}

/// What the GPU is.
pub fn info() -> Option<GpuInfo> {
    gpu3d::query_as::<GpuInfo>(INTEL, rs2_ddk::GPU3D_Q_INTEL_INFO, 0)
}

/// Whether frames can be shown on the display in place of the
/// framebuffer ([`flip`]).
pub fn can_flip() -> bool {
    present() && gpu3d::flags() & rs2_ddk::GPU3D_F_FLIP != 0
}

/// The engine's timing and clocks since the last call.
pub fn take_stats() -> String {
    if present() { gpu3d::stats() } else { String::new() }
}

pub fn rps_pin(on: bool) {
    let _ = gpu3d::control(INTEL, 0, rs2_ddk::GPU3D_C_RPS_PIN, on as u64, &mut []);
}

/// Whether request `seqno` is done (true without a GPU).
pub fn done(seqno: u32) -> bool {
    !present() || gpu3d::fence_done(seqno as u64)
}

/// Wait up to `ms` (u64::MAX: forever) for request `seqno`: Ok(true) when
/// done, Ok(false) when the time ran out.
pub fn wait_for(seqno: u32, ms: u64) -> Result<bool, Error> {
    if !present() {
        return Err(Error::NoGpu);
    }
    gpu3d::fence_wait(seqno as u64, ms).map_err(Error::from_code)
}

/// The last request done.
pub fn last_seqno() -> u32 {
    if present() { gpu3d::last_fence(false) as u32 } else { 0 }
}

/// The last request submitted.
pub fn last_seqno_submitted() -> u32 {
    if present() { gpu3d::last_fence(true) as u32 } else { 0 }
}

pub fn resets() -> u32 {
    gpu3d::query_as::<u32>(INTEL, rs2_ddk::GPU3D_Q_RESETS, 0).unwrap_or(0)
}

/// The render engine's timestamp counter.
pub fn timestamp() -> Option<u64> {
    gpu3d::query_as::<u64>(INTEL, rs2_ddk::GPU3D_Q_TIMESTAMP, 0)
}

/// The commands that run a batch buffer at `va` in the context's address
/// space, unprivileged (Gen8+'s MI_BATCH_BUFFER_START, as i915's
/// gen8_emit_bb_start, between arbitration on and off).
pub fn bb_start(va: u64) -> [u32; 6] {
    const MI_ARB_ON_OFF: u32 = 0x08 << 23;
    const MI_ARB_ENABLE: u32 = 1;
    const MI_BATCH_BUFFER_START: u32 = 0x31 << 23 | 1;
    const MI_BB_PPGTT: u32 = 1 << 8;
    [MI_ARB_ON_OFF | MI_ARB_ENABLE, MI_BATCH_BUFFER_START | MI_BB_PPGTT, va as u32, (va >> 32) as u32, MI_ARB_ON_OFF, 0]
}

/// Queue `body` in context `ctx`; its sequence number.
pub fn submit_to(ctx: u32, body: &[u32]) -> Result<u32, Error> {
    let bytes = unsafe { core::slice::from_raw_parts(body.as_ptr() as *const u8, body.len() * 4) };
    gpu3d::submit(INTEL, 0, Some(ctx as u64), None, bytes).map(|s| s as u32).map_err(Error::from_code)
}

/// Each context's address space: kept (with what is bound in it) until
/// the context is destroyed, as its requests may still use it.
static CONTEXT_VMS: SpinLock<BTreeMap<u32, Arc<Vm>>> = SpinLock::new(BTreeMap::new());

/// A context whose batches run in `vm`.
pub fn context_create(vm: Arc<Vm>) -> Result<u32, Error> {
    let id = gpu3d::create(INTEL, vm.epoch, rs2_ddk::GPU3D_O_CONTEXT, gpu3d::bytes_of(&vm.handle), &[]).map_err(Error::from_code)? as u32;
    CONTEXT_VMS.lock().insert(id, vm);
    Ok(id)
}

/// Destroy context `ctx` once its requests are done.
pub fn context_destroy(ctx: u32) -> Result<(), Error> {
    let r = gpu3d::destroy(INTEL, 0, rs2_ddk::GPU3D_O_CONTEXT, ctx as u64).map_err(Error::from_code);
    if r.is_ok() {
        let vm = CONTEXT_VMS.lock().remove(&ctx);
        drop(vm);
    }
    r
}

/// Whether context `ctx` was banned for hanging the GPU.
pub fn context_banned(ctx: u32) -> Option<bool> {
    let mut b = 0u32;
    gpu3d::control(INTEL, 0, rs2_ddk::GPU3D_C_CONTEXT_BANNED, ctx as u64, gpu3d::bytes_of_mut(&mut b)).ok()?;
    Some(b != 0)
}

/// Map pages for the display engine to read; their GPU address.
pub fn map_scanout(pages: &[u64]) -> Option<u32> {
    gpu3d::scanout_map(pages).map(|a| a as u32)
}

/// Undo [`map_scanout`]; the display must no longer read them.
pub fn unmap_scanout(gpu: u32, pages: usize) {
    gpu3d::scanout_unmap(gpu as u64, pages)
}

/// Page flip: show the frame at `gpu` in place of the framebuffer.
pub fn flip(gpu: u32, stride: u32, w: u32, h: u32) -> bool {
    gpu3d::flip(gpu as u64, stride, w, h)
}

/// Wait until the display no longer shows the `bytes` from `gpu` (a
/// buffer object going); PM repaints if a frame of it was on the screen.
pub fn release(gpu: u32, bytes: u64) {
    gpu3d::release(gpu as u64, bytes)
}

/// Page flips so far.
pub fn flips() -> u64 {
    gpu3d::flips()
}

/// How a binding is cached.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Cache {
    /// Write-back in the LLC: ordinary objects.
    Cached,
    Uncached,
}

impl Cache {
    fn code(self) -> u32 {
        match self {
            Cache::Cached => rs2_ddk::GPU_CACHE_CACHED,
            Cache::Uncached => rs2_ddk::GPU_CACHE_UNCACHED,
        }
    }
}

/// Pages of memory the GPU sees, kept alive by their owner (a program's
/// shared-memory object) while a binding or the kernel holds this.
pub struct Bo {
    pages: Vec<u64>,
    _owner: Arc<dyn core::any::Any + Send + Sync>,
}

impl Bo {
    /// `pages` belonging to `owner`, which this keeps.
    pub fn wrap(pages: Vec<u64>, owner: Arc<dyn core::any::Any + Send + Sync>) -> Arc<Bo> {
        Arc::new(Bo { pages, _owner: owner })
    }

    pub fn pages(&self) -> usize {
        self.pages.len()
    }

    pub fn size(&self) -> u64 {
        self.pages.len() as u64 * PAGE
    }

    pub fn phys(&self, page: usize) -> u64 {
        self.pages[page]
    }

    pub fn page_list(&self) -> &[u64] {
        &self.pages
    }
}

/// An address space: the driver's, and what the kernel bound in it
/// (holding each object until it is unbound).
pub struct Vm {
    handle: u64,
    /// The registration that made it (it frees it; nothing if that one
    /// has gone).
    epoch: u32,
    binds: SpinLock<BTreeMap<u64, Arc<Bo>>>,
}

impl Vm {
    pub fn new() -> Option<Arc<Vm>> {
        if !present() {
            return None;
        }
        let epoch = gpu3d::generation();
        let handle = gpu3d::create(INTEL, epoch, rs2_ddk::GPU3D_O_VM, &[], &[]).ok()?;
        (handle != 0).then(|| Arc::new(Vm { handle, epoch, binds: SpinLock::new(BTreeMap::new()) }))
    }

    /// Bind all of `bo` at `va`. The GPU sees it from the next request.
    pub fn bind(&self, va: u64, bo: &Arc<Bo>, cache: Cache) -> Result<(), Error> {
        let size = bo.size();
        if va % PAGE != 0 || va.checked_add(size).is_none_or(|end| end > 1 << VA_BITS) {
            return Err(Error::BadAddress);
        }
        let mut b = self.binds.lock();
        if let Some((&at, o)) = b.range(..va + size).next_back() {
            if at + o.size() > va {
                return Err(Error::Busy);
            }
        }
        let pages = bo.page_list();
        let mut arg = rs2_ddk::Gpu3dBind { va, pages: pages.as_ptr(), n: pages.len(), cache: cache.code(), _reserved: 0 };
        gpu3d::control(INTEL, self.epoch, rs2_ddk::GPU3D_C_VM_BIND, self.handle, gpu3d::bytes_of_mut(&mut arg)).map_err(Error::from_code)?;
        b.insert(va, bo.clone());
        Ok(())
    }

    /// Unbind what was bound at `va`; the GPU stops seeing it from the
    /// next request, so the caller keeps the object until any request
    /// using it is done.
    pub fn unbind(&self, va: u64) -> Option<Arc<Bo>> {
        let mut b = self.binds.lock();
        let bo = b.remove(&va)?;
        let mut at = va;
        let _ = gpu3d::control(INTEL, self.epoch, rs2_ddk::GPU3D_C_VM_UNBIND, self.handle, gpu3d::bytes_of_mut(&mut at));
        Some(bo)
    }

    /// The starts of the bindings that overlap `va`..`va + size`.
    pub fn overlapping(&self, va: u64, size: u64) -> Vec<u64> {
        let b = self.binds.lock();
        let mut v: Vec<u64> = b.range(va..va.saturating_add(size)).map(|(&a, _)| a).collect();
        if let Some((&a, o)) = b.range(..va).next_back() {
            if a + o.size() > va {
                v.insert(0, a);
            }
        }
        v
    }
}

impl Drop for Vm {
    fn drop(&mut self) {
        // The driver's tables go with it (contexts made on it hold their
        // own reference); the objects bound go with `binds`.
        let _ = gpu3d::destroy(INTEL, self.epoch, rs2_ddk::GPU3D_O_VM, self.handle);
    }
}
