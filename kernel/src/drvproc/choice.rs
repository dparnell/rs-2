//! Where each module is to run from the next start on: in the kernel or in a
//! process of its own (the Device Drivers window, `KMOD SET`; RS2API 804
//! and 805).
//!
//! The boot loader's modules load before C: is there, so the choice is a
//! word of the kernel's command line: `rs2drvproc=` in `\RS2\CMDLINE` on the
//! partition the computer started from. That file also says where the
//! system is (`root=`), so it is written over in place, never cut first.

use super::*;

const CMDLINE: &str = "\\RS2\\CMDLINE";

/// Whether a module can run in a process.
#[derive(Clone, Copy, PartialEq)]
enum Fit {
    Good,
    /// It works, at a price.
    Slower,
    Untested,
    /// It must stay in the kernel.
    Kernel,
}

impl Fit {
    fn word(self) -> &'static str {
        match self {
            Fit::Good => "good",
            Fit::Slower => "slower",
            Fit::Untested => "untested",
            Fit::Kernel => "kernel",
        }
    }
}

/// What is known of rs2's own modules (docs/DRIVER-PROCESSES.md, "What stays
/// in ring 0"), and of any other whether it can work at all.
fn fit(file: &str, kernel_only: bool) -> (Fit, &'static str) {
    match file.to_ascii_uppercase().as_str() {
        "IGFX.KMD" | "XEGFX.KMD" => (Fit::Kernel, "This driver has to stay in the kernel: it works with other programs' memory and shares the screen with the kernel."),
        "NVGPU.KMD" => (Fit::Kernel, "This driver has to stay in the kernel: it is for 3D graphics, which works with other programs' memory."),
        "E1000.KMD" | "VIONET.KMD" | "VMXNET3.KMD" | "PCNET.KMD" => (Fit::Slower, "This driver works in a process of its own, but the network is slower and takes more processor time."),
        "SVGA.KMD" | "VIOGPU.KMD" => (Fit::Slower, "This driver works in a process of its own, but without 3D acceleration."),
        "VIOCON.KMD" | "VMWARE.KMD" | "VIORNG.KMD" | "VIOINPUT.KMD" | "USBNET.KMD" | "USBCAM.KMD" | "PARPORT.KMD" | "BGA.KMD" | "HDA.KMD" | "AC97.KMD" | "ES137X.KMD" | "DDKTEST.KMD" => (Fit::Good, "This driver works in a process of its own."),
        "MWIFIEX.KMD" | "IWX.KMD" | "VBOX.KMD" => (Fit::Untested, "This driver should work in a process of its own, but nobody has tried it with the real device yet."),
        _ if kernel_only => (Fit::Kernel, "This driver has to stay in the kernel: it serves disks or 3D graphics."),
        _ => (Fit::Untested, "Nobody has tried this driver in a process yet."),
    }
}

/// `\RS2\CMDLINE` of the partition the computer started from.
fn read() -> Result<(Arc<dyn crate::fs::FileSystem>, String), &'static str> {
    let (_, fs) = crate::klog::boot_volume().ok_or("The computer was not started from a disk that can be written, so the choice cannot be saved.")?;
    const FAILED: &str = "\\RS2\\CMDLINE on the start-up partition cannot be read.";
    let size = match fs.stat(CMDLINE) {
        Ok(i) => i.size as usize,
        // An installation on FAT32 has none.
        Err(crate::api::err::FILE_NOT_FOUND) => return Ok((fs, String::new())),
        Err(_) => return Err(FAILED),
    };
    let f = fs.open(CMDLINE).map_err(|_| FAILED)?;
    if size > bootinfo::CMDLINE_MAX {
        return Err("\\RS2\\CMDLINE on the start-up partition is too long.");
    }
    let mut b = alloc::vec![0u8; size];
    let mut at = 0;
    while at < size {
        match f.read(at as u64, &mut b[at..]) {
            Ok(n) if n > 0 => at += n,
            _ => return Err(FAILED),
        }
    }
    String::from_utf8(b).map(|t| (fs, t)).map_err(|_| FAILED)
}

/// The modules: a first line `*` TAB why the choice cannot be saved (empty:
/// it can), then for each one FILE, NAME, where it runs, where it is to run
/// from the next start on (`kernel`, `process`), whether a process suits it
/// ([`Fit::word`]), the PCI functions it runs (blanks between; `-`: it is
/// not a driver of PCI devices), a note.
pub fn list() -> String {
    let saved = read();
    let booted = crate::boot_info().cmdline();
    let (line, why) = match &saved {
        Ok((_, t)) => (t.as_str(), ""),
        Err(e) => (booted, *e),
    };
    // (file, name, state, kernel only, drives PCI functions)
    let mut all: Vec<(String, String, String, bool, bool)> = Vec::new();
    for m in crate::kmod::LOADED.lock().iter() {
        all.push((m.file.to_ascii_uppercase(), m.name.clone(), if m.failed { "failed" } else { "kernel" }.into(), m.kernel_only, !m.pci_ids.is_empty()));
    }
    let drivers: Vec<Arc<Driver>> = DRIVERS.lock().clone();
    for d in drivers {
        let name = d.name.lock().clone();
        let pci = !d.ids.lock().is_empty();
        all.push((d.file.clone(), name, alloc::format!("process {}", d.pid.load(Ordering::Relaxed)), false, pci));
    }
    for b in BETWEEN.lock().iter() {
        all.push((b.spec.file.clone(), b.spec.file.clone(), if b.stopped { "stopped" } else { "restarting" }.into(), false, true));
    }
    // What the boot loader brought and is not loaded.
    for m in crate::boot_info().modules() {
        let file = m.name().to_ascii_uppercase();
        if file.ends_with(".KMD") && !all.iter().any(|a| a.0 == file) {
            all.push((file.clone(), file, "not loaded".into(), false, true));
        }
    }
    let claims = crate::drivers::registry::CLAIMS.lock().clone();
    let mut s = alloc::format!("*\t{why}\n");
    for (file, name, state, kernel_only, pci) in all {
        let (fit, note) = fit(&file, kernel_only);
        let next = if bootinfo::in_process(line, &file) { "process" } else { "kernel" };
        let at: Vec<String> = claims.iter().filter(|c| c.module && c.driver.eq_ignore_ascii_case(&file)).map(|c| alloc::format!("{:02x}:{:02x}.{}", c.bus, c.dev, c.func)).collect();
        s += &alloc::format!("{file}\t{name}\t{state}\t{next}\t{}\t{}\t{note}\n", fit.word(), if pci { at.join(" ") } else { "-".into() });
    }
    s
}

/// Have the module `file` run in a process from the next start on, or in
/// the kernel.
pub fn set(file: &str, process: bool) -> Result<(), String> {
    static WRITING: Mutex<()> = Mutex::new(());
    let _w = WRITING.lock();
    let file = file.to_ascii_uppercase();
    let bad = |c: char| !(c.is_ascii_graphic()) || matches!(c, ',' | '=' | '\\' | '/' | ':');
    if !file.ends_with(".KMD") || file.len() > 64 || file.contains(bad) {
        return Err(alloc::format!("{file} is not the name of a driver module"));
    }
    if process {
        let known = crate::kmod::LOADED.lock().iter().find(|m| m.file.eq_ignore_ascii_case(&file)).map(|m| m.kernel_only);
        let here = known.is_some() || super::known(&file) || crate::boot_info().modules().iter().any(|m| m.name().eq_ignore_ascii_case(&file));
        if !here {
            return Err(alloc::format!("{file} not found"));
        }
        let (fit, note) = fit(&file, known.unwrap_or(false));
        if fit == Fit::Kernel {
            return Err(note.into());
        }
    }
    let (fs, old) = read()?;
    if bootinfo::in_process(&old, &file) == process {
        return Ok(());
    }
    let mut b = [0u8; bootinfo::CMDLINE_MAX];
    // (The loader adds words of its own.)
    let n = bootinfo::set_in_process(&old, &file, process, &mut b, bootinfo::CMDLINE_MAX - 32).ok_or("There is no room for it in \\RS2\\CMDLINE.")?;
    let write = || -> Result<(), u32> {
        let f = match fs.open(CMDLINE) {
            Err(crate::api::err::FILE_NOT_FOUND) => fs.create(CMDLINE, 0)?,
            f => f?,
        };
        let mut at = 0;
        while at < n {
            match f.write(at as u64, &b[at..n])? {
                0 => return Err(29), // ERROR_WRITE_FAULT
                k => at += k,
            }
        }
        f.flush()
    };
    write().map_err(|e| alloc::format!("\\RS2\\CMDLINE on the start-up partition cannot be written (error {e})."))?;
    crate::println!("drvproc: {file} runs in {} from the next start on", if process { "a process" } else { "the kernel" });
    Ok(())
}
