//! VMware SVGA3D on the SVGA II adapter: the DX path (guest-backed objects,
//! command buffers, DX contexts) that Linux's vmwgfx drives and Mesa's svga
//! driver needs (docs/GPU.md, "VMware SVGA3D").
//!
//! [`init`] runs once, when the 2D driver takes the adapter over for PM:
//! it reads what the device offers ([`info`]), starts command-buffer
//! context 0 through the device context and sets the object tables
//! (OTables: MOBs, surfaces, contexts, shaders, DX contexts; no
//! screen-target table, so the display stays on the legacy framebuffer the
//! 2D driver uses). Then it checks the path once ("svga3d selftest:" lines
//! in the log).
//!
//! For programs it is the device behind the kernel's program interface
//! (RS2API 713-715, `kernel/src/api/svga.rs`), registered as DDK 1.7's
//! SVGA3D class ([`Device`]); it keeps:
//! - command buffers on context 0, numbered (the number is the fence): up
//!   to [`MAX_IN_FLIGHT`] at once, retired in order, polled ([`submit`],
//!   [`wait`], [`done`]); a buffer the device refuses is logged with the
//!   command at fault, the ones after it preempted, the context restarted
//!   and those resubmitted (as vmwgfx does);
//! - memory objects ([`Mob`]): pages through 64-bit page tables of one or
//!   two levels;
//! - guest-backed surfaces bound to a MOB ([`surface_create`]);
//! - DX contexts bound to their MOB, with a fixed size context object
//!   table (COTable) of each type ([`DxContext`]).
//!
//! Ids are the device's: a MOB's id is the handle of its buffer in the
//! program interface, so the commands Mesa writes need no translation.
//! The MOBs and DX contexts programs make are kept here by id ([`MOBS`],
//! [`CONTEXTS`]) with their page tables and object tables.
//!
//! [`shutdown`] (unloading) waits for the device, clears the object
//! tables and stops context 0, so that nothing of the programs' memory is
//! used any more, then frees the driver's memory.

use alloc::collections::{BTreeMap, VecDeque};
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use rs2_ddk::dma::Dma;
use rs2_ddk::log;
use rs2_ddk::port::{inl, outl};
use rs2_ddk::svga3d::{Svga3d, Svga3dInfo, Svga3dSurface};
use rs2_ddk::sync::SpinLock;

/// Errors (`SVGA3D_E_*`), under the names the kernel's driver used.
mod err {
    pub const NOT_SUPPORTED: u32 = rs2_ddk::SVGA3D_E_NO_DEVICE;
    pub const INVALID_PARAMETER: u32 = rs2_ddk::SVGA3D_E_REFUSED;
    pub const TOO_BIG: u32 = rs2_ddk::SVGA3D_E_TOO_BIG;
    pub const NOT_ENOUGH_MEMORY: u32 = rs2_ddk::SVGA3D_E_NO_MEMORY;
    pub const TIMEOUT: u32 = rs2_ddk::SVGA3D_E_TIMEOUT;
}

const REG_COMMAND_LOW: u32 = 48;
const REG_COMMAND_HIGH: u32 = 49;
const REG_SUGGESTED_GBOBJECT_MEM_SIZE_KB: u32 = 51;
const REG_DEV_CAP: u32 = 52;
const REG_MOB_MAX_SIZE: u32 = 57;
const REG_CAP2: u32 = 59;
const REG_GBOBJECT_MEM_SIZE_KB: u32 = 76;

const CAP_COMMAND_BUFFERS: u32 = 0x0100_0000;
const CAP_GBOBJECTS: u32 = 0x0800_0000;
const CAP_DX: u32 = 0x1000_0000;
const CAP_CAP2_REGISTER: u32 = 0x8000_0000;
const CAP2_GB_MEMSIZE_2: u32 = 0x0000_0008;
const CAP2_CB_MAX_SIZE_4MB: u32 = 0x0000_0200;
const CAP2_DX3: u32 = 0x0000_0400;

/// SVGA3D_DEVCAP_*: how many, and the ones that decide the shader models.
pub const DEVCAP_MAX: u32 = 262;
const DEVCAP_DXCONTEXT: usize = 95;
const DEVCAP_SM41: usize = 244;
const DEVCAP_SM5: usize = 258;

const CB_CONTEXT_0: u32 = 0;
const CB_CONTEXT_DEVICE: u32 = 0x3f;
const CB_FLAG_NO_IRQ: u32 = 1;
const CB_FLAG_DX_CONTEXT: u32 = 2;
const CB_STATUS_COMPLETED: u32 = 1;
const DC_CMD_START_STOP_CONTEXT: u32 = 1;
const DC_CMD_PREEMPT: u32 = 2;
/// Command buffers the device may have at once.
pub const MAX_IN_FLIGHT: usize = 8;
const CB_HEADER: usize = 64;

pub const INVALID_ID: u32 = u32::MAX;
const CMD_DESTROY_GB_MOB: u32 = 1094;
const CMD_DESTROY_GB_SURFACE: u32 = 1098;
const CMD_BIND_GB_SURFACE: u32 = 1099;
const CMD_READBACK_GB_SURFACE: u32 = 1104;
const CMD_SET_OTABLE_BASE64: u32 = 1115;
const CMD_DEFINE_GB_SURFACE_V2: u32 = 1134;
const CMD_DEFINE_GB_MOB64: u32 = 1135;
const CMD_DX_DEFINE_CONTEXT: u32 = 1143;
const CMD_DX_DESTROY_CONTEXT: u32 = 1144;
const CMD_DX_BIND_CONTEXT: u32 = 1145;
const CMD_DX_CLEAR_RENDERTARGET_VIEW: u32 = 1176;
const CMD_DX_DEFINE_RENDERTARGET_VIEW: u32 = 1187;
const CMD_DX_SET_COTABLE: u32 = 1207;
const CMD_DEFINE_GB_SURFACE_V3: u32 = 1239;
const CMD_DEFINE_GB_SURFACE_V4: u32 = 1267;

/// MOB page-table formats (64-bit page numbers).
const MOBFMT_PT64_0: u32 = 4;
const MOBFMT_PT64_1: u32 = 5;
const MOBFMT_PT64_2: u32 = 6;

/// Object tables: (type, entries, entry size). Not the screen-target table
/// (type 4): with it set, VMware stopped showing the legacy framebuffer.
const OT_MOB: usize = 0;
const OT_SURFACE: usize = 1;
const OT_DXCONTEXT: usize = 4;
const OTABLES: [(u32, u32, usize); 5] = [
    (0, 16384, 16), // MOB
    (1, 16384, 64), // surface
    (2, 256, 8),    // context
    (3, 4096, 16),  // shader
    (5, 256, 8),    // DX context
];

/// A DX context's object tables: (type, entries, entry size). Fixed sizes
/// for now (vmwgfx grows them on demand); the UA view table only with SM5.
const COTABLES: [(u32, u32, usize); 12] = [
    (0, 1024, 32),  // render-target views
    (1, 512, 32),   // depth-stencil views
    (2, 4096, 32),  // shader-resource views
    (3, 256, 1024), // element layouts
    (4, 256, 128),  // blend states
    (5, 256, 16),   // depth-stencil states
    (6, 256, 32),   // rasterizer states
    (7, 1024, 64),  // samplers
    (8, 64, 2048),  // stream outputs
    (9, 512, 16),   // queries
    (10, 4096, 32), // shaders
    (11, 512, 64),  // UA views
];
/// SVGADXContextMobFormat.
const DX_CONTEXT_MOB_SIZE: usize = 8192;

const PAGE: usize = 4096;
/// How long a command buffer may take before it counts as lost.
const LOST_MS: u64 = 5000;

/// What the device offers (the program interface's GET_PARAM and
/// GET_3D_CAP).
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

/// A pool of ids below `max`.
struct Ids {
    next: u32,
    max: u32,
    free: Vec<u32>,
}

impl Ids {
    const fn new(first: u32, max: u32) -> Ids {
        Ids { next: first, max, free: Vec::new() }
    }

    fn alloc(&mut self) -> Option<u32> {
        if let Some(id) = self.free.pop() {
            return Some(id);
        }
        if self.next >= self.max {
            return None;
        }
        self.next += 1;
        Some(self.next - 1)
    }

    fn release(&mut self, id: u32) {
        if id < self.max && !self.free.contains(&id) {
            self.free.push(id);
        }
    }
}

/// A command buffer the device has: its number and memory.
struct Flight {
    seqno: u32,
    mem: Dma,
    cap: usize,
}

struct Dev {
    info: Info,
    mobs: Ids,
    surfaces: Ids,
    contexts: Ids,
    /// The buffers the device has, oldest first.
    flight: VecDeque<Flight>,
    /// Memory of finished buffers, for the next ones.
    spare: Vec<(Dma, usize)>,
    next_seqno: u32,
    done_seqno: u32,
    /// The last buffer the device refused: (number, status, command id).
    last_error: Option<(u32, u32, u32)>,
    /// Since when the oldest buffer has been the oldest.
    head_since: u64,
}

static DEV: SpinLock<Option<Dev>> = SpinLock::new(None);
static INIT: AtomicBool = AtomicBool::new(false);
/// Each command buffer's id (vmwgfx numbers them from 0 too).
static NEXT_ID: AtomicU64 = AtomicU64::new(0);

/// Read a register directly: only in [`init`], before PM shares the port.
fn reg_read_early(io: u16, reg: u32) -> u32 {
    unsafe {
        outl(io, reg);
        inl(io + 1)
    }
}

/// Fill in the command buffer header at the start of `mem` for `len`
/// bytes of commands after it.
fn header(mem: &Dma, len: usize, dx: Option<u32>) {
    let flags = CB_FLAG_NO_IRQ | if dx.is_some() { CB_FLAG_DX_CONTEXT } else { 0 };
    let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
    let pa = mem.addr(CB_HEADER);
    let words: [u32; 16] = [
        0,                 // status
        0,                 // errorOffset
        id as u32,         // id (low)
        (id >> 32) as u32, // id (high)
        flags,             // flags
        len as u32,        // length
        pa as u32,         // ptr.pa (low)
        (pa >> 32) as u32, // ptr.pa (high)
        0,                 // offset
        dx.unwrap_or(0),   // dxContext (0 unless DX_CONTEXT, as vmwgfx)
        0, 0, 0, 0, 0, 0,  // mustBeZero
    ];
    for (i, w) in words.iter().enumerate() {
        unsafe { (mem.ptr(i * 4) as *mut u32).write_volatile(*w) };
    }
}

/// A buffer's status and error offset.
fn status_of(mem: &Dma) -> (u32, u32) {
    unsafe { ((mem.ptr(0) as *const u32).read_volatile(), (mem.ptr(4) as *const u32).read_volatile()) }
}

/// Hand the buffer at `mem` to the device on `context`.
fn kick(mem: &Dma, context: u32) -> bool {
    let at = mem.addr(0);
    crate::reg_write(&[(REG_COMMAND_HIGH, (at >> 32) as u32), (REG_COMMAND_LOW, at as u32 | context)])
}

/// A device-context command (start or stop a context), waited for.
fn device_command(words: &[u32]) -> bool {
    let bytes: Vec<u8> = words.iter().flat_map(|w| w.to_le_bytes()).collect();
    let Some(mem) = Dma::new(CB_HEADER + bytes.len()) else { return false };
    mem.write(CB_HEADER, &bytes);
    header(&mem, bytes.len(), None);
    if !kick(&mem, CB_CONTEXT_DEVICE) {
        return false;
    }
    let start = rs2_ddk::time::uptime_ms();
    loop {
        let (s, _) = status_of(&mem);
        if s != 0 {
            return s == CB_STATUS_COMPLETED;
        }
        if rs2_ddk::time::uptime_ms().saturating_sub(start) > 2000 {
            return false;
        }
        core::hint::spin_loop();
    }
}

fn start_context_0() -> bool {
    device_command(&[DC_CMD_START_STOP_CONTEXT, 1, CB_CONTEXT_0])
}

/// Whether fence `seqno` is at or before `done` (numbers wrap).
fn seq_done(done: u32, seqno: u32) -> bool {
    (done.wrapping_sub(seqno) as i32) >= 0
}

impl Dev {
    /// Retire the buffers the device has finished, oldest first. A refused
    /// (or lost) one is logged; the ones after it are preempted, context 0
    /// restarted and they are handed over again.
    fn poll(&mut self) {
        while let Some(f) = self.flight.front() {
            let (status, off) = status_of(&f.mem);
            if status == CB_STATUS_COMPLETED {
                self.retire();
                continue;
            }
            if status == 0 {
                if rs2_ddk::time::uptime_ms().saturating_sub(self.head_since) < LOST_MS {
                    return;
                }
                log!("svga3d: command buffer {} lost (no answer in {LOST_MS} ms)", f.seqno);
                self.last_error = Some((f.seqno, 0, 0));
            } else {
                let len = unsafe { (f.mem.ptr(20) as *const u32).read_volatile() } as usize;
                let id = if (off as usize) + 4 <= len {
                    unsafe { (f.mem.ptr(CB_HEADER + off as usize) as *const u32).read_volatile() }
                } else {
                    0
                };
                log!("svga3d: command buffer {} refused: status {status}, at byte {off} (command {id})", f.seqno);
                self.last_error = Some((f.seqno, status, id));
            }
            self.retire();
            if !self.flight.is_empty() && !device_command(&[DC_CMD_PREEMPT, CB_CONTEXT_0, 0]) {
                log!("svga3d: preempting context 0 failed");
            }
            if !start_context_0() {
                log!("svga3d: command buffer context 0 did not restart");
            }
            for f in &self.flight {
                if status_of(&f.mem).0 != CB_STATUS_COMPLETED {
                    unsafe {
                        (f.mem.ptr(0) as *mut u32).write_volatile(0);
                        (f.mem.ptr(4) as *mut u32).write_volatile(0);
                    }
                    kick(&f.mem, CB_CONTEXT_0);
                }
            }
        }
    }

    /// Take the oldest buffer off: its fence is done.
    fn retire(&mut self) {
        let Some(f) = self.flight.pop_front() else { return };
        self.done_seqno = f.seqno;
        self.head_since = rs2_ddk::time::uptime_ms();
        if self.spare.len() < MAX_IN_FLIGHT {
            self.spare.push((f.mem, f.cap));
        }
    }
}

/// What the device offers (None: no 3D).
pub fn info() -> Option<Info> {
    DEV.lock().as_ref().map(|d| d.info.clone())
}

/// The last fence the device has finished.
pub fn done_seqno() -> u32 {
    let mut g = DEV.lock();
    let Some(d) = g.as_mut() else { return 0 };
    d.poll();
    d.done_seqno
}

/// The last fence handed out.
pub fn last_seqno() -> u32 {
    DEV.lock().as_ref().map_or(0, |d| d.next_seqno.wrapping_sub(1))
}

/// Whether fence `seqno` is done.
pub fn done(seqno: u32) -> bool {
    seq_done(done_seqno(), seqno)
}

/// Poll a little, then let other threads run.
fn pause(polls: &mut u32) {
    *polls += 1;
    if *polls < 200 {
        core::hint::spin_loop();
    } else {
        rs2_ddk::time::yield_now();
    }
}

/// Wait up to `ms` for fence `seqno`.
pub fn wait(seqno: u32, ms: u64) -> bool {
    let start = rs2_ddk::time::uptime_ms();
    let mut polls = 0;
    loop {
        if done(seqno) {
            return true;
        }
        if rs2_ddk::time::uptime_ms().saturating_sub(start) >= ms {
            return false;
        }
        pause(&mut polls);
    }
}

/// Submit `cmds` (SVGA3D commands) as one command buffer on context 0, for
/// DX context `dx` if given: its fence. Waits while the device has
/// [`MAX_IN_FLIGHT`] buffers.
pub fn submit(cmds: &[u8], dx: Option<u32>) -> Result<u32, u32> {
    let start = rs2_ddk::time::uptime_ms();
    let mut polls = 0;
    loop {
        {
            let mut g = DEV.lock();
            let d = g.as_mut().ok_or(err::NOT_SUPPORTED)?;
            if cmds.len() > d.info.cb_max {
                return Err(err::TOO_BIG);
            }
            d.poll();
            if d.flight.len() < MAX_IN_FLIGHT {
                let need = CB_HEADER + cmds.len();
                let (mem, cap) = match d.spare.iter().position(|s| s.1 >= need) {
                    Some(i) => d.spare.swap_remove(i),
                    None => {
                        let cap = need.next_multiple_of(64 * 1024);
                        (Dma::new(cap).ok_or(err::NOT_ENOUGH_MEMORY)?, cap)
                    }
                };
                mem.write(CB_HEADER, cmds);
                header(&mem, cmds.len(), dx);
                let seqno = d.next_seqno;
                d.next_seqno = d.next_seqno.wrapping_add(1);
                if d.flight.is_empty() {
                    d.head_since = rs2_ddk::time::uptime_ms();
                }
                if !kick(&mem, CB_CONTEXT_0) {
                    return Err(err::NOT_SUPPORTED);
                }
                d.flight.push_back(Flight { seqno, mem, cap });
                return Ok(seqno);
            }
        }
        if rs2_ddk::time::uptime_ms().saturating_sub(start) > LOST_MS * 2 {
            return Err(err::TIMEOUT);
        }
        pause(&mut polls);
    }
}

/// Submit and wait: whether the device did all of it.
pub fn run(cmds: &Cmds, dx: Option<u32>) -> bool {
    let Ok(seqno) = submit(&cmds.bytes(), dx) else { return false };
    if !wait(seqno, LOST_MS * 2) {
        return false;
    }
    DEV.lock().as_ref().is_some_and(|d| d.last_error.is_none_or(|e| e.0 != seqno))
}

/// A command stream: SVGA3D commands (id, size in bytes, body).
#[derive(Default)]
pub struct Cmds(Vec<u32>);

impl Cmds {
    pub fn cmd(&mut self, id: u32, body: &[u32]) -> &mut Self {
        self.0.push(id);
        self.0.push((body.len() * 4) as u32);
        self.0.extend_from_slice(body);
        self
    }

    pub fn bytes(&self) -> Vec<u8> {
        self.0.iter().flat_map(|w| w.to_le_bytes()).collect()
    }
}

fn alloc_id(which: usize) -> Option<u32> {
    let mut g = DEV.lock();
    let d = g.as_mut()?;
    match which {
        OT_MOB => d.mobs.alloc(),
        OT_SURFACE => d.surfaces.alloc(),
        _ => d.contexts.alloc(),
    }
}

fn release_id(which: usize, id: u32) {
    if let Some(d) = DEV.lock().as_mut() {
        match which {
            OT_MOB => d.mobs.release(id),
            OT_SURFACE => d.surfaces.release(id),
            _ => d.contexts.release(id),
        }
    }
}

/// The page tables that describe `frames` (physical page addresses) to
/// the device: (format, base page number, the table pages).
fn page_tables(frames: &[u64]) -> Option<(u32, u64, Vec<Dma>)> {
    let table = |chunk: &[u64]| -> Option<Dma> {
        let pt = Dma::new(PAGE)?;
        for (i, f) in chunk.iter().enumerate() {
            unsafe { (pt.ptr(i * 8) as *mut u64).write_volatile(f >> 12) };
        }
        Some(pt)
    };
    match frames.len() {
        0 => None,
        1 => Some((MOBFMT_PT64_0, frames[0] >> 12, Vec::new())),
        n if n <= 512 => {
            let pt = table(frames)?;
            let base = pt.addr(0) >> 12;
            Some((MOBFMT_PT64_1, base, alloc::vec![pt]))
        }
        n if n <= 512 * 512 => {
            let mut pages = Vec::new();
            for chunk in frames.chunks(512) {
                pages.push(table(chunk)?);
            }
            let dir: Vec<u64> = pages.iter().map(|p| p.addr(0)).collect();
            let dir = table(&dir)?;
            let base = dir.addr(0) >> 12;
            pages.push(dir);
            Some((MOBFMT_PT64_2, base, pages))
        }
        _ => None,
    }
}

/// A memory object: guest pages (whoever owns them) and the page tables
/// that describe them. Dropping it does not destroy it: [`Mob::destroy`].
pub struct Mob {
    pub id: u32,
    _tables: Vec<Dma>,
}

impl Mob {
    /// Define a MOB over `frames` (`size` bytes of them).
    pub fn define(frames: &[u64], size: u32) -> Option<Mob> {
        let (depth, base, tables) = page_tables(frames)?;
        let id = alloc_id(OT_MOB)?;
        let mut c = Cmds::default();
        c.cmd(CMD_DEFINE_GB_MOB64, &[id, depth, base as u32, (base >> 32) as u32, size]);
        if !run(&c, None) {
            release_id(OT_MOB, id);
            return None;
        }
        Some(Mob { id, _tables: tables })
    }

    /// Destroy it on the device (after everything before it): its pages
    /// may be freed when this returns.
    pub fn destroy(self) {
        let mut c = Cmds::default();
        c.cmd(CMD_DESTROY_GB_MOB, &[self.id]);
        if run(&c, None) {
            release_id(OT_MOB, self.id);
        } else {
            log!("svga3d: MOB {} not destroyed; its id stays used", self.id);
        }
    }
}

/// A MOB over kernel memory.
struct KernelMob {
    mem: Dma,
    mob: Mob,
}

impl KernelMob {
    fn new(size: usize) -> Option<KernelMob> {
        let pages = size.div_ceil(PAGE).max(1);
        let mem = Dma::new(pages * PAGE)?;
        let frames: Vec<u64> = (0..pages).map(|i| mem.addr(i * PAGE)).collect();
        let mob = Mob::define(&frames, size as u32)?;
        Some(KernelMob { mem, mob })
    }

    fn destroy(self) {
        self.mob.destroy();
        drop(self.mem);
    }
}

/// A guest-backed surface's description (DRM_VMW_GB_SURFACE_CREATE_EXT).
pub type SurfaceDesc = Svga3dSurface;

/// Define a guest-backed surface (the newest form the device takes) and
/// bind it to MOB `mob`: its id.
pub fn surface_create(s: &SurfaceDesc, mob: u32) -> Result<u32, u32> {
    let info = info().ok_or(err::NOT_SUPPORTED)?;
    let sid = alloc_id(OT_SURFACE).ok_or(err::NOT_ENOUGH_MEMORY)?;
    let [w, h, d] = s.size;
    let (lo, hi) = (s.flags as u32, (s.flags >> 32) as u32);
    let mut c = Cmds::default();
    if info.sm5 {
        c.cmd(
            CMD_DEFINE_GB_SURFACE_V4,
            &[sid, lo, hi, s.format, s.mip_levels, s.multisample_count, s.multisample_pattern, s.quality_level, s.autogen_filter, w, h, d, s.array_size, s.buffer_byte_stride],
        );
    } else if info.sm41 {
        c.cmd(
            CMD_DEFINE_GB_SURFACE_V3,
            &[sid, lo, hi, s.format, s.mip_levels, s.multisample_count, s.multisample_pattern, s.quality_level, s.autogen_filter, w, h, d, s.array_size],
        );
    } else {
        c.cmd(CMD_DEFINE_GB_SURFACE_V2, &[sid, lo, s.format, s.mip_levels, s.multisample_count, s.autogen_filter, w, h, d, s.array_size]);
    }
    c.cmd(CMD_BIND_GB_SURFACE, &[sid, mob]);
    if !run(&c, None) {
        surface_destroy(sid);
        return Err(err::INVALID_PARAMETER);
    }
    Ok(sid)
}

/// Unbind surface `sid` from its MOB (before the MOB goes).
pub fn surface_unbind(sid: u32) -> bool {
    let mut c = Cmds::default();
    c.cmd(CMD_BIND_GB_SURFACE, &[sid, INVALID_ID]);
    run(&c, None)
}

/// Destroy surface `sid`.
pub fn surface_destroy(sid: u32) {
    let mut c = Cmds::default();
    c.cmd(CMD_DESTROY_GB_SURFACE, &[sid]);
    if run(&c, None) {
        release_id(OT_SURFACE, sid);
    }
}

/// A DX context: its id, its state's MOB and its object tables.
pub struct DxContext {
    pub id: u32,
    state: KernelMob,
    tables: Vec<KernelMob>,
}

impl DxContext {
    pub fn create() -> Option<DxContext> {
        let info = info()?;
        if !info.dx {
            return None;
        }
        let id = alloc_id(OT_DXCONTEXT)?;
        let Some(state) = KernelMob::new(DX_CONTEXT_MOB_SIZE) else {
            release_id(OT_DXCONTEXT, id);
            return None;
        };
        let n = if info.sm5 { COTABLES.len() } else { COTABLES.len() - 1 };
        let mut tables = Vec::new();
        for &(_, entries, size) in &COTABLES[..n] {
            match KernelMob::new(entries as usize * size) {
                Some(m) => tables.push(m),
                None => {
                    tables.into_iter().for_each(KernelMob::destroy);
                    state.destroy();
                    release_id(OT_DXCONTEXT, id);
                    return None;
                }
            }
        }
        let mut c = Cmds::default();
        c.cmd(CMD_DX_DEFINE_CONTEXT, &[id]).cmd(CMD_DX_BIND_CONTEXT, &[id, state.mob.id, 0]);
        for (i, t) in tables.iter().enumerate() {
            c.cmd(CMD_DX_SET_COTABLE, &[id, t.mob.id, COTABLES[i].0, 0]);
        }
        let ctx = DxContext { id, state, tables };
        if !run(&c, None) {
            ctx.destroy();
            return None;
        }
        Some(ctx)
    }

    /// Destroy it on the device, then its MOBs.
    pub fn destroy(self) {
        let mut c = Cmds::default();
        c.cmd(CMD_DX_DESTROY_CONTEXT, &[self.id]);
        let ok = run(&c, None);
        self.tables.into_iter().for_each(KernelMob::destroy);
        self.state.destroy();
        if ok {
            release_id(OT_DXCONTEXT, self.id);
        }
    }
}

fn check(ok: bool, what: &str) -> bool {
    log!("svga3d selftest: {}: {what}", if ok { "PASS" } else { "FAIL" });
    ok
}

/// Bring the DX path up (see the module documentation). `io` is the
/// adapter's register port; it must be enabled, with its FIFO configured.
pub fn init(io: u16, caps: u32) {
    let need = CAP_COMMAND_BUFFERS | CAP_GBOBJECTS | CAP_DX;
    if caps & need != need || INIT.swap(true, Ordering::AcqRel) {
        return;
    }
    let cap2 = if caps & CAP_CAP2_REGISTER != 0 { reg_read_early(io, REG_CAP2) } else { 0 };
    let devcaps: Vec<u32> = (0..DEVCAP_MAX)
        .map(|i| unsafe {
            outl(io, REG_DEV_CAP);
            outl(io + 1, i);
            inl(io + 1)
        })
        .collect();
    let gb_kb = if cap2 & CAP2_GB_MEMSIZE_2 != 0 {
        reg_read_early(io, REG_GBOBJECT_MEM_SIZE_KB)
    } else {
        reg_read_early(io, REG_SUGGESTED_GBOBJECT_MEM_SIZE_KB)
    };
    let dx = devcaps[DEVCAP_DXCONTEXT] != 0;
    let sm41 = dx && devcaps[DEVCAP_SM41] != 0;
    let sm5 = sm41 && devcaps[DEVCAP_SM5] != 0;
    let info = Info {
        caps,
        cap2,
        gb_memory: gb_kb as u64 * 1024,
        mob_max: reg_read_early(io, REG_MOB_MAX_SIZE),
        dx,
        sm41,
        sm5,
        gl43: sm5 && cap2 & CAP2_DX3 != 0,
        cb_max: if cap2 & CAP2_CB_MAX_SIZE_4MB != 0 { 4 << 20 } else { 512 << 10 },
        devcaps,
    };
    log!(
        "svga3d: DX {}, SM4.1 {}, SM5 {}, GL 4.3 {}; command buffers up to {} KB",
        info.dx,
        info.sm41,
        info.sm5,
        info.gl43,
        info.cb_max >> 10
    );

    if !check(start_context_0(), "command buffer context 0 started") {
        return;
    }
    // The object tables, set for good.
    let mut c = Cmds::default();
    let mut tables = Vec::new();
    for &(ty, n, size) in &OTABLES {
        let bytes = n as usize * size;
        let Some(mem) = Dma::new(bytes) else {
            check(false, "memory for the object tables");
            return;
        };
        let frames: Vec<u64> = (0..bytes.div_ceil(PAGE)).map(|i| mem.addr(i * PAGE)).collect();
        let Some((depth, base, pt)) = page_tables(&frames) else {
            check(false, "page tables for the object tables");
            return;
        };
        c.cmd(CMD_SET_OTABLE_BASE64, &[ty, base as u32, (base >> 32) as u32, bytes as u32, 0, depth]);
        tables.push((mem, pt));
    }
    *DEV.lock() = Some(Dev {
        info,
        mobs: Ids::new(1, OTABLES[OT_MOB].1),
        surfaces: Ids::new(1, OTABLES[OT_SURFACE].1),
        contexts: Ids::new(0, OTABLES[OT_DXCONTEXT].1),
        flight: VecDeque::new(),
        spare: Vec::new(),
        next_seqno: 1,
        done_seqno: 0,
        last_error: None,
        head_since: 0,
    });
    if !check(run(&c, None), "object tables set") {
        *DEV.lock() = None;
        return;
    }
    *TABLES.lock() = tables;
    selftest();
    if rs2_ddk::svga3d::register(Device) {
        log!("svga3d: registered for programs (RS2API 713-715)");
    }
}

/// The object tables' memory and page tables (the device's for good, until
/// [`shutdown`]).
static TABLES: SpinLock<Vec<(Dma, Vec<Dma>)>> = SpinLock::new(Vec::new());
/// Programs' MOBs (their page tables) by id.
static MOBS: SpinLock<BTreeMap<u32, Mob>> = SpinLock::new(BTreeMap::new());
/// Programs' DX contexts by id.
static CONTEXTS: SpinLock<BTreeMap<u32, DxContext>> = SpinLock::new(BTreeMap::new());

/// Unloading: wait for the device (a few seconds at most), take the object
/// tables away and stop context 0; then the memory goes.
pub fn shutdown() {
    if DEV.lock().is_none() {
        return;
    }
    wait(last_seqno(), LOST_MS);
    let mut c = Cmds::default();
    for &(ty, _, _) in &OTABLES {
        c.cmd(CMD_SET_OTABLE_BASE64, &[ty, 0, 0, 0, 0, INVALID_ID]);
    }
    let ok = run(&c, None);
    let stopped = device_command(&[DC_CMD_START_STOP_CONTEXT, 0, CB_CONTEXT_0]);
    log!("svga3d: object tables cleared {}, context 0 stopped {}", ok, stopped);
    *DEV.lock() = None;
    MOBS.lock().clear();
    CONTEXTS.lock().clear();
    TABLES.lock().clear();
}

/// The device for the kernel's program interface.
struct Device;

impl Svga3d for Device {
    fn info(&self) -> (Svga3dInfo, Vec<u32>) {
        let Some(i) = info() else { return (Svga3dInfo::default(), Vec::new()) };
        let flags = [(i.dx, rs2_ddk::SVGA3D_DX), (i.sm41, rs2_ddk::SVGA3D_SM41), (i.sm5, rs2_ddk::SVGA3D_SM5), (i.gl43, rs2_ddk::SVGA3D_GL43)]
            .iter()
            .filter(|f| f.0)
            .fold(0, |a, f| a | f.1);
        let out = Svga3dInfo {
            caps: i.caps,
            cap2: i.cap2,
            gb_memory: i.gb_memory,
            cb_max: i.cb_max as u64,
            mob_max: i.mob_max,
            flags,
            devcaps: i.devcaps.len() as u32,
            _reserved: 0,
        };
        (out, i.devcaps)
    }

    fn submit(&self, cmds: &[u8], dx: Option<u32>) -> Result<u32, u32> {
        if cmds.is_empty() {
            return Ok(last_seqno());
        }
        submit(cmds, dx)
    }

    fn done_seqno(&self) -> u32 {
        done_seqno()
    }

    fn last_seqno(&self) -> u32 {
        last_seqno()
    }

    fn mob_define(&self, frames: &[u64], size: u32) -> Result<u32, u32> {
        let mob = Mob::define(frames, size).ok_or(err::NOT_ENOUGH_MEMORY)?;
        let id = mob.id;
        MOBS.lock().insert(id, mob);
        Ok(id)
    }

    fn mob_destroy(&self, id: u32) {
        let mob = MOBS.lock().remove(&id);
        if let Some(m) = mob {
            m.destroy();
        }
    }

    fn surface_create(&self, desc: &Svga3dSurface, mob: u32) -> Result<u32, u32> {
        surface_create(desc, mob)
    }

    fn surface_unbind(&self, sid: u32) -> bool {
        surface_unbind(sid)
    }

    fn surface_destroy(&self, sid: u32) {
        surface_destroy(sid)
    }

    fn context_create(&self) -> Result<u32, u32> {
        let ctx = DxContext::create().ok_or(err::NOT_ENOUGH_MEMORY)?;
        let id = ctx.id;
        CONTEXTS.lock().insert(id, ctx);
        Ok(id)
    }

    fn context_destroy(&self, id: u32) {
        let ctx = CONTEXTS.lock().remove(&id);
        if let Some(c) = ctx {
            c.destroy();
        }
    }
}

/// Check the path once, through what programs use: a DX context with its
/// object tables, a 64x64 render target bound to a MOB, a view on it
/// cleared to (0.25, 0.5, 0.75, 1) and read back into the MOB, whose pixels
/// must then be 0xff4080bf; then everything destroyed again.
fn selftest() {
    const DIM: usize = 64;
    const SURFACE_B8G8R8A8_UNORM: u32 = 141;
    const SURFACE_HINT_RENDERTARGET: u64 = 1 << 6;
    const SURFACE_BIND_RENDER_TARGET: u64 = 1 << 24;
    const RESOURCE_TEXTURE2D: u32 = 3;
    let Some(ctx) = DxContext::create() else {
        check(false, "a DX context with its object tables");
        return;
    };
    check(true, "a DX context with its object tables");
    let Some(pixels) = KernelMob::new(DIM * DIM * 4) else {
        check(false, "a MOB for the render target");
        ctx.destroy();
        return;
    };
    for p in 0..DIM * DIM {
        unsafe { (pixels.mem.ptr(p * 4) as *mut u32).write_volatile(0x1234_5678) };
    }
    let desc = SurfaceDesc {
        flags: SURFACE_HINT_RENDERTARGET | SURFACE_BIND_RENDER_TARGET,
        format: SURFACE_B8G8R8A8_UNORM,
        mip_levels: 1,
        multisample_count: 0,
        multisample_pattern: 0,
        quality_level: 0,
        autogen_filter: 0,
        size: [DIM as u32, DIM as u32, 1],
        array_size: 1,
        buffer_byte_stride: 0,
        _reserved: 0,
    };
    let Ok(sid) = surface_create(&desc, pixels.mob.id) else {
        check(false, "a 64x64 render target bound to its MOB");
        pixels.destroy();
        ctx.destroy();
        return;
    };
    check(true, "a 64x64 render target bound to its MOB");
    let f = |v: f32| v.to_bits();
    let mut c = Cmds::default();
    c.cmd(CMD_DX_DEFINE_RENDERTARGET_VIEW, &[0, sid, SURFACE_B8G8R8A8_UNORM, RESOURCE_TEXTURE2D, 0, 0, 1])
        .cmd(CMD_DX_CLEAR_RENDERTARGET_VIEW, &[0, f(0.25), f(0.5), f(0.75), f(1.0)])
        .cmd(CMD_READBACK_GB_SURFACE, &[sid]);
    if check(run(&c, Some(ctx.id)), "view defined, cleared and read back in one fenced buffer") {
        let want = 0xff40_80bfu32;
        let mut bad = 0;
        for p in 0..DIM * DIM {
            let v = unsafe { (pixels.mem.ptr(p * 4) as *const u32).read_volatile() };
            let close = (0..4).all(|i| ((v >> (8 * i)) & 0xff).abs_diff((want >> (8 * i)) & 0xff) <= 1);
            bad += (!close) as u32;
        }
        let first = unsafe { (pixels.mem.ptr(0) as *const u32).read_volatile() };
        log!("svga3d selftest: pixel 0 = {first:#010x}, {bad} of {} wrong (want {want:#010x})", DIM * DIM);
        check(bad == 0, "the cleared pixels in guest memory");
    }
    check(surface_unbind(sid), "surface unbound");
    surface_destroy(sid);
    pixels.destroy();
    ctx.destroy();
    log!("svga3d selftest: done (fence {}); object tables and context 0 stay on for programs", done_seqno());
}
