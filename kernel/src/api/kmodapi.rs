//! RS2API loadable kernel module entries (ordinals 800-805), for KMOD.EXE
//! and the Device Drivers window
//! (docs/MODULES.md, "Unloading"). 32-bit `_System` calls returning OS/2
//! error codes.
//!
//! | Ord | Entry |
//! |-----|-------|
//! | 800 | Rs2ModList(PCHAR pBuf, ULONG cb, PULONG pcbNeeded) |
//! | 801 | Rs2ModLoad(PSZ pszPath, PSZ pszArgs, PCHAR pMsg, ULONG cbMsg) |
//! | 802 | Rs2ModUnload(PSZ pszFile, PCHAR pMsg, ULONG cbMsg) |
//! | 803 | Rs2ModLoadProcess(PSZ pszPath, PSZ pszArgs, PCHAR pMsg, ULONG cbMsg) |
//! | 804 | Rs2ModQueryChoices(PCHAR pBuf, ULONG cb, PULONG pcbNeeded) |
//! | 805 | Rs2ModSetChoice(PSZ pszFile, ULONG fProcess, PCHAR pMsg, ULONG cbMsg) |
//!
//! Rs2ModQueryChoices says of each module where it runs, where it is to run
//! from the next start on and whether a process suits it; Rs2ModSetChoice
//! saves that choice (the lines: `drvproc::choice::list`).
//!
//! Rs2ModList writes one line per loaded module, `FILE\tNAME\tBASE\tKB\t
//! FLAGS\n` (flags `unloadable`, `failed`), NUL-terminated;
//! ERROR_BUFFER_OVERFLOW (111) with `*pcbNeeded` set when it does not fit.
//! Rs2ModLoad loads a `.KMD` file with the arguments its `init` gets,
//! offers it the PCI functions without a driver and mounts its disks; the
//! message is the module's name. Rs2ModUnload unloads a module by file
//! name ("PCNET.KMD"). Rs2ModLoadProcess is Rs2ModLoad for a module that is
//! to run in a process of its own (drvproc.rs); its flags in the list have
//! `process N`. All fail with ERROR_MOD_NOT_FOUND (126) for a
//! file or module that is not there and ERROR_GEN_FAILURE (31) otherwise;
//! the message says why.

use alloc::string::String;

use super::{err, Ctx};

const GEN_FAILURE: u32 = 31;

/// Write `msg` (cut to fit) as a NUL-terminated string at `addr`.
fn message(c: &Ctx, addr: u32, cb: u32, msg: &str) {
    if addr == 0 || cb == 0 {
        return;
    }
    let mut b = super::os2_bytes(msg);
    b.truncate(cb as usize - 1);
    b.push(0);
    c.write(addr, &b);
}

fn code(e: &str) -> u32 {
    if e.ends_with("not found") || e.ends_with("not loaded") { err::MOD_NOT_FOUND } else { GEN_FAILURE }
}

/// Rs2ModList.
pub fn list(c: &mut Ctx) -> u32 {
    give(c, &crate::kmod::list())
}

/// Rs2ModQueryChoices.
pub fn choices(c: &mut Ctx) -> u32 {
    give(c, &crate::drvproc::choice::list())
}

/// Rs2ModSetChoice.
pub fn choose(c: &mut Ctx) -> u32 {
    let Some(file) = c.read_str(c.arg(0), 260) else { return err::INVALID_PARAMETER };
    match crate::drvproc::choice::set(&file, c.arg(1) != 0) {
        Ok(()) => 0,
        Err(e) => {
            message(c, c.arg(2), c.arg(3), &e);
            code(&e)
        }
    }
}

fn give(c: &mut Ctx, text: &str) -> u32 {
    let (buf, cb, pcb) = (c.arg(0), c.arg(1), c.arg(2));
    let mut text = super::os2_bytes(text);
    text.push(0);
    if pcb != 0 && !c.write_u32(pcb, text.len() as u32) {
        return err::INVALID_PARAMETER;
    }
    if (cb as usize) < text.len() {
        return err::BUFFER_OVERFLOW;
    }
    if !c.write(buf, &text) {
        return err::INVALID_PARAMETER;
    }
    0
}

/// Rs2ModLoad.
pub fn load(c: &mut Ctx) -> u32 {
    load_with(c, crate::kmod::load_path)
}

/// Rs2ModLoadProcess.
pub fn load_process(c: &mut Ctx) -> u32 {
    load_with(c, crate::drvproc::load_path)
}

fn load_with(c: &mut Ctx, how: fn(&str, &str) -> Result<String, String>) -> u32 {
    let (Some(path), args) = (c.read_str(c.arg(0), 260), c.read_str(c.arg(1), 1024).unwrap_or_default()) else {
        return err::INVALID_PARAMETER;
    };
    let (msg, cb) = (c.arg(2), c.arg(3));
    match how(&path, &args) {
        Ok(name) => {
            message(c, msg, cb, &name);
            0
        }
        Err(e) => {
            crate::println!("kmod: {e}");
            message(c, msg, cb, &e);
            code(&e)
        }
    }
}

/// Rs2ModUnload.
pub fn unload(c: &mut Ctx) -> u32 {
    let Some(file) = c.read_str(c.arg(0), 260) else { return err::INVALID_PARAMETER };
    let (msg, cb) = (c.arg(1), c.arg(2));
    match crate::kmod::unload(&file) {
        Ok(()) => {
            message(c, msg, cb, "unloaded");
            0
        }
        Err(e) => {
            crate::println!("kmod: {e}");
            message(c, msg, cb, &e);
            code(&e)
        }
    }
}
