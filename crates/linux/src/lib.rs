//! The parts of rs2's Linux support (docs/LINUX.md) that need no kernel:
//! reading ELF headers ([`elf`]), unpacking an image's layers ([`tar`]) and
//! the file system containers live in ([`fs`]).

#![no_std]
extern crate alloc;

pub mod elf;
pub mod errno;
pub mod fs;
pub mod log;
pub mod tar;

#[cfg(test)]
mod tests;
