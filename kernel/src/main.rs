//! rs2 kernel.

#![no_std]
#![no_main]
// Much of the API surface is filled in incrementally.
#![allow(dead_code)]

extern crate alloc;

mod acpi;
mod acpipm;
mod aml;
mod api;
mod apic;
mod bootdiag;
mod arch;
mod audio;
mod bench;
mod chardev;
mod codepage;
mod config;
mod conkbd;
mod crash;
mod console;
mod cpupower;
mod ddk;
mod kmod;
mod debug;
mod display;
mod drivers;
mod drvproc;
mod ec;
mod fs;
mod infoseg;
mod iommu;
mod irq;
mod kbd;
mod keychain;
mod klog;
mod linux;
mod loader;
mod lockdep;
mod pipe;
mod power;
mod prof;
mod resmgr;
mod pty;
mod log;
mod mm;
mod monitor;
mod msi;
mod mouse;
mod net;
mod nls;
mod nls_data;
mod npipe;
mod parport;
mod rtc;
mod screen;
mod serial;
mod session;
mod smp;
mod swap;
mod sync;
mod task;
mod touch;
mod trap;
mod vdm;
mod vm;
mod vm64;
mod vmfile;
mod viowin;

use bootinfo::BootInfo;

core::arch::global_asm!(
    ".section .text.entry",
    ".global _start",
    "_start:",
    "    and rsp, -16",
    "    call {main}",
    "2:  cli",
    "    hlt",
    "    jmp 2b",
    main = sym kernel_main,
);

static mut BOOT_INFO: *const BootInfo = core::ptr::null();

pub fn boot_info() -> &'static BootInfo {
    unsafe { &*BOOT_INFO }
}

extern "C" fn kernel_main(info: &'static BootInfo) -> ! {
    // `bootdiag`: a square per stage on the framebuffer (bootdiag.rs).
    bootdiag::init(info);
    bootdiag::stage("kernel entered");
    serial::init();
    serial::write_str("rs2 kernel starting\n");
    bootdiag::stage("serial");
    assert_eq!(info.magic, bootinfo::MAGIC, "bad boot info");
    unsafe { BOOT_INFO = info };
    screen::init(info.framebuffer);
    println!("rs2 - OS/2 Warp compatible kernel, version {} ({})", env!("CARGO_PKG_VERSION"), env!("RS2_BUILD"));
    let fb = &info.framebuffer;
    println!("framebuffer {}x{} at {:#x}", fb.width, fb.height, fb.base);
    if !serial::present() {
        println!("serial: no UART at COM1; the log goes to the screen and the log ring only");
    }
    bootdiag::stage("screen");
    arch::gdt::init();
    bootdiag::stage("gdt");
    smp::init_bsp();
    bootdiag::stage("smp::init_bsp");
    arch::idt::init();
    arch::NO_AVX.store(info.cmdline().split_whitespace().any(|w| w == "noavx"), core::sync::atomic::Ordering::Relaxed);
    arch::init_fpu();
    bootdiag::stage("idt, fpu");
    mm::init(info);
    bootdiag::stage("mm");
    acpi::init(info.rsdp);
    bootdiag::stage("acpi");
    rtc::start();
    bootdiag::stage("rtc");
    irq::init();
    bootdiag::stage("irq");
    task::sched::init();
    fs::init(info);
    bootdiag::stage("sched, fs");
    hypervisor_trace();
    if info.cmdline().split_whitespace().any(|w| w == "nocache") {
        fs::cache::DISABLED.store(true, core::sync::atomic::Ordering::Relaxed);
    }
    bootdiag::stage("hypervisor");
    ddk::init();
    kmod::load_boot_modules();
    drivers::init();
    bootdiag::stage("drivers");
    fs::cdaudio::simulate();
    loader::init();
    infoseg::init();
    api::perf::init();
    bootdiag::stage("loader, infoseg, perf");
    kbd::init();
    bootdiag::stage("kbd");
    mouse::init();
    bootdiag::stage("mouse");
    chardev::init();
    bootdiag::stage("chardev");
    arch::enable_interrupts();
    bootdiag::stage("interrupts on");
    if !apic::init() {
        println!("apic: not available, using the 8259 PICs");
    }
    bootdiag::stage("apic");

    let cmdline = info.cmdline();
    println!("command line: {cmdline}");
    cpupower::init(cmdline);
    prof::init();
    if cmdline.split_whitespace().any(|w| w == "apitrace") {
        api::TRACE.store(true, core::sync::atomic::Ordering::Relaxed);
    }
    // apitrace=NAME: only the programs whose name starts with NAME.
    if let Some(n) = cmdline.split_whitespace().find_map(|w| w.strip_prefix("apitrace=")) {
        api::TRACE_NAME.set(n.to_ascii_uppercase());
    }
    if cmdline.split_whitespace().any(|w| w == "swaptest") {
        swap::test();
    }
    if cmdline.split_whitespace().any(|w| w == "dbgtrace") {
        api::debug::TRACE.store(true, core::sync::atomic::Ordering::Relaxed);
    }
    smp::start_aps();
    bootdiag::stage("other CPUs");
    msi::start();
    // Threads loadable modules asked for during boot.
    ddk::start_threads();
    drivers::hotplug::start();
    ddk::usb::start_thread();
    session::start();
    acpipm::start(cmdline);
    fs::cache::start();
    bench::start(cmdline);
    klog::start_bootlog();
    klog::start_boot_watch();
    crash::start_test();
    bootdiag::stage("kernel threads");
    // CONFIG.SYS and the first programs on a kernel thread of their own:
    // they read files and take locks, and an idle thread must never wait
    // for anything (it would run only when its CPU has nothing else to
    // do; see sched::wake). Loading the init program needs a deep stack:
    // the kernel thread's 128 KB (KSTACK_SIZE) is what the shell restarts
    // and CALL= chains, started from Process::finish, always had.
    let cmdline: &'static str = cmdline;
    task::kthread::spawn("boot", move || boot::start(cmdline));
    // This boot context is now CPU 0's idle thread.
    task::sched::idle_loop();
}

/// Start-up sequence: CONFIG.SYS, CALL= programs, RUN= programs, then the
/// protected-mode shell (restarted if it exits).
pub mod boot {
    use alloc::collections::VecDeque;
    use alloc::string::{String, ToString};
    use alloc::vec::Vec;

    use crate::sync::SpinLock;

    struct Boot {
        env: Vec<String>,
        /// Programs still to run synchronously, then the shell.
        queue: VecDeque<(String, String)>,
        shell: (String, String),
        current: u32,
        /// Restart the shell when it exits (not for an init= override).
        restart: bool,
        /// CHKDSK runs at the head of the queue.
        checks: usize,
        /// They have ended.
        checked: bool,
        /// What starts in the background once they are done.
        background: Vec<(String, String)>,
        /// The swap file, then too.
        swap: Option<crate::swap::Path>,
    }

    static STATE: SpinLock<Option<Boot>> = SpinLock::new(None);
    /// Held from starting a boot program until it is recorded as the
    /// current one, and while an ended process is checked against it: one
    /// that ends at once on another CPU is still seen.
    static CHAIN: crate::sync::RecursiveLock = crate::sync::RecursiveLock::new();

    fn default_env() -> Vec<String> {
        [
            "PATH=C:\\OS2;C:\\OS2\\SYSTEM;C:\\RS2;C:\\",
            "DPATH=C:\\OS2;C:\\OS2\\SYSTEM;C:\\RS2;C:\\",
            "PROMPT=$i[$p]",
            "HELP=C:\\OS2\\HELP",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect()
    }

    fn find_program(p: &str) -> String {
        if p.contains(':') {
            return p.to_string();
        }
        if p.contains('\\') {
            return alloc::format!("C:\\{}", p.trim_start_matches('\\'));
        }
        for dir in ["C:\\", "C:\\OS2\\", "C:\\RS2\\"] {
            let full = alloc::format!("{dir}{p}");
            if crate::fs::exists(&full) {
                return full;
            }
        }
        alloc::format!("C:\\{p}")
    }

    pub fn start(cmdline: &str) {
        if let Some(n) = bootinfo::video_colors(cmdline) {
            crate::display::set_colors256(n == 256);
        }
        crate::bootdiag::stage("boot thread");
        let cfg = crate::config::load().unwrap_or_default();
        crate::bootdiag::stage("CONFIG.SYS read");
        crate::config::apply_memory(&cfg);
        crate::config::apply_nls(&cfg);
        crate::config::apply_time(&cfg);
        crate::config::apply_sched(&cfg);
        crate::config::apply_power(&cfg);
        crate::config::apply_cache(&cfg);
        // (A display driver among them takes VIDEO=, and PM its memory.)
        crate::drivers::registry::offer_later();
        crate::config::apply_video(&cfg);
        if let Some(lp) = &cfg.libpath {
            crate::fs::set_libpath(lp);
        }
        // BASEDEV=/DEVICE= modules, before the network starts: a NIC
        // module's adapter is there for it.
        crate::drvproc::start_held();
        crate::kmod::load_config_modules(&cfg.drivers);
        start_network(cmdline, cfg.network.as_deref());
        crate::net::wlan::start();
        crate::bootdiag::stage("network");
        let mut env = default_env();
        for e in &cfg.env {
            let key = e.split('=').next().unwrap_or("");
            env.retain(|x| !x.split('=').next().unwrap_or("").eq_ignore_ascii_case(key));
            env.push(e.clone());
        }
        crate::power::off_later(cmdline);
        let init = cmdline.split_whitespace().find_map(|w| w.strip_prefix("init="));
        let args = cmdline.split_once(" -- ").map_or("", |(_, a)| a);
        // "textmode" (the boot loader adds it when T is pressed) boots to
        // the command prompt (OS2_SHELL) instead of PROTSHELL's desktop.
        let textmode = cmdline.split_whitespace().any(|w| w.eq_ignore_ascii_case("textmode"));
        let os2_shell = env.iter().find_map(|e| e.strip_prefix("OS2_SHELL=")).map(|s| s.to_string());
        let shell = match (init, &cfg.protshell) {
            (Some(i), _) => (i.to_string(), args.to_string()),
            (None, Some(p)) if !textmode => p.clone(),
            (None, _) => (os2_shell.unwrap_or_else(|| "CMD.EXE".to_string()), String::new()),
        };
        if textmode {
            crate::println!("boot: text mode (textmode): shell {}", shell.0);
        }
        // "recovery" (the boot loader adds it when R is pressed): the
        // desktop's first PMSHELL offers the Recovery Choices.
        if cmdline.split_whitespace().any(|w| w.eq_ignore_ascii_case("recovery")) {
            env.push("RS2RECOVERY=YES".to_string());
        }
        let shell_path = find_program(&shell.0);
        // The drive with the loader and the kernel, for an update (APPLY.EXE).
        let boot_drive = crate::drivers::BOOT_DRIVE.load(core::sync::atomic::Ordering::Relaxed);
        if boot_drive != 0 {
            env.retain(|e| !e.starts_with("RS2BOOT="));
            env.push(alloc::format!("RS2BOOT={}:", (b'A' + boot_drive) as char));
        }
        if !env.iter().any(|e| e.starts_with("COMSPEC=")) {
            env.push(alloc::format!("COMSPEC={shell_path}"));
        }
        if !env.iter().any(|e| e.starts_with("OS2_SHELL=")) {
            env.push(alloc::format!("OS2_SHELL={shell_path}"));
        }
        let ibm = cfg.drivers.iter().filter(|l| !crate::kmod::is_module_line(l)).count();
        if ibm != 0 {
            crate::println!("config.sys: {ibm} driver statements handled by native drivers");
        }
        let mut background: Vec<(String, String)> = cfg.run.iter().map(|(p, a)| (find_program(p), a.clone())).collect();
        // The PM shell's SYS_DLLS LoadOneTime list: REXXINIT starts the
        // REXX API server thread. SYSDLLS keeps such modules resident.
        let sys_dlls: Vec<&str> = ["REXXINIT"].into_iter().filter(|m| crate::fs::find_module(m).is_ok()).collect();
        let loader = find_program("SYSDLLS.EXE");
        if !sys_dlls.is_empty() && crate::fs::read_file(&loader).is_some() {
            background.push((loader, sys_dlls.join(" ")));
        }
        // Before anything else writes to them: what is on them may be half
        // done. The drives the IFS lines do not list only get a warning.
        crate::bootdiag::stage("SYSDLLS, RUN=");
        let listed = crate::config::autocheck(&cfg);
        // An update RS2UPD has prepared (docs/UPDATE.md): applied before
        // anything else runs, by the new version's own program. It may have
        // been cut short while it replaced CHKDSK, which has a copy there.
        // "recovery" starts without it.
        const UPDATE: &str = "C:\\RS2\\UPDATE";
        let update = crate::fs::exists(&alloc::format!("{UPDATE}\\READY")) && !cmdline.split_whitespace().any(|w| w.eq_ignore_ascii_case("recovery"));
        let spare = alloc::format!("{UPDATE}\\CHKDSK.EXE");
        let chkdsk = if update && crate::fs::exists(&spare) { spare } else { find_program("CHKDSK.EXE") };
        let mut checks = Vec::new();
        // As found when mounted: the flag on the disk is up by now if
        // something (bootlog) has written to a clean volume.
        for d in (0..26).filter(|&d| crate::fs::unchecked(d) && crate::fs::drive(d).is_some()) {
            let letter = (b'A' + d) as char;
            if listed.contains(&d) {
                checks.push((chkdsk.clone(), alloc::format!("{letter}: /F /AUTOCHECK")));
            } else {
                crate::println!("boot: drive {letter}: was not shut down cleanly; run CHKDSK {letter}: /F");
            }
        }
        if update {
            crate::println!("boot: applying the update in {UPDATE}");
            checks.push((alloc::format!("{UPDATE}\\APPLY.EXE"), "/BOOT".to_string()));
        }
        let mut queue: VecDeque<(String, String)> = checks.iter().cloned().collect();
        queue.extend(cfg.call.iter().map(|(p, a)| (find_program(p), a.clone())));
        queue.push_back((shell_path.clone(), shell.1.clone()));
        let restart = init.is_none();
        // "swappath=D:\,minfree,initial" (KB) on the command line wins.
        let swap = match cmdline.split_whitespace().find_map(|w| w.strip_prefix("swappath=")) {
            Some(s) => crate::swap::Path::parse(&s.replace(',', " ")),
            None => cfg.swappath.as_deref().filter(|_| !cfg.noswap).and_then(crate::swap::Path::parse),
        };
        *STATE.lock() = Some(Boot { env, queue, shell: (shell_path, shell.1), current: 0, restart, checks: checks.len(), checked: false, background, swap });
        crate::bootdiag::stage("starting programs");
        next();
        crate::bootdiag::stage("first program started");
    }

    /// Networking as `net=` on the command line, else NETWORK= in
    /// CONFIG.SYS, else DHCP says.
    fn start_network(cmdline: &str, config_sys: Option<&str>) {
        let spec = cmdline.split_whitespace().find_map(|w| w.strip_prefix("net=")).or(config_sys).unwrap_or("dhcp");
        let cfg = crate::net::Config::parse(spec).unwrap_or_else(|| {
            crate::println!("net: cannot parse network configuration {spec:?}; using DHCP");
            crate::net::Config::Dhcp
        });
        crate::net::start(cfg);
    }

    fn spawn(path: &str, args: &str, env: &[String], detached: bool) -> Option<u32> {
        let r = crate::task::process::exec(crate::task::process::ExecParams {
            path,
            program: path,
            args,
            env: env.to_vec(),
            parent: None,
            handles: Vec::new(),
            detached,
            session: 1,
            traced: false,
        });
        match r {
            Ok(p) => Some(p.pid),
            Err(e) => {
                crate::println!("cannot start {path}: error {e}");
                None
            }
        }
    }

    /// Start the next boot program (or restart the shell).
    fn next() {
        let _chain = CHAIN.lock();
        loop {
            let (item, env, last, background, swap, checked) = {
                let mut g = STATE.lock();
                let Some(b) = g.as_mut() else { return };
                let last = b.queue.len() <= 1;
                let background = if b.checks == 0 { core::mem::take(&mut b.background) } else { Vec::new() };
                let swap = if b.checks == 0 { b.swap.take() } else { None };
                let checked = b.checks == 0 && !core::mem::replace(&mut b.checked, b.checks == 0);
                b.checks = b.checks.saturating_sub(1);
                if b.queue.is_empty() && !b.restart {
                    (None, b.env.clone(), last, background, swap, checked)
                } else {
                    let item = b.queue.pop_front().unwrap_or_else(|| b.shell.clone());
                    (Some(item), b.env.clone(), last, background, swap, checked)
                }
            };
            crate::swap::start(swap);
            if checked {
                crate::linux::restart::boot(&env);
            }
            for (p, a) in &background {
                spawn(p, a, &env, true);
            }
            let Some(item) = item else { return };
            match spawn(&item.0, &item.1, &env, false) {
                Some(pid) => {
                    if let Some(b) = STATE.lock().as_mut() {
                        b.current = pid;
                    }
                    return;
                }
                // A shell that cannot start is not retried forever.
                None if last => return,
                None => {}
            }
        }
    }

    /// The boot environment (CONFIG.SYS SET statements).
    pub fn env() -> Vec<String> {
        STATE.lock().as_ref().map(|b| b.env.clone()).unwrap_or_default()
    }

    /// A top-level process ended.
    pub fn process_ended(pid: u32) {
        let _chain = CHAIN.lock();
        let ours = STATE.lock().as_ref().is_some_and(|b| b.current == pid);
        if ours {
            // The machine may be switched off now (test runs are).
            crate::fs::cache::sync_all();
            next();
        }
    }
}

/// Print a frame-pointer backtrace.
pub fn backtrace(mut rbp: u64) {
    log::print_unlocked(format_args!("backtrace:"));
    for _ in 0..16 {
        if rbp < 0xffff_8000_0000_0000 || rbp & 7 != 0 {
            break;
        }
        let ret = unsafe { *((rbp + 8) as *const u64) };
        // A frame in a loadable module: "PCNET.KMD+0x1a2c".
        if !kmod::locate(ret, |file, off| log::print_unlocked(format_args!(" {file}+{off:#x}"))) {
            log::print_unlocked(format_args!(" {ret:#x}"));
        }
        rbp = unsafe { *(rbp as *const u64) };
    }
    log::print_unlocked(format_args!("\n"));
}

#[panic_handler]
fn panic(info: &core::panic::PanicInfo) -> ! {
    arch::disable_interrupts();
    smp::halt_others();
    let Some(mark) = crash::begin() else { arch::halt_forever() };
    log::print_unlocked(format_args!("\nKERNEL PANIC: {info}\n"));
    let rbp: u64;
    unsafe { core::arch::asm!("mov {}, rbp", out(reg) rbp) };
    backtrace(rbp);
    crash::show(mark, "kernel panic");
    arch::halt_forever();
}

/// Name the hypervisor in the trace (CPUID's vendor string:
/// "VMwareVMware", "TCGTCGTCGTCG", "KVMKVMKVM", ...). VMware's own
/// support, the backdoor, is VMWARE.KMD (modules/vmware).
fn hypervisor_trace() {
    if core::arch::x86_64::__cpuid(1).ecx & (1 << 31) == 0 {
        return;
    }
    let r = core::arch::x86_64::__cpuid(0x4000_0000);
    let mut v = [0u8; 12];
    v[0..4].copy_from_slice(&r.ebx.to_le_bytes());
    v[4..8].copy_from_slice(&r.ecx.to_le_bytes());
    v[8..12].copy_from_slice(&r.edx.to_le_bytes());
    let name: alloc::string::String = v.iter().filter(|&&b| b != 0).map(|&b| b as char).collect();
    crate::trace!("hypervisor: {name}");
}
