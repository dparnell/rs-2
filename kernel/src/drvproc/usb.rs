//! USB drivers in processes (`ddk/usb.rs`). The controller is the kernel's:
//! the driver has no registers and no DMA, only its devices' transfers.
//!
//! The xHCI driver cannot wait for a process while it holds its lock, so
//! whether the driver wants a device is asked on the "usb drivers" thread,
//! and what happens on one is queued here for a thread of the driver's
//! ([`wait`]), in order.

use super::*;

use rs2_ddk::process::UsbEvent;
use rs2_ddk::{UsbClaim, UsbDeviceInfo};

use crate::ddk::usb as ddk;
use crate::drivers::xhci;

/// For `attach`: some control transfers of a second each.
const ATTACH_MS: u64 = 30_000;

/// Interrupt transfers kept for a driver that does not fetch them.
const INTERRUPTS: usize = 64;

/// The longest transfer (`xhci::FUNC_RX_MAX_PAGES`).
const RX_MAX: usize = 4 * PAGE as usize;

struct Happened {
    dev: u64,
    kind: u32,
    data: Vec<u8>,
}

/// A USB driver of a process's: its object there, and what it is still to
/// be told.
pub struct Client {
    object: u64,
    queue: SpinLock<VecDeque<Happened>>,
    open: AtomicBool,
    wait: WaitQueue,
}

impl Client {
    /// Something happened on `dev`. The controller's lock is held, perhaps
    /// in an interrupt.
    pub fn event(&self, dev: u64, kind: u32, data: &[u8]) {
        {
            let mut q = self.queue.lock();
            if matches!(kind, rs2_ddk::USB_EVENT_RECEIVED | rs2_ddk::USB_EVENT_STREAM) && q.iter().any(|h| h.dev == dev && h.kind == kind) {
                // It takes all there is, once.
                return;
            }
            // The last ones count.
            if kind == rs2_ddk::USB_EVENT_INTERRUPT
                && q.iter().filter(|h| h.kind == kind).count() >= INTERRUPTS
                && let Some(i) = q.iter().position(|h| h.kind == kind)
            {
                q.remove(i);
            }
            q.push_back(Happened { dev, kind, data: data.to_vec() });
        }
        self.wait.wake_all();
    }

    /// It is not registered any more.
    pub fn close(&self) {
        self.open.store(false, Ordering::SeqCst);
        self.wait.wake_all();
    }
}

impl Driver {
    /// Whether it wants the device, and which endpoints. None also when it
    /// has ended.
    pub fn usb_probe(&self, c: &Client, info: &UsbDeviceInfo, config: &[u8]) -> Option<UsbClaim> {
        let a = self.call(proto::OP_USB_PROBE, c.object, [0; 4], &device(info, config), size_of::<UsbClaim>(), Some(PROBE_MS))?;
        let mut claim = UsbClaim::default();
        if a.status == 0 || a.data.len() != size_of::<UsbClaim>() {
            return None;
        }
        bytes_of_mut(&mut claim).copy_from_slice(&a.data);
        Some(claim)
    }

    pub fn usb_attach(&self, c: &Client, dev: u64, info: &UsbDeviceInfo, config: &[u8]) -> bool {
        self.call(proto::OP_USB_ATTACH, c.object, [dev, 0, 0, 0], &device(info, config), 0, Some(ATTACH_MS)).is_some_and(|a| a.status != 0)
    }
}

fn device(info: &UsbDeviceInfo, config: &[u8]) -> Vec<u8> {
    let mut v = bytes_of(info).to_vec();
    v.extend_from_slice(config);
    v
}

pub(super) fn register(d: Arc<Driver>, object: u64) -> u32 {
    let c = Arc::new(Client { object, queue: SpinLock::new(VecDeque::new()), open: AtomicBool::new(true), wait: WaitQueue::new() });
    // (First: the devices are offered at once.)
    d.usb.lock().push(c.clone());
    if ddk::register_process(d, c) { 0 } else { err::ACCESS_DENIED }
}

pub(super) fn wait(c: &mut Ctx) -> u32 {
    let d = driver!(c);
    let (object, kick, out, buf, cap) = (c.arg64(0), c.arg(1), c.uptr(2), c.uptr(3), c.arg64(4));
    let Some(u) = d.usb.lock().iter().find(|u| u.object == object).cloned() else { return err::INVALID_PARAMETER };
    if kick != 0 && net::pass(&d) {
        return proto::IRQ_SEND;
    }
    let mut open = true;
    let mut next = None;
    u.wait.wait_until(None, || {
        open = u.open.load(Ordering::SeqCst);
        next = u.queue.lock().pop_front();
        !open || next.is_some()
    });
    match next {
        Some(h) => {
            let len = h.data.len().min(cap as usize);
            let e = UsbEvent { dev: h.dev, kind: h.kind, len: len as u32 };
            if c.uwrite(out, bytes_of(&e)) && (len == 0 || c.uwrite(buf, &h.data[..len])) { 0 } else { err::INVALID_ADDRESS }
        }
        None if !open => err::INVALID_PARAMETER,
        None => ERROR_INTERRUPT,
    }
}

/// The device in argument 0, if the calling driver has it.
macro_rules! its_device {
    ($c:expr) => {{
        let d = driver!($c);
        let dev = $c.arg64(0);
        if !ddk::owned(dev, d.gate.id) {
            return err::INVALID_HANDLE;
        }
        dev
    }};
}

/// Standard request SET_ADDRESS: the controller gives addresses.
const SET_ADDRESS: (u8, u8) = (0x00, 5);

pub(super) fn control(c: &mut Ctx) -> u32 {
    let dev = its_device!(c);
    let (setup, data, ms, out) = (c.uptr(1), c.uptr(2), c.arg64(3), c.uptr(4));
    let mut s = [0u8; 8];
    if !c.uread(setup, &mut s) {
        return err::INVALID_ADDRESS;
    }
    let len = u16::from_le_bytes([s[6], s[7]]) as u32;
    let r = if len as usize > rs2_ddk::USB_CONTROL_MAX || (s[0] & 0x7f, s[1]) == SET_ADDRESS {
        rs2_ddk::USB_FAILED
    } else {
        let mut buf = alloc::vec![0u8; len as usize];
        let input = s[0] & 0x80 != 0;
        if !input && len != 0 && !c.uread(data, &mut buf) {
            return err::INVALID_ADDRESS;
        }
        let r = ddk::transfer(dev, s, &mut buf, ms);
        if input && r > 0 && !c.uwrite(data, &buf[..(r as usize).min(buf.len())]) {
            return err::INVALID_ADDRESS;
        }
        r
    };
    if c.uwrite_u32(out, r as u32) { 0 } else { err::INVALID_ADDRESS }
}

pub(super) fn start(c: &mut Ctx) -> u32 {
    let dev = its_device!(c);
    if ddk::start_endpoints(dev, c.arg64(1).min(RX_MAX as u64) as usize) { 0 } else { ERROR_GEN_FAILURE }
}

pub(super) fn send(c: &mut Ctx) -> u32 {
    let dev = its_device!(c);
    let len = c.arg64(2);
    if len == 0 || len > PAGE {
        return err::INVALID_PARAMETER;
    }
    let Some(data) = c.uread_vec(c.uptr(1), len as u32) else { return err::INVALID_ADDRESS };
    if xhci::func_send(ddk::handle(dev), &data) { 0 } else { ERROR_GEN_FAILURE }
}

pub(super) fn recv(c: &mut Ctx) -> u32 {
    let dev = its_device!(c);
    let (at, cap, out) = (c.uptr(1), c.arg64(2).min(RX_MAX as u64) as usize, c.uptr(3));
    let Some(data) = xhci::func_recv_vec(ddk::handle(dev), cap) else { return ERROR_GEN_FAILURE };
    if (data.is_empty() || c.uwrite(at, &data)) && c.uwrite_u32(out, data.len() as u32) { 0 } else { err::INVALID_ADDRESS }
}

pub(super) fn stream(c: &mut Ctx) -> u32 {
    let dev = its_device!(c);
    let (at, out) = (c.uptr(1), c.uptr(2));
    let r = if c.arg64(1) == 0 {
        xhci::stream_stop(ddk::handle(dev));
        0
    } else {
        let mut s = rs2_ddk::UsbStream::default();
        if !c.uread(at, bytes_of_mut(&mut s)) {
            return err::INVALID_ADDRESS;
        }
        ddk::stream_start(dev, &s)
    };
    if c.uwrite_u32(out, r as u32) { 0 } else { err::INVALID_ADDRESS }
}

pub(super) fn stream_recv(c: &mut Ctx) -> u32 {
    /// What is copied at a time.
    const MOST: u64 = 256 * 1024;
    let dev = its_device!(c);
    let (at, cap, lens_at, max, out) = (c.uptr(1), c.arg64(2).min(MOST) as usize, c.uptr(3), c.arg64(4).min(256) as usize, c.uptr(5));
    let (mut buf, mut lens) = (alloc::vec![0u8; cap], alloc::vec![0u32; max]);
    let r = ddk::stream_receive(dev, &mut buf, &mut lens);
    if r > 0 {
        let lens = &lens[..r as usize];
        let n: usize = lens.iter().map(|l| (l & !rs2_ddk::USB_PACKET_ERROR) as usize).sum();
        let raw: Vec<u8> = lens.iter().flat_map(|l| l.to_le_bytes()).collect();
        if (n > 0 && !c.uwrite(at, &buf[..n])) || !c.uwrite(lens_at, &raw) {
            return err::INVALID_ADDRESS;
        }
    }
    if c.uwrite_u32(out, r as u32) { 0 } else { err::INVALID_ADDRESS }
}
