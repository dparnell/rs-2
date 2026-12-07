//! DDKTEST.KMD: a module that exercises the DDK's exports when it is
//! loaded and logs what it found, one line per failure and a summary
//! ("ddktest: 16 checks passed"). A second line comes from two kernel
//! threads a moment later. Left out of distribution builds.
//!
//! It also drives QEMU's `edu` test device (1234:11e8, `-device edu`):
//! maps its registers, checks the identification and liveness registers,
//! and has it raise an interrupt, which must arrive (MSI or INTx). And it
//! is offered network adapters, which it declines, so the built-in driver
//! must still get them.

#![no_std]

extern crate alloc;

use alloc::boxed::Box;
use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU32, AtomicU64, AtomicUsize, Ordering};

use rs2_ddk::dma::Dma;
use rs2_ddk::sync::SpinLock;
use rs2_ddk::{irq, log, pci, thread, time, Event, PciDevice, PciMatch};

rs2_ddk::module! {
    name: "DDK self-test",
    init: init,
    pci: [PciMatch::id(0x1234, 0x11e8), PciMatch::class(2, 0)],
    probe: probe,
}

/// QEMU's edu device: its registers and an event for its interrupt.
struct Edu {
    regs: *mut u32,
    event: Event,
    interrupts: AtomicU32,
}

unsafe impl Send for Edu {}
unsafe impl Sync for Edu {}

impl Edu {
    fn read(&self, off: usize) -> u32 {
        unsafe { core::ptr::read_volatile(self.regs.add(off / 4)) }
    }

    fn write(&self, off: usize, v: u32) {
        unsafe { core::ptr::write_volatile(self.regs.add(off / 4), v) }
    }
}

/// The edu device's interrupt (context: the `Edu`).
unsafe extern "C" fn edu_interrupt(ctx: usize) {
    let edu = unsafe { &*(ctx as *const Edu) };
    let status = edu.read(0x24);
    if status == 0 {
        return; // shared INTx line, not ours
    }
    edu.write(0x64, status); // acknowledge
    edu.interrupts.fetch_add(1, Ordering::Relaxed);
    edu.event.signal();
}

static EDU: AtomicUsize = AtomicUsize::new(0);

fn probe(d: &pci::Device) -> bool {
    if d.class == 2 {
        log!("ddktest: declining {} ({:04x}:{:04x}), a network adapter", d.bdf(), d.vendor, d.device);
        return false;
    }
    if EDU.load(Ordering::Relaxed) != 0 {
        return false;
    }
    d.enable();
    let bar = d.bar(0);
    let regs = rs2_ddk::mmio_map(bar, 4096) as *mut u32;
    let Some(event) = Event::new() else { return false };
    let edu: &'static Edu = alloc::boxed::Box::leak(Box::new(Edu { regs, event, interrupts: AtomicU32::new(0) }));
    let id = edu.read(0);
    edu.write(4, 0x1234_5678);
    let alive = edu.read(4) == !0x1234_5678u32;
    log!("ddktest: edu {} at {bar:#x}: id {id:#010x}, liveness {}", d.bdf(), if alive { "ok" } else { "FAILED" });
    if id & 0xff != 0xed || !alive {
        return false;
    }
    let ctx = edu as *const Edu as usize;
    let Some(info) = irq::setup(d, rs2_ddk::IRQ_WANT_MSI | rs2_ddk::IRQ_WANT_INTX, edu_interrupt, ctx) else {
        log!("ddktest: edu: FAILED: no interrupt");
        return true;
    };
    let kind = match info.kind {
        rs2_ddk::IRQ_MSI => "MSI vector",
        rs2_ddk::IRQ_MSIX => "MSI-X vector",
        _ => "INTx GSI",
    };
    let kind = alloc::format!("{kind} {}", info.number);
    EDU.store(ctx, Ordering::Relaxed);
    // Raise the interrupt once the system is running.
    thread::spawn("ddktest edu", move || {
        time::sleep_ms(50);
        edu.write(0x60, 1);
        let got = edu.event.wait(3000);
        log!(
            "ddktest: edu interrupt ({kind}): {}",
            if got { alloc::format!("received ({} so far)", edu.interrupts.load(Ordering::Relaxed)) } else { String::from("FAILED: none within 3 s") }
        );
    });
    true
}

static COUNTER: SpinLock<u32> = SpinLock::new(0);
static STATIC_WORD: AtomicU64 = AtomicU64::new(0x5eed);

struct Checks {
    passed: u32,
    failed: u32,
}

impl Checks {
    fn check(&mut self, what: &str, ok: bool) {
        if ok {
            self.passed += 1;
        } else {
            self.failed += 1;
            log!("ddktest: FAILED: {what}");
        }
    }
}

fn init(args: &str) -> bool {
    let mut c = Checks { passed: 0, failed: 0 };
    let t0 = time::uptime_ms();

    c.check("kernel DDK version matches", rs2_ddk::kernel_version() == (rs2_ddk::DDK_MAJOR, rs2_ddk::DDK_MINOR));
    // Empty from the boot loader; CONFIG.SYS passes the words after the
    // file name (DEVICE=DDKTEST.KMD /X).
    if !args.is_empty() {
        log!("ddktest: arguments \"{args}\"");
    }
    c.check("arguments have no NUL", !args.contains('\0'));
    // DEVICE=DDKTEST.KMD /PANIC: test the kernel's backtrace through a
    // module's frames (docs/MODULES.md, "Debugging").
    if args.split_whitespace().any(|w| w.eq_ignore_ascii_case("/PANIC")) {
        panic_now();
    }

    // The heap, through the allocator that forwards to ddk_alloc.
    let v: Vec<u32> = (0..10_000).collect();
    c.check("Vec of 10000", v.iter().map(|&x| x as u64).sum::<u64>() == 49_995_000);
    let mut m = BTreeMap::new();
    for i in 0..100u32 {
        m.insert(alloc::format!("key{i}"), i);
    }
    c.check("BTreeMap and format!", m.get("key42") == Some(&42) && m.len() == 100);
    let mut s = String::new();
    for _ in 0..1000 {
        s.push_str("abc"); // grows by realloc
    }
    c.check("String growth (realloc)", s.len() == 3000 && s.ends_with("abc"));

    // DMA memory: below 4 GB, writable, and the physical map agrees.
    match Dma::new(3 * 4096 + 1) {
        Some(d) => {
            c.check("DMA below 4 GB", d.addr(0) != 0 && d.addr(d.len() - 1) < 1 << 32);
            c.check("DMA zeroed", d.bytes(0, 4 * 4096).iter().all(|&b| b == 0));
            d.write(4096 + 7, b"rs2");
            c.check("DMA write and read", d.bytes(4096 + 7, 3) == b"rs2");
            c.check("DMA virt_to_phys", rs2_ddk::virt_to_phys(d.ptr(5000)) == d.addr(5000));
        }
        None => c.check("DMA allocation", false),
    }

    // Address translation of the module's own static and of the heap.
    STATIC_WORD.fetch_add(1, Ordering::Relaxed);
    c.check("module static writable", STATIC_WORD.load(Ordering::Relaxed) == 0x5eee);
    c.check("virt_to_phys of a module static", rs2_ddk::virt_to_phys(&STATIC_WORD as *const _ as *const u8) != 0);
    let b = Box::new(0u64);
    c.check("virt_to_phys of the heap", rs2_ddk::virt_to_phys(&*b as *const u64 as *const u8) != 0);

    // PCI configuration space: the host bridge at 00:00.0.
    let host = pci::Device(PciDevice { bus: 0, dev: 0, func: 0, irq: 0, vendor: 0, device: 0, class: 0, subclass: 0, progif: 0, _reserved: 0 });
    let id = host.read(0);
    c.check("PCI 00:00.0 answers", id != 0 && id != 0xffff_ffff);

    // Spin lock.
    {
        let mut g = COUNTER.lock();
        *g += 1;
        c.check("try_lock fails while held", COUNTER.try_lock().is_none());
    }
    c.check("spin lock released", COUNTER.try_lock().is_some_and(|g| *g == 1));

    c.check("uptime advances or holds", time::uptime_ms() >= t0);

    log!("ddktest: {} checks passed, {} failed (PCI 00:00.0 is {:04x}:{:04x})", c.passed, c.failed, id as u16, id >> 16);

    // Threads, sleeping and an event, after init has returned.
    if let Some(ev) = Event::new() {
        let ev = Arc::new(ev);
        let ev2 = ev.clone();
        let started = time::uptime_ms();
        let ok = thread::spawn("ddktest waiter", move || {
            let got = ev2.wait(5000);
            let waited = time::uptime_ms() - started;
            log!("ddktest: threads: {} after {waited} ms", if got && waited >= 100 { "event received" } else { "FAILED: no event" });
        }) && thread::spawn("ddktest signaller", move || {
            time::sleep_ms(100);
            ev.signal();
        });
        if !ok {
            log!("ddktest: FAILED: thread::spawn");
        }
    }
    c.failed == 0
}

#[inline(never)]
fn panic_now() -> ! {
    panic!("ddktest: /PANIC asked for");
}
