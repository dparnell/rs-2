//! USB drivers in modules (DDK 2.1). The xHCI driver
//! (`crate::drivers::xhci`) enumerates every device and keeps hubs, mass
//! storage and HID keyboards and mice for itself; a configuration none of
//! those takes is offered to the module drivers registered here, in the
//! order they registered. The first whose `probe` claims endpoints gets
//! the device: xHCI sets the configuration, configures the endpoints and
//! has `attach` called on the "usb drivers" thread, where the module sets
//! the device up with control requests and starts its endpoints. From
//! then on the module sends and takes transfers through the exports
//! below; completions are reported through its `event` entry. The first
//! is USB Ethernet (CDC ECM and NCM, `USBNET.KMD`, `modules/usbnet`).
//!
//! A driver in a process (docs/DRIVER-PROCESSES.md) cannot be asked while
//! the controller's lock is held. The device waits without a driver while
//! the "usb drivers" thread asks, then its configuration is read again.
//!
//! A module that registers late gets the devices that have no driver yet
//! (they are read again); when one is unloaded, the devices it drove have
//! their endpoints deconfigured and wait for another driver.

use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::ffi::c_void;

use rs2_ddk::{UsbClaim, UsbDeviceInfo, UsbDriverOps, UsbStream};

use crate::drivers::xhci::{self, Handle, XferError};
use crate::drvproc::usb::Client;
use crate::drvproc::Driver as Process;
use crate::kmod::{gate_of, Gate};
use crate::sync::SpinLock;
use crate::task::kthread::Inbox;

/// A module in the kernel, or one in a process (`drvproc/usb.rs`).
#[derive(Clone)]
enum Server {
    Module(UsbDriverOps, usize),
    Process(Arc<Process>, Arc<Client>),
}

/// A module's USB driver.
#[derive(Clone)]
pub struct Driver {
    server: Server,
    pub gate: Arc<Gate>,
    /// The module's file ("USBNET.KMD"), for messages.
    pub name: String,
}

impl Driver {
    /// Not for one in a process, unless on the "usb drivers" thread.
    fn probe(&self, info: &UsbDeviceInfo, config: &[u8]) -> Option<UsbClaim> {
        let _pass = self.gate.enter()?;
        match &self.server {
            Server::Module(ops, ctx) => {
                let mut claim = UsbClaim::default();
                unsafe { (ops.probe)(*ctx as *mut c_void, info, config.as_ptr(), config.len(), &mut claim) }.then_some(claim)
            }
            Server::Process(p, c) => p.usb_probe(c, info, config),
        }
    }

    fn attach(&self, dev: u64, info: &UsbDeviceInfo, config: &[u8]) -> bool {
        let Some(_pass) = self.gate.enter() else { return false };
        match &self.server {
            Server::Module(ops, ctx) => unsafe { (ops.attach)(*ctx as *mut c_void, dev, info, config.as_ptr(), config.len()) },
            Server::Process(p, c) => p.usb_attach(c, dev, info, config),
        }
    }

    /// Tell the driver about device `dev` ([`rs2_ddk::USB_EVENT_RECEIVED`]
    /// ...). Called with the controller's lock held.
    pub fn event(&self, dev: u64, kind: u32, data: &[u8]) {
        let Some(_pass) = self.gate.enter() else { return };
        match &self.server {
            Server::Module(ops, ctx) => unsafe { (ops.event)(*ctx as *mut c_void, dev, kind, data.as_ptr(), data.len()) },
            Server::Process(_, c) => c.event(dev, kind, data),
        }
    }
}

static DRIVERS: SpinLock<Vec<Driver>> = SpinLock::new(Vec::new());

pub(super) unsafe fn register(ops: *const UsbDriverOps, ctx: *mut c_void) -> bool {
    if ops.is_null() || unsafe { (*ops).size } < core::mem::size_of::<UsbDriverOps>() {
        crate::println!("ddk: usb_register: operations table missing or too small");
        return false;
    }
    let ops = unsafe { core::ptr::read(ops) };
    let Some(gate) = gate_of(ops.probe as usize) else {
        crate::println!("ddk: usb_register: the table is not a module's");
        return false;
    };
    let name = crate::kmod::LOADED.lock().iter().find(|m| m.gate.id == gate.id).map_or_else(|| String::from("module"), |m| m.file.clone());
    add(Driver { server: Server::Module(ops, ctx as usize), gate, name })
}

/// A driver process has a USB driver.
pub fn register_process(p: Arc<Process>, c: Arc<Client>) -> bool {
    let (gate, name) = (p.gate.clone(), p.file.clone());
    add(Driver { server: Server::Process(p, c), gate, name })
}

fn add(d: Driver) -> bool {
    {
        let mut l = DRIVERS.lock();
        // (A process that ended meanwhile: `detach_owner` has been here.)
        if !d.gate.is_open() {
            return false;
        }
        crate::println!("ddk: {}: USB driver", d.name);
        l.push(d);
    }
    // Devices that have no driver yet are read again.
    xhci::reprobe();
    true
}

pub(super) fn detach_owner(id: u32) {
    let gone: Vec<Driver> = {
        let mut d = DRIVERS.lock();
        let g = d.iter().filter(|x| x.gate.id == id).cloned().collect();
        d.retain(|x| x.gate.id != id);
        g
    };
    for d in &gone {
        if let Server::Process(_, c) = &d.server {
            c.close();
        }
    }
    if !gone.is_empty() {
        crate::println!("ddk: module USB driver removed");
        xhci::driver_gone(id);
    }
}

/// What the module drivers say to a configuration.
pub enum Offer {
    Nobody,
    Claimed(Driver, UsbClaim),
    /// One in a process has to be asked first ([`Job::Ask`]).
    Ask(Driver),
}

/// Offer a configuration to the module drivers (the controller's lock is
/// held). `answered` has what a driver process said to it: whether it was
/// asked, and what it claims.
pub fn probe(info: &UsbDeviceInfo, config: &[u8], answered: impl Fn(u32) -> Option<Option<UsbClaim>>) -> Offer {
    let drivers: Vec<Driver> = DRIVERS.lock().clone();
    for d in drivers {
        let claim = match (&d.server, answered(d.gate.id)) {
            (Server::Module(..), _) => d.probe(info, config),
            (Server::Process(..), Some(a)) => a,
            (Server::Process(..), None) => return Offer::Ask(d),
        };
        if let Some(c) = claim {
            return Offer::Claimed(d, c);
        }
    }
    Offer::Nobody
}

/// What the "usb drivers" thread does.
pub enum Job {
    /// A device's endpoints are configured: its driver's `attach`.
    Attach(Handle),
    /// Whether the driver, in a process, wants a configuration.
    Ask(Handle, Driver, UsbDeviceInfo, Vec<u8>),
}

pub static JOBS: Inbox<Job> = Inbox::new();

/// Start the thread that runs the drivers' `attach`, and asks those in
/// processes.
pub fn start_thread() {
    crate::task::kthread::spawn("usb drivers", || loop {
        let h = match JOBS.take() {
            Job::Attach(h) => h,
            Job::Ask(h, drv, info, config) => {
                let claim = drv.probe(&info, &config);
                xhci::func_answered(h, drv.gate.id, info.config_index, claim);
                continue;
            }
        };
        let Some((drv, info, config)) = xhci::func_attach_info(h) else { continue };
        let ok = drv.attach(h.to_u64(), &info, &config);
        xhci::func_attached(h, ok, &drv);
    });
}

pub fn handle(dev: u64) -> Handle {
    Handle::from_u64(dev)
}

/// Whether the module with gate `id` has a USB driver.
pub fn registered(id: u32) -> bool {
    DRIVERS.lock().iter().any(|d| d.gate.id == id)
}

/// Whether the module with gate `id` drives `dev`.
pub fn owned(dev: u64, id: u32) -> bool {
    xhci::func_owner(handle(dev)) == Some(id)
}

pub(super) unsafe fn control(dev: u64, setup: *const u8, data: *mut u8, timeout_ms: u64) -> i32 {
    if setup.is_null() {
        return rs2_ddk::USB_FAILED;
    }
    let mut s = [0u8; 8];
    unsafe { core::ptr::copy_nonoverlapping(setup, s.as_mut_ptr(), 8) };
    let len = u16::from_le_bytes([s[6], s[7]]) as usize;
    if len > rs2_ddk::USB_CONTROL_MAX || (len > 0 && data.is_null()) {
        return rs2_ddk::USB_FAILED;
    }
    let buf = if len == 0 { &mut [][..] } else { unsafe { core::slice::from_raw_parts_mut(data, len) } };
    transfer(dev, s, buf, timeout_ms)
}

/// A control transfer: bytes moved, or a `USB_*` error.
pub fn transfer(dev: u64, setup: [u8; 8], buf: &mut [u8], timeout_ms: u64) -> i32 {
    match xhci::func_control(handle(dev), setup, buf, timeout_ms.clamp(1, 60_000)) {
        Ok(n) => n as i32,
        Err(e) => code(e),
    }
}

fn code(e: XferError) -> i32 {
    match e {
        XferError::Stall => rs2_ddk::USB_STALL,
        XferError::Gone => rs2_ddk::USB_GONE,
        XferError::Timeout => rs2_ddk::USB_TIMEOUT,
        XferError::Bandwidth => rs2_ddk::USB_NO_BANDWIDTH,
        XferError::Failed(_) => rs2_ddk::USB_FAILED,
    }
}

/// Start a device's stream: 0 or a `USB_*` error.
pub fn stream_start(dev: u64, s: &UsbStream) -> i32 {
    xhci::stream_start(handle(dev), s).map_or_else(code, |()| 0)
}

/// The packets of the stream that came: how many, or [`rs2_ddk::USB_GONE`].
pub fn stream_receive(dev: u64, buf: &mut [u8], lens: &mut [u32]) -> i32 {
    xhci::stream_recv(handle(dev), buf, lens).map_or_else(code, |n| n as i32)
}

pub fn start_endpoints(dev: u64, rx_size: usize) -> bool {
    xhci::func_start(handle(dev), rx_size)
}

pub(super) unsafe fn send(dev: u64, data: *const u8, len: usize) -> bool {
    if data.is_null() || len == 0 {
        return false;
    }
    xhci::func_send(handle(dev), unsafe { core::slice::from_raw_parts(data, len) })
}

pub(super) unsafe fn recv(dev: u64, buf: *mut u8, cap: usize) -> isize {
    let b = if buf.is_null() || cap == 0 { &mut [][..] } else { unsafe { core::slice::from_raw_parts_mut(buf, cap) } };
    match xhci::func_recv(handle(dev), b) {
        Some(n) => n as isize,
        None => -1,
    }
}
