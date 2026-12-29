//! Unwinding stack frames of 64-bit Windows code (docs/WIN64.md,
//! "Exceptions").
//!
//! An x86-64 PE image has a table of its functions (`.pdata`), each with a
//! description of its prologue (UNWIND_INFO, `.xdata`). From them
//! [`virtual_unwind`] undoes a function's prologue as far as it has run,
//! which gives the registers its caller had: what RtlVirtualUnwind does.
//! A function that is not in the table is a leaf: it has moved neither the
//! stack pointer nor a register its caller keeps ([`leaf`]).
//!
//! All memory is read through [`Memory`], so this runs on the host too.

#![cfg_attr(not(test), no_std)]

/// Where the image, its tables and the stack are read from.
pub trait Memory {
    /// Fill `buf` from `addr`; false if that cannot be read.
    fn read(&self, addr: u64, buf: &mut [u8]) -> bool;

    fn u8(&self, a: u64) -> Option<u8> {
        let mut b = [0; 1];
        self.read(a, &mut b).then_some(b[0])
    }
    fn u16(&self, a: u64) -> Option<u16> {
        let mut b = [0; 2];
        self.read(a, &mut b).then(|| u16::from_le_bytes(b))
    }
    fn u32(&self, a: u64) -> Option<u32> {
        let mut b = [0; 4];
        self.read(a, &mut b).then(|| u32::from_le_bytes(b))
    }
    fn u64(&self, a: u64) -> Option<u64> {
        let mut b = [0; 8];
        self.read(a, &mut b).then(|| u64::from_le_bytes(b))
    }
    fn u128(&self, a: u64) -> Option<u128> {
        let mut b = [0; 16];
        self.read(a, &mut b).then(|| u128::from_le_bytes(b))
    }
}

pub const RSP: usize = 4;

/// The registers an unwind follows: the general ones in the order of their
/// numbers in instructions (RAX RCX RDX RBX RSP RBP RSI RDI R8-R15).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Regs {
    pub gpr: [u64; 16],
    pub rip: u64,
    pub xmm: [u128; 16],
}

/// A RUNTIME_FUNCTION: RVAs of the function's start and end and of its
/// UNWIND_INFO.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Function {
    pub begin: u32,
    pub end: u32,
    pub unwind: u32,
}

/// UNWIND_INFO's flags.
pub const EHANDLER: u8 = 1;
pub const UHANDLER: u8 = 2;
pub const CHAININFO: u8 = 4;

/// What [`virtual_unwind`] finds beside the caller's registers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Frame {
    /// The frame's address, which handlers know it by.
    pub establisher: u64,
    /// The function's handler, unless it was in its prologue or epilogue.
    pub handler: Option<Handler>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Handler {
    /// [`EHANDLER`] and [`UHANDLER`].
    pub flags: u8,
    pub rva: u32,
    /// Where the handler's own data is (an RVA).
    pub data: u32,
}

fn function_at(m: &impl Memory, a: u64) -> Option<Function> {
    Some(Function { begin: m.u32(a)?, end: m.u32(a + 4)?, unwind: m.u32(a + 8)? })
}

/// The entry for the code at RVA `pc` in a function table of `size` bytes
/// at `table`, and its address.
pub fn lookup(m: &impl Memory, table: u64, size: u32, pc: u32) -> Option<(u64, Function)> {
    let (mut lo, mut hi) = (0u64, size as u64 / 12);
    while lo < hi {
        let mid = (lo + hi) / 2;
        let at = table + mid * 12;
        let f = function_at(m, at)?;
        if pc < f.begin {
            hi = mid;
        } else if pc >= f.end {
            lo = mid + 1;
        } else {
            return Some((at, f));
        }
    }
    None
}

fn pop(m: &impl Memory, r: &mut Regs) -> Option<u64> {
    let v = m.u64(r.gpr[RSP])?;
    r.gpr[RSP] = r.gpr[RSP].wrapping_add(8);
    Some(v)
}

/// Return from a function without unwind information.
pub fn leaf(m: &impl Memory, r: &mut Regs) -> Option<()> {
    r.rip = pop(m, r)?;
    Some(())
}

/// If the code at `r.rip` is the rest of an epilogue, run it: true. An
/// epilogue is, by the convention, at most one ADD RSP or LEA RSP, then
/// POPs, then a return or a jump out of the function.
fn epilogue(m: &impl Memory, base: u64, f: &Function, frame_reg: usize, r: &mut Regs) -> Option<bool> {
    let mut t = *r;
    let mut pc = r.rip;
    let b = |a: u64| m.u8(a);
    let i8_at = |a: u64| m.u8(a).map(|v| v as i8 as i64 as u64);
    let i32_at = |a: u64| m.u32(a).map(|v| v as i32 as i64 as u64);
    // The stack pointer back over the locals.
    match (b(pc)?, b(pc + 1), b(pc + 2)) {
        (0x48, Some(0x83), Some(0xc4)) => {
            t.gpr[RSP] = t.gpr[RSP].wrapping_add(i8_at(pc + 3)?);
            pc += 4;
        }
        (0x48, Some(0x81), Some(0xc4)) => {
            t.gpr[RSP] = t.gpr[RSP].wrapping_add(i32_at(pc + 3)?);
            pc += 7;
        }
        // LEA RSP, [frame register + displacement]
        (rex @ (0x48 | 0x49), Some(0x8d), Some(modrm)) if modrm & 0x38 == 0x20 && frame_reg != 0 => {
            let reg = (modrm & 7) as usize | ((rex as usize & 1) << 3);
            if reg != frame_reg {
                return Some(false);
            }
            // (R12 needs a SIB byte.)
            let sib = (reg & 7 == 4) as u64;
            let d = pc + 3 + sib;
            let (disp, len) = match modrm >> 6 {
                0 => (0, 0),
                1 => (i8_at(d)?, 1),
                2 => (i32_at(d)?, 4),
                _ => return Some(false),
            };
            t.gpr[RSP] = t.gpr[reg].wrapping_add(disp);
            pc = d + len;
        }
        _ => {}
    }
    loop {
        match b(pc)? {
            op @ 0x58..=0x5f => {
                t.gpr[(op & 7) as usize] = pop(m, &mut t)?;
                pc += 1;
            }
            0x41 if matches!(b(pc + 1), Some(0x58..=0x5f)) => {
                let reg = (b(pc + 1)? & 7) as usize + 8;
                t.gpr[reg] = pop(m, &mut t)?;
                pc += 2;
            }
            _ => break,
        }
    }
    // A jump is the function's end only if it leaves it.
    let leaves = |to: u64| {
        let rva = to.wrapping_sub(base);
        rva < f.begin as u64 || rva >= f.end as u64
    };
    let extra = match b(pc)? {
        0xc3 => 0,
        0xf3 if b(pc + 1) == Some(0xc3) => 0,
        0xc2 => m.u16(pc + 1)? as u64,
        0xe9 if leaves((pc + 5).wrapping_add(i32_at(pc + 1)?)) => 0,
        0xeb if leaves((pc + 2).wrapping_add(i8_at(pc + 1)?)) => 0,
        // JMP [address], and with REX.W JMP register: tail calls.
        0xff if b(pc + 1) == Some(0x25) => 0,
        0x48 | 0x49 if b(pc + 1) == Some(0xff) && b(pc + 2)? & 0x38 == 0x20 => 0,
        _ => return Some(false),
    };
    t.rip = pop(m, &mut t)?;
    t.gpr[RSP] = t.gpr[RSP].wrapping_add(extra);
    *r = t;
    Some(true)
}

/// Undo the function `f` of the image at `base`, whose code is running at
/// `r.rip`: `r` becomes its caller's registers. None if something could
/// not be read or makes no sense.
pub fn virtual_unwind(m: &impl Memory, base: u64, f: &Function, r: &mut Regs) -> Option<Frame> {
    let mut func = *f;
    // An entry may stand for another one.
    for _ in 0..32 {
        if func.unwind & 1 == 0 {
            break;
        }
        func = function_at(m, base + (func.unwind & !1) as u64)?;
    }
    // How far into the function the code is; past any prologue once the
    // information is another entry's (a chained part of the function).
    let mut offset = (r.rip.wrapping_sub(base) as u32).wrapping_sub(func.begin);
    let mut frame = None;
    let mut machine = false;
    for _ in 0..32 {
        let info = base + func.unwind as u64;
        let (b0, prologue, count, fp) = (m.u8(info)?, m.u8(info + 1)?, m.u8(info + 2)? as u64, m.u8(info + 3)?);
        let (version, flags) = (b0 & 7, b0 >> 3);
        if version != 1 && version != 2 {
            return None;
        }
        let (fp_reg, fp_off) = ((fp & 15) as usize, (fp >> 4) as u64 * 16);
        let code = |i: u64| m.u16(info + 4 + i * 2);
        let primary = frame.is_none();
        let establisher = match frame {
            Some(e) => e,
            None => {
                // The frame register counts once the prologue has set it.
                let mut set = offset >= prologue as u32;
                let mut i = 0;
                while !set && i < count {
                    let c = code(i)?;
                    set = c >> 8 & 15 == 3 && (c & 0xff) as u32 <= offset;
                    i += slots(c);
                }
                if fp_reg != 0 && set { r.gpr[fp_reg].wrapping_sub(fp_off) } else { r.gpr[RSP] }
            }
        };
        frame = Some(establisher);
        if primary && offset >= prologue as u32 && epilogue(m, base, &func, fp_reg, r)? {
            return Some(Frame { establisher, handler: None });
        }
        let mut i = 0;
        while i < count {
            let c = code(i)?;
            let (at, op, arg) = ((c & 0xff) as u32, c >> 8 & 15, (c >> 12) as usize);
            let far = |i: u64| Some(code(i + 1)? as u64 | (code(i + 2)? as u64) << 16);
            let n = slots(c);
            // Not run yet?
            if at > offset && op != 6 {
                i += n;
                continue;
            }
            match op {
                0 => r.gpr[arg] = pop(m, r)?,
                1 => {
                    let size = if arg == 0 { code(i + 1)? as u64 * 8 } else { far(i)? };
                    r.gpr[RSP] = r.gpr[RSP].wrapping_add(size);
                }
                2 => r.gpr[RSP] = r.gpr[RSP].wrapping_add(arg as u64 * 8 + 8),
                3 => r.gpr[RSP] = r.gpr[fp_reg].wrapping_sub(fp_off),
                4 => r.gpr[arg] = m.u64(establisher.wrapping_add(code(i + 1)? as u64 * 8))?,
                5 => r.gpr[arg] = m.u64(establisher.wrapping_add(far(i)?))?,
                // Version 2's description of epilogues, which `epilogue`
                // recognises by their code.
                6 | 7 => {}
                8 => r.xmm[arg] = m.u128(establisher.wrapping_add(code(i + 1)? as u64 * 16))?,
                9 => r.xmm[arg] = m.u128(establisher.wrapping_add(far(i)?))?,
                // An interrupt's frame, with an error code if `arg`.
                10 => {
                    let sp = r.gpr[RSP].wrapping_add(arg as u64 * 8);
                    r.rip = m.u64(sp)?;
                    r.gpr[RSP] = m.u64(sp.wrapping_add(24))?;
                    machine = true;
                }
                _ => return None,
            }
            i += n;
        }
        // What follows the codes, which take an even number of slots.
        let tail = func.unwind + 4 + (count as u32).next_multiple_of(2) * 2;
        if flags & CHAININFO != 0 {
            func = function_at(m, base + tail as u64)?;
            offset = u32::MAX;
            continue;
        }
        if !machine {
            r.rip = pop(m, r)?;
        }
        let handler = (flags & (EHANDLER | UHANDLER) != 0 && offset >= prologue as u32)
            .then(|| Some(Handler { flags: flags & (EHANDLER | UHANDLER), rva: m.u32(base + tail as u64)?, data: tail + 4 }));
        return Some(Frame {
            establisher,
            handler: match handler {
                Some(h) => Some(h?),
                None => None,
            },
        });
    }
    None
}

/// The slots an unwind code takes.
fn slots(c: u16) -> u64 {
    match (c >> 8 & 15, c >> 12) {
        (1, 0) | (4, _) | (8, _) | (7, _) => 2,
        (1, _) | (5, _) | (9, _) => 3,
        _ => 1,
    }
}

#[cfg(test)]
mod tests;
