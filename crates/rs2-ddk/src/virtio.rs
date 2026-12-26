//! A virtio PCI transport for modules (virtio 1.x devices only): the
//! common configuration, notification, ISR and device configuration
//! windows the vendor capabilities describe, split virtqueues, and one
//! interrupt for the whole device.
//!
//! This is module-side code over the DDK's PCI, MMIO, DMA and interrupt
//! calls, not a kernel interface: the kernel keeps its own transport for
//! the virtio drivers built into it (block, SCSI). Legacy (0.9.5) devices
//! are not supported; types that exist only as virtio 1.x devices
//! (input, ...) never need them.
//!
//! Interrupts: [`Device::irq`] asks the kernel for MSI-X (entry 0, which
//! every queue set up with `irq` then uses; configuration changes get no
//! vector) or else INTx, whose handler reads [`Isr`] to acknowledge it.
//! Without either the driver polls.

use alloc::vec::Vec;
use core::ptr::{read_volatile, write_volatile};
use core::sync::atomic::{fence, Ordering};

use crate::dma::Dma;
use crate::{irq, log, mmio_map, pci, IrqHandler, IrqInfo, IRQ_MSIX, IRQ_WANT_INTX, IRQ_WANT_MSIX};

/// PCI vendor of virtio devices.
pub const VENDOR: u16 = 0x1af4;
/// The PCI device ID of a virtio 1.x device of type `t`.
pub const fn device_id(t: u16) -> u16 {
    0x1040 + t
}

// Device status bits.
pub const ACKNOWLEDGE: u8 = 1;
pub const DRIVER: u8 = 2;
pub const DRIVER_OK: u8 = 4;
pub const FEATURES_OK: u8 = 8;
pub const FAILED: u8 = 0x80;
/// Feature bit every modern device offers.
pub const F_VERSION_1: u64 = 1 << 32;
/// The device's DMA goes through the IOMMU. Drivers give it the addresses of
/// [`crate::dma::Dma`] in any case.
pub const F_ACCESS_PLATFORM: u64 = 1 << 33;

// Capability types (cfg_type).
const CAP_COMMON: u8 = 1;
const CAP_NOTIFY: u8 = 2;
const CAP_ISR: u8 = 3;
const CAP_DEVICE: u8 = 4;
const CAP_SHARED_MEMORY: u8 = 8;

// struct virtio_pci_common_cfg.
const DEVICE_FEATURE_SELECT: usize = 0x00;
const DEVICE_FEATURE: usize = 0x04;
const DRIVER_FEATURE_SELECT: usize = 0x08;
const DRIVER_FEATURE: usize = 0x0c;
const MSIX_CONFIG: usize = 0x10;
const NUM_QUEUES: usize = 0x12;
const DEVICE_STATUS: usize = 0x14;
const CONFIG_GENERATION: usize = 0x15;
const QUEUE_SELECT: usize = 0x16;
const QUEUE_SIZE: usize = 0x18;
const QUEUE_MSIX_VECTOR: usize = 0x1a;
const QUEUE_ENABLE: usize = 0x1c;
const QUEUE_NOTIFY_OFF: usize = 0x1e;
const QUEUE_DESC: usize = 0x20;
const QUEUE_DRIVER: usize = 0x28;
const QUEUE_DEVICE: usize = 0x30;
/// No MSI-X vector.
const NO_VECTOR: u16 = 0xffff;
/// Largest queue a driver asks for.
const MAX_QUEUE: u16 = 256;

/// The ISR status register: reading it acknowledges an INTx interrupt
/// (bit 0 a queue, bit 1 a configuration change). Copyable into an
/// interrupt handler's context.
#[derive(Clone, Copy)]
pub struct Isr(*mut u8);

unsafe impl Send for Isr {}
unsafe impl Sync for Isr {}

impl Isr {
    pub fn read(self) -> u8 {
        if self.0.is_null() { 0 } else { unsafe { read_volatile(self.0) } }
    }
}

/// A virtio 1.x function and its register windows.
pub struct Device {
    pub pci: pci::Device,
    common: *mut u8,
    notify: *mut u8,
    notify_mult: u32,
    isr: *mut u8,
    device: *mut u8,
    /// Features accepted by [`Device::negotiate`].
    pub features: u64,
    /// The interrupt [`Device::irq`] set up.
    pub irq: Option<IrqInfo>,
}

unsafe impl Send for Device {}

fn cfg8(d: &pci::Device, off: u8) -> u8 {
    (d.read(off & !3) >> ((off & 3) * 8)) as u8
}

/// Map the window a capability describes, if it lies in a memory BAR.
fn map_cap(d: &pci::Device, bar: u8, offset: u32, len: u32) -> Option<*mut u8> {
    if bar > 5 || d.read(0x10 + bar * 4) & 1 != 0 || len == 0 {
        return None;
    }
    let base = d.bar(bar);
    (base != 0).then(|| mmio_map(base + offset as u64, len as u64))
}

impl Device {
    /// Find the register windows of a virtio 1.x function and enable it
    /// (decoding, bus mastering, INTx masked until [`Device::irq`]).
    pub fn new(d: &pci::Device) -> Option<Device> {
        d.enable();
        d.set_intx_disabled(true);
        // The vendor capabilities: (type, BAR, offset, length, notify multiplier).
        let mut caps = Vec::new();
        if d.read(0x04) >> 16 & 0x10 != 0 {
            let mut off = cfg8(d, 0x34) & !3;
            for _ in 0..48 {
                if off < 0x40 {
                    break;
                }
                if cfg8(d, off) == 0x09 {
                    let typ = cfg8(d, off + 3);
                    let extra = if typ == CAP_NOTIFY { d.read(off + 16) } else { 0 };
                    caps.push((typ, cfg8(d, off + 4), d.read(off + 8), d.read(off + 12), extra));
                }
                off = cfg8(d, off + 1) & !3;
            }
        }
        let find = |t: u8| caps.iter().find(|c| c.0 == t && c.1 <= 5 && d.read(0x10 + c.1 * 4) & 1 == 0).copied();
        let (c, n, i) = (find(CAP_COMMON)?, find(CAP_NOTIFY)?, find(CAP_ISR)?);
        Some(Device {
            pci: *d,
            common: map_cap(d, c.1, c.2, c.3)?,
            notify: map_cap(d, n.1, n.2, n.3)?,
            notify_mult: n.4,
            isr: map_cap(d, i.1, i.2, i.3)?,
            device: find(CAP_DEVICE).and_then(|x| map_cap(d, x.1, x.2, x.3)).unwrap_or(core::ptr::null_mut()),
            features: 0,
            irq: None,
        })
    }

    pub fn name(&self) -> alloc::string::String {
        self.pci.bdf()
    }

    /// Shared memory region `id` (VIRTIO_PCI_CAP_SHARED_MEMORY_CFG): its
    /// physical address and length, if the device has it in a memory BAR.
    pub fn shared_memory(&self, id: u8) -> Option<(u64, u64)> {
        let d = &self.pci;
        if d.read(0x04) >> 16 & 0x10 == 0 {
            return None;
        }
        let mut off = cfg8(d, 0x34) & !3;
        for _ in 0..48 {
            if off < 0x40 {
                break;
            }
            if cfg8(d, off) == 0x09 && cfg8(d, off + 3) == CAP_SHARED_MEMORY && cfg8(d, off + 5) == id && cfg8(d, off + 2) >= 24 {
                let bar = cfg8(d, off + 4);
                if bar > 5 || d.read(0x10 + bar * 4) & 1 != 0 {
                    return None;
                }
                let offset = d.read(off + 8) as u64 | (d.read(off + 16) as u64) << 32;
                let len = d.read(off + 12) as u64 | (d.read(off + 20) as u64) << 32;
                let base = d.bar(bar);
                return (base != 0 && len != 0).then_some((base + offset, len));
            }
            off = cfg8(d, off + 1) & !3;
        }
        None
    }

    fn c8(&self, off: usize) -> u8 {
        unsafe { read_volatile(self.common.add(off)) }
    }
    fn c16(&self, off: usize) -> u16 {
        unsafe { read_volatile(self.common.add(off) as *const u16) }
    }
    fn c32(&self, off: usize) -> u32 {
        unsafe { read_volatile(self.common.add(off) as *const u32) }
    }
    fn w8(&self, off: usize, v: u8) {
        unsafe { write_volatile(self.common.add(off), v) }
    }
    fn w16(&self, off: usize, v: u16) {
        unsafe { write_volatile(self.common.add(off) as *mut u16, v) }
    }
    fn w32(&self, off: usize, v: u32) {
        unsafe { write_volatile(self.common.add(off) as *mut u32, v) }
    }
    fn w64(&self, off: usize, v: u64) {
        self.w32(off, v as u32);
        self.w32(off + 4, (v >> 32) as u32);
    }

    pub fn status(&self) -> u8 {
        self.c8(DEVICE_STATUS)
    }

    fn add_status(&self, bits: u8) {
        self.w8(DEVICE_STATUS, self.status() | bits);
    }

    /// Reset the device: it stops using its queues (wait up to a second
    /// for status to read 0).
    pub fn reset(&self) {
        self.w8(DEVICE_STATUS, 0);
        let end = crate::time::uptime_ms() + 1000;
        while self.status() != 0 && crate::time::uptime_ms() < end {
            core::hint::spin_loop();
        }
    }

    /// Reset, acknowledge and negotiate: accept the device's features in
    /// `supported` (VERSION_1 is added). Returns the device's full feature
    /// set, or None if it refused ours.
    pub fn negotiate(&mut self, supported: u64) -> Option<u64> {
        self.reset();
        self.add_status(ACKNOWLEDGE);
        self.add_status(DRIVER);
        self.w32(DEVICE_FEATURE_SELECT, 0);
        let lo = self.c32(DEVICE_FEATURE) as u64;
        self.w32(DEVICE_FEATURE_SELECT, 1);
        let offered = lo | (self.c32(DEVICE_FEATURE) as u64) << 32;
        let want = offered & (supported | F_VERSION_1 | F_ACCESS_PLATFORM);
        if want & F_VERSION_1 == 0 {
            log!("virtio {}: no VIRTIO_F_VERSION_1", self.name());
            self.fail();
            return None;
        }
        self.w32(DRIVER_FEATURE_SELECT, 0);
        self.w32(DRIVER_FEATURE, want as u32);
        self.w32(DRIVER_FEATURE_SELECT, 1);
        self.w32(DRIVER_FEATURE, (want >> 32) as u32);
        self.add_status(FEATURES_OK);
        if self.status() & FEATURES_OK == 0 {
            log!("virtio {}: features {want:#x} not accepted", self.name());
            self.fail();
            return None;
        }
        self.features = want;
        Some(offered)
    }

    /// The device may run: all queues are set up.
    pub fn ready(&self) {
        self.add_status(DRIVER_OK);
    }

    /// Give up on the device.
    pub fn fail(&self) {
        self.add_status(FAILED);
    }

    pub fn num_queues(&self) -> u16 {
        self.c16(NUM_QUEUES)
    }

    /// The ISR status register, for an INTx handler.
    pub fn isr(&self) -> Isr {
        Isr(self.isr)
    }

    /// Ask for the device's interrupt: MSI-X (entry 0, for the queues set
    /// up with `irq` afterwards) or INTx (the handler reads [`Isr`]).
    /// Call after [`Device::negotiate`] and before setting up queues.
    pub fn irq(&mut self, handler: IrqHandler, ctx: usize) -> Option<IrqInfo> {
        let info = irq::setup(&self.pci, IRQ_WANT_MSIX | IRQ_WANT_INTX, handler, ctx)?;
        if info.kind == IRQ_MSIX {
            self.w16(MSIX_CONFIG, NO_VECTOR);
        }
        self.irq = Some(info);
        Some(info)
    }

    /// Configuration changes interrupt too (through [`Device::irq`]'s
    /// interrupt; under INTx the handler sees ISR bit 1). False without
    /// an interrupt or if the device refuses the vector.
    pub fn config_irq(&mut self) -> bool {
        match self.irq {
            Some(i) if i.kind == IRQ_MSIX => {
                self.w16(MSIX_CONFIG, 0);
                self.c16(MSIX_CONFIG) == 0
            }
            Some(_) => true,
            None => false,
        }
    }

    /// Set up virtqueue `index` with up to `want` entries; `irq`: used
    /// buffers interrupt through [`Device::irq`]'s interrupt (else the
    /// queue is polled). None if the device has no such queue.
    pub fn queue(&mut self, index: u16, want: u16, irq: bool) -> Option<Virtqueue> {
        if index >= self.num_queues() {
            return None;
        }
        self.w16(QUEUE_SELECT, index);
        let max = self.c16(QUEUE_SIZE);
        if max == 0 {
            return None;
        }
        let mut n = 1u16;
        while n * 2 <= max.min(want.clamp(1, MAX_QUEUE)) {
            n *= 2;
        }
        let mut q = Virtqueue::new(index, n)?;
        self.w16(QUEUE_SIZE, n);
        self.w64(QUEUE_DESC, q.desc_addr());
        self.w64(QUEUE_DRIVER, q.avail_addr());
        self.w64(QUEUE_DEVICE, q.used_addr());
        let off = self.c16(QUEUE_NOTIFY_OFF) as usize * self.notify_mult as usize;
        q.notify = unsafe { self.notify.add(off) };
        let interrupts = irq
            && match self.irq {
                Some(i) if i.kind == IRQ_MSIX => {
                    self.w16(QUEUE_MSIX_VECTOR, 0);
                    self.c16(QUEUE_MSIX_VECTOR) == 0
                }
                Some(_) => true,
                None => false,
            };
        q.set_interrupts(interrupts);
        self.w16(QUEUE_ENABLE, 1);
        Some(q)
    }

    /// Read `out.len()` bytes of device configuration at `off`, consistently
    /// (again while the configuration generation changes).
    pub fn cfg_read(&self, off: usize, out: &mut [u8]) {
        if self.device.is_null() {
            out.fill(0);
            return;
        }
        loop {
            let generation = self.c8(CONFIG_GENERATION);
            for (i, x) in out.iter_mut().enumerate() {
                *x = unsafe { read_volatile(self.device.add(off + i)) };
            }
            if self.c8(CONFIG_GENERATION) == generation {
                return;
            }
        }
    }

    pub fn cfg8(&self, off: usize) -> u8 {
        let mut b = [0u8];
        self.cfg_read(off, &mut b);
        b[0]
    }

    pub fn cfg16(&self, off: usize) -> u16 {
        if self.device.is_null() {
            return 0;
        }
        unsafe { read_volatile(self.device.add(off) as *const u16) }
    }

    pub fn cfg32(&self, off: usize) -> u32 {
        if self.device.is_null() {
            return 0;
        }
        unsafe { read_volatile(self.device.add(off) as *const u32) }
    }

    pub fn cfg_write8(&self, off: usize, v: u8) {
        if !self.device.is_null() {
            unsafe { write_volatile(self.device.add(off), v) }
        }
    }
}

const PAGE: usize = 4096;
const DESC_NEXT: u16 = 1;
const DESC_WRITE: u16 = 2;
const AVAIL_NO_INTERRUPT: u16 = 1;
const USED_NO_NOTIFY: u16 = 1;
const MAX_CHAIN: usize = 8;

/// One buffer of a request: physical address, length, and whether the
/// device writes it (else it reads it).
#[derive(Clone, Copy)]
pub struct Buf {
    pub addr: u64,
    pub len: u32,
    pub device_writes: bool,
}

impl Buf {
    pub fn out(addr: u64, len: usize) -> Buf {
        Buf { addr, len: len as u32, device_writes: false }
    }

    pub fn into(addr: u64, len: usize) -> Buf {
        Buf { addr, len: len as u32, device_writes: true }
    }
}

/// A buffer chain the device has finished with.
#[derive(Clone, Copy, Debug)]
pub struct Used {
    pub head: u16,
    /// Bytes the device wrote.
    pub len: u32,
    /// Address of the first buffer of the chain.
    pub addr: u64,
}

/// A split virtqueue in one block of DMA memory (descriptors, available
/// ring, then the used ring on the next page). Neither indirect
/// descriptors nor event indices are used.
pub struct Virtqueue {
    pub index: u16,
    size: u16,
    mem: Dma,
    avail_off: usize,
    used_off: usize,
    free: Vec<u16>,
    next_avail: u16,
    last_used: u16,
    notify: *mut u8,
}

unsafe impl Send for Virtqueue {}

impl Virtqueue {
    fn new(index: u16, size: u16) -> Option<Virtqueue> {
        let n = size as usize;
        let avail_off = 16 * n;
        let used_off = (avail_off + 6 + 2 * n).next_multiple_of(PAGE);
        let bytes = (used_off + 6 + 8 * n).next_multiple_of(PAGE);
        let mem = Dma::new(bytes)?;
        unsafe { core::ptr::write_bytes(mem.ptr(0), 0, bytes) };
        let q = Virtqueue {
            index,
            size,
            mem,
            avail_off,
            used_off,
            free: (0..size).rev().collect(),
            next_avail: 0,
            last_used: 0,
            notify: core::ptr::null_mut(),
        };
        Some(q)
    }

    fn ptr(&self, off: usize) -> *mut u8 {
        self.mem.ptr(off)
    }

    fn desc(&self, i: u16) -> *mut u8 {
        self.ptr(i as usize * 16)
    }

    pub fn size(&self) -> u16 {
        self.size
    }

    pub fn desc_addr(&self) -> u64 {
        self.mem.addr(0)
    }

    pub fn avail_addr(&self) -> u64 {
        self.mem.addr(self.avail_off)
    }

    pub fn used_addr(&self) -> u64 {
        self.mem.addr(self.used_off)
    }

    pub fn free_count(&self) -> usize {
        self.free.len()
    }

    /// Ask the device for used-buffer interrupts or not.
    pub fn set_interrupts(&mut self, on: bool) {
        let v = if on { 0 } else { AVAIL_NO_INTERRUPT };
        unsafe { write_volatile(self.ptr(self.avail_off) as *mut u16, v) };
    }

    /// Put a chain of buffers on the available ring (the device sees it
    /// after [`Virtqueue::kick`]). Returns the head descriptor, or None if
    /// the queue is full. Does not allocate (interrupt handlers refill).
    pub fn add(&mut self, bufs: &[Buf]) -> Option<u16> {
        let mut ids = [0u16; MAX_CHAIN];
        if bufs.is_empty() || bufs.len() > MAX_CHAIN || bufs.len() > self.free.len() {
            return None;
        }
        for id in ids.iter_mut().take(bufs.len()) {
            *id = self.free.pop().unwrap();
        }
        for (i, b) in bufs.iter().enumerate() {
            let d = self.desc(ids[i]);
            let mut flags = if b.device_writes { DESC_WRITE } else { 0 };
            let next = if i + 1 < bufs.len() {
                flags |= DESC_NEXT;
                ids[i + 1]
            } else {
                0
            };
            unsafe {
                write_volatile(d as *mut u64, b.addr);
                write_volatile(d.add(8) as *mut u32, b.len);
                write_volatile(d.add(12) as *mut u16, flags);
                write_volatile(d.add(14) as *mut u16, next);
            }
        }
        let head = ids[0];
        let slot = self.avail_off + 4 + 2 * (self.next_avail % self.size) as usize;
        unsafe { write_volatile(self.ptr(slot) as *mut u16, head) };
        self.next_avail = self.next_avail.wrapping_add(1);
        fence(Ordering::SeqCst);
        unsafe { write_volatile(self.ptr(self.avail_off + 2) as *mut u16, self.next_avail) };
        Some(head)
    }

    /// Tell the device about new buffers (unless it said it polls).
    pub fn kick(&self) {
        fence(Ordering::SeqCst);
        let flags = unsafe { read_volatile(self.ptr(self.used_off) as *const u16) };
        if flags & USED_NO_NOTIFY == 0 && !self.notify.is_null() {
            unsafe { write_volatile(self.notify as *mut u16, self.index) };
        }
    }

    /// Whether the device has returned a chain.
    pub fn has_used(&self) -> bool {
        unsafe { read_volatile(self.ptr(self.used_off + 2) as *const u16) != self.last_used }
    }

    /// The next chain the device has returned, if any; its descriptors are
    /// free again.
    pub fn pop(&mut self) -> Option<Used> {
        let idx = unsafe { read_volatile(self.ptr(self.used_off + 2) as *const u16) };
        if idx == self.last_used {
            return None;
        }
        fence(Ordering::SeqCst);
        let e = self.used_off + 4 + 8 * (self.last_used % self.size) as usize;
        let (id, len) = unsafe { (read_volatile(self.ptr(e) as *const u32), read_volatile(self.ptr(e + 4) as *const u32)) };
        self.last_used = self.last_used.wrapping_add(1);
        let head = id as u16;
        if head >= self.size {
            return None;
        }
        let addr = unsafe { read_volatile(self.desc(head) as *const u64) };
        let mut i = head;
        for _ in 0..self.size {
            self.free.push(i);
            let d = self.desc(i);
            let flags = unsafe { read_volatile(d.add(12) as *const u16) };
            if flags & DESC_NEXT == 0 {
                break;
            }
            i = unsafe { read_volatile(d.add(14) as *const u16) };
        }
        Some(Used { head, len, addr })
    }
}
