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
//!
//! `/WLAN` (or `ddktest=wlan` on the kernel command line, for the boot
//! module) adds a simulated WiFi chip through the WLAN class: it reads
//! `C:\CONFIG.SYS` as its "firmware" (ddk_file_read) and finds three
//! networks: RS2-OPEN (open), RS2-WPA2 (its access point does the whole
//! handshake; the passphrase is `rs2 test key`, and the keys the chip is
//! given must be the ones agreed on) and RS2-REFUSE, which does not let it
//! in. Behind them is a host 10.77.0.1 that answers ARP and PING. `/WLANDROP`
//! too: the access point ends the association 15 s after each time it
//! answers the first PING. WIFI STATUS shows what it sent.
//!
//! `/CHAR` (or `ddktest=char`) serves `\DEV\DDKTEST$` through the
//! character device class (DDK 1.8), IOCtl category 0x80: function 1
//! gives the parameters back reversed and the data in upper case; function
//! 2 waits until the module is unloaded (ERROR_INTERRUPT). It is a loop
//! back for DosWrite and DosRead (DDK 1.9): a write takes up to 4096
//! bytes, a read gives back what was written. APITEST DDKCHAR [WAIT]
//! drives it.

//!
//! Ways to fail: `/PANIC` in init, `/HANG` (init never returns), and half a
//! second after loading `/CRASH` (a write to address 0) and `/WILD` (a write
//! into the kernel). In the kernel they end the system. In a process of its
//! own (`KMOD LOAD /P`, docs/DRIVER-PROCESSES.md) they end the process.
//! `/PORT` reads the keyboard controller's status port: nothing in the
//! kernel, the end of a process, which has not been given that port.
//! With the edu device: `/DMA` has it copy memory there and back;
//! `/BADDMA` has it write to a page the module has freed. **Only for a
//! process behind an IOMMU** (`xtask run --iommu`), where nothing is written
//! and the driver is ended: anywhere else it overwrites that page.
//! `/BADIRQ` has it write a message that looks like its interrupt to the
//! local APIC's address (QEMU: `-device edu,dma_mask=0xffffffff`): with
//! interrupt remapping it does not arrive. `/IRQS` has it interrupt twice a
//! second for 30 seconds, for changing its messages from outside.

#![no_std]

extern crate alloc;

use alloc::boxed::Box;
use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};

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

static DMA: AtomicBool = AtomicBool::new(false);
static BAD_DMA: AtomicBool = AtomicBool::new(false);
static BAD_IRQ: AtomicBool = AtomicBool::new(false);
static IRQS: AtomicBool = AtomicBool::new(false);

/// QEMU's edu device: its registers and an event for its interrupt.
struct Edu {
    regs: *mut u32,
    event: Event,
    interrupts: AtomicU32,
    /// Calls of the handler, with something to do or not.
    calls: AtomicU32,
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
    edu.calls.fetch_add(1, Ordering::Relaxed);
    let status = edu.read(0x24);
    if status == 0 {
        return; // shared INTx line, not ours
    }
    edu.write(0x64, status); // acknowledge
    edu.interrupts.fetch_add(1, Ordering::Relaxed);
    edu.event.signal();
}

static EDU: AtomicUsize = AtomicUsize::new(0);

impl Edu {
    /// Copy between its buffer and memory at `at`.
    fn copy(&self, at: u64, bytes: u32, to_memory: bool) -> bool {
        const BUFFER: u32 = 0x40000;
        let (from, to) = if to_memory { (BUFFER, at as u32) } else { (at as u32, BUFFER) };
        self.write(0x80, from);
        self.write(0x88, to);
        self.write(0x90, bytes);
        self.write(0x98, 1 | (to_memory as u32) << 1);
        for _ in 0..200 {
            time::sleep_ms(10);
            if self.read(0x98) & 1 == 0 {
                return true;
            }
        }
        false
    }

    fn forge(&self, vector: u32) {
        let Some(a) = Dma::below(4096, 0x0fff_ffff) else { return };
        (0..4).for_each(|i| unsafe { a.ptr(i).write_volatile((vector >> (i * 8)) as u8) });
        let before = self.calls.load(Ordering::Relaxed);
        let done = self.copy(a.addr(0), 4, false) && self.copy(0xfee0_0000, 4, true);
        time::sleep_ms(200);
        let n = self.calls.load(Ordering::Relaxed) - before;
        log!("ddktest: /BADIRQ: a forged interrupt {vector:#x}: {}", if !done { "not sent" } else if n == 0 { "did not arrive" } else { "ARRIVED" });
    }

    fn dma(&self, bad: bool) {
        // (It has 28 address bits.)
        let page = || Dma::below(4096, 0x0fff_ffff);
        let (Some(a), Some(b)) = (page(), page()) else {
            log!("ddktest: edu DMA: FAILED: no memory");
            return;
        };
        for i in 0..4096 {
            unsafe {
                a.ptr(i).write_volatile((i * 7 + i / 256) as u8);
                b.ptr(i).write_volatile(0);
            }
        }
        let done = self.copy(a.addr(0), 4096, false) && self.copy(b.addr(0), 4096, true);
        let same = a.bytes(0, 4096) == b.bytes(0, 4096);
        log!("ddktest: edu DMA there and back: {}", if done && same { "ok" } else { "FAILED" });
        if bad {
            // Something the page does not hold already.
            (0..4096).for_each(|i| unsafe { a.ptr(i).write_volatile(0xbd) });
            self.copy(a.addr(0), 4096, false);
            let at = b.addr(0);
            drop(b);
            log!("ddktest: /BADDMA: the device writes to {at:#x}, which is not ours any more");
            let done = self.copy(at, 4096, true);
            time::sleep_ms(1000);
            log!("ddktest: FAILED: /BADDMA: still here (done {done})");
        }
    }
}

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
    let edu: &'static Edu = alloc::boxed::Box::leak(Box::new(Edu { regs, event, interrupts: AtomicU32::new(0), calls: AtomicU32::new(0) }));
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
        if BAD_IRQ.load(Ordering::Relaxed) {
            edu.forge(info.number);
        }
        if IRQS.load(Ordering::Relaxed) {
            for _ in 0..60 {
                time::sleep_ms(500);
                edu.write(0x60, 1);
            }
            log!("ddktest: /IRQS: {} of 61 interrupts", edu.interrupts.load(Ordering::Relaxed));
        }
        let bad = BAD_DMA.load(Ordering::Relaxed);
        if bad || DMA.load(Ordering::Relaxed) {
            edu.dma(bad);
        }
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
    DMA.store(has(args, "/DMA"), Ordering::Relaxed);
    BAD_DMA.store(has(args, "/BADDMA"), Ordering::Relaxed);
    BAD_IRQ.store(has(args, "/BADIRQ"), Ordering::Relaxed);
    IRQS.store(has(args, "/IRQS"), Ordering::Relaxed);
    if has(args, "/PORT") {
        thread::spawn("ddktest port", || {
            time::sleep_ms(500);
            log!("ddktest: /PORT: reading port 0x64");
            let v = unsafe { rs2_ddk::port::inb(0x64) };
            log!("ddktest: /PORT: got {v:#04x}");
        });
    }
    // Waiting under a spin lock: interrupts are off, and on the CPU that
    // runs the clock no time passes for the kernel.
    if has(args, "/HELDWAIT") {
        static HELD: rs2_ddk::sync::SpinLock<()> = rs2_ddk::sync::SpinLock::new(());
        let (a, rate) = (rs2_ddk::kernel::rdtsc(), rs2_ddk::kernel::tsc_per_ms().max(1));
        {
            let _g = HELD.lock();
            time::delay_ms(20);
        }
        let ms = rs2_ddk::kernel::rdtsc().wrapping_sub(a) / rate;
        c.check("delay_ms under a spin lock ends in time", (18..200).contains(&ms));
        log!("ddktest: /HELDWAIT: {ms} ms");
    }
    if has(args, "/HANG") {
        log!("ddktest: /HANG: init does not return");
        loop {
            core::hint::spin_loop();
        }
    }
    for (switch, at) in [("/CRASH", 0usize), ("/WILD", 0xffff_e000_0000_0000)] {
        if has(args, switch) {
            thread::spawn("ddktest crash", move || {
                time::sleep_ms(500);
                log!("ddktest: {switch}: writing to {at:#x}");
                write_to(at);
                log!("ddktest: FAILED: {switch}: the write went through");
            });
        }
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

    // DEVICE=DDKTEST.KMD /WLAN: a simulated WiFi chip.
    if args.split_whitespace().any(|w| w.eq_ignore_ascii_case("/WLAN")) || rs2_ddk::kernel::cmdline_has("ddktest=wlan") {
        WLAN_DROP.store(has(args, "/WLANDROP"), Ordering::Relaxed);
        c.check("WiFi chip registered", rs2_ddk::wlan::register(Arc::new(SimWifi::new())));
    }

    // DEVICE=DDKTEST.KMD /CHAR: \DEV\DDKTEST$.
    if args.split_whitespace().any(|w| w.eq_ignore_ascii_case("/CHAR")) || rs2_ddk::kernel::cmdline_has("ddktest=char") {
        c.check("kernel's device name refused", !rs2_ddk::chardev::register("COM1", TestChar));
        c.check("character device registered", rs2_ddk::chardev::register("ddktest$", TestChar));
        c.check("a name only once", !rs2_ddk::chardev::register("DDKTEST$", TestChar));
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
    // (A driver process is told of its DMA memory only.)
    let known = !in_process();
    c.check("virt_to_phys of a module static", (rs2_ddk::virt_to_phys(&STATIC_WORD as *const _ as *const u8) != 0) == known);
    let b = Box::new(0u64);
    c.check("virt_to_phys of the heap", (rs2_ddk::virt_to_phys(&*b as *const u64 as *const u8) != 0) == known);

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

    let place = if in_process() { "in ring 3" } else { "in ring 0" };
    log!("ddktest: {} checks passed, {} failed, {place} (PCI 00:00.0 is {:04x}:{:04x})", c.passed, c.failed, id as u16, id >> 16);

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
    // Threads that fight for a lock: with fewer processors than threads
    // some are switched away while they hold it (in ring 3).
    const FIGHTERS: u32 = 4;
    const ROUNDS: u32 = 20_000;
    static FIGHT: SpinLock<(u32, u32)> = SpinLock::new((0, 0));
    *FIGHT.lock() = (0, 0);
    let started = time::uptime_ms();
    for _ in 0..FIGHTERS {
        thread::spawn("ddktest lock", move || {
            for _ in 0..ROUNDS {
                FIGHT.lock().0 += 1;
            }
            let mut g = FIGHT.lock();
            g.1 += 1;
            let (sum, done) = *g;
            drop(g);
            if done == FIGHTERS {
                let ok = if sum == FIGHTERS * ROUNDS { "ok" } else { "FAILED" };
                log!("ddktest: lock: {FIGHTERS} threads, {sum} additions in {} ms, {ok}; {} pages free", time::uptime_ms() - started, rs2_ddk::kernel::free_pages());
            }
        });
    }
    c.failed == 0
}

fn has(args: &str, switch: &str) -> bool {
    args.split_whitespace().any(|w| w.eq_ignore_ascii_case(switch))
}

/// Whether this runs in ring 3.
fn in_process() -> bool {
    let cs: u16;
    unsafe { core::arch::asm!("mov {0:x}, cs", out(reg) cs, options(nomem, nostack, preserves_flags)) };
    cs & 3 == 3
}

#[inline(never)]
fn write_to(at: usize) {
    unsafe { core::arch::asm!("mov byte ptr [{}], 1", in(reg) at, options(nostack, preserves_flags)) };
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

/// A simulated WiFi chip (`/WLAN`) for the WLAN class, and what is on the
/// air around it.
struct SimWifi {
    up: core::sync::atomic::AtomicBool,
    /// The network it is in.
    joined: SpinLock<Option<Joined>>,
    sent: AtomicU64,
    /// For the next polls.
    events: SpinLock<Vec<SimEvent>>,
    /// The access point ends the association then (ms since boot; 0: not).
    drop_at: AtomicU64,
}

enum SimEvent {
    Frame(Vec<u8>),
    Other(u32),
}

struct Joined {
    bssid: [u8; 6],
    /// WPA2: the access point's side, and which keys the chip has been given
    /// (pairwise, group). Without both, data goes nowhere.
    ap: Option<wlan::ap::Authenticator>,
    keys: (bool, bool),
}

const SIM_MAC: [u8; 6] = [0x02, 0xdd, 0x4b, 0, 0, 1];
const SIM_EVENT: u32 = 0x5eed;
/// The host behind the access points.
const HOST_MAC: [u8; 6] = [0x02, 0xdd, 0x4b, 0, 0, 2];
const HOST_IP: [u8; 4] = [10, 77, 0, 1];
const PASSPHRASE: &[u8] = b"rs2 test key";
const RSN_IE: [u8; 22] = [48, 20, 1, 0, 0x00, 0x0f, 0xac, 4, 1, 0, 0x00, 0x0f, 0xac, 4, 1, 0, 0x00, 0x0f, 0xac, 2, 0, 0];

const SILENT: [u8; 6] = [0x02, 0, 0, 0, 1, 1];

/// BSSID, SSID, channel, signal, WPA2. RS2-STEER's access point at 2.4 GHz
/// never answers (the kernel is to try the other one at once); RS2-BOTH is
/// to be joined at 5 GHz although that signal is weaker.
const SIM_NETS: [([u8; 6], &[u8], u8, i8, bool); 7] = [
    (SILENT, b"RS2-STEER", 1, -30, false),
    ([0x02, 0, 0, 0, 1, 44], b"RS2-STEER", 44, -60, false),
    ([0x02, 0, 0, 0, 2, 1], b"RS2-BOTH", 1, -45, false),
    ([0x02, 0, 0, 0, 2, 40], b"RS2-BOTH", 40, -60, false),
    ([0x02, 0, 0, 0, 0, 6], b"RS2-OPEN", 6, -48, false),
    ([0x02, 0, 0, 0, 0, 36], b"RS2-WPA2", 36, -61, true),
    ([0x02, 0, 0, 0, 0, 11], b"RS2-REFUSE", 11, -70, true),
];

static WLAN_DROP: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);

/// The elements of a simulated network: SSID, rates, DS parameter set,
/// and an RSN element (CCMP, PSK) if `wpa2`.
fn sim_ies(ssid: &[u8], channel: u8, wpa2: bool) -> Vec<u8> {
    let mut v = alloc::vec![0, ssid.len() as u8];
    v.extend(ssid);
    v.extend([1, 4, 0x82, 0x84, 0x8b, 0x96, 3, 1, channel]);
    if wpa2 {
        v.extend(RSN_IE);
    }
    v
}

fn ethernet(to: [u8; 6], from: [u8; 6], kind: u16, data: &[u8]) -> Vec<u8> {
    let mut f = Vec::with_capacity(14 + data.len());
    f.extend(to);
    f.extend(from);
    f.extend(kind.to_be_bytes());
    f.extend(data);
    f
}

/// What the host answers to a frame: an ARP request for it, or a PING.
fn host_answers(f: &[u8]) -> Option<Vec<u8>> {
    let (kind, d) = (u16::from_be_bytes([f[12], f[13]]), &f[14..]);
    match kind {
        0x0806 if d.len() >= 28 && d[6..8] == [0, 1] && d[24..28] == HOST_IP => {
            let mut a = d[..28].to_vec();
            a[7] = 2;
            a[8..14].copy_from_slice(&HOST_MAC);
            a[14..18].copy_from_slice(&HOST_IP);
            a[18..28].copy_from_slice(&d[8..18]);
            Some(ethernet(SIM_MAC, HOST_MAC, kind, &a))
        }
        0x0800 if d.len() >= 28 && d[0] == 0x45 && d[9] == 1 && d[16..20] == HOST_IP && d[20] == 8 => {
            let mut a = d.to_vec();
            // Source and destination change places, which the checksum does
            // not notice; an echo (8) becomes its reply (0), which the
            // ICMP's does.
            a[12..16].copy_from_slice(&HOST_IP);
            a[16..20].copy_from_slice(&d[12..16]);
            a[20] = 0;
            let sum = u16::from_be_bytes([a[22], a[23]]) as u32 + 0x0800;
            a[22..24].copy_from_slice(&((sum + (sum >> 16)) as u16).to_be_bytes());
            Some(ethernet(SIM_MAC, HOST_MAC, kind, &a))
        }
        _ => None,
    }
}

impl SimWifi {
    fn new() -> SimWifi {
        SimWifi {
            up: core::sync::atomic::AtomicBool::new(false),
            joined: SpinLock::new(None),
            sent: AtomicU64::new(0),
            events: SpinLock::new(Vec::new()),
            drop_at: AtomicU64::new(0),
        }
    }

    fn event(&self, e: SimEvent) {
        self.events.lock().push(e);
        rs2_ddk::wlan::kick();
    }

    /// An EAPOL packet for the access point.
    fn eapol(&self, j: &mut Joined, p: &[u8]) -> Option<Vec<u8>> {
        let ap = j.ap.as_mut()?;
        if ap.ptk.is_none() {
            if !ap.rx_msg2(p, &RSN_IE) {
                log!("ddktest: WPA2 message 2 does not fit the passphrase");
                return None;
            }
            return Some(ap.msg3());
        }
        log!("ddktest: WPA2 message 4 is {}, {}", if ap.rx_msg4(p) { "right" } else { "FAILED: not right" }, if j.keys == (false, false) { "sent before the keys were set" } else { "FAILED: sent after a key was set" });
        None
    }
}

impl rs2_ddk::wlan::Wlan for SimWifi {
    fn name(&self) -> String {
        String::from("DDKTEST simulated WiFi")
    }

    fn caps(&self) -> u32 {
        rs2_ddk::wlan::WLAN_CAP_2GHZ | rs2_ddk::wlan::WLAN_CAP_5GHZ | rs2_ddk::wlan::WLAN_CAP_FULL_MAC
    }

    fn mac(&self) -> [u8; 6] {
        SIM_MAC
    }

    fn start(&self) -> Result<String, rs2_ddk::wlan::Error> {
        let fw = rs2_ddk::fs::read("C:\\CONFIG.SYS").ok_or(rs2_ddk::wlan::Error::NoFirmware("C:\\CONFIG.SYS".into()))?;
        rs2_ddk::wlog!("ddktest: WiFi \"firmware\" C:\\CONFIG.SYS read, {} bytes", fw.len());
        time::sleep_ms(50);
        self.up.store(true, Ordering::Release);
        Ok(alloc::format!("simulated, firmware {} bytes", fw.len()))
    }

    fn scan(&self, _ssid: &[u8], found: &mut dyn FnMut(&rs2_ddk::wlan::Bss)) -> Result<(), rs2_ddk::wlan::Error> {
        if !self.up.load(Ordering::Acquire) {
            return Err(rs2_ddk::wlan::Error::NotReady);
        }
        time::sleep_ms(100);
        for (bssid, ssid, ch, rssi, wpa2) in SIM_NETS {
            let ies = sim_ies(ssid, ch, wpa2);
            let cap = 1 | if wpa2 { 1 << 4 } else { 0 };
            found(&rs2_ddk::wlan::Bss { bssid, channel: ch, rssi, capability: cap, beacon_interval: 100, ies: &ies });
        }
        Ok(())
    }

    fn diagnostics(&self) -> Vec<(String, String)> {
        alloc::vec![("tx_frames".into(), alloc::format!("{}", self.sent.load(Ordering::Relaxed)))]
    }

    fn connect(&self, bss: &rs2_ddk::wlan::Bss, rsn_ie: Option<&[u8]>) -> Result<u16, rs2_ddk::wlan::Error> {
        // The network came back as it was found.
        let net = SIM_NETS.iter().find(|n| n.0 == bss.bssid && n.2 == bss.channel && n.3 == bss.rssi && bss.ies == &sim_ies(n.1, n.2, n.4)[..]);
        let Some(&(bssid, ssid, _, _, wpa2)) = net.filter(|n| bss.capability == 1 | (n.4 as u16) << 4 && bss.beacon_interval == 100) else {
            return Err(rs2_ddk::wlan::Error::Failed("the network came back changed".into()));
        };
        if bssid == SILENT {
            time::sleep_ms(300);
            return Err(rs2_ddk::wlan::Error::Timeout("authentication".into()));
        }
        if ssid == b"RS2-REFUSE" {
            return Err(rs2_ddk::wlan::Error::Refused("ASSOCIATE".into(), 0x11));
        }
        if rsn_ie != wpa2.then_some(&RSN_IE[..]) {
            return Err(rs2_ddk::wlan::Error::Failed("not the RSN element expected".into()));
        }
        time::sleep_ms(20);
        self.event(SimEvent::Other(SIM_EVENT));
        let mut ap = wpa2.then(|| wlan::ap::Authenticator::new(wlan::crypto::psk(PASSPHRASE, ssid), bssid, SIM_MAC, RSN_IE.to_vec()));
        let first = ap.as_mut().map(|a| ethernet(SIM_MAC, bssid, 0x888e, &a.msg1()));
        *self.joined.lock() = Some(Joined { bssid, ap, keys: (false, false) });
        if let Some(f) = first {
            self.event(SimEvent::Frame(f));
        }
        Ok(7)
    }

    fn disconnect(&self) {
        *self.joined.lock() = None;
    }

    fn set_power_save(&self, _on: bool) -> Result<(), rs2_ddk::wlan::Error> {
        Ok(())
    }

    fn set_key(&self, k: &rs2_ddk::wlan::Key) -> Result<(), rs2_ddk::wlan::Error> {
        let mut g = self.joined.lock();
        let Some(j) = g.as_mut() else { return Err(rs2_ddk::wlan::Error::NotReady) };
        let Some((ap, ptk)) = j.ap.as_ref().and_then(|a| Some((a, a.ptk?))) else { return Err(rs2_ddk::wlan::Error::Unsupported) };
        let good = match k.pairwise {
            true => k.key == ptk.tk && k.peer == j.bssid && k.index == 0,
            false => k.key == ap.gtk && k.peer == [0xff; 6] && k.index == ap.gtk_index && k.rsc == wlan::ap::RSC && k.first,
        };
        log!("ddktest: WPA2 {} key {}", if k.pairwise { "pairwise" } else { "group" }, if good { "is right" } else { "FAILED: not the access point's" });
        match (good, k.pairwise) {
            (true, true) => j.keys.0 = true,
            (true, false) => j.keys.1 = true,
            _ => return Err(rs2_ddk::wlan::Error::Failed("a wrong key".into())),
        }
        Ok(())
    }

    fn send(&self, frame: &[u8]) -> bool {
        let mut g = self.joined.lock();
        let (Some(j), true) = (g.as_mut(), frame.len() >= 14) else { return false };
        self.sent.fetch_add(1, Ordering::Relaxed);
        let answer = if frame[12..14] == [0x88, 0x8e] {
            let bssid = j.bssid;
            self.eapol(j, &frame[14..]).map(|p| ethernet(SIM_MAC, bssid, 0x888e, &p))
        } else if j.ap.is_none() || j.keys == (true, true) {
            let a = host_answers(frame);
            if a.as_ref().is_some_and(|a| a[12..14] == [8, 0]) && WLAN_DROP.load(Ordering::Relaxed) {
                let _ = self.drop_at.compare_exchange(0, time::uptime_ms() + 15_000, Ordering::Relaxed, Ordering::Relaxed);
            }
            a
        } else {
            None
        };
        drop(g);
        if let Some(a) = answer {
            self.event(SimEvent::Frame(a));
        }
        true
    }

    fn poll(&self, f: &mut dyn FnMut(rs2_ddk::wlan::Event)) {
        let events = core::mem::take(&mut *self.events.lock());
        for e in &events {
            f(match e {
                SimEvent::Frame(d) => rs2_ddk::wlan::Event::Frame(d),
                SimEvent::Other(e) => rs2_ddk::wlan::Event::Other(*e),
            });
        }
        let at = self.drop_at.load(Ordering::Relaxed);
        if at != 0 && time::uptime_ms() >= at {
            self.drop_at.store(0, Ordering::Relaxed);
            *self.joined.lock() = None;
            f(rs2_ddk::wlan::Event::Disconnected { why: "the access point left", reason: 3 });
        }
    }
}

/// `/CHAR`'s `\DEV\DDKTEST$`.
struct TestChar;

static CHAR_STOP: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);
/// What was written and not read yet.
static CHAR_LOOP: SpinLock<Vec<u8>> = SpinLock::new(Vec::new());

impl rs2_ddk::chardev::CharDevice for TestChar {
    fn ioctl(&self, io: &mut rs2_ddk::chardev::Ioctl) -> Result<(), u32> {
        match (io.category, io.function) {
            (0x80, 1) => {
                io.params.reverse();
                io.params_out = io.params.len();
                io.data.make_ascii_uppercase();
                io.data_out = io.data.len();
                Ok(())
            }
            (0x80, 2) => {
                log!("ddktest: \\DEV\\DDKTEST$ waits");
                while !CHAR_STOP.load(Ordering::Relaxed) && !thread::stopping() {
                    time::sleep_ms(10);
                }
                log!("ddktest: \\DEV\\DDKTEST$ wait ended");
                Err(95) // ERROR_INTERRUPT
            }
            _ => Err(1),
        }
    }

    const READ: bool = true;
    fn read(&self, buf: &mut [u8]) -> Result<usize, u32> {
        let mut l = CHAR_LOOP.lock();
        let n = buf.len().min(l.len());
        buf[..n].copy_from_slice(&l[..n]);
        l.drain(..n);
        Ok(n)
    }

    const WRITE: bool = true;
    fn write(&self, data: &[u8]) -> Result<usize, (u32, usize)> {
        let mut l = CHAR_LOOP.lock();
        let n = data.len().min(4096usize.saturating_sub(l.len()));
        l.extend_from_slice(&data[..n]);
        Ok(n)
    }

    fn cancel(&self) {
        log!("ddktest: \\DEV\\DDKTEST$ cancelled");
        CHAR_STOP.store(true, Ordering::Relaxed);
    }
}
