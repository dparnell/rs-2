//! USB drivers of the module's. The kernel's controller driver enumerates
//! the devices and runs their transfers: what the module asks of it are
//! calls (`ddk.rs`), and what happens on its devices comes in order to one
//! thread per driver ([`events`]), as an interrupt comes to its own.

use alloc::boxed::Box;
use alloc::vec::Vec;
use core::ffi::c_void;

use rs2_ddk::process::{self as proto, Reply, Request, UsbEvent};
use rs2_ddk::{UsbClaim, UsbDeviceInfo, UsbDriverOps};

use crate::{rt, sys};

struct Object {
    ops: UsbDriverOps,
    ctx: usize,
}

/// Data of an interrupt transfer (the kernel's are of at most 64 bytes).
const DATA: usize = 1024;

unsafe extern "C" fn events(p: usize) {
    let o = unsafe { &*(p as *const Object) };
    let mut buf = [0u8; DATA];
    let mut e = UsbEvent::default();
    let mut kick = false;
    loop {
        match unsafe { sys::usb_wait(p as u64, kick as u32, &mut e, buf.as_mut_ptr(), DATA) } {
            0 => {}
            proto::IRQ_SEND => {
                kick = false;
                rt::guarded(crate::net::send_all);
                continue;
            }
            crate::ERROR_INTERRUPT => {
                kick = false;
                continue;
            }
            _ => return,
        }
        kick = rt::handler(|| unsafe { (o.ops.event)(o.ctx as *mut c_void, e.dev, e.kind, buf.as_ptr(), e.len as usize) });
    }
}

pub fn register(ops: &UsbDriverOps, ctx: *mut c_void) -> bool {
    // (It stays: the kernel may offer it a device at once.)
    let o = Box::into_raw(Box::new(Object { ops: *ops, ctx: ctx as usize }));
    unsafe { sys::register(proto::CLASS_USB, o as u64, core::ptr::null(), 0) == 0 && rt::start_thread(events, o as usize) }
}

/// `probe` and `attach`.
pub fn offered(req: &Request, input: &[u8], out: &mut Vec<u8>, r: &mut Reply) {
    let o = unsafe { &*(req.object as *const Object) };
    let ctx = o.ctx as *mut c_void;
    let mut info = UsbDeviceInfo::default();
    let Some((head, config)) = input.split_at_checked(size_of::<UsbDeviceInfo>()) else { return };
    proto::bytes_of_mut(&mut info).copy_from_slice(head);
    if req.op == proto::OP_USB_PROBE {
        let mut claim = UsbClaim::default();
        if unsafe { (o.ops.probe)(ctx, &info, config.as_ptr(), config.len(), &mut claim) } {
            r.status = 1;
            out.extend_from_slice(proto::bytes_of(&claim));
        }
    } else {
        r.status = unsafe { (o.ops.attach)(ctx, req.args[0], &info, config.as_ptr(), config.len()) } as u32;
    }
}
