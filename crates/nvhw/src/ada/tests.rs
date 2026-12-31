//! A stand-in for an Ada card: registers that behave as the start-up
//! needs them to, and programs known by their bytes. It panics where the
//! real card would do something else than asked.

use alloc::vec::Vec;
use core::cell::{Cell, RefCell};
use std::collections::BTreeMap;

use super::*;
use crate::falcon::{Fault, Order};
use crate::testrom;
use crate::vbios::Vbios;
extern crate std;

const FB_MB: u32 = 12282;
const AREAS: u64 = 0x3_1234_5000;
const META: u64 = 0x2_0000_7000;
const VERSION: u32 = 0x77;

/// The made-up programs' first code bytes.
const LOAD: u8 = 0x51;
const UNLOAD: u8 = 0x52;
const SCRUB: u8 = 0x53;

#[derive(Default)]
struct Core {
    /// What was copied in, with the code's addresses.
    code: BTreeMap<u32, [u8; 256]>,
    data: Vec<u8>,
    clean: bool,
    halted: bool,
    riscv: bool,
    running: bool,
    /// In reset, as SEC2 is after power-on: only the mailboxes answer.
    held: bool,
    regs: BTreeMap<u32, u32>,
}

struct Fake {
    memory: BTreeMap<u64, Vec<u8>>,
    regs: RefCell<BTreeMap<u32, u32>>,
    gsp: RefCell<Core>,
    sec2: RefCell<Core>,
    /// The programs run, by name.
    ran: RefCell<Vec<&'static str>>,
    time: Cell<u64>,
    /// This program reports this error.
    fail: Cell<(&'static str, u32)>,
}

impl Fake {
    fn new(programs: &[&Program]) -> Fake {
        let regs = [(layout::GFW_BOOT_MASK, 1), (layout::GFW_BOOT, 0xff), (SCRUBBED, 0), (0, 0x1940_00a1)];
        Fake {
            memory: programs.iter().map(|p| (p.at, p.image.bytes.clone())).collect(),
            regs: RefCell::new(regs.into()),
            gsp: RefCell::default(),
            sec2: RefCell::new(Core { held: true, ..Core::default() }),
            ran: RefCell::default(),
            time: Cell::new(0),
            fail: Cell::new(("", 0)),
        }
    }

    fn fetch(&self, at: u64) -> [u8; 256] {
        let (base, b) = self.memory.range(..=at).next_back().expect("DMA from nowhere");
        let from = (at - base) as usize;
        b.get(from..from + 256).expect("DMA past a program's end").try_into().unwrap()
    }

    fn set(&self, reg: u32, v: u32) {
        self.regs.borrow_mut().insert(reg, v);
    }

    fn core(&self, reg: u32) -> Option<(&RefCell<Core>, bool, u32)> {
        match reg >> 16 {
            0x11 if reg < 0x11_2000 => Some((&self.gsp, true, reg & 0xffff)),
            0x84 => Some((&self.sec2, false, reg & 0xffff)),
            _ => None,
        }
    }

    /// The Falcon starts at its entry: what the program would do.
    fn execute(&self, c: &mut Core, gsp: bool) {
        let g = |r: u32| c.regs.get(&r).copied().unwrap_or(0);
        assert!(!c.riscv, "the wrong core is started");
        assert_eq!(g(0x1180), 1, "signature check not asked for");
        let entry = c.code.get(&g(0x104)).expect("no code at the entry");
        let signature = &c.data[g(0x1210) as usize..][..384];
        assert!(signature.iter().all(|&b| b == signature[0]), "no signature where it is said to be");
        let mut mail = (g(0x40), g(0x44));
        let d = |at: u32| rd32(&c.data, at as usize).unwrap();
        let hi = layout::WPR2_HI;
        let name = match entry[0] {
            // FWSEC of the made-up VBIOS has no bytes of its own.
            0 => {
                assert!(gsp);
                assert_eq!((g(0x119c), g(0x1198), signature[0]), (0x400, 9, 0xa2));
                assert_eq!(mail.0, 0);
                let b = testrom::BUFFER;
                assert_eq!([d(b), d(b + 4), d(b + 16), d(b + 20)], [1, 24, 0, 2]);
                match d(testrom::MAPPER + 44) {
                    0x15 => {
                        assert_eq!([d(b + 24), d(b + 28), d(b + 40)], [1, 20, 2]);
                        self.set(layout::WPR2_LO, d(b + 32) << 4);
                        self.set(hi, (d(b + 32) + d(b + 36) - 1) << 4);
                        "frts"
                    }
                    0x19 => "sb",
                    o => panic!("order {o:#x}"),
                }
            }
            SCRUB => {
                assert!(!gsp);
                self.set(SCRUBBED, 3 << 29);
                "scrubber"
            }
            LOAD => {
                assert!(!gsp);
                // Started once more by the sequencer it knows what to do.
                if self.ran.borrow().last() != Some(&"load") {
                    assert_eq!(u64::from(mail.0) | u64::from(mail.1) << 32, META);
                }
                assert!(scrubbed(self) && self.r(hi) != 0);
                let mut g = self.gsp.borrow_mut();
                assert!(g.riscv && !g.running, "the GSP does not wait as RISC-V");
                assert_eq!((g.regs[&0x40], g.regs[&0x44]), (AREAS as u32, (AREAS >> 32) as u32));
                g.running = true;
                "load"
            }
            UNLOAD => {
                assert_eq!(mail, (0xff, 0xff));
                assert!(!self.gsp.borrow().riscv, "GSP-RM still has the GSP");
                self.set(layout::WPR2_LO, 0);
                self.set(hi, 0);
                "unload"
            }
            b => panic!("a program of {b:#x}"),
        };
        self.ran.borrow_mut().push(name);
        mail.0 = if self.fail.get().0 == name { self.fail.get().1 } else { 0 };
        c.regs.insert(0x40, mail.0);
        c.halted = true;
    }
}

impl Regs for Fake {
    fn r(&self, reg: u32) -> u32 {
        let Some((c, _, at)) = self.core(reg) else { return self.regs.borrow().get(&reg).copied().unwrap_or(0) };
        let c = c.borrow();
        match at {
            0x100.. if c.held && at != 0x3c0 => 0xbadf_5620,
            0xf4 => 0x8000_0000,
            0x100 => u32::from(c.halted) << 4,
            0x118 => 2,
            0x1388 => u32::from(c.running) << 7,
            0x1668 => if c.riscv { 0x110 } else { 1 },
            _ => c.regs.get(&at).copied().unwrap_or(0),
        }
    }

    fn w(&self, reg: u32, v: u32) {
        let Some((cell, gsp, at)) = self.core(reg) else { return self.set(reg, v) };
        let mut c = cell.borrow_mut();
        let old = c.regs.insert(at, v).unwrap_or(0);
        match at {
            0x3c0 if old & 1 != 0 && v & 1 == 0 => {
                let riscv = c.riscv;
                *c = Core { clean: true, riscv, data: alloc::vec![0; 0x1_0000], ..Core::default() };
            }
            0x1668 => c.riscv = v & 0x10 != 0,
            0x118 => {
                let g = |r: u32| c.regs.get(&r).copied().unwrap_or(0);
                assert!(c.clean, "a program into a Falcon that was not reset");
                assert_eq!((g(0x600) & 0x1_0007, g(0x624) & 0x80, g(0x10c)), (5, 0x80, 0));
                let (to, from) = (g(0x114), g(0x11c));
                let b = self.fetch(((u64::from(g(0x128)) << 32 | u64::from(g(0x110))) << 8) + u64::from(from));
                match v {
                    0x614 => {
                        c.code.insert(from, b);
                    }
                    0x600 => c.data[to as usize..][..256].copy_from_slice(&b),
                    v => panic!("DMA command {v:#x}"),
                }
            }
            0x100 if v == 2 => self.execute(&mut c, gsp),
            _ => {}
        }
    }

    fn pause(&self, us: u32) {
        self.time.set(self.time.get() + u64::from(us));
    }
}

/// A file as linux-firmware's, of two signatures (all 0xb1 and all 0xb2).
fn file(code: u8, ucode: u32) -> Vec<u8> {
    const DATA: u32 = 0x500;
    let mut f = alloc::vec![0u8; 0x380 + 0x900];
    let mut put = |at: usize, v: &[u32]| v.iter().enumerate().for_each(|(i, v)| f[at + i * 4..][..4].copy_from_slice(&v.to_le_bytes()));
    put(0, &[0x10de, 1, 0, 0x18, 0x380, 0x900]);
    put(0x18, &[0x3c + 0x0c, 0x300, 0x348, 0x34c, 0x350, 0xc, 0x35c, 0x360, 0x1c]);
    put(0x348, &[DATA + 0x10, 0, 1, 1, ucode, 2, 0, 0x100, DATA, 0x400, 1, 0x100, 0x400]);
    f[0x48..0x1c8].fill(0xb1);
    f[0x1c8..0x348].fill(0xb2);
    f[0x380 + 0x100..0x380 + 0x500].fill(code);
    f
}

struct All {
    frts: Program,
    sb: Program,
    scrubber: Program,
    load: Program,
    unload: Program,
    places: Places,
}

fn all() -> All {
    let prom = testrom::prom(3);
    let rom = crate::vbios::read(|a| testrom::dword(&prom, a)).unwrap();
    let f = Vbios::parse(&rom).unwrap().fwsec(3).unwrap();
    let l = layout::layout(FB_MB, None).unwrap();
    let places = layout::places(&l, 0x3c9_9000, 0x8000, 128 << 20).unwrap();
    let mut at = 0x1_0000_0000;
    let mut p = |image: Image| {
        at += 0x10_0000;
        Program { image, at }
    };
    let fwsec = |o| Image::fwsec(&rom, &f, o, |r| if r == 0x82_41e0 { 7 } else { 0 }).unwrap();
    let booter = |n, c, u| Image::booter(n, &file(c, u), |_| 0).unwrap();
    All {
        frts: p(fwsec(Order::Frts(places.frts, places.frts_size))),
        sb: p(fwsec(Order::Sb)),
        scrubber: p(booter("scrubber", SCRUB, 13)),
        load: p(booter("Booter", LOAD, 3)),
        unload: p(booter("Booter", UNLOAD, 3)),
        places,
    }
}

impl All {
    fn card(&self) -> Fake {
        Fake::new(&[&self.frts, &self.sb, &self.scrubber, &self.load, &self.unload])
    }
    fn start(&self, io: &Fake) -> Outcome<()> {
        let s = Start { frts: &self.frts, scrubber: &self.scrubber, load: &self.load, meta: META, areas: AREAS, version: VERSION };
        start(io, &s, &self.places, |_| {})
    }
    fn stop(&self, io: &Fake, told: bool) -> Outcome<()> {
        stop(io, &Stop { sb: &self.sb, unload: &self.unload }, told, |_| ())
    }
}

#[test]
fn up_and_down() {
    let a = all();
    let io = a.card();
    // Twice, as after a driver is unloaded and loaded again. The memory
    // is cleared once.
    for i in 0..2 {
        a.start(&io).unwrap();
        assert_eq!(GSP.r(&io, 0x80), VERSION);
        assert_eq!(layout::wpr2(io.r(layout::WPR2_LO), io.r(layout::WPR2_HI)).unwrap().0, a.places.frts);
        // Started again while it runs: refused, nothing touched.
        let n = io.ran.borrow().len();
        assert!(a.start(&io).unwrap_err().what.starts_with("WPR2 is set"));
        assert_eq!(io.ran.borrow().len(), n);
        GSP.w(&io, MAILBOX0, 0x8000_0000);
        a.stop(&io, true).unwrap();
        let first: &[_] = if i == 0 { &["frts", "scrubber", "load", "sb", "unload"] } else { &["frts", "load", "sb", "unload"] };
        assert_eq!(io.ran.take(), first);
    }
}

#[test]
fn what_can_fail() {
    let a = all();
    for (name, who) in [("frts", "FWSEC"), ("scrubber", "scrubber"), ("load", "Booter")] {
        let io = a.card();
        io.fail.set((name, 0x31));
        assert_eq!(a.start(&io), Err(Fault { who, what: "the program ends with an error", value: 0x31 }));
        assert_eq!(io.ran.borrow().last(), Some(&name));
        // And the card is given back all the same.
        a.stop(&io, false).unwrap();
        assert_eq!(io.r(layout::WPR2_HI), 0);
    }
    // FWSEC's own error registers.
    let io = a.card();
    io.set(FRTS_ERROR, 0x2_0000);
    assert_eq!(a.start(&io).unwrap_err().what, "FWSEC did not set up FRTS");
    // GSP-RM that says no goodbye: WPR2 is given back, and it is told.
    let io = a.card();
    a.start(&io).unwrap();
    assert!(a.stop(&io, true).is_err());
    assert_eq!(io.r(layout::WPR2_HI), 0);
    // A card that is not there.
    struct Gone(Cell<u64>);
    impl Regs for Gone {
        fn r(&self, _: u32) -> u32 {
            u32::MAX
        }
        fn w(&self, _: u32, _: u32) {}
        fn pause(&self, us: u32) {
            self.0.set(self.0.get() + u64::from(us));
        }
    }
    let gone = Gone(Cell::new(0));
    let s = Start { frts: &a.frts, scrubber: &a.scrubber, load: &a.load, meta: META, areas: AREAS, version: VERSION };
    assert!(start(&gone, &s, &a.places, |_| {}).is_err());
    assert!(gone.0.get() < 10_000_000);
}

fn list(commands: &[u32]) -> Vec<u8> {
    let head = [commands.len() as u32 + 8, commands.len() as u32];
    head.into_iter().chain([0; 8]).chain(commands.iter().copied()).flat_map(u32::to_le_bytes).collect()
}

#[test]
fn sequencer() {
    let a = all();
    let io = a.card();
    a.start(&io).unwrap();
    let run = |c: &[u32]| sequence(&io, &list(c), AREAS, 0x99);
    run(&[0, 0x1000, 0xff00, 1, 0x1000, 0xf0f0, 0x1020, 2, 0x1000, 0xffff, 0x1f20, 0, 5, 3, 250, 4, 0x1000, 1]).unwrap();
    assert_eq!(io.r(0x1000), 0x1f20);
    assert_eq!(run(&[2, 0x1000, 1, 1, 20, 0]).unwrap_err().value, 0x1000);
    assert!(run(&[0, 0x100_0000, 0]).is_err() && run(&[0, 0x1001, 0]).is_err());
    assert_eq!(run(&[9]).unwrap_err().value, 9);
    assert!(run(&[0, 0x1000]).is_err() && sequence(&io, &[], AREAS, 0).is_err());
    assert!(sequence(&io, &list(&[3, 1])[..44], AREAS, 0).is_err());
    // The reset in the middle: the Falcon core, and back to RISC-V, where
    // the Booter, still loaded, starts it again.
    io.set(HANDOVER, 1 << 26);
    run(&[5]).unwrap();
    assert!(!GSP.active(&io));
    run(&[8]).unwrap();
    assert!(GSP.active(&io));
    assert_eq!(GSP.r(&io, 0x80), 0x99);
}

/// Damaged files: an error or an image inside its bounds, never a panic.
#[test]
fn damage() {
    let good = file(LOAD, 3);
    assert_eq!(Image::booter("", &good, |_| 1).map(|i| i.bytes[0x510]), Ok(0xb1));
    assert_eq!(Image::booter("", &good, |_| 0).map(|i| i.bytes[0x510]), Ok(0xb2));
    // A card newer than the file.
    assert!(Image::booter("", &good, |_| 2).is_err());
    for at in (0..0x18).chain(0x18..0x3c).chain(0x348..0x37c) {
        for v in [0, 1, 0x7f, 0xff] {
            let mut f = good.clone();
            f[at] = v;
            let _ = Image::booter("", &f, |_| 0);
        }
    }
    for n in 0..good.len() {
        assert!(Image::booter("", &good[..n], |_| 0).is_err());
    }
    let prom = testrom::prom(3);
    let rom = crate::vbios::read(|a| testrom::dword(&prom, a)).unwrap();
    let f = Vbios::parse(&rom).unwrap().fwsec(3).unwrap();
    let data = (f.image + f.imem) as usize;
    for at in (0x40..0x54).chain(0x308..0x30c) {
        for v in [0, 1, 0x7f, 0xff] {
            let mut rom = rom.clone();
            rom[data + at] = v;
            let _ = Image::fwsec(&rom, &f, Order::Frts(0x1000, 0x1000), |_| 7);
        }
    }
    assert!(Image::fwsec(&rom, &f, Order::Sb, |_| 3).is_err());
}

/// The real files, where the build machine has them.
#[test]
fn real_files() {
    let Some(dir) = std::env::var_os("RS2_NVIDIA_FW") else { return };
    let read = |n: &str| std::fs::read(std::path::Path::new(&dir).join("ad102").join(n)).unwrap();
    for (n, reg) in [("booter_load", 0x82_4148), ("booter_unload", 0x82_4148), ("scrubber", 0x82_4170)] {
        let f = read(&std::format!("{n}-570.144.bin"));
        let mut asked = 0;
        let new = |v| {
            Image::booter("", &f, |r| {
                asked = r;
                v
            })
            .unwrap()
        };
        let images = [0, 1].map(new);
        assert_eq!(asked, reg, "{n}");
        assert_ne!(images[0].bytes, images[1].bytes, "{n}: one signature for both");
    }
    let b = read("bootloader-570.144.bin");
    let b = crate::fw::bootloader(&b).unwrap();
    std::println!("bootloader {:#x} code {:#x} data {:#x} manifest {:#x} version {:#x}", b.image.len(), b.code, b.data, b.manifest, b.version);
    let gsp = std::fs::read(std::path::Path::new(&dir).join("gsp-570.144.bin")).unwrap();
    assert_eq!(crate::fw::section(&gsp, ".fwsignature_ad10x").unwrap().len() % 4096, 0);
}
