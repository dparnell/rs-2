//! Character devices modules serve (DDK 1.8): `\DEV\NAME` for DosOpen and
//! DosDevIOCtl (and since DDK 1.9 DosRead and DosWrite),
//! `crate::fs::CharDev::Module`. The first is VirtualBox's
//! `\DEV\VBOXGST$` (`VBOX.KMD`, `modules/vbox`).
//!
//! A name keeps its slot for good, so a handle names a slot and the
//! registration it was opened under (its generation): once the module is
//! unloaded, its handles answer ERROR_INVALID_HANDLE, also when the module
//! is loaded again.

use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::ffi::c_void;
use core::sync::atomic::{AtomicU32, Ordering};

use rs2_ddk::{CharOps, CHAR_BUFFER_MAX};

use crate::api::err;
use crate::fs::CharDev;
use crate::drvproc::Driver;
use crate::kmod::{gate_of, Gate};
use crate::sync::SpinLock;

/// Who serves a device: a module in the kernel, or one in a process
/// (object `u64` there).
#[derive(Clone)]
enum Server {
    Module(CharOps, usize),
    Process(Arc<Driver>, u64),
}

struct Live {
    server: Server,
    gate: Arc<Gate>,
}

struct Slot {
    name: String,
    epoch: u32,
    live: Option<Live>,
}

static SLOTS: SpinLock<Vec<Slot>> = SpinLock::new(Vec::new());
static GEN: AtomicU32 = AtomicU32::new(0);

fn valid(name: &str) -> bool {
    (1..=8).contains(&name.len()) && name.bytes().all(|b| b.is_ascii_alphanumeric() || b"$#@_-".contains(&b))
}

pub(super) unsafe fn register(name: &str, ops: *const CharOps, ctx: *mut c_void) -> bool {
    if ops.is_null() || unsafe { (*ops).size } < rs2_ddk::CHAR_OPS_SIZE_1_8 {
        crate::println!("ddk: chardev_register: operations table missing or too small");
        return false;
    }
    // A DDK 1.8 table ends before `read` and `write` (None).
    let ops = if unsafe { (*ops).size } >= core::mem::size_of::<CharOps>() {
        unsafe { core::ptr::read(ops) }
    } else {
        let mut o = core::mem::MaybeUninit::<CharOps>::zeroed();
        unsafe { core::ptr::copy_nonoverlapping(ops as *const u8, o.as_mut_ptr() as *mut u8, rs2_ddk::CHAR_OPS_SIZE_1_8) };
        unsafe { o.assume_init() }
    };
    let Some(gate) = gate_of(ops.ioctl as usize) else {
        crate::println!("ddk: chardev_register: the table is not a module's");
        return false;
    };
    add(name, Server::Module(ops, ctx as usize), gate)
}

/// A driver process serves `\DEV\name`.
pub fn register_process(name: &str, object: u64, d: Arc<Driver>) -> bool {
    let gate = d.gate.clone();
    add(name, Server::Process(d, object), gate)
}

fn add(name: &str, server: Server, gate: Arc<Gate>) -> bool {
    let name = name.to_ascii_uppercase();
    if !valid(&name) {
        crate::println!("ddk: chardev_register: \"{name}\" is not a device name");
        return false;
    }
    if matches!(crate::fs::device_name(&name), Some(d) if !matches!(d, crate::fs::Device::Char(CharDev::Module { .. }))) {
        crate::println!("ddk: chardev_register: \\DEV\\{name} is the kernel's");
        return false;
    }
    let mut s = SLOTS.lock();
    let at = s.iter().position(|d| d.name == name);
    if at.is_some_and(|i| s[i].live.is_some()) {
        crate::println!("ddk: chardev_register: \\DEV\\{name} is served already");
        return false;
    }
    if at.is_none() && s.len() > u8::MAX as usize {
        return false;
    }
    let epoch = GEN.fetch_add(1, Ordering::Relaxed) + 1;
    let live = Some(Live { server, gate });
    match at {
        Some(i) => {
            s[i].epoch = epoch;
            s[i].live = live;
        }
        None => s.push(Slot { name: name.clone(), epoch, live }),
    }
    crate::println!("ddk: module character device \\DEV\\{name}");
    true
}

/// The module is going: calls that wait end, and the names are free.
pub(super) fn detach_owner(id: u32) {
    let mine: Vec<(String, Live)> = {
        let mut s = SLOTS.lock();
        s.iter_mut()
            .filter(|d| d.live.as_ref().is_some_and(|l| l.gate.id == id))
            .map(|d| (d.name.clone(), d.live.take().unwrap()))
            .collect()
    };
    for (name, l) in mine {
        // Its gate is still open here: calls in flight run to the end.
        if let Some(_p) = l.gate.enter() {
            match &l.server {
                Server::Module(ops, ctx) => unsafe { (ops.cancel)(*ctx as *mut c_void) },
                Server::Process(d, object) => d.char_cancel(*object),
            }
        }
        crate::println!("ddk: module character device \\DEV\\{name} removed");
    }
}

/// The device a name means now (`crate::fs::device_name`).
pub fn lookup(name: &str) -> Option<CharDev> {
    let s = SLOTS.lock();
    let i = s.iter().position(|d| d.live.is_some() && d.name.eq_ignore_ascii_case(name))?;
    Some(CharDev::Module { slot: i as u8, epoch: s[i].epoch })
}

pub fn name(slot: u8) -> String {
    let s = SLOTS.lock();
    alloc::format!("\\DEV\\{}", s.get(slot as usize).map_or("?", |d| d.name.as_str()))
}

/// Call `f` inside the module's gate if registration `epoch` is current.
fn with<T>(slot: u8, epoch: u32, f: impl FnOnce(Server) -> T) -> Option<T> {
    let (server, gate) = {
        let s = SLOTS.lock();
        let d = s.get(slot as usize).filter(|d| d.epoch == epoch)?;
        let l = d.live.as_ref()?;
        (l.server.clone(), l.gate.clone())
    };
    let _p = gate.enter()?;
    Some(f(server))
}

/// DosOpen.
pub fn open(slot: u8, epoch: u32) -> Result<(), u32> {
    match with(slot, epoch, |s| match s {
        Server::Module(o, c) => unsafe { (o.open)(c as *mut c_void) },
        Server::Process(d, object) => d.char_open(object),
    }) {
        None => Err(err::FILE_NOT_FOUND),
        Some(0) => Ok(()),
        Some(e) => Err(e),
    }
}

/// DosDevIOCtl on kernel copies of the buffers: (status, parameter bytes
/// and data bytes to give back).
pub fn ioctl(slot: u8, epoch: u32, category: u32, function: u32, params: &mut [u8], data: &mut [u8]) -> (u32, usize, usize) {
    if params.len() > CHAR_BUFFER_MAX || data.len() > CHAR_BUFFER_MAX {
        return (err::INVALID_PARAMETER, 0, 0);
    }
    let (mut po, mut dout) = (0usize, 0usize);
    let rc = with(slot, epoch, |s| match s {
        Server::Module(o, c) => unsafe {
            (o.ioctl)(c as *mut c_void, category, function, params.as_mut_ptr(), params.len(), &mut po, data.as_mut_ptr(), data.len(), &mut dout)
        },
        Server::Process(d, object) => {
            let rc;
            (rc, po, dout) = d.char_ioctl(object, category, function, params, data);
            rc
        }
    });
    match rc {
        None => (err::INVALID_HANDLE, 0, 0),
        Some(rc) => (rc, po.min(params.len()), dout.min(data.len())),
    }
}

/// DosRead of up to `len` bytes (at most CHAR_BUFFER_MAX): status and
/// the bytes.
pub fn read(slot: u8, epoch: u32, len: usize) -> (u32, Vec<u8>) {
    let mut v = alloc::vec![0u8; len.min(CHAR_BUFFER_MAX)];
    let mut n = 0usize;
    let rc = with(slot, epoch, |s| match s {
        Server::Module(o, c) => match o.read {
            Some(f) => unsafe { f(c as *mut c_void, v.as_mut_ptr(), v.len(), &mut n) },
            None => 0,
        },
        Server::Process(d, object) => {
            let (rc, got) = d.char_read(object, v.len());
            n = got.len();
            v = got;
            rc
        }
    });
    match rc {
        None => (err::INVALID_HANDLE, Vec::new()),
        Some(rc) => {
            v.truncate(n.min(v.len()));
            (rc, v)
        }
    }
}

/// DosWrite (at most CHAR_BUFFER_MAX bytes of `data`): status and the
/// bytes taken.
pub fn write(slot: u8, epoch: u32, data: &[u8]) -> (u32, usize) {
    let data = &data[..data.len().min(CHAR_BUFFER_MAX)];
    let mut n = 0usize;
    let rc = with(slot, epoch, |s| match s {
        Server::Module(o, c) => match o.write {
            Some(f) => unsafe { f(c as *mut c_void, data.as_ptr(), data.len(), &mut n) },
            None => {
                n = data.len();
                0
            }
        },
        Server::Process(d, object) => {
            let rc;
            (rc, n) = d.char_write(object, data);
            rc
        }
    });
    match rc {
        None => (err::INVALID_HANDLE, 0),
        Some(rc) => (rc, n.min(data.len())),
    }
}
