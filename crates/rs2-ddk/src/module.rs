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
        $(, exit: $exit:path)?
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
            exit: $crate::__module_exit!($($exit)?),
            cleanup: $crate::__module_cleanup!($($exit)?),
        };
    };
}

#[doc(hidden)]
#[macro_export]
macro_rules! __module_exit {
    () => {
        None
    };
    ($exit:path) => {{
        unsafe extern "C" fn __rs2_exit() {
            $exit()
        }
        Some(__rs2_exit)
    }};
}

#[doc(hidden)]
#[macro_export]
macro_rules! __module_cleanup {
    () => {
        None
    };
    ($exit:path) => {{
        unsafe extern "C" fn __rs2_cleanup() {
            $crate::release_registered();
        }
        Some(__rs2_cleanup)
    }};
}

/// Objects handed to the kernel (a NIC, a sound output, a disk): the
/// context pointer and what frees it, freed on unloading
/// ([`ModuleInfo::cleanup`], after the kernel has let go of them).
static REGISTERED: sync::SpinLock<alloc::vec::Vec<(usize, unsafe fn(usize))>> = sync::SpinLock::new(alloc::vec::Vec::new());

pub(crate) fn keep_registered(ctx: usize, free: unsafe fn(usize)) {
    REGISTERED.lock().push((ctx, free));
}

/// Free every object registered with the kernel (the module is being
/// unloaded and the kernel calls none of them any more).
#[doc(hidden)]
pub fn release_registered() {
    let all = core::mem::take(&mut *REGISTERED.lock());
    for (ctx, free) in all {
        unsafe { free(ctx) };
    }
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

    /// DDK 2.1. Deliver ISA interrupt level `level` to `handler(ctx)`:
    /// false if the kernel uses the level (modules may share one).
    pub fn setup_isa(level: u8, handler: IrqHandler, ctx: usize) -> bool {
        unsafe { sys::ddk_isa_irq_setup(level, handler, ctx) }
    }
}

/// The ACPI namespace (DDK 2.1).
pub mod acpi {
    use crate::{sys, AcpiDevice, I2cHidInfo};

    /// DDK 2.5. The `index`-th HID device on an I2C bus (a touchpad, a touch
    /// screen); waits until ACPI knows. Threads only.
    pub fn i2c_hid(index: u32) -> Option<I2cHidInfo> {
        let mut out = I2cHidInfo::default();
        loop {
            match unsafe { sys::ddk_acpi_i2c_hid(index, &mut out) } {
                1 => return Some(out),
                -1 if !super::thread::stopping() => super::time::sleep_ms(50),
                _ => return None,
            }
        }
    }

    /// DDK 2.6. For writing a driver: call `PATH[,argument...]` and log what
    /// it returns (see `ddk_acpi_try`). Does not wait.
    pub fn try_method(line: &str) {
        unsafe { sys::ddk_acpi_try(line.as_ptr(), line.len()) }
    }

    /// DDK 2.6. Have the power of the card on PCI bus `bus` cut (soon), or
    /// given back (waits; see `ddk_card_power`).
    pub fn card_power(bus: u8, on: bool) -> bool {
        unsafe { sys::ddk_card_power(bus, on) }
    }

    /// DDK 2.6. Ask the firmware to turn the light of a laptop's second
    /// built-in screen on or off. Does not wait.
    pub fn second_screen(on: bool) {
        unsafe { sys::ddk_acpi_second_screen(on) }
    }

    /// The `index`-th present device whose _HID is `hid`, with the I/O
    /// ranges and interrupt of its current resources.
    pub fn device(hid: &str, index: u32) -> Option<AcpiDevice> {
        let mut out = AcpiDevice::default();
        unsafe { sys::ddk_acpi_device(hid.as_ptr(), hid.len(), index, &mut out) }.then_some(out)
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

    /// The calling thread (one the module started) is asked to end: the
    /// module is being unloaded.
    pub fn stopping() -> bool {
        unsafe { sys::ddk_thread_stopping() }
    }

    /// DDK 2.1. Whether the calling code may sleep (a thread, no spin
    /// lock held, not an interrupt handler).
    pub fn may_sleep() -> bool {
        unsafe { sys::ddk_may_sleep() }
    }

    /// DDK 2.1. Whether the calling thread (any thread, a program's too)
    /// was asked to end: long waits give up.
    pub fn interrupted() -> bool {
        unsafe { sys::ddk_thread_interrupted() }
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

    pub use super::mutex::{Mutex, MutexGuard};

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

/// A lock whose holder may sleep (a command that waits for a chip for
/// seconds): waiters sleep in 1 ms steps. Not for interrupt handlers.
pub mod mutex {
    use super::*;

    pub struct Mutex<T> {
        locked: AtomicBool,
        value: UnsafeCell<T>,
    }

    unsafe impl<T: Send> Sync for Mutex<T> {}
    unsafe impl<T: Send> Send for Mutex<T> {}

    impl<T> Mutex<T> {
        pub const fn new(value: T) -> Self {
            Self { locked: AtomicBool::new(false), value: UnsafeCell::new(value) }
        }

        pub fn lock(&self) -> MutexGuard<'_, T> {
            let mut spins = 0u32;
            while self.locked.compare_exchange_weak(false, true, Ordering::Acquire, Ordering::Relaxed).is_err() {
                spins += 1;
                if spins < 64 {
                    core::hint::spin_loop();
                } else {
                    crate::time::sleep_ms(1);
                }
            }
            MutexGuard { lock: self }
        }
    }

    pub struct MutexGuard<'a, T> {
        lock: &'a Mutex<T>,
    }

    impl<T> Deref for MutexGuard<'_, T> {
        type Target = T;
        fn deref(&self) -> &T {
            unsafe { &*self.lock.value.get() }
        }
    }

    impl<T> DerefMut for MutexGuard<'_, T> {
        fn deref_mut(&mut self) -> &mut T {
            unsafe { &mut *self.lock.value.get() }
        }
    }

    impl<T> Drop for MutexGuard<'_, T> {
        fn drop(&mut self) {
            self.lock.locked.store(false, Ordering::Release);
        }
    }
}

pub use mutex::{Mutex, MutexGuard};

// ---------------------------------------------------------------------
// Files.

pub mod fs {
    use alloc::vec::Vec;

    use crate::sys;

    /// A whole file (`C:\RS2\FIRMWARE\...`), DDK 1.6; None if it cannot
    /// be read (no such file, or no file system yet: read firmware from a
    /// thread, not while probing).
    pub fn read(path: &str) -> Option<Vec<u8>> {
        let (mut p, mut n) = (core::ptr::null_mut(), 0usize);
        if !unsafe { sys::ddk_file_read(path.as_ptr(), path.len(), &mut p, &mut n) } {
            return None;
        }
        if n == 0 || p.is_null() {
            return Some(Vec::new());
        }
        // From the module heap with the layout (n, 1): a Vec owns it.
        Some(unsafe { Vec::from_raw_parts(p, n, n) })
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
        if ok {
            unsafe fn free<N>(c: usize) {
                drop(unsafe { Arc::from_raw(c as *const N) });
            }
            crate::module::keep_registered(ctx as usize, free::<N>);
        } else {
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

/// Sound: a driver's output and input rings, handed to the kernel's mixer.
pub mod audio {
    use alloc::boxed::Box;
    use alloc::string::String;
    use core::ffi::c_void;

    use crate::{sys, AudioInOps, AudioOutOps};
    pub use crate::{AUDIO_RING_FRAMES as RING_FRAMES, AUDIO_SOURCE_LINE as SOURCE_LINE, AUDIO_SOURCE_MIC as SOURCE_MIC};

    /// A sound output, as the kernel's `audio::AudioOut`. The mixer calls
    /// it from the timer interrupt: nothing may block.
    pub trait Output: Send + 'static {
        /// The ring of [`RING_FRAMES`] interleaved stereo samples; the
        /// same memory every time.
        fn ring(&mut self) -> &mut [i16];
        fn position(&self) -> usize;
        fn running(&self) -> bool;
        fn rate(&self) -> u32;
        fn start(&mut self);
        fn stop(&mut self);
        fn diag(&self) -> String {
            String::new()
        }
    }

    /// A sound input, as the kernel's `audio::AudioIn`.
    pub trait Input: Send + 'static {
        fn ring(&self) -> &[i16];
        fn position(&self) -> usize;
        fn running(&self) -> bool;
        fn rate(&self) -> u32;
        fn start(&mut self);
        fn stop(&mut self);
        fn sources(&self) -> u32;
        fn set_source(&mut self, source: u32) -> u32;
        fn diag(&self) -> String {
            String::new()
        }
    }

    fn copy_text(t: &str, buf: *mut u8, cap: usize) -> usize {
        let mut len = t.len().min(cap);
        while !t.is_char_boundary(len) {
            len -= 1;
        }
        unsafe { core::ptr::copy_nonoverlapping(t.as_ptr(), buf, len) };
        len
    }

    unsafe fn out<'a, O: Output>(ctx: *mut c_void) -> &'a mut O {
        unsafe { &mut *(ctx as *mut O) }
    }
    unsafe fn inp<'a, I: Input>(ctx: *mut c_void) -> &'a mut I {
        unsafe { &mut *(ctx as *mut I) }
    }

    unsafe extern "C" fn o_ring<O: Output>(c: *mut c_void) -> *mut i16 {
        unsafe { out::<O>(c) }.ring().as_mut_ptr()
    }
    unsafe extern "C" fn o_position<O: Output>(c: *mut c_void) -> usize {
        unsafe { out::<O>(c) }.position()
    }
    unsafe extern "C" fn o_running<O: Output>(c: *mut c_void) -> bool {
        unsafe { out::<O>(c) }.running()
    }
    unsafe extern "C" fn o_rate<O: Output>(c: *mut c_void) -> u32 {
        unsafe { out::<O>(c) }.rate()
    }
    unsafe extern "C" fn o_start<O: Output>(c: *mut c_void) {
        unsafe { out::<O>(c) }.start()
    }
    unsafe extern "C" fn o_stop<O: Output>(c: *mut c_void) {
        unsafe { out::<O>(c) }.stop()
    }
    unsafe extern "C" fn o_diag<O: Output>(c: *mut c_void, buf: *mut u8, cap: usize) -> usize {
        copy_text(&unsafe { out::<O>(c) }.diag(), buf, cap)
    }

    unsafe extern "C" fn i_ring<I: Input>(c: *mut c_void) -> *const i16 {
        unsafe { inp::<I>(c) }.ring().as_ptr()
    }
    unsafe extern "C" fn i_position<I: Input>(c: *mut c_void) -> usize {
        unsafe { inp::<I>(c) }.position()
    }
    unsafe extern "C" fn i_running<I: Input>(c: *mut c_void) -> bool {
        unsafe { inp::<I>(c) }.running()
    }
    unsafe extern "C" fn i_rate<I: Input>(c: *mut c_void) -> u32 {
        unsafe { inp::<I>(c) }.rate()
    }
    unsafe extern "C" fn i_start<I: Input>(c: *mut c_void) {
        unsafe { inp::<I>(c) }.start()
    }
    unsafe extern "C" fn i_stop<I: Input>(c: *mut c_void) {
        unsafe { inp::<I>(c) }.stop()
    }
    unsafe extern "C" fn i_sources<I: Input>(c: *mut c_void) -> u32 {
        unsafe { inp::<I>(c) }.sources()
    }
    unsafe extern "C" fn i_set_source<I: Input>(c: *mut c_void, s: u32) -> u32 {
        unsafe { inp::<I>(c) }.set_source(s)
    }
    unsafe extern "C" fn i_diag<I: Input>(c: *mut c_void, buf: *mut u8, cap: usize) -> usize {
        copy_text(&unsafe { inp::<I>(c) }.diag(), buf, cap)
    }

    /// Whether a sound device is in use already.
    pub fn present() -> bool {
        unsafe { sys::ddk_audio_present() }
    }

    /// Hand `output` and `input` to the mixer, which keeps them for good.
    /// False (and both dropped) when another sound device is in use.
    pub fn register<O: Output, I: Input>(output: O, input: Option<I>) -> bool {
        let o_ops = AudioOutOps {
            size: core::mem::size_of::<AudioOutOps>(),
            ring: o_ring::<O>,
            position: o_position::<O>,
            running: o_running::<O>,
            rate: o_rate::<O>,
            start: o_start::<O>,
            stop: o_stop::<O>,
            diag: o_diag::<O>,
        };
        let i_ops = AudioInOps {
            size: core::mem::size_of::<AudioInOps>(),
            ring: i_ring::<I>,
            position: i_position::<I>,
            running: i_running::<I>,
            rate: i_rate::<I>,
            start: i_start::<I>,
            stop: i_stop::<I>,
            sources: i_sources::<I>,
            set_source: i_set_source::<I>,
            diag: i_diag::<I>,
        };
        let oc = Box::into_raw(Box::new(output)) as *mut c_void;
        let ic = input.map_or(core::ptr::null_mut(), |i| Box::into_raw(Box::new(i)) as *mut c_void);
        let ip: *const AudioInOps = if ic.is_null() { core::ptr::null() } else { &i_ops };
        let ok = unsafe { sys::ddk_audio_register(&o_ops, oc, ip, ic) };
        if ok {
            unsafe fn free<T>(c: usize) {
                drop(unsafe { Box::from_raw(c as *mut T) });
            }
            crate::module::keep_registered(oc as usize, free::<O>);
            if !ic.is_null() {
                crate::module::keep_registered(ic as usize, free::<I>);
            }
        } else {
            drop(unsafe { Box::from_raw(oc as *mut O) });
            if !ic.is_null() {
                drop(unsafe { Box::from_raw(ic as *mut I) });
            }
        }
        ok
    }
}

/// Disks and CD drives.
pub mod block {
    use alloc::sync::Arc;
    use core::ffi::c_void;

    use crate::{sys, BlockOps};
    pub use crate::{BLOCK_ERROR_NOT_FOUND, BLOCK_ERROR_NOT_READY, BLOCK_ERROR_READ, BLOCK_ERROR_WRITE};

    /// A disk, as the kernel's `fs::block::BlockDev`. Errors are OS/2
    /// error codes.
    pub trait Disk: Send + Sync + 'static {
        fn sector_size(&self) -> usize;
        fn sector_count(&self) -> u64;
        /// Read whole sectors from `lba` into `buf`.
        fn read(&self, lba: u64, buf: &mut [u8]) -> Result<(), u32>;
        fn write(&self, lba: u64, buf: &[u8]) -> Result<(), u32>;
        fn flush(&self) -> Result<(), u32> {
            Ok(())
        }
    }

    unsafe fn this<'a, D: Disk>(ctx: *mut c_void) -> &'a D {
        unsafe { &*(ctx as *const D) }
    }

    fn code(r: Result<(), u32>) -> u32 {
        match r {
            Ok(()) => 0,
            Err(0) => BLOCK_ERROR_NOT_FOUND,
            Err(e) => e,
        }
    }

    unsafe extern "C" fn sector_size<D: Disk>(c: *mut c_void) -> usize {
        unsafe { this::<D>(c) }.sector_size()
    }
    unsafe extern "C" fn sector_count<D: Disk>(c: *mut c_void) -> u64 {
        unsafe { this::<D>(c) }.sector_count()
    }
    unsafe extern "C" fn read<D: Disk>(c: *mut c_void, lba: u64, buf: *mut u8, len: usize) -> u32 {
        code(unsafe { this::<D>(c).read(lba, core::slice::from_raw_parts_mut(buf, len)) })
    }
    unsafe extern "C" fn write<D: Disk>(c: *mut c_void, lba: u64, buf: *const u8, len: usize) -> u32 {
        code(unsafe { this::<D>(c).write(lba, core::slice::from_raw_parts(buf, len)) })
    }
    unsafe extern "C" fn flush<D: Disk>(c: *mut c_void) -> u32 {
        code(unsafe { this::<D>(c) }.flush())
    }

    /// Hand `disk` to the kernel (`optical`: a CD drive), which keeps it
    /// for good.
    pub fn register<D: Disk>(disk: Arc<D>, optical: bool) -> bool {
        let ops = BlockOps {
            size: core::mem::size_of::<BlockOps>(),
            sector_size: sector_size::<D>,
            sector_count: sector_count::<D>,
            read: read::<D>,
            write: write::<D>,
            flush: flush::<D>,
        };
        let ctx = Arc::into_raw(disk) as *mut c_void;
        let ok = unsafe { sys::ddk_block_register(&ops, ctx, optical) };
        if ok {
            unsafe fn free<D>(c: usize) {
                drop(unsafe { Arc::from_raw(c as *const D) });
            }
            crate::module::keep_registered(ctx as usize, free::<D>);
        } else {
            drop(unsafe { Arc::from_raw(ctx as *const D) });
        }
        ok
    }
}

/// Display adapters (DDK 1.3).
pub mod display {
    use alloc::boxed::Box;
    use alloc::vec::Vec;
    use core::ffi::c_void;

    pub use crate::{Framebuffer, FB_BGRX, FB_RGBX};
    use crate::{sys, DisplayOps};

    /// A display adapter, as the kernel uses it.
    pub trait Display: Send + Sync + 'static {
        /// The modes (width, height) it can show.
        fn modes(&self) -> Vec<(u32, u32)>;
        /// Switch to `width` x `height` at 32 bits per pixel.
        fn set_mode(&self, width: u32, height: u32) -> Option<Framebuffer>;
        /// The memory PM may map (physical address, size).
        fn pm_area(&self) -> Option<(u64, u64)>;
        /// DDK 1.5: the display's own resolution (a panel's), if it has one.
        fn preferred(&self) -> Option<(u32, u32)> {
            None
        }
        /// DDK 2.6: the desktop's rows on the main screen, if the mode goes
        /// on on a second one below it.
        fn main_rows(&self) -> Option<u32> {
            None
        }
        /// Whether it has a hardware pointer ([`Display::define_cursor`],
        /// [`Display::move_cursor`]).
        const CURSOR: bool = false;
        /// Make `pixels` (0xAARRGGBB, `w` x `h`, hot spot `hx`, `hy`) the
        /// pointer.
        fn define_cursor(&self, _w: u32, _h: u32, _hx: u32, _hy: u32, _pixels: &[u32]) -> bool {
            false
        }
        /// From the timer interrupt: must not wait.
        fn move_cursor(&self, _x: u32, _y: u32, _visible: bool) {}
        /// Whether the adapter must be told what changed
        /// ([`Display::update`]).
        const UPDATE: bool = false;
        /// Show the rectangle (`x`, `y`, `w`, `h`) of the framebuffer;
        /// false: try again later. From the timer interrupt: must not wait.
        fn update(&self, _x: u32, _y: u32, _w: u32, _h: u32) -> bool {
            true
        }
    }

    unsafe fn this<'a, D: Display>(ctx: *mut c_void) -> &'a D {
        unsafe { &*(ctx as *const D) }
    }

    unsafe extern "C" fn modes<D: Display>(c: *mut c_void, out: *mut [u32; 2], max: usize) -> usize {
        let m = unsafe { this::<D>(c) }.modes();
        let n = m.len().min(max);
        for (i, &(w, h)) in m.iter().take(n).enumerate() {
            unsafe { out.add(i).write([w, h]) };
        }
        n
    }
    unsafe extern "C" fn set_mode<D: Display>(c: *mut c_void, w: u32, h: u32, fb: *mut Framebuffer) -> bool {
        match unsafe { this::<D>(c) }.set_mode(w, h) {
            Some(f) => {
                unsafe { fb.write(f) };
                true
            }
            None => false,
        }
    }
    unsafe extern "C" fn pm_area<D: Display>(c: *mut c_void, phys: *mut u64, size: *mut u64) -> bool {
        match unsafe { this::<D>(c) }.pm_area() {
            Some((p, n)) => {
                unsafe {
                    phys.write(p);
                    size.write(n);
                }
                true
            }
            None => false,
        }
    }

    unsafe extern "C" fn main_rows<D: Display>(c: *mut c_void) -> u32 {
        unsafe { this::<D>(c) }.main_rows().unwrap_or(0)
    }

    unsafe extern "C" fn preferred<D: Display>(c: *mut c_void, w: *mut u32, h: *mut u32) -> bool {
        match unsafe { this::<D>(c) }.preferred() {
            Some((pw, ph)) => {
                unsafe {
                    w.write(pw);
                    h.write(ph);
                }
                true
            }
            None => false,
        }
    }
    unsafe extern "C" fn define_cursor<D: Display>(c: *mut c_void, w: u32, h: u32, hx: u32, hy: u32, p: *const u32) -> bool {
        let pixels = unsafe { core::slice::from_raw_parts(p, (w * h) as usize) };
        unsafe { this::<D>(c) }.define_cursor(w, h, hx, hy, pixels)
    }
    unsafe extern "C" fn move_cursor<D: Display>(c: *mut c_void, x: u32, y: u32, visible: bool) {
        unsafe { this::<D>(c) }.move_cursor(x, y, visible)
    }
    unsafe extern "C" fn update<D: Display>(c: *mut c_void, x: u32, y: u32, w: u32, h: u32) -> bool {
        unsafe { this::<D>(c) }.update(x, y, w, h)
    }

    /// Hand `display` to the kernel, which keeps it for good. False when
    /// another display driver runs.
    pub fn register<D: Display>(display: D) -> bool {
        let ops = DisplayOps {
            size: core::mem::size_of::<DisplayOps>(),
            modes: modes::<D>,
            set_mode: set_mode::<D>,
            pm_area: pm_area::<D>,
            update: if D::UPDATE { Some(update::<D>) } else { None },
            define_cursor: if D::CURSOR { Some(define_cursor::<D>) } else { None },
            move_cursor: if D::CURSOR { Some(move_cursor::<D>) } else { None },
            preferred: Some(preferred::<D>),
            main_rows: Some(main_rows::<D>),
        };
        let ctx = Box::into_raw(Box::new(display)) as *mut c_void;
        let ok = unsafe { sys::ddk_display_register(&ops, ctx) };
        if ok {
            unsafe fn free<D>(c: usize) {
                drop(unsafe { Box::from_raw(c as *mut D) });
            }
            crate::module::keep_registered(ctx as usize, free::<D>);
        } else {
            drop(unsafe { Box::from_raw(ctx as *mut D) });
        }
        ok
    }

    /// The host changed the display's preferred size (its window was
    /// resized): PM is told and switches to it. Also from an interrupt.
    pub fn host_size_changed() {
        unsafe { sys::ddk_display_host_size_changed() }
    }
}

/// VMware SVGA3D (DDK 1.7, registered through the 3D class since DDK
/// 2.0): the device side of the kernel's program interface. Errors are
/// `SVGA3D_E_*`.
pub mod svga3d {
    use alloc::vec::Vec;

    pub use crate::{Svga3dInfo, Svga3dSurface, Svga3dSurfaceCreate, SVGA3D_DX, SVGA3D_E_NO_DEVICE, SVGA3D_E_NO_MEMORY, SVGA3D_E_REFUSED, SVGA3D_E_TIMEOUT, SVGA3D_E_TOO_BIG, SVGA3D_GL43, SVGA3D_SM41, SVGA3D_SM5};
    use crate::gpu3d::{self, Gpu3d};

    pub trait Svga3d: Send + Sync + 'static {
        /// What the device offers and its device capabilities.
        fn info(&self) -> (Svga3dInfo, Vec<u32>);
        /// One command buffer, for DX context `dx`: its fence.
        fn submit(&self, cmds: &[u8], dx: Option<u32>) -> Result<u32, u32>;
        fn done_seqno(&self) -> u32;
        fn last_seqno(&self) -> u32;
        /// A MOB over `frames`: its id.
        fn mob_define(&self, frames: &[u64], size: u32) -> Result<u32, u32>;
        fn mob_destroy(&self, id: u32);
        fn surface_create(&self, desc: &Svga3dSurface, mob: u32) -> Result<u32, u32>;
        fn surface_unbind(&self, sid: u32) -> bool;
        fn surface_destroy(&self, sid: u32);
        /// A DX context: its id.
        fn context_create(&self) -> Result<u32, u32>;
        fn context_destroy(&self, id: u32);
    }

    /// The 3D class's error for an `SVGA3D_E_*`.
    fn gpu_error(e: u32) -> i32 {
        match e {
            SVGA3D_E_TOO_BIG => crate::GPU_E_TOO_BIG,
            SVGA3D_E_NO_MEMORY => crate::GPU_E_NO_MEMORY,
            SVGA3D_E_TIMEOUT => crate::GPU_E_TIMEOUT,
            SVGA3D_E_REFUSED => crate::GPU_E_REFUSED,
            SVGA3D_E_NO_DEVICE => crate::GPU_E_NO_GPU,
            _ => crate::GPU_E_NOT_SUPPORTED,
        }
    }

    /// An [`Svga3d`] as the 3D class asks it: fences are the command
    /// buffers' sequence numbers (they wrap).
    struct Adapter<S>(S);

    impl<S: Svga3d> Gpu3d for Adapter<S> {
        fn kind(&self) -> u32 {
            crate::GPU3D_VMWARE
        }
        fn query(&self, what: u32, _arg: u64) -> Option<Vec<u8>> {
            match what {
                crate::GPU3D_Q_SVGA_INFO => Some(gpu3d::bytes(&self.0.info().0)),
                crate::GPU3D_Q_SVGA_DEVCAPS => Some(self.0.info().1.iter().flat_map(|v| v.to_le_bytes()).collect()),
                _ => None,
            }
        }
        fn create(&self, kind: u32, desc: &[u8], pages: &[u64]) -> gpu3d::Result<u64> {
            let r = match kind {
                crate::GPU3D_O_MOB => self.0.mob_define(pages, gpu3d::read::<u32>(desc).ok_or(crate::GPU_E_NOT_SUPPORTED)?),
                crate::GPU3D_O_SURFACE => {
                    let d: Svga3dSurfaceCreate = gpu3d::read(desc).ok_or(crate::GPU_E_NOT_SUPPORTED)?;
                    self.0.surface_create(&d.surface, d.mob)
                }
                crate::GPU3D_O_CONTEXT => self.0.context_create(),
                _ => return Err(crate::GPU_E_NOT_SUPPORTED),
            };
            r.map(|v| v as u64).map_err(gpu_error)
        }
        fn destroy(&self, kind: u32, id: u64) -> gpu3d::Result<()> {
            match kind {
                crate::GPU3D_O_MOB => self.0.mob_destroy(id as u32),
                crate::GPU3D_O_SURFACE => self.0.surface_destroy(id as u32),
                crate::GPU3D_O_CONTEXT => self.0.context_destroy(id as u32),
                _ => return Err(crate::GPU_E_NOT_SUPPORTED),
            }
            Ok(())
        }
        fn control(&self, op: u32, id: u64, _arg: &mut [u8]) -> gpu3d::Result<()> {
            match op {
                crate::GPU3D_C_SURFACE_UNBIND if self.0.surface_unbind(id as u32) => Ok(()),
                crate::GPU3D_C_SURFACE_UNBIND => Err(crate::GPU_E_REFUSED),
                _ => Err(crate::GPU_E_NOT_SUPPORTED),
            }
        }
        fn submit(&self, context: Option<u64>, _ring: Option<u32>, cmds: &[u8]) -> gpu3d::Result<u64> {
            self.0.submit(cmds, context.map(|c| c as u32)).map(|s| s as u64).map_err(gpu_error)
        }
        fn fence_done(&self, fence: u64) -> bool {
            (self.0.done_seqno().wrapping_sub(fence as u32) as i32) >= 0
        }
        /// Poll a little, then let other threads run.
        fn fence_wait(&self, fence: u64, ms: u64) -> gpu3d::Result<bool> {
            let start = crate::time::uptime_ms();
            let mut polls = 0u32;
            loop {
                if self.fence_done(fence) {
                    return Ok(true);
                }
                if crate::time::uptime_ms().saturating_sub(start) >= ms {
                    return Ok(false);
                }
                polls += 1;
                if polls < 200 {
                    core::hint::spin_loop();
                } else {
                    crate::time::yield_now();
                }
            }
        }
        fn last_fence(&self, submitted: bool) -> u64 {
            (if submitted { self.0.last_seqno() } else { self.0.done_seqno() }) as u64
        }
    }

    /// Hand the device to the kernel's 3D class, which keeps it until the
    /// module is unloaded. False when another GPU is registered.
    pub fn register<S: Svga3d>(dev: S) -> bool {
        gpu3d::register(Adapter(dev))
    }
}

/// Character devices (DDK 1.8): `\DEV\NAME`, opened with DosOpen and
/// driven with DosDevIOCtl. Errors are OS/2 error codes.
pub mod chardev {
    use alloc::boxed::Box;
    use core::ffi::c_void;

    pub use crate::CHAR_BUFFER_MAX;
    use crate::{sys, CharOps};

    /// One DosDevIOCtl: the buffers are the kernel's copies of the
    /// program's, changed in place; `params_out`/`data_out` say how many
    /// bytes of each go back (0 at first).
    pub struct Ioctl<'a> {
        pub category: u32,
        pub function: u32,
        pub params: &'a mut [u8],
        pub data: &'a mut [u8],
        pub params_out: usize,
        pub data_out: usize,
    }

    pub trait CharDevice: Send + Sync + 'static {
        /// A program opens the device.
        fn open(&self) -> Result<(), u32> {
            Ok(())
        }
        fn ioctl(&self, io: &mut Ioctl) -> Result<(), u32>;
        /// The module is being unloaded: calls that wait return now, and
        /// new ones are refused.
        fn cancel(&self) {}
        /// Whether the device has [`read`](CharDevice::read) (DDK 1.9);
        /// without it reads give 0 bytes.
        const READ: bool = false;
        /// DosRead into `buf`: how many bytes (0: nothing, or the end).
        fn read(&self, _buf: &mut [u8]) -> Result<usize, u32> {
            Ok(0)
        }
        /// Whether the device has [`write`](CharDevice::write) (DDK 1.9);
        /// without it writes are taken and dropped, as by NUL.
        const WRITE: bool = false;
        /// DosWrite: how many bytes of `data` it took (fewer is a short
        /// write); an error with the bytes taken before it.
        fn write(&self, data: &[u8]) -> Result<usize, (u32, usize)> {
            Ok(data.len())
        }
    }

    unsafe fn this<'a, D: CharDevice>(ctx: *mut c_void) -> &'a D {
        unsafe { &*(ctx as *const D) }
    }

    unsafe fn buf<'a>(p: *mut u8, len: usize) -> &'a mut [u8] {
        if len == 0 || p.is_null() { &mut [] } else { unsafe { core::slice::from_raw_parts_mut(p, len) } }
    }

    unsafe extern "C" fn open<D: CharDevice>(c: *mut c_void) -> u32 {
        unsafe { this::<D>(c) }.open().err().unwrap_or(0)
    }
    #[allow(clippy::too_many_arguments)]
    unsafe extern "C" fn ioctl<D: CharDevice>(
        c: *mut c_void,
        category: u32,
        function: u32,
        params: *mut u8,
        params_len: usize,
        params_out: *mut usize,
        data: *mut u8,
        data_len: usize,
        data_out: *mut usize,
    ) -> u32 {
        let mut io = Ioctl { category, function, params: unsafe { buf(params, params_len) }, data: unsafe { buf(data, data_len) }, params_out: 0, data_out: 0 };
        let rc = unsafe { this::<D>(c) }.ioctl(&mut io).err().unwrap_or(0);
        unsafe {
            params_out.write(io.params_out.min(params_len));
            data_out.write(io.data_out.min(data_len));
        }
        rc
    }
    unsafe extern "C" fn cancel<D: CharDevice>(c: *mut c_void) {
        unsafe { this::<D>(c) }.cancel()
    }
    unsafe extern "C" fn read<D: CharDevice>(c: *mut c_void, p: *mut u8, len: usize, done: *mut usize) -> u32 {
        let (n, rc) = match unsafe { this::<D>(c) }.read(unsafe { buf(p, len) }) {
            Ok(n) => (n.min(len), 0),
            Err(e) => (0, e),
        };
        unsafe { done.write(n) };
        rc
    }
    unsafe extern "C" fn write<D: CharDevice>(c: *mut c_void, p: *const u8, len: usize, done: *mut usize) -> u32 {
        let data = if len == 0 || p.is_null() { &[][..] } else { unsafe { core::slice::from_raw_parts(p, len) } };
        let (n, rc) = match unsafe { this::<D>(c) }.write(data) {
            Ok(n) => (n, 0),
            Err((e, n)) => (n, e),
        };
        unsafe { done.write(n.min(len)) };
        rc
    }

    /// Serve `\DEV\name` until the module is unloaded. False if the name
    /// is taken or not valid.
    pub fn register<D: CharDevice>(name: &str, dev: D) -> bool {
        let ops = CharOps {
            size: core::mem::size_of::<CharOps>(),
            open: open::<D>,
            ioctl: ioctl::<D>,
            cancel: cancel::<D>,
            read: if D::READ { Some(read::<D>) } else { None },
            write: if D::WRITE { Some(write::<D>) } else { None },
        };
        let ctx = Box::into_raw(Box::new(dev)) as *mut c_void;
        let ok = unsafe { sys::ddk_chardev_register(name.as_ptr(), name.len(), &ops, ctx) };
        if ok {
            unsafe fn free<D>(c: usize) {
                drop(unsafe { Box::from_raw(c as *mut D) });
            }
            crate::module::keep_registered(ctx as usize, free::<D>);
        } else {
            drop(unsafe { Box::from_raw(ctx as *mut D) });
        }
        ok
    }
}

/// Entropy sources (DDK 1.10).
pub mod entropy {
    use alloc::boxed::Box;
    use core::ffi::c_void;

    use crate::{sys, EntropyOps};

    /// A random number generator the kernel takes random bytes from.
    pub trait Source: Send + Sync + 'static {
        /// Fill as much of `buf` as there is now; returns how many bytes.
        /// Thread context: may wait for the device (seconds at most).
        fn fill(&self, buf: &mut [u8]) -> usize;
    }

    unsafe extern "C" fn fill<S: Source>(c: *mut c_void, p: *mut u8, len: usize) -> usize {
        if p.is_null() || len == 0 {
            return 0;
        }
        let buf = unsafe { core::slice::from_raw_parts_mut(p, len) };
        unsafe { &*(c as *const S) }.fill(buf).min(len)
    }

    /// Offer `source` until the module is unloaded.
    pub fn register<S: Source>(source: S) -> bool {
        let ops = EntropyOps { size: core::mem::size_of::<EntropyOps>(), fill: fill::<S> };
        let ctx = Box::into_raw(Box::new(source)) as *mut c_void;
        let ok = unsafe { sys::ddk_entropy_register(&ops, ctx) };
        if ok {
            unsafe fn free<S>(c: usize) {
                drop(unsafe { Box::from_raw(c as *mut S) });
            }
            crate::module::keep_registered(ctx as usize, free::<S>);
        } else {
            drop(unsafe { Box::from_raw(ctx as *mut S) });
        }
        ok
    }
}

/// The kernel's state (DDK 1.5).
pub mod kernel {
    use alloc::string::String;

    use crate::{sys, Framebuffer};

    /// The kernel command line.
    pub fn cmdline() -> String {
        let mut buf = alloc::vec![0u8; 1024];
        let n = unsafe { sys::ddk_cmdline(buf.as_mut_ptr(), buf.len()) }.min(buf.len());
        buf.truncate(n);
        String::from_utf8(buf).unwrap_or_default()
    }

    /// Whether the module runs in a process of its own, in ring 3
    /// (docs/DRIVER-PROCESSES.md): there is no 3D class there.
    pub fn in_process() -> bool {
        let cs: u16;
        unsafe { core::arch::asm!("mov {0:x}, cs", out(reg) cs, options(nomem, nostack, preserves_flags)) };
        cs & 3 != 0
    }

    /// DDK 2.6. For a probe during boot, when no thread runs yet, nothing
    /// can sleep and the clock stands still: if true, return false, and the
    /// probe is called again before PM and the network start.
    pub fn probe_later() -> bool {
        unsafe { sys::ddk_probe_later() }
    }

    /// Whether the command line has `word` (any case).
    pub fn cmdline_has(word: &str) -> bool {
        cmdline().split_whitespace().any(|w| w.eq_ignore_ascii_case(word))
    }

    /// The framebuffer the screens draw into now.
    pub fn framebuffer() -> Option<Framebuffer> {
        let mut fb = Framebuffer::default();
        unsafe { sys::ddk_framebuffer(&mut fb) }.then_some(fb)
    }

    /// Time-stamp counter ticks per millisecond (0: not known).
    pub fn tsc_per_ms() -> u64 {
        unsafe { sys::ddk_tsc_per_ms() }
    }

    /// The time-stamp counter.
    pub fn rdtsc() -> u64 {
        unsafe { core::arch::x86_64::_rdtsc() }
    }

    /// Free pages of physical memory.
    pub fn free_pages() -> u64 {
        unsafe { sys::ddk_free_pages() }
    }

    /// DDK 1.7, from a display driver's `exit`: the adapter shows `fb`
    /// now; the screens move there.
    pub fn display_framebuffer(fb: &Framebuffer) -> bool {
        unsafe { sys::ddk_display_framebuffer(fb) }
    }

    /// Change the screen resolution as the display settings do.
    pub fn set_display_mode(width: u32, height: u32) -> bool {
        unsafe { sys::ddk_display_set_mode(width, height) }
    }
}

/// A GPU's render engine for the kernel's i915 interface (DDK 1.5).
/// Address spaces are the driver's `usize` handles.
pub mod gpu {
    use alloc::vec::Vec;

    pub use crate::{GpuInfo, GPU_CACHE_CACHED, GPU_CACHE_DISPLAY, GPU_CACHE_UNCACHED, GPU_FLIP};
    pub use crate::{GPU_E_BAD_ADDRESS, GPU_E_BANNED, GPU_E_BUSY, GPU_E_HANG, GPU_E_NO_CONTEXT, GPU_E_NO_GPU, GPU_E_NO_MEMORY, GPU_E_STUCK, GPU_E_TOO_BIG};
    use crate::gpu3d::{self, Gpu3d};

    /// Intel's render engine (DDK 1.5's GPU class, registered through the
    /// 3D class since DDK 2.0): requests with sequence numbers,
    /// per-process address spaces (`vm`, the driver's pointer) holding
    /// pages the kernel owns, contexts, page flipping. Calls come from
    /// threads and may wait, except `tick` and `end_flip` with `from_tick`.
    /// Errors are `GPU_E_*`.
    pub trait Gpu: Send + Sync + 'static {
        fn info(&self) -> GpuInfo;
        fn stats(&self) -> alloc::string::String;
        /// Every timer tick: must not wait.
        fn tick(&self) {}
        fn rps_pin(&self, on: bool);
        fn done(&self, seqno: u32) -> bool;
        fn wait(&self, seqno: u32, ms: u64) -> Result<bool, i32>;
        fn last_seqno(&self, submitted: bool) -> u32;
        fn resets(&self) -> u32;
        fn timestamp(&self) -> Option<u64>;
        fn vm_create(&self) -> Option<usize>;
        fn vm_destroy(&self, vm: usize);
        fn vm_bind(&self, vm: usize, va: u64, pages: &[u64], cache: u32) -> Result<(), i32>;
        fn vm_unbind(&self, vm: usize, va: u64);
        fn context_create(&self, vm: usize) -> Result<u32, i32>;
        fn context_destroy(&self, id: u32) -> Result<(), i32>;
        fn context_banned(&self, id: u32) -> Option<bool>;
        fn submit(&self, id: u32, cmds: &[u32]) -> Result<u32, i32>;
        fn scanout_map(&self, pages: &[u64]) -> Option<u32>;
        fn scanout_unmap(&self, gpu: u32, n: usize);
        fn flip(&self, gpu: u32, stride: u32, w: u32, h: u32) -> bool;
        fn end_flip(&self, from_tick: bool) -> bool;
        fn flip_release(&self, gpu: u32, bytes: u64) -> bool;
        fn flips(&self) -> u64;
    }

    /// A [`Gpu`] as the 3D class asks it: fences are its sequence numbers,
    /// address spaces its `vm` pointers.
    struct Adapter<G>(G);

    impl<G: Gpu> Gpu3d for Adapter<G> {
        fn kind(&self) -> u32 {
            crate::GPU3D_INTEL
        }
        fn flags(&self) -> u32 {
            if self.0.info().flags & GPU_FLIP != 0 { crate::GPU3D_F_FLIP } else { 0 }
        }
        fn query(&self, what: u32, _arg: u64) -> Option<Vec<u8>> {
            match what {
                crate::GPU3D_Q_INTEL_INFO => Some(gpu3d::bytes(&self.0.info())),
                crate::GPU3D_Q_RESETS => Some(self.0.resets().to_le_bytes().to_vec()),
                crate::GPU3D_Q_TIMESTAMP => self.0.timestamp().map(|t| t.to_le_bytes().to_vec()),
                _ => None,
            }
        }
        fn stats(&self) -> alloc::string::String {
            self.0.stats()
        }
        fn wants_tick(&self) -> bool {
            true
        }
        fn tick(&self) {
            self.0.tick()
        }
        fn create(&self, kind: u32, desc: &[u8], _pages: &[u64]) -> gpu3d::Result<u64> {
            match kind {
                crate::GPU3D_O_VM => self.0.vm_create().map(|v| v as u64).ok_or(GPU_E_NO_MEMORY),
                crate::GPU3D_O_CONTEXT => {
                    let vm: u64 = gpu3d::read(desc).ok_or(crate::GPU_E_NOT_SUPPORTED)?;
                    self.0.context_create(vm as usize).map(|id| id as u64)
                }
                _ => Err(crate::GPU_E_NOT_SUPPORTED),
            }
        }
        fn destroy(&self, kind: u32, id: u64) -> gpu3d::Result<()> {
            match kind {
                crate::GPU3D_O_VM => {
                    self.0.vm_destroy(id as usize);
                    Ok(())
                }
                crate::GPU3D_O_CONTEXT => self.0.context_destroy(id as u32),
                _ => Err(crate::GPU_E_NOT_SUPPORTED),
            }
        }
        fn control(&self, op: u32, id: u64, arg: &mut [u8]) -> gpu3d::Result<()> {
            match op {
                crate::GPU3D_C_RPS_PIN => {
                    self.0.rps_pin(id != 0);
                    Ok(())
                }
                crate::GPU3D_C_VM_BIND => {
                    let b: crate::Gpu3dBind = gpu3d::read(arg).ok_or(crate::GPU_E_NOT_SUPPORTED)?;
                    let pages = if b.n == 0 || b.pages.is_null() { &[][..] } else { unsafe { core::slice::from_raw_parts(b.pages, b.n) } };
                    self.0.vm_bind(id as usize, b.va, pages, b.cache)
                }
                crate::GPU3D_C_VM_UNBIND => {
                    let va: u64 = gpu3d::read(arg).ok_or(crate::GPU_E_NOT_SUPPORTED)?;
                    self.0.vm_unbind(id as usize, va);
                    Ok(())
                }
                crate::GPU3D_C_CONTEXT_BANNED => {
                    let b = self.0.context_banned(id as u32).ok_or(GPU_E_NO_CONTEXT)?;
                    gpu3d::write(arg, b as u32)
                }
                _ => Err(crate::GPU_E_NOT_SUPPORTED),
            }
        }
        fn submit(&self, context: Option<u64>, _ring: Option<u32>, cmds: &[u8]) -> gpu3d::Result<u64> {
            let id = context.ok_or(GPU_E_NO_CONTEXT)? as u32;
            let words: Vec<u32> = cmds.chunks_exact(4).map(|w| u32::from_le_bytes([w[0], w[1], w[2], w[3]])).collect();
            self.0.submit(id, &words).map(|s| s as u64)
        }
        fn fence_done(&self, fence: u64) -> bool {
            self.0.done(fence as u32)
        }
        fn fence_wait(&self, fence: u64, ms: u64) -> gpu3d::Result<bool> {
            self.0.wait(fence as u32, ms)
        }
        fn last_fence(&self, submitted: bool) -> u64 {
            self.0.last_seqno(submitted) as u64
        }
        fn scanout_map(&self, pages: &[u64]) -> Option<u64> {
            self.0.scanout_map(pages).filter(|&a| a != 0).map(|a| a as u64)
        }
        fn scanout_unmap(&self, handle: u64, n: usize) {
            self.0.scanout_unmap(handle as u32, n)
        }
        fn flip(&self, handle: u64, stride: u32, w: u32, h: u32) -> bool {
            self.0.flip(handle as u32, stride, w, h)
        }
        fn end_flip(&self, from_tick: bool) -> bool {
            self.0.end_flip(from_tick)
        }
        fn flip_release(&self, handle: u64, bytes: u64) -> bool {
            self.0.flip_release(handle as u32, bytes)
        }
        fn flips(&self) -> u64 {
            self.0.flips()
        }
    }

    /// Hand `gpu` to the kernel's 3D class, which keeps it until the
    /// module is unloaded. False when another GPU is registered.
    pub fn register<G: Gpu>(gpu: G) -> bool {
        gpu3d::register(Adapter(gpu))
    }
}

/// 3D acceleration (DDK 2.0): the one class every 3D driver registers,
/// whatever the vendor. Drivers implement [`Gpu3d`] directly or through a
/// vendor's trait ([`crate::gpu::Gpu`] for Intel, [`crate::svga3d::Svga3d`]
/// for VMware, [`crate::virgl::Virgl`] for virtio-gpu), whose `register`
/// adapts it. Errors are `GPU_E_*`.
pub mod gpu3d {
    use alloc::boxed::Box;
    use alloc::string::String;
    use alloc::vec::Vec;
    use core::ffi::c_void;

    pub use crate::{
        Gpu3dBind, GPU3D_C_ATTACH, GPU3D_C_CONTEXT_BANNED, GPU3D_C_DETACH, GPU3D_C_MAP_BLOB, GPU3D_C_NVIDIA_BIND, GPU3D_C_RPS_PIN, GPU3D_C_SURFACE_UNBIND, GPU3D_C_TRANSFER, GPU3D_C_UNMAP_BLOB,
        GPU3D_C_VM_BIND, GPU3D_C_VM_UNBIND, GPU3D_F_FENCE_IRQ, GPU3D_F_FLIP, GPU3D_INTEL, GPU3D_NVIDIA, GPU3D_O_BLOB, GPU3D_O_CONTEXT, GPU3D_O_MOB, GPU3D_O_RESOURCE, GPU3D_O_SURFACE,
        GPU3D_O_VIDEO, GPU3D_O_VM, GPU3D_Q_NVIDIA_INFO, GPU3D_Q_NVIDIA_USED, NvidiaBind, NvidiaContext, NvidiaInfo, NvidiaPush, NVIDIA_CONTEXT_COPY, NVIDIA_CONTEXT_GRAPHICS,
        NVIDIA_PUSH_NO_PREFETCH, NVIDIA_USER_END, GPU3D_Q_FLIPPED, GPU3D_Q_INTEL_INFO, GPU3D_Q_RESETS, GPU3D_Q_SVGA_DEVCAPS, GPU3D_Q_SVGA_INFO, GPU3D_Q_TIMESTAMP, GPU3D_Q_VIRGL_CAPSET,
        GPU3D_Q_VIRGL_CAPSETS, GPU3D_Q_VIRGL_INFO, GPU3D_VIRGL, GPU3D_VMWARE, GPU_E_BAD_ADDRESS, GPU_E_BANNED, GPU_E_BUSY, GPU_E_HANG, GPU_E_NOT_SUPPORTED,
        GPU_E_NO_CONTEXT, GPU_E_NO_GPU, GPU_E_NO_MEMORY, GPU_E_REFUSED, GPU_E_STUCK, GPU_E_TIMEOUT, GPU_E_TOO_BIG,
    };
    use crate::{sys, Gpu3dOps};

    pub type Result<T> = core::result::Result<T, i32>;

    /// A GPU's 3D acceleration, as [`Gpu3dOps`] asks it (see there).
    pub trait Gpu3d: Send + Sync + 'static {
        /// `GPU3D_INTEL`, `GPU3D_VMWARE`, `GPU3D_VIRGL` or `GPU3D_NVIDIA`.
        fn kind(&self) -> u32;
        /// `GPU3D_F_*`.
        fn flags(&self) -> u32 {
            0
        }
        /// Fact `what` (`GPU3D_Q_*`): its bytes, None if there is none.
        fn query(&self, what: u32, arg: u64) -> Option<Vec<u8>>;
        fn stats(&self) -> String {
            String::new()
        }
        /// Whether [`Gpu3d::tick`] is wanted.
        fn wants_tick(&self) -> bool {
            false
        }
        /// Every timer tick: must not wait.
        fn tick(&self) {}
        fn create(&self, kind: u32, desc: &[u8], pages: &[u64]) -> Result<u64>;
        fn destroy(&self, kind: u32, id: u64) -> Result<()>;
        fn control(&self, _op: u32, _id: u64, _arg: &mut [u8]) -> Result<()> {
            Err(GPU_E_NOT_SUPPORTED)
        }
        fn submit(&self, context: Option<u64>, ring: Option<u32>, cmds: &[u8]) -> Result<u64>;
        /// From the timer interrupt too: must not wait.
        fn fence_done(&self, fence: u64) -> bool;
        fn fence_wait(&self, fence: u64, ms: u64) -> Result<bool>;
        fn last_fence(&self, submitted: bool) -> u64;
        fn scanout_map(&self, _pages: &[u64]) -> Option<u64> {
            None
        }
        fn scanout_unmap(&self, _handle: u64, _n: usize) {}
        fn flip(&self, _handle: u64, _stride: u32, _w: u32, _h: u32) -> bool {
            false
        }
        fn end_flip(&self, _from_tick: bool) -> bool {
            false
        }
        fn flip_release(&self, _handle: u64, _bytes: u64) -> bool {
            false
        }
        fn flips(&self) -> u64 {
            0
        }
    }

    /// A `repr(C)` value from a descriptor or argument (None if too short).
    pub fn read<T: Copy>(b: &[u8]) -> Option<T> {
        (b.len() >= core::mem::size_of::<T>()).then(|| unsafe { core::ptr::read_unaligned(b.as_ptr() as *const T) })
    }

    /// Put a `repr(C)` value back into an argument.
    pub fn write<T: Copy>(b: &mut [u8], v: T) -> Result<()> {
        if b.len() < core::mem::size_of::<T>() {
            return Err(GPU_E_NOT_SUPPORTED);
        }
        unsafe { core::ptr::write_unaligned(b.as_mut_ptr() as *mut T, v) };
        Ok(())
    }

    /// The bytes of a `repr(C)` value (for [`Gpu3d::query`]).
    pub fn bytes<T: Copy>(v: &T) -> Vec<u8> {
        unsafe { core::slice::from_raw_parts(v as *const T as *const u8, core::mem::size_of::<T>()) }.to_vec()
    }

    unsafe fn this<'a, G: Gpu3d>(c: *mut c_void) -> &'a G {
        unsafe { &*(c as *const G) }
    }

    unsafe fn slice<'a, T>(p: *const T, n: usize) -> &'a [T] {
        if n == 0 || p.is_null() { &[] } else { unsafe { core::slice::from_raw_parts(p, n) } }
    }

    fn code<T>(r: Result<T>, out: impl FnOnce(T)) -> i32 {
        match r {
            Ok(v) => {
                out(v);
                0
            }
            Err(e) => e.max(1),
        }
    }

    unsafe extern "C" fn query<G: Gpu3d>(c: *mut c_void, what: u32, arg: u64, buf: *mut u8, cap: usize) -> isize {
        match unsafe { this::<G>(c) }.query(what, arg) {
            Some(v) => {
                if !buf.is_null() {
                    unsafe { core::ptr::copy_nonoverlapping(v.as_ptr(), buf, v.len().min(cap)) };
                }
                v.len() as isize
            }
            None => -1,
        }
    }
    unsafe extern "C" fn stats<G: Gpu3d>(c: *mut c_void, buf: *mut u8, cap: usize) -> usize {
        let s = unsafe { this::<G>(c) }.stats();
        let n = s.len().min(cap);
        unsafe { core::ptr::copy_nonoverlapping(s.as_ptr(), buf, n) };
        n
    }
    unsafe extern "C" fn tick<G: Gpu3d>(c: *mut c_void) {
        unsafe { this::<G>(c) }.tick()
    }
    unsafe extern "C" fn create<G: Gpu3d>(c: *mut c_void, kind: u32, desc: *const u8, len: usize, pages: *const u64, n: usize, id: *mut u64) -> i32 {
        code(unsafe { this::<G>(c).create(kind, slice(desc, len), slice(pages, n)) }, |v| unsafe { id.write(v) })
    }
    unsafe extern "C" fn destroy<G: Gpu3d>(c: *mut c_void, kind: u32, id: u64) -> i32 {
        code(unsafe { this::<G>(c) }.destroy(kind, id), |_| ())
    }
    unsafe extern "C" fn control<G: Gpu3d>(c: *mut c_void, op: u32, id: u64, arg: *mut u8, len: usize) -> i32 {
        let arg = if len == 0 || arg.is_null() { &mut [][..] } else { unsafe { core::slice::from_raw_parts_mut(arg, len) } };
        code(unsafe { this::<G>(c) }.control(op, id, arg), |_| ())
    }
    unsafe extern "C" fn submit<G: Gpu3d>(c: *mut c_void, context: u64, ring: u32, cmds: *const u8, len: usize, fence: *mut u64) -> i32 {
        let (context, ring) = ((context != u64::MAX).then_some(context), (ring != u32::MAX).then_some(ring));
        code(unsafe { this::<G>(c).submit(context, ring, slice(cmds, len)) }, |v| unsafe { fence.write(v) })
    }
    unsafe extern "C" fn fence_done<G: Gpu3d>(c: *mut c_void, fence: u64) -> bool {
        fence == 0 || unsafe { this::<G>(c) }.fence_done(fence)
    }
    unsafe extern "C" fn fence_wait<G: Gpu3d>(c: *mut c_void, fence: u64, ms: u64, d: *mut bool) -> i32 {
        code(unsafe { this::<G>(c) }.fence_wait(fence, ms), |v| unsafe { d.write(v) })
    }
    unsafe extern "C" fn last_fence<G: Gpu3d>(c: *mut c_void, submitted: bool) -> u64 {
        unsafe { this::<G>(c) }.last_fence(submitted)
    }
    unsafe extern "C" fn scanout_map<G: Gpu3d>(c: *mut c_void, pages: *const u64, n: usize) -> u64 {
        unsafe { this::<G>(c).scanout_map(slice(pages, n)) }.unwrap_or(0)
    }
    unsafe extern "C" fn scanout_unmap<G: Gpu3d>(c: *mut c_void, h: u64, n: usize) {
        unsafe { this::<G>(c) }.scanout_unmap(h, n)
    }
    unsafe extern "C" fn flip<G: Gpu3d>(c: *mut c_void, h: u64, stride: u32, w: u32, hh: u32) -> bool {
        unsafe { this::<G>(c) }.flip(h, stride, w, hh)
    }
    unsafe extern "C" fn end_flip<G: Gpu3d>(c: *mut c_void, from_tick: bool) -> bool {
        unsafe { this::<G>(c) }.end_flip(from_tick)
    }
    unsafe extern "C" fn flip_release<G: Gpu3d>(c: *mut c_void, h: u64, bytes: u64) -> bool {
        unsafe { this::<G>(c) }.flip_release(h, bytes)
    }
    unsafe extern "C" fn flips<G: Gpu3d>(c: *mut c_void) -> u64 {
        unsafe { this::<G>(c) }.flips()
    }

    /// Hand `gpu` to the kernel, which keeps it until the module is
    /// unloaded. False when another GPU is registered.
    pub fn register<G: Gpu3d>(gpu: G) -> bool {
        let ops = Gpu3dOps {
            size: core::mem::size_of::<Gpu3dOps>(),
            kind: gpu.kind(),
            flags: gpu.flags(),
            query: query::<G>,
            stats: stats::<G>,
            tick: if gpu.wants_tick() { Some(tick::<G>) } else { None },
            create: create::<G>,
            destroy: destroy::<G>,
            control: control::<G>,
            submit: submit::<G>,
            fence_done: fence_done::<G>,
            fence_wait: fence_wait::<G>,
            last_fence: last_fence::<G>,
            scanout_map: scanout_map::<G>,
            scanout_unmap: scanout_unmap::<G>,
            flip: flip::<G>,
            end_flip: end_flip::<G>,
            flip_release: flip_release::<G>,
            flips: flips::<G>,
        };
        let ctx = Box::into_raw(Box::new(gpu)) as *mut c_void;
        let ok = unsafe { sys::ddk_gpu3d_register(&ops, ctx) };
        if ok {
            unsafe fn free<G>(c: usize) {
                drop(unsafe { Box::from_raw(c as *mut G) });
            }
            crate::module::keep_registered(ctx as usize, free::<G>);
        } else {
            drop(unsafe { Box::from_raw(ctx as *mut G) });
        }
        ok
    }

    /// Fences signalled: wake the kernel's waiters (also from an
    /// interrupt handler; drivers with [`GPU3D_F_FENCE_IRQ`]).
    pub fn signal() {
        unsafe { sys::ddk_gpu3d_signal() }
    }
}

/// Keyboards and pointing devices (DDK 1.3).
pub mod input {
    use alloc::boxed::Box;
    use core::ffi::c_void;

    pub use crate::{AUX_TAKEN, BUTTON_LEFT, BUTTON_MIDDLE, BUTTON_RIGHT, INPUT_KEYBOARD, INPUT_POINTER, INPUT_TOUCH, TOUCH_FULL_PRESSURE};
    use crate::{sys, InputOps};

    /// What the kernel asks of an input device.
    pub trait Device: Send + Sync + 'static {
        /// The lock keys changed (bit 0 Num, 1 Caps, 2 Scroll Lock).
        /// Called from the timer interrupt: must not wait.
        fn set_leds(&self, _leds: u8) {}
        /// Whether the device signals through the PS/2 mouse port
        /// ([`aux_ready`](Device::aux_ready),
        /// [`aux_interrupt`](Device::aux_interrupt); DDK 2.2).
        const PS2_AUX: bool = false;
        /// The PS/2 mouse port is up and taking interrupts (once, from a
        /// thread).
        fn aux_ready(&self) {}
        /// A PS/2 mouse interrupt (in the interrupt: must not wait):
        /// buttons held (bits 0-2), plus [`AUX_TAKEN`] when the device had
        /// events; 0 while it is not active.
        fn aux_interrupt(&self) -> u32 {
            0
        }
    }

    /// A registered input device: where its events go.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct Handle(u32);

    impl Handle {
        /// The handle as a number (never 0), to keep in an atomic.
        pub fn raw(&self) -> u32 {
            self.0
        }
        /// A handle from [`raw`](Handle::raw); None for 0.
        pub fn from_raw(raw: u32) -> Option<Handle> {
            (raw != 0).then_some(Handle(raw))
        }
        /// A key went down or up (scan code set 1, bit 7 a release; `ext`:
        /// E0-prefixed). Also from an interrupt handler.
        pub fn key(&self, scancode: u8, ext: bool) {
            unsafe { sys::ddk_input_key(self.0, scancode, ext) }
        }
        /// Relative motion, y growing downwards.
        pub fn pointer(&self, buttons: u8, dx: i32, dy: i32) {
            unsafe { sys::ddk_input_pointer(self.0, buttons, dx, dy) }
        }
        /// An absolute position: `x` in 0..=`max_x`, `y` in 0..=`max_y`.
        pub fn pointer_abs(&self, buttons: u8, x: u32, y: u32, max_x: u32, max_y: u32) {
            unsafe { sys::ddk_input_pointer_abs(self.0, buttons, x, y, max_x, max_y) }
        }
        /// DDK 2.6: an absolute position on one of the machine's own
        /// screens: 0 the main one, 1 the one below it.
        pub fn pointer_screen(&self, screen: u32, buttons: u8, x: u32, y: u32, max_x: u32, max_y: u32) {
            unsafe { sys::ddk_input_pointer_screen(self.0, screen, buttons, x, y, max_x, max_y) }
        }
        /// The wheel turned: `v` notches up (negative down), `h` notches
        /// right (negative left). DDK 1.4.
        pub fn wheel(&self, v: i32, h: i32) {
            unsafe { sys::ddk_input_wheel(self.0, v, h) }
        }
        /// A touch screen's report (DDK 2.3): a finger on the panel or
        /// not, its raw position (`x` in 0..=`max_x`, `y` in 0..=`max_y`)
        /// and pressure `z` (0..=255, [`TOUCH_FULL_PRESSURE`] when not
        /// measured).
        #[allow(clippy::too_many_arguments)]
        pub fn touch(&self, contact: bool, x: u32, y: u32, max_x: u32, max_y: u32, z: u32) {
            unsafe { sys::ddk_input_touch(self.0, contact as u32, x, y, max_x, max_y, z) }
        }
    }

    unsafe extern "C" fn set_leds<D: Device>(c: *mut c_void, leds: u8) {
        unsafe { &*(c as *const D) }.set_leds(leds)
    }

    unsafe extern "C" fn aux_ready<D: Device>(c: *mut c_void) {
        unsafe { &*(c as *const D) }.aux_ready()
    }

    unsafe extern "C" fn aux_interrupt<D: Device>(c: *mut c_void) -> u32 {
        unsafe { &*(c as *const D) }.aux_interrupt()
    }

    /// Add `device` with `kinds` ([`INPUT_KEYBOARD`] | [`INPUT_POINTER`]).
    pub fn register<D: Device>(device: D, kinds: u32) -> Option<Handle> {
        let ops = InputOps {
            size: core::mem::size_of::<InputOps>(),
            kinds,
            set_leds: set_leds::<D>,
            aux_ready: if D::PS2_AUX { Some(aux_ready::<D>) } else { None },
            aux_interrupt: if D::PS2_AUX { Some(aux_interrupt::<D>) } else { None },
        };
        let ctx = Box::into_raw(Box::new(device)) as *mut c_void;
        let h = unsafe { sys::ddk_input_register(&ops, ctx) };
        if h != 0 {
            unsafe fn free<D>(c: usize) {
                drop(unsafe { Box::from_raw(c as *mut D) });
            }
            crate::module::keep_registered(ctx as usize, free::<D>);
            Some(Handle(h))
        } else {
            drop(unsafe { Box::from_raw(ctx as *mut D) });
            None
        }
    }
}

// ---------------------------------------------------------------------
// WiFi chips (DDK 1.6).

/// A WiFi chip for the kernel's WiFi layer, which does the rest: bringing
/// it up on its own thread (once firmware files can be read), the
/// connection manager, WPA2 (the supplicant derives the keys a full-MAC
/// chip installs), WIFI.CFG and the network interface.
pub mod wlan {
    use alloc::string::String;
    use alloc::vec::Vec;

    use super::*;
    use crate::{WlanBss, WlanBssSink, WlanEventSink, WlanKey, WlanOps, WlanResult};

    pub use crate::{WLAN_CAP_2GHZ, WLAN_CAP_5GHZ, WLAN_CAP_FULL_MAC};

    #[derive(Clone, Debug, PartialEq, Eq)]
    pub enum Error {
        NotReady,
        /// A firmware file is missing: its path.
        NoFirmware(String),
        /// The chip did not answer in time: to what.
        Timeout(String),
        /// The chip refused a command: which, its result code.
        Refused(String, u16),
        Failed(String),
        Unsupported,
    }

    impl core::fmt::Display for Error {
        fn fmt(&self, f: &mut core::fmt::Formatter) -> core::fmt::Result {
            match self {
                Error::NotReady => write!(f, "adapter not ready"),
                Error::NoFirmware(p) => write!(f, "firmware {p} not found"),
                Error::Timeout(w) => write!(f, "timeout ({w})"),
                Error::Refused(w, r) => write!(f, "{w} refused (result {r:#x})"),
                Error::Failed(s) => write!(f, "{s}"),
                Error::Unsupported => write!(f, "not supported"),
            }
        }
    }

    fn result(r: Result<(), Error>) -> WlanResult {
        match r {
            Ok(()) => WlanResult::OK,
            Err(Error::NotReady) => WlanResult::new(crate::WLAN_E_NOT_READY, 0, ""),
            Err(Error::NoFirmware(p)) => WlanResult::new(crate::WLAN_E_NO_FIRMWARE, 0, &p),
            Err(Error::Timeout(w)) => WlanResult::new(crate::WLAN_E_TIMEOUT, 0, &w),
            Err(Error::Refused(w, c)) => WlanResult::new(crate::WLAN_E_REFUSED, c as u32, &w),
            Err(Error::Failed(s)) => WlanResult::new(crate::WLAN_E_FAILED, 0, &s),
            Err(Error::Unsupported) => WlanResult::new(crate::WLAN_E_UNSUPPORTED, 0, ""),
        }
    }

    /// A network: the fixed fields of its beacon and its elements.
    #[derive(Clone, Copy, Debug)]
    pub struct Bss<'a> {
        pub bssid: [u8; 6],
        pub channel: u8,
        pub rssi: i8,
        pub capability: u16,
        pub beacon_interval: u16,
        pub ies: &'a [u8],
    }

    impl Bss<'_> {
        fn raw(&self) -> WlanBss {
            WlanBss {
                bssid: self.bssid,
                channel: self.channel,
                rssi: self.rssi,
                capability: self.capability,
                beacon_interval: self.beacon_interval,
                _reserved: 0,
                ies: self.ies.as_ptr(),
                ies_len: self.ies.len(),
            }
        }
    }

    unsafe fn bytes<'a>(p: *const u8, n: usize) -> &'a [u8] {
        if p.is_null() || n == 0 { &[] } else { unsafe { core::slice::from_raw_parts(p, n) } }
    }

    /// A key to install.
    #[derive(Clone, Copy, Debug)]
    pub struct Key<'a> {
        pub pairwise: bool,
        pub peer: [u8; 6],
        pub index: u8,
        pub key: &'a [u8],
        pub rsc: u64,
        pub first: bool,
    }

    /// What [`Wlan::poll`] hands over.
    #[derive(Clone, Copy, Debug)]
    pub enum Event<'a> {
        /// A received Ethernet II frame (EAPOL included).
        Frame(&'a [u8]),
        /// The association ended: why, and the 802.11 reason code.
        Disconnected { why: &'a str, reason: u16 },
        /// Another firmware event (logged).
        Other(u32),
    }

    /// A WiFi chip, as the kernel's `WlanDriver` trait.
    pub trait Wlan: Send + Sync + 'static {
        /// "88W8897 02:00.0".
        fn name(&self) -> String;
        /// `WLAN_CAP_*` bits.
        fn caps(&self) -> u32;
        /// The station address (known once started).
        fn mac(&self) -> [u8; 6];
        /// Bring the chip up; a line describing it. May sleep.
        fn start(&self) -> Result<String, Error>;
        /// Scan (for `ssid`, or all) and hand each network to `found`.
        fn scan(&self, ssid: &[u8], found: &mut dyn FnMut(&Bss)) -> Result<(), Error>;
        /// Diagnostic `(key, value)` pairs for WIFI STATUS.
        fn diagnostics(&self) -> Vec<(String, String)> {
            Vec::new()
        }
        /// Associate with `bss`; the association ID.
        fn connect(&self, _bss: &Bss, _rsn_ie: Option<&[u8]>) -> Result<u16, Error> {
            Err(Error::Unsupported)
        }
        fn disconnect(&self) {}
        fn set_power_save(&self, _on: bool) -> Result<(), Error> {
            Err(Error::Unsupported)
        }
        fn set_key(&self, _key: &Key) -> Result<(), Error> {
            Err(Error::Unsupported)
        }
        /// Queue an Ethernet II frame; false if there is no room.
        fn send(&self, _frame: &[u8]) -> bool {
            false
        }
        fn flush_tx(&self, _ms: u64) {}
        /// Hand over events and received frames.
        fn poll(&self, _f: &mut dyn FnMut(Event)) {}
    }

    unsafe fn this<'a, W: Wlan>(ctx: *mut c_void) -> &'a W {
        unsafe { &*(ctx as *const W) }
    }

    /// Copy `s` into `buf` (cut at a character boundary); its whole length.
    unsafe fn put(s: &str, buf: *mut u8, cap: usize) -> usize {
        let mut n = s.len().min(cap);
        while !s.is_char_boundary(n) {
            n -= 1;
        }
        if n > 0 {
            unsafe { core::ptr::copy_nonoverlapping(s.as_ptr(), buf, n) };
        }
        s.len()
    }

    unsafe extern "C" fn name<W: Wlan>(ctx: *mut c_void, buf: *mut u8, cap: usize) -> usize {
        let n = unsafe { this::<W>(ctx) }.name();
        unsafe { put(&n, buf, cap) }.min(cap)
    }

    unsafe extern "C" fn caps<W: Wlan>(ctx: *mut c_void) -> u32 {
        unsafe { this::<W>(ctx) }.caps()
    }

    unsafe extern "C" fn mac<W: Wlan>(ctx: *mut c_void, out: *mut u8) {
        let m = unsafe { this::<W>(ctx) }.mac();
        unsafe { core::ptr::copy_nonoverlapping(m.as_ptr(), out, 6) };
    }

    unsafe extern "C" fn start<W: Wlan>(ctx: *mut c_void, info: *mut u8, cap: usize, info_len: *mut usize, res: *mut WlanResult) {
        let r = match unsafe { this::<W>(ctx) }.start() {
            Ok(s) => {
                unsafe { *info_len = put(&s, info, cap) };
                Ok(())
            }
            Err(e) => Err(e),
        };
        unsafe { *res = result(r) };
    }

    unsafe extern "C" fn scan<W: Wlan>(ctx: *mut c_void, ssid: *const u8, ssid_len: usize, sink: WlanBssSink, sink_ctx: *mut c_void, res: *mut WlanResult) {
        let ssid = unsafe { bytes(ssid, ssid_len) };
        let r = unsafe { this::<W>(ctx) }.scan(ssid, &mut |b: &Bss| {
            let raw = b.raw();
            unsafe { sink(sink_ctx, &raw) };
        });
        unsafe { *res = result(r) };
    }

    unsafe extern "C" fn diagnostics<W: Wlan>(ctx: *mut c_void, buf: *mut u8, cap: usize) -> usize {
        let mut s = String::new();
        for (k, v) in unsafe { this::<W>(ctx) }.diagnostics() {
            s.push_str(&k);
            s.push('=');
            s.push_str(&v);
            s.push('\n');
        }
        unsafe { put(&s, buf, cap) }
    }

    unsafe extern "C" fn connect<W: Wlan>(ctx: *mut c_void, bss: *const WlanBss, rsn: *const u8, rsn_len: usize, aid: *mut u16, res: *mut WlanResult) {
        let b = unsafe { &*bss };
        let bss = Bss {
            bssid: b.bssid,
            channel: b.channel,
            rssi: b.rssi,
            capability: b.capability,
            beacon_interval: b.beacon_interval,
            ies: unsafe { bytes(b.ies, b.ies_len) },
        };
        let rsn = (!rsn.is_null()).then(|| unsafe { bytes(rsn, rsn_len) });
        let r = unsafe { this::<W>(ctx) }.connect(&bss, rsn).map(|a| unsafe { *aid = a });
        unsafe { *res = result(r) };
    }

    unsafe extern "C" fn disconnect<W: Wlan>(ctx: *mut c_void) {
        unsafe { this::<W>(ctx) }.disconnect()
    }

    unsafe extern "C" fn set_power_save<W: Wlan>(ctx: *mut c_void, on: bool, res: *mut WlanResult) {
        let r = unsafe { this::<W>(ctx) }.set_power_save(on);
        unsafe { *res = result(r) };
    }

    unsafe extern "C" fn set_key<W: Wlan>(ctx: *mut c_void, key: *const WlanKey, res: *mut WlanResult) {
        let k = unsafe { &*key };
        let key = Key { pairwise: k.pairwise, peer: k.peer, index: k.index, key: unsafe { bytes(k.key, k.key_len) }, rsc: k.rsc, first: k.first };
        let r = unsafe { this::<W>(ctx) }.set_key(&key);
        unsafe { *res = result(r) };
    }

    unsafe extern "C" fn send<W: Wlan>(ctx: *mut c_void, frame: *const u8, len: usize) -> bool {
        unsafe { this::<W>(ctx).send(bytes(frame, len)) }
    }

    unsafe extern "C" fn flush_tx<W: Wlan>(ctx: *mut c_void, ms: u64) {
        unsafe { this::<W>(ctx) }.flush_tx(ms)
    }

    unsafe extern "C" fn poll<W: Wlan>(ctx: *mut c_void, sink: WlanEventSink, sink_ctx: *mut c_void) {
        unsafe { this::<W>(ctx) }.poll(&mut |e: Event| {
            let (kind, detail, data) = match e {
                Event::Frame(f) => (crate::WLAN_EVENT_FRAME, 0, f),
                Event::Disconnected { why, reason } => (crate::WLAN_EVENT_DISCONNECTED, reason as u32, why.as_bytes()),
                Event::Other(c) => (crate::WLAN_EVENT_OTHER, c, &[][..]),
            };
            unsafe { sink(sink_ctx, kind, detail, data.as_ptr(), data.len()) };
        })
    }

    /// Hand `chip` to the WiFi layer. The kernel keeps it for good.
    pub fn register<W: Wlan>(chip: Arc<W>) -> bool {
        let ops = WlanOps {
            size: core::mem::size_of::<WlanOps>(),
            name: name::<W>,
            caps: caps::<W>,
            mac: mac::<W>,
            start: start::<W>,
            scan: scan::<W>,
            diagnostics: diagnostics::<W>,
            connect: connect::<W>,
            disconnect: disconnect::<W>,
            set_power_save: set_power_save::<W>,
            set_key: set_key::<W>,
            send: send::<W>,
            flush_tx: flush_tx::<W>,
            poll: poll::<W>,
        };
        let ctx = Arc::into_raw(chip) as *mut c_void;
        let ok = unsafe { sys::ddk_wlan_register(&ops, ctx) };
        if ok {
            unsafe fn free<W>(c: usize) {
                drop(unsafe { Arc::from_raw(c as *const W) });
            }
            crate::module::keep_registered(ctx as usize, free::<W>);
        } else {
            drop(unsafe { Arc::from_raw(ctx as *const W) });
        }
        ok
    }

    /// Wake the WiFi thread (the chip's interrupt handler).
    pub fn kick() {
        unsafe { sys::ddk_wlan_kick() }
    }

    /// A line in the kernel log and in WIFI STATUS.
    pub fn log_str(s: &str) {
        unsafe { sys::ddk_wlan_log(s.as_ptr(), s.len()) }
    }

    pub fn log_fmt(args: core::fmt::Arguments) {
        let mut s = String::new();
        let _ = s.write_fmt(args);
        log_str(&s);
    }
}

/// [`wlan::log_fmt`]: a line in the kernel log and in WIFI STATUS.
#[macro_export]
macro_rules! wlog {
    ($($arg:tt)*) => { $crate::wlan::log_fmt(format_args!($($arg)*)) };
}

/// USB function drivers (DDK 2.1): devices the kernel's xHCI driver has
/// no driver for are offered to [`usb::Driver::probe`].
pub mod usb {
    use alloc::boxed::Box;
    use core::ffi::c_void;

    pub use crate::{UsbStream as Stream, USB_CONTROL_MAX as CONTROL_MAX, USB_PACKET_ERROR as PACKET_ERROR};
    use crate::{sys, UsbClaim, UsbDeviceInfo, UsbDriverOps};

    /// A USB device a module drives; it stops working once removed.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct Device(pub u64);

    /// Why a control transfer failed.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum Error {
        Stall,
        Gone,
        Timeout,
        Failed,
        /// A stream: no bandwidth left on the bus.
        Bandwidth,
    }

    /// A setup packet.
    #[derive(Clone, Copy, Debug)]
    pub struct Setup {
        pub request_type: u8,
        pub request: u8,
        pub value: u16,
        pub index: u16,
        pub length: u16,
    }

    impl Setup {
        pub fn bytes(&self) -> [u8; 8] {
            let mut b = [0u8; 8];
            b[0] = self.request_type;
            b[1] = self.request;
            b[2..4].copy_from_slice(&self.value.to_le_bytes());
            b[4..6].copy_from_slice(&self.index.to_le_bytes());
            b[6..8].copy_from_slice(&self.length.to_le_bytes());
            b
        }
    }

    impl Device {
        /// A control transfer; `data` is at least `s.length` bytes (at
        /// most [`CONTROL_MAX`]). The bytes moved.
        pub fn control(&self, s: Setup, data: &mut [u8], timeout_ms: u64) -> Result<usize, Error> {
            if data.len() < s.length as usize || s.length as usize > CONTROL_MAX {
                return Err(Error::Failed);
            }
            let r = unsafe { sys::ddk_usb_control(self.0, s.bytes().as_ptr(), data.as_mut_ptr(), timeout_ms) };
            match r {
                n if n >= 0 => Ok(n as usize),
                crate::USB_STALL => Err(Error::Stall),
                crate::USB_GONE => Err(Error::Gone),
                crate::USB_TIMEOUT => Err(Error::Timeout),
                _ => Err(Error::Failed),
            }
        }

        /// Start the claimed endpoints (receive transfers of up to
        /// `rx_size` bytes).
        pub fn start(&self, rx_size: usize) -> bool {
            unsafe { sys::ddk_usb_start(self.0, rx_size) }
        }

        /// Send one bulk-OUT transfer; false if no buffer is free.
        pub fn send(&self, data: &[u8]) -> bool {
            unsafe { sys::ddk_usb_send(self.0, data.as_ptr(), data.len()) }
        }

        /// The oldest received transfer, cut to `buf`; None when none.
        pub fn recv(&self, buf: &mut [u8]) -> Option<usize> {
            let n = unsafe { sys::ddk_usb_recv(self.0, buf.as_mut_ptr(), buf.len()) };
            (n >= 0).then_some(n as usize)
        }

        /// DDK 2.7. Start the stream `s`. Waits; not together with another
        /// call for the device but [`Device::stream_recv`].
        pub fn stream_start(&self, s: &Stream) -> Result<(), Error> {
            match unsafe { sys::ddk_usb_stream_start(self.0, s) } {
                0 => Ok(()),
                crate::USB_STALL => Err(Error::Stall),
                crate::USB_GONE => Err(Error::Gone),
                crate::USB_TIMEOUT => Err(Error::Timeout),
                crate::USB_NO_BANDWIDTH => Err(Error::Bandwidth),
                _ => Err(Error::Failed),
            }
        }

        /// DDK 2.7. The packets that came, one after another in `buf`,
        /// with their lengths (and [`PACKET_ERROR`]) in `lens`; how many.
        pub fn stream_recv(&self, buf: &mut [u8], lens: &mut [u32]) -> Result<usize, Error> {
            let n = unsafe { sys::ddk_usb_stream_recv(self.0, buf.as_mut_ptr(), buf.len(), lens.as_mut_ptr(), lens.len()) };
            if n >= 0 { Ok(n as usize) } else { Err(Error::Gone) }
        }

        /// DDK 2.7. End the stream, if there is one. Waits.
        pub fn stream_stop(&self) {
            unsafe { sys::ddk_usb_stream_stop(self.0) }
        }
    }

    /// What happened on a device ([`Driver::event`]).
    pub enum Event<'a> {
        Received,
        Interrupt(&'a [u8]),
        /// DDK 2.7. Packets of the stream wait ([`Device::stream_recv`]);
        /// not told again until that has returned 0.
        Stream,
        Gone,
    }

    /// A USB driver.
    pub trait Driver: Send + Sync + 'static {
        /// Whether to drive this configuration (`config`: its whole
        /// descriptor); which endpoints. The controller's lock is held,
        /// maybe in an interrupt: no waiting, no allocating, no USB calls.
        fn probe(&self, info: &UsbDeviceInfo, config: &[u8]) -> Option<UsbClaim>;
        /// Set the device up and [`Device::start`] it. Thread context.
        fn attach(&self, dev: Device, info: &UsbDeviceInfo, config: &[u8]) -> bool;
        /// Under the controller's lock, maybe in an interrupt: note it.
        fn event(&self, dev: Device, ev: Event<'_>);
    }

    unsafe fn slice<'a>(p: *const u8, len: usize) -> &'a [u8] {
        if p.is_null() || len == 0 { &[] } else { unsafe { core::slice::from_raw_parts(p, len) } }
    }

    unsafe extern "C" fn probe<D: Driver>(c: *mut c_void, info: *const UsbDeviceInfo, config: *const u8, len: usize, claim: *mut UsbClaim) -> bool {
        let d = unsafe { &*(c as *const D) };
        match d.probe(unsafe { &*info }, unsafe { slice(config, len) }) {
            Some(x) => {
                unsafe { *claim = x };
                true
            }
            None => false,
        }
    }

    unsafe extern "C" fn attach<D: Driver>(c: *mut c_void, dev: u64, info: *const UsbDeviceInfo, config: *const u8, len: usize) -> bool {
        let d = unsafe { &*(c as *const D) };
        d.attach(Device(dev), unsafe { &*info }, unsafe { slice(config, len) })
    }

    unsafe extern "C" fn event<D: Driver>(c: *mut c_void, dev: u64, kind: u32, data: *const u8, len: usize) {
        let d = unsafe { &*(c as *const D) };
        let ev = match kind {
            crate::USB_EVENT_RECEIVED => Event::Received,
            crate::USB_EVENT_INTERRUPT => Event::Interrupt(unsafe { slice(data, len) }),
            crate::USB_EVENT_GONE => Event::Gone,
            crate::USB_EVENT_STREAM => Event::Stream,
            _ => return,
        };
        d.event(Device(dev), ev);
    }

    /// Offer USB devices to `driver` until the module is unloaded.
    pub fn register<D: Driver>(driver: D) -> bool {
        let ops = UsbDriverOps { size: core::mem::size_of::<UsbDriverOps>(), probe: probe::<D>, attach: attach::<D>, event: event::<D> };
        let ctx = Box::into_raw(Box::new(driver)) as *mut c_void;
        let ok = unsafe { sys::ddk_usb_register(&ops, ctx) };
        if ok {
            unsafe fn free<D>(c: usize) {
                drop(unsafe { Box::from_raw(c as *mut D) });
            }
            crate::module::keep_registered(ctx as usize, free::<D>);
        } else {
            drop(unsafe { Box::from_raw(ctx as *mut D) });
        }
        ok
    }
}

/// Parallel ports (DDK 2.1): the hardware behind LPT1-LPT3.
pub mod parport {
    use alloc::boxed::Box;
    use alloc::vec::Vec;
    use core::ffi::c_void;

    use crate::{sys, ParportInfo, ParportOps, ParportWrite};

    /// The ports' hardware; `n` is 0-2. Errors are OS/2 error codes.
    pub trait Ports: Send + Sync + 'static {
        fn info(&self, n: usize) -> Option<ParportInfo>;
        /// Send `data`: (error, bytes sent).
        fn write(&self, n: usize, data: &[u8], how: &ParportWrite) -> (u32, usize);
        fn init_printer(&self, n: usize);
        fn device_id(&self, n: usize) -> Result<Vec<u8>, u32>;
        fn status(&self, n: usize) -> u8;
        fn reset_modes(&self, n: usize);
        /// (bytes sent, acknowledge interrupts).
        fn counters(&self, n: usize) -> (u64, u64);
    }

    fn me<'a, P>(c: *mut c_void) -> &'a P {
        unsafe { &*(c as *const P) }
    }

    unsafe extern "C" fn info<P: Ports>(c: *mut c_void, n: u32, out: *mut ParportInfo) -> bool {
        match me::<P>(c).info(n as usize) {
            Some(i) => {
                unsafe { *out = i };
                true
            }
            None => false,
        }
    }

    unsafe extern "C" fn write<P: Ports>(c: *mut c_void, n: u32, data: *const u8, len: usize, how: *const ParportWrite, done: *mut usize) -> u32 {
        let data = if data.is_null() || len == 0 { &[][..] } else { unsafe { core::slice::from_raw_parts(data, len) } };
        let (e, k) = me::<P>(c).write(n as usize, data, unsafe { &*how });
        unsafe { *done = k.min(len) };
        e
    }

    unsafe extern "C" fn init_printer<P: Ports>(c: *mut c_void, n: u32) {
        me::<P>(c).init_printer(n as usize)
    }

    unsafe extern "C" fn device_id<P: Ports>(c: *mut c_void, n: u32, buf: *mut u8, cap: usize, len: *mut usize) -> u32 {
        match me::<P>(c).device_id(n as usize) {
            Ok(id) => {
                let k = id.len().min(cap);
                unsafe {
                    core::ptr::copy_nonoverlapping(id.as_ptr(), buf, k);
                    *len = k;
                }
                0
            }
            Err(e) => e,
        }
    }

    unsafe extern "C" fn status<P: Ports>(c: *mut c_void, n: u32) -> u8 {
        me::<P>(c).status(n as usize)
    }

    unsafe extern "C" fn reset_modes<P: Ports>(c: *mut c_void, n: u32) {
        me::<P>(c).reset_modes(n as usize)
    }

    unsafe extern "C" fn counters<P: Ports>(c: *mut c_void, n: u32, sent: *mut u64, acked: *mut u64) {
        let (s, a) = me::<P>(c).counters(n as usize);
        unsafe {
            *sent = s;
            *acked = a;
        }
    }

    /// Drive the parallel ports until the module is unloaded.
    pub fn register<P: Ports>(ports: P) -> bool {
        let ops = ParportOps {
            size: core::mem::size_of::<ParportOps>(),
            info: info::<P>,
            write: write::<P>,
            init_printer: init_printer::<P>,
            device_id: device_id::<P>,
            status: status::<P>,
            reset_modes: reset_modes::<P>,
            counters: counters::<P>,
        };
        let ctx = Box::into_raw(Box::new(ports)) as *mut c_void;
        let ok = unsafe { sys::ddk_parport_register(&ops, ctx) };
        if ok {
            unsafe fn free<P>(c: usize) {
                drop(unsafe { Box::from_raw(c as *mut P) });
            }
            crate::module::keep_registered(ctx as usize, free::<P>);
        } else {
            drop(unsafe { Box::from_raw(ctx as *mut P) });
        }
        ok
    }
}
