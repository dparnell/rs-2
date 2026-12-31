//! Starting GSP-RM without an FSP (Ampere, Ada) and taking it down again:
//! FWSEC sets up WPR2, the GSP waits as a RISC-V core, and the Booter on
//! SEC2 checks GSP-RM, puts it there and starts it. While GSP-RM starts it
//! asks the CPU to write some registers ([`sequence`]).
//!
//! The order is that of NVIDIA's open-gpu-kernel-modules
//! (`kgspBootstrap_TU102`, `kgspTeardown_TU102`).

use crate::falcon::{fault, mask, until, Image, Outcome, Regs, GSP, MAILBOX0, MAILBOX1, SEC2};
use crate::layout::{self, Places};
use crate::{is_error, rd32};

/// A program and where it is in system memory.
#[derive(Clone, Debug)]
pub struct Program {
    pub image: Image,
    pub at: u64,
}

/// What the start needs, all in system memory.
pub struct Start<'a> {
    pub frts: &'a Program,
    pub scrubber: &'a Program,
    pub load: &'a Program,
    /// The description for the Booter, and GSP-RM's memory areas.
    pub meta: u64,
    pub areas: u64,
    /// The boot loader's version, for GSP-RM to see.
    pub version: u32,
}

/// What the way back needs.
pub struct Stop<'a> {
    pub sb: &'a Program,
    pub unload: &'a Program,
}

/// FWSEC's results: errors of FRTS in the upper half of the first, of the
/// other order in the lower half of the second.
pub const FRTS_ERROR: u32 = 0x1438;
pub const SB_ERROR: u32 = 0x1454;
/// How far the memory is cleared: 3 in the top bits is all of it.
const SCRUBBED: u32 = 0x11_80fc;
/// Bit 26: the Booter has handed the GSP over.
const HANDOVER: u32 = 0x11_80f8;

fn both(v: u64) -> (u32, Option<u32>) {
    (v as u32, Some((v >> 32) as u32))
}

fn scrubbed(io: &impl Regs) -> bool {
    let v = io.r(SCRUBBED);
    !is_error(v) && v >> 29 >= 3
}

/// The GSP as a RISC-V core that will find GSP-RM's memory areas.
fn wait_as_riscv(io: &impl Regs, areas: u64) -> Outcome<()> {
    GSP.reset_riscv(io)?;
    GSP.w(io, MAILBOX0, areas as u32);
    GSP.w(io, MAILBOX1, (areas >> 32) as u32);
    Ok(())
}

/// Up to a running GSP; GSP-RM then says in the message rings when it is
/// ready. `step` hears what is done.
pub fn start(io: &impl Regs, s: &Start, p: &Places, mut step: impl FnMut(&str)) -> Outcome<()> {
    let wpr2 = || layout::wpr2(io.r(layout::WPR2_LO), io.r(layout::WPR2_HI));
    if wpr2().is_some() {
        return fault("WPR2 is set: GSP-RM was started before; the card needs a reset", io.r(layout::WPR2_HI));
    }
    // GFW, the card's own start-up, uses the GSP too.
    let up = until(io, 4000, || io.r(layout::GFW_BOOT_MASK) & 1 != 0 && io.r(layout::GFW_BOOT) & 0xff == 0xff);
    if !up || is_error(io.r(layout::GFW_BOOT)) {
        return fault("the card's own start-up has not finished", io.r(layout::GFW_BOOT));
    }
    GSP.run(io, &s.frts.image, s.frts.at, (0, None))?;
    let e = io.r(FRTS_ERROR);
    if e >> 16 != 0 {
        return fault("FWSEC did not set up FRTS", e);
    }
    match wpr2() {
        Some((a, _)) if a == p.frts => step("FWSEC has set up WPR2"),
        _ => return fault("WPR2 is not where FWSEC was told", io.r(layout::WPR2_LO)),
    }
    wait_as_riscv(io, s.areas)?;
    if !scrubbed(io) {
        SEC2.run(io, &s.scrubber.image, s.scrubber.at, (0, None))?;
        if !scrubbed(io) {
            return fault("the scrubber did not clear the memory", io.r(SCRUBBED));
        }
        step("the scrubber has cleared the memory");
    }
    SEC2.run(io, &s.load.image, s.load.at, both(s.meta))?;
    step("the Booter accepts GSP-RM");
    GSP.set_version(io, s.version);
    if !until(io, 100, || GSP.active(io)) {
        return fault("the GSP does not run", GSP.r(io, 0x1388));
    }
    Ok(())
}

/// After GSP-RM was told to end: WPR2 is given back, so that it can be
/// started again without a reset of the card. `told`: GSP-RM was up and
/// will say goodbye.
pub fn stop(io: &impl Regs, s: &Stop, told: bool, mut step: impl FnMut(&str)) -> Outcome<()> {
    let gone = !told || until(io, 5000, || GSP.r(io, MAILBOX0) == 0x8000_0000);
    let last = GSP.r(io, MAILBOX0);
    step(if gone { "GSP-RM has said goodbye" } else { "GSP-RM has not said goodbye" });
    // The GSP runs its own small programs again. What fails here must not
    // keep the Booter from its part.
    let sb = GSP.run(io, &s.sb.image, s.sb.at, (0, None)).and_then(|()| match io.r(SB_ERROR) & 0xffff {
        0 => Ok(()),
        e => fault("FWSEC did not restore the GSP", e),
    });
    step(if sb.is_ok() { "FWSEC has restored the GSP" } else { "FWSEC has not restored the GSP" });
    if io.r(layout::WPR2_HI) != 0 {
        SEC2.run(io, &s.unload.image, s.unload.at, (0xff, Some(0xff)))?;
        let v = io.r(layout::WPR2_HI);
        if v != 0 {
            return fault("the Booter left WPR2 set", v);
        }
    }
    sb?;
    if !gone {
        return fault("GSP-RM did not say it has ended", last);
    }
    Ok(())
}

/// `rpc_run_cpu_sequencer`: what GSP-RM wants done to registers, in order.
/// It cannot do itself what involves its own processor's reset.
pub fn sequence(io: &impl Regs, message: &[u8], areas: u64, version: u32) -> Outcome<()> {
    const COMMANDS: usize = 40;
    let d = |i: u32| match rd32(message, COMMANDS + i as usize * 4) {
        Ok(v) => Ok(v),
        Err(_) => fault("a register list that is cut off", i),
    };
    // Registers of BAR 0 only: a wrong list must not reach further.
    let register = |v: u32| if v < 16 << 20 && v % 4 == 0 { Ok(v) } else { fault("a register list with a wrong address", v) };
    let count = rd32(message, 4).unwrap_or(u32::MAX);
    if count as usize > message.len() / 4 {
        return fault("a register list of a wrong length", count);
    }
    let mut at = 0;
    while at < count {
        let op = d(at)?;
        at += 1;
        let a = |i: u32| d(at + i);
        let length = match op {
            0 => {
                io.w(register(a(0)?)?, a(1)?);
                2
            }
            1 => {
                mask(io, register(a(0)?)?, a(1)?, a(2)?);
                3
            }
            2 => {
                let (reg, bits, want, us) = (register(a(0)?)?, a(1)?, a(2)?, a(3)?);
                let ms = if us == 0 { 4000 } else { us.div_ceil(1000).min(10_000) };
                // NVIDIA's driver stops at this, nouveau goes on.
                if !until(io, ms, || io.r(reg) & bits == want) {
                    return fault("a register of GSP-RM's list does not get its value", reg);
                }
                5
            }
            3 => {
                io.pause(a(0)?.min(1_000_000));
                1
            }
            // Saved for GSP-RM, which nothing reads back from here.
            4 => {
                let _ = io.r(register(a(0)?)?);
                2
            }
            5 => {
                GSP.reset(io)?;
                GSP.no_context(io);
                0
            }
            6 => {
                GSP.go(io);
                0
            }
            7 => {
                if !GSP.halted(io, 2000) {
                    return fault("the GSP does not halt", GSP.r(io, 0x100));
                }
                0
            }
            8 => {
                wait_as_riscv(io, areas)?;
                SEC2.go(io);
                if !until(io, 2000, || io.r(HANDOVER) & 1 << 26 != 0) {
                    return fault("the Booter does not hand the GSP over again", io.r(HANDOVER));
                }
                match SEC2.r(io, MAILBOX0) {
                    0 => {}
                    v => return fault("the Booter ends with an error on the way back", v),
                }
                GSP.set_version(io, version);
                if !until(io, 100, || GSP.active(io)) {
                    return fault("the GSP does not run again", GSP.r(io, 0x1388));
                }
                0
            }
            op => return fault("a register list with an unknown command", op),
        };
        at += length;
    }
    Ok(())
}

#[cfg(test)]
mod tests;
