//! Modules that run in a process of their own, in ring 3
//! (docs/DRIVER-PROCESSES.md).
//!
//! `KMOD LOAD /P FILE` starts `C:\RS2\DRVHOST.EXE` for a `.KMD`. DRVHOST has
//! the `ddk_*` functions; the kernel checks the file, builds its image with
//! those as its imports and maps it into the process ([`attach`]). From
//! then on:
//!
//! - what the driver asks of the kernel are RS2API calls 810-823
//!   (`rs2_ddk::process`), checked against what the [`Driver`] was given:
//!   its PCI functions, their registers and interrupts, its DMA memory;
//! - what the kernel asks of the driver are requests ([`Driver::call`]) that
//!   one of the process's threads fetches with [`serve`]. The kernel copies
//!   the data to and from the driver's memory once and checks the copy;
//! - when the process ends, for whatever reason, [`process_ended`] stops the
//!   device before the memory it may still write to is freed, and takes the
//!   driver's objects out of the kernel.
//!
//! Nothing of the process is ever swapped out (`AddressSpace::pinned`).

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

/// A PCI function given to a driver, and its memory BARs (address, size).
struct Function {
    dev: pci::Device,
    bars: Vec<(u64, u64)>,
}

/// Device memory mapped into the process.
struct Mapped {
    phys: u64,
    size: u64,
    base: u64,
    /// The function it belongs to.
    bdf: u32,
}

/// An interrupt of a driver process. Never freed: its vector stays
/// assigned, as an unloaded module's does.
struct Irq {
    id: u32,
    /// The IOAPIC input of an INTx interrupt: masked from the interrupt
    /// until the driver has handled it.
    gsi: Option<u32>,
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

impl Irq {
    fn unmask(&self) {
        if let Some(gsi) = self.gsi
            && self.masked.swap(false, Ordering::SeqCst)
        {
            crate::msi::mask_intx(gsi, false);
        }
    }

    fn close(&'static self) {
        self.open.store(false, Ordering::SeqCst);
        if self.gsi.is_some() {
            crate::msi::remove_intx(irq_handler, self as *const Irq as usize);
        }
        self.unmask();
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

/// A module in a process of its own.
pub struct Driver {
    /// "DDKTEST.KMD".
    pub file: String,
    args: String,
    pid: AtomicU32,
    /// Its objects in the kernel are recognised by its gate's id, as a
    /// module's in the kernel are.
    pub gate: Arc<Gate>,
    /// The file, until it is attached.
    data: SpinLock<Option<Arc<[u8]>>>,
    state: SpinLock<State>,
    changed: WaitQueue,
    /// Why it ended, if it said so.
    why: SpinLock<String>,
    name: SpinLock<String>,
    ids: SpinLock<Vec<PciMatch>>,
    can_exit: AtomicBool,
    signed: AtomicBool,
    /// The image in the process: address and size.
    image: SpinLock<(u64, u64)>,
    calls: SpinLock<Calls>,
    work: WaitQueue,
    functions: SpinLock<Vec<Function>>,
    mapped: SpinLock<Vec<Mapped>>,
    /// DMA memory: physical address, bytes, address in the process.
    dma: SpinLock<Vec<(u64, u64, u64)>>,
    irqs: SpinLock<Vec<&'static Irq>>,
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

/// Whether the module `file` runs in a process.
pub fn runs(file: &str) -> bool {
    by_file(file).is_some()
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
        s += &alloc::format!("{}\t{}\t{base:#x}\t{}\t{}\n", d.file, *d.name.lock(), size / 1024, flags.join(","));
    }
    s
}

/// KMOD LOAD /P: run the module file `path` in a process of its own, then
/// offer it the PCI functions without a driver. Returns the module's name.
pub fn load_path(path: &str, args: &str) -> Result<String, String> {
    let file = path.rsplit(['\\', '/', ':']).next().unwrap_or(path).to_ascii_uppercase();
    let fail = |why: &str| Err(alloc::format!("{file}: {why}"));
    let data = crate::fs::read_file(path).ok_or_else(|| alloc::format!("{path} not found"))?;
    let d = {
        let _g = STARTING.lock();
        if runs(&file) || crate::kmod::LOADED.lock().iter().any(|m| m.file.eq_ignore_ascii_case(&file)) {
            return fail("already loaded");
        }
        let d = Arc::new(Driver {
            file: file.clone(),
            args: String::from(args),
            pid: AtomicU32::new(0),
            gate: Gate::new(),
            data: SpinLock::new(Some(data)),
            state: SpinLock::new(State::Starting),
            changed: WaitQueue::new(),
            why: SpinLock::new(String::new()),
            name: SpinLock::new(file.clone()),
            ids: SpinLock::new(Vec::new()),
            can_exit: AtomicBool::new(false),
            signed: AtomicBool::new(false),
            image: SpinLock::new((0, 0)),
            calls: SpinLock::new(Calls::default()),
            work: WaitQueue::new(),
            functions: SpinLock::new(Vec::new()),
            mapped: SpinLock::new(Vec::new()),
            dma: SpinLock::new(Vec::new()),
            irqs: SpinLock::new(Vec::new()),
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
        .map_err(|e| alloc::format!("{file}: cannot start {HOST_PATH}: error {e}"))?;
        p.space.lock().pinned = true;
        p.background.store(true, Ordering::Relaxed);
        d.pid.store(p.pid, Ordering::Relaxed);
        DRIVERS.lock().push(d.clone());
        d
    };
    let deadline = crate::irq::ticks() + START_MS * crate::irq::HZ / 1000;
    d.changed.wait_uninterruptible_until(deadline, || *d.state.lock() != State::Starting);
    let s = *d.state.lock();
    match s {
        State::Running => {}
        State::Failed(code) => {
            d.end("");
            return fail(&alloc::format!("initialisation failed ({code})"));
        }
        State::Starting => {
            d.end("its init does not return");
            return fail("its init does not return; ended");
        }
        State::Unloading | State::Ended => {
            let why = d.why.lock().clone();
            return fail(if why.is_empty() { "ended while starting (see the log)" } else { &why });
        }
    }
    crate::drivers::offer_to_process(PciModule { file: file.clone(), ids: leak_ids(&d), probe: Probe::Process(d.clone()) });
    let name = d.name.lock().clone();
    Ok(name)
}

/// The registry's match tables are `'static` (a module's own); a process's
/// is a copy of a few bytes, kept.
fn leak_ids(d: &Driver) -> &'static [PciMatch] {
    d.ids.lock().clone().leak()
}

/// Unload the module `file`.
pub fn unload(file: &str) -> Result<(), String> {
    let fail = |why: &str| Err(alloc::format!("{file}: {why}"));
    let Some(d) = by_file(file) else { return fail("not loaded") };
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
    crate::ddk::detach_owner(d.gate.id);
    d.gate.close();
    if !d.gate.drain() {
        crate::println!("drvproc: {file}: calls into it do not finish");
    }
    let clean = d.call(proto::OP_EXIT, 0, [0; 4], &[], 0, Some(EXIT_MS)).is_some_and(|a| a.status == 0);
    if !clean {
        crate::println!("drvproc: {file}: did not unload by itself; ended");
    }
    d.end("");
    let deadline = crate::irq::ticks() + EXIT_MS * crate::irq::HZ / 1000;
    if !d.changed.wait_uninterruptible_until(deadline, || *d.state.lock() == State::Ended) {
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
    // Nothing more is asked of it, and nobody waits for it.
    d.gate.close();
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
    // Its devices stop.
    let mut stopped = true;
    let functions = core::mem::take(&mut *d.functions.lock());
    for f in &functions {
        stopped &= stop_function(&f.dev);
    }
    for i in core::mem::take(&mut *d.irqs.lock()) {
        i.close();
    }
    if !stopped {
        // It may still write to that memory: kept for good.
        let dma = core::mem::take(&mut *d.dma.lock());
        let mut sp = p.space.lock();
        for (phys, bytes, at) in dma {
            sp.disown64(at);
            crate::println!("drvproc: {}: {bytes} bytes of DMA memory at {phys:#x} kept (the device did not stop)", d.file);
        }
    }
    crate::ddk::detach_owner(d.gate.id);
    crate::drivers::registry::release(&d.file);
    let was = core::mem::replace(&mut *d.state.lock(), State::Ended);
    DRIVERS.lock().retain(|x| !Arc::ptr_eq(x, &d));
    crate::println!("drvproc: {} {} (process {})", d.file, if was == State::Unloading { "unloaded" } else { "ended" }, p.pid);
    d.changed.wake_all();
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
    const MASTER: u32 = 1 << 2;
    const NO_INTX: u32 = 1 << 10;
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

const CAP_MSI: u8 = 0x05;
const CAP_EXPRESS: u8 = 0x10;
const CAP_MSIX: u8 = 0x11;

/// The memory BARs of a function no driver runs: (address, size). Decoding
/// is off while they are sized.
fn memory_bars(f: &pci::Device) -> Vec<(u64, u64)> {
    let cmd = f.read(4) & 0xffff;
    f.write(4, cmd & !3);
    let mut v = Vec::new();
    // Only an ordinary function has six.
    let count = if (f.read(0x0c) >> 16) & 0x7f == 0 { 6u8 } else { 2 };
    let mut n = 0;
    while n < count {
        let off = 0x10 + n * 4;
        let lo = f.read(off);
        n += 1;
        if lo & 1 != 0 {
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
    v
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
        self.calls.lock().queued.retain(|c| !Arc::ptr_eq(c, &call));
        if let Some(ms) = limit {
            self.end(&alloc::format!("no answer to request {op} within {ms} ms"));
            return None;
        }
        Some(Answer { status: ERROR_INTERRUPT, vals: [0; 2], data: Vec::new() })
    }

    /// Offer it a PCI function. It may use the function from here on, if it
    /// takes it.
    pub fn probe(&self, f: &pci::Device, pd: &PciDevice) -> bool {
        self.functions.lock().push(Function { dev: *f, bars: memory_bars(f) });
        let raw = unsafe { core::slice::from_raw_parts(pd as *const PciDevice as *const u8, size_of::<PciDevice>()) };
        let taken = self.call(proto::OP_PROBE, 0, [0; 4], raw, 0, Some(PROBE_MS)).is_some_and(|a| a.status == rs2_ddk::PROBE_TAKEN as u32);
        if !taken {
            let bdf = proto::bdf(f.bus, f.dev, f.func);
            self.functions.lock().retain(|x| !same(&x.dev, bdf));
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
        }
        taken
    }

    fn owns(&self, bdf: u32) -> Option<pci::Device> {
        self.functions.lock().iter().find(|f| same(&f.dev, bdf)).map(|f| f.dev)
    }
}

/// ERROR_INTERRUPT.
const ERROR_INTERRUPT: u32 = 95;

// ---------------------------------------------------------------------
// RS2API 810-823: what DRVHOST calls.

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
    let Some(data) = d.data.lock().take() else { return err::ACCESS_DENIED };
    let addr = |name: &str| {
        let i = rs2_ddk::EXPORT_NAMES.iter().position(|n| *n == name)?;
        Some(u64::from_le_bytes(raw[i * 8..i * 8 + 8].try_into().ok()?))
    };
    let place = |size: u64| c.space().place64(size, Kind64::Fixed).map_err(|_| "no room in the process");
    let b = match crate::kmod::build(&d.file, &data, place, addr) {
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
    d.signed.store(b.signed, Ordering::Relaxed);
    let mut info: Info = proto::zeroed();
    info.module = b.base + b.desc;
    info.image = b.base;
    info.image_size = b.size;
    info.tsc_per_ms = crate::rtc::tsc_per_ms();
    let args = crate::api::os2_bytes(&d.args);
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
    crate::print!("{t}");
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
    let pages = size / PAGE;
    let Some(phys) = phys::alloc_contig(pages, limit) else { return err::NOT_ENOUGH_MEMORY };
    let Ok(at) = c.space().place64(size, Kind64::Fixed) else {
        (0..pages).for_each(|i| phys::free(phys + i * PAGE));
        return err::NOT_ENOUGH_MEMORY;
    };
    for i in 0..pages {
        if !c.space().install64(at, i, phys + i * PAGE, pag::READ | pag::WRITE, 0) {
            let _ = c.space().release64(at);
            (i..pages).for_each(|i| phys::free(phys + i * PAGE));
            return err::NOT_ENOUGH_MEMORY;
        }
    }
    d.dma.lock().push((phys, size, at));
    let mut b = [0u8; 16];
    b[..8].copy_from_slice(&phys.to_le_bytes());
    b[8..].copy_from_slice(&at.to_le_bytes());
    if c.uwrite(out, &b) { 0 } else { err::INVALID_ADDRESS }
}

fn dma_free(c: &mut Ctx) -> u32 {
    let d = driver!(c);
    let at = c.arg64(0);
    {
        let mut l = d.dma.lock();
        let Some(i) = l.iter().position(|x| x.2 == at) else { return err::INVALID_ADDRESS };
        l.swap_remove(i);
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
        Some((proto::bdf(f.dev.bus, f.dev.dev, f.dev.func), end))
    });
    let Some((bdf, end)) = owner else {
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
    let make = |gsi| -> &'static mut Irq {
        alloc::boxed::Box::leak(alloc::boxed::Box::new(Irq {
            id: NEXT_IRQ.fetch_add(1, Ordering::Relaxed),
            gsi,
            open: AtomicBool::new(true),
            masked: AtomicBool::new(false),
            pending: AtomicU32::new(0),
            wait: WaitQueue::new(),
        }))
    };
    let mut got = None;
    if want & (rs2_ddk::IRQ_WANT_MSIX | rs2_ddk::IRQ_WANT_MSI) != 0 {
        let i: &'static Irq = make(None);
        if let Some((v, kind)) = crate::msi::setup(&f, want & rs2_ddk::IRQ_WANT_MSIX != 0, irq_handler, i as *const Irq as usize) {
            got = Some((i, if kind == "MSI-X" { rs2_ddk::IRQ_MSIX } else { rs2_ddk::IRQ_MSI }, v as u32));
        }
    }
    if got.is_none()
        && want & rs2_ddk::IRQ_WANT_INTX != 0
        && let Some(gsi) = crate::msi::route_intx(&f)
    {
        let i: &'static Irq = make(Some(gsi));
        if crate::msi::setup_intx(&f, irq_handler, i as *const Irq as usize).is_some() {
            got = Some((i, rs2_ddk::IRQ_INTX, gsi));
        }
    }
    let Some((i, kind, number)) = got else { return err::NOT_SUPPORTED };
    d.irqs.lock().push(i);
    let mut o = [0u8; 12];
    for (k, v) in [i.id, kind, number].iter().enumerate() {
        o[k * 4..k * 4 + 4].copy_from_slice(&v.to_le_bytes());
    }
    if c.uwrite(out, &o) { 0 } else { err::INVALID_ADDRESS }
}

fn irq_wait(c: &mut Ctx) -> u32 {
    let d = driver!(c);
    let id = c.arg(0);
    let Some(i) = d.irqs.lock().iter().find(|i| i.id == id).copied() else { return err::INVALID_PARAMETER };
    i.unmask();
    if i.wait.wait_until(None, || i.pending.swap(0, Ordering::SeqCst) != 0) { 0 } else { ERROR_INTERRUPT }
}

fn register(c: &mut Ctx) -> u32 {
    let d = driver!(c);
    let (class, object, name, len) = (c.arg(0), c.arg64(1), c.uptr(2), c.arg(3));
    let Some(name) = c.uread_vec(name, len.min(64)) else { return err::INVALID_ADDRESS };
    let name = String::from_utf8_lossy(&name).into_owned();
    match class {
        proto::CLASS_CHAR => {
            if crate::ddk::chardev::register_process(&name, object, d) { 0 } else { err::ACCESS_DENIED }
        }
        _ => err::NOT_SUPPORTED,
    }
}

fn query(c: &mut Ctx) -> u32 {
    let _ = driver!(c);
    let mut b = [0u8; 16];
    b[..8].copy_from_slice(&crate::irq::uptime_ms().to_le_bytes());
    b[8..].copy_from_slice(&phys::free_count().to_le_bytes());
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
