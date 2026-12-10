//! The parallel ports' hardware, from a module (DDK 2.1): `PARPORT.KMD`
//! (`modules/parport`) finds the ports and drives them; the kernel's
//! `crate::parport` keeps LPT1-LPT3, their IOCtl settings, the spooler
//! and the hard-error pop-up, and calls these for the port itself.

use alloc::sync::Arc;
use alloc::vec::Vec;
use core::ffi::c_void;

use rs2_ddk::{ParportInfo, ParportOps, ParportWrite};

use crate::kmod::{gate_of, Gate};
use crate::sync::SpinLock;

#[derive(Clone)]
struct Driver {
    ops: ParportOps,
    ctx: usize,
    gate: Arc<Gate>,
}

static DRIVER: SpinLock<Option<Driver>> = SpinLock::new(None);

pub(super) unsafe fn register(ops: *const ParportOps, ctx: *mut c_void) -> bool {
    if ops.is_null() || unsafe { (*ops).size } < core::mem::size_of::<ParportOps>() {
        crate::println!("ddk: parport_register: operations table missing or too small");
        return false;
    }
    let ops = unsafe { core::ptr::read(ops) };
    let Some(gate) = gate_of(ops.write as usize) else {
        crate::println!("ddk: parport_register: the table is not a module's");
        return false;
    };
    let mut d = DRIVER.lock();
    if d.is_some() {
        crate::println!("ddk: parport_register: the parallel ports have a driver already");
        return false;
    }
    *d = Some(Driver { ops, ctx: ctx as usize, gate });
    crate::println!("ddk: module parallel port driver");
    true
}

pub(super) fn detach_owner(id: u32) {
    let mut d = DRIVER.lock();
    if d.as_ref().is_some_and(|x| x.gate.id == id) {
        *d = None;
        crate::println!("ddk: module parallel port driver removed");
    }
}

/// Call into the driver, if there is one and it is not being unloaded.
fn with<T>(f: impl FnOnce(&ParportOps, *mut c_void) -> T) -> Option<T> {
    let d = DRIVER.lock().clone()?;
    let _pass = d.gate.enter()?;
    Some(f(&d.ops, d.ctx as *mut c_void))
}

/// Whether a module drives the ports.
pub fn present() -> bool {
    DRIVER.lock().is_some()
}

pub fn info(n: usize) -> Option<ParportInfo> {
    let mut out = ParportInfo::default();
    with(|o, c| unsafe { (o.info)(c, n as u32, &mut out) }).filter(|&ok| ok).map(|_| out)
}

/// (error, bytes sent); None without a driver.
pub fn write(n: usize, data: &[u8], how: &ParportWrite) -> Option<(u32, usize)> {
    let mut done = 0usize;
    let e = with(|o, c| unsafe { (o.write)(c, n as u32, data.as_ptr(), data.len(), how, &mut done) })?;
    Some((e, done.min(data.len())))
}

pub fn init_printer(n: usize) {
    with(|o, c| unsafe { (o.init_printer)(c, n as u32) });
}

pub fn device_id(n: usize, cap: usize) -> Option<Result<Vec<u8>, u32>> {
    let mut buf = alloc::vec![0u8; cap.max(2)];
    let mut len = 0usize;
    let e = with(|o, c| unsafe { (o.device_id)(c, n as u32, buf.as_mut_ptr(), buf.len(), &mut len) })?;
    if e != 0 {
        return Some(Err(e));
    }
    buf.truncate(len.min(cap.max(2)));
    Some(Ok(buf))
}

pub fn status(n: usize) -> Option<u8> {
    with(|o, c| unsafe { (o.status)(c, n as u32) })
}

pub fn reset_modes(n: usize) {
    with(|o, c| unsafe { (o.reset_modes)(c, n as u32) });
}

pub fn counters(n: usize) -> (u64, u64) {
    let (mut s, mut a) = (0u64, 0u64);
    with(|o, c| unsafe { (o.counters)(c, n as u32, &mut s, &mut a) });
    (s, a)
}
