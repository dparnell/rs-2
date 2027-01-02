//! Modules that run in a process of their own, in ring 3
//! (docs/DRIVER-PROCESSES.md).
//!
//! `KMOD LOAD /P FILE` starts `C:\RS2\DRVHOST.EXE` for a `.KMD`. DRVHOST has
//! the `ddk_*` functions; the kernel checks the file, builds its image with
//! those as its imports and maps it into the process ([`attach`]). From
//! then on:
//!
//! - what the driver asks of the kernel are RS2API calls 810-844
//!   (`rs2_ddk::process`), checked against what the [`Driver`] was given:
//!   its PCI functions, their registers and interrupts, its DMA memory;
//! - what the kernel asks of the driver are requests ([`Driver::call`]) that
//!   one of the process's threads fetches with [`serve`]. The kernel copies
//!   the data to and from the driver's memory once and checks the copy;
//! - frames go through rings in memory both sides have (`drvproc/net.rs`);
//! - when the process ends, for whatever reason, [`process_ended`] stops the
//!   device before the memory it may still write to is freed, and takes the
//!   driver's objects out of the kernel.
//!
//! A driver that ends without being unloaded is started again ([`restart`])
//! and offered its functions, up to three times a minute.
//!
//! `rs2drvproc=A.KMD,B.KMD` on the kernel's command line has those modules
//! run this way from boot: the PCI functions they drive are kept for them
//! ([`held`]) until C:, and DRVHOST with it, is there ([`start_held`]).
//!
//! Nothing of the process is ever swapped out (`AddressSpace::pinned`).

use alloc::borrow::Cow;
use alloc::collections::VecDeque;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};

use rs2_ddk::process as proto;
use rs2_ddk::process::{bytes_of, bytes_of_mut, Facts, Info, Reply, Request};
use rs2_ddk::{PciDevice, PciMatch};

use crate::api::{err, Ctx};
use crate::drivers::pci;
use crate::kmod::{Gate, PciModule, Probe};
use crate::mm::paging::{NO_CACHE, WRITE_THROUGH};
use crate::mm::phys;
use crate::sync::{Mutex, SpinLock};
use crate::task::process::Process;
use crate::task::{sched, WaitQueue};
use crate::vm::pag;
use crate::vm64::Kind64;

const HOST_PATH: &str = "C:\\RS2\\DRVHOST.EXE";
const PAGE: u64 = 4096;

/// How long a driver may take: until its init has returned, for a probe, to
/// cancel what waits, and to unload. After that it counts as hung.
const START_MS: u64 = 30_000;
const PROBE_MS: u64 = 30_000;
const CANCEL_MS: u64 = 5_000;
const EXIT_MS: u64 = 15_000;

/// To give random bytes (VIORNG itself waits 5 s for its device).
const ENTROPY_MS: u64 = 10_000;

/// How long to wait before a driver is started again, by how often it has
/// ended within [`ENDS_MS`]. After one more it stays stopped.
const RESTART_MS: [u64; 3] = [0, 1000, 5000];
const ENDS_MS: u64 = 60_000;

/// What a sound device may have fetched ahead of what it plays.
const SILENCE_MS: u64 = 60;

/// DMA memory one driver may have.
const DMA_MAX: u64 = 64 << 20;

const ERROR_GEN_FAILURE: u32 = 31;

#[derive(Clone, Copy, PartialEq)]
enum State {
    Starting,
    Running,
    /// `init` returned this error.
    Failed(u32),
    Unloading,
    Ended,
}

/// A PCI function given to a driver, its memory BARs (address, size) and
/// its I/O ports (first, how many).
struct Function {
    dev: pci::Device,
    bars: Vec<(u64, u64)>,
    ports: Vec<(u16, u16)>,
    /// Pages of them that are not mapped into the process: the MSI-X
    /// table's (start, end). Whoever writes it sends any interrupt. PCI has
    /// nothing else of the device share those pages.
    hidden: (u64, u64),
    /// Its configuration, for after a reset.
    saved: Saved,
}

impl Function {
    fn new(f: &pci::Device) -> Function {
        let hidden = f.find_cap(CAP_MSIX).map_or((0, 0), |cap| {
            let (size, t) = ((f.read(cap) >> 16 & 0x7ff) as u64 + 1, f.read(cap + 4));
            let bir = (t & 7) as u8;
            let base = if bir < 6 { f.bar(bir) } else { 0 };
            if base == 0 {
                return (0, 0);
            }
            let start = base + (t & !7) as u64;
            (start & !(PAGE - 1), (start + size * 16).next_multiple_of(PAGE))
        });
        let (bars, ports) = resources(f);
        Function { dev: *f, bars, ports, hidden, saved: Saved::of(f) }
    }
}

/// What a function level reset takes from a function's configuration space.
struct Saved {
    header: [u32; 16],
    /// PCI Express: device and link control, and the second ones.
    express: [u16; 4],
}

const EXPRESS_SAVED: [u8; 4] = [0x08, 0x10, 0x28, 0x30];

impl Saved {
    fn of(f: &pci::Device) -> Saved {
        let mut s = Saved { header: [0; 16], express: [0; 4] };
        for (i, w) in s.header.iter_mut().enumerate() {
            *w = f.read(i as u8 * 4);
        }
        if let Some(cap) = f.find_cap(CAP_EXPRESS) {
            for (w, off) in s.express.iter_mut().zip(Saved::express_registers(f, cap)) {
                *w = f.read16(cap + off);
            }
        }
        s
    }

    /// (Version 1 of the capability has no second ones.)
    fn express_registers(f: &pci::Device, cap: u8) -> impl Iterator<Item = u8> {
        let n = if f.read(cap) >> 16 & 0xf >= 2 { 4 } else { 2 };
        EXPRESS_SAVED.into_iter().take(n)
    }

    /// Put it back, bus mastering and INTx off.
    fn restore(&self, f: &pci::Device) {
        if let Some(cap) = f.find_cap(CAP_EXPRESS) {
            for (w, off) in self.express.iter().zip(Saved::express_registers(f, cap)) {
                f.write16(cap + off, *w);
            }
        }
        // The command register last: decoding needs the addresses.
        for i in (2..16).rev() {
            if f.read(i as u8 * 4) != self.header[i] {
                f.write(i as u8 * 4, self.header[i]);
            }
        }
        f.write(4, self.header[1] & 0xffff & !MASTER | NO_INTX);
    }
}

/// Device memory mapped into the process.
struct Mapped {
    phys: u64,
    size: u64,
    base: u64,
    /// The function it belongs to.
    bdf: u32,
}

/// An interrupt of a driver process.
struct Irq {
    id: u32,
    /// The function it belongs to.
    bdf: u32,
    /// Its message vector, 0 for INTx.
    vector: AtomicU32,
    /// The IOAPIC input of an INTx interrupt: masked from the interrupt
    /// until the driver has handled it.
    gsi: Option<u32>,
    /// An ISA interrupt, of no function. (An edge: nothing to mask.)
    isa: Option<u8>,
    open: AtomicBool,
    masked: AtomicBool,
    pending: AtomicU32,
    wait: WaitQueue,
}

fn irq_handler(ctx: usize) {
    let i = unsafe { &*(ctx as *const Irq) };
    if !i.open.load(Ordering::SeqCst) {
        return;
    }
    if let Some(gsi) = i.gsi {
        i.masked.store(true, Ordering::SeqCst);
        crate::msi::mask_intx(gsi, true);
        // The driver ended meanwhile, and `Irq::close` came before this.
        if !i.open.load(Ordering::SeqCst) {
            i.unmask();
        }
    }
    i.pending.fetch_add(1, Ordering::SeqCst);
    i.wait.wake_all();
}

unsafe extern "C" fn isa_handler(ctx: usize) {
    irq_handler(ctx)
}

impl Irq {
    fn new(bdf: u32, gsi: Option<u32>, isa: Option<u8>) -> Arc<Irq> {
        Arc::new(Irq {
            id: NEXT_IRQ.fetch_add(1, Ordering::Relaxed),
            bdf,
            vector: AtomicU32::new(0),
            gsi,
            isa,
            open: AtomicBool::new(true),
            masked: AtomicBool::new(false),
            pending: AtomicU32::new(0),
            wait: WaitQueue::new(),
        })
    }

    fn unmask(&self) {
        if let Some(gsi) = self.gsi
            && self.masked.swap(false, Ordering::SeqCst)
        {
            crate::msi::mask_intx(gsi, false);
        }
    }

    /// Give it back. No handler looks at it any more afterwards.
    fn close(&self) {
        self.open.store(false, Ordering::SeqCst);
        if self.gsi.is_some() {
            crate::msi::remove_intx(irq_handler, self as *const Irq as usize);
            crate::msi::quiesce();
        }
        if let Some(level) = self.isa {
            crate::ddk::isa_irq_remove(level, self as *const Irq as usize);
        }
        let v = self.vector.swap(0, Ordering::SeqCst);
        if v != 0 {
            crate::msi::free(v as u8);
        }
        self.unmask();
        self.wait.wake_all();
    }
}

/// What a driver answered.
pub struct Answer {
    pub status: u32,
    pub vals: [u64; 2],
    pub data: Vec<u8>,
}

/// A request and who waits for its answer.
struct Call {
    req: Request,
    input: Vec<u8>,
    /// None: not answered yet. `Some(None)`: the driver ended.
    done: SpinLock<Option<Option<Answer>>>,
    wait: WaitQueue,
}

impl Call {
    fn finish(&self, a: Option<Answer>) {
        *self.done.lock() = Some(a);
        self.wait.wake_all();
    }
}

#[derive(Default)]
struct Calls {
    queued: VecDeque<Arc<Call>>,
    /// Fetched by one of the driver's threads.
    running: Vec<Arc<Call>>,
    /// The driver has ended: nothing more is asked of it.
    closed: bool,
}

/// What a driver is started from, over all the processes that run it.
struct Spec {
    /// "DDKTEST.KMD".
    file: String,
    args: String,
    data: Arc<[u8]>,
    /// When it ended lately (ms since boot).
    ends: SpinLock<Vec<u64>>,
    restarts: AtomicU32,
    /// It had the sound device when it ended: programs wait for that.
    sound: AtomicBool,
}

impl Spec {
    fn new(file: &str, args: &str, data: Arc<[u8]>) -> Arc<Spec> {
        Arc::new(Spec { file: String::from(file), args: String::from(args), data, ends: SpinLock::new(Vec::new()), restarts: AtomicU32::new(0), sound: AtomicBool::new(false) })
    }
}

impl Spec {
    /// It is not started again: programs need not wait for its device.
    fn no_more_sound(&self) {
        if self.sound.swap(false, Ordering::Relaxed) {
            crate::audio::gave_up();
        }
    }
}

/// A driver without a process: about to be started again, or stopped after
/// too many ends.
struct Between {
    spec: Arc<Spec>,
    stopped: bool,
}

static BETWEEN: SpinLock<Vec<Between>> = SpinLock::new(Vec::new());

/// A module in a process of its own.
pub struct Driver {
    /// "DDKTEST.KMD".
    pub file: String,
    spec: Arc<Spec>,
    pid: AtomicU32,
    /// Its objects in the kernel are recognised by its gate's id, as a
    /// module's in the kernel are.
    pub gate: Arc<Gate>,
    /// Its image has been put into the process.
    attached: AtomicBool,
    state: SpinLock<State>,
    changed: WaitQueue,
    /// It has been [`State::Running`]: from then on its end is
    /// [`process_ended`]'s to deal with, not [`start`]'s.
    ran: AtomicBool,
    /// Why it ended, if it said so.
    why: SpinLock<String>,
    name: SpinLock<String>,
    ids: SpinLock<Vec<PciMatch>>,
    can_exit: AtomicBool,
    /// It has unloaded itself, its device with it.
    exited: AtomicBool,
    signed: AtomicBool,
    /// The image in the process: address and size.
    image: SpinLock<(u64, u64)>,
    calls: SpinLock<Calls>,
    work: WaitQueue,
    /// What its pointer on the PS/2 mouse port answered last, and when
    /// (`input_aux_interrupt`).
    aux: AtomicU32,
    /// What its devices reach, if an IOMMU sees to that (iommu.rs).
    domain: Mutex<Option<crate::iommu::Domain>>,
    aux_events: AtomicU64,
    /// What it has without a PCI function.
    fixed: Fixed,
    functions: SpinLock<Vec<Function>>,
    mapped: SpinLock<Vec<Mapped>>,
    /// DMA memory: physical address, bytes, address in the process.
    dma: SpinLock<Vec<(u64, u64, u64)>>,
    irqs: SpinLock<Vec<Arc<Irq>>>,
    /// Its network adapters, and where their rings are in the process.
    nics: SpinLock<Vec<(Arc<net::ProcessNic>, u64)>>,
    /// Its parallel port driver, until its functions have been offered.
    parport: SpinLock<Option<u64>>,
    /// Its USB drivers.
    usb: SpinLock<Vec<Arc<usb::Client>>>,
    /// Its sound device.
    sound: SpinLock<Option<Arc<sound::Sound>>>,
    /// It has registered a display driver, and nobody was told yet.
    display: AtomicBool,
    /// What its display driver is to show.
    screen: display::Screen,
    /// What its WiFi chips are to send.
    wlans: SpinLock<Vec<Arc<wlan::Sending>>>,
}

/// DMA memory of a driver that ended without stopping its devices, some of
/// which cannot be reset by themselves. They cannot reach it, with bus
/// mastering off, but still know its address; and a driver turns bus
/// mastering on before it sets its device up. So the memory is kept until a
/// driver process has taken over all of them.
struct Left {
    functions: Vec<u32>,
    /// Physical address and bytes.
    dma: Vec<(u64, u64)>,
}

static LEFT: SpinLock<Vec<Left>> = SpinLock::new(Vec::new());

/// A driver has set up the function `bdf` anew.
fn taken_over(bdf: u32) {
    let mut free = Vec::new();
    LEFT.lock().retain_mut(|l| {
        l.functions.retain(|&f| f != bdf);
        if l.functions.is_empty() {
            free.append(&mut l.dma);
        }
        !l.functions.is_empty()
    });
    for (phys, bytes) in free {
        (0..bytes / PAGE).for_each(|i| phys::free(phys + i * PAGE));
    }
}

static DRIVERS: SpinLock<Vec<Arc<Driver>>> = SpinLock::new(Vec::new());
/// Held while a driver process is made, until it is in [`DRIVERS`].
static STARTING: Mutex<()> = Mutex::new(());
static NEXT_CALL: AtomicU64 = AtomicU64::new(1);
static NEXT_IRQ: AtomicU32 = AtomicU32::new(1);

fn by_file(file: &str) -> Option<Arc<Driver>> {
    DRIVERS.lock().iter().find(|d| d.file.eq_ignore_ascii_case(file)).cloned()
}

fn by_pid(pid: u32) -> Option<Arc<Driver>> {
    DRIVERS.lock().iter().find(|d| d.pid.load(Ordering::Relaxed) == pid).cloned()
}

/// Whether the module `file` runs in a process, or is about to again.
pub fn runs(file: &str) -> bool {
    by_file(file).is_some() || BETWEEN.lock().iter().any(|b| !b.stopped && b.spec.file.eq_ignore_ascii_case(file))
}

/// Whether [`list`] has it: also one that is stopped.
pub fn known(file: &str) -> bool {
    by_file(file).is_some() || BETWEEN.lock().iter().any(|b| b.spec.file.eq_ignore_ascii_case(file))
}

/// Whether process `pid` is a driver.
pub fn is_driver(pid: u32) -> bool {
    by_pid(pid).is_some()
}

/// The modules in processes, as `kmod::list` lists them.
pub fn list() -> String {
    let all: Vec<Arc<Driver>> = DRIVERS.lock().clone();
    let mut s = String::new();
    for d in all {
        let (base, size) = *d.image.lock();
        let mut flags = alloc::vec![alloc::format!("process {}", d.pid.load(Ordering::Relaxed))];
        if d.can_exit.load(Ordering::Relaxed) {
            flags.push("unloadable".into());
        }
        flags.push(crate::kmod::sig_label(d.signed.load(Ordering::Relaxed)).into());
        match d.spec.restarts.load(Ordering::Relaxed) {
            0 => {}
            1 => flags.push("restarted once".into()),
            n => flags.push(alloc::format!("restarted {n} times")),
        }
        s += &alloc::format!("{}\t{}\t{base:#x}\t{}\t{}\n", d.file, *d.name.lock(), size / 1024, flags.join(","));
    }
    for b in BETWEEN.lock().iter() {
        s += &alloc::format!("{}\t{}\t0x0\t0\t{}\n", b.spec.file, b.spec.file, if b.stopped { "stopped" } else { "restarting" });
    }
    s
}

/// KMOD LOAD /P: run the module file `path` in a process of its own, then
/// offer it the PCI functions without a driver. Returns the module's name.
pub fn load_path(path: &str, args: &str) -> Result<String, String> {
    let file = path.rsplit(['\\', '/', ':']).next().unwrap_or(path).to_ascii_uppercase();
    let data = crate::fs::read_file(path).ok_or_else(|| alloc::format!("{path} not found"))?;
    start(&Spec::new(&file, args, data), false)
}

/// Start `spec`'s driver: for the first time, or `again` after it ended
/// (which KMOD UNLOAD may have called off).
fn start(spec: &Arc<Spec>, again: bool) -> Result<String, String> {
    let file = spec.file.clone();
    let fail = |why: &str| Err(alloc::format!("{file}: {why}"));
    let d = {
        let _g = STARTING.lock();
        if by_file(&file).is_some() || crate::kmod::LOADED.lock().iter().any(|m| m.file.eq_ignore_ascii_case(&file)) || (!again && runs(&file)) {
            return fail(LOADED_ALREADY);
        }
        if again && !BETWEEN.lock().iter().any(|b| Arc::ptr_eq(&b.spec, spec)) {
            return fail(CALLED_OFF);
        }
        let d = Arc::new(Driver {
            file: file.clone(),
            spec: spec.clone(),
            pid: AtomicU32::new(0),
            gate: Gate::new(),
            attached: AtomicBool::new(false),
            state: SpinLock::new(State::Starting),
            changed: WaitQueue::new(),
            ran: AtomicBool::new(false),
            why: SpinLock::new(String::new()),
            name: SpinLock::new(file.clone()),
            ids: SpinLock::new(Vec::new()),
            can_exit: AtomicBool::new(false),
            exited: AtomicBool::new(false),
            signed: AtomicBool::new(false),
            image: SpinLock::new((0, 0)),
            calls: SpinLock::new(Calls::default()),
            work: WaitQueue::new(),
            aux: AtomicU32::new(0),
            domain: Mutex::new(None),
            aux_events: AtomicU64::new(0),
            fixed: Fixed::of(&file),
            functions: SpinLock::new(Vec::new()),
            mapped: SpinLock::new(Vec::new()),
            dma: SpinLock::new(Vec::new()),
            irqs: SpinLock::new(Vec::new()),
            nics: SpinLock::new(Vec::new()),
            parport: SpinLock::new(None),
            usb: SpinLock::new(Vec::new()),
            sound: SpinLock::new(None),
            display: AtomicBool::new(false),
            screen: display::Screen::new(),
            wlans: SpinLock::new(Vec::new()),
        });
        let p = crate::task::process::exec(crate::task::process::ExecParams {
            path: HOST_PATH,
            program: "DRVHOST.EXE",
            args: &file,
            env: crate::boot::env(),
            parent: None,
            handles: Vec::new(),
            detached: true,
            session: 1,
            traced: false,
        })
        .map_err(|e| alloc::format!("{file}: {NO_HOST}: error {e}"))?;
        p.space.lock().pinned = true;
        p.background.store(true, Ordering::Relaxed);
        d.pid.store(p.pid, Ordering::Relaxed);
        DRIVERS.lock().push(d.clone());
        BETWEEN.lock().retain(|b| !b.spec.file.eq_ignore_ascii_case(&file));
        d
    };
    let deadline = crate::irq::ticks() + START_MS * crate::irq::HZ / 1000;
    d.changed.wait_uninterruptible_until(deadline, || *d.state.lock() != State::Starting);
    let s = *d.state.lock();
    match s {
        State::Running => {}
        State::Failed(code) => {
            d.end("");
            d.await_end();
            return fail(&alloc::format!("initialisation failed ({code})"));
        }
        State::Starting => {
            d.end("its init does not return");
            d.await_end();
            return fail("its init does not return; ended");
        }
        // It came up and has been unloaded or ended since.
        State::Unloading | State::Ended if d.ran.load(Ordering::SeqCst) => return Ok(d.name.lock().clone()),
        State::Unloading | State::Ended => {
            let why = d.why.lock().clone();
            return fail(if why.is_empty() { "ended while starting (see the log)" } else { &why });
        }
    }
    // (A statement of its own: the lock is not held while the driver is asked.)
    let ids = d.ids.lock().clone();
    crate::drivers::offer_to_process(PciModule { file: file.clone(), ids: Cow::Owned(ids), probe: Probe::Process(d.clone()) });
    if d.display.swap(false, Ordering::SeqCst) {
        crate::display::driver_added();
    }
    let object = d.parport.lock().take();
    if let Some(object) = object
        && crate::ddk::parport::register_process(object, d.clone())
    {
        // (It looks for the ports, and says what it finds.)
        crate::parport::init();
    }
    let name = d.name.lock().clone();
    Ok(name)
}

const LOADED_ALREADY: &str = "already loaded";
const CALLED_OFF: &str = "unloaded";
const NO_HOST: &str = "cannot start C:\\RS2\\DRVHOST.EXE";

/// `spec`'s driver ended: whether and after how many milliseconds it is to
/// be started again. Until then it is in [`BETWEEN`].
fn note_end(spec: &Arc<Spec>) -> Option<u64> {
    let now = crate::irq::uptime_ms();
    let n = {
        let mut e = spec.ends.lock();
        e.push(now);
        e.retain(|t| now - t < ENDS_MS);
        e.len()
    };
    let delay = RESTART_MS.get(n - 1).copied();
    match delay {
        Some(0) => crate::println!("drvproc: {}: started again", spec.file),
        Some(ms) => crate::println!("drvproc: {}: started again in {} s", spec.file, ms / 1000),
        None => crate::println!("drvproc: {}: ended {n} times within a minute; stopped", spec.file),
    }
    let mut l = BETWEEN.lock();
    if !l.iter().any(|b| Arc::ptr_eq(&b.spec, spec)) {
        l.push(Between { spec: spec.clone(), stopped: false });
    }
    if delay.is_none() {
        spec.no_more_sound();
        l.iter_mut().filter(|b| Arc::ptr_eq(&b.spec, spec)).for_each(|b| b.stopped = true);
    }
    delay
}

/// Start `spec`'s driver again in `delay` ms, on a thread of the kernel's.
fn restart(spec: Arc<Spec>, delay: u64) {
    crate::task::kthread::spawn("drvproc", move || {
        let mut delay = delay;
        loop {
            if delay != 0 {
                sched::sleep_ms(delay);
            }
            // KMOD UNLOAD called it off, or it was loaded anew.
            if !BETWEEN.lock().iter().any(|b| Arc::ptr_eq(&b.spec, &spec)) {
                return;
            }
            match start(&spec, true) {
                Ok(_) => {
                    // From here on [`process_ended`] sees to it.
                    spec.restarts.fetch_add(1, Ordering::Relaxed);
                    // (Its device is back by now, or does not come.)
                    spec.no_more_sound();
                    return;
                }
                // KMOD UNLOAD was quicker, or KMOD LOAD.
                Err(e) if e.ends_with(CALLED_OFF) || e.ends_with(LOADED_ALREADY) => return,
                Err(e) => crate::println!("drvproc: {e}"),
            }
            let Some(ms) = note_end(&spec) else { return };
            delay = ms;
        }
    });
}

// ---------------------------------------------------------------------
// rs2drvproc=

/// A module of the boot loader's that waits for C:.
struct Held {
    spec: Arc<Spec>,
    ids: Vec<PciMatch>,
}

static HELD: SpinLock<Vec<Held>> = SpinLock::new(Vec::new());

/// Whether the command line has the module `file` run in a process.
pub fn chosen(file: &str) -> bool {
    bootinfo::in_process(crate::boot_info().cmdline(), file)
}

/// Keep the boot loader's module `file`, and the PCI functions it drives,
/// for [`start_held`].
pub fn hold(file: &str, data: &[u8]) {
    match crate::kmod::pci_ids(file, data) {
        Ok(ids) => {
            crate::println!("kmod: {file}: waits for C:, to run in a process (rs2drvproc)");
            HELD.lock().push(Held { spec: Spec::new(&file.to_ascii_uppercase(), "", Arc::from(data)), ids });
        }
        Err(e) => crate::println!("kmod: {e}"),
    }
}

/// The held module that drives `d`.
pub fn held(d: &PciDevice) -> Option<String> {
    HELD.lock().iter().find(|h| h.ids.iter().any(|i| i.matches(d))).map(|h| h.spec.file.clone())
}

/// C: is there: start the modules kept for it.
pub fn start_held() {
    loop {
        let h = {
            let mut l = HELD.lock();
            if l.is_empty() {
                return;
            }
            l.remove(0)
        };
        if !start_chosen(&h.spec.file, h.spec.data.clone(), &h.spec.args) {
            match crate::kmod::load(&h.spec.file, &h.spec.data, &h.spec.args) {
                Ok(_) => crate::drivers::offer_to_modules(core::slice::from_ref(&h.spec.file)),
                Err(e) => crate::println!("kmod: {e}"),
            }
        }
    }
}

/// Start a module the command line chose. False: there is no DRVHOST to
/// run it, so it belongs into the kernel.
pub fn start_chosen(file: &str, data: Arc<[u8]>, args: &str) -> bool {
    match start(&Spec::new(file, args, data), false) {
        Ok(_) => true,
        Err(e) => {
            crate::println!("drvproc: {e}");
            let no_host = e.contains(NO_HOST);
            if no_host {
                crate::println!("drvproc: {file} is loaded into the kernel instead");
            }
            !no_host
        }
    }
}

/// Unload the module `file`.
pub fn unload(file: &str) -> Result<(), String> {
    let fail = |why: &str| Err(alloc::format!("{file}: {why}"));
    let d = match by_file(file) {
        Some(d) => d,
        None => {
            // About to be started again, or stopped.
            let _g = STARTING.lock();
            match by_file(file) {
                Some(d) => d,
                None => {
                    let mut l = BETWEEN.lock();
                    let Some(i) = l.iter().position(|b| b.spec.file.eq_ignore_ascii_case(file)) else { return fail("not loaded") };
                    let b = l.remove(i);
                    drop(l);
                    b.spec.no_more_sound();
                    crate::println!("drvproc: {file} unloaded");
                    return Ok(());
                }
            }
        }
    };
    if !d.can_exit.load(Ordering::Relaxed) {
        return fail("cannot be unloaded (no exit entry: built before DDK 1.2, or without exit:)");
    }
    {
        let mut s = d.state.lock();
        if *s != State::Running {
            return fail("is starting or ending");
        }
        *s = State::Unloading;
    }
    crate::audio::detach_owner(d.gate.id);
    crate::ddk::detach_owner(d.gate.id);
    d.gate.close();
    d.close_wlans();
    d.screen.close();
    if !d.gate.drain() {
        crate::println!("drvproc: {file}: calls into it do not finish");
    }
    let clean = d.call(proto::OP_EXIT, 0, [0; 4], &[], 0, Some(EXIT_MS)).is_some_and(|a| a.status == 0);
    d.exited.store(clean, Ordering::Relaxed);
    if !clean {
        crate::println!("drvproc: {file}: did not unload by itself; ended");
    }
    d.end("");
    if !d.await_end() {
        return fail("its process does not end");
    }
    Ok(())
}

/// A process ended (first thing, before its memory is freed).
pub fn process_ended(p: &Arc<Process>) {
    if p.exe().name.eq_ignore_ascii_case("DRVHOST") || p.exe().name.eq_ignore_ascii_case("DRVHOST.EXE") {
        // It may have ended before `load_path` had it in the list.
        drop(STARTING.lock());
    }
    let Some(d) = by_pid(p.pid) else { return };
    // Nothing more is asked of it, and nobody waits for it. The mixer lets
    // go of the rings in its memory.
    d.gate.close();
    d.screen.close();
    if *d.state.lock() == State::Running {
        let lost = crate::audio::device_lost(d.gate.id);
        d.spec.sound.store(lost, Ordering::Relaxed);
        if lost {
            // Until the device has fetched the silence: without its memory
            // it may repeat what it has.
            sched::sleep_ms(SILENCE_MS);
        }
    }
    crate::audio::detach_owner(d.gate.id);
    let left: Vec<Arc<Call>> = {
        let mut c = d.calls.lock();
        c.closed = true;
        let mut v: Vec<_> = c.queued.drain(..).collect();
        v.append(&mut c.running);
        v
    };
    for c in left {
        c.finish(None);
    }
    // Its devices stop. After anything but a clean unload they are reset
    // too, where they can be: what the driver had them do is not known.
    let clean = d.exited.load(Ordering::Relaxed);
    let mut stopped = true;
    let mut armed = Vec::new();
    let functions = core::mem::take(&mut *d.functions.lock());
    let quiet: Vec<bool> = functions.iter().map(|f| stop_function(&f.dev)).collect();
    for i in core::mem::take(&mut *d.irqs.lock()) {
        i.close();
    }
    for (f, quiet) in functions.iter().zip(quiet) {
        if !((clean && quiet) || reset_function(f)) {
            stopped &= quiet;
            armed.push(proto::bdf(f.dev.bus, f.dev.dev, f.dev.func));
        }
    }
    // What the screens draw into stays, whatever becomes of the rest.
    d.keep_screen(p);
    // They have stopped, or their memory is kept: the IOMMU need not hold
    // them any longer.
    functions.iter().for_each(|f| d.set_free(&f.dev));
    if let Some(m) = d.domain.lock().take() {
        m.free();
    }
    if !stopped {
        // It may still write to that memory: kept for good.
        let dma = core::mem::take(&mut *d.dma.lock());
        let mut sp = p.space.lock();
        for (phys, bytes, at) in dma {
            sp.disown64(at);
            crate::println!("drvproc: {}: {bytes} bytes of DMA memory at {phys:#x} kept (the device did not stop)", d.file);
        }
    } else if !armed.is_empty() {
        let dma = core::mem::take(&mut *d.dma.lock());
        if !dma.is_empty() {
            let mut sp = p.space.lock();
            dma.iter().for_each(|x| sp.disown64(x.2));
            drop(sp);
            LEFT.lock().push(Left { functions: armed, dma: dma.iter().map(|x| (x.0, x.1)).collect() });
        }
    }
    d.drop_nics(p);
    d.close_wlans();
    crate::ddk::detach_owner(d.gate.id);
    crate::drivers::registry::release_owner(d.gate.id);
    let was = core::mem::replace(&mut *d.state.lock(), State::Ended);
    crate::println!("drvproc: {} {} (process {})", d.file, if was == State::Unloading { "unloaded" } else { "ended" }, p.pid);
    // (One that ended before it ran is `start`'s caller's business.)
    let again = if was == State::Running { note_end(&d.spec) } else { None };
    DRIVERS.lock().retain(|x| !Arc::ptr_eq(x, &d));
    d.changed.wake_all();
    if let Some(ms) = again {
        restart(d.spec.clone(), ms);
    }
}

/// The IOMMU kept the function `bdf` from memory that is not its driver's,
/// or (reasons from 20h on) from an interrupt: `at` is the index it named.
pub fn dma_fault(bdf: u32, at: u64, read: bool, reason: u8) {
    let d = DRIVERS.lock().iter().find(|d| d.owns(bdf).is_some()).cloned();
    let name = alloc::format!("{:02x}:{:02x}.{}", bdf >> 16, bdf >> 8 & 0xff, bdf & 0xff);
    let what = if read { "read" } else { "write" };
    if reason >= 0x20 {
        static TOLD: AtomicU32 = AtomicU32::new(0);
        match d {
            Some(d) => d.end(&alloc::format!("{name} sent an interrupt that is not its own (index {at:#x}, reason {reason:#x})")),
            // (A device of the kernel's that keeps doing so is not worth more.)
            None if TOLD.fetch_add(1, Ordering::Relaxed) < 16 => crate::println!("iommu: interrupt of {name} refused (index {at:#x}, reason {reason:#x})"),
            None => {}
        }
        return;
    }
    match d {
        Some(d) => d.end(&alloc::format!("DMA {what} of {name} at {at:#x}, which is not its memory (reason {reason})")),
        None => crate::println!("iommu: DMA {what} of {name} at {at:#x} refused (reason {reason})"),
    }
}

/// A driver faulted at `rip`: say where in the module that is.
pub fn crashed(p: &Process, rip: u64, what: &str) {
    let Some(d) = by_pid(p.pid) else { return };
    let (base, size) = *d.image.lock();
    let at = if (base..base + size).contains(&rip) { alloc::format!("{}+{:#x}", d.file, rip - base) } else { alloc::format!("{rip:#x} (DRVHOST)") };
    let why = alloc::format!("{what} at {at}");
    crate::println!("drvproc: {}: {why}; the driver is ended", d.file);
    *d.why.lock() = why;
}

/// Stop the function's DMA and interrupts. False: it still has transactions
/// under way.
fn stop_function(f: &pci::Device) -> bool {
    let cmd = f.read(4) & 0xffff;
    f.write(4, cmd & !MASTER | NO_INTX);
    if let Some(cap) = f.find_cap(CAP_MSI) {
        f.write16(cap + 2, f.read16(cap + 2) & !1);
    }
    if let Some(cap) = f.find_cap(CAP_MSIX) {
        f.write16(cap + 2, f.read16(cap + 2) & !(1 << 15));
    }
    let Some(cap) = f.find_cap(CAP_EXPRESS) else { return true };
    // Device status: transactions pending. (All ones: it is gone.)
    for _ in 0..100 {
        let s = f.read(cap + 8);
        if s == u32::MAX || s >> 16 & 1 << 5 == 0 {
            return true;
        }
        sched::sleep_ms(2);
    }
    false
}

/// Reset the function, its configuration space put back. False: it cannot
/// be reset by itself.
fn reset_function(f: &Function) -> bool {
    let d = &f.dev;
    if let Some(cap) = d.find_cap(CAP_EXPRESS)
        && d.read(cap + 4) & 1 << 28 != 0
    {
        // (The error bits above the control register clear on a one.)
        d.write16(cap + 8, d.read16(cap + 8) | 1 << 15);
    } else if let Some(cap) = d.find_cap(CAP_AF)
        && d.read(cap) >> 24 & 2 != 0
    {
        d.write16(cap + 4, 1);
    } else {
        return false;
    }
    // 100 ms at least; a slow one answers with ones for longer.
    sched::sleep_ms(100);
    for _ in 0..100 {
        if d.read(0) == f.saved.header[0] {
            f.saved.restore(d);
            crate::println!("drvproc: {} reset", d.bdf());
            return true;
        }
        sched::sleep_ms(10);
    }
    crate::println!("drvproc: {} does not come back from its reset", d.bdf());
    false
}

/// Command register bits: bus master, INTx off.
const MASTER: u32 = 1 << 2;
const NO_INTX: u32 = 1 << 10;

const CAP_AF: u8 = 0x13;
const CAP_MSI: u8 = 0x05;
const CAP_EXPRESS: u8 = 0x10;
const CAP_MSIX: u8 = 0x11;

/// The I/O ports (first, how many) and ISA interrupts of a module that
/// drives something without a PCI function. Only what is given here can be
/// had that way.
#[derive(Default)]
struct Fixed {
    ports: Vec<(u16, u16)>,
    levels: Vec<u8>,
}

impl Fixed {
    fn of(file: &str) -> Fixed {
        let mut f = Fixed::default();
        if file.eq_ignore_ascii_case("VMWARE.KMD") {
            // VMware's backdoor answers ring 3 without the kernel's leave
            // anyway.
            f.ports.push((0x5658, 4));
        } else if file.eq_ignore_ascii_case("BGA.KMD") {
            // The adapter's index register and, at an odd address, its data
            // register. No base address says so.
            f.ports.push((0x1ce, 3));
        } else if file.eq_ignore_ascii_case("PARPORT.KMD") {
            // The standard addresses, and what ACPI says. An ECP chip has
            // more registers 400h above.
            let mut all = alloc::vec![(0x378, 8), (0x278, 8), (0x3bc, 4)];
            f.levels.extend_from_slice(&[5, 7]);
            for hid in ["PNP0400", "PNP0401"] {
                for a in (0..).map_while(|i| crate::ddk::acpi_device(hid, i)) {
                    let n = (a.io_count as usize).min(4);
                    all.extend(a.io_base[..n].iter().copied().zip(a.io_len[..n].iter().copied()));
                    if a.irq != rs2_ddk::PARPORT_NO_IRQ {
                        f.levels.push(a.irq);
                    }
                }
            }
            for (first, n) in all {
                // (No port has more than eight at a time.)
                let n = n.min(8);
                if n != 0 && !system_ports(first, n) {
                    f.ports.push((first, n));
                }
                if first < 0x400 {
                    f.ports.push((first + 0x400, 4));
                }
            }
        }
        f
    }
}

/// Ports no driver process gets, whatever a base address says: the
/// chipset's own and PCI configuration.
fn system_ports(first: u16, n: u16) -> bool {
    let end = first as u32 + n as u32;
    first < 0x100 || end > 0x1_0000 || (first < 0xd00 && end > 0xcf8)
}

/// The memory BARs (address, size) and I/O BARs (port, how many) of a
/// function no driver runs. Decoding is off while they are sized.
fn resources(f: &pci::Device) -> (Vec<(u64, u64)>, Vec<(u16, u16)>) {
    let cmd = f.read(4) & 0xffff;
    f.write(4, cmd & !3);
    let mut v = Vec::new();
    let mut ports = Vec::new();
    // Only an ordinary function has six.
    let count = if (f.read(0x0c) >> 16) & 0x7f == 0 { 6u8 } else { 2 };
    let mut n = 0;
    while n < count {
        let off = 0x10 + n * 4;
        let lo = f.read(off);
        n += 1;
        if lo & 1 != 0 {
            f.write(off, u32::MAX);
            let size = (!(f.read(off) & 0xfffc) & 0xffff).wrapping_add(1);
            f.write(off, lo);
            let first = (lo & 0xfffc) as u16;
            if first != 0 && size <= 0x1000 && !system_ports(first, size as u16) {
                ports.push((first, size as u16));
            }
            continue;
        }
        let wide = (lo >> 1) & 3 == 2 && n < count;
        let hi = if wide { f.read(off + 4) } else { 0 };
        f.write(off, u32::MAX);
        let mut mask = (f.read(off) & !0xf) as u64 | 0xffff_ffff_0000_0000;
        f.write(off, lo);
        if wide {
            f.write(off + 4, u32::MAX);
            mask = mask & 0xffff_ffff | (f.read(off + 4) as u64) << 32;
            f.write(off + 4, hi);
            n += 1;
        }
        let base = (lo & !0xf) as u64 | (hi as u64) << 32;
        if mask & 0xffff_ffff != 0 && base != 0 {
            v.push((base, (!mask).wrapping_add(1)));
        } else if wide && mask != 0 && base != 0 {
            v.push((base, (!mask).wrapping_add(1)));
        }
    }
    f.write(4, cmd);
    (v, ports)
}

fn same(a: &pci::Device, bdf: u32) -> bool {
    proto::bdf(a.bus, a.dev, a.func) == bdf
}

impl Driver {
    fn process(&self) -> Option<Arc<Process>> {
        crate::task::process::by_pid(self.pid.load(Ordering::Relaxed))
    }

    /// End its process.
    fn end(&self, why: &str) {
        if !why.is_empty() {
            crate::println!("drvproc: {}: {why}; the driver is ended", self.file);
            *self.why.lock() = String::from(why);
        }
        if let Some(p) = self.process() {
            p.exit(3, 0); // TC_KILLPROCESS
        }
    }

    /// Wait until its process has ended.
    fn await_end(&self) -> bool {
        let deadline = crate::irq::ticks() + EXIT_MS * crate::irq::HZ / 1000;
        self.changed.wait_uninterruptible_until(deadline, || *self.state.lock() == State::Ended)
    }

    /// Ask the driver for something and wait for the answer. None: it has
    /// ended, or took longer than `limit` ms and is ended for it. Without a
    /// limit (what a program waits for may take any time) the wait ends
    /// with the thread that waits (ERROR_INTERRUPT). No spin lock may be
    /// held.
    pub fn call(&self, op: u32, object: u64, args: [u64; 4], input: &[u8], output: usize, limit: Option<u64>) -> Option<Answer> {
        let req = Request { id: NEXT_CALL.fetch_add(1, Ordering::Relaxed), object, args, op, input: input.len() as u32, output: output as u32, _reserved: 0 };
        let call = Arc::new(Call { req, input: input.to_vec(), done: SpinLock::new(None), wait: WaitQueue::new() });
        {
            let mut c = self.calls.lock();
            if c.closed {
                return None;
            }
            c.queued.push_back(call.clone());
        }
        self.work.wake_one();
        let ready = || call.done.lock().is_some();
        let answered = match limit {
            Some(ms) => call.wait.wait_uninterruptible_until(crate::irq::ticks() + ms * crate::irq::HZ / 1000, ready),
            None => call.wait.wait_until(None, ready),
        };
        if answered {
            return call.done.lock().take().flatten();
        }
        // Not fetched yet: it never is. Otherwise its answer is dropped.
        let fetched = {
            let mut c = self.calls.lock();
            c.queued.retain(|c| !Arc::ptr_eq(c, &call));
            c.running.iter().any(|c| Arc::ptr_eq(c, &call))
        };
        if let Some(ms) = limit {
            self.end(&alloc::format!("no answer to request {op} within {ms} ms"));
            return None;
        }
        if fetched {
            self.post(proto::OP_CANCEL, req.id, [req.id, 0, 0, 0]);
        }
        Some(Answer { status: ERROR_INTERRUPT, vals: [0; 2], data: Vec::new() })
    }

    /// Offer it a PCI function. It may use the function from here on, if it
    /// takes it.
    pub fn probe(&self, f: &pci::Device, pd: &PciDevice) -> bool {
        self.functions.lock().push(Function::new(f));
        self.grant_ports();
        self.confine(f);
        let raw = unsafe { core::slice::from_raw_parts(pd as *const PciDevice as *const u8, size_of::<PciDevice>()) };
        let taken = self.call(proto::OP_PROBE, 0, [0; 4], raw, 0, Some(PROBE_MS)).is_some_and(|a| a.status == rs2_ddk::PROBE_TAKEN as u32);
        if !taken {
            let bdf = proto::bdf(f.bus, f.dev, f.func);
            self.functions.lock().retain(|x| !same(&x.dev, bdf));
            self.grant_ports();
            let irqs: Vec<Arc<Irq>> = {
                let mut l = self.irqs.lock();
                let g = l.iter().filter(|i| i.bdf == bdf).cloned().collect();
                l.retain(|i| i.bdf != bdf);
                g
            };
            irqs.iter().for_each(|i| i.close());
            self.set_free(f);
            let gone: Vec<u64> = {
                let mut m = self.mapped.lock();
                let g = m.iter().filter(|m| m.bdf == bdf).map(|m| m.base).collect();
                m.retain(|m| m.bdf != bdf);
                g
            };
            if let Some(p) = self.process() {
                for b in gone {
                    let _ = p.space.lock().release64(b);
                }
            }
        } else {
            taken_over(proto::bdf(f.bus, f.dev, f.func));
        }
        taken
    }

    /// Have the IOMMU, if there is one, keep the function to this driver's
    /// DMA memory.
    fn confine(&self, f: &pci::Device) {
        let mut d = self.domain.lock();
        let dma: Vec<(u64, u64)> = self.dma.lock().iter().map(|x| (x.0, x.1)).collect();
        match crate::iommu::confine(&mut d, f, &dma) {
            Ok(true) => crate::println!("drvproc: {}: {} reaches its DMA memory only", self.file, f.bdf()),
            Ok(false) => {}
            Err(why) => crate::println!("drvproc: {}: the IOMMU does not confine {}: {why}", self.file, f.bdf()),
        }
    }

    /// The function passes the IOMMU as if there were none.
    fn set_free(&self, f: &pci::Device) {
        if self.domain.lock().is_some() {
            crate::iommu::release(f);
        }
    }

    /// Its process may use its functions' I/O ports, and only those.
    fn grant_ports(&self) {
        let mut all: Vec<(u16, u16)> = self.fixed.ports.clone();
        self.functions.lock().iter().for_each(|f| all.extend_from_slice(&f.ports));
        if let Some(p) = self.process()
            && (!all.is_empty() || !p.io_map.load(Ordering::Relaxed).is_null())
        {
            p.allow_ports(&all);
        }
    }

    fn owns(&self, bdf: u32) -> Option<pci::Device> {
        self.functions.lock().iter().find(|f| same(&f.dev, bdf)).map(|f| f.dev)
    }
}

/// ERROR_INTERRUPT.
const ERROR_INTERRUPT: u32 = 95;

// ---------------------------------------------------------------------
// RS2API 810-844: what DRVHOST calls.

/// The handler of `ordinal`.
pub fn api(ordinal: u16) -> Option<crate::api::Handler> {
    Some(match ordinal {
        proto::ORD_ATTACH => attach,
        proto::ORD_READY => ready,
        proto::ORD_SERVE => serve,
        proto::ORD_LOG => log,
        proto::ORD_PANIC => panicked,
        proto::ORD_DMA_ALLOC => dma_alloc,
        proto::ORD_DMA_FREE => dma_free,
        proto::ORD_MMIO_MAP => mmio_map,
        proto::ORD_PCI_READ => pci_read,
        proto::ORD_PCI_WRITE => pci_write,
        proto::ORD_IRQ_SETUP => irq_setup,
        proto::ORD_IRQ_WAIT => irq_wait,
        proto::ORD_REGISTER => register,
        proto::ORD_QUERY => query,
        proto::ORD_NET_REGISTER => net::register,
        proto::ORD_NET_WAIT => net::wait,
        proto::ORD_NET_KICK => net::kick,
        proto::ORD_INPUT_REGISTER => input_register,
        proto::ORD_INPUT_EVENT => input_event,
        proto::ORD_ISA_IRQ => isa_irq,
        proto::ORD_ACPI_DEVICE => acpi_device,
        proto::ORD_USB_WAIT => usb::wait,
        proto::ORD_USB_CONTROL => usb::control,
        proto::ORD_USB_START => usb::start,
        proto::ORD_USB_SEND => usb::send,
        proto::ORD_USB_RECV => usb::recv,
        proto::ORD_USB_STREAM => usb::stream,
        proto::ORD_USB_STREAM_RECV => usb::stream_recv,
        proto::ORD_NET_DROP => net::drop_nic,
        proto::ORD_SOUND_REGISTER => sound::register,
        proto::ORD_SOUND_WAIT => sound::wait,
        proto::ORD_WLAN_REGISTER => wlan::register,
        proto::ORD_WLAN_WAIT => wlan::wait,
        proto::ORD_DISPLAY_WAIT => display::wait,
        proto::ORD_DISPLAY_CALL => display::call,
        _ => return None,
    })
}

/// The driver that calls.
fn caller(c: &Ctx) -> Result<Arc<Driver>, u32> {
    if !c.is64 {
        return Err(err::ACCESS_DENIED);
    }
    by_pid(c.process.pid).ok_or(err::ACCESS_DENIED)
}

macro_rules! driver {
    ($c:expr) => {
        match caller($c) {
            Ok(d) => d,
            Err(e) => return e,
        }
    };
}

// (After the macro, which it uses.)
pub mod display;
mod net;
mod parport;
pub mod choice;
mod sound;
pub mod usb;
mod wlan;

fn attach(c: &mut Ctx) -> u32 {
    // The process may be here before it is in the list.
    drop(STARTING.lock());
    let d = driver!(c);
    let (version, exports, count, out, cb) = (c.arg(0), c.uptr(1), c.arg(2) as usize, c.uptr(3), c.arg(4) as usize);
    if version != proto::VERSION || count != rs2_ddk::EXPORT_NAMES.len() || cb != size_of::<Info>() {
        crate::println!("drvproc: {HOST_PATH} is not this kernel's");
        return err::INVALID_PARAMETER;
    }
    let Some(raw) = c.uread_vec(exports, count as u32 * 8) else { return err::INVALID_ADDRESS };
    if d.attached.swap(true, Ordering::SeqCst) {
        return err::ACCESS_DENIED;
    }
    let addr = |name: &str| {
        let i = rs2_ddk::EXPORT_NAMES.iter().position(|n| *n == name)?;
        Some(u64::from_le_bytes(raw[i * 8..i * 8 + 8].try_into().ok()?))
    };
    let place = |size: u64| c.space().place64(size, Kind64::Fixed).map_err(|_| "no room in the process");
    let b = match crate::kmod::build(&d.file, &d.spec.data, place, addr) {
        Ok(b) => b,
        Err(e) => {
            // `build` names the file itself.
            crate::println!("drvproc: {e}");
            *d.why.lock() = String::from(e.strip_prefix(&*d.file).and_then(|e| e.strip_prefix(": ")).unwrap_or(&e));
            return ERROR_GEN_FAILURE;
        }
    };
    for (i, &frame) in b.frames.iter().enumerate() {
        let prot = pag::READ | if b.write[i] { pag::WRITE } else { 0 } | if b.exec[i] { pag::EXECUTE } else { 0 };
        if !c.space().install64(b.base, i as u64, frame, prot, 0) {
            b.frames[i..].iter().for_each(|&f| phys::free(f));
            return err::NOT_ENOUGH_MEMORY;
        }
    }
    *d.image.lock() = (b.base, b.size);
    d.grant_ports();
    c.process.load_ports();
    d.signed.store(b.signed, Ordering::Relaxed);
    let mut info: Info = proto::zeroed();
    info.module = b.base + b.desc;
    info.image = b.base;
    info.image_size = b.size;
    info.tsc_per_ms = crate::rtc::tsc_per_ms();
    let args = crate::api::os2_bytes(&d.spec.args);
    let n = args.len().min(proto::ARGS_MAX);
    info.args[..n].copy_from_slice(&args[..n]);
    info.args_len = n as u32;
    let line = crate::boot_info().cmdline().as_bytes();
    let n = line.len().min(proto::CMDLINE_MAX);
    info.cmdline[..n].copy_from_slice(&line[..n]);
    info.cmdline_len = line.len() as u32;
    if !c.uwrite(out, bytes_of(&info)) {
        return err::INVALID_ADDRESS;
    }
    crate::println!(
        "drvproc: {}, DDK {}.{}, {}, at {:#x} in process {}, {} KB",
        d.file,
        b.version.0,
        b.version.1,
        crate::kmod::sig_label(b.signed),
        b.base,
        c.process.pid,
        b.size / 1024
    );
    0
}

fn ready(c: &mut Ctx) -> u32 {
    let d = driver!(c);
    let code = c.arg(0);
    let mut f: Facts = proto::zeroed();
    if !c.uread(c.uptr(1), bytes_of_mut(&mut f)) {
        return err::INVALID_ADDRESS;
    }
    let name: String = f.name[..(f.name_len as usize).min(f.name.len())].iter().filter(|b| (0x20..0x7f).contains(*b)).map(|&b| b as char).collect();
    if !name.is_empty() {
        *d.name.lock() = name;
    }
    *d.ids.lock() = f.pci[..(f.pci_count as usize).min(proto::PCI_MAX)].to_vec();
    d.can_exit.store(f.can_exit != 0, Ordering::Relaxed);
    {
        let mut s = d.state.lock();
        if *s != State::Starting {
            return err::INVALID_PARAMETER;
        }
        *s = if code == 0 { State::Running } else { State::Failed(code) };
        d.ran.store(code == 0, Ordering::SeqCst);
    }
    d.changed.wake_all();
    0
}

fn serve(c: &mut Ctx) -> u32 {
    let d = driver!(c);
    let (reply, data, req, buf, cap) = (c.uptr(0), c.uptr(1), c.uptr(2), c.uptr(3), c.arg64(4));
    if reply != 0 {
        let mut r = Reply::default();
        if !c.uread(reply, bytes_of_mut(&mut r)) {
            return err::INVALID_ADDRESS;
        }
        let call = {
            let mut l = d.calls.lock();
            l.running.iter().position(|x| x.req.id == r.id).map(|i| l.running.swap_remove(i))
        };
        let Some(call) = call else { return err::INVALID_PARAMETER };
        if call.req.op == proto::OP_INPUT_AUX {
            d.aux.store(r.status, Ordering::Relaxed);
            if r.status & rs2_ddk::AUX_TAKEN != 0 {
                d.aux_events.store(crate::irq::uptime_ms(), Ordering::Relaxed);
            }
        }
        // More than was asked for, or data that is not there: an error, as
        // if the driver had said so.
        let good = if r.output > call.req.output {
            None
        } else if r.output == 0 {
            Some(Vec::new())
        } else {
            c.uread_vec(data, r.output)
        };
        call.finish(Some(match good {
            Some(data) => Answer { status: r.status, vals: r.vals, data },
            None => {
                crate::println!("drvproc: {}: a bad answer to request {}", d.file, call.req.op);
                Answer { status: ERROR_GEN_FAILURE, vals: [0; 2], data: Vec::new() }
            }
        }));
    }
    let mut next = None;
    let mut large = None;
    d.work.wait_until(None, || {
        let mut l = d.calls.lock();
        match l.queued.front() {
            None => false,
            Some(x) if x.input.len() as u64 > cap => {
                large = Some(x.req);
                true
            }
            Some(_) => {
                let x = l.queued.pop_front().unwrap();
                l.running.push(x.clone());
                next = Some(x);
                true
            }
        }
    });
    if let Some(r) = large {
        if !c.uwrite(req, bytes_of(&r)) {
            return err::INVALID_ADDRESS;
        }
        // Whoever waits is to look too: this thread may be a while.
        d.work.wake_one();
        return proto::MORE_DATA;
    }
    let Some(call) = next else { return ERROR_INTERRUPT };
    c.process.load_ports();
    if !c.uwrite(req, bytes_of(&call.req)) || (!call.input.is_empty() && !c.uwrite(buf, &call.input)) {
        d.calls.lock().running.retain(|x| !Arc::ptr_eq(x, &call));
        call.finish(Some(Answer { status: ERROR_GEN_FAILURE, vals: [0; 2], data: Vec::new() }));
        return err::INVALID_ADDRESS;
    }
    0
}

/// Text of a driver's, for the log.
fn text(c: &Ctx) -> Option<String> {
    let b = c.uread_vec(c.uptr(0), c.arg(1).min(4096))?;
    Some(String::from_utf8_lossy(&b).into_owned())
}

fn log(c: &mut Ctx) -> u32 {
    let _ = driver!(c);
    let Some(t) = text(c) else { return err::INVALID_ADDRESS };
    if c.arg(2) == proto::LOG_WLAN {
        crate::net::wlan::log(t);
    } else {
        crate::print!("{t}");
    }
    0
}

fn panicked(c: &mut Ctx) -> u32 {
    let d = driver!(c);
    d.end(&alloc::format!("panic: {}", text(c).unwrap_or_default()));
    0
}

fn dma_alloc(c: &mut Ctx) -> u32 {
    let d = driver!(c);
    let (bytes, limit, out) = (c.arg64(0), c.arg64(1), c.uptr(2));
    let size = bytes.max(1).checked_next_multiple_of(PAGE).filter(|&s| s <= DMA_MAX);
    let Some(size) = size.filter(|s| d.dma.lock().iter().map(|x| x.1).sum::<u64>() + s <= DMA_MAX) else {
        crate::println!("drvproc: {}: {bytes} bytes of DMA memory refused (at most {} MB)", d.file, DMA_MAX >> 20);
        return err::NOT_ENOUGH_MEMORY;
    };
    // The framebuffer of the driver before it, if that is what it is for.
    if let Some((phys, size)) = display::take_kept(&d.file, size, limit) {
        return match dma_give(c, &d, phys, size, out) {
            Ok(()) => 0,
            Err(e) => {
                display::put_kept(&d.file, phys, size);
                e
            }
        };
    }
    let Some(phys) = phys::alloc_contig(size / PAGE, limit) else { return err::NOT_ENOUGH_MEMORY };
    match dma_give(c, &d, phys, size, out) {
        Ok(()) => 0,
        Err(e) => {
            (0..size / PAGE).for_each(|i| phys::free(phys + i * PAGE));
            e
        }
    }
}

/// Map DMA memory into the driver's process, which has it from then on. An
/// error: it is still the caller's.
fn dma_give(c: &mut Ctx, d: &Driver, phys: u64, size: u64, out: u64) -> Result<(), u32> {
    let at = c.space().place64(size, Kind64::Fixed).map_err(|_| err::NOT_ENOUGH_MEMORY)?;
    let take_back = |c: &mut Ctx| {
        let mut sp = c.space();
        sp.disown64(at);
        let _ = sp.release64(at);
        Err(err::NOT_ENOUGH_MEMORY)
    };
    for i in 0..size / PAGE {
        if !c.space().install64(at, i, phys + i * PAGE, pag::READ | pag::WRITE, 0) {
            return take_back(c);
        }
    }
    {
        let mut m = d.domain.lock();
        if let Some(m) = m.as_mut()
            && !m.map(phys, size)
        {
            return take_back(c);
        }
        d.dma.lock().push((phys, size, at));
    }
    let mut b = [0u8; 16];
    b[..8].copy_from_slice(&phys.to_le_bytes());
    b[8..].copy_from_slice(&at.to_le_bytes());
    // (A bad address is the driver's loss: the memory goes with it.)
    c.uwrite(out, &b);
    Ok(())
}

fn dma_free(c: &mut Ctx) -> u32 {
    let d = driver!(c);
    let at = c.arg64(0);
    {
        let mut m = d.domain.lock();
        let (phys, size, _) = {
            let mut l = d.dma.lock();
            let Some(i) = l.iter().position(|x| x.2 == at) else { return err::INVALID_ADDRESS };
            if d.sound.lock().as_ref().is_some_and(|s| s.uses(at)) {
                crate::println!("drvproc: {}: the mixer uses the DMA memory at {at:#x}; not freed", d.file);
                return err::ACCESS_DENIED;
            }
            l.swap_remove(i)
        };
        if let Some(m) = m.as_mut() {
            m.unmap(phys, size);
        }
        if display::shown(phys, size) {
            c.space().disown64(at);
            display::put_kept(&d.file, phys, size);
        }
    }
    let r = c.space().release64(at);
    r.map_or_else(|e| e.code(), |()| 0)
}

fn mmio_map(c: &mut Ctx) -> u32 {
    let d = driver!(c);
    let (phys, size, out) = (c.arg64(0), c.arg64(1), c.uptr(2));
    let owner = phys.checked_add(size).filter(|_| size != 0).and_then(|end| {
        let l = d.functions.lock();
        let f = l.iter().find(|f| f.bars.iter().any(|&(b, n)| phys >= b && end <= b + n))?;
        Some((proto::bdf(f.dev.bus, f.dev.dev, f.dev.func), end, f.hidden))
    });
    let Some((bdf, end, hidden)) = owner else {
        crate::println!("drvproc: {}: device memory {phys:#x} ({size:#x} bytes) is not its device's; refused", d.file);
        return err::ACCESS_DENIED;
    };
    let start = phys & !(PAGE - 1);
    let len = end.next_multiple_of(PAGE) - start;
    let known = d.mapped.lock().iter().find(|m| m.phys <= start && start + len <= m.phys + m.size).map(|m| m.base + (start - m.phys));
    let base = match known {
        Some(b) => b,
        None => {
            let Ok(b) = c.space().place64(len, Kind64::Foreign) else { return err::NOT_ENOUGH_MEMORY };
            for i in 0..len / PAGE {
                // Left out: an access there ends the driver.
                if (hidden.0..hidden.1).contains(&(start + i * PAGE)) {
                    continue;
                }
                if !c.space().install64(b, i, start + i * PAGE, pag::READ | pag::WRITE, NO_CACHE | WRITE_THROUGH) {
                    let _ = c.space().release64(b);
                    return err::NOT_ENOUGH_MEMORY;
                }
            }
            d.mapped.lock().push(Mapped { phys: start, size: len, base: b, bdf });
            b
        }
    };
    if c.uwrite(out, &(base + (phys - start)).to_le_bytes()) { 0 } else { err::INVALID_ADDRESS }
}

/// Configuration space may be read, any function's.
fn pci_read(c: &mut Ctx) -> u32 {
    let _ = driver!(c);
    let (b, off, out) = (c.arg(0), c.arg(1), c.uptr(2));
    let v = pci::read32((b >> 16) as u8, (b >> 8) as u8 & 31, b as u8 & 7, off as u8 & 0xfc);
    if c.uwrite_u32(out, v) { 0 } else { err::INVALID_ADDRESS }
}

/// Its own functions' configuration space may be written, except where the
/// device's memory lies (but putting the value back that is there, after a
/// reset, is fine) and where it sends its interrupts.
fn pci_write(c: &mut Ctx) -> u32 {
    let d = driver!(c);
    let (b, off, v) = (c.arg(0), c.arg(1) as u8 & 0xfc, c.arg(2));
    let refused = |why: &str| {
        crate::println!("drvproc: {}: write of {v:#x} to configuration register {off:#x} of {b:#08x} refused: {why}", d.file);
        err::ACCESS_DENIED
    };
    let Some(f) = d.owns(b) else { return refused("not its function") };
    if (0x10..0x28).contains(&off) || off == 0x30 {
        if f.read(off) == v {
            return 0;
        }
        // It was there before the driver (one that wakes its device, or
        // resets it, puts it back).
        if d.functions.lock().iter().any(|x| same(&x.dev, b) && x.saved.header[off as usize / 4] == v) {
            f.write(off, v);
            return 0;
        }
        return refused("a base address");
    }
    for (id, len) in [(CAP_MSI, 24u8), (CAP_MSIX, 12)] {
        if f.find_cap(id).is_some_and(|cap| off >= cap && off < cap.saturating_add(len)) && f.read(off) != v {
            return refused("the interrupt's address");
        }
    }
    f.write(off, v);
    0
}

fn irq_setup(c: &mut Ctx) -> u32 {
    let d = driver!(c);
    let (b, want, out) = (c.arg(0), c.arg(1), c.uptr(2));
    let Some(f) = d.owns(b) else { return err::ACCESS_DENIED };
    let make = |gsi| Irq::new(b, gsi, None);
    let mut got = None;
    if want & (rs2_ddk::IRQ_WANT_MSIX | rs2_ddk::IRQ_WANT_MSI) != 0 {
        let i = make(None);
        if let Some((v, kind)) = crate::msi::setup(&f, want & rs2_ddk::IRQ_WANT_MSIX != 0, irq_handler, Arc::as_ptr(&i) as usize) {
            i.vector.store(v as u32, Ordering::SeqCst);
            got = Some((i, if kind == "MSI-X" { rs2_ddk::IRQ_MSIX } else { rs2_ddk::IRQ_MSI }, v as u32));
        }
    }
    if got.is_none()
        && want & rs2_ddk::IRQ_WANT_INTX != 0
        && let Some(gsi) = crate::msi::route_intx(&f)
    {
        let i = make(Some(gsi));
        if crate::msi::setup_intx(&f, irq_handler, Arc::as_ptr(&i) as usize).is_some() {
            got = Some((i, rs2_ddk::IRQ_INTX, gsi));
        }
    }
    let Some((i, kind, number)) = got else { return err::NOT_SUPPORTED };
    let id = i.id;
    d.irqs.lock().push(i);
    let mut o = [0u8; 12];
    for (k, v) in [id, kind, number].iter().enumerate() {
        o[k * 4..k * 4 + 4].copy_from_slice(&v.to_le_bytes());
    }
    if c.uwrite(out, &o) { 0 } else { err::INVALID_ADDRESS }
}

/// No function's: not one that [`Driver::owns`].
const NO_BDF: u32 = u32::MAX;

fn isa_irq(c: &mut Ctx) -> u32 {
    let d = driver!(c);
    let (level, out) = (c.arg(0), c.uptr(1));
    if !d.fixed.levels.iter().any(|&l| l as u32 == level) {
        crate::println!("drvproc: {}: ISA interrupt {level} is not its device's; refused", d.file);
        return err::ACCESS_DENIED;
    }
    let i = Irq::new(NO_BDF, None, Some(level as u8));
    if !crate::ddk::isa_irq_add(level as u8, isa_handler, Arc::as_ptr(&i) as usize, d.gate.clone()) {
        return err::NOT_SUPPORTED;
    }
    let id = i.id;
    d.irqs.lock().push(i);
    if c.uwrite_u32(out, id) { 0 } else { err::INVALID_ADDRESS }
}

fn acpi_device(c: &mut Ctx) -> u32 {
    let _ = driver!(c);
    let Some(hid) = c.uread_vec(c.uptr(0), c.arg(1).min(16)) else { return err::INVALID_ADDRESS };
    let Some(a) = crate::ddk::acpi_device(&String::from_utf8_lossy(&hid), c.arg(2)) else { return err::FILE_NOT_FOUND };
    if c.uwrite(c.uptr(3), bytes_of(&a)) { 0 } else { err::INVALID_ADDRESS }
}

fn irq_wait(c: &mut Ctx) -> u32 {
    let d = driver!(c);
    let (id, kick) = (c.arg(0), c.arg(1));
    let Some(i) = d.irqs.lock().iter().find(|i| i.id == id).cloned() else { return err::INVALID_PARAMETER };
    i.unmask();
    if kick != 0 && net::pass(&d) {
        return proto::IRQ_SEND;
    }
    let mut open = true;
    let woke = i.wait.wait_until(None, || {
        open = i.open.load(Ordering::SeqCst);
        !open || i.pending.swap(0, Ordering::SeqCst) != 0
    });
    match (open, woke) {
        // Given back: the probe of its function declined.
        (false, _) => err::INVALID_PARAMETER,
        (_, true) => 0,
        _ => ERROR_INTERRUPT,
    }
}

fn register(c: &mut Ctx) -> u32 {
    let d = driver!(c);
    let (class, object, name, len) = (c.arg(0), c.arg64(1), c.uptr(2), c.arg(3));
    match class {
        proto::CLASS_CHAR => {
            let Some(name) = c.uread_vec(name, len.min(64)) else { return err::INVALID_ADDRESS };
            let name = String::from_utf8_lossy(&name).into_owned();
            if crate::ddk::chardev::register_process(&name, object, d) { 0 } else { err::ACCESS_DENIED }
        }
        proto::CLASS_ENTROPY => {
            crate::ddk::entropy::register_process(object, d);
            0
        }
        // ([`start`] sees to it when the functions have been offered: the
        // ports are looked for once.)
        proto::CLASS_PARPORT => {
            *d.parport.lock() = Some(object);
            0
        }
        proto::CLASS_USB => usb::register(d, object),
        // ([`start`] tells of it: that asks the driver.)
        proto::CLASS_DISPLAY => {
            d.screen.open(len as usize);
            if !d.gate.is_open() || !crate::ddk::display::register_process(object, d.clone(), len as usize & proto::DISPLAY_HAS_UPDATE != 0) {
                d.screen.close();
                return err::ACCESS_DENIED;
            }
            d.display.store(true, Ordering::SeqCst);
            0
        }
        _ => err::NOT_SUPPORTED,
    }
}

fn query(c: &mut Ctx) -> u32 {
    let _ = driver!(c);
    let mut b = [0u8; 24];
    b[..8].copy_from_slice(&crate::irq::uptime_ms().to_le_bytes());
    b[8..16].copy_from_slice(&phys::free_count().to_le_bytes());
    b[16] = crate::audio::taken() as u8;
    if c.uwrite(c.uptr(0), &b) { 0 } else { err::INVALID_ADDRESS }
}

// ---------------------------------------------------------------------
// Character devices (ddk/chardev.rs asks these).

impl Driver {
    pub fn char_open(&self, object: u64) -> u32 {
        self.call(proto::OP_CHAR_OPEN, object, [0; 4], &[], 0, None).map_or(err::FILE_NOT_FOUND, |a| a.status)
    }

    pub fn char_ioctl(&self, object: u64, category: u32, function: u32, params: &mut [u8], data: &mut [u8]) -> (u32, usize, usize) {
        let mut both = Vec::with_capacity(params.len() + data.len());
        both.extend_from_slice(params);
        both.extend_from_slice(data);
        let args = [category as u64, function as u64, params.len() as u64, data.len() as u64];
        let Some(a) = self.call(proto::OP_CHAR_IOCTL, object, args, &both, both.len(), None) else {
            return (err::INVALID_HANDLE, 0, 0);
        };
        let (p, n) = (a.vals[0] as usize, a.vals[1] as usize);
        if p > params.len() || n > data.len() || p + n != a.data.len() {
            return (if a.status != 0 { a.status } else { ERROR_GEN_FAILURE }, 0, 0);
        }
        params[..p].copy_from_slice(&a.data[..p]);
        data[..n].copy_from_slice(&a.data[p..]);
        (a.status, p, n)
    }

    pub fn char_read(&self, object: u64, len: usize) -> (u32, Vec<u8>) {
        match self.call(proto::OP_CHAR_READ, object, [len as u64, 0, 0, 0], &[], len, None) {
            Some(a) => (a.status, a.data),
            None => (err::INVALID_HANDLE, Vec::new()),
        }
    }

    pub fn char_write(&self, object: u64, data: &[u8]) -> (u32, usize) {
        match self.call(proto::OP_CHAR_WRITE, object, [0; 4], data, 0, None) {
            Some(a) => (a.status, (a.vals[0] as usize).min(data.len())),
            None => (err::INVALID_HANDLE, 0),
        }
    }

    pub fn char_cancel(&self, object: u64) {
        let _ = self.call(proto::OP_CHAR_CANCEL, object, [0; 4], &[], 0, Some(CANCEL_MS));
    }
}

// ---------------------------------------------------------------------
// Input devices (ddk.rs asks these, from interrupts too: nobody waits).

fn input_register(c: &mut Ctx) -> u32 {
    let d = driver!(c);
    let (object, kinds, out) = (c.arg64(0), c.arg(1), c.uptr(2));
    if !d.gate.is_open() {
        return err::ACCESS_DENIED;
    }
    let h = crate::ddk::input_register_process(kinds, kinds & proto::INPUT_AUX != 0, object, d);
    if c.uwrite_u32(out, h) { 0 } else { err::INVALID_ADDRESS }
}

fn input_event(c: &mut Ctx) -> u32 {
    let d = driver!(c);
    let mut e = proto::InputEvent::default();
    if !c.uread(c.uptr(1), bytes_of_mut(&mut e)) {
        return err::INVALID_ADDRESS;
    }
    if crate::ddk::input_event(&d, c.arg(0), &e) { 0 } else { err::INVALID_PARAMETER }
}

/// How long after events of an absolute pointer the PS/2 mouse's packets
/// are taken for its signals, in ms.
const AUX_MS: u64 = 250;

impl Driver {
    /// Ask for something without waiting for it. If the same is queued
    /// still, it is asked once, with the newer arguments.
    fn post(&self, op: u32, object: u64, args: [u64; 4]) {
        {
            let mut c = self.calls.lock();
            if c.closed {
                return;
            }
            let req = Request { id: NEXT_CALL.fetch_add(1, Ordering::Relaxed), object, args, op, ..Request::default() };
            let call = Arc::new(Call { req, input: Vec::new(), done: SpinLock::new(None), wait: WaitQueue::new() });
            match c.queued.iter_mut().find(|q| q.req.op == op && q.req.object == object) {
                Some(q) => *q = call,
                None => c.queued.push_back(call),
            }
        }
        self.work.wake_one();
    }

    pub fn input_leds(&self, object: u64, leds: u8) {
        self.post(proto::OP_INPUT_LEDS, object, [leds as u64, 0, 0, 0]);
    }

    pub fn input_aux_ready(&self, object: u64) {
        self.post(proto::OP_INPUT_AUX_READY, object, [0; 4]);
    }

    /// A PS/2 mouse interrupt: the driver looks at its device soon. Whether
    /// this one was for events of its is not known yet, so those that
    /// follow events closely are taken to be (what else comes then is a
    /// packet that only signals, and moves by a pixel at most).
    pub fn input_aux_interrupt(&self, object: u64) -> u32 {
        self.post(proto::OP_INPUT_AUX, object, [0; 4]);
        let last = self.aux.load(Ordering::Relaxed) & 7;
        let at = self.aux_events.load(Ordering::Relaxed);
        if at != 0 && crate::irq::uptime_ms() - at < AUX_MS { last | rs2_ddk::AUX_TAKEN } else { last }
    }
}

// ---------------------------------------------------------------------
// Entropy (ddk/entropy.rs asks this).

impl Driver {
    /// Random bytes for `buf`: how many it gave.
    pub fn entropy_fill(&self, object: u64, buf: &mut [u8]) -> usize {
        let want = buf.len().min(PAGE as usize);
        let Some(a) = self.call(proto::OP_ENTROPY_FILL, object, [0; 4], &[], want, Some(ENTROPY_MS)) else { return 0 };
        let n = a.data.len().min(want);
        buf[..n].copy_from_slice(&a.data[..n]);
        n
    }
}
