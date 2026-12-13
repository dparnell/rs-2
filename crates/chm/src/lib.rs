//! Microsoft HTML Help files (`.CHM`) read and converted into OS/2 IPF
//! help libraries, so rs2's help manager (HELPMGR.DLL) can show them for
//! HtmlHelp, as `crates/winhlp` does WinHelp's `.HLP` files. No OS
//! dependencies; tested on the host against Office 2000's help files.

#![no_std]

extern crate alloc;
#[cfg(test)]
extern crate std;

pub mod convert;
pub mod html;
pub mod itss;
pub mod sitemap;

pub use convert::{norm, open, Lazy, Opened};
pub use itss::{is_chm, Chm, Entry};

#[cfg(test)]
mod tests;
