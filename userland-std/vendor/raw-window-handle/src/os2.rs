// rs2: OS/2 Presentation Manager handles (not in raw-window-handle 0.6.2;
// see userland-std/vendor/README.md).

use core::num::NonZeroU32;

use super::DisplayHandle;

/// Raw display handle for OS/2 Presentation Manager (rs2). It has no data:
/// there is one desktop.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Os2PmDisplayHandle {}

impl Os2PmDisplayHandle {
    /// Create a new display handle.
    pub fn new() -> Self {
        Self {}
    }
}

impl DisplayHandle<'static> {
    /// Create an OS/2 Presentation Manager display handle.
    pub fn os2_pm() -> Self {
        // SAFETY: No data is borrowed.
        unsafe { Self::borrow_raw(Os2PmDisplayHandle::new().into()) }
    }
}

/// Raw window handle for OS/2 Presentation Manager (rs2): the window's HWND,
/// usually a frame window's client.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Os2PmWindowHandle {
    /// The window handle (HWND).
    pub hwnd: NonZeroU32,
}

impl Os2PmWindowHandle {
    /// Create a new handle to a window.
    pub fn new(hwnd: NonZeroU32) -> Self {
        Self { hwnd }
    }
}
