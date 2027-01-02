//! DRVHOST.EXE: runs one loadable kernel module (`.KMD`) in ring 3
//! (docs/DRIVER-PROCESSES.md). The kernel starts it (`KMOD LOAD /P`); it is
//! of no use started by hand.
//!
//! [`ddk`] has the `ddk_*` functions the module imports. The kernel puts the
//! module into this process with those as its imports ([`main`]'s first
//! call), and then asks things of it, which [`serve`]'s threads do.

#![no_std]

extern crate alloc;

mod ddk;
mod net;
mod rt;
mod screen;
mod sound;
mod usb;
mod wlan;

use alloc::vec::Vec;
use core::sync::atomic::{AtomicU32, Ordering};

use os2::*;
use rs2_ddk::process::{self as proto, Facts, Info, Reply, Request};
use rs2_ddk::{CharOps, ModuleInfo, ParportWrite, PciDevice};

os2::entry!(main);

/// The kernel's calls (`rs2_ddk::process`).
pub(crate) mod sys {
    use rs2_ddk::process::{DisplayWork, Facts, Info, InputEvent, NetInfo, Reply, Request, SoundInfo, SoundReport, SoundWanted, UsbEvent, WlanInfo};
    use rs2_ddk::{AcpiDevice, Framebuffer};

    unsafe extern "C" {
        #[link_name = "RS2API.810"]
        pub fn attach(version: u32, exports: *const usize, count: u32, info: *mut Info, cb: u32) -> u32;
        #[link_name = "RS2API.811"]
        pub fn ready(code: u32, facts: *const Facts) -> u32;
        #[link_name = "RS2API.812"]
        pub fn serve(reply: *const Reply, data: *const u8, req: *mut Request, buf: *mut u8, cap: usize) -> u32;
        #[link_name = "RS2API.813"]
        pub fn log(text: *const u8, len: usize, whose: u32) -> u32;
        #[link_name = "RS2API.814"]
        pub fn panic(text: *const u8, len: usize) -> u32;
        #[link_name = "RS2API.815"]
        pub fn dma_alloc(bytes: usize, limit: u64, out: *mut [u64; 2]) -> u32;
        #[link_name = "RS2API.816"]
        pub fn dma_free(at: u64) -> u32;
        #[link_name = "RS2API.817"]
        pub fn mmio_map(phys: u64, size: u64, out: *mut u64) -> u32;
        #[link_name = "RS2API.818"]
        pub fn pci_read(bdf: u32, off: u32, out: *mut u32) -> u32;
        #[link_name = "RS2API.819"]
        pub fn pci_write(bdf: u32, off: u32, v: u32) -> u32;
        #[link_name = "RS2API.820"]
        pub fn irq_setup(bdf: u32, want: u32, out: *mut [u32; 3]) -> u32;
        #[link_name = "RS2API.821"]
        pub fn irq_wait(id: u32, kick: u32) -> u32;
        #[link_name = "RS2API.822"]
        pub fn register(class: u32, object: u64, name: *const u8, len: usize) -> u32;
        #[link_name = "RS2API.823"]
        pub fn query(out: *mut [u64; 3]) -> u32;
        #[link_name = "RS2API.824"]
        pub fn net_register(object: u64, info: *mut NetInfo) -> u32;
        #[link_name = "RS2API.825"]
        pub fn net_wait(id: u32, tail: u32, ms: u32) -> u32;
        #[link_name = "RS2API.826"]
        pub fn net_kick(whom: u32) -> u32;
        #[link_name = "RS2API.827"]
        pub fn input_register(object: u64, kinds: u32, out: *mut u32) -> u32;
        #[link_name = "RS2API.828"]
        pub fn input_event(handle: u32, event: *const InputEvent) -> u32;
        #[link_name = "RS2API.829"]
        pub fn isa_irq(level: u32, out: *mut u32) -> u32;
        #[link_name = "RS2API.830"]
        pub fn acpi_device(hid: *const u8, len: usize, index: u32, out: *mut AcpiDevice) -> u32;
        #[link_name = "RS2API.831"]
        pub fn usb_wait(object: u64, kick: u32, event: *mut UsbEvent, buf: *mut u8, cap: usize) -> u32;
        #[link_name = "RS2API.832"]
        pub fn usb_control(dev: u64, setup: *const u8, data: *mut u8, ms: u64, out: *mut i32) -> u32;
        #[link_name = "RS2API.833"]
        pub fn usb_start(dev: u64, rx_size: usize) -> u32;
        #[link_name = "RS2API.834"]
        pub fn usb_send(dev: u64, data: *const u8, len: usize) -> u32;
        #[link_name = "RS2API.835"]
        pub fn usb_recv(dev: u64, buf: *mut u8, cap: usize, out: *mut u32) -> u32;
        #[link_name = "RS2API.843"]
        pub fn usb_stream(dev: u64, stream: *const rs2_ddk::UsbStream, out: *mut i32) -> u32;
        #[link_name = "RS2API.844"]
        pub fn usb_stream_recv(dev: u64, buf: *mut u8, cap: usize, lens: *mut u32, max: usize, out: *mut i32) -> u32;
        #[link_name = "RS2API.836"]
        pub fn net_drop(id: u32) -> u32;
        #[link_name = "RS2API.837"]
        pub fn sound_register(info: *const SoundInfo) -> u32;
        #[link_name = "RS2API.838"]
        pub fn sound_wait(report: *const SoundReport, wanted: *mut SoundWanted, ms: u32) -> u32;
        #[link_name = "RS2API.839"]
        pub fn wlan_register(object: u64, info: *const WlanInfo) -> u32;
        #[link_name = "RS2API.840"]
        pub fn wlan_wait(object: u64, buf: *mut u8, cap: usize, out: *mut u32) -> u32;
        #[link_name = "RS2API.841"]
        pub fn display_wait(left: *const DisplayWork, work: *mut DisplayWork, ms: u32) -> u32;
        #[link_name = "RS2API.842"]
        pub fn display_call(what: u32, fb: *mut Framebuffer, w: u32, h: u32) -> u32;
    }
}

const ERROR_INTERRUPT: u32 = 95;

/// The module's descriptor (set before any thread asks for it).
static MODULE: rt::Set<ModuleInfo> = rt::Set::new();

/// A `ModuleInfo` of the size the module gives it (an older one is
/// shorter).
unsafe fn descriptor(at: *const ModuleInfo) -> ModuleInfo {
    unsafe {
        let mut m = core::mem::MaybeUninit::<ModuleInfo>::zeroed();
        let n = ((*at).size as usize).min(size_of::<ModuleInfo>());
        core::ptr::copy_nonoverlapping(at as *const u8, m.as_mut_ptr() as *mut u8, n);
        m.assume_init()
    }
}

fn main(_: &os2::Startup) -> u32 {
    let table = ddk::table();
    let mut info: Info = proto::zeroed();
    let rc = unsafe { sys::attach(proto::VERSION, table.as_ptr(), table.len() as u32, &mut info, size_of::<Info>() as u32) };
    if rc != 0 {
        println!("DRVHOST runs a driver for the kernel (KMOD LOAD /P); it cannot be started by itself.");
        return rc;
    }
    rt::set_priority();
    rt::init(&info);
    MODULE.set(unsafe { descriptor(info.module as *const ModuleInfo) });
    let m = MODULE.get().unwrap();

    let mut f: Facts = proto::zeroed();
    let name = unsafe { core::slice::from_raw_parts(m.name, m.name_len.min(f.name.len())) };
    f.name[..name.len()].copy_from_slice(name);
    f.name_len = name.len() as u32;
    f.can_exit = (m.exit.is_some() && m.cleanup.is_some()) as u32;
    if m.probe.is_some() {
        let n = m.pci_count.min(proto::PCI_MAX);
        f.pci[..n].copy_from_slice(unsafe { core::slice::from_raw_parts(m.pci_ids, n) });
        f.pci_count = n as u32;
    }
    // What init registers may be used before it returns.
    spawn_server();
    let args = &info.args[..info.args_len as usize];
    let code = m.init.map_or(0, |init| unsafe { init(args.as_ptr(), args.len()) });
    unsafe { sys::ready(code as u32, &f) };
    serve()
}

/// Threads that wait for a request, and all of [`serve`]'s.
static IDLE: AtomicU32 = AtomicU32::new(0);
static SERVERS: AtomicU32 = AtomicU32::new(0);
/// Requests that can wait at once (a program's DosRead of a device that
/// has nothing).
const SERVERS_MAX: u32 = 64;

unsafe extern "C" fn server(_: usize) {
    serve();
}

fn spawn_server() {
    if SERVERS.fetch_add(1, Ordering::Relaxed) >= SERVERS_MAX || !rt::start_thread(server, 0) {
        SERVERS.fetch_sub(1, Ordering::Relaxed);
    }
}

/// Do what the kernel asks, one request after the other.
fn serve() -> ! {
    let mut buf: Vec<u8> = Vec::with_capacity(16 * 1024);
    let mut out: Vec<u8> = Vec::new();
    let mut reply: Option<Reply> = None;
    let mut req = Request::default();
    IDLE.fetch_add(1, Ordering::SeqCst);
    loop {
        let r = reply.as_ref().map_or(core::ptr::null(), |r| r as *const Reply);
        let rc = unsafe { sys::serve(r, out.as_ptr(), &mut req, buf.as_mut_ptr(), buf.capacity()) };
        reply = None;
        match rc {
            0 => {}
            ERROR_INTERRUPT => continue,
            proto::MORE_DATA => {
                buf.clear();
                buf.reserve(req.input as usize);
                continue;
            }
            _ => {
                rt::log("drvhost: the kernel refuses to serve\n");
                unsafe { DosExit(1, rc) };
                loop {}
            }
        }
        unsafe { buf.set_len(req.input as usize) };
        // Always one left to wait: this one may be a while.
        if IDLE.fetch_sub(1, Ordering::SeqCst) == 1 {
            spawn_server();
        }
        out.clear();
        rt::serving(req.id);
        let mut a = answer(&req, &mut buf, &mut out);
        rt::serving(0);
        a.id = req.id;
        a.output = out.len() as u32;
        reply = Some(a);
        IDLE.fetch_add(1, Ordering::SeqCst);
    }
}

fn answer(req: &Request, input: &mut [u8], out: &mut Vec<u8>) -> Reply {
    let mut r = Reply::default();
    match req.op {
        proto::OP_PROBE => {
            let d = unsafe { core::ptr::read_unaligned(input.as_ptr() as *const PciDevice) };
            r.status = MODULE.get().and_then(|m| m.probe).map_or(rs2_ddk::PROBE_DECLINED, |p| unsafe { p(&d) }) as u32;
        }
        proto::OP_EXIT => {
            let m = MODULE.get();
            r.status = !rt::unload(m.and_then(|m| m.exit), m.and_then(|m| m.cleanup)) as u32;
        }
        proto::OP_CANCEL => rt::cancel(req.args[0]),
        proto::OP_PARPORT_INFO..=proto::OP_PARPORT_COUNTERS => parallel(req, input, out, &mut r),
        proto::OP_DISPLAY_MODES..=proto::OP_DISPLAY_CURSOR => display(req, input, out, &mut r),
        proto::OP_WLAN_START..=proto::OP_WLAN_POLL => wlan::asked(req, input, out, &mut r),
        proto::OP_USB_PROBE | proto::OP_USB_ATTACH => usb::offered(req, input, out, &mut r),
        proto::OP_CHAR_OPEN..=proto::OP_CHAR_CANCEL => {
            let o = unsafe { &*(req.object as *const ddk::CharObject) };
            character(req, &o.ops, o.ctx as *mut _, input, out, &mut r);
        }
        proto::OP_INPUT_LEDS..=proto::OP_INPUT_AUX => {
            let o = unsafe { &*(req.object as *const ddk::InputObject) };
            let ctx = o.ctx as *mut _;
            match (req.op, o.ops.aux_ready, o.ops.aux_interrupt) {
                (proto::OP_INPUT_LEDS, ..) => unsafe { (o.ops.set_leds)(ctx, req.args[0] as u8) },
                (proto::OP_INPUT_AUX_READY, Some(f), _) => unsafe { f(ctx) },
                // Two threads of [`serve`] may have one each.
                (proto::OP_INPUT_AUX, _, Some(f)) => r.status = o.aux.with(|_| unsafe { f(ctx) }),
                _ => {}
            }
        }
        proto::OP_ENTROPY_FILL => {
            let o = unsafe { &*(req.object as *const ddk::EntropyObject) };
            let cap = req.output as usize;
            out.resize(cap, 0);
            let n = unsafe { (o.ops.fill)(o.ctx as *mut _, out.as_mut_ptr(), cap) };
            out.truncate(n);
        }
        op => {
            rt::log(&alloc::format!("drvhost: request {op} is not known\n"));
            r.status = 1;
        }
    }
    r
}

fn parallel(req: &Request, input: &[u8], out: &mut Vec<u8>, r: &mut Reply) {
    let o = unsafe { &*(req.object as *const ddk::ParportObject) };
    let (ctx, n) = (o.ctx as *mut core::ffi::c_void, req.args[0] as u32);
    // One at a time per port: one the kernel does not wait for any more may
    // still be at it.
    let turn = matches!(req.op, proto::OP_PARPORT_WRITE | proto::OP_PARPORT_INIT | proto::OP_PARPORT_ID).then(|| o.turn(n));
    unsafe {
        match req.op {
            proto::OP_PARPORT_INFO => {
                let mut i = rs2_ddk::ParportInfo::default();
                if (o.ops.info)(ctx, n, &mut i) {
                    r.status = 1;
                    out.extend_from_slice(proto::bytes_of(&i));
                }
            }
            proto::OP_PARPORT_WRITE => {
                let m = req.args[1];
                let how = ParportWrite { comm: m as u8, xfer: (m >> 8) as u8, infinite: (m >> 16) as u8, _reserved: 0, timeout_ms: req.args[2] as u32 };
                let mut done = 0usize;
                r.status = (o.ops.write)(ctx, n, input.as_ptr(), input.len(), &how, &mut done);
                r.vals[0] = done as u64;
            }
            proto::OP_PARPORT_INIT => (o.ops.init_printer)(ctx, n),
            proto::OP_PARPORT_ID => {
                let cap = req.output as usize;
                out.resize(cap, 0);
                let mut len = 0usize;
                r.status = (o.ops.device_id)(ctx, n, out.as_mut_ptr(), cap, &mut len);
                out.truncate(len);
            }
            proto::OP_PARPORT_STATUS => r.status = (o.ops.status)(ctx, n) as u32,
            proto::OP_PARPORT_RESET => (o.ops.reset_modes)(ctx, n),
            _ => {
                let (mut s, mut a) = (0u64, 0u64);
                (o.ops.counters)(ctx, n, &mut s, &mut a);
                r.vals = [s, a];
            }
        }
    }
    drop(turn);
}

/// (The kernel asks for one mode change at a time.)
fn display(req: &Request, input: &[u8], out: &mut Vec<u8>, r: &mut Reply) {
    let o = unsafe { &*(req.object as *const ddk::DisplayObject) };
    let ctx = o.ctx as *mut core::ffi::c_void;
    unsafe {
        match req.op {
            proto::OP_DISPLAY_MODES => {
                let mut m = [[0u32; 2]; 64];
                let max = (req.output as usize / 8).min(m.len());
                let n = (o.ops.modes)(ctx, m.as_mut_ptr(), max).min(max);
                m[..n].iter().flatten().for_each(|v| out.extend_from_slice(&v.to_le_bytes()));
            }
            proto::OP_DISPLAY_SET_MODE => {
                let mut fb = rs2_ddk::Framebuffer::default();
                if (o.ops.set_mode)(ctx, req.args[0] as u32, req.args[1] as u32, &mut fb) {
                    r.status = 1;
                    out.extend_from_slice(proto::bytes_of(&fb));
                }
            }
            proto::OP_DISPLAY_PM_AREA => {
                let (mut at, mut size) = (0, 0);
                r.status = (o.ops.pm_area)(ctx, &mut at, &mut size) as u32;
                r.vals = [at, size];
            }
            proto::OP_DISPLAY_CURSOR => {
                let pixels: Vec<u32> = input.chunks_exact(4).map(|p| u32::from_le_bytes(p.try_into().unwrap())).collect();
                let [w, h, hx, hy] = req.args.map(|a| a as u32);
                r.status = o.ops.define_cursor.is_some_and(|f| pixels.len() as u64 >= w as u64 * h as u64 && f(ctx, w, h, hx, hy, pixels.as_ptr())) as u32;
            }
            _ => {
                let (mut w, mut h) = (0, 0);
                r.status = o.ops.preferred.is_some_and(|f| f(ctx, &mut w, &mut h)) as u32;
                r.vals = [w as u64, h as u64];
            }
        }
    }
}

fn character(req: &Request, o: &CharOps, ctx: *mut core::ffi::c_void, input: &mut [u8], out: &mut Vec<u8>, r: &mut Reply) {
    unsafe {
        match req.op {
            proto::OP_CHAR_OPEN => r.status = (o.open)(ctx),
            proto::OP_CHAR_IOCTL => {
                let n = (req.args[2] as usize).min(input.len());
                let (params, data) = input.split_at_mut(n);
                // On a boundary of its own, as the kernel's buffers are.
                let mut data = data.to_vec();
                let (mut po, mut dn) = (0usize, 0usize);
                r.status = (o.ioctl)(
                    ctx,
                    req.args[0] as u32,
                    req.args[1] as u32,
                    params.as_mut_ptr(),
                    params.len(),
                    &mut po,
                    data.as_mut_ptr(),
                    data.len(),
                    &mut dn,
                );
                let (po, dn) = (po.min(params.len()), dn.min(data.len()));
                out.extend_from_slice(&params[..po]);
                out.extend_from_slice(&data[..dn]);
                r.vals = [po as u64, dn as u64];
            }
            proto::OP_CHAR_READ => {
                if let Some(f) = o.read {
                    let cap = req.output as usize;
                    out.resize(cap, 0);
                    let mut n = 0usize;
                    r.status = f(ctx, out.as_mut_ptr(), cap, &mut n);
                    out.truncate(n);
                }
            }
            proto::OP_CHAR_WRITE => match o.write {
                Some(f) => {
                    let mut n = 0usize;
                    r.status = f(ctx, input.as_ptr(), input.len(), &mut n);
                    r.vals[0] = n as u64;
                }
                None => r.vals[0] = input.len() as u64,
            },
            _ => (o.cancel)(ctx),
        }
    }
}
