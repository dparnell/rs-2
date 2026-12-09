//! VMware SVGA3D (DDK 1.7): the device behind the program interface
//! (`api::svga`, RS2API 713-715) is a module's, `SVGA.KMD`
//! (`modules/svga`), which owns command buffers, object tables, MOBs,
//! surfaces and DX contexts. This is the kernel's view of it, with the
//! names the built-in driver had: the program interface keeps handles and
//! the programs' memory, and waits for fences here by polling.
//!
//! Each registration has its own generation ([`generation`]): what a
//! program made under an earlier one (the module was unloaded and loaded
//! again) means nothing to the device now and is never handed to it.

use alloc::sync::Arc;
use alloc::vec::Vec;
use core::ffi::c_void;
use core::sync::atomic::{AtomicU32, Ordering};

use rs2_ddk::{Svga3dInfo, Svga3dOps, Svga3dSurface};

use crate::api::err;
use crate::kmod::{gate_of, Gate};
use crate::sync::SpinLock;

/// SVGA3D_DEVCAP_*: how many the program interface reports.
pub const DEVCAP_MAX: u32 = 262;
pub const INVALID_ID: u32 = u32::MAX;
/// The first SVGA3D command id; lower ones are the FIFO's 2D commands.
pub const CMD_BASE: u32 = 1040;
/// One past the last SVGA3D command id (SVGA_3D_CMD_MAX).
pub const CMD_MAX: u32 = 1303;

/// What the device offers (GET_PARAM and GET_3D_CAP).
#[derive(Clone)]
pub struct Info {
    pub caps: u32,
    pub cap2: u32,
    pub devcaps: Vec<u32>,
    /// Guest-backed object memory and the largest MOB, in bytes.
    pub gb_memory: u64,
    pub mob_max: u32,
    pub dx: bool,
    pub sm41: bool,
    pub sm5: bool,
    pub gl43: bool,
    /// The largest command buffer.
    pub cb_max: usize,
}

pub type SurfaceDesc = Svga3dSurface;

struct Module {
    ops: Svga3dOps,
    ctx: usize,
    gate: Arc<Gate>,
    info: Info,
    epoch: u32,
}

static DEV: SpinLock<Option<Module>> = SpinLock::new(None);
static GEN: AtomicU32 = AtomicU32::new(0);

pub(super) unsafe fn register(ops: *const Svga3dOps, ctx: *mut c_void) -> bool {
    if ops.is_null() || unsafe { (*ops).size } < core::mem::size_of::<Svga3dOps>() {
        crate::println!("ddk: svga3d_register: operations table missing or too small");
        return false;
    }
    let ops = unsafe { core::ptr::read(ops) };
    let Some(gate) = gate_of(ops.submit as usize) else {
        crate::println!("ddk: svga3d_register: the table is not a module's");
        return false;
    };
    if DEV.lock().is_some() {
        crate::println!("ddk: svga3d_register: an SVGA3D device is registered already");
        return false;
    }
    // The module is calling: its gate is open.
    let mut i = Svga3dInfo::default();
    let mut devcaps = alloc::vec![0u32; DEVCAP_MAX as usize];
    unsafe { (ops.info)(ctx, &mut i, devcaps.as_mut_ptr(), devcaps.len()) };
    devcaps.truncate(i.devcaps.min(DEVCAP_MAX) as usize);
    devcaps.resize(DEVCAP_MAX as usize, 0);
    let info = Info {
        caps: i.caps,
        cap2: i.cap2,
        devcaps,
        gb_memory: i.gb_memory,
        mob_max: i.mob_max,
        dx: i.flags & rs2_ddk::SVGA3D_DX != 0,
        sm41: i.flags & rs2_ddk::SVGA3D_SM41 != 0,
        sm5: i.flags & rs2_ddk::SVGA3D_SM5 != 0,
        gl43: i.flags & rs2_ddk::SVGA3D_GL43 != 0,
        cb_max: i.cb_max as usize,
    };
    let mut g = DEV.lock();
    if g.is_some() {
        return false;
    }
    let epoch = GEN.fetch_add(1, Ordering::Relaxed) + 1;
    *g = Some(Module { ops, ctx: ctx as usize, gate, info, epoch });
    crate::println!("ddk: module SVGA3D device (generation {epoch})");
    true
}

pub(super) fn detach_owner(id: u32) {
    let mut g = DEV.lock();
    if g.as_ref().is_some_and(|m| m.gate.id == id) {
        *g = None;
        crate::println!("ddk: module SVGA3D device removed");
    }
}

/// Call `f` with the driver's table and context, inside its gate (not
/// holding the lock: the module may wait), if generation `epoch` (0: any)
/// is the registered one.
fn with<T>(epoch: u32, f: impl FnOnce(&Svga3dOps, *mut c_void) -> T) -> Option<T> {
    let (ops, ctx, gate) = {
        let g = DEV.lock();
        let m = g.as_ref().filter(|m| epoch == 0 || m.epoch == epoch)?;
        (m.ops, m.ctx, m.gate.clone())
    };
    let _p = gate.enter()?;
    Some(f(&ops, ctx as *mut c_void))
}

/// The registered device's generation (0: none).
pub fn generation() -> u32 {
    DEV.lock().as_ref().map_or(0, |m| m.epoch)
}

/// The OS/2 error for an `SVGA3D_E_*`.
fn os2(e: u32) -> u32 {
    match e {
        rs2_ddk::SVGA3D_E_TOO_BIG | rs2_ddk::SVGA3D_E_REFUSED => err::INVALID_PARAMETER,
        rs2_ddk::SVGA3D_E_NO_MEMORY => err::NOT_ENOUGH_MEMORY,
        rs2_ddk::SVGA3D_E_TIMEOUT => err::TIMEOUT,
        _ => err::NOT_SUPPORTED,
    }
}

/// What the device offers (None: no 3D).
pub fn info() -> Option<Info> {
    DEV.lock().as_ref().map(|m| m.info.clone())
}

/// The last fence the device has finished.
pub fn done_seqno() -> u32 {
    with(0, |o, c| unsafe { (o.done_seqno)(c) }).unwrap_or(0)
}

/// The last fence handed out.
pub fn last_seqno() -> u32 {
    with(0, |o, c| unsafe { (o.last_seqno)(c) }).unwrap_or(0)
}

/// Whether fence `seqno` is done (with no device, everything is).
pub fn done(seqno: u32) -> bool {
    match with(0, |o, c| unsafe { (o.done_seqno)(c) }) {
        Some(d) => (d.wrapping_sub(seqno) as i32) >= 0,
        None => true,
    }
}

/// Wait up to `ms` for fence `seqno`: poll a little, then let other
/// threads run.
pub fn wait(seqno: u32, ms: u64) -> bool {
    let start = crate::irq::uptime_ms();
    let mut polls = 0u32;
    loop {
        if done(seqno) {
            return true;
        }
        if crate::irq::uptime_ms().saturating_sub(start) >= ms {
            return false;
        }
        polls += 1;
        if polls < 200 {
            core::hint::spin_loop();
        } else {
            crate::task::sched::yield_now();
        }
    }
}

/// Submit `cmds` as one command buffer, for DX context `dx`: its fence.
pub fn submit(epoch: u32, cmds: &[u8], dx: Option<u32>) -> Result<u32, u32> {
    let mut seqno = 0;
    match with(epoch, |o, c| unsafe { (o.submit)(c, cmds.as_ptr(), cmds.len(), dx.unwrap_or(u32::MAX), &mut seqno) }) {
        Some(0) => Ok(seqno),
        Some(e) => Err(os2(e)),
        None => Err(err::NOT_SUPPORTED),
    }
}

/// A memory object over pages the caller keeps. Dropping it does not
/// destroy it: [`Mob::destroy`].
pub struct Mob {
    pub id: u32,
    epoch: u32,
}

impl Mob {
    /// Define a MOB over `frames` (`size` bytes of them).
    pub fn define(epoch: u32, frames: &[u64], size: u32) -> Option<Mob> {
        let mut id = 0;
        let r = with(epoch, |o, c| unsafe { (o.mob_define)(c, frames.as_ptr(), frames.len(), size, &mut id) })?;
        (r == 0).then_some(Mob { id, epoch })
    }

    /// Destroy it on the device (after everything before it): its pages
    /// may be freed when this returns. Nothing under another generation.
    pub fn destroy(self) {
        with(self.epoch, |o, c| unsafe { (o.mob_destroy)(c, self.id) });
    }
}

/// Define a surface bound to MOB `mob`: its id.
pub fn surface_create(epoch: u32, s: &SurfaceDesc, mob: u32) -> Result<u32, u32> {
    let mut sid = 0;
    match with(epoch, |o, c| unsafe { (o.surface_create)(c, s, mob, &mut sid) }) {
        Some(0) => Ok(sid),
        Some(e) => Err(os2(e)),
        None => Err(err::NOT_SUPPORTED),
    }
}

/// Unbind surface `sid` from its MOB (before the MOB goes).
pub fn surface_unbind(epoch: u32, sid: u32) -> bool {
    with(epoch, |o, c| unsafe { (o.surface_unbind)(c, sid) }).unwrap_or(false)
}

pub fn surface_destroy(epoch: u32, sid: u32) {
    with(epoch, |o, c| unsafe { (o.surface_destroy)(c, sid) });
}

/// A DX context (its object tables are the module's).
pub struct DxContext {
    pub id: u32,
    epoch: u32,
}

impl DxContext {
    pub fn create(epoch: u32) -> Option<DxContext> {
        let mut id = 0;
        let r = with(epoch, |o, c| unsafe { (o.context_create)(c, &mut id) })?;
        (r == 0).then_some(DxContext { id, epoch })
    }

    pub fn destroy(self) {
        with(self.epoch, |o, c| unsafe { (o.context_destroy)(c, self.id) });
    }
}
