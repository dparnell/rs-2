//! The render engine as the DDK's Intel 3D GPU: what the kernel's i915
//! interface (`api::gpu_i915`, for Mesa's iris and anv) asks of it.

use alloc::string::String;
use alloc::sync::Arc;
use core::sync::atomic::Ordering;

use rs2_ddk::GpuInfo;

use crate::regs::*;
use crate::{kms, mem, os, power, passed, process_csb, regs, reset, with, Error};
use crate::{FAILED, HANG_MS, KERNEL_CTX, LAST_SUBMITTED, RESETTING, SUBMITTED_AT};

pub struct Xe;

fn code(e: Error) -> i32 {
    match e {
        Error::NoGpu => rs2_ddk::GPU_E_NO_GPU,
        Error::Stuck => rs2_ddk::GPU_E_STUCK,
        Error::Hang | Error::BadCommand => rs2_ddk::GPU_E_HANG,
        Error::Banned => rs2_ddk::GPU_E_BANNED,
        Error::NoContext => rs2_ddk::GPU_E_NO_CONTEXT,
        Error::NoMemory => rs2_ddk::GPU_E_NO_MEMORY,
        Error::TooBig => rs2_ddk::GPU_E_TOO_BIG,
    }
}

/// An address space handle: an `Arc<mem::Vm>` the kernel holds.
fn vm_of(h: usize) -> Arc<mem::Vm> {
    let p = h as *const mem::Vm;
    unsafe {
        Arc::increment_strong_count(p);
        Arc::from_raw(p)
    }
}

/// Wait up to `ms` (u64::MAX: forever) for request `seqno`: Ok(true) when
/// done, Ok(false) when the time ran out. A request that runs longer than
/// HANG_MS meanwhile, or that the engine refused, ends in a reset, and
/// everything submitted counts as done.
fn wait_for(seqno: u32, ms: u64) -> Result<bool, Error> {
    regs().ok_or(Error::NoGpu)?;
    let start = os::uptime_ms();
    loop {
        let slice = ms.saturating_sub(os::uptime_ms().saturating_sub(start)).min(250);
        if crate::wait_engine(slice, || passed(seqno)) {
            return Ok(true);
        }
        let now = os::uptime_ms();
        let last = LAST_SUBMITTED.load(Ordering::Acquire);
        let hung = FAILED.load(Ordering::Acquire) || !passed(last) && now.saturating_sub(SUBMITTED_AT.load(Ordering::Relaxed)) > HANG_MS;
        if hung && !RESETTING.load(Ordering::Acquire) {
            crate::println!("xegfx: request {last} {}", if FAILED.load(Ordering::Acquire) { "has a bad command" } else { "still runs after two seconds" });
            reset(last)?;
            continue;
        }
        if now.saturating_sub(start) >= ms {
            return Ok(passed(seqno));
        }
    }
}

impl rs2_ddk::gpu::Gpu for Xe {
    fn info(&self) -> GpuInfo {
        with(|g| g.info).unwrap_or_default()
    }

    fn stats(&self) -> String {
        power::stats()
    }

    fn tick(&self) {
        power::tick();
    }

    fn rps_pin(&self, on: bool) {
        power::pin(on);
    }

    fn done(&self, seqno: u32) -> bool {
        process_csb(8);
        passed(seqno)
    }

    fn wait(&self, seqno: u32, ms: u64) -> Result<bool, i32> {
        wait_for(seqno, ms).map_err(code)
    }

    fn last_seqno(&self, submitted: bool) -> u32 {
        if submitted { LAST_SUBMITTED.load(Ordering::Acquire) } else { crate::last_done() }
    }

    fn resets(&self) -> u32 {
        with(|g| g.resets).unwrap_or(0)
    }

    fn timestamp(&self) -> Option<u64> {
        let m = regs()?;
        let _awake = power::Awake::new(&m);
        let r = RCS + RING_TIMESTAMP;
        loop {
            let hi = m.r(r + 4);
            let lo = m.r(r);
            if m.r(r + 4) == hi {
                return Some((hi as u64) << 32 | lo as u64);
            }
        }
    }

    fn vm_create(&self) -> Option<usize> {
        mem::Vm::new().map(|v| Arc::into_raw(v) as usize)
    }

    fn vm_destroy(&self, vm: usize) {
        drop(unsafe { Arc::from_raw(vm as *const mem::Vm) });
    }

    fn vm_bind(&self, vm: usize, va: u64, pages: &[u64], cache: u32) -> Result<(), i32> {
        // (Gen12's PAT has the same types at these indexes.)
        let cache = match cache {
            rs2_ddk::GPU_CACHE_UNCACHED => mem::Cache::Uncached,
            rs2_ddk::GPU_CACHE_DISPLAY => mem::Cache::Display,
            _ => mem::Cache::Cached,
        };
        vm_of(vm).bind(va, pages, cache).map_err(|e| match e {
            mem::VmError::BadAddress => rs2_ddk::GPU_E_BAD_ADDRESS,
            mem::VmError::Busy => rs2_ddk::GPU_E_BUSY,
            mem::VmError::NoMemory => rs2_ddk::GPU_E_NO_MEMORY,
        })
    }

    fn vm_unbind(&self, vm: usize, va: u64) {
        vm_of(vm).unbind(va);
    }

    fn context_create(&self, vm: usize) -> Result<u32, i32> {
        crate::context_create(vm_of(vm)).map_err(code)
    }

    fn context_destroy(&self, id: u32) -> Result<(), i32> {
        crate::context_destroy(id).map_err(code)
    }

    fn context_banned(&self, id: u32) -> Option<bool> {
        crate::context_banned(id)
    }

    fn submit(&self, id: u32, cmds: &[u32]) -> Result<u32, i32> {
        if id == KERNEL_CTX {
            return Err(rs2_ddk::GPU_E_NO_CONTEXT);
        }
        crate::submit(id, cmds).map_err(code)
    }

    fn scanout_map(&self, pages: &[u64]) -> Option<u32> {
        with(|g| g.map_scanout(pages)).flatten()
    }
    fn scanout_unmap(&self, gpu: u32, _n: usize) {
        with(|g| g.unmap_scanout(gpu));
    }
    fn flip(&self, gpu: u32, stride: u32, w: u32, h: u32) -> bool {
        kms::flip(gpu, stride, w, h)
    }
    fn end_flip(&self, from_tick: bool) -> bool {
        kms::end_flip(from_tick)
    }
    fn flip_release(&self, gpu: u32, bytes: u64) -> bool {
        kms::release(gpu, bytes)
    }
    fn flips(&self) -> u64 {
        kms::flips()
    }
}
