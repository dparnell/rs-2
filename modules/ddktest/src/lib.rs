//! DDKTEST.KMD: a module that exercises the DDK's exports when it is
//! loaded and logs what it found, one line per failure and a summary
//! ("ddktest: 14 checks passed"). A second line comes from two kernel
//! threads a moment later. Left out of distribution builds.

#![no_std]

extern crate alloc;

use alloc::boxed::Box;
use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU64, Ordering};

use rs2_ddk::dma::Dma;
use rs2_ddk::sync::SpinLock;
use rs2_ddk::{log, pci, thread, time, Event, PciDevice};

rs2_ddk::module! {
    name: "DDK self-test",
    init: init,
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
    c.check("arguments are empty at boot", args.is_empty());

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
