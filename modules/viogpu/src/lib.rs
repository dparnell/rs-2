//! virtio-gpu as a loadable module, `VIOGPU.KMD` (docs/MODULES.md): the
//! paravirtual display of QEMU/KVM (`virtio-vga`, `virtio-gpu-pci`, and
//! `virtio-gpu-gl-pci` / `virtio-vga-gl` with virgl 3D), through the
//! DDK's display class (2D) and its 3D class (virgl, `GPU3D_VIRGL`). The
//! transport is the DDK's module-side virtio library (virtio 1.x).
//!
//! 2D: the device has no framebuffer of its own. The driver creates a 2D
//! resource on the host (B8G8R8X8, i.e. BGRX in memory), backs it with
//! one physically contiguous block of guest memory and shows it on
//! scanout 0, so the backing is an ordinary linear framebuffer for the
//! screens and PM. The host only sees what is copied over: for each
//! rectangle the kernel reports changed ([`Display::update`], from the
//! timer about 60 times a second) a TRANSFER_TO_HOST_2D and a
//! RESOURCE_FLUSH are queued without waiting, from a page of command
//! slots, and reaped later. Other commands (setting a mode, 3D objects)
//! wait for the device, polling, under the driver's spin lock.
//!
//! The device is reset when the module starts, which ends what the
//! firmware showed (OVMF's GOP draws on `virtio-vga` through its VGA
//! compatible framebuffer; on `virtio-gpu-pci` it only offers Blt, so the
//! loader finds no framebuffer and the screens start here). The first
//! mode is `video=WxH` if given, else the firmware framebuffer's size,
//! else the display's preferred size (GET_DISPLAY_INFO; QEMU's `xres` x
//! `yres`). Any size works (the host scales the resource to its window).
//! A mode reuses the backing when it fits (PM may draw straight into it),
//! else gets a new one; the old one is kept until the next switch, as the
//! kernel moves the screens after [`Display::set_mode`] returns. A thread
//! looks about twice a second whether the host changed the display
//! configuration (its window resized, QEMU's `zoom-to-fit` off) and tells
//! the kernel, which has PM switch to the new preferred size.
//!
//! The mouse pointer is a hardware cursor (the cursor queue, a 64x64
//! B8G8R8A8 resource).
//!
//! 3D (virgl): with VIRTIO_GPU_F_VIRGL (virglrenderer on the host) the
//! driver also takes F_CONTEXT_INIT and F_RESOURCE_BLOB, reads the
//! capability sets and registers with the 3D class: contexts, 3D and blob
//! resources backed by guest pages (or the host's, mapped into the
//! host-visible shared memory region), transfers and command submission.
//! Transfers and SUBMIT_3D are fenced: they go on the control queue
//! without waiting and the device returns them once the host's GPU has
//! done the work, so a returned fenced command is a signalled fence. With
//! rings they may return in any order: a fence is done when it and every
//! older one are. The control queue's interrupt collects them and wakes
//! the kernel's waiters ([`gpu3d::signal`]).
//!
//! A full-screen 3D program's frames are shown without copying ("flip"):
//! its 3D resource goes on scanout 0 in place of the framebuffer until
//! the kernel puts the framebuffer back (PM drew, a text session, the
//! resource going).

#![no_std]

extern crate alloc;

use alloc::boxed::Box;
use alloc::collections::BTreeSet;
use alloc::string::String;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use rs2_ddk::display::{Display, Framebuffer, FB_BGRX};
use rs2_ddk::dma::Dma;
use rs2_ddk::gpu3d::{self, Gpu3d};
use rs2_ddk::sync::SpinLock;
use rs2_ddk::virtio::{self, Buf, Device, Isr, Virtqueue};
use rs2_ddk::{kernel, log, pci, time, PciMatch, IRQ_INTX};
use rs2_ddk::{VirglBlob, VirglCapset, VirglContext, VirglInfo, VirglMap, VirglResource, VirglTransfer};

rs2_ddk::module! {
    name: "virtio-gpu",
    pci: [PciMatch::id(virtio::VENDOR, virtio::device_id(16))],
    probe: probe,
    exit: exit,
}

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
const CMD_RESOURCE_CREATE_BLOB: u32 = 0x010c;
const CMD_CTX_CREATE: u32 = 0x0200;
const CMD_CTX_DESTROY: u32 = 0x0201;
const CMD_CTX_ATTACH_RESOURCE: u32 = 0x0202;
const CMD_CTX_DETACH_RESOURCE: u32 = 0x0203;
const CMD_RESOURCE_CREATE_3D: u32 = 0x0204;
const CMD_TRANSFER_TO_HOST_3D: u32 = 0x0205;
const CMD_TRANSFER_FROM_HOST_3D: u32 = 0x0206;
const CMD_SUBMIT_3D: u32 = 0x0207;
const CMD_RESOURCE_MAP_BLOB: u32 = 0x0208;
const CMD_RESOURCE_UNMAP_BLOB: u32 = 0x0209;
const CMD_UPDATE_CURSOR: u32 = 0x0300;
const CMD_MOVE_CURSOR: u32 = 0x0301;
const RESP_OK_NODATA: u32 = 0x1100;
const RESP_OK_DISPLAY_INFO: u32 = 0x1101;
const RESP_OK_CAPSET_INFO: u32 = 0x1102;
const RESP_OK_CAPSET: u32 = 0x1103;
const RESP_OK_MAP_INFO: u32 = 0x1106;

/// Feature bits: 3D (virgl), blob resources, context types.
const F_VIRGL: u64 = 1 << 0;
const F_RESOURCE_BLOB: u64 = 1 << 3;
const F_CONTEXT_INIT: u64 = 1 << 4;
/// VIRTIO_GPU_SHM_ID_HOST_VISIBLE: where MAP_BLOB maps host resources.
const SHM_HOST_VISIBLE: u8 = 1;
/// Mappings in it start at a multiple of this (the host's pages may be
/// 16 KB: Apple Silicon).
const HOSTMEM_ALIGN: u64 = 64 * 1024;
/// ctrl_hdr.flags: a fence; the ring index is valid.
const FLAG_FENCE: u32 = 1;
const FLAG_INFO_RING_IDX: u32 = 2;

/// VIRTIO_GPU_FORMAT_B8G8R8A8_UNORM (a cursor's pixels: 0xAARRGGBB) and
/// B8G8R8X8_UNORM (the framebuffer: bytes B, G, R, X).
const FORMAT_B8G8R8A8: u32 = 1;
const FORMAT_B8G8R8X8: u32 = 2;
const CURSOR_DIM: u32 = 64;

/// struct virtio_gpu_ctrl_hdr.
const HDR: usize = 24;
const MAX_SCANOUTS: usize = 16;
// Configuration: events_read, events_clear, num_scanouts, num_capsets.
const CFG_EVENTS_READ: usize = 0;
const CFG_EVENTS_CLEAR: usize = 4;
const CFG_NUM_SCANOUTS: usize = 8;
const CFG_NUM_CAPSETS: usize = 12;
const EVENT_DISPLAY: u32 = 1;

// The command page: synchronous request and response, cursor command.
const SYNC_REQ: usize = 0;
const SYNC_RESP: usize = 0x400;
const CURSOR_REQ: usize = 0xa00;
const CURSOR_LEN: usize = HDR + 32;
/// Update commands: pairs of slots (transfer, flush) in a page of their
/// own; each slot holds the request, then the response at +RESP_AT.
const SLOT: usize = 0x80;
const RESP_AT: usize = 0x40;
const PAIRS: usize = 4096 / (2 * SLOT);
/// Control queue size (two descriptors per command).
const QUEUE_SIZE: u16 = 64;
/// Polls (each an uncached register read) before a command is given up.
const SYNC_POLLS: u32 = 5_000_000;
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

/// A command on the control queue that nobody waits for: half of an
/// update's pair of slots, or a fenced 3D command (its buffers go when it
/// returns).
enum Inflight {
    Update(usize),
    Fenced { fence: u64, cmd: u32, mem: Dma, resp: usize },
}

struct Gpu {
    dev: Device,
    q: Virtqueue,
    /// Command and response buffers.
    mem: Dma,
    /// Update commands' slots, and how many commands of each pair are
    /// still on the queue (0: the pair is free).
    upd_mem: Dma,
    upd_busy: [u8; PAIRS],
    /// The resource on scanout 0 and its backing (the framebuffer), the
    /// backing's size (it may be larger than the mode), and the backing
    /// before the last switch (the screens may still draw there).
    resource: u32,
    backing: Option<Dma>,
    backing_size: usize,
    retired: Option<Dma>,
    width: u32,
    height: u32,
    next_id: u32,
    preferred: (u32, u32),
    /// The cursor queue, resource and backing, the position and
    /// visibility last sent, a command on the queue.
    cursorq: Option<Virtqueue>,
    cursor: u32,
    cursor_backing: Option<Dma>,
    cursor_sent: Option<(u32, u32, bool)>,
    cursor_busy: bool,
    /// Commands on the control queue by descriptor head.
    inflight: Vec<Option<Inflight>>,
    /// 3D: what was negotiated, the capability sets, fences handed out
    /// and not yet returned, the next fence, the next context id.
    context_init: bool,
    capsets: Vec<VirglCapset>,
    outstanding: BTreeSet<u64>,
    next_fence: u64,
    next_ctx: u32,
    /// Blob resources; the host-visible region (physical address,
    /// length) and its free ranges (offset, length), sorted.
    blob: bool,
    hostmem: Option<(u64, u64)>,
    hostmem_free: Vec<(u64, u64)>,
    /// The 3D resource on scanout 0 in place of the framebuffer (0:
    /// none), and frames shown so far.
    scanout_3d: u32,
    flips: u64,
    /// The firmware's framebuffer (virtio-vga's VGA side), given back on
    /// unload.
    firmware: Option<Framebuffer>,
}

static GPU: SpinLock<Option<Gpu>> = SpinLock::new(None);
/// The highest fence that has signalled with every fence before it.
static DONE_PREFIX: AtomicU64 = AtomicU64::new(0);
/// The driver shows a framebuffer (updates have somewhere to go).
static ACTIVE: AtomicBool = AtomicBool::new(false);
/// The control queue interrupts.
static IRQ: AtomicBool = AtomicBool::new(false);

/// What the interrupt handler needs (kept for good: the vector stays).
struct IrqCtx {
    isr: Isr,
    intx: AtomicBool,
}

unsafe impl Sync for IrqCtx {}
unsafe impl Send for IrqCtx {}

/// The control queue's interrupt: collect what the device returned,
/// unless a thread has the driver (it collects then).
unsafe extern "C" fn on_irq(ctx: usize) {
    let c = unsafe { &*(ctx as *const IrqCtx) };
    if c.intx.load(Ordering::Relaxed) && c.isr.read() & 3 == 0 {
        return;
    }
    if let Some(mut g) = GPU.try_lock() {
        if let Some(gpu) = g.as_mut() {
            gpu.reap(None);
        }
    }
}

/// Page frames merged into runs of adjacent ones (address, bytes).
fn runs(pages: &[u64]) -> Vec<(u64, u32)> {
    let mut runs: Vec<(u64, u32)> = Vec::new();
    for &p in pages {
        match runs.last_mut() {
            Some((a, n)) if *a + *n as u64 == p && *n < 1 << 30 => *n += 4096,
            _ => runs.push((p, 4096)),
        }
    }
    runs
}

fn put(mem: &Dma, off: usize, words: &[u32]) {
    for (i, w) in words.iter().enumerate() {
        unsafe { (mem.ptr(off + i * 4) as *mut u32).write_volatile(*w) };
    }
}

fn get(mem: &Dma, off: usize) -> u32 {
    unsafe { (mem.ptr(off) as *const u32).read_volatile() }
}

impl Gpu {
    /// An uncached register read between polls.
    fn pace(&self) {
        let _ = self.dev.status();
    }

    fn new_id(&mut self) -> u32 {
        let id = self.next_id;
        self.next_id += 1;
        id
    }

    /// Collect returned buffers; true once `head` (if any) came back.
    fn reap(&mut self, head: Option<u16>) -> bool {
        let mut found = false;
        let mut fences = false;
        while let Some(u) = self.q.pop() {
            match self.inflight.get_mut(u.head as usize).and_then(|s| s.take()) {
                Some(Inflight::Update(pair)) => self.upd_busy[pair] = self.upd_busy[pair].saturating_sub(1),
                Some(Inflight::Fenced { fence, cmd, mem, resp }) => {
                    let r = get(&mem, resp);
                    if r != RESP_OK_NODATA {
                        log!("virtio-gpu: fenced command {cmd:#x} failed ({r:#x})");
                    }
                    self.outstanding.remove(&fence);
                    fences = true;
                }
                None => found |= Some(u.head) == head,
            }
        }
        if fences {
            let prefix = self.outstanding.first().map_or(self.next_fence - 1, |&o| o - 1);
            DONE_PREFIX.fetch_max(prefix, Ordering::AcqRel);
            gpu3d::signal();
        }
        found
    }

    /// Wait until the queue has room for `n` descriptors.
    fn room(&mut self, n: usize) -> bool {
        for _ in 0..SYNC_POLLS {
            if self.q.free_count() >= n {
                return true;
            }
            self.reap(None);
            self.pace();
        }
        false
    }

    /// Put a chain on the queue and wait for the device to return it.
    fn call_bufs(&mut self, cmd: u32, bufs: &[Buf]) -> bool {
        if !self.room(bufs.len()) {
            log!("virtio-gpu: no room on the queue for command {cmd:#x}");
            return false;
        }
        let Some(head) = self.q.add(bufs) else { return false };
        self.q.kick();
        for _ in 0..SYNC_POLLS {
            if self.reap(Some(head)) {
                return true;
            }
            self.pace();
        }
        log!("virtio-gpu: command {cmd:#x} timed out");
        false
    }

    /// Run a command of 3D context `ctx` (0: none) and wait for the
    /// device: the response type (0 if it did not answer). The response
    /// is at SYNC_RESP.
    fn call_ctx(&mut self, cmd: u32, ctx: u32, body: &[u32], resp_len: usize) -> u32 {
        put(&self.mem, SYNC_REQ, &[cmd, 0, 0, 0, ctx, 0]);
        put(&self.mem, SYNC_REQ + HDR, body);
        put(&self.mem, SYNC_RESP, &[0]);
        let len = HDR + body.len() * 4;
        let bufs = [Buf::out(self.mem.addr(SYNC_REQ), len), Buf::into(self.mem.addr(SYNC_RESP), resp_len)];
        if self.call_bufs(cmd, &bufs) { get(&self.mem, SYNC_RESP) } else { 0 }
    }

    fn call(&mut self, cmd: u32, body: &[u32], resp_len: usize) -> u32 {
        self.call_ctx(cmd, 0, body, resp_len)
    }

    fn ok_ctx(&mut self, cmd: u32, ctx: u32, body: &[u32]) -> bool {
        let r = self.call_ctx(cmd, ctx, body, HDR);
        if r != RESP_OK_NODATA {
            log!("virtio-gpu: command {cmd:#x} (context {ctx}) failed ({r:#x})");
        }
        r == RESP_OK_NODATA
    }

    fn ok(&mut self, cmd: u32, body: &[u32]) -> bool {
        self.ok_ctx(cmd, 0, body)
    }

    /// A command too long for the command page (`words`, header first),
    /// waited for: the response type.
    fn call_long(&mut self, cmd: u32, words: &[u32]) -> u32 {
        let Some(mem) = Dma::new(64 + words.len() * 4) else { return 0 };
        put(&mem, 64, words);
        put(&mem, 0, &[0]);
        let bufs = [Buf::out(mem.addr(64), words.len() * 4), Buf::into(mem.addr(0), HDR)];
        if self.call_bufs(cmd, &bufs) { get(&mem, 0) } else { 0 }
    }

    /// Queue a fenced command of context `ctx` (header, `body`, then
    /// `data`) on ring `ring` of the context, if given, without waiting:
    /// its fence.
    fn fenced(&mut self, cmd: u32, ctx: u32, ring: Option<u32>, body: &[u32], data: &[u8]) -> gpu3d::Result<u64> {
        let len = HDR + body.len() * 4 + data.len();
        let resp = len.next_multiple_of(64);
        let mem = Dma::new(resp + HDR).ok_or(gpu3d::GPU_E_NO_MEMORY)?;
        let fence = self.next_fence;
        let (flags, ring_word) = match ring {
            Some(r) if self.context_init => (FLAG_FENCE | FLAG_INFO_RING_IDX, r & 0xff),
            _ => (FLAG_FENCE, 0),
        };
        put(&mem, 0, &[cmd, flags, fence as u32, (fence >> 32) as u32, ctx, ring_word]);
        put(&mem, HDR, body);
        mem.write(HDR + body.len() * 4, data);
        put(&mem, resp, &[0]);
        if !self.room(2) {
            log!("virtio-gpu: no room on the queue for command {cmd:#x}");
            return Err(gpu3d::GPU_E_BUSY);
        }
        let bufs = [Buf::out(mem.addr(0), len), Buf::into(mem.addr(resp), HDR)];
        let head = self.q.add(&bufs).ok_or(gpu3d::GPU_E_BUSY)?;
        self.next_fence += 1;
        self.outstanding.insert(fence);
        self.inflight[head as usize] = Some(Inflight::Fenced { fence, cmd, mem, resp });
        self.q.kick();
        Ok(fence)
    }

    /// GET_DISPLAY_INFO: the enabled scanouts' sizes.
    fn display_info(&mut self) -> Vec<(u32, u32)> {
        let mut v = Vec::new();
        if self.call(CMD_GET_DISPLAY_INFO, &[], HDR + MAX_SCANOUTS * 24) != RESP_OK_DISPLAY_INFO {
            return v;
        }
        for i in 0..MAX_SCANOUTS {
            let at = SYNC_RESP + HDR + i * 24;
            let (w, h, enabled) = (get(&self.mem, at + 8), get(&self.mem, at + 12), get(&self.mem, at + 16));
            if enabled != 0 && w != 0 && h != 0 {
                v.push((w, h));
            }
        }
        v
    }

    /// Show `w` x `h` from the backing, a new one of `size` bytes if
    /// given: a new resource on scanout 0, copied over; the old resource
    /// goes, the old backing is retired.
    fn show(&mut self, w: u32, h: u32, new: Option<(Dma, usize)>) -> bool {
        let Some(addr) = new.as_ref().map(|b| b.0.addr(0)).or(self.backing.as_ref().map(|b| b.addr(0))) else { return false };
        let id = self.new_id();
        if !self.ok(CMD_RESOURCE_CREATE_2D, &[id, FORMAT_B8G8R8X8, w, h]) {
            return false;
        }
        if !self.ok(CMD_RESOURCE_ATTACH_BACKING, &[id, 1, addr as u32, (addr >> 32) as u32, w * h * 4, 0])
            || !self.ok(CMD_SET_SCANOUT, &[0, 0, w, h, 0, id])
        {
            self.ok(CMD_RESOURCE_UNREF, &[id, 0]);
            return false;
        }
        let old = core::mem::replace(&mut self.resource, id);
        if let Some((b, size)) = new {
            self.retired = self.backing.replace(b);
            self.backing_size = size;
        }
        self.width = w;
        self.height = h;
        self.scanout_3d = 0;
        self.cursor_sent = None;
        self.ok(CMD_TRANSFER_TO_HOST_2D, &[0, 0, w, h, 0, 0, id, 0]);
        self.ok(CMD_RESOURCE_FLUSH, &[0, 0, w, h, id, 0]);
        if old != 0 {
            self.ok(CMD_RESOURCE_UNREF, &[old, 0]);
        }
        true
    }

    /// Put the framebuffer back on scanout 0 after a flip; true if a 3D
    /// resource was there.
    fn unscan(&mut self) -> bool {
        if self.scanout_3d == 0 {
            return false;
        }
        self.scanout_3d = 0;
        if self.resource != 0 {
            let (w, h, id) = (self.width, self.height, self.resource);
            self.ok(CMD_SET_SCANOUT, &[0, 0, w, h, 0, id]);
            self.ok(CMD_RESOURCE_FLUSH, &[0, 0, w, h, id, 0]);
        }
        true
    }

    /// Queue a transfer and a flush of a rectangle without waiting; false
    /// if there is no room now.
    fn update(&mut self, x: u32, y: u32, w: u32, h: u32) -> bool {
        let id = self.resource;
        let (x1, y1) = (x.saturating_add(w).min(self.width), y.saturating_add(h).min(self.height));
        if id == 0 || x >= x1 || y >= y1 {
            return true;
        }
        self.reap(None);
        let Some(pair) = self.upd_busy.iter().position(|&n| n == 0) else { return false };
        if self.q.free_count() < 4 {
            return false;
        }
        let rect = [x, y, x1 - x, y1 - y];
        let off = (y as u64 * self.width as u64 + x as u64) * 4;
        let (xs, fs) = (2 * pair * SLOT, (2 * pair + 1) * SLOT);
        let t = &self.upd_mem;
        put(t, xs, &[CMD_TRANSFER_TO_HOST_2D, 0, 0, 0, 0, 0, rect[0], rect[1], rect[2], rect[3], off as u32, (off >> 32) as u32, id, 0]);
        put(t, fs, &[CMD_RESOURCE_FLUSH, 0, 0, 0, 0, 0, rect[0], rect[1], rect[2], rect[3], id, 0]);
        let x = [Buf::out(t.addr(xs), HDR + 32), Buf::into(t.addr(xs + RESP_AT), HDR)];
        let f = [Buf::out(t.addr(fs), HDR + 24), Buf::into(t.addr(fs + RESP_AT), HDR)];
        let Some(hx) = self.q.add(&x) else { return false };
        self.inflight[hx as usize] = Some(Inflight::Update(pair));
        self.upd_busy[pair] = 1;
        if let Some(hf) = self.q.add(&f) {
            self.inflight[hf as usize] = Some(Inflight::Update(pair));
            self.upd_busy[pair] = 2;
        }
        self.q.kick();
        true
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
        put(&self.mem, CURSOR_REQ, &[cmd, 0, 0, 0, 0, 0, 0, x, y, 0, resource, hot.0, hot.1, 0]);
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
            size: self.backing_size as u64,
            width: self.width,
            height: self.height,
            stride: self.width,
            format: FB_BGRX,
        })
    }

    /// Give a range of host-visible memory back, joining its neighbours.
    fn free_hostmem(&mut self, at: u64, n: u64) {
        let f = &mut self.hostmem_free;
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

    /// Take `need` bytes of host-visible memory: their offset.
    fn alloc_hostmem(&mut self, need: u64) -> Option<u64> {
        let i = self.hostmem_free.iter().position(|&(o, n)| o.next_multiple_of(HOSTMEM_ALIGN) + need <= o + n)?;
        let (o, n) = self.hostmem_free[i];
        let at = o.next_multiple_of(HOSTMEM_ALIGN);
        let mut left = Vec::new();
        if at > o {
            left.push((o, at - o));
        }
        if at + need < o + n {
            left.push((at + need, o + n - at - need));
        }
        self.hostmem_free.splice(i..i + 1, left);
        Some(at)
    }
}

fn probe(d: &pci::Device) -> bool {
    if GPU.lock().is_some() {
        log!("virtio-gpu {}: only one adapter is driven", d.bdf());
        return false;
    }
    let Some(mut dev) = Device::new(d) else {
        log!("virtio-gpu {}: no virtio 1.x registers", d.bdf());
        return false;
    };
    let firmware = kernel::framebuffer();
    // (A driver in a process of its own has no 3D class.)
    let wanted = if kernel::in_process() { 0 } else { F_VIRGL | F_RESOURCE_BLOB | F_CONTEXT_INIT };
    if dev.negotiate(wanted).is_none() {
        return false;
    }
    let f = dev.features;
    let (virgl, context_init, blob) = (f & F_VIRGL != 0, f & F_CONTEXT_INIT != 0, f & F_RESOURCE_BLOB != 0);
    let hostmem = if blob { dev.shared_memory(SHM_HOST_VISIBLE) } else { None };
    let ctx: &'static IrqCtx = Box::leak(Box::new(IrqCtx { isr: dev.isr(), intx: AtomicBool::new(false) }));
    let irq = dev.irq(on_irq, ctx as *const IrqCtx as usize);
    if let Some(i) = irq {
        ctx.intx.store(i.kind == IRQ_INTX, Ordering::Relaxed);
    }
    let (Some(q), Some(mem), Some(upd_mem)) = (dev.queue(0, QUEUE_SIZE, irq.is_some()), Dma::new(4096), Dma::new(4096)) else {
        log!("virtio-gpu {}: cannot set up the control queue", dev.name());
        dev.fail();
        return false;
    };
    IRQ.store(irq.is_some(), Ordering::Relaxed);
    let cursorq = dev.queue(1, 16, false);
    dev.ready();
    let scanouts = dev.cfg32(CFG_NUM_SCANOUTS);
    let n = q.size() as usize;
    let mut g = Gpu {
        dev,
        q,
        mem,
        upd_mem,
        upd_busy: [0; PAIRS],
        resource: 0,
        backing: None,
        backing_size: 0,
        retired: None,
        width: 0,
        height: 0,
        next_id: 1,
        preferred: (0, 0),
        cursorq,
        cursor: 0,
        cursor_backing: None,
        cursor_sent: None,
        cursor_busy: false,
        inflight: (0..n).map(|_| None).collect(),
        context_init,
        capsets: Vec::new(),
        outstanding: BTreeSet::new(),
        next_fence: DONE_PREFIX.load(Ordering::Relaxed) + 1,
        next_ctx: 1,
        blob,
        hostmem,
        hostmem_free: hostmem.map(|(_, n)| alloc::vec![(0, n)]).unwrap_or_default(),
        scanout_3d: 0,
        flips: 0,
        firmware,
    };
    if virgl {
        let n = g.dev.cfg32(CFG_NUM_CAPSETS);
        for i in 0..n.min(16) {
            if g.call(CMD_GET_CAPSET_INFO, &[i, 0], HDR + 16) == RESP_OK_CAPSET_INFO {
                let at = SYNC_RESP + HDR;
                let c = VirglCapset { id: get(&g.mem, at), max_version: get(&g.mem, at + 4), max_size: get(&g.mem, at + 8), _reserved: 0 };
                log!("virtio-gpu: capset {} version {} ({} bytes)", c.id, c.max_version, c.max_size);
                g.capsets.push(c);
            }
        }
        log!("virtio-gpu: 3D (virgl){}", if context_init { ", context types" } else { "" });
    }
    if blob {
        match hostmem {
            Some((p, n)) => log!("virtio-gpu: blob resources, host-visible memory {} MB at {p:#x}", n >> 20),
            None => log!("virtio-gpu: blob resources (no host-visible memory)"),
        }
    }
    g.preferred = g.display_info().first().copied().unwrap_or((1024, 768));
    let how = match irq {
        Some(i) if i.kind == IRQ_INTX => alloc::format!("INTx on GSI {}", i.number),
        Some(i) => alloc::format!("MSI-X vector {:#x}", i.number),
        None => String::from("polled"),
    };
    log!("virtio-gpu {}: {} scanout(s), display {}x{}, {how}", g.dev.name(), scanouts, g.preferred.0, g.preferred.1);
    let preferred = g.preferred;
    *GPU.lock() = Some(g);

    // video= if given, else what the firmware showed, else the display's
    // preferred size; the screens move there.
    let want = video_mode(&kernel::cmdline());
    let (w, h) = want.or(firmware.map(|f| (f.width, f.height))).unwrap_or(preferred);
    let fb = match set_mode(w, h) {
        Some(fb) => Some(fb),
        None if (w, h) != preferred => set_mode(preferred.0, preferred.1),
        None => None,
    };
    let Some(fb) = fb else {
        log!("virtio-gpu: cannot set a mode");
        stop();
        return false;
    };
    if !kernel::display_framebuffer(&fb) {
        log!("virtio-gpu: the kernel did not take the framebuffer");
        stop();
        return false;
    }
    if !rs2_ddk::display::register(Adapter) {
        log!("virtio-gpu: another display driver runs");
        give_back();
        return false;
    }
    if virgl && !gpu3d::register(Virgl) {
        log!("virtio-gpu: another 3D GPU is registered: no 3D");
    }
    if !rs2_ddk::thread::spawn("viogpu", watch) {
        log!("virtio-gpu: no thread: host display changes are not seen");
    }
    true
}

/// `video=WIDTHxHEIGHT` on the command line (anything after the height,
/// such as `-32` or `@60`, is ignored).
fn video_mode(cmdline: &str) -> Option<(u32, u32)> {
    let v = cmdline.split_whitespace().find_map(|w| w.strip_prefix("video="))?;
    let (w, rest) = v.split_once(['x', 'X'])?;
    let h = rest.split(|c: char| !c.is_ascii_digit()).next()?;
    Some((w.parse().ok()?, h.parse().ok()?))
}

/// About twice a second: did the host change the display configuration?
/// Also collects what an interrupt may have missed.
fn watch() {
    while !rs2_ddk::thread::stopping() {
        time::sleep_ms(500);
        let changed = {
            let mut g = GPU.lock();
            let Some(gpu) = g.as_mut() else { return };
            gpu.reap(None);
            let c = gpu.dev.cfg32(CFG_EVENTS_READ) & EVENT_DISPLAY != 0;
            if c {
                gpu.dev.cfg_write8(CFG_EVENTS_CLEAR, EVENT_DISPLAY as u8);
            }
            c
        };
        if changed {
            rs2_ddk::display::host_size_changed();
        }
    }
}

/// Reset the device and forget it (nothing was handed to the kernel).
fn stop() {
    ACTIVE.store(false, Ordering::Relaxed);
    if let Some(g) = GPU.lock().take() {
        g.dev.reset();
    }
}

/// Reset the device; the screens go back to the firmware's framebuffer
/// if there was one, else they keep drawing into the backing, which is
/// then never freed.
fn give_back() {
    ACTIVE.store(false, Ordering::Relaxed);
    let Some(mut g) = GPU.lock().take() else { return };
    g.dev.reset();
    let back = g.firmware.is_some_and(|f| kernel::display_framebuffer(&f));
    if !back {
        core::mem::forget(g.backing.take());
        core::mem::forget(g.retired.take());
        log!("virtio-gpu: no display left (the screens draw where nothing shows)");
    }
}

/// Unloading: the device stops; virtio-vga shows its VGA side again.
fn exit() {
    give_back();
    log!("virtio-gpu: stopped");
}

/// Whether a `w` x `h` framebuffer would be a reasonable share of memory.
fn fits(w: u32, h: u32) -> bool {
    let pages = (w as u64 * h as u64 * 4).div_ceil(4096);
    (1..=MAX_DIM).contains(&w) && (1..=MAX_DIM).contains(&h) && pages * 4 <= kernel::free_pages()
}

/// Show `w` x `h` (32 bits per pixel, BGRX), in the backing if it fits,
/// else in a new one (allocated without holding the spin lock).
fn set_mode(w: u32, h: u32) -> Option<Framebuffer> {
    let need = w as usize * h as usize * 4;
    let have = GPU.lock().as_ref()?.backing_size;
    if w == 0 || h == 0 || w > MAX_DIM || h > MAX_DIM {
        return None;
    }
    let new = if need <= have {
        None
    } else {
        if !fits(w, h) {
            return None;
        }
        let Some(b) = Dma::new(need) else {
            log!("virtio-gpu: no memory for a {w}x{h} framebuffer");
            return None;
        };
        unsafe { core::ptr::write_bytes(b.ptr(0), 0, need) };
        Some((b, need))
    };
    let mut g = GPU.lock();
    let gpu = g.as_mut()?;
    if !gpu.show(w, h, new) {
        return None;
    }
    ACTIVE.store(true, Ordering::Relaxed);
    log!("virtio-gpu: mode {w}x{h}");
    gpu.framebuffer()
}

/// The display class's view of the adapter.
struct Adapter;

impl Display for Adapter {
    fn modes(&self) -> Vec<(u32, u32)> {
        let Some(preferred) = GPU.lock().as_ref().map(|g| g.preferred) else { return Vec::new() };
        let mut v: Vec<(u32, u32)> = MODES.iter().copied().filter(|&(w, h)| fits(w, h)).collect();
        if !v.contains(&preferred) && fits(preferred.0, preferred.1) {
            v.push(preferred);
            v.sort_unstable();
        }
        v
    }

    fn set_mode(&self, width: u32, height: u32) -> Option<Framebuffer> {
        set_mode(width, height)
    }

    /// The backing: PM may draw straight into it (modes then stay in it).
    fn pm_area(&self) -> Option<(u64, u64)> {
        let g = GPU.lock();
        let gpu = g.as_ref()?;
        Some((gpu.backing.as_ref()?.addr(0), gpu.backing_size as u64))
    }

    /// Asked now (GET_DISPLAY_INFO).
    fn preferred(&self) -> Option<(u32, u32)> {
        let mut g = GPU.lock();
        let gpu = g.as_mut()?;
        let p = gpu.display_info().first().copied()?;
        gpu.preferred = p;
        Some(p)
    }

    const CURSOR: bool = true;

    fn define_cursor(&self, w: u32, h: u32, hx: u32, hy: u32, pixels: &[u32]) -> bool {
        if w > CURSOR_DIM || h > CURSOR_DIM || pixels.len() < (w * h) as usize {
            return false;
        }
        let len = (CURSOR_DIM * CURSOR_DIM * 4) as usize;
        let Some(backing) = Dma::new(len) else { return false };
        unsafe { core::ptr::write_bytes(backing.ptr(0), 0, len) };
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
        let id = gpu.new_id();
        let addr = backing.addr(0);
        if !gpu.ok(CMD_RESOURCE_CREATE_2D, &[id, FORMAT_B8G8R8A8, CURSOR_DIM, CURSOR_DIM])
            || !gpu.ok(CMD_RESOURCE_ATTACH_BACKING, &[id, 1, addr as u32, (addr >> 32) as u32, len as u32, 0])
            || !gpu.ok(CMD_TRANSFER_TO_HOST_2D, &[0, 0, CURSOR_DIM, CURSOR_DIM, 0, 0, id, 0])
        {
            return false;
        }
        let old = core::mem::replace(&mut gpu.cursor, id);
        gpu.cursor_backing = Some(backing);
        gpu.cursor_sent = None;
        let mut sent = false;
        for _ in 0..SYNC_POLLS {
            if gpu.cursor_cmd(CMD_UPDATE_CURSOR, 0, 0, id, (hx, hy)) {
                sent = true;
                break;
            }
            gpu.pace();
        }
        if old != 0 {
            gpu.ok(CMD_RESOURCE_UNREF, &[old, 0]);
        }
        log!("virtio-gpu: hardware cursor {w}x{h}");
        sent
    }

    fn move_cursor(&self, x: u32, y: u32, visible: bool) {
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

    const UPDATE: bool = true;

    /// While a 3D frame is shown the framebuffer is not: what changed
    /// there is shown when the kernel puts it back (PM repaints then).
    fn update(&self, x: u32, y: u32, w: u32, h: u32) -> bool {
        if !ACTIVE.load(Ordering::Relaxed) {
            return true;
        }
        let Some(mut g) = GPU.try_lock() else { return false };
        let Some(gpu) = g.as_mut() else { return true };
        gpu.scanout_3d != 0 || gpu.update(x, y, w, h)
    }
}

/// The 3D class's view of the adapter: virgl.
struct Virgl;

fn with<T>(f: impl FnOnce(&mut Gpu) -> gpu3d::Result<T>) -> gpu3d::Result<T> {
    let mut g = GPU.lock();
    f(g.as_mut().ok_or(gpu3d::GPU_E_NO_GPU)?)
}

fn bad<T>() -> gpu3d::Result<T> {
    Err(gpu3d::GPU_E_NOT_SUPPORTED)
}

impl Gpu3d for Virgl {
    fn kind(&self) -> u32 {
        gpu3d::GPU3D_VIRGL
    }

    fn flags(&self) -> u32 {
        gpu3d::GPU3D_F_FLIP | if IRQ.load(Ordering::Relaxed) { gpu3d::GPU3D_F_FENCE_IRQ } else { 0 }
    }

    fn query(&self, what: u32, arg: u64) -> Option<Vec<u8>> {
        let mut g = GPU.lock();
        let gpu = g.as_mut()?;
        match what {
            gpu3d::GPU3D_Q_VIRGL_INFO => {
                let mut flags = rs2_ddk::VIRGL_3D;
                if gpu.context_init {
                    flags |= rs2_ddk::VIRGL_CONTEXT_INIT;
                }
                if gpu.blob {
                    flags |= rs2_ddk::VIRGL_BLOB;
                }
                let hostmem = gpu.hostmem.map_or(0, |h| h.1);
                let info = VirglInfo { flags, capsets: gpu.capsets.len() as u32, hostmem, hostmem_align: if hostmem != 0 { HOSTMEM_ALIGN } else { 0 } };
                Some(gpu3d::bytes(&info))
            }
            gpu3d::GPU3D_Q_VIRGL_CAPSETS => Some(gpu.capsets.iter().flat_map(|c| gpu3d::bytes(c)).collect()),
            gpu3d::GPU3D_Q_VIRGL_CAPSET => {
                let (id, version) = (arg as u32, (arg >> 32) as u32);
                let size = gpu.capsets.iter().find(|c| c.id == id)?.max_size as usize;
                let mem = Dma::new(64 + HDR + size)?;
                put(&mem, 0, &[CMD_GET_CAPSET, 0, 0, 0, 0, 0, id, version]);
                put(&mem, 64, &[0]);
                let bufs = [Buf::out(mem.addr(0), HDR + 8), Buf::into(mem.addr(64), HDR + size)];
                if !gpu.call_bufs(CMD_GET_CAPSET, &bufs) {
                    return None;
                }
                let r = get(&mem, 64);
                if r != RESP_OK_CAPSET {
                    log!("virtio-gpu: GET_CAPSET {id} v{version} failed ({r:#x})");
                    return None;
                }
                Some(mem.bytes(64 + HDR, size).to_vec())
            }
            gpu3d::GPU3D_Q_FLIPPED => Some((gpu.scanout_3d as u64).to_le_bytes().to_vec()),
            _ => None,
        }
    }

    fn create(&self, kind: u32, desc: &[u8], pages: &[u64]) -> gpu3d::Result<u64> {
        match kind {
            gpu3d::GPU3D_O_CONTEXT => {
                let c: VirglContext = gpu3d::read(desc).ok_or(gpu3d::GPU_E_NOT_SUPPORTED)?;
                with(|gpu| {
                    let id = gpu.next_ctx;
                    let name = &c.name[..(c.name_len as usize).min(64)];
                    let mut body = [0u32; 2 + 16];
                    body[0] = name.len() as u32;
                    body[1] = if gpu.context_init { c.capset & 0xff } else { 0 };
                    for (i, b) in name.iter().enumerate() {
                        body[2 + i / 4] |= (*b as u32) << (8 * (i % 4));
                    }
                    if !gpu.ok_ctx(CMD_CTX_CREATE, id, &body) {
                        return Err(gpu3d::GPU_E_REFUSED);
                    }
                    gpu.next_ctx += 1;
                    Ok(id as u64)
                })
            }
            gpu3d::GPU3D_O_RESOURCE => {
                let c: VirglResource = gpu3d::read(desc).ok_or(gpu3d::GPU_E_NOT_SUPPORTED)?;
                let runs = runs(pages);
                with(|gpu| {
                    let res = gpu.new_id();
                    let body = [res, c.target, c.format, c.bind, c.width, c.height, c.depth, c.array_size, c.last_level, c.nr_samples, c.flags, 0];
                    if !gpu.ok(CMD_RESOURCE_CREATE_3D, &body) {
                        return Err(gpu3d::GPU_E_REFUSED);
                    }
                    let mut words = alloc::vec![CMD_RESOURCE_ATTACH_BACKING, 0, 0, 0, 0, 0, res, runs.len() as u32];
                    for &(a, n) in &runs {
                        words.extend_from_slice(&[a as u32, (a >> 32) as u32, n, 0]);
                    }
                    let r = gpu.call_long(CMD_RESOURCE_ATTACH_BACKING, &words);
                    if r != RESP_OK_NODATA {
                        log!("virtio-gpu: backing of resource {res} not attached ({r:#x})");
                        gpu.ok(CMD_RESOURCE_UNREF, &[res, 0]);
                        return Err(gpu3d::GPU_E_NO_MEMORY);
                    }
                    Ok(res as u64)
                })
            }
            gpu3d::GPU3D_O_BLOB => {
                let b: VirglBlob = gpu3d::read(desc).ok_or(gpu3d::GPU_E_NOT_SUPPORTED)?;
                let runs = runs(pages);
                with(|gpu| {
                    if !gpu.blob {
                        return bad();
                    }
                    let res = gpu.new_id();
                    let mut words = alloc::vec![CMD_RESOURCE_CREATE_BLOB, 0, 0, 0, b.ctx, 0];
                    words.extend_from_slice(&[res, b.blob_mem, b.flags, runs.len() as u32, b.blob_id as u32, (b.blob_id >> 32) as u32, b.size as u32, (b.size >> 32) as u32]);
                    for &(a, n) in &runs {
                        words.extend_from_slice(&[a as u32, (a >> 32) as u32, n, 0]);
                    }
                    let r = gpu.call_long(CMD_RESOURCE_CREATE_BLOB, &words);
                    if r != RESP_OK_NODATA {
                        log!("virtio-gpu: blob resource {res} not created ({r:#x})");
                        return Err(gpu3d::GPU_E_REFUSED);
                    }
                    Ok(res as u64)
                })
            }
            _ => bad(),
        }
    }

    fn destroy(&self, kind: u32, id: u64) -> gpu3d::Result<()> {
        let id = id as u32;
        with(|gpu| match kind {
            gpu3d::GPU3D_O_CONTEXT => {
                gpu.ok_ctx(CMD_CTX_DESTROY, id, &[]);
                Ok(())
            }
            gpu3d::GPU3D_O_RESOURCE | gpu3d::GPU3D_O_BLOB => {
                if gpu.scanout_3d == id {
                    gpu.unscan();
                }
                gpu.ok(CMD_RESOURCE_UNREF, &[id, 0]);
                Ok(())
            }
            _ => bad(),
        })
    }

    fn control(&self, op: u32, id: u64, arg: &mut [u8]) -> gpu3d::Result<()> {
        let res = id as u32;
        match op {
            gpu3d::GPU3D_C_ATTACH | gpu3d::GPU3D_C_DETACH => {
                let ctx: u32 = gpu3d::read(arg).ok_or(gpu3d::GPU_E_NOT_SUPPORTED)?;
                let cmd = if op == gpu3d::GPU3D_C_ATTACH { CMD_CTX_ATTACH_RESOURCE } else { CMD_CTX_DETACH_RESOURCE };
                with(|gpu| if gpu.ok_ctx(cmd, ctx, &[res, 0]) { Ok(()) } else { Err(gpu3d::GPU_E_REFUSED) })
            }
            gpu3d::GPU3D_C_MAP_BLOB => {
                let mut m: VirglMap = gpu3d::read(arg).ok_or(gpu3d::GPU_E_NOT_SUPPORTED)?;
                with(|gpu| {
                    let (base, _) = gpu.hostmem.ok_or(gpu3d::GPU_E_NOT_SUPPORTED)?;
                    let need = m.size.max(1).next_multiple_of(HOSTMEM_ALIGN);
                    let at = gpu.alloc_hostmem(need).ok_or(gpu3d::GPU_E_NO_MEMORY)?;
                    let r = gpu.call_ctx(CMD_RESOURCE_MAP_BLOB, m.ctx, &[res, 0, at as u32, (at >> 32) as u32], HDR + 8);
                    if r != RESP_OK_MAP_INFO {
                        log!("virtio-gpu: MAP_BLOB of resource {res} failed ({r:#x})");
                        gpu.free_hostmem(at, need);
                        return Err(gpu3d::GPU_E_REFUSED);
                    }
                    m.cache = get(&gpu.mem, SYNC_RESP + HDR);
                    m.phys = base + at;
                    m.offset = at;
                    Ok(())
                })?;
                gpu3d::write(arg, m)
            }
            gpu3d::GPU3D_C_UNMAP_BLOB => {
                let m: VirglMap = gpu3d::read(arg).ok_or(gpu3d::GPU_E_NOT_SUPPORTED)?;
                with(|gpu| {
                    let ok = gpu.ok_ctx(CMD_RESOURCE_UNMAP_BLOB, m.ctx, &[res, 0]);
                    gpu.free_hostmem(m.offset, m.size.max(1).next_multiple_of(HOSTMEM_ALIGN));
                    if ok { Ok(()) } else { Err(gpu3d::GPU_E_REFUSED) }
                })
            }
            gpu3d::GPU3D_C_TRANSFER => {
                let mut t: VirglTransfer = gpu3d::read(arg).ok_or(gpu3d::GPU_E_NOT_SUPPORTED)?;
                let cmd = if t.to_host != 0 { CMD_TRANSFER_TO_HOST_3D } else { CMD_TRANSFER_FROM_HOST_3D };
                let b = t.boxx;
                let body = [b[0], b[1], b[2], b[3], b[4], b[5], t.offset as u32, (t.offset >> 32) as u32, res, t.level, t.stride, t.layer_stride];
                t.fence = with(|gpu| gpu.fenced(cmd, t.ctx, None, &body, &[]))?;
                gpu3d::write(arg, t)
            }
            _ => bad(),
        }
    }

    fn submit(&self, context: Option<u64>, ring: Option<u32>, cmds: &[u8]) -> gpu3d::Result<u64> {
        let ctx = context.ok_or(gpu3d::GPU_E_NO_CONTEXT)? as u32;
        with(|gpu| gpu.fenced(CMD_SUBMIT_3D, ctx, ring, &[cmds.len() as u32, 0], cmds))
    }

    /// Collects what came back first (the kernel polls this way when
    /// there is no interrupt).
    fn fence_done(&self, fence: u64) -> bool {
        if fence == 0 || DONE_PREFIX.load(Ordering::Acquire) >= fence {
            return true;
        }
        if let Some(mut g) = GPU.try_lock() {
            if let Some(gpu) = g.as_mut() {
                gpu.pace();
                gpu.reap(None);
            }
        }
        DONE_PREFIX.load(Ordering::Acquire) >= fence
    }

    /// Polling, yielding the CPU (the kernel sleeps on the interrupt
    /// itself when there is one).
    fn fence_wait(&self, fence: u64, ms: u64) -> gpu3d::Result<bool> {
        let start = time::uptime_ms();
        loop {
            if self.fence_done(fence) {
                return Ok(true);
            }
            if time::uptime_ms().saturating_sub(start) >= ms {
                return Ok(false);
            }
            time::yield_now();
        }
    }

    fn last_fence(&self, submitted: bool) -> u64 {
        if submitted { GPU.lock().as_ref().map_or(0, |g| g.next_fence - 1) } else { DONE_PREFIX.load(Ordering::Acquire) }
    }

    /// Show 3D resource `handle` (the mode's size) on scanout 0 in place
    /// of the framebuffer and flush it; call again for each frame.
    fn flip(&self, handle: u64, _stride: u32, w: u32, h: u32) -> bool {
        let res = handle as u32;
        let mut g = GPU.lock();
        let Some(gpu) = g.as_mut() else { return false };
        if res == 0 || w != gpu.width || h != gpu.height {
            return false;
        }
        if gpu.scanout_3d != res {
            if !gpu.ok(CMD_SET_SCANOUT, &[0, 0, w, h, 0, res]) {
                return false;
            }
            gpu.scanout_3d = res;
        }
        gpu.flips += 1;
        gpu.ok(CMD_RESOURCE_FLUSH, &[0, 0, w, h, res, 0])
    }

    fn end_flip(&self, from_tick: bool) -> bool {
        let mut g = if from_tick {
            match GPU.try_lock() {
                Some(g) => g,
                None => return false,
            }
        } else {
            GPU.lock()
        };
        g.as_mut().is_some_and(|gpu| gpu.unscan())
    }

    fn flip_release(&self, handle: u64, _bytes: u64) -> bool {
        let mut g = GPU.lock();
        g.as_mut().is_some_and(|gpu| gpu.scanout_3d == handle as u32 && gpu.unscan())
    }

    fn flips(&self) -> u64 {
        GPU.lock().as_ref().map_or(0, |g| g.flips)
    }
}
