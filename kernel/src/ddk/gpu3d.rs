//! 3D acceleration (DDK 2.0): the one class every 3D driver registers,
//! whatever the vendor: Intel's render engine (`IGFX.KMD`), VMware's
//! SVGA3D (`SVGA.KMD`), virtio-gpu's virgl (`VIOGPU.KMD`) and NVIDIA's
//! (`NVGPU.KMD`). One GPU at a time. The program interface (RS2API 710-712, `api::gpu`,
//! `api::gpu_i915`, `api::svga`) keeps handles, the programs' memory and
//! sync objects; the vendors' views of the class are `ddk::gpu` (Intel),
//! `ddk::svga3d` (VMware) and `ddk::virgl`.
//!
//! Each registration has its own generation ([`generation`]): what a
//! program made under an earlier one (the module was unloaded and loaded
//! again) means nothing to the device now and is never handed to it.
//!
//! Waiting for fences: a driver with GPU3D_F_FENCE_IRQ calls
//! `ddk_gpu3d_signal` whenever fences signal, which wakes the threads in
//! [`wait_change`]; without it they poll.

use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::ffi::c_void;
use core::sync::atomic::{AtomicU32, AtomicU64, Ordering};

use rs2_ddk::Gpu3dOps;

use crate::kmod::{gate_of, Gate};
use crate::sync::SpinLock;

struct Live {
    ops: Gpu3dOps,
    ctx: usize,
    gate: Arc<Gate>,
    epoch: u32,
}

static GPU: SpinLock<Option<Live>> = SpinLock::new(None);
static GEN: AtomicU32 = AtomicU32::new(0);

pub fn kind_name(kind: u32) -> &'static str {
    match kind {
        rs2_ddk::GPU3D_INTEL => "Intel",
        rs2_ddk::GPU3D_VMWARE => "VMware SVGA3D",
        rs2_ddk::GPU3D_VIRGL => "virgl",
        rs2_ddk::GPU3D_NVIDIA => "NVIDIA",
        _ => "?",
    }
}

pub(super) unsafe fn register(ops: *const Gpu3dOps, ctx: *mut c_void) -> bool {
    if ops.is_null() || unsafe { (*ops).size } < core::mem::size_of::<Gpu3dOps>() {
        crate::println!("ddk: gpu3d_register: operations table missing or too small");
        return false;
    }
    let ops = unsafe { core::ptr::read(ops) };
    let Some(gate) = gate_of(ops.submit as usize) else {
        crate::println!("ddk: gpu3d_register: the table is not a module's");
        return false;
    };
    if !(rs2_ddk::GPU3D_INTEL..=rs2_ddk::GPU3D_NVIDIA).contains(&ops.kind) {
        crate::println!("ddk: gpu3d_register: unknown kind {}", ops.kind);
        return false;
    }
    let mut g = GPU.lock();
    if let Some(l) = g.as_ref() {
        crate::println!("ddk: gpu3d_register: a {} GPU is registered already", kind_name(l.ops.kind));
        return false;
    }
    let epoch = GEN.fetch_add(1, Ordering::Relaxed) + 1;
    crate::println!("ddk: module 3D GPU, {} (generation {epoch})", kind_name(ops.kind));
    *g = Some(Live { ops, ctx: ctx as usize, gate, epoch });
    true
}

pub(super) fn detach_owner(id: u32) {
    let gone = {
        let mut g = GPU.lock();
        if g.as_ref().is_some_and(|l| l.gate.id == id) { g.take() } else { None }
    };
    if let Some(l) = gone {
        crate::println!("ddk: module 3D GPU ({}) removed", kind_name(l.ops.kind));
        // Waiters look again and find no GPU.
        wake_waiters();
    }
}

/// The registered GPU's kind (`GPU3D_*`), if any.
pub fn kind() -> Option<u32> {
    GPU.lock().as_ref().map(|l| l.ops.kind)
}

/// `GPU3D_F_*` of the registered GPU (0: none).
pub fn flags() -> u32 {
    GPU.lock().as_ref().map_or(0, |l| l.ops.flags)
}

/// The registered GPU's generation (0: none).
pub fn generation() -> u32 {
    GPU.lock().as_ref().map_or(0, |l| l.epoch)
}

/// Call `f` with the driver's table and context, inside its gate (not
/// holding the lock: the module may wait), if the GPU is of `kind` (0:
/// any) and generation `epoch` (0: any).
pub fn with<T>(kind: u32, epoch: u32, f: impl FnOnce(&Gpu3dOps, *mut c_void) -> T) -> Option<T> {
    let (ops, ctx, gate) = {
        let g = GPU.lock();
        let l = g.as_ref().filter(|l| (kind == 0 || l.ops.kind == kind) && (epoch == 0 || l.epoch == epoch))?;
        (l.ops, l.ctx, l.gate.clone())
    };
    let _p = gate.enter()?;
    Some(f(&ops, ctx as *mut c_void))
}

/// [`with`] from the timer interrupt: nothing if the lock is busy.
pub fn try_with<T>(f: impl FnOnce(&Gpu3dOps, *mut c_void) -> T) -> Option<T> {
    let g = GPU.try_lock()?;
    let l = g.as_ref()?;
    let _p = l.gate.enter()?;
    Some(f(&l.ops, l.ctx as *mut c_void))
}

/// The bytes of a `repr(C)` value, for descriptors and arguments.
pub fn bytes_of<T: Copy>(v: &T) -> &[u8] {
    unsafe { core::slice::from_raw_parts(v as *const T as *const u8, core::mem::size_of::<T>()) }
}

pub fn bytes_of_mut<T: Copy>(v: &mut T) -> &mut [u8] {
    unsafe { core::slice::from_raw_parts_mut(v as *mut T as *mut u8, core::mem::size_of::<T>()) }
}

/// Fact `what` (`GPU3D_Q_*`) of a GPU of `kind` (0: any).
pub fn query(kind: u32, what: u32, arg: u64) -> Option<Vec<u8>> {
    with(kind, 0, |o, c| {
        let mut buf = alloc::vec![0u8; 512];
        let n = unsafe { (o.query)(c, what, arg, buf.as_mut_ptr(), buf.len()) };
        if n < 0 {
            return None;
        }
        if n as usize > buf.len() {
            buf.resize(n as usize, 0);
            let m = unsafe { (o.query)(c, what, arg, buf.as_mut_ptr(), buf.len()) };
            if m < 0 {
                return None;
            }
            buf.truncate((m as usize).min(buf.len()));
        } else {
            buf.truncate(n as usize);
        }
        Some(buf)
    })
    .flatten()
}

/// [`query`] of one `repr(C)` value.
pub fn query_as<T: Copy + Default>(kind: u32, what: u32, arg: u64) -> Option<T> {
    let b = query(kind, what, arg)?;
    let mut v = T::default();
    let n = b.len().min(core::mem::size_of::<T>());
    bytes_of_mut(&mut v)[..n].copy_from_slice(&b[..n]);
    Some(v)
}

/// Timing and clocks since the last call.
pub fn stats() -> String {
    with(0, 0, |o, c| {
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

/// Make an object (`GPU3D_O_*`) under generation `epoch`: its id.
pub fn create(kind: u32, epoch: u32, object: u32, desc: &[u8], pages: &[u64]) -> Result<u64, i32> {
    with(kind, epoch, |o, c| {
        let mut id = 0;
        match unsafe { (o.create)(c, object, desc.as_ptr(), desc.len(), pages.as_ptr(), pages.len(), &mut id) } {
            0 => Ok(id),
            e => Err(e),
        }
    })
    .unwrap_or(Err(rs2_ddk::GPU_E_NO_GPU))
}

pub fn destroy(kind: u32, epoch: u32, object: u32, id: u64) -> Result<(), i32> {
    with(kind, epoch, |o, c| match unsafe { (o.destroy)(c, object, id) } {
        0 => Ok(()),
        e => Err(e),
    })
    .unwrap_or(Err(rs2_ddk::GPU_E_NO_GPU))
}

/// Operation `op` (`GPU3D_C_*`) on object `id`, `arg` in and out.
pub fn control(kind: u32, epoch: u32, op: u32, id: u64, arg: &mut [u8]) -> Result<(), i32> {
    with(kind, epoch, |o, c| match unsafe { (o.control)(c, op, id, arg.as_mut_ptr(), arg.len()) } {
        0 => Ok(()),
        e => Err(e),
    })
    .unwrap_or(Err(rs2_ddk::GPU_E_NO_GPU))
}

/// Queue commands in `context` on `ring`: their fence.
pub fn submit(kind: u32, epoch: u32, context: Option<u64>, ring: Option<u32>, cmds: &[u8]) -> Result<u64, i32> {
    crate::cpupower::busy();
    with(kind, epoch, |o, c| {
        let mut f = 0;
        match unsafe { (o.submit)(c, context.unwrap_or(u64::MAX), ring.unwrap_or(u32::MAX), cmds.as_ptr(), cmds.len(), &mut f) } {
            0 => Ok(f),
            e => Err(e),
        }
    })
    .unwrap_or(Err(rs2_ddk::GPU_E_NO_GPU))
}

/// Whether `fence` (and every one before it) is done; true without a GPU.
pub fn fence_done(fence: u64) -> bool {
    fence == 0 || with(0, 0, |o, c| unsafe { (o.fence_done)(c, fence) }).unwrap_or(true)
}

/// Wait up to `ms` (u64::MAX: forever) for `fence`: Ok(true) when done.
/// A driver whose fences interrupt (GPU3D_F_FENCE_IRQ) is waited for
/// here, sleeping until it signals; others wait themselves.
pub fn fence_wait(fence: u64, ms: u64) -> Result<bool, i32> {
    let f = flags();
    if kind().is_none() {
        return Err(rs2_ddk::GPU_E_NO_GPU);
    }
    if f & rs2_ddk::GPU3D_F_FENCE_IRQ == 0 {
        return with(0, 0, |o, c| {
            let mut d = false;
            match unsafe { (o.fence_wait)(c, fence, ms, &mut d) } {
                0 => Ok(d),
                e => Err(e),
            }
        })
        .unwrap_or(Err(rs2_ddk::GPU_E_NO_GPU));
    }
    // A frame's copy comes back within a millisecond or so: catching it
    // by polling a little saves the sleep and the wake-up.
    for _ in 0..FENCE_SPIN_POLLS {
        if fence_done(fence) {
            return Ok(true);
        }
    }
    let start = crate::irq::uptime_ms();
    loop {
        let seen = wake_generation();
        if fence_done(fence) {
            return Ok(true);
        }
        if kind().is_none() {
            return Err(rs2_ddk::GPU_E_NO_GPU);
        }
        let spent = crate::irq::uptime_ms().saturating_sub(start);
        if spent >= ms {
            return Ok(fence_done(fence));
        }
        wait_change(seen, ms - spent);
    }
}

/// Polls of [`fence_done`] [`fence_wait`] makes before it sleeps.
const FENCE_SPIN_POLLS: u32 = 200;

/// The last fence handed out (`submitted`) or done.
pub fn last_fence(submitted: bool) -> u64 {
    with(0, 0, |o, c| unsafe { (o.last_fence)(c, submitted) }).unwrap_or(0)
}

/// Map pages for the display engine: their handle.
pub fn scanout_map(pages: &[u64]) -> Option<u64> {
    with(0, 0, |o, c| unsafe { (o.scanout_map)(c, pages.as_ptr(), pages.len()) }).filter(|&a| a != 0)
}

pub fn scanout_unmap(handle: u64, pages: usize) {
    with(0, 0, |o, c| unsafe { (o.scanout_unmap)(c, handle, pages) });
}

/// Show the frame `handle` names in place of the framebuffer.
pub fn flip(handle: u64, stride: u32, w: u32, h: u32) -> bool {
    with(0, 0, |o, c| unsafe { (o.flip)(c, handle, stride, w, h) }).unwrap_or(false)
}

/// The framebuffer back after [`flip`]; true if a frame was there.
pub fn end_flip() -> bool {
    with(0, 0, |o, c| unsafe { (o.end_flip)(c, false) }).unwrap_or(false)
}

/// [`end_flip`] from the timer tick: nothing if the driver is busy.
pub fn try_end_flip() -> bool {
    try_with(|o, c| unsafe { (o.end_flip)(c, true) }).unwrap_or(false)
}

/// Wait until the display no longer shows the `bytes` from `handle`; PM
/// repaints if a frame of it was on the screen.
pub fn release(handle: u64, bytes: u64) {
    if with(0, 0, |o, c| unsafe { (o.flip_release)(c, handle, bytes) }).unwrap_or(false) {
        crate::display::post_repaint();
    }
}

/// Frames shown so far.
pub fn flips() -> u64 {
    with(0, 0, |o, c| unsafe { (o.flips)(c) }).unwrap_or(0)
}

/// What [`flip`] shows now (0: the framebuffer).
pub fn flipped() -> u64 {
    query_as::<u64>(0, rs2_ddk::GPU3D_Q_FLIPPED, 0).unwrap_or(0)
}

// ---- Waiting ----

/// Bumped, and [`WAKE`] woken, whenever fences signal (the driver's
/// `ddk_gpu3d_signal`) or something else a GPU waiter may wait for
/// happens ([`wake_waiters`]: a syncobj signalled from the CPU).
static WAKE_GEN: AtomicU64 = AtomicU64::new(0);
static WAKE: crate::task::WaitQueue = crate::task::WaitQueue::new();
/// Longest a waiter sleeps before looking again (a lost interrupt).
const WAKE_RECHECK_MS: u64 = 20;

/// Wake threads sleeping in [`wait_change`].
pub fn wake_waiters() {
    WAKE_GEN.fetch_add(1, Ordering::AcqRel);
    WAKE.wake_all();
}

/// What [`wait_change`] compares with: take it before looking at what to
/// wait for.
pub fn wake_generation() -> u64 {
    WAKE_GEN.load(Ordering::Acquire)
}

/// Whether this thread may sleep here.
fn can_block() -> bool {
    crate::smp::this().irq_depth.load(Ordering::Relaxed) == 0
        && crate::sync::held_spin_locks() == 0
        && crate::task::sched::current_opt().is_some_and(|t| !t.is_idle())
}

/// Sleep until [`wake_waiters`] runs after `seen` was taken, or `ms` pass
/// (at most [`WAKE_RECHECK_MS`]: then the caller looks again, and the
/// driver collects what the device returned, in case an interrupt was
/// lost). Without fence interrupts, or where a thread may not sleep, it
/// yields instead. False if nothing changed.
pub fn wait_change(seen: u64, ms: u64) -> bool {
    let ms = ms.min(WAKE_RECHECK_MS);
    let block = flags() & rs2_ddk::GPU3D_F_FENCE_IRQ != 0 && can_block();
    if block {
        let deadline = crate::irq::ticks() + (ms * crate::irq::HZ / 1000).max(1);
        if WAKE.wait_uninterruptible_until(deadline, || WAKE_GEN.load(Ordering::Acquire) != seen) {
            return true;
        }
    } else {
        crate::task::sched::yield_now();
    }
    // The driver looks at what came back (its fence_done collects, and
    // signals what it found).
    fence_done(last_fence(true));
    WAKE_GEN.load(Ordering::Acquire) != seen
}
