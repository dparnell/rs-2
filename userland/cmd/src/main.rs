//! rs2 command interpreter (CMD.EXE).

#![no_std]
#![no_main]

extern crate alloc;

mod batch;
mod brk;
mod builtin;
mod dir;
mod exec;
mod files;
mod lang;
mod parse;
mod rexx;
mod shell;
mod util;
mod wincmd;

os2::entry!(main);

fn main(s: &os2::Startup) -> u32 {
    brk::guarded(|| shell::run(s))
}
