//! VMware SVGA3D through the 3D class (`ddk::gpu3d`, DDK 2.0; DDK 1.7's
//! SVGA3D class before): the device behind the program interface
//! (`api::svga`) is a module's, `SVGA.KMD` (`modules/svga`), which owns
//! command buffers, object tables, MOBs, surfaces and DX contexts. This is
//! the kernel's view of it, with the names the built-in driver had: the
//! program interface keeps handles and the programs' memory.
//!
//! What a program made under an earlier registration ([`generation`])
//! is never handed to the device.

use alloc::vec::Vec;

use rs2_ddk::{Svga3dInfo, Svga3dSurface, Svga3dSurfaceCreate, GPU3D_VMWARE as VMWARE};

use super::gpu3d;
use crate::api::err;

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

/// The registered device's generation (0: none).
pub fn generation() -> u32 {
    if gpu3d::kind() == Some(VMWARE) { gpu3d::generation() } else { 0 }
}

/// The OS/2 error for a `GPU_E_*`.
fn os2(e: i32) -> u32 {
    match e {
        rs2_ddk::GPU_E_TOO_BIG | rs2_ddk::GPU_E_REFUSED => err::INVALID_PARAMETER,
        rs2_ddk::GPU_E_NO_MEMORY => err::NOT_ENOUGH_MEMORY,
        rs2_ddk::GPU_E_TIMEOUT => err::TIMEOUT,
        _ => err::NOT_SUPPORTED,
    }
}

/// What the device offers (None: no 3D).
pub fn info() -> Option<Info> {
    let i: Svga3dInfo = gpu3d::query_as(VMWARE, rs2_ddk::GPU3D_Q_SVGA_INFO, 0)?;
    let raw = gpu3d::query(VMWARE, rs2_ddk::GPU3D_Q_SVGA_DEVCAPS, 0).unwrap_or_default();
    let mut devcaps: Vec<u32> = raw.chunks_exact(4).map(|w| u32::from_le_bytes([w[0], w[1], w[2], w[3]])).collect();
    devcaps.truncate(i.devcaps.min(DEVCAP_MAX) as usize);
    devcaps.resize(DEVCAP_MAX as usize, 0);
    Some(Info {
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
    })
}

fn present() -> bool {
    gpu3d::kind() == Some(VMWARE)
}

/// The last fence the device has finished.
pub fn done_seqno() -> u32 {
    if present() { gpu3d::last_fence(false) as u32 } else { 0 }
}

/// The last fence handed out.
pub fn last_seqno() -> u32 {
    if present() { gpu3d::last_fence(true) as u32 } else { 0 }
}

/// Whether fence `seqno` is done (with no device, everything is).
pub fn done(seqno: u32) -> bool {
    !present() || gpu3d::fence_done(seqno as u64)
}

/// Wait up to `ms` for fence `seqno`.
pub fn wait(seqno: u32, ms: u64) -> bool {
    !present() || gpu3d::fence_wait(seqno as u64, ms).unwrap_or(true)
}

/// Submit `cmds` as one command buffer, for DX context `dx`: its fence.
pub fn submit(epoch: u32, cmds: &[u8], dx: Option<u32>) -> Result<u32, u32> {
    gpu3d::submit(VMWARE, epoch, dx.map(|d| d as u64), None, cmds).map(|f| f as u32).map_err(os2)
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
        let id = gpu3d::create(VMWARE, epoch, rs2_ddk::GPU3D_O_MOB, &size.to_le_bytes(), frames).ok()?;
        Some(Mob { id: id as u32, epoch })
    }

    /// Destroy it on the device (after everything before it): its pages
    /// may be freed when this returns. Nothing under another generation.
    pub fn destroy(self) {
        let _ = gpu3d::destroy(VMWARE, self.epoch, rs2_ddk::GPU3D_O_MOB, self.id as u64);
    }
}

/// Define a surface bound to MOB `mob`: its id.
pub fn surface_create(epoch: u32, s: &SurfaceDesc, mob: u32) -> Result<u32, u32> {
    let d = Svga3dSurfaceCreate { surface: *s, mob, _reserved: 0 };
    gpu3d::create(VMWARE, epoch, rs2_ddk::GPU3D_O_SURFACE, gpu3d::bytes_of(&d), &[]).map(|id| id as u32).map_err(os2)
}

/// Unbind surface `sid` from its MOB (before the MOB goes).
pub fn surface_unbind(epoch: u32, sid: u32) -> bool {
    gpu3d::control(VMWARE, epoch, rs2_ddk::GPU3D_C_SURFACE_UNBIND, sid as u64, &mut []).is_ok()
}

pub fn surface_destroy(epoch: u32, sid: u32) {
    let _ = gpu3d::destroy(VMWARE, epoch, rs2_ddk::GPU3D_O_SURFACE, sid as u64);
}

/// A DX context (its object tables are the module's).
pub struct DxContext {
    pub id: u32,
    epoch: u32,
}

impl DxContext {
    pub fn create(epoch: u32) -> Option<DxContext> {
        let id = gpu3d::create(VMWARE, epoch, rs2_ddk::GPU3D_O_CONTEXT, &[], &[]).ok()?;
        Some(DxContext { id: id as u32, epoch })
    }

    pub fn destroy(self) {
        let _ = gpu3d::destroy(VMWARE, self.epoch, rs2_ddk::GPU3D_O_CONTEXT, self.id as u64);
    }
}
