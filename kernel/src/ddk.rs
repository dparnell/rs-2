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

use rs2_ddk::{IrqHandler, IrqInfo, NicOps, PciDevice, RxSink, ThreadEntry};

use crate::drivers::pci;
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
}

fn module_irq(ctx: usize) {
    let h = unsafe { &*(ctx as *const ModuleIrq) };
    unsafe { (h.handler)(h.ctx) };
}

unsafe extern "C" fn ddk_irq_setup(dev: *const PciDevice, want: u32, handler: IrqHandler, ctx: usize, out: *mut IrqInfo) -> bool {
    let d = kernel_device(unsafe { &*dev });
    // Kept for good: an interrupt may still arrive for it.
    let h = Box::into_raw(Box::new(ModuleIrq { handler, ctx })) as usize;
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
/// Threads modules asked for before that: name, entry, context.
static HELD: SpinLock<Vec<(&'static str, ThreadEntry, usize)>> = SpinLock::new(Vec::new());
/// Longest an event wait polls during boot.
const BOOT_WAIT_MS: u64 = 10_000;

/// The system is up: start the threads boot modules asked for.
pub fn start_threads() {
    let held = {
        let mut h = HELD.lock();
        THREADS_RUN.store(true, Ordering::Release);
        core::mem::take(&mut *h)
    };
    for (name, entry, ctx) in held {
        crate::task::kthread::spawn(name, move || unsafe { entry(ctx) });
    }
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
    // Thread names are static; modules are not unloaded.
    let name: &'static str = Box::leak(String::from(unsafe { text(name, len) }).into_boxed_str());
    {
        let mut h = HELD.lock();
        if !threads_run() {
            h.push((name, entry, ctx));
            return true;
        }
    }
    crate::task::kthread::spawn(name, move || unsafe { entry(ctx) });
    true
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
    ops: NicOps,
    ctx: usize,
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
        let mut m = [0u8; 6];
        unsafe { (self.ops.mac)(self.ctx(), m.as_mut_ptr()) };
        m
    }

    fn link_up(&self) -> bool {
        unsafe { (self.ops.link_up)(self.ctx()) }
    }

    fn mtu(&self) -> usize {
        unsafe { (self.ops.mtu)(self.ctx()) }
    }

    fn send(&self, frame: &[u8]) -> bool {
        unsafe { (self.ops.send)(self.ctx(), frame.as_ptr(), frame.len()) }
    }

    fn receive(&self, f: &mut dyn FnMut(&[u8])) -> usize {
        let mut f = f;
        let sink: RxSink = rx_sink;
        unsafe { (self.ops.receive)(self.ctx(), sink, &mut f as *mut &mut dyn FnMut(&[u8]) as *mut c_void) }
    }

    fn rx_pending(&self) -> bool {
        unsafe { (self.ops.rx_pending)(self.ctx()) }
    }

    fn interrupt_driven(&self) -> bool {
        unsafe { (self.ops.interrupt_driven)(self.ctx()) }
    }

    fn gone(&self) -> bool {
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
    let mut buf = [0u8; 64];
    let n = unsafe { (ops.name)(ctx, buf.as_mut_ptr(), buf.len()) }.min(buf.len());
    let name = String::from(unsafe { text(buf.as_ptr(), n) });
    crate::net::register(Arc::new(ModuleNic { name, ops, ctx: ctx as usize }));
    true
}

extern "C" fn ddk_net_kick() {
    crate::net::kick();
}
