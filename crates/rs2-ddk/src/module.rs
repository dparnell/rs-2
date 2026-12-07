//! The module side of the DDK: what a `.KMD` links against.
//!
//! A module is a `staticlib` built for `x86_64-unknown-none` with
//! `relocation-model=pic` and linked by rust-lld into a shared object
//! (docs/MODULES.md has the commands); the functions in [`crate::sys`] stay
//! undefined in it and the kernel's module loader resolves them.

use alloc::string::String;
use alloc::sync::Arc;
use core::alloc::{GlobalAlloc, Layout};
use core::cell::UnsafeCell;
use core::ffi::c_void;
use core::fmt::{self, Write};
use core::ops::{Deref, DerefMut};
use core::sync::atomic::{AtomicBool, Ordering};

use crate::sys;

// ---------------------------------------------------------------------
// Runtime: heap and panics.

struct KernelHeap;

unsafe impl GlobalAlloc for KernelHeap {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        unsafe { sys::ddk_alloc(l.size(), l.align()) }
    }

    unsafe fn alloc_zeroed(&self, l: Layout) -> *mut u8 {
        unsafe { sys::ddk_alloc_zeroed(l.size(), l.align()) }
    }

    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        unsafe { sys::ddk_free(p, l.size(), l.align()) }
    }

    unsafe fn realloc(&self, p: *mut u8, l: Layout, new_size: usize) -> *mut u8 {
        unsafe { sys::ddk_realloc(p, l.size(), l.align(), new_size) }
    }
}

#[global_allocator]
static HEAP: KernelHeap = KernelHeap;

/// Formats into a fixed buffer: the panic message must not need the heap.
struct StackBuf {
    buf: [u8; 512],
    len: usize,
}

impl Write for StackBuf {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        let n = s.len().min(self.buf.len() - self.len);
        self.buf[self.len..self.len + n].copy_from_slice(&s.as_bytes()[..n]);
        self.len += n;
        Ok(())
    }
}

#[panic_handler]
fn panic(info: &core::panic::PanicInfo) -> ! {
    let mut b = StackBuf { buf: [0; 512], len: 0 };
    let _ = write!(b, "{info}");
    unsafe { sys::ddk_panic(b.buf.as_ptr(), b.len) }
}

// ---------------------------------------------------------------------
// Logging.

/// Write text to the kernel log as it is.
pub fn log_str(s: &str) {
    unsafe { sys::ddk_log(s.as_ptr(), s.len()) }
}

/// Write a formatted line to the kernel log (one call, so lines from
/// several CPUs do not interleave).
pub fn log_fmt(args: fmt::Arguments) {
    let mut s = String::new();
    let _ = s.write_fmt(args);
    s.push('\n');
    log_str(&s);
}

/// `println!` for modules: a line in the kernel log.
#[macro_export]
macro_rules! log {
    ($($arg:tt)*) => { $crate::log_fmt(format_args!($($arg)*)) };
}

// ---------------------------------------------------------------------
// The module descriptor.

/// Declare the module: its name, an optional `init(args: &str) -> bool`,
/// and optionally the PCI functions it drives with
/// `probe(&pci::Device) -> bool` (true: the module took the device).
///
/// ```ignore
/// rs2_ddk::module! {
///     name: "PCNET",
///     init: init,
///     pci: [rs2_ddk::PciMatch::id(0x1022, 0x2000)],
///     probe: probe,
/// }
/// ```
#[macro_export]
macro_rules! module {
    (
        name: $name:expr
        $(, init: $init:path)?
        $(, pci: [$($m:expr),* $(,)?], probe: $probe:path)?
        $(,)?
    ) => {
        const __RS2_PCI: &[$crate::PciMatch] = &[$($($m),*)?];

        #[allow(non_upper_case_globals)]
        #[unsafe(no_mangle)]
        #[used]
        pub static rs2_module: $crate::ModuleInfo = $crate::ModuleInfo {
            magic: $crate::MODULE_MAGIC,
            major: $crate::DDK_MAJOR,
            minor: $crate::DDK_MINOR,
            size: core::mem::size_of::<$crate::ModuleInfo>() as u32,
            _reserved: 0,
            name: $name.as_ptr(),
            name_len: $name.len(),
            init: $crate::__module_init!($($init)?),
            pci_ids: __RS2_PCI.as_ptr(),
            pci_count: __RS2_PCI.len(),
            probe: $crate::__module_probe!($($probe)?),
        };
    };
}

#[doc(hidden)]
#[macro_export]
macro_rules! __module_init {
    () => {
        None
    };
    ($init:path) => {{
        unsafe extern "C" fn __rs2_init(args: *const u8, len: usize) -> i32 {
            let args = unsafe { core::str::from_utf8(core::slice::from_raw_parts(args, len)).unwrap_or("") };
            if $init(args) { 0 } else { 1 }
        }
        Some(__rs2_init)
    }};
}

#[doc(hidden)]
#[macro_export]
macro_rules! __module_probe {
    () => {
        None
    };
    ($probe:path) => {{
        unsafe extern "C" fn __rs2_probe(dev: *const $crate::PciDevice) -> i32 {
            let dev = $crate::pci::Device(unsafe { *dev });
            if $probe(&dev) { $crate::PROBE_TAKEN } else { $crate::PROBE_DECLINED }
        }
        Some(__rs2_probe)
    }};
}

// ---------------------------------------------------------------------
// Hardware access.

/// Port I/O. Ring 0: the instructions themselves, no kernel call.
pub mod port {
    use core::arch::asm;

    #[inline]
    pub unsafe fn inb(port: u16) -> u8 {
        let v: u8;
        unsafe { asm!("in al, dx", out("al") v, in("dx") port, options(nomem, nostack, preserves_flags)) };
        v
    }

    #[inline]
    pub unsafe fn inw(port: u16) -> u16 {
        let v: u16;
        unsafe { asm!("in ax, dx", out("ax") v, in("dx") port, options(nomem, nostack, preserves_flags)) };
        v
    }

    #[inline]
    pub unsafe fn inl(port: u16) -> u32 {
        let v: u32;
        unsafe { asm!("in eax, dx", out("eax") v, in("dx") port, options(nomem, nostack, preserves_flags)) };
        v
    }

    #[inline]
    pub unsafe fn outb(port: u16, v: u8) {
        unsafe { asm!("out dx, al", in("dx") port, in("al") v, options(nomem, nostack, preserves_flags)) };
    }

    #[inline]
    pub unsafe fn outw(port: u16, v: u16) {
        unsafe { asm!("out dx, ax", in("dx") port, in("ax") v, options(nomem, nostack, preserves_flags)) };
    }

    #[inline]
    pub unsafe fn outl(port: u16, v: u32) {
        unsafe { asm!("out dx, eax", in("dx") port, in("eax") v, options(nomem, nostack, preserves_flags)) };
    }
}

/// PCI configuration space.
pub mod pci {
    use alloc::string::String;

    use crate::{sys, PciDevice};

    /// A PCI function, with the kernel's `pci::Device` helpers.
    #[derive(Clone, Copy, Debug)]
    pub struct Device(pub PciDevice);

    impl core::ops::Deref for Device {
        type Target = PciDevice;
        fn deref(&self) -> &PciDevice {
            &self.0
        }
    }

    impl Device {
        pub fn read(&self, off: u8) -> u32 {
            unsafe { sys::ddk_pci_read32(self.bus, self.dev, self.func, off & 0xfc) }
        }

        pub fn write(&self, off: u8, v: u32) {
            unsafe { sys::ddk_pci_write32(self.bus, self.dev, self.func, off & 0xfc, v) }
        }

        pub fn read16(&self, off: u8) -> u16 {
            (self.read(off) >> ((off & 2) * 8)) as u16
        }

        pub fn write16(&self, off: u8, v: u16) {
            let shift = (off & 2) * 8;
            let old = self.read(off);
            self.write(off, (old & !(0xffff << shift)) | (v as u32) << shift);
        }

        /// Base address register `n`: the I/O port or memory address (a
        /// 64-bit BAR spans two).
        pub fn bar(&self, n: u8) -> u64 {
            let off = 0x10 + n * 4;
            let lo = self.read(off);
            if lo & 1 != 0 {
                return (lo & !3) as u64;
            }
            let mut addr = (lo & !0xf) as u64;
            if (lo >> 1) & 3 == 2 {
                addr |= (self.read(off + 4) as u64) << 32;
            }
            addr
        }

        /// Turn on I/O and memory decoding and bus mastering.
        pub fn enable(&self) {
            let cmd = self.read(0x04) & 0xffff;
            self.write(0x04, cmd | 0x7);
        }

        pub fn set_intx_disabled(&self, off: bool) {
            let cmd = self.read(0x04) & 0xffff;
            self.write(0x04, if off { cmd | 1 << 10 } else { cmd & !(1 << 10) });
        }

        /// The offset of capability `id` in the capability list.
        pub fn find_cap(&self, id: u8) -> Option<u8> {
            if self.read(0x04) >> 16 & 0x10 == 0 {
                return None;
            }
            let mut p = self.read(0x34) as u8 & 0xfc;
            for _ in 0..48 {
                if p < 0x40 {
                    return None;
                }
                let v = self.read(p);
                if v as u8 == id {
                    return Some(p);
                }
                p = (v >> 8) as u8 & 0xfc;
            }
            None
        }

        /// "00:03.0".
        pub fn bdf(&self) -> String {
            alloc::format!("{:02x}:{:02x}.{}", self.bus, self.dev, self.func)
        }
    }
}

/// The kernel's DDK version, `(major, minor)`.
pub fn kernel_version() -> (u16, u16) {
    let v = unsafe { sys::ddk_version() };
    ((v >> 16) as u16, v as u16)
}

/// The physical address of a kernel or module address (0 if unmapped).
pub fn virt_to_phys(p: *const u8) -> u64 {
    unsafe { sys::ddk_virt_to_phys(p) }
}

/// Map device memory uncached; returns the address of `phys`.
pub fn mmio_map(phys: u64, size: u64) -> *mut u8 {
    unsafe { sys::ddk_mmio_map(phys, size) }
}

/// Physically contiguous, zeroed memory for a device to read and write.
pub mod dma {
    use crate::sys;

    /// DMA memory, freed on drop.
    pub struct Dma {
        pub base: u64,
        bytes: usize,
    }

    unsafe impl Send for Dma {}
    unsafe impl Sync for Dma {}

    impl Dma {
        /// Below 4 GB (32-bit DMA).
        pub fn new(bytes: usize) -> Option<Dma> {
            Self::below(bytes, 1 << 32)
        }

        pub fn below(bytes: usize, limit: u64) -> Option<Dma> {
            let bytes = bytes.max(1);
            match unsafe { sys::ddk_dma_alloc(bytes, limit) } {
                0 => None,
                base => Some(Dma { base, bytes }),
            }
        }

        pub fn len(&self) -> usize {
            self.bytes
        }

        pub fn is_empty(&self) -> bool {
            self.bytes == 0
        }

        pub fn ptr(&self, off: usize) -> *mut u8 {
            unsafe { sys::ddk_phys_to_virt(self.base + off as u64) }
        }

        pub fn addr(&self, off: usize) -> u64 {
            self.base + off as u64
        }

        pub fn bytes(&self, off: usize, len: usize) -> &[u8] {
            unsafe { core::slice::from_raw_parts(self.ptr(off), len) }
        }

        pub fn write(&self, off: usize, data: &[u8]) {
            unsafe { core::ptr::copy_nonoverlapping(data.as_ptr(), self.ptr(off), data.len()) };
        }
    }

    impl Drop for Dma {
        fn drop(&mut self) {
            unsafe { sys::ddk_dma_free(self.base, self.bytes) }
        }
    }
}

/// Interrupts.
pub mod irq {
    use crate::{pci, sys, IrqHandler, IrqInfo};

    /// Deliver `dev`'s interrupt to `handler(ctx)`, trying the kinds in
    /// `want` (`IRQ_WANT_*`). `None`: no interrupt, poll.
    pub fn setup(dev: &pci::Device, want: u32, handler: IrqHandler, ctx: usize) -> Option<IrqInfo> {
        let mut info = IrqInfo::default();
        unsafe { sys::ddk_irq_setup(&dev.0, want, handler, ctx, &mut info) }.then_some(info)
    }
}

// ---------------------------------------------------------------------
// Time, threads, events.

pub mod time {
    use crate::sys;

    pub fn uptime_ms() -> u64 {
        unsafe { sys::ddk_uptime_ms() }
    }

    /// Block the calling thread.
    pub fn sleep_ms(ms: u64) {
        unsafe { sys::ddk_sleep_ms(ms) }
    }

    /// Wait without blocking.
    pub fn delay_ms(ms: u64) {
        unsafe { sys::ddk_delay_ms(ms) }
    }

    pub fn yield_now() {
        unsafe { sys::ddk_yield() }
    }
}

pub mod thread {
    use alloc::boxed::Box;

    use crate::sys;

    type Job = Box<dyn FnOnce() + Send>;

    unsafe extern "C" fn entry(ctx: usize) {
        let job = unsafe { Box::from_raw(ctx as *mut Job) };
        job();
    }

    /// Start a kernel thread running `f`.
    pub fn spawn(name: &str, f: impl FnOnce() + Send + 'static) -> bool {
        let job: Box<Job> = Box::new(Box::new(f));
        let ctx = Box::into_raw(job) as usize;
        let ok = unsafe { sys::ddk_thread_spawn(name.as_ptr(), name.len(), entry, ctx) };
        if !ok {
            drop(unsafe { Box::from_raw(ctx as *mut Job) });
        }
        ok
    }
}

/// An auto-reset event: `signal` (also from an interrupt handler) lets one
/// `wait` return.
pub struct Event(*mut c_void);

unsafe impl Send for Event {}
unsafe impl Sync for Event {}

impl Event {
    pub fn new() -> Option<Event> {
        let h = unsafe { sys::ddk_event_new() };
        (!h.is_null()).then_some(Event(h))
    }

    pub fn signal(&self) {
        unsafe { sys::ddk_event_signal(self.0) }
    }

    /// False on timeout or when the thread is asked to end.
    pub fn wait(&self, timeout_ms: u64) -> bool {
        unsafe { sys::ddk_event_wait(self.0, timeout_ms) }
    }
}

impl Drop for Event {
    fn drop(&mut self) {
        unsafe { sys::ddk_event_free(self.0) }
    }
}

// ---------------------------------------------------------------------
// Locking.

pub mod sync {
    use super::*;

    /// A spin lock that disables interrupts while held, as the kernel's:
    /// it can be shared between thread context and interrupt handlers,
    /// and the holder must not block.
    pub struct SpinLock<T> {
        locked: AtomicBool,
        value: UnsafeCell<T>,
    }

    unsafe impl<T: Send> Sync for SpinLock<T> {}
    unsafe impl<T: Send> Send for SpinLock<T> {}

    impl<T> SpinLock<T> {
        pub const fn new(value: T) -> Self {
            Self { locked: AtomicBool::new(false), value: UnsafeCell::new(value) }
        }

        pub fn lock(&self) -> SpinGuard<'_, T> {
            let irq = unsafe { sys::ddk_spin_enter() };
            while self.locked.compare_exchange_weak(false, true, Ordering::Acquire, Ordering::Relaxed).is_err() {
                while self.locked.load(Ordering::Relaxed) {
                    core::hint::spin_loop();
                    unsafe { sys::ddk_spin_relax() };
                }
            }
            SpinGuard { lock: self, irq }
        }

        pub fn try_lock(&self) -> Option<SpinGuard<'_, T>> {
            let irq = unsafe { sys::ddk_spin_enter() };
            if self.locked.compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed).is_ok() {
                Some(SpinGuard { lock: self, irq })
            } else {
                unsafe { sys::ddk_spin_exit(irq) };
                None
            }
        }
    }

    pub struct SpinGuard<'a, T> {
        lock: &'a SpinLock<T>,
        irq: bool,
    }

    impl<T> Deref for SpinGuard<'_, T> {
        type Target = T;
        fn deref(&self) -> &T {
            unsafe { &*self.lock.value.get() }
        }
    }

    impl<T> DerefMut for SpinGuard<'_, T> {
        fn deref_mut(&mut self) -> &mut T {
            unsafe { &mut *self.lock.value.get() }
        }
    }

    impl<T> Drop for SpinGuard<'_, T> {
        fn drop(&mut self) {
            self.lock.locked.store(false, Ordering::Release);
            unsafe { sys::ddk_spin_exit(self.irq) };
        }
    }
}

// ---------------------------------------------------------------------
// Network adapters.

pub mod net {
    use super::*;
    use crate::{NicOps, RxSink};

    /// A network adapter, as the kernel's `net::Nic` trait.
    pub trait Nic: Send + Sync + 'static {
        /// "pcnet Am79C973 00:03.0".
        fn name(&self) -> String;
        fn mac(&self) -> [u8; 6];
        fn link_up(&self) -> bool;
        fn mtu(&self) -> usize {
            1500
        }
        /// Queue a frame (without FCS); false if the transmit ring is full.
        fn send(&self, frame: &[u8]) -> bool;
        /// Hand every received frame to `f`; returns how many there were.
        fn receive(&self, f: &mut dyn FnMut(&[u8])) -> usize;
        /// Frames are waiting. Called from the timer interrupt: must not
        /// block or spin on a lock (`try_lock` only).
        fn rx_pending(&self) -> bool;
        /// The adapter interrupts on receive (and calls [`kick`]).
        fn interrupt_driven(&self) -> bool {
            false
        }
        /// The adapter was removed.
        fn gone(&self) -> bool {
            false
        }
    }

    unsafe fn this<'a, N: Nic>(ctx: *mut c_void) -> &'a N {
        unsafe { &*(ctx as *const N) }
    }

    unsafe extern "C" fn name<N: Nic>(ctx: *mut c_void, buf: *mut u8, cap: usize) -> usize {
        let n = unsafe { this::<N>(ctx) }.name();
        // Cut at a character boundary.
        let mut len = n.len().min(cap);
        while !n.is_char_boundary(len) {
            len -= 1;
        }
        unsafe { core::ptr::copy_nonoverlapping(n.as_ptr(), buf, len) };
        len
    }

    unsafe extern "C" fn mac<N: Nic>(ctx: *mut c_void, out: *mut u8) {
        let m = unsafe { this::<N>(ctx) }.mac();
        unsafe { core::ptr::copy_nonoverlapping(m.as_ptr(), out, 6) };
    }

    unsafe extern "C" fn link_up<N: Nic>(ctx: *mut c_void) -> bool {
        unsafe { this::<N>(ctx) }.link_up()
    }

    unsafe extern "C" fn mtu<N: Nic>(ctx: *mut c_void) -> usize {
        unsafe { this::<N>(ctx) }.mtu()
    }

    unsafe extern "C" fn send<N: Nic>(ctx: *mut c_void, frame: *const u8, len: usize) -> bool {
        unsafe { this::<N>(ctx).send(core::slice::from_raw_parts(frame, len)) }
    }

    unsafe extern "C" fn receive<N: Nic>(ctx: *mut c_void, sink: RxSink, sink_ctx: *mut c_void) -> usize {
        unsafe { this::<N>(ctx) }.receive(&mut |f: &[u8]| unsafe { sink(sink_ctx, f.as_ptr(), f.len()) })
    }

    unsafe extern "C" fn rx_pending<N: Nic>(ctx: *mut c_void) -> bool {
        unsafe { this::<N>(ctx) }.rx_pending()
    }

    unsafe extern "C" fn interrupt_driven<N: Nic>(ctx: *mut c_void) -> bool {
        unsafe { this::<N>(ctx) }.interrupt_driven()
    }

    unsafe extern "C" fn gone<N: Nic>(ctx: *mut c_void) -> bool {
        unsafe { this::<N>(ctx) }.gone()
    }

    /// Hand `nic` to the network layer. The kernel keeps it for good.
    pub fn register<N: Nic>(nic: Arc<N>) -> bool {
        let ops = NicOps {
            size: core::mem::size_of::<NicOps>(),
            name: name::<N>,
            mac: mac::<N>,
            link_up: link_up::<N>,
            mtu: mtu::<N>,
            send: send::<N>,
            receive: receive::<N>,
            rx_pending: rx_pending::<N>,
            interrupt_driven: interrupt_driven::<N>,
            gone: gone::<N>,
        };
        let ctx = Arc::into_raw(nic) as *mut c_void;
        let ok = unsafe { sys::ddk_net_register(&ops, ctx) };
        if !ok {
            drop(unsafe { Arc::from_raw(ctx as *const N) });
        }
        ok
    }

    /// Frames arrived: wake the network thread (also from an interrupt
    /// handler).
    pub fn kick() {
        unsafe { sys::ddk_net_kick() }
    }
}
