//! The parallel ports' hardware, from a module (DDK 2.1): `PARPORT.KMD`
//! (`modules/parport`) finds the ports and drives them; the kernel's
//! `crate::parport` keeps LPT1-LPT3, their IOCtl settings, the spooler
//! and the hard-error pop-up, and calls these for the port itself.

use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::ffi::c_void;

use rs2_ddk::{ParportInfo, ParportOps, ParportWrite};

use crate::drvproc::Driver as Process;
use crate::kmod::{gate_of, Gate};
use crate::parport::NPORTS;
use crate::sync::SpinLock;

/// Who drives the ports: a module in the kernel, or one in a process
/// (`drvproc/parport.rs`; its object there, and the ports it told of).
#[derive(Clone)]
enum Server {
    Module(ParportOps, usize),
    Process(Arc<Process>, u64, Arc<SpinLock<Option<[Option<ParportInfo>; NPORTS]>>>),
}

#[derive(Clone)]
struct Driver {
    server: Server,
    gate: Arc<Gate>,
}

static DRIVER: SpinLock<Option<Driver>> = SpinLock::new(None);
/// The file of the driver process that drives or drove them.
static LAST: SpinLock<Option<String>> = SpinLock::new(None);

/// How long a write waits for a driver that is being started again.
const RETURN_MS: u64 = 10_000;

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
    let ok = add(Driver { server: Server::Module(ops, ctx as usize), gate });
    if ok {
        *LAST.lock() = None;
    }
    ok
}

/// A driver process drives the ports.
pub fn register_process(object: u64, p: Arc<Process>) -> bool {
    let (file, gate) = (p.file.clone(), p.gate.clone());
    let ok = add(Driver { server: Server::Process(p, object, Arc::new(SpinLock::new(None))), gate });
    if ok {
        *LAST.lock() = Some(file);
    }
    ok
}

fn add(new: Driver) -> bool {
    let mut d = DRIVER.lock();
    if d.is_some() {
        crate::println!("ddk: parport_register: the parallel ports have a driver already");
        return false;
    }
    // (A process that ended meanwhile: `detach_owner` has been here.)
    if !new.gate.is_open() {
        return false;
    }
    *d = Some(new);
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
fn with<T>(f: impl FnOnce(&ParportOps, *mut c_void) -> T, p: impl FnOnce(&Process, u64) -> Option<T>) -> Option<T> {
    let d = DRIVER.lock().clone()?;
    let _pass = d.gate.enter()?;
    match &d.server {
        Server::Module(ops, ctx) => Some(f(ops, *ctx as *mut c_void)),
        Server::Process(d, object, _) if crate::parport::may_sleep() => p(d, *object),
        Server::Process(..) => None,
    }
}

/// The driver's process ended, and it was not unloaded. Wait for it to be
/// back; false: it is not.
pub fn await_driver() -> bool {
    let end = crate::irq::uptime_ms() + RETURN_MS;
    loop {
        if present() {
            return true;
        }
        if !lost() || !crate::parport::may_sleep() || crate::irq::uptime_ms() > end || crate::task::sched::current_opt().is_some_and(|t| t.exit_requested()) {
            return false;
        }
        crate::task::sched::sleep_ms(20);
    }
}

/// There is no driver, but there was one that nobody unloaded.
pub fn lost() -> bool {
    let last = LAST.lock().clone();
    !present() && last.is_some_and(|f| crate::drvproc::known(&f))
}

/// Whether a module drives the ports.
pub fn present() -> bool {
    DRIVER.lock().is_some()
}

pub fn info(n: usize) -> Option<ParportInfo> {
    // A process is asked once: it looks for the ports once, too.
    let known = DRIVER.lock().as_ref().and_then(|d| match &d.server {
        Server::Process(_, _, known) => Some(known.clone()),
        _ => None,
    });
    if let Some(known) = known {
        if let Some(all) = *known.lock() {
            return all.get(n).copied().flatten();
        }
        let mut all = [None; NPORTS];
        for (i, p) in all.iter_mut().enumerate() {
            *p = with(|_, _| None, |d, o| d.parport_info(o, i))?;
        }
        *known.lock() = Some(all);
        return all.get(n).copied().flatten();
    }
    let mut out = ParportInfo::default();
    with(|o, c| unsafe { (o.info)(c, n as u32, &mut out) }, |_, _| None).filter(|&ok| ok).map(|_| out)
}

/// (error, bytes sent); None without a driver.
pub fn write(n: usize, data: &[u8], how: &ParportWrite) -> Option<(u32, usize)> {
    let mut done = 0usize;
    let mut sent = None;
    let e = with(
        |o, c| unsafe { (o.write)(c, n as u32, data.as_ptr(), data.len(), how, &mut done) },
        |d, o| {
            let (e, k) = d.parport_write(o, n, data, how);
            sent = Some(k);
            Some(e)
        },
    )?;
    Some((e, sent.unwrap_or(done).min(data.len())))
}

pub fn init_printer(n: usize) {
    with(|o, c| unsafe { (o.init_printer)(c, n as u32) }, |d, o| d.parport_init(o, n));
}

pub fn device_id(n: usize, cap: usize) -> Option<Result<Vec<u8>, u32>> {
    let mut buf = alloc::vec![0u8; cap.max(2)];
    let mut len = 0usize;
    let room = buf.len();
    let mut got = None;
    let e = with(
        |o, c| unsafe { (o.device_id)(c, n as u32, buf.as_mut_ptr(), room, &mut len) },
        |d, o| {
            let (e, id) = d.parport_id(o, n, room)?;
            got = Some(id);
            Some(e)
        },
    )?;
    if let Some(id) = got {
        len = id.len();
        buf = id;
    }
    if e != 0 {
        return Some(Err(e));
    }
    buf.truncate(len.min(cap.max(2)));
    Some(Ok(buf))
}

pub fn status(n: usize) -> Option<u8> {
    with(|o, c| unsafe { (o.status)(c, n as u32) }, |d, o| d.parport_status(o, n))
}

pub fn reset_modes(n: usize) {
    with(|o, c| unsafe { (o.reset_modes)(c, n as u32) }, |d, o| d.parport_reset(o, n));
}

pub fn counters(n: usize) -> (u64, u64) {
    let (mut s, mut a) = (0u64, 0u64);
    let own = with(
        |o, c| {
            unsafe { (o.counters)(c, n as u32, &mut s, &mut a) };
            None
        },
        |d, o| Some(d.parport_counters(o, n)),
    );
    own.flatten().unwrap_or((s, a))
}
