//! virtio-console (virtio-serial) as a loadable module, `VIOCON.KMD`
//! (docs/MODULES.md): its ports as serial-like character devices, served
//! through the DDK's character device class (DDK 1.9 for DosRead and
//! DosWrite). The transport is the DDK's module-side virtio library.
//!
//! With MULTIPORT a device has up to `max_nr_ports` ports, which the host
//! adds, names and opens through control messages on queues 2 (receive)
//! and 3 (transmit); port n uses queues 0 and 1 (n = 0) or 2n+2 and 2n+3.
//! Every device present is used (Proxmox puts the SPICE agent's port and
//! the QEMU guest agent's on two controllers). Ports are found by name:
//!
//! - `\DEV\VIOCON$`: the first console port (port 0 without MULTIPORT);
//! - `\DEV\VDAGENT$`: `com.redhat.spice.0`, the SPICE agent's port
//!   (QEMU's qemu-vdagent, SPICE, UTM, Proxmox, libvirt);
//! - `\DEV\QEMUGA$`: `org.qemu.guest_agent.0`, the QEMU guest agent's.
//!
//! The three names are registered with the first device; opening one
//! whose port is not there fails with ERROR_FILE_NOT_FOUND. Opening a
//! named port tells the host the guest side is open (closed and reopened,
//! so that the host end starts afresh: QEMU's vdagent resets).
//!
//! The module's thread ("viocon") answers control messages and keeps the
//! receive queues full of buffers, draining them into a byte buffer per
//! port that DosRead takes from; while that is full the device keeps the
//! data (nothing is dropped). It runs when the device interrupts (MSI-X,
//! else INTx; every 100 ms besides), or every 10 ms without an interrupt.
//! DosWrite transmits and waits for the device (5 seconds at most).

#![no_std]

extern crate alloc;

use alloc::boxed::Box;
use alloc::collections::VecDeque;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, AtomicPtr, Ordering};

use rs2_ddk::chardev::{self, CharDevice, Ioctl};
use rs2_ddk::dma::Dma;
use rs2_ddk::sync::Mutex;
use rs2_ddk::virtio::{self, Buf, Device, Isr, Virtqueue};
use rs2_ddk::{log, pci, time, Event, PciMatch, IRQ_INTX};

rs2_ddk::module! {
    name: "virtio-console",
    // The modern ID, and the transitional one QEMU gives it on a PCI (not
    // PCIe) bus, driven through its modern capabilities.
    pci: [PciMatch::id(virtio::VENDOR, virtio::device_id(3)), PciMatch::id(virtio::VENDOR, 0x1003)],
    probe: probe,
    exit: exit,
}

const F_MULTIPORT: u64 = 1 << 1;

/// Ports set up per device.
const MAX_PORTS: u32 = 8;
const RX_BUFS: usize = 16;
const RX_BUF: usize = 256;
const TX_CHUNK: usize = 4096;
const RX_MAX: usize = 64 * 1024;
const TIMEOUT_MS: u64 = 5000;
const CTL_BUFS: usize = 8;
const CTL_BUF: usize = 256;
const CTL_TX_SLOTS: usize = 16;

const ERROR_FILE_NOT_FOUND: u32 = 2;
const ERROR_INVALID_FUNCTION: u32 = 1;
const ERROR_WRITE_FAULT: u32 = 29;

// Control events.
const DEVICE_READY: u16 = 0;
const DEVICE_ADD: u16 = 1;
const DEVICE_REMOVE: u16 = 2;
const PORT_READY: u16 = 3;
const CONSOLE_PORT: u16 = 4;
const PORT_OPEN: u16 = 6;
const PORT_NAME: u16 = 7;

/// Which port a device name means.
const CONSOLE: u8 = 0;
const SPICE: u8 = 1;
const QEMU_GA: u8 = 2;

fn kind_name(kind: u8) -> &'static str {
    match kind {
        SPICE => "com.redhat.spice.0",
        QEMU_GA => "org.qemu.guest_agent.0",
        _ => "",
    }
}

/// Events the interrupt handlers signal (made once, kept for good).
struct Shared {
    /// The thread has work.
    work: Event,
    /// A transmit buffer may be done.
    tx: Event,
}

static SHARED: AtomicPtr<Shared> = AtomicPtr::new(core::ptr::null_mut());

fn shared() -> Option<&'static Shared> {
    let p = SHARED.load(Ordering::Acquire);
    (!p.is_null()).then(|| unsafe { &*p })
}

/// What an interrupt handler needs (kept for good: the vector stays).
struct IrqCtx {
    isr: Isr,
    intx: AtomicBool,
}

unsafe impl Sync for IrqCtx {}
unsafe impl Send for IrqCtx {}

unsafe extern "C" fn on_irq(ctx: usize) {
    let c = unsafe { &*(ctx as *const IrqCtx) };
    if c.intx.load(Ordering::Relaxed) && c.isr.read() & 1 == 0 {
        return;
    }
    if let Some(s) = shared() {
        s.work.signal();
        s.tx.signal();
    }
}

struct Port {
    dev: u8,
    id: u32,
    q: Virtqueue,
    mem: Dma,
    data: VecDeque<u8>,
    /// Readers wait on it (None: they poll).
    ready: Option<Arc<Event>>,
    /// The host has added it (always, without MULTIPORT).
    added: bool,
    console: bool,
    name: String,
}

struct Ctl {
    rx: Virtqueue,
    rx_mem: Dma,
    tx: Virtqueue,
    tx_mem: Dma,
    tx_next: usize,
}

struct Rx {
    ports: Vec<Port>,
    /// Control queues per device (None without MULTIPORT).
    ctls: Vec<Option<Ctl>>,
}

struct TxPort {
    dev: u8,
    id: u32,
    q: Virtqueue,
    mem: Dma,
    /// A transmission timed out: its buffer may still be read.
    broken: bool,
}

struct Dev {
    dev: Device,
    /// Has an interrupt (else the thread polls quickly).
    irq: bool,
}

static RX: Mutex<Rx> = Mutex::new(Rx { ports: Vec::new(), ctls: Vec::new() });
static TX: Mutex<Vec<TxPort>> = Mutex::new(Vec::new());
static DEVS: Mutex<Vec<Dev>> = Mutex::new(Vec::new());
/// The module is being unloaded.
static STOP: AtomicBool = AtomicBool::new(false);
static STARTED: AtomicBool = AtomicBool::new(false);
/// A device without an interrupt: the thread polls every 10 ms.
static POLLED: AtomicBool = AtomicBool::new(false);

fn rx_queue(id: u32) -> u16 {
    if id == 0 { 0 } else { (2 * id + 2) as u16 }
}

fn probe(d: &pci::Device) -> bool {
    let Some(mut dev) = Device::new(d) else {
        log!("virtio-console {}: no virtio 1.x registers", d.bdf());
        return false;
    };
    if dev.negotiate(F_MULTIPORT).is_none() {
        return false;
    }
    let multi = dev.features & F_MULTIPORT != 0;
    let nports = if multi { dev.cfg32(4).clamp(1, MAX_PORTS) } else { 1 };
    if shared().is_none() {
        if let (Some(work), Some(tx)) = (Event::new(), Event::new()) {
            SHARED.store(Box::into_raw(Box::new(Shared { work, tx })), Ordering::Release);
        }
    }
    let irq = shared().and_then(|_| {
        let ctx: &'static IrqCtx = Box::leak(Box::new(IrqCtx { isr: dev.isr(), intx: AtomicBool::new(false) }));
        let info = dev.irq(on_irq, ctx as *const IrqCtx as usize)?;
        ctx.intx.store(info.kind == IRQ_INTX, Ordering::Relaxed);
        Some(info)
    });
    let devno = RX.lock().ctls.len() as u8;

    let mut rxs = Vec::new();
    let mut txs = Vec::new();
    for id in 0..nports {
        let qi = rx_queue(id);
        let (Some(mut rq), Some(tq), Some(rmem), Some(tmem)) = (
            dev.queue(qi, RX_BUFS as u16, irq.is_some()),
            dev.queue(qi + 1, 8, irq.is_some()),
            Dma::new(RX_BUFS * RX_BUF),
            Dma::new(TX_CHUNK),
        ) else {
            log!("virtio-console {}: cannot set up port {id}", dev.name());
            if id == 0 {
                dev.fail();
                return false;
            }
            break;
        };
        for i in 0..RX_BUFS.min(rq.size() as usize) {
            let _ = rq.add(&[Buf::into(rmem.addr(i * RX_BUF), RX_BUF)]);
        }
        rxs.push(Port {
            dev: devno,
            id,
            q: rq,
            mem: rmem,
            data: VecDeque::new(),
            ready: Event::new().map(Arc::new),
            added: !multi,
            console: !multi,
            name: String::new(),
        });
        txs.push(TxPort { dev: devno, id, q: tq, mem: tmem, broken: false });
    }
    let ctl = if multi {
        let (Some(mut crq), Some(ctq), Some(crmem), Some(ctmem)) = (
            dev.queue(2, CTL_BUFS as u16, irq.is_some()),
            dev.queue(3, CTL_TX_SLOTS as u16, false),
            Dma::new(CTL_BUFS * CTL_BUF),
            Dma::new(CTL_TX_SLOTS * 8),
        ) else {
            log!("virtio-console {}: cannot set up the control queues", dev.name());
            dev.fail();
            return false;
        };
        for i in 0..CTL_BUFS.min(crq.size() as usize) {
            let _ = crq.add(&[Buf::into(crmem.addr(i * CTL_BUF), CTL_BUF)]);
        }
        Some(Ctl { rx: crq, rx_mem: crmem, tx: ctq, tx_mem: ctmem, tx_next: 0 })
    } else {
        None
    };
    dev.ready();
    for p in &rxs {
        p.q.kick();
    }
    if let Some(c) = &ctl {
        c.rx.kick();
    }
    let how = match irq {
        Some(i) if i.kind == IRQ_INTX => alloc::format!("INTx on GSI {}", i.number),
        Some(i) => alloc::format!("MSI-X vector {:#x}", i.number),
        None => String::from("polled"),
    };
    log!(
        "virtio-console {}: {}, {how}",
        dev.name(),
        if multi { alloc::format!("{} ports (multiport)", rxs.len()) } else { String::from("port 0 is \\DEV\\VIOCON$") }
    );
    {
        let mut rx = RX.lock();
        rx.ports.extend(rxs);
        rx.ctls.push(ctl);
        if multi {
            send_ctl(&mut rx, devno, 0, DEVICE_READY, 1);
        }
    }
    TX.lock().extend(txs);
    if irq.is_none() {
        POLLED.store(true, Ordering::Relaxed);
    }
    DEVS.lock().push(Dev { dev, irq: irq.is_some() });
    start();
    true
}

/// With the first device: the thread and the device names.
fn start() {
    if STARTED.swap(true, Ordering::Relaxed) {
        return;
    }
    if !rs2_ddk::thread::spawn("viocon", run) {
        log!("virtio-console: no thread: control messages and input are not taken");
    }
    for (name, kind) in [("VIOCON$", CONSOLE), ("VDAGENT$", SPICE), ("QEMUGA$", QEMU_GA)] {
        if !chardev::register(name, PortDev(kind)) {
            log!("virtio-console: \\DEV\\{name} not registered");
        }
    }
}

fn run() {
    while !rs2_ddk::thread::stopping() {
        service();
        match shared() {
            Some(s) if !POLLED.load(Ordering::Relaxed) => {
                s.work.wait(100);
            }
            _ => time::sleep_ms(10),
        }
    }
}

/// Answer control messages and take what has arrived; readers of ports
/// that got data are woken.
fn service() {
    let wake: Vec<Arc<Event>> = {
        let mut rx = RX.lock();
        for d in 0..rx.ctls.len() {
            control(&mut rx, d as u8);
        }
        rx.ports.iter_mut().filter_map(|p| if drain(p) { p.ready.clone() } else { None }).collect()
    };
    for e in wake {
        e.signal();
    }
}

/// Queue a control message (not waited for).
fn send_ctl(rx: &mut Rx, dev: u8, id: u32, event: u16, value: u16) {
    let Some(Some(c)) = rx.ctls.get_mut(dev as usize) else { return };
    while c.tx.pop().is_some() {}
    let slot = c.tx_next % CTL_TX_SLOTS;
    c.tx_next += 1;
    let mut m = [0u8; 8];
    m[0..4].copy_from_slice(&id.to_le_bytes());
    m[4..6].copy_from_slice(&event.to_le_bytes());
    m[6..8].copy_from_slice(&value.to_le_bytes());
    c.tx_mem.write(slot * 8, &m);
    if c.tx.add(&[Buf::out(c.tx_mem.addr(slot * 8), 8)]).is_some() {
        c.tx.kick();
    }
}

/// Move received bytes into the port's buffer while it has room.
fn drain(p: &mut Port) -> bool {
    let mut got = false;
    while p.data.len() + RX_BUF <= RX_MAX {
        let Some(u) = p.q.pop() else { break };
        let off = (u.addr - p.mem.addr(0)) as usize;
        let n = (u.len as usize).min(RX_BUF);
        p.data.extend(p.mem.bytes(off, n));
        got |= n > 0;
        let _ = p.q.add(&[Buf::into(u.addr, RX_BUF)]);
        p.q.kick();
    }
    got
}

fn control(rx: &mut Rx, dev: u8) {
    let mut msgs = Vec::new();
    {
        let Some(Some(c)) = rx.ctls.get_mut(dev as usize) else { return };
        while let Some(u) = c.rx.pop() {
            let off = (u.addr - c.rx_mem.addr(0)) as usize;
            let n = (u.len as usize).min(CTL_BUF);
            msgs.push(c.rx_mem.bytes(off, n).to_vec());
            let _ = c.rx.add(&[Buf::into(u.addr, CTL_BUF)]);
            c.rx.kick();
        }
    }
    for m in msgs {
        if m.len() < 8 {
            continue;
        }
        let id = u32::from_le_bytes([m[0], m[1], m[2], m[3]]);
        let event = u16::from_le_bytes([m[4], m[5]]);
        let Some(p) = rx.ports.iter_mut().find(|p| p.dev == dev && p.id == id) else {
            if event == DEVICE_ADD {
                // Beyond the ports set up.
                send_ctl(rx, dev, id, PORT_READY, 0);
            }
            continue;
        };
        let reply = match event {
            DEVICE_ADD => {
                p.added = true;
                Some((PORT_READY, 1))
            }
            DEVICE_REMOVE => {
                p.added = false;
                p.name.clear();
                p.data.clear();
                None
            }
            CONSOLE_PORT => {
                p.console = true;
                // A console is always open on the guest side.
                Some((PORT_OPEN, 1))
            }
            PORT_NAME => {
                let name = &m[8..];
                let end = name.iter().position(|&b| b == 0).unwrap_or(name.len());
                p.name = name[..end].iter().map(|&b| b as char).collect();
                log!("virtio-console: port {dev}.{id} is \"{}\"", p.name);
                None
            }
            // PORT_OPEN (the host side) and the rest: nothing to do.
            _ => None,
        };
        if let Some((e, v)) = reply {
            send_ctl(rx, dev, id, e, v);
        }
    }
}

fn find(rx: &Rx, kind: u8) -> Option<usize> {
    rx.ports.iter().position(|p| {
        p.added
            && match kind {
                CONSOLE => p.console,
                k => p.name == kind_name(k),
            }
    })
}

/// `\DEV\VIOCON$`, `\DEV\VDAGENT$` or `\DEV\QEMUGA$`.
struct PortDev(u8);

impl PortDev {
    /// Take what has arrived: None if the port has gone.
    fn take(&self, buf: &mut [u8]) -> Option<(usize, Option<Arc<Event>>)> {
        let mut rx = RX.lock();
        let i = find(&rx, self.0)?;
        let p = &mut rx.ports[i];
        let n = buf.len().min(p.data.len());
        for (b, d) in buf.iter_mut().zip(p.data.drain(..n)) {
            *b = d;
        }
        drain(p);
        Some((n, p.ready.clone()))
    }
}

impl CharDevice for PortDev {
    /// Only there while its port is; a named port is reopened on the
    /// host's side, and what arrived before is dropped.
    fn open(&self) -> Result<(), u32> {
        if STOP.load(Ordering::Relaxed) {
            return Err(ERROR_FILE_NOT_FOUND);
        }
        service();
        let mut rx = RX.lock();
        let Some(i) = find(&rx, self.0) else { return Err(ERROR_FILE_NOT_FOUND) };
        if self.0 != CONSOLE {
            let (dev, id) = (rx.ports[i].dev, rx.ports[i].id);
            rx.ports[i].data.clear();
            log!("virtio-console: port {dev}.{id} (\"{}\") opened", kind_name(self.0));
            send_ctl(&mut rx, dev, id, PORT_OPEN, 0);
            send_ctl(&mut rx, dev, id, PORT_OPEN, 1);
        }
        Ok(())
    }

    fn ioctl(&self, _io: &mut Ioctl) -> Result<(), u32> {
        Err(ERROR_INVALID_FUNCTION)
    }

    /// Unloading: readers and writers return.
    fn cancel(&self) {
        STOP.store(true, Ordering::Relaxed);
        for e in RX.lock().ports.iter().filter_map(|p| p.ready.as_ref()) {
            e.signal();
        }
        if let Some(s) = shared() {
            s.tx.signal();
        }
    }

    const READ: bool = true;

    /// What has arrived, waiting for at least one byte (0: the port has
    /// gone or the module is going).
    fn read(&self, buf: &mut [u8]) -> Result<usize, u32> {
        if buf.is_empty() {
            return Ok(0);
        }
        loop {
            if STOP.load(Ordering::Relaxed) {
                return Ok(0);
            }
            let Some((n, ready)) = self.take(buf) else { return Ok(0) };
            if n > 0 {
                return Ok(n);
            }
            match ready {
                Some(e) => {
                    e.wait(50);
                }
                None => time::sleep_ms(10),
            }
        }
    }

    const WRITE: bool = true;

    /// Transmit `data`, waiting for the device.
    fn write(&self, data: &[u8]) -> Result<usize, (u32, usize)> {
        let (dev, id) = {
            let rx = RX.lock();
            let Some(i) = find(&rx, self.0) else { return Ok(0) };
            (rx.ports[i].dev, rx.ports[i].id)
        };
        let irq = DEVS.lock().get(dev as usize).is_some_and(|d| d.irq);
        let mut g = TX.lock();
        let Some(tx) = g.iter_mut().find(|t| t.dev == dev && t.id == id && !t.broken) else {
            return Err((ERROR_WRITE_FAULT, 0));
        };
        let mut done = 0;
        for chunk in data.chunks(TX_CHUNK) {
            if STOP.load(Ordering::Relaxed) {
                break;
            }
            tx.mem.write(0, chunk);
            while tx.q.pop().is_some() {}
            let Some(head) = tx.q.add(&[Buf::out(tx.mem.addr(0), chunk.len())]) else { break };
            tx.q.kick();
            let end = time::uptime_ms() + TIMEOUT_MS;
            loop {
                if tx.q.pop().is_some_and(|u| u.head == head) {
                    break;
                }
                if time::uptime_ms() >= end {
                    log!("virtio-console: port {dev}.{id}: no answer in {} s: transmitting off", TIMEOUT_MS / 1000);
                    tx.broken = true;
                    return Err((ERROR_WRITE_FAULT, done));
                }
                match shared() {
                    Some(s) if irq => {
                        s.tx.wait(10);
                    }
                    _ => time::sleep_ms(1),
                }
            }
            done += chunk.len();
        }
        Ok(done)
    }
}

/// Unloading: stop the devices before their memory is freed.
fn exit() {
    STOP.store(true, Ordering::Relaxed);
    for d in DEVS.lock().drain(..) {
        d.dev.reset();
        log!("virtio-console {}: stopped", d.dev.name());
    }
    let mut rx = RX.lock();
    rx.ports.clear();
    rx.ctls.clear();
    drop(rx);
    TX.lock().clear();
}
