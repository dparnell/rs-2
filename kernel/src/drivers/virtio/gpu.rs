//! virtio-gpu: the paravirtual display of QEMU/KVM (`virtio-vga`,
//! `virtio-gpu-pci`), driven in 2D mode.
//!
//! The device has no framebuffer of its own: the driver creates a 2D
//! resource on the host (B8G8R8X8, i.e. BGRX in memory, the format the
//! screens and PM call 1), backs it with guest memory, and shows it on
//! scanout 0. The backing is one physically contiguous block of RAM, so it
//! is an ordinary linear framebuffer for `screen` and for PM processes
//! (which map it through `display`). The host only sees what the driver
//! copies over: TRANSFER_TO_HOST_2D moves a rectangle from the backing
//! into the resource and RESOURCE_FLUSH puts it on the display.
//!
//! The timer tick copies what changed about 60 times a second: the
//! damaged rectangles ([`crate::display::take_damage`]: rows the text
//! screens drew, areas PM reports with `Rs2UpdateDisplay`), each with a
//! TRANSFER_TO_HOST_2D and a RESOURCE_FLUSH. Tick commands are queued
//! without waiting (from a page of command slots) and reaped on the next
//! tick; commands from thread context (setting a mode) busy-wait for the
//! device under the driver's spin lock.
//!
//! The device is reset when the driver attaches, which ends whatever the
//! firmware showed (OVMF's GOP draws on `virtio-vga` through its VGA
//! compatible framebuffer; on `virtio-gpu-pci` it only offers Blt, so the
//! loader finds no framebuffer and the screens start here). The mode the
//! driver sets is `video=WxH` from the kernel command line if given, else
//! the size of the firmware's framebuffer (what the loader picked), else
//! the display's preferred size from GET_DISPLAY_INFO (QEMU: its `xres` x
//! `yres`, 1280x800 by default). Any size works (the host scales the
//! resource to its window); [`set_mode`] changes it. When PM maps the
//! framebuffer ([`pm_area`]) the backing grows to what the largest of
//! [`modes`] needs, and from then on every mode uses that memory (a new
//! resource on the same backing), so PM's mapping stays valid. When the
//! host's display configuration changes (its window resized, with
//! QEMU's `zoom-to-fit` off) PM is told and switches to the new
//! preferred size.
//!
//! The mouse pointer can be a hardware cursor (the cursor queue): PM's
//! server defines its image once ([`define_cursor`], a 64x64 B8G8R8A8
//! resource) and the timer tick moves it to where the pointer is
//! ([`move_cursor`]), so it follows the mouse whatever the applications
//! do.
//!
//! 3D (virgl): when the device offers VIRTIO_GPU_F_VIRGL (QEMU's
//! `virtio-gpu-gl-pci` with virglrenderer on the host) the driver takes it
//! and VIRTIO_GPU_F_CONTEXT_INIT, reads the capability sets, and gives
//! [`crate::api::gpu`] contexts, 3D resources backed by guest pages,
//! transfers and command submission. Transfers and SUBMIT_3D are fenced
//! (VIRTIO_GPU_FLAG_FENCE): they go on the control queue without waiting,
//! and the device returns them once the host's GPU has done the work, so
//! a returned fenced command is a signalled fence. Fence numbers rise on
//! one timeline for all contexts (the host retires them in order), so
//! [`fence_done`] compares with the highest one returned.
//!
//! A full-screen 3D program's frames can be shown without copying them:
//! [`scanout_3d`] puts its 3D resource on scanout 0 (SET_SCANOUT, then
//! RESOURCE_FLUSH each frame) in place of the framebuffer. Anything else
//! that wants the screen puts the framebuffer back ([`end_scanout_3d`]):
//! PM drawing on it (`display::present`), other damage on the tick (a
//! text session), a mode switch, the resource going away.

use alloc::vec;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};

use bootinfo::Framebuffer;

use super::pci::Device;
use super::queue::{Buf, Dma, Virtqueue};
use crate::sync::SpinLock;

// Command and response types.
const CMD_GET_DISPLAY_INFO: u32 = 0x0100;
const CMD_RESOURCE_CREATE_2D: u32 = 0x0101;
const CMD_RESOURCE_UNREF: u32 = 0x0102;
const CMD_SET_SCANOUT: u32 = 0x0103;
const CMD_RESOURCE_FLUSH: u32 = 0x0104;
const CMD_TRANSFER_TO_HOST_2D: u32 = 0x0105;
const CMD_RESOURCE_ATTACH_BACKING: u32 = 0x0106;
const CMD_GET_CAPSET_INFO: u32 = 0x0108;
const CMD_GET_CAPSET: u32 = 0x0109;
const CMD_CTX_CREATE: u32 = 0x0200;
const CMD_CTX_DESTROY: u32 = 0x0201;
const CMD_CTX_ATTACH_RESOURCE: u32 = 0x0202;
const CMD_CTX_DETACH_RESOURCE: u32 = 0x0203;
const CMD_RESOURCE_CREATE_3D: u32 = 0x0204;
const CMD_TRANSFER_TO_HOST_3D: u32 = 0x0205;
const CMD_TRANSFER_FROM_HOST_3D: u32 = 0x0206;
const CMD_SUBMIT_3D: u32 = 0x0207;
const RESP_OK_CAPSET_INFO: u32 = 0x1102;
const RESP_OK_CAPSET: u32 = 0x1103;
const RESP_OK_MAP_INFO: u32 = 0x1106;
const CMD_RESOURCE_CREATE_BLOB: u32 = 0x010c;
const CMD_RESOURCE_MAP_BLOB: u32 = 0x0208;
const CMD_RESOURCE_UNMAP_BLOB: u32 = 0x0209;
/// Feature bits: 3D (virgl) and context types (CTX_CREATE's context_init).
const F_VIRGL: u64 = 1 << 0;
const F_RESOURCE_BLOB: u64 = 1 << 3;
const F_CONTEXT_INIT: u64 = 1 << 4;
/// The host-visible shared memory region (VIRTIO_GPU_SHM_ID_HOST_VISIBLE)
/// that MAP_BLOB maps host resources into.
const SHM_HOST_VISIBLE: u8 = 1;
/// Where MAP_BLOB puts resources in it: a multiple of this (the host's
/// pages may be 16 KB: Apple Silicon).
pub const HOSTMEM_ALIGN: u64 = 64 * 1024;
/// ctrl_hdr.flags: the command carries a fence.
const FLAG_FENCE: u32 = 1;
/// The header's ring_idx is valid (fences on that ring of the context:
/// VIRTIO_GPU_FLAG_INFO_RING_IDX, with F_CONTEXT_INIT).
const FLAG_INFO_RING_IDX: u32 = 2;
/// Configuration: num_capsets.
const CFG_NUM_CAPSETS: usize = 12;
const CMD_UPDATE_CURSOR: u32 = 0x0300;
const CMD_MOVE_CURSOR: u32 = 0x0301;
/// VIRTIO_GPU_FORMAT_B8G8R8A8_UNORM (a cursor's pixels: 0xAARRGGBB).
const FORMAT_B8G8R8A8: u32 = 1;
/// Cursor resources are 64x64.
pub const CURSOR_DIM: u32 = 64;
const RESP_OK_NODATA: u32 = 0x1100;
const RESP_OK_DISPLAY_INFO: u32 = 0x1101;

/// VIRTIO_GPU_FORMAT_B8G8R8X8_UNORM: bytes B, G, R, X.
const FORMAT_B8G8R8X8: u32 = 2;
/// Framebuffer.format of that layout (BGRX).
const FB_BGRX: u32 = 1;

/// struct virtio_gpu_ctrl_hdr.
const HDR: usize = 24;
const MAX_SCANOUTS: usize = 16;

// Offsets in the command page: synchronous request and response.
const SYNC_REQ: usize = 0;
const SYNC_RESP: usize = 0x400;
/// Tick commands: slots in a page of their own (request, then the
/// response at +RESP_AT), two per rectangle.
const SLOT: usize = 0x80;
const RESP_AT: usize = 0x40;
/// Rectangles copied per tick at most (the rest wait for the next).
const TICK_RECTS: usize = 12;
/// Control queue size (two descriptors per command).
const QUEUE_SIZE: u16 = 64;
/// struct virtio_gpu_update_cursor on the cursor queue (no response).
const CURSOR_REQ: usize = 0xa00;
const CURSOR_LEN: usize = HDR + 32;

/// Polls (each with an uncached register read) before a synchronous
/// command is given up.
const SYNC_POLLS: u32 = 5_000_000;
/// Configuration: events_read, events_clear; the display event.
const CFG_EVENTS_READ: usize = 0;
const CFG_EVENTS_CLEAR: usize = 4;
const EVENT_DISPLAY: u32 = 1;
/// Largest width or height accepted.
const MAX_DIM: u32 = 8192;

/// Sizes offered to a display settings dialog (those that fit in memory).
const MODES: [(u32, u32); 10] = [
    (640, 480),
    (800, 600),
    (1024, 768),
    (1152, 864),
    (1280, 800),
    (1280, 1024),
    (1400, 1050),
    (1600, 1200),
    (1920, 1080),
    (1920, 1200),
];

/// A command on the control queue that nobody waits for: a tick's
/// transfer or flush, or a fenced 3D command (its buffers go when it
/// returns).
enum Inflight {
    Tick,
    Fenced { fence: u64, cmd: u32, mem: Dma, resp: usize },
}

/// A capability set the host offers (GET_CAPSET_INFO).
#[derive(Clone, Copy, Debug)]
pub struct Capset {
    pub id: u32,
    pub max_version: u32,
    pub max_size: u32,
}

/// RESOURCE_CREATE_3D's parameters (Gallium's: `pipe_texture_target`,
/// virgl format, bind flags, ...).
#[derive(Clone, Copy, Debug, Default)]
pub struct Create3d {
    pub target: u32,
    pub format: u32,
    pub bind: u32,
    pub width: u32,
    pub height: u32,
    pub depth: u32,
    pub array_size: u32,
    pub last_level: u32,
    pub nr_samples: u32,
    pub flags: u32,
}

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

struct Gpu {
    dev: Device,
    q: Virtqueue,
    /// Command and response buffers.
    mem: Dma,
    /// Command slots of tick flushes.
    tick_mem: Dma,
    /// Tick commands on the queue, not yet returned.
    pending: u32,
    /// The resource on scanout 0 and its backing (the framebuffer), and
    /// the backing's size (it may be larger than the mode, once PM has
    /// mapped it: every mode then uses it).
    resource: u32,
    backing: Option<Dma>,
    backing_size: usize,
    width: u32,
    height: u32,
    next_id: u32,
    /// The display's preferred size.
    preferred: (u32, u32),
    /// The cursor queue, the cursor resource and its backing, the
    /// position and visibility last sent, a command on the queue.
    cursorq: Option<Virtqueue>,
    cursor: u32,
    cursor_backing: Option<Dma>,
    cursor_sent: Option<(u32, u32, bool)>,
    cursor_busy: bool,
    /// Commands on the control queue by descriptor head (see [`Inflight`]).
    inflight: Vec<Option<Inflight>>,
    /// 3D: VIRTIO_GPU_F_VIRGL and F_CONTEXT_INIT were negotiated; the
    /// capability sets; the next fence number.
    virgl: bool,
    context_init: bool,
    capsets: Vec<Capset>,
    next_fence: u64,
    /// VIRTIO_GPU_F_RESOURCE_BLOB was negotiated; the host-visible
    /// region (physical address, length) and its free ranges (offset,
    /// length), kept sorted.
    blob: bool,
    hostmem: Option<(u64, u64)>,
    hostmem_free: Vec<(u64, u64)>,
}

/// The highest fence that has signalled with every fence before it: what
/// [`fence_done`] reads without a lock (waiters check it while their wait
/// queue is locked).
static DONE_PREFIX: AtomicU64 = AtomicU64::new(0);
/// Bumped, and [`WAKE`] woken, whenever a fence signals (the control
/// queue's interrupt, or whoever collects it) or something else a GPU
/// waiter may wait for happens ([`wake_waiters`]: a syncobj signalled from
/// the CPU).
static WAKE_GEN: AtomicU64 = AtomicU64::new(0);
static WAKE: crate::task::WaitQueue = crate::task::WaitQueue::new();
/// The control queue's interrupt (None: no MSI-X, waits poll).
static CTRL_EVENT: crate::sync::Once<&'static crate::msi::Event> = crate::sync::Once::new();
/// Polls (a device register read each) [`wait_fence`] makes before it
/// sleeps.
const FENCE_SPIN_POLLS: u32 = 200;
/// Longest a waiter sleeps before looking again (a lost interrupt).
const WAKE_RECHECK_MS: u64 = 20;
/// Fences handed out and not yet returned. With rings (F_CONTEXT_INIT)
/// they come back in any order: a fence is done when it and every older
/// one are ([`fence_done`]).
static OUTSTANDING: SpinLock<alloc::collections::BTreeSet<u64>> = SpinLock::new(alloc::collections::BTreeSet::new());

static GPU: SpinLock<Option<Gpu>> = SpinLock::new(None);
/// The driver shows a framebuffer ([`tick`] has flushing to do).
static ACTIVE: AtomicBool = AtomicBool::new(false);
/// The 3D resource on scanout 0 in place of the framebuffer (0: none).
static SCANOUT_3D: AtomicU32 = AtomicU32::new(0);

impl Gpu {
    fn put(&self, off: usize, words: &[u32]) {
        for (i, w) in words.iter().enumerate() {
            unsafe { (self.mem.ptr(off + i * 4) as *mut u32).write_volatile(*w) };
        }
    }

    fn get(&self, off: usize) -> u32 {
        unsafe { (self.mem.ptr(off) as *const u32).read_volatile() }
    }

    /// Write a request (header of type `cmd`, then `body`) at `off`;
    /// returns its length.
    fn request(&self, off: usize, cmd: u32, body: &[u32]) -> usize {
        self.put(off, &[cmd, 0, 0, 0, 0, 0]);
        self.put(off + HDR, body);
        HDR + body.len() * 4
    }

    /// Collect returned buffers; true once `head` (if any) came back.
    fn reap(&mut self, head: Option<u16>) -> bool {
        let mut found = false;
        let mut fences = false;
        while let Some(u) = self.q.pop() {
            match self.inflight.get_mut(u.head as usize).and_then(|s| s.take()) {
                Some(Inflight::Tick) => self.pending = self.pending.saturating_sub(1),
                Some(Inflight::Fenced { fence, cmd, mem, resp }) => {
                    let r = unsafe { (mem.ptr(resp) as *const u32).read_volatile() };
                    if r != RESP_OK_NODATA {
                        crate::println!("virtio-gpu: fenced command {cmd:#x} failed ({r:#x})");
                    }
                    OUTSTANDING.lock().remove(&fence);
                    fences = true;
                }
                None => found |= Some(u.head) == head,
            }
        }
        if fences {
            let prefix = OUTSTANDING.lock().first().map_or(self.next_fence - 1, |&o| o - 1);
            DONE_PREFIX.fetch_max(prefix, Ordering::AcqRel);
            wake_waiters();
        }
        found
    }

    /// Wait until the queue has room for `n` descriptors (tick and fenced
    /// commands may fill it); false if it never does.
    fn room(&mut self, n: usize) -> bool {
        let pace = self.dev.status_reg();
        for _ in 0..SYNC_POLLS {
            if self.q.free_count() >= n {
                return true;
            }
            self.reap(None);
            pace.read8();
        }
        false
    }

    /// Put a chain on the queue and wait for the device to return it.
    fn call_bufs(&mut self, cmd: u32, bufs: &[Buf]) -> bool {
        if !self.room(bufs.len()) {
            crate::println!("virtio-gpu: no room on the queue for command {cmd:#x}");
            return false;
        }
        let Some(head) = self.q.add(bufs) else { return false };
        self.q.kick();
        let pace = self.dev.status_reg();
        for _ in 0..SYNC_POLLS {
            if self.reap(Some(head)) {
                return true;
            }
            pace.read8();
        }
        crate::println!("virtio-gpu: command {cmd:#x} timed out");
        false
    }

    /// Run a command and wait for the device: the response type (0 if the
    /// device did not answer). The response is at SYNC_RESP.
    fn call(&mut self, cmd: u32, body: &[u32], resp_len: usize) -> u32 {
        self.call_ctx(cmd, 0, body, resp_len)
    }

    /// [`Gpu::call`] for a command of 3D context `ctx`.
    fn call_ctx(&mut self, cmd: u32, ctx: u32, body: &[u32], resp_len: usize) -> u32 {
        let len = self.request(SYNC_REQ, cmd, body);
        self.put(SYNC_REQ + 16, &[ctx]);
        self.put(SYNC_RESP, &[0]);
        let bufs = [Buf::out(self.mem.addr(SYNC_REQ), len), Buf::into(self.mem.addr(SYNC_RESP), resp_len)];
        if self.call_bufs(cmd, &bufs) { self.get(SYNC_RESP) } else { 0 }
    }

    fn ok_ctx(&mut self, cmd: u32, ctx: u32, body: &[u32]) -> bool {
        let r = self.call_ctx(cmd, ctx, body, HDR);
        if r != RESP_OK_NODATA {
            crate::println!("virtio-gpu: command {cmd:#x} (context {ctx}) failed ({r:#x})");
        }
        r == RESP_OK_NODATA
    }

    /// Queue a fenced command of context `ctx` (header, `body`, then
    /// `data`) without waiting: its fence number.
    fn fenced(&mut self, cmd: u32, ctx: u32, body: &[u32], data: &[u8]) -> Option<u64> {
        self.fenced_ring(cmd, ctx, None, body, data)
    }

    /// [`Gpu::fenced`] on ring `ring` of the context (its own timeline on
    /// the host), when given.
    fn fenced_ring(&mut self, cmd: u32, ctx: u32, ring: Option<u8>, body: &[u32], data: &[u8]) -> Option<u64> {
        let len = HDR + body.len() * 4 + data.len();
        let resp = len.next_multiple_of(64);
        let mem = Dma::new(resp + HDR)?;
        let fence = self.next_fence;
        let (flags, ring_word) = match ring {
            Some(r) if self.context_init => (FLAG_FENCE | FLAG_INFO_RING_IDX, r as u32),
            _ => (FLAG_FENCE, 0),
        };
        let words = [cmd, flags, fence as u32, (fence >> 32) as u32, ctx, ring_word];
        for (i, w) in words.iter().chain(body.iter()).enumerate() {
            unsafe { (mem.ptr(i * 4) as *mut u32).write_volatile(*w) };
        }
        mem.write(HDR + body.len() * 4, data);
        if !self.room(2) {
            crate::println!("virtio-gpu: no room on the queue for command {cmd:#x}");
            return None;
        }
        let bufs = [Buf::out(mem.addr(0), len), Buf::into(mem.addr(resp), HDR)];
        let head = self.q.add(&bufs)?;
        self.next_fence += 1;
        OUTSTANDING.lock().insert(fence);
        self.inflight[head as usize] = Some(Inflight::Fenced { fence, cmd, mem, resp });
        self.q.kick();
        Some(fence)
    }

    fn ok(&mut self, cmd: u32, body: &[u32]) -> bool {
        let r = self.call(cmd, body, HDR);
        if r != RESP_OK_NODATA {
            crate::println!("virtio-gpu: command {cmd:#x} failed ({r:#x})");
        }
        r == RESP_OK_NODATA
    }

    /// GET_DISPLAY_INFO: the enabled scanouts' sizes.
    fn display_info(&mut self) -> Vec<(u32, u32)> {
        let mut v = Vec::new();
        if self.call(CMD_GET_DISPLAY_INFO, &[], HDR + MAX_SCANOUTS * 24) != RESP_OK_DISPLAY_INFO {
            return v;
        }
        for i in 0..MAX_SCANOUTS {
            let at = SYNC_RESP + HDR + i * 24;
            let (w, h, enabled) = (self.get(at + 8), self.get(at + 12), self.get(at + 16));
            if enabled != 0 && w != 0 && h != 0 {
                v.push((w, h));
            }
        }
        v
    }

    /// Create a resource backed by `backing` (`size` bytes; None: the
    /// current backing), show it on scanout 0 and copy it over. Returns
    /// the previous resource and backing (None if it stays).
    fn show(&mut self, w: u32, h: u32, backing: Option<(Dma, usize)>) -> Result<(u32, Option<Dma>), Option<Dma>> {
        let id = self.next_id;
        self.next_id += 1;
        let Some(addr) = backing.as_ref().map(|b| b.0.addr(0)).or(self.backing.as_ref().map(|b| b.addr(0))) else {
            return Err(backing.map(|b| b.0));
        };
        if !self.ok(CMD_RESOURCE_CREATE_2D, &[id, FORMAT_B8G8R8X8, w, h]) {
            return Err(backing.map(|b| b.0));
        }
        let len = w * h * 4;
        if !self.ok(CMD_RESOURCE_ATTACH_BACKING, &[id, 1, addr as u32, (addr >> 32) as u32, len, 0])
            || !self.ok(CMD_SET_SCANOUT, &[0, 0, w, h, 0, id])
        {
            self.ok(CMD_RESOURCE_UNREF, &[id, 0]);
            return Err(backing.map(|b| b.0));
        }
        let mut old = (self.resource, None);
        if let Some((b, size)) = backing {
            old.1 = self.backing.replace(b);
            self.backing_size = size;
        }
        self.resource = id;
        self.width = w;
        self.height = h;
        SCANOUT_3D.store(0, Ordering::Relaxed);
        self.ok(CMD_TRANSFER_TO_HOST_2D, &[0, 0, w, h, 0, 0, id, 0]);
        self.ok(CMD_RESOURCE_FLUSH, &[0, 0, w, h, id, 0]);
        Ok(old)
    }

    /// Put the framebuffer back on scanout 0 after [`scanout_3d`].
    fn unscan(&mut self) {
        if SCANOUT_3D.swap(0, Ordering::Relaxed) != 0 && self.resource != 0 {
            let (w, h, id) = (self.width, self.height, self.resource);
            self.ok(CMD_SET_SCANOUT, &[0, 0, w, h, 0, id]);
        }
    }

    /// Queue a transfer and a flush of each rectangle (left, top, right,
    /// bottom) without waiting; returns how many were queued.
    fn flush_rects(&mut self, rects: &[(u32, u32, u32, u32)]) -> usize {
        let (w, id) = (self.width, self.resource);
        if id == 0 {
            return rects.len();
        }
        let mut done = 0;
        for (i, &(x0, y0, x1, y1)) in rects.iter().take(TICK_RECTS).enumerate() {
            let (x1, y1) = (x1.min(w), y1.min(self.height));
            if x0 >= x1 || y0 >= y1 {
                done += 1;
                continue;
            }
            if self.q.free_count() < 4 {
                break;
            }
            let rect = [x0, y0, x1 - x0, y1 - y0];
            let off = (y0 as u64 * w as u64 + x0 as u64) * 4;
            let (xs, fs) = (2 * i * SLOT, (2 * i + 1) * SLOT);
            let t = &self.tick_mem;
            let put = |at: usize, words: &[u32]| {
                for (k, v) in words.iter().enumerate() {
                    unsafe { (t.ptr(at + k * 4) as *mut u32).write_volatile(*v) };
                }
            };
            put(xs, &[CMD_TRANSFER_TO_HOST_2D, 0, 0, 0, 0, 0, rect[0], rect[1], rect[2], rect[3], off as u32, (off >> 32) as u32, id, 0]);
            put(fs, &[CMD_RESOURCE_FLUSH, 0, 0, 0, 0, 0, rect[0], rect[1], rect[2], rect[3], id, 0]);
            let x = [Buf::out(t.addr(xs), HDR + 32), Buf::into(t.addr(xs + RESP_AT), HDR)];
            let f = [Buf::out(t.addr(fs), HDR + 24), Buf::into(t.addr(fs + RESP_AT), HDR)];
            let Some(hx) = self.q.add(&x) else { break };
            self.inflight[hx as usize] = Some(Inflight::Tick);
            self.pending += 1;
            if let Some(hf) = self.q.add(&f) {
                self.inflight[hf as usize] = Some(Inflight::Tick);
                self.pending += 1;
            }
            crate::display::count_update(rect[2], rect[3]);
            done += 1;
        }
        if done > 0 {
            self.q.kick();
        }
        done
    }

    /// Queue a cursor command (UPDATE with a new image, or MOVE); false if
    /// the previous one is still on the queue.
    fn cursor_cmd(&mut self, cmd: u32, x: u32, y: u32, resource: u32, hot: (u32, u32)) -> bool {
        let Some(q) = self.cursorq.as_mut() else { return false };
        while q.pop().is_some() {
            self.cursor_busy = false;
        }
        if self.cursor_busy {
            return false;
        }
        // Header, cursor_pos (scanout, x, y, padding), resource, hot spot.
        let words = [cmd, 0, 0, 0, 0, 0, 0, x, y, 0, resource, hot.0, hot.1, 0];
        for (i, w) in words.iter().enumerate() {
            unsafe { (self.mem.ptr(CURSOR_REQ + i * 4) as *mut u32).write_volatile(*w) };
        }
        let b = [Buf::out(self.mem.addr(CURSOR_REQ), CURSOR_LEN)];
        let Some(q) = self.cursorq.as_mut() else { return false };
        if q.add(&b).is_none() {
            return false;
        }
        q.kick();
        self.cursor_busy = true;
        true
    }

    fn framebuffer(&self) -> Option<Framebuffer> {
        let b = self.backing.as_ref()?;
        Some(Framebuffer {
            base: b.addr(0),
            size: self.width as u64 * self.height as u64 * 4,
            width: self.width,
            height: self.height,
            stride: self.width,
            format: FB_BGRX,
        })
    }
}

pub fn attach(mut dev: Device) {
    if dev.negotiate(F_VIRGL | F_RESOURCE_BLOB | F_CONTEXT_INIT).is_none() {
        return;
    }
    let (virgl, context_init, blob) = (dev.has(F_VIRGL), dev.has(F_CONTEXT_INIT), dev.has(F_RESOURCE_BLOB));
    let hostmem = if blob { dev.shared_memory(SHM_HOST_VISIBLE) } else { None };
    let (Some(q), Some(mem), Some(tick_mem)) = (dev.queue_irq(0, QUEUE_SIZE), Dma::new(4096), Dma::new(4096)) else {
        crate::println!("virtio-gpu {}: cannot set up the control queue", dev.name());
        dev.fail();
        return;
    };
    // The cursor queue (for a hardware mouse pointer), set up before the
    // device goes live.
    let cursorq = dev.queue(1, 16);
    dev.ready();
    let scanouts = dev.cfg32(8);
    let mut g = Gpu {
        dev,
        q,
        mem,
        tick_mem,
        pending: 0,
        resource: 0,
        backing: None,
        backing_size: 0,
        width: 0,
        height: 0,
        next_id: 1,
        preferred: (0, 0),
        cursorq,
        cursor: 0,
        cursor_backing: None,
        cursor_sent: None,
        cursor_busy: false,
        inflight: (0..QUEUE_SIZE).map(|_| None).collect(),
        virgl,
        context_init,
        capsets: Vec::new(),
        next_fence: 1,
        blob,
        hostmem,
        hostmem_free: hostmem.map(|(_, n)| alloc::vec![(0, n)]).unwrap_or_default(),
    };
    if virgl {
        let n = g.dev.cfg32(CFG_NUM_CAPSETS);
        for i in 0..n.min(16) {
            if g.call(CMD_GET_CAPSET_INFO, &[i, 0], HDR + 16) == RESP_OK_CAPSET_INFO {
                let at = SYNC_RESP + HDR;
                let c = Capset { id: g.get(at), max_version: g.get(at + 4), max_size: g.get(at + 8) };
                crate::println!("virtio-gpu: capset {} version {} ({} bytes)", c.id, c.max_version, c.max_size);
                g.capsets.push(c);
            }
        }
        crate::println!("virtio-gpu: 3D (virgl){}", if context_init { ", context types" } else { "" });
    }
    if blob {
        match hostmem {
            Some((p, n)) => crate::println!("virtio-gpu: blob resources, host-visible memory {} MB at {p:#x}", n >> 20),
            None => crate::println!("virtio-gpu: blob resources (no host-visible memory)"),
        }
    }
    let displays = g.display_info();
    g.preferred = displays.first().copied().unwrap_or((1024, 768));
    crate::println!(
        "virtio-gpu {}: {} scanout(s), display {}x{}",
        g.dev.name(),
        scanouts,
        g.preferred.0,
        g.preferred.1
    );
    let preferred = g.preferred;
    if let Some(ev) = g.q.event() {
        ev.set_hook(ctrl_interrupt);
        CTRL_EVENT.set(ev);
    }
    *GPU.lock() = Some(g);
    // video= if given, else what the firmware showed, else the display's
    // preferred size.
    let want = bootinfo::video_mode(crate::boot_info().cmdline());
    let fw = crate::screen::framebuffer().map(|f| (f.width, f.height));
    let (w, h) = want.or(fw).unwrap_or(preferred);
    if !set_mode(w, h) && (w, h) != preferred && !set_mode(preferred.0, preferred.1) {
        crate::println!("virtio-gpu: cannot set a mode");
    }
}

/// Whether the driver can change modes.
pub fn present() -> bool {
    GPU.lock().is_some()
}

/// Whether a `w` x `h` framebuffer would be a reasonable share of memory.
fn fits(w: u32, h: u32) -> bool {
    let pages = (w as u64 * h as u64 * 4).div_ceil(4096);
    (1..=MAX_DIM).contains(&w) && (1..=MAX_DIM).contains(&h) && pages * 4 <= crate::mm::phys::free_count()
}

/// Sizes [`set_mode`] can switch to (for a display settings dialog).
pub fn modes() -> Vec<(u32, u32)> {
    let preferred = match GPU.lock().as_ref() {
        Some(g) => g.preferred,
        None => return Vec::new(),
    };
    let mut v: Vec<(u32, u32)> = MODES.iter().copied().filter(|&(w, h)| fits(w, h)).collect();
    if !v.contains(&preferred) && fits(preferred.0, preferred.1) {
        v.push(preferred);
        v.sort_unstable();
    }
    v
}

/// Switch to `w` x `h` (32 bits per pixel, BGRX) and move the screens to
/// the new framebuffer. Once PM has mapped the framebuffer, every mode
/// uses the backing PM mapped ([`pm_area`]).
pub fn set_mode(w: u32, h: u32) -> bool {
    let reuse = crate::display::pm_mapped();
    match GPU.lock().as_ref() {
        Some(g) if reuse && (w as usize * h as usize * 4 > g.backing_size || w == 0 || h == 0 || w > MAX_DIM || h > MAX_DIM) => return false,
        Some(_) => {}
        None => return false,
    }
    if !reuse && !fits(w, h) {
        return false;
    }
    switch(w, h, (!reuse).then(|| w as usize * h as usize * 4))
}

/// Show a `w` x `h` mode, with a new backing of `size` bytes (allocated
/// and zeroed without holding the spin lock) or the current one.
fn switch(w: u32, h: u32, size: Option<usize>) -> bool {
    let backing = match size {
        Some(n) => match Dma::new(n) {
            Some(b) => Some((b, n)),
            None => {
                crate::println!("virtio-gpu: no memory for a {w}x{h} framebuffer");
                return false;
            }
        },
        None => None,
    };
    let (fb, old) = {
        let mut g = GPU.lock();
        let Some(gpu) = g.as_mut() else { return false };
        match gpu.show(w, h, backing) {
            Ok(old) => (gpu.framebuffer().unwrap(), old),
            Err(_) => return false,
        }
    };
    crate::screen::set_framebuffer(fb);
    ACTIVE.store(true, Ordering::Relaxed);
    crate::println!("virtio-gpu: mode {w}x{h}");
    // The screens draw into the new backing now: drop the old resource.
    let mut g = GPU.lock();
    if let Some(gpu) = g.as_mut() {
        if old.0 != 0 {
            gpu.ok(CMD_RESOURCE_UNREF, &[old.0, 0]);
        }
        drop(old.1);
        gpu.cursor_sent = None;
        gpu.flush_rects(&[(0, 0, w, h)]);
    }
    true
}

/// The memory PM maps: the backing, made large enough for every mode in
/// [`modes`] first (the current mode is shown again from a new one), so
/// that the mode can change under PM. None if there is not enough
/// memory for that (PM then maps the current framebuffer).
pub fn pm_area() -> Option<(u64, u64)> {
    let (w, h, have) = {
        let g = GPU.lock();
        let gpu = g.as_ref()?;
        (gpu.width, gpu.height, gpu.backing_size)
    };
    let need = modes().iter().chain([(w, h)].iter()).map(|&(a, b)| a as usize * b as usize * 4).max().unwrap_or(0);
    if need > have && !switch(w, h, Some(need)) {
        return None;
    }
    let g = GPU.lock();
    let gpu = g.as_ref()?;
    Some((gpu.backing.as_ref()?.addr(0), gpu.backing_size as u64))
}

/// The display's preferred size, asked now (GET_DISPLAY_INFO).
pub fn preferred() -> Option<(u32, u32)> {
    let mut g = GPU.lock();
    let gpu = g.as_mut()?;
    let p = gpu.display_info().first().copied()?;
    gpu.preferred = p;
    Some(p)
}

/// Timer tick: copy what changed to the host about 60 times a second;
/// about twice a second, look whether the host changed the display
/// configuration (VIRTIO_GPU_EVENT_DISPLAY: its window was resized).
pub fn tick(ticks: u64) {
    if ticks % 16 != 8 || !ACTIVE.load(Ordering::Relaxed) || crate::smp::this().index() != 0 {
        return;
    }
    let Some(mut g) = GPU.try_lock() else { return };
    let Some(gpu) = g.as_mut() else { return };
    if ticks % 512 == 8 && gpu.dev.cfg32(CFG_EVENTS_READ) & EVENT_DISPLAY != 0 {
        gpu.dev.cfg_write8(CFG_EVENTS_CLEAR, EVENT_DISPLAY as u8);
        crate::display::host_size_changed();
    }
    gpu.reap(None);
    if gpu.pending > 0 {
        // The previous flush is still on its way; try again next time.
        return;
    }
    let d = crate::display::take_damage(gpu.width, gpu.height);
    if d.n > 0 && SCANOUT_3D.load(Ordering::Relaxed) != 0 {
        // Something else drew (a text session): the framebuffer again.
        let (w, h) = (gpu.width, gpu.height);
        gpu.unscan();
        drop(g);
        crate::display::requeue_damage(&[(0, 0, w, h)]);
        crate::display::post_repaint();
        return;
    }
    let done = gpu.flush_rects(d.rects());
    if done < d.n {
        crate::display::requeue_damage(&d.rects()[done..]);
    }
}

/// Define the hardware cursor: `pixels` (0xAARRGGBB, `w` x `h`, at most
/// 64x64) with the hot spot at (`hx`, `hy`) from the top left. False
/// without a virtio-gpu cursor queue.
pub fn define_cursor(w: u32, h: u32, hx: u32, hy: u32, pixels: &[u32]) -> bool {
    if w > CURSOR_DIM || h > CURSOR_DIM || pixels.len() < (w * h) as usize {
        return false;
    }
    let Some(backing) = Dma::new((CURSOR_DIM * CURSOR_DIM * 4) as usize) else { return false };
    for y in 0..h {
        for x in 0..w {
            let v = pixels[(y * w + x) as usize];
            unsafe { (backing.ptr(((y * CURSOR_DIM + x) * 4) as usize) as *mut u32).write_volatile(v) };
        }
    }
    let mut g = GPU.lock();
    let Some(gpu) = g.as_mut() else { return false };
    if gpu.cursorq.is_none() {
        return false;
    }
    let id = gpu.next_id;
    gpu.next_id += 1;
    let (addr, len) = (backing.addr(0), CURSOR_DIM * CURSOR_DIM * 4);
    if !gpu.ok(CMD_RESOURCE_CREATE_2D, &[id, FORMAT_B8G8R8A8, CURSOR_DIM, CURSOR_DIM])
        || !gpu.ok(CMD_RESOURCE_ATTACH_BACKING, &[id, 1, addr as u32, (addr >> 32) as u32, len, 0])
        || !gpu.ok(CMD_TRANSFER_TO_HOST_2D, &[0, 0, CURSOR_DIM, CURSOR_DIM, 0, 0, id, 0])
    {
        return false;
    }
    let old = core::mem::replace(&mut gpu.cursor, id);
    gpu.cursor_backing = Some(backing);
    gpu.cursor_sent = None;
    // Wait for room on the cursor queue for the new image.
    let mut sent = false;
    for _ in 0..SYNC_POLLS {
        if gpu.cursor_cmd(CMD_UPDATE_CURSOR, 0, 0, id, (hx, hy)) {
            sent = true;
            break;
        }
        gpu.dev.status_reg().read8();
    }
    if old != 0 {
        gpu.ok(CMD_RESOURCE_UNREF, &[old, 0]);
    }
    crate::println!("virtio-gpu: hardware cursor {w}x{h}");
    sent
}

/// Timer tick: put the cursor at (`x`, `y`) (pixels from the top left),
/// or hide it.
pub fn move_cursor(x: u32, y: u32, visible: bool) {
    let Some(mut g) = GPU.try_lock() else { return };
    let Some(gpu) = g.as_mut() else { return };
    if gpu.cursor == 0 || gpu.cursor_sent == Some((x, y, visible)) {
        return;
    }
    let id = if visible { gpu.cursor } else { 0 };
    if gpu.cursor_cmd(CMD_MOVE_CURSOR, x, y, id, (0, 0)) {
        gpu.cursor_sent = Some((x, y, visible));
    }
}

// ---- 3D (virgl): used by crate::api::gpu ----

/// Whether the device does 3D (VIRTIO_GPU_F_VIRGL), and whether contexts
/// take a capability set (F_CONTEXT_INIT).
pub fn virgl() -> (bool, bool) {
    GPU.lock().as_ref().map_or((false, false), |g| (g.virgl, g.context_init))
}

/// The capability sets the host offers.
pub fn capsets() -> Vec<Capset> {
    GPU.lock().as_ref().map_or(Vec::new(), |g| g.capsets.clone())
}

/// GET_CAPSET: capability set `id` at `version` (at most its max_size).
pub fn get_capset(id: u32, version: u32) -> Option<Vec<u8>> {
    let mut g = GPU.lock();
    let gpu = g.as_mut()?;
    let size = gpu.capsets.iter().find(|c| c.id == id)?.max_size as usize;
    let mem = Dma::new(64 + HDR + size)?;
    for (i, w) in [CMD_GET_CAPSET, 0, 0, 0, 0, 0, id, version].iter().enumerate() {
        unsafe { (mem.ptr(i * 4) as *mut u32).write_volatile(*w) };
    }
    let bufs = [Buf::out(mem.addr(0), HDR + 8), Buf::into(mem.addr(64), HDR + size)];
    if !gpu.call_bufs(CMD_GET_CAPSET, &bufs) {
        return None;
    }
    let r = unsafe { (mem.ptr(64) as *const u32).read_volatile() };
    if r != RESP_OK_CAPSET {
        crate::println!("virtio-gpu: GET_CAPSET {id} v{version} failed ({r:#x})");
        return None;
    }
    Some(mem.bytes(64 + HDR, size).to_vec())
}

/// A new resource id (shared with the 2D resources).
pub fn new_resource_id() -> u32 {
    let mut g = GPU.lock();
    let Some(gpu) = g.as_mut() else { return 0 };
    let id = gpu.next_id;
    gpu.next_id += 1;
    id
}

/// CTX_CREATE: context `ctx` of capability set `capset` (0: the
/// host's default, virgl), named `name` for the host's logs.
pub fn ctx_create(ctx: u32, capset: u32, name: &[u8]) -> bool {
    let mut g = GPU.lock();
    let Some(gpu) = g.as_mut() else { return false };
    let name = &name[..name.len().min(64)];
    let mut body = [0u32; 2 + 16];
    body[0] = name.len() as u32;
    body[1] = if gpu.context_init { capset & 0xff } else { 0 };
    for (i, b) in name.iter().enumerate() {
        body[2 + i / 4] |= (*b as u32) << (8 * (i % 4));
    }
    gpu.ok_ctx(CMD_CTX_CREATE, ctx, &body)
}

pub fn ctx_destroy(ctx: u32) -> bool {
    let mut g = GPU.lock();
    g.as_mut().is_some_and(|gpu| gpu.ok_ctx(CMD_CTX_DESTROY, ctx, &[]))
}

/// CTX_ATTACH_RESOURCE or CTX_DETACH_RESOURCE.
pub fn ctx_resource(ctx: u32, res: u32, attach: bool) -> bool {
    let cmd = if attach { CMD_CTX_ATTACH_RESOURCE } else { CMD_CTX_DETACH_RESOURCE };
    let mut g = GPU.lock();
    g.as_mut().is_some_and(|gpu| gpu.ok_ctx(cmd, ctx, &[res, 0]))
}

/// RESOURCE_CREATE_3D `res`, then RESOURCE_ATTACH_BACKING with `pages`
/// (physical page addresses; runs of adjacent ones become one entry).
pub fn resource_create_3d(res: u32, c: &Create3d, pages: &[u64]) -> bool {
    let mut runs: Vec<(u64, u32)> = Vec::new();
    for &p in pages {
        match runs.last_mut() {
            Some((a, n)) if *a + *n as u64 == p && *n < 1 << 30 => *n += 4096,
            _ => runs.push((p, 4096)),
        }
    }
    let Some(mem) = Dma::new(64 + HDR + 8 + runs.len() * 16) else { return false };
    let mut g = GPU.lock();
    let Some(gpu) = g.as_mut() else { return false };
    let body = [res, c.target, c.format, c.bind, c.width, c.height, c.depth, c.array_size, c.last_level, c.nr_samples, c.flags, 0];
    if !gpu.ok(CMD_RESOURCE_CREATE_3D, &body) {
        return false;
    }
    let mut words = vec![CMD_RESOURCE_ATTACH_BACKING, 0, 0, 0, 0, 0, res, runs.len() as u32];
    for &(a, n) in &runs {
        words.extend_from_slice(&[a as u32, (a >> 32) as u32, n, 0]);
    }
    for (i, w) in words.iter().enumerate() {
        unsafe { (mem.ptr(64 + i * 4) as *mut u32).write_volatile(*w) };
    }
    let bufs = [Buf::out(mem.addr(64), words.len() * 4), Buf::into(mem.addr(0), HDR)];
    let r = if gpu.call_bufs(CMD_RESOURCE_ATTACH_BACKING, &bufs) { unsafe { (mem.ptr(0) as *const u32).read_volatile() } } else { 0 };
    if r != RESP_OK_NODATA {
        crate::println!("virtio-gpu: backing of resource {res} not attached ({r:#x})");
        gpu.ok(CMD_RESOURCE_UNREF, &[res, 0]);
        return false;
    }
    true
}

/// Blob resources (VIRTIO_GPU_F_RESOURCE_BLOB), and the size of the
/// host-visible memory MAP_BLOB maps them into (0: none).
pub fn blob() -> (bool, u64) {
    GPU.lock().as_ref().map_or((false, 0), |g| (g.blob, g.hostmem.map_or(0, |h| h.1)))
}

/// RESOURCE_CREATE_BLOB: resource `res` of context `ctx` (0 for guest
/// memory only), `size` bytes: in `blob_mem` (1 guest pages, 2 the
/// host's memory, 3 both), with VIRTGPU_BLOB_FLAG_* `flags`, for the
/// context's object `blob_id`. Guest memory comes from `pages` (4 KB
/// frames, merged into runs).
pub fn resource_create_blob(ctx: u32, res: u32, blob_mem: u32, flags: u32, blob_id: u64, size: u64, pages: &[u64]) -> bool {
    let mut runs: Vec<(u64, u32)> = Vec::new();
    for &p in pages {
        match runs.last_mut() {
            Some((a, n)) if *a + *n as u64 == p && *n < 1 << 30 => *n += 4096,
            _ => runs.push((p, 4096)),
        }
    }
    let Some(mem) = Dma::new(64 + HDR + 32 + runs.len() * 16) else { return false };
    let mut words = vec![CMD_RESOURCE_CREATE_BLOB, 0, 0, 0, ctx, 0];
    words.extend_from_slice(&[res, blob_mem, flags, runs.len() as u32, blob_id as u32, (blob_id >> 32) as u32, size as u32, (size >> 32) as u32]);
    for &(a, n) in &runs {
        words.extend_from_slice(&[a as u32, (a >> 32) as u32, n, 0]);
    }
    for (i, w) in words.iter().enumerate() {
        unsafe { (mem.ptr(64 + i * 4) as *mut u32).write_volatile(*w) };
    }
    let mut g = GPU.lock();
    let Some(gpu) = g.as_mut() else { return false };
    if !gpu.blob {
        return false;
    }
    let bufs = [Buf::out(mem.addr(64), words.len() * 4), Buf::into(mem.addr(0), HDR)];
    let r = if gpu.call_bufs(CMD_RESOURCE_CREATE_BLOB, &bufs) { unsafe { (mem.ptr(0) as *const u32).read_volatile() } } else { 0 };
    if r != RESP_OK_NODATA {
        crate::println!("virtio-gpu: blob resource {res} not created ({r:#x})");
        return false;
    }
    true
}

/// RESOURCE_MAP_BLOB: put host resource `res` (`size` bytes) into the
/// host-visible memory. Returns its physical address there, its offset
/// (for [`unmap_blob`]) and the host's map_info (VIRTIO_GPU_MAP_CACHE_*:
/// 1 cached, 2 uncached, 3 write-combined).
pub fn map_blob(ctx: u32, res: u32, size: u64) -> Option<(u64, u64, u32)> {
    let mut g = GPU.lock();
    let gpu = g.as_mut()?;
    let (base, _) = gpu.hostmem?;
    let need = size.max(1).next_multiple_of(HOSTMEM_ALIGN);
    let i = gpu.hostmem_free.iter().position(|&(o, n)| {
        let a = o.next_multiple_of(HOSTMEM_ALIGN);
        a + need <= o + n
    })?;
    let (o, n) = gpu.hostmem_free[i];
    let at = o.next_multiple_of(HOSTMEM_ALIGN);
    let mut left = Vec::new();
    if at > o {
        left.push((o, at - o));
    }
    if at + need < o + n {
        left.push((at + need, o + n - at - need));
    }
    gpu.hostmem_free.splice(i..i + 1, left);
    let r = gpu.call_ctx(CMD_RESOURCE_MAP_BLOB, ctx, &[res, 0, at as u32, (at >> 32) as u32], HDR + 8);
    if r != RESP_OK_MAP_INFO {
        crate::println!("virtio-gpu: MAP_BLOB of resource {res} failed ({r:#x})");
        free_hostmem(gpu, at, need);
        return None;
    }
    let info = gpu.get(SYNC_RESP + HDR);
    Some((base + at, at, info))
}

/// RESOURCE_UNMAP_BLOB of a resource [`map_blob`] put at `offset`
/// (`size` bytes); the range is free again.
pub fn unmap_blob(ctx: u32, res: u32, offset: u64, size: u64) -> bool {
    let mut g = GPU.lock();
    let Some(gpu) = g.as_mut() else { return false };
    let ok = gpu.ok_ctx(CMD_RESOURCE_UNMAP_BLOB, ctx, &[res, 0]);
    free_hostmem(gpu, offset, size.max(1).next_multiple_of(HOSTMEM_ALIGN));
    ok
}

/// Give a range of host-visible memory back, joining its neighbours.
fn free_hostmem(gpu: &mut Gpu, at: u64, n: u64) {
    let f = &mut gpu.hostmem_free;
    let i = f.iter().position(|&(o, _)| o > at).unwrap_or(f.len());
    f.insert(i, (at, n));
    if i + 1 < f.len() && f[i].0 + f[i].1 == f[i + 1].0 {
        f[i].1 += f[i + 1].1;
        f.remove(i + 1);
    }
    if i > 0 && f[i - 1].0 + f[i - 1].1 == f[i].0 {
        f[i - 1].1 += f[i].1;
        f.remove(i);
    }
}

/// RESOURCE_UNREF (the host lets go of the backing too).
pub fn resource_unref(res: u32) -> bool {
    let mut g = GPU.lock();
    g.as_mut().is_some_and(|gpu| gpu.ok(CMD_RESOURCE_UNREF, &[res, 0]))
}

/// TRANSFER_TO_HOST_3D (`to_host`) or TRANSFER_FROM_HOST_3D of resource
/// `res` in context `ctx`, fenced: its fence number.
pub fn transfer_3d(ctx: u32, res: u32, to_host: bool, t: &Transfer3d) -> Option<u64> {
    let cmd = if to_host { CMD_TRANSFER_TO_HOST_3D } else { CMD_TRANSFER_FROM_HOST_3D };
    let b = t.boxx;
    let body = [b[0], b[1], b[2], b[3], b[4], b[5], t.offset as u32, (t.offset >> 32) as u32, res, t.level, t.stride, t.layer_stride];
    let mut g = GPU.lock();
    g.as_mut()?.fenced(cmd, ctx, &body, &[])
}

/// SUBMIT_3D of a command stream (`cmds`, whole dwords) to context `ctx`,
/// fenced: its fence number.
pub fn submit_3d(ctx: u32, cmds: &[u8]) -> Option<u64> {
    submit_3d_ring(ctx, None, cmds)
}

/// [`submit_3d`] on ring `ring` of the context (F_CONTEXT_INIT; venus
/// contexts have several).
pub fn submit_3d_ring(ctx: u32, ring: Option<u8>, cmds: &[u8]) -> Option<u64> {
    let mut g = GPU.lock();
    g.as_mut()?.fenced_ring(CMD_SUBMIT_3D, ctx, ring, &[cmds.len() as u32, 0], cmds)
}

/// Show 3D resource `res` (the mode's size, `w` x `h`) on scanout 0 in
/// place of the framebuffer, and flush it to the display: a full-screen
/// program's frame without copying it. Call it again for each frame (the
/// one shown may change); false if it cannot be shown.
pub fn scanout_3d(res: u32, w: u32, h: u32) -> bool {
    let mut g = GPU.lock();
    let Some(gpu) = g.as_mut() else { return false };
    if !gpu.virgl || res == 0 || w != gpu.width || h != gpu.height {
        return false;
    }
    if SCANOUT_3D.load(Ordering::Relaxed) != res {
        if !gpu.ok(CMD_SET_SCANOUT, &[0, 0, w, h, 0, res]) {
            return false;
        }
        SCANOUT_3D.store(res, Ordering::Relaxed);
    }
    gpu.ok(CMD_RESOURCE_FLUSH, &[0, 0, w, h, res, 0])
}

/// The 3D resource [`scanout_3d`] shows (0: the framebuffer is shown).
pub fn scanout_3d_resource() -> u32 {
    SCANOUT_3D.load(Ordering::Relaxed)
}

/// Show the framebuffer again (if a 3D resource is on scanout 0); true
/// if one was. The caller has PM repaint (`display::post_repaint`): the
/// framebuffer is as it was before the 3D frames.
pub fn end_scanout_3d() -> bool {
    if SCANOUT_3D.load(Ordering::Relaxed) == 0 {
        return false;
    }
    let mut g = GPU.lock();
    let Some(gpu) = g.as_mut() else { return false };
    let was = SCANOUT_3D.load(Ordering::Relaxed) != 0;
    gpu.unscan();
    was
}

/// The last fence number handed out (0 when none yet).
pub fn last_fence() -> u64 {
    GPU.lock().as_ref().map_or(0, |g| g.next_fence - 1)
}

/// Whether fence `f` and every fence before it have signalled (0 always
/// has).
pub fn fence_done(f: u64) -> bool {
    f == 0 || DONE_PREFIX.load(Ordering::Acquire) >= f
}

/// The control queue's interrupt (in interrupt context): collect what the
/// device returned, unless a thread has the driver (it collects then);
/// the event then wakes its waiters.
fn ctrl_interrupt() {
    if let Some(mut g) = GPU.try_lock() {
        if let Some(gpu) = g.as_mut() {
            gpu.reap(None);
        }
    }
}

/// Wake threads sleeping in [`wait_change`] (a fence signalled, or a
/// syncobj was signalled from the CPU).
pub fn wake_waiters() {
    WAKE_GEN.fetch_add(1, Ordering::AcqRel);
    WAKE.wake_all();
}

/// What [`wait_change`] compares with: take it before looking at what to
/// wait for.
pub fn wake_generation() -> u64 {
    WAKE_GEN.load(Ordering::Acquire)
}

/// Sleep until [`wake_waiters`] runs after `seen` was taken, or `ms`
/// pass (at most [`WAKE_RECHECK_MS`]: then the caller looks again, and
/// what the device returned is collected, in case an interrupt was lost).
/// Without the control queue's interrupt, or where a thread may not sleep,
/// it collects and yields instead. False if nothing changed.
pub fn wait_change(seen: u64, ms: u64) -> bool {
    let ms = ms.min(WAKE_RECHECK_MS);
    let block = CTRL_EVENT.get().is_some_and(|e| e.can_block());
    if block {
        let deadline = crate::irq::ticks() + (ms * crate::irq::HZ / 1000).max(1);
        if WAKE.wait_uninterruptible_until(deadline, || WAKE_GEN.load(Ordering::Acquire) != seen) {
            return true;
        }
    } else {
        crate::task::sched::yield_now();
    }
    if let Some(mut g) = GPU.try_lock() {
        if let Some(gpu) = g.as_mut() {
            if !block {
                gpu.dev.status_reg().read8();
            }
            gpu.reap(None);
        }
    }
    WAKE_GEN.load(Ordering::Acquire) != seen
}

/// Wait up to `ms` for fence `f` (and every fence before it). With the
/// control queue's interrupt the thread sleeps until fences signal;
/// otherwise it polls, yielding the CPU.
pub fn wait_fence(f: u64, ms: u64) -> bool {
    if fence_done(f) {
        return true;
    }
    // A frame's copy comes back within a millisecond or so: catching it
    // by polling a little saves the sleep and the wake-up.
    for _ in 0..FENCE_SPIN_POLLS {
        if let Some(mut g) = GPU.try_lock() {
            if let Some(gpu) = g.as_mut() {
                gpu.dev.status_reg().read8();
                gpu.reap(None);
            }
        }
        if fence_done(f) {
            return true;
        }
    }
    let start = crate::irq::uptime_ms();
    loop {
        let seen = wake_generation();
        if fence_done(f) {
            return true;
        }
        let spent = crate::irq::uptime_ms().saturating_sub(start);
        if spent >= ms {
            return fence_done(f);
        }
        wait_change(seen, ms - spent);
    }
}
