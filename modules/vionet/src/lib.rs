//! virtio-net as a loadable module, `VIONET.KMD` (docs/MODULES.md): the
//! paravirtual network adapter of KVM/QEMU, Proxmox, UTM and cloud VMs,
//! handed to the kernel's network layer through the DDK's network class.
//! The transport is the DDK's module-side virtio library (virtio 1.x).
//!
//! Queue 0 receives, queue 1 transmits. Every packet is preceded by a
//! 12-byte `virtio_net_hdr`; no offloads are negotiated, so it is all
//! zeros on transmit and ignored on receive. Buffers are two-descriptor
//! chains (header, frame). The receive queue is kept full of [`SLOT`]-byte
//! buffers; transmit slots are recycled as the device returns them.
//! Features: MAC (the address from the configuration space) and STATUS
//! (link state); without MAC a locally administered address is made up.
//! With an interrupt (MSI-X, else INTx) the receive queue and
//! configuration changes (link state) wake the network thread; transmit
//! buffers are reclaimed on the next send, so that queue does not
//! interrupt. Without one the network layer polls the receive queue.

#![no_std]

extern crate alloc;

use alloc::boxed::Box;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, Ordering};

use rs2_ddk::dma::Dma;
use rs2_ddk::net::Nic;
use rs2_ddk::sync::SpinLock;
use rs2_ddk::virtio::{self, Buf, Device, Isr, Virtqueue};
use rs2_ddk::{kernel, log, pci, PciMatch, IRQ_INTX};

rs2_ddk::module! {
    name: "virtio-net",
    // The modern ID, and the transitional one QEMU gives it on a PCI (not
    // PCIe) bus, driven through its modern capabilities.
    pci: [PciMatch::id(virtio::VENDOR, virtio::device_id(1)), PciMatch::id(virtio::VENDOR, 0x1000)],
    probe: probe,
    exit: exit,
}

const F_MAC: u64 = 1 << 5;
const F_STATUS: u64 = 1 << 16;

const CFG_MAC: usize = 0;
const CFG_STATUS: usize = 6;
const S_LINK_UP: u16 = 1;

const RX: u16 = 0;
const TX: u16 = 1;
const QUEUE: u16 = 256;
const HDR: usize = 12;
/// Per-buffer memory: header at 0, frame at 16.
const SLOT: usize = 2048;
const DATA: usize = 16;
const MAX_FRAME: usize = SLOT - DATA;

struct Queues {
    rx: Virtqueue,
    rxmem: Dma,
    tx: Virtqueue,
    txmem: Dma,
    /// Transmit slots not in use.
    tx_free: Vec<usize>,
}

impl Queues {
    fn post_rx(&mut self, slot: usize) {
        let _ = self.rx.add(&[Buf::into(self.rxmem.addr(slot * SLOT), HDR), Buf::into(self.rxmem.addr(slot * SLOT + DATA), MAX_FRAME)]);
    }

    /// Take back the transmit buffers the device is done with.
    fn reclaim_tx(&mut self) {
        while let Some(u) = self.tx.pop() {
            let slot = ((u.addr - self.txmem.addr(0)) as usize) / SLOT;
            self.tx_free.push(slot);
        }
    }
}

pub struct VirtioNet {
    name: String,
    mac: [u8; 6],
    has_status: bool,
    /// The receive queue interrupts.
    irq: bool,
    q: SpinLock<Queues>,
    dev: Device,
}

unsafe impl Send for VirtioNet {}
unsafe impl Sync for VirtioNet {}

/// What the interrupt handler needs (kept for good: the vector stays).
struct IrqCtx {
    isr: Isr,
    intx: AtomicBool,
}

unsafe impl Sync for IrqCtx {}
unsafe impl Send for IrqCtx {}

unsafe extern "C" fn on_irq(ctx: usize) {
    let c = unsafe { &*(ctx as *const IrqCtx) };
    // INTx: bit 0 a queue, bit 1 a configuration change; neither, not ours.
    if c.intx.load(Ordering::Relaxed) && c.isr.read() & 3 == 0 {
        return;
    }
    rs2_ddk::net::kick();
}

static RUNNING: SpinLock<Vec<Arc<VirtioNet>>> = SpinLock::new(Vec::new());

fn probe(d: &pci::Device) -> bool {
    let Some(mut dev) = Device::new(d) else {
        log!("virtio-net {}: no virtio 1.x registers", d.bdf());
        return false;
    };
    if dev.negotiate(F_MAC | F_STATUS).is_none() {
        return false;
    }
    let has_mac = dev.features & F_MAC != 0;
    let has_status = dev.features & F_STATUS != 0;
    let mac = if has_mac {
        let mut m = [0u8; 6];
        dev.cfg_read(CFG_MAC, &mut m);
        m
    } else {
        // Locally administered, from the TSC.
        let t = kernel::rdtsc().to_le_bytes();
        [0x02, 0x52, t[0], t[1], t[2], t[3]]
    };
    let ctx: &'static IrqCtx = Box::leak(Box::new(IrqCtx { isr: dev.isr(), intx: AtomicBool::new(false) }));
    let irq = dev.irq(on_irq, ctx as *const IrqCtx as usize);
    if let Some(i) = irq {
        ctx.intx.store(i.kind == IRQ_INTX, Ordering::Relaxed);
        if has_status && !dev.config_irq() {
            log!("virtio-net {}: no interrupt for link changes", dev.name());
        }
    }
    let (Some(rx), Some(tx)) = (dev.queue(RX, QUEUE, irq.is_some()), dev.queue(TX, QUEUE, false)) else {
        log!("virtio-net {}: cannot set up the queues", dev.name());
        dev.fail();
        return false;
    };
    let rx_slots = rx.size() as usize / 2;
    let tx_slots = tx.size() as usize / 2;
    let (Some(rxmem), Some(txmem)) = (Dma::new(rx_slots * SLOT), Dma::new(tx_slots * SLOT)) else {
        dev.fail();
        return false;
    };
    let mut q = Queues { rx, rxmem, tx, txmem, tx_free: (0..tx_slots).rev().collect() };
    for s in 0..rx_slots {
        q.post_rx(s);
    }
    dev.ready();
    q.rx.kick();
    let how = match irq {
        Some(i) if i.kind == IRQ_INTX => alloc::format!("INTx on GSI {}", i.number),
        Some(i) => alloc::format!("MSI-X vector {:#x}", i.number),
        None => String::from("polled"),
    };
    let name = alloc::format!("virtio-net {}", dev.name());
    log!("{name}: {:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x}, {how}", mac[0], mac[1], mac[2], mac[3], mac[4], mac[5]);
    let nic = Arc::new(VirtioNet { name, mac, has_status, irq: irq.is_some(), q: SpinLock::new(q), dev });
    if !rs2_ddk::net::register(nic.clone()) {
        log!("{}: the network layer refused it", nic.name);
        nic.dev.reset();
        return false;
    }
    RUNNING.lock().push(nic);
    true
}

/// Unloading: stop the adapters before their memory is freed.
fn exit() {
    // (Taken first: in the `for` line the lock would be held throughout.)
    let all = core::mem::take(&mut *RUNNING.lock());
    for nic in all {
        nic.dev.reset();
        log!("{}: stopped", nic.name);
    }
}

impl Nic for VirtioNet {
    fn name(&self) -> String {
        self.name.clone()
    }

    fn mac(&self) -> [u8; 6] {
        self.mac
    }

    fn link_up(&self) -> bool {
        !self.has_status || self.dev.cfg16(CFG_STATUS) & S_LINK_UP != 0
    }

    fn send(&self, frame: &[u8]) -> bool {
        if frame.is_empty() || frame.len() > MAX_FRAME {
            return false;
        }
        let mut q = self.q.lock();
        q.reclaim_tx();
        let Some(slot) = q.tx_free.pop() else { return false };
        let off = slot * SLOT;
        q.txmem.write(off, &[0u8; DATA]);
        q.txmem.write(off + DATA, frame);
        let bufs = [Buf::out(q.txmem.addr(off), HDR), Buf::out(q.txmem.addr(off + DATA), frame.len())];
        if q.tx.add(&bufs).is_none() {
            q.tx_free.push(slot);
            return false;
        }
        q.tx.kick();
        true
    }

    fn receive(&self, f: &mut dyn FnMut(&[u8])) -> usize {
        let mut frames: Vec<Vec<u8>> = Vec::new();
        {
            let mut q = self.q.lock();
            while frames.len() < 64 {
                let Some(u) = q.rx.pop() else { break };
                let slot = ((u.addr - q.rxmem.addr(0)) as usize) / SLOT;
                let len = (u.len as usize).saturating_sub(HDR).min(MAX_FRAME);
                if len > 0 {
                    frames.push(q.rxmem.bytes(slot * SLOT + DATA, len).to_vec());
                }
                q.post_rx(slot);
            }
            if !frames.is_empty() {
                q.rx.kick();
            }
        }
        for fr in &frames {
            f(fr);
        }
        frames.len()
    }

    fn rx_pending(&self) -> bool {
        self.q.try_lock().is_some_and(|q| q.rx.has_used())
    }

    fn interrupt_driven(&self) -> bool {
        self.irq
    }
}
