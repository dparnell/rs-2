//! NVIDIA's small processors (Falcons) on the way to GSP-RM before
//! Blackwell: signed microcode is loaded into one by its own DMA, started,
//! and has ended when the processor halts. FWSEC from the VBIOS runs on
//! the GSP; the Booter and the scrubber (files of linux-firmware) on SEC2.
//!
//! Registers and their order as nouveau (MIT) has them for Ampere and Ada.

use alloc::vec::Vec;

use crate::vbios::{Fwsec, SIGNATURE_SIZE};
use crate::{is_error, rd32, rd8, Error, Result};

/// The card's registers, and time.
pub trait Regs {
    fn r(&self, reg: u32) -> u32;
    fn w(&self, reg: u32, v: u32);
    /// At least this long; it may block the thread.
    fn pause(&self, us: u32);
}

pub fn mask(io: &impl Regs, reg: u32, bits: u32, v: u32) {
    io.w(reg, io.r(reg) & !bits | v);
}

/// Wait for `done`: up to `ms`, looking more seldom the longer it takes.
pub fn until(io: &impl Regs, ms: u32, mut done: impl FnMut() -> bool) -> bool {
    let (mut left, mut step) = (ms * 1000, 10);
    loop {
        if done() {
            return true;
        }
        if left == 0 {
            return false;
        }
        let us = left.min(step);
        io.pause(us);
        left -= us;
        step = (step * 2).min(1000);
    }
}

/// What went wrong, and the register that says so.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Fault {
    /// The program it is about, or nothing.
    pub who: &'static str,
    pub what: &'static str,
    pub value: u32,
}

pub type Outcome<T> = core::result::Result<T, Fault>;

pub(crate) fn fault<T>(what: &'static str, value: u32) -> Outcome<T> {
    Err(Fault { who: "", what, value })
}

/// A part of an image and where it goes in the Falcon's memory. Whole
/// blocks of 256 bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Part {
    from: u32,
    to: u32,
    len: u32,
}

/// Microcode ready to run: with its signature in it, and its orders.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Image {
    pub name: &'static str,
    /// To be placed in memory the card reads, on a page.
    pub bytes: Vec<u8>,
    code: Part,
    data: Part,
    /// The signature's place in the Falcon's data.
    signature_at: u32,
    entry: u32,
    engine: u32,
    ucode: u32,
}

const BLOCK: u32 = 256;

/// `v` at `at`.
fn put(b: &mut [u8], at: u64, v: &[u8]) -> Result<()> {
    let at = usize::try_from(at).map_err(|_| Error::Truncated)?;
    b.get_mut(at..).and_then(|s| s.get_mut(..v.len())).ok_or(Error::Truncated)?.copy_from_slice(v);
    Ok(())
}

fn slice(b: &[u8], at: u32, len: u32) -> Result<&[u8]> {
    b.get(at as usize..).and_then(|s| s.get(..len as usize)).ok_or(Error::Truncated)
}

/// Which register has the fuse version for a microcode of `engine`.
fn fuse_register(engine: u32, ucode: u32) -> Result<u32> {
    let n = ucode.checked_sub(1).filter(|n| *n < 16).ok_or(Error::BadLayout)?;
    let base = match engine {
        e if e & 1 != 0 => 0x82_4140,
        e if e & 4 != 0 => 0x82_4100,
        e if e & 0x400 != 0 => 0x82_41c0,
        _ => return Err(Error::Unsupported),
    };
    Ok(base + n * 4)
}

/// FWSEC's orders.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Order {
    /// Fill the region (address and size) at the start of WPR2.
    Frts(u64, u64),
    /// Put back what runs on the GSP without a driver.
    Sb,
}

impl Image {
    fn checked(self) -> Result<Image> {
        for p in [self.code, self.data] {
            if p.len == 0 || (p.len | p.to) % BLOCK != 0 || u64::from(p.from) + u64::from(p.len) > self.bytes.len() as u64 {
                return Err(Error::BadLayout);
            }
        }
        if u64::from(self.signature_at) + u64::from(SIGNATURE_SIZE) > self.data.len.into() {
            return Err(Error::BadLayout);
        }
        Ok(self)
    }

    /// From one of linux-firmware's `booter_load`, `booter_unload` and
    /// `scrubber`. `fuse` reads the card's fuse registers.
    pub fn booter(name: &'static str, file: &[u8], fuse: impl FnOnce(u32) -> u32) -> Result<Image> {
        let d = |at: u32| rd32(file, at as usize);
        if d(0)? != 0x10de {
            return Err(Error::BadMagic);
        }
        let head = d(12)?;
        let h = |i: u32| d(head.checked_add(i * 4).ok_or(Error::Truncated)?);
        let mut bytes = slice(file, d(16)?, d(20)?)?.to_vec();
        // Where the signature goes in the image, which there are, how many.
        let (at, first, count) = (d(h(2)?)?, d(h(3)?)?, d(h(6)?)?);
        let meta = h(4)?;
        let m = |i: u32| d(meta.checked_add(i * 4).ok_or(Error::Truncated)?);
        let (version, engine, ucode) = (m(0)?, m(1)?, m(2)?);
        if count == 0 || count > 32 || h(1)? != count * SIGNATURE_SIZE {
            return Err(Error::BadLayout);
        }
        let reg = fuse(fuse_register(engine, ucode)?);
        if is_error(reg) {
            return Err(Error::NotFound);
        }
        let i = match reg {
            0 => count - 1,
            r => version.checked_sub(32 - r.leading_zeros()).filter(|i| *i < count).ok_or(Error::NotFound)?,
        };
        let signature = h(0)?.checked_add(first).and_then(|a| a.checked_add(i * SIGNATURE_SIZE)).ok_or(Error::Truncated)?;
        put(&mut bytes, at.into(), slice(file, signature, SIGNATURE_SIZE)?)?;

        let load = h(7)?;
        let l = |i: u32| d(load.checked_add(i * 4).ok_or(Error::Truncated)?);
        if l(4)? == 0 {
            return Err(Error::BadLayout);
        }
        let (data, code) = (l(2)?, l(5)?);
        Image {
            name,
            bytes,
            code: Part { from: code, to: 0, len: l(6)? },
            data: Part { from: data, to: 0, len: l(3)? },
            signature_at: at.checked_sub(data).ok_or(Error::BadLayout)?,
            entry: code,
            engine,
            ucode,
        }
        .checked()
    }

    /// FWSEC, with an order. `fuse` as above.
    pub fn fwsec(rom: &[u8], f: &Fwsec, order: Order, fuse: impl FnOnce(u32) -> u32) -> Result<Image> {
        let i = f.signature_index(fuse(f.fuse_register()?))?;
        let size = f.imem.checked_add(f.dmem).ok_or(Error::BadLayout)?;
        let mut bytes = slice(rom, f.image, size)?.to_vec();
        let length = f.dmem.checked_next_multiple_of(BLOCK).ok_or(Error::BadLayout)?;
        bytes.resize((f.imem + length) as usize, 0);
        let signature = slice(rom, f.signatures + i * SIGNATURE_SIZE, SIGNATURE_SIZE)?;
        put(&mut bytes, u64::from(f.imem) + u64::from(f.signature_at), signature)?;

        // The interface table in the data: its header, then what there is.
        let data = &mut bytes[f.imem as usize..];
        let table = f.interface as usize;
        let (version, head, len, count) = (rd8(data, table)?, rd8(data, table + 1)?, rd8(data, table + 2)?, rd8(data, table + 3)?);
        if version != 1 || len < 8 {
            return Err(Error::Unsupported);
        }
        const MAPPER: u32 = 4;
        let entry = |i: u8| table + usize::from(head) + usize::from(i) * usize::from(len);
        let mut mapper = None;
        for i in 0..count {
            if rd32(data, entry(i))? == MAPPER {
                mapper = Some(rd32(data, entry(i) + 4)?);
                break;
            }
        }
        let mapper = u64::from(mapper.ok_or(Error::NotFound)?);
        let buffer = u64::from(rd32(data, usize::try_from(mapper + 8).map_err(|_| Error::Truncated)?)?);
        let (code, region) = match order {
            Order::Frts(at, size) => {
                let page = |v: u64| u32::try_from(v >> 12).map_err(|_| Error::BadLayout);
                (0x15u32, Some([1, 20, page(at)?, page(size)?, 2]))
            }
            Order::Sb => (0x19, None),
        };
        put(data, mapper + 44, &code.to_le_bytes())?;
        // "No VBIOS image from us", then the region.
        for (i, v) in [1u32, 24, 0, 0, 0, 2].into_iter().chain(region.into_iter().flatten()).enumerate() {
            put(data, buffer + i as u64 * 4, &v.to_le_bytes())?;
        }
        Image {
            name: "FWSEC",
            bytes,
            code: Part { from: 0, to: f.imem_base, len: f.imem },
            data: Part { from: f.imem, to: f.dmem_base, len: length },
            signature_at: f.signature_at,
            entry: 0,
            engine: f.engine.into(),
            ucode: f.ucode.into(),
        }
        .checked()
    }
}

/// One of the processors, by where its registers are.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Falcon(pub u32);

pub const GSP: Falcon = Falcon(0x11_0000);
pub const SEC2: Falcon = Falcon(0x84_0000);

pub const MAILBOX0: u32 = 0x040;
pub const MAILBOX1: u32 = 0x044;
const INTERFACES: u32 = 0x048;
const OS: u32 = 0x080;
const DEBUG: u32 = 0x084;
const CONFIG: u32 = 0x0f4;
pub const CPU: u32 = 0x100;
const ENTRY: u32 = 0x104;
const NO_CONTEXT: u32 = 0x10c;
const DMA_BASE: u32 = 0x110;
const DMA_TO: u32 = 0x114;
const DMA_COMMAND: u32 = 0x118;
const DMA_FROM: u32 = 0x11c;
const DMA_BASE_HIGH: u32 = 0x128;
const CPU_ALIAS: u32 = 0x130;
const ENGINE: u32 = 0x3c0;
const TRANSFER: u32 = 0x600;
const TRANSFER_CONTROL: u32 = 0x624;
/// In the second block, which came with the RISC-V core.
const BROM_ON: u32 = 0x1180;
const BROM_UCODE: u32 = 0x1198;
const BROM_ENGINE: u32 = 0x119c;
const BROM_SIGNATURE: u32 = 0x1210;
const RISCV: u32 = 0x1388;
const CORE: u32 = 0x1668;

const START: u32 = 2;
const HALTED: u32 = 0x10;
/// Longer than any of these programs takes.
const RUN_MS: u32 = 4000;

impl Falcon {
    pub fn r(self, io: &impl Regs, reg: u32) -> u32 {
        io.r(self.0 + reg)
    }

    pub fn w(self, io: &impl Regs, reg: u32, v: u32) {
        io.w(self.0 + reg, v);
    }

    fn mask(self, io: &impl Regs, reg: u32, bits: u32, v: u32) {
        mask(io, self.0 + reg, bits, v);
    }

    fn scrubbed(self, io: &impl Regs) -> Outcome<()> {
        // A write makes the Falcon take the read that follows.
        self.mask(io, MAILBOX0, 0, 0);
        if !until(io, 20, || self.r(io, CONFIG) & 0x1000 == 0) {
            return fault("the Falcon does not clear its memory", self.r(io, CONFIG));
        }
        Ok(())
    }

    fn reset_engine(self, io: &impl Regs) -> Outcome<()> {
        // Ready or not after this long: NVIDIA's driver goes on too.
        for _ in 0..16 {
            if self.r(io, CONFIG) >> 31 != 0 {
                break;
            }
            io.pause(10);
        }
        self.mask(io, ENGINE, 1, 1);
        io.pause(10);
        self.mask(io, ENGINE, 1, 0);
        self.scrubbed(io)
    }

    /// Of the two cores the Falcon one.
    fn select(self, io: &impl Regs) -> Outcome<()> {
        if self.r(io, CORE) & 0x10 != 0 {
            self.w(io, CORE, 0);
            if !until(io, 10, || self.r(io, CORE) & 1 != 0) {
                return fault("the Falcon core is not selected", self.r(io, CORE));
            }
        }
        Ok(())
    }

    /// Everything on it ends; the Falcon core waits for a program.
    pub fn reset(self, io: &impl Regs) -> Outcome<()> {
        // SEC2 is still held in reset when a laptop's card starts: only its
        // mailboxes answer then (seen on an AD107: badf5620).
        if !is_error(self.r(io, CPU)) {
            self.select(io)?;
            self.mask(io, INTERFACES, 3, 0);
            self.w(io, 0x014, !0);
        }
        self.reset_engine(io)?;
        self.reset_engine(io)?;
        self.select(io)?;
        self.scrubbed(io)?;
        let cpu = self.r(io, CPU);
        if is_error(cpu) {
            return fault("the Falcon's registers are closed", cpu);
        }
        self.w(io, DEBUG, io.r(crate::chip::BOOT_0));
        Ok(())
    }

    /// The same for the RISC-V core, which the Booter starts.
    pub fn reset_riscv(self, io: &impl Regs) -> Outcome<()> {
        self.reset_engine(io)?;
        self.mask(io, CORE, 0x111, 0x111);
        Ok(())
    }

    /// Its DMA takes addresses as they are.
    pub fn no_context(self, io: &impl Regs) {
        self.mask(io, TRANSFER_CONTROL, 0x80, 0x80);
        self.w(io, NO_CONTEXT, 0);
    }

    fn copy(self, io: &impl Regs, at: u64, p: Part, code: bool) -> Outcome<()> {
        // Code keeps its place in the image as its address.
        let (base, from) = if code { (at, p.from) } else { (at + u64::from(p.from), 0) };
        self.w(io, DMA_BASE, (base >> 8) as u32);
        self.w(io, DMA_BASE_HIGH, (base >> 40) as u32 & 0x1ff);
        // 256 bytes at a time; code is secure.
        let command = 6 << 8 | if code { 0x14 } else { 0 };
        for i in (0..p.len).step_by(BLOCK as usize) {
            self.w(io, DMA_TO, p.to + i);
            self.w(io, DMA_FROM, from + i);
            self.w(io, DMA_COMMAND, command);
            if !until(io, 2000, || self.r(io, DMA_COMMAND) & 2 != 0) {
                return fault("the Falcon does not fetch its program", self.r(io, DMA_COMMAND));
            }
        }
        Ok(())
    }

    /// Run the program at `at` in system memory to its end; it has to
    /// leave 0 in the first mailbox.
    pub fn run(self, io: &impl Regs, program: &Image, at: u64, mailboxes: (u32, Option<u32>)) -> Outcome<()> {
        self.run_it(io, program, at, mailboxes).map_err(|f| Fault { who: program.name, ..f })
    }

    fn run_it(self, io: &impl Regs, program: &Image, at: u64, mailboxes: (u32, Option<u32>)) -> Outcome<()> {
        self.reset(io)?;
        self.no_context(io);
        // System memory, coherent, by its physical address.
        self.mask(io, TRANSFER, 0x1_0007, 5);
        self.copy(io, at, program.code, true)?;
        self.copy(io, at, program.data, false)?;
        self.w(io, BROM_SIGNATURE, program.signature_at);
        self.w(io, BROM_ENGINE, program.engine);
        self.w(io, BROM_UCODE, program.ucode);
        self.w(io, BROM_ON, 1);
        self.w(io, MAILBOX0, mailboxes.0);
        if let Some(v) = mailboxes.1 {
            self.w(io, MAILBOX1, v);
        }
        self.w(io, ENTRY, program.entry);
        self.w(io, CPU, START);
        if !self.halted(io, RUN_MS) {
            return fault("the program does not end", self.r(io, CPU));
        }
        match self.r(io, MAILBOX0) {
            0 => Ok(()),
            v => fault("the program ends with an error", v),
        }
    }

    pub fn halted(self, io: &impl Regs, ms: u32) -> bool {
        until(io, ms, || {
            let v = self.r(io, CPU);
            !is_error(v) && v & HALTED != 0
        })
    }

    /// Start what is loaded.
    pub fn go(self, io: &impl Regs) {
        let alias = self.r(io, CPU) & 0x40 != 0;
        self.w(io, if alias { CPU_ALIAS } else { CPU }, START);
    }

    /// The RISC-V core runs.
    pub fn active(self, io: &impl Regs) -> bool {
        let v = self.r(io, RISCV);
        !is_error(v) && v & 0x80 != 0
    }

    pub fn set_version(self, io: &impl Regs, v: u32) {
        self.w(io, OS, v);
    }
}
