//! A driver's character device that the agent keeps open. When the driver
//! is replaced or ends (one in a process of its own is started again,
//! docs/DRIVER-PROCESSES.md), the handle is of no use any more and the
//! device has to be opened again.
//!
//! The reader thread waits in the device and is the one that opens it
//! again ([`Port::reopen`]); the main thread uses it through
//! [`Port::locked`], so that the handle is not closed under it.

use core::cell::UnsafeCell;

/// ERROR_INVALID_HANDLE: the driver the device was opened with is gone.
pub const GONE: u32 = 6;

pub fn open(name: &'static [u8]) -> Option<u32> {
    let (mut h, mut action) = (0u32, 0u32);
    // OPEN_ACTION_OPEN_IF_EXISTS; read/write, deny none.
    let rc = unsafe { os2::DosOpen(name.as_ptr(), &mut h, &mut action, 0, 0, 0x01, 0x0042, core::ptr::null_mut()) };
    (rc == 0).then_some(h)
}

pub struct Port {
    /// With its NUL.
    name: &'static [u8],
    mtx: u32,
    h: UnsafeCell<u32>,
}

// The handle changes only with the semaphore held, and on the reader.
unsafe impl Sync for Port {}

impl Port {
    pub fn open(name: &'static [u8]) -> Option<Port> {
        let h = open(name)?;
        let mut mtx = 0;
        unsafe { os2::DosCreateMutexSem(core::ptr::null(), &mut mtx, 0, 0) };
        Some(Port { name, mtx, h: UnsafeCell::new(h) })
    }

    /// The handle, for the reader thread.
    pub fn reader(&self) -> u32 {
        unsafe { *self.h.get() }
    }

    /// Use the handle on any thread, for calls that do not wait long.
    pub fn locked<R>(&self, f: impl FnOnce(u32) -> R) -> R {
        unsafe { os2::DosRequestMutexSem(self.mtx, u32::MAX) };
        let r = f(unsafe { *self.h.get() });
        unsafe { os2::DosReleaseMutexSem(self.mtx) };
        r
    }

    /// The reader's: open the device again. False: it is not back yet.
    pub fn reopen(&self) -> bool {
        let Some(new) = open(self.name) else { return false };
        self.locked(|old| unsafe {
            *self.h.get() = new;
            os2::DosClose(old);
        });
        crate::note("the driver is back");
        true
    }
}
