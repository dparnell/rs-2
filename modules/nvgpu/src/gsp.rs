//! Starting GSP-RM and ending it (docs/NVIDIA.md, stages 2 and 3). On
//! Blackwell the FSP checks and starts NVIDIA's `fmc` on the GSP, that sets
//! up the protected memory and starts GSP-RM; on Ada the CPU runs FWSEC
//! and the Booter for that ([`nvhw::ada`]). GSP-RM then answers in the
//! message rings. With `nvgsp` on the kernel command line, on a thread
//! of its own once the firmware files can be read.

use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU32, Ordering};

use nvhw::ada::{self, Program};
use nvhw::boot::{self, Card, Pieces};
use nvhw::chip::Family;
use nvhw::falcon::{self, Fault, Image, Order, Regs};
use nvhw::fw::{self, Radix3, PAGE};
use nvhw::msgq::{self, Message, Queue, Shared};
use nvhw::rm::{self, ChannelError, Generation};
use nvhw::vbios::Vbios;
use nvhw::{fsp, is_error, layout};
use rs2_ddk::dma::Dma;
use rs2_ddk::{log, pci, time};

use crate::card::{Card as Running, Class};
use crate::screen::{Adapter, Screen};
use crate::{trial, Mmio};

/// Any address below this is good for the card (it has 47 bits and more).
pub const LIMIT: u64 = 1 << 46;
/// GSP-RM's image is copied to blocks of this size.
const BLOCK: usize = 2 << 20;
/// Bus mastering and "no INTx" in the PCI command register.
const MASTER: u16 = 4;
const NO_INTX: u16 = 0x400;

pub type Result<T> = core::result::Result<T, String>;

struct Rings(Dma);

impl Shared for Rings {
    fn r32(&self, at: usize) -> u32 {
        assert!(at + 4 <= self.0.len());
        // SAFETY: inside the block, which the card writes to: volatile.
        unsafe { self.0.ptr(at).cast::<u32>().read_volatile() }
    }
    fn w32(&self, at: usize, v: u32) {
        assert!(at + 4 <= self.0.len());
        // SAFETY: as above.
        unsafe { self.0.ptr(at).cast::<u32>().write_volatile(v) }
    }
    fn copy_in(&self, at: usize, b: &[u8]) {
        assert!(at + b.len() <= self.0.len());
        self.0.write(at, b);
    }
    fn copy_out(&self, at: usize, b: &mut [u8]) {
        assert!(at + b.len() <= self.0.len());
        // SAFETY: inside the block; what is read was finished before the
        // counter that announced it.
        unsafe { core::ptr::copy_nonoverlapping(self.0.ptr(at), b.as_mut_ptr(), b.len()) }
    }
    fn fence(&self) {
        core::sync::atomic::fence(core::sync::atomic::Ordering::SeqCst);
    }
}

/// Whether the card's monitor is to be the screen: the size to send
/// without one.
fn wanted(d: &pci::Device) -> Option<Option<(u32, u32)>> {
    let line = rs2_ddk::kernel::cmdline();
    if let Some(v) = line.split_whitespace().find_map(|w| w.strip_prefix("nvdisplay=")) {
        let (w, h) = v.split_once('x')?;
        return Some(Some((w.parse().ok()?, h.parse().ok()?)));
    }
    // The firmware's picture is at the start of the card's memory.
    let ours = |f: rs2_ddk::display::Framebuffer| f.base.checked_sub(d.bar(1)).is_some_and(|o| o < 256 << 20) && d.bar(1) != 0;
    let word = line.split_whitespace().any(|w| w == "nvdisplay");
    (word || rs2_ddk::kernel::framebuffer().is_none_or(ours)).then_some(None)
}

/// The kernel's screens and PM on the card's own output.
fn take_over(card: &Arc<Running>, s: Arc<Screen>) {
    let name = &card.name;
    let (c, t) = (card.clone(), s.clone());
    if !rs2_ddk::thread::spawn("nvscreen", move || t.serve(&c)) {
        return log!("nvgpu {name}: no thread for the screen");
    }
    if !s.take_over() {
        return log!("nvgpu {name}: the kernel did not take the screen");
    }
    let ok = rs2_ddk::display::register(Adapter(card.clone(), s));
    log!("nvgpu {name}: {}", if ok { "this card's output is THE SCREEN" } else { "another display driver runs: no other modes, no pointer" });
}

/// Wait for `done`, looking every millisecond.
fn wait(ms: u64, mut done: impl FnMut() -> bool) -> bool {
    let end = time::uptime_ms() + ms;
    loop {
        if done() {
            return true;
        }
        if time::uptime_ms() >= end {
            return false;
        }
        time::sleep_ms(1);
    }
}

fn place(b: &[u8]) -> Result<Dma> {
    let d = Dma::below(b.len().next_multiple_of(PAGE), LIMIT).ok_or("no memory")?;
    d.write(0, b);
    Ok(d)
}

struct Files {
    gsp: Vec<u8>,
    bootloader: Vec<u8>,
    first: First,
}

/// What starts GSP-RM.
enum First {
    Fmc(Vec<u8>),
    Booter { load: Vec<u8>, unload: Vec<u8>, scrubber: Vec<u8> },
}

/// The firmware, from `\RS2\FIRMWARE\NVIDIA` of the first drive with it.
fn files(family: Family) -> Result<Files> {
    let ada = family == Family::Ada;
    let (key, boot) = if ada { ("LOADADA.BIN", "BOOTADA.BIN") } else { ("FMC570.BIN", "BOOT570.BIN") };
    let end = time::uptime_ms() + 60_000;
    loop {
        for drive in 'C'..='Z' {
            let read = |n: &str| rs2_ddk::fs::read(&format!("{drive}:\\RS2\\FIRMWARE\\NVIDIA\\{n}"));
            let need = |n: &str| read(n).ok_or_else(|| format!("{n} is not there"));
            let Some(first) = read(key) else { continue };
            log!("nvgpu: firmware from {drive}:\\RS2\\FIRMWARE\\NVIDIA");
            let first = if ada { First::Booter { load: first, unload: need("UNLDADA.BIN")?, scrubber: need("SCRBADA.BIN")? } } else { First::Fmc(first) };
            let bootloader = need(boot)?;
            let gsp = read("GSP570.BIN").ok_or("GSP570.BIN is not there, or too little memory for it")?;
            return Ok(Files { gsp, bootloader, first });
        }
        if time::uptime_ms() >= end {
            return Err(format!("no drive has \\RS2\\FIRMWARE\\NVIDIA\\{key}"));
        }
        time::sleep_ms(500);
    }
}

/// The start and the end of it, with all in memory.
enum Way {
    /// The message for the FSP, and where the FMC's parameters are.
    Fsp { message: Vec<u32>, params: u64 },
    Booter(alloc::boxed::Box<Booter>),
}

struct Booter {
    frts: Program,
    sb: Program,
    scrubber: Program,
    load: Program,
    unload: Program,
    places: layout::Places,
    meta: u64,
    areas: u64,
    version: u32,
}

fn fault(f: Fault) -> String {
    format!("{}: {} ({:08x})", f.who, f.what, f.value)
}

impl Regs for Mmio {
    fn r(&self, reg: u32) -> u32 {
        Mmio::r(self, reg)
    }
    fn w(&self, reg: u32, v: u32) {
        Mmio::w(self, reg, v);
    }
    fn pause(&self, us: u32) {
        let end = rs2_ddk::kernel::rdtsc() + u64::from(us) * rs2_ddk::kernel::tsc_per_ms() / 1000;
        if us >= 1000 {
            // While rs2 shuts down this comes back at once: the clock decides.
            time::sleep_ms(us.div_ceil(1000).into());
        }
        while rs2_ddk::kernel::rdtsc() < end {
            core::hint::spin_loop();
        }
    }
}

/// The card as `lib.rs` found it.
pub struct Found {
    pub family: Family,
    pub kind: &'static Generation,
    pub about: rs2_ddk::NvidiaInfo,
    pub fb_mb: u32,
    /// Where FRTS goes, and the VBIOS with FWSEC: for the Booter's way.
    pub layout: Option<layout::Layout>,
    pub rom: Vec<u8>,
}

pub struct Gsp {
    io: Mmio,
    family: Family,
    kind: &'static Generation,
    way: Way,
    /// The start has begun: there is something to end.
    begun: bool,
    name: String,
    queue: Queue<Rings>,
    logs: Vec<Dma>,
    /// Channels stopped since they were last taken from here.
    pub errors: Vec<ChannelError>,
    /// What the card reads while it starts and runs.
    _memory: Vec<Dma>,
}

pub fn run(d: pci::Device, name: String, io: Mmio, found: Found) {
    let files = match files(found.family) {
        Ok(f) => f,
        Err(e) => return log!("nvgpu {name}: GSP-RM not started: {e}"),
    };
    let command = d.read16(4);
    d.write16(4, command | MASTER | NO_INTX);
    let began = time::uptime_ms();
    let r = Gsp::prepare(&d, &name, io, &found, &files).and_then(|mut g| {
        drop(files);
        let info = g.start().and_then(|()| g.describe(began));
        let info = info.inspect_err(|_| {
            // GSP-RM may run all the same.
            if let Err(e) = g.stop() {
                log!("nvgpu {name}: {e}");
            }
            g.report();
            quiet(&d);
        })?;
        Running::new(g, info, found.about).inspect_err(|_| quiet(&d))
    });
    let card = match r {
        Ok(c) => Arc::new(c),
        Err(e) => {
            d.write16(4, command);
            return log!("nvgpu {name}: GSP-RM FAILED: {e}");
        }
    };
    if let Some(forced) = wanted(&d) {
        card.light(forced);
    }
    // Its messages are heard while the trial runs, and from then on.
    let tried = Arc::new(AtomicU32::new(TRYING));
    if rs2_ddk::kernel::cmdline_has("nvcopy") {
        let (card, end) = (card.clone(), tried.clone());
        let ok = rs2_ddk::thread::spawn("nvtrial", move || {
            let r = trial::run(&card);
            if let Err(e) = &r {
                log!("nvgpu {}: the trial FAILED: {e}", card.name);
            }
            end.store(if r.is_ok() { PASSED } else { FAILED }, Ordering::SeqCst);
        });
        if !ok {
            tried.store(FAILED, Ordering::SeqCst);
        }
    } else {
        tried.store(PASSED, Ordering::SeqCst);
    }
    let mut waiting = true;
    while !rs2_ddk::thread::stopping() {
        card.listen();
        if waiting && tried.load(Ordering::SeqCst) != TRYING {
            waiting = false;
            if tried.load(Ordering::SeqCst) == PASSED {
                if let Some(s) = card.screen() {
                    take_over(&card, s);
                }
                let ok = rs2_ddk::gpu3d::register(Class(card.clone()));
                log!("nvgpu {name}: {}", if ok { "READY for programs" } else { "another GPU serves programs already" });
            }
        }
        time::sleep_ms(LISTEN_MS);
    }
    // The module is unloaded; the kernel has let go of the class.
    card.stop();
    quiet(&d);
    d.write16(4, command);
}

const TRYING: u32 = 0;
const PASSED: u32 = 1;
const FAILED: u32 = 2;

/// How often GSP-RM's messages are looked at when nobody waits for one: a
/// stopped channel is known to be after that long.
const LISTEN_MS: u64 = 5;

/// The card may not touch memory that is about to be freed.
fn quiet(d: &pci::Device) {
    d.write16(4, d.read16(4) & !MASTER);
    time::sleep_ms(20);
}

impl Gsp {
    /// All the card is given, in memory.
    fn prepare(d: &pci::Device, name: &str, io: Mmio, found: &Found, f: &Files) -> Result<Gsp> {
        let bad = |what: &'static str| move |e: nvhw::Error| format!("{what}: {e:?}");
        let version = fw::section(&f.gsp, ".fwversion").map_err(bad("GSP570.BIN"))?;
        if version != b"570.144\0" {
            return Err("GSP570.BIN is not release 570.144".into());
        }
        let image = fw::section(&f.gsp, ".fwimage").map_err(bad("GSP570.BIN"))?;
        let signature = if found.family == Family::Ada { ".fwsignature_ad10x" } else { ".fwsignature_gb20x" };
        let signature = fw::section(&f.gsp, signature).map_err(bad("GSP570.BIN"))?;
        let bl = fw::bootloader(&f.bootloader).map_err(bad("GSP-RM's boot loader"))?;

        let mut memory = Vec::new();
        let mut pages = Vec::new();
        for c in image.chunks(BLOCK) {
            let b = place(c)?;
            pages.extend((0..c.len().div_ceil(PAGE)).map(|i| b.addr(i * PAGE)));
            memory.push(b);
        }
        let radix = Radix3::new(pages.len()).map_err(bad("GSP-RM's image"))?;
        let table = Dma::below(radix.pages * PAGE, LIMIT).ok_or("no memory")?;
        table.write(0, &radix.fill(|i| table.addr(i * PAGE), &pages));

        let logs = boot::LOGS.iter().map(|_| Dma::below(boot::LOG_SIZE, LIMIT)).collect::<Option<Vec<_>>>().ok_or("no memory")?;
        let mut at = [0; boot::LOGS.len()];
        for (l, at) in logs.iter().zip(&mut at) {
            l.write(0, &boot::log_header(l.addr(0)));
            *at = l.addr(0);
        }

        let rings = Dma::below(msgq::SHARED, LIMIT).ok_or("no memory")?;
        let base = rings.addr(0);
        let mut queue = Queue::new(Rings(rings), |i| base + (i * PAGE) as u64);
        let card = Card {
            bar0: d.bar(0),
            bar1: d.bar(1),
            bar3: d.bar(3),
            bdf: u16::from(d.0.bus) << 8 | u16::from(d.0.dev) << 3 | u16::from(d.0.func),
            id: d.read(0),
            subsystem: d.read(0x2c),
            revision: d.read(8) as u8,
            // The PCI Express capability's link capabilities.
            link: d.find_cap(0x10).map_or(0, |c| d.read(c + 12)),
        };
        queue.send(msgq::SET_SYSTEM_INFO, &boot::system_info(&card, found.family.boot_path())).map_err(bad("system information"))?;
        queue.send(msgq::SET_REGISTRY, &boot::registry()).map_err(bad("registry"))?;

        let mut keep = |b: &[u8]| -> Result<u64> {
            let d = place(b)?;
            let at = d.addr(0);
            memory.push(d);
            Ok(at)
        };
        let arguments = keep(&boot::arguments(base))?;
        let areas = keep(&boot::areas(&at, arguments))?;
        let pieces = Pieces {
            gsp: table.addr(0),
            gsp_size: image.len() as u64,
            bootloader: keep(bl.image)?,
            bootloader_size: bl.image.len() as u64,
            code: bl.code,
            data: bl.data,
            manifest: bl.manifest,
            signature: keep(signature)?,
            signature_size: signature.len() as u64,
        };
        let way = match &f.first {
            First::Fmc(fmc) => {
                let fmc = fw::fmc(fmc).map_err(bad("FMC570.BIN"))?;
                let meta = keep(&boot::wpr_meta(&pieces, found.fb_mb))?;
                let params = keep(&boot::fmc_params(meta, areas))?;
                let message = fsp::chain_of_trust(&fmc, keep(fmc.image)?, params, boot::frts_offset(), boot::FRTS_SIZE);
                Way::Fsp { message: fsp::packet(fsp::COT, &message).map_err(bad("the FSP's message"))?, params }
            }
            First::Booter { load, unload, scrubber } => {
                let l = found.layout.as_ref().ok_or("the card's memory is not understood")?;
                let heap = boot::heap(found.fb_mb, found.family.boot_path());
                let places = layout::places(l, pieces.gsp_size, pieces.bootloader_size, heap).map_err(bad("places in video memory"))?;
                let bios = Vbios::parse(&found.rom).map_err(bad("VBIOS"))?;
                let fwsec = bios.fwsec(found.family.fwsec_version()).map_err(bad("FWSEC"))?;
                let fuse = |reg| io.r(reg);
                let mut program = |image: Image| -> Result<Program> {
                    let at = keep(&image.bytes)?;
                    Ok(Program { image, at })
                };
                let frts = Order::Frts(places.frts, places.frts_size);
                Way::Booter(alloc::boxed::Box::new(Booter {
                    frts: program(Image::fwsec(&found.rom, &fwsec, frts, fuse).map_err(bad("FWSEC for FRTS"))?)?,
                    sb: program(Image::fwsec(&found.rom, &fwsec, Order::Sb, fuse).map_err(bad("FWSEC for the end"))?)?,
                    scrubber: program(Image::booter("scrubber", scrubber, fuse).map_err(bad("SCRBADA.BIN"))?)?,
                    load: program(Image::booter("Booter (load)", load, fuse).map_err(bad("LOADADA.BIN"))?)?,
                    unload: program(Image::booter("Booter (unload)", unload, fuse).map_err(bad("UNLDADA.BIN"))?)?,
                    meta: keep(&boot::wpr_meta_at(&pieces, &places))?,
                    places,
                    areas,
                    version: bl.version,
                }))
            }
        };
        memory.push(table);
        log!("nvgpu {name}: GSP-RM 570.144, {} KB in {} blocks, is in memory", image.len() >> 10, image.len().div_ceil(BLOCK));
        let (family, kind) = (found.family, found.kind);
        Ok(Gsp { io, family, kind, way, begun: false, name: name.into(), queue, logs, errors: Vec::new(), _memory: memory })
    }

    fn start(&mut self) -> Result<()> {
        let io = self.io;
        if layout::wpr2(io.r(layout::WPR2_LO), io.r(layout::WPR2_HI)).is_some() {
            return Err("WPR2 is set: GSP-RM was started before; the card needs a reset".into());
        }
        self.begun = true;
        let name = &self.name;
        match &self.way {
            Way::Fsp { message, params } => self.start_by_fsp(message, *params)?,
            Way::Booter(b) => {
                log!("nvgpu {name}: {:x?}", b.places);
                let s = ada::Start { frts: &b.frts, scrubber: &b.scrubber, load: &b.load, meta: b.meta, areas: b.areas, version: b.version };
                ada::start(&io, &s, &b.places, |what| log!("nvgpu {name}: {what}")).map_err(fault)?;
            }
        }
        log!("nvgpu {name}: the GSP runs ({:08x}); waiting for GSP-RM", io.r(boot::CPUCTL));
        if let Some((a, b)) = layout::wpr2(io.r(layout::WPR2_LO), io.r(layout::WPR2_HI)) {
            log!("nvgpu {name}: WPR2 is {a:#x} to {b:#x}");
        }
        io.w(boot::DOORBELL, 0);
        let m = self.expect(msgq::INIT_DONE, 20_000)?;
        if m.result != 0 {
            return Err(format!("GSP-RM's start ended with {:#x}", m.result));
        }
        Ok(())
    }

    fn start_by_fsp(&self, message: &[u32], params: u64) -> Result<()> {
        let (io, name) = (self.io, &self.name);
        if !wait(5000, || io.r(layout::FSP_BOOT) == 0xff) {
            return Err(format!("the FSP is not ready ({:08x})", io.r(layout::FSP_BOOT)));
        }

        // To the FSP.
        if !wait(1000, || io.r(fsp::QUEUE_HEAD) == io.r(fsp::QUEUE_TAIL)) {
            return Err("the FSP takes no message".into());
        }
        io.w(fsp::EMEMC, fsp::EMEMC_WRITE);
        message.iter().for_each(|&w| io.w(fsp::EMEMD, w));
        // The head's write is the FSP's interrupt: last.
        io.w(fsp::QUEUE_TAIL, (message.len() * 4 - 4) as u32);
        io.w(fsp::QUEUE_HEAD, 0);
        if !wait(5000, || io.r(fsp::MSGQ_HEAD) != io.r(fsp::MSGQ_TAIL)) {
            return Err("the FSP does not answer".into());
        }
        let (head, tail) = (io.r(fsp::MSGQ_HEAD), io.r(fsp::MSGQ_TAIL));
        let len = tail.wrapping_sub(head).wrapping_add(4) as usize;
        if len > fsp::WINDOW {
            return Err(format!("the FSP's answer is not one ({head:08x} {tail:08x})"));
        }
        io.w(fsp::EMEMC, fsp::EMEMC_READ);
        let answer: Vec<u8> = (0..len / 4).flat_map(|_| io.r(fsp::EMEMD).to_le_bytes()).collect();
        io.w(fsp::MSGQ_TAIL, head);
        io.w(fsp::MSGQ_HEAD, head);
        match fsp::response(&answer, fsp::COT) {
            Ok(0) => log!("nvgpu {name}: the FSP accepts NVIDIA's start-up code"),
            Ok(e) => return Err(format!("the FSP refuses the start-up code: error {e:#x}")),
            Err(e) => return Err(format!("the FSP's answer is not understood: {e:?} {answer:02x?}")),
        }

        // The GSP is the FSP's, then closed while the FMC works.
        let open = || {
            let v = io.r(boot::HWCFG2);
            v != 0 && !is_error(v)
        };
        if !wait(5000, open) {
            return Err(format!("the GSP stays the FSP's ({:08x})", io.r(boot::HWCFG2)));
        }
        let mut mailbox = 0;
        let up = wait(5000, || {
            let (lo, hi) = (io.r(boot::MAILBOX0), io.r(boot::MAILBOX1));
            // The parameters' address stays there until the FMC reads it.
            mailbox = if u64::from(hi) << 32 | u64::from(lo) == params { 0 } else { lo };
            mailbox != 0 || io.r(boot::HWCFG2) & boot::LOCKDOWN == 0
        });
        if mailbox != 0 {
            return Err(format!("the start-up code reports error {mailbox:#x}"));
        }
        if !up {
            return Err(format!("the GSP stays closed ({:08x})", io.r(boot::HWCFG2)));
        }
        let cpu = io.r(boot::CPUCTL);
        if is_error(cpu) || cpu & boot::ACTIVE == 0 {
            return Err(format!("the GSP does not run ({cpu:08x})"));
        }
        Ok(())
    }

    /// The next `function` message; what else comes is logged.
    fn expect(&mut self, function: u32, ms: u64) -> Result<Message> {
        let end = time::uptime_ms() + ms;
        loop {
            match self.queue.receive() {
                Ok(Some(m)) if m.function == function => return Ok(m),
                Ok(Some(m)) => self.event(&m),
                Ok(None) if time::uptime_ms() >= end => {
                    let ring = if self.queue.linked() { "silent" } else { "not up" };
                    return Err(format!("no message {function:#x} in {ms} ms (GSP-RM's ring is {ring}, GSP {:08x})", self.io.r(boot::CPUCTL)));
                }
                Ok(None) => time::sleep_ms(1),
                Err(e) => return Err(format!("GSP-RM's ring: {e:?}")),
            }
        }
    }

    fn event(&mut self, m: &Message) {
        let name = &self.name;
        if m.function == rm::CHANNEL_ERROR {
            log!("nvgpu {name}: a channel stopped: {:x?}", rm::channel_error(&m.data));
            self.errors.extend(rm::channel_error(&m.data));
            return;
        }
        if m.function == msgq::OS_ERROR_LOG {
            // Kind (NVIDIA's "Xid"), run list, channel, then text.
            let kind = m.data.first_chunk::<4>().map_or(0, |b| u32::from_le_bytes(*b));
            let text: String = m.data.iter().skip(12).take_while(|&&c| c != 0).map(|&c| if c.is_ascii_graphic() || c == b' ' { c as char } else { '.' }).collect();
            return log!("nvgpu {name}: GSP-RM says: error {kind}: {text}");
        }
        match m.function {
            msgq::LOCKDOWN_NOTICE => {}
            msgq::NOCAT_RECORD | msgq::UCODE_PRINT => {
                let what = if m.function == msgq::NOCAT_RECORD { "record" } else { "PMU" };
                log!("nvgpu {name}: GSP-RM {what}: {}", msgq::texts(&m.data).join(" | "));
            }
            msgq::RUN_SEQUENCER => match &self.way {
                Way::Booter(b) => match ada::sequence(&self.io, &m.data, b.areas, b.version) {
                    Ok(()) => log!("nvgpu {name}: GSP-RM's list of register writes is done"),
                    Err(f) => log!("nvgpu {name}: GSP-RM's list of register writes FAILED: {}", fault(f)),
                },
                Way::Fsp { .. } => log!("nvgpu {name}: GSP-RM wants register writes from the CPU: NOT DONE"),
            },
            f => log!("nvgpu {name}: GSP-RM event {f:#x}, {} bytes", m.data.len()),
        }
    }

    pub fn io(&self) -> Mmio {
        self.io
    }

    pub fn family(&self) -> Family {
        self.family
    }

    pub fn kind(&self) -> &'static Generation {
        self.kind
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    /// Take what GSP-RM has to say, without waiting.
    pub fn listen(&mut self) -> Result<()> {
        while let Some(m) = self.queue.receive().map_err(|e| format!("GSP-RM's ring: {e:?}"))? {
            self.event(&m);
        }
        Ok(())
    }

    /// Make an object of GSP-RM's.
    pub fn alloc(&mut self, client: u32, parent: u32, object: u32, class: u32, params: &[u8]) -> Result<()> {
        let m = self.call(rm::ALLOC, &rm::alloc(client, parent, object, class, params), 5000)?;
        match rm::allocated(&m.data) {
            Ok(0) => Ok(()),
            s => Err(format!("class {class:#x} refused: {s:x?}")),
        }
    }

    /// [`Gsp::control`], with the answer also when it is refused.
    pub fn control_anyway(&mut self, client: u32, object: u32, request: u32, params: &[u8]) -> Result<(u32, Vec<u8>)> {
        let m = self.call(rm::CONTROL, &rm::control(client, object, request, params), 5000)?;
        rm::controlled(&m.data).map(|(s, a)| (s, a.to_vec())).map_err(|e| format!("request {request:#x}: {e:?}"))
    }

    /// Ask an object for something.
    pub fn control(&mut self, client: u32, object: u32, request: u32, params: &[u8]) -> Result<Vec<u8>> {
        let m = self.call(rm::CONTROL, &rm::control(client, object, request, params), 5000)?;
        match rm::controlled(&m.data) {
            Ok((0, a)) => Ok(a.to_vec()),
            s => Err(format!("request {request:#x} refused: {:x?}", s.map(|s| s.0))),
        }
    }

    pub fn free(&mut self, client: u32, parent: u32, object: u32) -> Result<()> {
        self.call(rm::FREE, &rm::free(client, parent, object), 5000).map(|_| ()).map_err(|e| format!("free {object:#x}: {e}"))
    }

    pub fn call(&mut self, function: u32, data: &[u8], ms: u64) -> Result<Message> {
        self.queue.send(function, data).map_err(|e| format!("message {function:#x} not sent: {e:?}"))?;
        self.io.w(boot::DOORBELL, 0);
        let m = self.expect(function, ms)?;
        if m.result != 0 {
            return Err(format!("GSP-RM answers {function:#x} with {:#x}", m.result));
        }
        Ok(m)
    }

    fn describe(&mut self, began: u64) -> Result<boot::StaticInfo> {
        log!("nvgpu {}: GSP-RM IS UP, after {} ms", self.name, time::uptime_ms() - began);
        let m = self.call(msgq::GET_STATIC_INFO, &[0; boot::STATIC_INFO], 5000)?;
        let i = boot::static_info(&m.data).map_err(|e| format!("card description: {e:?} ({} bytes)", m.data.len()))?;
        log!(
            "nvgpu {}: \"{}\", {} MB; client {:#x}, device {:#x}, subdevice {:#x}",
            self.name,
            i.name,
            i.memory >> 20,
            i.client,
            i.device,
            i.subdevice
        );
        Ok(i)
    }

    /// GSP-RM ends, and the FMC or the Booter gives its memory back.
    pub fn stop(&mut self) -> Result<()> {
        if !self.begun {
            return Err("nothing was started".into());
        }
        let up = self.queue.linked();
        let told = if up { self.call(msgq::UNLOADING, &boot::unloading(), 5000).map(|_| ()) } else { Err("GSP-RM never came up".into()) };
        let io = self.io;
        if let Way::Booter(b) = &self.way {
            // Also after a start that failed half way.
            let begin = rs2_ddk::kernel::rdtsc();
            let step = |what: &str| {
                let ms = (rs2_ddk::kernel::rdtsc() - begin) / rs2_ddk::kernel::tsc_per_ms();
                log!("nvgpu {}: {what} ({ms} ms)", self.name);
            };
            ada::stop(&io, &ada::Stop { sb: &b.sb, unload: &b.unload }, told.is_ok(), step).map_err(fault)?;
            log!("nvgpu {}: GSP-RM has ended, WPR2 free ({:08x})", self.name, io.r(layout::WPR2_HI));
            return if up { told } else { Ok(()) };
        }
        told?;
        if !wait(5000, || !is_error(io.r(boot::CPUCTL)) && io.r(boot::CPUCTL) & boot::HALTED != 0) {
            return Err(format!("the GSP does not stop ({:08x})", io.r(boot::CPUCTL)));
        }
        let (lo, hi) = (io.r(layout::WPR2_LO), io.r(layout::WPR2_HI));
        log!("nvgpu {}: GSP-RM has ended, WPR2 {} ({lo:08x} {hi:08x})", self.name, if layout::wpr2(lo, hi).is_some() { "STILL SET" } else { "free" });
        Ok(())
    }

    /// After a failure: the card's state, and how much the logs have.
    pub fn report(&self) {
        let (io, name) = (self.io, &self.name);
        log!(
            "nvgpu {name}: GSP {:08x} config {:08x} mailboxes {:08x} {:08x}, WPR2 {:08x} {:08x}",
            io.r(boot::CPUCTL),
            io.r(boot::HWCFG2),
            io.r(boot::MAILBOX0),
            io.r(boot::MAILBOX1),
            io.r(layout::WPR2_LO),
            io.r(layout::WPR2_HI)
        );
        match self.way {
            Way::Fsp { .. } => {
                let s: Vec<u32> = (0..4).map(|i| io.r(fsp::SCRATCH + i * 4)).collect();
                log!("nvgpu {name}: FSP {s:08x?}");
            }
            Way::Booter(_) => {
                let s = [falcon::MAILBOX0, falcon::MAILBOX1, falcon::CPU].map(|r| falcon::SEC2.r(&io, r));
                log!("nvgpu {name}: SEC2's mailboxes and state {s:08x?}, FWSEC's results {:08x} {:08x}", io.r(ada::FRTS_ERROR), io.r(ada::SB_ERROR));
            }
        }
        for (l, n) in self.logs.iter().zip(boot::LOGS) {
            // SAFETY: the block's first dword; the card writes to it.
            let count = unsafe { l.ptr(0).cast::<u32>().read_volatile() };
            log!("nvgpu {name}: {n} has {count} words");
        }
    }
}
