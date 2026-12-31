//! What NVGPU.KMD (docs/NVIDIA.md) knows about NVIDIA's GPUs and that
//! needs no hardware: which chip it is, the VBIOS's images and the FWSEC
//! microcode in it, where GSP-RM's boot puts things in video memory, the
//! firmware files, and the messages to the FSP and to GSP-RM, its
//! objects, page tables and the commands of a channel.
//! Registers are read through a closure, so all of it runs in tests on the
//! host.
//!
//! Register numbers and layouts are the published ones of NVIDIA's
//! open-gpu-kernel-modules (MIT), checked against nvdriver (MIT) and
//! nouveau (MIT). Everything read from a card or a file is bounds-checked:
//! bad data is an [`Error`], never a panic.

#![no_std]
#![forbid(unsafe_code)]

extern crate alloc;

pub mod ada;
pub mod boot;
pub mod chip;
pub mod disp;
pub mod evo;
pub mod falcon;
pub mod fsp;
pub mod fw;
pub mod layout;
pub mod mmu;
pub mod mode;
pub mod msgq;
pub mod push;
pub mod ranges;
pub mod rm;
pub mod spans;
#[cfg(any(test, feature = "testrom"))]
pub mod testrom;
pub mod vbios;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    /// A structure reaches past the end of its data.
    Truncated,
    /// A signature or magic number is not there.
    BadMagic,
    /// Values that contradict each other.
    BadLayout,
    /// The thing looked for is not in the data.
    NotFound,
    /// A version this code does not know.
    Unsupported,
}

pub type Result<T> = core::result::Result<T, Error>;

/// What a register read gives when the GPU's internal bus refused it
/// (0xbadxxxxx), or when nothing answered at all.
pub fn is_error(v: u32) -> bool {
    v >> 20 == 0xbad || v == u32::MAX
}

pub(crate) fn rd8(b: &[u8], at: usize) -> Result<u8> {
    b.get(at).copied().ok_or(Error::Truncated)
}

pub(crate) fn rd16(b: &[u8], at: usize) -> Result<u16> {
    let s = b.get(at..).and_then(|s| s.get(..2)).ok_or(Error::Truncated)?;
    Ok(u16::from_le_bytes([s[0], s[1]]))
}

pub(crate) fn rd32(b: &[u8], at: usize) -> Result<u32> {
    let s = b.get(at..).and_then(|s| s.get(..4)).ok_or(Error::Truncated)?;
    Ok(u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
}
