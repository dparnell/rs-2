//! VMware's guest support as a loadable module, `VMWARE.KMD`
//! (docs/MODULES.md): the "backdoor", an I/O port (0x5658) through which a
//! guest talks to the VMware hypervisor (and to QEMU with `vmport=on`). An
//! `in eax, dx` with the magic number in EAX and a command in ECX traps to
//! the hypervisor, which answers in the general registers. The port is
//! only touched when CPUID says we run under a hypervisor; on real hardware
//! it could belong to some device, and the module then does nothing.
//!
//! Two users:
//!
//! - **The absolute pointer** ("vmmouse"): the pointer position comes from
//!   the host cursor, so it follows the host's mouse without capturing
//!   it. The PS/2 auxiliary device stays enabled: the hypervisor signals
//!   new data with (dummy) PS/2 packets on IRQ 12, and on every such
//!   interrupt the kernel's PS/2 mouse asks this module (the input class's
//!   PS/2 port hook, DDK 2.2) to drain the vmmouse queue; PS/2 packets
//!   that carry no vmmouse data are still taken as relative motion. Each
//!   vmmouse packet is four words: buttons and flags, x, y (0..=0xFFFF
//!   across the screen) and the wheel.
//! - **`\DEV\VMWARE$`** for the guest agent, VMAGENT, which does GuestRPC
//!   and the clipboard commands (docs/AGENT.md): IOCtl category 0x80,
//!   function 1, parameters EAX, EBX, ECX, EDX, ESI, EDI (six ULONGs) in
//!   and out, one backdoor call (EAX is the magic number and DX the port
//!   whatever the caller says; EDX's high half is GuestRPC's channel).

#![no_std]

use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU8, Ordering};

use rs2_ddk::chardev::{CharDevice, Ioctl};
use rs2_ddk::input::{self, AUX_TAKEN, INPUT_POINTER};
use rs2_ddk::log;

rs2_ddk::module! {
    name: "VMware backdoor",
    init: init,
    exit: exit,
}

const MAGIC: u32 = 0x564d_5868; // "VMXh"
const PORT: u16 = 0x5658;

// Commands (ECX).
const CMD_GETVERSION: u32 = 10;
const CMD_GETTIME: u32 = 23;
const CMD_ABSPOINTER_DATA: u32 = 39;
const CMD_ABSPOINTER_STATUS: u32 = 40;
const CMD_ABSPOINTER_COMMAND: u32 = 41;
const CMD_GETTIMEFULL: u32 = 46;

// OS/2 errors.
const ERROR_INVALID_FUNCTION: u32 = 1;
const ERROR_INVALID_PARAMETER: u32 = 87;

#[derive(Clone, Copy, Debug, Default)]
struct Regs {
    eax: u32,
    ebx: u32,
    ecx: u32,
    edx: u32,
    esi: u32,
    edi: u32,
}

/// One backdoor call with all registers given (EAX and DX are set here).
fn call_regs(r: Regs) -> Regs {
    let (eax, ebx, ecx, edx, esi, edi): (u32, u64, u32, u32, u32, u32);
    // RBX is reserved by the compiler: swap it through a scratch register.
    unsafe {
        core::arch::asm!(
            "xchg {b}, rbx",
            "in eax, dx",
            "xchg {b}, rbx",
            b = inout(reg) r.ebx as u64 => ebx,
            inout("eax") MAGIC => eax,
            inout("ecx") r.ecx => ecx,
            inout("edx") (r.edx & 0xffff_0000) | PORT as u32 => edx,
            inout("esi") r.esi => esi,
            inout("edi") r.edi => edi,
            options(nostack),
        );
    }
    Regs { eax, ebx: ebx as u32, ecx, edx, esi, edi }
}

/// Command `cmd` with argument `arg` (EBX).
fn call(cmd: u32, arg: u32) -> Regs {
    call_regs(Regs { ebx: arg, ecx: cmd, ..Regs::default() })
}

fn under_hypervisor() -> bool {
    core::arch::x86_64::__cpuid(1).ecx & (1 << 31) != 0
}

/// Whether the backdoor answers (VMware, or QEMU with vmport).
fn probe() -> bool {
    // GETVERSION echoes the magic number in EBX; anything else (all ones
    // from an unclaimed port) leaves our value there.
    under_hypervisor() && {
        let r = call(CMD_GETVERSION, !MAGIC);
        r.ebx == MAGIC && r.eax != 0xffff_ffff
    }
}

/// The host's clock: seconds since 1970 (UTC), if it tells.
fn host_time() -> Option<u64> {
    // GETTIMEFULL answers with the magic number in EAX and 64-bit
    // seconds in ESI:EDX; older hosts only know GETTIME (EAX = seconds,
    // all ones without a clock: QEMU's vmport).
    let r = call(CMD_GETTIMEFULL, 0);
    if r.eax == MAGIC {
        return Some((r.esi as u64) << 32 | r.edx as u64);
    }
    let r = call(CMD_GETTIME, 0);
    (r.eax != 0xffff_ffff).then_some(r.eax as u64)
}

/// Days since 1970-01-01 to (year, month, day).
fn civil(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (yoe + era * 400 + (m <= 2) as i64, m, d)
}

// ---------------------------------------------------------------------
// The absolute pointer.

// ABSPOINTER_COMMAND arguments.
const PTR_ENABLE: u32 = 0x4541_4552;
const PTR_DISABLE: u32 = 0x0000_00f5;
const PTR_REQUEST_ABSOLUTE: u32 = 0x5342_4152;
/// First word queued after PTR_ENABLE.
const VERSION_ID: u32 = 0x3442_554a;
/// ABSPOINTER_STATUS: error flag in the high word; the low word counts
/// queued words.
const STATUS_ERROR: u32 = 0xffff_0000;
// Packet flags (word 0).
const LEFT: u32 = 0x20;
const RIGHT: u32 = 0x10;
const MIDDLE: u32 = 0x08;
const RELATIVE_PACKET: u32 = 0x0001_0000;
/// Largest coordinate.
const MAX: u32 = 0xffff;

static ACTIVE: AtomicBool = AtomicBool::new(false);
static BUTTONS: AtomicU8 = AtomicU8::new(0);
/// The input handle (raw; 0 until registration returns, and the PS/2
/// port hook may run before: it then hands nothing over).
static POINTER: AtomicU32 = AtomicU32::new(0);

fn ptr_cmd(c: u32, arg: u32) -> u32 {
    call(c, arg).eax
}

/// Enable the device and switch it to absolute mode.
fn enable() -> bool {
    ptr_cmd(CMD_ABSPOINTER_COMMAND, PTR_ENABLE);
    let st = ptr_cmd(CMD_ABSPOINTER_STATUS, 0);
    if st & STATUS_ERROR == STATUS_ERROR || st & 0xffff == 0 {
        return false;
    }
    if ptr_cmd(CMD_ABSPOINTER_DATA, 1) != VERSION_ID {
        ptr_cmd(CMD_ABSPOINTER_COMMAND, PTR_DISABLE);
        return false;
    }
    ptr_cmd(CMD_ABSPOINTER_COMMAND, PTR_REQUEST_ABSOLUTE);
    true
}

/// Hand every queued packet to the kernel (from the PS/2 interrupt).
/// Returns whether there were any.
fn poll() -> bool {
    let Some(h) = input::Handle::from_raw(POINTER.load(Ordering::Acquire)) else { return false };
    let mut got = false;
    for _ in 0..64 {
        let st = ptr_cmd(CMD_ABSPOINTER_STATUS, 0);
        if st & STATUS_ERROR == STATUS_ERROR {
            // Queue overflow or a host-side reset: start over.
            ptr_cmd(CMD_ABSPOINTER_COMMAND, PTR_DISABLE);
            if !enable() {
                ACTIVE.store(false, Ordering::Relaxed);
                log!("vmware: absolute pointer lost, using PS/2");
            }
            return got;
        }
        if st & 0xffff < 4 {
            return got;
        }
        let r = call(CMD_ABSPOINTER_DATA, 4);
        got = true;
        let flags = r.eax;
        let mut buttons = 0u8;
        if flags & LEFT != 0 {
            buttons |= input::BUTTON_LEFT;
        }
        if flags & RIGHT != 0 {
            buttons |= input::BUTTON_RIGHT;
        }
        if flags & MIDDLE != 0 {
            buttons |= input::BUTTON_MIDDLE;
        }
        BUTTONS.store(buttons, Ordering::Relaxed);
        if flags & RELATIVE_PACKET != 0 {
            h.pointer(buttons, r.ebx as i32, r.ecx as i32);
        } else {
            h.pointer_abs(buttons, r.ebx.min(MAX), r.ecx.min(MAX), MAX, MAX);
        }
        // The wheel: notches towards the user in the low byte.
        h.wheel(-(r.edx as u8 as i8 as i32), 0);
    }
    got
}

struct Pointer;

impl input::Device for Pointer {
    const PS2_AUX: bool = true;

    fn aux_ready(&self) {
        if enable() {
            ACTIVE.store(true, Ordering::Relaxed);
            log!("vmware: absolute pointer");
        } else {
            log!("vmware: no absolute pointer (PS/2 only)");
        }
    }

    fn aux_interrupt(&self) -> u32 {
        if !ACTIVE.load(Ordering::Relaxed) {
            return 0;
        }
        let taken = if poll() { AUX_TAKEN } else { 0 };
        taken | BUTTONS.load(Ordering::Relaxed) as u32
    }
}

// ---------------------------------------------------------------------
// \DEV\VMWARE$.

struct Backdoor;

impl CharDevice for Backdoor {
    fn ioctl(&self, io: &mut Ioctl) -> Result<(), u32> {
        if io.category != 0x80 || io.function != 1 {
            return Err(ERROR_INVALID_FUNCTION);
        }
        if io.params.len() < 24 {
            return Err(ERROR_INVALID_PARAMETER);
        }
        let p = &mut io.params[..24];
        let w = |i: usize| u32::from_le_bytes([p[4 * i], p[4 * i + 1], p[4 * i + 2], p[4 * i + 3]]);
        let r = Regs { eax: w(0), ebx: w(1), ecx: w(2), edx: w(3), esi: w(4), edi: w(5) };
        let o = call_regs(r);
        for (i, v) in [o.eax, o.ebx, o.ecx, o.edx, o.esi, o.edi].iter().enumerate() {
            p[4 * i..4 * i + 4].copy_from_slice(&v.to_le_bytes());
        }
        io.params_out = 24;
        Ok(())
    }
}

static PRESENT: AtomicBool = AtomicBool::new(false);

fn init(_args: &str) -> bool {
    if !probe() {
        // Not VMware (or QEMU without vmport): nothing to do, and nothing
        // to say on every boot of a real machine.
        return true;
    }
    PRESENT.store(true, Ordering::Relaxed);
    let version = call(CMD_GETVERSION, 0).eax;
    match host_time() {
        Some(secs) => {
            let (y, m, d) = civil((secs / 86_400) as i64);
            let s = secs % 86_400;
            log!(
                "vmware: backdoor version {version}, host time {y}-{m:02}-{d:02} {:02}:{:02}:{:02} UTC",
                s / 3600,
                s / 60 % 60,
                s % 60
            );
        }
        None => log!("vmware: backdoor version {version}"),
    }
    if !rs2_ddk::chardev::register("VMWARE$", Backdoor) {
        log!("vmware: \\DEV\\VMWARE$ refused");
    }
    if let Some(h) = input::register(Pointer, INPUT_POINTER) {
        POINTER.store(h.raw(), Ordering::Release);
    }
    true
}

fn exit() {
    if PRESENT.load(Ordering::Relaxed) && ACTIVE.swap(false, Ordering::Relaxed) {
        // Back to PS/2 relative packets.
        ptr_cmd(CMD_ABSPOINTER_COMMAND, PTR_DISABLE);
    }
}
