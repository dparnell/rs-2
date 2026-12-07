//! The kernel's side of the driver development kit (`crates/rs2-ddk`,
//! docs/MODULES.md): the functions loadable modules may call, and the
//! table the module loader resolves their imports against.
//!
//! Every export is `extern "C"` with the type `rs2_ddk::sig` gives it; the
//! table is built by [`exports!`], which does not compile if an export's
//! type differs from the DDK's or one is missing. A module reaches nothing
//! of the kernel but these.

use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;
use alloc::sync::Arc;
use core::alloc::Layout;
use core::ffi::c_void;
use core::sync::atomic::{AtomicBool, Ordering};

use rs2_ddk::{AudioInOps, AudioOutOps, BlockOps, IrqHandler, IrqInfo, NicOps, PciDevice, RxSink, ThreadEntry};

use crate::drivers::pci;
use crate::kmod::{gate_of, Gate};
use crate::sync::SpinLock;
use crate::task::WaitQueue;

/// One export: its name and address.
pub struct Export {
    pub name: &'static str,
    pub addr: *const (),
}

// Function addresses, read-only.
unsafe impl Sync for Export {}

/// Builds [`EXPORTS`] from the functions named, each checked against its
/// type in `rs2_ddk::sig`, and checks the list is complete.
macro_rules! exports {
    ($($f:ident),* $(,)?) => {
        // Kept even before anything looks an export up.
        #[used]
        pub static EXPORTS: &[Export] = &[$(Export {
            name: stringify!($f),
            addr: {
                let f: rs2_ddk::sig::$f = $f;
                f as *const ()
            },
        }),*];
        // Every name above is a type in `sig` (else it does not compile),
        // and the DDK's names are unique: equal counts mean all are here.
        const _: () = assert!([$(stringify!($f)),*].len() == rs2_ddk::EXPORT_NAMES.len(), "a DDK export is missing");
    };
}

exports! {
    ddk_version,
    ddk_log,
    ddk_panic,
    ddk_alloc,
    ddk_alloc_zeroed,
    ddk_free,
    ddk_realloc,
    ddk_dma_alloc,
    ddk_dma_free,
    ddk_phys_to_virt,
    ddk_virt_to_phys,
    ddk_mmio_map,
    ddk_pci_read32,
    ddk_pci_write32,
    ddk_irq_setup,
    ddk_spin_enter,
    ddk_spin_exit,
    ddk_spin_relax,
    ddk_uptime_ms,
    ddk_sleep_ms,
    ddk_delay_ms,
    ddk_yield,
    ddk_thread_spawn,
    ddk_event_new,
    ddk_event_free,
    ddk_event_signal,
    ddk_event_wait,
    ddk_net_register,
    ddk_net_kick,
    ddk_audio_present,
    ddk_audio_register,
    ddk_block_register,
    ddk_thread_stopping,
}

/// The address of export `name`, for the module loader.
pub fn lookup(name: &str) -> Option<usize> {
    EXPORTS.iter().find(|e| e.name == name).map(|e| e.addr as usize)
}

/// Log the interface offered (at boot), after checking every name the
/// DDK declares resolves.
pub fn init() {
    let missing = rs2_ddk::EXPORT_NAMES.iter().filter(|n| lookup(n).is_none_or(|a| a == 0)).count();
    crate::println!(
        "ddk: interface {}.{}, {} exports{}",
        rs2_ddk::DDK_MAJOR,
        rs2_ddk::DDK_MINOR,
        EXPORTS.len(),
        if missing == 0 { "" } else { " (some do not resolve)" }
    );
}

/// Text from a module: UTF-8 if it is, else what of it is.
unsafe fn text<'a>(p: *const u8, len: usize) -> &'a str {
    if p.is_null() || len == 0 {
        return "";
    }
    let b = unsafe { core::slice::from_raw_parts(p, len) };
    match core::str::from_utf8(b) {
        Ok(s) => s,
        Err(e) => unsafe { core::str::from_utf8_unchecked(&b[..e.valid_up_to()]) },
    }
}

// ---------------------------------------------------------------------

extern "C" fn ddk_version() -> u32 {
    rs2_ddk::version_word(rs2_ddk::DDK_MAJOR, rs2_ddk::DDK_MINOR)
}

unsafe extern "C" fn ddk_log(p: *const u8, len: usize) {
    crate::print!("{}", unsafe { text(p, len) });
}

unsafe extern "C" fn ddk_panic(p: *const u8, len: usize) -> ! {
    panic!("module: {}", unsafe { text(p, len) });
}

// Heap. Zero-sized requests get a dangling, aligned pointer, as Rust's own
// allocation functions would.

fn layout(size: usize, align: usize) -> Option<Layout> {
    Layout::from_size_align(size, align).ok()
}

unsafe extern "C" fn ddk_alloc(size: usize, align: usize) -> *mut u8 {
    match layout(size, align) {
        Some(_) if size == 0 => align as *mut u8,
        Some(l) => unsafe { alloc::alloc::alloc(l) },
        None => core::ptr::null_mut(),
    }
}

unsafe extern "C" fn ddk_alloc_zeroed(size: usize, align: usize) -> *mut u8 {
    match layout(size, align) {
        Some(_) if size == 0 => align as *mut u8,
        Some(l) => unsafe { alloc::alloc::alloc_zeroed(l) },
        None => core::ptr::null_mut(),
    }
}

unsafe extern "C" fn ddk_free(p: *mut u8, size: usize, align: usize) {
    if let Some(l) = layout(size, align).filter(|_| size != 0 && !p.is_null()) {
        unsafe { alloc::alloc::dealloc(p, l) };
    }
}

unsafe extern "C" fn ddk_realloc(p: *mut u8, size: usize, align: usize, new_size: usize) -> *mut u8 {
    if size == 0 {
        return unsafe { ddk_alloc(new_size, align) };
    }
    if new_size == 0 {
        unsafe { ddk_free(p, size, align) };
        return align as *mut u8;
    }
    match layout(size, align) {
        Some(l) if layout(new_size, align).is_some() => unsafe { alloc::alloc::realloc(p, l, new_size) },
        _ => core::ptr::null_mut(),
    }
}

// Physical memory.

const PAGE: usize = 4096;

extern "C" fn ddk_dma_alloc(bytes: usize, limit: u64) -> u64 {
    let pages = bytes.div_ceil(PAGE).max(1);
    crate::mm::phys::alloc_contig(pages as u64, limit).unwrap_or(0)
}

extern "C" fn ddk_dma_free(phys: u64, bytes: usize) {
    if phys == 0 {
        return;
    }
    for i in 0..bytes.div_ceil(PAGE).max(1) {
        crate::mm::phys::free(phys + (i * PAGE) as u64);
    }
}

extern "C" fn ddk_phys_to_virt(phys: u64) -> *mut u8 {
    crate::mm::phys::phys_to_virt(phys)
}

/// The physical address of a kernel address: the physical map by
/// arithmetic, anything else (the heap, a module's own statics) through
/// the page tables. 0 if it is not mapped.
extern "C" fn ddk_virt_to_phys(virt: *const u8) -> u64 {
    let va = virt as u64;
    if (bootinfo::PHYS_MAP_BASE..crate::mm::heap::HEAP_BASE).contains(&va) {
        return crate::mm::phys::virt_to_phys(virt);
    }
    crate::mm::paging::translate(crate::mm::paging::kernel_root(), va).unwrap_or(0)
}

extern "C" fn ddk_mmio_map(phys: u64, size: u64) -> *mut u8 {
    crate::mm::mmio::map(phys, size)
}

// PCI.

extern "C" fn ddk_pci_read32(bus: u8, dev: u8, func: u8, off: u8) -> u32 {
    pci::read32(bus, dev, func, off)
}

extern "C" fn ddk_pci_write32(bus: u8, dev: u8, func: u8, off: u8, v: u32) {
    pci::write32(bus, dev, func, off, v)
}

fn kernel_device(d: &PciDevice) -> pci::Device {
    pci::Device {
        bus: d.bus,
        dev: d.dev,
        func: d.func,
        vendor: d.vendor,
        device: d.device,
        class: d.class,
        subclass: d.subclass,
        progif: d.progif,
        irq: d.irq,
    }
}

/// A module's interrupt handler, behind the kernel's `fn(usize)` ones.
struct ModuleIrq {
    handler: IrqHandler,
    ctx: usize,
    gate: Arc<Gate>,
}

fn module_irq(ctx: usize) {
    let h = unsafe { &*(ctx as *const ModuleIrq) };
    // Not once the module is unloading and has stopped its device.
    let Some(_pass) = h.gate.enter_irq() else { return };
    unsafe { (h.handler)(h.ctx) };
}

unsafe extern "C" fn ddk_irq_setup(dev: *const PciDevice, want: u32, handler: IrqHandler, ctx: usize, out: *mut IrqInfo) -> bool {
    let d = kernel_device(unsafe { &*dev });
    let Some(gate) = gate_of(handler as usize) else {
        crate::println!("ddk: irq_setup: the handler is not in a module");
        return false;
    };
    // Kept for good, also after unloading: an MSI vector stays assigned.
    let h = Box::into_raw(Box::new(ModuleIrq { handler, ctx, gate: gate.clone() })) as usize;
    let mut info = IrqInfo::default();
    if want & (rs2_ddk::IRQ_WANT_MSIX | rs2_ddk::IRQ_WANT_MSI) != 0
        && let Some((v, kind)) = crate::msi::setup(&d, want & rs2_ddk::IRQ_WANT_MSIX != 0, module_irq, h)
    {
        info = IrqInfo { kind: if kind == "MSI-X" { rs2_ddk::IRQ_MSIX } else { rs2_ddk::IRQ_MSI }, number: v as u32 };
    }
    if info.kind == rs2_ddk::IRQ_NONE
        && want & rs2_ddk::IRQ_WANT_INTX != 0
        && let Some(gsi) = crate::msi::setup_intx(&d, module_irq, h)
    {
        info = IrqInfo { kind: rs2_ddk::IRQ_INTX, number: gsi };
        gate.intx.lock().push((module_irq, h));
    }
    if info.kind == rs2_ddk::IRQ_NONE {
        drop(unsafe { Box::from_raw(h as *mut ModuleIrq) });
    }
    if !out.is_null() {
        unsafe { *out = info };
    }
    info.kind != rs2_ddk::IRQ_NONE
}

// Spin-locked sections of a module's own locks.

extern "C" fn ddk_spin_enter() -> bool {
    crate::sync::enter_spin()
}

extern "C" fn ddk_spin_exit(irq: bool) {
    crate::sync::exit_spin(irq)
}

extern "C" fn ddk_spin_relax() {
    crate::smp::service_tlb();
}

// Time and threads.

extern "C" fn ddk_uptime_ms() -> u64 {
    crate::irq::uptime_ms()
}

// Boot modules run their init and probe early in boot, with interrupts
// still off and before the scheduler may switch threads: a new kernel
// thread turns interrupts on when it first runs (kthread_start). So until
// [`start_threads`] (after msi::start, where the kernel starts its own
// threads), module threads are kept back, and sleeping and waiting poll.

/// Whether module threads may run (see above).
static THREADS_RUN: AtomicBool = AtomicBool::new(false);
/// Threads modules asked for before that: name, entry, context, module.
static HELD: SpinLock<Vec<(&'static str, ThreadEntry, usize, Arc<Gate>)>> = SpinLock::new(Vec::new());
/// Longest an event wait polls during boot.
const BOOT_WAIT_MS: u64 = 10_000;

/// The system is up: start the threads boot modules asked for.
pub fn start_threads() {
    let held = {
        let mut h = HELD.lock();
        THREADS_RUN.store(true, Ordering::Release);
        core::mem::take(&mut *h)
    };
    for (name, entry, ctx, gate) in held {
        start_thread(name, entry, ctx, gate);
    }
}

/// Start a module thread, counted on its gate (unloading waits for it).
fn start_thread(name: &'static str, entry: ThreadEntry, ctx: usize, gate: Arc<Gate>) {
    let g = gate.clone();
    let t = crate::task::kthread::spawn(name, move || {
        unsafe { entry(ctx) };
        g.thread_ended();
    });
    let mut h = gate.thread_handles.lock();
    h.retain(|t| t.state() != crate::task::thread::State::Dead);
    h.push(t);
}

fn threads_run() -> bool {
    THREADS_RUN.load(Ordering::Acquire)
}

extern "C" fn ddk_sleep_ms(ms: u64) {
    if threads_run() {
        crate::task::sched::sleep_ms(ms)
    } else {
        ddk_delay_ms(ms)
    }
}

extern "C" fn ddk_delay_ms(ms: u64) {
    crate::msi::poll(ms, || {}, || false);
}

extern "C" fn ddk_yield() {
    if threads_run() {
        crate::task::sched::yield_now()
    }
}

unsafe extern "C" fn ddk_thread_spawn(name: *const u8, len: usize, entry: ThreadEntry, ctx: usize) -> bool {
    let Some(gate) = gate_of(entry as usize) else {
        crate::println!("ddk: thread_spawn: the entry point is not in a module");
        return false;
    };
    // Thread names are static (a few bytes left behind by an unloaded
    // module).
    let name: &'static str = Box::leak(String::from(unsafe { text(name, len) }).into_boxed_str());
    gate.thread_started();
    {
        let mut h = HELD.lock();
        if !threads_run() {
            h.push((name, entry, ctx, gate));
            return true;
        }
    }
    start_thread(name, entry, ctx, gate);
    true
}

extern "C" fn ddk_thread_stopping() -> bool {
    crate::task::sched::current_opt().is_some_and(|t| t.exit_requested())
}

/// An auto-reset event.
struct Event {
    set: AtomicBool,
    wait: WaitQueue,
}

extern "C" fn ddk_event_new() -> *mut c_void {
    Box::into_raw(Box::new(Event { set: AtomicBool::new(false), wait: WaitQueue::new() })) as *mut c_void
}

unsafe extern "C" fn ddk_event_free(e: *mut c_void) {
    if !e.is_null() {
        drop(unsafe { Box::from_raw(e as *mut Event) });
    }
}

unsafe extern "C" fn ddk_event_signal(e: *mut c_void) {
    let e = unsafe { &*(e as *const Event) };
    e.set.store(true, Ordering::Release);
    e.wait.wake_all();
}

unsafe extern "C" fn ddk_event_wait(e: *mut c_void, timeout_ms: u64) -> bool {
    let e = unsafe { &*(e as *const Event) };
    if !threads_run() {
        let ms = timeout_ms.min(BOOT_WAIT_MS);
        return crate::msi::poll(ms, || {}, || e.set.swap(false, Ordering::AcqRel));
    }
    let deadline = (timeout_ms != rs2_ddk::WAIT_FOREVER)
        .then(|| crate::irq::ticks().saturating_add(timeout_ms.saturating_mul(crate::irq::HZ) / 1000));
    e.wait.wait_until(deadline, || e.set.swap(false, Ordering::AcqRel))
}

// Network adapters.

/// A module's network adapter as a `net::Nic`.
struct ModuleNic {
    name: String,
    /// Kept: a module loaded again takes its old interface by it.
    mac: [u8; 6],
    ops: NicOps,
    ctx: usize,
    gate: Arc<Gate>,
}

impl ModuleNic {
    fn ctx(&self) -> *mut c_void {
        self.ctx as *mut c_void
    }
}

unsafe extern "C" fn rx_sink(sink: *mut c_void, p: *const u8, len: usize) {
    let f = unsafe { &mut *(sink as *mut &mut dyn FnMut(&[u8])) };
    f(unsafe { core::slice::from_raw_parts(p, len) });
}

impl crate::net::Nic for ModuleNic {
    fn name(&self) -> String {
        self.name.clone()
    }

    fn mac(&self) -> [u8; 6] {
        self.mac
    }

    // After unloading: no link, nothing sent or received, gone.

    fn link_up(&self) -> bool {
        let Some(_p) = self.gate.enter() else { return false };
        unsafe { (self.ops.link_up)(self.ctx()) }
    }

    fn mtu(&self) -> usize {
        let Some(_p) = self.gate.enter() else { return 1500 };
        unsafe { (self.ops.mtu)(self.ctx()) }
    }

    fn send(&self, frame: &[u8]) -> bool {
        let Some(_p) = self.gate.enter() else { return false };
        unsafe { (self.ops.send)(self.ctx(), frame.as_ptr(), frame.len()) }
    }

    fn receive(&self, f: &mut dyn FnMut(&[u8])) -> usize {
        let Some(_p) = self.gate.enter() else { return 0 };
        let mut f = f;
        let sink: RxSink = rx_sink;
        unsafe { (self.ops.receive)(self.ctx(), sink, &mut f as *mut &mut dyn FnMut(&[u8]) as *mut c_void) }
    }

    fn rx_pending(&self) -> bool {
        let Some(_p) = self.gate.enter() else { return false };
        unsafe { (self.ops.rx_pending)(self.ctx()) }
    }

    fn interrupt_driven(&self) -> bool {
        let Some(_p) = self.gate.enter() else { return false };
        unsafe { (self.ops.interrupt_driven)(self.ctx()) }
    }

    fn gone(&self) -> bool {
        let Some(_p) = self.gate.enter() else { return true };
        unsafe { (self.ops.gone)(self.ctx()) }
    }
}

unsafe extern "C" fn ddk_net_register(ops: *const NicOps, ctx: *mut c_void) -> bool {
    if ops.is_null() {
        return false;
    }
    // Version 1.0 has every field; a later minor version may append more.
    if unsafe { (*ops).size } < core::mem::size_of::<NicOps>() {
        crate::println!("ddk: net_register: operations table too small");
        return false;
    }
    let ops = unsafe { core::ptr::read(ops) };
    let Some(gate) = gate_of(ops.send as usize) else {
        crate::println!("ddk: net_register: the table is not a module's");
        return false;
    };
    let mut buf = [0u8; 64];
    let n = unsafe { (ops.name)(ctx, buf.as_mut_ptr(), buf.len()) }.min(buf.len());
    let name = String::from(unsafe { text(buf.as_ptr(), n) });
    let mut mac = [0u8; 6];
    unsafe { (ops.mac)(ctx, mac.as_mut_ptr()) };
    crate::net::register(Arc::new(ModuleNic { name, mac, ops, ctx: ctx as usize, gate }));
    true
}

extern "C" fn ddk_net_kick() {
    crate::net::kick();
}

// Sound.

/// The text a module's `diag` writes.
fn module_diag(f: unsafe extern "C" fn(*mut c_void, *mut u8, usize) -> usize, ctx: usize) -> String {
    let mut buf = [0u8; 256];
    let n = unsafe { f(ctx as *mut c_void, buf.as_mut_ptr(), buf.len()) }.min(buf.len());
    String::from(unsafe { text(buf.as_ptr(), n) })
}

/// A module's sound output as an `audio::AudioOut`.
struct ModuleAudioOut {
    ops: AudioOutOps,
    ctx: usize,
    ring: usize,
    gate: Arc<Gate>,
}

impl crate::audio::AudioOut for ModuleAudioOut {
    fn ring(&mut self) -> &mut [i16] {
        unsafe { core::slice::from_raw_parts_mut(self.ring as *mut i16, crate::audio::RING_FRAMES * 2) }
    }
    fn position(&self) -> usize {
        let Some(_p) = self.gate.enter() else { return 0 };
        unsafe { (self.ops.position)(self.ctx as *mut c_void) % crate::audio::RING_FRAMES }
    }
    fn running(&self) -> bool {
        let Some(_p) = self.gate.enter() else { return false };
        unsafe { (self.ops.running)(self.ctx as *mut c_void) }
    }
    fn rate(&self) -> u32 {
        let Some(_p) = self.gate.enter() else { return 48000 };
        unsafe { (self.ops.rate)(self.ctx as *mut c_void) }
    }
    fn start(&mut self) {
        let Some(_p) = self.gate.enter() else { return };
        unsafe { (self.ops.start)(self.ctx as *mut c_void) }
    }
    fn stop(&mut self) {
        let Some(_p) = self.gate.enter() else { return };
        unsafe { (self.ops.stop)(self.ctx as *mut c_void) }
    }
    fn diag(&self) -> String {
        let Some(_p) = self.gate.enter() else { return String::new() };
        module_diag(self.ops.diag, self.ctx)
    }
    fn owner(&self) -> u32 {
        self.gate.id
    }
}

/// A module's sound input as an `audio::AudioIn`.
struct ModuleAudioIn {
    ops: AudioInOps,
    ctx: usize,
    ring: usize,
    gate: Arc<Gate>,
}

impl crate::audio::AudioIn for ModuleAudioIn {
    fn ring(&self) -> &[i16] {
        unsafe { core::slice::from_raw_parts(self.ring as *const i16, crate::audio::RING_FRAMES * 2) }
    }
    fn position(&self) -> usize {
        let Some(_p) = self.gate.enter() else { return 0 };
        unsafe { (self.ops.position)(self.ctx as *mut c_void) % crate::audio::RING_FRAMES }
    }
    fn running(&self) -> bool {
        let Some(_p) = self.gate.enter() else { return false };
        unsafe { (self.ops.running)(self.ctx as *mut c_void) }
    }
    fn rate(&self) -> u32 {
        let Some(_p) = self.gate.enter() else { return 48000 };
        unsafe { (self.ops.rate)(self.ctx as *mut c_void) }
    }
    fn start(&mut self) {
        let Some(_p) = self.gate.enter() else { return };
        unsafe { (self.ops.start)(self.ctx as *mut c_void) }
    }
    fn stop(&mut self) {
        let Some(_p) = self.gate.enter() else { return };
        unsafe { (self.ops.stop)(self.ctx as *mut c_void) }
    }
    fn sources(&self) -> u32 {
        let Some(_p) = self.gate.enter() else { return 0 };
        unsafe { (self.ops.sources)(self.ctx as *mut c_void) }
    }
    fn set_source(&mut self, source: u32) -> u32 {
        let Some(_p) = self.gate.enter() else { return 0 };
        unsafe { (self.ops.set_source)(self.ctx as *mut c_void, source) }
    }
    fn diag(&self) -> String {
        let Some(_p) = self.gate.enter() else { return String::new() };
        module_diag(self.ops.diag, self.ctx)
    }
}

extern "C" fn ddk_audio_present() -> bool {
    crate::audio::present()
}

unsafe extern "C" fn ddk_audio_register(out: *const AudioOutOps, out_ctx: *mut c_void, inp: *const AudioInOps, in_ctx: *mut c_void) -> bool {
    // DDK 1.1 tables have every field; a later minor version may append.
    if out.is_null() || unsafe { (*out).size } < core::mem::size_of::<AudioOutOps>() {
        crate::println!("ddk: audio_register: output table missing or too small");
        return false;
    }
    if !inp.is_null() && unsafe { (*inp).size } < core::mem::size_of::<AudioInOps>() {
        crate::println!("ddk: audio_register: input table too small");
        return false;
    }
    if crate::audio::present() {
        return false;
    }
    let ops = unsafe { core::ptr::read(out) };
    let Some(gate) = gate_of(ops.start as usize) else {
        crate::println!("ddk: audio_register: the table is not a module's");
        return false;
    };
    let ring = unsafe { (ops.ring)(out_ctx) } as usize;
    if ring == 0 || !ring.is_multiple_of(2) {
        return false;
    }
    let o: crate::audio::Output = Box::new(ModuleAudioOut { ops, ctx: out_ctx as usize, ring, gate: gate.clone() });
    let i = (!inp.is_null())
        .then(|| {
            let ops = unsafe { core::ptr::read(inp) };
            let ring = unsafe { (ops.ring)(in_ctx) } as usize;
            (ring != 0 && ring.is_multiple_of(2)).then(|| Box::new(ModuleAudioIn { ops, ctx: in_ctx as usize, ring, gate: gate.clone() }) as crate::audio::Input)
        })
        .flatten();
    // The first device only: another may have come in between.
    crate::audio::attach(o, i)
}

// Disks.

/// A module's disk as a `fs::block::BlockDev`.
struct ModuleDisk {
    ops: BlockOps,
    ctx: usize,
    sector_size: usize,
    count: u64,
    gate: Arc<Gate>,
}

impl ModuleDisk {
    fn check(&self, lba: u64, len: usize) -> Result<(), u32> {
        let n = (len / self.sector_size) as u64;
        if !len.is_multiple_of(self.sector_size) || lba.checked_add(n).is_none_or(|e| e > self.count) {
            return Err(rs2_ddk::BLOCK_ERROR_NOT_FOUND);
        }
        Ok(())
    }
}

fn block_result(r: u32) -> Result<(), u32> {
    if r == 0 { Ok(()) } else { Err(r) }
}

impl crate::fs::block::BlockDev for ModuleDisk {
    fn sector_size(&self) -> usize {
        self.sector_size
    }
    fn sector_count(&self) -> u64 {
        self.count
    }
    fn read(&self, lba: u64, buf: &mut [u8]) -> Result<(), u32> {
        self.check(lba, buf.len())?;
        let _p = self.gate.enter().ok_or(rs2_ddk::BLOCK_ERROR_NOT_READY)?;
        block_result(unsafe { (self.ops.read)(self.ctx as *mut c_void, lba, buf.as_mut_ptr(), buf.len()) })
    }
    fn write(&self, lba: u64, buf: &[u8]) -> Result<(), u32> {
        self.check(lba, buf.len())?;
        let _p = self.gate.enter().ok_or(rs2_ddk::BLOCK_ERROR_NOT_READY)?;
        block_result(unsafe { (self.ops.write)(self.ctx as *mut c_void, lba, buf.as_ptr(), buf.len()) })
    }
    fn flush(&self) -> Result<(), u32> {
        let _p = self.gate.enter().ok_or(rs2_ddk::BLOCK_ERROR_NOT_READY)?;
        block_result(unsafe { (self.ops.flush)(self.ctx as *mut c_void) })
    }
}

/// Disks modules registered and nobody has taken yet: `drivers::init`
/// takes boot modules' with the built-in drives, `drivers::mount_module_disks`
/// mounts later ones.
static NEW_DISKS: SpinLock<Vec<Unit>> = SpinLock::new(Vec::new());

/// A disk and whether it is a CD drive.
type Unit = (Arc<dyn crate::fs::block::BlockDev>, bool);

/// The disks modules registered since the last call.
pub fn take_disks() -> Vec<Unit> {
    core::mem::take(&mut *NEW_DISKS.lock())
}

unsafe extern "C" fn ddk_block_register(ops: *const BlockOps, ctx: *mut c_void, optical: bool) -> bool {
    if ops.is_null() || unsafe { (*ops).size } < core::mem::size_of::<BlockOps>() {
        crate::println!("ddk: block_register: operations table missing or too small");
        return false;
    }
    let ops = unsafe { core::ptr::read(ops) };
    let Some(gate) = gate_of(ops.read as usize) else {
        crate::println!("ddk: block_register: the table is not a module's");
        return false;
    };
    let sector_size = unsafe { (ops.sector_size)(ctx) };
    let count = unsafe { (ops.sector_count)(ctx) };
    if !sector_size.is_power_of_two() || !(512..=65536).contains(&sector_size) {
        crate::println!("ddk: block_register: sector size {sector_size} not supported");
        return false;
    }
    crate::println!("ddk: module {} with {count} sectors of {sector_size} bytes", if optical { "CD drive" } else { "disk" });
    let disk: Arc<dyn crate::fs::block::BlockDev> = Arc::new(ModuleDisk { ops, ctx: ctx as usize, sector_size, count, gate: gate.clone() });
    gate.disks.lock().push(disk.clone());
    NEW_DISKS.lock().push((disk, optical));
    true
}
