//! Window system core for rs2's Presentation Manager: the window tree,
//! z-order, positions, visible regions, update regions and hit testing.
//! Message queues, window procedures and drawing are the DLL's business;
//! this crate is plain data structures so it is unit-tested on the host.

#![no_std]

extern crate alloc;

pub mod container;
pub mod controls;
pub mod cursor;
pub mod drag;
pub mod mle;
pub mod notebook;
mod queue;
pub mod minimize;
pub mod track;
pub mod appicons;
pub mod hwicons;
pub mod mmicons;
pub mod neticons;
pub mod shellicons;
pub mod setupicons;
mod region;
pub mod sysptr;
pub mod winpos;
mod tree;

pub use gpi::{Point, Rect};
pub use queue::{MsgQueue, QMsg};
pub use region::Region;
pub use tree::{Desktop, Hwnd, Window, HWND_DESKTOP, HWND_OBJECT};

/// Window styles (WS_*).
pub mod ws {
    pub const VISIBLE: u32 = 0x8000_0000;
    pub const DISABLED: u32 = 0x4000_0000;
    pub const CLIPCHILDREN: u32 = 0x2000_0000;
    pub const CLIPSIBLINGS: u32 = 0x1000_0000;
    pub const PARENTCLIP: u32 = 0x0800_0000;
    pub const SAVEBITS: u32 = 0x0400_0000;
    pub const SYNCPAINT: u32 = 0x0200_0000;
    pub const MINIMIZED: u32 = 0x0100_0000;
    pub const MAXIMIZED: u32 = 0x0080_0000;
    /// rs2's own: a top-level window that a click does not activate
    /// (Windows' WS_CHILD windows of the desktop, drop-down lists).
    pub const NOACTIVATE: u32 = 0x0010_0000;
    /// rs2's own: a child that draws only its border or text (Windows'
    /// frame statics and group boxes, WS_EX_TRANSPARENT): it clips neither
    /// its parent nor the siblings below it, and repaints with its parent.
    pub const TRANSPARENT: u32 = 0x0020_0000;
}
