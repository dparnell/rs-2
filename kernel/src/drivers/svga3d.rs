//! VMware SVGA3D on the SVGA II adapter: the DX path (guest-backed objects,
//! command buffers, DX contexts) that Linux's vmwgfx drives and Mesa's svga
//! driver needs (docs/GPU.md, "VMware SVGA3D").
//!
//! This first stage brings the path up and checks it once, when the
//! driver takes the adapter over for PM ([`selftest`]): command buffers
//! (`SVGA_REG_COMMAND_LOW/HIGH`, context 0 started through the device
//! context), the object tables (OTables: MOBs, surfaces, contexts,
//! shaders, screen targets, DX contexts), memory objects (MOBs: guest
//! pages through 64-bit page tables), a DX context bound to its MOB with
//! a render-target-view table (COTable), a guest-backed 64x64 B8G8R8A8
//! surface, a render-target view on it cleared to (0.25, 0.5, 0.75, 1),
//! and a readback into the surface's MOB, whose pixels must then be
//! 0xff4080bf. It logs "svga3d selftest: PASS/FAIL ..." lines; a command
//! buffer the device rejects logs its status and the command at fault.
//!
//! Command buffers are polled here (SVGA_CB_FLAG_NO_IRQ); interrupts,
//! a program interface (like virtio-gpu's RS2API 710-712) and Mesa's svga
//! winsys come next.

use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, Ordering};

use crate::arch::{inl, outl};
use crate::drivers::virtio::queue::Dma;

const REG_COMMAND_LOW: u32 = 48;
const REG_COMMAND_HIGH: u32 = 49;

const CB_CONTEXT_0: u32 = 0;
const CB_CONTEXT_DEVICE: u32 = 0x3f;
const CB_FLAG_NO_IRQ: u32 = 1;
const CB_FLAG_DX_CONTEXT: u32 = 2;
const CB_STATUS_COMPLETED: u32 = 1;
const DC_CMD_START_STOP_CONTEXT: u32 = 1;
const CB_HEADER: usize = 64;

const CMD_DESTROY_GB_MOB: u32 = 1094;
const CMD_DEFINE_GB_SURFACE: u32 = 1097;
const CMD_DESTROY_GB_SURFACE: u32 = 1098;
const CMD_BIND_GB_SURFACE: u32 = 1099;
const CMD_READBACK_GB_SURFACE: u32 = 1104;
const CMD_SET_OTABLE_BASE: u32 = 1091;
const CMD_SET_OTABLE_BASE64: u32 = 1115;
const MOBFMT_INVALID: u32 = u32::MAX;
const CMD_DEFINE_GB_MOB64: u32 = 1135;
const CMD_DX_DEFINE_CONTEXT: u32 = 1143;
const CMD_DX_DESTROY_CONTEXT: u32 = 1144;
const CMD_DX_BIND_CONTEXT: u32 = 1145;
const CMD_DX_CLEAR_RENDERTARGET_VIEW: u32 = 1176;
const CMD_DX_DEFINE_RENDERTARGET_VIEW: u32 = 1187;
const CMD_DX_SET_COTABLE: u32 = 1207;

/// MOB page-table formats (64-bit page numbers).
const MOBFMT_PT64_0: u32 = 4;
const MOBFMT_PT64_1: u32 = 5;

/// Object tables: type, entries, entry size. Not the screen-target table:
/// the display stays on the legacy framebuffer rs2's 2D driver uses.
const OTABLES: [(u32, usize, usize); 5] = [
    (0, 1024, 16), // MOB
    (1, 1024, 64), // surface
    (2, 256, 8),   // context
    (3, 1024, 16), // shader
    (5, 256, 8),   // DX context
];

const SURFACE_B8G8R8A8_UNORM: u32 = 141;
const SURFACE_HINT_RENDERTARGET: u32 = 1 << 6;
const SURFACE_BIND_RENDER_TARGET: u32 = 1 << 24;
const RESOURCE_TEXTURE2D: u32 = 3;
const COTABLE_RTVIEW: u32 = 0;
/// SVGADXContextMobFormat.
const DX_CONTEXT_MOB_SIZE: usize = 8192;

const PAGE: usize = 4096;
const WAIT_MS: u64 = 2000;

static DONE: AtomicBool = AtomicBool::new(false);
/// Each command buffer's id (vmwgfx numbers them from 0 too).
static NEXT_ID: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);

fn reg_write(io: u16, reg: u32, v: u32) {
    unsafe {
        outl(io, reg);
        outl(io + 1, v);
    }
}

fn reg_read(io: u16, reg: u32) -> u32 {
    unsafe {
        outl(io, reg);
        inl(io + 1)
    }
}

/// A command stream: SVGA3D commands (id, size in bytes, body).
#[derive(Default)]
struct Cmds(Vec<u32>);

impl Cmds {
    fn cmd(&mut self, id: u32, body: &[u32]) -> &mut Self {
        self.0.push(id);
        self.0.push((body.len() * 4) as u32);
        self.0.extend_from_slice(body);
        self
    }

    fn bytes(&self) -> Vec<u8> {
        self.0.iter().flat_map(|w| w.to_le_bytes()).collect()
    }
}

/// A memory object: contiguous guest pages and the page table that
/// describes them to the device.
struct Mob {
    id: u32,
    mem: Dma,
    size: usize,
    /// The page table (None: one page, PT64_0 points at it).
    _pt: Option<Dma>,
    depth: u32,
    base_ppn: u64,
}

/// Pages for an object of `size` bytes, with a 64-bit page table when it
/// has more than one page (at most 512: one table page).
fn backing(size: usize) -> Option<(Dma, Option<Dma>, u32, u64)> {
    let mem = Dma::new(size.max(1))?;
    let pages = size.div_ceil(PAGE).max(1);
    if pages == 1 {
        let ppn = mem.addr(0) >> 12;
        return Some((mem, None, MOBFMT_PT64_0, ppn));
    }
    if pages > 512 {
        return None;
    }
    let pt = Dma::new(PAGE)?;
    for i in 0..pages {
        let ppn = mem.addr(i * PAGE) >> 12;
        unsafe { (pt.ptr(i * 8) as *mut u64).write_volatile(ppn) };
    }
    let base = pt.addr(0) >> 12;
    Some((mem, Some(pt), MOBFMT_PT64_1, base))
}

impl Mob {
    fn new(id: u32, size: usize) -> Option<Mob> {
        let (mem, pt, depth, base_ppn) = backing(size)?;
        Some(Mob { id, mem, size, _pt: pt, depth, base_ppn })
    }

    /// DEFINE_GB_MOB64.
    fn define(&self, c: &mut Cmds) {
        c.cmd(CMD_DEFINE_GB_MOB64, &[self.id, self.depth, self.base_ppn as u32, (self.base_ppn >> 32) as u32, self.size as u32]);
    }
}

/// Submit `cmds` as one command buffer on `context` (for a DX context's
/// commands: `dx` is its id) and wait for it. Err((status, offset of the
/// command at fault)).
fn submit(io: u16, context: u32, dx: Option<u32>, cmds: &[u8]) -> Result<(), (u32, u32)> {
    let mem = Dma::new(CB_HEADER + cmds.len()).ok_or((0, 0))?;
    mem.write(CB_HEADER, cmds);
    let flags = CB_FLAG_NO_IRQ | if dx.is_some() { CB_FLAG_DX_CONTEXT } else { 0 };
    let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
    let pa = mem.addr(CB_HEADER);
    let words: [u32; 16] = [
        0,                         // status
        0,                         // errorOffset
        id as u32,                 // id (low)
        (id >> 32) as u32,         // id (high)
        flags,                     // flags
        cmds.len() as u32,         // length
        pa as u32,                 // ptr.pa (low)
        (pa >> 32) as u32,         // ptr.pa (high)
        0,                         // offset
        dx.unwrap_or(0),           // dxContext (0 unless DX_CONTEXT, as vmwgfx)
        0, 0, 0, 0, 0, 0,          // mustBeZero
    ];
    for (i, w) in words.iter().enumerate() {
        unsafe { (mem.ptr(i * 4) as *mut u32).write_volatile(*w) };
    }
    let header = mem.addr(0);
    reg_write(io, REG_COMMAND_HIGH, (header >> 32) as u32);
    reg_write(io, REG_COMMAND_LOW, header as u32 | context);
    let status = || unsafe { (mem.ptr(0) as *const u32).read_volatile() };
    let start = crate::irq::uptime_ms();
    while status() == 0 {
        if crate::irq::uptime_ms().saturating_sub(start) > WAIT_MS {
            return Err((0, 0));
        }
        core::hint::spin_loop();
    }
    let s = status();
    if s == CB_STATUS_COMPLETED {
        Ok(())
    } else {
        Err((s, unsafe { (mem.ptr(4) as *const u32).read_volatile() }))
    }
}

/// [`submit`], logging a failure: the status and the command at fault.
fn run(io: u16, what: &str, dx: Option<u32>, c: &Cmds) -> bool {
    let bytes = c.bytes();
    match submit(io, CB_CONTEXT_0, dx, &bytes) {
        Ok(()) => true,
        Err((0, _)) => {
            crate::println!("svga3d selftest: FAIL: {what}: no answer from the device");
            false
        }
        Err((status, off)) => {
            let id = bytes.get(off as usize..off as usize + 4).map_or(0, |b| u32::from_le_bytes(b.try_into().unwrap()));
            crate::println!("svga3d selftest: FAIL: {what}: command buffer status {status}, at byte {off} (command {id})");
            false
        }
    }
}

fn check(ok: bool, what: &str) -> bool {
    crate::println!("svga3d selftest: {}: {what}", if ok { "PASS" } else { "FAIL" });
    ok
}

/// Bring the DX path up and check it once (see the module documentation).
/// `io` is the adapter's register port; it must be enabled, with its FIFO
/// configured.
pub fn selftest(io: u16, caps: u32) {
    const CAP_COMMAND_BUFFERS: u32 = 0x0100_0000;
    const CAP_GBOBJECTS: u32 = 0x0800_0000;
    const CAP_DX: u32 = 0x1000_0000;
    let need = CAP_COMMAND_BUFFERS | CAP_GBOBJECTS | CAP_DX;
    if caps & need != need || DONE.swap(true, Ordering::AcqRel) {
        return;
    }
    crate::println!("svga3d selftest: start");

    // Context 0 of the command buffers, through the device context.
    let dc: Vec<u8> = [DC_CMD_START_STOP_CONTEXT, 1, CB_CONTEXT_0].iter().flat_map(|w| w.to_le_bytes()).collect();
    if !check(submit(io, CB_CONTEXT_DEVICE, None, &dc).is_ok(), "command buffer context 0 started") {
        return;
    }

    // The object tables. They stay set: the device keeps using them.
    let mut tables = Vec::new();
    let mut c = Cmds::default();
    for &(ty, n, size) in &OTABLES {
        let Some((mem, pt, depth, base)) = backing(n * size) else {
            check(false, "memory for the object tables");
            return;
        };
        c.cmd(CMD_SET_OTABLE_BASE64, &[ty, base as u32, (base >> 32) as u32, (n * size) as u32, 0, depth]);
        tables.push((mem, pt));
    }
    if !check(run(io, "SET_OTABLE_BASE64", None, &c), "object tables set") {
        teardown(io);
        return;
    }
    test(io);
    // Experiment (docs/GPU.md, "VMware SVGA3D"): the tables, without a
    // screen-target table, stay set and context 0 running, as 3D programs
    // will need them. Does the legacy framebuffer keep showing?
    core::mem::forget(tables);
    crate::println!("svga3d selftest: done; object tables (no screen-target table) and context 0 left on");
}

#[allow(dead_code)]
/// Leave the device as the 2D driver had it: the object tables taken down
/// (SET_OTABLE_BASE with an invalid depth, as vmwgfx does) and command
/// buffer context 0 stopped. With them left set, VMware showed a black
/// screen and a pointer that did not move once PM started.
fn teardown(io: u16) {
    let mut c = Cmds::default();
    for &(ty, _, _) in &OTABLES {
        c.cmd(CMD_SET_OTABLE_BASE, &[ty, 0, 0, 0, MOBFMT_INVALID]);
    }
    check(run(io, "SET_OTABLE_BASE (take down)", None, &c), "object tables taken down");
    let dc: Vec<u8> = [DC_CMD_START_STOP_CONTEXT, 0, CB_CONTEXT_0].iter().flat_map(|w| w.to_le_bytes()).collect();
    check(submit(io, CB_CONTEXT_DEVICE, None, &dc).is_ok(), "command buffer context 0 stopped");
}

/// The test proper, with the object tables set.
fn test(io: u16) {

    // MOBs: the DX context's state, its render-target-view table, the
    // surface's pixels.
    const DIM: usize = 64;
    let (Some(ctx_mob), Some(rtv_mob), Some(surf_mob)) =
        (Mob::new(1, DX_CONTEXT_MOB_SIZE), Mob::new(2, PAGE), Mob::new(3, DIM * DIM * 4))
    else {
        check(false, "memory for the MOBs");
        return;
    };
    let mut c = Cmds::default();
    ctx_mob.define(&mut c);
    rtv_mob.define(&mut c);
    surf_mob.define(&mut c);
    if !check(run(io, "DEFINE_GB_MOB64", None, &c), "three MOBs defined") {
        return;
    }

    // A DX context with its render-target-view table, and the surface.
    let (cid, sid, rtv) = (1u32, 1u32, 0u32);
    let mut c = Cmds::default();
    c.cmd(CMD_DX_DEFINE_CONTEXT, &[cid])
        .cmd(CMD_DX_BIND_CONTEXT, &[cid, ctx_mob.id, 0])
        .cmd(CMD_DX_SET_COTABLE, &[cid, rtv_mob.id, COTABLE_RTVIEW, 0])
        .cmd(
            CMD_DEFINE_GB_SURFACE,
            &[sid, SURFACE_HINT_RENDERTARGET | SURFACE_BIND_RENDER_TARGET, SURFACE_B8G8R8A8_UNORM, 1, 0, 0, DIM as u32, DIM as u32, 1],
        )
        .cmd(CMD_BIND_GB_SURFACE, &[sid, surf_mob.id]);
    if !check(run(io, "DX context and surface", None, &c), "DX context, its view table, a 64x64 render target") {
        return;
    }
    for p in 0..DIM * DIM {
        unsafe { (surf_mob.mem.ptr(p * 4) as *mut u32).write_volatile(0x1234_5678) };
    }

    // In the DX context: a view on the surface, cleared.
    let f = |v: f32| v.to_bits();
    let mut c = Cmds::default();
    c.cmd(CMD_DX_DEFINE_RENDERTARGET_VIEW, &[rtv, sid, SURFACE_B8G8R8A8_UNORM, RESOURCE_TEXTURE2D, 0, 0, 1])
        .cmd(CMD_DX_CLEAR_RENDERTARGET_VIEW, &[rtv, f(0.25), f(0.5), f(0.75), f(1.0)]);
    if !check(run(io, "DX view and clear", Some(cid), &c), "render-target view defined and cleared") {
        return;
    }

    // Back to guest memory, then the pixels.
    let mut c = Cmds::default();
    c.cmd(CMD_READBACK_GB_SURFACE, &[sid]);
    if !check(run(io, "READBACK_GB_SURFACE", None, &c), "surface read back into its MOB") {
        return;
    }
    let want = 0xff40_80bfu32;
    let mut bad = 0;
    for p in 0..DIM * DIM {
        let v = unsafe { (surf_mob.mem.ptr(p * 4) as *const u32).read_volatile() };
        let close = (0..4).all(|i| {
            let (a, b) = ((v >> (8 * i)) & 0xff, (want >> (8 * i)) & 0xff);
            a.abs_diff(b) <= 1
        });
        bad += (!close) as u32;
    }
    let first = unsafe { (surf_mob.mem.ptr(0) as *const u32).read_volatile() };
    crate::println!("svga3d selftest: pixel 0 = {first:#010x}, {bad} of {} wrong (want {want:#010x})", DIM * DIM);
    check(bad == 0, "the cleared pixels in guest memory");

    // Clean up (the object tables stay).
    let mut c = Cmds::default();
    c.cmd(CMD_DESTROY_GB_SURFACE, &[sid])
        .cmd(CMD_DX_DESTROY_CONTEXT, &[cid])
        .cmd(CMD_DESTROY_GB_MOB, &[surf_mob.id])
        .cmd(CMD_DESTROY_GB_MOB, &[rtv_mob.id])
        .cmd(CMD_DESTROY_GB_MOB, &[ctx_mob.id]);
    check(run(io, "clean up", None, &c), "surface, context and MOBs destroyed");
}
