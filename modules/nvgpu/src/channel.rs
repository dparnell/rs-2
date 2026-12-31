//! The card's first work (docs/NVIDIA.md, stage 4): an address space with
//! rs2's own page tables, a channel in it, and its copy engine moving
//! memory to the card, within it and back.

use alloc::format;
use alloc::vec::Vec;
use core::sync::atomic::{fence, Ordering};

use nvhw::boot::StaticInfo;
use nvhw::mmu::{self, AddressSpace, Place, Tables};
use nvhw::push::{self, Push};
use nvhw::rm::{self, Engine};
use nvhw::fw::PAGE;
use rs2_ddk::dma::Dma;
use rs2_ddk::{log, time};

use crate::gsp::{Gsp, Result, LIMIT};
use crate::Mmio;

/// rs2's names for its objects.
const CLIENT: u32 = 0xc1d0_0001;
const DEVICE: u32 = 0xde1d_0000;
const SUBDEVICE: u32 = 0x5d1d_0000;
const SPACE: u32 = 0x90f1_0000;
const CHANNEL: u32 = 0xf1f0_0000;
const COPY: u32 = 0xcab5_0000;
/// The channel's number in its engine's list, beyond any of GSP-RM's own.
const NUMBER: u32 = 33;

/// The window on video memory in BAR 0: its 64 KB steps, its place.
const WINDOW: u32 = 0x10_fd40;
const WINDOW_AT: u32 = 0x70_0000;

/// Addresses in the space: the channel's own pages, then the copies'.
const OWN: u64 = 0x1_0000_0000;
const FROM: u64 = 0x1_1000_0000;
const BACK: u64 = 0x1_2000_0000;
const VIDEO: u64 = 0x1_3000_0000;
/// Nothing is here, for `nvfault`.
const NOWHERE: u64 = 0x1_4000_0000;
/// The channel's own pages: ring, commands, flags, counters.
const RING: usize = 0;
const COMMANDS: usize = PAGE;
const FLAGS: usize = 2 * PAGE;
const USER: usize = 3 * PAGE;
const OWN_SIZE: usize = 4 * PAGE;
/// As many as there is room for commands, 128 bytes each.
const ENTRIES: u32 = (PAGE / COMMAND) as u32;
const COMMAND: usize = 128;

/// Rounds of three copies: more than the ring has entries.
const ROUNDS: u32 = 12;
const SIZE: usize = 4 << 20;
/// Kept after the copy back: must stay as it was.
const GUARD: usize = PAGE;

/// Page tables in system memory.
struct Pages(Vec<Dma>);

impl Pages {
    fn at(&self, table: u64, entry: usize) -> *mut u64 {
        let d = self.0.iter().find(|d| d.addr(0) == table).expect("a table of this space");
        assert!(entry < PAGE / 8);
        d.ptr(entry * 8).cast()
    }
}

impl Tables for Pages {
    fn new_table(&mut self) -> nvhw::Result<u64> {
        let d = Dma::below(PAGE, LIMIT).ok_or(nvhw::Error::Truncated)?;
        let at = d.addr(0);
        self.0.push(d);
        Ok(at)
    }
    fn get(&self, table: u64, entry: usize) -> u64 {
        // SAFETY: `at` gives an entry inside the table's page.
        unsafe { self.at(table, entry).read_volatile() }
    }
    fn set(&mut self, table: u64, entry: usize, v: u64) {
        // SAFETY: as above.
        unsafe { self.at(table, entry).write_volatile(v) }
    }
}

fn video(io: Mmio, at: u64) -> u32 {
    io.w(WINDOW, (at >> 16) as u32);
    WINDOW_AT + (at & 0xffff) as u32
}

fn r32(d: &Dma, at: usize) -> u32 {
    assert!(at + 4 <= d.len());
    // SAFETY: inside the block, which the card writes to: volatile.
    unsafe { d.ptr(at).cast::<u32>().read_volatile() }
}

fn w32(d: &Dma, at: usize, v: u32) {
    assert!(at + 4 <= d.len());
    // SAFETY: as above.
    unsafe { d.ptr(at).cast::<u32>().write_volatile(v) }
}

/// All the card may touch. Kept by the caller until the card has been
/// taken off the bus, whatever happened.
pub struct Memory {
    own: Dma,
    from: Dma,
    back: Dma,
    fault: Dma,
    space: AddressSpace<Pages>,
}

impl Memory {
    /// With the `video` memory for the copies in the address space.
    fn new(fault_size: usize, video: u64) -> Result<Memory> {
        let e = |e: nvhw::Error| format!("page tables: {e:?}");
        let space = AddressSpace::new(Pages(Vec::new())).map_err(e)?;
        let mut m = Memory { own: block(OWN_SIZE)?, from: block(SIZE)?, back: block(SIZE + GUARD)?, fault: block(fault_size)?, space };
        for (va, d) in [(OWN, &m.own), (FROM, &m.from), (BACK, &m.back)] {
            m.space.map(va, d.addr(0), d.len() as u64, Place::System).map_err(e)?;
        }
        m.space.map(VIDEO, video, 2 * SIZE as u64, Place::Video).map_err(e)?;
        fence(Ordering::SeqCst);
        Ok(m)
    }
}

fn block(bytes: usize) -> Result<Dma> {
    Dma::below(bytes, LIMIT).ok_or_else(|| "no memory".into())
}

/// Every word of the pattern differs from its neighbours, and all of them
/// from the last round's and the last start's.
fn pattern(seed: u32, i: u32) -> u32 {
    (i ^ seed).wrapping_mul(0x9e37_79b1).rotate_left(13) ^ seed
}

struct Channel<'a> {
    gsp: &'a mut Gsp,
    own: &'a Dma,
    engine: Engine,
    /// Entries put in the ring; also what the last one's flag will say.
    put: u32,
}

impl Channel<'_> {
    /// Have the copy engine move `SIZE` bytes, and wait for its flag. The
    /// time it took, in microseconds.
    fn copy(&mut self, what: &str, from: u64, to: u64) -> Result<u64> {
        let slot = (self.put % ENTRIES) as usize;
        let commands = COMMANDS + slot * COMMAND;
        assert!(commands + COMMAND <= FLAGS);
        let done = self.put + 1;
        let mut p = Push::default();
        if self.put == 0 {
            p.use_copy();
        }
        p.copy(from, to, SIZE as u32, OWN + FLAGS as u64, done);
        assert!(p.0.len() * 4 <= COMMAND);
        p.0.iter().enumerate().for_each(|(i, &v)| w32(self.own, commands + i * 4, v));
        let entry = push::ring_entry(OWN + commands as u64, p.0.len()).map_err(|e| format!("commands: {e:?}"))?;
        w32(self.own, RING + slot * 8, entry as u32);
        w32(self.own, RING + slot * 8 + 4, (entry >> 32) as u32);
        fence(Ordering::SeqCst);
        self.put = done;
        w32(self.own, USER + rm::GP_PUT, self.put % ENTRIES);
        fence(Ordering::SeqCst);
        let began = rs2_ddk::kernel::rdtsc();
        self.gsp.io().w(rm::DOORBELL, rm::doorbell(NUMBER, self.engine.runlist));

        let end = time::uptime_ms() + 2000;
        while r32(self.own, FLAGS) != done {
            // An error comes from GSP-RM as a message.
            if let Some(e) = self.gsp.channel_error()? {
                return Err(format!("{what}: the channel stopped: {e:x?}"));
            }
            if time::uptime_ms() >= end {
                return Err(format!(
                    "{what}: not done after 2 s (flag {:#x}, ring read to {} of {})",
                    r32(self.own, FLAGS),
                    r32(self.own, USER + rm::GP_GET),
                    self.put
                ));
            }
            core::hint::spin_loop();
        }
        let ticks = rs2_ddk::kernel::rdtsc() - began;
        fence(Ordering::SeqCst);
        Ok(ticks * 1000 / rs2_ddk::kernel::tsc_per_ms().max(1))
    }

    /// One round: to the card, within it, back; all of it compared.
    fn round(&mut self, m: &Memory, first: u64, seed: u32, tell: bool) -> Result<()> {
        const WORDS: usize = SIZE / 4;
        for i in 0..WORDS {
            w32(&m.from, i * 4, pattern(seed, i as u32));
        }
        for i in 0..(SIZE + GUARD) / 4 {
            w32(&m.back, i * 4, !seed);
        }
        let second = first + SIZE as u64;
        let there = self.copy("to the card", FROM, VIDEO)?;
        self.look("first area", first, seed)?;
        let within = self.copy("within the card", VIDEO, VIDEO + SIZE as u64)?;
        self.look("second area", second, seed)?;
        let back = self.copy("from the card", VIDEO + SIZE as u64, BACK)?;
        let wrong = (0..WORDS).filter(|&i| r32(&m.back, i * 4) != pattern(seed, i as u32)).count();
        if wrong != 0 {
            return Err(format!("{wrong} of {WORDS} words came back wrong"));
        }
        if (WORDS..WORDS + GUARD / 4).any(|i| r32(&m.back, i * 4) != !seed) {
            return Err("the copy went past its end".into());
        }
        if !tell {
            return Ok(());
        }
        let speed = |us: u64| SIZE as u64 / us.max(1);
        log!(
            "nvgpu {}: {} MB to the card in {there} us, within it in {within} us, back in {back} us ({}, {}, {} MB/s): all the same",
            self.gsp.name(),
            SIZE >> 20,
            speed(there),
            speed(within),
            speed(back)
        );
        Ok(())
    }

    /// Copy to an address nothing is mapped at: the channel has to stop,
    /// and GSP-RM to say where. Its last act.
    fn fault(&mut self) -> Result<()> {
        let r = self.copy("to nowhere", FROM, NOWHERE);
        match self.gsp.channel_error()? {
            Some(e) if (NOWHERE..NOWHERE + SIZE as u64).contains(&e.address) => {
                log!("nvgpu {}: a wrong address stops the channel, as it has to ({:#x})", self.gsp.name(), e.address);
                Ok(())
            }
            _ => Err(format!("a wrong address went unnoticed: {r:?}")),
        }
    }

    /// Compare a word of each page in video memory, through the window, so
    /// that a copy engine that only seems to work is found out.
    fn look(&self, what: &str, at: u64, seed: u32) -> Result<()> {
        let io = self.gsp.io();
        for page in 0..SIZE / PAGE {
            let word = page * (PAGE / 4) + page % (PAGE / 4);
            let v = io.r(video(io, at + word as u64 * 4));
            if v != pattern(seed, word as u32) {
                return Err(format!("{what}, page {page}: {v:08x} instead of {:08x}", pattern(seed, word as u32)));
            }
        }
        Ok(())
    }
}

/// Do it all, and free the objects again.
pub fn run(gsp: &mut Gsp, info: &StaticInfo, memory: &mut Option<Memory>) -> Result<()> {
    gsp.alloc(CLIENT, CLIENT, CLIENT, rm::CLIENT, &rm::client_params(CLIENT)).map_err(|e| format!("client: {e}"))?;
    let r = work(gsp, info, memory);
    // The client's end is that of all it has. The channel goes first.
    let freed = if r.is_ok() { gsp.free(CLIENT, DEVICE, CHANNEL) } else { Ok(()) };
    let freed = freed.and(gsp.free(CLIENT, CLIENT, CLIENT));
    r?;
    freed?;
    log!("nvgpu {}: THE COPIES ARE RIGHT; channel and address space are gone again", gsp.name());
    Ok(())
}

fn engines(gsp: &mut Gsp) -> Result<Vec<Engine>> {
    let mut all = Vec::new();
    loop {
        let mut ask = alloc::vec![0; rm::ENGINES_SIZE];
        ask[..4].copy_from_slice(&(all.len() as u32).to_le_bytes());
        let a = gsp.control(CLIENT, SUBDEVICE, rm::ENGINES, &ask).map_err(|e| format!("engines: {e}"))?;
        let (some, more) = rm::engines(&a).map_err(|e| format!("engines: {e:?}"))?;
        let none = some.is_empty();
        all.extend(some);
        if !more || none {
            return Ok(all);
        }
    }
}

fn work(gsp: &mut Gsp, info: &StaticInfo, memory: &mut Option<Memory>) -> Result<()> {
    let io = gsp.io();
    gsp.alloc(CLIENT, CLIENT, DEVICE, rm::DEVICE, &rm::device_params(CLIENT)).map_err(|e| format!("device: {e}"))?;
    gsp.alloc(CLIENT, DEVICE, SUBDEVICE, rm::SUBDEVICE, &rm::subdevice_params()).map_err(|e| format!("subdevice: {e}"))?;
    let all = engines(gsp)?;
    let engine = rm::copy_engine(&all).ok_or("no copy engine")?;
    log!("nvgpu {}: {} engines; copy engine {} is on run list {}", gsp.name(), all.len(), engine.kind - rm::COPY0, engine.runlist);
    let size = gsp.control(CLIENT, SUBDEVICE, rm::FAULT_BUFFER_SIZE, &[0; 4]).map_err(|e| format!("fault buffer: {e}"))?;
    let size = size.first_chunk().map(|b| u32::from_le_bytes(*b)).filter(|s| (1..=1 << 20).contains(s)).ok_or("fault buffer: no size")?;

    // Video memory: the instance page, then two areas for the copies.
    let (free, len) = info.free;
    let instance = free.next_multiple_of(mmu::LARGE);
    let first = instance + mmu::LARGE;
    if first + 2 * SIZE as u64 > free + len {
        return Err(format!("no free video memory ({len:#x} at {free:#x})"));
    }
    log!("nvgpu {}: free video memory {free:#x} to {:#x}", gsp.name(), free + len);
    for i in (0..PAGE as u64).step_by(4) {
        io.w(video(io, instance + i), 0);
    }
    if (0..PAGE as u64).step_by(4).any(|i| io.r(video(io, instance + i)) != 0) {
        return Err("the window does not show video memory".into());
    }

    let m = &*memory.insert(Memory::new(size as usize, first)?);
    gsp.alloc(CLIENT, DEVICE, SPACE, rm::ADDRESS_SPACE, &rm::address_space_params()).map_err(|e| format!("address space: {e}"))?;
    gsp.call(rm::SET_PAGE_DIRECTORY, &rm::page_directory(CLIENT, DEVICE, SPACE, m.space.root), 5000).map_err(|e| format!("page directory: {e}"))?;
    log!("nvgpu {}: address space with {} page tables of rs2's", gsp.name(), m.space.tables.0.len());

    let c = rm::Channel {
        space: SPACE,
        engine: engine.kind,
        id: NUMBER,
        ring: OWN + RING as u64,
        entries: ENTRIES,
        instance,
        user: m.own.addr(USER),
        fault_buffer: m.fault.addr(0),
        fault_buffer_size: size,
    };
    gsp.alloc(CLIENT, DEVICE, CHANNEL, rm::CHANNEL, &rm::channel_params(&c)).map_err(|e| format!("channel: {e}"))?;
    gsp.control(CLIENT, CHANNEL, rm::BIND, &rm::bind_params(engine.kind)).map_err(|e| format!("channel, bind: {e}"))?;
    gsp.control(CLIENT, CHANNEL, rm::SCHEDULE, &rm::schedule_params()).map_err(|e| format!("channel, schedule: {e}"))?;
    gsp.alloc(CLIENT, CHANNEL, COPY, rm::COPY, &rm::copy_params(engine.kind)).map_err(|e| format!("copy engine: {e}"))?;
    log!("nvgpu {}: channel {NUMBER} is up", gsp.name());

    let mut c = Channel { gsp, own: &m.own, engine, put: 0 };
    let seed = rs2_ddk::kernel::rdtsc() as u32 | 1;
    (0..ROUNDS).try_for_each(|i| c.round(m, first, seed.rotate_left(i * 7), i == 0 || i == ROUNDS - 1).map_err(|e| format!("round {i}: {e}")))?;
    log!("nvgpu {}: {ROUNDS} rounds, the ring of {ENTRIES} went round", c.gsp.name());
    if rs2_ddk::kernel::cmdline_has("nvfault") {
        c.fault()?;
    }
    Ok(())
}
