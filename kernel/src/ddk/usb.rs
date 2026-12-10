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
//! A module that registers late gets the devices that have no driver yet
//! (they are read again); when one is unloaded, the devices it drove have
//! their endpoints deconfigured and wait for another driver.

use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::ffi::c_void;

use rs2_ddk::{UsbClaim, UsbDeviceInfo, UsbDriverOps};

use crate::drivers::xhci::{self, Handle, XferError};
use crate::kmod::{gate_of, Gate};
use crate::sync::SpinLock;
use crate::task::kthread::Inbox;

/// A module's USB driver.
#[derive(Clone)]
pub struct Driver {
    ops: UsbDriverOps,
    ctx: usize,
    pub gate: Arc<Gate>,
    /// The module's file ("USBNET.KMD"), for messages.
    pub name: String,
}

impl Driver {
    fn probe(&self, info: &UsbDeviceInfo, config: &[u8]) -> Option<UsbClaim> {
        let _pass = self.gate.enter()?;
        let mut claim = UsbClaim::default();
        unsafe { (self.ops.probe)(self.ctx as *mut c_void, info, config.as_ptr(), config.len(), &mut claim) }.then_some(claim)
    }

    fn attach(&self, dev: u64, info: &UsbDeviceInfo, config: &[u8]) -> bool {
        let Some(_pass) = self.gate.enter() else { return false };
        unsafe { (self.ops.attach)(self.ctx as *mut c_void, dev, info, config.as_ptr(), config.len()) }
    }

    /// Tell the driver about device `dev` ([`rs2_ddk::USB_EVENT_RECEIVED`]
    /// ...). Called with the controller's lock held.
    pub fn event(&self, dev: u64, kind: u32, data: &[u8]) {
        let Some(_pass) = self.gate.enter() else { return };
        unsafe { (self.ops.event)(self.ctx as *mut c_void, dev, kind, data.as_ptr(), data.len()) }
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
    crate::println!("ddk: {name}: USB driver");
    DRIVERS.lock().push(Driver { ops, ctx: ctx as usize, gate, name });
    // Devices that have no driver yet are read again.
    xhci::reprobe();
    true
}

pub(super) fn detach_owner(id: u32) {
    let mut d = DRIVERS.lock();
    let before = d.len();
    d.retain(|x| x.gate.id != id);
    let gone = d.len() != before;
    drop(d);
    if gone {
        crate::println!("ddk: module USB driver removed");
        xhci::driver_gone(id);
    }
}

/// Offer a configuration to the module drivers (the controller's lock is
/// held): the driver that claims it and its claim.
pub fn probe(info: &UsbDeviceInfo, config: &[u8]) -> Option<(Driver, UsbClaim)> {
    let drivers: Vec<Driver> = DRIVERS.lock().clone();
    drivers.into_iter().find_map(|d| d.probe(info, config).map(|c| (d, c)))
}

/// Devices whose endpoints are configured, waiting for their driver's
/// `attach`.
pub static ATTACH: Inbox<Handle> = Inbox::new();

/// Start the thread that runs the drivers' `attach`.
pub fn start_thread() {
    crate::task::kthread::spawn("usb drivers", || loop {
        let h = ATTACH.take();
        let Some((drv, info, config)) = xhci::func_attach_info(h) else { continue };
        let ok = drv.attach(h.to_u64(), &info, &config);
        xhci::func_attached(h, ok, &drv);
    });
}

fn handle(dev: u64) -> Handle {
    Handle::from_u64(dev)
}

pub(super) unsafe fn control(dev: u64, setup: *const u8, data: *mut u8, timeout_ms: u64) -> i32 {
    if setup.is_null() {
        return rs2_ddk::USB_FAILED;
    }
    let mut s = [0u8; 8];
    unsafe { core::ptr::copy_nonoverlapping(setup, s.as_mut_ptr(), 8) };
    let len = u16::from_le_bytes([s[6], s[7]]) as usize;
    if len > 4096 || (len > 0 && data.is_null()) {
        return rs2_ddk::USB_FAILED;
    }
    let buf = if len == 0 { &mut [][..] } else { unsafe { core::slice::from_raw_parts_mut(data, len) } };
    match xhci::func_control(handle(dev), s, buf, timeout_ms.clamp(1, 60_000)) {
        Ok(n) => n as i32,
        Err(XferError::Stall) => rs2_ddk::USB_STALL,
        Err(XferError::Gone) => rs2_ddk::USB_GONE,
        Err(XferError::Timeout) => rs2_ddk::USB_TIMEOUT,
        Err(XferError::Failed(_)) => rs2_ddk::USB_FAILED,
    }
}

pub(super) fn start_endpoints(dev: u64, rx_size: usize) -> bool {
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
