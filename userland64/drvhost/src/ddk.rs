//! The DDK's functions in ring 3 (docs/DRIVER-PROCESSES.md, "The DDK in
//! ring 3"). Each has the type `rs2_ddk::sig` gives it. The classes a driver
//! process cannot serve yet refuse to register, and say so in the log.

use alloc::boxed::Box;
use alloc::vec::Vec;
use core::alloc::{GlobalAlloc, Layout};
use core::ffi::c_void;
use core::ptr::null_mut;
use core::sync::atomic::{AtomicBool, Ordering};

use os2::*;
use rs2_ddk::process as proto;
use rs2_ddk::*;

use crate::{rt, sys};

macro_rules! exports {
    ($($f:ident),* $(,)?) => {
        /// The functions' addresses, in the order of `EXPORT_NAMES`.
        pub fn table() -> Vec<usize> {
            let named: &[(&str, usize)] = &[$((stringify!($f), {
                let f: sig::$f = $f;
                f as usize
            })),*];
            const _: () = assert!([$(stringify!($f)),*].len() == EXPORT_NAMES.len(), "a DDK export is missing");
            EXPORT_NAMES.iter().map(|n| named.iter().find(|x| x.0 == *n).map_or(0, |x| x.1)).collect()
        }
    };
}

exports! {
    ddk_version, ddk_log, ddk_panic, ddk_alloc, ddk_alloc_zeroed, ddk_free, ddk_realloc, ddk_dma_alloc, ddk_dma_free,
    ddk_phys_to_virt, ddk_virt_to_phys, ddk_mmio_map, ddk_pci_read32, ddk_pci_write32, ddk_irq_setup, ddk_spin_enter,
    ddk_spin_exit, ddk_spin_relax, ddk_uptime_ms, ddk_sleep_ms, ddk_delay_ms, ddk_yield, ddk_thread_spawn, ddk_event_new,
    ddk_event_free, ddk_event_signal, ddk_event_wait, ddk_net_register, ddk_net_kick, ddk_audio_present, ddk_audio_register,
    ddk_thread_stopping, ddk_block_register, ddk_display_register, ddk_input_register, ddk_input_key, ddk_input_pointer,
    ddk_input_pointer_abs, ddk_input_wheel, ddk_cmdline, ddk_framebuffer, ddk_tsc_per_ms, ddk_free_pages, ddk_display_set_mode,
    ddk_file_read, ddk_wlan_register, ddk_wlan_kick, ddk_wlan_log, ddk_display_framebuffer, ddk_chardev_register,
    ddk_entropy_register, ddk_gpu3d_register, ddk_gpu3d_signal, ddk_display_host_size_changed, ddk_usb_register,
    ddk_usb_control, ddk_usb_start, ddk_usb_send, ddk_usb_recv, ddk_parport_register, ddk_acpi_device, ddk_isa_irq_setup,
    ddk_may_sleep, ddk_thread_interrupted, ddk_input_touch, ddk_input_pointer_screen, ddk_acpi_second_screen, ddk_probe_later, ddk_card_power, ddk_acpi_try, ddk_acpi_i2c_hid,
    ddk_usb_stream_start, ddk_usb_stream_recv, ddk_usb_stream_stop,
}

/// Not in a driver process yet.
fn missing(what: &str) -> bool {
    rt::log(&alloc::format!("drvhost: {what}: not in a driver process yet\n"));
    false
}

unsafe fn bytes<'a>(p: *const u8, len: usize) -> &'a [u8] {
    if p.is_null() || len == 0 { &[] } else { unsafe { core::slice::from_raw_parts(p, len) } }
}

extern "C" fn ddk_version() -> u32 {
    version_word(DDK_MAJOR, DDK_MINOR)
}

unsafe extern "C" fn ddk_log(p: *const u8, len: usize) {
    for piece in unsafe { bytes(p, len) }.chunks(4096) {
        unsafe { sys::log(piece.as_ptr(), piece.len(), 0) };
    }
}

unsafe extern "C" fn ddk_panic(p: *const u8, len: usize) -> ! {
    unsafe { sys::panic(p, len) };
    // The process ends as the call returns.
    loop {
        unsafe { DosSleep(1000) };
    }
}

// ---- Memory ----

static HEAP: heap::Os2Heap = heap::Os2Heap;

unsafe extern "C" fn ddk_alloc(size: usize, align: usize) -> *mut u8 {
    match Layout::from_size_align(size, align) {
        Ok(_) if size == 0 => align as *mut u8,
        Ok(l) => unsafe { HEAP.alloc(l) },
        Err(_) => null_mut(),
    }
}

unsafe extern "C" fn ddk_alloc_zeroed(size: usize, align: usize) -> *mut u8 {
    match Layout::from_size_align(size, align) {
        Ok(_) if size == 0 => align as *mut u8,
        Ok(l) => unsafe { HEAP.alloc_zeroed(l) },
        Err(_) => null_mut(),
    }
}

unsafe extern "C" fn ddk_free(p: *mut u8, size: usize, align: usize) {
    if let Ok(l) = Layout::from_size_align(size, align)
        && size != 0
        && !p.is_null()
    {
        unsafe { HEAP.dealloc(p, l) };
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
    match (Layout::from_size_align(size, align), Layout::from_size_align(new_size, align)) {
        (Ok(l), Ok(_)) => unsafe { HEAP.realloc(p, l, new_size) },
        _ => null_mut(),
    }
}

/// DMA memory: physical address, bytes, address here.
static DMA: rt::Lock<Vec<(u64, u64, u64)>> = rt::Lock::new(Vec::new());

extern "C" fn ddk_dma_alloc(size: usize, limit: u64) -> u64 {
    let mut out = [0u64; 2];
    if unsafe { sys::dma_alloc(size, limit, &mut out) } != 0 {
        return 0;
    }
    DMA.with(|v| v.push((out[0], size.max(1).next_multiple_of(4096) as u64, out[1])));
    out[0]
}

extern "C" fn ddk_dma_free(phys: u64, _bytes: usize) {
    let at = DMA.with(|v| v.iter().position(|d| d.0 == phys).map(|i| v.swap_remove(i).2));
    if let Some(at) = at {
        unsafe { sys::dma_free(at) };
    }
}

extern "C" fn ddk_phys_to_virt(phys: u64) -> *mut u8 {
    let at = DMA.with(|v| v.iter().find(|d| (d.0..d.0 + d.1).contains(&phys)).map(|d| d.2 + (phys - d.0)));
    at.unwrap_or_else(|| {
        rt::log(&alloc::format!("drvhost: phys_to_virt({phys:#x}): not the driver's DMA memory\n"));
        0
    }) as *mut u8
}

extern "C" fn ddk_virt_to_phys(p: *const u8) -> u64 {
    let a = p as u64;
    DMA.with(|v| v.iter().find(|d| (d.2..d.2 + d.1).contains(&a)).map(|d| d.0 + (a - d.2))).unwrap_or_else(|| {
        rt::log(&alloc::format!("drvhost: virt_to_phys({a:#x}): not the driver's DMA memory\n"));
        0
    })
}

extern "C" fn ddk_mmio_map(phys: u64, size: u64) -> *mut u8 {
    let mut at = 0;
    if unsafe { sys::mmio_map(phys, size, &mut at) } != 0 {
        return null_mut();
    }
    at as *mut u8
}

// ---- PCI and interrupts ----

extern "C" fn ddk_pci_read32(bus: u8, dev: u8, func: u8, off: u8) -> u32 {
    let mut v = u32::MAX;
    unsafe { sys::pci_read(proto::bdf(bus, dev, func), off as u32, &mut v) };
    v
}

extern "C" fn ddk_pci_write32(bus: u8, dev: u8, func: u8, off: u8, v: u32) {
    unsafe { sys::pci_write(proto::bdf(bus, dev, func), off as u32, v) };
}

unsafe extern "C" fn ddk_irq_setup(dev: *const PciDevice, want: u32, handler: IrqHandler, ctx: usize, out: *mut IrqInfo) -> bool {
    let d = unsafe { &*dev };
    let mut o = [0u32; 3];
    let ok = unsafe { sys::irq_setup(proto::bdf(d.bus, d.dev, d.func), want, &mut o) } == 0 && rt::handle(o[0], handler, ctx);
    if !out.is_null() {
        unsafe { *out = if ok { IrqInfo { kind: o[1], number: o[2] } } else { IrqInfo::default() } };
    }
    ok
}

unsafe extern "C" fn ddk_isa_irq_setup(level: u8, handler: IrqHandler, ctx: usize) -> bool {
    let mut id = 0;
    unsafe { sys::isa_irq(level as u32, &mut id) == 0 && rt::handle(id, handler, ctx) }
}

/// Not from here: a card stays as it is.
extern "C" fn ddk_card_power(_bus: u8, on: bool) -> bool {
    on
}

/// (Display drivers with a second panel run in the kernel only.)
extern "C" fn ddk_acpi_second_screen(_on: bool) {}

/// (Only for modules in the kernel.)
extern "C" fn ddk_acpi_try(_line: *const u8, _len: usize) {}

/// (A process's driver starts when threads run.)
extern "C" fn ddk_probe_later() -> bool {
    false
}

/// (The I2C touchpads' module runs in the kernel only.)
unsafe extern "C" fn ddk_acpi_i2c_hid(_index: u32, _out: *mut rs2_ddk::I2cHidInfo) -> i32 {
    0
}

unsafe extern "C" fn ddk_acpi_device(hid: *const u8, len: usize, index: u32, out: *mut AcpiDevice) -> bool {
    let mut d = AcpiDevice::default();
    if unsafe { sys::acpi_device(hid, len, index, &mut d) } != 0 {
        return false;
    }
    if !out.is_null() {
        unsafe { *out = d };
    }
    true
}

// ---- Locks, time, threads, events ----

extern "C" fn ddk_spin_enter() -> bool {
    rt::enter();
    true
}

extern "C" fn ddk_spin_exit(_irq: bool) {
    rt::exit();
}

extern "C" fn ddk_spin_relax() {
    rt::relax();
}

extern "C" fn ddk_may_sleep() -> bool {
    rt::may_sleep()
}

extern "C" fn ddk_uptime_ms() -> u64 {
    rt::query()[0]
}

extern "C" fn ddk_free_pages() -> u64 {
    rt::query()[1]
}

extern "C" fn ddk_tsc_per_ms() -> u64 {
    rt::tsc_per_ms()
}

extern "C" fn ddk_sleep_ms(ms: u64) {
    rt::sleep(ms);
}

extern "C" fn ddk_delay_ms(ms: u64) {
    rt::delay(ms);
}

extern "C" fn ddk_yield() {
    unsafe { DosSleep(0) };
}

unsafe extern "C" fn ddk_thread_spawn(_name: *const u8, _len: usize, entry: ThreadEntry, ctx: usize) -> bool {
    rt::spawn(entry, ctx)
}

extern "C" fn ddk_thread_stopping() -> bool {
    rt::stopping()
}

extern "C" fn ddk_thread_interrupted() -> bool {
    rt::stopping() || rt::cancelled()
}

extern "C" fn ddk_event_new() -> *mut c_void {
    rt::event_new() as usize as *mut c_void
}

unsafe extern "C" fn ddk_event_free(e: *mut c_void) {
    if !e.is_null() {
        rt::event_free(e as usize as u32);
    }
}

unsafe extern "C" fn ddk_event_signal(e: *mut c_void) {
    rt::event_signal(e as usize as u32);
}

unsafe extern "C" fn ddk_event_wait(e: *mut c_void, ms: u64) -> bool {
    rt::event_wait(e as usize as u32, ms)
}

// ---- The system ----

static CMDLINE: rt::Lock<(Vec<u8>, usize)> = rt::Lock::new((Vec::new(), 0));

pub fn set_cmdline(b: &[u8], whole: usize) {
    CMDLINE.with(|c| *c = (b.to_vec(), whole));
}

unsafe extern "C" fn ddk_cmdline(buf: *mut u8, cap: usize) -> usize {
    CMDLINE.with(|c| {
        let n = c.0.len().min(cap);
        unsafe { core::ptr::copy_nonoverlapping(c.0.as_ptr(), buf, n) };
        c.1
    })
}

unsafe extern "C" fn ddk_file_read(path: *const u8, len: usize, data: *mut *mut u8, out_len: *mut usize) -> bool {
    // (A copy: DosOpen takes no name above 4 GB, where the module is.)
    let mut name = unsafe { bytes(path, len) }.to_vec();
    name.push(0);
    let mut got: Vec<u8> = Vec::new();
    let (mut h, mut act) = (0, 0);
    unsafe {
        // Read only, others may read.
        if DosOpen(name.as_ptr() as PCSZ, &mut h, &mut act, 0, 0, 1, 0x20, null_mut()) != 0 {
            return false;
        }
        let mut ok = true;
        loop {
            if got.try_reserve(0x1_0000).is_err() {
                ok = false;
                break;
            }
            let mut n = 0;
            let at = got.as_mut_ptr().add(got.len());
            if DosRead(h, at as PVOID, 0x1_0000, &mut n) != 0 {
                ok = false;
                break;
            }
            if n == 0 {
                break;
            }
            got.set_len(got.len() + n as usize);
        }
        DosClose(h);
        if !ok {
            return false;
        }
        let p = if got.is_empty() { null_mut() } else { ddk_alloc(got.len(), 1) };
        if !got.is_empty() {
            if p.is_null() {
                return false;
            }
            core::ptr::copy_nonoverlapping(got.as_ptr(), p, got.len());
        }
        *data = p;
        *out_len = got.len();
    }
    true
}

// ---- Classes ----

/// A character device of the module's: requests name it by its address.
pub struct CharObject {
    pub ops: CharOps,
    pub ctx: usize,
}

unsafe extern "C" fn ddk_chardev_register(name: *const u8, len: usize, ops: *const CharOps, ctx: *mut c_void) -> bool {
    if ops.is_null() || unsafe { (*ops).size } < CHAR_OPS_SIZE_1_8 {
        return false;
    }
    // A DDK 1.8 table ends before `read` and `write` (None).
    let ops = unsafe {
        let mut o = core::mem::MaybeUninit::<CharOps>::zeroed();
        core::ptr::copy_nonoverlapping(ops as *const u8, o.as_mut_ptr() as *mut u8, (*ops).size.min(size_of::<CharOps>()));
        o.assume_init()
    };
    let o = Box::into_raw(Box::new(CharObject { ops, ctx: ctx as usize }));
    let ok = unsafe { sys::register(proto::CLASS_CHAR, o as u64, name, len) } == 0;
    if !ok {
        drop(unsafe { Box::from_raw(o) });
    }
    ok
}

unsafe extern "C" fn ddk_net_register(ops: *const NicOps, ctx: *mut c_void) -> bool {
    !ops.is_null() && unsafe { (*ops).size } >= size_of::<NicOps>() && crate::net::register(unsafe { &*ops }, ctx)
}

extern "C" fn ddk_net_kick() {
    if !rt::kicked() {
        unsafe { sys::net_kick(proto::KICK_DRIVER) };
    }
}

extern "C" fn ddk_audio_present() -> bool {
    rt::query()[2] != 0
}
unsafe extern "C" fn ddk_audio_register(out: *const AudioOutOps, out_ctx: *mut c_void, inp: *const AudioInOps, in_ctx: *mut c_void) -> bool {
    unsafe {
        if out.is_null() || (*out).size < size_of::<AudioOutOps>() || (!inp.is_null() && (*inp).size < size_of::<AudioInOps>()) {
            return false;
        }
        crate::sound::register(&*out, out_ctx, inp.as_ref().map(|i| (*i, in_ctx)))
    }
}
unsafe extern "C" fn ddk_block_register(_: *const BlockOps, _: *mut c_void, _: bool) -> bool {
    missing("disks")
}
/// The module's display driver.
pub struct DisplayObject {
    pub ops: DisplayOps,
    pub ctx: usize,
}

unsafe extern "C" fn ddk_display_register(ops: *const DisplayOps, ctx: *mut c_void) -> bool {
    if ops.is_null() || unsafe { (*ops).size } < DISPLAY_OPS_SIZE_1_3 {
        return false;
    }
    // A DDK 1.3 table ends before `preferred` (None).
    let ops = unsafe {
        let mut o = core::mem::MaybeUninit::<DisplayOps>::zeroed();
        core::ptr::copy_nonoverlapping(ops as *const u8, o.as_mut_ptr() as *mut u8, (*ops).size.min(size_of::<DisplayOps>()));
        o.assume_init()
    };
    let update = if ops.update.is_some() { proto::DISPLAY_HAS_UPDATE } else { 0 };
    let cursor = if ops.define_cursor.is_some() && ops.move_cursor.is_some() { proto::DISPLAY_HAS_CURSOR } else { 0 };
    let o = Box::into_raw(Box::new(DisplayObject { ops, ctx: ctx as usize }));
    let ok = unsafe { sys::register(proto::CLASS_DISPLAY, o as u64, core::ptr::null(), update | cursor) } == 0;
    if !ok {
        drop(unsafe { Box::from_raw(o) });
    } else if update | cursor != 0 {
        crate::screen::start(o);
    }
    ok
}
/// An input device of the module's.
pub struct InputObject {
    pub ops: InputOps,
    pub ctx: usize,
    /// Held while the module looks at it for a PS/2 mouse interrupt.
    pub aux: rt::Lock<()>,
}

unsafe extern "C" fn ddk_input_register(ops: *const InputOps, ctx: *mut c_void) -> u32 {
    if ops.is_null() || unsafe { (*ops).size } < INPUT_OPS_SIZE_1_3 {
        return 0;
    }
    // A DDK 1.3 table ends before the PS/2 port's entries (None).
    let ops = unsafe {
        let mut o = core::mem::MaybeUninit::<InputOps>::zeroed();
        core::ptr::copy_nonoverlapping(ops as *const u8, o.as_mut_ptr() as *mut u8, (*ops).size.min(size_of::<InputOps>()));
        o.assume_init()
    };
    let aux = if ops.aux_ready.is_some() && ops.aux_interrupt.is_some() { proto::INPUT_AUX } else { 0 };
    let kinds = ops.kinds & !proto::INPUT_AUX | aux;
    // (It stays: the kernel may ask it something at once.)
    let o = Box::into_raw(Box::new(InputObject { ops, ctx: ctx as usize, aux: rt::Lock::new(()) }));
    let mut handle = 0;
    if unsafe { sys::input_register(o as u64, kinds, &mut handle) } == 0 { handle } else { 0 }
}

fn input_event(handle: u32, what: u32, args: [u32; 6]) {
    unsafe { sys::input_event(handle, &proto::InputEvent { what, args }) };
}

extern "C" fn ddk_input_key(handle: u32, scancode: u8, ext: bool) {
    input_event(handle, proto::EVENT_KEY, [scancode as u32, ext as u32, 0, 0, 0, 0]);
}
extern "C" fn ddk_input_pointer(handle: u32, buttons: u8, dx: i32, dy: i32) {
    input_event(handle, proto::EVENT_POINTER, [buttons as u32, dx as u32, dy as u32, 0, 0, 0]);
}
extern "C" fn ddk_input_pointer_abs(handle: u32, buttons: u8, x: u32, y: u32, max_x: u32, max_y: u32) {
    input_event(handle, proto::EVENT_POINTER_ABS, [buttons as u32, x, y, max_x, max_y, 0]);
}
extern "C" fn ddk_input_wheel(handle: u32, v: i32, h: i32) {
    input_event(handle, proto::EVENT_WHEEL, [v as u32, h as u32, 0, 0, 0, 0]);
}
extern "C" fn ddk_input_touch(handle: u32, contact: u32, x: u32, y: u32, max_x: u32, max_y: u32, z: u32) {
    input_event(handle, proto::EVENT_TOUCH, [contact, x, y, max_x, max_y, z]);
}
extern "C" fn ddk_input_pointer_screen(handle: u32, screen: u32, buttons: u8, x: u32, y: u32, max_x: u32, max_y: u32) {
    input_event(handle, proto::EVENT_POINTER_SCREEN, [screen << 8 | buttons as u32, x, y, max_x, max_y, 0]);
}
unsafe extern "C" fn ddk_framebuffer(out: *mut Framebuffer) -> bool {
    let mut fb = Framebuffer::default();
    let ok = unsafe { sys::display_call(proto::DISPLAY_QUERY, &mut fb, 0, 0) } == 0;
    if ok && !out.is_null() {
        unsafe { *out = fb };
    }
    ok
}
extern "C" fn ddk_display_set_mode(w: u32, h: u32) -> bool {
    unsafe { sys::display_call(proto::DISPLAY_MODE, core::ptr::null_mut(), w, h) == 0 }
}
unsafe extern "C" fn ddk_wlan_register(ops: *const WlanOps, ctx: *mut c_void) -> bool {
    !ops.is_null() && unsafe { (*ops).size } >= size_of::<WlanOps>() && crate::wlan::register(unsafe { &*ops }, ctx)
}
extern "C" fn ddk_wlan_kick() {
    unsafe { sys::net_kick(proto::KICK_WLAN) };
}
unsafe extern "C" fn ddk_wlan_log(p: *const u8, len: usize) {
    unsafe { sys::log(p, len, proto::LOG_WLAN) };
}
unsafe extern "C" fn ddk_display_framebuffer(fb: *const Framebuffer) -> bool {
    !fb.is_null() && unsafe { sys::display_call(proto::DISPLAY_SHOWS, fb as *mut Framebuffer, 0, 0) == 0 }
}
/// An entropy source of the module's.
pub struct EntropyObject {
    pub ops: EntropyOps,
    pub ctx: usize,
}

unsafe extern "C" fn ddk_entropy_register(ops: *const EntropyOps, ctx: *mut c_void) -> bool {
    if ops.is_null() || unsafe { (*ops).size } < size_of::<EntropyOps>() {
        return false;
    }
    let o = Box::into_raw(Box::new(EntropyObject { ops: unsafe { *ops }, ctx: ctx as usize }));
    let ok = unsafe { sys::register(proto::CLASS_ENTROPY, o as u64, core::ptr::null(), 0) } == 0;
    if !ok {
        drop(unsafe { Box::from_raw(o) });
    }
    ok
}
unsafe extern "C" fn ddk_gpu3d_register(_: *const Gpu3dOps, _: *mut c_void) -> bool {
    missing("3D acceleration")
}
extern "C" fn ddk_gpu3d_signal() {}
extern "C" fn ddk_display_host_size_changed() {
    unsafe { sys::display_call(proto::DISPLAY_HOST_SIZE, core::ptr::null_mut(), 0, 0) };
}
unsafe extern "C" fn ddk_usb_register(ops: *const UsbDriverOps, ctx: *mut c_void) -> bool {
    !ops.is_null() && unsafe { (*ops).size } >= size_of::<UsbDriverOps>() && crate::usb::register(unsafe { &*ops }, ctx)
}
unsafe extern "C" fn ddk_usb_control(dev: u64, setup: *const u8, data: *mut u8, ms: u64) -> i32 {
    let mut r = USB_GONE;
    if unsafe { sys::usb_control(dev, setup, data, ms, &mut r) } == 0 { r } else { USB_GONE }
}
extern "C" fn ddk_usb_start(dev: u64, rx_size: usize) -> bool {
    unsafe { sys::usb_start(dev, rx_size) == 0 }
}
unsafe extern "C" fn ddk_usb_send(dev: u64, data: *const u8, len: usize) -> bool {
    unsafe { sys::usb_send(dev, data, len) == 0 }
}
unsafe extern "C" fn ddk_usb_recv(dev: u64, buf: *mut u8, cap: usize) -> isize {
    let mut n = 0;
    if unsafe { sys::usb_recv(dev, buf, cap, &mut n) } == 0 { n as isize } else { -1 }
}
unsafe extern "C" fn ddk_usb_stream_start(dev: u64, s: *const UsbStream) -> i32 {
    let mut r = USB_GONE;
    if s.is_null() {
        return USB_FAILED;
    }
    if unsafe { sys::usb_stream(dev, s, &mut r) } == 0 { r } else { USB_GONE }
}
unsafe extern "C" fn ddk_usb_stream_recv(dev: u64, buf: *mut u8, cap: usize, lens: *mut u32, max: usize) -> i32 {
    let mut r = USB_GONE;
    if unsafe { sys::usb_stream_recv(dev, buf, cap, lens, max, &mut r) } == 0 { r } else { USB_GONE }
}
extern "C" fn ddk_usb_stream_stop(dev: u64) {
    let mut r = 0;
    unsafe { sys::usb_stream(dev, core::ptr::null(), &mut r) };
}

/// The module's parallel port driver.
pub struct ParportObject {
    pub ops: ParportOps,
    pub ctx: usize,
    turns: [AtomicBool; PORTS],
}

/// LPT1-LPT3.
const PORTS: usize = 3;

/// A port's turn ([`ParportObject::turn`]), until it is dropped.
pub struct Turn<'a>(&'a AtomicBool);

impl Drop for Turn<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

impl ParportObject {
    pub fn turn(&self, n: u32) -> Turn<'_> {
        let t = &self.turns[n as usize % PORTS];
        while t.swap(true, Ordering::Acquire) {
            unsafe { DosSleep(1) };
        }
        Turn(t)
    }
}

unsafe extern "C" fn ddk_parport_register(ops: *const ParportOps, ctx: *mut c_void) -> bool {
    if ops.is_null() || unsafe { (*ops).size } < size_of::<ParportOps>() {
        return false;
    }
    let o = Box::into_raw(Box::new(ParportObject { ops: unsafe { *ops }, ctx: ctx as usize, turns: [const { AtomicBool::new(false) }; PORTS] }));
    let ok = unsafe { sys::register(proto::CLASS_PARPORT, o as u64, core::ptr::null(), 0) } == 0;
    if !ok {
        drop(unsafe { Box::from_raw(o) });
    }
    ok
}
