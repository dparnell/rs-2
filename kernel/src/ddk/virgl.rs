//! virtio-gpu's 3D (virgl) through the 3D class (`ddk::gpu3d`, DDK 2.0):
//! the kernel's view of `VIOGPU.KMD` (`modules/viogpu`) behind the
//! program interface (`api::gpu`), with the names the built-in driver
//! had. The module hands out context and resource ids; fences are on one
//! timeline.
//!
//! The program interface checks [`generation`]: what a program made under
//! an earlier registration (the module was unloaded and loaded again) is
//! never handed to the device.

use alloc::vec::Vec;

use rs2_ddk::{VirglBlob, VirglCapset, VirglContext, VirglInfo, VirglMap, VirglTransfer, GPU3D_VIRGL as VIRGL};

use super::gpu3d;

pub use rs2_ddk::VirglResource as Create3d;

/// A TRANSFER_TO/FROM_HOST_3D: the box (x, y, z, w, h, d) of mip `level`
/// and where it is in the backing (`offset`, row and layer strides).
#[derive(Clone, Copy, Debug, Default)]
pub struct Transfer3d {
    pub boxx: [u32; 6],
    pub offset: u64,
    pub level: u32,
    pub stride: u32,
    pub layer_stride: u32,
}

fn info() -> Option<VirglInfo> {
    gpu3d::query_as::<VirglInfo>(VIRGL, rs2_ddk::GPU3D_Q_VIRGL_INFO, 0)
}

/// The generation of the virgl GPU registered (0: none).
pub fn generation() -> u32 {
    if gpu3d::kind() == Some(VIRGL) { gpu3d::generation() } else { 0 }
}

/// Whether the device does 3D, and whether contexts take a capability
/// set (F_CONTEXT_INIT).
pub fn virgl() -> (bool, bool) {
    match info() {
        Some(i) => (i.flags & rs2_ddk::VIRGL_3D != 0, i.flags & rs2_ddk::VIRGL_CONTEXT_INIT != 0),
        None => (false, false),
    }
}

/// Blob resources, and the size of the host-visible memory (0: none).
pub fn blob() -> (bool, u64) {
    info().map_or((false, 0), |i| (i.flags & rs2_ddk::VIRGL_BLOB != 0, i.hostmem))
}

/// Where MAP_BLOB puts resources in the host-visible memory: a multiple
/// of this.
pub fn hostmem_align() -> u64 {
    info().map_or(0, |i| i.hostmem_align)
}

/// The capability sets the host offers.
pub fn capsets() -> Vec<VirglCapset> {
    let b = gpu3d::query(VIRGL, rs2_ddk::GPU3D_Q_VIRGL_CAPSETS, 0).unwrap_or_default();
    let n = core::mem::size_of::<VirglCapset>();
    b.chunks_exact(n)
        .map(|c| {
            let mut v = VirglCapset { id: 0, max_version: 0, max_size: 0, _reserved: 0 };
            gpu3d::bytes_of_mut(&mut v).copy_from_slice(c);
            v
        })
        .collect()
}

/// GET_CAPSET: capability set `id` at `version`.
pub fn get_capset(id: u32, version: u32) -> Option<Vec<u8>> {
    gpu3d::query(VIRGL, rs2_ddk::GPU3D_Q_VIRGL_CAPSET, id as u64 | (version as u64) << 32)
}

/// A context of capability set `capset` (0: the host's default, virgl),
/// named `name` for the host's logs: its id.
pub fn ctx_create(capset: u32, name: &[u8]) -> Option<u32> {
    let mut c = VirglContext { capset, name_len: name.len().min(64) as u32, name: [0; 64] };
    c.name[..c.name_len as usize].copy_from_slice(&name[..c.name_len as usize]);
    gpu3d::create(VIRGL, 0, rs2_ddk::GPU3D_O_CONTEXT, gpu3d::bytes_of(&c), &[]).ok().map(|id| id as u32)
}

pub fn ctx_destroy(ctx: u32) -> bool {
    gpu3d::destroy(VIRGL, 0, rs2_ddk::GPU3D_O_CONTEXT, ctx as u64).is_ok()
}

/// CTX_ATTACH_RESOURCE or CTX_DETACH_RESOURCE.
pub fn ctx_resource(ctx: u32, res: u32, attach: bool) -> bool {
    let op = if attach { rs2_ddk::GPU3D_C_ATTACH } else { rs2_ddk::GPU3D_C_DETACH };
    let mut c = ctx;
    gpu3d::control(VIRGL, 0, op, res as u64, gpu3d::bytes_of_mut(&mut c)).is_ok()
}

/// RESOURCE_CREATE_3D backed by `pages` (physical page addresses): its id.
pub fn resource_create_3d(c: &Create3d, pages: &[u64]) -> Option<u32> {
    gpu3d::create(VIRGL, 0, rs2_ddk::GPU3D_O_RESOURCE, gpu3d::bytes_of(c), pages).ok().map(|id| id as u32)
}

/// RESOURCE_CREATE_BLOB of context `ctx`, `size` bytes in `blob_mem` (1
/// guest pages, 2 the host's memory, 3 both), with VIRTGPU_BLOB_FLAG_*
/// `flags`, for the context's object `blob_id`; guest memory from
/// `pages`: its id.
pub fn resource_create_blob(ctx: u32, blob_mem: u32, flags: u32, blob_id: u64, size: u64, pages: &[u64]) -> Option<u32> {
    let b = VirglBlob { ctx, blob_mem, flags, _reserved: 0, blob_id, size };
    gpu3d::create(VIRGL, 0, rs2_ddk::GPU3D_O_BLOB, gpu3d::bytes_of(&b), pages).ok().map(|id| id as u32)
}

/// RESOURCE_MAP_BLOB: put host resource `res` (`size` bytes) into the
/// host-visible memory: its physical address, its offset (for
/// [`unmap_blob`]) and the host's VIRTIO_GPU_MAP_CACHE_*.
pub fn map_blob(ctx: u32, res: u32, size: u64) -> Option<(u64, u64, u32)> {
    let mut m = VirglMap { ctx, cache: 0, size, phys: 0, offset: 0 };
    gpu3d::control(VIRGL, 0, rs2_ddk::GPU3D_C_MAP_BLOB, res as u64, gpu3d::bytes_of_mut(&mut m)).ok()?;
    Some((m.phys, m.offset, m.cache))
}

pub fn unmap_blob(ctx: u32, res: u32, offset: u64, size: u64) -> bool {
    let mut m = VirglMap { ctx, cache: 0, size, phys: 0, offset };
    gpu3d::control(VIRGL, 0, rs2_ddk::GPU3D_C_UNMAP_BLOB, res as u64, gpu3d::bytes_of_mut(&mut m)).is_ok()
}

/// RESOURCE_UNREF (the host lets go of the backing too; a frame of it on
/// the display goes first).
pub fn resource_unref(res: u32) -> bool {
    gpu3d::destroy(VIRGL, 0, rs2_ddk::GPU3D_O_RESOURCE, res as u64).is_ok()
}

/// TRANSFER_TO_HOST_3D (`to_host`) or TRANSFER_FROM_HOST_3D of resource
/// `res` in context `ctx`, fenced: its fence.
pub fn transfer_3d(ctx: u32, res: u32, to_host: bool, t: &Transfer3d) -> Option<u64> {
    let mut x = VirglTransfer {
        ctx,
        to_host: to_host as u32,
        boxx: t.boxx,
        offset: t.offset,
        level: t.level,
        stride: t.stride,
        layer_stride: t.layer_stride,
        _reserved: 0,
        fence: 0,
    };
    gpu3d::control(VIRGL, 0, rs2_ddk::GPU3D_C_TRANSFER, res as u64, gpu3d::bytes_of_mut(&mut x)).ok()?;
    Some(x.fence)
}

/// SUBMIT_3D of `cmds` (whole dwords) to context `ctx` on ring `ring`
/// (F_CONTEXT_INIT; venus contexts have several), fenced: its fence.
pub fn submit_3d_ring(ctx: u32, ring: Option<u8>, cmds: &[u8]) -> Option<u64> {
    gpu3d::submit(VIRGL, 0, Some(ctx as u64), ring.map(|r| r as u32), cmds).ok()
}

pub fn submit_3d(ctx: u32, cmds: &[u8]) -> Option<u64> {
    submit_3d_ring(ctx, None, cmds)
}

/// Show 3D resource `res` (the mode's size) on the display in place of
/// the framebuffer; again for each frame.
pub fn scanout_3d(res: u32, w: u32, h: u32) -> bool {
    gpu3d::kind() == Some(VIRGL) && gpu3d::flip(res as u64, w * 4, w, h)
}

/// The 3D resource [`scanout_3d`] shows (0: the framebuffer).
pub fn scanout_3d_resource() -> u32 {
    if gpu3d::kind() == Some(VIRGL) { gpu3d::flipped() as u32 } else { 0 }
}

/// Show the framebuffer again; true if a 3D resource was shown.
pub fn end_scanout_3d() -> bool {
    gpu3d::kind() == Some(VIRGL) && gpu3d::end_flip()
}

/// The last fence handed out (0 when none yet).
pub fn last_fence() -> u64 {
    gpu3d::last_fence(true)
}

pub use gpu3d::{fence_done, wait_change, wake_generation, wake_waiters};

/// Wait up to `ms` for fence `f` (and every fence before it).
pub fn wait_fence(f: u64, ms: u64) -> bool {
    gpu3d::fence_wait(f, ms).unwrap_or(true)
}
