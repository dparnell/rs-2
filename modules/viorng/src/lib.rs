//! virtio-rng as a loadable module, `VIORNG.KMD` (docs/MODULES.md): the
//! host's entropy source, PCI 1af4:1044, offered to the kernel through
//! the DDK's entropy class (DDK 1.10), which `\DEV\RANDOM$` and the
//! kernel's own users of random bytes read before RDRAND.
//!
//! One request queue: the driver offers a buffer, the device fills it
//! with random bytes (the used length says how many). The caller waits
//! for it on an event the device's interrupt (MSI-X, else INTx) signals,
//! or polls every millisecond without one. A request the device has not
//! answered in 5 seconds leaves the source off: its buffer may still be
//! written. The transport is the DDK's module-side virtio library.

#![no_std]

extern crate alloc;

use alloc::boxed::Box;
use core::sync::atomic::{AtomicBool, Ordering};

use rs2_ddk::dma::Dma;
use rs2_ddk::entropy::{self, Source};
use rs2_ddk::sync::Mutex;
use rs2_ddk::virtio::{self, Buf, Device, Isr, Virtqueue};
use rs2_ddk::{log, pci, time, Event, PciMatch, IRQ_INTX};

rs2_ddk::module! {
    name: "virtio-rng",
    // The modern ID, and the transitional one QEMU gives it on a PCI (not
    // PCIe) bus, driven through its modern capabilities.
    pci: [PciMatch::id(virtio::VENDOR, virtio::device_id(4)), PciMatch::id(virtio::VENDOR, 0x1005)],
    probe: probe,
    exit: exit,
}

const CHUNK: usize = 4096;
const TIMEOUT_MS: u64 = 5000;

/// What the interrupt handler needs (kept for good: the vector stays).
struct IrqCtx {
    isr: Isr,
    intx: AtomicBool,
    event: Event,
}

unsafe impl Sync for IrqCtx {}
unsafe impl Send for IrqCtx {}

struct Rng {
    q: Virtqueue,
    mem: Dma,
    irq: Option<&'static IrqCtx>,
    /// A request timed out: its buffer may still be written.
    broken: bool,
    dev: Device,
}

static RNG: Mutex<Option<Rng>> = Mutex::new(None);
/// The first request has been answered (logged once).
static FIRST: AtomicBool = AtomicBool::new(false);

unsafe extern "C" fn on_irq(ctx: usize) {
    let c = unsafe { &*(ctx as *const IrqCtx) };
    if c.intx.load(Ordering::Relaxed) && c.isr.read() & 1 == 0 {
        return;
    }
    c.event.signal();
}

fn probe(d: &pci::Device) -> bool {
    if RNG.lock().is_some() {
        log!("virtio-rng {}: one entropy source is used, not this one", d.bdf());
        return false;
    }
    let Some(mut dev) = Device::new(d) else {
        log!("virtio-rng {}: no virtio 1.x registers", d.bdf());
        return false;
    };
    if dev.negotiate(0).is_none() {
        return false;
    }
    let irq = Event::new().and_then(|event| {
        let ctx: &'static IrqCtx = Box::leak(Box::new(IrqCtx { isr: dev.isr(), intx: AtomicBool::new(false), event }));
        let info = dev.irq(on_irq, ctx as *const IrqCtx as usize)?;
        ctx.intx.store(info.kind == IRQ_INTX, Ordering::Relaxed);
        Some((ctx, info))
    });
    let (Some(q), Some(mem)) = (dev.queue(0, 8, irq.is_some()), Dma::new(CHUNK)) else {
        log!("virtio-rng {}: cannot set up the request queue", dev.name());
        dev.fail();
        return false;
    };
    dev.ready();
    let how = match irq {
        Some((_, i)) if i.kind == IRQ_INTX => alloc::format!("INTx on GSI {}", i.number),
        Some((_, i)) => alloc::format!("MSI-X vector {:#x}", i.number),
        None => alloc::string::String::from("polled"),
    };
    *RNG.lock() = Some(Rng { q, mem, irq: irq.map(|x| x.0), broken: false, dev });
    if !entropy::register(Entropy) {
        log!("virtio-rng {}: the entropy class refused it", d.bdf());
        if let Some(r) = RNG.lock().take() {
            r.dev.reset();
        }
        return false;
    }
    log!("virtio-rng {}: entropy source, {how}", d.bdf());
    true
}

struct Entropy;

impl Source for Entropy {
    fn fill(&self, buf: &mut [u8]) -> usize {
        let mut g = RNG.lock();
        let Some(r) = g.as_mut().filter(|r| !r.broken) else { return 0 };
        let n = buf.len().min(CHUNK);
        let Some(head) = r.q.add(&[Buf::into(r.mem.addr(0), n)]) else { return 0 };
        r.q.kick();
        let end = time::uptime_ms() + TIMEOUT_MS;
        loop {
            if let Some(u) = r.q.pop() {
                if u.head != head {
                    continue;
                }
                let got = (u.len as usize).min(n);
                buf[..got].copy_from_slice(r.mem.bytes(0, got));
                if !FIRST.swap(true, Ordering::Relaxed) {
                    log!("virtio-rng {}: first request, {got} bytes", r.dev.name());
                }
                return got;
            }
            if time::uptime_ms() >= end {
                log!("virtio-rng {}: no answer in {} s: entropy source off", r.dev.name(), TIMEOUT_MS / 1000);
                r.broken = true;
                return 0;
            }
            match r.irq {
                Some(c) => {
                    c.event.wait(10);
                }
                None => time::sleep_ms(1),
            }
        }
    }
}

/// Unloading: stop the device before its memory is freed.
fn exit() {
    if let Some(r) = RNG.lock().take() {
        r.dev.reset();
        log!("virtio-rng {}: stopped", r.dev.name());
    }
}
