//! Entropy sources modules offer (DDK 1.10): `crate::chardev::random_fill`
//! (`\DEV\RANDOM$`, the keychain, WPA, SMB) takes bytes from them first,
//! then from RDRAND. The first is virtio-rng (`VIORNG.KMD`,
//! `modules/viorng`).

use alloc::sync::Arc;
use alloc::vec::Vec;
use core::ffi::c_void;

use rs2_ddk::EntropyOps;

use crate::kmod::{gate_of, Gate};
use crate::sync::SpinLock;

#[derive(Clone)]
enum Server {
    Module(EntropyOps, usize),
    /// Object of a driver process.
    Process(Arc<crate::drvproc::Driver>, u64),
}

#[derive(Clone)]
struct Source {
    server: Server,
    gate: Arc<Gate>,
}

static SOURCES: SpinLock<Vec<Source>> = SpinLock::new(Vec::new());

pub(super) unsafe fn register(ops: *const EntropyOps, ctx: *mut c_void) -> bool {
    if ops.is_null() || unsafe { (*ops).size } < core::mem::size_of::<EntropyOps>() {
        crate::println!("ddk: entropy_register: operations table missing or too small");
        return false;
    }
    let ops = unsafe { core::ptr::read(ops) };
    let Some(gate) = gate_of(ops.fill as usize) else {
        crate::println!("ddk: entropy_register: the table is not a module's");
        return false;
    };
    SOURCES.lock().push(Source { server: Server::Module(ops, ctx as usize), gate });
    crate::println!("ddk: module entropy source");
    true
}

/// A driver process's source: `object` is its name for it.
pub fn register_process(object: u64, d: Arc<crate::drvproc::Driver>) -> bool {
    let gate = d.gate.clone();
    SOURCES.lock().push(Source { server: Server::Process(d, object), gate });
    crate::println!("ddk: module entropy source");
    true
}

pub(super) fn detach_owner(id: u32) {
    let mut s = SOURCES.lock();
    let before = s.len();
    s.retain(|x| x.gate.id != id);
    if s.len() != before {
        crate::println!("ddk: module entropy source removed");
    }
}

/// Whether a module offers entropy.
pub fn present() -> bool {
    !SOURCES.lock().is_empty()
}

/// Fill `buf` from the module sources; returns how many bytes they gave.
/// Thread context.
pub fn fill(buf: &mut [u8]) -> usize {
    let sources: Vec<Source> = SOURCES.lock().clone();
    let mut done = 0;
    for x in sources {
        let mut empty = 0;
        while done < buf.len() && empty < 4 {
            let Some(_p) = x.gate.enter() else { break };
            let rest = &mut buf[done..];
            let n = match &x.server {
                Server::Module(ops, ctx) => unsafe { (ops.fill)(*ctx as *mut c_void, rest.as_mut_ptr(), rest.len()) }.min(rest.len()),
                Server::Process(d, object) => d.entropy_fill(*object, rest),
            };
            if n == 0 {
                empty += 1;
            }
            done += n;
        }
        if done == buf.len() {
            break;
        }
    }
    done
}
