//! Windows Installer packages (docs/WIN32.md, "Windows Installer"): the
//! compound file, the database, its SQL, records, conditions, formatted
//! text and the install engine. No system calls: the engine's host (files,
//! the registry, processes, the UI) is a trait W32MSI implements.

#![cfg_attr(not(test), no_std)]

extern crate alloc;

pub mod actions;
pub mod cfb;
pub mod cond;
pub mod format;
pub mod host;
pub mod db;
pub mod record;
pub mod session;
pub mod sql;
pub mod summary;

pub use db::{Database, Table, Value};
pub use record::Record;
pub use session::{Session, Step};
pub use sql::View;

#[cfg(test)]
mod tests;
