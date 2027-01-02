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

use rs2_ddk::{AudioInOps, AudioOutOps, BlockOps, DisplayOps, InputOps, IrqHandler, IrqInfo, NicOps, PciDevice, RxSink, ThreadEntry, WlanBss, WlanKey, WlanOps, WlanResult};

pub mod gpu;
pub mod gpu3d;
pub mod virgl;
pub mod chardev;
pub mod entropy;
pub mod parport;
pub mod svga3d;
pub mod usb;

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
    ddk_display_register,
    ddk_input_register,
    ddk_input_key,
    ddk_input_pointer,
    ddk_input_pointer_abs,
    ddk_input_wheel,
    ddk_cmdline,
    ddk_framebuffer,
    ddk_tsc_per_ms,
    ddk_free_pages,
    ddk_display_set_mode,
    ddk_file_read,
    ddk_wlan_register,
    ddk_wlan_kick,
    ddk_wlan_log,
    ddk_display_framebuffer,
    ddk_chardev_register,
    ddk_entropy_register,
    ddk_gpu3d_register,
    ddk_gpu3d_signal,
    ddk_display_host_size_changed,
    ddk_usb_register,
    ddk_usb_control,
    ddk_usb_start,
    ddk_usb_send,
    ddk_usb_recv,
    ddk_usb_stream_start,
    ddk_usb_stream_recv,
    ddk_usb_stream_stop,
    ddk_parport_register,
    ddk_acpi_device,
    ddk_isa_irq_setup,
    ddk_may_sleep,
    ddk_thread_interrupted,
    ddk_input_touch,
    ddk_input_pointer_screen,
    ddk_acpi_second_screen,
    ddk_probe_later,
    ddk_acpi_try,
    ddk_card_power,
    ddk_acpi_i2c_hid,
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

/// A module that is being unloaded has stopped its device: its interrupts
/// are given back.
pub fn free_irqs(gate: &Gate) {
    let vectors = core::mem::take(&mut *gate.vectors.lock());
    let lines = core::mem::take(&mut *gate.intx.lock());
    for &(v, _) in &vectors {
        crate::msi::free(v);
    }
    for &(h, ctx) in &lines {
        crate::msi::remove_intx(h, ctx);
    }
    crate::msi::quiesce();
    for ctx in vectors.iter().map(|x| x.1).chain(lines.iter().map(|x| x.1)) {
        drop(unsafe { Box::from_raw(ctx as *mut ModuleIrq) });
    }
}

unsafe extern "C" fn ddk_irq_setup(dev: *const PciDevice, want: u32, handler: IrqHandler, ctx: usize, out: *mut IrqInfo) -> bool {
    let d = kernel_device(unsafe { &*dev });
    let Some(gate) = gate_of(handler as usize) else {
        crate::println!("ddk: irq_setup: the handler is not in a module");
        return false;
    };
    // Freed when the module is unloaded ([`free_irqs`]).
    let h = Box::into_raw(Box::new(ModuleIrq { handler, ctx, gate: gate.clone() })) as usize;
    let mut info = IrqInfo::default();
    if want & (rs2_ddk::IRQ_WANT_MSIX | rs2_ddk::IRQ_WANT_MSI) != 0
        && let Some((v, kind)) = crate::msi::setup(&d, want & rs2_ddk::IRQ_WANT_MSIX != 0, module_irq, h)
    {
        info = IrqInfo { kind: if kind == "MSI-X" { rs2_ddk::IRQ_MSIX } else { rs2_ddk::IRQ_MSI }, number: v as u32 };
        gate.vectors.lock().push((v, h));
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
    crate::audio::taken()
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
    if crate::audio::taken() {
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

// ---------------------------------------------------------------------
// Display adapters (DDK 1.3): the module's driver takes the place of the
// built-in ones in `display`. Intel's driver is one (IGFX.KMD).

/// Who drives the display: a module in the kernel, or one in a process (its
/// driver and its object). The latter's `update` and cursor calls are not
/// used: they are the timer's.
#[derive(Clone)]
enum DisplayServer {
    Module(DisplayOps, usize),
    Process(Arc<crate::drvproc::Driver>, u64),
}

struct ModuleDisplay {
    server: DisplayServer,
    gate: Arc<Gate>,
}

static DISPLAY: SpinLock<Option<ModuleDisplay>> = SpinLock::new(None);
/// The display module wants the damage (it has `update`).
static DISPLAY_UPDATES: AtomicBool = AtomicBool::new(false);

unsafe extern "C" fn ddk_display_register(ops: *const DisplayOps, ctx: *mut c_void) -> bool {
    if ops.is_null() || unsafe { (*ops).size } < rs2_ddk::DISPLAY_OPS_SIZE_1_3 {
        crate::println!("ddk: display_register: operations table missing or too small");
        return false;
    }
    // An older DDK's table ends before `main_rows` (2.6) or `preferred` (1.5).
    let size = match unsafe { (*ops).size } {
        n if n >= core::mem::size_of::<DisplayOps>() => core::mem::size_of::<DisplayOps>(),
        n if n >= rs2_ddk::DISPLAY_OPS_SIZE_1_5 => rs2_ddk::DISPLAY_OPS_SIZE_1_5,
        _ => rs2_ddk::DISPLAY_OPS_SIZE_1_3,
    };
    let mut o = core::mem::MaybeUninit::<DisplayOps>::zeroed();
    let ops = unsafe {
        core::ptr::copy_nonoverlapping(ops as *const u8, o.as_mut_ptr() as *mut u8, size);
        o.assume_init()
    };
    let Some(gate) = gate_of(ops.set_mode as usize) else {
        crate::println!("ddk: display_register: the table is not a module's");
        return false;
    };
    let updates = ops.update.is_some();
    if !display_add(DisplayServer::Module(ops, ctx as usize), gate, updates) {
        return false;
    }
    crate::display::driver_added();
    true
}

fn display_add(server: DisplayServer, gate: Arc<Gate>, updates: bool) -> bool {
    let mut d = DISPLAY.lock();
    if d.is_some() {
        crate::println!("ddk: display_register: another module's display driver runs");
        return false;
    }
    DISPLAY_UPDATES.store(updates, Ordering::Relaxed);
    *d = Some(ModuleDisplay { server, gate });
    drop(d);
    crate::println!("ddk: module display driver");
    true
}

/// The module display driver's side of `display`.
pub mod display {
    use super::*;

    static MAIN_ROWS: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);

    /// Whether a module drives the display.
    pub fn present() -> bool {
        DISPLAY.lock().is_some()
    }

    /// The display driver of the process `d`. (Whoever has it registered
    /// calls `display::driver_added`.)
    pub fn register_process(object: u64, d: Arc<crate::drvproc::Driver>, updates: bool) -> bool {
        let gate = d.gate.clone();
        display_add(DisplayServer::Process(d, object), gate, updates)
    }

    /// Call `f` with the driver, inside its gate (not holding the lock: the
    /// module may wait).
    fn with<T>(f: impl FnOnce(&DisplayServer) -> T) -> Option<T> {
        let (server, gate) = {
            let g = DISPLAY.lock();
            let d = g.as_ref()?;
            (d.server.clone(), d.gate.clone())
        };
        let _p = gate.enter()?;
        Some(f(&server))
    }

    pub fn modes() -> Vec<(u32, u32)> {
        with(|s| match s {
            DisplayServer::Module(o, c) => {
                let mut v = alloc::vec![[0u32; 2]; 64];
                let n = unsafe { (o.modes)(*c as *mut c_void, v.as_mut_ptr(), v.len()) }.min(v.len());
                v[..n].iter().map(|m| (m[0], m[1])).collect()
            }
            DisplayServer::Process(d, o) => d.display_modes(*o),
        })
        .unwrap_or_default()
    }

    pub fn pm_area() -> Option<(u64, u64)> {
        with(|s| match s {
            DisplayServer::Module(o, c) => {
                let (mut p, mut n) = (0, 0);
                unsafe { (o.pm_area)(*c as *mut c_void, &mut p, &mut n) }.then_some((p, n))
            }
            DisplayServer::Process(d, o) => d.display_pm_area(*o),
        })
        .flatten()
    }

    /// Switch modes and move the screens to the new framebuffer, which
    /// must lie in the kernel's physical memory map.
    pub fn set_mode(w: u32, h: u32) -> bool {
        with(|s| match s {
            DisplayServer::Module(o, c) => {
                let mut fb = rs2_ddk::Framebuffer::default();
                let set = unsafe { (o.set_mode)(*c as *mut c_void, w, h, &mut fb) };
                set && move_to(w, h, fb)
            }
            DisplayServer::Process(d, o) => d.display_set_mode(*o, w, h).is_some_and(|fb| {
                // (It may have ended since.)
                let held = d.hold_memory(&fb);
                held.is_some() && move_to(w, h, fb)
            }),
        })
        .unwrap_or(false)
    }

    /// Whether the kernel's map of memory holds `fb` up to `end`. What lies
    /// beyond the firmware's own framebuffer, which may be one screen and
    /// no more, is made write-combining as that was.
    fn reached(fb: &rs2_ddk::Framebuffer, end: u64) -> bool {
        let known = crate::screen::framebuffer().map_or(0, |f| f.base + f.size);
        if end <= known.max(4 << 30) {
            return true;
        }
        if !crate::mm::paging::direct_mapped(fb.base, end - fb.base) {
            return false;
        }
        if fb.base < known && !crate::boot_info().cmdline().split_whitespace().any(|w| w == "nowc") {
            crate::mm::paging::write_combine_more(known, end - known);
        }
        true
    }

    /// The screens draw into `fb`, `w` x `h`, from now on.
    fn move_to(w: u32, h: u32, fb: rs2_ddk::Framebuffer) -> bool {
        let end = fb.base + fb.stride as u64 * 4 * fb.height as u64;
        if (fb.width, fb.height) != (w, h) || fb.stride < w || !reached(&fb, end) || end > fb.base + fb.size || fb.format > 1 {
            crate::println!("ddk: display: the module's framebuffer for {w}x{h} is not usable ({fb:?})");
            return false;
        }
        crate::screen::set_framebuffer(bootinfo::Framebuffer {
            base: fb.base,
            size: fb.size,
            width: fb.width,
            height: fb.height,
            stride: fb.stride,
            format: fb.format,
        });
        let rows = with(|s| match s {
            DisplayServer::Module(o, c) => o.main_rows.map_or(0, |f| unsafe { f(*c as *mut c_void) }),
            DisplayServer::Process(..) => 0,
        });
        MAIN_ROWS.store(rows.unwrap_or(0), Ordering::Relaxed);
        crate::println!("ddk: display: mode {w}x{h}");
        true
    }

    /// The desktop's rows on the main screen, while it goes on on a second
    /// one below (DDK 2.6).
    pub fn main_rows() -> Option<u32> {
        // (`mainrows=N`: any display's first N rows are the main screen, to
        // try PM's side without two panels.)
        static TRY: crate::sync::SpinLock<Option<u32>> = crate::sync::SpinLock::new(None);
        let test = || {
            *TRY.lock().get_or_insert_with(|| {
                crate::boot_info().cmdline().split_whitespace().find_map(|w| w.strip_prefix("mainrows=").and_then(|v| v.parse().ok())).unwrap_or(0)
            })
        };
        Some(match MAIN_ROWS.load(Ordering::Relaxed) {
            0 => test(),
            n => n,
        })
        .filter(|&r| r != 0)
    }

    /// The display's own resolution (DDK 1.5 drivers).
    pub fn preferred() -> Option<(u32, u32)> {
        with(|s| match s {
            DisplayServer::Module(o, c) => {
                let (mut w, mut h) = (0, 0);
                o.preferred.is_some_and(|f| unsafe { f(*c as *mut c_void, &mut w, &mut h) }).then_some((w, h))
            }
            DisplayServer::Process(d, o) => d.display_preferred(*o),
        })
        .flatten()
    }

    pub fn define_cursor(w: u32, h: u32, hx: u32, hy: u32, pixels: &[u32]) -> bool {
        if pixels.len() < (w * h) as usize {
            return false;
        }
        with(|s| match s {
            DisplayServer::Module(o, c) => o.define_cursor.is_some_and(|f| unsafe { f(*c as *mut c_void, w, h, hx, hy, pixels.as_ptr()) }),
            DisplayServer::Process(d, o) => d.display_define_cursor(*o, w, h, hx, hy, pixels),
        })
        .unwrap_or(false)
    }

    /// Timer tick: never waits for the lock.
    pub fn move_cursor(x: u32, y: u32, visible: bool) {
        let Some(g) = DISPLAY.try_lock() else { return };
        let Some(d) = g.as_ref() else { return };
        let (ops, ctx) = match &d.server {
            DisplayServer::Module(ops, ctx) => (ops, ctx),
            DisplayServer::Process(d, _) => return d.screen().cursor(x, y, visible),
        };
        let Some(f) = ops.move_cursor else { return };
        let Some(_p) = d.gate.enter() else { return };
        unsafe { f(*ctx as *mut c_void, x, y, visible) }
    }

    /// Timer tick: hand what changed to a driver with `update`, about 60
    /// times a second.
    pub fn tick(ticks: u64) {
        if ticks % 16 != 8 || !DISPLAY_UPDATES.load(Ordering::Relaxed) || crate::smp::this().index() != 0 {
            return;
        }
        let Some(fb) = crate::screen::framebuffer() else { return };
        let Some(g) = DISPLAY.try_lock() else { return };
        let Some(d) = g.as_ref() else { return };
        let (ops, ctx) = match &d.server {
            DisplayServer::Module(ops, ctx) => (ops, ctx),
            DisplayServer::Process(d, _) => {
                if crate::display::damaged() {
                    d.screen().changed();
                }
                return;
            }
        };
        let Some(f) = ops.update else { return };
        let Some(_p) = d.gate.enter() else { return };
        let dm = crate::display::take_damage(fb.width, fb.height);
        for (i, &(x0, y0, x1, y1)) in dm.rects().iter().enumerate() {
            if !unsafe { f(*ctx as *mut c_void, x0, y0, x1 - x0, y1 - y0) } {
                crate::display::requeue_damage(&dm.rects()[i..]);
                break;
            }
            crate::display::count_update(x1 - x0, y1 - y0);
        }
    }

    /// `ddk_display_framebuffer`. The screens move there while they hold what
    /// `hold` returns, if anything.
    pub fn shows<G>(fb: &rs2_ddk::Framebuffer, hold: impl FnOnce() -> Option<G>) -> bool {
        if DISPLAY.lock().is_some() {
            return false;
        }
        let end = fb.base + fb.stride as u64 * 4 * fb.height as u64;
        if fb.width == 0 || fb.height == 0 || fb.stride < fb.width || !reached(fb, end) || end > fb.base + fb.size || fb.format > 1 {
            crate::println!("ddk: display_framebuffer: not usable ({fb:?})");
            return false;
        }
        let fb = bootinfo::Framebuffer { base: fb.base, size: fb.size, width: fb.width, height: fb.height, stride: fb.stride, format: fb.format };
        crate::display::framebuffer_replaced(fb, hold)
    }
}

// ---------------------------------------------------------------------
// Input devices (DDK 1.3).

/// Who has an input device: a module in the kernel, or one in a process
/// (its driver and its object), which is told and not waited for.
#[derive(Clone)]
enum InputServer {
    Module(InputOps, usize),
    Process(Arc<crate::drvproc::Driver>, u64),
}

struct ModuleInput {
    handle: u32,
    kinds: u32,
    server: InputServer,
    gate: Arc<Gate>,
    /// The LED state last sent.
    leds: u8,
    /// Keys held (scan code, bit 7 E0-prefixed), pointer buttons held, and
    /// a finger on the panel: let go when the module is gone.
    down: [u32; 8],
    buttons: bool,
    touching: bool,
}

impl ModuleInput {
    /// Release what is held.
    fn let_go(&self) {
        for k in (0..256usize).filter(|k| self.down[k / 32] & 1 << (k % 32) != 0) {
            crate::kbd::key(k as u8 | 0x80, k & 0x80 != 0);
        }
        if self.buttons {
            crate::mouse::motion(0, 0, 0);
        }
        if self.touching {
            crate::touch::report(self.handle, false, 0, 0, 1, 1, 0);
        }
    }
}

static INPUTS: SpinLock<Vec<ModuleInput>> = SpinLock::new(Vec::new());
static NEXT_INPUT: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(1);

unsafe extern "C" fn ddk_input_register(ops: *const InputOps, ctx: *mut c_void) -> u32 {
    if ops.is_null() || unsafe { (*ops).size } < rs2_ddk::INPUT_OPS_SIZE_1_3 {
        crate::println!("ddk: input_register: operations table missing or too small");
        return 0;
    }
    // A DDK 1.3 table ends before the PS/2 port's entries (None).
    let ops = if unsafe { (*ops).size } >= core::mem::size_of::<InputOps>() {
        unsafe { core::ptr::read(ops) }
    } else {
        let mut o = core::mem::MaybeUninit::<InputOps>::zeroed();
        unsafe { core::ptr::copy_nonoverlapping(ops as *const u8, o.as_mut_ptr() as *mut u8, rs2_ddk::INPUT_OPS_SIZE_1_3) };
        unsafe { o.assume_init() }
    };
    let Some(gate) = gate_of(ops.set_leds as usize) else {
        crate::println!("ddk: input_register: the table is not a module's");
        return 0;
    };
    let aux = ops.aux_ready.is_some() && ops.aux_interrupt.is_some();
    input_add(ops.kinds, aux, InputServer::Module(ops, ctx as usize), gate)
}

/// An input device of a driver process's.
pub fn input_register_process(kinds: u32, aux: bool, object: u64, d: Arc<crate::drvproc::Driver>) -> u32 {
    let gate = d.gate.clone();
    input_add(kinds, aux, InputServer::Process(d, object), gate)
}

fn input_add(kinds: u32, aux: bool, server: InputServer, gate: Arc<Gate>) -> u32 {
    let kinds = kinds & (rs2_ddk::INPUT_KEYBOARD | rs2_ddk::INPUT_POINTER | rs2_ddk::INPUT_TOUCH);
    let handle = NEXT_INPUT.fetch_add(1, Ordering::Relaxed);
    let aux = aux && {
        let mut a = AUX.lock();
        let free = a.is_none();
        if free {
            *a = Some(AuxHook { server: server.clone(), gate: gate.clone(), started: false });
        }
        free
    };
    INPUTS.lock().push(ModuleInput { handle, kinds, server, gate, leds: 0xff, down: [0; 8], buttons: false, touching: false });
    let what = match kinds {
        3 => "keyboard and pointer",
        1 => "keyboard",
        2 => "pointer",
        _ => "device",
    };
    let port = if aux { ", on the PS/2 mouse port" } else { "" };
    crate::println!("ddk: module input {what} ({handle}){port}");
    if aux {
        aux_start();
    }
    handle
}

/// A module pointer that signals through the PS/2 mouse port (DDK 2.2).
struct AuxHook {
    server: InputServer,
    gate: Arc<Gate>,
    /// `aux_ready` was called.
    started: bool,
}

static AUX: SpinLock<Option<AuxHook>> = SpinLock::new(None);
/// The kernel's PS/2 mouse is up (`mouse::init`).
static PS2_UP: AtomicBool = AtomicBool::new(false);

/// Call the hook's `ready` once both it and the PS/2 mouse are there.
fn aux_start() {
    let call = {
        let mut a = AUX.lock();
        match a.as_mut() {
            Some(h) if !h.started && PS2_UP.load(Ordering::SeqCst) => {
                h.started = true;
                Some((h.server.clone(), h.gate.clone()))
            }
            _ => None,
        }
    };
    if let Some((server, gate)) = call {
        let Some(_p) = gate.enter() else { return };
        match server {
            InputServer::Module(ops, ctx) => {
                if let Some(ready) = ops.aux_ready {
                    unsafe { ready(ctx as *mut c_void) }
                }
            }
            InputServer::Process(d, object) => d.input_aux_ready(object),
        }
    }
}

/// The PS/2 mouse is set up (`mouse::init`, from a thread).
pub fn input_aux_ready() {
    PS2_UP.store(true, Ordering::SeqCst);
    aux_start();
}

/// A PS/2 mouse interrupt (`mouse::irq`): the module pointer's answer
/// (buttons held, [`rs2_ddk::AUX_TAKEN`]), or None without one.
pub fn input_aux_interrupt() -> Option<u32> {
    let (server, gate) = {
        let a = AUX.lock();
        let h = a.as_ref().filter(|h| h.started)?;
        (h.server.clone(), h.gate.clone())
    };
    let _p = gate.enter()?;
    match server {
        InputServer::Module(ops, ctx) => ops.aux_interrupt.map(|f| unsafe { f(ctx as *mut c_void) }),
        InputServer::Process(d, object) => Some(d.input_aux_interrupt(object)),
    }
}

/// Whether `handle` is a registered device of `kind` whose module is not
/// being unloaded.
fn input_live(handle: u32, kind: u32) -> bool {
    input_note(handle, kind, |_| ())
}

/// The same, and `f` notes what the device has held now.
fn input_note(handle: u32, kind: u32, f: impl FnOnce(&mut ModuleInput)) -> bool {
    let mut l = INPUTS.lock();
    let Some(i) = l.iter_mut().find(|i| i.handle == handle && i.kinds & kind != 0 && i.gate.is_open()) else { return false };
    f(i);
    true
}

/// An event of a driver process's device `handle`. False: it is not its.
pub fn input_event(d: &crate::drvproc::Driver, handle: u32, e: &rs2_ddk::process::InputEvent) -> bool {
    use rs2_ddk::process as p;
    if !INPUTS.lock().iter().any(|i| i.handle == handle && i.gate.id == d.gate.id) {
        return false;
    }
    let a = e.args;
    match e.what {
        p::EVENT_KEY => ddk_input_key(handle, a[0] as u8, a[1] != 0),
        p::EVENT_POINTER => ddk_input_pointer(handle, a[0] as u8, a[1] as i32, a[2] as i32),
        p::EVENT_POINTER_ABS => ddk_input_pointer_abs(handle, a[0] as u8, a[1], a[2], a[3], a[4]),
        p::EVENT_WHEEL => ddk_input_wheel(handle, a[0] as i32, a[1] as i32),
        p::EVENT_POINTER_SCREEN => ddk_input_pointer_screen(handle, a[0] >> 8, a[0] as u8, a[1], a[2], a[3], a[4]),
        p::EVENT_TOUCH => ddk_input_touch(handle, a[0], a[1], a[2], a[3], a[4], a[5]),
        _ => return false,
    }
    true
}

extern "C" fn ddk_input_key(handle: u32, scancode: u8, ext: bool) {
    let k = (scancode & 0x7f) as usize | (ext as usize) << 7;
    if input_note(handle, rs2_ddk::INPUT_KEYBOARD, |i| {
        let bit = 1 << (k % 32);
        if scancode & 0x80 == 0 { i.down[k / 32] |= bit } else { i.down[k / 32] &= !bit }
    }) {
        crate::kbd::key(scancode, ext);
    }
}

extern "C" fn ddk_input_pointer(handle: u32, buttons: u8, dx: i32, dy: i32) {
    if input_note(handle, rs2_ddk::INPUT_POINTER, |i| i.buttons = buttons & 7 != 0) {
        crate::mouse::motion(buttons & 7, dx, dy);
    }
}

extern "C" fn ddk_input_pointer_abs(handle: u32, buttons: u8, x: u32, y: u32, max_x: u32, max_y: u32) {
    if max_x > 0 && max_y > 0 && input_note(handle, rs2_ddk::INPUT_POINTER, |i| i.buttons = buttons & 7 != 0) {
        crate::mouse::motion_abs(buttons & 7, x.min(max_x), y.min(max_y), max_x, max_y);
    }
}

extern "C" fn ddk_input_pointer_screen(handle: u32, screen: u32, buttons: u8, x: u32, y: u32, max_x: u32, max_y: u32) {
    if max_x == 0 || max_y == 0 || !input_note(handle, rs2_ddk::INPUT_POINTER, |i| i.buttons = buttons & 7 != 0) {
        return;
    }
    // The screen's rows of the desktop's.
    let all = crate::screen::framebuffer().map_or(0, |fb| fb.height);
    let main = display::main_rows().filter(|&m| m < all);
    let (first, rows, all) = match (main, screen) {
        (Some(m), 0) => (0, m, all),
        (Some(m), 1) => (m, all - m, all),
        (None, 0) => (0, 1, 1),
        _ => return,
    };
    const FULL: u32 = 0xffff;
    let at = (first as u64 * max_y as u64 + y.min(max_y) as u64 * rows as u64) * FULL as u64 / (all as u64 * max_y as u64);
    crate::mouse::motion_abs(buttons & 7, (x.min(max_x) as u64 * FULL as u64 / max_x as u64) as u32, at as u32, FULL, FULL);
}

extern "C" fn ddk_input_touch(handle: u32, contact: u32, x: u32, y: u32, max_x: u32, max_y: u32, z: u32) {
    if max_x > 0 && max_y > 0 && input_note(handle, rs2_ddk::INPUT_TOUCH, |i| i.touching = contact != 0) {
        crate::touch::report(handle, contact != 0, x.min(max_x), y.min(max_y), max_x, max_y, z.min(255));
    }
}

extern "C" fn ddk_input_wheel(handle: u32, v: i32, h: i32) {
    if input_live(handle, rs2_ddk::INPUT_POINTER) {
        crate::mouse::wheel(v, h);
    }
}

/// Whether a module's pointing device is registered (`mouse::present`).
pub fn input_pointer_present() -> bool {
    INPUTS.lock().iter().any(|i| i.kinds & rs2_ddk::INPUT_POINTER != 0)
}

/// How many touch screens modules registered (`TOUCH$`).
pub fn input_touch_count() -> u32 {
    INPUTS.lock().iter().filter(|i| i.kinds & rs2_ddk::INPUT_TOUCH != 0 && i.gate.is_open()).count() as u32
}

/// Timer tick: keyboards follow the lock keys.
pub fn input_tick(ticks: u64) {
    if ticks % 8 != 0 || crate::smp::this().index() != 0 {
        return;
    }
    let want = crate::drivers::hid::leds();
    // Called outside the lock (the module may send a key from set_leds).
    let calls: Vec<(InputServer, Arc<Gate>)> = {
        let Some(mut l) = INPUTS.try_lock() else { return };
        l.iter_mut()
            .filter(|i| i.kinds & rs2_ddk::INPUT_KEYBOARD != 0 && i.leds != want)
            .map(|i| {
                i.leds = want;
                (i.server.clone(), i.gate.clone())
            })
            .collect()
    };
    for (server, gate) in calls {
        let Some(_p) = gate.enter() else { continue };
        match server {
            InputServer::Module(ops, ctx) => unsafe { (ops.set_leds)(ctx as *mut c_void, want) },
            InputServer::Process(d, object) => d.input_leds(object, want),
        }
    }
}

// ---------------------------------------------------------------------
// The kernel's state (DDK 1.5).

unsafe extern "C" fn ddk_cmdline(buf: *mut u8, cap: usize) -> usize {
    let c = crate::boot_info().cmdline();
    if !buf.is_null() {
        let n = c.len().min(cap);
        unsafe { core::ptr::copy_nonoverlapping(c.as_ptr(), buf, n) };
    }
    c.len()
}

unsafe extern "C" fn ddk_framebuffer(out: *mut rs2_ddk::Framebuffer) -> bool {
    let Some(f) = crate::screen::framebuffer() else { return false };
    if !out.is_null() {
        unsafe {
            *out = rs2_ddk::Framebuffer { base: f.base, size: f.size, width: f.width, height: f.height, stride: f.stride, format: f.format }
        };
    }
    true
}

extern "C" fn ddk_tsc_per_ms() -> u64 {
    match crate::rtc::tsc_per_ms() {
        // (Boot modules start before it is measured: what the processor
        // says, or rather too long than too short.)
        0 => crate::apic::cpuid_tsc_per_ms().unwrap_or(5_000_000),
        n => n,
    }
}

extern "C" fn ddk_free_pages() -> u64 {
    crate::mm::phys::free_count()
}

extern "C" fn ddk_display_set_mode(width: u32, height: u32) -> bool {
    crate::display::set_mode(width, height)
}

unsafe extern "C" fn ddk_gpu3d_register(ops: *const rs2_ddk::Gpu3dOps, ctx: *mut c_void) -> bool {
    unsafe { gpu3d::register(ops, ctx) }
}

extern "C" fn ddk_gpu3d_signal() {
    gpu3d::wake_waiters();
}

extern "C" fn ddk_display_host_size_changed() {
    crate::display::host_size_changed();
}

/// The module with gate `id` is being unloaded: its display driver and
/// input devices go (the screen keeps the framebuffer it has).
pub fn detach_owner(id: u32) {
    gpu3d::detach_owner(id);
    usb::detach_owner(id);
    parport::detach_owner(id);
    isa_detach_owner(id);
    chardev::detach_owner(id);
    entropy::detach_owner(id);
    let mut d = DISPLAY.lock();
    if d.as_ref().is_some_and(|d| d.gate.id == id) {
        *d = None;
        DISPLAY_UPDATES.store(false, Ordering::Relaxed);
        crate::println!("ddk: module display driver removed");
    }
    drop(d);
    let gone: Vec<ModuleInput> = {
        let mut l = INPUTS.lock();
        let (g, stay) = core::mem::take(&mut *l).into_iter().partition(|i| i.gate.id == id);
        *l = stay;
        g
    };
    gone.iter().for_each(|i| i.let_go());
    let hook = {
        let mut a = AUX.lock();
        if a.as_ref().is_some_and(|h| h.gate.id == id) { a.take() } else { None }
    };
    drop(hook);
}

// Files.

unsafe extern "C" fn ddk_file_read(path: *const u8, path_len: usize, data: *mut *mut u8, len: *mut usize) -> bool {
    let path = unsafe { text(path, path_len) };
    let Some(f) = crate::fs::read_file(path) else { return false };
    let p = if f.is_empty() {
        core::ptr::null_mut()
    } else {
        // The module heap is the kernel heap: the module frees it with
        // the layout (len, 1).
        let p = unsafe { ddk_alloc(f.len(), 1) };
        if p.is_null() {
            return false;
        }
        unsafe { core::ptr::copy_nonoverlapping(f.as_ptr(), p, f.len()) };
        p
    };
    unsafe {
        *data = p;
        *len = f.len();
    }
    true
}

// WiFi chips.

/// A module's WiFi chip as a `net::wlan::WlanDriver`. Once its module is
/// unloading every call fails (NotReady) and it is gone.
struct ModuleWlan {
    name: String,
    ops: WlanOps,
    ctx: usize,
    gate: Arc<Gate>,
}

impl ModuleWlan {
    fn ctx(&self) -> *mut c_void {
        self.ctx as *mut c_void
    }
}

pub fn wlan_error(r: &WlanResult) -> Result<(), crate::net::wlan::WlanError> {
    use crate::net::wlan::WlanError as E;
    let t = String::from(r.text());
    Err(match r.code {
        rs2_ddk::WLAN_OK => return Ok(()),
        rs2_ddk::WLAN_E_NOT_READY => E::NotReady,
        rs2_ddk::WLAN_E_NO_FIRMWARE => E::NoFirmware(t),
        rs2_ddk::WLAN_E_TIMEOUT => E::Timeout(t),
        rs2_ddk::WLAN_E_REFUSED => E::Refused(t, r.detail as u16),
        rs2_ddk::WLAN_E_UNSUPPORTED => E::Unsupported,
        _ => E::Failed(t),
    })
}

fn wlan_bss(b: &wlan::ie::Bss) -> WlanBss {
    WlanBss {
        bssid: b.bssid,
        channel: b.channel,
        rssi: b.rssi,
        capability: b.capability,
        beacon_interval: b.beacon_interval,
        _reserved: 0,
        ies: b.ies.as_ptr(),
        ies_len: b.ies.len(),
    }
}

unsafe extern "C" fn wlan_bss_sink(sink: *mut c_void, b: *const WlanBss) {
    let v = unsafe { &mut *(sink as *mut Vec<wlan::ie::Bss>) };
    let b = unsafe { &*b };
    let ies = if b.ies.is_null() { &[][..] } else { unsafe { core::slice::from_raw_parts(b.ies, b.ies_len) } };
    v.push(wlan::ie::Bss::new(b.bssid, b.rssi, b.beacon_interval, b.capability, ies, b.channel));
}

unsafe extern "C" fn wlan_event_sink(sink: *mut c_void, kind: u32, detail: u32, data: *const u8, len: usize) {
    use crate::net::wlan::WlanEvent;
    let f = unsafe { &mut *(sink as *mut &mut dyn FnMut(WlanEvent)) };
    let d = if data.is_null() { &[][..] } else { unsafe { core::slice::from_raw_parts(data, len) } };
    f(match kind {
        rs2_ddk::WLAN_EVENT_FRAME => WlanEvent::Frame(d.to_vec()),
        rs2_ddk::WLAN_EVENT_DISCONNECTED => WlanEvent::Disconnected { why: String::from(unsafe { text(data, len) }), reason: detail as u16 },
        _ => WlanEvent::Other(detail),
    });
}

impl crate::net::wlan::WlanDriver for ModuleWlan {
    fn name(&self) -> String {
        self.name.clone()
    }

    fn caps(&self) -> crate::net::wlan::WlanCaps {
        let Some(_p) = self.gate.enter() else { return Default::default() };
        let c = unsafe { (self.ops.caps)(self.ctx()) };
        crate::net::wlan::WlanCaps {
            band_2ghz: c & rs2_ddk::WLAN_CAP_2GHZ != 0,
            band_5ghz: c & rs2_ddk::WLAN_CAP_5GHZ != 0,
            full_mac: c & rs2_ddk::WLAN_CAP_FULL_MAC != 0,
        }
    }

    fn mac_address(&self) -> [u8; 6] {
        let mut m = [0u8; 6];
        if let Some(_p) = self.gate.enter() {
            unsafe { (self.ops.mac)(self.ctx(), m.as_mut_ptr()) };
        }
        m
    }

    fn start(&self) -> Result<String, crate::net::wlan::WlanError> {
        let _p = self.gate.enter().ok_or(crate::net::wlan::WlanError::NotReady)?;
        let mut buf = alloc::vec![0u8; 512];
        let mut n = 0usize;
        let mut r = WlanResult::OK;
        unsafe { (self.ops.start)(self.ctx(), buf.as_mut_ptr(), buf.len(), &mut n, &mut r) };
        wlan_error(&r)?;
        Ok(String::from(unsafe { text(buf.as_ptr(), n.min(buf.len())) }))
    }

    fn scan(&self, req: &crate::net::wlan::ScanRequest) -> Result<Vec<wlan::ie::Bss>, crate::net::wlan::WlanError> {
        let _p = self.gate.enter().ok_or(crate::net::wlan::WlanError::NotReady)?;
        let mut found: Vec<wlan::ie::Bss> = Vec::new();
        let mut r = WlanResult::OK;
        unsafe { (self.ops.scan)(self.ctx(), req.ssid.as_ptr(), req.ssid.len(), wlan_bss_sink, &mut found as *mut _ as *mut c_void, &mut r) };
        wlan_error(&r)?;
        Ok(found)
    }

    fn diagnostics(&self) -> Vec<(String, String)> {
        let Some(_p) = self.gate.enter() else { return Vec::new() };
        let mut buf = alloc::vec![0u8; 1024];
        let n = unsafe { (self.ops.diagnostics)(self.ctx(), buf.as_mut_ptr(), buf.len()) };
        if n > buf.len() {
            buf.resize(n, 0);
            unsafe { (self.ops.diagnostics)(self.ctx(), buf.as_mut_ptr(), buf.len()) };
        }
        let t = unsafe { text(buf.as_ptr(), n.min(buf.len())) };
        t.lines().filter_map(|l| l.split_once('=')).map(|(k, v)| (String::from(k), String::from(v))).collect()
    }

    fn connect(&self, bss: &wlan::ie::Bss, rsn_ie: Option<&[u8]>) -> Result<u16, crate::net::wlan::WlanError> {
        let _p = self.gate.enter().ok_or(crate::net::wlan::WlanError::NotReady)?;
        let b = wlan_bss(bss);
        let (rp, rl) = rsn_ie.map_or((core::ptr::null(), 0), |r| (r.as_ptr(), r.len()));
        let mut aid = 0u16;
        let mut r = WlanResult::OK;
        unsafe { (self.ops.connect)(self.ctx(), &b, rp, rl, &mut aid, &mut r) };
        wlan_error(&r)?;
        Ok(aid)
    }

    fn disconnect(&self) {
        let Some(_p) = self.gate.enter() else { return };
        unsafe { (self.ops.disconnect)(self.ctx()) }
    }

    fn set_power_save(&self, on: bool) -> Result<(), crate::net::wlan::WlanError> {
        let _p = self.gate.enter().ok_or(crate::net::wlan::WlanError::NotReady)?;
        let mut r = WlanResult::OK;
        unsafe { (self.ops.set_power_save)(self.ctx(), on, &mut r) };
        wlan_error(&r)
    }

    fn set_key(&self, key: &crate::net::wlan::Key) -> Result<(), crate::net::wlan::WlanError> {
        let _p = self.gate.enter().ok_or(crate::net::wlan::WlanError::NotReady)?;
        let k = WlanKey {
            peer: key.peer,
            pairwise: key.pairwise,
            first: key.first,
            index: key.index,
            _reserved: [0; 7],
            rsc: key.rsc,
            key: key.key.as_ptr(),
            key_len: key.key.len(),
        };
        let mut r = WlanResult::OK;
        unsafe { (self.ops.set_key)(self.ctx(), &k, &mut r) };
        wlan_error(&r)
    }

    fn send(&self, frame: &[u8]) -> bool {
        let Some(_p) = self.gate.enter() else { return false };
        unsafe { (self.ops.send)(self.ctx(), frame.as_ptr(), frame.len()) }
    }

    fn flush_tx(&self, ms: u64) {
        let Some(_p) = self.gate.enter() else { return };
        unsafe { (self.ops.flush_tx)(self.ctx(), ms) }
    }

    fn poll(&self, f: &mut dyn FnMut(crate::net::wlan::WlanEvent)) {
        let Some(_p) = self.gate.enter() else { return };
        let mut f = f;
        unsafe { (self.ops.poll)(self.ctx(), wlan_event_sink, &mut f as *mut &mut dyn FnMut(crate::net::wlan::WlanEvent) as *mut c_void) }
    }

    fn gone(&self) -> bool {
        self.gate.enter().is_none()
    }
}

unsafe extern "C" fn ddk_wlan_register(ops: *const WlanOps, ctx: *mut c_void) -> bool {
    if ops.is_null() {
        return false;
    }
    if unsafe { (*ops).size } < core::mem::size_of::<WlanOps>() {
        crate::println!("ddk: wlan_register: operations table too small");
        return false;
    }
    let ops = unsafe { core::ptr::read(ops) };
    let Some(gate) = gate_of(ops.poll as usize) else {
        crate::println!("ddk: wlan_register: the table is not a module's");
        return false;
    };
    let mut buf = [0u8; 64];
    let n = unsafe { (ops.name)(ctx, buf.as_mut_ptr(), buf.len()) }.min(buf.len());
    let name = String::from(unsafe { text(buf.as_ptr(), n) });
    crate::net::wlan::register(Arc::new(ModuleWlan { name, ops, ctx: ctx as usize, gate }));
    true
}

extern "C" fn ddk_wlan_kick() {
    crate::net::wlan::kick();
}

unsafe extern "C" fn ddk_display_framebuffer(fb: *const rs2_ddk::Framebuffer) -> bool {
    !fb.is_null() && display::shows(unsafe { &*fb }, || Some(()))
}

unsafe extern "C" fn ddk_chardev_register(name: *const u8, len: usize, ops: *const rs2_ddk::CharOps, ctx: *mut c_void) -> bool {
    unsafe { chardev::register(text(name, len), ops, ctx) }
}

unsafe extern "C" fn ddk_parport_register(ops: *const rs2_ddk::ParportOps, ctx: *mut c_void) -> bool {
    unsafe { parport::register(ops, ctx) }
}

unsafe extern "C" fn ddk_usb_register(ops: *const rs2_ddk::UsbDriverOps, ctx: *mut c_void) -> bool {
    unsafe { usb::register(ops, ctx) }
}

unsafe extern "C" fn ddk_usb_control(dev: u64, setup: *const u8, data: *mut u8, timeout_ms: u64) -> i32 {
    unsafe { usb::control(dev, setup, data, timeout_ms) }
}

extern "C" fn ddk_usb_start(dev: u64, rx_size: usize) -> bool {
    usb::start_endpoints(dev, rx_size)
}

unsafe extern "C" fn ddk_usb_send(dev: u64, data: *const u8, len: usize) -> bool {
    unsafe { usb::send(dev, data, len) }
}

unsafe extern "C" fn ddk_usb_stream_start(dev: u64, stream: *const rs2_ddk::UsbStream) -> i32 {
    if stream.is_null() {
        return rs2_ddk::USB_FAILED;
    }
    usb::stream_start(dev, unsafe { &*stream })
}

unsafe extern "C" fn ddk_usb_stream_recv(dev: u64, buf: *mut u8, cap: usize, lens: *mut u32, max: usize) -> i32 {
    if buf.is_null() || lens.is_null() {
        return rs2_ddk::USB_FAILED;
    }
    usb::stream_receive(dev, unsafe { core::slice::from_raw_parts_mut(buf, cap) }, unsafe { core::slice::from_raw_parts_mut(lens, max) })
}

extern "C" fn ddk_usb_stream_stop(dev: u64) {
    crate::drivers::xhci::stream_stop(usb::handle(dev));
}

unsafe extern "C" fn ddk_usb_recv(dev: u64, buf: *mut u8, cap: usize) -> isize {
    unsafe { usb::recv(dev, buf, cap) }
}

// ACPI.

unsafe extern "C" fn ddk_acpi_device(hid: *const u8, len: usize, index: u32, out: *mut rs2_ddk::AcpiDevice) -> bool {
    let Some(d) = acpi_device(unsafe { text(hid, len) }, index) else { return false };
    if !out.is_null() {
        unsafe { *out = d };
    }
    true
}

/// A probe asked to be called again once threads run.
pub static PROBE_LATER: AtomicBool = AtomicBool::new(false);

extern "C" fn ddk_probe_later() -> bool {
    let early = !threads_run();
    if early {
        PROBE_LATER.store(true, Ordering::Release);
    }
    early
}

unsafe extern "C" fn ddk_acpi_try(line: *const u8, len: usize) {
    crate::acpipm::try_later(unsafe { text(line, len) });
}

extern "C" fn ddk_card_power(bus: u8, on: bool) -> bool {
    crate::acpipm::card_power(bus, on)
}

extern "C" fn ddk_acpi_second_screen(on: bool) {
    crate::acpipm::second_screen(on);
}

unsafe extern "C" fn ddk_acpi_i2c_hid(index: u32, out: *mut rs2_ddk::I2cHidInfo) -> i32 {
    let Some(all) = crate::acpipm::i2c_hid() else { return -1 };
    match all.get(index as usize) {
        Some(d) if !out.is_null() => {
            unsafe { *out = *d };
            1
        }
        _ => 0,
    }
}

/// The `index`-th present ACPI device `hid`: its ports and interrupt.
pub fn acpi_device(hid: &str, index: u32) -> Option<rs2_ddk::AcpiDevice> {
    let a = crate::acpi::devices().into_iter().filter(|a| !a.absent && a.hid.eq_ignore_ascii_case(hid)).nth(index as usize)?;
    let res = a.crs.as_deref().map(crate::resmgr::crs_resources).unwrap_or_default();
    let mut d = rs2_ddk::AcpiDevice { irq: rs2_ddk::PARPORT_NO_IRQ, ..Default::default() };
    for r in &res {
        match *r {
            crate::resmgr::Res::Io { base, len, .. } if (d.io_count as usize) < 4 => {
                d.io_base[d.io_count as usize] = base;
                d.io_len[d.io_count as usize] = len;
                d.io_count += 1;
            }
            crate::resmgr::Res::Irq { level, .. } if d.irq == rs2_ddk::PARPORT_NO_IRQ && level < 255 => d.irq = level as u8,
            _ => {}
        }
    }
    Some(d)
}

// ISA interrupt levels for modules: each level's module handlers (boxed
// `ModuleIrq`s, kept for good) behind one kernel handler.

static ISA: [SpinLock<Vec<usize>>; 16] = [const { SpinLock::new(Vec::new()) }; 16];
/// The level's kernel handler is `isa_entry` (it stays after unloading).
static ISA_OURS: [AtomicBool; 16] = [const { AtomicBool::new(false) }; 16];

fn isa_dispatch(level: usize) {
    let hs = ISA[level].lock().clone();
    for h in hs {
        module_irq(h);
    }
}

fn isa_entry<const N: usize>(_f: &mut crate::arch::idt::TrapFrame) {
    isa_dispatch(N)
}

const ISA_ENTRY: [fn(&mut crate::arch::idt::TrapFrame); 16] = [
    isa_entry::<0>,
    isa_entry::<1>,
    isa_entry::<2>,
    isa_entry::<3>,
    isa_entry::<4>,
    isa_entry::<5>,
    isa_entry::<6>,
    isa_entry::<7>,
    isa_entry::<8>,
    isa_entry::<9>,
    isa_entry::<10>,
    isa_entry::<11>,
    isa_entry::<12>,
    isa_entry::<13>,
    isa_entry::<14>,
    isa_entry::<15>,
];

unsafe extern "C" fn ddk_isa_irq_setup(level: u8, handler: IrqHandler, ctx: usize) -> bool {
    let Some(gate) = gate_of(handler as usize) else {
        crate::println!("ddk: isa_irq_setup: the handler is not in a module");
        return false;
    };
    isa_irq_add(level, handler, ctx, gate)
}

/// Have `handler` called on ISA interrupt `level`, as long as `gate` lets
/// interrupts in.
pub fn isa_irq_add(level: u8, handler: IrqHandler, ctx: usize, gate: Arc<Gate>) -> bool {
    if level == 0 || level == 2 || level >= 16 {
        return false;
    }
    let l = level as usize;
    let mut hs = ISA[l].lock();
    // A level the kernel uses itself (COM ports, the keyboard...) is not
    // shared; one modules use is.
    let ours = ISA_OURS[l].load(Ordering::Acquire);
    if !ours && crate::irq::registered(level) {
        return false;
    }
    let h = Box::into_raw(Box::new(ModuleIrq { handler, ctx, gate })) as usize;
    hs.push(h);
    drop(hs);
    if !ours {
        ISA_OURS[l].store(true, Ordering::Release);
        crate::irq::register(level, ISA_ENTRY[l]);
    }
    true
}

/// Take back what [`isa_irq_add`] put there with `ctx`. No handler uses it
/// afterwards. Thread context.
pub fn isa_irq_remove(level: u8, ctx: usize) {
    let mine: Vec<usize> = {
        let mut l = ISA[level as usize & 15].lock();
        let is = |h: usize| unsafe { &*(h as *const ModuleIrq) }.ctx == ctx;
        let v = l.iter().copied().filter(|&h| is(h)).collect();
        l.retain(|&h| !is(h));
        v
    };
    crate::msi::quiesce();
    for h in mine {
        drop(unsafe { Box::from_raw(h as *mut ModuleIrq) });
    }
}

/// A module is gone: its ISA handlers stop being called (the boxes stay:
/// a handler may be running on another CPU).
fn isa_detach_owner(id: u32) {
    for l in ISA.iter() {
        l.lock().retain(|&h| unsafe { &*(h as *const ModuleIrq) }.gate.id != id);
    }
}

// The calling thread.

extern "C" fn ddk_may_sleep() -> bool {
    crate::smp::this().irq_depth.load(Ordering::Relaxed) == 0
        && crate::sync::held_spin_locks() == 0
        && crate::task::sched::current_opt().is_some_and(|t| !t.is_idle())
}

extern "C" fn ddk_thread_interrupted() -> bool {
    crate::task::sched::current_opt().is_some_and(|t| t.exit_requested())
}

unsafe extern "C" fn ddk_entropy_register(ops: *const rs2_ddk::EntropyOps, ctx: *mut c_void) -> bool {
    unsafe { entropy::register(ops, ctx) }
}

unsafe extern "C" fn ddk_wlan_log(p: *const u8, len: usize) {
    crate::net::wlan::log(String::from(unsafe { text(p, len) }));
}
