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
    exit: exit,
}

/// Unloading: the idle thread is told to end by the kernel (its wait
/// returns); nothing else runs.
fn exit() {
    log!("ddktest: exit");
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
    // A thread that waits for good, until unloading ends it (KMOD UNLOAD:
    // its wait returns and thread::stopping() says why).
    if let Some(ev) = Event::new() {
        thread::spawn("ddktest idle", move || {
            let got = ev.wait(rs2_ddk::WAIT_FOREVER);
            log!("ddktest: idle thread ends (event {got}, stopping {})", thread::stopping());
        });
    }
    // DEVICE=DDKTEST.KMD /DISK: a 1 MB RAM disk (FAT12, HELLO.TXT) through
    // the block class.
    if args.split_whitespace().any(|w| w.eq_ignore_ascii_case("/DISK")) {
        c.check("RAM disk registered", rs2_ddk::block::register(Arc::new(RamDisk::new()), false));
    }

    // DEVICE=DDKTEST.KMD /INPUT: a keyboard and pointer through the input
    // class. 20 s on it presses Caps Lock twice (the kernel sends the LED
    // changes back), types a command into the foreground session and moves
    // the pointer.
    if args.split_whitespace().any(|w| w.eq_ignore_ascii_case("/INPUT")) {
        let h = rs2_ddk::input::register(Leds, rs2_ddk::input::INPUT_KEYBOARD | rs2_ddk::input::INPUT_POINTER);
        c.check("input device registered", h.is_some());
        if let Some(h) = h {
            thread::spawn("ddktest input", move || type_text(h));
        }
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

/// `/INPUT`'s device: logs the lock-key LEDs the kernel sends.
struct Leds;

impl rs2_ddk::input::Device for Leds {
    fn set_leds(&self, leds: u8) {
        log!("ddktest: keyboard LEDs {leds:#x}");
    }
}

/// Set-1 scan code of `c` (lower case, digits, space, Enter) and whether
/// it needs Shift.
fn scancode(c: char) -> Option<(u8, bool)> {
    const ROWS: [(&str, u8); 4] = [("1234567890", 0x02), ("qwertyuiop", 0x10), ("asdfghjkl", 0x1e), ("zxcvbnm", 0x2c)];
    match c {
        ' ' => return Some((0x39, false)),
        '\r' => return Some((0x1c, false)),
        '.' => return Some((0x34, false)),
        _ => {}
    }
    let lower = c.to_ascii_lowercase();
    ROWS.iter().find_map(|&(row, first)| row.find(lower).map(|i| (first + i as u8, c.is_ascii_uppercase())))
}

fn type_text(h: rs2_ddk::input::Handle) {
    time::sleep_ms(20_000);
    if thread::stopping() {
        return;
    }
    let press = |sc: u8| {
        h.key(sc, false);
        time::sleep_ms(20);
        h.key(sc | 0x80, false);
        time::sleep_ms(20);
    };
    // Caps Lock on and off: the LEDs follow.
    press(0x3a);
    time::sleep_ms(300);
    press(0x3a);
    time::sleep_ms(300);
    for c in "echo Typed by DDKTEST.\r".chars() {
        let Some((sc, shift)) = scancode(c) else { continue };
        if shift {
            h.key(0x2a, false);
        }
        press(sc);
        if shift {
            h.key(0xaa, false);
        }
    }
    for _ in 0..10 {
        h.pointer(0, 8, 4);
        time::sleep_ms(10);
    }
    // The wheel (DDK 1.4): two notches down, one up.
    h.wheel(-2, 0);
    time::sleep_ms(10);
    h.wheel(1, 0);
    log!("ddktest: typed a command, moved the pointer and turned the wheel");
}

/// `/DISK`: a FAT12 RAM disk of 2048 sectors holding HELLO.TXT.
struct RamDisk(SpinLock<Vec<u8>>);

const DISK_SECTORS: usize = 2048;
const HELLO: &[u8] = b"Hello from DDKTEST.KMD's RAM disk\r\n";

impl RamDisk {
    fn new() -> RamDisk {
        let mut d = alloc::vec![0u8; DISK_SECTORS * 512];
        let put16 = |d: &mut [u8], o: usize, v: u16| d[o..o + 2].copy_from_slice(&v.to_le_bytes());
        // Boot sector: 512-byte sectors, 1 per cluster, 1 reserved, 2 FATs
        // of 6 sectors, 224 root entries (14 sectors): data from sector 27.
        d[..3].copy_from_slice(&[0xeb, 0x3c, 0x90]);
        d[3..11].copy_from_slice(b"RS2DDK  ");
        put16(&mut d, 11, 512);
        d[13] = 1;
        put16(&mut d, 14, 1);
        d[16] = 2;
        put16(&mut d, 17, 224);
        put16(&mut d, 19, DISK_SECTORS as u16);
        d[21] = 0xf8;
        put16(&mut d, 22, 6);
        put16(&mut d, 24, 32);
        put16(&mut d, 26, 2);
        d[36] = 0x80;
        d[38] = 0x29;
        d[39..43].copy_from_slice(&0x2026_1207u32.to_le_bytes());
        d[43..54].copy_from_slice(b"DDKTEST    ");
        d[54..62].copy_from_slice(b"FAT12   ");
        d[510] = 0x55;
        d[511] = 0xaa;
        // Both FATs: media, end, and cluster 2 (HELLO.TXT) the end.
        for fat in [1, 7] {
            d[fat * 512..fat * 512 + 5].copy_from_slice(&[0xf8, 0xff, 0xff, 0xff, 0x0f]);
        }
        // Root directory: the volume label and HELLO.TXT.
        let root = 13 * 512;
        d[root..root + 11].copy_from_slice(b"DDKTEST    ");
        d[root + 11] = 0x08;
        let e = root + 32;
        d[e..e + 11].copy_from_slice(b"HELLO   TXT");
        d[e + 11] = 0x20;
        put16(&mut d, e + 26, 2);
        d[e + 28..e + 32].copy_from_slice(&(HELLO.len() as u32).to_le_bytes());
        d[27 * 512..27 * 512 + HELLO.len()].copy_from_slice(HELLO);
        RamDisk(SpinLock::new(d))
    }
}

impl rs2_ddk::block::Disk for RamDisk {
    fn sector_size(&self) -> usize {
        512
    }

    fn sector_count(&self) -> u64 {
        DISK_SECTORS as u64
    }

    fn read(&self, lba: u64, buf: &mut [u8]) -> Result<(), u32> {
        let at = lba as usize * 512;
        let d = self.0.lock();
        buf.copy_from_slice(d.get(at..at + buf.len()).ok_or(rs2_ddk::BLOCK_ERROR_NOT_FOUND)?);
        Ok(())
    }

    fn write(&self, lba: u64, buf: &[u8]) -> Result<(), u32> {
        let at = lba as usize * 512;
        let mut d = self.0.lock();
        d.get_mut(at..at + buf.len()).ok_or(rs2_ddk::BLOCK_ERROR_NOT_FOUND)?.copy_from_slice(buf);
        Ok(())
    }
}
