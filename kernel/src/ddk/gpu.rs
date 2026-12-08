//! GPUs (DDK 1.5): a module's render engine behind the kernel's i915
//! interface (`api::gpu_i915`), and its page flipping for `display`.
//!
//! The Intel Gen9 driver is the module `IGFX.KMD` (`modules/igfx`); this
//! is the kernel's view of it, with the names the built-in driver had.
//! Buffer objects stay the kernel's: an address space here remembers what
//! is bound where (keeping the pages alive) and hands the driver only the
//! physical pages. Every call goes through the module's gate.

use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::ffi::c_void;

use rs2_ddk::{GpuInfo, GpuOps};

use crate::kmod::{gate_of, Gate};
use crate::sync::SpinLock;

/// Bits of GPU virtual address in an address space (a 4-level PPGTT).
pub const VA_BITS: u32 = 48;
const PAGE: u64 = 4096;

struct ModuleGpu {
    ops: GpuOps,
    ctx: usize,
    gate: Arc<Gate>,
}

static GPU: SpinLock<Option<ModuleGpu>> = SpinLock::new(None);

pub(super) unsafe fn register(ops: *const GpuOps, ctx: *mut c_void) -> bool {
    if ops.is_null() || unsafe { (*ops).size } < core::mem::size_of::<GpuOps>() {
        crate::println!("ddk: gpu_register: operations table missing or too small");
        return false;
    }
    let ops = unsafe { core::ptr::read(ops) };
    let Some(gate) = gate_of(ops.submit as usize) else {
        crate::println!("ddk: gpu_register: the table is not a module's");
        return false;
    };
    let mut g = GPU.lock();
    if g.is_some() {
        crate::println!("ddk: gpu_register: a GPU is registered already");
        return false;
    }
    *g = Some(ModuleGpu { ops, ctx: ctx as usize, gate });
    crate::println!("ddk: module GPU");
    true
}

pub(super) fn detach_owner(id: u32) {
    let mut g = GPU.lock();
    if g.as_ref().is_some_and(|m| m.gate.id == id) {
        *g = None;
        crate::println!("ddk: module GPU removed");
    }
}

/// Call `f` with the driver's table and context, inside its gate (not
/// holding the lock: the module may wait).
fn with<T>(f: impl FnOnce(&GpuOps, *mut c_void) -> T) -> Option<T> {
    let (ops, ctx, gate) = {
        let g = GPU.lock();
        let m = g.as_ref()?;
        (m.ops, m.ctx, m.gate.clone())
    };
    let _p = gate.enter()?;
    Some(f(&ops, ctx as *mut c_void))
}

/// [`with`] from the timer interrupt: nothing if the lock is busy.
fn try_with<T>(f: impl FnOnce(&GpuOps, *mut c_void) -> T) -> Option<T> {
    let g = GPU.try_lock()?;
    let m = g.as_ref()?;
    let _p = m.gate.enter()?;
    Some(f(&m.ops, m.ctx as *mut c_void))
}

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

/// Whether a module runs a GPU.
pub fn present() -> bool {
    GPU.lock().is_some()
}

/// What the GPU is.
pub fn info() -> Option<GpuInfo> {
    with(|o, c| {
        let mut i = GpuInfo::default();
        unsafe { (o.info)(c, &mut i) };
        i
    })
}

/// Whether frames can be shown on the display in place of the
/// framebuffer ([`flip`]).
pub fn can_flip() -> bool {
    info().is_some_and(|i| i.flags & rs2_ddk::GPU_FLIP != 0)
}

/// The engine's timing and clocks since the last call.
pub fn take_stats() -> String {
    with(|o, c| {
        let mut buf = alloc::vec![0u8; 1024];
        let n = unsafe { (o.stats)(c, buf.as_mut_ptr(), buf.len()) }.min(buf.len());
        String::from_utf8_lossy(&buf[..n]).into_owned()
    })
    .unwrap_or_default()
}

/// Timer tick (the boot processor).
pub fn tick() {
    if crate::smp::this().index() != 0 {
        return;
    }
    try_with(|o, c| {
        if let Some(f) = o.tick {
            unsafe { f(c) }
        }
    });
}

pub fn rps_pin(on: bool) {
    with(|o, c| unsafe { (o.rps_pin)(c, on) });
}

/// Whether request `seqno` is done (true without a GPU).
pub fn done(seqno: u32) -> bool {
    with(|o, c| unsafe { (o.done)(c, seqno) }).unwrap_or(true)
}

/// Wait up to `ms` (u64::MAX: forever) for request `seqno`: Ok(true) when
/// done, Ok(false) when the time ran out.
pub fn wait_for(seqno: u32, ms: u64) -> Result<bool, Error> {
    with(|o, c| {
        let mut d = false;
        result(unsafe { (o.wait)(c, seqno, ms, &mut d) }).map(|()| d)
    })
    .unwrap_or(Err(Error::NoGpu))
}

/// The last request done.
pub fn last_seqno() -> u32 {
    with(|o, c| unsafe { (o.last_seqno)(c, false) }).unwrap_or(0)
}

/// The last request submitted.
pub fn last_seqno_submitted() -> u32 {
    with(|o, c| unsafe { (o.last_seqno)(c, true) }).unwrap_or(0)
}

pub fn resets() -> u32 {
    with(|o, c| unsafe { (o.resets)(c) }).unwrap_or(0)
}

/// The render engine's timestamp counter.
pub fn timestamp() -> Option<u64> {
    with(|o, c| {
        let mut t = 0;
        unsafe { (o.timestamp)(c, &mut t) }.then_some(t)
    })
    .flatten()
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
    with(|o, c| {
        let mut s = 0;
        result(unsafe { (o.submit)(c, ctx, body.as_ptr(), body.len(), &mut s) }).map(|()| s)
    })
    .unwrap_or(Err(Error::NoGpu))
}

/// Each context's address space: kept (with what is bound in it) until
/// the context is destroyed, as its requests may still use it.
static CONTEXT_VMS: SpinLock<BTreeMap<u32, Arc<Vm>>> = SpinLock::new(BTreeMap::new());

/// A context whose batches run in `vm`.
pub fn context_create(vm: Arc<Vm>) -> Result<u32, Error> {
    let id = with(|o, c| {
        let mut id = 0;
        result(unsafe { (o.context_create)(c, vm.handle as *mut c_void, &mut id) }).map(|()| id)
    })
    .unwrap_or(Err(Error::NoGpu))?;
    CONTEXT_VMS.lock().insert(id, vm);
    Ok(id)
}

/// Destroy context `ctx` once its requests are done.
pub fn context_destroy(ctx: u32) -> Result<(), Error> {
    let r = with(|o, c| result(unsafe { (o.context_destroy)(c, ctx) })).unwrap_or(Err(Error::NoGpu));
    if r.is_ok() {
        let vm = CONTEXT_VMS.lock().remove(&ctx);
        drop(vm);
    }
    r
}

/// Whether context `ctx` was banned for hanging the GPU.
pub fn context_banned(ctx: u32) -> Option<bool> {
    match with(|o, c| unsafe { (o.context_banned)(c, ctx) })? {
        -1 => None,
        b => Some(b != 0),
    }
}

/// Map pages for the display engine to read; their GPU address.
pub fn map_scanout(pages: &[u64]) -> Option<u32> {
    with(|o, c| unsafe { (o.scanout_map)(c, pages.as_ptr(), pages.len()) }).filter(|&a| a != 0)
}

/// Undo [`map_scanout`]; the display must no longer read them.
pub fn unmap_scanout(gpu: u32, pages: usize) {
    with(|o, c| unsafe { (o.scanout_unmap)(c, gpu, pages) });
}

/// Page flip: show the frame at `gpu` in place of the framebuffer.
pub fn flip(gpu: u32, stride: u32, w: u32, h: u32) -> bool {
    with(|o, c| unsafe { (o.flip)(c, gpu, stride, w, h) }).unwrap_or(false)
}

/// The framebuffer back after [`flip`]; true if a frame was there.
pub fn end_flip() -> bool {
    with(|o, c| unsafe { (o.end_flip)(c, false) }).unwrap_or(false)
}

/// [`end_flip`] from the timer tick: nothing if the driver is busy.
pub fn try_end_flip() -> bool {
    try_with(|o, c| unsafe { (o.end_flip)(c, true) }).unwrap_or(false)
}

/// Wait until the display no longer shows the `bytes` from `gpu` (a
/// buffer object going); PM repaints if a frame of it was on the screen.
pub fn release(gpu: u32, bytes: u64) {
    if with(|o, c| unsafe { (o.flip_release)(c, gpu, bytes) }).unwrap_or(false) {
        crate::display::post_repaint();
    }
}

/// Page flips so far.
pub fn flips() -> u64 {
    with(|o, c| unsafe { (o.flips)(c) }).unwrap_or(0)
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
    handle: usize,
    /// The gate of the driver that made it (it frees it).
    gate: Arc<Gate>,
    ops: GpuOps,
    ctx: usize,
    binds: SpinLock<BTreeMap<u64, Arc<Bo>>>,
}

impl Vm {
    pub fn new() -> Option<Arc<Vm>> {
        let (ops, ctx, gate) = {
            let g = GPU.lock();
            let m = g.as_ref()?;
            (m.ops, m.ctx, m.gate.clone())
        };
        let handle = {
            let _p = gate.enter()?;
            unsafe { (ops.vm_create)(ctx as *mut c_void) as usize }
        };
        (handle != 0).then(|| Arc::new(Vm { handle, gate, ops, ctx, binds: SpinLock::new(BTreeMap::new()) }))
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
        let _p = self.gate.enter().ok_or(Error::NoGpu)?;
        let pages = bo.page_list();
        result(unsafe { (self.ops.vm_bind)(self.ctx as *mut c_void, self.handle as *mut c_void, va, pages.as_ptr(), pages.len(), cache.code()) })?;
        b.insert(va, bo.clone());
        Ok(())
    }

    /// Unbind what was bound at `va`; the GPU stops seeing it from the
    /// next request, so the caller keeps the object until any request
    /// using it is done.
    pub fn unbind(&self, va: u64) -> Option<Arc<Bo>> {
        let mut b = self.binds.lock();
        let bo = b.remove(&va)?;
        if let Some(_p) = self.gate.enter() {
            unsafe { (self.ops.vm_unbind)(self.ctx as *mut c_void, self.handle as *mut c_void, va) };
        }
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
        if let Some(_p) = self.gate.enter() {
            unsafe { (self.ops.vm_destroy)(self.ctx as *mut c_void, self.handle as *mut c_void) };
        }
    }
}
